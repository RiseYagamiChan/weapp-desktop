//! Meta AI / Muse messages.
//!
//! A message that invokes Meta AI arrives wrapped in `bot_invoke_message`, and
//! the bot answers with a `rich_response_message`: a list of parts, each text,
//! code, a table, a formula, an image, or a map. The parts that are text at
//! heart become one text message, code in a WhatsApp monospace block; a reply
//! with none of them shows as an unsupported message rather than vanishing.
//!
//! Newer bot replies (Muse among them) may carry no readable submessages at
//! all: the whole answer then rides in `unifiedResponse.data`, a JSON
//! document (`{"response_id": …, "sections": […]}`) either raw or
//! base64-encoded, whose sections hold `view_model.primitive` text
//! (`GenAIMarkdownTextUXPrimitive` and friends). That used to read as
//! "Tidak didukung: Meta AI reply" here; [`unified_text`] now digs the text
//! out of it. A forwarded bot answer may also arrive wrapped in
//! `botForwardedMessage`, peeled like the invocation wrapper.

use super::*;
use whatsapp_rust::waproto::whatsapp::AIRichResponseMessage;
use whatsapp_rust::waproto::whatsapp::AIRichResponseSubMessage;

/// What an unreadable reply is called in its placeholder.
const UNREADABLE: &str = "Meta AI reply";

/// The message inside a Meta AI invocation, unwrapped like the library's own
/// wrappers.
pub(super) fn invoked(base: &wa::Message) -> Option<&wa::Message> {
    base.bot_invoke_message
        .as_option()
        .and_then(|wrapper| wrapper.message.as_option())
        .map(|inner| inner.base_message())
}

/// The message inside a forwarded bot answer (`botForwardedMessage`),
/// unwrapped the same way.
pub(super) fn forwarded(base: &wa::Message) -> Option<&wa::Message> {
    base.bot_forwarded_message
        .as_option()
        .and_then(|wrapper| wrapper.message.as_option())
        .map(|inner| inner.base_message())
}

/// A rich response as the text it reads as.
pub(super) fn content(reply: &AIRichResponseMessage) -> Content {
    // The unified response (the newer Muse/Meta AI shape), or the copy
    // of it kept for the original recipient. Parsed even when the
    // submessages already read as text: an approval card could ride
    // beside readable words, and its shape is exactly what the log
    // below exists to capture.
    let unified: Vec<serde_json::Value> = [
        reply.unified_response.as_option(),
        reply.original_recipient_metadata.as_option(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|unified| unified.data.as_deref().and_then(unified_json))
    .collect();
    for json in &unified {
        note_interactive_primitives(json);
    }
    let parts: Vec<String> = reply.submessages.iter().filter_map(part).collect();
    if !parts.is_empty() {
        return Content::Text {
            text: parts.join("\n\n"),
            preview: None,
        };
    }
    // No readable submessages: the answer may live only in the unified
    // response.
    for json in &unified {
        if let Some(text) = unified_text(json) {
            return Content::Text {
                text,
                preview: None,
            };
        }
    }
    Content::Unsupported {
        what: UNREADABLE.to_owned(),
    }
}

/// A unified response body as JSON: raw, or base64-encoded.
fn unified_json(data: &[u8]) -> Option<serde_json::Value> {
    use base64::Engine;
    serde_json::from_slice(data).ok().or_else(|| {
        let text = std::str::from_utf8(data).ok()?.trim();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(text)
            .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
            .ok()?;
        serde_json::from_slice(&decoded).ok()
    })
}

/// The text of a unified response: `sections` of view models whose
/// primitives carry the words. Unknown primitives are skipped, never
/// guessed at; a body with no readable text at all is `None`, so the
/// placeholder still shows.
fn unified_text(json: &serde_json::Value) -> Option<String> {
    let mut parts = Vec::new();
    collect_unified(json, &mut parts);
    // The same words can ride twice (a section and its embedded screen);
    // keep the first copy of each part, in order.
    let mut seen = std::collections::HashSet::new();
    parts.retain(|part| seen.insert(part.clone()));
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// Whether a primitive's type name looks like something the person is
/// meant to tap or decide on, rather than read.
fn interactive_kind(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    [
        "button",
        "action",
        "approval",
        "approve",
        "permission",
        "consent",
        "confirm",
        "authorize",
        "interactive",
        "card",
        "choice",
        "cta",
    ]
    .iter()
    .any(|word| kind.contains(word))
}

/// The interactive-looking primitives in a unified response, by type
/// name, each with the field names it carries. Schema only — type and
/// field names, never a value — so the log can show what a real
/// approval card is made of (does it carry an id? an action?) without
/// carrying anyone's words. A field name that is not a plain
/// identifier is dropped: it could be content used as a key.
fn interactive_shapes(
    value: &serde_json::Value,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    fn walk(
        value: &serde_json::Value,
        shapes: &mut std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    ) {
        match value {
            serde_json::Value::Array(items) => {
                for item in items {
                    walk(item, shapes);
                }
            }
            serde_json::Value::Object(map) => {
                if let Some(kind) = map.get("__typename").and_then(|kind| kind.as_str())
                    && interactive_kind(kind)
                {
                    let fields = shapes.entry(kind.to_owned()).or_default();
                    fields.extend(
                        map.keys()
                            .filter(|key| {
                                key.len() <= 64
                                    && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            })
                            .cloned(),
                    );
                }
                for child in map.values() {
                    walk(child, shapes);
                }
            }
            _ => {}
        }
    }
    let mut shapes = std::collections::BTreeMap::new();
    walk(value, &mut shapes);
    shapes
}

/// Logs each distinct interactive shape a bot reply carries, once per
/// run, and says whether this call logged. An approval card (Muse
/// asking before it acts) would ride in the unified response as a
/// primitive this reader does not know, and neither its format nor
/// its reply protocol is in the pinned library — the unified
/// response is opaque `bytes` there, with no GenAI schema at all.
/// Standard interactive buttons already work through `interactive`,
/// but inventing an answer for an unknown primitive could approve
/// the wrong thing, so until a real card's shape is on record here,
/// the card reads as text and the decision stays on the phone.
fn note_interactive_primitives(json: &serde_json::Value) -> bool {
    let shapes = interactive_shapes(json);
    if shapes.is_empty() {
        return false;
    }
    let signature = shapes
        .iter()
        .map(|(kind, fields)| {
            format!(
                "{kind}{{{}}}",
                fields.iter().cloned().collect::<Vec<_>>().join(",")
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    static LOGGED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    let mut logged = LOGGED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !logged.insert(signature.clone()) {
        return false;
    }
    log::info!("bot reply carries interactive primitives: {signature}");
    true
}

/// Walks a unified response collecting readable text in document order:
/// markdown/label/text primitives, table cells row by row, and code.
/// HTML primitives are markup for a webview, not words, and are skipped.
fn collect_unified(value: &serde_json::Value, parts: &mut Vec<String>) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                collect_unified(item, parts);
            }
        }
        serde_json::Value::Object(map) => {
            let kind = map
                .get("__typename")
                .and_then(|kind| kind.as_str())
                .unwrap_or_default();
            if kind.contains("Html") || kind.contains("HTML") {
                return;
            }
            if kind.contains("Table") {
                if let Some(rows) = map.get("rows").and_then(|rows| rows.as_array()) {
                    let lines: Vec<String> = rows
                        .iter()
                        .filter_map(|row| {
                            let cells = row
                                .get("markdown_cells")
                                .or_else(|| row.get("cells"))
                                .and_then(|cells| cells.as_array())?;
                            let cells: Vec<&str> = cells
                                .iter()
                                .filter_map(|cell| {
                                    cell.as_str()
                                        .or_else(|| cell.get("text").and_then(|t| t.as_str()))
                                })
                                .collect();
                            (!cells.is_empty()).then(|| cells.join(" | "))
                        })
                        .collect();
                    if !lines.is_empty() {
                        parts.push(lines.join("\n"));
                        return;
                    }
                }
            }
            if kind.contains("Code") {
                if let Some(code) = map
                    .get("code")
                    .or_else(|| map.get("code_content"))
                    .and_then(|code| code.as_str())
                    .filter(|code| !code.trim().is_empty())
                {
                    parts.push(format!("```\n{}\n```", code.trim_matches('\n')));
                    return;
                }
            }
            // A text-bearing primitive: its `text` is the words. Other
            // objects (sections, view models, citations, sources) are
            // walked through, but their own stray `text` fields (a source
            // title, a chip label) are not the answer.
            let text_bearing = kind.contains("MarkdownText")
                || kind.contains("TextPrimitive")
                || kind.contains("LabelPrimitive")
                || kind.is_empty() && map.contains_key("primitive");
            if text_bearing
                && let Some(text) = map
                    .get("text")
                    .and_then(|text| text.as_str())
                    .filter(|text| !text.trim().is_empty())
            {
                parts.push(text.trim_end().to_owned());
            }
            for (key, child) in map {
                // Citations/sources and suggested prompts are furniture
                // around the answer, not the answer.
                if matches!(
                    key.as_str(),
                    "trusted_sources"
                        | "sources"
                        | "citations"
                        | "suggested_prompts"
                        | "inline_entities"
                        | "response_id"
                ) {
                    continue;
                }
                if key != "text" {
                    collect_unified(child, parts);
                }
            }
        }
        _ => {}
    }
}

fn part(part: &AIRichResponseSubMessage) -> Option<String> {
    let mut pieces = Vec::new();
    if let Some(text) = part
        .message_text
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(code) = part.code_metadata.as_option() {
        let body: String = code
            .code_blocks
            .iter()
            .filter_map(|block| block.code_content.as_deref())
            .collect();
        let body = body.trim_matches('\n');
        if !body.trim().is_empty() {
            pieces.push(format!("```\n{body}\n```"));
        }
    }
    if let Some(table) = part.table_metadata.as_option() {
        let rows = table
            .title
            .iter()
            .filter(|title| !title.trim().is_empty())
            .cloned()
            .chain(
                table
                    .rows
                    .iter()
                    .filter(|row| !row.items.is_empty())
                    .map(|row| row.items.join(" | ")),
            )
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            pieces.push(rows.join("\n"));
        }
    }
    if let Some(text) = part
        .latex_metadata
        .as_option()
        .and_then(|latex| latex.text.as_deref())
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    if let Some(map) = part.map_metadata.as_option() {
        let pins: Vec<String> = map
            .annotations
            .iter()
            .filter_map(|pin| {
                let title = pin.title.as_deref().filter(|t| !t.trim().is_empty());
                let body = pin.body.as_deref().filter(|t| !t.trim().is_empty());
                match (title, body) {
                    (Some(title), Some(body)) => Some(format!("{title}: {body}")),
                    (Some(title), None) => Some(title.to_owned()),
                    (None, Some(body)) => Some(body.to_owned()),
                    (None, None) => None,
                }
            })
            .collect();
        if !pins.is_empty() {
            pieces.push(pins.join("\n"));
        }
    }
    if let Some(items) = part.content_items_metadata.as_option() {
        let titles: Vec<String> = items
            .items_metadata
            .iter()
            .filter_map(|item| match &item.ai_rich_response_content_item {
                Some(
                    whatsapp_rust::waproto::whatsapp::ai_rich_response_content_items_metadata::ai_rich_response_content_item_metadata::AiRichResponseContentItem::ReelItem(reel),
                ) => reel
                    .title
                    .clone()
                    .filter(|title| !title.trim().is_empty()),
                _ => None,
            })
            .collect();
        if !titles.is_empty() {
            pieces.push(titles.join("\n"));
        }
    }
    if let Some(text) = part
        .image_metadata
        .as_option()
        .and_then(|image| image.image_text.as_deref())
        .filter(|text| !text.trim().is_empty())
    {
        pieces.push(text.trim_end().to_owned());
    }
    (!pieces.is_empty()).then(|| pieces.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::waproto::whatsapp::{
        AIRichResponseCodeMetadata, AIRichResponseMapMetadata, AIRichResponseTableMetadata,
        ai_rich_response_code_metadata::AIRichResponseCodeBlock,
        ai_rich_response_table_metadata::AIRichResponseTableRow,
    };

    fn text(text: &str) -> AIRichResponseSubMessage {
        {
            let mut proto = AIRichResponseSubMessage::default();
            proto.message_text = Some(text.into());
            proto
        }
    }

    fn reply(parts: Vec<AIRichResponseSubMessage>) -> wa::Message {
        {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = parts;
                proto
            });
            // Bot replies carry their bot metadata here.
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        }
    }

    #[test]
    fn a_rich_reply_reads_as_one_text_message() {
        let code = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.code_metadata = MessageField::some({
                let mut proto = AIRichResponseCodeMetadata::default();
                proto.code_language = Some("rust".into());
                proto.code_blocks = ["fn main() ", "{}", "\n"]
                    .into_iter()
                    .map(|piece| {
                        let mut proto = AIRichResponseCodeBlock::default();
                        proto.code_content = Some(piece.into());
                        proto
                    })
                    .collect();
                proto
            });
            proto
        };
        let table = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.table_metadata = MessageField::some({
                let mut proto = AIRichResponseTableMetadata::default();
                proto.title = Some("Planets".into());
                proto.rows = vec![
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Name".into(), "Moons".into()];
                        proto.is_heading = Some(true);
                        proto
                    },
                    {
                        let mut proto = AIRichResponseTableRow::default();
                        proto.items = vec!["Mars".into(), "2".into()];
                        proto.is_heading = None;
                        proto
                    },
                ];
                proto
            });
            proto
        };
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        let message = reply(vec![text("Here you go:\n"), code, table, map]);
        assert_eq!(
            classify(&message),
            Some(Content::text(
                "Here you go:\n\n```\nfn main() {}\n```\n\nPlanets\nName | Moons\nMars | 2"
            ))
        );
    }

    #[test]
    fn a_reply_without_readable_parts_is_a_placeholder() {
        let map = {
            let mut proto = AIRichResponseSubMessage::default();
            proto.map_metadata = MessageField::some(AIRichResponseMapMetadata::default());
            proto
        };
        for message in [reply(Vec::new()), reply(vec![map, text("  ")])] {
            assert_eq!(
                classify(&message),
                Some(Content::Unsupported {
                    what: UNREADABLE.into()
                })
            );
        }
    }

    #[test]
    fn a_reply_keeps_its_quote() {
        let message = {
            let mut proto = wa::Message::default();
            proto.rich_response_message = MessageField::some({
                let mut proto = AIRichResponseMessage::default();
                proto.submessages = vec![text("Answer")];
                proto.context_info = MessageField::some({
                    let mut proto = wa::ContextInfo::default();
                    proto.stanza_id = Some("question".into());
                    proto
                });
                proto
            });
            proto
        };
        assert_eq!(
            context_of(&message).and_then(|context| context.stanza_id.as_deref()),
            Some("question")
        );
    }

    #[test]
    fn an_invocation_shows_the_message_inside_it() {
        let invocation = {
            let mut proto = wa::Message::default();
            proto.bot_invoke_message = MessageField::some({
                let mut proto = wa::message::FutureProofMessage::default();
                proto.message = MessageField::some({
                    let mut proto = wa::Message::default();
                    proto.extended_text_message = MessageField::some({
                        let mut proto = wa::message::ExtendedTextMessage::default();
                        proto.text = Some("@Meta AI what is a moth?".into());
                        proto.context_info = MessageField::some({
                            let mut proto = wa::ContextInfo::default();
                            proto.mentioned_jid = vec!["fixture@bot".into()];
                            proto
                        });
                        proto
                    });
                    proto
                });
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(
            classify(&invocation),
            Some(Content::text("@Meta AI what is a moth?"))
        );
        assert_eq!(mentioned_of(&invocation), ["fixture@bot"]);
    }

    #[test]
    fn a_unified_only_reply_reads_as_text_raw_or_base64() {
        use base64::Engine;
        let body = serde_json::json!({
            "response_id": "fixture",
            "sections": [
                {"__typename": "GenAIUnifiedResponseSection",
                 "view_model": {"__typename": "GenAISingleLayoutViewModel",
                   "primitive": {"__typename": "GenAIMarkdownTextUXPrimitive",
                                 "text": "Halo dari Muse"}}},
                {"view_model": {"primitives": [
                   {"__typename": "GenAIMarkdownTextUXPrimitive", "text": "Baris kedua"}]}},
            ],
            "trusted_sources": [{"text": "bukan jawaban"}],
        })
        .to_string();
        for data in [
            body.clone().into_bytes(),
            base64::engine::general_purpose::STANDARD
                .encode(&body)
                .into_bytes(),
        ] {
            let message = {
                let mut proto = wa::Message::default();
                proto.rich_response_message = MessageField::some({
                    let mut proto = AIRichResponseMessage::default();
                    proto.unified_response = MessageField::some({
                        let mut proto =
                            whatsapp_rust::waproto::whatsapp::AIRichResponseUnifiedResponse::default();
                        proto.data = Some(data);
                        proto
                    });
                    proto
                });
                proto
            };
            assert_eq!(
                classify(&message),
                Some(Content::text("Halo dari Muse\n\nBaris kedua"))
            );
        }
    }

    #[test]
    fn a_forwarded_bot_reply_is_unwrapped() {
        let message = {
            let mut proto = wa::Message::default();
            proto.bot_forwarded_message = MessageField::some({
                let mut proto = wa::message::FutureProofMessage::default();
                proto.message = MessageField::some(reply(vec![text("Jawaban")]));
                proto
            });
            proto
        };
        assert_eq!(classify(&message), Some(Content::text("Jawaban")));
    }

    #[test]
    fn unknown_content_with_context_info_is_a_placeholder_and_metadata_alone_is_not() {
        let unknown = {
            let mut proto = wa::Message::default();
            proto.music_message = MessageField::some({
                let mut proto = wa::message::MusicMessage::default();
                proto.song_uri = Some("https://example.invalid/song".into());
                proto
            });
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert!(matches!(
            classify(&unknown),
            Some(Content::Unsupported { .. })
        ));
        let metadata = {
            let mut proto = wa::Message::default();
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&metadata), None);
        let key_share = {
            let mut proto = wa::Message::default();
            proto.sender_key_distribution_message = MessageField::some(Default::default());
            proto.message_context_info = MessageField::some(wa::MessageContextInfo::default());
            proto
        };
        assert_eq!(classify(&key_share), None);
    }

    /// The evidence log names an interactive primitive's type and
    /// fields — what wiring a real approval card would need — and
    /// nothing else: no label, no id value, no words.
    #[test]
    fn interactive_shapes_name_types_and_fields_never_values() {
        let json = serde_json::json!({
            "sections": [
                {"__typename": "GenAIMarkdownTextUXPrimitive", "text": "Boleh kulakukan?"},
                {"__typename": "GenAIApprovalCardUXPrimitive",
                 "action_id": "rahasia-123",
                 "buttons": [
                    {"__typename": "GenAIButtonUXPrimitive", "label": "Izinkan"},
                    {"__typename": "GenAIButtonUXPrimitive", "label": "Tolak",
                     "kunci dengan spasi": "bukan nama field"},
                 ]},
            ],
        });
        let shapes = interactive_shapes(&json);
        assert_eq!(
            shapes.keys().cloned().collect::<Vec<_>>(),
            ["GenAIApprovalCardUXPrimitive", "GenAIButtonUXPrimitive"]
        );
        assert!(shapes["GenAIApprovalCardUXPrimitive"].contains("action_id"));
        assert!(shapes["GenAIButtonUXPrimitive"].contains("label"));
        assert!(!shapes["GenAIButtonUXPrimitive"].contains("kunci dengan spasi"));
        let logged = format!("{shapes:?}");
        assert!(!logged.contains("rahasia-123"));
        assert!(!logged.contains("Izinkan"));
        assert!(!logged.contains("Boleh kulakukan"));
    }

    #[test]
    fn a_plain_text_reply_has_no_interactive_shape_to_log() {
        let json = serde_json::json!({
            "sections": [
                {"__typename": "GenAIMarkdownTextUXPrimitive", "text": "Halo"},
            ],
        });
        assert!(interactive_shapes(&json).is_empty());
        assert!(!note_interactive_primitives(&json));
    }

    /// Each distinct shape logs once per run, however often history
    /// replay classifies the same card again.
    #[test]
    fn an_interactive_shape_logs_once() {
        let json = serde_json::json!({
            "__typename": "GenAIConsentCardTestOnlyPrimitive",
            "request_id": "fixture",
        });
        assert!(note_interactive_primitives(&json));
        assert!(!note_interactive_primitives(&json));
    }
}
