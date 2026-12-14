//! What the faceplate's grain screen shows of each oscillator slot's grains:
//! the audio thread hands it to the editor through atomics, as the MASTER
//! meter's peak is handed over (`crate::meter`).
//!
//! Once a block, the audio thread gathers, for each slot, a [`GrainPicture`]:
//! the grains sounding now, newest note first, up to [`SHOWN`] of them, how
//! many sound in all, and where the newest note's read head is
//! (`Synth::publish_grains`). It stores the picture in the slot's atomics and
//! marks it fresh. The editor reads it once a frame. Nothing waits on
//! anything: a frame may see part of one block's picture and part of the
//! next, which on a screen redrawn every frame does not show. The audio
//! thread only reads its grains, so the sound is unchanged, and it never
//! locks, waits or allocates.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::granular::Glimpse;
use crate::sample::SLOTS;

/// The most grains the screen shows for a slot: one note's whole pool.
pub const SHOWN: usize = 32;

/// One grain as the screen shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    /// Where it reads, from 0 to 1 across the source.
    pub at: f32,
    /// Its window's level now, from 0 to 1.
    pub level: f32,
    /// Which voice it plays in and its place in that voice's pool, as one
    /// number that stays the grain's while it sounds.
    pub id: u16,
}

impl Shown {
    /// Packed into 40 bits: `at` in 16, `level` in 8 and `id` in 16. A grain
    /// shown is never all zeros: bit 40 is set.
    fn pack(self) -> u64 {
        let at = (self.at.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u64;
        let level = (self.level.clamp(0.0, 1.0) * f32::from(u8::MAX)).round() as u64;
        at | (level << 16) | (u64::from(self.id) << 24) | (1 << 40)
    }

    fn unpack(bits: u64) -> Self {
        Self {
            at: f32::from((bits & 0xffff) as u16) / f32::from(u16::MAX),
            level: f32::from(((bits >> 16) & 0xff) as u8) / f32::from(u8::MAX),
            id: ((bits >> 24) & 0xffff) as u16,
        }
    }
}

/// What the screen shows of one slot's grains.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrainPicture {
    grains: [Shown; SHOWN],
    shown: usize,
    /// Grains sounding in all, in every voice.
    pub active: u32,
    /// Where the newest note's read head is, from 0 to 1, or `None` if no
    /// note plays the slot's grains.
    pub head: Option<f32>,
}

impl Default for GrainPicture {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl GrainPicture {
    /// No grains, and no read head.
    pub const EMPTY: Self = Self { grains: [Shown { at: 0.0, level: 0.0, id: 0 }; SHOWN], shown: 0, active: 0, head: None };

    /// Counts a sounding grain, and shows it if there is room: `voice` is
    /// the voice it plays in, and `slot` its place in that voice's pool.
    pub fn push(&mut self, voice: usize, slot: usize, glimpse: Glimpse) {
        self.active = self.active.saturating_add(1);
        if self.shown < SHOWN {
            let id = u16::try_from(voice * SHOWN + slot).unwrap_or(u16::MAX);
            self.grains[self.shown] = Shown { at: glimpse.at, level: glimpse.level, id };
            self.shown += 1;
        }
    }

    /// The grains shown.
    #[must_use]
    pub fn grains(&self) -> &[Shown] {
        &self.grains[..self.shown]
    }
}

/// One slot's picture, as atomics.
#[derive(Debug)]
struct Slot {
    /// Each grain shown, packed ([`Shown::pack`]); 0 past the last.
    grains: [AtomicU64; SHOWN],
    active: AtomicU32,
    /// The bits of the head's `f32`, or NaN's for none.
    head: AtomicU32,
    /// Set by each picture published, cleared by each one read.
    fresh: AtomicBool,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            grains: std::array::from_fn(|_| AtomicU64::new(0)),
            active: AtomicU32::new(0),
            head: AtomicU32::new(f32::NAN.to_bits()),
            fresh: AtomicBool::new(false),
        }
    }
}

/// Each slot's [`GrainPicture`], from the audio thread to the editor.
#[derive(Debug, Default)]
pub struct GrainView {
    slots: [Slot; SLOTS],
}

impl GrainView {
    /// Audio thread: `picture` is what slot `slot`'s grains are now. Never
    /// locks, waits or allocates.
    pub fn publish(&self, slot: usize, picture: &GrainPicture) {
        let view = &self.slots[slot.min(SLOTS - 1)];
        for (i, cell) in view.grains.iter().enumerate() {
            let bits = picture.grains().get(i).map_or(0, |shown| shown.pack());
            cell.store(bits, Ordering::Relaxed);
        }
        view.active.store(picture.active, Ordering::Relaxed);
        view.head.store(picture.head.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
        view.fresh.store(true, Ordering::Release);
    }

    /// Editor: slot `slot`'s picture as last published, and whether one was
    /// published since the last call.
    #[must_use]
    pub fn read(&self, slot: usize) -> (GrainPicture, bool) {
        let view = &self.slots[slot.min(SLOTS - 1)];
        let fresh = view.fresh.swap(false, Ordering::Acquire);
        let mut picture = GrainPicture::EMPTY;
        for cell in &view.grains {
            let bits = cell.load(Ordering::Relaxed);
            if bits == 0 {
                break;
            }
            picture.grains[picture.shown] = Shown::unpack(bits);
            picture.shown += 1;
        }
        picture.active = view.active.load(Ordering::Relaxed);
        let head = f32::from_bits(view.head.load(Ordering::Relaxed));
        picture.head = (!head.is_nan()).then(|| head.clamp(0.0, 1.0));
        (picture, fresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glimpse(at: f32, level: f32) -> Glimpse {
        Glimpse { at, level }
    }

    #[test]
    fn a_picture_reaches_the_editor_as_it_was_published() {
        let view = GrainView::default();
        assert_eq!(view.read(0), (GrainPicture::EMPTY, false));

        let mut picture = GrainPicture { head: Some(0.4), ..GrainPicture::EMPTY };
        picture.push(3, 7, glimpse(0.25, 1.0));
        picture.push(0, 0, glimpse(0.0, 0.0));
        picture.push(15, 31, glimpse(1.0, 0.5));
        view.publish(1, &picture);

        let (seen, fresh) = view.read(1);
        assert!(fresh);
        assert_eq!(seen.active, 3);
        assert_eq!(seen.head, Some(0.4));
        let ids: Vec<u16> = seen.grains().iter().map(|g| g.id).collect();
        assert_eq!(ids, [3 * 32 + 7, 0, 15 * 32 + 31]);
        for (seen, sent) in seen.grains().iter().zip(picture.grains()) {
            assert!((seen.at - sent.at).abs() < 1e-4, "{seen:?} {sent:?}");
            assert!((seen.level - sent.level).abs() < 0.003, "{seen:?} {sent:?}");
        }
        // Read once, it is no longer fresh, and the other slot has nothing.
        assert!(!view.read(1).1);
        assert_eq!(view.read(0).0, GrainPicture::EMPTY);

        // A smaller picture leaves nothing of the larger one behind.
        let mut fewer = GrainPicture::EMPTY;
        fewer.push(1, 1, glimpse(0.5, 0.5));
        view.publish(1, &fewer);
        let (seen, _) = view.read(1);
        assert_eq!(seen.grains().len(), 1);
        assert_eq!(seen.head, None);
    }

    /// More grains than the screen shows are counted, and the first ones
    /// pushed, the newest note's, are the ones shown.
    #[test]
    fn the_screen_shows_the_first_grains_and_counts_them_all() {
        let mut picture = GrainPicture::EMPTY;
        for voice in 0..16 {
            for slot in 0..32 {
                picture.push(voice, slot, glimpse(0.5, 1.0));
            }
        }
        assert_eq!(picture.active, 512);
        assert_eq!(picture.grains().len(), SHOWN);
        assert!(picture.grains().iter().all(|g| g.id < 32));

        let view = GrainView::default();
        view.publish(0, &picture);
        let (seen, _) = view.read(0);
        assert_eq!(seen.active, 512);
        assert_eq!(seen.grains().len(), SHOWN);
    }

    #[test]
    fn nonsense_stays_on_the_screen() {
        let mut picture = GrainPicture { head: Some(f32::INFINITY), ..GrainPicture::EMPTY };
        picture.push(0, 0, glimpse(f32::NAN, 7.0));
        picture.push(0, 1, glimpse(-3.0, f32::NEG_INFINITY));
        let view = GrainView::default();
        view.publish(0, &picture);
        let (seen, _) = view.read(0);
        assert_eq!(seen.head, Some(1.0));
        for grain in seen.grains() {
            assert!((0.0..=1.0).contains(&grain.at) && (0.0..=1.0).contains(&grain.level), "{grain:?}");
        }
        assert_eq!(seen.grains().len(), 2);
    }
}
