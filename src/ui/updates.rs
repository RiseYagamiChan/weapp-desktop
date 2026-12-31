//! The Updates page: the account's status ("story") updates, newest first,
//! and the viewer and composer beside them.
//!
//! Statuses live for 24 hours. The worker files them in the archive and the
//! page reads one list per poster: a ring marks a poster with something new,
//! and opening one marks their posts viewed here and on WhatsApp.

use egui::{Align, Color32, Frame, Key, Layout, Margin, Rect, RichText, Sense, Vec2, pos2, vec2};

use crate::app::App;
use crate::i18n::{Locale, gettext};
use crate::model::{Action, ChatId, Content, STATUS_LIFE_SECS, StatusKind, StatusUpdate};
use crate::theme::{self, Icon, Palette};
use crate::ui::widgets;

/// The backgrounds a text status can be posted on, as 0xAARRGGBB.
pub const BACKGROUNDS: [u32; 6] = [
    0xFF1E6E4F, 0xFF1F3A5F, 0xFF5B2A6E, 0xFF7A2E1D, 0xFF2E4A2E, 0xFF3A3A3A,
];

/// The name of a background, in the reader's language, for the swatches'
/// accessible names. Each name is its own literal, so extraction finds it.
fn background_name(locale: Locale, background: u32) -> std::borrow::Cow<'static, str> {
    match BACKGROUNDS.iter().position(|known| *known == background) {
        Some(0) => gettext(locale, "Green"),
        Some(1) => gettext(locale, "Blue"),
        Some(2) => gettext(locale, "Purple"),
        Some(3) => gettext(locale, "Red"),
        Some(4) => gettext(locale, "Olive"),
        Some(5) => gettext(locale, "Gray"),
        _ => gettext(locale, "Color"),
    }
}

/// A background as a colour.
fn background_color(background: u32) -> Color32 {
    let [alpha, red, green, blue] = background.to_be_bytes();
    Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

/// The room around a pane's contents, the same on every side.
const PAD: f32 = 20.0;
/// The gap between a pane's parts.
const GAP: f32 = 12.0;
/// The height of the composer's row of controls under its card.
const CONTROLS: f32 = 36.0;
/// A post's card's corners.
const CARD_RADIUS: u8 = 10;

/// Asks for a repaint when the next status reaches its 24 hours, so an open
/// Updates page drops it without waiting for another event.
fn schedule_expiry(ctx: &egui::Context, statuses: &[StatusUpdate]) {
    let now = crate::util::now();
    if let Some(next) = statuses
        .iter()
        .filter(|status| status.is_live(now))
        .map(|status| status.timestamp + STATUS_LIFE_SECS)
        .min()
    {
        ctx.request_repaint_after(std::time::Duration::from_secs((next - now).max(1) as u64));
    }
}

/// The badge naming a status kind: personal, group, or group-tagged,
/// with the tagged groups named where the post named them.
fn kind_label(locale: Locale, status: &StatusUpdate) -> String {
    match status.kind() {
        StatusKind::Personal => gettext(locale, "Personal status").into_owned(),
        StatusKind::Group => gettext(locale, "Group status").into_owned(),
        StatusKind::GroupTagged => "@ Menyebut grup Anda".to_owned(),
    }
}

/// One entry's run of statuses, oldest first, with their newest time: a
/// poster's own statuses, or a group's group statuses under the group.
#[derive(Clone, Debug)]
pub struct Group {
    /// The entry's key: the poster, or the group for a group status.
    pub sender: ChatId,
    /// The name the newest post carried (usually the poster's profile
    /// name): only a hint for [`entry_title`], which resolves the saved
    /// contact name first, as the chat list does.
    pub name: String,
    /// The group, when this entry is a group's statuses.
    pub group: Option<ChatId>,
    pub statuses: Vec<StatusUpdate>,
}

impl Group {
    /// The newest time in the run.
    pub fn latest(&self) -> i64 {
        self.statuses
            .last()
            .map(|status| status.timestamp)
            .unwrap_or(0)
    }

    /// Whether these are our own posts. A group's entry is the group's,
    /// even when every post in it is ours.
    pub fn ours(&self) -> bool {
        self.group.is_none() && self.statuses.iter().any(|status| status.from_me)
    }

    /// The name the list and the viewer give the poster: ours are "My
    /// status", as on the phone.
    pub fn title(&self, locale: Locale) -> String {
        if self.ours() {
            gettext(locale, "My status").into_owned()
        } else {
            self.name.clone()
        }
    }

    /// How many posts this device has not shown yet.
    pub fn unseen(&self) -> usize {
        self.statuses.iter().filter(|status| !status.viewed).count()
    }
}

/// Groups the statuses still inside their 24 hours by poster: ours first,
/// then the rest by their newest post, each run oldest first so the viewer
/// plays them in order.
pub fn grouped(statuses: &[StatusUpdate]) -> Vec<Group> {
    let now = crate::util::now();
    let mut groups: Vec<Group> = Vec::new();
    for status in statuses.iter().filter(|status| status.is_live(now)) {
        match groups
            .iter_mut()
            .find(|group| group.sender == status.entry_key())
        {
            Some(group) => group.statuses.push(status.clone()),
            None => groups.push(Group {
                sender: status.entry_key().to_owned(),
                // A group's title comes from its chat where the row is
                // drawn; the poster's name would name the wrong entry.
                name: if status.group.is_some() {
                    String::new()
                } else {
                    status.display_name()
                },
                group: status.group.clone(),
                statuses: vec![status.clone()],
            }),
        }
    }
    for group in &mut groups {
        group.statuses.sort_by_key(|status| status.timestamp);
    }
    groups.sort_by(|left, right| {
        right
            .ours()
            .cmp(&left.ours())
            .then_with(|| right.latest().cmp(&left.latest()))
    });
    groups
}

/// Stable id of a poster's row, for tests.
pub fn row_id(sender: &str) -> egui::Id {
    egui::Id::unique(("status-row", sender))
}

/// The list pane under the header: one row per poster.
pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    schedule_expiry(ui.ctx(), &app.statuses);
    let groups = grouped(&app.statuses);
    let mut actions = Vec::new();
    // The rows start right under the header, as the chat header's line.
    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical()
        .id_salt("status-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            // "My status" is always there, as on the phone: with a live
            // post it is the first group below; without one this row
            // stands in its place, so adding a status never depends on
            // already having one. It used to vanish with the last post.
            if !groups.iter().any(|group| group.ours()) {
                my_status_row(app, ui, &mut actions);
            }
            if groups.is_empty() {
                let (title, body) = if app.statuses_loaded {
                    (
                        gettext(app.locale, "No updates"),
                        gettext(
                            app.locale,
                            "Status updates from your contacts, and the ones you post, appear here for 24 hours.",
                        ),
                    )
                } else {
                    (
                        gettext(app.locale, "Loading…"),
                        gettext(app.locale, "Reading this account's status updates."),
                    )
                };
                Frame::new()
                    .inner_margin(Margin::symmetric(24, 0))
                    .show(ui, |ui| {
                        widgets::empty_state(
                            ui,
                            &palette,
                            Icon::CircleDashed,
                            title.as_ref(),
                            body.as_ref(),
                        );
                    });
                return;
            }
            for group in &groups {
                row(app, ui, group, &mut actions);
            }
        });
    app.actions.extend(actions);
}

/// The permanent "My status" row, shown while we have no live post:
/// our picture with a plus badge, and a tap opens the composer, as on
/// the phone.
fn my_status_row(app: &mut App, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
    use super::chats::row_layout as layout;
    let palette = app.palette;
    let locale = app.locale;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, theme::ROW_HEIGHT), Sense::hover());
    let response = ui
        .interact(rect, row_id("my-status"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    let name = gettext(locale, "My status").into_owned();
    let summary = gettext(locale, "Tap to add a status update").into_owned();
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            ui.is_enabled(),
            format!("{name}, {summary}"),
        )
    });
    if response.clicked() && !app.status_composing {
        actions.push(Action::ComposeStatus);
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    if app.status_composing {
        widgets::row_highlight(ui, &palette, rect, palette.surface_active);
    } else if response.hovered() {
        widgets::row_highlight(ui, &palette, rect, palette.surface_hover);
    }
    let avatar_rect = Rect::from_center_size(
        pos2(rect.left() + layout::AVATAR_CENTER, rect.center().y),
        Vec2::splat(layout::AVATAR),
    );
    let picture = app.own_avatar();
    let own_name = app.display_label(locale);
    let own_id = app.me.clone().unwrap_or_default();
    widgets::paint_avatar(
        ui,
        &palette,
        avatar_rect,
        &own_name,
        &own_id,
        picture.as_deref(),
    );
    // The plus badge on the picture's corner, as on the phone.
    let badge = Rect::from_center_size(
        pos2(avatar_rect.right() - 7.0, avatar_rect.bottom() - 7.0),
        Vec2::splat(18.0),
    );
    ui.painter()
        .circle_filled(badge.center(), 9.0, palette.accent);
    ui.painter()
        .circle_stroke(badge.center(), 9.0, egui::Stroke::new(2.0, palette.panel));
    theme::paint_icon(ui, Icon::Plus, badge.shrink(3.0), 12.0, palette.on_accent);
    let left = rect.left() + layout::TEXT_LEFT;
    let right = rect.right() - layout::RIGHT_INSET;
    widgets::line(
        ui,
        &name,
        theme::medium(layout::NAME_SIZE),
        palette.text,
        (right - left).max(0.0),
        1,
    )
    .paint(ui, pos2(left, rect.top() + layout::NAME_TOP), palette.text);
    widgets::line(
        ui,
        &summary,
        theme::regular(layout::LINE_SIZE),
        palette.secondary,
        (right - left).max(0.0),
        1,
    )
    .paint(
        ui,
        pos2(left, rect.top() + layout::LINE_TOP),
        palette.secondary,
    );
}

/// What a poster's row says under their name: how many posts, and how many
/// of them are new.
fn row_summary(locale: Locale, group: &Group) -> String {
    let count = group.statuses.len();
    let summary = if count == 1 {
        gettext(locale, "1 update").into_owned()
    } else {
        gettext(locale, "{count} updates").replace("{count}", &count.to_string())
    };
    let summary = match group.unseen() {
        0 => summary,
        unseen => format!(
            "{summary} · {}",
            gettext(locale, "{count} new").replace("{count}", &unseen.to_string())
        ),
    };
    // The entry's kind, when it is not an ordinary personal status:
    // a group's entry, or a poster whose posts tag a group. Deleted
    // posts kept by anti-delete say so too.
    let summary = if group.group.is_some() {
        format!("{summary} · {}", gettext(locale, "Group status"))
    } else if group
        .statuses
        .iter()
        .any(|status| status.kind() == StatusKind::GroupTagged)
    {
        format!("{summary} · {}", gettext(locale, "Tagged group"))
    } else {
        summary
    };
    let deleted = group
        .statuses
        .iter()
        .filter(|status| status.deleted)
        .count();
    let summary = if deleted > 0 {
        format!(
            "{summary} · {}",
            gettext(locale, "{count} deleted").replace("{count}", &deleted.to_string())
        )
    } else {
        summary
    };
    // Our own entry says how many people saw its posts in all: one person
    // who saw three posts is one viewer, not three.
    let viewers = unique_viewers(group);
    if group.ours() && viewers > 0 {
        format!(
            "{summary} · {}",
            gettext(locale, "{count} viewers").replace("{count}", &viewers.to_string())
        )
    } else {
        summary
    }
}

/// How many distinct people saw any of this group's posts.
fn unique_viewers(group: &Group) -> usize {
    group
        .statuses
        .iter()
        .flat_map(|status| status.viewers.iter().map(|viewer| viewer.id.as_str()))
        .collect::<std::collections::HashSet<_>>()
        .len()
}

/// One poster's row, laid out as a chat row is: their picture with a ring
/// (the accent's while something is unseen), their name, what they posted,
/// and when.
fn row(app: &mut App, ui: &mut egui::Ui, group: &Group, actions: &mut Vec<Action>) {
    use super::chats::row_layout as layout;
    let palette = app.palette;
    let locale = app.locale;
    let selected =
        app.status_viewer.as_deref() == Some(group.sender.as_str()) && !app.status_composing;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, theme::ROW_HEIGHT), Sense::hover());
    let response = ui
        .interact(rect, row_id(&group.sender), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    let unseen = group.unseen() > 0;
    let stamp = crate::util::chat_stamp(locale, group.latest());
    let summary = row_summary(locale, group);
    let name = entry_title(app, group);
    let spoken = format!("{name}, {summary}, {stamp}");
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            selected,
            spoken.as_str(),
        )
    });
    // Press-and-hold opens the stealth preview: hold until it appears,
    // then release — it stays open to browse all of this person's posts
    // with no viewed mark and no receipt. A normal click still opens.
    let hold_id = egui::Id::unique("status-hold-preview");
    let now = ui.input(|input| input.time);
    let primary_down = ui.input(|input| input.pointer.primary_down());
    let mut hold = ui
        .ctx()
        .data(|data| data.get_temp::<(String, f64, bool)>(hold_id));
    let mine = matches!(&hold, Some((sender, _, _)) if sender == &group.sender);
    if primary_down
        && response.is_pointer_button_down_on()
        && !mine
        && app.status_hold_preview.is_none()
    {
        hold = Some((group.sender.clone(), now, false));
    }
    if primary_down
        && let Some((sender, started, shown)) = &mut hold
        && sender == &group.sender
        && now - *started >= 0.35
    {
        *shown = true;
    }
    let triggered = matches!(&hold, Some((sender, _, true)) if sender == &group.sender);
    if triggered && app.status_hold_preview.is_none() {
        let mut sorted: Vec<&StatusUpdate> = group.statuses.iter().collect();
        sorted.sort_by_key(|status| status.timestamp);
        if let Some(first) = sorted
            .iter()
            .find(|status| !status.viewed)
            .or_else(|| sorted.first())
        {
            actions.push(Action::HoldStatusPreview(Some(first.id.clone())));
        }
    }
    if primary_down && mine {
        ui.ctx().request_repaint();
    }
    if response.clicked() {
        if !triggered && app.status_hold_preview.is_none() {
            actions.push(Action::OpenStatusSender(group.sender.clone()));
        }
        if mine {
            hold = None;
        }
    } else if !primary_down && mine {
        hold = None;
    }
    ui.ctx().data_mut(|data| match hold {
        Some(hold) => {
            data.insert_temp(hold_id, hold);
        }
        None => {
            data.remove_temp::<(String, f64, bool)>(hold_id);
        }
    });
    // The open preview for this person (stays after release).
    if let Some(held_id) = app.status_hold_preview.clone()
        && group.statuses.iter().any(|status| status.id == held_id)
    {
        let mut sorted: Vec<StatusUpdate> = group.statuses.clone();
        sorted.sort_by_key(|status| status.timestamp);
        if let Some(index) = sorted.iter().position(|status| status.id == held_id) {
            hold_preview(app, ui, &palette, locale, &name, &sorted, index, actions);
        }
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    if selected {
        widgets::row_highlight(ui, &palette, rect, palette.surface_active);
    } else if response.hovered() {
        widgets::row_highlight(ui, &palette, rect, palette.surface_hover);
    }
    let avatar_rect = Rect::from_center_size(
        pos2(rect.left() + layout::AVATAR_CENTER, rect.center().y),
        Vec2::splat(layout::AVATAR),
    );
    let picture = app.avatar(&group.sender);
    widgets::paint_avatar(
        ui,
        &palette,
        avatar_rect,
        &name,
        &group.sender,
        picture.as_deref(),
    );
    widgets::paint_status_ring(ui, &palette, avatar_rect, unseen);
    let left = rect.left() + layout::TEXT_LEFT;
    let right = rect.right() - layout::RIGHT_INSET;
    let (stamp_color, line_color) = if unseen {
        (palette.accent, palette.secondary)
    } else {
        (palette.dim, palette.dim)
    };
    let stamp = ui
        .painter()
        .layout_no_wrap(stamp, theme::regular(layout::STAMP_SIZE), stamp_color);
    let name_top = rect.top() + layout::NAME_TOP;
    ui.painter().galley(
        pos2(right - stamp.size().x, name_top + 1.0),
        stamp.clone(),
        stamp_color,
    );
    let name_font = if unseen {
        theme::semibold(layout::NAME_SIZE)
    } else {
        theme::medium(layout::NAME_SIZE)
    };
    let name_width = (right - stamp.size().x - 8.0 - left).max(0.0);
    widgets::line(ui, &name, name_font, palette.text, name_width, 1).paint(
        ui,
        pos2(left, name_top),
        palette.text,
    );
    widgets::line(
        ui,
        &summary,
        theme::regular(layout::LINE_SIZE),
        line_color,
        (right - left).max(0.0),
        1,
    )
    .paint(ui, pos2(left, rect.top() + layout::LINE_TOP), line_color);
}

/// The size a picture of `dimensions` takes inside `room`, scaled to
/// touch one edge without cropping or stretching. Unknown dimensions
/// fill the room and let the image widget keep the aspect itself.
fn fitted_media_size(room: Vec2, dimensions: Option<(u32, u32)>) -> Vec2 {
    match dimensions {
        Some((width, height)) if width > 0 && height > 0 => {
            let size = vec2(width as f32, height as f32);
            size * (room.x / size.x).min(room.y / size.y)
        }
        _ => room,
    }
}

/// The stealth preview card: opened by press-and-hold, stays open after
/// release to browse all of the person's posts. Nothing here marks a
/// post viewed or tells WhatsApp — that is the point of the preview.
/// Close with the X, Esc, or a click outside the card.
fn hold_preview(
    app: &App,
    ui: &egui::Ui,
    palette: &Palette,
    locale: Locale,
    name: &str,
    statuses: &[StatusUpdate],
    index: usize,
    actions: &mut Vec<Action>,
) {
    let status = &statuses[index];
    let screen = ui.ctx().content_rect();
    if ui.input(|input| input.key_pressed(Key::Escape)) {
        actions.push(Action::HoldStatusPreview(None));
        return;
    }
    // Dim backdrop; a click on it (outside the card) closes.
    egui::Area::new(egui::Id::unique("status-hold-backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ui.ctx(), |ui| {
            let (rect, response) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_black_alpha(160));
            if response.clicked() {
                actions.push(Action::HoldStatusPreview(None));
            }
        });
    let size = vec2(
        340.0_f32.min(screen.width() - 32.0),
        520.0_f32.min(screen.height() - 32.0),
    );
    egui::Area::new(egui::Id::unique(("status-hold-card", &status.id)))
        .order(egui::Order::Tooltip)
        .fixed_pos(screen.center() - size / 2.0)
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(palette.surface)
                .corner_radius(16.0)
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(size.x - 28.0);
                    // Progress segments, one per post.
                    progress(ui, palette, statuses.len(), index);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        theme::text(ui, name.to_owned(), theme::semibold(14.0), palette.text);
                        theme::icon(ui, Icon::EyeOff, 15.0, palette.secondary);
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
                                actions.push(Action::HoldStatusPreview(None));
                            }
                            theme::text(
                                ui,
                                format!("{} / {}", index + 1, statuses.len()),
                                theme::regular(12.0),
                                palette.secondary,
                            );
                        });
                    });
                    ui.add_space(8.0);
                    // The preview card is a fixed height: a long caption
                    // gets a capped, scrollable room and the media gives
                    // up the space, so caption + media + controls always
                    // fit inside the card instead of spilling past it.
                    let preview_caption = (!matches!(status.content, Content::Text { .. }))
                        .then(|| status.caption().filter(|c| !c.trim().is_empty()))
                        .flatten()
                        .map(|caption| {
                            widgets::paragraph(
                                ui,
                                caption,
                                theme::regular(13.0),
                                palette.text,
                                (ui.available_width() - 14.0).max(0.0),
                                Align::LEFT,
                            )
                        });
                    let caption_room = preview_caption
                        .as_ref()
                        .map_or(0.0, |laid| laid.size().y.min(140.0));
                    let media_height = (size.y - 150.0 - caption_room).max(120.0);
                    match &status.content {
                        Content::Text { text, .. } => {
                            let bg = status
                                .background
                                .map(background_color)
                                .unwrap_or(palette.surface_active);
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), media_height),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(rect, 10.0, bg);
                            if let Some(frame) = app.video.status(&status.id).and_then(|p| p.frame)
                            {
                                app.video.saw(&status.id);
                                let shape = frame.resolution_vec2();
                                let scale = (rect.width() / shape.x.max(1.0))
                                    .min(rect.height() / shape.y.max(1.0));
                                let draw = Rect::from_center_size(rect.center(), shape * scale);
                                ui.painter().image(
                                    frame.id(),
                                    draw,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            // Wrap inside the card (painter.text does not
                            // wrap, so long statuses ran off-screen),
                            // shrink a little for long text, and scroll
                            // vertically when it still does not fit.
                            let inner = rect.shrink2(vec2(16.0, 12.0));
                            let size = if text.chars().count() > 280 {
                                14.0
                            } else if text.chars().count() > 120 {
                                16.0
                            } else {
                                18.0
                            };
                            let laid = widgets::paragraph(
                                ui,
                                text,
                                theme::semibold(size),
                                Color32::WHITE,
                                inner.width(),
                                Align::Center,
                            );
                            let height = laid.size().y;
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(inner)
                                    .layout(Layout::top_down(Align::Center)),
                            );
                            egui::ScrollArea::vertical()
                                .id_salt(("status-hold-text", &status.id))
                                .max_height(inner.height())
                                .auto_shrink([false, true])
                                .show(&mut child, |ui| {
                                    ui.vertical_centered(|ui| {
                                        ui.add_space(((inner.height() - height) / 2.0).max(0.0));
                                        laid.show(ui, Color32::WHITE);
                                    });
                                });
                        }
                        Content::Image { media, .. } => {
                            if let Some(path) = media.path.as_deref().filter(|path| path.is_file())
                            {
                                // Centre the picture in the full media
                                // area: a tall picture fitted by height
                                // used to sit against the left edge with
                                // all the spare room piled on the right.
                                let (rect, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), media_height),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(rect, 10.0, palette.surface_active);
                                let fitted =
                                    fitted_media_size(rect.size(), media.width.zip(media.height));
                                let draw = Rect::from_center_size(rect.center(), fitted);
                                ui.put(
                                    draw,
                                    widgets::file_image(ui, path).fit_to_exact_size(draw.size()),
                                );
                            } else {
                                let failed = status.media_unavailable();
                                if !failed {
                                    actions.push(Action::FetchStatusMedia {
                                        id: status.id.clone(),
                                    });
                                }
                                let (rect, _) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), media_height),
                                    Sense::hover(),
                                );
                                missing(
                                    ui,
                                    palette,
                                    rect,
                                    MissingMedia {
                                        failed,
                                        unavailable: status.deleted,
                                        downloading: gettext(locale, "Downloading the picture…"),
                                        could_not: if status.deleted {
                                            gettext(locale, "Deleted by sender")
                                        } else {
                                            gettext(locale, "Could not download the picture")
                                        },
                                        try_again: gettext(locale, "Try again"),
                                    },
                                    &status.id,
                                    actions,
                                );
                            }
                        }
                        Content::Video { media, .. } => {
                            let path = media.path.as_deref().filter(|path| path.is_file());
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), media_height),
                                Sense::hover(),
                            );
                            match path {
                                Some(path) => {
                                    if app.video_status.as_deref() != Some(status.id.as_str()) {
                                        actions.push(Action::PlayVideo {
                                            message: status.id.clone(),
                                            path: path.to_owned(),
                                        });
                                    }
                                    app.video.saw(&status.id);
                                    let playing = app.video.status(&status.id);
                                    match playing.as_ref().and_then(|p| p.frame.clone()) {
                                        Some(frame) => {
                                            let shape = frame.resolution_vec2();
                                            let scale = (rect.width() / shape.x.max(1.0))
                                                .min(rect.height() / shape.y.max(1.0));
                                            let draw = Rect::from_center_size(
                                                rect.center(),
                                                shape * scale,
                                            );
                                            ui.painter().image(
                                                frame.id(),
                                                draw,
                                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                                Color32::WHITE,
                                            );
                                        }
                                        None => {
                                            ui.painter().rect_filled(
                                                rect,
                                                10.0,
                                                palette.surface_active,
                                            );
                                            theme::paint_spinner(
                                                ui,
                                                Rect::from_center_size(
                                                    rect.center(),
                                                    Vec2::splat(48.0),
                                                ),
                                                22.0,
                                                palette.text,
                                            );
                                        }
                                    }
                                    if let Some(playing) = &playing {
                                        let bar = Rect::from_min_size(
                                            pos2(rect.left(), rect.bottom() - 4.0),
                                            vec2(rect.width(), 4.0),
                                        );
                                        ui.painter().rect_filled(bar, 2.0, palette.outline);
                                        let filled = Rect::from_min_size(
                                            bar.min,
                                            vec2(bar.width() * playing.fraction(), 4.0),
                                        );
                                        ui.painter().rect_filled(filled, 2.0, palette.accent);
                                    }
                                    ui.ctx().request_repaint();
                                }
                                None => {
                                    let failed = status.media_unavailable();
                                    if !failed {
                                        actions.push(Action::FetchStatusMedia {
                                            id: status.id.clone(),
                                        });
                                    }
                                    ui.painter().rect_filled(rect, 10.0, palette.surface_active);
                                    missing(
                                        ui,
                                        palette,
                                        rect,
                                        MissingMedia {
                                            failed,
                                            unavailable: status.deleted,
                                            downloading: gettext(locale, "Downloading the video…"),
                                            could_not: if status.deleted {
                                                gettext(locale, "Deleted by sender")
                                            } else {
                                                gettext(locale, "Could not download the video")
                                            },
                                            try_again: gettext(locale, "Try again"),
                                        },
                                        &status.id,
                                        actions,
                                    );
                                }
                            }
                        }
                        _ => {
                            theme::text(
                                ui,
                                status.content.summary(),
                                theme::regular(13.5),
                                palette.secondary,
                            );
                        }
                    }
                    if let Some(laid) = preview_caption {
                        ui.add_space(6.0);
                        egui::ScrollArea::vertical()
                            .id_salt(("status-preview-caption", &status.id))
                            .max_height(caption_room)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                laid.show(ui, palette.text);
                            });
                    }
                    ui.add_space(10.0);
                    // A deleted or unavailable status has nothing to
                    // repost or download; say so plainly instead of
                    // offering buttons that cannot work.
                    let gone = status.deleted || status.media_unavailable();
                    if gone {
                        ui.horizontal(|ui| {
                            theme::icon(ui, Icon::Ban, 14.0, palette.dim);
                            theme::text(
                                ui,
                                gettext(locale, "Deleted by sender").as_ref(),
                                theme::regular(13.0),
                                palette.dim,
                            );
                        });
                    }
                    ui.horizontal(|ui| {
                        if !gone && ui.button("Repost").clicked() {
                            actions.push(Action::RepostStatus(status.id.clone()));
                        }
                        if !gone && ui.button("Download").clicked() {
                            actions.push(Action::DownloadStatus(status.id.clone()));
                        }
                        if let Some(url) = status.caption().and_then(crate::instant_view::find_url)
                        {
                            let is_video = crate::video_link::embed_url(&url).is_some();
                            if ui
                                .button(if is_video {
                                    "▶ Putar"
                                } else {
                                    "⚡ INSTANT VIEW"
                                })
                                .clicked()
                            {
                                actions.push(if is_video {
                                    Action::PlayVideoLink {
                                        message: status.id.clone(),
                                        url,
                                    }
                                } else {
                                    Action::InstantView(url)
                                });
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                index > 0,
                                egui::Button::new(gettext(locale, "Previous").as_ref()),
                            )
                            .clicked()
                        {
                            actions.push(Action::HoldStatusPreview(Some(
                                statuses[index - 1].id.clone(),
                            )));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    index + 1 < statuses.len(),
                                    egui::Button::new(gettext(locale, "Next").as_ref()),
                                )
                                .clicked()
                            {
                                actions.push(Action::HoldStatusPreview(Some(
                                    statuses[index + 1].id.clone(),
                                )));
                            }
                        });
                    });
                });
        });
}

/// The name a status post itself carried, cleaned up as a fallback hint
/// for [`App::display_name_or`]: a stored label may wear the push-name
/// tilde (`~By`) or be only the poster's number, and neither is a name
/// to show again — the resolver formats the number from the id itself.
fn poster_hint(carried: &str) -> Option<&str> {
    let name = carried.trim().strip_prefix('~').unwrap_or(carried.trim());
    (!name.is_empty() && !crate::model::is_number_only(name)).then_some(name)
}

/// An entry's title: the group's own name for a group status entry,
/// "My status" for ours, else the poster's name resolved the way the
/// chat list resolves it — the saved contact name first, so a poster
/// saved in the phone's address book never shows under the profile
/// (push) name their post carried. The carried name is only the hint
/// for someone with no saved name, exactly as a message's sender name
/// is in a chat. Resolving here, at draw time, also means a contact
/// name that syncs after the post arrived names the entry at once.
fn entry_title(app: &App, group: &Group) -> String {
    if let Some(group_id) = &group.group
        && let Some(chat) = app.chat(group_id)
    {
        return app.chat_title(chat);
    }
    if group.group.is_some() {
        return group
            .sender
            .split('@')
            .next()
            .unwrap_or(&group.sender)
            .to_owned();
    }
    if group.ours() {
        return group.title(app.locale);
    }
    app.display_name_or(&group.sender, poster_hint(&group.name))
}

/// The pane beside the list: the viewer, the composer, or what Updates is.
pub fn show(app: &mut App, ui: &mut egui::Ui) {
    schedule_expiry(ui.ctx(), &app.statuses);
    // The header and the body meet with no gap: the body keeps its own room.
    ui.spacing_mut().item_spacing.y = 0.0;
    if app.status_composing {
        forget_status_zoom_unless(ui.ctx(), None);
        composer(app, ui);
    } else if let Some(sender) = app.status_viewer.clone() {
        viewer(app, ui, &sender);
    } else {
        forget_status_zoom_unless(ui.ctx(), None);
        let palette = app.palette;
        widgets::empty_state(
            ui,
            &palette,
            Icon::CircleDashed,
            gettext(app.locale, "Updates").as_ref(),
            gettext(
                app.locale,
                "Click a person to see their status. Updates disappear after 24 hours.",
            )
            .as_ref(),
        );
    }
}

/// Where the pane's header was last laid out, for layout tests.
pub(crate) fn header_rect_id() -> egui::Id {
    egui::Id::unique("updates-header")
}

/// The pane's header, as tall as the chat header and laid out as it is: a
/// picture when the pane shows a person's posts, the title with a line
/// under it, and Close at the right. Returns whether Close was clicked.
fn header(
    app: &mut App,
    ui: &mut egui::Ui,
    person: Option<(&str, &str)>,
    title: &str,
    subtitle: Option<&str>,
) -> bool {
    let palette = app.palette;
    let mut close = false;
    let rect = Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            let room = super::pane::caption_header(ui, vec2(14.0, 8.0));
            ui.horizontal(|ui| {
                ui.set_min_height(super::conversation::HEADER_ROW);
                ui.add_space(room.left);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(room.right);
                    close = theme::icon_button(
                        ui,
                        Icon::X,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(app.locale, "Close").as_ref(),
                    )
                    .clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if let Some((name, id)) = person {
                            let picture = app.avatar(id);
                            widgets::avatar(ui, &palette, name, id, 40.0, picture.as_deref());
                            ui.add_space(4.0);
                        }
                        let width = ui.available_width().max(1.0);
                        ui.allocate_ui_with_layout(
                            vec2(width, 40.0),
                            match subtitle {
                                // The name and the line under it align with
                                // the picture's edges, as the chat header's.
                                Some(_) => Layout::top_down(Align::Min),
                                None => Layout::left_to_right(Align::Center),
                            },
                            |ui| match subtitle {
                                Some(subtitle) => {
                                    widgets::rich_text(
                                        ui,
                                        title,
                                        theme::semibold(15.0),
                                        palette.text,
                                    );
                                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                                        widgets::rich_text(
                                            ui,
                                            subtitle,
                                            theme::regular(12.5),
                                            palette.secondary,
                                        );
                                    });
                                }
                                None => {
                                    widgets::rich_text(
                                        ui,
                                        title,
                                        theme::semibold(17.0),
                                        palette.text,
                                    );
                                }
                            },
                        );
                    });
                });
            });
        })
        .response
        .rect;
    ui.ctx()
        .data_mut(|data| data.insert_temp(header_rect_id(), rect));
    // The hairline sits inside the header, as the chat header's does. A
    // vibrant chat header has none, so this one has none either.
    if !palette.vibrant() {
        ui.painter().rect_filled(
            Rect::from_x_y_ranges(rect.x_range(), (rect.bottom() - 1.0)..=rect.bottom()),
            0.0,
            palette.outline,
        );
    }
    close
}

/// The pane's body under its header, with [`PAD`] on every side.
fn body(palette: &Palette, ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui)) {
    Frame::new()
        .fill(palette.panel)
        .inner_margin(Margin::same(PAD as i8))
        .show(ui, |ui| {
            let size = ui.available_size();
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            contents(ui);
        });
}

/// Where the shown post's card was last laid out, for layout tests.
pub(crate) fn card_rect_id() -> egui::Id {
    egui::Id::unique("updates-card")
}

/// The viewer's colours: the selected theme's, darkened into the dark
/// stage a status plays on, with its accent and danger kept as chosen.
fn viewer_palette(palette: &Palette) -> Palette {
    let mut dark = *palette;
    let stage = if palette.dark { 0.55 } else { 0.16 };
    dark.window = palette.window.gamma_multiply(stage);
    dark.panel = palette.panel.gamma_multiply(stage);
    dark.surface = palette
        .surface
        .gamma_multiply(if palette.dark { 0.8 } else { 0.3 });
    dark.surface_hover = dark.surface.gamma_multiply(1.25);
    dark.surface_active = dark.surface.gamma_multiply(1.45);
    dark.outline = Color32::from_white_alpha(70);
    dark.text = Color32::WHITE;
    dark.secondary = Color32::from_white_alpha(190);
    dark.dim = Color32::from_white_alpha(140);
    dark
}

/// One piece of viewer-local state (a panel open, a draft), kept in egui's
/// memory under the post it belongs to, so stepping to another post and
/// back keeps it and nothing outlives the window.
fn viewer_state<T: Clone + Send + Sync + 'static>(
    ctx: &egui::Context,
    kind: &'static str,
    status_id: &str,
) -> Option<T> {
    ctx.data(|data| data.get_temp::<T>(egui::Id::unique((kind, status_id))))
}

fn set_viewer_state<T: Clone + Send + Sync + 'static>(
    ctx: &egui::Context,
    kind: &'static str,
    status_id: &str,
    value: Option<T>,
) {
    ctx.data_mut(|data| {
        let id = egui::Id::unique((kind, status_id));
        match value {
            Some(value) => {
                data.insert_temp(id, value);
            }
            None => data.remove::<T>(id),
        }
    });
}

/// The height of the viewer's bottom action bar.
const BOTTOM_BAR: f32 = 56.0;

/// What the viewer is doing besides the post: nothing, listing who saw our
/// post (a sheet over the post, as on the phone), editing its words, or
/// asking before deleting it (both under the post).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewerPanel {
    None,
    Viewers,
    Edit,
    ConfirmDelete,
}

impl ViewerPanel {
    fn height(self, status: &StatusUpdate) -> f32 {
        match self {
            ViewerPanel::None => 0.0,
            // A grab handle, a title and up to four viewers; the rest scroll.
            ViewerPanel::Viewers => 56.0 + 48.0 * status.viewers.len().clamp(1, 4) as f32,
            ViewerPanel::Edit => 172.0,
            ViewerPanel::ConfirmDelete => 64.0,
        }
    }
}

/// Which panel is open under this post.
fn open_panel(ctx: &egui::Context, status_id: &str) -> ViewerPanel {
    match viewer_state::<u8>(ctx, "status-panel", status_id) {
        Some(1) => ViewerPanel::Viewers,
        Some(2) => ViewerPanel::Edit,
        Some(3) => ViewerPanel::ConfirmDelete,
        _ => ViewerPanel::None,
    }
}

fn set_open_panel(ctx: &egui::Context, status_id: &str, panel: ViewerPanel) {
    let value = match panel {
        ViewerPanel::None => None,
        ViewerPanel::Viewers => Some(1u8),
        ViewerPanel::Edit => Some(2),
        ViewerPanel::ConfirmDelete => Some(3),
    };
    set_viewer_state(ctx, "status-panel", status_id, value);
}

/// How far a status picture or video zooms: fitted, to four times.
const STATUS_ZOOM_MAX: f32 = 4.0;
/// One zoom button press, and one wheel notch, as in the image preview.
const STATUS_ZOOM_STEP: f32 = 1.25;
/// Where a double click lands a fitted post.
const STATUS_ZOOM_DOUBLE: f32 = 2.0;

/// The viewer's zoom on the post on screen. One state for the viewer,
/// not one per post: stepping to another post resets it, as leaving
/// the post does. Kept in egui's memory, so nothing outlives the
/// window and no app state changes from inside the view.
#[derive(Clone)]
struct StatusZoom {
    status: String,
    scale: f32,
    pan: Vec2,
    /// Where the pointer went down on the media, while it is down.
    press: Option<egui::Pos2>,
    last: Option<egui::Pos2>,
    moved: bool,
    /// The last plain click on the media, for telling a double click.
    last_click: Option<(f64, egui::Pos2)>,
}

impl StatusZoom {
    fn fitted(status: &str) -> Self {
        Self {
            status: status.to_owned(),
            scale: 1.0,
            pan: Vec2::ZERO,
            press: None,
            last: None,
            moved: false,
            last_click: None,
        }
    }
}

fn status_zoom(ctx: &egui::Context, status_id: &str) -> StatusZoom {
    match viewer_state::<StatusZoom>(ctx, "status-zoom", "") {
        Some(zoom) if zoom.status == status_id => zoom,
        _ => StatusZoom::fitted(status_id),
    }
}

fn set_status_zoom(ctx: &egui::Context, zoom: &StatusZoom) {
    set_viewer_state(ctx, "status-zoom", "", Some(zoom.clone()));
}

/// Puts a zoomed post back to fitted, for Escape: true when there was
/// a zoom to reset, so the key does not also close the viewer.
pub(crate) fn reset_status_zoom(ctx: &egui::Context) -> bool {
    match viewer_state::<StatusZoom>(ctx, "status-zoom", "") {
        Some(zoom) if zoom.scale > 1.0 => {
            set_viewer_state::<StatusZoom>(ctx, "status-zoom", "", None);
            true
        }
        _ => false,
    }
}

/// Forgets the zoom when the post on screen is not the one it belongs
/// to, or none is: stepping to another post, and closing the viewer,
/// both start the next post fitted.
fn forget_status_zoom_unless(ctx: &egui::Context, status_id: Option<&str>) {
    if let Some(zoom) = viewer_state::<StatusZoom>(ctx, "status-zoom", "")
        && Some(zoom.status.as_str()) != status_id
    {
        set_viewer_state::<StatusZoom>(ctx, "status-zoom", "", None);
    }
}

/// The pan that keeps a zoomed post sensible in its viewport: a post
/// larger than the viewport always covers it, a smaller one stays
/// inside it, and a fitted post does not pan at all.
fn clamp_status_pan(base: Rect, viewport: Rect, scale: f32, pan: Vec2) -> Vec2 {
    if scale <= 1.0 {
        return Vec2::ZERO;
    }
    let zoomed = base.size() * scale;
    let axis = |center: f32, size: f32, low: f32, high: f32, pan: f32| {
        let (first, second) = (low + size / 2.0 - center, high - size / 2.0 - center);
        pan.clamp(first.min(second), first.max(second))
    };
    vec2(
        axis(
            base.center().x,
            zoomed.x,
            viewport.left(),
            viewport.right(),
            pan.x,
        ),
        axis(
            base.center().y,
            zoomed.y,
            viewport.top(),
            viewport.bottom(),
            pan.y,
        ),
    )
}

/// Zooms by `factor` keeping the media point under `anchor` there.
fn zoom_status_at(zoom: &mut StatusZoom, base: Rect, anchor: egui::Pos2, factor: f32) {
    let scale = (zoom.scale * factor).clamp(1.0, STATUS_ZOOM_MAX);
    if scale <= 1.0 {
        zoom.scale = 1.0;
        zoom.pan = Vec2::ZERO;
        return;
    }
    let point = (anchor - base.center() - zoom.pan) / zoom.scale;
    zoom.pan = anchor - base.center() - point * scale;
    zoom.scale = scale;
}

/// Where the zoom controls sit: a pill at the card's top right, clear
/// of the badges at its top left and the arrows on its sides.
fn zoom_controls_rect(card: Rect) -> Rect {
    let size = vec2(148.0, 36.0);
    Rect::from_min_size(pos2(card.right() - 10.0 - size.x, card.top() + 10.0), size)
}

/// The zoom controls over a picture or video post: out, the scale
/// (which resets), and in, with real icons as everywhere else.
fn zoom_controls(ui: &mut egui::Ui, card: Rect, status: &StatusUpdate, locale: Locale) {
    let rect = zoom_controls_rect(card);
    ui.painter()
        .rect_filled(rect, rect.height() / 2.0, Color32::from_black_alpha(140));
    let mut zoom = status_zoom(ui.ctx(), &status.id);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(6.0, 2.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.spacing_mut().item_spacing.x = 2.0;
    let out = child.add_enabled_ui(zoom.scale > 1.0, |ui| {
        theme::icon_button(
            ui,
            Icon::Minus,
            16.0,
            Color32::WHITE,
            Color32::WHITE,
            gettext(locale, "Zoom out").as_ref(),
        )
    });
    if out.inner.clicked() {
        let scale = (zoom.scale / STATUS_ZOOM_STEP).max(1.0);
        zoom.pan *= scale / zoom.scale;
        zoom.scale = scale;
        if zoom.scale <= 1.0 {
            zoom.pan = Vec2::ZERO;
        }
        set_status_zoom(ui.ctx(), &zoom);
    }
    // The scale itself is the reset button, white on the pill as the
    // icons beside it are.
    let label = format!("{:.0}%", zoom.scale * 100.0);
    let (reset_rect, reset) = child.allocate_exact_size(vec2(56.0, 28.0), Sense::click());
    let reset = reset
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(gettext(locale, "Reset zoom").as_ref());
    reset.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            child.is_enabled(),
            format!("{label}, {}", gettext(locale, "Reset zoom")),
        )
    });
    theme::reveal_focus(&reset);
    let galley = child
        .painter()
        .layout_no_wrap(label, theme::medium(13.0), Color32::WHITE);
    child.painter().galley(
        reset_rect.center() - galley.size() / 2.0,
        galley,
        Color32::WHITE,
    );
    if reset.clicked() {
        set_status_zoom(ui.ctx(), &StatusZoom::fitted(&status.id));
        zoom = StatusZoom::fitted(&status.id);
    }
    let into = child.add_enabled_ui(zoom.scale < STATUS_ZOOM_MAX, |ui| {
        theme::icon_button(
            ui,
            Icon::Plus,
            16.0,
            Color32::WHITE,
            Color32::WHITE,
            gettext(locale, "Zoom in").as_ref(),
        )
    });
    if into.inner.clicked() {
        let scale = (zoom.scale * STATUS_ZOOM_STEP).min(STATUS_ZOOM_MAX);
        zoom.pan *= scale / zoom.scale;
        zoom.scale = scale;
        set_status_zoom(ui.ctx(), &zoom);
    }
}

/// Applies the viewer's zoom to a post's media: the wheel (a plain
/// mouse wheel, as in the image preview; a trackpad's two fingers
/// keep scrolling, its pinch and Ctrl+wheel zoom), a double click
/// between fitted and [`STATUS_ZOOM_DOUBLE`], and dragging to pan
/// while zoomed. Returns where to draw the media, and whether the
/// click that just ended was a pan or a double click, so a video
/// does not also play or pause for it. `excluded` is where the
/// controls sit: presses there are theirs, never a pan or a zoom.
#[allow(clippy::too_many_arguments)]
fn zoom_media(
    ui: &mut egui::Ui,
    status: &StatusUpdate,
    base: Rect,
    viewport: Rect,
    excluded: &[Rect],
    trackpad: bool,
    active: bool,
) -> (Rect, bool) {
    let mut zoom = status_zoom(ui.ctx(), &status.id);
    let mut suppress = false;
    if active {
        let inside = |pos: egui::Pos2| {
            viewport.contains(pos) && !excluded.iter().any(|rect| rect.contains(pos))
        };
        let hover = ui.input(|input| input.pointer.hover_pos());
        if let Some(hover) = hover.filter(|pos| inside(*pos)) {
            let (zoom_speed, line_speed) = ui.ctx().options(|options| {
                let input = &options.input_options;
                (input.scroll_zoom_speed, input.line_scroll_speed)
            });
            let factor = ui.input_mut(|input| {
                let pinch = input.multi_touch().is_some()
                    || input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Zoom(_)));
                let mut factor = input.zoom_delta();
                if !pinch {
                    // Ctrl/Cmd+wheel, reshaped to the preview's step.
                    factor = factor.powf(STATUS_ZOOM_STEP.ln() / (zoom_speed * line_speed));
                }
                if !trackpad
                    && !input.modifiers.shift
                    && !input.modifiers.alt
                    && input.smooth_scroll_delta.y != 0.0
                {
                    factor *= STATUS_ZOOM_STEP.powf(input.smooth_scroll_delta.y / line_speed);
                    input.smooth_scroll_delta.y = 0.0;
                }
                factor
            });
            if factor != 1.0 {
                zoom_status_at(&mut zoom, base, hover, factor);
            }
            if zoom.scale > 1.0 {
                ui.ctx().set_cursor_icon(if zoom.press.is_some() {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                });
            }
        }
        let (pressed, released, down, pos, time) = ui.input(|input| {
            (
                input.pointer.primary_pressed(),
                input.pointer.primary_released(),
                input.pointer.primary_down(),
                input.pointer.interact_pos(),
                input.time,
            )
        });
        if pressed && let Some(pos) = pos.filter(|pos| inside(*pos)) {
            zoom.press = Some(pos);
            zoom.last = Some(pos);
            zoom.moved = false;
        }
        if down
            && zoom.press.is_some()
            && let (Some(pos), Some(last)) = (pos, zoom.last)
        {
            if zoom.scale > 1.0
                && (zoom.moved || zoom.press.is_some_and(|press| pos.distance(press) > 4.0))
            {
                zoom.pan += pos - last;
                zoom.moved = true;
            }
            zoom.last = Some(pos);
        }
        if released && zoom.press.is_some() {
            if zoom.moved {
                suppress = true;
                zoom.last_click = None;
            } else if let Some(pos) = pos.filter(|pos| inside(*pos)) {
                let double = zoom
                    .last_click
                    .is_some_and(|(at, last)| time - at < 0.45 && pos.distance(last) < 24.0);
                if double {
                    let factor = if zoom.scale > 1.0 {
                        1.0 / zoom.scale
                    } else {
                        STATUS_ZOOM_DOUBLE
                    };
                    zoom_status_at(&mut zoom, base, pos, factor);
                    suppress = true;
                    zoom.last_click = None;
                } else {
                    zoom.last_click = Some((time, pos));
                }
            }
            zoom.press = None;
            zoom.last = None;
            zoom.moved = false;
        }
    }
    zoom.pan = clamp_status_pan(base, viewport, zoom.scale, zoom.pan);
    if zoom.scale <= 1.0 {
        zoom.scale = 1.0;
        zoom.pan = Vec2::ZERO;
    }
    set_status_zoom(ui.ctx(), &zoom);
    (
        Rect::from_center_size(base.center() + zoom.pan, base.size() * zoom.scale),
        suppress,
    )
}

/// Steps to the next post, carrying on into the next poster's run (in the
/// list's order) at the end of this one, as on the phone. Opening a poster
/// lands on their first post, which is where carrying on starts.
fn step_next(actions: &mut Vec<Action>, index: usize, count: usize, next: Option<&ChatId>) {
    if index + 1 < count {
        actions.push(Action::NextStatus);
    } else if let Some(next) = next {
        actions.push(Action::OpenStatusSender(next.clone()));
    }
}

/// Steps to the previous post, carrying on into the previous poster's run
/// at the start of this one, landing on their last post: opening them lands
/// on their first, and the steps after it (applied in order) walk to the end.
fn step_previous(actions: &mut Vec<Action>, index: usize, previous: Option<&(ChatId, usize)>) {
    if index > 0 {
        actions.push(Action::PreviousStatus);
    } else if let Some((sender, count)) = previous {
        actions.push(Action::OpenStatusSender(sender.clone()));
        actions.extend(std::iter::repeat_n(
            Action::NextStatus,
            count.saturating_sub(1),
        ));
    }
}

/// Where the viewers sheet sits: along the card's foot, overlaying the post
/// instead of pushing it up, and never covering the whole card, so a strip
/// of the post stays visible (and clickable) above it.
fn viewers_sheet_rect(card: Rect, wanted: f32) -> Rect {
    let height = wanted.min(card.height() * 0.85).max(0.0);
    Rect::from_min_max(pos2(card.left(), card.bottom() - height), card.max)
}

/// The poster's run of statuses, one at a time, with a bar for each.
fn viewer(app: &mut App, ui: &mut egui::Ui, sender: &str) {
    let palette = viewer_palette(&app.palette);
    let locale = app.locale;
    let groups = grouped(&app.statuses);
    let Some(position) = groups
        .iter()
        .position(|group| group.sender == sender && !group.statuses.is_empty())
    else {
        // The poster's statuses expired or were revoked: the page closes the
        // viewer after drawing, as it applies every action.
        app.actions.push(Action::CloseStatusViewer);
        return;
    };
    // The runs either side in the list's order, for carrying on past either
    // end of this one. The previous run's length is kept so stepping back
    // into it can land on its last post.
    let previous = position
        .checked_sub(1)
        .map(|before| (groups[before].sender.clone(), groups[before].statuses.len()));
    let next = groups.get(position + 1).map(|group| group.sender.clone());
    let group = groups
        .into_iter()
        .nth(position)
        .expect("the position was just found");
    // A local clamp keeps the drawing safe; the stored position is
    // normalized where actions are applied.
    let index = app.status_index.min(group.statuses.len() - 1);
    let status = group.statuses[index].clone();
    forget_status_zoom_unless(ui.ctx(), Some(&status.id));
    // What is drawn is seen: the app marks it, when the window shows
    // it. A post still downloading is not seen yet.
    if !status.viewed && status.renderable() {
        app.actions.push(Action::MarkStatusViewed {
            id: status.id.clone(),
            sender: status.sender.clone(),
        });
    }
    let stamp = crate::util::chat_stamp(locale, status.timestamp);
    let title = entry_title(app, &group);
    // A group status names its poster under the group's name.
    let subtitle = if group.group.is_some() {
        let poster = if status.from_me {
            gettext(locale, "You").into_owned()
        } else {
            app.display_name_or(
                &status.sender,
                status.sender_name.as_deref().and_then(poster_hint),
            )
        };
        format!("{poster} · {stamp}")
    } else {
        stamp
    };
    // Personal / group / group-tagged, and anti-delete's mark.
    let subtitle = format!("{subtitle} · {}", kind_label(locale, &status));
    let subtitle = if status.deleted {
        format!("{subtitle} · {}", gettext(locale, "Deleted by sender"))
    } else {
        subtitle
    };
    if header(
        app,
        ui,
        Some((&title, &group.sender)),
        &title,
        Some(&subtitle),
    ) {
        app.actions.push(Action::CloseStatusViewer);
    }
    let panel = open_panel(ui.ctx(), &status.id);
    let mut actions = Vec::new();
    body(&palette, ui, |ui| {
        progress(ui, &palette, group.statuses.len(), index);
        ui.add_space(GAP);
        let panel_height = panel.height(&status);
        // The viewers sheet overlays the card, so only the panels that sit
        // under the post take room from it; the card keeps its full height
        // while the sheet is up, as on the phone.
        let below_height = if panel == ViewerPanel::Viewers {
            0.0
        } else {
            panel_height
        };
        let card_height = (ui.available_height()
            - BOTTOM_BAR
            - below_height
            - GAP * if below_height > 0.0 { 2.0 } else { 1.0 })
        .max(0.0);
        let (card, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), card_height), Sense::hover());
        ui.ctx()
            .data_mut(|data| data.insert_temp(card_rect_id(), card));
        post(
            app,
            ui,
            card,
            &status,
            &palette,
            panel == ViewerPanel::None,
            &mut actions,
        );
        // Previous and Next ride on the card's edges, as on the phone.
        let arrow = |ui: &mut egui::Ui, center: egui::Pos2, icon: Icon, label: &str| {
            let rect = Rect::from_center_size(center, Vec2::splat(ARROW));
            ui.painter()
                .circle_filled(center, ARROW / 2.0, Color32::from_black_alpha(90));
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            theme::icon_button(
                &mut child,
                icon,
                18.0,
                Color32::WHITE,
                Color32::WHITE,
                label,
            )
            .clicked()
        };
        let inset = GAP + ARROW / 2.0;
        // The arrows stay at either end of a run while another poster's run
        // lies that way, so stepping carries on into it.
        if (index > 0 || previous.is_some())
            && arrow(
                ui,
                pos2(card.left() + inset, card.center().y),
                Icon::ChevronLeft,
                gettext(locale, "Previous").as_ref(),
            )
        {
            step_previous(&mut actions, index, previous.as_ref());
        }
        if (index + 1 < group.statuses.len() || next.is_some())
            && arrow(
                ui,
                pos2(card.right() - inset, card.center().y),
                Icon::ChevronRight,
                gettext(locale, "Next").as_ref(),
            )
        {
            step_next(&mut actions, index, group.statuses.len(), next.as_ref());
        }
        // Zoom controls over a picture or video post, drawn after the
        // arrows so they take their own clicks; the viewers sheet
        // below still covers the card's foot when it is up.
        let zoomable_media = match status.content.effective() {
            Content::Image { media, .. } | Content::Video { media, .. } => {
                media.path.as_deref().is_some_and(|path| path.is_file())
            }
            _ => false,
        };
        if zoomable_media {
            zoom_controls(ui, card, &status, locale);
        }
        if panel == ViewerPanel::Viewers {
            // A bottom sheet over the post, as on the phone: the post above
            // it dims, and clicking that dimmed strip (or the sheet's Close,
            // or the viewers button again) puts the sheet away. Drawn after
            // the arrows, so it covers them and takes their clicks.
            let sheet = viewers_sheet_rect(card, panel_height);
            ui.painter().rect_filled(
                card,
                egui::CornerRadius::same(CARD_RADIUS),
                Color32::from_black_alpha(100),
            );
            let scrim = Rect::from_min_max(card.min, pos2(card.right(), sheet.top()));
            if ui
                .interact(
                    scrim,
                    egui::Id::unique(("status-viewers-scrim", &status.id)),
                    Sense::click(),
                )
                .clicked()
            {
                set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
            }
            // The sheet itself swallows clicks, so they never reach the post
            // (a video's play/pause) underneath it.
            ui.interact(
                sheet,
                egui::Id::unique(("status-viewers-sheet", &status.id)),
                Sense::click(),
            );
            viewer_panel(app, ui, sheet, &palette, &status, panel, &mut actions);
        } else if panel_height > 0.0 {
            ui.add_space(GAP);
            let (area, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), panel_height), Sense::hover());
            viewer_panel(app, ui, area, &palette, &status, panel, &mut actions);
        }
        ui.add_space(GAP);
        let (bar, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), BOTTOM_BAR), Sense::hover());
        bottom_bar(app, ui, bar, &palette, &status, &title, panel, &mut actions);
    });
    // Arrow keys step through the run (and on into the neighbouring runs)
    // while no field holds the keyboard.
    if !ui.memory(|memory| memory.focused().is_some()) {
        if ui.input(|input| input.key_pressed(Key::ArrowRight)) {
            step_next(&mut actions, index, group.statuses.len(), next.as_ref());
        }
        if ui.input(|input| input.key_pressed(Key::ArrowLeft)) {
            step_previous(&mut actions, index, previous.as_ref());
        }
    }
    app.actions.extend(actions);
}

/// The bar under the post: for our own post, who saw it and the edit and
/// delete buttons; for somebody else's, the reply box.
fn bottom_bar(
    app: &mut App,
    ui: &mut egui::Ui,
    bar: Rect,
    palette: &Palette,
    status: &StatusUpdate,
    title: &str,
    panel: ViewerPanel,
    actions: &mut Vec<Action>,
) {
    let locale = app.locale;
    ui.painter()
        .rect_filled(bar, egui::CornerRadius::same(CARD_RADIUS), palette.surface);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bar.shrink2(vec2(10.0, 6.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 8.0;
    if status.deleted && !status.from_me {
        // Anti-delete kept it visible; there is nothing to reply to.
        theme::icon(ui, Icon::Ban, 14.0, palette.dim);
        theme::text(
            ui,
            gettext(locale, "Deleted by sender").as_ref(),
            theme::regular(13.0),
            palette.dim,
        );
        return;
    }
    if !status.from_me
        && theme::icon_button(
            ui,
            Icon::Forward,
            18.0,
            palette.secondary,
            palette.text,
            "Repost status",
        )
        .clicked()
    {
        actions.push(Action::RepostStatus(status.id.clone()));
    }
    if theme::icon_button(
        ui,
        Icon::Download,
        18.0,
        palette.secondary,
        palette.text,
        "Download status",
    )
    .clicked()
    {
        actions.push(Action::DownloadStatus(status.id.clone()));
    }
    if let Some(url) = status.caption().and_then(crate::instant_view::find_url) {
        let label = if crate::video_link::embed_url(&url).is_some() {
            "▶ Putar"
        } else {
            "⚡ INSTANT VIEW"
        };
        if ui.button(label).clicked() {
            if crate::video_link::embed_url(&url).is_some() {
                actions.push(Action::OpenUrl(url));
            } else {
                actions.push(Action::InstantView(url));
            }
        }
    }
    if status.from_me {
        // A group status has no broadcast read receipts, so it has no
        // viewers list to offer; an ordinary post lists who saw it.
        if status.group.is_none() {
            let count = status.viewers.len();
            let label = if count == 1 {
                gettext(locale, "1 viewer").into_owned()
            } else {
                gettext(locale, "{count} viewers").replace("{count}", &count.to_string())
            };
            if theme::soft_button(
                ui,
                palette,
                Some(Icon::Eye),
                &label,
                panel == ViewerPanel::Viewers,
            )
            .clicked()
            {
                set_open_panel(
                    ui.ctx(),
                    &status.id,
                    if panel == ViewerPanel::Viewers {
                        ViewerPanel::None
                    } else {
                        ViewerPanel::Viewers
                    },
                );
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if theme::soft_button(
                ui,
                palette,
                Some(Icon::Trash),
                gettext(locale, "Delete").as_ref(),
                panel == ViewerPanel::ConfirmDelete,
            )
            .clicked()
            {
                set_open_panel(
                    ui.ctx(),
                    &status.id,
                    if panel == ViewerPanel::ConfirmDelete {
                        ViewerPanel::None
                    } else {
                        ViewerPanel::ConfirmDelete
                    },
                );
            }
            let editable = status.editable();
            let edit = ui.add_enabled_ui(editable, |ui| {
                theme::soft_button(
                    ui,
                    palette,
                    Some(Icon::Pencil),
                    gettext(locale, "Edit").as_ref(),
                    panel == ViewerPanel::Edit,
                )
            });
            let edit = if editable {
                edit.inner
            } else {
                edit.inner.on_hover_text(
                    gettext(
                        locale,
                        "This status cannot be edited here: its picture or video is not on this device",
                    )
                    .as_ref(),
                )
            };
            if edit.clicked() {
                if panel == ViewerPanel::Edit {
                    set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
                } else {
                    // The editor starts from the post's current words.
                    set_viewer_state::<String>(
                        ui.ctx(),
                        "status-edit-draft",
                        &status.id,
                        Some(status.caption().unwrap_or_default().to_owned()),
                    );
                    set_open_panel(ui.ctx(), &status.id, ViewerPanel::Edit);
                }
            }
        });
        return;
    }
    // Somebody else's post: a heart (WhatsApp's status like), then
    // reply in a direct message quoting it.
    if status.group.is_none() {
        let heart_color = if status.liked {
            egui::Color32::from_rgb(0xE0, 0x24, 0x5E)
        } else {
            palette.secondary
        };
        if theme::icon_button(
            ui,
            Icon::Heart,
            20.0,
            heart_color,
            heart_color,
            gettext(locale, "Like").as_ref(),
        )
        .clicked()
        {
            actions.push(Action::LikeStatus {
                id: status.id.clone(),
                sender: status.sender.clone(),
            });
        }
    }
    let mut draft =
        viewer_state::<String>(ui.ctx(), "status-reply-draft", &status.id).unwrap_or_default();
    let send = ui
        .with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let ready = !draft.trim().is_empty();
            let clicked = ui
                .add_enabled_ui(ready, |ui| {
                    theme::icon_button(
                        ui,
                        Icon::Send,
                        20.0,
                        palette.accent,
                        palette.accent_hover,
                        gettext(locale, "Send reply").as_ref(),
                    )
                })
                .inner
                .clicked();
            let hint = gettext(locale, "Reply to {name}…").replace("{name}", title);
            let field = ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .hint_text(hint.as_str())
                    .text_color(palette.text)
                    .desired_width(ui.available_width()),
            );
            clicked || (field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)))
        })
        .inner;
    if send && !draft.trim().is_empty() {
        actions.push(Action::ReplyToStatus {
            id: status.id.clone(),
            sender: status.sender.clone(),
            text: draft.trim().to_owned(),
        });
        draft.clear();
    }
    set_viewer_state::<String>(ui.ctx(), "status-reply-draft", &status.id, Some(draft));
}

/// The viewer's panel: the viewers as a sheet over the post's foot, the
/// rest under the post, above the bottom bar.
fn viewer_panel(
    app: &mut App,
    ui: &mut egui::Ui,
    area: Rect,
    palette: &Palette,
    status: &StatusUpdate,
    panel: ViewerPanel,
    actions: &mut Vec<Action>,
) {
    let locale = app.locale;
    let sheet = panel == ViewerPanel::Viewers;
    // A sheet's top corners round more than the card's, its foot follows the
    // card's corners, and a grab handle sits along its top, as on the phone.
    let corners = if sheet {
        egui::CornerRadius {
            nw: 16,
            ne: 16,
            sw: CARD_RADIUS,
            se: CARD_RADIUS,
        }
    } else {
        egui::CornerRadius::same(CARD_RADIUS)
    };
    ui.painter().rect_filled(area, corners, palette.surface);
    if sheet {
        let handle =
            Rect::from_center_size(pos2(area.center().x, area.top() + 9.0), vec2(36.0, 4.0));
        ui.painter().rect_filled(handle, 2.0, palette.dim);
    }
    let contents = if sheet {
        Rect::from_min_max(
            pos2(area.left() + 14.0, area.top() + 18.0),
            pos2(area.right() - 14.0, area.bottom() - 10.0),
        )
    } else {
        area.shrink2(vec2(14.0, 10.0))
    };
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(contents)
            .layout(Layout::top_down(Align::Min)),
    );
    let ui = &mut child;
    match panel {
        ViewerPanel::None => {}
        ViewerPanel::Viewers => {
            ui.horizontal(|ui| {
                theme::text(
                    ui,
                    gettext(locale, "Seen by").into_owned(),
                    theme::semibold(14.0),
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
                        set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
                    }
                });
            });
            if status.viewers.is_empty() {
                ui.add_space(6.0);
                theme::text(
                    ui,
                    gettext(locale, "Nobody has seen this status yet").into_owned(),
                    theme::regular(13.5),
                    palette.secondary,
                );
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt(("status-viewers", &status.id))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    for viewer in &status.viewers {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            let name = app.display_name_or(
                                &viewer.id,
                                viewer.name.as_deref().and_then(poster_hint),
                            );
                            let picture = app.avatar(&viewer.id);
                            widgets::avatar(
                                ui,
                                palette,
                                &name,
                                &viewer.id,
                                36.0,
                                picture.as_deref(),
                            );
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                widgets::rich_text(ui, &name, theme::medium(14.0), palette.text);
                                widgets::rich_text(
                                    ui,
                                    &crate::util::chat_stamp(locale, viewer.at),
                                    theme::regular(12.0),
                                    palette.secondary,
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::icon_button(
                                    ui,
                                    Icon::MessageCircle,
                                    18.0,
                                    palette.secondary,
                                    palette.accent,
                                    gettext(locale, "Message").as_ref(),
                                )
                                .clicked()
                                {
                                    app.actions.push(Action::OpenChat(viewer.id.clone()));
                                }
                            });
                        });
                    }
                });
        }
        ViewerPanel::Edit => {
            let mut draft = viewer_state::<String>(ui.ctx(), "status-edit-draft", &status.id)
                .unwrap_or_else(|| status.caption().unwrap_or_default().to_owned());
            let label = if matches!(status.content, Content::Text { .. }) {
                gettext(locale, "Status text")
            } else {
                gettext(locale, "Caption")
            };
            theme::text(ui, label.into_owned(), theme::semibold(14.0), palette.text);
            ui.add_space(6.0);
            ui.add(
                egui::TextEdit::singleline(&mut draft)
                    .text_color(palette.text)
                    .desired_width(ui.available_width()),
            );
            ui.add_space(6.0);
            // Honest about the mechanism: there is no protocol edit, so
            // saving posts a replacement and deletes this post.
            widgets::paragraph(
                ui,
                gettext(
                    locale,
                    "WhatsApp has no status edit, so saving posts a new status with these words and deletes this one. Its 24 hours start again and its viewers start empty.",
                )
                .as_ref(),
                theme::regular(12.0),
                palette.secondary,
                ui.available_width(),
                Align::Min,
            )
            .show(ui, palette.secondary);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let changed = draft.trim() != status.caption().unwrap_or_default().trim()
                    && !(matches!(status.content, Content::Text { .. }) && draft.trim().is_empty());
                let save = ui.add_enabled_ui(changed, |ui| {
                    theme::pill_button(ui, palette, gettext(locale, "Save").as_ref(), true)
                });
                if save.inner.clicked() {
                    actions.push(Action::EditStatusCaption {
                        id: status.id.clone(),
                        caption: draft.trim().to_owned(),
                    });
                    set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
                }
                if theme::pill_button(ui, palette, gettext(locale, "Cancel").as_ref(), false)
                    .clicked()
                {
                    set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
                }
            });
            set_viewer_state::<String>(ui.ctx(), "status-edit-draft", &status.id, Some(draft));
        }
        ViewerPanel::ConfirmDelete => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                theme::text(
                    ui,
                    gettext(locale, "Delete this status for everyone?").into_owned(),
                    theme::medium(14.0),
                    palette.text,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if theme::pill_button(ui, palette, gettext(locale, "Cancel").as_ref(), false)
                        .clicked()
                    {
                        set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
                    }
                    if theme::pill_button(ui, palette, gettext(locale, "Delete").as_ref(), true)
                        .clicked()
                    {
                        actions.push(Action::DeleteStatus {
                            id: status.id.clone(),
                        });
                        set_open_panel(ui.ctx(), &status.id, ViewerPanel::None);
                    }
                });
            });
        }
    }
}

/// The round buttons on a card's edges that step through a run.
const ARROW: f32 = 36.0;

/// One post on its card filling `card`: text on its background, a picture
/// or video with its caption, or what WhatsApp sent that this page does not
/// show.
fn post(
    app: &App,
    ui: &mut egui::Ui,
    card: Rect,
    status: &StatusUpdate,
    palette: &Palette,
    zoom_active: bool,
    actions: &mut Vec<Action>,
) {
    let palette = *palette;
    let locale = app.locale;
    let radius = egui::CornerRadius::same(CARD_RADIUS);
    // Room for the arrows on both sides of whatever the card holds.
    let inner = card.shrink2(vec2(GAP * 2.0 + ARROW, PAD));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Center)),
    );
    let ui = &mut child;
    match status.content.effective() {
        Content::Text { text, .. } => {
            ui.painter().rect_filled(
                card,
                radius,
                background_color(status.background.unwrap_or(BACKGROUNDS[0])),
            );
            // Laid out as a message body is, so Arabic and Hebrew read
            // right to left (#1409), with each row centred on the card.
            let laid = widgets::paragraph(
                ui,
                text,
                theme::semibold(22.0),
                Color32::WHITE,
                inner.width(),
                Align::Center,
            );
            let height = laid.size().y;
            // Long statuses scroll inside the card instead of leaving it.
            egui::ScrollArea::vertical()
                .id_salt(("status-text", &status.id))
                .max_height(inner.height())
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(((inner.height() - height) / 2.0).max(0.0));
                        laid.show(ui, Color32::WHITE);
                    });
                });
        }
        Content::Image { caption, media, .. } => {
            ui.painter().rect_filled(card, radius, palette.surface);
            let caption_height = caption
                .as_ref()
                .map_or(0.0, |caption| caption_height(ui, &palette, inner, caption));
            let path = media.path.as_deref().filter(|path| path.is_file());
            let room = vec2(inner.width(), (inner.height() - caption_height).max(0.0));
            // A picture and its caption sit together in the card's middle;
            // a picture of unknown size fills the room.
            let picture = match (path, media.width, media.height) {
                (Some(_), Some(width), Some(height)) if width > 0 && height > 0 => {
                    let size = vec2(width as f32, height as f32);
                    let scale = (room.x / size.x).min(room.y / size.y);
                    size * scale
                }
                _ => room,
            };
            let top = inner.top() + ((inner.height() - picture.y - caption_height) / 2.0).max(0.0);
            let picture_area =
                Rect::from_center_size(pos2(inner.center().x, top + picture.y / 2.0), picture);
            match path {
                Some(path) => {
                    // The media may grow into the room above its
                    // caption, never over the caption or the arrows.
                    let viewport = Rect::from_center_size(
                        pos2(inner.center().x, picture_area.center().y),
                        vec2(inner.width(), room.y),
                    );
                    let (draw, _) = zoom_media(
                        ui,
                        status,
                        picture_area,
                        viewport,
                        &[zoom_controls_rect(card)],
                        app.scrolling.from_trackpad(),
                        zoom_active,
                    );
                    let clip = ui.clip_rect();
                    ui.set_clip_rect(viewport.intersect(card));
                    ui.put(
                        draw,
                        widgets::file_image(ui, path).fit_to_exact_size(draw.size()),
                    );
                    ui.set_clip_rect(clip);
                }
                None => {
                    let failed = status.media_unavailable();
                    // A picture downloads once its post is on screen,
                    // like a clip: history and group posts may never
                    // have fetched theirs.
                    if !failed {
                        actions.push(Action::FetchStatusMedia {
                            id: status.id.clone(),
                        });
                    }
                    missing(
                        ui,
                        &palette,
                        picture_area,
                        MissingMedia {
                            failed,
                            unavailable: status.deleted,
                            downloading: gettext(locale, "Downloading the picture…"),
                            could_not: if status.deleted {
                                gettext(locale, "Deleted by sender")
                            } else {
                                gettext(locale, "Could not download the picture")
                            },
                            try_again: gettext(locale, "Try again"),
                        },
                        &status.id,
                        actions,
                    )
                }
            }
            if let Some(caption) = caption {
                caption_below(ui, &palette, inner, picture_area, caption, &status.id);
            }
        }
        Content::Video { caption, media, .. } => {
            ui.painter().rect_filled(card, radius, palette.surface);
            let caption_height = caption
                .as_ref()
                .map_or(0.0, |caption| caption_height(ui, &palette, inner, caption));
            let path = media.path.as_deref().filter(|path| path.is_file());
            let room = vec2(inner.width(), (inner.height() - caption_height).max(0.0));
            let playing = path.and_then(|_| app.video.status(&status.id));
            // The decoded frame knows the clip's shape; until then the size
            // WhatsApp sent, and a clip of unknown size fills the room.
            let shape = playing
                .as_ref()
                .and_then(|playing| playing.frame.as_ref())
                .map(|frame| frame.resolution_vec2())
                .or_else(|| match (media.width, media.height) {
                    (Some(width), Some(height)) if width > 0 && height > 0 => {
                        Some(vec2(width as f32, height as f32))
                    }
                    _ => None,
                })
                .filter(|shape| shape.x > 0.0 && shape.y > 0.0);
            let picture = shape.map_or(room, |shape| {
                shape * (room.x / shape.x).min(room.y / shape.y)
            });
            let top = inner.top() + ((inner.height() - picture.y - caption_height) / 2.0).max(0.0);
            let picture_area =
                Rect::from_center_size(pos2(inner.center().x, top + picture.y / 2.0), picture);
            match path {
                Some(path) => {
                    let viewport = Rect::from_center_size(
                        pos2(inner.center().x, picture_area.center().y),
                        vec2(inner.width(), room.y),
                    );
                    let controls = controls_area(picture_area, inner);
                    // The controls bar stays where it was, fitted, so
                    // play, seek, speed and sound keep working zoomed;
                    // presses on it are never a pan.
                    let bar = Rect::from_min_max(
                        pos2(controls.left(), controls.bottom() - 32.0),
                        controls.max,
                    );
                    let (draw, suppress) = zoom_media(
                        ui,
                        status,
                        picture_area,
                        viewport,
                        &[zoom_controls_rect(card), bar],
                        app.scrolling.from_trackpad(),
                        zoom_active,
                    );
                    clip(
                        app,
                        ui,
                        ClipArea {
                            picture: draw,
                            hit: viewport,
                            center: picture_area.center(),
                            controls,
                            suppress_click: suppress,
                        },
                        status,
                        path,
                        playing,
                        &palette,
                        actions,
                    )
                }
                None => {
                    let failed = status.media_unavailable();
                    // A clip downloads once its post is on screen.
                    if !failed {
                        actions.push(Action::FetchStatusMedia {
                            id: status.id.clone(),
                        });
                    }
                    missing(
                        ui,
                        &palette,
                        picture_area,
                        MissingMedia {
                            failed,
                            unavailable: status.deleted,
                            downloading: gettext(locale, "Downloading the video…"),
                            could_not: if status.deleted {
                                gettext(locale, "Deleted by sender")
                            } else {
                                gettext(locale, "Could not download the video")
                            },
                            try_again: gettext(locale, "Try again"),
                        },
                        &status.id,
                        actions,
                    );
                }
            }
            if let Some(caption) = caption {
                caption_below(ui, &palette, inner, picture_area, caption, &status.id);
            }
        }
        other => {
            ui.painter().rect_filled(card, radius, palette.surface);
            ui.add_space(((inner.height() - 20.0) / 2.0).max(0.0));
            theme::text(
                ui,
                other.summary_in(locale).as_str(),
                theme::regular(14.0),
                palette.secondary,
            );
        }
    }
    // Badges over the card's top-left: the kind (group / group-tagged;
    // personal is the unmarked default here and named in the subtitle),
    // and anti-delete's mark on a retracted post kept visible.
    let mut badges: Vec<String> = Vec::new();
    if status.kind() != StatusKind::Personal {
        badges.push(kind_label(locale, status));
    }
    if status.deleted {
        badges.push(gettext(locale, "Deleted by sender").into_owned());
    }
    let mut badge_top = card.top() + 10.0;
    for badge in badges {
        let galley = ui
            .painter()
            .layout_no_wrap(badge, theme::semibold(11.0), Color32::WHITE);
        let rect = Rect::from_min_size(
            pos2(card.left() + 10.0, badge_top),
            galley.size() + vec2(16.0, 8.0),
        );
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(9),
            Color32::from_black_alpha(140),
        );
        ui.painter()
            .galley(rect.min + vec2(8.0, 4.0), galley, Color32::WHITE);
        badge_top = rect.bottom() + 6.0;
    }
}

/// A caption laid out as a message body is, so right-to-left text reads in
/// its order (#1409), each row centred under the picture.
fn caption_text(ui: &egui::Ui, palette: &Palette, inner: Rect, caption: &str) -> widgets::Line {
    widgets::paragraph(
        ui,
        caption,
        theme::regular(14.0),
        palette.text,
        (inner.width() - 14.0).max(0.0),
        Align::Center,
    )
}

/// The most of a card's height a caption may take under its picture or
/// video; a longer caption scrolls in that room instead of pushing the
/// media (and the rest of the caption) off the card.
const CAPTION_MAX_FRACTION: f32 = 0.38;

/// The room a caption takes under a post's picture or video, capped so a
/// long caption never squeezes the media out of the card.
fn caption_height(ui: &egui::Ui, palette: &Palette, inner: Rect, caption: &str) -> f32 {
    let text = caption_text(ui, palette, inner, caption).size().y;
    GAP + text.min(inner.height() * CAPTION_MAX_FRACTION)
}

/// A caption under the picture or video it describes. One too long for
/// the room left on the card scrolls there, so every line stays readable
/// and nothing runs over the card's edge or the controls below it.
fn caption_below(
    ui: &mut egui::Ui,
    palette: &Palette,
    inner: Rect,
    above: Rect,
    caption: &str,
    id: &str,
) {
    let top = above.bottom() + GAP;
    let room = (inner.bottom() - top).max(0.0);
    if room <= 0.0 {
        return;
    }
    let mut below = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(pos2(inner.left(), top), inner.max))
            .layout(Layout::top_down(Align::Center)),
    );
    let laid = caption_text(&below, palette, inner, caption);
    egui::ScrollArea::vertical()
        .id_salt(("status-caption", id))
        .max_height(room)
        .auto_shrink([false, true])
        .show(&mut below, |ui| {
            ui.vertical_centered(|ui| {
                laid.show(ui, palette.text);
            });
        });
}

/// What a post says while its picture or video is not here.
struct MissingMedia<'a> {
    failed: bool,
    /// Deleted before it downloaded: settled for good, no Try again.
    unavailable: bool,
    downloading: std::borrow::Cow<'a, str>,
    could_not: std::borrow::Cow<'a, str>,
    try_again: std::borrow::Cow<'a, str>,
}

/// A picture or video still downloading, or one that could not, with Try
/// again while the post is live. A deleted post says so and offers no
/// retry: its media is gone.
fn missing(
    ui: &mut egui::Ui,
    palette: &Palette,
    area: Rect,
    texts: MissingMedia<'_>,
    id: &str,
    actions: &mut Vec<Action>,
) {
    let message = if texts.failed {
        texts.could_not
    } else {
        texts.downloading
    };
    let mut middle = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(Layout::top_down(Align::Center)),
    );
    let retry = texts.failed && !texts.unavailable;
    let height = if retry { 64.0 } else { 20.0 };
    middle.add_space(((area.height() - height) / 2.0).max(0.0));
    theme::text(
        &mut middle,
        message.as_ref(),
        theme::regular(14.0),
        palette.secondary,
    );
    if retry {
        middle.add_space(8.0);
    }
    if retry
        && theme::icon_button(
            &mut middle,
            Icon::Refresh,
            18.0,
            palette.secondary,
            palette.text,
            texts.try_again.as_ref(),
        )
        .clicked()
    {
        actions.push(Action::RetryStatusMedia { id: id.to_owned() });
    }
}

/// The narrowest bar that holds the video's play button, time, seek track,
/// speed and sound without overlapping.
const CONTROLS_MIN_WIDTH: f32 = 240.0;

/// Where a status clip's controls go: along the clip's foot, but at least
/// [`CONTROLS_MIN_WIDTH`] wide (as far as the card allows), so a tall clip in
/// a short window keeps its seek track and buttons apart.
fn controls_area(picture: Rect, room: Rect) -> Rect {
    let width = picture
        .width()
        .max(CONTROLS_MIN_WIDTH)
        .min(room.width().max(picture.width()));
    let left = (picture.center().x - width / 2.0)
        .max(room.left())
        .min(room.right() - width);
    Rect::from_min_max(
        pos2(left, picture.top()),
        pos2(left + width, picture.bottom()),
    )
}

/// Where a status clip draws: the picture (zoomed, possibly past its
/// viewport), the viewport clicks land in, the fitted centre its play
/// disc sits on, and the bar under its controls.
struct ClipArea {
    picture: Rect,
    hit: Rect,
    center: egui::Pos2,
    controls: Rect,
    /// The click that just ended panned or double-click zoomed, so it
    /// must not also play or pause.
    suppress_click: bool,
}

/// A downloaded video status, played by the chats' video player: it starts
/// on its own when its post is reached, a click on it pauses or plays it,
/// and the chats' controls run along its bottom.
fn clip(
    app: &App,
    ui: &mut egui::Ui,
    ClipArea {
        picture: area,
        hit,
        center,
        controls,
        suppress_click,
    }: ClipArea,
    status: &StatusUpdate,
    path: &std::path::Path,
    playing: Option<crate::video::Status>,
    palette: &Palette,
    actions: &mut Vec<Action>,
) {
    let palette = *palette;
    let play = || Action::PlayVideo {
        message: status.id.clone(),
        path: path.to_owned(),
    };
    // Once per visit: a clip that ended, or that the system player took,
    // waits for a click instead of starting over.
    if app.video_status.as_deref() != Some(status.id.as_str()) {
        actions.push(play());
    }
    // The player pauses a clip it is not told is on screen.
    app.video.saw(&status.id);
    let frame = playing.as_ref().and_then(|playing| playing.frame.clone());
    // Zoomed, the clip grows past its viewport and is clipped to it;
    // the controls below draw unclipped, where they always were.
    let painter = ui.painter().with_clip_rect(hit);
    match &frame {
        Some(frame) => {
            painter.image(
                frame.id(),
                area,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            painter.rect_filled(area, 8.0, palette.shadow);
        }
    }
    let response = ui
        .interact(
            hit,
            ui.scope_id().with(("status-video", &status.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let label = gettext(app.locale, "Play or pause the video");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label.as_ref())
    });
    theme::reveal_focus(&response);
    if response.clicked() && !suppress_click {
        actions.push(play());
    }
    let disc = Rect::from_center_size(center, Vec2::splat(64.0));
    match playing {
        Some(playing) => {
            if frame.is_none() {
                theme::paint_spinner(ui, disc, 28.0, palette.text);
            }
            crate::ui::conversation::video_controls(
                ui,
                &crate::ui::conversation::VideoControls {
                    player: &app.video,
                    locale: app.locale,
                    accent: palette.accent,
                    expanded: false,
                    window: false,
                    fullscreen: false,
                },
                &status.id,
                path,
                controls,
                &playing,
                actions,
            );
        }
        None => {
            ui.painter()
                .circle_filled(disc.center(), 32.0, palette.shadow);
            theme::paint_icon(ui, Icon::Play, disc, 28.0, palette.text);
        }
    }
}

/// One bar per post in the run: filled for what has been shown.
fn progress(ui: &mut egui::Ui, palette: &Palette, count: usize, index: usize) {
    let count = count.max(1);
    let spacing = 4.0;
    let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
    let width = (strip.width() - spacing * (count - 1) as f32) / count as f32;
    for position in 0..count {
        let left = strip.left() + position as f32 * (width + spacing);
        let bar = Rect::from_min_size(pos2(left, strip.top()), vec2(width, strip.height()));
        let fill = if position < index {
            palette.text
        } else if position == index {
            palette.accent
        } else {
            palette.outline
        };
        ui.painter().rect_filled(bar, 1.5, fill);
    }
}

/// Where a new status is written: text on a background, or a picture with a
/// caption, and the button that posts it.
fn composer(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    if header(app, ui, None, gettext(locale, "New status").as_ref(), None) {
        app.actions.push(Action::ComposeStatus);
    }
    let posting = app.status_posting.is_some();
    let mut actions = Vec::new();
    body(&palette, ui, |ui| {
        let card_height = (ui.available_height() - GAP - CONTROLS).max(0.0);
        let (card, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), card_height), Sense::hover());
        ui.ctx()
            .data_mut(|data| data.insert_temp(card_rect_id(), card));
        ui.add_space(GAP);
        let radius = egui::CornerRadius::same(CARD_RADIUS);
        if let Some(path) = app.status_image.clone() {
            ui.painter().rect_filled(card, radius, palette.surface);
            let area = card.shrink(PAD);
            ui.put(area, widgets::file_image(ui, &path).max_size(area.size()));
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), CONTROLS),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    if theme::icon_button(
                        ui,
                        Icon::Trash,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Remove the picture").as_ref(),
                    )
                    .clicked()
                    {
                        app.status_image = None;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = GAP;
                        let post = ui.add_enabled_ui(!posting, |ui| {
                            theme::icon_button(
                                ui,
                                Icon::Send,
                                18.0,
                                palette.accent,
                                palette.accent,
                                gettext(locale, "Post").as_ref(),
                            )
                        });
                        if post.inner.clicked() {
                            let caption = (!app.status_caption.trim().is_empty())
                                .then(|| app.status_caption.trim().to_owned());
                            actions.push(Action::PostStatusImage {
                                path: path.clone(),
                                caption,
                            });
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut app.status_caption)
                                .hint_text(gettext(locale, "Caption").as_ref())
                                .desired_width(ui.available_width()),
                        );
                    });
                },
            );
            return;
        }
        ui.painter()
            .rect_filled(card, radius, background_color(app.status_background));
        let mut field = ui.new_child(egui::UiBuilder::new().max_rect(card.shrink(PAD)));
        field.add(
            egui::TextEdit::multiline(&mut app.status_text)
                .hint_text(
                    RichText::new(gettext(locale, "Type a status").as_ref())
                        .color(Color32::from_white_alpha(160)),
                )
                .text_color(Color32::WHITE)
                .font(theme::semibold(18.0))
                .align(egui::Align2::CENTER_TOP)
                .min_size(card.shrink(PAD).size())
                .desired_width(f32::INFINITY)
                .frame(egui::Frame::NONE),
        );
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), CONTROLS),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for background in BACKGROUNDS {
                    swatch(app, ui, background);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = GAP;
                    let ready = !posting && !app.status_text.trim().is_empty();
                    let post = ui.add_enabled_ui(ready, |ui| {
                        theme::icon_button(
                            ui,
                            Icon::Send,
                            18.0,
                            palette.accent,
                            palette.accent,
                            gettext(locale, "Post").as_ref(),
                        )
                    });
                    if post.inner.clicked() {
                        actions.push(Action::PostStatusText {
                            text: app.status_text.trim().to_owned(),
                            background: app.status_background,
                        });
                    }
                    if theme::icon_button(
                        ui,
                        Icon::Image,
                        18.0,
                        palette.secondary,
                        palette.text,
                        gettext(locale, "Add a picture").as_ref(),
                    )
                    .clicked()
                    {
                        actions.push(Action::PickStatusImage);
                    }
                });
            },
        );
    });
    app.actions.extend(actions);
}

/// One background to pick for a text status.
fn swatch(app: &mut App, ui: &mut egui::Ui, background: u32) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    let selected = app.status_background == background;
    let name = background_name(app.locale, background);
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::RadioButton,
            ui.is_enabled(),
            selected,
            name.as_ref(),
        )
    });
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(name.as_ref());
    ui.painter()
        .circle_filled(rect.center(), 11.0, background_color(background));
    if selected {
        ui.painter()
            .circle_stroke(rect.center(), 14.0, (2.0, app.palette.accent));
    }
    if response.clicked() {
        app.status_background = background;
    }
}

#[cfg(test)]
mod tests {
    /// A tall clip in a short window keeps controls wide enough to use,
    /// centred on it and inside the card; a wide clip keeps its own width.
    #[test]
    fn a_tall_clip_keeps_room_for_its_controls() {
        use super::{CONTROLS_MIN_WIDTH, controls_area};
        use egui::{Rect, pos2, vec2};
        let room = Rect::from_min_size(pos2(10.0, 0.0), vec2(360.0, 240.0));
        // 9:16 at 240 points tall is 135 wide.
        let picture = Rect::from_center_size(room.center(), vec2(135.0, 240.0));
        let controls = controls_area(picture, room);
        assert_eq!(controls.width(), CONTROLS_MIN_WIDTH);
        assert_eq!(controls.center().x, picture.center().x);
        assert_eq!(controls.bottom(), picture.bottom());
        assert!(room.contains_rect(controls));
        // A card narrower than the minimum gives the controls all of it.
        let narrow = Rect::from_min_size(pos2(0.0, 0.0), vec2(180.0, 240.0));
        let picture = Rect::from_center_size(narrow.center(), vec2(60.0, 240.0));
        assert_eq!(controls_area(picture, narrow), narrow);
        // A wide clip's controls are its own width.
        let picture = Rect::from_center_size(room.center(), vec2(320.0, 180.0));
        assert_eq!(controls_area(picture, room), picture);
    }

    use super::*;

    fn status(id: &str, sender: &str, timestamp: i64, viewed: bool) -> StatusUpdate {
        StatusUpdate {
            id: id.into(),
            sender: sender.into(),
            sender_name: None,
            timestamp,
            from_me: sender == "me@s.whatsapp.net",
            content: Content::text(format!("post {id}")),
            background: None,
            viewed,
            download_failed: false,
            group: None,
            viewers: Vec::new(),
            deleted: false,
            tagged_groups: Vec::new(),
            liked: false,
        }
    }

    #[test]
    fn groups_put_ours_first_and_play_oldest_first() {
        let now = crate::util::now();
        let statuses = vec![
            status("a-new", "ada@s.whatsapp.net", now - 100, false),
            status("mine", "me@s.whatsapp.net", now - 300, true),
            status("a-old", "ada@s.whatsapp.net", now - 200, true),
            status("b", "bob@s.whatsapp.net", now - 50, false),
        ];
        let groups = grouped(&statuses);
        assert_eq!(
            groups
                .iter()
                .map(|group| group.sender.as_str())
                .collect::<Vec<_>>(),
            [
                "me@s.whatsapp.net",
                "bob@s.whatsapp.net",
                "ada@s.whatsapp.net"
            ]
        );
        let ada = groups.last().unwrap();
        assert_eq!(
            ada.statuses
                .iter()
                .map(|status| status.id.as_str())
                .collect::<Vec<_>>(),
            ["a-old", "a-new"]
        );
        assert_eq!(ada.unseen(), 1);
        assert_eq!(ada.latest(), now - 100);
    }

    #[test]
    fn group_statuses_file_under_their_group_not_the_poster() {
        let now = crate::util::now();
        let mut group_post = status("g1", "ada@s.whatsapp.net", now - 100, false);
        group_post.group = Some("123@g.us".into());
        let mut own_group_post = status("g2", "me@s.whatsapp.net", now - 50, true);
        own_group_post.group = Some("123@g.us".into());
        let groups = grouped(&[
            group_post,
            own_group_post,
            status("a1", "ada@s.whatsapp.net", now - 10, false),
        ]);
        assert_eq!(groups.len(), 2);
        let group = groups
            .iter()
            .find(|group| group.sender == "123@g.us")
            .expect("the group's entry");
        assert_eq!(group.group.as_deref(), Some("123@g.us"));
        assert_eq!(group.statuses.len(), 2);
        assert!(!group.ours(), "a group entry is not My status");
        assert_eq!(group.unseen(), 1);
    }

    /// Only our own posts offer edit/delete, and a media post only while
    /// its file is here to post again.
    #[test]
    fn only_our_posts_with_their_file_are_editable() {
        let now = crate::util::now();
        let mut mine = status("mine", "me@s.whatsapp.net", now, true);
        assert!(mine.editable());
        assert_eq!(mine.caption(), Some("post mine"));
        mine.content = Content::Image {
            caption: Some("hi".into()),
            media: crate::model::Media {
                mime: "image/jpeg".into(),
                size: 1,
                width: None,
                height: None,
                album: None,
                path: None,
                state: Default::default(),
            },
            motion: None,
        };
        assert!(!mine.editable(), "no file here to repost");
        assert_eq!(mine.caption(), Some("hi"));
        let theirs = status("theirs", "ada@s.whatsapp.net", now, false);
        assert!(!theirs.editable());
    }

    /// The viewer stage is dark under either theme, keeping the accent.
    #[test]
    fn the_viewer_stage_is_dark_and_keeps_the_accent() {
        for palette in [Palette::dark(), Palette::light()] {
            let stage = viewer_palette(&palette);
            assert_eq!(stage.accent, palette.accent);
            assert_eq!(stage.text, Color32::WHITE);
            let [red, green, blue, _] = stage.panel.to_srgba_unmultiplied();
            assert!(red < 90 && green < 90 && blue < 90, "dark stage");
        }
    }

    /// Stepping past either end of a run carries on into the neighbouring
    /// poster's run: forward onto their first post, back onto their last.
    #[test]
    fn stepping_past_a_run_carries_on_into_the_next_poster() {
        let next: ChatId = "bob@s.whatsapp.net".into();
        let previous: (ChatId, usize) = ("ada@s.whatsapp.net".into(), 3);

        let mut actions = Vec::new();
        step_next(&mut actions, 0, 2, Some(&next));
        assert_eq!(actions, [Action::NextStatus], "inside the run");

        let mut actions = Vec::new();
        step_next(&mut actions, 1, 2, Some(&next));
        assert_eq!(
            actions,
            [Action::OpenStatusSender(next.clone())],
            "the end of a run opens the next poster at their first post"
        );

        let mut actions = Vec::new();
        step_next(&mut actions, 1, 2, None);
        assert!(actions.is_empty(), "the last run ends the stepping");

        let mut actions = Vec::new();
        step_previous(&mut actions, 1, Some(&previous));
        assert_eq!(actions, [Action::PreviousStatus], "inside the run");

        let mut actions = Vec::new();
        step_previous(&mut actions, 0, Some(&previous));
        assert_eq!(
            actions,
            [
                Action::OpenStatusSender(previous.0.clone()),
                Action::NextStatus,
                Action::NextStatus,
            ],
            "the start of a run opens the previous poster at their last post"
        );

        let mut actions = Vec::new();
        step_previous(&mut actions, 0, None);
        assert!(actions.is_empty(), "the first run starts the stepping");
    }

    /// The viewers sheet overlays the card's foot without covering it all,
    /// however many viewers it wants room for.
    #[test]
    fn the_viewers_sheet_overlays_the_cards_foot() {
        let card = Rect::from_min_size(pos2(20.0, 40.0), vec2(400.0, 600.0));
        let sheet = viewers_sheet_rect(card, 248.0);
        assert_eq!(sheet.bottom(), card.bottom());
        assert_eq!(sheet.left(), card.left());
        assert_eq!(sheet.right(), card.right());
        assert_eq!(sheet.height(), 248.0);
        let capped = viewers_sheet_rect(card, 10_000.0);
        assert!(capped.height() < card.height(), "a strip of post stays");
        assert_eq!(capped.bottom(), card.bottom());
    }

    /// The name a post carried is only a hint: its push-name tilde and
    /// a bare number are stripped, so the saved contact name (resolved
    /// by the chat list's rule) is what the entry shows.
    #[test]
    fn a_carried_status_name_is_only_a_hint() {
        assert_eq!(poster_hint("By"), Some("By"));
        assert_eq!(poster_hint("~By"), Some("By"));
        assert_eq!(poster_hint("  ZidanNone  "), Some("ZidanNone"));
        assert_eq!(poster_hint("+62 812-3456-7890"), None);
        assert_eq!(poster_hint(""), None);
        assert_eq!(poster_hint("~"), None);
    }

    /// Zooming keeps the point under the pointer, clamps at both
    /// ends, and zooming back out to fitted drops the pan.
    #[test]
    fn status_zoom_anchors_and_clamps() {
        let base = Rect::from_min_size(pos2(100.0, 100.0), vec2(200.0, 400.0));
        let mut zoom = StatusZoom::fitted("a");
        zoom_status_at(&mut zoom, base, pos2(150.0, 200.0), 2.0);
        assert_eq!(zoom.scale, 2.0);
        // The media point under (150, 200) was 50 left and 100 above
        // the centre; at 2x it sits 100 left and 200 above the
        // zoomed centre, so the centre moves to (250, 400).
        assert_eq!(base.center() + zoom.pan, pos2(250.0, 400.0));
        zoom_status_at(&mut zoom, base, base.center(), 100.0);
        assert_eq!(zoom.scale, STATUS_ZOOM_MAX);
        zoom_status_at(&mut zoom, base, base.center(), 0.01);
        assert_eq!(zoom.scale, 1.0);
        assert_eq!(zoom.pan, Vec2::ZERO, "fitted does not pan");
    }

    /// A zoomed post larger than its viewport always covers it, and
    /// panning stops at its edges.
    #[test]
    fn status_pan_stops_at_the_viewport_edges() {
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 600.0));
        let base = Rect::from_center_size(viewport.center(), vec2(200.0, 300.0));
        // At 2x the post is exactly the viewport: no pan room.
        assert_eq!(
            clamp_status_pan(base, viewport, 2.0, vec2(50.0, -50.0)),
            Vec2::ZERO
        );
        // At 4x (800x1200) it may pan 200 across and 300 up or down.
        assert_eq!(
            clamp_status_pan(base, viewport, 4.0, vec2(999.0, -999.0)),
            vec2(200.0, -300.0)
        );
        assert_eq!(
            clamp_status_pan(base, viewport, 1.0, vec2(10.0, 10.0)),
            Vec2::ZERO,
            "a fitted post does not pan"
        );
    }

    /// The zoom belongs to the post on screen: another post starts
    /// fitted, and Escape's reset reports whether it took the key.
    #[test]
    fn status_zoom_resets_with_the_post_and_for_escape() {
        let ctx = egui::Context::default();
        let mut zoom = StatusZoom::fitted("a");
        zoom.scale = 2.0;
        set_status_zoom(&ctx, &zoom);
        assert_eq!(status_zoom(&ctx, "a").scale, 2.0);
        assert_eq!(status_zoom(&ctx, "b").scale, 1.0, "a new post is fitted");
        assert!(reset_status_zoom(&ctx), "Escape resets a zoom");
        assert!(!reset_status_zoom(&ctx), "then Escape is the viewer's");
        assert_eq!(status_zoom(&ctx, "a").scale, 1.0);
    }

    #[test]
    fn preview_picture_fits_the_card_without_stretching() {
        use super::fitted_media_size;
        // Tall 3:4 picture in the preview card's media area fits by
        // height and keeps its aspect, leaving equal room both sides
        // once centred.
        let fitted = fitted_media_size(vec2(312.0, 370.0), Some((1080, 1440)));
        assert_eq!(fitted, vec2(277.5, 370.0));
        // Wide picture fits by width.
        assert_eq!(
            fitted_media_size(vec2(312.0, 370.0), Some((1600, 900))),
            vec2(312.0, 175.5)
        );
        // Unknown size fills the room.
        assert_eq!(
            fitted_media_size(vec2(312.0, 370.0), None),
            vec2(312.0, 370.0)
        );
    }

    #[test]
    fn groups_drop_posts_past_their_24_hours() {
        let now = crate::util::now();
        let statuses = vec![
            status("fresh", "ada@s.whatsapp.net", now - 60, false),
            status(
                "expired",
                "bob@s.whatsapp.net",
                now - STATUS_LIFE_SECS - 1,
                false,
            ),
        ];
        let groups = grouped(&statuses);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].statuses[0].id, "fresh");
    }
}
