//! SH-2 32/64-bit hardware divider (DIVU) at `0xFFFF_FF00`.

use crate::cpu::intc;
use core::ptr::{read_volatile, write_volatile};

const DIVU_DVSR: usize = 0xFFFF_FF00;
const DIVU_DVDNT: usize = 0xFFFF_FF04;
const DIVU_DVCR: usize = 0xFFFF_FF08;
const DIVU_DVDNTH: usize = 0xFFFF_FF10;
const DIVU_DVDNTL: usize = 0xFFFF_FF14;
const DIVU_DVDNTUL: usize = 0xFFFF_FF1C;

/// Performs signed 32-bit / 32-bit division, returning `(quotient, remainder)`.
pub fn div_32_32(num: i32, den: i32) -> (i32, i32) {
    intc::without_interrupts(|| unsafe {
        write_volatile(DIVU_DVCR as *mut u32, 0);
        write_volatile(DIVU_DVSR as *mut i32, den);
        write_volatile(DIVU_DVDNT as *mut i32, num);
        let q = read_volatile(DIVU_DVDNTL as *const i32);
        let r = read_volatile(DIVU_DVDNTUL as *const i32);
        (q, r)
    })
}

/// Performs signed 64-bit / 32-bit division, returning `(quotient, remainder)`.
pub fn div_64_32(num: i64, den: i32) -> (i32, i32) {
    intc::without_interrupts(|| unsafe {
        write_volatile(DIVU_DVCR as *mut u32, 0);
        write_volatile(DIVU_DVSR as *mut i32, den);
        write_volatile(DIVU_DVDNTH as *mut i32, (num >> 32) as i32);
        write_volatile(DIVU_DVDNTL as *mut i32, num as i32);
        let q = read_volatile(DIVU_DVDNTL as *const i32);
        let r = read_volatile(DIVU_DVDNTUL as *const i32);
        (q, r)
    })
}
