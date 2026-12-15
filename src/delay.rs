//! The delay: a plain stereo echo, each side its own delay line with
//! feedback, the two sides apart.
//!
//! - **Time** is how long until each repeat. Its parameter glides, and the
//!   line is read between samples, so moving it bends the repeats' pitch
//!   like a tape echo instead of clicking.
//! - **Feedback** is how much of each repeat comes round again: 0 is one
//!   repeat, and it stops short of 1, so the repeats always die away.
//! - **Tone** filters every repeat, inside the loop, so each one is darker
//!   (below 0, a one-pole low pass falling to [`TONE_HZ`] at −1) or thinner
//!   (above 0, a one-pole high pass rising to [`TONE_HZ`] at 1) than the
//!   one before. At 0 the repeats pass unfiltered.
//!
//! The lines are sized when it is made, for [`MAX_TIME_SECONDS`] at the
//! sample rate; nothing allocates after that.

use crate::effects::{flush, one_pole_coefficient, DelaySettings, Line, FLUSH};

/// The longest delay time, in seconds: Delay Time's top.
pub const MAX_TIME_SECONDS: f32 = 1.0;
/// Where Tone's filters have their corners at either end of its range.
pub const TONE_HZ: f32 = 1_000.0;

pub struct Delay {
    lines: [Line; 2],
    /// Each side's low-pass and high-pass states, for Tone.
    low: [f32; 2],
    high: [f32; 2],
    /// Tone's low-pass coefficient (1 passes everything) and high-pass
    /// coefficient (0 passes everything), as last worked out.
    low_c: f32,
    high_c: f32,
}

impl Delay {
    /// Both lines, sized for [`MAX_TIME_SECONDS`] at `sample_rate`.
    /// Allocates.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn new(sample_rate: f32) -> Self {
        let longest = (MAX_TIME_SECONDS * sample_rate).ceil() as usize + 2;
        Self {
            lines: [Line::new(longest), Line::new(longest)],
            low: [0.0; 2],
            high: [0.0; 2],
            low_c: 1.0,
            high_c: 0.0,
        }
    }

    /// Back to silence.
    pub fn clear(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        self.low = [0.0; 2];
        self.high = [0.0; 2];
    }

    /// Works out Tone's filters for `settings`. Below 0, the low pass's
    /// corner falls from far above the audio band (at 0) to [`TONE_HZ`] at
    /// −1; above 0, the high pass's corner rises from 0 Hz to [`TONE_HZ`] at
    /// 1. The square makes the middle of each half gentle.
    pub fn refresh(&mut self, settings: &DelaySettings, sample_rate: f32) {
        let tone = settings.tone.clamp(-1.0, 1.0);
        let squared = tone * tone;
        self.low_c = if tone < 0.0 { one_pole_coefficient(TONE_HZ / squared, sample_rate) } else { 1.0 };
        self.high_c = if tone > 0.0 { one_pole_coefficient(TONE_HZ * squared, sample_rate) } else { 0.0 };
    }

    /// How long the repeats ring on after the input stops, in seconds: until
    /// they have fallen below [`FLUSH`] (−160 dB), plus the first one.
    #[must_use]
    pub fn tail_seconds(settings: &DelaySettings) -> f32 {
        let time = settings.time.clamp(0.0, MAX_TIME_SECONDS);
        let feedback = settings.feedback.clamp(0.0, 0.99);
        let repeats = if feedback > 0.0 { (FLUSH.log10() / feedback.log10()).ceil().max(0.0) } else { 0.0 };
        time * (1.0 + repeats)
    }

    /// One stereo sample in, its repeats out (no dry).
    #[inline]
    pub fn process(&mut self, input: [f32; 2], settings: &DelaySettings, sample_rate: f32) -> [f32; 2] {
        let delay = settings.time.clamp(0.0, MAX_TIME_SECONDS) * sample_rate;
        let feedback = settings.feedback.clamp(0.0, 0.99);
        std::array::from_fn(|side| {
            let repeat = self.lines[side].read(delay);
            let low = flush(self.low[side] + self.low_c * (repeat - self.low[side]));
            self.low[side] = low;
            let high = flush(self.high[side] + self.high_c * (low - self.high[side]));
            self.high[side] = high;
            let repeat = low - high;
            self.lines[side].write(flush(input[side] + feedback * repeat));
            repeat
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn settings(time: f32, feedback: f32, tone: f32) -> DelaySettings {
        DelaySettings { on: true, time, feedback, tone, mix: 1.0 }
    }

    /// An impulse into each side, the right one at half level, out as its
    /// repeats over `len` samples.
    fn impulse_response(settings: &DelaySettings, len: usize) -> [Vec<f32>; 2] {
        let mut delay = Delay::new(SR);
        delay.refresh(settings, SR);
        let mut out = [Vec::with_capacity(len), Vec::with_capacity(len)];
        for n in 0..len {
            let x = if n == 0 { [1.0, 0.5] } else { [0.0; 2] };
            let [l, r] = delay.process(x, settings, SR);
            out[0].push(l);
            out[1].push(r);
        }
        out
    }

    /// At Tone 0, each repeat is the input again, Time later, Feedback times
    /// the one before, on each side apart.
    #[test]
    fn each_repeat_comes_time_later_at_feedback_times_the_last() {
        let out = impulse_response(&settings(0.01, 0.5, 0.0), 2_000);
        for (side, first) in [(0, 1.0f32), (1, 0.5)] {
            for (n, &s) in out[side].iter().enumerate() {
                let want = match n {
                    480 => first,
                    960 => first * 0.5,
                    1_440 => first * 0.25,
                    1_920 => first * 0.125,
                    _ => 0.0,
                };
                assert!((s - want).abs() < 1e-6, "side {side} at {n}: {s}, not {want}");
            }
        }
    }

    /// Below 0, Tone takes the highs off each repeat, more each time; above
    /// 0 it takes the lows off.
    #[test]
    fn tone_darkens_or_thins_each_repeat() {
        let len = 4_000;
        // The sum of a repeat is its level at DC; the sum of its alternate
        // signs, its level at the top.
        let at = |out: &[f32], start: usize, sign: bool| -> f32 {
            out[start - 50..start + 400]
                .iter()
                .enumerate()
                .map(|(i, s)| if sign && i % 2 == 1 { -s } else { *s })
                .sum::<f32>()
                .abs()
        };
        let flat = impulse_response(&settings(0.02, 0.7, 0.0), len);
        let dark = impulse_response(&settings(0.02, 0.7, -1.0), len);
        let thin = impulse_response(&settings(0.02, 0.7, 1.0), len);
        for start in [960, 1_920] {
            assert!((at(&flat[0], start, false) - at(&flat[0], start, true)).abs() < 1e-3 * at(&flat[0], start, false));
            assert!(at(&dark[0], start, true) < 0.1 * at(&dark[0], start, false), "dark at {start}");
            assert!(at(&thin[0], start, false) < 0.1 * at(&thin[0], start, true), "thin at {start}");
        }
        // Each repeat darker than the one before.
        let share = |start| at(&dark[0], start, true) / at(&dark[0], start, false);
        assert!(share(1_920) < share(960));
    }

    /// The tail lasts until the repeats have died below −160 dB.
    #[test]
    fn the_tail_lasts_until_the_repeats_die_away() {
        assert_eq!(Delay::tail_seconds(&settings(0.25, 0.0, 0.0)), 0.25);
        let tail = Delay::tail_seconds(&settings(0.1, 0.5, 0.0));
        // 0.5^27 is below 1e-8, 0.5^26 is not.
        assert!((tail - 2.8).abs() < 1e-4, "{tail}");
        let longest = Delay::tail_seconds(&settings(MAX_TIME_SECONDS, 0.95, 0.0));
        assert!(longest > 300.0 && longest < 400.0, "{longest}");
    }

    /// Moving Time glides the read between samples: the repeats never jump.
    #[test]
    fn moving_the_time_does_not_jump() {
        let mut delay = Delay::new(SR);
        let mut last = 0.0f32;
        let mut largest = 0.0f32;
        for n in 0..48_000u16 {
            let t = f32::from(n) / 48_000.0;
            let x = (f32::from(n) * std::f32::consts::TAU * 220.0 / SR).sin();
            // Time sweeping from 10 to 500 ms over the second.
            let s = settings(0.01 + 0.49 * t, 0.3, 0.0);
            delay.refresh(&s, SR);
            let [out, _] = delay.process([x, x], &s, SR);
            if n > 0 {
                largest = largest.max((out - last).abs());
            }
            last = out;
        }
        // A 220 Hz sine at full level, through up to 1.43 times its level,
        // steps by at most about 0.04 a sample; a jump is far more.
        assert!(largest < 0.1, "a step of {largest}");
    }
}
