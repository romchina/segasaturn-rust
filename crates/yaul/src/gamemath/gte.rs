//! Bit-exact PlayStation 1 GTE 4.12 rotation matrix multiplication.
//!
//! Modeled after `celsowm/libsaturn` `saturn/gte.h` (MIT). All operations use
//! pure 32-bit integer arithmetic with floor-shifted partial products and carry
//! accumulation, avoiding 64-bit multiplies and remaining safe when operands alias.

use super::fix16::floor_shift_i32;

/// Signed 4.12 fixed-point 3x3 rotation matrix matching the PS1 GTE layout.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct GteMatrix {
    pub m: [[i16; 3]; 3],
}

/// Saturates a signed 32-bit accumulator to signed 16-bit range `[-32768, 32767]`.
#[inline(always)]
pub const fn sat16(v: i32) -> i16 {
    if v < (i16::MIN as i32) {
        i16::MIN
    } else if v > (i16::MAX as i32) {
        i16::MAX
    } else {
        v as i16
    }
}

#[inline(always)]
const fn dot_q12_sat16(a0: i16, b0: i16, a1: i16, b1: i16, a2: i16, b2: i16) -> i16 {
    let p0 = (a0 as i32) * (b0 as i32);
    let p1 = (a1 as i32) * (b1 as i32);
    let p2 = (a2 as i32) * (b2 as i32);
    let carry = (((p0 & 4095) + (p1 & 4095) + (p2 & 4095)) as u32 >> 12) as i32;
    let sum = floor_shift_i32(p0, 12) + floor_shift_i32(p1, 12) + floor_shift_i32(p2, 12) + carry;
    sat16(sum)
}

impl GteMatrix {
    /// 4.12 identity rotation matrix (`4096` represents `1.0`).
    pub const IDENTITY: Self = Self {
        m: [[4096, 0, 0], [0, 4096, 0], [0, 0, 4096]],
    };

    /// Computes `sat16(floor(sum_k self[i][k] * rhs[k][j] / 4096))` using pure 32-bit math.
    ///
    /// Safe when `self` and `rhs` alias the same matrix.
    pub const fn mul_rot(&self, rhs: &Self) -> Self {
        let a = &self.m;
        let b = &rhs.m;
        Self {
            m: [
                [
                    dot_q12_sat16(a[0][0], b[0][0], a[0][1], b[1][0], a[0][2], b[2][0]),
                    dot_q12_sat16(a[0][0], b[0][1], a[0][1], b[1][1], a[0][2], b[2][1]),
                    dot_q12_sat16(a[0][0], b[0][2], a[0][1], b[1][2], a[0][2], b[2][2]),
                ],
                [
                    dot_q12_sat16(a[1][0], b[0][0], a[1][1], b[1][0], a[1][2], b[2][0]),
                    dot_q12_sat16(a[1][0], b[0][1], a[1][1], b[1][1], a[1][2], b[2][1]),
                    dot_q12_sat16(a[1][0], b[0][2], a[1][1], b[1][2], a[1][2], b[2][2]),
                ],
                [
                    dot_q12_sat16(a[2][0], b[0][0], a[2][1], b[1][0], a[2][2], b[2][0]),
                    dot_q12_sat16(a[2][0], b[0][1], a[2][1], b[1][1], a[2][2], b[2][1]),
                    dot_q12_sat16(a[2][0], b[0][2], a[2][1], b[1][2], a[2][2], b[2][2]),
                ],
            ],
        }
    }

    /// Multiplies `self` by a 3D `i16` vector using the bit-exact MVMVA 4.12 rule.
    pub const fn mul_vec3(&self, v: [i16; 3]) -> [i16; 3] {
        let a = &self.m;
        [
            dot_q12_sat16(a[0][0], v[0], a[0][1], v[1], a[0][2], v[2]),
            dot_q12_sat16(a[1][0], v[0], a[1][1], v[1], a[1][2], v[2]),
            dot_q12_sat16(a[2][0], v[0], a[2][1], v[1], a[2][2], v[2]),
        ]
    }
}
