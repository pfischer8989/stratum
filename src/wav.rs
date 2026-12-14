//! A small reader for uncompressed WAV files, written here so that loading a
//! sample needs no new dependency.
//!
//! It reads RIFF `WAVE` files whose samples are integers (8-bit unsigned, or
//! 16-, 24- or 32-bit signed) or 32-bit floats, in the plain format or the
//! extensible one, with any number of channels. Compressed formats, 64-bit
//! floats, and the RF64 and Wave64 containers are turned down with an error.
//! It never panics on a damaged file: whatever it cannot make sense of is an
//! error.
//!
//! The channels are mixed down to one, the average of them all, since a grain
//! reads one channel. Only the first `max_frames` frames are kept.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::fmt;

/// The plain format's code for integer samples.
const FORMAT_PCM: u16 = 1;
/// The plain format's code for floating-point samples.
const FORMAT_FLOAT: u16 = 3;
/// The extensible format: the real format code starts its sub-format GUID.
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// The most channels a file may have.
pub const MAX_CHANNELS: u16 = 64;
/// The lowest and highest sample rates a file may have, in Hz.
pub const MIN_RATE: u32 = 1_000;
pub const MAX_RATE: u32 = 768_000;

/// Why a file could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WavError {
    /// It does not start as a RIFF `WAVE` file does.
    NotWav,
    /// It has no `fmt ` chunk, or one too short to read, before its samples.
    NoFormat,
    /// Its samples are in a format this reader does not take: the format
    /// code and the bits per sample.
    Unsupported { format: u16, bits: u16 },
    /// Its format makes no sense: no channels, too many, a sample rate out of
    /// range, or frames too small for their samples.
    BadFormat,
    /// It has no `data` chunk, or not one whole frame in it.
    NoSamples,
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWav => write!(f, "not a WAV file"),
            Self::NoFormat => write!(f, "the WAV file has no format chunk"),
            Self::Unsupported { format, bits } => {
                write!(f, "WAV format {format:#06x} with {bits}-bit samples is not supported")
            }
            Self::BadFormat => write!(f, "the WAV file's format is damaged"),
            Self::NoSamples => write!(f, "the WAV file has no samples"),
        }
    }
}

impl std::error::Error for WavError {}

/// How one sample is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Encoding {
    /// Unsigned, centred on 128.
    U8,
    I16,
    I24,
    I32,
    F32,
}

impl Encoding {
    fn bytes(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
        }
    }

    /// The sample stored in `b`, which is [`Self::bytes`] long, from -1 to 1.
    /// A float that is not a number, or is past full scale, is brought back:
    /// to silence, or to full scale.
    fn read(self, b: &[u8]) -> f32 {
        match self {
            Self::U8 => (f32::from(b[0]) - 128.0) / 128.0,
            Self::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32_768.0,
            // Shifted up into an `i32` so its sign is the 24-bit sample's.
            Self::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            Self::I32 => (f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 2_147_483_648.0) as f32,
            Self::F32 => {
                let x = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) }
            }
        }
    }
}

/// A WAV file's sound, mixed down to one channel.
#[derive(Clone, Debug, PartialEq)]
pub struct Wav {
    /// One sample per frame, from -1 to 1.
    pub samples: Vec<f32>,
    /// Frames a second, in Hz.
    pub sample_rate: u32,
    /// The file's own channels, before they were mixed.
    pub channels: u16,
    /// The frames the file holds, kept or not.
    pub frames_in_file: usize,
}

/// The format a `fmt ` chunk sets out.
struct Format {
    encoding: Encoding,
    channels: u16,
    sample_rate: u32,
    /// Bytes per frame: every channel's sample, and any padding.
    block_align: usize,
}

/// A little-endian `u16` at `at` in `b`, if `b` is long enough.
fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// A little-endian `u32` at `at` in `b`, if `b` is long enough.
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn parse_format(chunk: &[u8]) -> Result<Format, WavError> {
    let (Some(mut format), Some(channels), Some(sample_rate), Some(block_align), Some(bits)) =
        (u16_at(chunk, 0), u16_at(chunk, 2), u32_at(chunk, 4), u16_at(chunk, 12), u16_at(chunk, 14))
    else {
        return Err(WavError::NoFormat);
    };
    if format == FORMAT_EXTENSIBLE {
        // After the size of the extension (at 16), the valid bits (18) and the
        // channel mask (20) comes the sub-format GUID, whose first two bytes
        // are the real format code.
        format = u16_at(chunk, 24).ok_or(WavError::NoFormat)?;
    }
    let encoding = match (format, bits) {
        (FORMAT_PCM, 8) => Encoding::U8,
        (FORMAT_PCM, 16) => Encoding::I16,
        (FORMAT_PCM, 24) => Encoding::I24,
        (FORMAT_PCM, 32) => Encoding::I32,
        (FORMAT_FLOAT, 32) => Encoding::F32,
        _ => return Err(WavError::Unsupported { format, bits }),
    };
    let block_align = usize::from(block_align);
    let fits = block_align >= usize::from(channels) * encoding.bytes();
    if channels == 0 || channels > MAX_CHANNELS || !(MIN_RATE..=MAX_RATE).contains(&sample_rate) || !fits {
        return Err(WavError::BadFormat);
    }
    Ok(Format { encoding, channels, sample_rate, block_align })
}

/// Reads a WAV file held in `bytes`, keeping at most its first `max_frames`
/// frames.
///
/// A `data` chunk that claims more bytes than the file has is read as far as
/// the file goes, in whole frames: recorders that stop without finishing the
/// header leave files like that.
///
/// # Errors
///
/// A [`WavError`] if `bytes` is not a WAV file this reader takes, or holds no
/// whole frame.
pub fn decode(bytes: &[u8], max_frames: usize) -> Result<Wav, WavError> {
    if bytes.get(0..4) != Some(b"RIFF".as_slice()) || bytes.get(8..12) != Some(b"WAVE".as_slice()) {
        return Err(WavError::NotWav);
    }
    let mut format = None;
    let mut at = 12;
    while let (Some(id), Some(size)) = (bytes.get(at..at + 4), u32_at(bytes, at + 4)) {
        let start = at + 8;
        // A chunk may claim more than is left: it gets what is.
        let end = start.saturating_add(size as usize).min(bytes.len());
        let chunk = &bytes[start..end];
        match id {
            b"fmt " => format = Some(parse_format(chunk)?),
            b"data" => {
                let format = format.ok_or(WavError::NoFormat)?;
                return mix_down(chunk, &format, max_frames);
            }
            _ => {}
        }
        // Chunks start on even bytes.
        at = end + (size as usize & 1);
    }
    Err(if format.is_some() { WavError::NoSamples } else { WavError::NoFormat })
}

/// The frames in `data`, up to `max_frames`, each the average of its
/// channels. An error if there is not one whole frame.
fn mix_down(data: &[u8], format: &Format, max_frames: usize) -> Result<Wav, WavError> {
    let frames_in_file = data.len() / format.block_align;
    let frames = frames_in_file.min(max_frames);
    if frames == 0 {
        return Err(WavError::NoSamples);
    }
    let width = format.encoding.bytes();
    let share = 1.0 / f32::from(format.channels);
    let samples = data
        .chunks_exact(format.block_align)
        .take(frames)
        .map(|frame| {
            let sum: f32 = frame
                .chunks_exact(width)
                .take(usize::from(format.channels))
                .map(|sample| format.encoding.read(sample))
                .sum();
            sum * share
        })
        .collect();
    Ok(Wav { samples, sample_rate: format.sample_rate, channels: format.channels, frames_in_file })
}

/// WAV files made in code, for the tests: there are no audio files in the
/// repository.
#[cfg(test)]
pub(crate) mod make {
    /// How the samples of a file made by [`wav`] are stored.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Store {
        U8,
        I16,
        I24,
        I32,
        F32,
    }

    impl Store {
        pub(crate) const ALL: [Self; 5] = [Self::U8, Self::I16, Self::I24, Self::I32, Self::F32];

        fn bits(self) -> u16 {
            match self {
                Self::U8 => 8,
                Self::I16 => 16,
                Self::I24 => 24,
                Self::I32 | Self::F32 => 32,
            }
        }

        /// `x`, from -1 to 1, as stored.
        #[allow(clippy::cast_possible_truncation)]
        fn bytes(self, x: f32) -> Vec<u8> {
            let x = f64::from(x.clamp(-1.0, 1.0));
            match self {
                Self::U8 => vec![(x * 127.0 + 128.0).round() as u8],
                Self::I16 => ((x * 32_767.0).round() as i16).to_le_bytes().to_vec(),
                Self::I24 => ((x * 8_388_607.0).round() as i32).to_le_bytes()[..3].to_vec(),
                Self::I32 => ((x * 2_147_483_647.0).round() as i32).to_le_bytes().to_vec(),
                Self::F32 => (x as f32).to_le_bytes().to_vec(),
            }
        }
    }

    /// A chunk: its ID, its size and its bytes, with a pad byte if its size
    /// is odd.
    pub(crate) fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        #[allow(clippy::cast_possible_truncation)]
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }

    /// A RIFF `WAVE` file of `chunks`.
    pub(crate) fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = b"WAVE".iter().copied().chain(chunks.iter().flatten().copied()).collect();
        let mut out = b"RIFF".to_vec();
        #[allow(clippy::cast_possible_truncation)]
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    /// A plain `fmt ` chunk, or with `extensible` the extensible kind.
    pub(crate) fn format(store: Store, channels: u16, sample_rate: u32, extensible: bool) -> Vec<u8> {
        let bits = store.bits();
        let block_align = channels * bits / 8;
        let code: u16 = if matches!(store, Store::F32) { 3 } else { 1 };
        let mut body = Vec::new();
        body.extend((if extensible { 0xFFFE } else { code }).to_le_bytes());
        body.extend(channels.to_le_bytes());
        body.extend(sample_rate.to_le_bytes());
        body.extend((sample_rate * u32::from(block_align)).to_le_bytes());
        body.extend(block_align.to_le_bytes());
        body.extend(bits.to_le_bytes());
        if extensible {
            body.extend(22u16.to_le_bytes());
            body.extend(bits.to_le_bytes());
            body.extend(0u32.to_le_bytes());
            // The sub-format GUID: the format code, then the fixed tail.
            body.extend(code.to_le_bytes());
            body.extend([0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
        }
        chunk(b"fmt ", &body)
    }

    /// A `data` chunk of `frames`, each a sample per channel.
    pub(crate) fn data(store: Store, frames: &[Vec<f32>]) -> Vec<u8> {
        let body: Vec<u8> = frames.iter().flatten().flat_map(|&x| store.bytes(x)).collect();
        chunk(b"data", &body)
    }

    /// A whole WAV file of `frames`, each a sample per channel.
    pub(crate) fn wav(store: Store, sample_rate: u32, frames: &[Vec<f32>]) -> Vec<u8> {
        #[allow(clippy::cast_possible_truncation)]
        let channels = frames.first().map_or(1, Vec::len) as u16;
        riff(&[format(store, channels, sample_rate, false), data(store, frames)])
    }

    /// One channel of `samples`.
    pub(crate) fn mono(samples: &[f32]) -> Vec<Vec<f32>> {
        samples.iter().map(|&x| vec![x]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::make::{chunk, data, format, mono, riff, wav, Store};
    use super::*;

    /// A ramp from -1 to 1, which every store keeps to within its own step.
    fn ramp(len: usize) -> Vec<f32> {
        (0..len).map(|i| -1.0 + 2.0 * i as f32 / (len - 1) as f32).collect()
    }

    /// How close a store gets to a sample: its step, with room for rounding.
    fn tolerance(store: Store) -> f32 {
        match store {
            Store::U8 => 1.5 / 127.0,
            Store::I16 => 1.5 / 32_767.0,
            Store::I24 | Store::I32 | Store::F32 => 1e-6,
        }
    }

    #[test]
    fn every_store_reads_back_what_was_written() {
        let samples = ramp(301);
        for store in Store::ALL {
            for rate in [MIN_RATE, 44_100, 48_000, 96_000, MAX_RATE] {
                let read = decode(&wav(store, rate, &mono(&samples)), usize::MAX).expect("a readable file");
                assert_eq!((read.sample_rate, read.channels, read.frames_in_file), (rate, 1, 301), "{store:?}");
                assert_eq!(read.samples.len(), samples.len(), "{store:?}");
                for (i, (got, want)) in read.samples.iter().zip(&samples).enumerate() {
                    assert!((got - want).abs() <= tolerance(store), "{store:?}: {got}, not {want}, at {i}");
                }
            }
        }
    }

    /// The extensible format reads as the plain one does.
    #[test]
    fn the_extensible_format_reads_as_the_plain_one() {
        let frames = mono(&ramp(64));
        for store in Store::ALL {
            let plain = decode(&wav(store, 48_000, &frames), usize::MAX).expect("plain");
            let file = riff(&[format(store, 1, 48_000, true), data(store, &frames)]);
            assert_eq!(decode(&file, usize::MAX), Ok(plain), "{store:?}");
        }
    }

    /// Every channel counts the same in the mix.
    #[test]
    fn channels_are_mixed_to_their_average() {
        let frames: Vec<Vec<f32>> = (0..10).map(|i| vec![0.5, -0.25, if i % 2 == 0 { 1.0 } else { -1.0 }]).collect();
        let read = decode(&wav(Store::F32, 48_000, &frames), usize::MAX).expect("a readable file");
        assert_eq!(read.channels, 3);
        for (i, got) in read.samples.iter().enumerate() {
            let want = (0.5 - 0.25 + if i % 2 == 0 { 1.0 } else { -1.0 }) / 3.0;
            assert!((got - want).abs() < 1e-6, "{got}, not {want}, at {i}");
        }
    }

    #[test]
    fn only_the_first_frames_are_kept() {
        let samples = ramp(1_000);
        let read = decode(&wav(Store::I16, 48_000, &mono(&samples)), 250).expect("a readable file");
        assert_eq!((read.samples.len(), read.frames_in_file), (250, 1_000));
        assert!((read.samples[249] - samples[249]).abs() <= tolerance(Store::I16));
    }

    /// Chunks before and between `fmt ` and `data`, odd-sized ones too, are
    /// stepped over.
    #[test]
    fn other_chunks_are_skipped() {
        let frames = mono(&ramp(33));
        let file = riff(&[
            chunk(b"JUNK", &[0; 7]),
            format(Store::I24, 1, 44_100, false),
            chunk(b"LIST", b"INFOISFT\x05\0\0\0test\0"),
            data(Store::I24, &frames),
            chunk(b"cue ", &[1; 4]),
        ]);
        assert_eq!(decode(&file, usize::MAX), decode(&wav(Store::I24, 44_100, &frames), usize::MAX));
    }

    /// Floats that are not numbers, or past full scale, come back as silence
    /// or full scale.
    #[test]
    fn floats_out_of_range_are_brought_back() {
        let mut file = wav(Store::F32, 48_000, &mono(&[0.0; 5]));
        let first = file.len() - 20;
        for (i, x) in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 3.0, -0.5].into_iter().enumerate() {
            file[first + 4 * i..][..4].copy_from_slice(&x.to_le_bytes());
        }
        let read = decode(&file, usize::MAX).expect("a readable file");
        assert_eq!(read.samples, [0.0, 1.0, -1.0, 1.0, -0.5]);
    }

    /// A `data` chunk that claims more than the file holds gives the whole
    /// frames that are there.
    #[test]
    fn a_cut_off_file_gives_the_frames_it_has() {
        let mut file = wav(Store::I16, 48_000, &mono(&ramp(100)));
        // Half of the last frame goes.
        file.pop();
        let read = decode(&file, usize::MAX).expect("a readable file");
        assert_eq!(read.samples.len(), 99);
    }

    #[test]
    fn files_it_cannot_read_are_errors() {
        let frames = mono(&ramp(16));
        let good = wav(Store::I16, 48_000, &frames);
        let with_format = |format: Vec<u8>| riff(&[format, data(Store::I16, &frames)]);
        let mut compressed = format(Store::I16, 1, 48_000, false);
        // Format code 2, ADPCM.
        compressed[8] = 2;
        let mut no_channels = format(Store::I16, 1, 48_000, false);
        no_channels[10] = 0;
        let mut float64 = format(Store::F32, 1, 48_000, false);
        float64[22] = 64;
        let mut narrow_frames = format(Store::I16, 2, 48_000, false);
        // Two 16-bit channels in two bytes.
        narrow_frames[20] = 2;
        let cases = [
            (Vec::new(), WavError::NotWav),
            (b"RIFF\0\0\0\0AVI LIST".to_vec(), WavError::NotWav),
            (good[..12].to_vec(), WavError::NoFormat),
            (riff(&[data(Store::I16, &frames)]), WavError::NoFormat),
            (riff(&[chunk(b"fmt ", &[1, 0, 1])]), WavError::NoFormat),
            (riff(&[format(Store::I16, 1, 48_000, false)]), WavError::NoSamples),
            (riff(&[format(Store::I16, 1, 48_000, false), chunk(b"data", &[0])]), WavError::NoSamples),
            (with_format(compressed), WavError::Unsupported { format: 2, bits: 16 }),
            (with_format(float64), WavError::Unsupported { format: 3, bits: 64 }),
            (with_format(no_channels), WavError::BadFormat),
            (with_format(format(Store::I16, 1, 500, false)), WavError::BadFormat),
            (with_format(format(Store::I16, 1, 1_000_000, false)), WavError::BadFormat),
            (with_format(narrow_frames), WavError::BadFormat),
        ];
        for (i, (file, want)) in cases.into_iter().enumerate() {
            assert_eq!(decode(&file, usize::MAX), Err(want), "case {i}");
        }
    }

    /// Every way of cutting a good file short, and every byte of it changed,
    /// gives a file or an error, never a panic.
    #[test]
    fn damaged_files_never_panic() {
        let good = riff(&[format(Store::I24, 2, 48_000, true), data(Store::I24, &vec![vec![0.5, -0.5]; 9])]);
        for len in 0..good.len() {
            let _ = decode(&good[..len], usize::MAX);
        }
        for i in 0..good.len() {
            for value in [0x00, 0x01, 0x7F, 0x80, 0xFF] {
                let mut bad = good.clone();
                bad[i] = value;
                let _ = decode(&bad, usize::MAX);
            }
        }
    }
}
