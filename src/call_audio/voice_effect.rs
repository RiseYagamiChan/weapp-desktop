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

    /// How far the pitch moves: about -2.8 semitones for male, +3.0 for
    /// female and +5.2 for child. The shifts stay inside the range a
    /// real voice of that kind sits from another, because pitch and
    /// formants travel together here: past it the result stops sounding
    /// like a person and starts sounding like a cartoon (a female voice
    /// at +4.5 semitones read as chipmunk, not as a soft woman's voice).
    pub fn factor(self) -> f32 {
        match self {
            VoiceEffect::Normal => 1.0,
            VoiceEffect::Male => 0.85,
            VoiceEffect::Female => 1.19,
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
const WINDOW: usize = 512;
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
}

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
        }
    }

    /// Shifts `samples` in place, sample for sample. `Normal` leaves them
    /// exactly as they were, but still records them, so the next effect
    /// starts from the voice as it is now.
    pub fn process(&mut self, samples: &mut [f32], effect: VoiceEffect) {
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
            VoiceEffect::Female => (0.22, 0.16),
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
            let wanted = 200.0 * effect.factor();
            assert!(
                (heard - wanted).abs() <= wanted * 0.12,
                "{effect:?}: {heard} Hz, wanted about {wanted} Hz"
            );
        }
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
}
