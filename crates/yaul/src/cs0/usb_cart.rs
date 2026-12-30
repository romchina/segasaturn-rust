//! Sega Saturn USB Dev Cart (FTDI FT245R FIFO) CS0 driver.

use core::ptr::{read_volatile, write_volatile};

/// FTDI FIFO data port address on CS0.
pub const USB_FIFO_ADDR: usize = 0x2210_0001;

/// FTDI FIFO status flags address on CS0.
pub const USB_FLAGS_ADDR: usize = 0x2220_0001;

/// Active-low `RXF#` flag: `0` indicates at least one byte is ready to read.
pub const USB_FLAG_RXF_N: u8 = 0x01;

/// Active-low `TXE#` flag: `0` indicates the TX FIFO can accept a byte.
pub const USB_FLAG_TXE_N: u8 = 0x02;

/// Default busy-wait loop limit for byte transfers.
pub const DEFAULT_TIMEOUT_LOOPS: u32 = 0x0010_0000;

/// Errors returned by USB dev cart I/O operations.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum UsbError {
    Timeout,
    InvalidCommand,
    CrcMismatch,
    BufferTooSmall,
}

/// Host-protocol command opcodes used by Saturn USB dev cart tools.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum UsbCommand {
    Download = 1,
    Execute = 2,
    Upload = 3,
    Log = 4,
    GetStatus = 5,
    Unknown = 0xFF,
}

impl UsbCommand {
    /// Decodes a raw command opcode byte.
    pub const fn from_u8(val: u8) -> Self {
        match val {
            1 => UsbCommand::Download,
            2 => UsbCommand::Execute,
            3 => UsbCommand::Upload,
            4 => UsbCommand::Log,
            5 => UsbCommand::GetStatus,
            _ => UsbCommand::Unknown,
        }
    }
}

/// Reads the raw FTDI flags byte from `0x2220_0001`.
#[inline(always)]
pub fn flags() -> u8 {
    unsafe { read_volatile(USB_FLAGS_ADDR as *const u8) }
}

/// Returns `true` when the USB receive FIFO contains at least one readable byte (`RXF# == 0`).
#[inline(always)]
pub fn can_read() -> bool {
    (flags() & USB_FLAG_RXF_N) == 0
}

/// Returns `true` when the USB transmit FIFO can accept another byte (`TXE# == 0`).
#[inline(always)]
pub fn can_write() -> bool {
    (flags() & USB_FLAG_TXE_N) == 0
}

/// Waits up to `timeout_loops` polls for `RXF# == 0` and reads one byte from the FIFO.
pub fn read_byte_timeout(timeout_loops: u32) -> Result<u8, UsbError> {
    let mut i = 0u32;
    while i < timeout_loops {
        if can_read() {
            return Ok(unsafe { read_volatile(USB_FIFO_ADDR as *const u8) });
        }
        i += 1;
    }
    Err(UsbError::Timeout)
}

/// Waits up to `timeout_loops` polls for `TXE# == 0` and writes one byte to the FIFO.
pub fn write_byte_timeout(byte: u8, timeout_loops: u32) -> Result<(), UsbError> {
    let mut i = 0u32;
    while i < timeout_loops {
        if can_write() {
            unsafe { write_volatile(USB_FIFO_ADDR as *mut u8, byte) };
            return Ok(());
        }
        i += 1;
    }
    Err(UsbError::Timeout)
}

/// Reads `dst.len()` bytes from the USB FIFO with a per-byte polling timeout.
pub fn read_bytes(dst: &mut [u8], timeout_loops: u32) -> Result<(), UsbError> {
    for slot in dst.iter_mut() {
        *slot = read_byte_timeout(timeout_loops)?;
    }
    Ok(())
}

/// Writes all bytes in `src` to the USB FIFO with a per-byte polling timeout.
pub fn write_bytes(src: &[u8], timeout_loops: u32) -> Result<(), UsbError> {
    for &b in src {
        write_byte_timeout(b, timeout_loops)?;
    }
    Ok(())
}

/// 16-entry nibble lookup table for IEEE 802.3 CRC-32 (`0xEDB8_8320` reflected).
const CRC32_NIBBLE: [u32; 16] = [
    0x0000_0000, 0x1DB7_1064, 0x3B6E_20C8, 0x26D9_30AC,
    0x76DC_4190, 0x6B6B_51F4, 0x4DB2_6158, 0x5005_713C,
    0xEDB8_8320, 0xF00F_9344, 0xD6D6_A3E8, 0xCB61_B38C,
    0x9B64_C2B0, 0x86D3_D2D4, 0xA00A_E278, 0xBDBD_F21C,
];

/// Computes standard IEEE 802.3 CRC-32 over `data` without heap allocation.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        crc = (crc >> 4) ^ CRC32_NIBBLE[(crc & 0x0F) as usize];
        crc = (crc >> 4) ^ CRC32_NIBBLE[(crc & 0x0F) as usize];
    }
    !crc
}

/// Sends a framed UTF-8 log packet (`[UsbCommand::Log, len_be32, payload..., crc32_be32]`).
pub fn send_log(msg: &str) -> Result<(), UsbError> {
    let bytes = msg.as_bytes();
    let len_be = (bytes.len() as u32).to_be_bytes();
    let crc_be = crc32(bytes).to_be_bytes();

    write_byte_timeout(UsbCommand::Log as u8, DEFAULT_TIMEOUT_LOOPS)?;
    write_bytes(&len_be, DEFAULT_TIMEOUT_LOOPS)?;
    write_bytes(bytes, DEFAULT_TIMEOUT_LOOPS)?;
    write_bytes(&crc_be, DEFAULT_TIMEOUT_LOOPS)?;
    Ok(())
}
