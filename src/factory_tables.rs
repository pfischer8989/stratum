//! The factory wavetables, all made in code.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::OnceLock;

use aura::prelude::ParamEnum;

use crate::fft::Fft;
use crate::wavetable::{Wavetable, FRAME_LEN};

/// Frames in each factory table: 48 steps, so a table through three, four or
/// five waves has a frame exactly on each.
const FRAMES: usize = 49;

/// How a table's frames are made. The first argument is the frame's position
/// in the table, 0 for the first to 1 for the last.
enum Shape {
    /// The wave's value at a phase, 0 to 1.
    Wave(fn(f32, f32) -> f32),
    /// The sine and cosine amplitude of a harmonic, 1 to 1023.
    Harmonics(fn(f32, usize) -> (f32, f32)),
}

/// The factory tables, in the order the host lists them. Saved projects depend
/// on the names and the order: new tables go at the end.
#[derive(Debug, ParamEnum)]
pub enum TableChoice {
    #[name = "Sine to Square"]
    SineToSquare,
    #[name = "Rising Harmonics"]
    RisingHarmonics,
    #[name = "Hollow Harmonics"]
    HollowHarmonics,
    #[name = "Octave Ladder"]
    OctaveLadder,
    #[name = "Organ Bars"]
    OrganBars,
    #[name = "Narrowing Pulse"]
    NarrowingPulse,
    #[name = "Hard Reset"]
    HardReset,
    #[name = "Bent Sine"]
    BentSine,
    #[name = "Folding Sine"]
    FoldingSine,
    #[name = "Sine Staircase"]
    SineStaircase,
    #[name = "Comb Saw"]
    CombSaw,
    #[name = "Resonant Saw"]
    ResonantSaw,
    #[name = "Vowel Walk"]
    VowelWalk,
    #[name = "Struck Bell"]
    StruckBell,
    #[name = "Glass Harmonics"]
    GlassHarmonics,
    #[name = "Noise to Tone"]
    NoiseToTone,
}

fn shape_of(choice: TableChoice) -> Shape {
    match choice {
        TableChoice::SineToSquare => Shape::Harmonics(sine_to_square),
        TableChoice::RisingHarmonics => Shape::Harmonics(rising_harmonics),
        TableChoice::HollowHarmonics => Shape::Harmonics(hollow_harmonics),
        TableChoice::OctaveLadder => Shape::Harmonics(octave_ladder),
        TableChoice::OrganBars => Shape::Harmonics(organ_bars),
        TableChoice::NarrowingPulse => Shape::Wave(narrowing_pulse),
        TableChoice::HardReset => Shape::Wave(hard_reset),
        TableChoice::BentSine => Shape::Wave(bent_sine),
        TableChoice::FoldingSine => Shape::Wave(folding_sine),
        TableChoice::SineStaircase => Shape::Wave(sine_staircase),
        TableChoice::CombSaw => Shape::Harmonics(comb_saw),
        TableChoice::ResonantSaw => Shape::Harmonics(resonant_saw),
        TableChoice::VowelWalk => Shape::Harmonics(vowel_walk),
        TableChoice::StruckBell => Shape::Harmonics(struck_bell),
        TableChoice::GlassHarmonics => Shape::Harmonics(glass_harmonics),
        TableChoice::NoiseToTone => Shape::Harmonics(noise_to_tone),
    }
}

/// The factory tables, one for each [`TableChoice`], which every instance of
/// the plugin shares.
///
/// The first call builds them, which allocates and is slow: make it in `init`
/// and keep what it returns, never call it on the audio thread.
pub fn factory_tables() -> &'static [Wavetable] {
    static TABLES: OnceLock<Vec<Wavetable>> = OnceLock::new();
    TABLES.get_or_init(build)
}

fn build() -> Vec<Wavetable> {
    let fft = Fft::new();
    let mut frames = vec![0.0f32; FRAMES * FRAME_LEN];
    let mut im = vec![0.0f32; FRAME_LEN];
    let build_one = |choice| {
        let shape = shape_of(choice);
        for (i, frame) in frames.chunks_exact_mut(FRAME_LEN).enumerate() {
            let position = i as f32 / (FRAMES - 1) as f32;
            match shape {
                Shape::Wave(wave) => {
                    for (n, sample) in frame.iter_mut().enumerate() {
                        *sample = wave(position, n as f32 / FRAME_LEN as f32);
                    }
                }
                Shape::Harmonics(harmonic) => {
                    frame.fill(0.0);
                    im.fill(0.0);
                    for (h, (re, im)) in frame.iter_mut().zip(&mut im).enumerate().take(FRAME_LEN / 2).skip(1) {
                        let (sine, cosine) = harmonic(position, h);
                        (*re, *im) = (cosine, -sine);
                    }
                    fft.inverse(frame, &mut im);
                }
            }
        }
        let mut table = Wavetable::new(&frames).expect("a factory table has a valid size");
        table.normalize();
        table
    };
    (0..TableChoice::variant_count()).map(TableChoice::from_index).map(build_one).collect()
}

// ---------------------------------------------------------------------------
// Harmonics
// ---------------------------------------------------------------------------

/// The value at `position`, 0 to 1, on a line through evenly spaced `points`.
fn along(points: &[f32], position: f32) -> f32 {
    let x = position * (points.len() - 1) as f32;
    let i = (x as usize).min(points.len() - 2);
    points[i] + (points[i + 1] - points[i]) * (x - i as f32)
}

/// How far the `nth` thing (from 1) of a growing `count` has faded in.
fn faded_in(nth: usize, count: f32) -> f32 {
    (count + 1.0 - nth as f32).clamp(0.0, 1.0)
}

/// A number from 0 to 1 that looks random but is always the same for `seed`
/// (the SplitMix64 mixing step).
fn scramble(seed: u64) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

/// A sine, a triangle, a saw, then a square.
fn sine_to_square(position: f32, h: usize) -> (f32, f32) {
    let n = h as f32;
    let odd = if h % 2 == 1 { 1.0 } else { 0.0 };
    let sign = if h % 4 == 1 { 1.0 } else { -1.0 };
    let sine = if h == 1 { 1.0 } else { 0.0 };
    let triangle = odd * sign * 8.0 / (PI * PI * n * n);
    let saw = 2.0 / (PI * n);
    let square = odd * 4.0 / (PI * n);
    (along(&[sine, triangle, saw, square], position), 0.0)
}

/// A sine that gains harmonics one by one until it is a saw.
fn rising_harmonics(position: f32, h: usize) -> (f32, f32) {
    (faded_in(h, 1024f32.powf(position)) / h as f32, 0.0)
}

/// A sine that gains odd harmonics one by one until it is a square.
fn hollow_harmonics(position: f32, h: usize) -> (f32, f32) {
    let gain = if h % 2 == 1 { faded_in(h.div_ceil(2), 512f32.powf(position)) } else { 0.0 };
    (gain / h as f32, 0.0)
}

/// A sine that gains octaves one by one.
fn octave_ladder(position: f32, h: usize) -> (f32, f32) {
    if !h.is_power_of_two() {
        return (0.0, 0.0);
    }
    let octave = h.ilog2() as usize;
    (faded_in(octave + 1, 1.0 + 9.0 * position) * 0.75f32.powf(octave as f32), 0.0)
}

/// The harmonics of a tonewheel organ's drawbars, pulled out one by one.
fn organ_bars(position: f32, h: usize) -> (f32, f32) {
    const BARS: [usize; 9] = [1, 2, 3, 4, 6, 8, 10, 12, 16];
    let Some(bar) = BARS.iter().position(|&bar| bar == h) else {
        return (0.0, 0.0);
    };
    (faded_in(bar + 1, 1.0 + 8.0 * position) / (1.0 + 0.25 * bar as f32), 0.0)
}

/// Two saws that slide apart, which thins the harmonics like a comb.
fn comb_saw(position: f32, h: usize) -> (f32, f32) {
    let n = h as f32;
    ((PI * n * 0.45 * position).cos() / n, 0.0)
}

/// A saw through a sharp low-pass filter that opens over eight octaves.
fn resonant_saw(position: f32, h: usize) -> (f32, f32) {
    let n = h as f32;
    let ratio = n / 256f32.powf(position);
    let gain = 1.0 / (1.0 - ratio * ratio).hypot(ratio / 6.0);
    (gain / n, 0.0)
}

/// The vowels "ah", "eh", "ee", "oh" and "oo", for a voice at 110 Hz.
fn vowel_walk(position: f32, h: usize) -> (f32, f32) {
    /// Each formant's frequency in each vowel, its width and its gain.
    const FORMANTS: [([f32; 5], f32, f32); 3] = [
        ([730.0, 530.0, 270.0, 570.0, 300.0], 80.0, 1.0),
        ([1090.0, 1840.0, 2290.0, 840.0, 870.0], 100.0, 0.6),
        ([2440.0, 2480.0, 3010.0, 2410.0, 2240.0], 140.0, 0.3),
    ];
    let n = h as f32;
    let formants: f32 = FORMANTS
        .iter()
        .map(|(vowels, width, gain)| {
            let distance = (110.0 * n - along(vowels, position)) / width;
            gain / (1.0 + distance * distance)
        })
        .sum();
    (0.3 / n + formants / n.sqrt(), 0.0)
}

/// A bell from its strike, all its partials ringing, to its last hum.
fn struck_bell(position: f32, h: usize) -> (f32, f32) {
    /// Harmonics near a bell's partials (the hum is the second), and gains.
    const PARTIALS: [(usize, f32); 13] = [
        (1, 0.25),
        (2, 0.7),
        (4, 1.0),
        (5, 0.8),
        (6, 0.5),
        (8, 0.8),
        (11, 0.5),
        (13, 0.4),
        (16, 0.4),
        (21, 0.3),
        (27, 0.25),
        (34, 0.2),
        (43, 0.15),
    ];
    let Some(&(_, gain)) = PARTIALS.iter().find(|(partial, _)| *partial == h) else {
        return (0.0, 0.0);
    };
    (gain * (-0.2 * position * h as f32).exp(), 0.0)
}

/// A sine under a thin cluster of prime harmonics that climbs.
fn glass_harmonics(position: f32, h: usize) -> (f32, f32) {
    const PRIMES: [usize; 15] = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37, 41, 43, 47];
    if h == 1 {
        return (1.0, 0.0);
    }
    let Some(i) = PRIMES.iter().position(|&prime| prime == h) else {
        return (0.0, 0.0);
    };
    let distance = (i as f32 - position * (PRIMES.len() - 1) as f32) / 2.0;
    (0.5 * (-distance * distance).exp(), 0.0)
}

/// One cycle of soft noise, darkening until only a tone is left.
fn noise_to_tone(position: f32, h: usize) -> (f32, f32) {
    let seed = h as u64;
    let loudness = if h == 1 { 1.0 } else { scramble(2 * seed) };
    let amplitude = loudness * (h as f32).powf(-0.5 - 3.5 * position);
    let (sin, cos) = (TAU * scramble(2 * seed + 1)).sin_cos();
    (amplitude * cos, amplitude * sin)
}

// ---------------------------------------------------------------------------
// Waves
// ---------------------------------------------------------------------------

/// A square that narrows to a thin pulse.
fn narrowing_pulse(position: f32, phase: f32) -> f32 {
    if phase < 0.5 - 0.47 * position { 1.0 } else { -1.0 }
}

/// A saw running up to seven and a half times too fast, cut short at the
/// cycle's end: the sound of hard sync.
fn hard_reset(position: f32, phase: f32) -> f32 {
    2.0 * (phase * 7.5f32.powf(position)).fract() - 1.0
}

/// A sine whose first half is squeezed and second half stretched.
fn bent_sine(position: f32, phase: f32) -> f32 {
    let bend = 0.5 - 0.47 * position;
    let bent = if phase < bend { 0.5 * phase / bend } else { 0.5 + 0.5 * (phase - bend) / (1.0 - bend) };
    (TAU * bent).sin()
}

/// A sine driven ever harder into a wave folder.
fn folding_sine(position: f32, phase: f32) -> f32 {
    (FRAC_PI_2 * (1.0 + 6.0 * position) * (TAU * phase).sin()).sin()
}

/// A sine in 64 steps, then fewer, down to the four that make a square.
fn sine_staircase(position: f32, phase: f32) -> f32 {
    let steps = 64.0 * 16f32.powf(-position);
    (TAU * ((phase * steps).floor() + 0.5) / steps).sin()
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::Instant;

    use super::*;
    use crate::test_support::{count_allocations, harmonic_levels};
    use crate::wavetable::{level_harmonics, LEVELS};

    fn named_tables() -> impl Iterator<Item = (&'static str, &'static Wavetable)> {
        TableChoice::variant_names().iter().copied().zip(factory_tables())
    }

    #[test]
    fn the_tables_are_the_same_every_time() {
        let start = Instant::now();
        let built = build();
        let seconds = start.elapsed().as_secs_f32();
        // Straight to stderr, past the test harness, so the CI log has it.
        let _ = writeln!(std::io::stderr(), "built the factory tables in {seconds:.2} s (unoptimized)");
        for (again, (name, first)) in built.iter().zip(named_tables()) {
            assert!(again == first, "{name} came out different");
        }
    }

    #[test]
    fn every_frame_is_finite_and_just_reaches_full_scale() {
        for (name, table) in named_tables() {
            assert_eq!(table.frames(), FRAMES, "{name}");
            for frame in 0..FRAMES {
                let samples = || (0..LEVELS).flat_map(move |level| table.cycle(frame, level));
                assert!(samples().all(|s| s.is_finite()), "{name}, frame {frame}");
                let peak = samples().fold(0.0f32, |peak, s| peak.max(s.abs()));
                assert_eq!(peak, 1.0, "{name}, frame {frame}");
            }
        }
    }

    #[test]
    fn every_table_changes_from_frame_to_frame() {
        for (name, table) in named_tables() {
            for frame in 1..FRAMES {
                assert!(table.cycle(frame - 1, 0) != table.cycle(frame, 0), "{name}, frame {frame}");
            }
        }
    }

    #[test]
    fn no_level_has_a_harmonic_above_its_limit() {
        for (name, table) in named_tables() {
            for frame in [0, FRAMES / 2, FRAMES - 1] {
                for level in 0..LEVELS {
                    let top = level_harmonics(level);
                    let harmonics = harmonic_levels(table.cycle(frame, level));
                    let above = harmonics[top + 1..].iter().fold(0.0f32, |most, &h| most.max(h));
                    assert!(above < 1e-5, "{name}, frame {frame}, level {level}: {above} above harmonic {top}");
                }
            }
        }
    }

    #[test]
    fn built_tables_are_there_without_allocating() {
        factory_tables();
        let (tables, allocations) = count_allocations(factory_tables);
        assert_eq!(tables.len(), TableChoice::variant_count());
        assert_eq!(allocations, 0);
    }
}
