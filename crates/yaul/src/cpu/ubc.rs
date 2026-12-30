//! SH-2 (SH7604) User Break Controller (UBC) at `0xFFFF_FF40`.

use core::ptr::{read_volatile, write_volatile};

const UBC_BARA: usize = 0xFFFF_FF40;
const UBC_BAMRA: usize = 0xFFFF_FF44;
const UBC_BBRA: usize = 0xFFFF_FF48;
const UBC_BARB: usize = 0xFFFF_FF60;
const UBC_BAMRB: usize = 0xFFFF_FF64;
const UBC_BBRB: usize = 0xFFFF_FF68;
const UBC_BDRB: usize = 0xFFFF_FF70;
const UBC_BDMRB: usize = 0xFFFF_FF74;
const UBC_BRCR: usize = 0xFFFF_FF78;

const BRCR_CMFA: u16 = 1 << 15;
const BRCR_CMFB: u16 = 1 << 14;
const BRCR_SEQ: u16 = 1 << 11;
const BRCR_PCBA: u16 = 1 << 10;
const BRCR_DBEB: u16 = 1 << 7;
const BRCR_PCBB: u16 = 1 << 6;
const BRCR_FLAGS: u16 = BRCR_CMFA | BRCR_CMFB;

/// Bus master cycle selector (`BBRA`/`BBRB` bits 7:6).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum BusSelect {
    Disabled = 0 << 6,
    Cpu = 1 << 6,
    Dmac = 2 << 6,
    CpuOrDmac = 3 << 6,
}

/// Access kind selector (`BBRA`/`BBRB` bits 5:4).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum AccessType {
    Disabled = 0 << 4,
    Instruction = 1 << 4,
    Data = 2 << 4,
    Either = 3 << 4,
}

/// Read/write direction selector (`BBRA`/`BBRB` bits 3:2).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum ReadWrite {
    Disabled = 0 << 2,
    Read = 1 << 2,
    Write = 2 << 2,
    Either = 3 << 2,
}

/// Operand size selector (`BBRA`/`BBRB` bits 1:0).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum OperandSize {
    Any = 0,
    Byte = 1,
    Word = 2,
    Long = 3,
}

/// Match condition for UBC Channel A or Channel B.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct BreakConfig {
    pub addr: u32,
    /// Bitmask where `1` ignores the corresponding address bit in comparison.
    pub addr_mask: u32,
    pub bus: BusSelect,
    pub access: AccessType,
    pub rw: ReadWrite,
    pub size: OperandSize,
    /// For instruction breaks: `false` breaks before execution, `true` after.
    pub post_exec: bool,
}

impl BreakConfig {
    #[inline(always)]
    pub const fn bbr(self) -> u16 {
        (self.bus as u16) | (self.access as u16) | (self.rw as u16) | (self.size as u16)
    }

    #[inline(always)]
    pub const fn instruction_exec(addr: u32, post_exec: bool) -> Self {
        Self {
            addr,
            addr_mask: 0,
            bus: BusSelect::Cpu,
            access: AccessType::Instruction,
            rw: ReadWrite::Read,
            size: OperandSize::Any,
            post_exec,
        }
    }

    #[inline(always)]
    pub const fn data_write(addr: u32, addr_mask: u32, size: OperandSize) -> Self {
        Self {
            addr,
            addr_mask,
            bus: BusSelect::Cpu,
            access: AccessType::Data,
            rw: ReadWrite::Write,
            size,
            post_exec: false,
        }
    }
}

/// Configures UBC Channel A with the given address and bus-cycle match condition.
pub fn configure_a(cfg: BreakConfig) {
    unsafe {
        write_volatile(UBC_BBRA as *mut u16, 0);
        write_volatile(UBC_BARA as *mut u32, cfg.addr);
        write_volatile(UBC_BAMRA as *mut u32, cfg.addr_mask);
        let mut brcr = read_volatile(UBC_BRCR as *const u16) | BRCR_FLAGS;
        if cfg.post_exec {
            brcr |= BRCR_PCBA;
        } else {
            brcr &= !BRCR_PCBA;
        }
        // Clear any stale CMFA flag when arming Channel A.
        write_volatile(UBC_BRCR as *mut u16, brcr & !BRCR_CMFA);
        write_volatile(UBC_BBRA as *mut u16, cfg.bbr());
    }
}

/// Configures UBC Channel B with the given address and bus-cycle match condition.
pub fn configure_b(cfg: BreakConfig) {
    unsafe {
        write_volatile(UBC_BBRB as *mut u16, 0);
        write_volatile(UBC_BARB as *mut u32, cfg.addr);
        write_volatile(UBC_BAMRB as *mut u32, cfg.addr_mask);
        let mut brcr = read_volatile(UBC_BRCR as *const u16) | BRCR_FLAGS;
        if cfg.post_exec {
            brcr |= BRCR_PCBB;
        } else {
            brcr &= !BRCR_PCBB;
        }
        // Clear any stale CMFB flag when arming Channel B.
        write_volatile(UBC_BRCR as *mut u16, brcr & !BRCR_CMFB);
        write_volatile(UBC_BBRB as *mut u16, cfg.bbr());
    }
}

/// Enables data-value matching on UBC Channel B (`BDRB`/`BDMRB` and `BRCR.DBEB`).
///
/// Bits set to `1` in `data_mask` are ignored during comparison.
pub fn configure_b_data(data: u32, data_mask: u32) {
    unsafe {
        write_volatile(UBC_BDRB as *mut u32, data);
        write_volatile(UBC_BDMRB as *mut u32, data_mask);
        let brcr = read_volatile(UBC_BRCR as *const u16) | BRCR_FLAGS | BRCR_DBEB;
        write_volatile(UBC_BRCR as *mut u16, brcr);
    }
}

/// Disables data-value matching on UBC Channel B (`BRCR.DBEB = 0`).
pub fn disable_b_data() {
    unsafe {
        let brcr = (read_volatile(UBC_BRCR as *const u16) | BRCR_FLAGS) & !BRCR_DBEB;
        write_volatile(UBC_BRCR as *mut u16, brcr);
    }
}

/// Enables or disables sequential break mode (Channel A followed by Channel B).
pub fn set_sequential(enabled: bool) {
    unsafe {
        let mut brcr = read_volatile(UBC_BRCR as *const u16) | BRCR_FLAGS;
        if enabled {
            brcr |= BRCR_SEQ;
        } else {
            brcr &= !BRCR_SEQ;
        }
        write_volatile(UBC_BRCR as *mut u16, brcr);
    }
}

/// Disables UBC Channel A.
pub fn disable_a() {
    unsafe { write_volatile(UBC_BBRA as *mut u16, 0) };
}

/// Disables UBC Channel B (including data matching).
pub fn disable_b() {
    unsafe {
        write_volatile(UBC_BBRB as *mut u16, 0);
        let brcr = (read_volatile(UBC_BRCR as *const u16) | BRCR_FLAGS) & !BRCR_DBEB;
        write_volatile(UBC_BRCR as *mut u16, brcr);
    }
}

/// Disables both UBC channels, sequential mode, data matching, and clears match flags.
pub fn disable_all() {
    unsafe {
        write_volatile(UBC_BBRA as *mut u16, 0);
        write_volatile(UBC_BBRB as *mut u16, 0);
        write_volatile(UBC_BRCR as *mut u16, 0);
    }
}

/// Returns `true` if Channel A has matched (`BRCR.CMFA`).
#[inline(always)]
pub fn is_matched_a() -> bool {
    (unsafe { read_volatile(UBC_BRCR as *const u16) } & BRCR_CMFA) != 0
}

/// Returns `true` if Channel B has matched (`BRCR.CMFB`).
#[inline(always)]
pub fn is_matched_b() -> bool {
    (unsafe { read_volatile(UBC_BRCR as *const u16) } & BRCR_CMFB) != 0
}

/// Clears both `BRCR.CMFA` and `BRCR.CMFB` match flags while preserving control bits.
#[inline]
pub fn clear_flags() {
    unsafe {
        let brcr = read_volatile(UBC_BRCR as *const u16) & !BRCR_FLAGS;
        write_volatile(UBC_BRCR as *mut u16, brcr);
    }
}
