//! Motorola 68EC000 (`11.3 MHz`) sound CPU driver client & multi-slot SCSP mixer API.
//!
//! After [`SoundDriver::boot`] completes, the SH-2 communicates exclusively through the
//! uncached Sound RAM mailbox (`0x25A0_1000`) and never touches SCSP I/O registers
//! (`0x25B0_xxxx`), eliminating any `MSLC`/`CA` or `KYONEX` race with the 68EC000.

use crate::cpu::intc;
use crate::scsp::{self, SINE_LUT_128, SOUND_RAM_BASE, SOUND_RAM_SIZE, TONE_LOOP_SAMPLES};
use core::ptr::write_volatile;

/// Assembled pure-MC68000 sound driver binary embedded at build time.
pub const DRIVER_BINARY: &[u8] = include_bytes!(env!("YAUL_M68K_DRIVER_BIN"));

/// Mailbox base offset within SCSP Sound RAM (`0x25A0_1000` on SH-2, `0x001000` on M68K).
pub const MAILBOX_BASE: usize = 0x1000;
/// Signature written last by `_start` (`"YAUL"` in ASCII).
pub const DRIVER_MAGIC: u32 = 0x5941_554C;
/// Expected driver protocol version.
pub const DRIVER_VERSION: u16 = 0x0100;
/// Number of voice slots whose `CA` phase is published by the M68K driver.
pub const MONITORED_SLOTS: usize = 8;
/// Start of the 64 KiB SCSP DSP stereo delay ring buffer inside Sound RAM.
pub const DSP_RING_BASE: u32 = 0x07_0000;
/// Size of the SCSP DSP delay ring buffer in bytes.
pub const DSP_RING_SIZE: usize = 0x01_0000;

const OFF_MAGIC: usize = 0x00;
const OFF_HEARTBEAT: usize = 0x04;
const OFF_TIMER_TICKS: usize = 0x08;
const OFF_ACK_SEQ: usize = 0x0C;
const OFF_CMDS_HANDLED: usize = 0x0E;
const OFF_ACTIVE_MASK: usize = 0x10;
const OFF_MASTER_VOL: usize = 0x12;
const OFF_DRIVER_VER: usize = 0x14;
const OFF_LAST_OPCODE: usize = 0x16;
const OFF_SLOT_CA: usize = 0x18;
const OFF_DSP_PRESET: usize = 0x28;
const OFF_DSP_WET_LVL: usize = 0x2A;
const OFF_EFREG_PEAK_L: usize = 0x2C;
const OFF_EFREG_PEAK_R: usize = 0x2E;
const OFF_DSP_RING_NZ: usize = 0x30;
const OFF_EG_ACTIVE_LO: usize = 0x36;
const OFF_EG_ACTIVE_HI: usize = 0x38;
const OFF_SLOT0_RAW_MON: usize = 0x3A;

const OFF_CMD_SEQ: usize = 0x40;
const OFF_OPCODE: usize = 0x42;
const OFF_SLOT: usize = 0x44;
const OFF_W0_FLAGS: usize = 0x46;
const OFF_W1_SA_LO: usize = 0x48;
const OFF_W2_LSA: usize = 0x4A;
const OFF_W3_LEA: usize = 0x4C;
const OFF_W4_ENV1: usize = 0x4E;
const OFF_W5_ENV2: usize = 0x50;
const OFF_W6_TL: usize = 0x52;
const OFF_W8_PITCH: usize = 0x54;
const OFF_W11_MIX: usize = 0x56;
const OFF_PARAM0: usize = 0x58;
const OFF_W10_DSP: usize = 0x5A;

const OP_PLAY_VOICE: u16 = 1;
const OP_STOP_VOICE: u16 = 2;
const OP_STOP_ALL: u16 = 3;
const OP_SET_MASTER_VOL: u16 = 4;
const OP_SET_PITCH: u16 = 5;
const OP_SET_MIX: u16 = 6;
const OP_SET_DSP_PRESET: u16 = 7;
const OP_SET_VOICE_DSP: u16 = 8;
const OP_SET_CDDA_VOL: u16 = 9;

const BOOT_SETTLE_LOOPS: u32 = 60_000;
const BOOT_TIMEOUT_LOOPS: u32 = 2_000_000;
const CMD_TIMEOUT_LOOPS: u32 = 1_000_000;
const MAILBOX_CLEAR_WORDS: usize = 64;

/// 12-semitone `FNS` lookup anchored at `F4` (MIDI note 65, `OCT = 0`, 128-sample period).
const FNS_TABLE_128: [u16; 12] = [14, 76, 141, 210, 284, 362, 444, 531, 624, 722, 825, 935];

/// Built-in procedural 16-bit PCM waveforms.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Waveform {
    Sine,
    Square,
    Triangle,
    Sawtooth,
}

/// Built-in SCSP hardware DSP effect presets executed by the M68EC000 microprogram.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum DspPreset {
    Off = 0,
    StereoEcho = 1,
    HallReverb = 2,
    RoomSlapback = 3,
}

/// Handle referencing a PCM waveform uploaded to SCSP Sound RAM.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WaveBank {
    pub ram_offset: u32,
    pub loop_samples: u16,
    pub is_8bit: bool,
}

/// Configuration for triggering a polyphonic voice via the M68EC000 driver.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VoiceConfig {
    pub bank: WaveBank,
    pub pitch_word: u16,
    pub attenuation: u8,
    pub direct_level: u8,
    pub pan: i8,
    pub ar: u8,
    pub d1r: u8,
    pub d2r: u8,
    pub rr: u8,
    pub krs: u8,
    pub dl: u8,
    pub looped: bool,
    pub dsp_channel: u8,
    pub dsp_send_level: u8,
}

impl VoiceConfig {
    /// Creates a forward-looped voice configuration with fast attack and full direct send.
    pub const fn for_wave(bank: WaveBank, pitch_word: u16) -> Self {
        Self {
            bank,
            pitch_word,
            attenuation: 0x00,
            direct_level: 7,
            pan: 0,
            ar: 31,
            d1r: 0,
            d2r: 0,
            rr: 31,
            krs: 15,
            dl: 0,
            looped: true,
            dsp_channel: 0,
            dsp_send_level: 0,
        }
    }

    /// Sets stereo pan in `-15..=15` (`-15` full left, `0` center, `+15` full right).
    pub const fn with_pan(mut self, pan: i8) -> Self {
        self.pan = pan;
        self
    }

    /// Sets envelope total-level attenuation (`0` loudest .. `255` silent).
    pub const fn with_attenuation(mut self, tl: u8) -> Self {
        self.attenuation = tl;
        self
    }

    /// Sets direct send level (`0..=7`).
    pub const fn with_level(mut self, level: u8) -> Self {
        self.direct_level = if level > 7 { 7 } else { level };
        self
    }

    /// Sets ADSR rates (`0..=31`).
    pub const fn with_envelope(mut self, ar: u8, d1r: u8, d2r: u8, rr: u8) -> Self {
        self.ar = ar & 0x1F;
        self.d1r = d1r & 0x1F;
        self.d2r = d2r & 0x1F;
        self.rr = rr & 0x1F;
        self
    }

    /// Enables or disables forward looping.
    pub const fn with_looped(mut self, looped: bool) -> Self {
        self.looped = looped;
        self
    }

    /// Routes this voice to SCSP DSP input mixer `channel` (`0..=15`) at `level` (`0..=7`).
    pub const fn with_dsp_send(mut self, channel: u8, level: u8) -> Self {
        self.dsp_channel = channel & 0x0F;
        self.dsp_send_level = if level > 7 { 7 } else { level };
        self
    }

    const fn word0_flags(&self) -> u16 {
        let lp = if self.looped { 0x0020 } else { 0x0000 };
        let pcm8 = if self.bank.is_8bit { 0x0010 } else { 0x0000 };
        lp | pcm8 | (((self.bank.ram_offset >> 16) as u16) & 0x000F)
    }

    const fn word10_dsp(&self) -> u16 {
        (((self.dsp_channel as u16) & 0x0F) << 3) | ((self.dsp_send_level as u16) & 0x07)
    }

    const fn word4_env1(&self) -> u16 {
        (((self.d2r as u16) & 0x1F) << 11)
            | (((self.d1r as u16) & 0x1F) << 6)
            | ((self.ar as u16) & 0x1F)
    }

    const fn word5_env2(&self) -> u16 {
        (((self.krs as u16) & 0x0F) << 10)
            | (((self.dl as u16) & 0x1F) << 5)
            | ((self.rr as u16) & 0x1F)
    }
}

/// Snapshot of live telemetry published by the M68EC000 driver in Sound RAM.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Telemetry {
    pub magic: u32,
    pub version: u16,
    pub heartbeat: u32,
    pub timer_ticks: u32,
    pub cmds_handled: u16,
    pub active_mask: u16,
    pub master_vol: u8,
    pub last_opcode: u16,
    pub slot_ca: [u8; MONITORED_SLOTS],
    pub dsp_preset: u8,
    pub dsp_wet_level: u8,
    pub efreg_peak_l: u16,
    pub efreg_peak_r: u16,
    pub dsp_ring_activity: u16,
    pub eg_active_mask: u32,
    pub slot0_mon: u16,
}

/// Error returned when booting or issuing mailbox commands to the M68EC000 driver.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DriverError {
    BootTimeout,
    CommandTimeout,
    InvalidSlot,
}

/// Converts a MIDI note number to an SCSP `OCT | FNS` pitch word for 128-sample waveforms.
pub const fn note_pitch_128(midi_note: u8) -> u16 {
    let diff = (midi_note as i32) - 65; // Anchored at F4 (MIDI 65, OCT = 0)
    let raw_oct = diff.div_euclid(12);
    let oct = if raw_oct < -8 {
        -8
    } else if raw_oct > 7 {
        7
    } else {
        raw_oct
    };
    let idx = diff.rem_euclid(12) as usize;
    let fns = FNS_TABLE_128[idx];
    (((oct as i16) as u16 & 0x0F) << 11) | fns
}

/// Encodes signed pan (`-15..=15`) into SCSP `DIPAN` format.
pub const fn encode_pan(pan: i8) -> u8 {
    let clamped = if pan < -15 {
        -15
    } else if pan > 15 {
        15
    } else {
        pan
    };
    if clamped == 0 {
        0x00
    } else if clamped > 0 {
        clamped as u8
    } else {
        0x10 | ((-clamped) as u8)
    }
}

/// Packs SCSP slot word 11 (`DISDL[15:13] | DIPAN[12:8]`).
#[inline]
const fn encode_mix(direct_level: u8, pan: i8) -> u16 {
    let dl = (if direct_level > 7 { 7 } else { direct_level }) as u16;
    let dp = encode_pan(pan) as u16;
    (dl << 13) | ((dp & 0x1F) << 8)
}

/// Uploads a 16,385-sample (16,384 + 1 loop guard sample) 16-bit signed procedural waveform
/// directly into SCSP Sound RAM.
pub fn upload_waveform(ram_offset: u32, waveform: Waveform) -> WaveBank {
    let start = (ram_offset as usize) & !1;
    let total_bytes = (TONE_LOOP_SAMPLES + 1) * 2;
    assert!(start + total_bytes <= SOUND_RAM_SIZE, "waveform exceeds Sound RAM");

    for n in 0..=TONE_LOOP_SAMPLES {
        let p = (n & 127) as i32;
        let sample: i16 = match waveform {
            Waveform::Sine => SINE_LUT_128[p as usize],
            Waveform::Square => {
                if p < 64 {
                    12_000
                } else {
                    -12_000
                }
            }
            Waveform::Triangle => {
                if p < 32 {
                    (p * 500) as i16
                } else if p < 96 {
                    (16_000 - (p - 32) * 500) as i16
                } else {
                    (-16_000 + (p - 96) * 500) as i16
                }
            }
            Waveform::Sawtooth => ((p * 250) - 16_000) as i16,
        };
        unsafe { write_volatile((SOUND_RAM_BASE + start + n * 2) as *mut u16, sample as u16) };
    }

    WaveBank {
        ram_offset: start as u32,
        loop_samples: TONE_LOOP_SAMPLES as u16,
        is_8bit: false,
    }
}

/// Uploads raw signed 8-bit mono PCM samples (`1..=65534` bytes) into SCSP Sound RAM
/// below [`DSP_RING_BASE`] (`0x070000`), appending a silent 16-bit guard word for
/// glitch-free one-shot/looped termination. Returns `(WaveBank, pitch_word)`.
pub fn upload_pcm8_signed(
    ram_offset: u32,
    sample_rate: u32,
    pcm_s8: &[u8],
) -> Result<(WaveBank, u16), crate::scsp::stream::StreamError> {
    if pcm_s8.is_empty() || pcm_s8.len() > 65_534 {
        return Err(crate::scsp::stream::StreamError::InvalidRingSize);
    }
    let start = (ram_offset as usize) & !1;
    let padded_bytes = ((pcm_s8.len() + 1) & !1) + 2;
    if start
        .checked_add(padded_bytes)
        .map_or(true, |end| end > DSP_RING_BASE as usize)
    {
        return Err(crate::scsp::stream::StreamError::OutOfSoundRam);
    }

    let mut dst = SOUND_RAM_BASE + start;
    let mut i = 0usize;
    while i < pcm_s8.len() {
        let b0 = pcm_s8[i];
        let b1 = if i + 1 < pcm_s8.len() {
            pcm_s8[i + 1]
        } else {
            0x00
        };
        let word = ((b0 as u16) << 8) | (b1 as u16);
        unsafe { write_volatile(dst as *mut u16, word) };
        dst += 2;
        i += 2;
    }
    // Silent 16-bit guard word at LEA for clean one-shot / loop termination.
    unsafe { write_volatile(dst as *mut u16, 0x0000) };

    let pitch = crate::fs::wav::sample_rate_to_pitch(sample_rate);
    Ok((
        WaveBank {
            ram_offset: start as u32,
            loop_samples: pcm_s8.len() as u16,
            is_8bit: true,
        },
        pitch,
    ))
}

#[inline(always)]
fn read_mb_u16(offset: usize) -> u16 {
    scsp::ram_read_u16(MAILBOX_BASE + offset)
}

#[inline(always)]
fn write_mb_u16(offset: usize, value: u16) {
    let addr = SOUND_RAM_BASE + MAILBOX_BASE + (offset & !1);
    unsafe { write_volatile(addr as *mut u16, value) };
}

fn read_mb_u32(offset: usize) -> u32 {
    for _ in 0..8 {
        let hi1 = read_mb_u16(offset);
        let lo = read_mb_u16(offset + 2);
        let hi2 = read_mb_u16(offset);
        if hi1 == hi2 {
            return ((hi1 as u32) << 16) | (lo as u32);
        }
    }
    let hi = read_mb_u16(offset);
    let lo = read_mb_u16(offset + 2);
    ((hi as u32) << 16) | (lo as u32)
}

/// Handle to a booted Motorola 68EC000 SCSP polyphonic sound driver.
pub struct SoundDriver {
    next_seq: u16,
}

impl SoundDriver {
    /// Halts the sound CPU, configures `MEM4MB = 1`, uploads [`DRIVER_BINARY`] to Sound RAM
    /// `0x000000`, restarts the 68EC000 (`SMPC SNDON`), and waits for [`DRIVER_MAGIC`].
    pub fn boot() -> Result<Self, DriverError> {
        scsp::stop_sound_cpu();
        for _ in 0..BOOT_SETTLE_LOOPS {
            intc::nop();
        }

        // Enable 4 Mbit (512 KiB) Sound DRAM before uploading code/waveforms above 128 KiB.
        scsp::set_mvol(true, false, 15);

        for i in 0..MAILBOX_CLEAR_WORDS {
            write_mb_u16(i * 2, 0x0000);
        }

        scsp::ram_write_bytes(0, DRIVER_BINARY);
        scsp::start_sound_cpu();

        for _ in 0..BOOT_TIMEOUT_LOOPS {
            if read_mb_u32(OFF_MAGIC) == DRIVER_MAGIC {
                return Ok(Self { next_seq: 0 });
            }
            intc::nop();
        }

        Err(DriverError::BootTimeout)
    }

    fn dispatch(&mut self, opcode: u16) -> Result<(), DriverError> {
        let mut seq = self.next_seq.wrapping_add(1);
        if seq == 0 {
            seq = 1;
        }
        write_mb_u16(OFF_OPCODE, opcode);
        write_mb_u16(OFF_CMD_SEQ, seq);

        for _ in 0..CMD_TIMEOUT_LOOPS {
            if read_mb_u16(OFF_ACK_SEQ) == seq {
                self.next_seq = seq;
                return Ok(());
            }
            intc::nop();
        }

        Err(DriverError::CommandTimeout)
    }

    /// Triggers or retriggers a voice on SCSP `slot` (`0..32`).
    pub fn play_voice(&mut self, slot: u8, cfg: &VoiceConfig) -> Result<(), DriverError> {
        if slot >= scsp::SLOT_COUNT {
            return Err(DriverError::InvalidSlot);
        }
        write_mb_u16(OFF_SLOT, slot as u16);
        write_mb_u16(OFF_W0_FLAGS, cfg.word0_flags());
        write_mb_u16(OFF_W1_SA_LO, (cfg.bank.ram_offset & 0xFFFF) as u16);
        write_mb_u16(OFF_W2_LSA, 0x0000);
        write_mb_u16(OFF_W3_LEA, cfg.bank.loop_samples);
        write_mb_u16(OFF_W4_ENV1, cfg.word4_env1());
        write_mb_u16(OFF_W5_ENV2, cfg.word5_env2());
        write_mb_u16(OFF_W6_TL, cfg.attenuation as u16);
        write_mb_u16(OFF_W8_PITCH, cfg.pitch_word);
        write_mb_u16(OFF_W10_DSP, cfg.word10_dsp());
        write_mb_u16(OFF_W11_MIX, encode_mix(cfg.direct_level, cfg.pan));
        self.dispatch(OP_PLAY_VOICE)
    }

    /// Keys off a single SCSP `slot` (`0..32`).
    pub fn stop_voice(&mut self, slot: u8) -> Result<(), DriverError> {
        if slot >= scsp::SLOT_COUNT {
            return Err(DriverError::InvalidSlot);
        }
        write_mb_u16(OFF_SLOT, slot as u16);
        self.dispatch(OP_STOP_VOICE)
    }

    /// Keys off all 32 SCSP slots simultaneously.
    pub fn stop_all(&mut self) -> Result<(), DriverError> {
        self.dispatch(OP_STOP_ALL)
    }

    /// Sets the SCSP master volume (`0..=15`) while preserving `MEM4MB = 1`.
    pub fn set_master_volume(&mut self, vol: u8) -> Result<(), DriverError> {
        write_mb_u16(OFF_PARAM0, (vol.min(15)) as u16);
        self.dispatch(OP_SET_MASTER_VOL)
    }

    /// Updates the pitch register (`OCT | FNS`) of a playing voice without retriggering.
    pub fn set_voice_pitch(&mut self, slot: u8, pitch_word: u16) -> Result<(), DriverError> {
        if slot >= scsp::SLOT_COUNT {
            return Err(DriverError::InvalidSlot);
        }
        write_mb_u16(OFF_SLOT, slot as u16);
        write_mb_u16(OFF_W8_PITCH, pitch_word);
        self.dispatch(OP_SET_PITCH)
    }

    /// Updates attenuation (`TL`), direct send level (`0..=7`), and stereo pan (`-15..=15`).
    pub fn set_voice_mix(
        &mut self,
        slot: u8,
        attenuation: u8,
        direct_level: u8,
        pan: i8,
    ) -> Result<(), DriverError> {
        if slot >= scsp::SLOT_COUNT {
            return Err(DriverError::InvalidSlot);
        }
        write_mb_u16(OFF_SLOT, slot as u16);
        write_mb_u16(OFF_W6_TL, attenuation as u16);
        write_mb_u16(OFF_W11_MIX, encode_mix(direct_level, pan));
        self.dispatch(OP_SET_MIX)
    }

    /// Selects the active SCSP hardware DSP preset and stereo wet return level (`0..=7`).
    pub fn set_dsp_preset(
        &mut self,
        preset: DspPreset,
        wet_level: u8,
    ) -> Result<(), DriverError> {
        write_mb_u16(OFF_PARAM0, preset as u16);
        write_mb_u16(OFF_SLOT, wet_level.min(7) as u16);
        self.dispatch(OP_SET_DSP_PRESET)
    }

    /// Updates a playing slot's SCSP DSP send routing (`ISEL`, `IMXL`) without retriggering.
    pub fn set_voice_dsp_send(
        &mut self,
        slot: u8,
        channel: u8,
        send_level: u8,
    ) -> Result<(), DriverError> {
        if slot >= scsp::SLOT_COUNT {
            return Err(DriverError::InvalidSlot);
        }
        let w10 = (((channel as u16) & 0x0F) << 3) | ((send_level.min(7) as u16) & 0x07);
        write_mb_u16(OFF_SLOT, slot as u16);
        write_mb_u16(OFF_W10_DSP, w10);
        self.dispatch(OP_SET_VOICE_DSP)
    }

    /// Configures CD-DA external audio mixing on SCSP slots 16 (L) and 17 (R) via the 68EC000.
    pub fn set_cdda_volume(
        &mut self,
        left_vol: u8,
        right_vol: u8,
        left_pan: u8,
        right_pan: u8,
    ) -> Result<(), DriverError> {
        let lv = left_vol.min(7) as u16;
        let rv = right_vol.min(7) as u16;
        let lp = (left_pan as u16) & 0x1F;
        let rp = (right_pan as u16) & 0x1F;
        let left_word = (lv << 13) | (lp << 8) | (lv << 5) | lp;
        let right_word = (rv << 13) | (rp << 8) | (rv << 5) | rp;
        write_mb_u16(OFF_W11_MIX, left_word);
        write_mb_u16(OFF_PARAM0, right_word);
        self.dispatch(OP_SET_CDDA_VOL)
    }

    /// Reads the latest published 4-bit call address (`CA`) for monitored slot `0..8`.
    #[inline]
    pub fn slot_ca(&self, slot: u8) -> u8 {
        if (slot as usize) < MONITORED_SLOTS {
            (read_mb_u16(OFF_SLOT_CA + (slot as usize) * 2) & 0x0F) as u8
        } else {
            0
        }
    }

    /// Reads a snapshot of live M68EC000 telemetry and per-slot `CA` values from Sound RAM.
    pub fn telemetry(&self) -> Telemetry {
        let mut slot_ca = [0u8; MONITORED_SLOTS];
        for (i, dst) in slot_ca.iter_mut().enumerate() {
            *dst = (read_mb_u16(OFF_SLOT_CA + i * 2) & 0x0F) as u8;
        }
        Telemetry {
            magic: read_mb_u32(OFF_MAGIC),
            version: read_mb_u16(OFF_DRIVER_VER),
            heartbeat: read_mb_u32(OFF_HEARTBEAT),
            timer_ticks: read_mb_u32(OFF_TIMER_TICKS),
            cmds_handled: read_mb_u16(OFF_CMDS_HANDLED),
            active_mask: read_mb_u16(OFF_ACTIVE_MASK),
            master_vol: (read_mb_u16(OFF_MASTER_VOL) & 0x0F) as u8,
            last_opcode: read_mb_u16(OFF_LAST_OPCODE),
            slot_ca,
            dsp_preset: (read_mb_u16(OFF_DSP_PRESET) & 0x03) as u8,
            dsp_wet_level: (read_mb_u16(OFF_DSP_WET_LVL) & 0x07) as u8,
            efreg_peak_l: read_mb_u16(OFF_EFREG_PEAK_L),
            efreg_peak_r: read_mb_u16(OFF_EFREG_PEAK_R),
            dsp_ring_activity: read_mb_u16(OFF_DSP_RING_NZ),
            eg_active_mask: ((read_mb_u16(OFF_EG_ACTIVE_HI) as u32) << 16)
                | (read_mb_u16(OFF_EG_ACTIVE_LO) as u32),
            slot0_mon: read_mb_u16(OFF_SLOT0_RAW_MON),
        }
    }
}
