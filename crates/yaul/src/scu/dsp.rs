//! System Control Unit (SCU) DSP (`0x25FE_0080..0x25FE_008C`).

use crate::scu::ic::{self, Interrupt, Mask};
use core::ptr::{read_volatile, write_volatile};

const SCU_PPAF: usize = 0x25FE_0080;
const SCU_PPD: usize = 0x25FE_0084;
const SCU_PDA: usize = 0x25FE_0088;
const SCU_PDD: usize = 0x25FE_008C;

const PPAF_LOAD_ENABLE: u32 = 1 << 15;
const PPAF_EX: u32 = 1 << 16;
const PPAF_STEP: u32 = 1 << 17;
const PPAF_END: u32 = 1 << 18;
const PPAF_OVERFLOW: u32 = 1 << 19;
const PPAF_CARRY: u32 = 1 << 20;
const PPAF_ZERO: u32 = 1 << 21;
const PPAF_SIGN: u32 = 1 << 22;
const PPAF_DMA_BUSY: u32 = 1 << 23;

pub const PROGRAM_WORD_COUNT: usize = 256;
pub const RAM_PAGE_WORD_COUNT: usize = 64;

const WAIT_TIMEOUT_LOOPS: u32 = 1_000_000;

/// Verified SCU DSP program (`test1.dsp`) computing `RAM2[0] = RAM0[0] * RAM1[0]` and asserting `ENDI`.
pub const PROG_MUL_R0_R1_TO_R2: [u32; 13] = [
    0x0000_1C00,
    0x0002_1D00,
    0x0249_4000,
    0x0100_0000,
    0x1800_3209,
    0x0000_0000,
    0x0000_0000,
    0x0000_0000,
    0x0000_0000,
    0x0000_0000,
    0x0000_0000,
    0x0000_0000,
    0xF800_0000,
];

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RamPage {
    Page0 = 0,
    Page1 = 1,
    Page2 = 2,
    Page3 = 3,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Status {
    pub dma_busy: bool,
    pub sign: bool,
    pub zero: bool,
    pub carry: bool,
    pub overflow: bool,
    pub end: bool,
    pub executing: bool,
    pub pc: u8,
}

static mut OVERFLOW_BIT: bool = false;
static mut END_BIT: bool = true;
static mut END_CALLBACK: usize = 0;

#[inline(always)]
fn ppaf_write(val: u32) {
    unsafe { write_volatile(SCU_PPAF as *mut u32, val) };
}

#[inline(always)]
fn update_flags(ppaf: u32) {
    unsafe {
        if (ppaf & PPAF_OVERFLOW) != 0 {
            write_volatile(&raw mut OVERFLOW_BIT, true);
        }
        if (ppaf & PPAF_EX) == 0 || (ppaf & PPAF_END) != 0 {
            write_volatile(&raw mut END_BIT, true);
        }
    }
}

#[inline(always)]
fn ppaf_read() -> u32 {
    // Reading PPAF resets the hardware END flag, so latch sticky bits in software.
    let ppaf = unsafe { read_volatile(SCU_PPAF as *const u32) };
    update_flags(ppaf);
    ppaf
}

extern "C" fn dsp_end_isr() {
    let _ = ppaf_read();
    let cb = unsafe { read_volatile(&raw const END_CALLBACK) };
    if cb != 0 {
        let func: fn() = unsafe { core::mem::transmute(cb) };
        func();
    }
}

/// Initializes the SCU DSP, clears flags and program RAM, and registers the `DSP_END` ISR.
pub fn init() {
    program_clear();
    set_end_handler(None);
    ic::set_handler(Interrupt::DspEnd, Some(dsp_end_isr));
    unsafe {
        write_volatile(&raw mut OVERFLOW_BIT, false);
        write_volatile(&raw mut END_BIT, true);
    }
}

/// Installs (or clears when `None`) the callback invoked on `SCU DSP_END` interrupts.
pub fn set_end_handler(handler: Option<fn()>) {
    ic::mask(Mask::DSP_END);
    let ptr = match handler {
        Some(f) => f as usize,
        None => 0,
    };
    unsafe { write_volatile(&raw mut END_CALLBACK, ptr) };
    if handler.is_some() {
        ic::unmask(Mask::DSP_END);
    }
}

/// Resets `Z`/`S`/`C` ALU flags, fills program RAM with `END`, and resets PC to `0`.
pub fn program_clear() {
    const CLEAR_PROG: [u32; 5] = [
        0x0002_0000, // CLR A
        0x0000_1501, // MOV #$01, PL
        0x1000_0000, // ADD
        0xF000_0000, // END
        0x0000_0000, // NOP
    ];

    program_end_wait();
    program_load(&CLEAR_PROG);
    program_start();
    program_end_wait();

    program_pc_set(0);
    for _ in 0..PROGRAM_WORD_COUNT {
        unsafe { write_volatile(SCU_PPD as *mut u32, 0xF000_0000) };
    }
    program_pc_set(0);
}

/// Loads up to 256 microcode instruction words into DSP program RAM and resets PC to `0`.
pub fn program_load(program: &[u32]) {
    if program.is_empty() {
        return;
    }
    let count = program.len().min(PROGRAM_WORD_COUNT);
    ppaf_write(0);
    ppaf_write(PPAF_LOAD_ENABLE);
    for &inst in &program[..count] {
        unsafe { write_volatile(SCU_PPD as *mut u32, inst) };
    }
    program_pc_set(0);
}

/// Sets the SCU DSP program counter (`0..=255`).
pub fn program_pc_set(pc: u8) {
    ppaf_write(PPAF_LOAD_ENABLE | (pc as u32));
    unsafe {
        write_volatile(&raw mut OVERFLOW_BIT, false);
        write_volatile(&raw mut END_BIT, true);
    }
}

/// Starts SCU DSP execution from the current program counter.
pub fn program_start() {
    unsafe {
        write_volatile(&raw mut OVERFLOW_BIT, false);
        write_volatile(&raw mut END_BIT, false);
    }
    ppaf_write(PPAF_EX);
}

/// Stops SCU DSP execution.
pub fn program_stop() {
    ppaf_write(0);
}

/// Executes a single SCU DSP instruction and returns the PC before the step.
pub fn program_step() -> u8 {
    let mut ppaf = unsafe { read_volatile(SCU_PPAF as *const u32) };
    let pc = (ppaf & 0xFF) as u8;

    unsafe {
        write_volatile(&raw mut OVERFLOW_BIT, false);
        write_volatile(&raw mut END_BIT, false);
    }
    ppaf_write(PPAF_STEP);

    let mut spins = 0u32;
    while spins < WAIT_TIMEOUT_LOOPS {
        update_flags(ppaf);
        if unsafe { read_volatile(&raw const END_BIT) } || (ppaf & (PPAF_EX | PPAF_STEP)) == 0 {
            break;
        }
        ppaf = unsafe { read_volatile(SCU_PPAF as *const u32) };
        spins += 1;
    }

    pc
}

#[inline]
pub fn program_end() -> bool {
    let _ = ppaf_read();
    unsafe { read_volatile(&raw const END_BIT) }
}

pub fn program_end_wait() {
    let mut spins = 0u32;
    while !program_end() && spins < WAIT_TIMEOUT_LOOPS {
        spins += 1;
    }
}

#[inline]
pub fn dma_busy() -> bool {
    (ppaf_read() & PPAF_DMA_BUSY) != 0
}

pub fn dma_wait() {
    let mut spins = 0u32;
    while dma_busy() && spins < WAIT_TIMEOUT_LOOPS {
        spins += 1;
    }
}

/// Reads words from one of the 4 SCU DSP Data RAM pages (`0..64` words per page).
pub fn data_read(page: RamPage, offset: u8, dst: &mut [u32]) {
    if dst.is_empty() || (offset as usize) + dst.len() > RAM_PAGE_WORD_COUNT {
        return;
    }
    program_end_wait();
    program_pc_set(0);

    let addr = (((page as u32) & 0x03) << 6) | (offset as u32);
    unsafe { write_volatile(SCU_PDA as *mut u32, addr) };
    for slot in dst.iter_mut() {
        *slot = unsafe { read_volatile(SCU_PDD as *const u32) };
    }
}

/// Writes words to one of the 4 SCU DSP Data RAM pages (`0..64` words per page).
pub fn data_write(page: RamPage, offset: u8, src: &[u32]) {
    if src.is_empty() || (offset as usize) + src.len() > RAM_PAGE_WORD_COUNT {
        return;
    }
    program_end_wait();
    program_pc_set(0);

    let addr = (((page as u32) & 0x03) << 6) | (offset as u32);
    unsafe { write_volatile(SCU_PDA as *mut u32, addr) };
    for &word in src {
        unsafe { write_volatile(SCU_PDD as *mut u32, word) };
    }
}

/// Reads the current SCU DSP status flags and program counter.
pub fn status_get() -> Status {
    let ppaf = ppaf_read();
    let (ovf_latch, end_latch) = unsafe {
        (
            read_volatile(&raw const OVERFLOW_BIT),
            read_volatile(&raw const END_BIT),
        )
    };
    Status {
        dma_busy: (ppaf & PPAF_DMA_BUSY) != 0,
        sign: (ppaf & PPAF_SIGN) != 0,
        zero: (ppaf & PPAF_ZERO) != 0,
        carry: (ppaf & PPAF_CARRY) != 0,
        overflow: ((ppaf & PPAF_OVERFLOW) != 0) || ovf_latch,
        end: ((ppaf & PPAF_END) != 0) || end_latch,
        executing: (ppaf & PPAF_EX) != 0,
        pc: (ppaf & 0xFF) as u8,
    }
}
