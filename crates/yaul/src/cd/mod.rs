//! Sega Saturn CD-Block (`0x2589_0000`) low-level command and data transfer driver.

pub mod ext;
pub use ext::*;

use crate::cpu::intc;
use core::ptr::{read_volatile, write_volatile};

const CD_BLOCK_BASE: usize = 0x2589_0000;
pub(crate) const REG_DTR: usize = 0x2581_8000;
pub(crate) const REG_DATATRNS: usize = CD_BLOCK_BASE + 0x8000;
const REG_HIRQ: usize = CD_BLOCK_BASE + 0x08;
const REG_HIRQ_MASK: usize = CD_BLOCK_BASE + 0x0C;
const REG_CR1: usize = CD_BLOCK_BASE + 0x18;
const REG_CR2: usize = CD_BLOCK_BASE + 0x1C;
const REG_CR3: usize = CD_BLOCK_BASE + 0x20;
const REG_CR4: usize = CD_BLOCK_BASE + 0x24;

pub const HIRQ_CMOK: u16 = 0x0001;
pub const HIRQ_DRDY: u16 = 0x0002;
pub const HIRQ_CSCT: u16 = 0x0004;
pub const HIRQ_BFUL: u16 = 0x0008;
pub const HIRQ_PEND: u16 = 0x0010;
pub const HIRQ_DCHG: u16 = 0x0020;
pub const HIRQ_ESEL: u16 = 0x0040;
pub const HIRQ_EHST: u16 = 0x0080;
pub const HIRQ_ECPY: u16 = 0x0100;
pub const HIRQ_EFLS: u16 = 0x0200;

pub const CD_STATUS_BUSY: u8 = 0x00;
pub const CD_STATUS_PAUSE: u8 = 0x01;
pub const CD_STATUS_STANDBY: u8 = 0x02;
pub const CD_STATUS_PLAY: u8 = 0x03;
pub const CD_STATUS_SEEK: u8 = 0x04;
pub const CD_STATUS_SCAN: u8 = 0x05;
pub const CD_STATUS_OPEN: u8 = 0x06;
pub const CD_STATUS_NO_DISC: u8 = 0x07;
pub const CD_STATUS_RETRY: u8 = 0x08;
pub const CD_STATUS_ERROR: u8 = 0x09;
pub const CD_STATUS_FATAL: u8 = 0x0A;
pub const CD_STATUS_WAIT: u8 = 0x80;
pub const CD_STATUS_REJECT: u8 = 0xFF;

/// ISO9660 Mode 1 data sector payload size in bytes.
pub const SECTOR_SIZE: usize = 2048;

pub(crate) const CMD_TIMEOUT_LOOPS: u32 = 0x0024_0000;
const SECTOR_WAIT_LOOPS: u32 = 0x0040_0000;

#[inline(always)]
pub const fn lba_to_fad(lba: u32) -> u32 {
    lba + 150
}

#[inline(always)]
pub const fn fad_to_lba(fad: u32) -> u32 {
    fad.saturating_sub(150)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum SectorLength {
    Bytes2048 = 0,
    Bytes2336 = 1,
    Bytes2340 = 2,
    Bytes2352 = 3,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CdError {
    Busy,
    Timeout,
    Rejected(u8),
    Wait(u8),
    DriveStatus(u8),
    InvalidArgument,
    InvalidIso,
    NotFound,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CdStatus {
    pub status: u8,
    pub flags_repeat: u8,
    pub ctrl_addr: u8,
    pub track: u8,
    pub index: u8,
    pub fad: u32,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct HardwareInfo {
    pub status: u8,
    pub hw_flag: u8,
    pub hw_version: u8,
    pub mpeg_version: u8,
    pub drive_version: u8,
    pub revision: u8,
}

#[inline(always)]
pub(crate) fn read_u16(addr: usize) -> u16 {
    unsafe { read_volatile(addr as *const u16) }
}

#[inline(always)]
pub(crate) fn read_u32(addr: usize) -> u32 {
    unsafe { read_volatile(addr as *const u32) }
}

#[inline(always)]
fn write_u16(addr: usize, val: u16) {
    unsafe { write_volatile(addr as *mut u16, val) };
}

/// Reads the CD-Block host interrupt request register (`HIRQ`).
#[inline(always)]
pub fn hirq_get() -> u16 {
    read_u16(REG_HIRQ)
}

/// Clears the specified `HIRQ` bits (`HIRQ` is write-0-to-clear).
#[inline(always)]
pub fn hirq_clear(bits: u16) {
    write_u16(REG_HIRQ, !bits);
}

/// Reads the CD-Block host interrupt mask register (`HIRQ_MASK`).
#[inline(always)]
pub fn hirq_mask_get() -> u16 {
    read_u16(REG_HIRQ_MASK)
}

/// Returns `true` when the CD-Block is not ready to accept a new command.
#[inline(always)]
pub fn is_busy() -> bool {
    (hirq_get() & HIRQ_CMOK) == 0
}

pub(crate) fn wait_hirq(flag: u16, max_loops: u32) -> Result<(), CdError> {
    let mut i = 0u32;
    while i < max_loops {
        if (hirq_get() & flag) != 0 {
            return Ok(());
        }
        i += 1;
    }
    Err(CdError::Timeout)
}

pub(crate) fn check_drive_status(cr1: u16) -> Result<(), CdError> {
    let code = ((cr1 >> 8) as u8) & 0x0F;
    match code {
        CD_STATUS_OPEN | CD_STATUS_NO_DISC | CD_STATUS_ERROR | CD_STATUS_FATAL => {
            Err(CdError::DriveStatus(code))
        }
        _ => Ok(()),
    }
}

/// Sends a 4-word command to the CD-Block and returns the 4-word response.
/// Retries transparently if the CD-Block reports `CD_STATUS_WAIT` (`0x80 | state`).
pub fn cmd_execute(
    hirq_clear_bits: u16,
    cr1: u16,
    cr2: u16,
    cr3: u16,
    cr4: u16,
) -> Result<[u16; 4], CdError> {
    let mut last_wait = CD_STATUS_WAIT;
    for _ in 0..2048u32 {
        let res = intc::without_interrupts(|| {
            wait_hirq(HIRQ_CMOK, CMD_TIMEOUT_LOOPS).map_err(|_| CdError::Busy)?;

            // Write 0 to CMOK and caller-requested bits, keeping all other HIRQ flags unchanged.
            write_u16(REG_HIRQ, !(HIRQ_CMOK | hirq_clear_bits));

            write_u16(REG_CR1, cr1);
            write_u16(REG_CR2, cr2);
            write_u16(REG_CR3, cr3);
            write_u16(REG_CR4, cr4);

            wait_hirq(HIRQ_CMOK, CMD_TIMEOUT_LOOPS).map_err(|_| CdError::Busy)?;

            let out = [
                read_u16(REG_CR1),
                read_u16(REG_CR2),
                read_u16(REG_CR3),
                read_u16(REG_CR4),
            ];

            let cd_status = (out[0] >> 8) as u8;
            if cd_status == CD_STATUS_REJECT {
                return Err(CdError::Rejected(cd_status));
            }
            if (cd_status & CD_STATUS_WAIT) != 0 {
                return Err(CdError::Wait(cd_status));
            }

            Ok(out)
        });

        match res {
            Err(CdError::Wait(st)) => {
                last_wait = st;
                for _ in 0..256u32 {
                    intc::nop();
                }
            }
            other => return other,
        }
    }

    Err(CdError::Wait(last_wait))
}

/// Initializes the CD-Block and resets all selectors for clean sector reads.
pub fn init() -> Result<(), CdError> {
    wait_hirq(HIRQ_CMOK, CMD_TIMEOUT_LOOPS)?;
    let _ = file_abort();
    cd_system_init(0x0002)?;
    let _ = data_transfer_end();
    selector_reset(0xFC, 0)?;
    Ok(())
}

/// Retrieves the current CD drive status (`0x0000`).
pub fn status_get() -> Result<CdStatus, CdError> {
    let out = cmd_execute(0, 0x0000, 0, 0, 0)?;
    Ok(CdStatus {
        status: (out[0] >> 8) as u8,
        flags_repeat: (out[0] & 0xFF) as u8,
        ctrl_addr: (out[1] >> 8) as u8,
        track: (out[1] & 0xFF) as u8,
        index: (out[2] >> 8) as u8,
        fad: (((out[2] & 0xFF) as u32) << 16) | (out[3] as u32),
    })
}

/// Retrieves CD-Block hardware information (`0x0100`).
pub fn hw_info_get() -> Result<HardwareInfo, CdError> {
    let out = cmd_execute(0, 0x0100, 0, 0, 0)?;
    Ok(HardwareInfo {
        status: (out[0] >> 8) as u8,
        hw_flag: (out[1] >> 8) as u8,
        hw_version: (out[1] & 0xFF) as u8,
        mpeg_version: (out[2] & 0xFF) as u8,
        drive_version: (out[3] >> 8) as u8,
        revision: (out[3] & 0xFF) as u8,
    })
}

/// Initializes the CD system with the given standby timer (`0x0400`).
pub fn cd_system_init(standby: u16) -> Result<(), CdError> {
    let _ = cmd_execute(0, 0x0400, standby, 0, 0x0001)?;
    Ok(())
}

/// Ends an active CD-Block host data transfer (`0x0600`) and clears `DRDY`.
pub fn data_transfer_end() -> Result<(), CdError> {
    let _ = cmd_execute(0, 0x0600, 0, 0, 0)?;
    hirq_clear(HIRQ_DRDY);
    Ok(())
}

/// Aborts any pending CD-Block filesystem operation (`0x7500`).
pub fn file_abort() -> Result<(), CdError> {
    let out = cmd_execute(HIRQ_EFLS, 0x7500, 0, 0, 0)?;
    check_drive_status(out[0])
}

/// Resets selector state and buffers (`0x4800`).
pub fn selector_reset(flags: u8, sel_number: u8) -> Result<(), CdError> {
    let out = cmd_execute(
        HIRQ_ESEL | HIRQ_EFLS,
        0x4800 | (flags as u16),
        0,
        (sel_number as u16) << 8,
        0,
    )?;
    wait_hirq(HIRQ_ESEL, CMD_TIMEOUT_LOOPS)?;
    check_drive_status(out[0])
}

/// Connects the CD drive device output to the given filter number (`0x3000`).
pub fn cd_dev_connection_set(filter: u8) -> Result<(), CdError> {
    let out = cmd_execute(HIRQ_ESEL, 0x3000, 0, (filter as u16) << 8, 0)?;
    wait_hirq(HIRQ_ESEL, CMD_TIMEOUT_LOOPS)?;
    check_drive_status(out[0])
}

/// Configures the CD-Block sector length for host transfers (`0x6000`).
pub fn sector_length_set(len: SectorLength) -> Result<(), CdError> {
    let s = len as u16;
    let out = cmd_execute(HIRQ_ESEL, 0x6000 | (s & 0xFF), s << 8, 0, 0)?;
    wait_hirq(HIRQ_ESEL, CMD_TIMEOUT_LOOPS)?;
    check_drive_status(out[0])
}

/// Starts reading sectors from `start_fad` (`0x1080`).
pub fn disk_play(mode: u8, start_fad: u32, num_sectors: u32) -> Result<(), CdError> {
    hirq_clear(HIRQ_PEND | HIRQ_CSCT);
    let cr1 = 0x1080 | (((start_fad >> 16) & 0x7F) as u16);
    let cr2 = (start_fad & 0xFFFF) as u16;
    let cr3 = ((mode as u16) << 8) | 0x0080 | (((num_sectors >> 16) & 0x7F) as u16);
    let cr4 = (num_sectors & 0xFFFF) as u16;
    let out = cmd_execute(0, cr1, cr2, cr3, cr4)?;
    check_drive_status(out[0])
}

/// Returns the number of buffered sectors available in partition `buf_num` (`0x5100`).
pub fn sector_number_get(buf_num: u8) -> u16 {
    match cmd_execute(0, 0x5100, 0, (buf_num as u16) << 8, 0) {
        Ok(out) => out[3],
        Err(_) => 0,
    }
}

/// Initiates host read + buffer deletion for `sec_count` sectors (`0x6300`).
pub fn sector_data_get_delete(offset: u16, buf_num: u8, sec_count: u16) -> Result<(), CdError> {
    let out = cmd_execute(
        HIRQ_DRDY | HIRQ_EHST,
        0x6300,
        offset,
        (buf_num as u16) << 8,
        sec_count,
    )?;
    check_drive_status(out[0])
}

/// Transfers `dst.len()` bytes from the CD-Block buffer into `dst` using canonical
/// 32-bit `DTR` (`0x2581_8000`) reads (alignment-safe, compatible with real HW/SSF/Mednafen).
pub fn transfer_data(offset: u16, buf_num: u8, dst: &mut [u8]) -> Result<(), CdError> {
    if dst.is_empty() {
        return Err(CdError::InvalidArgument);
    }

    let sectors_to_read = (dst.len() + SECTOR_SIZE - 1) / SECTOR_SIZE;
    sector_data_get_delete(offset, buf_num, sectors_to_read as u16)?;
    wait_hirq(HIRQ_DRDY, CMD_TIMEOUT_LOOPS)?;

    let mut i = 0usize;
    let mut longs_read = 0usize;
    while i + 4 <= dst.len() {
        let bytes = read_u32(REG_DTR).to_be_bytes();
        dst[i] = bytes[0];
        dst[i + 1] = bytes[1];
        dst[i + 2] = bytes[2];
        dst[i + 3] = bytes[3];
        i += 4;
        longs_read += 1;
    }

    if i < dst.len() {
        let bytes = read_u32(REG_DTR).to_be_bytes();
        let rem = dst.len() - i;
        dst[i..].copy_from_slice(&bytes[..rem]);
        longs_read += 1;
    }

    // Drain any unused longwords remaining in the final requested sector so DTR stays clean.
    let total_longs = sectors_to_read * (SECTOR_SIZE / 4);
    for _ in longs_read..total_longs {
        let _ = read_u32(REG_DTR);
    }

    data_transfer_end()?;
    wait_hirq(HIRQ_EHST, CMD_TIMEOUT_LOOPS)?;
    Ok(())
}

/// Reads a single 2048-byte sector at `fad` (`>= 150`) into `dst`.
pub fn read_sector(fad: u32, dst: &mut [u8; SECTOR_SIZE]) -> Result<(), CdError> {
    read_sectors(fad, dst.as_mut_slice())
}

/// Reads `dst.len()` bytes starting at `fad` (`>= 150`) using 2048-byte sectors.
pub fn read_sectors(fad: u32, dst: &mut [u8]) -> Result<(), CdError> {
    if fad < 150 || dst.is_empty() {
        return Err(CdError::InvalidArgument);
    }

    let sector_count = ((dst.len() + SECTOR_SIZE - 1) / SECTOR_SIZE) as u32;
    sector_length_set(SectorLength::Bytes2048)?;
    selector_reset(0, 0)?;
    cd_dev_connection_set(0)?;
    disk_play(0, fad, sector_count)?;

    let mut written = 0usize;
    while written < dst.len() {
        let mut ready = 0u16;
        let mut polls = 0u32;
        while ready == 0 {
            ready = sector_number_get(0);
            if ready == 0 {
                polls += 1;
                if polls >= SECTOR_WAIT_LOOPS {
                    return Err(CdError::Timeout);
                }
            }
        }

        let remaining = dst.len() - written;
        let avail = (ready as usize) * SECTOR_SIZE;
        let chunk = avail.min(remaining);
        transfer_data(0, 0, &mut dst[written..written + chunk])?;
        written += chunk;
    }

    Ok(())
}
