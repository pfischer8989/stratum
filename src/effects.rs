//! The effects after the voices: the delay (`src/delay.rs`), then the
//! reverb (`src/reverb.rs`), on the stereo mix of every voice, before the
//! master level.
//!
//! - Each effect has its own power switch (its On parameter) and its own
//!   Mix. Off, an effect is not run at all and the sound passes it by
//!   untouched. Switching one on or off fades it in or out over
//!   [`POWER_FADE_SECONDS`], what goes into it as well as what comes out,
//!   so it never clicks, even switched on under a held note; one switched
//!   on again starts from silence.
//! - Mix follows the dry/wet law of [`mix_gains`]: the dry sound stays at
//!   full level up to 50 % while the wet rises to full; above 50 % the dry
//!   falls to silence at 100 %. At Mix 0 the effect keeps running, so
//!   turning Mix up brings in a tail already going, and the dry sound
//!   passes through it to the bit.
//! - Both start off, with Mix at 0, so every earlier sound, saved project
//!   and factory preset plays exactly as it did, and costs what it did.
//!
//! Every delay line is sized in [`Effects::new`] (the plugin's `init`), for
//! its sample rate. Nothing here allocates afterwards: [`Effects::reset`]
//! only clears.

use crate::delay::Delay;
use crate::reverb::Reverb;

/// How long switching an effect on or off fades it in or out.
pub const POWER_FADE_SECONDS: f32 = 0.01;
/// Settings that cost a power or an exponential (the delay's tone, the
/// reverb's decay and tone, and the tail) are worked out again every this
/// many samples, counted from when the effect started, so the block size
/// never changes when.
const REFRESH_SAMPLES: u32 = 32;

/// Anything quieter than this (−160 dBFS, far below any converter's noise
/// floor) is set to exactly zero wherever an effect keeps state, so tails
/// never sink into the denormal range (slow on x86) and silence returns to
/// true silence in a bounded time.
pub const FLUSH: f32 = 1e-8;

/// `x`, or exactly zero when it is below [`FLUSH`].
#[inline]
#[must_use]
pub fn flush(x: f32) -> f32 {
    if x.abs() < FLUSH { 0.0 } else { x }
}

/// The one-pole low-pass coefficient for a corner at `hz`: 1 passes
/// everything.
#[inline]
#[must_use]
pub fn one_pole_coefficient(hz: f32, sample_rate: f32) -> f32 {
    let w = std::f32::consts::TAU * hz / sample_rate;
    (1.0 - (-w).exp()).clamp(0.0, 1.0)
}

/// The Mix law: the dry sound stays at full level up to 50 % while the wet
/// rises to full; above 50 % the dry falls to silence at 100 %. Returns
/// `(dry gain, wet gain)`. Mix 0 is exactly `(1, 0)`.
#[inline]
#[must_use]
pub fn mix_gains(mix: f32) -> (f32, f32) {
    let mix = mix.clamp(0.0, 1.0);
    ((2.0 * (1.0 - mix)).min(1.0), (2.0 * mix).min(1.0))
}

/// A delay line read before it is written: `read(len)` is the sample
/// written `len` samples ago. A ring buffer a power of two long, so a read
/// wraps with a mask rather than a division. Allocates only when it is
/// made.
pub struct Line {
    buffer: Vec<f32>,
    /// The buffer's length less 1.
    mask: usize,
    /// Where the next sample is written.
    next: usize,
    /// The longest delay it holds, in samples.
    longest: f32,
}

impl Line {
    /// A line that can delay by up to `max_samples`. Allocates.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn new(max_samples: usize) -> Self {
        let longest = max_samples.max(1);
        // Room for the fractional read's second tap.
        let len = (longest + 2).next_power_of_two();
        Self { buffer: vec![0.0; len], mask: len - 1, next: 0, longest: longest as f32 }
    }

    /// The sample written `delay` samples ago, from 1 to as long as the line
    /// holds, linearly between the two either side of a fractional delay.
    /// An integer delay reads one sample exactly.
    #[inline]
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn read(&self, delay: f32) -> f32 {
        // Not `clamp`, which would let a NaN through.
        let delay = if delay >= 1.0 { delay.min(self.longest) } else { 1.0 };
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let newer = self.buffer[self.next.wrapping_sub(whole) & self.mask];
        let older = self.buffer[self.next.wrapping_sub(whole + 1) & self.mask];
        newer + frac * (older - newer)
    }

    #[inline]
    pub fn write(&mut self, x: f32) {
        self.buffer[self.next] = x;
        self.next = (self.next + 1) & self.mask;
    }

    pub fn clear(&mut self) {
        self.buffer.fill(0.0);
    }
}

/// The delay's settings for one sample, as its parameters read.
#[derive(Clone, Copy, Debug)]
pub struct DelaySettings {
    /// The power switch.
    pub on: bool,
    /// How long until each repeat, in seconds.
    pub time: f32,
    /// How much of each repeat comes round again, 0 to just under 1.
    pub feedback: f32,
    /// −1 (darker repeats) to 1 (thinner repeats); 0 leaves them as they
    /// are.
    pub tone: f32,
    /// 0 to 1, as [`mix_gains`] takes it.
    pub mix: f32,
}

/// The reverb's settings for one sample, as its parameters read.
#[derive(Clone, Copy, Debug)]
pub struct ReverbSettings {
    /// The power switch.
    pub on: bool,
    /// 0 to 1: how far the plate's delays are scaled, from half to twice
    /// their length.
    pub size: f32,
    /// The low-frequency RT60, in seconds.
    pub decay: f32,
    /// −1 (dark) to 1 (bright), 0 flat.
    pub tone: f32,
    /// 0 to 1, as [`mix_gains`] takes it.
    pub mix: f32,
}

/// The delay and the reverb, in series, with each one's power fade.
pub struct Effects {
    sample_rate: f32,
    delay: Delay,
    reverb: Reverb,
    /// Each effect's power, 0 (off and faded out) to 1 (on): the delay's,
    /// then the reverb's.
    power: [f32; 2],
    /// Set by a reset: the next block starts each effect where its switch
    /// is, without a fade.
    fresh: bool,
    /// Samples until each effect's settings are next worked out again.
    refresh_in: [u32; 2],
    /// Each effect's tail after its input stops, in seconds, at the settings
    /// it last worked out; 0 while it is not running.
    tails: [f32; 2],
    /// The reverb's Size last played, and how far it scales the plate, so
    /// the scale is worked out again only when Size moves.
    size: f32,
    scale: f32,
}

impl Effects {
    /// Both effects, built for `sample_rate`: this sizes every delay line,
    /// so it allocates. Both start off.
    #[must_use]
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            delay: Delay::new(sample_rate),
            reverb: Reverb::new(sample_rate),
            power: [0.0; 2],
            fresh: true,
            refresh_in: [0; 2],
            tails: [0.0; 2],
            size: f32::NAN,
            scale: 1.0,
        }
    }

    /// Back to silence at `sample_rate`. The lines keep the length they
    /// were built with, so at a higher rate than that, the longest settings
    /// are cut short; AURA builds them again for every new rate. Allocates
    /// nothing.
    pub fn reset(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        self.delay.clear();
        self.reverb.clear();
        self.reverb.set_sample_rate(sample_rate);
        self.power = [0.0; 2];
        self.fresh = true;
        self.refresh_in = [0; 2];
        self.tails = [0.0; 2];
    }

    /// For the start of each block: whether the delay and the reverb run in
    /// it, as their switches, `delay_on` and `reverb_on`, are set for the
    /// block. An effect runs while it is on or still fading out. The first
    /// block after a reset starts each where its switch is, without a fade.
    pub fn begin_block(&mut self, delay_on: bool, reverb_on: bool) -> [bool; 2] {
        let on = [delay_on, reverb_on];
        if self.fresh {
            self.fresh = false;
            self.power = on.map(|on| if on { 1.0 } else { 0.0 });
        }
        let running = [0, 1].map(|n| on[n] || self.power[n] > 0.0);
        for (tail, running) in self.tails.iter_mut().zip(running) {
            if !running {
                *tail = 0.0;
            }
        }
        running
    }

    /// How long the effects ring on after their input stops, in samples, at
    /// the settings they last worked out: the delay's repeats, then the
    /// reverb's tail of those. 0 with both off.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn tail_samples(&self) -> u32 {
        let seconds = self.tails[0] + self.tails[1];
        (seconds * self.sample_rate).ceil().min(u32::MAX as f32) as u32
    }

    /// One stereo sample of the voices in, through the delay, then the
    /// reverb; one stereo sample out. An effect with `None` settings is not
    /// running in this block ([`Self::begin_block`]) and is passed by.
    #[inline]
    pub fn process(
        &mut self,
        input: [f32; 2],
        delay: Option<&DelaySettings>,
        reverb: Option<&ReverbSettings>,
    ) -> [f32; 2] {
        let fade = 1.0 / (POWER_FADE_SECONDS * self.sample_rate).max(1.0);
        let mut out = input;
        if let Some(settings) = delay
            && self.power_up(0, settings.on, fade)
        {
            if self.refresh_in[0] == 0 {
                self.delay.refresh(settings, self.sample_rate);
                self.tails[0] = Delay::tail_seconds(settings);
                self.refresh_in[0] = REFRESH_SAMPLES;
            }
            self.refresh_in[0] -= 1;
            let wet = self.delay.process(faded(out, self.power[0]), settings, self.sample_rate);
            out = mixed(out, wet, settings.mix, self.power[0]);
        }
        if let Some(settings) = reverb
            && self.power_up(1, settings.on, fade)
        {
            if settings.size != self.size {
                self.size = settings.size;
                self.scale = Reverb::scale(settings.size);
            }
            let scale = self.scale;
            if self.refresh_in[1] == 0 {
                self.reverb.refresh(settings, scale);
                self.tails[1] = Reverb::tail_seconds(settings);
                self.refresh_in[1] = REFRESH_SAMPLES;
            }
            self.refresh_in[1] -= 1;
            let wet = self.reverb.process(faded(out, self.power[1]), scale);
            out = mixed(out, wet, settings.mix, self.power[1]);
        }
        out
    }

    /// Moves effect `n`'s power a step of `fade` towards its switch, `on`,
    /// and returns whether it is to be run this sample. One switched on from
    /// silence starts from silence, its settings worked out afresh.
    #[inline]
    fn power_up(&mut self, n: usize, on: bool, fade: f32) -> bool {
        let power = self.power[n];
        if !on && power == 0.0 {
            return false;
        }
        if on && power == 0.0 {
            if n == 0 {
                self.delay.clear();
            } else {
                self.reverb.clear();
            }
            self.refresh_in[n] = 0;
        }
        self.power[n] = if on { (power + fade).min(1.0) } else { (power - fade).max(0.0) };
        true
    }
}

/// What goes into an effect at `power`: `input` as it is at full power,
/// and faded with the effect while it is switched on or off, so it starts
/// and stops smoothly.
#[inline]
fn faded(input: [f32; 2], power: f32) -> [f32; 2] {
    if power < 1.0 { input.map(|x| x * power) } else { input }
}

/// `dry` and `wet` mixed at `mix` by [`mix_gains`], with the effect's
/// `power` fading it in or out. Where that leaves the dry at full level and
/// no wet, the dry comes out to the bit.
#[inline]
fn mixed(dry: [f32; 2], wet: [f32; 2], mix: f32, power: f32) -> [f32; 2] {
    let (dry_gain, wet_gain) = mix_gains(mix);
    let dry_gain = 1.0 - power * (1.0 - dry_gain);
    let wet_gain = power * wet_gain;
    if wet_gain == 0.0 && dry_gain == 1.0 {
        return dry;
    }
    [dry[0] * dry_gain + wet[0] * wet_gain, dry[1] * dry_gain + wet[1] * wet_gain]
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn delay_settings(on: bool, mix: f32) -> DelaySettings {
        DelaySettings { on, time: 0.01, feedback: 0.5, tone: 0.0, mix }
    }

    fn reverb_settings(on: bool, mix: f32) -> ReverbSettings {
        ReverbSettings { on, size: 0.5, decay: 2.0, tone: 0.0, mix }
    }

    /// A short burst of something, then silence.
    #[allow(clippy::cast_precision_loss)]
    fn burst(n: usize) -> [f32; 2] {
        if n < 480 {
            let x = (n as f32 * 0.37).sin() * 0.5;
            [x, -0.7 * x]
        } else {
            [0.0; 2]
        }
    }

    #[test]
    fn the_mix_law_keeps_the_dry_at_full_up_to_half() {
        assert_eq!(mix_gains(0.0), (1.0, 0.0));
        assert_eq!(mix_gains(0.25), (1.0, 0.5));
        assert_eq!(mix_gains(0.5), (1.0, 1.0));
        assert_eq!(mix_gains(0.75), (0.5, 1.0));
        assert_eq!(mix_gains(1.0), (0.0, 1.0));
        let mut last = (1.0, 0.0);
        for i in 0..=100 {
            #[allow(clippy::cast_precision_loss)]
            let (dry, wet) = mix_gains(i as f32 / 100.0);
            assert!(dry <= last.0 && wet >= last.1, "the mix law is not monotonic at {i} %");
            last = (dry, wet);
        }
    }

    #[test]
    fn line_reads_the_sample_written_that_long_ago() {
        let mut line = Line::new(16);
        for i in 1..=10u8 {
            line.write(f32::from(i));
        }
        // The last write was 10, one sample ago.
        assert_eq!(line.read(1.0), 10.0);
        assert_eq!(line.read(4.0), 7.0);
        assert!((line.read(1.5) - 9.5).abs() < 1e-6);
        // Never before the last write, never past the longest delay.
        assert_eq!(line.read(0.0), 10.0);
        assert_eq!(line.read(100.0), line.read(16.0));
    }

    #[test]
    fn flush_zeroes_only_tiny_values() {
        assert_eq!(flush(1e-30), 0.0);
        assert_eq!(flush(-1e-9), 0.0);
        assert_eq!(flush(1e-6), 1e-6);
        assert_eq!(flush(-0.5), -0.5);
    }

    /// Off, an effect is not run; on at Mix 0, it runs and the dry sound
    /// comes through to the bit, -0.0 too.
    #[test]
    fn off_or_at_mix_0_the_dry_comes_through_to_the_bit() {
        for (delay_on, reverb_on) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut fx = Effects::new(SR);
            let running = fx.begin_block(delay_on, reverb_on);
            assert_eq!(running, [delay_on, reverb_on]);
            let (delay, reverb) = (delay_settings(delay_on, 0.0), reverb_settings(reverb_on, 0.0));
            for n in 0..9_600 {
                let x = if n == 7 { [-0.0, 0.0] } else { burst(n) };
                let out = fx.process(x, running[0].then_some(&delay), running[1].then_some(&reverb));
                assert_eq!(out.map(f32::to_bits), x.map(f32::to_bits), "on {delay_on}, {reverb_on} at {n}");
            }
        }
    }

    /// Switched on, an effect fades in from silence; switched off, it fades
    /// out and then stops running.
    #[test]
    fn the_power_switch_fades_in_and_out() {
        let mut fx = Effects::new(SR);
        assert_eq!(fx.begin_block(false, false), [false, false]);
        assert_eq!(fx.begin_block(true, true), [true, true]);
        let (delay, reverb) = (delay_settings(true, 1.0), reverb_settings(true, 1.0));
        fx.process(burst(0), Some(&delay), Some(&reverb));
        assert!(fx.power.iter().all(|&p| p > 0.0 && p < 0.01), "{:?}", fx.power);
        for n in 1..960 {
            fx.process(burst(n), Some(&delay), Some(&reverb));
        }
        assert_eq!(fx.power, [1.0, 1.0]);
        assert!(fx.tail_samples() > 0);
        let (delay, reverb) = (delay_settings(false, 1.0), reverb_settings(false, 1.0));
        assert_eq!(fx.begin_block(false, false), [true, true], "still fading out");
        for n in 0..960 {
            fx.process([0.0; 2], Some(&delay), Some(&reverb));
            if n == 100 {
                assert!(fx.power.iter().all(|&p| p > 0.0 && p < 1.0), "{:?}", fx.power);
            }
        }
        assert_eq!(fx.power, [0.0, 0.0]);
        assert_eq!(fx.begin_block(false, false), [false, false]);
        assert_eq!(fx.tail_samples(), 0);
    }

    /// The first block after a reset starts each effect where its switch is,
    /// at full power, with no fade.
    #[test]
    fn after_a_reset_each_effect_starts_where_its_switch_is() {
        let mut fx = Effects::new(SR);
        fx.begin_block(false, false);
        fx.reset(SR);
        assert_eq!(fx.begin_block(true, false), [true, false]);
        assert_eq!(fx.power, [1.0, 0.0]);
        // Then switched on later, it fades in.
        assert_eq!(fx.begin_block(true, true), [true, true]);
        fx.process([0.0; 2], Some(&delay_settings(true, 0.5)), Some(&reverb_settings(true, 0.5)));
        assert!(fx.power[1] > 0.0 && fx.power[1] < 0.01, "{:?}", fx.power);
    }

    /// Loud noise into both effects at their longest, fullest settings stays
    /// finite and bounded, and silence afterwards dies away to exact zero.
    #[test]
    fn the_effects_stay_finite_bounded_and_die_away() {
        for sr in [44_100.0, 192_000.0] {
            for (size, tone) in [(0.0, -1.0), (1.0, 1.0), (0.5, 0.0)] {
                let mut fx = Effects::new(sr);
                fx.begin_block(true, true);
                let delay = DelaySettings { on: true, time: 0.05, feedback: 0.95, tone, mix: 0.5 };
                let reverb = ReverbSettings { on: true, size, decay: 12.0, tone, mix: 0.5 };
                let mut rng = 1u32;
                let mut peak = 0.0f32;
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let loud = sr as usize;
                for _ in 0..loud {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    #[allow(clippy::cast_precision_loss)]
                    let x = (rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
                    let out = fx.process([x, -x], Some(&delay), Some(&reverb));
                    assert!(out.iter().all(|s| s.is_finite()), "sr {sr} size {size} tone {tone}");
                    peak = out.iter().fold(peak, |m, s| m.max(s.abs()));
                }
                // Far above what the loudest settings give, far below a
                // feedback blow-up, which would grow without bound.
                assert!(peak < 100.0, "sr {sr} size {size} tone {tone}: peak {peak}");
                // A short decay and no feedback: silence comes back to zero.
                let delay = DelaySettings { feedback: 0.0, ..delay };
                let reverb = ReverbSettings { decay: 0.3, ..reverb };
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let quiet = (sr * 4.0) as usize;
                let mut last = [1.0f32; 2];
                for _ in 0..quiet {
                    last = fx.process([0.0; 2], Some(&delay), Some(&reverb));
                }
                assert_eq!(last, [0.0, 0.0], "sr {sr} size {size} tone {tone}: the tail never ended");
            }
        }
    }
}
