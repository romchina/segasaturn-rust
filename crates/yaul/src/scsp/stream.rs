//! Ring-buffered streaming PCM playback on SCSP slots `0..8` via [`SoundDriver`].
//!
//! Tracks playback progress using the 4-bit `CA` counter published by the MC68000 sound
//! driver (1 `CA` step = 4,096 samples) and keeps a 1-block safety margin so newly written
//! PCM data never overwrites the region currently being read by the SCSP.

use crate::cd::{self, AsyncReadState, CdError, SECTOR_SIZE};
use crate::fs::wav;
use crate::mm::lwram;
use crate::scsp::SOUND_RAM_BASE;
use crate::scsp::m68k::{
    DSP_RING_BASE, DriverError, MONITORED_SLOTS, SoundDriver, VoiceConfig, WaveBank,
};
use core::alloc::Layout;
use core::ptr::{read_volatile, write_volatile};
use core::slice;

/// Number of PCM samples per SCSP `CA` step.
pub const CA_BLOCK_SAMPLES: usize = 4_096;
/// Default streaming ring buffer length in samples (8 `CA` blocks = 32 KiB for 8-bit PCM).
pub const DEFAULT_RING_SAMPLES: u16 = 32_768;
/// Magic header identifying a sector-aligned `PCM1` audio stream file.
pub const PCM1_MAGIC: &[u8; 4] = b"PCM1";

const CD_PCM_RING_BYTES: usize = 64 * 1024; // 32 CD sectors in LWRAM
const CD_PCM_ALLOC_BYTES: usize = CD_PCM_RING_BYTES + SECTOR_SIZE; // +2 KiB DMAC wrap/tail scratch
const CD_PCM_PREROLL_BYTES: usize = 11_024;

/// Errors returned when constructing a [`PcmStream`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StreamError {
    InvalidSlot,
    InvalidRingSize,
    OutOfSoundRam,
}

/// Continuous ring-buffered PCM audio stream backed by SCSP Sound RAM.
pub struct PcmStream {
    slot: u8,
    ram_offset: u32,
    ring_samples: u16,
    ca_blocks: u8,
    is_8bit: bool,
    pitch_word: u16,
    write_pos: usize,
    last_ca: u8,
    played_blocks: u32,
    total_written: u32,
    underruns: u32,
    playing: bool,
}

impl PcmStream {
    /// Allocates and zeroes a ring buffer in Sound RAM below [`DSP_RING_BASE`].
    pub fn new(
        slot: u8,
        ram_offset: u32,
        ring_samples: u16,
        sample_rate: u32,
        is_8bit: bool,
    ) -> Result<Self, StreamError> {
        if (slot as usize) >= MONITORED_SLOTS {
            return Err(StreamError::InvalidSlot);
        }
        let rs = ring_samples as usize;
        if rs < CA_BLOCK_SAMPLES * 2 || rs > 61_440 || (rs % CA_BLOCK_SAMPLES) != 0 {
            return Err(StreamError::InvalidRingSize);
        }
        if (ram_offset & 1) != 0 {
            return Err(StreamError::OutOfSoundRam);
        }
        let ring_bytes = if is_8bit { rs } else { rs * 2 };
        if (ram_offset as usize)
            .checked_add(ring_bytes + 2)
            .map_or(true, |end| end > DSP_RING_BASE as usize)
        {
            return Err(StreamError::OutOfSoundRam);
        }

        // Clear ring buffer plus 2-byte loop guard using 16-bit writes.
        let words = (ring_bytes + 2) / 2;
        let base = SOUND_RAM_BASE + (ram_offset as usize);
        for i in 0..words {
            unsafe { write_volatile((base + i * 2) as *mut u16, 0x0000) };
        }

        let ca_blocks = (rs / CA_BLOCK_SAMPLES) as u8;
        let pitch_word = wav::sample_rate_to_pitch(sample_rate);

        Ok(Self {
            slot,
            ram_offset,
            ring_samples,
            ca_blocks,
            is_8bit,
            pitch_word,
            write_pos: 0,
            last_ca: 0,
            played_blocks: 0,
            total_written: 0,
            underruns: 0,
            playing: false,
        })
    }

    /// Starts looped playback of the ring buffer via the M68EC000 sound driver.
    pub fn start(
        &mut self,
        driver: &mut SoundDriver,
        direct_level: u8,
        pan: i8,
    ) -> Result<(), DriverError> {
        let bank = WaveBank {
            ram_offset: self.ram_offset,
            loop_samples: self.ring_samples,
            is_8bit: self.is_8bit,
        };
        let cfg = VoiceConfig::for_wave(bank, self.pitch_word)
            .with_level(direct_level)
            .with_pan(pan)
            .with_looped(true);
        driver.play_voice(self.slot, &cfg)?;
        // A freshly keyed-on voice always begins at sample 0 (CA = 0); do not inherit a
        // possibly stale CA from a prior clip on this slot.
        self.last_ca = 0;
        self.played_blocks = 0;
        self.playing = true;
        Ok(())
    }

    /// Stops playback on the stream's SCSP slot.
    pub fn stop(&mut self, driver: &mut SoundDriver) -> Result<(), DriverError> {
        self.playing = false;
        driver.stop_voice(self.slot)
    }

    /// Polls the M68EC000 driver's published `CA` counter and advances consumed block count.
    pub fn poll(&mut self, driver: &SoundDriver) {
        if !self.playing {
            return;
        }
        let ca = driver.slot_ca(self.slot) % self.ca_blocks;
        let delta = (ca + self.ca_blocks - self.last_ca) % self.ca_blocks;
        // Ignore zero progress or impossible backwards/wraparound jumps (> half the ring in one tick).
        if delta != 0 && delta <= (self.ca_blocks / 2) {
            self.played_blocks = self.played_blocks.wrapping_add(delta as u32);
            self.last_ca = ca;
            if self.played_samples_coarse() > self.total_written {
                self.underruns = self.underruns.saturating_add(1);
            }
        }
    }

    /// Coarse upper-bound count of unplayed samples currently queued in the SCSP ring buffer.
    #[inline(always)]
    pub fn in_flight_samples(&self) -> u32 {
        self.total_written.saturating_sub(self.played_samples_coarse())
    }

    /// Number of samples that can safely be appended right now without touching the active
    /// playback block (maintains a 1-block `CA_BLOCK_SAMPLES` safety margin).
    pub fn free_samples(&self) -> usize {
        let max_buffered = (self.ring_samples as u32).saturating_sub(CA_BLOCK_SAMPLES as u32);
        max_buffered.saturating_sub(self.in_flight_samples()) as usize
    }

    /// Appends signed 8-bit mono PCM bytes to the ring buffer (16-bit big-endian Sound RAM writes).
    /// Returns the number of bytes actually written.
    pub fn push_pcm8_signed(&mut self, data: &[u8]) -> usize {
        if !self.is_8bit || data.is_empty() {
            return 0;
        }
        let count = data.len().min(self.free_samples());
        if count == 0 {
            return 0;
        }

        let ring_len = self.ring_samples as usize;
        let base = SOUND_RAM_BASE + (self.ram_offset as usize);
        let mut src_idx = 0usize;
        let mut wp = self.write_pos;
        let mut touched_zero = false;

        while src_idx < count {
            if wp == 0 {
                touched_zero = true;
            }
            if (wp & 1) != 0 {
                // Odd byte offset: 16-bit RMW into low byte.
                let aligned = base + (wp & !1);
                let cur = unsafe { read_volatile(aligned as *const u16) };
                let next = (cur & 0xFF00) | (data[src_idx] as u16);
                unsafe { write_volatile(aligned as *mut u16, next) };
                src_idx += 1;
                wp += 1;
            } else if src_idx + 1 < count && wp + 1 < ring_len {
                // Aligned even pair: single 16-bit big-endian write.
                let word = ((data[src_idx] as u16) << 8) | (data[src_idx + 1] as u16);
                unsafe { write_volatile((base + wp) as *mut u16, word) };
                src_idx += 2;
                wp += 2;
            } else {
                // Single trailing byte at even offset (or wrapping across ring end).
                let aligned = base + wp;
                let cur = unsafe { read_volatile(aligned as *const u16) };
                let next = (cur & 0x00FF) | ((data[src_idx] as u16) << 8);
                unsafe { write_volatile(aligned as *mut u16, next) };
                src_idx += 1;
                wp += 1;
            }

            if wp >= ring_len {
                wp = 0;
            }
        }

        if touched_zero {
            let first_word = unsafe { read_volatile(base as *const u16) };
            let guard = first_word & 0xFF00;
            unsafe { write_volatile((base + ring_len) as *mut u16, guard) };
        }

        self.write_pos = wp;
        self.total_written = self.total_written.wrapping_add(count as u32);
        count
    }

    /// Appends up to `count` silent samples (used to drain EOF cleanly).
    pub fn push_silence(&mut self, count: usize) -> usize {
        let to_write = count.min(self.free_samples());
        if to_write == 0 {
            return 0;
        }
        if self.is_8bit {
            let zeros = [0u8; 256];
            let mut written = 0usize;
            while written < to_write {
                let chunk = (to_write - written).min(zeros.len());
                let n = self.push_pcm8_signed(&zeros[..chunk]);
                if n == 0 {
                    break;
                }
                written += n;
            }
            written
        } else {
            let ring_len = self.ring_samples as usize;
            let base = SOUND_RAM_BASE + (self.ram_offset as usize);
            let mut wp = self.write_pos;
            for _ in 0..to_write {
                unsafe { write_volatile((base + wp * 2) as *mut u16, 0x0000) };
                wp += 1;
                if wp >= ring_len {
                    wp = 0;
                }
            }
            self.write_pos = wp;
            self.total_written = self.total_written.wrapping_add(to_write as u32);
            to_write
        }
    }

    /// Coarse lower-bound estimate of samples consumed by the SCSP so far.
    #[inline(always)]
    pub fn played_samples_coarse(&self) -> u32 {
        self.played_blocks.wrapping_mul(CA_BLOCK_SAMPLES as u32)
    }

    #[inline(always)]
    pub fn total_written(&self) -> u32 {
        self.total_written
    }

    #[inline(always)]
    pub fn underruns(&self) -> u32 {
        self.underruns
    }

    #[inline(always)]
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    #[inline(always)]
    pub fn ca(&self) -> u8 {
        self.last_ca
    }

    /// Current write cursor (in samples) inside the SCSP streaming ring buffer.
    #[inline(always)]
    pub fn write_pos(&self) -> usize {
        self.write_pos
    }

    /// Zeroes the Sound RAM ring buffer and resets all stream tracking cursors.
    ///
    /// Call only while the SCSP slot is stopped.
    pub fn reset(&mut self) {
        let rs = self.ring_samples as usize;
        let ring_bytes = if self.is_8bit { rs } else { rs * 2 };
        let words = (ring_bytes + 2) / 2;
        let base = SOUND_RAM_BASE + (self.ram_offset as usize);
        for i in 0..words {
            unsafe { write_volatile((base + i * 2) as *mut u16, 0x0000) };
        }
        self.write_pos = 0;
        self.last_ca = 0;
        self.played_blocks = 0;
        self.total_written = 0;
        self.underruns = 0;
        self.playing = false;
    }

    #[inline(always)]
    pub fn slot(&self) -> u8 {
        self.slot
    }

    #[inline(always)]
    pub fn ram_offset(&self) -> u32 {
        self.ram_offset
    }

    #[inline(always)]
    pub fn ring_samples(&self) -> u16 {
        self.ring_samples
    }
}

/// Parsed 2048-byte big-endian `PCM1` audio stream header (sector 0).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Pcm1Header {
    pub sample_rate: u32,
    pub bits: u16,
    pub channels: u16,
    pub total_bytes: u32,
}

impl Pcm1Header {
    pub fn parse(sector: &[u8; SECTOR_SIZE]) -> Result<Self, CdPcmError> {
        if &sector[0..4] != PCM1_MAGIC {
            return Err(CdPcmError::InvalidHeader);
        }
        let sample_rate = u32::from_be_bytes([sector[4], sector[5], sector[6], sector[7]]);
        let bits = u16::from_be_bytes([sector[8], sector[9]]);
        let channels = u16::from_be_bytes([sector[10], sector[11]]);
        let total_bytes = u32::from_be_bytes([sector[12], sector[13], sector[14], sector[15]]);
        if !(1_000..=88_200).contains(&sample_rate) || bits != 8 || channels != 1 || total_bytes == 0
        {
            return Err(CdPcmError::InvalidHeader);
        }
        Ok(Self {
            sample_rate,
            bits,
            channels,
            total_bytes,
        })
    }
}

/// Errors returned by [`CdPcmPlayer`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CdPcmError {
    InvalidHeader,
    OutOfMemory,
    Cd(CdError),
    Stream(StreamError),
    Driver(DriverError),
}

impl From<CdError> for CdPcmError {
    fn from(e: CdError) -> Self {
        Self::Cd(e)
    }
}

impl From<StreamError> for CdPcmError {
    fn from(e: StreamError) -> Self {
        Self::Stream(e)
    }
}

impl From<DriverError> for CdPcmError {
    fn from(e: DriverError) -> Self {
        Self::Driver(e)
    }
}

/// Reusable CD-to-SCSP streaming 8-bit signed mono PCM player backed by an LWRAM ring buffer
/// and [`PcmStream`].
///
/// Supports seamless looping, temporary CD suspension via [`suspend_cd`]/[`resume_cd`] (so
/// synchronous CD reads can run while SCSP continues playing from buffered audio), and clean
/// [`pause`]/[`resume`] when another subsystem (such as `SfmPlayer`) needs exclusive use of
/// the CD drive and SCSP slot.
pub struct CdPcmPlayer {
    header: Pcm1Header,
    data_fad: u32,
    total_sectors: u32,
    looped: bool,
    stream: PcmStream,
    cd_state: AsyncReadState,
    cd_pass_sector_offset: u32,
    cd_pass_bytes_fed: u32,
    cd_saved_sector: u32,
    cd_suspended: bool,
    ring_ptr: *mut u8,
    ring_layout: Layout,
    ring_head: usize,
    ring_tail: usize,
    ring_len: usize,
    direct_level: u8,
    pan: i8,
    active: bool,
    voice_started: bool,
    eos_reached: bool,
    eos_drain: usize,
    finished: bool,
}

impl CdPcmPlayer {
    /// Opens a `PCM1` file starting at `file_fad` (reads its sector-0 header synchronously).
    pub fn open_pcm1(
        slot: u8,
        sound_ram_offset: u32,
        file_fad: u32,
        looped: bool,
    ) -> Result<Self, CdPcmError> {
        let mut hdr = [0u8; SECTOR_SIZE];
        cd::read_sector(file_fad, &mut hdr)?;
        let header = Pcm1Header::parse(&hdr)?;
        Self::open_raw(
            slot,
            sound_ram_offset,
            file_fad + 1,
            header.total_bytes,
            header.sample_rate,
            looped,
        )
    }

    /// Opens a raw signed 8-bit mono PCM stream starting at `data_fad` (`total_bytes` long).
    pub fn open_raw(
        slot: u8,
        sound_ram_offset: u32,
        data_fad: u32,
        total_bytes: u32,
        sample_rate: u32,
        looped: bool,
    ) -> Result<Self, CdPcmError> {
        if data_fad < 150 || total_bytes == 0 || !(1_000..=88_200).contains(&sample_rate) {
            return Err(CdPcmError::InvalidHeader);
        }

        let stream = PcmStream::new(slot, sound_ram_offset, DEFAULT_RING_SAMPLES, sample_rate, true)?;

        let ring_layout =
            Layout::from_size_align(CD_PCM_ALLOC_BYTES, 16).map_err(|_| CdPcmError::OutOfMemory)?;
        let ring_ptr = lwram::alloc(ring_layout);
        if ring_ptr.is_null() {
            return Err(CdPcmError::OutOfMemory);
        }

        let total_sectors = (total_bytes + (SECTOR_SIZE as u32) - 1) / (SECTOR_SIZE as u32);

        Ok(Self {
            header: Pcm1Header {
                sample_rate,
                bits: 8,
                channels: 1,
                total_bytes,
            },
            data_fad,
            total_sectors,
            looped,
            stream,
            cd_state: AsyncReadState {
                next_fad: data_fad,
                total_sectors: 0,
                sectors_read: 0,
                buf_num: 0,
                active: false,
            },
            cd_pass_sector_offset: 0,
            cd_pass_bytes_fed: 0,
            cd_saved_sector: 0,
            cd_suspended: false,
            ring_ptr,
            ring_layout,
            ring_head: 0,
            ring_tail: 0,
            ring_len: 0,
            direct_level: 6,
            pan: 0,
            active: false,
            voice_started: false,
            eos_reached: false,
            eos_drain: 0,
            finished: false,
        })
    }

    #[inline(always)]
    pub const fn header(&self) -> &Pcm1Header {
        &self.header
    }

    #[inline(always)]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[inline(always)]
    pub const fn is_cd_suspended(&self) -> bool {
        self.cd_suspended
    }

    #[inline(always)]
    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    #[inline(always)]
    pub fn underruns(&self) -> u32 {
        self.stream.underruns()
    }

    /// Starts streaming from sector 0 with the requested SCSP direct send `level` (`0..=7`)
    /// and `pan` (`-15..=15`).
    pub fn start(
        &mut self,
        driver: Option<&mut SoundDriver>,
        direct_level: u8,
        pan: i8,
    ) -> Result<(), CdPcmError> {
        self.direct_level = direct_level.min(7);
        self.pan = pan;
        self.stop(driver);
        self.cd_saved_sector = 0;
        self.begin_cd_pass(0)?;
        self.active = true;
        self.finished = false;
        self.eos_reached = false;
        self.eos_drain = 0;
        Ok(())
    }

    /// Stops playback and resets the stream cursor back to byte 0.
    pub fn stop(&mut self, driver: Option<&mut SoundDriver>) {
        if self.cd_state.active {
            let _ = cd::read_sectors_async_stop(&mut self.cd_state);
        }
        if let Some(drv) = driver {
            let _ = self.stream.stop(drv);
        }
        self.stream.reset();
        self.ring_head = 0;
        self.ring_tail = 0;
        self.ring_len = 0;
        self.cd_pass_sector_offset = 0;
        self.cd_pass_bytes_fed = 0;
        self.cd_saved_sector = 0;
        self.cd_suspended = false;
        self.active = false;
        self.voice_started = false;
        self.eos_reached = false;
        self.eos_drain = 0;
        self.finished = false;
    }

    /// Cleanly releases both the CD drive and the SCSP slot (e.g. before opening `SfmPlayer`),
    /// remembering the current sector position so [`resume`] can continue cleanly afterwards.
    pub fn pause(&mut self, driver: Option<&mut SoundDriver>) {
        if !self.active {
            return;
        }
        if !self.cd_suspended {
            self.cd_saved_sector = self.cd_pass_sector_offset + self.cd_state.sectors_read;
            if self.cd_saved_sector >= self.total_sectors {
                self.cd_saved_sector = 0;
            }
            if self.cd_state.active {
                let _ = cd::read_sectors_async_stop(&mut self.cd_state);
            }
        }
        if let Some(drv) = driver {
            let _ = self.stream.stop(drv);
        }
        self.stream.reset();
        self.ring_head = 0;
        self.ring_tail = 0;
        self.ring_len = 0;
        self.cd_suspended = false;
        self.active = false;
        self.voice_started = false;
        self.eos_reached = false;
        self.eos_drain = 0;
    }

    /// Resumes playback after [`pause`] from the saved sector position, clearing Sound RAM
    /// first so any previous owner of the SCSP ring leaves zero artifacts.
    pub fn resume(&mut self) -> Result<(), CdPcmError> {
        if self.active || self.finished {
            return Ok(());
        }
        self.stream.reset();
        self.ring_head = 0;
        self.ring_tail = 0;
        self.ring_len = 0;
        self.voice_started = false;
        self.eos_reached = false;
        self.eos_drain = 0;
        self.cd_suspended = false;
        let start_sec = if self.cd_saved_sector < self.total_sectors {
            self.cd_saved_sector
        } else {
            0
        };
        self.begin_cd_pass(start_sec)?;
        self.active = true;
        Ok(())
    }

    /// Suspends CD-Block async reads so synchronous CD asset loads can run without disrupting
    /// SCSP playback, which keeps playing smoothly from the Sound RAM + LWRAM buffers.
    pub fn suspend_cd(&mut self) {
        if !self.active || self.cd_suspended {
            return;
        }
        self.cd_saved_sector = self.cd_pass_sector_offset + self.cd_state.sectors_read;
        if self.cd_state.active {
            let _ = cd::read_sectors_async_stop(&mut self.cd_state);
        }
        self.cd_suspended = true;
    }

    /// Resumes CD-Block async reads after [`suspend_cd`] from the exact saved sector.
    pub fn resume_cd(&mut self) -> Result<(), CdPcmError> {
        if !self.cd_suspended {
            return Ok(());
        }
        self.cd_suspended = false;
        if !self.active || self.finished || self.eos_reached {
            return Ok(());
        }
        if self.cd_saved_sector < self.total_sectors {
            self.begin_cd_pass(self.cd_saved_sector)?;
        } else if self.looped {
            self.begin_cd_pass(0)?;
        } else {
            self.eos_reached = true;
        }
        Ok(())
    }

    /// Advances CD refilling and SCSP audio feeding; call once per frame.
    pub fn step(&mut self, mut driver: Option<&mut SoundDriver>) -> Result<(), CdPcmError> {
        if !self.active || self.finished {
            return Ok(());
        }

        // 1. Poll CD-Block into LWRAM ring buffer unless CD I/O is temporarily suspended.
        if !self.cd_suspended {
            self.pump_cd()?;
        }

        // 2. Poll SCSP CA and feed buffered PCM bytes into SCSP Sound RAM.
        if let Some(drv) = driver.as_deref() {
            self.stream.poll(drv);
        }
        self.feed_scsp();

        // 3. Start SCSP voice once preroll buffer is filled (or EOS reached for short clips).
        if !self.voice_started {
            let threshold = CD_PCM_PREROLL_BYTES
                .min(self.header.total_bytes as usize)
                .min(20_480);
            if self.stream.total_written() as usize >= threshold || self.eos_reached {
                if let Some(drv) = driver.as_deref_mut() {
                    self.stream.start(drv, self.direct_level, self.pan)?;
                    self.voice_started = true;
                }
            }
        }

        // 4. For non-looped streams, drain remaining audio cleanly after EOS.
        if self.eos_reached && self.ring_len == 0 {
            let drain_left = (DEFAULT_RING_SAMPLES as usize).saturating_sub(self.eos_drain);
            if drain_left > 0 {
                let n = self.stream.push_silence(drain_left.min(4096));
                self.eos_drain += n;
            } else {
                if let Some(drv) = driver.as_deref_mut() {
                    let _ = self.stream.stop(drv);
                }
                self.active = false;
                self.voice_started = false;
                self.finished = true;
            }
        }

        Ok(())
    }

    fn begin_cd_pass(&mut self, start_sector: u32) -> Result<(), CdPcmError> {
        let sec = start_sector.min(self.total_sectors.saturating_sub(1));
        self.cd_pass_sector_offset = sec;
        self.cd_pass_bytes_fed = (sec.saturating_mul(SECTOR_SIZE as u32)).min(self.header.total_bytes);
        let rem_sectors = self.total_sectors - sec;
        self.cd_state = cd::read_sectors_async_start(self.data_fad + sec, rem_sectors)?;
        Ok(())
    }

    fn pump_cd(&mut self) -> Result<(), CdPcmError> {
        if !self.cd_state.active {
            if self.looped && !self.eos_reached {
                self.begin_cd_pass(0)?;
            } else if !self.looped {
                self.eos_reached = true;
            }
            return Ok(());
        }

        let free_total = CD_PCM_RING_BYTES - self.ring_len;
        if free_total < SECTOR_SIZE {
            return Ok(());
        }

        let rem_sectors = self.cd_state.total_sectors - self.cd_state.sectors_read;
        let contig = if self.ring_len == 0 {
            self.ring_head = 0;
            self.ring_tail = 0;
            CD_PCM_RING_BYTES
        } else if self.ring_head >= self.ring_tail {
            CD_PCM_RING_BYTES - self.ring_head
        } else {
            self.ring_tail - self.ring_head
        };

        let rem_valid = self.header.total_bytes.saturating_sub(self.cd_pass_bytes_fed) as usize;

        // Fast contiguous DMAC path for full non-final sectors when ring_head is 4-byte aligned.
        if contig >= SECTOR_SIZE && (self.ring_head & 3) == 0 && rem_sectors > 1 {
            let max_fast = ((contig / SECTOR_SIZE) as u32).min(rem_sectors - 1) as usize;
            if max_fast > 0 {
                let dst_u32 = unsafe {
                    slice::from_raw_parts_mut(
                        self.ring_ptr.add(self.ring_head) as *mut u32,
                        max_fast * (SECTOR_SIZE / 4),
                    )
                };
                let n = cd::read_sectors_async_poll_dmac(&mut self.cd_state, dst_u32)?;
                if n > 0 {
                    let valid = n.min(rem_valid);
                    self.ring_head = (self.ring_head + valid) % CD_PCM_RING_BYTES;
                    self.ring_len += valid;
                    self.cd_pass_bytes_fed = self.cd_pass_bytes_fed.saturating_add(valid as u32);
                }
                return Ok(());
            }
        }

        // Wraparound or final partial sector path: DMAC 1 sector into the 2 KiB LWRAM staging area.
        let scratch_ptr = unsafe { self.ring_ptr.add(CD_PCM_RING_BYTES) };
        let dst_u32 = unsafe { slice::from_raw_parts_mut(scratch_ptr as *mut u32, SECTOR_SIZE / 4) };
        let n = cd::read_sectors_async_poll_dmac(&mut self.cd_state, dst_u32)?;
        if n > 0 {
            let valid = n.min(rem_valid);
            let first = (CD_PCM_RING_BYTES - self.ring_head).min(valid);
            unsafe {
                core::ptr::copy_nonoverlapping(scratch_ptr, self.ring_ptr.add(self.ring_head), first);
                if first < valid {
                    core::ptr::copy_nonoverlapping(
                        scratch_ptr.add(first),
                        self.ring_ptr,
                        valid - first,
                    );
                }
            }
            self.ring_head = (self.ring_head + valid) % CD_PCM_RING_BYTES;
            self.ring_len += valid;
            self.cd_pass_bytes_fed = self.cd_pass_bytes_fed.saturating_add(valid as u32);
        }

        if !self.cd_state.active {
            if self.looped {
                self.begin_cd_pass(0)?;
            } else {
                self.eos_reached = true;
            }
        }

        Ok(())
    }

    fn feed_scsp(&mut self) {
        while self.ring_len > 0 {
            let free = self.stream.free_samples();
            if free == 0 {
                break;
            }
            let contig = (CD_PCM_RING_BYTES - self.ring_tail).min(self.ring_len);
            let chunk = contig.min(free);
            let src = unsafe { slice::from_raw_parts(self.ring_ptr.add(self.ring_tail), chunk) };
            let written = self.stream.push_pcm8_signed(src);
            if written == 0 {
                break;
            }
            self.ring_tail = (self.ring_tail + written) % CD_PCM_RING_BYTES;
            self.ring_len -= written;
        }
    }
}

impl Drop for CdPcmPlayer {
    fn drop(&mut self) {
        if self.cd_state.active {
            let _ = cd::read_sectors_async_stop(&mut self.cd_state);
        }
        if !self.ring_ptr.is_null() {
            unsafe { lwram::dealloc(self.ring_ptr, self.ring_layout) };
            self.ring_ptr = core::ptr::null_mut();
        }
    }
}
