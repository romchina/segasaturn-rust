//! Sega Saturn Extended RAM Cartridge (1 MiB / 4 MiB) CS0 driver.
//!
//! Safety note: [`init`] reads the cartridge ID byte (`0x24FF_FFFF`) before probing
//! DRAM and only writes test patterns when the ID matches a known DRAM cartridge
//! (`0x5A` or `0x5C`). If probing fails or another cartridge is inserted, the prior
//! `ASR0`/`AREF` registers are restored unchanged.
//!
//! Hardware layout note:
//! - `0x5C` (4 MiB): contiguous `0x2240_0000..0x227F_FFFF`.
//! - `0x5A` (1 MiB): split into two 512 KiB banks at `0x2240_0000..0x2247_FFFF` and
//!   `0x2260_0000..0x2267_FFFF` on real hardware.

use super::{abus_refresh, cart_id, cs0_timing, set_abus_refresh, set_cs0_timing};
use core::ptr::{read_volatile, write_volatile};

/// Base address of CS0 Extended RAM (uncached mirror).
pub const DRAM_BASE: usize = 0x2240_0000;

/// Cartridge ID for the 1 MiB (8 Mbit) Extended RAM Cartridge.
pub const CART_ID_1MB: u8 = 0x5A;

/// Cartridge ID for the 4 MiB (32 Mbit) Extended RAM Cartridge.
pub const CART_ID_4MB: u8 = 0x5C;

/// Total byte capacity of the 1 MiB RAM Cartridge.
pub const SIZE_1MB: usize = 0x0010_0000;

/// Total byte capacity of the 4 MiB RAM Cartridge.
pub const SIZE_4MB: usize = 0x0040_0000;

/// Recommended CS0 wait-state mask in `ASR0` (upper 16 bits) for Saturn DRAM carts.
const ASR0_DRAM_CS0: u32 = 0x2330_0000;

/// Recommended `AREF` value enabling A-Bus DRAM refresh cycles.
const AREF_DRAM: u32 = 0x0000_0013;

/// Detected Extended RAM cartridge type.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DramCartKind {
    None,
    Ram1Mb,
    Ram4Mb,
}

impl DramCartKind {
    /// Returns the cartridge capacity in bytes (`0` when absent).
    #[inline(always)]
    pub const fn size_bytes(self) -> usize {
        match self {
            DramCartKind::None => 0,
            DramCartKind::Ram1Mb => SIZE_1MB,
            DramCartKind::Ram4Mb => SIZE_4MB,
        }
    }

    /// Returns the expected CS1 cartridge ID byte (`0xFF` when absent).
    #[inline(always)]
    pub const fn cart_id(self) -> u8 {
        match self {
            DramCartKind::None => 0xFF,
            DramCartKind::Ram1Mb => CART_ID_1MB,
            DramCartKind::Ram4Mb => CART_ID_4MB,
        }
    }

    /// Returns `true` if a DRAM expansion cartridge was detected.
    #[inline(always)]
    pub const fn is_present(self) -> bool {
        !matches!(self, DramCartKind::None)
    }
}

static mut DETECTED_KIND: DramCartKind = DramCartKind::None;

/// Reads a 32-bit word from `DRAM_BASE + (offset & !3)`.
#[inline(always)]
pub fn read_u32(offset: usize) -> u32 {
    unsafe { read_volatile((DRAM_BASE + (offset & !3)) as *const u32) }
}

/// Writes a 32-bit word to `DRAM_BASE + (offset & !3)`.
#[inline(always)]
pub fn write_u32(offset: usize, value: u32) {
    unsafe { write_volatile((DRAM_BASE + (offset & !3)) as *mut u32, value) };
}

fn test_word_roundtrip(offset: usize) -> bool {
    const PATTERNS: [u32; 4] = [0xA55A_5AA5, 0x5AA5_A55A, 0xFFFF_0000, 0x0000_FFFF];
    let saved = read_u32(offset);
    let mut ok = true;
    for &pat in &PATTERNS {
        write_u32(offset, pat);
        if read_u32(offset) != pat {
            ok = false;
            break;
        }
    }
    write_u32(offset, saved);
    ok
}

fn verify_kind(kind: DramCartKind) -> bool {
    match kind {
        DramCartKind::None => false,
        DramCartKind::Ram1Mb => {
            // Probe inside the lower 512 KiB bank (`0x2240_0000..0x2247_FFFF`),
            // which is always mapped on both split-bank hardware and emulators.
            test_word_roundtrip(0x0000_0000)
                && test_word_roundtrip(0x0004_0000)
                && test_word_roundtrip(0x0007_FFFC)
        }
        DramCartKind::Ram4Mb => {
            test_word_roundtrip(0x0000_0000)
                && test_word_roundtrip(0x0010_0000)
                && test_word_roundtrip(0x0020_0000)
                && test_word_roundtrip(0x003F_FFFC)
        }
    }
}

/// Configures SCU A-Bus `ASR0`/`AREF`, reads the cartridge ID, and probes DRAM if a
/// 1 MiB (`0x5A`) or 4 MiB (`0x5C`) RAM cartridge is reported.
///
/// If no DRAM cartridge is present or probing fails, the original `ASR0` and `AREF`
/// register values are restored and [`DramCartKind::None`] is returned.
pub fn init() -> DramCartKind {
    let prev_asr0 = cs0_timing();
    let prev_aref = abus_refresh();

    set_cs0_timing((prev_asr0 & 0x0000_FFFF) | ASR0_DRAM_CS0);
    set_abus_refresh(AREF_DRAM);

    let kind = match cart_id() {
        CART_ID_1MB => DramCartKind::Ram1Mb,
        CART_ID_4MB => DramCartKind::Ram4Mb,
        _ => {
            set_cs0_timing(prev_asr0);
            set_abus_refresh(prev_aref);
            unsafe { write_volatile(&raw mut DETECTED_KIND, DramCartKind::None) };
            return DramCartKind::None;
        }
    };

    if !verify_kind(kind) {
        set_cs0_timing(prev_asr0);
        set_abus_refresh(prev_aref);
        unsafe { write_volatile(&raw mut DETECTED_KIND, DramCartKind::None) };
        return DramCartKind::None;
    }

    unsafe { write_volatile(&raw mut DETECTED_KIND, kind) };
    kind
}

/// Returns the cartridge type detected by the most recent [`init`] call.
#[inline(always)]
pub fn detected() -> DramCartKind {
    unsafe { read_volatile(&raw const DETECTED_KIND) }
}

/// Returns the byte capacity of the detected DRAM cartridge (`0` if none detected).
#[inline(always)]
pub fn size_bytes() -> usize {
    detected().size_bytes()
}

/// Verifies writable DRAM on the detected cartridge using non-destructive test patterns.
pub fn verify_pattern() -> bool {
    verify_kind(detected())
}
