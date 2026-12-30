//! Fixed-point 3x3 matrices, 4x3 affine transforms, and a hierarchical matrix stack.

use core::ops::Mul;

use crate::gamemath::fix16::Fix16;
use crate::gamemath::vec::Vec3;

/// Row-major 3x3 matrix (`m[row][col]`) acting on column vectors `v` as `m * v`.
/// Rotation conventions match `Vec3::rotate_x`, `Vec3::rotate_y`, and `Vec3::rotate_z`.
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
    pub const fn from_rows(r0: Vec3, r1: Vec3, r2: Vec3) -> Self {
        Self {
            m: [[r0.x, r0.y, r0.z], [r1.x, r1.y, r1.z], [r2.x, r2.y, r2.z]],
        }
    }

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

    #[inline(always)]
    pub const fn from_scale_vec(s: Vec3) -> Self {
        Self::from_scale(s.x, s.y, s.z)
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

    #[inline(always)]
    pub const fn row(self, r: usize) -> Vec3 {
        Vec3::new(self.m[r][0], self.m[r][1], self.m[r][2])
    }

    #[inline(always)]
    pub const fn col(self, c: usize) -> Vec3 {
        Vec3::new(self.m[0][c], self.m[1][c], self.m[2][c])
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
    pub const fn mul(self, rhs: Self) -> Self {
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

    pub const fn det(self) -> Fix16 {
        let c0 = (((self.m[1][1].0 as i64) * (self.m[2][2].0 as i64)
            - (self.m[1][2].0 as i64) * (self.m[2][1].0 as i64))
            >> 16) as i32;
        let c1 = (((self.m[1][2].0 as i64) * (self.m[2][0].0 as i64)
            - (self.m[1][0].0 as i64) * (self.m[2][2].0 as i64))
            >> 16) as i32;
        let c2 = (((self.m[1][0].0 as i64) * (self.m[2][1].0 as i64)
            - (self.m[1][1].0 as i64) * (self.m[2][0].0 as i64))
            >> 16) as i32;
        let d = (self.m[0][0].0 as i64) * (c0 as i64)
            + (self.m[0][1].0 as i64) * (c1 as i64)
            + (self.m[0][2].0 as i64) * (c2 as i64);
        Fix16((d >> 16) as i32)
    }
}

impl Mul<Mat33> for Mat33 {
    type Output = Mat33;
    #[inline(always)]
    fn mul(self, rhs: Mat33) -> Mat33 {
        Mat33::mul(self, rhs)
    }
}

impl Mul<Vec3> for Mat33 {
    type Output = Vec3;
    #[inline(always)]
    fn mul(self, rhs: Vec3) -> Vec3 {
        self.mul_vec3(rhs)
    }
}

/// 4x3 affine transform consisting of a 3x3 linear part (`rot`) and a translation column (`trans`).
/// Transforms points as `rot * p + trans` and direction vectors as `rot * v`.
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
    pub const fn new(rot: Mat33, trans: Vec3) -> Self {
        Self { rot, trans }
    }

    #[inline(always)]
    pub const fn from_translation(trans: Vec3) -> Self {
        Self {
            rot: Mat33::IDENTITY,
            trans,
        }
    }

    #[inline(always)]
    pub const fn from_scale(sx: Fix16, sy: Fix16, sz: Fix16) -> Self {
        Self {
            rot: Mat33::from_scale(sx, sy, sz),
            trans: Vec3::ZERO,
        }
    }

    #[inline]
    pub const fn from_rotate_x(angle: u8) -> Self {
        Self::new(Mat33::from_rotate_x(angle), Vec3::ZERO)
    }

    #[inline]
    pub const fn from_rotate_y(angle: u8) -> Self {
        Self::new(Mat33::from_rotate_y(angle), Vec3::ZERO)
    }

    #[inline]
    pub const fn from_rotate_z(angle: u8) -> Self {
        Self::new(Mat33::from_rotate_z(angle), Vec3::ZERO)
    }

    #[inline]
    pub const fn from_rotate_x16(angle: u16) -> Self {
        Self::new(Mat33::from_rotate_x16(angle), Vec3::ZERO)
    }

    #[inline]
    pub const fn from_rotate_y16(angle: u16) -> Self {
        Self::new(Mat33::from_rotate_y16(angle), Vec3::ZERO)
    }

    #[inline]
    pub const fn from_rotate_z16(angle: u16) -> Self {
        Self::new(Mat33::from_rotate_z16(angle), Vec3::ZERO)
    }

    #[inline]
    pub const fn mul(self, rhs: Self) -> Self {
        let rt = self.rot.mul_vec3(rhs.trans);
        Self {
            rot: self.rot.mul(rhs.rot),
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
}

impl Mul<Mat43> for Mat43 {
    type Output = Mat43;
    #[inline(always)]
    fn mul(self, rhs: Mat43) -> Mat43 {
        Mat43::mul(self, rhs)
    }
}

/// Fixed-depth hierarchical `Mat43` stack using post-multiplication (`current = current * m`).
/// Requires `DEPTH >= 1`.
#[derive(Clone, Debug)]
pub struct MatrixStack<const DEPTH: usize> {
    stack: [Mat43; DEPTH],
    top: usize,
}

impl<const DEPTH: usize> Default for MatrixStack<DEPTH> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<const DEPTH: usize> MatrixStack<DEPTH> {
    #[inline]
    pub const fn new() -> Self {
        assert!(DEPTH > 0, "MatrixStack DEPTH must be at least 1");
        Self {
            stack: [Mat43::IDENTITY; DEPTH],
            top: 0,
        }
    }

    /// Duplicates the current matrix onto the stack. Returns `false` if the stack is full.
    #[inline]
    pub fn push(&mut self) -> bool {
        if self.top + 1 >= DEPTH {
            return false;
        }
        let cur = self.stack[self.top];
        self.top += 1;
        self.stack[self.top] = cur;
        true
    }

    /// Pops the top matrix off the stack. Returns `false` if only the base matrix remains.
    #[inline]
    pub fn pop(&mut self) -> bool {
        if self.top == 0 {
            return false;
        }
        self.top -= 1;
        true
    }

    #[inline(always)]
    pub fn load_identity(&mut self) {
        self.stack[self.top] = Mat43::IDENTITY;
    }

    #[inline(always)]
    pub fn load(&mut self, mat: Mat43) {
        self.stack[self.top] = mat;
    }

    #[inline(always)]
    pub fn multiply(&mut self, rhs: Mat43) {
        self.stack[self.top] = self.stack[self.top].mul(rhs);
    }

    #[inline]
    pub fn translate(&mut self, t: Vec3) {
        let cur = &mut self.stack[self.top];
        cur.trans += cur.rot.mul_vec3(t);
    }

    #[inline]
    pub fn scale(&mut self, s: Vec3) {
        let cur = &mut self.stack[self.top];
        let mut r = 0;
        while r < 3 {
            cur.rot.m[r][0] = cur.rot.m[r][0] * s.x;
            cur.rot.m[r][1] = cur.rot.m[r][1] * s.y;
            cur.rot.m[r][2] = cur.rot.m[r][2] * s.z;
            r += 1;
        }
    }

    #[inline]
    pub fn rotate_x(&mut self, angle: u8) {
        let cur = &mut self.stack[self.top];
        cur.rot = cur.rot.mul(Mat33::from_rotate_x(angle));
    }

    #[inline]
    pub fn rotate_y(&mut self, angle: u8) {
        let cur = &mut self.stack[self.top];
        cur.rot = cur.rot.mul(Mat33::from_rotate_y(angle));
    }

    #[inline]
    pub fn rotate_z(&mut self, angle: u8) {
        let cur = &mut self.stack[self.top];
        cur.rot = cur.rot.mul(Mat33::from_rotate_z(angle));
    }

    #[inline]
    pub fn rotate_x16(&mut self, angle: u16) {
        let cur = &mut self.stack[self.top];
        cur.rot = cur.rot.mul(Mat33::from_rotate_x16(angle));
    }

    #[inline]
    pub fn rotate_y16(&mut self, angle: u16) {
        let cur = &mut self.stack[self.top];
        cur.rot = cur.rot.mul(Mat33::from_rotate_y16(angle));
    }

    #[inline]
    pub fn rotate_z16(&mut self, angle: u16) {
        let cur = &mut self.stack[self.top];
        cur.rot = cur.rot.mul(Mat33::from_rotate_z16(angle));
    }

    #[inline(always)]
    pub fn current(&self) -> &Mat43 {
        &self.stack[self.top]
    }

    /// Number of matrices currently on the stack (starts at `1` after `new`).
    #[inline(always)]
    pub const fn depth(&self) -> usize {
        self.top + 1
    }

    #[inline(always)]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        self.stack[self.top].transform_point(p)
    }

    #[inline(always)]
    pub fn transform_vec(&self, v: Vec3) -> Vec3 {
        self.stack[self.top].transform_vec(v)
    }
}
