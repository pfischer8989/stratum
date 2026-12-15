//! Test-only support: a multi-block note renderer, measurements, a counting
//! allocator and a minimal CLAP host.
//!
//! Compiled only under `cfg(test)`; nothing here reaches the plugin binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use aura::prelude::*;

use crate::fft::Fft;
use crate::synth::Synth;
use crate::{Stratum, StratumParams};

// ---------------------------------------------------------------------------
// Measurements
// ---------------------------------------------------------------------------

/// The largest absolute sample over every channel.
pub(crate) fn peak(channels: &[Vec<f32>]) -> f32 {
    channels.iter().flatten().fold(0.0f32, |m, s| m.max(s.abs()))
}

/// The largest sample-to-sample step, starting from silence: a click shows up
/// as a step far above the signal's own.
pub(crate) fn max_step(x: &[f32]) -> f32 {
    let mut last = 0.0f32;
    x.iter().fold(0.0f32, |m, &s| {
        let step = (s - last).abs();
        last = s;
        m.max(step)
    })
}

/// The peak amplitude of the sine at `hz` in `x` (one Hann-windowed DFT bin).
/// Tells pitches apart once `x` is longer than a few periods of their
/// difference.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub(crate) fn tone_level(x: &[f32], hz: f32, sample_rate: f64) -> f32 {
    use std::f64::consts::TAU;
    let (mut re, mut im, mut total) = (0.0f64, 0.0f64, 0.0f64);
    for (i, &s) in x.iter().enumerate() {
        let window = 0.5 - 0.5 * (TAU * i as f64 / x.len() as f64).cos();
        let (sin, cos) = (TAU * f64::from(hz) * i as f64 / sample_rate).sin_cos();
        re += window * f64::from(s) * cos;
        im += window * f64::from(s) * sin;
        total += window;
    }
    (2.0 * re.hypot(im) / total) as f32
}

/// The peak amplitude of each harmonic in one `cycle` of a wave, a power of two
/// long: from 0, the DC offset, to the Nyquist frequency (both of those count
/// double).
#[allow(clippy::cast_precision_loss)]
pub(crate) fn harmonic_levels(cycle: &[f32]) -> Vec<f32> {
    let (mut re, mut im) = (cycle.to_vec(), vec![0.0; cycle.len()]);
    Fft::new().forward(&mut re, &mut im);
    let bins = re.iter().zip(&im).take(cycle.len() / 2 + 1);
    bins.map(|(re, im)| 2.0 * re.hypot(*im) / cycle.len() as f32).collect()
}

/// Panics on the first non-finite sample.
pub(crate) fn assert_finite(channels: &[Vec<f32>], what: &str) {
    for (c, ch) in channels.iter().enumerate() {
        if let Some(i) = ch.iter().position(|s| !s.is_finite()) {
            panic!("{what}: non-finite sample {} at ch={c} i={i}", ch[i]);
        }
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// Runs one `process` call and returns its stereo output and the `NOTE_END`s
/// it sent. The output starts as NaN, so a sample `process` leaves unwritten
/// is caught.
pub(crate) fn process_block(
    state: &mut Synth,
    params: &StratumParams,
    sample_rate: f64,
    notes: &NoteBuffer,
    midi: &UmpBuffer,
    len: usize,
) -> (Vec<Vec<f32>>, NoteBuffer) {
    let mut out = vec![vec![f32::NAN; len]; 2];
    let mut ctx = ProcessContext::new(sample_rate, len);
    ctx.notes = notes.clone();
    ctx.ump = midi.clone();
    // AURA's CLAP wrapper also mirrors every note into the 7-bit MIDI list.
    // The mirror must not make a note sound twice.
    for ev in notes.iter() {
        if let Some(msg) = ev.to_midi1() {
            ctx.midi.push(ev.sample_offset, msg);
        }
    }
    for ev in midi.iter() {
        if let Some(msg) = ev.packet.to_midi1() {
            ctx.midi.push(ev.sample_offset, msg);
        }
    }
    {
        let inputs: [&[f32]; 0] = [];
        let mut out_refs: Vec<&mut [f32]> = out.iter_mut().map(Vec::as_mut_slice).collect();
        let mut buffer = AudioBuffer::from_slices_checked(&inputs, &mut out_refs, len);
        let status = Stratum::process(state, params, &mut buffer, &mut ctx);
        assert_eq!(status, ProcessStatus::Continue);
    }
    (out, std::mem::take(&mut ctx.notes_out))
}

/// What a render made.
pub(crate) struct Rendered {
    /// One buffer per output channel.
    pub(crate) out: Vec<Vec<f32>>,
    /// Every `NOTE_END` sent, at its offset from the start of the render.
    pub(crate) ends: Vec<NoteEvent>,
}

/// Plays CLAP `notes` and raw MIDI `midi` (both at offsets from the start of
/// the render) for `frames` samples, in blocks of `block_size`, the way a host
/// would: smoothers at their values, `init`, `reset`, then one `process` call
/// per block.
pub(crate) fn render(
    params: &StratumParams,
    sample_rate: f64,
    block_size: usize,
    notes: &[NoteEvent],
    midi: &[(u32, MidiMessage)],
    frames: usize,
) -> Rendered {
    render_changing(params, sample_rate, block_size, notes, midi, frames, |_| {})
}

/// [`render`], with `change` called before each block with the block's start,
/// to change `params` as it plays.
pub(crate) fn render_changing(
    params: &StratumParams,
    sample_rate: f64,
    block_size: usize,
    notes: &[NoteEvent],
    midi: &[(u32, MidiMessage)],
    frames: usize,
    change: impl FnMut(usize),
) -> Rendered {
    render_through(params, sample_rate, block_size, notes, midi, frames, false, change)
}

/// [`render_changing`], played if `general_only` as the synth played before
/// it skipped what is switched off: see [`crate::synth::Synth`]'s
/// `general_only`.
#[allow(clippy::cast_possible_truncation, clippy::too_many_arguments)]
pub(crate) fn render_through(
    params: &StratumParams,
    sample_rate: f64,
    block_size: usize,
    notes: &[NoteEvent],
    midi: &[(u32, MidiMessage)],
    frames: usize,
    general_only: bool,
    mut change: impl FnMut(usize),
) -> Rendered {
    assert!(block_size > 0, "block size must be at least 1");
    params.set_sample_rate(sample_rate);
    params.snap_smoothers();
    let mut state = Stratum::init(params, sample_rate);
    Stratum::reset(&mut state, params, &AudioConfig::new(sample_rate, block_size).with_channels(0, 2));
    state.general_only = general_only;

    let mut all_notes = NoteBuffer::new();
    for &ev in notes {
        all_notes.push(ev);
    }
    let mut all_midi = UmpBuffer::new();
    for &(at, msg) in midi {
        all_midi.push(at, Ump::from_midi1(msg));
    }

    let mut rendered = Rendered { out: vec![Vec::with_capacity(frames); 2], ends: Vec::new() };
    for start in (0..frames).step_by(block_size) {
        change(start);
        let len = block_size.min(frames - start);
        let (from, to) = (start as u32, (start + len) as u32);
        let (out, ends) = process_block(
            &mut state,
            params,
            sample_rate,
            &all_notes.slice_rebased(from, to),
            &all_midi.slice_rebased(from, to),
            len,
        );
        for (all, block) in rendered.out.iter_mut().zip(out) {
            all.extend(block);
        }
        for mut ev in ends.iter() {
            assert!((ev.sample_offset as usize) < len, "NOTE_END after its block");
            ev.sample_offset += from;
            rendered.ends.push(ev);
        }
    }
    rendered
}

// ---------------------------------------------------------------------------
// Counting allocator
// ---------------------------------------------------------------------------

/// Global allocator for the test binary that forwards to `System` and, on
/// threads that opted in, counts every allocation. Counting is per thread,
/// so tests running in parallel never see each other's allocations.
pub(crate) struct CountingAllocator;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn note_allocation() {
    // `try_with`: the allocator can run while thread-locals are torn down.
    let counting = COUNTING.try_with(Cell::get).unwrap_or(false);
    if counting {
        let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
    }
}

// SAFETY: every call forwards unchanged to `System`; the counting touches
// only const-initialised thread-locals, which never allocate.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note_allocation();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

/// Runs `f` and returns its result with the number of heap allocations
/// (including reallocations) it made on this thread.
pub(crate) fn count_allocations<R>(f: impl FnOnce() -> R) -> (R, usize) {
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    let result = f();
    COUNTING.with(|c| c.set(false));
    (result, ALLOCATIONS.with(Cell::get))
}

// ---------------------------------------------------------------------------
// A minimal CLAP host
// ---------------------------------------------------------------------------

/// Drives the plugin through its real `clap_entry`, the way a DAW does.
#[cfg(feature = "clap")]
pub(crate) mod hosted {
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr;
    use std::sync::Once;

    // AURA re-exports clap-sys for its `export!` macro. The tests use the same
    // types instead of a clap-sys dependency of their own.
    use aura::clap::__clap_sys as clap_sys;
    use clap_sys::entry::clap_plugin_entry;
    use clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
    use clap_sys::host::clap_host;
    use clap_sys::plugin::clap_plugin;
    use clap_sys::version::CLAP_VERSION;

    unsafe extern "C" fn no_extension(_host: *const clap_host, _id: *const c_char) -> *const c_void {
        ptr::null()
    }

    unsafe extern "C" fn no_request(_host: *const clap_host) {}

    /// The plugin's CLAP entry, initialised once for the test process.
    fn entry() -> &'static clap_plugin_entry {
        static INIT: Once = Once::new();
        let entry = &crate::clap_entry;
        INIT.call_once(|| {
            // SAFETY: `init` is AURA's entry_init, which ignores the path.
            assert!(unsafe { (entry.init.expect("entry init"))(c"".as_ptr()) });
        });
        entry
    }

    /// One initialised plugin instance.
    pub(crate) struct HostedPlugin {
        // The plugin keeps this pointer, so the host lives as long as it.
        _host: Box<clap_host>,
        pub(crate) plugin: *const clap_plugin,
    }

    impl HostedPlugin {
        pub(crate) fn new() -> Self {
            let host = Box::new(clap_host {
                clap_version: CLAP_VERSION,
                host_data: ptr::null_mut(),
                name: c"stratum test".as_ptr(),
                vendor: c"".as_ptr(),
                url: c"".as_ptr(),
                version: c"0".as_ptr(),
                get_extension: Some(no_extension),
                request_restart: Some(no_request),
                request_process: Some(no_request),
                request_callback: Some(no_request),
            });
            // SAFETY: CLAP calls in host order: factory, create, init. Every
            // pointer is checked before use.
            unsafe {
                let factory = (entry().get_factory.expect("get_factory"))(CLAP_PLUGIN_FACTORY_ID.as_ptr())
                    .cast::<clap_plugin_factory>();
                assert!(!factory.is_null(), "no plugin factory");
                let desc = ((*factory).get_plugin_descriptor.expect("get_plugin_descriptor"))(factory, 0);
                assert!(!desc.is_null(), "no plugin descriptor");
                let plugin = ((*factory).create_plugin.expect("create_plugin"))(factory, &*host, (*desc).id);
                assert!(!plugin.is_null(), "create_plugin failed");
                assert!(((*plugin).init.expect("init"))(plugin), "plugin init failed");
                Self { _host: host, plugin }
            }
        }

        /// The plugin's extension `id`. `T` must be that extension's type.
        pub(crate) fn extension<T>(&self, id: &CStr) -> Option<&T> {
            // SAFETY: a live plugin; an extension is a static table in it.
            unsafe {
                ((*self.plugin).get_extension.expect("get_extension"))(self.plugin, id.as_ptr())
                    .cast::<T>()
                    .as_ref()
            }
        }
    }

    impl Drop for HostedPlugin {
        fn drop(&mut self) {
            // SAFETY: a live plugin; nothing uses it after.
            unsafe { ((*self.plugin).destroy.expect("destroy"))(self.plugin) };
        }
    }
}
