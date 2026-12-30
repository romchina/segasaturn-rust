//! Pure `Fix16` unit quaternions for gimbal-free 3D rotations and interpolation.

use core::ops::{Mul, Neg};

use crate::gamemath::fix16::{Fix16, isqrt_u64};
use crate::gamemath::mat::{Mat33, Mat43};
use crate::gamemath::vec::Vec3;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct Quat {
    pub x: Fix16,
    pub y: Fix16,
    pub z: Fix16,
    pub w: Fix16,
}

impl Default for Quat {
    #[inline(always)]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        x: Fix16::ZERO,
        y: Fix16::ZERO,
        z: Fix16::ZERO,
        w: Fix16::ONE,
    };

    #[inline(always)]
    pub const fn new(x: Fix16, y: Fix16, z: Fix16, w: Fix16) -> Self {
        Self { x, y, z, w }
    }

    /// Builds a unit quaternion representing rotation of `angle_rad` around `axis`.
    /// Returns `IDENTITY` if `axis` has zero length.
    #[inline]
    pub fn from_axis_angle(axis: Vec3, angle_rad: Fix16) -> Self {
        let n = axis.normalize();
        if n == Vec3::ZERO {
            return Self::IDENTITY;
        }
        let half = Fix16(angle_rad.0 >> 1);
        let s = Fix16::sin_rad(half);
        let c = Fix16::cos_rad(half);
        Self::new(n.x * s, n.y * s, n.z * s, c)
    }

    /// Builds a quaternion from Euler angles in radians applied in X, then Y, then Z order (`Rz * Ry * Rx`).
    #[inline]
    pub fn from_euler_xyz(rx: Fix16, ry: Fix16, rz: Fix16) -> Self {
        let hx = Fix16(rx.0 >> 1);
        let hy = Fix16(ry.0 >> 1);
        let hz = Fix16(rz.0 >> 1);
        let qx = Self::new(Fix16::sin_rad(hx), Fix16::ZERO, Fix16::ZERO, Fix16::cos_rad(hx));
        let qy = Self::new(Fix16::ZERO, Fix16::sin_rad(hy), Fix16::ZERO, Fix16::cos_rad(hy));
        let qz = Self::new(Fix16::ZERO, Fix16::ZERO, Fix16::sin_rad(hz), Fix16::cos_rad(hz));
        qz.mul(qy).mul(qx)
    }

    #[inline]
    pub const fn dot(self, rhs: Self) -> Fix16 {
        let sum = (self.x.0 as i64) * (rhs.x.0 as i64)
            + (self.y.0 as i64) * (rhs.y.0 as i64)
            + (self.z.0 as i64) * (rhs.z.0 as i64)
            + (self.w.0 as i64) * (rhs.w.0 as i64);
        Fix16((sum >> 16) as i32)
    }

    #[inline(always)]
    pub const fn norm_sq(self) -> Fix16 {
        self.dot(self)
    }

    #[inline]
    const fn norm_raw_u64(self) -> u64 {
        let xx = ((self.x.0 as i64) * (self.x.0 as i64)) as u64;
        let yy = ((self.y.0 as i64) * (self.y.0 as i64)) as u64;
        let zz = ((self.z.0 as i64) * (self.z.0 as i64)) as u64;
        let ww = ((self.w.0 as i64) * (self.w.0 as i64)) as u64;
        isqrt_u64(xx.saturating_add(yy).saturating_add(zz).saturating_add(ww))
    }

    #[inline]
    pub const fn norm(self) -> Fix16 {
        let r = self.norm_raw_u64();
        Fix16(if r > (i32::MAX as u64) { i32::MAX } else { r as i32 })
    }

    #[inline]
    pub const fn normalize(self) -> Self {
        let n = self.norm_raw_u64();
        if n == 0 {
            return Self::IDENTITY;
        }
        let d = n as i64;
        Self {
            x: Fix16((((self.x.0 as i64) << 16) / d) as i32),
            y: Fix16((((self.y.0 as i64) << 16) / d) as i32),
            z: Fix16((((self.z.0 as i64) << 16) / d) as i32),
            w: Fix16((((self.w.0 as i64) << 16) / d) as i32),
        }
    }

    #[inline(always)]
    pub const fn conjugate(self) -> Self {
        Self {
            x: Fix16(self.x.0.wrapping_neg()),
            y: Fix16(self.y.0.wrapping_neg()),
            z: Fix16(self.z.0.wrapping_neg()),
            w: self.w,
        }
    }

    #[inline]
    pub const fn mul(self, rhs: Self) -> Self {
        let sx = self.x.0 as i64;
        let sy = self.y.0 as i64;
        let sz = self.z.0 as i64;
        let sw = self.w.0 as i64;
        let rx = rhs.x.0 as i64;
        let ry = rhs.y.0 as i64;
        let rz = rhs.z.0 as i64;
        let rw = rhs.w.0 as i64;
        Self {
            x: Fix16(((sw * rx + sx * rw + sy * rz - sz * ry) >> 16) as i32),
            y: Fix16(((sw * ry - sx * rz + sy * rw + sz * rx) >> 16) as i32),
            z: Fix16(((sw * rz + sx * ry - sy * rx + sz * rw) >> 16) as i32),
            w: Fix16(((sw * rw - sx * rx - sy * ry - sz * rz) >> 16) as i32),
        }
    }

    /// Rotates `v` by this unit quaternion (`v + 2*w*(u x v) + 2*(u x (u x v))`).
    #[inline]
    pub fn rotate_vec3(self, v: Vec3) -> Vec3 {
        let u = Vec3::new(self.x, self.y, self.z);
        let uv = u.cross(v);
        let t = Vec3::new(
            Fix16(uv.x.0.wrapping_shl(1)),
            Fix16(uv.y.0.wrapping_shl(1)),
            Fix16(uv.z.0.wrapping_shl(1)),
        );
        let wt = t.scale(self.w);
        let ut = u.cross(t);
        v + wt + ut
    }

    /// Normalized shortest-path linear interpolation.
    #[inline]
    pub fn nlerp(self, rhs: Self, t: Fix16) -> Self {
        let target = if self.dot(rhs).0 < 0 { -rhs } else { rhs };
        Self {
            x: self.x.lerp(target.x, t),
            y: self.y.lerp(target.y, t),
            z: self.z.lerp(target.z, t),
            w: self.w.lerp(target.w, t),
        }
        .normalize()
    }

    /// Shortest-path spherical linear interpolation (falls back to `nlerp` for very small angles).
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
            x: combine(self.x, target.x),
            y: combine(self.y, target.y),
            z: combine(self.z, target.z),
            w: combine(self.w, target.w),
        }
        .normalize()
    }

    /// Converts this unit quaternion to a 3x3 rotation matrix matching `Mat33::from_rotate_*`.
    #[inline]
    pub const fn to_mat33(self) -> Mat33 {
        let x = self.x.0 as i64;
        let y = self.y.0 as i64;
        let z = self.z.0 as i64;
        let w = self.w.0 as i64;
        // Shift right by 15 directly yields 2 * a * b in Fix16.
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

    #[inline]
    pub const fn to_mat43(self) -> Mat43 {
        Mat43::new(self.to_mat33(), Vec3::ZERO)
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
            x: -self.x,
            y: -self.y,
            z: -self.z,
            w: -self.w,
        }
    }
}
