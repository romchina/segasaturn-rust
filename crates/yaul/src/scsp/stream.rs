//! Ring-buffered streaming PCM playback on SCSP slots `0..8` via [`SoundDriver`].
//!
//! Tracks playback progress using the 4-bit `CA` counter published by the MC68000 sound
//! driver (1 `CA` step = 4,096 samples) and keeps a 1-block safety margin so newly written
//! PCM data never overwrites the region currently being read by the SCSP.

use crate::fs::wav;
use crate::scsp::SOUND_RAM_BASE;
use crate::scsp::m68k::{
    DSP_RING_BASE, DriverError, MONITORED_SLOTS, SoundDriver, VoiceConfig, WaveBank,
};
use core::ptr::{read_volatile, write_volatile};

/// Number of PCM samples per SCSP `CA` step.
pub const CA_BLOCK_SAMPLES: usize = 4_096;
/// Default streaming ring buffer length in samples (8 `CA` blocks = 32 KiB for 8-bit PCM).
pub const DEFAULT_RING_SAMPLES: u16 = 32_768;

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
        self.last_ca = driver.slot_ca(self.slot) % self.ca_blocks;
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
        if delta != 0 {
            self.played_blocks = self.played_blocks.wrapping_add(delta as u32);
            self.last_ca = ca;
            if self.played_samples_coarse() > self.total_written {
                self.underruns = self.underruns.saturating_add(1);
            }
        }
    }

    /// Number of samples that can safely be appended right now without touching the active
    /// playback block (maintains a 1-block `CA_BLOCK_SAMPLES` safety margin).
    pub fn free_samples(&self) -> usize {
        let max_buffered = (self.ring_samples as u32).saturating_sub(CA_BLOCK_SAMPLES as u32);
        let in_flight = self.total_written.saturating_sub(self.played_samples_coarse());
        max_buffered.saturating_sub(in_flight) as usize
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

    #[inline(always)]
    pub fn ring_samples(&self) -> u16 {
        self.ring_samples
    }
}
