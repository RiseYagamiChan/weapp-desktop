//! We-App's own desktop notification toasts: the state behind the overlay
//! window `ui::toast` draws, for readers who would rather place their
//! notifications themselves and reply from them than take the desktop's.
//!
//! A toast is only ever queued while the main window exists to hang the
//! overlay on; hidden in the tray, a message still goes to the desktop's
//! notifications, so nothing is lost. The words a toast carries are decided
//! before it is queued ([`crate::notify::toast_lines`]), under the privacy
//! floor the app lock and `notification_content` set: this module never
//! sees more of a message than the toast may show.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::model::AccountId;
use crate::settings::ToastPosition;

/// Toasts on screen at once. A burst past this drops the oldest, as the
/// desktop's own stack would bury it; the chat list still shows it unread.
pub const MAX_TOASTS: usize = 5;

/// Width of one toast card, in points.
pub const TOAST_WIDTH: f32 = 380.0;
/// Room around the stack inside its window, for the cards' shadows.
pub const STACK_PAD: f32 = 12.0;
/// Space between two cards.
pub const STACK_GAP: f32 = 10.0;
/// Distance from the screen's edge to the stack.
pub const SCREEN_MARGIN: f32 = 16.0;

/// One notification toast, as drawn. `reply` is what the reader has typed
/// into it so far; it never leaves this struct except as the sent message.
#[derive(Clone, Debug)]
pub struct DesktopToast {
    pub id: u64,
    pub account: AccountId,
    /// The chat a click opens and a reply goes to. Empty for a preview.
    pub chat: String,
    /// The message a click lands on and a reply quotes, when there is one.
    pub message: Option<String>,
    pub title: String,
    pub body: String,
    /// The chat's or sender's picture, when the privacy level names them.
    pub picture: Option<PathBuf>,
    /// The name behind the avatar's initials; empty when nobody is named.
    pub avatar_name: String,
    /// A group message that mentions us: the card carries the "@" badge.
    pub mention: bool,
    /// Whether the card offers its reply field. Off behind the app lock,
    /// where sending would act on what the lock hides.
    pub can_reply: bool,
    /// The sample from Settings: its reply sends nothing, its click opens
    /// nothing, and reading a chat never clears it.
    pub preview: bool,
    pub reply: String,
    /// Whether the pointer is over the card, or its reply field has the
    /// keyboard, as of the last frame drawn: either pauses the countdown.
    pub held: bool,
    /// How far the card has been dragged sideways, in points: it
    /// follows the pointer, springs back under the threshold, and
    /// slides out past it. There is no close button; the swipe (or
    /// Escape in the reply field, or its time running out) is how a
    /// toast is dismissed.
    pub drag_offset: f32,
    /// The pointer is dragging the card now.
    pub dragging: bool,
    /// Released past the threshold: sliding out to be removed.
    pub exiting: bool,
    pub created: Instant,
    /// The full stay the toast was queued with, for its countdown bar.
    pub lifetime: Duration,
    /// Time left before the toast closes itself, paused while `held` or
    /// while a reply is being typed.
    pub remaining: Duration,
    last_tick: Instant,
}

/// How far a toast must be dragged sideways for letting go to
/// dismiss it, in points. Under it, the card springs back.
pub const DISMISS_DRAG: f32 = 90.0;

impl DesktopToast {
    /// Height of this toast's card: the reply row is the only part that
    /// comes and goes, so the stack's size is known before it is drawn.
    pub fn card_height(&self) -> f32 {
        if self.can_reply { 126.0 } else { 88.0 }
    }

    /// Counts the toast down to `now`; whether it should go. Hovering,
    /// holding the keyboard, or a half-typed reply pauses the count, so a
    /// toast never vanishes from under the reader's hands. A card let
    /// go under the dismiss threshold springs back to rest; one let go
    /// past it slides out and is removed once it has left.
    fn tick(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        let seconds = elapsed.as_secs_f32();
        if self.exiting {
            let direction = if self.drag_offset < 0.0 { -1.0 } else { 1.0 };
            self.drag_offset += direction * 1600.0 * seconds;
            return self.drag_offset.abs() >= TOAST_WIDTH + STACK_PAD;
        }
        if !self.dragging && self.drag_offset != 0.0 {
            self.drag_offset *= (-14.0 * seconds).exp();
            if self.drag_offset.abs() < 0.5 {
                self.drag_offset = 0.0;
            }
        }
        if !self.held && !self.dragging && self.reply.trim().is_empty() {
            self.remaining = self.remaining.saturating_sub(elapsed);
        }
        self.remaining.is_zero()
    }

    /// The pointer let go of the card: past the threshold it slides
    /// out, under it it springs back (in [`Self::tick`]).
    pub fn release_drag(&mut self) {
        self.dragging = false;
        if self.drag_offset.abs() >= DISMISS_DRAG {
            self.exiting = true;
        }
    }

    /// How far the entrance has run, 0 to 1: a short slide and fade.
    pub fn entrance(&self, now: Instant) -> f32 {
        const ENTRANCE: f32 = 0.22;
        let age = now.saturating_duration_since(self.created).as_secs_f32();
        (age / ENTRANCE).clamp(0.0, 1.0)
    }
}

/// What a new toast is queued with, before it is given an id and a clock.
#[derive(Clone, Debug)]
pub struct NewToast {
    pub account: AccountId,
    pub chat: String,
    pub message: Option<String>,
    pub title: String,
    pub body: String,
    pub picture: Option<PathBuf>,
    pub avatar_name: String,
    pub mention: bool,
    pub can_reply: bool,
    pub preview: bool,
    pub lifetime: Duration,
}

/// The toasts on screen, oldest first.
#[derive(Default)]
pub struct Toasts {
    pub items: Vec<DesktopToast>,
    next_id: u64,
    /// The overlay window's last size and place, so a stack that grows or
    /// shrinks moves its window instead of only redrawing inside it.
    pub placed: Option<(egui::Pos2, egui::Vec2)>,
}

impl Toasts {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, new: NewToast) -> u64 {
        self.push_at(new, Instant::now())
    }

    fn push_at(&mut self, new: NewToast, now: Instant) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        // A preview replaces the last preview, so pressing the button again
        // restarts the sample instead of stacking copies of it.
        if new.preview {
            self.items.retain(|toast| !toast.preview);
        }
        while self.items.len() >= MAX_TOASTS {
            self.items.remove(0);
        }
        self.items.push(DesktopToast {
            id,
            account: new.account,
            chat: new.chat,
            message: new.message,
            title: new.title,
            body: new.body,
            picture: new.picture,
            avatar_name: new.avatar_name,
            mention: new.mention,
            can_reply: new.can_reply,
            preview: new.preview,
            reply: String::new(),
            held: false,
            drag_offset: 0.0,
            dragging: false,
            exiting: false,
            created: now,
            lifetime: new.lifetime,
            remaining: new.lifetime,
            last_tick: now,
        });
        id
    }

    /// Drops the toasts whose time is up at `now`.
    pub fn tick(&mut self, now: Instant) {
        self.items.retain_mut(|toast| !toast.tick(now));
        if self.items.is_empty() {
            self.placed = None;
        }
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|toast| toast.id != id);
    }

    /// The chat was read: its toasts go, as its desktop notifications do.
    pub fn clear_chat(&mut self, account: &AccountId, chat: &str) {
        self.items
            .retain(|toast| toast.preview || &toast.account != account || toast.chat != chat);
    }

    pub fn clear_account(&mut self, account: &AccountId) {
        self.items
            .retain(|toast| toast.preview || &toast.account != account);
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.placed = None;
    }

    /// The overlay window's size for the stack as it stands.
    pub fn stack_size(&self) -> egui::Vec2 {
        let cards: f32 = self.items.iter().map(DesktopToast::card_height).sum();
        let gaps = STACK_GAP * self.items.len().saturating_sub(1) as f32;
        egui::vec2(
            TOAST_WIDTH + 2.0 * STACK_PAD,
            cards + gaps + 2.0 * STACK_PAD,
        )
    }
}

/// Where the overlay window's top-left corner goes for `position` on a
/// monitor of `monitor` points, holding a stack of `stack` points. The
/// corner is the primary monitor's: egui reports a monitor's size, never
/// where it sits among the others, so a second screen's corner cannot be
/// named. A stack taller than the monitor is pinned to its top.
pub fn stack_origin(position: ToastPosition, monitor: egui::Vec2, stack: egui::Vec2) -> egui::Pos2 {
    let left = SCREEN_MARGIN - STACK_PAD;
    let right = (monitor.x - stack.x - SCREEN_MARGIN + STACK_PAD).max(left);
    let center = ((monitor.x - stack.x) / 2.0).max(left);
    let top = SCREEN_MARGIN - STACK_PAD;
    let bottom = (monitor.y - stack.y - SCREEN_MARGIN + STACK_PAD).max(top);
    match position {
        ToastPosition::TopLeft => egui::pos2(left, top),
        ToastPosition::TopRight => egui::pos2(right, top),
        ToastPosition::BottomLeft => egui::pos2(left, bottom),
        ToastPosition::BottomRight => egui::pos2(right, bottom),
        ToastPosition::TopCenter => egui::pos2(center, top),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new(chat: &str) -> NewToast {
        NewToast {
            account: AccountId::first(),
            chat: chat.into(),
            message: Some("m1".into()),
            title: "Ada".into(),
            body: "hello".into(),
            picture: None,
            avatar_name: "Ada".into(),
            mention: false,
            can_reply: true,
            preview: false,
            lifetime: Duration::from_secs(8),
        }
    }

    #[test]
    fn a_toast_closes_itself_when_its_time_is_up() {
        let start = Instant::now();
        let mut toasts = Toasts::default();
        toasts.push_at(new("a"), start);
        toasts.tick(start + Duration::from_secs(7));
        assert_eq!(toasts.items.len(), 1);
        toasts.tick(start + Duration::from_secs(8));
        assert!(toasts.items.is_empty());
    }

    #[test]
    fn hovering_or_typing_pauses_the_countdown() {
        let start = Instant::now();
        let mut toasts = Toasts::default();
        toasts.push_at(new("a"), start);
        toasts.items[0].held = true;
        toasts.tick(start + Duration::from_secs(60));
        assert_eq!(toasts.items.len(), 1, "held open by the pointer");
        toasts.items[0].held = false;
        toasts.items[0].reply = "on my way".into();
        toasts.tick(start + Duration::from_secs(120));
        assert_eq!(toasts.items.len(), 1, "a half-typed reply keeps it");
        toasts.items[0].reply.clear();
        toasts.tick(start + Duration::from_secs(127));
        assert_eq!(toasts.items.len(), 1, "the count resumes where it paused");
        toasts.tick(start + Duration::from_secs(129));
        assert!(toasts.items.is_empty());
    }

    #[test]
    fn a_swipe_past_the_threshold_slides_the_toast_out() {
        let start = Instant::now();
        let mut toasts = Toasts::default();
        toasts.push_at(new("a"), start);
        toasts.items[0].dragging = true;
        toasts.items[0].drag_offset = DISMISS_DRAG + 10.0;
        toasts.items[0].release_drag();
        assert!(toasts.items[0].exiting);
        // It slides, then goes; the countdown never had to run out.
        toasts.tick(start + Duration::from_millis(100));
        assert_eq!(toasts.items.len(), 1, "still sliding out");
        assert!(toasts.items[0].drag_offset > DISMISS_DRAG + 10.0);
        toasts.tick(start + Duration::from_millis(500));
        assert!(toasts.items.is_empty(), "gone once it has left");
    }

    #[test]
    fn a_short_drag_springs_back_and_keeps_the_toast() {
        let start = Instant::now();
        let mut toasts = Toasts::default();
        toasts.push_at(new("a"), start);
        toasts.items[0].dragging = true;
        toasts.items[0].drag_offset = -(DISMISS_DRAG - 10.0);
        toasts.items[0].release_drag();
        assert!(!toasts.items[0].exiting);
        toasts.tick(start + Duration::from_millis(500));
        assert_eq!(toasts.items.len(), 1);
        assert_eq!(toasts.items[0].drag_offset, 0.0, "back at rest");
    }

    #[test]
    fn a_burst_drops_the_oldest_and_a_preview_replaces_itself() {
        let mut toasts = Toasts::default();
        for index in 0..MAX_TOASTS + 2 {
            toasts.push(new(&format!("chat{index}")));
        }
        assert_eq!(toasts.items.len(), MAX_TOASTS);
        assert_eq!(toasts.items[0].chat, "chat2");
        let mut sample = new("");
        sample.preview = true;
        toasts.push(sample.clone());
        toasts.push(sample);
        assert_eq!(toasts.items.iter().filter(|toast| toast.preview).count(), 1);
    }

    #[test]
    fn reading_a_chat_clears_only_its_toasts() {
        let mut toasts = Toasts::default();
        toasts.push(new("a"));
        toasts.push(new("b"));
        let mut sample = new("a");
        sample.preview = true;
        toasts.push(sample);
        toasts.clear_chat(&AccountId::first(), "a");
        let left: Vec<&str> = toasts
            .items
            .iter()
            .map(|toast| toast.chat.as_str())
            .collect();
        assert_eq!(left, ["b", "a"], "the preview is not the chat's to clear");
    }

    #[test]
    fn the_stack_sits_in_the_corner_it_was_put_in() {
        let monitor = egui::vec2(1920.0, 1080.0);
        let stack = egui::vec2(404.0, 150.0);
        let at = |position| stack_origin(position, monitor, stack);
        assert_eq!(at(ToastPosition::TopLeft), egui::pos2(4.0, 4.0));
        assert_eq!(at(ToastPosition::TopRight), egui::pos2(1512.0, 4.0));
        assert_eq!(at(ToastPosition::BottomLeft), egui::pos2(4.0, 926.0));
        assert_eq!(at(ToastPosition::BottomRight), egui::pos2(1512.0, 926.0));
        assert_eq!(at(ToastPosition::TopCenter), egui::pos2(758.0, 4.0));
        // A stack taller than the screen starts at the top, never above it.
        let tall = egui::vec2(404.0, 2000.0);
        assert_eq!(
            stack_origin(ToastPosition::BottomRight, monitor, tall).y,
            4.0
        );
    }
}
