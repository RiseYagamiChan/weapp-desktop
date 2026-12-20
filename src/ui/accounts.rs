//! The account switcher: our own avatar at the foot of the navigation rail
//! opens a menu of the numbers linked here and a way to add another. The
//! settings keep their own button above it.

use egui::{CornerRadius, Rect, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{AccountId, Action};
use crate::theme::{self, Icon};

use super::widgets;

/// Width of the switcher menu.
const MENU_WIDTH: f32 = 280.0;
/// Height of one account row in it.
const ROW: f32 = 48.0;
/// Avatar size in an account row.
const ROW_AVATAR: f32 = 32.0;
/// Side of the notifications button at the end of an account row.
const BELL: f32 = 28.0;

/// Stable id of the switcher button, for tests and the demo.
pub fn button_id() -> egui::Id {
    egui::Id::unique("account-switcher")
}

/// Our avatar as the switcher's button. A dot on it says another account has
/// unread chats.
pub fn avatar_button(app: &mut App, ui: &mut egui::Ui, size: f32) -> egui::Response {
    let palette = app.palette;
    let me = app.me.clone().unwrap_or_default();
    let name = app
        .me_name
        .clone()
        .unwrap_or_else(|| gettext(app.locale, "You").into_owned());
    let picture = app.avatar(&me);
    let label = gettext(app.locale, "Switch account");
    let response = ui
        .push_id(button_id(), |ui| {
            widgets::clickable_avatar(ui, &palette, &name, &me, size, picture.as_deref(), &label)
        })
        .inner;
    #[cfg(any(test, feature = "demo"))]
    super::focus::name_button(ui.ctx(), &label, response.id);
    let elsewhere = app.unread_chat_count_elsewhere();
    if elsewhere > 0 {
        // Ringed in the panel colour so it reads on any picture.
        let at = response.rect.right_top() + vec2(-3.0, 3.0);
        ui.painter().circle_filled(at, 6.0, palette.panel);
        ui.painter().circle_filled(at, 4.5, palette.accent);
    }
    let tooltip = match (&app.me_about, app.has_several_accounts()) {
        (_, true) => app.account().display_label(app.locale),
        (Some(about), false) if !name.is_empty() => format!("{name}\n{about}"),
        _ if !name.is_empty() => name.clone(),
        _ => app.account().display_label(app.locale),
    };
    let response = response
        .on_hover_text(tooltip)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if let Some(step) = wheel_step(app, ui, &response) {
        app.actions.push(Action::CycleAccount(step));
    }
    menu(app, &response);
    response
}

/// Which way the wheel asks to move among the accounts, with the pointer on
/// the avatar. A touchpad's gesture and one that began over a pane (a rail
/// of chats scrolled up to the avatar, say) pass over it.
fn wheel_step(app: &App, ui: &egui::Ui, response: &egui::Response) -> Option<i8> {
    if !app.has_several_accounts()
        || !response.hovered()
        || app.scrolling.from_trackpad()
        || app.scroll_route.busy()
    {
        return None;
    }
    let delta: f32 = ui.input(|input| {
        input
            .events
            .iter()
            .filter_map(|event| match event {
                egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                _ => None,
            })
            .sum()
    });
    (delta != 0.0).then_some(if delta < 0.0 { 1 } else { -1 })
}

/// What the switcher lists for one account.
struct Entry {
    id: AccountId,
    name: String,
    detail: String,
    me: String,
    picture: Option<std::path::PathBuf>,
    unread: u32,
    current: bool,
    /// Whether this account's desktop notifications are off.
    muted: bool,
}

fn entries(app: &mut App) -> Vec<Entry> {
    let locale = app.locale;
    let active = app.active;
    (0..app.accounts.len())
        .map(|index| {
            let account = &mut app.accounts[index];
            let me = account.me.clone().unwrap_or_default();
            let picture = account.own_avatar();
            let name = account.display_label(locale);
            let detail = if account.is_linked() {
                account
                    .phone()
                    .filter(|phone| *phone != name)
                    .unwrap_or_default()
            } else {
                gettext(locale, "Not linked").into_owned()
            };
            Entry {
                id: account.id.clone(),
                name,
                detail,
                me,
                picture,
                unread: account.unread_chat_count(),
                current: index == active,
                muted: !account.settings.notifications,
            }
        })
        .collect()
}

fn menu(app: &mut App, button: &egui::Response) {
    let palette = app.palette;
    let popup_id = button.id.with("popup");
    if app.account_menu {
        app.account_menu = false;
        egui::Popup::open_id(&button.ctx, popup_id);
    }
    let entries = entries(app);
    let row_menu_open = button
        .ctx
        .data(|data| data.get_temp::<RowMenu>(row_menu_id()).is_some());
    let popup = egui::Popup::menu(button)
        .id(popup_id)
        .width(MENU_WIDTH)
        .frame(widgets::menu_frame(&palette))
        // Rows and items close the menu themselves; the bell leaves it open,
        // so it shows what changed.
        // While an account's right-click menu is up, the list stays
        // open under it; clicks are judged below against both rects.
        .close_behavior(if row_menu_open {
            egui::PopupCloseBehavior::IgnoreClicks
        } else {
            egui::PopupCloseBehavior::CloseOnClickOutside
        })
        .show(|ui| {
            for entry in &entries {
                match account_row(app, ui, entry) {
                    Some(RowClick::Bell) => {
                        ui.ctx().data_mut(|data| data.remove::<RowMenu>(row_menu_id()));
                        app.actions.push(Action::SetAccountNotifications(
                        entry.id.clone(),
                        entry.muted,
                    ))
                    }
                    Some(RowClick::Row) => {
                        ui.ctx().data_mut(|data| data.remove::<RowMenu>(row_menu_id()));
                        if !entry.current {
                            app.actions.push(Action::SwitchAccount(entry.id.clone()));
                        }
                        ui.close();
                    }
                    None => {}
                }
            }
            widgets::menu_separator(ui, &palette);
            if widgets::menu_item(
                ui,
                &palette,
                Some(Icon::Plus),
                &gettext(app.locale, "Add account"),
            ) {
                app.actions.push(Action::AddAccount);
            }
        });
    if row_menu_open {
        // A click outside both the list and the account menu closes
        // both; a click on either leaves the list where it is.
        let menu_rect = button
            .ctx
            .data(|data| data.get_temp::<Rect>(row_menu_id().with("rect")));
        let clicked_outside = button.ctx.input(|input| {
            input.pointer.primary_clicked()
                && input.pointer.interact_pos().is_some_and(|at| {
                    popup
                        .as_ref()
                        .is_none_or(|popup| !popup.response.rect.contains(at))
                        && menu_rect.is_none_or(|rect| !rect.contains(at))
                })
        });
        if clicked_outside {
            egui::Popup::close_id(&button.ctx, popup_id);
            button
                .ctx
                .data_mut(|data| data.remove::<RowMenu>(row_menu_id()));
        }
    }
    row_menu(app, button);
}

/// The account row whose context menu is open. It is drawn as a plain
/// overlay area, not a popup: opening a popup would close the account
/// list under it, and the list must stay open while this menu is up.
#[derive(Clone)]
struct RowMenu {
    id: AccountId,
    me: String,
    current: bool,
    at: egui::Pos2,
}

fn row_menu_id() -> egui::Id {
    egui::Id::unique("account-row-menu")
}

fn row_menu(app: &mut App, button: &egui::Response) {
    let ctx = button.ctx.clone();
    let Some(pending) = ctx.data(|data| data.get_temp::<RowMenu>(row_menu_id())) else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let screen = ctx.content_rect();
    let at = pos2(
        pending.at.x.min(screen.right() - 232.0).max(screen.left() + 4.0),
        pending.at.y.min(screen.bottom() - 176.0).max(screen.top() + 4.0),
    );
    let mut chosen = false;
    let area = egui::Area::new(row_menu_id().with("overlay"))
        .order(egui::Order::Foreground)
        .fixed_pos(at)
        .show(&ctx, |ui| {
            ui.set_width(220.0);
            widgets::menu_frame(&palette).show(ui, |ui| {
                if widgets::menu_item(ui, &palette, Some(Icon::ExternalLink), &gettext(locale, "Open in new window")) {
                    // That account in its own window; the main window
                    // keeps its account, so two accounts run in two
                    // windows in the one app.
                    app.open_account_window(pending.id.clone());
                    chosen = true;
                }
                if widgets::menu_item(ui, &palette, Some(Icon::Copy), &gettext(locale, "Copy phone number")) {
                    let phone: String = pending.me.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if !phone.is_empty() {
                        app.actions.push(Action::CopyText(phone));
                    }
                    chosen = true;
                }
                if widgets::menu_item(ui, &palette, Some(Icon::CheckCheck), &gettext(locale, "Mark all chats as read")) {
                    let unread: Vec<_> = app
                        .accounts
                        .iter()
                        .find(|account| account.id == pending.id)
                        .map(|account| {
                            account
                                .chats
                                .iter()
                                .filter(|chat| chat.looks_unread())
                                .map(|chat| chat.id.clone())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    for id in unread {
                        app.queue_account_action(pending.id.clone(), Action::MarkRead(id));
                    }
                    chosen = true;
                }
                if widgets::menu_item(ui, &palette, Some(Icon::LogOut), &gettext(locale, "Log out")) {
                    if !pending.current {
                        app.actions.push(Action::SwitchAccount(pending.id.clone()));
                    }
                    app.actions.push(Action::ShowDialog(crate::model::Dialog::ConfirmUnlink));
                    chosen = true;
                }
            });
        });
    ctx.data_mut(|data| data.insert_temp(row_menu_id().with("rect"), area.response.rect));
    if chosen {
        ctx.data_mut(|data| data.remove::<RowMenu>(row_menu_id()));
    }
}

/// What was clicked in an account row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowClick {
    /// The row itself, which shows the account.
    Row,
    /// Its bell, which turns the account's notifications off or on.
    Bell,
}

/// One account in the switcher: its picture, name and number, its unread
/// chats, a check on the one on screen, and a bell that mutes its
/// notifications. The bell shows while the account is muted, or while the
/// row is pointed at or the bell has the keyboard focus.
fn account_row(app: &mut App, ui: &mut egui::Ui, entry: &Entry) -> Option<RowClick> {
    let palette = app.palette;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW), Sense::click());
    // Registered after the row, so it takes the clicks over it.
    let bell_rect = Rect::from_center_size(
        pos2(rect.right() - 6.0 - BELL / 2.0, rect.center().y),
        Vec2::splat(BELL),
    );
    let bell = ui.interact(bell_rect, response.id.with("bell"), Sense::click());
    #[cfg(any(test, feature = "demo"))]
    super::focus::name_button(ui.ctx(), &bell_label(app, entry), bell.id);
    theme::reveal_focus(&bell);
    bell.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            ui.is_enabled(),
            entry.muted,
            gettext(app.locale, "Mute notifications"),
        )
    });
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            entry.current,
            row_label(app, entry),
        )
    });
    if ui.is_rect_visible(rect) {
        if response.hovered() || entry.current {
            let fill = if entry.current && !response.hovered() {
                palette.surface
            } else {
                palette.surface_hover
            };
            ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        }
        let avatar = Rect::from_center_size(
            pos2(rect.left() + 8.0 + ROW_AVATAR / 2.0, rect.center().y),
            Vec2::splat(ROW_AVATAR),
        );
        widgets::paint_avatar(
            ui,
            &palette,
            avatar,
            // No picture and no identity yet: the person icon, not the
            // initials of "New account" / "Akun baru".
            if entry.me.is_empty() { "" } else { &entry.name },
            if entry.me.is_empty() {
                entry.id.as_str()
            } else {
                &entry.me
            },
            entry.picture.as_deref(),
        );
        if entry.muted || ui.rect_contains_pointer(rect) || bell.has_focus() {
            if bell.hovered() {
                ui.painter()
                    .circle_filled(bell_rect.center(), BELL / 2.0, palette.surface_hover);
            }
            let (icon, color) = if entry.muted {
                (Icon::BellOff, palette.dim)
            } else {
                (Icon::Bell, palette.secondary)
            };
            icon.image(color, 16.0).paint_at(
                ui,
                Rect::from_center_size(bell_rect.center(), Vec2::splat(16.0)),
            );
        }
        // Room on the right for the bell, then the check or the unread count.
        let right = bell_rect.left() - 4.0;
        let mut text_right = right;
        if entry.current {
            let check =
                Rect::from_center_size(pos2(right - 8.0, rect.center().y), Vec2::splat(16.0));
            Icon::Check.image(palette.accent, 16.0).paint_at(ui, check);
            text_right -= 24.0;
        } else if entry.unread > 0 {
            let width = widgets::badge(
                ui,
                &palette,
                pos2(right - 12.0, rect.center().y),
                entry.unread,
                entry.muted,
            );
            text_right -= width.max(24.0) + 4.0;
        }
        let x = avatar.right() + 10.0;
        let max_width = (text_right - x).max(0.0);
        let name = single_line(
            ui,
            &entry.name,
            theme::semibold(13.5),
            palette.text,
            max_width,
        );
        let detail = (!entry.detail.is_empty()).then(|| {
            single_line(
                ui,
                &entry.detail,
                theme::regular(12.0),
                palette.secondary,
                max_width,
            )
        });
        let height = name.size().y + detail.as_ref().map_or(0.0, |detail| detail.size().y + 1.0);
        let mut y = rect.center().y - height / 2.0;
        let name_height = name.size().y;
        ui.painter().galley(pos2(x, y), name, palette.text);
        y += name_height + 1.0;
        if let Some(detail) = detail {
            ui.painter().galley(pos2(x, y), detail, palette.secondary);
        }
    }
    // Right-click an account row: record it; `row_menu` draws that
    // account's menu over the still-open list.
    let right_clicked = ui.input(|input| {
        input.pointer.secondary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| rect.contains(at))
    });
    if right_clicked {
        let at = ui
            .input(|input| input.pointer.interact_pos())
            .unwrap_or_else(|| rect.left_bottom());
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                row_menu_id(),
                RowMenu {
                    id: entry.id.clone(),
                    me: entry.me.clone(),
                    current: entry.current,
                    at,
                },
            )
        });
        return None;
    }
    let bell_clicked = bell.clicked();
    bell.on_hover_text(bell_label(app, entry))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let clicked = response.clicked();
    if !entry.current {
        response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if bell_clicked {
        Some(RowClick::Bell)
    } else if clicked {
        Some(RowClick::Row)
    } else {
        None
    }
}

/// What the bell of an account row does when clicked.
fn bell_label(app: &App, entry: &Entry) -> String {
    if entry.muted {
        gettext(app.locale, "Unmute notifications").into_owned()
    } else {
        gettext(app.locale, "Mute notifications").into_owned()
    }
}

/// What a screen reader says for an account row.
fn row_label(app: &App, entry: &Entry) -> String {
    let mut label = entry.name.clone();
    if !entry.detail.is_empty() {
        label.push_str(", ");
        label.push_str(&entry.detail);
    }
    if entry.unread > 0 {
        label.push_str(", ");
        label.push_str(
            &gettext(app.locale, "{count} unread chats")
                .replace("{count}", &entry.unread.to_string()),
        );
    }
    if entry.muted {
        label.push_str(", ");
        label.push_str(&gettext(app.locale, "notifications muted"));
    }
    label
}

fn single_line(
    ui: &egui::Ui,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    crate::bidi::layout_job(ui, job)
}

/// The account being linked, when others are already here: a way back, and
/// for a number the phone unlinked, a way to remove it.
pub fn login_choices(app: &mut App, ui: &mut egui::Ui) {
    if !app.has_several_accounts() {
        return;
    }
    let palette = app.palette;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let back = if app.adding_account {
            gettext(app.locale, "Cancel").into_owned()
        } else {
            gettext(app.locale, "Use another account").into_owned()
        };
        let remove = (!app.adding_account).then(|| gettext(app.locale, "Remove this account"));
        let width = ui
            .painter()
            .layout_no_wrap(back.clone(), theme::medium(13.0), palette.link)
            .size()
            .x
            + remove.as_ref().map_or(0.0, |remove| {
                24.0 + ui
                    .painter()
                    .layout_no_wrap(remove.to_string(), theme::medium(13.0), palette.link)
                    .size()
                    .x
            });
        ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
        if theme::link(ui, &back, theme::medium(13.0), palette.link).clicked() {
            if app.adding_account {
                app.actions.push(Action::CancelAddAccount);
            } else {
                app.account_menu = true;
            }
        }
        if let Some(remove) = remove {
            ui.add_space(24.0);
            if theme::link(ui, remove.as_ref(), theme::medium(13.0), palette.danger).clicked() {
                let id = app.account().id.clone();
                app.actions.push(Action::ShowDialog(
                    crate::model::Dialog::ConfirmRemoveAccount(id),
                ));
            }
        }
    });
}
