//! We-App's own notification toasts, drawn in one small always-on-top
//! overlay window stacked at the corner Settings chose, like the popout
//! chat window but frameless and never taking the keyboard until clicked.
//!
//! The window exists only while a toast does, and only while the main
//! window does — minimized counts, hidden in the tray does not:
//! hidden, messages go to the desktop's notifications instead (see
//! `App::maybe_notify`). It is drawn from the logic pass, so a
//! minimized main window that is not drawing still shows its toasts. Its place is the
//! primary monitor's corner — egui reports a monitor's size, never where
//! it sits among the others — and on Wayland the compositor places it,
//! as it places every window.

use std::time::Instant;

use egui::{CornerRadius, Frame, Margin, Sense, Stroke, vec2};

use crate::app::App;
use crate::settings::ToastPosition;
use crate::theme::{self, Icon};
use crate::toast::{DesktopToast, STACK_GAP, STACK_PAD, TOAST_WIDTH, stack_origin};

use super::widgets;

/// What a toast asked for while it was drawn, applied once the overlay
/// window's pass is over and the app is whole again.
enum ToastEvent {
    Close(u64),
    Open(u64),
    Reply(u64),
}

/// Draws the toast stack, if any toast is up, and applies what was
/// clicked or sent in it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let now = Instant::now();
    app.notification_toasts.tick(now);
    if app.notification_toasts.is_empty() {
        return;
    }
    // The countdown, the entrance, and the hover pause all run on frames
    // an idle window would not otherwise draw.
    ctx.request_repaint_after(std::time::Duration::from_millis(50));
    let position = app.settings.toast_position;
    let size = app.notification_toasts.stack_size();
    let monitor = ctx
        .input(|input| input.viewport().monitor_size)
        .unwrap_or_else(|| vec2(1920.0, 1080.0));
    let origin = stack_origin(position, monitor, size);
    let viewport = egui::ViewportId::from_hash_of("weapp-notification-toasts");
    // A stack that grew or shrank moves and resizes its window; the
    // builder alone only places a window being made.
    if app.notification_toasts.placed != Some((origin, size)) {
        if app.notification_toasts.placed.is_some() {
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::InnerSize(size));
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::OuterPosition(origin));
        }
        app.notification_toasts.placed = Some((origin, size));
    }
    let palette = app.palette;
    let locale = app.locale;
    let mut events: Vec<ToastEvent> = Vec::new();
    let mut close_window = false;
    ctx.show_viewport_immediate(
        viewport,
        egui::ViewportBuilder::default()
            .with_title("We-App")
            .with_decorations(false)
            .with_resizable(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            // Never steal the keyboard from what the reader is doing: a
            // click into the reply field is what focuses the toast.
            .with_active(false)
            .with_inner_size(size)
            .with_position(origin)
            .with_icon(egui::IconData {
                rgba: crate::util::app_icon_rgba(64),
                width: 64,
                height: 64,
            }),
        |ctx, _class| {
            if ctx.input(|input| input.viewport().close_requested()) {
                close_window = true;
            }
            egui::CentralPanel::default()
                .frame(Frame::new().fill(egui::Color32::TRANSPARENT))
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, STACK_GAP);
                    ui.add_space(STACK_PAD);
                    // Bottom stacks grow upwards: the newest toast sits
                    // nearest the corner, as the desktop's own do.
                    let order: Vec<usize> = if position.from_top() {
                        (0..app.notification_toasts.items.len()).collect()
                    } else {
                        (0..app.notification_toasts.items.len()).rev().collect()
                    };
                    for index in order {
                        let toast = &mut app.notification_toasts.items[index];
                        card(ui, toast, &palette, locale, position, now, &mut events);
                    }
                });
        },
    );
    if close_window {
        app.notification_toasts.clear();
        return;
    }
    for event in events {
        match event {
            ToastEvent::Close(id) => app.notification_toasts.remove(id),
            ToastEvent::Open(id) => {
                let Some(toast) = app
                    .notification_toasts
                    .items
                    .iter()
                    .find(|toast| toast.id == id)
                else {
                    continue;
                };
                if toast.preview {
                    app.notification_toasts.remove(id);
                    continue;
                }
                let target = crate::notify::NotificationTarget {
                    account: toast.account.clone(),
                    chat: toast.chat.clone(),
                    message: toast.message.clone(),
                };
                app.notification_toasts.remove(id);
                app.open_from_toast(target);
            }
            ToastEvent::Reply(id) => {
                let Some(toast) = app
                    .notification_toasts
                    .items
                    .iter()
                    .find(|toast| toast.id == id)
                else {
                    continue;
                };
                let text = toast.reply.trim().to_owned();
                if text.is_empty() {
                    continue;
                }
                let (account, chat, quoting, preview) = (
                    toast.account.clone(),
                    toast.chat.clone(),
                    toast.message.clone().map(crate::model::ReplyTarget::from),
                    toast.preview,
                );
                app.notification_toasts.remove(id);
                // The sample sends nothing; a real reply quotes the
                // message the toast announced.
                if !preview {
                    app.reply_from_toast(&account, chat, text, quoting);
                }
            }
        }
    }
}

/// One toast card: avatar, title with its "@" badge, the body under
/// it, and the reply row when the toast may be answered. There is no
/// close button: dragging the card sideways past the threshold and
/// letting go slides it out, as the desktop's own toasts dismiss.
fn card(
    ui: &mut egui::Ui,
    toast: &mut DesktopToast,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    position: ToastPosition,
    now: Instant,
    events: &mut Vec<ToastEvent>,
) {
    // A short slide in from the nearest edge, fading as it comes,
    // plus wherever the reader has dragged the card.
    let entrance = toast.entrance(now);
    let slide = (1.0 - entrance) * 24.0;
    let offset = match position {
        ToastPosition::TopLeft | ToastPosition::BottomLeft => vec2(-slide, 0.0),
        ToastPosition::TopRight | ToastPosition::BottomRight => vec2(slide, 0.0),
        // The centre stack has no side to slide from; it only fades.
        ToastPosition::TopCenter => vec2(0.0, 0.0),
    };
    let offset = vec2(offset.x + toast.drag_offset, 0.0);
    // Fading as it is dragged away, so the dismissal reads before
    // the card has fully left.
    let drag_fade = 1.0 - (toast.drag_offset.abs() / TOAST_WIDTH).clamp(0.0, 0.85);
    ui.horizontal(|ui| {
        ui.add_space(STACK_PAD + offset.x);
        ui.vertical(|ui| {
            ui.set_opacity(entrance * drag_fade);
            let card_rect =
                egui::Rect::from_min_size(ui.cursor().min, vec2(TOAST_WIDTH, toast.card_height()));
            // Registered before the card's own controls, so they stay
            // on top of it: a click anywhere else on the card opens
            // the chat, and dragging its background swipes it away.
            // The reply field and send button, drawn after, keep
            // their own drags and clicks.
            let click = ui.interact(
                card_rect,
                egui::Id::unique(("notification-toast", toast.id)),
                Sense::click_and_drag(),
            );
            if click.drag_started() && !toast.exiting {
                toast.dragging = true;
            }
            if toast.dragging {
                toast.drag_offset += click.drag_delta().x;
                // The normal arrow while swiping, never the four-arrow
                // move cursor Grab/Grabbing map to on some platforms.
                ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
                if click.drag_stopped() {
                    toast.release_drag();
                }
            } else if click.hovered() && !toast.exiting {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
            }
            if click.clicked() && !toast.exiting {
                events.push(ToastEvent::Open(toast.id));
            }
            let hovered = ui.rect_contains_pointer(card_rect) || toast.dragging;
            Frame::new()
                .fill(palette.panel)
                .stroke(Stroke::new(
                    1.0,
                    if toast.mention {
                        palette.accent
                    } else {
                        palette.outline
                    },
                ))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::symmetric(14, 10))
                .shadow(palette.float_shadow())
                .show(ui, |ui| {
                    ui.set_width(TOAST_WIDTH - 28.0);
                    ui.set_height(toast.card_height() - 20.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        if toast.avatar_name.is_empty() {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                            theme::mark(ui, rect.center(), 40.0);
                        } else {
                            widgets::avatar(
                                ui,
                                palette,
                                &toast.avatar_name,
                                &toast.chat,
                                40.0,
                                toast.picture.as_deref(),
                            );
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let badge = if toast.mention { 26.0 } else { 0.0 };
                                let title = widgets::line(
                                    ui,
                                    &toast.title,
                                    theme::semibold(14.0),
                                    palette.text,
                                    (ui.available_width() - badge).max(40.0),
                                    1,
                                );
                                let (rect, _) =
                                    ui.allocate_exact_size(title.size(), Sense::hover());
                                title.paint(ui, rect.min, palette.text);
                                if toast.mention {
                                    let (rect, _) =
                                        ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                                    widgets::mention_badge(ui, palette, rect.center());
                                }
                            });
                            let body = widgets::line(
                                ui,
                                &toast.body,
                                theme::regular(13.0),
                                palette.secondary,
                                ui.available_width(),
                                2,
                            );
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(body.size().x, body.size().y.max(18.0)),
                                Sense::hover(),
                            );
                            body.paint(ui, rect.min, palette.secondary);
                        });
                    });
                    if toast.can_reply {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut toast.reply)
                                    .font(theme::regular(13.5))
                                    .text_color(palette.text)
                                    .desired_width(ui.available_width() - 42.0)
                                    .hint_text(crate::i18n::gettext(locale, "Reply")),
                            );
                            toast.held = hovered || field.has_focus();
                            let send = theme::circle_button(
                                ui,
                                Icon::Send,
                                34.0,
                                if toast.reply.trim().is_empty() {
                                    palette.surface
                                } else {
                                    palette.accent
                                },
                                palette.accent_hover,
                                if toast.reply.trim().is_empty() {
                                    palette.secondary
                                } else {
                                    palette.on_accent
                                },
                                &crate::i18n::gettext(locale, "Send"),
                            );
                            let entered = field.lost_focus()
                                && ui.input(|input| input.key_pressed(egui::Key::Enter));
                            if field.has_focus()
                                && ui.input(|input| input.key_pressed(egui::Key::Escape))
                            {
                                events.push(ToastEvent::Close(toast.id));
                            }
                            if send.clicked() || entered {
                                events.push(ToastEvent::Reply(toast.id));
                            }
                        });
                    } else {
                        toast.held = hovered;
                    }
                    // The countdown, as a hairline along the card's foot:
                    // it stops while the toast is held, as the count does.
                    let fraction = if toast.lifetime.is_zero() {
                        0.0
                    } else {
                        toast.remaining.as_secs_f32() / toast.lifetime.as_secs_f32()
                    };
                    let foot = egui::Rect::from_min_size(
                        egui::pos2(card_rect.left() + 14.0, card_rect.bottom() - 5.0),
                        vec2((TOAST_WIDTH - 28.0) * fraction.clamp(0.0, 1.0), 2.0),
                    );
                    ui.painter().rect_filled(foot, 1.0, palette.accent);
                });
        });
    });
}
