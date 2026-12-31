//! VDP1 sprite and polygon processor driver with SCU-DMA command submission.

pub mod sync;

use crate::gamemath::{Int16Vec2, Rgb1555};
use crate::scu::dma::{self, Level};
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr::{read_volatile, write_volatile};

pub const VDP1_VRAM_BASE: usize = 0x25C0_0000;
pub const VDP1_VRAM_SIZE: usize = 0x0008_0000; // 512 KiB
pub const VDP1_FB_BASE: usize = 0x25C8_0000;
pub const VDP1_IOREG_BASE: usize = 0x25D0_0000;

/// Reserved space at the start of VDP1 VRAM for command tables (1024 x 32 bytes = 32 KiB).
pub const CMDT_POOL_SIZE: usize = 0x0000_8000;

const REG_TVMR: usize = 0x0000;
const REG_FBCR: usize = 0x0002;
const REG_PTMR: usize = 0x0004;
const REG_EWDR: usize = 0x0006;
const REG_EWLR: usize = 0x0008;
const REG_EWRR: usize = 0x000A;
const REG_ENDR: usize = 0x000C;
const REG_EDSR: usize = 0x0010;
const REG_LOPR: usize = 0x0012;
const REG_COPR: usize = 0x0014;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum Flip {
    None = 0x0000,
    Horizontal = 0x0010,
    Vertical = 0x0020,
    Both = 0x0030,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum UserClipMode {
    None = 0x0000,
    Inside = 0x0400,
    Outside = 0x0600,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ZoomPoint {
    UpperLeft = 0x05,
    UpperCenter = 0x06,
    UpperRight = 0x07,
    CenterLeft = 0x09,
    Center = 0x0A,
    CenterRight = 0x0B,
    LowerLeft = 0x0D,
    LowerCenter = 0x0E,
    LowerRight = 0x0F,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClutHandle {
    pub vram_offset: usize,
}

impl ClutHandle {
    #[inline(always)]
    pub const fn colr(self) -> u16 {
        ((self.vram_offset >> 3) & 0xFFFF) as u16
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TextureHandle {
    pub vram_offset: usize,
    pub width: u16,
    pub height: u16,
}

impl TextureHandle {
    #[inline(always)]
    pub const fn srca(self) -> u16 {
        ((self.vram_offset >> 3) & 0xFFFF) as u16
    }

    #[inline(always)]
    pub const fn size_field(self) -> u16 {
        ((((self.width >> 3) << 8) | self.height) & 0x3FFF) as u16
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GouraudHandle {
    pub vram_offset: usize,
}

impl GouraudHandle {
    #[inline(always)]
    pub const fn grda(self) -> u16 {
        ((self.vram_offset >> 3) & 0xFFFF) as u16
    }
}

/// Builds a VDP1 Gouraud shading table entry (`0..=31` per channel; `16` is neutral brightness).
#[inline(always)]
pub const fn gouraud_entry(r: u8, g: u8, b: u8) -> u16 {
    (((b as u16) & 0x1F) << 10) | (((g as u16) & 0x1F) << 5) | ((r as u16) & 0x1F)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum SpriteColorMode {
    Bank16 = 0,
    Clut16 = 1,
    Bank64 = 2,
    Bank128 = 3,
    Bank256 = 4,
    Rgb32768 = 5,
}

impl SpriteColorMode {
    #[inline(always)]
    pub const fn pmod_bits(self) -> u16 {
        (self as u16) << 3
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FrameChangeMode {
    Auto1Cycle,
    ManualEraseChange,
    ManualChangeOnly,
}

/// VDP1 drawing environment configuration applied by [`apply_env`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Vdp1Env {
    pub width: u16,
    pub height: u16,
    pub erase_color: Rgb1555,
    pub erase_x0: u16,
    pub erase_y0: u16,
    pub erase_x1: u16,
    pub erase_y1: u16,
    pub frame_change: FrameChangeMode,
    pub bpp8: bool,
}

/// Byte offsets and sizes partitioning the 512 KiB VDP1 VRAM space.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VramPartitions {
    pub cmdt_offset: usize,
    pub cmdt_size: usize,
    pub texture_offset: usize,
    pub texture_size: usize,
    pub gouraud_offset: usize,
    pub gouraud_size: usize,
    pub clut_offset: usize,
    pub clut_size: usize,
}

impl VramPartitions {
    /// Default 512 KiB layout: 32 KiB command tables, 416 KiB textures, 32 KiB Gouraud, 32 KiB CLUT.
    pub const fn default_layout() -> Self {
        Self {
            cmdt_offset: 0,
            cmdt_size: CMDT_POOL_SIZE,
            texture_offset: CMDT_POOL_SIZE,
            texture_size: 0x0006_8000,
            gouraud_offset: 0x0007_0000,
            gouraud_size: 0x0000_8000,
            clut_offset: 0x0007_8000,
            clut_size: 0x0000_8000,
        }
    }
}

/// Saved allocation bookmark returned by [`VramAllocator::mark`] for scene-scoped resets.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VramMark {
    cursor: usize,
    gouraud_cursor: usize,
    clut_cursor: usize,
}

/// Bump allocator managing VDP1 VRAM after the command table region (`0x25C0_8000`..`0x25C8_0000`),
/// or separate texture, Gouraud, and CLUT partitions via [`VramAllocator::from_partitions`].
pub struct VramAllocator {
    cursor: usize,
    tex_base: usize,
    tex_end: usize,
    gouraud_cursor: usize,
    gouraud_base: usize,
    gouraud_end: usize,
    clut_cursor: usize,
    clut_base: usize,
    clut_end: usize,
    partitioned: bool,
}

impl VramAllocator {
    pub const fn new() -> Self {
        Self {
            cursor: CMDT_POOL_SIZE,
            tex_base: CMDT_POOL_SIZE,
            tex_end: VDP1_VRAM_SIZE,
            gouraud_cursor: 0,
            gouraud_base: 0,
            gouraud_end: 0,
            clut_cursor: 0,
            clut_base: 0,
            clut_end: 0,
            partitioned: false,
        }
    }

    /// Creates an allocator with dedicated sub-regions defined by `parts`.
    pub fn from_partitions(parts: &VramPartitions) -> Self {
        let cmdt_end = parts
            .cmdt_offset
            .checked_add(parts.cmdt_size)
            .expect("VDP1 cmdt partition overflow");
        let tex_end = parts
            .texture_offset
            .checked_add(parts.texture_size)
            .expect("VDP1 texture partition overflow");
        let gouraud_end = parts
            .gouraud_offset
            .checked_add(parts.gouraud_size)
            .expect("VDP1 gouraud partition overflow");
        let clut_end = parts
            .clut_offset
            .checked_add(parts.clut_size)
            .expect("VDP1 clut partition overflow");
        assert!(cmdt_end <= VDP1_VRAM_SIZE, "VDP1 cmdt partition out of range");
        assert!(tex_end <= VDP1_VRAM_SIZE, "VDP1 texture partition out of range");
        assert!(
            gouraud_end <= VDP1_VRAM_SIZE,
            "VDP1 gouraud partition out of range"
        );
        assert!(clut_end <= VDP1_VRAM_SIZE, "VDP1 clut partition out of range");

        Self {
            cursor: parts.texture_offset,
            tex_base: parts.texture_offset,
            tex_end,
            gouraud_cursor: parts.gouraud_offset,
            gouraud_base: parts.gouraud_offset,
            gouraud_end,
            clut_cursor: parts.clut_offset,
            clut_base: parts.clut_offset,
            clut_end,
            partitioned: true,
        }
    }

    fn bump_aligned(cursor: &mut usize, end: usize, bytes: usize, align: usize) -> usize {
        let aligned = (*cursor + align - 1) & !(align - 1);
        let next = aligned.checked_add(bytes).expect("VDP1 VRAM exhausted");
        assert!(next <= end, "VDP1 VRAM exhausted");
        *cursor = next;
        aligned
    }

    fn alloc_texture_aligned(&mut self, bytes: usize, align: usize) -> usize {
        Self::bump_aligned(&mut self.cursor, self.tex_end, bytes, align)
    }

    fn alloc_gouraud_aligned(&mut self, bytes: usize, align: usize) -> usize {
        if self.partitioned {
            Self::bump_aligned(&mut self.gouraud_cursor, self.gouraud_end, bytes, align)
        } else {
            Self::bump_aligned(&mut self.cursor, self.tex_end, bytes, align)
        }
    }

    fn alloc_clut_aligned(&mut self, bytes: usize, align: usize) -> usize {
        if self.partitioned {
            Self::bump_aligned(&mut self.clut_cursor, self.clut_end, bytes, align)
        } else {
            Self::bump_aligned(&mut self.cursor, self.tex_end, bytes, align)
        }
    }

    /// Uploads a 16-bit RGB1555 texture (width must be a multiple of 8) into VDP1 VRAM.
    pub fn upload_rgb1555_texture(
        &mut self,
        width: u16,
        height: u16,
        pixels: &[Rgb1555],
    ) -> TextureHandle {
        assert!((width & 7) == 0 && width > 0 && height > 0);
        assert_eq!(pixels.len(), (width as usize) * (height as usize));

        let byte_len = pixels.len() * 2;
        let offset = self.alloc_texture_aligned(byte_len, 32);
        let dst = VDP1_VRAM_BASE + offset;
        dma::transfer_blocking(Level::Level0, dst, pixels.as_ptr() as usize, byte_len);

        TextureHandle {
            vram_offset: offset,
            width,
            height,
        }
    }

    /// Uploads raw big-endian 16-bit RGB1555 pixel bytes (`width` multiple of 8) into VDP1 VRAM.
    pub fn upload_rgb1555_bytes(
        &mut self,
        width: u16,
        height: u16,
        be_bytes: &[u8],
    ) -> TextureHandle {
        assert!((width & 7) == 0 && width > 0 && height > 0);
        let expected = (width as usize) * (height as usize) * 2;
        assert_eq!(be_bytes.len(), expected);

        let offset = self.alloc_texture_aligned(expected, 32);
        let dst = VDP1_VRAM_BASE + offset;
        let src_addr = be_bytes.as_ptr() as usize;
        if (src_addr & 3) == 0 && (expected & 3) == 0 {
            dma::transfer_blocking(Level::Level0, dst, src_addr, expected);
        } else {
            let mut i = 0usize;
            while i + 1 < expected {
                let word = ((be_bytes[i] as u16) << 8) | (be_bytes[i + 1] as u16);
                unsafe { write_volatile((dst + i) as *mut u16, word) };
                i += 2;
            }
        }

        TextureHandle {
            vram_offset: offset,
            width,
            height,
        }
    }

    /// Captures the current allocator cursors so scene-scoped assets can be discarded cleanly
    /// via [`VramAllocator::restore`].
    #[inline(always)]
    pub const fn mark(&self) -> VramMark {
        VramMark {
            cursor: self.cursor,
            gouraud_cursor: self.gouraud_cursor,
            clut_cursor: self.clut_cursor,
        }
    }

    /// Rewinds the allocator to a bookmark previously returned by [`VramAllocator::mark`].
    ///
    /// Callers should ensure VDP1 is no longer rendering commands referencing textures above `mark`.
    #[inline]
    pub fn restore(&mut self, mark: VramMark) {
        if mark.cursor >= self.tex_base && mark.cursor <= self.tex_end {
            self.cursor = mark.cursor;
        }
        if self.partitioned {
            if mark.gouraud_cursor >= self.gouraud_base && mark.gouraud_cursor <= self.gouraud_end {
                self.gouraud_cursor = mark.gouraud_cursor;
            }
            if mark.clut_cursor >= self.clut_base && mark.clut_cursor <= self.clut_end {
                self.clut_cursor = mark.clut_cursor;
            }
        }
    }

    /// Resets all allocation cursors back to their initial bases.
    #[inline]
    pub fn reset(&mut self) {
        self.cursor = self.tex_base;
        self.gouraud_cursor = self.gouraud_base;
        self.clut_cursor = self.clut_base;
    }

    /// Returns the remaining unallocated bytes in the texture region.
    #[inline(always)]
    pub const fn free_texture_bytes(&self) -> usize {
        self.tex_end.saturating_sub(self.cursor)
    }

    /// Uploads a 4-vertex Gouraud shading table (`[A, B, C, D]`) into VDP1 VRAM.
    pub fn upload_gouraud(&mut self, entries: [u16; 4]) -> GouraudHandle {
        let offset = self.alloc_gouraud_aligned(8, 8);
        let dst = VDP1_VRAM_BASE + offset;
        for (i, &val) in entries.iter().enumerate() {
            unsafe { write_volatile((dst + i * 2) as *mut u16, val) };
        }
        GouraudHandle { vram_offset: offset }
    }

    /// Uploads a 16-color RGB1555 lookup table (CLUT16) into 32-byte-aligned VDP1 VRAM.
    pub fn upload_clut16(&mut self, palette: &[Rgb1555; 16]) -> ClutHandle {
        let offset = self.alloc_clut_aligned(32, 32);
        let dst = VDP1_VRAM_BASE + offset;
        for (i, &color) in palette.iter().enumerate() {
            unsafe { write_volatile((dst + i * 2) as *mut u16, color.0) };
        }
        ClutHandle { vram_offset: offset }
    }

    /// Uploads a 4bpp packed-nibble texture (`width` multiple of 8) into VDP1 VRAM.
    pub fn upload_4bpp_texture(
        &mut self,
        width: u16,
        height: u16,
        packed_nibbles: &[u8],
    ) -> TextureHandle {
        assert!((width & 7) == 0 && width > 0 && height > 0);
        let expected = ((width as usize) * (height as usize)) / 2;
        assert_eq!(packed_nibbles.len(), expected);

        let offset = self.alloc_texture_aligned(expected, 32);
        let dst = VDP1_VRAM_BASE + offset;
        let src_addr = packed_nibbles.as_ptr() as usize;
        if (src_addr & 3) == 0 && (expected & 3) == 0 {
            dma::transfer_blocking(Level::Level0, dst, src_addr, expected);
        } else {
            let mut i = 0usize;
            while i + 1 < expected {
                let word = ((packed_nibbles[i] as u16) << 8) | (packed_nibbles[i + 1] as u16);
                unsafe { write_volatile((dst + i) as *mut u16, word) };
                i += 2;
            }
        }

        TextureHandle {
            vram_offset: offset,
            width,
            height,
        }
    }

    /// Uploads an 8bpp indexed texture (`width` multiple of 8) into VDP1 VRAM using 16/32-bit safe writes.
    pub fn upload_8bpp_texture(
        &mut self,
        width: u16,
        height: u16,
        pixels: &[u8],
    ) -> TextureHandle {
        assert!((width & 7) == 0 && width > 0 && height > 0);
        let expected = (width as usize) * (height as usize);
        assert_eq!(pixels.len(), expected);

        let offset = self.alloc_texture_aligned(expected, 32);
        let dst = VDP1_VRAM_BASE + offset;
        let src_addr = pixels.as_ptr() as usize;
        if (src_addr & 3) == 0 && (expected & 3) == 0 {
            dma::transfer_blocking(Level::Level0, dst, src_addr, expected);
        } else {
            let mut i = 0usize;
            while i + 1 < expected {
                let word = ((pixels[i] as u16) << 8) | (pixels[i + 1] as u16);
                unsafe { write_volatile((dst + i) as *mut u16, word) };
                i += 2;
            }
        }

        TextureHandle {
            vram_offset: offset,
            width,
            height,
        }
    }

    pub const fn used_bytes(&self) -> usize {
        if self.partitioned {
            (self.cursor - self.tex_base)
                + (self.gouraud_cursor - self.gouraud_base)
                + (self.clut_cursor - self.clut_base)
        } else {
            self.cursor - self.tex_base
        }
    }
}

/// Exact 32-byte VDP1 command table entry (`vdp1_cmdt_t`).
#[derive(Copy, Clone, Debug, Default)]
#[repr(C, align(32))]
pub struct CommandTable {
    pub cmd_ctrl: u16,
    pub cmd_link: u16,
    pub cmd_pmod: u16,
    pub cmd_colr: u16,
    pub cmd_srca: u16,
    pub cmd_size: u16,
    pub cmd_xa: i16,
    pub cmd_ya: i16,
    pub cmd_xb: i16,
    pub cmd_yb: i16,
    pub cmd_xc: i16,
    pub cmd_yc: i16,
    pub cmd_xd: i16,
    pub cmd_yd: i16,
    pub cmd_grda: u16,
    pub reserved: u16,
}

const _: () = assert!(size_of::<CommandTable>() == 32);

impl CommandTable {
    pub const fn zero() -> Self {
        Self {
            cmd_ctrl: 0,
            cmd_link: 0,
            cmd_pmod: 0,
            cmd_colr: 0,
            cmd_srca: 0,
            cmd_size: 0,
            cmd_xa: 0,
            cmd_ya: 0,
            cmd_xb: 0,
            cmd_yb: 0,
            cmd_xc: 0,
            cmd_yc: 0,
            cmd_xd: 0,
            cmd_yd: 0,
            cmd_grda: 0,
            reserved: 0,
        }
    }

    pub const fn end() -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x8000;
        c
    }

    pub const fn system_clip(width: i16, height: i16) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0009;
        c.cmd_xc = width - 1;
        c.cmd_yc = height - 1;
        c
    }

    pub const fn user_clip(x0: i16, y0: i16, x1: i16, y1: i16) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0008;
        c.cmd_xa = x0;
        c.cmd_ya = y0;
        c.cmd_xc = x1;
        c.cmd_yc = y1;
        c
    }

    pub const fn local_coord(x: i16, y: i16) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x000A;
        c.cmd_xa = x;
        c.cmd_ya = y;
        c
    }

    /// Solid (or Gouraud-shaded) 4-vertex filled polygon.
    pub const fn polygon(verts: [Int16Vec2; 4], color: Rgb1555) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0004;
        c.cmd_pmod = 0x00C0; // ECD | SPD (non-textured)
        c.cmd_colr = color.0;
        c.cmd_xa = verts[0].x;
        c.cmd_ya = verts[0].y;
        c.cmd_xb = verts[1].x;
        c.cmd_yb = verts[1].y;
        c.cmd_xc = verts[2].x;
        c.cmd_yc = verts[2].y;
        c.cmd_xd = verts[3].x;
        c.cmd_yd = verts[3].y;
        c
    }

    pub const fn polyline(verts: [Int16Vec2; 4], color: Rgb1555) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0005;
        c.cmd_pmod = 0x00C0;
        c.cmd_colr = color.0;
        c.cmd_xa = verts[0].x;
        c.cmd_ya = verts[0].y;
        c.cmd_xb = verts[1].x;
        c.cmd_yb = verts[1].y;
        c.cmd_xc = verts[2].x;
        c.cmd_yc = verts[2].y;
        c.cmd_xd = verts[3].x;
        c.cmd_yd = verts[3].y;
        c
    }

    pub const fn line(a: Int16Vec2, b: Int16Vec2, color: Rgb1555) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0006;
        c.cmd_pmod = 0x00C0;
        c.cmd_colr = color.0;
        c.cmd_xa = a.x;
        c.cmd_ya = a.y;
        c.cmd_xb = b.x;
        c.cmd_yb = b.y;
        c
    }

    pub const fn normal_sprite(pos: Int16Vec2, tex: TextureHandle, flip: Flip) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = flip as u16;
        c.cmd_pmod = 0x00A8; // ECD (0x80) | CM=RGB_32768 (0x28), transparency enabled
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = pos.x;
        c.cmd_ya = pos.y;
        c
    }

    pub const fn scaled_sprite(
        ul: Int16Vec2,
        lr: Int16Vec2,
        tex: TextureHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0001 | (flip as u16);
        c.cmd_pmod = 0x00A8;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = ul.x;
        c.cmd_ya = ul.y;
        c.cmd_xc = lr.x;
        c.cmd_yc = lr.y;
        c
    }

    pub const fn distorted_sprite(
        verts: [Int16Vec2; 4],
        tex: TextureHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0002 | (flip as u16);
        c.cmd_pmod = 0x00A8;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = verts[0].x;
        c.cmd_ya = verts[0].y;
        c.cmd_xb = verts[1].x;
        c.cmd_yb = verts[1].y;
        c.cmd_xc = verts[2].x;
        c.cmd_yc = verts[2].y;
        c.cmd_xd = verts[3].x;
        c.cmd_yd = verts[3].y;
        c
    }

    pub const fn scaled_sprite_zoom(
        anchor: Int16Vec2,
        display_w: i16,
        display_h: i16,
        zoom_point: ZoomPoint,
        tex: TextureHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = ((zoom_point as u16) << 8) | (flip as u16) | 0x0001;
        c.cmd_pmod = 0x00A8;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = anchor.x;
        c.cmd_ya = anchor.y;
        c.cmd_xb = display_w;
        c.cmd_yb = display_h;
        c
    }

    pub const fn normal_sprite_clut16(
        pos: Int16Vec2,
        tex: TextureHandle,
        clut: ClutHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = flip as u16;
        c.cmd_pmod = 0x0088; // ECD | CM=CLUT_16 (mode 1)
        c.cmd_colr = clut.colr();
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = pos.x;
        c.cmd_ya = pos.y;
        c
    }

    pub const fn distorted_sprite_clut16(
        verts: [Int16Vec2; 4],
        tex: TextureHandle,
        clut: ClutHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0002 | (flip as u16);
        c.cmd_pmod = 0x0088;
        c.cmd_colr = clut.colr();
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = verts[0].x;
        c.cmd_ya = verts[0].y;
        c.cmd_xb = verts[1].x;
        c.cmd_yb = verts[1].y;
        c.cmd_xc = verts[2].x;
        c.cmd_yc = verts[2].y;
        c.cmd_xd = verts[3].x;
        c.cmd_yd = verts[3].y;
        c
    }

    pub const fn scaled_sprite_clut16(
        ul: Int16Vec2,
        lr: Int16Vec2,
        tex: TextureHandle,
        clut: ClutHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0001 | (flip as u16);
        c.cmd_pmod = 0x0088; // ECD | CM=CLUT_16 (mode 1)
        c.cmd_colr = clut.colr();
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = ul.x;
        c.cmd_ya = ul.y;
        c.cmd_xc = lr.x;
        c.cmd_yc = lr.y;
        c
    }

    pub const fn scaled_sprite_zoom_clut16(
        anchor: Int16Vec2,
        display_w: i16,
        display_h: i16,
        zoom_point: ZoomPoint,
        tex: TextureHandle,
        clut: ClutHandle,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = ((zoom_point as u16) << 8) | (flip as u16) | 0x0001;
        c.cmd_pmod = 0x0088; // ECD | CM=CLUT_16 (mode 1)
        c.cmd_colr = clut.colr();
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = anchor.x;
        c.cmd_ya = anchor.y;
        c.cmd_xb = display_w;
        c.cmd_yb = display_h;
        c
    }

    /// Normal sprite using a color-bank mode (`CMDCOLR = color_bank`).
    pub const fn normal_sprite_bank(
        pos: Int16Vec2,
        tex: TextureHandle,
        color_mode: SpriteColorMode,
        color_bank: u16,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = flip as u16;
        c.cmd_pmod = 0x0080 | color_mode.pmod_bits();
        c.cmd_colr = color_bank;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = pos.x;
        c.cmd_ya = pos.y;
        c
    }

    /// Scaled sprite (corner-to-corner) using a color-bank mode (`CMDCOLR = color_bank`).
    pub const fn scaled_sprite_bank(
        ul: Int16Vec2,
        lr: Int16Vec2,
        tex: TextureHandle,
        color_mode: SpriteColorMode,
        color_bank: u16,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0001 | (flip as u16);
        c.cmd_pmod = 0x0080 | color_mode.pmod_bits();
        c.cmd_colr = color_bank;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = ul.x;
        c.cmd_ya = ul.y;
        c.cmd_xc = lr.x;
        c.cmd_yc = lr.y;
        c
    }

    /// Scaled sprite (zoom-point + display dimensions) using a color-bank mode.
    pub const fn scaled_sprite_zoom_bank(
        anchor: Int16Vec2,
        display_w: i16,
        display_h: i16,
        zoom_point: ZoomPoint,
        tex: TextureHandle,
        color_mode: SpriteColorMode,
        color_bank: u16,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = ((zoom_point as u16) << 8) | (flip as u16) | 0x0001;
        c.cmd_pmod = 0x0080 | color_mode.pmod_bits();
        c.cmd_colr = color_bank;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = anchor.x;
        c.cmd_ya = anchor.y;
        c.cmd_xb = display_w;
        c.cmd_yb = display_h;
        c
    }

    /// Distorted 4-vertex sprite using a color-bank mode (`CMDCOLR = color_bank`).
    pub const fn distorted_sprite_bank(
        verts: [Int16Vec2; 4],
        tex: TextureHandle,
        color_mode: SpriteColorMode,
        color_bank: u16,
        flip: Flip,
    ) -> Self {
        let mut c = Self::zero();
        c.cmd_ctrl = 0x0002 | (flip as u16);
        c.cmd_pmod = 0x0080 | color_mode.pmod_bits();
        c.cmd_colr = color_bank;
        c.cmd_srca = tex.srca();
        c.cmd_size = tex.size_field();
        c.cmd_xa = verts[0].x;
        c.cmd_ya = verts[0].y;
        c.cmd_xb = verts[1].x;
        c.cmd_yb = verts[1].y;
        c.cmd_xc = verts[2].x;
        c.cmd_yc = verts[2].y;
        c.cmd_xd = verts[3].x;
        c.cmd_yd = verts[3].y;
        c
    }

    /// Enables hardware Gouraud shading on this command using the uploaded table.
    #[inline(always)]
    pub const fn with_gouraud(mut self, handle: GouraudHandle) -> Self {
        self.cmd_pmod = (self.cmd_pmod & !0x0007) | 0x0004;
        self.cmd_grda = handle.grda();
        self
    }

    /// Enables hardware half-luminance shading on this command.
    #[inline(always)]
    pub const fn with_half_luminance(mut self) -> Self {
        self.cmd_pmod = (self.cmd_pmod & !0x0007) | 0x0002;
        self
    }

    /// Enables hardware half-transparency (`CC = 3`).
    #[inline(always)]
    pub const fn with_half_transparent(mut self) -> Self {
        self.cmd_pmod = (self.cmd_pmod & !0x0007) | 0x0003;
        self
    }

    /// Enables hardware shadow mode (`CC = 1`).
    #[inline(always)]
    pub const fn with_shadow(mut self) -> Self {
        self.cmd_pmod = (self.cmd_pmod & !0x0007) | 0x0001;
        self
    }

    /// Enables combined Gouraud + half-transparency (`CC = 7`).
    #[inline(always)]
    pub const fn with_gouraud_half_transparent(mut self, handle: GouraudHandle) -> Self {
        self.cmd_pmod = (self.cmd_pmod & !0x0007) | 0x0007;
        self.cmd_grda = handle.grda();
        self
    }

    /// Enables or disables hardware checkerboard mesh transparency (bit 8).
    #[inline(always)]
    pub const fn with_mesh(mut self, enabled: bool) -> Self {
        if enabled {
            self.cmd_pmod |= 0x0100;
        } else {
            self.cmd_pmod &= !0x0100;
        }
        self
    }

    /// Selects the active user clipping mode (bits 10..9).
    #[inline(always)]
    pub const fn with_user_clip(mut self, mode: UserClipMode) -> Self {
        self.cmd_pmod = (self.cmd_pmod & !0x0600) | (mode as u16);
        self
    }

    /// Enables or disables high-speed shrink (bit 12).
    #[inline(always)]
    pub const fn with_high_speed_shrink(mut self, enabled: bool) -> Self {
        if enabled {
            self.cmd_pmod |= 0x1000;
        } else {
            self.cmd_pmod &= !0x1000;
        }
        self
    }

    /// Enables or disables end-code detection (bit 7).
    #[inline(always)]
    pub const fn with_end_code_disable(mut self, disabled: bool) -> Self {
        if disabled {
            self.cmd_pmod |= 0x0080;
        } else {
            self.cmd_pmod &= !0x0080;
        }
        self
    }

    /// Enables or disables transparent pixel suppression (bit 6).
    #[inline(always)]
    pub const fn with_transparent_disable(mut self, disabled: bool) -> Self {
        if disabled {
            self.cmd_pmod |= 0x0040;
        } else {
            self.cmd_pmod &= !0x0040;
        }
        self
    }

    /// Marks this command to skip drawing and continue to the next entry.
    #[inline(always)]
    pub const fn with_jump_skip(mut self) -> Self {
        self.cmd_ctrl = (self.cmd_ctrl & 0x8FFF) | 0x4000;
        self
    }

    /// Jumps to command table entry `index` after drawing this entry.
    #[inline(always)]
    pub const fn with_jump_assign(mut self, index: u16) -> Self {
        self.cmd_ctrl = (self.cmd_ctrl & 0x8FFF) | 0x1000;
        self.cmd_link = index << 2;
        self
    }
}

/// Heap-backed VDP1 command list submitted to VRAM via SCU DMA Level 0.
pub struct CmdList {
    cmds: Vec<CommandTable>,
}

impl CmdList {
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            cmds: Vec::with_capacity(cap),
        }
    }

    /// Clears the list and emits the standard Saturn preamble (SystemClip, UserClip, LocalCoord).
    pub fn begin_frame(&mut self, width: i16, height: i16) {
        self.cmds.clear();
        self.cmds.push(CommandTable::system_clip(width, height));
        self.cmds
            .push(CommandTable::user_clip(0, 0, width - 1, height - 1));
        self.cmds.push(CommandTable::local_coord(0, 0));
    }

    #[inline(always)]
    pub fn push(&mut self, cmd: CommandTable) {
        self.cmds.push(cmd);
    }

    /// Appends the terminating `END` command.
    pub fn finish(&mut self) {
        self.cmds.push(CommandTable::end());
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.cmds.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    #[inline(always)]
    pub fn as_slice(&self) -> &[CommandTable] {
        &self.cmds
    }

    /// Transfers this command list to VDP1 VRAM (`0x25C0_0000`) via SCU DMA Level 0.
    pub fn commit_via_dma(&self) {
        let byte_len = self.cmds.len() * size_of::<CommandTable>();
        assert!(byte_len <= CMDT_POOL_SIZE, "VDP1 command list exceeds 32 KiB pool");
        dma::transfer_blocking(
            Level::Level0,
            VDP1_VRAM_BASE,
            self.cmds.as_ptr() as usize,
            byte_len,
        );
    }
}

// Shadows for write-only VDP1 control registers (`TVMR`, `FBCR`).
static mut SHADOW_TVMR: u16 = 0;
static mut SHADOW_FBCR: u16 = 0;

#[inline(always)]
pub fn write_reg(offset: usize, value: u16) {
    unsafe { write_volatile((VDP1_IOREG_BASE + offset) as *mut u16, value) };
}

#[inline(always)]
pub fn read_reg(offset: usize) -> u16 {
    unsafe { read_volatile((VDP1_IOREG_BASE + offset) as *const u16) }
}

/// Initializes the VDP1 drawing environment for `width x height` rendering.
/// Automatically selects 8bpp Hi-Res mode (`TVMR = 0x0001`) when `width > 352` and
/// double-density interlace erase coordinates (`y >> 1`) when `height > 256`.
pub fn init_env(width: u16, height: u16, erase_color: Rgb1555) {
    let bpp8 = width > 352;
    let interlace = height > 256;
    set_tvmr(if bpp8 { 0x0001 } else { 0x0000 });
    write_reg(REG_PTMR, 0x0000); // Idle
    set_fbcr(0x0000); // Automatic buffer swap/erase per frame
    write_reg(REG_ENDR, 0x0000);
    write_reg(REG_EWDR, erase_color.0);
    write_reg(REG_EWLR, 0x0000);
    let x_shift = if bpp8 { 4 } else { 3 };
    let y_shift = if interlace { 1 } else { 0 };
    let x3 = (width.saturating_add(1)) >> x_shift;
    let y3 = height >> y_shift;
    write_reg(REG_EWRR, (x3 << 9) | y3);

    // Seed VRAM with an immediate END command so VDP1 stays harmless before frame 1.
    let end = CommandTable::end();
    unsafe {
        write_volatile(VDP1_VRAM_BASE as *mut u16, end.cmd_ctrl);
    }
}

/// Applies a full [`Vdp1Env`] drawing environment configuration.
///
/// Stops any active draw (`PTMR = 0`, `ENDR = 0`) and seeds an `END` command at `VDP1_VRAM_BASE`.
pub fn apply_env(env: &Vdp1Env) {
    let tvmr = if env.bpp8 { 0x0001 } else { 0x0000 };
    set_tvmr(tvmr);
    write_reg(REG_PTMR, 0x0000);
    write_reg(REG_ENDR, 0x0000);
    unsafe { write_volatile(&raw mut SHADOW_FBCR, 0x0000) };
    set_frame_change_mode(env.frame_change);
    set_erase_color(env.erase_color);

    let x_shift = if env.bpp8 { 4 } else { 3 };
    let y_shift = if env.height > 256 || env.erase_y1 > 256 { 1 } else { 0 };
    let ewlr = (((env.erase_x0 >> x_shift) & 0x003F) << 9) | ((env.erase_y0 >> y_shift) & 0x01FF);
    let ewrr = ((((env.erase_x1.saturating_add(1)) >> x_shift) & 0x007F) << 9)
        | ((env.erase_y1 >> y_shift) & 0x01FF);
    write_reg(REG_EWLR, ewlr);
    write_reg(REG_EWRR, ewrr);

    let end = CommandTable::end();
    unsafe {
        write_volatile(VDP1_VRAM_BASE as *mut u16, end.cmd_ctrl);
    }
}

/// Updates the 16bpp framebuffer erase rectangle (`EWLR` / `EWRR`).
#[inline]
pub fn set_erase_window(x0: u16, y0: u16, x1: u16, y1: u16) {
    let ewlr = (((x0 >> 3) & 0x003F) << 9) | (y0 & 0x01FF);
    let ewrr = ((((x1.saturating_add(1)) >> 3) & 0x007F) << 9) | (y1 & 0x01FF);
    write_reg(REG_EWLR, ewlr);
    write_reg(REG_EWRR, ewrr);
}

/// Writes the VDP1 TV Mode Register (`TVMR`) and updates its shadow copy.
#[inline(always)]
pub fn set_tvmr(value: u16) {
    unsafe { write_volatile(&raw mut SHADOW_TVMR, value) };
    write_reg(REG_TVMR, value);
}

/// Writes the VDP1 Frame Buffer Change Register (`FBCR`) and updates its shadow copy.
#[inline(always)]
pub fn set_fbcr(value: u16) {
    unsafe { write_volatile(&raw mut SHADOW_FBCR, value) };
    write_reg(REG_FBCR, value);
}

/// Sets the frame-buffer change mode bits (`FCM`, `FCT`) in `FBCR` while preserving upper bits.
#[inline]
pub fn set_frame_change_mode(mode: FrameChangeMode) {
    let bits = match mode {
        FrameChangeMode::Auto1Cycle => 0x0000,
        FrameChangeMode::ManualEraseChange => 0x0002, // FCM=1, FCT=0 (manual mode / erase)
        FrameChangeMode::ManualChangeOnly => 0x0003,  // FCM=1, FCT=1 (manual mode / change)
    };
    let cur = unsafe { read_volatile(&raw const SHADOW_FBCR) };
    set_fbcr((cur & !0x0003) | bits);
}

/// Triggers a manual framebuffer swap (`FCM = 1, FCT = 1`) at the next VBlank-IN.
///
/// When `erase` is `true`, sets `TVMR.VBE` (bit 3) so VDP1 also performs V-blank erase;
/// callers should clear `VBE` via [`set_tvmr`] before the following V-blank if not wanted again.
#[inline]
pub fn trigger_manual_swap(erase: bool) {
    let cur_tvmr = unsafe { read_volatile(&raw const SHADOW_TVMR) };
    let next_tvmr = if erase {
        cur_tvmr | 0x0008
    } else {
        cur_tvmr & !0x0008
    };
    if next_tvmr != cur_tvmr {
        set_tvmr(next_tvmr);
    }
    let cur_fbcr = unsafe { read_volatile(&raw const SHADOW_FBCR) };
    set_fbcr((cur_fbcr & !0x0003) | 0x0003);
}

/// Stops automatic/pending plotting (`PTMR = 0`) and aborts any active command draw (`ENDR`).
#[inline]
pub fn abort_draw() {
    write_reg(REG_PTMR, 0x0000);
    write_reg(REG_ENDR, 0x0000);
}

/// Triggers VDP1 plotting automatically at the next frame-buffer change (`PTMR = 0x0002`),
/// matching `FBCR = 0x0000` 1-cycle mode so VDP1 receives the full active-frame draw budget.
#[inline(always)]
pub fn start_draw() {
    write_reg(REG_PTMR, 0x0002);
}

/// Triggers immediate plotting of the command list at `0x25C0_0000` (`PTMR = 0x0001`).
///
/// Use only when managing frame-buffer swaps manually via `FBCR`.
#[inline(always)]
pub fn start_draw_immediate() {
    write_reg(REG_PTMR, 0x0001);
}

/// Updates the VDP1 framebuffer erase color (`EWDR`).
#[inline(always)]
pub fn set_erase_color(color: Rgb1555) {
    write_reg(REG_EWDR, color.0);
}

/// Returns the VDP1 draw status register (`EDSR`).
#[inline(always)]
pub fn edsr() -> u16 {
    read_reg(REG_EDSR)
}

/// Returns `true` when VDP1 has completed the current frame's command list (`EDSR.CEF`).
#[inline(always)]
pub fn is_draw_finished() -> bool {
    (edsr() & 0x0002) != 0
}

#[inline(always)]
pub fn last_command_index() -> u16 {
    read_reg(REG_LOPR) >> 2
}

#[inline(always)]
pub fn current_command_index() -> u16 {
    read_reg(REG_COPR) >> 2
}
