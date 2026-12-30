//! Action Replay Plus (ARP / PAR) CS0 detection and comms-link driver.

use core::ptr::{read_volatile, write_volatile};

/// Base address of the Action Replay Plus CS0 ROM.
pub const ARP_ROM_BASE: usize = 0x2200_0000;

/// ARP comms-link data register address (`0x2208_0001`).
pub const ARP_DATA_ADDR: usize = 0x2208_0001;

/// ARP comms-link status register address (`0x2210_0001`).
pub const ARP_STATUS_ADDR: usize = 0x2210_0001;

/// ARP comms-link control/strobe register address (`0x2218_0001`).
pub const ARP_CTRL_ADDR: usize = 0x2218_0001;

/// Status bit indicating incoming data is available to read (or link ready).
const ARP_STATUS_READY: u8 = 0x01;

/// Default busy-wait poll limit for ARP comms operations.
pub const DEFAULT_TIMEOUT_LOOPS: u32 = 0x0010_0000;

/// Handshake request byte sent by [`handshake`].
pub const HANDSHAKE_REQ: u8 = 0x5A;

/// Expected handshake acknowledgement byte returned by the host.
pub const HANDSHAKE_ACK: u8 = 0xA5;

/// Errors returned by Action Replay Plus operations.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ArpError {
    NotPresent,
    Timeout,
    BadHandshake(u8),
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let limit = haystack.len() - needle.len();
    let mut i = 0usize;
    while i <= limit {
        let mut matched = true;
        let mut j = 0usize;
        while j < needle.len() {
            if haystack[i + j] != needle[j] {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            return true;
        }
        i += 1;
    }
    false
}

/// Probes the CS0 ROM header at `0x2200_0000` for an Action Replay Plus / PAR signature.
pub fn is_present() -> bool {
    let mut header = [0u8; 0x80];
    for (i, slot) in header.iter_mut().enumerate() {
        *slot = unsafe { read_volatile((ARP_ROM_BASE + i) as *const u8) };
    }
    if &header[0..16] != b"SEGA SEGASATURN " {
        return false;
    }
    contains_bytes(&header, b"ACTION REPLAY")
        || contains_bytes(&header, b"PRO ACTION")
        || contains_bytes(&header, b"PAR ")
        || contains_bytes(&header, b"DATEL")
}

/// Reads the ARP comms-link status register (`0x2210_0001`).
#[inline(always)]
pub fn status() -> u8 {
    unsafe { read_volatile(ARP_STATUS_ADDR as *const u8) }
}

/// Writes the ARP comms-link control/strobe register (`0x2218_0001`).
#[inline(always)]
pub fn write_ctrl(val: u8) {
    unsafe { write_volatile(ARP_CTRL_ADDR as *mut u8, val) };
}

/// Waits up to `timeout_loops` polls for status ready, then reads one byte from `0x2208_0001`.
pub fn read_byte_timeout(timeout_loops: u32) -> Result<u8, ArpError> {
    let mut i = 0u32;
    while i < timeout_loops {
        if (status() & ARP_STATUS_READY) != 0 {
            let b = unsafe { read_volatile(ARP_DATA_ADDR as *const u8) };
            return Ok(b);
        }
        i += 1;
    }
    Err(ArpError::Timeout)
}

/// Waits up to `timeout_loops` polls for status ready, then writes one byte to `0x2208_0001`
/// and strobes `0x2218_0001`.
pub fn write_byte_timeout(byte: u8, timeout_loops: u32) -> Result<(), ArpError> {
    let mut i = 0u32;
    while i < timeout_loops {
        if (status() & ARP_STATUS_READY) != 0 {
            unsafe { write_volatile(ARP_DATA_ADDR as *mut u8, byte) };
            write_ctrl(0x01);
            return Ok(());
        }
        i += 1;
    }
    Err(ArpError::Timeout)
}

/// Performs a bounded Action Replay Plus comms-link handshake.
///
/// Checks [`is_present`], sends [`HANDSHAKE_REQ`], and verifies [`HANDSHAKE_ACK`].
pub fn handshake(timeout_loops: u32) -> Result<(), ArpError> {
    if !is_present() {
        return Err(ArpError::NotPresent);
    }
    write_byte_timeout(HANDSHAKE_REQ, timeout_loops)?;
    let ack = read_byte_timeout(timeout_loops)?;
    if ack == HANDSHAKE_ACK {
        Ok(())
    } else {
        Err(ArpError::BadHandshake(ack))
    }
}
