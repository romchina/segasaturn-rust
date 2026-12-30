//! SH-2 Free-Running Timer (FRT) at `0xFFFF_FE10`.

use crate::bios::ClockSpeed;
use core::ptr::{read_volatile, write_volatile};

const FRT_TIER: usize = 0xFFFF_FE10;
const FRT_FTCSR: usize = 0xFFFF_FE11;
const FRT_FRCH: usize = 0xFFFF_FE12;
const FRT_FRCL: usize = 0xFFFF_FE13;
const FRT_TCR: usize = 0xFFFF_FE16;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ClockDiv {
    Div8 = 0,
    Div32 = 1,
    Div128 = 2,
}

impl ClockDiv {
    pub const fn factor(self) -> u32 {
        match self {
            ClockDiv::Div8 => 8,
            ClockDiv::Div32 => 32,
            ClockDiv::Div128 => 128,
        }
    }
}

pub fn init(div: ClockDiv) {
    unsafe {
        // Clear interrupt enables and status flags.
        let tier = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier & !0x8E);
        let ftcsr = read_volatile(FRT_FTCSR as *const u8);
        write_volatile(FRT_FTCSR as *mut u8, ftcsr & !0x8F);
        // Set internal clock divider.
        let tcr = read_volatile(FRT_TCR as *const u8);
        write_volatile(FRT_TCR as *mut u8, (tcr & !0x83) | (div as u8));
    }
    count_set(0);
}

#[inline(always)]
pub fn count_get() -> u16 {
    // Reading FRCH latches FRCL on SH7604.
    let hi = unsafe { read_volatile(FRT_FRCH as *const u8) } as u16;
    let lo = unsafe { read_volatile(FRT_FRCL as *const u8) } as u16;
    (hi << 8) | lo
}

#[inline(always)]
pub fn count_set(value: u16) {
    unsafe {
        write_volatile(FRT_FRCH as *mut u8, (value >> 8) as u8);
        write_volatile(FRT_FRCL as *mut u8, (value & 0xFF) as u8);
    }
}

/// Converts a 16-bit FRT tick delta into microseconds using integer arithmetic.
#[inline]
pub const fn ticks_to_us(ticks: u16, div: ClockDiv, clock: ClockSpeed) -> u32 {
    let denom = match clock {
        ClockSpeed::Mhz26 => 2687,
        ClockSpeed::Mhz28 => 2864,
    };
    ((ticks as u32) * div.factor() * 100) / denom
}
