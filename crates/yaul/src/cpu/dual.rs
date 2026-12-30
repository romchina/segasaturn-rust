//! Dual-core Master/Slave SH-2 control, uncached mailbox helpers, and `MINIT`/`SINIT` notifications.

use crate::cpu::{cache, frt, intc};
use crate::smpc::{self, SmcCommand};
use core::ptr::{read_volatile, write_volatile};

const MINIT: usize = 0x2100_0000;
const SINIT: usize = 0x2180_0000;
const FRT_TIER: usize = 0xFFFF_FE10;
const FRT_FTCSR: usize = 0xFFFF_FE11;
const CPU_BCR1: usize = 0xFFFF_FFE0;

const SLAVE_READY_TIMEOUT_LOOPS: u32 = 1_000_000;

unsafe extern "C" {
    fn yaul_slave_polling_trampoline();
    fn yaul_slave_ici_trampoline();
    fn yaul_master_ici_isr();
    fn yaul_slave_ici_isr();
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CommMode {
    Polling = 0,
    Ici = 1,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CpuId {
    Master = 0,
    Slave = 1,
}

static mut MASTER_ENTRY: usize = 0;
static mut SLAVE_ENTRY: usize = 0;
static mut SLAVE_READY: u32 = 0;

/// Returns a cache-through mirror pointer (`0x2000_0000 | addr`) safe for Master/Slave sharing.
#[inline(always)]
pub fn uncached_ptr<T>(p: *const T) -> *const T {
    cache::uncached_addr(p as usize) as *const T
}

/// Returns a mutable cache-through mirror pointer (`0x2000_0000 | addr`) safe for Master/Slave sharing.
#[inline(always)]
pub fn uncached_mut_ptr<T>(p: *mut T) -> *mut T {
    cache::uncached_addr(p as usize) as *mut T
}

/// Returns which SH-2 core is currently executing this code (`BCR1.MASTER`).
#[inline(always)]
pub fn executor() -> CpuId {
    let bcr1 = unsafe { read_volatile(CPU_BCR1 as *const u32) };
    if ((bcr1 >> 15) & 1) != 0 {
        CpuId::Slave
    } else {
        CpuId::Master
    }
}

/// Sends a hardware notification from the Master SH-2 to the Slave SH-2 (`MINIT`).
#[inline(always)]
pub fn notify_slave() {
    unsafe { write_volatile(MINIT as *mut u16, 0xFFFF) };
}

/// Sends a hardware notification from the Slave SH-2 to the Master SH-2 (`SINIT`).
#[inline(always)]
pub fn notify_master() {
    unsafe { write_volatile(SINIT as *mut u16, 0xFFFF) };
}

/// Blocks until the local FRT Input Capture Flag (`FTCSR.ICF`, bit 7) is asserted, then clears it.
#[inline(always)]
pub fn wait_notification() {
    unsafe {
        while (read_volatile(FRT_FTCSR as *const u8) & 0x80) == 0 {}
        let ftcsr = read_volatile(FRT_FTCSR as *const u8);
        write_volatile(FRT_FTCSR as *mut u8, ftcsr & !0x80);
    }
}

/// Configures the Master/Slave communication mode and (re)starts the Slave SH-2.
pub fn set_comm_mode(mode: CommMode) {
    smpc::with_intback_paused(|| {
        intc::without_interrupts(|| {
            unsafe {
                write_volatile(uncached_mut_ptr(&raw mut MASTER_ENTRY), 0);
                write_volatile(uncached_mut_ptr(&raw mut SLAVE_ENTRY), 0);
                write_volatile(uncached_mut_ptr(&raw mut SLAVE_READY), 0);

                let tier = read_volatile(FRT_TIER as *const u8);
                write_volatile(FRT_TIER as *mut u8, tier & !0x80);
                let ftcsr = read_volatile(FRT_FTCSR as *const u8);
                write_volatile(FRT_FTCSR as *mut u8, ftcsr & !0x80);
            }

            intc::ihr_set(
                intc::VECTOR_FRT_ICI,
                yaul_master_ici_isr as *const () as usize,
            );
            smpc::smc_call(SmcCommand::SlaveOff);

            intc::ihr_set(
                intc::SLAVE_VECTOR_BASE + intc::VECTOR_FRT_ICI,
                yaul_slave_ici_isr as *const () as usize,
            );
            let trampoline = match mode {
                CommMode::Polling => yaul_slave_polling_trampoline as *const () as usize,
                CommMode::Ici => yaul_slave_ici_trampoline as *const () as usize,
            };
            intc::ihr_set(intc::VECTOR_SLAVE_ENTRY, trampoline);

            smpc::smc_call(SmcCommand::SlaveOn);
        });
    });

    // Wait for the Slave SH-2 to finish initializing its FRT, interrupt mask, and cache.
    let mut spins = 0u32;
    unsafe {
        while read_volatile(uncached_ptr(&raw const SLAVE_READY)) == 0
            && spins < SLAVE_READY_TIMEOUT_LOOPS
        {
            spins += 1;
        }
    }
}

/// Halts the Slave SH-2 via `SMPC SSHOFF`.
pub fn stop_slave() {
    smpc::smc_call(SmcCommand::SlaveOff);
    unsafe {
        write_volatile(uncached_mut_ptr(&raw mut SLAVE_READY), 0);
    }
}

/// Registers (or clears when `None`) the Master SH-2 `SINIT` (`FRT_ICI`) callback.
pub fn set_master_entry(entry: Option<fn()>) {
    unsafe {
        let tier = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier & !0x80);
        let ftcsr = read_volatile(FRT_FTCSR as *const u8);
        write_volatile(FRT_FTCSR as *mut u8, ftcsr & !0x80);

        let ptr = match entry {
            Some(f) => f as usize,
            None => 0,
        };
        write_volatile(uncached_mut_ptr(&raw mut MASTER_ENTRY), ptr);

        if entry.is_some() {
            let tier_now = read_volatile(FRT_TIER as *const u8);
            write_volatile(FRT_TIER as *mut u8, tier_now | 0x80);
        }
    }
}

/// Registers (or clears when `None`) the Slave SH-2 notification callback.
pub fn set_slave_entry(entry: Option<fn()>) {
    let ptr = match entry {
        Some(f) => f as usize,
        None => 0,
    };
    unsafe {
        write_volatile(uncached_mut_ptr(&raw mut SLAVE_ENTRY), ptr);
    }
}

/// Returns `true` once the Slave SH-2 has completed startup initialization.
#[inline]
pub fn is_slave_ready() -> bool {
    unsafe { read_volatile(uncached_ptr(&raw const SLAVE_READY)) != 0 }
}

fn slave_init() {
    intc::mask_set(15);
    frt::init(frt::ClockDiv::Div8);
    // Keep HBlank-IN/VBlank-IN masked on Slave SH-2 while allowing level-15 FRT ICI.
    intc::mask_set(14);
    cache::purge();
}

#[inline]
fn invoke_entry(addr: usize) {
    if addr != 0 {
        let func: fn() = unsafe { core::mem::transmute(addr) };
        func();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_slave_polling_entry() -> ! {
    slave_init();
    unsafe {
        write_volatile(uncached_mut_ptr(&raw mut SLAVE_READY), 1);
    }
    loop {
        wait_notification();
        let entry = unsafe { read_volatile(uncached_ptr(&raw const SLAVE_ENTRY)) };
        invoke_entry(entry);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_slave_ici_entry() -> ! {
    slave_init();
    unsafe {
        let tier = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier | 0x80);
        write_volatile(uncached_mut_ptr(&raw mut SLAVE_READY), 1);
    }
    loop {
        intc::nop();
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_master_ici_dispatch() {
    unsafe {
        let tier = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier & !0x80);
        let ftcsr = read_volatile(FRT_FTCSR as *const u8);
        write_volatile(FRT_FTCSR as *mut u8, ftcsr & !0x80);

        let entry = read_volatile(uncached_ptr(&raw const MASTER_ENTRY));
        invoke_entry(entry);

        let tier_now = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier_now | 0x80);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn yaul_slave_ici_dispatch() {
    unsafe {
        let tier = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier & !0x80);
        let ftcsr = read_volatile(FRT_FTCSR as *const u8);
        write_volatile(FRT_FTCSR as *mut u8, ftcsr & !0x80);

        let entry = read_volatile(uncached_ptr(&raw const SLAVE_ENTRY));
        invoke_entry(entry);

        let tier_now = read_volatile(FRT_TIER as *const u8);
        write_volatile(FRT_TIER as *mut u8, tier_now | 0x80);
    }
}
