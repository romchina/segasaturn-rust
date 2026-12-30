//! SH-2 (SH7604) Serial Communication Interface (SCI) at `0xFFFF_FE00`.

use crate::bios::ClockSpeed;
use crate::cpu::intc;
use core::fmt::{self, Write};
use core::ptr::{read_volatile, write_volatile};

const SCI_SMR: usize = 0xFFFF_FE00;
const SCI_BRR: usize = 0xFFFF_FE01;
const SCI_SCR: usize = 0xFFFF_FE02;
const SCI_TDR: usize = 0xFFFF_FE03;
const SCI_SSR: usize = 0xFFFF_FE04;
const SCI_RDR: usize = 0xFFFF_FE05;

const SCR_TE: u8 = 1 << 5;
const SCR_RE: u8 = 1 << 4;

const SSR_TDRE: u8 = 1 << 7;
const SSR_RDRF: u8 = 1 << 6;
const SSR_ORER: u8 = 1 << 5;
const SSR_FER: u8 = 1 << 4;
const SSR_PER: u8 = 1 << 3;
const SSR_ERRORS: u8 = SSR_ORER | SSR_FER | SSR_PER;

/// Computes `(cks, brr)` for asynchronous SH7604 SCI operation at `baud` bps.
///
/// Uses integer rounding against the SH7604 formula:
/// `BRR = phi / (64 * 2^(2 * cks - 1) * baud) - 1`.
pub const fn brr_for_baud(baud: u32, clock: ClockSpeed) -> (u8, u8) {
    if baud == 0 {
        return (0, 255);
    }
    let phi = match clock {
        ClockSpeed::Mhz26 => 26_874_100u32,
        ClockSpeed::Mhz28 => 28_636_360u32,
    };
    let mut cks: u8 = 0;
    let mut mult: u32 = 32;
    while cks < 4 {
        if let Some(denom) = mult.checked_mul(baud) {
            let q = phi / denom;
            let rem = phi % denom;
            let rounded = if rem >= denom / 2 {
                q.saturating_add(1)
            } else {
                q
            };
            if rounded == 0 {
                return (cks, 0);
            }
            let n = rounded - 1;
            if n <= 255 {
                return (cks, n as u8);
            }
        } else {
            return (cks, 0);
        }
        cks += 1;
        mult <<= 2;
    }
    (3, 255)
}

/// Initializes the SH7604 SCI in 8N1 asynchronous mode at `baud` bps (polling TX/RX).
pub fn init(baud: u32, clock: ClockSpeed) {
    let (cks, brr) = brr_for_baud(baud, clock);
    unsafe {
        // Disable TX/RX, interrupts, and external clock output.
        write_volatile(SCI_SCR as *mut u8, 0x00);
        // 8-bit, no parity, 1 stop bit, async, internal clock prescaler `cks`.
        write_volatile(SCI_SMR as *mut u8, cks & 0x03);
        write_volatile(SCI_BRR as *mut u8, brr);
    }

    // Wait at least one bit period for the baud-rate generator to stabilize.
    let delay_iters = ((32u32 << (2 * (cks as u32))) * ((brr as u32) + 1)).min(32_768);
    for _ in 0..delay_iters {
        intc::nop();
    }

    unsafe {
        // Clear RDRF and error flags while leaving TDRE untouched (write 1 leaves flag as-is).
        let _ = read_volatile(SCI_SSR as *const u8);
        write_volatile(SCI_SSR as *mut u8, SSR_TDRE);
        write_volatile(SCI_SCR as *mut u8, SCR_TE | SCR_RE);
    }
}

/// Clears overrun (`ORER`), framing (`FER`), and parity (`PER`) error flags.
#[inline]
pub fn clear_errors() {
    unsafe {
        let ssr = read_volatile(SCI_SSR as *const u8);
        if (ssr & SSR_ERRORS) != 0 {
            write_volatile(SCI_SSR as *mut u8, (ssr | SSR_TDRE | SSR_RDRF) & !SSR_ERRORS);
        }
    }
}

/// Transmits a single byte, blocking until `TDR` is empty.
#[inline]
pub fn write_byte(byte: u8) {
    unsafe {
        let mut ssr;
        loop {
            ssr = read_volatile(SCI_SSR as *const u8);
            if (ssr & SSR_TDRE) != 0 {
                break;
            }
        }
        write_volatile(SCI_TDR as *mut u8, byte);
        // Clear TDRE without clearing RDRF or error flags.
        write_volatile(SCI_SSR as *mut u8, (ssr | SSR_RDRF | SSR_ERRORS) & !SSR_TDRE);
    }
}

/// Attempts to receive a byte without blocking; clears and discards corrupted error frames.
#[inline]
pub fn try_read_byte() -> Option<u8> {
    unsafe {
        let ssr = read_volatile(SCI_SSR as *const u8);
        if (ssr & SSR_ERRORS) != 0 {
            let _ = read_volatile(SCI_RDR as *const u8);
            // Clear RDRF and error flags while leaving TDRE untouched.
            write_volatile(SCI_SSR as *mut u8, SSR_TDRE);
            return None;
        }
        if (ssr & SSR_RDRF) == 0 {
            return None;
        }
        let byte = read_volatile(SCI_RDR as *const u8);
        // Clear RDRF without clearing TDRE or error flags.
        write_volatile(SCI_SSR as *mut u8, (ssr | SSR_TDRE | SSR_ERRORS) & !SSR_RDRF);
        Some(byte)
    }
}

/// Blocks until a valid byte is received from the SCI.
#[inline]
pub fn read_byte() -> u8 {
    loop {
        if let Some(b) = try_read_byte() {
            return b;
        }
    }
}

/// Writes a UTF-8 string's raw bytes over the SCI.
#[inline]
pub fn write_str(s: &str) {
    for b in s.bytes() {
        write_byte(b);
    }
}

/// Zero-sized `core::fmt::Write` adapter targeting the SH7604 SCI.
pub struct SciWriter;

impl Write for SciWriter {
    #[inline]
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_str(s);
        Ok(())
    }
}
