//! The voice's two filters, each with drive, one of each per voice.
//!
//! Filter 1 is a state-variable filter: a low pass, a high pass, a band pass
//! or a notch. It is the textbook analog state-variable filter turned digital
//! with trapezoidal integrators (the "topology-preserving transform"), so its
//! cutoff is where it is set and it stays stable at every cutoff below the
//! Nyquist frequency and every resonance, also while they move. Drive pushes
//! the filter's input into a soft saturation.
//!
//! Filter 2 is a ladder-style low pass ([`Ladder`]): the textbook four-pole
//! ladder, four one-pole low passes in a row with the last one's output fed
//! back to the input, turned digital the same way and solved without a
//! sample's delay in the loop. Resonance is that feedback, from none to just
//! short of where the ladder rings on its own. Drive pushes the ladder's input,
//! after the feedback is taken off, into the same soft saturation as filter
//! 1's, so drive tames the resonance as it rises. It plays after filter 1
//! (series) or beside it (parallel), or not at all: see [`FilterRouting`].

#![allow(clippy::cast_precision_loss)]

use std::f32::consts::{FRAC_1_SQRT_2, PI};

use aura::prelude::ParamEnum;

/// Filter 1's responses, in the order the host lists them. Saved projects
/// depend on the names and the order: new ones go at the end.
#[derive(Debug, ParamEnum)]
pub enum FilterType {
    #[name = "Low Pass"]
    LowPass,
    #[name = "High Pass"]
    HighPass,
    #[name = "Band Pass"]
    BandPass,
    Notch,
}

/// How filter 2 joins filter 1, in the order the host lists them. Saved
/// projects depend on the names and the order: new ones go at the end.
///
/// In series, filter 2 filters what filter 1 lets through. In parallel, each
/// filters the voice's mix, and the voice is half of each, so with both open
/// it is the mix as it was.
#[derive(Debug, ParamEnum)]
pub enum FilterRouting {
    Series,
    Parallel,
}

/// How many [`FilterType`]s there are.
pub const RESPONSES: usize = 4;
/// What [`Svf::process`] gives: each [`FilterType`]'s response at its index.
pub type Responses = [f32; RESPONSES];

/// The cutoff's range, in Hz.
pub const MIN_CUTOFF: f32 = 20.0;
pub const MAX_CUTOFF: f32 = 20_000.0;
/// The highest cutoff a sample rate allows, as a share of it: just below the
/// Nyquist frequency, where the filter's coefficient grows without bound.
const MAX_CUTOFF_SHARE: f32 = 0.45;
/// The filter's Q at no resonance: flat as far as the cutoff, with no peak.
const MIN_Q: f32 = FRAC_1_SQRT_2;
/// The filter's Q at full resonance: a narrow peak, 26 dB up in a low or
/// high pass.
pub const MAX_Q: f32 = 20.0;
/// Filter 2's feedback at full resonance. At 4 the ladder rings on its own at
/// its cutoff; at this it rings long but dies away: a sine at the cutoff
/// comes out 14 dB louder than it went in (26 dB louder than with no
/// resonance), and the lows 14 dB quieter, as a ladder's are.
pub const MAX_FEEDBACK: f32 = 3.8;
/// How far full drive pushes the input up into the saturation: 24 dB.
const MAX_DRIVE_GAIN: f32 = 16.0;
/// Less drive than this gain is none.
const MIN_DRIVE_GAIN: f32 = 1e-3;
/// Smaller filter states are flushed to 0, so a fading voice never computes
/// with denormals.
const FLUSH: f32 = 1e-20;

/// What filter 1 is set to.
#[derive(Clone, Copy, Debug)]
pub struct FilterSettings {
    /// The [`FilterType`] index.
    pub response: usize,
    /// In Hz.
    pub cutoff: f32,
    /// From 0, none, to 1, a Q of [`MAX_Q`].
    pub resonance: f32,
    /// From 0, none, to 1, the input 24 dB into the saturation.
    pub drive: f32,
}

/// What filter 2 is set to.
#[derive(Clone, Copy, Debug)]
pub struct Filter2Settings {
    /// Off, the voices play through filter 1 alone, exactly as they did
    /// before there was a filter 2.
    pub on: bool,
    /// The [`FilterRouting`] index.
    pub routing: usize,
    /// In Hz.
    pub cutoff: f32,
    /// From 0, no feedback, to 1, a feedback of [`MAX_FEEDBACK`].
    pub resonance: f32,
    /// From 0, none, to 1, the input 24 dB into the saturation.
    pub drive: f32,
}

/// A cutoff in Hz as trapezoidal integrators take it at `sample_rate`: kept
/// within the cutoff's range and below the Nyquist frequency, and bent as
/// they bend frequencies. NaN is the bottom of the range.
fn prewarp(cutoff: f32, sample_rate: f32) -> f32 {
    // `max` and `min`, not `clamp`, which would let a NaN through.
    let cutoff = cutoff.max(MIN_CUTOFF).min(MAX_CUTOFF).min(MAX_CUTOFF_SHARE * sample_rate);
    (PI * cutoff / sample_rate).tan()
}

/// Filter 1's damping, 1 / Q, for a `resonance` from 0 to 1. Out of range is
/// kept within it, and NaN is none.
fn damping(resonance: f32) -> f32 {
    // `max` and `min`, not `clamp`, which would let a NaN through.
    let resonance = resonance.max(0.0).min(1.0);
    1.0 / (MIN_Q * (MAX_Q / MIN_Q).powf(resonance))
}

/// A filter's drive: none, or a soft saturation.
#[derive(Clone, Copy, Debug)]
struct Drive {
    /// The gain into the saturation, 0 for none, and the saturation's level
    /// at full scale, which it is divided by.
    gain: f32,
    full_scale: f32,
}

impl Drive {
    /// From 0, none, to 1, the input 24 dB into the saturation. Out of range
    /// is kept within it, and NaN is none.
    fn new(drive: f32) -> Self {
        let gain = drive.max(0.0).min(1.0) * MAX_DRIVE_GAIN;
        let gain = if gain < MIN_DRIVE_GAIN { 0.0 } else { gain };
        Self { gain, full_scale: gain.tanh() }
    }

    /// `x` after the drive: as it is with no drive, else a soft saturation
    /// that leaves full scale where it is.
    fn saturate(&self, x: f32) -> f32 {
        if self.gain == 0.0 { x } else { (self.gain * x).tanh() / self.full_scale }
    }
}

/// The filter's settings worked out for one sample rate, the same for every
/// voice.
#[derive(Clone, Copy, Debug)]
pub struct Coefficients {
    /// The damping, 1 / Q.
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    drive: Drive,
}

impl Coefficients {
    /// For `settings` at `sample_rate`. Settings out of range are kept within
    /// it, and NaN is the bottom of each range.
    #[must_use]
    pub fn new(settings: &FilterSettings, sample_rate: f32) -> Self {
        let g = prewarp(settings.cutoff, sample_rate);
        Self::from_parts(g, damping(settings.resonance), Drive::new(settings.drive))
    }

    /// From the bent cutoff `g`, the damping `k` and the drive.
    fn from_parts(g: f32, k: f32, drive: Drive) -> Self {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self { k, a1, a2, a3: g * a2, drive }
    }

    /// `x` after the drive: see [`Drive::saturate`].
    fn saturate(&self, x: f32) -> f32 {
        self.drive.saturate(x)
    }
}

/// One voice's filter.
#[derive(Clone, Copy, Debug, Default)]
pub struct Svf {
    /// The two integrators' states.
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// Filters one sample, `x`.
    pub fn process(&mut self, x: f32, c: &Coefficients) -> Responses {
        let v0 = c.saturate(x);
        let v3 = v0 - self.ic2;
        let band = c.a1 * self.ic1 + c.a2 * v3;
        let low = self.ic2 + c.a2 * self.ic1 + c.a3 * v3;
        self.ic1 = flush(2.0 * band - self.ic1);
        self.ic2 = flush(2.0 * low - self.ic2);
        let notch = v0 - c.k * band;
        // The band pass is scaled to a peak of 1 at any resonance.
        [low, notch - low, c.k * band, notch]
    }
}

/// Filter 2's settings worked out for one sample rate, the same for every
/// voice.
#[derive(Clone, Copy, Debug)]
pub struct LadderCoefficients {
    /// Each one-pole stage's share of its input: g / (1 + g), for the bent
    /// cutoff g.
    g: f32,
    /// The feedback.
    k: f32,
    /// 1 / (1 + k g⁴): what solves the loop in the same sample.
    gain: f32,
    drive: Drive,
}

impl LadderCoefficients {
    /// For `settings`' cutoff, resonance and drive at `sample_rate`. Settings
    /// out of range are kept within it, and NaN is the bottom of each range.
    #[must_use]
    pub fn new(settings: &Filter2Settings, sample_rate: f32) -> Self {
        let g = prewarp(settings.cutoff, sample_rate);
        Self::from_parts(g, settings.resonance, Drive::new(settings.drive))
    }

    /// From the bent cutoff `g`, the resonance and the drive.
    fn from_parts(g: f32, resonance: f32, drive: Drive) -> Self {
        let g = g / (1.0 + g);
        // `max` and `min`, not `clamp`, which would let a NaN through.
        let k = resonance.max(0.0).min(1.0) * MAX_FEEDBACK;
        Self { g, k, gain: 1.0 / (1.0 + k * g * g * g * g), drive }
    }
}

/// One part of a voice's coefficients, last worked out, and the settings
/// and sample rate it was worked out for, as their bits, so a NaN matches
/// itself; none before the first.
#[derive(Clone, Copy, Debug)]
struct Part<T> {
    key: Option<[u32; 2]>,
    value: Option<T>,
}

impl<T> Default for Part<T> {
    fn default() -> Self {
        Self { key: None, value: None }
    }
}

impl<T: Copy> Part<T> {
    /// What `work_out()` gives for `key`.
    fn get(&mut self, key: [f32; 2], work_out: impl FnOnce() -> T) -> T {
        let key = key.map(f32::to_bits);
        match self.value {
            Some(value) if self.key == Some(key) => value,
            _ => {
                let value = work_out();
                *self = Self { key: Some(key), value: Some(value) };
                value
            }
        }
    }
}

/// A value that goes from where it is to where it is aimed, by the same
/// step each sample.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
    now: f32,
    step: f32,
}

impl Glide {
    /// Aims it at `to`, `samples` from now: from `from` if given, else from
    /// where it is.
    fn aim(&mut self, from: Option<f32>, to: f32, samples: f32) {
        if let Some(from) = from {
            self.now = from;
        }
        self.step = (to - self.now) / samples;
    }

    fn advance(&mut self) {
        self.now += self.step;
    }
}

/// Both filters' coefficients for one voice whose settings the mod matrix
/// moves (`crate::mod_matrix`). Each filter's bent cutoff, and filter 1's
/// damping, which take a tangent and a power to work out, are worked out
/// only when aimed, every so often, and go there linearly in between, so
/// they never step. Each drive's saturation is worked out again only when
/// the drive changes. Aimed at once, they are what [`Coefficients::new`] and
/// [`LadderCoefficients::new`] give, to the bit.
#[derive(Clone, Copy, Debug, Default)]
pub struct VoiceCoefficients {
    bend: Glide,
    damping: Glide,
    drive: Part<Drive>,
    ladder_bend: Glide,
    ladder_drive: Part<Drive>,
    /// Whether filter 1 and filter 2 were moved when last aimed, so go on
    /// from where they are.
    moved: [bool; 2],
}

impl VoiceCoefficients {
    /// Aims filter 1, if `moved[0]`, and filter 2, if `moved[1]`, at their
    /// coefficients for the settings `to`, `samples` from now at
    /// `sample_rate`: from where they are; from those for `from` if they were
    /// not moved when last aimed; or there at once if `at_once`.
    pub fn aim(
        &mut self,
        moved: [bool; 2],
        from: (&FilterSettings, &Filter2Settings),
        to: (&FilterSettings, &Filter2Settings),
        sample_rate: f32,
        samples: f32,
        at_once: bool,
    ) {
        if moved[0] {
            let (g, k) = (prewarp(to.0.cutoff, sample_rate), damping(to.0.resonance));
            let start = if at_once {
                Some((g, k))
            } else if self.moved[0] {
                None
            } else {
                Some((prewarp(from.0.cutoff, sample_rate), damping(from.0.resonance)))
            };
            self.bend.aim(start.map(|(g, _)| g), g, samples);
            self.damping.aim(start.map(|(_, k)| k), k, samples);
        }
        if moved[1] {
            let g = prewarp(to.1.cutoff, sample_rate);
            let start = if at_once {
                Some(g)
            } else if self.moved[1] {
                None
            } else {
                Some(prewarp(from.1.cutoff, sample_rate))
            };
            self.ladder_bend.aim(start, g, samples);
        }
        self.moved = moved;
    }

    /// Filter 1's now, with `settings`' drive.
    pub fn filter(&mut self, settings: &FilterSettings) -> Coefficients {
        let drive = self.drive.get([settings.drive, 0.0], || Drive::new(settings.drive));
        Coefficients::from_parts(self.bend.now, self.damping.now, drive)
    }

    /// Filter 2's now, with `settings`' resonance and drive.
    pub fn ladder(&mut self, settings: &Filter2Settings) -> LadderCoefficients {
        let drive = self.ladder_drive.get([settings.drive, 0.0], || Drive::new(settings.drive));
        LadderCoefficients::from_parts(self.ladder_bend.now, settings.resonance, drive)
    }

    /// One sample on.
    pub fn advance(&mut self) {
        self.bend.advance();
        self.damping.advance();
        self.ladder_bend.advance();
    }

    /// Neither filter moved any more: the next aim starts each from where
    /// it is told to.
    pub fn release(&mut self) {
        self.moved = [false; 2];
    }
}

/// One voice's filter 2, on one side.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ladder {
    /// The four one-pole stages' integrator states.
    s: [f32; 4],
}

impl Ladder {
    /// Filters one sample, `x`.
    ///
    /// Each stage gives g times its input plus (1 - g) times its state, so
    /// the last stage gives g⁴ times the ladder's input plus what the states
    /// add. With the feedback taken off the input, that solves for the input
    /// in the same sample, with no delay in the loop. The drive then
    /// saturates the input, and the stages run on it.
    pub fn process(&mut self, x: f32, c: &LadderCoefficients) -> f32 {
        let g = c.g;
        let held = self.s.map(|s| (1.0 - g) * s);
        let from_states = ((held[0] * g + held[1]) * g + held[2]) * g + held[3];
        let mut y = c.drive.saturate((x - c.k * from_states) * c.gain);
        for s in &mut self.s {
            let v = (y - *s) * g;
            y = v + *s;
            *s = flush(y + v);
        }
        y
    }
}

fn flush(x: f32) -> f32 {
    if x.abs() < FLUSH { 0.0 } else { x }
}

/// One voice past full scale is soft-clipped, never past twice full scale.
/// Up to full scale it is left as it is. Only resonance can take a voice
/// there.
#[must_use]
pub fn limit(x: f32) -> f32 {
    if x.abs() <= 1.0 { x } else { x.signum() * (1.0 + (x.abs() - 1.0).tanh()) }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
mod tests {
    use super::*;

    const SAMPLE_RATES: [f32; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];

    fn settings(response: usize, cutoff: f32, resonance: f32, drive: f32) -> FilterSettings {
        FilterSettings { response, cutoff, resonance, drive }
    }

    /// The level of a sine at `hz` once it has been through `filter` for a
    /// second: its peak over the last tenth of a second.
    fn sine_through(filter: &FilterSettings, hz: f32, sample_rate: f32) -> f32 {
        let c = Coefficients::new(filter, sample_rate);
        let mut svf = Svf::default();
        let len = sample_rate as usize;
        let mut peak = 0.0f32;
        for i in 0..len {
            let x = (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(sample_rate)).sin() as f32;
            let y = svf.process(x, &c)[filter.response];
            if i > len - len / 10 {
                peak = peak.max(y.abs());
            }
        }
        peak
    }

    /// Each response at its cutoff, and an octave and two either side: the
    /// textbook analog filter's level within 0.25 dB, at every sample rate,
    /// once the frequencies are bent as trapezoidal integrators bend them
    /// (more and more towards the Nyquist frequency).
    #[test]
    fn each_response_has_its_textbook_shape() {
        let k = 1.0 / MIN_Q;
        // The analog filter's level at `r` times the cutoff.
        let textbook = |response: usize, r: f32| {
            let d = ((1.0 - r * r).powi(2) + (k * r).powi(2)).sqrt();
            [1.0, r * r, k * r, (1.0 - r * r).abs()][response] / d
        };
        let bent = |hz: f32, sample_rate: f32| (PI * hz / sample_rate).tan();
        for sample_rate in SAMPLE_RATES {
            for (response, cutoff) in [(0, 1_000.0), (1, 1_000.0), (2, 1_000.0), (3, 1_000.0), (0, 5_000.0)] {
                for r in [0.25, 0.5, 1.0, 2.0, 4.0] {
                    let hz = r * cutoff;
                    let got = sine_through(&settings(response, cutoff, 0.0, 0.0), hz, sample_rate);
                    let want = textbook(response, bent(hz, sample_rate) / bent(cutoff, sample_rate));
                    let what = format!("response {response}, cutoff {cutoff}, at {hz} Hz, {sample_rate} Hz");
                    if want < 0.01 {
                        assert!(got < 0.02, "{what}: {got}, not about {want}");
                    } else {
                        let db = 20.0 * (got / want).log10();
                        assert!(db.abs() < 0.25, "{what}: {got}, not {want} ({db:.2} dB)");
                    }
                }
            }
        }
    }

    /// Full resonance peaks at the cutoff; the band pass peaks at 1 whatever
    /// the resonance.
    #[test]
    fn resonance_raises_a_peak_at_the_cutoff() {
        let low = sine_through(&settings(0, 1_000.0, 1.0, 0.0), 1_000.0, 48_000.0);
        assert!((low / MAX_Q - 1.0).abs() < 0.05, "a full resonance low pass peaks at {low}");
        for resonance in [0.0, 0.5, 1.0] {
            let band = sine_through(&settings(2, 1_000.0, resonance, 0.0), 1_000.0, 48_000.0);
            assert!((band - 1.0).abs() < 0.02, "resonance {resonance}: the band pass peaks at {band}");
        }
    }

    /// Every response, cutoff, resonance and drive, at every sample rate, with
    /// a full-scale square wave and with the settings jumping about: every
    /// sample is finite and within the most the filter can raise a full-scale
    /// input, and the filter falls silent once the input stops.
    #[test]
    fn it_stays_stable_and_bounded_everywhere() {
        // A low or high pass at full resonance can raise a full-scale input
        // by about 26 times.
        let bound = 2.0 * MAX_Q;
        let cutoffs = [0.0, 20.0, 200.0, 2_000.0, 12_000.0, 20_000.0, 1e9, f32::NAN];
        let resonances = [0.0, 0.5, 1.0, f32::NAN];
        let drives = [0.0, 0.5, 1.0];
        for sample_rate in SAMPLE_RATES {
            for response in 0..4 {
                for &cutoff in &cutoffs {
                    for &resonance in &resonances {
                        for &drive in &drives {
                            let c = Coefficients::new(&settings(response, cutoff, resonance, drive), sample_rate);
                            let mut svf = Svf::default();
                            for i in 0..4_096 {
                                let x = if (i / 37) % 2 == 0 { 1.0 } else { -1.0 };
                                let y = svf.process(x, &c)[response];
                                assert!(
                                    y.is_finite() && y.abs() <= bound,
                                    "{response}, {cutoff} Hz, resonance {resonance}, drive {drive}, \
                                     {sample_rate} Hz: sample {i} is {y}"
                                );
                            }
                        }
                    }
                }
            }
            // The settings jumping about every 7 samples, then silence.
            let mut svf = Svf::default();
            let mut turn = 0usize;
            for i in 0..200_000 {
                if i % 7 == 0 {
                    turn += 1;
                }
                let filter = settings(turn % 4, cutoffs[turn % 6], resonances[turn % 3], drives[turn % 3]);
                let c = Coefficients::new(&filter, sample_rate);
                let x = if i < 100_000 && (i / 37) % 2 == 0 { 1.0 } else if i < 100_000 { -1.0 } else { 0.0 };
                for y in svf.process(x, &c) {
                    assert!(y.is_finite() && y.abs() <= bound, "moving, {sample_rate} Hz: sample {i} is {y}");
                }
            }
            let c = Coefficients::new(&settings(0, 1_000.0, 0.5, 0.0), sample_rate);
            for _ in 0..sample_rate as usize {
                svf.process(0.0, &c);
            }
            assert_eq!(svf.process(0.0, &c), [0.0; RESPONSES], "{sample_rate} Hz: the filter does not fall silent");
        }
    }

    /// Drive keeps full scale at full scale, and adds harmonics below it.
    #[test]
    fn drive_saturates_softly_within_full_scale() {
        let none = Coefficients::new(&settings(0, 1_000.0, 0.0, 0.0), 48_000.0);
        let full = Coefficients::new(&settings(0, 1_000.0, 0.0, 1.0), 48_000.0);
        for x in [-1.0, -0.5, 0.0, 0.25, 1.0] {
            assert_eq!(none.saturate(x), x);
        }
        assert!((full.saturate(1.0) - 1.0).abs() < 1e-6);
        assert!((full.saturate(-1.0) + 1.0).abs() < 1e-6);
        assert!(full.saturate(0.1) > 0.5, "full drive lifts a quiet input: {}", full.saturate(0.1));
        let mut last = -1.0;
        for i in -100..=100 {
            let y = full.saturate(i as f32 / 100.0);
            assert!(y >= last && y.abs() <= 1.0 + 1e-6);
            last = y;
        }
    }

    #[test]
    fn the_limit_leaves_full_scale_alone_and_never_passes_twice_it() {
        for x in [-1.0, -0.3, 0.0, 0.7, 1.0] {
            assert_eq!(limit(x), x);
        }
        let mut last = 1.0;
        for x in (1..10_000).map(|i| 1.0 + i as f32 / 100.0) {
            let y = limit(x);
            assert!(y >= last && y <= 2.0, "{x} is limited to {y}");
            assert_eq!(limit(-x), -y);
            last = y;
        }
        // It bends away from full scale without a kink.
        assert!((limit(1.001) - 1.001).abs() < 1e-6);
    }

    fn ladder(cutoff: f32, resonance: f32, drive: f32) -> Filter2Settings {
        Filter2Settings { on: true, routing: 0, cutoff, resonance, drive }
    }

    /// [`sine_through`] for filter 2.
    fn sine_through_ladder(filter: &Filter2Settings, hz: f32, sample_rate: f32) -> f32 {
        let c = LadderCoefficients::new(filter, sample_rate);
        let mut ladder = Ladder::default();
        let len = sample_rate as usize;
        let mut peak = 0.0f32;
        for i in 0..len {
            let x = (std::f64::consts::TAU * f64::from(hz) * i as f64 / f64::from(sample_rate)).sin() as f32;
            let y = ladder.process(x, &c);
            if i > len - len / 10 {
                peak = peak.max(y.abs());
            }
        }
        peak
    }

    /// With no resonance, filter 2 at its cutoff, and an octave and two
    /// either side: the textbook analog four-pole low pass's level, 1 / |1 +
    /// s|⁴, within 0.25 dB, at every sample rate, once the frequencies are
    /// bent as trapezoidal integrators bend them.
    #[test]
    fn the_ladder_has_its_textbook_shape() {
        let textbook = |r: f32| 1.0 / (1.0 + r * r).powi(2);
        let bent = |hz: f32, sample_rate: f32| (PI * hz / sample_rate).tan();
        for sample_rate in SAMPLE_RATES {
            for cutoff in [1_000.0, 5_000.0] {
                for r in [0.25, 0.5, 1.0, 2.0, 4.0] {
                    let hz = r * cutoff;
                    let got = sine_through_ladder(&ladder(cutoff, 0.0, 0.0), hz, sample_rate);
                    let want = textbook(bent(hz, sample_rate) / bent(cutoff, sample_rate));
                    let what = format!("cutoff {cutoff}, at {hz} Hz, {sample_rate} Hz");
                    if want < 0.01 {
                        assert!(got < 0.02, "{what}: {got}, not about {want}");
                    } else {
                        let db = 20.0 * (got / want).log10();
                        assert!(db.abs() < 0.25, "{what}: {got}, not {want} ({db:.2} dB)");
                    }
                }
            }
        }
    }

    /// The feedback k lifts the cutoff to 1 / (4 - k) and takes the lows down
    /// to 1 / (1 + k), as a ladder's: at full resonance, 5 and about 0.21.
    #[test]
    fn the_ladders_resonance_peaks_at_the_cutoff_and_thins_the_lows() {
        for resonance in [0.0, 0.5, 1.0] {
            let k = resonance * MAX_FEEDBACK;
            let peak = sine_through_ladder(&ladder(1_000.0, resonance, 0.0), 1_000.0, 48_000.0);
            let lows = sine_through_ladder(&ladder(1_000.0, resonance, 0.0), 20.0, 48_000.0);
            let (want_peak, want_lows) = (1.0 / (4.0 - k), 1.0 / (1.0 + k));
            assert!((peak / want_peak - 1.0).abs() < 0.02, "resonance {resonance}: the cutoff at {peak}");
            assert!((lows / want_lows - 1.0).abs() < 0.02, "resonance {resonance}: the lows at {lows}");
        }
    }

    /// Every cutoff, resonance and drive, at every sample rate, with a
    /// full-scale square wave, with one at the cutoff, and with the settings
    /// jumping about: every sample is finite and within twice the most the
    /// ladder raises a sine, and it falls silent once the input stops.
    #[test]
    fn the_ladder_stays_stable_and_bounded_everywhere() {
        let bound = 2.0 / (4.0 - MAX_FEEDBACK);
        let cutoffs = [0.0, 20.0, 200.0, 2_000.0, 12_000.0, 20_000.0, 1e9, f32::NAN];
        let resonances = [0.0, 0.5, 1.0, f32::NAN];
        let drives = [0.0, 0.5, 1.0, f32::NAN];
        for sample_rate in SAMPLE_RATES {
            for &cutoff in &cutoffs {
                for &resonance in &resonances {
                    for &drive in &drives {
                        let c = LadderCoefficients::new(&ladder(cutoff, resonance, drive), sample_rate);
                        // Half a cycle of a square at the cutoff, or of
                        // one at 648 Hz at 48 kHz.
                        let at_cutoff = if cutoff.is_finite() && cutoff >= 20.0 {
                            ((sample_rate / cutoff.min(MAX_CUTOFF_SHARE * sample_rate) / 2.0) as usize).max(1)
                        } else {
                            37
                        };
                        for half in [37, at_cutoff] {
                            let mut filter = Ladder::default();
                            for i in 0..8_192 {
                                let x = if (i / half) % 2 == 0 { 1.0 } else { -1.0 };
                                let y = filter.process(x, &c);
                                assert!(
                                    y.is_finite() && y.abs() <= bound,
                                    "{cutoff} Hz, resonance {resonance}, drive {drive}, {sample_rate} Hz, \
                                     a square {half} samples a half: sample {i} is {y}"
                                );
                            }
                        }
                    }
                }
            }
            // The settings jumping about every 7 samples, then silence.
            let mut filter = Ladder::default();
            let mut turn = 0usize;
            for i in 0..200_000 {
                if i % 7 == 0 {
                    turn += 1;
                }
                let settings = ladder(cutoffs[turn % 6], resonances[turn % 3], drives[turn % 3]);
                let c = LadderCoefficients::new(&settings, sample_rate);
                let x = if i < 100_000 && (i / 37) % 2 == 0 { 1.0 } else if i < 100_000 { -1.0 } else { 0.0 };
                let y = filter.process(x, &c);
                assert!(y.is_finite() && y.abs() <= bound, "moving, {sample_rate} Hz: sample {i} is {y}");
            }
            let c = LadderCoefficients::new(&ladder(1_000.0, 0.5, 0.0), sample_rate);
            for _ in 0..sample_rate as usize {
                filter.process(0.0, &c);
            }
            assert_eq!(filter.process(0.0, &c), 0.0, "{sample_rate} Hz: the ladder does not fall silent");
            assert_eq!(filter.s, [0.0; 4], "{sample_rate} Hz: the ladder does not fall silent");
        }
    }

    /// Full drive keeps a full-scale input's lows at full scale with no
    /// resonance, lifts a quiet one, and squeezes the resonance's peak.
    #[test]
    fn the_ladders_drive_saturates_softly() {
        let full = |resonance: f32, drive: f32, hz: f32, level: f32| {
            let c = LadderCoefficients::new(&ladder(1_000.0, resonance, drive), 48_000.0);
            let mut filter = Ladder::default();
            let mut peak = 0.0f32;
            for i in 0..48_000 {
                let x = level * (std::f64::consts::TAU * f64::from(hz) * f64::from(i) / 48_000.0).sin() as f32;
                let y = filter.process(x, &c);
                if i > 43_200 {
                    peak = peak.max(y.abs());
                }
            }
            peak
        };
        let lows = full(0.0, 1.0, 20.0, 1.0);
        assert!(lows <= 1.0 + 1e-3 && lows > 0.95, "full drive takes full-scale lows to {lows}");
        let quiet = full(0.0, 1.0, 20.0, 0.1);
        assert!(quiet > 0.5, "full drive leaves a quiet input at {quiet}");
        assert!((full(0.0, 0.0, 20.0, 0.1) - 0.1).abs() < 0.005, "no drive changes a quiet input");
        let squeezed = full(1.0, 1.0, 1_000.0, 1.0);
        assert!(squeezed < 1.0, "full drive leaves the full resonance's peak at {squeezed}");
    }

    #[test]
    fn the_routing_choices_are_in_order() {
        let names: Vec<_> =
            (0..FilterRouting::variant_count()).map(|i| FilterRouting::from_index(i).name()).collect();
        assert_eq!(names, ["Series", "Parallel"]);
        assert_eq!(FilterRouting::Parallel.to_index(), 1);
    }

    #[test]
    fn the_type_choices_are_in_order() {
        let names: Vec<_> = (0..FilterType::variant_count()).map(|i| FilterType::from_index(i).name()).collect();
        assert_eq!(names, ["Low Pass", "High Pass", "Band Pass", "Notch"]);
        assert_eq!(FilterType::Notch.to_index(), 3);
    }

    /// A voice's coefficients, worked out part by part, are what `new`
    /// gives, to the bit, as each part changes and holds still.
    #[test]
    fn voice_coefficients_are_the_shared_ones() {
        let mut voice = VoiceCoefficients::default();
        for sample_rate in SAMPLE_RATES {
            for (cutoff, resonance, drive) in
                [(1_000.0, 0.3, 0.0), (1_000.0, 0.3, 0.0), (55.5, 0.3, 0.7), (55.5, 1.0, 0.7), (f32::NAN, -1.0, 2.0)]
            {
                let one = FilterSettings { response: 0, cutoff, resonance, drive };
                let two = Filter2Settings { on: true, routing: 0, cutoff, resonance, drive };
                voice.aim([true, true], (&one, &two), (&one, &two), sample_rate, 32.0, true);
                let shared = format!("{:?}", Coefficients::new(&one, sample_rate));
                assert_eq!(format!("{:?}", voice.filter(&one)), shared);
                let shared = format!("{:?}", LadderCoefficients::new(&two, sample_rate));
                assert_eq!(format!("{:?}", voice.ladder(&two)), shared);
                // Aimed where they are, they stay there, to the bit.
                voice.aim([true, true], (&one, &two), (&one, &two), sample_rate, 32.0, false);
                voice.advance();
                assert_eq!(format!("{:?}", voice.filter(&one)), format!("{:?}", Coefficients::new(&one, sample_rate)));
            }
        }
    }

    /// Aimed from one cutoff and resonance to another, a voice's filters go
    /// there evenly over the samples given, from the first's coefficients,
    /// and land on the second's.
    #[test]
    fn voice_coefficients_glide_from_one_setting_to_another() {
        let sample_rate = 48_000.0;
        let (low, high) = (500.0, 4_000.0);
        let one = |cutoff, resonance| FilterSettings { response: 0, cutoff, resonance, drive: 0.0 };
        let two = |cutoff| Filter2Settings { on: true, routing: 0, cutoff, resonance: 0.5, drive: 0.0 };
        let (from_1, to_1, from_2, to_2) = (one(low, 0.0), one(high, 0.8), two(low), two(high));
        let mut voice = VoiceCoefficients::default();
        voice.aim([true, true], (&from_1, &from_2), (&to_1, &to_2), sample_rate, 4.0, false);
        let (g_from, g_to) = (prewarp(low, sample_rate), prewarp(high, sample_rate));
        let (k_from, k_to) = (damping(0.0), damping(0.8));
        let first = voice.filter(&to_1);
        assert!((first.k - k_from).abs() < 1e-6, "{} not {k_from}", first.k);
        let mut last_k = first.k;
        for n in 1..=4_u8 {
            voice.advance();
            let share = f32::from(n) / 4.0;
            let ladder = voice.ladder(&to_2);
            let g = g_from + (g_to - g_from) * share;
            assert!((ladder.g - g / (1.0 + g)).abs() < 1e-5, "sample {n}: {}", ladder.g);
            let k = voice.filter(&to_1).k;
            assert!((k - (k_from + (k_to - k_from) * share)).abs() < 1e-5, "sample {n}: {k}");
            assert!(k < last_k, "the damping does not fall evenly");
            last_k = k;
        }
        // Aimed again from where they are, they start there.
        voice.aim([true, true], (&from_1, &from_2), (&to_1, &to_2), sample_rate, 4.0, false);
        assert!((voice.filter(&to_1).k - k_to).abs() < 1e-5);
        // Let go and aimed again, they start from the settings given.
        voice.release();
        voice.aim([true, false], (&from_1, &from_2), (&to_1, &to_2), sample_rate, 4.0, false);
        assert!((voice.filter(&to_1).k - k_from).abs() < 1e-6);
    }
}
