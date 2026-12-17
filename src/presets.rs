//! The factory presets: a small starter set for Paul to keep, change or
//! replace. CLAP hosts list them in their preset browsers through AURA
//! (`preset-discovery`, a "Factory" location inside the plugin) and load one
//! by its key (`preset-load`).
//!
//! The first fifteen leave both oscillators' warps off (`src/warp.rs`), play
//! one unison copy of each, play in Poly (`src/synth.rs`), leave filter 2
//! off, at its defaults (`src/filter.rs`), leave every modulation source's
//! settings at their defaults (`src/modulation.rs`) and leave every mod slot
//! empty (`src/mod_matrix.rs`): they all predate the warps, the unison, the
//! voice modes, filter 2, the modulation sources and the mod matrix, and
//! sound as they did before them.
//!
//! The first ten of those play both oscillator slots as wavetables. The five
//! after them, also a starter set for Paul to replace, show off the hybrid:
//! one slot or both play their wavetable as a cloud of grains, with frame
//! spray scattering the grains across the table's frames. Their grains read
//! the wavetable, as no sample ships with the plugin.
//!
//! The six after those, again a starter set for Paul to replace, show off
//! what came after: each warps an oscillator by a mode of its own (Bend,
//! Quantize, Sync, Formant, FM and Spectral), and between them they play in
//! unison, through filter 2 in series and in parallel, in Mono and in
//! Legato, and route the envelopes, the LFOs, random, velocity, key, the mod
//! wheel, aftertouch and the macros through the mod matrix. They play both
//! slots as wavetables, from their factory tables.
//!
//! Every preset leaves the delay and the reverb off, at their defaults
//! (`src/effects.rs`): they all predate the effects, and sound as they did
//! before them.
//!
//! A preset sets every parameter that has a text key ([`crate::PARAM_KEYS`]),
//! so nothing from the sound before is left behind. It never sets Level (ID
//! 1000), so loading a preset leaves the master volume where the player put it.
//!
//! Hosts save a preset's key to find it again, so a key is never changed or
//! reused. Names and tags are our own, with no third-party names. AURA gives
//! hosts only a preset's name and key, so the tags are kept here, for the
//! describe-a-sound retrieval the plan adds later.

use std::sync::LazyLock;

use aura::prelude::*;

use crate::factory_tables::TableChoice;
use crate::filter::{FilterRouting, FilterType};
use crate::granular::Window;
use crate::mod_matrix::{ModDestination, ModSource};
use crate::modulation::LfoShape;
use crate::synth::{GrainSource, OscMode, TableSource, VoiceMode};
use crate::warp::WarpMode;

// The parameter IDs a preset sets, named after their text keys.
const OSC_A_WAVETABLE: u32 = 100;
const OSC_A_TABLE_SOURCE: u32 = 101;
const OSC_A_WT_POS: u32 = 110;
const OSC_A_WARP_MODE: u32 = 112;
const OSC_A_WARP_AMOUNT: u32 = 113;
const OSC_A_LEVEL: u32 = 120;
const OSC_A_UNISON: u32 = 130;
const OSC_B_WAVETABLE: u32 = 150;
const OSC_B_TABLE_SOURCE: u32 = 151;
const OSC_B_WT_POS: u32 = 160;
const OSC_B_WARP_MODE: u32 = 162;
const OSC_B_WARP_AMOUNT: u32 = 163;
const OSC_B_LEVEL: u32 = 170;
const OSC_B_UNISON: u32 = 180;
const VOICE_MODE: u32 = 1010;
const FILT1_CUTOFF: u32 = 300;
const FILT1_RESONANCE: u32 = 310;
const FILT1_DRIVE: u32 = 320;
const FILT1_TYPE: u32 = 330;
const FILT2_CUTOFF: u32 = 340;
const FILT2_RESONANCE: u32 = 350;
const FILT2_DRIVE: u32 = 360;
const FILT2_ROUTING: u32 = 370;
const FILT2_ON: u32 = 380;
const SUB_LEVEL: u32 = 400;
const NOISE_LEVEL: u32 = 410;
const ENV1_ATTACK: u32 = 500;
const ENV1_DECAY: u32 = 510;
const ENV1_SUSTAIN: u32 = 520;
const ENV1_RELEASE: u32 = 530;
const ENV2_ATTACK: u32 = 540;
const ENV2_DECAY: u32 = 550;
const ENV2_SUSTAIN: u32 = 560;
const ENV2_RELEASE: u32 = 570;
const ENV3_ATTACK: u32 = 580;
const ENV3_DECAY: u32 = 590;
const ENV3_SUSTAIN: u32 = 600;
const ENV3_RELEASE: u32 = 610;
const LFO1_RATE: u32 = 620;
const LFO1_DEPTH: u32 = 621;
const LFO1_PHASE: u32 = 622;
const LFO1_SHAPE: u32 = 623;
const LFO2_RATE: u32 = 630;
const LFO2_DEPTH: u32 = 631;
const LFO2_PHASE: u32 = 632;
const LFO2_SHAPE: u32 = 633;
const LFO3_RATE: u32 = 640;
const LFO3_DEPTH: u32 = 641;
const LFO3_PHASE: u32 = 642;
const LFO3_SHAPE: u32 = 643;
const MACRO1_VALUE: u32 = 700;
const MACRO2_VALUE: u32 = 701;
const MACRO3_VALUE: u32 = 702;
const MACRO4_VALUE: u32 = 703;
const MOD1_SOURCE: u32 = 800;
const MOD1_DESTINATION: u32 = 801;
const MOD1_AMOUNT: u32 = 802;
const MOD2_SOURCE: u32 = 810;
const MOD2_DESTINATION: u32 = 811;
const MOD2_AMOUNT: u32 = 812;
const MOD3_SOURCE: u32 = 820;
const MOD3_DESTINATION: u32 = 821;
const MOD3_AMOUNT: u32 = 822;
const MOD4_SOURCE: u32 = 830;
const MOD4_DESTINATION: u32 = 831;
const MOD4_AMOUNT: u32 = 832;
const MOD5_SOURCE: u32 = 840;
const MOD5_DESTINATION: u32 = 841;
const MOD5_AMOUNT: u32 = 842;
const MOD6_SOURCE: u32 = 850;
const MOD6_DESTINATION: u32 = 851;
const MOD6_AMOUNT: u32 = 852;
const MOD7_SOURCE: u32 = 860;
const MOD7_DESTINATION: u32 = 861;
const MOD7_AMOUNT: u32 = 862;
const MOD8_SOURCE: u32 = 870;
const MOD8_DESTINATION: u32 = 871;
const MOD8_AMOUNT: u32 = 872;
const MOD9_SOURCE: u32 = 880;
const MOD9_DESTINATION: u32 = 881;
const MOD9_AMOUNT: u32 = 882;
const MOD10_SOURCE: u32 = 890;
const MOD10_DESTINATION: u32 = 891;
const MOD10_AMOUNT: u32 = 892;
const MOD11_SOURCE: u32 = 900;
const MOD11_DESTINATION: u32 = 901;
const MOD11_AMOUNT: u32 = 902;
const MOD12_SOURCE: u32 = 910;
const MOD12_DESTINATION: u32 = 911;
const MOD12_AMOUNT: u32 = 912;
const MOD13_SOURCE: u32 = 920;
const MOD13_DESTINATION: u32 = 921;
const MOD13_AMOUNT: u32 = 922;
const MOD14_SOURCE: u32 = 930;
const MOD14_DESTINATION: u32 = 931;
const MOD14_AMOUNT: u32 = 932;
const MOD15_SOURCE: u32 = 940;
const MOD15_DESTINATION: u32 = 941;
const MOD15_AMOUNT: u32 = 942;
const MOD16_SOURCE: u32 = 950;
const MOD16_DESTINATION: u32 = 951;
const MOD16_AMOUNT: u32 = 952;
const REVERB_SIZE: u32 = 960;
const REVERB_DECAY: u32 = 961;
const REVERB_TONE: u32 = 962;
const REVERB_MIX: u32 = 963;
const REVERB_ON: u32 = 964;
const DELAY_TIME_MS: u32 = 970;
const DELAY_FEEDBACK: u32 = 971;
const DELAY_TONE: u32 = 972;
const DELAY_MIX: u32 = 973;
const DELAY_ON: u32 = 974;
const GRAN_A_MODE: u32 = 200;
const GRAN_A_SOURCE: u32 = 201;
const GRAN_A_SIZE_MS: u32 = 210;
const GRAN_A_DENSITY: u32 = 220;
const GRAN_A_POSITION: u32 = 230;
const GRAN_A_SPRAY: u32 = 240;
const GRAN_A_FRAME_SPRAY: u32 = 250;
const GRAN_A_PITCH: u32 = 260;
const GRAN_A_SCATTER: u32 = 270;
const GRAN_A_WINDOW: u32 = 280;
const GRAN_A_FREEZE: u32 = 290;
const GRAN_B_MODE: u32 = 205;
const GRAN_B_SOURCE: u32 = 206;
const GRAN_B_SIZE_MS: u32 = 215;
const GRAN_B_DENSITY: u32 = 225;
const GRAN_B_POSITION: u32 = 235;
const GRAN_B_SPRAY: u32 = 245;
const GRAN_B_FRAME_SPRAY: u32 = 255;
const GRAN_B_PITCH: u32 = 265;
const GRAN_B_SCATTER: u32 = 275;
const GRAN_B_WINDOW: u32 = 285;
const GRAN_B_FREEZE: u32 = 295;

/// A patch's values, then every modulation source's settings at their
/// defaults and every mod slot empty: the first fifteen presets predate the
/// modulation sources and the mod matrix, and loading one must not leave an
/// envelope, an LFO, a macro or a mod slot where the sound before set it.
/// Then, through `with_factory_tables!`, both slots on their factory tables
/// and the delay and the reverb off, at their defaults.
macro_rules! with_modulation_at_defaults {
    ($($value:expr),* $(,)?) => {
        with_factory_tables![
            $($value,)*
            (ENV2_ATTACK, 0.005),
            (ENV2_DECAY, 0.2),
            (ENV2_SUSTAIN, 1.0),
            (ENV2_RELEASE, 0.02),
            (ENV3_ATTACK, 0.005),
            (ENV3_DECAY, 0.2),
            (ENV3_SUSTAIN, 1.0),
            (ENV3_RELEASE, 0.02),
            (LFO1_RATE, 1.0),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO2_RATE, 1.0),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 0.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO3_RATE, 1.0),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, 0.0),
            (MOD1_DESTINATION, 0.0),
            (MOD1_AMOUNT, 0.0),
            (MOD2_SOURCE, 0.0),
            (MOD2_DESTINATION, 0.0),
            (MOD2_AMOUNT, 0.0),
            (MOD3_SOURCE, 0.0),
            (MOD3_DESTINATION, 0.0),
            (MOD3_AMOUNT, 0.0),
            (MOD4_SOURCE, 0.0),
            (MOD4_DESTINATION, 0.0),
            (MOD4_AMOUNT, 0.0),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ]
    };
}

/// A patch's values, then both oscillator slots in wavetable mode with every
/// granular setting at its default, handed on to the macro `$then`: the
/// first ten presets predate the granular mode, and the six that show off
/// the warps, the unison, filter 2 and the mod matrix play wavetables, and
/// loading one must not leave a slot granular, or reading a sample.
macro_rules! with_grains_off {
    ($then:ident; $($value:expr),* $(,)?) => {
        $then![
            $($value,)*
            (GRAN_A_MODE, 0.0),
            (GRAN_A_SOURCE, 0.0),
            (GRAN_A_SIZE_MS, 100.0),
            (GRAN_A_DENSITY, 20.0),
            (GRAN_A_POSITION, 0.0),
            (GRAN_A_SPRAY, 0.0),
            (GRAN_A_FRAME_SPRAY, 0.0),
            (GRAN_A_PITCH, 0.0),
            (GRAN_A_SCATTER, 0.0),
            (GRAN_A_WINDOW, 0.0),
            (GRAN_A_FREEZE, 0.0),
            (GRAN_B_MODE, 0.0),
            (GRAN_B_SOURCE, 0.0),
            (GRAN_B_SIZE_MS, 100.0),
            (GRAN_B_DENSITY, 20.0),
            (GRAN_B_POSITION, 0.0),
            (GRAN_B_SPRAY, 0.0),
            (GRAN_B_FRAME_SPRAY, 0.0),
            (GRAN_B_PITCH, 0.0),
            (GRAN_B_SCATTER, 0.0),
            (GRAN_B_WINDOW, 0.0),
            (GRAN_B_FREEZE, 0.0),
        ]
    };
}

/// A patch's values, then both oscillator slots in wavetable mode with every
/// granular setting at its default, as the first ten presets need, and, as
/// for every preset before the six after the granular ones, the modulation
/// sources at their defaults.
macro_rules! with_wavetable_slots {
    ($($value:expr),* $(,)?) => {
        with_grains_off![with_modulation_at_defaults; $($value),*]
    };
}

/// A patch's values, then both slots on their factory tables and the delay
/// and the reverb off, at their defaults: every preset predates imported
/// tables and the effects, and loading one must not leave a slot playing an
/// imported table, or either effect on. The presets that show off the warps,
/// the unison, filter 2 and the mod matrix use it directly, and set every
/// modulation source and mod slot themselves.
macro_rules! with_factory_tables {
    ($($value:expr),* $(,)?) => {
        &[
            $($value,)*
            (OSC_A_TABLE_SOURCE, table_source(TableSource::Factory)),
            (OSC_B_TABLE_SOURCE, table_source(TableSource::Factory)),
            (REVERB_SIZE, 0.5),
            (REVERB_DECAY, 2.0),
            (REVERB_TONE, 0.0),
            (REVERB_MIX, 0.0),
            (REVERB_ON, enabled(false)),
            (DELAY_TIME_MS, 375.0),
            (DELAY_FEEDBACK, 0.35),
            (DELAY_TONE, 0.0),
            (DELAY_MIX, 0.0),
            (DELAY_ON, enabled(false)),
        ]
    };
}

/// A patch's values, then both slots wavetables with every granular setting
/// at its default, on their factory tables: for the presets that show off
/// the warps, the unison, filter 2 and the mod matrix.
macro_rules! with_factory_wavetables {
    ($($value:expr),* $(,)?) => {
        with_grains_off![with_factory_tables; $($value),*]
    };
}

/// A table choice as the plain value its parameter takes: its index.
const fn table(choice: TableChoice) -> f64 {
    choice as u8 as f64
}

/// Which table a slot plays, as the plain value its parameter takes: its
/// index.
const fn table_source(kind: TableSource) -> f64 {
    kind as u8 as f64
}

/// A warp mode as the plain value its parameter takes: its index.
const fn warp(kind: WarpMode) -> f64 {
    kind as u8 as f64
}

/// A voice mode as the plain value its parameter takes: its index.
const fn voice_mode(kind: VoiceMode) -> f64 {
    kind as u8 as f64
}

/// A filter type as the plain value its parameter takes: its index.
const fn response(kind: FilterType) -> f64 {
    kind as u8 as f64
}

/// Filter 2's routing as the plain value its parameter takes: its index.
const fn routing(kind: FilterRouting) -> f64 {
    kind as u8 as f64
}

/// Filter 2, the reverb or the delay on or off as the plain value its
/// parameter takes.
const fn enabled(on: bool) -> f64 {
    if on { 1.0 } else { 0.0 }
}

/// An oscillator slot's mode as the plain value its parameter takes: its
/// index.
const fn mode(kind: OscMode) -> f64 {
    kind as u8 as f64
}

/// What a slot's grains read, as the plain value its parameter takes: its
/// index.
const fn source(kind: GrainSource) -> f64 {
    kind as u8 as f64
}

/// A grain window as the plain value its parameter takes: its index.
const fn window(kind: Window) -> f64 {
    kind as u8 as f64
}

/// An LFO shape as the plain value its parameter takes: its index.
const fn lfo_shape(kind: LfoShape) -> f64 {
    kind as u8 as f64
}

/// A mod slot's source as the plain value its parameter takes: its index,
/// None first.
const fn mod_source(kind: ModSource) -> f64 {
    kind as u8 as f64
}

/// What a mod slot moves, as the plain value its parameter takes: its
/// index, None first.
const fn destination(kind: ModDestination) -> f64 {
    kind as u8 as f64
}

/// Freeze on or off as the plain value its parameter takes.
const fn freeze(on: bool) -> f64 {
    if on { 1.0 } else { 0.0 }
}

/// One factory preset: what hosts list, and the tags they do not.
pub struct Patch {
    /// The key a host saves and loads it by. Lowercase words joined by hyphens.
    pub key: &'static str,
    /// The name a host shows.
    pub name: &'static str,
    /// Lowercase words that describe the sound. Only the tests read them
    /// until the describe-a-sound retrieval does.
    #[allow(dead_code)]
    pub tags: &'static [&'static str],
    /// Every keyed parameter's plain value, by ID.
    pub values: &'static [(u32, f64)],
}

/// How many presets come first and predate the warps, the unison, the voice
/// modes, filter 2, the modulation sources and the mod matrix, leaving them
/// all at their defaults. The rest show them off.
#[cfg(test)]
pub const EARLIER_PRESETS: usize = 15;

/// The factory presets, in the order hosts list them: the ten wavetable
/// presets, the five granular ones, then the six that show off the warps,
/// the unison, filter 2, the voice modes and the mod matrix.
pub static PATCHES: [Patch; 21] = [
    Patch {
        key: "round-sub-bass",
        name: "Round Sub Bass",
        tags: &["bass", "round", "deep", "warm"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_A_WT_POS, 0.5),
            (OSC_A_LEVEL, 0.8),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 0.0),
            (OSC_B_LEVEL, 0.0),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 700.0),
            (FILT1_RESONANCE, 0.15),
            (FILT1_DRIVE, 0.15),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 1.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.003),
            (ENV1_DECAY, 0.35),
            (ENV1_SUSTAIN, 0.75),
            (ENV1_RELEASE, 0.12),
        ],
    },
    Patch {
        key: "warm-drift-pad",
        name: "Warm Drift Pad",
        tags: &["pad", "warm", "soft", "slow"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::RisingHarmonics)),
            (OSC_A_WT_POS, 0.7),
            (OSC_A_LEVEL, 0.9),
            (OSC_B_WAVETABLE, table(TableChoice::CombSaw)),
            (OSC_B_WT_POS, 0.35),
            (OSC_B_LEVEL, 0.7),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 1_600.0),
            (FILT1_RESONANCE, 0.2),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.3),
            (NOISE_LEVEL, 0.03),
            (ENV1_ATTACK, 0.9),
            (ENV1_DECAY, 1.5),
            (ENV1_SUSTAIN, 0.85),
            (ENV1_RELEASE, 2.2),
        ],
    },
    Patch {
        key: "hollow-reed",
        name: "Hollow Reed",
        tags: &["lead", "reed", "hollow", "woody"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::HollowHarmonics)),
            (OSC_A_WT_POS, 0.55),
            (OSC_A_LEVEL, 1.0),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 0.0),
            (OSC_B_LEVEL, 0.0),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 3_000.0),
            (FILT1_RESONANCE, 0.3),
            (FILT1_DRIVE, 0.1),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.25),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.02),
            (ENV1_DECAY, 0.25),
            (ENV1_SUSTAIN, 0.85),
            (ENV1_RELEASE, 0.18),
        ],
    },
    Patch {
        key: "drawbar-organ",
        name: "Drawbar Organ",
        tags: &["organ", "keys", "bright", "steady"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::OrganBars)),
            (OSC_A_WT_POS, 0.65),
            (OSC_A_LEVEL, 1.0),
            (OSC_B_WAVETABLE, table(TableChoice::OctaveLadder)),
            (OSC_B_WT_POS, 0.5),
            (OSC_B_LEVEL, 0.4),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 10_000.0),
            (FILT1_RESONANCE, 0.0),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.002),
            (ENV1_DECAY, 0.05),
            (ENV1_SUSTAIN, 1.0),
            (ENV1_RELEASE, 0.04),
        ],
    },
    Patch {
        key: "pulse-pluck",
        name: "Pulse Pluck",
        tags: &["pluck", "short", "bright", "percussive"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::NarrowingPulse)),
            (OSC_A_WT_POS, 0.35),
            (OSC_A_LEVEL, 1.0),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 0.0),
            (OSC_B_LEVEL, 0.0),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 2_200.0),
            (FILT1_RESONANCE, 0.4),
            (FILT1_DRIVE, 0.1),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.3),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.001),
            (ENV1_DECAY, 0.32),
            (ENV1_SUSTAIN, 0.0),
            (ENV1_RELEASE, 0.25),
        ],
    },
    Patch {
        key: "sync-edge-lead",
        name: "Sync Edge Lead",
        tags: &["lead", "aggressive", "sync", "bright"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::HardReset)),
            (OSC_A_WT_POS, 0.45),
            (OSC_A_LEVEL, 0.9),
            (OSC_B_WAVETABLE, table(TableChoice::HardReset)),
            (OSC_B_WT_POS, 0.7),
            (OSC_B_LEVEL, 0.4),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 5_500.0),
            (FILT1_RESONANCE, 0.25),
            (FILT1_DRIVE, 0.3),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.4),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.004),
            (ENV1_DECAY, 0.3),
            (ENV1_SUSTAIN, 0.8),
            (ENV1_RELEASE, 0.2),
        ],
    },
    Patch {
        key: "glass-bell-keys",
        name: "Glass Bell Keys",
        tags: &["bell", "keys", "glassy", "decaying"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::StruckBell)),
            (OSC_A_WT_POS, 0.1),
            (OSC_A_LEVEL, 1.0),
            (OSC_B_WAVETABLE, table(TableChoice::GlassHarmonics)),
            (OSC_B_WT_POS, 0.45),
            (OSC_B_LEVEL, 0.5),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 14_000.0),
            (FILT1_RESONANCE, 0.0),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.001),
            (ENV1_DECAY, 2.8),
            (ENV1_SUSTAIN, 0.0),
            (ENV1_RELEASE, 2.5),
        ],
    },
    Patch {
        key: "vowel-choir",
        name: "Vowel Choir",
        tags: &["pad", "vocal", "choir", "airy"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::VowelWalk)),
            (OSC_A_WT_POS, 0.25),
            (OSC_A_LEVEL, 1.0),
            (OSC_B_WAVETABLE, table(TableChoice::VowelWalk)),
            (OSC_B_WT_POS, 0.75),
            (OSC_B_LEVEL, 0.7),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 5_000.0),
            (FILT1_RESONANCE, 0.1),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.04),
            (ENV1_ATTACK, 1.0),
            (ENV1_DECAY, 1.2),
            (ENV1_SUSTAIN, 0.9),
            (ENV1_RELEASE, 2.8),
        ],
    },
    Patch {
        key: "folded-growl-bass",
        name: "Folded Growl Bass",
        tags: &["bass", "growl", "gritty", "dark"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::FoldingSine)),
            (OSC_A_WT_POS, 0.4),
            (OSC_A_LEVEL, 0.8),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 0.0),
            (OSC_B_LEVEL, 0.0),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 1_100.0),
            (FILT1_RESONANCE, 0.45),
            (FILT1_DRIVE, 0.45),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.8),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.002),
            (ENV1_DECAY, 0.4),
            (ENV1_SUSTAIN, 0.6),
            (ENV1_RELEASE, 0.1),
        ],
    },
    Patch {
        key: "breathy-flute",
        name: "Breathy Flute",
        tags: &["flute", "breathy", "soft", "airy"],
        values: with_wavetable_slots![
            (OSC_A_WAVETABLE, table(TableChoice::NoiseToTone)),
            (OSC_A_WT_POS, 0.85),
            (OSC_A_LEVEL, 0.9),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 0.0),
            (OSC_B_LEVEL, 0.6),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 4_500.0),
            (FILT1_RESONANCE, 0.1),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.12),
            (ENV1_ATTACK, 0.07),
            (ENV1_DECAY, 0.3),
            (ENV1_SUSTAIN, 0.85),
            (ENV1_RELEASE, 0.3),
        ],
    },
    // The granular presets. Each sets both slots' granular settings in full,
    // the slot it leaves a wavetable at the defaults.
    Patch {
        // Listen for: a glassy tone whose overtones flicker from grain to
        // grain as frame spray picks frames around one frozen frame, with a
        // faint shimmer in pitch from Osc A's pitch scatter (6 cents), over
        // Osc B's steady wavetable core.
        key: "frame-spray-shimmer",
        name: "Frame Spray Shimmer",
        tags: &["pad", "shimmer", "glassy", "granular", "frame-spray"],
        values: with_modulation_at_defaults![
            (OSC_A_WAVETABLE, table(TableChoice::GlassHarmonics)),
            (OSC_A_WT_POS, 0.4),
            (OSC_A_LEVEL, 0.8),
            (OSC_B_WAVETABLE, table(TableChoice::GlassHarmonics)),
            (OSC_B_WT_POS, 0.4),
            (OSC_B_LEVEL, 0.35),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 9_000.0),
            (FILT1_RESONANCE, 0.1),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.4),
            (ENV1_DECAY, 1.0),
            (ENV1_SUSTAIN, 0.85),
            (ENV1_RELEASE, 1.8),
            (GRAN_A_MODE, mode(OscMode::Granular)),
            (GRAN_A_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_A_SIZE_MS, 90.0),
            (GRAN_A_DENSITY, 40.0),
            (GRAN_A_POSITION, 0.4),
            (GRAN_A_SPRAY, 0.0),
            (GRAN_A_FRAME_SPRAY, 0.7),
            (GRAN_A_PITCH, 0.0),
            (GRAN_A_SCATTER, 6.0),
            (GRAN_A_WINDOW, window(Window::Hann)),
            (GRAN_A_FREEZE, freeze(true)),
            (GRAN_B_MODE, mode(OscMode::Wavetable)),
            (GRAN_B_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_B_SIZE_MS, 100.0),
            (GRAN_B_DENSITY, 20.0),
            (GRAN_B_POSITION, 0.0),
            (GRAN_B_SPRAY, 0.0),
            (GRAN_B_FRAME_SPRAY, 0.0),
            (GRAN_B_PITCH, 0.0),
            (GRAN_B_SCATTER, 0.0),
            (GRAN_B_WINDOW, window(Window::Hann)),
            (GRAN_B_FREEZE, freeze(false)),
        ],
    },
    Patch {
        // Listen for: one vowel held still while the key is down, frozen
        // rather than sweeping, softly chorused by the pitch scatter, with an
        // octave-up halo from Osc B's frozen cloud.
        key: "frozen-vowel-cloud",
        name: "Frozen Vowel Cloud",
        tags: &["pad", "vocal", "frozen", "airy", "granular"],
        values: with_modulation_at_defaults![
            (OSC_A_WAVETABLE, table(TableChoice::VowelWalk)),
            (OSC_A_WT_POS, 0.55),
            (OSC_A_LEVEL, 0.85),
            (OSC_B_WAVETABLE, table(TableChoice::VowelWalk)),
            (OSC_B_WT_POS, 0.3),
            (OSC_B_LEVEL, 0.4),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 4_500.0),
            (FILT1_RESONANCE, 0.15),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.15),
            (NOISE_LEVEL, 0.02),
            (ENV1_ATTACK, 0.7),
            (ENV1_DECAY, 1.0),
            (ENV1_SUSTAIN, 0.9),
            (ENV1_RELEASE, 2.5),
            (GRAN_A_MODE, mode(OscMode::Granular)),
            (GRAN_A_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_A_SIZE_MS, 220.0),
            (GRAN_A_DENSITY, 30.0),
            (GRAN_A_POSITION, 0.55),
            (GRAN_A_SPRAY, 0.0),
            (GRAN_A_FRAME_SPRAY, 0.12),
            (GRAN_A_PITCH, 0.0),
            (GRAN_A_SCATTER, 12.0),
            (GRAN_A_WINDOW, window(Window::Gaussian)),
            (GRAN_A_FREEZE, freeze(true)),
            (GRAN_B_MODE, mode(OscMode::Granular)),
            (GRAN_B_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_B_SIZE_MS, 160.0),
            (GRAN_B_DENSITY, 20.0),
            (GRAN_B_POSITION, 0.3),
            (GRAN_B_SPRAY, 0.0),
            (GRAN_B_FRAME_SPRAY, 0.25),
            (GRAN_B_PITCH, 12.0),
            (GRAN_B_SCATTER, 10.0),
            (GRAN_B_WINDOW, window(Window::Gaussian)),
            (GRAN_B_FREEZE, freeze(true)),
        ],
    },
    Patch {
        // Listen for: a struck bell from Osc A's wavetable, sprinkled with
        // sparse, short glass ticks an octave up, each from a random frame
        // anywhere in the table, fading with the bell; no click at a tick's
        // start or end.
        key: "scattered-bell-grains",
        name: "Scattered Bell Grains",
        tags: &["keys", "bell", "sparkle", "granular", "frame-spray"],
        values: with_modulation_at_defaults![
            (OSC_A_WAVETABLE, table(TableChoice::StruckBell)),
            (OSC_A_WT_POS, 0.1),
            (OSC_A_LEVEL, 0.8),
            (OSC_B_WAVETABLE, table(TableChoice::GlassHarmonics)),
            (OSC_B_WT_POS, 0.5),
            (OSC_B_LEVEL, 0.6),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 12_000.0),
            (FILT1_RESONANCE, 0.0),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.002),
            (ENV1_DECAY, 2.4),
            (ENV1_SUSTAIN, 0.0),
            (ENV1_RELEASE, 2.2),
            (GRAN_A_MODE, mode(OscMode::Wavetable)),
            (GRAN_A_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_A_SIZE_MS, 100.0),
            (GRAN_A_DENSITY, 20.0),
            (GRAN_A_POSITION, 0.0),
            (GRAN_A_SPRAY, 0.0),
            (GRAN_A_FRAME_SPRAY, 0.0),
            (GRAN_A_PITCH, 0.0),
            (GRAN_A_SCATTER, 0.0),
            (GRAN_A_WINDOW, window(Window::Hann)),
            (GRAN_A_FREEZE, freeze(false)),
            (GRAN_B_MODE, mode(OscMode::Granular)),
            (GRAN_B_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_B_SIZE_MS, 45.0),
            (GRAN_B_DENSITY, 14.0),
            (GRAN_B_POSITION, 0.5),
            (GRAN_B_SPRAY, 0.0),
            (GRAN_B_FRAME_SPRAY, 1.0),
            (GRAN_B_PITCH, 12.0),
            (GRAN_B_SCATTER, 25.0),
            (GRAN_B_WINDOW, window(Window::Percussive)),
            (GRAN_B_FREEZE, freeze(false)),
        ],
    },
    Patch {
        // Listen for: a slow swell of two dense clouds, Osc B an octave down,
        // whose read heads sweep back and forth through the comb and
        // resonant frames every few seconds. The densest preset: about 19
        // and 20 grains sounding in each note's slots, under the 32 the CPU
        // budget times, so listen for CPU with many notes held.
        key: "drifting-comb-texture",
        name: "Drifting Comb Texture",
        tags: &["texture", "evolving", "dense", "dark", "granular", "frame-spray"],
        values: with_modulation_at_defaults![
            (OSC_A_WAVETABLE, table(TableChoice::CombSaw)),
            (OSC_A_WT_POS, 0.2),
            (OSC_A_LEVEL, 0.75),
            (OSC_B_WAVETABLE, table(TableChoice::ResonantSaw)),
            (OSC_B_WT_POS, 0.7),
            (OSC_B_LEVEL, 0.5),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 2_800.0),
            (FILT1_RESONANCE, 0.3),
            (FILT1_DRIVE, 0.15),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.02),
            (ENV1_ATTACK, 0.9),
            (ENV1_DECAY, 1.5),
            (ENV1_SUSTAIN, 0.9),
            (ENV1_RELEASE, 3.0),
            (GRAN_A_MODE, mode(OscMode::Granular)),
            (GRAN_A_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_A_SIZE_MS, 320.0),
            (GRAN_A_DENSITY, 60.0),
            (GRAN_A_POSITION, 0.2),
            (GRAN_A_SPRAY, 0.35),
            (GRAN_A_FRAME_SPRAY, 0.3),
            (GRAN_A_PITCH, 0.0),
            (GRAN_A_SCATTER, 20.0),
            (GRAN_A_WINDOW, window(Window::Tukey)),
            (GRAN_A_FREEZE, freeze(false)),
            (GRAN_B_MODE, mode(OscMode::Granular)),
            (GRAN_B_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_B_SIZE_MS, 400.0),
            (GRAN_B_DENSITY, 50.0),
            (GRAN_B_POSITION, 0.7),
            (GRAN_B_SPRAY, 0.5),
            (GRAN_B_FRAME_SPRAY, 0.5),
            (GRAN_B_PITCH, -12.0),
            (GRAN_B_SCATTER, 30.0),
            (GRAN_B_WINDOW, window(Window::Hann)),
            (GRAN_B_FREEZE, freeze(false)),
        ],
    },
    Patch {
        // Listen for: a solid bass from Osc A's wavetable and the sub, with
        // a grainy buzz on top whose grit changes grain to grain as frame
        // spray picks the hard-reset frames; low notes stay in tune.
        key: "grain-grit-bass",
        name: "Grain Grit Bass",
        tags: &["bass", "gritty", "hybrid", "granular", "frame-spray"],
        values: with_modulation_at_defaults![
            (OSC_A_WAVETABLE, table(TableChoice::FoldingSine)),
            (OSC_A_WT_POS, 0.3),
            (OSC_A_LEVEL, 0.7),
            (OSC_B_WAVETABLE, table(TableChoice::HardReset)),
            (OSC_B_WT_POS, 0.5),
            (OSC_B_LEVEL, 0.5),
            (OSC_A_WARP_MODE, warp(WarpMode::Off)),
            (OSC_A_WARP_AMOUNT, 0.0),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 1_400.0),
            (FILT1_RESONANCE, 0.35),
            (FILT1_DRIVE, 0.4),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.8),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.003),
            (ENV1_DECAY, 0.45),
            (ENV1_SUSTAIN, 0.7),
            (ENV1_RELEASE, 0.15),
            (GRAN_A_MODE, mode(OscMode::Wavetable)),
            (GRAN_A_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_A_SIZE_MS, 100.0),
            (GRAN_A_DENSITY, 20.0),
            (GRAN_A_POSITION, 0.0),
            (GRAN_A_SPRAY, 0.0),
            (GRAN_A_FRAME_SPRAY, 0.0),
            (GRAN_A_PITCH, 0.0),
            (GRAN_A_SCATTER, 0.0),
            (GRAN_A_WINDOW, window(Window::Hann)),
            (GRAN_A_FREEZE, freeze(false)),
            (GRAN_B_MODE, mode(OscMode::Granular)),
            (GRAN_B_SOURCE, source(GrainSource::Wavetable)),
            (GRAN_B_SIZE_MS, 30.0),
            (GRAN_B_DENSITY, 70.0),
            (GRAN_B_POSITION, 0.5),
            (GRAN_B_SPRAY, 0.0),
            (GRAN_B_FRAME_SPRAY, 0.45),
            (GRAN_B_PITCH, 0.0),
            (GRAN_B_SCATTER, 0.0),
            (GRAN_B_WINDOW, window(Window::Tukey)),
            (GRAN_B_FREEZE, freeze(false)),
        ],
    },
    // The presets that show off the warps, the unison, filter 2, the voice
    // modes and the mod matrix: a starter set for Paul to replace. Each sets
    // every modulation source and mod slot in full, both slots wavetables.
    Patch {
        // Listen for: a wide, detuned pad, Osc A five unison copies and Osc B
        // three, spread across the stereo field; Osc A's Bend warp breathes
        // slowly with LFO 1 as Osc B's position drifts the other way. The
        // mod wheel opens filter 1. Listen for CPU with many notes held.
        key: "wide-bend-stack",
        name: "Wide Bend Stack",
        tags: &["pad", "wide", "unison", "detuned", "warp"],
        values: with_factory_wavetables![
            (OSC_A_WAVETABLE, table(TableChoice::RisingHarmonics)),
            (OSC_A_WT_POS, 0.8),
            (OSC_A_LEVEL, 0.8),
            (OSC_B_WAVETABLE, table(TableChoice::ResonantSaw)),
            (OSC_B_WT_POS, 0.3),
            (OSC_B_LEVEL, 0.5),
            (OSC_A_WARP_MODE, warp(WarpMode::Bend)),
            (OSC_A_WARP_AMOUNT, 0.35),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 5.0),
            (OSC_B_UNISON, 3.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 2_500.0),
            (FILT1_RESONANCE, 0.15),
            (FILT1_DRIVE, 0.1),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.2),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.4),
            (ENV1_DECAY, 1.2),
            (ENV1_SUSTAIN, 0.85),
            (ENV1_RELEASE, 1.5),
            (ENV2_ATTACK, 0.005),
            (ENV2_DECAY, 0.2),
            (ENV2_SUSTAIN, 1.0),
            (ENV2_RELEASE, 0.02),
            (ENV3_ATTACK, 0.005),
            (ENV3_DECAY, 0.2),
            (ENV3_SUSTAIN, 1.0),
            (ENV3_RELEASE, 0.02),
            (LFO1_RATE, 0.15),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Triangle)),
            (LFO2_RATE, 1.0),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 0.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO3_RATE, 1.0),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, mod_source(ModSource::Lfo1)),
            (MOD1_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD1_AMOUNT, 0.2),
            (MOD2_SOURCE, mod_source(ModSource::Lfo1)),
            (MOD2_DESTINATION, destination(ModDestination::OscBPosition)),
            (MOD2_AMOUNT, -0.15),
            (MOD3_SOURCE, mod_source(ModSource::Wheel)),
            (MOD3_DESTINATION, destination(ModDestination::Filter1Cutoff)),
            (MOD3_AMOUNT, 0.3),
            (MOD4_SOURCE, 0.0),
            (MOD4_DESTINATION, 0.0),
            (MOD4_AMOUNT, 0.0),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ],
    },
    Patch {
        // Listen for: a resonant bass line through filter 2, the ladder, whose
        // cutoff Env 2 snaps open and shut at each new phrase; Legato, so
        // overlapping notes change only the pitch and keep the envelopes
        // running. Osc A's Quantize warp adds a stepped grit, more with the
        // mod wheel; harder notes drive the ladder harder.
        key: "stepped-acid-line",
        name: "Stepped Acid Line",
        tags: &["bass", "acid", "resonant", "legato", "squelchy"],
        values: with_factory_wavetables![
            (OSC_A_WAVETABLE, table(TableChoice::ResonantSaw)),
            (OSC_A_WT_POS, 0.0),
            (OSC_A_LEVEL, 0.85),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 0.0),
            (OSC_B_LEVEL, 0.0),
            (OSC_A_WARP_MODE, warp(WarpMode::Quantize)),
            (OSC_A_WARP_AMOUNT, 0.45),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Legato)),
            (FILT1_CUTOFF, 12_000.0),
            (FILT1_RESONANCE, 0.0),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 400.0),
            (FILT2_RESONANCE, 0.75),
            (FILT2_DRIVE, 0.35),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(true)),
            (SUB_LEVEL, 0.5),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.002),
            (ENV1_DECAY, 0.3),
            (ENV1_SUSTAIN, 0.7),
            (ENV1_RELEASE, 0.08),
            (ENV2_ATTACK, 0.001),
            (ENV2_DECAY, 0.25),
            (ENV2_SUSTAIN, 0.0),
            (ENV2_RELEASE, 0.08),
            (ENV3_ATTACK, 0.005),
            (ENV3_DECAY, 0.2),
            (ENV3_SUSTAIN, 1.0),
            (ENV3_RELEASE, 0.02),
            (LFO1_RATE, 1.0),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO2_RATE, 1.0),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 0.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO3_RATE, 1.0),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, mod_source(ModSource::Env2)),
            (MOD1_DESTINATION, destination(ModDestination::Filter2Cutoff)),
            (MOD1_AMOUNT, 0.45),
            (MOD2_SOURCE, mod_source(ModSource::Velocity)),
            (MOD2_DESTINATION, destination(ModDestination::Filter2Drive)),
            (MOD2_AMOUNT, 0.3),
            (MOD3_SOURCE, mod_source(ModSource::Wheel)),
            (MOD3_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD3_AMOUNT, 0.4),
            (MOD4_SOURCE, 0.0),
            (MOD4_DESTINATION, 0.0),
            (MOD4_AMOUNT, 0.0),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ],
    },
    Patch {
        // Listen for: a bright mono lead, one note at a time, whose hard sync
        // sweeps down from bright as Env 3 falls at each note; the mod wheel
        // pushes the sync further, aftertouch opens filter 1, and LFO 2 moves
        // Osc A's position for a quick shimmer. Three unison copies of Osc A
        // spread it a little.
        key: "sync-sweep-lead",
        name: "Sync Sweep Lead",
        tags: &["lead", "sync", "bright", "mono", "sweeping"],
        values: with_factory_wavetables![
            (OSC_A_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_A_WT_POS, 0.6),
            (OSC_A_LEVEL, 0.85),
            (OSC_B_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_B_WT_POS, 1.0),
            (OSC_B_LEVEL, 0.3),
            (OSC_A_WARP_MODE, warp(WarpMode::Sync)),
            (OSC_A_WARP_AMOUNT, 0.25),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 3.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Mono)),
            (FILT1_CUTOFF, 6_000.0),
            (FILT1_RESONANCE, 0.2),
            (FILT1_DRIVE, 0.25),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.3),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.005),
            (ENV1_DECAY, 0.4),
            (ENV1_SUSTAIN, 0.8),
            (ENV1_RELEASE, 0.2),
            (ENV2_ATTACK, 0.005),
            (ENV2_DECAY, 0.2),
            (ENV2_SUSTAIN, 1.0),
            (ENV2_RELEASE, 0.02),
            (ENV3_ATTACK, 0.001),
            (ENV3_DECAY, 0.6),
            (ENV3_SUSTAIN, 0.2),
            (ENV3_RELEASE, 0.3),
            (LFO1_RATE, 1.0),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO2_RATE, 5.0),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 0.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Triangle)),
            (LFO3_RATE, 1.0),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, mod_source(ModSource::Env3)),
            (MOD1_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD1_AMOUNT, 0.5),
            (MOD2_SOURCE, mod_source(ModSource::Wheel)),
            (MOD2_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD2_AMOUNT, 0.25),
            (MOD3_SOURCE, mod_source(ModSource::Aftertouch)),
            (MOD3_DESTINATION, destination(ModDestination::Filter1Cutoff)),
            (MOD3_AMOUNT, 0.2),
            (MOD4_SOURCE, mod_source(ModSource::Lfo2)),
            (MOD4_DESTINATION, destination(ModDestination::OscAPosition)),
            (MOD4_AMOUNT, 0.08),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ],
    },
    Patch {
        // Listen for: a vocal pad whose vowel walks with LFO 1 and whose
        // formant drifts with LFO 2, through filter 1 and filter 2 in
        // parallel. Macro 1 pushes the formant up and Macro 2 opens filter 2;
        // both start at 0. Three unison copies of Osc A.
        key: "formant-vowel-morph",
        name: "Formant Vowel Morph",
        tags: &["pad", "vocal", "formant", "evolving", "macro"],
        values: with_factory_wavetables![
            (OSC_A_WAVETABLE, table(TableChoice::VowelWalk)),
            (OSC_A_WT_POS, 0.3),
            (OSC_A_LEVEL, 0.85),
            (OSC_B_WAVETABLE, table(TableChoice::VowelWalk)),
            (OSC_B_WT_POS, 0.7),
            (OSC_B_LEVEL, 0.4),
            (OSC_A_WARP_MODE, warp(WarpMode::Formant)),
            (OSC_A_WARP_AMOUNT, 0.3),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 3.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 5_000.0),
            (FILT1_RESONANCE, 0.1),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 1_200.0),
            (FILT2_RESONANCE, 0.3),
            (FILT2_DRIVE, 0.1),
            (FILT2_ROUTING, routing(FilterRouting::Parallel)),
            (FILT2_ON, enabled(true)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.03),
            (ENV1_ATTACK, 0.6),
            (ENV1_DECAY, 1.0),
            (ENV1_SUSTAIN, 0.9),
            (ENV1_RELEASE, 2.0),
            (ENV2_ATTACK, 0.005),
            (ENV2_DECAY, 0.2),
            (ENV2_SUSTAIN, 1.0),
            (ENV2_RELEASE, 0.02),
            (ENV3_ATTACK, 0.005),
            (ENV3_DECAY, 0.2),
            (ENV3_SUSTAIN, 1.0),
            (ENV3_RELEASE, 0.02),
            (LFO1_RATE, 0.2),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO2_RATE, 0.13),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 90.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Triangle)),
            (LFO3_RATE, 1.0),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, mod_source(ModSource::Lfo1)),
            (MOD1_DESTINATION, destination(ModDestination::OscAPosition)),
            (MOD1_AMOUNT, 0.25),
            (MOD2_SOURCE, mod_source(ModSource::Lfo2)),
            (MOD2_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD2_AMOUNT, 0.2),
            (MOD3_SOURCE, mod_source(ModSource::Macro1)),
            (MOD3_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD3_AMOUNT, 0.4),
            (MOD4_SOURCE, mod_source(ModSource::Macro2)),
            (MOD4_DESTINATION, destination(ModDestination::Filter2Cutoff)),
            (MOD4_AMOUNT, 0.3),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ],
    },
    Patch {
        // Listen for: a struck, glassy key: Osc A's sine phase-modulated by
        // Osc B's wave, which is not heard itself. Each note starts bright as
        // Env 2 falls, harder notes are brighter, and higher notes have less
        // FM, so the top keys alias less.
        key: "fm-glass-keys",
        name: "FM Glass Keys",
        tags: &["keys", "bell", "fm", "glassy", "velocity"],
        values: with_factory_wavetables![
            (OSC_A_WAVETABLE, table(TableChoice::SineToSquare)),
            (OSC_A_WT_POS, 0.0),
            (OSC_A_LEVEL, 0.9),
            (OSC_B_WAVETABLE, table(TableChoice::GlassHarmonics)),
            (OSC_B_WT_POS, 0.2),
            (OSC_B_LEVEL, 0.0),
            (OSC_A_WARP_MODE, warp(WarpMode::Fm)),
            (OSC_A_WARP_AMOUNT, 0.3),
            (OSC_B_WARP_MODE, warp(WarpMode::Off)),
            (OSC_B_WARP_AMOUNT, 0.0),
            (OSC_A_UNISON, 1.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 12_000.0),
            (FILT1_RESONANCE, 0.0),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 0.002),
            (ENV1_DECAY, 2.5),
            (ENV1_SUSTAIN, 0.15),
            (ENV1_RELEASE, 1.2),
            (ENV2_ATTACK, 0.001),
            (ENV2_DECAY, 0.8),
            (ENV2_SUSTAIN, 0.0),
            (ENV2_RELEASE, 0.5),
            (ENV3_ATTACK, 0.005),
            (ENV3_DECAY, 0.2),
            (ENV3_SUSTAIN, 1.0),
            (ENV3_RELEASE, 0.02),
            (LFO1_RATE, 1.0),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO2_RATE, 1.0),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 0.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO3_RATE, 1.0),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, mod_source(ModSource::Env2)),
            (MOD1_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD1_AMOUNT, 0.4),
            (MOD2_SOURCE, mod_source(ModSource::Velocity)),
            (MOD2_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD2_AMOUNT, 0.25),
            (MOD3_SOURCE, mod_source(ModSource::Key)),
            (MOD3_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD3_AMOUNT, -0.15),
            (MOD4_SOURCE, 0.0),
            (MOD4_DESTINATION, 0.0),
            (MOD4_AMOUNT, 0.0),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ],
    },
    Patch {
        // Listen for: a slow, bell-like pad whose overtones stretch out of
        // tune and back as LFO 3 moves Osc A's Spectral warp; Osc B's
        // position is drawn at random for each note, so no two notes match.
        // Aftertouch stretches Osc A further. Three unison copies of Osc A.
        key: "spectral-stretch-drift",
        name: "Spectral Stretch Drift",
        tags: &["pad", "spectral", "inharmonic", "shimmer", "wide"],
        values: with_factory_wavetables![
            (OSC_A_WAVETABLE, table(TableChoice::GlassHarmonics)),
            (OSC_A_WT_POS, 0.5),
            (OSC_A_LEVEL, 0.75),
            (OSC_B_WAVETABLE, table(TableChoice::StruckBell)),
            (OSC_B_WT_POS, 0.2),
            (OSC_B_LEVEL, 0.35),
            (OSC_A_WARP_MODE, warp(WarpMode::Spectral)),
            (OSC_A_WARP_AMOUNT, 0.35),
            (OSC_B_WARP_MODE, warp(WarpMode::Spectral)),
            (OSC_B_WARP_AMOUNT, 0.15),
            (OSC_A_UNISON, 3.0),
            (OSC_B_UNISON, 1.0),
            (VOICE_MODE, voice_mode(VoiceMode::Poly)),
            (FILT1_CUTOFF, 8_000.0),
            (FILT1_RESONANCE, 0.1),
            (FILT1_DRIVE, 0.0),
            (FILT1_TYPE, response(FilterType::LowPass)),
            (FILT2_CUTOFF, 20_000.0),
            (FILT2_RESONANCE, 0.0),
            (FILT2_DRIVE, 0.0),
            (FILT2_ROUTING, routing(FilterRouting::Series)),
            (FILT2_ON, enabled(false)),
            (SUB_LEVEL, 0.0),
            (NOISE_LEVEL, 0.0),
            (ENV1_ATTACK, 1.2),
            (ENV1_DECAY, 2.0),
            (ENV1_SUSTAIN, 0.85),
            (ENV1_RELEASE, 3.0),
            (ENV2_ATTACK, 0.005),
            (ENV2_DECAY, 0.2),
            (ENV2_SUSTAIN, 1.0),
            (ENV2_RELEASE, 0.02),
            (ENV3_ATTACK, 0.005),
            (ENV3_DECAY, 0.2),
            (ENV3_SUSTAIN, 1.0),
            (ENV3_RELEASE, 0.02),
            (LFO1_RATE, 1.0),
            (LFO1_DEPTH, 1.0),
            (LFO1_PHASE, 0.0),
            (LFO1_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO2_RATE, 1.0),
            (LFO2_DEPTH, 1.0),
            (LFO2_PHASE, 0.0),
            (LFO2_SHAPE, lfo_shape(LfoShape::Sine)),
            (LFO3_RATE, 0.07),
            (LFO3_DEPTH, 1.0),
            (LFO3_PHASE, 0.0),
            (LFO3_SHAPE, lfo_shape(LfoShape::Sine)),
            (MACRO1_VALUE, 0.0),
            (MACRO2_VALUE, 0.0),
            (MACRO3_VALUE, 0.0),
            (MACRO4_VALUE, 0.0),
            (MOD1_SOURCE, mod_source(ModSource::Lfo3)),
            (MOD1_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD1_AMOUNT, 0.25),
            (MOD2_SOURCE, mod_source(ModSource::Random)),
            (MOD2_DESTINATION, destination(ModDestination::OscBPosition)),
            (MOD2_AMOUNT, 0.3),
            (MOD3_SOURCE, mod_source(ModSource::Aftertouch)),
            (MOD3_DESTINATION, destination(ModDestination::OscAWarpAmount)),
            (MOD3_AMOUNT, 0.3),
            (MOD4_SOURCE, 0.0),
            (MOD4_DESTINATION, 0.0),
            (MOD4_AMOUNT, 0.0),
            (MOD5_SOURCE, 0.0),
            (MOD5_DESTINATION, 0.0),
            (MOD5_AMOUNT, 0.0),
            (MOD6_SOURCE, 0.0),
            (MOD6_DESTINATION, 0.0),
            (MOD6_AMOUNT, 0.0),
            (MOD7_SOURCE, 0.0),
            (MOD7_DESTINATION, 0.0),
            (MOD7_AMOUNT, 0.0),
            (MOD8_SOURCE, 0.0),
            (MOD8_DESTINATION, 0.0),
            (MOD8_AMOUNT, 0.0),
            (MOD9_SOURCE, 0.0),
            (MOD9_DESTINATION, 0.0),
            (MOD9_AMOUNT, 0.0),
            (MOD10_SOURCE, 0.0),
            (MOD10_DESTINATION, 0.0),
            (MOD10_AMOUNT, 0.0),
            (MOD11_SOURCE, 0.0),
            (MOD11_DESTINATION, 0.0),
            (MOD11_AMOUNT, 0.0),
            (MOD12_SOURCE, 0.0),
            (MOD12_DESTINATION, 0.0),
            (MOD12_AMOUNT, 0.0),
            (MOD13_SOURCE, 0.0),
            (MOD13_DESTINATION, 0.0),
            (MOD13_AMOUNT, 0.0),
            (MOD14_SOURCE, 0.0),
            (MOD14_DESTINATION, 0.0),
            (MOD14_AMOUNT, 0.0),
            (MOD15_SOURCE, 0.0),
            (MOD15_DESTINATION, 0.0),
            (MOD15_AMOUNT, 0.0),
            (MOD16_SOURCE, 0.0),
            (MOD16_DESTINATION, 0.0),
            (MOD16_AMOUNT, 0.0),
        ],
    },
];

/// [`PATCHES`] as AURA hands them to hosts. Built on first use, on the host's
/// main thread, never the audio thread.
pub fn factory_presets() -> &'static [FactoryPreset] {
    static PRESETS: LazyLock<Vec<FactoryPreset>> = LazyLock::new(|| {
        PATCHES
            .iter()
            .map(|patch| FactoryPreset {
                key: patch.key,
                name: patch.name,
                state: FactoryPresetState::Values(patch.values),
            })
            .collect()
    });
    &PRESETS
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use aura::apply_factory_preset;

    use super::*;
    use crate::test_support::{assert_finite, peak, render};
    use crate::{StratumParams, PARAM_KEYS};

    const SR: f64 = 48_000.0;

    /// Whether `text` is lowercase words joined by hyphens.
    fn is_kebab(text: &str) -> bool {
        !text.is_empty()
            && text.split('-').all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase()))
    }

    /// The first ten presets, which play both slots as wavetables; the five
    /// after them are granular.
    const WAVETABLE_PRESETS: usize = 10;

    /// Whether `id` is a mod slot's Source or Destination, both choices.
    fn is_mod_choice(id: u32) -> bool {
        (MOD1_SOURCE..=MOD16_AMOUNT).contains(&id) && id % 10 != 2
    }

    /// `patch`'s value for parameter `id`.
    fn value(patch: &Patch, id: u32) -> f64 {
        patch.values.iter().find(|(i, _)| *i == id).map(|(_, v)| *v).expect("a value")
    }

    #[test]
    fn there_are_twenty_one_each_with_its_own_key_name_and_tags() {
        assert_eq!(PATCHES.len(), 21);
        let keys: HashSet<_> = PATCHES.iter().map(|patch| patch.key).collect();
        let names: HashSet<_> = PATCHES.iter().map(|patch| patch.name).collect();
        assert_eq!(keys.len(), PATCHES.len(), "two presets share a key");
        assert_eq!(names.len(), PATCHES.len(), "two presets share a name");
        for patch in &PATCHES {
            assert!(is_kebab(patch.key), "key `{}`", patch.key);
            assert!(!patch.name.trim().is_empty(), "{} has no name", patch.key);
            assert!(!patch.tags.is_empty(), "{} has no tags", patch.key);
            for tag in patch.tags {
                assert!(is_kebab(tag), "{}: tag `{tag}`", patch.key);
            }
        }
    }

    /// AURA hands hosts the patches as they are written, in the same order.
    #[test]
    fn aura_gets_every_patch() {
        let presets = factory_presets();
        assert_eq!(presets.len(), PATCHES.len());
        for (preset, patch) in presets.iter().zip(&PATCHES) {
            assert_eq!((preset.key, preset.name), (patch.key, patch.name));
            assert!(
                matches!(preset.state, FactoryPresetState::Values(values) if std::ptr::eq(values, patch.values)),
                "{}",
                patch.key
            );
        }
    }

    /// Each preset sets every keyed parameter once, and nothing else: not
    /// Level, and no ID the plugin does not have.
    #[test]
    fn every_preset_sets_every_keyed_parameter_once_and_not_level() {
        let mut keyed: Vec<u32> = PARAM_KEYS.iter().map(|(id, _)| *id).collect();
        keyed.sort_unstable();
        for patch in &PATCHES {
            let mut ids: Vec<u32> = patch.values.iter().map(|(id, _)| *id).collect();
            ids.sort_unstable();
            assert_eq!(ids, keyed, "{}", patch.key);
        }
    }

    /// Each value is within its parameter's range, a whole choice where the
    /// parameter is a choice, and loads exactly as written. Level stays where
    /// it was.
    #[test]
    fn every_value_loads_as_written_and_level_stays() {
        for patch in &PATCHES {
            let params = StratumParams::default();
            params.set_plain(1000, 0.3);
            let preset = factory_presets().iter().find(|preset| preset.key == patch.key).expect("listed");
            assert!(apply_factory_preset(&params, preset), "{}", patch.key);
            for &(id, value) in patch.values {
                assert!(value.is_finite(), "{}: param {id} is {value}", patch.key);
                if matches!(
                    id,
                    OSC_A_WAVETABLE
                        | OSC_B_WAVETABLE
                        | OSC_A_TABLE_SOURCE
                        | OSC_B_TABLE_SOURCE
                        | OSC_A_WARP_MODE
                        | OSC_B_WARP_MODE
                        | OSC_A_UNISON
                        | OSC_B_UNISON
                        | VOICE_MODE
                        | FILT1_TYPE
                        | FILT2_ROUTING
                        | FILT2_ON
                        | REVERB_ON
                        | DELAY_ON
                        | GRAN_A_MODE
                        | GRAN_B_MODE
                        | GRAN_A_SOURCE
                        | GRAN_B_SOURCE
                        | GRAN_A_WINDOW
                        | GRAN_B_WINDOW
                        | GRAN_A_FREEZE
                        | GRAN_B_FREEZE
                        | LFO1_SHAPE
                        | LFO2_SHAPE
                        | LFO3_SHAPE
                ) || is_mod_choice(id)
                {
                    assert_eq!(value.fract(), 0.0, "{}: param {id} is {value}, not a choice", patch.key);
                }
                let got = params.get_plain(id).expect("a parameter the plugin has");
                assert!(
                    (got - value).abs() <= 1e-9 * value.abs().max(1.0),
                    "{}: param {id} loads as {got}, not {value}",
                    patch.key
                );
            }
            assert_eq!(params.get_plain(1000), Some(0.3), "{} moved Level", patch.key);
        }
    }

    /// The table and filter type a preset is written with are the ones the
    /// host shows: `table` and `response` give each choice's index.
    #[test]
    fn choices_load_by_name() {
        fn shown(key: &str, id: u32) -> String {
            let patch = PATCHES.iter().find(|patch| patch.key == key).expect("a preset");
            let value = patch.values.iter().find(|(i, _)| *i == id).map(|(_, v)| *v).expect("a value");
            StratumParams::default().format_value(id, value).unwrap_or_default()
        }
        assert_eq!(shown("round-sub-bass", OSC_A_WAVETABLE), "Sine to Square");
        assert_eq!(shown("drawbar-organ", OSC_A_WAVETABLE), "Organ Bars");
        assert_eq!(shown("drawbar-organ", OSC_B_WAVETABLE), "Octave Ladder");
        assert_eq!(shown("breathy-flute", OSC_A_WAVETABLE), "Noise to Tone");
        assert_eq!(shown("glass-bell-keys", OSC_B_WAVETABLE), "Glass Harmonics");
        assert_eq!(shown("breathy-flute", FILT1_TYPE), "Low Pass");
        assert_eq!(shown("frame-spray-shimmer", GRAN_A_MODE), "Granular");
        assert_eq!(shown("frame-spray-shimmer", GRAN_B_MODE), "Wavetable");
        assert_eq!(shown("frame-spray-shimmer", GRAN_A_SOURCE), "Wavetable");
        assert_eq!(shown("frozen-vowel-cloud", GRAN_A_WINDOW), "Gaussian");
        assert_eq!(shown("scattered-bell-grains", GRAN_B_WINDOW), "Percussive");
        assert_eq!(shown("drifting-comb-texture", GRAN_A_WINDOW), "Tukey");
        assert_eq!(shown("round-sub-bass", OSC_A_TABLE_SOURCE), "Factory");
        assert_eq!(shown("frame-spray-shimmer", OSC_B_TABLE_SOURCE), "Factory");
        assert_eq!(shown("round-sub-bass", OSC_A_WARP_MODE), "Off");
        assert_eq!(shown("drifting-comb-texture", OSC_B_WARP_MODE), "Off");
        assert_eq!(shown("round-sub-bass", VOICE_MODE), "Poly");
        assert_eq!(shown("round-sub-bass", FILT2_ROUTING), "Series");
        assert_eq!(shown("round-sub-bass", MOD1_SOURCE), "None");
        assert_eq!(shown("frozen-vowel-cloud", MOD16_DESTINATION), "None");
        assert_eq!(routing(FilterRouting::Parallel), 1.0);
        assert_eq!((enabled(false), enabled(true)), (0.0, 1.0));
        assert_eq!(warp(WarpMode::Quantize), 5.0);
        assert_eq!(voice_mode(VoiceMode::Legato), 2.0);
        assert_eq!(table(TableChoice::NoiseToTone), 15.0);
        assert_eq!(response(FilterType::Notch), 3.0);
        assert_eq!(mode(OscMode::Granular), 1.0);
        assert_eq!(source(GrainSource::Sample), 1.0);
        assert_eq!(window(Window::Percussive), 3.0);
        assert_eq!((freeze(false), freeze(true)), (0.0, 1.0));
        assert_eq!(shown("wide-bend-stack", OSC_A_WARP_MODE), "Bend");
        assert_eq!(shown("stepped-acid-line", OSC_A_WARP_MODE), "Quantize");
        assert_eq!(shown("stepped-acid-line", VOICE_MODE), "Legato");
        assert_eq!(shown("stepped-acid-line", MOD1_SOURCE), "Env 2");
        assert_eq!(shown("stepped-acid-line", MOD1_DESTINATION), "Filter 2 Cutoff");
        assert_eq!(shown("sync-sweep-lead", OSC_A_WARP_MODE), "Sync");
        assert_eq!(shown("sync-sweep-lead", VOICE_MODE), "Mono");
        assert_eq!(shown("sync-sweep-lead", MOD2_SOURCE), "Mod Wheel");
        assert_eq!(shown("sync-sweep-lead", LFO2_SHAPE), "Triangle");
        assert_eq!(shown("formant-vowel-morph", OSC_A_WARP_MODE), "Formant");
        assert_eq!(shown("formant-vowel-morph", FILT2_ROUTING), "Parallel");
        assert_eq!(shown("formant-vowel-morph", MOD3_SOURCE), "Macro 1");
        assert_eq!(shown("fm-glass-keys", OSC_A_WARP_MODE), "FM");
        assert_eq!(shown("fm-glass-keys", MOD1_DESTINATION), "Osc A Warp Amount");
        assert_eq!(shown("fm-glass-keys", MOD3_SOURCE), "Key");
        assert_eq!(shown("spectral-stretch-drift", OSC_B_WARP_MODE), "Spectral");
        assert_eq!(shown("spectral-stretch-drift", MOD2_SOURCE), "Random");
        assert_eq!(shown("spectral-stretch-drift", MOD2_DESTINATION), "Osc B Position");
        assert_eq!(mod_source(ModSource::None), 0.0);
        assert_eq!(mod_source(ModSource::Macro4), 15.0);
        assert_eq!(destination(ModDestination::None), 0.0);
        assert_eq!(destination(ModDestination::Lfo3Depth), 46.0);
    }

    /// The first fifteen leave both warps off, at their default amounts, so
    /// each sounds as it did before there were warps.
    #[test]
    fn the_first_fifteen_leave_both_warps_off() {
        let fresh = StratumParams::default();
        for patch in &PATCHES[..EARLIER_PRESETS] {
            for id in [OSC_A_WARP_MODE, OSC_A_WARP_AMOUNT, OSC_B_WARP_MODE, OSC_B_WARP_AMOUNT] {
                assert_eq!(Some(value(patch, id)), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
            assert_eq!(value(patch, OSC_A_WARP_MODE), warp(WarpMode::Off), "{}", patch.key);
            assert_eq!(value(patch, OSC_B_WARP_MODE), warp(WarpMode::Off), "{}", patch.key);
        }
    }

    /// The first fifteen play one unison copy of each oscillator, the
    /// default, so each sounds as it did before there was unison.
    #[test]
    fn the_first_fifteen_play_one_unison_copy() {
        let fresh = StratumParams::default();
        for patch in &PATCHES[..EARLIER_PRESETS] {
            for id in [OSC_A_UNISON, OSC_B_UNISON] {
                assert_eq!(value(patch, id), 1.0, "{}: param {id}", patch.key);
                assert_eq!(Some(value(patch, id)), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
        }
    }

    /// The first fifteen play in Poly, the default, so each sounds as it did
    /// before there were voice modes.
    #[test]
    fn the_first_fifteen_play_in_poly() {
        let fresh = StratumParams::default();
        for patch in &PATCHES[..EARLIER_PRESETS] {
            assert_eq!(value(patch, VOICE_MODE), voice_mode(VoiceMode::Poly), "{}", patch.key);
            assert_eq!(Some(value(patch, VOICE_MODE)), fresh.get_plain(VOICE_MODE), "{}", patch.key);
        }
    }

    /// The first fifteen leave every modulation source's settings at their
    /// defaults, so each sounds as it did before there were modulation
    /// sources, and one loaded after a sound that used them sets them back.
    #[test]
    fn the_first_fifteen_leave_the_modulation_sources_at_their_defaults() {
        let fresh = StratumParams::default();
        let ids = [ENV2_ATTACK, ENV2_DECAY, ENV2_SUSTAIN, ENV2_RELEASE, ENV3_ATTACK, ENV3_DECAY, ENV3_SUSTAIN]
            .into_iter()
            .chain([ENV3_RELEASE, LFO1_RATE, LFO1_DEPTH, LFO1_PHASE, LFO1_SHAPE, LFO2_RATE, LFO2_DEPTH])
            .chain([LFO2_PHASE, LFO2_SHAPE, LFO3_RATE, LFO3_DEPTH, LFO3_PHASE, LFO3_SHAPE])
            .chain([MACRO1_VALUE, MACRO2_VALUE, MACRO3_VALUE, MACRO4_VALUE]);
        for patch in &PATCHES[..EARLIER_PRESETS] {
            for id in ids.clone() {
                assert_eq!(Some(value(patch, id)), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
        }
        assert_eq!(lfo_shape(LfoShape::SampleAndHold), 5.0);
    }

    /// Every mod slot's Source, Destination and Amount, in order.
    const MOD_SLOTS: [[u32; 3]; 16] = [
        [MOD1_SOURCE, MOD1_DESTINATION, MOD1_AMOUNT],
        [MOD2_SOURCE, MOD2_DESTINATION, MOD2_AMOUNT],
        [MOD3_SOURCE, MOD3_DESTINATION, MOD3_AMOUNT],
        [MOD4_SOURCE, MOD4_DESTINATION, MOD4_AMOUNT],
        [MOD5_SOURCE, MOD5_DESTINATION, MOD5_AMOUNT],
        [MOD6_SOURCE, MOD6_DESTINATION, MOD6_AMOUNT],
        [MOD7_SOURCE, MOD7_DESTINATION, MOD7_AMOUNT],
        [MOD8_SOURCE, MOD8_DESTINATION, MOD8_AMOUNT],
        [MOD9_SOURCE, MOD9_DESTINATION, MOD9_AMOUNT],
        [MOD10_SOURCE, MOD10_DESTINATION, MOD10_AMOUNT],
        [MOD11_SOURCE, MOD11_DESTINATION, MOD11_AMOUNT],
        [MOD12_SOURCE, MOD12_DESTINATION, MOD12_AMOUNT],
        [MOD13_SOURCE, MOD13_DESTINATION, MOD13_AMOUNT],
        [MOD14_SOURCE, MOD14_DESTINATION, MOD14_AMOUNT],
        [MOD15_SOURCE, MOD15_DESTINATION, MOD15_AMOUNT],
        [MOD16_SOURCE, MOD16_DESTINATION, MOD16_AMOUNT],
    ];

    /// The first fifteen leave every mod slot empty, None to None at an
    /// amount of 0, so each sounds as it did before there was a mod matrix,
    /// and one loaded after a sound that used one empties it.
    #[test]
    fn the_first_fifteen_leave_every_mod_slot_empty() {
        let fresh = StratumParams::default();
        for patch in &PATCHES[..EARLIER_PRESETS] {
            for id in MOD_SLOTS.into_iter().flatten() {
                assert_eq!(value(patch, id), 0.0, "{}: param {id}", patch.key);
                assert_eq!(Some(value(patch, id)), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
        }
    }

    /// The first fifteen leave filter 2 off, with every setting at its
    /// default, so each sounds as it did before there was a filter 2.
    #[test]
    fn the_first_fifteen_leave_filter_2_off() {
        let fresh = StratumParams::default();
        for patch in &PATCHES[..EARLIER_PRESETS] {
            for id in [FILT2_CUTOFF, FILT2_RESONANCE, FILT2_DRIVE, FILT2_ROUTING, FILT2_ON] {
                assert_eq!(Some(value(patch, id)), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
            assert_eq!(value(patch, FILT2_ON), enabled(false), "{}", patch.key);
        }
    }

    /// Every preset leaves the delay and the reverb off, with every setting
    /// at its default, so each sounds as it did before there were effects,
    /// and a preset loaded after a sound that used them switches them off.
    #[test]
    fn every_preset_leaves_the_effects_off() {
        let fresh = StratumParams::default();
        let ids = [REVERB_SIZE, REVERB_DECAY, REVERB_TONE, REVERB_MIX, REVERB_ON]
            .into_iter()
            .chain([DELAY_TIME_MS, DELAY_FEEDBACK, DELAY_TONE, DELAY_MIX, DELAY_ON]);
        for patch in &PATCHES {
            for id in ids.clone() {
                assert_eq!(Some(value(patch, id)), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
            assert_eq!(value(patch, REVERB_ON), enabled(false), "{}", patch.key);
            assert_eq!(value(patch, DELAY_ON), enabled(false), "{}", patch.key);
        }
    }

    /// The first ten leave both slots wavetables, with every granular
    /// setting at its default, as they did before there were granular
    /// presets.
    #[test]
    fn the_first_ten_leave_both_slots_wavetables() {
        let fresh = StratumParams::default();
        for patch in &PATCHES[..WAVETABLE_PRESETS] {
            for &(id, value) in patch.values.iter().filter(|(id, _)| (200..300).contains(id)) {
                assert_eq!(Some(value), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
        }
    }

    /// Each granular preset plays at least one slot as a grain cloud. Every
    /// cloud reads its slot's wavetable, as no sample ships with the plugin,
    /// sprays its grains across the table's frames, and asks for no more
    /// grains at once than a note's pool holds, so none is held back and no
    /// preset asks for more than the granular CPU budget times.
    #[test]
    fn the_granular_presets_spray_frames_of_their_wavetables() {
        // Each slot's mode, grain source, size, density and frame spray.
        let slots = [
            (GRAN_A_MODE, GRAN_A_SOURCE, GRAN_A_SIZE_MS, GRAN_A_DENSITY, GRAN_A_FRAME_SPRAY),
            (GRAN_B_MODE, GRAN_B_SOURCE, GRAN_B_SIZE_MS, GRAN_B_DENSITY, GRAN_B_FRAME_SPRAY),
        ];
        let pool = f64::from(u32::try_from(crate::granular::MAX_GRAINS).expect("a small pool"));
        for patch in &PATCHES[WAVETABLE_PRESETS..EARLIER_PRESETS] {
            assert!(patch.tags.contains(&"granular"), "{} is not tagged granular", patch.key);
            let mut clouds = 0;
            for (mode_id, source_id, size_id, density_id, frame_spray_id) in slots {
                if value(patch, mode_id) != mode(OscMode::Granular) {
                    continue;
                }
                clouds += 1;
                assert_eq!(value(patch, source_id), source(GrainSource::Wavetable), "{}", patch.key);
                assert!(value(patch, frame_spray_id) > 0.0, "{}: no frame spray", patch.key);
                let overlap = value(patch, density_id) * value(patch, size_id) / 1000.0;
                assert!(overlap <= pool, "{}: {overlap} grains at once, past {pool}", patch.key);
            }
            assert!(clouds > 0, "{} plays no grains", patch.key);
        }
    }

    /// The six after the granular ones show off what came after the first
    /// fifteen: each warps Osc A by a mode of its own, so between them they
    /// play every warp mode but Off; and between them they play in unison,
    /// through filter 2 in series and in parallel, in Mono and in Legato.
    /// Each routes at least one mod slot, and between them they route every
    /// kind of modulation source. They play both slots as wavetables, with
    /// every granular setting at its default, from their factory tables.
    #[test]
    fn the_last_six_show_off_warps_unison_filter_2_voice_modes_and_the_matrix() {
        let fresh = StratumParams::default();
        let later = &PATCHES[EARLIER_PRESETS..];
        assert_eq!(later.len(), 6);

        let mut modes: Vec<f64> = later.iter().map(|patch| value(patch, OSC_A_WARP_MODE)).collect();
        modes.sort_by(f64::total_cmp);
        let every_mode =
            [WarpMode::Bend, WarpMode::Sync, WarpMode::Formant, WarpMode::Fm, WarpMode::Quantize, WarpMode::Spectral];
        assert_eq!(modes, every_mode.map(warp));

        assert!(later.iter().any(|patch| value(patch, OSC_A_UNISON) > 1.0 || value(patch, OSC_B_UNISON) > 1.0));
        for (name, kind) in [("series", routing(FilterRouting::Series)), ("parallel", routing(FilterRouting::Parallel))] {
            let through = |patch: &Patch| value(patch, FILT2_ON) == enabled(true) && value(patch, FILT2_ROUTING) == kind;
            assert!(later.iter().any(through), "none plays through filter 2 in {name}");
        }
        for (name, kind) in [("Mono", voice_mode(VoiceMode::Mono)), ("Legato", voice_mode(VoiceMode::Legato))] {
            assert!(later.iter().any(|patch| value(patch, VOICE_MODE) == kind), "none plays in {name}");
        }

        let mut sources = Vec::new();
        for patch in later {
            assert!(!patch.tags.contains(&"granular"), "{} is tagged granular", patch.key);
            for &(id, value) in patch.values.iter().filter(|(id, _)| (200..300).contains(id)) {
                assert_eq!(Some(value), fresh.get_plain(id), "{}: param {id}", patch.key);
            }
            for id in [OSC_A_TABLE_SOURCE, OSC_B_TABLE_SOURCE] {
                assert_eq!(value(patch, id), table_source(TableSource::Factory), "{}: param {id}", patch.key);
            }
            let routed: Vec<[f64; 3]> = MOD_SLOTS
                .into_iter()
                .map(|slot| slot.map(|id| value(patch, id)))
                .filter(|slot| *slot != [0.0; 3])
                .collect();
            assert!(!routed.is_empty(), "{} routes no mod slot", patch.key);
            for [from, to, amount] in routed {
                assert!(from != 0.0 && to != 0.0 && amount != 0.0, "{}: a slot half set", patch.key);
                sources.push(from);
            }
        }
        let kinds = [
            ModSource::Env2,
            ModSource::Env3,
            ModSource::Lfo1,
            ModSource::Lfo2,
            ModSource::Lfo3,
            ModSource::Random,
            ModSource::Velocity,
            ModSource::Key,
            ModSource::Wheel,
            ModSource::Aftertouch,
            ModSource::Macro1,
        ];
        for kind in kinds.map(mod_source) {
            assert!(sources.contains(&kind), "no preset routes source {kind}");
        }
    }

    /// No preset moves the amp envelope's times through the mod matrix: the
    /// release a preset sets is how long its notes take to end, as the host
    /// is told (`tail_length`) and [`every_preset_plays_and_lets_go`] checks.
    #[test]
    fn no_preset_moves_the_amp_envelope_times() {
        let times = [ModDestination::AmpAttack, ModDestination::AmpDecay, ModDestination::AmpRelease].map(destination);
        for patch in &PATCHES {
            for [_, to, _] in MOD_SLOTS {
                assert!(!times.contains(&value(patch, to)), "{}: param {to} moves an amp envelope time", patch.key);
            }
        }
    }

    /// Each preset plays a four-note chord that is heard, stays finite and
    /// within full scale, and goes back to silence after the notes are let go.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn every_preset_plays_and_lets_go() {
        let keys = [48i16, 55, 60, 64];
        // Half a second, so the slowest attack is half way up.
        let held = 24_000u32;
        let mut notes: Vec<NoteEvent> =
            (0i32..).zip(keys).map(|(id, key)| NoteEvent::on(0, id, key, 1.0)).collect();
        notes.extend((0i32..).zip(keys).map(|(id, key)| NoteEvent::off(held, id, key, 0.0)));
        for patch in &PATCHES {
            let params = StratumParams::default();
            let preset = factory_presets().iter().find(|preset| preset.key == patch.key).expect("listed");
            assert!(apply_factory_preset(&params, preset));
            let release = params.amp_release.value();
            let frames = held as usize + (f64::from(release) * SR) as usize + 4_800;
            let played = render(&params, SR, 512, &notes, &[], frames);
            assert_finite(&played.out, patch.key);
            let peak = peak(&played.out);
            // The quietest the voices' mix may be, lifted by the output gain
            // as everything else is; the top is full scale itself.
            assert!(peak > 0.005 * crate::OUTPUT_GAIN, "{}: peak {peak}, too quiet to hear", patch.key);
            assert!(peak <= 1.0, "{}: peak {peak}, past full scale", patch.key);
            assert_eq!(played.ends.len(), keys.len(), "{}: a note did not end", patch.key);
            let tail = &played.out[0][frames - 2_400..];
            assert!(tail.iter().all(|&s| s == 0.0), "{}: sound after the release", patch.key);
        }
    }

    /// What a CLAP host sees, through the real entry point and extensions: one
    /// preset provider whose "Factory" location lists every preset by name
    /// and key, and `preset-load` loading each by its key.
    #[cfg(feature = "clap")]
    #[test]
    fn a_clap_host_lists_and_loads_every_preset() {
        use std::ffi::{c_char, CStr, CString};
        use std::ptr;

        use aura::clap::__clap_sys as clap_sys;
        use clap_sys::ext::params::{clap_plugin_params, CLAP_EXT_PARAMS};
        use clap_sys::ext::preset_load::{clap_plugin_preset_load, CLAP_EXT_PRESET_LOAD};
        use clap_sys::factory::preset_discovery::{
            clap_preset_discovery_factory, clap_preset_discovery_indexer, clap_preset_discovery_location,
            clap_preset_discovery_location_kind, clap_preset_discovery_metadata_receiver,
            clap_preset_discovery_provider,
            CLAP_PRESET_DISCOVERY_FACTORY_ID, CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
            CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
        };
        use clap_sys::universal_plugin_id::clap_universal_plugin_id;
        use clap_sys::version::CLAP_VERSION;

        use crate::test_support::hosted::HostedPlugin;

        /// What the provider told the test indexer and receiver.
        #[derive(Default)]
        struct Seen {
            locations: Vec<(String, clap_preset_discovery_location_kind, u32)>,
            presets: Vec<(String, String)>,
            plugin_ids: Vec<String>,
            flags: Vec<u32>,
        }

        fn text(s: *const c_char) -> String {
            if s.is_null() {
                String::new()
            } else {
                // SAFETY: a non-null C string from the plugin, valid for the call.
                unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
            }
        }

        unsafe extern "C" fn declare_location(
            indexer: *const clap_preset_discovery_indexer,
            location: *const clap_preset_discovery_location,
        ) -> bool {
            // SAFETY: the indexer is the test's own, its data a live `Seen`.
            let seen = unsafe { &mut *(*indexer).indexer_data.cast::<Seen>() };
            // SAFETY: the plugin passes a valid location for the call.
            let location = unsafe { &*location };
            seen.locations.push((text(location.name), location.kind, location.flags));
            true
        }

        unsafe extern "C" fn begin_preset(
            receiver: *const clap_preset_discovery_metadata_receiver,
            name: *const c_char,
            load_key: *const c_char,
        ) -> bool {
            // SAFETY: the receiver is the test's own, its data a live `Seen`.
            let seen = unsafe { &mut *(*receiver).receiver_data.cast::<Seen>() };
            seen.presets.push((text(name), text(load_key)));
            true
        }

        unsafe extern "C" fn add_plugin_id(
            receiver: *const clap_preset_discovery_metadata_receiver,
            plugin_id: *const clap_universal_plugin_id,
        ) {
            // SAFETY: as in `begin_preset`, and the id is valid for the call.
            let seen = unsafe { &mut *(*receiver).receiver_data.cast::<Seen>() };
            let id = unsafe { &*plugin_id };
            seen.plugin_ids.push(format!("{}:{}", text(id.abi), text(id.id)));
        }

        unsafe extern "C" fn set_flags(receiver: *const clap_preset_discovery_metadata_receiver, flags: u32) {
            // SAFETY: as in `begin_preset`.
            let seen = unsafe { &mut *(*receiver).receiver_data.cast::<Seen>() };
            seen.flags.push(flags);
        }

        // Discovery, with no plugin instance, as a host's indexer does it.
        let mut seen = Seen::default();
        let name = CString::new("stratum test").unwrap();
        let empty = CString::new("").unwrap();
        let indexer = clap_preset_discovery_indexer {
            clap_version: CLAP_VERSION,
            name: name.as_ptr(),
            vendor: empty.as_ptr(),
            url: empty.as_ptr(),
            version: empty.as_ptr(),
            indexer_data: ptr::from_mut(&mut seen).cast(),
            declare_filetype: None,
            declare_location: Some(declare_location),
            declare_soundpack: None,
            get_extension: None,
        };
        let _instance = HostedPlugin::new(); // initialises the entry
        // SAFETY: CLAP calls in host order, every pointer checked before use;
        // the indexer and receiver outlive the provider, destroyed at the end.
        unsafe {
            let get_factory = crate::clap_entry.get_factory.expect("get_factory");
            let factory =
                get_factory(CLAP_PRESET_DISCOVERY_FACTORY_ID.as_ptr()).cast::<clap_preset_discovery_factory>();
            assert!(!factory.is_null(), "no preset-discovery factory");
            assert_eq!(((*factory).count.expect("count"))(factory), 1);
            let desc = ((*factory).get_descriptor.expect("get_descriptor"))(factory, 0);
            assert!(!desc.is_null(), "no provider descriptor");
            assert_eq!(text((*desc).id), "net.clisten4.stratum.presets");
            let provider: *const clap_preset_discovery_provider =
                ((*factory).create.expect("create"))(factory, &raw const indexer, (*desc).id);
            assert!(!provider.is_null(), "no provider");
            assert!(((*provider).init.expect("init"))(provider), "provider init failed");

            let receiver = clap_preset_discovery_metadata_receiver {
                receiver_data: ptr::from_mut(&mut seen).cast(),
                on_error: None,
                begin_preset: Some(begin_preset),
                add_plugin_id: Some(add_plugin_id),
                set_soundpack_id: None,
                set_flags: Some(set_flags),
                add_creator: None,
                set_description: None,
                set_timestamps: None,
                add_feature: None,
                add_extra_info: None,
            };
            let get_metadata = (*provider).get_metadata.expect("get_metadata");
            assert!(get_metadata(provider, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), &raw const receiver));
            ((*provider).destroy.expect("destroy"))(provider);
        }
        assert_eq!(
            seen.locations,
            [("Factory".to_owned(), CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT)]
        );
        let listed: Vec<(String, String)> =
            PATCHES.iter().map(|patch| (patch.name.to_owned(), patch.key.to_owned())).collect();
        assert_eq!(seen.presets, listed);
        assert!(seen.plugin_ids.iter().all(|id| id == "clap:net.clisten4.stratum"));
        assert_eq!(seen.plugin_ids.len(), PATCHES.len());
        assert!(seen.flags.iter().all(|&flags| flags == CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT));

        // Loading, into a plugin instance, by each key in turn.
        let host = HostedPlugin::new();
        let load: &clap_plugin_preset_load = host.extension(CLAP_EXT_PRESET_LOAD).expect("clap.preset-load");
        let params: &clap_plugin_params = host.extension(CLAP_EXT_PARAMS).expect("clap.params");
        for patch in &PATCHES {
            let key = CString::new(patch.key).unwrap();
            // SAFETY: a live plugin's own extensions, with valid pointers.
            unsafe {
                let from_location = load.from_location.expect("from_location");
                assert!(
                    from_location(host.plugin, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), key.as_ptr()),
                    "{} did not load",
                    patch.key
                );
                let get_value = params.get_value.expect("get_value");
                for &(id, value) in patch.values {
                    let mut got = f64::NAN;
                    assert!(get_value(host.plugin, id, &mut got), "{}: param {id}", patch.key);
                    assert!(
                        (got - value).abs() <= 1e-9 * value.abs().max(1.0),
                        "{}: param {id} is {got}, not {value}",
                        patch.key
                    );
                }
            }
        }
        let unknown = CString::new("no-such-preset").unwrap();
        // SAFETY: as above.
        let loaded = unsafe {
            let from_location = load.from_location.expect("from_location");
            from_location(host.plugin, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, ptr::null(), unknown.as_ptr())
        };
        assert!(!loaded, "an unknown key loaded");
    }
}
