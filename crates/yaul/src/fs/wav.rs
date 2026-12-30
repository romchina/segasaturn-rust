//! RIFF/WAVE PCM parser and SCSP Sound RAM uploader for ISO9660/CDFS audio assets.
//!
//! Supports uncompressed mono (and stereo left-channel) 8-bit unsigned PCM (`PCM8B = 1`)
//! and 16-bit signed little-endian PCM (`PCM8B = 0`), strictly using alignment-safe byte
//! reads and 16-bit big-endian writes to SCSP Sound RAM.

use crate::scsp::SOUND_RAM_BASE;
use crate::scsp::m68k::{DSP_RING_BASE, WaveBank};
use core::ptr::write_volatile;

const SCSP_BASE_RATE: u32 = 44_100;
const MAX_SAMPLE_FRAMES: u32 = 65_534;

/// Errors returned when parsing or uploading a RIFF/WAVE audio file.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WavError {
    InvalidHeader,
    UnsupportedFormat,
    Truncated,
    TooLarge,
}

/// Parsed metadata for an uncompressed PCM RIFF/WAVE file.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub sample_frames: u32,
    pub data_offset: usize,
    pub data_len: usize,
}

/// Handle returned after uploading a `.WAV` file into SCSP Sound RAM.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LoadedWav {
    pub bank: WaveBank,
    pub info: WavInfo,
    pub pitch_word: u16,
}

#[inline(always)]
fn le16(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

#[inline(always)]
fn le32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
    ])
}

/// Converts a PCM playback sample rate (`1000..=88200 Hz`) into an SCSP `OCT | FNS` pitch word
/// relative to `44,100 Hz` using exact integer arithmetic (zero floats).
pub const fn sample_rate_to_pitch(sample_rate: u32) -> u16 {
    if sample_rate == 0 {
        return 0;
    }
    let mut oct: i32 = 0;
    let mut base: u64 = SCSP_BASE_RATE as u64;
    let rate: u64 = sample_rate as u64;

    while rate < base && oct > -8 {
        base >>= 1;
        oct -= 1;
    }
    while rate >= (base << 1) && oct < 7 {
        base <<= 1;
        oct += 1;
    }

    let fns = if rate <= base || base == 0 {
        0u64
    } else {
        (((rate - base) * 1024) + (base >> 1)) / base
    };

    let (final_oct, final_fns) = if fns >= 1024 {
        if oct < 7 {
            (oct + 1, 0u16)
        } else {
            (7, 1023u16)
        }
    } else {
        (oct, fns as u16)
    };

    (((final_oct as i16) as u16 & 0x0F) << 11) | (final_fns & 0x03FF)
}

/// Parses RIFF/WAVE headers and locates the PCM `data` chunk (unaligned-safe).
pub fn parse(bytes: &[u8]) -> Result<WavInfo, WavError> {
    if bytes.len() < 12 {
        return Err(WavError::Truncated);
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::InvalidHeader);
    }

    let mut off = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut data_span: Option<(usize, usize)> = None;

    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let chunk_len = le32(bytes, off + 4) as usize;
        let payload = off + 8;
        if payload > bytes.len() {
            return Err(WavError::Truncated);
        }
        let end = payload.checked_add(chunk_len).ok_or(WavError::Truncated)?;
        if end > bytes.len() {
            return Err(WavError::Truncated);
        }

        if id == b"fmt " {
            if chunk_len < 16 {
                return Err(WavError::InvalidHeader);
            }
            let audio_format = le16(bytes, payload);
            let channels = le16(bytes, payload + 2);
            let sample_rate = le32(bytes, payload + 4);
            let bits_per_sample = le16(bytes, payload + 14);
            fmt = Some((audio_format, channels, sample_rate, bits_per_sample));
        } else if id == b"data" {
            data_span = Some((payload, chunk_len));
        }

        if fmt.is_some() && data_span.is_some() {
            break;
        }

        // RIFF chunks are padded to even byte boundaries.
        let padded = chunk_len.checked_add(chunk_len & 1).ok_or(WavError::Truncated)?;
        off = payload.checked_add(padded).ok_or(WavError::Truncated)?;
    }

    let (audio_format, channels, sample_rate, bits_per_sample) =
        fmt.ok_or(WavError::InvalidHeader)?;
    let (data_offset, data_len) = data_span.ok_or(WavError::InvalidHeader)?;

    if audio_format != 1
        || (channels != 1 && channels != 2)
        || (bits_per_sample != 8 && bits_per_sample != 16)
        || !(1_000..=88_200).contains(&sample_rate)
    {
        return Err(WavError::UnsupportedFormat);
    }

    let bytes_per_frame = (channels as usize) * ((bits_per_sample as usize) / 8);
    if bytes_per_frame == 0 {
        return Err(WavError::InvalidHeader);
    }
    let sample_frames = (data_len / bytes_per_frame) as u32;
    if sample_frames == 0 {
        return Err(WavError::InvalidHeader);
    }
    if sample_frames > MAX_SAMPLE_FRAMES {
        return Err(WavError::TooLarge);
    }

    Ok(WavInfo {
        sample_rate,
        channels,
        bits_per_sample,
        sample_frames,
        data_offset,
        data_len,
    })
}

/// Parses a RIFF/WAVE file, converts sample format for SCSP (`i16` BE or signed `i8` packed),
/// and uploads it below [`DSP_RING_BASE`] (`0x070000`) in SCSP Sound RAM.
pub fn upload_to_scsp(bytes: &[u8], ram_offset: u32) -> Result<LoadedWav, WavError> {
    let info = parse(bytes)?;
    let start = (ram_offset as usize) & !1;
    let frames = info.sample_frames as usize;
    let is_8bit = info.bits_per_sample == 8;
    let frame_stride = (info.channels as usize) * (if is_8bit { 1 } else { 2 });
    let src = &bytes[info.data_offset..info.data_offset + info.data_len];

    let out_bytes = if is_8bit {
        // Reserve room for odd-length padding plus a silent 16-bit guard word.
        ((frames + 1) & !1) + 2
    } else {
        (frames + 1) * 2
    };

    if start + out_bytes > (DSP_RING_BASE as usize) {
        return Err(WavError::TooLarge);
    }

    if is_8bit {
        let mut idx = 0usize;
        let mut dst = SOUND_RAM_BASE + start;
        while idx < frames {
            let b0 = src[idx * frame_stride] ^ 0x80;
            let b1 = if idx + 1 < frames {
                src[(idx + 1) * frame_stride] ^ 0x80
            } else {
                0x00
            };
            let word = ((b0 as u16) << 8) | (b1 as u16);
            unsafe { write_volatile(dst as *mut u16, word) };
            dst += 2;
            idx += 2;
        }
        // Append silent 16-bit guard word for glitch-free loop/one-shot end.
        unsafe { write_volatile(dst as *mut u16, 0x0000) };
    } else {
        let mut dst = SOUND_RAM_BASE + start;
        for i in 0..frames {
            let s_off = i * frame_stride;
            let sample = i16::from_le_bytes([src[s_off], src[s_off + 1]]);
            unsafe { write_volatile(dst as *mut u16, sample as u16) };
            dst += 2;
        }
        // Append silent guard sample at LEA.
        unsafe { write_volatile(dst as *mut u16, 0x0000) };
    }

    let pitch_word = sample_rate_to_pitch(info.sample_rate);
    Ok(LoadedWav {
        bank: WaveBank {
            ram_offset: start as u32,
            loop_samples: frames as u16,
            is_8bit,
        },
        info,
        pitch_word,
    })
}
