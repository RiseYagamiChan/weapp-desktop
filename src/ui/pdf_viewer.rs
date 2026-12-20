//! The in-app PDF viewer: a document's pages rendered as they really
//! look (see `crate::pdf`), with Save and Open externally beside
//! them. A page the renderer cannot draw falls back to its extracted
//! text, and the viewer says so instead of showing a blank sheet.
//!
//! The rendered page carries its text layer (see
//! `crate::pdf::TextGlyph`), so words can be swept and copied with
//! Ctrl+C as in any PDF reader, and Wynnie can be asked about the
//! document from a panel at the viewer's side. The cursor stays the
//! normal arrow over the page — Wynne asked for no four-arrow/grab
//! cursor (2026-12-18); a drag on words selects, a drag on empty
//! page pans a zoomed page.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::pdf::TextGlyph;
use crate::settings::UiDesign;
use crate::theme::{self, Icon};

fn modal_id() -> egui::Id {
    egui::Id::unique("pdf-viewer")
}

/// The glyph under a point given as page fractions, or the nearest
/// one within a small reach, so a sweep that starts between words
/// still catches the line.
fn glyph_at(glyphs: &[TextGlyph], x: f32, y: f32) -> Option<usize> {
    let mut nearest: Option<(usize, f32)> = None;
    for (at, glyph) in glyphs.iter().enumerate() {
        if x >= glyph.x - glyph.width * 0.3
            && x <= glyph.x + glyph.width * 1.3
            && y >= glyph.y - glyph.height * 0.3
            && y <= glyph.y + glyph.height * 1.3
        {
            return Some(at);
        }
        let dx = (glyph.x + glyph.width / 2.0 - x).abs();
        let dy = (glyph.y + glyph.height / 2.0 - y).abs();
        let distance = dx + dy * 2.0;
        if nearest.is_none_or(|(_, best)| distance < best) {
            nearest = Some((at, distance));
        }
    }
    nearest
        .filter(|(_, distance)| *distance < 0.05)
        .map(|(at, _)| at)
}

/// The glyph nearest a point, however far: while a sweep is under
/// way the head follows the pointer even between the tight lines of
/// a table, instead of freezing wherever it last touched a word.
fn glyph_nearest(glyphs: &[TextGlyph], x: f32, y: f32) -> Option<usize> {
    glyphs
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = (a.x + a.width / 2.0 - x).abs() + (a.y + a.height / 2.0 - y).abs() * 2.0;
            let db = (b.x + b.width / 2.0 - x).abs() + (b.y + b.height / 2.0 - y).abs() * 2.0;
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(at, _)| at)
}

/// The swept words as text, lines and spaces restored.
fn selected_text(glyphs: &[TextGlyph], selection: (usize, usize)) -> String {
    let (from, to) = (selection.0.min(selection.1), selection.0.max(selection.1));
    let picked: Vec<TextGlyph> = glyphs
        .iter()
        .skip(from)
        .take(to - from + 1)
        .cloned()
        .collect();
    crate::pdf::glyphs_to_text(&picked)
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
    // Wynnie's panel stands at the viewer's side, widening the modal
    // rather than covering the page.
    let panel_room = if viewer.wynnie.open {
        super::wynnie_doc::PANEL_WIDTH + 25.0
    } else {
        0.0
    };
    if viewer.panel_width.is_none() {
        viewer.panel_width = app.settings.pdf_panel_width;
    }
    let width = if viewer.fullscreen {
        screen.width()
    } else {
        viewer
            .panel_width
            .unwrap_or(820.0 + panel_room)
            .clamp(420.0, (screen.width() - 24.0).max(420.0))
    };
    let doc_width = (width - panel_room).max(300.0);
    let height = if viewer.fullscreen {
        screen.height()
    } else {
        (screen.height() - 64.0).clamp(320.0, 980.0)
    };
    let mut actions: Vec<Action> = Vec::new();
    let mut close = false;

    // Keys the modal owns: Escape closes, the arrows turn pages, +/-
    // zoom, and Ctrl+C copies the swept words. Taken before the
    // frame draws so the chat behind never sees them.
    let pages = viewer.page_count();
    let swept = match (&viewer.text_layer, viewer.selection) {
        (Some((page, glyphs)), Some(selection)) if *page == viewer.page => {
            selected_text(glyphs, selection)
        }
        _ => String::new(),
    };
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            // Ctrl+C arrives as a native Copy event on Windows (and
            // Cmd+C on macOS), not as a C key press — listening only
            // for the key meant the swept words never copied there
            // (Wynne's leger, 2026-12-18). The key form stays for
            // platforms that report it that way.
            if matches!(event, egui::Event::Copy) && !swept.trim().is_empty() {
                actions.push(Action::CopyText(swept.clone()));
                return false;
            }
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if (modifiers.ctrl || modifiers.command) && *key == egui::Key::C {
                if !swept.trim().is_empty() {
                    actions.push(Action::CopyText(swept.clone()));
                    return false;
                }
                return true;
            }
            if !modifiers.is_none() {
                return true;
            }
            match key {
                egui::Key::Escape => {
                    if viewer.fullscreen {
                        viewer.fullscreen = false;
                    } else {
                        close = true;
                    }
                    false
                }
                egui::Key::ArrowRight | egui::Key::PageDown => {
                    viewer.page = (viewer.page + 1).min(pages.saturating_sub(1));
                    viewer.selection = None;
                    viewer.scroll_offset = [0.0, 0.0];
                    false
                }
                egui::Key::ArrowLeft | egui::Key::PageUp => {
                    viewer.page = viewer.page.saturating_sub(1);
                    viewer.selection = None;
                    viewer.scroll_offset = [0.0, 0.0];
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
        // Ctrl+wheel (a pinch reports the same) zooms the page.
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
    let key = app.settings.effective_gemini_key();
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
                    show_document(
                        ui,
                        &mut viewer,
                        &palette,
                        locale,
                        web,
                        doc_width,
                        height,
                        pages,
                        &mut actions,
                        &mut close,
                    );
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
                                viewer.doc_text.as_deref(),
                                height - 20.0,
                                &mut actions,
                                app.dirs.config.join("wynnie-doc-history.json"),
                                &viewer.path.clone(),
                            );
                        });
                }
            });
        });
    // Drag the floating panel's right edge to customise its width
    // (the panel/page width, not the page zoom). Wide, visible grip
    // inside the modal layer so the drag actually lands; the width
    // persists in settings.
    if !viewer.fullscreen {
        let rect = response.response.rect;
        let edge = egui::Rect::from_min_max(
            egui::pos2(rect.right() - 34.0, rect.bottom() - 34.0),
            egui::pos2(rect.right(), rect.bottom()),
        );
        let handle_ui = egui::Ui::new(
            ctx.clone(),
            egui::Id::unique("pdf-resize"),
            egui::UiBuilder::new()
                .layer_id(response.response.layer_id)
                .max_rect(edge),
        );
        let handle = handle_ui.interact(
            edge,
            egui::Id::unique("pdf-resize-handle"),
            egui::Sense::drag(),
        );
        // Grip dots down the edge, brighter on hover/drag.
        let colour = if handle.hovered() || handle.dragged() {
            palette.accent
        } else {
            palette.secondary.gamma_multiply(0.55)
        };
        let painter = ctx.layer_painter(response.response.layer_id);
        for step in 0..3 {
            let offset = 8.0 + step as f32 * 7.0;
            painter.line_segment(
                [
                    egui::pos2(rect.right() - offset, rect.bottom() - 4.0),
                    egui::pos2(rect.right() - 4.0, rect.bottom() - offset),
                ],
                Stroke::new(2.0, colour),
            );
        }
        if handle.hovered() || handle.dragged() {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeNorthWest);
        }
        if handle.dragged() {
            // Delta-based: size follows the drag smoothly, no jump
            // to the pointer position.
            let delta = handle.drag_delta();
            let new_width = (rect.width() + delta.x * 2.0)
                .clamp(420.0, (screen.width() - 24.0).max(420.0));
            viewer.panel_width = Some(new_width);
            app.settings.pdf_panel_width = Some(new_width);
            app.mark_settings_dirty();
        }
    }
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

#[allow(clippy::too_many_arguments)]
fn show_document(
    ui: &mut egui::Ui,
    viewer: &mut crate::pdf::Viewer,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    web: bool,
    width: f32,
    height: f32,
    pages: usize,
    actions: &mut Vec<Action>,
    close: &mut bool,
) {
    // Fullscreen: header auto-hides, mouse to the top brings it back.
    let header_shown = !viewer.fullscreen
        || ui
            .ctx()
            .input(|input| input.pointer.hover_pos())
            .is_some_and(|pos| pos.y < 110.0)
        || viewer.tools_open;
    if header_shown {
        // Header, two tidy rows: title (wraps, never cut off) + close,
        // then every action button, so nothing collides however long
        // the file name is.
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
            .inner_margin({
                let room = if viewer.fullscreen {
                    super::caption_room(ui.ctx(), ui.max_rect(), 320.0)
                } else {
                    super::CaptionRoom::default()
                };
                Margin {
                    left: 14 + room.left as i8,
                    right: 14 + room.right as i8,
                    top: 10 + room.top as i8,
                    bottom: 10,
                }
            })
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.horizontal_top(|ui| {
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
                            ui.set_max_width((width - 110.0).max(110.0));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&viewer.name)
                                        .font(theme::semibold(14.5))
                                        .color(palette.text),
                                )
                                .wrap()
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
                        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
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
                                *close = true;
                            }
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if theme::soft_button(
                            ui,
                            palette,
                            Some(Icon::MessageCircle),
                            gettext(locale, "Ask Wynnie").as_ref(),
                            viewer.wynnie.open,
                        )
                        .clicked()
                        {
                            viewer.wynnie.open = !viewer.wynnie.open;
                            viewer.wynnie.focus_question = viewer.wynnie.open;
                        }
                        if theme::soft_button(
                            ui,
                            palette,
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
                            palette,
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
                            palette,
                            Some(Icon::FileText),
                            "Tools",
                            viewer.tools_open,
                        )
                        .clicked()
                        {
                            viewer.tools_open = !viewer.tools_open;
                        }
                        if theme::soft_button(
                            ui,
                            palette,
                            Some(Icon::ListChecks),
                            "Daftar Isi",
                            viewer.toc_open,
                        )
                        .clicked()
                        {
                            viewer.toc_open = !viewer.toc_open;
                        }
                        if theme::soft_button(
                            ui,
                            palette,
                            Some(Icon::Info),
                            "Detail",
                            viewer.detail_open,
                        )
                        .clicked()
                        {
                            viewer.detail_open = !viewer.detail_open;
                        }
                        if theme::icon_button(
                            ui,
                            if viewer.fullscreen {
                                Icon::Minimize
                            } else {
                                Icon::Maximize
                            },
                            15.0,
                            palette.secondary,
                            palette.text,
                            if viewer.fullscreen {
                                "Keluar fullscreen"
                            } else {
                                "Fullscreen"
                            },
                        )
                        .clicked()
                        {
                            viewer.fullscreen = !viewer.fullscreen;
                        }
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
                        theme::text(
                            ui,
                            format!("{:.0}%", viewer.zoom * 100.0),
                            theme::medium(12.5),
                            palette.secondary,
                        );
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
                    });
                    if viewer.tools_open {
                        show_tools(ui, viewer, palette);
                    }
                    if viewer.detail_open {
                        show_detail(ui, viewer, palette, pages);
                    }
                });
            });

        // The page itself, rendered as it really looks. Zoom widens it
        // past the viewer and the scroll area pans — the page is laid
        // out from the left edge of its content, never centred past it,
        // so zooming in can always reach the page's left side (a centred
        // page overflowed left of the scroll area and that side was
        // unreachable). No drag-scroll and no grab cursor: the drag is
        // ours, selecting words where they are and panning elsewhere,
        // under the normal arrow.
    }
    let body_height = (height
        - if !header_shown {
            60.0
        } else if viewer.tools_open || viewer.detail_open {
            330.0
        } else {
            160.0
        })
    .max(160.0);
    let mut pan_by = egui::Vec2::ZERO;
    let output = egui::ScrollArea::both()
        .id_salt(("pdf-page", viewer.page))
        .max_height(body_height)
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource {
            drag: egui::scroll_area::DragScroll::Never,
            ..Default::default()
        })
        .scroll_offset(egui::vec2(viewer.scroll_offset[0], viewer.scroll_offset[1]))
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
                            let content_width = sheet.max(shown);
                            let (rect, response) = ui.allocate_exact_size(
                                egui::vec2(content_width, shown * ratio),
                                egui::Sense::click_and_drag(),
                            );
                            // Centred while it fits, flush left once
                            // zoomed past the viewer.
                            let left = rect.left() + ((content_width - shown) / 2.0).max(0.0);
                            let page_rect = egui::Rect::from_min_size(
                                egui::pos2(left, rect.top()),
                                egui::vec2(shown, shown * ratio),
                            );
                            ui.painter().image(
                                texture.id(),
                                page_rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                egui::Color32::WHITE,
                            );
                            let glyphs: &[TextGlyph] = match &viewer.text_layer {
                                Some((at, glyphs)) if *at == viewer.page => glyphs,
                                _ => &[],
                            };
                            // The sweep's highlight, over the words.
                            if let Some((anchor, head)) = viewer.selection {
                                let (from, to) = (anchor.min(head), anchor.max(head));
                                for glyph in glyphs.iter().skip(from).take(to - from + 1) {
                                    let mark = egui::Rect::from_min_size(
                                        egui::pos2(
                                            page_rect.left() + glyph.x * shown,
                                            page_rect.top() + glyph.y * page_rect.height(),
                                        ),
                                        egui::vec2(
                                            glyph.width * shown,
                                            glyph.height * page_rect.height(),
                                        ),
                                    );
                                    ui.painter().rect_filled(
                                        mark,
                                        1,
                                        palette.accent.gamma_multiply(0.35),
                                    );
                                }
                            }
                            let pointer_fraction = response.interact_pointer_pos().map(|pos| {
                                (
                                    (pos.x - page_rect.left()) / shown,
                                    (pos.y - page_rect.top()) / page_rect.height(),
                                )
                            });
                            let at_pointer =
                                pointer_fraction.and_then(|(x, y)| glyph_at(glyphs, x, y));
                            // A drag is only recognised after the pointer
                            // has moved a little, so the sweep anchors
                            // where the press began, not where the drag
                            // was noticed.
                            let at_press = ui
                                .input(|input| input.pointer.press_origin())
                                .map(|pos| {
                                    (
                                        (pos.x - page_rect.left()) / shown,
                                        (pos.y - page_rect.top()) / page_rect.height(),
                                    )
                                })
                                .and_then(|(x, y)| glyph_at(glyphs, x, y))
                                .or(at_pointer);
                            if response.drag_started() {
                                match at_press {
                                    Some(at) => {
                                        viewer.selection = Some((at, at));
                                        viewer.selecting = true;
                                    }
                                    None => viewer.selecting = false,
                                }
                            }
                            if response.dragged() {
                                if viewer.selecting {
                                    let head = pointer_fraction
                                        .and_then(|(x, y)| glyph_nearest(glyphs, x, y));
                                    if let (Some(at), Some((anchor, _))) = (head, viewer.selection)
                                    {
                                        viewer.selection = Some((anchor, at));
                                    }
                                } else {
                                    pan_by += response.drag_delta();
                                }
                            }
                            if response.drag_stopped() {
                                viewer.selecting = false;
                            }
                            if response.double_clicked() {
                                // The whole word under the pointer.
                                if let Some(at) = at_pointer {
                                    let line = glyphs[at].y;
                                    let same_line = |glyph: &TextGlyph| {
                                        (glyph.y - line).abs() < glyph.height * 0.6
                                    };
                                    let mut from = at;
                                    while from > 0
                                        && same_line(&glyphs[from - 1])
                                        && glyphs[from].x
                                            - (glyphs[from - 1].x + glyphs[from - 1].width)
                                            < glyphs[from].height * 0.18
                                    {
                                        from -= 1;
                                    }
                                    let mut to = at;
                                    while to + 1 < glyphs.len()
                                        && same_line(&glyphs[to + 1])
                                        && glyphs[to + 1].x - (glyphs[to].x + glyphs[to].width)
                                            < glyphs[to].height * 0.18
                                    {
                                        to += 1;
                                    }
                                    viewer.selection = Some((from, to));
                                }
                            } else if response.clicked() && at_pointer.is_none() {
                                viewer.selection = None;
                            }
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
                                                        .font(theme::regular(14.0 * viewer.zoom))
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
    viewer.scroll_offset = [
        (output.state.clamped_offset().x - pan_by.x).max(0.0),
        (output.state.clamped_offset().y - pan_by.y).max(0.0),
    ];

    if viewer.toc_open && pages > 0 {
        let area = egui::Rect::from_min_size(
            ui.min_rect().min + egui::vec2(10.0, 10.0),
            egui::vec2(196.0, (body_height - 20.0).max(120.0)),
        );
        let mut jump = None;
        // Make textures for landed thumbnails before borrowing the viewer.
        for page in 0..pages {
            if viewer.thumb_textures.get(page).is_some_and(|t| t.is_none())
                && let Some(Some(image)) = viewer.thumbs.get(page)
            {
                let texture = ui.ctx().load_texture(
                    format!("pdf-thumb-{page}"),
                    image.clone(),
                    egui::TextureOptions::LINEAR,
                );
                if let Some(slot) = viewer.thumb_textures.get_mut(page) {
                    *slot = Some(texture);
                }
            }
        }
        let current = viewer.page;
        let textures: Vec<Option<egui::TextureHandle>> = viewer.thumb_textures.clone();
        ui.new_child(egui::UiBuilder::new().max_rect(area)).vertical(|ui| {
            Frame::new()
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(176.0);
                    theme::text(ui, "Daftar Isi", theme::semibold(15.0), palette.text);
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height((body_height - 80.0).max(80.0))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                for page in 0..pages {
                                    let selected = page == current;
                                    let thumb_w = 140.0;
                                    let (rect, response) = ui.allocate_exact_size(
                                        egui::vec2(thumb_w, thumb_w * 1.3),
                                        egui::Sense::click(),
                                    );
                                    let painter = ui.painter();
                                    painter.rect_filled(
                                        rect,
                                        CornerRadius::same(4),
                                        egui::Color32::WHITE,
                                    );
                                    if let Some(Some(texture)) = textures.get(page) {
                                        let size = texture.size_vec2();
                                        let scale = (rect.width() / size.x)
                                            .min(rect.height() / size.y);
                                        let drawn = egui::Rect::from_center_size(
                                            rect.center(),
                                            size * scale,
                                        );
                                        painter.image(
                                            texture.id(),
                                            drawn,
                                            egui::Rect::from_min_max(
                                                egui::pos2(0.0, 0.0),
                                                egui::pos2(1.0, 1.0),
                                            ),
                                            egui::Color32::WHITE,
                                        );
                                    }
                                    painter.rect_stroke(
                                        rect,
                                        CornerRadius::same(4),
                                        Stroke::new(
                                            if selected { 3.0 } else { 1.0 },
                                            if selected {
                                                palette.accent
                                            } else {
                                                palette.outline
                                            },
                                        ),
                                        egui::StrokeKind::Outside,
                                    );
                                    if response.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if response.clicked() {
                                        jump = Some(page);
                                    }
                                    theme::text(
                                        ui,
                                        format!("{}", page + 1),
                                        theme::medium(12.5),
                                        if selected {
                                            palette.accent
                                        } else {
                                            palette.secondary
                                        },
                                    );
                                    ui.add_space(8.0);
                                }
                            });
                        });
                });
        });
        if let Some(page) = jump {
            viewer.page = page;
            viewer.selection = None;
            viewer.scroll_offset = [0.0, 0.0];
        }
    }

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
                            palette,
                            Some(Icon::ChevronLeft),
                            gettext(locale, "Previous page").as_ref(),
                            false,
                        )
                    })
                    .inner;
                if previous.clicked() {
                    viewer.page = viewer.page.saturating_sub(1);
                    viewer.selection = None;
                    viewer.scroll_offset = [0.0, 0.0];
                }
                let next = ui
                    .add_enabled_ui(pages > 0 && viewer.page + 1 < pages, |ui| {
                        theme::soft_button(
                            ui,
                            palette,
                            Some(Icon::ChevronRight),
                            gettext(locale, "Next page").as_ref(),
                            false,
                        )
                    })
                    .inner;
                if next.clicked() {
                    viewer.page = (viewer.page + 1).min(pages.saturating_sub(1));
                    viewer.selection = None;
                    viewer.scroll_offset = [0.0, 0.0];
                }
                if pages > 0 {
                    theme::text(
                        ui,
                        format!("{} / {}", viewer.page + 1, pages),
                        theme::medium(12.0),
                        palette.secondary,
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if width > 560.0 {
                        theme::text(ui, "Dibuka di We-App", theme::regular(11.5), palette.dim);
                    }
                });
            });
        });
}

/// Convert/compress tools. Local only; limits stated in the panel.
fn show_tools(ui: &mut egui::Ui, viewer: &mut crate::pdf::Viewer, palette: &theme::Palette) {
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    theme::text(ui, "Convert ke:", theme::regular(12.5), palette.secondary);
                    egui::ComboBox::from_id_salt("pdf-convert-target")
                        .selected_text(viewer.convert_to.to_uppercase())
                        .show_ui(ui, |ui| {
                            for format in ["docx", "pptx", "xlsx", "pdf", "txt", "png", "jpg"] {
                                ui.selectable_value(
                                    &mut viewer.convert_to,
                                    format.to_owned(),
                                    format.to_uppercase(),
                                );
                            }
                        });
                    if theme::soft_button(ui, palette, None, "Convert PDF ini", false).clicked()
                    {
                        convert_with_dialog(viewer, viewer.path.clone(), &viewer.name.clone());
                    }
                    if theme::soft_button(ui, palette, None, "Pilih file lain…", false).clicked()
                    {
                        if let Some(source) = rfd::FileDialog::new()
                            .add_filter(
                                "Dokumen/gambar",
                                &[
                                    "pdf", "docx", "pptx", "xlsx", "txt", "png", "jpg", "jpeg",
                                    "webp",
                                ],
                            )
                            .pick_file()
                        {
                            let name = source
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            convert_with_dialog(viewer, source, &name);
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    theme::text(
                        ui,
                        "Kompres ke ukuran:",
                        theme::regular(12.5),
                        palette.secondary,
                    );
                    ui.add(
                        egui::DragValue::new(&mut viewer.compress_kb)
                            .range(20..=20000)
                            .speed(10.0)
                            .suffix(" KB"),
                    );
                    if theme::soft_button(ui, palette, None, "Kompres PDF", false).clicked() {
                        let stem = viewer
                            .name
                            .rsplit_once('.')
                            .map(|(stem, _)| stem)
                            .unwrap_or(&viewer.name)
                            .to_owned();
                        if let Some(target) = rfd::FileDialog::new()
                            .set_file_name(format!("{stem}-kompres.pdf"))
                            .add_filter("PDF", &["pdf"])
                            .save_file()
                        {
                            let path = viewer.path.clone();
                            let target_bytes = (viewer.compress_kb as usize) * 1024;
                            viewer.run_tool(move || {
                                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                                let small = crate::pdf::compress_pdf(&bytes, target_bytes)?;
                                let size_kb = small.len() / 1024;
                                std::fs::write(&target, small).map_err(|e| e.to_string())?;
                                Ok(format!(
                                    "Selesai: {} ({size_kb} KB)",
                                    target.display()
                                ))
                            });
                        }
                    }
                });
                theme::text(
                    ui,
                    "PDF ke PPTX/gambar menjaga tampilan persis (halaman jadi gambar, teks tidak bisa diedit). \
                     Convert lain membawa teks/baris/slide-nya rapi berurutan, gaya asli tidak ikut. \
                     Hasil kompres berupa gambar halaman, teksnya tidak bisa diseleksi. \
                     Lebar panel ini bisa ditarik dari tepi kanannya.",
                    theme::regular(11.5),
                    palette.dim,
                );
                if let Some(status) = &viewer.tool_status {
                    theme::text(ui, status.clone(), theme::regular(12.5), palette.accent);
                }
            });
        });
}

fn convert_with_dialog(viewer: &mut crate::pdf::Viewer, source: std::path::PathBuf, name: &str) {
    let target_format = viewer.convert_to.clone();
    let stem = name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(name)
        .to_owned();
    if let Some(target) = rfd::FileDialog::new()
        .set_file_name(format!("{stem}.{target_format}"))
        .add_filter(target_format.to_uppercase(), &[target_format.as_str()])
        .save_file()
    {
        viewer.run_tool(move || {
            let bytes = crate::pdf::convert_file(&source, &target_format)?;
            std::fs::write(&target, bytes).map_err(|e| e.to_string())?;
            Ok(format!("Selesai: {}", target.display()))
        });
    }
}

fn show_detail(
    ui: &mut egui::Ui,
    viewer: &crate::pdf::Viewer,
    palette: &theme::Palette,
    pages: usize,
) {
    let (mut lines, level) = crate::safety::file_report(&viewer.path, &viewer.name);
    if pages > 0 {
        lines.push(format!("Halaman: {pages}"));
    }
    Frame::new()
        .fill(match level {
            2 => palette.danger.gamma_multiply(0.14),
            1 => palette.warning.gamma_multiply(0.14),
            _ => palette.surface,
        })
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                theme::text(
                    ui,
                    match level {
                        2 => "BERBAHAYA: jangan dibuka di aplikasi lain / jangan diinstall",
                        1 => "HATI-HATI: ada sisipan, periksa dulu",
                        _ => "Detail file — tidak ditemukan tanda berbahaya",
                    },
                    theme::semibold(13.0),
                    match level {
                        2 => palette.danger,
                        1 => palette.warning,
                        _ => palette.accent,
                    },
                );
                for line in lines {
                    theme::text(ui, line, theme::regular(12.0), palette.text);
                }
            });
        });
}
