//! SH-2 on-chip DMA controller (channels 0 & 1).

use crate::cpu::intc;
use core::ptr::{read_volatile, write_volatile};

const DMAC_CH0_BASE: usize = 0xFFFF_FF80;
const DMAC_CH1_BASE: usize = 0xFFFF_FF90;
const DMAC_VCRDMA0: usize = 0xFFFF_FFA0;
const DMAC_VCRDMA1: usize = 0xFFFF_FFA8;
const DMAC_DMAOR: usize = 0xFFFF_FFB0;
const INTC_IPRA: usize = 0xFFFF_FEE2;

const CHCR_DE: u32 = 1 << 0;
const CHCR_TE: u32 = 1 << 1;
const CHCR_IE: u32 = 1 << 2;
const CHCR_AR: u32 = 1 << 9;

unsafe extern "C" {
    fn yaul_dmac0_isr();
    fn yaul_dmac1_isr();
}

static mut DMAC_HANDLERS: [Option<fn()>; 2] = [None; 2];

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Channel {
    Ch0 = 0,
    Ch1 = 1,
}

impl Channel {
    const fn base(self) -> usize {
        match self {
            Channel::Ch0 => DMAC_CH0_BASE,
            Channel::Ch1 => DMAC_CH1_BASE,
        }
    }

    const fn vcr(self) -> usize {
        match self {
            Channel::Ch0 => DMAC_VCRDMA0,
            Channel::Ch1 => DMAC_VCRDMA1,
        }
    }
}

/// Source or destination address update mode (`CHCR.SM` / `CHCR.DM`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum AddrMode {
    Fixed = 0,
    Increment = 1,
    Decrement = 2,
}

/// Transfer unit width (`CHCR.TS`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TransferSize {
    Byte = 0,
    Word = 1,
    Long = 2,
    Burst16 = 3,
}

/// Configuration descriptor for an SH-2 CPU-DMAC transfer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TransferConfig {
    pub src: usize,
    pub dst: usize,
    pub count: u32,
    pub src_mode: AddrMode,
    pub dst_mode: AddrMode,
    pub size: TransferSize,
    pub auto_request: bool,
    pub irq_enable: bool,
}

impl TransferConfig {
    #[inline(always)]
    pub fn mem_to_mem_u32(dst: *mut u32, src: *const u32, count: u32) -> Self {
        Self {
            src: src as usize,
            dst: dst as usize,
            count,
            src_mode: AddrMode::Increment,
            dst_mode: AddrMode::Increment,
            size: TransferSize::Long,
            auto_request: true,
            irq_enable: false,
        }
    }

    #[inline(always)]
    pub fn fixed_src_u32(dst: *mut u32, src: *const u32, count: u32) -> Self {
        Self {
            src: src as usize,
            dst: dst as usize,
            count,
            src_mode: AddrMode::Fixed,
            dst_mode: AddrMode::Increment,
            size: TransferSize::Long,
            auto_request: true,
            irq_enable: false,
        }
    }

    /// Computes the `CHCR` control word (with `DE = 1`) for this transfer.
    #[inline(always)]
    pub const fn chcr(self) -> u32 {
        let mut val = (((self.dst_mode as u32) & 0x03) << 14)
            | (((self.src_mode as u32) & 0x03) << 12)
            | (((self.size as u32) & 0x03) << 10)
            | CHCR_DE;
        if self.auto_request {
            val |= CHCR_AR;
        }
        if self.irq_enable {
            val |= CHCR_IE;
        }
        val
    }
}

/// Returns `true` if the channel's transfer-end flag (`CHCR.TE`) is set.
#[inline(always)]
pub fn is_done(ch: Channel) -> bool {
    let chcr = (ch.base() + 0x0C) as *const u32;
    (unsafe { read_volatile(chcr) } & CHCR_TE) != 0
}

/// Waits until the specified CPU-DMAC channel completes.
pub fn wait(ch: Channel) {
    let chcr = (ch.base() + 0x0C) as *const u32;
    while (unsafe { read_volatile(chcr) } & CHCR_TE) == 0 {}
    // Clear TE flag and disable channel.
    unsafe { write_volatile(chcr as *mut u32, 0) };
}

/// Starts an asynchronous CPU-DMAC transfer described by `cfg`.
///
/// # Safety
/// Source and destination pointers must satisfy the alignment, aliasing, and length
/// requirements for `cfg.size` and `cfg.count` until completion.
pub unsafe fn start_async(ch: Channel, cfg: &TransferConfig) {
    if cfg.count == 0 {
        return;
    }
    let base = ch.base();
    unsafe {
        write_volatile((base + 0x0C) as *mut u32, 0);
        write_volatile(DMAC_DMAOR as *mut u32, 0x0000_0001);
        write_volatile(base as *mut u32, cfg.src as u32);
        write_volatile((base + 0x04) as *mut u32, cfg.dst as u32);
        write_volatile((base + 0x08) as *mut u32, cfg.count);
        write_volatile((base + 0x0C) as *mut u32, cfg.chcr());
    }
}

/// Copies `count` 32-bit words from `src` to `dst` using CPU-DMAC auto-request mode.
///
/// # Safety
/// `src` and `dst` must be 4-byte aligned, non-overlapping, and valid for `count * 4` bytes.
pub unsafe fn transfer_u32(ch: Channel, dst: *mut u32, src: *const u32, count: usize) {
    if count == 0 {
        return;
    }
    let base = ch.base();
    unsafe {
        write_volatile((base + 0x0C) as *mut u32, 0);
        write_volatile(DMAC_DMAOR as *mut u32, 0x0000_0001);
        write_volatile(base as *mut u32, src as u32);
        write_volatile((base + 0x04) as *mut u32, dst as u32);
        write_volatile((base + 0x08) as *mut u32, count as u32);
        // DM=01 (inc dst), SM=01 (inc src), TS=10 (longword), AR=1 (auto-request), DE=1 (enable)
        write_volatile((base + 0x0C) as *mut u32, 0x0000_5A01);
    }
    wait(ch);
}

/// Copies `count` 32-bit words from a fixed hardware register (`src`) to incrementing `dst`.
///
/// # Safety
/// `dst` must be 4-byte aligned and valid for `count * 4` bytes.
pub unsafe fn transfer_fixed_src_u32(ch: Channel, dst: *mut u32, src: *const u32, count: usize) {
    if count == 0 {
        return;
    }
    let base = ch.base();
    unsafe {
        write_volatile((base + 0x0C) as *mut u32, 0);
        write_volatile(DMAC_DMAOR as *mut u32, 0x0000_0001);
        write_volatile(base as *mut u32, src as u32);
        write_volatile((base + 0x04) as *mut u32, dst as u32);
        write_volatile((base + 0x08) as *mut u32, count as u32);
        // DM=01 (inc dst), SM=00 (fixed src), TS=10 (longword), AR=1 (auto-request), DE=1 (enable)
        write_volatile((base + 0x0C) as *mut u32, 0x0000_4A01);
    }
    wait(ch);
}

/// Installs (or clears when `None`) the completion interrupt handler for `ch`.
///
/// Configures `VCRDMA0`/`VCRDMA1`, `IPRA` (bits 11:8, shared by both channels), and installs
/// the SH-2 `rte` trampoline via the Saturn BIOS vector table. Set `irq_enable: true` in
/// [`TransferConfig`] when starting transfers with [`start_async`].
pub fn set_handler(ch: Channel, vector: u8, priority: u8, handler: Option<fn()>) {
    let idx = ch as usize;
    let isr = match ch {
        Channel::Ch0 => yaul_dmac0_isr as *const () as usize,
        Channel::Ch1 => yaul_dmac1_isr as *const () as usize,
    };
    intc::without_interrupts(|| unsafe {
        write_volatile(&raw mut DMAC_HANDLERS[idx], handler);
        if handler.is_some() {
            intc::ihr_set(vector as u32, isr);
            write_volatile(ch.vcr() as *mut u32, vector as u32);
            let ipra = read_volatile(INTC_IPRA as *const u16);
            write_volatile(
                INTC_IPRA as *mut u16,
                (ipra & 0xF0FF) | (((priority & 0x0F) as u16) << 8),
            );
        } else {
            let chcr = (ch.base() + 0x0C) as *mut u32;
            let cur = read_volatile(chcr);
            write_volatile(chcr, cur & !CHCR_IE);
            let other = read_volatile(&raw const DMAC_HANDLERS[idx ^ 1]);
            if other.is_none() {
                let ipra = read_volatile(INTC_IPRA as *const u16);
                write_volatile(INTC_IPRA as *mut u16, ipra & 0xF0FF);
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_dmac0_dispatch() {
    unsafe {
        write_volatile((DMAC_CH0_BASE + 0x0C) as *mut u32, 0);
        if let Some(f) = read_volatile(&raw const DMAC_HANDLERS[0]) {
            f();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_dmac1_dispatch() {
    unsafe {
        write_volatile((DMAC_CH1_BASE + 0x0C) as *mut u32, 0);
        if let Some(f) = read_volatile(&raw const DMAC_HANDLERS[1]) {
            f();
        }
    }
}

/// Fixed-capacity batch of CPU-DMAC transfers executed sequentially without heap allocation.
pub struct DmacChain<const N: usize> {
    entries: [TransferConfig; N],
    len: usize,
}

impl<const N: usize> DmacChain<N> {
    pub const fn new() -> Self {
        Self {
            entries: [TransferConfig {
                src: 0,
                dst: 0,
                count: 0,
                src_mode: AddrMode::Increment,
                dst_mode: AddrMode::Increment,
                size: TransferSize::Long,
                auto_request: true,
                irq_enable: false,
            }; N],
            len: 0,
        }
    }

    #[inline(always)]
    pub fn clear(&mut self) {
        self.len = 0;
    }

    #[inline(always)]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline(always)]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline(always)]
    pub const fn is_full(&self) -> bool {
        self.len == N
    }

    /// Appends a transfer to the chain, returning `false` if already at capacity `N`.
    #[inline]
    pub fn push(&mut self, cfg: TransferConfig) -> bool {
        if self.len >= N {
            return false;
        }
        self.entries[self.len] = cfg;
        self.len += 1;
        true
    }

    #[inline(always)]
    pub fn as_slice(&self) -> &[TransferConfig] {
        &self.entries[..self.len]
    }

    /// Executes every queued transfer in order on `ch`, waiting for each to finish.
    ///
    /// # Safety
    /// Every [`TransferConfig`] in the chain must have valid, properly aligned addresses and
    /// non-overlapping regions for its `size` and `count`.
    pub unsafe fn execute_blocking(&self, ch: Channel) {
        for cfg in &self.entries[..self.len] {
            if cfg.count == 0 {
                continue;
            }
            unsafe { start_async(ch, cfg) };
            wait(ch);
        }
    }
}
