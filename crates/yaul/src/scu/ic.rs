//! SCU interrupt controller via Saturn BIOS vectors.

use core::ptr::read_volatile;

const BIOS_SCU_IHR_SET: usize = 0x0600_0300;
const BIOS_SCU_MASK_SET: usize = 0x0600_0340;
const BIOS_SCU_MASK_CHG: usize = 0x0600_0344;
const BIOS_SCU_MASK_VAL: usize = 0x0600_0348;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Interrupt {
    VBlankIn = 0x40,
    VBlankOut = 0x41,
    HBlankIn = 0x42,
    Timer0 = 0x43,
    Timer1 = 0x44,
    DspEnd = 0x45,
    SoundRequest = 0x46,
    SystemManager = 0x47,
    PadInterrupt = 0x48,
    Level2DmaEnd = 0x49,
    Level1DmaEnd = 0x4A,
    Level0DmaEnd = 0x4B,
    DmaIllegal = 0x4C,
    SpriteEnd = 0x4D,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Mask(pub u32);

impl Mask {
    pub const NONE: Self = Self(0x0000_0000);
    pub const VBLANK_IN: Self = Self(0x0000_0001);
    pub const VBLANK_OUT: Self = Self(0x0000_0002);
    pub const HBLANK_IN: Self = Self(0x0000_0004);
    pub const TIMER_0: Self = Self(0x0000_0008);
    pub const TIMER_1: Self = Self(0x0000_0010);
    pub const DSP_END: Self = Self(0x0000_0020);
    pub const SOUND_REQUEST: Self = Self(0x0000_0040);
    pub const SYSTEM_MANAGER: Self = Self(0x0000_0080);
    pub const PAD_INTERRUPT: Self = Self(0x0000_0100);
    pub const LEVEL_2_DMA_END: Self = Self(0x0000_0200);
    pub const LEVEL_1_DMA_END: Self = Self(0x0000_0400);
    pub const LEVEL_0_DMA_END: Self = Self(0x0000_0800);
    pub const DMA_ILLEGAL: Self = Self(0x0000_1000);
    pub const SPRITE_END: Self = Self(0x0000_2000);
    pub const A_BUS: Self = Self(0x0000_8000);
    pub const ALL: Self = Self(0x0000_BFFF);

    #[inline(always)]
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Installs (or clears when `None`) an SCU interrupt handler via the Saturn BIOS.
#[inline]
pub fn set_handler(vector: Interrupt, handler: Option<extern "C" fn()>) {
    let func_addr = unsafe { read_volatile(BIOS_SCU_IHR_SET as *const usize) };
    let func: extern "C" fn(u32, usize) = unsafe { core::mem::transmute(func_addr) };
    let ptr = match handler {
        Some(f) => f as usize,
        None => 0,
    };
    func(vector as u32, ptr);
}

#[inline]
pub fn mask_set(mask: Mask) {
    let func_addr = unsafe { read_volatile(BIOS_SCU_MASK_SET as *const usize) };
    let func: extern "C" fn(u32) = unsafe { core::mem::transmute(func_addr) };
    func(mask.0);
}

#[inline]
pub fn mask_change(and_mask: Mask, or_mask: Mask) {
    let func_addr = unsafe { read_volatile(BIOS_SCU_MASK_CHG as *const usize) };
    let func: extern "C" fn(u32, u32) = unsafe { core::mem::transmute(func_addr) };
    func(and_mask.0, or_mask.0);
}

#[inline]
pub fn mask_get() -> Mask {
    Mask(unsafe { read_volatile(BIOS_SCU_MASK_VAL as *const u32) })
}

/// Unmasks (enables) the specified SCU interrupt bits.
#[inline]
pub fn unmask(bits: Mask) {
    mask_change(Mask(Mask::ALL.0 & !bits.0), Mask::NONE);
}

/// Masks (disables) the specified SCU interrupt bits.
#[inline]
pub fn mask(bits: Mask) {
    mask_change(Mask::ALL, bits);
}
