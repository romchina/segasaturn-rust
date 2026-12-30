//! SH-2 CPU exception vectors, register frame capture, and default crash screen.

use crate::cpu::{intc, ubc};
use crate::dbgio;
use crate::gamemath::Rgb1555;
use crate::vdp2;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};

unsafe extern "C" {
    fn yaul_exc_illegal();
    fn yaul_exc_slot_illegal();
    fn yaul_exc_cpu_addr();
    fn yaul_exc_dma_addr();
    fn yaul_exc_nmi();
    fn yaul_exc_ubc();
}

/// SH-2 (SH7604) hardware exception vectors supported by this module.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ExceptionKind {
    IllegalInstruction = 4,
    SlotIllegalInstruction = 6,
    CpuAddressError = 9,
    DmaAddressError = 10,
    Nmi = 11,
    UserBreak = 12,
}

impl ExceptionKind {
    pub const fn from_vector(vec: u32) -> Option<Self> {
        match vec {
            4 => Some(Self::IllegalInstruction),
            6 => Some(Self::SlotIllegalInstruction),
            9 => Some(Self::CpuAddressError),
            10 => Some(Self::DmaAddressError),
            11 => Some(Self::Nmi),
            12 => Some(Self::UserBreak),
            _ => None,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::IllegalInstruction => 0,
            Self::SlotIllegalInstruction => 1,
            Self::CpuAddressError => 2,
            Self::DmaAddressError => 3,
            Self::Nmi => 4,
            Self::UserBreak => 5,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::IllegalInstruction => "ILLEGAL",
            Self::SlotIllegalInstruction => "SLOT ILLEGAL",
            Self::CpuAddressError => "CPU ADDR ERR",
            Self::DmaAddressError => "DMA ADDR ERR",
            Self::Nmi => "NMI",
            Self::UserBreak => "USER BREAK",
        }
    }

    pub const fn is_fatal(self) -> bool {
        matches!(
            self,
            Self::IllegalInstruction
                | Self::SlotIllegalInstruction
                | Self::CpuAddressError
                | Self::DmaAddressError
        )
    }
}

/// Full SH-2 register context pushed by `_yaul_exc_*` trampolines in `asm/sh2.S`.
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct ExceptionFrame {
    pub r: [u32; 15],
    pub r15: u32,
    pub pr: u32,
    pub gbr: u32,
    pub mach: u32,
    pub macl: u32,
    pub kind: u32,
    pub pc: u32,
    pub sr: u32,
}

const _: () = assert!(core::mem::size_of::<ExceptionFrame>() == 92);

static mut EXCEPTION_HANDLERS: [Option<fn(ExceptionKind, &mut ExceptionFrame)>; 6] = [None; 6];
static mut EXCEPTION_COUNTS: [u32; 6] = [0; 6];

/// Installs all default SH-2 exception trampolines on the Master SH-2 vector table.
///
/// Fatal exceptions display a red diagnostic crash screen and halt; `Nmi` and `UserBreak`
/// increment their counters and resume cleanly.
pub fn install_defaults() {
    intc::without_interrupts(|| {
        intc::ihr_set(
            ExceptionKind::IllegalInstruction as u32,
            yaul_exc_illegal as *const () as usize,
        );
        intc::ihr_set(
            ExceptionKind::SlotIllegalInstruction as u32,
            yaul_exc_slot_illegal as *const () as usize,
        );
        intc::ihr_set(
            ExceptionKind::CpuAddressError as u32,
            yaul_exc_cpu_addr as *const () as usize,
        );
        intc::ihr_set(
            ExceptionKind::DmaAddressError as u32,
            yaul_exc_dma_addr as *const () as usize,
        );
        intc::ihr_set(ExceptionKind::Nmi as u32, yaul_exc_nmi as *const () as usize);
        intc::ihr_set(
            ExceptionKind::UserBreak as u32,
            yaul_exc_ubc as *const () as usize,
        );
    });
}

/// Registers (or clears when `None`) a custom handler callback for `kind`.
///
/// Ensure [`install_defaults`] has been called so the assembly trampoline is active.
pub fn set_handler(kind: ExceptionKind, handler: Option<fn(ExceptionKind, &mut ExceptionFrame)>) {
    let idx = kind.index();
    intc::without_interrupts(|| unsafe {
        write_volatile(&raw mut EXCEPTION_HANDLERS[idx], handler);
    });
}

/// Returns how many times `kind` has fired since boot.
#[inline]
pub fn exception_count(kind: ExceptionKind) -> u32 {
    unsafe { read_volatile(&raw const EXCEPTION_COUNTS[kind.index()]) }
}

fn default_fatal_halt(kind: ExceptionKind, frame: &ExceptionFrame, count: u32) -> ! {
    intc::mask_set(15);
    vdp2::set_solid_back_screen(Rgb1555::RED);
    dbgio::with_console(|con| {
        con.set_rgb_mode();
        con.set_color(Rgb1555::WHITE, Some(Rgb1555::RED));
        con.clear();
        let _ = writeln!(con, "FATAL EXCEPTION: {} (VEC {})", kind.name(), kind as u32);
        let _ = writeln!(con, "PC:{:08X} SR:{:08X} PR:{:08X}", frame.pc, frame.sr, frame.pr);
        let _ = writeln!(con, "SP:{:08X} GBR:{:08X}", frame.r15, frame.gbr);
        let _ = writeln!(con, "MACH:{:08X} MACL:{:08X}", frame.mach, frame.macl);
        for row in 0..5 {
            let i = row * 3;
            let _ = writeln!(
                con,
                "R{:02}:{:08X} R{:02}:{:08X} R{:02}:{:08X}",
                i,
                frame.r[i],
                i + 1,
                frame.r[i + 1],
                i + 2,
                frame.r[i + 2]
            );
        }
        let _ = writeln!(con, "COUNT: {}", count);
    });
    loop {
        intc::nop();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_exception_dispatch(kind_raw: u32, frame: *mut ExceptionFrame) {
    let frame_ref = unsafe { &mut *frame };
    let Some(kind) = ExceptionKind::from_vector(kind_raw) else {
        intc::mask_set(15);
        vdp2::set_solid_back_screen(Rgb1555::RED);
        loop {
            intc::nop();
        }
    };

    let idx = kind.index();
    let count = unsafe {
        let next = read_volatile(&raw const EXCEPTION_COUNTS[idx]).wrapping_add(1);
        write_volatile(&raw mut EXCEPTION_COUNTS[idx], next);
        next
    };

    let handler = unsafe { read_volatile(&raw const EXCEPTION_HANDLERS[idx]) };
    if let Some(f) = handler {
        f(kind, frame_ref);
        return;
    }

    if kind == ExceptionKind::UserBreak {
        ubc::clear_flags();
        return;
    }
    if kind == ExceptionKind::Nmi {
        return;
    }

    default_fatal_halt(kind, frame_ref, count);
}
