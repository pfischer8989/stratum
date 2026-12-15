//! Stratum's editor: the faceplate (`ui/main.slint`). The controls that have a
//! parameter drive it (see [`param`]); the rest are placeholders for later
//! phases.
//!
//! A knob drag reaches the host as a normal parameter gesture: begin when the
//! knob is grabbed, a value for each move, end when it is let go. A click on a
//! key (a filter type, an oscillator's mode, a grain source), a table stepper
//! key, an oscillator's warp mode name (which steps it on to the next mode) or
//! FREEZE is one whole gesture. Host automation, presets and state
//! loads move the controls: each frame the editor copies every wired
//! parameter's value from the host to its control.
//!
//! The GRAIN section edits one slot at a time, the one its OSC A and OSC B
//! keys pick: its knobs, keys and FREEZE drive that slot's parameters and
//! show that slot's values. Its LOAD key asks the system for a WAV file
//! (`src/file_chooser.rs`) and loads it into the slot on a thread of its own
//! (`StratumParams::load_sample`); once it has loaded, the slot's grains read
//! it.
//!
//! Each frame the editor also draws what the screens and the meter show
//! ([`Screens`]): the oscillator screens from the factory tables
//! (`src/displays.rs`), only when the table or position changed; the grain
//! screen from the source the GRAIN section's slot reads and the grains the
//! audio thread hands over (`src/grain_view.rs`); and the MASTER meter from
//! the output peak the audio thread hands over (`src/meter.rs`). Filter 1's
//! screen draws its own response in `ui/main.slint`.

use std::path::Path;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aura::params::Params as _;
use aura::prelude::*;
use aura_editor::AuraSlintEditor;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::displays;
use crate::factory_tables::{factory_tables, TableChoice};
use crate::file_chooser::{self, Chosen, Open};
use crate::grain_view::{GrainPicture, Shown};
use crate::meter::Ballistics;
use crate::sample::{LoadError, Sample};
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
        Control::OscAPosition => P::OscAPosition,
        Control::OscALevel => P::OscALevel,
        Control::OscBTable => P::OscBTable,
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
        Control::GrainAPitch => P::GranAPitch,
        Control::GrainBPitch => P::GranBPitch,
        Control::GrainAWindow => P::GranAWindow,
        Control::GrainBWindow => P::GranBWindow,
        Control::GrainAFreeze => P::GranAFreeze,
        Control::GrainBFreeze => P::GranBFreeze,
    })
}

/// One oscillator slot's parameters, as the GRAIN section shows them.
#[derive(Clone, Copy)]
struct Slot {
    name: &'static str,
    table: P,
    mode: P,
    source: P,
    size: P,
    density: P,
    position: P,
    spray: P,
    /// No knob drives it yet; the screen shows how far it scatters grains.
    frame_spray: P,
    pitch: P,
    window: P,
    freeze: P,
    /// The key that picks the slot's grain source.
    source_key: Control,
}

/// Osc A's and Osc B's, in the order the OSC A and OSC B keys pick them.
const SLOTS: [Slot; 2] = [
    Slot {
        name: "OSC A",
        table: P::OscATable,
        mode: P::GranAMode,
        source: P::GranASource,
        size: P::GranASize,
        density: P::GranADensity,
        position: P::GranAPosition,
        spray: P::GranASpray,
        frame_spray: P::GranAFrameSpray,
        pitch: P::GranAPitch,
        window: P::GranAWindow,
        freeze: P::GranAFreeze,
        source_key: Control::GrainASource,
    },
    Slot {
        name: "OSC B",
        table: P::OscBTable,
        mode: P::GranBMode,
        source: P::GranBSource,
        size: P::GranBSize,
        density: P::GranBDensity,
        position: P::GranBPosition,
        spray: P::GranBSpray,
        frame_spray: P::GranBFrameSpray,
        pitch: P::GranBPitch,
        window: P::GranBWindow,
        freeze: P::GranBFreeze,
        source_key: Control::GrainBSource,
    },
];

/// The slot the GRAIN section's keys picked: 1 for Osc B, else Osc A.
fn grain_slot(key: i32) -> usize {
    usize::from(key == 1)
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
        if let (Some(p), Some(bridge)) = (param(control), &self.ctx.bridge) {
            bridge.begin_edit(p.id());
        }
    }

    /// `position` is the knob's position, 0 to 1: the normalized value.
    fn set(&self, control: Control, position: f64) {
        let Some(p) = param(control) else { return };
        let normalized = position.clamp(0.0, 1.0);
        match &self.ctx.bridge {
            Some(bridge) => bridge.set_param(p.id(), normalized),
            None => self.ctx.params.set_normalized(p.id(), normalized),
        }
    }

    fn end(&self, control: Control) {
        if let (Some(p), Some(bridge)) = (param(control), &self.ctx.bridge) {
            bridge.end_edit(p.id());
        }
    }

    /// A key picked by a click, or a table stepped to: the choice at `index`
    /// in the parameter's list, as one whole gesture. FREEZE is a choice
    /// too: 0 for off, 1 for on.
    fn choose(&self, control: Control, index: i32) {
        let Some(p) = param(control) else { return };
        let infos = self.ctx.params.param_infos();
        let Some(info) = infos.iter().find(|info| info.id == p.id()) else { return };
        self.begin(control);
        self.set(control, info.range.normalize(f64::from(index)));
        self.end(control);
    }

    /// The parameter's value, as the host has it, or 0 if there is none.
    fn plain(&self, p: P) -> f64 {
        self.ctx.params.get_plain(p.id()).unwrap_or(0.0)
    }
}

// ── Loading a sample ─────────────────────────────────────────────

/// How long the grain screen says why a sample did not load.
const FAILED_SHOWN: Duration = Duration::from_secs(8);

/// Where a sample load the LOAD key started has got to, for one slot.
#[derive(Clone, Debug, Default, PartialEq)]
enum Load {
    #[default]
    Idle,
    /// The system's file chooser is open.
    Choosing,
    /// The file with this name is being read and decoded.
    Loading(String),
    /// It loaded: the editor sets the slot's grains to read it, once.
    Loaded,
    /// It did not load, for this reason, at this time.
    Failed(String, Instant),
}

/// Each slot's load, shared by the editor and the thread a load runs on. It
/// outlives the window, so a load carries on when the editor closes.
#[derive(Debug, Default)]
struct Loads {
    slots: [Load; 2],
    /// Whether a chooser is open or a load running: one at a time.
    busy: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Closes the editor's file chooser, if one is open, when the editor goes,
/// so the LOAD thread waiting on it ends without loading. A thread already
/// decoding a sample still runs to its end: that, like any detached plugin
/// thread, is unsafe only if the host unloads the plugin's binary while it
/// runs.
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

/// The LOAD key, for slot `slot`: asks the user for a WAV file with
/// `chooser` and loads it into the slot, on a thread of its own, unless a
/// load is under way.
fn start_load(params: &Arc<Params>, loads: &Arc<Mutex<Loads>>, chooser: &Arc<Open>, slot: usize) {
    {
        let mut shared = lock(loads);
        if shared.busy {
            return;
        }
        shared.busy = true;
        shared.slots[slot] = Load::Choosing;
    }
    let (params, worker, chooser) = (Arc::clone(params), Arc::clone(loads), Arc::clone(chooser));
    let spawned = std::thread::Builder::new().name("stratum-sample-choose".into()).spawn(move || {
        let title = format!("Load a WAV sample into {}", if slot == 0 { "Osc A" } else { "Osc B" });
        let chosen = file_chooser::choose_wav(&title, &chooser);
        let load = load_chosen(&params, slot, chosen, |name| lock(&worker).slots[slot] = Load::Loading(name));
        let mut shared = lock(&worker);
        shared.slots[slot] = load;
        shared.busy = false;
    });
    if spawned.is_err() {
        let mut shared = lock(loads);
        shared.slots[slot] = Load::Failed("NO FILE CHOOSER".into(), Instant::now());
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

/// Once a sample has loaded into a slot, sets the slot's grains to read it,
/// as one whole gesture, if they read its table.
fn read_loaded_samples(host: &Host, loads: &Mutex<Loads>) {
    for (i, slot) in SLOTS.iter().enumerate() {
        let loaded = {
            let mut shared = lock(loads);
            let loaded = shared.slots[i] == Load::Loaded;
            if loaded {
                shared.slots[i] = Load::Idle;
            }
            loaded
        };
        if loaded && host.plain(slot.source) < 0.5 {
            host.choose(slot.source_key, 1);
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

/// The table and position an oscillator screen shows.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drawn {
    table: usize,
    position: f32,
}

/// How far a position moves before its screen is drawn again.
const POSITION_STEP: f32 = 1.0e-4;

/// What an oscillator screen is redrawn with.
#[derive(Debug, Default, PartialEq)]
struct Redraw {
    /// The table's stack of frames, and how many frames it has.
    stack: Option<(displays::Stack, i32)>,
    /// The wave at the position.
    trace: Option<String>,
}

/// What an oscillator screen should be redrawn with, now that it is to show
/// `table` (a choice index, kept to the factory tables) at `position`: the
/// stack when the table changed, and the trace when the table or the
/// position changed. `drawn` is what it shows, and is updated.
fn redraw(drawn: &mut Option<Drawn>, table: i32, position: f32) -> Redraw {
    let tables = factory_tables();
    let table = usize::try_from(table).unwrap_or(0).min(tables.len() - 1);
    let wavetable = &tables[table];
    let new_table = drawn.is_none_or(|d| d.table != table);
    let moved = drawn.is_some_and(|d| (d.position - position).abs() > POSITION_STEP);
    if !new_table && !moved {
        return Redraw::default();
    }
    *drawn = Some(Drawn { table, position });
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
    /// A loaded sample, by its ID.
    Sample(u32),
}

/// The most characters the grain screen's top line gives the source's name,
/// beside the grain count, and its bottom line: its 246 px at 6 px a
/// character, less the margins.
const NAME_CHARS: usize = 26;
const NOTE_CHARS: usize = 37;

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
    /// The sample its grains read, if they read one; else they read `table`.
    sample: Option<Arc<Sample>>,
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
        match &self.sample {
            Some(sample) => displays::grain_sample(sample.samples()),
            None => displays::grain_table(&factory_tables()[self.table]),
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
    let name = match (&reading, &showing.sample) {
        (Some(_), Some(name)) => fit(name, NAME_CHARS),
        _ => TableChoice::variant_names()[table].to_uppercase(),
    };
    let picture = if live { *picture } else { GrainPicture::EMPTY };
    #[allow(clippy::cast_possible_truncation)]
    let spread = plain(if reading.is_some() { keys.spray } else { keys.frame_spray }) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let size = params.get_normalized(keys.size.id()).unwrap_or(0.0) as f32;
    GrainShown {
        granular: showing.granular,
        source: reading.as_ref().map_or(Source::Table(table), |sample| Source::Sample(sample.id())),
        note: grain_note(slot, &showing, load, now),
        sample: reading,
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
fn draw(ui: &AppWindow, params: &Params, screens: &mut Screens) {
    let Redraw { stack, trace } = redraw(&mut screens.osc_a, ui.get_osc_a_table(), ui.get_osc_a_position());
    if let Some((stack, frames)) = stack {
        ui.set_osc_a_lines(strings(stack.lines));
        ui.set_osc_a_skirts(strings(stack.skirts));
        ui.set_osc_a_frames(frames);
    }
    if let Some(trace) = trace {
        ui.set_osc_a_trace(trace.into());
    }
    let Redraw { stack, trace } = redraw(&mut screens.osc_b, ui.get_osc_b_table(), ui.get_osc_b_position());
    if let Some((stack, frames)) = stack {
        ui.set_osc_b_lines(strings(stack.lines));
        ui.set_osc_b_skirts(strings(stack.skirts));
        ui.set_osc_b_frames(frames);
    }
    if let Some(trace) = trace {
        ui.set_osc_b_trace(trace.into());
    }

    // The output is the same on both channels, so both show the one peak.
    let now = Instant::now();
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
    // The GRAIN section's slot, kept while the editor is closed. A new
    // instance starts on Osc A.
    let grain_slot_kept = Arc::new(AtomicI32::new(0));
    let grain_slot_shown = Arc::clone(&grain_slot_kept);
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
                ui.set_grain_slot(grain_slot_kept.load(Ordering::Relaxed));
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
                gestures.on_chosen(move |control, index| host.choose(control, index));
                ui.global::<SampleLoad>().on_load({
                    let (params, loads, chooser) = (Arc::clone(&loader_params), Arc::clone(&loads), closer.chooser());
                    move |slot| start_load(&params, &loads, &chooser, grain_slot(slot))
                });

                ui
            },
            move |ui, ctx| {
                frame_counter.fetch_add(1, Ordering::Relaxed);

                sync_choice(ctx, P::OscATable, ui.get_osc_a_table(), |v| ui.set_osc_a_table(v));
                sync_choice(ctx, P::GranAMode, ui.get_osc_a_mode(), |v| ui.set_osc_a_mode(v));
                sync_knob(ctx, P::OscAPosition, ui.get_osc_a_position(), |v| ui.set_osc_a_position(v));
                sync_choice(ctx, P::OscAWarpMode, ui.get_osc_a_warp_mode(), |v| ui.set_osc_a_warp_mode(v));
                sync_knob(ctx, P::OscAWarpAmount, ui.get_osc_a_warp(), |v| ui.set_osc_a_warp(v));
                sync_knob(ctx, P::OscAUnison, ui.get_osc_a_unison(), |v| ui.set_osc_a_unison(v));
                sync_knob(ctx, P::OscALevel, ui.get_osc_a_level(), |v| ui.set_osc_a_level(v));
                sync_choice(ctx, P::OscBTable, ui.get_osc_b_table(), |v| ui.set_osc_b_table(v));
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
                sync_knob(ctx, P::AmpAttack, ui.get_amp_attack(), |v| ui.set_amp_attack(v));
                sync_knob(ctx, P::AmpDecay, ui.get_amp_decay(), |v| ui.set_amp_decay(v));
                sync_knob(ctx, P::AmpSustain, ui.get_amp_sustain(), |v| ui.set_amp_sustain(v));
                sync_knob(ctx, P::AmpRelease, ui.get_amp_release(), |v| ui.set_amp_release(v));
                sync_knob(ctx, P::Level, ui.get_level(), |v| ui.set_level(v));

                // The GRAIN section shows the slot its keys picked.
                let slot = grain_slot(ui.get_grain_slot());
                grain_slot_shown.store(ui.get_grain_slot(), Ordering::Relaxed);
                let keys = SLOTS[slot];
                sync_choice(ctx, keys.source, ui.get_grain_source(), |v| ui.set_grain_source(v));
                sync_knob(ctx, keys.size, ui.get_grain_size(), |v| ui.set_grain_size(v));
                sync_knob(ctx, keys.density, ui.get_grain_density(), |v| ui.set_grain_density(v));
                sync_knob(ctx, keys.position, ui.get_grain_position(), |v| ui.set_grain_position(v));
                sync_knob(ctx, keys.spray, ui.get_grain_spray(), |v| ui.set_grain_spray(v));
                sync_knob(ctx, keys.pitch, ui.get_grain_pitch(), |v| ui.set_grain_pitch(v));
                sync_knob(ctx, keys.window, ui.get_grain_window(), |v| ui.set_grain_window(v));
                sync_switch(ctx, keys.freeze, ui.get_frozen(), |v| ui.set_frozen(v));

                read_loaded_samples(&Host { ctx: ctx.clone() }, &frame_loads);
                let load = lock(&frame_loads).slots[slot].clone();
                let mut screens = screens.lock().unwrap_or_else(PoisonError::into_inner);
                draw(ui, &params, &mut screens);
                draw_grains(ui, &params, &mut screens.grain, slot, &load);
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
        fit, grain_base, grain_bells, grain_note, grain_slot, load_chosen, param, read_loaded_samples, redraw,
        sample_name, sync_choice, sync_knob, warp_names, Control, Drawn, Host, Load, Loads, Params, Redraw, Showing,
        P, SLOTS,
    };
    use crate::displays;
    use crate::factory_tables::factory_tables;
    use crate::file_chooser::Chosen;
    use crate::grain_view::Shown;
    use crate::wav::make::{mono, wav, Store};
    use aura::prelude::*;

    /// Every control `ui/widgets.slint` names, but `unwired`.
    const CONTROLS: [Control; 41] = [
        Control::OscATable,
        Control::OscAPosition,
        Control::OscALevel,
        Control::OscBTable,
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
        Control::GrainAPitch,
        Control::GrainBPitch,
        Control::GrainAWindow,
        Control::GrainBWindow,
        Control::GrainAFreeze,
        Control::GrainBFreeze,
    ];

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
            .collect();
        wired.sort_unstable();
        let count = wired.len();
        wired.dedup();
        assert_eq!(wired.len(), count, "two controls drive one parameter");
        assert!(param(Control::Unwired).is_none());

        // Every parameter has a control on the faceplate, bar each slot's
        // Frame Spray and Pitch Scatter: the GRAIN section has no knob for
        // them yet, and where one goes is Paul's call. Its screen shows how
        // far frame spray scatters grains. Nor do the Voice Mode, filter 2's
        // Cutoff, Resonance, Drive, Routing and On, and the modulation
        // sources' settings (ENV 2 and ENV 3, the LFOs and the macros), the
        // mod matrix's 16 slots and the REVERB and DELAY sections yet, which
        // the Phase 3 faceplate change wires, nor each slot's Table Source,
        // which chooses an imported table, with the import itself.
        let mut unwired: Vec<u32> =
            Params::default().param_infos().iter().map(|info| info.id).filter(|id| !wired.contains(id)).collect();
        unwired.sort_unstable();
        let envelopes = [540, 550, 560, 570, 580, 590, 600, 610];
        let lfos = [620, 621, 622, 623, 630, 631, 632, 633, 640, 641, 642, 643];
        let macros = [700, 701, 702, 703];
        // Each slot's Source, Destination and Amount.
        let mod_slots = (800..=950).step_by(10).flat_map(|slot| [slot, slot + 1, slot + 2]);
        let expected: Vec<u32> = [101, 151, 250, 255, 270, 275, 340, 350, 360, 370, 380]
            .into_iter()
            .chain(envelopes)
            .chain(lfos)
            .chain(macros)
            .chain(mod_slots)
            .chain([960, 961, 962, 963, 964, 970, 971, 972, 973, 974])
            .chain([1010])
            .collect();
        assert_eq!(unwired, expected, "the parameters no control drives");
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
            (Control::GrainAPitch, Control::GrainBPitch),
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
            [a.mode, a.source, a.size, a.density, a.position, a.spray, a.pitch, a.window, a.freeze].map(|p| p.id()),
            [200, 201, 210, 220, 230, 240, 260, 280, 290]
        );
        assert_eq!(
            [b.mode, b.source, b.size, b.density, b.position, b.spray, b.pitch, b.window, b.freeze].map(|p| p.id()),
            [205, 206, 215, 225, 235, 245, 265, 285, 295]
        );
        assert_eq!([a.table, b.table].map(|p| p.id()), [100, 150]);
        assert_eq!([a.frame_spray, b.frame_spray].map(|p| p.id()), [250, 255]);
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
            // ATK, DEC and REL: pow(10000, value) ms.
            for p in [P::AmpAttack, P::AmpDecay, P::AmpRelease] {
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
                P::OscAWarpAmount,
                P::OscBWarpAmount,
            ] {
                assert!((range(p).denormalize(position) - position).abs() < 1e-12, "{p:?} at {position}");
            }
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
        let first = redraw(&mut drawn, 0, 0.0);
        assert_eq!(first.stack, Some((displays::stack(&tables[0]), 49)));
        assert_eq!(first.trace, Some(displays::trace(&tables[0], 0.0)));
        assert_eq!(drawn, Some(Drawn { table: 0, position: 0.0 }));

        assert_eq!(redraw(&mut drawn, 0, 0.0), Redraw::default());
        assert_eq!(redraw(&mut drawn, 0, 0.000_05), Redraw::default());

        let moved = redraw(&mut drawn, 0, 0.5);
        assert_eq!(moved.stack, None);
        assert_eq!(moved.trace, Some(displays::trace(&tables[0], 0.5)));

        let stepped = redraw(&mut drawn, 13, 0.5);
        assert_eq!(stepped.stack, Some((displays::stack(&tables[13]), 49)));
        assert_eq!(stepped.trace, Some(displays::trace(&tables[13], 0.5)));

        // A table index out of range is kept to the factory tables.
        let past = redraw(&mut drawn, 99, 0.5);
        assert_eq!(drawn, Some(Drawn { table: 15, position: 0.5 }));
        assert_eq!(past.stack, Some((displays::stack(&tables[15]), 49)));
        redraw(&mut drawn, -1, 0.5);
        assert_eq!(drawn, Some(Drawn { table: 0, position: 0.5 }));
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
        let loads = Mutex::new(Loads { slots: [Load::Idle, load], busy: false });
        read_loaded_samples(&host, &loads);
        assert_eq!(recorder.take(), [Sent::Begin(206), Sent::Value(206, 1.0), Sent::End(206)]);
        assert_eq!(loads.lock().expect("loads").slots, [Load::Idle, Load::Idle]);
        // Only once.
        read_loaded_samples(&host, &loads);
        assert!(recorder.take().is_empty());

        // A slot that reads its sample already is left as it is.
        params.set_plain(P::GranASource.id(), 1.0);
        let host = Host { ctx: PluginContext::new(params.clone()).with_bridge(recorder.clone()) };
        let loads = Mutex::new(Loads { slots: [Load::Loaded, Load::Idle], busy: false });
        read_loaded_samples(&host, &loads);
        assert!(recorder.take().is_empty());
        std::fs::remove_dir_all(&dir).expect("cleaned up");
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
        assert_eq!(grain_note(0, &quiet, &long, now).chars().count(), 37);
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
    use std::time::Instant;

    use aura::params::Params as _;
    use aura::prelude::{NoteEvent, ParamEnum};

    use super::{grain_shown, Grain, Load, P, SLOTS};
    use crate::displays;
    use crate::factory_tables::{factory_tables, TableChoice};
    use crate::meter::ladder_position;
    use crate::test_support::render;
    use crate::wav::make::{mono, wav, Store};
    use crate::StratumParams;

    enum Value {
        Number(f32),
        Text(String),
        Texts(Vec<String>),
        Switch(bool),
        Grains(Vec<Grain>),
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

    /// An oscillator screen (`osc` is "a" or "b") showing `table` at
    /// `position`, as the editor draws it.
    fn oscillator(osc: &str, table: TableChoice, position: f32) -> Vec<(String, Value)> {
        let index = table.to_index();
        let wavetable = &factory_tables()[index];
        let stack = displays::stack(wavetable);
        #[allow(clippy::cast_precision_loss)]
        let numbers = [
            ("table", index as f32),
            ("position", position),
            ("frames", wavetable.frames() as f32),
        ];
        let mut values: Vec<(String, Value)> =
            numbers.into_iter().map(|(key, n)| (format!("osc-{osc}-{key}"), Value::Number(n))).collect();
        values.push((format!("osc-{osc}-lines"), Value::Texts(stack.lines)));
        values.push((format!("osc-{osc}-skirts"), Value::Texts(stack.skirts)));
        values.push((format!("osc-{osc}-trace"), Value::Text(displays::trace(wavetable, position))));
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
            ("grain-pitch", knob(keys.pitch)),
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

    /// The amp envelope at a new instance's values, as knob positions: 5 ms,
    /// 200 ms, full sustain and 20 ms on their 1 ms to 10 s log ranges.
    const AMP_DEFAULTS: [(&str, f32); 4] =
        [("amp-attack", 0.1747), ("amp-decay", 0.5753), ("amp-sustain", 1.0), ("amp-release", 0.3253)];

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
        new_instance.extend(numbers(&AMP_DEFAULTS));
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
        tables.extend(numbers(&AMP_DEFAULTS));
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
        filter.extend(numbers(&AMP_DEFAULTS));
        filter.extend(meter(-3.0, -1.0));
        filter.extend(numbers(&[("osc-a-mode", 0.0), ("osc-b-mode", 0.0)]));
        filter.extend(warp_and_unison(&StratumParams::default()));
        let both = with_tables(TableChoice::NarrowingPulse, TableChoice::GlassHarmonics);
        filter.extend(grain_section(&both, 1, &[], 256));

        // Osc A as a cloud of grains from Vowel Walk, frame spray scattering
        // them across the frames, a three-note chord playing.
        let params = StratumParams::default();
        for (id, value) in [(200, 1.0), (210, 60.0), (220, 60.0), (230, 0.3), (250, 0.45), (280, 1.0)] {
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
        granular.extend(numbers(&AMP_DEFAULTS));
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
        sample.extend(numbers(&AMP_DEFAULTS));
        sample.extend(meter(-24.0, -20.0));
        sample.extend(warp_and_unison(&params));
        sample.extend(grain_section(&params, 1, &chord(&[60, 67]), 24_000));

        vec![
            ("live-new-instance", new_instance),
            ("live-tables", tables),
            ("live-filter", filter),
            ("live-granular", granular),
            ("live-sample-frozen", sample),
        ]
    }

    /// The states show what they say: the grains the engine handed over are
    /// on the grain screens.
    #[test]
    fn the_grain_states_show_live_grains() {
        let states = states();
        for name in ["live-granular", "live-sample-frozen"] {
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
