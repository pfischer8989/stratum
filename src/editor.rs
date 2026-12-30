//! Stratum's editor: the faceplate (`ui/main.slint`). The controls that have a
//! parameter drive it (see [`param`]); the rest are placeholders for later
//! phases.
//!
//! A knob drag reaches the host as a normal parameter gesture: begin when the
//! knob is grabbed, a value for each move, end when it is let go. A click on a
//! key (a filter type or routing, an oscillator's mode or table source, a
//! grain source, a voice mode), a table stepper key, an oscillator's warp mode
//! name (which steps it on to the next mode), the LFO screen (which steps its
//! shape), a power LED or FREEZE is one whole gesture. Host automation,
//! presets and state loads move the controls: each frame the editor copies
//! every wired parameter's value from the host to its control.
//!
//! Each oscillator's LOAD key asks the system for a WAV file
//! (`src/file_chooser.rs`) and imports it as the slot's wavetable on a thread
//! of its own (`StratumParams::load_table`); once it has imported, the slot's
//! Table Source switches to Imported.
//!
//! The ENV and LFO sections each show one of three at a time, the envelope or
//! the LFO their keys pick: the knobs drive and show that one's parameters.
//! The MOD MATRIX edits its 16 slots through `ModMatrix` (`ui/widgets.slint`):
//! a step of a slot's source or destination is one whole gesture, and a drag
//! of its amount a gesture as a knob's is. A source's key dragged onto a knob
//! a slot can move routes the source there in the first free slot
//! ([`drop_source`]).
//!
//! The GRAIN section edits one slot at a time, the one its OSC A and OSC B
//! keys pick: its knobs, keys and FREEZE drive that slot's parameters and
//! show that slot's values. Its LOAD key asks the system for a WAV file
//! (`src/file_chooser.rs`) and loads it into the slot on a thread of its own
//! (`StratumParams::load_sample`); once it has loaded, the slot's grains read
//! it.
//!
//! Each frame the editor also draws what the screens and the meter show
//! ([`Screens`]): the oscillator screens from each slot's factory or imported
//! table (`src/displays.rs`), only when the table or position changed; the
//! grain screen from the source the GRAIN section's slot reads and the grains
//! the audio thread hands over (`src/grain_view.rs`); and the MASTER meter
//! from the output peak the audio thread hands over (`src/meter.rs`). The
//! filter screens draw their own responses, and the LFO screen its shape, in
//! `ui/main.slint`.

use std::path::Path;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aura::params::Params as _;
use aura::prelude::*;
use aura_editor::AuraSlintEditor;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::displays;
use crate::factory_tables::{factory_tables, TableChoice};
use crate::file_chooser::{self, Chosen, Open};
use crate::grain_view::{GrainPicture, Shown};
use crate::meter::Ballistics;
use crate::mod_matrix::{ModSource, MOD_SLOTS, TARGETS};
use crate::modulation::LfoShape;
use crate::sample::{LoadError, Sample};
use crate::table_import::{ImportError, Imported};
use crate::warp::WarpMode;
use crate::{StratumParams as Params, StratumParamsParamId as P};

slint::include_modules!();

/// The faceplate's design size in logical pixels, and the editor's size when
/// a new instance opens.
const DESIGN_SIZE: (u32, u32) = (1100, 700);
/// The smallest and largest editor sizes a host may set: half and double the
/// design size. `ui/main.slint` clamps its faceplate scale to the same range.
const MIN_SIZE: (u32, u32) = (DESIGN_SIZE.0 / 2, DESIGN_SIZE.1 / 2);
const MAX_SIZE: (u32, u32) = (DESIGN_SIZE.0 * 2, DESIGN_SIZE.1 * 2);

/// The parameter a faceplate control drives, or `None` for a placeholder.
fn param(control: Control) -> Option<P> {
    Some(match control {
        Control::Unwired => return None,
        Control::OscATable => P::OscATable,
        Control::OscATableSource => P::OscATableSource,
        Control::OscAPosition => P::OscAPosition,
        Control::OscALevel => P::OscALevel,
        Control::OscBTable => P::OscBTable,
        Control::OscBTableSource => P::OscBTableSource,
        Control::OscBPosition => P::OscBPosition,
        Control::OscBLevel => P::OscBLevel,
        Control::OscAWarpMode => P::OscAWarpMode,
        Control::OscAWarpAmount => P::OscAWarpAmount,
        Control::OscAUnison => P::OscAUnison,
        Control::OscBWarpMode => P::OscBWarpMode,
        Control::OscBWarpAmount => P::OscBWarpAmount,
        Control::OscBUnison => P::OscBUnison,
        Control::Filter1Type => P::Filt1Type,
        Control::Filter1Cutoff => P::Filt1Cutoff,
        Control::Filter1Resonance => P::Filt1Resonance,
        Control::Filter1Drive => P::Filt1Drive,
        Control::AmpAttack => P::AmpAttack,
        Control::AmpDecay => P::AmpDecay,
        Control::AmpSustain => P::AmpSustain,
        Control::AmpRelease => P::AmpRelease,
        Control::SubLevel => P::SubLevel,
        Control::NoiseLevel => P::NoiseLevel,
        Control::Level => P::Level,
        Control::OscAMode => P::GranAMode,
        Control::OscBMode => P::GranBMode,
        Control::GrainASource => P::GranASource,
        Control::GrainBSource => P::GranBSource,
        Control::GrainASize => P::GranASize,
        Control::GrainBSize => P::GranBSize,
        Control::GrainADensity => P::GranADensity,
        Control::GrainBDensity => P::GranBDensity,
        Control::GrainAPosition => P::GranAPosition,
        Control::GrainBPosition => P::GranBPosition,
        Control::GrainASpray => P::GranASpray,
        Control::GrainBSpray => P::GranBSpray,
        Control::GrainAFrameSpray => P::GranAFrameSpray,
        Control::GrainBFrameSpray => P::GranBFrameSpray,
        Control::GrainAPitch => P::GranAPitch,
        Control::GrainBPitch => P::GranBPitch,
        Control::GrainAScatter => P::GranAScatter,
        Control::GrainBScatter => P::GranBScatter,
        Control::GrainAWindow => P::GranAWindow,
        Control::GrainBWindow => P::GranBWindow,
        Control::GrainAFreeze => P::GranAFreeze,
        Control::GrainBFreeze => P::GranBFreeze,
        Control::Filter2Routing => P::Filt2Routing,
        Control::Filter2Cutoff => P::Filt2Cutoff,
        Control::Filter2Resonance => P::Filt2Resonance,
        Control::Filter2Drive => P::Filt2Drive,
        Control::Filter2On => P::Filt2On,
        Control::Env2Attack => P::Env2Attack,
        Control::Env2Decay => P::Env2Decay,
        Control::Env2Sustain => P::Env2Sustain,
        Control::Env2Release => P::Env2Release,
        Control::Env3Attack => P::Env3Attack,
        Control::Env3Decay => P::Env3Decay,
        Control::Env3Sustain => P::Env3Sustain,
        Control::Env3Release => P::Env3Release,
        Control::Lfo1Rate => P::Lfo1Rate,
        Control::Lfo1Depth => P::Lfo1Depth,
        Control::Lfo1Phase => P::Lfo1Phase,
        Control::Lfo1Shape => P::Lfo1Shape,
        Control::Lfo2Rate => P::Lfo2Rate,
        Control::Lfo2Depth => P::Lfo2Depth,
        Control::Lfo2Phase => P::Lfo2Phase,
        Control::Lfo2Shape => P::Lfo2Shape,
        Control::Lfo3Rate => P::Lfo3Rate,
        Control::Lfo3Depth => P::Lfo3Depth,
        Control::Lfo3Phase => P::Lfo3Phase,
        Control::Lfo3Shape => P::Lfo3Shape,
        Control::Macro1 => P::Macro1,
        Control::Macro2 => P::Macro2,
        Control::Macro3 => P::Macro3,
        Control::Macro4 => P::Macro4,
        Control::ReverbSize => P::ReverbSize,
        Control::ReverbDecay => P::ReverbDecay,
        Control::ReverbTone => P::ReverbTone,
        Control::ReverbMix => P::ReverbMix,
        Control::ReverbOn => P::ReverbOn,
        Control::DelayTime => P::DelayTime,
        Control::DelayFeedback => P::DelayFeedback,
        Control::DelayTone => P::DelayTone,
        Control::DelayMix => P::DelayMix,
        Control::DelayOn => P::DelayOn,
        Control::VoiceMode => P::VoiceMode,
    })
}

/// Which of three a section's keys picked: 1 or 2, else 0.
fn picked(key: i32) -> usize {
    usize::try_from(key).ok().filter(|&key| key < 3).unwrap_or(0)
}

/// The ENV section's envelopes, in the order its keys 1 to 3 pick them:
/// each one's Attack, Decay, Sustain and Release. ENV 1 is the amp envelope.
const ENVELOPES: [[P; 4]; 3] = [
    [P::AmpAttack, P::AmpDecay, P::AmpSustain, P::AmpRelease],
    [P::Env2Attack, P::Env2Decay, P::Env2Sustain, P::Env2Release],
    [P::Env3Attack, P::Env3Decay, P::Env3Sustain, P::Env3Release],
];

/// The LFO section's LFOs, in the order its keys 1 to 3 pick them: each
/// one's Rate, Depth, Phase and Shape.
const LFOS: [[P; 4]; 3] = [
    [P::Lfo1Rate, P::Lfo1Depth, P::Lfo1Phase, P::Lfo1Shape],
    [P::Lfo2Rate, P::Lfo2Depth, P::Lfo2Phase, P::Lfo2Shape],
    [P::Lfo3Rate, P::Lfo3Depth, P::Lfo3Phase, P::Lfo3Shape],
];

// ── The mod matrix ───────────────────────────────────────────────

/// A mod slot's Source, Destination and Amount, as `ModMatrix` in
/// `ui/widgets.slint` numbers them.
const SOURCE: i32 = 0;
const DESTINATION: i32 = 1;
const AMOUNT: i32 = 2;

/// The parameter that is field `field` (`SOURCE`, `DESTINATION` or
/// `AMOUNT`) of mod slot `slot`, from 0: slot 1's are 800, 801 and 802, and
/// each slot's are ten on from the one before.
fn mod_param(slot: i32, field: i32) -> Option<P> {
    let slot = u32::try_from(slot).ok().filter(|&slot| usize::try_from(slot).is_ok_and(|slot| slot < MOD_SLOTS))?;
    let field = u32::try_from(field).ok().filter(|&field| field <= 2)?;
    P::from_id(800 + 10 * slot + field)
}

/// The modulation sources as the Source parameters list them, each with the
/// name the faceplate gives it: on its key above the matrix, and in a slot.
const SOURCE_NAMES: [(&str, &str); 16] = [
    ("None", ""),
    ("Env 1", "ENV 1"),
    ("Env 2", "ENV 2"),
    ("Env 3", "ENV 3"),
    ("LFO 1", "LFO 1"),
    ("LFO 2", "LFO 2"),
    ("LFO 3", "LFO 3"),
    ("Random", "RAND"),
    ("Velocity", "VEL"),
    ("Key", "KEY"),
    ("Mod Wheel", "WHEEL"),
    ("Aftertouch", "TOUCH"),
    ("Macro 1", "M1"),
    ("Macro 2", "M2"),
    ("Macro 3", "M3"),
    ("Macro 4", "M4"),
];

/// The destinations as the Destination parameters list them, each with the
/// name a slot gives it: short enough for its 11 characters.
const DESTINATION_NAMES: [(&str, &str); 47] = [
    ("None", ""),
    ("Osc A Position", "A POSITION"),
    ("Osc A Warp Amount", "A WARP"),
    ("Osc A Level", "A LEVEL"),
    ("Osc B Position", "B POSITION"),
    ("Osc B Warp Amount", "B WARP"),
    ("Osc B Level", "B LEVEL"),
    ("Osc A Grain Size", "A SIZE"),
    ("Osc A Grain Density", "A DENSITY"),
    ("Osc A Grain Position", "A GRAIN POS"),
    ("Osc A Grain Spray", "A SPRAY"),
    ("Osc A Frame Spray", "A FRM SPRAY"),
    ("Osc A Grain Pitch", "A PITCH"),
    ("Osc A Pitch Scatter", "A SCATTER"),
    ("Osc B Grain Size", "B SIZE"),
    ("Osc B Grain Density", "B DENSITY"),
    ("Osc B Grain Position", "B GRAIN POS"),
    ("Osc B Grain Spray", "B SPRAY"),
    ("Osc B Frame Spray", "B FRM SPRAY"),
    ("Osc B Grain Pitch", "B PITCH"),
    ("Osc B Pitch Scatter", "B SCATTER"),
    ("Filter 1 Cutoff", "F1 CUTOFF"),
    ("Filter 1 Resonance", "F1 RES"),
    ("Filter 1 Drive", "F1 DRIVE"),
    ("Filter 2 Cutoff", "F2 CUTOFF"),
    ("Filter 2 Resonance", "F2 RES"),
    ("Filter 2 Drive", "F2 DRIVE"),
    ("Sub Level", "SUB LEVEL"),
    ("Noise Level", "NOISE LEVEL"),
    ("Amp Attack", "AMP ATTACK"),
    ("Amp Decay", "AMP DECAY"),
    ("Amp Sustain", "AMP SUSTAIN"),
    ("Amp Release", "AMP RELEASE"),
    ("Env 2 Attack", "E2 ATTACK"),
    ("Env 2 Decay", "E2 DECAY"),
    ("Env 2 Sustain", "E2 SUSTAIN"),
    ("Env 2 Release", "E2 RELEASE"),
    ("Env 3 Attack", "E3 ATTACK"),
    ("Env 3 Decay", "E3 DECAY"),
    ("Env 3 Sustain", "E3 SUSTAIN"),
    ("Env 3 Release", "E3 RELEASE"),
    ("LFO 1 Rate", "L1 RATE"),
    ("LFO 1 Depth", "L1 DEPTH"),
    ("LFO 2 Rate", "L2 RATE"),
    ("LFO 2 Depth", "L2 DEPTH"),
    ("LFO 3 Rate", "L3 RATE"),
    ("LFO 3 Depth", "L3 DEPTH"),
];

/// The faceplate's names for the sources, by Source choice index.
fn mod_source_names() -> Vec<String> {
    SOURCE_NAMES.iter().map(|&(_, shown)| shown.to_owned()).collect()
}

/// The faceplate's names for the destinations, by Destination choice index.
fn mod_destination_names() -> Vec<String> {
    DESTINATION_NAMES.iter().map(|&(_, shown)| shown.to_owned()).collect()
}

/// Mod slot `slot` (from 0) as the matrix shows it, from `plain`, each
/// parameter's value.
#[allow(clippy::cast_possible_truncation)]
fn mod_row(plain: impl Fn(P) -> f64, slot: usize) -> ModRow {
    let slot = i32::try_from(slot).unwrap_or(i32::MAX);
    let value = |field| mod_param(slot, field).map_or(0.0, &plain);
    ModRow {
        source: value(SOURCE).round() as i32,
        destination: value(DESTINATION).round() as i32,
        amount: value(AMOUNT) as f32,
    }
}

/// The Destination choice index of the parameter `control` drives, if a mod
/// slot can move it.
fn destination_of(control: Control) -> Option<i32> {
    let id = param(control)?.id();
    let index = TARGETS.iter().position(|target| target.id == id)?;
    i32::try_from(index + 1).ok()
}

/// The amount a route made by dragging a source onto a knob starts at.
const DROPPED_AMOUNT: f64 = 0.5;

/// A source's key let go over a knob: routes `source` (a Source choice
/// index) to the parameter `control` drives, at [`DROPPED_AMOUNT`], in the
/// first slot with no source, unless a slot routes it there already. Each of
/// the slot's three parameters is set as one whole gesture. The slot used,
/// if any.
fn drop_source(host: &Host, source: i32, control: Control) -> Option<usize> {
    let destination = destination_of(control)?;
    let sources = i32::try_from(ModSource::variant_count()).ok()?;
    if !(1..sources).contains(&source) {
        return None;
    }
    let rows: Vec<ModRow> = (0..MOD_SLOTS).map(|slot| mod_row(|p| host.plain(p), slot)).collect();
    if rows.iter().any(|row| row.source == source && row.destination == destination) {
        return None;
    }
    let slot = rows.iter().position(|row| row.source == 0)?;
    let index = i32::try_from(slot).ok()?;
    host.choose_param(mod_param(index, SOURCE)?, source);
    host.choose_param(mod_param(index, DESTINATION)?, destination);
    let amount = mod_param(index, AMOUNT)?;
    host.begin_param(amount);
    host.set_param(amount, (DROPPED_AMOUNT + 1.0) / 2.0);
    host.end_param(amount);
    Some(slot)
}

/// Copy the mod slots from the host to the matrix, each only if it changed.
fn sync_mod_slots(ctx: &PluginContext, shown: &ModelRc<ModRow>) {
    for slot in 0..MOD_SLOTS {
        let row = mod_row(|p| ctx.params.get_plain(p.id()).unwrap_or(0.0), slot);
        let same = shown.row_data(slot).is_some_and(|now| {
            now.source == row.source && now.destination == row.destination && (now.amount - row.amount).abs() <= 1.0e-4
        });
        if !same && slot < shown.row_count() {
            shown.set_row_data(slot, row);
        }
    }
}

/// One oscillator slot's parameters, as the oscillator and GRAIN sections show
/// them.
#[derive(Clone, Copy)]
struct Slot {
    name: &'static str,
    table: P,
    table_source: P,
    mode: P,
    source: P,
    size: P,
    density: P,
    position: P,
    spray: P,
    frame_spray: P,
    pitch: P,
    scatter: P,
    window: P,
    freeze: P,
    /// The key that picks the slot's table source.
    table_source_key: Control,
    /// The key that picks the slot's grain source.
    source_key: Control,
}

/// Osc A's and Osc B's, in the order the OSC A and OSC B keys pick them.
const SLOTS: [Slot; 2] = [
    Slot {
        name: "OSC A",
        table: P::OscATable,
        table_source: P::OscATableSource,
        mode: P::GranAMode,
        source: P::GranASource,
        size: P::GranASize,
        density: P::GranADensity,
        position: P::GranAPosition,
        spray: P::GranASpray,
        frame_spray: P::GranAFrameSpray,
        pitch: P::GranAPitch,
        scatter: P::GranAScatter,
        window: P::GranAWindow,
        freeze: P::GranAFreeze,
        table_source_key: Control::OscATableSource,
        source_key: Control::GrainASource,
    },
    Slot {
        name: "OSC B",
        table: P::OscBTable,
        table_source: P::OscBTableSource,
        mode: P::GranBMode,
        source: P::GranBSource,
        size: P::GranBSize,
        density: P::GranBDensity,
        position: P::GranBPosition,
        spray: P::GranBSpray,
        frame_spray: P::GranBFrameSpray,
        pitch: P::GranBPitch,
        scatter: P::GranBScatter,
        window: P::GranBWindow,
        freeze: P::GranBFreeze,
        table_source_key: Control::OscBTableSource,
        source_key: Control::GrainBSource,
    },
];

/// The slot the GRAIN section's keys picked: 1 for Osc B, else Osc A.
fn grain_slot(key: i32) -> usize {
    usize::from(key == 1)
}

/// What the GRAIN, ENV and LFO sections' keys picked, as their keys' indexes.
#[derive(Default)]
struct Picks {
    grain: AtomicI32,
    envelope: AtomicI32,
    lfo: AtomicI32,
}

/// Passes the faceplate's edits (`Gestures` in `ui/widgets.slint`) to the
/// host. Without a host bridge, as in a test, a value goes straight to the
/// parameters and there are no gestures.
#[derive(Clone)]
struct Host {
    ctx: PluginContext,
}

impl Host {
    fn begin(&self, control: Control) {
        if let Some(p) = param(control) {
            self.begin_param(p);
        }
    }

    fn begin_param(&self, p: P) {
        if let Some(bridge) = &self.ctx.bridge {
            bridge.begin_edit(p.id());
        }
    }

    /// `position` is the knob's position, 0 to 1: the normalized value.
    fn set(&self, control: Control, position: f64) {
        if let Some(p) = param(control) {
            self.set_param(p, position);
        }
    }

    fn set_param(&self, p: P, position: f64) {
        let normalized = position.clamp(0.0, 1.0);
        match &self.ctx.bridge {
            Some(bridge) => bridge.set_param(p.id(), normalized),
            None => self.ctx.params.set_normalized(p.id(), normalized),
        }
    }

    fn end(&self, control: Control) {
        if let Some(p) = param(control) {
            self.end_param(p);
        }
    }

    fn end_param(&self, p: P) {
        if let Some(bridge) = &self.ctx.bridge {
            bridge.end_edit(p.id());
        }
    }

    /// A key picked by a click, or a table stepped to: the choice at `index`
    /// in the parameter's list, as one whole gesture. FREEZE and the power
    /// LEDs are choices too: 0 for off, 1 for on.
    fn choose(&self, control: Control, index: i32) {
        if let Some(p) = param(control) {
            self.choose_param(p, index);
        }
    }

    fn choose_param(&self, p: P, index: i32) {
        let infos = self.ctx.params.param_infos();
        let Some(info) = infos.iter().find(|info| info.id == p.id()) else { return };
        self.begin_param(p);
        self.set_param(p, info.range.normalize(f64::from(index)));
        self.end_param(p);
    }

    /// The parameter's value, as the host has it, or 0 if there is none.
    fn plain(&self, p: P) -> f64 {
        self.ctx.params.get_plain(p.id()).unwrap_or(0.0)
    }
}

// ── Loading a sample or importing a wavetable ────────────────────

/// How long a screen says why a sample or wavetable did not load.
const FAILED_SHOWN: Duration = Duration::from_secs(8);

/// Where a sample load or wavetable import a LOAD key started has got to, for
/// one slot.
#[derive(Clone, Debug, Default, PartialEq)]
enum Load {
    #[default]
    Idle,
    /// The system's file chooser is open.
    Choosing,
    /// The file with this name is being read and decoded.
    Loading(String),
    /// It loaded: the editor switches the slot to read it, once.
    Loaded,
    /// It did not load, for this reason, at this time.
    Failed(String, Instant),
}

/// Each slot's sample load and wavetable import, shared by the editor and the
/// thread a load runs on. It outlives the window, so a load carries on when
/// the editor closes.
#[derive(Debug, Default)]
struct Loads {
    samples: [Load; 2],
    tables: [Load; 2],
    /// Whether a chooser is open or a load running: one at a time.
    busy: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Closes the editor's file chooser, if one is open, when the editor goes,
/// so the LOAD thread waiting on it ends without loading. A thread already
/// decoding a sample or building a wavetable still runs to its end: that,
/// like any detached plugin thread, is unsafe only if the host unloads the
/// plugin's binary while it runs.
struct CloseChooser(Arc<Open>);

impl CloseChooser {
    fn chooser(&self) -> Arc<Open> {
        Arc::clone(&self.0)
    }
}

impl Drop for CloseChooser {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// The GRAIN section's LOAD key, for slot `slot`: asks the user for a WAV file
/// with `chooser` and loads it into the slot, on a thread of its own, unless a
/// load is under way.
fn start_load(params: &Arc<Params>, loads: &Arc<Mutex<Loads>>, chooser: &Arc<Open>, slot: usize) {
    {
        let mut shared = lock(loads);
        if shared.busy {
            return;
        }
        shared.busy = true;
        shared.samples[slot] = Load::Choosing;
    }
    let (params, worker, chooser) = (Arc::clone(params), Arc::clone(loads), Arc::clone(chooser));
    let spawned = std::thread::Builder::new().name("stratum-sample-choose".into()).spawn(move || {
        let title = format!("Load a WAV sample into {}", if slot == 0 { "Osc A" } else { "Osc B" });
        let chosen = file_chooser::choose_wav(&title, &chooser);
        let load = load_chosen(&params, slot, chosen, |name| lock(&worker).samples[slot] = Load::Loading(name));
        let mut shared = lock(&worker);
        shared.samples[slot] = load;
        shared.busy = false;
    });
    if spawned.is_err() {
        let mut shared = lock(loads);
        shared.samples[slot] = Load::Failed("NO FILE CHOOSER".into(), Instant::now());
        shared.busy = false;
    }
}

/// Each oscillator's LOAD key, for slot `slot`: asks the user for a WAV file
/// with `chooser` and imports it as the slot's wavetable, on a thread of its
/// own, unless a chooser or load is under way.
fn start_table_import(params: &Arc<Params>, loads: &Arc<Mutex<Loads>>, chooser: &Arc<Open>, slot: usize) {
    {
        let mut shared = lock(loads);
        if shared.busy {
            return;
        }
        shared.busy = true;
        shared.tables[slot] = Load::Choosing;
    }
    let (params, worker, chooser) = (Arc::clone(params), Arc::clone(loads), Arc::clone(chooser));
    let spawned = std::thread::Builder::new().name("stratum-table-choose".into()).spawn(move || {
        let title = format!("Import a WAV wavetable into {}", if slot == 0 { "Osc A" } else { "Osc B" });
        let chosen = file_chooser::choose_wav(&title, &chooser);
        let load = import_chosen(&params, slot, chosen, |name| lock(&worker).tables[slot] = Load::Loading(name));
        let mut shared = lock(&worker);
        shared.tables[slot] = load;
        shared.busy = false;
    });
    if spawned.is_err() {
        let mut shared = lock(loads);
        shared.tables[slot] = Load::Failed("NO FILE CHOOSER".into(), Instant::now());
        shared.busy = false;
    }
}

/// Loads what the user chose into slot `slot`, telling `loading` the file's
/// name first, and waits for it: what the grain screen says next.
fn load_chosen(params: &Arc<Params>, slot: usize, chosen: Chosen, loading: impl FnOnce(String)) -> Load {
    let failed = |why: String| Load::Failed(why, Instant::now());
    match chosen {
        Chosen::File(path) => {
            loading(sample_name(&path));
            match Params::load_sample(params, slot, path).map(std::thread::JoinHandle::join) {
                Ok(Ok(Ok(_))) => Load::Loaded,
                Ok(Ok(Err(LoadError::Io(_)))) => failed("COULD NOT READ THE FILE".into()),
                Ok(Ok(Err(LoadError::Wav(why)))) => failed(why.to_string().to_uppercase()),
                Ok(Err(_)) | Err(_) => failed("THE LOADER STOPPED".into()),
            }
        }
        Chosen::Nothing => Load::Idle,
        Chosen::NoChooser => failed("NO FILE CHOOSER (ZENITY OR KDIALOG)".into()),
        Chosen::Failed(why) => failed(why.to_uppercase()),
    }
}

/// Imports what the user chose as slot `slot`'s wavetable, telling `loading`
/// the file's name first, and waits for it: what the oscillator screen says
/// next.
fn import_chosen(params: &Arc<Params>, slot: usize, chosen: Chosen, loading: impl FnOnce(String)) -> Load {
    let failed = |why: String| Load::Failed(why, Instant::now());
    match chosen {
        Chosen::File(path) => {
            loading(sample_name(&path));
            match Params::load_table(params, slot, path).map(std::thread::JoinHandle::join) {
                Ok(Ok(Ok(_))) => Load::Loaded,
                Ok(Ok(Err(ImportError::Io(_)))) => failed("COULD NOT READ THE FILE".into()),
                Ok(Ok(Err(ImportError::Wav(why)))) => failed(why.to_string().to_uppercase()),
                Ok(Ok(Err(ImportError::TooShort { .. }))) => failed("TOO SHORT (UNDER 2048 SAMPLES)".into()),
                Ok(Err(_)) | Err(_) => failed("THE IMPORTER STOPPED".into()),
            }
        }
        Chosen::Nothing => Load::Idle,
        Chosen::NoChooser => failed("NO FILE CHOOSER (ZENITY OR KDIALOG)".into()),
        Chosen::Failed(why) => failed(why.to_uppercase()),
    }
}

/// Once a sample has loaded into a slot, sets the slot's grains to read it,
/// as one whole gesture, if they read its table.
fn read_loaded_samples(host: &Host, loads: &Mutex<Loads>) {
    for (i, slot) in SLOTS.iter().enumerate() {
        let loaded = {
            let mut shared = lock(loads);
            let loaded = shared.samples[i] == Load::Loaded;
            if loaded {
                shared.samples[i] = Load::Idle;
            }
            loaded
        };
        if loaded && host.plain(slot.source) < 0.5 {
            host.choose(slot.source_key, 1);
        }
    }
}

/// Once a wavetable has imported into a slot, sets the slot's Table Source to
/// Imported, as one whole gesture, if it is on Factory.
fn read_loaded_tables(host: &Host, loads: &Mutex<Loads>) {
    for (i, slot) in SLOTS.iter().enumerate() {
        let loaded = {
            let mut shared = lock(loads);
            let loaded = shared.tables[i] == Load::Loaded;
            if loaded {
                shared.tables[i] = Load::Idle;
            }
            loaded
        };
        if loaded && host.plain(slot.table_source) < 0.5 {
            host.choose(slot.table_source_key, 1);
        }
    }
}

/// A sample's name as the faceplate shows it: its file's name, in capitals.
fn sample_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy()).to_uppercase()
}

/// `text` cut to `chars` characters, an ellipsis last if it was cut.
fn fit(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        text.to_owned()
    } else {
        let mut cut: String = text.chars().take(chars.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

// ── Screens ──────────────────────────────────────────────────────

/// The longest gap between two frames the meter treats as one run of
/// frames, in seconds. After a longer one, as when the editor opens again,
/// the peak waiting for it is stale and not shown. The grain screen's grains
/// go stale the same way.
const STALE_SECONDS: f32 = 0.5;

/// What the editor last drew on the screens and the meter. A new window
/// starts again from nothing.
#[derive(Default)]
struct Screens {
    osc_a: Option<Drawn>,
    osc_b: Option<Drawn>,
    grain: GrainScreen,
    meter: Ballistics,
    last_frame: Option<Instant>,
}

/// Which wavetable an oscillator screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShownTable {
    /// A factory table, by its index.
    Factory(usize),
    /// An imported table, by its ID.
    Imported(u32),
}

/// The table and position an oscillator screen shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drawn {
    table: ShownTable,
    position: f32,
}

/// How far a position moves before its screen is drawn again.
const POSITION_STEP: f32 = 1.0e-4;

/// The most characters an oscillator screen gives its table name (beside the
/// frame counter) and its bottom status line (beside "3D 2D SPEC").
const TABLE_NAME_CHARS: usize = 44;
const TABLE_NOTE_CHARS: usize = 50;

/// What an oscillator screen is redrawn with.
#[derive(Debug, Default, PartialEq)]
struct Redraw {
    /// The table's stack of frames, and how many frames it has.
    stack: Option<(displays::Stack, i32)>,
    /// The wave at the position.
    trace: Option<String>,
}

/// An imported table's name as the faceplate shows it, in capitals.
fn imported_display_name(imported: &Imported) -> String {
    let name = imported.name().trim();
    if name.is_empty() { "IMPORTED TABLE".to_owned() } else { name.to_uppercase() }
}

/// The table name an oscillator screen shows: the imported table's name when
/// `table_source` is Imported (`> 0`) and one is loaded, or the factory
/// table's name otherwise.
fn osc_table_name(table: i32, table_source: i32, imported: Option<&Imported>) -> String {
    if let Some(imported) = imported.filter(|imp| table_source > 0 && imp.table().is_some()) {
        return fit(&imported_display_name(imported), TABLE_NAME_CHARS);
    }
    let names = TableChoice::variant_names();
    let index = usize::try_from(table).unwrap_or(0).min(names.len() - 1);
    names[index].to_uppercase()
}

/// The bottom-left status line on an oscillator screen: an import under way or
/// failed first, then whether Imported is selected with no table loaded or an
/// imported table is held while Factory is selected.
fn table_note(wants_imported: bool, imported: Option<&Imported>, load: &Load, now: Instant) -> String {
    let has_table = imported.and_then(|imp| imp.table().map(|_| imported_display_name(imp)));
    let note = match load {
        Load::Choosing => "CHOOSING A WAV FILE…".to_owned(),
        Load::Loading(name) => format!("IMPORTING {name}…"),
        Load::Failed(why, at) if now.saturating_duration_since(*at) < FAILED_SHOWN => {
            format!("NOT IMPORTED: {why}")
        }
        _ => match (has_table, wants_imported) {
            (None, true) => "NO TABLE IMPORTED: PLAYING FACTORY".to_owned(),
            (Some(name), false) => format!("IMPORTED {name}"),
            _ => String::new(),
        },
    };
    let line: String = note.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    fit(&line, TABLE_NOTE_CHARS)
}

/// What an oscillator screen should be redrawn with, now that it is to show
/// either `imported` (when `table_source > 0` and an imported table is loaded)
/// or factory `table` (a choice index, kept to the factory tables), at
/// `position`: the stack when the table changed, and the trace when the table
/// or the position changed. `drawn` is what it shows, and is updated.
fn redraw(
    drawn: &mut Option<Drawn>,
    table: i32,
    table_source: i32,
    imported: Option<&Imported>,
    position: f32,
) -> Redraw {
    let tables = factory_tables();
    let factory = usize::try_from(table).unwrap_or(0).min(tables.len() - 1);
    let (shown, wavetable) = match imported.filter(|_| table_source > 0).and_then(|imp| Some((imp.id(), imp.table()?))) {
        Some((id, wavetable)) => (ShownTable::Imported(id), wavetable),
        None => (ShownTable::Factory(factory), &tables[factory]),
    };
    let new_table = drawn.is_none_or(|d| d.table != shown);
    let moved = drawn.is_some_and(|d| (d.position - position).abs() > POSITION_STEP);
    if !new_table && !moved {
        return Redraw::default();
    }
    *drawn = Some(Drawn { table: shown, position });
    let frames = i32::try_from(wavetable.frames()).unwrap_or(i32::MAX);
    Redraw {
        stack: new_table.then(|| (displays::stack(wavetable), frames)),
        trace: Some(displays::trace(wavetable, position)),
    }
}

/// The factory tables' names, in their order, as the table steppers show them.
fn table_names() -> Vec<String> {
    TableChoice::variant_names().iter().map(|name| name.to_uppercase()).collect()
}

/// The warp modes' names, in the Warp Mode parameters' order, as the
/// oscillators show them above their WARP knobs.
fn warp_names() -> Vec<String> {
    WarpMode::variant_names().iter().map(|name| name.to_uppercase()).collect()
}

/// Path strings as a Slint array.
fn strings(paths: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(paths.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// What the grain screen last showed.
#[derive(Default)]
struct GrainScreen {
    /// The source its picture was drawn from.
    source: Option<Source>,
    /// The grains drawn, or `None` before the first frame.
    grains: Option<Vec<Grain>>,
    /// When each slot's grains were last handed over.
    seen: [Option<Instant>; 2],
}

/// A source the grain screen draws.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    /// A factory table, by its index.
    Table(usize),
    /// An imported table, by its ID.
    ImportedTable(u32),
    /// A loaded sample, by its ID.
    Sample(u32),
}

/// The most characters the grain screen's top line gives the source's name,
/// beside the grain count, and its bottom line: its 238 px at 6 px a
/// character, less the margins.
const NAME_CHARS: usize = 25;
const NOTE_CHARS: usize = 36;

/// What the GRAIN section's slot is set to, for the grain screen.
struct Showing {
    granular: bool,
    /// Whether its Grain Source is its sample.
    wants_sample: bool,
    /// Its loaded sample's name, if it holds one.
    sample: Option<String>,
}

/// The line under the grain screen: how a load is going, or else what the
/// slot's grains read that the rest of the screen does not say.
fn grain_note(slot: usize, showing: &Showing, load: &Load, now: Instant) -> String {
    let note = match load {
        Load::Choosing => "CHOOSING A WAV FILE…".to_owned(),
        Load::Loading(name) => format!("LOADING {name}…"),
        Load::Failed(why, at) if now.saturating_duration_since(*at) < FAILED_SHOWN => format!("NOT LOADED: {why}"),
        _ => match (&showing.sample, showing.wants_sample) {
            (None, true) => "NO SAMPLE LOADED: READING THE TABLE".to_owned(),
            (Some(name), false) => format!("SAMPLE {name}"),
            _ if !showing.granular => format!("{} IS IN WAVETABLE MODE", SLOTS[slot].name),
            _ => String::new(),
        },
    };
    let line: String = note.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    fit(&line, NOTE_CHARS)
}

/// Where a grain stands on the grain screen, from its `id`: scattered up and
/// down the screen, the same place for as long as the grain sounds.
#[allow(clippy::cast_precision_loss)]
fn grain_base(id: u16) -> f32 {
    let scatter = u32::from(id).wrapping_mul(2_654_435_761) >> 16;
    48.0 + (scatter % 99) as f32
}

/// The grains as the grain screen draws them: each a bell at its place in
/// the source, as wide as `size` (the SIZE knob's position) sets, as tall and
/// bright as its window is now.
fn grain_bells(grains: &[Shown], size: f32) -> Vec<Grain> {
    let half = 5.0 + 12.0 * size.clamp(0.0, 1.0);
    let (left, right) = (half + 2.0, displays::GRAIN_WIDTH - half - 2.0);
    grains
        .iter()
        .map(|grain| {
            let x = (8.0 + (displays::GRAIN_WIDTH - 16.0) * grain.at).clamp(left, right);
            let base = grain_base(grain.id);
            let height = 6.0 + 12.0 * grain.level;
            Grain {
                bell: displays::bell(x, base, half, height).into(),
                x,
                y: base - height,
                level: 0.2 + 0.8 * grain.level,
            }
        })
        .collect()
}

/// What the grain screen shows for one slot, all of it.
struct GrainShown {
    granular: bool,
    /// The source its picture is drawn from.
    source: Source,
    /// The sample its grains read, if they read one.
    sample: Option<Arc<Sample>>,
    /// The imported table its grains read, if they read one; else `table`.
    imported_table: Option<Arc<Imported>>,
    table: usize,
    /// The source's name, fitted to the screen.
    name: String,
    note: String,
    spread: f32,
    head: f32,
    count: i32,
    grains: Vec<Grain>,
}

impl GrainShown {
    /// The source's picture.
    fn wave(&self) -> String {
        if let Some(sample) = &self.sample {
            displays::grain_sample(sample.samples())
        } else if let Some(table) = self.imported_table.as_ref().and_then(|imported| imported.table()) {
            displays::grain_table(table)
        } else {
            displays::grain_table(&factory_tables()[self.table])
        }
    }
}

/// What the grain screen shows for slot `slot` of `params`: `picture` is
/// the grains the audio thread last handed over for it, shown only if
/// `live`, and `load` is how the slot's load is going.
fn grain_shown(
    params: &Params,
    slot: usize,
    picture: &GrainPicture,
    live: bool,
    load: &Load,
    now: Instant,
) -> GrainShown {
    let keys = SLOTS[slot];
    let plain = |p: P| params.get_plain(p.id()).unwrap_or(0.0);
    let sample = params.samples.current(slot).filter(|sample| !sample.samples().is_empty());
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let table = (plain(keys.table).round().max(0.0) as usize).min(factory_tables().len() - 1);
    let showing = Showing {
        granular: plain(keys.mode) >= 0.5,
        wants_sample: plain(keys.source) >= 0.5,
        sample: sample.as_ref().map(|sample| sample_name(sample.path())),
    };
    let reading = sample.filter(|_| showing.wants_sample);
    let wants_imported = plain(keys.table_source) >= 0.5;
    let imported_table = if reading.is_none() && wants_imported {
        params.tables.current(slot).filter(|imported| imported.table().is_some())
    } else {
        None
    };
    let name = match (&reading, &showing.sample, &imported_table) {
        (Some(_), Some(name), _) => fit(name, NAME_CHARS),
        (None, _, Some(imported)) => fit(&imported_display_name(imported), NAME_CHARS),
        _ => TableChoice::variant_names()[table].to_uppercase(),
    };
    let source = if let Some(sample) = &reading {
        Source::Sample(sample.id())
    } else if let Some(imported) = &imported_table {
        Source::ImportedTable(imported.id())
    } else {
        Source::Table(table)
    };
    let picture = if live { *picture } else { GrainPicture::EMPTY };
    #[allow(clippy::cast_possible_truncation)]
    let spread = plain(if reading.is_some() { keys.spray } else { keys.frame_spray }) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let size = params.get_normalized(keys.size.id()).unwrap_or(0.0) as f32;
    GrainShown {
        granular: showing.granular,
        source,
        note: grain_note(slot, &showing, load, now),
        sample: reading,
        imported_table,
        table,
        name,
        spread,
        head: picture.head.unwrap_or(-1.0),
        count: i32::try_from(picture.active).unwrap_or(i32::MAX),
        grains: grain_bells(picture.grains(), size),
    }
}

/// Draw the grain screen for slot `slot` this frame.
fn draw_grains(ui: &AppWindow, params: &Params, screen: &mut GrainScreen, slot: usize, load: &Load) {
    let now = Instant::now();
    // Both slots' pictures are read, so the one not shown is never stale
    // when the keys switch to it.
    let mut pictures = [GrainPicture::EMPTY; 2];
    for (i, picture) in pictures.iter_mut().enumerate() {
        let (read, fresh) = params.grain_view.read(i);
        if fresh {
            screen.seen[i] = Some(now);
        }
        *picture = read;
    }
    let live = screen.seen[slot].is_some_and(|seen| now.duration_since(seen).as_secs_f32() <= STALE_SECONDS);
    let shown = grain_shown(params, slot, &pictures[slot], live, load, now);

    if screen.source != Some(shown.source) {
        screen.source = Some(shown.source);
        ui.set_grain_wave(shown.wave().into());
    }
    if ui.get_grain_source_name().as_str() != shown.name {
        ui.set_grain_source_name(shown.name.into());
    }
    if ui.get_grain_note().as_str() != shown.note {
        ui.set_grain_note(shown.note.into());
    }
    if ui.get_grain_granular() != shown.granular {
        ui.set_grain_granular(shown.granular);
    }
    if (ui.get_grain_spread() - shown.spread).abs() > 1.0e-4 {
        ui.set_grain_spread(shown.spread);
    }
    if (ui.get_grain_head() - shown.head).abs() > 1.0e-4 {
        ui.set_grain_head(shown.head);
    }
    if ui.get_grain_count() != shown.count {
        ui.set_grain_count(shown.count);
    }
    if screen.grains.as_ref() != Some(&shown.grains) {
        ui.set_grains(ModelRc::new(VecModel::from(shown.grains.clone())));
        screen.grains = Some(shown.grains);
    }
}

/// Draw both oscillator screens and the MASTER meter for this frame.
fn draw(ui: &AppWindow, params: &Params, screens: &mut Screens, table_loads: &[Load; 2]) {
    let now = Instant::now();
    let imported_a = params.tables.current(0);
    let table_a = ui.get_osc_a_table();
    let source_a = ui.get_osc_a_table_source();
    let Redraw { stack, trace } = redraw(
        &mut screens.osc_a,
        table_a,
        source_a,
        imported_a.as_deref(),
        ui.get_osc_a_position(),
    );
    if let Some((stack, frames)) = stack {
        ui.set_osc_a_lines(strings(stack.lines));
        ui.set_osc_a_skirts(strings(stack.skirts));
        ui.set_osc_a_frames(frames);
    }
    if let Some(trace) = trace {
        ui.set_osc_a_trace(trace.into());
    }
    let name_a = osc_table_name(table_a, source_a, imported_a.as_deref());
    if ui.get_osc_a_table_name().as_str() != name_a {
        ui.set_osc_a_table_name(name_a.into());
    }
    let note_a = table_note(source_a > 0, imported_a.as_deref(), &table_loads[0], now);
    if ui.get_osc_a_table_note().as_str() != note_a {
        ui.set_osc_a_table_note(note_a.into());
    }

    let imported_b = params.tables.current(1);
    let table_b = ui.get_osc_b_table();
    let source_b = ui.get_osc_b_table_source();
    let Redraw { stack, trace } = redraw(
        &mut screens.osc_b,
        table_b,
        source_b,
        imported_b.as_deref(),
        ui.get_osc_b_position(),
    );
    if let Some((stack, frames)) = stack {
        ui.set_osc_b_lines(strings(stack.lines));
        ui.set_osc_b_skirts(strings(stack.skirts));
        ui.set_osc_b_frames(frames);
    }
    if let Some(trace) = trace {
        ui.set_osc_b_trace(trace.into());
    }
    let name_b = osc_table_name(table_b, source_b, imported_b.as_deref());
    if ui.get_osc_b_table_name().as_str() != name_b {
        ui.set_osc_b_table_name(name_b.into());
    }
    let note_b = table_note(source_b > 0, imported_b.as_deref(), &table_loads[1], now);
    if ui.get_osc_b_table_note().as_str() != note_b {
        ui.set_osc_b_table_note(note_b.into());
    }

    // The output is the same on both channels, so both show the one peak.
    let seconds = screens.last_frame.map(|last| now.duration_since(last).as_secs_f32());
    screens.last_frame = Some(now);
    let peak = params.meter.take();
    let peak = if seconds.is_some_and(|s| s <= STALE_SECONDS) { peak } else { 0.0 };
    screens.meter.update(peak, seconds.unwrap_or(0.0));
    let (lit, held) = (screens.meter.lit(), screens.meter.held());
    if (lit - ui.get_meter_left()).abs() > 1.0e-3 || (lit - ui.get_meter_right()).abs() > 1.0e-3 {
        ui.set_meter_left(lit);
        ui.set_meter_right(lit);
    }
    if (held - ui.get_meter_hold()).abs() > 1.0e-3 {
        ui.set_meter_hold(held);
    }
}

pub fn create_editor(params: Arc<Params>) -> Option<Box<dyn Editor>> {
    // Counts drawn frames for the Linux first-frame guard (`first_frame.rs`).
    let frames = Arc::new(AtomicU64::new(0));
    let frame_counter = Arc::clone(&frames);
    // Only the editor's own thread draws; the lock is never contended.
    let screens = Arc::new(Mutex::new(Screens::default()));
    let new_window = Arc::clone(&screens);
    // What the GRAIN, ENV and LFO sections' keys picked, kept while the
    // editor is closed. A new instance starts on Osc A, ENV 1 and LFO 1.
    let picks_kept = Arc::new(Picks::default());
    let picks_shown = Arc::clone(&picks_kept);
    let loads = Arc::new(Mutex::new(Loads::default()));
    let frame_loads = Arc::clone(&loads);
    let closer = CloseChooser(Arc::new(Open::default()));
    let loader_params = Arc::clone(&params);

    // Resizable: the host may set any size from MIN_SIZE to MAX_SIZE. AURA
    // gives the Slint window that size, and the faceplate (ui/main.slint)
    // scales itself to fit it.
    Some(crate::first_frame::guard(
        AuraSlintEditor::new(
            DESIGN_SIZE,
            move |ctx| {
                let ui = AppWindow::new().expect("slint component");
                ui.set_table_names(strings(table_names()));
                ui.set_warp_names(strings(warp_names()));
                ui.set_mod_source_names(strings(mod_source_names()));
                ui.set_mod_destination_names(strings(mod_destination_names()));
                ui.set_mod_slots(ModelRc::new(VecModel::from(vec![ModRow::default(); MOD_SLOTS])));
                ui.set_lfo_shape_count(i32::try_from(LfoShape::variant_count()).unwrap_or(1));
                ui.set_grain_slot(picks_kept.grain.load(Ordering::Relaxed));
                ui.set_envelope(picks_kept.envelope.load(Ordering::Relaxed));
                ui.set_lfo(picks_kept.lfo.load(Ordering::Relaxed));
                // A new window shows the stand-ins until it is drawn.
                *new_window.lock().unwrap_or_else(PoisonError::into_inner) = Screens::default();

                let host = Host { ctx };
                let gestures = ui.global::<Gestures>();
                gestures.on_began({
                    let host = host.clone();
                    move |control| host.begin(control)
                });
                gestures.on_moved({
                    let host = host.clone();
                    move |control, position| host.set(control, f64::from(position))
                });
                gestures.on_ended({
                    let host = host.clone();
                    move |control| host.end(control)
                });
                gestures.on_chosen({
                    let host = host.clone();
                    move |control, index| host.choose(control, index)
                });
                let matrix = ui.global::<ModMatrix>();
                matrix.on_chosen({
                    let host = host.clone();
                    move |slot, field, index| {
                        if let Some(p) = mod_param(slot, field).filter(|_| field != AMOUNT) {
                            host.choose_param(p, index);
                        }
                    }
                });
                matrix.on_began({
                    let host = host.clone();
                    move |slot| {
                        if let Some(p) = mod_param(slot, AMOUNT) {
                            host.begin_param(p);
                        }
                    }
                });
                matrix.on_moved({
                    let host = host.clone();
                    move |slot, position| {
                        if let Some(p) = mod_param(slot, AMOUNT) {
                            host.set_param(p, f64::from(position));
                        }
                    }
                });
                matrix.on_ended({
                    let host = host.clone();
                    move |slot| {
                        if let Some(p) = mod_param(slot, AMOUNT) {
                            host.end_param(p);
                        }
                    }
                });
                matrix.on_accepts(|control| destination_of(control).is_some());
                matrix.on_dropped(move |source, control| {
                    drop_source(&host, source, control);
                });
                ui.global::<SampleLoad>().on_load({
                    let (params, loads, chooser) = (Arc::clone(&loader_params), Arc::clone(&loads), closer.chooser());
                    move |slot| start_load(&params, &loads, &chooser, grain_slot(slot))
                });
                ui.global::<TableImport>().on_load({
                    let (params, loads, chooser) = (Arc::clone(&loader_params), Arc::clone(&loads), closer.chooser());
                    move |slot| start_table_import(&params, &loads, &chooser, grain_slot(slot))
                });

                ui
            },
            move |ui, ctx| {
                frame_counter.fetch_add(1, Ordering::Relaxed);

                sync_choice(ctx, P::OscATable, ui.get_osc_a_table(), |v| ui.set_osc_a_table(v));
                sync_choice(ctx, P::OscATableSource, ui.get_osc_a_table_source(), |v| ui.set_osc_a_table_source(v));
                sync_choice(ctx, P::GranAMode, ui.get_osc_a_mode(), |v| ui.set_osc_a_mode(v));
                sync_knob(ctx, P::OscAPosition, ui.get_osc_a_position(), |v| ui.set_osc_a_position(v));
                sync_choice(ctx, P::OscAWarpMode, ui.get_osc_a_warp_mode(), |v| ui.set_osc_a_warp_mode(v));
                sync_knob(ctx, P::OscAWarpAmount, ui.get_osc_a_warp(), |v| ui.set_osc_a_warp(v));
                sync_knob(ctx, P::OscAUnison, ui.get_osc_a_unison(), |v| ui.set_osc_a_unison(v));
                sync_knob(ctx, P::OscALevel, ui.get_osc_a_level(), |v| ui.set_osc_a_level(v));
                sync_choice(ctx, P::OscBTable, ui.get_osc_b_table(), |v| ui.set_osc_b_table(v));
                sync_choice(ctx, P::OscBTableSource, ui.get_osc_b_table_source(), |v| ui.set_osc_b_table_source(v));
                sync_choice(ctx, P::GranBMode, ui.get_osc_b_mode(), |v| ui.set_osc_b_mode(v));
                sync_knob(ctx, P::OscBPosition, ui.get_osc_b_position(), |v| ui.set_osc_b_position(v));
                sync_choice(ctx, P::OscBWarpMode, ui.get_osc_b_warp_mode(), |v| ui.set_osc_b_warp_mode(v));
                sync_knob(ctx, P::OscBWarpAmount, ui.get_osc_b_warp(), |v| ui.set_osc_b_warp(v));
                sync_knob(ctx, P::OscBUnison, ui.get_osc_b_unison(), |v| ui.set_osc_b_unison(v));
                sync_knob(ctx, P::OscBLevel, ui.get_osc_b_level(), |v| ui.set_osc_b_level(v));
                sync_knob(ctx, P::SubLevel, ui.get_sub_level(), |v| ui.set_sub_level(v));
                sync_knob(ctx, P::NoiseLevel, ui.get_noise_level(), |v| ui.set_noise_level(v));
                sync_choice(ctx, P::Filt1Type, ui.get_filter_1_type(), |v| ui.set_filter_1_type(v));
                sync_knob(ctx, P::Filt1Cutoff, ui.get_filter_1_cutoff(), |v| ui.set_filter_1_cutoff(v));
                sync_knob(ctx, P::Filt1Resonance, ui.get_filter_1_resonance(), |v| {
                    ui.set_filter_1_resonance(v);
                });
                sync_knob(ctx, P::Filt1Drive, ui.get_filter_1_drive(), |v| ui.set_filter_1_drive(v));
                sync_choice(ctx, P::Filt2Routing, ui.get_filter_2_routing(), |v| ui.set_filter_2_routing(v));
                sync_knob(ctx, P::Filt2Cutoff, ui.get_filter_2_cutoff(), |v| ui.set_filter_2_cutoff(v));
                sync_knob(ctx, P::Filt2Resonance, ui.get_filter_2_resonance(), |v| {
                    ui.set_filter_2_resonance(v);
                });
                sync_knob(ctx, P::Filt2Drive, ui.get_filter_2_drive(), |v| ui.set_filter_2_drive(v));
                sync_switch(ctx, P::Filt2On, ui.get_filter_2_on(), |v| ui.set_filter_2_on(v));
                sync_knob(ctx, P::Macro1, ui.get_macro_1(), |v| ui.set_macro_1(v));
                sync_knob(ctx, P::Macro2, ui.get_macro_2(), |v| ui.set_macro_2(v));
                sync_knob(ctx, P::Macro3, ui.get_macro_3(), |v| ui.set_macro_3(v));
                sync_knob(ctx, P::Macro4, ui.get_macro_4(), |v| ui.set_macro_4(v));
                sync_knob(ctx, P::ReverbSize, ui.get_reverb_size(), |v| ui.set_reverb_size(v));
                sync_knob(ctx, P::ReverbDecay, ui.get_reverb_decay(), |v| ui.set_reverb_decay(v));
                sync_knob(ctx, P::ReverbTone, ui.get_reverb_tone(), |v| ui.set_reverb_tone(v));
                sync_knob(ctx, P::ReverbMix, ui.get_reverb_mix(), |v| ui.set_reverb_mix(v));
                sync_switch(ctx, P::ReverbOn, ui.get_reverb_on(), |v| ui.set_reverb_on(v));
                sync_knob(ctx, P::DelayTime, ui.get_delay_time(), |v| ui.set_delay_time(v));
                sync_knob(ctx, P::DelayFeedback, ui.get_delay_feedback(), |v| ui.set_delay_feedback(v));
                sync_knob(ctx, P::DelayTone, ui.get_delay_tone(), |v| ui.set_delay_tone(v));
                sync_knob(ctx, P::DelayMix, ui.get_delay_mix(), |v| ui.set_delay_mix(v));
                sync_switch(ctx, P::DelayOn, ui.get_delay_on(), |v| ui.set_delay_on(v));
                sync_choice(ctx, P::VoiceMode, ui.get_voice_mode(), |v| ui.set_voice_mode(v));
                sync_knob(ctx, P::Level, ui.get_level(), |v| ui.set_level(v));
                sync_mod_slots(ctx, &ui.get_mod_slots());

                // The ENV and LFO sections show the envelope and the LFO
                // their keys picked.
                picks_shown.envelope.store(ui.get_envelope(), Ordering::Relaxed);
                let [attack, decay, sustain, release] = ENVELOPES[picked(ui.get_envelope())];
                sync_knob(ctx, attack, ui.get_env_attack(), |v| ui.set_env_attack(v));
                sync_knob(ctx, decay, ui.get_env_decay(), |v| ui.set_env_decay(v));
                sync_knob(ctx, sustain, ui.get_env_sustain(), |v| ui.set_env_sustain(v));
                sync_knob(ctx, release, ui.get_env_release(), |v| ui.set_env_release(v));
                picks_shown.lfo.store(ui.get_lfo(), Ordering::Relaxed);
                let [rate, depth, phase, shape] = LFOS[picked(ui.get_lfo())];
                sync_knob(ctx, rate, ui.get_lfo_rate(), |v| ui.set_lfo_rate(v));
                sync_knob(ctx, depth, ui.get_lfo_depth(), |v| ui.set_lfo_depth(v));
                sync_knob(ctx, phase, ui.get_lfo_phase(), |v| ui.set_lfo_phase(v));
                sync_choice(ctx, shape, ui.get_lfo_shape(), |v| ui.set_lfo_shape(v));

                // The GRAIN section shows the slot its keys picked.
                let slot = grain_slot(ui.get_grain_slot());
                picks_shown.grain.store(ui.get_grain_slot(), Ordering::Relaxed);
                let keys = SLOTS[slot];
                sync_choice(ctx, keys.source, ui.get_grain_source(), |v| ui.set_grain_source(v));
                sync_knob(ctx, keys.size, ui.get_grain_size(), |v| ui.set_grain_size(v));
                sync_knob(ctx, keys.density, ui.get_grain_density(), |v| ui.set_grain_density(v));
                sync_knob(ctx, keys.position, ui.get_grain_position(), |v| ui.set_grain_position(v));
                sync_knob(ctx, keys.spray, ui.get_grain_spray(), |v| ui.set_grain_spray(v));
                sync_knob(ctx, keys.frame_spray, ui.get_grain_frame_spray(), |v| ui.set_grain_frame_spray(v));
                sync_knob(ctx, keys.pitch, ui.get_grain_pitch(), |v| ui.set_grain_pitch(v));
                sync_knob(ctx, keys.scatter, ui.get_grain_scatter(), |v| ui.set_grain_scatter(v));
                sync_knob(ctx, keys.window, ui.get_grain_window(), |v| ui.set_grain_window(v));
                sync_switch(ctx, keys.freeze, ui.get_frozen(), |v| ui.set_frozen(v));

                let host = Host { ctx: ctx.clone() };
                read_loaded_samples(&host, &frame_loads);
                read_loaded_tables(&host, &frame_loads);
                let (sample_load, table_loads) = {
                    let shared = lock(&frame_loads);
                    (shared.samples[slot].clone(), shared.tables.clone())
                };
                let mut screens = screens.lock().unwrap_or_else(PoisonError::into_inner);
                draw(ui, &params, &mut screens, &table_loads);
                draw_grains(ui, &params, &mut screens.grain, slot, &sample_load);
                let _ = Params::restore_samples_in_background(&params);
            },
        )
        .resizable(true)
        .with_min_size(MIN_SIZE)
        .with_max_size(MAX_SIZE)
        .into_editor(),
        frames,
    ))
}

/// Copy a parameter's normalized value from the host to its knob. A knob
/// being dragged has already set the same value, so the copy does not fight
/// the drag.
fn sync_knob(ctx: &PluginContext, p: P, current: f32, set: impl FnOnce(f32)) {
    let Some(v) = ctx.params.get_normalized(p.id()) else { return };
    #[allow(clippy::cast_possible_truncation)]
    let v = v as f32;
    if (v - current).abs() > 1.0e-4 {
        set(v);
    }
}

/// Copy a choice parameter's index from the host to its keys.
fn sync_choice(ctx: &PluginContext, p: P, current: i32, set: impl FnOnce(i32)) {
    let Some(v) = ctx.params.get_plain(p.id()) else { return };
    #[allow(clippy::cast_possible_truncation)]
    let v = v.round() as i32;
    if v != current {
        set(v);
    }
}

/// Copy an on/off parameter from the host to its key.
fn sync_switch(ctx: &PluginContext, p: P, current: bool, set: impl FnOnce(bool)) {
    let Some(v) = ctx.params.get_plain(p.id()) else { return };
    let on = v >= 0.5;
    if on != current {
        set(on);
    }
}

/// The editor's size contract as a CLAP host sees it. These tests drive the
/// plugin's real `clap.gui` extension, the way a DAW does, but never give the
/// editor a parent window, so they need no display.
#[cfg(all(test, feature = "clap"))]
mod tests {
    use std::ffi::CStr;

    use aura::clap::__clap_sys as clap_sys;
    use clap_sys::ext::gui::{clap_gui_resize_hints, clap_plugin_gui, CLAP_EXT_GUI};

    use super::{DESIGN_SIZE, MAX_SIZE, MIN_SIZE};
    use crate::test_support::hosted::HostedPlugin;

    /// The window API AURA embeds the editor with on this platform.
    #[cfg(target_os = "macos")]
    const API: &CStr = clap_sys::ext::gui::CLAP_WINDOW_API_COCOA;
    #[cfg(target_os = "windows")]
    const API: &CStr = clap_sys::ext::gui::CLAP_WINDOW_API_WIN32;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    const API: &CStr = clap_sys::ext::gui::CLAP_WINDOW_API_X11;

    /// One plugin instance with its editor created, as a host holds it
    /// before it gives the editor a parent window.
    struct HostedEditor(HostedPlugin);

    impl HostedEditor {
        fn new() -> Self {
            let editor = Self(HostedPlugin::new());
            editor.create();
            editor
        }

        fn gui(&self) -> &clap_plugin_gui {
            self.0.extension(CLAP_EXT_GUI).expect("clap.gui extension")
        }

        fn create(&self) {
            // SAFETY: a live plugin, the CLAP order (check, then create).
            unsafe {
                assert!((self.gui().is_api_supported.expect("is_api_supported"))(
                    self.0.plugin,
                    API.as_ptr(),
                    false
                ));
                assert!((self.gui().create.expect("create"))(self.0.plugin, API.as_ptr(), false));
            }
        }

        fn destroy(&self) {
            // SAFETY: a live plugin with its gui created.
            unsafe { (self.gui().destroy.expect("destroy"))(self.0.plugin) };
        }

        fn can_resize(&self) -> bool {
            // SAFETY: a live plugin with its gui created.
            unsafe { (self.gui().can_resize.expect("can_resize"))(self.0.plugin) }
        }

        fn size(&self) -> (u32, u32) {
            let (mut w, mut h) = (0, 0);
            // SAFETY: a live plugin with its gui created; valid out pointers.
            assert!(unsafe { (self.gui().get_size.expect("get_size"))(self.0.plugin, &mut w, &mut h) });
            (w, h)
        }

        fn adjust_size(&self, (mut w, mut h): (u32, u32)) -> (u32, u32) {
            // SAFETY: as in `size`.
            assert!(unsafe { (self.gui().adjust_size.expect("adjust_size"))(self.0.plugin, &mut w, &mut h) });
            (w, h)
        }

        fn set_size(&self, (w, h): (u32, u32)) -> bool {
            // SAFETY: a live plugin with its gui created.
            unsafe { (self.gui().set_size.expect("set_size"))(self.0.plugin, w, h) }
        }

        fn resize_hints(&self) -> Option<clap_gui_resize_hints> {
            let mut hints = clap_gui_resize_hints {
                can_resize_horizontally: false,
                can_resize_vertically: false,
                preserve_aspect_ratio: false,
                aspect_ratio_width: 0,
                aspect_ratio_height: 0,
            };
            // SAFETY: as in `size`.
            let given =
                unsafe { (self.gui().get_resize_hints.expect("get_resize_hints"))(self.0.plugin, &mut hints) };
            given.then_some(hints)
        }
    }

    impl Drop for HostedEditor {
        fn drop(&mut self) {
            self.destroy();
        }
    }

    #[test]
    fn the_editor_opens_at_the_design_size_and_can_be_resized() {
        let editor = HostedEditor::new();
        assert_eq!(editor.size(), (1100, 700));
        assert!(editor.can_resize(), "the host must be told the editor can be resized");
    }

    #[test]
    fn the_host_may_size_the_editor_from_half_to_double() {
        assert_eq!((MIN_SIZE, MAX_SIZE), ((550, 350), (2200, 1400)));
        let editor = HostedEditor::new();
        // Inside the range any size stands, in any shape: the faceplate
        // keeps its own shape inside whatever shape the host picks.
        for size in [DESIGN_SIZE, MIN_SIZE, MAX_SIZE, (1650, 1050), (1000, 900), (550, 1400)] {
            assert_eq!(editor.adjust_size(size), size, "{size:?}");
        }
        assert_eq!(editor.adjust_size((100, 100)), MIN_SIZE);
        assert_eq!(editor.adjust_size((5000, 5000)), MAX_SIZE);
        assert_eq!(editor.adjust_size((5000, 100)), (MAX_SIZE.0, MIN_SIZE.1));
    }

    #[test]
    fn set_size_resizes_the_editor_within_its_range() {
        let editor = HostedEditor::new();
        for size in [(1650, 1050), MIN_SIZE, MAX_SIZE, (1000, 900), DESIGN_SIZE] {
            assert!(editor.set_size(size), "{size:?} should be accepted");
            assert_eq!(editor.size(), size, "{size:?}");
        }
        // A size outside the range is clamped into it.
        editor.set_size((5000, 100));
        assert_eq!(editor.size(), (MAX_SIZE.0, MIN_SIZE.1));
    }

    #[test]
    fn a_reopened_editor_keeps_its_size_but_a_new_instance_starts_at_the_design_size() {
        let editor = HostedEditor::new();
        assert!(editor.set_size((825, 525)));
        // As a host does when the plugin window is closed and opened again.
        editor.destroy();
        editor.create();
        assert_eq!(editor.size(), (825, 525));
        // The size is not saved with the plugin's state.
        assert_eq!(HostedEditor::new().size(), DESIGN_SIZE);
    }

    #[test]
    fn the_pinned_aura_gives_the_host_no_resize_hints() {
        // AURA answers `get_resize_hints` with false and clamps width and
        // height separately in `adjust_size`, so the host is not asked to keep
        // the faceplate's 11:7 shape; ui/main.slint keeps it inside any window
        // shape instead. If this fails, AURA now sends hints: check they keep
        // 11:7, then update this test and the README.
        assert!(HostedEditor::new().resize_hints().is_none());
    }
}

/// The faceplate's wiring: which control drives which parameter, and how its
/// edits reach the host. No window is opened.
#[cfg(test)]
mod wiring_tests {
    use std::sync::Mutex;

    use aura::params::Params as _;

    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{
        destination_of, drop_source, fit, grain_base, grain_bells, grain_note, grain_shown, grain_slot, import_chosen,
        load_chosen, mod_param, mod_row, osc_table_name, param, picked, read_loaded_samples, read_loaded_tables,
        redraw, sample_name, sync_choice, sync_knob, sync_switch, table_note, warp_names, Control, Drawn, Host, Load,
        Loads, Params, Redraw, Showing, ShownTable, Source, AMOUNT, DESTINATION, DESTINATION_NAMES, DROPPED_AMOUNT,
        ENVELOPES, LFOS, NOTE_CHARS, P, SLOTS, SOURCE, SOURCE_NAMES, TABLE_NOTE_CHARS,
    };
    use crate::displays;
    use crate::factory_tables::factory_tables;
    use crate::file_chooser::Chosen;
    use crate::grain_view::{GrainPicture, Shown};
    use crate::mod_matrix::{ModDestination, ModSource, MOD_SLOTS};
    use crate::table_import::make::harmonics_wav;
    use crate::wav::make::{mono, wav, Store};
    use crate::wavetable::FRAME_LEN;
    use aura::prelude::*;

    /// Every control `ui/widgets.slint` names, but `unwired`.
    const CONTROLS: [Control; 87] = [
        Control::OscATable,
        Control::OscATableSource,
        Control::OscAPosition,
        Control::OscALevel,
        Control::OscBTable,
        Control::OscBTableSource,
        Control::OscBPosition,
        Control::OscBLevel,
        Control::OscAWarpMode,
        Control::OscAWarpAmount,
        Control::OscAUnison,
        Control::OscBWarpMode,
        Control::OscBWarpAmount,
        Control::OscBUnison,
        Control::Filter1Type,
        Control::Filter1Cutoff,
        Control::Filter1Resonance,
        Control::Filter1Drive,
        Control::AmpAttack,
        Control::AmpDecay,
        Control::AmpSustain,
        Control::AmpRelease,
        Control::SubLevel,
        Control::NoiseLevel,
        Control::Level,
        Control::OscAMode,
        Control::OscBMode,
        Control::GrainASource,
        Control::GrainBSource,
        Control::GrainASize,
        Control::GrainBSize,
        Control::GrainADensity,
        Control::GrainBDensity,
        Control::GrainAPosition,
        Control::GrainBPosition,
        Control::GrainASpray,
        Control::GrainBSpray,
        Control::GrainAFrameSpray,
        Control::GrainBFrameSpray,
        Control::GrainAPitch,
        Control::GrainBPitch,
        Control::GrainAScatter,
        Control::GrainBScatter,
        Control::GrainAWindow,
        Control::GrainBWindow,
        Control::GrainAFreeze,
        Control::GrainBFreeze,
        Control::Filter2Routing,
        Control::Filter2Cutoff,
        Control::Filter2Resonance,
        Control::Filter2Drive,
        Control::Filter2On,
        Control::Env2Attack,
        Control::Env2Decay,
        Control::Env2Sustain,
        Control::Env2Release,
        Control::Env3Attack,
        Control::Env3Decay,
        Control::Env3Sustain,
        Control::Env3Release,
        Control::Lfo1Rate,
        Control::Lfo1Depth,
        Control::Lfo1Phase,
        Control::Lfo1Shape,
        Control::Lfo2Rate,
        Control::Lfo2Depth,
        Control::Lfo2Phase,
        Control::Lfo2Shape,
        Control::Lfo3Rate,
        Control::Lfo3Depth,
        Control::Lfo3Phase,
        Control::Lfo3Shape,
        Control::Macro1,
        Control::Macro2,
        Control::Macro3,
        Control::Macro4,
        Control::ReverbSize,
        Control::ReverbDecay,
        Control::ReverbTone,
        Control::ReverbMix,
        Control::ReverbOn,
        Control::DelayTime,
        Control::DelayFeedback,
        Control::DelayTone,
        Control::DelayMix,
        Control::DelayOn,
        Control::VoiceMode,
    ];

    /// Each mod slot's Source, Destination and Amount, which the matrix
    /// drives through `ModMatrix` rather than a control of their own.
    fn mod_slot_ids() -> Vec<u32> {
        (0..16)
            .flat_map(|slot| [SOURCE, DESTINATION, AMOUNT].map(|field| mod_param(slot, field).expect("a slot's parameter").id()))
            .collect()
    }

    /// What the editor told the host.
    #[derive(Debug, PartialEq)]
    enum Sent {
        Begin(u32),
        Value(u32, f64),
        End(u32),
    }

    /// A host bridge that records what it is sent.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Sent>>);

    impl Recorder {
        fn take(&self) -> Vec<Sent> {
            std::mem::take(&mut *self.0.lock().expect("recorder lock"))
        }
    }

    impl aura::EditorBridge for Recorder {
        fn begin_edit(&self, id: u32) {
            self.0.lock().expect("recorder lock").push(Sent::Begin(id));
        }

        fn set_param(&self, id: u32, normalized: f64) {
            self.0.lock().expect("recorder lock").push(Sent::Value(id, normalized));
        }

        fn end_edit(&self, id: u32) {
            self.0.lock().expect("recorder lock").push(Sent::End(id));
        }

        fn get_param(&self, _id: u32) -> f64 {
            0.0
        }

        fn get_param_plain(&self, _id: u32) -> f64 {
            0.0
        }
    }

    fn hosted() -> (Host, Arc<Recorder>) {
        let recorder = Arc::new(Recorder::default());
        let ctx = PluginContext::new(Arc::new(Params::default())).with_bridge(recorder.clone());
        (Host { ctx }, recorder)
    }

    #[test]
    fn each_control_drives_its_own_parameter_and_every_parameter_has_one() {
        let mut wired: Vec<u32> = CONTROLS
            .iter()
            .map(|&c| param(c).expect("a named control has a parameter").id())
            .chain(mod_slot_ids())
            .collect();
        wired.sort_unstable();
        let count = wired.len();
        wired.dedup();
        assert_eq!(wired.len(), count, "two controls drive one parameter");
        assert!(param(Control::Unwired).is_none());

        // Every parameter has a control on the faceplate.
        let mut unwired: Vec<u32> =
            Params::default().param_infos().iter().map(|info| info.id).filter(|id| !wired.contains(id)).collect();
        unwired.sort_unstable();
        assert!(unwired.is_empty(), "the parameters no control drives: {unwired:?}");
    }

    /// The ENV and LFO sections' keys pick ENV 1 (the amp envelope), 2 or 3
    /// and LFO 1, 2 or 3, and the knobs drive the one picked.
    #[test]
    fn the_env_and_lfo_keys_pick_what_the_knobs_drive() {
        assert_eq!([0, 1, 2, -1, 3, 7].map(picked), [0, 1, 2, 0, 0, 0]);
        assert_eq!(
            ENVELOPES.map(|env| env.map(|p| p.id())),
            [[500, 510, 520, 530], [540, 550, 560, 570], [580, 590, 600, 610]]
        );
        assert_eq!(
            LFOS.map(|lfo| lfo.map(|p| p.id())),
            [[620, 621, 622, 623], [630, 631, 632, 633], [640, 641, 642, 643]]
        );
        // The knobs of ENV 2 and 3 and of each LFO have controls of their own.
        let envelopes = [
            [Control::AmpAttack, Control::AmpDecay, Control::AmpSustain, Control::AmpRelease],
            [Control::Env2Attack, Control::Env2Decay, Control::Env2Sustain, Control::Env2Release],
            [Control::Env3Attack, Control::Env3Decay, Control::Env3Sustain, Control::Env3Release],
        ];
        let lfos = [
            [Control::Lfo1Rate, Control::Lfo1Depth, Control::Lfo1Phase, Control::Lfo1Shape],
            [Control::Lfo2Rate, Control::Lfo2Depth, Control::Lfo2Phase, Control::Lfo2Shape],
            [Control::Lfo3Rate, Control::Lfo3Depth, Control::Lfo3Phase, Control::Lfo3Shape],
        ];
        for (controls, params) in envelopes.iter().zip(ENVELOPES).chain(lfos.iter().zip(LFOS)) {
            for (&control, p) in controls.iter().zip(params) {
                assert_eq!(param(control).map(|p| p.id()), Some(p.id()), "{control:?}");
            }
        }
    }

    /// Filter 2's keys, knobs and power LED, the macros, the effects' knobs
    /// and power LEDs and the voice mode keys, each with its parameter.
    #[test]
    fn the_phase_3_controls_drive_their_parameters() {
        let pairs = [
            (Control::Filter2Cutoff, 340),
            (Control::Filter2Resonance, 350),
            (Control::Filter2Drive, 360),
            (Control::Filter2Routing, 370),
            (Control::Filter2On, 380),
            (Control::Macro1, 700),
            (Control::Macro2, 701),
            (Control::Macro3, 702),
            (Control::Macro4, 703),
            (Control::ReverbSize, 960),
            (Control::ReverbDecay, 961),
            (Control::ReverbTone, 962),
            (Control::ReverbMix, 963),
            (Control::ReverbOn, 964),
            (Control::DelayTime, 970),
            (Control::DelayFeedback, 971),
            (Control::DelayTone, 972),
            (Control::DelayMix, 973),
            (Control::DelayOn, 974),
            (Control::VoiceMode, 1010),
        ];
        for (control, id) in pairs {
            assert_eq!(param(control).map(|p| p.id()), Some(id), "{control:?}");
        }
    }

    /// A click on a power LED, a routing key or a voice mode key is one
    /// whole gesture: 1 for on and 0 for off.
    #[test]
    fn a_power_led_or_a_routing_or_voice_key_is_one_whole_gesture() {
        let (host, recorder) = hosted();
        host.choose(Control::ReverbOn, 1);
        host.choose(Control::Filter2On, 0);
        host.choose(Control::Filter2Routing, 1);
        host.choose(Control::VoiceMode, 2);
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(964),
                Sent::Value(964, 1.0),
                Sent::End(964),
                Sent::Begin(380),
                Sent::Value(380, 0.0),
                Sent::End(380),
                Sent::Begin(370),
                Sent::Value(370, 1.0),
                Sent::End(370),
                Sent::Begin(1010),
                Sent::Value(1010, 1.0),
                Sent::End(1010),
            ]
        );
    }

    /// Host automation, a preset or a state load moves the power LEDs: each
    /// frame copies the parameter to them.
    #[test]
    fn the_power_parameters_light_their_leds() {
        let params = Arc::new(Params::default());
        let ctx = PluginContext::new(params.clone());
        for p in [P::Filt2On, P::ReverbOn, P::DelayOn] {
            // Off on a new instance.
            sync_switch(&ctx, p, false, |_| panic!("{p:?} is on"));
            params.set_plain(p.id(), 1.0);
            let mut shown = None;
            sync_switch(&ctx, p, false, |v| shown = Some(v));
            assert_eq!(shown, Some(true), "{p:?}");
        }
    }

    // ── The mod matrix ───────────────────────────────────────────

    /// Slot n's Source, Destination and Amount are 800, 801 and 802, ten on
    /// for each slot after the first.
    #[test]
    fn each_mod_slot_has_its_three_parameters() {
        assert_eq!(MOD_SLOTS, 16);
        for slot in 0..16 {
            let base = 800 + 10 * u32::try_from(slot).expect("a slot");
            let ids = [SOURCE, DESTINATION, AMOUNT].map(|field| mod_param(slot, field).map(|p| p.id()));
            assert_eq!(ids, [Some(base), Some(base + 1), Some(base + 2)], "slot {slot}");
        }
        for (slot, field) in [(-1, SOURCE), (16, SOURCE), (0, -1), (0, 3), (15, 3)] {
            assert!(mod_param(slot, field).is_none(), "slot {slot}, field {field}");
        }
    }

    /// The matrix names each source and destination in the parameters'
    /// order, each name short enough for its place in a slot.
    #[test]
    fn the_matrix_names_the_sources_and_destinations_in_order() {
        let sources: Vec<&str> = SOURCE_NAMES.iter().map(|&(name, _)| name).collect();
        assert_eq!(sources, ModSource::variant_names());
        let destinations: Vec<&str> = DESTINATION_NAMES.iter().map(|&(name, _)| name).collect();
        assert_eq!(destinations, ModDestination::variant_names());
        for (names, room) in [(&SOURCE_NAMES[..], 7), (&DESTINATION_NAMES[..], 11)] {
            let shown: Vec<&str> = names.iter().map(|&(_, shown)| shown).collect();
            assert_eq!(shown[0], "", "none shows no name");
            for name in &shown[1..] {
                assert!(!name.is_empty() && name.chars().count() <= room, "{name:?}");
                assert_eq!(*name, name.to_uppercase(), "{name:?}");
            }
            let mut unique = shown.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), shown.len(), "two share a name");
        }
    }

    /// A slot's source or destination stepped, or its amount dragged,
    /// reaches the host as gestures on the slot's parameters.
    #[test]
    fn a_mod_slot_edit_reaches_the_host_as_gestures() {
        let (host, recorder) = hosted();
        host.choose_param(mod_param(3, SOURCE).expect("slot 4's source"), 5);
        host.choose_param(mod_param(15, DESTINATION).expect("slot 16's destination"), 46);
        let amount = mod_param(0, AMOUNT).expect("slot 1's amount");
        host.begin_param(amount);
        host.set_param(amount, 0.25);
        host.set_param(amount, 0.5);
        host.end_param(amount);
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(830),
                Sent::Value(830, 5.0 / 15.0),
                Sent::End(830),
                Sent::Begin(951),
                Sent::Value(951, 1.0),
                Sent::End(951),
                Sent::Begin(802),
                Sent::Value(802, 0.25),
                Sent::Value(802, 0.5),
                Sent::End(802),
            ]
        );
    }

    /// The matrix shows each slot as the host has it.
    #[test]
    fn the_matrix_shows_the_slots_as_the_host_has_them() {
        let params = Params::default();
        let plain = |p: P| params.get_plain(p.id()).expect("a parameter");
        for slot in 0..16 {
            let row = mod_row(plain, slot);
            assert_eq!((row.source, row.destination, row.amount), (0, 0, 0.0), "slot {slot} on a new instance");
        }
        params.set_plain(870, 10.0);
        params.set_plain(871, 24.0);
        params.set_plain(872, -0.35);
        let row = mod_row(|p: P| params.get_plain(p.id()).expect("a parameter"), 7);
        assert_eq!((row.source, row.destination), (10, 24));
        assert!((row.amount + 0.35).abs() < 1e-6, "{}", row.amount);
    }

    /// A source dragged onto a knob a slot can move routes it there, in the
    /// first slot with no source; onto any other knob, nothing.
    #[test]
    fn a_source_dropped_on_a_knob_routes_it_there() {
        let params = Arc::new(Params::default());
        let host = Host { ctx: PluginContext::new(params.clone()) };
        let plain = |id: u32| params.get_plain(id).expect("a parameter");

        // The knobs a slot can move, and some it cannot.
        assert_eq!(destination_of(Control::OscAPosition), Some(1));
        assert_eq!(destination_of(Control::GrainAFrameSpray), Some(11));
        assert_eq!(destination_of(Control::GrainAScatter), Some(13));
        assert_eq!(destination_of(Control::GrainBFrameSpray), Some(18));
        assert_eq!(destination_of(Control::GrainBScatter), Some(20));
        assert_eq!(destination_of(Control::Filter2Cutoff), Some(24));
        assert_eq!(destination_of(Control::Lfo3Depth), Some(46));
        for control in [
            Control::Level,
            Control::OscAUnison,
            Control::OscATableSource,
            Control::Macro1,
            Control::ReverbMix,
            Control::Unwired,
        ] {
            assert_eq!(destination_of(control), None, "{control:?}");
        }

        // LFO 2 (5) onto Filter 2's CUTOFF: slot 1.
        assert_eq!(drop_source(&host, 5, Control::Filter2Cutoff), Some(0));
        assert_eq!([plain(800), plain(801)], [5.0, 24.0]);
        assert!((plain(802) - DROPPED_AMOUNT).abs() < 1e-6, "{}", plain(802));
        // Again: it is routed there already.
        assert_eq!(drop_source(&host, 5, Control::Filter2Cutoff), None);
        // A slot with no source is free, even with a destination left in it.
        params.set_plain(811, 3.0);
        params.set_plain(820, 1.0);
        params.set_plain(821, 2.0);
        assert_eq!(drop_source(&host, 12, Control::GrainBSpray), Some(1));
        assert_eq!([plain(810), plain(811)], [12.0, 17.0]);
        assert_eq!(drop_source(&host, 1, Control::Env2Decay), Some(3));
        // Not onto a knob no slot can move, and no source past the last.
        assert_eq!(drop_source(&host, 5, Control::Level), None);
        assert_eq!(drop_source(&host, 0, Control::OscAPosition), None);
        assert_eq!(drop_source(&host, 16, Control::OscAPosition), None);

        // With every slot used, nothing more is routed.
        for slot in 0..16 {
            params.set_plain(800 + 10 * slot, 2.0);
        }
        assert_eq!(drop_source(&host, 3, Control::OscBLevel), None);
    }

    /// With a host, a dropped source's route is three whole gestures.
    #[test]
    fn a_dropped_source_reaches_the_host_as_gestures() {
        let (host, recorder) = hosted();
        assert_eq!(drop_source(&host, 8, Control::Filter1Cutoff), Some(0));
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(800),
                Sent::Value(800, 8.0 / 15.0),
                Sent::End(800),
                Sent::Begin(801),
                Sent::Value(801, 21.0 / 46.0),
                Sent::End(801),
                Sent::Begin(802),
                Sent::Value(802, (DROPPED_AMOUNT + 1.0) / 2.0),
                Sent::End(802),
            ]
        );
    }

    /// The GRAIN section's keys, knobs and FREEZE drive the slot its OSC A
    /// and OSC B keys pick, each the matching parameter of that slot.
    #[test]
    fn the_grain_section_drives_the_slot_it_shows() {
        assert_eq!((grain_slot(0), grain_slot(1), grain_slot(-1), grain_slot(7)), (0, 1, 0, 0));
        let pairs = [
            (Control::OscAMode, Control::OscBMode),
            (Control::GrainASource, Control::GrainBSource),
            (Control::GrainASize, Control::GrainBSize),
            (Control::GrainADensity, Control::GrainBDensity),
            (Control::GrainAPosition, Control::GrainBPosition),
            (Control::GrainASpray, Control::GrainBSpray),
            (Control::GrainAFrameSpray, Control::GrainBFrameSpray),
            (Control::GrainAPitch, Control::GrainBPitch),
            (Control::GrainAScatter, Control::GrainBScatter),
            (Control::GrainAWindow, Control::GrainBWindow),
            (Control::GrainAFreeze, Control::GrainBFreeze),
        ];
        for (a, b) in pairs {
            let (a, b) = (param(a).expect("wired").id(), param(b).expect("wired").id());
            // Osc A's in the 200 block, and Osc B's the same setting five on.
            assert!((200..300).contains(&a), "{a}");
            assert_eq!(b, a + 5, "{a} and {b}");
        }
        let [a, b] = SLOTS;
        assert_eq!(
            [
                a.mode,
                a.source,
                a.size,
                a.density,
                a.position,
                a.spray,
                a.frame_spray,
                a.pitch,
                a.scatter,
                a.window,
                a.freeze,
            ]
            .map(|p| p.id()),
            [200, 201, 210, 220, 230, 240, 250, 260, 270, 280, 290]
        );
        assert_eq!(
            [
                b.mode,
                b.source,
                b.size,
                b.density,
                b.position,
                b.spray,
                b.frame_spray,
                b.pitch,
                b.scatter,
                b.window,
                b.freeze,
            ]
            .map(|p| p.id()),
            [205, 206, 215, 225, 235, 245, 255, 265, 275, 285, 295]
        );
        assert_eq!([a.table, b.table].map(|p| p.id()), [100, 150]);
        assert_eq!([a.table_source, b.table_source].map(|p| p.id()), [101, 151]);
        let table_keys = [a.table_source_key, b.table_source_key].map(|key| param(key).map(|p| p.id()));
        assert_eq!(table_keys, [Some(101), Some(151)]);
        let keys = [a.source_key, b.source_key].map(|key| param(key).map(|p| p.id()));
        assert_eq!(keys, [Some(201), Some(206)]);
    }

    /// The readouts under the knobs (`ui/main.slint`) work out the value from
    /// the knob's position. They must agree with the parameters' ranges.
    #[test]
    fn the_faceplate_readouts_match_the_parameter_ranges() {
        let params = Params::default();
        let infos = params.param_infos();
        let range = |p: P| infos.iter().find(|info| info.id == p.id()).expect("parameter").range;
        for position in [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
            // CUTOFF: 20 * pow(1000, value) Hz.
            let hz = range(P::Filt1Cutoff).denormalize(position);
            let shown = 20.0 * 1000f64.powf(position);
            assert!((hz - shown).abs() < 1e-9 * shown, "cutoff at {position}: {hz} Hz, shown {shown}");
            // Filter 2's CUTOFF, as filter 1's.
            let hz = range(P::Filt2Cutoff).denormalize(position);
            assert!((hz - shown).abs() < 1e-9 * shown, "filter 2 cutoff at {position}: {hz} Hz, shown {shown}");
            // ATK, DEC and REL, for each envelope: pow(10000, value) ms.
            for p in [
                P::AmpAttack,
                P::AmpDecay,
                P::AmpRelease,
                P::Env2Attack,
                P::Env2Decay,
                P::Env2Release,
                P::Env3Attack,
                P::Env3Decay,
                P::Env3Release,
            ] {
                let seconds = range(p).denormalize(position);
                let shown = 10000f64.powf(position) / 1000.0;
                assert!((seconds - shown).abs() < 1e-9 * shown, "{p:?} at {position}: {seconds} s, shown {shown}");
            }
            // The rest are 0 to 1, shown as a percentage of the knob's travel.
            for p in [
                P::OscAPosition,
                P::OscALevel,
                P::OscBPosition,
                P::OscBLevel,
                P::SubLevel,
                P::NoiseLevel,
                P::Filt1Resonance,
                P::Filt1Drive,
                P::AmpSustain,
                P::Level,
                P::GranAPosition,
                P::GranBPosition,
                P::GranASpray,
                P::GranBSpray,
                P::GranAFrameSpray,
                P::GranBFrameSpray,
                P::OscAWarpAmount,
                P::OscBWarpAmount,
                P::Filt2Resonance,
                P::Filt2Drive,
                P::Env2Sustain,
                P::Env3Sustain,
                P::Lfo1Depth,
                P::Lfo2Depth,
                P::Lfo3Depth,
                P::Macro1,
                P::Macro2,
                P::Macro3,
                P::Macro4,
                P::ReverbSize,
                P::ReverbMix,
                P::DelayMix,
            ] {
                assert!((range(p).denormalize(position) - position).abs() < 1e-12, "{p:?} at {position}");
            }
            // The tones and the mod slots' amounts: value * 200 - 100 %.
            let amounts = (0..16).map(|slot| mod_param(slot, AMOUNT).expect("an amount"));
            for p in [P::ReverbTone, P::DelayTone].into_iter().chain(amounts) {
                let shown = position * 2.0 - 1.0;
                assert!((range(p).denormalize(position) - shown).abs() < 1e-12, "{p:?} at {position}");
            }
            // RATE: 0.01 * pow(5000, value) Hz.
            for p in [P::Lfo1Rate, P::Lfo2Rate, P::Lfo3Rate] {
                let hz = range(p).denormalize(position);
                let shown = 0.01 * 5000f64.powf(position);
                assert!((hz - shown).abs() < 1e-9 * shown, "{p:?} at {position}: {hz} Hz, shown {shown}");
            }
            // PHASE: value * 360 degrees.
            for p in [P::Lfo1Phase, P::Lfo2Phase, P::Lfo3Phase] {
                assert!((range(p).denormalize(position) - position * 360.0).abs() < 1e-9, "{p:?} at {position}");
            }
            // The reverb's DECAY: 0.3 * pow(40, value) s.
            let seconds = range(P::ReverbDecay).denormalize(position);
            let shown = 0.3 * 40f64.powf(position);
            assert!((seconds - shown).abs() < 1e-9 * shown, "reverb decay at {position}: {seconds} s, shown {shown}");
            // The delay's TIME: 10 * pow(100, value) ms; its FEEDBACK,
            // value * 95 %.
            let ms = range(P::DelayTime).denormalize(position);
            let shown = 10.0 * 100f64.powf(position);
            assert!((ms - shown).abs() < 1e-9 * shown, "delay time at {position}: {ms} ms, shown {shown}");
            let feedback = range(P::DelayFeedback).denormalize(position);
            assert!((feedback - position * 0.95).abs() < 1e-12, "delay feedback at {position}");
            // UNISON: 1 + round(value * 7) voices.
            for p in [P::OscAUnison, P::OscBUnison] {
                let voices = range(p).denormalize(position);
                assert_eq!(voices, 1.0 + (position * 7.0).round(), "{p:?} at {position}");
            }
            // The GRAIN section's knobs. SIZE: 5 * pow(100, value) ms.
            for p in [P::GranASize, P::GranBSize] {
                let ms = range(p).denormalize(position);
                let shown = 5.0 * 100f64.powf(position);
                assert!((ms - shown).abs() < 1e-9 * shown, "{p:?} at {position}: {ms} ms, shown {shown}");
            }
            // DENSITY: pow(200, value) a second.
            for p in [P::GranADensity, P::GranBDensity] {
                let rate = range(p).denormalize(position);
                let shown = 200f64.powf(position);
                assert!((rate - shown).abs() < 1e-9 * shown, "{p:?} at {position}: {rate}/s, shown {shown}");
            }
            // PITCH: value * 48 - 24 semitones.
            for p in [P::GranAPitch, P::GranBPitch] {
                let st = range(p).denormalize(position);
                assert!((st - (position * 48.0 - 24.0)).abs() < 1e-9, "{p:?} at {position}: {st} st");
            }
            // SCATTER: 1200 * value * value cents (skewed 0 to 1200, factor 0.5).
            for p in [P::GranAScatter, P::GranBScatter] {
                let cents = range(p).denormalize(position);
                let shown = 1200.0 * position * position;
                assert!((cents - shown).abs() < 1e-6, "{p:?} at {position}: {cents} ct, shown {shown}");
            }
            // WINDOW: shapes[round(value * 3)], in the parameter's order.
            for p in [P::GranAWindow, P::GranBWindow] {
                assert_eq!(range(p).denormalize(position), (position * 3.0).round(), "{p:?} at {position}");
            }
        }
        // The WINDOW knob's names are the windows', in order.
        let names = crate::granular::Window::variant_names();
        assert_eq!(names.len(), 4);
        for (name, shown) in names.iter().zip(["HANN", "GAUSS", "TUKEY", "PERC"]) {
            assert!(name.to_uppercase().starts_with(shown), "{name} is shown as {shown}");
        }
        // The LFO screen draws the shapes in the LFO Shape parameters'
        // order, and the voice mode keys are the Voice Mode's choices.
        assert_eq!(
            crate::modulation::LfoShape::variant_names(),
            ["Sine", "Triangle", "Saw Up", "Saw Down", "Square", "Sample and Hold"]
        );
        assert_eq!(crate::synth::VoiceMode::variant_names(), ["Poly", "Mono", "Legato"]);
        assert_eq!(crate::synth::TableSource::variant_names(), ["Factory", "Imported"]);
        assert_eq!(crate::filter::FilterRouting::variant_names(), ["Series", "Parallel"]);
    }

    /// Osc A's and Osc B's WARP knob, the warp mode name above it and its
    /// UNISON knob, each with the parameter it drives.
    const WARP_AND_UNISON: [(Control, P); 6] = [
        (Control::OscAWarpMode, P::OscAWarpMode),
        (Control::OscAWarpAmount, P::OscAWarpAmount),
        (Control::OscAUnison, P::OscAUnison),
        (Control::OscBWarpMode, P::OscBWarpMode),
        (Control::OscBWarpAmount, P::OscBWarpAmount),
        (Control::OscBUnison, P::OscBUnison),
    ];

    /// How many warp modes the Warp Mode parameters choose from.
    fn warp_mode_count(params: &Params) -> usize {
        let infos = params.param_infos();
        let info = infos.iter().find(|info| info.id == P::OscAWarpMode.id()).expect("Osc A Warp Mode");
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let last = info.range.denormalize(1.0) as usize;
        last + 1
    }

    #[test]
    fn the_warp_and_unison_controls_drive_each_oscillators_parameters() {
        for (i, (control, p)) in WARP_AND_UNISON.into_iter().enumerate() {
            assert_eq!(param(control).map(|p| p.id()), Some(p.id()), "control {i}");
        }
        assert_eq!(WARP_AND_UNISON.map(|(_, p)| p.id()), [112, 113, 130, 162, 163, 180]);
    }

    /// Turning each WARP and UNISON knob, and clicking each warp mode name,
    /// changes its parameter.
    #[test]
    #[allow(clippy::cast_possible_truncation)]
    fn turning_a_warp_or_unison_knob_changes_its_parameter() {
        let params = Arc::new(Params::default());
        let host = Host { ctx: PluginContext::new(params.clone()) };
        let plain = |p: P| params.get_plain(p.id()).expect("a parameter");
        let modes = warp_mode_count(&params);
        for (amount, unison, mode) in [
            (Control::OscAWarpAmount, Control::OscAUnison, Control::OscAWarpMode),
            (Control::OscBWarpAmount, Control::OscBUnison, Control::OscBWarpMode),
        ] {
            let [amount_p, unison_p, mode_p] = [amount, unison, mode].map(|c| param(c).expect("wired"));
            assert_eq!((plain(amount_p), plain(unison_p), plain(mode_p)), (0.0, 1.0, 0.0), "the defaults");

            // WARP: the amount, 0 to 1, where the knob is turned to.
            for position in [0.25, 0.6, 1.0, 0.0] {
                host.begin(amount);
                host.set(amount, position);
                host.end(amount);
                assert!((plain(amount_p) - position).abs() < 1e-6, "{amount_p:?} at {position}");
            }

            // UNISON: 1 to 8 copies, the one nearest the knob, as its
            // readout (1 + round(value * 7) voices) shows them.
            for copies in 1..=8 {
                for nudge in [-0.06, 0.0, 0.06] {
                    let position = (f64::from(copies - 1) / 7.0 + nudge).clamp(0.0, 1.0);
                    host.set(unison, position);
                    assert_eq!(plain(unison_p), f64::from(copies), "{unison_p:?} at {position}");
                    assert_eq!(1 + (position * 7.0).round() as i32, copies, "the readout at {position}");
                }
            }

            // The mode name: each mode the parameter has, in its order.
            for index in (0..modes).rev() {
                host.choose(mode, i32::try_from(index).expect("a mode"));
                #[allow(clippy::cast_precision_loss)]
                let expected = index as f64;
                assert_eq!(plain(mode_p), expected, "{mode_p:?} at {index}");
            }
        }
    }

    /// With a host, each edit is a gesture on its parameter's ID.
    #[test]
    fn warp_and_unison_edits_reach_the_host_as_gestures() {
        let (host, recorder) = hosted();
        host.begin(Control::OscAWarpAmount);
        host.set(Control::OscAWarpAmount, 0.5);
        host.end(Control::OscAWarpAmount);
        host.begin(Control::OscBUnison);
        host.set(Control::OscBUnison, 1.0);
        host.end(Control::OscBUnison);
        host.choose(Control::OscBWarpMode, 2);
        host.choose(Control::OscAWarpMode, 0);
        #[allow(clippy::cast_precision_loss)]
        let last = (warp_mode_count(&Params::default()) - 1) as f64;
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(113),
                Sent::Value(113, 0.5),
                Sent::End(113),
                Sent::Begin(180),
                Sent::Value(180, 1.0),
                Sent::End(180),
                Sent::Begin(162),
                Sent::Value(162, 2.0 / last),
                Sent::End(162),
                Sent::Begin(112),
                Sent::Value(112, 0.0),
                Sent::End(112),
            ]
        );
    }

    /// Host automation, a preset or a state load moves the WARP and UNISON
    /// knobs and the warp mode name: each frame copies the parameter to them,
    /// and leaves a control that already shows it alone.
    #[test]
    fn the_warp_and_unison_parameters_move_their_controls() {
        let params = Arc::new(Params::default());
        let ctx = PluginContext::new(params.clone());
        for (mode, amount, unison) in
            [(P::OscAWarpMode, P::OscAWarpAmount, P::OscAUnison), (P::OscBWarpMode, P::OscBWarpAmount, P::OscBUnison)]
        {
            params.set_plain(mode.id(), 3.0);
            params.set_plain(amount.id(), 0.75);
            params.set_plain(unison.id(), 6.0);

            let mut shown = None;
            sync_choice(&ctx, mode, 0, |v| shown = Some(v));
            assert_eq!(shown, Some(3), "{mode:?}");
            let mut shown = None;
            sync_knob(&ctx, amount, 0.2, |v| shown = Some(v));
            assert_eq!(shown, Some(0.75), "{amount:?}");
            // The knob's position for 6 copies: 5 of its 7 steps.
            let mut shown = None;
            sync_knob(&ctx, unison, 0.0, |v| shown = Some(v));
            let position = shown.expect("the UNISON knob moves");
            assert!((position - 5.0 / 7.0).abs() < 1e-6, "{unison:?}: {position}");
            #[allow(clippy::cast_possible_truncation)]
            let voices = 1 + (position * 7.0).round() as i32;
            assert_eq!(voices, 6, "the readout");

            // Controls already showing the values are left alone.
            sync_choice(&ctx, mode, 3, |_| panic!("{mode:?} set again"));
            sync_knob(&ctx, amount, 0.75, |_| panic!("{amount:?} set again"));
            sync_knob(&ctx, unison, position, |_| panic!("{unison:?} set again"));
        }
    }

    /// The names above the WARP knobs are the Warp Mode parameters' own, one
    /// for each mode, in order.
    #[test]
    fn the_warp_mode_names_are_the_parameters() {
        let names = warp_names();
        assert_eq!(names.len(), warp_mode_count(&Params::default()));
        assert_eq!(names, ["OFF", "BEND", "SYNC", "FORMANT", "FM", "QUANTIZE", "SPECTRAL"]);
    }

    #[test]
    fn a_knob_drag_reaches_the_host_as_one_gesture() {
        let (host, recorder) = hosted();
        host.begin(Control::Filter1Cutoff);
        host.set(Control::Filter1Cutoff, 0.25);
        host.set(Control::Filter1Cutoff, 0.5);
        host.end(Control::Filter1Cutoff);
        assert_eq!(
            recorder.take(),
            [Sent::Begin(300), Sent::Value(300, 0.25), Sent::Value(300, 0.5), Sent::End(300)]
        );
    }

    #[test]
    fn a_filter_type_key_is_one_whole_gesture() {
        let (host, recorder) = hosted();
        host.choose(Control::Filter1Type, 2);
        assert_eq!(recorder.take(), [Sent::Begin(330), Sent::Value(330, 2.0 / 3.0), Sent::End(330)]);
    }

    /// A click on a table stepper key picks the table it steps to, from the
    /// first (0) to the last (15), as one whole gesture.
    #[test]
    fn a_table_step_is_one_whole_gesture() {
        let (host, recorder) = hosted();
        host.choose(Control::OscATable, 15);
        host.choose(Control::OscBTable, 3);
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(100),
                Sent::Value(100, 1.0),
                Sent::End(100),
                Sent::Begin(150),
                Sent::Value(150, 3.0 / 15.0),
                Sent::End(150),
            ]
        );
    }

    /// The WAVETABLE and GRANULAR keys, the grain source keys and FREEZE
    /// are each one whole gesture.
    #[test]
    fn a_mode_source_or_freeze_key_is_one_whole_gesture() {
        let (host, recorder) = hosted();
        host.choose(Control::OscBMode, 1);
        host.choose(Control::GrainASource, 1);
        host.choose(Control::GrainBFreeze, 1);
        host.choose(Control::GrainBFreeze, 0);
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(205),
                Sent::Value(205, 1.0),
                Sent::End(205),
                Sent::Begin(201),
                Sent::Value(201, 1.0),
                Sent::End(201),
                Sent::Begin(295),
                Sent::Value(295, 1.0),
                Sent::End(295),
                Sent::Begin(295),
                Sent::Value(295, 0.0),
                Sent::End(295),
            ]
        );
    }

    #[test]
    fn a_grain_knob_drag_reaches_the_host_as_one_gesture() {
        let (host, recorder) = hosted();
        host.begin(Control::GrainBDensity);
        host.set(Control::GrainBDensity, 0.75);
        host.end(Control::GrainBDensity);
        assert_eq!(recorder.take(), [Sent::Begin(225), Sent::Value(225, 0.75), Sent::End(225)]);
    }

    #[test]
    fn the_sub_and_noise_knobs_drive_their_levels() {
        let (host, recorder) = hosted();
        for control in [Control::SubLevel, Control::NoiseLevel] {
            host.begin(control);
            host.set(control, 0.5);
            host.end(control);
        }
        assert_eq!(
            recorder.take(),
            [
                Sent::Begin(400),
                Sent::Value(400, 0.5),
                Sent::End(400),
                Sent::Begin(410),
                Sent::Value(410, 0.5),
                Sent::End(410),
            ]
        );
    }

    /// A screen is drawn when it opens, its stack again only when the table
    /// changes, and its trace when the table or the position moves.
    #[test]
    fn a_screen_is_redrawn_only_when_it_changes() {
        let tables = factory_tables();
        let mut drawn = None;
        let first = redraw(&mut drawn, 0, 0, None, 0.0);
        assert_eq!(first.stack, Some((displays::stack(&tables[0]), 49)));
        assert_eq!(first.trace, Some(displays::trace(&tables[0], 0.0)));
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Factory(0), position: 0.0 }));

        assert_eq!(redraw(&mut drawn, 0, 0, None, 0.0), Redraw::default());
        assert_eq!(redraw(&mut drawn, 0, 0, None, 0.000_05), Redraw::default());

        let moved = redraw(&mut drawn, 0, 0, None, 0.5);
        assert_eq!(moved.stack, None);
        assert_eq!(moved.trace, Some(displays::trace(&tables[0], 0.5)));

        let stepped = redraw(&mut drawn, 13, 0, None, 0.5);
        assert_eq!(stepped.stack, Some((displays::stack(&tables[13]), 49)));
        assert_eq!(stepped.trace, Some(displays::trace(&tables[13], 0.5)));

        // A table index out of range is kept to the factory tables.
        let past = redraw(&mut drawn, 99, 0, None, 0.5);
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Factory(15), position: 0.5 }));
        assert_eq!(past.stack, Some((displays::stack(&tables[15]), 49)));
        redraw(&mut drawn, -1, 0, None, 0.5);
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Factory(0), position: 0.5 }));
    }

    /// An oscillator screen shows the imported table when Table Source is
    /// Imported and a table is loaded, and the factory table otherwise.
    #[test]
    fn an_oscillator_screen_shows_the_imported_table_when_selected() {
        let tables = factory_tables();
        let params = Params::default();
        let mut drawn = None;
        let now = Instant::now();

        // Imported selected with no table loaded: falls back to the factory table.
        let fallback = redraw(&mut drawn, 2, 1, None, 0.25);
        assert_eq!(fallback.stack, Some((displays::stack(&tables[2]), 49)));
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Factory(2), position: 0.25 }));
        assert_eq!(osc_table_name(2, 1, None), "HOLLOW HARMONICS");
        assert_eq!(table_note(true, None, &Load::Idle, now), "NO TABLE IMPORTED: PLAYING FACTORY");

        // Import a 3-frame table into Osc A.
        params
            .load_table_bytes(0, &harmonics_wav(&[1, 3, 5], 0.5), std::path::Path::new("Custom wave.wav"))
            .expect("the table imports");
        let first = params.tables.current(0).expect("an imported table");
        let first_wt = first.table().expect("a wavetable");

        // Factory selected while an imported table is loaded: still shows factory.
        assert_eq!(redraw(&mut drawn, 2, 0, Some(first.as_ref()), 0.25), Redraw::default());
        assert_eq!(osc_table_name(2, 0, Some(first.as_ref())), "HOLLOW HARMONICS");
        assert_eq!(table_note(false, Some(first.as_ref()), &Load::Idle, now), "IMPORTED CUSTOM WAVE.WAV");

        // Switch to Imported: draws the imported table's stack, trace and frame count.
        let shown = redraw(&mut drawn, 2, 1, Some(first.as_ref()), 0.5);
        assert_eq!(shown.stack, Some((displays::stack(first_wt), 3)));
        assert_eq!(shown.trace, Some(displays::trace(first_wt, 0.5)));
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Imported(first.id()), position: 0.5 }));
        assert_eq!(osc_table_name(2, 1, Some(first.as_ref())), "CUSTOM WAVE.WAV");
        assert_eq!(table_note(true, Some(first.as_ref()), &Load::Idle, now), "");

        // Re-importing another table redraws because its ID changed.
        params
            .load_table_bytes(0, &harmonics_wav(&[2, 4], 0.7), std::path::Path::new("Second.wav"))
            .expect("the second table imports");
        let second = params.tables.current(0).expect("the second table");
        let second_wt = second.table().expect("a wavetable");
        let replaced = redraw(&mut drawn, 2, 1, Some(second.as_ref()), 0.5);
        assert_eq!(replaced.stack, Some((displays::stack(second_wt), 2)));
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Imported(second.id()), position: 0.5 }));
        assert_eq!(osc_table_name(2, 1, Some(second.as_ref())), "SECOND.WAV");

        // Clearing the imported table falls back to the factory table.
        params.tables.clear(0);
        let cleared = redraw(&mut drawn, 2, 1, params.tables.current(0).as_deref(), 0.5);
        assert_eq!(cleared.stack, Some((displays::stack(&tables[2]), 49)));
        assert_eq!(drawn, Some(Drawn { table: ShownTable::Factory(2), position: 0.5 }));

        // Import status notes: choosing, loading, failed (then cleared after 8s).
        assert_eq!(table_note(false, None, &Load::Choosing, now), "CHOOSING A WAV FILE…");
        assert_eq!(table_note(false, None, &Load::Loading("WT.WAV".into()), now), "IMPORTING WT.WAV…");
        let failed = Load::Failed("NOT A WAV FILE".into(), now);
        assert_eq!(table_note(false, None, &failed, now), "NOT IMPORTED: NOT A WAV FILE");
        assert_eq!(table_note(false, None, &failed, now + Duration::from_secs(9)), "");
        let long = Load::Loading("A VERY LONG WAVETABLE FILE NAME THAT MUST BE FITTED.WAV".into());
        assert_eq!(table_note(false, None, &long, now).chars().count(), TABLE_NOTE_CHARS);
    }

    #[test]
    fn a_placeholder_sends_nothing() {
        let (host, recorder) = hosted();
        host.begin(Control::Unwired);
        host.set(Control::Unwired, 0.5);
        host.end(Control::Unwired);
        host.choose(Control::Unwired, 1);
        assert!(recorder.take().is_empty());
    }

    #[test]
    fn without_a_host_bridge_edits_set_the_parameters() {
        let params = Arc::new(Params::default());
        let host = Host { ctx: PluginContext::new(params.clone()) };
        host.set(Control::AmpSustain, 0.25);
        host.set(Control::Filter1Cutoff, 1.5);
        host.choose(Control::Filter1Type, 3);
        assert_eq!(params.get_plain(P::AmpSustain.id()), Some(0.25));
        // A position past the end of the travel is clamped to it.
        let cutoff = params.get_plain(P::Filt1Cutoff.id()).expect("cutoff");
        assert!((cutoff - 20_000.0).abs() < 1e-6, "cutoff {cutoff} Hz");
        assert_eq!(params.get_plain(P::Filt1Type.id()), Some(3.0));
        // The WINDOW knob between two shapes picks the nearer.
        host.set(Control::GrainAWindow, 0.4);
        assert_eq!(params.get_plain(P::GranAWindow.id()), Some(1.0));
        host.choose(Control::GrainAFreeze, 1);
        assert_eq!(params.get_plain(P::GranAFreeze.id()), Some(1.0));
    }

    // ── Loading a sample ─────────────────────────────────────────

    /// A WAV file, made here, in a directory of its own.
    fn wav_file(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("stratum-editor-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join(name);
        #[allow(clippy::cast_precision_loss)]
        let samples: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        std::fs::write(&path, wav(Store::I16, 48_000, &mono(&samples))).expect("a written file");
        (dir, path)
    }

    /// A chosen file loads into the slot and the state, its name shown while
    /// it loads; the slot's grains then read it, as one gesture.
    #[test]
    fn a_chosen_file_loads_and_the_slot_reads_it() {
        let (dir, path) = wav_file("Pad loop.wav");
        let params = Arc::new(Params::default());
        let mut told = None;
        let load = load_chosen(&params, 1, Chosen::File(path.clone()), |name| told = Some(name));
        assert_eq!(load, Load::Loaded);
        assert_eq!(told.as_deref(), Some("PAD LOOP.WAV"));
        assert_eq!(params.samples.current(1).expect("a sample").path(), path.as_path());
        assert!(params.samples.current(0).is_none());

        let recorder = Arc::new(Recorder::default());
        let host = Host { ctx: PluginContext::new(params.clone()).with_bridge(recorder.clone()) };
        let loads = Mutex::new(Loads { samples: [Load::Idle, load], tables: [Load::Idle, Load::Idle], busy: false });
        read_loaded_samples(&host, &loads);
        assert_eq!(recorder.take(), [Sent::Begin(206), Sent::Value(206, 1.0), Sent::End(206)]);
        assert_eq!(loads.lock().expect("loads").samples, [Load::Idle, Load::Idle]);
        // Only once.
        read_loaded_samples(&host, &loads);
        assert!(recorder.take().is_empty());

        // A slot that reads its sample already is left as it is.
        params.set_plain(P::GranASource.id(), 1.0);
        let host = Host { ctx: PluginContext::new(params.clone()).with_bridge(recorder.clone()) };
        let loads = Mutex::new(Loads { samples: [Load::Loaded, Load::Idle], tables: [Load::Idle, Load::Idle], busy: false });
        read_loaded_samples(&host, &loads);
        assert!(recorder.take().is_empty());
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    /// A chosen WAV file imports as a slot's wavetable and switches its Table
    /// Source to Imported as one gesture; bad or short files say why and
    /// leave the slot unchanged.
    #[test]
    fn a_chosen_wavetable_imports_and_switches_table_source() {
        let dir = std::env::temp_dir().join(format!("stratum-table-editor-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join("Glass table.wav");
        std::fs::write(&path, harmonics_wav(&[1, 3, 5], 0.5)).expect("a written wavetable");

        let params = Arc::new(Params::default());
        let mut told = None;
        let load = import_chosen(&params, 0, Chosen::File(path.clone()), |name| told = Some(name));
        assert_eq!(load, Load::Loaded);
        assert_eq!(told.as_deref(), Some("GLASS TABLE.WAV"));
        assert_eq!(params.tables.current(0).expect("an imported table").name(), "Glass table.wav");
        assert!(params.tables.current(1).is_none());

        let recorder = Arc::new(Recorder::default());
        let host = Host { ctx: PluginContext::new(params.clone()).with_bridge(recorder.clone()) };
        let loads = Mutex::new(Loads { samples: [Load::Idle, Load::Idle], tables: [load, Load::Idle], busy: false });
        read_loaded_tables(&host, &loads);
        assert_eq!(recorder.take(), [Sent::Begin(101), Sent::Value(101, 1.0), Sent::End(101)]);
        assert_eq!(loads.lock().expect("loads").tables, [Load::Idle, Load::Idle]);
        // Only once.
        read_loaded_tables(&host, &loads);
        assert!(recorder.take().is_empty());

        // A slot already on Imported is left as it is.
        params.set_plain(P::OscBTableSource.id(), 1.0);
        let host = Host { ctx: PluginContext::new(params.clone()).with_bridge(recorder.clone()) };
        let loads = Mutex::new(Loads { samples: [Load::Idle, Load::Idle], tables: [Load::Idle, Load::Loaded], busy: false });
        read_loaded_tables(&host, &loads);
        assert!(recorder.take().is_empty());

        // Closing the chooser or picking bad/short files keeps the slot as it was.
        let failed = |load: Load| match load {
            Load::Failed(why, _) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(import_chosen(&params, 1, Chosen::Nothing, |_| {}), Load::Idle);
        assert_eq!(
            failed(import_chosen(&params, 1, Chosen::NoChooser, |_| {})),
            "NO FILE CHOOSER (ZENITY OR KDIALOG)"
        );
        assert_eq!(failed(import_chosen(&params, 1, Chosen::Failed("no display".into()), |_| {})), "NO DISPLAY");
        assert_eq!(
            failed(import_chosen(&params, 1, Chosen::File(dir.join("missing.wav")), |_| {})),
            "COULD NOT READ THE FILE"
        );
        let short = dir.join("short.wav");
        std::fs::write(&short, wav(Store::I16, 48_000, &mono(&[0.5; FRAME_LEN - 1]))).expect("short wav");
        assert_eq!(failed(import_chosen(&params, 1, Chosen::File(short), |_| {})), "TOO SHORT (UNDER 2048 SAMPLES)");
        let text = dir.join("notes.wav");
        std::fs::write(&text, "not a wav").expect("text file");
        assert_eq!(failed(import_chosen(&params, 1, Chosen::File(text), |_| {})), "NOT A WAV FILE");
        assert!(params.tables.current(1).is_none());

        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    /// When a slot's grains read its table and Table Source is Imported with
    /// an imported table loaded, the grain screen draws that imported table.
    #[test]
    fn the_grain_screen_shows_an_imported_table_when_reading_the_table() {
        let params = Params::default();
        params
            .load_table_bytes(0, &harmonics_wav(&[1, 5, 9], 0.6), std::path::Path::new("Glass.wav"))
            .expect("the table imports");
        let imported = params.tables.current(0).expect("an imported table");
        let wt = imported.table().expect("a wavetable");

        // Factory selected: grain screen shows factory table.
        let factory = grain_shown(&params, 0, &GrainPicture::EMPTY, false, &Load::Idle, Instant::now());
        assert_eq!(factory.source, Source::Table(0));
        assert_eq!(factory.name, "SINE TO SQUARE");

        // Imported selected: grain screen shows imported table.
        params.set_plain(P::OscATableSource.id(), 1.0);
        let shown = grain_shown(&params, 0, &GrainPicture::EMPTY, false, &Load::Idle, Instant::now());
        assert_eq!(shown.source, Source::ImportedTable(imported.id()));
        assert_eq!(shown.name, "GLASS.WAV");
        assert_eq!(shown.wave(), displays::grain_table(wt));
    }

    /// Closing the chooser changes nothing; a file that does not load says
    /// why, and the slot keeps what it had.
    #[test]
    fn a_failed_load_says_why_and_changes_nothing() {
        let (dir, path) = wav_file("tone.wav");
        let params = Arc::new(Params::default());
        let no_name = |_: String| {};
        assert_eq!(load_chosen(&params, 0, Chosen::Nothing, no_name), Load::Idle);
        let failed = |load: Load| match load {
            Load::Failed(why, _) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(failed(load_chosen(&params, 0, Chosen::NoChooser, no_name)), "NO FILE CHOOSER (ZENITY OR KDIALOG)");
        assert_eq!(failed(load_chosen(&params, 0, Chosen::Failed("no display".into()), no_name)), "NO DISPLAY");
        assert_eq!(failed(load_chosen(&params, 0, Chosen::File(dir.join("missing.wav")), |_| {})), "COULD NOT READ THE FILE");
        let text = dir.join("notes.wav");
        std::fs::write(&text, "not a wav").expect("a written file");
        assert_eq!(failed(load_chosen(&params, 0, Chosen::File(text), |_| {})), "NOT A WAV FILE");
        assert!(params.samples.current(0).is_none());

        // A slot keeps the sample it has when the next one fails.
        assert_eq!(load_chosen(&params, 0, Chosen::File(path.clone()), |_| {}), Load::Loaded);
        failed(load_chosen(&params, 0, Chosen::File(dir.join("missing.wav")), |_| {}));
        assert_eq!(params.samples.current(0).expect("the first sample").path(), path.as_path());
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    #[test]
    fn names_fit_their_screen() {
        assert_eq!(sample_name(&PathBuf::from("/a/b/Field Rec 3.wav")), "FIELD REC 3.WAV");
        assert_eq!(sample_name(&PathBuf::from("restored.wav")), "RESTORED.WAV");
        assert_eq!(fit("SHORT", 8), "SHORT");
        assert_eq!(fit("EXACTLY8", 8), "EXACTLY8");
        assert_eq!(fit("ONE TOO LONG", 8), "ONE TOO…");
        assert_eq!(fit("ÄÖÜÄÖÜÄÖÜ", 4), "ÄÖÜ…");
    }

    /// The line under the grain screen: a load under way or failed first,
    /// then what the slot's grains read that the screen does not say.
    #[test]
    fn the_grain_screen_says_what_it_cannot_show() {
        let now = Instant::now();
        let showing = |granular, wants_sample, sample: Option<&str>| Showing {
            granular,
            wants_sample,
            sample: sample.map(str::to_owned),
        };
        let quiet = showing(true, false, None);
        assert_eq!(grain_note(0, &quiet, &Load::Idle, now), "");
        assert_eq!(grain_note(1, &showing(false, false, None), &Load::Idle, now), "OSC B IS IN WAVETABLE MODE");
        assert_eq!(grain_note(0, &showing(true, true, None), &Load::Idle, now), "NO SAMPLE LOADED: READING THE TABLE");
        assert_eq!(grain_note(0, &showing(true, false, Some("A.WAV")), &Load::Idle, now), "SAMPLE A.WAV");
        assert_eq!(grain_note(0, &showing(true, true, Some("A.WAV")), &Load::Idle, now), "");
        assert_eq!(grain_note(0, &quiet, &Load::Choosing, now), "CHOOSING A WAV FILE…");
        assert_eq!(grain_note(0, &quiet, &Load::Loading("B.WAV".into()), now), "LOADING B.WAV…");
        let failed = Load::Failed("NOT A WAV FILE".into(), now);
        assert_eq!(grain_note(0, &quiet, &failed, now), "NOT LOADED: NOT A WAV FILE");
        // The failure is shown for a while, then the screen goes back.
        assert_eq!(grain_note(0, &quiet, &failed, now + Duration::from_secs(9)), "");
        let long = Load::Loading("A VERY LONG SAMPLE NAME INDEED.WAV".into());
        assert_eq!(grain_note(0, &quiet, &long, now).chars().count(), NOTE_CHARS);
        // Why a chooser could not start is said whole.
        let params = Arc::new(Params::default());
        for (why, said) in [
            ("cannot open display", "NOT LOADED: CANNOT OPEN DISPLAY"),
            ("no Qt platform plugin", "NOT LOADED: NO QT PLATFORM PLUGIN"),
        ] {
            let load = load_chosen(&params, 0, Chosen::Failed(why.into()), |_| {});
            assert_eq!(grain_note(0, &quiet, &load, Instant::now()), said);
        }
    }

    /// Each grain is a bell on the screen at its place in the source, as
    /// bright as its window, and stays at one height while it sounds.
    #[test]
    fn grains_are_drawn_where_they_read() {
        let grains =
            [Shown { at: 0.0, level: 0.0, id: 0 }, Shown { at: 0.5, level: 1.0, id: 37 }, Shown { at: 1.0, level: 0.5, id: 511 }];
        let bells = grain_bells(&grains, 0.5);
        assert_eq!(bells.len(), 3);
        // Kept inside the screen at the ends, centred at the middle.
        let half = 5.0 + 12.0 * 0.5;
        assert_eq!(bells[0].x, half + 2.0);
        assert_eq!(bells[1].x, 123.0);
        assert_eq!(bells[2].x, displays::GRAIN_WIDTH - half - 2.0);
        assert_eq!(bells[1].bell.as_str(), displays::bell(123.0, grain_base(37), half, 18.0));
        assert!((bells[0].level - 0.2).abs() < 1e-6 && (bells[1].level - 1.0).abs() < 1e-6);
        for id in [0, 1, 37, 511, u16::MAX] {
            let base = grain_base(id);
            assert!((48.0..=146.0).contains(&base), "{id}: {base}");
            assert_eq!(base, grain_base(id));
        }
        assert!(grain_bells(&[], 0.5).is_empty());
    }
}

/// The faceplate states CI renders with the real oscillator pictures, for
/// review: `tools/render-faceplate.sh` renders `ui/main.slint` with
/// slint-viewer, which cannot run this crate, so this writes each state's
/// properties, pictures included, as a JSON file for it to load.
///
/// ```bash
/// FACEPLATE_STATES=<dir> cargo test --features clap faceplate_states -- --ignored
/// tools/render-faceplate.sh <out-dir> [aura-dir] <dir>
/// ```
#[cfg(test)]
mod faceplate_states {
    use std::fmt::Write as _;
    use std::path::Path;
    use std::time::Instant;

    use aura::params::Params as _;
    use aura::prelude::{NoteEvent, ParamEnum};

    use super::{
        fit, grain_shown, imported_display_name, mod_row, Grain, Load, ModRow, ENVELOPES, LFOS, P, SLOTS,
        TABLE_NAME_CHARS,
    };
    use crate::displays;
    use crate::factory_tables::{factory_tables, TableChoice};
    use crate::meter::ladder_position;
    use crate::mod_matrix::{ModDestination, ModSource, MOD_SLOTS};
    use crate::table_import::Imported;
    use crate::test_support::render;
    use crate::wav::make::{mono, wav, Store};
    use crate::wavetable::FRAME_LEN;
    use crate::StratumParams;

    enum Value {
        Number(f32),
        Text(String),
        Texts(Vec<String>),
        Switch(bool),
        Grains(Vec<Grain>),
        Rows(Vec<ModRow>),
    }

    fn quoted(text: &str) -> String {
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }

    fn json(values: &[(String, Value)]) -> String {
        let mut out = String::from("{\n");
        for (i, (key, value)) in values.iter().enumerate() {
            let value = match value {
                Value::Number(n) => n.to_string(),
                Value::Text(text) => quoted(text),
                Value::Texts(texts) => {
                    format!("[{}]", texts.iter().map(|text| quoted(text)).collect::<Vec<_>>().join(", "))
                }
                Value::Switch(on) => on.to_string(),
                Value::Grains(grains) => {
                    let grains: Vec<String> = grains
                        .iter()
                        .map(|g| {
                            format!(
                                "{{ \"bell\": {}, \"x\": {}, \"y\": {}, \"level\": {} }}",
                                quoted(&g.bell),
                                g.x,
                                g.y,
                                g.level
                            )
                        })
                        .collect();
                    format!("[{}]", grains.join(", "))
                }
                Value::Rows(rows) => {
                    let rows: Vec<String> = rows
                        .iter()
                        .map(|r| {
                            format!(
                                "{{ \"source\": {}, \"destination\": {}, \"amount\": {} }}",
                                r.source, r.destination, r.amount
                            )
                        })
                        .collect();
                    format!("[{}]", rows.join(", "))
                }
            };
            let comma = if i + 1 == values.len() { "" } else { "," };
            let _ = writeln!(out, "  {}: {value}{comma}", quoted(key));
        }
        out.push_str("}\n");
        out
    }

    fn numbers(values: &[(&str, f32)]) -> Vec<(String, Value)> {
        values.iter().map(|&(key, n)| (key.to_owned(), Value::Number(n))).collect()
    }

    /// An oscillator screen (`osc` is "a" or "b") showing factory `table` at
    /// `position`, as the editor draws it.
    fn oscillator(osc: &str, table: TableChoice, position: f32) -> Vec<(String, Value)> {
        let index = table.to_index();
        let wavetable = &factory_tables()[index];
        let stack = displays::stack(wavetable);
        #[allow(clippy::cast_precision_loss)]
        let numbers = [
            ("table", index as f32),
            ("table-source", 0.0),
            ("position", position),
            ("frames", wavetable.frames() as f32),
        ];
        let mut values: Vec<(String, Value)> =
            numbers.into_iter().map(|(key, n)| (format!("osc-{osc}-{key}"), Value::Number(n))).collect();
        values.push((format!("osc-{osc}-lines"), Value::Texts(stack.lines)));
        values.push((format!("osc-{osc}-skirts"), Value::Texts(stack.skirts)));
        values.push((format!("osc-{osc}-trace"), Value::Text(displays::trace(wavetable, position))));
        values.push((format!("osc-{osc}-table-name"), Value::Text(String::new())));
        values.push((format!("osc-{osc}-table-note"), Value::Text(String::new())));
        values
    }

    /// An oscillator screen (`osc` is "a" or "b") showing `imported` at
    /// `position`, with Table Source on Imported, as the editor draws it.
    fn oscillator_imported(
        osc: &str,
        factory: TableChoice,
        imported: &Imported,
        position: f32,
    ) -> Vec<(String, Value)> {
        let wavetable = imported.table().expect("an imported wavetable");
        let stack = displays::stack(wavetable);
        #[allow(clippy::cast_precision_loss)]
        let numbers = [
            ("table", factory.to_index() as f32),
            ("table-source", 1.0),
            ("position", position),
            ("frames", wavetable.frames() as f32),
        ];
        let mut values: Vec<(String, Value)> =
            numbers.into_iter().map(|(key, n)| (format!("osc-{osc}-{key}"), Value::Number(n))).collect();
        values.push((format!("osc-{osc}-lines"), Value::Texts(stack.lines)));
        values.push((format!("osc-{osc}-skirts"), Value::Texts(stack.skirts)));
        values.push((format!("osc-{osc}-trace"), Value::Text(displays::trace(wavetable, position))));
        values.push((
            format!("osc-{osc}-table-name"),
            Value::Text(fit(&imported_display_name(imported), TABLE_NAME_CHARS)),
        ));
        values.push((format!("osc-{osc}-table-note"), Value::Text(String::new())));
        values
    }

    /// Osc A's and Osc B's warp mode names, WARP and UNISON knobs as `params`
    /// set them, as the editor shows them.
    fn warp_and_unison(params: &StratumParams) -> Vec<(String, Value)> {
        #[allow(clippy::cast_possible_truncation)]
        let plain = |p: P| params.get_plain(p.id()).expect("a parameter") as f32;
        #[allow(clippy::cast_possible_truncation)]
        let knob = |p: P| params.get_normalized(p.id()).expect("a parameter") as f32;
        let mut values = vec![("warp-names".to_owned(), Value::Texts(super::warp_names()))];
        values.extend(numbers(&[
            ("osc-a-warp-mode", plain(P::OscAWarpMode)),
            ("osc-a-warp", knob(P::OscAWarpAmount)),
            ("osc-a-unison", knob(P::OscAUnison)),
            ("osc-b-warp-mode", plain(P::OscBWarpMode)),
            ("osc-b-warp", knob(P::OscBWarpAmount)),
            ("osc-b-unison", knob(P::OscBUnison)),
        ]));
        values
    }

    /// Filter 2, the ENV section showing envelope `envelope` and the LFO
    /// section LFO `lfo` (each from 0), the macros, the effects, the voice
    /// mode and the mod matrix, as `params` set them, as the editor shows
    /// them.
    fn modulation_and_effects(params: &StratumParams, envelope: usize, lfo: usize) -> Vec<(String, Value)> {
        #[allow(clippy::cast_possible_truncation)]
        let plain = |p: P| params.get_plain(p.id()).expect("a parameter") as f32;
        #[allow(clippy::cast_possible_truncation)]
        let knob = |p: P| params.get_normalized(p.id()).expect("a parameter") as f32;
        let [attack, decay, sustain, release] = ENVELOPES[envelope];
        let [rate, depth, phase, shape] = LFOS[lfo];
        #[allow(clippy::cast_precision_loss)]
        let mut values = numbers(&[
            ("filter-2-routing", plain(P::Filt2Routing)),
            ("filter-2-cutoff", knob(P::Filt2Cutoff)),
            ("filter-2-resonance", knob(P::Filt2Resonance)),
            ("filter-2-drive", knob(P::Filt2Drive)),
            ("envelope", envelope as f32),
            ("env-attack", knob(attack)),
            ("env-decay", knob(decay)),
            ("env-sustain", knob(sustain)),
            ("env-release", knob(release)),
            ("lfo", lfo as f32),
            ("lfo-rate", knob(rate)),
            ("lfo-depth", knob(depth)),
            ("lfo-phase", knob(phase)),
            ("lfo-shape", plain(shape)),
            ("macro-1", knob(P::Macro1)),
            ("macro-2", knob(P::Macro2)),
            ("macro-3", knob(P::Macro3)),
            ("macro-4", knob(P::Macro4)),
            ("reverb-size", knob(P::ReverbSize)),
            ("reverb-decay", knob(P::ReverbDecay)),
            ("reverb-tone", knob(P::ReverbTone)),
            ("reverb-mix", knob(P::ReverbMix)),
            ("delay-time", knob(P::DelayTime)),
            ("delay-feedback", knob(P::DelayFeedback)),
            ("delay-tone", knob(P::DelayTone)),
            ("delay-mix", knob(P::DelayMix)),
            ("voice-mode", plain(P::VoiceMode)),
        ]);
        let rows = (0..MOD_SLOTS).map(|slot| mod_row(|p| params.get_plain(p.id()).unwrap_or(0.0), slot)).collect();
        values.extend([
            ("filter-2-on".to_owned(), Value::Switch(plain(P::Filt2On) >= 0.5)),
            ("reverb-on".to_owned(), Value::Switch(plain(P::ReverbOn) >= 0.5)),
            ("delay-on".to_owned(), Value::Switch(plain(P::DelayOn) >= 0.5)),
            ("mod-source-names".to_owned(), Value::Texts(super::mod_source_names())),
            ("mod-destination-names".to_owned(), Value::Texts(super::mod_destination_names())),
            ("mod-slots".to_owned(), Value::Rows(rows)),
        ]);
        values
    }

    /// The MASTER meter lit to `level` dBFS, with its peak hold at `hold`.
    fn meter(level: f32, hold: f32) -> Vec<(String, Value)> {
        let lit = ladder_position(level);
        numbers(&[("meter-left", lit), ("meter-right", lit), ("meter-hold", ladder_position(hold))])
    }

    /// The GRAIN section showing slot `slot` of `params` (0 for Osc A, 1 for
    /// Osc B) as the editor draws it, once `notes` have played for `frames`
    /// samples: the grains on its screen are the ones the engine hands over
    /// at the end.
    fn grain_section(params: &StratumParams, slot: usize, notes: &[NoteEvent], frames: usize) -> Vec<(String, Value)> {
        let _ = render(params, 48_000.0, 256, notes, &[], frames);
        let (picture, fresh) = params.grain_view.read(slot);
        assert!(fresh, "the engine handed the grains over");
        let keys = SLOTS[slot];
        let plain = |p: P| params.get_plain(p.id()).expect("a parameter");
        #[allow(clippy::cast_possible_truncation)]
        let knob = |p: P| params.get_normalized(p.id()).expect("a parameter") as f32;
        let shown = grain_shown(params, slot, &picture, fresh, &Load::Idle, Instant::now());
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let mut values = numbers(&[
            ("grain-slot", slot as f32),
            ("grain-source", plain(keys.source) as f32),
            ("grain-size", knob(keys.size)),
            ("grain-density", knob(keys.density)),
            ("grain-position", knob(keys.position)),
            ("grain-spray", knob(keys.spray)),
            ("grain-frame-spray", knob(keys.frame_spray)),
            ("grain-pitch", knob(keys.pitch)),
            ("grain-scatter", knob(keys.scatter)),
            ("grain-window", knob(keys.window)),
            ("grain-head", shown.head),
            ("grain-spread", shown.spread),
            ("grain-count", shown.count as f32),
        ]);
        values.extend([
            ("frozen".to_owned(), Value::Switch(plain(keys.freeze) >= 0.5)),
            ("grain-granular".to_owned(), Value::Switch(shown.granular)),
            ("grain-wave".to_owned(), Value::Text(shown.wave())),
            ("grain-source-name".to_owned(), Value::Text(shown.name)),
            ("grain-note".to_owned(), Value::Text(shown.note)),
            ("grains".to_owned(), Value::Grains(shown.grains)),
        ]);
        values
    }

    /// A new instance's parameters, with Osc A and Osc B playing `a` and `b`.
    fn with_tables(a: TableChoice, b: TableChoice) -> StratumParams {
        let params = StratumParams::default();
        for (p, table) in [(P::OscATable, a), (P::OscBTable, b)] {
            params.set_plain(p.id(), f64::from(u32::try_from(table.to_index()).expect("a table")));
        }
        params
    }

    /// A chord held from the start.
    fn chord(keys: &[i16]) -> Vec<NoteEvent> {
        keys.iter().zip(1..).map(|(&key, id)| NoteEvent::on(0, id, key, 0.8)).collect()
    }

    /// A made-up recording, three seconds of it: a bell-like chord swelling
    /// and fading twice, over a little noise.
    fn recording() -> Vec<u8> {
        let mut noise = crate::synth::Noise::seeded(3);
        #[allow(clippy::cast_precision_loss)]
        let samples: Vec<f32> = (0..144_000)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let swell = (std::f32::consts::PI * t / 1.5).sin().abs().powf(1.5);
                let tone: f32 = [220.0, 330.0, 495.0, 742.5]
                    .iter()
                    .zip([0.5, 0.3, 0.2, 0.12])
                    .map(|(hz, level)| level * (std::f32::consts::TAU * hz * t).sin())
                    .sum();
                0.7 * swell * tone + 0.05 * noise.sample()
            })
            .collect();
        wav(Store::I16, 48_000, &mono(&samples))
    }

    /// A 16-frame custom wavetable, generated in code for the imported-table
    /// faceplate state: morphs from a warm fundamental to bright bell-like
    /// harmonics.
    #[allow(clippy::cast_precision_loss)]
    fn imported_wavetable() -> Vec<u8> {
        let frames = 16usize;
        let mut samples = Vec::with_capacity(frames * FRAME_LEN);
        for frame in 0..frames {
            let morph = frame as f32 / (frames - 1) as f32;
            for i in 0..FRAME_LEN {
                let phase = std::f32::consts::TAU * i as f32 / FRAME_LEN as f32;
                let wave = 0.55 * phase.sin()
                    + (0.25 * (1.0 - morph) + 0.1) * (2.0 * phase).sin()
                    + (0.3 * morph) * (3.0 * phase).sin()
                    + (0.22 * morph) * (5.0 * phase).sin()
                    + (0.16 * morph * morph) * (7.0 * phase).sin();
                samples.push(wave.clamp(-1.0, 1.0));
            }
        }
        wav(Store::F32, 48_000, &mono(&samples))
    }

    fn states() -> Vec<(&'static str, Vec<(String, Value)>)> {
        // A new instance: every parameter at its default, silent.
        let mut new_instance = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        new_instance.extend(oscillator("a", TableChoice::SineToSquare, 0.0));
        new_instance.extend(oscillator("b", TableChoice::SineToSquare, 0.0));
        new_instance.extend(numbers(&[
            ("osc-a-level", 0.8),
            ("osc-b-level", 0.0),
            ("sub-level", 0.0),
            ("noise-level", 0.0),
            ("filter-1-type", 0.0),
            ("filter-1-cutoff", 1.0),
            ("filter-1-resonance", 0.0),
            ("filter-1-drive", 0.0),
            ("level", 0.8),
        ]));
        new_instance.extend(modulation_and_effects(&StratumParams::default(), 0, 0));
        new_instance.extend(meter(-100.0, -100.0));
        new_instance.extend(numbers(&[("osc-a-mode", 0.0), ("osc-b-mode", 0.0)]));
        new_instance.extend(warp_and_unison(&StratumParams::default()));
        let silent = with_tables(TableChoice::SineToSquare, TableChoice::SineToSquare);
        new_instance.extend(grain_section(&silent, 0, &[], 256));

        // Other tables part way through, Osc A bent in 4-voice unison and Osc
        // B in FM in 2-voice unison, the sub and noise up, a resonant low
        // pass, and a note playing.
        let warped = StratumParams::default();
        for (p, value) in [
            (P::OscAWarpMode, 1.0),
            (P::OscAWarpAmount, 0.4),
            (P::OscAUnison, 4.0),
            (P::OscBWarpMode, 4.0),
            (P::OscBWarpAmount, 0.6),
            (P::OscBUnison, 2.0),
        ] {
            warped.set_plain(p.id(), value);
        }
        let mut tables = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        tables.extend(oscillator("a", TableChoice::VowelWalk, 0.5));
        tables.extend(oscillator("b", TableChoice::StruckBell, 0.3));
        tables.extend(numbers(&[
            ("osc-a-level", 0.8),
            ("osc-b-level", 0.6),
            ("sub-level", 0.4),
            ("noise-level", 0.15),
            ("filter-1-type", 0.0),
            ("filter-1-cutoff", 0.62),
            ("filter-1-resonance", 0.55),
            ("filter-1-drive", 0.3),
            ("level", 0.8),
        ]));
        tables.extend(modulation_and_effects(&StratumParams::default(), 0, 0));
        tables.extend(meter(-9.0, -4.0));
        tables.extend(numbers(&[("osc-a-mode", 0.0), ("osc-b-mode", 0.0)]));
        tables.extend(warp_and_unison(&warped));
        let both = with_tables(TableChoice::VowelWalk, TableChoice::StruckBell);
        tables.extend(grain_section(&both, 0, &[], 256));

        // Two more tables, a driven resonant band pass, and loud.
        let mut filter = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        filter.extend(oscillator("a", TableChoice::NarrowingPulse, 0.8));
        filter.extend(oscillator("b", TableChoice::GlassHarmonics, 0.6));
        filter.extend(numbers(&[
            ("osc-a-level", 0.7),
            ("osc-b-level", 0.5),
            ("sub-level", 0.2),
            ("noise-level", 0.05),
            ("filter-1-type", 2.0),
            ("filter-1-cutoff", 0.45),
            ("filter-1-resonance", 0.8),
            ("filter-1-drive", 0.6),
            ("level", 0.9),
        ]));
        filter.extend(modulation_and_effects(&StratumParams::default(), 0, 0));
        filter.extend(meter(-3.0, -1.0));
        filter.extend(numbers(&[("osc-a-mode", 0.0), ("osc-b-mode", 0.0)]));
        filter.extend(warp_and_unison(&StratumParams::default()));
        let both = with_tables(TableChoice::NarrowingPulse, TableChoice::GlassHarmonics);
        filter.extend(grain_section(&both, 1, &[], 256));

        // Osc A as a cloud of grains from Vowel Walk, frame spray scattering
        // them across the frames and pitch scatter detuning them, a three-note
        // chord playing.
        let params = StratumParams::default();
        for (id, value) in [(200, 1.0), (210, 60.0), (220, 60.0), (230, 0.3), (250, 0.45), (270, 25.0), (280, 1.0)] {
            params.set_plain(id, value);
        }
        params.set_plain(P::OscATable.id(), f64::from(u32::try_from(TableChoice::VowelWalk.to_index()).expect("a table")));
        let mut granular = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        granular.extend(oscillator("a", TableChoice::VowelWalk, 0.0));
        granular.extend(oscillator("b", TableChoice::SineToSquare, 0.0));
        granular.extend(numbers(&[
            ("osc-a-mode", 1.0),
            ("osc-b-mode", 0.0),
            ("osc-a-level", 0.8),
            ("osc-b-level", 0.0),
            ("sub-level", 0.0),
            ("noise-level", 0.0),
            ("filter-1-type", 0.0),
            ("filter-1-cutoff", 1.0),
            ("filter-1-resonance", 0.0),
            ("filter-1-drive", 0.0),
            ("level", 0.8),
        ]));
        granular.extend(modulation_and_effects(&params, 0, 0));
        granular.extend(meter(-30.0, -28.0));
        granular.extend(warp_and_unison(&params));
        granular.extend(grain_section(&params, 0, &chord(&[48, 55, 64]), 24_000));

        // A sample loaded into Osc B, its grains reading it, frozen at a
        // third of the way in and sprayed around there.
        let params = StratumParams::default();
        params.load_sample_bytes(1, &recording(), "Glass swell.wav".into()).expect("the recording loads");
        for (id, value) in [(170, 0.8), (205, 1.0), (206, 1.0), (215, 80.0), (225, 90.0), (235, 0.33), (245, 0.3)] {
            params.set_plain(id, value);
        }
        params.set_plain(295, 1.0);
        let mut sample = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        sample.extend(oscillator("a", TableChoice::SineToSquare, 0.0));
        sample.extend(oscillator("b", TableChoice::SineToSquare, 0.0));
        sample.extend(numbers(&[
            ("osc-a-mode", 0.0),
            ("osc-b-mode", 1.0),
            ("osc-a-level", 0.8),
            ("osc-b-level", 0.8),
            ("sub-level", 0.0),
            ("noise-level", 0.0),
            ("filter-1-type", 0.0),
            ("filter-1-cutoff", 0.8),
            ("filter-1-resonance", 0.2),
            ("filter-1-drive", 0.0),
            ("level", 0.8),
        ]));
        sample.extend(modulation_and_effects(&params, 0, 0));
        sample.extend(meter(-24.0, -20.0));
        sample.extend(warp_and_unison(&params));
        sample.extend(grain_section(&params, 1, &chord(&[60, 67]), 24_000));

        // Modulation and effects: ENV 2 shown, LFO 2 shown as a falling saw,
        // the macros up, five routes in the matrix, filter 2 on in parallel,
        // the reverb and the delay on, and the voice mode on LEGATO.
        let modulated = with_tables(TableChoice::ResonantSaw, TableChoice::GlassHarmonics);
        for (p, value) in [
            (P::OscBLevel, 0.5),
            (P::Filt2On, 1.0),
            (P::Filt2Routing, 1.0),
            (P::Filt2Cutoff, 2_400.0),
            (P::Filt2Resonance, 0.65),
            (P::Filt2Drive, 0.4),
            (P::Env2Attack, 0.04),
            (P::Env2Decay, 0.9),
            (P::Env2Sustain, 0.3),
            (P::Env2Release, 1.5),
            (P::Lfo2Rate, 4.0),
            (P::Lfo2Depth, 0.8),
            (P::Lfo2Phase, 90.0),
            (P::Lfo2Shape, 3.0),
            (P::Macro1, 0.7),
            (P::Macro2, 0.25),
            (P::ReverbOn, 1.0),
            (P::ReverbSize, 0.7),
            (P::ReverbDecay, 4.0),
            (P::ReverbTone, -0.3),
            (P::ReverbMix, 0.35),
            (P::DelayOn, 1.0),
            (P::DelayTime, 250.0),
            (P::DelayFeedback, 0.5),
            (P::DelayTone, 0.2),
            (P::DelayMix, 0.25),
            (P::VoiceMode, 2.0),
        ] {
            modulated.set_plain(p.id(), value);
        }
        let index = |i: usize| f64::from(u32::try_from(i).expect("a choice"));
        for (slot, source, destination, amount) in [
            (0, ModSource::Lfo2, ModDestination::Filter2Cutoff, 0.45),
            (1, ModSource::Env2, ModDestination::OscAWarpAmount, 0.6),
            (2, ModSource::Macro1, ModDestination::OscBPosition, -0.4),
            (3, ModSource::Velocity, ModDestination::Filter1Cutoff, 0.3),
            (4, ModSource::Wheel, ModDestination::Lfo2Depth, 0.8),
        ] {
            let base = 800 + 10 * slot;
            modulated.set_plain(base, index(source.to_index()));
            modulated.set_plain(base + 1, index(destination.to_index()));
            modulated.set_plain(base + 2, amount);
        }
        let mut modulation = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        modulation.extend(oscillator("a", TableChoice::ResonantSaw, 0.25));
        modulation.extend(oscillator("b", TableChoice::GlassHarmonics, 0.6));
        modulation.extend(numbers(&[
            ("osc-a-level", 0.8),
            ("osc-b-level", 0.5),
            ("sub-level", 0.0),
            ("noise-level", 0.0),
            ("filter-1-type", 0.0),
            ("filter-1-cutoff", 0.8),
            ("filter-1-resonance", 0.2),
            ("filter-1-drive", 0.0),
            ("level", 0.8),
            ("osc-a-mode", 0.0),
            ("osc-b-mode", 0.0),
        ]));
        modulation.extend(meter(-12.0, -8.0));
        modulation.extend(warp_and_unison(&modulated));
        modulation.extend(modulation_and_effects(&modulated, 1, 1));
        modulation.extend(grain_section(&modulated, 0, &[], 256));

        // Imported wavetable on Osc A (16 frames) with Table Source = Imported
        // and GRAIN reading Osc A's imported table with Frame Spray and Pitch
        // Scatter turned up; Osc B on Factory.
        let imported_params = with_tables(TableChoice::SineToSquare, TableChoice::StruckBell);
        imported_params
            .load_table_bytes(0, &imported_wavetable(), Path::new("Harmonic glass.wav"))
            .expect("the wavetable imports");
        for (p, value) in [
            (P::OscATableSource, 1.0),
            (P::OscAPosition, 0.4),
            (P::OscBLevel, 0.45),
            (P::GranAMode, 1.0),
            (P::GranASize, 70.0),
            (P::GranADensity, 55.0),
            (P::GranAPosition, 0.35),
            (P::GranAFrameSpray, 0.55),
            (P::GranAScatter, 60.0),
        ] {
            imported_params.set_plain(p.id(), value);
        }
        let imported_a = imported_params.tables.current(0).expect("Osc A's imported table");
        let mut imported_table = vec![("table-names".to_owned(), Value::Texts(super::table_names()))];
        imported_table.extend(oscillator_imported("a", TableChoice::SineToSquare, &imported_a, 0.4));
        imported_table.extend(oscillator("b", TableChoice::StruckBell, 0.3));
        imported_table.extend(numbers(&[
            ("osc-a-mode", 1.0),
            ("osc-b-mode", 0.0),
            ("osc-a-level", 0.8),
            ("osc-b-level", 0.45),
            ("sub-level", 0.0),
            ("noise-level", 0.0),
            ("filter-1-type", 0.0),
            ("filter-1-cutoff", 0.85),
            ("filter-1-resonance", 0.15),
            ("filter-1-drive", 0.0),
            ("level", 0.8),
        ]));
        imported_table.extend(meter(-18.0, -14.0));
        imported_table.extend(warp_and_unison(&imported_params));
        imported_table.extend(modulation_and_effects(&imported_params, 0, 0));
        imported_table.extend(grain_section(&imported_params, 0, &chord(&[52, 59, 64]), 24_000));

        vec![
            ("live-new-instance", new_instance),
            ("live-tables", tables),
            ("live-filter", filter),
            ("live-granular", granular),
            ("live-sample-frozen", sample),
            ("live-modulation", modulation),
            ("live-imported-table", imported_table),
        ]
    }

    /// The states show what they say: the grains the engine handed over are
    /// on the grain screens, and the imported-table state shows its imported
    /// wavetable.
    #[test]
    fn the_grain_states_show_live_grains() {
        let states = states();
        for name in ["live-granular", "live-sample-frozen", "live-imported-table"] {
            let (_, values) = states.iter().find(|(n, _)| *n == name).expect("the state");
            let grains = values.iter().find_map(|(key, value)| match (key.as_str(), value) {
                ("grains", Value::Grains(grains)) => Some(grains.len()),
                _ => None,
            });
            assert!(grains.is_some_and(|n| n > 4), "{name}: {grains:?} grains");
            let head = values.iter().find_map(|(key, value)| match (key.as_str(), value) {
                ("grain-head", Value::Number(head)) => Some(*head),
                _ => None,
            });
            assert!(head.is_some_and(|h| (0.0..=1.0).contains(&h)), "{name}: head {head:?}");
        }
        let (_, imported) = states.iter().find(|(n, _)| *n == "live-imported-table").expect("imported state");
        let name = imported.iter().find_map(|(key, value)| match (key.as_str(), value) {
            ("osc-a-table-name", Value::Text(text)) => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(name, Some("HARMONIC GLASS.WAV"));
    }

    #[test]
    fn the_states_are_well_formed() {
        for (name, values) in states() {
            let text = json(&values);
            assert!(text.starts_with("{\n") && text.ends_with("}\n"), "{name}");
            assert!(!text.contains(",\n}"), "{name}: a trailing comma");
            let mut keys: Vec<&str> = values.iter().map(|(key, _)| key.as_str()).collect();
            keys.sort_unstable();
            let count = keys.len();
            keys.dedup();
            assert_eq!(keys.len(), count, "{name}: a key twice");
        }
        assert_eq!(quoted("a \"b\" \\ c"), r#""a \"b\" \\ c""#);
    }

    #[test]
    #[ignore = "writes files: CI runs it to render the faceplate with the real pictures"]
    fn faceplate_states() {
        let dir = std::env::var_os("FACEPLATE_STATES").expect("FACEPLATE_STATES names the directory to write to");
        let dir = std::path::Path::new(&dir);
        std::fs::create_dir_all(dir).expect("create the states directory");
        for (name, values) in states() {
            let path = dir.join(format!("{name}.json"));
            std::fs::write(&path, json(&values)).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
        }
    }
}
