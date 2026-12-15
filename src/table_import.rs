//! Wavetables imported from WAV files: read and built on a worker thread,
//! handed to the audio thread without a lock, and let go of off it, as
//! samples are (`crate::sample`).
//!
//! A WAV file becomes a table by [`frames_of`]: it is read by the plugin's
//! own reader (`crate::wav`), mixed to one channel, and split into frames of
//! [`FRAME_LEN`] samples, one single cycle each, at most [`MAX_FRAMES`] of
//! them. A part frame left at the end is dropped, and a file of less than
//! one whole frame is turned down. The file's sample rate plays no part: a
//! frame is one cycle at whatever pitch the note plays. The samples are kept
//! as they are, not brought to full scale, so the table plays as loud as the
//! file is. [`Wavetable::new`] then makes each frame's band-limited copies,
//! as it does for the factory tables.
//!
//! Each oscillator slot can hold one imported table, in a [`TableBank`]. The
//! audio thread takes a newly imported one at the start of a block
//! (`Synth::take_tables`), and crossfades to it as to any change of table;
//! it never frees one itself, but hands it back to the bank once nothing
//! reads it, and the next import frees it (or the plugin, when it goes).
//! Whether a slot plays its imported table or its factory one is its Table
//! Source parameter.
//!
//! The plugin imports a table through `StratumParams::load_table`, which
//! also keeps it in the plugin state (`table_a` and `table_b`): the frames
//! it was made from, in the text form a sample is kept in
//! (`crate::saved_sample`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::{fmt, io};

use crate::sample::{Mailbox, SLOTS};
use crate::wav::{self, WavError};
use crate::wavetable::{Wavetable, FRAME_LEN, MAX_FRAMES};

/// The most samples an imported table keeps: [`MAX_FRAMES`] frames of
/// [`FRAME_LEN`], 524,288 samples, 2 MiB as read. A longer file keeps its
/// first frames. Built, the table takes about 21 MiB with its band-limited
/// copies and spectra.
pub const MAX_TABLE_SAMPLES: usize = MAX_FRAMES * FRAME_LEN;

/// One imported table, ready to play, or none: a slot whose table was taken
/// away (see [`TableBank::clear`]).
pub struct Imported {
    table: Option<Wavetable>,
    /// No two tables a bank imports share one, and none is 0.
    id: u32,
    /// The name of the file it came from, for the faceplate to show.
    name: String,
}

impl Imported {
    /// The table, or `None` for none.
    #[inline]
    #[must_use]
    pub fn table(&self) -> Option<&Wavetable> {
        self.table.as_ref()
    }

    #[must_use]
    pub fn id(&self) -> u32 {
        self.id
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl fmt::Debug for Imported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let frames = self.table.as_ref().map(Wavetable::frames);
        f.debug_struct("Imported").field("id", &self.id).field("name", &self.name).field("frames", &frames).finish()
    }
}

/// Why a table was not imported.
#[derive(Debug)]
pub enum ImportError {
    /// The file could not be opened or read.
    Io(io::Error),
    /// It is not a WAV file this plugin reads.
    Wav(WavError),
    /// It holds fewer than [`FRAME_LEN`] samples: not one whole frame.
    TooShort { samples: usize },
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "could not read the file: {e}"),
            Self::Wav(e) => write!(f, "{e}"),
            Self::TooShort { samples } => {
                write!(f, "the WAV file has {samples} samples, fewer than one {FRAME_LEN}-sample frame")
            }
        }
    }
}

impl std::error::Error for ImportError {}

/// What an import put in the slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub id: u32,
    /// Frames kept: whole frames of the file, up to [`MAX_FRAMES`].
    pub frames: usize,
    /// The samples the file held, each the mix of its channels.
    pub samples_in_file: usize,
    pub sample_rate: u32,
    pub channels: u16,
}

/// The frames a WAV file held in `bytes` makes, laid end to end, as the
/// plugin state keeps them, and what else the file says. Not for the audio
/// thread: it allocates.
///
/// # Errors
///
/// An [`ImportError::Wav`] if `bytes` is not a WAV file this plugin reads,
/// or [`ImportError::TooShort`] if it holds less than one whole frame.
pub fn frames_of(bytes: &[u8]) -> Result<(Vec<f32>, Import), ImportError> {
    let mut wav = wav::decode(bytes, MAX_TABLE_SAMPLES).map_err(ImportError::Wav)?;
    let frames = wav.samples.len() / FRAME_LEN;
    if frames == 0 {
        return Err(ImportError::TooShort { samples: wav.samples.len() });
    }
    wav.samples.truncate(frames * FRAME_LEN);
    let import = Import {
        id: 0,
        frames,
        samples_in_file: wav.frames_in_file,
        sample_rate: wav.sample_rate,
        channels: wav.channels,
    };
    Ok((wav.samples, import))
}

/// One slot's side of the bank.
struct Slot {
    /// The table last published, which a new audio engine starts with. Only
    /// the main and loader threads lock it, never the audio thread.
    current: Mutex<Option<Arc<Imported>>>,
    /// A table published for the audio thread to take.
    pending: Mailbox<Imported>,
    /// A table the audio thread is done with, for the bank to free.
    retired: Mailbox<Imported>,
}

impl Slot {
    const fn new() -> Self {
        Self { current: Mutex::new(None), pending: Mailbox::new(), retired: Mailbox::new() }
    }
}

struct Shared {
    slots: [Slot; SLOTS],
    /// The last table ID given out.
    last_id: AtomicU32,
}

/// The tables imported into the oscillator slots, shared by the main thread,
/// the loader threads and the audio thread. Cloning it shares the same bank.
#[derive(Clone)]
pub struct TableBank(Arc<Shared>);

impl Default for TableBank {
    fn default() -> Self {
        Self(Arc::new(Shared { slots: [Slot::new(), Slot::new()], last_id: AtomicU32::new(0) }))
    }
}

impl fmt::Debug for TableBank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TableBank").finish_non_exhaustive()
    }
}

impl TableBank {
    fn slot(&self, slot: usize) -> &Slot {
        &self.0.slots[slot.min(SLOTS - 1)]
    }

    /// A new table ID. Wraps after four billion, past 0 to 1.
    fn next_id(&self) -> u32 {
        self.0.last_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1)
    }

    /// The table `frames` make, laid end to end, from the file named `name`,
    /// with an ID of its own, ready to [`publish`](Self::publish). `None`
    /// unless `frames` holds 1 to [`MAX_FRAMES`] whole frames. Builds every
    /// frame's band-limited copies, so it is slow, and never for the audio
    /// thread.
    #[must_use]
    pub fn build(&self, frames: &[f32], name: String) -> Option<Arc<Imported>> {
        let table = Wavetable::new(frames)?;
        Some(Arc::new(Imported { table: Some(table), id: self.next_id(), name }))
    }

    /// Makes `table` the slot's: what a new audio engine starts with, and
    /// what the running one takes at its next block. Not for the audio
    /// thread: it locks.
    pub fn publish(&self, slot: usize, table: Arc<Imported>) {
        let slot = self.slot(slot);
        // Held while publishing, so two imports finishing together leave the
        // same table current and pending.
        let mut current = slot.current.lock().unwrap_or_else(PoisonError::into_inner);
        *current = Some(Arc::clone(&table));
        // One the audio thread never took is simply replaced.
        drop(slot.pending.put(table));
        drop(current);
        self.collect();
    }

    /// Takes `slot`'s imported table away, if it holds one: a new audio
    /// engine starts with none, and the running one fades to the slot's
    /// factory table. Not for the audio thread: it locks.
    pub fn clear(&self, slot: usize) {
        let slot = self.slot(slot);
        let mut current = slot.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.take().is_none() {
            return;
        }
        // The running engine takes no table as one with none in it.
        let none = Arc::new(Imported { table: None, id: self.next_id(), name: String::new() });
        drop(slot.pending.put(none));
        drop(current);
        self.collect();
    }

    /// Frees the tables the audio thread has handed back.
    pub fn collect(&self) {
        for slot in &self.0.slots {
            drop(slot.retired.take());
        }
    }

    /// The table last published to `slot`, if it has not been taken away
    /// since. Not for the audio thread: it locks.
    #[must_use]
    pub fn current(&self, slot: usize) -> Option<Arc<Imported>> {
        self.slot(slot).current.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// For a new audio engine to start with: the table last published to
    /// `slot`, if any. Any table waiting for the audio thread is that one,
    /// so it stops waiting: the engine has it already. Not for the audio
    /// thread: it locks.
    #[must_use]
    pub fn start_engine(&self, slot: usize) -> Option<Arc<Imported>> {
        let slot = self.slot(slot);
        let current = slot.current.lock().unwrap_or_else(PoisonError::into_inner);
        drop(slot.pending.take());
        current.clone()
    }

    /// Audio thread: the table published to `slot` since the last call, if
    /// any. Never locks, waits, allocates or frees.
    #[must_use]
    pub fn take_pending(&self, slot: usize) -> Option<Arc<Imported>> {
        self.slot(slot).pending.take()
    }

    /// Audio thread: hands back a table nothing reads any more, for the bank
    /// to free off the audio thread. Gives it back if the bank has not yet
    /// freed the last one handed back, to try again later. Never locks,
    /// waits, allocates or frees.
    ///
    /// # Errors
    ///
    /// `table` itself, if there is no room for it yet.
    pub fn retire(&self, slot: usize, table: Arc<Imported>) -> Result<(), Arc<Imported>> {
        self.slot(slot).retired.try_put(table)
    }
}

/// The name of the file at `path`, as the plugin state keeps it.
#[must_use]
pub fn file_name(path: &std::path::Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Imported tables made in code, for the tests: there are no audio files in
/// the repository.
#[cfg(test)]
pub(crate) mod make {
    use crate::wav::make::{mono, wav, Store};
    use crate::wavetable::FRAME_LEN;

    /// `frames` frames, each one cycle of a sine at harmonic `harmonics[i]`
    /// of the frame, at `level`, as a 32-bit float WAV file at 48 kHz.
    pub(crate) fn harmonics_wav(harmonics: &[usize], level: f32) -> Vec<u8> {
        wav(Store::F32, 48_000, &mono(&harmonic_frames(harmonics, level)))
    }

    /// The frames [`harmonics_wav`] holds, laid end to end.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn harmonic_frames(harmonics: &[usize], level: f32) -> Vec<f32> {
        use std::f32::consts::TAU;
        harmonics
            .iter()
            .flat_map(move |&h| (0..FRAME_LEN).map(move |i| level * (TAU * (h * i) as f32 / FRAME_LEN as f32).sin()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::make::{harmonic_frames, harmonics_wav};
    use super::*;
    use crate::test_support::harmonic_levels;
    use crate::wav::make::{mono, wav, Store};

    /// A file of frames is split into them, each kept as it was.
    #[test]
    fn a_file_is_split_into_whole_frames() {
        let (frames, import) = frames_of(&harmonics_wav(&[1, 3, 5], 0.5)).expect("a table");
        assert_eq!(
            import,
            Import { id: 0, frames: 3, samples_in_file: 3 * FRAME_LEN, sample_rate: 48_000, channels: 1 }
        );
        let want = harmonic_frames(&[1, 3, 5], 0.5);
        assert!(frames.iter().map(|x| x.to_bits()).eq(want.iter().map(|x| x.to_bits())));
    }

    /// A part frame at the end is dropped; a file of less than one frame is
    /// turned down, as is a file that is not a WAV.
    #[test]
    fn part_frames_are_dropped_and_short_files_turned_down() {
        let mut samples = harmonic_frames(&[2, 4], 0.25);
        samples.extend([0.1; 100]);
        let (frames, import) = frames_of(&wav(Store::I16, 44_100, &mono(&samples))).expect("a table");
        assert_eq!((frames.len(), import.frames, import.samples_in_file), (2 * FRAME_LEN, 2, 2 * FRAME_LEN + 100));
        let short = wav(Store::I16, 44_100, &mono(&[0.5; FRAME_LEN - 1]));
        assert!(matches!(frames_of(&short), Err(ImportError::TooShort { samples }) if samples == FRAME_LEN - 1));
        assert!(matches!(frames_of(b"not a wav"), Err(ImportError::Wav(WavError::NotWav))));
    }

    /// A file of more than [`MAX_FRAMES`] frames keeps its first ones.
    #[test]
    fn a_long_file_keeps_its_first_frames() {
        let samples = vec![0.25; MAX_TABLE_SAMPLES + 3 * FRAME_LEN];
        let (frames, import) = frames_of(&wav(Store::I16, 48_000, &mono(&samples))).expect("a table");
        assert_eq!((frames.len(), import.frames), (MAX_TABLE_SAMPLES, MAX_FRAMES));
        assert_eq!(import.samples_in_file, samples.len());
    }

    /// A built table holds the file's frames, in order, at their own level,
    /// with the DC dropped.
    #[test]
    fn a_built_table_plays_the_files_frames() {
        let bank = TableBank::default();
        let (frames, _) = frames_of(&harmonics_wav(&[1, 7, 30], 0.5)).expect("a table");
        let imported = bank.build(&frames, "three.wav".into()).expect("a table");
        let table = imported.table().expect("a table");
        assert_eq!((table.frames(), imported.id(), imported.name()), (3, 1, "three.wav"));
        for (frame, harmonic) in [1, 7, 30].into_iter().enumerate() {
            let levels = harmonic_levels(table.cycle(frame, 0));
            assert!((levels[harmonic] - 0.5).abs() < 1e-3, "frame {frame}: {}", levels[harmonic]);
            let others = levels.iter().enumerate().filter(|&(h, _)| h != harmonic).map(|(_, level)| *level);
            assert!(others.fold(0.0f32, f32::max) < 1e-3, "frame {frame} has other harmonics");
        }
        assert!(bank.build(&frames[..FRAME_LEN - 1], "short.wav".into()).is_none());
    }

    #[test]
    fn an_import_is_current_and_pending() {
        let bank = TableBank::default();
        let (frames, _) = frames_of(&harmonics_wav(&[1], 0.5)).expect("a table");
        bank.publish(1, bank.build(&frames, "one.wav".into()).expect("a table"));
        let current = bank.current(1).expect("a current table");
        let pending = bank.take_pending(1).expect("a pending table");
        assert!(Arc::ptr_eq(&current, &pending));
        assert!(bank.take_pending(1).is_none(), "taken twice");
        assert!(bank.current(0).is_none() && bank.take_pending(0).is_none(), "Osc A got Osc B's table");
        assert_eq!(bank.start_engine(1).map(|t| t.id()), Some(current.id()));
    }

    /// A slot whose table is taken away gives a running engine one with no
    /// table in it, and a new engine none.
    #[test]
    fn a_cleared_slot_holds_no_table() {
        let bank = TableBank::default();
        bank.clear(0);
        assert!(bank.take_pending(0).is_none(), "an empty slot was emptied");
        let (frames, _) = frames_of(&harmonics_wav(&[1], 0.5)).expect("a table");
        bank.publish(0, bank.build(&frames, "a.wav".into()).expect("a table"));
        let playing = bank.take_pending(0).expect("a pending table");
        bank.clear(0);
        assert!(bank.current(0).is_none());
        let none = bank.take_pending(0).expect("no table, pending");
        assert!(none.table().is_none() && none.id() != playing.id());
        assert!(bank.start_engine(0).is_none());
    }

    /// One retired table waits at a time, until the bank frees it.
    #[test]
    fn retired_tables_wait_to_be_freed() {
        let bank = TableBank::default();
        let (frames, _) = frames_of(&harmonics_wav(&[1], 0.5)).expect("a table");
        let publish = || bank.publish(0, bank.build(&frames, "x.wav".into()).expect("a table"));
        publish();
        let first = bank.take_pending(0).expect("a pending table");
        let watch = Arc::downgrade(&first);
        assert!(bank.retire(0, first).is_ok());
        publish();
        let second = bank.take_pending(0).expect("a pending table");
        // The import freed the first, once the bank's own hold had gone too.
        publish();
        assert!(watch.upgrade().is_none(), "the first table is still held");
        assert!(bank.retire(0, second).is_ok());
        let third = bank.take_pending(0).expect("a pending table");
        let third = bank.retire(0, third).expect_err("no room");
        bank.collect();
        assert!(bank.retire(0, third).is_ok());
    }

    #[test]
    fn a_files_name_keeps_no_folders() {
        assert_eq!(file_name(std::path::Path::new("/a/b/table.wav")), "table.wav");
        assert_eq!(file_name(std::path::Path::new("")), "");
    }
}
