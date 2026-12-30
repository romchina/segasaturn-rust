//! SH-2 (SH7604) Watchdog Timer (WDT) at `0xFFFF_FE80`.

use crate::cpu::intc;
use core::ptr::{read_volatile, write_volatile};

// SH7604 WDT uses 8-bit reads at separate offsets and magic-prefixed 16-bit writes.
const WDT_WTCSR_R: usize = 0xFFFF_FE80;
const WDT_WTCNT_R: usize = 0xFFFF_FE81;
const WDT_WTCSR_W: usize = 0xFFFF_FE80;
const WDT_WTCNT_W: usize = 0xFFFF_FE80;
const WDT_RSTCSR_W: usize = 0xFFFF_FE82;
const WDT_RSTCSR_R: usize = 0xFFFF_FE83;

const INTC_IPRA: usize = 0xFFFF_FEE2;
const INTC_VCRWDT: usize = 0xFFFF_FEE4;

const KEY_WTCSR: u16 = 0xA500;
const KEY_WTCNT: u16 = 0x5A00;
const KEY_RSTCSR_WOVF: u16 = 0xA500;
const KEY_RSTCSR_CTRL: u16 = 0x5A00;

const WTCSR_OVF: u8 = 1 << 7;
const WTCSR_WTIT: u8 = 1 << 6;
const WTCSR_TME: u8 = 1 << 5;
const WTCSR_RSV: u8 = 0x18;

const RSTCSR_WOVF: u8 = 1 << 7;
const RSTCSR_RSTE: u8 = 1 << 6;
const RSTCSR_RSTS: u8 = 1 << 5;

unsafe extern "C" {
    fn yaul_wdt_isr();
}

static mut WDT_HANDLER: Option<fn()> = None;

/// WDT prescaler clock divider (`WTCSR.CKS[2:0]`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WdtClock {
    Div2 = 0,
    Div64 = 1,
    Div128 = 2,
    Div256 = 3,
    Div512 = 4,
    Div1024 = 5,
    Div4096 = 6,
    Div8192 = 7,
}

/// WDT operating mode (`WTCSR.WT/IT`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WdtMode {
    Interval = 0,
    Watchdog = 1,
}

#[inline(always)]
fn read_wtcsr() -> u8 {
    unsafe { read_volatile(WDT_WTCSR_R as *const u8) }
}

#[inline(always)]
fn write_wtcsr(val: u8) {
    unsafe { write_volatile(WDT_WTCSR_W as *mut u16, KEY_WTCSR | (val as u16)) };
}

#[inline(always)]
fn read_rstcsr() -> u8 {
    unsafe { read_volatile(WDT_RSTCSR_R as *const u8) }
}

/// Configures the WDT in Interval Timer mode (stopped, counter = 0, overflow cleared).
pub fn init_interval(clock: WdtClock) {
    unsafe {
        write_volatile(WDT_RSTCSR_W as *mut u16, KEY_RSTCSR_CTRL | 0x00);
        write_volatile(WDT_RSTCSR_W as *mut u16, KEY_RSTCSR_WOVF | 0x00);
    }
    write_wtcsr(WTCSR_RSV | (clock as u8));
    counter_set(0);
}

/// Configures the WDT in Watchdog mode (stopped, counter = 0, overflow cleared).
///
/// When `enable_reset` is `true`, overflow triggers a power-on reset (if `manual_reset` is `false`)
/// or a manual reset (if `manual_reset` is `true`).
pub fn init_watchdog(clock: WdtClock, enable_reset: bool, manual_reset: bool) {
    let mut rst_ctrl = 0u8;
    if enable_reset {
        rst_ctrl |= RSTCSR_RSTE;
    }
    if manual_reset {
        rst_ctrl |= RSTCSR_RSTS;
    }
    unsafe {
        write_volatile(WDT_RSTCSR_W as *mut u16, KEY_RSTCSR_WOVF | 0x00);
        write_volatile(WDT_RSTCSR_W as *mut u16, KEY_RSTCSR_CTRL | (rst_ctrl as u16));
    }
    write_wtcsr(WTCSR_WTIT | WTCSR_RSV | (clock as u8));
    counter_set(0);
}

/// Returns the currently configured WDT mode.
#[inline(always)]
pub fn mode() -> WdtMode {
    if (read_wtcsr() & WTCSR_WTIT) != 0 {
        WdtMode::Watchdog
    } else {
        WdtMode::Interval
    }
}

/// Starts counting (`WTCSR.TME = 1`).
#[inline]
pub fn start() {
    let cur = read_wtcsr();
    write_wtcsr(cur | WTCSR_RSV | WTCSR_TME);
}

/// Stops counting (`WTCSR.TME = 0`).
#[inline]
pub fn stop() {
    let cur = read_wtcsr();
    write_wtcsr((cur | WTCSR_RSV) & !WTCSR_TME);
}

/// Reads the 8-bit WDT counter (`WTCNT`).
#[inline(always)]
pub fn counter_get() -> u8 {
    unsafe { read_volatile(WDT_WTCNT_R as *const u8) }
}

/// Writes the 8-bit WDT counter (`WTCNT`) using the required `0x5A00` prefix.
#[inline(always)]
pub fn counter_set(value: u8) {
    unsafe { write_volatile(WDT_WTCNT_W as *mut u16, KEY_WTCNT | (value as u16)) };
}

/// Returns `true` if either `WTCSR.OVF` (interval) or `RSTCSR.WOVF` (watchdog) is set.
#[inline(always)]
pub fn overflowed() -> bool {
    ((read_wtcsr() & WTCSR_OVF) != 0) || ((read_rstcsr() & RSTCSR_WOVF) != 0)
}

/// Clears both `WTCSR.OVF` and `RSTCSR.WOVF` flags while preserving timer mode and prescaler.
#[inline]
pub fn clear_overflow() {
    let cur = read_wtcsr();
    write_wtcsr((cur | WTCSR_RSV) & !WTCSR_OVF);
    unsafe { write_volatile(WDT_RSTCSR_W as *mut u16, KEY_RSTCSR_WOVF | 0x00) };
}

/// Installs (or clears when `None`) the WDT Interval Timer interrupt handler.
///
/// Configures `VCRWDT` (bits 14:8), `IPRA` (bits 7:4), and installs the SH-2 `rte` trampoline
/// via the Saturn BIOS vector table.
pub fn set_interval_handler(vector: u8, priority: u8, handler: Option<fn()>) {
    intc::without_interrupts(|| unsafe {
        write_volatile(&raw mut WDT_HANDLER, handler);
        if handler.is_some() {
            intc::ihr_set(vector as u32, yaul_wdt_isr as *const () as usize);
            let vcr = read_volatile(INTC_VCRWDT as *const u16);
            write_volatile(
                INTC_VCRWDT as *mut u16,
                (vcr & 0x00FF) | (((vector & 0x7F) as u16) << 8),
            );
            let ipra = read_volatile(INTC_IPRA as *const u16);
            write_volatile(
                INTC_IPRA as *mut u16,
                (ipra & 0xFF0F) | (((priority & 0x0F) as u16) << 4),
            );
        } else {
            let ipra = read_volatile(INTC_IPRA as *const u16);
            write_volatile(INTC_IPRA as *mut u16, ipra & 0xFF0F);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_wdt_dispatch() {
    clear_overflow();
    let handler = unsafe { read_volatile(&raw const WDT_HANDLER) };
    if let Some(f) = handler {
        f();
    }
}
