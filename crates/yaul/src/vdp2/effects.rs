//! Advanced VDP2 effects: line scroll, vertical cell scroll, line color screen,
//! hardware color calculation (alpha blending), special function & sprite controls,
//! rectangular/line/sprite windows, and RBG0/RBG1 Parameter B & Mode-7 coefficient tables.

use super::{Plane, RotationParams, ScreenOverMode, VramBank, read_reg, write_reg};
use crate::gamemath::Fix16;
use core::ptr::write_volatile;

const REG_SFSEL: usize = 0x0024;
const REG_SFCODE: usize = 0x0026;
const REG_PLSZ: usize = 0x003A;
const REG_SCRCTL: usize = 0x009A;
const REG_VCSTAU: usize = 0x009C;
const REG_VCSTAL: usize = 0x009E;
const REG_LSTA0U: usize = 0x00A0;
const REG_LSTA0L: usize = 0x00A2;
const REG_LSTA1U: usize = 0x00A4;
const REG_LSTA1L: usize = 0x00A6;
const REG_LCTAU: usize = 0x00A8;
const REG_LCTAL: usize = 0x00AA;
const REG_RPMD: usize = 0x00B0;
const REG_RPRCTL: usize = 0x00B2;
const REG_KTCTL: usize = 0x00B4;
const REG_KTAOF: usize = 0x00B6;
const REG_OVPNRA: usize = 0x00B8;
const REG_OVPNRB: usize = 0x00BA;
const REG_RPTAU: usize = 0x00BC;
const REG_RPTAL: usize = 0x00BE;
const REG_WPSX0: usize = 0x00C0;
const REG_WPSY0: usize = 0x00C2;
const REG_WPEX0: usize = 0x00C4;
const REG_WPEY0: usize = 0x00C6;
const REG_WPSX1: usize = 0x00C8;
const REG_WPSY1: usize = 0x00CA;
const REG_WPEX1: usize = 0x00CC;
const REG_WPEY1: usize = 0x00CE;
const REG_WCTLA: usize = 0x00D0;
const REG_WCTLB: usize = 0x00D2;
const REG_WCTLC: usize = 0x00D4;
const REG_WCTLD: usize = 0x00D6;
const REG_LWTA0U: usize = 0x00D8;
const REG_LWTA0L: usize = 0x00DA;
const REG_LWTA1U: usize = 0x00DC;
const REG_LWTA1L: usize = 0x00DE;
const REG_SPCTL: usize = 0x00E0;
const REG_SDCTL: usize = 0x00E2;
const REG_CRAOFA: usize = 0x00E4;
const REG_CRAOFB: usize = 0x00E6;
const REG_LNCLEN: usize = 0x00E8;
const REG_SFPRMD: usize = 0x00EA;
const REG_CCCTL: usize = 0x00EC;
const REG_SFCCMD: usize = 0x00EE;
const REG_CCRSA: usize = 0x0100;
const REG_CCRNA: usize = 0x0108;
const REG_CCRNB: usize = 0x010A;
const REG_CCRR: usize = 0x010C;
const REG_CCRLB: usize = 0x010E;

/// `LNCLEN` plane mask bits.
pub const LNCL_NBG0: u16 = 1 << 0;
pub const LNCL_NBG1: u16 = 1 << 1;
pub const LNCL_NBG2: u16 = 1 << 2;
pub const LNCL_NBG3: u16 = 1 << 3;
pub const LNCL_RBG0: u16 = 1 << 4;
pub const LNCL_SPRITE: u16 = 1 << 5;

/// `CCCTL` plane enable mask bits.
pub const CC_NBG0: u16 = 1 << 0;
pub const CC_NBG1: u16 = 1 << 1;
pub const CC_NBG2: u16 = 1 << 2;
pub const CC_NBG3: u16 = 1 << 3;
pub const CC_RBG0: u16 = 1 << 4;
pub const CC_LNCL: u16 = 1 << 5;
pub const CC_SPRITE: u16 = 1 << 6;

/// Converts `(bank, byte_offset)` into a 19-bit VRAM word address `(upper[2:0], lower[15:0])`.
#[inline(always)]
fn vram_table_word_addr(bank: VramBank, byte_offset: usize, align_mask: usize) -> (u16, u16) {
    let full = ((bank as usize) << 17) | (byte_offset & align_mask);
    let word = full >> 1;
    (((word >> 16) & 0x07) as u16, (word & 0xFFFF) as u16)
}

// ---------------------------------------------------------------------------
// Line Scroll & Vertical Cell Scroll
// ---------------------------------------------------------------------------

/// Scanline interval between consecutive entries in a VDP2 line scroll table (`SCRCTL.LSS`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum LineScrollInterval {
    Lines1 = 0,
    Lines2 = 1,
    Lines4 = 2,
    Lines8 = 3,
}

/// Configuration for per-scanline horizontal/vertical scroll and horizontal zoom.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LineScrollConfig {
    pub enable_x: bool,
    pub enable_y: bool,
    pub enable_zoom_x: bool,
    pub interval: LineScrollInterval,
}

impl Default for LineScrollConfig {
    fn default() -> Self {
        Self {
            enable_x: false,
            enable_y: false,
            enable_zoom_x: false,
            interval: LineScrollInterval::Lines1,
        }
    }
}

/// Configures line scroll for `Plane::Nbg0` or `Plane::Nbg1` (`SCRCTL`, `LSTA0U/L`, `LSTA1U/L`).
///
/// Preserves the plane's vertical cell scroll enable bit (`VCSC`).
pub fn set_line_scroll(
    plane: Plane,
    cfg: &LineScrollConfig,
    bank: VramBank,
    byte_offset: usize,
) {
    let bits = (if cfg.enable_x { 1u16 << 1 } else { 0 })
        | (if cfg.enable_y { 1u16 << 2 } else { 0 })
        | (if cfg.enable_zoom_x { 1u16 << 3 } else { 0 })
        | (((cfg.interval as u16) & 0x03) << 4);
    let (upper, lower) = vram_table_word_addr(bank, byte_offset, 0x0001_FFFC);

    match plane {
        Plane::Nbg0 => {
            // Preserve N0VCSC (bit 0) and all NBG1 bits (15:8).
            let scr = (read_reg(REG_SCRCTL) & 0xFF01) | bits;
            write_reg(REG_SCRCTL, scr);
            write_reg(REG_LSTA0U, upper);
            write_reg(REG_LSTA0L, lower & 0xFFFE);
        }
        Plane::Nbg1 => {
            // Preserve N1VCSC (bit 8) and all NBG0 bits (7:0).
            let scr = (read_reg(REG_SCRCTL) & 0x01FF) | (bits << 8);
            write_reg(REG_SCRCTL, scr);
            write_reg(REG_LSTA1U, upper);
            write_reg(REG_LSTA1L, lower & 0xFFFE);
        }
        _ => {}
    }
}

/// Uploads horizontal-only line scroll entries (`dx` per line, 4 bytes/entry).
pub fn upload_line_scroll_x(bank: VramBank, byte_offset: usize, dx: &[Fix16]) {
    let base = bank.base_addr() + (byte_offset & !3);
    for (i, &v) in dx.iter().enumerate() {
        unsafe { write_volatile((base + i * 4) as *mut u32, v.0 as u32) };
    }
}

/// Uploads interleaved horizontal and vertical line scroll entries (`dx`, `dy`, 8 bytes/entry).
pub fn upload_line_scroll_xy(bank: VramBank, byte_offset: usize, dx: &[Fix16], dy: &[Fix16]) {
    let base = bank.base_addr() + (byte_offset & !3);
    let count = dx.len().min(dy.len());
    for i in 0..count {
        let addr = base + i * 8;
        unsafe {
            write_volatile(addr as *mut u32, dx[i].0 as u32);
            write_volatile((addr + 4) as *mut u32, dy[i].0 as u32);
        }
    }
}

/// Uploads interleaved horizontal scroll, vertical scroll, and horizontal zoom entries
/// (`dx`, `dy`, `zx`, 12 bytes/entry).
pub fn upload_line_scroll_xyz(
    bank: VramBank,
    byte_offset: usize,
    dx: &[Fix16],
    dy: &[Fix16],
    zx: &[Fix16],
) {
    let base = bank.base_addr() + (byte_offset & !3);
    let count = dx.len().min(dy.len()).min(zx.len());
    for i in 0..count {
        let addr = base + i * 12;
        unsafe {
            write_volatile(addr as *mut u32, dx[i].0 as u32);
            write_volatile((addr + 4) as *mut u32, dy[i].0 as u32);
            write_volatile((addr + 8) as *mut u32, zx[i].0 as u32);
        }
    }
}

/// Enables/disables vertical cell scroll for `NBG0`/`NBG1` (`SCRCTL` bits 0/8) and sets
/// the table address (`VCSTAU=0x009C`, `VCSTAL=0x009E`), preserving line scroll bits.
pub fn set_vertical_cell_scroll(nbg0: bool, nbg1: bool, bank: VramBank, byte_offset: usize) {
    let bits = (if nbg0 { 1u16 << 0 } else { 0 }) | (if nbg1 { 1u16 << 8 } else { 0 });
    write_reg(REG_SCRCTL, (read_reg(REG_SCRCTL) & 0xFEFE) | bits);
    let (upper, lower) = vram_table_word_addr(bank, byte_offset, 0x0001_FFFC);
    write_reg(REG_VCSTAU, upper);
    write_reg(REG_VCSTAL, lower & 0xFFFE);
}

/// Uploads per-column vertical cell scroll offsets (`Fix16`, 4 bytes/entry) via 32-bit writes.
pub fn upload_vcs_table(bank: VramBank, byte_offset: usize, dy: &[Fix16]) {
    let base = bank.base_addr() + (byte_offset & !3);
    for (i, &v) in dy.iter().enumerate() {
        unsafe { write_volatile((base + i * 4) as *mut u32, v.0 as u32) };
    }
}

// ---------------------------------------------------------------------------
// Line Color Screen
// ---------------------------------------------------------------------------

/// Sets the Line Color Screen CRAM-index table address (`LCTAU=0x00A8`, `LCTAL=0x00AA`).
pub fn set_line_color_table(bank: VramBank, byte_offset: usize, per_line: bool) {
    let (upper, lower) = vram_table_word_addr(bank, byte_offset, 0x0001_FFFE);
    let mode = if per_line { 0x8000 } else { 0x0000 };
    write_reg(REG_LCTAU, mode | upper);
    write_reg(REG_LCTAL, lower);
}

/// Enables line color screen insertion per plane (`LNCLEN=0x00E8`, `LNCL_*` mask bits 5:0).
#[inline(always)]
pub fn set_line_color_enable(plane_mask: u16) {
    write_reg(REG_LNCLEN, plane_mask & 0x003F);
}

/// Uploads 16-bit CRAM color indices (`0..=2047`) for the Line Color Screen table.
pub fn upload_line_color_table(bank: VramBank, byte_offset: usize, cram_indices: &[u16]) {
    let base = bank.base_addr() + (byte_offset & !1);
    for (i, &idx) in cram_indices.iter().enumerate() {
        unsafe { write_volatile((base + i * 2) as *mut u16, idx & 0x07FF) };
    }
}

// ---------------------------------------------------------------------------
// Hardware Color Calculation (Alpha Blending)
// ---------------------------------------------------------------------------

/// Color calculation combining mode (`CCCTL.CCMD`, bit 8).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ColorCalcMode {
    /// Blend using the ratio register (`top * (32 - r) + second * r`) / 32.
    Ratio = 0,
    /// Add top and second pixel RGB channels directly (`Add as is`).
    AddAsIs = 1,
}

/// Configures color calculation mode (`CCMD`), ratio selection (`CCRTMD`: `false` = top
/// screen ratio, `true` = second screen ratio), and extended color calculation (`EXCCEN`).
/// Preserves enable bits 6:0 and gradation bits 15:12.
#[inline]
pub fn set_color_calc_control(mode: ColorCalcMode, use_second_ratio: bool, extended: bool) {
    let ctrl = ((mode as u16) << 8)
        | (if use_second_ratio { 1u16 << 9 } else { 0 })
        | (if extended { 1u16 << 10 } else { 0 });
    write_reg(REG_CCCTL, (read_reg(REG_CCCTL) & 0xF87F) | ctrl);
}

/// Sets per-plane color calculation enable bits (`CCCTL` bits 6:0, `CC_*` mask),
/// preserving mode/control bits 15:8.
#[inline(always)]
pub fn set_color_calc_enable(plane_mask: u16) {
    write_reg(REG_CCCTL, (read_reg(REG_CCCTL) & 0xFF80) | (plane_mask & 0x007F));
}

/// Sets a plane's 5-bit color calculation ratio (`0..=31`).
///
/// On VDP2, `0` selects `32:0` (100% top / 0% second), `16` selects `16:16` (50/50),
/// and `31` selects `1:31` (mostly second).
pub fn set_color_calc_ratio(plane: Plane, ratio_0_to_31: u8) {
    let r = ratio_0_to_31.min(31) as u16;
    match plane {
        Plane::Nbg0 => write_reg(REG_CCRNA, (read_reg(REG_CCRNA) & 0xFFE0) | r),
        Plane::Nbg1 => write_reg(REG_CCRNA, (read_reg(REG_CCRNA) & 0xE0FF) | (r << 8)),
        Plane::Nbg2 => write_reg(REG_CCRNB, (read_reg(REG_CCRNB) & 0xFFE0) | r),
        Plane::Nbg3 => write_reg(REG_CCRNB, (read_reg(REG_CCRNB) & 0xE0FF) | (r << 8)),
        Plane::Rbg0 | Plane::Rbg1 => write_reg(REG_CCRR, (read_reg(REG_CCRR) & 0xFFE0) | r),
        Plane::Lncl => write_reg(REG_CCRLB, (read_reg(REG_CCRLB) & 0xFFE0) | r),
        Plane::Back => write_reg(REG_CCRLB, (read_reg(REG_CCRLB) & 0xE0FF) | (r << 8)),
        Plane::Sprite => set_sprite_color_calc_ratio(0, ratio_0_to_31),
    }
}

/// Sets sprite color calculation ratio register `reg_0_to_7` (`CCRSA..CCRSD`, `0x0100..0x0106`).
pub fn set_sprite_color_calc_ratio(reg_0_to_7: u8, ratio_0_to_31: u8) {
    if reg_0_to_7 >= 8 {
        return;
    }
    let r = ratio_0_to_31.min(31) as u16;
    let addr = REG_CCRSA + ((reg_0_to_7 >> 1) as usize) * 2;
    let cur = read_reg(addr);
    let next = if (reg_0_to_7 & 1) == 0 {
        (cur & 0xFFE0) | r
    } else {
        (cur & 0xE0FF) | (r << 8)
    };
    write_reg(addr, next);
}

// ---------------------------------------------------------------------------
// Special Functions & Sprite Control
// ---------------------------------------------------------------------------

/// Sets the Special Function Code Select register (`SFSEL=0x0024`, bits 4:0).
#[inline(always)]
pub fn set_special_func_select(value: u16) {
    write_reg(REG_SFSEL, value & 0x001F);
}

/// Sets Special Function Codes A (bits 7:0) and B (bits 15:8) (`SFCODE=0x0026`).
#[inline(always)]
pub fn set_special_func_code(code_a: u8, code_b: u8) {
    write_reg(REG_SFCODE, (code_a as u16) | ((code_b as u16) << 8));
}

/// Returns the shadowed `SPCTL` (`0x00E0`) value.
#[inline(always)]
pub fn sprite_control() -> u16 {
    read_reg(REG_SPCTL)
}

/// Writes the Sprite Control register (`SPCTL=0x00E0`) directly.
#[inline(always)]
pub fn set_sprite_control(value: u16) {
    write_reg(REG_SPCTL, value);
}

/// Sets VDP2 sprite type (`SPCTL` bits 3:0, `0..=15`), preserving all other bits.
#[inline]
pub fn set_sprite_type(sp_type: u8) {
    write_reg(REG_SPCTL, (read_reg(REG_SPCTL) & 0xFFF0) | ((sp_type & 0x0F) as u16));
}

/// Enables/disables mixed RGB + palette sprites (`SPCTL.SPCLMD`, bit 5).
#[inline]
pub fn set_sprite_color_mode_mixed(mixed: bool) {
    let cur = read_reg(REG_SPCTL) & !(1 << 5);
    write_reg(REG_SPCTL, if mixed { cur | (1 << 5) } else { cur });
}

/// Enables/disables the VDP1 sprite window bit in VDP2 (`SPCTL.SPWINEN`, bit 4).
#[inline]
pub fn set_sprite_window_enable(enabled: bool) {
    let cur = read_reg(REG_SPCTL) & !(1 << 4);
    write_reg(REG_SPCTL, if enabled { cur | (1 << 4) } else { cur });
}

/// Sets sprite color calculation condition (`SPCCCS`, bits 13:12) and priority number
/// (`SPCCN`, bits 10:8) in `SPCTL`.
#[inline]
pub fn set_sprite_cc_condition(cond: u8, prio_num: u8) {
    let bits = (((cond & 0x03) as u16) << 12) | (((prio_num & 0x07) as u16) << 8);
    write_reg(REG_SPCTL, (read_reg(REG_SPCTL) & 0xC8FF) | bits);
}

/// Writes the Shadow Control register (`SDCTL=0x00E2`).
#[inline(always)]
pub fn set_shadow_control(value: u16) {
    write_reg(REG_SDCTL, value);
}

/// Sets CRAM address offsets for `NBG0..NBG3` (`CRAOFA=0x00E4`, 3 bits each).
#[inline(always)]
pub fn set_cram_offset_a(nbg0: u8, nbg1: u8, nbg2: u8, nbg3: u8) {
    let val = ((nbg0 & 0x07) as u16)
        | (((nbg1 & 0x07) as u16) << 4)
        | (((nbg2 & 0x07) as u16) << 8)
        | (((nbg3 & 0x07) as u16) << 12);
    write_reg(REG_CRAOFA, val);
}

/// Sets CRAM address offsets for `RBG0` and sprites (`CRAOFB=0x00E6`, 3 bits each).
#[inline(always)]
pub fn set_cram_offset_b(rbg0: u8, sprite: u8) {
    let val = ((rbg0 & 0x07) as u16) | (((sprite & 0x07) as u16) << 4);
    write_reg(REG_CRAOFB, val);
}

/// Writes the raw Special Priority Mode register (`SFPRMD=0x00EA`).
#[inline(always)]
pub fn set_special_priority_mode_raw(value: u16) {
    write_reg(REG_SFPRMD, value & 0x03FF);
}

/// Sets the 2-bit special priority mode (`0..=3`) for a scroll plane (`SFPRMD=0x00EA`).
pub fn set_special_priority_mode(plane: Plane, mode: u8) {
    let m = (mode & 0x03) as u16;
    let shift = match plane {
        Plane::Nbg0 => 0,
        Plane::Nbg1 => 2,
        Plane::Nbg2 => 4,
        Plane::Nbg3 => 6,
        Plane::Rbg0 | Plane::Rbg1 => 8,
        Plane::Lncl | Plane::Sprite | Plane::Back => return,
    };
    let mask = !(0x03u16 << shift);
    write_reg(REG_SFPRMD, (read_reg(REG_SFPRMD) & mask) | (m << shift));
}

/// Writes the raw Special Color Calculation Mode register (`SFCCMD=0x00EE`).
#[inline(always)]
pub fn set_special_color_calc_mode_raw(value: u16) {
    write_reg(REG_SFCCMD, value & 0x03FF);
}

/// Sets the 2-bit special color calculation mode (`0..=3`) for a scroll plane (`SFCCMD=0x00EE`).
pub fn set_special_color_calc_mode(plane: Plane, mode: u8) {
    let m = (mode & 0x03) as u16;
    let shift = match plane {
        Plane::Nbg0 => 0,
        Plane::Nbg1 => 2,
        Plane::Nbg2 => 4,
        Plane::Nbg3 => 6,
        Plane::Rbg0 | Plane::Rbg1 => 8,
        Plane::Lncl | Plane::Sprite | Plane::Back => return,
    };
    let mask = !(0x03u16 << shift);
    write_reg(REG_SFCCMD, (read_reg(REG_SFCCMD) & mask) | (m << shift));
}

// ---------------------------------------------------------------------------
// VDP2 Windows (W0, W1, Line Window, Sprite Window)
// ---------------------------------------------------------------------------

/// Hardware rectangular / line window selector.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WindowId {
    W0,
    W1,
}

/// Active region selection for a window (`WCTLA..WCTLD` `A` bit).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WindowArea {
    Inside = 0,
    Outside = 1,
}

/// Combining logic between enabled windows on a plane (`WCTLA..WCTLD` `LOG` bit).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WindowLogic {
    Or = 0,
    And = 1,
}

/// Target layer selector for [`set_plane_window`] (`WCTLA..WCTLD`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WindowTarget {
    Nbg0,
    Nbg1,
    Nbg2,
    Nbg3,
    Rbg0,
    Sprite,
    RotationParam,
    ColorCalc,
}

/// Sets window rectangle coordinates (`WPSX/WPSY/WPEX/WPEY`).
///
/// Horizontal coordinates are doubled (`x << 1`) as required by VDP2 in normal 320/352-pixel
/// resolutions.
pub fn set_window_rect(id: WindowId, x0: u16, y0: u16, x1: u16, y1: u16) {
    let sx = (x0 << 1) & 0x03FF;
    let ex = (x1 << 1) & 0x03FF;
    let sy = y0 & 0x01FF;
    let ey = y1 & 0x01FF;
    match id {
        WindowId::W0 => {
            write_reg(REG_WPSX0, sx);
            write_reg(REG_WPSY0, sy);
            write_reg(REG_WPEX0, ex);
            write_reg(REG_WPEY0, ey);
        }
        WindowId::W1 => {
            write_reg(REG_WPSX1, sx);
            write_reg(REG_WPSY1, sy);
            write_reg(REG_WPEX1, ex);
            write_reg(REG_WPEY1, ey);
        }
    }
}

/// Configures the Line Window table pointer and enable bit (`LWTA0U/L`, `LWTA1U/L`).
pub fn set_line_window_table(id: WindowId, enabled: bool, bank: VramBank, byte_offset: usize) {
    let (upper, lower) = vram_table_word_addr(bank, byte_offset, 0x0001_FFFC);
    let u = (if enabled { 0x8000 } else { 0 }) | upper;
    let l = lower & 0xFFFE;
    match id {
        WindowId::W0 => {
            write_reg(REG_LWTA0U, u);
            write_reg(REG_LWTA0L, l);
        }
        WindowId::W1 => {
            write_reg(REG_LWTA1U, u);
            write_reg(REG_LWTA1L, l);
        }
    }
}

/// Uploads per-scanline `(start_x, end_x)` spans to a VDP2 Line Window table in VRAM.
///
/// Both `start_x` and `end_x` are doubled (`x << 1`) for normal 320/352-pixel resolutions
/// and written using strictly 16-bit volatile writes.
pub fn upload_line_window_table(bank: VramBank, byte_offset: usize, spans: &[(u16, u16)]) {
    let base = bank.base_addr() + (byte_offset & !3);
    for (i, &(x0, x1)) in spans.iter().enumerate() {
        let addr = base + i * 4;
        unsafe {
            write_volatile(addr as *mut u16, (x0 << 1) & 0x03FF);
            write_volatile((addr + 2) as *mut u16, (x1 << 1) & 0x03FF);
        }
    }
}

/// Configures `W0`, `W1`, and Sprite Window enables, inside/outside areas, and OR/AND logic
/// for `target` (`WCTLA..WCTLD`, `0x00D0..0x00D6`).
pub fn set_plane_window(
    target: WindowTarget,
    w0: Option<WindowArea>,
    w1: Option<WindowArea>,
    sprite_win: Option<WindowArea>,
    logic: WindowLogic,
) {
    let mut byte = (logic as u16) << 7;
    if let Some(area) = w0 {
        byte |= (1 << 1) | (area as u16);
    }
    if let Some(area) = w1 {
        byte |= (1 << 3) | ((area as u16) << 2);
    }
    if let Some(area) = sprite_win {
        byte |= (1 << 5) | ((area as u16) << 4);
    }

    let (reg, high_byte) = match target {
        WindowTarget::Nbg0 => (REG_WCTLA, false),
        WindowTarget::Nbg1 => (REG_WCTLA, true),
        WindowTarget::Nbg2 => (REG_WCTLB, false),
        WindowTarget::Nbg3 => (REG_WCTLB, true),
        WindowTarget::Rbg0 => (REG_WCTLC, false),
        WindowTarget::Sprite => (REG_WCTLC, true),
        WindowTarget::RotationParam => (REG_WCTLD, false),
        WindowTarget::ColorCalc => (REG_WCTLD, true),
    };
    let cur = read_reg(reg);
    let next = if high_byte {
        (cur & 0x00FF) | (byte << 8)
    } else {
        (cur & 0xFF00) | byte
    };
    write_reg(reg, next);
}

// ---------------------------------------------------------------------------
// RBG0/RBG1 Rotation Parameter B & Coefficient Table (Mode 7)
// ---------------------------------------------------------------------------

/// `RBG0` Rotation Parameter selection mode (`RPMD=0x00B0`, bits 1:0).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum RpMode {
    ParamA = 0,
    ParamB = 1,
    CoeffSwitch = 2,
    WindowSwitch = 3,
}

/// Coefficient table entry width (`KTCTL.RAKDBS` / `RBKDBS`).
///
/// On Sega Saturn VDP2 hardware (`ST-058` `1800B4H`), `0` selects 2-word (32-bit) entries
/// and `1` selects 1-word (16-bit) entries.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum CoeffDataSize {
    Bits32 = 0,
    Bits16 = 1,
}

/// Tracks whether Parameter A's 32-bit coefficient table resides in the upper 128 KiB half
/// (`A1`/`B1`, offset `+0x20000`) of the 256 KiB `KTAOF` block (`VRAM-A`/`VRAM-B`).
static mut COEFF_A_HALF_OFFSET: usize = 0;

/// Coefficient table interpretation mode (`KTCTL.RAKMD` / `RBKMD`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum CoeffMode {
    ScaleXY = 0,
    ScaleX = 1,
    ScaleY = 2,
    ViewpointXp = 3,
}

/// Sets the Rotation Parameter mode for `RBG0` (`RPMD=0x00B0`).
#[inline(always)]
pub fn set_rbg0_rp_mode(mode: RpMode) {
    write_reg(REG_RPMD, (mode as u16) & 0x03);
}

/// Writes the Rotation Parameter Read Control register (`RPRCTL=0x00B2`).
#[inline(always)]
pub fn set_rbg0_rp_read_control(value: u16) {
    write_reg(REG_RPRCTL, value);
}

/// Sets the 64 KiB block offsets for Rotation Parameter A and B coefficient tables
/// (`KTAOF=0x00B6`: bits 2:0 = A, bits 10:8 = B).
#[inline(always)]
pub fn set_rbg0_coeff_offset(param_a_block: u8, param_b_block: u8) {
    let val = ((param_a_block & 0x07) as u16) | (((param_b_block & 0x07) as u16) << 8);
    write_reg(REG_KTAOF, val);
}

/// Sets the screen-over replacement pattern name data for Parameter A (`OVPNRA=0x00B8`)
/// or Parameter B (`OVPNRB=0x00BA`).
#[inline(always)]
pub fn set_rbg0_over_pattern(param_b: bool, pnd: u16) {
    write_reg(if param_b { REG_OVPNRB } else { REG_OVPNRA }, pnd);
}

/// Configures the `RPTA` base address (`RPTAU/RPTAL`, 128-byte aligned for combined A/B tables)
/// and sets the screen-over mode for Rotation Parameter B (`PLSZ` bits 15:14).
///
/// On Saturn VDP2 hardware, Parameter A resides at `base + 0x00` and Parameter B resides at
/// `base + 0x80`. Use [`upload_rbg0_rp_table_b`] to write Parameter B.
pub fn set_rbg0_rp_table_b(bank: VramBank, base_offset: usize, screen_over: ScreenOverMode) {
    let plsz = (read_reg(REG_PLSZ) & 0x3FFF) | (((screen_over as u16) & 0x03) << 14);
    write_reg(REG_PLSZ, plsz);
    write_reg(REG_RPTAU, bank as u16);
    write_reg(REG_RPTAL, (((base_offset & !0x7F) >> 1) & 0xFFFE) as u16);
}

/// Copies a 96-byte [`RotationParams`] table for Rotation Parameter B to `base_offset + 0x80`.
pub fn upload_rbg0_rp_table_b(bank: VramBank, base_offset: usize, params: &RotationParams) {
    let dst = bank.base_addr() + (base_offset & !0x7F) + 0x80;
    let src = params as *const RotationParams as *const u32;
    for i in 0..24 {
        unsafe {
            write_volatile((dst + i * 4) as *mut u32, *src.add(i));
        }
    }
}

/// Configures the coefficient table settings in `KTCTL` (`0x00B4`) and block offset in
/// `KTAOF` (`0x00B6`) for Rotation Parameter A (`param_b = false`) or B (`param_b = true`).
///
/// Per `ST-058`, 2-word (`Bits32`) tables address 256 KiB (`0x40000`) blocks via `KTAOF`
/// (`0` = VRAM-A `A0`/`A1`, `1` = VRAM-B `B0`/`B1`) with 16-bit `KAst` integer indexing across
/// that 256 KiB half; 1-word (`Bits16`) tables address 128 KiB (`0x20000`) banks directly.
pub fn set_rbg0_coeff_table(
    param_b: bool,
    enabled: bool,
    data_size: CoeffDataSize,
    mode: CoeffMode,
    line_color_enable: bool,
    bank: VramBank,
    byte_offset: usize,
) {
    let kt = (if enabled { 1u16 << 0 } else { 0 })
        | ((data_size as u16) << 1)
        | (((mode as u16) & 0x03) << 2)
        | (if line_color_enable { 1u16 << 4 } else { 0 });
    let full = ((bank as usize) << 17) | (byte_offset & 0x0001_FFFF);
    let block = match data_size {
        CoeffDataSize::Bits32 => (full >> 18) as u16 & 0x07,
        CoeffDataSize::Bits16 => (full >> 17) as u16 & 0x07,
    };

    if !param_b {
        let half = if data_size == CoeffDataSize::Bits32 {
            ((bank as usize) & 1) << 17
        } else {
            0
        };
        unsafe { *(&raw mut COEFF_A_HALF_OFFSET) = half };
    }

    let cur_kt = read_reg(REG_KTCTL);
    let cur_of = read_reg(REG_KTAOF);
    if param_b {
        write_reg(REG_KTCTL, (cur_kt & 0x00FF) | (kt << 8));
        write_reg(REG_KTAOF, (cur_of & 0xF8FF) | (block << 8));
    } else {
        write_reg(REG_KTCTL, (cur_kt & 0xFF00) | kt);
        write_reg(REG_KTAOF, (cur_of & 0xFFF8) | block);
    }
}

/// Uploads 32-bit coefficient table entries to VDP2 VRAM (`4`-byte aligned).
pub fn upload_rbg0_coeff_32(bank: VramBank, byte_offset: usize, coeffs: &[u32]) {
    let base = bank.base_addr() + (byte_offset & !3);
    for (i, &c) in coeffs.iter().enumerate() {
        unsafe { write_volatile((base + i * 4) as *mut u32, c) };
    }
}

/// Uploads 16-bit coefficient table entries to VDP2 VRAM (`2`-byte aligned).
pub fn upload_rbg0_coeff_16(bank: VramBank, byte_offset: usize, coeffs: &[u16]) {
    let base = bank.base_addr() + (byte_offset & !1);
    for (i, &c) in coeffs.iter().enumerate() {
        unsafe { write_volatile((base + i * 2) as *mut u16, c) };
    }
}

/// Builds a per-scanline 32-bit VDP2 coefficient table for a Mode-7 style ground plane.
///
/// Scanlines at or above `horizon_y` are marked transparent (`0x8000_0000`, bit 31 set).
/// Scanlines below `horizon_y` store `cam_height * scale / (y - horizon_y)` in positive
/// signed 24-bit `8.16` format clamped to `0..=0x007F_FFFF`.
pub fn build_mode7_perspective_coeffs(
    out: &mut [u32],
    horizon_y: i32,
    cam_height: Fix16,
    scale: Fix16,
) {
    let numer = (cam_height.0 as i64) * (scale.0 as i64);
    for (y, slot) in out.iter_mut().enumerate() {
        let dy = (y as i32) - horizon_y;
        if dy <= 0 {
            *slot = 0x8000_0000;
        } else {
            let denom = (dy as i64) << 16;
            let k = numer / denom;
            let clamped = if k < 0 {
                0
            } else if k > 0x007F_FFFF {
                0x007F_FFFF
            } else {
                k
            };
            *slot = clamped as u32;
        }
    }
}

/// Builds a [`RotationParams`] table for a Mode-7 perspective ground plane driven by a
/// per-scanline 32-bit [`CoeffMode::ScaleXY`] coefficient table starting at `coeff_byte_offset`
/// (bank-relative or full 256 KiB VRAM-half offset; combines the `A1`/`B1` half-offset recorded
/// by [`set_rbg0_coeff_table`]).
///
/// Uses `pz = -128` (`zst - pz = 128`) with the heading mapped through `mat_c/mat_f` so depth
/// stays constant before per-scanline coefficient scaling.
pub fn mode7_ground_params(
    screen_w: i16,
    horizon_y: i16,
    cam_x: Fix16,
    cam_y: Fix16,
    angle: u8,
    fov_scale: Fix16,
    coeff_byte_offset: usize,
) -> RotationParams {
    let c = Fix16::cos(angle) * fov_scale;
    let s = Fix16::sin(angle) * fov_scale;
    let offset_in_half = if coeff_byte_offset >= 0x20000 {
        coeff_byte_offset & 0x0003_FFFF
    } else {
        let half = unsafe { *(&raw const COEFF_A_HALF_OFFSET) };
        half | (coeff_byte_offset & 0x0001_FFFF)
    };
    let entry_index = (offset_in_half >> 2) as u32;
    RotationParams {
        xst: 0,
        yst: 0,
        zst: 0,
        delta_xst: 0,
        delta_yst: 0x0001_0000,
        delta_x: 0x0001_0000,
        delta_y: 0,
        mat_a: c.0,
        mat_b: 0,
        mat_c: (-s).0,
        mat_d: s.0,
        mat_e: 0,
        mat_f: c.0,
        px: screen_w >> 1,
        py: horizon_y,
        pz: -128,
        _pad0: 0,
        cx: 0,
        cy: 0,
        cz: 0,
        _pad1: 0,
        mx: cam_x.0,
        my: cam_y.0,
        kx: 0x0001_0000,
        ky: 0x0001_0000,
        kast: entry_index << 16,
        delta_kast: 0x0001_0000,
        delta_kax: 0,
    }
}
