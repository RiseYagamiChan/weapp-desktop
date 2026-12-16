//! The navigation rail on the left of the chat list, as WhatsApp's desktop
//! clients have it: Chats, Calls, Updates and Communities at the top;
//! Starred, Archived and Locked chats (while there are any), Settings and our
//! own avatar (the account switcher) at the bottom. While the chat list is
//! hidden, the chats'
//! avatars fill the rail between the two, so every chat is still one click
//! away. Beside the list they would only repeat it.

use egui::{Frame, Margin, Rect, Sense, Vec2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Page};
use crate::theme::{self, Icon, Palette};

use super::focus::{Stop, TabStop};
use super::widgets;

/// Width of the rail, on every platform.
pub const WIDTH: f32 = 52.0;
/// Height of the cell that holds the button bringing the chat list back.
const CELL: f32 = 48.0;
/// The lit circle behind a destination's icon, as in Wynne's example:
/// a solid filled icon on a round plate while lit, a plain outline
/// otherwise.
const PLATE: f32 = 40.0;
/// A destination's icon.
const ICON: f32 = 22.0;
/// Our avatar at the foot of the rail.
const AVATAR: f32 = 32.0;
/// Room around every plate: above the first, between each and the next, below
/// the avatar, and beside each (the rail is a plate and twice this wide), so a
/// plate sits as far from the window's top and bottom as from its side.
const GAP: f32 = 8.0;
/// The least room between a destination's count and the rail's right edge.
const BADGE_MARGIN: f32 = 2.0;
/// The least height the chats' avatars take. If the rail cannot fit this
/// and both groups, the whole rail scrolls below the window buttons.
const MIN_AVATARS: f32 = 64.0;
/// Width of the line between the destinations and the chats' avatars.
const DIVIDER: f32 = 24.0;
/// The left margin of the chat list's and the conversation's headers.
const HEADER_MARGIN: f32 = 14.0;

/// Where the rail was laid out, for layout tests.
pub(crate) fn rect_id() -> egui::Id {
    egui::Id::unique("nav-rail")
}

/// Stable id of a destination's button, for tests and the demo.
pub fn destination_id(destination: Destination) -> egui::Id {
    egui::Id::unique(("nav-rail-destination", destination as u8))
}

/// How far the macOS traffic lights reach past the rail: what a header
/// beside the rail leaves free at its left. Zero elsewhere and in full
/// screen. The caption buttons ZapFast draws on the left (GNOME) are not
/// counted here: headers measure their room from `ui::caption_room`.
pub fn lights_overhang(ctx: &egui::Context) -> f32 {
    lights_past(ctx, WIDTH)
}

/// How far the macOS traffic lights reach into a header that starts `left`
/// points from the window's edge, past the header's own margin. Their
/// footprint already ends AppKit's gap after the zoom button, so the margin
/// is not added to it.
pub(crate) fn lights_past(ctx: &egui::Context, left: f32) -> f32 {
    if !theme::macos_chrome(ctx) {
        return 0.0;
    }
    (theme::traffic_light_inset(ctx) - left - HEADER_MARGIN).max(0.0)
}

/// Where a destination's count was drawn, for layout tests.
pub(crate) fn badge_rect_id(destination: Destination) -> egui::Id {
    egui::Id::unique(("nav-rail-badge", destination as u8))
}

/// The height of the window buttons' row over the rail's top. The first
/// plate starts [`GAP`] under it, as far as every plate sits from the rail's
/// side. Beside the list the row is the title bar the buttons share with the
/// headers. With the list hidden, macOS's lights have a strip of their own
/// above the rail instead ([`super::macos_title_strip`]), and the caption
/// buttons ZapFast draws on the left (GNOME's) their own row. Zero when no
/// buttons sit over the rail.
pub(crate) fn buttons_row(ctx: &egui::Context, hidden: bool, strip: bool) -> f32 {
    if strip || theme::traffic_light_inset(ctx) <= 0.0 {
        0.0
    } else if !hidden || theme::macos_chrome(ctx) {
        theme::TOP_BAR_HEIGHT
    } else {
        theme::caption_footprint(ctx).height
    }
}

/// A place the rail leads to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    Chats,
    /// Channels (Saluran), as on We-App web.
    Channels,
    Calls,
    Updates,
    Communities,
    /// The unread chats of every account, with a second account linked.
    AllUnread,
    Starred,
    Archived,
    Locked,
    Settings,
}

impl Destination {
    /// Whether the window shows this destination now: its icon is lit.
    pub fn lit(self, app: &App) -> bool {
        let every = app.page == Page::Chats && app.show_all_unread;
        let chats = app.page == Page::Chats && !app.show_starred && !every;
        match self {
            Self::Chats => {
                chats
                    && !app.show_archived
                    && !app.locked_folder_open()
                    && app.chat_filter != crate::model::ChatFilter::Channels
            }
            Self::Channels => {
                app.page == Page::Chats && app.chat_filter == crate::model::ChatFilter::Channels
            }
            Self::Calls => app.page == Page::Calls,
            Self::Updates => app.page == Page::Updates,
            Self::Communities => app.page == Page::Communities,
            Self::AllUnread => every,
            Self::Starred => app.page == Page::Chats && app.show_starred && !every,
            Self::Archived => chats && app.show_archived,
            Self::Locked => chats && app.locked_folder_open(),
            Self::Settings => matches!(app.page, Page::Settings | Page::Wallpaper),
        }
    }

    /// Whether the rail offers this destination: Archived while chats are
    /// archived and Locked while chats are locked, as their chips used to.
    pub fn offered(self, app: &App) -> bool {
        match self {
            Self::AllUnread => app.offers_all_unread(),
            Self::Archived => app.archived_count() > 0 || app.show_archived,
            Self::Locked => app.locked_count() > 0 || app.locked_folder_open(),
            _ => true,
        }
    }

    /// The actions that bring the window here. None of the destinations is
    /// a toggle but Settings, whose button closes it again as Escape does.
    pub fn actions(self, app: &App) -> Vec<Action> {
        let mut actions = Vec::new();
        // Every other destination but Settings leaves every account's
        // unread chats, which are not a toggle either.
        if app.show_all_unread && !matches!(self, Self::AllUnread | Self::Settings) {
            actions.push(Action::ShowAllUnread(false));
        }
        let to_chats = |actions: &mut Vec<Action>| {
            if app.page != Page::Chats {
                actions.push(Action::Open(Page::Chats));
            }
            if app.show_starred {
                actions.push(Action::ToggleStarred);
            }
        };
        match self {
            Self::Channels => {
                to_chats(&mut actions);
                if app.show_archived {
                    actions.push(Action::ShowArchived(false));
                }
                actions.push(Action::SetChatFilter(crate::model::ChatFilter::Channels));
            }
            Self::Chats => {
                to_chats(&mut actions);
                if app.chat_filter == crate::model::ChatFilter::Channels {
                    actions.push(Action::SetChatFilter(crate::model::ChatFilter::All));
                }
                if app.show_archived {
                    actions.push(Action::ShowArchived(false));
                }
                if app.locked_folder {
                    actions.push(Action::CloseLockedFolder);
                }
            }
            Self::Calls => {
                if app.page != Page::Calls {
                    actions.push(Action::Open(Page::Calls));
                }
            }
            Self::Updates => {
                if app.page != Page::Updates {
                    actions.push(Action::Open(Page::Updates));
                }
            }
            Self::Communities => {
                if app.page != Page::Communities {
                    actions.push(Action::Open(Page::Communities));
                }
            }
            Self::AllUnread => {
                if !self.lit(app) {
                    actions.push(Action::ShowAllUnread(true));
                }
            }
            Self::Starred => {
                if app.page != Page::Chats {
                    actions.push(Action::Open(Page::Chats));
                }
                if !app.show_starred {
                    actions.push(Action::ToggleStarred);
                }
            }
            Self::Archived => {
                if !self.lit(app) {
                    to_chats(&mut actions);
                    // The archive opens in the list column, as it did.
                    if !app.sidebar_visible {
                        actions.push(Action::ToggleSidebar);
                    }
                    actions.push(Action::ShowArchived(true));
                }
            }
            Self::Locked => {
                if !self.lit(app) {
                    to_chats(&mut actions);
                    actions.push(Action::OpenLockedFolder);
                }
            }
            Self::Settings => actions.push(Action::ToggleSettings),
        }
        actions
    }
}

/// The rail as a fixed panel on the left, with the chats' avatars between
/// its two groups. `hidden` says the chat list is hidden: the rail then
/// offers to show it again and stands beside the conversation.
pub fn show(app: &mut App, ui: &mut egui::Ui, hidden: bool) {
    let palette = app.palette;
    let strip = super::macos_title_strip(app, ui.ctx());
    // Beside the list, the window's buttons over the rail (the traffic
    // lights, or the caption buttons ZapFast draws on the left) sit in one
    // title bar with the headers, so the rail's top takes the list's colour.
    let title_bar = !hidden && buttons_row(ui.ctx(), hidden, strip) > 0.0;
    // Its own panel id: sharing the list's would hand that resizable panel
    // this narrow width, and it would save it as the list's width.
    let web = app.settings.ui_design == crate::settings::UiDesign::Web;
    let panel = egui::Panel::left("chat-rail")
        .resizable(false)
        .exact_size(if web { WIDTH + 16.0 } else { WIDTH })
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(if title_bar && !web {
                    egui::Color32::TRANSPARENT
                } else {
                    palette.rail()
                })
                .corner_radius(if web { 20 } else { 0 })
                .stroke(if web {
                    egui::Stroke::new(1.0, palette.outline)
                } else {
                    egui::Stroke::NONE
                })
                .outer_margin(if web { Margin::same(8) } else { Margin::ZERO })
                .inner_margin(Margin::ZERO),
        );
    let response = panel.show(ui, |ui| {
        if title_bar {
            // Side by side, never one over the other: a translucent palette
            // would show both.
            let rect = ui.max_rect();
            let (bar, rest) = rect.split_top_bottom_at_y(rect.top() + theme::TOP_BAR_HEIGHT);
            ui.painter().rect_filled(bar, 0.0, palette.sidebar());
            ui.painter().rect_filled(rest, 0.0, palette.rail());
        }
        // The avatars keep the spacing they always had; the rest is tight.
        let row_gap = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        let width = ui.available_width();
        let above = buttons_row(ui.ctx(), hidden, strip);
        if above > 0.0 || strip {
            // The window's buttons take the rail's top, or the strip above
            // it: the first plate starts as far under them as it sits from
            // the rail's side, and the room above it drags the window.
            let (top, _) = ui.allocate_exact_size(vec2(width, above + GAP), Sense::hover());
            super::titlebar_drag(ui, top);
        } else {
            ui.add_space(GAP);
        }
        let bottom: Vec<Destination> = [
            Destination::AllUnread,
            Destination::Starred,
            Destination::Archived,
            Destination::Locked,
            Destination::Settings,
        ]
        .into_iter()
        .filter(|destination| destination.offered(app))
        .collect();
        let foot = bottom.len() as f32 * (PLATE + GAP) + GAP + AVATAR + GAP + 1.0 + GAP;
        // Saluran sits at the very bottom of the top group, after
        // Komunitas, as Wynne asked.
        let top = [
            Destination::Chats,
            Destination::Calls,
            Destination::Updates,
            Destination::Communities,
            Destination::Channels,
        ];
        let minimum = top.len() as f32 * PLATE
            + (top.len() - 1) as f32 * GAP
            + foot
            + if hidden {
                CELL + GAP + MIN_AVATARS
            } else {
                0.0
            };
        // Only a window too short for the rail scrolls it. One that fits
        // holds it still, so a touchpad over it cannot nudge the top plate
        // under the edge.
        let fits = ui.available_height() >= minimum;
        let height = ui.available_height().max(minimum);
        let mut area = egui::ScrollArea::vertical()
            .id_salt("navigation-rail")
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .vscroll(!fits);
        if fits {
            area = area.vertical_scroll_offset(0.0);
        }
        area.show(ui, |ui| {
            // Keep the usual spacing in a tall window. In a short one
            // the content keeps its minimum height and scrolls instead
            // of leaving the bottom buttons beyond the window.
            ui.set_height(height);
            for (index, destination) in top.into_iter().enumerate() {
                if index > 0 {
                    ui.add_space(GAP);
                }
                destination_button(app, ui, &palette, destination, PLATE);
            }
            if hidden {
                // A cell of its own under the top buttons: nothing above it moves
                // when the list comes and goes.
                show_list_button(app, ui, &palette);
                ui.add_space(GAP / 2.0);
                let line = Rect::from_center_size(
                    ui.cursor().min + vec2(width / 2.0, 0.0),
                    vec2(DIVIDER, 1.0),
                );
                ui.painter().rect_filled(line, 0.0, palette.outline);
                ui.add_space(GAP / 2.0);
                let middle = (ui.available_height() - foot).max(MIN_AVATARS);
                ui.allocate_ui_with_layout(
                    vec2(width, middle),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.y = row_gap;
                        super::chats::compact_list(app, ui);
                    },
                );
            }
            let rest = (ui.available_height() - foot).max(0.0);
            ui.add_space(rest);
            // A short divider over the bottom group, as in the example.
            ui.add_space(GAP / 2.0);
            let line = Rect::from_center_size(
                ui.cursor().min + vec2(width / 2.0, 0.0),
                vec2(DIVIDER, 1.0),
            );
            ui.painter().rect_filled(line, 0.0, palette.outline);
            ui.add_space(GAP / 2.0);
            for destination in bottom {
                ui.add_space(GAP);
                destination_button(app, ui, &palette, destination, PLATE);
            }
            ui.add_space(GAP);
            ui.vertical_centered(|ui| {
                let avatar =
                    super::accounts::avatar_button(app, ui, AVATAR).tab_stop(Stop::Profile);
                // The profile mark follows the copied app too: a brand
                // ring in its plate shape (Instagram's story ring,
                // Discord's squircle, LINE's extra-round corner, a
                // circle for WhatsApp and Telegram). Plain themes keep
                // the bare avatar.
                let style = theme::AppIconStyle::from_choice(app.settings.theme);
                if style.special() {
                    let ring = avatar.rect.expand(2.5);
                    ui.painter().rect_stroke(
                        ring,
                        style.plate_radius(ring.width()),
                        egui::Stroke::new(2.0, style.gradient(&palette).0),
                        egui::StrokeKind::Outside,
                    );
                }
            });
        });
    });
    let rect = response.response.rect;
    ui.ctx().data_mut(|data| data.insert_temp(rect_id(), rect));
    // No line between the rail and the list, whose shades tell them apart;
    // beside the conversation the rail ends as the list does.
    if hidden {
        widgets::paint_edge_beside(ui, &palette, rect);
    }
}

/// The button that brings the hidden chat list back. Its glyph follows
/// the copied app like every other rail mark: LINE's menu lines,
/// Telegram's back arrow, Discord's server grid, Instagram's house.
fn show_list_button(app: &mut App, ui: &mut egui::Ui, palette: &Palette) {
    let style = theme::AppIconStyle::from_choice(app.settings.theme);
    let icon = match style {
        theme::AppIconStyle::Plain | theme::AppIconStyle::WhatsApp => Icon::PanelLeft,
        theme::AppIconStyle::Line => Icon::NavMenuLines,
        theme::AppIconStyle::Telegram => Icon::ArrowLeft,
        theme::AppIconStyle::Discord => Icon::NavGrid,
        theme::AppIconStyle::Instagram => Icon::NavHouse,
    };
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CELL),
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            if theme::icon_button(
                ui,
                icon,
                18.0,
                style.unlit_tint(palette),
                style.hover_tint(palette),
                &super::keys::label(&crate::i18n::gettext(
                    app.locale,
                    "Show the chat list (Ctrl+B)",
                )),
            )
            .tab_stop(Stop::Sidebar)
            .clicked()
            {
                app.actions.push(Action::ToggleSidebar);
            }
        },
    );
}

/// `rect` moved the least distance that puts its top-left corner on
/// the physical pixel grid at `pixels_per_point`, size unchanged.
fn snap_to_pixels(rect: Rect, pixels_per_point: f32) -> Rect {
    if pixels_per_point <= 0.0 {
        return rect;
    }
    let min = egui::pos2(
        (rect.left() * pixels_per_point).round() / pixels_per_point,
        (rect.top() * pixels_per_point).round() / pixels_per_point,
    );
    Rect::from_min_size(min, rect.size())
}

/// A destination's glyph (outline at rest, filled while lit) in the
/// copied app's own navigation vocabulary, so the whole rail changes
/// with a special theme and not only Pesan/Chats or the plate colour:
///
/// - WhatsApp: chat bubble, phone, status ring, people, megaphone.
/// - LINE: square chat bubble, phone in a circle, VOOM's play square,
///   Home's house, TODAY's newspaper; its green plate does the rest.
/// - Telegram: paper plane, phone with waves, dashed story ring,
///   people pair, broadcast waves, mentions "@", saved-messages
///   bookmark in a circle.
/// - Discord: message bubble, headset, notification bell, discover
///   compass, channel hash, inbox tray, pin, archive box, shield,
///   "you" circle-user, on its blurple squircle plate.
/// - Instagram: DM paper plane, video camera, story ring, explore
///   grid, reels play square, activity heart, saved bookmark, archive
///   clock, lock in a ring, hamburger menu, on the gradient plate.
///
/// Destinations a copied app has no mark for (unread everywhere,
/// starred, archived, locked) take that app's nearest utility glyph;
/// the tooltip still names the destination. Plain themes keep the
/// quiet WhatsApp-shaped set they always had.
fn nav_glyph(style: theme::AppIconStyle, destination: Destination) -> (Icon, Icon) {
    use theme::AppIconStyle as Style;
    match destination {
        Destination::Chats => match style {
            Style::Plain | Style::WhatsApp => (Icon::NavChat, Icon::NavChatFill),
            Style::Line => (Icon::NavMessageSquare, Icon::NavMessageSquareFill),
            Style::Telegram => (Icon::Send, Icon::NavPlaneFill),
            Style::Discord => (Icon::MessageCircle, Icon::NavMessageCircleFill),
            Style::Instagram => (Icon::NavDmPlane, Icon::NavDmPlaneFill),
        },
        Destination::Calls => match style {
            Style::Plain | Style::WhatsApp => (Icon::Phone, Icon::NavPhoneFill),
            Style::Line => (Icon::NavPhoneCircle, Icon::NavPhoneCircleFill),
            Style::Telegram => (Icon::NavPhoneWaves, Icon::NavPhoneWavesFill),
            Style::Discord => (Icon::NavHeadset, Icon::NavHeadsetFill),
            Style::Instagram => (Icon::Video, Icon::NavVideoFill),
        },
        Destination::Updates => match style {
            Style::Plain | Style::WhatsApp => (Icon::NavStatus, Icon::NavStatusFill),
            Style::Line => (Icon::NavSquarePlay, Icon::NavSquarePlayFill),
            Style::Telegram => (Icon::CircleDashed, Icon::NavCircleDashedFill),
            Style::Discord => (Icon::Bell, Icon::NavBellFill),
            Style::Instagram => (Icon::NavRingDot, Icon::NavRingDotFill),
        },
        Destination::Communities => match style {
            Style::Plain | Style::WhatsApp => (Icon::Users, Icon::NavUsersFill),
            Style::Line => (Icon::NavHouse, Icon::NavHouseFill),
            Style::Telegram => (Icon::NavUsersPair, Icon::NavUsersPairFill),
            Style::Discord => (Icon::NavCompass, Icon::NavCompassFill),
            Style::Instagram => (Icon::NavGrid, Icon::NavGridFill),
        },
        Destination::Channels => match style {
            Style::Plain | Style::WhatsApp => (Icon::Megaphone, Icon::NavMegaphoneFill),
            Style::Line => (Icon::NavNewspaper, Icon::NavNewspaperFill),
            Style::Telegram => (Icon::NavRadio, Icon::NavRadioFill),
            Style::Discord => (Icon::NavHash, Icon::NavHashFill),
            Style::Instagram => (Icon::NavSquarePlay, Icon::NavSquarePlayFill),
        },
        Destination::AllUnread => match style {
            Style::Plain => (Icon::Inbox, Icon::Inbox),
            Style::WhatsApp => (Icon::Inbox, Icon::NavInboxFill),
            Style::Line => (Icon::Bell, Icon::NavBellFill),
            Style::Telegram => (Icon::NavAtSign, Icon::NavAtSignFill),
            Style::Discord => (Icon::NavTray, Icon::NavTrayFill),
            Style::Instagram => (Icon::Heart, Icon::NavHeartFill),
        },
        Destination::Starred => match style {
            Style::Plain | Style::WhatsApp => (Icon::Star, Icon::StarFill),
            Style::Line => (Icon::Heart, Icon::NavHeartFill),
            Style::Telegram => (Icon::NavSavedCircle, Icon::NavSavedCircleFill),
            Style::Discord => (Icon::Pin, Icon::NavPinFill),
            Style::Instagram => (Icon::NavBookmark, Icon::NavBookmarkFill),
        },
        Destination::Archived => match style {
            Style::Plain => (Icon::Archive, Icon::Archive),
            Style::WhatsApp => (Icon::Archive, Icon::NavArchiveFill),
            Style::Line => (Icon::NavFolder, Icon::NavFolderFill),
            Style::Telegram => (Icon::NavArchiveCircle, Icon::NavArchiveCircleFill),
            Style::Discord => (Icon::NavBox, Icon::NavBoxFill),
            Style::Instagram => (Icon::Clock, Icon::NavClockFill),
        },
        Destination::Locked => match style {
            Style::Plain => (Icon::Lock, Icon::Lock),
            Style::WhatsApp => (Icon::Lock, Icon::NavLockFill),
            Style::Line => (Icon::NavKey, Icon::NavKeyFill),
            Style::Telegram => (Icon::EyeOff, Icon::NavEyeOffFill),
            Style::Discord => (Icon::Shield, Icon::NavShieldFill),
            Style::Instagram => (Icon::NavLockRound, Icon::NavLockRoundFill),
        },
        Destination::Settings => match style {
            Style::Plain => (Icon::Settings, Icon::Settings),
            Style::WhatsApp => (Icon::Settings, Icon::NavSettingsFill),
            Style::Line => (Icon::NavSliders, Icon::NavSlidersFill),
            Style::Telegram => (Icon::User, Icon::NavUserFill),
            Style::Discord => (Icon::NavCircleUser, Icon::NavCircleUserFill),
            Style::Instagram => (Icon::NavMenuLines, Icon::NavMenuLinesFill),
        },
    }
}

/// One destination: its icon on a rounded plate, lit as the selected chat
/// row is while the window shows it, with its name and shortcut in the
/// tooltip, in a cell `height` points tall.
fn destination_button(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &Palette,
    destination: Destination,
    height: f32,
) {
    let lit = destination.lit(app);
    // The special themes dress the rail as their app does: plate shape,
    // brand gradient and tints from the style, and every destination's
    // glyph swapped for that app's own mark (`nav_glyph`).
    let style = theme::AppIconStyle::from_choice(app.settings.theme);
    let mut badge = 0;
    let (stop, label) = match destination {
        Destination::Chats => {
            badge = app.unread_chats(crate::model::ChatFilter::All) as u32;
            (
                Stop::Chats,
                format!(
                    "{} ({})",
                    gettext(app.locale, "Chats"),
                    super::keys::label("Ctrl+Shift+1")
                ),
            )
        }
        Destination::Channels => {
            badge = app.unread_chats(crate::model::ChatFilter::Channels) as u32;
            (Stop::Chats, gettext(app.locale, "Channels").into_owned())
        }
        Destination::Calls => (
            Stop::Calls,
            format!(
                "{} ({})",
                gettext(app.locale, "Calls"),
                super::keys::label("Ctrl+Shift+2")
            ),
        ),
        Destination::Updates => (
            Stop::Updates,
            format!(
                "{} ({})",
                gettext(app.locale, "Updates"),
                super::keys::label("Ctrl+Shift+3")
            ),
        ),
        Destination::Communities => {
            badge = app
                .communities
                .iter()
                .map(|c| app.community_unread(c))
                .sum::<usize>() as u32;
            (
                Stop::Communities,
                format!(
                    "{} ({})",
                    gettext(app.locale, "Communities"),
                    super::keys::label("Ctrl+Shift+4")
                ),
            )
        }
        Destination::AllUnread => {
            // As the app icon counts them: a muted number's chats stay out.
            badge = app.unread_chat_count_everywhere();
            (
                Stop::AllUnread,
                gettext(app.locale, "Unread in every account").into_owned(),
            )
        }
        Destination::Starred => (
            Stop::Starred,
            gettext(app.locale, "Starred messages").into_owned(),
        ),
        Destination::Archived => {
            // The count the Archived chip carried: archived chats unread.
            badge = app.archived_unread() as u32;
            (Stop::Archived, gettext(app.locale, "Archived").into_owned())
        }
        Destination::Locked => (Stop::Locked, gettext(app.locale, "Locked").into_owned()),
        // Same as before the rail: the label says what the click does now.
        Destination::Settings => {
            let text = if lit {
                crate::i18n::gettext(app.locale, "Close settings (Ctrl+,)")
            } else {
                crate::i18n::gettext(app.locale, "Settings (Ctrl+,)")
            };
            (Stop::Settings, super::keys::label(&text))
        }
    };
    // Every glyph follows the copied app, not only Chats: see
    // `nav_glyph`. The tooltip still names the destination.
    let (icon, filled) = nav_glyph(style, destination);
    let (cell, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    // On the physical pixel grid, as egui rounds its own filled rects:
    // a plate centred between pixels (a fractional window height or
    // scale) spreads its anti-aliased edge unevenly and resamples the
    // glyph's texture off-grid, so the lit circle and its white glyph
    // both read fuzzy. Snapping moves it half a pixel at most.
    let plate = snap_to_pixels(
        Rect::from_center_size(cell.center(), Vec2::splat(PLATE)),
        ui.ctx().pixels_per_point(),
    );
    let response = ui
        .interact(plate, destination_id(destination), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    theme::reveal_focus(&response);
    let spoken = if badge > 0 {
        format!("{label}, {badge}")
    } else {
        label.clone()
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), lit, spoken.as_str())
    });
    if ui.is_rect_visible(plate) {
        let hovered = response.hovered() || response.has_focus();
        // The plate follows the copied app (see `AppIconStyle`): a solid
        // brand gradient in its own shape while lit — WhatsApp green
        // circle, LINE bright-green extra-round, Telegram sky circle,
        // Discord blurple squircle, Instagram pink-to-purple rounded
        // square — a brand wash under the pointer, nothing at rest.
        style.paint_plate(ui, plate, palette, lit, hovered);
        if response.has_focus() {
            ui.painter().rect_stroke(
                plate.shrink(0.5),
                style.plate_radius(PLATE),
                egui::Stroke::new(1.5, palette.accent),
                egui::StrokeKind::Inside,
            );
        }
        // Every icon carries a pull toward the brand colour, so the
        // whole rail visibly changes with the theme; the lit glyph is
        // white on its solid plate, as the copied apps draw it.
        let tint = if lit {
            style.lit_tint(palette)
        } else if hovered {
            style.hover_tint(palette)
        } else {
            style.unlit_tint(palette)
        };
        let scale = if response.is_pointer_button_down_on() {
            0.92
        } else {
            1.0
        };
        theme::paint_icon(
            ui,
            if lit { filled } else { icon },
            plate,
            ICON * scale,
            tint,
        );
        if badge > 0 {
            // Ringed in what lies behind it, mostly the plate when it is
            // lit. A vibrant window's tint, or a translucent rail, would
            // paint that colour a second time, so the badge has no ring there.
            let behind = if lit {
                // The badge sits on the plate's corner, over the rail
                // behind it, so the rail is what its ring must match.
                palette.rail()
            } else if hovered {
                palette.surface_hover
            } else {
                palette.rail()
            };
            let ring =
                (behind.is_opaque() && !(palette.vibrant() && (lit || hovered))).then_some(behind);
            // Inside the rail however wide the count.
            let drawn = widgets::icon_badge(
                ui,
                palette,
                Rect::from_center_size(plate.center(), Vec2::splat(ICON + 8.0)),
                badge,
                ring,
                cell.right() - BADGE_MARGIN,
            );
            ui.ctx()
                .data_mut(|data| data.insert_temp(badge_rect_id(destination), drawn));
        }
    }
    let response = response.on_hover_text(label).tab_stop(stop);
    if response.clicked() {
        let actions = destination.actions(app);
        app.actions.extend(actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plate between physical pixels snaps onto the grid, size
    /// unchanged, so its edge and glyph stay crisp at fractional
    /// scales.
    #[test]
    fn plate_snaps_to_physical_pixels() {
        let plate = Rect::from_min_size(egui::pos2(6.3, 10.7), Vec2::splat(PLATE));
        let snapped = snap_to_pixels(plate, 1.25);
        assert_eq!(snapped.min, egui::pos2(6.4, 10.4));
        assert_eq!(snapped.size(), plate.size());
        assert_eq!(snap_to_pixels(plate, 1.0).min, egui::pos2(6.0, 11.0));
        // Already on the grid: unmoved.
        let on_grid = Rect::from_min_size(egui::pos2(6.4, 10.4), Vec2::splat(PLATE));
        assert_eq!(snap_to_pixels(on_grid, 1.25), on_grid);
    }

    /// Every destination's glyph changes with every special theme, not
    /// only Chats: no two special themes share a destination's
    /// outline/filled pair, and within one theme no two destinations
    /// share an outline, so the rail never shows the same mark twice.
    #[test]
    fn every_nav_glyph_changes_with_the_special_theme() {
        use theme::AppIconStyle as Style;
        let destinations = [
            Destination::Chats,
            Destination::Channels,
            Destination::Calls,
            Destination::Updates,
            Destination::Communities,
            Destination::AllUnread,
            Destination::Starred,
            Destination::Archived,
            Destination::Locked,
            Destination::Settings,
        ];
        let special = [
            Style::WhatsApp,
            Style::Line,
            Style::Telegram,
            Style::Discord,
            Style::Instagram,
        ];
        for destination in destinations {
            let pairs: Vec<(Icon, Icon)> = special
                .iter()
                .map(|style| nav_glyph(*style, destination))
                .collect();
            for (index, pair) in pairs.iter().enumerate() {
                assert!(
                    !pairs[..index].contains(pair),
                    "{destination:?} repeats {pair:?} across special themes"
                );
                assert_ne!(
                    pair.0, pair.1,
                    "{destination:?} has no filled lit glyph in a special theme"
                );
            }
        }
        for style in special {
            let outlines: Vec<Icon> = destinations
                .iter()
                .map(|destination| nav_glyph(style, *destination).0)
                .collect();
            for (index, outline) in outlines.iter().enumerate() {
                assert!(
                    !outlines[..index].contains(outline),
                    "{style:?} shows {outline:?} for two destinations"
                );
            }
        }
        // Plain themes keep the set they always had.
        assert_eq!(
            nav_glyph(Style::Plain, Destination::Chats),
            (Icon::NavChat, Icon::NavChatFill)
        );
        assert_eq!(
            nav_glyph(Style::Plain, Destination::Settings),
            (Icon::Settings, Icon::Settings)
        );
    }

    fn app() -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let app = App::headless(
            crate::paths::AppDirs::under(root.path()),
            crate::settings::Settings::default(),
        )
        .0;
        (root, app)
    }

    #[test]
    fn one_destination_is_lit_at_a_time() {
        let (_root, mut app) = app();
        let lit = |app: &App| {
            [
                Destination::Chats,
                Destination::Channels,
                Destination::Calls,
                Destination::Updates,
                Destination::Communities,
                Destination::AllUnread,
                Destination::Starred,
                Destination::Archived,
                Destination::Locked,
                Destination::Settings,
            ]
            .into_iter()
            .filter(|destination| destination.lit(app))
            .collect::<Vec<_>>()
        };
        assert_eq!(lit(&app), [Destination::Chats]);
        app.show_archived = true;
        assert_eq!(lit(&app), [Destination::Archived]);
        app.show_archived = false;
        app.show_starred = true;
        assert_eq!(lit(&app), [Destination::Starred]);
        app.page = Page::Calls;
        assert_eq!(lit(&app), [Destination::Calls]);
        app.page = Page::Wallpaper;
        assert_eq!(lit(&app), [Destination::Settings]);
    }

    #[test]
    fn calls_and_starred_are_left_through_chats_not_toggled() {
        let (_root, mut app) = app();
        app.page = Page::Calls;
        assert!(
            Destination::Calls.actions(&app).is_empty(),
            "Calls is not a toggle"
        );
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::Open(Page::Chats)]
        ));
        assert!(matches!(
            Destination::Starred.actions(&app).as_slice(),
            [Action::Open(Page::Chats), Action::ToggleStarred]
        ));
        app.page = Page::Chats;
        app.show_starred = true;
        assert!(Destination::Starred.actions(&app).is_empty());
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::ToggleStarred]
        ));
    }

    /// Every account's unread chats are offered once a second account is
    /// linked, lit alone while shown, and left through any other
    /// destination but Settings.
    #[test]
    fn every_accounts_unread_needs_a_second_account() {
        let (root, mut app) = app();
        assert!(!Destination::AllUnread.offered(&app));
        let mut second = crate::account::Account::detached(
            &crate::paths::AppDirs::under(root.path()),
            crate::model::AccountId::parse("2").unwrap(),
            crate::settings::AccountSettings::default(),
        )
        .unwrap()
        .0;
        second.link = crate::backend::LinkStatus::Connected;
        app.accounts[0].link = crate::backend::LinkStatus::Connected;
        app.accounts.push(second);
        assert!(Destination::AllUnread.offered(&app));
        assert!(matches!(
            Destination::AllUnread.actions(&app).as_slice(),
            [Action::ShowAllUnread(true)]
        ));
        app.show_all_unread = true;
        assert!(Destination::AllUnread.lit(&app));
        assert!(!Destination::Chats.lit(&app));
        assert!(Destination::AllUnread.actions(&app).is_empty());
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::ShowAllUnread(false)]
        ));
        assert!(matches!(
            Destination::Calls.actions(&app).as_slice(),
            [Action::ShowAllUnread(false), Action::Open(Page::Calls)]
        ));
        assert!(matches!(
            Destination::Settings.actions(&app).as_slice(),
            [Action::ToggleSettings]
        ));
    }

    /// Archived opens the archive in the list column, bringing a hidden
    /// list back, and Chats leaves it; it is offered only while chats are
    /// archived.
    #[test]
    fn archived_opens_in_the_list_and_chats_leaves_it() {
        let (_root, mut app) = app();
        assert!(!Destination::Archived.offered(&app));
        assert!(!Destination::Locked.offered(&app));
        let mut chat = crate::model::Chat::new("1@s.whatsapp.net".into(), "Ada".into());
        chat.archived = true;
        chat.last_activity = 1;
        app.chats.push(chat);
        assert!(Destination::Archived.offered(&app));
        app.sidebar_visible = false;
        assert!(matches!(
            Destination::Archived.actions(&app).as_slice(),
            [Action::ToggleSidebar, Action::ShowArchived(true)]
        ));
        app.sidebar_visible = true;
        app.show_archived = true;
        assert!(Destination::Archived.actions(&app).is_empty());
        assert!(matches!(
            Destination::Chats.actions(&app).as_slice(),
            [Action::ShowArchived(false)]
        ));
    }
}
