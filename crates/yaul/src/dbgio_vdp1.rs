//! 8x8 ASCII bitmap font rendered via VDP1 4bpp CLUT16 sprites.

use crate::dbgio;
use crate::gamemath::{Int16Vec2, Rgb1555};
use crate::vdp1;

const GLYPH_BASE: u8 = 0x20;
const GLYPH_END: u8 = 0x5F;
const GLYPH_COUNT: usize = (GLYPH_END - GLYPH_BASE + 1) as usize;
const GLYPH_SIZE: u16 = 8;

/// 64-glyph ASCII font (`0x20..=0x5F`) stored as 8x8 4bpp CLUT16 textures in VDP1 VRAM.
pub struct Vdp1Font {
    glyphs: [vdp1::TextureHandle; GLYPH_COUNT],
    default_clut: vdp1::ClutHandle,
}

impl Vdp1Font {
    /// Uploads glyphs `0x20..=0x5F` and a default CLUT16 (`0` = transparent, `1` = `fg`, `2` = `bg`).
    pub fn upload(alloc: &mut vdp1::VramAllocator, fg: Rgb1555, bg: Option<Rgb1555>) -> Self {
        let mut palette = [Rgb1555::TRANSPARENT; 16];
        palette[0] = Rgb1555::TRANSPARENT;
        palette[1] = fg;
        palette[2] = bg.unwrap_or(Rgb1555::TRANSPARENT);
        let default_clut = alloc.upload_clut16(&palette);

        let bg_nibble = if bg.is_some() { 2u8 } else { 0u8 };
        let empty = vdp1::TextureHandle {
            vram_offset: 0,
            width: GLYPH_SIZE,
            height: GLYPH_SIZE,
        };
        let mut glyphs = [empty; GLYPH_COUNT];

        let mut i = 0usize;
        while i < GLYPH_COUNT {
            let rows = dbgio::glyph(GLYPH_BASE + (i as u8));
            let mut packed = [0u8; 32];
            let mut r = 0usize;
            while r < 8 {
                let bits = rows[r];
                let mut p = 0usize;
                while p < 4 {
                    let left_col = p * 2;
                    let right_col = left_col + 1;
                    let hi = if (bits & (0x80 >> left_col)) != 0 {
                        1u8
                    } else {
                        bg_nibble
                    };
                    let lo = if (bits & (0x80 >> right_col)) != 0 {
                        1u8
                    } else {
                        bg_nibble
                    };
                    packed[r * 4 + p] = (hi << 4) | lo;
                    p += 1;
                }
                r += 1;
            }
            glyphs[i] = alloc.upload_4bpp_texture(GLYPH_SIZE, GLYPH_SIZE, &packed);
            i += 1;
        }

        Self {
            glyphs,
            default_clut,
        }
    }

    /// Returns the default CLUT16 handle uploaded with this font.
    #[inline(always)]
    pub const fn default_clut(&self) -> vdp1::ClutHandle {
        self.default_clut
    }

    /// Emits CLUT16 sprite commands for `s` starting at `(x, y)` using the font's default CLUT.
    #[inline]
    pub fn draw_str(&self, list: &mut vdp1::CmdList, x: i16, y: i16, s: &str) {
        self.draw_str_clut(list, x, y, s, self.default_clut);
    }

    /// Emits CLUT16 sprite commands for `s` starting at `(x, y)` using `clut`.
    ///
    /// Lowercase ASCII (`a..=z`) is folded to uppercase to fit `0x20..=0x5F`.
    pub fn draw_str_clut(
        &self,
        list: &mut vdp1::CmdList,
        x: i16,
        y: i16,
        s: &str,
        clut: vdp1::ClutHandle,
    ) {
        let mut cx = x;
        let mut cy = y;
        for b in s.bytes() {
            match b {
                b'\n' => {
                    cx = x;
                    cy = cy.saturating_add(GLYPH_SIZE as i16);
                }
                b'\r' => {
                    cx = x;
                }
                _ => {
                    let up = if b >= b'a' && b <= b'z' { b - 32 } else { b };
                    let idx = if up >= GLYPH_BASE && up <= GLYPH_END {
                        (up - GLYPH_BASE) as usize
                    } else {
                        0
                    };
                    list.push(vdp1::CommandTable::normal_sprite_clut16(
                        Int16Vec2::new(cx, cy),
                        self.glyphs[idx],
                        clut,
                        vdp1::Flip::None,
                    ));
                    cx = cx.saturating_add(GLYPH_SIZE as i16);
                }
            }
        }
    }
}
