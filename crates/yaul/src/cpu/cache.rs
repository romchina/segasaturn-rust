//! SH-2 on-chip cache control (CCR at `0xFFFF_FE92`) and purge helpers.

use core::ptr::{read_volatile, write_volatile};

const CCR_ADDR: usize = 0xFFFF_FE92;
const CACHE_PURGE_BASE: usize = 0x4000_0000;
const CACHE_THROUGH_BIT: usize = 0x2000_0000;
const CACHE_LINE_SIZE: usize = 16;

unsafe extern "C" {
    fn sh2_cache_purge();
}

#[inline(always)]
pub const fn uncached_addr(addr: usize) -> usize {
    addr | CACHE_THROUGH_BIT
}

#[inline(always)]
pub fn enable() {
    let ccr = unsafe { read_volatile(CCR_ADDR as *const u8) };
    unsafe { write_volatile(CCR_ADDR as *mut u8, ccr | 0x01) };
}

#[inline(always)]
pub fn disable() {
    let ccr = unsafe { read_volatile(CCR_ADDR as *const u8) };
    unsafe { write_volatile(CCR_ADDR as *mut u8, ccr & !0x01) };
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
