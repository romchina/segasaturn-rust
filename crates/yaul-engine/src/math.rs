//! Fixed-point math primitives shared across `yaul-engine`.
//!
//! Coordinate convention used by [`Mat4::look_at`] and [`Mat4::perspective`]:
//! - World space: `+X` right, `+Y` up.
//! - Camera view space: `+X` right, `+Y` up, `+Z` forward into the screen (left-handed view basis).
//!   Points in front of the camera satisfy `z_view > near_z`.
//! - Saturn VDP1 screen projection maps normalized device coordinates via
//!   `sx = +x_ndc * half_w` and `sy = -y_ndc * half_h` in centered coords
//!   `[-width/2, width/2)` x `[-height/2, height/2)` so world `+Y` stays up.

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

/// Rounded integer square root of an unsigned 64-bit integer.
#[inline]
const fn isqrt_u64(mut n: u64) -> u64 {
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

/// Saturates a signed 32-bit value to `i16::MIN..=i16::MAX`.
#[inline(always)]
const fn sat16(v: i32) -> i16 {
    if v > i16::MAX as i32 {
        i16::MAX
    } else if v < i16::MIN as i32 {
        i16::MIN
    } else {
        v as i16
    }
}

/// Signed 16.16 fixed-point number with pure-integer trig, roots, and inverse trig.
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
    pub const fn to_int(self) -> i32 {
        self.0 >> 16
    }

    #[inline(always)]
    pub const fn from_ratio(num: i32, den: i32) -> Self {
        if den == 0 {
            return Self::ZERO;
        }
        Self((((num as i64) << 16) / (den as i64)) as i32)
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
    pub const fn clamp(self, lo: Self, hi: Self) -> Self {
        if self.0 < lo.0 {
            lo
        } else if self.0 > hi.0 {
            hi
        } else {
            self
        }
    }

    /// Linear interpolation `self + (other - self) * t` computed in `i64`.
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

    /// Arithmetic floor right shift `floor(v / 2^shift)` implemented with the SH-2
    /// unsigned logical-shift bias trick (`((v ^ 0x8000_0000) >> shift) - (0x8000_0000 >> shift)`).
    #[inline(always)]
    pub const fn floor_shift_i32(v: i32, shift: u32) -> i32 {
        if shift >= 32 {
            return if v < 0 { -1 } else { 0 };
        }
        const BIAS: u32 = 0x8000_0000;
        let shifted = ((v as u32) ^ BIAS) >> shift;
        let bias_shifted = BIAS >> shift;
        shifted.wrapping_sub(bias_shifted) as i32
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
        Self(if q > (i32::MAX as u64) {
            i32::MAX
        } else {
            q as i32
        })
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

    /// Returns `(sin(angle), cos(angle))` for a 256-step full turn.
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

    /// Returns `(sin16(angle), cos16(angle))` for a 65536-step full turn.
    #[inline(always)]
    pub const fn sin_cos16(angle: u16) -> (Self, Self) {
        (Self::sin16(angle), Self::cos16(angle))
    }

    /// Converts `Fix16` radians into a 65536-step full-turn angle without division.
    #[inline(always)]
    pub const fn rad_to_angle16(rad: Self) -> u16 {
        (((rad.0 as i64) * INV_TWO_PI_Q32 + (1i64 << 31)) >> 32) as i32 as u16
    }

    /// Sine of an angle given in `Fix16` radians.
    #[inline(always)]
    pub const fn sin_rad(rad: Self) -> Self {
        Self::sin16(Self::rad_to_angle16(rad))
    }

    /// Cosine of an angle given in `Fix16` radians.
    #[inline(always)]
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

/// 16-bit signed 2D integer vector matching VDP1 screen coordinates.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct Int16Vec2 {
    pub x: i16,
    pub y: i16,
}

impl Int16Vec2 {
    pub const ZERO: Self = Self { x: 0, y: 0 };

    #[inline(always)]
    pub const fn new(x: i16, y: i16) -> Self {
        Self { x, y }
    }
}

/// 2D `Fix16` vector.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct Vec2 {
    pub x: Fix16,
    pub y: Fix16,
}

impl Vec2 {
    pub const ZERO: Self = Self {
        x: Fix16::ZERO,
        y: Fix16::ZERO,
    };

    #[inline(always)]
    pub const fn new(x: Fix16, y: Fix16) -> Self {
        Self { x, y }
    }

    #[inline(always)]
    pub const fn from_ints(x: i32, y: i32) -> Self {
        Self {
            x: Fix16::from_int(x),
            y: Fix16::from_int(y),
        }
    }

    #[inline]
    pub const fn dot(self, rhs: Self) -> Fix16 {
        let sum = (self.x.0 as i64) * (rhs.x.0 as i64) + (self.y.0 as i64) * (rhs.y.0 as i64);
        Fix16((sum >> 16) as i32)
    }

    #[inline(always)]
    pub fn scale(self, s: Fix16) -> Self {
        Self {
            x: self.x * s,
            y: self.y * s,
        }
    }

    #[inline(always)]
    pub const fn len_sq(self) -> Fix16 {
        self.dot(self)
    }

    #[inline]
    const fn len_raw_u64(self) -> u64 {
        let xx = ((self.x.0 as i64) * (self.x.0 as i64)) as u64;
        let yy = ((self.y.0 as i64) * (self.y.0 as i64)) as u64;
        isqrt_u64(xx + yy)
    }

    #[inline]
    pub const fn len(self) -> Fix16 {
        let r = self.len_raw_u64();
        Fix16(if r > (i32::MAX as u64) {
            i32::MAX
        } else {
            r as i32
        })
    }

    #[inline]
    pub const fn normalize(self) -> Self {
        let l = self.len_raw_u64();
        if l == 0 {
            return Self::ZERO;
        }
        let d = l as i64;
        Self {
            x: Fix16((((self.x.0 as i64) << 16) / d) as i32),
            y: Fix16((((self.y.0 as i64) << 16) / d) as i32),
        }
    }

    #[inline]
    pub const fn lerp(self, other: Self, t: Fix16) -> Self {
        Self {
            x: self.x.lerp(other.x, t),
            y: self.y.lerp(other.y, t),
        }
    }
}

impl Add for Vec2 {
    type Output = Self;
    #[inline(always)]
    fn add(self, rhs: Self) -> Self {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

impl AddAssign for Vec2 {
    #[inline(always)]
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
    }
}

impl Sub for Vec2 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

impl SubAssign for Vec2 {
    #[inline(always)]
    fn sub_assign(&mut self, rhs: Self) {
        self.x -= rhs.x;
        self.y -= rhs.y;
    }
}

impl Neg for Vec2 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self {
            x: -self.x,
            y: -self.y,
        }
    }
}

/// 3D `Fix16` vector.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct Vec3 {
    pub x: Fix16,
    pub y: Fix16,
    pub z: Fix16,
}

impl Vec3 {
    pub const ZERO: Self = Self {
        x: Fix16::ZERO,
        y: Fix16::ZERO,
        z: Fix16::ZERO,
    };
    pub const UNIT_X: Self = Self {
        x: Fix16::ONE,
        y: Fix16::ZERO,
        z: Fix16::ZERO,
    };
    pub const UNIT_Y: Self = Self {
        x: Fix16::ZERO,
        y: Fix16::ONE,
        z: Fix16::ZERO,
    };
    pub const UNIT_Z: Self = Self {
        x: Fix16::ZERO,
        y: Fix16::ZERO,
        z: Fix16::ONE,
    };

    #[inline(always)]
    pub const fn new(x: Fix16, y: Fix16, z: Fix16) -> Self {
        Self { x, y, z }
    }

    #[inline(always)]
    pub const fn from_ints(x: i32, y: i32, z: i32) -> Self {
        Self {
            x: Fix16::from_int(x),
            y: Fix16::from_int(y),
            z: Fix16::from_int(z),
        }
    }

    #[inline]
    pub const fn dot(self, rhs: Self) -> Fix16 {
        let sum = (self.x.0 as i64) * (rhs.x.0 as i64)
            + (self.y.0 as i64) * (rhs.y.0 as i64)
            + (self.z.0 as i64) * (rhs.z.0 as i64);
        Fix16((sum >> 16) as i32)
    }

    #[inline]
    pub const fn cross(self, rhs: Self) -> Self {
        let x = (self.y.0 as i64) * (rhs.z.0 as i64) - (self.z.0 as i64) * (rhs.y.0 as i64);
        let y = (self.z.0 as i64) * (rhs.x.0 as i64) - (self.x.0 as i64) * (rhs.z.0 as i64);
        let z = (self.x.0 as i64) * (rhs.y.0 as i64) - (self.y.0 as i64) * (rhs.x.0 as i64);
        Self {
            x: Fix16((x >> 16) as i32),
            y: Fix16((y >> 16) as i32),
            z: Fix16((z >> 16) as i32),
        }
    }

    #[inline(always)]
    pub fn scale(self, s: Fix16) -> Self {
        Self {
            x: self.x * s,
            y: self.y * s,
            z: self.z * s,
        }
    }

    #[inline(always)]
    pub const fn len_sq(self) -> Fix16 {
        self.dot(self)
    }

    #[inline]
    const fn len_raw_u64(self) -> u64 {
        let xx = ((self.x.0 as i64) * (self.x.0 as i64)) as u64;
        let yy = ((self.y.0 as i64) * (self.y.0 as i64)) as u64;
        let zz = ((self.z.0 as i64) * (self.z.0 as i64)) as u64;
        isqrt_u64(xx + yy + zz)
    }

    #[inline]
    pub const fn len(self) -> Fix16 {
        let r = self.len_raw_u64();
        Fix16(if r > (i32::MAX as u64) {
            i32::MAX
        } else {
            r as i32
        })
    }

    #[inline]
    pub const fn normalize(self) -> Self {
        let l = self.len_raw_u64();
        if l == 0 {
            return Self::ZERO;
        }
        let d = l as i64;
        Self {
            x: Fix16((((self.x.0 as i64) << 16) / d) as i32),
            y: Fix16((((self.y.0 as i64) << 16) / d) as i32),
            z: Fix16((((self.z.0 as i64) << 16) / d) as i32),
        }
    }

    #[inline]
    pub const fn lerp(self, other: Self, t: Fix16) -> Self {
        Self {
            x: self.x.lerp(other.x, t),
            y: self.y.lerp(other.y, t),
            z: self.z.lerp(other.z, t),
        }
    }
}

impl Add for Vec3 {
    type Output = Self;
    #[inline(always)]
    fn add(self, rhs: Self) -> Self {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
            z: self.z + rhs.z,
        }
    }
}

impl AddAssign for Vec3 {
    #[inline(always)]
    fn add_assign(&mut self, rhs: Self) {
        self.x += rhs.x;
        self.y += rhs.y;
        self.z += rhs.z;
    }
}

impl Sub for Vec3 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, rhs: Self) -> Self {
        Self {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
            z: self.z - rhs.z,
        }
    }
}

impl SubAssign for Vec3 {
    #[inline(always)]
    fn sub_assign(&mut self, rhs: Self) {
        self.x -= rhs.x;
        self.y -= rhs.y;
        self.z -= rhs.z;
    }
}

impl Neg for Vec3 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self {
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }
}

/// Row-major 3x3 fixed-point matrix (`m[row][col]`) acting on column vectors as `m * v`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Mat33 {
    pub m: [[Fix16; 3]; 3],
}

impl Default for Mat33 {
    #[inline(always)]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat33 {
    pub const ZERO: Self = Self {
        m: [[Fix16::ZERO; 3]; 3],
    };

    pub const IDENTITY: Self = Self {
        m: [
            [Fix16::ONE, Fix16::ZERO, Fix16::ZERO],
            [Fix16::ZERO, Fix16::ONE, Fix16::ZERO],
            [Fix16::ZERO, Fix16::ZERO, Fix16::ONE],
        ],
    };

    #[inline(always)]
    pub const fn from_scale(sx: Fix16, sy: Fix16, sz: Fix16) -> Self {
        Self {
            m: [
                [sx, Fix16::ZERO, Fix16::ZERO],
                [Fix16::ZERO, sy, Fix16::ZERO],
                [Fix16::ZERO, Fix16::ZERO, sz],
            ],
        }
    }

    #[inline]
    pub const fn from_rotate_x(angle: u8) -> Self {
        let s = Fix16::sin(angle);
        let c = Fix16::cos(angle);
        Self {
            m: [
                [Fix16::ONE, Fix16::ZERO, Fix16::ZERO],
                [Fix16::ZERO, c, Fix16(-s.0)],
                [Fix16::ZERO, s, c],
            ],
        }
    }

    #[inline]
    pub const fn from_rotate_y(angle: u8) -> Self {
        let s = Fix16::sin(angle);
        let c = Fix16::cos(angle);
        Self {
            m: [
                [c, Fix16::ZERO, s],
                [Fix16::ZERO, Fix16::ONE, Fix16::ZERO],
                [Fix16(-s.0), Fix16::ZERO, c],
            ],
        }
    }

    #[inline]
    pub const fn from_rotate_z(angle: u8) -> Self {
        let s = Fix16::sin(angle);
        let c = Fix16::cos(angle);
        Self {
            m: [
                [c, Fix16(-s.0), Fix16::ZERO],
                [s, c, Fix16::ZERO],
                [Fix16::ZERO, Fix16::ZERO, Fix16::ONE],
            ],
        }
    }

    #[inline]
    pub const fn from_rotate_x16(angle: u16) -> Self {
        let s = Fix16::sin16(angle);
        let c = Fix16::cos16(angle);
        Self {
            m: [
                [Fix16::ONE, Fix16::ZERO, Fix16::ZERO],
                [Fix16::ZERO, c, Fix16(-s.0)],
                [Fix16::ZERO, s, c],
            ],
        }
    }

    #[inline]
    pub const fn from_rotate_y16(angle: u16) -> Self {
        let s = Fix16::sin16(angle);
        let c = Fix16::cos16(angle);
        Self {
            m: [
                [c, Fix16::ZERO, s],
                [Fix16::ZERO, Fix16::ONE, Fix16::ZERO],
                [Fix16(-s.0), Fix16::ZERO, c],
            ],
        }
    }

    #[inline]
    pub const fn from_rotate_z16(angle: u16) -> Self {
        let s = Fix16::sin16(angle);
        let c = Fix16::cos16(angle);
        Self {
            m: [
                [c, Fix16(-s.0), Fix16::ZERO],
                [s, c, Fix16::ZERO],
                [Fix16::ZERO, Fix16::ZERO, Fix16::ONE],
            ],
        }
    }

    /// Euler rotation applied in X, then Y, then Z order (`Rz * Ry * Rx`).
    #[inline]
    pub const fn from_euler_xyz(rx: u8, ry: u8, rz: u8) -> Self {
        Self::from_rotate_z(rz)
            .mul_mat33(Self::from_rotate_y(ry))
            .mul_mat33(Self::from_rotate_x(rx))
    }

    #[inline]
    pub const fn transpose(self) -> Self {
        Self {
            m: [
                [self.m[0][0], self.m[1][0], self.m[2][0]],
                [self.m[0][1], self.m[1][1], self.m[2][1]],
                [self.m[0][2], self.m[1][2], self.m[2][2]],
            ],
        }
    }

    #[inline]
    pub const fn mul_mat33(self, rhs: Self) -> Self {
        let mut out = [[Fix16::ZERO; 3]; 3];
        let mut r = 0;
        while r < 3 {
            let mut c = 0;
            while c < 3 {
                let sum = (self.m[r][0].0 as i64) * (rhs.m[0][c].0 as i64)
                    + (self.m[r][1].0 as i64) * (rhs.m[1][c].0 as i64)
                    + (self.m[r][2].0 as i64) * (rhs.m[2][c].0 as i64);
                out[r][c] = Fix16((sum >> 16) as i32);
                c += 1;
            }
            r += 1;
        }
        Self { m: out }
    }

    #[inline]
    pub const fn mul_vec3(self, v: Vec3) -> Vec3 {
        let x = (self.m[0][0].0 as i64) * (v.x.0 as i64)
            + (self.m[0][1].0 as i64) * (v.y.0 as i64)
            + (self.m[0][2].0 as i64) * (v.z.0 as i64);
        let y = (self.m[1][0].0 as i64) * (v.x.0 as i64)
            + (self.m[1][1].0 as i64) * (v.y.0 as i64)
            + (self.m[1][2].0 as i64) * (v.z.0 as i64);
        let z = (self.m[2][0].0 as i64) * (v.x.0 as i64)
            + (self.m[2][1].0 as i64) * (v.y.0 as i64)
            + (self.m[2][2].0 as i64) * (v.z.0 as i64);
        Vec3::new(
            Fix16((x >> 16) as i32),
            Fix16((y >> 16) as i32),
            Fix16((z >> 16) as i32),
        )
    }
}

impl Mul<Mat33> for Mat33 {
    type Output = Mat33;
    #[inline(always)]
    fn mul(self, rhs: Mat33) -> Mat33 {
        self.mul_mat33(rhs)
    }
}

impl Mul<Vec3> for Mat33 {
    type Output = Vec3;
    #[inline(always)]
    fn mul(self, rhs: Vec3) -> Vec3 {
        self.mul_vec3(rhs)
    }
}

/// 4x3 affine transform (`rot * p + trans` for points, `rot * v` for directions).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Mat43 {
    pub rot: Mat33,
    pub trans: Vec3,
}

impl Default for Mat43 {
    #[inline(always)]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat43 {
    pub const IDENTITY: Self = Self {
        rot: Mat33::IDENTITY,
        trans: Vec3::ZERO,
    };

    #[inline(always)]
    pub const fn from_translation(trans: Vec3) -> Self {
        Self {
            rot: Mat33::IDENTITY,
            trans,
        }
    }

    #[inline(always)]
    pub const fn from_rot_trans(rot: Mat33, trans: Vec3) -> Self {
        Self { rot, trans }
    }

    #[inline]
    pub const fn mul_mat43(self, rhs: Self) -> Self {
        let rt = self.rot.mul_vec3(rhs.trans);
        Self {
            rot: self.rot.mul_mat33(rhs.rot),
            trans: Vec3::new(
                Fix16(rt.x.0.wrapping_add(self.trans.x.0)),
                Fix16(rt.y.0.wrapping_add(self.trans.y.0)),
                Fix16(rt.z.0.wrapping_add(self.trans.z.0)),
            ),
        }
    }

    #[inline]
    pub const fn transform_point(self, p: Vec3) -> Vec3 {
        let r = self.rot.mul_vec3(p);
        Vec3::new(
            Fix16(r.x.0.wrapping_add(self.trans.x.0)),
            Fix16(r.y.0.wrapping_add(self.trans.y.0)),
            Fix16(r.z.0.wrapping_add(self.trans.z.0)),
        )
    }

    #[inline(always)]
    pub const fn transform_vec(self, v: Vec3) -> Vec3 {
        self.rot.mul_vec3(v)
    }

    /// Rigid inverse assuming `self.rot` is orthonormal (`R^T`, `-(R^T * trans)`).
    #[inline]
    pub const fn inverse_rigid(self) -> Self {
        let inv_rot = self.rot.transpose();
        let t = inv_rot.mul_vec3(self.trans);
        Self {
            rot: inv_rot,
            trans: Vec3::new(
                Fix16(t.x.0.wrapping_neg()),
                Fix16(t.y.0.wrapping_neg()),
                Fix16(t.z.0.wrapping_neg()),
            ),
        }
    }
}

impl Mul<Mat43> for Mat43 {
    type Output = Mat43;
    #[inline(always)]
    fn mul(self, rhs: Mat43) -> Mat43 {
        self.mul_mat43(rhs)
    }
}

/// Row-major 4x4 fixed-point matrix acting on column vectors `[x, y, z, 1]^T`.
///
/// Uses a left-handed view convention (`+X` right, `+Y` up, `+Z` forward into the screen)
/// so points in front of the camera satisfy `z_view > near_z` and `w_clip > 0`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Mat4 {
    pub m: [[Fix16; 4]; 4],
}

impl Default for Mat4 {
    #[inline(always)]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat4 {
    pub const IDENTITY: Self = Self {
        m: [
            [Fix16::ONE, Fix16::ZERO, Fix16::ZERO, Fix16::ZERO],
            [Fix16::ZERO, Fix16::ONE, Fix16::ZERO, Fix16::ZERO],
            [Fix16::ZERO, Fix16::ZERO, Fix16::ONE, Fix16::ZERO],
            [Fix16::ZERO, Fix16::ZERO, Fix16::ZERO, Fix16::ONE],
        ],
    };

    /// Builds a view matrix mapping `target - eye` to `+Z` (into the screen),
    /// `+Y` to camera up, and `+X` to camera right.
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let mut forward = (target - eye).normalize();
        if forward == Vec3::ZERO {
            forward = Vec3::UNIT_Z;
        }
        let mut right = up.cross(forward).normalize();
        if right == Vec3::ZERO {
            let fallback = if forward.x.abs().0 < Fix16::HALF.0 {
                Vec3::UNIT_X
            } else {
                Vec3::UNIT_Y
            };
            right = fallback.cross(forward).normalize();
        }
        let cam_up = forward.cross(right).normalize();
        Self {
            m: [
                [right.x, right.y, right.z, -right.dot(eye)],
                [cam_up.x, cam_up.y, cam_up.z, -cam_up.dot(eye)],
                [forward.x, forward.y, forward.z, -forward.dot(eye)],
                [Fix16::ZERO, Fix16::ZERO, Fix16::ZERO, Fix16::ONE],
            ],
        }
    }

    /// Builds a left-handed perspective projection matrix for `+Z` forward view space.
    ///
    /// Maps `z_view = near_z` to `z_ndc = 0`, `z_view = far_z` to `z_ndc = 1`, and sets
    /// `w_clip = z_view`. Pair with VDP1 screen projection `sx = cx + x_ndc * half_w`,
    /// `sy = cy - y_ndc * half_h` so world `+Y` points upward.
    pub fn perspective(fov_y_rad: Fix16, aspect: Fix16, near_z: Fix16, far_z: Fix16) -> Self {
        let half_fov = Fix16(fov_y_rad.0 >> 1);
        let a = Fix16::rad_to_angle16(half_fov);
        let s = Fix16::sin16(a);
        let c = Fix16::cos16(a);
        let f = if s.0 == 0 {
            Fix16::ONE
        } else {
            Fix16((((c.0 as i64) << 16) / (s.0 as i64)) as i32)
        };
        let fx = if aspect.0 == 0 {
            f
        } else {
            Fix16((((f.0 as i64) << 16) / (aspect.0 as i64)) as i32)
        };
        let depth = (far_z.0 as i64) - (near_z.0 as i64);
        let (a_z, b_z) = if depth == 0 {
            (Fix16::ONE, Fix16::ZERO)
        } else {
            let az = Fix16((((far_z.0 as i64) << 16) / depth) as i32);
            let bz = Fix16((-((far_z.0 as i64) * (near_z.0 as i64)) / depth) as i32);
            (az, bz)
        };
        Self {
            m: [
                [fx, Fix16::ZERO, Fix16::ZERO, Fix16::ZERO],
                [Fix16::ZERO, f, Fix16::ZERO, Fix16::ZERO],
                [Fix16::ZERO, Fix16::ZERO, a_z, b_z],
                [Fix16::ZERO, Fix16::ZERO, Fix16::ONE, Fix16::ZERO],
            ],
        }
    }

    #[inline]
    pub const fn mul_mat4(self, rhs: Self) -> Self {
        let mut out = [[Fix16::ZERO; 4]; 4];
        let mut r = 0;
        while r < 4 {
            let mut c = 0;
            while c < 4 {
                let sum = (self.m[r][0].0 as i64) * (rhs.m[0][c].0 as i64)
                    + (self.m[r][1].0 as i64) * (rhs.m[1][c].0 as i64)
                    + (self.m[r][2].0 as i64) * (rhs.m[2][c].0 as i64)
                    + (self.m[r][3].0 as i64) * (rhs.m[3][c].0 as i64);
                out[r][c] = Fix16((sum >> 16) as i32);
                c += 1;
            }
            r += 1;
        }
        Self { m: out }
    }

    #[inline]
    pub const fn mul_mat43(self, rhs: Mat43) -> Self {
        let mut out = [[Fix16::ZERO; 4]; 4];
        let mut r = 0;
        while r < 4 {
            let mut c = 0;
            while c < 3 {
                let sum = (self.m[r][0].0 as i64) * (rhs.rot.m[0][c].0 as i64)
                    + (self.m[r][1].0 as i64) * (rhs.rot.m[1][c].0 as i64)
                    + (self.m[r][2].0 as i64) * (rhs.rot.m[2][c].0 as i64);
                out[r][c] = Fix16((sum >> 16) as i32);
                c += 1;
            }
            let tx = (self.m[r][0].0 as i64) * (rhs.trans.x.0 as i64)
                + (self.m[r][1].0 as i64) * (rhs.trans.y.0 as i64)
                + (self.m[r][2].0 as i64) * (rhs.trans.z.0 as i64)
                + ((self.m[r][3].0 as i64) << 16);
            out[r][3] = Fix16((tx >> 16) as i32);
            r += 1;
        }
        Self { m: out }
    }

    /// Multiplies `self` by `[p.x, p.y, p.z, 1]^T`, returning clip-space `(x, y, z, w)`.
    #[inline]
    pub fn transform_point_clip(&self, p: Vec3) -> (Fix16, Fix16, Fix16, Fix16) {
        let row = |r: usize| -> Fix16 {
            let sum = (self.m[r][0].0 as i64) * (p.x.0 as i64)
                + (self.m[r][1].0 as i64) * (p.y.0 as i64)
                + (self.m[r][2].0 as i64) * (p.z.0 as i64)
                + ((self.m[r][3].0 as i64) << 16);
            Fix16((sum >> 16) as i32)
        };
        (row(0), row(1), row(2), row(3))
    }
}

impl Mul<Mat4> for Mat4 {
    type Output = Mat4;
    #[inline(always)]
    fn mul(self, rhs: Mat4) -> Mat4 {
        self.mul_mat4(rhs)
    }
}

/// Pure `Fix16` unit quaternion (`w` scalar, `(x, y, z)` vector part).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Quat {
    pub w: Fix16,
    pub x: Fix16,
    pub y: Fix16,
    pub z: Fix16,
}

impl Default for Quat {
    #[inline(always)]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        w: Fix16::ONE,
        x: Fix16::ZERO,
        y: Fix16::ZERO,
        z: Fix16::ZERO,
    };

    #[inline(always)]
    pub const fn new(w: Fix16, x: Fix16, y: Fix16, z: Fix16) -> Self {
        Self { w, x, y, z }
    }

    #[inline]
    pub fn from_axis_angle(axis: Vec3, angle_rad: Fix16) -> Self {
        let n = axis.normalize();
        if n == Vec3::ZERO {
            return Self::IDENTITY;
        }
        let half = Fix16(angle_rad.0 >> 1);
        let s = Fix16::sin_rad(half);
        let c = Fix16::cos_rad(half);
        Self::new(c, n.x * s, n.y * s, n.z * s)
    }

    /// Builds a quaternion from 256-step Euler angles applied in X, Y, Z order (`Rz * Ry * Rx`).
    #[inline]
    pub fn from_euler_xyz(rx: u8, ry: u8, rz: u8) -> Self {
        let hx = (rx as u16) << 7;
        let hy = (ry as u16) << 7;
        let hz = (rz as u16) << 7;
        let qx = Self::new(Fix16::cos16(hx), Fix16::sin16(hx), Fix16::ZERO, Fix16::ZERO);
        let qy = Self::new(Fix16::cos16(hy), Fix16::ZERO, Fix16::sin16(hy), Fix16::ZERO);
        let qz = Self::new(Fix16::cos16(hz), Fix16::ZERO, Fix16::ZERO, Fix16::sin16(hz));
        qz.mul(qy).mul(qx)
    }

    #[inline]
    pub const fn dot(self, rhs: Self) -> Fix16 {
        let sum = (self.w.0 as i64) * (rhs.w.0 as i64)
            + (self.x.0 as i64) * (rhs.x.0 as i64)
            + (self.y.0 as i64) * (rhs.y.0 as i64)
            + (self.z.0 as i64) * (rhs.z.0 as i64);
        Fix16((sum >> 16) as i32)
    }

    #[inline]
    const fn norm_raw_u64(self) -> u64 {
        let ww = ((self.w.0 as i64) * (self.w.0 as i64)) as u64;
        let xx = ((self.x.0 as i64) * (self.x.0 as i64)) as u64;
        let yy = ((self.y.0 as i64) * (self.y.0 as i64)) as u64;
        let zz = ((self.z.0 as i64) * (self.z.0 as i64)) as u64;
        isqrt_u64(ww.saturating_add(xx).saturating_add(yy).saturating_add(zz))
    }

    #[inline]
    pub const fn normalize(self) -> Self {
        let n = self.norm_raw_u64();
        if n == 0 {
            return Self::IDENTITY;
        }
        let d = n as i64;
        Self {
            w: Fix16((((self.w.0 as i64) << 16) / d) as i32),
            x: Fix16((((self.x.0 as i64) << 16) / d) as i32),
            y: Fix16((((self.y.0 as i64) << 16) / d) as i32),
            z: Fix16((((self.z.0 as i64) << 16) / d) as i32),
        }
    }

    #[inline(always)]
    pub const fn conjugate(self) -> Self {
        Self {
            w: self.w,
            x: Fix16(self.x.0.wrapping_neg()),
            y: Fix16(self.y.0.wrapping_neg()),
            z: Fix16(self.z.0.wrapping_neg()),
        }
    }

    #[inline]
    pub const fn mul(self, rhs: Self) -> Self {
        let sw = self.w.0 as i64;
        let sx = self.x.0 as i64;
        let sy = self.y.0 as i64;
        let sz = self.z.0 as i64;
        let rw = rhs.w.0 as i64;
        let rx = rhs.x.0 as i64;
        let ry = rhs.y.0 as i64;
        let rz = rhs.z.0 as i64;
        Self {
            w: Fix16(((sw * rw - sx * rx - sy * ry - sz * rz) >> 16) as i32),
            x: Fix16(((sw * rx + sx * rw + sy * rz - sz * ry) >> 16) as i32),
            y: Fix16(((sw * ry - sx * rz + sy * rw + sz * rx) >> 16) as i32),
            z: Fix16(((sw * rz + sx * ry - sy * rx + sz * rw) >> 16) as i32),
        }
    }

    #[inline]
    pub fn rotate_vec3(self, v: Vec3) -> Vec3 {
        let u = Vec3::new(self.x, self.y, self.z);
        let uv = u.cross(v);
        let t = Vec3::new(
            Fix16(uv.x.0.wrapping_shl(1)),
            Fix16(uv.y.0.wrapping_shl(1)),
            Fix16(uv.z.0.wrapping_shl(1)),
        );
        v + t.scale(self.w) + u.cross(t)
    }

    #[inline]
    pub fn nlerp(self, rhs: Self, t: Fix16) -> Self {
        let target = if self.dot(rhs).0 < 0 { -rhs } else { rhs };
        Self {
            w: self.w.lerp(target.w, t),
            x: self.x.lerp(target.x, t),
            y: self.y.lerp(target.y, t),
            z: self.z.lerp(target.z, t),
        }
        .normalize()
    }

    pub fn slerp(self, rhs: Self, t: Fix16) -> Self {
        let raw_dot = self.dot(rhs);
        let (target, cos_theta) = if raw_dot.0 < 0 {
            (-rhs, Fix16(raw_dot.0.wrapping_neg()))
        } else {
            (rhs, raw_dot)
        };
        if cos_theta.0 > 65_200 {
            return self.nlerp(target, t);
        }
        let theta = cos_theta.acos();
        let sin_theta = Fix16::sin_rad(theta);
        if sin_theta.0 <= 16 {
            return self.nlerp(target, t);
        }
        let w0 = Fix16::sin_rad((Fix16::ONE - t) * theta) / sin_theta;
        let w1 = Fix16::sin_rad(t * theta) / sin_theta;
        let combine = |a: Fix16, b: Fix16| {
            Fix16((((a.0 as i64) * (w0.0 as i64) + (b.0 as i64) * (w1.0 as i64)) >> 16) as i32)
        };
        Self {
            w: combine(self.w, target.w),
            x: combine(self.x, target.x),
            y: combine(self.y, target.y),
            z: combine(self.z, target.z),
        }
        .normalize()
    }

    #[inline]
    pub const fn to_mat33(self) -> Mat33 {
        let w = self.w.0 as i64;
        let x = self.x.0 as i64;
        let y = self.y.0 as i64;
        let z = self.z.0 as i64;
        let xx2 = ((x * x) >> 15) as i32;
        let yy2 = ((y * y) >> 15) as i32;
        let zz2 = ((z * z) >> 15) as i32;
        let xy2 = ((x * y) >> 15) as i32;
        let xz2 = ((x * z) >> 15) as i32;
        let yz2 = ((y * z) >> 15) as i32;
        let wx2 = ((w * x) >> 15) as i32;
        let wy2 = ((w * y) >> 15) as i32;
        let wz2 = ((w * z) >> 15) as i32;
        let one = Fix16::ONE.0;
        Mat33 {
            m: [
                [
                    Fix16(one - yy2 - zz2),
                    Fix16(xy2 - wz2),
                    Fix16(xz2 + wy2),
                ],
                [
                    Fix16(xy2 + wz2),
                    Fix16(one - xx2 - zz2),
                    Fix16(yz2 - wx2),
                ],
                [
                    Fix16(xz2 - wy2),
                    Fix16(yz2 + wx2),
                    Fix16(one - xx2 - yy2),
                ],
            ],
        }
    }

    #[inline(always)]
    pub const fn to_mat43(self) -> Mat43 {
        Mat43::from_rot_trans(self.to_mat33(), Vec3::ZERO)
    }
}

impl Mul<Quat> for Quat {
    type Output = Quat;
    #[inline(always)]
    fn mul(self, rhs: Quat) -> Quat {
        Quat::mul(self, rhs)
    }
}

impl Neg for Quat {
    type Output = Quat;
    #[inline(always)]
    fn neg(self) -> Quat {
        Self {
            w: -self.w,
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }
}

/// 15-bit Saturn RGB1555 color (`1BBBBBGGGGGRRRRR`).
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
    pub const YELLOW: Self = Self::from_rgb(31, 31, 0);
    pub const CYAN: Self = Self::from_rgb(0, 31, 31);
    pub const MAGENTA: Self = Self::from_rgb(31, 0, 31);

    #[inline(always)]
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self(
            0x8000
                | (((b as u16) & 0x1F) << 10)
                | (((g as u16) & 0x1F) << 5)
                | ((r as u16) & 0x1F),
        )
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

    /// Scales brightness by a `Fix16` factor, clamping each channel to `0..=31`.
    #[inline]
    pub const fn shade(self, factor: Fix16) -> Self {
        const fn scale_ch(ch: u8, factor_raw: i32) -> u8 {
            if factor_raw <= 0 {
                return 0;
            }
            let scaled = ((ch as i64) * (factor_raw as i64)) >> 16;
            if scaled >= 31 { 31 } else { scaled as u8 }
        }
        Self::from_rgb(
            scale_ch(self.r(), factor.0),
            scale_ch(self.g(), factor.0),
            scale_ch(self.b(), factor.0),
        )
    }

    /// Linearly blends between `self` and `other` with `t` clamped to `0..=1`.
    #[inline]
    pub const fn lerp(self, other: Self, t: Fix16) -> Self {
        const fn lerp_ch(a: u8, b: u8, tc: i64) -> u8 {
            let av = a as i64;
            let bv = b as i64;
            let v = av + (((bv - av) * tc) >> 16);
            if v <= 0 {
                0
            } else if v >= 31 {
                31
            } else {
                v as u8
            }
        }
        let tc = t.clamp(Fix16::ZERO, Fix16::ONE).0 as i64;
        Self::from_rgb(
            lerp_ch(self.r(), other.r(), tc),
            lerp_ch(self.g(), other.g(), tc),
            lerp_ch(self.b(), other.b(), tc),
        )
    }
}

/// Signed 4.12 rotation matrix compatible with PS1 GTE `MVMVA` math.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct GteMatrix {
    pub m: [[i16; 3]; 3],
}

impl GteMatrix {
    pub const IDENTITY: Self = Self {
        m: [[4096, 0, 0], [0, 4096, 0], [0, 0, 4096]],
    };

    /// Bit-exact PS1 GTE `MVMVA` 4.12 matrix multiplication (`sf = 1`, `lm = 0`).
    ///
    /// Splits each `i16 * i16` product using [`Fix16::floor_shift_i32`] and carries the
    /// low 12 bits so even extreme `(-32768) * (-32768)` products never overflow `i32`,
    /// then saturates each element to `i16::MIN..=i16::MAX`.
    pub fn mul_rot(&self, rhs: &Self) -> Self {
        let mut out = [[0i16; 3]; 3];
        let mut r = 0;
        while r < 3 {
            let mut c = 0;
            while c < 3 {
                let p0 = (self.m[r][0] as i32) * (rhs.m[0][c] as i32);
                let p1 = (self.m[r][1] as i32) * (rhs.m[1][c] as i32);
                let p2 = (self.m[r][2] as i32) * (rhs.m[2][c] as i32);

                let hi = Fix16::floor_shift_i32(p0, 12)
                    + Fix16::floor_shift_i32(p1, 12)
                    + Fix16::floor_shift_i32(p2, 12);
                let lo_carry = ((p0 & 0x0FFF) + (p1 & 0x0FFF) + (p2 & 0x0FFF)) >> 12;
                out[r][c] = sat16(hi + lo_carry);
                c += 1;
            }
            r += 1;
        }
        Self { m: out }
    }
}

#[cfg(feature = "saturn")]
mod saturn_conv {
    use super::{Fix16, GteMatrix, Int16Vec2, Mat33, Mat43, Quat, Rgb1555, Vec2, Vec3};
    use yaul::gamemath as ym;

    impl From<Fix16> for ym::Fix16 {
        #[inline(always)]
        fn from(v: Fix16) -> Self {
            Self(v.0)
        }
    }

    impl From<ym::Fix16> for Fix16 {
        #[inline(always)]
        fn from(v: ym::Fix16) -> Self {
            Self(v.0)
        }
    }

    impl From<Int16Vec2> for ym::Int16Vec2 {
        #[inline(always)]
        fn from(v: Int16Vec2) -> Self {
            Self::new(v.x, v.y)
        }
    }

    impl From<ym::Int16Vec2> for Int16Vec2 {
        #[inline(always)]
        fn from(v: ym::Int16Vec2) -> Self {
            Self::new(v.x, v.y)
        }
    }

    impl From<Vec2> for ym::Vec2 {
        #[inline(always)]
        fn from(v: Vec2) -> Self {
            Self::new(v.x.into(), v.y.into())
        }
    }

    impl From<ym::Vec2> for Vec2 {
        #[inline(always)]
        fn from(v: ym::Vec2) -> Self {
            Self::new(v.x.into(), v.y.into())
        }
    }

    impl From<Vec3> for ym::Vec3 {
        #[inline(always)]
        fn from(v: Vec3) -> Self {
            Self::new(v.x.into(), v.y.into(), v.z.into())
        }
    }

    impl From<ym::Vec3> for Vec3 {
        #[inline(always)]
        fn from(v: ym::Vec3) -> Self {
            Self::new(v.x.into(), v.y.into(), v.z.into())
        }
    }

    impl From<Mat33> for ym::Mat33 {
        #[inline]
        fn from(mat: Mat33) -> Self {
            Self {
                m: [
                    [mat.m[0][0].into(), mat.m[0][1].into(), mat.m[0][2].into()],
                    [mat.m[1][0].into(), mat.m[1][1].into(), mat.m[1][2].into()],
                    [mat.m[2][0].into(), mat.m[2][1].into(), mat.m[2][2].into()],
                ],
            }
        }
    }

    impl From<ym::Mat33> for Mat33 {
        #[inline]
        fn from(mat: ym::Mat33) -> Self {
            Self {
                m: [
                    [mat.m[0][0].into(), mat.m[0][1].into(), mat.m[0][2].into()],
                    [mat.m[1][0].into(), mat.m[1][1].into(), mat.m[1][2].into()],
                    [mat.m[2][0].into(), mat.m[2][1].into(), mat.m[2][2].into()],
                ],
            }
        }
    }

    impl From<Mat43> for ym::Mat43 {
        #[inline(always)]
        fn from(mat: Mat43) -> Self {
            Self::new(mat.rot.into(), mat.trans.into())
        }
    }

    impl From<ym::Mat43> for Mat43 {
        #[inline(always)]
        fn from(mat: ym::Mat43) -> Self {
            Self::from_rot_trans(mat.rot.into(), mat.trans.into())
        }
    }

    impl From<Quat> for ym::Quat {
        #[inline(always)]
        fn from(q: Quat) -> Self {
            Self::new(q.x.into(), q.y.into(), q.z.into(), q.w.into())
        }
    }

    impl From<ym::Quat> for Quat {
        #[inline(always)]
        fn from(q: ym::Quat) -> Self {
            Self::new(q.w.into(), q.x.into(), q.y.into(), q.z.into())
        }
    }

    impl From<Rgb1555> for ym::Rgb1555 {
        #[inline(always)]
        fn from(c: Rgb1555) -> Self {
            Self(c.0)
        }
    }

    impl From<ym::Rgb1555> for Rgb1555 {
        #[inline(always)]
        fn from(c: ym::Rgb1555) -> Self {
            Self(c.0)
        }
    }

    impl From<GteMatrix> for ym::GteMatrix {
        #[inline(always)]
        fn from(mat: GteMatrix) -> Self {
            Self { m: mat.m }
        }
    }

    impl From<ym::GteMatrix> for GteMatrix {
        #[inline(always)]
        fn from(mat: ym::GteMatrix) -> Self {
            Self { m: mat.m }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: Fix16, b: Fix16, tol_raw: i32) -> bool {
        (a.0 as i64 - b.0 as i64).abs() <= tol_raw as i64
    }

    #[test]
    fn fix16_sqrt_and_inv_sqrt() {
        assert_eq!(Fix16::from_int(4).sqrt(), Fix16::from_int(2));
        assert_eq!(Fix16::from_int(9).sqrt(), Fix16::from_int(3));
        assert_eq!(Fix16::ZERO.sqrt(), Fix16::ZERO);
        assert_eq!(Fix16::from_int(-5).sqrt(), Fix16::ZERO);
        assert!(approx(Fix16::from_int(2).sqrt(), Fix16::from_raw(92_682), 2));
        assert!(approx(Fix16::from_int(4).inv_sqrt(), Fix16::HALF, 2));
        assert_eq!(Fix16::from_int(-1).inv_sqrt(), Fix16::ZERO);
    }

    #[test]
    fn fix16_trig_and_atan2() {
        assert_eq!(Fix16::sin(0), Fix16::ZERO);
        assert_eq!(Fix16::cos(0), Fix16::ONE);
        assert_eq!(Fix16::sin(64), Fix16::ONE);
        assert_eq!(Fix16::cos(64), Fix16::ZERO);
        assert_eq!(Fix16::sin(192), -Fix16::ONE);
        assert_eq!(Fix16::sin_cos(64), (Fix16::ONE, Fix16::ZERO));
        assert_eq!(Fix16::sin16(0), Fix16::ZERO);
        assert_eq!(Fix16::sin16(16384), Fix16::ONE);
        assert_eq!(Fix16::cos16(16384), Fix16::ZERO);
        let (s, c) = Fix16::sin_cos16(8192);
        assert!(approx(s, c, 2));
        assert!(approx(s * s + c * c, Fix16::ONE, 16));

        assert!(approx(Fix16::atan2(Fix16::ONE, Fix16::ONE), Fix16::from_raw(51_472), 64));
        assert!(approx(Fix16::atan2(Fix16::ONE, Fix16::ZERO), Fix16::HALF_PI, 4));
        assert!(approx(Fix16::atan2(-Fix16::ONE, Fix16::ZERO), -Fix16::HALF_PI, 4));
        assert!(approx(Fix16::atan2(Fix16::ZERO, -Fix16::ONE), Fix16::PI, 4));
        assert!(approx(
            Fix16::atan2(-Fix16::ONE, -Fix16::ONE),
            -Fix16::from_raw(154_415),
            64
        ));
        assert_eq!(Fix16::atan2(Fix16::ZERO, Fix16::ZERO), Fix16::ZERO);
    }

    #[test]
    fn fix16_floor_shift_i32_edge_cases() {
        assert_eq!(Fix16::floor_shift_i32(0, 12), 0);
        assert_eq!(Fix16::floor_shift_i32(4096, 12), 1);
        assert_eq!(Fix16::floor_shift_i32(4095, 12), 0);
        assert_eq!(Fix16::floor_shift_i32(-1, 12), -1);
        assert_eq!(Fix16::floor_shift_i32(-4096, 12), -1);
        assert_eq!(Fix16::floor_shift_i32(-4097, 12), -2);
        assert_eq!(Fix16::floor_shift_i32(i32::MIN, 12), -(1 << 19));
        assert_eq!(Fix16::floor_shift_i32(i32::MAX, 12), (1 << 19) - 1);
        assert_eq!(Fix16::floor_shift_i32(i32::MIN, 31), -1);
        assert_eq!(Fix16::floor_shift_i32(i32::MAX, 31), 0);
        assert_eq!(Fix16::floor_shift_i32(-12345, 0), -12345);
        assert_eq!(Fix16::floor_shift_i32(-1, 32), -1);
        assert_eq!(Fix16::floor_shift_i32(1, 32), 0);
    }

    #[test]
    fn vec3_and_mat_ops() {
        let a = Vec3::from_ints(1, 0, 0);
        let b = Vec3::from_ints(0, 1, 0);
        assert_eq!(a.cross(b), Vec3::UNIT_Z);
        assert_eq!(Vec3::from_ints(3, 4, 0).len(), Fix16::from_int(5));

        let r90z = Mat33::from_rotate_z(64);
        assert_eq!(r90z.mul_vec3(Vec3::UNIT_X), Vec3::UNIT_Y);
        let r_euler = Mat33::from_euler_xyz(0, 64, 0);
        assert_eq!(r_euler.mul_vec3(Vec3::UNIT_Z), Vec3::UNIT_X);
        assert_eq!(r_euler.mul_mat33(r_euler.transpose()), Mat33::IDENTITY);

        let m = Mat43::from_rot_trans(r90z, Vec3::from_ints(10, 2, 0));
        assert_eq!(m.transform_point(Vec3::UNIT_X), Vec3::from_ints(10, 3, 0));
        assert_eq!(m.transform_vec(Vec3::UNIT_X), Vec3::UNIT_Y);
        assert_eq!(m.inverse_rigid().transform_point(Vec3::from_ints(10, 3, 0)), Vec3::UNIT_X);
    }

    #[test]
    fn mat4_look_at_and_perspective() {
        let eye = Vec3::from_ints(0, 2, -5);
        let target = Vec3::from_ints(0, 2, 5);
        let view = Mat4::look_at(eye, target, Vec3::UNIT_Y);
        let (vx, vy, vz, vw) = view.transform_point_clip(Vec3::from_ints(3, 4, 5));
        assert!(approx(vx, Fix16::from_int(3), 4));
        assert!(approx(vy, Fix16::from_int(2), 4));
        assert!(approx(vz, Fix16::from_int(10), 4));
        assert_eq!(vw, Fix16::ONE);

        let proj = Mat4::perspective(Fix16::HALF_PI, Fix16::ONE, Fix16::ONE, Fix16::from_int(101));
        let (_, _, zn, wn) = proj.transform_point_clip(Vec3::from_ints(0, 0, 1));
        assert!(approx(zn, Fix16::ZERO, 8));
        assert!(approx(wn, Fix16::ONE, 4));
        let (_, _, zf, wf) = proj.transform_point_clip(Vec3::from_ints(0, 0, 101));
        assert!(approx(zf / wf, Fix16::ONE, 16));
        let (xp, yp, _, wp) = proj.transform_point_clip(Vec3::from_ints(5, 5, 10));
        assert!(approx(xp / wp, Fix16::HALF, 16));
        assert!(approx(yp / wp, Fix16::HALF, 16));
    }

    #[test]
    fn quat_rotate_and_slerp() {
        let q = Quat::from_axis_angle(Vec3::UNIT_Y, Fix16::HALF_PI);
        let v = q.rotate_vec3(Vec3::UNIT_Z);
        assert!(approx(v.x, Fix16::ONE, 64));
        assert!(approx(v.y, Fix16::ZERO, 64));
        assert!(approx(v.z, Fix16::ZERO, 64));

        let mid = Quat::IDENTITY.slerp(q, Fix16::HALF);
        let vm = mid.rotate_vec3(Vec3::UNIT_Z);
        let diag = Fix16::from_raw(46_341);
        assert!(approx(vm.x, diag, 128));
        assert!(approx(vm.z, diag, 128));
        let from_m = mid.to_mat33().mul_vec3(Vec3::UNIT_Z);
        assert!(approx(from_m.x, vm.x, 128));
        assert!(approx(from_m.z, vm.z, 128));
    }

    #[test]
    fn rgb1555_shade_and_lerp() {
        let red = Rgb1555::RED;
        assert_eq!(red.0 & 0x8000, 0x8000);
        assert_eq!((red.r(), red.g(), red.b()), (31, 0, 0));
        let dark = red.shade(Fix16::HALF);
        assert_eq!(dark.r(), 15);
        let mid = Rgb1555::BLACK.lerp(Rgb1555::WHITE, Fix16::HALF);
        assert_eq!((mid.r(), mid.g(), mid.b()), (15, 15, 15));
    }

    #[test]
    fn gte_matrix_exact_overflow_sat_and_aliasing() {
        let id = GteMatrix::IDENTITY;
        assert_eq!(id.mul_rot(&id), id);

        // Extreme negative * negative saturates cleanly without i32 overflow.
        let neg_max = GteMatrix {
            m: [[-32768; 3]; 3],
        };
        let prod = neg_max.mul_rot(&neg_max);
        assert_eq!(prod.m, [[32767; 3]; 3]);

        // Opposite sign saturates to -32768.
        let pos_max = GteMatrix {
            m: [[32767; 3]; 3],
        };
        let neg_prod = neg_max.mul_rot(&pos_max);
        assert_eq!(neg_prod.m, [[-32768; 3]; 3]);

        // Low-12-bit carry test: 3 terms of (1000 * 3) = 9000 -> floor(9000/4096) = 2.
        let a = GteMatrix {
            m: [[1000, 1000, 1000], [0, 0, 0], [0, 0, 0]],
        };
        let b = GteMatrix {
            m: [[3, 0, 0], [3, 0, 0], [3, 0, 0]],
        };
        assert_eq!(a.mul_rot(&b).m[0][0], 2);

        // Negative low-12-bit carry cancellation: (-1) + (-1) + 2 = 0 -> floor(0/4096) = 0.
        let c = GteMatrix {
            m: [[-1, -1, 2], [0, 0, 0], [0, 0, 0]],
        };
        let d = GteMatrix {
            m: [[1, 0, 0], [1, 0, 0], [1, 0, 0]],
        };
        assert_eq!(c.mul_rot(&d).m[0][0], 0);

        // Self-aliasing safety (`m = m.mul_rot(&m)`).
        let mut aliased = GteMatrix {
            m: [[0, -4096, 0], [4096, 0, 0], [0, 0, 4096]],
        };
        aliased = aliased.mul_rot(&aliased);
        assert_eq!(
            aliased.m,
            [[-4096, 0, 0], [0, -4096, 0], [0, 0, 4096]]
        );
    }
}
