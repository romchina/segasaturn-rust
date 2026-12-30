//! SCU Timer 0 and Timer 1 registers.

use core::ptr::write_volatile;

const SCU_T0C: usize = 0x25FE_0090;
const SCU_T1S: usize = 0x25FE_0094;
const SCU_T1MD: usize = 0x25FE_0098;

#[inline]
pub fn t0_compare_set(line: u16) {
    unsafe { write_volatile(SCU_T0C as *mut u32, (line & 0x03FF) as u32) };
}

#[inline]
pub fn t1_value_set(value: u16) {
    unsafe { write_volatile(SCU_T1S as *mut u32, (value & 0x01FF) as u32) };
}

#[inline]
pub fn t1_enable(enable: bool, line_mode: bool) {
    let mut val = 0u32;
    if enable {
        val |= 0x0001;
    }
    if line_mode {
        val |= 0x0100;
    }
    unsafe { write_volatile(SCU_T1MD as *mut u32, val) };
}
