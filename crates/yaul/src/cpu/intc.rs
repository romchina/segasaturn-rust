//! SH-2 interrupt mask, status register, and BIOS CPU vector helpers backed by `asm/sh2.S`.

use core::ptr::read_volatile;

const BIOS_CPU_IHR_SET: usize = 0x0600_0310;
const BIOS_CPU_IHR_GET: usize = 0x0600_0314;

/// Vector table offset added to select the Slave SH-2 interrupt vector table.
pub const SLAVE_VECTOR_BASE: u32 = 0x0100;
/// CPU Free-Running Timer Input Capture Interrupt vector (used for Master/Slave notifications).
pub const VECTOR_FRT_ICI: u32 = 0x64;
/// Slave SH-2 entry point vector installed via BIOS before issuing `SMPC SSHON`.
pub const VECTOR_SLAVE_ENTRY: u32 = 0x94;

unsafe extern "C" {
    fn sh2_sr_get() -> u32;
    fn sh2_sr_set(value: u32);
    fn sh2_vbr_get() -> u32;
    fn sh2_vbr_set(value: u32);
    fn sh2_nop();
    fn sh2_sleep();
}

/// Installs a CPU interrupt/exception handler via the Saturn BIOS (`0x0600_0310`).
///
/// Add [`SLAVE_VECTOR_BASE`] to `vector` to modify the Slave SH-2 vector table.
#[inline]
pub fn ihr_set(vector: u32, handler: usize) {
    let func_addr = unsafe { read_volatile(BIOS_CPU_IHR_SET as *const usize) };
    let func: extern "C" fn(u32, usize) = unsafe { core::mem::transmute(func_addr) };
    func(vector, handler);
}

/// Reads the currently installed CPU interrupt/exception handler via the Saturn BIOS (`0x0600_0314`).
#[inline]
pub fn ihr_get(vector: u32) -> usize {
    let func_addr = unsafe { read_volatile(BIOS_CPU_IHR_GET as *const usize) };
    let func: extern "C" fn(u32) -> usize = unsafe { core::mem::transmute(func_addr) };
    func(vector)
}

#[inline(always)]
pub fn sr_get() -> u32 {
    unsafe { sh2_sr_get() }
}

/// # Safety
/// Modifying `SR` bits outside the interrupt mask affects CPU execution state.
#[inline(always)]
pub unsafe fn sr_set(value: u32) {
    unsafe { sh2_sr_set(value) };
}

#[inline(always)]
pub fn vbr_get() -> u32 {
    unsafe { sh2_vbr_get() }
}

/// # Safety
/// `vbr` must point to a valid 4-byte-aligned SH-2 vector table.
#[inline(always)]
pub unsafe fn vbr_set(vbr: u32) {
    unsafe { sh2_vbr_set(vbr) };
}

#[inline(always)]
pub fn nop() {
    unsafe { sh2_nop() };
}

#[inline(always)]
pub fn sleep() {
    unsafe { sh2_sleep() };
}

/// Returns the current SH-2 interrupt mask level (`0` = all enabled, `15` = all masked).
#[inline(always)]
pub fn mask_get() -> u8 {
    ((sr_get() >> 4) & 0x0F) as u8
}

/// Sets the SH-2 interrupt mask level (`0`..=`15`).
#[inline(always)]
pub fn mask_set(level: u8) {
    let sr = (sr_get() & !0x0000_00F0) | (((level & 0x0F) as u32) << 4);
    unsafe { sr_set(sr) };
}

/// Executes `f` with all maskable SH-2 interrupts disabled, then restores the prior mask.
#[inline]
pub fn without_interrupts<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let prev = mask_get();
    mask_set(15);
    let result = f();
    mask_set(prev);
    result
}
