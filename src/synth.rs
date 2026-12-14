//! Notes in, sound out: 16 voices, each mixing two oscillator slots (Osc A
//! and Osc B), a sub oscillator and noise, then shaping the mix with filter 1
//! and the amp envelope. Each slot plays its wavetable, either as a wavetable
//! oscillator, warped or not (`crate::warp`), or as a cloud of grains read
//! from the table or from a sample loaded into the slot (`crate::sample`).
//!
//! AURA's [`NoteVoiceTable`] keeps which note owns which voice and reports
//! `NOTE_END`; [`Synth`] picks the voice to steal when all are taken; a
//! [`Tone`] per slot makes the sound. Everything is sized in [`Synth::new`],
//! so playing allocates nothing.

use std::sync::Arc;

use aura::midi::midi_note_to_freq;
use aura::prelude::*;

use crate::envelope::{self, Adsr, Envelope};
use crate::factory_tables::factory_tables;
use crate::filter::{limit, Coefficients, FilterSettings, Responses, Svf, RESPONSES};
use crate::grain_view::{GrainPicture, GrainView};
use crate::granular::{Feed, GrainCloud, GrainSettings, Source};
use crate::oscillator::{Oscillator, Place};
use crate::sample::{Sample, SampleBank, SLOTS};
use crate::warp::{Warp, WARP_MODES};
use crate::wavetable::Wavetable;

/// The voice pool: as many notes sound at once.
pub const MAX_VOICES: usize = 16;
/// Each voice's share of full scale, so sixteen full-velocity voices together
/// never pass it, bar the 1 % that a wave may rise between its samples, or
/// what resonance adds.
#[allow(clippy::cast_precision_loss)]
pub const VOICE_GAIN: f32 = 1.0 / MAX_VOICES as f32;
/// Each source's fixed share of a voice: a quarter, so Osc A, Osc B, the sub
/// and the noise all at full level add up to the whole voice and no more.
pub const SOURCE_GAIN: f32 = 0.25;
/// The fade-out of what a stolen or retriggered voice was playing: as long as
/// the attack of the note that takes it over, and never longer than this.
pub const STEAL_FADE_SECONDS: f32 = 0.005;
/// The crossfade when the choice of table changes under a sounding note.
pub const TABLE_FADE_SECONDS: f32 = 0.020;
/// The crossfade when filter 1's type changes under a sounding note.
pub const FILTER_FADE_SECONDS: f32 = 0.020;
/// The crossfade when an oscillator slot changes mode under a sounding note.
pub const MODE_FADE_SECONDS: f32 = 0.020;
/// The crossfade when an oscillator's warp mode changes under a sounding note.
pub const WARP_FADE_SECONDS: f32 = 0.020;

/// What an oscillator slot plays its wavetable as. Osc A's and Osc B's Mode
/// parameters list them in this order, and saved projects depend on the
/// names and the order: new ones go at the end.
#[derive(Debug, ParamEnum)]
pub enum OscMode {
    /// A wavetable oscillator.
    Wavetable,
    /// A cloud of grains read from the table.
    Granular,
}

/// What a slot's grains read in granular mode. Osc A's and Osc B's Grain
/// Source parameters list them in this order, and saved projects depend on
/// the names and the order: new ones go at the end.
#[derive(Debug, ParamEnum)]
pub enum GrainSource {
    /// The slot's wavetable.
    Wavetable,
    /// The sample loaded into the slot, or the wavetable while there is none.
    Sample,
}

/// What an oscillator slot's parameters are set to.
#[derive(Clone, Copy)]
pub struct Osc {
    /// Which of the [`factory_tables`] it plays.
    pub table: usize,
    /// From 0, the table's first frame, to 1, its last. The wavetable
    /// oscillator's place in the table; grains have their own.
    pub position: f32,
    /// The wavetable oscillator's warp mode, as `crate::warp::WarpMode`'s
    /// index, and its amount, from 0 to 1. Grains ignore both.
    pub warp: usize,
    pub warp_amount: f32,
    pub level: f32,
    /// Whether it plays its grain cloud rather than its wavetable oscillator.
    pub granular: bool,
    /// Whether new grains start from the sample loaded into the slot, if
    /// there is one, rather than from its wavetable.
    pub from_sample: bool,
    /// What its grain cloud is set to.
    pub grains: GrainSettings,
}

/// What every sound source in a voice is set to.
#[derive(Clone, Copy)]
pub struct Sources {
    pub osc_a: Osc,
    pub osc_b: Osc,
    /// The sub oscillator's level: a sine an octave below the note.
    pub sub: f32,
    /// The noise's level: white noise, its own for each voice.
    pub noise: f32,
}

/// How every voice's mix is shaped: by filter 1, then the amp envelope.
#[derive(Clone, Copy)]
pub struct Shaping {
    pub filter: FilterSettings,
    pub envelope: Adsr,
}

impl Sources {
    /// Each source's gain in a voice: its own level times [`SOURCE_GAIN`],
    /// whatever the other levels are set to.
    fn gains(&self) -> [f32; 4] {
        [self.osc_a.level, self.osc_b.level, self.sub, self.noise].map(|level| level * SOURCE_GAIN)
    }
}

/// White noise from a 32-bit xorshift generator: the same every time from
/// the same seed, with no allocation and no system randomness. Its samples
/// are made at the sample rate, so nothing in it lies above the Nyquist
/// frequency to fold back.
#[derive(Clone, Copy)]
pub(crate) struct Noise(u32);

impl Noise {
    /// Voice `voice`'s noise. No two voices share a seed, and none is 0, from
    /// which xorshift never moves.
    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn seeded(voice: usize) -> Self {
        Self((voice as u32).wrapping_add(1).wrapping_mul(0x9E37_79B9))
    }

    /// The next sample, from -1 up to just under 1.
    #[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
    pub(crate) fn sample(&mut self) -> f32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        // The top 24 bits, as a signed fraction: exact in an `f32`.
        ((x as i32) >> 8) as f32 / (1 << 23) as f32
    }
}

impl Default for Noise {
    fn default() -> Self {
        Self::seeded(0)
    }
}

/// A sine wave an octave below the note.
#[derive(Clone, Copy, Default)]
struct Sub {
    /// Position in the cycle, from 0 up to 1, and its advance per sample.
    phase: f32,
    step: f32,
}

impl Sub {
    fn read(&self) -> f32 {
        (std::f32::consts::TAU * self.phase).sin()
    }

    fn advance(&mut self) {
        self.phase += self.step;
        // `floor` to the bit, without the library call: see
        // [`crate::oscillator::floor`].
        self.phase -= crate::oscillator::floor(self.phase);
    }
}

/// Which of several choices is playing (an oscillator's wavetable, or filter
/// 1's response), the one it took over from, and how much of that one is
/// still heard, falling from 1 to 0.
#[derive(Clone, Copy, Default)]
struct Fade {
    playing: usize,
    leaving: usize,
    leaving_share: f32,
}

impl Fade {
    /// Moves towards playing the choice made. A crossfade under way finishes
    /// before the next one starts. `fade` is the crossfade's step per sample.
    fn follow(&mut self, choice: usize, heard: bool, fade: f32) {
        if !heard {
            // Nothing is heard yet, so there is nothing to fade from.
            self.playing = choice;
            self.leaving_share = 0.0;
        } else if self.leaving_share > 0.0 {
            self.leaving_share = (self.leaving_share - fade).max(0.0);
        } else if self.playing != choice {
            self.leaving = self.playing;
            self.playing = choice;
            self.leaving_share = 1.0;
        }
    }

    /// Where `position` is in the table, or tables, playing: the same for
    /// every voice, so found once a sample.
    fn places<'a>(&self, tables: &'a [Wavetable], position: f32) -> Places<'a> {
        let leaving_share = self.leaving_share;
        Places {
            playing: Oscillator::place_in(&tables[self.playing], position),
            leaving: (leaving_share > 0.0).then(|| Oscillator::place_in(&tables[self.leaving], position)),
            leaving_share,
        }
    }

    /// The table, or tables, playing, as grains read them.
    fn source<'a>(&self, tables: &'a [Wavetable]) -> Source<'a> {
        if self.leaving_share > 0.0 {
            Source::Wavetables {
                playing: &tables[self.playing],
                leaving: &tables[self.leaving],
                leaving_share: self.leaving_share,
            }
        } else {
            Source::Wavetable(&tables[self.playing])
        }
    }

    /// The filter's response, or responses, playing.
    fn pick(&self, responses: &Responses) -> f32 {
        let mut out = responses[self.playing];
        if self.leaving_share > 0.0 {
            out += (responses[self.leaving] - out) * self.leaving_share;
        }
        out
    }
}

/// Where a slot's oscillators read the table, or tables, playing this sample,
/// as [`Fade::places`] finds it: at the same place in each, whichever voice.
struct Places<'a> {
    playing: Place<'a>,
    /// The table it took over from, while it is still heard.
    leaving: Option<Place<'a>>,
    leaving_share: f32,
}

impl Places<'_> {
    /// `osc`'s wave now.
    fn read(&self, osc: &Oscillator) -> f32 {
        let mut wave = osc.read_placed(&self.playing);
        if let Some(leaving) = &self.leaving {
            wave += (osc.read_placed(leaving) - wave) * self.leaving_share;
        }
        wave
    }

    /// `osc`'s wave now as `warp` reads it, with `modulator` for FM: see
    /// [`Oscillator::read_warped`]. Off is [`Self::read`], to the bit.
    fn read_warped(&self, osc: &Oscillator, warp: &Warp, modulator: f32) -> f32 {
        let mut wave = osc.read_warped_placed(&self.playing, warp, modulator);
        if let Some(leaving) = &self.leaving {
            let leaving = osc.read_warped_placed(leaving, warp, modulator);
            wave += (leaving - wave) * self.leaving_share;
        }
        wave
    }
}

/// An oscillator slot's warp this sample: the mode playing at its amount, and
/// while the mode changes, the mode it took over from, which is still heard
/// `leaving_share` of the way, falling from 1 to 0.
struct Warping {
    playing: Warp,
    leaving: Warp,
    leaving_share: f32,
}

impl Warping {
    /// The warp a slot's [`Fade`] of warp modes plays, at `amount`, the mode
    /// playing worked out by `memo`.
    fn new(modes: &Fade, amount: f32, memo: &mut WarpMemo) -> Self {
        let leaving = if modes.leaving_share > 0.0 { Warp::new(modes.leaving, amount) } else { Warp::OFF };
        Self { playing: memo.warp(modes.playing, amount), leaving, leaving_share: modes.leaving_share }
    }

    /// Whether either mode heard is FM, so reads the other oscillator.
    fn is_fm(&self) -> bool {
        self.playing.is_fm() || (self.leaving_share > 0.0 && self.leaving.is_fm())
    }

    /// `osc`'s wave now, warped, at `places`, with `modulator` for FM. With
    /// Off alone playing, it is [`Places::read`], to the bit.
    fn read(&self, osc: &Oscillator, places: &Places<'_>, modulator: f32) -> f32 {
        let mut wave = places.read_warped(osc, &self.playing, modulator);
        if self.leaving_share > 0.0 {
            let leaving = places.read_warped(osc, &self.leaving, modulator);
            wave += (leaving - wave) * self.leaving_share;
        }
        wave
    }
}

/// The warp a slot's mode playing was at, last worked out, and the mode and
/// amount it was worked out for. [`Warp::new`] takes a power of 2, or a
/// logarithm, each time; while the mode and amount hold still, as they
/// mostly do, this hands back the same warp without working it out again.
#[derive(Clone, Copy)]
struct WarpMemo {
    mode: usize,
    /// The amount's bits, so a NaN amount matches itself.
    amount: u32,
    warp: Warp,
}

impl Default for WarpMemo {
    fn default() -> Self {
        Self { mode: 0, amount: 0.0_f32.to_bits(), warp: Warp::new(0, 0.0) }
    }
}

impl WarpMemo {
    /// What `Warp::new(mode, amount)` gives.
    fn warp(&mut self, mode: usize, amount: f32) -> Warp {
        if self.mode != mode || self.amount != amount.to_bits() {
            *self = Self { mode, amount: amount.to_bits(), warp: Warp::new(mode, amount) };
        }
        self.warp
    }
}

/// Filter 1's coefficients, last worked out, and the settings and sample rate
/// they were worked out for. [`Coefficients::new`] takes a tangent, a power
/// and a `tanh` each time; while the cutoff, resonance and drive hold still,
/// as they mostly do, this hands back the same coefficients without working
/// them out again.
#[derive(Clone, Copy, Default)]
struct FilterMemo {
    /// The cutoff's, resonance's, drive's and sample rate's bits, so a NaN
    /// matches itself; none before the first.
    key: Option<[u32; 4]>,
    coefficients: Option<Coefficients>,
}

impl FilterMemo {
    /// What `Coefficients::new(settings, sample_rate)` gives.
    fn coefficients(&mut self, settings: &FilterSettings, sample_rate: f32) -> Coefficients {
        let key = [settings.cutoff, settings.resonance, settings.drive, sample_rate].map(f32::to_bits);
        match self.coefficients {
            Some(coefficients) if self.key == Some(key) => coefficients,
            _ => {
                let coefficients = Coefficients::new(settings, sample_rate);
                *self = Self { key: Some(key), coefficients: Some(coefficients) };
                coefficients
            }
        }
    }
}

/// Moves `granular`, how much of an oscillator slot is its grain cloud, from
/// 0 (its wavetable oscillator alone) to 1 (its cloud alone), towards the
/// mode chosen, by `fade` a sample. With nothing heard, it goes there at once.
fn follow_mode(granular: &mut f32, mode: bool, heard: bool, fade: f32) {
    let target = if mode { 1.0 } else { 0.0 };
    *granular = if !heard {
        target
    } else if *granular < target {
        (*granular + fade).min(target)
    } else {
        (*granular - fade).max(target)
    };
}

/// The samples an oscillator slot's grains read: the one loaded last, and the
/// one it took over from, while grains that started on that one play out.
/// The audio thread swaps them, but never frees one: it hands each back to
/// the [`SampleBank`] instead (see [`Synth::take_samples`]).
#[derive(Default)]
struct SlotSamples {
    playing: Option<Arc<Sample>>,
    leaving: Option<Arc<Sample>>,
}

/// `sample` as grains read it. One with no frames, from a slot that was
/// emptied, is none.
fn sample_source(sample: Option<&Sample>) -> Option<Source<'_>> {
    sample.filter(|sample| !sample.samples().is_empty()).map(|sample| Source::Sample {
        samples: sample.samples(),
        root_step: sample.root_step(),
        id: sample.id(),
    })
}

/// Everything one slot's grains may read now: the table, or tables, playing,
/// and the slot's samples. New grains start from the sample loaded last if
/// the slot is set to, and there is one; otherwise from the table.
fn feed<'a>(slot: &Osc, tables: &Fade, wavetables: &'a [Wavetable], samples: &'a SlotSamples) -> Feed<'a> {
    let samples = [sample_source(samples.playing.as_deref()), sample_source(samples.leaving.as_deref())];
    Feed {
        table: Some(tables.source(wavetables)),
        samples,
        start_sample: (slot.from_sample && samples[0].is_some()).then_some(0),
    }
}

/// One oscillator slot's wave now: its wavetable oscillator `osc` reading the
/// table, or tables, playing, at `places`, as `warp` warps it, its grain cloud reading
/// `feed`, or both while one fades into the other. `granular` is how much of
/// it is the cloud. A part not heard is not played, so a cloud holds still
/// while its slot is a wavetable oscillator. `other` is the other slot's
/// plain wave, for FM: it is worked out only if FM is heard.
#[allow(clippy::too_many_arguments)]
fn slot_wave(
    slot: &Osc,
    granular: f32,
    places: &Places<'_>,
    warp: &Warping,
    other: impl FnOnce() -> f32,
    feed: &Feed<'_>,
    osc: &Oscillator,
    cloud: &mut GrainCloud,
    sample_rate: f32,
) -> f32 {
    let mut wave = 0.0;
    if granular < 1.0 {
        let modulator = if warp.is_fm() { other() } else { 0.0 };
        wave = warp.read(osc, places, modulator) * (1.0 - granular);
    }
    if granular > 0.0 {
        wave += cloud.next_from(feed, &slot.grains, sample_rate) * granular;
    }
    wave
}

/// What every voice is shaped by in one sample.
struct Shape {
    filter: Coefficients,
    response: Fade,
    envelope: Adsr,
    sample_rate: f32,
    /// How fast what a stolen voice was playing fades: its step per sample.
    steal_fade: f32,
}

/// One voice's sound.
#[derive(Clone, Copy, Default)]
struct Tone {
    osc_a: Oscillator,
    osc_b: Oscillator,
    /// Each slot's grains. Each scatters its grains its own way, from note to
    /// note: only a reset starts that again.
    cloud_a: GrainCloud,
    cloud_b: GrainCloud,
    sub: Sub,
    /// Runs on from note to note: only a reset starts it again.
    noise: Noise,
    filter: Svf,
    envelope: Envelope,
    /// The note's velocity, which the envelope is scaled by.
    velocity: f32,
    /// The last sample it made.
    last: f32,
    /// What is left of the note this one cut off, so a stolen or retriggered
    /// voice starts without a jump: the old note's last value, times a share
    /// falling in a straight line from 1 to exactly 0.
    residual: f32,
    residual_share: f32,
}

impl Tone {
    /// Starts a note.
    fn start(&mut self, hz: f32, velocity: f32, sample_rate: f32) {
        let residual = if self.is_silent() { 0.0 } else { self.last };
        let step = hz / sample_rate;
        let (mut cloud_a, mut cloud_b) = (self.cloud_a, self.cloud_b);
        cloud_a.start(step);
        cloud_b.start(step);
        *self = Self {
            osc_a: Oscillator::new(step),
            osc_b: Oscillator::new(step),
            cloud_a,
            cloud_b,
            sub: Sub { phase: 0.0, step: step / 2.0 },
            noise: self.noise,
            envelope: Envelope::started(),
            velocity,
            last: residual,
            residual,
            residual_share: if residual == 0.0 { 0.0 } else { 1.0 },
            ..Self::default()
        };
    }

    fn release(&mut self) {
        self.envelope.release();
    }

    fn is_silent(&self) -> bool {
        self.envelope.is_idle() && self.residual_share == 0.0
    }

    /// How loud the note is now, from 0 to its velocity.
    fn level(&self) -> f32 {
        self.envelope.level() * self.velocity
    }

    /// The next sample, from the voice's mixed sources there: through the
    /// filter, kept within twice full scale, then the envelope.
    fn tick(&mut self, wave: f32, shape: &Shape) -> f32 {
        let filtered = limit(shape.response.pick(&self.filter.process(wave, &shape.filter)));
        let level = self.envelope.next(&shape.envelope, shape.sample_rate) * self.velocity;
        // The residual fades at least as fast as the envelope rises, so the
        // two together never pass the larger of them.
        self.last = filtered * level + self.residual * self.residual_share;
        self.osc_a.advance();
        self.osc_b.advance();
        self.sub.advance();
        self.residual_share = (self.residual_share - shape.steal_fade).max(0.0);
        self.last
    }
}

pub struct Synth {
    sample_rate: f32,
    table: NoteVoiceTable,
    /// `tones[i]` sounds for `table.voices()[i]`.
    tones: [Tone; MAX_VOICES],
    /// `started[i]` is when voice `i`'s note started, as a count of the notes
    /// started so far. It only orders the voices by age, so it counts on
    /// through a reset.
    started: [u64; MAX_VOICES],
    starts: u64,
    /// The table's voices before the event being handled.
    before: Vec<NoteVoice>,
    /// Holds the one event being handled, in the form the table takes.
    event: NoteBuffer,
    wavetables: &'static [Wavetable],
    /// The wavetables Osc A and Osc B play.
    table_a: Fade,
    table_b: Fade,
    /// How much of Osc A and of Osc B is its grain cloud: see `follow_mode`.
    granular_a: f32,
    granular_b: f32,
    /// The warp modes Osc A and Osc B play, as `crate::warp::WarpMode`'s
    /// index.
    warp_a: Fade,
    warp_b: Fade,
    /// The warps Osc A's and Osc B's modes playing were at, last worked out.
    warp_memo: [WarpMemo; SLOTS],
    /// Filter 1's coefficients, last worked out.
    filter_memo: FilterMemo,
    /// Whether Osc A's and Osc B's grain clouds were played last sample:
    /// their slot granular, or fading to or from that, and not turned all
    /// the way down. For the faceplate's grain screen.
    reading: [bool; SLOTS],
    /// The samples loaded into Osc A and Osc B.
    samples: [SlotSamples; SLOTS],
    /// Filter 1's response every voice plays.
    response: Fade,
    /// The amp envelope's attack and release, in seconds, as last set.
    attack: f32,
    release: f32,
}

/// Silent voices, each with its own noise and its own scatter of grains in
/// each slot.
fn fresh_tones() -> [Tone; MAX_VOICES] {
    std::array::from_fn(|voice| Tone {
        noise: Noise::seeded(voice),
        cloud_a: GrainCloud::new(MAX_VOICES + 2 * voice),
        cloud_b: GrainCloud::new(MAX_VOICES + 2 * voice + 1),
        ..Tone::default()
    })
}

impl Synth {
    /// With the amp envelope's `attack` and `release`, in seconds, as set.
    /// The first one made also builds the factory wavetables.
    #[must_use]
    pub fn new(sample_rate: f32, attack: f32, release: f32) -> Self {
        let table = NoteVoiceTable::new(MAX_VOICES);
        let before = table.voices().to_vec();
        Self {
            sample_rate,
            table,
            tones: fresh_tones(),
            started: [0; MAX_VOICES],
            starts: 0,
            before,
            event: NoteBuffer::with_capacity(MAX_VOICES),
            wavetables: factory_tables(),
            table_a: Fade::default(),
            table_b: Fade::default(),
            granular_a: 0.0,
            granular_b: 0.0,
            warp_a: Fade::default(),
            warp_b: Fade::default(),
            warp_memo: [WarpMemo::default(); SLOTS],
            filter_memo: FilterMemo::default(),
            reading: [false; SLOTS],
            samples: Default::default(),
            response: Fade::default(),
            attack,
            release,
        }
    }

    /// Starts with the samples last loaded into `bank`'s slots. Not for the
    /// audio thread: it locks.
    pub fn start_samples(&mut self, bank: &SampleBank) {
        for (i, slot) in self.samples.iter_mut().enumerate() {
            *slot = SlotSamples { playing: bank.start_engine(i), leaving: None };
        }
    }

    /// Takes in each slot's newly loaded sample from `bank`, if there is one,
    /// and hands back to `bank` the one before, once no grain reads it.
    /// Grains that started on it play out on it, so a load never cuts a grain
    /// off. A new sample waits while the one before it still plays out.
    /// Never locks, waits, allocates or frees: for the start of each block.
    pub fn take_samples(&mut self, bank: &SampleBank) {
        for (i, slot) in self.samples.iter_mut().enumerate() {
            if let Some(leaving) = slot.leaving.take() {
                // A cloud is read only while its voice sounds and its slot is
                // granular, or fading to or from that: a silent voice starts
                // its cloud again with its next note.
                let granular = [self.granular_a, self.granular_b][i] > 0.0;
                let read = granular
                    && self.tones.iter().any(|tone| {
                        !tone.is_silent() && [&tone.cloud_a, &tone.cloud_b][i].reads_sample(leaving.id())
                    });
                slot.leaving = if read { Some(leaving) } else { bank.retire(i, leaving).err() };
            }
            if slot.leaving.is_none()
                && let Some(new) = bank.take_pending(i)
            {
                slot.leaving = slot.playing.replace(new);
            }
        }
    }

    /// Silences every voice at once, and starts each voice's noise again,
    /// with the amp envelope's `attack` and `release` as set. Allocates
    /// nothing: a CLAP host may call this on the audio thread.
    pub fn reset(&mut self, sample_rate: f32, attack: f32, release: f32) {
        self.sample_rate = sample_rate;
        self.attack = attack;
        self.release = release;
        self.tones = fresh_tones();
        self.reading = [false; SLOTS];
        self.table.mark_all_silent(0);
        // A reset kills the voices for the host too: it needs no NOTE_END.
        self.event.clear();
        self.table.flush_ends(&mut self.event);
    }

    /// Samples from a note's release to silence, at most, with the release
    /// as last set.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn release_samples(&self) -> u32 {
        envelope::samples(self.release, self.sample_rate).ceil() as u32
    }

    /// The fade-out step per sample of what a stolen voice was playing: no
    /// slower than the attack of the note taking over.
    fn steal_fade(&self) -> f32 {
        let attack = 1.0 / envelope::samples(self.attack, self.sample_rate);
        attack.max(1.0 / (STEAL_FADE_SECONDS * self.sample_rate))
    }

    /// The voice a new note has to steal: the oldest released one, or with
    /// none released, the oldest held one. `None` if the note needs no steal:
    /// a voice is free, or is already playing this note id.
    fn voice_to_steal(&self, note_id: i32) -> Option<usize> {
        let voices = self.table.voices();
        let retriggers = |voice: &NoteVoice| note_id >= 0 && voice.note_id == note_id;
        if voices.iter().any(|voice| !voice.is_occupied() || retriggers(voice)) {
            return None;
        }
        (0..MAX_VOICES).min_by_key(|&i| (voices[i].is_gated(), self.started[i]))
    }

    /// Applies one note event, pushing any `NOTE_END` it causes to `ends`.
    /// Note expressions and per-note modulation are ignored for now.
    pub fn handle(&mut self, mut event: NoteEvent, ends: &mut NoteBuffer) {
        match &mut event.kind {
            // Not `clamp`, which would let a NaN through.
            NoteEventKind::On { velocity } => {
                *velocity = if *velocity > 0.0 { velocity.min(1.0) } else { 0.0 };
            }
            NoteEventKind::Off { .. } | NoteEventKind::Choke | NoteEventKind::End => {}
            _ => return,
        }
        let is_on = matches!(event.kind, NoteEventKind::On { .. });

        // Left to itself, a full table steals by slot, not by age. Ending the
        // chosen voice first leaves the table one free slot to put the note
        // in. Its tone still fades out: see `Tone::residual`.
        if is_on && let Some(i) = self.voice_to_steal(event.note_id) {
            self.table.mark_silent(i, event.sample_offset);
        }
        self.before.copy_from_slice(self.table.voices());
        self.event.clear();
        self.event.push(event);
        self.table.apply(&self.event);

        for (i, tone) in self.tones.iter_mut().enumerate() {
            let voice = self.table.voices()[i];
            // The table does not say which voice a note-on went to: it is the
            // one that changed, or the one already playing that note id.
            let retriggered = event.note_id >= 0 && voice.note_id == event.note_id;
            if is_on && voice.is_gated() && (retriggered || voice != self.before[i]) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let key = voice.key.clamp(0, 127) as u8;
                tone.start(midi_note_to_freq(key), voice.velocity, self.sample_rate);
                self.starts += 1;
                self.started[i] = self.starts;
            } else if !voice.is_gated() {
                tone.release();
                if tone.is_silent() {
                    self.table.mark_silent(i, event.sample_offset);
                }
            }
        }
        // Flushed per event: the table's own queue has room for one end per
        // voice, and would allocate past that.
        self.table.flush_ends(ends);
    }

    /// The next sample. A voice that has finished its release gives up its
    /// slot and pushes a `NOTE_END` at `sample_offset` to `ends`.
    pub fn tick(&mut self, sample_offset: u32, sources: &Sources, shaping: &Shaping, ends: &mut NoteBuffer) -> f32 {
        self.attack = shaping.envelope.attack;
        self.release = shaping.envelope.release;
        let fade = 1.0 / (TABLE_FADE_SECONDS * self.sample_rate);
        let heard = self.tones.iter().any(|tone| tone.level() != 0.0);
        self.table_a.follow(sources.osc_a.table, heard, fade);
        self.table_b.follow(sources.osc_b.table, heard, fade);
        let mode_fade = 1.0 / (MODE_FADE_SECONDS * self.sample_rate);
        follow_mode(&mut self.granular_a, sources.osc_a.granular, heard, mode_fade);
        follow_mode(&mut self.granular_b, sources.osc_b.granular, heard, mode_fade);
        let warp_fade = 1.0 / (WARP_FADE_SECONDS * self.sample_rate);
        self.warp_a.follow(sources.osc_a.warp.min(WARP_MODES - 1), heard, warp_fade);
        self.warp_b.follow(sources.osc_b.warp.min(WARP_MODES - 1), heard, warp_fade);
        let [memo_a, memo_b] = &mut self.warp_memo;
        let warp_a = Warping::new(&self.warp_a, sources.osc_a.warp_amount, memo_a);
        let warp_b = Warping::new(&self.warp_b, sources.osc_b.warp_amount, memo_b);
        let response = shaping.filter.response.min(RESPONSES - 1);
        self.response.follow(response, heard, 1.0 / (FILTER_FADE_SECONDS * self.sample_rate));
        let shape = Shape {
            filter: self.filter_memo.coefficients(&shaping.filter, self.sample_rate),
            response: self.response,
            envelope: shaping.envelope,
            sample_rate: self.sample_rate,
            steal_fade: self.steal_fade(),
        };
        let [osc_a, osc_b, sub, noise] = sources.gains();
        self.reading = [osc_a != 0.0 && self.granular_a > 0.0, osc_b != 0.0 && self.granular_b > 0.0];
        let feed_a = feed(&sources.osc_a, &self.table_a, self.wavetables, &self.samples[0]);
        let feed_b = feed(&sources.osc_b, &self.table_b, self.wavetables, &self.samples[1]);
        let places_a = self.table_a.places(self.wavetables, sources.osc_a.position);
        let places_b = self.table_b.places(self.wavetables, sources.osc_b.position);
        let mut mix = 0.0;
        for (i, tone) in self.tones.iter_mut().enumerate() {
            if tone.is_silent() {
                continue;
            }
            // A source turned all the way down is not read at all. FM reads
            // the other slot's plain wavetable wave, whatever its level or
            // mode, and never its warped wave, so the two never feed back.
            let mut wave = 0.0;
            if osc_a != 0.0 {
                let (slot, granular) = (&sources.osc_a, self.granular_a);
                let other = || places_b.read(&tone.osc_b);
                let (osc, cloud) = (&tone.osc_a, &mut tone.cloud_a);
                let sample_rate = self.sample_rate;
                wave += slot_wave(slot, granular, &places_a, &warp_a, other, &feed_a, osc, cloud, sample_rate) * osc_a;
            }
            if osc_b != 0.0 {
                let (slot, granular) = (&sources.osc_b, self.granular_b);
                let other = || places_a.read(&tone.osc_a);
                let (osc, cloud) = (&tone.osc_b, &mut tone.cloud_b);
                let sample_rate = self.sample_rate;
                wave += slot_wave(slot, granular, &places_b, &warp_b, other, &feed_b, osc, cloud, sample_rate) * osc_b;
            }
            if sub != 0.0 {
                wave += tone.sub.read() * sub;
            }
            // The noise runs on even when it is not heard, so what it plays
            // depends only on how long the voice has sounded.
            let white = tone.noise.sample();
            if noise != 0.0 {
                wave += white * noise;
            }
            mix += tone.tick(wave, &shape);
            if tone.is_silent() && !self.table.voices()[i].is_gated() {
                self.table.mark_silent(i, sample_offset);
            }
        }
        self.table.flush_ends(ends);
        mix * VOICE_GAIN
    }

    /// Hands the faceplate's grain screen what each slot's grains are doing
    /// (`crate::grain_view`): every grain sounding, newest note first, and
    /// where the newest note's read head is. `grains` is what each slot's
    /// cloud is set to, and `from_sample` whether its new grains start from
    /// its sample, as for [`Osc`]. For the end of each block: it reads the
    /// voices and changes nothing, and never locks, waits or allocates.
    pub fn publish_grains(&self, view: &GrainView, grains: [&GrainSettings; SLOTS], from_sample: [bool; SLOTS]) {
        // The voices, newest note first.
        let mut order: [usize; MAX_VOICES] = std::array::from_fn(|i| i);
        order.sort_unstable_by_key(|&i| std::cmp::Reverse(self.started[i]));
        for slot in 0..SLOTS {
            let mut picture = GrainPicture::EMPTY;
            if self.reading[slot] {
                let tables = if slot == 0 { &self.table_a } else { &self.table_b };
                let frames = self.wavetables[tables.playing].frames();
                let samples = &self.samples[slot];
                let held = [samples.playing.as_deref(), samples.leaving.as_deref()];
                let sample_len =
                    |id: u32| held.into_iter().flatten().find(|sample| sample.id() == id).map(|s| s.samples().len());
                // As `feed` finds it: the sample new grains start from, if any.
                let start = held[0].map(|sample| sample.samples().len()).filter(|&len| from_sample[slot] && len > 0);
                for &voice in &order {
                    let tone = &self.tones[voice];
                    if tone.is_silent() {
                        continue;
                    }
                    let cloud = if slot == 0 { &tone.cloud_a } else { &tone.cloud_b };
                    if picture.head.is_none() {
                        picture.head = Some(cloud.head(grains[slot].position, frames, start));
                    }
                    cloud.glimpse(frames, &sample_len, |i, glimpse| picture.push(voice, i, glimpse));
                }
            }
            view.publish(slot, &picture);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::harmonic_levels;

    /// Each voice's noise, straight from the generator: within full scale,
    /// spread evenly from -1 to 1 (so its RMS is 1 / sqrt(3)), and white: as
    /// strong in every quarter of the spectrum.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_noise_is_white_and_within_full_scale() {
        for voice in 0..MAX_VOICES {
            let mut noise = Noise::seeded(voice);
            let x: Vec<f32> = (0..16_384).map(|_| noise.sample()).collect();
            assert!(x.iter().all(|s| (-1.0..1.0).contains(s)), "voice {voice}: noise past full scale");
            let rms = (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt();
            let level = rms * 3f32.sqrt();
            assert!((level - 1.0).abs() < 0.05, "voice {voice}: the noise is at {level} of full level");

            let bins = harmonic_levels(&x);
            let quarters: Vec<f32> =
                bins[1..].chunks(2_048).map(|bins| bins.iter().map(|b| b * b).sum::<f32>()).collect();
            let mean = quarters.iter().sum::<f32>() / 4.0;
            for (nth, power) in quarters.iter().enumerate() {
                assert!(
                    (power / mean - 1.0).abs() < 0.15,
                    "voice {voice}: quarter {nth} of the spectrum: {power}, mean {mean}"
                );
            }
        }
    }
}
