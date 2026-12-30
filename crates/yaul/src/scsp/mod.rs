//! Sega Saturn SCSP sound hardware (`0x25A0_0000` Sound RAM / `0x25B0_0000` registers).

pub mod m68k;
pub mod stream;

use crate::cpu::intc;
use crate::smpc::{self, SmcCommand};
use core::ptr::{read_volatile, write_volatile};

pub const SOUND_RAM_BASE: usize = 0x25A0_0000;
pub const SOUND_RAM_SIZE: usize = 0x0008_0000;
pub const SCSP_REG_BASE: usize = 0x25B0_0000;
pub const SLOT_COUNT: u8 = 32;
pub const SLOT_WORD_COUNT: u8 = 12;

const OFF_MVOL: usize = 0x0400;
const OFF_RBL_RBP: usize = 0x0402;
const OFF_MSLC_CA: usize = 0x0408;
const OFF_SCIEB: usize = 0x041E;
const OFF_SCIPD: usize = 0x0420;
const OFF_SCIRE: usize = 0x0422;
const OFF_MCIEB: usize = 0x042A;
const OFF_MCIPD: usize = 0x042C;
const OFF_MCIRE: usize = 0x042E;

const SOUND_CPU_HALT_SETTLE_LOOPS: u32 = 500_000;
pub(crate) const TONE_LOOP_SAMPLES: usize = 16_384;

/// 128-sample signed 16-bit sine wave (`round(16000 * sin(2*pi*n/128))`).
pub(crate) const SINE_LUT_128: [i16; 128] = [
    0, 785, 1568, 2348, 3121, 3888, 4645, 5390, 6123, 6841, 7542, 8226, 8889, 9531, 10150, 10745,
    11314, 11855, 12368, 12851, 13304, 13724, 14111, 14464, 14782, 15065, 15311, 15521, 15693,
    15827, 15923, 15981, 16000, 15981, 15923, 15827, 15693, 15521, 15311, 15065, 14782, 14464,
    14111, 13724, 13304, 12851, 12368, 11855, 11314, 10745, 10150, 9531, 8889, 8226, 7542, 6841,
    6123, 5390, 4645, 3888, 3121, 2348, 1568, 785, 0, -785, -1568, -2348, -3121, -3888, -4645,
    -5390, -6123, -6841, -7542, -8226, -8889, -9531, -10150, -10745, -11314, -11855, -12368,
    -12851, -13304, -13724, -14111, -14464, -14782, -15065, -15311, -15521, -15693, -15827,
    -15923, -15981, -16000, -15981, -15923, -15827, -15693, -15521, -15311, -15065, -14782,
    -14464, -14111, -13724, -13304, -12851, -12368, -11855, -11314, -10745, -10150, -9531, -8889,
    -8226, -7542, -6841, -6123, -5390, -4645, -3888, -3121, -2348, -1568, -785,
];

#[inline(always)]
fn reg_read(offset: usize) -> u16 {
    unsafe { read_volatile((SCSP_REG_BASE + offset) as *const u16) }
}

#[inline(always)]
fn reg_write(offset: usize, val: u16) {
    unsafe { write_volatile((SCSP_REG_BASE + offset) as *mut u16, val) };
}

#[inline(always)]
fn slot_offset(slot: u8, word: u8) -> usize {
    ((slot as usize) * 0x20) + ((word as usize) * 2)
}

fn settle_sound_cpu() {
    for _ in 0..SOUND_CPU_HALT_SETTLE_LOOPS {
        intc::nop();
    }
}

/// Halts the 68EC000 sound CPU via SMPC, clears SCSP interrupts, keys off all 32 slots,
/// and enables 4 Mbit (512 KiB) sound DRAM with master volume 15.
pub fn init() {
    stop_sound_cpu();
    settle_sound_cpu();

    reg_write(OFF_SCIEB, 0x0000);
    reg_write(OFF_MCIEB, 0x0000);
    reg_write(OFF_SCIRE, 0x07FF);
    reg_write(OFF_MCIRE, 0x07FF);

    for slot in 0..SLOT_COUNT {
        slot_word_set(slot, 0, 0x0000);
    }
    kyonex();

    set_mvol(true, false, 15);
}

/// Halts the M68K sound CPU (`SMPC SNDOFF`).
#[inline]
pub fn stop_sound_cpu() {
    let _ = smpc::smc_call(SmcCommand::SoundOff);
}

/// Starts the M68K sound CPU (`SMPC SNDON`).
#[inline]
pub fn start_sound_cpu() {
    let _ = smpc::smc_call(SmcCommand::SoundOn);
}

/// Writes the SCSP master volume register (`0x400`).
#[inline]
pub fn set_mvol(mem4mb: bool, dac18b: bool, mvol: u8) {
    let val = (if mem4mb { 0x0200 } else { 0 })
        | (if dac18b { 0x0100 } else { 0 })
        | ((mvol as u16) & 0x0F);
    reg_write(OFF_MVOL, val);
}

/// Convenience helper setting `MEM4MB = 1`, `DAC18B = 0`, and master volume `0..=15`.
#[inline]
pub fn set_master_volume(vol: u8) {
    set_mvol(true, false, vol.min(15));
}

/// Configures CD-DA external audio mixing on SCSP slots 16 (Left) and 17 (Right).
///
/// Writes word 11 (`0x16`) for both slots with identical volume (`0..=7`) and pan
/// (`0..=31`; `0x00`/`0x10` = center, `0x0F` = hard left, `0x1F` = hard right) in both:
/// - `DISDL` (bits `15:13`) / `DIPAN` (bits `12:8`)
/// - `EFSDL` (bits `7:5`) / `EFPAN` (bits `4:0`) — read by hardware for `EXTS[0..1]` CD-DA inputs
#[inline]
pub fn set_cdda_volume(left_vol: u8, right_vol: u8, left_pan: u8, right_pan: u8) {
    let lv = left_vol.min(7) as u16;
    let rv = right_vol.min(7) as u16;
    let lp = (left_pan as u16) & 0x1F;
    let rp = (right_pan as u16) & 0x1F;
    let left_word = (lv << 13) | (lp << 8) | (lv << 5) | lp;
    let right_word = (rv << 13) | (rp << 8) | (rv << 5) | rp;
    slot_word_set(16, 11, left_word);
    slot_word_set(17, 11, right_word);
}

/// Configures the SCSP DSP ring buffer (`0x402`).
#[inline]
pub fn set_rbl_rbp(rbl: u8, rbp: u32) {
    let val = (((rbl as u16) & 0x03) << 7) | (((rbp >> 13) as u16) & 0x7F);
    reg_write(OFF_RBL_RBP, val);
}

#[inline]
pub fn scipd() -> u16 {
    reg_read(OFF_SCIPD) & 0x07FF
}

#[inline]
pub fn mcipd() -> u16 {
    reg_read(OFF_MCIPD) & 0x07FF
}

/// Reads a 16-bit register word (`0..12`) from slot `0..32`.
#[inline]
pub fn slot_word_get(slot: u8, word: u8) -> u16 {
    if slot >= SLOT_COUNT || word >= SLOT_WORD_COUNT {
        return 0;
    }
    reg_read(slot_offset(slot, word))
}

/// Writes a 16-bit register word (`0..12`) for slot `0..32`.
///
/// For word 0, bits `15:12` (including `KYONEX`) are masked off so key-on execution only
/// occurs via [`kyonex`].
#[inline]
pub fn slot_word_set(slot: u8, word: u8, mut value: u16) {
    if slot >= SLOT_COUNT || word >= SLOT_WORD_COUNT {
        return;
    }
    if word == 0 {
        value &= 0x0FFF;
    }
    reg_write(slot_offset(slot, word), value);
}

/// Sets the `KYONB` flag (bit 11 of word 0) for `slot` without triggering `KYONEX`.
#[inline]
pub fn slot_kyonb_set(slot: u8, on: bool) {
    if slot >= SLOT_COUNT {
        return;
    }
    let off = slot_offset(slot, 0);
    let w0 = reg_read(off);
    let next = (w0 & 0x07FF) | (if on { 0x0800 } else { 0x0000 });
    reg_write(off, next);
}

/// Executes pending `KYONB` key-on/key-off changes across all 32 slots (`KYONEX`).
#[inline]
pub fn kyonex() {
    let off = slot_offset(0, 0);
    let w0 = reg_read(off);
    reg_write(off, (w0 & 0x0FFF) | 0x1000);
}

/// Selects `slot` on `MSLC` and returns its current 4-bit call address (`CA`, in 4K-sample steps).
#[inline]
pub fn slot_ca(slot: u8) -> u8 {
    reg_write(OFF_MSLC_CA, ((slot as u16) & 0x1F) << 11);
    ((reg_read(OFF_MSLC_CA) >> 7) & 0x0F) as u8
}

/// Writes 16-bit unsigned words into SCSP Sound RAM (`0x25A0_0000 + byte_offset`).
pub fn ram_write_u16(byte_offset: usize, data: &[u16]) {
    let mut off = byte_offset & !1;
    for &word in data {
        if off + 2 > SOUND_RAM_SIZE {
            break;
        }
        unsafe { write_volatile((SOUND_RAM_BASE + off) as *mut u16, word) };
        off += 2;
    }
}

/// Writes signed 16-bit PCM samples into SCSP Sound RAM (`0x25A0_0000 + byte_offset`).
pub fn ram_write_i16(byte_offset: usize, samples: &[i16]) {
    let mut off = byte_offset & !1;
    for &s in samples {
        if off + 2 > SOUND_RAM_SIZE {
            break;
        }
        unsafe { write_volatile((SOUND_RAM_BASE + off) as *mut u16, s as u16) };
        off += 2;
    }
}

/// Writes arbitrary bytes (such as an M68K sound driver binary) into SCSP Sound RAM using
/// 16-bit big-endian transfers.
pub fn ram_write_bytes(byte_offset: usize, data: &[u8]) {
    let mut off = byte_offset & !1;
    let mut i = 0usize;
    while i < data.len() && off + 2 <= SOUND_RAM_SIZE {
        let hi = data[i] as u16;
        let lo = if i + 1 < data.len() {
            data[i + 1] as u16
        } else {
            0
        };
        unsafe { write_volatile((SOUND_RAM_BASE + off) as *mut u16, (hi << 8) | lo) };
        off += 2;
        i += 2;
    }
}

/// Reads a 16-bit word from SCSP Sound RAM.
#[inline]
pub fn ram_read_u16(byte_offset: usize) -> u16 {
    let off = byte_offset & !1;
    if off + 2 > SOUND_RAM_SIZE {
        return 0;
    }
    unsafe { read_volatile((SOUND_RAM_BASE + off) as *const u16) }
}

/// Uploads a looped 16-bit signed sine waveform to `ram_offset` and starts playback on `slot`.
///
/// At `octave = 0`, `FNS = 284` produces a ~440.1 Hz tone (`octave` is clamped to `-2..=2`,
/// `volume` to `0..=15`).
pub fn play_sine_tone(slot: u8, ram_offset: u32, octave: i8, volume: u8) {
    if slot >= SLOT_COUNT {
        return;
    }
    let start = (ram_offset as usize) & !1;
    if start + (TONE_LOOP_SAMPLES + 1) * 2 > SOUND_RAM_SIZE {
        return;
    }

    // Write 16,384 samples plus 1 repeat sample at LEA for glitch-free forward looping.
    for n in 0..=TONE_LOOP_SAMPLES {
        let sample = SINE_LUT_128[n & 127] as u16;
        unsafe { write_volatile((SOUND_RAM_BASE + start + n * 2) as *mut u16, sample) };
    }

    let oct = (octave.clamp(-2, 2) as i16 & 0x0F) as u16;
    let sa_hi = ((start >> 16) & 0x0F) as u16;
    let sa_lo = (start & 0xFFFF) as u16;

    slot_word_set(slot, 1, sa_lo);
    slot_word_set(slot, 2, 0x0000); // LSA = 0
    slot_word_set(slot, 3, TONE_LOOP_SAMPLES as u16); // LEA = 16384
    slot_word_set(slot, 4, 0x001F); // AR = 31
    slot_word_set(slot, 5, 0x3C1F); // KRS = 15, RR = 31
    slot_word_set(slot, 6, 0x0000); // TL = 0
    slot_word_set(slot, 7, 0x0000);
    slot_word_set(slot, 8, (oct << 11) | 284); // 440.1 Hz at octave 0
    slot_word_set(slot, 9, 0x0000);
    slot_word_set(slot, 10, 0x0000);
    slot_word_set(slot, 11, 0xE000); // DISDL = 7, DIPAN = 0
    slot_word_set(slot, 0, 0x0020 | sa_hi); // LPCTL = 1 (forward loop), PCM8B = 0 (16-bit)

    set_master_volume(volume);
    slot_kyonb_set(slot, true);
    kyonex();
}

/// Keys off the specified SCSP slot.
pub fn stop_slot(slot: u8) {
    if slot >= SLOT_COUNT {
        return;
    }
    slot_kyonb_set(slot, false);
    kyonex();
}

/// Halts the sound CPU and copies an M68K sound driver binary to Sound RAM offset `0x000000`.
pub fn load_m68k_program(program: &[u8]) {
    stop_sound_cpu();
    settle_sound_cpu();
    ram_write_bytes(0, program);
}
