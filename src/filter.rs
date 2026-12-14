//! Filter 1: a state-variable filter with drive, one per voice. It is a low
//! pass, a high pass, a band pass or a notch.
//!
//! This is the textbook analog state-variable filter turned digital with
//! trapezoidal integrators (the "topology-preserving transform"), so its
//! cutoff is where it is set and it stays stable at every cutoff below the
//! Nyquist frequency and every resonance, also while they move. Drive pushes
//! the filter's input into a soft saturation.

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

/// The filter's settings worked out for one sample rate, the same for every
/// voice.
#[derive(Clone, Copy, Debug)]
pub struct Coefficients {
    /// The damping, 1 / Q.
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    /// The drive's gain into the saturation, 0 for none, and the saturation's
    /// level at full scale, which it is divided by.
    drive: f32,
    drive_full_scale: f32,
}

impl Coefficients {
    /// For `settings` at `sample_rate`. Settings out of range are kept within
    /// it, and NaN is the bottom of each range.
    #[must_use]
    pub fn new(settings: &FilterSettings, sample_rate: f32) -> Self {
        // `max` and `min`, not `clamp`, which would let a NaN through.
        let cutoff = settings.cutoff.max(MIN_CUTOFF).min(MAX_CUTOFF).min(MAX_CUTOFF_SHARE * sample_rate);
        let g = (PI * cutoff / sample_rate).tan();
        let resonance = settings.resonance.max(0.0).min(1.0);
        let k = 1.0 / (MIN_Q * (MAX_Q / MIN_Q).powf(resonance));
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let drive = settings.drive.max(0.0).min(1.0) * MAX_DRIVE_GAIN;
        let drive = if drive < MIN_DRIVE_GAIN { 0.0 } else { drive };
        Self { k, a1, a2, a3: g * a2, drive, drive_full_scale: drive.tanh() }
    }

    /// `x` after the drive: as it is with no drive, else a soft saturation
    /// that leaves full scale where it is.
    fn saturate(&self, x: f32) -> f32 {
        if self.drive == 0.0 { x } else { (self.drive * x).tanh() / self.drive_full_scale }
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

    #[test]
    fn the_type_choices_are_in_order() {
        let names: Vec<_> = (0..FilterType::variant_count()).map(|i| FilterType::from_index(i).name()).collect();
        assert_eq!(names, ["Low Pass", "High Pass", "Band Pass", "Notch"]);
        assert_eq!(FilterType::Notch.to_index(), 3);
    }
}
