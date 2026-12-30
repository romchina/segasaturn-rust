//! Extended Sega Saturn CD-Block commands: CD-DA playback, TOC/session queries,
//! subcode Q/RW reads, CD-Block filesystem (`0x70..=0x74`), CPU-DMAC sector transfer,
//! and non-blocking async sector reads.

use super::{
    CdError, SectorLength, CMD_TIMEOUT_LOOPS, HIRQ_DRDY, HIRQ_EFLS, HIRQ_EHST, REG_DATATRNS,
    REG_DTR, SECTOR_SIZE, cd_dev_connection_set, check_drive_status, cmd_execute,
    data_transfer_end, disk_play, read_u16, read_u32, sector_data_get_delete, sector_length_set,
    sector_number_get, selector_reset, wait_hirq,
};
use crate::cpu::cache;
use crate::cpu::dmac::{self, Channel};

/// CD-DA playback repeat policy encoded in `Play Disc` (`0x1000`/`0x1080`) `CR3` high byte.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PlayRepeat {
    Once,
    Count(u8),
    Infinite,
}

impl PlayRepeat {
    #[inline(always)]
    const fn to_mode_byte(self) -> u8 {
        match self {
            PlayRepeat::Once => 0x00,
            PlayRepeat::Count(n) => {
                if n > 0x0E {
                    0x0E
                } else {
                    n
                }
            }
            PlayRepeat::Infinite => 0x0F,
        }
    }
}

/// Direction for CD-DA fast scan (`0x1200`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ScanDir {
    Forward = 0x00,
    Reverse = 0x01,
}

/// Single track entry from the disc Table of Contents (`0x0200`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct TocTrack {
    pub ctrl_addr: u8,
    pub fad: u32,
}

impl TocTrack {
    /// Returns `true` if the track's control bit indicates a data track (otherwise CD-DA).
    #[inline(always)]
    pub const fn is_data(self) -> bool {
        (self.ctrl_addr & 0x40) != 0
    }

    /// Returns `true` if the TOC slot contains a valid FAD (`!= 0` and `!= 0xFF_FFFF`).
    #[inline(always)]
    pub const fn is_valid(self) -> bool {
        self.fad != 0 && self.fad != 0x00FF_FFFF
    }
}

/// Full 99-track disc Table of Contents read from CD-Block command `0x0200`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Toc {
    pub tracks: [TocTrack; 99],
    pub first_track: u8,
    pub last_track: u8,
    pub lead_out: TocTrack,
}

impl Toc {
    /// Returns the [`TocTrack`] for 1-based `track_num` (`1..=99`), if valid.
    pub const fn track(&self, track_num: u8) -> Option<TocTrack> {
        if track_num >= 1 && track_num <= 99 {
            let t = self.tracks[(track_num - 1) as usize];
            if t.is_valid() {
                return Some(t);
            }
        }
        None
    }
}

/// Session status and start FAD returned by CD-Block command `0x0300`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionInfo {
    pub status: u8,
    pub fad: u32,
}

/// Decoded Subcode Q packet returned by CD-Block command `0x2000`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SubcodeQ {
    pub ctrl_addr: u8,
    pub track: u8,
    pub index: u8,
    pub rel_fad: u32,
    pub fad: u32,
}

/// CD-Block built-in filesystem scope returned by command `0x7200`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct FileScope {
    pub file_count: u16,
    pub dir_end: bool,
    pub first_fid: u32,
}

/// CD-Block built-in filesystem entry info returned by command `0x7300`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CdFileInfo {
    pub fad: u32,
    pub size: u32,
    pub gap: u8,
    pub unit_size: u8,
    pub file_num: u8,
    pub attr: u8,
}

impl CdFileInfo {
    /// Returns `true` if the directory attribute bit (`0x80`) is set.
    #[inline(always)]
    pub const fn is_dir(self) -> bool {
        (self.attr & 0x80) != 0
    }
}

/// Non-blocking multi-sector read state used by [`read_sectors_async_start`] and
/// [`read_sectors_async_poll`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AsyncReadState {
    pub next_fad: u32,
    pub total_sectors: u32,
    pub sectors_read: u32,
    pub buf_num: u8,
    pub active: bool,
}

/// Starts CD-DA playback across inclusive track range `start_track..=end_track` (`0x1000`).
pub fn cdda_play_track(
    start_track: u8,
    end_track: u8,
    repeat: PlayRepeat,
) -> Result<(), CdError> {
    if start_track == 0 || end_track < start_track || end_track > 99 {
        return Err(CdError::InvalidArgument);
    }
    let cr2 = ((start_track as u16) << 8) | 0x0001;
    let cr3 = (repeat.to_mode_byte() as u16) << 8;
    let cr4 = ((end_track as u16) << 8) | 0x0063;
    let out = cmd_execute(0, 0x1000, cr2, cr3, cr4)?;
    check_drive_status(out[0])
}

/// Starts CD-DA playback by Frame Address (`0x1080`) for `num_sectors` frames.
pub fn cdda_play_fad(
    start_fad: u32,
    num_sectors: u32,
    repeat: PlayRepeat,
) -> Result<(), CdError> {
    if start_fad < 150 || num_sectors == 0 {
        return Err(CdError::InvalidArgument);
    }
    let cr1 = 0x1080 | (((start_fad >> 16) & 0x7F) as u16);
    let cr2 = (start_fad & 0xFFFF) as u16;
    let cr3 =
        ((repeat.to_mode_byte() as u16) << 8) | 0x0080 | (((num_sectors >> 16) & 0x7F) as u16);
    let cr4 = (num_sectors & 0xFFFF) as u16;
    let out = cmd_execute(0, cr1, cr2, cr3, cr4)?;
    check_drive_status(out[0])
}

/// Pauses CD-DA playback at the current disc position (`0x1100`, `0x00FF`).
pub fn cdda_pause() -> Result<(), CdError> {
    let out = cmd_execute(0, 0x1100, 0x00FF, 0, 0)?;
    check_drive_status(out[0])
}

/// Seeks the CD pickup to `fad` (`>= 150`) and pauses (`0x1180`).
pub fn cdda_seek_fad(fad: u32) -> Result<(), CdError> {
    if fad < 150 {
        return Err(CdError::InvalidArgument);
    }
    let cr1 = 0x1180 | (((fad >> 16) & 0x7F) as u16);
    let cr2 = (fad & 0xFFFF) as u16;
    let out = cmd_execute(0, cr1, cr2, 0, 0)?;
    check_drive_status(out[0])
}

/// Seeks the CD pickup to `track` / `index` and pauses (`0x1100`).
pub fn cdda_seek_track(track: u8, index: u8) -> Result<(), CdError> {
    let cr2 = ((track as u16) << 8) | (index as u16);
    let out = cmd_execute(0, 0x1100, cr2, 0, 0)?;
    check_drive_status(out[0])
}

/// Fast-scans CD-DA playback forward or backward (`0x1200`).
pub fn cdda_scan(dir: ScanDir) -> Result<(), CdError> {
    let out = cmd_execute(0, 0x1200 | (dir as u16), 0, 0, 0)?;
    check_drive_status(out[0])
}

/// Stops CD-DA playback and returns the pickup to home position (`0x11FF`, `0xFFFF`).
pub fn cdda_stop() -> Result<(), CdError> {
    let out = cmd_execute(0, 0x11FF, 0xFFFF, 0, 0)?;
    check_drive_status(out[0])
}

/// Reads 16-bit metadata words from CD-Block `DATATRNS` (`0x2589_8000`).
///
/// Sector-buffer transfers (`0x6300`) use 32-bit reads from `REG_DTR` (`0x2581_8000`),
/// while metadata commands (`0x0200` TOC, `0x2000`/`0x2001` subcode, `0x7300` file info)
/// read 16-bit words from `0x2589_8000` (required by SSF and compatible with Mednafen/HW).
#[inline]
fn read_meta_u16(dst: &mut [u16]) {
    for slot in dst {
        *slot = read_u16(REG_DATATRNS);
    }
}

/// Reads the full 204-word (408-byte) disc Table of Contents (`0x0200`) via 16-bit `DATATRNS`.
///
/// Note: `0x0200` is a metadata transfer, not a sector-buffer host transfer; real Saturn
/// hardware and accurate emulators (Mednafen, SSF) do NOT assert `HIRQ_EHST` when ending
/// a TOC transfer via `0x0600`.
pub fn toc_read() -> Result<Toc, CdError> {
    let out = cmd_execute(HIRQ_DRDY, 0x0200, 0, 0, 0)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_DRDY, CMD_TIMEOUT_LOOPS)?;

    let mut hw = [0u16; 204];
    read_meta_u16(&mut hw);

    data_transfer_end()?;

    let mut words = [0u32; 102];
    for (i, slot) in words.iter_mut().enumerate() {
        *slot = ((hw[i * 2] as u32) << 16) | (hw[i * 2 + 1] as u32);
    }

    let mut tracks = [TocTrack::default(); 99];
    for i in 0..99 {
        let w = words[i];
        tracks[i] = TocTrack {
            ctrl_addr: (w >> 24) as u8,
            fad: w & 0x00FF_FFFF,
        };
    }

    let mut first_track = (words[99] >> 16) as u8;
    let mut last_track = (words[100] >> 16) as u8;
    if first_track == 0 || last_track < first_track || first_track > 99 || last_track > 99 {
        // Fallback for emulators (e.g. SSF) that leave summary entries 99/100 zeroed
        // while still populating valid track descriptors in entries 0..99.
        let mut found_first = 0u8;
        let mut found_last = 0u8;
        for (idx, t) in tracks.iter().enumerate() {
            if t.is_valid() {
                let num = (idx + 1) as u8;
                if found_first == 0 {
                    found_first = num;
                }
                found_last = num;
            }
        }
        if found_first != 0 {
            first_track = found_first;
            last_track = found_last;
        }
    }
    let lead_out = TocTrack {
        ctrl_addr: (words[101] >> 24) as u8,
        fad: words[101] & 0x00FF_FFFF,
    };

    Ok(Toc {
        tracks,
        first_track,
        last_track,
        lead_out,
    })
}

/// Queries session metadata for `session` (`0` = total count / lead-out; `1..=99` = session) (`0x0300`).
pub fn session_info_get(session: u8) -> Result<SessionInfo, CdError> {
    let out = cmd_execute(0, 0x0300 | (session as u16), 0, 0, 0)?;
    check_drive_status(out[0])?;
    Ok(SessionInfo {
        status: (out[0] >> 8) as u8,
        fad: (((out[2] & 0xFF) as u32) << 16) | (out[3] as u32),
    })
}

/// Reads the current Subcode Q packet (5 `u16` words / 10 bytes via `DATATRNS`, command `0x2000`).
///
/// Metadata transfer: does not wait for `HIRQ_EHST` after `data_transfer_end()`.
pub fn subcode_q_get() -> Result<SubcodeQ, CdError> {
    let out = cmd_execute(HIRQ_DRDY, 0x2000, 0, 0, 0)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_DRDY, CMD_TIMEOUT_LOOPS)?;

    let mut hw = [0u16; 5];
    read_meta_u16(&mut hw);

    data_transfer_end()?;

    let mut raw = [0u8; 10];
    for (i, &w) in hw.iter().enumerate() {
        let bytes = w.to_be_bytes();
        raw[i * 2] = bytes[0];
        raw[i * 2 + 1] = bytes[1];
    }

    Ok(SubcodeQ {
        ctrl_addr: raw[0],
        track: raw[1],
        index: raw[2],
        rel_fad: u32::from_be_bytes([0, raw[3], raw[4], raw[5]]),
        fad: u32::from_be_bytes([0, raw[7], raw[8], raw[9]]),
    })
}

/// Reads the current Subcode R-W packet (12 `u16` words / 24 bytes via `DATATRNS`, command `0x2001`).
///
/// Metadata transfer: does not wait for `HIRQ_EHST` after `data_transfer_end()`.
pub fn subcode_rw_get() -> Result<[u8; 24], CdError> {
    let out = cmd_execute(HIRQ_DRDY, 0x2001, 0, 0, 0)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_DRDY, CMD_TIMEOUT_LOOPS)?;

    let mut hw = [0u16; 12];
    read_meta_u16(&mut hw);

    data_transfer_end()?;

    let mut raw = [0u8; 24];
    for (i, &w) in hw.iter().enumerate() {
        let bytes = w.to_be_bytes();
        raw[i * 2] = bytes[0];
        raw[i * 2 + 1] = bytes[1];
    }
    Ok(raw)
}

/// Changes the CD-Block internal filesystem directory (`0x7000`).
pub fn cd_fs_change_dir(filter: u8, fid: u32) -> Result<(), CdError> {
    let cr2 = (filter as u16) << 8;
    let cr3 = ((fid >> 16) & 0xFF) as u16;
    let cr4 = (fid & 0xFFFF) as u16;
    let out = cmd_execute(HIRQ_EFLS, 0x7000, cr2, cr3, cr4)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_EFLS, CMD_TIMEOUT_LOOPS)
}

/// Reads directory entries into the CD-Block internal filesystem cache (`0x7100`).
pub fn cd_fs_read_dir(filter: u8, fid: u32) -> Result<(), CdError> {
    let cr2 = (filter as u16) << 8;
    let cr3 = ((fid >> 16) & 0xFF) as u16;
    let cr4 = (fid & 0xFFFF) as u16;
    let out = cmd_execute(HIRQ_EFLS, 0x7100, cr2, cr3, cr4)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_EFLS, CMD_TIMEOUT_LOOPS)
}

/// Queries the current CD-Block internal filesystem scope (`0x7200`).
pub fn cd_fs_get_scope() -> Result<FileScope, CdError> {
    let out = cmd_execute(0, 0x7200, 0, 0, 0)?;
    check_drive_status(out[0])?;
    Ok(FileScope {
        file_count: out[1],
        dir_end: (out[2] >> 8) != 0,
        first_fid: (((out[2] & 0xFF) as u32) << 16) | (out[3] as u32),
    })
}

/// Reads metadata for a single CD-Block file identifier (`0x7300`, 6 `u16` words via `DATATRNS`).
///
/// Metadata transfer: does not wait for `HIRQ_EHST` after `data_transfer_end()`.
pub fn cd_fs_get_file_info(fid: u32) -> Result<CdFileInfo, CdError> {
    if fid >= 0x00FF_FFFF {
        return Err(CdError::InvalidArgument);
    }
    let cr3 = ((fid >> 16) & 0xFF) as u16;
    let cr4 = (fid & 0xFFFF) as u16;
    let out = cmd_execute(HIRQ_DRDY, 0x7300, 0, cr3, cr4)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_DRDY, CMD_TIMEOUT_LOOPS)?;

    let mut hw = [0u16; 6];
    read_meta_u16(&mut hw);

    data_transfer_end()?;

    let fad = ((hw[0] as u32) << 16) | (hw[1] as u32);
    let size = ((hw[2] as u32) << 16) | (hw[3] as u32);
    Ok(CdFileInfo {
        fad,
        size,
        gap: (hw[4] >> 8) as u8,
        unit_size: (hw[4] & 0xFF) as u8,
        file_num: (hw[5] >> 8) as u8,
        attr: (hw[5] & 0xFF) as u8,
    })
}

/// Starts reading a file from the CD-Block internal filesystem into `filter` (`0x7400`).
pub fn cd_fs_read_file(filter: u8, fid: u32, sector_offset: u32) -> Result<(), CdError> {
    if fid >= 0x00FF_FFFF {
        return Err(CdError::InvalidArgument);
    }
    let cr1 = 0x7400 | (((sector_offset >> 16) & 0xFF) as u16);
    let cr2 = (sector_offset & 0xFFFF) as u16;
    let cr3 = ((filter as u16) << 8) | (((fid >> 16) & 0xFF) as u16);
    let cr4 = (fid & 0xFFFF) as u16;
    let out = cmd_execute(HIRQ_EFLS, cr1, cr2, cr3, cr4)?;
    check_drive_status(out[0])?;
    wait_hirq(HIRQ_EFLS, CMD_TIMEOUT_LOOPS)
}

/// Transfers `dst.len()` 32-bit words from the CD-Block `DTR` register (`0x2581_8000`)
/// into `dst` using SH-2 CPU-DMAC channel 0 (fixed source, incrementing destination).
///
/// Any trailing unused longwords in the final requested 2048-byte sector are drained
/// cleanly before issuing `data_transfer_end()` and waiting for `HIRQ_EHST`.
pub fn transfer_data_dmac(offset: u16, buf_num: u8, dst: &mut [u32]) -> Result<(), CdError> {
    if dst.is_empty() {
        return Err(CdError::InvalidArgument);
    }

    let byte_len = dst
        .len()
        .checked_mul(4)
        .ok_or(CdError::InvalidArgument)?;
    let sectors_to_read = (byte_len + SECTOR_SIZE - 1) / SECTOR_SIZE;
    if sectors_to_read > u16::MAX as usize {
        return Err(CdError::InvalidArgument);
    }

    sector_data_get_delete(offset, buf_num, sectors_to_read as u16)?;
    wait_hirq(HIRQ_DRDY, CMD_TIMEOUT_LOOPS)?;

    let dst_addr = dst.as_ptr() as usize;
    unsafe {
        dmac::transfer_fixed_src_u32(
            Channel::Ch0,
            dst.as_mut_ptr(),
            REG_DTR as *const u32,
            dst.len(),
        );
    }
    if (dst_addr & 0x2000_0000) == 0 {
        cache::purge_area(dst_addr, byte_len);
    }

    let total_longs = sectors_to_read * (SECTOR_SIZE / 4);
    for _ in dst.len()..total_longs {
        let _ = read_u32(REG_DTR);
    }

    data_transfer_end()?;
    wait_hirq(HIRQ_EHST, CMD_TIMEOUT_LOOPS)?;
    Ok(())
}

/// Begins a non-blocking multi-sector Mode 1 read starting at `fad` (`>= 150`).
pub fn read_sectors_async_start(fad: u32, sector_count: u32) -> Result<AsyncReadState, CdError> {
    if fad < 150 || sector_count == 0 {
        return Err(CdError::InvalidArgument);
    }

    sector_length_set(SectorLength::Bytes2048)?;
    selector_reset(0, 0)?;
    cd_dev_connection_set(0)?;
    disk_play(0, fad, sector_count)?;

    Ok(AsyncReadState {
        next_fad: fad,
        total_sectors: sector_count,
        sectors_read: 0,
        buf_num: 0,
        active: true,
    })
}

/// Polls an active asynchronous read started by [`read_sectors_async_start`].
///
/// Returns `Ok(0)` immediately if no sectors are currently buffered or the transfer is
/// complete. Otherwise transfers up to `dst.len()` bytes (aligned down to whole sectors
/// whenever `dst.len() >= SECTOR_SIZE`) and returns the number of bytes copied.
pub fn read_sectors_async_poll(
    state: &mut AsyncReadState,
    dst: &mut [u8],
) -> Result<usize, CdError> {
    if dst.is_empty() {
        return Err(CdError::InvalidArgument);
    }
    if !state.active || state.sectors_read >= state.total_sectors {
        state.active = false;
        return Ok(0);
    }

    let ready = sector_number_get(state.buf_num);
    if ready == 0 {
        return Ok(0);
    }

    let remaining_sectors = state.total_sectors - state.sectors_read;
    let avail_sectors = (ready as u32).min(remaining_sectors);
    let max_dst_sectors = (dst.len() / SECTOR_SIZE) as u32;

    let (chunk_bytes, consumed_sectors) = if max_dst_sectors == 0 {
        (dst.len(), 1u32)
    } else {
        let take_sectors = avail_sectors.min(max_dst_sectors);
        ((take_sectors as usize) * SECTOR_SIZE, take_sectors)
    };

    super::transfer_data(0, state.buf_num, &mut dst[..chunk_bytes])?;
    state.sectors_read += consumed_sectors;
    state.next_fad += consumed_sectors;
    if state.sectors_read >= state.total_sectors {
        state.active = false;
    }

    Ok(chunk_bytes)
}

/// Polls an active asynchronous read and transfers ready whole sectors via SH-2 CPU-DMAC.
///
/// Returns `Ok(0)` immediately if no sectors are buffered or the read is complete.
/// Otherwise transfers whole 2048-byte sectors (at most `dst.len() / 512`) and returns
/// the number of bytes transferred.
pub fn read_sectors_async_poll_dmac(
    state: &mut AsyncReadState,
    dst: &mut [u32],
) -> Result<usize, CdError> {
    const LONGS_PER_SECTOR: usize = SECTOR_SIZE / 4;
    if dst.len() < LONGS_PER_SECTOR {
        return Err(CdError::InvalidArgument);
    }
    if !state.active || state.sectors_read >= state.total_sectors {
        state.active = false;
        return Ok(0);
    }

    let ready = sector_number_get(state.buf_num);
    if ready == 0 {
        return Ok(0);
    }

    let remaining_sectors = state.total_sectors - state.sectors_read;
    let avail_sectors = (ready as u32).min(remaining_sectors);
    let max_dst_sectors = (dst.len() / LONGS_PER_SECTOR) as u32;
    let take_sectors = avail_sectors.min(max_dst_sectors);
    if take_sectors == 0 {
        return Ok(0);
    }

    let take_longs = (take_sectors as usize) * LONGS_PER_SECTOR;
    transfer_data_dmac(0, state.buf_num, &mut dst[..take_longs])?;
    state.sectors_read += take_sectors;
    state.next_fad += take_sectors;
    if state.sectors_read >= state.total_sectors {
        state.active = false;
    }

    Ok((take_sectors as usize) * SECTOR_SIZE)
}

/// Aborts an active asynchronous read and clears its selector buffer cleanly.
pub fn read_sectors_async_stop(state: &mut AsyncReadState) -> Result<(), CdError> {
    state.active = false;
    let _ = cdda_pause();
    selector_reset(0, state.buf_num)
}
