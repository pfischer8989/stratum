//! Samples for the grains to read: loaded and prepared on a worker thread,
//! handed to the audio thread without a lock, and let go of off it.
//!
//! Each oscillator slot can hold one sample. [`SampleBank::load_bytes`]
//! reads a WAV file (`crate::wav`), mixes it to one channel, keeps at most
//! [`MAX_SAMPLE_FRAMES`] frames of it, and publishes it to the slot, all on a
//! thread that is not the audio thread. The audio thread takes it from there
//! at the start of a block (`Synth::take_samples`): only a pointer changes
//! hands, through one atomic swap.
//!
//! The audio thread never lets go of a sample itself, since freeing memory is
//! not real-time safe: once no grain reads a sample any more, it hands it back
//! to the bank, and the next load frees it (or the plugin, when it goes).
//! Grains that started on the sample before keep reading it to their end, so
//! a load never cuts a grain off: the new sample comes in grain by grain, each
//! faded in and out by its window.
//!
//! The plugin loads a sample through `StratumParams::load_sample`, which also
//! keeps it in the plugin state (`crate::saved_sample`), and restores the
//! samples a state saved through [`SampleBank::publish`] and
//! [`SampleBank::clear`]. The faceplate's LOAD key loads a sample from a
//! file (`crate::editor`).

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::{fmt, fs, io};

use aura::midi::midi_note_to_freq;

use crate::wav::{self, WavError};

/// The most frames a sample keeps: 2^20, about 21.8 seconds at 48 kHz and
/// 23.8 at 44.1 kHz, 4 MiB of memory. A longer file keeps its first frames.
pub const MAX_SAMPLE_FRAMES: usize = 1 << 20;
/// The most of a file read: enough for [`MAX_SAMPLE_FRAMES`] frames of eight
/// 32-bit channels, with room for the chunks before them. A file has to be
/// read whole to find its samples, and this keeps a huge one from being.
pub const MAX_FILE_BYTES: u64 = 40 << 20;
/// The MIDI key that plays a sample at its own speed and pitch: middle C.
pub const ROOT_KEY: u8 = 60;
/// The oscillator slots, each with a sample of its own.
pub const SLOTS: usize = 2;

/// One loaded sample, ready to play. One with no frames stands for none: a
/// slot that was emptied (see [`SampleBank::clear`]).
#[derive(Debug)]
pub struct Sample {
    samples: Vec<f32>,
    sample_rate: u32,
    /// See [`Self::root_step`].
    root_step: f32,
    /// No two samples a bank loads share one, and none is 0.
    id: u32,
    /// The file it came from, for the faceplate to show.
    path: PathBuf,
}

impl Sample {
    /// `samples`, `sample_rate` frames a second, from the file at `path`.
    fn new(samples: Vec<f32>, sample_rate: u32, id: u32, path: PathBuf) -> Self {
        #[allow(clippy::cast_precision_loss)]
        let root_step = if sample_rate > 0 { midi_note_to_freq(ROOT_KEY) / sample_rate as f32 } else { 0.0 };
        Self { samples, sample_rate, root_step, id, path }
    }

    /// One channel of sound, from -1 to 1.
    #[must_use]
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Its frames a second, in Hz.
    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[must_use]
    pub fn id(&self) -> u32 {
        self.id
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The step, in cycles per sample at the file's own rate, of the note
    /// that plays it at its own speed: [`ROOT_KEY`]'s. A grain reads it
    /// `note step / root step` samples per output sample, so at the host's
    /// rate the root key plays it as recorded.
    #[must_use]
    pub fn root_step(&self) -> f32 {
        self.root_step
    }
}

/// Why a sample did not load.
#[derive(Debug)]
pub enum LoadError {
    /// The file could not be opened or read.
    Io(io::Error),
    /// It is not a WAV file this plugin reads.
    Wav(WavError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "could not read the file: {e}"),
            Self::Wav(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// What a load put in the slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub id: u32,
    /// Frames kept, and the frames the file held: more when it was cut short.
    pub frames: usize,
    pub frames_in_file: usize,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Room for one item (a sample, or an imported table: `crate::table_import`),
/// passed between threads by atomic swaps. Whoever takes it out owns it.
pub(crate) struct Mailbox<T>(AtomicPtr<T>);

impl<T> Mailbox<T> {
    pub(crate) const fn new() -> Self {
        Self(AtomicPtr::new(ptr::null_mut()))
    }

    /// Puts `item` in, and gives back what was there before, if anything.
    pub(crate) fn put(&self, item: Arc<T>) -> Option<Arc<T>> {
        let new = Arc::into_raw(item).cast_mut();
        // SAFETY: anything in the mailbox came from `Arc::into_raw`, and the
        // swap hands it to this caller alone.
        unsafe { Self::from_raw(self.0.swap(new, Ordering::AcqRel)) }
    }

    /// Puts `item` in if the mailbox is empty, or gives it back if not.
    pub(crate) fn try_put(&self, item: Arc<T>) -> Result<(), Arc<T>> {
        let new = Arc::into_raw(item).cast_mut();
        match self.0.compare_exchange(ptr::null_mut(), new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(()),
            // SAFETY: `new` came from `Arc::into_raw` just above and never
            // went in.
            Err(_) => Err(unsafe { Arc::from_raw(new) }),
        }
    }

    /// Takes out what is there, if anything. Never frees anything, so the
    /// audio thread may call it.
    pub(crate) fn take(&self) -> Option<Arc<T>> {
        // SAFETY: as for `put`.
        unsafe { Self::from_raw(self.0.swap(ptr::null_mut(), Ordering::AcqRel)) }
    }

    /// # Safety
    ///
    /// `raw` is null or came from `Arc::into_raw`, and no one else holds it.
    unsafe fn from_raw(raw: *mut T) -> Option<Arc<T>> {
        // SAFETY: as the caller promises.
        (!raw.is_null()).then(|| unsafe { Arc::from_raw(raw.cast_const()) })
    }
}

impl<T> Drop for Mailbox<T> {
    fn drop(&mut self) {
        drop(self.take());
    }
}

/// One slot's side of the bank.
struct Slot {
    /// The sample last published, which a new audio engine starts with. Only
    /// the main and loader threads lock it, never the audio thread.
    current: Mutex<Option<Arc<Sample>>>,
    /// A sample published for the audio thread to take.
    pending: Mailbox<Sample>,
    /// A sample the audio thread is done with, for the bank to free.
    retired: Mailbox<Sample>,
}

impl Slot {
    const fn new() -> Self {
        Self { current: Mutex::new(None), pending: Mailbox::new(), retired: Mailbox::new() }
    }
}

struct Shared {
    slots: [Slot; SLOTS],
    /// The last sample ID given out.
    last_id: AtomicU32,
}

/// The samples loaded into the oscillator slots, shared by the main thread,
/// the loader threads and the audio thread. Cloning it shares the same bank.
#[derive(Clone)]
pub struct SampleBank(Arc<Shared>);

impl Default for SampleBank {
    fn default() -> Self {
        Self(Arc::new(Shared { slots: [Slot::new(), Slot::new()], last_id: AtomicU32::new(0) }))
    }
}

impl fmt::Debug for SampleBank {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SampleBank").finish_non_exhaustive()
    }
}

impl SampleBank {
    fn slot(&self, slot: usize) -> &Slot {
        &self.0.slots[slot.min(SLOTS - 1)]
    }

    /// Decodes the WAV file held in `bytes`, which came from `path`, into slot
    /// `slot`, on this thread, which must not be the audio thread.
    ///
    /// # Errors
    ///
    /// A [`LoadError::Wav`] if `bytes` is not a WAV file this plugin reads.
    /// The slot keeps what it had.
    pub fn load_bytes(&self, slot: usize, bytes: &[u8], path: PathBuf) -> Result<Loaded, LoadError> {
        let (sample, loaded) = self.prepare(bytes, path)?;
        self.publish(slot, sample);
        Ok(loaded)
    }

    /// Decodes the WAV file held in `bytes`, which came from `path`, into a
    /// sample ready to [`publish`](Self::publish), on this thread, which must
    /// not be the audio thread.
    ///
    /// # Errors
    ///
    /// A [`LoadError::Wav`] if `bytes` is not a WAV file this plugin reads.
    pub fn prepare(&self, bytes: &[u8], path: PathBuf) -> Result<(Arc<Sample>, Loaded), LoadError> {
        let wav = wav::decode(bytes, MAX_SAMPLE_FRAMES).map_err(LoadError::Wav)?;
        let (frames, frames_in_file, channels) = (wav.samples.len(), wav.frames_in_file, wav.channels);
        let sample = self.sample(wav.samples, wav.sample_rate, path);
        let loaded = Loaded { id: sample.id(), frames, frames_in_file, sample_rate: sample.sample_rate(), channels };
        Ok((sample, loaded))
    }

    /// `samples`, `sample_rate` frames a second, from the file at `path`, as
    /// a sample with an ID of its own, ready to [`publish`](Self::publish).
    pub fn sample(&self, samples: Vec<f32>, sample_rate: u32, path: PathBuf) -> Arc<Sample> {
        Arc::new(Sample::new(samples, sample_rate, self.next_id(), path))
    }

    /// A new sample ID. Wraps after four billion, past 0 to 1.
    fn next_id(&self) -> u32 {
        self.0.last_id.fetch_add(1, Ordering::Relaxed).wrapping_add(1).max(1)
    }

    /// Makes `sample` the slot's: what a new audio engine starts with, and
    /// what the running one takes at its next block. Not for the audio
    /// thread: it locks.
    pub fn publish(&self, slot: usize, sample: Arc<Sample>) {
        let slot = self.slot(slot);
        // Held while publishing, so two loads finishing together leave the
        // same sample current and pending.
        let mut current = slot.current.lock().unwrap_or_else(PoisonError::into_inner);
        *current = Some(Arc::clone(&sample));
        // One the audio thread never took is simply replaced.
        drop(slot.pending.put(sample));
        drop(current);
        self.collect();
    }

    /// Empties `slot`, if it holds a sample: a new audio engine starts with
    /// none, and the running one's new grains read the wavetable again, while
    /// those reading the sample play out on it. Not for the audio thread: it
    /// locks.
    pub fn clear(&self, slot: usize) {
        let slot = self.slot(slot);
        let mut current = slot.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.take().is_none() {
            return;
        }
        // The running engine takes no sample as one with no frames.
        let none = Arc::new(Sample::new(Vec::new(), 0, self.next_id(), PathBuf::new()));
        drop(slot.pending.put(none));
        drop(current);
        self.collect();
    }

    /// Frees the samples the audio thread has handed back.
    pub fn collect(&self) {
        for slot in &self.0.slots {
            drop(slot.retired.take());
        }
    }

    /// The sample last published to `slot`, if it has not been emptied
    /// since. Not for the audio thread: it locks.
    #[must_use]
    pub fn current(&self, slot: usize) -> Option<Arc<Sample>> {
        self.slot(slot).current.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// For a new audio engine to start with: the sample last published to
    /// `slot`, if any. Any sample waiting for the audio thread is that one,
    /// so it stops waiting: the engine has it already. Not for the audio
    /// thread: it locks.
    #[must_use]
    pub fn start_engine(&self, slot: usize) -> Option<Arc<Sample>> {
        let slot = self.slot(slot);
        let current = slot.current.lock().unwrap_or_else(PoisonError::into_inner);
        drop(slot.pending.take());
        current.clone()
    }

    /// Audio thread: the sample published to `slot` since the last call, if
    /// any. Never locks, waits, allocates or frees.
    #[must_use]
    pub fn take_pending(&self, slot: usize) -> Option<Arc<Sample>> {
        self.slot(slot).pending.take()
    }

    /// Audio thread: hands back a sample no grain reads any more, for the
    /// bank to free off the audio thread. Gives it back if the bank has not
    /// yet freed the last one handed back, to try again later. Never locks,
    /// waits, allocates or frees.
    ///
    /// # Errors
    ///
    /// `sample` itself, if there is no room for it yet.
    pub fn retire(&self, slot: usize, sample: Arc<Sample>) -> Result<(), Arc<Sample>> {
        self.slot(slot).retired.try_put(sample)
    }
}

/// The first [`MAX_FILE_BYTES`] of the file at `path`, on this thread, which
/// must not be the audio thread.
///
/// # Errors
///
/// A [`LoadError::Io`] if the file cannot be opened or read.
pub fn read_file(path: &Path) -> Result<Vec<u8>, LoadError> {
    let mut bytes = Vec::new();
    fs::File::open(path).and_then(|file| file.take(MAX_FILE_BYTES).read_to_end(&mut bytes)).map_err(LoadError::Io)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::make::{mono, wav, Store};

    fn a_wav(len: usize, sample_rate: u32) -> Vec<u8> {
        wav(Store::I16, sample_rate, &mono(&vec![0.5; len]))
    }

    #[test]
    fn a_load_is_current_and_pending() {
        let bank = SampleBank::default();
        let loaded = bank.load_bytes(1, &a_wav(100, 44_100), "one.wav".into()).expect("a sample");
        assert_eq!(
            loaded,
            Loaded { id: 1, frames: 100, frames_in_file: 100, sample_rate: 44_100, channels: 1 }
        );
        let current = bank.current(1).expect("a current sample");
        assert_eq!((current.id(), current.samples().len(), current.path()), (1, 100, Path::new("one.wav")));
        let pending = bank.take_pending(1).expect("a pending sample");
        assert!(Arc::ptr_eq(&current, &pending));
        assert!(bank.take_pending(1).is_none(), "taken twice");
        assert!(bank.current(0).is_none() && bank.take_pending(0).is_none(), "Osc A got Osc B's sample");
    }

    /// A new engine starts with the current sample, which then no longer
    /// waits to be taken.
    #[test]
    fn a_new_engine_starts_with_the_current_sample() {
        let bank = SampleBank::default();
        assert!(bank.start_engine(0).is_none());
        bank.load_bytes(0, &a_wav(10, 48_000), "a.wav".into()).expect("a sample");
        assert_eq!(bank.start_engine(0).map(|s| s.id()), Some(1));
        assert!(bank.take_pending(0).is_none());
        assert_eq!(bank.current(0).map(|s| s.id()), Some(1));
    }

    /// A file that is not a WAV leaves the slot as it was.
    #[test]
    fn a_failed_load_changes_nothing() {
        let bank = SampleBank::default();
        bank.load_bytes(0, &a_wav(10, 48_000), "good.wav".into()).expect("a sample");
        assert!(matches!(bank.load_bytes(0, b"not a wav", "bad.wav".into()), Err(LoadError::Wav(WavError::NotWav))));
        assert_eq!(bank.current(0).map(|s| s.id()), Some(1));
        assert_eq!(bank.take_pending(0).map(|s| s.id()), Some(1));
    }

    /// Only the newest of several loads the audio thread did not take is
    /// left for it.
    #[test]
    fn the_newest_load_wins() {
        let bank = SampleBank::default();
        for len in [10, 20, 30] {
            bank.load_bytes(0, &a_wav(len, 48_000), "x.wav".into()).expect("a sample");
        }
        let pending = bank.take_pending(0).expect("a pending sample");
        assert_eq!((pending.id(), pending.samples().len()), (3, 30));
        assert_eq!(bank.current(0).map(|s| s.id()), Some(3));
    }

    /// A long file keeps its first [`MAX_SAMPLE_FRAMES`] frames.
    #[test]
    fn a_long_file_is_cut_to_the_cap() {
        let bank = SampleBank::default();
        let loaded = bank.load_bytes(0, &a_wav(MAX_SAMPLE_FRAMES + 5, 48_000), "long.wav".into()).expect("a sample");
        assert_eq!((loaded.frames, loaded.frames_in_file), (MAX_SAMPLE_FRAMES, MAX_SAMPLE_FRAMES + 5));
        assert_eq!(bank.current(0).expect("a sample").samples().len(), MAX_SAMPLE_FRAMES);
    }

    /// One retired sample waits at a time, until the bank frees it.
    #[test]
    fn retired_samples_wait_to_be_freed() {
        let bank = SampleBank::default();
        bank.load_bytes(0, &a_wav(10, 48_000), "a.wav".into()).expect("a sample");
        let first = bank.take_pending(0).expect("a pending sample");
        let watch = Arc::downgrade(&first);
        assert!(bank.retire(0, first).is_ok());
        bank.load_bytes(0, &a_wav(10, 48_000), "b.wav".into()).expect("a sample");
        let second = bank.take_pending(0).expect("a pending sample");
        bank.load_bytes(0, &a_wav(10, 48_000), "c.wav".into()).expect("a sample");
        // The load freed the first, once the bank's own hold had gone too.
        assert!(watch.upgrade().is_none(), "the first sample is still held");
        assert!(bank.retire(0, second).is_ok());
        let third = bank.take_pending(0).expect("a pending sample");
        // The second still waits to be freed.
        let third = bank.retire(0, third).expect_err("no room");
        assert_eq!(third.id(), 3);
        bank.collect();
        assert!(bank.retire(0, third).is_ok());
    }

    /// An emptied slot gives a running engine a sample with no frames, and
    /// a new engine none.
    #[test]
    fn a_cleared_slot_holds_no_sample() {
        let bank = SampleBank::default();
        bank.clear(0);
        assert!(bank.take_pending(0).is_none(), "an empty slot was emptied");
        bank.load_bytes(0, &a_wav(10, 48_000), "a.wav".into()).expect("a sample");
        let playing = bank.take_pending(0).expect("a pending sample");
        bank.clear(0);
        assert!(bank.current(0).is_none());
        let none = bank.take_pending(0).expect("no sample, pending");
        assert!(none.samples().is_empty() && none.id() != playing.id());
        bank.load_bytes(0, &a_wav(10, 48_000), "b.wav".into()).expect("a sample");
        bank.clear(0);
        assert!(bank.start_engine(0).is_none() && bank.take_pending(0).is_none());
    }

    /// A file on disk is read whole; a missing one is an error.
    #[test]
    fn files_are_read() {
        let dir = std::env::temp_dir().join(format!("stratum-sample-test-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join("tone.wav");
        fs::write(&path, a_wav(480, 48_000)).expect("a written file");
        assert_eq!(read_file(&path).expect("the file"), a_wav(480, 48_000));
        let missing = read_file(&dir.join("missing.wav"));
        assert!(matches!(missing, Err(LoadError::Io(_))), "{missing:?}");
        fs::remove_dir_all(&dir).expect("cleaned up");
    }

    #[test]
    fn the_root_key_plays_a_sample_at_its_own_speed() {
        let bank = SampleBank::default();
        bank.load_bytes(0, &a_wav(10, 44_100), "x.wav".into()).expect("a sample");
        let sample = bank.current(0).expect("a sample");
        // At any host rate, a note at the root key steps through the sample
        // as many samples a second as it was recorded with.
        for host_rate in [44_100.0f32, 48_000.0, 96_000.0] {
            let step = midi_note_to_freq(ROOT_KEY) / host_rate;
            let read_per_second = step / sample.root_step() * host_rate;
            assert!((read_per_second - 44_100.0).abs() < 0.5, "at {host_rate} Hz: {read_per_second}");
        }
    }
}
