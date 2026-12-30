//! Stratum — a polyphonic wavetable and granular synth: a CLAP instrument on
//! AURA.
//!
//! For now: MIDI notes in, two oscillator slots (Osc A and Osc B), each playing
//! its wavetable as a wavetable oscillator, warped or not and in unison of 1
//! to 8 copies or not, or as a cloud of grains read from the table or from a
//! sample loaded into the slot, a sub oscillator and noise out, mixed in each
//! of 16 voices (or one, in Mono and Legato) and shaped by filter 1, filter 2
//! (off to begin with) and the amp envelope. The modulation sources
//! (`src/modulation.rs`) move them through a 16-slot mod matrix
//! (`src/mod_matrix.rs`), empty to begin with. A delay and then a reverb
//! (`src/effects.rs`) play on the voices' mix before the master level, both
//! off to begin with. Twenty-one factory presets
//! (`src/presets.rs`) set them up. Each slot can also play a wavetable
//! imported from a WAV file (`src/table_import.rs`). The plugin state keeps
//! any loaded sample and imported table (`src/saved_sample.rs`). `vision.md`
//! says what is built so far.
//!
//! ```bash
//! cargo aura build --clap --release
//! cargo aura install --clap --release
//! ```

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use aura::prelude::*;
use aura::{MidiStatus, UmpEvent, NOTE_UNSPECIFIED};

mod delay;
mod displays;
mod editor;
mod effects;
mod envelope;
mod factory_tables;
mod fft;
mod file_chooser;
mod filter;
mod first_frame;
mod grain_view;
// Some of the engine's measurements are read only by the tests.
#[cfg_attr(not(test), allow(dead_code))]
mod granular;
mod meter;
// Some of the matrix's measurements are read only by the tests.
#[cfg_attr(not(test), allow(dead_code))]
mod mod_matrix;
// Some of the sources' measurements are read only by the tests.
#[cfg_attr(not(test), allow(dead_code))]
mod modulation;
mod oscillator;
mod presets;
mod reverb;
// The faceplate's LOAD key loads a sample through
// `StratumParams::load_sample`; some of the bank's other ways in are for the
// tests.
#[cfg_attr(not(test), allow(dead_code))]
mod sample;
mod saved_sample;
mod spectral;
mod synth;
// Each oscillator's LOAD key imports a wavetable through
// `StratumParams::load_table`; some of the bank's other ways in are for the
// tests.
#[cfg_attr(not(test), allow(dead_code))]
mod table_import;
// The whole plugin played through its CLAP entry, as a host plays it.
#[cfg(all(test, feature = "clap"))]
mod hosted_render;
#[cfg(test)]
mod test_support;
#[cfg_attr(not(test), allow(dead_code))]
mod wav;
mod warp;
mod wavetable;

use crate::effects::{DelaySettings, ReverbSettings};
use crate::envelope::Adsr;
use crate::factory_tables::TableChoice;
use crate::filter::{Filter2Settings, FilterRouting, FilterSettings, FilterType};
use crate::grain_view::GrainView;
use crate::granular::{GrainSettings, Window};
use crate::meter::OutputMeter;
use crate::mod_matrix::{ModDestination, ModSource, Routes, Slot as ModSlot, MOD_SLOTS};
use crate::modulation::{LfoSettings, LfoShape, ModSettings, Source, LFOS, MACROS};
use crate::sample::{LoadError, Loaded, SampleBank};
use crate::synth::{GrainSource, Osc, OscMode, Shaping, Sources, Synth, TableSource, VoiceMode, MAX_VOICES};
use crate::table_import::{Import, ImportError, TableBank};
use crate::warp::WarpMode;

/// The output's fixed gain, after the delay, the reverb and the master
/// level. Each voice keeps to a sixteenth of full scale and each source to a
/// quarter of that (`src/synth.rs`), which on its own leaves one note on the
/// default patch near −42 dBFS. This lifts every patch by the same amount,
/// about +1.6 dB, so the factory presets keep their balance, as far as the
/// loudest of them allows: at the default master Level (0.8), a stack of 16
/// full-velocity notes with 8 unison copies in each oscillator on Folded
/// Growl Bass, the loudest case measured, peaks just under −1 dBFS, so no
/// larger gain fits. Turning MASTER fully up adds up to about +1.9 dB on top
/// of that. `src/hosted_render.rs` checks one default note's level and that
/// ceiling, at the default Level.
pub(crate) const OUTPUT_GAIN: f32 = 1.2;

// ---------------------------------------------------------------------------
// Params
// ---------------------------------------------------------------------------

#[derive(Params)]
pub struct StratumParams {
    /// Which wavetable Osc A plays.
    #[param(id = 100, name = "Osc A Table", group = "Osc A", default = 0)]
    pub osc_a_table: EnumParam<TableChoice>,

    /// Whether Osc A plays its factory table, as Osc A Table picks it, or
    /// the table imported into Osc A from a WAV file
    /// ([`Self::load_table`]). While none is imported, it plays the factory
    /// table either way. Factory to begin with, so a new instance, every
    /// project saved before there was a choice, and every factory preset,
    /// sounds as it did. Grains from the table read the one it plays.
    #[param(id = 101, name = "Osc A Table Source", group = "Osc A", default = 0)]
    pub osc_a_table_source: EnumParam<TableSource>,

    /// Where in its table Osc A is: 0 is the first frame, 1 the last.
    #[param(
        id = 110,
        name = "Osc A Position",
        group = "Osc A",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub osc_a_position: FloatParam,

    /// How Osc A's wavetable oscillator reads its cycle (`src/warp.rs`). Off
    /// to begin with, so a new instance, and every project saved before
    /// there were warps, sounds as it did. Grains ignore it.
    #[param(id = 112, name = "Osc A Warp Mode", group = "Osc A", default = 0)]
    pub osc_a_warp_mode: EnumParam<WarpMode>,

    /// How far Osc A's warp goes: the WARP knob. Off ignores it.
    #[param(
        id = 113,
        name = "Osc A Warp Amount",
        group = "Osc A",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub osc_a_warp_amount: FloatParam,

    #[param(
        id = 120,
        name = "Osc A Level",
        group = "Osc A",
        range = "linear(0, 1)",
        default = 0.8,
        smooth = "linear(10)"
    )]
    pub osc_a_level: FloatParam,

    /// How many copies of Osc A's wavetable oscillator each note plays, in
    /// unison: the UNISON knob. The copies are detuned and spread across the
    /// stereo field by fixed curves of how many there are (`src/synth.rs`).
    /// One to begin with, so a new instance, and every project saved before
    /// there was unison, sounds as it did. Grains ignore it.
    #[param(id = 130, name = "Osc A Unison", group = "Osc A", range = "discrete(1, 8)", default = 1)]
    pub osc_a_unison: IntParam,

    /// Which wavetable Osc B plays.
    #[param(id = 150, name = "Osc B Table", group = "Osc B", default = 0)]
    pub osc_b_table: EnumParam<TableChoice>,

    /// Whether Osc B plays its factory table or the table imported into
    /// Osc B, as Osc A's Table Source does for Osc A.
    #[param(id = 151, name = "Osc B Table Source", group = "Osc B", default = 0)]
    pub osc_b_table_source: EnumParam<TableSource>,

    /// Where in its table Osc B is: 0 is the first frame, 1 the last.
    #[param(
        id = 160,
        name = "Osc B Position",
        group = "Osc B",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub osc_b_position: FloatParam,

    /// How Osc B's wavetable oscillator reads its cycle, as Osc A's Warp Mode
    /// does Osc A's. Off to begin with.
    #[param(id = 162, name = "Osc B Warp Mode", group = "Osc B", default = 0)]
    pub osc_b_warp_mode: EnumParam<WarpMode>,

    /// How far Osc B's warp goes. Off ignores it.
    #[param(
        id = 163,
        name = "Osc B Warp Amount",
        group = "Osc B",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub osc_b_warp_amount: FloatParam,

    /// Off to begin with, so a new instance plays Osc A alone.
    #[param(
        id = 170,
        name = "Osc B Level",
        group = "Osc B",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub osc_b_level: FloatParam,

    /// How many copies of Osc B's wavetable oscillator each note plays, as
    /// Osc A's Unison does Osc A's. One to begin with.
    #[param(id = 180, name = "Osc B Unison", group = "Osc B", range = "discrete(1, 8)", default = 1)]
    pub osc_b_unison: IntParam,

    // The granular block, 200 to 299: Osc A's settings at 200, 210 and so on
    // up to 290, and Osc B's the same setting five above each; Osc A's Grain
    // Source at 201, and Osc B's at 206. They change nothing while their slot
    // is in wavetable mode.

    /// Whether Osc A plays its wavetable as a wavetable oscillator or as a
    /// cloud of grains read from the table. A wavetable to begin with, so a
    /// new instance, and every project saved before there was a choice,
    /// sounds as it did.
    #[param(id = 200, name = "Osc A Mode", group = "Osc A Granular", default = 0)]
    pub gran_a_mode: EnumParam<OscMode>,

    /// Whether Osc A's grains read its wavetable or the sample loaded into
    /// Osc A. While no sample is loaded, they read the wavetable either way.
    /// The wavetable to begin with, so every project saved before there was
    /// a choice sounds as it did.
    #[param(id = 201, name = "Osc A Grain Source", group = "Osc A Granular", default = 0)]
    pub gran_a_source: EnumParam<GrainSource>,

    /// How long each of Osc A's grains lasts.
    #[param(
        id = 210,
        name = "Osc A Grain Size",
        group = "Osc A Granular",
        range = "log(5, 500)",
        default = 100.0,
        unit = "ms"
    )]
    pub gran_a_size: FloatParam,

    /// How many grains Osc A starts each second. Fewer start when more would
    /// sound at once than the 32 each note has room for.
    #[param(id = 220, name = "Osc A Grain Density", group = "Osc A Granular", range = "log(1, 200)", default = 20.0)]
    pub gran_a_density: FloatParam,

    /// Where in Osc A's table its grains start: 0 is the first frame, 1 the
    /// last. From there the read head travels on through the frames and
    /// back, unless frozen.
    #[param(id = 230, name = "Osc A Grain Position", group = "Osc A Granular", range = "linear(0, 1)", default = 0.0)]
    pub gran_a_position: FloatParam,

    /// How far each of Osc A's grains starts out of step with the wave's
    /// cycle, at random: at 1, anywhere in it.
    #[param(id = 240, name = "Osc A Grain Spray", group = "Osc A Granular", range = "linear(0, 1)", default = 0.0)]
    pub gran_a_spray: FloatParam,

    /// How far each of Osc A's grains is from the read head's frame, at
    /// random: at 1, anywhere in the table.
    #[param(id = 250, name = "Osc A Frame Spray", group = "Osc A Granular", range = "linear(0, 1)", default = 0.0)]
    pub gran_a_frame_spray: FloatParam,

    /// How far above the note, or below it, Osc A's grains play.
    #[param(
        id = 260,
        name = "Osc A Grain Pitch",
        group = "Osc A Granular",
        range = "linear(-24, 24)",
        default = 0.0,
        unit = "st"
    )]
    pub gran_a_pitch: FloatParam,

    /// How far each of Osc A's grains is from that pitch, at random,
    /// either way, in cents.
    #[param(
        id = 270,
        name = "Osc A Pitch Scatter",
        group = "Osc A Granular",
        range = "skewed(0, 1200, 0.5)",
        default = 0.0
    )]
    pub gran_a_scatter: FloatParam,

    /// The shape that fades each of Osc A's grains in and out.
    #[param(id = 280, name = "Osc A Grain Window", group = "Osc A Granular", default = 0)]
    pub gran_a_window: EnumParam<Window>,

    /// Stops Osc A's read head where it is, so its grains hold one
    /// moment of the table.
    #[param(id = 290, name = "Osc A Freeze", group = "Osc A Granular", default = false)]
    pub gran_a_freeze: BoolParam,

    /// Whether Osc B plays its wavetable as a wavetable oscillator or as a
    /// cloud of grains read from the table. A wavetable to begin with, so a
    /// new instance, and every project saved before there was a choice,
    /// sounds as it did.
    #[param(id = 205, name = "Osc B Mode", group = "Osc B Granular", default = 0)]
    pub gran_b_mode: EnumParam<OscMode>,

    /// Whether Osc B's grains read its wavetable or the sample loaded into
    /// Osc B. While no sample is loaded, they read the wavetable either way.
    #[param(id = 206, name = "Osc B Grain Source", group = "Osc B Granular", default = 0)]
    pub gran_b_source: EnumParam<GrainSource>,

    /// How long each of Osc B's grains lasts.
    #[param(
        id = 215,
        name = "Osc B Grain Size",
        group = "Osc B Granular",
        range = "log(5, 500)",
        default = 100.0,
        unit = "ms"
    )]
    pub gran_b_size: FloatParam,

    /// How many grains Osc B starts each second. Fewer start when more would
    /// sound at once than the 32 each note has room for.
    #[param(id = 225, name = "Osc B Grain Density", group = "Osc B Granular", range = "log(1, 200)", default = 20.0)]
    pub gran_b_density: FloatParam,

    /// Where in Osc B's table its grains start: 0 is the first frame, 1 the
    /// last. From there the read head travels on through the frames and
    /// back, unless frozen.
    #[param(id = 235, name = "Osc B Grain Position", group = "Osc B Granular", range = "linear(0, 1)", default = 0.0)]
    pub gran_b_position: FloatParam,

    /// How far each of Osc B's grains starts out of step with the wave's
    /// cycle, at random: at 1, anywhere in it.
    #[param(id = 245, name = "Osc B Grain Spray", group = "Osc B Granular", range = "linear(0, 1)", default = 0.0)]
    pub gran_b_spray: FloatParam,

    /// How far each of Osc B's grains is from the read head's frame, at
    /// random: at 1, anywhere in the table.
    #[param(id = 255, name = "Osc B Frame Spray", group = "Osc B Granular", range = "linear(0, 1)", default = 0.0)]
    pub gran_b_frame_spray: FloatParam,

    /// How far above the note, or below it, Osc B's grains play.
    #[param(
        id = 265,
        name = "Osc B Grain Pitch",
        group = "Osc B Granular",
        range = "linear(-24, 24)",
        default = 0.0,
        unit = "st"
    )]
    pub gran_b_pitch: FloatParam,

    /// How far each of Osc B's grains is from that pitch, at random,
    /// either way, in cents.
    #[param(
        id = 275,
        name = "Osc B Pitch Scatter",
        group = "Osc B Granular",
        range = "skewed(0, 1200, 0.5)",
        default = 0.0
    )]
    pub gran_b_scatter: FloatParam,

    /// The shape that fades each of Osc B's grains in and out.
    #[param(id = 285, name = "Osc B Grain Window", group = "Osc B Granular", default = 0)]
    pub gran_b_window: EnumParam<Window>,

    /// Stops Osc B's read head where it is, so its grains hold one
    /// moment of the table.
    #[param(id = 295, name = "Osc B Freeze", group = "Osc B Granular", default = false)]
    pub gran_b_freeze: BoolParam,

    /// Filter 1's cutoff. At the top to begin with, so a new instance plays
    /// through the filter open.
    #[param(
        id = 300,
        name = "Filter 1 Cutoff",
        group = "Filter 1",
        range = "log(20, 20000)",
        default = 20000.0,
        unit = "Hz",
        smooth = "log(10)"
    )]
    pub filt1_cutoff: FloatParam,

    /// From none (a Q of 0.71: flat up to the cutoff) to a sharp peak at the
    /// cutoff (a Q of 20).
    #[param(
        id = 310,
        name = "Filter 1 Resonance",
        group = "Filter 1",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub filt1_resonance: FloatParam,

    /// From none to the filter's input pushed 24 dB into a soft saturation.
    #[param(
        id = 320,
        name = "Filter 1 Drive",
        group = "Filter 1",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub filt1_drive: FloatParam,

    /// Low pass, high pass, band pass or notch.
    #[param(id = 330, name = "Filter 1 Type", group = "Filter 1", default = 0)]
    pub filt1_type: EnumParam<FilterType>,

    /// Filter 2's cutoff: a ladder-style four-pole low pass (`src/filter.rs`).
    /// At the top to begin with, so turning filter 2 on leaves the sound
    /// nearly as it was.
    #[param(
        id = 340,
        name = "Filter 2 Cutoff",
        group = "Filter 2",
        range = "log(20, 20000)",
        default = 20000.0,
        unit = "Hz",
        smooth = "log(10)"
    )]
    pub filt2_cutoff: FloatParam,

    /// From no feedback to just short of where the ladder rings on its own:
    /// at full, a sine at the cutoff 14 dB up and the lows 14 dB down, as a
    /// ladder's are.
    #[param(
        id = 350,
        name = "Filter 2 Resonance",
        group = "Filter 2",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub filt2_resonance: FloatParam,

    /// From none to the ladder's input pushed 24 dB into a soft saturation,
    /// inside its feedback loop, so it also tames the resonance.
    #[param(
        id = 360,
        name = "Filter 2 Drive",
        group = "Filter 2",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub filt2_drive: FloatParam,

    /// Series, filter 2 after filter 1; or Parallel, each filtering the mix,
    /// the voice half of each.
    #[param(id = 370, name = "Filter 2 Routing", group = "Filter 2", default = 0)]
    pub filt2_routing: EnumParam<FilterRouting>,

    /// Off to begin with: filter 2 is out of the signal path, so a new
    /// instance, and every project saved before there was a filter 2, plays
    /// exactly as it did. The faceplate's FILTER 2 power LED switches it.
    #[param(id = 380, name = "Filter 2 On", group = "Filter 2", default = false)]
    pub filt2_on: BoolParam,

    /// A sine an octave below the note. Off to begin with.
    #[param(
        id = 400,
        name = "Sub Level",
        group = "Sub",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub sub_level: FloatParam,

    /// White noise. Off to begin with.
    #[param(
        id = 410,
        name = "Noise Level",
        group = "Noise",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub noise_level: FloatParam,

    /// The amp envelope's time from silence to full level.
    #[param(
        id = 500,
        name = "Amp Attack",
        group = "Amp Envelope",
        range = "log(0.001, 10)",
        default = 0.005,
        unit = "s"
    )]
    pub amp_attack: FloatParam,

    /// Its time from full level down to the sustain level.
    #[param(
        id = 510,
        name = "Amp Decay",
        group = "Amp Envelope",
        range = "log(0.001, 10)",
        default = 0.2,
        unit = "s"
    )]
    pub amp_decay: FloatParam,

    /// The level it holds while the note is held.
    #[param(
        id = 520,
        name = "Amp Sustain",
        group = "Amp Envelope",
        range = "linear(0, 1)",
        default = 1.0,
        smooth = "linear(10)"
    )]
    pub amp_sustain: FloatParam,

    /// Its time from the level at the note-off down to silence.
    #[param(
        id = 530,
        name = "Amp Release",
        group = "Amp Envelope",
        range = "log(0.001, 10)",
        default = 0.02,
        unit = "s"
    )]
    pub amp_release: FloatParam,

    /// Envelope 2's time from silence to full level: a modulation source
    /// (`src/modulation.rs`), shaped as the amp envelope is, for the mod
    /// matrix to route.
    #[param(
        id = 540,
        name = "Env 2 Attack",
        group = "Envelope 2",
        range = "log(0.001, 10)",
        default = 0.005,
        unit = "s"
    )]
    pub env2_attack: FloatParam,

    /// Its time from full level down to the sustain level.
    #[param(
        id = 550,
        name = "Env 2 Decay",
        group = "Envelope 2",
        range = "log(0.001, 10)",
        default = 0.2,
        unit = "s"
    )]
    pub env2_decay: FloatParam,

    /// The level it holds while the note is held.
    #[param(
        id = 560,
        name = "Env 2 Sustain",
        group = "Envelope 2",
        range = "linear(0, 1)",
        default = 1.0,
        smooth = "linear(10)"
    )]
    pub env2_sustain: FloatParam,

    /// Its time from the level at the note-off down to silence.
    #[param(
        id = 570,
        name = "Env 2 Release",
        group = "Envelope 2",
        range = "log(0.001, 10)",
        default = 0.02,
        unit = "s"
    )]
    pub env2_release: FloatParam,

    /// Envelope 3's time from silence to full level: a modulation source, as
    /// Envelope 2 is.
    #[param(
        id = 580,
        name = "Env 3 Attack",
        group = "Envelope 3",
        range = "log(0.001, 10)",
        default = 0.005,
        unit = "s"
    )]
    pub env3_attack: FloatParam,

    /// Its time from full level down to the sustain level.
    #[param(
        id = 590,
        name = "Env 3 Decay",
        group = "Envelope 3",
        range = "log(0.001, 10)",
        default = 0.2,
        unit = "s"
    )]
    pub env3_decay: FloatParam,

    /// The level it holds while the note is held.
    #[param(
        id = 600,
        name = "Env 3 Sustain",
        group = "Envelope 3",
        range = "linear(0, 1)",
        default = 1.0,
        smooth = "linear(10)"
    )]
    pub env3_sustain: FloatParam,

    /// Its time from the level at the note-off down to silence.
    #[param(
        id = 610,
        name = "Env 3 Release",
        group = "Envelope 3",
        range = "log(0.001, 10)",
        default = 0.02,
        unit = "s"
    )]
    pub env3_release: FloatParam,

    /// LFO 1's rate: a modulation source (`src/modulation.rs`) shared by
    /// every voice, running freely from the start. It does not follow the
    /// host's tempo. For the mod matrix to route.
    #[param(
        id = 620,
        name = "LFO 1 Rate",
        group = "LFO 1",
        range = "log(0.01, 50)",
        default = 1.0,
        unit = "Hz"
    )]
    pub lfo1_rate: FloatParam,

    /// How much of its shape it gives, from none to all of it.
    #[param(
        id = 621,
        name = "LFO 1 Depth",
        group = "LFO 1",
        range = "linear(0, 1)",
        default = 1.0,
        smooth = "linear(10)"
    )]
    pub lfo1_depth: FloatParam,

    /// How far along its cycle its shape is moved.
    #[param(
        id = 622,
        name = "LFO 1 Phase",
        group = "LFO 1",
        range = "linear(0, 360)",
        default = 0.0,
        unit = "deg",
        smooth = "linear(10)"
    )]
    pub lfo1_phase: FloatParam,

    /// Its shape: Sine, Triangle, Saw Up, Saw Down, Square or Sample and
    /// Hold.
    #[param(id = 623, name = "LFO 1 Shape", group = "LFO 1", default = 0)]
    pub lfo1_shape: EnumParam<LfoShape>,

    /// LFO 2's rate: a modulation source, as LFO 1 is.
    #[param(
        id = 630,
        name = "LFO 2 Rate",
        group = "LFO 2",
        range = "log(0.01, 50)",
        default = 1.0,
        unit = "Hz"
    )]
    pub lfo2_rate: FloatParam,

    /// How much of its shape it gives, from none to all of it.
    #[param(
        id = 631,
        name = "LFO 2 Depth",
        group = "LFO 2",
        range = "linear(0, 1)",
        default = 1.0,
        smooth = "linear(10)"
    )]
    pub lfo2_depth: FloatParam,

    /// How far along its cycle its shape is moved.
    #[param(
        id = 632,
        name = "LFO 2 Phase",
        group = "LFO 2",
        range = "linear(0, 360)",
        default = 0.0,
        unit = "deg",
        smooth = "linear(10)"
    )]
    pub lfo2_phase: FloatParam,

    /// Its shape: Sine, Triangle, Saw Up, Saw Down, Square or Sample and
    /// Hold.
    #[param(id = 633, name = "LFO 2 Shape", group = "LFO 2", default = 0)]
    pub lfo2_shape: EnumParam<LfoShape>,

    /// LFO 3's rate: a modulation source, as LFO 1 is.
    #[param(
        id = 640,
        name = "LFO 3 Rate",
        group = "LFO 3",
        range = "log(0.01, 50)",
        default = 1.0,
        unit = "Hz"
    )]
    pub lfo3_rate: FloatParam,

    /// How much of its shape it gives, from none to all of it.
    #[param(
        id = 641,
        name = "LFO 3 Depth",
        group = "LFO 3",
        range = "linear(0, 1)",
        default = 1.0,
        smooth = "linear(10)"
    )]
    pub lfo3_depth: FloatParam,

    /// How far along its cycle its shape is moved.
    #[param(
        id = 642,
        name = "LFO 3 Phase",
        group = "LFO 3",
        range = "linear(0, 360)",
        default = 0.0,
        unit = "deg",
        smooth = "linear(10)"
    )]
    pub lfo3_phase: FloatParam,

    /// Its shape: Sine, Triangle, Saw Up, Saw Down, Square or Sample and
    /// Hold.
    #[param(id = 643, name = "LFO 3 Shape", group = "LFO 3", default = 0)]
    pub lfo3_shape: EnumParam<LfoShape>,

    /// Macro 1: a modulation source (`src/modulation.rs`) shared by every
    /// voice, for the mod matrix to route.
    #[param(
        id = 700,
        name = "Macro 1",
        group = "Macros",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub macro_1: FloatParam,

    /// Macro 2, as Macro 1.
    #[param(
        id = 701,
        name = "Macro 2",
        group = "Macros",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub macro_2: FloatParam,

    /// Macro 3, as Macro 1.
    #[param(
        id = 702,
        name = "Macro 3",
        group = "Macros",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub macro_3: FloatParam,

    /// Macro 4, as Macro 1.
    #[param(
        id = 703,
        name = "Macro 4",
        group = "Macros",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub macro_4: FloatParam,

    /// Mod slot 1's source (`src/mod_matrix.rs`): None to begin with, so
    /// the slot routes nothing, and a new instance, and every project saved
    /// before there was a matrix, plays as it did. The faceplate's MOD
    /// MATRIX sets it.
    #[param(id = 800, name = "Mod 1 Source", group = "Mod Matrix", default = 0)]
    pub mod1_source: EnumParam<ModSource>,

    /// What mod slot 1 moves: None to begin with.
    #[param(id = 801, name = "Mod 1 Destination", group = "Mod Matrix", default = 0)]
    pub mod1_destination: EnumParam<ModDestination>,

    /// How far mod slot 1 moves its destination, and which way: at 1 or -1,
    /// with its source at its full value, across the destination's whole
    /// range. 0 to begin with.
    #[param(
        id = 802,
        name = "Mod 1 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod1_amount: FloatParam,

    /// Mod slot 2's source, destination and amount, as slot 1's.
    #[param(id = 810, name = "Mod 2 Source", group = "Mod Matrix", default = 0)]
    pub mod2_source: EnumParam<ModSource>,
    #[param(id = 811, name = "Mod 2 Destination", group = "Mod Matrix", default = 0)]
    pub mod2_destination: EnumParam<ModDestination>,
    #[param(
        id = 812,
        name = "Mod 2 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod2_amount: FloatParam,

    /// Mod slot 3's source, destination and amount, as slot 1's.
    #[param(id = 820, name = "Mod 3 Source", group = "Mod Matrix", default = 0)]
    pub mod3_source: EnumParam<ModSource>,
    #[param(id = 821, name = "Mod 3 Destination", group = "Mod Matrix", default = 0)]
    pub mod3_destination: EnumParam<ModDestination>,
    #[param(
        id = 822,
        name = "Mod 3 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod3_amount: FloatParam,

    /// Mod slot 4's source, destination and amount, as slot 1's.
    #[param(id = 830, name = "Mod 4 Source", group = "Mod Matrix", default = 0)]
    pub mod4_source: EnumParam<ModSource>,
    #[param(id = 831, name = "Mod 4 Destination", group = "Mod Matrix", default = 0)]
    pub mod4_destination: EnumParam<ModDestination>,
    #[param(
        id = 832,
        name = "Mod 4 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod4_amount: FloatParam,

    /// Mod slot 5's source, destination and amount, as slot 1's.
    #[param(id = 840, name = "Mod 5 Source", group = "Mod Matrix", default = 0)]
    pub mod5_source: EnumParam<ModSource>,
    #[param(id = 841, name = "Mod 5 Destination", group = "Mod Matrix", default = 0)]
    pub mod5_destination: EnumParam<ModDestination>,
    #[param(
        id = 842,
        name = "Mod 5 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod5_amount: FloatParam,

    /// Mod slot 6's source, destination and amount, as slot 1's.
    #[param(id = 850, name = "Mod 6 Source", group = "Mod Matrix", default = 0)]
    pub mod6_source: EnumParam<ModSource>,
    #[param(id = 851, name = "Mod 6 Destination", group = "Mod Matrix", default = 0)]
    pub mod6_destination: EnumParam<ModDestination>,
    #[param(
        id = 852,
        name = "Mod 6 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod6_amount: FloatParam,

    /// Mod slot 7's source, destination and amount, as slot 1's.
    #[param(id = 860, name = "Mod 7 Source", group = "Mod Matrix", default = 0)]
    pub mod7_source: EnumParam<ModSource>,
    #[param(id = 861, name = "Mod 7 Destination", group = "Mod Matrix", default = 0)]
    pub mod7_destination: EnumParam<ModDestination>,
    #[param(
        id = 862,
        name = "Mod 7 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod7_amount: FloatParam,

    /// Mod slot 8's source, destination and amount, as slot 1's.
    #[param(id = 870, name = "Mod 8 Source", group = "Mod Matrix", default = 0)]
    pub mod8_source: EnumParam<ModSource>,
    #[param(id = 871, name = "Mod 8 Destination", group = "Mod Matrix", default = 0)]
    pub mod8_destination: EnumParam<ModDestination>,
    #[param(
        id = 872,
        name = "Mod 8 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod8_amount: FloatParam,

    /// Mod slot 9's source, destination and amount, as slot 1's.
    #[param(id = 880, name = "Mod 9 Source", group = "Mod Matrix", default = 0)]
    pub mod9_source: EnumParam<ModSource>,
    #[param(id = 881, name = "Mod 9 Destination", group = "Mod Matrix", default = 0)]
    pub mod9_destination: EnumParam<ModDestination>,
    #[param(
        id = 882,
        name = "Mod 9 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod9_amount: FloatParam,

    /// Mod slot 10's source, destination and amount, as slot 1's.
    #[param(id = 890, name = "Mod 10 Source", group = "Mod Matrix", default = 0)]
    pub mod10_source: EnumParam<ModSource>,
    #[param(id = 891, name = "Mod 10 Destination", group = "Mod Matrix", default = 0)]
    pub mod10_destination: EnumParam<ModDestination>,
    #[param(
        id = 892,
        name = "Mod 10 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod10_amount: FloatParam,

    /// Mod slot 11's source, destination and amount, as slot 1's.
    #[param(id = 900, name = "Mod 11 Source", group = "Mod Matrix", default = 0)]
    pub mod11_source: EnumParam<ModSource>,
    #[param(id = 901, name = "Mod 11 Destination", group = "Mod Matrix", default = 0)]
    pub mod11_destination: EnumParam<ModDestination>,
    #[param(
        id = 902,
        name = "Mod 11 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod11_amount: FloatParam,

    /// Mod slot 12's source, destination and amount, as slot 1's.
    #[param(id = 910, name = "Mod 12 Source", group = "Mod Matrix", default = 0)]
    pub mod12_source: EnumParam<ModSource>,
    #[param(id = 911, name = "Mod 12 Destination", group = "Mod Matrix", default = 0)]
    pub mod12_destination: EnumParam<ModDestination>,
    #[param(
        id = 912,
        name = "Mod 12 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod12_amount: FloatParam,

    /// Mod slot 13's source, destination and amount, as slot 1's.
    #[param(id = 920, name = "Mod 13 Source", group = "Mod Matrix", default = 0)]
    pub mod13_source: EnumParam<ModSource>,
    #[param(id = 921, name = "Mod 13 Destination", group = "Mod Matrix", default = 0)]
    pub mod13_destination: EnumParam<ModDestination>,
    #[param(
        id = 922,
        name = "Mod 13 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod13_amount: FloatParam,

    /// Mod slot 14's source, destination and amount, as slot 1's.
    #[param(id = 930, name = "Mod 14 Source", group = "Mod Matrix", default = 0)]
    pub mod14_source: EnumParam<ModSource>,
    #[param(id = 931, name = "Mod 14 Destination", group = "Mod Matrix", default = 0)]
    pub mod14_destination: EnumParam<ModDestination>,
    #[param(
        id = 932,
        name = "Mod 14 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod14_amount: FloatParam,

    /// Mod slot 15's source, destination and amount, as slot 1's.
    #[param(id = 940, name = "Mod 15 Source", group = "Mod Matrix", default = 0)]
    pub mod15_source: EnumParam<ModSource>,
    #[param(id = 941, name = "Mod 15 Destination", group = "Mod Matrix", default = 0)]
    pub mod15_destination: EnumParam<ModDestination>,
    #[param(
        id = 942,
        name = "Mod 15 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod15_amount: FloatParam,

    /// Mod slot 16's source, destination and amount, as slot 1's.
    #[param(id = 950, name = "Mod 16 Source", group = "Mod Matrix", default = 0)]
    pub mod16_source: EnumParam<ModSource>,
    #[param(id = 951, name = "Mod 16 Destination", group = "Mod Matrix", default = 0)]
    pub mod16_destination: EnumParam<ModDestination>,
    #[param(
        id = 952,
        name = "Mod 16 Amount",
        group = "Mod Matrix",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub mod16_amount: FloatParam,

    /// How notes share the 16 voices (`src/synth.rs`): Poly, each note in a
    /// voice of its own; Mono, one note at a time, the newest held, each
    /// note starting the envelope again; or Legato, one note at a time,
    /// changing only the pitch while a note is held. Letting go of the
    /// newest note goes back to the newest note still held. Poly to begin
    /// with, so a new instance, and every project saved before there was a
    /// choice, plays as it did. The faceplate's MASTER section's POLY, MONO
    /// and LEGATO keys set it.
    #[param(id = 1010, name = "Voice Mode", group = "Voice", default = 0)]
    pub voice_mode: EnumParam<VoiceMode>,

    /// The reverb's size (`src/reverb.rs`): how far every delay in its plate
    /// is scaled, from half its length at 0, through the plate as designed
    /// at 0.5, to twice its length at 1. It glides, so moving it bends the
    /// tail's pitch a little instead of clicking. The faceplate's REVERB
    /// SIZE.
    #[param(
        id = 960,
        name = "Reverb Size",
        group = "Reverb",
        range = "linear(0, 1)",
        default = 0.5,
        smooth = "linear(200)"
    )]
    pub reverb_size: FloatParam,

    /// The reverb's decay: how long its tail takes to fall 60 dB at low
    /// frequencies, whatever the size. The highs die sooner.
    #[param(
        id = 961,
        name = "Reverb Decay",
        group = "Reverb",
        range = "log(0.3, 12)",
        default = 2.0,
        unit = "s",
        smooth = "linear(50)"
    )]
    pub reverb_decay: FloatParam,

    /// A high shelf on the reverb at 1.5 kHz: −1 takes 12 dB off above it, 0
    /// is flat and 1 adds 12 dB.
    #[param(
        id = 962,
        name = "Reverb Tone",
        group = "Reverb",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub reverb_tone: FloatParam,

    /// How much reverb is heard: the dry sound stays at full level up to
    /// 0.5 while the reverb rises to full, then falls to silence at 1, all
    /// reverb. 0 to begin with: even switched on, the dry sound then passes
    /// through to the bit.
    #[param(
        id = 963,
        name = "Reverb Mix",
        group = "Reverb",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub reverb_mix: FloatParam,

    /// The reverb's power switch: the faceplate's REVERB power LED. Off to
    /// begin with, so the reverb is not run at all and a new instance, and
    /// every project saved before there was a reverb, plays exactly as it
    /// did. Switching it fades the reverb in or out over 10 ms; switched on
    /// again, it starts from silence.
    #[param(id = 964, name = "Reverb On", group = "Reverb", default = false)]
    pub reverb_on: BoolParam,

    /// How long until each of the delay's repeats (`src/delay.rs`). It
    /// glides, and the repeats are read between samples, so moving it bends
    /// their pitch like a tape echo instead of clicking.
    #[param(
        id = 970,
        name = "Delay Time",
        group = "Delay",
        range = "log(10, 1000)",
        default = 375.0,
        unit = "ms",
        smooth = "linear(100)"
    )]
    pub delay_time: FloatParam,

    /// How much of each repeat comes round again: 0 is one repeat. It stops
    /// short of 1, so the repeats always die away.
    #[param(
        id = 971,
        name = "Delay Feedback",
        group = "Delay",
        range = "linear(0, 0.95)",
        default = 0.35,
        smooth = "linear(10)"
    )]
    pub delay_feedback: FloatParam,

    /// A filter on every repeat, inside the feedback, so each is filtered
    /// again: below 0 a low pass, down to 1 kHz at −1, darkens the repeats;
    /// above 0 a high pass, up to 1 kHz at 1, thins them; 0 leaves them
    /// unfiltered.
    #[param(
        id = 972,
        name = "Delay Tone",
        group = "Delay",
        range = "linear(-1, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub delay_tone: FloatParam,

    /// How much of the repeats is heard, by the reverb's Mix law. 0 to begin
    /// with: even switched on, the dry sound then passes through to the bit.
    #[param(
        id = 973,
        name = "Delay Mix",
        group = "Delay",
        range = "linear(0, 1)",
        default = 0.0,
        smooth = "linear(10)"
    )]
    pub delay_mix: FloatParam,

    /// The delay's power switch: the faceplate's DELAY power LED. Off to
    /// begin with, as the reverb's is. The delay plays before the reverb, so
    /// the reverb takes in its repeats.
    #[param(id = 974, name = "Delay On", group = "Delay", default = false)]
    pub delay_on: BoolParam,

    /// The master level.
    #[param(
        id = 1000,
        name = "Level",
        range = "linear(0, 1)",
        default = 0.8,
        smooth = "linear(10)"
    )]
    pub level: FloatParam,

    /// The output's peak, from the audio thread to the faceplate's MASTER
    /// meter. Not a parameter: hosts never see it and it is not saved.
    #[skip]
    pub meter: OutputMeter,

    /// What each slot's grains are doing, from the audio thread to the
    /// faceplate's grain screen (`src/grain_view.rs`). Not a parameter:
    /// hosts never see it and it is not saved.
    #[skip]
    pub grain_view: GrainView,

    /// The samples loaded into Osc A and Osc B, from the loader thread to the
    /// audio thread (`src/sample.rs`). Not a parameter: hosts never see it.
    /// The plugin state keeps the samples in `sample_a` and `sample_b`.
    #[skip]
    pub samples: SampleBank,

    /// Osc A's sample as the plugin state keeps it (`src/saved_sample.rs`),
    /// or empty for none. Not a parameter: AURA saves it with the project,
    /// under this key. [`Self::load_sample_bytes`] writes it, and
    /// [`Self::restore_samples`] reads it back.
    #[persist = "sample_a"]
    sample_a: Mutex<String>,

    /// Osc B's sample as the plugin state keeps it: as `sample_a` is Osc A's.
    #[persist = "sample_b"]
    sample_b: Mutex<String>,

    /// For each slot, the key (`saved_sample::key`) of the saved sample the
    /// bank was last brought in line with, so none is decoded twice.
    #[skip]
    restored: [Mutex<Option<u64>>; sample::SLOTS],

    /// The tables imported into Osc A and Osc B, from the loader thread to
    /// the audio thread (`src/table_import.rs`). Not a parameter: hosts
    /// never see it. The plugin state keeps the tables in `table_a` and
    /// `table_b`.
    #[skip]
    pub tables: TableBank,

    /// The frames of the table imported into Osc A, as the plugin state
    /// keeps them, in the text form a sample is kept in
    /// (`src/saved_sample.rs`), or empty for none. Not a parameter: AURA
    /// saves it with the project, under this key. [`Self::load_table_bytes`]
    /// writes it, and [`Self::restore_samples`] reads it back.
    #[persist = "table_a"]
    table_a: Mutex<String>,

    /// Osc B's imported table as the plugin state keeps it: as `table_a` is
    /// Osc A's.
    #[persist = "table_b"]
    table_b: Mutex<String>,

    /// For each slot, the key (`saved_sample::key`) of the saved table the
    /// bank was last brought in line with, so none is built twice.
    #[skip]
    restored_tables: [Mutex<Option<u64>>; sample::SLOTS],

    /// Whether [`Self::restore_samples_in_background`]'s thread is running.
    #[skip]
    restoring: AtomicBool,
}

/// One mod slot's Source, Destination and Amount parameters.
type ModSlotParams<'a> = (&'a EnumParam<ModSource>, &'a EnumParam<ModDestination>, &'a FloatParam);

impl StratumParams {
    /// Each mod slot's parameters, slot 1 first.
    fn mod_slots(&self) -> [ModSlotParams<'_>; MOD_SLOTS] {
        [
            (&self.mod1_source, &self.mod1_destination, &self.mod1_amount),
            (&self.mod2_source, &self.mod2_destination, &self.mod2_amount),
            (&self.mod3_source, &self.mod3_destination, &self.mod3_amount),
            (&self.mod4_source, &self.mod4_destination, &self.mod4_amount),
            (&self.mod5_source, &self.mod5_destination, &self.mod5_amount),
            (&self.mod6_source, &self.mod6_destination, &self.mod6_amount),
            (&self.mod7_source, &self.mod7_destination, &self.mod7_amount),
            (&self.mod8_source, &self.mod8_destination, &self.mod8_amount),
            (&self.mod9_source, &self.mod9_destination, &self.mod9_amount),
            (&self.mod10_source, &self.mod10_destination, &self.mod10_amount),
            (&self.mod11_source, &self.mod11_destination, &self.mod11_amount),
            (&self.mod12_source, &self.mod12_destination, &self.mod12_amount),
            (&self.mod13_source, &self.mod13_destination, &self.mod13_amount),
            (&self.mod14_source, &self.mod14_destination, &self.mod14_amount),
            (&self.mod15_source, &self.mod15_destination, &self.mod15_amount),
            (&self.mod16_source, &self.mod16_destination, &self.mod16_amount),
        ]
    }

    /// Slot `slot`'s sample as the plugin state keeps it: 0 for Osc A, 1 for
    /// Osc B.
    fn saved_sample(&self, slot: usize) -> &Mutex<String> {
        if slot == 0 { &self.sample_a } else { &self.sample_b }
    }

    /// Slot `slot`'s imported table as the plugin state keeps it: 0 for
    /// Osc A, 1 for Osc B.
    fn saved_table(&self, slot: usize) -> &Mutex<String> {
        if slot == 0 { &self.table_a } else { &self.table_b }
    }

    /// Reads the WAV file at `path` into oscillator slot `slot` (0 for Osc A,
    /// 1 for Osc B) on a thread of its own, as [`Self::load_sample_bytes`]
    /// does. The returned handle gives what was loaded, or why nothing was.
    /// The faceplate's LOAD key calls it.
    ///
    /// # Errors
    ///
    /// The system's error if the loader thread could not be started.
    pub fn load_sample(
        params: &Arc<Self>,
        slot: usize,
        path: impl Into<PathBuf>,
    ) -> io::Result<JoinHandle<Result<Loaded, LoadError>>> {
        let params = Arc::clone(params);
        let path = path.into();
        std::thread::Builder::new().name("stratum-sample-load".into()).spawn(move || -> Result<Loaded, LoadError> {
            let bytes = sample::read_file(&path)?;
            params.load_sample_bytes(slot, &bytes, path)
        })
    }

    /// Decodes the WAV file held in `bytes`, which came from `path`, into
    /// slot `slot`, and keeps it in the plugin state, so a saved project
    /// reloads with it. Playing notes carry on: the new sample comes in
    /// grain by grain (`src/sample.rs`). Not for the audio thread.
    ///
    /// # Errors
    ///
    /// A [`LoadError::Wav`] if `bytes` is not a WAV file this plugin reads.
    /// The slot and the plugin state keep what they had.
    pub fn load_sample_bytes(&self, slot: usize, bytes: &[u8], path: PathBuf) -> Result<Loaded, LoadError> {
        let slot = slot.min(sample::SLOTS - 1);
        let (sample, loaded) = self.samples.prepare(bytes, path)?;
        let text = saved_sample::encode(sample.samples(), sample.sample_rate(), sample.path());
        let key = saved_sample::key(&text);
        // Held while the bank changes, so the bank and the state change
        // together.
        let mut saved = lock(self.saved_sample(slot));
        self.samples.publish(slot, sample);
        *saved = text;
        *lock(&self.restored[slot]) = key;
        Ok(loaded)
    }

    /// Imports the WAV file at `path` as oscillator slot `slot`'s wavetable
    /// (0 for Osc A, 1 for Osc B) on a thread of its own, as
    /// [`Self::load_table_bytes`] does. The returned handle gives what was
    /// imported, or why nothing was.
    ///
    /// # Errors
    ///
    /// The system's error if the loader thread could not be started.
    pub fn load_table(
        params: &Arc<Self>,
        slot: usize,
        path: impl Into<PathBuf>,
    ) -> io::Result<JoinHandle<Result<Import, ImportError>>> {
        let params = Arc::clone(params);
        let path = path.into();
        std::thread::Builder::new().name("stratum-table-load".into()).spawn(move || -> Result<Import, ImportError> {
            let bytes = sample::read_file(&path).map_err(|e| match e {
                LoadError::Io(e) => ImportError::Io(e),
                LoadError::Wav(e) => ImportError::Wav(e),
            })?;
            params.load_table_bytes(slot, &bytes, &path)
        })
    }

    /// Makes the WAV file held in `bytes`, which came from `path`, slot
    /// `slot`'s imported wavetable: split into frames of 2,048 samples, at
    /// most 256 of them (`src/table_import.rs`). Keeps it in the plugin
    /// state, so a saved project reloads with it. The slot plays it while its
    /// Table Source is Imported; a note playing it crossfades to it, as to
    /// any change of table. Not for the audio thread: it builds the table's
    /// band-limited copies, which takes a while for a long one.
    ///
    /// # Errors
    ///
    /// An [`ImportError::Wav`] if `bytes` is not a WAV file this plugin reads,
    /// or [`ImportError::TooShort`] if it holds less than one frame. The slot
    /// and the plugin state keep what they had.
    pub fn load_table_bytes(&self, slot: usize, bytes: &[u8], path: &Path) -> Result<Import, ImportError> {
        let slot = slot.min(sample::SLOTS - 1);
        let (frames, mut import) = table_import::frames_of(bytes)?;
        let name = table_import::file_name(path);
        let samples = import.samples_in_file;
        let table = self.tables.build(&frames, name).ok_or(ImportError::TooShort { samples })?;
        import.id = table.id();
        let text = saved_sample::encode(&frames, import.sample_rate, path);
        let key = saved_sample::key(&text);
        // Held while the bank changes, so the bank and the state change
        // together.
        let mut saved = lock(self.saved_table(slot));
        self.tables.publish(slot, table);
        *saved = text;
        *lock(&self.restored_tables[slot]) = key;
        Ok(import)
    }

    /// Brings each slot's sample and imported table in line with the plugin
    /// state: decodes the sample or table a loaded state saved and swaps it
    /// in as a load does, or empties a slot the state saved with none. A
    /// slot whose saved sample or table is damaged or too long keeps what it
    /// had, and the state keeps the text as it came. A slot that a state
    /// never mentioned, as in one saved before samples or tables were kept,
    /// keeps what it had too.
    ///
    /// AURA restores the saved samples into `sample_a` and `sample_b` but
    /// tells the plugin nothing after a state loads, so this runs where a
    /// loaded state can next be seen: at activation (`init`), after a preset
    /// file loads, and while the faceplate is open
    /// ([`Self::restore_samples_in_background`]). Not for the audio thread:
    /// it locks, and decodes.
    pub fn restore_samples(&self) {
        for slot in 0..sample::SLOTS {
            let saved = lock(self.saved_sample(slot));
            let key = saved_sample::key(&saved);
            let mut restored = lock(&self.restored[slot]);
            if *restored == key {
                continue;
            }
            match saved_sample::decode(&saved) {
                Ok(Some(found)) => {
                    let sample = self.samples.sample(found.samples, found.sample_rate, found.name.into());
                    self.samples.publish(slot, sample);
                }
                Ok(None) => self.samples.clear(slot),
                // Left unread, and not tried again until the state changes.
                Err(_) => {}
            }
            *restored = key;
        }
        for slot in 0..sample::SLOTS {
            let saved = lock(self.saved_table(slot));
            let key = saved_sample::key(&saved);
            let mut restored = lock(&self.restored_tables[slot]);
            if *restored == key {
                continue;
            }
            match saved_sample::decode(&saved) {
                // A table that is not 1 to 256 whole frames is damaged: left
                // unread, as below.
                Ok(Some(found)) => {
                    if let Some(table) = self.tables.build(&found.samples, found.name) {
                        self.tables.publish(slot, table);
                    }
                }
                Ok(None) => self.tables.clear(slot),
                // Left unread, and not tried again until the state changes.
                Err(_) => {}
            }
            *restored = key;
        }
    }

    /// Whether a slot's saved sample, or saved table, differs from the one
    /// its bank was last brought in line with. Never waits: a slot whose
    /// locks are busy counts as unchanged until the next call. Not for the
    /// audio thread.
    fn samples_changed(&self) -> bool {
        let changed = |saved: &Mutex<String>, restored: &Mutex<Option<u64>>| {
            let (Ok(saved), Ok(restored)) = (saved.try_lock(), restored.try_lock()) else {
                return false;
            };
            saved_sample::key(&saved) != *restored
        };
        (0..sample::SLOTS).any(|slot| {
            changed(self.saved_sample(slot), &self.restored[slot])
                || changed(self.saved_table(slot), &self.restored_tables[slot])
        })
    }

    /// Runs [`Self::restore_samples`] on a thread of its own if a state
    /// loaded since the last restore saved other samples or tables, and none
    /// is running already. AURA tells the plugin nothing after a state loads,
    /// so the faceplate calls this each frame it draws: a state loaded while
    /// the plugin is active brings its samples and tables in while the
    /// faceplate is open. The returned handle is the thread's, if one
    /// started.
    pub fn restore_samples_in_background(params: &Arc<Self>) -> Option<JoinHandle<()>> {
        if !params.samples_changed() || params.restoring.swap(true, Ordering::AcqRel) {
            return None;
        }
        let worker = Arc::clone(params);
        let spawned = std::thread::Builder::new().name("stratum-sample-restore".into()).spawn(move || {
            worker.restore_samples();
            worker.restoring.store(false, Ordering::Release);
        });
        match spawned {
            Ok(handle) => Some(handle),
            Err(_) => {
                params.restoring.store(false, Ordering::Release);
                None
            }
        }
    }
}

/// Locks `mutex`, even if a thread panicked holding it: what it guards is
/// whole either way.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The parameters' stable text keys, by ID, for presets and the AI schema.
/// AURA has no place for them. Level has none yet.
pub const PARAM_KEYS: [(u32, &str); 134] = [
    (100, "osc_a.wavetable"),
    (101, "osc_a.table_source"),
    (110, "osc_a.wt_pos"),
    (112, "osc_a.warp_mode"),
    (113, "osc_a.warp_amount"),
    (120, "osc_a.level"),
    (130, "osc_a.unison"),
    (150, "osc_b.wavetable"),
    (151, "osc_b.table_source"),
    (160, "osc_b.wt_pos"),
    (162, "osc_b.warp_mode"),
    (163, "osc_b.warp_amount"),
    (170, "osc_b.level"),
    (180, "osc_b.unison"),
    (200, "gran_a.mode"),
    (201, "gran_a.source"),
    (210, "gran_a.size_ms"),
    (220, "gran_a.density"),
    (230, "gran_a.position"),
    (240, "gran_a.spray"),
    (250, "gran_a.frame_spray"),
    (260, "gran_a.pitch"),
    (270, "gran_a.scatter"),
    (280, "gran_a.window"),
    (290, "gran_a.freeze"),
    (205, "gran_b.mode"),
    (206, "gran_b.source"),
    (215, "gran_b.size_ms"),
    (225, "gran_b.density"),
    (235, "gran_b.position"),
    (245, "gran_b.spray"),
    (255, "gran_b.frame_spray"),
    (265, "gran_b.pitch"),
    (275, "gran_b.scatter"),
    (285, "gran_b.window"),
    (295, "gran_b.freeze"),
    (300, "filt1.cutoff"),
    (310, "filt1.resonance"),
    (320, "filt1.drive"),
    (330, "filt1.type"),
    (340, "filt2.cutoff"),
    (350, "filt2.resonance"),
    (360, "filt2.drive"),
    (370, "filt2.routing"),
    (380, "filt2.on"),
    (400, "sub.level"),
    (410, "noise.level"),
    (500, "env1.attack"),
    (510, "env1.decay"),
    (520, "env1.sustain"),
    (530, "env1.release"),
    (540, "env2.attack"),
    (550, "env2.decay"),
    (560, "env2.sustain"),
    (570, "env2.release"),
    (580, "env3.attack"),
    (590, "env3.decay"),
    (600, "env3.sustain"),
    (610, "env3.release"),
    (620, "lfo1.rate"),
    (621, "lfo1.depth"),
    (622, "lfo1.phase"),
    (623, "lfo1.shape"),
    (630, "lfo2.rate"),
    (631, "lfo2.depth"),
    (632, "lfo2.phase"),
    (633, "lfo2.shape"),
    (640, "lfo3.rate"),
    (641, "lfo3.depth"),
    (642, "lfo3.phase"),
    (643, "lfo3.shape"),
    (700, "macro1.value"),
    (701, "macro2.value"),
    (702, "macro3.value"),
    (703, "macro4.value"),
    (800, "mod1.source"),
    (801, "mod1.destination"),
    (802, "mod1.amount"),
    (810, "mod2.source"),
    (811, "mod2.destination"),
    (812, "mod2.amount"),
    (820, "mod3.source"),
    (821, "mod3.destination"),
    (822, "mod3.amount"),
    (830, "mod4.source"),
    (831, "mod4.destination"),
    (832, "mod4.amount"),
    (840, "mod5.source"),
    (841, "mod5.destination"),
    (842, "mod5.amount"),
    (850, "mod6.source"),
    (851, "mod6.destination"),
    (852, "mod6.amount"),
    (860, "mod7.source"),
    (861, "mod7.destination"),
    (862, "mod7.amount"),
    (870, "mod8.source"),
    (871, "mod8.destination"),
    (872, "mod8.amount"),
    (880, "mod9.source"),
    (881, "mod9.destination"),
    (882, "mod9.amount"),
    (890, "mod10.source"),
    (891, "mod10.destination"),
    (892, "mod10.amount"),
    (900, "mod11.source"),
    (901, "mod11.destination"),
    (902, "mod11.amount"),
    (910, "mod12.source"),
    (911, "mod12.destination"),
    (912, "mod12.amount"),
    (920, "mod13.source"),
    (921, "mod13.destination"),
    (922, "mod13.amount"),
    (930, "mod14.source"),
    (931, "mod14.destination"),
    (932, "mod14.amount"),
    (940, "mod15.source"),
    (941, "mod15.destination"),
    (942, "mod15.amount"),
    (950, "mod16.source"),
    (951, "mod16.destination"),
    (952, "mod16.amount"),
    (1010, "voice.mode"),
    (960, "reverb.size"),
    (961, "reverb.decay"),
    (962, "reverb.tone"),
    (963, "reverb.mix"),
    (964, "reverb.on"),
    (970, "delay.time_ms"),
    (971, "delay.feedback"),
    (972, "delay.tone"),
    (973, "delay.mix"),
    (974, "delay.on"),
];

// ---------------------------------------------------------------------------
// Plugin
// ---------------------------------------------------------------------------

pub struct Stratum;

impl PluginLogic for Stratum {
    type Params = StratumParams;
    type DspState = Synth;

    fn info() -> PluginInfo {
        let mut info = PluginInfo::new("Stratum", "cListen4", env!("CARGO_PKG_VERSION"), "stratum-aura");
        info.clap_id = "net.clisten4.stratum";
        info.category = PluginCategory::Instrument;
        // Declares the note input port. The dialect asks hosts for CLAP notes,
        // which carry note ids; the port takes plain MIDI too.
        info.accepts_midi_in = true;
        info.midi_input_dialect = MidiDialect::Clap;
        // Declares clap.voice-info.
        #[allow(clippy::cast_possible_truncation)]
        let voices = MAX_VOICES as u32;
        info.voice_count = voices;
        info.voice_capacity = voices;
        info
    }

    fn bus_layouts() -> Vec<BusLayout> {
        vec![BusLayout::output_only(ChannelConfig::Stereo)]
    }

    fn init(params: &Self::Params, sample_rate: f64) -> Self::DspState {
        // A host loads a project's state before it activates the plugin.
        params.restore_samples();
        #[allow(clippy::cast_possible_truncation)]
        let sr = sample_rate as f32;
        let mut synth = Synth::new(sr, params.amp_attack.value(), params.amp_release.value());
        synth.start_samples(&params.samples);
        synth.start_tables(&params.tables);
        synth
    }

    fn reset(state: &mut Self::DspState, params: &Self::Params, config: &AudioConfig) {
        #[allow(clippy::cast_possible_truncation)]
        let sr = config.sample_rate as f32;
        state.reset(sr, params.amp_attack.value(), params.amp_release.value());
    }

    fn process(
        state: &mut Self::DspState,
        params: &Self::Params,
        buffer: &mut AudioBuffer<'_, f32>,
        context: &mut ProcessContext,
    ) -> ProcessStatus {
        let channels = buffer.num_outputs();
        let ends = &mut context.notes_out;
        state.take_samples(&params.samples);
        state.take_tables(&params.tables);
        // AURA splits the block wherever the host changes it, as for the
        // choices below.
        state.set_voice_mode(params.voice_mode.value());
        // `notes` holds the host's CLAP notes, and `ump` exactly the notes it
        // sent as MIDI instead. `midi` mirrors both, so it is not read.
        let mut notes = context.notes.iter().peekable();
        let mut midi = context.ump.iter().peekable();
        // AURA splits the block wherever the host changes it.
        let table_a = params.osc_a_table.value().to_index();
        let table_b = params.osc_b_table.value().to_index();
        let imported_a = params.osc_a_table_source.value() == TableSource::Imported;
        let imported_b = params.osc_b_table_source.value() == TableSource::Imported;
        let warp_a = params.osc_a_warp_mode.value().to_index();
        let warp_b = params.osc_b_warp_mode.value().to_index();
        let unison_a = params.osc_a_unison.value_usize();
        let unison_b = params.osc_b_unison.value_usize();
        let (granular_a, from_sample_a, grains_a) = grain_settings(params, Slot::A);
        let (granular_b, from_sample_b, grains_b) = grain_settings(params, Slot::B);
        let filter_type = params.filt1_type.value().to_index();
        let filter_2_on = params.filt2_on.value();
        let filter_2_routing = params.filt2_routing.value().to_index();
        // Unsmoothed settings, which only change between blocks.
        let (amp_attack, amp_decay, amp_release) =
            (params.amp_attack.value(), params.amp_decay.value(), params.amp_release.value());
        let (env2_attack, env2_decay, env2_release) =
            (params.env2_attack.value(), params.env2_decay.value(), params.env2_release.value());
        let (env3_attack, env3_decay, env3_release) =
            (params.env3_attack.value(), params.env3_decay.value(), params.env3_release.value());
        let samples = buffer.num_samples();
        // In tests, the synth may play as it did before it skipped what is
        // switched off: then every parameter below is read every sample.
        #[cfg(test)]
        let general_only = state.general_only;
        #[cfg(not(test))]
        let general_only = false;
        // Each mod slot's source and destination, and what it routes from and
        // to, if anything.
        let mod_slots = params.mod_slots().map(|(source, destination, amount)| {
            let (source, destination) = (source.value().to_index(), destination.value().to_index());
            (source, destination, amount, mod_matrix::route(source, destination))
        });
        // A mod slot without a source or a destination routes nothing at any
        // amount. Its amount, which nothing reads, moves on a whole block in
        // one step, to the bit where it would get one sample at a time. With
        // no slot routing, the routes are empty without asking.
        for (_, _, amount, route) in &mod_slots {
            if route.is_none() && !general_only {
                read_block(amount, samples);
            }
        }
        let any_routing = general_only || mod_slots.iter().any(|(.., route)| route.is_some());
        // The LFOs' depths and phases, and the macros, are read sample by
        // sample only if a slot routes from an LFO or a macro. Otherwise
        // nothing reads them as they move (`Synth::source_values` gives their
        // values as the block ends), so they too move on a whole block in one
        // step, and play the whole block at where it ends.
        let lfo_or_macro = |source: Source| {
            use Source as S;
            matches!(source, S::Lfo1 | S::Lfo2 | S::Lfo3 | S::Macro1 | S::Macro2 | S::Macro3 | S::Macro4)
        };
        let read_shared =
            general_only || mod_slots.iter().any(|(.., route)| route.is_some_and(|(source, _)| lfo_or_macro(source)));
        // Each LFO's rate and shape, which only change between blocks.
        let block_lfos = [
            (&params.lfo1_rate, &params.lfo1_shape),
            (&params.lfo2_rate, &params.lfo2_shape),
            (&params.lfo3_rate, &params.lfo3_shape),
        ]
        .map(|(rate, shape)| LfoSettings {
            rate: rate.value(),
            shape: shape.value().to_index(),
            ..LfoSettings::default()
        });
        let at_block_end = |param: &FloatParam| read_block(param, samples);
        let block_shared =
            (!read_shared).then(|| (lfo_settings(params, &block_lfos, at_block_end), macros(params, at_block_end)));
        // The effects' power switches, which only change between blocks, and
        // whether each effect runs in this block: on, or still fading out.
        // One that does not run reads none of its settings as they move:
        // they move on a whole block in one step, as an empty mod slot's
        // amount does.
        let (delay_on, reverb_on) = (params.delay_on.value(), params.reverb_on.value());
        let [delay_runs, reverb_runs] = state.effects().begin_block(delay_on, reverb_on);
        let delay_settings = [&params.delay_time, &params.delay_feedback, &params.delay_tone, &params.delay_mix];
        let reverb_settings = [&params.reverb_size, &params.reverb_decay, &params.reverb_tone, &params.reverb_mix];
        for (runs, settings) in [(delay_runs, delay_settings), (reverb_runs, reverb_settings)] {
            if !runs {
                for param in settings {
                    read_block(param, samples);
                }
            }
        }
        // The block's peak, for the MASTER meter. Read from what is output, so
        // the meter never changes the sound.
        let mut peak = 0.0f32;

        for s in 0..buffer.num_samples() {
            #[allow(clippy::cast_possible_truncation)]
            let at = s as u32;
            while let Some(event) = notes.next_if(|event| event.sample_offset <= at) {
                state.handle(event, ends);
            }
            while let Some(event) = midi.next_if(|event| event.sample_offset <= at) {
                if let Some(note) = midi_to_note(event) {
                    state.handle(note, ends);
                } else if let Some(msg) = event.packet.to_midi1() {
                    // The mod wheel and aftertouch, for the modulation
                    // sources.
                    state.control(&msg);
                }
            }
            let sources = Sources {
                osc_a: Osc {
                    table: table_a,
                    imported: imported_a,
                    position: params.osc_a_position.read(),
                    warp: warp_a,
                    warp_amount: params.osc_a_warp_amount.read(),
                    unison: unison_a,
                    level: params.osc_a_level.read(),
                    granular: granular_a,
                    from_sample: from_sample_a,
                    grains: grains_a,
                },
                osc_b: Osc {
                    table: table_b,
                    imported: imported_b,
                    position: params.osc_b_position.read(),
                    warp: warp_b,
                    warp_amount: params.osc_b_warp_amount.read(),
                    unison: unison_b,
                    level: params.osc_b_level.read(),
                    granular: granular_b,
                    from_sample: from_sample_b,
                    grains: grains_b,
                },
                sub: params.sub_level.read(),
                noise: params.noise_level.read(),
            };
            let (lfos, macros) = block_shared.unwrap_or_else(|| {
                let read = |param: &FloatParam| param.read();
                (lfo_settings(params, &block_lfos, read), macros(params, read))
            });
            let shaping = Shaping {
                filter: FilterSettings {
                    response: filter_type,
                    cutoff: params.filt1_cutoff.read(),
                    resonance: params.filt1_resonance.read(),
                    drive: params.filt1_drive.read(),
                },
                filter_2: Filter2Settings {
                    on: filter_2_on,
                    routing: filter_2_routing,
                    cutoff: params.filt2_cutoff.read(),
                    resonance: params.filt2_resonance.read(),
                    drive: params.filt2_drive.read(),
                },
                envelope: Adsr {
                    attack: amp_attack,
                    decay: amp_decay,
                    sustain: params.amp_sustain.read(),
                    release: amp_release,
                },
                modulation: ModSettings {
                    envelope_2: Adsr {
                        attack: env2_attack,
                        decay: env2_decay,
                        sustain: params.env2_sustain.read(),
                        release: env2_release,
                    },
                    envelope_3: Adsr {
                        attack: env3_attack,
                        decay: env3_decay,
                        sustain: params.env3_sustain.read(),
                        release: env3_release,
                    },
                    lfos,
                    macros,
                },
                // Every routing slot's amount is read each sample, so its
                // smoothing runs on whether or not the amount is 0.
                routes: if any_routing {
                    Routes::new(&mod_slots.map(|(source, destination, amount, route)| ModSlot {
                        source,
                        destination,
                        amount: if route.is_some() || general_only { amount.read() } else { 0.0 },
                    }))
                } else {
                    Routes::EMPTY
                },
            };
            let voices = state.tick(at, &sources, &shaping, ends);
            // Then the delay and the reverb, if either runs.
            let [left, right] = if delay_runs || reverb_runs {
                let delay = delay_runs.then(|| DelaySettings {
                    on: delay_on,
                    // The parameter is in milliseconds, the delay in seconds.
                    time: params.delay_time.read() / 1000.0,
                    feedback: params.delay_feedback.read(),
                    tone: params.delay_tone.read(),
                    mix: params.delay_mix.read(),
                });
                let reverb = reverb_runs.then(|| ReverbSettings {
                    on: reverb_on,
                    size: params.reverb_size.read(),
                    decay: params.reverb_decay.read(),
                    tone: params.reverb_tone.read(),
                    mix: params.reverb_mix.read(),
                });
                state.effects().process(voices, delay.as_ref(), reverb.as_ref())
            } else {
                voices
            };
            let level = params.level.read() * OUTPUT_GAIN;
            let (left, right) = (left * level, right * level);
            peak = peak.max(left.abs()).max(right.abs());
            for c in 0..channels {
                buffer.output(c)[s] = if c == 0 { left } else { right };
            }
        }
        params.meter.publish(peak);
        state.publish_grains(&params.grain_view, [&grains_a, &grains_b], [from_sample_a, from_sample_b]);
        ProcessStatus::Continue
    }

    fn latency(_state: &Self::DspState) -> u32 {
        0
    }

    fn tail_length(state: &Self::DspState) -> u32 {
        state.tail_samples()
    }

    /// The starter set in `src/presets.rs`, which CLAP hosts list.
    fn factory_presets() -> &'static [FactoryPreset] {
        presets::factory_presets()
    }

    /// A preset file a host loads is a saved state: AURA's own loader, and
    /// then the samples it saved.
    fn load_preset_from_file(params: &Self::Params, path: &std::path::Path) -> Result<(), String> {
        aura::load_preset_file(params, path)?;
        params.restore_samples();
        Ok(())
    }

    fn editor(params: Arc<Self::Params>) -> Option<Box<dyn Editor>> {
        editor::create_editor(params)
    }
}

/// One of the two oscillator slots.
#[derive(Clone, Copy)]
enum Slot {
    A,
    B,
}

/// What `samples` reads of `param` in a row would give, as the last of them,
/// leaving it where they would, to the bit: for linear smoothing. Moving, it
/// takes them all (`read_after` steps it once a sample). Settled within a
/// step of where it is going, one read lands it there exactly, and the rest
/// leave it there.
fn read_block(param: &FloatParam, samples: usize) -> f32 {
    if samples == 0 || param.is_smoothing() { param.read_after(samples) } else { param.read() }
}

/// The LFOs' settings: each rate and shape as in `block`, which has them for
/// the block, and each depth and phase as `read` reads it.
#[inline]
fn lfo_settings(
    params: &StratumParams,
    block: &[LfoSettings; LFOS],
    read: impl Fn(&FloatParam) -> f32,
) -> [LfoSettings; LFOS] {
    let lfos = [
        (&params.lfo1_depth, &params.lfo1_phase),
        (&params.lfo2_depth, &params.lfo2_phase),
        (&params.lfo3_depth, &params.lfo3_phase),
    ];
    std::array::from_fn(|n| {
        let (depth, phase) = lfos[n];
        // The parameter is in degrees, the LFO in cycles.
        LfoSettings { depth: read(depth), phase: read(phase) / 360.0, ..block[n] }
    })
}

/// Each macro's value, as `read` reads it.
#[inline]
fn macros(params: &StratumParams, read: impl Fn(&FloatParam) -> f32) -> [f32; MACROS] {
    [&params.macro_1, &params.macro_2, &params.macro_3, &params.macro_4].map(read)
}

/// Whether a slot is in granular mode, whether its grains read its sample,
/// and what its grain cloud is set to.
fn grain_settings(params: &StratumParams, slot: Slot) -> (bool, bool, GrainSettings) {
    let p = params;
    let (mode, source, size, density, position, spray, frame_spray, pitch, scatter, window, freeze) = match slot {
        Slot::A => (
            &p.gran_a_mode,
            &p.gran_a_source,
            &p.gran_a_size,
            &p.gran_a_density,
            &p.gran_a_position,
            &p.gran_a_spray,
            &p.gran_a_frame_spray,
            &p.gran_a_pitch,
            &p.gran_a_scatter,
            &p.gran_a_window,
            &p.gran_a_freeze,
        ),
        Slot::B => (
            &p.gran_b_mode,
            &p.gran_b_source,
            &p.gran_b_size,
            &p.gran_b_density,
            &p.gran_b_position,
            &p.gran_b_spray,
            &p.gran_b_frame_spray,
            &p.gran_b_pitch,
            &p.gran_b_scatter,
            &p.gran_b_window,
            &p.gran_b_freeze,
        ),
    };
    let settings = GrainSettings {
        // The parameter is in milliseconds, the engine in seconds.
        size: size.value() / 1000.0,
        density: density.value(),
        position: position.value(),
        spray: spray.value(),
        frame_spray: frame_spray.value(),
        transpose: pitch.value(),
        scatter: scatter.value(),
        window: window.value(),
        freeze: freeze.value(),
    };
    (mode.value() == OscMode::Granular, source.value() == GrainSource::Sample, settings)
}

/// A MIDI note-on or note-off, All Sound Off or All Notes Off as a note
/// event. MIDI notes have no note id, so a note-off goes by key.
fn midi_to_note(event: UmpEvent) -> Option<NoteEvent> {
    let msg = event.packet.to_midi1()?;
    let at = event.sample_offset;
    let key = i16::from(msg.data1);
    let velocity = f64::from(msg.data2) / 127.0;
    let all = |kind| NoteEvent {
        sample_offset: at,
        note_id: NOTE_UNSPECIFIED,
        port_index: -1,
        channel: -1,
        key: -1,
        kind,
    };
    let mut note = match (msg.status, msg.data1) {
        _ if msg.is_note_on() => NoteEvent::on(at, NOTE_UNSPECIFIED, key, velocity),
        _ if msg.is_note_off() => NoteEvent::off(at, NOTE_UNSPECIFIED, key, velocity),
        (MidiStatus::ControlChange, 120) => return Some(all(NoteEventKind::Choke)),
        (MidiStatus::ControlChange, 123) => return Some(all(NoteEventKind::Off { velocity: 0.0 })),
        _ => return None,
    };
    note.channel = i16::from(msg.channel);
    Some(note)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::factory_tables::factory_tables;
    use crate::mod_matrix::{DESTINATIONS, MOD_GLIDE_SECONDS, TARGETS};
    use crate::modulation::{Source, SOURCES};
    use crate::synth::{Noise, SOURCE_GAIN, VOICE_GAIN};
    use crate::wav::make::{mono, wav, Store};
    use crate::test_support::{
        assert_finite, count_allocations, harmonic_levels, max_step, peak, process_block, render, render_changing,
        render_through, tone_level, Rendered,
    };

    const SR: f64 = 48_000.0;
    /// Amp Attack's and Amp Release's defaults, in seconds, as the parameter
    /// contract sets them.
    const ATTACK_SECONDS: f32 = 0.005;
    const RELEASE_SECONDS: f32 = 0.020;
    const SAMPLE_RATES: [f64; 4] = [44_100.0, 48_000.0, 96_000.0, 192_000.0];
    const BLOCK_SIZES: [usize; 4] = [1, 64, 512, 4_096];
    /// A note's release at [`SR`], give or take the ramp's rounding.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    const RELEASE: usize = (RELEASE_SECONDS * SR as f32) as usize + 4;
    /// Where one source at full level in a full-velocity voice peaks at the
    /// output, with the master level fully up.
    const FULL_SOURCE: f32 = OUTPUT_GAIN * VOICE_GAIN * SOURCE_GAIN;
    /// Full scale of the voices' mix, as the output plays it with the master
    /// level fully up: the most sixteen full-velocity voices of every source
    /// at full level come to. Where the tests below speak of full scale, they
    /// mean this.
    const FULL_MIX: f32 = OUTPUT_GAIN;

    /// Both levels fully up, so a full-velocity voice peaks at [`FULL_SOURCE`]. The
    /// wave is a sine, the first frame of the first table. Filter 1 is open (a
    /// low pass at 20 kHz, with no resonance and no drive), so the sources are
    /// heard as they are, bar the top of the spectrum.
    fn full_level() -> StratumParams {
        let params = StratumParams::default();
        params.osc_a_level.set_value(1.0);
        params.level.set_value(1.0);
        params.filt1_type.set_value(FilterType::LowPass);
        params.filt1_cutoff.set_value(20_000.0);
        params.filt1_resonance.set_value(0.0);
        params.filt1_drive.set_value(0.0);
        params
    }

    /// [`full_level`] through filter 1, as `kind` at `cutoff`.
    fn filtered(kind: FilterType, cutoff: f64) -> StratumParams {
        let params = full_level();
        params.filt1_type.set_value(kind);
        params.filt1_cutoff.set_value(cutoff);
        params
    }

    /// [`full_level`], with Osc A at `position` in `table`.
    fn playing(table: TableChoice, position: f64) -> StratumParams {
        let params = full_level();
        params.osc_a_table.set_value(table);
        params.osc_a_position.set_value(position);
        params
    }

    /// The master level fully up and every source off, bar what `turn_up`
    /// turns up.
    fn only(turn_up: impl FnOnce(&StratumParams)) -> StratumParams {
        let params = full_level();
        params.osc_a_level.set_value(0.0);
        turn_up(&params);
        params
    }

    /// Osc B alone at `position` in `table`, at full level.
    fn osc_b_playing(table: TableChoice, position: f64) -> StratumParams {
        only(|params| {
            params.osc_b_table.set_value(table);
            params.osc_b_position.set_value(position);
            params.osc_b_level.set_value(1.0);
        })
    }

    /// Osc A and Osc B on the first table's first frame, a sine, and the sub,
    /// all at full level: every source that has a pitch.
    fn pitched_sources() -> StratumParams {
        let params = full_level();
        params.osc_b_level.set_value(1.0);
        params.sub_level.set_value(1.0);
        params
    }

    /// Every source at full level, both oscillators at `position` in `table`.
    fn every_source(table: TableChoice, position: f64) -> StratumParams {
        let params = playing(table, position);
        params.osc_b_table.set_value(table);
        params.osc_b_position.set_value(position);
        for level in [&params.osc_b_level, &params.sub_level, &params.noise_level] {
            level.set_value(1.0);
        }
        params
    }

    /// The root-mean-square level of `x`.
    #[allow(clippy::cast_precision_loss)]
    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    fn hz(key: i16) -> f32 {
        440.0 * 2.0f32.powf((f32::from(key) - 69.0) / 12.0)
    }

    /// `ids[i]` plays `keys[i]` at full velocity from the first sample.
    fn chord(keys: impl IntoIterator<Item = i16>) -> Vec<NoteEvent> {
        (0i32..).zip(keys).map(|(id, key)| NoteEvent::on(0, id, key, 1.0)).collect()
    }

    /// Sixteen held notes, ids 0 to 15 at keys 48 to 63, 100 samples apart.
    fn sixteen_held() -> Vec<NoteEvent> {
        (0..16u8).map(|i| NoteEvent::on(u32::from(i) * 100, i.into(), 48 + i16::from(i), 1.0)).collect()
    }

    /// The note ids the host was told have ended, in order.
    fn ended_ids(played: &Rendered) -> Vec<i32> {
        assert!(played.ends.iter().all(|end| matches!(end.kind, NoteEventKind::End)));
        played.ends.iter().map(|end| end.note_id).collect()
    }

    /// Whether `level` is one source at full level in a full-velocity voice,
    /// within 5 %.
    fn is_full_source(level: f32) -> bool {
        (level / FULL_SOURCE - 1.0).abs() < 0.05
    }

    /// The largest step one full-level source at `key` makes while one note
    /// fades out of it and the next fades in: a sine's own steepest slope plus
    /// both ramps. A click steps by up to [`FULL_SOURCE`], over ten times that.
    #[allow(clippy::cast_possible_truncation)]
    fn click_limit(key: i16) -> f32 {
        let sr = SR as f32;
        FULL_SOURCE * (std::f32::consts::TAU * hz(key) / sr + 2.0 / (ATTACK_SECONDS * sr))
    }

    /// The same for a full-level A2 whose table or position changes as it
    /// plays: half as much again as its largest step while nothing changes, at
    /// any of `settings`. A click is several times that, for smooth waves.
    fn change_limit(settings: impl IntoIterator<Item = (TableChoice, f64)>) -> f32 {
        let largest = settings.into_iter().fold(0.0f32, |largest, (table, position)| {
            let played = render(&playing(table, position), SR, 512, &chord([45]), &[], 9_600);
            largest.max(max_step(&played.out[0]))
        });
        1.5 * largest
    }

    // ── Identity and ports ─────────────────────────────────────────

    #[test]
    fn identity_is_stratum_by_clisten4() {
        aura_test::assert_valid_info::<Stratum>();
        let info = Stratum::info();
        assert_eq!(info.name, "Stratum");
        assert_eq!(info.vendor, "cListen4");
        assert_eq!(info.clap_id, "net.clisten4.stratum");
        assert_eq!(info.bundle_id, "stratum-aura");
        assert_eq!(env!("CARGO_PKG_NAME"), "stratum-aura");
        assert_eq!(info.category, PluginCategory::Instrument);
    }

    #[test]
    fn it_takes_notes_and_gives_stereo_with_no_audio_in() {
        let info = Stratum::info();
        assert!(info.accepts_midi_in);
        assert!(!info.emits_midi);
        let layouts = Stratum::bus_layouts();
        assert_eq!(layouts, [BusLayout::output_only(ChannelConfig::Stereo)]);
        assert_eq!(layouts[0].total_input_channels(), 0);
        assert_eq!(layouts[0].total_output_channels(), 2);
    }

    /// The ports and voices a CLAP host is told about, read through the real
    /// extensions.
    #[cfg(feature = "clap")]
    #[test]
    fn the_host_sees_one_note_input_stereo_out_and_sixteen_voices() {
        use crate::test_support::hosted::HostedPlugin;
        use aura::clap::__clap_sys::ext::audio_ports::{
            clap_audio_port_info, clap_plugin_audio_ports, CLAP_EXT_AUDIO_PORTS,
        };
        use aura::clap::__clap_sys::ext::note_ports::{
            clap_note_port_info, clap_plugin_note_ports, CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP,
            CLAP_NOTE_DIALECT_MIDI,
        };
        use aura::clap::__clap_sys::ext::voice_info::{
            clap_plugin_voice_info, clap_voice_info, CLAP_EXT_VOICE_INFO,
            CLAP_VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES,
        };

        let host = HostedPlugin::new();
        let notes: &clap_plugin_note_ports = host.extension(CLAP_EXT_NOTE_PORTS).expect("clap.note-ports");
        let audio: &clap_plugin_audio_ports = host.extension(CLAP_EXT_AUDIO_PORTS).expect("clap.audio-ports");
        let voices: &clap_plugin_voice_info = host.extension(CLAP_EXT_VOICE_INFO).expect("clap.voice-info");
        // SAFETY: a live plugin's own extensions; the info structs are plain
        // data, for which zeroes are valid, and the pointers to them are good.
        unsafe {
            let count = notes.count.expect("count");
            assert_eq!((count(host.plugin, true), count(host.plugin, false)), (1, 0));
            let mut port: clap_note_port_info = std::mem::zeroed();
            assert!((notes.get.expect("get"))(host.plugin, 0, true, &mut port));
            assert_eq!(port.preferred_dialect, CLAP_NOTE_DIALECT_CLAP);
            assert_ne!(port.supported_dialects & CLAP_NOTE_DIALECT_MIDI, 0, "the port must take MIDI notes");

            let count = audio.count.expect("count");
            assert_eq!((count(host.plugin, true), count(host.plugin, false)), (0, 1));
            let mut port: clap_audio_port_info = std::mem::zeroed();
            assert!((audio.get.expect("get"))(host.plugin, 0, false, &mut port));
            assert_eq!(port.channel_count, 2);

            let mut info: clap_voice_info = std::mem::zeroed();
            assert!((voices.get.expect("get"))(host.plugin, &mut info));
            assert_eq!((info.voice_count, info.voice_capacity), (16, 16));
            assert_ne!(info.flags & CLAP_VOICE_INFO_SUPPORTS_OVERLAPPING_NOTES, 0);
        }
    }

    #[test]
    fn it_reports_no_latency() {
        for sr in SAMPLE_RATES {
            let state = Stratum::init(&StratumParams::default(), sr);
            assert_eq!(Stratum::latency(&state), 0, "sr={sr}");
        }
    }

    // ── Parameters and state ───────────────────────────────────────

    /// Parameter IDs that once existed. None of them is ever used again.
    const RETIRED: [u32; 0] = [];

    /// The parameter contract: every ID keeps its name, range, default and
    /// unit, and a retired ID stays absent. Saved projects depend on it, and on
    /// the choices and text keys in the tests below.
    #[test]
    fn parameters_keep_their_contract() {
        let params = StratumParams::default();
        let infos = params.param_infos();
        let kept = [
            (100, "Osc A Table", 0.0, 15.0, 0.0, ParamUnit::None),
            (101, "Osc A Table Source", 0.0, 1.0, 0.0, ParamUnit::None),
            (110, "Osc A Position", 0.0, 1.0, 0.0, ParamUnit::None),
            (112, "Osc A Warp Mode", 0.0, 6.0, 0.0, ParamUnit::None),
            (113, "Osc A Warp Amount", 0.0, 1.0, 0.0, ParamUnit::None),
            (120, "Osc A Level", 0.0, 1.0, 0.8, ParamUnit::None),
            (130, "Osc A Unison", 1.0, 8.0, 1.0, ParamUnit::None),
            (150, "Osc B Table", 0.0, 15.0, 0.0, ParamUnit::None),
            (151, "Osc B Table Source", 0.0, 1.0, 0.0, ParamUnit::None),
            (160, "Osc B Position", 0.0, 1.0, 0.0, ParamUnit::None),
            (162, "Osc B Warp Mode", 0.0, 6.0, 0.0, ParamUnit::None),
            (163, "Osc B Warp Amount", 0.0, 1.0, 0.0, ParamUnit::None),
            (170, "Osc B Level", 0.0, 1.0, 0.0, ParamUnit::None),
            (180, "Osc B Unison", 1.0, 8.0, 1.0, ParamUnit::None),
            (200, "Osc A Mode", 0.0, 1.0, 0.0, ParamUnit::None),
            (201, "Osc A Grain Source", 0.0, 1.0, 0.0, ParamUnit::None),
            (210, "Osc A Grain Size", 5.0, 500.0, 100.0, ParamUnit::Milliseconds),
            (220, "Osc A Grain Density", 1.0, 200.0, 20.0, ParamUnit::None),
            (230, "Osc A Grain Position", 0.0, 1.0, 0.0, ParamUnit::None),
            (240, "Osc A Grain Spray", 0.0, 1.0, 0.0, ParamUnit::None),
            (250, "Osc A Frame Spray", 0.0, 1.0, 0.0, ParamUnit::None),
            (260, "Osc A Grain Pitch", -24.0, 24.0, 0.0, ParamUnit::Semitones),
            (270, "Osc A Pitch Scatter", 0.0, 1_200.0, 0.0, ParamUnit::None),
            (280, "Osc A Grain Window", 0.0, 3.0, 0.0, ParamUnit::None),
            (290, "Osc A Freeze", 0.0, 1.0, 0.0, ParamUnit::None),
            (205, "Osc B Mode", 0.0, 1.0, 0.0, ParamUnit::None),
            (206, "Osc B Grain Source", 0.0, 1.0, 0.0, ParamUnit::None),
            (215, "Osc B Grain Size", 5.0, 500.0, 100.0, ParamUnit::Milliseconds),
            (225, "Osc B Grain Density", 1.0, 200.0, 20.0, ParamUnit::None),
            (235, "Osc B Grain Position", 0.0, 1.0, 0.0, ParamUnit::None),
            (245, "Osc B Grain Spray", 0.0, 1.0, 0.0, ParamUnit::None),
            (255, "Osc B Frame Spray", 0.0, 1.0, 0.0, ParamUnit::None),
            (265, "Osc B Grain Pitch", -24.0, 24.0, 0.0, ParamUnit::Semitones),
            (275, "Osc B Pitch Scatter", 0.0, 1_200.0, 0.0, ParamUnit::None),
            (285, "Osc B Grain Window", 0.0, 3.0, 0.0, ParamUnit::None),
            (295, "Osc B Freeze", 0.0, 1.0, 0.0, ParamUnit::None),
            (300, "Filter 1 Cutoff", 20.0, 20_000.0, 20_000.0, ParamUnit::Hz),
            (310, "Filter 1 Resonance", 0.0, 1.0, 0.0, ParamUnit::None),
            (320, "Filter 1 Drive", 0.0, 1.0, 0.0, ParamUnit::None),
            (330, "Filter 1 Type", 0.0, 3.0, 0.0, ParamUnit::None),
            (340, "Filter 2 Cutoff", 20.0, 20_000.0, 20_000.0, ParamUnit::Hz),
            (350, "Filter 2 Resonance", 0.0, 1.0, 0.0, ParamUnit::None),
            (360, "Filter 2 Drive", 0.0, 1.0, 0.0, ParamUnit::None),
            (370, "Filter 2 Routing", 0.0, 1.0, 0.0, ParamUnit::None),
            (380, "Filter 2 On", 0.0, 1.0, 0.0, ParamUnit::None),
            (400, "Sub Level", 0.0, 1.0, 0.0, ParamUnit::None),
            (410, "Noise Level", 0.0, 1.0, 0.0, ParamUnit::None),
            (500, "Amp Attack", 0.001, 10.0, 0.005, ParamUnit::Seconds),
            (510, "Amp Decay", 0.001, 10.0, 0.2, ParamUnit::Seconds),
            (520, "Amp Sustain", 0.0, 1.0, 1.0, ParamUnit::None),
            (530, "Amp Release", 0.001, 10.0, 0.02, ParamUnit::Seconds),
            (540, "Env 2 Attack", 0.001, 10.0, 0.005, ParamUnit::Seconds),
            (550, "Env 2 Decay", 0.001, 10.0, 0.2, ParamUnit::Seconds),
            (560, "Env 2 Sustain", 0.0, 1.0, 1.0, ParamUnit::None),
            (570, "Env 2 Release", 0.001, 10.0, 0.02, ParamUnit::Seconds),
            (580, "Env 3 Attack", 0.001, 10.0, 0.005, ParamUnit::Seconds),
            (590, "Env 3 Decay", 0.001, 10.0, 0.2, ParamUnit::Seconds),
            (600, "Env 3 Sustain", 0.0, 1.0, 1.0, ParamUnit::None),
            (610, "Env 3 Release", 0.001, 10.0, 0.02, ParamUnit::Seconds),
            (620, "LFO 1 Rate", 0.01, 50.0, 1.0, ParamUnit::Hz),
            (621, "LFO 1 Depth", 0.0, 1.0, 1.0, ParamUnit::None),
            (622, "LFO 1 Phase", 0.0, 360.0, 0.0, ParamUnit::Degrees),
            (623, "LFO 1 Shape", 0.0, 5.0, 0.0, ParamUnit::None),
            (630, "LFO 2 Rate", 0.01, 50.0, 1.0, ParamUnit::Hz),
            (631, "LFO 2 Depth", 0.0, 1.0, 1.0, ParamUnit::None),
            (632, "LFO 2 Phase", 0.0, 360.0, 0.0, ParamUnit::Degrees),
            (633, "LFO 2 Shape", 0.0, 5.0, 0.0, ParamUnit::None),
            (640, "LFO 3 Rate", 0.01, 50.0, 1.0, ParamUnit::Hz),
            (641, "LFO 3 Depth", 0.0, 1.0, 1.0, ParamUnit::None),
            (642, "LFO 3 Phase", 0.0, 360.0, 0.0, ParamUnit::Degrees),
            (643, "LFO 3 Shape", 0.0, 5.0, 0.0, ParamUnit::None),
            (700, "Macro 1", 0.0, 1.0, 0.0, ParamUnit::None),
            (701, "Macro 2", 0.0, 1.0, 0.0, ParamUnit::None),
            (702, "Macro 3", 0.0, 1.0, 0.0, ParamUnit::None),
            (703, "Macro 4", 0.0, 1.0, 0.0, ParamUnit::None),
            // The mod matrix: slot n's Source, Destination and Amount at
            // 800 + 10 (n - 1), plus 0, 1 and 2.
            (800, "Mod 1 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (801, "Mod 1 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (802, "Mod 1 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (810, "Mod 2 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (811, "Mod 2 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (812, "Mod 2 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (820, "Mod 3 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (821, "Mod 3 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (822, "Mod 3 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (830, "Mod 4 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (831, "Mod 4 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (832, "Mod 4 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (840, "Mod 5 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (841, "Mod 5 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (842, "Mod 5 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (850, "Mod 6 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (851, "Mod 6 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (852, "Mod 6 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (860, "Mod 7 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (861, "Mod 7 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (862, "Mod 7 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (870, "Mod 8 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (871, "Mod 8 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (872, "Mod 8 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (880, "Mod 9 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (881, "Mod 9 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (882, "Mod 9 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (890, "Mod 10 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (891, "Mod 10 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (892, "Mod 10 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (900, "Mod 11 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (901, "Mod 11 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (902, "Mod 11 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (910, "Mod 12 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (911, "Mod 12 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (912, "Mod 12 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (920, "Mod 13 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (921, "Mod 13 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (922, "Mod 13 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (930, "Mod 14 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (931, "Mod 14 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (932, "Mod 14 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (940, "Mod 15 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (941, "Mod 15 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (942, "Mod 15 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (950, "Mod 16 Source", 0.0, 15.0, 0.0, ParamUnit::None),
            (951, "Mod 16 Destination", 0.0, 46.0, 0.0, ParamUnit::None),
            (952, "Mod 16 Amount", -1.0, 1.0, 0.0, ParamUnit::None),
            (1010, "Voice Mode", 0.0, 2.0, 0.0, ParamUnit::None),
            (960, "Reverb Size", 0.0, 1.0, 0.5, ParamUnit::None),
            (961, "Reverb Decay", 0.3, 12.0, 2.0, ParamUnit::Seconds),
            (962, "Reverb Tone", -1.0, 1.0, 0.0, ParamUnit::None),
            (963, "Reverb Mix", 0.0, 1.0, 0.0, ParamUnit::None),
            (964, "Reverb On", 0.0, 1.0, 0.0, ParamUnit::None),
            (970, "Delay Time", 10.0, 1_000.0, 375.0, ParamUnit::Milliseconds),
            (971, "Delay Feedback", 0.0, 0.95, 0.35, ParamUnit::None),
            (972, "Delay Tone", -1.0, 1.0, 0.0, ParamUnit::None),
            (973, "Delay Mix", 0.0, 1.0, 0.0, ParamUnit::None),
            (974, "Delay On", 0.0, 1.0, 0.0, ParamUnit::None),
            (1000, "Level", 0.0, 1.0, 0.8, ParamUnit::None),
        ];
        for (id, name, min, max, default, unit) in kept {
            let info = infos.iter().find(|i| i.id == id).unwrap_or_else(|| panic!("param {id} is missing"));
            assert_eq!(info.name, name, "param {id}'s name");
            assert_eq!(info.range.min(), min, "{name}'s minimum");
            assert_eq!(info.range.max(), max, "{name}'s maximum");
            assert_eq!(info.default_plain, default, "{name}'s default");
            assert_eq!(params.get_plain(id), Some(default), "{name} does not start at its default");
            assert_eq!(info.unit, unit, "{name}'s unit");
        }
        assert_eq!(infos.len(), kept.len(), "a parameter is not in the contract");
        for id in RETIRED {
            assert!(params.get_plain(id).is_none(), "retired param {id} is back");
        }
        assert_eq!(StratumParamsParamId::Level.id(), 1000);
    }

    #[test]
    fn the_table_choices_keep_their_names_and_order() {
        let kept = [
            "Sine to Square",
            "Rising Harmonics",
            "Hollow Harmonics",
            "Octave Ladder",
            "Organ Bars",
            "Narrowing Pulse",
            "Hard Reset",
            "Bent Sine",
            "Folding Sine",
            "Sine Staircase",
            "Comb Saw",
            "Resonant Saw",
            "Vowel Walk",
            "Struck Bell",
            "Glass Harmonics",
            "Noise to Tone",
        ];
        let params = StratumParams::default();
        // Osc A's table, then Osc B's.
        for id in [100, 150] {
            for (value, name) in (0..16u8).map(f64::from).zip(kept) {
                assert_eq!(params.format_value(id, value).as_deref(), Some(name), "param {id}");
                assert_eq!(params.parse_value(id, name), Some(value), "param {id}");
            }
        }
    }

    #[test]
    fn the_table_sources_keep_their_names_and_order() {
        let params = StratumParams::default();
        // Osc A's, then Osc B's.
        for id in [101, 151] {
            for (value, name) in [(0.0, "Factory"), (1.0, "Imported")] {
                assert_eq!(params.format_value(id, value).as_deref(), Some(name), "param {id}");
                assert_eq!(params.parse_value(id, name), Some(value), "param {id}");
            }
        }
    }

    #[test]
    fn the_modes_grain_sources_and_grain_windows_keep_their_names_and_order() {
        let params = StratumParams::default();
        // Osc A's, then Osc B's.
        for (id, names) in [
            (200, &["Wavetable", "Granular"][..]),
            (205, &["Wavetable", "Granular"][..]),
            (201, &["Wavetable", "Sample"][..]),
            (206, &["Wavetable", "Sample"][..]),
            (280, &["Hann", "Gaussian", "Tukey", "Percussive"][..]),
            (285, &["Hann", "Gaussian", "Tukey", "Percussive"][..]),
        ] {
            for (value, name) in (0..4u8).map(f64::from).zip(names) {
                assert_eq!(params.format_value(id, value).as_deref(), Some(*name), "param {id}");
                assert_eq!(params.parse_value(id, name), Some(value), "param {id}");
            }
        }
        // The engine's windows are the parameter's, in the same order.
        assert!(Window::ALL.into_iter().enumerate().all(|(i, window)| window.to_index() == i));
    }

    /// A later mode goes at the end, as Spectral went after Quantize, so
    /// every saved choice keeps its meaning.
    #[test]
    fn the_warp_modes_keep_their_names_and_order() {
        let params = StratumParams::default();
        let names = ["Off", "Bend", "Sync", "Formant", "FM", "Quantize", "Spectral"];
        // Osc A's, then Osc B's.
        for id in [112, 162] {
            for (value, name) in (0..7u8).map(f64::from).zip(names) {
                assert_eq!(params.format_value(id, value).as_deref(), Some(name), "param {id}");
                assert_eq!(params.parse_value(id, name), Some(value), "param {id}");
            }
        }
    }

    #[test]
    fn the_filter_types_keep_their_names_and_order() {
        let params = StratumParams::default();
        for (value, name) in [(0.0, "Low Pass"), (1.0, "High Pass"), (2.0, "Band Pass"), (3.0, "Notch")] {
            assert_eq!(params.format_value(330, value).as_deref(), Some(name));
            assert_eq!(params.parse_value(330, name), Some(value));
        }
    }

    /// A later routing goes at the end, so every saved choice keeps its
    /// meaning.
    #[test]
    fn the_filter_2_routings_keep_their_names_and_order() {
        let params = StratumParams::default();
        for (value, name) in [(0.0, "Series"), (1.0, "Parallel")] {
            assert_eq!(params.format_value(370, value).as_deref(), Some(name));
            assert_eq!(params.parse_value(370, name), Some(value));
        }
    }

    /// A later shape goes at the end, so every saved choice keeps its
    /// meaning.
    #[test]
    fn the_lfo_shapes_keep_their_names_and_order() {
        let params = StratumParams::default();
        let names = ["Sine", "Triangle", "Saw Up", "Saw Down", "Square", "Sample and Hold"];
        for id in [623, 633, 643] {
            for (value, name) in (0..6u8).map(f64::from).zip(names) {
                assert_eq!(params.format_value(id, value).as_deref(), Some(name), "param {id}");
                assert_eq!(params.parse_value(id, name), Some(value), "param {id}");
            }
        }
    }

    /// A later mode goes at the end, so every saved choice keeps its
    /// meaning.
    #[test]
    fn the_voice_modes_keep_their_names_and_order() {
        let params = StratumParams::default();
        for (value, name) in [(0.0, "Poly"), (1.0, "Mono"), (2.0, "Legato")] {
            assert_eq!(params.format_value(1010, value).as_deref(), Some(name));
            assert_eq!(params.parse_value(1010, name), Some(value));
        }
    }

    /// Every mod slot lists the same sources and destinations, None first. A
    /// later one goes at the end, so every saved choice keeps its meaning.
    #[test]
    fn the_mod_sources_and_destinations_keep_their_names_and_order() {
        let params = StratumParams::default();
        for slot in 0..16 {
            let (source_id, destination_id) = (800 + 10 * slot, 801 + 10 * slot);
            for (value, name) in (0u8..).map(f64::from).zip(ModSource::variant_names()) {
                assert_eq!(params.format_value(source_id, value).as_deref(), Some(*name), "param {source_id}");
                assert_eq!(params.parse_value(source_id, name), Some(value), "param {source_id}");
            }
            for (value, name) in (0u8..).map(f64::from).zip(ModDestination::variant_names()) {
                let id = destination_id;
                assert_eq!(params.format_value(id, value).as_deref(), Some(*name), "param {id}");
                assert_eq!(params.parse_value(id, name), Some(value), "param {id}");
            }
        }
        assert_eq!(params.format_value(800, 0.0).as_deref(), Some("None"));
        assert_eq!(params.format_value(951, 46.0).as_deref(), Some("LFO 3 Depth"));
    }

    #[test]
    fn parameters_keep_their_text_keys() {
        assert_eq!(
            PARAM_KEYS,
            [
                (100, "osc_a.wavetable"),
                (101, "osc_a.table_source"),
                (110, "osc_a.wt_pos"),
                (112, "osc_a.warp_mode"),
                (113, "osc_a.warp_amount"),
                (120, "osc_a.level"),
                (130, "osc_a.unison"),
                (150, "osc_b.wavetable"),
                (151, "osc_b.table_source"),
                (160, "osc_b.wt_pos"),
                (162, "osc_b.warp_mode"),
                (163, "osc_b.warp_amount"),
                (170, "osc_b.level"),
                (180, "osc_b.unison"),
                (200, "gran_a.mode"),
                (201, "gran_a.source"),
                (210, "gran_a.size_ms"),
                (220, "gran_a.density"),
                (230, "gran_a.position"),
                (240, "gran_a.spray"),
                (250, "gran_a.frame_spray"),
                (260, "gran_a.pitch"),
                (270, "gran_a.scatter"),
                (280, "gran_a.window"),
                (290, "gran_a.freeze"),
                (205, "gran_b.mode"),
                (206, "gran_b.source"),
                (215, "gran_b.size_ms"),
                (225, "gran_b.density"),
                (235, "gran_b.position"),
                (245, "gran_b.spray"),
                (255, "gran_b.frame_spray"),
                (265, "gran_b.pitch"),
                (275, "gran_b.scatter"),
                (285, "gran_b.window"),
                (295, "gran_b.freeze"),
                (300, "filt1.cutoff"),
                (310, "filt1.resonance"),
                (320, "filt1.drive"),
                (330, "filt1.type"),
                (340, "filt2.cutoff"),
                (350, "filt2.resonance"),
                (360, "filt2.drive"),
                (370, "filt2.routing"),
                (380, "filt2.on"),
                (400, "sub.level"),
                (410, "noise.level"),
                (500, "env1.attack"),
                (510, "env1.decay"),
                (520, "env1.sustain"),
                (530, "env1.release"),
            (540, "env2.attack"),
            (550, "env2.decay"),
            (560, "env2.sustain"),
            (570, "env2.release"),
            (580, "env3.attack"),
            (590, "env3.decay"),
            (600, "env3.sustain"),
            (610, "env3.release"),
            (620, "lfo1.rate"),
            (621, "lfo1.depth"),
            (622, "lfo1.phase"),
            (623, "lfo1.shape"),
            (630, "lfo2.rate"),
            (631, "lfo2.depth"),
            (632, "lfo2.phase"),
            (633, "lfo2.shape"),
            (640, "lfo3.rate"),
            (641, "lfo3.depth"),
            (642, "lfo3.phase"),
            (643, "lfo3.shape"),
            (700, "macro1.value"),
            (701, "macro2.value"),
            (702, "macro3.value"),
            (703, "macro4.value"),
                (800, "mod1.source"),
                (801, "mod1.destination"),
                (802, "mod1.amount"),
                (810, "mod2.source"),
                (811, "mod2.destination"),
                (812, "mod2.amount"),
                (820, "mod3.source"),
                (821, "mod3.destination"),
                (822, "mod3.amount"),
                (830, "mod4.source"),
                (831, "mod4.destination"),
                (832, "mod4.amount"),
                (840, "mod5.source"),
                (841, "mod5.destination"),
                (842, "mod5.amount"),
                (850, "mod6.source"),
                (851, "mod6.destination"),
                (852, "mod6.amount"),
                (860, "mod7.source"),
                (861, "mod7.destination"),
                (862, "mod7.amount"),
                (870, "mod8.source"),
                (871, "mod8.destination"),
                (872, "mod8.amount"),
                (880, "mod9.source"),
                (881, "mod9.destination"),
                (882, "mod9.amount"),
                (890, "mod10.source"),
                (891, "mod10.destination"),
                (892, "mod10.amount"),
                (900, "mod11.source"),
                (901, "mod11.destination"),
                (902, "mod11.amount"),
                (910, "mod12.source"),
                (911, "mod12.destination"),
                (912, "mod12.amount"),
                (920, "mod13.source"),
                (921, "mod13.destination"),
                (922, "mod13.amount"),
                (930, "mod14.source"),
                (931, "mod14.destination"),
                (932, "mod14.amount"),
                (940, "mod15.source"),
                (941, "mod15.destination"),
                (942, "mod15.amount"),
                (950, "mod16.source"),
                (951, "mod16.destination"),
                (952, "mod16.amount"),
                (1010, "voice.mode"),
                (960, "reverb.size"),
                (961, "reverb.decay"),
                (962, "reverb.tone"),
                (963, "reverb.mix"),
                (964, "reverb.on"),
                (970, "delay.time_ms"),
                (971, "delay.feedback"),
                (972, "delay.tone"),
                (973, "delay.mix"),
                (974, "delay.on"),
            ]
        );
        let ids = StratumParams::default().collect_values().0;
        // Level, 1000, is the one parameter without a key.
        assert!(ids.into_iter().eq(PARAM_KEYS.into_iter().map(|(id, _)| id).chain([1000])));
    }

    #[test]
    fn params_and_state_follow_the_aura_contract() {
        aura_test::assert_no_duplicate_param_ids::<Stratum>();
        aura_test::assert_param_count_matches::<Stratum>();
        aura_test::assert_param_defaults_match::<Stratum>();
        aura_test::assert_state_round_trip::<Stratum>();
        aura_test::assert_corrupt_state_no_crash::<Stratum>();
        aura_test::assert_empty_state_no_crash::<Stratum>();
    }

    #[test]
    fn changed_parameters_survive_a_save_and_load() {
        let changed = [
            (100, 9.0),
            (101, 1.0),
            (110, 0.4),
            (112, 3.0),
            (113, 0.35),
            (120, 0.6),
            (130, 5.0),
            (150, 12.0),
            (151, 1.0),
            (160, 0.7),
            (162, 5.0),
            (163, 0.9),
            (170, 0.5),
            (180, 8.0),
            (200, 1.0),
            (205, 1.0),
            (201, 1.0),
            (206, 1.0),
            (210, 37.0),
            (215, 250.0),
            (220, 150.0),
            (225, 3.5),
            (230, 0.25),
            (235, 0.8),
            (240, 0.4),
            (245, 0.9),
            (250, 0.6),
            (255, 0.1),
            (260, -12.0),
            (265, 7.5),
            (270, 25.0),
            (275, 900.0),
            (280, 3.0),
            (285, 1.0),
            (290, 1.0),
            (295, 1.0),
            (300, 1_234.0),
            (310, 0.3),
            (320, 0.45),
            (330, 2.0),
            (340, 456.0),
            (350, 0.7),
            (360, 0.2),
            (370, 1.0),
            (380, 1.0),
            (400, 0.25),
            (410, 0.1),
            (500, 0.05),
            (510, 0.5),
            (520, 0.6),
            (530, 1.5),
            (540, 0.03),
            (550, 0.8),
            (560, 0.4),
            (570, 2.5),
            (580, 1.2),
            (590, 0.01),
            (600, 0.9),
            (610, 0.004),
            (620, 0.25),
            (621, 0.6),
            (622, 90.0),
            (623, 2.0),
            (630, 6.5),
            (631, 0.1),
            (632, 270.0),
            (633, 5.0),
            (640, 33.0),
            (641, 0.0),
            (642, 45.0),
            (643, 4.0),
            (700, 0.2),
            (701, 0.4),
            (702, 0.6),
            (703, 1.0),
            (800, 1.0),
            (801, 1.0),
            (802, 0.25),
            (810, 2.0),
            (811, 4.0),
            (812, -0.5),
            (820, 3.0),
            (821, 7.0),
            (822, 0.75),
            (830, 4.0),
            (831, 10.0),
            (832, -1.0),
            (840, 5.0),
            (841, 13.0),
            (842, 1.0),
            (850, 6.0),
            (851, 16.0),
            (852, -0.125),
            (860, 7.0),
            (861, 19.0),
            (862, 0.375),
            (870, 8.0),
            (871, 22.0),
            (872, -0.625),
            (880, 9.0),
            (881, 25.0),
            (882, 0.5),
            (890, 10.0),
            (891, 28.0),
            (892, -0.25),
            (900, 11.0),
            (901, 31.0),
            (902, 0.875),
            (910, 12.0),
            (911, 34.0),
            (912, -0.75),
            (920, 13.0),
            (921, 37.0),
            (922, 0.125),
            (930, 14.0),
            (931, 40.0),
            (932, -0.375),
            (940, 15.0),
            (941, 43.0),
            (942, 0.625),
            (950, 1.0),
            (951, 46.0),
            (952, -0.875),
            (1010, 2.0),
            (960, 0.8),
            (961, 5.5),
            (962, -0.4),
            (963, 0.6),
            (964, 1.0),
            (970, 250.0),
            (971, 0.7),
            (972, 0.3),
            (973, 0.45),
            (974, 1.0),
            (1000, 0.3),
        ];
        let saved = StratumParams::default();
        for (id, value) in changed {
            saved.set_plain(id, value);
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &encode_state(&saved)));
        for (id, value) in changed {
            assert_eq!(loaded.get_plain(id), Some(value), "param {id}");
        }
    }

    /// A project can hold a table choice this version does not have. AURA loads
    /// the nearest one it does, and nonsense as the first.
    #[test]
    fn a_saved_table_that_does_not_exist_loads_as_one_that_does() {
        for (saved, loads_as) in [(15.0, 15.0), (16.0, 15.0), (f64::INFINITY, 15.0), (-1.0, 0.0), (f64::NAN, 0.0)] {
            // AURA's oldest state format: how many, then each ID and value.
            let mut state = 1u32.to_le_bytes().to_vec();
            state.extend(100u32.to_le_bytes());
            state.extend(f64::to_le_bytes(saved));
            let params = playing(TableChoice::HardReset, 0.5);
            assert!(decode_state(&params, &state));
            assert_eq!(params.get_plain(100), Some(loads_as), "saved as {saved}");
            let played = render(&params, SR, 512, &chord([69]), &[], 2_048);
            assert_finite(&played.out, &format!("table saved as {saved}"));
        }
    }

    // ── Playing ────────────────────────────────────────────────────

    #[test]
    fn it_is_silent_without_notes() {
        let silent = render(&full_level(), SR, 512, &[], &[], 24_000);
        assert_eq!(peak(&silent.out), 0.0);
        assert!(silent.ends.is_empty());
    }

    #[test]
    fn a_note_plays_its_pitch_on_both_sides() {
        for key in [36, 60, 69, 96] {
            let played = render(&full_level(), SR, 512, &[NoteEvent::on(0, 1, key, 1.0)], &[], 48_000);
            assert!(played.out[0] == played.out[1], "key {key}: left and right differ");
            let steady = &played.out[0][4_800..];
            let level = tone_level(steady, hz(key), SR);
            assert!(is_full_source(level), "key {key}: level {level} at its pitch");
            let off_pitch = tone_level(steady, hz(key + 1), SR);
            assert!(off_pitch < 0.1 * level, "key {key}: level {off_pitch} a semitone up");
        }
    }

    /// The MASTER meter sees the output's peak: after master Level, so it
    /// drops with Level, and from every source that plays.
    #[test]
    fn the_meter_follows_the_output_and_master_level() {
        let params = full_level();
        assert_eq!(params.meter.take(), 0.0);
        let played = render(&params, SR, 512, &chord([57]), &[], 9_600);
        let loud = params.meter.take();
        assert!(is_full_source(loud), "peak {loud}");
        assert_eq!(loud, peak(&played.out));

        params.level.set_value(0.25);
        let played = render(&params, SR, 512, &chord([57]), &[], 9_600);
        let quiet = params.meter.take();
        assert_eq!(quiet, peak(&played.out));
        assert!((quiet / loud - 0.25).abs() < 0.01, "{quiet} is not a quarter of {loud}");

        // Each source on its own moves it, and silence leaves it at 0.
        let sources: [fn(&StratumParams); 3] = [
            |params| params.osc_b_level.set_value(1.0),
            |params| params.sub_level.set_value(1.0),
            |params| params.noise_level.set_value(1.0),
        ];
        for turn_up in sources {
            let params = only(turn_up);
            let played = render(&params, SR, 512, &chord([57]), &[], 4_800);
            let seen = params.meter.take();
            assert!(seen > 0.25 * FULL_SOURCE, "peak {seen}");
            assert_eq!(seen, peak(&played.out));
        }
        let silent = only(|_| ());
        render(&silent, SR, 512, &chord([57]), &[], 4_800);
        assert_eq!(silent.meter.take(), 0.0);
    }

    /// The faceplate's grain screen sees each slot's grains as they play:
    /// only while the slot is granular and heard, with the read head moving
    /// on from the position through the table or the sample, held there by
    /// freeze, and nothing once the notes have ended.
    #[test]
    fn the_grain_screen_follows_the_grains_playing() {
        use crate::grain_view::GrainPicture;
        let params = full_level();
        for (id, value) in [(200, 1.0), (220, 50.0), (230, 0.25)] {
            params.set_plain(id, value);
        }
        render(&params, SR, 512, &chord([57, 64]), &[], 9_600);
        let (a, fresh) = params.grain_view.read(0);
        assert!(fresh, "each block hands the grains over");
        assert!(a.active > 2, "{a:?}");
        assert_eq!(a.grains().len(), a.active.min(32) as usize);
        // In a table of 49 frames, from frame 12, one frame each 2,048
        // samples.
        let head = a.head.expect("a read head");
        let want = (0.25 * 48.0 + 9_600.0 / 2_048.0) / 48.0;
        assert!((head - want).abs() < 1e-3, "head {head}, not {want}");
        // Osc B is a wavetable oscillator, and turned down: nothing.
        assert_eq!(params.grain_view.read(1), (GrainPicture::EMPTY, true));

        // Frozen, the head stays at the position.
        params.set_plain(290, 1.0);
        render(&params, SR, 512, &chord([57]), &[], 9_600);
        assert_eq!(params.grain_view.read(0).0.head, Some(0.25));
        params.set_plain(290, 0.0);

        // From a sample a second long, the head moves on a sample a sample.
        params.load_sample_bytes(0, &sine_wav(480.0, 48_000), "tone.wav".into()).expect("a sample");
        params.set_plain(201, 1.0);
        render(&params, SR, 512, &chord([57]), &[], 9_600);
        let head = params.grain_view.read(0).0.head.expect("a read head");
        assert!((head - 0.45).abs() < 1e-3, "head {head}");

        // Turned down, or played out, nothing is shown.
        params.osc_a_level.set_value(0.0);
        render(&params, SR, 512, &chord([57]), &[], 4_800);
        assert_eq!(params.grain_view.read(0).0, GrainPicture::EMPTY);
        params.osc_a_level.set_value(1.0);
        let ended = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(4_800, 1, 57, 0.0)];
        render(&params, SR, 512, &ended, &[], 24_000);
        assert_eq!(params.grain_view.read(0).0, GrainPicture::EMPTY);
    }

    #[test]
    fn velocity_and_both_levels_scale_the_note() {
        let params = full_level();
        params.osc_a_level.set_value(0.5);
        params.level.set_value(0.5);
        let played = render(&params, SR, 512, &[NoteEvent::on(0, 1, 69, 0.5)], &[], 24_000);
        assert!(is_full_source(8.0 * peak(&played.out)), "peak {}", peak(&played.out));
    }

    /// Every table choice, at its first, middle and last frame: the note's
    /// harmonics are that frame's.
    #[test]
    fn table_and_position_pick_the_wave() {
        let choices = (0..TableChoice::variant_count()).map(TableChoice::from_index);
        for (choice, table) in choices.zip(factory_tables()) {
            for (position, frame) in [(0.0, 0), (0.5, 24), (1.0, 48)] {
                let played = render(&playing(choice, position), SR, 512, &chord([57]), &[], 14_400);
                let what = format!("{} at {position}", choice.name());
                assert_finite(&played.out, &what);
                assert!(peak(&played.out) < 1.02 * FULL_SOURCE, "{what}: peak {}", peak(&played.out));
                let wanted = harmonic_levels(table.cycle(frame, 0));
                for (nth, want) in (0..=8u8).zip(wanted).skip(1) {
                    let pitch = f32::from(nth) * hz(57);
                    let got = tone_level(&played.out[0][4_800..], pitch, SR) / FULL_SOURCE;
                    assert!((got - want).abs() < 0.01, "{what}: harmonic {nth} is {got}, not {want}");
                }
            }
        }
    }

    /// Changing the table while nothing sounds needs no crossfade, not even at
    /// the moment a note starts.
    #[test]
    fn a_note_starts_on_the_table_chosen() {
        let note = [NoteEvent::on(512, 1, 57, 1.0)];
        let chosen = render(&playing(TableChoice::HardReset, 0.5), SR, 512, &note, &[], 2_048);
        let params = playing(TableChoice::VowelWalk, 0.5);
        let changed = render_changing(&params, SR, 512, &note, &[], 2_048, |at| {
            if at == 512 {
                params.osc_a_table.set_value(TableChoice::HardReset);
            }
        });
        assert!(chosen.out == changed.out);
    }

    /// Through all sixteen tables in less time than one crossfade takes.
    #[test]
    fn a_held_note_ends_up_on_the_last_table_chosen() {
        let last = render(&playing(TableChoice::NoiseToTone, 0.5), SR, 32, &chord([57]), &[], 9_600);
        let params = playing(TableChoice::SineToSquare, 0.5);
        let mut table = 0;
        let changed = render_changing(&params, SR, 32, &chord([57]), &[], 9_600, |at| {
            if at >= 2_400 {
                params.osc_a_table.set_index(table);
                table += 1;
            }
        });
        assert!(last.out[0][..2_400] != changed.out[0][..2_400]);
        assert!(last.out[0][7_200..] == changed.out[0][7_200..]);
    }

    /// A note sounds from its note-on's own sample, stops within its release
    /// after the note-off, and tells the host it ended.
    #[test]
    fn a_note_lasts_from_note_on_to_note_off() {
        let (on, off) = (1_000, 9_000);
        let notes = [NoteEvent::on(on, 7, 69, 1.0), NoteEvent::off(off, 7, 69, 0.0)];
        let played = render(&full_level(), SR, 512, &notes, &[], 16_000);
        let (on, off) = (on as usize, off as usize);
        let x = &played.out[0];
        assert!(x[..=on].iter().all(|&s| s == 0.0), "sound before the note-on");
        assert!(peak(&[x[on..on + 480].to_vec()]) > 0.5 * FULL_SOURCE, "no sound after the note-on");
        assert!(peak(&[x[off - 480..off].to_vec()]) > 0.9 * FULL_SOURCE, "the note did not hold");
        assert!(x[off + RELEASE..].iter().all(|&s| s == 0.0), "sound after the release");

        assert_eq!(played.ends.len(), 1);
        let end = played.ends[0];
        assert!(matches!(end.kind, NoteEventKind::End));
        assert_eq!((end.note_id, end.key), (7, 69));
        assert!((off..off + RELEASE).contains(&(end.sample_offset as usize)), "ended at {}", end.sample_offset);
    }

    /// A host may send raw MIDI instead of CLAP notes. Both play alike.
    #[test]
    fn midi_notes_play_like_clap_notes() {
        let midi = [(100, MidiMessage::note_on(2, 69, 127)), (9_000, MidiMessage::note_off(2, 69, 0))];
        let notes = [NoteEvent::on(100, 1, 69, 1.0), NoteEvent::off(9_000, 1, 69, 0.0)];
        let from_midi = render(&full_level(), SR, 512, &[], &midi, 16_000);
        let from_clap = render(&full_level(), SR, 512, &notes, &[], 16_000);
        assert!(from_midi.out == from_clap.out);
        assert_eq!(from_midi.ends.len(), 1);
        assert_eq!((from_midi.ends[0].key, from_midi.ends[0].channel), (69, 2));
    }

    #[test]
    fn all_notes_off_and_all_sound_off_stop_every_note() {
        for controller in [120, 123] {
            let midi = [
                (0, MidiMessage::note_on(0, 60, 127)),
                (0, MidiMessage::note_on(1, 64, 127)),
                (9_000, MidiMessage::control_change(0, controller, 0)),
            ];
            let notes = [NoteEvent::on(0, 5, 67, 1.0)];
            let played = render(&full_level(), SR, 512, &notes, &midi, 16_000);
            assert!(peak(&[played.out[0][8_000..9_000].to_vec()]) > FULL_SOURCE);
            let after = &played.out[0][9_000 + RELEASE..];
            assert!(after.iter().all(|&s| s == 0.0), "CC {controller} left a note sounding");
            assert_eq!(played.ends.len(), 3, "CC {controller}");
        }
    }

    #[test]
    fn a_choked_note_stops() {
        let mut choke = NoteEvent::off(9_000, 1, 69, 0.0);
        choke.kind = NoteEventKind::Choke;
        let played = render(&full_level(), SR, 512, &[NoteEvent::on(0, 1, 69, 1.0), choke], &[], 16_000);
        assert!(played.out[0][9_000 + RELEASE..].iter().all(|&s| s == 0.0));
        assert_eq!(played.ends.len(), 1);
    }

    #[test]
    fn sixteen_notes_sound_together_and_a_seventeenth_steals_a_voice() {
        let keys = 48..64;
        let mut notes = chord(keys.clone());
        let held = render(&full_level(), SR, 512, &notes, &[], 48_000);
        for key in keys.clone() {
            let level = tone_level(&held.out[0][4_800..], hz(key), SR);
            assert!(is_full_source(level), "key {key}: level {level}");
        }
        assert!(held.ends.is_empty());

        notes.push(NoteEvent::on(0, 99, 72, 1.0));
        let stolen = render(&full_level(), SR, 512, &notes, &[], 48_000);
        let sounding = |key: i16| is_full_source(tone_level(&stolen.out[0][4_800..], hz(key), SR));
        assert!(sounding(72), "the seventeenth note does not sound");
        assert_eq!(keys.filter(|&key| sounding(key)).count(), 15, "one note should have lost its voice");
        assert_eq!(stolen.ends.len(), 1, "the host must be told which note ended");
    }

    #[test]
    fn a_seventeenth_note_steals_the_oldest_of_sixteen_held() {
        let mut notes = sixteen_held();
        notes.push(NoteEvent::on(5_000, 99, 72, 1.0));
        let played = render(&full_level(), SR, 512, &notes, &[], 48_000);
        assert_eq!(played.ends.len(), 1);
        let end = played.ends[0];
        assert!(matches!(end.kind, NoteEventKind::End));
        assert_eq!((end.note_id, end.key, end.sample_offset), (0, 48, 5_000));
        for key in (48..64).chain([72]) {
            let level = tone_level(&played.out[0][10_000..], hz(key), SR);
            assert_eq!(is_full_source(level), key != 48, "key {key}: level {level}");
        }
    }

    /// Three times round the pool: each new note ends the one 16 before it.
    #[test]
    fn repeated_steals_keep_taking_the_oldest_note_left() {
        let mut notes = sixteen_held();
        notes.extend((16..64u8).map(|i| NoteEvent::on(u32::from(i) * 100, i.into(), 48 + i16::from(i % 24), 1.0)));
        let played = render(&full_level(), SR, 512, &notes, &[], 8_000);
        assert_eq!(ended_ids(&played), (0..48).collect::<Vec<_>>());
        for (end, i) in played.ends.iter().zip(16u32..) {
            assert_eq!(end.sample_offset, i * 100, "note {} ended late or early", end.note_id);
        }
    }

    /// Age is when a note started, not which slot it is in: two notes end and
    /// two later ones take their slots, and those are the last to be stolen.
    #[test]
    fn a_note_in_a_reused_slot_is_as_old_as_its_own_start() {
        let mut notes = sixteen_held();
        notes.extend([NoteEvent::off(3_000, 0, 48, 0.0), NoteEvent::off(3_100, 5, 53, 0.0)]);
        notes.extend((5_000..).step_by(100).zip(16..34).map(|(at, id)| NoteEvent::on(at, id, 72, 1.0)));
        let played = render(&full_level(), SR, 512, &notes, &[], 8_000);
        let released = [0, 5];
        let stolen = (1..18).filter(|id| !released.contains(id));
        assert_eq!(ended_ids(&played), released.into_iter().chain(stolen).collect::<Vec<_>>());
    }

    /// A note id starting again is a new note: it is not the oldest any more.
    #[test]
    fn a_retriggered_note_counts_from_its_last_start() {
        let mut notes = sixteen_held();
        notes.push(NoteEvent::on(5_000, 0, 48, 1.0));
        notes.extend((5_100..).step_by(100).zip(16..32).map(|(at, id)| NoteEvent::on(at, id, 72, 1.0)));
        let played = render(&full_level(), SR, 512, &notes, &[], 8_000);
        assert_eq!(ended_ids(&played), (1..16).chain([0]).collect::<Vec<_>>());
    }

    /// Notes still fading out go before any held note, the oldest first (not
    /// the first released). Both are stolen well within their release.
    #[test]
    fn a_released_note_is_stolen_before_the_oldest_held_one() {
        let mut notes = sixteen_held();
        notes.extend([NoteEvent::off(5_000, 9, 57, 0.0), NoteEvent::off(5_010, 4, 52, 0.0)]);
        notes.extend((5_100..).step_by(10).zip(16..20).map(|(at, id)| NoteEvent::on(at, id, 72, 1.0)));
        let played = render(&full_level(), SR, 512, &notes, &[], 8_000);
        assert_eq!(ended_ids(&played), [4, 9, 0, 1]);
        let at: Vec<u32> = played.ends.iter().map(|end| end.sample_offset).collect();
        assert_eq!(at, [5_100, 5_110, 5_120, 5_130]);
    }

    /// MIDI notes have no ids to tell them apart. A note just like the one it
    /// steals is a new note all the same, so the next steal takes another.
    #[test]
    fn a_midi_note_that_steals_its_double_is_the_newest() {
        let mut midi: Vec<_> = (0..16u8).map(|i| (u32::from(i) * 100, MidiMessage::note_on(0, 48 + i, 127))).collect();
        midi.push((5_000, MidiMessage::note_on(0, 48, 127)));
        midi.push((5_100, MidiMessage::note_on(0, 80, 127)));
        let played = render(&full_level(), SR, 512, &[], &midi, 8_000);
        let ended: Vec<i16> = played.ends.iter().map(|end| end.key).collect();
        assert_eq!(ended, [48, 49]);
    }

    #[test]
    fn a_reset_stops_every_note_at_once() {
        let params = full_level();
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(&params, SR);
        let mut notes = NoteBuffer::new();
        for event in chord(60..80) {
            notes.push(event);
        }
        let (out, _) = process_block(&mut state, &params, SR, &notes, &UmpBuffer::new(), 512);
        assert!(peak(&out) > 0.0);
        Stratum::reset(&mut state, &params, &AudioConfig::new(SR, 512).with_channels(0, 2));
        let (out, ends) = process_block(&mut state, &params, SR, &NoteBuffer::new(), &UmpBuffer::new(), 512);
        assert_eq!(peak(&out), 0.0);
        assert!(ends.is_empty());
        // And it plays again, stealing the oldest of the new notes.
        let (out, ends) = process_block(&mut state, &params, SR, &notes, &UmpBuffer::new(), 512);
        assert!(peak(&out) > 0.0);
        let stolen: Vec<i32> = ends.iter().map(|end| end.note_id).collect();
        assert_eq!(stolen, [0, 1, 2, 3]);
    }

    // ── Osc B, sub, noise and the voice mix ───────────────────────

    /// Osc B, the sub and the noise start turned off, so a new instance plays
    /// Osc A alone, and what Osc B is set to makes no difference.
    #[test]
    fn a_new_instance_plays_osc_a_alone() {
        let fresh = StratumParams::default();
        for id in [170, 400, 410] {
            assert_eq!(fresh.get_plain(id), Some(0.0), "param {id}");
        }
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(9_000, 1, 57, 0.0)];
        let played = render(&fresh, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        let changed = StratumParams::default();
        changed.osc_b_table.set_value(TableChoice::HardReset);
        changed.osc_b_position.set_value(0.6);
        assert!(render(&changed, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// Osc B is the same oscillator as Osc A: set alike, each alone plays
    /// exactly the same, through table changes too.
    #[test]
    fn osc_b_plays_as_osc_a_does() {
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        for (table, position) in
            [(TableChoice::SineToSquare, 0.0), (TableChoice::VowelWalk, 0.3), (TableChoice::StruckBell, 1.0)]
        {
            let osc_a = render(&playing(table, position), SR, 512, &notes, &[], 16_000);
            let osc_b = render(&osc_b_playing(table, position), SR, 512, &notes, &[], 16_000);
            assert!(peak(&osc_a.out) > 0.0);
            assert!(osc_a.out == osc_b.out, "{} at {position}", table.name());
        }

        let tables = [TableChoice::StruckBell, TableChoice::NoiseToTone];
        let (a, b) = (playing(tables[0], 1.0), osc_b_playing(tables[0], 1.0));
        let (mut turn_a, mut turn_b) = (0, 0);
        let osc_a = render_changing(&a, SR, 1_009, &notes, &[], 16_000, |_| {
            turn_a += 1;
            a.osc_a_table.set_value(tables[turn_a % 2]);
        });
        let osc_b = render_changing(&b, SR, 1_009, &notes, &[], 16_000, |_| {
            turn_b += 1;
            b.osc_b_table.set_value(tables[turn_b % 2]);
        });
        assert!(osc_a.out == osc_b.out, "changing tables");
    }

    #[test]
    fn the_sub_is_a_sine_an_octave_below_the_note() {
        let params = only(|params| params.sub_level.set_value(1.0));
        for key in [36, 69, 96, 127] {
            let played = render(&params, SR, 512, &chord([key]), &[], 48_000);
            let steady = &played.out[0][4_800..];
            let level = tone_level(steady, hz(key) / 2.0, SR);
            assert!(is_full_source(level), "key {key}: level {level} an octave down");
            // A sine has nothing above itself to alias.
            for (nth, pitch) in [(2, hz(key)), (3, 1.5 * hz(key))] {
                let level = tone_level(steady, pitch, SR);
                assert!(level < 0.01 * FULL_SOURCE, "key {key}: harmonic {nth} of the sub is at {level}");
            }
        }
    }

    /// The noise is the same on every run and its own in each voice. How it
    /// is white and within full scale is tested on the generator itself.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_noise_is_repeatable_and_its_own_in_each_voice() {
        let params = only(|params| params.noise_level.set_value(1.0));
        let played = render(&params, SR, 512, &chord([60]), &[], 24_000);
        assert!(render(&params, SR, 512, &chord([60]), &[], 24_000).out == played.out, "the noise changed");
        let steady = &played.out[0][4_800..];
        assert!(rms(steady) > 0.5 * FULL_SOURCE, "the noise did not sound");

        // The same note in the next voice: a velocity-0 note holds the first.
        let next = render(&params, SR, 512, &[NoteEvent::on(0, 0, 60, 0.0), NoteEvent::on(0, 1, 60, 1.0)], &[], 24_000);
        let other = &next.out[0][4_800..];
        let shared: f32 = steady.iter().zip(other).map(|(a, b)| a * b).sum();
        let correlation = shared / (rms(steady) * rms(other) * steady.len() as f32);
        assert!(correlation.abs() < 0.05, "two voices' noise correlate by {correlation}");

        // So sixteen voices add up like independent noise: four times one.
        let sixteen = render(&params, SR, 512, &chord([60; 16]), &[], 24_000);
        let ratio = rms(&sixteen.out[0][4_800..]) / rms(steady);
        assert!((ratio - 4.0).abs() < 0.4, "sixteen voices of noise are {ratio} times one");
    }

    /// Each source's level sets its own loudness, whatever the others are set
    /// to: Osc A at 0.8 is as loud with the sub at full level as without it,
    /// and the sub is at full level beside it.
    #[test]
    fn one_source_level_does_not_change_another() {
        let alone = only(|params| params.osc_a_level.set_value(0.8));
        let with_sub = only(|params| {
            params.osc_a_level.set_value(0.8);
            params.sub_level.set_value(1.0);
        });
        let alone = render(&alone, SR, 512, &chord([69]), &[], 48_000);
        let with_sub = render(&with_sub, SR, 512, &chord([69]), &[], 48_000);
        let (alone, with_sub) = (&alone.out[0][4_800..], &with_sub.out[0][4_800..]);
        let osc_a = tone_level(alone, hz(69), SR);
        assert!(is_full_source(osc_a / 0.8), "Osc A alone is at {osc_a}");
        let beside_sub = tone_level(with_sub, hz(69), SR);
        assert!((beside_sub / osc_a - 1.0).abs() < 0.01, "Osc A is at {beside_sub} beside the sub, {osc_a} alone");
        let sub = tone_level(with_sub, hz(69) / 2.0, SR);
        assert!(is_full_source(sub), "the sub is at {sub}");
    }

    /// Every source at full level in sixteen full-velocity voices, all on one
    /// key so the waves line up: each source has a fixed quarter of full
    /// scale, so it holds.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn every_source_at_full_level_in_sixteen_voices_stays_within_full_scale() {
        use std::io::Write;
        for sr in SAMPLE_RATES {
            let mut loudest = 0.0f32;
            for (table, position) in [(TableChoice::SineToSquare, 0.0), (TableChoice::NarrowingPulse, 1.0)] {
                let params = every_source(table, position);
                let played = render(&params, sr, 512, &chord([45; 16]), &[], (0.25 * sr) as usize);
                let what = format!("sr={sr}, {} at {position}", table.name());
                assert_finite(&played.out, &what);
                let peak = peak(&played.out);
                // Bar the 1 % or so a wave may rise between its samples.
                assert!(peak > 0.25 * FULL_MIX && peak <= 1.02 * FULL_MIX, "{what}: peak {peak}");
                loudest = loudest.max(peak);
            }
            // Straight to stderr, past the test harness, so the CI log has it.
            let _ = writeln!(
                std::io::stderr(),
                "every source at full level, 16 voices at {sr} Hz: peak {:.3} of the mix's full scale, {:.1} dB below it",
                loudest / FULL_MIX,
                -20.0 * (loudest / FULL_MIX).log10()
            );
        }
    }

    // ── Amp envelope and filter 1 ─────────────────────────────────

    /// Attack, decay, sustain and release, each as long as it is set to: an
    /// A440 sine's level at the middle and end of each stage.
    #[test]
    fn the_amp_envelope_shapes_each_note() {
        let params = full_level();
        params.amp_attack.set_value(0.1);
        params.amp_decay.set_value(0.1);
        params.amp_sustain.set_value(0.5);
        params.amp_release.set_value(0.2);
        let notes = [NoteEvent::on(0, 1, 69, 1.0), NoteEvent::off(24_000, 1, 69, 0.0)];
        let played = render(&params, SR, 512, &notes, &[], 40_000);
        let x = &played.out[0];
        // The peak over the period of A440 around `at`.
        let level = |at: usize| peak(&[x[at - 55..at + 55].to_vec()]) / FULL_SOURCE;
        // Up in 4,800 samples, down to half in 4,800, then from half to
        // silence in 9,600 after the note-off.
        for (at, want) in [(2_400, 0.5), (4_800, 1.0), (7_200, 0.75), (14_400, 0.5), (24_000, 0.5), (28_800, 0.25)] {
            let got = level(at);
            assert!((got - want).abs() < 0.02, "sample {at}: level {got}, not {want}");
        }
        assert!(x[33_604..].iter().all(|&s| s == 0.0), "sound after the release");
        assert_eq!(played.ends.len(), 1);
        let end = played.ends[0].sample_offset;
        assert!((33_596..=33_602).contains(&end), "the note ended at {end}");
    }

    /// The host is told how long a note can ring on after its note-off: 1.5 s
    /// at 48 kHz is 72,000 samples, and 3 s 144,000. It holds from `init` and
    /// from `reset`, before any block is processed.
    #[test]
    fn the_tail_is_as_long_as_the_release() {
        let params = full_level();
        params.amp_release.set_value(1.5);
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(&params, SR);
        assert_eq!(Stratum::tail_length(&state), 72_000, "after init");
        process_block(&mut state, &params, SR, &NoteBuffer::new(), &UmpBuffer::new(), 64);
        assert_eq!(Stratum::tail_length(&state), 72_000, "after a block");
        params.amp_release.set_value(3.0);
        Stratum::reset(&mut state, &params, &AudioConfig::new(SR, 64).with_channels(0, 2));
        assert_eq!(Stratum::tail_length(&state), 144_000, "after a reset");
    }

    /// A saw at 110 Hz through each type at 990 Hz, its ninth harmonic: how
    /// much of its second, ninth and thirtieth harmonics each lets through,
    /// against the filter open, is near the textbook filter's.
    #[test]
    fn each_filter_type_shapes_a_saw() {
        let saw = |params: &StratumParams| {
            params.osc_a_table.set_value(TableChoice::RisingHarmonics);
            params.osc_a_position.set_value(1.0);
            render(params, SR, 512, &chord([45]), &[], 48_000)
        };
        let dry = saw(&full_level());
        let level = |played: &Rendered, nth: f32| tone_level(&played.out[0][9_600..], nth * hz(45), SR);
        // Each harmonic's share let through, at least and at most.
        for (kind, limits) in [
            (FilterType::LowPass, [(0.97, 1.01), (0.67, 0.74), (0.0, 0.12)]),
            (FilterType::HighPass, [(0.0, 0.07), (0.67, 0.74), (0.97, 1.01)]),
            (FilterType::BandPass, [(0.25, 0.37), (0.97, 1.01), (0.35, 0.5)]),
            (FilterType::Notch, [(0.9, 1.0), (0.0, 0.03), (0.85, 0.95)]),
        ] {
            let played = saw(&filtered(kind, 990.0));
            for (nth, (least, most)) in [2.0, 9.0, 30.0].into_iter().zip(limits) {
                let share = level(&played, nth) / level(&dry, nth);
                assert!((least..=most).contains(&share), "{}: harmonic {nth} at {share}", kind.name());
            }
        }
    }

    /// A new instance plays through filter 1 open: a low pass at 20 kHz, with
    /// no resonance and no drive. A 110 Hz saw's 4th harmonic, at 440 Hz, is
    /// as it is with those set, and as the table has it, at Osc A's share of
    /// the voice: 12 dB below what the levels' old shared scaling gave it.
    #[test]
    fn a_new_instance_plays_through_the_open_filter() {
        let saw = |params: StratumParams| {
            params.osc_a_table.set_value(TableChoice::RisingHarmonics);
            params.osc_a_position.set_value(1.0);
            render(&params, SR, 512, &chord([45]), &[], 48_000)
        };
        let fresh = saw(StratumParams::default());
        let open = StratumParams::default();
        open.filt1_type.set_value(FilterType::LowPass);
        open.filt1_cutoff.set_value(20_000.0);
        open.filt1_resonance.set_value(0.0);
        open.filt1_drive.set_value(0.0);
        let open = saw(open);
        let fourth = |played: &Rendered| tone_level(&played.out[0][9_600..], 4.0 * hz(45), SR);
        let share = fourth(&fresh) / fourth(&open);
        assert!((share - 1.0).abs() < 0.01, "the 4th harmonic at {share} of the open filter's");
        // Osc A's level and the master level both start at 0.8, and Osc A
        // gets its level times SOURCE_GAIN of the voice.
        let table = &factory_tables()[TableChoice::RisingHarmonics.to_index()];
        let want = harmonic_levels(table.cycle(48, 0))[4];
        let got = fourth(&fresh) / (0.64 * FULL_SOURCE);
        assert!((got - want).abs() < 0.01, "the 4th harmonic is {got}, not {want}");
    }

    // ── Granular ───────────────────────────────────────────────────

    /// Osc A and Osc B: each one's name, its level's ID, and how far its
    /// granular IDs are from Osc A's.
    const SLOTS: [(&str, u32, u32); 2] = [("Osc A", 120, 0), ("Osc B", 170, 5)];

    /// The master level fully up and `slot` alone at full level in granular
    /// mode, frozen at `position` in `table` (both slots' table), its grains
    /// 50 ms long and 80 a second: four overlap, and unsprayed they play the
    /// frame in step with the note, as the wavetable oscillator does.
    fn grains_alone((_, level, offset): (&str, u32, u32), table: TableChoice, position: f64) -> StratumParams {
        let params = only(|params| {
            params.osc_a_table.set_value(table);
            params.osc_b_table.set_value(table);
            params.set_plain(level, 1.0);
        });
        for (id, value) in [(200, 1.0), (290, 1.0), (230, position), (210, 50.0), (220, 80.0)] {
            params.set_plain(id + offset, value);
        }
        params
    }

    /// Both slots start in wavetable mode, and there the granular settings
    /// make no difference at all: every sample is the same as with them at
    /// their defaults, with every source playing. With the tests above, which
    /// pin the wavetable sound, this keeps every sound from before the
    /// granular mode as it was.
    #[test]
    fn in_wavetable_mode_the_granular_settings_change_nothing() {
        let fresh = StratumParams::default();
        assert_eq!(fresh.gran_a_mode.value(), OscMode::Wavetable);
        assert_eq!(fresh.gran_b_mode.value(), OscMode::Wavetable);
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        let plain = every_source(TableChoice::VowelWalk, 0.3);
        let unusual = every_source(TableChoice::VowelWalk, 0.3);
        // Every granular setting but the modes, away from its default, with a
        // sample loaded into each slot.
        let loop_wav = sine_wav(480.0, 4_800);
        for slot in 0..2 {
            unusual.samples.load_bytes(slot, &loop_wav, "loop.wav".into()).expect("a sample");
        }
        let settings = [
            (201, 1.0),
            (210, 7.0),
            (220, 150.0),
            (230, 0.6),
            (240, 0.4),
            (250, 0.8),
            (260, -7.0),
            (270, 300.0),
            (280, 3.0),
            (290, 1.0),
        ];
        for (id, value) in settings {
            for (_, _, offset) in SLOTS {
                unusual.set_plain(id + offset, value);
            }
        }
        let played = render(&plain, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&unusual, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// A project saved before the granular block holds none of its
    /// parameters. It loads with both slots in wavetable mode and every
    /// granular setting at its default, and plays as its own settings do.
    #[test]
    fn a_project_saved_without_the_granular_block_loads_as_wavetables() {
        let saved: [(u32, f64); 17] = [
            (100, 9.0),
            (110, 0.4),
            (120, 0.6),
            (150, 12.0),
            (160, 0.7),
            (170, 0.5),
            (300, 1_234.0),
            (310, 0.3),
            (320, 0.45),
            (330, 2.0),
            (400, 0.25),
            (410, 0.1),
            (500, 0.05),
            (510, 0.5),
            (520, 0.6),
            (530, 1.5),
            (1000, 0.3),
        ];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 17u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        let granular: Vec<ParamInfo> =
            loaded.param_infos().into_iter().filter(|info| (200..300).contains(&info.id)).collect();
        assert_eq!(granular.len(), 22);
        for info in granular {
            assert_eq!(loaded.get_plain(info.id), Some(info.default_plain), "param {}", info.id);
        }
        assert_eq!(loaded.gran_a_mode.value(), OscMode::Wavetable);
        assert_eq!(loaded.gran_b_mode.value(), OscMode::Wavetable);
        assert_eq!(loaded.gran_a_source.value(), GrainSource::Wavetable);
        assert_eq!(loaded.gran_b_source.value(), GrainSource::Wavetable);

        let by_hand = StratumParams::default();
        for (id, value) in saved {
            by_hand.set_plain(id, value);
        }
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(9_000, 1, 57, 0.0)];
        let played = render(&loaded, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&by_hand, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// In granular mode, each slot plays the note's pitch from its table at
    /// its full share, as the wavetable oscillator does: here with every
    /// granular setting at its default but freeze, which holds the grains on
    /// the first frame, a sine.
    #[test]
    fn each_slot_plays_its_wavetable_as_grains() {
        for (name, level_id, offset) in SLOTS {
            for key in [45, 69, 84] {
                let params = only(|params| {
                    params.set_plain(level_id, 1.0);
                    params.set_plain(200 + offset, 1.0);
                    params.set_plain(290 + offset, 1.0);
                });
                let played = render(&params, SR, 512, &chord([key]), &[], 48_000);
                assert_finite(&played.out, name);
                let steady = &played.out[0][9_600..];
                let level = tone_level(steady, hz(key), SR);
                assert!(is_full_source(level), "{name}, key {key}: level {level} at its pitch");
                let off_pitch = tone_level(steady, hz(key + 1), SR);
                assert!(off_pitch < 0.1 * level, "{name}, key {key}: level {off_pitch} a semitone up");
            }
        }
    }

    /// Frozen grains play the frame at their own position, whatever Osc A's
    /// wavetable position is set to: the note's harmonics are that frame's.
    #[test]
    fn frozen_grains_play_the_frame_at_their_position() {
        for choice in [TableChoice::RisingHarmonics, TableChoice::VowelWalk, TableChoice::StruckBell] {
            let table = &factory_tables()[choice.to_index()];
            for (position, frame) in [(0.0, 0), (0.5, 24), (1.0, 48)] {
                let params = grains_alone(SLOTS[0], choice, position);
                params.osc_a_position.set_value(1.0 - position);
                let played = render(&params, SR, 512, &chord([57]), &[], 14_400);
                let what = format!("{} at {position}", choice.name());
                assert_finite(&played.out, &what);
                let wanted = harmonic_levels(table.cycle(frame, 0));
                for (nth, want) in (0..=8u8).zip(wanted).skip(1) {
                    let pitch = f32::from(nth) * hz(57);
                    let got = tone_level(&played.out[0][4_800..], pitch, SR) / FULL_SOURCE;
                    assert!((got - want).abs() < 0.02, "{what}: harmonic {nth} is {got}, not {want}");
                }
            }
        }
    }

    /// Osc A from wavetable to granular mode and back under a held A2, first
    /// with time for each crossfade to finish, then without: never steeper
    /// than half as much again as the steepest of either mode held still.
    #[test]
    fn changing_the_mode_does_not_click() {
        let modes = [OscMode::Wavetable, OscMode::Granular];
        let held = |mode: OscMode| {
            let params = grains_alone(SLOTS[0], TableChoice::SineToSquare, 0.0);
            params.gran_a_mode.set_value(mode);
            params
        };
        let still = modes.map(|mode| max_step(&render(&held(mode), SR, 512, &chord([45]), &[], 9_600).out[0]));
        let limit = 1.5 * still[0].max(still[1]);
        for block in [1_009, 50] {
            let params = held(modes[0]);
            let mut turn = 0;
            let played = render_changing(&params, SR, block, &chord([45]), &[], 16 * 1_009, |_| {
                turn += 1;
                params.gran_a_mode.set_value(modes[turn % 2]);
            });
            assert!(peak(&played.out) > 0.5 * FULL_SOURCE, "every {block} samples: peak {}", peak(&played.out));
            let step = max_step(&played.out[0]);
            assert!(step < limit, "every {block} samples: stepped by {step}, limit {limit}");
        }
    }

    /// Back and forth between two tables in granular mode, as
    /// `changing_the_table_does_not_click` does in wavetable mode: each grain
    /// crossfades from one table to the other, as the oscillator does.
    #[test]
    fn changing_the_table_in_granular_mode_does_not_click() {
        let tables = [TableChoice::StruckBell, TableChoice::NoiseToTone];
        let still = tables.map(|table| {
            let params = grains_alone(SLOTS[0], table, 1.0);
            max_step(&render(&params, SR, 512, &chord([45]), &[], 9_600).out[0])
        });
        let limit = 1.5 * still[0].max(still[1]);
        for block in [1_009, 50] {
            let params = grains_alone(SLOTS[0], tables[0], 1.0);
            let mut turn = 0;
            let played = render_changing(&params, SR, block, &chord([45]), &[], 16 * 1_009, |_| {
                turn += 1;
                params.osc_a_table.set_value(tables[turn % 2]);
            });
            let step = max_step(&played.out[0]);
            assert!(step < limit, "every {block} samples: stepped by {step}, limit {limit}");
        }
    }

    /// Sixteen loud notes with every source on and both slots granular, at
    /// the corners of the granular settings, with every window, at the lowest
    /// and highest sample rates, reading their wavetables and then a sample
    /// of full-scale noise loaded into each: finite, and each voice within
    /// twice full scale, so all of them together too.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn granular_corners_stay_finite_and_bounded() {
        let mut white = Noise::seeded(3);
        let noise: Vec<f32> = (0..9_000).map(|_| white.sample()).collect();
        let noise = wav(Store::F32, 44_100, &mono(&noise));
        let notes = chord((24..=114).step_by(6));
        // Size, density, spray, frame spray, pitch, scatter and freeze.
        let corners = [
            (5.0, 200.0, 1.0, 1.0, 24.0, 1_200.0, 0.0),
            (500.0, 200.0, 0.0, 0.0, -24.0, 0.0, 1.0),
            (5.0, 1.0, 0.0, 1.0, -24.0, 1_200.0, 1.0),
            (500.0, 1.0, 1.0, 0.0, 24.0, 0.0, 0.0),
        ];
        for (sr, from_sample) in [(44_100.0, false), (192_000.0, false), (44_100.0, true), (192_000.0, true)] {
            let frames = (0.05 * sr) as usize;
            for window in 0..4u8 {
                for (size, density, spray, frame_spray, pitch, scatter, freeze) in corners {
                    let params = every_source(TableChoice::NarrowingPulse, 1.0);
                    if from_sample {
                        for slot in 0..2 {
                            params.samples.load_bytes(slot, &noise, "noise.wav".into()).expect("a sample");
                        }
                    }
                    let settings = [
                        (200, 1.0),
                        (201, if from_sample { 1.0 } else { 0.0 }),
                        (210, size),
                        (220, density),
                        (230, 0.5),
                        (240, spray),
                        (250, frame_spray),
                        (260, pitch),
                        (270, scatter),
                        (280, f64::from(window)),
                        (290, freeze),
                    ];
                    for (id, value) in settings {
                        for (_, _, offset) in SLOTS {
                            params.set_plain(id + offset, value);
                        }
                    }
                    let played = render(&params, sr, 512, &notes, &[], frames);
                    let what = format!(
                        "sr={sr}, sample {from_sample}, window {window}, {size} ms, {density}/s, pitch {pitch}"
                    );
                    assert_finite(&played.out, &what);
                    assert!(peak(&played.out) <= 2.0 * FULL_MIX, "{what}: peak {}", peak(&played.out));
                }
            }
        }
    }

    // ── Warp ───────────────────────────────────────────────────────

    /// Osc A and Osc B: each one's name, its level's ID and its warp mode's
    /// ID. Its warp amount's ID is one above its mode's.
    const WARPS: [(&str, u32, u32); 2] = [("Osc A", 120, 112), ("Osc B", 170, 162)];

    /// Every warp mode but Off and Spectral. Spectral moves harmonics, and the
    /// sine the tests below play has only the first, which it leaves where
    /// it is: its own tests below play richer waves.
    const WARPING: [WarpMode; 5] =
        [WarpMode::Bend, WarpMode::Sync, WarpMode::Formant, WarpMode::Fm, WarpMode::Quantize];

    /// A warp mode as the plain value its parameter takes: its index.
    fn warp_value(mode: WarpMode) -> f64 {
        f64::from(u32::try_from(mode.to_index()).expect("a small index"))
    }

    /// The master level fully up and `slot` alone at full level, playing the
    /// first frame of the first table (a sine), warped by `mode` at `amount`.
    /// The other slot, on the same sine, turned down, is what FM reads.
    fn warped((_, level, mode_id): (&str, u32, u32), mode: WarpMode, amount: f64) -> StratumParams {
        let params = only(|params| {
            params.set_plain(level, 1.0);
        });
        params.set_plain(mode_id, warp_value(mode));
        params.set_plain(mode_id + 1, amount);
        params
    }

    /// Both warps start off, and off, the amount makes no difference at all:
    /// every sample is the same as with it at its default, with every source
    /// playing. With the tests above, which pin the wavetable sound, this
    /// keeps every sound from before the warps as it was.
    #[test]
    fn with_the_warp_off_its_amount_changes_nothing() {
        let fresh = StratumParams::default();
        assert_eq!(fresh.osc_a_warp_mode.value(), WarpMode::Off);
        assert_eq!(fresh.osc_b_warp_mode.value(), WarpMode::Off);
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        let plain = every_source(TableChoice::VowelWalk, 0.3);
        let unusual = every_source(TableChoice::VowelWalk, 0.3);
        for (_, _, mode_id) in WARPS {
            unusual.set_plain(mode_id + 1, 0.9);
        }
        let played = render(&plain, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&unusual, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// A project saved before the warps holds none of their parameters. It
    /// loads with both warps off, at their default amounts, and plays as its
    /// own settings do.
    #[test]
    fn a_project_saved_before_the_warps_loads_with_them_off() {
        let saved: [(u32, f64); 20] = [
            (100, 9.0),
            (110, 0.4),
            (120, 0.6),
            (150, 12.0),
            (160, 0.7),
            (170, 0.5),
            (200, 1.0),
            (230, 0.3),
            (250, 0.5),
            (300, 1_234.0),
            (310, 0.3),
            (320, 0.45),
            (330, 2.0),
            (400, 0.25),
            (410, 0.1),
            (500, 0.05),
            (510, 0.5),
            (520, 0.6),
            (530, 1.5),
            (1000, 0.3),
        ];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 20u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        for id in [112, 113, 162, 163] {
            assert_eq!(loaded.get_plain(id), Some(0.0), "param {id}");
        }
        assert_eq!(loaded.osc_a_warp_mode.value(), WarpMode::Off);
        assert_eq!(loaded.osc_b_warp_mode.value(), WarpMode::Off);

        let by_hand = StratumParams::default();
        for (id, value) in saved {
            by_hand.set_plain(id, value);
        }
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(9_000, 1, 57, 0.0)];
        let played = render(&loaded, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&by_hand, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// Each warp mode changes the sound of each oscillator, and plays at the
    /// note's pitch: the warped wave repeats with the note.
    #[test]
    fn each_warp_mode_changes_the_wave_and_keeps_the_pitch() {
        for slot in WARPS {
            let plain = render(&warped(slot, WarpMode::Off, 0.8), SR, 512, &chord([57]), &[], 9_600);
            for mode in WARPING {
                let what = format!("{} {}", slot.0, mode.name());
                let played = render(&warped(slot, mode, 0.8), SR, 512, &chord([57]), &[], 9_600);
                assert_finite(&played.out, &what);
                let steady = &played.out[0][4_800..];
                let difference: Vec<f32> = steady.iter().zip(&plain.out[0][4_800..]).map(|(a, b)| a - b).collect();
                assert!(rms(&difference) > 0.1 * FULL_SOURCE, "{what}: changed by {}", rms(&difference));
                // A note's cycle at 220 Hz is 218.18 samples, so eleven
                // cycles are 2,400 samples, near enough.
                let (first, later) = (&steady[..2_400], &steady[2_400..4_800]);
                let drift: Vec<f32> = first.iter().zip(later).map(|(a, b)| a - b).collect();
                assert!(rms(&drift) < 0.1 * rms(first), "{what}: not at the note's pitch");
            }
        }
    }

    /// In granular mode the warp does nothing: every sample is the same as
    /// with both warps off, with both slots granular and every source on.
    #[test]
    fn in_granular_mode_the_warp_changes_nothing() {
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        let granular = || {
            let params = every_source(TableChoice::VowelWalk, 0.3);
            for (id, value) in [(200, 1.0), (210, 50.0), (220, 80.0), (250, 0.4)] {
                for (_, _, offset) in SLOTS {
                    params.set_plain(id + offset, value);
                }
            }
            params
        };
        let plain = render(&granular(), SR, 512, &notes, &[], 16_000);
        assert!(peak(&plain.out) > 0.0);
        for (mode_a, mode_b) in [(WarpMode::Sync, WarpMode::Fm), (WarpMode::Fm, WarpMode::Formant)] {
            let params = granular();
            params.osc_a_warp_mode.set_value(mode_a);
            params.osc_b_warp_mode.set_value(mode_b);
            params.osc_a_warp_amount.set_value(0.8);
            params.osc_b_warp_amount.set_value(0.6);
            let played = render(&params, SR, 512, &notes, &[], 16_000);
            assert!(played.out == plain.out, "{} and {}", mode_a.name(), mode_b.name());
        }
    }

    /// Sixteen loud notes with every source on and both oscillators warped,
    /// in every mode, at both ends of the amount, on a sharp table and on a
    /// smooth one, at the lowest and highest sample rates: finite, and each
    /// voice within twice full scale, so all of them together too. With both
    /// in FM, each reads the other's plain wave, never its warped one, so the
    /// two cannot feed back.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn warp_corners_stay_finite_and_bounded() {
        let notes = chord((24..=114).step_by(6));
        for sr in [44_100.0, 192_000.0] {
            let frames = (0.05 * sr) as usize;
            for (table, position) in [(TableChoice::NarrowingPulse, 1.0), (TableChoice::SineToSquare, 0.0)] {
                for mode in (0..WarpMode::variant_count()).map(WarpMode::from_index) {
                    for amount in [0.0, 1.0] {
                        let params = every_source(table, position);
                        params.osc_a_warp_mode.set_value(mode);
                        params.osc_b_warp_mode.set_value(mode);
                        params.osc_a_warp_amount.set_value(amount);
                        params.osc_b_warp_amount.set_value(amount);
                        let played = render(&params, sr, 512, &notes, &[], frames);
                        let what = format!("sr={sr}, {} at {position}, {} at {amount}", table.name(), mode.name());
                        assert_finite(&played.out, &what);
                        assert!(peak(&played.out) <= 2.0 * FULL_MIX, "{what}: peak {}", peak(&played.out));
                    }
                }
            }
        }
    }

    /// Osc A's warp mode from one to the next under a held A4, at half its
    /// amount, first with time for each crossfade to finish, then without:
    /// never steeper than half as much again as the steepest of the modes
    /// held still. FM reads Osc B's sine.
    #[test]
    fn changing_the_warp_mode_does_not_click() {
        let modes: Vec<WarpMode> = (0..WarpMode::variant_count()).map(WarpMode::from_index).collect();
        let still = modes.iter().fold(0.0f32, |still, &mode| {
            let played = render(&warped(WARPS[0], mode, 0.5), SR, 512, &chord([69]), &[], 9_600);
            still.max(max_step(&played.out[0]))
        });
        let limit = 1.5 * still;
        for block in [1_009, 50] {
            let params = warped(WARPS[0], modes[0], 0.5);
            let mut turn = 0;
            let played = render_changing(&params, SR, block, &chord([69]), &[], 16 * 1_009, |_| {
                turn += 1;
                params.osc_a_warp_mode.set_value(modes[turn % modes.len()]);
            });
            assert!(peak(&played.out) > 0.5 * FULL_SOURCE, "every {block} samples: peak {}", peak(&played.out));
            let step = max_step(&played.out[0]);
            assert!(step < limit, "every {block} samples: stepped by {step}, limit {limit}");
        }
    }

    /// Each warp's amount from a quarter to three quarters and back, over
    /// and over, under a held A4: never steeper than half as much again as
    /// the steepest it is held still anywhere in between.
    #[test]
    fn moving_the_warp_amount_does_not_click() {
        for mode in WARPING {
            let still = (5..=15).map(|twentieths| f64::from(twentieths) / 20.0).fold(0.0f32, |still, amount| {
                let played = render(&warped(WARPS[0], mode, amount), SR, 512, &chord([69]), &[], 9_600);
                still.max(max_step(&played.out[0]))
            });
            let limit = 1.5 * still;
            let params = warped(WARPS[0], mode, 0.25);
            let mut amount = 0.25;
            let played = render_changing(&params, SR, 1_009, &chord([69]), &[], 16 * 1_009, |_| {
                amount = 1.0 - amount;
                params.osc_a_warp_amount.set_value(amount);
            });
            let step = max_step(&played.out[0]);
            assert!(step < limit, "{}: stepped by {step}, limit {limit}", mode.name());
        }
    }

    // ── Spectral ───────────────────────────────────────────────────

    /// Osc A alone at full level, at `position` in `table`, warped by `mode`
    /// at `amount`.
    fn warped_on(table: TableChoice, position: f64, mode: WarpMode, amount: f64) -> StratumParams {
        let params = playing(table, position);
        params.set_plain(112, warp_value(mode));
        params.set_plain(113, amount);
        params
    }

    /// A saw: the last frame of Rising Harmonics, every harmonic there.
    const SAW: (TableChoice, f64) = (TableChoice::RisingHarmonics, 1.0);

    /// A project saved before Spectral holds warp modes from 0 to 5. Each
    /// loads as the mode it was saved as, in both slots: Spectral, added
    /// after Quantize, moved none of them. Spectral itself saves and loads.
    #[test]
    fn warp_modes_saved_before_spectral_load_as_they_were() {
        for saved in 0..6u8 {
            let (a, b) = (saved, 5 - saved);
            // AURA's oldest state format: how many, then each ID and value.
            let mut state = 2u32.to_le_bytes().to_vec();
            for (id, value) in [(112u32, a), (162, b)] {
                state.extend(id.to_le_bytes());
                state.extend(f64::from(value).to_le_bytes());
            }
            let loaded = StratumParams::default();
            assert!(decode_state(&loaded, &state));
            assert_eq!(loaded.osc_a_warp_mode.value().to_index(), usize::from(a), "Osc A saved as {a}");
            assert_eq!(loaded.osc_b_warp_mode.value().to_index(), usize::from(b), "Osc B saved as {b}");
        }
        let saved = StratumParams::default();
        saved.osc_a_warp_mode.set_value(WarpMode::Spectral);
        saved.osc_b_warp_mode.set_value(WarpMode::Quantize);
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &encode_state(&saved)));
        assert_eq!(loaded.osc_a_warp_mode.value(), WarpMode::Spectral);
        assert_eq!(loaded.osc_b_warp_mode.value(), WarpMode::Quantize);
    }

    /// Spectral at an amount of 0 is Off: every sample is the same as with
    /// both warps off, to the bit, with every source playing.
    #[test]
    fn spectral_at_an_amount_of_0_plays_as_off_does() {
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        let plain = every_source(TableChoice::VowelWalk, 0.3);
        let spectral = every_source(TableChoice::VowelWalk, 0.3);
        for (_, _, mode_id) in WARPS {
            spectral.set_plain(mode_id, warp_value(WarpMode::Spectral));
            spectral.set_plain(mode_id + 1, 0.0);
        }
        let played = render(&plain, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&spectral, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// Spectral at the least amount above 0 sounds as Off does, to within a
    /// thousandth: its cycle is the table's own, all but unstretched.
    #[test]
    fn a_touch_of_spectral_sounds_as_off_does() {
        let (table, position) = SAW;
        let notes = chord([45, 57]);
        let plain = render(&warped_on(table, position, WarpMode::Off, 0.0), SR, 512, &notes, &[], 9_600);
        let touched = render(&warped_on(table, position, WarpMode::Spectral, 1e-6), SR, 512, &notes, &[], 9_600);
        assert_finite(&touched.out, "Spectral at 1e-6");
        let difference: Vec<f32> = touched.out[0].iter().zip(&plain.out[0]).map(|(a, b)| a - b).collect();
        let (off, by) = (rms(&plain.out[0]), rms(&difference));
        assert!(off > 0.1 * FULL_SOURCE, "Off is too quiet to compare: {off}");
        assert!(by < 1e-3 * off, "changed by {by}, against {off}");
    }

    /// Spectral changes the sound of a saw, and plays at the note's pitch:
    /// the stretched wave repeats with the note.
    #[test]
    fn spectral_changes_the_wave_and_keeps_the_pitch() {
        let (table, position) = SAW;
        let plain = render(&warped_on(table, position, WarpMode::Off, 0.0), SR, 512, &chord([57]), &[], 9_600);
        for amount in [0.3, 0.8, 1.0] {
            let what = format!("Spectral at {amount}");
            let played = render(&warped_on(table, position, WarpMode::Spectral, amount), SR, 512, &chord([57]), &[], 9_600);
            assert_finite(&played.out, &what);
            let steady = &played.out[0][4_800..];
            let difference: Vec<f32> = steady.iter().zip(&plain.out[0][4_800..]).map(|(a, b)| a - b).collect();
            assert!(rms(&difference) > 0.1 * FULL_SOURCE, "{what}: changed by {}", rms(&difference));
            // A note's cycle at 220 Hz is 218.18 samples, so eleven cycles
            // are 2,400 samples, near enough.
            let (first, later) = (&steady[..2_400], &steady[2_400..4_800]);
            let drift: Vec<f32> = first.iter().zip(later).map(|(a, b)| a - b).collect();
            assert!(rms(&drift) < 0.1 * rms(first), "{what}: not at the note's pitch");
        }
    }

    /// Spectral's amount, and the position, each from a quarter to three
    /// quarters and back, over and over, under a held A4: never steeper than
    /// half as much again as the steepest it is held still anywhere in
    /// between. Each change is remade every 10 ms and crossfaded to.
    #[test]
    fn moving_spectrals_amount_or_position_does_not_click() {
        let between = || (5..=15).map(|twentieths| f64::from(twentieths) / 20.0);
        // The amount on a saw, then the position in Vowel Walk at half the
        // amount; the parameter moved, by its ID.
        let cases = [("amount", SAW.0, None, 113), ("position", TableChoice::VowelWalk, Some(0.5), 110)];
        for (what, table, amount, id) in cases {
            let patch = |value: f64| match amount {
                None => warped_on(table, SAW.1, WarpMode::Spectral, value),
                Some(amount) => warped_on(table, value, WarpMode::Spectral, amount),
            };
            let still = between().fold(0.0f32, |still, value| {
                let played = render(&patch(value), SR, 512, &chord([69]), &[], 9_600);
                still.max(max_step(&played.out[0]))
            });
            let limit = 1.5 * still;
            let params = patch(0.25);
            let mut value = 0.25;
            let played = render_changing(&params, SR, 1_009, &chord([69]), &[], 16 * 1_009, |_| {
                value = 1.0 - value;
                params.set_plain(id, value);
            });
            assert_finite(&played.out, what);
            assert!(peak(&played.out) > 0.1 * FULL_SOURCE, "moving the {what}: peak {}", peak(&played.out));
            let step = max_step(&played.out[0]);
            assert!(step < limit, "moving the {what}: stepped by {step}, limit {limit}");
        }
    }

    /// Osc A's warp mode from Off to Spectral and back, and from Spectral to
    /// Bend and back, under a held A4 on a saw at half the amount, first
    /// with time for each crossfade to finish, then without: never steeper
    /// than half as much again as the steepest of the modes held still.
    #[test]
    fn changing_to_and_from_spectral_does_not_click() {
        let (table, position) = SAW;
        for other in [WarpMode::Off, WarpMode::Bend] {
            let modes = [other, WarpMode::Spectral];
            let still = modes.iter().fold(0.0f32, |still, &mode| {
                let played = render(&warped_on(table, position, mode, 0.5), SR, 512, &chord([69]), &[], 9_600);
                still.max(max_step(&played.out[0]))
            });
            let limit = 1.5 * still;
            for block in [1_009, 50] {
                let params = warped_on(table, position, modes[0], 0.5);
                let mut turn = 0;
                let played = render_changing(&params, SR, block, &chord([69]), &[], 16 * 1_009, |_| {
                    turn += 1;
                    params.set_plain(112, warp_value(modes[turn % 2]));
                });
                let what = format!("{} and Spectral, every {block} samples", other.name());
                assert!(peak(&played.out) > 0.1 * FULL_SOURCE, "{what}: peak {}", peak(&played.out));
                let step = max_step(&played.out[0]);
                assert!(step < limit, "{what}: stepped by {step}, limit {limit}");
            }
        }
    }

    /// Spectral in unison: each copy reads the voice's stretched cycle at
    /// its own pitch and place in the stereo field, so the two sides differ,
    /// and every sample is finite. In Mono and Legato, where the note moves
    /// from voice to voice, it plays on, finite, too.
    #[test]
    fn spectral_plays_in_unison_and_in_every_voice_mode() {
        let (table, position) = SAW;
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(2_000, 2, 52, 1.0), NoteEvent::off(5_000, 2, 52, 0.0)];
        for voice_mode in [VoiceMode::Poly, VoiceMode::Mono, VoiceMode::Legato] {
            let params = warped_on(table, position, WarpMode::Spectral, 0.7);
            params.osc_a_unison.set_value(4);
            params.voice_mode.set_value(voice_mode);
            let played = render(&params, SR, 512, &notes, &[], 9_600);
            let what = format!("{voice_mode:?}");
            assert_finite(&played.out, &what);
            assert!(!sides_match(&played), "{what}: the left and the right are the same");
            assert!(peak(&played.out) > 0.1 * FULL_SOURCE, "{what}: peak {}", peak(&played.out));
        }
    }

    // ── Unison ─────────────────────────────────────────────────────

    /// Whether the left and the right are the same, to the bit.
    fn sides_match(played: &Rendered) -> bool {
        played.out[0].iter().zip(&played.out[1]).all(|(left, right)| left.to_bits() == right.to_bits())
    }

    /// Both slots start at one unison copy, which plays the same on both
    /// sides, to the bit: every factory preset at one copy in each slot, and
    /// every source playing with both oscillators warped (Osc A by FM from
    /// Osc B) or both slots granular. With the tests above, which pin the
    /// sound, this keeps every sound from before the unison as it was, now
    /// on both sides.
    #[test]
    fn one_unison_copy_plays_the_same_on_both_sides() {
        let fresh = StratumParams::default();
        assert_eq!((fresh.osc_a_unison.value(), fresh.osc_b_unison.value()), (1, 1));
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        let warping = every_source(TableChoice::VowelWalk, 0.3);
        warping.osc_a_warp_mode.set_value(WarpMode::Fm);
        warping.osc_a_warp_amount.set_value(0.6);
        warping.osc_b_warp_mode.set_value(WarpMode::Sync);
        warping.osc_b_warp_amount.set_value(0.45);
        let granular = every_source(TableChoice::VowelWalk, 0.3);
        for (id, value) in [(200, 1.0), (210, 50.0), (220, 80.0), (250, 0.4)] {
            for (_, _, offset) in SLOTS {
                granular.set_plain(id + offset, value);
            }
        }
        let mut patches = vec![("every source, both warped", warping), ("every source, both granular", granular)];
        for preset in crate::presets::factory_presets() {
            let params = StratumParams::default();
            assert!(aura::apply_factory_preset(&params, preset), "{}", preset.key);
            if params.osc_a_unison.value() == 1 && params.osc_b_unison.value() == 1 {
                patches.push((preset.key, params));
            }
        }
        for (what, params) in patches {
            let played = render(&params, SR, 512, &notes, &[], 16_000);
            assert!(peak(&played.out) > 0.0, "{what} is silent");
            assert!(sides_match(&played), "{what}: the left and the right differ");
        }
    }

    /// A project saved before the unison holds neither slot's Unison. It
    /// loads with one copy in each, and plays as its own settings do, the
    /// same on both sides.
    #[test]
    fn a_project_saved_before_the_unison_loads_with_one_copy() {
        let saved: [(u32, f64); 7] = [(100, 9.0), (110, 0.4), (112, 4.0), (113, 0.5), (160, 0.7), (170, 0.5), (1000, 0.3)];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 7u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        for id in [130, 180] {
            assert_eq!(loaded.get_plain(id), Some(1.0), "param {id}");
        }

        let by_hand = StratumParams::default();
        for (id, value) in saved {
            by_hand.set_plain(id, value);
        }
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(9_000, 1, 57, 0.0)];
        let played = render(&loaded, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(sides_match(&played));
        assert!(render(&by_hand, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// Two to eight unison copies of Osc A's sine on a held A5, over two
    /// seconds: each side as loud as one copy, within 15 %, as the gains keep
    /// the power; the two sides further apart the more copies there are; and
    /// within full scale.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn unison_keeps_the_loudness_and_spreads_the_copies() {
        let notes = chord([81]);
        let power = |x: &[f32]| x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32;
        let one = render(&full_level(), SR, 512, &notes, &[], 120_000);
        assert!(sides_match(&one));
        let alone = power(&one.out[0][24_000..]);
        let mut width = 0.0;
        for copies in 2..=8 {
            let params = full_level();
            params.osc_a_unison.set_value(copies);
            let played = render(&params, SR, 512, &notes, &[], 120_000);
            assert_finite(&played.out, &format!("{copies} copies"));
            for (side, out) in ["left", "right"].into_iter().zip(&played.out) {
                let share = power(&out[24_000..]) / alone;
                assert!((0.85..1.18).contains(&share), "{copies} copies: the {side} at {share} of one copy's power");
            }
            let (left, right) = (&played.out[0][24_000..], &played.out[1][24_000..]);
            let apart: Vec<f32> = left.iter().zip(right).map(|(l, r)| l - r).collect();
            let apart = rms(&apart) / rms(left);
            assert!(apart > width, "{copies} copies: the sides {apart} apart, no further than with one fewer");
            width = apart;
            assert!(peak(&played.out) <= FULL_MIX, "{copies} copies: peak {}", peak(&played.out));
        }
    }

    /// In granular mode the unison does nothing: every sample is the same as
    /// with one copy in each slot, the same on both sides, with both slots
    /// granular and every source on.
    #[test]
    fn in_granular_mode_the_unison_changes_nothing() {
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(300, 2, 64, 0.7), NoteEvent::off(9_000, 1, 45, 0.0)];
        let granular = || {
            let params = every_source(TableChoice::VowelWalk, 0.3);
            for (id, value) in [(200, 1.0), (210, 50.0), (220, 80.0), (250, 0.4)] {
                for (_, _, offset) in SLOTS {
                    params.set_plain(id + offset, value);
                }
            }
            params
        };
        let plain = render(&granular(), SR, 512, &notes, &[], 16_000);
        assert!(peak(&plain.out) > 0.0);
        let params = granular();
        params.osc_a_unison.set_value(8);
        params.osc_b_unison.set_value(5);
        let played = render(&params, SR, 512, &notes, &[], 16_000);
        assert!(played.out == plain.out, "the unison changed the grains");
        assert!(sides_match(&played));
    }

    /// Osc A's unison from one count to the next and round again under a held
    /// A4, a sine, first with time for each fade to finish, then without:
    /// never steeper, on either side, than half as much again as the steepest
    /// of the counts held still.
    #[test]
    fn changing_the_unison_does_not_click() {
        let at = |copies: i64| {
            let params = full_level();
            params.osc_a_unison.set_value(copies);
            params
        };
        let still = (1..=8).fold(0.0f32, |still, copies| {
            let played = render(&at(copies), SR, 512, &chord([69]), &[], 9_600);
            still.max(max_step(&played.out[0])).max(max_step(&played.out[1]))
        });
        let limit = 1.5 * still;
        for block in [1_009, 50] {
            let params = at(1);
            let mut turn = 0;
            let played = render_changing(&params, SR, block, &chord([69]), &[], 16 * 1_009, |_| {
                turn += 1;
                params.osc_a_unison.set_value(turn % 8 + 1);
            });
            assert!(peak(&played.out) > 0.5 * FULL_SOURCE, "every {block} samples: peak {}", peak(&played.out));
            for (side, out) in ["left", "right"].into_iter().zip(&played.out) {
                let step = max_step(out);
                assert!(step < limit, "every {block} samples, the {side}: stepped by {step}, limit {limit}");
            }
        }
    }

    /// Sixteen loud notes with every source on and both slots at eight
    /// unison copies, plain and warped (Osc A by FM from Osc B, Osc
    /// B by Sync), at the lowest and highest sample rates: finite, and each
    /// voice within twice full scale, so all of them together too. And with
    /// the unison changing as it plays, the same at every block size.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn unison_stays_finite_bounded_and_independent_of_block_size() {
        let wide = |warped: bool| {
            let params = every_source(TableChoice::HardReset, 0.37);
            params.osc_a_unison.set_value(8);
            params.osc_b_unison.set_value(8);
            if warped {
                params.osc_a_warp_mode.set_value(WarpMode::Fm);
                params.osc_a_warp_amount.set_value(0.6);
                params.osc_b_warp_mode.set_value(WarpMode::Sync);
                params.osc_b_warp_amount.set_value(0.45);
            }
            params
        };
        let notes = chord((24..=114).step_by(6));
        for sr in [44_100.0, 192_000.0] {
            let frames = (0.05 * sr) as usize;
            for warped in [false, true] {
                let played = render(&wide(warped), sr, 512, &notes, &[], frames);
                let what = format!("sr={sr}, warped {warped}");
                assert_finite(&played.out, &what);
                assert!(peak(&played.out) <= 2.0 * FULL_MIX, "{what}: peak {}", peak(&played.out));
                assert!(!sides_match(&played), "{what}: the left and the right are the same");
            }
        }

        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(700, 2, 76, 0.8), NoteEvent::off(3_000, 1, 45, 0.0)];
        let render_at = |block: usize| {
            let params = wide(true);
            // Changed at the same sample whatever the block size.
            render_changing(&params, SR, block, &notes, &[], 8_192, |at| {
                if at == 4_096 {
                    params.osc_a_unison.set_value(3);
                    params.osc_b_unison.set_value(1);
                }
            })
        };
        let first = render_at(1);
        assert_finite(&first.out, "unison changing");
        for block in [64, 512, 4_096] {
            let other = render_at(block);
            assert!(first.out == other.out, "block {block} sounds different from block 1");
            assert!(first.ends == other.ends, "block {block} ends notes differently");
        }
    }

    /// Osc A alone, FM-warped by Osc B's sine turned down, at `copies_a`
    /// unison copies, with Osc B at `copies_b`: what a held chord plays.
    fn fm_from_unison(copies_a: i64, copies_b: i64) -> Rendered {
        let params = warped(WARPS[0], WarpMode::Fm, 0.7);
        params.osc_a_unison.set_value(copies_a);
        params.osc_b_unison.set_value(copies_b);
        render(&params, SR, 512, &chord([45, 69]), &[], 9_600)
    }

    /// Osc A at one copy, FM-warped by Osc B turned down: Osc B's unison,
    /// which is not heard, never detunes the modulator. Every count plays
    /// what Osc B at one copy plays, to the bit, the same on both sides, as
    /// FM from a wave at the note's pitch did before there was unison.
    #[test]
    fn one_fm_copy_reads_the_other_slot_at_the_notes_pitch() {
        let one = fm_from_unison(1, 1);
        assert!(peak(&one.out) > 0.0);
        assert!(sides_match(&one));
        for copies_b in [2, 5, 8] {
            let played = fm_from_unison(1, copies_b);
            assert!(sides_match(&played), "Osc B at {copies_b} copies: the left and the right differ");
            assert!(played.out == one.out, "Osc B at {copies_b} copies changed Osc A's FM");
        }
    }

    /// Osc A at three copies, FM-warped by Osc B turned down: each copy is
    /// modulated at its own pitch, so Osc B's unison changes nothing.
    #[test]
    fn fm_copies_read_the_other_slot_at_their_own_pitch() {
        let three = fm_from_unison(3, 3);
        assert!(peak(&three.out) > 0.0);
        assert!(!sides_match(&three));
        for copies_b in [1, 8] {
            assert!(fm_from_unison(3, copies_b).out == three.out, "Osc B at {copies_b} copies changed Osc A's FM");
        }
    }

    // ── Voice modes ────────────────────────────────────────────────

    /// [`full_level`] in voice mode `mode`.
    fn in_mode(mode: VoiceMode) -> StratumParams {
        let params = full_level();
        params.voice_mode.set_value(mode);
        params
    }

    /// C4 (id 1) from 0, E4 (id 2) from 4,800 and G4 (id 3) from 9,600, all
    /// held; then G4 let go at 14,400, C4 at 19,200 and E4 at 24,000.
    fn stacked_notes() -> [NoteEvent; 6] {
        [
            NoteEvent::on(0, 1, 60, 1.0),
            NoteEvent::on(4_800, 2, 64, 1.0),
            NoteEvent::on(9_600, 3, 67, 1.0),
            NoteEvent::off(14_400, 3, 67, 0.0),
            NoteEvent::off(19_200, 1, 60, 0.0),
            NoteEvent::off(24_000, 2, 64, 0.0),
        ]
    }

    /// The RMS of `x` as a share of a full-level sine's.
    fn sine_share(x: &[f32]) -> f32 {
        rms(x) / (FULL_SOURCE / 2f32.sqrt())
    }

    /// Poly is the default. Changed to Mono and back while nothing sounds,
    /// it plays every sample and ends every note as before, all three held
    /// notes at once. With the tests above, which pin the poly sound, every
    /// earlier sound stays as it was.
    #[test]
    fn poly_is_the_default_and_plays_as_before() {
        assert_eq!(StratumParams::default().voice_mode.value(), VoiceMode::Poly);
        let notes = stacked_notes().map(|mut event| {
            event.sample_offset += 1_024;
            event
        });
        let poly = render(&full_level(), SR, 512, &notes, &[], 32_000);
        for key in [60, 64, 67] {
            let level = tone_level(&poly.out[0][12_000..14_400], hz(key), SR);
            assert!(is_full_source(level), "key {key}: level {level}");
        }
        let params = in_mode(VoiceMode::Mono);
        let switched = render_changing(&params, SR, 512, &notes, &[], 32_000, |at| {
            if at == 512 {
                params.voice_mode.set_value(VoiceMode::Poly);
            }
        });
        assert!(switched.out == poly.out, "a voice mode left behind changed Poly");
        assert!(switched.ends == poly.ends, "a voice mode left behind changed the ends");
    }

    /// A project saved before the voice mode holds none. It loads in Poly,
    /// and plays as its own settings do.
    #[test]
    fn a_project_saved_before_the_voice_mode_loads_as_poly() {
        let saved: [(u32, f64); 5] = [(100, 9.0), (110, 0.4), (130, 3.0), (170, 0.5), (1000, 0.3)];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 5u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        assert_eq!(loaded.get_plain(1010), Some(0.0));
        assert_eq!(loaded.voice_mode.value(), VoiceMode::Poly);

        let by_hand = StratumParams::default();
        for (id, value) in saved {
            by_hand.set_plain(id, value);
        }
        let played = render(&loaded, SR, 512, &stacked_notes(), &[], 30_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&by_hand, SR, 512, &stacked_notes(), &[], 30_000).out == played.out);
    }

    /// Mono and Legato play one note at a time, the newest held: E4 takes
    /// over from C4, and G4 from E4. Letting G4 go goes back to E4, the
    /// newest still held, and letting C4 go, which is not sounding, changes
    /// nothing. The host is told each note ended once it stops sounding: G4
    /// and C4 as they are let go, and E4 after its release.
    #[test]
    fn mono_and_legato_play_the_newest_held_note() {
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            let played = render(&in_mode(mode), SR, 512, &stacked_notes(), &[], 30_000);
            assert!(sides_match(&played), "{mode:?}: one unison copy plays the same on both sides");
            let x = &played.out[0];
            for (from, key) in [(2_400, 60), (7_200, 64), (12_000, 67), (16_800, 64), (21_600, 64)] {
                let window = &x[from..from + 2_400];
                for other in [60, 64, 67] {
                    let level = tone_level(window, hz(other), SR);
                    assert_eq!(is_full_source(level), other == key, "{mode:?} from {from}: key {other} at {level}");
                }
            }
            assert!(x[24_000 + RELEASE..].iter().all(|&s| s == 0.0), "{mode:?}: sound after the release");
            assert_eq!(ended_ids(&played), [3, 1, 2], "{mode:?}");
            let at: Vec<u32> = played.ends.iter().map(|end| end.sample_offset).collect();
            assert_eq!(at[..2], [14_400u32, 19_200], "{mode:?}");
            #[allow(clippy::cast_possible_truncation)]
            let released = 24_000..24_000 + RELEASE as u32;
            assert!(released.contains(&at[2]), "{mode:?}: E4 ended at {}", at[2]);
        }
    }

    /// A4, then C5 played over it at 4,800 and let go at 5,809, back to the
    /// A4 still held. Both changes come where the wave sounding crosses
    /// zero, so what a restart leaves of it is next to nothing. Legato only
    /// changes the pitch: the level runs on at full through each change.
    /// Mono starts the envelope again at each, from silence. Neither clicks:
    /// with Osc A alone, and with every source that has a pitch.
    #[test]
    fn legato_changes_the_pitch_without_starting_the_envelope_again() {
        let notes = [
            NoteEvent::on(0, 1, 69, 1.0),
            NoteEvent::on(4_800, 2, 72, 1.0),
            NoteEvent::off(5_809, 2, 72, 0.0),
            NoteEvent::off(9_600, 1, 69, 0.0),
        ];
        for mode in [VoiceMode::Legato, VoiceMode::Mono] {
            let played = render(&in_mode(mode), SR, 512, &notes, &[], 12_000);
            let x = &played.out[0];
            for at in [4_800, 5_809] {
                let share = sine_share(&x[at..at + 240]);
                if mode == VoiceMode::Legato {
                    assert!(share > 0.9, "{mode:?}: at {share} of full level after {at}");
                } else {
                    assert!(share < 0.75, "{mode:?}: at {share} of full level after {at}, so not started again");
                }
            }
            let step = max_step(x);
            assert!(step < click_limit(72), "{mode:?}: stepped by {step}, limit {}", click_limit(72));

            let pitched = pitched_sources();
            pitched.voice_mode.set_value(mode);
            let played = render(&pitched, SR, 512, &notes, &[], 12_000);
            let (step, limit) = (max_step(&played.out[0]), 3.0 * click_limit(72));
            assert!(step < limit, "{mode:?}, every pitched source: stepped by {step}, limit {limit}");
        }
    }

    /// A note played in Legato once the one before has been let go starts the
    /// envelope again, though the one before is still fading: nothing is
    /// held for it to carry on from. It comes in at a zero crossing of the
    /// fading A4, so what is left of that is next to nothing.
    #[test]
    fn legato_starts_again_after_every_note_is_let_go() {
        let notes =
            [NoteEvent::on(0, 1, 69, 1.0), NoteEvent::off(9_600, 1, 69, 0.0), NoteEvent::on(10_200, 2, 69, 1.0)];
        let played = render(&in_mode(VoiceMode::Legato), SR, 512, &notes, &[], 12_000);
        let x = &played.out[0];
        let rising = sine_share(&x[10_200..10_440]);
        assert!(rising < 0.75, "at {rising} of full level, so not started again");
        let held = sine_share(&x[10_680..11_880]);
        assert!(held > 0.9, "at {held} of full level once the attack is over");
        assert_eq!(ended_ids(&played), [1]);
        assert!(max_step(x) < click_limit(69), "stepped by {}", max_step(x));
    }

    /// In Mono and Legato, Osc A's five unison copies follow the one note:
    /// once E4, played over a held C4, has taken over, both sides play E4
    /// and not C4, and the two sides differ, as unison spreads the copies.
    /// The middle copy is tuned to the note itself, and nine tenths of a
    /// second tell it apart from the copies either side of it.
    #[test]
    fn unison_follows_the_one_note() {
        let notes = [NoteEvent::on(0, 1, 60, 1.0), NoteEvent::on(4_800, 2, 64, 1.0)];
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            let params = in_mode(mode);
            params.osc_a_unison.set_value(5);
            let played = render(&params, SR, 512, &notes, &[], 52_800);
            assert_finite(&played.out, &format!("{mode:?}"));
            assert!(!sides_match(&played), "{mode:?}: the left and the right are the same");
            for (side, out) in ["left", "right"].into_iter().zip(&played.out) {
                let window = &out[9_600..];
                let (e4, c4) = (tone_level(window, hz(64), SR), tone_level(window, hz(60), SR));
                assert!(e4 > 0.1 * FULL_SOURCE, "{mode:?}, the {side}: E4 at {e4}");
                assert!(c4 < 0.1 * e4, "{mode:?}, the {side}: E4 at {e4}, C4 at {c4}");
            }
        }
    }

    /// From Poly into Mono under a held chord, at 4,608: the newest note
    /// plays on alone and the others let go, without a click. They stay
    /// held, and the host is told they ended only when they are let go.
    /// Back into Poly at 14,848, the note sounding plays on, alone.
    #[test]
    fn changing_the_voice_mode_under_held_notes() {
        let held = [(1, 60), (2, 64), (3, 67)];
        let mut notes: Vec<NoteEvent> =
            (0..).step_by(100).zip(held).map(|(at, (id, key))| NoteEvent::on(at, id, key, 1.0)).collect();
        notes.extend(held.map(|(id, key)| NoteEvent::off(24_000, id, key, 0.0)));
        let params = full_level();
        let played = render_changing(&params, SR, 512, &notes, &[], 30_000, |at| match at {
            4_608 => params.voice_mode.set_value(VoiceMode::Mono),
            14_848 => params.voice_mode.set_value(VoiceMode::Poly),
            _ => {}
        });
        let x = &played.out[0];
        for (from, sounding) in [(2_400, &[60, 64, 67][..]), (7_200, &[67][..]), (17_200, &[67][..])] {
            for key in [60, 64, 67] {
                let level = tone_level(&x[from..from + 2_400], hz(key), SR);
                assert_eq!(is_full_source(level), sounding.contains(&key), "from {from}: key {key} at {level}");
            }
        }
        assert_eq!(ended_ids(&played), [1, 2, 3]);
        assert!(played.ends.iter().all(|end| end.sample_offset >= 24_000), "a held note ended early");
        let (step, limit) = (max_step(x), 3.0 * click_limit(67));
        assert!(step < limit, "stepped by {step}, limit {limit}");
    }

    /// Mono and Legato with every source on, Osc A at eight unison copies
    /// and Osc B's grains, under a run of overlapping notes, some let go and
    /// some stolen: finite, within twice full scale, and the same, with the
    /// same notes ended, at every block size.
    #[test]
    fn mono_and_legato_stay_finite_bounded_and_independent_of_block_size() {
        // Note `i` starts at 150 i and, unless `i` is a multiple of 3, lets
        // go 400 samples later.
        let key = |i: u16| 36 + i16::try_from(i * 7 % 48).expect("a key");
        let mut notes: Vec<NoteEvent> =
            (0..40u16).map(|i| NoteEvent::on(u32::from(i) * 150, i.into(), key(i), 1.0)).collect();
        let offs = (0..40u16).filter(|i| i % 3 != 0);
        notes.extend(offs.map(|i| NoteEvent::off(u32::from(i) * 150 + 400, i.into(), key(i), 0.0)));
        notes.sort_by_key(|event| event.sample_offset);
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            let render_at = |block: usize| {
                let params = every_source(TableChoice::HardReset, 0.37);
                params.voice_mode.set_value(mode);
                params.osc_a_unison.set_value(8);
                for (id, value) in [(205, 1.0), (215, 40.0), (225, 100.0)] {
                    params.set_plain(id, value);
                }
                render(&params, SR, block, &notes, &[], 12_000)
            };
            let first = render_at(1);
            assert_finite(&first.out, &format!("{mode:?}"));
            let loudest = peak(&first.out);
            assert!(loudest > 0.0 && loudest <= 2.0 * FULL_MIX, "{mode:?}: peak {loudest}");
            assert!(!first.ends.is_empty(), "{mode:?}: no note ended");
            for block in [64, 512, 4_096] {
                let other = render_at(block);
                assert!(first.out == other.out, "{mode:?}: block {block} sounds different from block 1");
                assert!(first.ends == other.ends, "{mode:?}: block {block} ends notes differently");
            }
        }
    }

    // ── Samples ────────────────────────────────────────────────────

    /// A full-scale sine at `hz`, `len` samples at 48 kHz, as a 32-bit float
    /// WAV file.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn sine_wav(hz: f64, len: usize) -> Vec<u8> {
        use std::f64::consts::TAU;
        let samples: Vec<f32> = (0..len).map(|i| (TAU * hz * i as f64 / 48_000.0).sin() as f32).collect();
        wav(Store::F32, 48_000, &mono(&samples))
    }

    /// Osc A alone at full level in granular mode, its grains reading the
    /// sample in `wav`, loaded into it: grains 50 ms long and 80 a second,
    /// so four overlap. With a sine of a multiple of 80 Hz, the grains start
    /// whole cycles apart and add up rather than cancel, from middle C and
    /// an octave up; with a multiple of 160 Hz, an octave down too.
    fn sample_grains(wav: &[u8]) -> StratumParams {
        let params = grains_on_samples();
        params.samples.load_bytes(0, wav, "test.wav".into()).expect("a sample");
        params
    }

    /// [`sample_grains`] before a sample is loaded: Osc A's grains set to
    /// read one, which they do once one is.
    fn grains_on_samples() -> StratumParams {
        let params = only(|params| {
            params.osc_a_level.set_value(1.0);
        });
        for (id, value) in [(200, 1.0), (201, 1.0), (210, 50.0), (220, 80.0)] {
            params.set_plain(id, value);
        }
        params
    }

    /// Middle C plays a loaded sample at its own speed, here a 480 Hz sine,
    /// and other notes as far above or below: at the source's full level.
    #[test]
    fn a_loaded_sample_plays_at_the_note_pitch() {
        let params = sample_grains(&sine_wav(480.0, 48_000));
        for (key, pitch) in [(48, 240.0), (60, 480.0), (72, 960.0)] {
            let played = render(&params, SR, 512, &chord([key]), &[], 48_000);
            assert_finite(&played.out, &format!("key {key}"));
            let steady = &played.out[0][9_600..];
            let level = tone_level(steady, pitch, SR);
            assert!(is_full_source(level), "key {key}: level {level} at {pitch} Hz");
            let off_pitch = tone_level(steady, pitch * 2f32.powf(1.0 / 12.0), SR);
            assert!(off_pitch < 0.1 * level, "key {key}: level {off_pitch} a semitone up");
        }
    }

    /// While no sample is loaded, grains set to read one read the wavetable,
    /// exactly as they do when set to.
    #[test]
    fn without_a_sample_the_grains_read_the_wavetable() {
        let notes = chord([45, 64]);
        let from_table = grains_alone(SLOTS[0], TableChoice::VowelWalk, 0.4);
        let from_sample = grains_alone(SLOTS[0], TableChoice::VowelWalk, 0.4);
        from_sample.gran_a_source.set_value(GrainSource::Sample);
        let played = render(&from_table, SR, 512, &notes, &[], 9_600);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&from_sample, SR, 512, &notes, &[], 9_600).out == played.out);
    }

    /// Loading a sample while notes play never glitches them: samples
    /// loaded one after another under a held chord, some faster than a
    /// grain plays out, never step further than either sample held still,
    /// give or take half, nor let the level drop below half its own. The
    /// new sample comes in grain by grain as the old one's grains play out.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn loading_a_sample_while_notes_play_does_not_glitch() {
        // Multiples of 160 Hz, so an octave down too the grains add up.
        let sines = [sine_wav(480.0, 48_000), sine_wav(320.0, 48_000)];
        let notes = chord([48, 60, 72]);
        let still = sines.each_ref().map(|wav| {
            let played = render(&sample_grains(wav), SR, 512, &notes, &[], 24_000);
            (max_step(&played.out[0]), rms(&played.out[0][9_600..]))
        });
        let limit = 1.5 * still[0].0.max(still[1].0);
        let quietest = 0.5 * still[0].1.min(still[1].1);
        for (block, every) in [(1_009, 3_000), (64, 3_000), (64, 700)] {
            let params = sample_grains(&sines[0]);
            let (mut loads, mut next) = (0, every);
            let played = render_changing(&params, SR, block, &notes, &[], 48_000, |start| {
                if start >= next {
                    loads += 1;
                    next += every;
                    let wav = &sines[loads % 2];
                    params.samples.load_bytes(0, wav, "test.wav".into()).expect("a sample");
                }
            });
            let what = format!("blocks of {block}, a load every {every} samples");
            assert!(loads > 10, "{what}: only {loads} loads");
            assert_finite(&played.out, &what);
            let step = max_step(&played.out[0]);
            assert!(step < limit, "{what}: stepped by {step}, limit {limit}");
            for (i, window) in played.out[0][9_600..].chunks_exact(1_024).enumerate() {
                let level = rms(window);
                assert!(level > quietest, "{what}: level {level} at {}, below {quietest}", 9_600 + 1_024 * i);
            }
        }
    }

    /// Osc A's grains from its wavetable to its sample and back under a held
    /// middle C, frozen on a sine in each: never steeper than half as much
    /// again as the steeper of the two held still.
    #[test]
    fn changing_the_grain_source_does_not_click() {
        let sources = [GrainSource::Wavetable, GrainSource::Sample];
        let held = |source: GrainSource| {
            let params = sample_grains(&sine_wav(480.0, 48_000));
            params.gran_a_freeze.set_value(true);
            params.gran_a_source.set_value(source);
            params
        };
        let still = sources.map(|source| max_step(&render(&held(source), SR, 512, &chord([60]), &[], 9_600).out[0]));
        let limit = 1.5 * still[0].max(still[1]);
        for block in [1_009, 50] {
            let params = held(sources[0]);
            let mut turn = 0;
            let played = render_changing(&params, SR, block, &chord([60]), &[], 16 * 1_009, |_| {
                turn += 1;
                params.gran_a_source.set_value(sources[turn % 2]);
            });
            assert!(peak(&played.out) > 0.5 * FULL_SOURCE, "every {block} samples: peak {}", peak(&played.out));
            let step = max_step(&played.out[0]);
            assert!(step < limit, "every {block} samples: stepped by {step}, limit {limit}");
        }
    }

    /// The audio thread takes a newly loaded sample at its next block, and
    /// hands the one before back once that one's grains have played out. It
    /// never frees a sample: the one handed back lives on until the next
    /// load frees it, on the loading thread.
    #[test]
    fn a_replaced_sample_is_freed_off_the_audio_thread() {
        let params = sample_grains(&sine_wav(480.0, 4_800));
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let first = Arc::downgrade(&params.samples.current(0).expect("a sample"));
        let mut state = Stratum::init(&params, SR);
        Stratum::reset(&mut state, &params, &AudioConfig::new(SR, 512).with_channels(0, 2));
        let mut on = NoteBuffer::new();
        on.push(NoteEvent::on(0, 1, 60, 1.0));
        let play = |state: &mut Synth, notes: &NoteBuffer, blocks: usize| {
            for _ in 0..blocks {
                let (out, _) = process_block(state, &params, SR, notes, &UmpBuffer::new(), 512);
                assert_finite(&out, "a block");
                assert!(peak(&out) > 0.0, "a silent block");
            }
        };
        play(&mut state, &on, 1);
        params.samples.load_bytes(0, &sine_wav(240.0, 4_800), "second.wav".into()).expect("a sample");
        assert!(first.upgrade().is_some(), "the first sample went while its grains still played");
        // Ten blocks: over twice a grain's length.
        play(&mut state, &NoteBuffer::new(), 10);
        assert!(first.upgrade().is_some(), "the audio thread freed the first sample");
        params.samples.load_bytes(0, &sine_wav(480.0, 4_800), "third.wav".into()).expect("a sample");
        assert!(first.upgrade().is_none(), "the next load did not free the first sample");
        play(&mut state, &NoteBuffer::new(), 2);
    }

    /// A new audio engine, as a host makes when it activates the plugin
    /// again, starts with the sample loaded last.
    #[test]
    fn a_new_engine_plays_the_sample_loaded_last() {
        let params = sample_grains(&sine_wav(480.0, 48_000));
        params.samples.load_bytes(0, &sine_wav(240.0, 48_000), "second.wav".into()).expect("a sample");
        let played = render(&params, SR, 512, &chord([60]), &[], 24_000);
        let steady = &played.out[0][9_600..];
        assert!(is_full_source(tone_level(steady, 240.0, SR)), "not the sample loaded last");
        assert!(tone_level(steady, 480.0, SR) < 0.01 * FULL_SOURCE, "the first sample still plays");
    }

    // ── Samples in the plugin state ────────────────────────────────

    /// A saved project reloads with the samples its slots held, exactly, and
    /// plays them as it did: the state, then activation, as a host loads it.
    #[test]
    fn a_saved_project_reloads_with_its_samples() {
        let saved = grains_on_samples();
        saved.load_sample_bytes(0, &sine_wav(480.0, 48_000), "/sounds/sine 480.wav".into()).expect("a sample");
        let short = wav(Store::I24, 44_100, &mono(&[0.25, -0.5, 0.75, 1.0, -1.0]));
        saved.load_sample_bytes(1, &short, "short.wav".into()).expect("a sample");
        let state = encode_state(&saved);
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        assert_eq!(loaded.gran_a_source.value(), GrainSource::Sample);
        assert!(loaded.samples.current(0).is_none(), "restored before activation");
        let _engine = Stratum::init(&loaded, SR);
        for slot in 0..2 {
            let was = saved.samples.current(slot).expect("a sample");
            let is = loaded.samples.current(slot).unwrap_or_else(|| panic!("slot {slot}: no sample"));
            let bits = |samples: &[f32]| samples.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(is.samples()), bits(was.samples()), "slot {slot}");
            assert_eq!(is.sample_rate(), was.sample_rate(), "slot {slot}");
            assert_eq!(*lock(loaded.saved_sample(slot)), *lock(saved.saved_sample(slot)), "slot {slot}");
        }
        assert_eq!(loaded.samples.current(0).expect("a sample").path(), std::path::Path::new("sine 480.wav"));
        let played = render(&loaded, SR, 512, &chord([60]), &[], 24_000);
        let level = tone_level(&played.out[0][9_600..], 480.0, SR);
        assert!(is_full_source(level), "level {level} at 480 Hz");
    }

    /// Projects saved before the plugin state kept samples still load, in
    /// AURA's oldest format and in its newer one with no extra state: with
    /// no sample, so grains set to read one read the wavetable.
    #[test]
    fn a_project_saved_before_samples_were_kept_loads_without_one() {
        // Osc A's grains set to read a sample, at a level of 0.6.
        let mut oldest = 2u32.to_le_bytes().to_vec();
        for (id, value) in [(201u32, 1.0f64), (120, 0.6)] {
            oldest.extend(id.to_le_bytes());
            oldest.extend(value.to_le_bytes());
        }
        // The newer format: its mark and version, the values as above, and
        // no extra state.
        let mut newer = b"AURA".to_vec();
        newer.extend(2u32.to_le_bytes());
        newer.extend(u32::try_from(oldest.len()).expect("a short state").to_le_bytes());
        newer.extend(&oldest);
        newer.extend(0u32.to_le_bytes());
        for state in [oldest, newer] {
            let loaded = StratumParams::default();
            assert!(decode_state(&loaded, &state));
            assert_eq!((loaded.gran_a_source.value(), loaded.osc_a_level.value()), (GrainSource::Sample, 0.6));
            let _engine = Stratum::init(&loaded, SR);
            assert!(loaded.samples.current(0).is_none() && loaded.samples.current(1).is_none());
            assert!(lock(&loaded.sample_a).is_empty() && lock(&loaded.sample_b).is_empty());
        }
    }

    /// A state whose saved sample is damaged, or longer than the cap, still
    /// loads, and the plugin plays on: the slot is left without the sample,
    /// so its grains read the wavetable.
    #[test]
    fn a_damaged_saved_sample_leaves_the_plugin_playing() {
        let good = grains_on_samples();
        good.load_sample_bytes(0, &sine_wav(480.0, 4_800), "a.wav".into()).expect("a sample");
        let text = lock(&good.sample_a).clone();
        let (header, data) = text.rsplit_once('\n').expect("a header");
        let damaged = [
            text[..text.len() / 2].to_owned(),
            format!("{header}\n{}", data.replacen('A', "B", 1)),
            "nonsense".to_owned(),
            "A".repeat(saved_sample::MAX_TEXT_LEN + 1),
        ];
        for (i, text) in damaged.into_iter().enumerate() {
            let saved = grains_on_samples();
            *lock(&saved.sample_a) = text;
            let loaded = StratumParams::default();
            assert!(decode_state(&loaded, &encode_state(&saved)), "state {i}");
            let played = render(&loaded, SR, 512, &chord([60]), &[], 9_600);
            assert!(loaded.samples.current(0).is_none(), "state {i}: a sample");
            assert_finite(&played.out, &format!("state {i}"));
            assert!(peak(&played.out) > 0.01 * FULL_SOURCE, "state {i}: peak {}", peak(&played.out));
        }
        // Damage to the state around it: cut short, AURA refuses it whole;
        // a saved sample that is not text, AURA leaves unread.
        let state = encode_state(&good);
        let mut not_text = state.clone();
        let at = state.len() - 100;
        not_text[at] = 0xFF;
        for (state, loads) in [(&state[..state.len() - 1], false), (&state[..40], false), (&not_text[..], true)] {
            let loaded = StratumParams::default();
            assert_eq!(decode_state(&loaded, state), loads, "{} bytes", state.len());
            let played = render(&loaded, SR, 512, &chord([60]), &[], 4_800);
            assert!(loaded.samples.current(0).is_none());
            assert_finite(&played.out, &format!("{} bytes", state.len()));
        }
    }

    /// A state with no sample in a slot, loaded while a sample plays there
    /// (as a preset file is), empties the slot: new grains read the
    /// wavetable again, while those reading the sample play out, so the
    /// change never clicks.
    #[test]
    fn a_state_with_no_sample_empties_the_slot() {
        let params = grains_on_samples();
        params.load_sample_bytes(0, &sine_wav(480.0, 48_000), "a.wav".into()).expect("a sample");
        let without = grains_on_samples();
        let steady = |params: &StratumParams| max_step(&render(params, SR, 512, &chord([60]), &[], 9_600).out[0]);
        let limit = 1.5 * steady(&params).max(steady(&without));
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(&params, SR);
        Stratum::reset(&mut state, &params, &AudioConfig::new(SR, 512).with_channels(0, 2));
        let mut on = NoteBuffer::new();
        on.push(NoteEvent::on(0, 1, 60, 1.0));
        let mut out = Vec::new();
        for block in 0..60 {
            if block == 20 {
                assert!(decode_state(&params, &encode_state(&without)));
                params.restore_samples();
                assert!(params.samples.current(0).is_none());
            }
            let notes = if block == 0 { on.clone() } else { NoteBuffer::new() };
            let (played, _) = process_block(&mut state, &params, SR, &notes, &UmpBuffer::new(), 512);
            out.extend_from_slice(&played[0]);
        }
        assert_finite(&[out.clone()], "emptied");
        let before = tone_level(&out[4_800..10_240], 480.0, SR);
        let after = tone_level(&out[20_480..], 480.0, SR);
        assert!(before > 0.5 * FULL_SOURCE, "level {before} at 480 Hz before");
        assert!(after < 0.1 * FULL_SOURCE, "level {after} at 480 Hz after");
        assert!(peak(&[out[20_480..].to_vec()]) > 0.01 * FULL_SOURCE, "silent after");
        let step = max_step(&out);
        assert!(step < limit, "stepped by {step}, limit {limit}");
    }

    /// Osc A's grains under a held middle C, reading the sample in `first`,
    /// loaded as the faceplate's LOAD key does. At block 20 the state
    /// saved in `next` loads, as a host loads one while the plugin is active,
    /// and the open faceplate's next frame brings its sample in on a thread
    /// of its own. Gives the 60 blocks played.
    fn load_state_while_active(first: &[u8], next: &StratumParams) -> Vec<f32> {
        let shared = Arc::new(grains_on_samples());
        let params: &StratumParams = &shared;
        params.load_sample_bytes(0, first, "first.wav".into()).expect("a sample");
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(params, SR);
        Stratum::reset(&mut state, params, &AudioConfig::new(SR, 512).with_channels(0, 2));
        assert!(!params.samples_changed(), "a change before any state loaded");
        assert!(StratumParams::restore_samples_in_background(&shared).is_none());
        let mut on = NoteBuffer::new();
        on.push(NoteEvent::on(0, 1, 60, 1.0));
        let mut out = Vec::new();
        for block in 0..60 {
            if block == 20 {
                assert!(decode_state(params, &encode_state(next)));
                assert!(params.samples_changed(), "the loaded state's sample went unseen");
                StratumParams::restore_samples_in_background(&shared)
                    .expect("a restore thread")
                    .join()
                    .expect("the restore finished");
                assert!(!params.samples_changed(), "still a change after the restore");
                assert!(StratumParams::restore_samples_in_background(&shared).is_none(), "restored twice");
            }
            let notes = if block == 0 { on.clone() } else { NoteBuffer::new() };
            let (played, _) = process_block(&mut state, params, SR, &notes, &UmpBuffer::new(), 512);
            out.extend_from_slice(&played[0]);
        }
        assert_finite(&[out.clone()], "the state loaded while active");
        out
    }

    /// A state saved with another sample, loaded while the plugin is active
    /// and a note plays, swaps that sample in while the faceplate is open:
    /// the 480 Hz sample gives way to the saved 240 Hz one, grain by grain,
    /// never steeper than half as much again as either held still.
    #[test]
    fn a_state_loaded_while_active_brings_its_sample_in() {
        let (first, saved) = (sine_wav(480.0, 48_000), sine_wav(240.0, 48_000));
        let next = grains_on_samples();
        next.load_sample_bytes(0, &saved, "saved.wav".into()).expect("a sample");
        let steady = |wav: &[u8]| max_step(&render(&sample_grains(wav), SR, 512, &chord([60]), &[], 9_600).out[0]);
        let limit = 1.5 * steady(&first).max(steady(&saved));
        let out = load_state_while_active(&first, &next);
        let before = tone_level(&out[4_800..10_240], 480.0, SR);
        assert!(is_full_source(before), "level {before} at 480 Hz before");
        let after = &out[20_480..];
        let level = tone_level(after, 240.0, SR);
        assert!(is_full_source(level), "level {level} at 240 Hz after");
        let old = tone_level(after, 480.0, SR);
        assert!(old < 0.01 * FULL_SOURCE, "level {old} at 480 Hz after");
        let step = max_step(&out);
        assert!(step < limit, "stepped by {step}, limit {limit}");
    }

    /// A state saved with no sample, loaded while the plugin is active,
    /// empties the slot the same way: new grains read the wavetable.
    #[test]
    fn a_state_loaded_while_active_with_no_sample_empties_the_slot() {
        let first = sine_wav(480.0, 48_000);
        let without = grains_on_samples();
        let steady = |params: &StratumParams| max_step(&render(params, SR, 512, &chord([60]), &[], 9_600).out[0]);
        let limit = 1.5 * steady(&sample_grains(&first)).max(steady(&without));
        let out = load_state_while_active(&first, &without);
        let before = tone_level(&out[4_800..10_240], 480.0, SR);
        assert!(before > 0.5 * FULL_SOURCE, "level {before} at 480 Hz before");
        let after = tone_level(&out[20_480..], 480.0, SR);
        assert!(after < 0.1 * FULL_SOURCE, "level {after} at 480 Hz after");
        assert!(peak(&[out[20_480..].to_vec()]) > 0.01 * FULL_SOURCE, "silent after");
        let step = max_step(&out);
        assert!(step < limit, "stepped by {step}, limit {limit}");
    }

    /// Both slots holding the longest sample a slot keeps: the state, about
    /// 11 MB, saves and loads through AURA, and each sample comes back whole.
    #[test]
    fn the_longest_samples_save_and_load() {
        use crate::sample::MAX_SAMPLE_FRAMES;
        use crate::wav::make::{chunk, format, riff};
        #[allow(clippy::cast_possible_truncation)]
        let data: Vec<u8> = (0..MAX_SAMPLE_FRAMES + 5).flat_map(|i| ((i * 7_919) as u16).to_le_bytes()).collect();
        let long = riff(&[format(Store::I16, 1, 48_000, false), chunk(b"data", &data)]);
        let saved = StratumParams::default();
        for slot in 0..2 {
            let loaded = saved.load_sample_bytes(slot, &long, "long.wav".into()).expect("a sample");
            assert_eq!((loaded.frames, loaded.frames_in_file), (MAX_SAMPLE_FRAMES, MAX_SAMPLE_FRAMES + 5));
            assert!(lock(saved.saved_sample(slot)).len() <= saved_sample::MAX_TEXT_LEN);
        }
        let state = encode_state(&saved);
        assert!((11_000_000..11_400_000).contains(&state.len()), "{} bytes", state.len());
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        loaded.restore_samples();
        for slot in 0..2 {
            let (was, is) = (saved.samples.current(slot), loaded.samples.current(slot));
            assert_eq!(is.expect("a restored sample").samples(), was.expect("a sample").samples(), "slot {slot}");
        }
    }

    /// A sample file loads on a thread of its own into the plugin state too.
    /// A file that cannot be read, or is not a WAV file, changes nothing.
    #[test]
    fn a_sample_file_loads_into_the_state() {
        let dir = std::env::temp_dir().join(format!("stratum-state-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join("tone.wav");
        std::fs::write(&path, sine_wav(480.0, 4_800)).expect("a written file");
        let params = Arc::new(StratumParams::default());
        let load = |path: PathBuf| StratumParams::load_sample(&params, 1, path).expect("a thread").join().expect("the loader finished");
        assert_eq!(load(path.clone()).expect("a sample").frames, 4_800);
        assert_eq!(params.samples.current(1).expect("a sample").path(), path.as_path());
        assert!(lock(&params.sample_a).is_empty());
        let kept = lock(&params.sample_b).clone();
        assert!(kept.starts_with("stratum-sample 1\n48000\n4800\n"), "{}", &kept[..40]);
        assert!(matches!(load(dir.join("missing.wav")), Err(LoadError::Io(_))));
        assert!(matches!(params.load_sample_bytes(1, b"not a wav", "bad.wav".into()), Err(LoadError::Wav(_))));
        assert_eq!(*lock(&params.sample_b), kept);
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    // ── Imported tables ────────────────────────────────────────────

    /// [`full_level`], with `slot` (0 for Osc A, 1 for Osc B) alone at full
    /// level, set to play a table imported into it from a WAV file of one
    /// frame for each of `harmonics`, each a full-scale sine at that
    /// harmonic of the frame.
    fn imported_into(slot: usize, harmonics: &[usize]) -> StratumParams {
        let params = full_level();
        if slot == 1 {
            params.osc_a_level.set_value(0.0);
            params.osc_b_level.set_value(1.0);
        }
        let file = table_import::make::harmonics_wav(harmonics, 1.0);
        params.load_table_bytes(slot, &file, Path::new("/tables/test.wav")).expect("a table");
        [&params.osc_a_table_source, &params.osc_b_table_source][slot].set_value(TableSource::Imported);
        params
    }

    /// [`imported_into`] Osc A.
    fn imported(harmonics: &[usize]) -> StratumParams {
        imported_into(0, harmonics)
    }

    /// A slot set to its imported table plays it: a one-frame table of the
    /// third harmonic sounds an octave and a fifth above the note, at the
    /// source's full level, with nothing at the note's own pitch.
    #[test]
    fn an_imported_table_plays_where_its_slot_is_set_to() {
        for slot in 0..2 {
            let played = render(&imported_into(slot, &[3]), SR, 512, &chord([57]), &[], 24_000);
            assert_finite(&played.out, &format!("slot {slot}"));
            let steady = &played.out[0][9_600..];
            let level = tone_level(steady, 3.0 * hz(57), SR);
            assert!(is_full_source(level), "slot {slot}: level {level} at the third harmonic");
            let fundamental = tone_level(steady, hz(57), SR);
            assert!(fundamental < 0.01 * FULL_SOURCE, "slot {slot}: level {fundamental} at the note's pitch");
        }
    }

    /// A table imported into a slot set to its factory table changes
    /// nothing, and a slot set to its imported table while none is imported
    /// plays its factory table: both exactly as before there were imports.
    #[test]
    fn without_an_imported_table_playing_every_sound_is_unchanged() {
        let notes = chord([45, 64]);
        let plain = playing(TableChoice::VowelWalk, 0.4);
        let played = render(&plain, SR, 512, &notes, &[], 9_600);
        assert!(peak(&played.out) > 0.0);
        let unused = playing(TableChoice::VowelWalk, 0.4);
        let file = table_import::make::harmonics_wav(&[3, 5], 1.0);
        unused.load_table_bytes(0, &file, Path::new("unused.wav")).expect("a table");
        let none_imported = playing(TableChoice::VowelWalk, 0.4);
        none_imported.osc_a_table_source.set_value(TableSource::Imported);
        none_imported.osc_b_table_source.set_value(TableSource::Imported);
        for (what, params) in [("imported, unused", &unused), ("none imported", &none_imported)] {
            assert!(render(params, SR, 512, &notes, &[], 9_600).out == played.out, "{what}");
        }
    }

    /// Position moves through an imported table's frames as through a
    /// factory table's: from the first frame, here the note's pitch, to the
    /// last, its second harmonic.
    #[test]
    fn position_moves_through_the_imported_frames() {
        for (position, harmonic) in [(0.0, 1.0), (1.0, 2.0)] {
            let params = imported(&[1, 2]);
            params.osc_a_position.set_value(position);
            let played = render(&params, SR, 512, &chord([57]), &[], 24_000);
            let level = tone_level(&played.out[0][9_600..], harmonic * hz(57), SR);
            assert!(is_full_source(level), "position {position}: level {level}");
        }
    }

    /// Frozen grains from Osc A's table read its imported table while it
    /// plays one, as they read a factory table.
    #[test]
    fn grains_from_the_table_read_the_imported_one() {
        let params = grains_alone(SLOTS[0], TableChoice::SineToSquare, 0.0);
        let file = table_import::make::harmonics_wav(&[3], 1.0);
        params.load_table_bytes(0, &file, Path::new("third.wav")).expect("a table");
        params.osc_a_table_source.set_value(TableSource::Imported);
        let played = render(&params, SR, 512, &chord([57]), &[], 14_400);
        assert_finite(&played.out, "grains");
        let steady = &played.out[0][4_800..];
        let third = tone_level(steady, 3.0 * hz(57), SR) / FULL_SOURCE;
        let fundamental = tone_level(steady, hz(57), SR) / FULL_SOURCE;
        assert!((third - 1.0).abs() < 0.02 && fundamental < 0.02, "third {third}, fundamental {fundamental}");
    }

    /// Spectral makes its cycles from the imported table's spectra: at no
    /// stretch, the table's own cycle.
    #[test]
    fn spectral_reads_the_imported_table() {
        let params = imported(&[3]);
        params.osc_a_warp_mode.set_value(WarpMode::Spectral);
        let played = render(&params, SR, 512, &chord([57]), &[], 24_000);
        let level = tone_level(&played.out[0][9_600..], 3.0 * hz(57), SR);
        assert!(is_full_source(level), "level {level} at the third harmonic");
    }

    /// Importing tables under a held note never clicks: each new table fades
    /// in as a change of table does. Imports one after another, some faster
    /// than a crossfade takes, never step further than half as much again
    /// as either table held still, and the note plays on through them.
    #[test]
    fn importing_a_table_while_a_note_plays_does_not_click() {
        let files = [&[3][..], &[1, 5][..]].map(|harmonics| table_import::make::harmonics_wav(harmonics, 1.0));
        let held = |file: &[u8]| {
            let params = full_level();
            params.load_table_bytes(0, file, Path::new("held.wav")).expect("a table");
            params.osc_a_table_source.set_value(TableSource::Imported);
            params
        };
        let still =
            files.each_ref().map(|file| max_step(&render(&held(file), SR, 512, &chord([45]), &[], 9_600).out[0]));
        let limit = 1.5 * still[0].max(still[1]);
        for (block, every) in [(1_009, 3_000), (64, 3_000), (64, 300)] {
            let params = held(&files[0]);
            let (mut imports, mut next) = (0, every);
            let played = render_changing(&params, SR, block, &chord([45]), &[], 48_000, |start| {
                if start >= next {
                    imports += 1;
                    next += every;
                    params.load_table_bytes(0, &files[imports % 2], Path::new("next.wav")).expect("a table");
                }
            });
            let what = format!("blocks of {block}, an import every {every} samples");
            assert!(imports > 10, "{what}: only {imports} imports");
            assert_finite(&played.out, &what);
            let step = max_step(&played.out[0]);
            assert!(step < limit, "{what}: stepped by {step}, limit {limit}");
            let late = peak(&[played.out[0][24_000..].to_vec()]);
            assert!(late > 0.5 * FULL_SOURCE, "{what}: peak {late} late on");
        }
    }

    /// The audio thread takes a newly imported table at its next block, and
    /// hands the one before back once it has faded out. It never frees a
    /// table: the one handed back lives on until the next import frees it,
    /// on the importing thread.
    #[test]
    fn a_replaced_table_is_freed_off_the_audio_thread() {
        let params = imported(&[3]);
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let first = Arc::downgrade(&params.tables.current(0).expect("a table"));
        let mut state = Stratum::init(&params, SR);
        Stratum::reset(&mut state, &params, &AudioConfig::new(SR, 512).with_channels(0, 2));
        let mut on = NoteBuffer::new();
        on.push(NoteEvent::on(0, 1, 57, 1.0));
        let play = |state: &mut Synth, notes: &NoteBuffer, blocks: usize| {
            for _ in 0..blocks {
                let (out, _) = process_block(state, &params, SR, notes, &UmpBuffer::new(), 512);
                assert_finite(&out, "a block");
                assert!(peak(&out) > 0.0, "a silent block");
            }
        };
        play(&mut state, &on, 1);
        let next = |harmonic: usize| table_import::make::harmonics_wav(&[harmonic], 1.0);
        params.load_table_bytes(0, &next(1), Path::new("second.wav")).expect("a table");
        assert!(first.upgrade().is_some(), "the first table went while it played");
        // Ten blocks: over five times a crossfade's length.
        play(&mut state, &NoteBuffer::new(), 10);
        assert!(first.upgrade().is_some(), "the audio thread freed the first table");
        params.load_table_bytes(0, &next(2), Path::new("third.wav")).expect("a table");
        assert!(first.upgrade().is_none(), "the next import did not free the first table");
        play(&mut state, &NoteBuffer::new(), 2);
    }

    // ── Imported tables in the plugin state ────────────────────────

    /// A saved project reloads with the tables imported into its slots,
    /// exactly, and plays them as it did: the state, then activation, as a
    /// host loads it.
    #[test]
    fn a_saved_project_reloads_with_its_imported_tables() {
        let saved = imported(&[3]);
        let frames = table_import::make::harmonic_frames(&[2, 4], 0.5);
        let two_frames = wav(Store::I24, 44_100, &mono(&frames));
        saved.load_table_bytes(1, &two_frames, Path::new("/tables/two frames.wav")).expect("a table");
        let state = encode_state(&saved);
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        assert_eq!(loaded.osc_a_table_source.value(), TableSource::Imported);
        assert!(loaded.tables.current(0).is_none(), "restored before activation");
        let _engine = Stratum::init(&loaded, SR);
        for slot in 0..2 {
            let was = saved.tables.current(slot).expect("a table");
            let is = loaded.tables.current(slot).unwrap_or_else(|| panic!("slot {slot}: no table"));
            assert!(is.table().is_some() && is.table() == was.table(), "slot {slot}");
            assert_eq!(*lock(loaded.saved_table(slot)), *lock(saved.saved_table(slot)), "slot {slot}");
        }
        assert_eq!(loaded.tables.current(1).expect("a table").name(), "two frames.wav");
        let played = render(&loaded, SR, 512, &chord([57]), &[], 24_000);
        let level = tone_level(&played.out[0][9_600..], 3.0 * hz(57), SR);
        assert!(is_full_source(level), "level {level} at the third harmonic");
    }

    /// Projects saved before tables could be imported load with both slots
    /// on their factory tables, and none imported.
    #[test]
    fn a_project_saved_before_imports_loads_on_the_factory_tables() {
        // Osc A on Comb Saw, at a level of 0.6, in AURA's oldest format.
        let mut oldest = 2u32.to_le_bytes().to_vec();
        for (id, value) in [(100u32, 10.0f64), (120, 0.6)] {
            oldest.extend(id.to_le_bytes());
            oldest.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &oldest));
        assert_eq!(loaded.osc_a_table.value(), TableChoice::CombSaw);
        let sources = [loaded.osc_a_table_source.value(), loaded.osc_b_table_source.value()];
        assert_eq!(sources, [TableSource::Factory; 2]);
        let _engine = Stratum::init(&loaded, SR);
        assert!(loaded.tables.current(0).is_none() && loaded.tables.current(1).is_none());
        assert!(lock(&loaded.table_a).is_empty() && lock(&loaded.table_b).is_empty());
    }

    /// A state whose saved table is damaged, or holds a part frame, still
    /// loads, and the slot plays its factory table, exactly.
    #[test]
    fn a_damaged_saved_table_leaves_the_factory_table_playing() {
        let good = imported(&[3]);
        let text = lock(&good.table_a).clone();
        let (header, data) = text.rsplit_once('\n').expect("a header");
        let damaged = [
            text[..text.len() / 2].to_owned(),
            format!("{header}\n{}", data.replacen('A', "B", 1)),
            "nonsense".to_owned(),
            saved_sample::encode(&[0.5; 100], 48_000, Path::new("part.wav")),
        ];
        let factory = render(&full_level(), SR, 512, &chord([57]), &[], 4_800);
        for (i, text) in damaged.into_iter().enumerate() {
            let saved = full_level();
            saved.osc_a_table_source.set_value(TableSource::Imported);
            *lock(&saved.table_a) = text;
            let loaded = StratumParams::default();
            assert!(decode_state(&loaded, &encode_state(&saved)), "state {i}");
            let played = render(&loaded, SR, 512, &chord([57]), &[], 4_800);
            assert!(loaded.tables.current(0).is_none(), "state {i}: a table");
            assert!(played.out == factory.out, "state {i}: not the factory table");
        }
    }

    /// A state with no table imported into a slot, loaded while the slot
    /// plays one, as a preset file is, takes it away: the slot fades to its
    /// factory table, without a click, and the state keeps no table.
    #[test]
    fn a_state_without_a_table_takes_the_slots_away() {
        let without = full_level();
        without.osc_a_table_source.set_value(TableSource::Imported);
        let steady = |params: &StratumParams| max_step(&render(params, SR, 512, &chord([57]), &[], 9_600).out[0]);
        let limit = 1.5 * steady(&imported(&[3])).max(steady(&without));
        let params = imported(&[3]);
        let played = render_changing(&params, SR, 512, &chord([57]), &[], 30_720, |start| {
            if start == 10_240 {
                assert!(decode_state(&params, &encode_state(&without)));
                assert!(params.samples_changed(), "the loaded state's table went unseen");
                params.restore_samples();
                assert!(!params.samples_changed(), "still a change after the restore");
                assert!(params.tables.current(0).is_none(), "still a table");
            }
        });
        let out = &played.out[0];
        assert_finite(&played.out, "a state loaded");
        let before = tone_level(&out[4_800..10_240], 3.0 * hz(57), SR);
        assert!(is_full_source(before), "level {before} at the third harmonic before");
        let after = &out[20_480..];
        let level = tone_level(after, hz(57), SR);
        assert!(is_full_source(level), "level {level} at the note's pitch after");
        let old = tone_level(after, 3.0 * hz(57), SR);
        assert!(old < 0.01 * FULL_SOURCE, "level {old} at the third harmonic after");
        let step = max_step(out);
        assert!(step < limit, "stepped by {step}, limit {limit}");
        assert!(lock(&params.table_a).is_empty(), "the state keeps a table");
    }

    /// Both slots holding the longest table a slot keeps, 256 frames: the
    /// state, under 6 MB, saves and loads through AURA, and each table comes
    /// back whole.
    #[test]
    fn the_longest_tables_save_and_load() {
        use crate::table_import::MAX_TABLE_SAMPLES;
        use crate::wav::make::{chunk, format, riff};
        #[allow(clippy::cast_possible_truncation)]
        let data: Vec<u8> = (0..MAX_TABLE_SAMPLES + 100).flat_map(|i| ((i * 7_919) as u16).to_le_bytes()).collect();
        let long = riff(&[format(Store::I16, 1, 48_000, false), chunk(b"data", &data)]);
        let saved = StratumParams::default();
        for slot in 0..2 {
            let import = saved.load_table_bytes(slot, &long, Path::new("long.wav")).expect("a table");
            assert_eq!((import.frames, import.samples_in_file), (256, MAX_TABLE_SAMPLES + 100));
        }
        let state = encode_state(&saved);
        assert!((5_500_000..6_000_000).contains(&state.len()), "{} bytes", state.len());
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        loaded.restore_samples();
        for slot in 0..2 {
            let (was, is) = (saved.tables.current(slot), loaded.tables.current(slot));
            let (was, is) = (was.expect("a table"), is.expect("a restored table"));
            assert!(is.table().is_some() && is.table() == was.table(), "slot {slot}");
        }
    }

    /// A table file imports on a thread of its own into the plugin state
    /// too. A file that cannot be read, is not a WAV file, or holds less
    /// than one frame changes nothing.
    #[test]
    fn a_table_file_imports_into_the_state() {
        let dir = std::env::temp_dir().join(format!("stratum-table-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join("table.wav");
        std::fs::write(&path, table_import::make::harmonics_wav(&[1, 2, 3], 0.5)).expect("a written file");
        let params = Arc::new(StratumParams::default());
        let import = |path: PathBuf| {
            StratumParams::load_table(&params, 1, path).expect("a thread").join().expect("the import finished")
        };
        let done = import(path.clone()).expect("a table");
        assert_eq!((done.frames, done.samples_in_file, done.sample_rate, done.channels), (3, 3 * 2_048, 48_000, 1));
        let current = params.tables.current(1).expect("a table");
        assert_eq!((current.id(), current.name()), (done.id, "table.wav"));
        assert!(lock(&params.table_a).is_empty());
        let kept = lock(&params.table_b).clone();
        assert!(kept.starts_with("stratum-sample 1\n48000\n6144\n"), "{}", &kept[..40]);
        assert!(matches!(import(dir.join("missing.wav")), Err(ImportError::Io(_))));
        assert!(matches!(params.load_table_bytes(1, b"not a wav", Path::new("bad.wav")), Err(ImportError::Wav(_))));
        let short = wav(Store::I16, 48_000, &mono(&[0.5; 100]));
        let too_short = params.load_table_bytes(1, &short, Path::new("short.wav"));
        assert!(matches!(too_short, Err(ImportError::TooShort { samples: 100 })), "{too_short:?}");
        assert_eq!(*lock(&params.table_b), kept);
        assert_eq!(params.tables.current(1).map(|table| table.id()), Some(done.id));
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    // ── Clicks ─────────────────────────────────────────────────────

    /// With Osc A alone, and with every source that has a pitch: each source
    /// in the mix adds no more than Osc A's sine alone does.
    #[test]
    fn notes_start_and_stop_without_clicks() {
        let notes = [NoteEvent::on(0, 1, 69, 1.0), NoteEvent::off(9_001, 1, 69, 0.0)];
        for (params, sources) in [(full_level(), 1.0), (pitched_sources(), 3.0)] {
            let played = render(&params, SR, 512, &notes, &[], 16_000);
            let (step, limit) = (max_step(&played.out[0]), sources * click_limit(69));
            assert!(step < limit, "{sources} sources: stepped by {step}, limit {limit}");
        }
    }

    /// The same note id starting again takes over its own voice. 1,009 samples
    /// of A4 end near the sine's peak, where a hard restart jumps furthest.
    #[test]
    fn a_retriggered_note_does_not_click() {
        let notes: Vec<_> = (0..8).map(|i| NoteEvent::on(1_009 * i, 1, 69, 1.0)).collect();
        let played = render(&full_level(), SR, 512, &notes, &[], 16_000);
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(69), "stepped by {step}, limit {}", click_limit(69));
        // A restart within the fade of the one before does not click either.
        let notes: Vec<_> = (0..200).map(|i| NoteEvent::on(37 * i, 1, 69, 1.0)).collect();
        let played = render(&full_level(), SR, 512, &notes, &[], 16_000);
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(69), "stepped by {step}, limit {}", click_limit(69));
    }

    /// Seventeen rounds of sixteen held notes, only the first of each audible
    /// (so a click cannot hide under the others). Each note steals the one 16
    /// before it, so each audible note cuts off the last one mid-note.
    /// With Osc A alone, then with every source that has a pitch.
    #[test]
    fn a_stolen_voice_does_not_click() {
        let mut notes = Vec::new();
        for id in 0..17 * 16u16 {
            let (round, nth) = (id / 16, id % 16);
            let at = 1_009 * u32::from(round) + u32::from(nth);
            notes.push(NoteEvent::on(at, id.into(), 69, if nth == 0 { 1.0 } else { 0.0 }));
        }
        let played = render(&full_level(), SR, 512, &notes, &[], 20_000);
        assert_eq!(ended_ids(&played), (0..256).collect::<Vec<_>>(), "a thief did not steal the oldest note");
        let audible: Vec<u32> = played.ends.iter().step_by(16).map(|end| end.sample_offset).collect();
        assert_eq!(audible, (1..17).map(|round| 1_009 * round).collect::<Vec<u32>>());
        assert!(is_full_source(peak(&played.out)), "peak {}", peak(&played.out));
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(69), "stepped by {step}, limit {}", click_limit(69));

        // Three sources, so up to three times the step.
        let played = render(&pitched_sources(), SR, 512, &notes, &[], 20_000);
        assert!(peak(&played.out) > 0.5 * FULL_SOURCE, "peak {}", peak(&played.out));
        let (step, limit) = (max_step(&played.out[0]), 3.0 * click_limit(69));
        assert!(step < limit, "every pitched source: stepped by {step}, limit {limit}");
    }

    /// Fifteen silent held notes and one audible one, let go and then stolen
    /// while it fades, over and over.
    #[test]
    fn a_stolen_release_does_not_click() {
        let mut notes: Vec<_> = (100..115).map(|id| NoteEvent::on(0, id, 69, 0.0)).collect();
        for id in 0..17u16 {
            let at = 1_009 * u32::from(id);
            notes.push(NoteEvent::on(at, id.into(), 69, 1.0));
            notes.push(NoteEvent::off(at + 800, id.into(), 69, 0.0));
        }
        let played = render(&full_level(), SR, 512, &notes, &[], 1_009 * 17);
        assert_eq!(ended_ids(&played), (0..16).collect::<Vec<_>>(), "a thief did not steal the fading note");
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(69), "stepped by {step}, limit {}", click_limit(69));
    }

    /// From one end of the table to the other and back, over and over.
    #[test]
    fn moving_the_position_does_not_click() {
        let table = TableChoice::FoldingSine;
        let limit = change_limit([0.0, 0.25, 0.5, 0.75, 1.0].map(|position| (table, position)));
        let params = playing(table, 0.0);
        let mut position = 0.0;
        let played = render_changing(&params, SR, 1_009, &chord([45]), &[], 16 * 1_009, |_| {
            position = 1.0 - position;
            params.osc_a_position.set_value(position);
        });
        let step = max_step(&played.out[0]);
        assert!(step < limit, "stepped by {step}, limit {limit}");
    }

    /// Back and forth between two tables, first with time for each crossfade to
    /// finish, then without.
    #[test]
    fn changing_the_table_does_not_click() {
        let tables = [TableChoice::StruckBell, TableChoice::NoiseToTone];
        let limit = change_limit(tables.map(|table| (table, 1.0)));
        for block in [1_009, 50] {
            let params = playing(tables[0], 1.0);
            let mut turn = 0;
            let played = render_changing(&params, SR, block, &chord([45]), &[], 16 * 1_009, |_| {
                turn += 1;
                params.osc_a_table.set_value(tables[turn % 2]);
            });
            let step = max_step(&played.out[0]);
            assert!(step < limit, "every {block} samples: stepped by {step}, limit {limit}");
        }
    }

    #[test]
    fn turning_osc_a_up_and_down_does_not_click() {
        let params = full_level();
        let mut level = 1.0;
        let played = render_changing(&params, SR, 1_009, &chord([69]), &[], 16 * 1_009, |_| {
            level = 1.0 - level;
            params.osc_a_level.set_value(level);
        });
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(69), "stepped by {step}, limit {}", click_limit(69));
    }

    /// Osc B and the sub, each a sine, turned all the way up and down.
    #[test]
    fn turning_osc_b_and_the_sub_up_and_down_does_not_click() {
        for (name, which) in [("Osc B", 0), ("the sub", 1)] {
            let params = only(|_| {});
            let level_of = |params: &StratumParams, level: f64| {
                if which == 0 {
                    params.osc_b_level.set_value(level);
                } else {
                    params.sub_level.set_value(level);
                }
            };
            let mut level = 0.0;
            let played = render_changing(&params, SR, 1_009, &chord([69]), &[], 16 * 1_009, |_| {
                level = 1.0 - level;
                level_of(&params, level);
            });
            assert!(peak(&played.out) > 0.9 * FULL_SOURCE, "{name} did not sound");
            let step = max_step(&played.out[0]);
            assert!(step < click_limit(69), "{name}: stepped by {step}, limit {}", click_limit(69));
        }
    }

    /// The sustain level from 0 to 1 and back while a note is held.
    #[test]
    fn moving_the_sustain_does_not_click() {
        let params = full_level();
        let mut sustain = 1.0;
        let played = render_changing(&params, SR, 1_009, &chord([69]), &[], 16 * 1_009, |_| {
            sustain = 1.0 - sustain;
            params.amp_sustain.set_value(sustain);
        });
        assert!(peak(&played.out) > 0.9 * FULL_SOURCE);
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(69), "stepped by {step}, limit {}", click_limit(69));
    }

    /// The cutoff from 200 Hz to 8 kHz and back, with resonance off and full,
    /// every 1,009 samples and every 50, for each type, on a 110 Hz sine: never
    /// steeper than half as much again as the steepest of the sine filtered at
    /// any of those settings held still, or of the sine alone.
    #[test]
    fn moving_the_cutoff_and_resonance_does_not_click() {
        let settings = [(200.0, 0.0), (8_000.0, 1.0), (200.0, 1.0), (8_000.0, 0.0)];
        let held_still = |kind: FilterType, (cutoff, resonance): (f64, f64)| {
            let params = filtered(kind, cutoff);
            params.filt1_resonance.set_value(resonance);
            params
        };
        let alone = max_step(&render(&full_level(), SR, 512, &chord([45]), &[], 9_600).out[0]);
        for kind in (0..FilterType::variant_count()).map(FilterType::from_index) {
            let still = settings.map(|setting| {
                max_step(&render(&held_still(kind, setting), SR, 512, &chord([45]), &[], 9_600).out[0])
            });
            let limit = 1.5 * still.into_iter().fold(alone, f32::max);
            for block in [1_009, 50] {
                let params = held_still(kind, settings[0]);
                let mut turn = 0;
                let played = render_changing(&params, SR, block, &chord([45]), &[], 16 * 1_009, |_| {
                    let (cutoff, resonance) = settings[turn % settings.len()];
                    params.filt1_cutoff.set_value(cutoff);
                    params.filt1_resonance.set_value(resonance);
                    turn += 1;
                });
                let step = max_step(&played.out[0]);
                assert!(step < limit, "{}, every {block} samples: stepped by {step}, limit {limit}", kind.name());
            }
        }
    }

    /// Each type in turn under a held 110 Hz sine, round and round.
    #[test]
    fn changing_the_filter_type_does_not_click() {
        let params = filtered(FilterType::LowPass, 1_000.0);
        let mut turn = 0u32;
        let played = render_changing(&params, SR, 1_009, &chord([45]), &[], 16 * 1_009, |_| {
            params.filt1_type.set_index(turn % 4);
            turn += 1;
        });
        assert!(peak(&played.out) > 0.9 * FULL_SOURCE, "peak {}", peak(&played.out));
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(45), "stepped by {step}, limit {}", click_limit(45));
    }

    /// Noise jumps from sample to sample anyway, so a click in it is a jump in
    /// how loud it is. It fades in and out over the note's ramps, never faster:
    /// within its own peak (a quarter more, as noise through the open filter
    /// has no fixed peak) times the ramp.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_noise_starts_and_stops_without_clicks() {
        let params = only(|params| params.noise_level.set_value(1.0));
        let (on, off) = (1_000, 9_000);
        let notes = [NoteEvent::on(on, 1, 60, 1.0), NoteEvent::off(off, 1, 60, 0.0)];
        let played = render(&params, SR, 512, &notes, &[], 16_000);
        let (on, off, sr) = (on as usize, off as usize, SR as f32);
        let x = &played.out[0];
        assert!(peak(&[x[on + 480..off].to_vec()]) > 0.9 * FULL_SOURCE, "the noise did not sound");
        let most = 1.25 * peak(&played.out);
        for (k, s) in x[on..off].iter().enumerate() {
            let ramp = ((k + 1) as f32 / (ATTACK_SECONDS * sr)).min(1.0);
            assert!(s.abs() <= most * ramp, "{k} samples after the note-on: {s}");
        }
        for (k, s) in x[off..].iter().enumerate() {
            let ramp = (1.0 - (k as f32 - 1.0) / (RELEASE_SECONDS * sr)).clamp(0.0, 1.0);
            assert!(s.abs() <= most * ramp, "{k} samples after the note-off: {s}");
        }
    }

    /// The noise level's own ramp takes 10 ms: the noise never gets louder or
    /// quieter faster than a ramp a fifth quicker than that, times its own peak
    /// and a quarter more (noise through the open filter has no fixed peak).
    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn turning_the_noise_up_and_down_does_not_click() {
        let params = only(|_| {});
        let mut level = 0.0;
        let played = render_changing(&params, SR, 1_009, &chord([60]), &[], 16 * 1_009, |_| {
            level = 1.0 - level;
            params.noise_level.set_value(level);
        });
        assert!(peak(&played.out) > 0.9 * FULL_SOURCE, "the noise did not sound");
        let full = 1.25 * peak(&played.out);
        let ramp = 1.0 / (0.010 * SR as f32);
        let mut most = 0.0f32;
        for (i, s) in played.out[0].iter().enumerate() {
            // Turned up in even blocks, down in odd ones.
            let target = if (i / 1_009) % 2 == 0 { 1.0 } else { 0.0 };
            most = if target > most { (most + 1.2 * ramp).min(target) } else { (most - 0.8 * ramp).max(target) };
            assert!(s.abs() <= full * most, "sample {i}: {s}, more than {} allows", full * most);
        }
    }

    // ── Robustness ─────────────────────────────────────────────────

    /// Twenty loud notes into sixteen voices, half of them let go: finite,
    /// never past full scale, and the same at every block size.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn output_is_finite_bounded_and_independent_of_block_size() {
        for sr in SAMPLE_RATES {
            let mut notes: Vec<_> =
                (0..20u8).map(|i| NoteEvent::on(u32::from(i) * 100, i.into(), 40 + 4 * i16::from(i), 1.0)).collect();
            notes.extend((0..20u8).step_by(2).map(|i| NoteEvent::off(3_000, i.into(), 40 + 4 * i16::from(i), 0.0)));
            let frames = (0.2 * sr) as usize;
            // Osc A alone, then every source, then every source with both
            // slots granular, their grains sprayed and scattered.
            let granular = every_source(TableChoice::HardReset, 0.37);
            let settings =
                [(200, 1.0), (210, 80.0), (220, 60.0), (230, 0.3), (240, 0.3), (250, 0.5), (260, 7.0), (270, 30.0)];
            for (id, value) in settings {
                for (_, _, offset) in SLOTS {
                    granular.set_plain(id + offset, value);
                }
            }
            // And every source with both oscillators warped, Osc A by Osc B's
            // wave.
            let warping = every_source(TableChoice::HardReset, 0.37);
            warping.osc_a_warp_mode.set_value(WarpMode::Fm);
            warping.osc_a_warp_amount.set_value(0.6);
            warping.osc_b_warp_mode.set_value(WarpMode::Sync);
            warping.osc_b_warp_amount.set_value(0.45);
            for (what, params) in [
                ("Osc A", playing(TableChoice::HardReset, 0.37)),
                ("every source", every_source(TableChoice::HardReset, 0.37)),
                ("every source, both slots granular", granular),
                ("every source, both oscillators warped", warping),
            ] {
                let first = render(&params, sr, BLOCK_SIZES[0], &notes, &[], frames);
                assert_finite(&first.out, &format!("sr={sr}, {what}"));
                let peak = peak(&first.out);
                assert!(peak > FULL_SOURCE && peak <= FULL_MIX, "sr={sr}, {what}: peak {peak}");
                for block in &BLOCK_SIZES[1..] {
                    let other = render(&params, sr, *block, &notes, &[], frames);
                    assert!(first.out == other.out, "sr={sr}, {what}: block {block} sounds different from block 1");
                    assert!(first.ends == other.ends, "sr={sr}, {what}: block {block} ends notes differently");
                }
            }
        }
    }

    /// Sixteen loud notes through filter 1 at the ends of its ranges, as each
    /// type, at every sample rate, and with every setting jumping about: finite,
    /// and each voice within twice full scale, so all of them together too.
    #[test]
    fn the_filter_stays_finite_and_bounded_everywhere() {
        let notes = chord((24..=114).step_by(6));
        assert_eq!(notes.len(), 16);
        let corners = [(20.0, 0.0, 0.0), (20_000.0, 1.0, 1.0), (2_000.0, 1.0, 0.0), (20_000.0, 0.0, 1.0)];
        for sr in SAMPLE_RATES {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let frames = (0.05 * sr) as usize;
            for kind in (0..FilterType::variant_count()).map(FilterType::from_index) {
                for (cutoff, resonance, drive) in corners {
                    let params = every_source(TableChoice::NarrowingPulse, 1.0);
                    params.filt1_type.set_value(kind);
                    params.filt1_cutoff.set_value(cutoff);
                    params.filt1_resonance.set_value(resonance);
                    params.filt1_drive.set_value(drive);
                    let played = render(&params, sr, 512, &notes, &[], frames);
                    let what = format!("sr={sr}, {} at {cutoff} Hz, resonance {resonance}, drive {drive}", kind.name());
                    assert_finite(&played.out, &what);
                    assert!(peak(&played.out) <= 2.0 * FULL_MIX, "{what}: peak {}", peak(&played.out));
                }
            }
            let params = every_source(TableChoice::HardReset, 0.37);
            let mut turn = 0usize;
            let played = render_changing(&params, sr, 64, &notes, &[], 4 * frames, |_| {
                let (cutoff, resonance, drive) = corners[turn % corners.len()];
                params.filt1_type.set_index(u32::try_from(turn % 4).unwrap_or(0));
                params.filt1_cutoff.set_value(cutoff);
                params.filt1_resonance.set_value(resonance);
                params.filt1_drive.set_value(drive);
                turn += 1;
            });
            assert_finite(&played.out, &format!("sr={sr}, settings moving"));
            assert!(peak(&played.out) <= 2.0 * FULL_MIX, "sr={sr}, settings moving: peak {}", peak(&played.out));
        }
    }

    /// Through the filter too, with its settings moving, the sound does not
    /// depend on the block size.
    #[test]
    fn the_filter_sounds_the_same_at_every_block_size() {
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(700, 2, 76, 0.8), NoteEvent::off(3_000, 1, 45, 0.0)];
        for sr in [48_000.0, 192_000.0] {
            let render_at = |block: usize| {
                let params = every_source(TableChoice::VowelWalk, 0.6);
                params.filt1_type.set_value(FilterType::BandPass);
                params.filt1_resonance.set_value(0.6);
                params.filt1_drive.set_value(0.3);
                params.amp_attack.set_value(0.02);
                params.amp_sustain.set_value(0.7);
                // Changed at the same samples whatever the block size.
                render_changing(&params, sr, block, &notes, &[], 8_192, |at| {
                    if at == 4_096 {
                        params.filt1_cutoff.set_value(600.0);
                        params.filt1_resonance.set_value(0.1);
                    }
                })
            };
            let first = render_at(1);
            assert_finite(&first.out, &format!("sr={sr}"));
            for block in [64, 512, 4_096] {
                let other = render_at(block);
                assert!(first.out == other.out, "sr={sr}: block {block} sounds different from block 1");
                assert!(first.ends == other.ends, "sr={sr}: block {block} ends notes differently");
            }
        }
    }

    // ── Filter 2 ───────────────────────────────────────────────────

    /// [`full_level`] with filter 2 on, routed as `routing`, a low pass at
    /// `cutoff` with no resonance and no drive.
    fn with_filter_2(routing: FilterRouting, cutoff: f64) -> StratumParams {
        let params = full_level();
        params.filt2_on.set_value(true);
        params.filt2_routing.set_value(routing);
        params.filt2_cutoff.set_value(cutoff);
        params.filt2_resonance.set_value(0.0);
        params.filt2_drive.set_value(0.0);
        params
    }

    /// Filter 2 starts off. Off, it is out of the signal path: whatever it is
    /// set to, and turned on and off again while nothing sounds, every source
    /// through filter 1, in unison or not, plays to the bit as with filter 2
    /// at its defaults. With the tests above, which pin the sound, every
    /// earlier sound stays as it was.
    #[test]
    fn filter_2_starts_off_and_off_changes_nothing() {
        let fresh = StratumParams::default();
        assert!(!fresh.filt2_on.value());
        assert_eq!(fresh.filt2_routing.value(), FilterRouting::Series);
        let notes =
            [NoteEvent::on(1_024, 1, 45, 1.0), NoteEvent::on(3_000, 2, 76, 0.8), NoteEvent::off(9_000, 1, 45, 0.0)];
        for unison in [1, 3] {
            let patch = || {
                let params = every_source(TableChoice::VowelWalk, 0.6);
                params.filt1_type.set_value(FilterType::BandPass);
                params.filt1_cutoff.set_value(900.0);
                params.filt1_resonance.set_value(0.6);
                params.filt1_drive.set_value(0.3);
                params.osc_a_unison.set_value(unison);
                params
            };
            let plain = render(&patch(), SR, 512, &notes, &[], 16_000);
            assert!(peak(&plain.out) > 0.0);
            let unusual = patch();
            unusual.filt2_cutoff.set_value(300.0);
            unusual.filt2_resonance.set_value(1.0);
            unusual.filt2_drive.set_value(1.0);
            unusual.filt2_routing.set_value(FilterRouting::Parallel);
            assert!(render(&unusual, SR, 512, &notes, &[], 16_000).out == plain.out, "unison {unison}: set, off");
            unusual.filt2_on.set_value(true);
            let switched = render_changing(&unusual, SR, 512, &notes, &[], 16_000, |at| {
                if at == 512 {
                    unusual.filt2_on.set_value(false);
                }
            });
            assert!(switched.out == plain.out, "unison {unison}: on, then off before the notes");
            assert!(switched.ends == plain.ends, "unison {unison}: the ends moved");
        }
    }

    /// A project saved before filter 2 holds none of its parameters. It loads
    /// with filter 2 off and at its defaults, and plays as its own settings
    /// do.
    #[test]
    fn a_project_saved_before_filter_2_loads_with_it_off() {
        let saved: [(u32, f64); 8] =
            [(100, 9.0), (110, 0.4), (170, 0.5), (300, 1_234.0), (310, 0.3), (320, 0.45), (330, 2.0), (1000, 0.3)];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 8u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        for (id, default) in [(340, 20_000.0), (350, 0.0), (360, 0.0), (370, 0.0), (380, 0.0)] {
            assert_eq!(loaded.get_plain(id), Some(default), "param {id}");
        }
        assert!(!loaded.filt2_on.value());

        let by_hand = StratumParams::default();
        for (id, value) in saved {
            by_hand.set_plain(id, value);
        }
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(9_000, 1, 57, 0.0)];
        let played = render(&loaded, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(render(&by_hand, SR, 512, &notes, &[], 16_000).out == played.out);
    }

    /// A saw at 110 Hz: how much of its 2nd harmonic (220 Hz), 9th (990 Hz)
    /// and 30th (3.3 kHz) `params` lets through, against filter 1 open and
    /// filter 2 off.
    fn saw_shares(params: &StratumParams) -> [f32; 3] {
        let saw = |params: &StratumParams| {
            params.osc_a_table.set_value(TableChoice::RisingHarmonics);
            params.osc_a_position.set_value(1.0);
            render(params, SR, 512, &chord([45]), &[], 48_000)
        };
        let level = |played: &Rendered, nth: f32| tone_level(&played.out[0][9_600..], nth * hz(45), SR);
        let (dry, played) = (saw(&full_level()), saw(params));
        [2.0, 9.0, 30.0].map(|nth| level(&played, nth) / level(&dry, nth))
    }

    /// Filter 2 alone, after filter 1 open, at 990 Hz: the four-pole low
    /// pass's level at each harmonic, 1 / (1 + r²)², for r the harmonic over
    /// the cutoff.
    #[test]
    fn filter_2_is_a_four_pole_low_pass() {
        let shares = saw_shares(&with_filter_2(FilterRouting::Series, 990.0));
        for (share, (least, most)) in shares.into_iter().zip([(0.88, 0.93), (0.23, 0.27), (0.0, 0.02)]) {
            assert!((least..=most).contains(&share), "{shares:?}");
        }
    }

    /// Filter 1 a high pass at 2 kHz and filter 2 a low pass at 500 Hz: in
    /// series, what one lets through the other stops, so little of the saw
    /// is left; in parallel, the voice is half of each, so half of the 30th
    /// harmonic, through the high pass, and about a third of the 2nd,
    /// through the low pass, are left.
    #[test]
    fn filter_2_plays_in_series_or_in_parallel() {
        let both = |routing| {
            let params = with_filter_2(routing, 500.0);
            params.filt1_type.set_value(FilterType::HighPass);
            params.filt1_cutoff.set_value(2_000.0);
            saw_shares(&params)
        };
        let series = both(FilterRouting::Series);
        assert!(series.iter().all(|&share| share < 0.05), "series: {series:?}");
        let parallel = both(FilterRouting::Parallel);
        assert!((0.25..0.45).contains(&parallel[0]), "parallel: {parallel:?}");
        assert!((0.4..0.52).contains(&parallel[2]), "parallel: {parallel:?}");
    }

    /// In unison, which plays the two sides apart, filter 2 filters each
    /// side: a saw at 110 Hz through it at 50 Hz is far quieter on both.
    #[test]
    fn filter_2_filters_both_sides_in_unison() {
        let saw = |params: StratumParams| {
            params.osc_a_table.set_value(TableChoice::RisingHarmonics);
            params.osc_a_position.set_value(1.0);
            params.osc_a_unison.set_value(4);
            render(&params, SR, 512, &chord([45]), &[], 24_000)
        };
        let dry = saw(full_level());
        let low = saw(with_filter_2(FilterRouting::Series, 50.0));
        assert!(!sides_match(&low), "unison plays the sides apart");
        for side in 0..2 {
            let share = rms(&low.out[side][9_600..]) / rms(&dry.out[side][9_600..]);
            assert!(share < 0.1, "side {side} at {share} of the dry saw");
        }
    }

    /// Sixteen loud notes through filter 2 at the ends of its ranges, in
    /// series and in parallel, after filter 1 at full resonance, at every
    /// sample rate, and with every setting jumping about, filter 2 turning on
    /// and off among them, in unison: finite, and each voice within twice
    /// full scale, so all of them together too.
    #[test]
    fn filter_2_stays_finite_and_bounded_everywhere() {
        let notes = chord((24..=114).step_by(6));
        assert_eq!(notes.len(), 16);
        let corners = [(20.0, 0.0, 0.0), (20_000.0, 1.0, 1.0), (2_000.0, 1.0, 0.0), (200.0, 1.0, 1.0)];
        let routings = [FilterRouting::Series, FilterRouting::Parallel];
        for sr in SAMPLE_RATES {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let frames = (0.05 * sr) as usize;
            for routing in routings {
                for (cutoff, resonance, drive) in corners {
                    let params = every_source(TableChoice::NarrowingPulse, 1.0);
                    params.filt1_cutoff.set_value(2_000.0);
                    params.filt1_resonance.set_value(1.0);
                    params.filt2_on.set_value(true);
                    params.filt2_routing.set_value(routing);
                    params.filt2_cutoff.set_value(cutoff);
                    params.filt2_resonance.set_value(resonance);
                    params.filt2_drive.set_value(drive);
                    let played = render(&params, sr, 512, &notes, &[], frames);
                    let what = format!("sr={sr}, {routing:?} at {cutoff} Hz, resonance {resonance}, drive {drive}");
                    assert_finite(&played.out, &what);
                    assert!(peak(&played.out) <= 2.0 * FULL_MIX, "{what}: peak {}", peak(&played.out));
                }
            }
            let params = every_source(TableChoice::HardReset, 0.37);
            params.osc_a_unison.set_value(5);
            let mut turn = 0usize;
            let played = render_changing(&params, sr, 64, &notes, &[], 4 * frames, |_| {
                let (cutoff, resonance, drive) = corners[turn % corners.len()];
                params.filt1_resonance.set_value(resonance);
                params.filt2_on.set_value(turn % 5 != 0);
                params.filt2_routing.set_index(u32::try_from(turn / 3 % 2).unwrap_or(0));
                params.filt2_cutoff.set_value(cutoff);
                params.filt2_resonance.set_value(resonance);
                params.filt2_drive.set_value(drive);
                turn += 1;
            });
            assert_finite(&played.out, &format!("sr={sr}, settings moving"));
            assert!(peak(&played.out) <= 2.0 * FULL_MIX, "sr={sr}, settings moving: peak {}", peak(&played.out));
        }
    }

    /// Filter 2 off, in series, in parallel, off again, and round, under a
    /// held 110 Hz sine: each change crossfades, with no click.
    #[test]
    fn turning_filter_2_on_off_or_to_the_other_routing_does_not_click() {
        let params = with_filter_2(FilterRouting::Series, 1_000.0);
        params.filt2_on.set_value(false);
        let turns = [(true, FilterRouting::Series), (true, FilterRouting::Parallel), (false, FilterRouting::Parallel)];
        let mut turn = 0;
        let played = render_changing(&params, SR, 1_009, &chord([45]), &[], 16 * 1_009, |_| {
            let (on, routing) = turns[turn % turns.len()];
            params.filt2_on.set_value(on);
            params.filt2_routing.set_value(routing);
            turn += 1;
        });
        assert!(peak(&played.out) > 0.9 * FULL_SOURCE, "peak {}", peak(&played.out));
        let step = max_step(&played.out[0]);
        assert!(step < click_limit(45), "stepped by {step}, limit {}", click_limit(45));
    }

    /// Through filter 2 too, with its settings moving and its routing
    /// changing, the sound does not depend on the block size.
    #[test]
    fn filter_2_sounds_the_same_at_every_block_size() {
        let notes = [NoteEvent::on(0, 1, 45, 1.0), NoteEvent::on(700, 2, 76, 0.8), NoteEvent::off(3_000, 1, 45, 0.0)];
        for sr in [48_000.0, 192_000.0] {
            let render_at = |block: usize| {
                let params = every_source(TableChoice::VowelWalk, 0.6);
                params.filt1_type.set_value(FilterType::HighPass);
                params.filt1_cutoff.set_value(300.0);
                params.filt2_on.set_value(true);
                params.filt2_cutoff.set_value(1_500.0);
                params.filt2_resonance.set_value(0.6);
                params.filt2_drive.set_value(0.3);
                params.amp_attack.set_value(0.02);
                params.amp_sustain.set_value(0.7);
                // Changed at the same samples whatever the block size.
                render_changing(&params, sr, block, &notes, &[], 8_192, |at| {
                    if at == 4_096 {
                        params.filt2_cutoff.set_value(600.0);
                        params.filt2_resonance.set_value(0.1);
                        params.filt2_routing.set_value(FilterRouting::Parallel);
                    }
                })
            };
            let first = render_at(1);
            assert_finite(&first.out, &format!("sr={sr}"));
            for block in [64, 512, 4_096] {
                let other = render_at(block);
                assert!(first.out == other.out, "sr={sr}: block {block} sounds different from block 1");
                assert!(first.ends == other.ends, "sr={sr}: block {block} ends notes differently");
            }
        }
    }

    /// Sixteen identical full-velocity notes of one source line up peak on
    /// peak: that source's whole share of full scale (bar rounding), and no
    /// more. Every source at once is tested above.
    #[test]
    fn the_loudest_chord_of_one_source_fills_its_share() {
        let played = render(&full_level(), SR, 512, &chord([69; 16]), &[], 24_000);
        let peak = peak(&played.out) / (FULL_MIX * SOURCE_GAIN);
        assert!(peak > 0.95 && peak < 1.001, "peak {peak} of the source's share");
    }

    #[test]
    fn odd_note_values_do_no_harm() {
        let notes = [
            NoteEvent::on(0, 1, -1, 1.0),
            NoteEvent::on(0, 2, 500, 1.0),
            NoteEvent::on(0, 3, 60, f64::NAN),
            NoteEvent::on(0, 4, 60, f64::INFINITY),
            NoteEvent::on(0, 5, 60, -3.0),
            NoteEvent::off(10, 77, 12, 0.0),
            NoteEvent::off(5_000, -1, -1, 0.0),
        ];
        let played = render(&full_level(), SR, 64, &notes, &[], 16_000);
        assert_finite(&played.out, "odd notes");
        assert!(peak(&played.out) <= FULL_MIX);
        assert!(played.out[0][5_000 + RELEASE..].iter().all(|&s| s == 0.0), "a note hangs");
        assert_eq!(played.ends.len(), 5);
    }

    // ── Modulation sources ─────────────────────────────────────────

    /// Every modulation parameter away from its default.
    fn modulation_moved(params: &StratumParams) {
        for (attack, decay, sustain, release) in [
            (&params.env2_attack, &params.env2_decay, &params.env2_sustain, &params.env2_release),
            (&params.env3_attack, &params.env3_decay, &params.env3_sustain, &params.env3_release),
        ] {
            attack.set_value(0.3);
            decay.set_value(0.05);
            sustain.set_value(0.4);
            release.set_value(2.0);
        }
        for (rate, depth, phase, shape, which) in [
            (&params.lfo1_rate, &params.lfo1_depth, &params.lfo1_phase, &params.lfo1_shape, LfoShape::Square),
            (&params.lfo2_rate, &params.lfo2_depth, &params.lfo2_phase, &params.lfo2_shape, LfoShape::SampleAndHold),
            (&params.lfo3_rate, &params.lfo3_depth, &params.lfo3_phase, &params.lfo3_shape, LfoShape::Triangle),
        ] {
            rate.set_value(17.0);
            depth.set_value(0.5);
            phase.set_value(200.0);
            shape.set_value(which);
        }
        let macros = [&params.macro_1, &params.macro_2, &params.macro_3, &params.macro_4];
        for (macro_, value) in macros.into_iter().zip([0.2, 0.4, 0.6, 0.8]) {
            macro_.set_value(value);
        }
    }

    /// With every mod slot empty, as each starts, the modulation sources are
    /// routed nowhere. Whatever they are set to and wherever the mod wheel
    /// and aftertouch are, every source, in unison, through both filters, in
    /// Poly and in Legato, plays to the bit as with every modulation
    /// parameter at its default. With the tests above, which pin the sound,
    /// every earlier sound, and every preset's, stays as it was.
    #[test]
    fn with_every_mod_slot_empty_the_modulation_sources_change_nothing() {
        let notes = [
            NoteEvent::on(100, 1, 45, 1.0),
            NoteEvent::on(3_000, 2, 76, 0.6),
            NoteEvent::off(7_000, 1, 45, 0.0),
            NoteEvent::off(9_000, 2, 76, 0.0),
        ];
        let controls = [
            (0, MidiMessage::control_change(0, 1, 90)),
            (2_000, MidiMessage::channel_pressure(0, 127)),
            (5_000, MidiMessage::control_change(0, 1, 3)),
            (8_000, MidiMessage::control_change(0, 121, 0)),
        ];
        for mode in [VoiceMode::Poly, VoiceMode::Legato] {
            for block in [64, 512] {
                let patch = || {
                    let params = every_source(TableChoice::VowelWalk, 0.6);
                    params.osc_a_unison.set_value(3);
                    params.osc_b_warp_mode.set_value(WarpMode::Fm);
                    params.osc_b_warp_amount.set_value(0.4);
                    params.filt2_on.set_value(true);
                    params.filt2_cutoff.set_value(3_000.0);
                    params.voice_mode.set_value(mode);
                    params
                };
                let plain = render(&patch(), SR, block, &notes, &[], 16_000);
                assert!(peak(&plain.out) > 0.0);
                let moved = patch();
                modulation_moved(&moved);
                let played = render_changing(&moved, SR, block, &notes, &controls, 16_000, |at| {
                    // A macro and an LFO moved as it plays.
                    moved.macro_1.set_value(if at % 1_024 == 0 { 1.0 } else { 0.0 });
                    moved.lfo1_shape.set_index(u32::try_from(at / block % 6).expect("a shape"));
                });
                assert!(played.out == plain.out, "{mode:?}, blocks of {block}: the sound changed");
                assert!(played.ends == plain.ends, "{mode:?}, blocks of {block}: the ends moved");
            }
        }
    }

    /// A project saved before the modulation sources holds none of their
    /// parameters. It loads with them all at their defaults.
    #[test]
    fn a_project_saved_before_the_modulation_sources_loads_them_at_their_defaults() {
        let saved: [(u32, f64); 4] = [(100, 9.0), (500, 0.05), (530, 1.5), (1000, 0.3)];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 4u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        let fresh = StratumParams::default();
        let ids = (540..=610).step_by(10).chain(620..=623).chain(630..=633).chain(640..=643).chain(700..=703);
        for id in ids {
            assert!(fresh.get_plain(id).is_some(), "param {id}");
            assert_eq!(loaded.get_plain(id), fresh.get_plain(id), "param {id}");
        }
        for (id, value) in saved {
            assert_eq!(loaded.get_plain(id), Some(value), "param {id}");
        }
    }

    /// The synth after `params` plays `notes` and `midi` for `frames`
    /// samples at [`SR`], in blocks of 64, the way a host would.
    #[allow(clippy::cast_possible_truncation)]
    fn played_for(params: &StratumParams, notes: &[NoteEvent], midi: &[(u32, MidiMessage)], frames: usize) -> Synth {
        const BLOCK: usize = 64;
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(params, SR);
        Stratum::reset(&mut state, params, &AudioConfig::new(SR, BLOCK).with_channels(0, 2));
        let mut all_notes = NoteBuffer::new();
        for &ev in notes {
            all_notes.push(ev);
        }
        let mut all_midi = UmpBuffer::new();
        for &(at, msg) in midi {
            all_midi.push(at, Ump::from_midi1(msg));
        }
        for start in (0..frames).step_by(BLOCK) {
            let len = BLOCK.min(frames - start);
            let (from, to) = (start as u32, (start + len) as u32);
            let (notes, midi) = (all_notes.slice_rebased(from, to), all_midi.slice_rebased(from, to));
            process_block(&mut state, params, SR, &notes, &midi, len);
        }
        state
    }

    /// Every sounding voice's modulation sources, by voice.
    fn sources_sounding(state: &Synth) -> Vec<[f32; SOURCES]> {
        (0..MAX_VOICES).filter_map(|voice| state.source_values(voice)).collect()
    }

    /// Each note has its own velocity, key and random value; the envelopes
    /// follow their settings; the macros are where they are set.
    #[test]
    fn each_note_has_its_own_sources() {
        let params = full_level();
        params.env2_attack.set_value(0.01);
        params.env2_decay.set_value(0.01);
        params.env2_sustain.set_value(0.5);
        params.macro_2.set_value(0.25);
        let notes = [NoteEvent::on(0, 1, 72, 0.5), NoteEvent::on(0, 2, 48, 1.0)];
        let state = played_for(&params, &notes, &[], 4_800);
        let mut voices = sources_sounding(&state);
        assert_eq!(voices.len(), 2);
        voices.sort_by(|a, b| a[Source::Velocity as usize].total_cmp(&b[Source::Velocity as usize]));
        let [high, low] = [voices[0], voices[1]];
        assert_eq!((high[Source::Velocity as usize], high[Source::Key as usize]), (0.5, 0.2));
        assert_eq!((low[Source::Velocity as usize], low[Source::Key as usize]), (1.0, -0.2));
        for voice in [high, low] {
            assert_eq!(voice[Source::Env1 as usize], 1.0, "the amp envelope holds its sustain");
            assert!((voice[Source::Env2 as usize] - 0.5).abs() < 1e-6, "ENV 2 holds its sustain");
            assert_eq!(voice[Source::Env3 as usize], 1.0, "ENV 3 holds its sustain");
            assert_eq!(voice[Source::Macro2 as usize], 0.25);
            assert_eq!(voice[Source::Macro1 as usize], 0.0);
            assert!((-1.0..1.0).contains(&voice[Source::Random as usize]));
        }
        assert_ne!(high[Source::Random as usize], low[Source::Random as usize], "two notes drew one random value");

        // The same notes draw the same random values every time.
        let again = played_for(&params, &notes, &[], 4_800);
        let mut randoms: Vec<f32> = sources_sounding(&again).iter().map(|v| v[Source::Random as usize]).collect();
        let mut before: Vec<f32> = voices.iter().map(|v| v[Source::Random as usize]).collect();
        randoms.sort_by(f32::total_cmp);
        before.sort_by(f32::total_cmp);
        assert_eq!(randoms, before);
    }

    /// Let go, ENV 2 and ENV 3 each take their own release.
    #[test]
    fn env_2_and_env_3_release_on_their_own() {
        let params = full_level();
        params.amp_release.set_value(1.0);
        params.env2_sustain.set_value(0.5);
        params.env2_release.set_value(1.0);
        let notes = [NoteEvent::on(0, 1, 60, 1.0), NoteEvent::off(24_000, 1, 60, 0.0)];
        let state = played_for(&params, &notes, &[], 26_400);
        let voices = sources_sounding(&state);
        assert_eq!(voices.len(), 1, "the amp envelope's release goes on");
        // 2,400 samples into a 1 s release from 0.5.
        let env_2 = voices[0][Source::Env2 as usize];
        assert!((env_2 - 0.475).abs() < 1e-3, "ENV 2: {env_2}");
        assert_eq!(voices[0][Source::Env3 as usize], 0.0, "ENV 3's 20 ms release is over");
    }

    /// The LFOs run at their rates, with their shapes, depths and phases,
    /// the same in every voice.
    #[test]
    fn the_lfos_run_in_every_voice() {
        let params = full_level();
        params.lfo1_rate.set_value(40.0);
        params.lfo1_shape.set_value(LfoShape::SawUp);
        params.lfo3_shape.set_value(LfoShape::Square);
        params.lfo3_depth.set_value(0.5);
        params.lfo3_phase.set_value(180.0);
        let state = played_for(&params, &chord([50, 62]), &[], 1_000);
        let voices = sources_sounding(&state);
        assert_eq!(voices.len(), 2);
        // The values at the last sample played, the 1,000th: 999/1,200 of a
        // cycle into LFO 1's 40 Hz, and 999/48,000 into LFO 2's 1 Hz sine.
        let lfo_2 = (std::f32::consts::TAU * 999.0 / 48_000.0).sin();
        for voice in &voices {
            assert!((voice[Source::Lfo1 as usize] - (2.0 * 999.0 / 1_200.0 - 1.0)).abs() < 1e-4);
            assert!((voice[Source::Lfo2 as usize] - lfo_2).abs() < 1e-4);
            assert_eq!(voice[Source::Lfo3 as usize], -0.5, "half a cycle on, the square is low");
        }
        assert_eq!(voices[0][Source::Lfo1 as usize..=Source::Lfo3 as usize], voices[1][3..6]);
    }

    /// The mod wheel and aftertouch glide to where the MIDI puts them, in
    /// every voice, and Reset All Controllers sets them back to 0.
    #[test]
    fn the_mod_wheel_and_aftertouch_follow_the_midi() {
        let params = full_level();
        let notes = chord([60]);
        let midi = [(0, MidiMessage::control_change(0, 1, 127)), (100, MidiMessage::channel_pressure(0, 127))];
        let voices = sources_sounding(&played_for(&params, &notes, &midi, 1_000));
        assert_eq!((voices[0][Source::Wheel as usize], voices[0][Source::Aftertouch as usize]), (1.0, 1.0));
        let midi = [midi[0], midi[1], (1_000, MidiMessage::control_change(0, 121, 0))];
        let voices = sources_sounding(&played_for(&params, &notes, &midi, 2_000));
        assert_eq!((voices[0][Source::Wheel as usize], voices[0][Source::Aftertouch as usize]), (0.0, 0.0));
    }

    /// In Legato, a note played while another is held keeps the envelopes
    /// running and its random value, and takes the new key. In Mono it
    /// starts the envelopes again and draws a new random value.
    #[test]
    fn legato_carries_the_note_sources_on_and_mono_starts_them_again() {
        let notes = [NoteEvent::on(0, 1, 60, 1.0), NoteEvent::on(24_000, 2, 72, 0.5)];
        let at = |mode: VoiceMode, frames: usize| {
            let params = in_mode(mode);
            params.env2_attack.set_value(1.0);
            let voices = sources_sounding(&played_for(&params, &notes, &[], frames));
            assert_eq!(voices.len(), 1, "{mode:?}: one voice sounds");
            voices[0]
        };
        for mode in [VoiceMode::Mono, VoiceMode::Legato] {
            let first = at(mode, 24_000);
            let second = at(mode, 26_400);
            let legato = mode == VoiceMode::Legato;
            assert_eq!(second[Source::Key as usize], 0.2, "{mode:?}: the key follows the note");
            assert_eq!(second[Source::Random as usize] == first[Source::Random as usize], legato, "{mode:?}");
            // Half way up ENV 2's 1 s attack at the second note, and 50 ms
            // further on: 0.55 if it ran on, 0.05 if it started again.
            let env_2 = second[Source::Env2 as usize];
            let want = if legato { 0.55 } else { 0.05 };
            assert!((env_2 - want).abs() < 1e-3, "{mode:?}: ENV 2 at {env_2}, not {want}");
        }
    }

    // ── Mod matrix ─────────────────────────────────────────────────

    /// Sets mod slot `slot`, from 1 to 16, to move `destination` by
    /// `source`, by `amount`.
    fn route(params: &StratumParams, slot: usize, source: ModSource, destination: ModDestination, amount: f64) {
        let (source_param, destination_param, amount_param) = params.mod_slots()[slot - 1];
        source_param.set_value(source);
        destination_param.set_value(destination);
        amount_param.set_value(amount);
    }

    /// A project saved before the mod matrix holds none of its parameters.
    /// It loads with every slot empty.
    #[test]
    fn a_project_saved_before_the_mod_matrix_loads_with_every_slot_empty() {
        let saved: [(u32, f64); 3] = [(100, 9.0), (700, 0.5), (1000, 0.3)];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 3u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        for id in (800..=950).step_by(10).flat_map(|slot| [slot, slot + 1, slot + 2]) {
            assert_eq!(loaded.get_plain(id), Some(0.0), "param {id}");
        }
        for (id, value) in saved {
            assert_eq!(loaded.get_plain(id), Some(value), "param {id}");
        }
    }

    /// A project saved with mod slots in use reloads with them, and plays
    /// the same, to the bit.
    #[test]
    fn a_saved_project_reloads_its_mod_slots_and_plays_the_same() {
        let saved = every_source(TableChoice::RisingHarmonics, 0.3);
        saved.lfo1_shape.set_value(LfoShape::Triangle);
        saved.lfo1_rate.set_value(6.0);
        saved.macro_3.set_value(0.6);
        route(&saved, 1, ModSource::Lfo1, ModDestination::OscAPosition, 0.4);
        route(&saved, 5, ModSource::Velocity, ModDestination::Filter1Cutoff, -0.3);
        route(&saved, 16, ModSource::Macro3, ModDestination::Lfo1Depth, -0.5);
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &encode_state(&saved)));
        for id in 800..=952 {
            assert_eq!(loaded.get_plain(id), saved.get_plain(id), "param {id}");
        }
        let notes = [NoteEvent::on(0, 1, 52, 0.8), NoteEvent::on(1_000, 2, 64, 0.4), NoteEvent::off(6_000, 1, 52, 0.0)];
        let before = render(&saved, SR, 256, &notes, &[], 9_600);
        let after = render(&loaded, SR, 256, &notes, &[], 9_600);
        assert!(peak(&before.out) > 0.0);
        assert!(before.out == after.out, "the reloaded project plays differently");
    }

    /// A slot routes nothing while its source or its destination is None, or
    /// its amount is 0. With every slot so, however the rest of it is set,
    /// and every modulation source moving, every source, in unison, through
    /// both filters, in Poly and in Legato, plays to the bit as with every
    /// slot at its defaults.
    #[test]
    fn slots_that_route_nothing_change_nothing() {
        let notes = [
            NoteEvent::on(100, 1, 45, 1.0),
            NoteEvent::on(3_000, 2, 76, 0.6),
            NoteEvent::off(7_000, 1, 45, 0.0),
            NoteEvent::off(9_000, 2, 76, 0.0),
        ];
        let controls = [(0, MidiMessage::control_change(0, 1, 90)), (2_000, MidiMessage::channel_pressure(0, 127))];
        for mode in [VoiceMode::Poly, VoiceMode::Legato] {
            let patch = || {
                let params = every_source(TableChoice::VowelWalk, 0.6);
                params.osc_a_unison.set_value(3);
                params.osc_b_warp_mode.set_value(WarpMode::Fm);
                params.osc_b_warp_amount.set_value(0.4);
                params.filt2_on.set_value(true);
                params.filt2_cutoff.set_value(3_000.0);
                params.voice_mode.set_value(mode);
                modulation_moved(&params);
                params
            };
            let plain = render(&patch(), SR, 64, &notes, &controls, 12_000);
            assert!(peak(&plain.out) > 0.0);
            let unrouted = patch();
            for (n, (source, destination, amount)) in unrouted.mod_slots().into_iter().enumerate() {
                let n = u32::try_from(n).expect("a slot");
                // A third of the slots with no source, a third with no
                // destination and a third with no amount.
                match n % 3 {
                    0 => {
                        destination.set_index(n % 46 + 1);
                        amount.set_value(1.0);
                    }
                    1 => {
                        source.set_index(n % 15 + 1);
                        amount.set_value(-1.0);
                    }
                    _ => {
                        source.set_index(n % 15 + 1);
                        destination.set_index(n % 46 + 1);
                    }
                }
            }
            let played = render(&unrouted, SR, 64, &notes, &controls, 12_000);
            assert!(played.out == plain.out, "{mode:?}: the sound changed");
            assert!(played.ends == plain.ends, "{mode:?}: the ends moved");
        }
    }

    /// A slot moves what the voices play, not the parameter: Macro 1 at full,
    /// at an amount of -1, takes Osc A from full level to none, while the
    /// host still sees full level; at -0.5, to half.
    #[test]
    fn a_slot_moves_what_the_voices_play_and_not_the_parameter() {
        let params = full_level();
        params.macro_1.set_value(1.0);
        route(&params, 1, ModSource::Macro1, ModDestination::OscALevel, -1.0);
        let silenced = render(&params, SR, 512, &chord([57]), &[], 4_800);
        assert_eq!(peak(&silenced.out), 0.0, "Osc A still sounds");
        assert_eq!(params.get_plain(120), Some(1.0), "the matrix moved the parameter");

        route(&params, 1, ModSource::Macro1, ModDestination::OscALevel, -0.5);
        let half = render(&params, SR, 512, &chord([57]), &[], 4_800);
        let full = render(&full_level(), SR, 512, &chord([57]), &[], 4_800);
        let ratio = rms(&half.out[0][2_400..]) / rms(&full.out[0][2_400..]);
        assert!((ratio - 0.5).abs() < 1e-3, "half the amount leaves {ratio} of the level");
    }

    /// Each voice is moved by its own sources: Key to Osc A's level, from a
    /// level of 0, leaves a note below middle C silent and plays one half
    /// way from middle C to the top of the Key source's range at half its
    /// level. Together, each plays as it does alone.
    #[test]
    fn each_voice_is_moved_by_its_own_sources() {
        let params = full_level();
        params.osc_a_level.set_value(0.0);
        route(&params, 4, ModSource::Key, ModDestination::OscALevel, 1.0);
        let low = render(&params, SR, 512, &chord([48]), &[], 9_600);
        assert_eq!(peak(&low.out), 0.0, "key 48 sounds");
        let high = render(&params, SR, 512, &chord([90]), &[], 9_600);
        let level = tone_level(&high.out[0][4_800..], hz(90), SR);
        assert!((level / (0.5 * FULL_SOURCE) - 1.0).abs() < 0.05, "key 90 plays at {level}");
        let both = render(&params, SR, 512, &chord([48, 90]), &[], 9_600);
        assert!(both.out == high.out, "two voices moved each other");

        // Velocity moves each note's own ENV 2: a 1 s attack, shortened to
        // 0.1 s at full velocity and to 0.32 s at half.
        let params = full_level();
        params.env2_attack.set_value(1.0);
        route(&params, 2, ModSource::Velocity, ModDestination::Env2Attack, -0.25);
        let notes = [NoteEvent::on(0, 1, 60, 1.0), NoteEvent::on(0, 2, 64, 0.5)];
        let mut voices = sources_sounding(&played_for(&params, &notes, &[], 2_400));
        voices.sort_by(|a, b| a[Source::Velocity as usize].total_cmp(&b[Source::Velocity as usize]));
        let (soft, loud) = (voices[0][Source::Env2 as usize], voices[1][Source::Env2 as usize]);
        assert!((loud - 0.5).abs() < 0.01, "50 ms into a 0.1 s attack: {loud}");
        assert!((soft - 0.05 / 0.316).abs() < 0.01, "50 ms into a 0.32 s attack: {soft}");
    }

    /// An envelope's sustain moved all the way down holds at 0, and the
    /// parameter where the host set it.
    #[test]
    fn a_slot_moves_an_envelope() {
        let params = full_level();
        params.env2_attack.set_value(0.01);
        params.env2_decay.set_value(0.01);
        params.macro_4.set_value(1.0);
        route(&params, 9, ModSource::Macro4, ModDestination::Env2Sustain, -1.0);
        let voices = sources_sounding(&played_for(&params, &chord([60]), &[], 4_800));
        assert_eq!(voices[0][Source::Env2 as usize], 0.0, "ENV 2 holds above its moved sustain");
        assert_eq!(voices[0][Source::Env1 as usize], 1.0, "the amp envelope moved with it");
        assert_eq!(params.get_plain(560), Some(1.0));
    }

    /// The LFOs' rates and depths are shared by every voice, so a shared
    /// source moves them for every voice, and a voice's own source moves
    /// nothing.
    #[test]
    fn the_lfos_are_moved_by_the_shared_sources_alone() {
        let params = full_level();
        params.lfo1_shape.set_value(LfoShape::Square);
        params.lfo2_shape.set_value(LfoShape::Square);
        params.macro_1.set_value(1.0);
        route(&params, 1, ModSource::Macro1, ModDestination::Lfo1Depth, -0.75);
        route(&params, 2, ModSource::Velocity, ModDestination::Lfo2Depth, -1.0);
        route(&params, 3, ModSource::Env1, ModDestination::Lfo2Rate, 1.0);
        let voices = sources_sounding(&played_for(&params, &chord([50, 62]), &[], 1_000));
        assert_eq!(voices.len(), 2);
        for voice in &voices {
            // The squares start high: LFO 1 at its moved depth of 0.25, LFO
            // 2 at its full depth, still in the first half of its 1 Hz cycle.
            assert!((voice[Source::Lfo1 as usize] - 0.25).abs() < 1e-6, "{}", voice[Source::Lfo1 as usize]);
            assert_eq!(voice[Source::Lfo2 as usize], 1.0);
        }
    }

    /// The largest step a full-level sine at `key` makes while its level
    /// glides by the mod matrix across the whole of its range, with a note's
    /// own attack too: see [`click_limit`]. A level that jumped would step by
    /// up to [`FULL_SOURCE`] times the jump.
    #[allow(clippy::cast_possible_truncation)]
    fn glide_limit(key: i16) -> f32 {
        click_limit(key) + FULL_SOURCE / (MOD_GLIDE_SECONDS * SR as f32)
    }

    /// The matrix glides, so neither a square LFO's edges nor a slot whose
    /// destination is switched on and off under a held note click.
    #[test]
    fn modulation_glides_rather_than_clicks() {
        let key = 45;
        // A 20 Hz square takes Osc A from a quarter to three quarters of
        // its level and back.
        let params = full_level();
        params.osc_a_level.set_value(0.5);
        params.lfo1_shape.set_value(LfoShape::Square);
        params.lfo1_rate.set_value(20.0);
        route(&params, 1, ModSource::Lfo1, ModDestination::OscALevel, 0.25);
        let played = render(&params, SR, 512, &chord([key]), &[], 24_000);
        let steady = &played.out[0][2_400..];
        let windows: Vec<f32> = steady.chunks(600).map(|w| w.iter().fold(0.0f32, |m, s| m.max(s.abs()))).collect();
        let (low, high) = windows.iter().fold((f32::INFINITY, 0.0f32), |(l, h), &w| (l.min(w), h.max(w)));
        assert!((high / FULL_SOURCE - 0.75).abs() < 0.05, "the square's top: {high}");
        assert!((low / FULL_SOURCE - 0.25).abs() < 0.05, "the square's bottom: {low}");
        let step = max_step(&played.out[0]);
        assert!(step <= glide_limit(key), "a square edge clicks: {step}, past {}", glide_limit(key));

        // Macro 1 takes Osc A to half its level through a slot whose
        // destination comes and goes every 1,024 samples.
        let params = full_level();
        params.macro_1.set_value(1.0);
        route(&params, 7, ModSource::Macro1, ModDestination::None, -0.5);
        let destination = params.mod_slots()[6].1;
        let played = render_changing(&params, SR, 64, &chord([key]), &[], 24_000, |at| {
            destination.set_value(if at / 1_024 % 2 == 1 { ModDestination::OscALevel } else { ModDestination::None });
        });
        let steady = &played.out[0][4_800..];
        let quietest = steady.chunks(512).map(|w| w.iter().fold(0.0f32, |m, s| m.max(s.abs()))).fold(1.0, f32::min);
        assert!((quietest / FULL_SOURCE - 0.5).abs() < 0.05, "the slot never took effect: {quietest}");
        let step = max_step(&played.out[0]);
        assert!(step <= glide_limit(key), "switching the slot clicks: {step}, past {}", glide_limit(key));
    }

    /// Each destination is its parameter's, moved along its parameter's own
    /// range, as the host's knob moves it.
    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn each_destination_moves_its_parameter_along_its_range() {
        let params = StratumParams::default();
        let infos = params.param_infos();
        let mut ids: Vec<u32> = TARGETS.iter().map(|target| target.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), DESTINATIONS, "two destinations move one parameter");
        for (d, target) in TARGETS.iter().enumerate() {
            let name = ModDestination::at(d).name();
            let info = infos.iter().find(|info| info.id == target.id).expect("a parameter");
            assert_eq!(info.name, name, "destination {d}");
            for share in [0.0, 0.1, 0.37, 0.5, 0.8, 1.0] {
                let plain = info.range.denormalize(share);
                let engine = plain as f32 * target.scale;
                let got = f64::from(target.taper.normalize(engine));
                assert!((got - share).abs() < 1e-4, "{name} at {share}: {got}");
                let back = f64::from(target.taper.denormalize(share as f32) / target.scale);
                assert!((back - plain).abs() <= plain.abs() * 1e-4 + 1e-4, "{name} at {share}: {back}, not {plain}");
            }
        }
    }

    /// Every destination, moved all the way either way by fast and slow,
    /// voice and shared sources, in both oscillator modes, plays finite and
    /// bounded, and the same in blocks of 64 as of 512.
    #[test]
    fn every_destination_stays_finite_bounded_and_independent_of_block_size() {
        let notes = [
            NoteEvent::on(0, 1, 40, 1.0),
            NoteEvent::on(500, 2, 64, 0.3),
            NoteEvent::on(900, 3, 88, 0.8),
            NoteEvent::off(5_000, 1, 40, 0.0),
            NoteEvent::off(6_000, 3, 88, 0.0),
        ];
        let sources = [ModSource::Lfo1, ModSource::Env2, ModSource::Random, ModSource::Key, ModSource::Macro1];
        for granular in [false, true] {
            for first in (0..DESTINATIONS).step_by(16) {
                let params = every_source(TableChoice::StruckBell, 0.5);
                params.filt1_resonance.set_value(0.9);
                params.filt2_on.set_value(true);
                params.osc_a_warp_mode.set_value(WarpMode::Spectral);
                params.osc_b_warp_mode.set_value(WarpMode::Fm);
                params.osc_b_unison.set_value(4);
                params.lfo1_shape.set_value(LfoShape::Square);
                params.lfo1_rate.set_value(13.0);
                params.macro_1.set_value(1.0);
                params.env2_attack.set_value(0.05);
                if granular {
                    params.gran_a_mode.set_value(OscMode::Granular);
                    params.gran_b_mode.set_value(OscMode::Granular);
                }
                for (n, d) in (first..DESTINATIONS.min(first + 16)).enumerate() {
                    let amount = if n % 2 == 0 { 1.0 } else { -1.0 };
                    route(&params, n + 1, sources[n % sources.len()], ModDestination::at(d), amount);
                }
                let what = format!("granular {granular}, destinations from {first}");
                let played = render(&params, SR, 64, &notes, &[], 12_000);
                assert_finite(&played.out, &what);
                assert!(peak(&played.out) > 0.0, "{what}: silent");
                // Resonance moved to its top may ring past full scale, but
                // nothing runs away.
                assert!(peak(&played.out) < 4.0 * FULL_MIX, "{what}: peak {}", peak(&played.out));
                let blocks = render(&params, SR, 512, &notes, &[], 12_000);
                assert!(blocks.out == played.out, "{what}: the block size changed the sound");
            }
        }
    }

    // ── The plain voice loop ───────────────────────────────────────

    /// Whether two renders are the same to the bit, ends and all.
    fn same_to_the_bit(a: &Rendered, b: &Rendered) -> bool {
        let bits = |r: &Rendered| -> Vec<Vec<u32>> {
            r.out.iter().map(|side| side.iter().map(|s| s.to_bits()).collect()).collect()
        };
        bits(a) == bits(b) && a.ends == b.ends
    }

    /// The plain voice loop, which plays most sounds (one wavetable copy in
    /// each slot, unwarped, the mod matrix moving nothing), plays each as
    /// the general loop does, to the bit: every factory preset, every source
    /// in each voice mode and through filter 2, and a patch whose warps,
    /// unison, filter 2, grains, position and a mod slot change as it plays,
    /// in and out of what the plain loop plays.
    #[test]
    fn the_plain_voice_loop_plays_as_the_general_one() {
        let notes = [
            NoteEvent::on(0, 1, 45, 1.0),
            NoteEvent::on(300, 2, 64, 0.7),
            NoteEvent::off(5_000, 1, 45, 0.0),
            NoteEvent::on(6_000, 3, 52, 0.9),
            NoteEvent::off(9_000, 2, 64, 0.0),
        ];
        let mut patches = Vec::new();
        for mode in [VoiceMode::Poly, VoiceMode::Mono, VoiceMode::Legato] {
            let params = every_source(TableChoice::VowelWalk, 0.5);
            params.filt1_cutoff.set_value(2_000.0);
            params.filt1_resonance.set_value(0.5);
            params.filt1_drive.set_value(0.5);
            params.voice_mode.set_value(mode);
            patches.push((format!("every source, {mode:?}"), params));
        }
        let parallel = every_source(TableChoice::VowelWalk, 0.5);
        parallel.filt2_on.set_value(true);
        parallel.filt2_routing.set_value(FilterRouting::Parallel);
        parallel.filt2_resonance.set_value(0.6);
        patches.push(("every source, filter 2 in parallel".to_string(), parallel));
        for preset in crate::presets::factory_presets() {
            let params = StratumParams::default();
            assert!(aura::apply_factory_preset(&params, preset), "{}", preset.key);
            patches.push((preset.key.to_string(), params));
        }
        for (what, params) in &patches {
            let plain = render_through(params, SR, 512, &notes, &[], 12_000, false, |_| {});
            let general = render_through(params, SR, 512, &notes, &[], 12_000, true, |_| {});
            assert!(peak(&plain.out) > 0.0, "{what} is silent");
            assert!(same_to_the_bit(&plain, &general), "{what}: the plain loop plays it differently");
        }

        let changing = |general_only: bool| {
            let params = every_source(TableChoice::VowelWalk, 0.5);
            render_through(&params, SR, 333, &notes, &[], 12_000, general_only, |at| {
                let spectral = (at / 2_000) % 3 == 1;
                params.osc_a_warp_mode.set_value(if spectral { WarpMode::Spectral } else { WarpMode::Off });
                params.osc_a_warp_amount.set_value(0.6);
                params.osc_b_warp_mode.set_value(if (at / 2_500) % 2 == 1 { WarpMode::Sync } else { WarpMode::Off });
                params.osc_b_warp_amount.set_value(0.4);
                params.osc_b_unison.set_value(if (at / 3_000) % 2 == 1 { 3 } else { 1 });
                params.filt2_on.set_value((at / 3_500) % 2 == 1);
                params.set_plain(200, if (at / 4_000) % 2 == 1 { 1.0 } else { 0.0 });
                params.osc_a_position.set_value(if (at / 1_000) % 2 == 1 { 0.9 } else { 0.1 });
                let moving = (at / 1_300) % 3 == 1;
                let destination = if moving { ModDestination::OscAPosition } else { ModDestination::None };
                route(&params, 1, ModSource::Lfo1, destination, 0.4);
            })
        };
        let plain = changing(false);
        assert!(peak(&plain.out) > 0.0);
        assert!(same_to_the_bit(&plain, &changing(true)), "changing as it plays, the plain loop plays differently");

        // LFO 1 and Macro 1 routed, to a voice's settings and to LFO 1's
        // own rate, and now and then not, while LFO 1's depth and phase and
        // Macro 1 move: read a block at a time while nothing routes from
        // them, they play as read every sample.
        let routed = |general_only: bool| {
            let params = every_source(TableChoice::VowelWalk, 0.5);
            params.lfo1_rate.set_value(9.0);
            params.lfo1_shape.set_value(LfoShape::Triangle);
            render_through(&params, SR, 333, &notes, &[], 12_000, general_only, |at| {
                let step = (at / 700) % 4;
                params.macro_1.set_value([0.0, 0.4, 1.0, 0.7][step]);
                params.lfo1_depth.set_value([0.9, 0.3, 0.6, 0.1][step]);
                params.lfo1_phase.set_value([0.0, 90.0, 300.0, 170.0][step]);
                let on = (at / 1_700) % 3 != 1;
                let to = |destination: ModDestination| if on { destination } else { ModDestination::None };
                route(&params, 1, ModSource::Lfo1, to(ModDestination::Filter1Cutoff), 0.5);
                route(&params, 2, ModSource::Macro1, to(ModDestination::OscAPosition), 0.6);
                route(&params, 3, ModSource::Macro1, to(ModDestination::Lfo1Rate), -0.4);
                route(&params, 4, ModSource::Lfo1, to(ModDestination::Lfo1Depth), 0.3);
            })
        };
        let plain = routed(false);
        assert!(peak(&plain.out) > 0.0);
        assert!(same_to_the_bit(&plain, &routed(true)), "LFO 1 and Macro 1 routed as they move play differently");
    }

    /// The grain clouds play whole patches as they did before their pools
    /// were laid out field by field, to the bit: both slots granular, one
    /// from its table and the other from a loaded sample, and the other way
    /// round; with every window, long and short grains, sparse and dense,
    /// sprayed, sprayed across the frames, transposed, scattered and frozen;
    /// in unison, in each voice mode; and with the windows, freeze, sizes,
    /// pitch, a slot's source and mode, a table and unison changing as they
    /// play.
    #[test]
    fn grains_play_whole_patches_to_the_bit_as_before() {
        let mut white = Noise::seeded(9);
        let noise: Vec<f32> = (0..9_000).map(|_| white.sample()).collect();
        let noise = wav(Store::F32, 44_100, &mono(&noise));
        let notes = [
            NoteEvent::on(0, 1, 45, 1.0),
            NoteEvent::on(300, 2, 64, 0.7),
            NoteEvent::off(5_000, 1, 45, 0.0),
            NoteEvent::on(6_000, 3, 52, 0.9),
            NoteEvent::off(9_000, 2, 64, 0.0),
        ];
        // Window, size, density, position, spray, frame spray, pitch,
        // scatter and freeze.
        let looks = [
            [0.0, 500.0, 200.0, 0.5, 0.5, 0.5, 0.0, 50.0, 0.0],
            [1.0, 40.0, 120.0, 0.2, 1.0, 0.0, 12.0, 0.0, 0.0],
            [2.0, 150.0, 30.0, 0.9, 0.0, 1.0, -7.0, 600.0, 1.0],
            [3.0, 5.0, 200.0, 0.0, 0.3, 0.7, 24.0, 1_200.0, 0.0],
        ];
        let ids = [280, 210, 220, 230, 240, 250, 260, 270, 290];
        let modes = [VoiceMode::Poly, VoiceMode::Mono, VoiceMode::Legato, VoiceMode::Poly];
        let tables = [TableChoice::VowelWalk, TableChoice::NarrowingPulse];
        for n in 0..looks.len() {
            for a_from_sample in [false, true] {
                let params = every_source(tables[n % 2], 0.5);
                for slot in 0..2 {
                    params.samples.load_bytes(slot, &noise, "noise.wav".into()).expect("a sample");
                }
                for (k, (_, _, offset)) in SLOTS.into_iter().enumerate() {
                    for (id, value) in ids.into_iter().zip(looks[(n + k) % looks.len()]) {
                        params.set_plain(id + offset, value);
                    }
                    params.set_plain(200 + offset, 1.0);
                    let from_sample = a_from_sample == (k == 0);
                    params.set_plain(201 + offset, if from_sample { 1.0 } else { 0.0 });
                }
                params.osc_a_unison.set_value([1, 4, 8, 2][n]);
                params.osc_b_unison.set_value([3, 1, 6, 8][n]);
                params.voice_mode.set_value(modes[n]);
                let what = format!("look {n}, {:?}, Osc A from a sample: {a_from_sample}", modes[n]);
                let now = render(&params, SR, 512, &notes, &[], 10_000);
                let before = crate::granular::play_as_before(|| render(&params, SR, 512, &notes, &[], 10_000));
                assert!(peak(&now.out) > 0.0, "{what} is silent");
                assert!(same_to_the_bit(&now, &before), "{what}: the grains play differently");
            }
        }

        let changing = || {
            let params = every_source(TableChoice::VowelWalk, 0.5);
            params.samples.load_bytes(1, &noise, "noise.wav".into()).expect("a sample");
            let settings = [(200, 1.0), (210, 300.0), (220, 150.0), (240, 0.4), (250, 0.6), (270, 80.0)];
            for (id, value) in settings {
                for (_, _, offset) in SLOTS {
                    params.set_plain(id + offset, value);
                }
            }
            params.voice_mode.set_value(VoiceMode::Legato);
            render_changing(&params, SR, 333, &notes, &[], 12_000, |at| {
                for (k, (_, _, offset)) in SLOTS.into_iter().enumerate() {
                    params.set_plain(280 + offset, [0.0, 1.0, 2.0, 3.0][(at / 1_000 + k) % 4]);
                }
                params.set_plain(290, if (at / 1_500) % 2 == 1 { 1.0 } else { 0.0 });
                params.set_plain(210, [500.0, 60.0, 5.0][(at / 1_700) % 3]);
                params.set_plain(265, [0.0, 7.0, -12.0][(at / 1_900) % 3]);
                params.set_plain(206, if (at / 2_000) % 2 == 1 { 1.0 } else { 0.0 });
                params.set_plain(200, if (at / 2_500) % 3 == 2 { 0.0 } else { 1.0 });
                let table = if (at / 3_000) % 2 == 1 { TableChoice::NarrowingPulse } else { TableChoice::VowelWalk };
                params.osc_a_table.set_value(table);
                params.osc_b_unison.set_value(if (at / 3_500) % 2 == 1 { 5 } else { 1 });
            })
        };
        let now = changing();
        assert!(peak(&now.out) > 0.0);
        let before = crate::granular::play_as_before(changing);
        assert!(same_to_the_bit(&now, &before), "changing as they play, the grains play differently");
    }

    // ── Effects ────────────────────────────────────────────────────

    /// Every source through filter 1, for the effects to play on.
    fn effects_patch() -> StratumParams {
        let params = every_source(TableChoice::VowelWalk, 0.4);
        params.filt1_cutoff.set_value(3_000.0);
        params.filt1_resonance.set_value(0.3);
        params
    }

    /// Notes coming and going, for the effects to play on.
    fn effects_notes() -> [NoteEvent; 3] {
        [NoteEvent::on(1_024, 1, 45, 1.0), NoteEvent::on(3_000, 2, 76, 0.8), NoteEvent::off(9_000, 1, 45, 0.0)]
    }

    /// [`effects_patch`] with both effects set well away from their
    /// defaults, but off.
    fn effects_set_but_off() -> StratumParams {
        let params = effects_patch();
        params.reverb_size.set_value(0.9);
        params.reverb_decay.set_value(8.0);
        params.reverb_tone.set_value(-0.6);
        params.reverb_mix.set_value(0.7);
        params.delay_time.set_value(120.0);
        params.delay_feedback.set_value(0.8);
        params.delay_tone.set_value(0.5);
        params.delay_mix.set_value(0.6);
        params
    }

    /// Both effects start off, with Mix at 0. Off, whatever they are set
    /// to, they change nothing; on at Mix 0, they run and the voices still
    /// come through to the bit; switched on and off again before the notes,
    /// they change nothing. With the tests above, which pin the sound, every
    /// earlier sound stays as it was.
    #[test]
    fn the_effects_start_off_and_off_or_at_mix_0_change_nothing() {
        let fresh = StratumParams::default();
        assert!(!fresh.reverb_on.value() && !fresh.delay_on.value());
        assert_eq!((fresh.reverb_mix.value(), fresh.delay_mix.value()), (0.0, 0.0));
        let notes = effects_notes();
        let plain = render(&effects_patch(), SR, 512, &notes, &[], 16_000);
        assert!(peak(&plain.out) > 0.0);

        let off = effects_set_but_off();
        assert!(same_to_the_bit(&render(&off, SR, 512, &notes, &[], 16_000), &plain), "set, but off");

        let at_mix_0 = effects_set_but_off();
        at_mix_0.reverb_on.set_value(true);
        at_mix_0.delay_on.set_value(true);
        at_mix_0.reverb_mix.set_value(0.0);
        at_mix_0.delay_mix.set_value(0.0);
        assert!(same_to_the_bit(&render(&at_mix_0, SR, 512, &notes, &[], 16_000), &plain), "on, at Mix 0");

        let switched = effects_set_but_off();
        switched.reverb_on.set_value(true);
        switched.delay_on.set_value(true);
        let played = render_changing(&switched, SR, 512, &notes, &[], 16_000, |at| {
            if at == 512 {
                switched.reverb_on.set_value(false);
                switched.delay_on.set_value(false);
            }
        });
        assert!(played.out == plain.out, "on, then off before the notes");
        assert!(played.ends == plain.ends, "the ends moved");
    }

    /// A project saved before the effects holds none of their parameters.
    /// It loads with both off and at their defaults, and plays as its own
    /// settings do.
    #[test]
    fn a_project_saved_before_the_effects_loads_with_them_off() {
        let saved: [(u32, f64); 5] = [(100, 9.0), (110, 0.4), (170, 0.5), (300, 1_234.0), (1000, 0.3)];
        // AURA's oldest state format: how many, then each ID and value.
        let mut state = 5u32.to_le_bytes().to_vec();
        for (id, value) in saved {
            state.extend(id.to_le_bytes());
            state.extend(value.to_le_bytes());
        }
        let loaded = StratumParams::default();
        assert!(decode_state(&loaded, &state));
        let defaults = [(960, 0.5), (961, 2.0), (962, 0.0), (963, 0.0), (964, 0.0)]
            .into_iter()
            .chain([(970, 375.0), (971, 0.35), (972, 0.0), (973, 0.0), (974, 0.0)]);
        for (id, default) in defaults {
            assert_eq!(loaded.get_plain(id), Some(default), "param {id}");
        }
        assert!(!loaded.reverb_on.value() && !loaded.delay_on.value());

        let by_hand = StratumParams::default();
        for (id, value) in saved {
            by_hand.set_plain(id, value);
        }
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(9_000, 1, 57, 0.0)];
        let played = render(&loaded, SR, 512, &notes, &[], 16_000);
        assert!(peak(&played.out) > 0.0);
        assert!(same_to_the_bit(&render(&by_hand, SR, 512, &notes, &[], 16_000), &played));
    }

    /// The delay at Mix 1 (all repeats) and Tone 0 plays the voices again,
    /// Time later, and each repeat again Feedback times as loud, Time after
    /// the one before. Before the first repeat there is silence.
    #[test]
    fn the_delay_plays_the_voices_again_time_later() {
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(2_000, 1, 57, 0.0)];
        let dry = render(&full_level(), SR, 512, &notes, &[], 16_000);
        assert!(peak(&dry.out) > 0.5 * FULL_SOURCE);
        for feedback in [0.0, 0.5] {
            let params = full_level();
            params.delay_on.set_value(true);
            params.delay_mix.set_value(1.0);
            params.delay_feedback.set_value(feedback);
            // 6,000 samples at 48 kHz: more than the note and its release.
            params.delay_time.set_value(125.0);
            let wet = render(&params, SR, 512, &notes, &[], 16_000);
            #[allow(clippy::cast_possible_truncation)]
            let second = feedback as f32;
            for (side, (wet, dry)) in wet.out.iter().zip(&dry.out).enumerate() {
                assert!(wet[..6_000].iter().all(|&s| s == 0.0), "side {side}: something before the first repeat");
                for (n, &d) in dry[..6_000].iter().enumerate() {
                    let (first, again) = (wet[6_000 + n], wet.get(12_000 + n).copied().unwrap_or(second * d));
                    // Rounding grows with the output gain, as the samples do.
                    let within = 1e-5 * FULL_MIX;
                    assert!((first - d).abs() < within, "feedback {feedback}, side {side}: {first} for {d} at {n}");
                    assert!((again - second * d).abs() < within, "feedback {feedback}, side {side}: {again} at {n}");
                }
            }
        }
    }

    /// The reverb rings on after the note: still sounding long after the
    /// note and its release have ended, and much more at a longer Decay.
    #[test]
    fn the_reverb_rings_on_after_the_note() {
        let notes = [NoteEvent::on(0, 1, 57, 1.0), NoteEvent::off(4_800, 1, 57, 0.0)];
        let dry = render(&full_level(), SR, 512, &notes, &[], 48_000);
        assert_eq!(rms(&dry.out[0][30_000..]), 0.0, "the voice alone rings on");
        let late = |decay: f64| {
            let params = full_level();
            params.reverb_on.set_value(true);
            params.reverb_mix.set_value(0.5);
            params.reverb_decay.set_value(decay);
            let played = render(&params, SR, 512, &notes, &[], 48_000);
            assert_finite(&played.out, &format!("decay {decay}"));
            // From half a second after the note's release has ended.
            [rms(&played.out[0][30_000..]), rms(&played.out[1][30_000..])]
        };
        let (short, long) = (late(0.5), late(6.0));
        for (side, (long, short)) in long.into_iter().zip(short).enumerate() {
            assert!(short > 0.0, "side {side}: the shortest reverb has ended already");
            assert!(long > 10.0 * short, "side {side}: {long} at Decay 6 s, {short} at 0.5 s");
        }
        // A mono note comes out of the reverb different on each side.
        let params = full_level();
        params.reverb_on.set_value(true);
        params.reverb_mix.set_value(1.0);
        let played = render(&params, SR, 512, &notes, &[], 24_000);
        assert!(played.out[0] != played.out[1], "the reverb is the same on both sides");
    }

    /// The host is told the effects' tail on top of the release: the
    /// delay's repeats, then the reverb's ring, while either runs, and the
    /// release alone once both are off.
    #[test]
    fn the_tail_takes_in_the_effects() {
        let params = full_level();
        params.amp_release.set_value(1.5);
        params.reverb_on.set_value(true);
        params.reverb_decay.set_value(2.0);
        params.delay_on.set_value(true);
        params.delay_time.set_value(500.0);
        params.delay_feedback.set_value(0.0);
        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(&params, SR);
        process_block(&mut state, &params, SR, &NoteBuffer::new(), &UmpBuffer::new(), 64);
        // 1.5 s of release, then one repeat 0.5 s on, then four RT60s of
        // reverb and a second's margin.
        assert_eq!(Stratum::tail_length(&state), 72_000 + 24_000 + 432_000, "with both on");
        params.delay_on.set_value(false);
        params.reverb_on.set_value(false);
        for _ in 0..20 {
            process_block(&mut state, &params, SR, &NoteBuffer::new(), &UmpBuffer::new(), 64);
        }
        assert_eq!(Stratum::tail_length(&state), 72_000, "with both off");
    }

    /// Switching either effect on or off under a held note, at Mix 1, and
    /// on again from silence, fades it in and out, what goes in as well as
    /// what comes out: no click. Each step stays within half as much again
    /// as the largest the same note makes with the effect held on or held
    /// off throughout. Without the fades, the dry note would drop out or
    /// come back in one step, and the delay's first repeat would start in
    /// one, each up to a full source, many times that.
    #[test]
    fn switching_the_effects_on_and_off_does_not_click() {
        let notes = chord([45]);
        for which in ["delay", "reverb", "both"] {
            let patch = |on: bool| {
                let params = full_level();
                params.delay_mix.set_value(1.0);
                params.delay_time.set_value(80.0);
                params.delay_feedback.set_value(0.6);
                params.reverb_mix.set_value(1.0);
                params.delay_on.set_value(on && which != "reverb");
                params.reverb_on.set_value(on && which != "delay");
                params
            };
            let largest = |played: &Rendered| played.out.iter().map(|side| max_step(side)).fold(0.0f32, f32::max);
            let held = [true, false].map(|on| largest(&render(&patch(on), SR, 512, &notes, &[], 48_000)));
            let limit = 1.5 * held[0].max(held[1]);
            let params = patch(false);
            let switch = |on: bool| {
                params.delay_on.set_value(on && which != "reverb");
                params.reverb_on.set_value(on && which != "delay");
            };
            let played = render_changing(&params, SR, 512, &notes, &[], 48_000, |at| match at {
                9_728 | 38_400 => switch(true),
                28_672 => switch(false),
                _ => {}
            });
            assert_finite(&played.out, which);
            let step = largest(&played);
            assert!(step < limit, "{which}: a step of {step}, past {limit}");
        }
    }

    /// The effects play the same whatever the block size, at every sample
    /// rate, with their switches and settings changing as they play.
    #[test]
    fn the_effects_sound_the_same_at_every_block_size() {
        let mut notes = effects_notes().to_vec();
        notes.push(NoteEvent::on(10_000, 3, 52, 0.9));
        for sr in SAMPLE_RATES {
            let render_at = |block: usize| {
                let params = effects_patch();
                params.reverb_on.set_value(true);
                params.reverb_mix.set_value(0.5);
                params.reverb_size.set_value(0.3);
                params.reverb_decay.set_value(1.5);
                params.reverb_tone.set_value(0.4);
                params.delay_on.set_value(true);
                params.delay_mix.set_value(0.4);
                params.delay_time.set_value(80.0);
                params.delay_feedback.set_value(0.6);
                params.delay_tone.set_value(-0.5);
                // At a block start every block size shares: the delay off,
                // the reverb's size and the delay's time moving.
                render_changing(&params, sr, block, &notes, &[], 16_384, |at| {
                    if at == 8_192 {
                        params.delay_on.set_value(false);
                        params.reverb_size.set_value(0.8);
                        params.delay_time.set_value(300.0);
                        params.reverb_tone.set_value(-0.4);
                    }
                })
            };
            let first = render_at(1);
            assert_finite(&first.out, &format!("sr={sr}"));
            assert!(peak(&first.out) > 0.0);
            for block in [64, 512, 4_096] {
                let other = render_at(block);
                assert!(first.out == other.out, "sr={sr}: block {block} sounds different from block 1");
                assert!(first.ends == other.ends, "sr={sr}: block {block} ends notes differently");
            }
        }
    }

    // ── Real-time safety ───────────────────────────────────────────

    /// Neither `process` (starting, stealing, releasing and choking notes,
    /// CLAP and MIDI, more than the pool holds, while every parameter changes,
    /// the filter's type, filter 2's on and routing, both slots' modes, both
    /// warp modes, both unison counts and every mod slot among them, the
    /// delay and the reverb switched on and off with their settings moving,
    /// and taking in newly loaded samples) nor `reset` allocates. The event
    /// lists have room reserved, as AURA's CLAP wrapper does.
    #[test]
    fn process_and_reset_do_not_allocate() {
        let block = 512;
        let params = StratumParams::default();
        params.set_sample_rate(SR);
        let mut state = Stratum::init(&params, SR);
        let config = AudioConfig::new(SR, block).with_channels(0, 2);
        Stratum::reset(&mut state, &params, &config);

        let inputs: [&[f32]; 0] = [];
        let mut out = vec![vec![0.0f32; block]; 2];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&inputs, &mut out_refs, block);
        let mut ctx = ProcessContext::new(SR, block);
        ctx.notes_out.reserve(256);

        let mut id = 0;
        for i in 0..24u8 {
            ctx.clear_events();
            for k in 0..20u8 {
                let at = u32::from(k) * 20;
                ctx.notes.push(NoteEvent::on(at, id, 30 + i16::from(k), 1.0));
                if k % 3 == 0 {
                    ctx.notes.push(NoteEvent::off(at + 5, id, 30 + i16::from(k), 0.0));
                }
                ctx.ump.push(at, Ump::from_midi1(MidiMessage::note_on(0, 90 + k, 100)));
                id += 1;
            }
            let last = match i % 4 {
                0 => MidiMessage::control_change(0, 120, 0),
                1 => MidiMessage::control_change(0, 123, 0),
                _ => MidiMessage::note_off(0, 90, 0),
            };
            ctx.ump.push(500, Ump::from_midi1(last));
            // The mod wheel and aftertouch moving, and now and then reset.
            ctx.ump.push(100, Ump::from_midi1(MidiMessage::control_change(0, 1, i * 5)));
            ctx.ump.push(200, Ump::from_midi1(MidiMessage::channel_pressure(0, 127 - i * 5)));
            if i % 5 == 0 {
                ctx.ump.push(300, Ump::from_midi1(MidiMessage::control_change(0, 121, 0)));
            }
            // Every LFO shape in turn on each LFO.
            params.lfo1_shape.set_index(u32::from(i) % 6);
            params.lfo2_shape.set_index(u32::from(i + 2) % 6);
            params.lfo3_shape.set_index(u32::from(i + 4) % 6);
            params.osc_a_table.set_index(u32::from(i) % 16);
            params.osc_b_table.set_index(u32::from(i + 5) % 16);
            params.filt1_type.set_index(u32::from(i) % 4);
            params.filt1_cutoff.set_value(if i % 2 == 0 { 200.0 } else { 12_000.0 });
            // Every warp mode in turn on each oscillator, Spectral too.
            params.osc_a_warp_mode.set_index(u32::from(i) % 7);
            params.osc_b_warp_mode.set_index(u32::from(i + 3) % 7);
            // Every unison count in turn on each oscillator.
            params.osc_a_unison.set_value(i64::from(i % 8) + 1);
            params.osc_b_unison.set_value(i64::from((i + 3) % 8) + 1);
            // Poly, Mono and Legato in turn, each changed into with notes
            // held.
            params.voice_mode.set_index(u32::from(i) % 3);
            // Filter 2 off, in series and in parallel in turn, each changed
            // into with notes held.
            params.filt2_on.set_value(i % 3 != 0);
            params.filt2_routing.set_index(u32::from(i / 3) % 2);
            params.filt2_cutoff.set_value(if i % 2 == 0 { 12_000.0 } else { 200.0 });
            // The delay and the reverb each on, off, and on again from
            // silence, in turns of their own, their times and sizes moving
            // from one end to the other.
            params.delay_on.set_value(i % 3 != 1);
            params.reverb_on.set_value(i % 4 != 2);
            params.delay_time.set_value(if i % 2 == 0 { 15.0 } else { 990.0 });
            params.reverb_decay.set_value(if i % 2 == 0 { 0.3 } else { 12.0 });
            // One slot granular in each block, the other a wavetable, and the
            // grains' settings from one end of their ranges to the other.
            params.gran_a_mode.set_index(u32::from(i) % 2);
            params.gran_b_mode.set_index(u32::from(i + 1) % 2);
            params.gran_a_window.set_index(u32::from(i) % 4);
            params.gran_b_window.set_index(u32::from(i + 1) % 4);
            params.gran_a_freeze.set_value(i % 3 == 0);
            params.gran_b_freeze.set_value(i % 3 == 1);
            // A sample loaded into one slot or the other every third block,
            // for the next block to take, and the slots' grains reading their
            // samples or their tables in turn.
            if i % 3 == 0 {
                let wav = sine_wav(240.0 + 80.0 * f64::from(i), 4_800);
                params.samples.load_bytes(usize::from(i / 3 % 2), &wav, "loop.wav".into()).expect("a sample");
            }
            params.gran_a_source.set_index(u32::from(i / 2) % 2);
            params.gran_b_source.set_index(u32::from(i / 2 + 1) % 2);
            // A table imported into one slot or the other every fourth
            // block, for the next block to take and fade to, and the slots
            // playing their imported tables or their factory ones in turn.
            if i % 4 == 1 {
                let slot = usize::from(i / 4 % 2);
                let frames = [1, 2 + usize::from(i), 5];
                let file = table_import::make::harmonics_wav(&frames, 0.8);
                params.load_table_bytes(slot, &file, Path::new("loop.wav")).expect("a table");
            }
            params.osc_a_table_source.set_index(u32::from(i / 2) % 2);
            params.osc_b_table_source.set_index(u32::from(i / 2 + 1) % 2);
            // Every mod slot routing a source in turn to a destination in
            // turn, every source and destination among them, and each slot
            // now and then empty.
            for (n, (source, destination, amount)) in params.mod_slots().into_iter().enumerate() {
                let n = u32::try_from(n).expect("a slot") + u32::from(i);
                source.set_index(n % 16);
                destination.set_index((3 * n) % 47);
                amount.set_value(if n % 2 == 0 { 0.7 } else { -0.4 });
            }
            let ends = [(210, 5.0, 500.0), (220, 1.0, 200.0), (230, 0.0, 1.0), (240, 0.0, 1.0), (250, 1.0, 0.0)];
            let more = [(260, -24.0, 24.0), (270, 1_200.0, 0.0)];
            for (id, low, high) in ends.into_iter().chain(more) {
                for (_, _, offset) in SLOTS {
                    params.set_plain(id + offset, if i % 2 == 0 { low } else { high });
                }
            }
            for param in [
                &params.osc_a_position,
                &params.osc_a_warp_amount,
                &params.osc_a_level,
                &params.osc_b_position,
                &params.osc_b_warp_amount,
                &params.osc_b_level,
                &params.filt1_resonance,
                &params.filt1_drive,
                &params.filt2_resonance,
                &params.filt2_drive,
                &params.sub_level,
                &params.noise_level,
                &params.amp_attack,
                &params.amp_decay,
                &params.amp_sustain,
                &params.amp_release,
                &params.env2_attack,
                &params.env2_decay,
                &params.env2_sustain,
                &params.env2_release,
                &params.env3_attack,
                &params.env3_decay,
                &params.env3_sustain,
                &params.env3_release,
                &params.lfo1_rate,
                &params.lfo1_depth,
                &params.lfo1_phase,
                &params.lfo2_rate,
                &params.lfo2_depth,
                &params.lfo2_phase,
                &params.lfo3_rate,
                &params.lfo3_depth,
                &params.lfo3_phase,
                &params.macro_1,
                &params.macro_2,
                &params.macro_3,
                &params.macro_4,
                &params.reverb_size,
                &params.reverb_tone,
                &params.reverb_mix,
                &params.delay_feedback,
                &params.delay_tone,
                &params.delay_mix,
                &params.level,
            ] {
                param.set_value(if i % 2 == 0 { 0.2 } else { 0.9 });
            }

            let (_, allocations) = count_allocations(|| Stratum::process(&mut state, &params, &mut buffer, &mut ctx));
            assert_eq!(allocations, 0, "block {i}: process allocated");
            assert!(!ctx.notes_out.is_empty(), "block {i}: no voice was stolen, so the test proves little");
        }
        let ((), allocations) = count_allocations(|| Stratum::reset(&mut state, &params, &config));
        assert_eq!(allocations, 0, "reset allocated");
    }

    // ── CPU ────────────────────────────────────────────────────────

    /// A CPU budget: sixteen voices, each playing every source through
    /// filter 1 with resonance and drive, at 48 kHz, in a release build, take
    /// at most `budget`, a share of one core, in percent. CI's shared runners
    /// vary from run to run, so a timing test fails only past `fails_past`.
    struct CpuBudget {
        budget: f64,
        fails_past: f64,
    }

    /// The budget with both oscillator slots wavetables.
    const CPU_BUDGET: CpuBudget = CpuBudget { budget: 10.0, fails_past: 30.0 };
    /// The budget with both slots granular at their most grains: 32 a note
    /// in each slot, 1024 grains in all. Earlier CI runs measured 47 to 71 %
    /// on Linux and 50 to 57 % on macOS; later runs (Dec 2026) measured 70 to
    /// 98 %. It fails past a whole core: more than that cannot play in real
    /// time.
    const GRANULAR_CPU_BUDGET: CpuBudget = CpuBudget { budget: 75.0, fails_past: 100.0 };
    /// The budget for the worst unison patch: both slots wavetables at eight
    /// unison copies, so each voice reads its tables sixteen times a sample
    /// and filters each side. A patch that heavy may take more CPU; CI
    /// measured 22 to 31 %.
    const UNISON_CPU_BUDGET: CpuBudget = CpuBudget { budget: 40.0, fails_past: 60.0 };
    /// The budget for a heavy, fully routed mod-matrix patch: the wavetable
    /// patch with all 16 mod slots routed, most from sources that move every
    /// sample, so each voice works out its own positions, warps and filter
    /// coefficients. A patch that heavy may take more CPU, as Paul approved;
    /// CI measured 16 to 26 %.
    const MOD_MATRIX_CPU_BUDGET: CpuBudget = CpuBudget { budget: 40.0, fails_past: 60.0 };
    /// The budget for both slots granular at their most grains and at eight
    /// unison copies. Grains ignore the unison, so it costs about what plain
    /// granular does: in the same Dec 2026 CI runs it measured 72 to 98 %,
    /// and plain granular 70 to 98 %. This heavy patch is a regression guard
    /// timed on shared, noisy CI runners: a whole core is the budget, and its
    /// fail line of 150 % leaves room for slow macOS runners. It is not a
    /// real-time guarantee; the rule that more than a whole core cannot play
    /// in real time is the normal granular budget's.
    const GRANULAR_UNISON_CPU_BUDGET: CpuBudget = CpuBudget { budget: 100.0, fails_past: 150.0 };

    /// Blocks of the timing tests, and how many are timed: about 2 s at 48 kHz.
    const CPU_BLOCK: usize = 512;
    const CPU_BLOCKS: usize = 188;

    /// Sixteen voices of `params`, keys 48 to 63, timed at [`SR`] for
    /// [`CPU_BLOCKS`] blocks after `warm_up` blocks more: the share of one
    /// core they take, in percent, from the fastest of a few runs, as the
    /// others lost time to something else. Unoptimised, one run is plenty.
    fn cpu_percent(params: &StratumParams, warm_up: usize) -> f64 {
        cpu_percent_changing(params, warm_up, |_| {})
    }

    /// [`cpu_percent`], with `change` called before each block with how many
    /// blocks have been played in that run, to change `params` as it plays.
    #[allow(clippy::cast_precision_loss)]
    fn cpu_percent_changing(params: &StratumParams, warm_up: usize, mut change: impl FnMut(usize)) -> f64 {
        use std::time::Instant;

        params.set_sample_rate(SR);
        params.snap_smoothers();
        let mut state = Stratum::init(params, SR);
        let config = AudioConfig::new(SR, CPU_BLOCK).with_channels(0, 2);
        let inputs: [&[f32]; 0] = [];
        let mut out = vec![vec![0.0f32; CPU_BLOCK]; 2];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&inputs, &mut out_refs, CPU_BLOCK);
        let mut ctx = ProcessContext::new(SR, CPU_BLOCK);
        ctx.notes_out.reserve(256);

        let mut fastest = f64::INFINITY;
        let runs = if cfg!(debug_assertions) { 1 } else { 5 };
        for _ in 0..runs {
            Stratum::reset(&mut state, params, &config);
            ctx.clear_events();
            for (id, key) in (0..16).zip(48..64) {
                ctx.notes.push(NoteEvent::on(0, id, key, 1.0));
            }
            for block in 0..warm_up {
                change(block);
                let _ = Stratum::process(&mut state, params, &mut buffer, &mut ctx);
                ctx.clear_events();
            }
            let start = Instant::now();
            for block in warm_up..warm_up + CPU_BLOCKS {
                change(block);
                let _ = Stratum::process(&mut state, params, &mut buffer, &mut ctx);
                ctx.clear_events();
            }
            fastest = fastest.min(start.elapsed().as_secs_f64());
        }
        assert!(buffer.output(0).iter().any(|&s| s != 0.0), "the voices were silent");
        100.0 * fastest / ((CPU_BLOCKS * CPU_BLOCK) as f64 / SR)
    }

    /// Prints `percent`, the share of one core `what` takes, to CI's log, and
    /// in a release build fails past `limit`'s `fails_past`.
    fn report_cpu(what: &str, percent: f64, limit: &CpuBudget) {
        use std::io::Write;

        let CpuBudget { budget, fails_past } = *limit;
        let optimised = !cfg!(debug_assertions);
        let verdict = match (optimised, percent <= budget) {
            (false, _) => "",
            (true, true) => ": within the budget",
            (true, false) => ": OVER the budget",
        };
        // Straight to stderr, past the test harness, so the CI log has it.
        let _ = writeln!(
            std::io::stderr(),
            "CPU: {what}, at {SR} Hz in blocks of {CPU_BLOCK}: {percent:.2} % of one core, {} build{verdict} \
             (budget {budget} % in a release build; that run fails past {fails_past} %)",
            if optimised { "release" } else { "debug" }
        );
        if optimised {
            assert!(percent < fails_past, "{percent:.2} % of one core, past {fails_past} % (budget {budget} %)");
        }
    }

    /// Times sixteen voices of everything and prints the share of one core
    /// they take to CI's log. `cargo test` builds without optimisation, so
    /// there it only reports; CI runs it again in a release build, where it
    /// fails past [`CPU_BUDGET`]'s limit.
    #[test]
    fn sixteen_voices_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        let percent = cpu_percent(&params, 0);
        report_cpu("16 voices of every source through filter 1", percent, &CPU_BUDGET);
    }

    /// The same with filter 2 on, in series after filter 1, with resonance
    /// and drive: timed against the wavetable budget, [`CPU_BUDGET`].
    #[test]
    fn sixteen_voices_through_both_filters_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        params.filt2_on.set_value(true);
        params.filt2_cutoff.set_value(1_500.0);
        params.filt2_resonance.set_value(0.5);
        params.filt2_drive.set_value(0.5);
        let percent = cpu_percent(&params, 0);
        report_cpu("16 voices of every source through filter 1 and filter 2 in series", percent, &CPU_BUDGET);
    }

    /// The same with both oscillators warped, Osc A by FM from Osc B and Osc
    /// B by Sync, each between whole-number ratios, so each reads two table
    /// levels and FM reads Osc B's wave as well: the dearest warps, timed
    /// against the wavetable budget, [`CPU_BUDGET`].
    #[test]
    fn sixteen_warped_voices_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        params.osc_a_warp_mode.set_value(WarpMode::Fm);
        params.osc_a_warp_amount.set_value(0.6);
        params.osc_b_warp_mode.set_value(WarpMode::Sync);
        params.osc_b_warp_amount.set_value(0.6);
        let percent = cpu_percent(&params, 0);
        report_cpu(
            "16 voices of every source through filter 1, Osc A warped by FM and Osc B by Sync",
            percent,
            &CPU_BUDGET,
        );
    }

    /// The same with both oscillators warped by Spectral at 0.6, held still:
    /// each voice makes each slot's stretched cycle once, as its note starts,
    /// and reads it from then on. Timed against the wavetable budget,
    /// [`CPU_BUDGET`].
    #[test]
    fn sixteen_spectral_voices_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        for (_, _, mode_id) in WARPS {
            params.set_plain(mode_id, warp_value(WarpMode::Spectral));
            params.set_plain(mode_id + 1, 0.6);
        }
        let percent = cpu_percent(&params, 0);
        report_cpu(
            "16 voices of every source through filter 1, both oscillators warped by Spectral, held still",
            percent,
            &CPU_BUDGET,
        );
    }

    /// The same with both slots' positions swept from 0.2 to 0.8 and back
    /// each block, each sweep taking the position's 10 ms smoothing: every
    /// voice remakes both its slots' stretched cycles every 10 ms, with an
    /// inverse transform each, and reads two cycles a slot as it crossfades
    /// between them. The most Spectral takes, timed against the wavetable
    /// budget, [`CPU_BUDGET`].
    #[test]
    fn sixteen_spectral_voices_moving_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        for (_, _, mode_id) in WARPS {
            params.set_plain(mode_id, warp_value(WarpMode::Spectral));
            params.set_plain(mode_id + 1, 0.6);
        }
        let percent = cpu_percent_changing(&params, 0, |block| {
            let position = if block % 2 == 0 { 0.8 } else { 0.2 };
            params.osc_a_position.set_value(position);
            params.osc_b_position.set_value(position);
        });
        report_cpu(
            "16 voices of every source through filter 1, both oscillators warped by Spectral, both positions \
             sweeping, so every voice remakes its cycles every 10 ms",
            percent,
            &CPU_BUDGET,
        );
    }

    /// The same patch as [`sixteen_voices_fit_the_cpu_budget`], with all 16
    /// mod slots routed to varied destinations, most from sources that move
    /// every sample: each voice moves both positions, both warp amounts,
    /// filter 1's cutoff, resonance and drive, levels, envelopes and an
    /// LFO's rate, so reads its tables at places and warps of its own each
    /// sample and works out its own moved values and filter coefficients
    /// every [`crate::mod_matrix::MOD_CONTROL_SAMPLES`] samples. A patch
    /// that heavy is timed against its own worst-case budget,
    /// [`MOD_MATRIX_CPU_BUDGET`].
    #[test]
    fn sixteen_voices_with_every_mod_slot_routed_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        params.lfo1_rate.set_value(5.0);
        params.lfo2_rate.set_value(0.7);
        params.lfo2_shape.set_value(LfoShape::Triangle);
        params.lfo3_rate.set_value(3.0);
        params.lfo3_shape.set_value(LfoShape::SampleAndHold);
        params.env2_attack.set_value(2.0);
        params.env3_decay.set_value(3.0);
        params.env3_sustain.set_value(0.2);
        params.macro_1.set_value(0.5);
        params.macro_2.set_value(0.5);
        let slots = [
            (ModSource::Lfo1, ModDestination::OscAPosition, 0.3),
            (ModSource::Lfo2, ModDestination::OscBPosition, -0.3),
            (ModSource::Env2, ModDestination::Filter1Cutoff, 0.4),
            (ModSource::Lfo3, ModDestination::Env2Decay, 0.3),
            (ModSource::Lfo1, ModDestination::Filter1Resonance, 0.2),
            (ModSource::Velocity, ModDestination::OscALevel, -0.2),
            (ModSource::Key, ModDestination::OscBLevel, 0.2),
            (ModSource::Env3, ModDestination::OscAWarpAmount, 0.5),
            (ModSource::Lfo2, ModDestination::OscBWarpAmount, 0.3),
            (ModSource::Random, ModDestination::Filter1Drive, 0.3),
            (ModSource::Lfo3, ModDestination::Env2Sustain, 0.3),
            (ModSource::Env2, ModDestination::SubLevel, -0.2),
            (ModSource::Macro1, ModDestination::NoiseLevel, 0.1),
            (ModSource::Env2, ModDestination::AmpSustain, -0.2),
            (ModSource::Lfo3, ModDestination::Env3Decay, 0.2),
            (ModSource::Macro2, ModDestination::Lfo1Rate, 0.3),
        ];
        for (slot, (source, destination, amount)) in slots.into_iter().enumerate() {
            route(&params, slot + 1, source, destination, amount);
        }
        let percent = cpu_percent(&params, 0);
        report_cpu(
            "16 voices of every source through filter 1, all 16 mod slots routed",
            percent,
            &MOD_MATRIX_CPU_BUDGET,
        );
    }

    /// The same with both slots granular at their most grains: density at
    /// its top, 200 a second, and grains 500 ms long, so each cloud keeps
    /// its pool of 32 grains full (it starts 64 a second, as many as the pool
    /// lets play out), sprayed and scattered. Timed once the pools have
    /// filled, half a second in, against its own budget,
    /// [`GRANULAR_CPU_BUDGET`].
    #[test]
    fn sixteen_granular_voices_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        let settings = [(200, 1.0), (210, 500.0), (220, 200.0), (230, 0.5), (240, 0.5), (250, 0.5), (270, 50.0)];
        for (id, value) in settings {
            for (_, _, offset) in SLOTS {
                params.set_plain(id + offset, value);
            }
        }
        let percent = cpu_percent(&params, 47);
        report_cpu(
            "16 voices of every source through filter 1, both oscillator slots granular with 32 grains a note each",
            percent,
            &GRANULAR_CPU_BUDGET,
        );
    }

    /// The same as [`sixteen_voices_fit_the_cpu_budget`] with both slots at
    /// eight unison copies: each voice reads its tables sixteen times a
    /// sample, not twice, and filters each side. Timed against its own
    /// budget, [`UNISON_CPU_BUDGET`].
    #[test]
    fn sixteen_voices_in_unison_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        params.osc_a_unison.set_value(8);
        params.osc_b_unison.set_value(8);
        let percent = cpu_percent(&params, 0);
        report_cpu(
            "16 voices of every source through filter 1, both oscillators at 8 unison copies",
            percent,
            &UNISON_CPU_BUDGET,
        );
    }

    /// The same with filter 2 on as well, in series after filter 1, with
    /// resonance and drive, on each side: timed against the unison budget,
    /// [`UNISON_CPU_BUDGET`].
    #[test]
    fn sixteen_voices_in_unison_through_both_filters_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        params.filt2_on.set_value(true);
        params.filt2_cutoff.set_value(1_500.0);
        params.filt2_resonance.set_value(0.5);
        params.filt2_drive.set_value(0.5);
        params.osc_a_unison.set_value(8);
        params.osc_b_unison.set_value(8);
        let percent = cpu_percent(&params, 0);
        report_cpu(
            "16 voices of every source through filter 1 and filter 2 in series, both oscillators at 8 unison copies",
            percent,
            &UNISON_CPU_BUDGET,
        );
    }

    /// The factory presets after the first fifteen, which show off the
    /// warps, the unison, filter 2, the voice modes and the mod matrix: each,
    /// sixteen voices of it held, timed against the budget its patch falls
    /// under, [`UNISON_CPU_BUDGET`] if it plays either slot in unison,
    /// otherwise [`MOD_MATRIX_CPU_BUDGET`] if it routes any mod slot, and
    /// otherwise the wavetable budget, [`CPU_BUDGET`]. They play both slots
    /// as wavetables. In Mono and Legato only the newest note sounds.
    #[test]
    fn the_later_factory_presets_fit_the_cpu_budget() {
        for patch in &crate::presets::PATCHES[crate::presets::EARLIER_PRESETS..] {
            let params = StratumParams::default();
            let preset =
                crate::presets::factory_presets().iter().find(|preset| preset.key == patch.key).expect("listed");
            assert!(aura::apply_factory_preset(&params, preset), "{}", patch.key);
            let unison = params.osc_a_unison.value() > 1 || params.osc_b_unison.value() > 1;
            let routed = params.mod_slots().iter().any(|(source, destination, _)| {
                crate::mod_matrix::route(source.value().to_index(), destination.value().to_index()).is_some()
            });
            let budget = if unison {
                &UNISON_CPU_BUDGET
            } else if routed {
                &MOD_MATRIX_CPU_BUDGET
            } else {
                &CPU_BUDGET
            };
            let percent = cpu_percent(&params, 0);
            report_cpu(&format!("16 voices of the {} factory preset", patch.name), percent, budget);
        }
    }

    /// The same as [`sixteen_granular_voices_fit_the_cpu_budget`] with both
    /// slots at eight unison copies, which grains ignore: timed against its
    /// own budget, [`GRANULAR_UNISON_CPU_BUDGET`], a regression guard for
    /// shared, noisy CI runners rather than a real-time guarantee. It checks
    /// that unison on granular slots stays close to the cost of plain
    /// granular.
    #[test]
    fn sixteen_granular_voices_in_unison_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        let settings = [(200, 1.0), (210, 500.0), (220, 200.0), (230, 0.5), (240, 0.5), (250, 0.5), (270, 50.0)];
        for (id, value) in settings {
            for (_, _, offset) in SLOTS {
                params.set_plain(id + offset, value);
            }
        }
        params.osc_a_unison.set_value(8);
        params.osc_b_unison.set_value(8);
        let percent = cpu_percent(&params, 47);
        report_cpu(
            "16 voices of every source through filter 1, both oscillator slots granular with 32 grains a note each, \
             both at 8 unison copies",
            percent,
            &GRANULAR_UNISON_CPU_BUDGET,
        );
    }
    /// The same as [`sixteen_voices_fit_the_cpu_budget`] with the delay and
    /// the reverb both on, at middling settings: timed against the
    /// wavetable budget, [`CPU_BUDGET`]. The effects run once on the mix,
    /// not in each voice.
    #[test]
    fn sixteen_voices_through_reverb_and_delay_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        with_effects_on(&params);
        let percent = cpu_percent(&params, 0);
        report_cpu("16 voices of every source through filter 1, then the delay and the reverb", percent, &CPU_BUDGET);
    }

    /// The same as [`sixteen_voices_in_unison_fit_the_cpu_budget`] with the
    /// delay and the reverb both on: timed against the unison budget,
    /// [`UNISON_CPU_BUDGET`].
    #[test]
    fn sixteen_voices_in_unison_through_reverb_and_delay_fit_the_cpu_budget() {
        let params = every_source(TableChoice::VowelWalk, 0.5);
        params.filt1_cutoff.set_value(2_000.0);
        params.filt1_resonance.set_value(0.5);
        params.filt1_drive.set_value(0.5);
        params.osc_a_unison.set_value(8);
        params.osc_b_unison.set_value(8);
        with_effects_on(&params);
        let percent = cpu_percent(&params, 0);
        report_cpu(
            "16 voices of every source through filter 1, both oscillators at 8 unison copies, then the delay and \
             the reverb",
            percent,
            &UNISON_CPU_BUDGET,
        );
    }

    /// Both effects on, at middling settings, their tones away from flat so
    /// both of the delay's filters run.
    fn with_effects_on(params: &StratumParams) {
        params.delay_on.set_value(true);
        params.delay_time.set_value(300.0);
        params.delay_feedback.set_value(0.5);
        params.delay_tone.set_value(-0.3);
        params.delay_mix.set_value(0.3);
        params.reverb_on.set_value(true);
        params.reverb_size.set_value(0.7);
        params.reverb_decay.set_value(4.0);
        params.reverb_tone.set_value(0.2);
        params.reverb_mix.set_value(0.4);
    }
}

#[cfg(feature = "clap")]
aura::export!(Stratum);

#[cfg(feature = "vst3")]
aura::export_vst3!(Stratum);

#[cfg(feature = "lv2")]
aura::export_lv2!(Stratum);
