//! Signed 16.16 fixed-point numbers (`Fix16`) with pure-integer trig, roots, and inverse trig.

use core::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

const SIN_Q1: [i32; 65] = [
    0, 1608, 3216, 4821, 6424, 8022, 9616, 11204,
    12785, 14359, 15924, 17479, 19024, 20557, 22078, 23586,
    25080, 26558, 28020, 29466, 30893, 32303, 33692, 35062,
    36410, 37736, 39040, 40320, 41576, 42806, 44011, 45190,
    46341, 47464, 48559, 49624, 50660, 51665, 52639, 53581,
    54491, 55368, 56212, 57022, 57798, 58538, 59244, 59914,
    60547, 61145, 61705, 62228, 62714, 63162, 63572, 63944,
    64277, 64571, 64827, 65043, 65220, 65358, 65457, 65516,
    65536,
];

/// `round(atan(2^-i) * 2^30)` for `i = 0..20` (CORDIC vectoring table).
const ATAN_Q30: [i32; 20] = [
    843_314_857, 497_837_829, 263_043_837, 133_525_159, 67_021_687,
    33_543_516, 16_775_851, 8_388_437, 4_194_283, 2_097_149,
    1_048_576, 524_288, 262_144, 131_072, 65_536,
    32_768, 16_384, 8_192, 4_096, 2_048,
];

/// `round(2^32 / (2π))` for converting `Fix16` radians to `u16` full-turn angles without division.
const INV_TWO_PI_Q32: i64 = 683_565_276;

/// Floor arithmetic right shift of a signed 32-bit integer: `floor(v / 2^shift)`.
///
/// Uses the logical-shift bias trick so SH-2 computes an exact arithmetic floor shift
/// without requiring a multi-cycle barrel-shift sign-extension sequence.
#[inline(always)]
pub const fn floor_shift_i32(v: i32, shift: u32) -> i32 {
    if shift == 0 {
        return v;
    }
    if shift >= 32 {
        return if v < 0 { -1 } else { 0 };
    }
    let bias: u32 = 0x8000_0000;
    (((v as u32).wrapping_add(bias)) >> shift).wrapping_sub(bias >> shift) as i32
}

/// Rounded integer square root of an unsigned 64-bit value.
#[inline]
pub(crate) const fn isqrt_u64(mut n: u64) -> u64 {
    let mut res: u64 = 0;
    let mut bit: u64 = 1u64 << 62;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        let sum = res + bit;
        if n >= sum {
            n -= sum;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    if n > res { res + 1 } else { res }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
#[repr(transparent)]
pub struct Fix16(pub i32);

impl Fix16 {
    pub const ZERO: Self = Self(0);
    pub const HALF: Self = Self(1 << 15);
    pub const ONE: Self = Self(1 << 16);
    pub const PI: Self = Self(205_887);
    pub const TWO_PI: Self = Self(411_775);
    pub const HALF_PI: Self = Self(102_944);
    pub const E: Self = Self(178_145);
    pub const MIN: Self = Self(i32::MIN);
    pub const MAX: Self = Self(i32::MAX);

    #[inline(always)]
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    #[inline(always)]
    pub const fn to_raw(self) -> i32 {
        self.0
    }

    #[inline(always)]
    pub const fn from_int(v: i32) -> Self {
        Self(v << 16)
    }

    #[inline(always)]
    pub const fn from_ratio(num: i32, den: i32) -> Self {
        if den == 0 {
            return Self::ZERO;
        }
        Self((((num as i64) << 16) / (den as i64)) as i32)
    }

    #[inline(always)]
    pub const fn to_int(self) -> i32 {
        self.0 >> 16
    }

    #[inline(always)]
    pub const fn abs(self) -> Self {
        Self(if self.0 < 0 { self.0.wrapping_neg() } else { self.0 })
    }

    #[inline(always)]
    pub const fn floor(self) -> Self {
        Self(self.0 & !0xFFFF)
    }

    #[inline(always)]
    pub const fn ceil(self) -> Self {
        if (self.0 & 0xFFFF) == 0 {
            self
        } else {
            Self((self.0 & !0xFFFF).saturating_add(0x1_0000))
        }
    }

    /// Rounds to the nearest integer, with halves rounding away from zero.
    /// Values at or above `32767.5` clamp to `32767.0` to avoid wrapping negative.
    #[inline]
    pub const fn round(self) -> Self {
        if self.0 >= 0 {
            let r = (self.0 as u32).saturating_add(0x8000) & !0xFFFF;
            Self(if r > 0x7FFF_0000 { 0x7FFF_0000 } else { r as i32 })
        } else {
            let mag = (self.0 as u32).wrapping_neg().saturating_add(0x8000) & !0xFFFF;
            Self(mag.wrapping_neg() as i32)
        }
    }

    /// Fractional part `self - self.floor()`, always in `[0, 1)`.
    #[inline(always)]
    pub const fn fract(self) -> Self {
        Self(self.0 & 0xFFFF)
    }

    #[inline(always)]
    pub const fn min(self, other: Self) -> Self {
        if self.0 < other.0 { self } else { other }
    }

    #[inline(always)]
    pub const fn max(self, other: Self) -> Self {
        if self.0 > other.0 { self } else { other }
    }

    #[inline(always)]
    pub const fn clamp(self, min: Self, max: Self) -> Self {
        if self.0 < min.0 {
            min
        } else if self.0 > max.0 {
            max
        } else {
            self
        }
    }

    /// Linear interpolation `self + (other - self) * t` computed without intermediate overflow.
    #[inline]
    pub const fn lerp(self, other: Self, t: Self) -> Self {
        let a = self.0 as i64;
        let diff = (other.0 as i64) - a;
        Self((a + ((diff * (t.0 as i64)) >> 16)) as i32)
    }

    #[inline(always)]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self(self.0.saturating_add(rhs.0))
    }

    #[inline(always)]
    pub const fn saturating_sub(self, rhs: Self) -> Self {
        Self(self.0.saturating_sub(rhs.0))
    }

    #[inline]
    pub const fn checked_mul(self, rhs: Self) -> Option<Self> {
        let prod = ((self.0 as i64) * (rhs.0 as i64)) >> 16;
        if prod < (i32::MIN as i64) || prod > (i32::MAX as i64) {
            None
        } else {
            Some(Self(prod as i32))
        }
    }

    #[inline]
    pub const fn checked_div(self, rhs: Self) -> Option<Self> {
        if rhs.0 == 0 {
            return None;
        }
        let q = ((self.0 as i64) << 16) / (rhs.0 as i64);
        if q < (i32::MIN as i64) || q > (i32::MAX as i64) {
            None
        } else {
            Some(Self(q as i32))
        }
    }

    /// Pure-integer square root (returns `ZERO` for non-positive inputs).
    #[inline]
    pub const fn sqrt(self) -> Self {
        if self.0 <= 0 {
            return Self::ZERO;
        }
        Self(isqrt_u64((self.0 as u64) << 16) as i32)
    }

    /// Pure-integer reciprocal square root `1 / sqrt(self)` (returns `ZERO` for non-positive inputs).
    #[inline]
    pub const fn inv_sqrt(self) -> Self {
        if self.0 <= 0 {
            return Self::ZERO;
        }
        let s = isqrt_u64((self.0 as u64) << 16);
        if s == 0 {
            return Self::MAX;
        }
        let q = ((1u64 << 32) + (s >> 1)) / s;
        Self(q as i32)
    }

    /// Sine of `angle` where `256` corresponds to a full `2π` turn.
    #[inline]
    pub const fn sin(angle: u8) -> Self {
        let q = (angle >> 6) & 3;
        let idx = (angle & 63) as usize;
        match q {
            0 => Self(SIN_Q1[idx]),
            1 => Self(SIN_Q1[64 - idx]),
            2 => Self(-SIN_Q1[idx]),
            _ => Self(-SIN_Q1[64 - idx]),
        }
    }

    /// Cosine of `angle` where `256` corresponds to a full `2π` turn.
    #[inline(always)]
    pub const fn cos(angle: u8) -> Self {
        Self::sin(angle.wrapping_add(64))
    }

    /// Simultaneous `(sin, cos)` of `angle` where `256` corresponds to a full `2π` turn.
    #[inline(always)]
    pub const fn sin_cos(angle: u8) -> (Self, Self) {
        (Self::sin(angle), Self::cos(angle))
    }

    /// Sine of `angle` across `65536` steps per `2π` turn, linearly interpolating `SIN_Q1`.
    #[inline]
    pub const fn sin16(angle: u16) -> Self {
        let q = (angle >> 14) & 3;
        let in_q = (angle & 0x3FFF) as usize;
        let u = if (q & 1) == 0 { in_q } else { 16384 - in_q };
        let idx = u >> 8;
        let frac = (u & 0xFF) as i32;
        let mag = if idx >= 64 {
            SIN_Q1[64]
        } else {
            let a = SIN_Q1[idx];
            let b = SIN_Q1[idx + 1];
            a + (((b - a) * frac + 128) >> 8)
        };
        Self(if q >= 2 { -mag } else { mag })
    }

    /// Cosine of `angle` across `65536` steps per `2π` turn.
    #[inline(always)]
    pub const fn cos16(angle: u16) -> Self {
        Self::sin16(angle.wrapping_add(16384))
    }

    /// Simultaneous `(sin, cos)` of `angle` across `65536` steps per `2π` turn.
    #[inline(always)]
    pub const fn sin_cos16(angle: u16) -> (Self, Self) {
        (Self::sin16(angle), Self::cos16(angle))
    }

    /// Divides `self` by `rhs` without a zero check. Caller must guarantee `rhs.0 != 0`.
    #[inline(always)]
    pub const fn div_unchecked(self, rhs: Self) -> Self {
        Self((((self.0 as i64) << 16) / (rhs.0 as i64)) as i32)
    }

    #[inline(always)]
    const fn rad_to_angle16(rad: Self) -> u16 {
        (((rad.0 as i64) * INV_TWO_PI_Q32 + (1i64 << 31)) >> 32) as i32 as u16
    }

    /// Sine of an angle given in `Fix16` radians.
    #[inline]
    pub const fn sin_rad(rad: Self) -> Self {
        Self::sin16(Self::rad_to_angle16(rad))
    }

    /// Cosine of an angle given in `Fix16` radians.
    #[inline]
    pub const fn cos_rad(rad: Self) -> Self {
        Self::cos16(Self::rad_to_angle16(rad))
    }

    /// Tangent of an angle given in `Fix16` radians (saturates at vertical asymptotes).
    #[inline]
    pub const fn tan(rad: Self) -> Self {
        let a = Self::rad_to_angle16(rad);
        let s = Self::sin16(a);
        let c = Self::cos16(a);
        if c.0 == 0 {
            return if s.0 >= 0 { Self::MAX } else { Self::MIN };
        }
        let q = ((s.0 as i64) << 16) / (c.0 as i64);
        if q > (i32::MAX as i64) {
            Self::MAX
        } else if q < (i32::MIN as i64) {
            Self::MIN
        } else {
            Self(q as i32)
        }
    }

    /// Four-quadrant arctangent in radians `[-π, π]` via pure-integer CORDIC.
    pub const fn atan2(y: Self, x: Self) -> Self {
        if x.0 == 0 && y.0 == 0 {
            return Self::ZERO;
        }
        if x.0 == 0 {
            return if y.0 > 0 { Self::HALF_PI } else { Self(-Self::HALF_PI.0) };
        }
        if y.0 == 0 {
            return if x.0 > 0 { Self::ZERO } else { Self::PI };
        }
        let ax = (x.0 as i64).unsigned_abs();
        let ay = (y.0 as i64).unsigned_abs();
        let max_v = if ax > ay { ax } else { ay };
        // Place MSB at bit 59 so CORDIC gain (~1.647x) never overflows signed i64.
        let lz = max_v.leading_zeros();
        let shift = if lz > 4 { lz - 4 } else { 0 };
        let mut cx = (ax << shift) as i64;
        let mut cy = (ay << shift) as i64;
        let mut z: i64 = 0;
        let mut i: usize = 0;
        while i < ATAN_Q30.len() {
            let dx = cx >> i;
            let dy = cy >> i;
            if cy >= 0 {
                cx += dy;
                cy -= dx;
                z += ATAN_Q30[i] as i64;
            } else {
                cx -= dy;
                cy += dx;
                z -= ATAN_Q30[i] as i64;
            }
            i += 1;
        }
        let angle = ((z + (1 << 13)) >> 14) as i32;
        if x.0 > 0 {
            if y.0 > 0 { Self(angle) } else { Self(-angle) }
        } else if y.0 > 0 {
            Self(Self::PI.0 - angle)
        } else {
            Self(angle - Self::PI.0)
        }
    }

    /// Arctangent of `self` in radians `[-π/2, π/2]`.
    #[inline]
    pub const fn atan(self) -> Self {
        Self::atan2(self, Self::ONE)
    }

    /// Arcsine in radians `[-π/2, π/2]`; inputs outside `[-1, 1]` are clamped.
    #[inline]
    pub const fn asin(self) -> Self {
        if self.0 >= Self::ONE.0 {
            return Self::HALF_PI;
        }
        if self.0 <= -Self::ONE.0 {
            return Self(-Self::HALF_PI.0);
        }
        let sq = ((self.0 as i64) * (self.0 as i64)) as u64;
        let cos_q16 = isqrt_u64((1u64 << 32) - sq) as i32;
        Self::atan2(self, Self(cos_q16))
    }

    /// Arccosine in radians `[0, π]`; inputs outside `[-1, 1]` are clamped.
    #[inline]
    pub const fn acos(self) -> Self {
        if self.0 >= Self::ONE.0 {
            return Self::ZERO;
        }
        if self.0 <= -Self::ONE.0 {
            return Self::PI;
        }
        let sq = ((self.0 as i64) * (self.0 as i64)) as u64;
        let sin_q16 = isqrt_u64((1u64 << 32) - sq) as i32;
        Self::atan2(Self(sin_q16), self)
    }
}

impl Add for Fix16 {
    type Output = Self;
    #[inline(always)]
    fn add(self, rhs: Self) -> Self {
        Self(self.0.wrapping_add(rhs.0))
    }
}

impl AddAssign for Fix16 {
    #[inline(always)]
    fn add_assign(&mut self, rhs: Self) {
        self.0 = self.0.wrapping_add(rhs.0);
    }
}

impl Sub for Fix16 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, rhs: Self) -> Self {
        Self(self.0.wrapping_sub(rhs.0))
    }
}

impl SubAssign for Fix16 {
    #[inline(always)]
    fn sub_assign(&mut self, rhs: Self) {
        self.0 = self.0.wrapping_sub(rhs.0);
    }
}

impl Neg for Fix16 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self(self.0.wrapping_neg())
    }
}

impl Mul for Fix16 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, rhs: Self) -> Self {
        Self((((self.0 as i64) * (rhs.0 as i64)) >> 16) as i32)
    }
}

impl Div for Fix16 {
    type Output = Self;
    #[inline(always)]
    fn div(self, rhs: Self) -> Self {
        if rhs.0 == 0 {
            return Self::ZERO;
        }
        Self((((self.0 as i64) << 16) / (rhs.0 as i64)) as i32)
    }
}
