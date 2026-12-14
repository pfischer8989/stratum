//! Wavetables: single-cycle waves ("frames") for an oscillator to play and
//! morph between, each with band-limited copies for higher notes, and its
//! spectrum, for Spectral warp to make stretched cycles from
//! (`crate::spectral`).

#![allow(clippy::cast_precision_loss)]

use crate::fft::{self, Fft};

/// Samples in a frame.
pub const FRAME_LEN: usize = 2048;
/// The most frames a table holds.
pub const MAX_FRAMES: usize = 256;
/// Copies ("mipmap levels") of each frame. Each has an octave fewer harmonics
/// than the one before; the last is a sine.
pub const LEVELS: usize = 11;

/// Samples in each level: at least 8 for every cycle of the level's highest
/// harmonic, so that reading between them stays clean.
const LEVEL_LENS: [usize; LEVELS] = [8192, 4096, 2048, 2048, 1024, 512, 256, 128, 128, 128, 128];

/// Where each level starts among a frame's samples, and after the last one,
/// where the next frame does.
const LEVEL_STARTS: [usize; LEVELS + 1] = {
    let mut starts = [0; LEVELS + 1];
    let mut level = 0;
    while level < LEVELS {
        starts[level + 1] = starts[level] + LEVEL_LENS[level];
        level += 1;
    }
    starts
};

/// Samples a frame takes up with all its levels.
const FRAME_STRIDE: usize = LEVEL_STARTS[LEVELS];

/// Harmonics in a frame's spectrum, from 0, the DC offset, which is always 0,
/// up to [`level_harmonics`]`(0)`, the highest any level keeps.
pub const SPECTRUM_LEN: usize = FRAME_LEN / 2;

/// The longest level: the most samples a cycle made from a spectrum takes.
pub const MAX_LEVEL_LEN: usize = LEVEL_LENS[0];

const _: () = assert!(FRAME_LEN <= LEVEL_LENS[0] && LEVEL_LENS[0] <= fft::MAX_LEN);

/// One level's cycle of a frame's levels, as [`Wavetable::frame_levels`]
/// gives them: what [`Wavetable::cycle`] gives for that frame and level.
#[inline]
#[must_use]
pub fn level_of(frame_levels: &[f32], level: usize) -> &[f32] {
    &frame_levels[LEVEL_STARTS[level]..LEVEL_STARTS[level + 1]]
}

/// How many samples `level`'s cycle has: a power of two, at least 8 for every
/// cycle of its highest harmonic.
#[inline]
#[must_use]
pub const fn level_len(level: usize) -> usize {
    LEVEL_LENS[level]
}

/// The highest harmonic in `level`: 1023, 512, 256 and so on down to 1.
#[must_use]
pub const fn level_harmonics(level: usize) -> usize {
    match level {
        // Harmonic 1024 is a frame's own Nyquist frequency, where a wave's
        // phase is lost.
        0 => FRAME_LEN / 2 - 1,
        _ => (FRAME_LEN / 2) >> level,
    }
}

#[derive(PartialEq)]
pub struct Wavetable {
    /// Frame after frame, each with its levels one after another.
    samples: Vec<f32>,
    /// Frame after frame, the real parts of its spectrum's [`SPECTRUM_LEN`]
    /// harmonics, then the imaginary parts: see [`Wavetable::spectrum`].
    spectra: Vec<f32>,
}

impl Wavetable {
    /// Builds a table from its frames, laid end to end. `None` unless there
    /// are 1 to [`MAX_FRAMES`] whole frames. Any DC offset is dropped.
    ///
    /// It allocates and is slow, so it is never for the audio thread.
    #[must_use]
    pub fn new(frames: &[f32]) -> Option<Self> {
        let chunks = frames.chunks_exact(FRAME_LEN);
        if !chunks.remainder().is_empty() || !(1..=MAX_FRAMES).contains(&chunks.len()) {
            return None;
        }

        let fft = Fft::new();
        let mut samples = Vec::with_capacity(chunks.len() * FRAME_STRIDE);
        let mut spectra = Vec::with_capacity(chunks.len() * 2 * SPECTRUM_LEN);
        // A frame's spectrum, and the part of it that one level keeps.
        let (mut all_re, mut all_im) = (vec![0.0; FRAME_LEN], vec![0.0; FRAME_LEN]);
        let (mut re, mut im) = (vec![0.0; LEVEL_LENS[0]], vec![0.0; LEVEL_LENS[0]]);
        for frame in chunks {
            all_re.copy_from_slice(frame);
            all_im.fill(0.0);
            fft.forward(&mut all_re, &mut all_im);
            // Scaled as the levels are below, so a cycle made from it matches
            // them; the DC offset dropped, as there.
            let scale = 2.0 / FRAME_LEN as f32;
            for parts in [&all_re, &all_im] {
                let kept = parts[..SPECTRUM_LEN].iter().enumerate();
                spectra.extend(kept.map(|(h, part)| if h == 0 { 0.0 } else { part * scale }));
            }
            for (level, len) in LEVEL_LENS.into_iter().enumerate() {
                let (re, im) = (&mut re[..len], &mut im[..len]);
                re.fill(0.0);
                im.fill(0.0);
                let kept = 1..=level_harmonics(level);
                re[kept.clone()].copy_from_slice(&all_re[kept.clone()]);
                im[kept.clone()].copy_from_slice(&all_im[kept]);
                fft.inverse(re, im);
                // Twice the real part stands in for the spectrum's mirror
                // half, which was left out.
                samples.extend(re.iter().map(|sample| sample * 2.0 / FRAME_LEN as f32));
            }
        }
        Some(Self { samples, spectra })
    }

    /// Brings every frame to the same peak: the loudest of its levels just
    /// reaches full scale. Each frame's spectrum is scaled with it.
    pub fn normalize(&mut self) {
        let frames = self.samples.chunks_exact_mut(FRAME_STRIDE);
        for (frame, spectrum) in frames.zip(self.spectra.chunks_exact_mut(2 * SPECTRUM_LEN)) {
            let peak = frame.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            if peak > 0.0 {
                for sample in frame {
                    *sample /= peak;
                }
                for part in spectrum {
                    *part /= peak;
                }
            }
        }
    }

    /// How many frames the table has.
    #[inline]
    #[must_use]
    pub fn frames(&self) -> usize {
        self.samples.len() / FRAME_STRIDE
    }

    /// One cycle of `frame` with only the harmonics up to
    /// [`level_harmonics`]`(level)`. Its length is a power of two.
    #[inline]
    #[must_use]
    pub fn cycle(&self, frame: usize, level: usize) -> &[f32] {
        level_of(self.frame_levels(frame), level)
    }

    /// Every level of `frame`, one after another, for [`level_of`] to pick
    /// from.
    #[inline]
    #[must_use]
    pub fn frame_levels(&self, frame: usize) -> &[f32] {
        &self.samples[frame * FRAME_STRIDE..][..FRAME_STRIDE]
    }

    /// The spectrum of `frame`: the real and the imaginary parts of each of
    /// its [`SPECTRUM_LEN`] harmonics, from 0, the DC offset, which is 0.
    /// Harmonic `h`'s parts, as `re + i im`, in an inverse transform
    /// ([`Fft::inverse`]) of a level's length, at `h` alone, give that level's
    /// cycle of the frame in the real part, to within float rounding.
    #[inline]
    #[must_use]
    pub fn spectrum(&self, frame: usize) -> (&[f32], &[f32]) {
        self.spectra[frame * 2 * SPECTRUM_LEN..][..2 * SPECTRUM_LEN].split_at(SPECTRUM_LEN)
    }

    /// The table as [`Frames`], for reading it in many places in one sample.
    #[inline]
    #[must_use]
    pub fn frames_view(&self) -> Frames<'_> {
        Frames { samples: &self.samples, last: self.frames() - 1 }
    }
}

/// A table, with its last frame worked out once, for grains: each sample,
/// every grain reading a table reads it in a place of its own.
#[derive(Clone, Copy)]
pub struct Frames<'a> {
    samples: &'a [f32],
    last: usize,
}

impl<'a> Frames<'a> {
    /// [`Wavetable::cycle`] of `frame` and of the frame after it, at `level`,
    /// with a frame past the last read as the last.
    #[inline]
    #[must_use]
    pub fn cycles(&self, frame: usize, level: usize) -> (&'a [f32], &'a [f32]) {
        let (start, end) = (LEVEL_STARTS[level], LEVEL_STARTS[level + 1]);
        let from = frame.min(self.last) * FRAME_STRIDE;
        let to = (frame + 1).min(self.last) * FRAME_STRIDE;
        (&self.samples[from + start..from + end], &self.samples[to + start..to + end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{count_allocations, harmonic_levels};

    /// One frame of a plain saw, which has every harmonic, off-centre.
    fn saw() -> Vec<f32> {
        (0..FRAME_LEN).map(|i| 2.0 * i as f32 / FRAME_LEN as f32 - 0.75).collect()
    }

    #[test]
    fn a_table_holds_1_to_256_whole_frames() {
        let samples = vec![0.0; (MAX_FRAMES + 1) * FRAME_LEN];
        for frames in [1, 2, MAX_FRAMES] {
            let table = Wavetable::new(&samples[..frames * FRAME_LEN]).expect("a valid table");
            assert_eq!(table.frames(), frames);
        }
        for len in [0, 1, FRAME_LEN - 1, FRAME_LEN + 1, samples.len()] {
            assert!(Wavetable::new(&samples[..len]).is_none(), "{len} samples made a table");
        }
    }

    /// Each level keeps its harmonics as they were, and drops every one above
    /// them, and the DC.
    #[test]
    fn levels_drop_the_harmonics_above_their_limit() {
        let saw = saw();
        let source = harmonic_levels(&saw);
        let table = Wavetable::new(&saw).expect("a valid table");
        for level in 0..LEVELS {
            let cycle = table.cycle(0, level);
            let top = level_harmonics(level);
            assert!(cycle.len().is_power_of_two() && cycle.len() > 2 * top, "level {level} is too short");
            for (h, got) in harmonic_levels(cycle).into_iter().enumerate() {
                let in_source = source.get(h).is_none_or(|&level| level > 1e-4);
                assert!(in_source, "the saw has no harmonic {h}, so the test proves little");
                let want = if (1..=top).contains(&h) { source[h] } else { 0.0 };
                assert!((got - want).abs() < 1e-5, "level {level}, harmonic {h}: {got}, not {want}");
            }
        }
    }

    /// Each frame's spectrum, kept up to a level's highest harmonic and
    /// transformed back at the level's length, is that level's cycle, before
    /// and after normalizing.
    #[test]
    fn the_spectrum_remakes_every_level() {
        let mut samples = saw();
        samples.extend(saw().iter().map(|sample| -0.3 * sample));
        let mut table = Wavetable::new(&samples).expect("a valid table");
        let fft = Fft::new();
        for normalized in [false, true] {
            if normalized {
                table.normalize();
            }
            for frame in 0..table.frames() {
                let (spectrum_re, spectrum_im) = table.spectrum(frame);
                assert_eq!((spectrum_re.len(), spectrum_im[0]), (SPECTRUM_LEN, 0.0));
                for level in 0..LEVELS {
                    let len = level_len(level);
                    let (mut re, mut im) = (vec![0.0; len], vec![0.0; len]);
                    let kept = 1..=level_harmonics(level);
                    re[kept.clone()].copy_from_slice(&spectrum_re[kept.clone()]);
                    im[kept.clone()].copy_from_slice(&spectrum_im[kept]);
                    fft.inverse(&mut re, &mut im);
                    for (i, (got, want)) in re.iter().zip(table.cycle(frame, level)).enumerate() {
                        let what = format!("normalized {normalized}, frame {frame}, level {level}, sample {i}");
                        assert!((got - want).abs() < 1e-5, "{what}: {got}, not {want}");
                    }
                }
            }
        }
    }

    #[test]
    fn levels_halve_their_harmonics_down_to_a_sine() {
        let tops: Vec<usize> = (0..LEVELS).map(level_harmonics).collect();
        assert_eq!(tops, [1023, 512, 256, 128, 64, 32, 16, 8, 4, 2, 1]);
    }

    #[test]
    fn frames_stay_in_order() {
        let mut samples = saw();
        samples.extend(saw().iter().map(|sample| -sample));
        let table = Wavetable::new(&samples).expect("a valid table");
        for level in 0..LEVELS {
            let (first, second) = (table.cycle(0, level), table.cycle(1, level));
            assert!(first.iter().zip(second).all(|(a, b)| (a + b).abs() < 1e-5), "level {level}");
            assert!(first.iter().any(|sample| sample.abs() > 0.1), "level {level} is silent");
        }
    }

    #[test]
    fn normalizing_brings_every_frame_to_full_scale() {
        let mut samples = saw();
        samples.extend(saw().iter().map(|sample| 0.01 * sample));
        samples.extend([0.0; FRAME_LEN]);
        let mut table = Wavetable::new(&samples).expect("a valid table");
        table.normalize();
        let peak = |frame| {
            (0..LEVELS).flat_map(|level| table.cycle(frame, level)).fold(0.0f32, |peak, s| peak.max(s.abs()))
        };
        assert_eq!([peak(0), peak(1), peak(2)], [1.0, 1.0, 0.0]);
    }

    #[test]
    fn reading_a_table_does_not_allocate() {
        let table = Wavetable::new(&saw()).expect("a valid table");
        let (total, allocations) = count_allocations(|| {
            (0..LEVELS).flat_map(|level| table.cycle(table.frames() - 1, level)).map(|s| s.abs()).sum::<f32>()
        });
        assert!(total > 0.0);
        assert_eq!(allocations, 0);
    }
}
