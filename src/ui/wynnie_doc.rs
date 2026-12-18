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
) {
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
        if let Some(answer) = &panel.answer {
            match answer {
                Ok(text) => {
                    egui::ScrollArea::vertical()
                        .id_salt("wynnie-doc-answer")
                        .max_height((height - 230.0).max(120.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(text)
                                        .font(theme::regular(13.5))
                                        .color(palette.text),
                                )
                                .wrap()
                                .selectable(true),
                            );
                        });
                    if theme::soft_button(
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
                Err(error) => {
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
