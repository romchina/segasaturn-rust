//! Streaming `SFM1` FMV container player combining CD-Block DMAC reads, LWRAM buffering,
//! Cinepak decoding, SCSP ring-buffered PCM audio, and VDP2 double-buffered flipping.

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::slice;

use crate::cd::{self, AsyncReadState, CdError, SECTOR_SIZE};
use crate::mm::lwram;
use crate::scsp::m68k::SoundDriver;
use crate::scsp::stream::{DEFAULT_RING_SAMPLES, PcmStream, StreamError};
use crate::vdp;
use crate::vdp2::{self, VramBank};
use crate::video::cinepak::{CinepakDecoder, CinepakError};

pub const SFM_MAGIC: &[u8; 4] = b"SFM1";
pub const SFM_VERSION: u16 = 1;
pub const SFM_FLAG_HAS_AUDIO: u16 = 0x0001;
pub const SFM_FLAG_AUDIO_16BIT: u16 = 0x0002;

pub const PKT_VIDEO_FRAME: u8 = 1;
pub const PKT_AUDIO_PCM: u8 = 2;
pub const PKT_END_OF_STREAM: u8 = 0xFF;

const RING_BUF_BYTES: usize = 256 * 1024; // 128 CD sectors in LWRAM
const MAX_CANVAS_W: usize = 320;
const MAX_CANVAS_H: usize = 240;
const AUDIO_RAM_OFFSET: u32 = 0x0002_0000;
const AUDIO_RESUME_PREROLL_BYTES: usize = 4_096;
const AUDIO_LOW_WATER_SAMPLES: u32 = 8_192; // Keep >= 2 CA blocks (~0.37s @ 22050 Hz) queued
const DEFAULT_AUDIO_SLOT: u8 = 0;

/// Parsed 2048-byte big-endian `SFM1` stream header (sector 0).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SfmHeader {
    pub version: u16,
    pub width: u16,
    pub height: u16,
    pub fps_num: u16,
    pub fps_den: u16,
    pub flags: u16,
    pub frame_count: u32,
    pub audio_rate: u32,
    pub total_audio_bytes: u32,
    pub total_sectors: u32,
    pub max_video_frame_bytes: u32,
}

impl SfmHeader {
    pub fn parse(sector: &[u8; SECTOR_SIZE]) -> Result<Self, SfmError> {
        if &sector[0..4] != SFM_MAGIC {
            return Err(SfmError::InvalidHeader);
        }
        let version = be16(sector, 4);
        if version != SFM_VERSION {
            return Err(SfmError::InvalidHeader);
        }
        let width = be16(sector, 6);
        let height = be16(sector, 8);
        let fps_num = be16(sector, 10);
        let fps_den = be16(sector, 12);
        let flags = be16(sector, 14);
        let frame_count = be32(sector, 16);
        let audio_rate = be32(sector, 20);
        let total_audio_bytes = be32(sector, 24);
        let total_sectors = be32(sector, 28);
        let max_video_frame_bytes = be32(sector, 32);

        if width == 0
            || height == 0
            || width as usize > MAX_CANVAS_W
            || height as usize > MAX_CANVAS_H
            || fps_num == 0
            || fps_den == 0
            || total_sectors < 2
        {
            return Err(SfmError::InvalidHeader);
        }

        Ok(Self {
            version,
            width,
            height,
            fps_num,
            fps_den,
            flags,
            frame_count,
            audio_rate,
            total_audio_bytes,
            total_sectors,
            max_video_frame_bytes,
        })
    }

    #[inline(always)]
    pub const fn has_audio(&self) -> bool {
        (self.flags & SFM_FLAG_HAS_AUDIO) != 0
    }

    #[inline(always)]
    pub const fn is_audio_16bit(&self) -> bool {
        (self.flags & SFM_FLAG_AUDIO_16BIT) != 0
    }
}

/// Errors returned by [`SfmPlayer`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SfmError {
    InvalidHeader,
    OutOfMemory,
    Cd(CdError),
    Stream(StreamError),
    Video(CinepakError),
}

impl From<CdError> for SfmError {
    fn from(e: CdError) -> Self {
        Self::Cd(e)
    }
}

impl From<StreamError> for SfmError {
    fn from(e: StreamError) -> Self {
        Self::Stream(e)
    }
}

impl From<CinepakError> for SfmError {
    fn from(e: CinepakError) -> Self {
        Self::Video(e)
    }
}

/// Live telemetry snapshot exposed by [`SfmPlayer::stats`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SfmStats {
    pub frames_decoded: u32,
    pub total_frames: u32,
    pub cd_sectors_read: u32,
    pub total_sectors: u32,
    pub ring_buffered_bytes: usize,
    pub audio_bytes_fed: u32,
    pub audio_ca: u8,
    pub audio_in_flight: u32,
    pub audio_write_pos: u32,
    pub video_underruns: u32,
    pub audio_underruns: u32,
    pub finished: bool,
}

/// Streaming FMV player owning an HWRAM canvas + LWRAM CD ring buffer and decoding onto `NBG0`.
pub struct SfmPlayer {
    header: SfmHeader,
    cd_state: AsyncReadState,
    decoder: Box<CinepakDecoder>,
    canvas: Box<[u16]>,
    canvas_stride: usize,
    ring_ptr: *mut u8,
    ring_layout: Layout,
    ring_head: usize,
    ring_tail: usize,
    ring_len: usize,
    video_scratch: Vec<u8>,
    audio: Option<PcmStream>,
    audio_started: bool,
    audio_bytes_fed: u32,
    audio_eos_drain: usize,
    pending_audio: Vec<u8>,
    pending_audio_off: usize,
    eos_reached: bool,
    finished: bool,
    paused: bool,
    pause_vblank: u32,
    frames_decoded: u32,
    video_underruns: u32,
    front_bank: VramBank,
    has_pending_flip: bool,
    start_vblank: u32,
    last_frame_vblank: u32,
    vblanks_per_sec: u32,
    dst_x: usize,
    dst_y: usize,
}

impl SfmPlayer {
    /// Opens an `SFM1` stream starting at `start_fad`, centered on the current VDP2 screen.
    pub fn open(start_fad: u32, driver: Option<&mut SoundDriver>) -> Result<Self, SfmError> {
        Self::open_internal(start_fad, None, driver)
    }

    /// Opens an `SFM1` stream starting at `start_fad`, blitting decoded frames to `(dst_x, dst_y)`
    /// on `NBG0` without clearing pixels outside the video rectangle.
    ///
    /// Note: To preserve an underlying full-screen background across VDP2 double-buffer flips,
    /// copy the background to both `VramBank::A0` and `VramBank::B0` via `vdp2::copy_nbg0_bank`
    /// before calling `open_at`.
    pub fn open_at(
        start_fad: u32,
        dst_x: usize,
        dst_y: usize,
        driver: Option<&mut SoundDriver>,
    ) -> Result<Self, SfmError> {
        Self::open_internal(start_fad, Some((dst_x, dst_y)), driver)
    }

    fn open_internal(
        start_fad: u32,
        pos_override: Option<(usize, usize)>,
        driver: Option<&mut SoundDriver>,
    ) -> Result<Self, SfmError> {
        let mut hdr_sector = [0u8; SECTOR_SIZE];
        cd::read_sector(start_fad, &mut hdr_sector)?;
        let header = SfmHeader::parse(&hdr_sector)?;

        let ring_layout =
            Layout::from_size_align(RING_BUF_BYTES, 16).map_err(|_| SfmError::OutOfMemory)?;

        let ring_raw = lwram::alloc(ring_layout);
        if ring_raw.is_null() {
            return Err(SfmError::OutOfMemory);
        }

        let canvas_stride = ((header.width as usize) + 3) & !3;
        let canvas_h = ((header.height as usize) + 3) & !3;
        let canvas = vec![0x8000u16; canvas_stride * canvas_h].into_boxed_slice();

        let data_sectors = header.total_sectors - 1;
        let cd_state = match cd::read_sectors_async_start(start_fad + 1, data_sectors) {
            Ok(st) => st,
            Err(e) => {
                unsafe { lwram::dealloc(ring_raw, ring_layout) };
                return Err(SfmError::Cd(e));
            }
        };

        let audio = if header.has_audio() && driver.is_some() && !header.is_audio_16bit() {
            match PcmStream::new(
                DEFAULT_AUDIO_SLOT,
                AUDIO_RAM_OFFSET,
                DEFAULT_RING_SAMPLES,
                header.audio_rate,
                true,
            ) {
                Ok(s) => Some(s),
                Err(e) => {
                    let mut st = cd_state;
                    let _ = cd::read_sectors_async_stop(&mut st);
                    unsafe { lwram::dealloc(ring_raw, ring_layout) };
                    return Err(SfmError::Stream(e));
                }
            }
        } else {
            None
        };

        let scratch_cap = (header.max_video_frame_bytes as usize).clamp(4096, 65_536);
        let (dst_x, dst_y) = match pos_override {
            Some((x, y)) => (x, y),
            None => {
                let sw = vdp2::screen_width();
                let sh = vdp2::screen_height();
                (
                    sw.saturating_sub(header.width as usize) / 2,
                    sh.saturating_sub(header.height as usize) / 2,
                )
            }
        };

        let now = vdp::vblank_count();
        let front_bank = vdp2::nbg0_display_bank();
        Ok(Self {
            header,
            cd_state,
            decoder: CinepakDecoder::new_boxed(),
            canvas,
            canvas_stride,
            ring_ptr: ring_raw,
            ring_layout,
            ring_head: 0,
            ring_tail: 0,
            ring_len: 0,
            video_scratch: vec![0u8; scratch_cap],
            audio,
            audio_started: false,
            audio_bytes_fed: 0,
            audio_eos_drain: 0,
            pending_audio: Vec::with_capacity(8192),
            pending_audio_off: 0,
            eos_reached: false,
            finished: false,
            paused: false,
            pause_vblank: now,
            frames_decoded: 0,
            video_underruns: 0,
            front_bank,
            has_pending_flip: false,
            start_vblank: now,
            last_frame_vblank: now,
            vblanks_per_sec: 60,
            dst_x,
            dst_y,
        })
    }

    /// Returns the parsed stream header.
    pub fn header(&self) -> &SfmHeader {
        &self.header
    }

    /// Returns the destination `(x, y)` coordinates where decoded frames are blitted on `NBG0`.
    #[inline(always)]
    pub const fn dst_pos(&self) -> (usize, usize) {
        (self.dst_x, self.dst_y)
    }

    /// Returns the currently displayed `NBG0` VRAM bank tracked by this player.
    #[inline(always)]
    pub const fn front_bank(&self) -> VramBank {
        self.front_bank
    }

    /// Returns `true` if playback is currently paused.
    #[inline(always)]
    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    /// Pauses playback cleanly, silencing SCSP audio and freezing frame pacing.
    pub fn pause(&mut self, driver: Option<&mut SoundDriver>) {
        if self.paused || self.finished {
            return;
        }
        self.paused = true;
        self.pause_vblank = vdp::vblank_count();
        if let Some(a) = &mut self.audio {
            if let Some(drv) = driver {
                let _ = a.stop(drv);
            }
            a.reset();
            self.audio_started = false;
        }
    }

    /// Resumes playback after [`pause`], compensating the VBlank clock for time spent paused.
    pub fn resume(&mut self, _driver: Option<&mut SoundDriver>) {
        if !self.paused {
            return;
        }
        let paused_vb = vdp::vblank_count().wrapping_sub(self.pause_vblank);
        self.start_vblank = self.start_vblank.wrapping_add(paused_vb);
        self.last_frame_vblank = self.last_frame_vblank.wrapping_add(paused_vb);
        self.paused = false;
    }

    /// Returns live streaming telemetry.
    pub fn stats(&self) -> SfmStats {
        let (audio_ca, audio_in_flight, audio_write_pos, audio_underruns) = match &self.audio {
            Some(a) => (
                a.ca(),
                a.in_flight_samples(),
                a.write_pos() as u32,
                a.underruns(),
            ),
            None => (0, 0, 0, 0),
        };
        SfmStats {
            frames_decoded: self.frames_decoded,
            total_frames: self.header.frame_count,
            cd_sectors_read: self.cd_state.sectors_read,
            total_sectors: self.cd_state.total_sectors,
            ring_buffered_bytes: self.ring_len,
            audio_bytes_fed: self.audio_bytes_fed,
            audio_ca,
            audio_in_flight,
            audio_write_pos,
            video_underruns: self.video_underruns,
            audio_underruns,
            finished: self.finished,
        }
    }

    /// Call right after VBlank-IN to flip any newly decoded back-buffer to front cleanly.
    pub fn commit_flip_at_vblank(&mut self) {
        if self.has_pending_flip {
            let next_front = if self.front_bank == VramBank::A0 {
                VramBank::B0
            } else {
                VramBank::A0
            };
            vdp2::set_nbg0_display_bank(next_front);
            self.front_bank = next_front;
            self.has_pending_flip = false;
        }
    }

    /// Advances CD refilling, audio feeding, and video decoding/blitting for the current frame.
    ///
    /// Returns `Ok(true)` when a new video frame was decoded into the inactive VDP2 bank
    /// (to be flipped at the next VBlank via [`commit_flip_at_vblank`]).
    pub fn step(&mut self, mut driver: Option<&mut SoundDriver>) -> Result<bool, SfmError> {
        if self.finished || self.paused {
            return Ok(false);
        }

        // 1. Poll CD-Block into contiguous tail space of LWRAM ring buffer via CPU-DMAC.
        self.pump_cd()?;

        // 2. Poll SCSP audio CA and flush any pending audio bytes first.
        if let (Some(a), Some(drv)) = (&mut self.audio, driver.as_deref()) {
            a.poll(drv);
        }
        self.flush_pending_audio();

        // 3. Consume any ready AudioPcm packets (and wait to decode video until due).
        self.pump_audio_packets()?;

        // 4. Start SCSP stream on resume (`frames_decoded > 0`) or 0-frame audio-only EOS.
        // On initial start (`frames_decoded == 0`), wait until Frame 0 is decoded & blitted
        // below so SCSP preroll is never burned during keyframe decode.
        if !self.audio_started {
            if let (Some(a), Some(drv)) = (&mut self.audio, driver.as_deref_mut()) {
                if self.frames_decoded > 0 {
                    let threshold = AUDIO_RESUME_PREROLL_BYTES
                        .min(self.header.total_audio_bytes as usize)
                        .min(20_480);
                    if a.total_written() as usize >= threshold || self.eos_reached {
                        if self.eos_reached && a.total_written() == 0 {
                            // Resumed after EOS with all real audio already consumed; skip silence drain.
                            self.audio_started = true;
                            self.audio_eos_drain = DEFAULT_RING_SAMPLES as usize;
                        } else {
                            let _ = a.start(drv, 7, 0);
                            self.audio_started = true;
                        }
                        let now = vdp::vblank_count();
                        let frames_vb = ((self.frames_decoded as u64)
                            * (self.vblanks_per_sec as u64)
                            * (self.header.fps_den as u64))
                            / (self.header.fps_num as u64);
                        self.start_vblank = now.wrapping_sub(frames_vb as u32);
                        self.last_frame_vblank = now;
                    }
                } else if self.eos_reached {
                    if a.total_written() > 0 {
                        let _ = a.start(drv, 7, 0);
                    } else {
                        self.audio_eos_drain = DEFAULT_RING_SAMPLES as usize;
                    }
                    self.audio_started = true;
                    let now = vdp::vblank_count();
                    self.start_vblank = now;
                    self.last_frame_vblank = now;
                }
            } else if self.frames_decoded == 0 {
                let now = vdp::vblank_count();
                self.start_vblank = now;
                self.last_frame_vblank = now;
            }
        }

        // If stream reached EOS, drain remaining audio before flagging finished.
        if self.eos_reached && self.pending_audio_off >= self.pending_audio.len() {
            if let Some(a) = &mut self.audio {
                let drain_left = (DEFAULT_RING_SAMPLES as usize).saturating_sub(self.audio_eos_drain);
                if drain_left > 0 {
                    let n = a.push_silence(drain_left.min(4096));
                    self.audio_eos_drain += n;
                } else {
                    if let Some(drv) = driver.as_deref_mut() {
                        let _ = a.stop(drv);
                    }
                    self.finished = true;
                }
            } else {
                self.finished = true;
            }
            return Ok(false);
        }

        // 5. Frame pacing & audio-priority catch-up (decode up to 2 frames, skipping intermediate
        // VDP2 blit when behind >= 2 frames or SCSP audio dips below low-water).
        if self.has_pending_flip {
            return Ok(false);
        }

        let back_bank = if self.front_bank == VramBank::A0 {
            VramBank::B0
        } else {
            VramBank::A0
        };
        let mut decoded_unblitted = false;

        for catchup in 0..2u8 {
            if catchup > 0 {
                self.pump_cd()?;
                if let (Some(a), Some(drv)) = (&mut self.audio, driver.as_deref()) {
                    a.poll(drv);
                }
                self.flush_pending_audio();
                self.pump_audio_packets()?;
            }

            let now_vb = vdp::vblank_count();
            let elapsed_vb = now_vb.wrapping_sub(self.start_vblank) as u64;
            let target_frame = (elapsed_vb * (self.header.fps_num as u64))
                / ((self.vblanks_per_sec as u64) * (self.header.fps_den as u64));

            // Wait until first frame is ready or scheduled time has arrived.
            // If SCSP audio buffer dips below low-water (e.g. NTSC 59.826 Hz drift on long clips)
            // OR if audio is re-prerolling after a mid-FMV pause/resume (`!audio_started && frames_decoded > 0`),
            // unlock the next video frame early so the interleaved audio packet behind it feeds SCSP
            // without deadlocking or underrunning.
            let audio_needs_data = self.audio.as_ref().is_some_and(|a| {
                if self.audio_started {
                    a.in_flight_samples() < AUDIO_LOW_WATER_SAMPLES
                } else {
                    self.frames_decoded > 0
                }
            });
            if self.frames_decoded > 0
                && target_frame < (self.frames_decoded as u64)
                && !audio_needs_data
            {
                break;
            }

            // Peek next packet in ring buffer.
            let Some((kind, payload_len, padded_len)) = self.peek_packet_header() else {
                if self.cd_state.active && self.frames_decoded > 0 {
                    self.video_underruns = self.video_underruns.saturating_add(1);
                }
                break;
            };

            if kind == PKT_END_OF_STREAM {
                self.consume_ring(8 + padded_len);
                self.eos_reached = true;
                break;
            }

            if kind == PKT_AUDIO_PCM {
                // Audio queue full; wait for next tick without blocking video forever only if space frees.
                break;
            }

            if kind != PKT_VIDEO_FRAME {
                // Skip unexpected packet type safely.
                self.consume_ring(8 + padded_len);
                break;
            }

            // Ensure complete video packet payload is buffered before decoding.
            if self.ring_len < 8 + padded_len {
                if self.frames_decoded > 0 {
                    self.video_underruns = self.video_underruns.saturating_add(1);
                }
                break;
            }

            // Decode directly into the uncached HWRAM alias of `self.canvas` so writing 153.6 KiB
            // never pollutes SH-2's 4 KiB cache and DRAM is immediately coherent for SCU DMA.
            let uncached_ptr =
                crate::cpu::cache::uncached_addr(self.canvas.as_mut_ptr() as usize) as *mut u16;
            let uncached_canvas =
                unsafe { slice::from_raw_parts_mut(uncached_ptr, self.canvas.len()) };

            // Zero-copy LWRAM decode when the video packet payload does not wrap past ring end.
            let payload_start = (self.ring_tail + 8) % RING_BUF_BYTES;
            if payload_start + payload_len <= RING_BUF_BYTES {
                let pkt =
                    unsafe { slice::from_raw_parts(self.ring_ptr.add(payload_start), payload_len) };
                self.decoder.decode_frame(
                    pkt,
                    uncached_canvas,
                    self.header.width as usize,
                    self.header.height as usize,
                    self.canvas_stride,
                )?;
            } else {
                if payload_len > self.video_scratch.len() {
                    self.video_scratch.resize(payload_len, 0);
                }
                copy_ring_out(
                    self.ring_ptr,
                    self.ring_tail,
                    8,
                    &mut self.video_scratch[..payload_len],
                );
                self.decoder.decode_frame(
                    &self.video_scratch[..payload_len],
                    uncached_canvas,
                    self.header.width as usize,
                    self.header.height as usize,
                    self.canvas_stride,
                )?;
            }
            self.consume_ring(8 + padded_len);

            self.frames_decoded += 1;

            // Feed the audio packet sitting immediately behind this video frame right away.
            self.pump_audio_packets()?;

            let behind = target_frame.saturating_sub(self.frames_decoded as u64);
            let audio_low = self.audio.as_ref().is_some_and(|a| {
                self.audio_started && a.in_flight_samples() < AUDIO_LOW_WATER_SAMPLES
            });

            if catchup == 0 && self.frames_decoded > 1 && (behind >= 2 || audio_low) {
                // Skip redundant intermediate blit so catchup=1 immediately feeds the next audio packet.
                decoded_unblitted = true;
                continue;
            }

            // Blit decoded frame into the inactive VDP2 VRAM bank pair (SCU DMA Level 0 fast path).
            vdp2::blit_rgb1555_rect_to_bank(
                back_bank,
                self.dst_x,
                self.dst_y,
                self.header.width as usize,
                self.header.height as usize,
                uncached_canvas,
                self.canvas_stride,
            );

            let flip_vb = vdp::vblank_count();
            if !self.audio_started && self.frames_decoded == 1 {
                if let (Some(a), Some(drv)) = (&mut self.audio, driver.as_deref_mut()) {
                    if a.total_written() > 0 || self.eos_reached {
                        let _ = a.start(drv, 7, 0);
                        self.audio_started = true;
                        self.start_vblank = flip_vb;
                        self.last_frame_vblank = flip_vb;
                    }
                } else {
                    self.start_vblank = flip_vb;
                    self.last_frame_vblank = flip_vb;
                }
            } else {
                self.last_frame_vblank = flip_vb;
            }

            self.has_pending_flip = true;
            return Ok(true);
        }

        if decoded_unblitted {
            let uncached_ptr =
                crate::cpu::cache::uncached_addr(self.canvas.as_mut_ptr() as usize) as *mut u16;
            let uncached_canvas =
                unsafe { slice::from_raw_parts(uncached_ptr, self.canvas.len()) };
            vdp2::blit_rgb1555_rect_to_bank(
                back_bank,
                self.dst_x,
                self.dst_y,
                self.header.width as usize,
                self.header.height as usize,
                uncached_canvas,
                self.canvas_stride,
            );
            self.last_frame_vblank = vdp::vblank_count();
            self.has_pending_flip = true;
            return Ok(true);
        }

        Ok(false)
    }

    /// Stops CD streaming, silences SCSP audio, and frees LWRAM allocations cleanly.
    pub fn stop(mut self, driver: Option<&mut SoundDriver>) {
        if let (Some(a), Some(drv)) = (&mut self.audio, driver) {
            let _ = a.stop(drv);
        }
        if self.cd_state.active {
            let _ = cd::read_sectors_async_stop(&mut self.cd_state);
        }
        if !self.ring_ptr.is_null() {
            unsafe {
                lwram::dealloc(self.ring_ptr, self.ring_layout);
            }
            self.ring_ptr = core::ptr::null_mut();
        }
    }

    fn pump_cd(&mut self) -> Result<(), CdError> {
        if !self.cd_state.active {
            return Ok(());
        }
        let free_total = RING_BUF_BYTES - self.ring_len;
        if free_total < SECTOR_SIZE {
            return Ok(());
        }

        // Compute contiguous space at ring_head up to end of buffer (rounded down to sectors).
        let contig = if self.ring_len == 0 {
            self.ring_head = 0;
            self.ring_tail = 0;
            RING_BUF_BYTES
        } else if self.ring_head >= self.ring_tail {
            RING_BUF_BYTES - self.ring_head
        } else {
            self.ring_tail - self.ring_head
        };

        let contig_sectors = contig / SECTOR_SIZE;
        if contig_sectors == 0 {
            return Ok(());
        }

        let dst_u32 = unsafe {
            slice::from_raw_parts_mut(
                self.ring_ptr.add(self.ring_head) as *mut u32,
                contig_sectors * (SECTOR_SIZE / 4),
            )
        };
        let n = cd::read_sectors_async_poll_dmac(&mut self.cd_state, dst_u32)?;
        if n > 0 {
            self.ring_head = (self.ring_head + n) % RING_BUF_BYTES;
            self.ring_len += n;
        }
        Ok(())
    }

    fn flush_pending_audio(&mut self) {
        if self.pending_audio_off >= self.pending_audio.len() {
            return;
        }
        if let Some(a) = &mut self.audio {
            let rem = &self.pending_audio[self.pending_audio_off..];
            let n = a.push_pcm8_signed(rem);
            self.pending_audio_off += n;
            self.audio_bytes_fed = self.audio_bytes_fed.wrapping_add(n as u32);
            if self.pending_audio_off >= self.pending_audio.len() {
                self.pending_audio.clear();
                self.pending_audio_off = 0;
            }
        } else {
            self.pending_audio.clear();
            self.pending_audio_off = 0;
        }
    }

    fn pump_audio_packets(&mut self) -> Result<(), SfmError> {
        while self.pending_audio_off >= self.pending_audio.len() {
            let Some((kind, payload_len, padded_len)) = self.peek_packet_header() else {
                break;
            };
            if kind != PKT_AUDIO_PCM {
                break;
            }
            if self.ring_len < 8 + padded_len {
                break;
            }
            if let Some(a) = &self.audio {
                if a.free_samples() < payload_len && self.audio_started {
                    break;
                }
            }

            self.pending_audio.resize(payload_len, 0);
            copy_ring_out(
                self.ring_ptr,
                self.ring_tail,
                8,
                &mut self.pending_audio[..payload_len],
            );
            self.pending_audio_off = 0;
            self.consume_ring(8 + padded_len);
            self.flush_pending_audio();
        }
        Ok(())
    }

    fn peek_packet_header(&self) -> Option<(u8, usize, usize)> {
        if self.ring_len < 8 {
            return None;
        }
        let mut hdr = [0u8; 8];
        copy_ring_out(self.ring_ptr, self.ring_tail, 0, &mut hdr);
        let kind = hdr[0];
        let payload_len = be32(&hdr, 4) as usize;
        let padded_len = (payload_len + 3) & !3;
        Some((kind, payload_len, padded_len))
    }

    fn consume_ring(&mut self, bytes: usize) {
        let n = bytes.min(self.ring_len);
        self.ring_tail = (self.ring_tail + n) % RING_BUF_BYTES;
        self.ring_len -= n;
    }
}

impl Drop for SfmPlayer {
    fn drop(&mut self) {
        if self.cd_state.active {
            let _ = cd::read_sectors_async_stop(&mut self.cd_state);
        }
        if !self.ring_ptr.is_null() {
            unsafe {
                lwram::dealloc(self.ring_ptr, self.ring_layout);
            }
            self.ring_ptr = core::ptr::null_mut();
        }
    }
}

fn copy_ring_out(ring_ptr: *const u8, ring_tail: usize, skip: usize, dst: &mut [u8]) {
    let len = dst.len();
    if len == 0 {
        return;
    }
    let start = (ring_tail + skip) % RING_BUF_BYTES;
    let first = (RING_BUF_BYTES - start).min(len);
    unsafe {
        core::ptr::copy_nonoverlapping(ring_ptr.add(start), dst.as_mut_ptr(), first);
        if first < len {
            core::ptr::copy_nonoverlapping(ring_ptr, dst.as_mut_ptr().add(first), len - first);
        }
    }
}

#[inline(always)]
fn be16(buf: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

#[inline(always)]
fn be32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}
