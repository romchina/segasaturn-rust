//! Pure-integer animated water plane with wave sampling, buoyancy, and quad baking.

use alloc::vec::Vec;

use crate::math::{Fix16, Rgb1555, Vec3};
use crate::render3d::{FaceMaterial, Quad3, Scene3d};

/// Grid water surface animated by fixed-point crossing sine waves.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WaterPlane {
    pub origin: Vec3,
    pub width: Fix16,
    pub depth: Fix16,
    pub cols: usize,
    pub rows: usize,
    pub amplitude: Fix16,
    pub wave_speed: u8,
    pub phase: u8,
}

impl WaterPlane {
    pub const fn new(
        origin: Vec3,
        width: Fix16,
        depth: Fix16,
        cols: usize,
        rows: usize,
        amplitude: Fix16,
        wave_speed: u8,
    ) -> Self {
        Self {
            origin,
            width,
            depth,
            cols,
            rows,
            amplitude,
            wave_speed,
            phase: 0,
        }
    }

    #[inline(always)]
    pub fn step(&mut self, dt_ticks: u8) {
        self.phase = self.phase.wrapping_add(self.wave_speed.wrapping_mul(dt_ticks));
    }

    #[inline]
    fn in_xz_bounds(&self, x: Fix16, z: Fix16) -> bool {
        let max_x = self.origin.x + self.width;
        let max_z = self.origin.z + self.depth;
        x >= self.origin.x && x <= max_x && z >= self.origin.z && z <= max_z
    }

    /// Evaluates the animated surface height at world `(x, z)` using pure `Fix16` sine waves.
    pub fn surface_height_at(&self, x: Fix16, z: Fix16) -> Fix16 {
        let u_phase = if self.width.0 == 0 {
            0u8
        } else {
            ((((x - self.origin.x).0 as i64) * 512) / (self.width.0 as i64)) as i32 as u8
        };
        let v_phase = if self.depth.0 == 0 {
            0u8
        } else {
            ((((z - self.origin.z).0 as i64) * 256) / (self.depth.0 as i64)) as i32 as u8
        };
        let w1 = Fix16::sin(u_phase.wrapping_add(self.phase));
        let w2 = Fix16::cos(v_phase.wrapping_sub(self.phase));
        let avg = ((w1.0 as i64) + (w2.0 as i64)) >> 1;
        let disp = Fix16((((self.amplitude.0 as i64) * avg) >> 16) as i32);
        self.origin.y + disp
    }

    #[inline]
    pub fn is_underwater(&self, pos: Vec3) -> bool {
        self.in_xz_bounds(pos.x, pos.z) && pos.y < self.surface_height_at(pos.x, pos.z)
    }

    /// Returns a buoyancy impulse in `0..=1` proportional to the submerged fraction of a sphere.
    pub fn buoyancy_impulse(&self, pos: Vec3, radius: Fix16) -> Fix16 {
        if radius.0 <= 0 || !self.in_xz_bounds(pos.x, pos.z) {
            return Fix16::ZERO;
        }
        let surface = self.surface_height_at(pos.x, pos.z);
        let bottom = pos.y - radius;
        if bottom >= surface {
            return Fix16::ZERO;
        }
        let diameter = radius + radius;
        let submerged = (surface - bottom).clamp(Fix16::ZERO, diameter);
        (submerged / diameter).clamp(Fix16::ZERO, Fix16::ONE)
    }

    fn grid_cell(&self, col: usize, row: usize, base_color: Rgb1555, crest_color: Rgb1555) -> (Quad3, Vec3, Rgb1555) {
        let cell_w = if self.cols == 0 {
            Fix16::ZERO
        } else {
            Fix16((self.width.0 as i64 / self.cols as i64) as i32)
        };
        let cell_d = if self.rows == 0 {
            Fix16::ZERO
        } else {
            Fix16((self.depth.0 as i64 / self.rows as i64) as i32)
        };
        let x0 = self.origin.x + Fix16(cell_w.0.wrapping_mul(col as i32));
        let x1 = if col + 1 == self.cols {
            self.origin.x + self.width
        } else {
            x0 + cell_w
        };
        let z0 = self.origin.z + Fix16(cell_d.0.wrapping_mul(row as i32));
        let z1 = if row + 1 == self.rows {
            self.origin.z + self.depth
        } else {
            z0 + cell_d
        };

        let h00 = self.surface_height_at(x0, z0);
        let h10 = self.surface_height_at(x1, z0);
        let h11 = self.surface_height_at(x1, z1);
        let h01 = self.surface_height_at(x0, z1);

        let v0 = Vec3::new(x0, h00, z0);
        let v1 = Vec3::new(x1, h10, z0);
        let v2 = Vec3::new(x1, h11, z1);
        let v3 = Vec3::new(x0, h01, z1);

        let normal = (v3 - v0).cross(v1 - v0).normalize();
        let unit_normal = if normal == Vec3::ZERO {
            Vec3::UNIT_Y
        } else {
            normal
        };

        let avg_h = Fix16(((h00.0 as i64 + h10.0 as i64 + h11.0 as i64 + h01.0 as i64) >> 2) as i32);
        let crest_t = if self.amplitude.0 <= 0 {
            Fix16::ZERO
        } else {
            let rel = avg_h - (self.origin.y - self.amplitude);
            let span = self.amplitude + self.amplitude;
            (rel / span).clamp(Fix16::ZERO, Fix16::ONE)
        };
        let color = base_color.lerp(crest_color, crest_t);

        (Quad3 { v: [v0, v1, v2, v3] }, unit_normal, color)
    }

    /// Bakes all `cols * rows` wave quads with normals and crest-blended colors into `out`.
    pub fn bake_quads(
        &self,
        out: &mut Vec<(Quad3, Vec3, Rgb1555)>,
        base_color: Rgb1555,
        crest_color: Rgb1555,
    ) {
        out.clear();
        for row in 0..self.rows {
            for col in 0..self.cols {
                out.push(self.grid_cell(col, row, base_color, crest_color));
            }
        }
    }

    /// Submits all `cols * rows` wave quads into `scene`.
    pub fn submit_to_scene(&self, scene: &mut Scene3d, base_color: Rgb1555, crest_color: Rgb1555) {
        for row in 0..self.rows {
            for col in 0..self.cols {
                let (quad, normal, color) = self.grid_cell(col, row, base_color, crest_color);
                scene.submit_quad(&quad, normal, FaceMaterial::Solid(color), true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render3d::Camera3d;

    #[test]
    fn wave_height_changes_over_time() {
        let mut water = WaterPlane::new(
            Vec3::from_ints(-8, 0, -8),
            Fix16::from_int(16),
            Fix16::from_int(16),
            4,
            4,
            Fix16::ONE,
            16,
        );
        let h0 = water.surface_height_at(Fix16::from_int(-4), Fix16::from_int(0));
        water.step(2);
        let h1 = water.surface_height_at(Fix16::from_int(-4), Fix16::from_int(0));
        assert_ne!(h0, h1);
    }

    #[test]
    fn underwater_and_buoyancy_checks() {
        let water = WaterPlane::new(
            Vec3::from_ints(-10, 0, -10),
            Fix16::from_int(20),
            Fix16::from_int(20),
            4,
            4,
            Fix16::ZERO,
            4,
        );
        assert!(water.is_underwater(Vec3::from_ints(0, -1, 0)));
        assert!(!water.is_underwater(Vec3::from_ints(0, 1, 0)));
        assert!(!water.is_underwater(Vec3::from_ints(50, -5, 0)));

        assert_eq!(water.buoyancy_impulse(Vec3::from_ints(0, 5, 0), Fix16::ONE), Fix16::ZERO);
        assert_eq!(water.buoyancy_impulse(Vec3::from_ints(0, 0, 0), Fix16::ONE), Fix16::HALF);
        assert_eq!(water.buoyancy_impulse(Vec3::from_ints(0, -5, 0), Fix16::ONE), Fix16::ONE);
    }

    #[test]
    fn submit_and_bake_emit_cols_by_rows_quads() {
        let water = WaterPlane::new(
            Vec3::from_ints(-4, -2, 4),
            Fix16::from_int(8),
            Fix16::from_int(8),
            3,
            4,
            Fix16::HALF,
            4,
        );
        let mut baked = Vec::new();
        water.bake_quads(&mut baked, Rgb1555::BLUE, Rgb1555::CYAN);
        assert_eq!(baked.len(), 12);

        let cam = Camera3d::new(
            Vec3::from_ints(0, 4, -4),
            Vec3::from_ints(0, -2, 8),
            Vec3::UNIT_Y,
            Fix16::HALF_PI,
            Fix16::from_ratio(320, 224),
            Fix16::HALF,
            Fix16::from_int(64),
        );
        let mut scene = Scene3d::with_capacity(64);
        scene.begin_frame(320, 224, cam);
        water.submit_to_scene(&mut scene, Rgb1555::BLUE, Rgb1555::CYAN);
        assert_eq!(scene.draw_list().len(), 12);
    }
}
