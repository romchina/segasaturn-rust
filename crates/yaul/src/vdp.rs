//! Unified VDP1/VDP2 frame synchronization driven by SCU VBlank-IN/OUT interrupts.

use crate::scu::ic::{self, Interrupt, Mask};
use crate::{smpc, vdp1};
use core::ptr::{read_volatile, write_volatile};

static mut VBLANK_IN_COUNT: u32 = 0;

/// Installs SCU VBlank-IN and VBlank-OUT handlers and unmasks them.
pub fn init() {
    unsafe {
        write_volatile(&raw mut VBLANK_IN_COUNT, 0);
    }
    ic::set_handler(Interrupt::VBlankIn, Some(vblank_in_isr));
    ic::set_handler(Interrupt::VBlankOut, Some(vblank_out_isr));
    ic::unmask(Mask::VBLANK_IN.or(Mask::VBLANK_OUT));
}

extern "C" fn vblank_in_isr() {
    unsafe {
        let c = read_volatile(&raw const VBLANK_IN_COUNT);
        write_volatile(&raw mut VBLANK_IN_COUNT, c.wrapping_add(1));
    }
}

extern "C" fn vblank_out_isr() {
    smpc::intback_issue();
}

/// Returns the total number of SCU VBlank-IN interrupts serviced since `vdp::init()`.
#[inline(always)]
pub fn vblank_count() -> u32 {
    unsafe { read_volatile(&raw const VBLANK_IN_COUNT) }
}

/// Waits for a fresh SCU VBlank-IN edge, commits the optional VDP1 command list
/// via SCU DMA Level 0, starts VDP1 drawing, and polls decoded SMPC RTC/pad data.
///
/// Always waiting for a fresh VBlank-IN edge guarantees subsequent VDP1 DMA and VDP2
/// bank flips happen inside vertical blanking even after >16.6ms decodes or CD loads.
pub fn sync(cmd_list: Option<&mut vdp1::CmdList>) {
    let start = unsafe { read_volatile(&raw const VBLANK_IN_COUNT) };
    loop {
        let cur = unsafe { read_volatile(&raw const VBLANK_IN_COUNT) };
        if cur != start {
            break;
        }
    }

    if let Some(list) = cmd_list {
        list.commit_via_dma();
        vdp1::start_draw();
    }

    smpc::poll();
}
