//! Asynchronous SCU DMA ring queue driven by `Level0`/`Level1`/`Level2DmaEnd` interrupts.

use crate::cpu::intc;
use crate::scu::dma::{self, DmaIndirectEntry, Level};
use crate::scu::ic::{self, Interrupt, Mask};
use core::ptr::{read_volatile, write_volatile};

/// Default SCU DMA level used by this queue so it does not collide with `vdp::sync` on `Level0`.
pub const DEFAULT_LEVEL: Level = Level::Level1;

/// Fixed ring-buffer capacity (must remain a power of two).
pub const QUEUE_CAPACITY: usize = 32;
const QUEUE_MASK: usize = QUEUE_CAPACITY - 1;

#[derive(Copy, Clone)]
enum QueueJob {
    Empty,
    Direct { dst: usize, src: usize, len: usize },
    Indirect { table: usize, len: usize },
}

static mut QUEUE: [QueueJob; QUEUE_CAPACITY] = [QueueJob::Empty; QUEUE_CAPACITY];
static mut HEAD: usize = 0;
static mut TAIL: usize = 0;
static mut COUNT: usize = 0;
static mut BUSY: bool = false;
static mut COMPLETED: u32 = 0;
static mut ACTIVE_LEVEL: Level = DEFAULT_LEVEL;
static mut CALLBACK: Option<fn()> = None;

fn level_irq(level: Level) -> (Interrupt, Mask, extern "C" fn()) {
    match level {
        Level::Level0 => (Interrupt::Level0DmaEnd, Mask::LEVEL_0_DMA_END, level0_dma_end_isr),
        Level::Level1 => (Interrupt::Level1DmaEnd, Mask::LEVEL_1_DMA_END, level1_dma_end_isr),
        Level::Level2 => (Interrupt::Level2DmaEnd, Mask::LEVEL_2_DMA_END, level2_dma_end_isr),
    }
}

/// Initializes the DMA queue on [`DEFAULT_LEVEL`] (`Level::Level1`), avoiding `Level::Level0`
/// which `vdp::sync` / `vdp1` use for frame command submission.
pub fn init() {
    init_with_level(DEFAULT_LEVEL);
}

/// Initializes the DMA queue on the chosen SCU DMA `level`.
///
/// Installs and unmasks the matching `Level{0,1,2}DmaEnd` SCU interrupt handler. Avoid passing
/// `Level::Level0` if `vdp::sync` or `vdp1::VramAllocator` may execute concurrently.
pub fn init_with_level(level: Level) {
    intc::without_interrupts(|| {
        let prev = unsafe { read_volatile(&raw const ACTIVE_LEVEL) };
        let (prev_irq, prev_mask, _) = level_irq(prev);
        if prev != level {
            ic::mask(prev_mask);
            ic::set_handler(prev_irq, None);
        }

        dma::stop(level);
        unsafe {
            write_volatile(&raw mut ACTIVE_LEVEL, level);
            write_volatile(&raw mut HEAD, 0);
            write_volatile(&raw mut TAIL, 0);
            write_volatile(&raw mut COUNT, 0);
            write_volatile(&raw mut BUSY, false);
            write_volatile(&raw mut COMPLETED, 0);
            write_volatile(&raw mut CALLBACK, None);
        }

        let (irq, mask, isr) = level_irq(level);
        ic::set_handler(irq, Some(isr));
        ic::unmask(mask);
    });
}

/// Returns the SCU DMA level currently bound to this queue.
#[inline(always)]
pub fn level() -> Level {
    unsafe { read_volatile(&raw const ACTIVE_LEVEL) }
}

/// Registers (or clears when `None`) a completion callback fired after each job completes.
#[inline]
pub fn set_callback(cb: Option<fn()>) {
    intc::without_interrupts(|| unsafe {
        write_volatile(&raw mut CALLBACK, cb);
    });
}

/// Enqueues a direct SCU DMA transfer (with automatic LWRAM CPU fallback).
///
/// Returns `false` if the ring buffer is full. Call [`flush`] or [`wait`] to begin draining.
pub fn enqueue_direct(dst_addr: usize, src_addr: usize, len_bytes: usize) -> bool {
    intc::without_interrupts(|| unsafe {
        let count = read_volatile(&raw const COUNT);
        if count >= QUEUE_CAPACITY {
            return false;
        }
        let tail = read_volatile(&raw const TAIL);
        let slot = &raw mut QUEUE[tail];
        write_volatile(
            slot,
            QueueJob::Direct {
                dst: dst_addr,
                src: src_addr,
                len: len_bytes,
            },
        );
        write_volatile(&raw mut TAIL, (tail + 1) & QUEUE_MASK);
        write_volatile(&raw mut COUNT, count + 1);
        true
    })
}

/// Enqueues an indirect SCU DMA transfer table (with automatic LWRAM CPU fallback).
///
/// `entries` must remain valid and unmodified until completion, and its final entry must have
/// bit 31 set via [`DmaIndirectEntry::end`]. Returns `false` if the ring buffer is full.
pub fn enqueue_indirect(entries: &[DmaIndirectEntry]) -> bool {
    if entries.is_empty() {
        return true;
    }
    intc::without_interrupts(|| unsafe {
        let count = read_volatile(&raw const COUNT);
        if count >= QUEUE_CAPACITY {
            return false;
        }
        let tail = read_volatile(&raw const TAIL);
        let slot = &raw mut QUEUE[tail];
        write_volatile(
            slot,
            QueueJob::Indirect {
                table: entries.as_ptr() as usize,
                len: entries.len(),
            },
        );
        write_volatile(&raw mut TAIL, (tail + 1) & QUEUE_MASK);
        write_volatile(&raw mut COUNT, count + 1);
        true
    })
}

/// Must be called with interrupts disabled.
unsafe fn kick_next_locked() {
    let lvl = unsafe { read_volatile(&raw const ACTIVE_LEVEL) };
    loop {
        let count = unsafe { read_volatile(&raw const COUNT) };
        if count == 0 {
            return;
        }
        let head = unsafe { read_volatile(&raw const HEAD) };
        let job = unsafe { read_volatile(&raw const QUEUE[head]) };
        unsafe {
            write_volatile(&raw mut QUEUE[head], QueueJob::Empty);
            write_volatile(&raw mut HEAD, (head + 1) & QUEUE_MASK);
            write_volatile(&raw mut COUNT, count - 1);
        }

        let in_flight = match job {
            QueueJob::Empty => false,
            QueueJob::Direct { dst, src, len } => dma::transfer_async(lvl, dst, src, len),
            QueueJob::Indirect { table, len } => {
                let slice = unsafe { core::slice::from_raw_parts(table as *const DmaIndirectEntry, len) };
                dma::transfer_indirect_async(lvl, slice)
            }
        };

        if in_flight {
            unsafe { write_volatile(&raw mut BUSY, true) };
            return;
        }

        unsafe {
            let done = read_volatile(&raw const COMPLETED).wrapping_add(1);
            write_volatile(&raw mut COMPLETED, done);
            if let Some(cb) = read_volatile(&raw const CALLBACK) {
                cb();
            }
        }
    }
}

/// Starts draining queued transfers if the queue is currently idle.
pub fn flush() {
    intc::without_interrupts(|| unsafe {
        if !read_volatile(&raw const BUSY) {
            kick_next_locked();
        }
    });
}

/// Flushes any pending transfers and blocks until the queue is completely drained and idle.
pub fn wait() {
    flush();
    while is_busy() || pending_count() != 0 {
        flush();
    }
}

/// Returns `true` if a queued SCU DMA transfer is currently in flight.
#[inline(always)]
pub fn is_busy() -> bool {
    unsafe { read_volatile(&raw const BUSY) || dma::is_busy(read_volatile(&raw const ACTIVE_LEVEL)) }
}

/// Returns the number of queued jobs not yet started.
#[inline(always)]
pub fn pending_count() -> usize {
    unsafe { read_volatile(&raw const COUNT) }
}

/// Returns the total number of completed jobs since [`init`] / [`init_with_level`].
#[inline(always)]
pub fn completed_count() -> u32 {
    unsafe { read_volatile(&raw const COMPLETED) }
}

fn on_dma_end(expected: Level) {
    intc::without_interrupts(|| unsafe {
        if read_volatile(&raw const ACTIVE_LEVEL) != expected {
            return;
        }
        write_volatile(&raw mut BUSY, false);
        let done = read_volatile(&raw const COMPLETED).wrapping_add(1);
        write_volatile(&raw mut COMPLETED, done);
        if let Some(cb) = read_volatile(&raw const CALLBACK) {
            cb();
        }
        kick_next_locked();
    });
}

extern "C" fn level0_dma_end_isr() {
    on_dma_end(Level::Level0);
}

extern "C" fn level1_dma_end_isr() {
    on_dma_end(Level::Level1);
}

extern "C" fn level2_dma_end_isr() {
    on_dma_end(Level::Level2);
}
