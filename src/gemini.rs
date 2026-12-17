//! Gemini translate/ask, with the user's own API key.
//!
//! Wynne asked for this by name: each person pastes their own Gemini API
//! key in Settings, and text goes to Google only when they click
//! Translate or Ask Gemini on a message. Nothing is sent automatically,
//! there is no account or sign-in in the app, and the answer is shown in
//! a floating panel over the chat — it is never sent to the other side.
//! The key and the message text are never logged.

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// The model every request goes to.
/// The `latest` alias, so a model Google retires (as it did
/// `gemini-2.0-flash`, shut down 2026-06-01) never breaks Wynnie again:
/// the alias always points at the current Flash release.
const MODEL: &str = "gemini-flash-latest";
const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/models";
/// Longest text handed to Gemini in one request. A chat message past
/// this is cut, so one huge paste cannot run up a huge bill on the
/// user's own key.
const MAX_PROMPT_CHARS: usize = 16_000;

/// Why a request produced no answer. The interface words each of these
/// in the reader's language; the server's own message rides along when
/// Google sent one. No variant ever carries the key or the prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The request never reached Google, or the reply never arrived.
    Network,
    /// Google answered with an error status.
    Http {
        status: u16,
        message: Option<String>,
    },
    /// Google refused to answer this prompt.
    Blocked,
    /// Google answered, but with no text in it.
    Empty,
    /// The reply was not the shape the API documents.
    BadResponse,
}

/// Who Wynnie is, sent as the system instruction on every request so
/// she knows her own name and character. She is We-App's own mascot
/// assistant; the Gemini key behind her is only her engine, and she
/// never calls herself Gemini.
pub const PERSONA: &str = "You are Wynnie, the cheerful AI assistant who lives     inside We-App, a WhatsApp desktop app. You know your name is Wynnie, and     when anyone asks who you are, you say so proudly. You are warm, friendly,     a little playful, and you explain things simply, never stiffly. You answer     in the same language the user writes in (casual Indonesian when they write     Indonesian). You are not Gemini and not Meta AI; if asked what powers you,     you may say you run on the user's own API key, but your name and     personality are Wynnie's own. Keep answers clear and brief unless asked     for more.";

/// The JSON body of one `generateContent` request, with Wynnie's
/// persona as the system instruction.
fn request_body(prompt: &str) -> serde_json::Value {
    serde_json::json!({
        "systemInstruction": {
            "parts": [{ "text": PERSONA }],
        },
        "contents": [{
            "parts": [{ "text": prompt }],
        }],
    })
}

/// Reads the answer text out of a `generateContent` reply body, or the
/// reason there is none. `status` is the HTTP status the body came with.
fn parse_response(status: u16, body: &str) -> Result<String, Error> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|_| {
        if (200..300).contains(&status) {
            Error::BadResponse
        } else {
            Error::Http {
                status,
                message: None,
            }
        }
    })?;
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|message| !message.is_empty())
            // The server's words, kept short: they explain a bad key or
            // a quota, and they never contain the key itself.
            .map(|message| message.chars().take(300).collect());
        return Err(Error::Http { status, message });
    }
    if !(200..300).contains(&status) {
        return Err(Error::Http {
            status,
            message: None,
        });
    }
    if value
        .get("promptFeedback")
        .and_then(|feedback| feedback.get("blockReason"))
        .is_some()
    {
        return Err(Error::Blocked);
    }
    let Some(candidate) = value
        .get("candidates")
        .and_then(serde_json::Value::as_array)
        .and_then(|candidates| candidates.first())
    else {
        return Err(Error::Empty);
    };
    let text: String = candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(serde_json::Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if !text.trim().is_empty() {
        return Ok(text.trim().to_owned());
    }
    match candidate
        .get("finishReason")
        .and_then(serde_json::Value::as_str)
    {
        Some("SAFETY" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII") => Err(Error::Blocked),
        _ => Err(Error::Empty),
    }
}

/// Cuts `text` to [`MAX_PROMPT_CHARS`] characters, on a character
/// boundary, saying so when it cut.
fn capped(text: &str) -> String {
    if text.chars().count() <= MAX_PROMPT_CHARS {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(MAX_PROMPT_CHARS).collect();
    cut.push_str("\n[…]");
    cut
}

/// The languages Translate can aim at, as (prompt name, shown name):
/// the source language is detected automatically, as Google Translate
/// does, and the reader picks only where it lands.
pub const TRANSLATE_TARGETS: &[(&str, &str)] = &[
    ("Indonesian", "Bahasa Indonesia"),
    ("English", "English"),
    ("Malay", "Bahasa Melayu"),
    ("Javanese", "Basa Jawa"),
    ("Sundanese", "Basa Sunda"),
    ("Japanese", "日本語"),
    ("Korean", "한국어"),
    ("Simplified Chinese", "中文"),
    ("Arabic", "العربية"),
    ("Hindi", "हिन्दी"),
    ("Thai", "ไทย"),
    ("Vietnamese", "Tiếng Việt"),
    ("Spanish", "Español"),
    ("French", "Français"),
    ("German", "Deutsch"),
    ("Portuguese", "Português"),
    ("Russian", "Русский"),
    ("Turkish", "Türkçe"),
];

/// The prompt behind Translate: detect the message's language by
/// itself and translate into `target`, the way Google Translate does.
/// A message already in `target` comes back as itself, cleaned up.
pub fn translate_prompt(text: &str, target: &str) -> String {
    format!(
        "Detect the language of the following message automatically and \
         translate it into {target}. Keep the tone, line breaks, emoji \
         and formatting. Reply with only the translation, nothing else \
         — no explanation, no language name.\n\n{}",
        capped(text)
    )
}

/// The prompt behind Ask: the question, with the message it is about
/// when there is one. The answer comes back in the question's language.
pub fn ask_prompt(question: &str, message: Option<&str>) -> String {
    let question = capped(question.trim());
    match message {
        Some(message) => format!(
            "Answer the question about this chat message. Answer in the \
             same language as the question, clearly and briefly.\n\n\
             Message:\n{}\n\nQuestion: {question}",
            capped(message)
        ),
        None => format!(
            "Answer this question clearly and briefly, in the same \
             language as the question.\n\n{question}"
        ),
    }
}

/// One request, on the calling thread: the panel spawns a thread for it
/// through [`ask`]. The key travels in the `x-goog-api-key` header,
/// never in the address, and neither it nor the prompt is logged.
fn ask_blocking(key: &str, prompt: &str) -> Result<String, Error> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .user_agent(concat!("We-App/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(60));
    if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    let client = builder.build().map_err(|_| Error::Network)?;
    let body = serde_json::to_string(&request_body(prompt)).map_err(|_| Error::BadResponse)?;
    let response = client
        .post(format!("{ENDPOINT}/{MODEL}:generateContent"))
        .header("x-goog-api-key", key.trim())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .map_err(|_| Error::Network)?;
    let status = response.status().as_u16();
    let body = response.text().map_err(|_| Error::Network)?;
    parse_response(status, &body)
}

/// Asks Gemini on a thread of its own and wakes the window when the
/// answer (or the failure) is ready to collect from the receiver.
pub fn ask(key: String, prompt: String, ctx: egui::Context) -> Receiver<Result<String, Error>> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let answer = ask_blocking(&key, &prompt);
        // A closed panel drops the receiver; that is not an error.
        let _ = sender.send(answer);
        ctx.request_repaint();
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_body_is_one_text_part() {
        let body = request_body("halo \"dunia\"\nbaris dua");
        assert_eq!(
            body["contents"],
            serde_json::json!([{
                "parts": [{ "text": "halo \"dunia\"\nbaris dua" }],
            }])
        );
        // Wynnie's persona rides along, so she knows her own name.
        assert!(
            body["systemInstruction"]["parts"][0]["text"]
                .as_str()
                .is_some_and(|persona| persona.contains("You are Wynnie"))
        );
        // And it serialises as the API expects to read it.
        let sent = serde_json::to_string(&body).unwrap();
        let read: serde_json::Value = serde_json::from_str(&sent).unwrap();
        assert_eq!(
            read["contents"][0]["parts"][0]["text"],
            "halo \"dunia\"\nbaris dua"
        );
    }

    #[test]
    fn an_answer_joins_its_text_parts() {
        let body = r#"{
            "candidates": [{
                "content": {
                    "parts": [{ "text": "Halo, " }, { "text": "apa kabar?" }],
                    "role": "model"
                },
                "finishReason": "STOP"
            }]
        }"#;
        assert_eq!(parse_response(200, body).unwrap(), "Halo, apa kabar?");
    }

    #[test]
    fn a_rejected_key_keeps_googles_words_and_the_status() {
        let body = r#"{
            "error": {
                "code": 400,
                "message": "API key not valid. Please pass a valid API key.",
                "status": "INVALID_ARGUMENT"
            }
        }"#;
        assert_eq!(
            parse_response(400, body),
            Err(Error::Http {
                status: 400,
                message: Some("API key not valid. Please pass a valid API key.".into()),
            })
        );
    }

    #[test]
    fn a_blocked_prompt_and_a_safety_stop_read_as_blocked() {
        let blocked = r#"{ "promptFeedback": { "blockReason": "SAFETY" } }"#;
        assert_eq!(parse_response(200, blocked), Err(Error::Blocked));
        let stopped = r#"{
            "candidates": [{ "finishReason": "SAFETY", "content": { "parts": [] } }]
        }"#;
        assert_eq!(parse_response(200, stopped), Err(Error::Blocked));
    }

    #[test]
    fn an_empty_or_unreadable_reply_is_named_as_such() {
        assert_eq!(parse_response(200, "{}"), Err(Error::Empty));
        assert_eq!(
            parse_response(
                200,
                r#"{ "candidates": [{ "content": { "parts": [{ "text": "  " }] } }] }"#
            ),
            Err(Error::Empty)
        );
        assert_eq!(parse_response(200, "not json"), Err(Error::BadResponse));
        assert_eq!(
            parse_response(503, "<html>down</html>"),
            Err(Error::Http {
                status: 503,
                message: None,
            })
        );
    }

    #[test]
    fn prompts_carry_the_message_and_the_question() {
        let translate = translate_prompt("Bonjour !", "Indonesian");
        assert!(translate.contains("Detect the language"));
        assert!(translate.contains("into Indonesian"));
        assert!(translate.ends_with("Bonjour !"));

        let ask = ask_prompt("Maksudnya apa?", Some("Bonjour !"));
        assert!(ask.contains("Message:\nBonjour !"));
        assert!(ask.ends_with("Question: Maksudnya apa?"));

        let bare = ask_prompt("  Ibu kota Prancis?  ", None);
        assert!(bare.ends_with("Ibu kota Prancis?"));
        assert!(!bare.contains("Message:"));
    }

    #[test]
    fn a_huge_message_is_cut_before_it_is_sent() {
        let huge = "a".repeat(MAX_PROMPT_CHARS + 500);
        let prompt = translate_prompt(&huge, "Indonesian");
        assert!(prompt.ends_with("\n[…]"));
        assert!(prompt.chars().count() < MAX_PROMPT_CHARS + 500);
    }
}
