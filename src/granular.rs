//! The granular engine: one voice's cloud of short grains, read from the
//! oscillator's wavetable or from a sample held in memory.
//!
//! A [`GrainCloud`] starts grains at a steady rate, the density, each one a
//! short window's worth of its source. Its pool of [`MAX_GRAINS`] grains lives
//! inside it, so playing allocates nothing and reads no disk. Each oscillator
//! slot of each voice has one, which plays in the slot's granular mode
//! (`crate::synth`).
//!
//! - **Wavetable source.** Each grain plays one place in the table at the
//!   note's pitch, as the wavetable oscillator does, band-limited for its own
//!   pitch. Position picks the frame, as the oscillator's position does. The
//!   read head travels on through the frames, one frame every [`FRAME_LEN`]
//!   samples, turning back at either end of the table. Frame spray scatters
//!   each grain's frame around it; spray scatters where in the cycle it
//!   starts. With no spray, grains start in step with one running cycle, so
//!   overlapping grains add up rather than cancel.
//! - **Sample source.** Each grain plays the sample, looped, from where it
//!   starts, at a speed set by the note: the note whose step is the sample's
//!   `root_step` plays it at its own speed. Position picks the place in the
//!   sample; the read head travels on one of its samples each output sample;
//!   spray scatters each grain's start around it.
//!
//! A grain reads the source it started from to its end, even once new grains
//! start from another: from the wavetable rather than a sample, or from a
//! newly loaded sample (see [`Feed`]). So a cloud moves from one source to
//! another grain by grain, each faded in and out by its window, with no jump.
//!
//! Freeze stops the read head, so a moment of the source holds as a cloud.
//! Every grain is scaled so that, however much they overlap, they add up to
//! about the source's own level.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::sync::OnceLock;

use aura::prelude::ParamEnum;

use crate::oscillator::{wrap_phase, Oscillator};
use crate::synth::Noise;
use crate::wavetable::{level_len, Frames, Wavetable, FRAME_LEN};

/// Grains in each cloud's pool: as many sound at once, at most.
pub const MAX_GRAINS: usize = 32;
/// The shortest and longest grain, in seconds.
pub const MIN_SIZE: f32 = 0.005;
pub const MAX_SIZE: f32 = 0.5;
/// The fewest and most grains started each second. When more would overlap
/// than the pool holds, fewer start: see [`GrainCloud::next`].
pub const MIN_DENSITY: f32 = 1.0;
pub const MAX_DENSITY: f32 = 200.0;
/// The furthest a grain's pitch moves from the note, either way, in semitones.
pub const MAX_TRANSPOSE: f32 = 48.0;
/// The most a grain's pitch is scattered, either way, in cents.
pub const MAX_SCATTER: f32 = 1200.0;
/// The fastest a grain reads a sample: this many of its samples per output
/// sample.
const MAX_RATE: f64 = 256.0;

/// The shape that fades a grain in and out. Osc A's and Osc B's Grain Window
/// parameters list them in this order, and saved projects depend on the names
/// and the order: new ones go at the end.
#[derive(Debug, Default, ParamEnum)]
pub enum Window {
    /// A raised cosine.
    #[default]
    Hann,
    /// A bell curve, six standard deviations wide, brought down to 0 at its
    /// edges.
    Gaussian,
    /// Flat in the middle half, with a raised-cosine quarter at each end.
    Tukey,
    /// A short strike, then a long fall: a raised cosine over the first
    /// twentieth, then a cubic curve down to 0.
    Percussive,
}

impl Window {
    pub const ALL: [Self; 4] = [Self::Hann, Self::Gaussian, Self::Tukey, Self::Percussive];

    /// The window's level `x` of the way through a grain, from 0 to 1.
    fn shape(self, x: f64) -> f64 {
        use std::f64::consts::{PI, TAU};
        // From 0 up to 1 as `x` goes from 0 to `width`.
        let rise = |x: f64, width: f64| 0.5 - 0.5 * (PI * x / width).cos();
        match self {
            Self::Hann => 0.5 - 0.5 * (TAU * x).cos(),
            Self::Gaussian => {
                const SIGMA: f64 = 1.0 / 6.0;
                let bell = |x: f64| (-0.5 * ((x - 0.5) / SIGMA).powi(2)).exp();
                let edge = bell(0.0);
                (bell(x) - edge) / (1.0 - edge)
            }
            Self::Tukey => {
                const TAPER: f64 = 0.25;
                if x < TAPER {
                    rise(x, TAPER)
                } else if x > 1.0 - TAPER {
                    rise(1.0 - x, TAPER)
                } else {
                    1.0
                }
            }
            Self::Percussive => {
                const ATTACK: f64 = 0.05;
                if x < ATTACK {
                    rise(x, ATTACK)
                } else {
                    (1.0 - (x - ATTACK) / (1.0 - ATTACK)).powi(3)
                }
            }
        }
    }
}

/// Points in each window's table, not counting the last, at the window's end.
const WINDOW_POINTS: usize = 1024;

/// A window, looked up rather than worked out sample by sample.
struct WindowTable {
    points: [f32; WINDOW_POINTS + 1],
    /// Its mean level over a grain.
    mean: f32,
}

impl WindowTable {
    fn new(window: Window) -> Self {
        let points: [f32; WINDOW_POINTS + 1] =
            std::array::from_fn(|i| window.shape(i as f64 / WINDOW_POINTS as f64) as f32);
        let mean = points[..WINDOW_POINTS].iter().sum::<f32>() / WINDOW_POINTS as f32;
        Self { points, mean }
    }

    /// The level `x` of the way through a grain, from 0 up to 1.
    #[inline]
    fn at(&self, x: f32) -> f32 {
        let x = x * WINDOW_POINTS as f32;
        // `as` turns anything below 0, and NaN, into 0. Converting in 32 bits
        // gives the same numbers as in 64, with less work.
        let i = (x as u32).min(WINDOW_POINTS as u32 - 1);
        let t = (x - i as f32).clamp(0.0, 1.0);
        let i = i as usize;
        self.points[i] + (self.points[i + 1] - self.points[i]) * t
    }
}

/// Every window's table, in [`Window::ALL`]'s order. Made once, the first time
/// they are asked for, with no heap allocation.
fn window_tables() -> &'static [WindowTable; 4] {
    static TABLES: OnceLock<[WindowTable; 4]> = OnceLock::new();
    TABLES.get_or_init(|| Window::ALL.map(WindowTable::new))
}

/// What a cloud's grains read.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    /// The oscillator's wavetable.
    Wavetable(&'a Wavetable),
    /// Two wavetables, while `playing` takes over from `leaving`: each grain
    /// reads both at its own place and mixes them, `leaving_share` of
    /// `leaving`, as the wavetable oscillator does when its table changes.
    /// Grains place themselves in `playing`.
    Wavetables { playing: &'a Wavetable, leaving: &'a Wavetable, leaving_share: f32 },
    /// One channel of sound, looped. `root_step` is the step, in cycles per
    /// sample, of the note that plays it at its own speed. `id` tells one
    /// sample from another: see [`Feed`].
    Sample { samples: &'a [f32], root_step: f32, id: u32 },
}

impl Source<'_> {
    /// How long the read head takes to go through the source, in samples: a
    /// wavetable's frames are laid end to end.
    fn len(&self) -> usize {
        match self {
            Self::Wavetable(table) | Self::Wavetables { playing: table, .. } => table.frames() * FRAME_LEN,
            Self::Sample { samples, .. } => samples.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Every source a cloud's grains may be reading: new grains start from
/// [`Self::start`], and a grain still sounding from another reads that one to
/// its end.
#[derive(Clone, Copy, Default)]
pub struct Feed<'a> {
    /// The table, or tables, playing: [`Source::Wavetable`] or
    /// [`Source::Wavetables`]. Grains from a table read whichever is here.
    pub table: Option<Source<'a>>,
    /// The samples grains may read, each a [`Source::Sample`]. A grain from
    /// a sample reads the one here with its `id`, or silence if none has it.
    pub samples: [Option<Source<'a>>; 2],
    /// Which of `samples` new grains start from, or `None` for the table.
    pub start_sample: Option<usize>,
}

impl<'a> Feed<'a> {
    /// `source` alone, which new grains start from.
    #[must_use]
    pub fn only(source: Source<'a>) -> Self {
        match source {
            Source::Sample { .. } => Self { samples: [Some(source), None], start_sample: Some(0), ..Self::default() },
            Source::Wavetable(_) | Source::Wavetables { .. } => Self { table: Some(source), ..Self::default() },
        }
    }

    /// What new grains start from, if there is anything.
    fn start(&self) -> Option<Source<'a>> {
        match self.start_sample {
            Some(i) => self.samples.get(i).copied().flatten(),
            None => self.table,
        }
    }
}

/// A [`Feed`] as its grains read it this sample, worked out once for all of
/// them rather than once a grain.
#[derive(Clone, Copy)]
struct Now<'a> {
    /// What grains from a table read.
    tables: Tables<'a>,
    /// The samples, with their IDs, in the feed's order.
    samples: [Option<(u32, &'a [f32])>; 2],
}

/// The table, or tables, grains from a table read: what `Feed::table` holds.
#[derive(Clone, Copy)]
enum Tables<'a> {
    /// None, or a sample, which a table's grain reads as silence.
    Nothing,
    One(Frames<'a>),
    /// `leaving` mixed into `playing` at `share`, above 0 and at most 1.
    Two { playing: Frames<'a>, leaving: Frames<'a>, share: f32 },
}

impl<'a> Now<'a> {
    #[inline]
    fn of(feed: &Feed<'a>) -> Self {
        let tables = match feed.table {
            Some(Source::Wavetable(table)) => Tables::One(table.frames_view()),
            Some(Source::Wavetables { playing, leaving, leaving_share }) if leaving_share > 0.0 => Tables::Two {
                playing: playing.frames_view(),
                leaving: leaving.frames_view(),
                share: leaving_share.min(1.0),
            },
            Some(Source::Wavetables { playing, .. }) => Tables::One(playing.frames_view()),
            Some(Source::Sample { .. }) | None => Tables::Nothing,
        };
        let sample = |source: Option<Source<'a>>| match source {
            Some(Source::Sample { samples, id, .. }) => Some((id, samples)),
            _ => None,
        };
        Self { tables, samples: [sample(feed.samples[0]), sample(feed.samples[1])] }
    }

    /// The first of the samples with ID `id`, as `Feed::find` finds it.
    #[inline]
    fn sample(&self, id: u32) -> Option<&'a [f32]> {
        self.samples.into_iter().flatten().find(|&(i, _)| i == id).map(|(_, samples)| samples)
    }
}

/// What a cloud is set to. Out-of-range values are brought into range, and
/// values that are not numbers are taken as the defaults.
#[derive(Clone, Copy, Debug)]
pub struct GrainSettings {
    /// A grain's length, in seconds, from [`MIN_SIZE`] to [`MAX_SIZE`].
    pub size: f32,
    /// Grains started each second, from [`MIN_DENSITY`] to [`MAX_DENSITY`].
    pub density: f32,
    /// Where grains start, from 0, the source's start, to 1, its end. In a
    /// wavetable it is the frame, as the oscillator's position is.
    pub position: f32,
    /// How far each grain's start is scattered at random, from 0 to 1. At 1
    /// it lands anywhere in a sample, or anywhere in a wavetable's cycle.
    pub spray: f32,
    /// Wavetable only: how far each grain's frame is scattered at random
    /// around the position, from 0 to 1. At 1 it lands anywhere in the table.
    pub frame_spray: f32,
    /// Semitones the grains play above the note, or below it when negative,
    /// up to [`MAX_TRANSPOSE`].
    pub transpose: f32,
    /// How far each grain's pitch is scattered at random, either way, in
    /// cents, up to [`MAX_SCATTER`].
    pub scatter: f32,
    pub window: Window,
    /// Stops the read head where it is.
    pub freeze: bool,
}

/// Starting values only, for the tests and for the parameters to come: not
/// parameter defaults, which are Paul's call.
impl Default for GrainSettings {
    fn default() -> Self {
        Self {
            size: 0.1,
            density: 20.0,
            position: 0.0,
            spray: 0.0,
            frame_spray: 0.0,
            transpose: 0.0,
            scatter: 0.0,
            window: Window::Hann,
            freeze: false,
        }
    }
}

/// `x` kept from `min` to `max`, or `default` if it is not a number.
fn within(x: f32, min: f32, max: f32, default: f32) -> f32 {
    if x.is_nan() {
        default
    } else {
        x.clamp(min, max)
    }
}

impl GrainSettings {
    fn sanitized(&self) -> Self {
        let default = Self::default();
        Self {
            size: within(self.size, MIN_SIZE, MAX_SIZE, default.size),
            density: within(self.density, MIN_DENSITY, MAX_DENSITY, default.density),
            position: within(self.position, 0.0, 1.0, default.position),
            spray: within(self.spray, 0.0, 1.0, default.spray),
            frame_spray: within(self.frame_spray, 0.0, 1.0, default.frame_spray),
            transpose: within(self.transpose, -MAX_TRANSPOSE, MAX_TRANSPOSE, default.transpose),
            scatter: within(self.scatter, 0.0, MAX_SCATTER, default.scatter),
            ..*self
        }
    }
}

/// How a grain reads its source.
#[derive(Clone, Copy, Default)]
enum Read {
    #[default]
    Nothing,
    /// One place in a wavetable: a frame, as [`Oscillator::place`] gives it,
    /// read at the level of the table [`Oscillator::level`] picks for the
    /// grain's pitch. How far the place is from the frame to the next, and
    /// where the grain is in its cycle, are in its [`Pool`].
    Table { frame: usize, level: usize },
    /// A place in a sample, in samples, and how many it moves on each sample,
    /// in the sample with ID `id`.
    Sample { at: f64, rate: f64, id: u32 },
}

/// The cubic curve through the samples on either side of `at`, in a looped
/// sample. Never reads outside `samples`, which must not be empty.
fn read_sample(samples: &[f32], at: f64) -> f32 {
    let len = samples.len();
    let floor = at.floor();
    let t = (at - floor) as f32;
    // `as` turns anything below 0, and NaN, into 0.
    let i = floor as usize % len;
    let sample = |offset: usize| samples[(i + offset) % len];
    // `len - 1` along the loop is one step back.
    let (a, b, c, d) = (sample(len - 1), sample(0), sample(1), sample(2));
    let c1 = c - a / 3.0 - b / 2.0 - d / 6.0;
    let c2 = (a + c) / 2.0 - b;
    let c3 = (d - a) / 6.0 + (b - c) / 2.0;
    ((c3 * t + c2) * t + c1) * t + b
}

/// `x` folded back and forth into 0 to `last`, as a ball between two walls.
fn fold(x: f64, last: f64) -> f64 {
    let y = x.rem_euclid(2.0 * last);
    (if y > last { 2.0 * last - y } else { y }).clamp(0.0, last)
}

/// The four samples around place `i` in `cycle`, a power of two long and
/// looped, from the one before it to the second after: the samples
/// [`Oscillator::read_at`] reads there.
#[inline]
fn around(cycle: &[f32], i: usize) -> [f32; 4] {
    // Away from the cycle's ends, as nearly every place is, they lie side by
    // side.
    if let Some(&[a, b, c, d]) = cycle.get(i.wrapping_sub(1)..i.wrapping_add(3)) {
        return [a, b, c, d];
    }
    // Adding `wrap` steps back one sample.
    let wrap = cycle.len() - 1;
    let sample = |offset: usize| cycle[(i + offset) & wrap];
    [sample(wrap), sample(0), sample(1), sample(2)]
}

/// The samples around a place in a frame, `from`, and around the same place
/// in the next, `to`, each `morph` of the way from one to the other.
#[inline]
fn morphed(from: [f32; 4], to: [f32; 4], morph: f32) -> [f32; 4] {
    let sample = |n: usize| from[n] + (to[n] - from[n]) * morph;
    [sample(0), sample(1), sample(2), sample(3)]
}

/// The cubic curve through the samples around a place in a cycle, from the
/// one before it to the second after, `t` of the way from the second to the
/// third: what [`Oscillator::read_at`] gives there, to within float
/// rounding. It multiplies by a third and a sixth rather than dividing by 3
/// and 6, which can round the last bit the other way, as grains have since
/// they were first made faster.
#[inline]
fn cubic([a, b, c, d]: [f32; 4], t: f32) -> f32 {
    const THIRD: f32 = 1.0 / 3.0;
    const SIXTH: f32 = 1.0 / 6.0;
    // Halving by multiplying is exact.
    let c1 = c - a * THIRD - b * 0.5 - d * SIXTH;
    let c2 = (a + c) * 0.5 - b;
    let c3 = (d - a) * SIXTH + (b - c) * 0.5;
    ((c3 * t + c2) * t + c1) * t + b
}

/// A cloud's pool of grains, one grain a window's worth of its source. It is
/// laid out field by field, grain `k` in element `k` of each array, so that
/// each sample the same arithmetic runs for many grains side by side: see
/// [`Self::next`].
#[derive(Clone, Copy)]
struct Pool {
    read: [Read; MAX_GRAINS],
    window: [Window; MAX_GRAINS],
    /// Samples played, and samples in all: a grain has finished once they
    /// match.
    age: [u32; MAX_GRAINS],
    len: [u32; MAX_GRAINS],
    /// `1 / len`, the share of the grain each sample is.
    step: [f32; MAX_GRAINS],
    /// Its level: what keeps the cloud near the source's own level.
    gain: [f32; MAX_GRAINS],
    /// A grain from a table: where it is in its cycle, from 0 up to 1, and
    /// how far it moves on each sample, as a wavetable [`Oscillator`] at its
    /// pitch is and moves; how many samples its level's cycle has; and how
    /// far its place is from its frame to the next, from 0 up to 1.
    phase: [f32; MAX_GRAINS],
    advance: [f32; MAX_GRAINS],
    cycle_len: [f32; MAX_GRAINS],
    morph: [f32; MAX_GRAINS],
}

impl Pool {
    /// No grain sounding.
    const EMPTY: Self = Self {
        read: [Read::Nothing; MAX_GRAINS],
        window: [Window::Hann; MAX_GRAINS],
        age: [0; MAX_GRAINS],
        len: [0; MAX_GRAINS],
        step: [0.0; MAX_GRAINS],
        gain: [0.0; MAX_GRAINS],
        phase: [0.0; MAX_GRAINS],
        advance: [0.0; MAX_GRAINS],
        cycle_len: [0.0; MAX_GRAINS],
        morph: [0.0; MAX_GRAINS],
    };

    /// Whether grain `k` has finished.
    #[inline]
    fn is_done(&self, k: usize) -> bool {
        self.age[k] >= self.len[k]
    }

    /// The next sample of every grain sounding, added up in the pool's
    /// order, each read from what it reads in `now`: to the bit what the
    /// grains played before the pool was laid out field by field, which the
    /// tests hold it to. A grain whose source is not there, or is of another
    /// kind, plays silence until it finishes.
    ///
    /// It goes through the grains four times. The first and the third do
    /// the same arithmetic for every grain, with nothing to choose between,
    /// so the compiler works it out for several grains at once: first where
    /// each grain is in its window and in its cycle, and third the cubic
    /// curve through the samples around that place, times the window and the
    /// gain. The second gathers each sounding grain's window level and
    /// samples, and moves its read on; the fourth adds the grains up, in
    /// order, as one float after another, as before.
    #[inline]
    fn next(&mut self, now: &Now<'_>, windows: &[WindowTable; 4]) -> f32 {
        let mut lanes = Lanes::EMPTY;
        // Where each grain is in its window, as `WindowTable::at` finds it,
        // and in its cycle, as `Oscillator::read_at` does. `as` turns
        // anything below 0, and NaN, into 0; converting in 32 bits gives the
        // same numbers as in 64.
        for k in 0..MAX_GRAINS {
            let x = self.age[k] as f32 * self.step[k] * WINDOW_POINTS as f32;
            let i = (x as u32).min(WINDOW_POINTS as u32 - 1);
            lanes.window_at[k] = i;
            lanes.window_t[k] = (x - i as f32).clamp(0.0, 1.0);
            let x = self.phase[k] * self.cycle_len[k];
            let i = x as u32;
            lanes.cycle_at[k] = i;
            lanes.cycle_t[k] = x - i as f32;
            let sounding = self.age[k] < self.len[k];
            lanes.sounding[k] = sounding;
            self.age[k] += u32::from(sounding);
        }

        // Each sounding grain's window level and what it reads.
        for k in 0..MAX_GRAINS {
            if !lanes.sounding[k] {
                continue;
            }
            let points = &windows[self.window[k] as usize].points;
            let i = (lanes.window_at[k] as usize).min(WINDOW_POINTS - 1);
            lanes.window[k] = points[i] + (points[i + 1] - points[i]) * lanes.window_t[k];
            match self.read[k] {
                Read::Table { frame, level } => {
                    let i = lanes.cycle_at[k] as usize;
                    let morph = self.morph[k];
                    let read = |table: &Frames<'_>| {
                        let (from, to) = table.cycles(frame, level);
                        morphed(around(from, i), around(to, i), morph)
                    };
                    match now.tables {
                        Tables::One(table) => {
                            [lanes.a[k], lanes.b[k], lanes.c[k], lanes.d[k]] = read(&table);
                            lanes.from_table[k] = true;
                        }
                        Tables::Two { playing, leaving, share } => {
                            let t = lanes.cycle_t[k];
                            let wave = cubic(read(&playing), t);
                            lanes.wave[k] = wave + (cubic(read(&leaving), t) - wave) * share;
                        }
                        Tables::Nothing => continue,
                    }
                    self.phase[k] = wrap_phase(self.phase[k] + self.advance[k]);
                }
                Read::Sample { at, rate, id } => {
                    if let Some(samples) = now.sample(id)
                        && !samples.is_empty()
                    {
                        lanes.wave[k] = read_sample(samples, at);
                        let mut at = at + rate;
                        let len = samples.len() as f64;
                        if at >= len {
                            at = at.rem_euclid(len);
                        }
                        self.read[k] = Read::Sample { at, rate, id };
                    }
                }
                Read::Nothing => {}
            }
        }

        // Each grain's sample: the curve through what it read from one
        // table, or the wave it read otherwise, times its window and gain.
        let mut waves = [0.0; MAX_GRAINS];
        for k in 0..MAX_GRAINS {
            let curve = cubic([lanes.a[k], lanes.b[k], lanes.c[k], lanes.d[k]], lanes.cycle_t[k]);
            let wave = if lanes.from_table[k] { curve } else { lanes.wave[k] };
            waves[k] = wave * lanes.window[k] * self.gain[k];
        }

        let mut out = 0.0;
        for (wave, sounding) in waves.into_iter().zip(lanes.sounding) {
            if sounding {
                out += wave;
            }
        }
        out
    }
}

/// What one sample's passes through a cloud's grains ([`Pool::next`]) hand
/// on from one to the next: grain `k`'s in element `k` of each array.
struct Lanes {
    /// Whether the grain was sounding at the start of the sample.
    sounding: [bool; MAX_GRAINS],
    /// Where it is in its window: the point in the window's table at or
    /// before it, and how far it is from there to the next, from 0 to 1;
    /// and the window's level there.
    window_at: [u32; MAX_GRAINS],
    window_t: [f32; MAX_GRAINS],
    window: [f32; MAX_GRAINS],
    /// A grain from a table: the sample in its cycle at or before its
    /// place, and how far the place is from there to the next, from 0 up
    /// to 1.
    cycle_at: [u32; MAX_GRAINS],
    cycle_t: [f32; MAX_GRAINS],
    /// Whether it reads one table now, and if so the four samples around its
    /// place, from the one before, `a`, to the second after, `d`, each
    /// morphed from its frame towards the next: one array each, so the third
    /// pass finds each grain's in the same place as the next grain's. If
    /// not, `wave` is what it read.
    from_table: [bool; MAX_GRAINS],
    a: [f32; MAX_GRAINS],
    b: [f32; MAX_GRAINS],
    c: [f32; MAX_GRAINS],
    d: [f32; MAX_GRAINS],
    wave: [f32; MAX_GRAINS],
}

impl Lanes {
    const EMPTY: Self = Self {
        sounding: [false; MAX_GRAINS],
        window_at: [0; MAX_GRAINS],
        window_t: [0.0; MAX_GRAINS],
        window: [0.0; MAX_GRAINS],
        cycle_at: [0; MAX_GRAINS],
        cycle_t: [0.0; MAX_GRAINS],
        from_table: [false; MAX_GRAINS],
        a: [0.0; MAX_GRAINS],
        b: [0.0; MAX_GRAINS],
        c: [0.0; MAX_GRAINS],
        d: [0.0; MAX_GRAINS],
        wave: [0.0; MAX_GRAINS],
    };
}

/// One grain as the faceplate's grain screen shows it: see
/// [`GrainCloud::glimpse`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glimpse {
    /// Where it reads, from 0 to 1 across its source: its frame's place in
    /// the table, or its place in the sample now.
    pub at: f32,
    /// Its window's level now, from 0 to 1.
    pub level: f32,
}

/// One voice's grains, and what starts them.
#[derive(Clone, Copy)]
pub struct GrainCloud {
    grains: Pool,
    /// Grains due to start: one does each time this reaches 1.
    due: f64,
    /// How far the read head has gone from the position since the note
    /// started, in samples of the source.
    travel: f64,
    /// The note's step, in cycles per sample, and the phase, from 0 up to 1,
    /// of one cycle running at it, transposed.
    step: f32,
    phase: f32,
    random: Noise,
    /// Grains started since the note did.
    started: u32,
    timing: Timing,
    /// In tests, the cloud as it was before its pool was laid out field by
    /// field, which then plays in its place: see [`play_as_before`].
    #[cfg(test)]
    before: Option<before::GrainCloud>,
}

/// What [`GrainCloud::next_from`] works out from the settings and the sample
/// rate, kept for the next sample: they seldom change from one to the next.
#[derive(Clone, Copy)]
struct Timing {
    /// The size, density, transposition and sample rate it was worked out
    /// for, all NaN until it is, which no sanitized setting is.
    size: f32,
    density: f32,
    transpose: f32,
    sample_rate: f32,
    /// A grain's length in samples, at least 1.
    len: f32,
    /// The density, held to what the pool lets play out.
    starts: f32,
    /// What `due` gains each sample.
    due_step: f64,
    /// How much faster the transposed phase runs than the note.
    speed: f32,
}

impl Timing {
    const UNSET: Self = Self {
        size: f32::NAN,
        density: f32::NAN,
        transpose: f32::NAN,
        sample_rate: f32::NAN,
        len: 1.0,
        starts: 0.0,
        due_step: 0.0,
        speed: 1.0,
    };

    /// Worked out again if `settings` or `sample_rate` changed since.
    #[inline]
    fn follow(&mut self, settings: &GrainSettings, sample_rate: f32) {
        if settings.size != self.size || settings.density != self.density || sample_rate != self.sample_rate {
            self.size = settings.size;
            self.density = settings.density;
            self.sample_rate = sample_rate;
            self.len = (settings.size * sample_rate).round().max(1.0);
            self.starts = settings.density.min(MAX_GRAINS as f32 * sample_rate / self.len);
            self.due_step = f64::from(self.starts / sample_rate);
        }
        if settings.transpose != self.transpose {
            self.transpose = settings.transpose;
            self.speed = transposition(settings.transpose);
        }
    }
}

impl GrainCloud {
    /// A silent cloud. Clouds with different `seed`s scatter their grains
    /// differently.
    #[must_use]
    pub fn new(seed: usize) -> Self {
        // Makes the windows now, so playing never has to.
        window_tables();
        Self {
            grains: Pool::EMPTY,
            due: 0.0,
            travel: 0.0,
            step: 0.0,
            phase: 0.0,
            random: Noise::seeded(seed),
            started: 0,
            timing: Timing::UNSET,
            #[cfg(test)]
            before: PLAY_AS_BEFORE.get().then(|| before::GrainCloud::new(seed)),
        }
    }

    /// Starts a note `step` cycles per sample high, as for
    /// [`Oscillator::new`]: every grain stops, the read head goes back to the
    /// position, and the first grain starts on the next sample.
    pub fn start(&mut self, step: f32) {
        #[cfg(test)]
        let before = self.before.map(|mut before| {
            before.start(step);
            before
        });
        *self = Self {
            due: 1.0,
            step: within(step, 0.0, 1.0, 0.0),
            random: self.random,
            #[cfg(test)]
            before,
            ..Self::new(0)
        };
    }

    /// Carries the note on at `step` cycles per sample, as a legato change of
    /// note does: grains sounding play out at their own pitch, those that
    /// start from now on take the new one, and the read head and the phase
    /// run on.
    pub fn retune(&mut self, step: f32) {
        #[cfg(test)]
        if let Some(before) = &mut self.before {
            before.retune(step);
        }
        self.step = within(step, 0.0, 1.0, 0.0);
    }

    /// Grains sounding now.
    #[must_use]
    pub fn active(&self) -> usize {
        #[cfg(test)]
        if let Some(before) = &self.before {
            return before.active();
        }
        (0..MAX_GRAINS).filter(|&k| !self.grains.is_done(k)).count()
    }

    /// Grains started since the note did.
    #[must_use]
    pub fn started(&self) -> u32 {
        #[cfg(test)]
        if let Some(before) = &self.before {
            return before.started();
        }
        self.started
    }

    /// Whether a grain still sounding reads the sample with ID `id`.
    #[must_use]
    pub fn reads_sample(&self, id: u32) -> bool {
        #[cfg(test)]
        if let Some(before) = &self.before {
            return before.reads_sample(id);
        }
        let grains = &self.grains;
        (0..MAX_GRAINS)
            .any(|k| !grains.is_done(k) && matches!(grains.read[k], Read::Sample { id: i, .. } if i == id))
    }

    /// Where the read head is now, from 0 to 1 across the source new grains
    /// start from: a table of `frames` frames, or a sample `sample_len` long
    /// if there is one. `position` is the setting new grains start from, as
    /// in [`GrainSettings::position`]. For the faceplate's grain screen: it
    /// changes nothing.
    #[must_use]
    pub fn head(&self, position: f32, frames: usize, sample_len: Option<usize>) -> f32 {
        #[cfg(test)]
        if let Some(before) = &self.before {
            return before.head(position, frames, sample_len);
        }
        let position = f64::from(within(position, 0.0, 1.0, 0.0));
        let head = match sample_len {
            Some(len) if len > 0 => {
                let len = len as f64;
                (position * len + self.travel).rem_euclid(len) / len
            }
            _ => {
                let last = frames.saturating_sub(1) as f64;
                if last > 0.0 { fold(position * last + self.travel / FRAME_LEN as f64, last) / last } else { 0.0 }
            }
        };
        (head as f32).clamp(0.0, 1.0)
    }

    /// Calls `each` with each grain sounding now, as the faceplate's grain
    /// screen shows it, and its place in the pool. A grain from a table is
    /// placed in a table of `frames` frames; one from a sample in the sample
    /// as long as `sample_len` gives for its ID, and is left out if it gives
    /// none. For the faceplate: it changes nothing, and allocates nothing.
    pub fn glimpse(&self, frames: usize, sample_len: impl Fn(u32) -> Option<usize>, mut each: impl FnMut(usize, Glimpse)) {
        #[cfg(test)]
        if let Some(before) = &self.before {
            return before.glimpse(frames, sample_len, each);
        }
        let windows = window_tables();
        let last = frames.saturating_sub(1) as f32;
        let grains = &self.grains;
        for slot in 0..MAX_GRAINS {
            if grains.is_done(slot) {
                continue;
            }
            let at = match grains.read[slot] {
                Read::Table { frame, .. } => {
                    if last > 0.0 {
                        (frame as f32 + grains.morph[slot]) / last
                    } else {
                        0.0
                    }
                }
                Read::Sample { at, id, .. } => match sample_len(id) {
                    Some(len) if len > 0 => (at / len as f64) as f32,
                    _ => continue,
                },
                Read::Nothing => continue,
            };
            let level = windows[grains.window[slot] as usize].at(grains.age[slot] as f32 * grains.step[slot]);
            each(slot, Glimpse { at: within(at, 0.0, 1.0, 0.0), level: within(level, 0.0, 1.0, 0.0) });
        }
    }

    /// The next sample of every grain from `source`, as `settings` are now:
    /// [`Self::next_from`] with nothing but `source` to read.
    pub fn next(&mut self, source: Source<'_>, settings: &GrainSettings, sample_rate: f32) -> f32 {
        self.next_from(&Feed::only(source), settings, sample_rate)
    }

    /// The next sample of every grain, as `settings` are now. New grains
    /// start from `feed`'s start; each grain reads the source it started from,
    /// and keeps the size, window, place and pitch it started with.
    ///
    /// Grains start `settings.density` times a second, or as often as the
    /// pool lets every grain play out, if that is less often. None starts
    /// while there is nothing to start from. Allocates nothing, and stays
    /// finite for any settings.
    pub fn next_from(&mut self, feed: &Feed<'_>, settings: &GrainSettings, sample_rate: f32) -> f32 {
        #[cfg(test)]
        if let Some(before) = &mut self.before {
            return before.next_from(feed, settings, sample_rate);
        }
        let settings = settings.sanitized();
        let sample_rate = within(sample_rate, 1.0, 1.0e6, 48_000.0);
        let start = feed.start().filter(|source| !source.is_empty());
        if start.is_none() && self.active() == 0 {
            return 0.0;
        }
        self.timing.follow(&settings, sample_rate);
        let Timing { len, starts, due_step, speed, .. } = self.timing;
        if self.due >= 1.0
            && let Some(start) = start
        {
            self.spawn(start, &settings, starts, len as u32);
        }
        self.due = (self.due + due_step).min(2.0);

        let out = self.grains.next(&Now::of(feed), window_tables());
        if !settings.freeze {
            self.travel += 1.0;
        }
        self.phase = wrap_phase(self.phase + self.step * speed);
        out
    }

    /// Starts a grain `len` samples long in the first free slot, if there is
    /// one; if not, it starts once a slot frees.
    fn spawn(&mut self, source: Source<'_>, settings: &GrainSettings, density: f32, len: u32) {
        let Some(slot) = (0..MAX_GRAINS).find(|&k| self.grains.is_done(k)) else {
            return;
        };
        self.due -= 1.0;
        let window = settings.window;
        // The grains overlapping at any moment, on average, each at the
        // window's mean level: dividing by that keeps the cloud at the
        // source's level. Sparse grains are left at full level.
        let overlap = density * settings.size;
        let gain = 1.0 / (overlap * window_tables()[window as usize].mean).max(1.0);
        let cents = settings.transpose * 100.0 + settings.scatter * self.random.sample();
        let ratio = (cents / 1200.0).exp2();

        let grains = &mut self.grains;
        let read = match source {
            Source::Wavetable(table) | Source::Wavetables { playing: table, .. } => {
                let last = (table.frames() - 1) as f64;
                let spray = f64::from(settings.frame_spray * self.random.sample()) * 0.5 * table.frames() as f64;
                let frame = f64::from(settings.position) * last + self.travel / FRAME_LEN as f64 + spray;
                let position = if last > 0.0 { (fold(frame, last) / last) as f32 } else { 0.0 };
                let phase = self.phase + settings.spray * 0.5 * self.random.sample();
                let (frame, morph) = Oscillator::place(table, position);
                // Its wavetable oscillator, as it would play, taken apart.
                let osc = Oscillator::new(self.step * ratio).at_phase(phase);
                grains.phase[slot] = osc.phase();
                grains.advance[slot] = osc.step();
                grains.cycle_len[slot] = level_len(osc.level()) as u32 as f32;
                grains.morph[slot] = morph;
                Read::Table { frame, level: osc.level() }
            }
            Source::Sample { samples, root_step, id } => {
                let len = samples.len() as f64;
                let spray = f64::from(settings.spray * self.random.sample()) * 0.5 * len;
                let at = (f64::from(settings.position) * len + self.travel + spray).rem_euclid(len);
                let rate = f64::from(self.step / root_step * ratio);
                let rate = if rate.is_finite() && rate > 0.0 { rate.min(MAX_RATE) } else { 1.0 };
                Read::Sample { at, rate, id }
            }
        };
        grains.read[slot] = read;
        grains.window[slot] = window;
        grains.age[slot] = 0;
        grains.len[slot] = len;
        grains.step[slot] = 1.0 / len as f32;
        grains.gain[slot] = gain;
        self.started += 1;
    }
}

/// A silent cloud, seeded as [`GrainCloud::new`]`(0)` is.
impl Default for GrainCloud {
    fn default() -> Self {
        Self::new(0)
    }
}

/// How much faster a pitch `semitones` up plays.
fn transposition(semitones: f32) -> f32 {
    (semitones / 12.0).exp2()
}

#[cfg(test)]
thread_local! {
    /// Whether clouds made on this thread play as they did before their
    /// pools were laid out field by field: see [`play_as_before`].
    static PLAY_AS_BEFORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with every grain cloud made on this thread meanwhile playing as
/// clouds did before their pools were laid out field by field
/// ([`before::GrainCloud`]): for tests that hold the synth to what it played
/// then, to the bit.
#[cfg(test)]
pub(crate) fn play_as_before<R>(f: impl FnOnce() -> R) -> R {
    PLAY_AS_BEFORE.set(true);
    let result = f();
    PLAY_AS_BEFORE.set(false);
    result
}

/// The grain cloud as it was before its pool was laid out field by field,
/// which tests hold [`GrainCloud`] to, to the bit, with its grains one
/// struct each; and the way its grains read before they were first made
/// faster, which tests hold it to within float rounding.
#[cfg(test)]
mod before {
    use super::*;

    /// How a grain reads its source.
    #[derive(Clone, Copy, Default)]
    enum Read {
        #[default]
        Nothing,
        /// One place in a wavetable: a frame, and how far from there to the
        /// next, as [`Oscillator::place`] gives them.
        Table { osc: Oscillator, frame: usize, morph: f32 },
        /// A place in a sample, in samples, and how many it moves on each
        /// sample, in the sample with ID `id`.
        Sample { at: f64, rate: f64, id: u32 },
    }

    /// What `read` reads in `feed`, if it is there.
    fn find<'a>(feed: &Feed<'a>, read: &Read) -> Option<Source<'a>> {
        match *read {
            Read::Nothing => None,
            Read::Table { .. } => feed.table,
            Read::Sample { id, .. } => feed
                .samples
                .into_iter()
                .flatten()
                .find(|source| matches!(source, Source::Sample { id: i, .. } if *i == id)),
        }
    }

    /// One grain: a window's worth of its source.
    #[derive(Clone, Copy, Default)]
    struct Grain {
        read: Read,
        window: Window,
        /// Samples played, and samples in all: it has finished once they
        /// match.
        age: u32,
        len: u32,
        /// `1 / len`, the share of the grain each sample is.
        step: f32,
        /// Its level: what keeps the cloud near the source's own level.
        gain: f32,
    }

    impl Grain {
        fn is_done(&self) -> bool {
            self.age >= self.len
        }

        /// The next sample, read from what it reads in `now`. A grain whose
        /// source is not there, or is of another kind, plays silence until
        /// it finishes.
        #[inline]
        fn next(&mut self, now: &Now<'_>, windows: &[WindowTable; 4]) -> f32 {
            let window = windows[self.window as usize].at(self.age as f32 * self.step);
            let wave = match &mut self.read {
                Read::Table { osc, frame, morph } => match now.tables {
                    Tables::One(table) => {
                        let wave = osc.read_cycles(&table, *frame, *morph);
                        osc.advance();
                        wave
                    }
                    Tables::Two { playing, leaving, share } => {
                        let mut wave = osc.read_cycles(&playing, *frame, *morph);
                        wave += (osc.read_cycles(&leaving, *frame, *morph) - wave) * share;
                        osc.advance();
                        wave
                    }
                    Tables::Nothing => 0.0,
                },
                Read::Sample { at, rate, id } => match now.sample(*id) {
                    Some(samples) if !samples.is_empty() => {
                        let wave = read_sample(samples, *at);
                        *at += *rate;
                        let len = samples.len() as f64;
                        if *at >= len {
                            *at = at.rem_euclid(len);
                        }
                        wave
                    }
                    _ => 0.0,
                },
                Read::Nothing => 0.0,
            };
            self.age += 1;
            wave * window * self.gain
        }

        /// [`Self::next`] as it was before it was first made faster: `source`
        /// is what [`find`] finds for it.
        fn next_before(&mut self, source: Option<Source<'_>>, windows: &[WindowTable; 4]) -> f32 {
            let window = {
                let table = &windows[self.window as usize];
                let x = self.age as f32 * self.step * WINDOW_POINTS as f32;
                let i = (x as usize).min(WINDOW_POINTS - 1);
                let t = (x - i as f32).clamp(0.0, 1.0);
                table.points[i] + (table.points[i + 1] - table.points[i]) * t
            };
            let wave = match (&mut self.read, source) {
                (Read::Table { osc, frame, morph }, Some(Source::Wavetable(table))) => {
                    let wave = osc.read_at(table, *frame, *morph);
                    osc.advance();
                    wave
                }
                (Read::Table { osc, frame, morph }, Some(Source::Wavetables { playing, leaving, leaving_share })) => {
                    let mut wave = osc.read_at(playing, *frame, *morph);
                    if leaving_share > 0.0 {
                        wave += (osc.read_at(leaving, *frame, *morph) - wave) * leaving_share.min(1.0);
                    }
                    osc.advance();
                    wave
                }
                (Read::Sample { at, rate, .. }, Some(Source::Sample { samples, .. })) if !samples.is_empty() => {
                    let wave = read_sample(samples, *at);
                    *at += *rate;
                    let len = samples.len() as f64;
                    if *at >= len {
                        *at = at.rem_euclid(len);
                    }
                    wave
                }
                _ => 0.0,
            };
            self.age += 1;
            wave * window * self.gain
        }
    }

    /// One voice's grains, and what starts them, as [`super::GrainCloud`]'s
    /// were.
    #[derive(Clone, Copy)]
    pub(super) struct GrainCloud {
        grains: [Grain; MAX_GRAINS],
        due: f64,
        travel: f64,
        step: f32,
        phase: f32,
        random: Noise,
        started: u32,
        timing: Timing,
    }

    impl GrainCloud {
        pub(super) fn new(seed: usize) -> Self {
            window_tables();
            Self {
                grains: [Grain::default(); MAX_GRAINS],
                due: 0.0,
                travel: 0.0,
                step: 0.0,
                phase: 0.0,
                random: Noise::seeded(seed),
                started: 0,
                timing: Timing::UNSET,
            }
        }

        pub(super) fn start(&mut self, step: f32) {
            *self = Self { due: 1.0, step: within(step, 0.0, 1.0, 0.0), random: self.random, ..Self::new(0) };
        }

        pub(super) fn retune(&mut self, step: f32) {
            self.step = within(step, 0.0, 1.0, 0.0);
        }

        pub(super) fn active(&self) -> usize {
            self.grains.iter().filter(|grain| !grain.is_done()).count()
        }

        pub(super) fn started(&self) -> u32 {
            self.started
        }

        pub(super) fn reads_sample(&self, id: u32) -> bool {
            self.grains
                .iter()
                .any(|grain| !grain.is_done() && matches!(grain.read, Read::Sample { id: i, .. } if i == id))
        }

        pub(super) fn head(&self, position: f32, frames: usize, sample_len: Option<usize>) -> f32 {
            let position = f64::from(within(position, 0.0, 1.0, 0.0));
            let head = match sample_len {
                Some(len) if len > 0 => {
                    let len = len as f64;
                    (position * len + self.travel).rem_euclid(len) / len
                }
                _ => {
                    let last = frames.saturating_sub(1) as f64;
                    if last > 0.0 { fold(position * last + self.travel / FRAME_LEN as f64, last) / last } else { 0.0 }
                }
            };
            (head as f32).clamp(0.0, 1.0)
        }

        pub(super) fn glimpse(
            &self,
            frames: usize,
            sample_len: impl Fn(u32) -> Option<usize>,
            mut each: impl FnMut(usize, Glimpse),
        ) {
            let windows = window_tables();
            let last = frames.saturating_sub(1) as f32;
            for (slot, grain) in self.grains.iter().enumerate() {
                if grain.is_done() {
                    continue;
                }
                let at = match grain.read {
                    Read::Table { frame, morph, .. } => {
                        if last > 0.0 {
                            (frame as f32 + morph) / last
                        } else {
                            0.0
                        }
                    }
                    Read::Sample { at, id, .. } => match sample_len(id) {
                        Some(len) if len > 0 => (at / len as f64) as f32,
                        _ => continue,
                    },
                    Read::Nothing => continue,
                };
                let level = windows[grain.window as usize].at(grain.age as f32 * grain.step);
                each(slot, Glimpse { at: within(at, 0.0, 1.0, 0.0), level: within(level, 0.0, 1.0, 0.0) });
            }
        }

        pub(super) fn next_from(&mut self, feed: &Feed<'_>, settings: &GrainSettings, sample_rate: f32) -> f32 {
            let settings = settings.sanitized();
            let sample_rate = within(sample_rate, 1.0, 1.0e6, 48_000.0);
            let start = feed.start().filter(|source| !source.is_empty());
            if start.is_none() && self.active() == 0 {
                return 0.0;
            }
            self.timing.follow(&settings, sample_rate);
            let Timing { len, starts, due_step, speed, .. } = self.timing;
            if self.due >= 1.0
                && let Some(start) = start
            {
                self.spawn(start, &settings, starts, len as u32);
            }
            self.due = (self.due + due_step).min(2.0);

            let windows = window_tables();
            let now = Now::of(feed);
            let mut out = 0.0;
            for grain in &mut self.grains {
                if !grain.is_done() {
                    out += grain.next(&now, windows);
                }
            }
            if !settings.freeze {
                self.travel += 1.0;
            }
            self.phase = wrap_phase(self.phase + self.step * speed);
            out
        }

        /// [`Self::next_from`] as it was before it was first made faster.
        pub(super) fn next_from_before(&mut self, feed: &Feed<'_>, settings: &GrainSettings, sample_rate: f32) -> f32 {
            let settings = settings.sanitized();
            let sample_rate = within(sample_rate, 1.0, 1.0e6, 48_000.0);
            let start = feed.start().filter(|source| !source.is_empty());
            if start.is_none() && self.active() == 0 {
                return 0.0;
            }
            let len = (settings.size * sample_rate).round().max(1.0);
            let density = settings.density.min(MAX_GRAINS as f32 * sample_rate / len);
            if self.due >= 1.0
                && let Some(start) = start
            {
                self.spawn(start, &settings, density, len as u32);
            }
            self.due = (self.due + f64::from(density / sample_rate)).min(2.0);

            let windows = window_tables();
            let mut out = 0.0;
            for grain in &mut self.grains {
                if !grain.is_done() {
                    out += grain.next_before(find(feed, &grain.read), windows);
                }
            }
            if !settings.freeze {
                self.travel += 1.0;
            }
            self.phase = wrap_phase(self.phase + self.step * transposition(settings.transpose));
            out
        }

        fn spawn(&mut self, source: Source<'_>, settings: &GrainSettings, density: f32, len: u32) {
            let Some(slot) = self.grains.iter().position(Grain::is_done) else {
                return;
            };
            self.due -= 1.0;
            let window = settings.window;
            let overlap = density * settings.size;
            let gain = 1.0 / (overlap * window_tables()[window as usize].mean).max(1.0);
            let cents = settings.transpose * 100.0 + settings.scatter * self.random.sample();
            let ratio = (cents / 1200.0).exp2();

            let read = match source {
                Source::Wavetable(table) | Source::Wavetables { playing: table, .. } => {
                    let last = (table.frames() - 1) as f64;
                    let spray = f64::from(settings.frame_spray * self.random.sample()) * 0.5 * table.frames() as f64;
                    let frame = f64::from(settings.position) * last + self.travel / FRAME_LEN as f64 + spray;
                    let position = if last > 0.0 { (fold(frame, last) / last) as f32 } else { 0.0 };
                    let phase = self.phase + settings.spray * 0.5 * self.random.sample();
                    let (frame, morph) = Oscillator::place(table, position);
                    Read::Table { osc: Oscillator::new(self.step * ratio).at_phase(phase), frame, morph }
                }
                Source::Sample { samples, root_step, id } => {
                    let len = samples.len() as f64;
                    let spray = f64::from(settings.spray * self.random.sample()) * 0.5 * len;
                    let at = (f64::from(settings.position) * len + self.travel + spray).rem_euclid(len);
                    let rate = f64::from(self.step / root_step * ratio);
                    let rate = if rate.is_finite() && rate > 0.0 { rate.min(MAX_RATE) } else { 1.0 };
                    Read::Sample { at, rate, id }
                }
            };
            self.grains[slot] = Grain { read, window, age: 0, len, step: 1.0 / len as f32, gain };
            self.started += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{count_allocations, harmonic_levels};
    use crate::wavetable::LEVELS;

    const SAMPLE_RATES: [f32; 3] = [44_100.0, 48_000.0, 96_000.0];

    /// Plays `cloud` for `len` samples.
    fn play(
        cloud: &mut GrainCloud,
        source: Source<'_>,
        settings: &GrainSettings,
        sample_rate: f32,
        len: usize,
    ) -> Vec<f32> {
        (0..len).map(|_| cloud.next(source, settings, sample_rate)).collect()
    }

    /// A cloud with a note just started, `step` cycles per sample high.
    fn started(step: f32) -> GrainCloud {
        let mut cloud = GrainCloud::new(0);
        cloud.start(step);
        cloud
    }

    /// A second of full-scale DC, played at its own speed.
    fn dc() -> Vec<f32> {
        vec![1.0; 48_000]
    }

    /// `frames` frames, each a sine at one more harmonic than the one before.
    fn rising_sines(frames: usize) -> Wavetable {
        let samples: Vec<f32> = (0..frames * FRAME_LEN)
            .map(|i| {
                let harmonic = (i / FRAME_LEN + 1) as f32;
                (std::f32::consts::TAU * harmonic * (i % FRAME_LEN) as f32 / FRAME_LEN as f32).sin()
            })
            .collect();
        Wavetable::new(&samples).expect("a valid table")
    }

    /// `len` samples of white noise, from -1 to 1.
    fn noise(len: usize) -> Vec<f32> {
        let mut noise = Noise::seeded(7);
        (0..len).map(|_| noise.sample()).collect()
    }

    #[test]
    fn grain_count_follows_density() {
        let samples = dc();
        let source = Source::Sample { samples: &samples, root_step: 0.01, id: 0 };
        for sample_rate in SAMPLE_RATES {
            for density in [MIN_DENSITY, 7.5, 20.0, 63.0, MAX_DENSITY] {
                // Short grains, so the pool never runs out.
                let settings = GrainSettings { density, size: 0.05, ..GrainSettings::default() };
                let mut cloud = started(0.01);
                let seconds = 2.0;
                play(&mut cloud, source, &settings, sample_rate, (seconds * sample_rate) as usize);
                let want = density * seconds;
                let got = cloud.started() as f32;
                assert!((got - want).abs() <= 1.0, "{density} grains/s at {sample_rate} Hz: {got} in {seconds} s");
            }
        }
    }

    /// When more grains would overlap than the pool holds, fewer start, evenly
    /// spaced, so none is dropped and the pool is never short: one starts
    /// every 1/32 of a grain's length in whole samples, even when the size
    /// rounds up to that length.
    #[test]
    fn the_pool_caps_the_density() {
        let samples = dc();
        let source = Source::Sample { samples: &samples, root_step: 0.01, id: 0 };
        // Sizes and rates with grains of 24000, 10306 (10305.6 rounded up)
        // and 13229 (13228.67 rounded up) samples.
        let cases = [(MAX_SIZE, 48_000.0, 24_000.0), (0.2147, 48_000.0, 10_306.0), (0.29997, 44_100.0, 13_229.0)];
        for (size, sample_rate, len) in cases {
            let settings = GrainSettings { density: MAX_DENSITY, size, ..GrainSettings::default() };
            let mut cloud = started(0.01);
            let mut most = 0;
            for _ in 0..(2.0 * sample_rate) as usize {
                cloud.next(source, &settings, sample_rate);
                most = most.max(cloud.active());
            }
            let want = MAX_GRAINS as f32 * 2.0 * sample_rate / len;
            let got = cloud.started() as f32;
            assert!((got - want).abs() <= 1.0, "{got} grains in 2 s at {size} s and {sample_rate} Hz, not {want}");
            assert_eq!(most, MAX_GRAINS, "at {size} s and {sample_rate} Hz");
        }
    }

    /// Grains overlapping evenly add up to a steady level, the source's own.
    /// The smooth windows get there with four grains overlapping; the
    /// percussive one, with its sharp strike, needs sixteen to come within 5 %.
    #[test]
    fn windows_overlap_to_a_flat_level() {
        let samples = dc();
        let source = Source::Sample { samples: &samples, root_step: 0.01, id: 0 };
        for window in Window::ALL {
            let cases = if window == Window::Percussive {
                vec![(16.0, 0.05), (24.0, 0.02)]
            } else {
                vec![(4.0, 0.01), (8.0, 0.01), (16.0, 0.01)]
            };
            for (overlap, tolerance) in cases {
                for sample_rate in SAMPLE_RATES {
                    // Long enough that even 24 overlapping keeps to the
                    // density's range.
                    for size in [0.16, 0.2337, 0.4] {
                        let density = overlap / size;
                        let settings = GrainSettings { size, density, window, ..GrainSettings::default() };
                        let mut cloud = started(0.01);
                        let warm_up = (size * sample_rate) as usize + 1;
                        let played = play(&mut cloud, source, &settings, sample_rate, warm_up + 10_000);
                        for (i, level) in played[warm_up..].iter().enumerate() {
                            assert!(
                                (level - 1.0).abs() <= tolerance,
                                "{window:?}, {overlap} overlapping, {size} s at {sample_rate} Hz: {level} at {i}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// Each window starts and ends at 0, so a grain starts and stops without a
    /// click, and never goes past 1.
    #[test]
    fn windows_start_and_end_at_silence() {
        for (window, table) in Window::ALL.into_iter().zip(window_tables()) {
            assert!(table.points[0].abs() < 1e-6, "{window:?} starts at {}", table.points[0]);
            assert!(table.points[WINDOW_POINTS].abs() < 1e-6, "{window:?} ends at {}", table.points[WINDOW_POINTS]);
            assert!(table.points.iter().all(|w| (0.0..=1.0).contains(w)), "{window:?} leaves 0 to 1");
        }
    }

    /// The share of `x`'s energy in each third of an octave from 100 Hz to
    /// 12.8 kHz. `x` is a power of two long.
    fn spectrum(x: &[f32], sample_rate: f32) -> Vec<f32> {
        let mut bands = vec![0.0f32; 21];
        for (bin, level) in harmonic_levels(x).into_iter().enumerate() {
            let hz = bin as f32 * sample_rate / x.len() as f32;
            if hz >= 100.0
                && let Some(band) = bands.get_mut((3.0 * (hz / 100.0).log2()) as usize)
            {
                *band += level * level;
            }
        }
        let total: f32 = bands.iter().sum();
        bands.into_iter().map(|band| band / total).collect()
    }

    /// How far apart two spectra are: 0 if they are the same, 1 if they share
    /// nothing.
    fn distance(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b).map(|(a, b)| (a - b).abs()).sum::<f32>() / 2.0
    }

    /// The spectra of two stretches of a cloud, a quarter and a whole second
    /// in, and how far apart they are.
    fn drift(source: Source<'_>, settings: &GrainSettings, step: f32) -> f32 {
        let sample_rate = 48_000.0;
        let played = play(&mut started(step), source, settings, sample_rate, 60_000);
        let early = spectrum(&played[12_000..][..8_192], sample_rate);
        let late = spectrum(&played[48_000..][..8_192], sample_rate);
        distance(&early, &late)
    }

    /// Frozen, the cloud holds one moment of the source; left to run, it moves
    /// on through the source and its spectrum moves with it.
    #[test]
    fn freeze_holds_the_spectrum_steady() {
        // Two seconds of a sine gliding up four octaves from 200 Hz.
        let sample_rate = 48_000.0;
        let mut phase = 0.0f32;
        let glide: Vec<f32> = (0..2 * 48_000)
            .map(|i| {
                phase += 200.0 * 16f32.powf(i as f32 / (2.0 * sample_rate)) / sample_rate;
                phase -= phase.floor();
                (std::f32::consts::TAU * phase).sin()
            })
            .collect();
        let table = rising_sines(49);
        let step = 220.0 / sample_rate;
        let sample = Source::Sample { samples: &glide, root_step: step, id: 0 };
        for (name, source) in [("sample", sample), ("wavetable", Source::Wavetable(&table))] {
            for window in Window::ALL {
                let running = GrainSettings { position: 0.25, density: 40.0, window, ..GrainSettings::default() };
                let frozen = GrainSettings { freeze: true, ..running };
                let held = drift(source, &frozen, step);
                let moved = drift(source, &running, step);
                assert!(held < 0.02, "{name}, {window:?}: the frozen spectrum moved by {held}");
                assert!(moved > 0.5, "{name}, {window:?}: the running spectrum moved by only {moved}");
            }
        }
    }

    #[test]
    fn playing_does_not_allocate() {
        let samples = noise(10_000);
        let table = rising_sines(3);
        let mut cloud = GrainCloud::new(1);
        let ((), allocations) = count_allocations(|| {
            for source in [Source::Sample { samples: &samples, root_step: 0.01, id: 0 }, Source::Wavetable(&table)] {
                for window in Window::ALL {
                    let settings = GrainSettings {
                        density: MAX_DENSITY,
                        spray: 0.5,
                        frame_spray: 0.5,
                        scatter: 50.0,
                        window,
                        ..GrainSettings::default()
                    };
                    cloud.start(0.01);
                    for _ in 0..5_000 {
                        cloud.next(source, &settings, 48_000.0);
                    }
                }
            }
        });
        assert_eq!(allocations, 0);
    }

    /// The most any cloud may reach from a source within full scale: the
    /// windows' overlap lands a little above 1 between four and sixteen grains,
    /// and reading between a sample's points a little above full scale.
    const BOUND: f32 = 2.0;

    /// Every corner of the settings, with every window and kind of source, on
    /// the lowest and highest notes: always finite and bounded. A read outside
    /// a source would panic.
    #[test]
    fn the_extremes_stay_finite_and_bounded() {
        let long = noise(48_000);
        let short = [1.0, -1.0, 0.5];
        let one = [0.75];
        let table = rising_sines(5);
        let single = rising_sines(1);
        let sources = [
            Source::Sample { samples: &long, root_step: 261.6 / 48_000.0, id: 0 },
            Source::Sample { samples: &short, root_step: 0.001, id: 0 },
            Source::Sample { samples: &one, root_step: 0.5, id: 0 },
            Source::Wavetable(&table),
            Source::Wavetable(&single),
            Source::Wavetables { playing: &table, leaving: &single, leaving_share: 0.5 },
        ];
        let sample_rate = 48_000.0;
        // The lowest and highest MIDI notes.
        let steps = [8.18 / sample_rate, 12_543.9 / sample_rate];
        for (s, &source) in sources.iter().enumerate() {
            for window in Window::ALL {
                for corner in 0..128u32 {
                    let bit = |n: u32| (corner >> n) & 1 == 1;
                    let pick = |n: u32, low: f32, high: f32| if bit(n) { high } else { low };
                    let settings = GrainSettings {
                        size: pick(0, MIN_SIZE, MAX_SIZE),
                        density: pick(1, MIN_DENSITY, MAX_DENSITY),
                        spray: pick(2, 0.0, 1.0),
                        frame_spray: pick(2, 1.0, 0.0),
                        transpose: pick(3, -MAX_TRANSPOSE, MAX_TRANSPOSE),
                        scatter: pick(4, 0.0, MAX_SCATTER),
                        position: [0.0, 0.5, 1.0][corner as usize % 3],
                        freeze: bit(6),
                        window,
                    };
                    let step = steps[usize::from(bit(5))];
                    let mut cloud = GrainCloud::new(corner as usize);
                    cloud.start(step);
                    let played = play(&mut cloud, source, &settings, sample_rate, 4_800);
                    // Then the source changes under the grains still sounding.
                    let next = sources[(s + 1) % sources.len()];
                    let after = play(&mut cloud, next, &settings, sample_rate, 2_400);
                    for (i, x) in played.iter().chain(&after).enumerate() {
                        assert!(
                            x.is_finite() && x.abs() <= BOUND,
                            "source {s}, {window:?}, {settings:?}, step {step}: {x} at {i}"
                        );
                    }
                }
            }
        }
    }

    /// Settings, notes and sample rates that are not numbers, or out of all
    /// range, still give finite sound.
    #[test]
    fn nonsense_settings_stay_finite() {
        let samples = noise(1_000);
        let table = rising_sines(2);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 1.0e9] {
            let settings = GrainSettings {
                size: bad,
                density: bad,
                position: bad,
                spray: bad,
                frame_spray: bad,
                transpose: bad,
                scatter: bad,
                window: Window::Gaussian,
                freeze: false,
            };
            for source in [
                Source::Sample { samples: &samples, root_step: bad, id: 0 },
                Source::Sample { samples: &samples, root_step: 0.0, id: 0 },
                Source::Sample { samples: &[], root_step: 0.01, id: 0 },
                Source::Wavetable(&table),
            ] {
                for sample_rate in [bad, 48_000.0] {
                    let mut cloud = started(bad);
                    for (i, x) in play(&mut cloud, source, &settings, sample_rate, 2_000).into_iter().enumerate() {
                        assert!(x.is_finite() && x.abs() <= BOUND, "{bad}: {x} at {i}");
                    }
                }
            }
        }
    }

    /// With no spray, grains from a wavetable start in step with the note's
    /// cycle, so a cloud over one frame plays that frame's wave as the
    /// oscillator does, at the source's level.
    #[test]
    fn unsprayed_grains_play_the_frame_in_step() {
        let table = rising_sines(1);
        let sample_rate = 48_000.0;
        let step = 1.0 / 400.0;
        let settings = GrainSettings { size: 0.05, density: 80.0, ..GrainSettings::default() };
        let played = play(&mut started(step), Source::Wavetable(&table), &settings, sample_rate, 9_600);
        let mut osc = Oscillator::new(step);
        for (i, got) in played.iter().enumerate() {
            let want = osc.read(&table, 0.0);
            osc.advance();
            // After the first grain has played out.
            if i >= 2_400 {
                assert!((got - want).abs() < 0.01, "{got}, not {want}, at {i}");
            }
        }
    }

    /// While one table takes over from another, each grain mixes what it
    /// reads from both: none of the one leaving, half of each, or all of it.
    #[test]
    fn grains_crossfade_between_two_tables() {
        let playing = rising_sines(3);
        let leaving = {
            let samples: Vec<f32> = (0..3 * FRAME_LEN)
                .map(|i| 0.5 * (std::f32::consts::TAU * 3.0 * (i % FRAME_LEN) as f32 / FRAME_LEN as f32).cos())
                .collect();
            Wavetable::new(&samples).expect("a valid table")
        };
        let settings = GrainSettings { spray: 0.3, frame_spray: 0.5, scatter: 30.0, ..GrainSettings::default() };
        let alone = |table: &Wavetable| play(&mut started(0.01), Source::Wavetable(table), &settings, 48_000.0, 9_600);
        let (from_playing, from_leaving) = (alone(&playing), alone(&leaving));
        for share in [0.0, 0.5, 1.0] {
            let source = Source::Wavetables { playing: &playing, leaving: &leaving, leaving_share: share };
            let mixed = play(&mut started(0.01), source, &settings, 48_000.0, 9_600);
            for (i, got) in mixed.iter().enumerate() {
                let want = from_playing[i] + (from_leaving[i] - from_playing[i]) * share;
                assert!((got - want).abs() < 1e-5, "share {share}: {got}, not {want}, at {i}");
            }
        }
    }

    /// When new grains start from a newly loaded sample, the grains already
    /// sounding finish on the sample they started from: overlapping grains
    /// of two full-scale DC samples stay at full level through the change,
    /// and the old sample is read until the last of its grains ends. Were the
    /// old sample gone at once, its grains would fall silent and the level
    /// would dip.
    #[test]
    fn grains_finish_on_the_sample_they_started_from() {
        let (old, new) = (dc(), dc());
        let old = Source::Sample { samples: &old, root_step: 0.01, id: 1 };
        let new = Source::Sample { samples: &new, root_step: 0.01, id: 2 };
        let sample_rate = 48_000.0;
        let size = 0.1;
        let settings = GrainSettings { size, density: 8.0 / size, ..GrainSettings::default() };
        let grain = (size * sample_rate) as usize;
        for keep_old in [true, false] {
            let mut cloud = started(0.01);
            let before = Feed::only(old);
            for _ in 0..2 * grain {
                cloud.next_from(&before, &settings, sample_rate);
            }
            assert!(cloud.reads_sample(1) && !cloud.reads_sample(2));
            let after = Feed {
                samples: if keep_old { [Some(new), Some(old)] } else { [Some(new), None] },
                start_sample: Some(0),
                ..Feed::default()
            };
            let mut lowest = f32::INFINITY;
            for i in 0..2 * grain {
                lowest = lowest.min(cloud.next_from(&after, &settings, sample_rate));
                if i == grain / 2 {
                    assert!(cloud.reads_sample(1) && cloud.reads_sample(2), "half a grain in");
                }
            }
            assert!(!cloud.reads_sample(1) && cloud.reads_sample(2), "two grains in");
            if keep_old {
                assert!((lowest - 1.0).abs() < 0.01, "the level fell to {lowest}");
            } else {
                assert!(lowest < 0.5, "the level only fell to {lowest} without the old sample");
            }
        }
    }

    /// From a sample to the wavetable and back: grains finish on the source
    /// they started from, and new ones start from the one chosen.
    #[test]
    fn grains_finish_on_the_kind_of_source_they_started_from() {
        let samples = noise(48_000);
        let table = rising_sines(3);
        let sample = Source::Sample { samples: &samples, root_step: 0.01, id: 7 };
        let feed = |from_sample: bool| Feed {
            table: Some(Source::Wavetable(&table)),
            samples: [Some(sample), None],
            start_sample: from_sample.then_some(0),
        };
        let settings = GrainSettings::default();
        let mut cloud = started(0.01);
        for _ in 0..9_600 {
            cloud.next_from(&feed(true), &settings, 48_000.0);
        }
        assert!(cloud.reads_sample(7));
        // A quarter of a grain: the last grain from the sample started no
        // more than half a grain before the change.
        for _ in 0..1_200 {
            cloud.next_from(&feed(false), &settings, 48_000.0);
        }
        assert!(cloud.reads_sample(7), "the sample's grains were cut off");
        for _ in 0..4_800 {
            cloud.next_from(&feed(false), &settings, 48_000.0);
        }
        assert!(!cloud.reads_sample(7), "a grain started from the sample after the change");
        assert!(cloud.active() > 0);
    }

    /// With nothing to start from, no grain starts, and the ones sounding
    /// play out.
    #[test]
    fn with_nothing_to_start_from_the_cloud_plays_out() {
        let samples = dc();
        let sample = Source::Sample { samples: &samples, root_step: 0.01, id: 3 };
        let mut cloud = started(0.01);
        for _ in 0..4_800 {
            cloud.next_from(&Feed::only(sample), &GrainSettings::default(), 48_000.0);
        }
        let started_before = cloud.started();
        let nothing = Feed { samples: [Some(sample), None], start_sample: Some(1), ..Feed::default() };
        let played: Vec<f32> =
            (0..9_600).map(|_| cloud.next_from(&nothing, &GrainSettings::default(), 48_000.0)).collect();
        assert_eq!(cloud.started(), started_before);
        assert_eq!(cloud.active(), 0);
        assert!(played[0] > 0.5, "the grains sounding stopped at once: {}", played[0]);
        assert!(played[9_599] == 0.0);
    }

    /// The grains play what they played before they were first made faster,
    /// to within float rounding: from tables, two tables crossfading, samples
    /// and nothing, with the source changing under grains still sounding,
    /// with every window, on a low and a high note, with the pool full,
    /// grains sprayed, scattered and transposed, frozen, and settings
    /// changing as they play.
    #[test]
    fn grains_play_as_they_did_before_they_were_made_faster() {
        let long = noise(48_000);
        let short = [1.0, -1.0, 0.5];
        let (table, other) = (rising_sines(49), rising_sines(3));
        let long = Source::Sample { samples: &long, root_step: 0.004, id: 1 };
        let short = Source::Sample { samples: &short, root_step: 0.01, id: 2 };
        let feeds = [
            Feed::only(Source::Wavetable(&table)),
            Feed::only(Source::Wavetables { playing: &table, leaving: &other, leaving_share: 0.4 }),
            Feed::only(long),
            Feed::only(Source::Wavetables { playing: &other, leaving: &table, leaving_share: 1.5 }),
            Feed { table: Some(Source::Wavetable(&other)), samples: [Some(long), Some(short)], start_sample: Some(1) },
            Feed::only(Source::Wavetables { playing: &table, leaving: &other, leaving_share: 0.0 }),
            Feed { table: Some(long), samples: [Some(short), Some(long)], start_sample: None },
            Feed::default(),
        ];
        let full = GrainSettings {
            size: MAX_SIZE,
            density: MAX_DENSITY,
            position: 0.5,
            spray: 0.5,
            frame_spray: 0.5,
            scatter: 50.0,
            ..GrainSettings::default()
        };
        let busy = GrainSettings {
            size: 0.01,
            density: 150.0,
            position: 0.8,
            spray: 1.0,
            frame_spray: 1.0,
            transpose: 12.0,
            scatter: MAX_SCATTER,
            ..GrainSettings::default()
        };
        let frozen = GrainSettings { freeze: true, transpose: -7.0, ..full };
        let sample_rate = 48_000.0;
        let mut loudest = 0.0f32;
        for window in Window::ALL {
            for (s, settings) in [full, busy, frozen, GrainSettings::default()].into_iter().enumerate() {
                for step in [0.004, 12_543.9 / sample_rate] {
                    let mut old = before::GrainCloud::new(s);
                    old.start(step);
                    let mut after = GrainCloud::new(s);
                    after.start(step);
                    for i in 0..feeds.len() * 2_400 {
                        let feed = &feeds[i / 2_400];
                        // Every fifth stretch of 1000 samples, longer, higher
                        // grains, for the settings that are kept.
                        let settings = if (i / 1_000) % 5 == 4 {
                            GrainSettings { size: settings.size * 1.5, transpose: settings.transpose + 3.0, ..settings }
                        } else {
                            settings
                        };
                        let settings = GrainSettings { window, ..settings };
                        let want = old.next_from_before(feed, &settings, sample_rate);
                        let got = after.next_from(feed, &settings, sample_rate);
                        assert!(
                            (got - want).abs() <= 1e-5,
                            "{window:?}, settings {s}, step {step}, feed {}: {got}, not {want}, at {i}",
                            i / 2_400
                        );
                        loudest = loudest.max(want.abs());
                    }
                    assert_eq!(after.started(), old.started());
                }
            }
        }
        assert!(loudest > 0.5, "the clouds were nearly silent, so the test proves little: {loudest}");
    }

    /// Reading the four samples around a place side by side, as nearly every
    /// place in a cycle is read, reads what reading them one at a time
    /// does, around every place in a cycle of every level's length, and
    /// past its end.
    #[test]
    fn reading_around_a_place_reads_each_sample_as_one_at_a_time() {
        for level in 0..LEVELS {
            let len = level_len(level);
            let cycle: Vec<f32> = (0..len).map(|i| i as f32 + 0.5).collect();
            // Adding `wrap` steps back one sample.
            let wrap = len - 1;
            for i in 0..len + 5 {
                let want = [cycle[(i + wrap) & wrap], cycle[i & wrap], cycle[(i + 1) & wrap], cycle[(i + 2) & wrap]];
                assert_eq!(around(&cycle, i), want, "level {level}, place {i}");
            }
        }
    }

    /// Asserts that `cloud` shows what `old` shows, `i` samples into `what`:
    /// the grains sounding and started, the samples they read, the read head
    /// and the grain screen.
    fn assert_seen_as_before(old: &before::GrainCloud, cloud: &GrainCloud, what: &str, i: usize) {
        assert_eq!(cloud.active(), old.active(), "{what}: grains sounding at {i}");
        assert_eq!(cloud.started(), old.started(), "{what}: grains started at {i}");
        for id in 0..4 {
            assert_eq!(cloud.reads_sample(id), old.reads_sample(id), "{what}: reading sample {id} at {i}");
        }
        for (position, frames, sample_len) in [(0.3, 49, None), (0.7, 3, Some(48_000)), (0.9, 1, Some(3))] {
            let (got, want) = (cloud.head(position, frames, sample_len), old.head(position, frames, sample_len));
            assert_eq!(got.to_bits(), want.to_bits(), "{what}: the read head at {i}");
        }
        let sample_len = |id: u32| [None, Some(48_000), Some(3), Some(1)].get(id as usize).copied().flatten();
        let (mut seen, mut was) = (Vec::new(), Vec::new());
        cloud.glimpse(49, sample_len, |slot, glimpse| seen.push((slot, glimpse)));
        old.glimpse(49, sample_len, |slot, glimpse| was.push((slot, glimpse)));
        assert_eq!(seen, was, "{what}: the grain screen at {i}");
    }

    /// The cloud plays what it played before its pool was laid out field by
    /// field, to the bit: from one table, from two crossfading (none, some
    /// and all of the one leaving), from a table of one frame, from long,
    /// short and one-sample samples, from a sample and a table together, and
    /// from nothing, with the source changing under grains still sounding;
    /// with every window, on low, middle and high notes, at three sample
    /// rates; with the pool full and sparse, grains sprayed, sprayed across
    /// the frames, scattered and transposed, frozen and not, settings
    /// changing as they play and settings that are not numbers; through a
    /// legato change of note and a new note. It starts as many grains, keeps
    /// as many sounding, reads the same samples, and shows the grain screen
    /// the same grains in the same places. Then the CPU budget's own patch,
    /// with the pool full, on its lowest and highest notes.
    #[test]
    fn grains_play_to_the_bit_as_before() {
        let long = noise(48_000);
        let short = [1.0, -1.0, 0.5];
        let one = [0.75];
        let (table, other, single) = (rising_sines(49), rising_sines(3), rising_sines(1));
        let long = Source::Sample { samples: &long, root_step: 0.004, id: 1 };
        let short = Source::Sample { samples: &short, root_step: 0.01, id: 2 };
        let one = Source::Sample { samples: &one, root_step: 0.5, id: 3 };
        let feeds = [
            Feed::only(Source::Wavetable(&table)),
            Feed::only(Source::Wavetables { playing: &table, leaving: &other, leaving_share: 0.4 }),
            Feed::only(long),
            Feed::only(Source::Wavetables { playing: &other, leaving: &table, leaving_share: 1.5 }),
            Feed { table: Some(Source::Wavetable(&other)), samples: [Some(long), Some(short)], start_sample: Some(1) },
            Feed::only(Source::Wavetable(&single)),
            Feed { table: Some(Source::Wavetable(&table)), samples: [Some(one), None], start_sample: Some(0) },
            Feed::only(Source::Wavetables { playing: &table, leaving: &other, leaving_share: 0.0 }),
            Feed { table: Some(long), samples: [Some(short), Some(long)], start_sample: None },
            Feed::default(),
        ];
        // The pool full by 0.2 s in.
        let full = GrainSettings {
            size: 0.2,
            density: MAX_DENSITY,
            position: 0.5,
            spray: 0.5,
            frame_spray: 0.5,
            scatter: 50.0,
            ..GrainSettings::default()
        };
        let busy = GrainSettings {
            size: 0.01,
            density: 150.0,
            position: 0.8,
            spray: 1.0,
            frame_spray: 1.0,
            transpose: 12.0,
            scatter: MAX_SCATTER,
            ..GrainSettings::default()
        };
        let frozen = GrainSettings { freeze: true, transpose: -7.0, ..full };
        let sparse = GrainSettings {
            size: 0.05,
            density: 3.0,
            position: 0.3,
            spray: 0.2,
            frame_spray: 0.9,
            transpose: -MAX_TRANSPOSE,
            scatter: 300.0,
            ..GrainSettings::default()
        };
        let nonsense = GrainSettings {
            size: f32::NAN,
            density: f32::INFINITY,
            position: -1.0,
            spray: f32::NAN,
            frame_spray: 7.0,
            transpose: f32::NEG_INFINITY,
            scatter: f32::NAN,
            ..GrainSettings::default()
        };
        let all = [full, busy, frozen, GrainSettings::default(), sparse, nonsense];
        let stretch = 1_200;
        let mut loudest = 0.0f32;
        for window in Window::ALL {
            for (s, settings) in all.into_iter().enumerate() {
                for (n, step) in [0.004, 220.0 / 48_000.0, 12_543.9 / 48_000.0].into_iter().enumerate() {
                    let sample_rate = SAMPLE_RATES[(s + n) % SAMPLE_RATES.len()];
                    let what = format!("{window:?}, settings {s}, step {step}, {sample_rate} Hz");
                    let mut old = before::GrainCloud::new(s + n);
                    let mut cloud = GrainCloud::new(s + n);
                    old.start(step);
                    cloud.start(step);
                    for i in 0..feeds.len() * stretch {
                        if i == 5 * stretch {
                            // A legato change of note.
                            old.retune(step * 1.5);
                            cloud.retune(step * 1.5);
                        }
                        if i == 8 * stretch {
                            old.start(step);
                            cloud.start(step);
                        }
                        let feed = &feeds[i / stretch];
                        // Every fifth stretch of 1000 samples, longer, higher
                        // grains, sprayed less.
                        let settings = if (i / 1_000) % 5 == 4 {
                            GrainSettings {
                                size: settings.size * 1.5,
                                transpose: settings.transpose + 3.0,
                                spray: settings.spray * 0.5,
                                ..settings
                            }
                        } else {
                            settings
                        };
                        let settings = GrainSettings { window, ..settings };
                        let want = old.next_from(feed, &settings, sample_rate);
                        let got = cloud.next_from(feed, &settings, sample_rate);
                        assert_eq!(
                            got.to_bits(),
                            want.to_bits(),
                            "{what}, feed {}: {got}, not {want}, at {i}",
                            i / stretch
                        );
                        loudest = loudest.max(want.abs());
                        if i % 250 == 0 {
                            assert_seen_as_before(&old, &cloud, &what, i);
                        }
                    }
                    assert_seen_as_before(&old, &cloud, &what, feeds.len() * stretch);
                }
            }
        }
        assert!(loudest > 0.5, "the clouds were nearly silent, so the test proves little: {loudest}");

        // The CPU budget's patch (`crate::tests`), from a table of 49 frames.
        let settings = GrainSettings {
            size: MAX_SIZE,
            density: MAX_DENSITY,
            position: 0.5,
            spray: 0.5,
            frame_spray: 0.5,
            scatter: 50.0,
            ..GrainSettings::default()
        };
        let source = Source::Wavetable(&table);
        for (n, hz) in [130.81, 311.13].into_iter().enumerate() {
            let mut old = before::GrainCloud::new(n);
            let mut cloud = GrainCloud::new(n);
            old.start(hz / 48_000.0);
            cloud.start(hz / 48_000.0);
            for i in 0..30_000 {
                let want = old.next_from(&Feed::only(source), &settings, 48_000.0);
                let got = cloud.next_from(&Feed::only(source), &settings, 48_000.0);
                assert_eq!(got.to_bits(), want.to_bits(), "{hz} Hz: {got}, not {want}, at {i}");
            }
            assert_eq!(cloud.active(), MAX_GRAINS, "{hz} Hz: the pool is not full, so the test proves less");
            assert_seen_as_before(&old, &cloud, &format!("the CPU patch at {hz} Hz"), 30_000);
        }
    }

    #[test]
    fn folding_keeps_a_frame_in_the_table() {
        for (x, want) in [(0.0, 0.0), (3.0, 3.0), (4.0, 4.0), (5.0, 3.0), (8.0, 0.0), (9.5, 1.5), (-1.0, 1.0)] {
            assert!((fold(x, 4.0) - want).abs() < 1e-9, "{x} folds to {}, not {want}", fold(x, 4.0));
        }
    }

    /// What the faceplate's grain screen is shown: each sounding grain at its
    /// place in the source, at its window's level, and the read head moving
    /// on from the position, or held by freeze.
    #[test]
    fn the_grain_screen_sees_where_grains_read() {
        let samples = dc();
        let source = Source::Sample { samples: &samples, root_step: 0.01, id: 3 };
        let settings = GrainSettings { position: 0.25, size: 0.1, density: 40.0, ..GrainSettings::default() };
        let mut cloud = started(0.01);
        assert_eq!(cloud.head(0.25, 49, Some(samples.len())), 0.25);
        play(&mut cloud, source, &settings, 48_000.0, 4_800);
        // A tenth of a second on: the head has gone 4,800 of 48,000 samples.
        assert!((cloud.head(0.25, 49, Some(samples.len())) - 0.35).abs() < 1e-4);

        let mut seen = Vec::new();
        cloud.glimpse(49, |id| (id == 3).then_some(samples.len()), |slot, glimpse| seen.push((slot, glimpse)));
        assert_eq!(seen.len(), cloud.active(), "every sounding grain is seen once");
        assert!(!seen.is_empty());
        for (_, glimpse) in &seen {
            // No spray: each grain is between where the head was when it
            // started and where it is now.
            assert!((0.25..=0.35).contains(&glimpse.at), "{glimpse:?}");
            assert!((0.0..=1.0).contains(&glimpse.level), "{glimpse:?}");
        }
        // A grain from a sample the slot no longer holds is not shown.
        let mut none = 0;
        cloud.glimpse(49, |_| None, |_, _| none += 1);
        assert_eq!(none, 0);

        // Frozen, the head holds still.
        let frozen = GrainSettings { freeze: true, ..settings };
        let before = cloud.head(0.25, 49, Some(samples.len()));
        play(&mut cloud, source, &frozen, 48_000.0, 4_800);
        assert_eq!(cloud.head(0.25, 49, Some(samples.len())), before);

        // In a table, a grain shows its frame, and the head moves one frame
        // every FRAME_LEN samples, turning back at the end.
        let table = rising_sines(5);
        let mut cloud = started(0.01);
        let settings = GrainSettings { position: 0.5, ..GrainSettings::default() };
        play(&mut cloud, Source::Wavetable(&table), &settings, 48_000.0, 1);
        let mut frames = Vec::new();
        cloud.glimpse(5, |_| None, |_, glimpse| frames.push(glimpse.at));
        assert_eq!(frames, [0.5]);
        assert_eq!(cloud.head(0.5, 5, None), (2.0 + 1.0 / FRAME_LEN as f32) / 4.0);
        play(&mut cloud, Source::Wavetable(&table), &settings, 48_000.0, 3 * FRAME_LEN - 1);
        // From frame 2, three frames on is frame 5, past the last (4): back to 3.
        assert!((cloud.head(0.5, 5, None) - 0.75).abs() < 1e-6);
        // Out of range settings stay on the screen.
        assert_eq!(cloud.head(f32::NAN, 5, Some(0)), cloud.head(0.0, 5, None));
        assert!((0.0..=1.0).contains(&cloud.head(7.0, 5, None)));
    }
}
