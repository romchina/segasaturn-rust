//! SCU DMA controller (3 levels) for high-speed HWRAM <-> A-Bus/B-Bus transfers.

use crate::cpu::cache;
use core::ptr::{read_volatile, write_volatile};

const SCU_BASE: usize = 0x25FE_0000;
const SCU_DSTA: usize = SCU_BASE + 0x007C;

const REG_DNR: usize = 0x00;
const REG_DNW: usize = 0x04;
const REG_DNC: usize = 0x08;
const REG_DNAD: usize = 0x0C;
const REG_DNEN: usize = 0x10;
const REG_DNMD: usize = 0x14;

const LWRAM_PHYS_START: usize = 0x0020_0000;
const LWRAM_PHYS_END: usize = 0x0030_0000;
const INDIRECT_END_BIT: u32 = 0x8000_0000;

/// Single 12-byte entry in a Sega Saturn SCU Indirect Mode DMA table.
///
/// The final entry in a table must have bit 31 set on `src` via [`DmaIndirectEntry::end`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct DmaIndirectEntry {
    pub byte_count: u32,
    pub dst: u32,
    pub src: u32,
}

impl DmaIndirectEntry {
    #[inline(always)]
    pub const fn new(dst: u32, src: u32, byte_count: u32) -> Self {
        Self {
            byte_count,
            dst,
            src: cache::uncached_addr(src as usize) as u32,
        }
    }

    /// Marks this entry as the last entry in an indirect DMA table (sets bit 31 of `src`).
    #[inline(always)]
    pub const fn end(mut self) -> Self {
        self.src |= INDIRECT_END_BIT;
        self
    }
}

#[inline(always)]
const fn is_lwram(addr: usize) -> bool {
    let phys = addr & 0x0FFF_FFFF;
    phys >= LWRAM_PHYS_START && phys < LWRAM_PHYS_END
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Level {
    Level0 = 0,
    Level1 = 1,
    Level2 = 2,
}

impl Level {
    const fn base(self) -> usize {
        SCU_BASE + (self as usize) * 0x20
    }
}

pub fn init() {
    for lvl in [Level::Level0, Level::Level1, Level::Level2] {
        stop(lvl);
    }
}

#[inline(always)]
pub fn stop(level: Level) {
    unsafe { write_volatile((level.base() + REG_DNEN) as *mut u32, 0) };
}

#[inline(always)]
pub fn is_busy(level: Level) -> bool {
    let dsta = unsafe { read_volatile(SCU_DSTA as *const u32) };
    let mask = 0x30u32 << ((level as u32) * 4);
    (dsta & mask) != 0
}

#[inline]
pub fn wait(level: Level) {
    while is_busy(level) {}
}

fn cpu_copy_fallback(dst_addr: usize, src_addr: usize, len_bytes: usize) {
    let mut i = 0usize;
    while i + 4 <= len_bytes {
        let word = unsafe { read_volatile((src_addr + i) as *const u32) };
        unsafe { write_volatile((dst_addr + i) as *mut u32, word) };
        i += 4;
    }
    while i + 2 <= len_bytes {
        let half = unsafe { read_volatile((src_addr + i) as *const u16) };
        unsafe { write_volatile((dst_addr + i) as *mut u16, half) };
        i += 2;
    }
    while i < len_bytes {
        let byte = unsafe { read_volatile((src_addr + i) as *const u8) };
        unsafe { write_volatile((dst_addr + i) as *mut u8, byte) };
        i += 1;
    }
}

/// Starts an asynchronous SCU DMA transfer without waiting.
///
/// Returns `false` if CPU fallback (LWRAM or 0 bytes) completed synchronously, `true` if DMA is in flight.
pub fn transfer_async(level: Level, dst_addr: usize, src_addr: usize, len_bytes: usize) -> bool {
    if len_bytes == 0 {
        return false;
    }

    if is_lwram(src_addr) || is_lwram(dst_addr) {
        cpu_copy_fallback(dst_addr, src_addr, len_bytes);
        return false;
    }

    if level == Level::Level2 {
        wait(Level::Level1);
    }
    wait(level);
    stop(level);

    let base = level.base();
    unsafe {
        write_volatile((base + REG_DNR) as *mut u32, cache::uncached_addr(src_addr) as u32);
        write_volatile((base + REG_DNW) as *mut u32, dst_addr as u32);
        write_volatile((base + REG_DNC) as *mut u32, len_bytes as u32);
        // +4 read stride (bit 8), +2 write stride for B-Bus (bits 2:0 = 1)
        write_volatile((base + REG_DNAD) as *mut u32, 0x0000_0101);
        // Direct mode | RUP (0x10000) | WUP (0x100) | immediate start factor (7)
        write_volatile((base + REG_DNMD) as *mut u32, 0x0001_0107);
        // Enable & start DMA transfer
        write_volatile((base + REG_DNEN) as *mut u32, 0x0000_0101);
    }
    true
}

/// Transfers `len_bytes` from `src_addr` (HWRAM) to `dst_addr` (e.g., VDP1/VDP2 VRAM) and waits.
///
/// Falls back to CPU copies when `src_addr` or `dst_addr` is in LWRAM (where SCU DMA locks up
/// real hardware).
pub fn transfer_blocking(level: Level, dst_addr: usize, src_addr: usize, len_bytes: usize) {
    if transfer_async(level, dst_addr, src_addr, len_bytes) {
        wait(level);
    }
}

/// Transfers `rows` strided rows of `row_bytes` each using SCU Direct Mode DMA (avoiding
/// SCU Rev 2.1 Indirect Mode errata).
///
/// Returns `false` without transferring if `src_base` or `dst_base` lies in LWRAM so callers
/// can fall back cleanly to SH-2 CPU-DMAC. Returns `true` on completion.
pub fn transfer_2d_blocking(
    level: Level,
    dst_base: usize,
    dst_pitch: usize,
    src_base: usize,
    src_pitch: usize,
    row_bytes: usize,
    rows: usize,
) -> bool {
    if row_bytes == 0 || rows == 0 {
        return true;
    }
    if is_lwram(src_base) || is_lwram(dst_base) {
        return false;
    }

    if level == Level::Level2 {
        wait(Level::Level1);
    }
    wait(level);
    stop(level);

    let base = level.base();
    unsafe {
        // +4 read stride (bit 8), +2 write stride for B-Bus (bits 2:0 = 1)
        write_volatile((base + REG_DNAD) as *mut u32, 0x0000_0101);
        // Direct mode | RUP (0x10000) | WUP (0x100) | immediate start factor (7)
        write_volatile((base + REG_DNMD) as *mut u32, 0x0001_0107);
    }

    let mut src_row = cache::uncached_addr(src_base);
    let mut dst_row = dst_base;
    for _ in 0..rows {
        unsafe {
            write_volatile((base + REG_DNR) as *mut u32, src_row as u32);
            write_volatile((base + REG_DNW) as *mut u32, dst_row as u32);
            write_volatile((base + REG_DNC) as *mut u32, row_bytes as u32);
            write_volatile((base + REG_DNEN) as *mut u32, 0x0000_0101);
        }
        wait(level);
        stop(level);
        src_row += src_pitch;
        dst_row += dst_pitch;
    }

    true
}

/// Starts an asynchronous SCU Indirect Mode DMA transfer table without waiting.
///
/// `entries` must remain valid and unmodified until completion, and its final entry must have
/// bit 31 set on `src` via [`DmaIndirectEntry::end`]. Returns `false` if empty or if CPU fallback
/// (when the table or any entry touches LWRAM) completed synchronously, `true` if DMA is in flight.
pub fn transfer_indirect_async(level: Level, entries: &[DmaIndirectEntry]) -> bool {
    if entries.is_empty() {
        return false;
    }

    let table_addr = entries.as_ptr() as usize;
    let mut needs_cpu = is_lwram(table_addr);
    if !needs_cpu {
        for entry in entries {
            let src = (entry.src & !INDIRECT_END_BIT) as usize;
            let dst = entry.dst as usize;
            if is_lwram(src) || is_lwram(dst) {
                needs_cpu = true;
                break;
            }
            if (entry.src & INDIRECT_END_BIT) != 0 {
                break;
            }
        }
    }

    if needs_cpu {
        for entry in entries {
            let src = (entry.src & !INDIRECT_END_BIT) as usize;
            if entry.byte_count != 0 {
                cpu_copy_fallback(entry.dst as usize, src, entry.byte_count as usize);
            }
            if (entry.src & INDIRECT_END_BIT) != 0 {
                break;
            }
        }
        return false;
    }

    if level == Level::Level2 {
        wait(Level::Level1);
    }
    wait(level);
    stop(level);

    let base = level.base();
    unsafe {
        // Indirect mode stores the uncached table pointer in REG_DNW (+0x04).
        write_volatile((base + REG_DNW) as *mut u32, cache::uncached_addr(table_addr) as u32);
        // +4 read stride (bit 8), +2 write stride for B-Bus (bits 2:0 = 1)
        write_volatile((base + REG_DNAD) as *mut u32, 0x0000_0101);
        // Indirect mode (0x0100_0000) | WUP (0x100) | immediate start factor (7)
        write_volatile((base + REG_DNMD) as *mut u32, 0x0100_0107);
        // Enable & start DMA transfer
        write_volatile((base + REG_DNEN) as *mut u32, 0x0000_0101);
    }
    true
}

/// Executes an SCU Indirect Mode DMA transfer table and waits for completion.
pub fn transfer_indirect_blocking(level: Level, entries: &[DmaIndirectEntry]) {
    if transfer_indirect_async(level, entries) {
        wait(level);
    }
}
