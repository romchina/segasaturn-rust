//! Sega Saturn BIOS service wrappers.

use core::ptr::read_volatile;

const BIOS_POWER_PERSISTENT_MEM: usize = 0x0600_0210;
const BIOS_CD_PLAYER_EXEC: usize = 0x0600_026C;
const BIOS_CLOCK_SPEED_CHG: usize = 0x0600_0320;
const BIOS_CLOCK_SPEED_CUR: usize = 0x0600_0324;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ClockSpeed {
    Mhz26 = 0,
    Mhz28 = 1,
}

impl ClockSpeed {
    pub const fn mhz(self) -> u32 {
        match self {
            ClockSpeed::Mhz26 => 26,
            ClockSpeed::Mhz28 => 28,
        }
    }
}

/// Returns the current system CPU clock mode reported by the Saturn BIOS.
#[inline]
pub fn clock_speed_get() -> ClockSpeed {
    let raw = unsafe { read_volatile(BIOS_CLOCK_SPEED_CUR as *const u32) };
    if raw == 0 {
        ClockSpeed::Mhz26
    } else {
        ClockSpeed::Mhz28
    }
}

/// Switches the system CPU clock between 26 MHz (320/640 modes) and 28 MHz (352/704 modes).
///
/// # Safety
/// Must be called cleanly when peripheral/VDP timing matches the requested clock speed.
#[inline]
pub unsafe fn clock_speed_change(speed: ClockSpeed) {
    let func_addr = unsafe { read_volatile(BIOS_CLOCK_SPEED_CHG as *const usize) };
    let func: extern "C" fn(u8) = unsafe { core::mem::transmute(func_addr) };
    func(speed as u8);
}

/// Returns a pointer to the BIOS power-persistent memory region.
#[inline]
pub const fn power_persistent_memory() -> *mut u8 {
    BIOS_POWER_PERSISTENT_MEM as *mut u8
}

/// Transfers control back to the Saturn BIOS CD player screen.
#[inline]
pub fn cd_player_execute() -> ! {
    let func_addr = unsafe { read_volatile(BIOS_CD_PLAYER_EXEC as *const usize) };
    let func: extern "C" fn() -> ! = unsafe { core::mem::transmute(func_addr) };
    func()
}
