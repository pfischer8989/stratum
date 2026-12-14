//! Warp: bends the way a wavetable oscillator reads its cycle, before its
//! wave is heard. Each oscillator slot has a warp mode and one control, its
//! amount, from 0 to 1. Off, the first mode, reads the cycle as it always
//! has: the oscillator never looks at the amount, so every sound made before
//! there were warps is unchanged to the bit.
//!
//! Every mode is written fresh, from textbook techniques:
//!
//! - **Bend** reads the cycle along a curve, `p / (p + c(1 - p))`, slow at the
//!   start and fast at the end: the wave's features crowd towards the end of
//!   the cycle. `c` goes from 1 (a straight line, no bend) up to 8 (2 to the
//!   [`BEND_OCTAVES`]).
//! - **Sync** reads the cycle `r` times as fast and starts it again with each
//!   cycle of the note: hard sync. `r` goes from 1 up to 16 (2 to the
//!   [`SYNC_OCTAVES`]). On high notes the sped-up read is slowed smoothly
//!   before it nears the Nyquist frequency: up to [`SYNC_KNEE`] of a cycle a
//!   sample it is as fast as `r` says, and past that it gets ever closer to,
//!   but never reaches, [`SYNC_TOP`] (see [`sync_ratio`]). Where it starts
//!   again, both the jump and the bend in the wave's slope are smoothed over
//!   two samples either side (see [`blep`] and [`blamp`]), so it aliases
//!   less.
//! - **Formant** squeezes the whole cycle into the first `1 / r` of each
//!   cycle of the note and holds the cycle's first value for the rest:
//!   the wave's spectrum moves up by `r` while the pitch stays. `r` goes
//!   from 1 up to 8 (2 to the [`FORMANT_OCTAVES`]). Its DC offset is taken
//!   out.
//! - **FM** moves the read phase by the other oscillator's wave (phase
//!   modulation): Osc A by Osc B's and Osc B by Osc A's. The modulator is
//!   the other slot's plain wavetable wave, at its table and position, at full
//!   scale and with no warp of its own, whatever its level or mode, so the
//!   two never feed back into each other. Each unison copy reads it at that
//!   copy's own pitch and phase, whatever the other slot's unison. At an amount of 1 a full-scale
//!   modulator moves the phase by up to [`FM_DEPTH`] cycles either way (2π
//!   radians), in a straight line with the amount.
//! - **Quantize** reads the cycle in steps, each the middle of its step:
//!   from 2048 steps a cycle at an amount of 0 down to 2 at 1, halving
//!   evenly across the amount.
//! - **Spectral** stretches the wave's spectrum: harmonic `k` moves to
//!   `k^e`, with `e` from 1 (no stretch) up to 1 + [`SPECTRAL_STRETCH`],
//!   in a straight line with the amount, while the pitch stays. That moves
//!   harmonics rather than the read, so it is not a phase warp: each voice
//!   makes its own stretched cycle from the table's spectra and reads that
//!   (see `crate::spectral`).
//!
//! A warp can read the cycle faster than the note's pitch does, which would
//! bring harmonics past the Nyquist frequency. The oscillator reads a table
//! level with fewer harmonics as the read speeds up, blending smoothly
//! between levels (see `Oscillator::levels`). What is left aliases: what is
//! left of hard sync's jump, Quantize's steps, and FM on the highest notes,
//! where even a sine is too much. A test measures and prints Sync's and
//! FM's aliasing on a high note.
//!
//! In granular mode the warp does nothing: grains read their table or sample
//! as they always have. While a slot crossfades between the two modes, the
//! wavetable side of the crossfade is warped.
//!
//! The modes' order is part of the saved-project contract: a later mode goes
//! at the end, after Spectral, as Spectral went after Quantize.

#![allow(clippy::cast_precision_loss)]

use aura::prelude::*;

/// An oscillator slot's warp mode. Osc A's and Osc B's Warp Mode parameters
/// list them in this order, and saved projects depend on the names and the
/// order: new ones go at the end.
#[derive(Debug, ParamEnum)]
pub enum WarpMode {
    Off,
    Bend,
    Sync,
    Formant,
    #[name = "FM"]
    Fm,
    Quantize,
    Spectral,
}

/// How many [`WarpMode`]s there are.
pub const WARP_MODES: usize = 7;

/// How far each mode goes at an amount of 1. Bend's curve gets up to 2 to the
/// [`BEND_OCTAVES`] times as steep at the end of the cycle.
pub const BEND_OCTAVES: f32 = 3.0;
/// Sync reads the cycle up to 2 to the [`SYNC_OCTAVES`] times as fast.
pub const SYNC_OCTAVES: f32 = 4.0;
/// How fast Sync's sped-up read goes before it is slowed, in cycles of the
/// wave a sample, and how fast it can never quite reach: 0.4 and 0.45 are
/// 19.2 and 21.6 kHz at 48 kHz, just below the Nyquist frequency's 0.5, so
/// only the highest notes are slowed, where the read used to be capped at
/// the Nyquist frequency.
pub const SYNC_KNEE: f32 = 0.4;
pub const SYNC_TOP: f32 = 0.45;
/// Formant squeezes the cycle into as little as 1 over 2 to the
/// [`FORMANT_OCTAVES`] of the note's cycle.
pub const FORMANT_OCTAVES: f32 = 3.0;
/// FM moves the read phase by up to this many cycles either way for a
/// full-scale modulator.
pub const FM_DEPTH: f32 = 1.0;
/// Quantize's steps a cycle at an amount of 0 and of 1, as powers of two:
/// 2048 and 2.
pub const QUANTIZE_FINEST: f32 = 11.0;
pub const QUANTIZE_COARSEST: f32 = 1.0;
/// Spectral moves harmonic `k` to `k^e`, `e` going up to 1 plus this at an
/// amount of 1: there, harmonic 2 moves to 4, 3 to 9 and 10 to 100.
pub const SPECTRAL_STRETCH: f32 = 1.0;

/// One warp mode at one amount, worked out once a sample for every voice.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Off,
    /// Bend's `c`, from 1 up.
    Bend(f32),
    /// Sync's `r`, from 1 up.
    Sync(f32),
    /// Formant's `r`, from 1 up, and `1 / r`.
    Formant(f32, f32),
    /// FM's depth, in cycles for a full-scale modulator.
    Fm(f32),
    /// Quantize's steps a cycle.
    Quantize(f32),
    /// Spectral's exponent `e`, from 1 up: harmonic `k` moves to `k^e`.
    Spectral(f32),
}

/// A warp, ready to read with: its shape, and how many octaves faster than
/// the note it reads the cycle at most, for picking the table level. Sync's
/// is how fast its read would go before high notes slow it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Warp {
    pub shape: Shape,
    pub octaves: f32,
}

impl Warp {
    pub const OFF: Self = Self { shape: Shape::Off, octaves: 0.0 };

    /// Mode `mode`, as [`WarpMode`]'s index, at `amount` from 0 to 1. An
    /// index past the last mode is Off, and an amount outside 0 to 1 is
    /// taken to the nearer end, NaN to 0.
    ///
    /// Sync, Formant and FM at an amount of 0 are Off: they would read the
    /// plain wave anyway, to the bit (Sync but for the sign of a wave of
    /// exactly 0), so the oscillator reads it straight, and FM does not read
    /// the other oscillator. Spectral at 0 is Off too: it would make the
    /// plain wave again, to within float rounding, so the oscillator reads the
    /// plain wave itself and makes nothing. Bend and Quantize at 0 are not
    /// quite the plain wave, so they stay as they are.
    #[must_use]
    pub fn new(mode: usize, amount: f32) -> Self {
        // Not `clamp`, which would let a NaN through.
        let amount = if amount > 0.0 { amount.min(1.0) } else { 0.0 };
        if amount == 0.0 && matches!(mode, 2..=4 | 6) {
            return Self::OFF;
        }
        let shape = match mode {
            1 => Shape::Bend((BEND_OCTAVES * amount).exp2()),
            2 => Shape::Sync((SYNC_OCTAVES * amount).exp2()),
            3 => {
                let ratio = (FORMANT_OCTAVES * amount).exp2();
                Shape::Formant(ratio, 1.0 / ratio)
            }
            4 => Shape::Fm(FM_DEPTH * amount),
            5 => Shape::Quantize((QUANTIZE_FINEST + (QUANTIZE_COARSEST - QUANTIZE_FINEST) * amount).exp2()),
            6 => Shape::Spectral(1.0 + SPECTRAL_STRETCH * amount),
            _ => Shape::Off,
        };
        let octaves = match shape {
            // Spectral's cycle goes by at the note's speed, and keeps only
            // the harmonics that fit under the Nyquist frequency there.
            Shape::Off | Shape::Quantize(_) | Shape::Spectral(_) => 0.0,
            Shape::Bend(_) => BEND_OCTAVES * amount,
            Shape::Sync(_) => SYNC_OCTAVES * amount,
            Shape::Formant(..) => FORMANT_OCTAVES * amount,
            // A sine modulator at the note's pitch speeds the read up by as
            // much as 1 + 2π times the depth.
            Shape::Fm(depth) => (1.0 + std::f32::consts::TAU * depth).log2(),
        };
        Self { shape, octaves }
    }

    /// Whether it reads the other oscillator's wave.
    #[must_use]
    pub fn is_fm(&self) -> bool {
        matches!(self.shape, Shape::Fm(_))
    }

    /// Whether it is Off: the cycle read as it is.
    #[must_use]
    pub fn is_off(&self) -> bool {
        matches!(self.shape, Shape::Off)
    }

    /// Spectral's exponent, if it is Spectral: a voice then reads its own
    /// stretched cycle, not the table.
    #[must_use]
    pub fn spectral(&self) -> Option<f32> {
        match self.shape {
            Shape::Spectral(exponent) => Some(exponent),
            _ => None,
        }
    }
}

/// The phase Bend reads at `phase`: a curve from 0 to 1, `c` times as steep
/// at its end as a straight line and `1 / c` times at its start.
#[inline]
#[must_use]
pub fn bend(phase: f32, c: f32) -> f32 {
    phase / (phase + c * (1.0 - phase))
}

/// The phase Quantize reads at `phase`: the middle of its step, with `steps`
/// a cycle. With a fractional number of steps the last one is cut short by
/// the end of the cycle, and it reads the middle of what is left of it, so
/// it never reads past the end and wraps round to the start.
#[inline]
#[must_use]
pub fn quantize(phase: f32, steps: f32) -> f32 {
    let start = crate::oscillator::floor(phase * steps) / steps;
    let end = (start + 1.0 / steps).min(1.0);
    0.5 * (start + end)
}

/// How many times as fast Sync reads the cycle for a speed-up of `ratio`, on
/// a note that goes by `step` of a cycle a sample. Up to [`SYNC_KNEE`] of
/// the wave's cycle a sample the read is as fast as `ratio` says. Past that
/// it is slowed, gently at first, so it gets ever closer to [`SYNC_TOP`]
/// without reaching it, and never below the note's own speed: on high notes
/// the top of the amount speeds it up less and less, rather than up to the
/// Nyquist frequency, where the harmonics each jump spreads around the read
/// would fold back.
#[inline]
#[must_use]
pub fn sync_ratio(ratio: f32, step: f32) -> f32 {
    let speed = ratio * step;
    if speed <= SYNC_KNEE {
        return ratio;
    }
    // From 0 at the knee up, and the same curve as `past / (1 + past)` from
    // 0 towards 1: as steep as the speed at the knee, then ever flatter.
    let past = (speed - SYNC_KNEE) / (SYNC_TOP - SYNC_KNEE);
    let speed = SYNC_KNEE + (SYNC_TOP - SYNC_KNEE) * past / (1.0 + past);
    (speed / step).max(1.0)
}

/// A four-point BLEP: what a jump of 1 up is smoothed by, added to the wave
/// `t` samples after the jump, `t` below 0 before it. It spreads the jump
/// over two samples either side, the way a cubic B-spline does, so what is
/// left of it past the Nyquist frequency falls away much faster than with a
/// two-point polyBLEP. It is half a jump down at the jump, and 0 from two
/// samples away.
#[inline]
#[must_use]
pub fn blep(t: f32) -> f32 {
    let u = t.abs();
    let after = if u < 1.0 {
        (((3.0 * u - 8.0) * u * u + 16.0) * u - 12.0) / 24.0
    } else if u < 2.0 {
        let v = 2.0 - u;
        -(v * v) * (v * v) / 24.0
    } else {
        0.0
    };
    // Before the jump it rises to meet it as much as it falls after.
    if t < 0.0 {
        -after
    } else {
        after
    }
}

/// The four-point BLAMP that goes with [`blep`], its integral: what a bend
/// of 1 up in the wave's slope, in full scale a sample, is smoothed by,
/// added to the wave `t` samples after the bend, `t` below 0 before it. It
/// is 7/30 at the bend, the same either side, and 0 from two samples away.
#[inline]
#[must_use]
pub fn blamp(t: f32) -> f32 {
    let u = t.abs();
    if u < 1.0 {
        ((((3.0 * u - 10.0) * u * u + 40.0) * u - 60.0) * u + 28.0) / 120.0
    } else if u < 2.0 {
        let v = 2.0 - u;
        v * v * v * v * v / 120.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modes_are_the_parameters_choices_in_order() {
        let names: Vec<&str> = (0..WarpMode::variant_count()).map(|i| WarpMode::from_index(i).name()).collect();
        assert_eq!(names, ["Off", "Bend", "Sync", "Formant", "FM", "Quantize", "Spectral"]);
        assert_eq!(WarpMode::variant_count(), WARP_MODES);
    }

    /// Each mode at an amount of 0 reads the cycle as it is, or as near as
    /// Bend's straight line and Quantize's finest steps come: Sync, Formant,
    /// FM and Spectral, which would read it as it is, are Off. Off ignores
    /// the amount.
    #[test]
    fn at_an_amount_of_0_each_mode_is_plain() {
        for mode in 0..WARP_MODES {
            let warp = Warp::new(mode, 0.0);
            assert_eq!(warp.octaves, 0.0, "mode {mode}");
            match warp.shape {
                Shape::Off => assert!(matches!(mode, 0 | 2..=4 | 6), "mode {mode} is Off"),
                Shape::Bend(c) => assert_eq!((mode, c), (1, 1.0)),
                Shape::Quantize(steps) => assert_eq!((mode, steps), (5, 2048.0)),
                shape => panic!("mode {mode} at 0 is {shape:?}"),
            }
        }
        // Just above 0, each is itself.
        assert_eq!(Warp::new(2, 1e-6).shape, Shape::Sync((SYNC_OCTAVES * 1e-6).exp2()));
        assert!(matches!(Warp::new(3, 1e-6).shape, Shape::Formant(..)));
        assert!(Warp::new(4, 1e-6).is_fm());
        assert_eq!(Warp::new(6, 1e-6).shape, Shape::Spectral(1.0 + SPECTRAL_STRETCH * 1e-6));
        assert_eq!(Warp::new(6, 0.0).spectral(), None);
        for amount in [0.0, 0.3, 1.0, -5.0, 7.0, f32::NAN, f32::INFINITY] {
            assert_eq!(Warp::new(0, amount), Warp::OFF, "amount {amount}");
        }
        // Past the last mode is Off.
        assert_eq!(Warp::new(WARP_MODES, 0.7), Warp::OFF);
    }

    /// Amounts outside 0 to 1 go to the nearer end, NaN to 0.
    #[test]
    fn amounts_stay_in_range() {
        for mode in 1..WARP_MODES {
            assert_eq!(Warp::new(mode, -1.0), Warp::new(mode, 0.0), "mode {mode}");
            assert_eq!(Warp::new(mode, f32::NAN), Warp::new(mode, 0.0), "mode {mode}");
            assert_eq!(Warp::new(mode, 3.0), Warp::new(mode, 1.0), "mode {mode}");
            assert_eq!(Warp::new(mode, f32::INFINITY), Warp::new(mode, 1.0), "mode {mode}");
        }
        assert_eq!(Warp::new(1, 1.0).shape, Shape::Bend(8.0));
        assert_eq!(Warp::new(2, 1.0).shape, Shape::Sync(16.0));
        assert_eq!(Warp::new(3, 1.0).shape, Shape::Formant(8.0, 0.125));
        assert_eq!(Warp::new(4, 1.0).shape, Shape::Fm(1.0));
        assert_eq!(Warp::new(5, 1.0).shape, Shape::Quantize(2.0));
        assert_eq!(Warp::new(6, 1.0).shape, Shape::Spectral(2.0));
        assert_eq!(Warp::new(6, 0.5).spectral(), Some(1.5));
        assert_eq!(Warp::new(5, 0.5).spectral(), None);
    }

    /// Bend keeps the cycle's ends where they are and never turns back.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn bend_runs_from_0_to_1_without_turning_back() {
        for c in [1.0, 1.5, 3.0, 8.0] {
            assert_eq!(bend(0.0, c), 0.0);
            assert!((bend(1.0, c) - 1.0).abs() < 1e-6);
            let mut last = 0.0;
            for i in 0..=1_000 {
                let phase = bend(i as f32 / 1_000.0, c);
                assert!(phase >= last && phase <= 1.0, "c {c}, at {i}: {phase}");
                last = phase;
            }
        }
    }

    /// Quantize reads the middle of each step, inside the cycle.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn quantize_reads_the_middle_of_each_step() {
        assert_eq!(quantize(0.0, 2.0), 0.25);
        assert_eq!(quantize(0.49, 2.0), 0.25);
        assert_eq!(quantize(0.5, 2.0), 0.75);
        for steps in [2.0, 2.5, 7.3, 64.0, 2048.0] {
            for i in 0..1_000 {
                let phase = i as f32 / 1_000.0;
                let read = quantize(phase, steps);
                assert!((0.0..=1.0).contains(&read), "{steps} steps, at {phase}: {read}");
                assert!((read - phase).abs() <= 0.5 / steps + 1e-6, "{steps} steps, at {phase}: {read}");
            }
        }
    }

    /// The BLEP is half a jump down just after the jump and half a jump up
    /// just before it, so a jump with it added meets in the middle; it is
    /// the same either side but for the sign, has no breaks of its own, and
    /// is 0 from two samples away. A jump of 1 up with it added rises all
    /// the way, never turning back.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_blep_meets_in_the_middle_of_the_jump() {
        assert_eq!(blep(0.0), -0.5);
        assert!((blep(-1e-6) - 0.5).abs() < 1e-5);
        for t in [-3.0, -2.0, 2.0, 2.5, 100.0, f32::NAN] {
            assert_eq!(blep(t), 0.0, "at {t}");
        }
        for edge in [-2.0, -1.0, 1.0, 2.0] {
            assert!((blep(edge - 1e-4) - blep(edge + 1e-4)).abs() < 1e-4, "at {edge}");
        }
        let mut last = f32::NEG_INFINITY;
        for i in -250..=250 {
            let t = i as f32 / 100.0;
            if t != 0.0 {
                assert_eq!(blep(-t), -blep(t), "at {t}");
            }
            let smoothed = (if t < 0.0 { 0.0 } else { 1.0 }) + blep(t);
            assert!(smoothed >= last - 1e-6 && (-1e-6..=1.0 + 1e-6).contains(&smoothed), "at {t}: {smoothed}");
            last = smoothed;
        }
    }

    /// The BLAMP is the BLEP's integral: its slope is the BLEP, it is 7/30
    /// at the bend, the same either side, and 0 from two samples away.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_blamp_is_the_bleps_integral() {
        assert!((blamp(0.0) - 7.0 / 30.0).abs() < 1e-6);
        for t in [-3.0, -2.0, 2.0, 2.5, 100.0, f32::NAN] {
            assert_eq!(blamp(t), 0.0, "at {t}");
        }
        for edge in [-1.0, 1.0] {
            assert!((blamp(edge - 1e-4) - blamp(edge + 1e-4)).abs() < 1e-4, "at {edge}");
        }
        let h = 1e-3;
        for i in -39..=39 {
            let t = i as f32 / 20.0 + 0.025;
            assert_eq!(blamp(-t), blamp(t), "at {t}");
            let slope = (blamp(t + h) - blamp(t - h)) / (2.0 * h);
            assert!((slope - blep(t)).abs() < 1e-3, "at {t}: slope {slope}, BLEP {}", blep(t));
        }
    }

    /// Sync's read is as fast as its ratio says up to the knee, to the bit,
    /// and past it slows smoothly, never reaching the top or turning back as
    /// the ratio rises, and never slower than the note.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn syncs_read_slows_smoothly_short_of_the_top() {
        assert_eq!(sync_ratio(4.0, 0.01), 4.0);
        assert_eq!(sync_ratio(16.0, SYNC_KNEE / 16.0), 16.0);
        assert_eq!(sync_ratio(16.0, 0.0), 16.0);
        for step in [0.005, 0.0125, SYNC_KNEE / 8.0, 0.0436, 0.1, 0.25, 0.4, 0.5] {
            let mut last = 1.0;
            for i in 0..=1_500 {
                let ratio = 1.0 + i as f32 / 100.0;
                let read = sync_ratio(ratio, step);
                assert!((1.0..=ratio).contains(&read), "step {step}, ratio {ratio}: {read}");
                assert!(read * step < SYNC_TOP || read == 1.0, "step {step}, ratio {ratio}: {read}");
                // Never faster than the ratio itself rises, nor backwards.
                assert!(read >= last && read - last <= 0.01 + 1e-5, "step {step}, ratio {ratio}: {read} after {last}");
                last = read;
            }
        }
    }

    /// Every mode picks its table level as it did before Sync's smoothing:
    /// Sync's is its speed-up before high notes slow it, to the bit, 0 at an
    /// amount of 0, as Off's is.
    #[test]
    fn each_mode_picks_its_level_as_before() {
        assert_eq!(Warp::new(2, 0.0).octaves, 0.0);
        assert_eq!(Warp::new(2, 0.0).octaves, Warp::new(0, 0.0).octaves);
        for i in 0..=100u8 {
            let amount = f32::from(i) / 100.0;
            assert_eq!(Warp::new(2, amount).octaves, SYNC_OCTAVES * amount, "amount {amount}");
            assert_eq!(Warp::new(1, amount).octaves, BEND_OCTAVES * amount);
            let formant = if amount == 0.0 { 0.0 } else { FORMANT_OCTAVES * amount };
            assert_eq!(Warp::new(3, amount).octaves, formant);
            let depth = FM_DEPTH * amount;
            let fm = if amount == 0.0 { 0.0 } else { (1.0 + std::f32::consts::TAU * depth).log2() };
            assert_eq!(Warp::new(4, amount).octaves, fm);
            assert_eq!(Warp::new(5, amount).octaves, 0.0);
            assert_eq!(Warp::new(6, amount).octaves, 0.0);
        }
    }
}
