//! VDP2 display processor driver (multi-layer NBG0/NBG1/NBG2/NBG3/RBG0/RBG1 bitmaps & cells,
//! CRAM, per-line Back Screen, rotation parameters, windows, line scroll, color calculation,
//! mosaic, color offset, and sprite mixing).

pub mod alloc;
pub mod cell;
pub mod effects;

use crate::gamemath::{Fix16, Rgb1555};
use core::mem::size_of;
use core::ptr::{read_volatile, write_volatile};

pub const VDP2_VRAM_BASE: usize = 0x25E0_0000;
pub const VDP2_BACK_TABLE: usize = VDP2_VRAM_BASE + 0x0004_0000; // Default: Bank B0
pub const VDP2_CRAM_BASE: usize = 0x25F0_0000;
pub const VDP2_IOREG_BASE: usize = 0x25F8_0000;

pub const BITMAP_STRIDE: usize = 512;

const REG_TVMD: usize = 0x0000;
const REG_TVSTAT: usize = 0x0004;
const REG_RAMCTL: usize = 0x000E;
const REG_CYCA0L: usize = 0x0010;
const REG_CYCA0U: usize = 0x0012;
const REG_CYCA1L: usize = 0x0014;
const REG_CYCA1U: usize = 0x0016;
const REG_CYCB0L: usize = 0x0018;
const REG_CYCB0U: usize = 0x001A;
const REG_CYCB1L: usize = 0x001C;
const REG_CYCB1U: usize = 0x001E;
const REG_BGON: usize = 0x0020;
const REG_MZCTL: usize = 0x0022;
const REG_CHCTLA: usize = 0x0028;
const REG_CHCTLB: usize = 0x002A;
const REG_BMPNA: usize = 0x002C;
const REG_BMPNB: usize = 0x002E;
const REG_PLSZ: usize = 0x003A;
const REG_MPOFN: usize = 0x003C;
const REG_MPOFR: usize = 0x003E;
const REG_SCXIN0: usize = 0x0070;
const REG_SCXDN0: usize = 0x0072;
const REG_SCYIN0: usize = 0x0074;
const REG_SCYDN0: usize = 0x0076;
const REG_ZMXIN0: usize = 0x0078;
const REG_ZMXDN0: usize = 0x007A;
const REG_ZMYIN0: usize = 0x007C;
const REG_ZMYDN0: usize = 0x007E;
const REG_SCXIN1: usize = 0x0080;
const REG_SCXDN1: usize = 0x0082;
const REG_SCYIN1: usize = 0x0084;
const REG_SCYDN1: usize = 0x0086;
const REG_ZMXIN1: usize = 0x0088;
const REG_ZMXDN1: usize = 0x008A;
const REG_ZMYIN1: usize = 0x008C;
const REG_ZMYDN1: usize = 0x008E;
const REG_ZMCTL: usize = 0x0098;
const REG_BKTAU: usize = 0x00AC;
const REG_BKTAL: usize = 0x00AE;
const REG_RPMD: usize = 0x00B0;
const REG_RPRCTL: usize = 0x00B2;
const REG_KTCTL: usize = 0x00B4;
const REG_RPTAU: usize = 0x00BC;
const REG_RPTAL: usize = 0x00BE;
const REG_SPCTL: usize = 0x00E0;
const REG_PRISA: usize = 0x00F0;
const REG_PRISB: usize = 0x00F2;
const REG_PRISC: usize = 0x00F4;
const REG_PRISD: usize = 0x00F6;
const REG_PRINA: usize = 0x00F8;
const REG_PRINB: usize = 0x00FA;
const REG_PRIR: usize = 0x00FC;
const REG_CLOFEN: usize = 0x0110;
const REG_CLOFSL: usize = 0x0112;
const REG_COAR: usize = 0x0114;
const REG_COAG: usize = 0x0116;
const REG_COAB: usize = 0x0118;
const REG_COBR: usize = 0x011A;
const REG_COBG: usize = 0x011C;
const REG_COBB: usize = 0x011E;

const TVSTAT_PAL: u16 = 0x0001;
const TVSTAT_ODD: u16 = 0x0002;
const TVSTAT_VBLANK: u16 = 0x0008;

pub const HIRES_BITMAP_STRIDE: usize = 1024;
pub const HIRES_BITMAP_HEIGHT: usize = 512;

pub const BGON_NBG0: u16 = 0x0001;
pub const BGON_NBG1: u16 = 0x0002;
pub const BGON_NBG2: u16 = 0x0004;
pub const BGON_NBG3: u16 = 0x0008;
pub const BGON_RBG0: u16 = 0x0010;
pub const BGON_RBG1: u16 = 0x0020;
pub const BGON_NBG0_OPAQUE: u16 = 0x0100;
pub const BGON_NBG1_OPAQUE: u16 = 0x0200;
pub const BGON_NBG2_OPAQUE: u16 = 0x0400;
pub const BGON_NBG3_OPAQUE: u16 = 0x0800;
pub const BGON_RBG0_OPAQUE: u16 = 0x1000;
pub const BGON_RBG1_OPAQUE: u16 = 0x2000;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Resolution {
    Res320x224,
    Res352x224,
    Res320x240,
    Res352x240,
    Res640x448i,
    Res704x448i,
    Res640x480i,
    Res704x480i,
}

impl Resolution {
    pub const fn width(self) -> usize {
        match self {
            Resolution::Res320x224 | Resolution::Res320x240 => 320,
            Resolution::Res352x224 | Resolution::Res352x240 => 352,
            Resolution::Res640x448i | Resolution::Res640x480i => 640,
            Resolution::Res704x448i | Resolution::Res704x480i => 704,
        }
    }

    pub const fn height(self) -> usize {
        match self {
            Resolution::Res320x224 | Resolution::Res352x224 => 224,
            Resolution::Res320x240 | Resolution::Res352x240 => 240,
            Resolution::Res640x448i | Resolution::Res704x448i => 448,
            Resolution::Res640x480i | Resolution::Res704x480i => 480,
        }
    }

    pub const fn is_hires(self) -> bool {
        matches!(
            self,
            Resolution::Res640x448i
                | Resolution::Res704x448i
                | Resolution::Res640x480i
                | Resolution::Res704x480i
        )
    }

    pub const fn is_interlace(self) -> bool {
        self.is_hires()
    }

    const fn tvmd_bits(self) -> u16 {
        match self {
            Resolution::Res320x224 => 0x0000,
            Resolution::Res352x224 => 0x0001,
            Resolution::Res320x240 => 0x0010,
            Resolution::Res352x240 => 0x0011,
            Resolution::Res640x448i => 0x00C2,
            Resolution::Res704x448i => 0x00C3,
            Resolution::Res640x480i => 0x00D2,
            Resolution::Res704x480i => 0x00D3,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum VramBank {
    A0 = 0,
    A1 = 1,
    B0 = 2,
    B1 = 3,
}

impl VramBank {
    #[inline(always)]
    pub const fn base_addr(self) -> usize {
        VDP2_VRAM_BASE + ((self as usize) << 17)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Plane {
    Nbg0,
    Nbg1,
    Nbg2,
    Nbg3,
    Rbg0,
    Rbg1,
    Lncl,
    Sprite,
    Back,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ColorCount {
    Pal16 = 0,
    Pal256 = 1,
    Pal2048 = 2,
    Rgb32768 = 3,
    Rgb16M = 4,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum BitmapSize {
    Size512x256 = 0x00,
    Size512x512 = 0x04,
    Size1024x256 = 0x08,
    Size1024x512 = 0x0C,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum VramUsage {
    None = 0,
    CoeffTable = 1,
    PatternName = 2,
    CharOrBitmap = 3,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum CramMode {
    Mode0Rgb555x1024 = 0,
    Mode1Rgb555x2048 = 1,
    Mode2Rgb888x1024 = 2,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ColorOffsetReg {
    A = 0,
    B = 1,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ScreenOverMode {
    Repeat = 0,
    CellRepeat = 1,
    DisplayTransparent = 2,
    Transparent = 3,
}

/// Exact 96-byte VDP2 Rotation Parameter Table (`RBG0` Parameter A/B).
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct RotationParams {
    pub xst: i32,
    pub yst: i32,
    pub zst: i32,
    pub delta_xst: i32,
    pub delta_yst: i32,
    pub delta_x: i32,
    pub delta_y: i32,
    pub mat_a: i32,
    pub mat_b: i32,
    pub mat_c: i32,
    pub mat_d: i32,
    pub mat_e: i32,
    pub mat_f: i32,
    pub px: i16,
    pub py: i16,
    pub pz: i16,
    pub _pad0: u16,
    pub cx: i16,
    pub cy: i16,
    pub cz: i16,
    pub _pad1: u16,
    pub mx: i32,
    pub my: i32,
    pub kx: i32,
    pub ky: i32,
    pub kast: u32,
    pub delta_kast: i32,
    pub delta_kax: i32,
}

const _: () = assert!(size_of::<RotationParams>() == 96);

impl RotationParams {
    pub const fn identity() -> Self {
        Self {
            xst: 0,
            yst: 0,
            zst: 0,
            delta_xst: 0,
            delta_yst: 0x0001_0000,
            delta_x: 0x0001_0000,
            delta_y: 0,
            mat_a: 0x0001_0000,
            mat_b: 0,
            mat_c: 0,
            mat_d: 0,
            mat_e: 0x0001_0000,
            mat_f: 0,
            px: 0,
            py: 0,
            pz: 0,
            _pad0: 0,
            cx: 0,
            cy: 0,
            cz: 0,
            _pad1: 0,
            mx: 0,
            my: 0,
            kx: 0x0001_0000,
            ky: 0x0001_0000,
            kast: 0,
            delta_kast: 0,
            delta_kax: 0,
        }
    }

    /// Builds a 2D affine rotation/scale/pan parameter table around center `(cx, cy)`.
    pub fn affine_2d(
        cx: i16,
        cy: i16,
        angle: u8,
        inv_scale_x: Fix16,
        inv_scale_y: Fix16,
        pan_x: Fix16,
        pan_y: Fix16,
    ) -> Self {
        let c = Fix16::cos(angle).0;
        let s = Fix16::sin(angle).0;
        Self {
            cx,
            cy,
            mat_a: c,
            mat_b: -s,
            mat_d: s,
            mat_e: c,
            kx: inv_scale_x.0,
            ky: inv_scale_y.0,
            mx: pan_x.0,
            my: pan_y.0,
            ..Self::identity()
        }
    }
}

static mut CUR_RES: Resolution = Resolution::Res320x224;
static mut BACK_TABLE_ADDR: usize = VDP2_BACK_TABLE;
static mut SHADOW_REGS: [u16; 144] = [0; 144];

#[inline(always)]
pub fn read_reg(offset: usize) -> u16 {
    // Only EXTEN/TVSTAT/VRSIZE/HCNT/VCNT are hardware-readable on VDP2; all others are write-only.
    match offset {
        0x0002 | REG_TVSTAT | 0x0006 | 0x0008 | 0x000A => unsafe {
            read_volatile((VDP2_IOREG_BASE + offset) as *const u16)
        },
        _ => {
            let idx = offset >> 1;
            if idx < 144 {
                unsafe { read_volatile(&raw const SHADOW_REGS[idx]) }
            } else {
                unsafe { read_volatile((VDP2_IOREG_BASE + offset) as *const u16) }
            }
        }
    }
}

#[inline(always)]
pub fn write_reg(offset: usize, value: u16) {
    let idx = offset >> 1;
    if idx < 144 {
        unsafe { write_volatile(&raw mut SHADOW_REGS[idx], value) };
    }
    unsafe { write_volatile((VDP2_IOREG_BASE + offset) as *mut u16, value) }
}

#[inline(always)]
pub fn resolution() -> Resolution {
    unsafe { *(&raw const CUR_RES) }
}

#[inline(always)]
pub fn screen_width() -> usize {
    resolution().width()
}

#[inline(always)]
pub fn screen_height() -> usize {
    resolution().height()
}

/// Resets VDP2 registers, configures either the default NBG0 512x256 RGB1555 bitmap (low-res)
/// or an NBG0 1024x512 8bpp RGB888 bitmap (hi-res interlace), plus Back Screen and VDP1 mixing.
pub fn init(res: Resolution) {
    unsafe {
        *(&raw mut CUR_RES) = res;
        *(&raw mut BACK_TABLE_ADDR) = VDP2_BACK_TABLE;
    }

    write_reg(REG_TVMD, 0x0000);
    while !is_vblank() {}

    // Clear all 144 VDP2 16-bit registers to remove stale BIOS configuration.
    let mut off = 0;
    while off < 0x0120 {
        write_reg(off, 0x0000);
        off += 2;
    }

    if res.is_hires() {
        setup_nbg0_hires_8bpp_bitmap(res);
        set_display(true);
        return;
    }

    // Partition VRAM-A into A0/A1 and VRAM-B into B0/B1.
    write_reg(REG_RAMCTL, 0x0300);

    // NBG0 reads bitmap from A0/A1 in T0..T3; T4..T7 and B0/B1 open to CPU.
    write_reg(REG_CYCA0L, 0x4444);
    write_reg(REG_CYCA0U, 0xFFFF);
    write_reg(REG_CYCA1L, 0x4444);
    write_reg(REG_CYCA1U, 0xFFFF);
    write_reg(REG_CYCB0L, 0xFFFF);
    write_reg(REG_CYCB0U, 0xFFFF);
    write_reg(REG_CYCB1L, 0xFFFF);
    write_reg(REG_CYCB1U, 0xFFFF);

    // NBG0 512x256 RGB1555 bitmap at bank A0 with 1.0x coordinate increments.
    write_reg(REG_CHCTLA, 0x0032);
    write_reg(REG_MPOFN, 0x0000);
    write_reg(REG_ZMXIN0, 0x0001);
    write_reg(REG_ZMYIN0, 0x0001);
    write_reg(REG_ZMXIN1, 0x0001);
    write_reg(REG_ZMYIN1, 0x0001);

    // Layer priorities: Back Screen (0) < VDP1 sprites (6) < NBG0 HUD (7).
    write_reg(REG_SPCTL, 0x0020); // SPCLMD=1 (RGB + palette), sprite type 0 (16bpp)
    write_reg(REG_PRISA, 0x0606); // Sprite priority regs 0 & 1 = 6
    write_reg(REG_PRISB, 0x0606);
    write_reg(REG_PRISC, 0x0606);
    write_reg(REG_PRISD, 0x0606);
    write_reg(REG_PRINA, 0x0007); // NBG0 priority = 7

    // Enable NBG0 with transparency preserved (N0TPON = 0 so 0x0000 reveals VDP1/Back).
    write_reg(REG_BGON, BGON_NBG0);

    // Per-line Back Screen color table in VRAM bank B0 (0x25E4_0000).
    write_reg(REG_BKTAU, 0x8000 | (VramBank::B0 as u16));
    write_reg(REG_BKTAL, 0x0000);

    clear_nbg0(Rgb1555::TRANSPARENT);
    set_solid_back_screen(Rgb1555::from_rgb(1, 2, 6));
    set_display(true);
}

#[inline(always)]
pub fn set_display(enabled: bool) {
    let base = resolution().tvmd_bits();
    let val = if enabled { base | 0x8000 } else { base };
    write_reg(REG_TVMD, val);
}

/// Switches the active VDP2 display resolution at VBlank while preserving the display enable bit.
#[inline]
pub fn set_resolution(res: Resolution) {
    let disp = (read_reg(REG_TVMD) & 0x8000) != 0;
    unsafe {
        *(&raw mut CUR_RES) = res;
    }
    let val = if disp { res.tvmd_bits() | 0x8000 } else { res.tvmd_bits() };
    write_reg(REG_TVMD, val);
}

#[inline(always)]
pub fn is_vblank() -> bool {
    (read_reg(REG_TVSTAT) & TVSTAT_VBLANK) != 0
}

#[inline(always)]
pub fn is_odd_field() -> bool {
    (read_reg(REG_TVSTAT) & TVSTAT_ODD) != 0
}

#[inline(always)]
pub fn is_pal() -> bool {
    (read_reg(REG_TVSTAT) & TVSTAT_PAL) != 0
}

#[inline(always)]
pub fn wait_vblank_in() {
    if (read_reg(REG_TVMD) & 0x8000) == 0 {
        return;
    }
    while is_vblank() {}
    while !is_vblank() {}
}

#[inline(always)]
pub fn wait_vblank_out() {
    if (read_reg(REG_TVMD) & 0x8000) == 0 {
        return;
    }
    while !is_vblank() {}
    while is_vblank() {}
}

/// Sets the VDP2 Color RAM mode (`RAMCTL` bits 13:12).
#[inline]
pub fn set_cram_mode(mode: CramMode) {
    let ramctl = (read_reg(REG_RAMCTL) & !0x3000) | (((mode as u16) & 0x03) << 12);
    write_reg(REG_RAMCTL, ramctl);
}

/// Writes a single 16-bit RGB1555 color into VDP2 CRAM (`index < 2048`).
#[inline(always)]
pub fn cram_write_rgb1555(index: usize, color: Rgb1555) {
    if index < 2048 {
        unsafe { write_volatile((VDP2_CRAM_BASE + index * 2) as *mut u16, color.0) };
    }
}

/// Writes up to 256 RGB1555 entries into CRAM 256-color bank `bank_256` (`0..8`).
pub fn cram_write_palette(bank_256: usize, colors: &[Rgb1555]) {
    if bank_256 >= 8 {
        return;
    }
    let base = bank_256 * 256;
    let count = colors.len().min(256);
    for i in 0..count {
        cram_write_rgb1555(base + i, colors[i]);
    }
}

/// Writes a single 24-bit RGB888 entry into VDP2 CRAM Mode 2 (`0x00BBGGRR`, `index < 1024`).
#[inline(always)]
pub fn cram_write_rgb888(index: usize, r: u8, g: u8, b: u8) {
    if index < 1024 {
        let word = ((b as u32) << 16) | ((g as u32) << 8) | (r as u32);
        unsafe { write_volatile((VDP2_CRAM_BASE + index * 4) as *mut u32, word) };
    }
}

/// Writes up to 256 RGB888 entries into CRAM Mode 2 256-color bank `bank_256` (`0..4`).
pub fn cram_write_palette_rgb888(bank_256: usize, colors: &[[u8; 3]]) {
    if bank_256 >= 4 {
        return;
    }
    let base = bank_256 * 256;
    let count = colors.len().min(256);
    for i in 0..count {
        let c = colors[i];
        cram_write_rgb888(base + i, c[0], c[1], c[2]);
    }
}

/// Clears all 4 KiB of VDP2 Color RAM using 16-bit writes.
pub fn cram_clear() {
    for i in 0..2048 {
        unsafe { write_volatile((VDP2_CRAM_BASE + i * 2) as *mut u16, 0u16) };
    }
}

/// Assigns VRAM banks A0/A1/B0/B1 for RBG0 (`RAMCTL` bits 7:0), preserving partitioning and CRAM mode.
#[inline]
pub fn set_vram_usage(a0: VramUsage, a1: VramUsage, b0: VramUsage, b1: VramUsage) {
    let bits = (a0 as u16) | ((a1 as u16) << 2) | ((b0 as u16) << 4) | ((b1 as u16) << 6);
    let ramctl = (read_reg(REG_RAMCTL) & !0x00FF) | bits;
    write_reg(REG_RAMCTL, ramctl);
}

/// Writes the T0..T3 (`low`) and T4..T7 (`high`) VRAM cycle pattern registers for `bank`.
#[inline]
pub fn set_cycle_pattern(bank: VramBank, low: u16, high: u16) {
    let (reg_l, reg_u) = match bank {
        VramBank::A0 => (REG_CYCA0L, REG_CYCA0U),
        VramBank::A1 => (REG_CYCA1L, REG_CYCA1U),
        VramBank::B0 => (REG_CYCB0L, REG_CYCB0U),
        VramBank::B1 => (REG_CYCB1L, REG_CYCB1U),
    };
    write_reg(reg_l, low);
    write_reg(reg_u, high);
}

/// Relocates the VDP2 Back Screen color table (word address in `BKTAL`) and updates [`set_back_line`].
pub fn set_back_table(bank: VramBank, byte_offset: usize, per_line: bool) {
    let aligned = byte_offset & !1;
    unsafe {
        *(&raw mut BACK_TABLE_ADDR) = bank.base_addr() + aligned;
    }
    let bktau = (if per_line { 0x8000 } else { 0x0000 }) | (bank as u16);
    let bktal = ((aligned >> 1) & 0xFFFF) as u16;
    write_reg(REG_BKTAU, bktau);
    write_reg(REG_BKTAL, bktal);
}

#[inline(always)]
pub fn bgon() -> u16 {
    read_reg(REG_BGON)
}

#[inline(always)]
pub fn set_bgon(mask: u16) {
    write_reg(REG_BGON, mask);
}

/// Sets the display priority (`0..=7`; `0` disables/transparent) for the given VDP2 scroll plane.
pub fn set_plane_priority(plane: Plane, prio: u8) {
    let p = (prio & 0x07) as u16;
    match plane {
        Plane::Nbg0 => write_reg(REG_PRINA, (read_reg(REG_PRINA) & 0xFFF8) | p),
        Plane::Nbg1 => write_reg(REG_PRINA, (read_reg(REG_PRINA) & 0xF8FF) | (p << 8)),
        Plane::Nbg2 => write_reg(REG_PRINB, (read_reg(REG_PRINB) & 0xFFF8) | p),
        Plane::Nbg3 => write_reg(REG_PRINB, (read_reg(REG_PRINB) & 0xF8FF) | (p << 8)),
        Plane::Rbg0 => write_reg(REG_PRIR, (read_reg(REG_PRIR) & 0xFFF8) | p),
        Plane::Rbg1 => write_reg(REG_PRIR, (read_reg(REG_PRIR) & 0xF8FF) | (p << 8)),
        Plane::Lncl => {}
        Plane::Sprite => set_sprite_priority(0, prio),
        Plane::Back => {}
    }
}

#[inline(always)]
pub fn set_nbg0_priority(prio: u8) {
    set_plane_priority(Plane::Nbg0, prio);
}

pub fn set_sprite_priority(reg: u8, prio: u8) {
    let p = (prio & 0x07) as u16;
    let addr = match reg {
        0 | 1 => REG_PRISA,
        2 | 3 => REG_PRISB,
        4 | 5 => REG_PRISC,
        6 | 7 => REG_PRISD,
        _ => return,
    };
    let cur = read_reg(addr);
    let next = if (reg & 1) == 0 {
        (cur & 0xFFF8) | p
    } else {
        (cur & 0xF8FF) | (p << 8)
    };
    write_reg(addr, next);
}

#[inline(always)]
pub fn set_nbg0_scroll(x: u16, y: u16) {
    write_reg(REG_SCXIN0, x);
    write_reg(REG_SCXDN0, 0);
    write_reg(REG_SCYIN0, y);
    write_reg(REG_SCYDN0, 0);
}

#[inline(always)]
pub fn set_nbg0_scroll_fix16(x: Fix16, y: Fix16) {
    let xi = (x.0 >> 16) as u16;
    let xd = (x.0 & 0xFFFF) as u16;
    let yi = (y.0 >> 16) as u16;
    let yd = (y.0 & 0xFFFF) as u16;
    write_reg(REG_SCXIN0, xi);
    write_reg(REG_SCXDN0, xd);
    write_reg(REG_SCYIN0, yi);
    write_reg(REG_SCYDN0, yd);
}

#[inline(always)]
pub fn set_nbg1_scroll(x: u16, y: u16) {
    write_reg(REG_SCXIN1, x);
    write_reg(REG_SCXDN1, 0);
    write_reg(REG_SCYIN1, y);
    write_reg(REG_SCYDN1, 0);
}

#[inline(always)]
pub fn set_nbg1_scroll_fix16(x: Fix16, y: Fix16) {
    let xi = (x.0 >> 16) as u16;
    let xd = (x.0 & 0xFFFF) as u16;
    let yi = (y.0 >> 16) as u16;
    let yd = (y.0 & 0xFFFF) as u16;
    write_reg(REG_SCXIN1, xi);
    write_reg(REG_SCXDN1, xd);
    write_reg(REG_SCYIN1, yi);
    write_reg(REG_SCYDN1, yd);
}

#[inline(always)]
pub fn set_nbg0_zoom(x: Fix16, y: Fix16) {
    write_reg(REG_ZMXIN0, (x.0 >> 16) as u16);
    write_reg(REG_ZMXDN0, (x.0 & 0xFFFF) as u16);
    write_reg(REG_ZMYIN0, (y.0 >> 16) as u16);
    write_reg(REG_ZMYDN0, (y.0 & 0xFFFF) as u16);
}

#[inline(always)]
pub fn set_nbg1_zoom(x: Fix16, y: Fix16) {
    write_reg(REG_ZMXIN1, (x.0 >> 16) as u16);
    write_reg(REG_ZMXDN1, (x.0 & 0xFFFF) as u16);
    write_reg(REG_ZMYIN1, (y.0 >> 16) as u16);
    write_reg(REG_ZMYDN1, (y.0 & 0xFFFF) as u16);
}

/// Configures VDP2 zoom reduction limits (`ZMCTL`: `0` = none, `1` = 1/2, `2` = 1/4).
#[inline(always)]
pub fn set_zoom_reduction(nbg0_bits: u8, nbg1_bits: u8) {
    let val = (((nbg1_bits as u16) & 0x03) << 8) | ((nbg0_bits as u16) & 0x03);
    write_reg(REG_ZMCTL, val);
}

/// Configures mosaic cell size (`1..=16`) and enabled scroll plane mask (`BGON_* & 0x1F`).
#[inline]
pub fn set_mosaic(plane_mask: u16, horiz: u8, vert: u8) {
    let h = (horiz.clamp(1, 16) - 1) as u16;
    let v = (vert.clamp(1, 16) - 1) as u16;
    write_reg(REG_MZCTL, (v << 12) | (h << 8) | (plane_mask & 0x001F));
}

/// Sets RGB signed color offset register `A` or `B` (clamped to `-256..=255`).
pub fn set_color_offset_rgb(reg: ColorOffsetReg, r: i16, g: i16, b: i16) {
    let rv = (r.clamp(-256, 255) as u16) & 0x01FF;
    let gv = (g.clamp(-256, 255) as u16) & 0x01FF;
    let bv = (b.clamp(-256, 255) as u16) & 0x01FF;
    match reg {
        ColorOffsetReg::A => {
            write_reg(REG_COAR, rv);
            write_reg(REG_COAG, gv);
            write_reg(REG_COAB, bv);
        }
        ColorOffsetReg::B => {
            write_reg(REG_COBR, rv);
            write_reg(REG_COBG, gv);
            write_reg(REG_COBB, bv);
        }
    }
}

fn color_offset_bit(plane: Plane) -> u16 {
    match plane {
        Plane::Nbg0 => 1 << 0,
        Plane::Nbg1 => 1 << 1,
        Plane::Nbg2 => 1 << 2,
        Plane::Nbg3 => 1 << 3,
        Plane::Rbg0 | Plane::Rbg1 => 1 << 4,
        Plane::Back => 1 << 5,
        Plane::Sprite => 1 << 6,
        Plane::Lncl => 0,
    }
}

pub fn enable_color_offset(plane: Plane, reg: ColorOffsetReg) {
    let bit = color_offset_bit(plane);
    if bit == 0 {
        return;
    }
    write_reg(REG_CLOFEN, read_reg(REG_CLOFEN) | bit);
    let sl = read_reg(REG_CLOFSL);
    let next = match reg {
        ColorOffsetReg::A => sl & !bit,
        ColorOffsetReg::B => sl | bit,
    };
    write_reg(REG_CLOFSL, next);
}

pub fn disable_color_offset(plane: Plane) {
    let bit = color_offset_bit(plane);
    if bit == 0 {
        return;
    }
    write_reg(REG_CLOFEN, read_reg(REG_CLOFEN) & !bit);
}

/// Configures `NBG0`, `NBG1`, or `RBG0` as a bitmap plane backed by `bank`.
pub fn configure_bitmap(
    plane: Plane,
    ccc: ColorCount,
    size: BitmapSize,
    bank: VramBank,
    cram_bank_256: u8,
) {
    let bank_bits = bank as u16;
    let pal = (cram_bank_256 & 0x07) as u16;
    match plane {
        Plane::Nbg0 => {
            let ch = (read_reg(REG_CHCTLA) & 0xFF8C)
                | (((ccc as u16) & 0x07) << 4)
                | ((size as u16) & 0x0C)
                | 0x0002;
            write_reg(REG_CHCTLA, ch);
            write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0xFFF8) | bank_bits);
            write_reg(REG_BMPNA, (read_reg(REG_BMPNA) & 0xFFC8) | pal);
        }
        Plane::Nbg1 => {
            let ch = (read_reg(REG_CHCTLA) & 0xCCFF)
                | (((ccc as u16) & 0x03) << 12)
                | (((size as u16) & 0x0C) << 8)
                | 0x0200;
            write_reg(REG_CHCTLA, ch);
            write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0xFF8F) | (bank_bits << 4));
            write_reg(REG_BMPNA, (read_reg(REG_BMPNA) & 0xC8FF) | (pal << 8));
        }
        Plane::Rbg0 => {
            let ch = (read_reg(REG_CHCTLB) & 0x88FF)
                | (((ccc as u16) & 0x07) << 12)
                | (((size as u16) & 0x04) << 8)
                | 0x0200;
            write_reg(REG_CHCTLB, ch);
            write_reg(REG_MPOFR, (read_reg(REG_MPOFR) & 0xFFF8) | bank_bits);
            write_reg(REG_BMPNB, (read_reg(REG_BMPNB) & 0xFFC8) | pal);
        }
        _ => {}
    }
}

/// Configures `RBG0` to read Rotation Parameter Table A from `(bank, byte_offset)`.
pub fn set_rbg0_rp_table(bank: VramBank, byte_offset: usize, screen_over: ScreenOverMode) {
    write_reg(REG_RPMD, 0x0000);
    write_reg(REG_RPRCTL, 0x0000);
    write_reg(REG_KTCTL, 0x0000);
    let plsz = (read_reg(REG_PLSZ) & 0xF3FF) | (((screen_over as u16) & 0x03) << 10);
    write_reg(REG_PLSZ, plsz);
    write_reg(REG_RPTAU, bank as u16);
    write_reg(REG_RPTAL, ((byte_offset >> 1) & 0xFFFE) as u16);
}

/// Copies a 96-byte [`RotationParams`] table to VDP2 VRAM `(bank, byte_offset)`.
pub fn upload_rbg0_rp_table(bank: VramBank, byte_offset: usize, params: &RotationParams) {
    let dst = bank.base_addr() + (byte_offset & !3);
    let src = params as *const RotationParams as *const u32;
    for i in 0..24 {
        unsafe {
            let word = *src.add(i);
            write_volatile((dst + i * 4) as *mut u32, word);
        }
    }
}

/// Writes an 8bpp palette-indexed pixel into a 512x256 bitmap VRAM bank using a 16-bit RMW.
#[inline(always)]
pub fn put_bitmap_index(bank: VramBank, x: usize, y: usize, index: u8) {
    if x < BITMAP_STRIDE && y < 256 {
        let aligned = (bank.base_addr() + y * BITMAP_STRIDE + x) & !1;
        let cur = unsafe { read_volatile(aligned as *const u16) };
        let next = if (x & 1) == 0 {
            (cur & 0x00FF) | ((index as u16) << 8)
        } else {
            (cur & 0xFF00) | (index as u16)
        };
        unsafe { write_volatile(aligned as *mut u16, next) };
    }
}

/// Fills a rectangle in an 8bpp 512x256 bitmap VRAM bank using strictly 16-bit writes/RMW.
pub fn fill_bitmap_index(bank: VramBank, x: usize, y: usize, w: usize, h: usize, index: u8) {
    let x_end = (x + w).min(BITMAP_STRIDE);
    let y_end = (y + h).min(256);
    if x >= x_end || y >= y_end {
        return;
    }
    let pair = ((index as u16) << 8) | (index as u16);
    let base = bank.base_addr();
    for py in y..y_end {
        let row = base + py * BITMAP_STRIDE;
        let mut px = x;
        if (px & 1) != 0 {
            put_bitmap_index(bank, px, py, index);
            px += 1;
        }
        while px + 1 < x_end {
            unsafe { write_volatile((row + px) as *mut u16, pair) };
            px += 2;
        }
        if px < x_end {
            put_bitmap_index(bank, px, py, index);
        }
    }
}

/// Fills an entire 128 KiB VRAM bank with a repeated 8bpp palette index.
pub fn clear_bitmap_bank(bank: VramBank, index: u8) {
    let b = index as u32;
    let word = (b << 24) | (b << 16) | (b << 8) | b;
    let base = bank.base_addr();
    for i in 0..(0x0002_0000 / 4) {
        unsafe { write_volatile((base + i * 4) as *mut u32, word) };
    }
}

#[inline(always)]
pub fn set_back_line(y: usize, color: Rgb1555) {
    if y < screen_height() {
        let base = unsafe { *(&raw const BACK_TABLE_ADDR) };
        unsafe { write_volatile((base + y * 2) as *mut u16, color.0) };
    }
}

pub fn set_solid_back_screen(color: Rgb1555) {
    let h = screen_height();
    for y in 0..h {
        set_back_line(y, color);
    }
}

#[inline(always)]
pub fn put_pixel(x: usize, y: usize, color: Rgb1555) {
    if x < screen_width() && y < screen_height() {
        let addr = VDP2_VRAM_BASE + (y * BITMAP_STRIDE + x) * 2;
        unsafe { write_volatile(addr as *mut u16, color.0) };
    }
}

pub fn fill_rect(x: usize, y: usize, w: usize, h: usize, color: Rgb1555) {
    let x_end = (x + w).min(screen_width());
    let y_end = (y + h).min(screen_height());
    for py in y..y_end {
        let row = VDP2_VRAM_BASE + py * BITMAP_STRIDE * 2;
        for px in x..x_end {
            unsafe { write_volatile((row + px * 2) as *mut u16, color.0) };
        }
    }
}

pub fn draw_rect_border(x: usize, y: usize, w: usize, h: usize, thickness: usize, color: Rgb1555) {
    if w == 0 || h == 0 || thickness == 0 {
        return;
    }
    fill_rect(x, y, w, thickness, color);
    fill_rect(x, y + h - thickness, w, thickness, color);
    fill_rect(x, y, thickness, h, color);
    fill_rect(x + w - thickness, y, thickness, h, color);
}

pub fn clear_nbg0(color: Rgb1555) {
    fill_rect(0, 0, screen_width(), screen_height(), color);
}

/// Configures `NBG0` for double-buffered 512x256 RGB1555 video playback across
/// VRAM bank pairs `A0+A1` and `B0+B1`, placing the Back Screen table safely past
/// visible line 239 in `B1 + 0x1FC00`.
pub fn setup_nbg0_double_buffer_rgb1555() {
    set_back_table(VramBank::B1, 0x1FC00, false);
    unsafe {
        write_volatile((VramBank::B1.base_addr() + 0x1FC00) as *mut u16, Rgb1555::BLACK.0);
    }

    configure_bitmap(
        Plane::Nbg0,
        ColorCount::Rgb32768,
        BitmapSize::Size512x256,
        VramBank::A0,
        0,
    );
    set_nbg0_scroll(0, 0);
    set_nbg0_priority(4);
    for reg in 0..8 {
        set_sprite_priority(reg, 6);
    }
    set_bgon(BGON_NBG0);

    let w = screen_width();
    let h = screen_height();
    for bank in [VramBank::A0, VramBank::B0] {
        let base = bank.base_addr();
        let pair = ((Rgb1555::BLACK.0 as u32) << 16) | (Rgb1555::BLACK.0 as u32);
        let pairs = w / 2;
        for py in 0..h {
            let row = base + py * BITMAP_STRIDE * 2;
            for px in 0..pairs {
                unsafe { write_volatile((row + px * 4) as *mut u32, pair) };
            }
        }
    }

    set_nbg0_display_bank(VramBank::A0);
}

/// Returns the currently displayed `NBG0` bitmap bank pair (`VramBank::A0` or `VramBank::B0`).
#[inline]
pub fn nbg0_display_bank() -> VramBank {
    match read_reg(REG_MPOFN) & 0x0007 {
        2 | 3 => VramBank::B0,
        _ => VramBank::A0,
    }
}

/// Fills the visible `screen_width() x screen_height()` area of a 512x256 RGB1555
/// `NBG0` bitmap bank pair (`VramBank::A0` or `VramBank::B0`) with `color`.
pub fn clear_nbg0_bank(bank: VramBank, color: Rgb1555) {
    let base = match bank {
        VramBank::B0 | VramBank::B1 => VramBank::B0.base_addr(),
        _ => VramBank::A0.base_addr(),
    };
    let w = screen_width();
    let h = screen_height();
    let pair = ((color.0 as u32) << 16) | (color.0 as u32);
    let pairs = w / 2;
    for py in 0..h {
        let row = base + py * BITMAP_STRIDE * 2;
        for px in 0..pairs {
            unsafe { write_volatile((row + px * 4) as *mut u32, pair) };
        }
    }
}

/// Copies the visible `screen_width() x screen_height()` area of a 512x256 RGB1555
/// `NBG0` bitmap bank pair from `src` to `dst` using 32-bit transfers.
pub fn copy_nbg0_bank(dst: VramBank, src: VramBank) {
    let dst_bank = match dst {
        VramBank::B0 | VramBank::B1 => VramBank::B0,
        _ => VramBank::A0,
    };
    let src_bank = match src {
        VramBank::B0 | VramBank::B1 => VramBank::B0,
        _ => VramBank::A0,
    };
    if dst_bank == src_bank {
        return;
    }
    let dst_base = dst_bank.base_addr();
    let src_base = src_bank.base_addr();
    let pairs = screen_width() / 2;
    let h = screen_height();
    for py in 0..h {
        let row_off = py * BITMAP_STRIDE * 2;
        let dst_row = (dst_base + row_off) as *mut u32;
        let src_row = (src_base + row_off) as *const u32;
        for px in 0..pairs {
            unsafe {
                let word = read_volatile(src_row.add(px));
                write_volatile(dst_row.add(px), word);
            }
        }
    }
}

/// Switches `NBG0` to display from `VramBank::A0` (`A0+A1`) or `VramBank::B0` (`B0+B1`),
/// opening the opposite bank pair completely (`0xFFFF`) for CPU/DMA writes.
///
/// Call at VBlank to avoid tearing.
#[inline]
pub fn set_nbg0_display_bank(front: VramBank) {
    let bank = match front {
        VramBank::B0 | VramBank::B1 => VramBank::B0,
        _ => VramBank::A0,
    };
    write_reg(REG_MPOFN, (read_reg(REG_MPOFN) & 0xFFF8) | (bank as u16));
    if bank == VramBank::A0 {
        set_cycle_pattern(VramBank::A0, 0x4444, 0xFFFF);
        set_cycle_pattern(VramBank::A1, 0x4444, 0xFFFF);
        set_cycle_pattern(VramBank::B0, 0xFFFF, 0xFFFF);
        set_cycle_pattern(VramBank::B1, 0xFFFF, 0xFFFF);
    } else {
        set_cycle_pattern(VramBank::A0, 0xFFFF, 0xFFFF);
        set_cycle_pattern(VramBank::A1, 0xFFFF, 0xFFFF);
        set_cycle_pattern(VramBank::B0, 0x4444, 0xFFFF);
        set_cycle_pattern(VramBank::B1, 0x4444, 0xFFFF);
    }
}

/// Copies a `width x height` RGB1555 rectangle from `src` (with row stride `src_stride`)
/// into a 512x256 RGB1555 bitmap VRAM bank pair starting at `bank` (`A0` or `B0`).
pub fn blit_rgb1555_rect_to_bank(
    bank: VramBank,
    dst_x: usize,
    dst_y: usize,
    width: usize,
    height: usize,
    src: &[u16],
    src_stride: usize,
) {
    if width == 0 || height == 0 || src_stride < width {
        return;
    }
    let max_h = height.min(256usize.saturating_sub(dst_y));
    let max_w = width.min(BITMAP_STRIDE.saturating_sub(dst_x));
    let base = bank.base_addr();
    let aligned_u32 = (dst_x & 1) == 0
        && (max_w & 1) == 0
        && (src_stride & 1) == 0
        && ((src.as_ptr() as usize) & 3) == 0;

    if aligned_u32 {
        let rows = max_h.min(if src.len() >= max_w {
            (src.len() - max_w) / src_stride + 1
        } else {
            0
        });
        let dst_start = base + (dst_y * BITMAP_STRIDE + dst_x) * 2;
        if !crate::scu::dma::transfer_2d_blocking(
            crate::scu::dma::Level::Level0,
            dst_start,
            BITMAP_STRIDE * 2,
            src.as_ptr() as usize,
            src_stride * 2,
            max_w * 2,
            rows,
        ) {
            let pairs = max_w / 2;
            for y in 0..rows {
                let src_off = y * src_stride;
                let src_row = unsafe { src.as_ptr().add(src_off) as *const u32 };
                let dst_row = (base + ((dst_y + y) * BITMAP_STRIDE + dst_x) * 2) as *mut u32;
                unsafe {
                    crate::cpu::dmac::transfer_u32(
                        crate::cpu::dmac::Channel::Ch1,
                        dst_row,
                        src_row,
                        pairs,
                    );
                }
            }
        }
    } else {
        for y in 0..max_h {
            let src_off = y * src_stride;
            if src_off + max_w > src.len() {
                break;
            }
            let dst_row = (base + ((dst_y + y) * BITMAP_STRIDE + dst_x) * 2) as *mut u16;
            for x in 0..max_w {
                unsafe { write_volatile(dst_row.add(x), src[src_off + x]) };
            }
        }
    }
}

/// Copies a `width x height` packed big-endian RGB1555 byte buffer directly into a 512x256
/// RGB1555 bitmap VRAM bank pair starting at `bank` (`A0` or `B0`).
pub fn blit_rgb1555_bytes_to_bank(
    bank: VramBank,
    dst_x: usize,
    dst_y: usize,
    width: usize,
    height: usize,
    be_bytes: &[u8],
) {
    if width == 0 || height == 0 {
        return;
    }
    let max_h = height.min(256usize.saturating_sub(dst_y));
    let max_w = width.min(BITMAP_STRIDE.saturating_sub(dst_x));
    let row_bytes = width * 2;
    let base = match bank {
        VramBank::B0 | VramBank::B1 => VramBank::B0.base_addr(),
        _ => VramBank::A0.base_addr(),
    };
    let aligned_u32 = (dst_x & 1) == 0
        && (max_w & 1) == 0
        && (width & 1) == 0
        && ((be_bytes.as_ptr() as usize) & 3) == 0;

    if aligned_u32 {
        let copy_bytes = max_w * 2;
        let rows = max_h.min(if be_bytes.len() >= copy_bytes {
            (be_bytes.len() - copy_bytes) / row_bytes + 1
        } else {
            0
        });
        let dst_start = base + (dst_y * BITMAP_STRIDE + dst_x) * 2;
        if !crate::scu::dma::transfer_2d_blocking(
            crate::scu::dma::Level::Level0,
            dst_start,
            BITMAP_STRIDE * 2,
            be_bytes.as_ptr() as usize,
            row_bytes,
            copy_bytes,
            rows,
        ) {
            let pairs = max_w / 2;
            for y in 0..rows {
                let src_off = y * row_bytes;
                let src_row = unsafe { be_bytes.as_ptr().add(src_off) as *const u32 };
                let dst_row = (base + ((dst_y + y) * BITMAP_STRIDE + dst_x) * 2) as *mut u32;
                unsafe {
                    crate::cpu::dmac::transfer_u32(
                        crate::cpu::dmac::Channel::Ch1,
                        dst_row,
                        src_row,
                        pairs,
                    );
                }
            }
        }
    } else {
        for y in 0..max_h {
            let src_off = y * row_bytes;
            if src_off + max_w * 2 > be_bytes.len() {
                break;
            }
            let dst_row = (base + ((dst_y + y) * BITMAP_STRIDE + dst_x) * 2) as *mut u16;
            for x in 0..max_w {
                let p = u16::from_be_bytes([be_bytes[src_off + x * 2], be_bytes[src_off + x * 2 + 1]]);
                unsafe { write_volatile(dst_row.add(x), p) };
            }
        }
    }
}

/// Configures VDP2 for Hi-Res interlace (`640x448i` / `640x480i` / `704x448i` / `704x480i`)
/// with an `NBG0` 1024x512 8bpp bitmap spanning all four VRAM banks (`A0+A1+B0+B1 = 512 KiB`)
/// and CRAM Mode 2 (`1024 x RGB888` entries).
pub fn setup_nbg0_hires_8bpp_bitmap(res: Resolution) {
    unsafe {
        *(&raw mut CUR_RES) = res;
    }

    // CRAM Mode 2 (RGB888 x 1024) + split VRAM-A (A0/A1) and VRAM-B (B0/B1).
    write_reg(REG_RAMCTL, 0x2300);

    // NBG0 8bpp bitmap reads across A0/A1/B0/B1 in T0..T3; T4..T7 open to CPU.
    write_reg(REG_CYCA0L, 0x4444);
    write_reg(REG_CYCA0U, 0xFFFF);
    write_reg(REG_CYCA1L, 0x4444);
    write_reg(REG_CYCA1U, 0xFFFF);
    write_reg(REG_CYCB0L, 0x4444);
    write_reg(REG_CYCB0U, 0xFFFF);
    write_reg(REG_CYCB1L, 0x4444);
    write_reg(REG_CYCB1U, 0xFFFF);

    // NBG0: 256-color (N0CHCN=1), 1024x512 (N0BMSZ=3), bitmap enable (N0BMEN=1).
    write_reg(REG_CHCTLA, 0x001E);
    write_reg(REG_MPOFN, 0x0000);
    write_reg(REG_BMPNA, 0x0000);
    write_reg(REG_SCXIN0, 0x0000);
    write_reg(REG_SCXDN0, 0x0000);
    write_reg(REG_SCYIN0, 0x0000);
    write_reg(REG_SCYDN0, 0x0000);
    write_reg(REG_ZMXIN0, 0x0001);
    write_reg(REG_ZMXDN0, 0x0000);
    write_reg(REG_ZMYIN0, 0x0001);
    write_reg(REG_ZMYDN0, 0x0000);

    // Hi-Res 8bpp sprite type 8; NBG0 priority 7, opaque (index 0 drawn as solid color).
    write_reg(REG_SPCTL, 0x0008);
    write_reg(REG_PRISA, 0x0606);
    write_reg(REG_PRISB, 0x0606);
    write_reg(REG_PRISC, 0x0606);
    write_reg(REG_PRISD, 0x0606);
    write_reg(REG_PRINA, 0x0007);
    write_reg(REG_BGON, BGON_NBG0 | BGON_NBG0_OPAQUE);

    // Place single-entry solid Back Screen safely off-screen at the very end of Bank B1.
    set_back_table(VramBank::B1, 0x1FFFE, false);
    unsafe {
        write_volatile((VramBank::B1.base_addr() + 0x1FFFE) as *mut u16, 0u16);
    }

    cram_clear();
    clear_hires_8bpp(0);
}

/// Writes one 8bpp palette-indexed pixel into a `1024x512` VDP2 bitmap using 16-bit RMW.
#[inline(always)]
pub fn put_bitmap_index_1024(x: usize, y: usize, index: u8) {
    if x < HIRES_BITMAP_STRIDE && y < HIRES_BITMAP_HEIGHT {
        let aligned = (VDP2_VRAM_BASE + y * HIRES_BITMAP_STRIDE + x) & !1;
        let cur = unsafe { read_volatile(aligned as *const u16) };
        let next = if (x & 1) == 0 {
            (cur & 0x00FF) | ((index as u16) << 8)
        } else {
            (cur & 0xFF00) | (index as u16)
        };
        unsafe { write_volatile(aligned as *mut u16, next) };
    }
}

/// Clears the active visible area (`640x480` or `704x480`) of a `1024x512` 8bpp bitmap
/// using 32-bit writes (never writes to the off-screen back-table word at `B1 + 0x1FFFE`).
pub fn clear_hires_8bpp(index: u8) {
    let b = index as u32;
    let word = (b << 24) | (b << 16) | (b << 8) | b;
    let width = resolution().width().min(HIRES_BITMAP_STRIDE);
    let longs = width / 4;
    for y in 0..480 {
        let row = (VDP2_VRAM_BASE + y * HIRES_BITMAP_STRIDE) as *mut u32;
        for x in 0..longs {
            unsafe { write_volatile(row.add(x), word) };
        }
    }
}

/// Fills a rectangle in a `1024x512` 8bpp VDP2 bitmap using 32-bit/16-bit safe writes.
pub fn fill_hires_8bpp_rect(x: usize, y: usize, w: usize, h: usize, index: u8) {
    let x_end = (x + w).min(HIRES_BITMAP_STRIDE);
    let y_end = (y + h).min(HIRES_BITMAP_HEIGHT);
    if x >= x_end || y >= y_end {
        return;
    }
    let pair = ((index as u16) << 8) | (index as u16);
    let word = ((pair as u32) << 16) | (pair as u32);
    for py in y..y_end {
        let row = VDP2_VRAM_BASE + py * HIRES_BITMAP_STRIDE;
        let mut px = x;
        if (px & 1) != 0 {
            put_bitmap_index_1024(px, py, index);
            px += 1;
        }
        if px + 1 < x_end && (px & 2) != 0 {
            unsafe { write_volatile((row + px) as *mut u16, pair) };
            px += 2;
        }
        while px + 4 <= x_end {
            unsafe { write_volatile((row + px) as *mut u32, word) };
            px += 4;
        }
        while px + 2 <= x_end {
            unsafe { write_volatile((row + px) as *mut u16, pair) };
            px += 2;
        }
        if px < x_end {
            put_bitmap_index_1024(px, py, index);
        }
    }
}

#[inline(always)]
const fn is_lwram_addr(addr: usize) -> bool {
    let phys = addr & 0x0FFF_FFFF;
    phys >= 0x0020_0000 && phys < 0x0030_0000
}

/// Copies an 8bpp indexed rectangle from `src` (row stride `src_stride`) into the `1024x512`
/// VDP2 bitmap at `(dst_x, dst_y)`. Uses CPU-DMAC Ch1 for aligned LWRAM sources, SCU DMA
/// for aligned HWRAM sources, and 16-bit safe writes/RMW for unaligned edges.
pub fn blit_8bpp_rect_1024(
    dst_x: usize,
    dst_y: usize,
    width: usize,
    height: usize,
    src: &[u8],
    src_stride: usize,
) {
    if width == 0 || height == 0 || src_stride < width {
        return;
    }
    let max_w = width.min(HIRES_BITMAP_STRIDE.saturating_sub(dst_x));
    let max_h = height.min(HIRES_BITMAP_HEIGHT.saturating_sub(dst_y));
    if max_w == 0 || max_h == 0 {
        return;
    }
    let max_rows_in_src = if src.len() >= max_w {
        (src.len() - max_w) / src_stride + 1
    } else {
        0
    };
    let rows = max_h.min(max_rows_in_src);
    if rows == 0 {
        return;
    }

    let base_src = src.as_ptr() as usize;
    let fast_u32 = (dst_x & 3) == 0
        && (max_w & 3) == 0
        && (src_stride & 3) == 0
        && (base_src & 3) == 0;

    if fast_u32 {
        let dst_start = VDP2_VRAM_BASE + dst_y * HIRES_BITMAP_STRIDE + dst_x;
        if is_lwram_addr(base_src) {
            let longs = max_w / 4;
            for y in 0..rows {
                let src_row = (base_src + y * src_stride) as *const u32;
                let dst_row = (dst_start + y * HIRES_BITMAP_STRIDE) as *mut u32;
                unsafe {
                    crate::cpu::dmac::transfer_u32(
                        crate::cpu::dmac::Channel::Ch1,
                        dst_row,
                        src_row,
                        longs,
                    );
                }
            }
            return;
        }
        if crate::scu::dma::transfer_2d_blocking(
            crate::scu::dma::Level::Level0,
            dst_start,
            HIRES_BITMAP_STRIDE,
            base_src,
            src_stride,
            max_w,
            rows,
        ) {
            return;
        }
    }

    for y in 0..rows {
        let srow = &src[y * src_stride..y * src_stride + max_w];
        let drow_base = VDP2_VRAM_BASE + (dst_y + y) * HIRES_BITMAP_STRIDE;
        let mut x = 0usize;
        if ((dst_x + x) & 1) != 0 && x < max_w {
            put_bitmap_index_1024(dst_x + x, dst_y + y, srow[x]);
            x += 1;
        }
        while x + 1 < max_w {
            let word = ((srow[x] as u16) << 8) | (srow[x + 1] as u16);
            unsafe { write_volatile((drow_base + dst_x + x) as *mut u16, word) };
            x += 2;
        }
        if x < max_w {
            put_bitmap_index_1024(dst_x + x, dst_y + y, srow[x]);
        }
    }
}
