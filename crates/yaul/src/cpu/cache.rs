//! SH-2 on-chip cache control (CCR at `0xFFFF_FE92`) and purge helpers.

use core::ptr::{read_volatile, write_volatile};

const CCR_ADDR: usize = 0xFFFF_FE92;
const CACHE_PURGE_BASE: usize = 0x4000_0000;
const CACHE_THROUGH_BIT: usize = 0x2000_0000;
const CACHE_LINE_SIZE: usize = 16;

/// Base address of SH7604 two-way mode on-chip Cache RAM (Ways 2 and 3, 2 KiB).
pub const CACHE_RAM_BASE: usize = 0xC000_0000;
/// Size in bytes of SH7604 two-way mode on-chip Cache RAM.
pub const CACHE_RAM_SIZE: usize = 2048;

/// CCR bit 0: Cache Enable (`CE`).
pub const CCR_CE: u8 = 0x01;
/// CCR bit 3: Two-Way Mode (`TW`), repurposing 2 KiB of cache as fast RAM at [`CACHE_RAM_BASE`].
pub const CCR_TW: u8 = 0x08;
/// CCR bit 4: Cache Purge (`CP`).
pub const CCR_CP: u8 = 0x10;

unsafe extern "C" {
    fn sh2_cache_purge();
}

#[inline(always)]
pub const fn uncached_addr(addr: usize) -> usize {
    addr | CACHE_THROUGH_BIT
}

/// Reads the SH-2 Cache Control Register (`CCR` at `0xFFFF_FE92`).
#[inline(always)]
pub fn ccr_get() -> u8 {
    unsafe { read_volatile(CCR_ADDR as *const u8) }
}

#[inline(always)]
pub fn enable() {
    let ccr = ccr_get();
    unsafe { write_volatile(CCR_ADDR as *mut u8, ccr | CCR_CE) };
}

#[inline(always)]
pub fn disable() {
    let ccr = ccr_get();
    unsafe { write_volatile(CCR_ADDR as *mut u8, ccr & !CCR_CE) };
}

/// Enables SH7604 two-way cache mode (2 KiB cache + 2 KiB fast RAM at [`CACHE_RAM_BASE`])
/// and safely purges the cache from the uncached memory mirror.
#[inline]
pub fn enable_two_way_ram() {
    let ccr = ccr_get();
    unsafe { write_volatile(CCR_ADDR as *mut u8, (ccr & !(CCR_CE | CCR_CP)) | CCR_TW) };
    purge();
}

/// Disables SH7604 two-way cache mode (restoring 4 KiB unified cache) while preserving `CE`.
#[inline]
pub fn disable_two_way_ram() {
    let ccr = ccr_get();
    let keep_ce = ccr & CCR_CE;
    unsafe { write_volatile(CCR_ADDR as *mut u8, ccr & !(CCR_TW | CCR_CE | CCR_CP)) };
    if keep_ce != 0 {
        purge();
    } else {
        unsafe { write_volatile(CCR_ADDR as *mut u8, (ccr & !(CCR_TW | CCR_CE)) | CCR_CP) };
        unsafe { write_volatile(CCR_ADDR as *mut u8, ccr & !(CCR_TW | CCR_CE | CCR_CP)) };
    }
}

/// Purges the entire SH-2 cache safely from the uncached memory mirror.
#[inline]
pub fn purge() {
    unsafe { sh2_cache_purge() };
}

/// Associatively purges the 16-byte cache line covering `addr`.
#[inline(always)]
pub fn purge_line(addr: usize) {
    let purge_addr = CACHE_PURGE_BASE | (addr & !(CACHE_LINE_SIZE - 1));
    unsafe { write_volatile(purge_addr as *mut u32, 0) };
}

/// Purges all 16-byte cache lines covering `[addr, addr + len)`.
pub fn purge_area(addr: usize, len: usize) {
    if len == 0 {
        return;
    }
    let start = addr & !(CACHE_LINE_SIZE - 1);
    let end = (addr + len + CACHE_LINE_SIZE - 1) & !(CACHE_LINE_SIZE - 1);
    let mut cur = start;
    while cur < end {
        purge_line(cur);
        cur += CACHE_LINE_SIZE;
    }
}
