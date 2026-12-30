//! On-screen 8x8 debug console backed by VDP2 NBG0 implementing `core::fmt::Write`.

use crate::gamemath::Rgb1555;
use crate::vdp2;
use core::fmt::{self, Write};

pub const CELL_SIZE: usize = 8;

/// Returns an 8x8 bitmap glyph (MSB = leftmost pixel) for printable ASCII.
pub fn glyph(ch: u8) -> [u8; 8] {
    let up = if ch >= b'a' && ch <= b'z' {
        ch - 32
    } else {
        ch
    };
    match up {
        b'A' => [0x18, 0x3C, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x00],
        b'B' => [0x7C, 0x66, 0x66, 0x7C, 0x66, 0x66, 0x7C, 0x00],
        b'C' => [0x3C, 0x66, 0x60, 0x60, 0x60, 0x66, 0x3C, 0x00],
        b'D' => [0x78, 0x6C, 0x66, 0x66, 0x66, 0x6C, 0x78, 0x00],
        b'E' => [0x7E, 0x60, 0x60, 0x7C, 0x60, 0x60, 0x7E, 0x00],
        b'F' => [0x7E, 0x60, 0x60, 0x7C, 0x60, 0x60, 0x60, 0x00],
        b'G' => [0x3C, 0x66, 0x60, 0x6E, 0x66, 0x66, 0x3E, 0x00],
        b'H' => [0x66, 0x66, 0x66, 0x7E, 0x66, 0x66, 0x66, 0x00],
        b'I' => [0x3C, 0x18, 0x18, 0x18, 0x18, 0x18, 0x3C, 0x00],
        b'J' => [0x1E, 0x0C, 0x0C, 0x0C, 0x6C, 0x6C, 0x38, 0x00],
        b'K' => [0x66, 0x6C, 0x78, 0x70, 0x78, 0x6C, 0x66, 0x00],
        b'L' => [0x60, 0x60, 0x60, 0x60, 0x60, 0x60, 0x7E, 0x00],
        b'M' => [0x63, 0x77, 0x7F, 0x6B, 0x63, 0x63, 0x63, 0x00],
        b'N' => [0x66, 0x76, 0x7E, 0x7E, 0x6E, 0x66, 0x66, 0x00],
        b'O' => [0x3C, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        b'P' => [0x7C, 0x66, 0x66, 0x7C, 0x60, 0x60, 0x60, 0x00],
        b'Q' => [0x3C, 0x66, 0x66, 0x66, 0x6A, 0x6C, 0x36, 0x00],
        b'R' => [0x7C, 0x66, 0x66, 0x7C, 0x6C, 0x66, 0x66, 0x00],
        b'S' => [0x3C, 0x66, 0x60, 0x3C, 0x06, 0x66, 0x3C, 0x00],
        b'T' => [0x7E, 0x18, 0x18, 0x18, 0x18, 0x18, 0x18, 0x00],
        b'U' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x00],
        b'V' => [0x66, 0x66, 0x66, 0x66, 0x66, 0x3C, 0x18, 0x00],
        b'W' => [0x63, 0x63, 0x63, 0x6B, 0x7F, 0x77, 0x63, 0x00],
        b'X' => [0x66, 0x66, 0x3C, 0x18, 0x3C, 0x66, 0x66, 0x00],
        b'Y' => [0x66, 0x66, 0x66, 0x3C, 0x18, 0x18, 0x18, 0x00],
        b'Z' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x60, 0x7E, 0x00],
        b'0' => [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00],
        b'1' => [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00],
        b'2' => [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00],
        b'3' => [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00],
        b'4' => [0x0C, 0x1C, 0x3C, 0x6C, 0x7E, 0x0C, 0x0C, 0x00],
        b'5' => [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00],
        b'6' => [0x3C, 0x60, 0x7C, 0x66, 0x66, 0x66, 0x3C, 0x00],
        b'7' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00],
        b'8' => [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00],
        b'9' => [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00],
        b'-' => [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00],
        b'+' => [0x00, 0x18, 0x18, 0x7E, 0x18, 0x18, 0x00, 0x00],
        b':' => [0x00, 0x18, 0x18, 0x00, 0x18, 0x18, 0x00, 0x00],
        b'/' => [0x06, 0x0C, 0x18, 0x30, 0x60, 0x40, 0x00, 0x00],
        b'_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7E, 0x00],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x00],
        b',' => [0x00, 0x00, 0x00, 0x00, 0x18, 0x18, 0x30, 0x00],
        b'!' => [0x18, 0x18, 0x18, 0x18, 0x18, 0x00, 0x18, 0x00],
        b'?' => [0x3C, 0x66, 0x0C, 0x18, 0x18, 0x00, 0x18, 0x00],
        b'(' => [0x0C, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0C, 0x00],
        b')' => [0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x18, 0x30, 0x00],
        b'[' => [0x3C, 0x30, 0x30, 0x30, 0x30, 0x30, 0x3C, 0x00],
        b']' => [0x3C, 0x0C, 0x0C, 0x0C, 0x0C, 0x0C, 0x3C, 0x00],
        b'=' => [0x00, 0x00, 0x7E, 0x00, 0x7E, 0x00, 0x00, 0x00],
        b'%' => [0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0x00, 0x00],
        b'#' => [0x24, 0x7E, 0x24, 0x24, 0x7E, 0x24, 0x00, 0x00],
        b'*' => [0x00, 0x66, 0x3C, 0x7E, 0x3C, 0x66, 0x00, 0x00],
        b'\'' => [0x18, 0x18, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00; 8],
    }
}

pub fn draw_char_px(
    x: usize,
    y: usize,
    ch: u8,
    fg: Rgb1555,
    bg: Option<Rgb1555>,
    scale: usize,
) {
    let rows = glyph(ch);
    for (r, bits) in rows.iter().enumerate() {
        for c in 0..8 {
            let on = (bits & (0x80 >> c)) != 0;
            let px = x + c * scale;
            let py = y + r * scale;
            if on {
                if scale == 1 {
                    vdp2::put_pixel(px, py, fg);
                } else {
                    vdp2::fill_rect(px, py, scale, scale, fg);
                }
            } else if let Some(bg_col) = bg {
                if scale == 1 {
                    vdp2::put_pixel(px, py, bg_col);
                } else {
                    vdp2::fill_rect(px, py, scale, scale, bg_col);
                }
            }
        }
    }
}

pub fn draw_str_px(
    x: usize,
    y: usize,
    s: &str,
    fg: Rgb1555,
    bg: Option<Rgb1555>,
    scale: usize,
) {
    let step = 8 * scale;
    for (i, ch) in s.bytes().enumerate() {
        draw_char_px(x + i * step, y, ch, fg, bg, scale);
    }
}

/// Renders an 8x8 ASCII glyph into an 8bpp palette-indexed VDP2 bitmap bank.
pub fn draw_char_idx(
    bank: vdp2::VramBank,
    x: usize,
    y: usize,
    ch: u8,
    fg: u8,
    bg: Option<u8>,
) {
    let rows = glyph(ch);
    for (r, bits) in rows.iter().enumerate() {
        for c in 0..8 {
            if (bits & (0x80 >> c)) != 0 {
                vdp2::put_bitmap_index(bank, x + c, y + r, fg);
            } else if let Some(bg_idx) = bg {
                vdp2::put_bitmap_index(bank, x + c, y + r, bg_idx);
            }
        }
    }
}

/// Renders an ASCII string into an 8bpp palette-indexed VDP2 bitmap bank.
pub fn draw_str_idx(
    bank: vdp2::VramBank,
    x: usize,
    y: usize,
    s: &str,
    fg: u8,
    bg: Option<u8>,
) {
    for (i, ch) in s.bytes().enumerate() {
        draw_char_idx(bank, x + i * CELL_SIZE, y, ch, fg, bg);
    }
}

pub struct Console {
    col: usize,
    row: usize,
    fg: Rgb1555,
    bg: Option<Rgb1555>,
    indexed: Option<(vdp2::VramBank, u8, Option<u8>)>,
}

static mut CONSOLE: Console = Console {
    col: 0,
    row: 0,
    fg: Rgb1555::WHITE,
    bg: Some(Rgb1555::from_rgb(1, 2, 5)),
    indexed: None,
};

impl Console {
    #[inline]
    pub fn cols(&self) -> usize {
        vdp2::screen_width() / CELL_SIZE
    }

    #[inline]
    pub fn rows(&self) -> usize {
        vdp2::screen_height() / CELL_SIZE
    }

    pub fn clear(&mut self) {
        if let Some((bank, _, _)) = self.indexed {
            vdp2::fill_bitmap_index(bank, 0, 0, vdp2::screen_width(), vdp2::screen_height(), 0);
        } else {
            vdp2::clear_nbg0(Rgb1555::TRANSPARENT);
        }
        self.col = 0;
        self.row = 0;
    }

    pub fn set_cursor(&mut self, col: usize, row: usize) {
        self.col = col.min(self.cols().saturating_sub(1));
        self.row = row.min(self.rows().saturating_sub(1));
    }

    pub fn set_color(&mut self, fg: Rgb1555, bg: Option<Rgb1555>) {
        self.fg = fg;
        self.bg = bg;
        self.indexed = None;
    }

    /// Switches console output to an 8bpp palette-indexed VDP2 bitmap plane.
    pub fn set_indexed_mode(&mut self, bank: vdp2::VramBank, fg: u8, bg: Option<u8>) {
        self.indexed = Some((bank, fg, bg));
    }

    /// Restores default RGB1555 NBG0 console output mode.
    pub fn set_rgb_mode(&mut self) {
        self.indexed = None;
    }

    pub fn put_byte(&mut self, byte: u8) {
        let max_cols = self.cols();
        let max_rows = self.rows();
        match byte {
            b'\n' => {
                self.col = 0;
                self.row = (self.row + 1) % max_rows;
            }
            b'\r' => {
                self.col = 0;
            }
            _ => {
                if let Some((bank, fg, bg)) = self.indexed {
                    draw_char_idx(
                        bank,
                        self.col * CELL_SIZE,
                        self.row * CELL_SIZE,
                        byte,
                        fg,
                        bg,
                    );
                } else {
                    draw_char_px(
                        self.col * CELL_SIZE,
                        self.row * CELL_SIZE,
                        byte,
                        self.fg,
                        self.bg,
                        1,
                    );
                }
                self.col += 1;
                if self.col >= max_cols {
                    self.col = 0;
                    self.row = (self.row + 1) % max_rows;
                }
            }
        }
    }
}

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            self.put_byte(b);
        }
        Ok(())
    }
}

/// Gives scoped mutable access to the global VDP2 NBG0 debug console.
#[inline]
pub fn with_console<F, R>(f: F) -> R
where
    F: FnOnce(&mut Console) -> R,
{
    unsafe { f(&mut *(&raw mut CONSOLE)) }
}

/// VDP1 4bpp CLUT16 bitmap font renderer (safe to use when VDP2 NBG0 is disabled).
pub mod vdp1_font {
    pub use crate::dbgio_vdp1::Vdp1Font;
}

/// Serial debug console backed by the SH-2 on-chip SCI (`0xFFFF_FE00`).
pub mod serial {
    use crate::bios;
    use crate::cpu::sci;
    use core::fmt::{self, Write};

    /// `core::fmt::Write` wrapper over [`crate::cpu::sci::SciWriter`].
    pub struct SerialConsole {
        writer: sci::SciWriter,
    }

    impl SerialConsole {
        #[inline(always)]
        pub const fn new() -> Self {
            Self {
                writer: sci::SciWriter,
            }
        }

        /// Initializes the SH7604 SCI in 8N1 mode using the current BIOS CPU clock speed.
        #[inline]
        pub fn init(&mut self, baud: u32) {
            sci::init(baud, bios::clock_speed_get());
        }

        /// Writes a UTF-8 string's raw bytes over the SCI.
        #[inline]
        pub fn write_str(&mut self, s: &str) {
            sci::write_str(s);
        }
    }

    impl Default for SerialConsole {
        #[inline(always)]
        fn default() -> Self {
            Self::new()
        }
    }

    impl Write for SerialConsole {
        #[inline]
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.writer.write_str(s)
        }
    }
}
