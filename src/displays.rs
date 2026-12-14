//! The pictures on the oscillator screens, drawn from the factory tables as
//! Slint path strings. The editor draws them, never the audio thread.
//!
//! A screen shows its table as a stack of frames in perspective, the first in
//! front and the last at the back, and the wave Osc A or Osc B plays now as a
//! bright trace at its place in the stack: the two frames either side of the
//! position, mixed the way the oscillator mixes them. The stack only changes
//! with the table, the trace with the table and the position.
//!
//! The paths are in the screen's 504 x 98 viewbox (`ui/main.slint`,
//! `Oscillator`).
//!
//! The GRAIN section's screen shows the source a slot's grains read, left to
//! right as its read head goes through it: a table as one long read through
//! its frames, a few cycles of each, or a sample's level. Over it, each grain
//! sounding is a small bell ([`bell`]). Those paths are in the grain screen's
//! 246 x 170 viewbox (`ui/main.slint`, `Granular`).

#![allow(clippy::cast_precision_loss)]

use std::fmt::Write as _;

use crate::wavetable::Wavetable;

/// How many of a table's frames the stack shows: every third of the 49
/// frames in a factory table, the first and the last among them.
pub const STACK_FRAMES: usize = 17;
/// Points along each drawn wave.
const POINTS: usize = 121;
/// The mipmap level drawn: up to the 64th harmonic, about what 121 points
/// can show.
const LEVEL: usize = 4;

/// A table's stack: each shown frame's outline, and the filled skirt under
/// it that hides the frames behind. The first frame is first.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stack {
    pub lines: Vec<String>,
    pub skirts: Vec<String>,
}

/// The stack of frames for `table`.
#[must_use]
pub fn stack(table: &Wavetable) -> Stack {
    let frames = table.frames();
    let mut stack = Stack::default();
    for shown in 0..STACK_FRAMES {
        let depth = shown as f32 / (STACK_FRAMES - 1) as f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let frame = (depth * frames.saturating_sub(1) as f32).round() as usize;
        let wave = samples(table, frame);
        let points = place(&wave, depth);
        stack.lines.push(path(&points, None));
        let floor = floor(depth);
        stack.skirts.push(path(&points, Some(floor)));
    }
    stack
}

/// The wave at `position` in `table`, 0 to 1, as a trace at its depth in
/// the stack.
#[must_use]
pub fn trace(table: &Wavetable, position: f32) -> String {
    let position = if position.is_nan() { 0.0 } else { position.clamp(0.0, 1.0) };
    let last = table.frames().saturating_sub(1);
    let x = position * last as f32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let below = (x as usize).min(last);
    let mix = x - below as f32;
    let wave = if below == last || mix <= 0.0 {
        samples(table, below)
    } else {
        let (a, b) = (samples(table, below), samples(table, below + 1));
        let mut wave = [0.0; POINTS];
        for ((out, a), b) in wave.iter_mut().zip(a).zip(b) {
            *out = a + (b - a) * mix;
        }
        wave
    };
    path(&place(&wave, position), None)
}

/// The grain screen's size: its viewbox.
pub const GRAIN_WIDTH: f32 = 246.0;
pub const GRAIN_HEIGHT: f32 = 170.0;
/// Where the grain screen's source is centred, and how high it reaches either
/// way: as the stand-in picture (`tools/placeholder_displays.py`) has it.
const GRAIN_MIDDLE: f32 = GRAIN_HEIGHT * 0.54;
const GRAIN_REACH: f32 = 46.0;
/// How many cycles of the table the grain screen shows from its first frame
/// to its last, and the points drawn for each.
const READ_CYCLES: usize = 16;
const READ_POINTS: usize = 16;
/// Columns across the grain screen, for a sample's level.
const SAMPLE_COLUMNS: usize = 123;

/// `table` on the grain screen, as one slow read through its frames: the
/// wave at each place in the table, a few cycles at a time, filled down to
/// the middle.
#[must_use]
pub fn grain_table(table: &Wavetable) -> String {
    let count = READ_CYCLES * READ_POINTS;
    let points: Vec<(f32, f32)> = (0..=count)
        .map(|p| {
            let along = p as f32 / count as f32;
            let phase = (p % READ_POINTS) as f32 / READ_POINTS as f32;
            let wave = wave_at(table, along, phase);
            (GRAIN_WIDTH * along, GRAIN_MIDDLE - GRAIN_REACH * wave)
        })
        .collect();
    let mut out = path(&points, None);
    let _ = write!(out, " L {GRAIN_WIDTH:.1} {GRAIN_MIDDLE:.1} L 0.0 {GRAIN_MIDDLE:.1} Z");
    out
}

/// A sample on the grain screen: its highest and lowest point in each column,
/// as an outline. It is drawn to the screen's full height whatever its level,
/// so a quiet sample shows its shape too. Silence is a flat line.
#[must_use]
pub fn grain_sample(samples: &[f32]) -> String {
    if samples.is_empty() {
        return format!("M 0.0 {GRAIN_MIDDLE:.1} L {GRAIN_WIDTH:.1} {GRAIN_MIDDLE:.1}");
    }
    let finite = |s: f32| if s.is_finite() { s } else { 0.0 };
    let loudest = samples.iter().fold(0.0f32, |loudest, &s| loudest.max(finite(s).abs()));
    let scale = if loudest > 0.0 { GRAIN_REACH / loudest } else { 0.0 };
    let mut top = Vec::with_capacity(SAMPLE_COLUMNS);
    let mut bottom = Vec::with_capacity(SAMPLE_COLUMNS);
    for column in 0..SAMPLE_COLUMNS {
        let from = column * samples.len() / SAMPLE_COLUMNS;
        let to = ((column + 1) * samples.len() / SAMPLE_COLUMNS).max(from + 1).min(samples.len());
        let (low, high) = samples[from.min(samples.len() - 1)..to]
            .iter()
            .fold((f32::MAX, f32::MIN), |(low, high), &s| (low.min(finite(s)), high.max(finite(s))));
        let x = GRAIN_WIDTH * column as f32 / (SAMPLE_COLUMNS - 1) as f32;
        top.push((x, GRAIN_MIDDLE - high * scale));
        bottom.push((x, GRAIN_MIDDLE - low * scale));
    }
    top.extend(bottom.into_iter().rev());
    let mut out = path(&top, None);
    out.push_str(" Z");
    out
}

/// A grain on the grain screen: a bell, a window's shape, `half` wide either
/// side of `x` and `height` tall, standing on `base`.
#[must_use]
pub fn bell(x: f32, base: f32, half: f32, height: f32) -> String {
    const STEPS: usize = 12;
    let points: Vec<(f32, f32)> = (0..=STEPS)
        .map(|s| {
            let u = s as f32 / STEPS as f32;
            let rise = 0.5 - 0.5 * (std::f32::consts::TAU * u).cos();
            (x - half + 2.0 * half * u, base - height * rise)
        })
        .collect();
    path(&points, None)
}

/// The wave `phase` of the way through its cycle, at `position` in `table`
/// (both 0 to 1): the two frames either side mixed, as the oscillator mixes
/// them.
fn wave_at(table: &Wavetable, position: f32, phase: f32) -> f32 {
    let last = table.frames().saturating_sub(1);
    let x = position.clamp(0.0, 1.0) * last as f32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let below = (x as usize).min(last);
    let mix = x - below as f32;
    let read = |frame: usize| {
        let cycle = table.cycle(frame, LEVEL);
        let at = phase * cycle.len() as f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let i = at as usize;
        let t = at - i as f32;
        let (a, b) = (cycle[i % cycle.len()], cycle[(i + 1) % cycle.len()]);
        a + (b - a) * t
    };
    let from = read(below);
    let wave = if below < last && mix > 0.0 { from + (read(below + 1) - from) * mix } else { from };
    if wave.is_nan() { 0.0 } else { wave.clamp(-1.0, 1.0) }
}

/// One cycle of `frame`, at [`POINTS`] evenly spaced phases from 0 to 1.
fn samples(table: &Wavetable, frame: usize) -> [f32; POINTS] {
    let cycle = table.cycle(frame, LEVEL);
    let len = cycle.len();
    let mut wave = [0.0; POINTS];
    for (p, out) in wave.iter_mut().enumerate() {
        let x = p as f32 * len as f32 / (POINTS - 1) as f32;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let i = x as usize;
        let mix = x - i as f32;
        let (a, b) = (cycle[i % len], cycle[(i + 1) % len]);
        *out = a + (b - a) * mix;
    }
    wave
}

/// Perspective: the further back a frame is (`depth` 0 at the front to 1 at
/// the back), the higher, further right and smaller it sits.
struct Place {
    left: f32,
    width: f32,
    base: f32,
    amp: f32,
}

fn placement(depth: f32) -> Place {
    let near = 1.0 - 0.22 * depth;
    Place { left: 34.0 + 96.0 * depth, width: 420.0 * near, base: 72.0 - 34.0 * depth, amp: 23.0 * near }
}

/// Where a frame's skirt ends, just under its lowest point.
fn floor(depth: f32) -> f32 {
    let at = placement(depth);
    at.base + at.amp + 3.0
}

/// A wave's points on the screen. Waves are drawn at full scale: the factory
/// tables are normalized to it, and anything past it is kept to it.
fn place(wave: &[f32; POINTS], depth: f32) -> Vec<(f32, f32)> {
    let at = placement(depth);
    wave.iter()
        .enumerate()
        .map(|(p, &s)| {
            let s = if s.is_nan() { 0.0 } else { s.clamp(-1.0, 1.0) };
            (at.left + at.width * p as f32 / (POINTS - 1) as f32, at.base - at.amp * s)
        })
        .collect()
}

/// `points` as path commands, closed down to `floor` and back for a skirt.
fn path(points: &[(f32, f32)], floor: Option<f32>) -> String {
    let mut out = String::with_capacity(points.len() * 13 + 40);
    for (i, (x, y)) in points.iter().enumerate() {
        let _ = write!(out, "{} {x:.1} {y:.1} ", if i == 0 { "M" } else { "L" });
    }
    if let (Some(floor), Some(&(first, _)), Some(&(last, _))) = (floor, points.first(), points.last()) {
        let _ = write!(out, "L {last:.1} {floor:.1} L {first:.1} {floor:.1} Z");
    }
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::factory_tables::{factory_tables, TableChoice};
    use aura::prelude::ParamEnum;

    /// The screen's viewbox (`ui/main.slint`, `Oscillator`).
    const VIEW_WIDTH: f32 = 504.0;
    const VIEW_HEIGHT: f32 = 98.0;

    /// The numbers in a path, in pairs.
    fn coordinates(path: &str) -> Vec<(f32, f32)> {
        let numbers: Vec<f32> = path
            .split_whitespace()
            .filter(|word| !matches!(*word, "M" | "L" | "Z"))
            .map(|word| word.parse().unwrap_or_else(|_| panic!("{word} in {path}")))
            .collect();
        assert_eq!(numbers.len() % 2, 0, "{path}");
        numbers.chunks_exact(2).map(|pair| (pair[0], pair[1])).collect()
    }

    #[test]
    fn every_factory_table_draws_inside_the_screen() {
        for (name, table) in TableChoice::variant_names().iter().zip(factory_tables()) {
            let stack = stack(table);
            assert_eq!(stack.lines.len(), STACK_FRAMES, "{name}");
            assert_eq!(stack.skirts.len(), STACK_FRAMES, "{name}");
            let traces = [0.0, 0.3, 0.5, 1.0].map(|position| trace(table, position));
            for path in stack.lines.iter().chain(&stack.skirts).chain(&traces) {
                assert!(path.starts_with("M "), "{name}: {path}");
                for (x, y) in coordinates(path) {
                    assert!((0.0..=VIEW_WIDTH).contains(&x), "{name}: x {x}");
                    assert!((0.0..=VIEW_HEIGHT).contains(&y), "{name}: y {y}");
                }
            }
            for skirt in &stack.skirts {
                assert!(skirt.ends_with(" Z"), "{name}: {skirt}");
            }
        }
    }

    /// The trace at a shown frame's position is that frame's line, and the
    /// first and last frames are the table's first and last.
    #[test]
    fn the_trace_is_the_frame_at_the_position() {
        for table in factory_tables() {
            let stack = stack(table);
            let last = (STACK_FRAMES - 1) as f32;
            for shown in [0, 1, 8, STACK_FRAMES - 1] {
                assert_eq!(trace(table, shown as f32 / last), stack.lines[shown]);
            }
            assert_eq!(table.frames(), 49);
        }
    }

    /// Each table looks different, and frames differ within a table.
    #[test]
    fn the_pictures_follow_the_table_and_the_position() {
        let tables = factory_tables();
        let stacks: Vec<Stack> = tables.iter().map(stack).collect();
        for (i, a) in stacks.iter().enumerate() {
            for b in &stacks[i + 1..] {
                assert_ne!(a, b);
            }
            assert_ne!(a.lines[0], a.lines[STACK_FRAMES - 1]);
        }
        let table = &tables[TableChoice::SineToSquare.to_index()];
        assert_ne!(trace(table, 0.0), trace(table, 0.51));
        // Out of range is the nearest end.
        assert_eq!(trace(table, -1.0), trace(table, 0.0));
        assert_eq!(trace(table, 2.0), trace(table, 1.0));
        assert_eq!(trace(table, f32::NAN), trace(table, 0.0));
    }

    /// Every table, any sample and any grain draw inside the grain screen.
    #[test]
    fn the_grain_screen_draws_inside_itself() {
        let inside = |path: &str| {
            for (x, y) in coordinates(path) {
                assert!((0.0..=GRAIN_WIDTH).contains(&x), "x {x} in {path}");
                assert!((0.0..=GRAIN_HEIGHT).contains(&y), "y {y} in {path}");
            }
        };
        for table in factory_tables() {
            let read = grain_table(table);
            assert!(read.starts_with("M ") && read.ends_with(" Z"), "{read}");
            inside(&read);
        }
        let ramp: Vec<f32> = (0..10_000).map(|i| i as f32 / 5_000.0 - 1.0).collect();
        let odd = [f32::NAN, 3.0, -0.5, f32::INFINITY];
        for samples in [&ramp[..], &[0.0; 4][..], &[0.25][..], &odd[..], &[][..]] {
            let level = grain_sample(samples);
            assert!(level.starts_with("M "), "{level}");
            inside(&level);
        }
        inside(&bell(120.0, 140.0, 15.0, 18.0));
    }

    /// A sample's level fills the screen's height at its loudest, whatever
    /// that is, and follows the sample from left to right.
    #[test]
    fn a_sample_is_drawn_at_its_place_and_level() {
        // Silent, then a quiet burst at the end.
        let mut samples = vec![0.0; 9_000];
        samples.extend([0.1, -0.1].repeat(500));
        let points = coordinates(&grain_sample(&samples));
        assert_eq!(points.len(), 2 * SAMPLE_COLUMNS);
        let (first, last) = (points[0], points[SAMPLE_COLUMNS - 1]);
        assert!((first.1 - GRAIN_MIDDLE).abs() < 0.1, "silence is flat: {first:?}");
        assert!((last.1 - (GRAIN_MIDDLE - GRAIN_REACH)).abs() < 0.1, "the burst reaches the top: {last:?}");
        assert!((points[SAMPLE_COLUMNS].1 - (GRAIN_MIDDLE + GRAIN_REACH)).abs() < 0.1, "and the bottom");
    }

    /// The long read starts on the first frame and ends on the last: a sine
    /// to a square for the first factory table.
    #[test]
    fn the_long_read_goes_through_the_frames() {
        let table = &factory_tables()[TableChoice::SineToSquare.to_index()];
        // Against each wave's own height at a quarter, as a frame's level is
        // set by the loudest of its mipmap levels (for a square, the bare
        // fundamental at 4/pi): a sine is at sin(45°) = 0.71 of its peak an
        // eighth of the way along, a square's flat top already there.
        let shape = |position| wave_at(table, position, 0.125) / wave_at(table, position, 0.25);
        assert!((wave_at(table, 0.0, 0.25) - 1.0).abs() < 0.02);
        assert!((shape(0.0) - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "a sine is round at the start");
        assert!(shape(1.0) > 0.95, "a square is flat on top at the end");
        assert_eq!(wave_at(table, 2.0, 0.3), wave_at(table, 1.0, 0.3));
        assert_eq!(wave_at(table, f32::NAN, 0.3), wave_at(table, 0.0, 0.3));
        assert_ne!(grain_table(table), grain_table(&factory_tables()[TableChoice::VowelWalk.to_index()]));
    }

    /// A bell stands on its base, peaks at its middle and spans its width.
    #[test]
    fn a_grain_is_a_bell() {
        let points = coordinates(&bell(100.0, 150.0, 10.0, 20.0));
        assert_eq!(points.first(), Some(&(90.0, 150.0)));
        assert_eq!(points.last(), Some(&(110.0, 150.0)));
        assert_eq!(points[6], (100.0, 130.0));
    }

    /// A sine, the first frame of the first table, crosses the middle at its
    /// start and peaks a quarter of the way along, above the middle.
    #[test]
    fn a_sine_is_drawn_as_a_sine() {
        let sine = &factory_tables()[TableChoice::SineToSquare.to_index()];
        let points = coordinates(&trace(sine, 0.0));
        assert_eq!(points.len(), POINTS);
        let base = placement(0.0).base;
        assert!((points[0].1 - base).abs() < 0.2, "{:?}", points[0]);
        let top = points[(POINTS - 1) / 4];
        assert!((top.1 - (base - placement(0.0).amp)).abs() < 0.3, "{top:?}");
    }
}
