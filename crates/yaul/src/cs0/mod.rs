//! SCU A-Bus CS0 cartridge interface (`0x2200_0000..0x24FF_FFFF`).
//!
//! Provides low-level timing/refresh register access, cartridge ID probing, and
//! sub-modules for Sega Saturn DRAM expansion carts, FTDI USB dev carts, and
//! Action Replay Plus (ARP) cartridges.

pub mod arp;
pub mod dram_cart;
pub mod usb_cart;

use core::ptr::{read_volatile, write_volatile};

/// SCU A-Bus Set Register 0 (`ASR0`): controls CS0 (bits 31:16) and CS1 (bits 15:0) timing.
pub const ASR0: usize = 0x25FE_00B0;

/// SCU A-Bus Refresh Register (`AREF`): controls A-Bus DRAM refresh enable and cycle period.
pub const AREF: usize = 0x25FE_00BC;

/// Base address of A-Bus CS0 (uncached mirror).
pub const CS0_BASE: usize = 0x2200_0000;

/// Cartridge identification byte register at the top of CS1 (`0x24FF_FFFF`).
pub const CART_ID_ADDR: usize = 0x24FF_FFFF;

/// Reads the hardware cartridge ID byte from `0x24FF_FFFF`.
///
/// Common IDs:
/// - `0x5A`: 1 MiB (8 Mbit) Extended RAM Cartridge
/// - `0x5C`: 4 MiB (32 Mbit) Extended RAM Cartridge
/// - `0xFF`: No RAM/ID cartridge (or open bus)
#[inline(always)]
pub fn cart_id() -> u8 {
    unsafe { read_volatile(CART_ID_ADDR as *const u8) }
}

/// Reads the current SCU A-Bus `ASR0` register value.
#[inline(always)]
pub fn cs0_timing() -> u32 {
    unsafe { read_volatile(ASR0 as *const u32) }
}

/// Writes the SCU A-Bus `ASR0` register (`0x25FE_00B0`).
#[inline(always)]
pub fn set_cs0_timing(asr0: u32) {
    unsafe { write_volatile(ASR0 as *mut u32, asr0) };
}

/// Reads the current SCU A-Bus `AREF` register value.
#[inline(always)]
pub fn abus_refresh() -> u32 {
    unsafe { read_volatile(AREF as *const u32) }
}

/// Writes the SCU A-Bus `AREF` register (`0x25FE_00BC`).
#[inline(always)]
pub fn set_abus_refresh(aref: u32) {
    unsafe { write_volatile(AREF as *mut u32, aref) };
}
