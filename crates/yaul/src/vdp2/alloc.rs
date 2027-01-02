//! Simple bump allocator for individual 128 KiB VDP2 VRAM banks (`A0`, `A1`, `B0`, `B1`).

use super::VramBank;

/// Size in bytes of a single VDP2 VRAM bank (128 KiB).
pub const VRAM_BANK_SIZE: usize = 0x0002_0000;

/// Linear bump allocator scoped to a single VDP2 VRAM bank or sub-range within it.
#[derive(Debug)]
pub struct Vdp2VramAlloc {
    bank: VramBank,
    base: usize,
    capacity: usize,
    cursor: usize,
}

impl Vdp2VramAlloc {
    /// Creates an allocator spanning the entire 128 KiB `bank`.
    #[inline(always)]
    pub const fn new(bank: VramBank) -> Self {
        Self {
            bank,
            base: 0,
            capacity: VRAM_BANK_SIZE,
            cursor: 0,
        }
    }

    /// Creates an allocator scoped to `[start_offset, start_offset + size)` clamped to `bank`.
    #[inline]
    pub const fn with_range(bank: VramBank, start_offset: usize, size: usize) -> Self {
        let base = if start_offset < VRAM_BANK_SIZE {
            start_offset
        } else {
            VRAM_BANK_SIZE
        };
        let max_size = VRAM_BANK_SIZE - base;
        let capacity = if size < max_size { size } else { max_size };
        Self {
            bank,
            base,
            capacity,
            cursor: 0,
        }
    }

    /// Allocates `bytes` aligned to `align` (treating `0` as `1`), returning the byte offset
    /// relative to the start of `self.bank()`.
    pub fn alloc_bytes(&mut self, bytes: usize, align: usize) -> Option<usize> {
        let a = if align == 0 { 1 } else { align };
        let abs = self.base.checked_add(self.cursor)?;
        let aligned = if a.is_power_of_two() {
            abs.checked_add(a - 1)? & !(a - 1)
        } else {
            let rem = abs % a;
            if rem == 0 {
                abs
            } else {
                abs.checked_add(a - rem)?
            }
        };
        let end = aligned.checked_add(bytes)?;
        let limit = self.base.checked_add(self.capacity)?;
        if end > limit {
            return None;
        }
        self.cursor = end - self.base;
        Some(aligned)
    }

    /// Allocates `bytes` aligned to `align`, returning the CPU-mapped VDP2 VRAM address.
    #[inline]
    pub fn alloc_addr(&mut self, bytes: usize, align: usize) -> Option<usize> {
        self.alloc_bytes(bytes, align)
            .map(|off| self.bank.base_addr() + off)
    }

    /// Returns the backing VDP2 VRAM bank.
    #[inline(always)]
    pub const fn bank(&self) -> VramBank {
        self.bank
    }

    /// Returns the number of bytes consumed from the start of the configured range
    /// (including alignment padding).
    #[inline(always)]
    pub const fn used_bytes(&self) -> usize {
        self.cursor
    }

    /// Returns the number of bytes remaining in the configured range.
    #[inline(always)]
    pub const fn remaining_bytes(&self) -> usize {
        self.capacity - self.cursor
    }

    /// Resets the bump cursor back to the start of the configured range.
    #[inline(always)]
    pub fn reset(&mut self) {
        self.cursor = 0;
    }
}
