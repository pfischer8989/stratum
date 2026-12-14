//! The MASTER output meter: the audio thread hands the output's peak to the
//! editor through one atomic, and the editor turns it into lit LEDs.
//!
//! The audio thread only reads the samples it has already written, so metering
//! leaves the sound as it is. It never locks, waits or allocates: it keeps the
//! highest peak since the editor last looked in an [`OutputMeter`], and the
//! editor takes it once a frame. The editor gives the LEDs their ballistics
//! ([`Ballistics`]): they rise at once to a new peak and fall back slowly, and
//! one LED holds the highest recent peak for a moment.

use std::sync::atomic::{AtomicU32, Ordering};

/// The output's peak level, as a linear gain, from the audio thread to the
/// editor.
///
/// It is the bits of an `f32`. For levels of 0 and up, a higher level has
/// higher bits, so the highest peak is the largest number.
#[derive(Debug, Default)]
pub struct OutputMeter {
    peak: AtomicU32,
}

impl OutputMeter {
    /// Audio thread: a block's peak, the largest absolute sample it output.
    /// The meter keeps the highest one until the editor takes it.
    pub fn publish(&self, peak: f32) {
        // Also false for NaN, which is never kept.
        if peak > 0.0 {
            self.peak.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
    }

    /// Editor: the highest peak published since the last call, and the meter
    /// starts again from silence.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
    }
}

/// The level the meter's lowest LED stands for, in dBFS. Anything quieter
/// lights nothing.
pub const FLOOR_DB: f32 = -60.0;
/// How fast the LEDs fall back after a peak, in dB a second.
pub const RELEASE_DB_PER_SECOND: f32 = 24.0;
/// How long the peak-hold LED stays at the highest recent peak, in seconds,
/// before it falls too.
pub const HOLD_SECONDS: f32 = 1.0;
/// The longest step between two frames the meter moves by, in seconds, so a
/// stalled editor does not drop the LEDs all at once.
const MAX_STEP_SECONDS: f32 = 0.25;

/// The meter's scale: a level in dBFS and how far along the LED ladder it
/// sits, 0 to 1. They follow the marks printed under the ladder on the
/// faceplate (`ui/main.slint`, the Master section): -48, -24, -12 and 0 dB at
/// the middle of each mark. In between, the scale is a straight line, so it
/// spreads the loud end out the way the marks do.
const SCALE: [(f32, f32); 6] = [
    (FLOOR_DB, 0.0),
    (-48.0, 8.0 / 144.0),
    (-24.0, 52.0 / 144.0),
    (-12.0, 96.0 / 144.0),
    (0.0, 131.0 / 144.0),
    (3.5, 1.0),
];

/// How far along the LED ladder, 0 to 1, a level of `db` dBFS lights.
#[must_use]
pub fn ladder_position(db: f32) -> f32 {
    if db.is_nan() || db <= SCALE[0].0 {
        return 0.0;
    }
    for pair in SCALE.windows(2) {
        let ((db0, x0), (db1, x1)) = (pair[0], pair[1]);
        if db <= db1 {
            return x0 + (x1 - x0) * (db - db0) / (db1 - db0);
        }
    }
    1.0
}

/// A linear `gain` in dBFS, no lower than [`FLOOR_DB`].
#[must_use]
pub fn to_db(gain: f32) -> f32 {
    if gain.is_nan() || gain <= 0.0 { FLOOR_DB } else { (20.0 * gain.log10()).max(FLOOR_DB) }
}

/// The LEDs' movement, in the editor: an instant rise to each peak, a slow
/// fall, and a peak-hold LED.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ballistics {
    /// The level the LEDs show, in dBFS.
    level_db: f32,
    /// The level the peak-hold LED shows, in dBFS.
    hold_db: f32,
    /// How much longer the peak-hold LED stays where it is, in seconds.
    hold_left: f32,
}

impl Default for Ballistics {
    fn default() -> Self {
        Self { level_db: FLOOR_DB, hold_db: FLOOR_DB, hold_left: 0.0 }
    }
}

impl Ballistics {
    /// Moves the meter on by `seconds`, in which the output peaked at `peak`
    /// (a linear gain).
    pub fn update(&mut self, peak: f32, seconds: f32) {
        let seconds = if seconds.is_nan() { 0.0 } else { seconds.clamp(0.0, MAX_STEP_SECONDS) };
        let db = to_db(peak);
        let fall = RELEASE_DB_PER_SECOND * seconds;

        self.level_db = db.max(self.level_db - fall).max(FLOOR_DB);

        if db >= self.hold_db {
            self.hold_db = db;
            self.hold_left = HOLD_SECONDS;
        } else if self.hold_left > 0.0 {
            self.hold_left = (self.hold_left - seconds).max(0.0);
        } else {
            self.hold_db = (self.hold_db - fall).max(self.level_db);
        }
    }

    /// How far along the ladder the LEDs are lit, 0 to 1.
    #[must_use]
    pub fn lit(&self) -> f32 {
        ladder_position(self.level_db)
    }

    /// Where along the ladder the peak-hold LED is, 0 to 1. At 0, no LED.
    #[must_use]
    pub fn held(&self) -> f32 {
        ladder_position(self.hold_db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_takes_the_highest_peak_since_it_last_looked() {
        let meter = OutputMeter::default();
        assert_eq!(meter.take(), 0.0);
        for peak in [0.25, 0.5, 0.125, f32::NAN, -1.0, 0.0] {
            meter.publish(peak);
        }
        assert_eq!(meter.take(), 0.5);
        // Taking it starts again from silence.
        assert_eq!(meter.take(), 0.0);
        meter.publish(0.75);
        meter.publish(1.5);
        assert_eq!(meter.take(), 1.5);
    }

    #[test]
    fn publishing_does_not_allocate() {
        let meter = OutputMeter::default();
        let ((), allocations) = crate::test_support::count_allocations(|| {
            for i in 0..1_000u16 {
                meter.publish(f32::from(i) / 1_000.0);
            }
        });
        assert_eq!(allocations, 0);
    }

    #[test]
    fn the_scale_matches_the_printed_marks() {
        // The middle of each mark under the ladder, in pixels along its 144.
        for (db, pixel) in [(-48.0, 8.0), (-24.0, 52.0), (-12.0, 96.0), (0.0, 131.0)] {
            let at = ladder_position(db) * 144.0;
            assert!((at - pixel).abs() < 1e-3, "{db} dB at {at} px, not {pixel}");
        }
        assert_eq!(ladder_position(FLOOR_DB), 0.0);
        assert_eq!(ladder_position(-200.0), 0.0);
        assert_eq!(ladder_position(f32::NAN), 0.0);
        assert_eq!(ladder_position(3.5), 1.0);
        assert_eq!(ladder_position(40.0), 1.0);
        // Louder is always further along.
        let mut last = -1.0;
        for tenth in -700i16..=60 {
            let db = f32::from(tenth) / 10.0;
            let at = ladder_position(db);
            assert!(at >= last, "{db} dB");
            last = at;
        }
    }

    #[test]
    fn levels_convert_to_db() {
        assert!((to_db(1.0)).abs() < 1e-6);
        assert!((to_db(0.5) + 6.0206).abs() < 1e-3);
        assert_eq!(to_db(0.0), FLOOR_DB);
        assert_eq!(to_db(-1.0), FLOOR_DB);
        assert_eq!(to_db(f32::NAN), FLOOR_DB);
        assert_eq!(to_db(1e-9), FLOOR_DB);
    }

    #[test]
    fn the_leds_rise_at_once_and_fall_slowly() {
        let mut meter = Ballistics::default();
        assert_eq!(meter.lit(), 0.0);
        meter.update(1.0, 1.0 / 60.0);
        assert!(meter.level_db.abs() < 1e-6, "{}", meter.level_db);
        // Half a second of silence: down 12 dB, frame by frame.
        for _ in 0..30 {
            meter.update(0.0, 1.0 / 60.0);
        }
        assert!((meter.level_db + 12.0).abs() < 1e-3, "{}", meter.level_db);
        // A quieter peak than the level does not pull it down faster.
        meter.update(0.01, 1.0 / 60.0);
        assert!((meter.level_db + 12.4).abs() < 1e-3, "{}", meter.level_db);
        // Silence long enough reaches the floor and stays there.
        for _ in 0..600 {
            meter.update(0.0, 1.0 / 60.0);
        }
        assert_eq!(meter.level_db, FLOOR_DB);
        assert_eq!(meter.lit(), 0.0);
    }

    #[test]
    fn the_peak_hold_led_waits_then_falls() {
        let mut meter = Ballistics::default();
        meter.update(0.5, 1.0 / 60.0);
        let peak = to_db(0.5);
        // Held for a second while the level falls.
        for _ in 0..59 {
            meter.update(0.0, 1.0 / 60.0);
        }
        assert_eq!(meter.hold_db, peak);
        assert!(meter.level_db < peak - 20.0);
        assert!(meter.held() > meter.lit());
        // Then it falls, but never below the level.
        for _ in 0..30 {
            meter.update(0.0, 1.0 / 60.0);
        }
        assert!(meter.hold_db < peak - 6.0 && meter.hold_db >= meter.level_db, "{}", meter.hold_db);
        // A new, louder peak takes the hold at once.
        meter.update(1.0, 1.0 / 60.0);
        assert!(meter.hold_db.abs() < 1e-6);
    }

    #[test]
    fn a_stalled_editor_moves_the_meter_a_little_at_a_time() {
        let mut meter = Ballistics::default();
        meter.update(1.0, 0.0);
        meter.update(0.0, 10.0);
        let most = RELEASE_DB_PER_SECOND * MAX_STEP_SECONDS;
        assert!((meter.level_db + most).abs() < 1e-4, "{}", meter.level_db);
        meter.update(0.0, f32::NAN);
        assert!((meter.level_db + most).abs() < 1e-4, "{}", meter.level_db);
    }
}
