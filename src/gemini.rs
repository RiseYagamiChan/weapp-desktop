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

/// The models a request may use. `latest` aliases, so a model Google
/// retires (as it did `gemini-2.0-flash`, shut down 2026-06-01) never
/// breaks Wynnie again: an alias always points at the current release.
/// The Flash alias is also the busiest model Google serves — it answers
/// 503 "high demand" while the quieter Flash-Lite alias still answers.
///
/// Wynne's rule (2026-12-18): once a model answers normally, keep using
/// that same model for every following request; only switch when it
/// errors. Retrying the busy model twice before falling through made
/// every click wait through the same failure, which read as Wynnie
/// thinking forever. So the model that last answered is remembered for
/// the session and tried first, one try per model, and a switch happens
/// only on a retryable error.
const MODELS: &[&str] = &["gemini-flash-latest", "gemini-flash-lite-latest"];
/// Which model last answered, remembered for the session so following
/// requests go straight to the one that works.
static PREFERRED_MODEL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The order one request tries the models in: the one that last
/// answered first, then the rest.
fn model_order(preferred: usize) -> Vec<usize> {
    let first = preferred.min(MODELS.len() - 1);
    let mut order = vec![first];
    order.extend((0..MODELS.len()).filter(|at| *at != first));
    order
}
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
    /// The media could not be prepared locally (e.g. no ffmpeg to
    /// sample video frames, or the file is too large/unreadable).
    LocalMedia(String),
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

/// The prompt behind Ask in a document viewer: the question, with the
/// document's own text (a PDF's pages, a spreadsheet's cells) as the
/// only source. The text is cut to the same cap as any other prompt.
pub fn document_prompt(question: &str, name: &str, text: &str) -> String {
    format!(
        "Answer the question about this document, using only the          document text below. Answer in the same language as the          question, clearly and briefly. If the document does not say,          say so instead of guessing.\n\nDocument: {name}\n\n{}\n\n         Question: {}",
        capped(text),
        capped(question.trim())
    )
}

/// One request, on the calling thread: the panel spawns a thread for it
/// through [`ask`]. The key travels in the `x-goog-api-key` header,
/// never in the address, and neither it nor the prompt is logged.
/// Whether another try (or the next model) could plausibly answer:
/// a busy model (503 and friends), a rate limit, a retired model name,
/// or a request that never arrived. A rejected key or a blocked prompt
/// would fail the same way every time, so those stop at once.
fn retryable(error: &Error) -> bool {
    match error {
        Error::Network => true,
        Error::Http { status, .. } => matches!(status, 404 | 408 | 429 | 500 | 502 | 503 | 504),
        Error::Blocked | Error::Empty | Error::BadResponse | Error::LocalMedia(_) => false,
    }
}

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
    let mut last = Error::Network;
    // One try per model per round, starting from the model that last
    // answered: a busy model is left at once for the quieter one
    // instead of being retried first, and whichever answers becomes
    // the model every following request starts from. A second round
    // only happens when every model failed retryably.
    let preferred = PREFERRED_MODEL.load(std::sync::atomic::Ordering::Relaxed);
    for round in 0..2 {
        if round > 0 {
            // A breath before the second round: the 503 is Google
            // saying the models are swamped right now, and hammering
            // them helps nobody.
            std::thread::sleep(Duration::from_millis(800));
        }
        for at in model_order(preferred) {
            let model = MODELS[at];
            let answer = client
                .post(format!("{ENDPOINT}/{model}:generateContent"))
                .header("x-goog-api-key", key.trim())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.clone())
                .send()
                .map_err(|_| Error::Network)
                .and_then(|response| {
                    let status = response.status().as_u16();
                    response
                        .text()
                        .map_err(|_| Error::Network)
                        .and_then(|body| parse_response(status, &body))
                });
            match answer {
                Ok(text) => {
                    PREFERRED_MODEL.store(at, std::sync::atomic::Ordering::Relaxed);
                    return Ok(text);
                }
                Err(error) if retryable(&error) => last = error,
                Err(error) => return Err(error),
            }
        }
    }
    Err(last)
}

/// Wynnie beside an open document (PDF or spreadsheet): the panel's
/// state, kept with the viewer so closing the document drops it. The
/// drawing lives in `ui::wynnie_doc`; this is only the state machine.
#[derive(Default)]
pub struct DocPanel {
    pub open: bool,
    pub question: String,
    pub answer: Option<Result<String, Error>>,
    pub waiting: Option<std::sync::Arc<std::sync::Mutex<Option<Receiver<Result<String, Error>>>>>>,
    pub focus_question: bool,
    /// This document's earlier questions and Wynnie's answers, oldest
    /// first. Wynne asked (2026-12-18) that reopening the same PDF or
    /// spreadsheet brings its Wynnie chat back, and that it can be
    /// deleted. Kept in one small file in the config folder, keyed by
    /// the document, never sent anywhere.
    pub history: Vec<(String, String)>,
    /// The question whose answer is on its way, so it can join the
    /// history when the answer lands.
    pub pending_question: Option<String>,
    history_file: Option<std::path::PathBuf>,
    doc_key: Option<String>,
}

/// Which document a history belongs to: its name and size, so the
/// same leger opened again — even from another chat's copy — finds
/// its chat, while a different document does not inherit it.
fn doc_key(name: &str, path: &std::path::Path) -> String {
    let size = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
    format!("{}|{size}", name.trim().to_lowercase())
}

type DocHistories = std::collections::BTreeMap<String, Vec<(String, String)>>;

fn load_histories(file: &std::path::Path) -> DocHistories {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_histories(file: &std::path::Path, histories: &DocHistories) {
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string(histories) {
        let _ = std::fs::write(file, text);
    }
}

impl DocPanel {
    pub fn loading(&self) -> bool {
        self.waiting.is_some()
    }

    /// Collects a finished answer; answers whether one landed.
    pub fn poll(&mut self) -> bool {
        let Some(waiting) = &self.waiting else {
            return false;
        };
        let received = waiting
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|receiver| receiver.try_recv());
        match received {
            Some(Ok(answer)) => {
                if let (Some(question), Ok(text)) = (self.pending_question.take(), &answer) {
                    self.history.push((question, text.clone()));
                    // A document's chat stays bounded; the oldest
                    // exchanges go first.
                    if self.history.len() > 50 {
                        self.history.drain(..self.history.len() - 50);
                    }
                    self.save_history();
                }
                self.answer = Some(answer);
                self.waiting = None;
                true
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.answer = Some(Err(Error::Network));
                self.waiting = None;
                true
            }
            _ => false,
        }
    }

    /// Points the panel at a document's saved chat, loading it once.
    /// Called every frame by the viewer; only the first call for a
    /// document reads the file.
    pub fn attach_history(&mut self, file: std::path::PathBuf, name: &str, path: &std::path::Path) {
        let key = doc_key(name, path);
        if self.doc_key.as_deref() == Some(key.as_str()) {
            return;
        }
        self.history = load_histories(&file).remove(&key).unwrap_or_default();
        self.history_file = Some(file);
        self.doc_key = Some(key);
    }

    fn save_history(&self) {
        let (Some(file), Some(key)) = (&self.history_file, &self.doc_key) else {
            return;
        };
        let mut histories = load_histories(file);
        if self.history.is_empty() {
            histories.remove(key);
        } else {
            histories.insert(key.clone(), self.history.clone());
        }
        save_histories(file, &histories);
    }

    /// Deletes this document's Wynnie chat, here and on disk.
    pub fn clear_history(&mut self) {
        self.history.clear();
        self.answer = None;
        self.save_history();
    }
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

/// One media answer: words, and an edited picture when Wynnie made one.
#[derive(Clone, Debug)]
pub struct MediaAnswer {
    pub text: String,
    pub image: Option<(String, Vec<u8>)>,
}

const IMAGE_MODEL: &str = "gemini-2.5-flash-image";

fn media_request_body(prompt: &str, images: &[(String, Vec<u8>)], edit: bool) -> serde_json::Value {
    use base64::Engine as _;
    let mut parts = vec![serde_json::json!({ "text": capped(prompt) })];
    for (mime, bytes) in images {
        parts.push(serde_json::json!({
            "inlineData": {
                "mimeType": mime,
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            }
        }));
    }
    let mut body = serde_json::json!({
        "systemInstruction": { "parts": [{ "text": PERSONA }] },
        "contents": [{ "parts": parts }],
    });
    if edit {
        body["generationConfig"] = serde_json::json!({
            "responseModalities": ["TEXT", "IMAGE"]
        });
    }
    body
}

fn parse_media_response(status: u16, body: &str) -> Result<MediaAnswer, Error> {
    use base64::Engine as _;
    // Reuse the text parser's error handling by checking image parts
    // first; a reply with only a picture is a fine edit answer.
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
    if value.get("error").is_some() || !(200..300).contains(&status) {
        return parse_response(status, body).map(|text| MediaAnswer { text, image: None });
    }
    let parts = value
        .get("candidates")
        .and_then(serde_json::Value::as_array)
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut text = String::new();
    let mut image = None;
    for part in &parts {
        if let Some(words) = part.get("text").and_then(serde_json::Value::as_str) {
            text.push_str(words);
        }
        let inline = part.get("inlineData").or_else(|| part.get("inline_data"));
        if let Some(inline) = inline
            && let Some(data) = inline.get("data").and_then(serde_json::Value::as_str)
            && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data)
            && !bytes.is_empty()
        {
            let mime = inline
                .get("mimeType")
                .or_else(|| inline.get("mime_type"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("image/png")
                .to_owned();
            image = Some((mime, bytes));
        }
    }
    if image.is_some() || !text.trim().is_empty() {
        return Ok(MediaAnswer {
            text: text.trim().to_owned(),
            image,
        });
    }
    parse_response(status, body).map(|text| MediaAnswer { text, image: None })
}

/// Whether a free prompt asks Wynnie to change the picture itself
/// (edit/enhance/anime/…) rather than answer about it (OCR/ask).
pub fn wants_image_edit(prompt: &str) -> bool {
    let lower = prompt.to_lowercase();
    [
        "edit",
        "anime",
        "ubah",
        "jadikan",
        "jadi ",
        "lebih jelas",
        "perjelas",
        "enhance",
        "sharpen",
        "hapus latar",
        "ganti latar",
        "remove background",
        "kartun",
        "cartoon",
        "lukisan",
        "painting",
        "stiker",
        "sticker",
        "warnai",
        "colorize",
        "perbaiki foto",
        "fix this photo",
        "make it",
        "turn it",
        "convert",
        "sketsa",
        "sketch",
    ]
    .iter()
    .any(|word| lower.contains(word))
        && !lower.contains("ocr")
        && !lower.contains("baca teks")
        && !lower.contains("salin teks")
}

fn ask_media_blocking(
    key: &str,
    prompt: &str,
    images: &[(String, Vec<u8>)],
    edit: bool,
) -> Result<MediaAnswer, Error> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .user_agent(concat!("We-App/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120));
    if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder = builder.proxy(proxy);
    }
    let client = builder.build().map_err(|_| Error::Network)?;
    let body = serde_json::to_string(&media_request_body(prompt, images, edit))
        .map_err(|_| Error::BadResponse)?;
    let models: Vec<&str> = if edit {
        vec![IMAGE_MODEL]
    } else {
        MODELS.to_vec()
    };
    let mut last = Error::Network;
    for round in 0..2 {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(800));
        }
        for model in &models {
            let answer = client
                .post(format!("{ENDPOINT}/{model}:generateContent"))
                .header("x-goog-api-key", key.trim())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.clone())
                .send()
                .map_err(|_| Error::Network)
                .and_then(|response| {
                    let status = response.status().as_u16();
                    response
                        .text()
                        .map_err(|_| Error::Network)
                        .and_then(|body| parse_media_response(status, &body))
                });
            match answer {
                Ok(answer) => {
                    if edit && answer.image.is_none() {
                        // The edit model answered with words only: say
                        // so honestly instead of pretending an edit.
                        return Ok(answer);
                    }
                    return Ok(answer);
                }
                Err(error) if retryable(&error) => last = error,
                Err(error) => return Err(error),
            }
        }
    }
    Err(last)
}

/// Asks Wynnie about (or to edit) pictures on a thread of its own.
/// Images are (mime, bytes); a video arrives as sampled frames.
pub fn ask_media(
    key: String,
    prompt: String,
    images: Vec<(String, Vec<u8>)>,
    edit: bool,
    ctx: egui::Context,
) -> Receiver<Result<MediaAnswer, Error>> {
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        let answer = ask_media_blocking(&key, &prompt, &images, edit);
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
    fn a_busy_model_is_retried_and_a_bad_key_is_not() {
        // The 503 Wynne hit: Flash swamped, so the request must fall
        // through to the next model instead of failing the click.
        assert!(retryable(&Error::Http {
            status: 503,
            message: Some("high demand".into()),
        }));
        assert!(retryable(&Error::Http {
            status: 429,
            message: None,
        }));
        assert!(retryable(&Error::Network));
        assert!(!retryable(&Error::Http {
            status: 400,
            message: Some("API key not valid".into()),
        }));
        assert!(!retryable(&Error::Blocked));
        assert_eq!(MODELS[0], "gemini-flash-latest");
        assert!(MODELS.len() > 1, "a fallback model must exist");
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
    fn the_model_that_answered_is_tried_first() {
        // Wynne's rule: stick with the normal one, switch only on error.
        assert_eq!(model_order(0), vec![0, 1]);
        assert_eq!(model_order(1), vec![1, 0]);
        assert_eq!(model_order(99), vec![1, 0]);
    }

    #[test]
    fn a_document_question_carries_the_document() {
        let prompt = document_prompt("Siapa total tertinggi?", "Leger.pdf", "Abdul 1204");
        assert!(prompt.contains("Document: Leger.pdf"));
        assert!(prompt.contains("Abdul 1204"));
        assert!(prompt.ends_with("Question: Siapa total tertinggi?"));
    }

    #[test]
    fn media_body_carries_image_parts_and_edit_modalities() {
        let body = media_request_body(
            "baca teksnya",
            &[("image/jpeg".into(), vec![1, 2, 3])],
            true,
        );
        assert_eq!(
            body["contents"][0]["parts"][1]["inlineData"]["mimeType"],
            "image/jpeg"
        );
        assert_eq!(
            body["generationConfig"]["responseModalities"],
            serde_json::json!(["TEXT", "IMAGE"])
        );
        assert!(wants_image_edit("jadikan anime"));
        assert!(!wants_image_edit("OCR baca teks di foto ini"));
    }

    #[test]
    fn a_huge_message_is_cut_before_it_is_sent() {
        let huge = "a".repeat(MAX_PROMPT_CHARS + 500);
        let prompt = translate_prompt(&huge, "Indonesian");
        assert!(prompt.ends_with("\n[…]"));
        assert!(prompt.chars().count() < MAX_PROMPT_CHARS + 500);
    }
}
