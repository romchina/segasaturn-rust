//! System Manager & Peripheral Control (SMPC): RTC, gamepad polling, and system commands.

pub mod pad;
pub mod peripheral;
pub mod rtc;

use crate::scu::ic::{self, Interrupt, Mask};
use core::ptr::{read_volatile, write_volatile};

const SMPC_COMREG: usize = 0x2010_001F;
const SMPC_SR: usize = 0x2010_0061;
const SMPC_SF: usize = 0x2010_0063;
const SMPC_PDR1: usize = 0x2010_0075;
const SMPC_PDR2: usize = 0x2010_0077;
const SMPC_DDR1: usize = 0x2010_0079;
const SMPC_DDR2: usize = 0x2010_007B;
const SMPC_IOSEL: usize = 0x2010_007D;
const SMPC_EXLE: usize = 0x2010_007F;

#[inline(always)]
const fn ireg(n: usize) -> usize {
    0x2010_0001 + (n << 1)
}

#[inline(always)]
const fn oreg(n: usize) -> usize {
    0x2010_0021 + (n << 1)
}

const CMD_INTBACK: u8 = 0x10;

/// Synchronous SMPC commands dispatched via `COMREG`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum SmcCommand {
    SlaveOn = 0x02,
    SlaveOff = 0x03,
    SoundOn = 0x06,
    SoundOff = 0x07,
    SystemReset = 0x0D,
    NmiReq = 0x18,
    ResetEnable = 0x19,
    ResetDisable = 0x1A,
}
const P1MD0: u8 = 0x10;
const P2MD0: u8 = 0x40;
const PEN: u8 = 0x08;
const OPE: u8 = 0x02;
const NPE: u8 = 0x20;
const INTBACK_BREAK: u8 = 0x40;
const INTBACK_CONT: u8 = 0x80;
const INTBACK_DRAIN_LOOPS: u32 = 120_000;
const INTBACK_BREAK_WAIT_LOOPS: u32 = 40_000;

const OREG_BUF_LEN: usize = 288; // 32 bytes status + up to 256 bytes peripheral data (multitap-safe)

static mut OREG_BUF: [u8; OREG_BUF_LEN] = [0; OREG_BUF_LEN];
static mut OREG_OFFSET: usize = 0;
static mut CONTINUE_TOGGLE: u8 = INTBACK_CONT;
static mut IN_FLIGHT: bool = false;
static mut INTBACK_PAUSED: bool = false;
static mut COLLECTION_COMPLETE: bool = false;
static mut CURRENT_RTC: rtc::RtcTime = rtc::RtcTime::ZERO;
static mut PADS: [pad::DigitalPad; 2] = [pad::DigitalPad::EMPTY, pad::DigitalPad::EMPTY];
static mut PORT_INFOS: [peripheral::PortInfo; 2] =
    [peripheral::PortInfo::EMPTY, peripheral::PortInfo::EMPTY];

/// Pauses asynchronous VBlank-OUT `INTBACK` commands, waits for any in-flight SMPC
/// command (including multi-chunk `INTBACK` transfers) to finish with interrupts left
/// enabled, executes `f`, and restores the previous pause state.
pub fn with_intback_paused<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    let prev = unsafe { read_volatile(&raw const INTBACK_PAUSED) };
    unsafe { write_volatile(&raw mut INTBACK_PAUSED, true) };

    unsafe {
        let mut spins = 0u32;
        while ((read_volatile(SMPC_SF as *const u8) & 0x01) != 0
            || read_volatile(&raw const IN_FLIGHT))
            && spins < INTBACK_DRAIN_LOOPS
        {
            crate::cpu::intc::nop();
            spins += 1;
        }

        // If an INTBACK sequence remained mid-flight (e.g. aborted at VBlank-IN or stalled),
        // force INTBACK_BREAK and wait briefly for SMPC_SF to clear so the caller starts clean.
        if read_volatile(&raw const IN_FLIGHT) {
            write_volatile(ireg(0) as *mut u8, INTBACK_BREAK);
            write_volatile(&raw mut IN_FLIGHT, false);
            write_volatile(&raw mut OREG_OFFSET, 0);
            let mut wait_sf = 0u32;
            while (read_volatile(SMPC_SF as *const u8) & 0x01) != 0
                && wait_sf < INTBACK_BREAK_WAIT_LOOPS
            {
                crate::cpu::intc::nop();
                wait_sf += 1;
            }
        }
    }

    let result = f();

    unsafe { write_volatile(&raw mut INTBACK_PAUSED, prev) };
    result
}

/// Executes a synchronous SMPC command safely without interleaving with `INTBACK`.
pub fn smc_call(cmd: SmcCommand) -> u8 {
    with_intback_paused(|| {
        crate::cpu::intc::without_interrupts(|| unsafe {
            while (read_volatile(SMPC_SF as *const u8) & 0x01) != 0 {}
            write_volatile(SMPC_SF as *mut u8, 0x01);
            write_volatile(SMPC_COMREG as *mut u8, cmd as u8);
            while (read_volatile(SMPC_SF as *const u8) & 0x01) != 0 {}
            read_volatile(oreg(31) as *const u8)
        })
    })
}

/// Initializes SMPC by placing controller ports in SMPC mode and registering the
/// SCU System Manager interrupt handler.
pub fn init() {
    unsafe {
        write_volatile(SMPC_EXLE as *mut u8, 0x00);
        write_volatile(SMPC_IOSEL as *mut u8, 0x00);
        write_volatile(SMPC_DDR1 as *mut u8, 0x00);
        write_volatile(SMPC_DDR2 as *mut u8, 0x00);
        write_volatile(SMPC_PDR1 as *mut u8, 0x00);
        write_volatile(SMPC_PDR2 as *mut u8, 0x00);
    }
    ic::mask(Mask::SYSTEM_MANAGER);
    ic::set_handler(Interrupt::SystemManager, Some(system_manager_isr));
    ic::unmask(Mask::SYSTEM_MANAGER);
}

/// Issues an asynchronous SMPC `INTBACK` command to fetch RTC status and controller ports.
///
/// Typically invoked automatically by `yaul::vdp`'s VBlank-OUT handler.
pub fn intback_issue() {
    unsafe {
        if read_volatile(&raw const INTBACK_PAUSED) {
            return;
        }
        if read_volatile(&raw const COLLECTION_COMPLETE) {
            return;
        }
        let sf = read_volatile(SMPC_SF as *const u8);
        if (sf & 0x01) != 0 {
            return;
        }
        // Recover cleanly if a previous INTBACK was aborted by SMPC at VBlank-IN.
        if read_volatile(&raw const IN_FLIGHT) {
            write_volatile(&raw mut IN_FLIGHT, false);
            if read_volatile(&raw const OREG_OFFSET) >= 32 {
                let copy = *(&raw const OREG_BUF);
                *(&raw mut CURRENT_RTC) = rtc::RtcTime::from_oreg(&copy[0..32]);
            }
            write_volatile(&raw mut OREG_OFFSET, 0);
        }
        write_volatile(&raw mut OREG_OFFSET, 0);
        write_volatile(&raw mut CONTINUE_TOGGLE, INTBACK_CONT);
        write_volatile(&raw mut IN_FLIGHT, true);

        write_volatile(SMPC_SF as *mut u8, 0x01);
        write_volatile(ireg(0) as *mut u8, 0x01); // Request SMPC status + RTC
        write_volatile(ireg(1) as *mut u8, P1MD0 | P2MD0 | PEN | OPE); // 255-byte mode, immediate
        write_volatile(ireg(2) as *mut u8, 0xF0);
        write_volatile(SMPC_COMREG as *mut u8, CMD_INTBACK);
    }
}

extern "C" fn system_manager_isr() {
    unsafe {
        if read_volatile(&raw const COLLECTION_COMPLETE) {
            write_volatile(ireg(0) as *mut u8, INTBACK_BREAK);
            return;
        }

        let mut offset = read_volatile(&raw const OREG_OFFSET);
        let buf = &raw mut OREG_BUF;
        let mut i = 0;
        while i < 32 && offset < OREG_BUF_LEN {
            (*buf)[offset] = read_volatile(oreg(i) as *const u8);
            offset += 1;
            i += 1;
        }
        write_volatile(&raw mut OREG_OFFSET, offset);

        let sr = read_volatile(SMPC_SR as *const u8);
        // On the final peripheral chunk, bit 7 (0x80) is 1 and NPE (0x20) is 0.
        if (sr & 0x80) != 0 && (sr & NPE) == 0 || offset >= OREG_BUF_LEN {
            write_volatile(&raw mut COLLECTION_COMPLETE, true);
            write_volatile(&raw mut IN_FLIGHT, false);
            write_volatile(&raw mut OREG_OFFSET, 0);
            write_volatile(ireg(0) as *mut u8, INTBACK_BREAK);
            return;
        }

        let toggle = read_volatile(&raw const CONTINUE_TOGGLE);
        write_volatile(ireg(0) as *mut u8, toggle);
        write_volatile(
            &raw mut CONTINUE_TOGGLE,
            if (toggle & INTBACK_CONT) != 0 {
                0
            } else {
                INTBACK_CONT
            },
        );
    }
}

/// Processes newly collected SMPC data (if ready) and updates cached RTC and pad states.
///
/// When no new `INTBACK` packet has arrived since the last poll, edge-triggered pad states
/// (`pressed` / `released`) and relative mouse deltas (`dx` / `dy`) are cleared while
/// preserving held/connected states so button edges never fire more than once.
pub fn poll() {
    let ready = unsafe { read_volatile(&raw const COLLECTION_COMPLETE) };
    if !ready {
        unsafe {
            for port in 0..2 {
                (*(&raw mut PADS))[port].clear_edges();
                for dev in (*(&raw mut PORT_INFOS))[port].devices.iter_mut() {
                    if let peripheral::Peripheral::Mouse(m) = dev {
                        m.dx = 0;
                        m.dy = 0;
                        m.x_overflow = false;
                        m.y_overflow = false;
                    }
                }
            }
        }
        return;
    }

    let snapshot = unsafe {
        let copy = *(&raw const OREG_BUF);
        write_volatile(&raw mut COLLECTION_COMPLETE, false);
        copy
    };

    let rtc_time = rtc::RtcTime::from_oreg(&snapshot[0..32]);
    unsafe {
        *(&raw mut CURRENT_RTC) = rtc_time;
    }

    let mut pos = 32usize;
    for port in 0..2 {
        let (info, consumed) = peripheral::decode_port_info(&snapshot[pos..]);
        pos = (pos + consumed).min(snapshot.len());
        let (connected, raw_buttons) = match info.devices[0] {
            peripheral::Peripheral::Digital(b) => (true, b.0),
            peripheral::Peripheral::Analog(a) => (true, a.buttons.0),
            peripheral::Peripheral::Racing(r) => (true, r.buttons.0),
            peripheral::Peripheral::Mission(m) => (true, m.buttons.0),
            _ => (false, 0),
        };
        unsafe {
            (*(&raw mut PORT_INFOS))[port] = info;
            (*(&raw mut PADS))[port].update(connected, raw_buttons);
        }
    }
}

/// Returns the most recently decoded RTC timestamp from the SMPC.
#[inline]
pub fn rtc() -> rtc::RtcTime {
    unsafe { *(&raw const CURRENT_RTC) }
}

/// Returns the most recently decoded digital gamepad state for port `0` or `1`.
#[inline]
pub fn pad(port: usize) -> pad::DigitalPad {
    if port < 2 {
        unsafe { (*(&raw const PADS))[port] }
    } else {
        pad::DigitalPad::EMPTY
    }
}

/// Returns the decoded topology and devices for controller port `0` or `1`.
#[inline]
pub fn port(port: usize) -> peripheral::PortInfo {
    if port < 2 {
        unsafe { (*(&raw const PORT_INFOS))[port] }
    } else {
        peripheral::PortInfo::EMPTY
    }
}

/// Returns the decoded peripheral in `slot` (`0..6`) of controller `port` (`0..2`).
#[inline]
pub fn peripheral(port: usize, slot: usize) -> peripheral::Peripheral {
    if port < 2 && slot < peripheral::MAX_DEVICES_PER_PORT {
        unsafe { (*(&raw const PORT_INFOS))[port].devices[slot] }
    } else {
        peripheral::Peripheral::None
    }
}

/// Returns the decoded 3D Control Pad state in slot 0 of `port`, if present.
#[inline]
pub fn analog_pad(port: usize) -> Option<peripheral::AnalogPad> {
    match peripheral(port, 0) {
        peripheral::Peripheral::Analog(state) => Some(state),
        _ => None,
    }
}

/// Returns the decoded Saturn Mouse state in slot 0 of `port`, if present.
#[inline]
pub fn mouse(port: usize) -> Option<peripheral::MouseState> {
    match peripheral(port, 0) {
        peripheral::Peripheral::Mouse(state) => Some(state),
        _ => None,
    }
}

/// Returns the decoded Saturn Keyboard state in slot 0 of `port`, if present.
#[inline]
pub fn keyboard(port: usize) -> Option<peripheral::KeyboardState> {
    match peripheral(port, 0) {
        peripheral::Peripheral::Keyboard(state) => Some(state),
        _ => None,
    }
}

/// Returns the decoded Light Gun state in slot 0 of `port`, refreshing VDP2 `HCNT`/`VCNT`.
#[inline]
pub fn light_gun(port: usize) -> Option<peripheral::LightGunState> {
    match peripheral(port, 0) {
        peripheral::Peripheral::LightGun(mut state) => {
            state.latch_from_vdp2();
            Some(state)
        }
        _ => None,
    }
}

/// Configures the SMPC external latch enable register (`EXLE` at `0x2010_007F`).
///
/// Bit 0 enables external latching on port 1; bit 1 enables external latching on port 2.
#[inline(always)]
pub fn set_external_latch(mask: u8) {
    unsafe { write_volatile(SMPC_EXLE as *mut u8, mask & 0x03) };
}
