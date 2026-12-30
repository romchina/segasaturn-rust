//! VDP2 cell/tilemap configuration, pattern name data encoding, NBG2/NBG3 scroll,
//! and strictly 16-bit/32-bit VRAM character pattern upload helpers.

use super::{ColorCount, Plane, read_reg, write_reg};
use core::ptr::{read_volatile, write_volatile};

const REG_CHCTLA: usize = 0x0028;
const REG_CHCTLB: usize = 0x002A;
const REG_PNCN0: usize = 0x0030;
const REG_PNCN1: usize = 0x0032;
const REG_PNCN2: usize = 0x0034;
const REG_PNCN3: usize = 0x0036;
const REG_PNCR: usize = 0x0038;
const REG_PLSZ: usize = 0x003A;
const REG_MPOFN: usize = 0x003C;
const REG_MPOFR: usize = 0x003E;
const REG_MPABN0: usize = 0x0040;
const REG_MPABN1: usize = 0x0044;
const REG_MPABN2: usize = 0x0048;
const REG_MPABN3: usize = 0x004C;
const REG_MPABRA: usize = 0x0050;
const REG_MPABRB: usize = 0x0060;
const REG_SCXN2: usize = 0x0090;
const REG_SCYN2: usize = 0x0092;
const REG_SCXN3: usize = 0x0094;
const REG_SCYN3: usize = 0x0096;

/// Character pattern cell dimensions (`1x1` = 8x8 px, `2x2` = 16x16 px).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum CharSize {
    Cell1x1 = 0,
    Cell2x2 = 1,
}

/// Pattern Name Data entry width in VRAM (`Word2` = 32-bit, `Word1` = 16-bit).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum PndSize {
    Word2 = 0,
    Word1 = 1,
}

/// Scroll screen plane dimensions in map pages (`0b10` is prohibited by VDP2).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum PlaneSize {
    Size1x1 = 0,
    Size2x1 = 1,
    Size2x2 = 3,
}

/// Supplementary control bits used by `PNCNx` / `PNCR` when [`PndSize::Word1`] is selected.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PndWord1Config {
    /// `CNSM`: `false` = 10-bit char number + flip bits; `true` = 12-bit char number, no flip.
    pub cnsm: bool,
    /// `SPR`: supplementary special priority bit (bit 9).
    pub sp_prio: bool,
    /// `SCC`: supplementary special color calculation bit (bit 8).
    pub sp_cc: bool,
    /// `SPLT`: upper 3 bits of the 7-bit palette number (bits 7:5, masked to `0..=7`).
    pub supp_palette: u8,
    /// `SCN`: upper 5 bits of the 15-bit character number (bits 4:0, masked to `0..=31`).
    pub supp_char: u8,
}

impl PndWord1Config {
    pub const fn new() -> Self {
        Self {
            cnsm: false,
            sp_prio: false,
            sp_cc: false,
            supp_palette: 0,
            supp_char: 0,
        }
    }

    #[inline(always)]
    const fn to_reg_bits(self) -> u16 {
        (if self.cnsm { 0x4000 } else { 0 })
            | (if self.sp_prio { 0x0200 } else { 0 })
            | (if self.sp_cc { 0x0100 } else { 0 })
            | (((self.supp_palette as u16) & 0x07) << 5)
            | ((self.supp_char as u16) & 0x1F)
    }
}

/// Configuration for a VDP2 cell/tilemap scroll plane (`NBG0..NBG3`, `RBG0`, `RBG1`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CellConfig {
    pub color_count: ColorCount,
    pub char_size: CharSize,
    pub pnd_size: PndSize,
    pub pnd_word1: PndWord1Config,
    pub plane_size: PlaneSize,
    /// Upper 3-bit map offset written to `MPOFN` / `MPOFR` (`0..=7`).
    pub map_offset: u8,
    /// 6-bit pattern name page numbers for map quadrants `[A, B, C, D]` (`0..=63`).
    /// For `RBG0`/`RBG1`, this 4-page pattern is repeated across pages `A..P`.
    pub pages: [u8; 4],
}

impl Default for CellConfig {
    fn default() -> Self {
        Self {
            color_count: ColorCount::Pal16,
            char_size: CharSize::Cell1x1,
            pnd_size: PndSize::Word1,
            pnd_word1: PndWord1Config::new(),
            plane_size: PlaneSize::Size1x1,
            map_offset: 0,
            pages: [0, 0, 0, 0],
        }
    }
}

/// Configures a VDP2 plane for cell/tilemap display.
///
/// Note on Saturn hardware sharing: `RBG1` replaces `NBG0`, so `Plane::Rbg1` configures
/// `CHCTLA` (NBG0 fields) and `PNCN0`, while using Rotation Parameter B for `PLSZ` (`RBPLSZ`),
/// `MPOFR` (`RBMP`), and `MPABRB..MPOPRB` (`0x0060..0x006E`).
/// `Plane::Rbg0` uses `CHCTLB`, `PNCR`, and Rotation Parameter A (`MPABRA..MPOPRA` at
/// `0x0050..0x005E`).
pub fn configure_cell(plane: Plane, cfg: &CellConfig) {
    let chsz = cfg.char_size as u16;
    let pnc = ((cfg.pnd_size as u16) << 15)
        | if cfg.pnd_size == PndSize::Word1 {
            cfg.pnd_word1.to_reg_bits()
        } else {
            0
        };
    let plsz = (cfg.plane_size as u16) & 0x03;
    let mpof = (cfg.map_offset as u16) & 0x07;

    match plane {
        Plane::Nbg0 => {
            let ccc = (cfg.color_count as u16) & 0x07;
            // Clear N0CHCN (6:4), N0BMSZ (3:2), N0BMEN (1=0 cell), N0CHSZ (0).
            let ch = (read_reg(REG_CHCTLA) & 0xFF80) | (ccc << 4) | chsz;
            write_reg(REG_CHCTLA, ch);
            write_reg(REG_PNCN0, pnc);
            write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xFFFC) | plsz);
            write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0xFFF8) | mpof);
            set_map_pages(plane, &cfg.pages);
        }
        Plane::Nbg1 => {
            let ccc = (cfg.color_count as u16).min(3);
            // Clear N1CHCN (13:12), N1BMSZ (11:10), N1BMEN (9=0 cell), N1CHSZ (8).
            let ch = (read_reg(REG_CHCTLA) & 0xC0FF) | (ccc << 12) | (chsz << 8);
            write_reg(REG_CHCTLA, ch);
            write_reg(REG_PNCN1, pnc);
            write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xFFF3) | (plsz << 2));
            write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0xFF8F) | (mpof << 4));
            set_map_pages(plane, &cfg.pages);
        }
        Plane::Nbg2 => {
            let ccc = (cfg.color_count as u16).min(1);
            let ch = (read_reg(REG_CHCTLB) & 0xFFFC) | (ccc << 1) | chsz;
            write_reg(REG_CHCTLB, ch);
            write_reg(REG_PNCN2, pnc);
            write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xFFCF) | (plsz << 4));
            write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0xF8FF) | (mpof << 8));
            set_map_pages(plane, &cfg.pages);
        }
        Plane::Nbg3 => {
            let ccc = (cfg.color_count as u16).min(1);
            let ch = (read_reg(REG_CHCTLB) & 0xFFCF) | (ccc << 5) | (chsz << 4);
            write_reg(REG_CHCTLB, ch);
            write_reg(REG_PNCN3, pnc);
            write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xFF3F) | (plsz << 6));
            write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0x8FFF) | (mpof << 12));
            set_map_pages(plane, &cfg.pages);
        }
        Plane::Rbg0 => {
            let ccc = (cfg.color_count as u16) & 0x07;
            // Clear R0CHCN (14:12), R0BMSZ (10), R0BMEN (9=0 cell), R0CHSZ (8).
            let ch = (read_reg(REG_CHCTLB) & 0x88FF) | (ccc << 12) | (chsz << 8);
            write_reg(REG_CHCTLB, ch);
            write_reg(REG_PNCR, pnc);
            write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xFCFF) | (plsz << 8));
            write_reg(REG_MPOFR, (read_reg(REG_MPOFR) & 0xFFF8) | mpof);
            set_map_pages(plane, &cfg.pages);
        }
        Plane::Rbg1 => {
            let ccc = (cfg.color_count as u16) & 0x07;
            let ch = (read_reg(REG_CHCTLA) & 0xFF80) | (ccc << 4) | chsz;
            write_reg(REG_CHCTLA, ch);
            write_reg(REG_PNCN0, pnc);
            write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xCFFF) | (plsz << 12));
            write_reg(REG_MPOFR, (read_reg(REG_MPOFR) & 0xFF8F) | (mpof << 4));
            set_map_pages(plane, &cfg.pages);
        }
        Plane::Lncl | Plane::Sprite | Plane::Back => {}
    }
}

/// Writes the 4 map page indices `[A, B, C, D]` for `NBG0..NBG3`, or repeats them across
/// all 16 pages `A..P` for `RBG0` (Parameter A, `0x0050..0x005E`) or `RBG1` (Parameter B,
/// `0x0060..0x006E`).
pub fn set_map_pages(plane: Plane, pages: &[u8; 4]) {
    let ab = ((pages[0] & 0x3F) as u16) | (((pages[1] & 0x3F) as u16) << 8);
    let cd = ((pages[2] & 0x3F) as u16) | (((pages[3] & 0x3F) as u16) << 8);
    match plane {
        Plane::Nbg0 => {
            write_reg(REG_MPABN0, ab);
            write_reg(REG_MPABN0 + 2, cd);
        }
        Plane::Nbg1 => {
            write_reg(REG_MPABN1, ab);
            write_reg(REG_MPABN1 + 2, cd);
        }
        Plane::Nbg2 => {
            write_reg(REG_MPABN2, ab);
            write_reg(REG_MPABN2 + 2, cd);
        }
        Plane::Nbg3 => {
            write_reg(REG_MPABN3, ab);
            write_reg(REG_MPABN3 + 2, cd);
        }
        Plane::Rbg0 => {
            let mut i = 0;
            while i < 16 {
                write_reg(REG_MPABRA + i, ab);
                write_reg(REG_MPABRA + i + 2, cd);
                i += 4;
            }
        }
        Plane::Rbg1 => {
            let mut i = 0;
            while i < 16 {
                write_reg(REG_MPABRB + i, ab);
                write_reg(REG_MPABRB + i + 2, cd);
                i += 4;
            }
        }
        Plane::Lncl | Plane::Sprite | Plane::Back => {}
    }
}

/// Writes all 16 map page indices `A..P` for Rotation Parameter A (`0x0050..0x005E`)
/// or Parameter B (`0x0060..0x006E`).
pub fn set_rbg_map_pages(param_b: bool, pages: &[u8; 16]) {
    let base = if param_b { REG_MPABRB } else { REG_MPABRA };
    let mut i = 0;
    while i < 8 {
        let lo = (pages[i * 2] & 0x3F) as u16;
        let hi = (pages[i * 2 + 1] & 0x3F) as u16;
        write_reg(base + i * 2, lo | (hi << 8));
        i += 1;
    }
}

/// Sets the plane size (`PLSZ`) for Rotation Parameter A (`RAPLSZ`) or B (`RBPLSZ`).
#[inline]
pub fn set_rbg_plane_size(param_b: bool, size: PlaneSize) {
    let plsz = (size as u16) & 0x03;
    if param_b {
        write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xCFFF) | (plsz << 12));
    } else {
        write_reg(REG_PLSZ, (read_reg(REG_PLSZ) & 0xFCFF) | (plsz << 8));
    }
}

/// Sets the 3-bit map offset (`MPOFR`) for Rotation Parameter A (`RAMP`) or B (`RBMP`).
#[inline]
pub fn set_rbg_map_offset(param_b: bool, offset: u8) {
    let mpof = (offset as u16) & 0x07;
    if param_b {
        write_reg(REG_MPOFR, (read_reg(REG_MPOFR) & 0xFF8F) | (mpof << 4));
    } else {
        write_reg(REG_MPOFR, (read_reg(REG_MPOFR) & 0xFFF8) | mpof);
    }
}

/// Sets integer pixel scroll coordinates for `NBG2` (`SCXN2=0x0090`, `SCYN2=0x0092`).
#[inline(always)]
pub fn set_nbg2_scroll(x: u16, y: u16) {
    write_reg(REG_SCXN2, x);
    write_reg(REG_SCYN2, y);
}

/// Sets integer pixel scroll coordinates for `NBG3` (`SCXN3=0x0094`, `SCYN3=0x0096`).
#[inline(always)]
pub fn set_nbg3_scroll(x: u16, y: u16) {
    write_reg(REG_SCXN3, x);
    write_reg(REG_SCYN3, y);
}

/// Encodes a 1-word (16-bit) VDP2 Pattern Name Data entry assuming `CNSM = 0` (flip enabled).
///
/// `char_num` is the 32-byte character unit index (`vram_offset / 32`); it is right-shifted
/// by `0` (16-color 1x1), `1` (256+ color 1x1), `2` (16-color 2x2), or `3` (256+ color 2x2).
/// `pal_num` uses bits 3:0 for 16-color mode (combined with `PNCNx.SPLT`) or bits 2:0
/// (placed in PND bits 14:12) for 256-color bank selection.
#[inline(always)]
pub const fn encode_pnd_1word(
    char_num: u16,
    pal_num: u8,
    hflip: bool,
    vflip: bool,
    is_2x2: bool,
    is_16color: bool,
) -> u16 {
    let shift = (if is_16color { 0u16 } else { 1u16 }) + (if is_2x2 { 2u16 } else { 0u16 });
    let ch = (char_num >> shift) & 0x03FF;
    let pal = if is_16color {
        ((pal_num & 0x0F) as u16) << 12
    } else {
        ((pal_num & 0x07) as u16) << 12
    };
    let flip = (if hflip { 1u16 << 10 } else { 0 }) | (if vflip { 1u16 << 11 } else { 0 });
    pal | flip | ch
}

/// Encodes a 2-word (32-bit) VDP2 Pattern Name Data entry.
///
/// `char_num` is the unshifted 15-bit 32-byte character unit index (`0..=32767`),
/// and `pal_num` is the full 7-bit palette number (`0..=127`).
/// Upper 16-bit word: `[VF:31][HF:30][PR:29][CC:28][0:27..23][PAL:22..16]`.
/// Lower 16-bit word: `[0:15][CHAR:14..0]`.
#[inline(always)]
pub const fn encode_pnd_2word(
    char_num: u16,
    pal_num: u8,
    hflip: bool,
    vflip: bool,
    sp_prio: bool,
    sp_cc: bool,
) -> u32 {
    let flags = (if vflip { 1u32 << 31 } else { 0 })
        | (if hflip { 1u32 << 30 } else { 0 })
        | (if sp_prio { 1u32 << 29 } else { 0 })
        | (if sp_cc { 1u32 << 28 } else { 0 });
    let pal = ((pal_num & 0x7F) as u32) << 16;
    let ch = (char_num & 0x7FFF) as u32;
    flags | pal | ch
}

/// Writes a 16-bit Pattern Name Data entry to a 2-byte aligned VDP2 VRAM address.
#[inline(always)]
pub fn write_pnd_1word(vram_addr: usize, value: u16) {
    unsafe { write_volatile((vram_addr & !1) as *mut u16, value) };
}

/// Writes a 32-bit Pattern Name Data entry to a 4-byte aligned VDP2 VRAM address.
#[inline(always)]
pub fn write_pnd_2word(vram_addr: usize, value: u32) {
    unsafe { write_volatile((vram_addr & !3) as *mut u32, value) };
}

/// Uploads 4bpp character cell bytes (32 bytes per 8x8 cell) to `vram_addr` using
/// strictly 16-bit or 32-bit volatile VRAM writes (never 8-bit stores).
pub fn upload_cells_4bpp(vram_addr: usize, data: &[u8]) {
    write_bytes_to_vram(vram_addr, data);
}

/// Uploads 8bpp character cell bytes (64 bytes per 8x8 cell) to `vram_addr` using
/// strictly 16-bit or 32-bit volatile VRAM writes (never 8-bit stores).
pub fn upload_cells_8bpp(vram_addr: usize, data: &[u8]) {
    write_bytes_to_vram(vram_addr, data);
}

/// Writes an arbitrary byte slice into big-endian VDP2 VRAM using only 32-bit and 16-bit
/// volatile accesses (using 16-bit read-modify-write for unaligned head/tail bytes).
fn write_bytes_to_vram(mut addr: usize, data: &[u8]) {
    let mut i = 0;
    let len = data.len();
    if len == 0 {
        return;
    }

    if (addr & 1) != 0 {
        let aligned = addr & !1;
        let cur = unsafe { read_volatile(aligned as *const u16) };
        let next = (cur & 0xFF00) | (data[i] as u16);
        unsafe { write_volatile(aligned as *mut u16, next) };
        addr += 1;
        i += 1;
    }

    if (addr & 2) != 0 && i + 2 <= len {
        let half = ((data[i] as u16) << 8) | (data[i + 1] as u16);
        unsafe { write_volatile(addr as *mut u16, half) };
        addr += 2;
        i += 2;
    }

    while i + 4 <= len {
        let word = ((data[i] as u32) << 24)
            | ((data[i + 1] as u32) << 16)
            | ((data[i + 2] as u32) << 8)
            | (data[i + 3] as u32);
        unsafe { write_volatile(addr as *mut u32, word) };
        addr += 4;
        i += 4;
    }

    if i + 2 <= len {
        let half = ((data[i] as u16) << 8) | (data[i + 1] as u16);
        unsafe { write_volatile(addr as *mut u16, half) };
        addr += 2;
        i += 2;
    }

    if i < len {
        let cur = unsafe { read_volatile(addr as *const u16) };
        let next = (cur & 0x00FF) | ((data[i] as u16) << 8);
        unsafe { write_volatile(addr as *mut u16, next) };
    }
}
