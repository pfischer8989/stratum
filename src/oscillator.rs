//! The wavetable oscillator: reads a [`Wavetable`] round and round at a note's
//! pitch, morphing between its frames, plain or warped (`crate::warp`).

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use crate::warp::{bend, blamp, blep, quantize, sync_ratio, Shape, Warp};
#[cfg(test)]
use crate::wavetable::Frames;
use crate::wavetable::{level_harmonics, level_of, Wavetable, FRAME_LEN, LEVELS};

/// A place in a table, as [`Oscillator::place_in`] finds it: the frame at or
/// before it and the next, each with all its levels, and how far the place
/// is from one to the other, from 0 up to 1. Every voice of a slot reads its
/// table at the same place, so it is found once a sample, not once a voice.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    from: &'a [f32],
    to: &'a [f32],
    morph: f32,
}

/// One note's place in a wave.
#[derive(Clone, Copy, Default)]
pub struct Oscillator {
    /// Position in the cycle, from 0 up to 1, and its advance per sample.
    phase: f32,
    step: f32,
    /// The tables' level for this pitch.
    level: usize,
    /// The level that would just fit this pitch's harmonics under the
    /// Nyquist frequency, were there levels between the whole ones: `level`
    /// is the whole one at or above it. A warp that reads the cycle faster
    /// reads further up.
    fit: f32,
}

impl Oscillator {
    /// A wave at the start of its cycle, `step` of which goes by each sample.
    #[must_use]
    pub fn new(step: f32) -> Self {
        // The Nyquist frequency is half a cycle per sample.
        let fits = |level: &usize| level_harmonics(*level) as f32 * step <= 0.5;
        let level = (0..LEVELS).find(fits).unwrap_or(LEVELS - 1);
        // Level `l` has `FRAME_LEN / 2` over 2 to the `l` harmonics.
        let fit = (FRAME_LEN as f32 * step).log2();
        Self { phase: 0.0, step, level, fit }
    }

    /// The same wave, `phase` of the way through its cycle: only the part
    /// after the point counts, and a phase that is not finite counts as 0.
    #[must_use]
    pub fn at_phase(mut self, phase: f32) -> Self {
        self.phase = if phase.is_finite() { phase - phase.floor() } else { 0.0 };
        self
    }

    /// The same wave, where it is in its cycle, now going by `step` of a
    /// cycle each sample, and reading the level that pitch fits: what
    /// [`Self::new`] gives for `step`, at this wave's phase.
    #[must_use]
    pub fn retuned(self, step: f32) -> Self {
        Self { phase: self.phase, ..Self::new(step) }
    }

    /// The tables' level for this pitch: the one with the most harmonics
    /// that all fit under the Nyquist frequency, or the last, a sine.
    #[inline]
    #[must_use]
    pub fn level(&self) -> usize {
        self.level
    }

    /// Where the wave is in its cycle, from 0 up to 1.
    #[inline]
    #[must_use]
    pub fn phase(&self) -> f32 {
        self.phase
    }

    /// How much of its cycle goes by each sample.
    #[inline]
    #[must_use]
    pub fn step(&self) -> f32 {
        self.step
    }

    /// The wave now in `cycle`, a power of two long, rather than in a table:
    /// the same cubic curve through the two samples on either side as
    /// grains read (`crate::granular`). For Spectral warp's cycles
    /// (`crate::spectral`), made for a level at least this pitch's.
    #[inline]
    #[must_use]
    pub fn read_cycle(&self, cycle: &[f32]) -> f32 {
        const THIRD: f32 = 1.0 / 3.0;
        const SIXTH: f32 = 1.0 / 6.0;
        let len = cycle.len();
        let x = self.phase * len as u32 as f32;
        // `as` turns anything below 0, and NaN, into 0.
        let i = x as u32;
        let t = x - i as f32;
        let i = i as usize;
        // Adding `wrap` steps back one sample.
        let wrap = len - 1;
        let sample = |offset| cycle[(i + offset) & wrap];
        let (a, b, c, d) = (sample(wrap), sample(0), sample(1), sample(2));
        let c1 = c - a * THIRD - b * 0.5 - d * SIXTH;
        let c2 = (a + c) * 0.5 - b;
        let c3 = (d - a) * SIXTH + (b - c) * 0.5;
        ((c3 * t + c2) * t + c1) * t + b
    }

    /// The wave's value now, at a `position` in the table from 0, its first
    /// frame, to 1, its last.
    #[must_use]
    pub fn read(&self, table: &Wavetable, position: f32) -> f32 {
        self.read_placed(&Self::place_in(table, position))
    }

    /// What [`Self::read`] gives at the place [`Self::place_in`] found.
    #[inline]
    #[must_use]
    pub fn read_placed(&self, place: &Place<'_>) -> f32 {
        Self::read_level(place, self.phase, self.level)
    }

    /// What [`Self::read_placed`] gives for each of the first `reading` of
    /// `oscs`, to within float rounding, and 0 for the rest: for a slot's
    /// unison copies, which all read the same place every sample. It works
    /// out less: a level's samples are found once for the copies that share
    /// it, it converts in 32-bit whole numbers and multiplies by a third and
    /// a sixth rather than dividing by 3 and 6, as grains do
    /// (`crate::granular`), and it does the arithmetic for all the copies
    /// side by side, after gathering their samples, so the compiler can do
    /// several at once.
    #[inline]
    #[must_use]
    pub fn read_copies<const N: usize>(place: &Place<'_>, oscs: &[Self; N], reading: usize) -> [f32; N] {
        const THIRD: f32 = 1.0 / 3.0;
        const SIXTH: f32 = 1.0 / 6.0;
        // Each copy's four samples around where it is in the cycle, the one
        // before to the second after, in each frame, and how far it is from
        // the first of them to the next.
        let mut froms = [[0.0_f32; N]; 4];
        let mut tos = [[0.0_f32; N]; 4];
        let mut ts = [0.0_f32; N];
        let mut level = usize::MAX;
        let (mut from, mut to): (&[f32], &[f32]) = (&[], &[]);
        for (k, osc) in oscs[..reading.min(N)].iter().enumerate() {
            if osc.level != level {
                level = osc.level;
                from = level_of(place.from, level);
                // The same length as `from`, as in `read_level`.
                to = &level_of(place.to, level)[..from.len()];
            }
            let len = from.len();
            let x = osc.phase * len as u32 as f32;
            // `as` turns anything below 0, and NaN, into 0.
            let i = x as u32;
            ts[k] = x - i as f32;
            let i = i as usize;
            // Adding `wrap` steps back one sample.
            let wrap = len - 1;
            for (row, offset) in [wrap, 0, 1, 2].into_iter().enumerate() {
                let at = (i + offset) & wrap;
                froms[row][k] = from[at];
                tos[row][k] = to[at];
            }
        }
        let morph = place.morph;
        let mut out = [0.0_f32; N];
        for (k, wave) in out.iter_mut().enumerate() {
            let sample = |row: usize| froms[row][k] + (tos[row][k] - froms[row][k]) * morph;
            // The cubic curve through the two samples on either side, as in
            // `read_level`; halving by multiplying is exact.
            let (a, b, c, d, t) = (sample(0), sample(1), sample(2), sample(3), ts[k]);
            let c1 = c - a * THIRD - b * 0.5 - d * SIXTH;
            let c2 = (a + c) * 0.5 - b;
            let c3 = (d - a) * SIXTH + (b - c) * 0.5;
            *wave = ((c3 * t + c2) * t + c1) * t + b;
        }
        out
    }

    /// Where a `position` from 0 to 1 is in `table`, as [`Self::read`] reads
    /// it there.
    #[inline]
    #[must_use]
    pub fn place_in(table: &Wavetable, position: f32) -> Place<'_> {
        let (frame, morph) = Self::place(table, position);
        Self::place_at(table, frame, morph)
    }

    /// `morph` of the way from `frame` to the next, as [`Self::place`] gives
    /// them, as [`Self::read_at`] reads it there. A frame past the table's
    /// last is its last.
    #[inline]
    fn place_at(table: &Wavetable, frame: usize, morph: f32) -> Place<'_> {
        let last = table.frames() - 1;
        let frame = frame.min(last);
        Place { from: table.frame_levels(frame), to: table.frame_levels((frame + 1).min(last)), morph }
    }

    /// Where a `position` from 0 to 1 is in `table`: the frame at or before
    /// it, and how far it is from there to the next, from 0 up to 1.
    #[must_use]
    pub fn place(table: &Wavetable, position: f32) -> (usize, f32) {
        let last = table.frames() - 1;
        let x = position * last as f32;
        let frame = (x as usize).min(last);
        (frame, x - frame as f32)
    }

    /// The wave's value now, `morph` of the way from `frame` to the next, as
    /// [`Self::place`] gives them: what [`Self::read`] gives at that position,
    /// for one who keeps the place rather than working it out each sample. A
    /// frame past the table's last is read as its last.
    #[inline]
    #[must_use]
    pub fn read_at(&self, table: &Wavetable, frame: usize, morph: f32) -> f32 {
        Self::read_level(&Self::place_at(table, frame, morph), self.phase, self.level)
    }

    /// What [`Self::read_placed`] gives, at `phase` rather than the wave's
    /// own, from `level` rather than the pitch's.
    #[inline]
    #[must_use]
    fn read_level(place: &Place<'_>, phase: f32, level: usize) -> f32 {
        Self::read_level_sloped(place, phase, level).0
    }

    /// The wave now as `warp` reads it, at a `position` in the table from 0
    /// to 1, as for [`Self::read`]. `modulator` is the wave FM moves the
    /// phase by, at most 1 either way at full scale; no other mode reads it.
    /// Off is [`Self::read`], to the bit.
    ///
    /// Spectral moves the wave's harmonics, which no way of reading the
    /// table's cycle does: a voice reads its own stretched cycle instead
    /// (`crate::spectral`, with [`Self::read_cycle`]). Here it reads the
    /// plain wave.
    ///
    /// A warp that reads the cycle up to `2^octaves` times as fast as the
    /// note reads from a level with fewer harmonics: see [`Self::levels`].
    #[must_use]
    pub fn read_warped(&self, table: &Wavetable, position: f32, warp: &Warp, modulator: f32) -> f32 {
        self.read_warped_placed(&Self::place_in(table, position), warp, modulator)
    }

    /// What [`Self::read_warped`] gives at the place [`Self::place_in`]
    /// found.
    #[inline]
    #[must_use]
    pub fn read_warped_placed(&self, place: &Place<'_>, warp: &Warp, modulator: f32) -> f32 {
        if matches!(warp.shape, Shape::Off) {
            return self.read_placed(place);
        }
        let levels = self.levels(warp.octaves);
        let read = |phase| levels.read(place, phase);
        let phase = self.phase;
        match warp.shape {
            Shape::Off | Shape::Spectral(_) => self.read_placed(place),
            Shape::Bend(c) => read(bend(phase, c)),
            Shape::Sync(ratio) => {
                // Slowed smoothly short of the Nyquist frequency on high
                // notes, where the harmonics each jump spreads around the
                // read would fold back: see `sync_ratio`.
                let step = self.step;
                let ratio = sync_ratio(ratio, step);
                let mut wave = read(wrap_phase(phase * ratio));
                // Within two samples after the jump where the cycle starts
                // again with the note's, or before the next one: on the
                // highest notes, both.
                let (after, before) = (phase < 2.0 * step, phase > 1.0 - 2.0 * step);
                if after || before {
                    // From where the sped-up read ends to its start: the jump,
                    // and the bend in its slope, which goes by `ratio * step`
                    // of the cycle a sample.
                    let (start, start_slope) = levels.read_sloped(place, 0.0);
                    let (end, end_slope) = levels.read_sloped(place, wrap_phase(ratio));
                    let (jump, kink) = (start - end, (start_slope - end_slope) * ratio * step);
                    let smoothing = |t: f32| jump * blep(t) + kink * blamp(t);
                    if after {
                        wave += smoothing(phase / step);
                    }
                    if before {
                        wave += smoothing((phase - 1.0) / step);
                    }
                }
                wave
            }
            Shape::Formant(ratio, inverse) => {
                let first = read(0.0);
                let squeezed = phase * ratio;
                let wave = if squeezed < 1.0 { read(squeezed) } else { first };
                // The cycle's own DC offset is 0, so the wave's is the held
                // first value's share of the cycle.
                wave - (1.0 - inverse) * first
            }
            Shape::Fm(depth) => read(wrap_phase(phase + depth * modulator)),
            Shape::Quantize(steps) => read(wrap_phase(quantize(phase, steps))),
        }
    }

    /// What [`Self::read_level`] gives, and the wave's slope there, in full
    /// scale a cycle: the slope of the same cubic curve.
    #[inline]
    fn read_level_sloped(place: &Place<'_>, phase: f32, level: usize) -> (f32, f32) {
        let (from, to, morph) = (level_of(place.from, level), level_of(place.to, level), place.morph);
        // The same length as `from`, every level's is the same in each
        // frame: one check here lets the compiler drop the one per sample.
        let to = &to[..from.len()];

        let len = from.len() as f32;
        let x = phase * len;
        let i = x as usize;
        let t = x - i as f32;
        // Adding `wrap` steps back one sample.
        let wrap = from.len() - 1;
        let sample = |offset| {
            let i = (i + offset) & wrap;
            from[i] + (to[i] - from[i]) * morph
        };
        // The cubic curve through the two samples on either side.
        let (a, b, c, d) = (sample(wrap), sample(0), sample(1), sample(2));
        let c1 = c - a / 3.0 - b / 2.0 - d / 6.0;
        let c2 = (a + c) / 2.0 - b;
        let c3 = (d - a) / 6.0 + (b - c) / 2.0;
        let wave = ((c3 * t + c2) * t + c1) * t + b;
        // A sample is `1 / len` of a cycle.
        let slope = ((3.0 * c3 * t + 2.0 * c2) * t + c1) * len;
        (wave, slope)
    }

    /// The levels a warp that reads up to `2^octaves` times as fast as the
    /// note reads from, never one with more harmonics than the note's own:
    /// the level that just fits the sped-up read, blended towards the one
    /// below it, with twice the harmonics, as the read slows, so the level
    /// moves smoothly with the amount.
    ///
    /// Just past a whole level, that blend reads mostly the level below,
    /// whose top harmonics pass the Nyquist frequency by up to an octave. An
    /// octave's margin, eased in over the first octave a warp speeds the read
    /// up by, keeps the blend under it. In a model of a saw at 2 kHz at
    /// 48 kHz, the margin took Sync's and FM's aliasing from -14 to -25 dB
    /// down to -25 to -64 dB.
    fn levels(&self, octaves: f32) -> Levels {
        if octaves <= 0.0 {
            return Levels { level: self.level, finer: 0.0 };
        }
        let top = (LEVELS - 1) as f32;
        let fit = (self.fit + octaves + octaves.min(1.0)).max(self.level as f32).min(top);
        // `ceil`, to the bit, as -floor(-x): see [`floor`].
        let level = -floor(-fit);
        Levels { level: level as usize, finer: level - fit }
    }

    /// What [`Self::read_at`] gives, to within float rounding, as grains read
    /// it before their pools were laid out field by field
    /// (`crate::granular`), which now read it that way several grains at a
    /// time: kept for the tests that hold them to it. It works out less than
    /// `read_at`: the table's last frame comes worked out in `table`, it
    /// converts between whole numbers and floats in 32 bits (the cycle is at
    /// most 8192 samples long, so the numbers are the same), and it
    /// multiplies by a third and a sixth rather than dividing by 3 and 6,
    /// which can round the last bit the other way.
    #[cfg(test)]
    #[inline]
    #[must_use]
    pub fn read_cycles(&self, table: &Frames<'_>, frame: usize, morph: f32) -> f32 {
        const THIRD: f32 = 1.0 / 3.0;
        const SIXTH: f32 = 1.0 / 6.0;
        let (from, to) = table.cycles(frame, self.level);
        let len = from.len();
        let x = self.phase * len as u32 as f32;
        // `as` turns anything below 0, and NaN, into 0.
        let i = x as u32;
        let t = x - i as f32;
        let i = i as usize;
        // Adding `wrap` steps back one sample.
        let wrap = len - 1;
        let sample = |offset| {
            let i = (i + offset) & wrap;
            from[i] + (to[i] - from[i]) * morph
        };
        // The cubic curve through the two samples on either side, as in
        // `read_at`; halving by multiplying is exact.
        let (a, b, c, d) = (sample(wrap), sample(0), sample(1), sample(2));
        let c1 = c - a * THIRD - b * 0.5 - d * SIXTH;
        let c2 = (a + c) * 0.5 - b;
        let c3 = (d - a) * SIXTH + (b - c) * 0.5;
        ((c3 * t + c2) * t + c1) * t + b
    }

    /// Moves on to the next sample.
    #[inline]
    pub fn advance(&mut self) {
        self.phase = wrap_phase(self.phase + self.step);
    }
}

/// Where a warped read reads from: `level`, blended `finer` of the way, from
/// 0 up to 1, towards the level below it, which has twice the harmonics.
#[derive(Clone, Copy)]
struct Levels {
    level: usize,
    finer: f32,
}

impl Levels {
    /// The wave at `phase`, at `place`.
    #[inline]
    fn read(&self, place: &Place<'_>, phase: f32) -> f32 {
        let wave = Oscillator::read_level(place, phase, self.level);
        if self.finer > 0.0 {
            wave + (Oscillator::read_level(place, phase, self.level - 1) - wave) * self.finer
        } else {
            wave
        }
    }

    /// [`Self::read`], and the wave's slope there, in full scale a cycle.
    #[inline]
    fn read_sloped(&self, place: &Place<'_>, phase: f32) -> (f32, f32) {
        let (wave, slope) = Oscillator::read_level_sloped(place, phase, self.level);
        if self.finer > 0.0 {
            let (finer, finer_slope) = Oscillator::read_level_sloped(place, phase, self.level - 1);
            (wave + (finer - wave) * self.finer, slope + (finer_slope - slope) * self.finer)
        } else {
            (wave, slope)
        }
    }
}

/// `phase` less its whole part, from 0 up to 1: what `phase - phase.floor()`
/// gives, to the bit, but working out the whole part only when `phase` is
/// outside that range, and then with [`floor`].
#[inline]
#[must_use]
pub fn wrap_phase(phase: f32) -> f32 {
    if (0.0..1.0).contains(&phase) {
        phase
    } else {
        phase - floor(phase)
    }
}

/// What `x.floor()` gives, to the bit, for every `x`: NaN, the infinities and
/// the sign of 0 too. On x86-64 without SSE4.1, the baseline Linux builds
/// for, `floor` is a library call, not one instruction, and a warped voice
/// needs a whole part or two every sample. Any float under 2^23 in size
/// turns into a whole number, cut towards 0, and back exactly, so this does
/// that, and steps down one for a negative number with a fraction. Bigger
/// floats are all whole already, and go to `floor` as they are.
#[inline]
#[must_use]
pub fn floor(x: f32) -> f32 {
    if x.abs() < 8_388_608.0 {
        let whole = x as i32 as f32;
        if whole == x {
            // Whole already: `x` itself, so -0 stays -0.
            x
        } else if whole > x {
            whole - 1.0
        } else {
            whole
        }
    } else {
        x.floor()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use aura::midi::midi_note_to_freq;
    use aura::prelude::ParamEnum;

    use super::*;
    use crate::factory_tables::{factory_tables, TableChoice};
    use crate::test_support::harmonic_levels;
    use crate::warp::{WarpMode, WARP_MODES};

    /// The next `len` samples at `position`.
    fn play(osc: &mut Oscillator, table: &Wavetable, position: f32, len: usize) -> Vec<f32> {
        let next = |_| {
            let sample = osc.read(table, position);
            osc.advance();
            sample
        };
        (0..len).map(next).collect()
    }

    /// Three frames that are nothing alike.
    fn three_frames() -> Wavetable {

        let phase = |i: usize| std::f32::consts::TAU * i as f32 / FRAME_LEN as f32;
        let frames: Vec<f32> = (0..3 * FRAME_LEN)
            .map(|i| match i / FRAME_LEN {
                0 => phase(i).sin(),
                1 => (2.0 * phase(i)).cos(),
                _ => 0.5 * (3.0 * phase(i)).sin(),
            })
            .collect();
        Wavetable::new(&frames).expect("a valid table")
    }

    /// Reading for grains gives what reading at a place does, to within
    /// float rounding: at every level, at frames between, on and past the
    /// table's last, all through the cycle.
    #[test]
    fn reading_for_grains_matches_reading_at_a_place() {
        let table = three_frames();
        let frames = table.frames_view();
        // Notes from below the lowest MIDI note to the highest: every level.
        let mut levels = std::collections::BTreeSet::new();
        for octave in -1..12 {
            let mut osc = Oscillator::new(8.0 * 2f32.powi(octave) / 48_000.0).at_phase(0.123);
            levels.insert(osc.level);
            for frame in [0, 1, 2, 3, 7] {
                for morph in [0.0, 0.25, 0.999] {
                    for _ in 0..3_000 {
                        let want = osc.read_at(&table, frame, morph);
                        let got = osc.read_cycles(&frames, frame, morph);
                        assert!(
                            (got - want).abs() <= 1e-6,
                            "level {}, frame {frame}, morph {morph}, phase {}: {got}, not {want}",
                            osc.level,
                            osc.phase
                        );
                        osc.advance();
                    }
                }
            }
        }
        assert_eq!(levels.len(), LEVELS, "not every level was read");
    }

    /// The cheaper read for unison copies gives each copy read what the plain
    /// read does, to within float rounding, and exactly 0 for the copies not
    /// read: at every level, with copies on the same level and on others in
    /// any order, between frames, and all through the cycle.
    #[test]
    fn the_cheaper_read_matches_the_plain_read() {
        let table = three_frames();
        let mut levels = std::collections::BTreeSet::new();
        for octave in -1..12 {
            // Copies near the note, an octave up, near it again and an
            // octave down: some on the same level, some not, in no order.
            let hz = 8.0 * 2f32.powi(octave);
            let ratios = [1.0, 1.01, 0.99, 2.0, 1.0, 1.02, 0.5, 1.003];
            let mut oscs: [Oscillator; 8] =
                std::array::from_fn(|k| Oscillator::new(hz * ratios[k] / 48_000.0).at_phase(0.371 + 0.1 * k as f32));
            levels.extend(oscs.iter().map(|osc| osc.level));
            for position in [0.0, 0.3, 0.75, 1.0] {
                let place = Oscillator::place_in(&table, position);
                for n in 0..3_000 {
                    let reading = [8, 5, 1, 0][n % 4];
                    let got = Oscillator::read_copies(&place, &oscs, reading);
                    for (k, osc) in oscs.iter().enumerate() {
                        let (want, within) = if k < reading { (osc.read_placed(&place), 1e-6) } else { (0.0, 0.0) };
                        assert!(
                            (got[k] - want).abs() <= within,
                            "copy {k} of {reading}, level {}, position {position}, phase {}: {}, not {want}",
                            osc.level,
                            osc.phase,
                            got[k]
                        );
                    }
                    for osc in &mut oscs {
                        osc.advance();
                    }
                }
            }
        }
        assert_eq!(levels.len(), LEVELS, "not every level was read");
    }

    /// The same as taking off the whole part with `floor`, to the bit, from
    /// well below 0 to well above 1, at the edges of the range too.
    #[test]
    fn wrapping_a_phase_takes_off_its_whole_part() {
        let edges = [0.0, -0.0, 1.0, -1.0, 0.999_999_94, 1.000_000_1, 2.5, -0.25, f32::NAN];
        let sweep = (-3_000..3_000).map(|i| i as f32 * 0.001_37);
        for phase in edges.into_iter().chain(sweep) {
            let want = phase - phase.floor();
            let got = wrap_phase(phase);
            assert!(got == want || (got.is_nan() && want.is_nan()), "{phase}: {got}, not {want}");
            assert!(got.is_nan() || (0.0..1.0).contains(&got), "{phase}: {got}");
        }
    }

    /// [`floor`] gives what the standard library's `floor` gives, to the
    /// bit, at the edges of where it converts (2^23 and 2^31), at 0 of both
    /// signs, the infinities and NaN, and at floats of every size, taken
    /// every 65,537th bit pattern; and -floor(-x) is `ceil`, as `levels`
    /// uses it.
    #[test]
    fn floor_is_the_standard_floor_to_the_bit() {
        let big = 8_388_608.0_f32;
        let edges = [
            0.0, -0.0, 0.5, -0.5, 1.0, -1.0, 0.999_999_94, -0.999_999_94, 1.000_000_1, -1.000_000_1,
            big - 0.5, -(big - 0.5), big, -big, big + 1.0, -(big + 1.0), 2_147_483_648.0, -2_147_483_648.0,
            4_294_967_296.0, -4_294_967_296.0, 1e30, -1e30, f32::MIN_POSITIVE, -f32::MIN_POSITIVE, f32::MAX,
            f32::MIN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN,
        ];
        let patterns = (0..=u32::MAX).step_by(65_537).map(f32::from_bits);
        for x in edges.into_iter().chain(patterns) {
            for (got, want, what) in [(floor(x), x.floor(), "floor"), (-floor(-x), x.ceil(), "ceil")] {
                if want.is_nan() {
                    assert!(got.is_nan(), "{what} {x:e}: {got}, not NaN");
                } else {
                    assert_eq!(got.to_bits(), want.to_bits(), "{what} {x:e}: {got:e}, not {want:e}");
                }
            }
        }
    }

    #[test]
    fn it_plays_the_cycle_round_and_round() {
        let table = three_frames();
        let cycle = table.cycle(0, 0);
        // One sample of the cycle at a time, so nothing is read in between.
        let mut osc = Oscillator::new(1.0 / cycle.len() as f32);
        for _ in 0..2 {
            assert!(play(&mut osc, &table, 0.0, cycle.len()) == cycle);
        }
    }

    #[test]
    fn a_position_between_two_frames_mixes_them() {
        let table = three_frames();
        // How much of each frame a position has.
        for (position, mix) in [
            (0.0, [1.0, 0.0, 0.0]),
            (0.125, [0.75, 0.25, 0.0]),
            (0.5, [0.0, 1.0, 0.0]),
            (0.75, [0.0, 0.5, 0.5]),
            (1.0, [0.0, 0.0, 1.0]),
        ] {
            let step = 1.0 / table.cycle(0, 0).len() as f32;
            let played = play(&mut Oscillator::new(step), &table, position, 1_000);
            for (i, got) in played.into_iter().enumerate() {
                let want: f32 = (0..3).map(|frame| mix[frame] * table.cycle(frame, 0)[i]).sum();
                assert!((got - want).abs() < 1e-5, "position {position}, sample {i}: {got}, not {want}");
            }
        }
    }

    /// At 48 kHz, as many harmonics as fit under 24 kHz, give or take an
    /// octave.
    #[test]
    fn higher_notes_play_fewer_harmonics() {
        for (hz, harmonics) in
            [(8.0, 1023), (23.0, 1023), (24.0, 512), (440.0, 32), (2_900.0, 8), (3_100.0, 4), (12_544.0, 1)]
        {
            assert_eq!(level_harmonics(Oscillator::new(hz / 48_000.0).level), harmonics, "{hz} Hz");
        }
    }

    /// How loud a saw's aliases are, all together, against the saw itself, in
    /// dB, when it goes through `cycles` cycles in [`SWEEP_LEN`] samples.
    fn saw_aliases(cycles: usize) -> f32 {
        // The last frame of this table is a saw.
        let table = &factory_tables()[TableChoice::RisingHarmonics.to_index()];
        let mut osc = Oscillator::new(cycles as f32 / SWEEP_LEN as f32);
        aliases(&play(&mut osc, table, 1.0, SWEEP_LEN), cycles)
    }

    /// How loud the aliases in `played`, [`SWEEP_LEN`] samples of a wave
    /// that goes through `cycles` cycles, are, all together, against its
    /// harmonics, in dB.
    ///
    /// The transform of that many samples puts harmonic `n` in exactly bin
    /// `n * cycles`. With `cycles` odd, harmonics that fold back at the Nyquist
    /// frequency land in between, as do the errors of reading between samples.
    fn aliases(played: &[f32], cycles: usize) -> f32 {
        let (mut harmonics, mut aliases) = (0.0f32, 0.0f32);
        for (bin, level) in harmonic_levels(played).into_iter().enumerate() {
            if bin % cycles == 0 {
                harmonics += level * level;
            } else {
                aliases += level * level;
            }
        }
        10.0 * (aliases / harmonics).log10()
    }

    const SWEEP_LEN: usize = 16_384;
    /// The most aliasing proposed to Paul, in dB.
    const PROPOSED_LIMIT: f32 = -60.0;
    /// The most this test lets by: near what it measured at first, -86 dB, so
    /// that it notices long before the proposed limit is reached.
    const LIMIT: f32 = -80.0;

    /// A saw at every MIDI note's pitch, or as near as [`saw_aliases`] goes.
    #[test]
    fn a_sweeping_saw_stays_clear_of_aliasing() {
        for sample_rate in [44_100.0, 48_000.0, 96_000.0] {
            let (mut worst, mut worst_hz) = (f32::NEG_INFINITY, 0.0);
            for key in 0..=127 {
                let cycles = midi_note_to_freq(key) / sample_rate * SWEEP_LEN as f32;
                // The nearest odd number that leaves bins in between.
                let cycles = (cycles as usize | 1).max(3);
                let aliases = saw_aliases(cycles);
                if aliases > worst {
                    (worst, worst_hz) = (aliases, cycles as f32 / SWEEP_LEN as f32 * sample_rate);
                }
            }
            // Straight to stderr, past the test harness, so the CI log has it.
            let _ = writeln!(
                std::io::stderr(),
                "a saw swept over every note at {sample_rate} Hz: worst aliasing {worst:.1} dB, at {worst_hz:.0} Hz \
                 (proposed limit {PROPOSED_LIMIT} dB, test fails above {LIMIT} dB)"
            );
            assert!(worst < LIMIT, "{worst} dB at {worst_hz} Hz, sample rate {sample_rate}");
        }
    }

    // ── Warps ──────────────────────────────────────────────────────

    /// Reading a cycle by itself gives what reading the same cycle in a
    /// table does, to within float rounding, at every level's length and all
    /// through the cycle.
    #[test]
    fn reading_a_cycle_matches_reading_it_in_a_table() {
        let table = three_frames();
        let mut levels = std::collections::BTreeSet::new();
        for octave in -1..12 {
            let mut osc = Oscillator::new(8.0 * 2f32.powi(octave) / 48_000.0).at_phase(0.77);
            levels.insert(osc.level());
            let cycle = table.cycle(1, osc.level());
            for _ in 0..3_000 {
                let (got, want) = (osc.read_cycle(cycle), osc.read_at(&table, 1, 0.0));
                assert!((got - want).abs() <= 1e-6, "level {}, phase {}: {got}, not {want}", osc.level, osc.phase);
                osc.advance();
            }
        }
        assert_eq!(levels.len(), LEVELS, "not every level was read");
    }

    /// Off reads exactly what the plain oscillator does, whatever its amount
    /// and whatever the modulator.
    #[test]
    fn off_reads_as_the_plain_oscillator_to_the_bit() {
        let tables = factory_tables();
        for (choice, position) in [(TableChoice::VowelWalk, 0.37), (TableChoice::HardReset, 1.0)] {
            let table = &tables[choice.to_index()];
            for amount in [0.0, 0.6, 1.0] {
                let warp = Warp::new(WarpMode::Off.to_index(), amount);
                for hz in [55.0, 1_760.0] {
                    let mut osc = Oscillator::new(hz / 48_000.0).at_phase(0.3);
                    for i in 0..5_000 {
                        let plain = osc.read(table, position);
                        let warped = osc.read_warped(table, position, &warp, (i as f32 * 0.01).sin());
                        assert_eq!(plain.to_bits(), warped.to_bits(), "{}, amount {amount}, {hz} Hz", choice.name());
                        osc.advance();
                    }
                }
            }
        }
    }

    /// At an amount of 0, Sync, Formant and FM read the cycle as it is;
    /// Bend does to within float rounding, and Quantize to within its finest
    /// step, 1/2048 of a cycle.
    #[test]
    fn at_an_amount_of_0_each_warp_reads_the_plain_wave() {
        let table = &factory_tables()[TableChoice::RisingHarmonics.to_index()];
        for mode in 1..WARP_MODES {
            let warp = Warp::new(mode, 0.0);
            let tolerance = match WarpMode::from_index(mode) {
                WarpMode::Bend => 1e-4,
                WarpMode::Quantize => 0.1,
                _ => 0.0,
            };
            let mut osc = Oscillator::new(220.0 / 48_000.0);
            for _ in 0..2_000 {
                let plain = osc.read(table, 0.6);
                let warped = osc.read_warped(table, 0.6, &warp, 0.9);
                let mode = WarpMode::from_index(mode).name();
                assert!((warped - plain).abs() <= tolerance, "{mode}: {warped}, not {plain}");
                osc.advance();
            }
        }
    }

    /// What every mode but Sync read before Sync was smoothed: its phase
    /// map, read from the levels its speed-up picks, and Formant less its DC
    /// offset. Off is the plain read.
    fn read_as_before(osc: &Oscillator, place: &Place<'_>, warp: &Warp, modulator: f32) -> f32 {
        let levels = osc.levels(warp.octaves);
        let read = |phase| levels.read(place, phase);
        match warp.shape {
            Shape::Off => osc.read_placed(place),
            Shape::Bend(c) => read(bend(osc.phase, c)),
            Shape::Formant(ratio, inverse) => {
                let first = read(0.0);
                let squeezed = osc.phase * ratio;
                let wave = if squeezed < 1.0 { read(squeezed) } else { first };
                wave - (1.0 - inverse) * first
            }
            Shape::Fm(depth) => read(wrap_phase(osc.phase + depth * modulator)),
            Shape::Quantize(steps) => read(wrap_phase(quantize(osc.phase, steps))),
            Shape::Sync(_) => unreachable!("Sync reads differently now"),
            Shape::Spectral(_) => unreachable!("Spectral came after Sync's smoothing"),
        }
    }

    /// Smoothing Sync changed nothing else: Sync at an amount of 0 reads the
    /// plain wave, and every other mode that was there then, Off too, reads
    /// what it did before, to the bit, on low, high and the highest notes,
    /// at amounts across the range. Adding Spectral changed none of them
    /// either: this is what they read before it too.
    #[test]
    fn only_sync_reads_differently() {
        let tables = factory_tables();
        for (choice, position) in [(TableChoice::VowelWalk, 0.37), (TableChoice::HardReset, 1.0)] {
            let table = &tables[choice.to_index()];
            let place = Oscillator::place_in(table, position);
            for hz in [55.0, 1_760.0, 4_186.0, 12_000.0] {
                let mut osc = Oscillator::new(hz / 48_000.0).at_phase(0.3);
                for i in 0..3_000 {
                    let modulator = (i as f32 * 0.01).sin();
                    let plain = osc.read_placed(&place);
                    let sync = osc.read_warped_placed(&place, &Warp::new(WarpMode::Sync.to_index(), 0.0), modulator);
                    assert_eq!(sync.to_bits(), plain.to_bits(), "{}, Sync at 0, {hz} Hz", choice.name());
                    let before = |&mode: &usize| mode != WarpMode::Sync.to_index() && mode != WarpMode::Spectral.to_index();
                    for mode in (0..WARP_MODES).filter(before) {
                        for amount in [0.0, 0.1, 0.45, 0.8, 1.0] {
                            let warp = Warp::new(mode, amount);
                            let now = osc.read_warped_placed(&place, &warp, modulator);
                            let before = read_as_before(&osc, &place, &warp, modulator);
                            assert_eq!(
                                now.to_bits(),
                                before.to_bits(),
                                "{}, {} at {amount}, {hz} Hz",
                                choice.name(),
                                WarpMode::from_index(mode).name()
                            );
                        }
                    }
                    osc.advance();
                }
            }
        }
    }

    /// Every warp at the middle and the top of its amount, on every factory
    /// table at its first and last frames, on the lowest and highest notes,
    /// with a modulator swinging past full scale: finite, and within twice
    /// full scale. Formant's DC correction and Sync's smoothing of its jump
    /// can each add up to a full scale more to a frame that does not start at
    /// 0.
    #[test]
    fn every_warp_stays_finite_and_bounded() {
        for (t, table) in factory_tables().iter().enumerate() {
            for position in [0.0, 1.0] {
                for mode in 1..WARP_MODES {
                    for amount in [0.5, 1.0] {
                        let warp = Warp::new(mode, amount);
                        for hz in [27.5, 4_186.0] {
                            let mut osc = Oscillator::new(hz / 44_100.0);
                            for i in 0..1_700 {
                                let modulator = 1.01 * (i as f32 * 0.37).sin();
                                let wave = osc.read_warped(table, position, &warp, modulator);
                                assert!(
                                    wave.is_finite() && wave.abs() <= 2.05,
                                    "table {t} at {position}, mode {mode} at {amount}, {hz} Hz: {wave}"
                                );
                                osc.advance();
                            }
                        }
                    }
                }
            }
        }
    }

    /// A warp that reads the cycle faster reads a level with fewer
    /// harmonics: never one with more than the note's own, and with an
    /// octave to spare once it reads an octave or more faster.
    #[test]
    fn a_faster_read_reads_fewer_harmonics() {
        // A4 at 48 kHz just fits level 5's 32 harmonics: 4.23 levels.
        let osc = Oscillator::new(440.0 / 48_000.0);
        assert_eq!(osc.level, 5);
        let levels = |octaves| {
            let levels = osc.levels(octaves);
            (levels.level, levels.finer)
        };
        assert_eq!(levels(0.0), (5, 0.0));
        // A quarter octave faster, and a quarter octave to spare: 4.73.
        assert_eq!(levels(0.25), (5, 0.0));
        // An octave faster and an octave to spare: 6.23, level 7 blended
        // 0.77 of the way to level 6.
        let (level, finer) = levels(1.0);
        assert_eq!(level, 7);
        assert!((finer - 0.77).abs() < 0.01, "{finer}");
        // No further than a sine.
        assert_eq!(levels(20.0), (LEVELS - 1, 0.0));
    }

    /// The most Sync's and FM's aliasing on a saw at C7 is let by, in dB, up
    /// to Sync's amount of 0.75: about 8 and 10 dB above what a model of this
    /// code measured, -33.5 and -39.3 dB. Before Sync's jump was smoothed over
    /// four samples, its model measured -25.6 dB up to an amount of 0.75. The
    /// proposed limit for the plain oscillator is -60 dB, which hard sync
    /// does not reach on a note this high.
    const SYNC_LIMIT: f32 = -25.0;
    const FM_LIMIT: f32 = -30.0;
    /// The most Sync's aliasing on the same note is let by, in dB, at amounts
    /// above 0.75, where its read is slowed short of the Nyquist frequency:
    /// about 7 dB above what a model of this code measured, -22.3 dB at an
    /// amount of 1. Before Sync's read was slowed smoothly rather than capped
    /// at the Nyquist frequency, it measured -2.0 dB there and was not held
    /// to a limit.
    const SYNC_TOP_LIMIT: f32 = -15.0;

    /// Sync and FM on a saw at C7 (2093 Hz) at 48 kHz, FM's modulator a
    /// sine at the same pitch, as Osc B on the first frame of the first
    /// table would be: how loud the aliases are against the harmonics, at
    /// amounts from 0.1 to 1, printed to CI's log. Sync's ratio is a whole
    /// number at amounts of 0.25, 0.5 and 0.75 (2, 4 and 8 times as fast),
    /// where it has no jump and barely aliases; between them, its smoothed
    /// jump aliases a little. From an amount of about 0.8 its read is slowed
    /// on this note (see `sync_ratio`): at an amount of 1, from 16 times as
    /// fast to about 10.2, where the old cap at the Nyquist frequency left it
    /// at about 11.5, so its smoothed jump aliases more there.
    #[test]
    fn sync_and_fm_aliasing_on_a_high_note_is_measured() {
        let tables = factory_tables();
        let saw = &tables[TableChoice::RisingHarmonics.to_index()];
        let sine = &tables[TableChoice::SineToSquare.to_index()];
        let sample_rate = 48_000.0;
        let cycles = (midi_note_to_freq(96) / sample_rate * SWEEP_LEN as f32) as usize | 1;
        let hz = cycles as f32 / SWEEP_LEN as f32 * sample_rate;
        let warped = |mode: WarpMode, amount: f32| {
            let warp = Warp::new(mode.to_index(), amount);
            let step = cycles as f32 / SWEEP_LEN as f32;
            let (mut osc, mut modulator) = (Oscillator::new(step), Oscillator::new(step));
            let next = |_| {
                let wave = osc.read_warped(saw, 1.0, &warp, modulator.read(sine, 0.0));
                osc.advance();
                modulator.advance();
                wave
            };
            let played: Vec<f32> = (0..SWEEP_LEN).map(next).collect();
            assert!(played.iter().all(|wave| wave.is_finite()), "{} at {amount}", mode.name());
            aliases(&played, cycles)
        };
        let plain = saw_aliases(cycles);
        for amount in [0.1, 0.25, 0.4, 0.5, 0.6, 0.75, 0.9, 1.0] {
            let (sync, fm) = (warped(WarpMode::Sync, amount), warped(WarpMode::Fm, amount));
            // Straight to stderr, past the test harness, so the CI log has it.
            let _ = writeln!(
                std::io::stderr(),
                "a saw at {hz:.0} Hz at {sample_rate} Hz, warp amount {amount}: aliasing with Sync {sync:.1} dB, \
                 with FM {fm:.1} dB (unwarped {plain:.1} dB; test fails above {SYNC_LIMIT} dB for Sync up to an \
                 amount of 0.75, above {SYNC_TOP_LIMIT} dB for Sync above it, above {FM_LIMIT} dB for FM)"
            );
            let sync_limit = if amount <= 0.75 { SYNC_LIMIT } else { SYNC_TOP_LIMIT };
            assert!(sync < sync_limit, "Sync at {amount}: {sync} dB");
            assert!(fm < FM_LIMIT, "FM at {amount}: {fm} dB");
        }
    }
}
