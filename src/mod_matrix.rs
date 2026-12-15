//! The mod matrix: [`MOD_SLOTS`] slots, each routing one modulation source
//! (`crate::modulation`) to one destination by an amount. A slot's source,
//! destination and amount are parameters of their own (`src/lib.rs`), so
//! hosts automate them and saved projects keep them.
//!
//! **Depth.** Each destination is moved in its parameter's own range, as the
//! host's knob moves it from 0 to 1: a slot adds the source's value times
//! its amount, from -1 to 1, to where the parameter's value sits in that
//! range, and the sum is kept within it. So an amount of 1 with a source at
//! its full value moves a destination across its whole range: a level from
//! 0 to 1, a cutoff from 20 Hz to 20 kHz (its range is logarithmic, so equal
//! steps are equal intervals), an envelope time from 1 ms to 10 s. A
//! unipolar source (an envelope, velocity, the mod wheel, aftertouch, a
//! macro) moves one way, a bipolar one (an LFO, random, key) both ways.
//! Slots with the same destination add up.
//!
//! **The host's value.** The matrix never changes a parameter: what the host
//! shows and automates stays the base value, and the matrix moves only what
//! the voices play.
//!
//! **Per voice.** Each voice moves its destinations by its own sources: its
//! envelopes, its random value, its velocity and its key, and the shared
//! LFOs, mod wheel, aftertouch and macros. The LFOs' rates and depths are
//! shared by every voice, as the LFOs are, so only the shared sources move
//! them; a slot from a voice's own source to an LFO's rate or depth moves
//! nothing.
//!
//! **Smoothness.** Each destination's offset moves to where the slots put it
//! by at most its whole range in [`MOD_GLIDE_SECONDS`], so a slot whose
//! source, destination or amount changes, a square LFO's edge or a Sample and
//! Hold's step glides rather than clicks. That is as fast as the quickest
//! envelope stage (1 ms), so an envelope at an amount of up to 1 is followed
//! as it is. A note starts with its offsets already where its slots put
//! them, as it starts from silence. Each amount is also smoothed by the host
//! over 10 ms.
//!
//! **Control rate.** Each voice works out its moved values, and the filter
//! coefficients they make, once every [`MOD_CONTROL_SAMPLES`] samples (and
//! on its note's first), and goes between them linearly each sample, so
//! nothing steps. The samples are counted from the last reset, so the block
//! size never changes the sound.
//!
//! **Empty.** A slot routes nothing while its source or its destination is
//! None, or its amount is 0. With every slot empty, as every slot starts and
//! the first fifteen factory presets leave it, the voices run exactly the
//! code they ran before there was a matrix, so every sound is unchanged to
//! the bit.
//!
//! Nothing here allocates.

use aura::prelude::*;

use crate::modulation::Source;

/// How many slots the matrix has.
pub const MOD_SLOTS: usize = 16;
/// The shortest time a destination's offset takes to move across its whole
/// range.
pub const MOD_GLIDE_SECONDS: f32 = 0.001;

/// How many samples apart each voice works out its moved values: see the
/// module's notes. 32 samples is 0.67 ms at 48 kHz.
pub const MOD_CONTROL_SAMPLES: u32 = 32;

/// What a slot's Source parameter lists: None, then every modulation source
/// in [`Source::ALL`]'s order. Saved projects depend on the names and the
/// order: new sources go at the end.
#[derive(Debug, ParamEnum)]
pub enum ModSource {
    None,
    #[name = "Env 1"]
    Env1,
    #[name = "Env 2"]
    Env2,
    #[name = "Env 3"]
    Env3,
    #[name = "LFO 1"]
    Lfo1,
    #[name = "LFO 2"]
    Lfo2,
    #[name = "LFO 3"]
    Lfo3,
    Random,
    Velocity,
    Key,
    #[name = "Mod Wheel"]
    Wheel,
    Aftertouch,
    #[name = "Macro 1"]
    Macro1,
    #[name = "Macro 2"]
    Macro2,
    #[name = "Macro 3"]
    Macro3,
    #[name = "Macro 4"]
    Macro4,
}

/// The modulation source a Source parameter's choice `index` names: `None`
/// for its first choice, None, and for one past its last.
#[must_use]
pub fn source(index: usize) -> Option<Source> {
    index.checked_sub(1).and_then(|i| Source::ALL.get(i).copied())
}

/// What a slot's Destination parameter lists: None, then every parameter a
/// slot can move. Saved projects depend on the names and the order: new
/// destinations, such as the effects', go at the end, after the last here.
/// Each moves its parameter of the same name ([`TARGETS`]).
#[derive(Debug, ParamEnum)]
pub enum ModDestination {
    None,
    #[name = "Osc A Position"]
    OscAPosition,
    #[name = "Osc A Warp Amount"]
    OscAWarpAmount,
    #[name = "Osc A Level"]
    OscALevel,
    #[name = "Osc B Position"]
    OscBPosition,
    #[name = "Osc B Warp Amount"]
    OscBWarpAmount,
    #[name = "Osc B Level"]
    OscBLevel,
    #[name = "Osc A Grain Size"]
    GrainASize,
    #[name = "Osc A Grain Density"]
    GrainADensity,
    #[name = "Osc A Grain Position"]
    GrainAPosition,
    #[name = "Osc A Grain Spray"]
    GrainASpray,
    #[name = "Osc A Frame Spray"]
    GrainAFrameSpray,
    #[name = "Osc A Grain Pitch"]
    GrainAPitch,
    #[name = "Osc A Pitch Scatter"]
    GrainAScatter,
    #[name = "Osc B Grain Size"]
    GrainBSize,
    #[name = "Osc B Grain Density"]
    GrainBDensity,
    #[name = "Osc B Grain Position"]
    GrainBPosition,
    #[name = "Osc B Grain Spray"]
    GrainBSpray,
    #[name = "Osc B Frame Spray"]
    GrainBFrameSpray,
    #[name = "Osc B Grain Pitch"]
    GrainBPitch,
    #[name = "Osc B Pitch Scatter"]
    GrainBScatter,
    #[name = "Filter 1 Cutoff"]
    Filter1Cutoff,
    #[name = "Filter 1 Resonance"]
    Filter1Resonance,
    #[name = "Filter 1 Drive"]
    Filter1Drive,
    #[name = "Filter 2 Cutoff"]
    Filter2Cutoff,
    #[name = "Filter 2 Resonance"]
    Filter2Resonance,
    #[name = "Filter 2 Drive"]
    Filter2Drive,
    #[name = "Sub Level"]
    SubLevel,
    #[name = "Noise Level"]
    NoiseLevel,
    #[name = "Amp Attack"]
    AmpAttack,
    #[name = "Amp Decay"]
    AmpDecay,
    #[name = "Amp Sustain"]
    AmpSustain,
    #[name = "Amp Release"]
    AmpRelease,
    #[name = "Env 2 Attack"]
    Env2Attack,
    #[name = "Env 2 Decay"]
    Env2Decay,
    #[name = "Env 2 Sustain"]
    Env2Sustain,
    #[name = "Env 2 Release"]
    Env2Release,
    #[name = "Env 3 Attack"]
    Env3Attack,
    #[name = "Env 3 Decay"]
    Env3Decay,
    #[name = "Env 3 Sustain"]
    Env3Sustain,
    #[name = "Env 3 Release"]
    Env3Release,
    #[name = "LFO 1 Rate"]
    Lfo1Rate,
    #[name = "LFO 1 Depth"]
    Lfo1Depth,
    #[name = "LFO 2 Rate"]
    Lfo2Rate,
    #[name = "LFO 2 Depth"]
    Lfo2Depth,
    #[name = "LFO 3 Rate"]
    Lfo3Rate,
    #[name = "LFO 3 Depth"]
    Lfo3Depth,
}

/// How many destinations there are, not counting None.
pub const DESTINATIONS: usize = 46;

// Each destination has a bit of its own in a `u128`.
const _: () = assert!(DESTINATIONS <= 128);

impl ModDestination {
    /// The destination at [`TARGETS`] index `index`.
    #[must_use]
    pub fn at(index: usize) -> Self {
        Self::from_index(index + 1)
    }

    /// Its index in [`TARGETS`], or `None` for None.
    #[must_use]
    pub fn index(self) -> Option<usize> {
        self.to_index().checked_sub(1)
    }

    /// Its bit in a mask of destinations, by its index in [`TARGETS`]; none
    /// for None.
    #[must_use]
    pub const fn bit(self) -> u128 {
        let i = self as usize;
        if i == 0 { 0 } else { bit(i - 1) }
    }
}

/// How a parameter's value lies along its range, from 0 at its bottom to 1
/// at its top, as the host's knob moves it: the same curve as the
/// parameter's own range, in the engine's units.
#[derive(Clone, Copy, Debug)]
pub enum Taper {
    /// Evenly from the first to the second.
    Linear(f32, f32),
    /// Evenly in ratio, from the first to the second.
    Log(f32, f32),
    /// From the first to the second, the share of the way along to the
    /// power of the third.
    Skewed(f32, f32, f32),
}

impl Taper {
    /// Where `value` lies along the range, from 0 to 1. Outside the range is
    /// its nearer end, and NaN its bottom.
    #[must_use]
    pub fn normalize(self, value: f32) -> f32 {
        // `max` and `min`, not `clamp`, which would let a NaN through.
        let unit = |x: f32| x.max(0.0).min(1.0);
        match self {
            Self::Linear(low, high) => unit((value - low) / (high - low)),
            Self::Log(low, high) => unit((value.max(low) / low).ln() / (high / low).ln()),
            Self::Skewed(low, high, factor) => unit((value - low) / (high - low)).powf(factor),
        }
    }

    /// The value `share` of the way along the range, from 0 to 1. Outside
    /// that is the nearer end, and NaN the bottom.
    #[must_use]
    pub fn denormalize(self, share: f32) -> f32 {
        let share = share.max(0.0).min(1.0);
        match self {
            Self::Linear(low, high) => low + (high - low) * share,
            Self::Log(low, high) => (low * (high / low).powf(share)).max(low).min(high),
            Self::Skewed(low, high, factor) => low + (high - low) * share.powf(1.0 / factor),
        }
    }
}

/// The parameter a destination moves, and how.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    /// The parameter's ID.
    pub id: u32,
    /// Its range's curve, in the engine's units.
    pub taper: Taper,
    /// What the engine's value is for each unit of the parameter's: a grain
    /// size is in milliseconds to the host and in seconds to the engine.
    pub scale: f32,
}

const fn target(id: u32, taper: Taper) -> Target {
    Target { id, taper, scale: 1.0 }
}

/// A level, a position, a spray, a resonance, a drive, a sustain or a depth:
/// evenly from 0 to 1.
const UNIT: Taper = Taper::Linear(0.0, 1.0);
/// An envelope stage's time, in seconds.
const TIME: Taper = Taper::Log(0.001, 10.0);
/// A cutoff, in hertz.
const CUTOFF: Taper = Taper::Log(20.0, 20_000.0);
/// A grain size, in seconds; the parameter's is in milliseconds.
const GRAIN_SIZE: Target = Target { id: 0, taper: Taper::Log(0.005, 0.5), scale: 0.001 };
/// Grains started each second.
const DENSITY: Taper = Taper::Log(1.0, 200.0);
/// Semitones above or below the note.
const PITCH: Taper = Taper::Linear(-24.0, 24.0);
/// Cents of pitch scatter.
const SCATTER: Taper = Taper::Skewed(0.0, 1_200.0, 0.5);
/// An LFO's rate, in hertz.
const RATE: Taper = Taper::Log(0.01, 50.0);

/// Each destination's parameter, in [`ModDestination`]'s order, after None.
pub const TARGETS: [Target; DESTINATIONS] = [
    target(110, UNIT),
    target(113, UNIT),
    target(120, UNIT),
    target(160, UNIT),
    target(163, UNIT),
    target(170, UNIT),
    Target { id: 210, ..GRAIN_SIZE },
    target(220, DENSITY),
    target(230, UNIT),
    target(240, UNIT),
    target(250, UNIT),
    target(260, PITCH),
    target(270, SCATTER),
    Target { id: 215, ..GRAIN_SIZE },
    target(225, DENSITY),
    target(235, UNIT),
    target(245, UNIT),
    target(255, UNIT),
    target(265, PITCH),
    target(275, SCATTER),
    target(300, CUTOFF),
    target(310, UNIT),
    target(320, UNIT),
    target(340, CUTOFF),
    target(350, UNIT),
    target(360, UNIT),
    target(400, UNIT),
    target(410, UNIT),
    target(500, TIME),
    target(510, TIME),
    target(520, UNIT),
    target(530, TIME),
    target(540, TIME),
    target(550, TIME),
    target(560, UNIT),
    target(570, TIME),
    target(580, TIME),
    target(590, TIME),
    target(600, UNIT),
    target(610, TIME),
    target(620, RATE),
    target(621, UNIT),
    target(630, RATE),
    target(631, UNIT),
    target(640, RATE),
    target(641, UNIT),
];

/// `base`, a destination's value as its parameter sets it, along its range
/// `normalized` (as [`Taper::normalize`] gives it), moved by `offset`: the
/// value the voice plays. With no offset it is `base` itself, to the bit.
#[must_use]
pub fn moved(base: f32, normalized: f32, offset: f32, taper: Taper) -> f32 {
    if offset == 0.0 { base } else { taper.denormalize(normalized + offset) }
}

/// What a slot routes from and to, its Source's choice `source` and its
/// Destination's choice `destination`, if it routes anything at any amount:
/// a source and a destination, neither None nor past the last.
#[must_use]
pub fn route(source: usize, destination: usize) -> Option<(Source, usize)> {
    let destination = destination.checked_sub(1).filter(|&d| d < DESTINATIONS)?;
    Some((self::source(source)?, destination))
}

/// What one slot is set to: its source's and its destination's choices, as
/// their indexes, and its amount.
#[derive(Clone, Copy, Debug, Default)]
pub struct Slot {
    pub source: usize,
    pub destination: usize,
    pub amount: f32,
}

/// One slot that routes something.
#[derive(Clone, Copy, Debug)]
struct Route {
    source: Source,
    /// Its destination's index in [`TARGETS`].
    destination: usize,
    /// From -1 to 1, and never 0.
    amount: f32,
}

/// Every slot that routes something this sample, and which destinations
/// they move.
#[derive(Clone, Copy, Debug)]
pub struct Routes {
    routes: [Route; MOD_SLOTS],
    count: usize,
    /// A bit for each destination a route moves, by its index in
    /// [`TARGETS`]: those of each voice's own, and those every voice shares.
    voice: u128,
    shared: u128,
}

impl Default for Routes {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// The bit of destination `index` in a mask.
#[must_use]
pub const fn bit(index: usize) -> u128 {
    1 << index
}

/// Every shared destination's bit: those every voice shares, so only the
/// shared sources move them: the LFOs' rates and depths.
const SHARED: u128 = {
    use ModDestination as D;
    let mut mask = 0;
    let shared = [D::Lfo1Rate, D::Lfo1Depth, D::Lfo2Rate, D::Lfo2Depth, D::Lfo3Rate, D::Lfo3Depth];
    let mut i = 0;
    while i < shared.len() {
        mask |= bit(shared[i] as usize - 1);
        i += 1;
    }
    mask
};

impl Routes {
    /// No slot routes anything.
    pub const EMPTY: Self = Self {
        routes: [Route { source: Source::Env1, destination: 0, amount: 0.0 }; MOD_SLOTS],
        count: 0,
        voice: 0,
        shared: 0,
    };

    /// The slots in `slots` that route something: a source, a destination
    /// and an amount that is not 0. An amount past -1 or 1 is the nearer of
    /// them, and NaN is 0.
    #[must_use]
    pub fn new(slots: &[Slot; MOD_SLOTS]) -> Self {
        let mut routes = Self::EMPTY;
        for slot in slots {
            let amount = slot.amount.clamp(-1.0, 1.0);
            let Some((source, destination)) = route(slot.source, slot.destination) else {
                continue;
            };
            // NaN is not 0, but routes nothing either.
            if amount == 0.0 || amount.is_nan() {
                continue;
            }
            routes.routes[routes.count] = Route { source, destination, amount };
            routes.count += 1;
            if SHARED & bit(destination) == 0 {
                routes.voice |= bit(destination);
            } else {
                routes.shared |= bit(destination);
            }
        }
        routes
    }

    /// The destinations a route moves in each voice, by bit.
    #[must_use]
    pub fn voice(&self) -> u128 {
        self.voice
    }

    /// The destinations every voice shares that a route moves, by bit.
    #[must_use]
    pub fn shared(&self) -> u128 {
        self.shared
    }

    fn iter(&self) -> impl Iterator<Item = &Route> {
        self.routes[..self.count].iter()
    }
}

/// What the mod matrix moves each destination by in one voice, or in all of
/// them for the shared destinations: an offset along its range, from -1 to 1,
/// gliding to where the routes put it.
#[derive(Clone, Copy, Debug)]
pub struct Offsets {
    offsets: [f32; DESTINATIONS],
    /// The destinations whose offset is not 0, by bit.
    live: u128,
    /// Whether the offsets go straight to where the routes put them, as for
    /// a note's first sample.
    fresh: bool,
}

// By hand: std has no `Default` for arrays longer than 32.
impl Default for Offsets {
    fn default() -> Self {
        Self { offsets: [0.0; DESTINATIONS], live: 0, fresh: false }
    }
}

impl Offsets {
    /// A note's at its start: the first [`Self::follow`] puts each offset
    /// where its routes do, at once.
    #[must_use]
    pub fn started() -> Self {
        Self { fresh: true, ..Self::default() }
    }

    /// Moves the offset of each destination in `mask`, and each still not 0,
    /// towards where `routes` put it, by at most `step`. `value` gives each
    /// source's value now. Routes to destinations outside `mask` count for
    /// nothing.
    pub fn follow(&mut self, routes: &Routes, mask: u128, value: impl Fn(Source) -> f32, step: f32) {
        let mut targets = [0.0_f32; DESTINATIONS];
        for route in routes.iter().filter(|route| mask & bit(route.destination) != 0) {
            targets[route.destination] += value(route.source) * route.amount;
        }
        let mut moving = ((routes.voice | routes.shared) & mask) | self.live;
        while moving != 0 {
            let d = moving.trailing_zeros() as usize;
            moving &= moving - 1;
            // `max` and `min`, not `clamp`, which would let a NaN through.
            let target = targets[d].max(-1.0).min(1.0);
            let offset = &mut self.offsets[d];
            let gap = target - *offset;
            // Landing exactly on the target, so a slot let go lands on 0.
            *offset = if self.fresh || gap.abs() <= step { target } else { *offset + step.copysign(gap) };
            if *offset == 0.0 {
                self.live &= !bit(d);
            } else {
                self.live |= bit(d);
            }
        }
        self.fresh = false;
    }

    /// Whether the next [`Self::follow`] puts each offset where its routes
    /// do at once, as for a note's first sample.
    #[must_use]
    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    /// From now on the offsets glide, even if [`Self::follow`] was not
    /// called this sample.
    pub fn settle(&mut self) {
        self.fresh = false;
    }

    /// The destinations whose offset is not 0, by bit.
    #[must_use]
    pub fn live(&self) -> u128 {
        self.live
    }

    /// Destination `index`'s offset.
    #[must_use]
    pub fn get(&self, index: usize) -> f32 {
        self.offsets[index]
    }
}

/// Each destination set in `mask`, by its index in [`TARGETS`], lowest
/// first.
pub fn each(mut mask: u128) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (mask != 0).then(|| {
            let d = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            d
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modulation::SOURCES;

    #[test]
    fn the_sources_keep_their_names_and_order() {
        let names = [
            "None",
            "Env 1",
            "Env 2",
            "Env 3",
            "LFO 1",
            "LFO 2",
            "LFO 3",
            "Random",
            "Velocity",
            "Key",
            "Mod Wheel",
            "Aftertouch",
            "Macro 1",
            "Macro 2",
            "Macro 3",
            "Macro 4",
        ];
        assert_eq!(ModSource::variant_names(), names);
        assert_eq!(ModSource::variant_count(), SOURCES + 1);
        // Each names the source in the same place in `Source::ALL`.
        assert_eq!(source(0), None);
        for (i, want) in Source::ALL.into_iter().enumerate() {
            assert_eq!(source(i + 1), Some(want));
        }
        assert_eq!(source(SOURCES + 1), None);
    }

    #[test]
    fn the_destinations_keep_their_names_and_order() {
        let names = [
            "None",
            "Osc A Position",
            "Osc A Warp Amount",
            "Osc A Level",
            "Osc B Position",
            "Osc B Warp Amount",
            "Osc B Level",
            "Osc A Grain Size",
            "Osc A Grain Density",
            "Osc A Grain Position",
            "Osc A Grain Spray",
            "Osc A Frame Spray",
            "Osc A Grain Pitch",
            "Osc A Pitch Scatter",
            "Osc B Grain Size",
            "Osc B Grain Density",
            "Osc B Grain Position",
            "Osc B Grain Spray",
            "Osc B Frame Spray",
            "Osc B Grain Pitch",
            "Osc B Pitch Scatter",
            "Filter 1 Cutoff",
            "Filter 1 Resonance",
            "Filter 1 Drive",
            "Filter 2 Cutoff",
            "Filter 2 Resonance",
            "Filter 2 Drive",
            "Sub Level",
            "Noise Level",
            "Amp Attack",
            "Amp Decay",
            "Amp Sustain",
            "Amp Release",
            "Env 2 Attack",
            "Env 2 Decay",
            "Env 2 Sustain",
            "Env 2 Release",
            "Env 3 Attack",
            "Env 3 Decay",
            "Env 3 Sustain",
            "Env 3 Release",
            "LFO 1 Rate",
            "LFO 1 Depth",
            "LFO 2 Rate",
            "LFO 2 Depth",
            "LFO 3 Rate",
            "LFO 3 Depth",
        ];
        assert_eq!(ModDestination::variant_names(), names);
        assert_eq!(ModDestination::variant_count(), DESTINATIONS + 1);
        assert_eq!(ModDestination::None.index(), None);
        for d in 0..DESTINATIONS {
            assert_eq!(ModDestination::at(d).index(), Some(d));
        }
    }

    /// Each taper goes from its bottom at 0 to its top at 1, and back.
    #[test]
    fn tapers_run_from_bottom_to_top_and_back() {
        for target in TARGETS {
            let taper = target.taper;
            let (low, high) = (taper.denormalize(0.0), taper.denormalize(1.0));
            assert!(low < high, "{target:?}");
            assert_eq!(taper.normalize(low), 0.0, "{target:?}");
            assert!((taper.normalize(high) - 1.0).abs() < 1e-6, "{target:?}");
            for share in [0.1, 0.25, 0.5, 0.9] {
                let back = taper.normalize(taper.denormalize(share));
                assert!((back - share).abs() < 1e-4, "{target:?} at {share}: back at {back}");
            }
            // Past the ends, and NaN, are kept within the range.
            assert_eq!(taper.denormalize(-3.0), low);
            assert_eq!(taper.denormalize(f32::NAN), low);
            assert_eq!(taper.denormalize(7.0), high);
            assert_eq!(taper.normalize(f32::NAN), 0.0);
        }
    }

    /// No offset leaves the base value to the bit, whatever it is.
    #[test]
    fn no_offset_is_the_base_value() {
        for base in [0.0, 0.123_456_7, 20_000.0, f32::NAN] {
            let played = moved(base, CUTOFF.normalize(base), 0.0, CUTOFF);
            assert_eq!(played.to_bits(), base.to_bits());
        }
        assert_eq!(moved(1_000.0, CUTOFF.normalize(1_000.0), 1.0, CUTOFF), 20_000.0);
        assert_eq!(moved(1_000.0, CUTOFF.normalize(1_000.0), -1.0, CUTOFF), 20.0);
    }

    fn slots(set: &[(usize, Slot)]) -> [Slot; MOD_SLOTS] {
        let mut slots = [Slot::default(); MOD_SLOTS];
        for &(i, slot) in set {
            slots[i] = slot;
        }
        slots
    }

    fn slot(source: ModSource, destination: ModDestination, amount: f32) -> Slot {
        Slot { source: source.to_index(), destination: destination.to_index(), amount }
    }

    /// A slot routes something only with a source, a destination and an
    /// amount; the LFOs' rates and depths are shared, the rest per voice.
    #[test]
    fn only_whole_slots_route() {
        assert_eq!(Routes::new(&[Slot::default(); MOD_SLOTS]).count, 0);
        let routes = Routes::new(&slots(&[
            (0, slot(ModSource::None, ModDestination::OscALevel, 1.0)),
            (1, slot(ModSource::Velocity, ModDestination::None, 1.0)),
            (2, slot(ModSource::Velocity, ModDestination::OscALevel, 0.0)),
            (3, slot(ModSource::Velocity, ModDestination::OscALevel, f32::NAN)),
            (4, Slot { source: 99, destination: 99, amount: 1.0 }),
        ]));
        assert_eq!(routes.count, 0);
        assert_eq!((routes.voice(), routes.shared()), (0, 0));

        let routes = Routes::new(&slots(&[
            (5, slot(ModSource::Lfo1, ModDestination::Filter1Cutoff, 0.5)),
            (9, slot(ModSource::Macro2, ModDestination::Lfo2Rate, -3.0)),
        ]));
        assert_eq!(routes.count, 2);
        let cutoff = ModDestination::Filter1Cutoff.index().unwrap();
        let rate = ModDestination::Lfo2Rate.index().unwrap();
        assert_eq!((routes.voice(), routes.shared()), (bit(cutoff), bit(rate)));
        assert_eq!(routes.routes[1].amount, -1.0, "the amount is kept within -1 and 1");
    }

    /// Offsets glide to where the routes put them, by the step a sample, and
    /// land exactly; slots on the same destination add up; a note's first
    /// sample goes straight there.
    #[test]
    fn offsets_glide_to_their_routes_and_land() {
        let level = ModDestination::OscALevel.index().unwrap();
        let routes = Routes::new(&slots(&[
            (0, slot(ModSource::Velocity, ModDestination::OscALevel, 0.5)),
            (7, slot(ModSource::Key, ModDestination::OscALevel, 1.0)),
        ]));
        let value = |source: Source| if source == Source::Velocity { 1.0 } else { 0.25 };
        let mut offsets = Offsets::default();
        offsets.follow(&routes, routes.voice(), value, 0.1);
        assert_eq!(offsets.get(level), 0.1);
        for _ in 0..10 {
            offsets.follow(&routes, routes.voice(), value, 0.1);
        }
        assert_eq!(offsets.get(level), 0.75);
        assert_eq!(offsets.live(), bit(level));

        // Let go, it glides back to exactly 0, and is no longer live.
        let empty = Routes::EMPTY;
        for _ in 0..8 {
            offsets.follow(&empty, 0, value, 0.1);
        }
        assert_eq!(offsets.get(level), 0.0);
        assert_eq!(offsets.live(), 0);

        // A new note starts where its routes put it.
        let mut note = Offsets::started();
        note.follow(&routes, routes.voice(), value, 0.1);
        assert_eq!(note.get(level), 0.75);
        // Past the ends, the offset is kept within -1 and 1.
        let mut far = Offsets::started();
        far.follow(&routes, routes.voice(), |_| 4.0, 0.1);
        assert_eq!(far.get(level), 1.0);
        // Outside the mask, the routes count for nothing.
        let mut masked = Offsets::started();
        masked.follow(&routes, 0, value, 0.1);
        assert_eq!(masked.live(), 0);
        // Settled, a note glides.
        let mut settled = Offsets::started();
        settled.settle();
        settled.follow(&routes, routes.voice(), value, 0.1);
        assert_eq!(settled.get(level), 0.1);
    }

    #[test]
    fn each_lists_the_bits_set() {
        assert!(each(0).next().is_none());
        assert!(each(bit(0) | bit(5) | bit(45)).eq([0_usize, 5, 45]));
        // The shared destinations are the LFOs' rates and depths.
        let names: Vec<String> = each(SHARED).map(|d| ModDestination::at(d).name().to_string()).collect();
        assert_eq!(
            names,
            ["LFO 1 Rate", "LFO 1 Depth", "LFO 2 Rate", "LFO 2 Depth", "LFO 3 Rate", "LFO 3 Depth"]
        );
    }
}
