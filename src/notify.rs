//! Desktop notifications when the app is hidden, unfocused, or on another chat.
//!
//! Delivery uses the platform notification service. Each notification runs on
//! its own thread because delivery and click handling can block. A click hands
//! back the chat and the message it announced, with the activation token the
//! notification server sent for the window raised in answer.

use crate::settings::{NotificationSound, NotificationTone};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use fastframe_dock::Badge;
#[cfg(target_os = "windows")]
pub use fastframe_dock::Taskbar;

/// The localized accessible text for the Windows unread overlay.
#[cfg(any(target_os = "windows", test))]
pub fn badge_description(count: u32, locale: crate::i18n::Locale) -> String {
    crate::i18n::ngettext(locale, "{} unread message", "{} unread messages", count)
        .replace("{}", &count.to_string())
}

/// Chat and message a clicked notification opens. The message id travels with
/// the click, so the reader lands on what was announced instead of on the end
/// of the chat. An incoming call has no message: its click only brings the
/// window up, where the call is waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationTarget {
    pub account: crate::model::AccountId,
    pub chat: String,
    pub message: Option<String>,
}

/// The xdg-activation token a notification server sends with a click (GNOME
/// and KDE do), for the window raised in answer. GNOME shows ZapFast as
/// starting until a window is activated with it (#1072). Each is single use.
/// It is never logged: `Debug` leaves it out.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivationToken(String);

impl ActivationToken {
    pub fn new(token: String) -> Self {
        Self(token)
    }
}

impl std::fmt::Debug for ActivationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ActivationToken(..)")
    }
}

/// A clicked notification: what it opens, and the token for the window that
/// comes up for it, when the server sent one.
#[derive(Debug, PartialEq, Eq)]
pub struct Click {
    pub target: NotificationTarget,
    pub activation: Option<ActivationToken>,
}

impl Click {
    fn new(target: NotificationTarget, activation_token: Option<String>) -> Self {
        Self {
            target,
            activation: activation_token
                .filter(|token| !token.is_empty())
                .map(ActivationToken),
        }
    }
}

impl From<NotificationTarget> for Click {
    fn from(target: NotificationTarget) -> Self {
        Self::new(target, None)
    }
}

/// Hands `token` to the next window eframe creates, which activates itself
/// with it on Linux (Wayland and X11), ending the desktop's busy cursor.
///
/// eframe offers no option for it: the apps' egui fork reads
/// `XDG_ACTIVATION_TOKEN` (and `DESKTOP_STARTUP_ID`) as it creates each window,
/// passes it to winit's `with_activation_token`, and clears both. So the token
/// goes through that variable, set just before the window is made.
#[cfg(target_os = "linux")]
pub fn hand_to_next_window(token: ActivationToken) {
    // SAFETY: not provably sound. Writing the environment races with any
    // other thread reading it at the same moment, and ZapFast's runtimes,
    // audio and notification threads keep running while a window is made
    // (none of ZapFast's own code reads or writes the environment there).
    // This is called on the UI thread right before `eframe::run_native`, and
    // eframe itself removes this variable a moment later on the same thread
    // with the same threads running (egui-winit's call to winit's
    // `reset_activation_token_env`), so it adds a write of the kind eframe
    // already makes for every window, not a new hazard. Making it sound needs
    // a window option for the token in the egui fork.
    unsafe { std::env::set_var("XDG_ACTIVATION_TOKEN", token.0) };
}

/// The key a call's notification waits under, apart from the chat's message
/// notifications: answering a call takes back its own notification and leaves
/// a message that arrived meanwhile on the desktop.
fn call_key(chat: &str) -> String {
    format!("call:{chat}")
}

/// Notifications that may still wait for a click. Each one waiting holds a
/// thread, a runtime, and a D-Bus connection, about five file descriptors,
/// and the desktop may never say it closed: KDE Plasma files notifications
/// that arrive during Do Not Disturb (on by default while sharing the screen)
/// straight into its history without a signal. Without a limit they piled up
/// until the process ran out of descriptors and aborted.
const WAITING_LIMIT: usize = 32;

/// How long a chat stays quiet after a notification when its notifications
/// are limited. Opening the chat ends the wait early.
const THROTTLE_WINDOW: Duration = Duration::from_secs(10 * 60);

type Throttle = Arc<Mutex<std::collections::HashMap<(String, String), Instant>>>;

type PendingByAccountChat =
    std::collections::HashMap<(String, String), Vec<(u64, tokio::sync::oneshot::Sender<Stop>)>>;

/// How a notification stops waiting for a click.
#[derive(Debug, PartialEq, Eq)]
enum Stop {
    /// The chat was read: take the notification off the desktop.
    Close,
    /// Newer notifications took its place: leave it on the desktop, but stop
    /// waiting, so a click on it no longer opens the chat.
    Release,
}

/// What a notification still to be shown was told meanwhile: `None` when its
/// chat was read (don't show it), else whether it may wait for a click. A
/// notification released in a burst before it appeared is still shown.
fn before_showing(cancelled: &mut tokio::sync::oneshot::Receiver<Stop>) -> Option<bool> {
    match cancelled.try_recv() {
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Some(true),
        Ok(Stop::Release) => Some(false),
        Ok(Stop::Close) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => None,
    }
}

/// Cancellation is registered before delivery starts, so reading a chat while
/// its notification is still being delivered cannot leave a stale notification.
#[derive(Default)]
pub struct Notifications {
    pending: PendingByAccountChat,
    /// Order of registration, so the oldest waiting notification is released first.
    registered: u64,
    /// When each limited chat last showed a notification. Shared so a failed
    /// delivery, which happens on the notification's own thread, can undo it.
    throttle: Throttle,
    /// What unit tests would have shown, recorded instead of shown on the
    /// desktop. Always empty outside tests.
    pub shown: Vec<Shown>,
}

/// A notification a unit test asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub body: String,
    pub picture: Option<PathBuf>,
    pub sound: NotificationSound,
}

impl Notifications {
    fn register(
        &mut self,
        account: &crate::model::AccountId,
        chat: &str,
    ) -> tokio::sync::oneshot::Receiver<Stop> {
        self.pending.retain(|_, entries| {
            entries.retain(|(_, entry)| !entry.is_closed());
            !entries.is_empty()
        });
        while self.pending.values().map(Vec::len).sum::<usize>() >= WAITING_LIMIT {
            self.release_oldest();
        }
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        self.registered += 1;
        self.pending
            .entry((account.as_str().to_owned(), chat.to_owned()))
            .or_default()
            .push((self.registered, cancel));
        cancelled
    }

    fn release_oldest(&mut self) {
        let oldest = self
            .pending
            .iter()
            .flat_map(|(key, entries)| entries.iter().map(move |(order, _)| (*order, key)))
            .min()
            .map(|(order, key)| (order, key.clone()));
        let Some((order, key)) = oldest else {
            return;
        };
        if let Some(entries) = self.pending.get_mut(&key) {
            if let Some(index) = entries.iter().position(|(entry, _)| *entry == order) {
                let (_, cancel) = entries.remove(index);
                let _ = cancel.send(Stop::Release);
            }
            if entries.is_empty() {
                self.pending.remove(&key);
            }
        }
    }

    pub fn clear(&mut self, account: &crate::model::AccountId, chat: &str) {
        if let Some(entries) = self
            .pending
            .remove(&(account.as_str().to_owned(), chat.to_owned()))
        {
            for (_, cancel) in entries {
                let _ = cancel.send(Stop::Close);
            }
        }
    }

    /// Takes back a call's notification, and only that one.
    pub fn clear_call(&mut self, account: &crate::model::AccountId, chat: &str) {
        self.clear(account, &call_key(chat));
    }

    /// Whether a notification for this chat may be shown at `now`. A chat
    /// whose notifications are `limited` is allowed once, then refused for
    /// `THROTTLE_WINDOW` counted from the notification that was shown;
    /// refused messages do not extend the wait. The wait starts here, so a
    /// burst of messages shows one notification; [`Self::show`] ends it again
    /// if the desktop then fails to show that notification.
    pub fn allow(
        &self,
        account: &crate::model::AccountId,
        chat: &str,
        now: Instant,
        limited: bool,
    ) -> bool {
        if !limited {
            return true;
        }
        let key = (account.as_str().to_owned(), chat.to_owned());
        let mut throttle = self.throttle.lock().unwrap_or_else(|p| p.into_inner());
        if throttle
            .get(&key)
            .is_some_and(|last| now.saturating_duration_since(*last) < THROTTLE_WINDOW)
        {
            return false;
        }
        throttle.insert(key, now);
        true
    }

    /// Lets the chat's next message notify at once, because the chat was looked at.
    pub fn reset_throttle(&self, account: &crate::model::AccountId, chat: &str) {
        self.throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&(account.as_str().to_owned(), chat.to_owned()));
    }

    /// Ends the wait the chat has now, unless a newer one has replaced it by
    /// the time the returned function runs.
    fn undo_throttle(
        &self,
        account: &crate::model::AccountId,
        chat: &str,
    ) -> Box<dyn FnOnce() + Send> {
        let key = (account.as_str().to_owned(), chat.to_owned());
        let throttle = Arc::clone(&self.throttle);
        let started = throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&key)
            .copied();
        Box::new(move || {
            let mut throttle = throttle.lock().unwrap_or_else(|p| p.into_inner());
            if started.is_some() && throttle.get(&key).copied() == started {
                throttle.remove(&key);
            }
        })
    }

    pub fn clear_account(&mut self, account: &crate::model::AccountId) {
        let account = account.as_str();
        self.throttle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(id, _), _| id != account);
        let keys: Vec<_> = self
            .pending
            .keys()
            .filter(|(id, _)| id == account)
            .cloned()
            .collect();
        for key in keys {
            if let Some(entries) = self.pending.remove(&key) {
                for (_, cancel) in entries {
                    let _ = cancel.send(Stop::Close);
                }
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.pending.clear();
    }

    /// Shows a notification; platform delivery runs outside the interface thread.
    #[expect(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        locale: crate::i18n::Locale,
        title: String,
        body: String,
        picture: Option<PathBuf>,
        sound: NotificationSound,
        target: NotificationTarget,
        opened: Arc<Mutex<Vec<Click>>>,
        wake: impl Fn() + Send + 'static,
        limited: bool,
    ) {
        let key = match target.message {
            Some(_) => target.chat.clone(),
            None => call_key(&target.chat),
        };
        let cancelled = self.register(&target.account, &key);
        // A limited chat's wait ends again if the desktop does not show this.
        let failed: Box<dyn FnOnce() + Send> = if limited {
            self.undo_throttle(&target.account, &target.chat)
        } else {
            Box::new(|| {})
        };
        if cfg!(test) {
            self.shown.push(Shown {
                title,
                body,
                picture,
                sound,
            });
            return;
        }
        let undo = Arc::new(Mutex::new(Some(failed)));
        let undo_spawn = Arc::clone(&undo);
        let spawned = std::thread::Builder::new()
            .name("notification".into())
            .spawn(move || {
                let failed = move || {
                    if let Some(undo) = undo_spawn.lock().unwrap_or_else(|p| p.into_inner()).take()
                    {
                        undo();
                    }
                };
                if !played_by_notification(&sound) {
                    play_sound(sound.clone());
                }
                deliver(
                    locale,
                    &title,
                    &body,
                    picture.as_deref(),
                    &sound,
                    target,
                    opened,
                    wake,
                    cancelled,
                    failed,
                )
            });
        if let Err(error) = spawned {
            log::debug!("no thread for a notification: {error}");
            if let Some(undo) = undo.lock().unwrap_or_else(|p| p.into_inner()).take() {
                undo();
            }
        }
    }
}

/// Pidgin's message and alert sounds (GPL-2.0, see `assets/sounds/README.md`).
const RECEIVE: &[u8] = include_bytes!("../assets/sounds/receive.wav");
const ALERT: &[u8] = include_bytes!("../assets/sounds/alert.wav");

/// Whether the notification itself plays the sound, instead of ZapFast. On
/// macOS a sound the notification plays is silenced along with the banner by
/// Do Not Disturb, Focus, and the app's notification settings, so Pidgin's
/// sounds go with it when the application bundle carries them.
fn sound_file(sound: &NotificationSound) -> Option<&'static str> {
    match sound {
        NotificationSound::Receive => Some("zapfast-receive.wav"),
        NotificationSound::Alert => Some("zapfast-alert.wav"),
        _ => None,
    }
}

fn played_by_notification(sound: &NotificationSound) -> bool {
    sound_file(sound).is_some_and(fastframe_notifications::bundled_sound_exists)
}

fn native_sound(sound: &NotificationSound) -> fastframe_notifications::Sound {
    use fastframe_notifications::Sound;
    if *sound == NotificationSound::System {
        Sound::Default
    } else if let Some(name) =
        sound_file(sound).filter(|name| fastframe_notifications::bundled_sound_exists(name))
    {
        Sound::Named(name.into())
    } else {
        Sound::Silent
    }
}

/// Plays a notification sound on its own thread, for notifications and
/// their preview in Settings. System sounds and silence play nothing here.
pub fn play_sound(sound: NotificationSound) {
    enum Playable {
        File(Box<dyn Fn() -> std::io::Result<Box<dyn ReadSeek>> + Send>),
        Samples(Vec<f32>),
    }
    let source = match sound {
        NotificationSound::Receive => {
            Playable::File(Box::new(|| Ok(Box::new(std::io::Cursor::new(RECEIVE)))))
        }
        NotificationSound::Alert => {
            Playable::File(Box::new(|| Ok(Box::new(std::io::Cursor::new(ALERT)))))
        }
        NotificationSound::Tone(tone) => Playable::Samples(tone_samples(tone)),
        NotificationSound::Custom(path) => Playable::File(Box::new(move || {
            Ok(Box::new(std::io::BufReader::new(std::fs::File::open(
                &path,
            )?)))
        })),
        NotificationSound::System | NotificationSound::None => return,
    };
    let spawned = std::thread::Builder::new()
        .name("notification-sound".into())
        .spawn(move || {
            let played = (|| -> Result<(), String> {
                let device = crate::audio::open_output(None)?;
                let player = rodio::Player::connect_new(device.mixer());
                match source {
                    Playable::File(source) => {
                        let reader = source().map_err(|error| error.to_string())?;
                        let decoder =
                            rodio::Decoder::new(reader).map_err(|error| error.to_string())?;
                        player.append(decoder);
                    }
                    Playable::Samples(samples) => {
                        player.append(rodio::buffer::SamplesBuffer::new(
                            std::num::NonZero::<u16>::MIN,
                            std::num::NonZero::new(TONE_RATE).expect("tone rate is not zero"),
                            samples,
                        ));
                    }
                }
                // Not `sleep_until_end`: a stream that keeps failing plays nothing, so the
                // sound would never end and the stream would stay open (#507).
                while !player.empty() {
                    if device.failed() {
                        return Err("the sound output failed".to_owned());
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Ok(())
            })();
            if let Err(error) = played {
                log::debug!("notification sound not played: {error}");
            }
        });
    if let Err(error) = spawned {
        log::debug!("no thread for a notification sound: {error}");
    }
}

/// The rate the synthesised tones are rendered at, mono.
const TONE_RATE: u32 = 48_000;

/// One note of a synthesised tone: when it starts, the pitch it
/// sweeps between (the same twice for a steady note), and how long
/// it may ring, all in seconds and hertz.
struct ToneNote {
    start: f32,
    from: f32,
    to: f32,
    length: f32,
}

const fn note(start: f32, hertz: f32, length: f32) -> ToneNote {
    ToneNote {
        start,
        from: hertz,
        to: hertz,
        length,
    }
}

const fn sweep(start: f32, from: f32, to: f32, length: f32) -> ToneNote {
    ToneNote {
        start,
        from,
        to,
        length,
    }
}

/// Renders one of We-App's notification tones: a few struck notes
/// with overtones and a decay, made here so no audio file ships for
/// them. Each tone differs in pitch, rhythm, sweep, or decay, so
/// they can be told apart without looking.
pub fn tone_samples(tone: NotificationTone) -> Vec<f32> {
    use NotificationTone as T;
    // (notes, overtones as (multiple, strength), decay seconds, level)
    let (notes, overtones, decay, level): (&[ToneNote], &[(f32, f32)], f32, f32) = match tone {
        // The signature family: D-major pentatonic struck notes with a
        // soft octave, the same voice in three contours. A chat is two
        // notes rising a fifth ("We-App"); a tag is the same rise
        // quicker, higher, and capped, so it cuts through a group; a
        // call is the full phrase, up the scale and settling back,
        // long enough to ring over its cycle's rest.
        T::WeAppChat => (
            &[note(0.0, 587.33, 0.42), note(0.17, 880.0, 0.62)],
            &[(1.0, 1.0), (2.0, 0.28), (3.0, 0.07)],
            0.17,
            0.44,
        ),
        T::WeAppTag => (
            &[
                note(0.0, 880.0, 0.3),
                note(0.11, 1174.66, 0.3),
                note(0.22, 1760.0, 0.5),
            ],
            &[(1.0, 1.0), (2.0, 0.32), (3.0, 0.08)],
            0.12,
            0.4,
        ),
        T::WeAppCall => (
            &[
                note(0.0, 587.33, 0.5),
                note(0.24, 739.99, 0.5),
                note(0.48, 880.0, 0.55),
                note(0.72, 1174.66, 0.65),
                note(1.08, 880.0, 0.5),
                note(1.32, 739.99, 0.65),
            ],
            &[(1.0, 1.0), (2.0, 0.28), (3.0, 0.07)],
            0.24,
            0.42,
        ),
        T::GentleBell => (
            &[note(0.0, 659.25, 0.55), note(0.22, 493.88, 0.7)],
            &[(1.0, 1.0), (2.0, 0.25), (3.0, 0.08)],
            0.22,
            0.42,
        ),
        T::BrightDing => (
            &[note(0.0, 1760.0, 0.5)],
            &[(1.0, 1.0), (2.0, 0.45), (3.0, 0.2), (4.2, 0.08)],
            0.13,
            0.34,
        ),
        T::Marimba => (
            &[note(0.0, 523.25, 0.3), note(0.16, 392.0, 0.38)],
            &[(1.0, 1.0), (4.0, 0.28), (10.0, 0.05)],
            0.075,
            0.5,
        ),
        T::WaterDrop => (
            &[sweep(0.0, 920.0, 430.0, 0.24)],
            &[(1.0, 1.0), (2.0, 0.12)],
            0.09,
            0.46,
        ),
        T::SoftPop => (
            &[sweep(0.0, 290.0, 540.0, 0.16)],
            &[(1.0, 1.0)],
            0.055,
            0.52,
        ),
        T::RisingNotes => (
            &[
                note(0.0, 523.25, 0.4),
                note(0.13, 659.25, 0.4),
                note(0.26, 783.99, 0.4),
                note(0.39, 1046.5, 0.6),
            ],
            &[(1.0, 1.0), (2.0, 0.22), (3.0, 0.06)],
            0.16,
            0.4,
        ),
        T::DoubleKnock => (
            &[note(0.0, 185.0, 0.16), note(0.19, 165.0, 0.2)],
            &[(1.0, 1.0), (2.7, 0.35), (5.4, 0.12)],
            0.04,
            0.58,
        ),
        T::MorningBird => (
            &[
                sweep(0.0, 2350.0, 3250.0, 0.13),
                sweep(0.17, 2650.0, 3550.0, 0.15),
            ],
            &[(1.0, 1.0), (2.0, 0.1)],
            0.07,
            0.3,
        ),
        T::SmallGong => (
            &[note(0.0, 196.0, 1.1)],
            &[(1.0, 1.0), (1.48, 0.55), (2.09, 0.4), (2.94, 0.22)],
            0.42,
            0.44,
        ),
        T::Sparkle => (
            &[
                note(0.0, 1318.5, 0.3),
                note(0.09, 1661.2, 0.3),
                note(0.18, 1975.5, 0.3),
                note(0.27, 2637.0, 0.45),
            ],
            &[(1.0, 1.0), (2.0, 0.3), (3.0, 0.1)],
            0.09,
            0.32,
        ),
    };
    let rate = TONE_RATE as f32;
    let total = notes
        .iter()
        .map(|note| note.start + note.length)
        .fold(0.0f32, f32::max);
    let mut samples = vec![0.0f32; (total * rate) as usize];
    let strength: f32 = overtones.iter().map(|(_, amp)| amp).sum();
    for note in notes {
        let first = (note.start * rate) as usize;
        let count = (note.length * rate) as usize;
        let end = (first + count).min(samples.len());
        for (offset, sample) in samples[first..end].iter_mut().enumerate() {
            let t = offset as f32 / rate;
            // A quick rise, the decay, and a short fade at the end of
            // the note's slot so nothing clicks.
            let attack = (t / 0.006).min(1.0);
            let tail = ((note.length - t) / 0.02).clamp(0.0, 1.0);
            let envelope = attack * (-t / decay).exp() * tail;
            // Phase of a pitch sweeping linearly from `from` to `to`.
            let cycles =
                note.from * t + (note.to - note.from) * t * t / (2.0 * note.length.max(0.001));
            let phase = std::f32::consts::TAU * cycles;
            let voice: f32 = overtones
                .iter()
                .map(|(multiple, amp)| amp * (multiple * phase).sin())
                .sum();
            *sample += level * envelope * voice / strength;
        }
    }
    samples
}

trait ReadSeek: std::io::Read + std::io::Seek + Send + Sync {}
impl<T: std::io::Read + std::io::Seek + Send + Sync> ReadSeek for T {}

/// The title and body of a notification while the app lock is on, or with
/// notification content turned off, which name neither the chat nor the
/// sender and carry none of the message. The body has a context of its own:
/// without one, catalogs gave it the composer placeholder's translation
/// ("Type a message").
pub fn locked_lines(locale: crate::i18n::Locale) -> (String, String) {
    (
        "We-App".to_owned(),
        // Translators: the body of a notification that hides who wrote and
        // what: a message has arrived.
        crate::i18n::pgettext(locale, "notification", "New message").into_owned(),
    )
}

/// Builds the notification title and body, including the group sender.
pub fn lines(
    locale: crate::i18n::Locale,
    chat_name: &str,
    is_group: bool,
    sender: &str,
    summary: &str,
    account: Option<&str>,
) -> (String, String) {
    // Filled in one pass: a name that reads like a placeholder of the text
    // around it is put in as it is.
    let body = if is_group {
        crate::a11y::fill(
            &crate::i18n::gettext(locale, "{sender}: {summary}"),
            &[("sender", sender), ("summary", summary)],
        )
    } else {
        summary.to_owned()
    };
    let title = match account {
        Some(account) => crate::a11y::fill(
            &crate::i18n::gettext(locale, "{chat_name} · {account}"),
            &[("chat_name", chat_name), ("account", account)],
        ),
        None => chat_name.to_owned(),
    };
    (title, body)
}

/// The title and body of a group notification for a message that mentions
/// us: the title carries the "@" the chat list shows, and the body says who
/// mentioned us before the message itself, so it reads apart from an
/// ordinary group message at a glance. The account suffix follows the same
/// rule as [`lines`]. A reply to us is not a mention and keeps [`lines`]:
/// only the caller knows which of the two arrived.
pub fn mention_lines(
    locale: crate::i18n::Locale,
    chat_name: &str,
    sender: &str,
    summary: &str,
    account: Option<&str>,
) -> (String, String) {
    // Filled in one pass, as in `lines`: a name that reads like a
    // placeholder of the text around it is put in as it is.
    let body = crate::a11y::fill(
        // Translators: the body of a notification for a group message that
        // mentions the reader: who mentioned them, then the message.
        &crate::i18n::gettext(locale, "{sender} mentioned you: {summary}"),
        &[("sender", sender), ("summary", summary)],
    );
    let title = match account {
        Some(account) => crate::a11y::fill(
            &crate::i18n::gettext(locale, "@ {chat_name} · {account}"),
            &[("chat_name", chat_name), ("account", account)],
        ),
        None => format!("@ {chat_name}"),
    };
    (title, body)
}

/// The title and body of a custom toast, under the reader's privacy
/// choice. The caller folds the app lock and `notification_content` being
/// off into [`ToastPrivacy::HideAll`] before calling, so this never shows
/// more than that floor allows. A mention keeps its "@" title and its
/// wording at every level that names anyone; hiding the message drops the
/// summary, never who mentioned us.
///
/// [`ToastPrivacy::HideMessage`]: crate::settings::ToastPrivacy::HideMessage
/// [`ToastPrivacy::HideAll`]: crate::settings::ToastPrivacy::HideAll
#[expect(clippy::too_many_arguments)]
pub fn toast_lines(
    locale: crate::i18n::Locale,
    privacy: crate::settings::ToastPrivacy,
    chat_name: &str,
    is_group: bool,
    sender: &str,
    summary: &str,
    account: Option<&str>,
    mentioned: bool,
) -> (String, String) {
    use crate::settings::ToastPrivacy;
    match privacy {
        ToastPrivacy::HideAll => locked_lines(locale),
        ToastPrivacy::Full if mentioned => {
            mention_lines(locale, chat_name, sender, summary, account)
        }
        ToastPrivacy::Full => lines(locale, chat_name, is_group, sender, summary, account),
        ToastPrivacy::HideMessage => {
            // The title is the full one's, "@" and account suffix included;
            // only the body loses the message.
            let (title, _) = if mentioned {
                mention_lines(locale, chat_name, sender, summary, account)
            } else {
                lines(locale, chat_name, is_group, sender, summary, account)
            };
            let body = if mentioned {
                crate::a11y::fill(
                    // Translators: the body of a notification that hides the
                    // message but names who mentioned the reader.
                    &crate::i18n::gettext(locale, "{sender} mentioned you"),
                    &[("sender", sender)],
                )
            } else if is_group {
                sender.to_owned()
            } else {
                locked_lines(locale).1
            };
            (title, body)
        }
    }
}

/// The bundle identifier packaging/macos gives the app.
const MACOS_BUNDLE_ID: &str = "me.paolino.fastsapp";

/// The identity notifications are sent under. macOS refuses a client whose
/// identity is not the running bundle's before it asks for permission, so a
/// mismatch leaves the app out of Notification Center: no banners, no sound,
/// and no Dock badge. Elsewhere it is the app id the desktop entry and the
/// Windows shortcuts use.
fn notification_app_id() -> &'static str {
    if cfg!(target_os = "macos") {
        MACOS_BUNDLE_ID
    } else {
        "site.exoticstore.weapp"
    }
}

/// Fastframe owns the platform adapters and one bounded native worker. This
/// thread only keeps ZapFast's account-scoped cancellation and click routing.
#[expect(clippy::too_many_arguments)]
fn deliver(
    locale: crate::i18n::Locale,
    title: &str,
    body: &str,
    picture: Option<&std::path::Path>,
    sound: &NotificationSound,
    target: NotificationTarget,
    opened: Arc<Mutex<Vec<Click>>>,
    wake: impl Fn() + Send + 'static,
    mut cancelled: tokio::sync::oneshot::Receiver<Stop>,
    failed: impl FnOnce(),
) {
    use fastframe_notifications::{App, Client, Event, Notification};
    static CLIENT: std::sync::OnceLock<Result<Client, fastframe_notifications::Error>> =
        std::sync::OnceLock::new();
    let Some(may_wait) = before_showing(&mut cancelled) else {
        return;
    };
    let client = match CLIENT.get_or_init(|| {
        Client::new(
            App::new(notification_app_id(), "We-App")
                .desktop_entry("weapp")
                .icon("weapp")
                // ZapFast's green, the theme's accent, behind the logo on
                // Windows toasts, so Windows 11's dark theme leaves it as drawn.
                .logo(
                    include_bytes!("../packaging/macos/icon-1024.png"),
                    [0x00, 0xa8, 0x84],
                ),
        )
    }) {
        Ok(client) => client,
        Err(_) => {
            failed();
            return;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            failed();
            return;
        }
    };
    runtime.block_on(async {
        // Retain the existing permission request on first notification. The
        // framework rechecks OS settings without caching a permission denial.
        if let Err(error) = client.request_permission().await {
            log::debug!("native notification permission unavailable: {error}");
            failed();
            return;
        }
        // Reading the chat during a permission prompt must suppress delivery.
        let may_wait = if may_wait {
            let Some(wait) = before_showing(&mut cancelled) else { return; };
            wait
        } else { false };
        let mut notification = Notification::new(title).body(body).category("im.received").sound(native_sound(sound)).action("default", crate::i18n::gettext(locale, "Open").as_ref());
        if let Some(picture) = picture { notification = notification.image(picture); }
        let (events, mut responses) = tokio::sync::mpsc::unbounded_channel();
        let handle = match client.show_with(notification, move |event| { let _ = events.send(event); }) {
            Ok(handle) => handle,
            Err(error) => { log::debug!("native notification unavailable: {error}"); failed(); return; }
        };
        loop {
            tokio::select! {
                biased;
                stop = &mut cancelled, if may_wait => {
                    if stop != Ok(Stop::Release) { handle.close(); }
                    return;
                }
                response = responses.recv() => match response {
                    Some(Event::Shown) if may_wait => {},
                    Some(Event::Shown) => return,
                    Some(Event::Activated { activation_token }) => {
                        opened.lock().unwrap_or_else(|p| p.into_inner()).push(Click::new(target, activation_token));
                        wake();
                        return;
                    }
                    Some(Event::Failed(error)) => { log::debug!("native notification unavailable: {error}"); failed(); return; }
                    _ => return,
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    /// Notifications on macOS need the bundle's own identifier, or the
    /// system never asks for permission.
    #[test]
    fn the_macos_notification_identity_is_the_bundle_identifier() {
        let plist = include_str!("../packaging/macos/Info.plist");
        let key = "<key>CFBundleIdentifier</key>";
        let after = &plist[plist.find(key).expect("Info.plist names the bundle") + key.len()..];
        let value = after
            .trim_start()
            .strip_prefix("<string>")
            .and_then(|rest| rest.split_once("</string>"))
            .map(|(value, _)| value);
        assert_eq!(value, Some(super::MACOS_BUNDLE_ID));
        #[cfg(target_os = "macos")]
        assert_eq!(super::notification_app_id(), super::MACOS_BUNDLE_ID);
    }

    #[test]
    fn badge_description_agrees_with_the_count() {
        use crate::i18n::Locale;
        assert_eq!(
            super::badge_description(1, Locale::English),
            "1 unread message"
        );
        assert_eq!(
            super::badge_description(3, Locale::English),
            "3 unread messages"
        );
    }

    use super::*;
    use crate::model::AccountId;

    fn account(id: &str) -> AccountId {
        AccountId(id.into())
    }
    #[test]
    fn native_sound_preserves_system_sound_and_silence() {
        assert_eq!(
            native_sound(&NotificationSound::System),
            fastframe_notifications::Sound::Default
        );
        assert_eq!(
            native_sound(&NotificationSound::None),
            fastframe_notifications::Sound::Silent
        );
    }

    #[test]
    fn every_tone_renders_distinct_bounded_samples() {
        let mut rendered = Vec::new();
        for tone in NotificationTone::ALL {
            let samples = tone_samples(tone);
            assert!(!samples.is_empty(), "{tone:?} renders nothing");
            assert!(
                samples.len() <= TONE_RATE as usize * 2,
                "{tone:?} rings too long"
            );
            let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
            assert!(peak > 0.05, "{tone:?} is silent (peak {peak})");
            assert!(peak <= 0.9, "{tone:?} clips (peak {peak})");
            assert!(
                samples.iter().all(|s| s.is_finite()),
                "{tone:?} has non-finite samples"
            );
            // No two tones render the same sound.
            for other in &rendered {
                assert_ne!(&samples, other, "{tone:?} duplicates another tone");
            }
            rendered.push(samples);
            // A tone plays through We-App itself, never the banner.
            assert_eq!(sound_file(&NotificationSound::Tone(tone)), None);
            assert_eq!(
                native_sound(&NotificationSound::Tone(tone)),
                fastframe_notifications::Sound::Silent
            );
        }
        assert_eq!(rendered.len(), 13);
    }

    #[test]
    fn the_bundle_script_ships_every_built_in_sound() {
        let script = include_str!("../packaging/macos/bundle.sh");
        for sound in [NotificationSound::Receive, NotificationSound::Alert] {
            assert!(script.contains(sound_file(&sound).expect("bundled sound")));
        }
        assert_eq!(
            sound_file(&NotificationSound::Custom("/a.wav".into())),
            None
        );
    }

    #[test]
    fn the_windows_shortcut_uses_the_notification_identity() {
        let installer = include_str!("../packaging/windows/zapfast.iss");
        let shortcuts: Vec<_> = installer
            .lines()
            .filter(|line| {
                line.starts_with("Name: \"{autoprograms}")
                    || line.starts_with("Name: \"{autodesktop}")
            })
            .collect();
        assert_eq!(shortcuts.len(), 2);
        for shortcut in shortcuts {
            assert!(shortcut.contains("AppUserModelID: \"site.exoticstore.weapp\""));
        }
    }

    /// Answering a call takes back its own notification and leaves a
    /// message that arrived while it rang on the desktop.
    #[test]
    fn answering_a_call_leaves_its_chats_message_notifications_alone() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut message = notifications.register(&one, "a");
        let mut call = notifications.register(&one, &call_key("a"));
        notifications.clear_call(&one, "a");
        assert_eq!(call.try_recv(), Ok(Stop::Close));
        assert_eq!(
            message.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
    }

    #[test]
    fn reading_cancels_delivered_and_pending_notifications_for_only_that_chat() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut first = notifications.register(&one, "a");
        let mut second = notifications.register(&one, "a");
        let mut other = notifications.register(&one, "b");
        notifications.clear(&one, "a");
        assert_eq!(first.try_recv(), Ok(Stop::Close));
        assert_eq!(second.try_recv(), Ok(Stop::Close));
        assert_eq!(
            other.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        let mut next = notifications.register(&one, "a");
        assert_eq!(
            next.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        notifications.clear_all();
        assert!(other.try_recv().is_err());
        assert_eq!(
            next.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed)
        );
    }

    #[test]
    fn a_limited_chat_notifies_once_then_waits_ten_minutes() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, true));
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(1), true));
        // Refused messages do not push the end of the wait back.
        assert!(!notifications.allow(&one, "a", start + Duration::from_secs(599), true));
        assert!(notifications.allow(&one, "a", start + THROTTLE_WINDOW, true));
        assert!(!notifications.allow(&one, "a", start + THROTTLE_WINDOW, true));
    }

    #[test]
    fn a_notification_that_was_not_shown_does_not_start_the_wait() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, true));
        let undo = notifications.undo_throttle(&one, "a");
        undo();
        assert!(notifications.allow(&one, "a", start, true));

        // A wait that has since been replaced is left alone.
        let undo = notifications.undo_throttle(&one, "a");
        notifications.reset_throttle(&one, "a");
        let later = start + THROTTLE_WINDOW;
        assert!(notifications.allow(&one, "a", later, true));
        undo();
        assert!(!notifications.allow(&one, "a", later, true));
    }

    #[test]
    fn unlimited_chats_always_notify_and_leave_no_state() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, false));
        assert!(notifications.allow(&one, "a", start, false));
        assert!(notifications.throttle.lock().unwrap().is_empty());
    }

    #[test]
    fn opening_a_chat_lets_its_next_message_notify() {
        let notifications = Notifications::default();
        let one = account("1");
        let start = Instant::now();
        assert!(notifications.allow(&one, "a", start, true));
        assert!(notifications.allow(&one, "b", start, true));
        notifications.reset_throttle(&one, "a");
        assert!(notifications.allow(&one, "a", start, true));
        assert!(!notifications.allow(&one, "b", start, true));
    }

    #[test]
    fn the_wait_is_kept_per_account_and_chat() {
        let mut notifications = Notifications::default();
        let start = Instant::now();
        assert!(notifications.allow(&account("1"), "a", start, true));
        assert!(notifications.allow(&account("2"), "a", start, true));
        assert!(notifications.allow(&account("1"), "b", start, true));
        assert!(!notifications.allow(&account("1"), "a", start, true));
        notifications.clear_account(&account("1"));
        assert!(notifications.allow(&account("1"), "a", start, true));
        assert!(!notifications.allow(&account("2"), "a", start, true));
        // Locking the app closes notifications but keeps the waits.
        notifications.clear_all();
        assert!(!notifications.allow(&account("2"), "a", start, true));
    }

    #[test]
    fn expired_notifications_do_not_accumulate() {
        let mut notifications = Notifications::default();
        drop(notifications.register(&account("1"), "a"));
        let _next = notifications.register(&account("1"), "b");
        assert!(
            !notifications
                .pending
                .contains_key(&("1".into(), "a".into()))
        );
    }

    #[test]
    fn the_oldest_waiting_notification_is_released_without_closing_it() {
        use tokio::sync::oneshot::error::TryRecvError;
        let mut notifications = Notifications::default();
        let mut waiting: Vec<_> = (0..WAITING_LIMIT)
            .map(|index| notifications.register(&account("1"), &format!("chat {}", index % 3)))
            .collect();
        let mut newest = notifications.register(&account("1"), "chat 0");
        assert_eq!(waiting[0].try_recv(), Ok(Stop::Release));
        for later in &mut waiting[1..] {
            assert_eq!(later.try_recv(), Err(TryRecvError::Empty));
        }
        assert_eq!(newest.try_recv(), Err(TryRecvError::Empty));
        let count: usize = notifications.pending.values().map(Vec::len).sum();
        assert_eq!(count, WAITING_LIMIT);

        // Reading a chat still closes what is left of it.
        notifications.clear(&account("1"), "chat 0");
        assert_eq!(newest.try_recv(), Ok(Stop::Close));
        assert_eq!(waiting[3].try_recv(), Ok(Stop::Close));
        assert_eq!(waiting[1].try_recv(), Err(TryRecvError::Empty));
    }

    /// A burst past the limit releases notifications that have not appeared
    /// yet: they are still shown, only not waited on. A read chat's are not.
    #[test]
    fn a_notification_released_before_it_appears_is_still_shown() {
        let mut notifications = Notifications::default();
        let one = account("1");
        let mut first = notifications.register(&one, "a");
        let mut read = notifications.register(&one, "b");
        let _waiting: Vec<_> = (0..WAITING_LIMIT - 1)
            .map(|index| notifications.register(&one, &format!("chat {index}")))
            .collect();
        notifications.clear(&one, "b");
        assert_eq!(before_showing(&mut first), Some(false));
        assert_eq!(before_showing(&mut read), None);
        let mut fresh = notifications.register(&one, "c");
        assert_eq!(before_showing(&mut fresh), Some(true));
    }

    #[test]
    fn finished_notifications_do_not_count_against_the_limit() {
        let mut notifications = Notifications::default();
        for index in 0..WAITING_LIMIT * 2 {
            drop(notifications.register(&account("1"), &format!("chat {index}")));
        }
        let mut waiting: Vec<_> = (0..WAITING_LIMIT)
            .map(|index| notifications.register(&account("1"), &format!("chat {index}")))
            .collect();
        for receiver in &mut waiting {
            assert_eq!(
                receiver.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            );
        }
    }

    /// Shows a test notification with an optional cached picture:
    /// `cargo test --all-features shows_one -- --ignored --nocapture`.
    #[test]
    #[ignore = "shows a real notification"]
    fn shows_one_on_this_desktop() {
        let picture = std::fs::read_dir(crate::paths::AppDirs::discover().avatar_cache_dir())
            .ok()
            .and_then(|entries| entries.flatten().map(|entry| entry.path()).next());
        let mut notifications = Notifications::default();
        notifications.show(
            crate::i18n::Locale::default(),
            "Ada Lovelace".into(),
            "A test from We-App, with a picture".into(),
            picture,
            NotificationSound::System,
            NotificationTarget {
                account: crate::model::AccountId::first(),
                chat: "test".into(),
                message: Some("test-message".into()),
            },
            Default::default(),
            || {},
            false,
        );
        std::thread::sleep(std::time::Duration::from_secs(2));
    }

    #[test]
    fn a_click_carries_its_activation_token_without_showing_it() {
        let target = NotificationTarget {
            account: crate::model::AccountId::first(),
            chat: "1@s.whatsapp.net".into(),
            message: Some("m1".into()),
        };
        let click = Click::new(target.clone(), Some("gnome-shell/We-App/42".into()));
        assert_eq!(click.target, target);
        assert_eq!(
            click.activation,
            Some(ActivationToken::new("gnome-shell/We-App/42".into()))
        );
        assert!(
            !format!("{click:?}").contains("gnome-shell"),
            "the token is never logged"
        );
        assert_eq!(
            Click::new(target.clone(), Some(String::new())).activation,
            None
        );
        assert_eq!(Click::from(target).activation, None);
    }

    #[test]
    fn reading_one_account_leaves_the_same_chat_on_another() {
        let mut notifications = Notifications::default();
        let first = account("1");
        let second = account("2");
        let mut theirs = notifications.register(&second, "shared");
        notifications.clear(&first, "shared");
        assert_eq!(
            theirs.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        );
        notifications.clear(&second, "shared");
        assert_eq!(theirs.try_recv(), Ok(Stop::Close));
    }

    #[test]
    fn a_hidden_notification_says_new_message_in_every_language() {
        use crate::i18n::Locale;
        for (locale, body) in [
            (Locale::English, "New message"),
            (Locale::PortugueseBrazil, "Nova mensagem"),
            (Locale::PortuguesePortugal, "Nova mensagem"),
            (Locale::German, "Neue Nachricht"),
            (Locale::Spanish, "Mensaje nuevo"),
            (Locale::Italian, "Nuovo messaggio"),
            (Locale::French, "Nouveau message"),
            (Locale::Russian, "Новое сообщение"),
            (Locale::ChineseSimplified, "新消息"),
            (Locale::ChineseTraditional, "新訊息"),
            (Locale::Turkish, "Yeni mesaj"),
            (Locale::Indonesian, "Pesan baru"),
        ] {
            assert_eq!(locked_lines(locale).1, body, "{locale:?}");
        }
    }

    #[test]
    fn a_group_names_the_sender_and_a_chat_does_not() {
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "Rust Berlin",
                true,
                "Mira",
                "Save me a seat",
                None,
            ),
            ("Rust Berlin".to_owned(), "Mira: Save me a seat".to_owned())
        );
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "Ada Lovelace",
                false,
                "Ada Lovelace",
                "Photo",
                Some("Work"),
            )
            .0,
            "Ada Lovelace · Work"
        );
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "Ada Lovelace",
                false,
                "Ada Lovelace",
                "Photo",
                None,
            ),
            ("Ada Lovelace".to_owned(), "Photo".to_owned())
        );
    }

    /// A mention reads apart from an ordinary group message: "@" on the
    /// title, and who mentioned us ahead of the message.
    #[test]
    fn a_mention_notification_says_who_mentioned_us() {
        assert_eq!(
            mention_lines(
                crate::i18n::Locale::default(),
                "Keluarga",
                "Mira",
                "besok jadi?",
                None,
            ),
            (
                "@ Keluarga".to_owned(),
                "Mira mentioned you: besok jadi?".to_owned()
            )
        );
        assert_eq!(
            mention_lines(
                crate::i18n::Locale::default(),
                "{account}",
                "{summary}",
                "halo",
                Some("Work"),
            ),
            (
                "@ {account} · Work".to_owned(),
                "{summary} mentioned you: halo".to_owned()
            )
        );
    }

    /// The privacy levels take the message, then the names, away; a
    /// mention keeps its "@" and its wording while anyone is named.
    #[test]
    fn toast_privacy_hides_the_message_then_the_names() {
        use crate::settings::ToastPrivacy;
        let locale = crate::i18n::Locale::default();
        let at = |privacy, mentioned| {
            toast_lines(
                locale,
                privacy,
                "Keluarga",
                true,
                "Mira",
                "besok jadi?",
                None,
                mentioned,
            )
        };
        assert_eq!(
            at(ToastPrivacy::Full, true),
            (
                "@ Keluarga".to_owned(),
                "Mira mentioned you: besok jadi?".to_owned()
            )
        );
        assert_eq!(
            at(ToastPrivacy::Full, false),
            ("Keluarga".to_owned(), "Mira: besok jadi?".to_owned())
        );
        assert_eq!(
            at(ToastPrivacy::HideMessage, true),
            ("@ Keluarga".to_owned(), "Mira mentioned you".to_owned())
        );
        assert_eq!(
            at(ToastPrivacy::HideMessage, false),
            ("Keluarga".to_owned(), "Mira".to_owned())
        );
        assert_eq!(
            at(ToastPrivacy::HideAll, true),
            ("We-App".to_owned(), "New message".to_owned())
        );
        // The Indonesian catalog carries the new words.
        let id = crate::i18n::Locale::Indonesian;
        assert_eq!(
            crate::settings::ToastPosition::TopCenter.label(id),
            "Tengah atas"
        );
        assert_eq!(ToastPrivacy::HideMessage.label(id), "Tampilkan nama saja");
        assert_eq!(
            toast_lines(
                id,
                ToastPrivacy::HideMessage,
                "Keluarga",
                true,
                "Mira",
                "x",
                None,
                true
            )
            .1,
            "Mira menyebut kamu"
        );
        // A direct chat hiding its message still names the sender in the
        // title, and says no more than that a message arrived.
        assert_eq!(
            toast_lines(
                locale,
                ToastPrivacy::HideMessage,
                "Ada",
                false,
                "Ada",
                "hello",
                None,
                false,
            ),
            ("Ada".to_owned(), "New message".to_owned())
        );
    }

    /// A name is put in as it is, even when it reads like a placeholder of
    /// the text around it.
    #[test]
    fn a_name_that_reads_like_a_placeholder_is_put_in_as_it_is() {
        assert_eq!(
            lines(
                crate::i18n::Locale::default(),
                "{account}",
                true,
                "{summary}",
                "Hello",
                Some("Work"),
            ),
            ("{account} · Work".to_owned(), "{summary}: Hello".to_owned())
        );
    }
}
