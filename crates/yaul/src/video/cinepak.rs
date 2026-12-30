//! Pure `#![no_std]` Rust Cinepak (`cvid`) video decoder outputting Sega Saturn `RGB1555`.
//!
//! Pre-converts each strip's YUV codebook entries directly into packed opaque `RGB1555`
//! pixels (`0x8000 | (B << 10) | (G << 5) | R`) so block reconstruction requires zero
//! per-pixel color conversion.

extern crate alloc;

use alloc::boxed::Box;

/// Maximum number of horizontal strips retained per frame.
pub const MAX_STRIPS: usize = 4;
const CODEBOOK_SIZE: usize = 256;

/// Errors returned when decoding a Cinepak frame.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CinepakError {
    Truncated,
    InvalidHeader,
    InvalidStrip,
}

#[derive(Copy, Clone, Default)]
struct V4Entry {
    // Big-endian packed pairs: top = (p0 << 16) | p1, bot = (p2 << 16) | p3
    top: u32,
    bot: u32,
}

#[derive(Copy, Clone, Default)]
struct V1Entry {
    // Doubled 2x2-ready pairs for 4x4 expansion: each u32 holds [p, p]
    tl: u32,
    tr: u32,
    bl: u32,
    br: u32,
}

#[derive(Copy, Clone)]
struct StripCodebook {
    v4: [V4Entry; CODEBOOK_SIZE],
    v1: [V1Entry; CODEBOOK_SIZE],
}

impl Default for StripCodebook {
    fn default() -> Self {
        Self {
            v4: [V4Entry::default(); CODEBOOK_SIZE],
            v1: [V1Entry::default(); CODEBOOK_SIZE],
        }
    }
}

/// Stateful Cinepak decoder retaining up to [`MAX_STRIPS`] RGB1555 codebooks.
pub struct CinepakDecoder {
    strips: [StripCodebook; MAX_STRIPS],
}

impl CinepakDecoder {
    /// Allocates a zeroed decoder on the heap (avoids putting ~24 KiB on SH-2 stack).
    pub fn new_boxed() -> Box<Self> {
        let mut b = Box::new(Self {
            strips: [StripCodebook::default(); MAX_STRIPS],
        });
        b.reset();
        b
    }

    /// Clears all strip codebooks.
    pub fn reset(&mut self) {
        let black = V4Entry {
            top: 0x8000_8000,
            bot: 0x8000_8000,
        };
        let black_v1 = V1Entry {
            tl: 0x8000_8000,
            tr: 0x8000_8000,
            bl: 0x8000_8000,
            br: 0x8000_8000,
        };
        for s in &mut self.strips {
            s.v4 = [black; CODEBOOK_SIZE];
            s.v1 = [black_v1; CODEBOOK_SIZE];
        }
    }

    /// Decodes one raw Cinepak frame packet into `dst` (row stride `dst_stride` in `u16` pixels).
    ///
    /// Interframes (`0x3100`) skip unchanged 4x4 blocks, so callers must pass a persistent
    /// canvas holding the previous decoded frame.
    pub fn decode_frame(
        &mut self,
        data: &[u8],
        dst: &mut [u16],
        dst_width: usize,
        dst_height: usize,
        dst_stride: usize,
    ) -> Result<(), CinepakError> {
        if data.len() < 10 {
            return Err(CinepakError::Truncated);
        }

        let frame_flags = data[0];
        let coded_len = ((data[1] as usize) << 16) | ((data[2] as usize) << 8) | (data[3] as usize);
        let num_strips = be16(data, 8) as usize;

        if coded_len < 10 {
            return Err(CinepakError::InvalidHeader);
        }
        let frame_end = coded_len.min(data.len());
        let strips_to_decode = num_strips.min(MAX_STRIPS);

        let mut off = 10usize;
        let mut prev_y1 = 0usize;

        for strip_idx in 0..strips_to_decode {
            if off + 12 > frame_end {
                return Err(CinepakError::Truncated);
            }

            if strip_idx > 0 && (frame_flags & 1) == 0 {
                self.strips[strip_idx] = self.strips[strip_idx - 1];
            }

            let strip_id = be16(data, off);
            let strip_size = be16(data, off + 2) as usize;
            let mut y0 = be16(data, off + 4) as usize;
            let x0 = be16(data, off + 6) as usize;
            let mut y1 = be16(data, off + 8) as usize;
            let x1 = be16(data, off + 10) as usize;

            if strip_size < 12 || off + strip_size > frame_end {
                return Err(CinepakError::InvalidStrip);
            }
            if strip_id != 0x1000 && strip_id != 0x1100 {
                off += strip_size;
                continue;
            }

            if strip_idx > 0 && y0 < prev_y1 {
                y0 = y0.saturating_add(prev_y1);
                y1 = y1.saturating_add(prev_y1);
            }
            prev_y1 = y1;

            let rect_x0 = x0.min(dst_width);
            let rect_x1 = x1.min(dst_width);
            let rect_y0 = y0.min(dst_height);
            let rect_y1 = y1.min(dst_height);

            let cb = &mut self.strips[strip_idx];
            let strip_end = off + strip_size;
            let mut coff = off + 12;

            while coff + 4 <= strip_end {
                let chunk_id = be16(data, coff);
                let chunk_size = be16(data, coff + 2) as usize;
                if chunk_size < 4 || coff + chunk_size > strip_end {
                    break;
                }
                let payload = &data[coff + 4..coff + chunk_size];

                match chunk_id {
                    0x2000 => load_v4_color_full(&mut cb.v4, payload),
                    0x2100 => load_v4_color_selective(&mut cb.v4, payload),
                    0x2200 => load_v1_color_full(&mut cb.v1, payload),
                    0x2300 => load_v1_color_selective(&mut cb.v1, payload),
                    0x2400 => load_v4_gray_full(&mut cb.v4, payload),
                    0x2500 => load_v4_gray_selective(&mut cb.v4, payload),
                    0x2600 => load_v1_gray_full(&mut cb.v1, payload),
                    0x2700 => load_v1_gray_selective(&mut cb.v1, payload),
                    0x3000 => decode_intra_vectors(
                        cb, payload, dst, dst_stride, rect_x0, rect_y0, rect_x1, rect_y1,
                    ),
                    0x3100 => decode_inter_vectors(
                        cb, payload, dst, dst_stride, rect_x0, rect_y0, rect_x1, rect_y1,
                    ),
                    0x3200 => decode_all_v1_vectors(
                        cb, payload, dst, dst_stride, rect_x0, rect_y0, rect_x1, rect_y1,
                    ),
                    _ => {}
                }

                coff += chunk_size;
            }

            off += strip_size;
        }

        Ok(())
    }
}

#[inline(always)]
fn be16(buf: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

#[inline(always)]
fn be32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline(always)]
fn clamp_u8(v: i32) -> u8 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u8
    }
}

/// Converts Cinepak YUV (unsigned `y`, signed `u`, `v`) to opaque Saturn `RGB1555`.
///
/// Matches FFmpeg's integer Cinepak YUV->RGB equations.
#[inline(always)]
fn yuv_to_rgb1555(y: u8, u_raw: u8, v_raw: u8) -> u16 {
    let yi = y as i32;
    let u = u_raw as i8 as i32;
    let v = v_raw as i8 as i32;

    let r = clamp_u8(yi + (v << 1));
    let g = clamp_u8(yi - (u >> 1) - v);
    let b = clamp_u8(yi + (u << 1));

    0x8000 | (((b >> 3) as u16) << 10) | (((g >> 3) as u16) << 5) | ((r >> 3) as u16)
}

#[inline(always)]
fn pack_v4(y0: u8, y1: u8, y2: u8, y3: u8, u: u8, v: u8) -> V4Entry {
    let p0 = yuv_to_rgb1555(y0, u, v) as u32;
    let p1 = yuv_to_rgb1555(y1, u, v) as u32;
    let p2 = yuv_to_rgb1555(y2, u, v) as u32;
    let p3 = yuv_to_rgb1555(y3, u, v) as u32;
    V4Entry {
        top: (p0 << 16) | p1,
        bot: (p2 << 16) | p3,
    }
}

#[inline(always)]
fn pack_v1(y0: u8, y1: u8, y2: u8, y3: u8, u: u8, v: u8) -> V1Entry {
    let p0 = yuv_to_rgb1555(y0, u, v) as u32;
    let p1 = yuv_to_rgb1555(y1, u, v) as u32;
    let p2 = yuv_to_rgb1555(y2, u, v) as u32;
    let p3 = yuv_to_rgb1555(y3, u, v) as u32;
    V1Entry {
        tl: (p0 << 16) | p0,
        tr: (p1 << 16) | p1,
        bl: (p2 << 16) | p2,
        br: (p3 << 16) | p3,
    }
}

fn load_v4_color_full(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 6).min(CODEBOOK_SIZE);
    let mut off = 0usize;
    for slot in &mut table[..count] {
        *slot = pack_v4(
            payload[off],
            payload[off + 1],
            payload[off + 2],
            payload[off + 3],
            payload[off + 4],
            payload[off + 5],
        );
        off += 6;
    }
}

fn load_v4_color_selective(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= payload.len() {
        let mut mask = be32(payload, off);
        off += 4;
        for _ in 0..32 {
            if idx >= CODEBOOK_SIZE {
                break;
            }
            if (mask & 0x8000_0000) != 0 {
                if off + 6 > payload.len() {
                    return;
                }
                table[idx] = pack_v4(
                    payload[off],
                    payload[off + 1],
                    payload[off + 2],
                    payload[off + 3],
                    payload[off + 4],
                    payload[off + 5],
                );
                off += 6;
            }
            mask <<= 1;
            idx += 1;
        }
    }
}

fn load_v1_color_full(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 6).min(CODEBOOK_SIZE);
    let mut off = 0usize;
    for slot in &mut table[..count] {
        *slot = pack_v1(
            payload[off],
            payload[off + 1],
            payload[off + 2],
            payload[off + 3],
            payload[off + 4],
            payload[off + 5],
        );
        off += 6;
    }
}

fn load_v1_color_selective(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= payload.len() {
        let mut mask = be32(payload, off);
        off += 4;
        for _ in 0..32 {
            if idx >= CODEBOOK_SIZE {
                break;
            }
            if (mask & 0x8000_0000) != 0 {
                if off + 6 > payload.len() {
                    return;
                }
                table[idx] = pack_v1(
                    payload[off],
                    payload[off + 1],
                    payload[off + 2],
                    payload[off + 3],
                    payload[off + 4],
                    payload[off + 5],
                );
                off += 6;
            }
            mask <<= 1;
            idx += 1;
        }
    }
}

fn load_v4_gray_full(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 4).min(CODEBOOK_SIZE);
    let mut off = 0usize;
    for slot in &mut table[..count] {
        *slot = pack_v4(
            payload[off],
            payload[off + 1],
            payload[off + 2],
            payload[off + 3],
            0,
            0,
        );
        off += 4;
    }
}

fn load_v4_gray_selective(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= payload.len() {
        let mut mask = be32(payload, off);
        off += 4;
        for _ in 0..32 {
            if idx >= CODEBOOK_SIZE {
                break;
            }
            if (mask & 0x8000_0000) != 0 {
                if off + 4 > payload.len() {
                    return;
                }
                table[idx] = pack_v4(
                    payload[off],
                    payload[off + 1],
                    payload[off + 2],
                    payload[off + 3],
                    0,
                    0,
                );
                off += 4;
            }
            mask <<= 1;
            idx += 1;
        }
    }
}

fn load_v1_gray_full(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 4).min(CODEBOOK_SIZE);
    let mut off = 0usize;
    for slot in &mut table[..count] {
        *slot = pack_v1(
            payload[off],
            payload[off + 1],
            payload[off + 2],
            payload[off + 3],
            0,
            0,
        );
        off += 4;
    }
}

fn load_v1_gray_selective(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= payload.len() {
        let mut mask = be32(payload, off);
        off += 4;
        for _ in 0..32 {
            if idx >= CODEBOOK_SIZE {
                break;
            }
            if (mask & 0x8000_0000) != 0 {
                if off + 4 > payload.len() {
                    return;
                }
                table[idx] = pack_v1(
                    payload[off],
                    payload[off + 1],
                    payload[off + 2],
                    payload[off + 3],
                    0,
                    0,
                );
                off += 4;
            }
            mask <<= 1;
            idx += 1;
        }
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    off: usize,
    bits: u32,
    rem: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            off: 0,
            bits: 0,
            rem: 0,
        }
    }

    #[inline(always)]
    fn next_bit(&mut self) -> Option<u32> {
        if self.rem == 0 {
            if self.off + 4 > self.data.len() {
                return None;
            }
            self.bits = be32(self.data, self.off);
            self.off += 4;
            self.rem = 32;
        }
        let bit = self.bits >> 31;
        self.bits <<= 1;
        self.rem -= 1;
        Some(bit)
    }

    #[inline(always)]
    fn next_u8(&mut self) -> Option<u8> {
        if self.off >= self.data.len() {
            return None;
        }
        let b = self.data[self.off];
        self.off += 1;
        Some(b)
    }
}

#[inline(always)]
fn write_pair(dst: &mut [u16], idx: usize, packed: u32) {
    #[cfg(target_endian = "big")]
    unsafe {
        let ptr = dst.as_mut_ptr().add(idx) as *mut u32;
        ptr.write(packed);
    }
    #[cfg(target_endian = "little")]
    {
        dst[idx] = (packed >> 16) as u16;
        dst[idx + 1] = packed as u16;
    }
}

#[inline(always)]
fn write_2x2(dst: &mut [u16], stride: usize, x: usize, y: usize, e: V4Entry) {
    let r0 = y * stride + x;
    let r1 = r0 + stride;
    write_pair(dst, r0, e.top);
    write_pair(dst, r1, e.bot);
}

#[inline(always)]
fn write_2x2_clipped(
    dst: &mut [u16],
    stride: usize,
    x: usize,
    y: usize,
    x1: usize,
    y1: usize,
    e: V4Entry,
) {
    let p = [
        (e.top >> 16) as u16,
        e.top as u16,
        (e.bot >> 16) as u16,
        e.bot as u16,
    ];
    if y < y1 {
        let r0 = y * stride + x;
        if x < x1 {
            dst[r0] = p[0];
        }
        if x + 1 < x1 {
            dst[r0 + 1] = p[1];
        }
    }
    if y + 1 < y1 {
        let r1 = (y + 1) * stride + x;
        if x < x1 {
            dst[r1] = p[2];
        }
        if x + 1 < x1 {
            dst[r1 + 1] = p[3];
        }
    }
}

#[inline(always)]
fn draw_v4_block(
    cb: &StripCodebook,
    dst: &mut [u16],
    stride: usize,
    x: usize,
    y: usize,
    x1: usize,
    y1: usize,
    i0: u8,
    i1: u8,
    i2: u8,
    i3: u8,
) {
    if x + 4 <= x1 && y + 4 <= y1 && (x & 1) == 0 && ((dst.as_ptr() as usize) & 3) == 0 && (stride & 1) == 0 {
        let r0 = y * stride + x;
        let r1 = r0 + stride;
        let r2 = r1 + stride;
        let r3 = r2 + stride;
        let e0 = cb.v4[i0 as usize];
        let e1 = cb.v4[i1 as usize];
        let e2 = cb.v4[i2 as usize];
        let e3 = cb.v4[i3 as usize];
        write_pair(dst, r0, e0.top);
        write_pair(dst, r0 + 2, e1.top);
        write_pair(dst, r1, e0.bot);
        write_pair(dst, r1 + 2, e1.bot);
        write_pair(dst, r2, e2.top);
        write_pair(dst, r2 + 2, e3.top);
        write_pair(dst, r3, e2.bot);
        write_pair(dst, r3 + 2, e3.bot);
    } else if x + 4 <= x1 && y + 4 <= y1 {
        write_2x2(dst, stride, x, y, cb.v4[i0 as usize]);
        write_2x2(dst, stride, x + 2, y, cb.v4[i1 as usize]);
        write_2x2(dst, stride, x, y + 2, cb.v4[i2 as usize]);
        write_2x2(dst, stride, x + 2, y + 2, cb.v4[i3 as usize]);
    } else {
        write_2x2_clipped(dst, stride, x, y, x1, y1, cb.v4[i0 as usize]);
        write_2x2_clipped(dst, stride, x + 2, y, x1, y1, cb.v4[i1 as usize]);
        write_2x2_clipped(dst, stride, x, y + 2, x1, y1, cb.v4[i2 as usize]);
        write_2x2_clipped(dst, stride, x + 2, y + 2, x1, y1, cb.v4[i3 as usize]);
    }
}

#[inline(always)]
fn draw_v1_block(
    cb: &StripCodebook,
    dst: &mut [u16],
    stride: usize,
    x: usize,
    y: usize,
    x1: usize,
    y1: usize,
    idx: u8,
) {
    let e = cb.v1[idx as usize];
    if x + 4 <= x1 && y + 4 <= y1 && (x & 1) == 0 && ((dst.as_ptr() as usize) & 3) == 0 && (stride & 1) == 0 {
        let r0 = y * stride + x;
        let r1 = r0 + stride;
        let r2 = r1 + stride;
        let r3 = r2 + stride;
        write_pair(dst, r0, e.tl);
        write_pair(dst, r0 + 2, e.tr);
        write_pair(dst, r1, e.tl);
        write_pair(dst, r1 + 2, e.tr);
        write_pair(dst, r2, e.bl);
        write_pair(dst, r2 + 2, e.br);
        write_pair(dst, r3, e.bl);
        write_pair(dst, r3 + 2, e.br);
    } else {
        write_2x2_clipped(dst, stride, x, y, x1, y1, V4Entry { top: e.tl, bot: e.tl });
        write_2x2_clipped(dst, stride, x + 2, y, x1, y1, V4Entry { top: e.tr, bot: e.tr });
        write_2x2_clipped(dst, stride, x, y + 2, x1, y1, V4Entry { top: e.bl, bot: e.bl });
        write_2x2_clipped(dst, stride, x + 2, y + 2, x1, y1, V4Entry { top: e.br, bot: e.br });
    }
}

#[inline(always)]
fn write_pair_ptr(dst_ptr: *mut u16, idx: usize, packed: u32) {
    #[cfg(target_endian = "big")]
    unsafe {
        (dst_ptr.add(idx) as *mut u32).write(packed);
    }
    #[cfg(target_endian = "little")]
    unsafe {
        dst_ptr.add(idx).write((packed >> 16) as u16);
        dst_ptr.add(idx + 1).write(packed as u16);
    }
}

#[inline(always)]
unsafe fn draw_v4_fast(
    cb: &StripCodebook,
    dst_ptr: *mut u16,
    stride: usize,
    r0: usize,
    i0: u8,
    i1: u8,
    i2: u8,
    i3: u8,
) {
    unsafe {
        let e0 = cb.v4.get_unchecked(i0 as usize);
        let e1 = cb.v4.get_unchecked(i1 as usize);
        let e2 = cb.v4.get_unchecked(i2 as usize);
        let e3 = cb.v4.get_unchecked(i3 as usize);
        let r1 = r0 + stride;
        let r2 = r1 + stride;
        let r3 = r2 + stride;
        write_pair_ptr(dst_ptr, r0, e0.top);
        write_pair_ptr(dst_ptr, r0 + 2, e1.top);
        write_pair_ptr(dst_ptr, r1, e0.bot);
        write_pair_ptr(dst_ptr, r1 + 2, e1.bot);
        write_pair_ptr(dst_ptr, r2, e2.top);
        write_pair_ptr(dst_ptr, r2 + 2, e3.top);
        write_pair_ptr(dst_ptr, r3, e2.bot);
        write_pair_ptr(dst_ptr, r3 + 2, e3.bot);
    }
}

#[inline(always)]
unsafe fn draw_v1_fast(cb: &StripCodebook, dst_ptr: *mut u16, stride: usize, r0: usize, idx: u8) {
    unsafe {
        let e = cb.v1.get_unchecked(idx as usize);
        let r1 = r0 + stride;
        let r2 = r1 + stride;
        let r3 = r2 + stride;
        write_pair_ptr(dst_ptr, r0, e.tl);
        write_pair_ptr(dst_ptr, r0 + 2, e.tr);
        write_pair_ptr(dst_ptr, r1, e.tl);
        write_pair_ptr(dst_ptr, r1 + 2, e.tr);
        write_pair_ptr(dst_ptr, r2, e.bl);
        write_pair_ptr(dst_ptr, r2 + 2, e.br);
        write_pair_ptr(dst_ptr, r3, e.bl);
        write_pair_ptr(dst_ptr, r3 + 2, e.br);
    }
}

#[inline(always)]
fn can_use_fast_4x4(
    dst: &[u16],
    stride: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    x0 <= x1
        && y0 <= y1
        && (x0 & 1) == 0
        && ((x1 - x0) & 3) == 0
        && ((y1 - y0) & 3) == 0
        && (stride & 1) == 0
        && ((dst.as_ptr() as usize) & 3) == 0
        && (y1 == 0 || (y1 - 1).checked_mul(stride).and_then(|r| r.checked_add(x1)).is_some_and(|end| end <= dst.len()))
}

fn decode_intra_vectors(
    cb: &StripCodebook,
    payload: &[u8],
    dst: &mut [u16],
    stride: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) {
    let mut br = BitReader::new(payload);
    if can_use_fast_4x4(dst, stride, x0, y0, x1, y1) {
        let dst_ptr = dst.as_mut_ptr();
        let row_step = stride * 4;
        let mut row_base = y0 * stride;
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let Some(bit) = br.next_bit() else { return };
                if bit != 0 {
                    let (Some(i0), Some(i1), Some(i2), Some(i3)) =
                        (br.next_u8(), br.next_u8(), br.next_u8(), br.next_u8())
                    else {
                        return;
                    };
                    unsafe { draw_v4_fast(cb, dst_ptr, stride, row_base + x, i0, i1, i2, i3) };
                } else {
                    let Some(idx) = br.next_u8() else { return };
                    unsafe { draw_v1_fast(cb, dst_ptr, stride, row_base + x, idx) };
                }
                x += 4;
            }
            row_base += row_step;
            y += 4;
        }
        return;
    }

    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let Some(bit) = br.next_bit() else { return };
            if bit != 0 {
                let (Some(i0), Some(i1), Some(i2), Some(i3)) =
                    (br.next_u8(), br.next_u8(), br.next_u8(), br.next_u8())
                else {
                    return;
                };
                draw_v4_block(cb, dst, stride, x, y, x1, y1, i0, i1, i2, i3);
            } else {
                let Some(idx) = br.next_u8() else { return };
                draw_v1_block(cb, dst, stride, x, y, x1, y1, idx);
            }
            x += 4;
        }
        y += 4;
    }
}

fn decode_inter_vectors(
    cb: &StripCodebook,
    payload: &[u8],
    dst: &mut [u16],
    stride: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) {
    let mut br = BitReader::new(payload);
    if can_use_fast_4x4(dst, stride, x0, y0, x1, y1) {
        let dst_ptr = dst.as_mut_ptr();
        let row_step = stride * 4;
        let mut row_base = y0 * stride;
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                let Some(b1) = br.next_bit() else { return };
                if b1 != 0 {
                    let Some(b2) = br.next_bit() else { return };
                    if b2 != 0 {
                        let (Some(i0), Some(i1), Some(i2), Some(i3)) =
                            (br.next_u8(), br.next_u8(), br.next_u8(), br.next_u8())
                        else {
                            return;
                        };
                        unsafe { draw_v4_fast(cb, dst_ptr, stride, row_base + x, i0, i1, i2, i3) };
                    } else {
                        let Some(idx) = br.next_u8() else { return };
                        unsafe { draw_v1_fast(cb, dst_ptr, stride, row_base + x, idx) };
                    }
                }
                x += 4;
            }
            row_base += row_step;
            y += 4;
        }
        return;
    }

    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let Some(b1) = br.next_bit() else { return };
            if b1 != 0 {
                let Some(b2) = br.next_bit() else { return };
                if b2 != 0 {
                    let (Some(i0), Some(i1), Some(i2), Some(i3)) =
                        (br.next_u8(), br.next_u8(), br.next_u8(), br.next_u8())
                    else {
                        return;
                    };
                    draw_v4_block(cb, dst, stride, x, y, x1, y1, i0, i1, i2, i3);
                } else {
                    let Some(idx) = br.next_u8() else { return };
                    draw_v1_block(cb, dst, stride, x, y, x1, y1, idx);
                }
            }
            x += 4;
        }
        y += 4;
    }
}

fn decode_all_v1_vectors(
    cb: &StripCodebook,
    payload: &[u8],
    dst: &mut [u16],
    stride: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) {
    let mut off = 0usize;
    if can_use_fast_4x4(dst, stride, x0, y0, x1, y1) {
        let dst_ptr = dst.as_mut_ptr();
        let row_step = stride * 4;
        let mut row_base = y0 * stride;
        let mut y = y0;
        while y < y1 {
            let mut x = x0;
            while x < x1 {
                if off >= payload.len() {
                    return;
                }
                unsafe { draw_v1_fast(cb, dst_ptr, stride, row_base + x, *payload.get_unchecked(off)) };
                off += 1;
                x += 4;
            }
            row_base += row_step;
            y += 4;
        }
        return;
    }

    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            if off >= payload.len() {
                return;
            }
            draw_v1_block(cb, dst, stride, x, y, x1, y1, payload[off]);
            off += 1;
            x += 4;
        }
        y += 4;
    }
}
