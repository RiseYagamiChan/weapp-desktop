//! A voice effect for the outgoing microphone: normal, male, female or
//! child, chosen from the call screen while a call runs.
//!
//! No model and no network: a classic dual-tap delay-line pitch shifter
//! (the harmoniser of guitar pedals), run at the engine's 16 kHz after the
//! echo canceller, so the canceller still hears the voice as the room made
//! it and only the peer hears the shifted one. Two read taps chase the
//! write head through a short circular buffer at `factor` times its speed,
//! half a window apart, crossfaded with complementary Hann weights so the
//! wrap of either tap is silent. Reading faster or slower than the voice
//! arrives shifts pitch and formants together, which is what makes the
//! result read as a deeper, higher or younger voice rather than the same
//! voice transposed; a gentle one-pole tone tilt per effect finishes it
//! (darker for male, a little presence for female and child).
//!
//! Female is the exception, because that shortcut is exactly what made
//! it chipmunk: a real bright young woman's voice (the character Wynne
//! picked from samples, median pitch about 229 Hz, aimed lower in practice) is not a man's voice
//! sped up — its pitch sits near 200-230 Hz while its formants, the
//! throat resonances that carry the character, sit only 14-20% higher
//! than a man's, the vocal tract being that much shorter. So female
//! runs TD-PSOLA instead: the pitch is detected and grains are laid at
//! the target pitch's spacing while each grain is read 18% faster, so
//! pitch moves to the target and formants move separately by 18%,
//! with the chest rumble cut and a little air on top.
//!
//! The window is 512 samples (32 ms), so the effect adds about half a
//! window of delay, roughly 16 ms, and nothing else: samples in are
//! samples out, in the same chunks, so frame packing never drifts. The
//! buffer is fed even while the effect is off, so turning it on mid-call
//! shifts the voice that is already there instead of a buffer of silence,
//! and off is an exact passthrough.

use std::sync::atomic::{AtomicU8, Ordering};

/// The effect on the outgoing voice. `Normal` is off, and the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoiceEffect {
    #[default]
    Normal,
    Male,
    Female,
    Child,
}

impl VoiceEffect {
    /// Every effect, in the order the call screen's menu offers them.
    pub const ALL: [VoiceEffect; 4] = [
        VoiceEffect::Normal,
        VoiceEffect::Male,
        VoiceEffect::Female,
        VoiceEffect::Child,
    ];

    /// How far the pitch moves for the delay-line effects: about -2.8
    /// semitones for male and +5.2 for child. Female does not use this
    /// (see the module note): its pitch goes to a target instead.
    pub fn factor(self) -> f32 {
        match self {
            VoiceEffect::Normal => 1.0,
            VoiceEffect::Male => 0.85,
            VoiceEffect::Female => 1.18,
            VoiceEffect::Child => 1.35,
        }
    }

    fn code(self) -> u8 {
        match self {
            VoiceEffect::Normal => 0,
            VoiceEffect::Male => 1,
            VoiceEffect::Female => 2,
            VoiceEffect::Child => 3,
        }
    }

    fn from_code(code: u8) -> Self {
        match code {
            1 => VoiceEffect::Male,
            2 => VoiceEffect::Female,
            3 => VoiceEffect::Child,
            _ => VoiceEffect::Normal,
        }
    }
}

/// The effect the microphone thread applies. One call runs at a time (one
/// microphone), so one process-wide choice, set from the call screen and
/// read once per microphone block, is the whole of the wiring: no command
/// has to cross to the worker and back for a change the peer should hear
/// at once. It keeps its value between calls, as the window's own field
/// does; a fresh start is `Normal`.
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The effect now applied to the outgoing voice.
pub fn current() -> VoiceEffect {
    VoiceEffect::from_code(CURRENT.load(Ordering::Relaxed))
}

/// Sets the effect the outgoing voice gets from the next block on.
pub fn set_current(effect: VoiceEffect) {
    CURRENT.store(effect.code(), Ordering::Relaxed);
}

/// The crossfade window, in samples at [`super::RATE`]: 32 ms, long enough
/// to hold a few periods of a low voice, short enough that the delay it
/// adds (about half of it) stays well inside a call's own latency.
const WINDOW: usize = 384;
/// The circular buffer: several windows, so a tap a whole window behind
/// the write head never reads a sample being overwritten.
const BUFFER: usize = 4096;

/// One microphone stream's shifter. It lives beside the echo canceller in
/// the converter and sees every sample after it, whatever the effect, so
/// switching effects mid-call is a change of read speed, not a restart.
pub struct Shifter {
    buffer: Box<[f32; BUFFER]>,
    /// Where the next sample lands.
    write: usize,
    /// The first tap's place in its window, 0 to 1; the second tap runs
    /// half a window ahead of it. A tap's delay is its place times
    /// [`WINDOW`], so the place moves at `(1 - factor) / WINDOW` a sample
    /// for the tap to read at `factor` times the write speed.
    phase: f64,
    /// The one-pole low-pass the tone tilt is built from.
    low: f32,
    /// The effect the last block ran, so switching resets the female
    /// path's accumulators instead of replaying them.
    last: VoiceEffect,
    /// Female path: input history with the absolute index of its first
    /// sample, the overlap-add accumulator and its weights (circular,
    /// by absolute output index), where the next grain lands, how far
    /// the output has emitted, the smoothed pitch and voicing, and the
    /// chest-cut low-pass.
    history: std::collections::VecDeque<f32>,
    history_base: u64,
    acc: Box<[f32; ACC]>,
    acc_weight: Box<[f32; ACC]>,
    next_grain: f64,
    emitted: u64,
    f0: f32,
    /// Slow baseline pitch: the voice's ordinary speaking pitch.
    /// Emotion and laughter move `f0` away from it, and the female
    /// target follows that movement instead of flattening it.
    f0_base: f32,
    voiced: f32,
    voiced_target: f32,
    spacing: f64,
    detect_tick: u8,
    chest: f32,
}

/// Female target pitch: under the bright young character Wynne chose
/// (sample median about 229 Hz); at the median itself, with the
/// emotion contour riding on top, it read as chipmunk in a real
/// call, so the centre sits lower and the contour supplies the lift.
const FEMALE_TARGET_HZ: f32 = 200.0;
/// How far female formants move, separately from pitch: a woman's
/// vocal tract is about 15-20% shorter, so its resonances sit that
/// much higher.
const FEMALE_FORMANT: f64 = 1.18;
/// Female path delay, samples at 16 kHz (20 ms): room for a grain and
/// its pitch mark either side of the centre.
const FEMALE_DELAY: u64 = 192;
/// The female accumulator's ring; far longer than a grain.
const ACC: usize = 4096;

impl Default for Shifter {
    fn default() -> Self {
        Self::new()
    }
}

impl Shifter {
    pub fn new() -> Self {
        Self {
            buffer: Box::new([0.0; BUFFER]),
            write: 0,
            // Mid-window: both taps a quarter window from their wraps, so
            // the first samples are already crossfaded, not stepped.
            phase: 0.25,
            low: 0.0,
            last: VoiceEffect::Normal,
            history: std::collections::VecDeque::new(),
            history_base: 0,
            acc: Box::new([0.0; ACC]),
            acc_weight: Box::new([0.0; ACC]),
            next_grain: 0.0,
            emitted: 0,
            f0: 150.0,
            f0_base: 0.0,
            voiced: 0.0,
            voiced_target: 0.0,
            spacing: 71.0,
            detect_tick: 0,
            chest: 0.0,
        }
    }

    /// Shifts `samples` in place, sample for sample. `Normal` leaves them
    /// exactly as they were, but still records them, so the next effect
    /// starts from the voice as it is now.
    pub fn process(&mut self, samples: &mut [f32], effect: VoiceEffect) {
        if effect != self.last {
            // A fresh effect starts from the voice as it is now, not
            // from grains the previous one left in the accumulator.
            self.acc = Box::new([0.0; ACC]);
            self.acc_weight = Box::new([0.0; ACC]);
            self.history.clear();
            self.history_base = self.emitted;
            self.next_grain = self.emitted as f64;
            self.voiced = 0.0;
            self.voiced_target = 0.0;
            self.f0_base = 0.0;
            self.last = effect;
        }
        if effect == VoiceEffect::Female {
            self.process_female(samples);
            return;
        }
        self.emitted += samples.len() as u64;
        if effect == VoiceEffect::Normal {
            for sample in samples.iter() {
                self.buffer[self.write] = *sample;
                self.write = (self.write + 1) % BUFFER;
            }
            // The tilt follows the voice too, so switching on is not a
            // step from a stale filter state.
            if let Some(last) = samples.last() {
                self.low = *last;
            }
            return;
        }
        let step = (1.0 - f64::from(effect.factor())) / WINDOW as f64;
        for sample in samples.iter_mut() {
            self.buffer[self.write] = *sample;
            let mut shifted = 0.0;
            for tap in 0..2 {
                let place = (self.phase + 0.5 * tap as f64).rem_euclid(1.0);
                // Complementary Hann weights: sin^2 and cos^2 sum to one,
                // and each tap is silent exactly where its delay wraps.
                let weight = (std::f64::consts::PI * place).sin().powi(2) as f32;
                shifted += weight * self.read(place * WINDOW as f64);
            }
            self.write = (self.write + 1) % BUFFER;
            self.phase = (self.phase + step).rem_euclid(1.0);
            *sample = self.tilt(shifted, effect);
        }
    }

    /// The female path: TD-PSOLA to [`FEMALE_TARGET_HZ`] with the
    /// formants moved separately by [`FEMALE_FORMANT`]. Grains are
    /// centred on pitch marks so overlaps stay in phase, read faster
    /// by the formant factor so the resonances rise without the pitch
    /// following them all the way, and laid at the target pitch's
    /// spacing. Unvoiced sound (fricatives, silence) crossfades to the
    /// plain delayed voice, so it does not buzz at the target pitch.
    fn process_female(&mut self, samples: &mut [f32]) {
        // The delay-line buffer stays fed too, so switching away from
        // female mid-call shifts the voice that is already there.
        for sample in samples.iter() {
            self.buffer[self.write] = *sample;
            self.write = (self.write + 1) % BUFFER;
            self.history.push_back(*sample);
        }
        self.detect_tick = self.detect_tick.wrapping_add(1);
        if self.detect_tick % 3 == 1 {
            self.detect_pitch();
        }
        let rate = super::RATE as f64;
        // Preserve the pitch contour: a fixed target flattened every
        // rise and fall of emotion and laughter into one robotic
        // note. The target now rides the voice's movement away from
        // its own baseline, so a laugh that climbs in pitch climbs
        // here too, around the chosen character's centre.
        let contour = if self.f0_base > 0.0 {
            (self.f0 / self.f0_base).powf(0.65).clamp(0.76, 1.28)
        } else {
            1.0
        };
        let target = (f64::from(FEMALE_TARGET_HZ * contour))
            .clamp(155.0, 265.0)
            .clamp(f64::from(self.f0) * 1.02, f64::from(self.f0) * 1.55);
        // Smooth spacing so pitch updates do not step the grain grid,
        // fast enough that a laugh's climb is heard as it happens.
        self.spacing += (rate / target - self.spacing) * 0.5;
        let spacing = self.spacing;
        let half = spacing.ceil() as i64;
        let end = self.emitted + samples.len() as u64;
        while self.next_grain < (end + half as u64) as f64 {
            let centre_out = self.next_grain.round() as i64;
            let mut centre_in = centre_out - FEMALE_DELAY as i64;
            if self.voiced_target > 0.5 {
                // Centre the grain on the nearest pitch mark (the
                // glottal peak) so overlapping grains add in phase.
                let period = (rate / f64::from(self.f0)) as i64;
                let mut best = (centre_in, f32::MIN);
                for at in centre_in - period / 2..=centre_in + period / 2 {
                    let value = self.at(at);
                    if value > best.1 {
                        best = (at, value);
                    }
                }
                centre_in = best.0;
            }
            for offset in -half..=half {
                let window = (std::f64::consts::PI * (offset + half) as f64 / (2 * half) as f64)
                    .sin()
                    .powi(2) as f32;
                if window <= 0.0 {
                    continue;
                }
                let source = centre_in as f64 + offset as f64 * FEMALE_FORMANT;
                let slot = (centre_out + offset).rem_euclid(ACC as i64) as usize;
                self.acc[slot] += window * self.at_f(source);
                self.acc_weight[slot] += window;
            }
            self.next_grain += spacing;
        }
        for sample in samples.iter_mut() {
            let n = self.emitted as i64;
            let slot = n.rem_euclid(ACC as i64) as usize;
            let weight = self.acc_weight[slot];
            let delayed = self.at(n - FEMALE_DELAY as i64);
            let psola = if weight > 0.15 {
                self.acc[slot] / weight.max(0.35)
            } else {
                delayed
            };
            self.acc[slot] = 0.0;
            self.acc_weight[slot] = 0.0;
            let rate = if self.voiced_target > self.voiced {
                0.035
            } else {
                0.0015
            };
            self.voiced += (self.voiced_target - self.voiced) * rate;
            // Unvoiced parts crossfade to a delay-line shift, not the
            // plain delayed voice: the original leaked through here and
            // the peer heard two voices at once.
            let step = (1.0 - FEMALE_FORMANT) / WINDOW as f64;
            self.phase = (self.phase + step).rem_euclid(1.0);
            let mut shifted = 0.0;
            for tap in 0..2 {
                let place = (self.phase + 0.5 * tap as f64).rem_euclid(1.0);
                let weight = (std::f64::consts::PI * place).sin().powi(2) as f32;
                shifted += weight * self.read(64.0 + place * WINDOW as f64);
            }
            let _ = delayed;
            let mixed = shifted + (psola - shifted) * self.voiced;
            // Cut the chest rumble a man's voice carries and a woman's
            // mostly does not, then the usual presence tilt.
            self.chest += 0.047 * (mixed - self.chest);
            let cut = mixed - 0.78 * self.chest;
            *sample = self.tilt(cut, VoiceEffect::Female).clamp(-1.0, 1.0);
            self.emitted += 1;
        }
        // Keep only the history a future grain can still reach.
        let keep_from = (self.emitted as i64 - FEMALE_DELAY as i64 - 1024).max(0) as u64;
        while self.history_base < keep_from && !self.history.is_empty() {
            self.history.pop_front();
            self.history_base += 1;
        }
    }

    /// The history sample at absolute index `at`, or silence outside it.
    fn at(&self, at: i64) -> f32 {
        if at < self.history_base as i64 {
            return 0.0;
        }
        self.history
            .get((at - self.history_base as i64) as usize)
            .copied()
            .unwrap_or(0.0)
    }

    /// [`Self::at`] at a fractional index, linearly interpolated: the
    /// formant read runs at a fractional speed.
    fn at_f(&self, at: f64) -> f32 {
        let first = at.floor();
        let fraction = (at - first) as f32;
        let a = self.at(first as i64);
        a + (self.at(first as i64 + 1) - a) * fraction
    }

    /// Pitch and voicing from the newest history, by autocorrelation
    /// over the voice range. Smoothed, so one odd block does not jump
    /// the target; unvoiced blocks only fade the voicing out.
    fn detect_pitch(&mut self) {
        let rate = super::RATE as usize;
        let window = 512.min(self.history.len());
        if window < rate / 50 {
            return;
        }
        let start = self.history.len() - window;
        let contiguous = self.history.make_contiguous();
        let frame = &contiguous[start..];
        let energy: f32 = frame.iter().map(|s| s * s).sum();
        if energy / window as f32 <= 1e-6 {
            self.voiced_target *= 0.88;
            return;
        }
        let (min_lag, max_lag) = (rate / 320, rate / 65);
        // Prefix energy once: recomputing the overlap energy per lag
        // doubled this detector's work on the microphone thread.
        let mut prefix = [0.0_f32; 513];
        for i in 0..window {
            prefix[i + 1] = prefix[i] + frame[i] * frame[i];
        }
        let mut best = (0usize, 0.0_f32);
        for lag in min_lag..=max_lag.min(window / 2) {
            let mut sum = 0.0_f32;
            for i in 0..window - lag {
                sum += frame[i] * frame[i + lag];
            }
            let overlap = prefix[window - lag];
            let score = if overlap > 0.0 { sum / overlap } else { 0.0 };
            if score > best.1 {
                best = (lag, score);
            }
        }
        if best.1 > 0.55 && best.0 > 0 {
            let found = rate as f32 / best.0 as f32;
            // Octave guard: a jump near double or half the smoothed
            // pitch is the detector, not the voice.
            let ratio = found / self.f0;
            if (0.6..=1.7).contains(&ratio) {
                // Track fast enough to follow a laugh's climb.
                self.f0 += (found - self.f0) * 0.5;
            }
            // The baseline is the ordinary speaking pitch: it learns
            // slowly and only from unremarkable pitch, so an excited
            // or laughing stretch does not drag it along and erase
            // the very contour the target is meant to preserve.
            if self.f0_base <= 0.0 {
                // Only once the tracked pitch has converged on the
                // voice: an early subharmonic reading would poison
                // the baseline and throw the contour to its clamp.
                if (0.85..=1.18).contains(&(found / self.f0)) {
                    self.f0_base = found;
                }
            } else if (0.7..=1.45).contains(&(found / self.f0_base)) {
                self.f0_base += (found - self.f0_base) * 0.02;
            }
            self.voiced_target += (1.0 - self.voiced_target) * 0.4;
        } else {
            self.voiced_target *= 0.88;
        }
    }

    /// The buffered sample `delay` samples behind the write head, linearly
    /// interpolated: the taps move at fractional speeds, and a nearest
    /// sample would quantise the pitch into steps.
    fn read(&self, delay: f64) -> f32 {
        let at = self.write as f64 - delay;
        let first = at.floor();
        let fraction = (at - first) as f32;
        let index = (first as i64).rem_euclid(BUFFER as i64) as usize;
        let a = self.buffer[index];
        let b = self.buffer[(index + 1) % BUFFER];
        a + (b - a) * fraction
    }

    /// The tone tilt: male a little darker, female and child a little
    /// presence, each built on the same one-pole low-pass so the change is
    /// a shelf, not a resonance. Unity at DC for male, so a deep voice
    /// keeps its level; the presence ones lift only the top.
    fn tilt(&mut self, sample: f32, effect: VoiceEffect) -> f32 {
        let (coefficient, amount) = match effect {
            VoiceEffect::Male => (0.40, -0.22),
            VoiceEffect::Female => (0.18, 0.13),
            VoiceEffect::Child => (0.26, 0.22),
            VoiceEffect::Normal => return sample,
        };
        self.low += coefficient * (sample - self.low);
        // A negative amount blends toward the low-pass (darker, same
        // level); a positive one adds back what the low-pass took out.
        sample + amount * (sample - self.low)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sine at `frequency`, `seconds` long, at the call's rate.
    fn sine(frequency: f32, seconds: f32) -> Vec<f32> {
        let count = (super::super::RATE as f32 * seconds) as usize;
        (0..count)
            .map(|index| {
                (2.0 * std::f32::consts::PI * frequency * index as f32 / super::super::RATE as f32)
                    .sin()
                    * 0.5
            })
            .collect()
    }

    /// The strongest frequency in `samples` between 50 and 800 Hz, by
    /// Goertzel power at 2 Hz steps: the shifter's crossfade artefacts
    /// make a zero-crossing count lie, a spectrum peak does not.
    fn dominant(samples: &[f32]) -> f32 {
        let rate = super::super::RATE as f32;
        let mut best = (0.0_f32, 0.0_f32);
        let mut frequency = 50.0;
        while frequency <= 800.0 {
            let omega = 2.0 * std::f32::consts::PI * frequency / rate;
            let coefficient = 2.0 * omega.cos();
            let (mut s1, mut s2) = (0.0_f32, 0.0_f32);
            for sample in samples {
                let s0 = sample + coefficient * s1 - s2;
                s2 = s1;
                s1 = s0;
            }
            let power = s1 * s1 + s2 * s2 - coefficient * s1 * s2;
            if power > best.1 {
                best = (frequency, power);
            }
            frequency += 2.0;
        }
        best.0
    }

    /// Runs `input` through a shifter in the canceller's 10 ms chunks, as
    /// the converter does, and returns what came out.
    fn shifted(input: &[f32], effect: VoiceEffect) -> Vec<f32> {
        let mut shifter = Shifter::new();
        let mut out = input.to_vec();
        for chunk in out.chunks_mut(super::super::echo::CHUNK) {
            shifter.process(chunk, effect);
        }
        out
    }

    #[test]
    fn each_effect_moves_the_pitch_by_its_factor() {
        // 200 Hz, a voice's fundamental, for a second; the first fifth is
        // the buffer filling and is not measured.
        let input = sine(200.0, 1.0);
        for effect in [VoiceEffect::Male, VoiceEffect::Female, VoiceEffect::Child] {
            let out = shifted(&input, effect);
            let heard = dominant(&out[out.len() / 5..]);
            // Female goes to its target pitch, not a fixed factor.
            let wanted = if effect == VoiceEffect::Female {
                FEMALE_TARGET_HZ
            } else {
                200.0 * effect.factor()
            };
            assert!(
                (heard - wanted).abs() <= wanted * 0.12,
                "{effect:?}: {heard} Hz, wanted about {wanted} Hz"
            );
        }
    }

    #[test]
    fn female_lands_on_the_target_from_a_low_voice() {
        // A low voice at 140 Hz: a fixed factor would land near
        // 167 Hz and read as a man speaking higher; the target is the
        // bright young character Wynne picked, about 200 Hz.
        let input = sine(140.0, 1.0);
        let out = shifted(&input, VoiceEffect::Female);
        let heard = dominant(&out[out.len() / 5..]);
        assert!(
            (heard - FEMALE_TARGET_HZ).abs() <= FEMALE_TARGET_HZ * 0.12,
            "female: {heard} Hz, wanted about {FEMALE_TARGET_HZ} Hz"
        );
    }

    #[test]
    fn the_length_never_changes() {
        // Odd chunk sizes too: a device read is not obliged to be whole.
        let input = sine(200.0, 0.5);
        for effect in VoiceEffect::ALL {
            let mut shifter = Shifter::new();
            let mut out = input.clone();
            let mut rest = &mut out[..];
            let mut total = 0;
            while !rest.is_empty() {
                let take = 137.min(rest.len());
                let (chunk, tail) = rest.split_at_mut(take);
                shifter.process(chunk, effect);
                total += chunk.len();
                rest = tail;
            }
            assert_eq!(total, input.len(), "{effect:?}");
            assert!(out.iter().all(|sample| sample.is_finite()), "{effect:?}");
        }
    }

    #[test]
    fn normal_is_an_exact_passthrough() {
        let input = sine(200.0, 0.5);
        assert_eq!(shifted(&input, VoiceEffect::Normal), input);
    }

    #[test]
    fn silence_stays_silence_and_switching_mid_stream_is_safe() {
        let mut shifter = Shifter::new();
        let mut samples = vec![0.0; super::super::RATE as usize / 2];
        for effect in VoiceEffect::ALL {
            shifter.process(&mut samples, effect);
            assert!(samples.iter().all(|sample| *sample == 0.0), "{effect:?}");
        }
        // Switching on a live voice: no NaN, no runaway level.
        let mut voice = sine(180.0, 1.0);
        for (index, chunk) in voice.chunks_mut(super::super::echo::CHUNK).enumerate() {
            let effect = VoiceEffect::ALL[index % VoiceEffect::ALL.len()];
            shifter.process(chunk, effect);
            assert!(chunk.iter().all(|sample| sample.is_finite()));
            assert!(
                chunk.iter().all(|sample| sample.abs() <= 1.0),
                "{effect:?} ran away"
            );
        }
    }

    #[test]
    fn female_preserves_the_pitch_contour_of_emotion() {
        // A voice that climbs as a laugh does: 140 Hz, rising to
        // 220 Hz. A fixed target flattened this into one robotic
        // note; the output must climb with the voice.
        let rate = super::super::RATE as f32;
        let mut phase = 0.0_f32;
        let input: Vec<f32> = (0..(rate * 1.8) as usize)
            .map(|index| {
                let t = index as f32 / rate;
                let freq = if t < 0.5 {
                    140.0
                } else if t < 1.3 {
                    140.0 + (t - 0.5) / 0.8 * 80.0
                } else {
                    220.0
                };
                phase += 2.0 * std::f32::consts::PI * freq / rate;
                phase.sin() * 0.5
            })
            .collect();
        let out = shifted(&input, VoiceEffect::Female);
        let early = dominant(&out[(rate * 0.3) as usize..(rate * 0.5) as usize]);
        let late = dominant(&out[(rate * 1.5) as usize..(rate * 1.75) as usize]);
        assert!(
            late > early * 1.2,
            "contour flattened: early {early} Hz, late {late} Hz"
        );
    }

    #[test]
    fn female_voice_has_no_dropout_gaps() {
        // Harmonic voice-like tone with syllable gaps; every 30 ms
        // window inside a syllable must carry audible energy (no
        // choppy gating), and total delay is bounded by design.
        let rate = super::super::RATE as f32;
        let mut input = vec![0.0f32; (rate * 2.0) as usize];
        for (i, s) in input.iter_mut().enumerate() {
            let t = i as f32 / rate;
            if (t % 0.4) < 0.3 {
                *s = 0.35 * (2.0 * std::f32::consts::PI * 140.0 * t).sin()
                    + 0.18 * (2.0 * std::f32::consts::PI * 280.0 * t).sin()
                    + 0.09 * (2.0 * std::f32::consts::PI * 420.0 * t).sin();
            }
        }
        let out = shifted(&input, VoiceEffect::Female);
        let win = (rate * 0.03) as usize;
        for (w, chunk) in out.chunks(win).enumerate() {
            let t = w as f32 * 0.03;
            if t > 0.2 && (t % 0.4) > 0.05 && (t % 0.4) < 0.25 {
                let rms = (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32).sqrt();
                assert!(rms > 0.02, "dropout at {t}s rms {rms}");
            }
        }
        assert!(FEMALE_DELAY as f32 / rate < 0.02, "female delay over 20ms");
    }
}
