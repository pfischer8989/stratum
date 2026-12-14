//! A sample as the plugin state keeps it, so a saved project reloads with the
//! samples its oscillator slots held.
//!
//! AURA saves extra state in `#[persist]` fields, and a persist field holds a
//! number, a bool or a `String`, nothing else. So a sample is saved as text:
//! a short header, then its frames as 32-bit floats in base64. It is the
//! sample as the grains read it, already mixed to one channel and cut to
//! [`MAX_SAMPLE_FRAMES`] frames, so it comes back exactly as it was, and with
//! no need for the file it came from.
//!
//! ```text
//! stratum-sample 1
//! <sample rate, in Hz>
//! <frames>
//! <checksum of the frames' bytes: 64-bit FNV-1a, 16 hex digits>
//! <the file's name, for the faceplate to show>
//! <the frames: little-endian f32s in standard base64, padded>
//! ```
//!
//! Empty text is no sample. Text longer than [`MAX_TEXT_LEN`] is refused
//! unread, and so is text that does not read back exactly: a header out of
//! range, base64 that is not, or frames that do not match their count or
//! checksum.

#![allow(clippy::cast_possible_truncation)]

use std::fmt::Write as _;
use std::path::Path;

use crate::sample::MAX_SAMPLE_FRAMES;
use crate::wav::{MAX_RATE, MIN_RATE};

/// The first line: what the text is, and which version of it.
const MAGIC: &str = "stratum-sample 1";
/// The most bytes of a file's name kept.
const MAX_NAME_LEN: usize = 255;
/// Room for the header: the first five lines.
const MAX_HEADER_LEN: usize = 1_024;
/// The longest saved sample read back: a full-length sample's frames in
/// base64, about 5.6 MB, and its header. Every sample a slot can hold fits.
pub const MAX_TEXT_LEN: usize = base64_len(4 * MAX_SAMPLE_FRAMES) + MAX_HEADER_LEN;

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// A sample read back from the plugin state.
#[derive(Debug, PartialEq)]
pub struct Saved {
    /// One channel of sound, from -1 to 1.
    pub samples: Vec<f32>,
    /// Its frames a second, in Hz.
    pub sample_rate: u32,
    /// The name of the file it came from.
    pub name: String,
}

/// Why a saved sample did not read back.
#[derive(Debug, PartialEq, Eq)]
pub enum SavedError {
    /// Longer than [`MAX_TEXT_LEN`].
    TooLong,
    /// Not a sample this version saved, or damaged.
    Damaged,
}

/// The text that keeps `samples`, `sample_rate` frames a second, which came
/// from the file at `path`.
pub fn encode(samples: &[f32], sample_rate: u32, path: &Path) -> String {
    let bytes: Vec<u8> = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    let name = clean_name(path);
    let mut text = String::with_capacity(MAX_HEADER_LEN + base64_len(bytes.len()));
    writeln!(text, "{MAGIC}\n{sample_rate}\n{}\n{:016x}\n{name}", samples.len(), fnv(&bytes))
        .expect("writing to a String does not fail");
    push_base64(&mut text, &bytes);
    text
}

/// The sample `text` keeps, or `None` if it is empty.
///
/// # Errors
///
/// A [`SavedError`] if `text` is too long or does not read back exactly.
pub fn decode(text: &str) -> Result<Option<Saved>, SavedError> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > MAX_TEXT_LEN {
        return Err(SavedError::TooLong);
    }
    let mut lines = text.splitn(6, '\n');
    let mut line = || lines.next().ok_or(SavedError::Damaged);
    let (magic, rate, frames, checksum, name, data) = (line()?, line()?, line()?, line()?, line()?, line()?);
    let sample_rate: u32 = rate.parse().map_err(|_| SavedError::Damaged)?;
    let frames: usize = frames.parse().map_err(|_| SavedError::Damaged)?;
    let fits = magic == MAGIC
        && (MIN_RATE..=MAX_RATE).contains(&sample_rate)
        && (1..=MAX_SAMPLE_FRAMES).contains(&frames)
        && checksum.len() == 16
        && name.len() <= MAX_NAME_LEN
        && data.len() == base64_len(4 * frames);
    if !fits {
        return Err(SavedError::Damaged);
    }
    let checksum = u64::from_str_radix(checksum, 16).map_err(|_| SavedError::Damaged)?;
    let bytes = read_base64(data.as_bytes()).ok_or(SavedError::Damaged)?;
    if bytes.len() != 4 * frames || fnv(&bytes) != checksum {
        return Err(SavedError::Damaged);
    }
    let samples = bytes
        .chunks_exact(4)
        .map(|b| {
            let x = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            // As the WAV reader does: nothing the grains read is out of range.
            if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) }
        })
        .collect();
    Ok(Some(Saved { samples, sample_rate, name: name.to_owned() }))
}

/// A fingerprint of the saved sample in `text`, quick to take: of its header,
/// which holds its frames' checksum, and its length. Two texts with the same
/// key keep the same sample. `None` for no sample.
pub fn key(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let bytes = text.as_bytes();
    let head = &bytes[..bytes.len().min(MAX_HEADER_LEN)];
    let header_len = head.iter().enumerate().filter(|&(_, &b)| b == b'\n').nth(4).map_or(head.len(), |(at, _)| at + 1);
    Some(fnv_from(fnv(&bytes[..header_len]), &(bytes.len() as u64).to_le_bytes()))
}

/// The name of the file at `path`, with no control characters (so no line
/// breaks) and at most [`MAX_NAME_LEN`] bytes long. The folders it was in are
/// left out: the sample is saved whole, so the file is not needed again.
fn clean_name(path: &Path) -> String {
    let name = path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
    let mut clean = String::new();
    for c in name.chars().map(|c| if c.is_control() { '_' } else { c }) {
        if clean.len() + c.len_utf8() > MAX_NAME_LEN {
            break;
        }
        clean.push(c);
    }
    clean
}

/// 64-bit FNV-1a.
fn fnv(bytes: &[u8]) -> u64 {
    fnv_from(0xcbf2_9ce4_8422_2325, bytes)
}

/// 64-bit FNV-1a, carried on from `hash`.
fn fnv_from(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The length of `bytes` bytes in padded base64.
const fn base64_len(bytes: usize) -> usize {
    bytes.div_ceil(3) * 4
}

/// Appends `bytes` to `text` in standard, padded base64.
fn push_base64(text: &mut String, bytes: &[u8]) {
    for chunk in bytes.chunks(3) {
        let at = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = (at(0) << 16) | (at(1) << 8) | at(2);
        for i in 0..4 {
            text.push(if i <= chunk.len() { char::from(BASE64[((n >> (18 - 6 * i)) & 63) as usize]) } else { '=' });
        }
    }
}

/// The value of one base64 digit.
fn sextet(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some(u32::from(c - b'A')),
        b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// The bytes in standard, padded base64 `text`, or `None` if it is not that.
fn read_base64(text: &[u8]) -> Option<Vec<u8>> {
    if text.len() % 4 != 0 {
        return None;
    }
    let quads = text.len() / 4;
    let mut bytes = Vec::with_capacity(quads * 3);
    for (i, quad) in text.chunks_exact(4).enumerate() {
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        // Padding only ends the last four digits.
        if pad > 2 || (pad > 0 && i + 1 != quads) {
            return None;
        }
        let mut n = 0u32;
        for &c in &quad[..4 - pad] {
            n = (n << 6) | sextet(c)?;
        }
        n <<= 6 * pad;
        bytes.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8][..3 - pad]);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A short sample, with values at and past full scale.
    fn a_sample() -> Vec<f32> {
        vec![0.0, 0.5, -0.25, 1.0, -1.0, 1.0e-7, -0.999_999, 0.123_456_79]
    }

    #[test]
    fn base64_matches_the_standard() {
        // RFC 4648's test vectors.
        for (bytes, text) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            let mut encoded = String::new();
            push_base64(&mut encoded, bytes.as_bytes());
            assert_eq!(encoded, text);
            assert_eq!(read_base64(text.as_bytes()).as_deref(), Some(bytes.as_bytes()), "{text}");
        }
        let every_byte: Vec<u8> = (0..=255).collect();
        let mut encoded = String::new();
        push_base64(&mut encoded, &every_byte);
        assert_eq!(read_base64(encoded.as_bytes()), Some(every_byte));
    }

    #[test]
    fn base64_that_is_not_is_refused() {
        for text in ["Zg=", "Zg", "Z===", "Zg==Zm8=", "Zm9v!", "Zm 9", "Zm9\n", "=Zm9", "Z=g="] {
            assert_eq!(read_base64(text.as_bytes()), None, "{text:?}");
        }
    }

    #[test]
    fn fnv_matches_the_standard() {
        assert_eq!(fnv(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn a_sample_reads_back_exactly() {
        let samples = a_sample();
        let text = encode(&samples, 44_100, Path::new("/home/someone/sounds/pad.wav"));
        assert!(text.starts_with("stratum-sample 1\n44100\n8\n"), "{text}");
        let saved = decode(&text).expect("it reads back").expect("a sample");
        assert_eq!(saved.sample_rate, 44_100);
        assert_eq!(saved.name, "pad.wav");
        assert!(saved.samples.iter().map(|x| x.to_bits()).eq(samples.iter().map(|x| x.to_bits())));
    }

    #[test]
    fn empty_text_is_no_sample() {
        assert_eq!(decode(""), Ok(None));
        assert_eq!(key(""), None);
    }

    /// A slot's longest sample fits under the cap, and reads back.
    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn the_longest_sample_fits() {
        let samples: Vec<f32> = (0..MAX_SAMPLE_FRAMES).map(|i| (i as f32 * 0.001).sin()).collect();
        let text = encode(&samples, 48_000, Path::new(&"n".repeat(1_000)));
        assert!(text.len() <= MAX_TEXT_LEN, "{} bytes, cap {MAX_TEXT_LEN}", text.len());
        assert!(MAX_TEXT_LEN < 6_000_000, "cap {MAX_TEXT_LEN}");
        assert_eq!(decode(&text).expect("it reads back").expect("a sample").samples, samples);
    }

    #[test]
    fn text_past_the_cap_is_refused_unread() {
        assert_eq!(decode(&"A".repeat(MAX_TEXT_LEN + 1)), Err(SavedError::TooLong));
    }

    /// Every way a saved sample can be wrong is refused, and none panics.
    #[test]
    fn damaged_text_is_refused() {
        let text = encode(&a_sample(), 48_000, Path::new("x.wav"));
        let (header, data) = text.rsplit_once('\n').expect("a header");
        let damaged = [
            text.replacen("stratum-sample 1", "stratum-sample 2", 1),
            text.replacen("48000", "999", 1),
            text.replacen("48000", "1000000", 1),
            text.replacen("48000", "forty", 1),
            text.replacen("\n8\n", "\n9\n", 1),
            text.replacen("\n8\n", "\n0\n", 1),
            text.replacen("\n8\n", "\n-8\n", 1),
            format!("{header}\n{}A", &data[..data.len() - 1]),
            format!("{header}\n{}", &data[..data.len() - 4]),
            format!("{header}\n{data}AAAA"),
            format!("{header}\n{}!", &data[..data.len() - 1]),
            text.replace('\n', "\r\n"),
            "stratum-sample 1\n48000\n8\n".to_owned(),
            "not a sample at all".to_owned(),
        ];
        for text in &damaged {
            assert_eq!(decode(text), Err(SavedError::Damaged), "{text:?}");
        }
        // Cut short anywhere.
        for len in 1..text.len() {
            assert_eq!(decode(&text[..len]), Err(SavedError::Damaged), "cut to {len}");
        }
    }

    /// Frames out of range, which only a damaged state could hold, read
    /// back in range.
    #[test]
    fn frames_out_of_range_read_back_in_range() {
        let text = encode(&[f32::NAN, 2.0, f32::NEG_INFINITY, 0.5], 48_000, Path::new("x.wav"));
        let saved = decode(&text).expect("it reads back").expect("a sample");
        assert_eq!(saved.samples, [0.0, 1.0, -1.0, 0.5]);
    }

    /// A file's name keeps no folders and no line breaks, and stays short.
    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name(Path::new("/a/b/loop.wav")), "loop.wav");
        assert_eq!(clean_name(Path::new("two\nlines\r.wav")), "two_lines_.wav");
        assert_eq!(clean_name(Path::new("")), "");
        let long = clean_name(Path::new(&"é".repeat(200)));
        assert!(long.len() <= MAX_NAME_LEN && long.chars().all(|c| c == 'é'), "{} bytes", long.len());
        let text = encode(&a_sample(), 48_000, Path::new("two\nlines.wav"));
        assert_eq!(decode(&text).expect("it reads back").expect("a sample").name, "two_lines.wav");
    }

    /// The same sample saved again has the same key; another sample, or the
    /// same one cut short, has another.
    #[test]
    fn keys_tell_samples_apart() {
        let text = encode(&a_sample(), 48_000, Path::new("x.wav"));
        assert_eq!(key(&text), key(&encode(&a_sample(), 48_000, Path::new("x.wav"))));
        let mut other = a_sample();
        other[3] = 0.75;
        for different in [
            encode(&other, 48_000, Path::new("x.wav")),
            encode(&a_sample(), 44_100, Path::new("x.wav")),
            encode(&a_sample(), 48_000, Path::new("y.wav")),
            text[..text.len() - 1].to_owned(),
        ] {
            assert_ne!(key(&text), key(&different), "{different:?}");
        }
        assert!(key(&text).is_some());
    }
}
