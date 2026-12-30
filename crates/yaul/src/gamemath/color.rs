//! 15-bit BGR color format (`1BBBBBGGGGGRRRRR`) used by VDP1 and VDP2.

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(transparent)]
pub struct Rgb1555(pub u16);

impl Rgb1555 {
    pub const TRANSPARENT: Self = Self(0x0000);
    pub const BLACK: Self = Self::from_rgb(0, 0, 0);
    pub const WHITE: Self = Self::from_rgb(31, 31, 31);
    pub const RED: Self = Self::from_rgb(31, 0, 0);
    pub const GREEN: Self = Self::from_rgb(0, 31, 0);
    pub const BLUE: Self = Self::from_rgb(0, 0, 31);
    pub const CYAN: Self = Self::from_rgb(8, 28, 31);
    pub const YELLOW: Self = Self::from_rgb(31, 31, 0);
    pub const MAGENTA: Self = Self::from_rgb(28, 4, 31);
    pub const RUST_ORANGE: Self = Self::from_rgb(31, 14, 2);

    #[inline(always)]
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self(0x8000 | (((b as u16) & 0x1F) << 10) | (((g as u16) & 0x1F) << 5) | ((r as u16) & 0x1F))
    }

    #[inline(always)]
    pub const fn r(self) -> u8 {
        (self.0 & 0x1F) as u8
    }

    #[inline(always)]
    pub const fn g(self) -> u8 {
        ((self.0 >> 5) & 0x1F) as u8
    }

    #[inline(always)]
    pub const fn b(self) -> u8 {
        ((self.0 >> 10) & 0x1F) as u8
    }

    /// Scales brightness by `num / 31` using integer arithmetic.
    #[inline(always)]
    pub const fn scale_luma(self, num: u8) -> Self {
        let s = (num as u16) & 0x1F;
        let r = ((self.r() as u16) * s / 31) as u8;
        let g = ((self.g() as u16) * s / 31) as u8;
        let b = ((self.b() as u16) * s / 31) as u8;
        Self::from_rgb(r, g, b)
    }
}
