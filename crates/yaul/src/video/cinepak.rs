//! Pure `#![no_std]` Rust Cinepak (`cvid`) video decoder outputting Sega Saturn `RGB1555`.
//!
//! Pre-converts each strip's YUV codebook entries directly into packed opaque `RGB1555`
//! pixels (`0x8000 | (B << 10) | (G << 5) | R`) via a compile-time `CLAMP5` LUT so block
//! reconstruction requires zero per-pixel color conversion.

extern crate alloc;

use alloc::boxed::Box;

/// Maximum number of horizontal strips retained per frame.
pub const MAX_STRIPS: usize = 4;
const CODEBOOK_SIZE: usize = 256;

/// Compile-time YUV->5-bit clamp LUT indexed by `v + 256` (`v in [-256, 511]`):
/// `0` if `v <= 0`, `31` if `v >= 255`, else `(v >> 3) as u8`.
static CLAMP5: [u8; 768] = {
    let mut lut = [0u8; 768];
    let mut i = 0usize;
    while i < 768 {
        let v = (i as i32) - 256;
        lut[i] = if v <= 0 {
            0
        } else if v >= 255 {
            31
        } else {
            (v >> 3) as u8
        };
        i += 1;
    }
    lut
};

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

/// Converts Cinepak luma `y` with precomputed chroma LUT offsets into opaque Saturn `RGB1555`.
///
/// Bit-exact with FFmpeg's integer Cinepak YUV->RGB equations.
/// `y in [0, 255]`, `r_off/b_off in [0, 510]`, `g_off in [66, 448]`, so all LUT indices
/// stay strictly within `[0, 765] < CLAMP5.len()`.
#[inline(always)]
unsafe fn yuv_lut_rgb1555(y: u8, r_off: i32, g_off: i32, b_off: i32) -> u32 {
    let yi = y as i32;
    unsafe {
        let b = *CLAMP5.get_unchecked((yi + b_off) as usize) as u32;
        let g = *CLAMP5.get_unchecked((yi + g_off) as usize) as u32;
        let r = *CLAMP5.get_unchecked((yi + r_off) as usize) as u32;
        0x8000 | (b << 10) | (g << 5) | r
    }
}

#[inline(always)]
fn pack_v4(y0: u8, y1: u8, y2: u8, y3: u8, u_raw: u8, v_raw: u8) -> V4Entry {
    let u = u_raw as i8 as i32;
    let v = v_raw as i8 as i32;
    let r_off = 256 + (v << 1);
    let g_off = 256 - (u >> 1) - v;
    let b_off = 256 + (u << 1);
    unsafe {
        let p0 = yuv_lut_rgb1555(y0, r_off, g_off, b_off);
        let p1 = yuv_lut_rgb1555(y1, r_off, g_off, b_off);
        let p2 = yuv_lut_rgb1555(y2, r_off, g_off, b_off);
        let p3 = yuv_lut_rgb1555(y3, r_off, g_off, b_off);
        V4Entry {
            top: (p0 << 16) | p1,
            bot: (p2 << 16) | p3,
        }
    }
}

#[inline(always)]
fn pack_v1(y0: u8, y1: u8, y2: u8, y3: u8, u_raw: u8, v_raw: u8) -> V1Entry {
    let u = u_raw as i8 as i32;
    let v = v_raw as i8 as i32;
    let r_off = 256 + (v << 1);
    let g_off = 256 - (u >> 1) - v;
    let b_off = 256 + (u << 1);
    unsafe {
        let p0 = yuv_lut_rgb1555(y0, r_off, g_off, b_off);
        let p1 = yuv_lut_rgb1555(y1, r_off, g_off, b_off);
        let p2 = yuv_lut_rgb1555(y2, r_off, g_off, b_off);
        let p3 = yuv_lut_rgb1555(y3, r_off, g_off, b_off);
        V1Entry {
            tl: (p0 << 16) | p0,
            tr: (p1 << 16) | p1,
            bl: (p2 << 16) | p2,
            br: (p3 << 16) | p3,
        }
    }
}

fn load_v4_color_full(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 6).min(CODEBOOK_SIZE);
    let mut p = payload.as_ptr();
    for i in 0..count {
        unsafe {
            *table.get_unchecked_mut(i) =
                pack_v4(*p, *p.add(1), *p.add(2), *p.add(3), *p.add(4), *p.add(5));
            p = p.add(6);
        }
    }
}

fn load_v4_color_selective(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let len = payload.len();
    let base = payload.as_ptr();
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= len {
        let mut mask = be32(payload, off);
        off += 4;
        if mask == 0 {
            idx += 32;
            continue;
        }
        let end_idx = (idx + 32).min(CODEBOOK_SIZE);
        let mut bit_idx = idx;
        while mask != 0 && bit_idx < end_idx {
            if (mask as i32) < 0 {
                if off + 6 > len {
                    return;
                }
                unsafe {
                    let p = base.add(off);
                    *table.get_unchecked_mut(bit_idx) =
                        pack_v4(*p, *p.add(1), *p.add(2), *p.add(3), *p.add(4), *p.add(5));
                }
                off += 6;
            }
            mask <<= 1;
            bit_idx += 1;
        }
        idx += 32;
    }
}

fn load_v1_color_full(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 6).min(CODEBOOK_SIZE);
    let mut p = payload.as_ptr();
    for i in 0..count {
        unsafe {
            *table.get_unchecked_mut(i) =
                pack_v1(*p, *p.add(1), *p.add(2), *p.add(3), *p.add(4), *p.add(5));
            p = p.add(6);
        }
    }
}

fn load_v1_color_selective(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let len = payload.len();
    let base = payload.as_ptr();
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= len {
        let mut mask = be32(payload, off);
        off += 4;
        if mask == 0 {
            idx += 32;
            continue;
        }
        let end_idx = (idx + 32).min(CODEBOOK_SIZE);
        let mut bit_idx = idx;
        while mask != 0 && bit_idx < end_idx {
            if (mask as i32) < 0 {
                if off + 6 > len {
                    return;
                }
                unsafe {
                    let p = base.add(off);
                    *table.get_unchecked_mut(bit_idx) =
                        pack_v1(*p, *p.add(1), *p.add(2), *p.add(3), *p.add(4), *p.add(5));
                }
                off += 6;
            }
            mask <<= 1;
            bit_idx += 1;
        }
        idx += 32;
    }
}

fn load_v4_gray_full(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 4).min(CODEBOOK_SIZE);
    let mut p = payload.as_ptr();
    for i in 0..count {
        unsafe {
            *table.get_unchecked_mut(i) = pack_v4(*p, *p.add(1), *p.add(2), *p.add(3), 0, 0);
            p = p.add(4);
        }
    }
}

fn load_v4_gray_selective(table: &mut [V4Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let len = payload.len();
    let base = payload.as_ptr();
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= len {
        let mut mask = be32(payload, off);
        off += 4;
        if mask == 0 {
            idx += 32;
            continue;
        }
        let end_idx = (idx + 32).min(CODEBOOK_SIZE);
        let mut bit_idx = idx;
        while mask != 0 && bit_idx < end_idx {
            if (mask as i32) < 0 {
                if off + 4 > len {
                    return;
                }
                unsafe {
                    let p = base.add(off);
                    *table.get_unchecked_mut(bit_idx) =
                        pack_v4(*p, *p.add(1), *p.add(2), *p.add(3), 0, 0);
                }
                off += 4;
            }
            mask <<= 1;
            bit_idx += 1;
        }
        idx += 32;
    }
}

fn load_v1_gray_full(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let count = (payload.len() / 4).min(CODEBOOK_SIZE);
    let mut p = payload.as_ptr();
    for i in 0..count {
        unsafe {
            *table.get_unchecked_mut(i) = pack_v1(*p, *p.add(1), *p.add(2), *p.add(3), 0, 0);
            p = p.add(4);
        }
    }
}

fn load_v1_gray_selective(table: &mut [V1Entry; CODEBOOK_SIZE], payload: &[u8]) {
    let len = payload.len();
    let base = payload.as_ptr();
    let mut off = 0usize;
    let mut idx = 0usize;
    while idx < CODEBOOK_SIZE && off + 4 <= len {
        let mut mask = be32(payload, off);
        off += 4;
        if mask == 0 {
            idx += 32;
            continue;
        }
        let end_idx = (idx + 32).min(CODEBOOK_SIZE);
        let mut bit_idx = idx;
        while mask != 0 && bit_idx < end_idx {
            if (mask as i32) < 0 {
                if off + 4 > len {
                    return;
                }
                unsafe {
                    let p = base.add(off);
                    *table.get_unchecked_mut(bit_idx) =
                        pack_v1(*p, *p.add(1), *p.add(2), *p.add(3), 0, 0);
                }
                off += 4;
            }
            mask <<= 1;
            bit_idx += 1;
        }
        idx += 32;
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
unsafe fn read_be32_ptr(ptr: *const u8) -> u32 {
    #[cfg(target_endian = "big")]
    {
        if ((ptr as usize) & 3) == 0 {
            return unsafe { ptr.cast::<u32>().read() };
        }
    }
    unsafe {
        ((*ptr as u32) << 24)
            | ((*ptr.add(1) as u32) << 16)
            | ((*ptr.add(2) as u32) << 8)
            | (*ptr.add(3) as u32)
    }
}

#[inline(always)]
unsafe fn write_u32_pair(row_ptr: *mut u32, u32_off: usize, packed: u32) {
    #[cfg(target_endian = "big")]
    unsafe {
        row_ptr.add(u32_off).write(packed);
    }
    #[cfg(target_endian = "little")]
    unsafe {
        let p = row_ptr.add(u32_off) as *mut u16;
        p.write((packed >> 16) as u16);
        p.add(1).write(packed as u16);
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
    if x + 4 <= x1
        && y + 4 <= y1
        && (x & 1) == 0
        && ((dst.as_ptr() as usize) & 3) == 0
        && (stride & 1) == 0
    {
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
    if x + 4 <= x1
        && y + 4 <= y1
        && (x & 1) == 0
        && ((dst.as_ptr() as usize) & 3) == 0
        && (stride & 1) == 0
    {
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
unsafe fn draw_v4_row_ptr(
    cb: &StripCodebook,
    row_ptr: *mut u32,
    s1: usize,
    s2: usize,
    s3: usize,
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
        write_u32_pair(row_ptr, 0, e0.top);
        write_u32_pair(row_ptr, 1, e1.top);
        write_u32_pair(row_ptr, s1, e0.bot);
        write_u32_pair(row_ptr, s1 + 1, e1.bot);
        write_u32_pair(row_ptr, s2, e2.top);
        write_u32_pair(row_ptr, s2 + 1, e3.top);
        write_u32_pair(row_ptr, s3, e2.bot);
        write_u32_pair(row_ptr, s3 + 1, e3.bot);
    }
}

#[inline(always)]
unsafe fn draw_v1_row_ptr(
    cb: &StripCodebook,
    row_ptr: *mut u32,
    s1: usize,
    s2: usize,
    s3: usize,
    idx: u8,
) {
    unsafe {
        let e = cb.v1.get_unchecked(idx as usize);
        write_u32_pair(row_ptr, 0, e.tl);
        write_u32_pair(row_ptr, 1, e.tr);
        write_u32_pair(row_ptr, s1, e.tl);
        write_u32_pair(row_ptr, s1 + 1, e.tr);
        write_u32_pair(row_ptr, s2, e.bl);
        write_u32_pair(row_ptr, s2 + 1, e.br);
        write_u32_pair(row_ptr, s3, e.bl);
        write_u32_pair(row_ptr, s3 + 1, e.br);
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
        && (y1 == 0
            || (y1 - 1)
                .checked_mul(stride)
                .and_then(|r| r.checked_add(x1))
                .is_some_and(|end| end <= dst.len()))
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
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    if can_use_fast_4x4(dst, stride, x0, y0, x1, y1) {
        let mut ptr = payload.as_ptr();
        let end = unsafe { ptr.add(payload.len()) };
        let mut bits = 0u32;
        let mut rem = 0u32;

        let s1 = stride >> 1;
        let s2 = stride;
        let s3 = s1 + s2;
        let blocks_x = (x1 - x0) >> 2;
        let blocks_y = (y1 - y0) >> 2;
        let row_advance = (stride << 1) - ((x1 - x0) >> 1);
        let mut row_ptr =
            unsafe { (dst.as_mut_ptr() as *mut u32).add((y0 * stride + x0) >> 1) };

        for _ in 0..blocks_y {
            for _ in 0..blocks_x {
                if rem == 0 {
                    if (end as usize) - (ptr as usize) < 4 {
                        return;
                    }
                    bits = unsafe { read_be32_ptr(ptr) };
                    ptr = unsafe { ptr.add(4) };
                    rem = 32;
                }
                let is_v4 = (bits as i32) < 0;
                bits <<= 1;
                rem -= 1;

                if is_v4 {
                    if (end as usize) - (ptr as usize) < 4 {
                        return;
                    }
                    unsafe {
                        let i0 = *ptr;
                        let i1 = *ptr.add(1);
                        let i2 = *ptr.add(2);
                        let i3 = *ptr.add(3);
                        ptr = ptr.add(4);
                        draw_v4_row_ptr(cb, row_ptr, s1, s2, s3, i0, i1, i2, i3);
                    }
                } else {
                    if ptr >= end {
                        return;
                    }
                    unsafe {
                        let idx = *ptr;
                        ptr = ptr.add(1);
                        draw_v1_row_ptr(cb, row_ptr, s1, s2, s3, idx);
                    }
                }
                row_ptr = unsafe { row_ptr.add(2) };
            }
            row_ptr = unsafe { row_ptr.add(row_advance) };
        }
        return;
    }

    let mut br = BitReader::new(payload);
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
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    if can_use_fast_4x4(dst, stride, x0, y0, x1, y1) {
        let mut ptr = payload.as_ptr();
        let end = unsafe { ptr.add(payload.len()) };
        let mut bits = 0u32;
        let mut rem = 0u32;

        let s1 = stride >> 1;
        let s2 = stride;
        let s3 = s1 + s2;
        let blocks_x = (x1 - x0) >> 2;
        let blocks_y = (y1 - y0) >> 2;
        let row_advance = (stride << 1) - ((x1 - x0) >> 1);
        let mut row_ptr =
            unsafe { (dst.as_mut_ptr() as *mut u32).add((y0 * stride + x0) >> 1) };

        for _ in 0..blocks_y {
            for _ in 0..blocks_x {
                if rem == 0 {
                    if (end as usize) - (ptr as usize) < 4 {
                        return;
                    }
                    bits = unsafe { read_be32_ptr(ptr) };
                    ptr = unsafe { ptr.add(4) };
                    rem = 32;
                }
                let coded = (bits as i32) < 0;
                bits <<= 1;
                rem -= 1;

                if coded {
                    if rem == 0 {
                        if (end as usize) - (ptr as usize) < 4 {
                            return;
                        }
                        bits = unsafe { read_be32_ptr(ptr) };
                        ptr = unsafe { ptr.add(4) };
                        rem = 32;
                    }
                    let is_v4 = (bits as i32) < 0;
                    bits <<= 1;
                    rem -= 1;

                    if is_v4 {
                        if (end as usize) - (ptr as usize) < 4 {
                            return;
                        }
                        unsafe {
                            let i0 = *ptr;
                            let i1 = *ptr.add(1);
                            let i2 = *ptr.add(2);
                            let i3 = *ptr.add(3);
                            ptr = ptr.add(4);
                            draw_v4_row_ptr(cb, row_ptr, s1, s2, s3, i0, i1, i2, i3);
                        }
                    } else {
                        if ptr >= end {
                            return;
                        }
                        unsafe {
                            let idx = *ptr;
                            ptr = ptr.add(1);
                            draw_v1_row_ptr(cb, row_ptr, s1, s2, s3, idx);
                        }
                    }
                }
                row_ptr = unsafe { row_ptr.add(2) };
            }
            row_ptr = unsafe { row_ptr.add(row_advance) };
        }
        return;
    }

    let mut br = BitReader::new(payload);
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
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    if can_use_fast_4x4(dst, stride, x0, y0, x1, y1) {
        let mut ptr = payload.as_ptr();
        let end = unsafe { ptr.add(payload.len()) };

        let s1 = stride >> 1;
        let s2 = stride;
        let s3 = s1 + s2;
        let blocks_x = (x1 - x0) >> 2;
        let blocks_y = (y1 - y0) >> 2;
        let row_advance = (stride << 1) - ((x1 - x0) >> 1);
        let mut row_ptr =
            unsafe { (dst.as_mut_ptr() as *mut u32).add((y0 * stride + x0) >> 1) };

        for _ in 0..blocks_y {
            for _ in 0..blocks_x {
                if ptr >= end {
                    return;
                }
                unsafe {
                    let idx = *ptr;
                    ptr = ptr.add(1);
                    draw_v1_row_ptr(cb, row_ptr, s1, s2, s3, idx);
                    row_ptr = row_ptr.add(2);
                }
            }
            row_ptr = unsafe { row_ptr.add(row_advance) };
        }
        return;
    }

    let mut off = 0usize;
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
