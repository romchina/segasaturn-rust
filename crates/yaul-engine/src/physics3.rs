//! Fixed-point 3D collision primitives, OBB/sphere swept CCD, rigid-body integration,
//! 3D spatial broadphase, and deterministic physics world modeled after `celsowm/libsaturn` (MIT).
//!
//! Coordinate convention: right-handed 3D (`+X` right, `+Y` up, `+Z` forward/out);
//! [`Plane3::signed_dist`] uses `normal.dot(p) - d`.

use alloc::vec;
use alloc::vec::Vec;

use crate::math::{Fix16, Quat, Vec3};

const MAX_CELLS_PER_BODY_3D: i64 = 64;
const ONE_Q16: i64 = 1 << 16;

/// Axis-aligned 3D bounding box defined by minimum and maximum corners.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Aabb3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb3 {
    #[inline]
    pub fn from_center_half(center: Vec3, half: Vec3) -> Self {
        let hx = abs_raw_i64(half.x);
        let hy = abs_raw_i64(half.y);
        let hz = abs_raw_i64(half.z);
        let cx = center.x.to_raw() as i64;
        let cy = center.y.to_raw() as i64;
        let cz = center.z.to_raw() as i64;
        Self {
            min: vec3_from_i64(cx - hx, cy - hy, cz - hz),
            max: vec3_from_i64(cx + hx, cy + hy, cz + hz),
        }
    }

    #[inline]
    pub fn intersects(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }

    #[inline]
    pub fn closest_point(&self, p: Vec3) -> Vec3 {
        Vec3 {
            x: p.x.clamp(self.min.x, self.max.x),
            y: p.y.clamp(self.min.y, self.max.y),
            z: p.z.clamp(self.min.z, self.max.z),
        }
    }
}

/// 3D sphere primitive.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Sphere3 {
    pub center: Vec3,
    pub radius: Fix16,
}

/// Infinite 3D plane defined by unit `normal` and offset `d` (`normal · p = d`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Plane3 {
    pub normal: Vec3,
    pub d: Fix16,
}

impl Plane3 {
    #[inline(always)]
    pub const fn new(normal: Vec3, d: Fix16) -> Self {
        Self { normal, d }
    }

    /// Signed distance `normal · p - d` (positive in front of the plane).
    #[inline]
    pub fn signed_dist(&self, p: Vec3) -> Fix16 {
        let dot = dot_q16(vec3_to_i64(self.normal), vec3_to_i64(p));
        clamp_i64_to_fix16(dot - (self.d.to_raw() as i64))
    }
}

/// 3D ray with origin and direction.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Ray3 {
    pub origin: Vec3,
    pub dir: Vec3,
}

impl Ray3 {
    #[inline]
    pub fn point_at(&self, t: Fix16) -> Vec3 {
        let o = vec3_to_i64(self.origin);
        let d = vec3_to_i64(self.dir);
        let tr = t.to_raw() as i64;
        vec3_from_i64(
            o[0] + mul_q16(d[0], tr),
            o[1] + mul_q16(d[1], tr),
            o[2] + mul_q16(d[2], tr),
        )
    }
}

/// Oriented 3D bounding box defined by center, three orthonormal world axes, and half-extents.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Obb3 {
    pub center: Vec3,
    pub axes: [Vec3; 3],
    pub half: Vec3,
}

impl Obb3 {
    /// Builds an axis-aligned OBB centered at `center` with extents `half`.
    #[inline(always)]
    pub const fn axis_aligned(center: Vec3, half: Vec3) -> Self {
        Self {
            center,
            axes: [
                Vec3 {
                    x: Fix16::ONE,
                    y: Fix16::ZERO,
                    z: Fix16::ZERO,
                },
                Vec3 {
                    x: Fix16::ZERO,
                    y: Fix16::ONE,
                    z: Fix16::ZERO,
                },
                Vec3 {
                    x: Fix16::ZERO,
                    y: Fix16::ZERO,
                    z: Fix16::ONE,
                },
            ],
            half,
        }
    }

    /// Builds an OBB oriented by unit quaternion `q`.
    pub fn from_center_half_quat(center: Vec3, half: Vec3, q: Quat) -> Self {
        let m = q.normalize().to_mat33().m;
        Self {
            center,
            axes: [
                Vec3 {
                    x: m[0][0],
                    y: m[1][0],
                    z: m[2][0],
                },
                Vec3 {
                    x: m[0][1],
                    y: m[1][1],
                    z: m[2][1],
                },
                Vec3 {
                    x: m[0][2],
                    y: m[1][2],
                    z: m[2][2],
                },
            ],
            half,
        }
    }

    /// World-space closest point on or inside this OBB to `p`.
    pub fn closest_point(&self, p: Vec3) -> Vec3 {
        let c = vec3_to_i64(self.center);
        let d = sub_i64(vec3_to_i64(p), c);
        let h = [
            abs_raw_i64(self.half.x),
            abs_raw_i64(self.half.y),
            abs_raw_i64(self.half.z),
        ];
        let mut q = c;
        for i in 0..3 {
            let axis = vec3_to_i64(self.axes[i]);
            let dist = dot_q16(d, axis).clamp(-h[i], h[i]);
            q[0] += mul_q16(axis[0], dist);
            q[1] += mul_q16(axis[1], dist);
            q[2] += mul_q16(axis[2], dist);
        }
        vec3_from_i64(q[0], q[1], q[2])
    }

    /// Signed distance from `p` to this OBB surface (negative inside).
    pub fn signed_dist_approx(&self, p: Vec3) -> Fix16 {
        let local = world_to_local_i64(self, p);
        let h = [
            abs_raw_i64(self.half.x),
            abs_raw_i64(self.half.y),
            abs_raw_i64(self.half.z),
        ];
        let qx = local[0].abs() - h[0];
        let qy = local[1].abs() - h[1];
        let qz = local[2].abs() - h[2];
        let ox = qx.max(0);
        let oy = qy.max(0);
        let oz = qz.max(0);
        let outside = len_i64([ox, oy, oz]);
        let inside = qx.max(qy).max(qz).min(0);
        clamp_i64_to_fix16(outside + inside)
    }

    /// Conservative world-space AABB enclosing this OBB.
    pub fn to_aabb(&self) -> Aabb3 {
        let c = vec3_to_i64(self.center);
        let h = [
            abs_raw_i64(self.half.x),
            abs_raw_i64(self.half.y),
            abs_raw_i64(self.half.z),
        ];
        let mut ext = [0i64; 3];
        for i in 0..3 {
            let a = vec3_to_i64(self.axes[i]);
            ext[0] += mul_q16(a[0].abs(), h[i]);
            ext[1] += mul_q16(a[1].abs(), h[i]);
            ext[2] += mul_q16(a[2].abs(), h[i]);
        }
        Aabb3 {
            min: vec3_from_i64(c[0] - ext[0], c[1] - ext[1], c[2] - ext[2]),
            max: vec3_from_i64(c[0] + ext[0], c[1] + ext[1], c[2] + ext[2]),
        }
    }
}

/// Contact result from [`obb3_sphere_cast`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Obb3SphereHit {
    /// Time of impact in `[0, Fix16::ONE]`.
    pub t: Fix16,
    /// Contact point on the OBB surface in world space.
    pub point: Vec3,
    /// Outward unit normal from OBB toward sphere in world space.
    pub normal: Vec3,
    /// `true` when the sphere already overlapped the OBB at `t = 0`.
    pub initial_overlap: bool,
    /// `true` when `t` was rounded conservatively below exact penetration.
    pub conservative: bool,
}

/// Sweeps `sphere` linearly from `sphere.center` to `end_center` against `box3`.
///
/// Transforms the swept segment into OBB local space, checks initial overlap, rejects misses
/// against the radius-expanded AABB slab, and finds the earliest exact time of impact using
/// directional-derivative binary search on the convex box-distance function.
pub fn obb3_sphere_cast(box3: &Obb3, sphere: &Sphere3, end_center: Vec3) -> Option<Obb3SphereHit> {
    let h = [
        abs_raw_i64(box3.half.x),
        abs_raw_i64(box3.half.y),
        abs_raw_i64(box3.half.z),
    ];
    let r = (sphere.radius.to_raw() as i64).max(0);
    let start = world_to_local_i64(box3, sphere.center);
    let end = world_to_local_i64(box3, end_center);

    // 1. Initial overlap check at t = 0.
    let c0 = clamp_box_local(start, h);
    let diff0 = sub_i64(start, c0);
    if len_sq_le_r_sq(diff0, r) {
        let (pt_local, n_local) = if diff0[0] == 0 && diff0[1] == 0 && diff0[2] == 0 {
            nearest_face_projection(start, h)
        } else {
            (c0, normalize_i64(diff0))
        };
        return Some(Obb3SphereHit {
            t: Fix16::ZERO,
            point: local_to_world_point(box3, pt_local),
            normal: local_to_world_dir(box3, n_local),
            initial_overlap: true,
            conservative: false,
        });
    }

    let disp = sub_i64(end, start);
    if disp[0] == 0 && disp[1] == 0 && disp[2] == 0 {
        return None;
    }

    // 2. Conservative slab test against AABB expanded by radius r.
    let exp_h = [h[0] + r, h[1] + r, h[2] + r];
    let (mut lo, mut hi) = ray_aabb_slab_q16(start, disp, exp_h)?;

    let eval_at = |t: i64| -> ([i64; 3], [i64; 3], [i64; 3], bool, i128) {
        let p = [
            start[0] + mul_q16(disp[0], t),
            start[1] + mul_q16(disp[1], t),
            start[2] + mul_q16(disp[2], t),
        ];
        let c = clamp_box_local(p, h);
        let d = sub_i64(p, c);
        let hit = len_sq_le_r_sq(d, r);
        let slope = (d[0] as i128) * (disp[0] as i128)
            + (d[1] as i128) * (disp[1] as i128)
            + (d[2] as i128) * (disp[2] as i128);
        (p, c, d, hit, slope)
    };

    // 3. Direct face hit on entry to expanded slab.
    let (p_lo, c_lo, d_lo, hit_lo, slope_lo) = eval_at(lo);
    let mut conservative = false;
    let t_hit;
    let pt_local;
    let n_local;

    if hit_lo {
        t_hit = lo;
        if d_lo[0] == 0 && d_lo[1] == 0 && d_lo[2] == 0 {
            let (fp, fnrm) = nearest_face_projection(p_lo, h);
            pt_local = fp;
            n_local = fnrm;
        } else {
            pt_local = c_lo;
            n_local = normalize_i64(d_lo);
        }
    } else {
        if slope_lo > 0 {
            return None;
        }
        // Binary search on convex distance^2 - r^2 over [lo, hi] for earliest root.
        let mut found_hit = false;
        let mut iter = 0;
        while hi - lo > 1 && iter < 20 {
            let mid = lo + ((hi - lo) >> 1);
            let (_, _, _, hit_m, slope_m) = eval_at(mid);
            if hit_m {
                found_hit = true;
                hi = mid;
            } else if slope_m > 0 {
                hi = mid;
            } else {
                lo = mid;
            }
            iter += 1;
        }
        let (_, _, _, hit_hi, _) = eval_at(hi);
        if !found_hit && !hit_hi {
            return None;
        }
        t_hit = lo;
        conservative = hi > lo;
        let (p_h, c_h, d_h, _, _) = eval_at(hi);
        if d_h[0] == 0 && d_h[1] == 0 && d_h[2] == 0 {
            let (fp, fnrm) = nearest_face_projection(p_h, h);
            pt_local = fp;
            n_local = fnrm;
        } else {
            pt_local = c_h;
            n_local = normalize_i64(d_h);
        }
    }

    Some(Obb3SphereHit {
        t: clamp_i64_to_fix16(t_hit.clamp(0, ONE_Q16)),
        point: local_to_world_point(box3, pt_local),
        normal: local_to_world_dir(box3, n_local),
        initial_overlap: false,
        conservative,
    })
}

/// 3D rigid body state with linear and angular velocity.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RigidBody3 {
    pub pos: Vec3,
    pub vel: Vec3,
    pub inv_mass: Fix16,
    pub orientation: Quat,
    pub angular_vel: Vec3,
    pub inv_inertia: Fix16,
}

impl RigidBody3 {
    #[inline(always)]
    pub const fn new_sphere(pos: Vec3, inv_mass: Fix16, inv_inertia: Fix16) -> Self {
        Self {
            pos,
            vel: Vec3::ZERO,
            inv_mass,
            orientation: Quat::IDENTITY,
            angular_vel: Vec3::ZERO,
            inv_inertia,
        }
    }

    /// Integrates `orientation` by `angular_vel * dt` using an exact axis-angle quaternion step.
    pub fn integrate_rotation(&mut self, dt: Fix16) {
        let dt_r = dt.to_raw() as i64;
        if dt_r <= 0 {
            return;
        }
        let wx = mul_q16(self.angular_vel.x.to_raw() as i64, dt_r);
        let wy = mul_q16(self.angular_vel.y.to_raw() as i64, dt_r);
        let wz = mul_q16(self.angular_vel.z.to_raw() as i64, dt_r);
        let angle_r = len_i64([wx, wy, wz]);
        if angle_r <= 0 {
            return;
        }
        let axis_i64 = normalize_i64([wx, wy, wz]);
        let axis = vec3_from_i64(axis_i64[0], axis_i64[1], axis_i64[2]);
        let dq = Quat::from_axis_angle(axis, clamp_i64_to_fix16(angle_r));
        self.orientation = dq.mul(self.orientation).normalize();
    }
}

/// Moving or static OBB collider input for [`sphere3_ccd_step`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CcdCollider {
    pub obb: Obb3,
    pub velocity: Vec3,
    pub restitution: Fix16,
    pub friction: Fix16,
}

/// Tuning parameters for [`sphere3_ccd_step`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CcdParams {
    pub radius: Fix16,
    pub duration: Fix16,
    pub bounce_threshold: Fix16,
    pub separation_bias: Fix16,
    pub max_impacts: u8,
}

/// Summary of impacts performed by [`sphere3_ccd_step`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CcdResult {
    pub elapsed: Fix16,
    pub remaining: Fix16,
    pub last_collider: Option<u16>,
    pub impacts: u8,
    pub conservative_hits: u8,
    pub exhausted: bool,
}

/// Advances `body` by continuous swept sphere-vs-OBB collision detection over `params.duration`.
pub fn sphere3_ccd_step(
    body: &mut RigidBody3,
    delta_velocity: Vec3,
    colliders: &[CcdCollider],
    params: &CcdParams,
) -> CcdResult {
    body.vel = add_vec3_clamped(body.vel, delta_velocity);
    let mut elapsed: i64 = 0;
    let mut remaining: i64 = (params.duration.to_raw() as i64).max(0);
    let mut last_collider: Option<u16> = None;
    let mut impacts: u8 = 0;
    let mut conservative_hits: u8 = 0;
    let mut exhausted = false;
    let radius_i64 = (params.radius.to_raw() as i64).max(0);
    let bias_i64 = (params.separation_bias.to_raw() as i64).max(0);

    while remaining > 0 {
        if impacts >= params.max_impacts {
            exhausted = true;
            break;
        }
        let b_pos = vec3_to_i64(body.pos);
        let b_vel = vec3_to_i64(body.vel);

        let mut earliest: Option<(usize, Obb3SphereHit)> = None;
        for (i, col) in colliders.iter().enumerate() {
            let c_vel = vec3_to_i64(col.velocity);
            let rel_v = sub_i64(b_vel, c_vel);
            let end_center = vec3_from_i64(
                b_pos[0] + mul_q16(rel_v[0], remaining),
                b_pos[1] + mul_q16(rel_v[1], remaining),
                b_pos[2] + mul_q16(rel_v[2], remaining),
            );
            let sphere = Sphere3 {
                center: body.pos,
                radius: params.radius,
            };
            if let Some(hit) = obb3_sphere_cast(&col.obb, &sphere, end_center) {
                let take = match earliest {
                    None => true,
                    Some((_, best)) => hit.t < best.t,
                };
                if take {
                    earliest = Some((i, hit));
                }
            }
        }

        let Some((idx, hit)) = earliest else {
            let new_pos = vec3_from_i64(
                b_pos[0] + mul_q16(b_vel[0], remaining),
                b_pos[1] + mul_q16(b_vel[1], remaining),
                b_pos[2] + mul_q16(b_vel[2], remaining),
            );
            body.pos = new_pos;
            body.integrate_rotation(clamp_i64_to_fix16(remaining));
            elapsed += remaining;
            remaining = 0;
            break;
        };

        let dt_hit = mul_q16(remaining, hit.t.to_raw() as i64);
        let adv_pos = [
            b_pos[0] + mul_q16(b_vel[0], dt_hit),
            b_pos[1] + mul_q16(b_vel[1], dt_hit),
            b_pos[2] + mul_q16(b_vel[2], dt_hit),
        ];
        body.pos = vec3_from_i64(adv_pos[0], adv_pos[1], adv_pos[2]);
        body.integrate_rotation(clamp_i64_to_fix16(dt_hit));

        let n = vec3_to_i64(hit.normal);
        let push = if hit.initial_overlap {
            let sep = dot_q16(sub_i64(adv_pos, vec3_to_i64(hit.point)), n);
            (radius_i64 - sep).max(0) + bias_i64
        } else {
            bias_i64
        };
        if push > 0 {
            let p_now = vec3_to_i64(body.pos);
            body.pos = vec3_from_i64(
                p_now[0] + mul_q16(n[0], push),
                p_now[1] + mul_q16(n[1], push),
                p_now[2] + mul_q16(n[2], push),
            );
        }

        elapsed += dt_hit;
        remaining = (remaining - dt_hit).max(0);
        last_collider = Some(idx as u16);
        impacts = impacts.saturating_add(1);
        if hit.conservative {
            conservative_hits = conservative_hits.saturating_add(1);
        }

        let col = &colliders[idx];
        resolve_surface_impulse(
            body,
            params.radius,
            hit.normal,
            col.velocity,
            col.restitution,
            col.friction,
            params.bounce_threshold,
        );
    }

    CcdResult {
        elapsed: clamp_i64_to_fix16(elapsed),
        remaining: clamp_i64_to_fix16(remaining),
        last_collider,
        impacts,
        conservative_hits,
        exhausted,
    }
}

fn resolve_surface_impulse(
    body: &mut RigidBody3,
    radius: Fix16,
    normal: Vec3,
    surface_vel: Vec3,
    restitution: Fix16,
    friction: Fix16,
    bounce_threshold: Fix16,
) {
    let inv_m = body.inv_mass.to_raw() as i64;
    if inv_m <= 0 {
        return;
    }
    let inv_i = (body.inv_inertia.to_raw() as i64).max(0);
    let r_len = (radius.to_raw() as i64).max(0);
    let n = vec3_to_i64(normal);
    let r = [
        -mul_q16(n[0], r_len),
        -mul_q16(n[1], r_len),
        -mul_q16(n[2], r_len),
    ];
    let w = vec3_to_i64(body.angular_vel);
    let w_cross_r = cross_q16(w, r);
    let v_lin = vec3_to_i64(body.vel);
    let s_vel = vec3_to_i64(surface_vel);
    let v_rel = [
        v_lin[0] + w_cross_r[0] - s_vel[0],
        v_lin[1] + w_cross_r[1] - s_vel[1],
        v_lin[2] + w_cross_r[2] - s_vel[2],
    ];
    let vn = dot_q16(v_rel, n);
    if vn >= 0 {
        return;
    }

    let thresh = (bounce_threshold.to_raw() as i64).max(0);
    let e = if -vn >= thresh {
        (restitution.to_raw() as i64).clamp(0, ONE_Q16)
    } else {
        0
    };
    let dv_n = -mul_q16(ONE_Q16 + e, vn);
    let j_n = div_q16(dv_n, inv_m);
    let mut new_v = [
        v_lin[0] + mul_q16(n[0], dv_n),
        v_lin[1] + mul_q16(n[1], dv_n),
        v_lin[2] + mul_q16(n[2], dv_n),
    ];
    let mut new_w = w;

    // Tangential Coulomb friction with rolling angular spin coupling.
    let mu = (friction.to_raw() as i64).max(0);
    let vt = [
        v_rel[0] - mul_q16(n[0], vn),
        v_rel[1] - mul_q16(n[1], vn),
        v_rel[2] - mul_q16(n[2], vn),
    ];
    let vt_len = len_i64(vt);
    if mu > 0 && vt_len > 0 {
        let t_dir = normalize_i64(vt);
        let eff_inv = inv_m + mul_q16(mul_q16(r_len, r_len), inv_i);
        if eff_inv > 0 {
            let jt_unc = div_q16(vt_len, eff_inv);
            let jt_max = mul_q16(mu, j_n.max(0));
            let jt = jt_unc.clamp(0, jt_max);
            let dv_t = mul_q16(jt, inv_m);
            new_v[0] -= mul_q16(t_dir[0], dv_t);
            new_v[1] -= mul_q16(t_dir[1], dv_t);
            new_v[2] -= mul_q16(t_dir[2], dv_t);

            if inv_i > 0 {
                let imp_t = [
                    -mul_q16(t_dir[0], jt),
                    -mul_q16(t_dir[1], jt),
                    -mul_q16(t_dir[2], jt),
                ];
                let torque = cross_q16(r, imp_t);
                new_w[0] += mul_q16(torque[0], inv_i);
                new_w[1] += mul_q16(torque[1], inv_i);
                new_w[2] += mul_q16(torque[2], inv_i);
            }
        }
    }

    body.vel = vec3_from_i64(new_v[0], new_v[1], new_v[2]);
    body.angular_vel = vec3_from_i64(new_w[0], new_w[1], new_w[2]);
}

#[derive(Copy, Clone)]
struct GridLink3 {
    id: u16,
    next: u32,
}

const INVALID_LINK3: u32 = u32::MAX;

/// Deterministic caller-bounded 3D spatial hash grid broadphase.
pub struct SpatialGrid3 {
    cell_size_raw: i64,
    bucket_mask: usize,
    buckets: Vec<u32>,
    links: Vec<GridLink3>,
    overflow: Vec<u16>,
}

impl SpatialGrid3 {
    pub fn new(cell_size: Fix16, bucket_count: usize, max_links: usize) -> Self {
        let cell_size_raw = (cell_size.to_raw() as i64).abs().max(1);
        let buckets_len = bucket_count.max(16).next_power_of_two();
        Self {
            cell_size_raw,
            bucket_mask: buckets_len - 1,
            buckets: vec![INVALID_LINK3; buckets_len],
            links: Vec::with_capacity(max_links),
            overflow: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.buckets.fill(INVALID_LINK3);
        self.links.clear();
        self.overflow.clear();
    }

    pub fn insert(&mut self, id: u16, aabb: Aabb3) {
        let cx0 = floor_div_i64(aabb.min.x.to_raw() as i64, self.cell_size_raw);
        let cx1 = floor_div_i64(aabb.max.x.to_raw() as i64, self.cell_size_raw);
        let cy0 = floor_div_i64(aabb.min.y.to_raw() as i64, self.cell_size_raw);
        let cy1 = floor_div_i64(aabb.max.y.to_raw() as i64, self.cell_size_raw);
        let cz0 = floor_div_i64(aabb.min.z.to_raw() as i64, self.cell_size_raw);
        let cz1 = floor_div_i64(aabb.max.z.to_raw() as i64, self.cell_size_raw);
        let sx = (cx1 - cx0).saturating_add(1);
        let sy = (cy1 - cy0).saturating_add(1);
        let sz = (cz1 - cz0).saturating_add(1);
        let total = sx.saturating_mul(sy).saturating_mul(sz);
        if sx <= 0 || sy <= 0 || sz <= 0 || total > MAX_CELLS_PER_BODY_3D {
            self.overflow.push(id);
            return;
        }
        if self.links.len().saturating_add(total as usize) > self.links.capacity() {
            self.overflow.push(id);
            return;
        }
        let mut cz = cz0;
        while cz <= cz1 {
            let mut cy = cy0;
            while cy <= cy1 {
                let mut cx = cx0;
                while cx <= cx1 {
                    let bucket = hash_cell3(cx, cy, cz) & self.bucket_mask;
                    let link_idx = self.links.len() as u32;
                    let prev = self.buckets[bucket];
                    self.links.push(GridLink3 { id, next: prev });
                    self.buckets[bucket] = link_idx;
                    cx += 1;
                }
                cy += 1;
            }
            cz += 1;
        }
    }

    pub fn query(&self, aabb: Aabb3, out: &mut Vec<u16>) {
        out.clear();
        out.extend_from_slice(&self.overflow);
        let cx0 = floor_div_i64(aabb.min.x.to_raw() as i64, self.cell_size_raw);
        let cx1 = floor_div_i64(aabb.max.x.to_raw() as i64, self.cell_size_raw);
        let cy0 = floor_div_i64(aabb.min.y.to_raw() as i64, self.cell_size_raw);
        let cy1 = floor_div_i64(aabb.max.y.to_raw() as i64, self.cell_size_raw);
        let cz0 = floor_div_i64(aabb.min.z.to_raw() as i64, self.cell_size_raw);
        let cz1 = floor_div_i64(aabb.max.z.to_raw() as i64, self.cell_size_raw);
        let sx = (cx1 - cx0).saturating_add(1);
        let sy = (cy1 - cy0).saturating_add(1);
        let sz = (cz1 - cz0).saturating_add(1);
        let total = sx.saturating_mul(sy).saturating_mul(sz);
        if sx <= 0 || sy <= 0 || sz <= 0 || total > MAX_CELLS_PER_BODY_3D {
            for link in &self.links {
                out.push(link.id);
            }
        } else {
            let mut cz = cz0;
            while cz <= cz1 {
                let mut cy = cy0;
                while cy <= cy1 {
                    let mut cx = cx0;
                    while cx <= cx1 {
                        let mut idx = self.buckets[hash_cell3(cx, cy, cz) & self.bucket_mask];
                        while idx != INVALID_LINK3 {
                            let link = self.links[idx as usize];
                            out.push(link.id);
                            idx = link.next;
                        }
                        cx += 1;
                    }
                    cy += 1;
                }
                cz += 1;
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

/// Actor shape and dynamics kind inside [`Physics3World`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Physics3Kind {
    StaticBox { obb: Obb3 },
    KinematicBox { obb: Obb3, velocity: Vec3 },
    DynamicSphere { body: RigidBody3, radius: Fix16 },
    StaticPlane { plane: Plane3 },
}

/// Surface response material (`min` combines two interacting materials).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Physics3Material {
    pub friction: Fix16,
    pub restitution: Fix16,
}

impl Default for Physics3Material {
    fn default() -> Self {
        Self {
            friction: Fix16::HALF,
            restitution: Fix16::HALF,
        }
    }
}

/// Actor stored inside [`Physics3World`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Physics3Actor {
    pub kind: Physics3Kind,
    pub material: Physics3Material,
    pub category: u16,
    pub mask: u16,
}

/// Fixed-tick deterministic 3D physics world supporting boxes, planes, and rolling dynamic spheres.
pub struct Physics3World {
    pub gravity: Vec3,
    pub separation_bias: Fix16,
    pub bounce_threshold: Fix16,
    pub max_impacts: u8,
    actors: Vec<Option<Physics3Actor>>,
    grid: SpatialGrid3,
    candidates: Vec<u16>,
    colliders_scratch: Vec<CcdCollider>,
}

impl Physics3World {
    pub fn new(capacity: usize, cell_size: Fix16, gravity: Vec3) -> Self {
        let cap = capacity.min(u16::MAX as usize);
        Self {
            gravity,
            separation_bias: Fix16::from_raw(64),
            bounce_threshold: Fix16::from_ratio(1, 2),
            max_impacts: 4,
            actors: vec![None; cap],
            grid: SpatialGrid3::new(cell_size, cap.saturating_mul(4).max(16), cap.saturating_mul(8).max(32)),
            candidates: Vec::with_capacity(cap),
            colliders_scratch: Vec::with_capacity(cap),
        }
    }

    pub fn insert(&mut self, actor: Physics3Actor) -> Option<u16> {
        for (i, slot) in self.actors.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(actor);
                return Some(i as u16);
            }
        }
        None
    }

    pub fn remove(&mut self, id: u16) -> bool {
        let Some(slot) = self.actors.get_mut(id as usize) else {
            return false;
        };
        if slot.is_some() {
            *slot = None;
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn get(&self, id: u16) -> Option<&Physics3Actor> {
        self.actors.get(id as usize)?.as_ref()
    }

    #[inline]
    pub fn get_mut(&mut self, id: u16) -> Option<&mut Physics3Actor> {
        self.actors.get_mut(id as usize)?.as_mut()
    }

    pub fn set_kinematic_velocity(&mut self, id: u16, velocity: Vec3) -> bool {
        let Some(actor) = self.get_mut(id) else {
            return false;
        };
        if let Physics3Kind::KinematicBox { velocity: v, .. } = &mut actor.kind {
            *v = velocity;
            true
        } else {
            false
        }
    }

    /// Advances all actors by fixed timestep `dt`.
    pub fn step(&mut self, dt: Fix16) {
        let dt_r = dt.to_raw() as i64;
        if dt_r <= 0 {
            return;
        }

        // 1. Move kinematic boxes and rebuild 3D broadphase grid.
        self.grid.clear();
        for i in 0..self.actors.len() {
            if let Some(actor) = &mut self.actors[i] {
                match &mut actor.kind {
                    Physics3Kind::KinematicBox { obb, velocity } => {
                        let c = vec3_to_i64(obb.center);
                        let v = vec3_to_i64(*velocity);
                        obb.center = vec3_from_i64(
                            c[0] + mul_q16(v[0], dt_r),
                            c[1] + mul_q16(v[1], dt_r),
                            c[2] + mul_q16(v[2], dt_r),
                        );
                        self.grid.insert(i as u16, obb.to_aabb());
                    }
                    Physics3Kind::StaticBox { obb } => {
                        self.grid.insert(i as u16, obb.to_aabb());
                    }
                    Physics3Kind::DynamicSphere { .. } | Physics3Kind::StaticPlane { .. } => {}
                }
            }
        }

        let g_r = vec3_to_i64(self.gravity);
        let dv = vec3_from_i64(
            mul_q16(g_r[0], dt_r),
            mul_q16(g_r[1], dt_r),
            mul_q16(g_r[2], dt_r),
        );

        // 2. Step each dynamic sphere against static/kinematic OBBs (CCD) and infinite planes.
        for i in 0..self.actors.len() {
            let Some(actor) = self.actors[i] else {
                continue;
            };
            let Physics3Kind::DynamicSphere { mut body, radius } = actor.kind else {
                continue;
            };

            let r_i64 = (radius.to_raw() as i64).max(0);
            let p0 = vec3_to_i64(body.pos);
            let v0 = add_i64(vec3_to_i64(body.vel), vec3_to_i64(dv));
            let p1 = [
                p0[0] + mul_q16(v0[0], dt_r),
                p0[1] + mul_q16(v0[1], dt_r),
                p0[2] + mul_q16(v0[2], dt_r),
            ];
            let sweep_aabb = Aabb3 {
                min: vec3_from_i64(
                    p0[0].min(p1[0]) - r_i64,
                    p0[1].min(p1[1]) - r_i64,
                    p0[2].min(p1[2]) - r_i64,
                ),
                max: vec3_from_i64(
                    p0[0].max(p1[0]) + r_i64,
                    p0[1].max(p1[1]) + r_i64,
                    p0[2].max(p1[2]) + r_i64,
                ),
            };

            self.grid.query(sweep_aabb, &mut self.candidates);
            self.colliders_scratch.clear();
            for &cid in &self.candidates {
                if cid as usize == i {
                    continue;
                }
                let Some(other) = self.actors[cid as usize] else {
                    continue;
                };
                if !filters_match(actor.category, actor.mask, other.category, other.mask) {
                    continue;
                }
                let restitution = actor.material.restitution.min(other.material.restitution);
                let friction = actor.material.friction.min(other.material.friction);
                match other.kind {
                    Physics3Kind::StaticBox { obb } => {
                        self.colliders_scratch.push(CcdCollider {
                            obb,
                            velocity: Vec3::ZERO,
                            restitution,
                            friction,
                        });
                    }
                    Physics3Kind::KinematicBox { obb, velocity } => {
                        self.colliders_scratch.push(CcdCollider {
                            obb,
                            velocity,
                            restitution,
                            friction,
                        });
                    }
                    Physics3Kind::DynamicSphere { .. } | Physics3Kind::StaticPlane { .. } => {}
                }
            }

            let params = CcdParams {
                radius,
                duration: dt,
                bounce_threshold: self.bounce_threshold,
                separation_bias: self.separation_bias,
                max_impacts: self.max_impacts,
            };
            sphere3_ccd_step(&mut body, dv, &self.colliders_scratch, &params);

            // Infinite static planes.
            for j in 0..self.actors.len() {
                if j == i {
                    continue;
                }
                let Some(other) = self.actors[j] else {
                    continue;
                };
                let Physics3Kind::StaticPlane { plane } = other.kind else {
                    continue;
                };
                if !filters_match(actor.category, actor.mask, other.category, other.mask) {
                    continue;
                }
                let dist = (plane.signed_dist(body.pos).to_raw() as i64) - r_i64;
                if dist < 0 {
                    let n = vec3_to_i64(plane.normal);
                    let p = vec3_to_i64(body.pos);
                    let push = -dist + (self.separation_bias.to_raw() as i64).max(0);
                    body.pos = vec3_from_i64(
                        p[0] + mul_q16(n[0], push),
                        p[1] + mul_q16(n[1], push),
                        p[2] + mul_q16(n[2], push),
                    );
                    let restitution = actor.material.restitution.min(other.material.restitution);
                    let friction = actor.material.friction.min(other.material.friction);
                    resolve_surface_impulse(
                        &mut body,
                        radius,
                        plane.normal,
                        Vec3::ZERO,
                        restitution,
                        friction,
                        self.bounce_threshold,
                    );
                }
            }

            if let Some(slot) = &mut self.actors[i] {
                slot.kind = Physics3Kind::DynamicSphere { body, radius };
            }
        }

        // 3. Pairwise DynamicSphere vs DynamicSphere resolution in ascending index order.
        let n_actors = self.actors.len();
        for i in 0..n_actors {
            let Some(actor_i) = self.actors[i] else {
                continue;
            };
            let Physics3Kind::DynamicSphere {
                body: mut bi,
                radius: ri,
            } = actor_i.kind
            else {
                continue;
            };
            for j in (i + 1)..n_actors {
                let Some(actor_j) = self.actors[j] else {
                    continue;
                };
                let Physics3Kind::DynamicSphere {
                    body: mut bj,
                    radius: rj,
                } = actor_j.kind
                else {
                    continue;
                };
                if !filters_match(actor_i.category, actor_i.mask, actor_j.category, actor_j.mask) {
                    continue;
                }
                let pi = vec3_to_i64(bi.pos);
                let pj = vec3_to_i64(bj.pos);
                let d = sub_i64(pj, pi);
                let min_dist = (ri.to_raw() as i64).max(0) + (rj.to_raw() as i64).max(0);
                if min_dist <= 0 || !len_sq_le_r_sq(d, min_dist) {
                    continue;
                }
                let dist = len_i64(d);
                let normal = if dist > 0 {
                    normalize_i64(d)
                } else {
                    [ONE_Q16, 0, 0]
                };
                let pen = min_dist - dist;
                let inv_mi = (bi.inv_mass.to_raw() as i64).max(0);
                let inv_mj = (bj.inv_mass.to_raw() as i64).max(0);
                let inv_sum = inv_mi + inv_mj;
                if inv_sum <= 0 {
                    continue;
                }
                let corr_i = mul_q16(pen, div_q16(inv_mi, inv_sum));
                let corr_j = pen - corr_i;
                bi.pos = vec3_from_i64(
                    pi[0] - mul_q16(normal[0], corr_i),
                    pi[1] - mul_q16(normal[1], corr_i),
                    pi[2] - mul_q16(normal[2], corr_i),
                );
                bj.pos = vec3_from_i64(
                    pj[0] + mul_q16(normal[0], corr_j),
                    pj[1] + mul_q16(normal[1], corr_j),
                    pj[2] + mul_q16(normal[2], corr_j),
                );

                let vi = vec3_to_i64(bi.vel);
                let vj = vec3_to_i64(bj.vel);
                let rel = sub_i64(vj, vi);
                let vn = dot_q16(rel, normal);
                if vn < 0 {
                    let rest = actor_i.material.restitution.min(actor_j.material.restitution);
                    let thresh = (self.bounce_threshold.to_raw() as i64).max(0);
                    let e = if -vn >= thresh {
                        (rest.to_raw() as i64).clamp(0, ONE_Q16)
                    } else {
                        0
                    };
                    let j_imp = div_q16(-mul_q16(ONE_Q16 + e, vn), inv_sum);
                    let dvi = mul_q16(j_imp, inv_mi);
                    let dvj = mul_q16(j_imp, inv_mj);
                    bi.vel = vec3_from_i64(
                        vi[0] - mul_q16(normal[0], dvi),
                        vi[1] - mul_q16(normal[1], dvi),
                        vi[2] - mul_q16(normal[2], dvi),
                    );
                    bj.vel = vec3_from_i64(
                        vj[0] + mul_q16(normal[0], dvj),
                        vj[1] + mul_q16(normal[1], dvj),
                        vj[2] + mul_q16(normal[2], dvj),
                    );
                }

                if let Some(slot_j) = &mut self.actors[j] {
                    slot_j.kind = Physics3Kind::DynamicSphere {
                        body: bj,
                        radius: rj,
                    };
                }
            }
            if let Some(slot_i) = &mut self.actors[i] {
                slot_i.kind = Physics3Kind::DynamicSphere {
                    body: bi,
                    radius: ri,
                };
            }
        }
    }
}

#[inline(always)]
fn abs_raw_i64(v: Fix16) -> i64 {
    (v.to_raw() as i64).abs()
}

#[inline(always)]
fn clamp_i64_to_fix16(v: i64) -> Fix16 {
    Fix16::from_raw(v.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

#[inline(always)]
fn vec3_to_i64(v: Vec3) -> [i64; 3] {
    [
        v.x.to_raw() as i64,
        v.y.to_raw() as i64,
        v.z.to_raw() as i64,
    ]
}

#[inline(always)]
fn vec3_from_i64(x: i64, y: i64, z: i64) -> Vec3 {
    Vec3 {
        x: clamp_i64_to_fix16(x),
        y: clamp_i64_to_fix16(y),
        z: clamp_i64_to_fix16(z),
    }
}

#[inline(always)]
fn add_vec3_clamped(a: Vec3, b: Vec3) -> Vec3 {
    vec3_from_i64(
        (a.x.to_raw() as i64) + (b.x.to_raw() as i64),
        (a.y.to_raw() as i64) + (b.y.to_raw() as i64),
        (a.z.to_raw() as i64) + (b.z.to_raw() as i64),
    )
}

#[inline(always)]
fn add_i64(a: [i64; 3], b: [i64; 3]) -> [i64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline(always)]
fn sub_i64(a: [i64; 3], b: [i64; 3]) -> [i64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline(always)]
fn mul_q16(a: i64, b: i64) -> i64 {
    (((a as i128) * (b as i128)) >> 16) as i64
}

#[inline(always)]
fn div_q16(num: i64, den: i64) -> i64 {
    if den == 0 {
        return 0;
    }
    (((num as i128) << 16) / (den as i128)) as i64
}

#[inline(always)]
fn dot_q16(a: [i64; 3], b: [i64; 3]) -> i64 {
    let s = (a[0] as i128) * (b[0] as i128)
        + (a[1] as i128) * (b[1] as i128)
        + (a[2] as i128) * (b[2] as i128);
    (s >> 16) as i64
}

#[inline(always)]
fn cross_q16(a: [i64; 3], b: [i64; 3]) -> [i64; 3] {
    [
        mul_q16(a[1], b[2]) - mul_q16(a[2], b[1]),
        mul_q16(a[2], b[0]) - mul_q16(a[0], b[2]),
        mul_q16(a[0], b[1]) - mul_q16(a[1], b[0]),
    ]
}

#[inline(always)]
fn len_sq_le_r_sq(v: [i64; 3], r: i64) -> bool {
    let lhs = (v[0] as i128) * (v[0] as i128)
        + (v[1] as i128) * (v[1] as i128)
        + (v[2] as i128) * (v[2] as i128);
    let rhs = (r as i128) * (r as i128);
    lhs <= rhs
}

#[inline]
fn isqrt_u64(mut n: u64) -> u64 {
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

#[inline]
fn len_i64(v: [i64; 3]) -> i64 {
    let sum = (v[0] as i128) * (v[0] as i128)
        + (v[1] as i128) * (v[1] as i128)
        + (v[2] as i128) * (v[2] as i128);
    if sum <= (u64::MAX as i128) {
        isqrt_u64(sum as u64) as i64
    } else {
        let mut s = sum;
        let mut shift = 0u32;
        while s > (u64::MAX as i128) {
            s >>= 2;
            shift += 1;
        }
        (isqrt_u64(s as u64) as i64) << shift
    }
}

#[inline]
fn normalize_i64(v: [i64; 3]) -> [i64; 3] {
    let l = len_i64(v);
    if l == 0 {
        return [0, ONE_Q16, 0];
    }
    [div_q16(v[0], l), div_q16(v[1], l), div_q16(v[2], l)]
}

#[inline(always)]
fn clamp_box_local(p: [i64; 3], h: [i64; 3]) -> [i64; 3] {
    [
        p[0].clamp(-h[0], h[0]),
        p[1].clamp(-h[1], h[1]),
        p[2].clamp(-h[2], h[2]),
    ]
}

fn nearest_face_projection(p: [i64; 3], h: [i64; 3]) -> ([i64; 3], [i64; 3]) {
    let dx = h[0] - p[0].abs();
    let dy = h[1] - p[1].abs();
    let dz = h[2] - p[2].abs();
    if dx <= dy && dx <= dz {
        let sx = if p[0] >= 0 { 1 } else { -1 };
        ([sx * h[0], p[1], p[2]], [sx * ONE_Q16, 0, 0])
    } else if dy <= dz {
        let sy = if p[1] >= 0 { 1 } else { -1 };
        ([p[0], sy * h[1], p[2]], [0, sy * ONE_Q16, 0])
    } else {
        let sz = if p[2] >= 0 { 1 } else { -1 };
        ([p[0], p[1], sz * h[2]], [0, 0, sz * ONE_Q16])
    }
}

#[inline]
fn world_to_local_i64(obb: &Obb3, p: Vec3) -> [i64; 3] {
    let d = sub_i64(vec3_to_i64(p), vec3_to_i64(obb.center));
    [
        dot_q16(d, vec3_to_i64(obb.axes[0])),
        dot_q16(d, vec3_to_i64(obb.axes[1])),
        dot_q16(d, vec3_to_i64(obb.axes[2])),
    ]
}

#[inline]
fn local_to_world_dir(obb: &Obb3, d: [i64; 3]) -> Vec3 {
    let a0 = vec3_to_i64(obb.axes[0]);
    let a1 = vec3_to_i64(obb.axes[1]);
    let a2 = vec3_to_i64(obb.axes[2]);
    let wx = mul_q16(a0[0], d[0]) + mul_q16(a1[0], d[1]) + mul_q16(a2[0], d[2]);
    let wy = mul_q16(a0[1], d[0]) + mul_q16(a1[1], d[1]) + mul_q16(a2[1], d[2]);
    let wz = mul_q16(a0[2], d[0]) + mul_q16(a1[2], d[1]) + mul_q16(a2[2], d[2]);
    let n = normalize_i64([wx, wy, wz]);
    vec3_from_i64(n[0], n[1], n[2])
}

#[inline]
fn local_to_world_point(obb: &Obb3, l: [i64; 3]) -> Vec3 {
    let c = vec3_to_i64(obb.center);
    let a0 = vec3_to_i64(obb.axes[0]);
    let a1 = vec3_to_i64(obb.axes[1]);
    let a2 = vec3_to_i64(obb.axes[2]);
    vec3_from_i64(
        c[0] + mul_q16(a0[0], l[0]) + mul_q16(a1[0], l[1]) + mul_q16(a2[0], l[2]),
        c[1] + mul_q16(a0[1], l[0]) + mul_q16(a1[1], l[1]) + mul_q16(a2[1], l[2]),
        c[2] + mul_q16(a0[2], l[0]) + mul_q16(a1[2], l[1]) + mul_q16(a2[2], l[2]),
    )
}

fn ray_aabb_slab_q16(start: [i64; 3], disp: [i64; 3], half: [i64; 3]) -> Option<(i64, i64)> {
    let mut t_min: i64 = 0;
    let mut t_max: i64 = ONE_Q16;
    for i in 0..3 {
        if disp[i] == 0 {
            if start[i] < -half[i] || start[i] > half[i] {
                return None;
            }
        } else {
            let t0 = div_q16(-half[i] - start[i], disp[i]);
            let t1 = div_q16(half[i] - start[i], disp[i]);
            let (near, far) = if t0 <= t1 { (t0, t1) } else { (t1, t0) };
            t_min = t_min.max(near);
            t_max = t_max.min(far);
            if t_min > t_max {
                return None;
            }
        }
    }
    Some((t_min.clamp(0, ONE_Q16), t_max.clamp(0, ONE_Q16)))
}

#[inline(always)]
fn floor_div_i64(a: i64, b: i64) -> i64 {
    let q = a / b;
    let r = a % b;
    if r != 0 && a < 0 { q - 1 } else { q }
}

#[inline(always)]
fn hash_cell3(cx: i64, cy: i64, cz: i64) -> usize {
    let x = (cx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let y = (cy as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (cz as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((x ^ y ^ z) >> 16) as usize
}

#[inline(always)]
fn filters_match(a_cat: u16, a_mask: u16, b_cat: u16, b_mask: u16) -> bool {
    (a_mask & b_cat) != 0 && (b_mask & a_cat) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(v: i32) -> Fix16 {
        Fix16::from_int(v)
    }

    fn v(x: i32, y: i32, z: i32) -> Vec3 {
        Vec3 {
            x: f(x),
            y: f(y),
            z: f(z),
        }
    }

    #[test]
    fn obb3_sphere_cast_head_on_and_miss() {
        let box3 = Obb3::axis_aligned(v(0, 0, 0), v(2, 2, 2));
        let sphere = Sphere3 {
            center: v(0, 5, 0),
            radius: f(1),
        };
        let hit = obb3_sphere_cast(&box3, &sphere, v(0, 1, 0)).unwrap();
        assert!(!hit.initial_overlap);
        // Surface at y = 2, sphere hits at center y = 3, segment 5 -> 1 => t = 0.5.
        assert!((hit.t.to_raw() - Fix16::HALF.to_raw()).abs() <= 4);
        assert!((hit.point.y.to_raw() - f(2).to_raw()).abs() <= 4);
        assert!((hit.normal.y.to_raw() - Fix16::ONE.to_raw()).abs() <= 4);

        // Parallel miss along X.
        let miss = Sphere3 {
            center: v(10, 5, 0),
            radius: f(1),
        };
        assert!(obb3_sphere_cast(&box3, &miss, v(10, -5, 0)).is_none());
    }

    #[test]
    fn obb3_sphere_cast_rotated_and_initial_overlap() {
        let q = Quat::from_axis_angle(v(0, 0, 1), Fix16::HALF_PI);
        let box3 = Obb3::from_center_half_quat(v(0, 0, 0), v(4, 1, 1), q);
        // Rotated 90 deg around Z -> extent is now 1 along X, 4 along Y.
        let sphere = Sphere3 {
            center: v(5, 0, 0),
            radius: f(1),
        };
        let hit = obb3_sphere_cast(&box3, &sphere, v(0, 0, 0)).unwrap();
        assert!(!hit.initial_overlap);
        assert!((hit.point.x.to_raw() - f(1).to_raw()).abs() <= 64);
        assert!((hit.normal.x.to_raw() - Fix16::ONE.to_raw()).abs() <= 64);
        assert!(hit.t > Fix16::ZERO && hit.t < Fix16::ONE);

        // Initial overlap inside box center.
        let inside = Sphere3 {
            center: Vec3 {
                x: Fix16::from_ratio(1, 2),
                y: Fix16::ZERO,
                z: Fix16::ZERO,
            },
            radius: f(1),
        };
        let ov = obb3_sphere_cast(&box3, &inside, v(5, 0, 0)).unwrap();
        assert!(ov.initial_overlap);
        assert_eq!(ov.t, Fix16::ZERO);
    }

    #[test]
    fn sphere3_ccd_bounce_corner_and_friction_spin() {
        let floor = CcdCollider {
            obb: Obb3::axis_aligned(v(0, -1, 0), v(10, 1, 10)),
            velocity: Vec3::ZERO,
            restitution: Fix16::ONE,
            friction: Fix16::ZERO,
        };
        let mut body = RigidBody3::new_sphere(v(0, 3, 0), Fix16::ONE, Fix16::ONE);
        body.vel = v(0, -4, 0);
        let params = CcdParams {
            radius: f(1),
            duration: Fix16::ONE,
            bounce_threshold: Fix16::from_ratio(1, 4),
            separation_bias: Fix16::from_raw(64),
            max_impacts: 4,
        };
        let res = sphere3_ccd_step(&mut body, Vec3::ZERO, &[floor], &params);
        assert_eq!(res.impacts, 1);
        assert_eq!(res.last_collider, Some(0));
        assert!(!res.exhausted);
        assert!(body.vel.y > f(3));
        assert!(body.pos.y >= f(1));

        // Multi-impact corner: right wall + floor.
        let wall = CcdCollider {
            obb: Obb3::axis_aligned(v(3, 2, 0), v(1, 5, 10)),
            velocity: Vec3::ZERO,
            restitution: Fix16::ONE,
            friction: Fix16::ZERO,
        };
        let mut corner_body = RigidBody3::new_sphere(v(0, 2, 0), Fix16::ONE, Fix16::ONE);
        corner_body.vel = v(6, -6, 0);
        let res2 = sphere3_ccd_step(&mut corner_body, Vec3::ZERO, &[floor, wall], &params);
        assert!(res2.impacts >= 2);
        assert!(corner_body.vel.x < Fix16::ZERO);
        assert!(corner_body.vel.y > Fix16::ZERO);

        // Friction spin coupling when sliding horizontally on floor.
        let rough_floor = CcdCollider {
            obb: Obb3::axis_aligned(v(0, -1, 0), v(10, 1, 10)),
            velocity: Vec3::ZERO,
            restitution: Fix16::HALF,
            friction: Fix16::HALF,
        };
        let mut spin_body = RigidBody3::new_sphere(v(0, 2, 0), Fix16::ONE, Fix16::ONE);
        spin_body.vel = v(5, -4, 0);
        let res3 = sphere3_ccd_step(&mut spin_body, Vec3::ZERO, &[rough_floor], &params);
        assert_eq!(res3.impacts, 1);
        assert!(spin_body.vel.x < f(5));
        // Sliding +X on top face produces negative Z angular velocity (rolling forward).
        assert!(spin_body.angular_vel.z < Fix16::ZERO);
    }

    #[test]
    fn physics3_world_falling_sphere_bounces_and_settles() {
        let mut world = Physics3World::new(8, f(4), v(0, -10, 0));
        let floor_plane = Physics3Actor {
            kind: Physics3Kind::StaticPlane {
                plane: Plane3::new(v(0, 1, 0), Fix16::ZERO),
            },
            material: Physics3Material {
                friction: Fix16::HALF,
                restitution: Fix16::HALF,
            },
            category: 1,
            mask: 1,
        };
        let box_step = Physics3Actor {
            kind: Physics3Kind::StaticBox {
                obb: Obb3::axis_aligned(v(5, 0, 0), v(2, 1, 2)),
            },
            material: Physics3Material {
                friction: Fix16::HALF,
                restitution: Fix16::HALF,
            },
            category: 1,
            mask: 1,
        };
        let ball = Physics3Actor {
            kind: Physics3Kind::DynamicSphere {
                body: RigidBody3::new_sphere(v(0, 5, 0), Fix16::ONE, Fix16::ONE),
                radius: f(1),
            },
            material: Physics3Material {
                friction: Fix16::HALF,
                restitution: Fix16::HALF,
            },
            category: 1,
            mask: 1,
        };
        let box_ball = Physics3Actor {
            kind: Physics3Kind::DynamicSphere {
                body: RigidBody3::new_sphere(v(5, 5, 0), Fix16::ONE, Fix16::ONE),
                radius: f(1),
            },
            material: Physics3Material {
                friction: Fix16::HALF,
                restitution: Fix16::HALF,
            },
            category: 1,
            mask: 1,
        };
        world.insert(floor_plane).unwrap();
        world.insert(box_step).unwrap();
        let b_id = world.insert(ball).unwrap();
        let bb_id = world.insert(box_ball).unwrap();

        let dt = Fix16::from_ratio(1, 30);
        for _ in 0..180 {
            world.step(dt);
        }

        let Physics3Kind::DynamicSphere { body: b1, .. } = world.get(b_id).unwrap().kind else {
            panic!("expected DynamicSphere");
        };
        assert!((b1.pos.y.to_raw() - f(1).to_raw()).abs() < Fix16::from_ratio(1, 8).to_raw());
        assert!(b1.vel.y.abs() < f(1));

        let Physics3Kind::DynamicSphere { body: b2, .. } = world.get(bb_id).unwrap().kind else {
            panic!("expected DynamicSphere");
        };
        // Box top is y = 1, radius = 1 -> sphere rests near y = 2.
        assert!((b2.pos.y.to_raw() - f(2).to_raw()).abs() < Fix16::from_ratio(1, 8).to_raw());
    }

    #[test]
    fn rolling_sphere_integrates_orientation_and_spatial_grid3_sorts() {
        let mut world = Physics3World::new(4, f(2), v(0, -10, 0));
        world
            .insert(Physics3Actor {
                kind: Physics3Kind::StaticPlane {
                    plane: Plane3::new(v(0, 1, 0), Fix16::ZERO),
                },
                material: Physics3Material {
                    friction: Fix16::ONE,
                    restitution: Fix16::ZERO,
                },
                category: 1,
                mask: 1,
            })
            .unwrap();
        let mut ball = RigidBody3::new_sphere(v(0, 1, 0), Fix16::ONE, Fix16::ONE);
        ball.vel = v(4, 0, 0);
        let id = world
            .insert(Physics3Actor {
                kind: Physics3Kind::DynamicSphere {
                    body: ball,
                    radius: f(1),
                },
                material: Physics3Material {
                    friction: Fix16::ONE,
                    restitution: Fix16::ZERO,
                },
                category: 1,
                mask: 1,
            })
            .unwrap();
        let dt = Fix16::from_ratio(1, 30);
        for _ in 0..10 {
            world.step(dt);
        }
        let Physics3Kind::DynamicSphere { body, .. } = world.get(id).unwrap().kind else {
            panic!("expected DynamicSphere");
        };
        assert!(body.angular_vel.z < Fix16::ZERO);
        assert_ne!(body.orientation, Quat::IDENTITY);

        let mut grid = SpatialGrid3::new(f(2), 16, 32);
        grid.insert(7, Aabb3::from_center_half(v(0, 0, 0), v(3, 3, 3)));
        grid.insert(2, Aabb3::from_center_half(v(1, 1, 1), v(1, 1, 1)));
        let mut out = Vec::new();
        grid.query(Aabb3::from_center_half(v(0, 0, 0), v(2, 2, 2)), &mut out);
        assert_eq!(out, vec![2, 7]);
    }
}
