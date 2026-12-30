//! Double-buffered asynchronous VDP1 command submission driven by SCU DMA Level 0
//! and `SpriteEnd` interrupts.

use super::{CMDT_POOL_SIZE, CmdList, CommandTable, VDP1_VRAM_BASE};
use crate::cpu::intc;
use crate::scu::dma::{self, Level};
use crate::scu::ic::{self, Interrupt, Mask};
use crate::vdp2;
use alloc::vec::Vec;
use core::mem::size_of;
use core::ptr::{read_volatile, write_volatile};

const MAX_WAIT_SPINS: u32 = 2_000_000;
const DMA_ISR_SETTLE_SPINS: u32 = 256;
const VDP2_REG_TVMD: usize = 0x0000;

/// Counters and capacity snapshot for the asynchronous VDP1 sync pipeline.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SyncStats {
    pub frames_submitted: u32,
    pub frames_skipped: u32,
    pub dma_completed: u32,
    pub draw_completed: u32,
    pub last_cmd_count: usize,
    pub max_cmds: usize,
}

static mut BUFFERS: [Vec<CommandTable>; 2] = [Vec::new(), Vec::new()];
static mut STAGING_IDX: usize = 0;
static mut MAX_CMDS: usize = 0;
static mut INITIALIZED: u32 = 0;
static mut HAS_RENDERED: u32 = 0;

static mut DMA_IN_FLIGHT: u32 = 0;
static mut DRAW_IN_FLIGHT: u32 = 0;

static mut INTERVAL: u8 = 1;
static mut INTERVAL_COUNTER: u8 = 0;

static mut FRAMES_SUBMITTED: u32 = 0;
static mut FRAMES_SKIPPED: u32 = 0;
static mut DMA_COMPLETED: u32 = 0;
static mut DRAW_COMPLETED: u32 = 0;
static mut LAST_CMD_COUNT: usize = 0;

extern "C" fn dma_end_isr() {
    unsafe {
        if read_volatile(&raw const DMA_IN_FLIGHT) != 0 {
            super::start_draw();
            let c = read_volatile(&raw const DMA_COMPLETED);
            write_volatile(&raw mut DMA_COMPLETED, c.wrapping_add(1));
            write_volatile(&raw mut DMA_IN_FLIGHT, 0);
        }
    }
}

extern "C" fn sprite_end_isr() {
    unsafe {
        if read_volatile(&raw const INITIALIZED) != 0 {
            let c = read_volatile(&raw const DRAW_COMPLETED);
            write_volatile(&raw mut DRAW_COMPLETED, c.wrapping_add(1));
            write_volatile(&raw mut DRAW_IN_FLIGHT, 0);
        }
    }
}

fn wait_dma_only() {
    let mut idle_spins = 0u32;
    let mut total_spins = 0u32;
    while unsafe { read_volatile(&raw const DMA_IN_FLIGHT) } != 0 {
        if !dma::is_busy(Level::Level0) {
            idle_spins = idle_spins.wrapping_add(1);
            if intc::mask_get() >= 15 || idle_spins >= DMA_ISR_SETTLE_SPINS {
                intc::without_interrupts(|| unsafe {
                    if read_volatile(&raw const DMA_IN_FLIGHT) != 0 {
                        super::start_draw();
                        let c = read_volatile(&raw const DMA_COMPLETED);
                        write_volatile(&raw mut DMA_COMPLETED, c.wrapping_add(1));
                        write_volatile(&raw mut DMA_IN_FLIGHT, 0);
                    }
                });
                break;
            }
        } else {
            idle_spins = 0;
        }
        total_spins = total_spins.wrapping_add(1);
        if total_spins >= MAX_WAIT_SPINS {
            intc::without_interrupts(|| unsafe {
                write_volatile(&raw mut DMA_IN_FLIGHT, 0);
            });
            break;
        }
    }
}

/// Initializes double-buffered async VDP1 command submission for up to `max_cmds` entries.
///
/// Installs `Level0DmaEnd` and `SpriteEnd` SCU interrupt handlers and unmasks them.
pub fn init(max_cmds: usize) {
    let pool_cap = CMDT_POOL_SIZE / size_of::<CommandTable>();
    assert!(
        max_cmds <= pool_cap,
        "VDP1 sync max_cmds exceeds 32 KiB command table pool"
    );

    if unsafe { read_volatile(&raw const INITIALIZED) } != 0 {
        shutdown();
    }

    let b0 = Vec::with_capacity(max_cmds);
    let b1 = Vec::with_capacity(max_cmds);

    intc::without_interrupts(|| unsafe {
        *(&raw mut BUFFERS) = [b0, b1];
        write_volatile(&raw mut STAGING_IDX, 0);
        write_volatile(&raw mut MAX_CMDS, max_cmds);
        write_volatile(&raw mut HAS_RENDERED, 0);
        write_volatile(&raw mut DMA_IN_FLIGHT, 0);
        write_volatile(&raw mut DRAW_IN_FLIGHT, 0);
        write_volatile(&raw mut INTERVAL, 1);
        write_volatile(&raw mut INTERVAL_COUNTER, 0);
        write_volatile(&raw mut FRAMES_SUBMITTED, 0);
        write_volatile(&raw mut FRAMES_SKIPPED, 0);
        write_volatile(&raw mut DMA_COMPLETED, 0);
        write_volatile(&raw mut DRAW_COMPLETED, 0);
        write_volatile(&raw mut LAST_CMD_COUNT, 0);
        write_volatile(&raw mut INITIALIZED, 1);
    });

    ic::set_handler(Interrupt::Level0DmaEnd, Some(dma_end_isr));
    ic::set_handler(Interrupt::SpriteEnd, Some(sprite_end_isr));
    ic::unmask(Mask::LEVEL_0_DMA_END.or(Mask::SPRITE_END));
}

/// Stops in-flight sync work, masks/clears `Level0DmaEnd` and `SpriteEnd`, and frees buffers.
pub fn shutdown() {
    if unsafe { read_volatile(&raw const INITIALIZED) } == 0 {
        return;
    }

    wait_dma_only();
    dma::wait(Level::Level0);
    super::abort_draw();

    ic::mask(Mask::LEVEL_0_DMA_END.or(Mask::SPRITE_END));
    ic::set_handler(Interrupt::Level0DmaEnd, None);
    ic::set_handler(Interrupt::SpriteEnd, None);

    intc::without_interrupts(|| unsafe {
        write_volatile(&raw mut INITIALIZED, 0);
        write_volatile(&raw mut HAS_RENDERED, 0);
        write_volatile(&raw mut DMA_IN_FLIGHT, 0);
        write_volatile(&raw mut DRAW_IN_FLIGHT, 0);
        write_volatile(&raw mut MAX_CMDS, 0);
        write_volatile(&raw mut STAGING_IDX, 0);
        *(&raw mut BUFFERS) = [Vec::new(), Vec::new()];
    });
}

/// Configures frame submission interval (`0`/`1` = every call, `N` = render 1 of every `N` calls).
pub fn interval_set(interval: u8) {
    let eff = if interval == 0 { 1 } else { interval };
    unsafe {
        write_volatile(&raw mut INTERVAL, eff);
        write_volatile(&raw mut INTERVAL_COUNTER, 0);
    }
}

/// Copies `cmds` into the staging HWRAM buffer to be transferred on the next [`render`] call.
pub fn put(cmds: &[CommandTable]) {
    let (initialized, max_cmds, idx) = unsafe {
        (
            read_volatile(&raw const INITIALIZED),
            read_volatile(&raw const MAX_CMDS),
            read_volatile(&raw const STAGING_IDX),
        )
    };
    assert!(initialized != 0, "vdp1::sync::init must be called first");
    assert!(
        cmds.len() <= max_cmds,
        "VDP1 sync command slice exceeds max_cmds"
    );

    let staging = unsafe { &mut (*(&raw mut BUFFERS))[idx] };
    staging.clear();
    staging.extend_from_slice(cmds);
}

/// Copies all commands from `list` into the staging HWRAM buffer.
#[inline]
pub fn put_list(list: &CmdList) {
    put(list.as_slice());
}

/// Swaps staging/front buffers, waits for VBlank-IN, and starts async SCU DMA Level 0 transfer.
pub fn render() {
    if unsafe { read_volatile(&raw const INITIALIZED) } == 0 {
        return;
    }

    let interval = unsafe { read_volatile(&raw const INTERVAL) };
    if interval > 1 {
        let cnt = unsafe { read_volatile(&raw const INTERVAL_COUNTER) };
        let next = if cnt + 1 >= interval { 0 } else { cnt + 1 };
        unsafe { write_volatile(&raw mut INTERVAL_COUNTER, next) };
        if cnt != 0 {
            unsafe {
                let s = read_volatile(&raw const FRAMES_SKIPPED);
                write_volatile(&raw mut FRAMES_SKIPPED, s.wrapping_add(1));
            }
            return;
        }
    }

    // Ensure the previous front buffer is no longer being read by SCU DMA Level 0 before swap.
    wait_dma_only();

    let front_idx = unsafe { read_volatile(&raw const STAGING_IDX) };
    let (ptr, cmd_count) = unsafe {
        let front = &(*(&raw mut BUFFERS))[front_idx];
        (front.as_ptr() as usize, front.len())
    };
    if cmd_count == 0 {
        return;
    }

    let byte_len = cmd_count * size_of::<CommandTable>();
    assert!(
        byte_len <= CMDT_POOL_SIZE,
        "VDP1 sync command list exceeds 32 KiB pool"
    );

    unsafe {
        write_volatile(&raw mut STAGING_IDX, front_idx ^ 1);
    }

    vdp2::wait_vblank_in();

    // Arm flags before starting DMA so a fast Level0DmaEnd ISR cannot race ahead of setup.
    intc::without_interrupts(|| unsafe {
        write_volatile(&raw mut DMA_IN_FLIGHT, 1);
        write_volatile(&raw mut DRAW_IN_FLIGHT, 1);
        write_volatile(&raw mut HAS_RENDERED, 1);
        write_volatile(&raw mut LAST_CMD_COUNT, cmd_count);
        let f = read_volatile(&raw const FRAMES_SUBMITTED);
        write_volatile(&raw mut FRAMES_SUBMITTED, f.wrapping_add(1));
    });

    let started = dma::transfer_async(Level::Level0, VDP1_VRAM_BASE, ptr, byte_len);
    if !started {
        super::start_draw();
        intc::without_interrupts(|| unsafe {
            if read_volatile(&raw const DMA_IN_FLIGHT) != 0 {
                let c = read_volatile(&raw const DMA_COMPLETED);
                write_volatile(&raw mut DMA_COMPLETED, c.wrapping_add(1));
                write_volatile(&raw mut DMA_IN_FLIGHT, 0);
            }
        });
    }
}

/// Waits for any submitted DMA and VDP1 draw to complete without deadlocking.
///
/// Returns immediately if called before the first [`render`] or after [`shutdown`].
pub fn wait() {
    unsafe {
        if read_volatile(&raw const INITIALIZED) == 0
            || read_volatile(&raw const HAS_RENDERED) == 0
        {
            return;
        }
    }

    wait_dma_only();

    // With VDP2 display off, VBlank-triggered auto-draw (`PTMR = 0x0002`) does not advance.
    if (vdp2::read_reg(VDP2_REG_TVMD) & 0x8000) == 0 {
        intc::without_interrupts(|| unsafe {
            write_volatile(&raw mut DRAW_IN_FLIGHT, 0);
        });
        return;
    }

    let mut prev_vbl = vdp2::is_vblank();
    let mut vbl_in_edges = 0u32;
    let mut saw_draw_active = false;
    let mut spins = 0u32;

    while unsafe { read_volatile(&raw const DRAW_IN_FLIGHT) } != 0 {
        let cur_vbl = vdp2::is_vblank();
        if cur_vbl && !prev_vbl {
            vbl_in_edges = vbl_in_edges.wrapping_add(1);
        }
        prev_vbl = cur_vbl;

        let finished = super::is_draw_finished();
        if !finished {
            saw_draw_active = true;
        }

        // Exit once `EDSR.CEF` transitions 0 -> 1, two VBlank-IN edges elapse, or spin guard hits.
        if (saw_draw_active && finished) || vbl_in_edges >= 2 || spins >= MAX_WAIT_SPINS {
            intc::without_interrupts(|| unsafe {
                write_volatile(&raw mut DRAW_IN_FLIGHT, 0);
            });
            break;
        }
        spins = spins.wrapping_add(1);
    }
}

/// Returns `true` if a command DMA transfer or VDP1 draw is currently in flight.
#[inline(always)]
pub fn is_busy() -> bool {
    unsafe {
        if read_volatile(&raw const INITIALIZED) == 0 {
            return false;
        }
        read_volatile(&raw const DMA_IN_FLIGHT) != 0
            || read_volatile(&raw const DRAW_IN_FLIGHT) != 0
            || dma::is_busy(Level::Level0)
    }
}

/// Returns a consistent snapshot of sync pipeline statistics.
pub fn stats() -> SyncStats {
    intc::without_interrupts(|| unsafe {
        SyncStats {
            frames_submitted: read_volatile(&raw const FRAMES_SUBMITTED),
            frames_skipped: read_volatile(&raw const FRAMES_SKIPPED),
            dma_completed: read_volatile(&raw const DMA_COMPLETED),
            draw_completed: read_volatile(&raw const DRAW_COMPLETED),
            last_cmd_count: read_volatile(&raw const LAST_CMD_COUNT),
            max_cmds: read_volatile(&raw const MAX_CMDS),
        }
    })
}
