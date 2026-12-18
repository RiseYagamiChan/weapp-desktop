//! The in-app spreadsheet viewer: a workbook's sheets as tables,
//! with Save and Open externally beside them. Values only (see
//! `crate::spreadsheet`) — colours and styling do not survive, and
//! the viewer says so instead of pretending to be Excel.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::settings::UiDesign;
use crate::theme::{self, Icon};

fn modal_id() -> egui::Id {
    egui::Id::unique("sheet-viewer")
}

/// Draws the open spreadsheet for this frame, if one is open.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut viewer) = app.sheet_viewer.take() else {
        return;
    };
    if viewer.poll() {
        ctx.request_repaint();
    }
    if viewer.busy() {
        ctx.request_repaint_after(std::time::Duration::from_millis(80));
    }
    let palette = app.palette;
    let locale = app.locale;
    let web = app.settings.ui_design == UiDesign::Web;
    let screen = ctx.content_rect();
    // Wynnie's panel stands at the viewer's side, widening the modal
    // rather than covering the table.
    let panel_room = if viewer.wynnie.open {
        super::wynnie_doc::PANEL_WIDTH + 25.0
    } else {
        0.0
    };
    let width = (screen.width() - 48.0).clamp(320.0, 980.0 + panel_room);
    let doc_width = (width - panel_room).max(300.0);
    let height = (screen.height() - 64.0).clamp(320.0, 980.0);
    let mut actions: Vec<Action> = Vec::new();
    let mut close = false;

    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let egui::Event::Key {
                key: egui::Key::Escape,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if modifiers.is_none() {
                close = true;
                false
            } else {
                true
            }
        });
    });

    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(
            1.0,
            if web {
                palette.accent.gamma_multiply(0.35)
            } else {
                palette.outline
            },
        ))
        .corner_radius(CornerRadius::same(if web { 20 } else { theme::RADIUS }))
        .inner_margin(Margin::same(0))
        .shadow(palette.float_shadow());
    let key = app.settings.effective_gemini_key();
    let doc_text = viewer.doc_text();
    let response = egui::Modal::new(modal_id())
        .frame(frame)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_height(height);
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.vertical(|ui| {
                    ui.set_width(doc_width);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    Frame::new()
                        .fill(if web {
                            palette.accent.gamma_multiply(0.10)
                        } else {
                            palette.surface
                        })
                        .corner_radius(CornerRadius {
                            nw: if web { 20 } else { theme::RADIUS },
                            ne: if web { 20 } else { theme::RADIUS },
                            sw: 0,
                            se: 0,
                        })
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (tile, _) = ui.allocate_exact_size(
                                    egui::Vec2::splat(34.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(
                                    tile.center(),
                                    17.0,
                                    palette.accent.gamma_multiply(0.16),
                                );
                                theme::paint_icon(ui, Icon::FileText, tile, 18.0, palette.accent);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.set_max_width((doc_width - 430.0).max(110.0));
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&viewer.name)
                                                .font(theme::semibold(14.5))
                                                .color(palette.text),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                    theme::text(
                                        ui,
                                        gettext(locale, "Spreadsheet"),
                                        theme::regular(12.0),
                                        palette.secondary,
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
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
                                        close = true;
                                    }
                                    if theme::soft_button(
                                        ui,
                                        &palette,
                                        Some(Icon::Download),
                                        gettext(locale, "Save").as_ref(),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        actions.push(Action::SaveAttachmentAs {
                                            path: viewer.path.clone(),
                                            name: viewer.name.clone(),
                                        });
                                    }
                                    if theme::soft_button(
                                        ui,
                                        &palette,
                                        Some(Icon::ExternalLink),
                                        gettext(locale, "Open externally").as_ref(),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        actions.push(Action::OpenFile(viewer.path.clone()));
                                    }
                                    if theme::soft_button(
                                        ui,
                                        &palette,
                                        Some(Icon::MessageCircle),
                                        gettext(locale, "Ask Wynnie").as_ref(),
                                        viewer.wynnie.open,
                                    )
                                    .clicked()
                                    {
                                        viewer.wynnie.open = !viewer.wynnie.open;
                                        viewer.wynnie.focus_question = viewer.wynnie.open;
                                    }
                                });
                            });
                        });

                    // Sheet tabs, when the workbook has more than one.
                    if let Some(Ok(sheets)) = &viewer.sheets
                        && sheets.len() > 1
                    {
                        Frame::new()
                            .inner_margin(Margin::symmetric(14, 6))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    for (at, sheet) in sheets.iter().enumerate() {
                                        let picked = at == viewer.sheet;
                                        let button = egui::Button::new(
                                            egui::RichText::new(&sheet.name)
                                                .font(theme::medium(12.5))
                                                .color(if picked {
                                                    palette.on_accent
                                                } else {
                                                    palette.text
                                                }),
                                        )
                                        .fill(if picked {
                                            palette.accent
                                        } else {
                                            palette.surface
                                        })
                                        .corner_radius(8);
                                        if ui.add(button).clicked() {
                                            viewer.sheet = at;
                                        }
                                    }
                                });
                            });
                    }

                    let body_height = (height - 118.0).max(160.0);
                    egui::ScrollArea::both()
                        .id_salt(("sheet-table", viewer.sheet))
                        .max_height(body_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            Frame::new().inner_margin(Margin::symmetric(14, 10)).show(
                        ui,
                        |ui| match &viewer.sheets {
                            None => {
                                ui.horizontal(|ui| {
                                    theme::spinner(ui, 16.0, palette.accent);
                                    theme::text(
                                        ui,
                                        gettext(locale, "Reading the spreadsheet…"),
                                        theme::regular(13.5),
                                        palette.secondary,
                                    );
                                });
                            }
                            Some(Err(error)) => {
                                theme::paragraph(
                                    ui,
                                    gettext(locale, "Could not read this spreadsheet: {error}")
                                        .replace("{error}", error),
                                    theme::regular(13.5),
                                    palette.danger,
                                );
                            }
                            Some(Ok(sheets)) => {
                                let Some(sheet) = sheets.get(viewer.sheet) else {
                                    return;
                                };
                                if sheet.rows.is_empty() {
                                    theme::paragraph(
                                        ui,
                                        gettext(locale, "This sheet is empty."),
                                        theme::regular(13.5),
                                        palette.secondary,
                                    );
                                    return;
                                }
                                let columns = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
                                // A column as wide as its longest cell,
                                // within reason, so names stay readable
                                // and numbers stay tight.
                                let widths: Vec<f32> = (0..columns)
                                    .map(|column| {
                                        let longest = sheet
                                            .rows
                                            .iter()
                                            .take(200)
                                            .filter_map(|row| row.get(column))
                                            .map(|cell| cell.chars().count())
                                            .max()
                                            .unwrap_or(0);
                                        (longest as f32 * 7.2 + 18.0).clamp(52.0, 280.0)
                                    })
                                    .collect();
                                egui::Grid::new(("sheet-grid", viewer.sheet))
                                    .striped(true)
                                    .spacing([0.0, 0.0])
                                    .show(ui, |ui| {
                                        for (at, row) in sheet.rows.iter().enumerate() {
                                            for column in 0..columns {
                                                let cell =
                                                    row.get(column).map_or("", String::as_str);
                                                let (rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(widths[column], 26.0),
                                                    egui::Sense::hover(),
                                                );
                                                if at == 0 {
                                                    ui.painter().rect_filled(
                                                        rect,
                                                        0,
                                                        palette.accent.gamma_multiply(0.14),
                                                    );
                                                }
                                                ui.painter().rect_stroke(
                                                    rect,
                                                    0,
                                                    Stroke::new(
                                                        0.5,
                                                        palette.outline.gamma_multiply(0.6),
                                                    ),
                                                    egui::StrokeKind::Inside,
                                                );
                                                let mut child = ui.new_child(
                                                    egui::UiBuilder::new()
                                                        .max_rect(
                                                            rect.shrink2(egui::vec2(7.0, 3.0)),
                                                        )
                                                        .layout(Layout::left_to_right(
                                                            Align::Center,
                                                        )),
                                                );
                                                child.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(cell)
                                                            .font(if at == 0 {
                                                                theme::semibold(12.5)
                                                            } else {
                                                                theme::regular(12.5)
                                                            })
                                                            .color(palette.text),
                                                    )
                                                    .truncate()
                                                    .selectable(true),
                                                );
                                            }
                                            ui.end_row();
                                        }
                                    });
                                if sheet.truncated {
                                    ui.add_space(8.0);
                                    theme::paragraph(
                                        ui,
                                        gettext(
                                            locale,
                                            "Only the first rows and columns are shown here. \\
                                             Save it or open it in another app for the rest.",
                                        ),
                                        theme::regular(12.0),
                                        palette.secondary,
                                    );
                                }
                            }
                        },
                    );
                        });

                    Frame::new()
                        .inner_margin(Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            theme::text(
                                ui,
                                gettext(
                                    locale,
                                    "Values only — colours and styling stay in the file.",
                                ),
                                theme::regular(11.5),
                                palette.dim,
                            );
                        });
                });
                if viewer.wynnie.open {
                    ui.add(egui::Separator::default().vertical());
                    Frame::new()
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let name = viewer.name.clone();
                            super::wynnie_doc::side_panel(
                                ui,
                                &mut viewer.wynnie,
                                &palette,
                                locale,
                                key.clone(),
                                &name,
                                doc_text.as_deref(),
                                height - 20.0,
                                &mut actions,
                                app.dirs.config.join("wynnie-doc-history.json"),
                                &viewer.path.clone(),
                            );
                        });
                }
            });
        });
    if response.should_close() {
        close = true;
    }
    app.actions.extend(actions);
    if close {
        app.actions.push(Action::CloseSheetViewer);
    } else {
        app.sheet_viewer = Some(viewer);
    }
}
