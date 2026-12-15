//! Notes in, sound out: 16 voices, each mixing two oscillator slots (Osc A
//! and Osc B), a sub oscillator and noise, then shaping the mix with filter 1,
//! filter 2 (after filter 1 or beside it, or not at all) and the amp
//! envelope. Each slot plays its wavetable, either as a wavetable oscillator,
//! warped or not (`crate::warp`), or as a cloud of grains read from the table
//! or from a sample loaded into the slot (`crate::sample`). The wavetable is
//! one of the factory tables, or one imported into the slot from a WAV file
//! (`crate::table_import`), as its Table Source says.
//!
//! Each slot's wavetable oscillator can play in unison: 1 to [`MAX_UNISON`]
//! copies of itself in each note, detuned and spread across the stereo field
//! by fixed curves of how many there are (see [`Unison`]). The copies are
//! inside the note, not notes of their own: the 16 voices, and which one a
//! new note steals, are the same at any unison. At one copy, the default, a
//! voice plays exactly what it did before there was unison, the same on both
//! sides. Grains ignore the unison, as they ignore the warp.
//!
//! A slot warped by Spectral reads, in each voice, a cycle of the voice's own,
//! made from the table's spectra with its harmonics moved (`crate::spectral`),
//! and remade, and crossfaded to, at most every 10 ms while what it is made
//! from changes. Each voice keeps two such cycles for each slot, allocated
//! with the voices. Its unison copies all read the voice's cycles.
//!
//! Notes share the voices as the [`VoiceMode`] says: in Poly, the default,
//! each note has a voice of its own; in Mono and Legato one note sounds at a
//! time, the newest held, in one voice, and letting it go goes back to the
//! newest note still held. Mono starts the envelope again for each note it
//! moves to; Legato only changes the pitch while a note is held, so a phrase
//! of overlapping notes is one envelope. The one voice plays its slots'
//! unison as any voice does.
//!
//! Filter 2, a ladder-style low pass (`crate::filter`), starts out of the
//! signal path: off, a voice runs exactly the code it ran before there was a
//! filter 2, so every earlier sound is unchanged to the bit. Turning it on,
//! off or to the other routing under a sounding note crossfades, as filter
//! 1's type does.
//!
//! The mod matrix (`crate::mod_matrix`) moves what each voice plays with:
//! each voice follows its own offsets, and plays with its own copy of the
//! settings every voice shares, moved by them, with filter coefficients and
//! warps worked out for it alone. A voice the matrix moves nothing in plays
//! with the shared settings, exactly as before there was a matrix. The LFOs'
//! rates and depths are shared, so they are moved once, for every voice.
//!
//! AURA's [`NoteVoiceTable`] keeps which note owns which voice and reports
//! `NOTE_END`; [`Synth`] picks the voice to steal when all are taken; a
//! [`Tone`] per slot makes the sound. Everything is sized in [`Synth::new`],
//! so playing allocates nothing.

use std::ops::Index;
use std::sync::Arc;

use aura::midi::midi_note_to_freq;
use aura::prelude::*;

use crate::effects::Effects;
use crate::envelope::{self, Adsr, Envelope};
use crate::factory_tables::factory_tables;
use crate::filter::{
    limit, Coefficients, Filter2Settings, FilterSettings, Ladder, LadderCoefficients, Svf, VoiceCoefficients,
    RESPONSES,
};
use crate::grain_view::{GrainPicture, GrainView};
use crate::granular::{Feed, GrainCloud, GrainSettings, Source};
use crate::mod_matrix::{
    self, ModDestination, Offsets, Routes, DESTINATIONS, MOD_CONTROL_SAMPLES, MOD_GLIDE_SECONDS, TARGETS,
};
use crate::modulation::{self, ModSettings, NoteSources, Shared, SOURCES};
use crate::oscillator::{Oscillator, Place};
use crate::sample::{Sample, SampleBank, SLOTS};
use crate::spectral::{self, Cycles, Recipe, Resynth};
use crate::table_import::{Imported, TableBank};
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
/// The crossfade when filter 1's type changes under a sounding note, and
/// when filter 2 is turned on or off or to the other routing.
pub const FILTER_FADE_SECONDS: f32 = 0.020;
/// The crossfade when an oscillator slot changes mode under a sounding note.
pub const MODE_FADE_SECONDS: f32 = 0.020;
/// The crossfade when an oscillator's warp mode changes under a sounding note.
pub const WARP_FADE_SECONDS: f32 = 0.020;
/// The most copies of its wavetable oscillator a slot plays in each note.
pub const MAX_UNISON: usize = 8;
/// How long the gain of each unison copy takes, at most, to move to where a
/// change of the unison under a sounding note puts it.
pub const UNISON_FADE_SECONDS: f32 = 0.020;
/// By how many copies play, from 0: how far, in cents, the flattest copy is
/// tuned below the note and the sharpest above it. The copies between are
/// spread evenly, so two copies are 12 cents apart and eight 48 cents from
/// end to end.
pub const UNISON_DETUNE_CENTS: [f32; MAX_UNISON + 1] = [0.0, 0.0, 6.0, 9.0, 12.0, 15.0, 18.0, 21.0, 24.0];
/// By how many copies play, from 0: how far the flattest copy is panned to
/// the left and the sharpest to the right, as a share of the way to hard left
/// and hard right. The copies between are spread evenly.
pub const UNISON_SPREAD: [f32; MAX_UNISON + 1] = [0.0, 0.0, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
/// Where in its cycle each copy starts a note: copy 0 at the start, as the
/// one oscillator always has, and each after it the golden ratio's fraction
/// of a cycle on from the one before, so no two start a note together.
const UNISON_START_PHASES: [f32; MAX_UNISON] =
    [0.0, 0.618_034, 0.236_068, 0.854_102, 0.472_136, 0.090_170, 0.708_204, 0.326_238];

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

/// How notes share the voices. The Voice Mode parameter lists them in this
/// order, and saved projects depend on the names and the order: new ones go
/// at the end.
#[derive(Debug, ParamEnum)]
pub enum VoiceMode {
    /// Each note in a voice of its own, up to [`MAX_VOICES`] at once.
    Poly,
    /// One note at a time, the newest held; each note it moves to starts
    /// the envelope again.
    Mono,
    /// One note at a time, the newest held; a note played, or gone back to,
    /// while another is held only changes the pitch, so the envelope runs on.
    Legato,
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

/// Which table an oscillator slot plays. Osc A's and Osc B's Table Source
/// parameters list them in this order, and saved projects depend on the
/// names and the order: new ones go at the end.
#[derive(Debug, ParamEnum)]
pub enum TableSource {
    /// The factory table its Table parameter picks.
    Factory,
    /// The table imported into the slot from a WAV file, or the factory
    /// table while there is none.
    Imported,
}

/// What an oscillator slot's parameters are set to.
#[derive(Clone, Copy)]
pub struct Osc {
    /// Which of the [`factory_tables`] it plays.
    pub table: usize,
    /// Whether it plays the table imported into the slot, if there is one,
    /// rather than its factory table.
    pub imported: bool,
    /// From 0, the table's first frame, to 1, its last. The wavetable
    /// oscillator's place in the table; grains have their own.
    pub position: f32,
    /// The wavetable oscillator's warp mode, as `crate::warp::WarpMode`'s
    /// index, and its amount, from 0 to 1. Grains ignore both.
    pub warp: usize,
    pub warp_amount: f32,
    /// How many copies of its wavetable oscillator each note plays, from 1 to
    /// [`MAX_UNISON`]; outside that, the nearest. Grains ignore it.
    pub unison: usize,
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

/// How every voice's mix is shaped: by filter 1 and filter 2, then the amp
/// envelope; what the modulation sources (`crate::modulation`) are set to;
/// and what the mod matrix routes them to (`crate::mod_matrix`).
#[derive(Clone, Copy)]
pub struct Shaping {
    pub filter: FilterSettings,
    pub filter_2: Filter2Settings,
    pub envelope: Adsr,
    pub modulation: ModSettings,
    pub routes: Routes,
}

/// What one voice plays with: the settings every voice shares, or a copy of
/// them that the mod matrix moved in that voice.
#[derive(Clone, Copy)]
struct VoiceSettings {
    sources: Sources,
    filter: FilterSettings,
    filter_2: Filter2Settings,
    envelope: Adsr,
    envelope_2: Adsr,
    envelope_3: Adsr,
}

impl VoiceSettings {
    /// The value `destination` moves, in the engine's units; `None` for
    /// None, and for the destinations every voice shares, the LFOs' rates
    /// and depths.
    fn field(&mut self, destination: ModDestination) -> Option<&mut f32> {
        use ModDestination as D;
        Some(match destination {
            D::OscAPosition => &mut self.sources.osc_a.position,
            D::OscAWarpAmount => &mut self.sources.osc_a.warp_amount,
            D::OscALevel => &mut self.sources.osc_a.level,
            D::OscBPosition => &mut self.sources.osc_b.position,
            D::OscBWarpAmount => &mut self.sources.osc_b.warp_amount,
            D::OscBLevel => &mut self.sources.osc_b.level,
            D::GrainASize => &mut self.sources.osc_a.grains.size,
            D::GrainADensity => &mut self.sources.osc_a.grains.density,
            D::GrainAPosition => &mut self.sources.osc_a.grains.position,
            D::GrainASpray => &mut self.sources.osc_a.grains.spray,
            D::GrainAFrameSpray => &mut self.sources.osc_a.grains.frame_spray,
            D::GrainAPitch => &mut self.sources.osc_a.grains.transpose,
            D::GrainAScatter => &mut self.sources.osc_a.grains.scatter,
            D::GrainBSize => &mut self.sources.osc_b.grains.size,
            D::GrainBDensity => &mut self.sources.osc_b.grains.density,
            D::GrainBPosition => &mut self.sources.osc_b.grains.position,
            D::GrainBSpray => &mut self.sources.osc_b.grains.spray,
            D::GrainBFrameSpray => &mut self.sources.osc_b.grains.frame_spray,
            D::GrainBPitch => &mut self.sources.osc_b.grains.transpose,
            D::GrainBScatter => &mut self.sources.osc_b.grains.scatter,
            D::Filter1Cutoff => &mut self.filter.cutoff,
            D::Filter1Resonance => &mut self.filter.resonance,
            D::Filter1Drive => &mut self.filter.drive,
            D::Filter2Cutoff => &mut self.filter_2.cutoff,
            D::Filter2Resonance => &mut self.filter_2.resonance,
            D::Filter2Drive => &mut self.filter_2.drive,
            D::SubLevel => &mut self.sources.sub,
            D::NoiseLevel => &mut self.sources.noise,
            D::AmpAttack => &mut self.envelope.attack,
            D::AmpDecay => &mut self.envelope.decay,
            D::AmpSustain => &mut self.envelope.sustain,
            D::AmpRelease => &mut self.envelope.release,
            D::Env2Attack => &mut self.envelope_2.attack,
            D::Env2Decay => &mut self.envelope_2.decay,
            D::Env2Sustain => &mut self.envelope_2.sustain,
            D::Env2Release => &mut self.envelope_2.release,
            D::Env3Attack => &mut self.envelope_3.attack,
            D::Env3Decay => &mut self.envelope_3.decay,
            D::Env3Sustain => &mut self.envelope_3.sustain,
            D::Env3Release => &mut self.envelope_3.release,
            D::None
            | D::Lfo1Rate
            | D::Lfo1Depth
            | D::Lfo2Rate
            | D::Lfo2Depth
            | D::Lfo3Rate
            | D::Lfo3Depth => return None,
        })
    }

    /// The value `destination` moves, as for [`Self::field`].
    fn get(&self, destination: ModDestination) -> Option<f32> {
        let mut copy = *self;
        copy.field(destination).map(|value| *value)
    }

    /// These settings, each destination `offsets` moves moved by its offset,
    /// `normalized` being where each lies along its range before.
    fn moved(&self, offsets: &Offsets, normalized: &[f32; DESTINATIONS]) -> Self {
        let mut moved = *self;
        for d in mod_matrix::each(offsets.live()) {
            if let Some(value) = moved.field(ModDestination::at(d)) {
                *value = mod_matrix::moved(*value, normalized[d], offsets.get(d), TARGETS[d].taper);
            }
        }
        moved
    }
}

/// `modulation`'s LFO rates and depths, each moved by its offset in the
/// shared `offsets`.
fn move_lfos(modulation: &mut ModSettings, offsets: &Offsets) {
    use ModDestination as D;
    for d in mod_matrix::each(offsets.live()) {
        let [lfo_1, lfo_2, lfo_3] = &mut modulation.lfos;
        let value = match ModDestination::at(d) {
            D::Lfo1Rate => &mut lfo_1.rate,
            D::Lfo1Depth => &mut lfo_1.depth,
            D::Lfo2Rate => &mut lfo_2.rate,
            D::Lfo2Depth => &mut lfo_2.depth,
            D::Lfo3Rate => &mut lfo_3.rate,
            D::Lfo3Depth => &mut lfo_3.depth,
            _ => continue,
        };
        let taper = TARGETS[d].taper;
        *value = mod_matrix::moved(*value, taper.normalize(*value), offsets.get(d), taper);
    }
}

/// Where each destination in `mask` lies along its range in `base`, by its
/// index in [`TARGETS`]; 0 for the rest.
fn normalize(base: &VoiceSettings, mask: u128) -> [f32; DESTINATIONS] {
    let mut normalized = [0.0; DESTINATIONS];
    for d in mod_matrix::each(mask) {
        if let Some(value) = base.get(ModDestination::at(d)) {
            normalized[d] = TARGETS[d].taper.normalize(value);
        }
    }
    normalized
}

/// The values the mod matrix moves in one voice, each going linearly from
/// where it was last aimed to where it is aimed now, by the same step each
/// sample, so it never steps.
#[derive(Clone, Copy)]
struct Glides {
    /// Each destination's value now, and its step each sample, by its index
    /// in [`TARGETS`].
    now: [f32; DESTINATIONS],
    step: [f32; DESTINATIONS],
    /// The destinations it holds, by bit: those moved when last aimed, and
    /// those going back to where they are not moved.
    held: u128,
    /// The destinations moved when last aimed.
    moved: u128,
}

// By hand: std has no `Default` for arrays longer than 32.
impl Default for Glides {
    fn default() -> Self {
        Self { now: [0.0; DESTINATIONS], step: [0.0; DESTINATIONS], held: 0, moved: 0 }
    }
}

impl Glides {
    /// Aims each destination `moved` now, or moved when last aimed, at its
    /// value in `to`, `samples` from now: from where it is; from its value in
    /// `from` if it was not held; or there at once if `at_once`. A
    /// destination moved neither now nor when last aimed is let go: it has
    /// come back to `from`'s value.
    fn aim(&mut self, moved: u128, from: &VoiceSettings, to: &VoiceSettings, samples: f32, at_once: bool) {
        let held = if at_once { moved } else { moved | self.moved };
        for d in mod_matrix::each(held) {
            let destination = ModDestination::at(d);
            let Some(target) = to.get(destination) else { continue };
            if at_once {
                self.now[d] = target;
            } else if self.held & mod_matrix::bit(d) == 0 {
                self.now[d] = from.get(destination).unwrap_or(target);
            }
            self.step[d] = if at_once { 0.0 } else { (target - self.now[d]) / samples };
        }
        self.held = held;
        self.moved = moved;
    }

    /// `base`, each destination held at its value now.
    fn settings(&self, base: &VoiceSettings) -> VoiceSettings {
        let mut settings = *base;
        for d in mod_matrix::each(self.held) {
            if let Some(value) = settings.field(ModDestination::at(d)) {
                *value = self.now[d];
            }
        }
        settings
    }

    /// One sample on.
    fn advance(&mut self) {
        for d in mod_matrix::each(self.held) {
            self.now[d] += self.step[d];
        }
    }
}

/// What the mod matrix keeps for one voice between samples: its moved values
/// and filter coefficients, worked out every [`MOD_CONTROL_SAMPLES`] samples
/// and gone between linearly, and its warps.
#[derive(Clone, Copy, Default)]
struct VoiceMods {
    glides: Glides,
    coefficients: VoiceCoefficients,
    warps: [WarpMemo; SLOTS],
}

impl VoiceMods {
    /// Aims the voice's values at `to`, with the destinations its offsets
    /// move now `moved`, [`MOD_CONTROL_SAMPLES`] samples from now: from
    /// `from`, the unmoved settings, for what was not moved before; at once
    /// for a note's first sample.
    fn aim(&mut self, moved: u128, from: &VoiceSettings, to: &VoiceSettings, sample_rate: f32, at_once: bool) {
        #[allow(clippy::cast_precision_loss)]
        let samples = MOD_CONTROL_SAMPLES as f32;
        self.glides.aim(moved, from, to, samples, at_once);
        let held = self.glides.held;
        self.coefficients.aim(
            [held & FILTER_1 != 0, held & FILTER_2 != 0],
            (&from.filter, &from.filter_2),
            (&to.filter, &to.filter_2),
            sample_rate,
            samples,
            at_once,
        );
    }

    /// One sample on.
    fn advance(&mut self) {
        self.glides.advance();
        self.coefficients.advance();
    }

    /// Nothing moved any more: the next aim starts from the unmoved
    /// settings.
    fn release(&mut self) {
        if self.glides.held != 0 || self.glides.moved != 0 {
            self.glides.held = 0;
            self.glides.moved = 0;
            self.coefficients.release();
        }
    }
}

/// The destinations, by bit, that each slot's position, warp amount, filter
/// 1 and filter 2 are moved by: each worked out again for a voice only while
/// one of its own is moved.
const POSITION: [u128; SLOTS] = [ModDestination::OscAPosition.bit(), ModDestination::OscBPosition.bit()];
const WARP_AMOUNT: [u128; SLOTS] = [ModDestination::OscAWarpAmount.bit(), ModDestination::OscBWarpAmount.bit()];
const FILTER_1: u128 =
    ModDestination::Filter1Cutoff.bit() | ModDestination::Filter1Resonance.bit() | ModDestination::Filter1Drive.bit();
const FILTER_2: u128 =
    ModDestination::Filter2Cutoff.bit() | ModDestination::Filter2Resonance.bit() | ModDestination::Filter2Drive.bit();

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
    fn places<'a>(&self, tables: Tables<'a>, position: f32) -> Places<'a> {
        let leaving_share = self.leaving_share;
        Places {
            playing: Oscillator::place_in(tables.get(self.playing), position),
            leaving: (leaving_share > 0.0).then(|| Oscillator::place_in(tables.get(self.leaving), position)),
            leaving_share,
        }
    }

    /// The table, or tables, playing, as grains read them.
    fn source<'a>(&self, tables: Tables<'a>) -> Source<'a> {
        if self.leaving_share > 0.0 {
            Source::Wavetables {
                playing: tables.get(self.playing),
                leaving: tables.get(self.leaving),
                leaving_share: self.leaving_share,
            }
        } else {
            Source::Wavetable(tables.get(self.playing))
        }
    }

    /// Whether `table` is heard: playing, or still fading out.
    fn reads(&self, table: usize) -> bool {
        self.playing == table || (self.leaving_share > 0.0 && self.leaving == table)
    }

    /// The filter's response, or responses, playing.
    fn pick<const N: usize>(&self, responses: &[f32; N]) -> f32 {
        let mut out = responses[self.playing];
        if self.leaving_share > 0.0 {
            out += (responses[self.leaving] - out) * self.leaving_share;
        }
        out
    }

    /// Whether `choice` alone plays, with nothing fading.
    fn is_only(&self, choice: usize) -> bool {
        self.playing == choice && self.leaving_share == 0.0
    }
}

/// The tables an oscillator slot can play, by the index its [`Fade`] of
/// tables holds: the [`factory_tables`], in their order, then two places for
/// each slot's imported tables, Osc A's then Osc B's (see [`SlotImports`]).
#[derive(Clone, Copy)]
struct Tables<'a> {
    factory: &'a [Wavetable],
    imports: &'a [SlotImports; SLOTS],
}

impl<'a> Tables<'a> {
    /// The table at `index`. A place that holds no table, which no slot
    /// chooses, gives the first factory table, so a read is never out of
    /// bounds.
    #[inline]
    fn get(self, index: usize) -> &'a Wavetable {
        let factory = self.factory;
        match index.checked_sub(factory.len()) {
            None => &factory[index],
            Some(at) => self
                .imports
                .get(at / 2)
                .and_then(|slot| slot.held[at % 2].as_deref())
                .and_then(Imported::table)
                .unwrap_or(&factory[0]),
        }
    }
}

impl Index<usize> for Tables<'_> {
    type Output = Wavetable;

    #[inline]
    fn index(&self, index: usize) -> &Wavetable {
        self.get(index)
    }
}

/// The tables imported into one oscillator slot, as the audio thread holds
/// them: the slot's own, and the one before while it may still be heard. Two
/// places, so that a new table fades in, as any change of table does, while
/// the one before fades out. The audio thread swaps them, but never frees
/// one: it hands each back to the [`TableBank`] instead (see
/// [`Synth::take_tables`]).
#[derive(Default)]
struct SlotImports {
    held: [Option<Arc<Imported>>; 2],
    /// Which of `held` is the slot's own.
    now: usize,
}

impl SlotImports {
    /// The index in [`Tables`] of place `place` of slot `slot`'s imported
    /// tables, with `factory` factory tables before them.
    fn index(slot: usize, place: usize, factory: usize) -> usize {
        factory + 2 * slot + place
    }

    /// The index in [`Tables`] of the table slot `slot`, set as `osc` is,
    /// plays: its own imported table if it is set to and holds one, or else
    /// its factory table.
    fn choice(&self, osc: &Osc, slot: usize, factory: usize) -> usize {
        let holds = || self.held[self.now].as_deref().and_then(Imported::table).is_some();
        if osc.imported && holds() { Self::index(slot, self.now, factory) } else { osc.table }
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

    /// What [`Self::read`] gives for each of the first `reading` of `oscs`,
    /// to within float rounding, and 0 for the rest, all worked out together
    /// the cheaper way: see [`Oscillator::read_copies`]. For unison copies.
    fn read_copies(&self, oscs: &[Oscillator; MAX_UNISON], reading: usize) -> [f32; MAX_UNISON] {
        let mut waves = Oscillator::read_copies(&self.playing, oscs, reading);
        if let Some(leaving) = &self.leaving {
            let leaving = Oscillator::read_copies(leaving, oscs, reading);
            for (wave, leaving) in waves.iter_mut().zip(leaving) {
                *wave += (leaving - *wave) * self.leaving_share;
            }
        }
        waves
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

    /// Whether Off alone is heard: the cycle read as it is.
    fn is_off(&self) -> bool {
        self.playing.is_off() && self.leaving_share == 0.0
    }

    /// Spectral's exponent, if either mode heard is Spectral, which reads
    /// each voice's own cycles. The two modes are never both Spectral.
    fn spectral(&self) -> Option<f32> {
        let leaving = if self.leaving_share > 0.0 { self.leaving.spectral() } else { None };
        self.playing.spectral().or(leaving)
    }

    /// `osc`'s wave now, warped, at `places`, with `modulator` for FM, and
    /// in the voice's `cycles` for Spectral. With Off alone playing, it is
    /// [`Places::read`], to the bit.
    fn read(&self, osc: &Oscillator, places: &Places<'_>, modulator: f32, cycles: &Cycles) -> f32 {
        let read = |warp: &Warp| {
            if warp.spectral().is_some() { cycles.read(osc) } else { places.read_warped(osc, warp, modulator) }
        };
        let mut wave = read(&self.playing);
        if self.leaving_share > 0.0 {
            let leaving = read(&self.leaving);
            wave += (leaving - wave) * self.leaving_share;
        }
        wave
    }
}

/// Readies one voice's Spectral cycles for one slot this sample, for its
/// `oscs`, the first `reading` of them heard: made as `recipe` says, bar the
/// level, which keeps the harmonics that fit under the Nyquist frequency for
/// the sharpest of them. With no recipe, as when Spectral is not heard, it
/// forgets them.
fn ready_cycles(
    cycles: &mut Cycles,
    recipe: Option<Recipe>,
    oscs: &[Oscillator; MAX_UNISON],
    reading: usize,
    resynth: &mut Resynth,
    tables: &Tables<'_>,
    period: u32,
) {
    match recipe {
        Some(recipe) => {
            let heard = &oscs[..reading.clamp(1, MAX_UNISON)];
            let level = heard.iter().map(Oscillator::level).max().unwrap_or(recipe.level);
            cycles.follow(&Recipe { level, ..recipe }, resynth, tables, period);
        }
        None => cycles.forget(),
    }
}

/// What a slot's Spectral cycles are made from this sample, if Spectral is
/// heard in `warp`, bar each voice's level: the table, or tables, playing in
/// `tables`, at `position`.
fn spectral_recipe(warp: &Warping, tables: &Fade, position: f32) -> Option<Recipe> {
    let exponent = warp.spectral()?;
    let leaving_share = tables.leaving_share;
    Some(Recipe {
        playing: tables.playing,
        leaving: if leaving_share > 0.0 { tables.leaving } else { 0 },
        leaving_share,
        position,
        exponent,
        level: 0,
    })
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

/// A filter's coefficients, last worked out, and the settings and sample
/// rate they were worked out for. [`Coefficients::new`] and
/// [`LadderCoefficients::new`] take a tangent and a `tanh` each time, and
/// filter 1's a power too; while the cutoff, resonance and drive hold still,
/// as they mostly do, this hands back the same coefficients without working
/// them out again.
#[derive(Clone, Copy)]
struct FilterMemo<C> {
    /// The cutoff's, resonance's, drive's and sample rate's bits, so a NaN
    /// matches itself; none before the first.
    key: Option<[u32; 4]>,
    coefficients: Option<C>,
}

impl<C> Default for FilterMemo<C> {
    fn default() -> Self {
        Self { key: None, coefficients: None }
    }
}

impl<C: Copy> FilterMemo<C> {
    /// What `work_out()` gives for `settings`: the cutoff, resonance and
    /// drive it reads, and the sample rate.
    fn coefficients(&mut self, settings: [f32; 4], work_out: impl FnOnce() -> C) -> C {
        let key = settings.map(f32::to_bits);
        match self.coefficients {
            Some(coefficients) if self.key == Some(key) => coefficients,
            _ => {
                let coefficients = work_out();
                *self = Self { key: Some(key), coefficients: Some(coefficients) };
                coefficients
            }
        }
    }
}

/// Filter 2 out of the signal path, in `Synth::routing`: the voices play
/// filter 1 alone. Filter 2 in series is this plus 1 plus
/// [`crate::filter::FilterRouting::Series`]'s index, and in parallel plus 1
/// plus Parallel's.
const FILTER_2_OFF: usize = 0;

/// [`crate::warp::WarpMode::Off`]'s index.
const WARP_OFF: usize = 0;

/// How each of [`FILTER_2_OFF`], Series and Parallel, in that order, makes a
/// voice from its two filters: filter 1's output's share of the voice, filter
/// 2's output's share, and of filter 2's input, filter 1's output's share and
/// the voice's mix's. A crossfade from one to the next moves each share from
/// the one to the other, so filter 2's input and output move smoothly.
const ROUTINGS: [[f32; 4]; 3] = [[1.0, 0.0, 1.0, 0.0], [0.0, 1.0, 1.0, 0.0], [0.5, 0.5, 0.0, 1.0]];

/// How filter 2 plays in one sample, while it is in the signal path or
/// fading in or out of it: every voice the same.
#[derive(Clone, Copy)]
struct Routing {
    ladder: LadderCoefficients,
    /// Filter 1's output's share of the voice, and filter 2's output's.
    first: f32,
    second: f32,
    /// Filter 1's output's share of filter 2's input, and the voice's mix's.
    from_first: f32,
    from_mix: f32,
}

impl Routing {
    /// For `fade`, among [`ROUTINGS`], with `ladder`.
    fn new(fade: &Fade, ladder: LadderCoefficients) -> Self {
        let share = |i: usize| fade.pick(&ROUTINGS.map(|routing| routing[i]));
        Self { ladder, first: share(0), second: share(1), from_first: share(2), from_mix: share(3) }
    }
}

/// Copy `copy` of `voices` playing in unison: its step as a share of the
/// note's, and its gain into the left and the right.
///
/// The copies lie evenly from the flattest and leftmost, copy 0, to the
/// sharpest and rightmost, `voices - 1`: copy `k` sits at `t = 2k / (voices -
/// 1) - 1`, from -1 to 1, is detuned by `t` times [`UNISON_DETUNE_CENTS`] and
/// panned to `p`, `t` times [`UNISON_SPREAD`]. The pan keeps the power: the
/// gains are `sqrt((1 - p) / voices)` and `sqrt((1 + p) / voices)`, so with
/// their cycles out of step, as detuned copies soon are, the copies together
/// are as loud as one, on each side and in the middle. One copy alone is the
/// note at its own pitch, at a gain of exactly 1 on both sides.
#[allow(clippy::cast_precision_loss)]
fn unison_copy(voices: usize, copy: usize) -> (f32, [f32; 2]) {
    if voices <= 1 {
        return (1.0, [1.0, 1.0]);
    }
    let voices = voices.min(MAX_UNISON);
    let t = 2.0 * copy as f32 / (voices - 1) as f32 - 1.0;
    let cents = t * UNISON_DETUNE_CENTS[voices];
    let pan = t * UNISON_SPREAD[voices];
    let n = voices as f32;
    ((cents / 1200.0).exp2(), [((1.0 - pan) / n).sqrt(), ((1.0 + pan) / n).sqrt()])
}

/// An oscillator slot's unison, the same for every voice: how many copies of
/// its wavetable oscillator each note plays, each copy's tuning, and its gain
/// into each side. When the count changes under a sounding note, each gain
/// moves to its new place in a straight line, within [`UNISON_FADE_SECONDS`],
/// so copies fade in and out rather than click; the tuning changes at once,
/// which only bends the pitch of a copy a few cents.
#[derive(Clone, Copy)]
struct Unison {
    /// How many copies play, from 1 to [`MAX_UNISON`].
    voices: usize,
    /// Each copy's step as a share of the note's. A copy past `voices` keeps
    /// the one it had while it fades out.
    ratios: [f32; MAX_UNISON],
    /// Each copy's gain into the left and the right now, and where it is
    /// going.
    gains: [[f32; 2]; MAX_UNISON],
    targets: [[f32; 2]; MAX_UNISON],
    /// Copies from 0 up to this one are heard, and their oscillators run;
    /// the rest are silent and hold still.
    reading: usize,
}

impl Default for Unison {
    /// One copy: the note at its own pitch, at a gain of 1 on both sides.
    fn default() -> Self {
        let mut gains = [[0.0; 2]; MAX_UNISON];
        gains[0] = [1.0, 1.0];
        Self { voices: 1, ratios: [1.0; MAX_UNISON], gains, targets: gains, reading: 1 }
    }
}

impl Unison {
    /// Moves towards `voices` copies, the gains by at most `fade` a sample.
    /// With nothing heard, the gains go there at once. Whether the copies'
    /// tunings changed, so the voices' oscillators need retuning.
    fn follow(&mut self, voices: usize, heard: bool, fade: f32) -> bool {
        let voices = voices.clamp(1, MAX_UNISON);
        let changed = voices != self.voices;
        if changed {
            self.voices = voices;
            for (copy, (ratio, target)) in self.ratios.iter_mut().zip(&mut self.targets).enumerate() {
                if copy < voices {
                    (*ratio, *target) = unison_copy(voices, copy);
                } else {
                    *target = [0.0, 0.0];
                }
            }
            self.reading = self.reading.max(voices);
        }
        if !heard {
            self.gains = self.targets;
            self.reading = voices;
        } else if self.gains != self.targets {
            for (gains, targets) in self.gains.iter_mut().zip(&self.targets) {
                for (gain, &target) in gains.iter_mut().zip(targets) {
                    *gain = if *gain < target { (*gain + fade).min(target) } else { (*gain - fade).max(target) };
                }
            }
            while self.reading > voices && self.gains[self.reading - 1] == [0.0, 0.0] {
                self.reading -= 1;
            }
        }
        changed
    }

    /// Whether only copy 0 is heard, at a gain of exactly 1 on both sides:
    /// the one oscillator as it was before there was unison.
    fn is_single(&self) -> bool {
        self.reading == 1 && self.gains[0] == [1.0, 1.0]
    }
}

/// Copy `copy` of a note's wavetable oscillator, `step` of a cycle going by
/// each sample, at the start of the note.
fn unison_oscillator(step: f32, copy: usize) -> Oscillator {
    let osc = Oscillator::new(step);
    if copy == 0 { osc } else { osc.at_phase(UNISON_START_PHASES[copy]) }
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
fn feed<'a>(slot: &Osc, tables: &Fade, wavetables: Tables<'a>, samples: &'a SlotSamples) -> Feed<'a> {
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
/// plain wave, for FM: it is worked out only if FM is heard. `cycles` are
/// the voice's for Spectral, readied this sample if Spectral is heard.
#[allow(clippy::too_many_arguments)]
fn slot_wave(
    slot: &Osc,
    granular: f32,
    places: &Places<'_>,
    warp: &Warping,
    other: impl FnOnce() -> f32,
    feed: &Feed<'_>,
    osc: &Oscillator,
    cycles: &Cycles,
    cloud: &mut GrainCloud,
    sample_rate: f32,
) -> f32 {
    let mut wave = 0.0;
    if granular < 1.0 {
        let modulator = if warp.is_fm() { other() } else { 0.0 };
        wave = warp.read(osc, places, modulator, cycles) * (1.0 - granular);
    }
    if granular > 0.0 {
        wave += cloud.next_from(feed, &slot.grains, sample_rate) * granular;
    }
    wave
}

/// One oscillator slot's wave now, on the left and on the right, as
/// [`slot_wave`] gives it, with its wavetable oscillator playing in `unison`:
/// each copy in `oscs` warped as `warp` warps the one oscillator, and panned
/// by its gains. With the warp off, the copies read their table together,
/// the cheaper way, [`Places::read_copies`]. For FM, `other(k)` is the plain
/// wave copy `k` reads: see [`Synth::tick`]. For Spectral, every copy reads
/// the voice's `cycles`. The grain cloud plays once, in the middle, as
/// it does with one copy.
#[allow(clippy::too_many_arguments)]
fn wide_slot_wave(
    slot: &Osc,
    granular: f32,
    places: &Places<'_>,
    warp: &Warping,
    other: impl Fn(usize) -> f32,
    feed: &Feed<'_>,
    oscs: &[Oscillator; MAX_UNISON],
    unison: &Unison,
    cycles: &Cycles,
    cloud: &mut GrainCloud,
    sample_rate: f32,
) -> [f32; 2] {
    let mut wave = [0.0, 0.0];
    if granular < 1.0 {
        let (mut left, mut right) = (0.0, 0.0);
        if warp.is_off() {
            let waves = places.read_copies(oscs, unison.reading);
            for (copy_wave, [to_left, to_right]) in waves.into_iter().zip(unison.gains).take(unison.reading) {
                left += copy_wave * to_left;
                right += copy_wave * to_right;
            }
        } else {
            let fm = warp.is_fm();
            let copies = oscs.iter().zip(unison.gains).take(unison.reading);
            for (copy, (osc, [to_left, to_right])) in copies.enumerate() {
                let modulator = if fm { other(copy) } else { 0.0 };
                let copy_wave = warp.read(osc, places, modulator, cycles);
                left += copy_wave * to_left;
                right += copy_wave * to_right;
            }
        }
        let share = 1.0 - granular;
        wave = [left * share, right * share];
    }
    if granular > 0.0 {
        let grains = cloud.next_from(feed, &slot.grains, sample_rate) * granular;
        wave[0] += grains;
        wave[1] += grains;
    }
    wave
}

/// What every voice is shaped by in one sample.
#[derive(Clone, Copy)]
struct Shape {
    filter: Coefficients,
    response: Fade,
    /// Filter 2, unless it is out of the signal path.
    routing: Option<Routing>,
    envelope: Adsr,
    /// What the modulation sources are set to: ENV 2's and ENV 3's
    /// settings, for each voice's.
    modulation: ModSettings,
    sample_rate: f32,
    /// How fast what a stolen voice was playing fades: its step per sample.
    steal_fade: f32,
    /// How many of each slot's unison copies are heard, so run on.
    reading: [usize; SLOTS],
}

/// One voice's sound, bar its grain clouds, which [`Synth`] keeps apart.
///
/// Every sounding voice reads its tone every sample, so the tones are kept
/// small, and in the order written (`repr(C)`): first what a voice reads every
/// sample whatever it plays, then each slot's oscillators, copy 0 first, then
/// what only unison, filter 2 and the mod matrix read. Sixteen voices' worth
/// of what every sample reads then stays together in the nearest cache.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Tone {
    envelope: Envelope,
    /// The note's velocity, which the envelope is scaled by.
    velocity: f32,
    /// What is left of the note this one cut off, so a stolen or retriggered
    /// voice starts without a jump: the old note's last value, times a share
    /// falling in a straight line from 1 to exactly 0.
    residual: [f32; 2],
    residual_share: f32,
    /// How far the right was from the left when the two sides last became
    /// the same, so the right moves to the left without a jump: that, times
    /// a share falling in a straight line from 1 to exactly 0.
    skew: f32,
    skew_share: f32,
    /// The last sample it made, on the left and on the right.
    last: [f32; 2],
    sub: Sub,
    /// Runs on from note to note: only a reset starts it again.
    noise: Noise,
    /// Filter 1 on the left, or on both sides while they are the same, and
    /// on the right while they are not.
    filter: Svf,
    /// The note's own modulation sources: ENV 2, ENV 3, its random value,
    /// velocity and key.
    sources: NoteSources,
    /// Each slot's wavetable oscillator, one copy for each voice of its
    /// unison: copy 0 alone at one voice.
    osc_a: [Oscillator; MAX_UNISON],
    osc_b: [Oscillator; MAX_UNISON],
    /// The note's step: how much of a cycle goes by each sample.
    step: f32,
    filter_right: Svf,
    /// The same for filter 2.
    ladder: Ladder,
    ladder_right: Ladder,
    /// What the mod matrix moves each destination by in this voice, read
    /// only while it moves something.
    mods: Offsets,
}

impl Tone {
    /// Starts a note at MIDI key `key`, each slot's unison copies tuned by
    /// its `ratios`, with `random` as its Random modulation source, and the
    /// voice's grain `clouds` with it.
    fn start(
        &mut self,
        key: u8,
        velocity: f32,
        random: f32,
        sample_rate: f32,
        ratios: [&[f32; MAX_UNISON]; SLOTS],
        clouds: &mut [GrainCloud; SLOTS],
    ) {
        let residual = if self.is_silent() { [0.0; 2] } else { self.last };
        let step = midi_note_to_freq(key) / sample_rate;
        for cloud in clouds.iter_mut() {
            cloud.start(step);
        }
        let copies = |ratios: &[f32; MAX_UNISON]| -> [Oscillator; MAX_UNISON] {
            std::array::from_fn(|k| unison_oscillator(step * ratios[k], k))
        };
        *self = Self {
            osc_a: copies(ratios[0]),
            osc_b: copies(ratios[1]),
            step,
            sub: Sub { phase: 0.0, step: step / 2.0 },
            noise: self.noise,
            envelope: Envelope::started(),
            velocity,
            sources: NoteSources::started(key, velocity, random),
            mods: Offsets::started(),
            last: residual,
            residual,
            residual_share: if residual == [0.0; 2] { 0.0 } else { 1.0 },
            ..Self::default()
        };
    }

    /// Tunes slot `slot`'s first `voices` unison copies by `ratios`, each
    /// where it is in its cycle.
    fn retune(&mut self, slot: usize, ratios: &[f32; MAX_UNISON], voices: usize) {
        let step = self.step;
        let oscs = if slot == 0 { &mut self.osc_a } else { &mut self.osc_b };
        for (osc, ratio) in oscs.iter_mut().zip(ratios).take(voices) {
            *osc = osc.retuned(step * ratio);
        }
    }

    /// Carries the note on at MIDI key `key`, as legato does: the envelopes,
    /// the filter and each oscillator's place in its cycle run on, so nothing
    /// starts again and nothing jumps; only the pitch, and the Key
    /// modulation source, change, at once. Each slot's unison copies keep
    /// their tuning by `ratios`. Grains sounding in the voice's `clouds` play
    /// out at their own pitch, and new ones start at the new one.
    fn repitch(
        &mut self,
        key: u8,
        sample_rate: f32,
        ratios: [&[f32; MAX_UNISON]; SLOTS],
        clouds: &mut [GrainCloud; SLOTS],
    ) {
        let step = midi_note_to_freq(key) / sample_rate;
        self.step = step;
        self.sources.repitch(key);
        for (oscs, ratios) in [&mut self.osc_a, &mut self.osc_b].into_iter().zip(ratios) {
            for (osc, ratio) in oscs.iter_mut().zip(ratios) {
                *osc = osc.retuned(step * ratio);
            }
        }
        self.sub.step = step / 2.0;
        for cloud in clouds.iter_mut() {
            cloud.retune(step);
        }
    }

    /// The two sides become the same, the right now filtered as the left:
    /// the right moves to the left from where it was, as a residual does.
    fn join_sides(&mut self) {
        if self.is_silent() {
            return;
        }
        self.skew = self.last[1] - self.last[0];
        self.skew_share = if self.skew == 0.0 { 0.0 } else { 1.0 };
    }

    fn release(&mut self) {
        self.envelope.release();
        self.sources.release();
    }

    fn is_silent(&self) -> bool {
        self.envelope.is_idle() && self.residual_share == 0.0 && self.skew_share == 0.0
    }

    /// How loud the note is now, from 0 to its velocity.
    fn level(&self) -> f32 {
        self.envelope.level() * self.velocity
    }

    /// The next sample, on the left and on the right, from the voice's mixed
    /// sources there: through the filters, kept within twice full scale, then
    /// the envelope. Unless `stereo`, both sides are `input[0]`, filtered
    /// once. Built into each voice loop that calls it, every sample for every
    /// voice, rather than called.
    #[inline(always)]
    fn tick(&mut self, input: [f32; 2], stereo: bool, shape: &Shape) -> [f32; 2] {
        let left = filtered(&mut self.filter, &mut self.ladder, input[0], shape);
        let right =
            if stereo { filtered(&mut self.filter_right, &mut self.ladder_right, input[1], shape) } else { left };
        let level = self.envelope.next(&shape.envelope, shape.sample_rate) * self.velocity;
        self.sources.advance(&shape.modulation, shape.sample_rate);
        // The residual fades at least as fast as the envelope rises, so the
        // two together never pass the larger of them.
        let share = self.residual_share;
        let mut last = [left * level + self.residual[0] * share, right * level + self.residual[1] * share];
        if self.skew_share > 0.0 {
            last[1] += self.skew * self.skew_share;
            self.skew_share = (self.skew_share - shape.steal_fade).max(0.0);
        }
        self.last = last;
        // Copy 0 always runs; the rest only while their slot is in unison.
        self.osc_a[0].advance();
        self.osc_b[0].advance();
        for osc in &mut self.osc_a[1..shape.reading[0]] {
            osc.advance();
        }
        for osc in &mut self.osc_b[1..shape.reading[1]] {
            osc.advance();
        }
        self.sub.advance();
        self.residual_share = (self.residual_share - shape.steal_fade).max(0.0);
        last
    }
}

/// One side of a voice, `mix`, through filter 1 and, unless it is out of the
/// signal path, filter 2, then kept within twice full scale. Out of the
/// path, filter 2 is not run at all, so the voice is what filter 1 alone made
/// before there was a filter 2, to the bit.
fn filtered(filter: &mut Svf, ladder: &mut Ladder, mix: f32, shape: &Shape) -> f32 {
    let first = shape.response.pick(&filter.process(mix, &shape.filter));
    let Some(routing) = &shape.routing else {
        return limit(first);
    };
    let second = ladder.process(first * routing.from_first + mix * routing.from_mix, &routing.ladder);
    limit(first * routing.first + second * routing.second)
}

pub struct Synth {
    sample_rate: f32,
    table: NoteVoiceTable,
    /// `tones[i]` sounds for `table.voices()[i]`.
    tones: [Tone; MAX_VOICES],
    /// Each voice's grain clouds for Osc A and Osc B: `clouds[i]` for
    /// `tones[i]`, moving with it. Each scatters its grains its own way, from
    /// note to note: only a reset starts that again.
    clouds: [[GrainCloud; SLOTS]; MAX_VOICES],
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
    /// The tables imported into Osc A and Osc B.
    imports: [SlotImports; SLOTS],
    /// The wavetables Osc A and Osc B play, as indexes in [`Tables`].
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
    /// Osc A's and Osc B's unison.
    unison: [Unison; SLOTS],
    /// What Spectral makes cycles with, and each voice's cycles for Osc A
    /// and Osc B: `cycles[i]` for `tones[i]`, moving with it.
    resynth: Resynth,
    cycles: Vec<[Cycles; SLOTS]>,
    /// Whether Osc A's and Osc B's Spectral was heard last sample, so the
    /// sounding voices may hold cycles for it. Once it is not heard, each
    /// sounding voice forgets them, and until it is heard again they hold
    /// none, so there is nothing to forget.
    spectral_heard: [bool; SLOTS],
    /// Whether the voices played the two sides apart last sample: a slot
    /// not all grain cloud had more of its unison heard than its one copy at
    /// a gain of 1.
    stereo: bool,
    /// Filter 1's and filter 2's coefficients, last worked out.
    filter_memo: FilterMemo<Coefficients>,
    ladder_memo: FilterMemo<LadderCoefficients>,
    /// Whether Osc A's and Osc B's grain clouds were played last sample:
    /// their slot granular, or fading to or from that, and not turned all
    /// the way down. For the faceplate's grain screen.
    reading: [bool; SLOTS],
    /// The samples loaded into Osc A and Osc B.
    samples: [SlotSamples; SLOTS],
    /// Filter 1's response every voice plays.
    response: Fade,
    /// How every voice plays filter 2: [`FILTER_2_OFF`], or in series or
    /// in parallel.
    routing: Fade,
    /// The amp envelope's attack and release, in seconds, as last set.
    attack: f32,
    release: f32,
    /// How notes share the voices, as last set.
    voice_mode: VoiceMode,
    /// In Mono and Legato, the voice whose tone plays the one note: the
    /// newest held note's, or once none is held, the last one's while it
    /// fades. Its tone moves with the note, so the voice table's ends stay
    /// with each note. `None` before the first note, or after Poly.
    mono: Option<usize>,
    /// The modulation sources every voice shares: the LFOs, the mod wheel,
    /// aftertouch and the macros.
    shared: Shared,
    /// What the mod matrix moves the LFOs' rates and depths by, for every
    /// voice.
    lfo_mods: Offsets,
    /// The destinations, by bit, the mod matrix held in any voice last
    /// sample.
    moving: u128,
    /// Samples until the mod matrix next works out each voice's moved
    /// values, counted from the last reset, so the block size never changes
    /// when.
    control_in: u32,
    /// What the mod matrix keeps for each voice: `voice_mods[i]` for voice
    /// `i`.
    voice_mods: [VoiceMods; MAX_VOICES],
    /// Whether a sounding voice may still hold what the mod matrix last
    /// moved in it, or a note's fresh start: after it moved something, and
    /// after a note event or a change of voice mode. The first sample it
    /// moves nothing settles every sounding voice, which then stay settled.
    unsettled: bool,
    /// Draws each note's Random modulation source: the same every time
    /// from a reset, and apart from every voice's noise and grain clouds.
    random: Noise,
    /// The delay and the reverb after the voices (`crate::effects`), which
    /// `process` runs on what [`Self::tick`] gives. Their lines are sized
    /// here, for the sample rate the synth is made for.
    effects: Effects,
    /// For tests: every sample as the synth played before it skipped what
    /// is switched off, to show it plays the same. Every voice goes through
    /// the general voice loop, never the plain one; moved by nothing, each
    /// settles every sample; each readies its Spectral cycles every sample;
    /// a moved warp amount is worked out even for Off; and `process` reads
    /// every mod slot's amount, the LFOs' depths and phases and the macros
    /// every sample.
    #[cfg(test)]
    pub(crate) general_only: bool,
}

/// The seed of each note's Random modulation source: past the voices' noise
/// (`0..MAX_VOICES`) and their grain clouds (`MAX_VOICES..3 * MAX_VOICES`).
const RANDOM_SEED: usize = 3 * MAX_VOICES;

/// Sets every voice's Spectral clocks, for each slot, spread evenly across a
/// period at `sample_rate`, so the voices make their cycles in different
/// samples, and forgets their cycles.
fn spread_clocks(cycles: &mut [[Cycles; SLOTS]], sample_rate: f32) {
    let period = spectral::period(sample_rate) as usize;
    for (voice, slots) in cycles.iter_mut().enumerate() {
        for (slot, cycles) in slots.iter_mut().enumerate() {
            cycles.forget();
            let nth = voice * SLOTS + slot;
            #[allow(clippy::cast_possible_truncation)]
            let countdown = (nth * period / (MAX_VOICES * SLOTS)) as u32;
            cycles.set_clock(countdown);
        }
    }
}

/// Silent voices, each with its own noise.
fn fresh_tones() -> [Tone; MAX_VOICES] {
    std::array::from_fn(|voice| Tone { noise: Noise::seeded(voice), ..Tone::default() })
}

/// Silent grain clouds, each voice's own scatter of grains in each slot.
fn fresh_clouds() -> [[GrainCloud; SLOTS]; MAX_VOICES] {
    std::array::from_fn(|voice| std::array::from_fn(|slot| GrainCloud::new(MAX_VOICES + 2 * voice + slot)))
}

impl Synth {
    /// With the amp envelope's `attack` and `release`, in seconds, as set.
    /// The first one made also builds the factory wavetables.
    #[must_use]
    pub fn new(sample_rate: f32, attack: f32, release: f32) -> Self {
        let table = NoteVoiceTable::new(MAX_VOICES);
        let before = table.voices().to_vec();
        let mut cycles: Vec<[Cycles; SLOTS]> =
            (0..MAX_VOICES).map(|_| std::array::from_fn(|_| Cycles::new())).collect();
        spread_clocks(&mut cycles, sample_rate);
        Self {
            sample_rate,
            table,
            tones: fresh_tones(),
            clouds: fresh_clouds(),
            started: [0; MAX_VOICES],
            starts: 0,
            before,
            event: NoteBuffer::with_capacity(MAX_VOICES),
            wavetables: factory_tables(),
            imports: Default::default(),
            table_a: Fade::default(),
            table_b: Fade::default(),
            granular_a: 0.0,
            granular_b: 0.0,
            warp_a: Fade::default(),
            warp_b: Fade::default(),
            warp_memo: [WarpMemo::default(); SLOTS],
            unison: [Unison::default(); SLOTS],
            resynth: Resynth::new(),
            cycles,
            spectral_heard: [false; SLOTS],
            stereo: false,
            filter_memo: FilterMemo::default(),
            ladder_memo: FilterMemo::default(),
            reading: [false; SLOTS],
            samples: Default::default(),
            response: Fade::default(),
            routing: Fade::default(),
            attack,
            release,
            voice_mode: VoiceMode::Poly,
            mono: None,
            shared: Shared::default(),
            lfo_mods: Offsets::default(),
            moving: 0,
            control_in: 0,
            voice_mods: [VoiceMods::default(); MAX_VOICES],
            unsettled: false,
            random: Noise::seeded(RANDOM_SEED),
            effects: Effects::new(sample_rate),
            #[cfg(test)]
            general_only: false,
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
                    && self
                        .tones
                        .iter()
                        .zip(&self.clouds)
                        .any(|(tone, clouds)| !tone.is_silent() && clouds[i].reads_sample(leaving.id()));
                slot.leaving = if read { Some(leaving) } else { bank.retire(i, leaving).err() };
            }
            if slot.leaving.is_none()
                && let Some(new) = bank.take_pending(i)
            {
                slot.leaving = slot.playing.replace(new);
            }
        }
    }

    /// Starts with the tables last imported into `bank`'s slots. Not for the
    /// audio thread: it locks.
    pub fn start_tables(&mut self, bank: &TableBank) {
        for (i, slot) in self.imports.iter_mut().enumerate() {
            *slot = SlotImports { held: [bank.start_engine(i), None], now: 0 };
        }
    }

    /// Takes in each slot's newly imported table from `bank`, if there is
    /// one, into the slot's spare place, and hands back to `bank` the one in
    /// that place before, once it is no longer heard. A new table waits
    /// while the one before it still fades out. Never locks, waits,
    /// allocates or frees: for the start of each block.
    pub fn take_tables(&mut self, bank: &TableBank) {
        let factory = self.wavetables.len();
        let fades = [&self.table_a, &self.table_b];
        for (slot, (imports, fade)) in self.imports.iter_mut().zip(fades).enumerate() {
            let spare = imports.now ^ 1;
            if !fade.reads(SlotImports::index(slot, spare, factory))
                && let Some(old) = imports.held[spare].take()
            {
                imports.held[spare] = bank.retire(slot, old).err();
            }
            if imports.held[spare].is_none()
                && let Some(new) = bank.take_pending(slot)
            {
                imports.held[spare] = Some(new);
                imports.now = spare;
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
        self.clouds = fresh_clouds();
        spread_clocks(&mut self.cycles, sample_rate);
        self.reading = [false; SLOTS];
        self.mono = None;
        self.shared.restart();
        self.lfo_mods = Offsets::default();
        self.moving = 0;
        self.control_in = 0;
        self.voice_mods = [VoiceMods::default(); MAX_VOICES];
        self.unsettled = false;
        self.random = Noise::seeded(RANDOM_SEED);
        self.effects.reset(sample_rate);
        self.table.mark_all_silent(0);
        // A reset kills the voices for the host too: it needs no NOTE_END.
        self.event.clear();
        self.table.flush_ends(&mut self.event);
    }

    /// The delay and the reverb after the voices.
    pub fn effects(&mut self) -> &mut Effects {
        &mut self.effects
    }

    /// Samples from the last note-off to silence, at most: a note's release,
    /// with the release as last set, then the effects' tail, at their
    /// settings as last worked out (none with both off).
    #[must_use]
    pub fn tail_samples(&self) -> u32 {
        self.release_samples().saturating_add(self.effects.tail_samples())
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
        self.unsettled = true;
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

        if self.voice_mode != VoiceMode::Poly {
            // The voice the note-on went to, as Poly finds it below.
            let went_to = |i: &usize| {
                let voice = self.table.voices()[*i];
                voice.is_gated() && ((event.note_id >= 0 && voice.note_id == event.note_id) || voice != self.before[*i])
            };
            let played = if is_on { (0..MAX_VOICES).find(went_to) } else { None };
            if let Some(i) = played {
                self.starts += 1;
                self.started[i] = self.starts;
            }
            self.follow_newest(played, event.sample_offset);
            self.table.flush_ends(ends);
            return;
        }

        for (i, tone) in self.tones.iter_mut().enumerate() {
            let voice = self.table.voices()[i];
            // The table does not say which voice a note-on went to: it is the
            // one that changed, or the one already playing that note id.
            let retriggered = event.note_id >= 0 && voice.note_id == event.note_id;
            if is_on && voice.is_gated() && (retriggered || voice != self.before[i]) {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let key = voice.key.clamp(0, 127) as u8;
                let ratios = [&self.unison[0].ratios, &self.unison[1].ratios];
                let random = self.random.sample();
                tone.start(key, voice.velocity, random, self.sample_rate, ratios, &mut self.clouds[i]);
                // A new note makes its Spectral cycles afresh.
                self.cycles[i].iter_mut().for_each(Cycles::forget);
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

    /// Takes in a MIDI controller for the modulation sources: the mod wheel,
    /// aftertouch or Reset All Controllers. Anything else is left alone.
    pub fn control(&mut self, msg: &MidiMessage) {
        self.shared.control(msg);
    }

    /// Every modulation source's value in voice `voice` now, in
    /// [`modulation::Source::ALL`]'s order, or `None` if the voice is
    /// silent.
    #[cfg_attr(not(test), allow(dead_code))]
    #[must_use]
    pub fn source_values(&self, voice: usize) -> Option<[f32; SOURCES]> {
        let tone = self.tones.get(voice).filter(|tone| !tone.is_silent())?;
        let env_1 = tone.envelope.level();
        Some(modulation::Source::ALL.map(|source| source.value(env_1, &tone.sources, &self.shared)))
    }

    /// Plays notes as `mode` says from now on. From Poly into Mono or
    /// Legato, the newest held note plays on in its own voice and every
    /// other voice lets go; the notes held stay held, to go back to. From
    /// Mono or Legato into Poly, the note sounding plays on, and the held
    /// notes it moved on from stay silent until they are let go. Any
    /// `NOTE_END` this causes goes out with the next sample's. Never
    /// allocates: for the start of each block.
    pub fn set_voice_mode(&mut self, mode: VoiceMode) {
        if mode == self.voice_mode {
            return;
        }
        let from_poly = self.voice_mode == VoiceMode::Poly;
        self.voice_mode = mode;
        self.unsettled = true;
        if from_poly {
            self.mono = None;
            self.follow_newest(None, 0);
        }
    }

    /// In Mono and Legato, once the voice table has taken an event: the
    /// newest held note sounds, in one tone, and every other tone lets go.
    /// `played` is the voice a note-on just went to. The tone sounding moves
    /// to the newest note's voice; it starts the note again, unless the mode
    /// is Legato and the note it played was held until this event, when it
    /// only changes the pitch. With no note held, it lets go. A voice let go
    /// whose tone is silent ends at `sample_offset`.
    fn follow_newest(&mut self, played: Option<usize>, sample_offset: u32) {
        let voices = self.table.voices();
        let newest = (0..MAX_VOICES).filter(|&i| voices[i].is_gated()).max_by_key(|&i| self.started[i]);
        let sounding = self.mono.filter(|&i| !self.tones[i].is_silent());
        if let Some(n) = newest {
            let voice = voices[n];
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let key = voice.key.clamp(0, 127) as u8;
            let ratios = [&self.unison[0].ratios, &self.unison[1].ratios];
            match sounding {
                // The note sounding plays on.
                Some(s) if s == n && played != Some(n) => {}
                Some(s) => {
                    let held = self.before[s].is_gated();
                    // Its grain clouds and Spectral cycles move with it.
                    self.tones.swap(s, n);
                    self.clouds.swap(s, n);
                    self.cycles.swap(s, n);
                    let clouds = &mut self.clouds[n];
                    if self.voice_mode == VoiceMode::Legato && held {
                        self.tones[n].repitch(key, self.sample_rate, ratios, clouds);
                    } else {
                        let random = self.random.sample();
                        self.tones[n].start(key, voice.velocity, random, self.sample_rate, ratios, clouds);
                        self.cycles[n].iter_mut().for_each(Cycles::forget);
                    }
                }
                // Just in from Poly: the newest note's own tone plays on.
                None if played != Some(n) && !self.tones[n].is_silent() => {}
                None => {
                    let random = self.random.sample();
                    let clouds = &mut self.clouds[n];
                    self.tones[n].start(key, voice.velocity, random, self.sample_rate, ratios, clouds);
                    self.cycles[n].iter_mut().for_each(Cycles::forget);
                }
            }
            self.mono = Some(n);
        }
        for (i, tone) in self.tones.iter_mut().enumerate() {
            if Some(i) != newest {
                tone.release();
            }
            if tone.is_silent() && !self.table.voices()[i].is_gated() {
                self.table.mark_silent(i, sample_offset);
            }
        }
    }

    /// The next sample, on the left and on the right: the same on both sides
    /// while each slot plays one unison copy. A voice that has finished its
    /// release gives up its slot and pushes a `NOTE_END` at `sample_offset`
    /// to `ends`.
    ///
    /// For FM, each unison copy of one slot reads the other slot's plain
    /// wave at that copy's own pitch and phase, whatever the other slot's
    /// unison: FM stays harmonic, a single copy reads it at the note's pitch
    /// as before unison, and with the same unison in both slots copy `k` is
    /// modulated exactly as by the other's copy `k`.
    pub fn tick(
        &mut self,
        sample_offset: u32,
        sources: &Sources,
        shaping: &Shaping,
        ends: &mut NoteBuffer,
    ) -> [f32; 2] {
        self.attack = shaping.envelope.attack;
        self.release = shaping.envelope.release;
        let routes = &shaping.routes;
        let mod_step = 1.0 / (MOD_GLIDE_SECONDS * self.sample_rate);
        // The LFOs' rates and depths, moved for every voice by the shared
        // sources' values last sample. A voice's own sources move nothing
        // every voice shares.
        let mut mod_settings = shaping.modulation;
        if routes.shared() != 0 || self.lfo_mods.live() != 0 {
            let (shared, no_note) = (&self.shared, NoteSources::default());
            let value = |source: modulation::Source| {
                if source.is_per_voice() { 0.0 } else { source.value(0.0, &no_note, shared) }
            };
            self.lfo_mods.follow(routes, routes.shared(), value, mod_step);
            move_lfos(&mut mod_settings, &self.lfo_mods);
        }
        self.shared.next(&mod_settings, self.sample_rate);
        let fade = 1.0 / (TABLE_FADE_SECONDS * self.sample_rate);
        let heard = self.tones.iter().any(|tone| tone.level() != 0.0);
        let factory = self.wavetables.len();
        let [imports_a, imports_b] = &self.imports;
        self.table_a.follow(imports_a.choice(&sources.osc_a, 0, factory), heard, fade);
        self.table_b.follow(imports_b.choice(&sources.osc_b, 1, factory), heard, fade);
        let mode_fade = 1.0 / (MODE_FADE_SECONDS * self.sample_rate);
        follow_mode(&mut self.granular_a, sources.osc_a.granular, heard, mode_fade);
        follow_mode(&mut self.granular_b, sources.osc_b.granular, heard, mode_fade);
        let warp_fade = 1.0 / (WARP_FADE_SECONDS * self.sample_rate);
        self.warp_a.follow(sources.osc_a.warp.min(WARP_MODES - 1), heard, warp_fade);
        self.warp_b.follow(sources.osc_b.warp.min(WARP_MODES - 1), heard, warp_fade);
        let [memo_a, memo_b] = &mut self.warp_memo;
        let warp_a = Warping::new(&self.warp_a, sources.osc_a.warp_amount, memo_a);
        let warp_b = Warping::new(&self.warp_b, sources.osc_b.warp_amount, memo_b);
        let unison_fade = 1.0 / (UNISON_FADE_SECONDS * self.sample_rate);
        for (slot, voices) in [sources.osc_a.unison, sources.osc_b.unison].into_iter().enumerate() {
            let unison = &mut self.unison[slot];
            if unison.follow(voices, heard, unison_fade) {
                for tone in self.tones.iter_mut().filter(|tone| !tone.is_silent()) {
                    tone.retune(slot, &unison.ratios, unison.voices);
                }
            }
        }
        let [unison_a, unison_b] = &self.unison;
        // A slot that is all grain cloud plays as one copy whatever its
        // unison: grains ignore it, and its wavetable oscillators are not
        // heard.
        let single_a = unison_a.is_single() || self.granular_a >= 1.0;
        let single_b = unison_b.is_single() || self.granular_b >= 1.0;
        let stereo = !(single_a && single_b);
        if stereo != self.stereo {
            for tone in &mut self.tones {
                if stereo {
                    // The right starts where the left is.
                    tone.filter_right = tone.filter;
                    tone.ladder_right = tone.ladder;
                } else {
                    tone.join_sides();
                }
            }
            self.stereo = stereo;
        }
        let filter_fade = 1.0 / (FILTER_FADE_SECONDS * self.sample_rate);
        let response = shaping.filter.response.min(RESPONSES - 1);
        self.response.follow(response, heard, filter_fade);
        let sample_rate = self.sample_rate;
        let filter_1 = &shaping.filter;
        let filter = self.filter_memo.coefficients(
            [filter_1.cutoff, filter_1.resonance, filter_1.drive, sample_rate],
            || Coefficients::new(filter_1, sample_rate),
        );
        let filter_2 = &shaping.filter_2;
        let routing = if filter_2.on { 1 + filter_2.routing.min(ROUTINGS.len() - 2) } else { FILTER_2_OFF };
        let was_off = self.routing.is_only(FILTER_2_OFF);
        self.routing.follow(routing, heard, filter_fade);
        let routing = if self.routing.is_only(FILTER_2_OFF) {
            None
        } else {
            if was_off {
                // Filter 2 comes into the path from silence, not from what
                // it held when it last left.
                for tone in &mut self.tones {
                    tone.ladder = Ladder::default();
                    tone.ladder_right = Ladder::default();
                }
            }
            let ladder = self.ladder_memo.coefficients(
                [filter_2.cutoff, filter_2.resonance, filter_2.drive, sample_rate],
                || LadderCoefficients::new(filter_2, sample_rate),
            );
            Some(Routing::new(&self.routing, ladder))
        };
        let shared_shape = Shape {
            filter,
            response: self.response,
            routing,
            envelope: shaping.envelope,
            modulation: mod_settings,
            sample_rate: self.sample_rate,
            steal_fade: self.steal_fade(),
            reading: [unison_a.reading, unison_b.reading],
        };
        let shared_gains = sources.gains();
        self.reading = [shared_gains[0] != 0.0 && self.granular_a > 0.0, shared_gains[1] != 0.0 && self.granular_b > 0.0];
        let tables = Tables { factory: self.wavetables, imports: &self.imports };
        let feed_a = feed(&sources.osc_a, &self.table_a, tables, &self.samples[0]);
        let feed_b = feed(&sources.osc_b, &self.table_b, tables, &self.samples[1]);
        let shared_places_a = self.table_a.places(tables, sources.osc_a.position);
        let shared_places_b = self.table_b.places(tables, sources.osc_b.position);
        // Spectral's cycles, where its wavetable oscillator is heard: a slot
        // turned all the way down, or all grain cloud, reads none.
        let is_heard = |gain: f32, granular: f32| gain != 0.0 && granular < 1.0;
        let heard_a = is_heard(shared_gains[0], self.granular_a);
        let heard_b = is_heard(shared_gains[1], self.granular_b);
        let shared_recipe_a = spectral_recipe(&warp_a, &self.table_a, sources.osc_a.position).filter(|_| heard_a);
        let shared_recipe_b = spectral_recipe(&warp_b, &self.table_b, sources.osc_b.position).filter(|_| heard_b);
        let period = spectral::period(self.sample_rate);
        let voice_routes = routes.voice();
        let modulating = voice_routes != 0 || self.moving != 0;
        // What every voice plays with before the mod matrix moves anything in
        // it: only while it moves something.
        let base = if modulating {
            Some(VoiceSettings {
                sources: *sources,
                filter: shaping.filter,
                filter_2: shaping.filter_2,
                envelope: shaping.envelope,
                envelope_2: mod_settings.envelope_2,
                envelope_3: mod_settings.envelope_3,
            })
        } else {
            None
        };
        // Every voice's moved values are worked out on the same samples, one
        // in every MOD_CONTROL_SAMPLES, and a note's on its first, and go
        // between linearly. The offsets go as far each time as they glide
        // in that many samples.
        let control = self.control_in == 0;
        self.control_in = if control { MOD_CONTROL_SAMPLES - 1 } else { self.control_in - 1 };
        #[allow(clippy::cast_precision_loss)]
        let control_step = mod_step * MOD_CONTROL_SAMPLES as f32;
        // Where each destination lies along its range, worked out only on a
        // sample a voice needs it.
        let mut normalized = None;
        let mod_mask = voice_routes | self.moving;
        let mut moving = 0;
        #[cfg(test)]
        let general_only = self.general_only;
        #[cfg(not(test))]
        let general_only = false;
        if modulating {
            self.unsettled = true;
        } else if self.unsettled || general_only {
            // Moved by nothing, a sounding voice's offsets glide from where
            // they are, and its next aim starts from the unmoved settings.
            // Once that is so, it stays so until a note starts or moves, or
            // the matrix moves something again.
            for (tone, mods) in self.tones.iter_mut().zip(&mut self.voice_mods) {
                if !tone.is_silent() {
                    tone.mods.settle();
                    mods.release();
                }
            }
            self.unsettled = false;
        }
        // A slot's cycles need readying while its Spectral is heard, and the
        // first sample after, when each sounding voice forgets them. After
        // that every sounding voice holds none: a note starts without any.
        // While the mod matrix moves something, a voice may hear Spectral
        // where the shared settings do not.
        let spectral_heard = [shared_recipe_a.is_some() || modulating, shared_recipe_b.is_some() || modulating];
        let ready_a = general_only || spectral_heard[0] || self.spectral_heard[0];
        let ready_b = general_only || spectral_heard[1] || self.spectral_heard[1];
        self.spectral_heard = spectral_heard;
        let mut mix = [0.0, 0.0];
        // The plain sound, and most of what plays: both slots wavetable
        // oscillators of one copy, unwarped, with no Spectral cycles to
        // forget, nothing fading in any of them. Each voice then does what
        // the loop below does for it, in the same order, to the bit, without
        // asking at each step what is on. (A slot's wave times its share of
        // 1, all of it, is the wave itself.)
        let plain = !general_only
            && !modulating
            && !stereo
            && warp_a.is_off()
            && warp_b.is_off()
            && self.granular_a == 0.0
            && self.granular_b == 0.0
            && !ready_a
            && !ready_b;
        if plain {
            let [osc_a, osc_b, sub, noise] = shared_gains;
            for (i, tone) in self.tones.iter_mut().enumerate() {
                if tone.is_silent() {
                    continue;
                }
                let mut wave = 0.0;
                if osc_a != 0.0 {
                    wave += shared_places_a.read(&tone.osc_a[0]) * osc_a;
                }
                if osc_b != 0.0 {
                    wave += shared_places_b.read(&tone.osc_b[0]) * osc_b;
                }
                if sub != 0.0 {
                    wave += tone.sub.read() * sub;
                }
                let white = tone.noise.sample();
                if noise != 0.0 {
                    wave += white * noise;
                }
                let [left, right] = tone.tick([wave, wave], false, &shared_shape);
                mix[0] += left;
                mix[1] += right;
                if tone.is_silent() && !self.table.voices()[i].is_gated() {
                    self.table.mark_silent(i, sample_offset);
                }
            }
            self.table.flush_ends(ends);
            return [mix[0] * VOICE_GAIN, mix[1] * VOICE_GAIN];
        }
        for (i, tone) in self.tones.iter_mut().enumerate() {
            if tone.is_silent() {
                continue;
            }
            // The mod matrix in this voice: its offsets follow its slots, and
            // what it plays with is moved by them. Moved by nothing, it plays
            // with the shared settings, as every voice did before there was
            // a matrix.
            let mods = &mut self.voice_mods[i];
            let live = if let Some(base) = &base {
                let at_once = tone.mods.is_fresh();
                if control || at_once {
                    let (env_1, note, shared) = (tone.envelope.level(), &tone.sources, &self.shared);
                    let value = |source: modulation::Source| source.value(env_1, note, shared);
                    tone.mods.follow(routes, voice_routes, value, control_step);
                    let normalized = normalized.get_or_insert_with(|| normalize(base, mod_mask));
                    let target = base.moved(&tone.mods, normalized);
                    mods.aim(tone.mods.live(), base, &target, sample_rate, at_once);
                }
                mods.glides.held
            } else {
                0
            };
            moving |= live;
            // What the voice plays with, if the matrix moves anything in it.
            let own = match &base {
                Some(base) if live != 0 => Some(mods.glides.settings(base)),
                _ => None,
            };
            let slots = own.as_ref().map_or(sources, |own| &own.sources);
            let [osc_a, osc_b, sub, noise] = if live == 0 { shared_gains } else { slots.gains() };
            if live != 0 {
                self.reading[0] |= osc_a != 0.0 && self.granular_a > 0.0;
                self.reading[1] |= osc_b != 0.0 && self.granular_b > 0.0;
            }
            let own_places_a;
            let own_places_b;
            let places_a = if live & POSITION[0] == 0 {
                &shared_places_a
            } else {
                own_places_a = self.table_a.places(tables, slots.osc_a.position);
                &own_places_a
            };
            let places_b = if live & POSITION[1] == 0 {
                &shared_places_b
            } else {
                own_places_b = self.table_b.places(tables, slots.osc_b.position);
                &own_places_b
            };
            let own_warp_a;
            let own_warp_b;
            let [memo_a, memo_b] = &mut mods.warps;
            // Off alone, with no other mode fading, takes no amount: moved in
            // its amount, a voice warps as every voice does.
            let warp_a = if live & WARP_AMOUNT[0] == 0 || (!general_only && self.warp_a.is_only(WARP_OFF)) {
                &warp_a
            } else {
                own_warp_a = Warping::new(&self.warp_a, slots.osc_a.warp_amount, memo_a);
                &own_warp_a
            };
            let warp_b = if live & WARP_AMOUNT[1] == 0 || (!general_only && self.warp_b.is_only(WARP_OFF)) {
                &warp_b
            } else {
                own_warp_b = Warping::new(&self.warp_b, slots.osc_b.warp_amount, memo_b);
                &own_warp_b
            };
            let (recipe_a, recipe_b) = if live == 0 {
                (shared_recipe_a, shared_recipe_b)
            } else {
                let (heard_a, heard_b) = (is_heard(osc_a, self.granular_a), is_heard(osc_b, self.granular_b));
                let (position_a, position_b) = (slots.osc_a.position, slots.osc_b.position);
                (
                    spectral_recipe(warp_a, &self.table_a, position_a).filter(|_| heard_a),
                    spectral_recipe(warp_b, &self.table_b, position_b).filter(|_| heard_b),
                )
            };
            let own_shape;
            let shape = if let Some(settings) = &own {
                let mut moved = shared_shape;
                let coefficients = &mut mods.coefficients;
                if live & FILTER_1 != 0 {
                    moved.filter = coefficients.filter(&settings.filter);
                }
                if live & FILTER_2 != 0
                    && let Some(routing) = &mut moved.routing
                {
                    routing.ladder = coefficients.ladder(&settings.filter_2);
                }
                moved.envelope = settings.envelope;
                moved.modulation.envelope_2 = settings.envelope_2;
                moved.modulation.envelope_3 = settings.envelope_3;
                mods.advance();
                own_shape = moved;
                &own_shape
            } else {
                &shared_shape
            };
            let [cycles_a, cycles_b] = &mut self.cycles[i];
            let resynth = &mut self.resynth;
            if ready_a {
                ready_cycles(cycles_a, recipe_a, &tone.osc_a, unison_a.reading, resynth, &tables, period);
            }
            if ready_b {
                ready_cycles(cycles_b, recipe_b, &tone.osc_b, unison_b.reading, resynth, &tables, period);
            }
            let (cycles_a, cycles_b) = (&*cycles_a, &*cycles_b);
            let [cloud_a, cloud_b] = &mut self.clouds[i];
            // A source turned all the way down is not read at all. FM reads
            // the other slot's plain wavetable wave, whatever its level or
            // mode, and never its warped wave, so the two never feed back.
            // `wave` is what plays the same on both sides, `wide` what a slot
            // in unison adds to each side.
            let mut wave = 0.0;
            let mut wide = [0.0, 0.0];
            if osc_a != 0.0 {
                let (slot, granular) = (&slots.osc_a, self.granular_a);
                if single_a {
                    let other = || places_b.read(&tone.osc_a[0]);
                    let (osc, cloud) = (&tone.osc_a[0], &mut *cloud_a);
                    wave += slot_wave(
                        slot,
                        granular,
                        places_a,
                        warp_a,
                        other,
                        &feed_a,
                        osc,
                        cycles_a,
                        cloud,
                        sample_rate,
                    ) * osc_a;
                } else {
                    let other = |copy: usize| places_b.read(&tone.osc_a[copy]);
                    let (oscs, cloud) = (&tone.osc_a, &mut *cloud_a);
                    let [left, right] = wide_slot_wave(
                        slot,
                        granular,
                        places_a,
                        warp_a,
                        other,
                        &feed_a,
                        oscs,
                        unison_a,
                        cycles_a,
                        cloud,
                        sample_rate,
                    );
                    wide[0] += left * osc_a;
                    wide[1] += right * osc_a;
                }
            }
            if osc_b != 0.0 {
                let (slot, granular) = (&slots.osc_b, self.granular_b);
                if single_b {
                    let other = || places_a.read(&tone.osc_b[0]);
                    let (osc, cloud) = (&tone.osc_b[0], &mut *cloud_b);
                    wave += slot_wave(
                        slot,
                        granular,
                        places_b,
                        warp_b,
                        other,
                        &feed_b,
                        osc,
                        cycles_b,
                        cloud,
                        sample_rate,
                    ) * osc_b;
                } else {
                    let other = |copy: usize| places_a.read(&tone.osc_b[copy]);
                    let (oscs, cloud) = (&tone.osc_b, &mut *cloud_b);
                    let [left, right] = wide_slot_wave(
                        slot,
                        granular,
                        places_b,
                        warp_b,
                        other,
                        &feed_b,
                        oscs,
                        unison_b,
                        cycles_b,
                        cloud,
                        sample_rate,
                    );
                    wide[0] += left * osc_b;
                    wide[1] += right * osc_b;
                }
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
            let input = if stereo { [wave + wide[0], wave + wide[1]] } else { [wave, wave] };
            let [left, right] = tone.tick(input, stereo, shape);
            mix[0] += left;
            mix[1] += right;
            if tone.is_silent() && !self.table.voices()[i].is_gated() {
                self.table.mark_silent(i, sample_offset);
            }
        }
        self.moving = moving;
        self.table.flush_ends(ends);
        [mix[0] * VOICE_GAIN, mix[1] * VOICE_GAIN]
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
                let all = Tables { factory: self.wavetables, imports: &self.imports };
                let frames = all.get(tables.playing).frames();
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
                    let cloud = &self.clouds[voice][slot];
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

    /// [`WARP_OFF`] is Off's index, which the voice loop takes as taking no
    /// amount.
    #[test]
    fn warp_off_is_off() {
        assert_eq!(crate::warp::WarpMode::Off.to_index(), WARP_OFF);
        assert!(Warp::new(WARP_OFF, 0.7).is_off());
    }

    /// One copy is the note at its own pitch, in the middle, at a gain of
    /// exactly 1. Two to eight lie evenly and symmetrically from the
    /// flattest and leftmost to the sharpest and rightmost, out to the
    /// curves' detune and spread, which grow with the count; and together
    /// they keep the power of one copy on each side.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn unison_copies_lie_on_their_curves() {
        assert_eq!(unison_copy(1, 0), (1.0, [1.0, 1.0]));
        for voices in 2..=MAX_UNISON {
            assert!(UNISON_DETUNE_CENTS[voices] > UNISON_DETUNE_CENTS[voices - 1]);
            assert!(UNISON_SPREAD[voices] > UNISON_SPREAD[voices - 1] && UNISON_SPREAD[voices] < 1.0);
            let copies: Vec<(f32, [f32; 2])> = (0..voices).map(|copy| unison_copy(voices, copy)).collect();
            let cents: Vec<f32> = copies.iter().map(|(ratio, _)| 1200.0 * ratio.log2()).collect();
            // The pan, from the gains: (r^2 - l^2) / (r^2 + l^2).
            let pans: Vec<f32> = copies.iter().map(|(_, [l, r])| (r * r - l * l) / (r * r + l * l)).collect();
            let gap = 2.0 / (voices - 1) as f32;
            for copy in 0..voices {
                let t = -1.0 + gap * copy as f32;
                let what = format!("{voices} copies, copy {copy}");
                assert!((cents[copy] - t * UNISON_DETUNE_CENTS[voices]).abs() < 1e-3, "{what}: {} cents", cents[copy]);
                assert!((pans[copy] - t * UNISON_SPREAD[voices]).abs() < 1e-5, "{what}: panned to {}", pans[copy]);
                assert!((cents[copy] + cents[voices - 1 - copy]).abs() < 1e-3, "{what}: not symmetric");
            }
            for side in 0..2 {
                let power: f32 = copies.iter().map(|(_, gains)| gains[side] * gains[side]).sum();
                assert!((power - 1.0).abs() < 1e-5, "{voices} copies, side {side}: power {power}");
            }
        }
        // The start phases: copy 0 at the start, no two the same.
        assert_eq!(UNISON_START_PHASES[0], 0.0);
        for (i, a) in UNISON_START_PHASES.iter().enumerate() {
            assert!((0.0..1.0).contains(a));
            assert!(UNISON_START_PHASES[i + 1..].iter().all(|b| (a - b).abs() > 0.05), "copy {i} starts with another");
        }
    }

    /// A change of the unison moves each copy's gain in a straight line to
    /// its new place, by the fade a sample, while copies that leave fade out
    /// before they stop being read; with nothing heard it goes at once. Back
    /// at one copy, it is the one oscillator again.
    #[test]
    fn the_unison_fades_from_one_count_to_another() {
        let mut unison = Unison::default();
        assert!(unison.is_single());
        assert!(!unison.follow(1, true, 0.1), "nothing changed");
        assert!(unison.follow(3, true, 0.1));
        assert_eq!((unison.voices, unison.reading), (3, 3));
        assert!(!unison.is_single());
        // One step of the fade: copy 0 down from 1, the new copies up from 0.
        assert!(unison.gains[0].iter().all(|&gain| (gain - 0.9).abs() < 1e-6), "{:?}", unison.gains[0]);
        assert!(unison.gains[1].iter().all(|&gain| (gain - 0.1).abs() < 1e-6), "{:?}", unison.gains[1]);
        for _ in 0..10 {
            unison.follow(3, true, 0.1);
        }
        assert_eq!(unison.gains, unison.targets);
        assert!(unison.ratios[0] < 1.0 && unison.ratios[1] == 1.0 && unison.ratios[2] > 1.0);

        // Back to one: copies 1 and 2 still read while they fade out.
        assert!(unison.follow(1, true, 0.1));
        assert_eq!((unison.voices, unison.reading), (1, 3));
        assert_eq!(unison.ratios[0], 1.0);
        for _ in 0..10 {
            unison.follow(1, true, 0.1);
        }
        assert_eq!(unison.reading, 1);
        assert!(unison.is_single());

        // Unheard, a change goes at once; and a count past the ends is the
        // nearest end.
        assert!(unison.follow(20, false, 0.1));
        assert_eq!((unison.voices, unison.reading), (MAX_UNISON, MAX_UNISON));
        assert_eq!(unison.gains, unison.targets);
        assert!(unison.follow(0, false, 0.1));
        assert!(unison.is_single());
    }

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
