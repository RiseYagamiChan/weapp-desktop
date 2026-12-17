//! The in-app PDF viewer: a document's pages rendered as they really
//! look (see `crate::pdf`), with Save and Open externally beside
//! them. A page the renderer cannot draw falls back to its extracted
//! text, and the viewer says so instead of showing a blank sheet.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::settings::UiDesign;
use crate::theme::{self, Icon};

fn modal_id() -> egui::Id {
    egui::Id::unique("pdf-viewer")
}

/// Draws the open PDF for this frame, if one is open.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut viewer) = app.pdf_viewer.take() else {
        return;
    };
    if viewer.poll() {
        ctx.request_repaint();
    }
    if viewer.busy() {
        // The render thread answers once per page; keep asking until
        // it does, so the page lands without a click.
        ctx.request_repaint_after(std::time::Duration::from_millis(80));
    }
    let palette = app.palette;
    let locale = app.locale;
    let web = app.settings.ui_design == UiDesign::Web;
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(320.0, 820.0);
    let height = (screen.height() - 64.0).clamp(320.0, 980.0);
    let mut actions: Vec<Action> = Vec::new();
    let mut close = false;

    // Keys the modal owns: Escape closes, the arrows turn pages, and
    // +/- zoom the text. Taken before the frame draws so the chat
    // behind never sees them.
    let pages = viewer.page_count();
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if !modifiers.is_none() {
                return true;
            }
            match key {
                egui::Key::Escape => {
                    close = true;
                    false
                }
                egui::Key::ArrowRight | egui::Key::PageDown => {
                    viewer.page = (viewer.page + 1).min(pages.saturating_sub(1));
                    false
                }
                egui::Key::ArrowLeft | egui::Key::PageUp => {
                    viewer.page = viewer.page.saturating_sub(1);
                    false
                }
                egui::Key::Plus | egui::Key::Equals => {
                    viewer.zoom = (viewer.zoom * 1.15).min(3.0);
                    false
                }
                egui::Key::Minus => {
                    viewer.zoom = (viewer.zoom / 1.15).max(0.5);
                    false
                }
                _ => true,
            }
        });
        // Ctrl+wheel (a pinch reports the same) zooms the page text.
        let zoom = input.zoom_delta();
        if (zoom - 1.0).abs() > f32::EPSILON {
            viewer.zoom = (viewer.zoom * zoom).clamp(0.5, 3.0);
        }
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
    let response = egui::Modal::new(modal_id())
        .frame(frame)
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_height(height);
            ui.spacing_mut().item_spacing.y = 0.0;

            // Header: the file, its page, and what can be done with it.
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
                        let (tile, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(34.0), egui::Sense::hover());
                        ui.painter().circle_filled(
                            tile.center(),
                            17.0,
                            palette.accent.gamma_multiply(0.16),
                        );
                        theme::paint_icon(ui, Icon::FileText, tile, 18.0, palette.accent);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.set_max_width((width - 330.0).max(120.0));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&viewer.name)
                                        .font(theme::semibold(14.5))
                                        .color(palette.text),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            let detail = if pages > 0 {
                                gettext(locale, "Page {page} of {pages}")
                                    .replace("{page}", &(viewer.page + 1).to_string())
                                    .replace("{pages}", &pages.to_string())
                            } else {
                                gettext(locale, "PDF document").into_owned()
                            };
                            theme::text(ui, detail, theme::regular(12.0), palette.secondary);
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
                            if theme::icon_button(
                                ui,
                                Icon::Plus,
                                15.0,
                                palette.secondary,
                                palette.text,
                                gettext(locale, "Zoom in").as_ref(),
                            )
                            .clicked()
                            {
                                viewer.zoom = (viewer.zoom * 1.15).min(3.0);
                            }
                            theme::text(
                                ui,
                                format!("{:.0}%", viewer.zoom * 100.0),
                                theme::medium(12.5),
                                palette.secondary,
                            );
                            if theme::icon_button(
                                ui,
                                Icon::Minus,
                                15.0,
                                palette.secondary,
                                palette.text,
                                gettext(locale, "Zoom out").as_ref(),
                            )
                            .clicked()
                            {
                                viewer.zoom = (viewer.zoom / 1.15).max(0.5);
                            }
                        });
                    });
                });

            // The page itself, rendered as it really looks, centred
            // on its own sheet. Zoom widens it past the viewer and
            // the scroll area pans; a page that did not render shows
            // its extracted text instead of a blank sheet.
            let body_height = (height - 118.0).max(160.0);
            egui::ScrollArea::both()
                .id_salt(("pdf-page", viewer.page))
                .max_height(body_height)
                .auto_shrink([false, false])
                // egui drags only on touch screens by default; a zoomed
                // page must pan under the mouse too.
                .scroll_source(egui::scroll_area::ScrollSource {
                    drag: egui::scroll_area::DragScroll::Always,
                    ..Default::default()
                })
                .on_hover_cursor(egui::CursorIcon::Grab)
                .on_drag_cursor(egui::CursorIcon::Grabbing)
                .show(ui, |ui| {
                    Frame::new()
                        .inner_margin(Margin::symmetric(18, 14))
                        .show(ui, |ui| {
                            let sheet = (width - 36.0).max(200.0);
                            ui.set_min_width(sheet);
                            if let Some((page, image)) = &viewer.image
                                && *page == viewer.page
                            {
                                let size = image.resolution();
                                if viewer
                                    .texture
                                    .as_ref()
                                    .is_none_or(|(at, _)| *at != viewer.page)
                                {
                                    let texture = ui.ctx().load_texture(
                                        format!("pdf-page-{}", viewer.page),
                                        image.clone(),
                                        egui::TextureOptions::LINEAR,
                                    );
                                    viewer.texture = Some((viewer.page, texture));
                                }
                                if let Some((_, texture)) = &viewer.texture {
                                    let shown = (sheet * viewer.zoom).max(120.0);
                                    let ratio = size[1] as f32 / size[0].max(1) as f32;
                                    ui.vertical_centered(|ui| {
                                        ui.add(
                                            egui::Image::new(egui::load::SizedTexture::new(
                                                texture.id(),
                                                egui::vec2(shown, shown * ratio),
                                            ))
                                            .corner_radius(4),
                                        );
                                    });
                                }
                            } else if viewer.render_error.is_none() {
                                ui.horizontal(|ui| {
                                    theme::spinner(ui, 16.0, palette.accent);
                                    theme::text(
                                        ui,
                                        gettext(locale, "Reading the PDF…"),
                                        theme::regular(13.5),
                                        palette.secondary,
                                    );
                                });
                            } else {
                                match &viewer.pages {
                                    None => {
                                        ui.horizontal(|ui| {
                                            theme::spinner(ui, 16.0, palette.accent);
                                            theme::text(
                                                ui,
                                                gettext(locale, "Reading the PDF…"),
                                                theme::regular(13.5),
                                                palette.secondary,
                                            );
                                        });
                                    }
                                    Some(Err(error)) => {
                                        theme::paragraph(
                                            ui,
                                            gettext(locale, "Could not read this PDF: {error}")
                                                .replace("{error}", error),
                                            theme::regular(13.5),
                                            palette.danger,
                                        );
                                    }
                                    Some(Ok(pages)) => {
                                        let text = pages
                                            .get(viewer.page)
                                            .map(String::as_str)
                                            .unwrap_or_default();
                                        if text.trim().is_empty() {
                                            theme::paragraph(
                                                ui,
                                                gettext(
                                                    locale,
                                                    "This page could not be drawn or read. \
                                                     Save it or open it in another app to see \
                                                     it as it looks.",
                                                ),
                                                theme::regular(13.5),
                                                palette.secondary,
                                            );
                                        } else {
                                            Frame::new()
                                                .fill(palette.bubble_in)
                                                .stroke(Stroke::new(1.0, palette.outline))
                                                .corner_radius(CornerRadius::same(10))
                                                .inner_margin(Margin::symmetric(22, 18))
                                                .show(ui, |ui| {
                                                    ui.set_width(sheet - 44.0);
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(text)
                                                                .font(theme::regular(
                                                                    14.0 * viewer.zoom,
                                                                ))
                                                                .color(palette.text),
                                                        )
                                                        .wrap()
                                                        .selectable(true),
                                                    );
                                                });
                                        }
                                    }
                                }
                            }
                        });
                });

            // Footer: page turns, and the honest limit of the view.
            Frame::new()
                .inner_margin(Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let previous = ui
                            .add_enabled_ui(viewer.page > 0, |ui| {
                                theme::soft_button(
                                    ui,
                                    &palette,
                                    Some(Icon::ChevronLeft),
                                    gettext(locale, "Previous page").as_ref(),
                                    false,
                                )
                            })
                            .inner;
                        if previous.clicked() {
                            viewer.page = viewer.page.saturating_sub(1);
                        }
                        let next = ui
                            .add_enabled_ui(pages > 0 && viewer.page + 1 < pages, |ui| {
                                theme::soft_button(
                                    ui,
                                    &palette,
                                    Some(Icon::ChevronRight),
                                    gettext(locale, "Next page").as_ref(),
                                    false,
                                )
                            })
                            .inner;
                        if next.clicked() {
                            viewer.page = (viewer.page + 1).min(pages.saturating_sub(1));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            theme::text(
                                ui,
                                gettext(locale, "Rendered in We-App, page as it looks."),
                                theme::regular(11.5),
                                palette.dim,
                            );
                        });
                    });
                });
        });
    if response.should_close() {
        close = true;
    }
    app.actions.extend(actions);
    if close {
        app.actions.push(Action::ClosePdfViewer);
    } else {
        app.pdf_viewer = Some(viewer);
    }
}
