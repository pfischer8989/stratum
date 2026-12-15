//! The modulation sources: three envelopes, three LFOs, a random value for
//! each note, the note's velocity and key, the mod wheel, aftertouch and four
//! macros. The mod matrix (`crate::mod_matrix`) routes them; with every
//! slot empty nothing in the sound reads them, so every sound is unchanged
//! to the bit.
//!
//! Each source gives a value in a fixed range. Unipolar sources run from 0 to
//! 1: the envelopes, velocity, the mod wheel, aftertouch and the macros.
//! Bipolar sources run from -1 to 1: the LFOs (times their depth), the random
//! value and the key.
//!
//! - **ENV 1** is the amp envelope (`crate::envelope`), its level now.
//! - **ENV 2** and **ENV 3** are envelopes of their own in each voice, with
//!   the same attack, decay, sustain and release as ENV 1, and the same shape
//!   logic: they start, hold and let go with the note, as ENV 1 does. They
//!   do not decide when a voice ends: ENV 1 alone does.
//! - **LFO 1 to 3** are shared by every voice and run freely from the start,
//!   or a reset, at their rate in hertz; they do not follow the host's tempo
//!   yet. Each has a fixed shape ([`LfoShape`]), a depth that scales it, and
//!   a phase that moves the shape along its cycle.
//! - **Random** is drawn for each note when its envelope starts, the same
//!   for the whole note: in Legato, a note that only changes the pitch keeps
//!   it.
//! - **Velocity** is the note's, from 0 to 1.
//! - **Key** is 0 at middle C (MIDI key 60), and moves 1/60 for each
//!   semitone, to -1 at key 0 and 1 at key 120 and above. In Legato it
//!   follows the pitch.
//! - **Mod wheel** (MIDI CC 1) and **aftertouch** (MIDI channel pressure) are
//!   shared by every voice. Each glides to a new value, the whole range in
//!   [`CONTROL_GLIDE_SECONDS`], so a coarse MIDI step does not jump. CC 121
//!   (Reset All Controllers) sets both back to 0.
//! - **Macro 1 to 4** are parameters, shared by every voice, with the host's
//!   own smoothing.
//!
//! Nothing here allocates; everything is sized when it is made.

use aura::prelude::*;
use aura::MidiStatus;

use crate::envelope::{Adsr, Envelope};

/// How many LFOs there are.
pub const LFOS: usize = 3;
/// How many macros there are.
pub const MACROS: usize = 4;
/// How many [`LfoShape`]s there are.
pub const LFO_SHAPES: usize = 6;
/// How long the mod wheel and aftertouch take, at most, to glide across
/// their whole range to a new value.
pub const CONTROL_GLIDE_SECONDS: f32 = 0.010;
/// The slowest and fastest an LFO runs, in hertz: the LFO Rate parameters'
/// range.
pub const LFO_MIN_HZ: f32 = 0.01;
pub const LFO_MAX_HZ: f32 = 50.0;
/// The MIDI key the Key source is 0 at, middle C, and how many semitones
/// either way it takes to reach -1 or 1.
pub const KEY_CENTRE: f32 = 60.0;
pub const KEY_SPAN: f32 = 60.0;

/// An LFO's shape. The LFO Shape parameters list them in this order, and
/// saved projects depend on the names and the order: new ones go at the end.
/// Each runs from -1 to 1 over one cycle.
#[derive(Debug, ParamEnum)]
pub enum LfoShape {
    /// Starts at 0, rising.
    Sine,
    /// Starts at 0, rising to 1 a quarter of the way through, down to -1 at
    /// three quarters and back up to 0.
    Triangle,
    /// Rises in a straight line from -1 to 1, then drops back.
    #[name = "Saw Up"]
    SawUp,
    /// Falls in a straight line from 1 to -1, then jumps back.
    #[name = "Saw Down"]
    SawDown,
    /// 1 for the first half of the cycle, -1 for the second.
    Square,
    /// A new random value at the start of each cycle, held for the cycle.
    #[name = "Sample and Hold"]
    SampleAndHold,
}

/// What an LFO is set to.
#[derive(Clone, Copy, Debug)]
pub struct LfoSettings {
    /// Its rate, in hertz, from [`LFO_MIN_HZ`] to [`LFO_MAX_HZ`]; outside
    /// that, the nearest.
    pub rate: f32,
    /// How much of the shape is given, from 0 to 1.
    pub depth: f32,
    /// How far along its cycle the shape is moved, from 0 to 1 of a cycle.
    pub phase: f32,
    /// Its [`LfoShape`], as its index.
    pub shape: usize,
}

impl Default for LfoSettings {
    /// The LFO parameters' defaults.
    fn default() -> Self {
        Self { rate: 1.0, depth: 1.0, phase: 0.0, shape: 0 }
    }
}

/// What every modulation source with settings is set to, each sample.
#[derive(Clone, Copy, Debug)]
pub struct ModSettings {
    /// ENV 2's and ENV 3's settings. ENV 1's are the amp envelope's.
    pub envelope_2: Adsr,
    pub envelope_3: Adsr,
    pub lfos: [LfoSettings; LFOS],
    /// Each macro's value, from 0 to 1.
    pub macros: [f32; MACROS],
}

impl Default for ModSettings {
    /// The parameters' defaults: ENV 2 and ENV 3 as ENV 1's.
    fn default() -> Self {
        let envelope = Adsr { attack: 0.005, decay: 0.2, sustain: 1.0, release: 0.02 };
        Self { envelope_2: envelope, envelope_3: envelope, lfos: [LfoSettings::default(); LFOS], macros: [0.0; MACROS] }
    }
}

/// `x` within 0 and 1. Not `clamp`, which would let a NaN through: a NaN is 0.
fn unit(x: f32) -> f32 {
    x.max(0.0).min(1.0)
}

/// A random value from -1 up to just under 1 for cycle `index` of an LFO
/// seeded `seed`: the same every time for the same cycle, so moving the
/// phase back and forth across a cycle's start goes back to the value
/// before, and never draws a new one.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn held(index: u64, seed: u64) -> f32 {
    // SplitMix64's finaliser: every bit of the cycle moves every bit out.
    let mut x = index.wrapping_add(seed).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    // The top 24 bits, as a fraction from -1: exact in an `f32`.
    (x >> 40) as f32 / (1u32 << 23) as f32 - 1.0
}

/// The value of `shape` (an [`LfoShape`]'s index) at `at`, from 0 up to 1 of
/// its cycle, which is cycle `index`; `seed` is for Sample and Hold.
fn shape_at(shape: usize, at: f32, index: u64, seed: u64) -> f32 {
    match shape {
        1 => {
            if at < 0.25 {
                4.0 * at
            } else if at < 0.75 {
                2.0 - 4.0 * at
            } else {
                4.0 * at - 4.0
            }
        }
        2 => 2.0 * at - 1.0,
        3 => 1.0 - 2.0 * at,
        4 => {
            if at < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        5 => held(index, seed),
        _ => (std::f32::consts::TAU * at).sin(),
    }
}

/// One LFO, shared by every voice.
#[derive(Clone, Copy, Debug)]
pub struct Lfo {
    /// Whole cycles run so far, and where it is in the one now, from 0 up to
    /// 1. A double, so even the slowest rate at the highest sample rate
    /// moves it every sample.
    cycles: u64,
    phase: f64,
    /// Its own Sample and Hold values.
    seed: u64,
    /// Where it was in the sample it last moved on from: `cycles` and
    /// `phase` then. Its value there is worked out only when it is read.
    last_cycles: u64,
    last_phase: f64,
}

impl Lfo {
    /// LFO `n`, at the start of its first cycle.
    #[must_use]
    pub fn new(n: usize) -> Self {
        Self {
            cycles: 0,
            phase: 0.0,
            seed: (n as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03),
            last_cycles: 0,
            last_phase: 0.0,
        }
    }

    /// Its value now, from -1 to 1 times its depth, as `settings` are now;
    /// then moves on by one sample at `sample_rate`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn next(&mut self, settings: &LfoSettings, sample_rate: f32) -> f32 {
        self.step(settings.rate, sample_rate);
        self.last_value(settings)
    }

    /// Moves on by one sample at `rate` and `sample_rate`, as [`Self::next`]
    /// does, without working out its value: [`Self::last_value`] gives it.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn step(&mut self, rate: f32, sample_rate: f32) {
        (self.last_cycles, self.last_phase) = (self.cycles, self.phase);
        let rate = rate.max(LFO_MIN_HZ).min(LFO_MAX_HZ);
        self.phase += f64::from(rate) / f64::from(sample_rate);
        if self.phase >= 1.0 {
            let whole = self.phase.floor();
            self.phase -= whole;
            self.cycles = self.cycles.wrapping_add(whole as u64);
        }
    }

    /// Its value, from -1 to 1 times its depth, as `settings` are, in the
    /// sample it last moved on from: what [`Self::next`] gave there.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn last_value(&self, settings: &LfoSettings) -> f32 {
        let at = self.last_phase + f64::from(unit(settings.phase));
        // At most one cycle on, as the phase is below 1.
        let (index, at) =
            if at >= 1.0 { (self.last_cycles.wrapping_add(1), at - 1.0) } else { (self.last_cycles, at) };
        // `at` is below 1 as a double; as a float it can round up to 1, which
        // every shape takes as the start of the next cycle's.
        let value = shape_at(settings.shape, (at as f32).min(1.0 - f32::EPSILON / 2.0), index, self.seed);
        value * unit(settings.depth)
    }
}

/// A value that glides to its target by at most a set step each sample, so
/// it lands on the target exactly.
#[derive(Clone, Copy, Debug, Default)]
struct Glide {
    value: f32,
    target: f32,
}

impl Glide {
    fn next(&mut self, step: f32) -> f32 {
        let now = self.value;
        self.value += (self.target - self.value).max(-step).min(step);
        now
    }
}

/// The sources every voice shares: the LFOs, the mod wheel, aftertouch and
/// the macros.
#[derive(Clone, Copy, Debug)]
pub struct Shared {
    lfos: [Lfo; LFOS],
    /// What the LFOs were set to in the sample [`Self::next`] last ran: their
    /// values there are worked out from them only when read.
    lfo_settings: [LfoSettings; LFOS],
    /// Each LFO's value, held until the LFOs next move on: 0 before they
    /// first do, and after a restart what it was just before.
    held_lfos: Option<[f32; LFOS]>,
    wheel: Glide,
    pressure: Glide,
    /// Each other source's value this sample, as [`Self::next`] last found
    /// it.
    wheel_value: f32,
    pressure_value: f32,
    macros: [f32; MACROS],
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            lfos: std::array::from_fn(Lfo::new),
            lfo_settings: [LfoSettings::default(); LFOS],
            held_lfos: Some([0.0; LFOS]),
            wheel: Glide::default(),
            pressure: Glide::default(),
            wheel_value: 0.0,
            pressure_value: 0.0,
            macros: [0.0; MACROS],
        }
    }
}

impl Shared {
    /// Starts every LFO's cycle again. Each LFO's value, and the mod wheel
    /// and aftertouch, stay where they were until [`Self::next`].
    pub fn restart(&mut self) {
        if self.held_lfos.is_none() {
            self.held_lfos = Some(std::array::from_fn(|n| self.lfo(n)));
        }
        self.lfos = std::array::from_fn(Lfo::new);
    }

    /// Takes a MIDI controller in: the mod wheel, aftertouch, or Reset All
    /// Controllers. Anything else is left alone.
    pub fn control(&mut self, msg: &MidiMessage) {
        let fraction = |x: u8| f32::from(x.min(127)) / 127.0;
        match (msg.status, msg.data1) {
            (MidiStatus::ControlChange, 1) => self.wheel.target = fraction(msg.data2),
            (MidiStatus::ControlChange, 121) => {
                self.wheel.target = 0.0;
                self.pressure.target = 0.0;
            }
            (MidiStatus::ChannelPressure, pressure) => self.pressure.target = fraction(pressure),
            _ => {}
        }
    }

    /// Works out every shared source's value this sample, as `settings` are
    /// now, then moves each on by one sample at `sample_rate`. An LFO's
    /// value is read only where a mod slot routes from it, so only their
    /// places in their cycles move on here: [`Self::lfo`] works a value out
    /// when it is read.
    pub fn next(&mut self, settings: &ModSettings, sample_rate: f32) {
        for (lfo, lfo_settings) in self.lfos.iter_mut().zip(&settings.lfos) {
            lfo.step(lfo_settings.rate, sample_rate);
        }
        self.lfo_settings = settings.lfos;
        self.held_lfos = None;
        let step = 1.0 / (CONTROL_GLIDE_SECONDS * sample_rate);
        self.wheel_value = self.wheel.next(step);
        self.pressure_value = self.pressure.next(step);
        self.macros = settings.macros.map(unit);
    }

    /// LFO `n`'s value this sample, as [`Self::next`] last found it.
    #[must_use]
    pub fn lfo(&self, n: usize) -> f32 {
        match self.held_lfos {
            Some(held) => held[n],
            None => self.lfos[n].last_value(&self.lfo_settings[n]),
        }
    }
}

/// The sources each note has of its own: ENV 2 and ENV 3, its random value,
/// velocity and key. ENV 1 is the amp envelope, which the voice keeps.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoteSources {
    envelope_2: Envelope,
    envelope_3: Envelope,
    random: f32,
    velocity: f32,
    key: f32,
}

/// The Key source for MIDI key `key`.
fn key_source(key: u8) -> f32 {
    ((f32::from(key) - KEY_CENTRE) / KEY_SPAN).max(-1.0).min(1.0)
}

impl NoteSources {
    /// A note's sources at its start: both envelopes at the start of their
    /// attack.
    #[must_use]
    pub fn started(key: u8, velocity: f32, random: f32) -> Self {
        Self {
            envelope_2: Envelope::started(),
            envelope_3: Envelope::started(),
            random,
            velocity: unit(velocity),
            key: key_source(key),
        }
    }

    /// The note moves to `key`, as legato does: only the Key source changes.
    pub fn repitch(&mut self, key: u8) {
        self.key = key_source(key);
    }

    /// The note is let go: both envelopes start their release.
    pub fn release(&mut self) {
        self.envelope_2.release();
        self.envelope_3.release();
    }

    /// Moves both envelopes on by one sample, as `settings` are now.
    pub fn advance(&mut self, settings: &ModSettings, sample_rate: f32) {
        self.envelope_2.next(&settings.envelope_2, sample_rate);
        self.envelope_3.next(&settings.envelope_3, sample_rate);
    }
}

/// A modulation source. The mod matrix's Source parameters list them in
/// this order, after None (`crate::mod_matrix::ModSource`), and saved
/// projects depend on it: new ones go at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Env1,
    Env2,
    Env3,
    Lfo1,
    Lfo2,
    Lfo3,
    Random,
    Velocity,
    Key,
    Wheel,
    Aftertouch,
    Macro1,
    Macro2,
    Macro3,
    Macro4,
}

/// How many [`Source`]s there are.
pub const SOURCES: usize = 15;

impl Source {
    /// Every source, in order.
    pub const ALL: [Self; SOURCES] = [
        Self::Env1,
        Self::Env2,
        Self::Env3,
        Self::Lfo1,
        Self::Lfo2,
        Self::Lfo3,
        Self::Random,
        Self::Velocity,
        Self::Key,
        Self::Wheel,
        Self::Aftertouch,
        Self::Macro1,
        Self::Macro2,
        Self::Macro3,
        Self::Macro4,
    ];

    /// Whether each note has its own: ENV 1, ENV 2, ENV 3, Random, Velocity
    /// and Key. The rest every voice shares.
    #[must_use]
    pub fn is_per_voice(self) -> bool {
        matches!(self, Self::Env1 | Self::Env2 | Self::Env3 | Self::Random | Self::Velocity | Self::Key)
    }

    /// Whether it runs from -1 to 1, rather than from 0 to 1.
    #[must_use]
    pub fn is_bipolar(self) -> bool {
        matches!(self, Self::Lfo1 | Self::Lfo2 | Self::Lfo3 | Self::Random | Self::Key)
    }

    /// Its value now in a voice whose amp envelope is at `env_1`, whose
    /// note's own sources are `note`, with the `shared` sources.
    #[must_use]
    pub fn value(self, env_1: f32, note: &NoteSources, shared: &Shared) -> f32 {
        match self {
            Self::Env1 => env_1,
            Self::Env2 => note.envelope_2.level(),
            Self::Env3 => note.envelope_3.level(),
            Self::Lfo1 => shared.lfo(0),
            Self::Lfo2 => shared.lfo(1),
            Self::Lfo3 => shared.lfo(2),
            Self::Random => note.random,
            Self::Velocity => note.velocity,
            Self::Key => note.key,
            Self::Wheel => shared.wheel_value,
            Self::Aftertouch => shared.pressure_value,
            Self::Macro1 => shared.macros[0],
            Self::Macro2 => shared.macros[1],
            Self::Macro3 => shared.macros[2],
            Self::Macro4 => shared.macros[3],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn lfo(rate: f32, shape: LfoShape) -> LfoSettings {
        LfoSettings { rate, depth: 1.0, phase: 0.0, shape: shape.to_index() }
    }

    /// The next `len` values of `lfo`.
    fn run(lfo: &mut Lfo, settings: &LfoSettings, len: usize) -> Vec<f32> {
        (0..len).map(|_| lfo.next(settings, SR)).collect()
    }

    #[test]
    fn the_shapes_keep_their_names_and_order() {
        let names = ["Sine", "Triangle", "Saw Up", "Saw Down", "Square", "Sample and Hold"];
        assert_eq!(LfoShape::variant_names(), names);
        assert_eq!(LfoShape::variant_count(), LFO_SHAPES);
    }

    /// A rate within the LFO's range whose cycle is [`CYCLE`] samples at
    /// 48 kHz, whose step is exact, so each cycle starts exactly on its
    /// sample.
    const EXACT_HZ: f32 = 46.875;
    const CYCLE: usize = 1024;

    /// Each shape is where it should be a sixteenth of the way through its
    /// cycle, and each quarter on from there, in two cycles running.
    #[test]
    fn each_shape_runs_its_cycle() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        for (shape, wants) in [
            (LfoShape::Sine, [0.382_683, 0.923_88, -0.382_683, -0.923_88]),
            (LfoShape::Triangle, [0.25, 0.75, -0.25, -0.75]),
            (LfoShape::SawUp, [-0.875, -0.375, 0.125, 0.625]),
            (LfoShape::SawDown, [0.875, 0.375, -0.125, -0.625]),
            (LfoShape::Square, [1.0, 1.0, -1.0, -1.0]),
        ] {
            let settings = lfo(EXACT_HZ, shape);
            let values = run(&mut Lfo::new(0), &settings, 2 * CYCLE);
            for (quarter, want) in wants.into_iter().enumerate() {
                for cycle in 0..2 {
                    let got = values[cycle * CYCLE + quarter * CYCLE / 4 + CYCLE / 16];
                    assert!(near(got, want), "{shape:?}, cycle {cycle}, quarter {quarter}: {got}, not {want}");
                }
            }
            // Each starts its cycle where its shape starts.
            let start = [0.0, 0.0, -1.0, 1.0, 1.0][shape.to_index()];
            assert_eq!((values[0], values[CYCLE]), (start, start), "{shape:?}");
        }
    }

    /// The rate sets how many cycles go by in a second: counted by the saw's
    /// drops.
    #[test]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn the_rate_sets_the_cycles_a_second() {
        for rate in [0.5, 1.0, 7.0, 50.0] {
            let values = run(&mut Lfo::new(0), &lfo(rate, LfoShape::SawUp), 4 * SR as usize);
            let drops = values.windows(2).filter(|w| w[1] < w[0]).count();
            let want = (4.0 * rate) as usize;
            assert!(drops.abs_diff(want) <= 1, "{rate} Hz: {drops} cycles in 4 s");
        }
        // The slowest rate still moves at the highest sample rate.
        let mut slow = Lfo::new(0);
        let settings = lfo(LFO_MIN_HZ, LfoShape::SawUp);
        let first = slow.next(&settings, 192_000.0);
        let second = slow.next(&settings, 192_000.0);
        assert!(second > first);
    }

    /// The phase moves the shape along its cycle: a quarter of a cycle on, a
    /// sine starts at its peak.
    #[test]
    fn the_phase_moves_the_shape_along() {
        let mut settings = lfo(EXACT_HZ, LfoShape::Sine);
        settings.phase = 0.25;
        let values = run(&mut Lfo::new(0), &settings, CYCLE);
        assert!((values[0] - 1.0).abs() < 1e-6, "{}", values[0]);
        assert!((values[CYCLE / 2] + 1.0).abs() < 1e-3, "{}", values[CYCLE / 2]);
    }

    /// The depth scales the shape, from nothing to all of it.
    #[test]
    fn the_depth_scales_the_shape() {
        for depth in [0.0, 0.3, 1.0] {
            let mut settings = lfo(EXACT_HZ, LfoShape::Square);
            settings.depth = depth;
            let values = run(&mut Lfo::new(0), &settings, CYCLE);
            assert_eq!(values[0], depth);
            assert_eq!(values[3 * CYCLE / 4], -depth);
        }
    }

    /// Sample and Hold holds one value for each cycle, a new one for the
    /// next, and goes back to the one before if the phase moves back across
    /// a cycle's start.
    #[test]
    fn sample_and_hold_holds_a_value_for_each_cycle() {
        let settings = lfo(EXACT_HZ, LfoShape::SampleAndHold);
        let values = run(&mut Lfo::new(0), &settings, CYCLE * 20);
        let cycles: Vec<&[f32]> = values.chunks(CYCLE).collect();
        for cycle in &cycles {
            assert!(cycle.iter().all(|v| v == &cycle[0]), "a value changed inside a cycle");
            assert!((-1.0..1.0).contains(&cycle[0]));
        }
        let firsts: Vec<f32> = cycles.iter().map(|cycle| cycle[0]).collect();
        assert!(firsts.windows(2).all(|w| w[0] != w[1]), "two cycles in a row held the same value");
        assert!(firsts.iter().any(|&v| v > 0.3) && firsts.iter().any(|&v| v < -0.3), "{firsts:?}");

        // The phase pushed past the cycle's start, and back.
        let mut lfo = Lfo::new(0);
        let mut moved = settings;
        let before = lfo.next(&moved, SR);
        moved.phase = 0.999_9;
        lfo.next(&moved, SR);
        let after = lfo.next(&moved, SR);
        assert_ne!(after, before);
        moved.phase = 0.0;
        assert_eq!(lfo.next(&moved, SR), before);

        // Each LFO holds values of its own.
        assert_ne!(Lfo::new(1).next(&settings, SR), before);
    }

    /// Whatever they are set to, the LFOs stay within -1 and 1.
    #[test]
    fn odd_settings_stay_within_range() {
        for shape in 0..LFO_SHAPES + 2 {
            for (rate, depth, phase) in [
                (f32::NAN, f32::NAN, f32::NAN),
                (-1.0, 2.0, -3.0),
                (f32::INFINITY, -1.0, f32::INFINITY),
                (1e9, 1.0, 1.0),
            ] {
                let settings = LfoSettings { rate, depth, phase, shape };
                for value in run(&mut Lfo::new(2), &settings, 5_000) {
                    assert!(value.is_finite() && (-1.0..=1.0).contains(&value), "{settings:?}: {value}");
                }
            }
        }
    }

    /// The mod wheel and aftertouch glide to each new value, and land on it.
    #[test]
    fn the_wheel_and_aftertouch_glide_to_where_they_are_set() {
        let mut shared = Shared::default();
        let settings = ModSettings::default();
        shared.control(&MidiMessage::control_change(0, 1, 127));
        shared.control(&MidiMessage::channel_pressure(0, 64));
        // The whole range in 480 samples at 48 kHz; a few more to land.
        let glide = 480;
        let mut wheel = Vec::new();
        let mut pressure = Vec::new();
        for _ in 0..glide + 10 {
            shared.next(&settings, SR);
            let note = NoteSources::default();
            wheel.push(Source::Wheel.value(0.0, &note, &shared));
            pressure.push(Source::Aftertouch.value(0.0, &note, &shared));
        }
        assert_eq!(wheel[0], 0.0, "it starts where it was");
        assert!(wheel.windows(2).all(|w| w[1] >= w[0]), "the wheel glides up");
        assert!((wheel[glide / 2] - 0.5).abs() < 0.01, "half way: {}", wheel[glide / 2]);
        assert_eq!(*wheel.last().unwrap(), 1.0);
        assert_eq!(*pressure.last().unwrap(), 64.0 / 127.0);

        // Another controller changes neither, and Reset All Controllers sets
        // both back to 0.
        shared.control(&MidiMessage::control_change(0, 7, 0));
        for _ in 0..glide + 10 {
            shared.next(&settings, SR);
        }
        assert_eq!(shared.wheel_value, 1.0);
        shared.control(&MidiMessage::control_change(0, 121, 0));
        for _ in 0..glide + 10 {
            shared.next(&settings, SR);
        }
        assert_eq!((shared.wheel_value, shared.pressure_value), (0.0, 0.0));
    }

    /// Each LFO reads 0 before the LFOs first move on. A restart starts
    /// their cycles again, but each reads what it read just before, as it
    /// did before the LFOs' values were worked out only when read, until
    /// they next move on, from the start of their cycles.
    #[test]
    fn a_restart_holds_each_lfos_value_until_the_lfos_move_on() {
        let mut shared = Shared::default();
        let values = |shared: &Shared| -> [f32; LFOS] { std::array::from_fn(|n| shared.lfo(n)) };
        assert_eq!(values(&shared), [0.0; LFOS]);
        let mut settings = ModSettings::default();
        for (lfo, (shape, rate)) in settings.lfos.iter_mut().zip([(0, 7.0), (2, 13.0), (4, 3.0)]) {
            lfo.shape = shape;
            lfo.rate = rate;
            lfo.phase = 0.3;
        }
        for _ in 0..1_000 {
            shared.next(&settings, SR);
        }
        let before = values(&shared);
        assert!(before.iter().all(|&v| v != 0.0), "{before:?}");
        shared.restart();
        assert_eq!(values(&shared), before, "held through the restart");
        shared.restart();
        assert_eq!(values(&shared), before, "held through a second restart");
        // Then each LFO starts its cycle again, as a new one does.
        shared.next(&settings, SR);
        let started: [f32; LFOS] = std::array::from_fn(|n| Lfo::new(n).next(&settings.lfos[n], SR));
        assert_eq!(values(&shared), started);
    }

    /// The Key source is 0 at middle C and moves a 60th for each semitone,
    /// within -1 and 1.
    #[test]
    fn the_key_is_centred_on_middle_c() {
        for (key, want) in [(60, 0.0), (72, 0.2), (48, -0.2), (0, -1.0), (120, 1.0), (127, 1.0)] {
            let got = Source::Key.value(0.0, &NoteSources::started(key, 1.0, 0.0), &Shared::default());
            assert!((got - want).abs() < 1e-6, "key {key}: {got}");
        }
    }

    /// ENV 2 and ENV 3 follow the note with the amp envelope's shape logic:
    /// a straight attack, decay to the sustain, and a release on the note's
    /// let-go, each set on its own.
    #[test]
    fn env_2_and_env_3_shape_the_note_as_env_1_does() {
        let mut settings = ModSettings::default();
        settings.envelope_2 = Adsr { attack: 0.010, decay: 0.020, sustain: 0.5, release: 0.040 };
        settings.envelope_3 = Adsr { attack: 0.001, decay: 0.001, sustain: 0.25, release: 0.010 };
        let mut note = NoteSources::started(60, 1.0, 0.0);
        let mut env_1 = Envelope::started();
        let shared = Shared::default();
        let mut levels = Vec::new();
        for _ in 0..2_400 {
            levels.push([Source::Env2.value(0.0, &note, &shared), Source::Env3.value(0.0, &note, &shared)]);
            note.advance(&settings, SR);
            env_1.next(&settings.envelope_2, SR);
            // ENV 2 is the same envelope as ENV 1 set the same way.
            assert_eq!(note.envelope_2.level(), env_1.level());
        }
        assert_eq!(levels[0], [0.0, 0.0], "both start from silence");
        assert!((levels[240][0] - 0.5).abs() < 3e-3, "half way up ENV 2's attack: {}", levels[240][0]);
        assert!((levels[2_000][0] - 0.5).abs() < 1e-6, "ENV 2 holds its sustain");
        assert!((levels[2_000][1] - 0.25).abs() < 1e-6, "ENV 3 holds its sustain");
        note.release();
        env_1.release();
        for _ in 0..1_000 {
            note.advance(&settings, SR);
        }
        assert_eq!(note.envelope_3.level(), 0.0, "ENV 3's 10 ms release is over");
        assert!(note.envelope_2.level() > 0.0, "ENV 2's 40 ms release is not");
    }

    /// Each source gives its own value, within its range.
    #[test]
    fn every_source_is_within_its_range() {
        let mut shared = Shared::default();
        let mut settings = ModSettings::default();
        settings.macros = [0.1, 0.2, f32::NAN, 7.0];
        for (lfo, shape) in settings.lfos.iter_mut().zip([1, 4, 5]) {
            lfo.shape = shape;
            lfo.rate = 13.0;
        }
        shared.control(&MidiMessage::control_change(0, 1, 100));
        let mut note = NoteSources::started(30, 0.7, -0.4);
        for _ in 0..20_000 {
            shared.next(&settings, SR);
            note.advance(&settings, SR);
            for source in Source::ALL {
                let value = source.value(0.6, &note, &shared);
                let low = if source.is_bipolar() { -1.0 } else { 0.0 };
                assert!(value.is_finite() && (low..=1.0).contains(&value), "{source:?}: {value}");
            }
        }
        let value = |source: Source| source.value(0.6, &note, &shared);
        assert_eq!(value(Source::Env1), 0.6);
        assert_eq!(value(Source::Velocity), 0.7);
        assert_eq!(value(Source::Random), -0.4);
        assert_eq!(value(Source::Key), -0.5);
        assert_eq!([Source::Macro1, Source::Macro2, Source::Macro3, Source::Macro4].map(value), [0.1, 0.2, 0.0, 1.0]);
    }
}
