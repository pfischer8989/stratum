//! Spectral warp: each voice's own stretched cycle of its slot's table.
//!
//! Spectral moves each harmonic `k` of the wave to `k^e`, with `e` going from
//! 1 up to 1 + `crate::warp::SPECTRAL_STRETCH` in a straight line as the
//! amount goes from 0 to 1. Harmonic 1 stays where it is, so the pitch does
//! too. No way of reading the table's cycles moves harmonics, so a voice makes
//! a cycle of its own from the table's spectra ([`Wavetable::spectrum`]):
//!
//! 1. It blends the spectra of the two frames either side of the position,
//!    as the oscillator blends their cycles, and, while a change of table
//!    fades, the spectrum of the table it fades from, by how much of that is
//!    still heard. The transform is linear, so this blends the cycles.
//! 2. It moves each harmonic `k` to `k^e`. Where that falls between two
//!    harmonics, it is split between them, the nearer getting more, so the
//!    sound moves smoothly with the amount.
//! 3. It keeps only the harmonics the voice's table level keeps, the ones
//!    under the Nyquist frequency at its pitch, so it does not alias. A
//!    harmonic moving past the top fades out across the last one's width.
//! 4. One inverse transform ([`Fft::inverse`]) of the level's length turns
//!    that into the cycle, which the voice reads as it reads a table's.
//!
//! A voice makes a new cycle at most once every [`PERIOD_SECONDS`], on a
//! clock of its own, and only when what it is made from has changed: the
//! position, the amount, the table, or the voice's level. It then crossfades
//! from the cycle before to the new one in a straight line over the next
//! period, so a moving amount or position glides rather than steps. While
//! nothing changes, a note makes its cycle once, when it starts. A change of
//! level (a legato note, or unison copies retuned) is made at once. To fewer
//! harmonics, as for a higher note, it remakes the cycles being read in
//! place, each from what it was made from, so none it reads keeps harmonics
//! the new level drops, even mid-crossfade, and a crossfade under way goes
//! on. To more harmonics, it crossfades as any other change, once no
//! crossfade is under way. The clocks of the voices and slots are spread
//! across the period, so they do not all make their cycles in one sample.
//!
//! Everything is allocated in [`Resynth::new`] and [`Cycles::new`], off the
//! audio thread: making and reading cycles allocates nothing.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::ops::Index;

use crate::fft::Fft;
use crate::oscillator::Oscillator;
use crate::wavetable::{level_harmonics, level_len, Wavetable, MAX_LEVEL_LEN, SPECTRUM_LEN};

/// How often, at most, a voice makes a new cycle, and how long it takes to
/// crossfade to it: 10 ms, 480 samples at 48 kHz.
pub const PERIOD_SECONDS: f32 = 0.010;

/// The period in samples at `sample_rate`: at least 1.
#[must_use]
pub fn period(sample_rate: f32) -> u32 {
    let samples = (PERIOD_SECONDS * sample_rate).round();
    // `as` turns NaN into 0, and anything too big into the largest.
    (samples as u32).max(1)
}

/// What a voice's cycle is made from.
#[derive(Clone, Copy, Debug)]
pub struct Recipe {
    /// The table playing, as an index into the tables.
    pub playing: usize,
    /// The table a change of table is fading from, and how much of it is
    /// still heard, falling from 1 to 0. While it is 0, `leaving` is not read.
    pub leaving: usize,
    pub leaving_share: f32,
    /// From 0, the table's first frame, to 1, its last.
    pub position: f32,
    /// Spectral's exponent, from 1 up: harmonic `k` moves to `k^exponent`.
    pub exponent: f32,
    /// The table level whose harmonics it keeps.
    pub level: usize,
}

impl Recipe {
    /// Whether it makes the same cycle as `other`. Floats are compared by
    /// their bits, so a NaN matches itself.
    fn same(&self, other: &Self) -> bool {
        let bits = |recipe: &Self| [recipe.leaving_share, recipe.position, recipe.exponent].map(f32::to_bits);
        self.playing == other.playing
            && self.level == other.level
            && bits(self) == bits(other)
            && (self.leaving_share == 0.0 || self.leaving == other.leaving)
    }
}

/// What every voice's cycles are made with: the transform, its workspace, and
/// the base-2 logarithm of each harmonic, so moving one takes one power.
pub struct Resynth {
    fft: Fft,
    re: Vec<f32>,
    im: Vec<f32>,
    log2s: Vec<f32>,
}

impl Resynth {
    /// Allocates: never for the audio thread.
    #[must_use]
    pub fn new() -> Self {
        Self {
            fft: Fft::new(),
            re: vec![0.0; MAX_LEVEL_LEN],
            im: vec![0.0; MAX_LEVEL_LEN],
            log2s: (0..SPECTRUM_LEN).map(|h| if h == 0 { 0.0 } else { (h as f32).log2() }).collect(),
        }
    }

    /// Makes the cycle `recipe` says, from `tables` (the factory tables, or
    /// those and the slots' imported ones), in the start of `cycle`, and
    /// gives its length: its level's. Allocates nothing.
    pub fn make<T>(&mut self, tables: &T, recipe: &Recipe, cycle: &mut [f32]) -> usize
    where
        T: Index<usize, Output = Wavetable> + ?Sized,
    {
        let len = level_len(recipe.level);
        let Self { fft, re, im, log2s } = self;
        let (re, im) = (&mut re[..len], &mut im[..len]);
        re.fill(0.0);
        im.fill(0.0);
        let (stretch, top) = (recipe.exponent - 1.0, level_harmonics(recipe.level));
        let spectrum = Spectrum { stretch, top, log2s: &log2s[..] };
        let share = recipe.leaving_share;
        // As the oscillator blends the two tables: the one playing, moved
        // `share` of the way to the one leaving.
        spectrum.add(&tables[recipe.playing], recipe.position, 1.0 - share, re, im);
        if share > 0.0 {
            spectrum.add(&tables[recipe.leaving], recipe.position, share, re, im);
        }
        fft.inverse(re, im);
        cycle[..len].copy_from_slice(re);
        len
    }
}

impl Default for Resynth {
    fn default() -> Self {
        Self::new()
    }
}

/// How a cycle's spectrum is put together: each harmonic `k` moves to
/// `k^(1 + stretch)`, and only those up to `top` are kept.
struct Spectrum<'a> {
    stretch: f32,
    top: usize,
    log2s: &'a [f32],
}

impl Spectrum<'_> {
    /// Adds `table`'s spectrum at `position`, times `weight`, to `re` and
    /// `im`, each harmonic moved, split between the two it falls between.
    fn add(&self, table: &Wavetable, position: f32, weight: f32, re: &mut [f32], im: &mut [f32]) {
        let (frame, morph) = Oscillator::place(table, position);
        let last = table.frames() - 1;
        let (from_re, from_im) = table.spectrum(frame.min(last));
        let (to_re, to_im) = table.spectrum((frame + 1).min(last));
        let top = self.top;
        for k in 1..SPECTRUM_LEN {
            // `k^(1 + stretch)`, as `k` times `k^stretch`: `k` itself, to the
            // bit, with no stretch. It only rises with `k`.
            let moved = k as f32 * (self.stretch * self.log2s[k]).exp2();
            // `as` turns NaN into 0, which ends it.
            let below = moved as usize;
            if below > top || below == 0 {
                break;
            }
            let above_share = moved - below as f32;
            let x_re = (from_re[k] + (to_re[k] - from_re[k]) * morph) * weight;
            let x_im = (from_im[k] + (to_im[k] - from_im[k]) * morph) * weight;
            re[below] += x_re * (1.0 - above_share);
            im[below] += x_im * (1.0 - above_share);
            // Past the top, the share above is dropped: a harmonic fades out
            // as it moves from the top to one past it.
            if below < top {
                re[below + 1] += x_re * above_share;
                im[below + 1] += x_im * above_share;
            }
        }
    }
}

/// One voice's cycles for one slot: the one it made last, and the one before,
/// which it crossfades from over a period after making the last.
pub struct Cycles {
    buffers: [Vec<f32>; 2],
    /// How much of each buffer is its cycle: a power of two.
    lens: [usize; 2],
    /// Which buffer holds the cycle made last.
    now: usize,
    /// What the cycle made last was made from: none before the first, or once
    /// forgotten.
    made: Option<Recipe>,
    /// What the cycle before was made from, while it is crossfaded from.
    before: Recipe,
    /// Samples until its clock next lets it make a cycle.
    countdown: u32,
    /// Samples left of the crossfade from the cycle before, and how much of
    /// that one is heard this sample, falling from 1 to exactly 0.
    fading: u32,
    before_share: f32,
}

impl Cycles {
    /// Allocates: never for the audio thread.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffers: [vec![0.0; MAX_LEVEL_LEN], vec![0.0; MAX_LEVEL_LEN]],
            lens: [MAX_LEVEL_LEN; 2],
            now: 0,
            made: None,
            before: Recipe { playing: 0, leaving: 0, leaving_share: 0.0, position: 0.0, exponent: 1.0, level: 0 },
            countdown: 0,
            fading: 0,
            before_share: 0.0,
        }
    }

    /// Forgets its cycles: the next time it is read, it makes one afresh,
    /// with nothing to crossfade from. For a voice starting a note, or no
    /// longer reading them.
    pub fn forget(&mut self) {
        self.made = None;
        self.fading = 0;
        self.before_share = 0.0;
    }

    /// Sets its clock to let it make a cycle `countdown` samples from now,
    /// and every period after that.
    pub fn set_clock(&mut self, countdown: u32) {
        self.countdown = countdown;
    }

    /// Readies it to be read this sample, for a voice whose cycle is made as
    /// `recipe` says, its clock going round every `period` samples. With no
    /// cycle made, it makes one at once. Otherwise, a level with fewer
    /// harmonics remakes the cycles being read in place at once, each from its
    /// own recipe at that level, leaving any crossfade under way as it is.
    /// Then, once no crossfade is under way, it makes a new one if the recipe
    /// has changed, when its clock says or, for a level with more harmonics,
    /// at once, and crossfades to it over the next `period` samples. Then it
    /// moves its clock and the crossfade on a sample.
    pub fn follow<T>(&mut self, recipe: &Recipe, resynth: &mut Resynth, tables: &T, period: u32)
    where
        T: Index<usize, Output = Wavetable> + ?Sized,
    {
        let period = period.max(1);
        let tick = self.countdown == 0;
        if tick {
            self.countdown = period;
        }
        let make = match self.made {
            None => {
                self.fading = 0;
                true
            }
            Some(mut made) => {
                if recipe.level > made.level {
                    made.level = recipe.level;
                    self.remake(self.now, &made, resynth, tables);
                    self.made = Some(made);
                }
                if self.fading > 0 && recipe.level > self.before.level {
                    self.before.level = recipe.level;
                    let before = self.before;
                    self.remake(self.now ^ 1, &before, resynth, tables);
                }
                let due = self.fading == 0 && (tick || made.level != recipe.level) && !made.same(recipe);
                if due {
                    self.before = made;
                    self.now ^= 1;
                    self.fading = period;
                }
                due
            }
        };
        if make {
            self.remake(self.now, recipe, resynth, tables);
            self.made = Some(*recipe);
        }
        self.before_share = (self.fading as f32 / period as f32).min(1.0);
        self.countdown -= 1;
        self.fading = self.fading.saturating_sub(1);
    }

    /// Makes the cycle `recipe` says in buffer `buffer`.
    fn remake<T>(&mut self, buffer: usize, recipe: &Recipe, resynth: &mut Resynth, tables: &T)
    where
        T: Index<usize, Output = Wavetable> + ?Sized,
    {
        self.lens[buffer] = resynth.make(tables, recipe, &mut self.buffers[buffer]);
    }

    /// `osc`'s wave now, one of the voice's unison copies, in its cycles, as
    /// [`Self::follow`] readied them this sample.
    #[inline]
    #[must_use]
    pub fn read(&self, osc: &Oscillator) -> f32 {
        let now = self.now;
        let wave = osc.read_cycle(&self.buffers[now][..self.lens[now]]);
        if self.before_share > 0.0 {
            let before = osc.read_cycle(&self.buffers[now ^ 1][..self.lens[now ^ 1]]);
            wave + (before - wave) * self.before_share
        } else {
            wave
        }
    }
}

impl Default for Cycles {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use aura::prelude::ParamEnum;

    use super::*;
    use crate::factory_tables::{factory_tables, TableChoice};
    use crate::test_support::{count_allocations, harmonic_levels};
    use crate::wavetable::{FRAME_LEN, LEVELS};

    /// A recipe for `table` at `position`, stretched by `exponent`, keeping
    /// `level`'s harmonics, with no change of table fading.
    fn recipe(table: usize, position: f32, exponent: f32, level: usize) -> Recipe {
        Recipe { playing: table, leaving: 0, leaving_share: 0.0, position, exponent, level }
    }

    /// The cycle `recipe` makes from `tables`.
    fn made(tables: &[Wavetable], recipe: &Recipe) -> Vec<f32> {
        let mut cycle = vec![f32::NAN; MAX_LEVEL_LEN];
        let len = Resynth::new().make(tables, recipe, &mut cycle);
        cycle.truncate(len);
        cycle
    }

    /// With no stretch, the cycle made is the table's own at that level and
    /// position, blended between frames as the oscillator blends them, and
    /// between two tables as a change of table blends them: on every factory
    /// table, at every level.
    #[test]
    fn with_no_stretch_it_makes_the_tables_own_cycle() {
        let tables = factory_tables();
        let blended = |table: &Wavetable, position: f32, level: usize, i: usize| {
            let (frame, morph) = Oscillator::place(table, position);
            let last = table.frames() - 1;
            let (from, to) = (table.cycle(frame.min(last), level)[i], table.cycle((frame + 1).min(last), level)[i]);
            from + (to - from) * morph
        };
        for (t, table) in tables.iter().enumerate() {
            for position in [0.0, 0.37, 1.0] {
                for level in 0..LEVELS {
                    let leaving = (t + 5) % tables.len();
                    let plain = recipe(t, position, 1.0, level);
                    let fading = Recipe { leaving, leaving_share: 0.25, ..plain };
                    let (plain, fading) = (made(tables, &plain), made(tables, &fading));
                    assert_eq!(plain.len(), level_len(level));
                    for i in 0..plain.len() {
                        let want = blended(table, position, level, i);
                        let what = format!("table {t} at {position}, level {level}, sample {i}");
                        assert!((plain[i] - want).abs() < 1e-4, "{what}: {}, not {want}", plain[i]);
                        let want = want + (blended(&tables[leaving], position, level, i) - want) * 0.25;
                        assert!((fading[i] - want).abs() < 1e-4, "{what}, fading: {}, not {want}", fading[i]);
                    }
                }
            }
        }
    }

    /// One frame: a cosine at harmonic 2, half full scale, and a sine at
    /// harmonic 3, a quarter.
    fn two_harmonics() -> Vec<Wavetable> {
        let frame: Vec<f32> = (0..FRAME_LEN)
            .map(|n| {
                let phase = std::f32::consts::TAU * n as f32 / FRAME_LEN as f32;
                0.5 * (2.0 * phase).cos() + 0.25 * (3.0 * phase).sin()
            })
            .collect();
        vec![Wavetable::new(&frame).expect("a valid table")]
    }

    /// Harmonic `k` moves to `k^e`: at an exponent of 2, harmonics 2 and 3
    /// move to 4 and 9, whole; at 1.5, to 2.83 and 5.20, each split between
    /// the two harmonics either side, the nearer getting more. Nothing else
    /// sounds.
    #[test]
    fn each_harmonic_moves_to_its_power() {
        let tables = two_harmonics();
        let split = |k: f32, e: f32, amplitude: f32| {
            let moved = k.powf(e);
            let below = moved.floor();
            [(below as usize, amplitude * (1.0 + below - moved)), (below as usize + 1, amplitude * (moved - below))]
        };
        for exponent in [1.0, 1.5, 2.0] {
            let levels = harmonic_levels(&made(&tables, &recipe(0, 0.0, exponent, 0)));
            let mut want = vec![0.0; levels.len()];
            for (k, amplitude) in [(2.0, 0.5), (3.0, 0.25)] {
                for (h, part) in split(k, exponent, amplitude) {
                    want[h] += part;
                }
            }
            for (h, (got, want)) in levels.iter().zip(&want).enumerate() {
                assert!((got - want).abs() < 1e-3, "exponent {exponent}, harmonic {h}: {got}, not {want}");
            }
        }
    }

    /// Whatever the stretch, a cycle keeps no harmonic above its level's
    /// highest, and has something below it: on a saw, every level.
    #[test]
    fn it_keeps_only_the_harmonics_its_level_keeps() {
        let tables = factory_tables();
        // The last frame of this table is a saw.
        let saw = TableChoice::RisingHarmonics.to_index();
        for exponent in [1.0, 1.3, 1.5, 2.0] {
            for level in 0..LEVELS {
                let levels = harmonic_levels(&made(tables, &recipe(saw, 1.0, exponent, level)));
                let top = level_harmonics(level);
                let what = format!("exponent {exponent}, level {level}");
                assert!(levels[1] > 0.1, "{what}: no fundamental");
                for (h, got) in levels.iter().enumerate().skip(top + 1) {
                    assert!(*got < 1e-5, "{what}: harmonic {h} at {got}, above the top, {top}");
                }
            }
        }
    }

    /// Every cycle made, on every factory table, at the ends and the middle
    /// of the table and of the stretch, at levels from the most harmonics to
    /// a sine, is finite and within what its spectrum can reach: the sum of
    /// its harmonics' sizes, each the larger of the two frames' it is blended
    /// from. Moving and splitting harmonics never adds to that sum.
    #[test]
    fn every_cycle_is_finite_and_within_its_spectrums_reach() {
        let tables = factory_tables();
        for (t, table) in tables.iter().enumerate() {
            for position in [0.0, 0.5, 1.0] {
                let (frame, _) = Oscillator::place(table, position);
                let last = table.frames() - 1;
                let size = |frame: usize, k: usize| {
                    let (re, im) = table.spectrum(frame);
                    re[k].hypot(im[k])
                };
                let reach: f32 = (1..SPECTRUM_LEN)
                    .map(|k| size(frame.min(last), k).max(size((frame + 1).min(last), k)))
                    .sum();
                for exponent in [1.0, 1.5, 2.0] {
                    for level in [0, 3, 6, LEVELS - 1] {
                        let cycle = made(tables, &recipe(t, position, exponent, level));
                        let what = format!("table {t} at {position}, exponent {exponent}, level {level}");
                        let peak = cycle.iter().fold(0.0f32, |peak, sample| {
                            assert!(sample.is_finite(), "{what}: {sample}");
                            peak.max(sample.abs())
                        });
                        assert!(peak <= reach * 1.001 + 1e-4, "{what}: peak {peak}, reach {reach}");
                    }
                }
            }
        }
    }

    /// A two-frame table: a sine, then the sine upside down.
    fn sine_and_inverse() -> Vec<Wavetable> {
        let sine = |n: usize| (std::f32::consts::TAU * n as f32 / FRAME_LEN as f32).sin();
        let frames: Vec<f32> = (0..2 * FRAME_LEN).map(|n| if n < FRAME_LEN { sine(n) } else { -sine(n) }).collect();
        vec![Wavetable::new(&frames).expect("a valid table")]
    }

    /// A voice makes its first cycle at once; then a change waits for its
    /// clock, and crossfades in a straight line over a period; a change
    /// during a crossfade waits for the next tick after it; a level with fewer
    /// harmonics remakes the cycles in place at once, even mid-crossfade,
    /// which goes on; a level with more is made at once, once no crossfade is
    /// under way; and forgetting starts afresh, with nothing to crossfade
    /// from.
    #[test]
    fn cycles_are_made_on_their_clock_and_crossfaded() {
        let tables = sine_and_inverse();
        let mut resynth = Resynth::new();
        let mut cycles = Cycles::new();
        // A quarter of the way through its cycle, held there: the sine's
        // peak, 1, or -1 upside down.
        let osc = Oscillator::new(0.0).at_phase(0.25);
        let (up, down) = (recipe(0, 0.0, 1.0, 0), recipe(0, 1.0, 1.0, 0));
        let period = 8;
        cycles.set_clock(3);
        // What `cycles` plays for `samples` samples of `recipe`.
        let mut play = |cycles: &mut Cycles, recipe: &Recipe, samples: usize| -> Vec<f32> {
            let mut next = || {
                cycles.follow(recipe, &mut resynth, &tables, period);
                cycles.read(&osc)
            };
            (0..samples).map(|_| next()).collect()
        };
        // Sample 0: the first cycle, at once. Samples 1 and 2: a change waits
        // for the clock, which ticks at sample 3.
        let mut heard = play(&mut cycles, &up, 1);
        heard.extend(play(&mut cycles, &down, 4));
        // Sample 5, mid-crossfade: a change back waits for the tick at 11.
        heard.extend(play(&mut cycles, &up, 14));
        #[rustfmt::skip]
        let want = [
            1.0, 1.0, 1.0,
            // Down, over 8 samples from sample 3.
            1.0, 0.75, 0.5, 0.25, 0.0, -0.25, -0.5, -0.75,
            // Up again, from the tick at 11.
            -1.0, -0.75, -0.5, -0.25, 0.0, 0.25, 0.5, 0.75,
        ];
        assert_eq!(heard.len(), want.len());
        for (i, (got, want)) in heard.iter().zip(want).enumerate() {
            assert!((got - want).abs() < 1e-4, "sample {i}: {got}, not {want}");
        }

        // Sample 19, a tick, and on, with nothing changed: nothing is made.
        let made_before = cycles.now;
        let held = play(&mut cycles, &up, 10);
        assert_eq!((cycles.now, cycles.fading, cycles.before_share), (made_before, 0, 0.0));
        assert!(held.iter().all(|wave| (wave - 1.0).abs() < 1e-4), "{held:?}");
        // Sample 29, not a tick: fewer harmonics, remade in place at once,
        // with no crossfade.
        let coarser = Recipe { level: 3, ..up };
        let wave = play(&mut cycles, &coarser, 1)[0];
        assert_eq!((cycles.now, cycles.lens[cycles.now], cycles.before_share), (made_before, level_len(3), 0.0));
        assert!((wave - 1.0).abs() < 1e-4, "{wave}");

        // Sample 30, not a tick: more harmonics, and the position, made at
        // once and crossfaded to.
        let wave = play(&mut cycles, &down, 1)[0];
        let now = cycles.now;
        assert_eq!((now, cycles.lens[now], cycles.before_share), (made_before ^ 1, level_len(0), 1.0));
        assert!((wave - 1.0).abs() < 1e-4, "{wave}");
        // Mid-crossfade, fewer harmonics: both cycles remade at once at that
        // level, and the crossfade goes on as it was.
        let heard = play(&mut cycles, &Recipe { level: 5, ..down }, 3);
        assert_eq!((cycles.now, cycles.lens), (now, [level_len(5); 2]));
        for (got, want) in heard.iter().zip([0.75, 0.5, 0.25]) {
            assert!((got - want).abs() < 1e-4, "{heard:?}");
        }

        // Forgotten, it makes its next cycle at once, with no crossfade.
        cycles.forget();
        let wave = play(&mut cycles, &down, 1)[0];
        assert_eq!(cycles.before_share, 0.0);
        assert!((wave + 1.0).abs() < 1e-4, "{wave}");
    }

    /// Making and reading cycles allocates nothing, at every level, through
    /// changes of every kind.
    #[test]
    fn making_and_reading_cycles_does_not_allocate() {
        let tables = factory_tables();
        let mut resynth = Resynth::new();
        let mut cycles = Cycles::new();
        let osc = Oscillator::new(0.01).at_phase(0.3);
        let (total, allocations) = count_allocations(|| {
            let mut total = 0.0;
            for i in 0..2_000 {
                let recipe = Recipe {
                    playing: i % tables.len(),
                    leaving: (i + 3) % tables.len(),
                    leaving_share: if i % 3 == 0 { 0.5 } else { 0.0 },
                    position: (i % 7) as f32 / 6.0,
                    exponent: 1.0 + (i % 5) as f32 / 4.0,
                    level: i / 7 % LEVELS,
                };
                cycles.follow(&recipe, &mut resynth, tables, 16);
                total += cycles.read(&osc).abs();
            }
            total
        });
        assert!(total > 0.0);
        assert_eq!(allocations, 0);
    }
}
