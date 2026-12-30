//! 2D and 3D integer/fixed-point vector types.

use core::ops::{Add, AddAssign, Neg, Sub, SubAssign};

use crate::gamemath::fix16::{Fix16, isqrt_u64};

macro_rules! impl_int_vec2 {
    ($name:ident, $elem:ty, signed) => {
        #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
        #[repr(C)]
        pub struct $name {
            pub x: $elem,
            pub y: $elem,
        }

        impl $name {
            pub const ZERO: Self = Self { x: 0, y: 0 };

            #[inline(always)]
            pub const fn new(x: $elem, y: $elem) -> Self {
                Self { x, y }
            }
        }

        impl Add for $name {
            type Output = Self;
            #[inline(always)]
            fn add(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_add(rhs.x),
                    y: self.y.wrapping_add(rhs.y),
                }
            }
        }

        impl AddAssign for $name {
            #[inline(always)]
            fn add_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_add(rhs.x);
                self.y = self.y.wrapping_add(rhs.y);
            }
        }

        impl Sub for $name {
            type Output = Self;
            #[inline(always)]
            fn sub(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_sub(rhs.x),
                    y: self.y.wrapping_sub(rhs.y),
                }
            }
        }

        impl SubAssign for $name {
            #[inline(always)]
            fn sub_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_sub(rhs.x);
                self.y = self.y.wrapping_sub(rhs.y);
            }
        }

        impl Neg for $name {
            type Output = Self;
            #[inline(always)]
            fn neg(self) -> Self {
                Self {
                    x: self.x.wrapping_neg(),
                    y: self.y.wrapping_neg(),
                }
            }
        }
    };
    ($name:ident, $elem:ty, unsigned) => {
        #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
        #[repr(C)]
        pub struct $name {
            pub x: $elem,
            pub y: $elem,
        }

        impl $name {
            pub const ZERO: Self = Self { x: 0, y: 0 };

            #[inline(always)]
            pub const fn new(x: $elem, y: $elem) -> Self {
                Self { x, y }
            }
        }

        impl Add for $name {
            type Output = Self;
            #[inline(always)]
            fn add(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_add(rhs.x),
                    y: self.y.wrapping_add(rhs.y),
                }
            }
        }

        impl AddAssign for $name {
            #[inline(always)]
            fn add_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_add(rhs.x);
                self.y = self.y.wrapping_add(rhs.y);
            }
        }

        impl Sub for $name {
            type Output = Self;
            #[inline(always)]
            fn sub(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_sub(rhs.x),
                    y: self.y.wrapping_sub(rhs.y),
                }
            }
        }

        impl SubAssign for $name {
            #[inline(always)]
            fn sub_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_sub(rhs.x);
                self.y = self.y.wrapping_sub(rhs.y);
            }
        }
    };
}

macro_rules! impl_int_vec3 {
    ($name:ident, $elem:ty, signed) => {
        #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
        #[repr(C)]
        pub struct $name {
            pub x: $elem,
            pub y: $elem,
            pub z: $elem,
        }

        impl $name {
            pub const ZERO: Self = Self { x: 0, y: 0, z: 0 };

            #[inline(always)]
            pub const fn new(x: $elem, y: $elem, z: $elem) -> Self {
                Self { x, y, z }
            }
        }

        impl Add for $name {
            type Output = Self;
            #[inline(always)]
            fn add(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_add(rhs.x),
                    y: self.y.wrapping_add(rhs.y),
                    z: self.z.wrapping_add(rhs.z),
                }
            }
        }

        impl AddAssign for $name {
            #[inline(always)]
            fn add_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_add(rhs.x);
                self.y = self.y.wrapping_add(rhs.y);
                self.z = self.z.wrapping_add(rhs.z);
            }
        }

        impl Sub for $name {
            type Output = Self;
            #[inline(always)]
            fn sub(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_sub(rhs.x),
                    y: self.y.wrapping_sub(rhs.y),
                    z: self.z.wrapping_sub(rhs.z),
                }
            }
        }

        impl SubAssign for $name {
            #[inline(always)]
            fn sub_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_sub(rhs.x);
                self.y = self.y.wrapping_sub(rhs.y);
                self.z = self.z.wrapping_sub(rhs.z);
            }
        }

        impl Neg for $name {
            type Output = Self;
            #[inline(always)]
            fn neg(self) -> Self {
                Self {
                    x: self.x.wrapping_neg(),
                    y: self.y.wrapping_neg(),
                    z: self.z.wrapping_neg(),
                }
            }
        }
    };
    ($name:ident, $elem:ty, unsigned) => {
        #[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
        #[repr(C)]
        pub struct $name {
            pub x: $elem,
            pub y: $elem,
            pub z: $elem,
        }

        impl $name {
            pub const ZERO: Self = Self { x: 0, y: 0, z: 0 };

            #[inline(always)]
            pub const fn new(x: $elem, y: $elem, z: $elem) -> Self {
                Self { x, y, z }
            }
        }

        impl Add for $name {
            type Output = Self;
            #[inline(always)]
            fn add(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_add(rhs.x),
                    y: self.y.wrapping_add(rhs.y),
                    z: self.z.wrapping_add(rhs.z),
                }
            }
        }

        impl AddAssign for $name {
            #[inline(always)]
            fn add_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_add(rhs.x);
                self.y = self.y.wrapping_add(rhs.y);
                self.z = self.z.wrapping_add(rhs.z);
            }
        }

        impl Sub for $name {
            type Output = Self;
            #[inline(always)]
            fn sub(self, rhs: Self) -> Self {
                Self {
                    x: self.x.wrapping_sub(rhs.x),
                    y: self.y.wrapping_sub(rhs.y),
                    z: self.z.wrapping_sub(rhs.z),
                }
            }
        }

        impl SubAssign for $name {
            #[inline(always)]
            fn sub_assign(&mut self, rhs: Self) {
                self.x = self.x.wrapping_sub(rhs.x);
                self.y = self.y.wrapping_sub(rhs.y);
                self.z = self.z.wrapping_sub(rhs.z);
            }
        }
    };
}

impl_int_vec2!(Int16Vec2, i16, signed);
impl_int_vec3!(Int16Vec3, i16, signed);
impl_int_vec2!(Int32Vec2, i32, signed);
impl_int_vec3!(Int32Vec3, i32, signed);
impl_int_vec2!(Uint16Vec2, u16, unsigned);
impl_int_vec2!(Uint32Vec2, u32, unsigned);
impl_int_vec3!(Uint32Vec3, u32, unsigned);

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
        Fix16(if r > (i32::MAX as u64) { i32::MAX } else { r as i32 })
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
        // 3 * 2^62 < u64::MAX, so this sum never overflows for any i32 components.
        isqrt_u64(xx + yy + zz)
    }

    #[inline]
    pub const fn len(self) -> Fix16 {
        let r = self.len_raw_u64();
        Fix16(if r > (i32::MAX as u64) { i32::MAX } else { r as i32 })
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

    pub fn rotate_x(self, angle: u8) -> Self {
        let s = Fix16::sin(angle);
        let c = Fix16::cos(angle);
        Self {
            x: self.x,
            y: self.y * c - self.z * s,
            z: self.y * s + self.z * c,
        }
    }

    pub fn rotate_y(self, angle: u8) -> Self {
        let s = Fix16::sin(angle);
        let c = Fix16::cos(angle);
        Self {
            x: self.x * c + self.z * s,
            y: self.y,
            z: self.z * c - self.x * s,
        }
    }

    pub fn rotate_z(self, angle: u8) -> Self {
        let s = Fix16::sin(angle);
        let c = Fix16::cos(angle);
        Self {
            x: self.x * c - self.y * s,
            y: self.x * s + self.y * c,
            z: self.z,
        }
    }

    /// Projects this 3D point onto screen coordinates around `(cx, cy)` using integer perspective.
    pub fn project(self, fov: Fix16, z_offset: Fix16, cx: i16, cy: i16) -> Int16Vec2 {
        let z = self.z + z_offset;
        let denom = if z.0 < Fix16::from_int(1).0 {
            Fix16::from_int(1)
        } else {
            z
        };
        let scale = fov / denom;
        let sx = (self.x * scale).to_int() as i16;
        let sy = (self.y * scale).to_int() as i16;
        Int16Vec2::new(cx.saturating_add(sx), cy.saturating_add(sy))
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

/// 2D signed cross product `(b - a) x (c - a)` used for screen-space backface culling.
#[inline(always)]
pub const fn cross_z(a: Int16Vec2, b: Int16Vec2, c: Int16Vec2) -> i32 {
    let abx = (b.x as i32) - (a.x as i32);
    let aby = (b.y as i32) - (a.y as i32);
    let acx = (c.x as i32) - (a.x as i32);
    let acy = (c.y as i32) - (a.y as i32);
    abx * acy - aby * acx
}
