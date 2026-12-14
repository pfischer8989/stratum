//! The amp envelope: attack, decay, sustain and release, one per voice.
//!
//! Every stage is a straight line, as the note ramps before it were, and lands
//! exactly on its end, so no level lingers as a denormal.

/// What the envelope is set to: the three times in seconds, and the sustain
/// level from 0 to 1.
#[derive(Clone, Copy, Debug)]
pub struct Adsr {
    /// From silence to full level.
    pub attack: f32,
    /// From full level down to the sustain level.
    pub decay: f32,
    /// The level held while the note is.
    pub sustain: f32,
    /// From the level at the note-off down to silence.
    pub release: f32,
}

/// The shortest time a stage may take: shorter would click.
pub const MIN_SECONDS: f32 = 0.001;

/// The longest time a stage may take.
pub const MAX_SECONDS: f32 = 10.0;

/// A stage's time from the host as a number of samples, within
/// [`MIN_SECONDS`] and [`MAX_SECONDS`]. Not `clamp`, which would let a NaN
/// through.
#[must_use]
pub fn samples(seconds: f32, sample_rate: f32) -> f32 {
    seconds.max(MIN_SECONDS).min(MAX_SECONDS) * sample_rate
}

impl Adsr {
    /// The sustain level, from 0 to 1.
    fn sustain(&self) -> f32 {
        self.sustain.max(0.0).min(1.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    /// Silent, until a note starts it.
    #[default]
    Idle,
    Attack,
    /// The decay, and then the sustain: the level moves down to the sustain
    /// level and follows it from there.
    Decay,
    Release,
}

/// One voice's envelope.
#[derive(Clone, Copy, Debug, Default)]
pub struct Envelope {
    stage: Stage,
    level: f32,
    /// The level the release started from.
    released_from: f32,
}

impl Envelope {
    /// An envelope at the start of its attack.
    #[must_use]
    pub fn started() -> Self {
        Self { stage: Stage::Attack, ..Self::default() }
    }

    /// Lets go: the release starts from the level now. A note let go before
    /// it made a sound is silent at once.
    pub fn release(&mut self) {
        if matches!(self.stage, Stage::Attack | Stage::Decay) {
            self.released_from = self.level;
            self.stage = if self.level > 0.0 { Stage::Release } else { Stage::Idle };
        }
    }

    /// Whether it has finished, or never started.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// The level now, from 0 to 1.
    #[must_use]
    pub fn level(&self) -> f32 {
        self.level
    }

    /// The level now, then moves on by one sample, as `adsr` is set now.
    pub fn next(&mut self, adsr: &Adsr, sample_rate: f32) -> f32 {
        let now = self.level;
        match self.stage {
            Stage::Idle => {}
            Stage::Attack => {
                self.level += 1.0 / samples(adsr.attack, sample_rate);
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                let sustain = adsr.sustain();
                // Raised past the level, the sustain is followed at once: the
                // host's own smoothing keeps that from clicking.
                self.level = if self.level > sustain {
                    let step = (1.0 - sustain) / samples(adsr.decay, sample_rate);
                    (self.level - step).max(sustain)
                } else {
                    sustain
                };
            }
            Stage::Release => {
                let step = self.released_from / samples(adsr.release, sample_rate);
                self.level = (self.level - step).max(0.0);
                if self.level == 0.0 {
                    self.stage = Stage::Idle;
                }
            }
        }
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn adsr(attack: f32, decay: f32, sustain: f32, release: f32) -> Adsr {
        Adsr { attack, decay, sustain, release }
    }

    /// The next `len` levels.
    fn levels(env: &mut Envelope, adsr: &Adsr, len: usize) -> Vec<f32> {
        (0..len).map(|_| env.next(adsr, SR)).collect()
    }

    /// Within about a sample of each other, at the steepest slope here.
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 3e-3
    }

    /// The first silent level, which must be about `samples` in.
    fn silent_after(levels: &[f32], samples: usize) {
        let first = levels.iter().position(|&level| level == 0.0).expect("it never fell silent");
        assert!(first.abs_diff(samples) <= 1, "silent after {first} samples, not {samples}");
    }

    #[test]
    fn each_stage_takes_its_time() {
        // 10 ms, 20 ms, half level, 40 ms: 480, 960 and 1,920 samples at 48 kHz.
        let shape = adsr(0.010, 0.020, 0.5, 0.040);
        let mut env = Envelope::started();
        let attack = levels(&mut env, &shape, 480);
        assert_eq!(attack[0], 0.0, "a note starts from silence");
        assert!(near(attack[240], 0.5), "half way up: {}", attack[240]);
        assert!(attack.windows(2).all(|w| w[1] > w[0]), "the attack rises all the way");
        let decay = levels(&mut env, &shape, 960);
        assert!(near(decay[0], 1.0), "the attack ends at full level: {}", decay[0]);
        assert!(near(decay[480], 0.75), "half way down: {}", decay[480]);
        let held = levels(&mut env, &shape, 1_000);
        assert!(held.iter().all(|&level| near(level, 0.5)), "the sustain holds");

        env.release();
        let release = levels(&mut env, &shape, 1_925);
        assert!(near(release[0], 0.5));
        assert!(near(release[960], 0.25), "half way to silence: {}", release[960]);
        silent_after(&release, 1_920);
        assert!(env.is_idle(), "the release ends idle");
        assert_eq!(env.next(&shape, SR), 0.0);
    }

    /// Let go half way up, the release starts from there and takes its time.
    #[test]
    fn a_release_starts_from_the_level_it_finds() {
        let shape = adsr(0.010, 0.020, 1.0, 0.010);
        let mut env = Envelope::started();
        levels(&mut env, &shape, 240);
        env.release();
        let release = levels(&mut env, &shape, 485);
        assert!(near(release[0], 0.5));
        assert!(near(release[240], 0.25));
        silent_after(&release, 480);
        assert!(env.is_idle());
    }

    #[test]
    fn a_note_let_go_before_it_sounds_is_idle_at_once() {
        let mut env = Envelope::started();
        env.release();
        assert!(env.is_idle());
        assert_eq!(env.next(&adsr(0.01, 0.01, 1.0, 0.01), SR), 0.0);
    }

    /// A sustain of 0 holds a silent note; raising it brings the note back.
    #[test]
    fn the_sustain_level_is_followed_while_the_note_is_held() {
        let mut env = Envelope::started();
        levels(&mut env, &adsr(0.001, 0.001, 0.0, 0.01), 200);
        assert_eq!(env.level(), 0.0);
        assert!(!env.is_idle(), "a held note at a sustain of 0 is still held");
        levels(&mut env, &adsr(0.001, 0.001, 0.7, 0.01), 2);
        assert!(near(env.level(), 0.7));
    }

    /// Nonsense times are kept within the range, and a NaN sustain is 0.
    #[test]
    fn odd_settings_stay_finite() {
        let mut env = Envelope::started();
        for shape in [
            adsr(f32::NAN, f32::NAN, f32::NAN, f32::NAN),
            adsr(-1.0, 0.0, 2.0, f32::INFINITY),
            adsr(f32::INFINITY, -5.0, 0.5, 0.0),
        ] {
            for level in levels(&mut env, &shape, 1_000) {
                assert!(level.is_finite() && (0.0..=1.0).contains(&level), "{shape:?}: {level}");
            }
        }
        assert!(near(env.level(), 0.5));
        env.release();
        let release = levels(&mut env, &adsr(0.0, 0.0, 0.0, 0.0), 100);
        assert!(release.iter().all(|level| level.is_finite()));
        assert!(env.is_idle(), "the shortest release is {MIN_SECONDS} s");
    }
}
