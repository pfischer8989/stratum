//! The reverb: a plate, ported from Paul's earlier reverb plugin, with Size
//! added, and a Tone shelf on its output.
//!
//! The plate is built on the published "figure-eight tank" topology: an
//! input bandwidth filter and allpass diffusers feed two cross-coupled tank
//! halves, each a modulated allpass, a delay, damping, a second allpass and
//! a second delay. Its lengths, coefficients and output taps are the
//! earlier plugin's own. The onset is immediate (no early-reflection gap)
//! and the tail is dense and bright.
//!
//! - **Size** scales every delay in the plate together, from half their
//!   length (Size 0) through as designed (Size 0.5) to twice it (Size 1),
//!   exponentially, so equal turns are equal ratios. The lines are read
//!   between samples, so moving Size bends the tail's pitch a little
//!   instead of clicking.
//! - **Decay** is the low-frequency RT60, in seconds, whatever the Size:
//!   each half multiplies its signal by the decay gain twice, and the gain
//!   is set from the whole loop's length at the Size playing.
//! - **Tone** is a first-order high shelf at [`TONE_HZ`], ±[`TONE_DB`] dB
//!   at either end; 0 is flat.
//! - The tank's two allpasses move gently with sine LFOs, at a fixed depth
//!   ([`MODULATION`] of [`MOD_DEPTH_MS`]), as the earlier plugin's default.
//!
//! Every line is sized when it is made, for the largest Size at the sample
//! rate; nothing allocates after that.

use crate::effects::{flush, one_pole_coefficient, Line, ReverbSettings};

/// Input diffusers: `(milliseconds, coefficient)`.
const DIFFUSERS: [(f32, f32); 4] = [(1.37, 0.72), (1.03, 0.72), (3.71, 0.62), (2.71, 0.62)];
/// The input's bandwidth (a one-pole low pass), in Hz.
const BANDWIDTH_HZ: f32 = 9_000.0;
/// The damping inside the tank (a one-pole low pass), in Hz.
const DAMPING_HZ: f32 = 7_500.0;
/// The tank's modulated allpasses' coefficient.
const TANK_DIFFUSION_1: f32 = -0.68;
/// The tank's second allpasses' coefficient.
const TANK_DIFFUSION_2: f32 = 0.5;
/// The tank allpasses' modulation depth at its fullest, in milliseconds.
const MOD_DEPTH_MS: f32 = 0.45;
/// How much of [`MOD_DEPTH_MS`] the tank allpasses move by.
pub const MODULATION: f32 = 0.25;
/// The wet output's level.
const OUTPUT_GAIN: f32 = 0.35;
/// How far Size scales the plate's delays at its ends: an octave of length
/// either way of the design.
pub const SMALLEST_SCALE: f32 = 0.5;
pub const LARGEST_SCALE: f32 = 2.0;
/// Tone's shelf corner.
pub const TONE_HZ: f32 = 1_500.0;
/// Tone's shelf gain at either end.
pub const TONE_DB: f32 = 12.0;
/// The reported tail: this many RT60s (240 dB, past the point where the
/// plate has flushed to exact zero at −160 dBFS) and a margin that covers
/// the plate's fixed allpasses, which ring on their own at the shortest
/// decays.
const TAIL_RT60S: f32 = 4.0;
const TAIL_MARGIN_SECONDS: f32 = 1.0;

/// `ms` milliseconds in whole samples at `sample_rate`, at least 1: at
/// Size 0.5 every fixed delay reads whole samples, as designed.
#[inline]
fn samples(ms: f32, sample_rate: f32) -> f32 {
    (ms * 0.001 * sample_rate).round().max(1.0)
}

/// How far the tank allpasses move either way at `sample_rate`, in
/// samples (not rounded: the LFO moves them between samples anyway).
#[inline]
fn mod_depth(sample_rate: f32) -> f32 {
    MOD_DEPTH_MS * 0.001 * sample_rate * MODULATION
}

/// One tank half's lengths in milliseconds: modulated allpass, first delay,
/// second allpass, second delay; and its LFO's rate in Hz and starting
/// phase.
struct HalfDesign {
    ap1: f32,
    d1: f32,
    ap2: f32,
    d2: f32,
    lfo_hz: f32,
    lfo_phase: f32,
}

const HALF_A: HalfDesign = HalfDesign { ap1: 21.3, d1: 93.7, ap2: 61.3, d2: 79.1, lfo_hz: 0.83, lfo_phase: 0.0 };
const HALF_B: HalfDesign = HalfDesign { ap1: 29.9, d1: 89.3, ap2: 43.1, d2: 67.9, lfo_hz: 0.71, lfo_phase: 0.25 };

/// Where an output tap reads in a half.
#[derive(Clone, Copy)]
enum Part {
    D1,
    Ap2,
    D2,
}

/// Output taps: which half, which part of it, how far back (ms), and sign.
type Tap = (usize, Part, f32, f32);
const LEFT_TAPS: [Tap; 7] = [
    (1, Part::D1, 8.9, 1.0),
    (1, Part::D1, 66.7, 1.0),
    (1, Part::Ap2, 21.7, -1.0),
    (1, Part::D2, 41.9, 1.0),
    (0, Part::D1, 47.3, -1.0),
    (0, Part::Ap2, 6.7, -1.0),
    (0, Part::D2, 23.9, -1.0),
];
const RIGHT_TAPS: [Tap; 7] = [
    (0, Part::D1, 11.3, 1.0),
    (0, Part::D1, 71.9, 1.0),
    (0, Part::Ap2, 23.3, -1.0),
    (0, Part::D2, 49.1, 1.0),
    (1, Part::D1, 43.7, -1.0),
    (1, Part::Ap2, 9.1, -1.0),
    (1, Part::D2, 3.7, -1.0),
];

/// A Schroeder allpass: `v = x − k·v[n−L]`, `y = k·v + v[n−L]`, its delay
/// `L` set each sample.
struct Allpass {
    line: Line,
}

impl Allpass {
    /// An allpass whose delay can be up to `longest` samples. Allocates.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn new(longest: f32) -> Self {
        Self { line: Line::new(longest.ceil() as usize + 2) }
    }

    /// One sample through the allpass with coefficient `k` and a delay of
    /// `delay` samples.
    #[inline]
    fn process(&mut self, x: f32, k: f32, delay: f32) -> f32 {
        let delayed = self.line.read(delay);
        let v = flush(x - k * delayed);
        self.line.write(v);
        k * v + delayed
    }

    /// The allpass's internal signal `delay` samples ago, for output taps.
    #[inline]
    fn tap(&self, delay: f32) -> f32 {
        self.line.read(delay)
    }

    fn clear(&mut self) {
        self.line.clear();
    }
}

/// A sine-like LFO (a parabolic approximation, smooth through its wrap),
/// −1 to 1.
struct Lfo {
    phase: f32,
    step: f32,
}

impl Lfo {
    fn new(hz: f32, phase: f32, sample_rate: f32) -> Self {
        Self { phase: phase.rem_euclid(1.0), step: hz / sample_rate }
    }

    #[inline]
    fn next(&mut self) -> f32 {
        self.phase += self.step;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        // sin(2πp) ≈ −4u(1 − |u|) with u = 2p − 1.
        let u = 2.0 * self.phase - 1.0;
        -4.0 * u * (1.0 - u.abs())
    }
}

/// One half of the tank.
struct Half {
    design: &'static HalfDesign,
    ap1: Allpass,
    d1: Line,
    damp: f32,
    ap2: Allpass,
    d2: Line,
    lfo: Lfo,
    /// Its lengths as designed (at Size 0.5), in samples.
    ap1_len: f32,
    d1_len: f32,
    ap2_len: f32,
    d2_len: f32,
}

impl Half {
    /// Sized for the largest Size at `sample_rate`, the modulated allpass
    /// with room for `mod_depth` samples either way. Allocates.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn new(design: &'static HalfDesign, mod_depth: f32, sample_rate: f32) -> Self {
        let longest = |ms: f32| samples(ms, sample_rate) * LARGEST_SCALE;
        let line = |ms: f32| Line::new(longest(ms).ceil() as usize + 2);
        let mut half = Self {
            design,
            ap1: Allpass::new(longest(design.ap1) + mod_depth),
            d1: line(design.d1),
            damp: 0.0,
            ap2: Allpass::new(longest(design.ap2)),
            d2: line(design.d2),
            lfo: Lfo::new(design.lfo_hz, design.lfo_phase, sample_rate),
            ap1_len: 0.0,
            d1_len: 0.0,
            ap2_len: 0.0,
            d2_len: 0.0,
        };
        half.set_sample_rate(sample_rate);
        half
    }

    fn set_sample_rate(&mut self, sample_rate: f32) {
        let design = self.design;
        self.ap1_len = samples(design.ap1, sample_rate);
        self.d1_len = samples(design.d1, sample_rate);
        self.ap2_len = samples(design.ap2, sample_rate);
        self.d2_len = samples(design.d2, sample_rate);
        self.lfo = Lfo::new(design.lfo_hz, design.lfo_phase, sample_rate);
    }

    /// Back to silence, its LFO back to where it starts.
    fn clear(&mut self) {
        self.ap1.clear();
        self.d1.clear();
        self.damp = 0.0;
        self.ap2.clear();
        self.d2.clear();
        self.lfo.phase = self.design.lfo_phase.rem_euclid(1.0);
    }

    /// The half's output: its second delay's oldest sample, at `scale`.
    #[inline]
    fn output(&self, scale: f32) -> f32 {
        self.d2.read(self.d2_len * scale)
    }

    /// One sample into the half, its delays at `scale`. `mod_offset` moves
    /// the first allpass.
    #[inline]
    fn process(&mut self, x: f32, gain: f32, damping: f32, scale: f32, mod_offset: f32) {
        let a = self.ap1.process(x, TANK_DIFFUSION_1, self.ap1_len * scale + mod_offset);
        let delayed = self.d1.read(self.d1_len * scale);
        self.d1.write(flush(a));
        self.damp = flush(self.damp + damping * (delayed - self.damp));
        let b = self.ap2.process(self.damp * gain, TANK_DIFFUSION_2, self.ap2_len * scale);
        self.d2.write(flush(b));
    }

    #[inline]
    fn tap(&self, part: Part, delay: f32) -> f32 {
        match part {
            Part::D1 => self.d1.read(delay),
            Part::Ap2 => self.ap2.tap(delay),
            Part::D2 => self.d2.read(delay),
        }
    }
}

/// The plate itself: mono in, stereo out, wet only.
struct Plate {
    bandwidth: f32,
    bandwidth_c: f32,
    diffusers: [Allpass; 4],
    /// The diffusers' lengths as designed, in samples.
    diffuser_lens: [f32; 4],
    halves: [Half; 2],
    damping: f32,
    /// The decay gain, applied twice per half.
    gain: f32,
    /// The whole loop's length as designed, in samples, for the decay gain.
    loop_len: f32,
    /// How far the tank allpasses move, in samples.
    mod_depth: f32,
    /// Output taps per side, their delays as designed, in samples.
    left_taps: [Tap; 7],
    right_taps: [Tap; 7],
    sample_rate: f32,
}

impl Plate {
    /// Sized for the largest Size at `sample_rate`. Allocates.
    fn new(sample_rate: f32) -> Self {
        let mod_depth = mod_depth(sample_rate);
        let longest = |ms: f32| samples(ms, sample_rate) * LARGEST_SCALE;
        let mut plate = Self {
            bandwidth: 0.0,
            bandwidth_c: 0.0,
            diffusers: DIFFUSERS.map(|(ms, _)| Allpass::new(longest(ms))),
            diffuser_lens: [0.0; 4],
            halves: [
                Half::new(&HALF_A, mod_depth + 2.0, sample_rate),
                Half::new(&HALF_B, mod_depth + 2.0, sample_rate),
            ],
            damping: 0.0,
            gain: 0.5,
            loop_len: 0.0,
            mod_depth,
            left_taps: LEFT_TAPS,
            right_taps: RIGHT_TAPS,
            sample_rate,
        };
        plate.set_sample_rate(sample_rate);
        plate
    }

    /// Works out every length and coefficient for `sample_rate`. The lines
    /// keep the length they were built with.
    fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.bandwidth_c = one_pole_coefficient(BANDWIDTH_HZ, sample_rate);
        self.damping = one_pole_coefficient(DAMPING_HZ, sample_rate);
        self.diffuser_lens = DIFFUSERS.map(|(ms, _)| samples(ms, sample_rate));
        for half in &mut self.halves {
            half.set_sample_rate(sample_rate);
        }
        self.loop_len = [HALF_A, HALF_B]
            .iter()
            .map(|h| [h.ap1, h.d1, h.ap2, h.d2].iter().map(|&ms| samples(ms, sample_rate)).sum::<f32>())
            .sum();
        self.mod_depth = mod_depth(sample_rate);
        let to_samples =
            |taps: [Tap; 7]| taps.map(|(half, part, ms, sign)| (half, part, samples(ms, sample_rate), sign));
        self.left_taps = to_samples(LEFT_TAPS);
        self.right_taps = to_samples(RIGHT_TAPS);
    }

    /// Sets the low-frequency RT60 to `seconds` with the delays at `scale`.
    fn set_decay(&mut self, seconds: f32, scale: f32) {
        // Four gain stages per trip round the whole loop.
        let stage = self.loop_len * scale * 0.25;
        self.gain = 10f32.powf(-3.0 * stage / (seconds.max(1e-3) * self.sample_rate));
    }

    /// Back to silence.
    fn clear(&mut self) {
        self.bandwidth = 0.0;
        for stage in &mut self.diffusers {
            stage.clear();
        }
        for half in &mut self.halves {
            half.clear();
        }
    }

    /// One stereo sample in (summed to mono, as a plate is driven), one
    /// stereo sample out, every delay at `scale`.
    #[inline]
    fn process(&mut self, left: f32, right: f32, scale: f32) -> [f32; 2] {
        let x = 0.5 * (left + right);
        self.bandwidth = flush(self.bandwidth + self.bandwidth_c * (x - self.bandwidth));
        let mut diffused = self.bandwidth;
        for ((stage, &len), &(_, k)) in self.diffusers.iter_mut().zip(&self.diffuser_lens).zip(&DIFFUSERS) {
            diffused = stage.process(diffused, k, len * scale);
        }

        let mut out = [0.0f32; 2];
        for (side, taps) in [&self.left_taps, &self.right_taps].into_iter().enumerate() {
            for &(half, part, delay, sign) in taps {
                out[side] += sign * self.halves[half].tap(part, delay * scale);
            }
        }

        // Each half hears the other's output from the last trip round.
        let feedback = [self.halves[1].output(scale) * self.gain, self.halves[0].output(scale) * self.gain];
        for (half, fb) in self.halves.iter_mut().zip(feedback) {
            let offset = self.mod_depth * half.lfo.next();
            half.process(diffused + fb, self.gain, self.damping, scale, offset);
        }

        [out[0] * OUTPUT_GAIN, out[1] * OUTPUT_GAIN]
    }
}

/// The plate and its Tone shelf.
pub struct Reverb {
    plate: Plate,
    /// Each side's low-pass state, for the shelf.
    tone_low: [f32; 2],
    tone_c: f32,
    /// The shelf's gain above its corner, as last worked out.
    shelf: f32,
}

impl Reverb {
    /// Built for `sample_rate`, sized for the largest Size. Allocates.
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self {
            plate: Plate::new(sample_rate),
            tone_low: [0.0; 2],
            tone_c: one_pole_coefficient(TONE_HZ, sample_rate),
            shelf: 1.0,
        }
    }

    /// Works out every length and coefficient for `sample_rate`. The lines
    /// keep the length they were built with. Allocates nothing.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.plate.set_sample_rate(sample_rate);
        self.tone_c = one_pole_coefficient(TONE_HZ, sample_rate);
    }

    /// Back to silence.
    pub fn clear(&mut self) {
        self.plate.clear();
        self.tone_low = [0.0; 2];
    }

    /// How far Size `size` (0 to 1) scales the plate's delays:
    /// [`SMALLEST_SCALE`] to [`LARGEST_SCALE`], exponentially, 1 in the
    /// middle.
    #[inline]
    #[must_use]
    pub fn scale(size: f32) -> f32 {
        // Two octaves of length, from the smallest: exactly 1 in the middle.
        SMALLEST_SCALE * 2f32.powf(2.0 * size.clamp(0.0, 1.0))
    }

    /// Works out the decay gain and the Tone shelf for `settings`, with the
    /// delays at `scale`.
    pub fn refresh(&mut self, settings: &ReverbSettings, scale: f32) {
        self.plate.set_decay(settings.decay, scale);
        self.shelf = (settings.tone.clamp(-1.0, 1.0) * TONE_DB * (std::f32::consts::LN_10 / 20.0)).exp();
    }

    /// How long the reverb rings on after the input stops, in seconds.
    #[must_use]
    pub fn tail_seconds(settings: &ReverbSettings) -> f32 {
        TAIL_RT60S * settings.decay.max(0.0) + TAIL_MARGIN_SECONDS
    }

    /// One stereo sample in, one stereo sample of reverb out (no dry), the
    /// plate's delays at `scale`.
    #[inline]
    pub fn process(&mut self, input: [f32; 2], scale: f32) -> [f32; 2] {
        let mut wet = self.plate.process(input[0], input[1], scale);
        // Tone: a high shelf, split as low + high and the high scaled.
        for (w, low) in wet.iter_mut().zip(&mut self.tone_low) {
            *low = flush(*low + self.tone_c * (*w - *low));
            *w = *low + (*w - *low) * self.shelf;
        }
        wet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn settings(size: f32, decay: f32, tone: f32) -> ReverbSettings {
        ReverbSettings { on: true, size, decay, tone, mix: 1.0 }
    }

    /// An impulse into the reverb, its left side out over `len` samples.
    fn impulse_response(settings: &ReverbSettings, len: usize) -> Vec<f32> {
        let mut reverb = Reverb::new(SR);
        let scale = Reverb::scale(settings.size);
        reverb.refresh(settings, scale);
        (0..len)
            .map(|n| {
                let x = if n == 0 { 1.0 } else { 0.0 };
                reverb.process([x, x], scale)[0]
            })
            .collect()
    }

    /// The energy of `x[from..to]`, in dB.
    fn energy_db(x: &[f32], from: usize, to: usize) -> f32 {
        10.0 * x[from..to].iter().map(|s| s * s).sum::<f32>().max(1e-30).log10()
    }

    #[test]
    fn size_scales_from_half_to_twice_with_the_design_in_the_middle() {
        assert!((Reverb::scale(0.0) - SMALLEST_SCALE).abs() < 1e-6);
        assert_eq!(Reverb::scale(0.5), 1.0);
        assert!((Reverb::scale(1.0) - LARGEST_SCALE).abs() < 1e-5);
        assert!((Reverb::scale(0.25) / Reverb::scale(0.0) - Reverb::scale(1.0) / Reverb::scale(0.75)).abs() < 1e-5);
    }

    /// The first reflection comes from the earliest output tap, so a larger
    /// Size brings it later, in proportion.
    #[test]
    fn a_larger_size_comes_later() {
        let onset = |size: f32| {
            let out = impulse_response(&settings(size, 2.0, 0.0), 4_000);
            out.iter().position(|&s| s.abs() > 1e-6).expect("the reverb answered")
        };
        let (small, middle, large) = (onset(0.0), onset(0.5), onset(1.0));
        // The earliest tap is 8.9 ms back on the left: 427 samples as designed.
        assert_eq!(middle, 427);
        #[allow(clippy::cast_precision_loss)]
        let ratio = large as f32 / small as f32;
        assert!(small < middle && middle < large, "{small}, {middle}, {large}");
        assert!((3.5..4.5).contains(&ratio), "{small} to {large}");
    }

    /// Decay is the RT60: the tail falls about 60 dB in that time, so a
    /// longer Decay falls slower.
    #[test]
    fn decay_sets_how_fast_the_tail_falls() {
        let drop = |decay: f32| {
            let out = impulse_response(&settings(0.5, decay, 0.0), 60_000);
            // From 0.2-0.4 s to 1.0-1.2 s: 0.8 s on.
            energy_db(&out, 9_600, 19_200) - energy_db(&out, 48_000, 57_600)
        };
        let (short, long) = (drop(1.0), drop(4.0));
        // 48 dB and 12 dB in theory; the highs fall faster.
        assert!((30.0..90.0).contains(&short), "Decay 1 s fell {short} dB in 0.8 s");
        assert!((5.0..30.0).contains(&long), "Decay 4 s fell {long} dB in 0.8 s");
    }

    /// Tone tilts the tail: brighter above 0, darker below.
    #[test]
    fn tone_tilts_the_tail() {
        // The share of the tail's energy in its sample-to-sample changes: a
        // measure of its highs.
        let brightness = |tone: f32| {
            let out = impulse_response(&settings(0.5, 2.0, tone), 24_000);
            let tail = &out[4_800..];
            let changes: f32 = tail.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum();
            changes / tail.iter().map(|s| s * s).sum::<f32>()
        };
        let (dark, flat, bright) = (brightness(-1.0), brightness(0.0), brightness(1.0));
        assert!(dark < flat && flat < bright, "{dark}, {flat}, {bright}");
    }

    /// A reverb cleared and run again plays the same, to the bit.
    #[test]
    fn cleared_it_plays_again_the_same() {
        fn run(reverb: &mut Reverb, scale: f32) -> Vec<f32> {
            (0..6_000)
                .map(|n| {
                    let x = if n < 10 { 0.5 } else { 0.0 };
                    reverb.process([x, -0.5 * x], scale)[1]
                })
                .collect()
        }
        let s = settings(0.7, 3.0, 0.3);
        let scale = Reverb::scale(s.size);
        let mut reverb = Reverb::new(SR);
        reverb.refresh(&s, scale);
        let first = run(&mut reverb, scale);
        assert!(first.iter().any(|&s| s != 0.0), "silent");
        reverb.clear();
        let again = run(&mut reverb, scale);
        assert!(first.iter().zip(&again).all(|(a, b)| a.to_bits() == b.to_bits()), "it played differently");
    }
}
