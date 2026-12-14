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
//!   [`SYNC_OCTAVES`]), but never so far that the sped-up read passes the
//!   Nyquist frequency. The jump where it starts again is smoothed with a
//!   polyBLEP, so it aliases less.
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
//!
//! A warp can read the cycle faster than the note's pitch does, which would
//! bring harmonics past the Nyquist frequency. The oscillator reads a table
//! level with fewer harmonics as the read speeds up, blending smoothly
//! between levels (see `Oscillator::levels`). What is left aliases: hard
//! sync's jump, Quantize's steps, and FM or Sync on the highest notes, where
//! even a sine is too much. A test measures and prints Sync's and FM's
//! aliasing on a high note.
//!
//! In granular mode the warp does nothing: grains read their table or sample
//! as they always have. While a slot crossfades between the two modes, the
//! wavetable side of the crossfade is warped.
//!
//! The modes' order is part of the saved-project contract: a later mode, such
//! as a spectral stretch, goes at the end, after Quantize.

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
}

/// How many [`WarpMode`]s there are.
pub const WARP_MODES: usize = 6;

/// How far each mode goes at an amount of 1. Bend's curve gets up to 2 to the
/// [`BEND_OCTAVES`] times as steep at the end of the cycle.
pub const BEND_OCTAVES: f32 = 3.0;
/// Sync reads the cycle up to 2 to the [`SYNC_OCTAVES`] times as fast.
pub const SYNC_OCTAVES: f32 = 4.0;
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
}

/// A warp, ready to read with: its shape, and how many octaves faster than
/// the note it reads the cycle at most, for picking the table level.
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
    /// the other oscillator. Bend and Quantize at 0 are not quite the plain
    /// wave, so they stay as they are.
    #[must_use]
    pub fn new(mode: usize, amount: f32) -> Self {
        // Not `clamp`, which would let a NaN through.
        let amount = if amount > 0.0 { amount.min(1.0) } else { 0.0 };
        if amount == 0.0 && matches!(mode, 2..=4) {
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
            _ => Shape::Off,
        };
        let octaves = match shape {
            Shape::Off | Shape::Quantize(_) => 0.0,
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

/// A polyBLEP: what a jump of 2 down, the size of a saw's, less this is
/// smoothed by, at `phase` (the note's, from 0 up to 1, the jump at 0) with
/// `step` of a cycle a sample. A jump of `j` up is smoothed by adding
/// `j / 2` times it. Two samples are touched: the one before the jump and
/// the one after. Elsewhere it is 0.
#[inline]
#[must_use]
pub fn poly_blep(phase: f32, step: f32) -> f32 {
    if phase < step {
        let t = phase / step;
        t + t - t * t - 1.0
    } else if phase > 1.0 - step {
        let t = (phase - 1.0) / step;
        t * t + t + t + 1.0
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
        assert_eq!(names, ["Off", "Bend", "Sync", "Formant", "FM", "Quantize"]);
        assert_eq!(WarpMode::variant_count(), WARP_MODES);
    }

    /// Each mode at an amount of 0 reads the cycle as it is, or as near as
    /// Bend's straight line and Quantize's finest steps come: Sync, Formant
    /// and FM, which would read it as it is, are Off. Off ignores the amount.
    #[test]
    fn at_an_amount_of_0_each_mode_is_plain() {
        for mode in 0..WARP_MODES {
            let warp = Warp::new(mode, 0.0);
            assert_eq!(warp.octaves, 0.0, "mode {mode}");
            match warp.shape {
                Shape::Off => assert!(matches!(mode, 0 | 2..=4), "mode {mode} is Off"),
                Shape::Bend(c) => assert_eq!((mode, c), (1, 1.0)),
                Shape::Quantize(steps) => assert_eq!((mode, steps), (5, 2048.0)),
                shape => panic!("mode {mode} at 0 is {shape:?}"),
            }
        }
        // Just above 0, each is itself.
        assert_eq!(Warp::new(2, 1e-6).shape, Shape::Sync((SYNC_OCTAVES * 1e-6).exp2()));
        assert!(matches!(Warp::new(3, 1e-6).shape, Shape::Formant(..)));
        assert!(Warp::new(4, 1e-6).is_fm());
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

    /// The polyBLEP rises from 0 to 1 just before the jump and from -1 back
    /// to 0 just after, so a saw less it meets in the middle of its jump.
    #[test]
    fn the_poly_blep_meets_in_the_middle_of_the_jump() {
        let step = 0.01;
        assert_eq!(poly_blep(0.5, step), 0.0);
        assert_eq!(poly_blep(0.0, step), -1.0);
        assert!((poly_blep(1.0 - 1e-7, step) - 1.0).abs() < 1e-3);
        assert!(poly_blep(1.0 - step + 1e-6, step).abs() < 1e-3);
        assert!(poly_blep(step - 1e-6, step).abs() < 1e-3);
    }
}
