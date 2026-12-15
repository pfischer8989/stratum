//! The whole plugin, played the way a CLAP host plays it: through its real
//! `clap_entry`, activated at a sample rate, sent its notes in the process
//! call's event list, as CLAP notes or as MIDI, and processed block by block,
//! in blocks of odd and varying sizes. A note must sound, and every sample
//! must be finite, on the default patch, on every factory preset, and after
//! a state saved by the first build loads.
//!
//! The other tests play the synth through `Stratum::process` directly; these
//! go through everything a host goes through first.

use std::ffi::{c_void, CString};
use std::ptr;

// AURA re-exports clap-sys for its `export!` macro. The tests use the same
// types instead of a clap-sys dependency of their own.
use aura::clap::__clap_sys as clap_sys;
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::{
    clap_event_header, clap_event_midi, clap_event_note, clap_input_events, clap_output_events,
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_ON,
};
use clap_sys::ext::params::{clap_param_info, clap_plugin_params, CLAP_EXT_PARAMS};
use clap_sys::ext::preset_load::{clap_plugin_preset_load, CLAP_EXT_PRESET_LOAD};
use clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
use clap_sys::factory::preset_discovery::CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN;
use clap_sys::process::{clap_process, CLAP_PROCESS_ERROR};
use clap_sys::stream::clap_istream;

use crate::test_support::hosted::HostedPlugin;

/// The longest block the host asks for, as it tells the plugin on
/// activation.
const MAX_FRAMES: u32 = 1024;

/// The block sizes a render plays in, in turn, round and round: each size
/// alone, and a sequence that keeps changing.
const BLOCKS: [&[usize]; 6] = [&[1], &[37], &[64], &[511], &[1024], &[1, 37, 64, 511, 1024, 7, 300, 2, 1000, 128]];

/// The sample rates a host activates the plugin at.
const RATES: [f64; 2] = [44_100.0, 48_000.0];

/// How long each render is, in seconds: long enough for the slowest attack
/// of any factory preset to be well under way.
const SECONDS: f64 = 0.5;

/// Where the note starts, in samples from the start of a render: not on a
/// block boundary for most of the block sizes.
const NOTE_AT: u32 = 101;

/// Quieter than this at its peak, over a whole render, is no sound: −60
/// dBFS. One note on the default patch peaks near −42 dBFS (each voice has a
/// sixteenth of full scale, each source a quarter of that), and the quietest
/// factory preset near −47 dBFS.
const SILENT: f32 = 1.0e-3;

/// What the host sends, at its offset in samples from the start of the
/// render.
#[derive(Clone, Copy)]
enum Sent {
    /// A CLAP note-on: its key, and its velocity from 0 to 1.
    Note(u32, i16, f64),
    /// A MIDI 1.0 message, as a host that sends its notes as MIDI does.
    Midi(u32, [u8; 3]),
}

impl Sent {
    fn at(self) -> u32 {
        match self {
            Self::Note(at, ..) | Self::Midi(at, ..) => at,
        }
    }
}

/// A note-on for middle C, as a CLAP note.
const NOTE: Sent = Sent::Note(NOTE_AT, 60, 0.8);
/// The same note-on, as MIDI (channel 1, velocity 100).
const MIDI_NOTE: Sent = Sent::Midi(NOTE_AT, [0x90, 60, 100]);

/// One block's events, as the plugin reads them through its
/// `clap_input_events`.
struct Events {
    notes: Vec<clap_event_note>,
    midi: Vec<clap_event_midi>,
    /// Every event's header, in time order.
    order: Vec<*const clap_event_header>,
}

impl Events {
    /// The events of `sent` from `from` up to `to`, at their offsets in the
    /// block that starts at `from`.
    fn of(sent: &[Sent], from: u32, to: u32) -> Self {
        let header = |time: u32, size: usize, type_: u16| clap_event_header {
            size: u32::try_from(size).expect("event size"),
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        };
        let mut events = Self { notes: Vec::new(), midi: Vec::new(), order: Vec::new() };
        // (time, whether it is MIDI, index in its list).
        let mut placed = Vec::new();
        for &event in sent.iter().filter(|event| (from..to).contains(&event.at())) {
            let time = event.at() - from;
            match event {
                Sent::Note(_, key, velocity) => {
                    placed.push((time, false, events.notes.len()));
                    events.notes.push(clap_event_note {
                        header: header(time, size_of::<clap_event_note>(), CLAP_EVENT_NOTE_ON),
                        note_id: i32::from(key),
                        port_index: 0,
                        channel: 0,
                        key,
                        velocity,
                    });
                }
                Sent::Midi(_, data) => {
                    placed.push((time, true, events.midi.len()));
                    events.midi.push(clap_event_midi {
                        header: header(time, size_of::<clap_event_midi>(), CLAP_EVENT_MIDI),
                        port_index: 0,
                        data,
                    });
                }
            }
        }
        // CLAP sends a block's events in time order. A stable sort keeps
        // those at the same time in the order they were sent.
        placed.sort_by_key(|&(time, ..)| time);
        let order: Vec<*const clap_event_header> = placed
            .iter()
            .map(|&(_, midi, i)| {
                if midi {
                    ptr::from_ref(&events.midi[i]).cast::<clap_event_header>()
                } else {
                    ptr::from_ref(&events.notes[i]).cast::<clap_event_header>()
                }
            })
            .collect();
        events.order = order;
        events
    }
}

unsafe extern "C" fn events_size(list: *const clap_input_events) -> u32 {
    // SAFETY: the list is `play`'s, its `ctx` a live `Events`.
    let events = unsafe { &*(*list).ctx.cast::<Events>() };
    u32::try_from(events.order.len()).expect("event count")
}

unsafe extern "C" fn events_get(list: *const clap_input_events, index: u32) -> *const clap_event_header {
    // SAFETY: as in `events_size`.
    let events = unsafe { &*(*list).ctx.cast::<Events>() };
    events.order.get(index as usize).copied().unwrap_or(ptr::null())
}

unsafe extern "C" fn events_discard(_list: *const clap_output_events, _event: *const clap_event_header) -> bool {
    true
}

/// Activates the plugin at `sample_rate`, plays `sent` for `seconds` in
/// blocks sized `blocks` round and round, then deactivates it. Returns the
/// left and right outputs. Every block starts as NaN, so a sample the plugin
/// leaves unwritten is caught.
fn play(host: &HostedPlugin, sample_rate: f64, blocks: &[usize], sent: &[Sent], seconds: f64) -> [Vec<f32>; 2] {
    assert!(blocks.iter().all(|&len| (1..=MAX_FRAMES as usize).contains(&len)), "block sizes 1 to {MAX_FRAMES}");
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let frames = (sample_rate * seconds).round() as usize;
    let plugin = host.plugin;
    // SAFETY: a live plugin, called in host order.
    unsafe {
        assert!(((*plugin).activate.expect("activate"))(plugin, sample_rate, 1, MAX_FRAMES), "activate failed");
        assert!(((*plugin).start_processing.expect("start_processing"))(plugin), "start_processing failed");
    }
    let mut out = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
    let mut left = vec![0.0f32; MAX_FRAMES as usize];
    let mut right = vec![0.0f32; MAX_FRAMES as usize];
    let mut start = 0;
    for &len in blocks.iter().cycle() {
        if start >= frames {
            break;
        }
        let len = len.min(frames - start);
        left.fill(f32::NAN);
        right.fill(f32::NAN);
        let mut channels = [left.as_mut_ptr(), right.as_mut_ptr()];
        let mut outputs = clap_audio_buffer {
            data32: channels.as_mut_ptr(),
            data64: ptr::null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        };
        let (from, to) = (u32::try_from(start).expect("frames"), u32::try_from(start + len).expect("frames"));
        let events = Events::of(sent, from, to);
        let in_events = clap_input_events {
            ctx: ptr::from_ref(&events).cast_mut().cast::<c_void>(),
            size: Some(events_size),
            get: Some(events_get),
        };
        let out_events = clap_output_events { ctx: ptr::null_mut(), try_push: Some(events_discard) };
        let process = clap_process {
            steady_time: i64::from(from),
            frames_count: to - from,
            transport: ptr::null(),
            audio_inputs: ptr::null(),
            audio_outputs: &raw mut outputs,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &raw const in_events,
            out_events: &raw const out_events,
        };
        // SAFETY: an active, processing plugin; every pointer in `process`
        // is live for the call, and each channel holds `len` samples.
        let status = unsafe { ((*plugin).process.expect("process"))(plugin, &raw const process) };
        assert_ne!(status, CLAP_PROCESS_ERROR, "process failed at sample {start}, in a block of {len}");
        out[0].extend_from_slice(&left[..len]);
        out[1].extend_from_slice(&right[..len]);
        start += len;
    }
    // SAFETY: as above.
    unsafe {
        ((*plugin).stop_processing.expect("stop_processing"))(plugin);
        ((*plugin).deactivate.expect("deactivate"))(plugin);
    }
    out
}

/// Panics unless every sample is finite and the render is not silent.
fn assert_sounds(out: &[Vec<f32>; 2], what: &str) {
    for (c, channel) in out.iter().enumerate() {
        if let Some(i) = channel.iter().position(|s| !s.is_finite()) {
            panic!("{what}: sample {i} of channel {c} is {}", channel[i]);
        }
    }
    let peak = out.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak > SILENT, "{what}: no sound from a note (peak {peak:e})");
}

/// Every parameter's info, as the host sees it.
fn param_infos(host: &HostedPlugin) -> Vec<clap_param_info> {
    let params: &clap_plugin_params = host.extension(CLAP_EXT_PARAMS).expect("clap.params");
    // SAFETY: a live plugin's own extension, with valid pointers.
    unsafe {
        let count = (params.count.expect("count"))(host.plugin);
        (0..count)
            .map(|index| {
                let mut info: clap_param_info = std::mem::zeroed();
                assert!((params.get_info.expect("get_info"))(host.plugin, index, &raw mut info), "param {index}");
                info
            })
            .collect()
    }
}

/// Every parameter's ID and default, as the host sees them.
fn param_defaults(host: &HostedPlugin) -> Vec<(u32, f64)> {
    param_infos(host).iter().map(|info| (info.id, info.default_value)).collect()
}

/// Panics unless every parameter in `expected` reads back, through the
/// host's `get_value`, as the value given, to within a millionth of its
/// range.
fn assert_params(host: &HostedPlugin, expected: &[(u32, f64)], what: &str) {
    let params: &clap_plugin_params = host.extension(CLAP_EXT_PARAMS).expect("clap.params");
    let infos = param_infos(host);
    for &(id, want) in expected {
        let info = infos.iter().find(|info| info.id == id).unwrap_or_else(|| panic!("{what}: no parameter {id}"));
        let mut got = f64::NAN;
        // SAFETY: a live plugin's own extension, with valid pointers.
        assert!(unsafe { (params.get_value.expect("get_value"))(host.plugin, id, &raw mut got) }, "{what}: {id}");
        let tolerance = (info.max_value - info.min_value).abs() * 1.0e-6;
        assert!((got - want).abs() <= tolerance, "{what}: parameter {id} is {got}, not {want}");
    }
}

/// Panics unless at least one of `values` is off its parameter's default,
/// so a load that did nothing cannot pass for one that worked.
fn assert_not_all_default(host: &HostedPlugin, values: &[(u32, f64)], what: &str) {
    let defaults = param_defaults(host);
    let off_default = values.iter().any(|&(id, value)| {
        defaults.iter().find(|&&(known, _)| known == id).is_some_and(|&(_, default)| default != value)
    });
    assert!(off_default, "{what}: every value is its parameter's default");
}

/// A state being read: its bytes, and how many have been read.
struct Reading {
    bytes: Vec<u8>,
    read: usize,
}

unsafe extern "C" fn read_from(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
    // SAFETY: the stream is `load_state`'s, its `ctx` a live `Reading`, and
    // the plugin has room for `size` bytes at `buffer`.
    let reading = unsafe { &mut *(*stream).ctx.cast::<Reading>() };
    let rest = &reading.bytes[reading.read..];
    let n = rest.len().min(usize::try_from(size).unwrap_or(usize::MAX));
    // SAFETY: as above; `n` is no more than either side holds.
    unsafe { ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast::<u8>(), n) };
    reading.read += n;
    i64::try_from(n).expect("size")
}

/// Loads `bytes` as a host loads a project's state.
fn load_state(host: &HostedPlugin, bytes: &[u8]) {
    let state: &clap_plugin_state = host.extension(CLAP_EXT_STATE).expect("clap.state");
    let mut reading = Reading { bytes: bytes.to_vec(), read: 0 };
    let stream = clap_istream { ctx: ptr::from_mut(&mut reading).cast::<c_void>(), read: Some(read_from) };
    // SAFETY: a live plugin's own extension; the stream outlives the call.
    assert!(unsafe { (state.load.expect("load"))(host.plugin, &raw const stream) }, "state load failed");
}

/// The parameter IDs the first build of the plugin had, the oldest a saved
/// project can hold: the oscillators' tables, positions, warps and levels,
/// the grain clouds, filter 1, the sub, the noise, the amp envelope and the
/// master level.
const FIRST_IDS: [u32; 43] = [
    100, 110, 112, 113, 120, 150, 160, 162, 163, 170, // the oscillators
    200, 201, 210, 220, 230, 240, 250, 260, 270, 280, 290, // Osc A's grains
    205, 206, 215, 225, 235, 245, 255, 265, 275, 285, 295, // Osc B's grains
    300, 310, 320, 330, // filter 1
    400, 410, // the sub and the noise
    500, 510, 520, 530, // the amp envelope
    1000, // the master level
];

/// The parameter part of a state (AURA's version 1 layout): a count, then
/// each ID and value.
fn params_blob(values: &[(u32, f64)]) -> Vec<u8> {
    let mut blob = u32::try_from(values.len()).expect("count").to_le_bytes().to_vec();
    for &(id, value) in values {
        blob.extend_from_slice(&id.to_le_bytes());
        blob.extend_from_slice(&value.to_bits().to_le_bytes());
    }
    blob
}

/// Values the first build's state holds off their defaults, still a patch
/// that sounds: Osc A Level down from 0.8 and Filter 1 Cutoff down from
/// fully open.
const FIRST_CHANGED: [(u32, f64); 2] = [(120, 0.6), (300, 1_234.0)];

/// The first build's parameters, each at its default but those in
/// [`FIRST_CHANGED`].
fn first_build_values(host: &HostedPlugin) -> Vec<(u32, f64)> {
    let defaults = param_defaults(host);
    let values: Vec<(u32, f64)> = FIRST_IDS
        .iter()
        .filter_map(|&id| defaults.iter().find(|&&(known, _)| known == id).copied())
        .map(|(id, default)| {
            let changed = FIRST_CHANGED.iter().find(|&&(changed, _)| changed == id);
            (id, changed.map_or(default, |&(_, value)| value))
        })
        .collect();
    assert_eq!(values.len(), FIRST_IDS.len(), "the first build's parameters are all still there");
    values
}

/// A state as the first build saved it, holding `values`: only its own
/// parameters, and of what AURA keeps besides them only the two slots'
/// samples, both empty. No imported tables, no effects, no filter 2, no mod
/// matrix, no voice mode, no warps' or unison's later parameters.
fn first_build_state(values: &[(u32, f64)]) -> Vec<u8> {
    let params = params_blob(values);
    // What AURA keeps besides the parameters: a count, then each key and
    // value, each after its length.
    let mut kept = 2u32.to_le_bytes().to_vec();
    for key in ["sample_a", "sample_b"] {
        kept.extend_from_slice(&u32::try_from(key.len()).expect("key").to_le_bytes());
        kept.extend_from_slice(key.as_bytes());
        kept.extend_from_slice(&0u32.to_le_bytes());
    }
    // AURA's version 2 layout: the parameters, then what it keeps besides.
    let mut state = b"AURA".to_vec();
    state.extend_from_slice(&2u32.to_le_bytes());
    state.extend_from_slice(&u32::try_from(params.len()).expect("length").to_le_bytes());
    state.extend_from_slice(&params);
    state.extend_from_slice(&u32::try_from(kept.len()).expect("length").to_le_bytes());
    state.extend_from_slice(&kept);
    state
}

#[test]
fn a_note_sounds_on_the_default_patch_at_every_rate_and_block_size() {
    for blocks in BLOCKS {
        for (sent, how) in [(NOTE, "a CLAP note"), (MIDI_NOTE, "a MIDI note")] {
            // One instance, activated at each rate in turn, as a host does
            // when its project's rate changes.
            let host = HostedPlugin::new();
            for rate in RATES {
                let out = play(&host, rate, blocks, &[sent], SECONDS);
                assert_sounds(&out, &format!("default patch, {how}, at {rate} Hz in blocks of {blocks:?}"));
            }
        }
    }
}

#[test]
fn a_note_sounds_on_every_factory_preset() {
    let presets = crate::presets::factory_presets();
    assert!(!presets.is_empty());
    for (n, preset) in presets.iter().enumerate() {
        let host = HostedPlugin::new();
        let load: &clap_plugin_preset_load = host.extension(CLAP_EXT_PRESET_LOAD).expect("clap.preset-load");
        let key = CString::new(preset.key).expect("key");
        // SAFETY: a live plugin's own extension, with valid pointers.
        let loaded = unsafe {
            (load.from_location.expect("from_location"))(
                host.plugin,
                CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
                ptr::null(),
                key.as_ptr(),
            )
        };
        assert!(loaded, "{} did not load", preset.key);
        let values = crate::presets::PATCHES
            .iter()
            .find(|patch| patch.key == preset.key)
            .map(|patch| patch.values)
            .expect("the preset's patch");
        assert_not_all_default(&host, values, preset.key);
        assert_params(&host, values, preset.key);
        let (rate, blocks) = (RATES[n % RATES.len()], BLOCKS[n % BLOCKS.len()]);
        for (sent, how) in [(NOTE, "a CLAP note"), (MIDI_NOTE, "a MIDI note")] {
            let out = play(&host, rate, blocks, &[sent], SECONDS);
            assert_sounds(&out, &format!("preset {}, {how}, at {rate} Hz in blocks of {blocks:?}", preset.key));
        }
    }
}

#[test]
fn a_note_sounds_after_a_state_saved_by_the_first_build_loads() {
    let values = first_build_values(&HostedPlugin::new());
    let state = first_build_state(&values);
    for blocks in [BLOCKS[2], BLOCKS[5]] {
        let host = HostedPlugin::new();
        assert_not_all_default(&host, &values, "first build's state");
        load_state(&host, &state);
        assert_params(&host, &values, "first build's state");
        for rate in RATES {
            for (sent, how) in [(NOTE, "a CLAP note"), (MIDI_NOTE, "a MIDI note")] {
                let out = play(&host, rate, blocks, &[sent], SECONDS);
                assert_sounds(&out, &format!("first build's state, {how}, at {rate} Hz in blocks of {blocks:?}"));
            }
        }
    }
    // The parameters alone, as AURA's version 1 layout kept them.
    let host = HostedPlugin::new();
    load_state(&host, &params_blob(&values));
    assert_params(&host, &values, "first build's parameters alone");
    let out = play(&host, RATES[0], BLOCKS[5], &[MIDI_NOTE], SECONDS);
    assert_sounds(&out, "first build's parameters alone");
}
