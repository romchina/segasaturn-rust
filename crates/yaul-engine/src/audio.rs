//! Audio codecs, disc stream scheduling, and streaming music playback.
//!
//! Modeled after `celsowm/libsaturn` (`ima.hpp`, `adx.hpp`, `disc_stream.h`, `music.h`).
//! Zero floating-point arithmetic; `core` + `alloc` only.

use alloc::vec;
use alloc::vec::Vec;

/// ISO9660 Mode 1 sector payload size in bytes.
pub const SECTOR_SIZE: usize = 2048;

/// Frames decoded per IMA ADPCM block (`celsowm/libsaturn` `kBlockFrames`).
pub const IMA_BLOCK_FRAMES: usize = 1024;
/// Bytes per planar S16BE channel output for one IMA block.
pub const IMA_CHANNEL_BYTES: usize = IMA_BLOCK_FRAMES * 2;
/// Maximum encoded byte size of one IMA block (stereo = 1032 bytes).
pub const IMA_MAX_BLOCK_BYTES: usize = 1032;

/// Frames decoded per CRI ADX v3 channel frame.
pub const ADX_BLOCK_FRAMES: usize = 32;
/// Encoded byte size of one CRI ADX channel frame.
pub const ADX_FRAME_BYTES: usize = 18;
/// Bytes per planar S16BE channel output for one ADX frame.
pub const ADX_CHANNEL_BYTES: usize = ADX_BLOCK_FRAMES * 2;
/// Byte size of the raw big-endian `(c0, c1)` coefficient prefix.
pub const ADX_COEFF_BYTES: usize = 4;

/// Default CD read segment size in sectors (`8 * 2048 = 16 KiB`).
pub const DISC_STREAM_SEGMENT_SECTORS: u32 = 8;
/// Maximum queued background data read jobs.
pub const DISC_STREAM_QUEUE: usize = 8;

/// Errors returned by audio codecs, disc scheduler, and music player.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum AudioError {
    InvalidArgument,
    InvalidHeader,
    InvalidFormat,
    InvalidStepIndex,
    EndOfStream,
    BufferTooSmall,
    QueueFull,
    IoError,
    Unsupported,
}

/// Returns the encoded byte length of one `IMA_BLOCK_FRAMES` block for `channels` (`1` or `2`).
///
/// Layout matches `celsowm/libsaturn` `ima.hpp`:
/// - Mono (`1`): `4 + 512 = 516` bytes.
/// - Stereo (`2`): `(8 + 1023 + 3) & !3 = 1032` bytes.
#[inline]
pub const fn ima_block_bytes(channels: u8) -> usize {
    let ch = channels as usize;
    let payload = ((IMA_BLOCK_FRAMES - 1) * ch + 1) / 2;
    (4 * ch + payload + 3) & !3
}

/// Returns the encoded byte length of one CRI ADX block for `channels` (`1` or `2`).
#[inline]
pub const fn adx_block_bytes(channels: u8) -> usize {
    ADX_FRAME_BYTES * (channels as usize)
}

#[inline(always)]
const fn clamp_i16(sample: i32) -> i32 {
    if sample < -32768 {
        -32768
    } else if sample > 32767 {
        32767
    } else {
        sample
    }
}

#[inline(always)]
const fn clamp_ima_index(index: i32) -> u8 {
    if index < 0 {
        0
    } else if index > 88 {
        88
    } else {
        index as u8
    }
}

/// Exact 89-entry IMA ADPCM step table.
pub const IMA_STEP_TABLE: [u16; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// IMA ADPCM index adjustments indexed by magnitude nibble (`0..=7`).
pub const IMA_INDEX_DELTA: [i8; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

struct ImaTables {
    magnitude: [[u16; 8]; 89],
    next_index: [[u8; 8]; 89],
}

const fn build_ima_tables() -> ImaTables {
    let mut magnitude = [[0u16; 8]; 89];
    let mut next_index = [[0u8; 8]; 89];
    let mut index = 0usize;
    while index < 89 {
        let step = IMA_STEP_TABLE[index] as u32;
        let mut code = 0usize;
        while code < 8 {
            let mut delta = step >> 3;
            if (code & 4) != 0 {
                delta += step;
            }
            if (code & 2) != 0 {
                delta += step >> 1;
            }
            if (code & 1) != 0 {
                delta += step >> 2;
            }
            magnitude[index][code] = delta as u16;
            next_index[index][code] = clamp_ima_index((index as i32) + (IMA_INDEX_DELTA[code] as i32));
            code += 1;
        }
        index += 1;
    }
    ImaTables {
        magnitude,
        next_index,
    }
}

const IMA_TABLES: ImaTables = build_ima_tables();

/// Block-based IMA ADPCM codec matching `celsowm/libsaturn` (`ima.hpp`).
///
/// Each block contains `IMA_BLOCK_FRAMES` (1024) sample frames:
/// - `4 * channels` header bytes: `[pred_hi, pred_lo, step_index, 0]` per channel.
/// - High-nibble-first interleaved 4-bit deltas for frames `1..1024`.
/// - Padded to a 4-byte boundary (`516` mono / `1032` stereo).
#[derive(Copy, Clone, Debug, Default)]
pub struct ImaAdpcmDecoder;

impl ImaAdpcmDecoder {
    #[inline]
    pub const fn new() -> Self {
        Self
    }

    #[inline(always)]
    fn decode_nibble(code: u8, predictor: &mut i32, index: &mut u8) -> i16 {
        let mag_code = (code & 7) as usize;
        let diff = IMA_TABLES.magnitude[*index as usize][mag_code] as i32;
        let delta = if (code & 8) != 0 { -diff } else { diff };
        *predictor = clamp_i16(*predictor + delta);
        *index = IMA_TABLES.next_index[*index as usize][mag_code];
        *predictor as i16
    }

    #[inline(always)]
    fn encode_nibble(sample: i16, predictor: &mut i32, index: &mut u8) -> u8 {
        let step = IMA_STEP_TABLE[*index as usize] as i32;
        let mut diff = (sample as i32) - *predictor;
        let mut code = 0u8;
        if diff < 0 {
            code = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            code |= 4;
            diff -= step;
            vpdiff += step;
        }
        if diff >= (step >> 1) {
            code |= 2;
            diff -= step >> 1;
            vpdiff += step >> 1;
        }
        if diff >= (step >> 2) {
            code |= 1;
            vpdiff += step >> 2;
        }
        *predictor = clamp_i16(*predictor + if (code & 8) != 0 { -vpdiff } else { vpdiff });
        *index = IMA_TABLES.next_index[*index as usize][(code & 7) as usize];
        code
    }

    /// Decodes one IMA block into native `i16` planar slices (`IMA_BLOCK_FRAMES` samples/channel).
    pub fn decode_block(
        &self,
        source: &[u8],
        channels: u8,
        out_left: &mut [i16],
        mut out_right: Option<&mut [i16]>,
    ) -> Result<usize, AudioError> {
        if channels != 1 && channels != 2 {
            return Err(AudioError::InvalidFormat);
        }
        let need = ima_block_bytes(channels);
        if source.len() < need {
            return Err(AudioError::BufferTooSmall);
        }
        if out_left.len() < IMA_BLOCK_FRAMES {
            return Err(AudioError::BufferTooSmall);
        }
        if channels == 2 {
            match out_right.as_deref() {
                Some(r) if r.len() >= IMA_BLOCK_FRAMES => {}
                _ => return Err(AudioError::BufferTooSmall),
            }
        }

        let mut predictor = [0i32; 2];
        let mut index = [0u8; 2];
        for ch in 0..(channels as usize) {
            let hdr = &source[ch * 4..ch * 4 + 4];
            if hdr[2] > 88 {
                return Err(AudioError::InvalidStepIndex);
            }
            predictor[ch] = i16::from_be_bytes([hdr[0], hdr[1]]) as i32;
            index[ch] = hdr[2];
        }
        out_left[0] = predictor[0] as i16;
        if let Some(ref mut r) = out_right
            && channels == 2
        {
            r[0] = predictor[1] as i16;
        }

        let payload = &source[4 * (channels as usize)..];
        if channels == 2 {
            let right = out_right.ok_or(AudioError::InvalidArgument)?;
            for frame in 1..IMA_BLOCK_FRAMES {
                let packed = payload[frame - 1];
                out_left[frame] = Self::decode_nibble(packed >> 4, &mut predictor[0], &mut index[0]);
                right[frame] = Self::decode_nibble(packed & 15, &mut predictor[1], &mut index[1]);
            }
        } else {
            for frame in 1..IMA_BLOCK_FRAMES {
                let nibble = frame - 1;
                let packed = payload[nibble / 2];
                let code = if (nibble & 1) == 0 {
                    packed >> 4
                } else {
                    packed & 15
                };
                out_left[frame] = Self::decode_nibble(code, &mut predictor[0], &mut index[0]);
            }
        }
        Ok(IMA_BLOCK_FRAMES)
    }

    /// Decodes one IMA block into channel-planar big-endian S16 bytes (`IMA_CHANNEL_BYTES * ch`).
    pub fn decode_block_s16be(
        &self,
        source: &[u8],
        channels: u8,
        out_planar_be: &mut [u8],
    ) -> Result<usize, AudioError> {
        if channels != 1 && channels != 2 {
            return Err(AudioError::InvalidFormat);
        }
        let need_in = ima_block_bytes(channels);
        let need_out = IMA_CHANNEL_BYTES * (channels as usize);
        if source.len() < need_in || out_planar_be.len() < need_out {
            return Err(AudioError::BufferTooSmall);
        }

        let mut predictor = [0i32; 2];
        let mut index = [0u8; 2];
        for ch in 0..(channels as usize) {
            let hdr = &source[ch * 4..ch * 4 + 4];
            if hdr[2] > 88 {
                return Err(AudioError::InvalidStepIndex);
            }
            predictor[ch] = i16::from_be_bytes([hdr[0], hdr[1]]) as i32;
            index[ch] = hdr[2];
            let base = ch * IMA_CHANNEL_BYTES;
            out_planar_be[base] = hdr[0];
            out_planar_be[base + 1] = hdr[1];
        }

        let payload = &source[4 * (channels as usize)..];
        if channels == 2 {
            for frame in 1..IMA_BLOCK_FRAMES {
                let packed = payload[frame - 1];
                let l = Self::decode_nibble(packed >> 4, &mut predictor[0], &mut index[0]).to_be_bytes();
                let r = Self::decode_nibble(packed & 15, &mut predictor[1], &mut index[1]).to_be_bytes();
                let off = frame * 2;
                out_planar_be[off] = l[0];
                out_planar_be[off + 1] = l[1];
                out_planar_be[IMA_CHANNEL_BYTES + off] = r[0];
                out_planar_be[IMA_CHANNEL_BYTES + off + 1] = r[1];
            }
        } else {
            for frame in 1..IMA_BLOCK_FRAMES {
                let nibble = frame - 1;
                let packed = payload[nibble / 2];
                let code = if (nibble & 1) == 0 {
                    packed >> 4
                } else {
                    packed & 15
                };
                let s = Self::decode_nibble(code, &mut predictor[0], &mut index[0]).to_be_bytes();
                let off = frame * 2;
                out_planar_be[off] = s[0];
                out_planar_be[off + 1] = s[1];
            }
        }
        Ok(IMA_BLOCK_FRAMES)
    }

    /// Encodes up to `IMA_BLOCK_FRAMES` samples per channel into one `ima_block_bytes(channels)` block.
    /// Shorter inputs are zero-padded to fill the block.
    pub fn encode_block(
        &self,
        channels: u8,
        left: &[i16],
        right: Option<&[i16]>,
        step_indices: &mut [u8; 2],
        out: &mut [u8],
    ) -> Result<usize, AudioError> {
        if channels != 1 && channels != 2 {
            return Err(AudioError::InvalidFormat);
        }
        let block_len = ima_block_bytes(channels);
        if out.len() < block_len {
            return Err(AudioError::BufferTooSmall);
        }
        if channels == 2 && right.is_none() {
            return Err(AudioError::InvalidArgument);
        }

        out[..block_len].fill(0);
        let mut predictor = [0i32; 2];
        let mut index = [clamp_ima_index(step_indices[0] as i32), clamp_ima_index(step_indices[1] as i32)];

        let s0_l = left.first().copied().unwrap_or(0);
        predictor[0] = s0_l as i32;
        let b0 = s0_l.to_be_bytes();
        out[0] = b0[0];
        out[1] = b0[1];
        out[2] = index[0];
        out[3] = 0;

        if channels == 2 {
            let r_slice = right.ok_or(AudioError::InvalidArgument)?;
            let s0_r = r_slice.first().copied().unwrap_or(0);
            predictor[1] = s0_r as i32;
            let b1 = s0_r.to_be_bytes();
            out[4] = b1[0];
            out[5] = b1[1];
            out[6] = index[1];
            out[7] = 0;

            let payload = &mut out[8..];
            for frame in 1..IMA_BLOCK_FRAMES {
                let sl = left.get(frame).copied().unwrap_or(0);
                let sr = r_slice.get(frame).copied().unwrap_or(0);
                let cl = Self::encode_nibble(sl, &mut predictor[0], &mut index[0]);
                let cr = Self::encode_nibble(sr, &mut predictor[1], &mut index[1]);
                payload[frame - 1] = (cl << 4) | (cr & 15);
            }
        } else {
            let payload = &mut out[4..];
            for frame in 1..IMA_BLOCK_FRAMES {
                let sl = left.get(frame).copied().unwrap_or(0);
                let code = Self::encode_nibble(sl, &mut predictor[0], &mut index[0]);
                let nibble = frame - 1;
                if (nibble & 1) == 0 {
                    payload[nibble / 2] = code << 4;
                } else {
                    payload[nibble / 2] |= code & 15;
                }
            }
        }

        step_indices[0] = index[0];
        step_indices[1] = index[1];
        Ok(block_len)
    }
}

/// SH-2 friendly `floor(p / 4096)` avoiding software arithmetic right shift helper.
#[inline(always)]
pub const fn floor_div_4096(p: i32) -> i32 {
    (((p as u32).wrapping_add(0x8000_0000)) >> 12).wrapping_sub(0x0008_0000) as i32
}

/// Integer square root of a `u128` (`floor(sqrt(n))`).
const fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = ((128 - n.leading_zeros() - 1) / 2) * 2;
    let mut bit = 1u128 << shift;
    let mut rem = n;
    let mut root = 0u128;
    while bit != 0 {
        let trial = root + bit;
        if rem >= trial {
            rem -= trial;
            root = (root >> 1) + bit;
        } else {
            root >>= 1;
        }
        bit >>= 2;
    }
    root
}

/// Computes `round(cos(2 * pi * freq / sample_rate) * 2^30)` using integer arithmetic.
fn cos_q30_ratio(freq: u32, sample_rate: u32) -> i64 {
    // Constants in Q30 (1.0 == 1 << 30).
    const ONE: i128 = 1i128 << 30;
    const TWO_PI_Q30: i128 = 6_746_518_852; // round(2 * pi * 2^30)
    const PI_Q30: i128 = 3_373_259_426; // round(pi * 2^30)
    const HALF_PI_Q30: i128 = 1_686_629_713; // round((pi / 2) * 2^30)

    // Reduce angle modulo 2*pi into [0, pi].
    let period_freq = (freq % sample_rate) as u128;
    let mut theta = (TWO_PI_Q30 as u128 * period_freq + (sample_rate as u128 / 2)) / (sample_rate as u128);
    if theta > PI_Q30 as u128 {
        theta = (TWO_PI_Q30 as u128) - theta;
    }
    let mut negate = false;
    if theta > HALF_PI_Q30 as u128 {
        theta = (PI_Q30 as u128) - theta;
        negate = true;
    }

    // Taylor series: 1 - x^2/2! + x^4/4! - x^6/6! + x^8/8! - x^10/10! + x^12/12!
    let x = theta as i128;
    let x2 = (x * x + (ONE >> 1)) >> 30;
    let mut acc = ONE;
    let mut term = ONE;
    let mut k = 1i128;
    while k <= 6 {
        let denom = (2 * k - 1) * (2 * k);
        term = -((term * x2) / ONE) / denom;
        acc += term;
        k += 1;
    }

    if negate {
        (-acc) as i64
    } else {
        acc as i64
    }
}

/// Computes exact CRI ADX v3 LPC filter coefficients `(c0, c1)` in Q12 using zero-float integer math.
pub fn adx_compute_coeffs(highpass_hz: u16, sample_rate: u32) -> (i16, i16) {
    if sample_rate == 0 || highpass_hz == 0 {
        return (0, 0);
    }
    const ONE_Q30: i128 = 1i128 << 30;
    // round(sqrt(2) * 2^30) = 1_518_500_250
    const SQRT2_Q30: i128 = 1_518_500_250;

    let cos_val = cos_q30_ratio(highpass_hz as u32, sample_rate) as i128;
    let a = SQRT2_Q30 - cos_val;
    let b = SQRT2_Q30 - ONE_Q30;
    let diff = a - b;
    let disc = if diff > 0 {
        let prod = ((a + b) as u128) * (diff as u128);
        isqrt_u128(prod) as i128
    } else {
        0
    };
    let c_q30 = ((a - disc) * ONE_Q30) / b;

    // c0 = round(2 * c * 4096) = round(c_q30 * 8192 / 2^30)
    let half = ONE_Q30 >> 1;
    let c0_num = c_q30 * 8192;
    let c0 = if c0_num >= 0 {
        (c0_num + half) >> 30
    } else {
        -(((-c0_num) + half) >> 30)
    };

    // c1 = round(-c^2 * 4096)
    let c2_q30 = (c_q30 * c_q30 + half) >> 30;
    let c1_num = -c2_q30 * 4096;
    let c1 = if c1_num >= 0 {
        (c1_num + half) >> 30
    } else {
        -(((-c1_num) + half) >> 30)
    };

    (
        clamp_i16(c0 as i32) as i16,
        clamp_i16(c1 as i32) as i16,
    )
}

/// Parsed standard CRI ADX file header (`0x80 0x00 ... "(c)CRI"`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AdxHeader {
    pub data_offset: usize,
    pub channels: u8,
    pub sample_rate: u32,
    pub total_samples: u32,
    pub highpass_hz: u16,
    pub version: u8,
    pub flags: u8,
    pub coeff_0: i16,
    pub coeff_1: i16,
}

impl AdxHeader {
    /// Parses a standard `.adx` file header starting with `0x80 0x00`.
    pub fn parse(bytes: &[u8]) -> Result<Self, AudioError> {
        if bytes.len() < 20 {
            return Err(AudioError::InvalidHeader);
        }
        if bytes[0] != 0x80 || bytes[1] != 0x00 {
            return Err(AudioError::InvalidHeader);
        }
        let copyright_off = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        let data_offset = copyright_off.checked_add(4).ok_or(AudioError::InvalidHeader)?;
        if copyright_off < 18 || data_offset > bytes.len() {
            return Err(AudioError::InvalidHeader);
        }
        if &bytes[copyright_off - 2..copyright_off + 4] != b"(c)CRI" {
            return Err(AudioError::InvalidHeader);
        }

        let encoding = bytes[4];
        let frame_size = bytes[5];
        let bit_depth = bytes[6];
        let channels = bytes[7];
        if encoding != 3 || frame_size != (ADX_FRAME_BYTES as u8) || bit_depth != 4 {
            return Err(AudioError::Unsupported);
        }
        if channels != 1 && channels != 2 {
            return Err(AudioError::InvalidFormat);
        }

        let sample_rate = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let total_samples = u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let highpass_hz = u16::from_be_bytes([bytes[16], bytes[17]]);
        let version = bytes[18];
        let flags = bytes[19];
        if sample_rate == 0 || (version != 3 && version != 4) {
            return Err(AudioError::Unsupported);
        }

        let (coeff_0, coeff_1) = adx_compute_coeffs(highpass_hz, sample_rate);
        Ok(Self {
            data_offset,
            channels,
            sample_rate,
            total_samples,
            highpass_hz,
            version,
            flags,
            coeff_0,
            coeff_1,
        })
    }
}

/// CRI ADX v3 4-bit ADPCM decoder (`18` bytes/channel -> `32` PCM samples/channel).
#[derive(Copy, Clone, Debug)]
pub struct AdxDecoder {
    coeff: [i16; 2],
    prev: [[i16; 2]; 2],
    channels: u8,
}

impl AdxDecoder {
    /// Creates a decoder from explicit Q12 LPC coefficients (`c0`, `c1`).
    pub fn from_raw_coeffs(c0: i16, c1: i16, channels: u8) -> Result<Self, AudioError> {
        if channels != 1 && channels != 2 {
            return Err(AudioError::InvalidFormat);
        }
        Ok(Self {
            coeff: [c0, c1],
            prev: [[0; 2]; 2],
            channels,
        })
    }

    /// Creates a decoder from `celsowm/libsaturn`'s 4-byte raw BE coefficient prefix.
    pub fn from_raw_header(coeff_header: &[u8], channels: u8) -> Result<Self, AudioError> {
        if coeff_header.len() < ADX_COEFF_BYTES {
            return Err(AudioError::BufferTooSmall);
        }
        let c0 = i16::from_be_bytes([coeff_header[0], coeff_header[1]]);
        let c1 = i16::from_be_bytes([coeff_header[2], coeff_header[3]]);
        Self::from_raw_coeffs(c0, c1, channels)
    }

    /// Creates a decoder configured from a parsed standard `.adx` header.
    pub fn from_header(header: &AdxHeader) -> Result<Self, AudioError> {
        Self::from_raw_coeffs(header.coeff_0, header.coeff_1, header.channels)
    }

    #[inline]
    pub const fn coeffs(&self) -> (i16, i16) {
        (self.coeff[0], self.coeff[1])
    }

    #[inline]
    pub const fn channels(&self) -> u8 {
        self.channels
    }

    /// Clears the predictor history (call on loop wrap or seek).
    #[inline]
    pub fn reset_history(&mut self) {
        self.prev = [[0; 2]; 2];
    }

    #[inline(always)]
    fn build_steps(scale: i32) -> [i32; 16] {
        // Nibble `n` maps to signed delta `(n ^ 8) - 8` multiplied by `scale`.
        let mut steps = [0i32; 16];
        let mut step = -8 * scale;
        let mut k = 0usize;
        while k < 16 {
            steps[k ^ 8] = step;
            step += scale;
            k += 1;
        }
        steps
    }

    #[inline(always)]
    fn next_sample(step: i32, c0: i16, c1: i16, prev1: &mut i16, prev2: &mut i16) -> i16 {
        let pred = (c0 as i32) * (*prev1 as i32) + (c1 as i32) * (*prev2 as i32);
        let sample = clamp_i16(step + floor_div_4096(pred)) as i16;
        *prev2 = *prev1;
        *prev1 = sample;
        sample
    }

    /// Decodes one ADX frame per channel into native `i16` planar slices (`32` samples/channel).
    ///
    /// Returns `Err(AudioError::EndOfStream)` when a frame's big-endian scale has bit 15 (`0x8000`) set.
    pub fn decode_block_to(
        &mut self,
        frame_bytes: &[u8],
        out_left: &mut [i16],
        mut out_right: Option<&mut [i16]>,
    ) -> Result<usize, AudioError> {
        let need = adx_block_bytes(self.channels);
        if frame_bytes.len() < need || out_left.len() < ADX_BLOCK_FRAMES {
            return Err(AudioError::BufferTooSmall);
        }
        if self.channels == 2 {
            match out_right.as_deref() {
                Some(r) if r.len() >= ADX_BLOCK_FRAMES => {}
                _ => return Err(AudioError::BufferTooSmall),
            }
        }

        let c0 = self.coeff[0];
        let c1 = self.coeff[1];

        for ch in 0..(self.channels as usize) {
            let frame = &frame_bytes[ch * ADX_FRAME_BYTES..(ch + 1) * ADX_FRAME_BYTES];
            let scale = ((frame[0] as u32) << 8) | (frame[1] as u32);
            if (scale & 0x8000) != 0 {
                return Err(AudioError::EndOfStream);
            }
            let steps = Self::build_steps(scale as i32);
            let mut p1 = self.prev[ch][0];
            let mut p2 = self.prev[ch][1];

            let dest: &mut [i16] = if ch == 0 {
                out_left
            } else {
                out_right.as_deref_mut().ok_or(AudioError::InvalidArgument)?
            };

            for i in 0..(ADX_BLOCK_FRAMES / 2) {
                let packed = frame[2 + i];
                dest[i * 2] = Self::next_sample(steps[(packed >> 4) as usize], c0, c1, &mut p1, &mut p2);
                dest[i * 2 + 1] = Self::next_sample(steps[(packed & 15) as usize], c0, c1, &mut p1, &mut p2);
            }

            self.prev[ch][0] = p1;
            self.prev[ch][1] = p2;
        }
        Ok(ADX_BLOCK_FRAMES)
    }

    /// Decodes one ADX frame per channel into channel-planar S16BE bytes (`64` bytes/channel).
    pub fn decode_block_s16be(
        &mut self,
        frame_bytes: &[u8],
        out_planar_be: &mut [u8],
    ) -> Result<usize, AudioError> {
        if out_planar_be.len() < ADX_CHANNEL_BYTES * (self.channels as usize) {
            return Err(AudioError::BufferTooSmall);
        }
        let mut l = [0i16; ADX_BLOCK_FRAMES];
        let mut r = [0i16; ADX_BLOCK_FRAMES];
        let decoded = if self.channels == 2 {
            self.decode_block_to(frame_bytes, &mut l, Some(&mut r))?
        } else {
            self.decode_block_to(frame_bytes, &mut l, None)?
        };
        for i in 0..decoded {
            let b = l[i].to_be_bytes();
            out_planar_be[i * 2] = b[0];
            out_planar_be[i * 2 + 1] = b[1];
        }
        if self.channels == 2 {
            for i in 0..decoded {
                let b = r[i].to_be_bytes();
                let off = ADX_CHANNEL_BYTES + i * 2;
                out_planar_be[off] = b[0];
                out_planar_be[off + 1] = b[1];
            }
        }
        Ok(decoded)
    }
}

/// Polling result returned by [`SectorSource::read_sector_poll`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PollStatus {
    Pending,
    Ready(usize),
    Error,
}

/// Abstract sector-oriented disc drive interface for [`DiscStreamScheduler`].
pub trait SectorSource {
    fn sector_count(&self) -> u32;
    fn read_sector_start(&mut self, start_sector: u32, count: u32) -> Result<(), AudioError>;
    fn read_sector_poll(&mut self, dst: &mut [u8]) -> PollStatus;
    fn abort(&mut self) {}
}

/// Statistics snapshot for [`DiscStreamScheduler`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SchedulerStats {
    pub music_sectors: u32,
    pub data_sectors: u32,
    pub completed_jobs: u32,
    pub errors: u32,
    pub in_flight: bool,
    pub music_attached: bool,
    pub data_queued: usize,
}

#[derive(Copy, Clone)]
struct MusicStreamSlot {
    start_sector: u32,
    total_sectors: u32,
    cursor_sector: u32,
    looping: bool,
    buffered_frames: u32,
    reserve_frames: u32,
    capacity_frames: u32,
    frames_per_sector: u32,
    on_data: fn(&[u8]) -> u32,
}

#[derive(Copy, Clone)]
struct DataJob {
    id: u32,
    start_sector: u32,
    total_sectors: u32,
    sectors_done: u32,
    on_data: fn(u32, u32, &[u8]),
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum InFlightKind {
    Music,
    Data(usize), // index in data_queue
}

#[derive(Copy, Clone)]
struct InFlight {
    kind: InFlightKind,
    sectors: u32,
}

/// Single-drive timesharing scheduler interleaving one music stream with bounded data jobs.
///
/// Mirrors `celsowm/libsaturn` `disc_stream.h`: music has priority whenever its buffered frames
/// fall below `reserve_frames`, while data jobs fill gaps and are protected against starvation
/// when `max_music_streak` consecutive music segments have run.
pub struct DiscStreamScheduler {
    segment_sectors: u32,
    max_music_streak: u32,
    consecutive_music: u32,
    music: Option<MusicStreamSlot>,
    jobs: [Option<DataJob>; DISC_STREAM_QUEUE],
    job_head: usize,
    job_len: usize,
    next_job_id: u32,
    in_flight: Option<InFlight>,
    scratch: Vec<u8>,
    stats: SchedulerStats,
}

impl DiscStreamScheduler {
    pub fn new(segment_sectors: u32) -> Self {
        let seg = segment_sectors.clamp(1, DISC_STREAM_SEGMENT_SECTORS);
        Self {
            segment_sectors: seg,
            max_music_streak: 4,
            consecutive_music: 0,
            music: None,
            jobs: [None; DISC_STREAM_QUEUE],
            job_head: 0,
            job_len: 0,
            next_job_id: 1,
            in_flight: None,
            scratch: vec![0u8; (seg as usize) * SECTOR_SIZE],
            stats: SchedulerStats::default(),
        }
    }

    /// Attaches (or replaces) the background music stream extent.
    #[allow(clippy::too_many_arguments)]
    pub fn attach_stream(
        &mut self,
        start_sector: u32,
        total_sectors: u32,
        looping: bool,
        reserve_frames: u32,
        capacity_frames: u32,
        frames_per_sector: u32,
        on_data: fn(&[u8]) -> u32,
    ) -> Result<(), AudioError> {
        if total_sectors == 0 || capacity_frames == 0 {
            return Err(AudioError::InvalidArgument);
        }
        self.music = Some(MusicStreamSlot {
            start_sector,
            total_sectors,
            cursor_sector: 0,
            looping,
            buffered_frames: 0,
            reserve_frames: reserve_frames.min(capacity_frames),
            capacity_frames,
            frames_per_sector,
            on_data,
        });
        Ok(())
    }

    pub fn detach_stream(&mut self) {
        self.music = None;
    }

    /// Updates the music stream's known ring fill level (e.g., after audio consumption).
    pub fn set_stream_buffered_frames(&mut self, frames: u32) {
        if let Some(ref mut m) = self.music {
            m.buffered_frames = frames.min(m.capacity_frames);
        }
    }

    /// Sets how many consecutive music segments may run before yielding to a waiting data job.
    pub fn set_max_music_streak(&mut self, max_streak: u32) {
        self.max_music_streak = max_streak.max(1);
    }

    /// Enqueues a background file/data read job. Returns the assigned job ID.
    pub fn enqueue_data_read(
        &mut self,
        start_sector: u32,
        total_sectors: u32,
        on_data: fn(u32, u32, &[u8]),
    ) -> Result<u32, AudioError> {
        if total_sectors == 0 {
            return Err(AudioError::InvalidArgument);
        }
        if self.job_len >= DISC_STREAM_QUEUE {
            return Err(AudioError::QueueFull);
        }
        let slot = (self.job_head + self.job_len) % DISC_STREAM_QUEUE;
        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.wrapping_add(1).max(1);
        self.jobs[slot] = Some(DataJob {
            id,
            start_sector,
            total_sectors,
            sectors_done: 0,
            on_data,
        });
        self.job_len += 1;
        Ok(id)
    }

    fn music_wants_read(&self) -> bool {
        match self.music {
            Some(m) => {
                let has_more = m.looping || m.cursor_sector < m.total_sectors;
                let headroom = m.capacity_frames.saturating_sub(m.buffered_frames);
                let min_need = m.frames_per_sector.max(1);
                has_more && headroom >= min_need
            }
            None => false,
        }
    }

    fn music_urgent(&self) -> bool {
        match self.music {
            Some(m) => {
                let has_more = m.looping || m.cursor_sector < m.total_sectors;
                has_more && m.buffered_frames < m.reserve_frames
            }
            None => false,
        }
    }

    fn pop_front_job(&mut self) {
        if self.job_len > 0 {
            self.jobs[self.job_head] = None;
            self.job_head = (self.job_head + 1) % DISC_STREAM_QUEUE;
            self.job_len -= 1;
        }
    }

    /// Services any in-flight read and starts the next segment according to priority policy.
    pub fn service(&mut self, source: &mut dyn SectorSource) -> SchedulerStats {
        // 1. Poll active segment if one is in flight.
        if let Some(active) = self.in_flight {
            let max_bytes = (active.sectors as usize) * SECTOR_SIZE;
            match source.read_sector_poll(&mut self.scratch[..max_bytes]) {
                PollStatus::Pending => {
                    self.sync_stats();
                    return self.stats;
                }
                PollStatus::Error => {
                    self.stats.errors = self.stats.errors.saturating_add(1);
                    self.in_flight = None;
                    if let InFlightKind::Data(_) = active.kind {
                        self.pop_front_job();
                    }
                }
                PollStatus::Ready(bytes_read) => {
                    let secs_read = (bytes_read / SECTOR_SIZE) as u32;
                    let valid_bytes = bytes_read.min(max_bytes);
                    self.in_flight = None;
                    match active.kind {
                        InFlightKind::Music => {
                            if let Some(ref mut m) = self.music {
                                let added = (m.on_data)(&self.scratch[..valid_bytes]);
                                m.buffered_frames =
                                    m.buffered_frames.saturating_add(added).min(m.capacity_frames);
                                m.cursor_sector += secs_read;
                                if m.cursor_sector >= m.total_sectors {
                                    if m.looping {
                                        m.cursor_sector %= m.total_sectors;
                                    } else {
                                        m.cursor_sector = m.total_sectors;
                                    }
                                }
                                self.stats.music_sectors =
                                    self.stats.music_sectors.saturating_add(secs_read);
                            }
                            self.consecutive_music = self.consecutive_music.saturating_add(1);
                        }
                        InFlightKind::Data(slot) => {
                            let mut finished = false;
                            if let Some(ref mut job) = self.jobs[slot] {
                                (job.on_data)(job.id, job.sectors_done, &self.scratch[..valid_bytes]);
                                job.sectors_done = job.sectors_done.saturating_add(secs_read);
                                self.stats.data_sectors =
                                    self.stats.data_sectors.saturating_add(secs_read);
                                if job.sectors_done >= job.total_sectors {
                                    finished = true;
                                }
                            }
                            if finished {
                                self.pop_front_job();
                                self.stats.completed_jobs =
                                    self.stats.completed_jobs.saturating_add(1);
                            }
                            self.consecutive_music = 0;
                        }
                    }
                }
            }
        }

        // 2. Schedule next segment if idle.
        if self.in_flight.is_none() {
            let has_data = self.job_len > 0;
            let want_music = self.music_wants_read();
            let urgent_music = self.music_urgent();
            let yield_to_data = has_data && self.consecutive_music >= self.max_music_streak;

            let pick_music = if !has_data {
                want_music
            } else if yield_to_data {
                false
            } else {
                urgent_music
            };

            if pick_music {
                if let Some(m) = self.music {
                    let rem = m.total_sectors.saturating_sub(m.cursor_sector);
                    let count = rem.min(self.segment_sectors).max(1);
                    let start = m.start_sector + m.cursor_sector;
                    if start < source.sector_count()
                        && source.read_sector_start(start, count).is_ok()
                    {
                        self.in_flight = Some(InFlight {
                            kind: InFlightKind::Music,
                            sectors: count,
                        });
                    } else {
                        self.stats.errors = self.stats.errors.saturating_add(1);
                    }
                }
            } else if has_data {
                let slot = self.job_head;
                if let Some(job) = self.jobs[slot] {
                    let rem = job.total_sectors.saturating_sub(job.sectors_done);
                    let count = rem.min(self.segment_sectors);
                    let start = job.start_sector + job.sectors_done;
                    if count > 0
                        && start < source.sector_count()
                        && source.read_sector_start(start, count).is_ok()
                    {
                        self.in_flight = Some(InFlight {
                            kind: InFlightKind::Data(slot),
                            sectors: count,
                        });
                    } else {
                        self.stats.errors = self.stats.errors.saturating_add(1);
                        self.pop_front_job();
                    }
                }
            }
        }

        self.sync_stats();
        self.stats
    }

    fn sync_stats(&mut self) {
        self.stats.in_flight = self.in_flight.is_some();
        self.stats.music_attached = self.music.is_some();
        self.stats.data_queued = self.job_len;
    }

    pub fn stats(&self) -> SchedulerStats {
        self.stats
    }
}

/// Supported encoded music stream formats.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MusicFormat {
    Pcm8,
    Pcm16Be,
    ImaAdpcm,
    CriAdx,
}

/// Playback lifecycle state of [`MusicPlayer`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MusicState {
    Stopped,
    Playing,
    Paused,
}

/// Runtime telemetry for [`MusicPlayer`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct MusicStats {
    pub frames_decoded: u64,
    pub frames_read: u64,
    pub loops: u32,
    pub underruns: u32,
    pub decode_errors: u32,
    pub buffered_frames: usize,
}

/// Streaming music player decoding into caller-owned planar `i16` ring buffers.
pub struct MusicPlayer<'ring, 'src> {
    ring_l: &'ring mut [i16],
    ring_r: Option<&'ring mut [i16]>,
    ring_cap: usize,
    read_pos: usize,
    write_pos: usize,
    buffered: usize,
    format: MusicFormat,
    channels: u8,
    sample_rate: u32,
    source: &'src [u8],
    data_start: usize,
    cursor: usize,
    looping: bool,
    state: MusicState,
    ima: ImaAdpcmDecoder,
    adx: Option<AdxDecoder>,
    stats: MusicStats,
}

impl<'ring, 'src> MusicPlayer<'ring, 'src> {
    /// Creates a new player backed by caller-owned ring buffers.
    pub fn new(ring_l: &'ring mut [i16], ring_r: Option<&'ring mut [i16]>) -> Self {
        let cap = match ring_r.as_deref() {
            Some(r) => ring_l.len().min(r.len()),
            None => ring_l.len(),
        };
        Self {
            ring_l,
            ring_r,
            ring_cap: cap,
            read_pos: 0,
            write_pos: 0,
            buffered: 0,
            format: MusicFormat::Pcm16Be,
            channels: 1,
            sample_rate: 22_050,
            source: &[],
            data_start: 0,
            cursor: 0,
            looping: false,
            state: MusicState::Stopped,
            ima: ImaAdpcmDecoder::new(),
            adx: None,
            stats: MusicStats::default(),
        }
    }

    /// Configures the player with an encoded source slice and resets ring cursors.
    ///
    /// For `MusicFormat::CriAdx`, accepts either a standard `.adx` file (`0x80 0x00 ... "(c)CRI"`)
    /// or `celsowm/libsaturn`'s raw 4-byte BE `(c0, c1)` coefficient header + frames payload.
    pub fn open(
        &mut self,
        format: MusicFormat,
        channels: u8,
        sample_rate: u32,
        data: &'src [u8],
    ) -> Result<(), AudioError> {
        if channels != 1 && channels != 2 {
            return Err(AudioError::InvalidFormat);
        }
        if channels == 2 && self.ring_r.is_none() {
            return Err(AudioError::BufferTooSmall);
        }
        if sample_rate == 0 {
            return Err(AudioError::InvalidArgument);
        }
        let min_ring = match format {
            MusicFormat::ImaAdpcm => IMA_BLOCK_FRAMES,
            MusicFormat::CriAdx => ADX_BLOCK_FRAMES,
            MusicFormat::Pcm8 | MusicFormat::Pcm16Be => 1,
        };
        if self.ring_cap < min_ring {
            return Err(AudioError::BufferTooSmall);
        }

        let (data_start, adx_dec, eff_channels, eff_rate) = match format {
            MusicFormat::CriAdx => {
                if data.len() >= 20 && data[0] == 0x80 && data[1] == 0x00 {
                    let hdr = AdxHeader::parse(data)?;
                    if hdr.channels == 2 && self.ring_r.is_none() {
                        return Err(AudioError::BufferTooSmall);
                    }
                    (hdr.data_offset, Some(AdxDecoder::from_header(&hdr)?), hdr.channels, hdr.sample_rate)
                } else {
                    (ADX_COEFF_BYTES, Some(AdxDecoder::from_raw_header(data, channels)?), channels, sample_rate)
                }
            }
            _ => (0, None, channels, sample_rate),
        };

        self.format = format;
        self.channels = eff_channels;
        self.sample_rate = eff_rate;
        self.source = data;
        self.data_start = data_start;
        self.cursor = data_start;
        self.adx = adx_dec;
        self.read_pos = 0;
        self.write_pos = 0;
        self.buffered = 0;
        self.state = MusicState::Stopped;
        self.stats = MusicStats::default();
        Ok(())
    }

    pub fn set_looping(&mut self, looping: bool) {
        self.looping = looping;
    }

    pub fn play(&mut self) {
        if !self.source.is_empty() {
            self.state = MusicState::Playing;
        }
    }

    pub fn pause(&mut self) {
        if self.state == MusicState::Playing {
            self.state = MusicState::Paused;
        }
    }

    pub fn resume(&mut self) {
        if self.state == MusicState::Paused {
            self.state = MusicState::Playing;
        }
    }

    pub fn stop(&mut self) {
        self.state = MusicState::Stopped;
        self.cursor = self.data_start;
        self.read_pos = 0;
        self.write_pos = 0;
        self.buffered = 0;
        self.stats.buffered_frames = 0;
        if let Some(ref mut adx) = self.adx {
            adx.reset_history();
        }
    }

    /// Seeks to the nearest encoded block boundary covering `target_frame`.
    pub fn seek(&mut self, target_frame: usize) -> Result<(), AudioError> {
        let ch = self.channels as usize;
        let byte_off = match self.format {
            MusicFormat::Pcm8 => target_frame.checked_mul(ch),
            MusicFormat::Pcm16Be => target_frame.checked_mul(ch * 2),
            MusicFormat::ImaAdpcm => (target_frame / IMA_BLOCK_FRAMES)
                .checked_mul(ima_block_bytes(self.channels)),
            MusicFormat::CriAdx => (target_frame / ADX_BLOCK_FRAMES)
                .checked_mul(adx_block_bytes(self.channels)),
        }
        .ok_or(AudioError::InvalidArgument)?;

        let new_pos = self.data_start.checked_add(byte_off).ok_or(AudioError::InvalidArgument)?;
        if new_pos > self.source.len() {
            return Err(AudioError::InvalidArgument);
        }
        self.cursor = new_pos;
        self.read_pos = 0;
        self.write_pos = 0;
        self.buffered = 0;
        self.stats.buffered_frames = 0;
        if let Some(ref mut adx) = self.adx {
            adx.reset_history();
        }
        Ok(())
    }

    #[inline]
    pub const fn is_playing(&self) -> bool {
        matches!(self.state, MusicState::Playing)
    }

    #[inline]
    pub const fn state(&self) -> MusicState {
        self.state
    }

    #[inline]
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[inline]
    pub const fn channels(&self) -> u8 {
        self.channels
    }

    #[inline]
    pub fn stats(&self) -> MusicStats {
        let mut s = self.stats;
        s.buffered_frames = self.buffered;
        s
    }

    #[inline(always)]
    fn push_sample(&mut self, left: i16, right: i16) {
        self.ring_l[self.write_pos] = left;
        if let Some(ref mut r) = self.ring_r {
            r[self.write_pos] = right;
        }
        self.write_pos += 1;
        if self.write_pos >= self.ring_cap {
            self.write_pos = 0;
        }
        self.buffered += 1;
    }

    fn handle_end_of_source(&mut self) -> bool {
        if self.looping && self.data_start < self.source.len() {
            self.cursor = self.data_start;
            self.stats.loops = self.stats.loops.saturating_add(1);
            if let Some(ref mut adx) = self.adx {
                adx.reset_history();
            }
            true
        } else {
            self.state = MusicState::Stopped;
            false
        }
    }

    /// Decodes from the configured source until the ring buffer is full or playback ends.
    ///
    /// Returns the number of frames decoded during this call.
    pub fn update(&mut self) -> usize {
        if self.state != MusicState::Playing {
            return 0;
        }
        let mut produced = 0usize;
        let ch = self.channels as usize;

        loop {
            let free = self.ring_cap.saturating_sub(self.buffered);
            if free == 0 {
                break;
            }

            match self.format {
                MusicFormat::Pcm8 => {
                    if self.cursor + ch > self.source.len() {
                        if !self.handle_end_of_source() {
                            break;
                        }
                        continue;
                    }
                    let l = ((self.source[self.cursor] as i8) as i16) << 8;
                    let r = if ch == 2 {
                        ((self.source[self.cursor + 1] as i8) as i16) << 8
                    } else {
                        l
                    };
                    self.cursor += ch;
                    self.push_sample(l, r);
                    produced += 1;
                }
                MusicFormat::Pcm16Be => {
                    let stride = ch * 2;
                    if self.cursor + stride > self.source.len() {
                        if !self.handle_end_of_source() {
                            break;
                        }
                        continue;
                    }
                    let l = i16::from_be_bytes([self.source[self.cursor], self.source[self.cursor + 1]]);
                    let r = if ch == 2 {
                        i16::from_be_bytes([self.source[self.cursor + 2], self.source[self.cursor + 3]])
                    } else {
                        l
                    };
                    self.cursor += stride;
                    self.push_sample(l, r);
                    produced += 1;
                }
                MusicFormat::ImaAdpcm => {
                    if free < IMA_BLOCK_FRAMES {
                        break;
                    }
                    let block_len = ima_block_bytes(self.channels);
                    if self.cursor + block_len > self.source.len() {
                        if !self.handle_end_of_source() {
                            break;
                        }
                        continue;
                    }
                    let mut left_blk = [0i16; IMA_BLOCK_FRAMES];
                    let mut right_blk = [0i16; IMA_BLOCK_FRAMES];
                    let res = if ch == 2 {
                        self.ima.decode_block(
                            &self.source[self.cursor..self.cursor + block_len],
                            2,
                            &mut left_blk,
                            Some(&mut right_blk),
                        )
                    } else {
                        self.ima.decode_block(
                            &self.source[self.cursor..self.cursor + block_len],
                            1,
                            &mut left_blk,
                            None,
                        )
                    };
                    match res {
                        Ok(n) => {
                            self.cursor += block_len;
                            for i in 0..n {
                                let rs = if ch == 2 { right_blk[i] } else { left_blk[i] };
                                self.push_sample(left_blk[i], rs);
                            }
                            produced += n;
                        }
                        Err(_) => {
                            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
                            self.state = MusicState::Stopped;
                            break;
                        }
                    }
                }
                MusicFormat::CriAdx => {
                    if free < ADX_BLOCK_FRAMES {
                        break;
                    }
                    let block_len = adx_block_bytes(self.channels);
                    if self.cursor + block_len > self.source.len() {
                        if !self.handle_end_of_source() {
                            break;
                        }
                        continue;
                    }
                    let mut left_blk = [0i16; ADX_BLOCK_FRAMES];
                    let mut right_blk = [0i16; ADX_BLOCK_FRAMES];
                    let res = match self.adx {
                        Some(ref mut adx) => {
                            let frame = &self.source[self.cursor..self.cursor + block_len];
                            if ch == 2 {
                                adx.decode_block_to(frame, &mut left_blk, Some(&mut right_blk))
                            } else {
                                adx.decode_block_to(frame, &mut left_blk, None)
                            }
                        }
                        None => Err(AudioError::InvalidHeader),
                    };
                    match res {
                        Ok(n) => {
                            self.cursor += block_len;
                            for i in 0..n {
                                let rs = if ch == 2 { right_blk[i] } else { left_blk[i] };
                                self.push_sample(left_blk[i], rs);
                            }
                            produced += n;
                        }
                        Err(AudioError::EndOfStream) => {
                            if !self.handle_end_of_source() {
                                break;
                            }
                        }
                        Err(_) => {
                            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
                            self.state = MusicState::Stopped;
                            break;
                        }
                    }
                }
            }
        }

        self.stats.frames_decoded = self.stats.frames_decoded.saturating_add(produced as u64);
        self.stats.buffered_frames = self.buffered;
        produced
    }

    /// Consumes decoded PCM samples from the ring buffer into caller output slices.
    pub fn read_pcm(
        &mut self,
        out_left: &mut [i16],
        mut out_right: Option<&mut [i16]>,
    ) -> usize {
        let want = match out_right.as_deref() {
            Some(r) => out_left.len().min(r.len()),
            None => out_left.len(),
        };
        let take = want.min(self.buffered);
        if take < want && self.state == MusicState::Playing {
            self.stats.underruns = self.stats.underruns.saturating_add(1);
        }
        for i in 0..take {
            out_left[i] = self.ring_l[self.read_pos];
            if let Some(ref mut r) = out_right {
                r[i] = match self.ring_r.as_deref() {
                    Some(rr) => rr[self.read_pos],
                    None => self.ring_l[self.read_pos],
                };
            }
            self.read_pos += 1;
            if self.read_pos >= self.ring_cap {
                self.read_pos = 0;
            }
        }
        self.buffered -= take;
        self.stats.frames_read = self.stats.frames_read.saturating_add(take as u64);
        self.stats.buffered_frames = self.buffered;
        take
    }
}

/// Converts a playback sample rate (`Hz`) to an SCSP `OCT | FNS` pitch word relative to `44_100 Hz`.
#[cfg(feature = "saturn")]
pub const fn sample_rate_to_scsp_pitch(sample_rate: u32) -> u16 {
    if sample_rate == 0 {
        return 0;
    }
    let mut oct: i32 = 0;
    let mut base: u64 = 44_100;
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

/// Saturn CD-Block backed [`SectorSource`] wrapping `yaul::cd::read_sectors_async_*`.
#[cfg(feature = "saturn")]
pub struct SaturnCdSource {
    base_fad: u32,
    total_sectors: u32,
    active: Option<yaul::cd::AsyncReadState>,
}

#[cfg(feature = "saturn")]
impl SaturnCdSource {
    pub const fn new(base_fad: u32, total_sectors: u32) -> Self {
        Self {
            base_fad,
            total_sectors,
            active: None,
        }
    }
}

#[cfg(feature = "saturn")]
impl SectorSource for SaturnCdSource {
    fn sector_count(&self) -> u32 {
        self.total_sectors
    }

    fn read_sector_start(&mut self, start_sector: u32, count: u32) -> Result<(), AudioError> {
        if self.active.is_some() {
            return Err(AudioError::IoError);
        }
        if count == 0 || start_sector.saturating_add(count) > self.total_sectors {
            return Err(AudioError::InvalidArgument);
        }
        let fad = self.base_fad.checked_add(start_sector).ok_or(AudioError::InvalidArgument)?;
        let st = yaul::cd::read_sectors_async_start(fad, count).map_err(|_| AudioError::IoError)?;
        self.active = Some(st);
        Ok(())
    }

    fn read_sector_poll(&mut self, dst: &mut [u8]) -> PollStatus {
        let Some(ref mut st) = self.active else {
            return PollStatus::Error;
        };
        match yaul::cd::read_sectors_async_poll(st, dst) {
            Ok(0) => {
                if !st.active {
                    self.active = None;
                    PollStatus::Ready(0)
                } else {
                    PollStatus::Pending
                }
            }
            Ok(n) => {
                if !st.active {
                    self.active = None;
                }
                PollStatus::Ready(n)
            }
            Err(_) => {
                let _ = yaul::cd::read_sectors_async_stop(st);
                self.active = None;
                PollStatus::Error
            }
        }
    }

    fn abort(&mut self) {
        if let Some(ref mut st) = self.active {
            let _ = yaul::cd::read_sectors_async_stop(st);
        }
        self.active = None;
    }
}

/// Uploads decoded S16 PCM buffers directly to SCSP Sound RAM and keys on playback.
///
/// # Warning
/// Do **not** call while the M68EC000 sound driver (`yaul::scsp::m68k`) is active;
/// this helper writes slot registers and Sound RAM directly from the SH-2.
#[cfg(feature = "saturn")]
pub fn upload_pcm_to_scsp(
    slot_l: u8,
    slot_r: Option<u8>,
    ram_offset: usize,
    sample_rate: u32,
    pcm_l: &[i16],
    pcm_r: Option<&[i16]>,
) -> Result<(), AudioError> {
    if slot_l >= yaul::scsp::SLOT_COUNT || pcm_l.is_empty() {
        return Err(AudioError::InvalidArgument);
    }
    let start_l = ram_offset & !1;
    let bytes_l = pcm_l.len().checked_mul(2).ok_or(AudioError::BufferTooSmall)?;
    let end_l = start_l.checked_add(bytes_l).ok_or(AudioError::BufferTooSmall)?;
    if end_l > yaul::scsp::SOUND_RAM_SIZE {
        return Err(AudioError::BufferTooSmall);
    }
    if pcm_l.len() > u16::MAX as usize {
        return Err(AudioError::InvalidArgument);
    }

    let pitch = sample_rate_to_scsp_pitch(sample_rate);
    yaul::scsp::ram_write_i16(start_l, pcm_l);

    let configure_slot = |slot: u8, sa: usize, len: usize, pan: u16| {
        yaul::scsp::slot_word_set(slot, 1, (sa & 0xFFFF) as u16);
        yaul::scsp::slot_word_set(slot, 2, 0x0000);
        yaul::scsp::slot_word_set(slot, 3, len as u16);
        yaul::scsp::slot_word_set(slot, 4, 0x001F); // AR = 31
        yaul::scsp::slot_word_set(slot, 5, 0x3C1F); // KRS = 15, RR = 31
        yaul::scsp::slot_word_set(slot, 6, 0x0000); // TL = 0
        yaul::scsp::slot_word_set(slot, 7, 0x0000);
        yaul::scsp::slot_word_set(slot, 8, pitch);
        yaul::scsp::slot_word_set(slot, 9, 0x0000);
        yaul::scsp::slot_word_set(slot, 10, 0x0000);
        yaul::scsp::slot_word_set(slot, 11, 0xE000 | ((pan & 0x1F) << 8));
        yaul::scsp::slot_word_set(slot, 0, 0x0020 | (((sa >> 16) & 0x0F) as u16)); // 16-bit forward loop
        yaul::scsp::slot_kyonb_set(slot, true);
    };

    if let (Some(sr), Some(r_pcm)) = (slot_r, pcm_r) {
        if sr >= yaul::scsp::SLOT_COUNT || r_pcm.is_empty() || r_pcm.len() > u16::MAX as usize {
            return Err(AudioError::InvalidArgument);
        }
        let start_r = (end_l + 1) & !1;
        let bytes_r = r_pcm.len().checked_mul(2).ok_or(AudioError::BufferTooSmall)?;
        let end_r = start_r.checked_add(bytes_r).ok_or(AudioError::BufferTooSmall)?;
        if end_r > yaul::scsp::SOUND_RAM_SIZE {
            return Err(AudioError::BufferTooSmall);
        }
        yaul::scsp::ram_write_i16(start_r, r_pcm);
        configure_slot(slot_l, start_l, pcm_l.len(), 0x0F); // hard left
        configure_slot(sr, start_r, r_pcm.len(), 0x1F); // hard right
    } else {
        configure_slot(slot_l, start_l, pcm_l.len(), 0x00); // center
    }

    yaul::scsp::kyonex();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ima_block_sizes_match_libsaturn() {
        assert_eq!(IMA_BLOCK_FRAMES, 1024);
        assert_eq!(ima_block_bytes(1), 516);
        assert_eq!(ima_block_bytes(2), 1032);
    }

    #[test]
    fn ima_roundtrip_mono_and_stereo() {
        let dec = ImaAdpcmDecoder::new();
        let mut left = [0i16; IMA_BLOCK_FRAMES];
        let mut right = [0i16; IMA_BLOCK_FRAMES];
        for i in 0..IMA_BLOCK_FRAMES {
            // Triangle-ish wave without floats.
            let phase = (i as i32 * 4) % 256;
            let tri = if phase < 128 { phase - 64 } else { 192 - phase };
            left[i] = (tri * 200) as i16;
            right[i] = (-tri * 150) as i16;
        }

        // Mono (starting at step index 32 for 800/sample slew triangle wave)
        let mut enc_m = [0u8; IMA_MAX_BLOCK_BYTES];
        let mut idx_m = [32u8, 32u8];
        let n_m = dec.encode_block(1, &left, None, &mut idx_m, &mut enc_m).unwrap();
        assert_eq!(n_m, 516);
        let mut out_m = [0i16; IMA_BLOCK_FRAMES];
        assert_eq!(dec.decode_block(&enc_m[..n_m], 1, &mut out_m, None).unwrap(), IMA_BLOCK_FRAMES);
        assert_eq!(out_m[0], left[0]);
        let max_err_m = left.iter().zip(out_m.iter()).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap();
        assert!(max_err_m < 900, "mono max error too high: {max_err_m}");

        // Stereo + planar S16BE parity
        let mut enc_s = [0u8; IMA_MAX_BLOCK_BYTES];
        let mut idx_s = [32u8, 32u8];
        let n_s = dec.encode_block(2, &left, Some(&right), &mut idx_s, &mut enc_s).unwrap();
        assert_eq!(n_s, 1032);
        let mut out_l = [0i16; IMA_BLOCK_FRAMES];
        let mut out_r = [0i16; IMA_BLOCK_FRAMES];
        assert_eq!(
            dec.decode_block(&enc_s[..n_s], 2, &mut out_l, Some(&mut out_r)).unwrap(),
            IMA_BLOCK_FRAMES
        );
        assert_eq!(out_l[0], left[0]);
        assert_eq!(out_r[0], right[0]);
        let max_err_l = left.iter().zip(out_l.iter()).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap();
        let max_err_r = right.iter().zip(out_r.iter()).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap();
        assert!(max_err_l < 900 && max_err_r < 900, "stereo max err: L={max_err_l}, R={max_err_r}");

        let mut be = [0u8; IMA_CHANNEL_BYTES * 2];
        assert_eq!(dec.decode_block_s16be(&enc_s[..n_s], 2, &mut be).unwrap(), IMA_BLOCK_FRAMES);
        assert_eq!(i16::from_be_bytes([be[0], be[1]]), out_l[0]);
        assert_eq!(i16::from_be_bytes([be[IMA_CHANNEL_BYTES], be[IMA_CHANNEL_BYTES + 1]]), out_r[0]);

        // Reject invalid step index
        enc_m[2] = 89;
        assert_eq!(dec.decode_block(&enc_m[..n_m], 1, &mut out_m, None), Err(AudioError::InvalidStepIndex));
    }

    fn build_test_adx_header(channels: u8, sample_rate: u32, highpass: u16, total_samples: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 0x24];
        let copyright_off = 0x20u16; // data starts at 0x24
        buf[0] = 0x80;
        buf[1] = 0x00;
        buf[2..4].copy_from_slice(&copyright_off.to_be_bytes());
        buf[4] = 3; // ADX encoding
        buf[5] = 18; // frame bytes
        buf[6] = 4; // bit depth
        buf[7] = channels;
        buf[8..12].copy_from_slice(&sample_rate.to_be_bytes());
        buf[12..16].copy_from_slice(&total_samples.to_be_bytes());
        buf[16..18].copy_from_slice(&highpass.to_be_bytes());
        buf[18] = 3; // version
        buf[19] = 0; // flags
        buf[(copyright_off as usize) - 2..(copyright_off as usize) + 4].copy_from_slice(b"(c)CRI");
        buf
    }

    #[test]
    fn adx_floor_div_and_coeffs() {
        assert_eq!(floor_div_4096(0), 0);
        assert_eq!(floor_div_4096(4095), 0);
        assert_eq!(floor_div_4096(4096), 1);
        assert_eq!(floor_div_4096(-1), -1);
        assert_eq!(floor_div_4096(-4096), -1);
        assert_eq!(floor_div_4096(-4097), -2);
        assert_eq!(floor_div_4096(i32::MIN), -524_288);

        let (c0, c1) = adx_compute_coeffs(500, 22_050);
        assert!((c0 - 6569).abs() <= 2, "unexpected c0={c0}");
        assert!((c1 + 2634).abs() <= 2, "unexpected c1={c1}");
    }

    #[test]
    fn adx_header_decode_eof_and_loop_reset() {
        let mut file = build_test_adx_header(2, 22_050, 500, 64);
        let hdr = AdxHeader::parse(&file).unwrap();
        assert_eq!(hdr.data_offset, 0x24);
        assert_eq!(hdr.channels, 2);
        assert_eq!(hdr.sample_rate, 22_050);

        // Append one stereo block (36 bytes) with non-zero nibbles.
        let mut frame = [0u8; 36];
        frame[0..2].copy_from_slice(&200u16.to_be_bytes());
        frame[2..18].fill(0x3D); // +3, -3 alternating nibbles
        frame[18..20].copy_from_slice(&150u16.to_be_bytes());
        frame[20..36].fill(0x2E); // +2, -2 alternating nibbles
        file.extend_from_slice(&frame);

        let mut dec = AdxDecoder::from_header(&hdr).unwrap();
        let mut l1 = [0i16; ADX_BLOCK_FRAMES];
        let mut r1 = [0i16; ADX_BLOCK_FRAMES];
        assert_eq!(dec.decode_block_to(&frame, &mut l1, Some(&mut r1)).unwrap(), ADX_BLOCK_FRAMES);
        assert!(l1.iter().any(|&s| s != 0));
        assert!(r1.iter().any(|&s| s != 0));

        // Second decode differs because history carries across blocks.
        let mut l2 = [0i16; ADX_BLOCK_FRAMES];
        let mut r2 = [0i16; ADX_BLOCK_FRAMES];
        assert_eq!(dec.decode_block_to(&frame, &mut l2, Some(&mut r2)).unwrap(), ADX_BLOCK_FRAMES);
        assert_ne!(l1, l2);

        // Reset history reproduces identical first block.
        dec.reset_history();
        let mut l3 = [0i16; ADX_BLOCK_FRAMES];
        let mut r3 = [0i16; ADX_BLOCK_FRAMES];
        assert_eq!(dec.decode_block_to(&frame, &mut l3, Some(&mut r3)).unwrap(), ADX_BLOCK_FRAMES);
        assert_eq!(l1, l3);
        assert_eq!(r1, r3);

        // EOF marker detection (0x8000 scale).
        let mut eof = [0u8; 36];
        eof[0] = 0x80;
        eof[1] = 0x00;
        assert_eq!(dec.decode_block_to(&eof, &mut l3, Some(&mut r3)), Err(AudioError::EndOfStream));
    }

    struct MockSectorSource {
        total: u32,
        cur_start: u32,
        cur_count: u32,
        pending_ticks: u32,
    }

    impl SectorSource for MockSectorSource {
        fn sector_count(&self) -> u32 {
            self.total
        }
        fn read_sector_start(&mut self, start_sector: u32, count: u32) -> Result<(), AudioError> {
            self.cur_start = start_sector;
            self.cur_count = count;
            self.pending_ticks = 1;
            Ok(())
        }
        fn read_sector_poll(&mut self, dst: &mut [u8]) -> PollStatus {
            if self.pending_ticks > 0 {
                self.pending_ticks -= 1;
                return PollStatus::Pending;
            }
            let n = ((self.cur_count as usize) * SECTOR_SIZE).min(dst.len());
            for (i, b) in dst[..n].iter_mut().enumerate() {
                *b = ((self.cur_start as usize + i / SECTOR_SIZE) & 0xFF) as u8;
            }
            PollStatus::Ready(n)
        }
    }

    fn music_sink(data: &[u8]) -> u32 {
        (data.len() / 2) as u32
    }

    fn data_sink(_id: u32, _off: u32, _data: &[u8]) {}

    #[test]
    fn disc_scheduler_interleaves_without_starvation() {
        let mut src = MockSectorSource {
            total: 200,
            cur_start: 0,
            cur_count: 0,
            pending_ticks: 0,
        };
        let mut sched = DiscStreamScheduler::new(4);
        sched.set_max_music_streak(2);
        sched
            .attach_stream(0, 64, true, 16_384, 32_768, 1024, music_sink)
            .unwrap();
        sched.enqueue_data_read(100, 8, data_sink).unwrap();

        for _ in 0..40 {
            // Keep music perpetually hungry to verify anti-starvation yields to data job.
            sched.set_stream_buffered_frames(0);
            sched.service(&mut src);
        }
        let st = sched.stats();
        assert!(st.music_sectors >= 8, "music did not advance: {st:?}");
        assert_eq!(st.data_sectors, 8, "data job starved: {st:?}");
        assert_eq!(st.completed_jobs, 1);
        assert_eq!(st.errors, 0);
    }

    #[test]
    fn music_player_lifecycle_loop_and_adx() {
        let mut file = build_test_adx_header(1, 22_050, 500, 64);
        let mut frame = [0u8; 18];
        frame[0..2].copy_from_slice(&128u16.to_be_bytes());
        frame[2..18].fill(0x4C);
        file.extend_from_slice(&frame);
        let mut eof = [0u8; 18];
        eof[0] = 0x80;
        eof[1] = 0x00;
        file.extend_from_slice(&eof);

        let mut ring_l = [0i16; 128];
        let mut player = MusicPlayer::new(&mut ring_l, None);
        player.open(MusicFormat::CriAdx, 1, 22_050, &file).unwrap();
        player.set_looping(true);
        player.play();
        assert!(player.is_playing());

        let produced = player.update();
        assert_eq!(produced, 128);
        assert!(player.stats().loops >= 3);

        let mut out = [0i16; 64];
        assert_eq!(player.read_pcm(&mut out, None), 64);
        assert!(out.iter().any(|&s| s != 0));

        player.pause();
        assert_eq!(player.state(), MusicState::Paused);
        assert_eq!(player.update(), 0);
        player.resume();
        assert!(player.is_playing());
        player.stop();
        assert_eq!(player.state(), MusicState::Stopped);
        assert_eq!(player.stats().buffered_frames, 0);
    }
}
