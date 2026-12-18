//! Wynnie beside an open document: ask about the PDF or spreadsheet
//! on screen, with the answer in a panel at the viewer's side —
//! Wynne's layout (2026-12-18), tidy beside the document instead of
//! floating over it. The document's text goes to Google only when
//! Ask is clicked, on the reader's own key, and the answer never
//! goes to the chat.

use egui::{Align, Layout};

use crate::gemini::DocPanel;
use crate::i18n::{Locale, gettext};
use crate::model::Action;
use crate::theme::{self, Icon, Palette};

/// How wide the side panel stands.
pub const PANEL_WIDTH: f32 = 300.0;

/// Draws the panel at the viewer's side. `context` is the document's
/// text; `None` while it is still being read, empty when the
/// document has no readable text (a scan). Actions (copy, open
/// settings) are pushed for the app to apply after the frame.
#[allow(clippy::too_many_arguments)]
pub fn side_panel(
    ui: &mut egui::Ui,
    panel: &mut DocPanel,
    palette: &Palette,
    locale: Locale,
    key: Option<String>,
    doc_name: &str,
    context: Option<&str>,
    height: f32,
    actions: &mut Vec<Action>,
    history_file: std::path::PathBuf,
    doc_path: &std::path::Path,
) {
    panel.attach_history(history_file, doc_name, doc_path);
    if panel.poll() {
        ui.ctx().request_repaint();
    }
    if panel.loading() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
    ui.vertical(|ui| {
        ui.set_width(PANEL_WIDTH);
        ui.set_height(height);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal(|ui| {
            theme::icon(ui, Icon::MessageCircle, 17.0, palette.accent);
            theme::text(
                ui,
                gettext(locale, "Ask Wynnie"),
                theme::semibold(15.0),
                palette.text,
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !panel.history.is_empty()
                    && theme::icon_button(
                        ui,
                        Icon::Trash,
                        16.0,
                        palette.secondary,
                        palette.danger,
                        gettext(locale, "Delete this document's Wynnie chat").as_ref(),
                    )
                    .clicked()
                {
                    panel.clear_history();
                }
                if theme::icon_button(
                    ui,
                    Icon::X,
                    16.0,
                    palette.secondary,
                    palette.text,
                    gettext(locale, "Close").as_ref(),
                )
                .clicked()
                {
                    panel.open = false;
                }
            });
        });
        if key.is_none() {
            theme::paragraph(
                ui,
                gettext(locale, "Fill in Wynnie's API key first"),
                theme::semibold(13.5),
                palette.text,
            );
            theme::paragraph(
                ui,
                gettext(
                    locale,
                    "Wynnie runs on your own Gemini API key from Google AI Studio (aistudio.google.com). The key is stored only on this computer, and text is sent to Google only when you click Translate or Ask — nothing is sent automatically, and answers never go to the chat.",
                ),
                theme::regular(13.0),
                palette.secondary,
            );
            if theme::soft_button(
                ui,
                palette,
                Some(Icon::Settings),
                gettext(locale, "Open Settings").as_ref(),
                true,
            )
            .clicked()
            {
                actions.push(Action::ToggleSettings);
                actions.push(Action::SearchSettings("Wynnie".into()));
            }
            return;
        }
        match context {
            None => {
                ui.horizontal(|ui| {
                    theme::spinner(ui, 15.0, palette.accent);
                    theme::text(
                        ui,
                        gettext(locale, "Reading the document text…"),
                        theme::regular(13.0),
                        palette.secondary,
                    );
                });
            }
            Some(text) if text.trim().is_empty() => {
                theme::paragraph(
                    ui,
                    gettext(
                        locale,
                        "This document has no readable text for Wynnie — it may be a scan or a picture.",
                    ),
                    theme::regular(13.0),
                    palette.secondary,
                );
            }
            Some(_) => {}
        }
        let ask_by_enter = ui.memory(|memory| {
            memory.has_focus(egui::Id::unique("wynnie-doc-question"))
        }) && ui.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
        });
        let field = ui.add(
            egui::TextEdit::multiline(&mut panel.question)
                .id(egui::Id::unique("wynnie-doc-question"))
                .hint_text(gettext(locale, "Ask about this document…"))
                .font(theme::regular(13.5))
                .text_color(palette.text)
                .desired_width(f32::INFINITY)
                .desired_rows(2),
        );
        if panel.focus_question {
            field.request_focus();
            panel.focus_question = false;
        }
        let loading = panel.loading();
        let ready = context.is_some_and(|text| !text.trim().is_empty());
        ui.horizontal(|ui| {
            let can_ask = ready && !loading && !panel.question.trim().is_empty();
            if (ui
                .add_enabled(
                    can_ask,
                    egui::Button::new(
                        egui::RichText::new(gettext(locale, "Ask"))
                            .font(theme::semibold(13.0)),
                    ),
                )
                .clicked()
                || (ask_by_enter && can_ask))
                && let (Some(key), Some(text)) = (&key, context)
            {
                let prompt = crate::gemini::document_prompt(&panel.question, doc_name, text);
                let receiver = crate::gemini::ask(key.clone(), prompt, ui.ctx().clone());
                panel.waiting = Some(std::sync::Arc::new(std::sync::Mutex::new(Some(receiver))));
                panel.pending_question = Some(panel.question.trim().to_owned());
                panel.question.clear();
                panel.answer = None;
            }
            if loading {
                ui.spinner();
                theme::text(
                    ui,
                    gettext(locale, "Wynnie is thinking…"),
                    theme::regular(12.5),
                    palette.secondary,
                );
            }
        });
        // The document's Wynnie chat: earlier exchanges first, then
        // the newest answer (which the history already holds once it
        // lands, so it is not drawn twice).
        let last_answer = match &panel.answer {
            Some(Ok(text)) => Some(text.clone()),
            _ => None,
        };
        if !panel.history.is_empty() || panel.answer.is_some() {
            egui::ScrollArea::vertical()
                .id_salt("wynnie-doc-answer")
                .max_height((height - 250.0).max(120.0))
                .auto_shrink([false, true])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    for (question, answer) in &panel.history {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(question)
                                    .font(theme::semibold(13.0))
                                    .color(palette.accent),
                            )
                            .wrap()
                            .selectable(true),
                        );
                        answer_text(ui, palette, answer);
                        ui.add_space(4.0);
                    }
                    if let Some(Err(error)) = &panel.answer {
                        let (said, server_words) =
                            super::conversation::gemini_error_said(locale, error);
                        theme::paragraph(ui, said, theme::regular(13.0), palette.danger);
                        if let Some(server_words) = server_words {
                            theme::paragraph(
                                ui,
                                server_words,
                                theme::regular(12.0),
                                palette.secondary,
                            );
                        }
                    }
                });
            if let Some(text) = &last_answer
                && theme::soft_button(
                    ui,
                    palette,
                    Some(Icon::Copy),
                    gettext(locale, "Copy").as_ref(),
                    false,
                )
                .clicked()
            {
                actions.push(Action::CopyText(text.clone()));
            }
        }
        theme::paragraph(
            ui,
            gettext(locale, "Answers stay in this panel — nothing is sent to the chat."),
            theme::regular(11.5),
            palette.secondary,
        );
    });
}

/// Wynnie's answer drawn tidy: her markdown marks become real bold,
/// lists keep a hanging indent so wrapped lines line up under the
/// words (not under the marker), and headings stand out — instead of
/// the raw `**name**` Wynne saw (2026-12-18).
pub(crate) fn answer_text(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            ui.add_space(4.0);
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(heading) = trimmed.strip_prefix('#') {
            let heading = heading.trim_start_matches('#').trim();
            ui.add(
                egui::Label::new(inline_job(heading, palette, 14.0, true))
                    .wrap()
                    .selectable(true),
            );
            continue;
        }
        let (marker, body) = list_marker(trimmed);
        match marker {
            Some(marker) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_sized(
                        [24.0, 0.0],
                        egui::Label::new(
                            egui::RichText::new(marker)
                                .font(theme::semibold(13.5))
                                .color(palette.secondary),
                        )
                        .selectable(false),
                    );
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(inline_job(body, palette, 13.5, false))
                                .wrap()
                                .selectable(true),
                        );
                    });
                });
            }
            None => {
                ui.add(
                    egui::Label::new(inline_job(trimmed, palette, 13.5, false))
                        .wrap()
                        .selectable(true),
                );
            }
        }
    }
}

/// A list line's marker (`•` or `3.`) and its words, when it is one.
fn list_marker(line: &str) -> (Option<String>, &str) {
    for bullet in ["- ", "* ", "• "] {
        if let Some(body) = line.strip_prefix(bullet) {
            return (Some("•".to_owned()), body.trim_start());
        }
    }
    let digits: usize = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &line[digits..];
        if let Some(body) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return (Some(format!("{}.", &line[..digits])), body.trim_start());
        }
    }
    (None, line)
}

/// One line as a layout job with `**bold**`, `*italic*` and
/// `` `code` `` honoured; unmatched marks stay as written.
fn inline_job(text: &str, palette: &Palette, size: f32, bold_base: bool) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut rest = text;
    let mut bold = bold_base;
    let mut italic = false;
    loop {
        // The next mark of any kind.
        let marks = ["**", "__", "*", "`"];
        let next = marks
            .iter()
            .filter_map(|mark| rest.find(mark).map(|at| (at, *mark)))
            .min_by_key(|(at, _)| *at);
        let Some((at, mark)) = next else {
            push_span(&mut job, rest, palette, size, bold, italic);
            break;
        };
        // A lone mark with no partner is just text.
        if !rest[at + mark.len()..].contains(mark) {
            push_span(
                &mut job,
                &rest[..at + mark.len()],
                palette,
                size,
                bold,
                italic,
            );
            rest = &rest[at + mark.len()..];
            continue;
        }
        push_span(&mut job, &rest[..at], palette, size, bold, italic);
        match mark {
            "**" | "__" => bold = !bold,
            "*" => italic = !italic,
            _ => {}
        }
        rest = &rest[at + mark.len()..];
    }
    job
}

fn push_span(
    job: &mut egui::text::LayoutJob,
    text: &str,
    palette: &Palette,
    size: f32,
    bold: bool,
    italic: bool,
) {
    if text.is_empty() {
        return;
    }
    job.append(
        text,
        0.0,
        egui::text::TextFormat {
            font_id: if bold {
                theme::semibold(size)
            } else {
                theme::regular(size)
            },
            color: palette.text,
            italics: italic,
            ..Default::default()
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_lines_keep_their_marker() {
        assert_eq!(list_marker("- halo").0.as_deref(), Some("•"));
        assert_eq!(list_marker("3. **Sari** – 90").0.as_deref(), Some("3."));
        assert_eq!(list_marker("3. **Sari** – 90").1, "**Sari** – 90");
        assert_eq!(list_marker("biasa saja").0, None);
        assert_eq!(list_marker("2026/2027").0, None);
    }
}
