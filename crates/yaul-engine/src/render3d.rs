//! Pure-integer 3D quad rendering pipeline targeting Saturn VDP1.
//!
//! Uses a left-handed view basis (`+X` right, `+Y` up, `+Z` forward into the screen) and
//! VDP1 centered screen coordinates `[-width/2, width/2)` x `[-height/2, height/2)` where
//! `+Y` in world space projects upward (negative screen Y).

use alloc::vec::Vec;
#[cfg(feature = "saturn")]
use core::cell::Cell;

use crate::math::{Fix16, Mat33, Mat4, Mat43, Rgb1555, Vec3};

/// Four-vertex 3D quad (triangles encode `v[3] == v[2]`).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Quad3 {
    pub v: [Vec3; 4],
}

/// Four-vertex 2D screen-space quad in native VDP1 centered integer coordinates.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Quad2 {
    pub x: [i16; 4],
    pub y: [i16; 4],
}

/// Perspective 3D camera using `+Z` forward view space.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Camera3d {
    pub eye: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub fov_y: Fix16,
    pub aspect: Fix16,
    pub near_z: Fix16,
    pub far_z: Fix16,
    pub view_proj: Mat4,
    pub forward: Vec3,
}

impl Camera3d {
    pub fn new(
        eye: Vec3,
        target: Vec3,
        up: Vec3,
        fov_y: Fix16,
        aspect: Fix16,
        near_z: Fix16,
        far_z: Fix16,
    ) -> Self {
        let mut cam = Self {
            eye,
            target,
            up,
            fov_y,
            aspect,
            near_z,
            far_z,
            view_proj: Mat4::IDENTITY,
            forward: Vec3::UNIT_Z,
        };
        cam.update();
        cam
    }

    pub fn update(&mut self) {
        let fwd = (self.target - self.eye).normalize();
        self.forward = if fwd == Vec3::ZERO { Vec3::UNIT_Z } else { fwd };
        let view = Mat4::look_at(self.eye, self.target, self.up);
        let proj = Mat4::perspective(self.fov_y, self.aspect, self.near_z, self.far_z);
        self.view_proj = proj.mul_mat4(view);
    }

    /// Projects a world-space point into centered screen coordinates and view depth.
    pub fn project_point(&self, p: Vec3, half_w: Fix16, half_h: Fix16) -> Option<(i32, i32, Fix16)> {
        let (cx, cy, _cz, cw) = self.view_proj.transform_point_clip(p);
        if cw.0 <= 0 {
            return None;
        }
        let sx = (((cx.0 as i64) * (half_w.0 as i64)) / (cw.0 as i64)) >> 16;
        let sy = -((((cy.0 as i64) * (half_h.0 as i64)) / (cw.0 as i64)) >> 16);
        Some((sx as i32, sy as i32, cw))
    }
}

impl Default for Camera3d {
    fn default() -> Self {
        Self::new(
            Vec3::from_ints(0, 2, -6),
            Vec3::ZERO,
            Vec3::UNIT_Y,
            Fix16::HALF_PI,
            Fix16::from_ratio(320, 224),
            Fix16::HALF,
            Fix16::from_int(128),
        )
    }
}

/// Smooth trailing camera that lerps toward `target + offset`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FollowCamera3d {
    pub target: Vec3,
    pub offset: Vec3,
    pub current_eye: Vec3,
    pub lerp_factor: Fix16,
    pub fov_y: Fix16,
    pub aspect: Fix16,
    pub near_z: Fix16,
    pub far_z: Fix16,
}

impl FollowCamera3d {
    pub fn new(target: Vec3, offset: Vec3, lerp_factor: Fix16, aspect: Fix16) -> Self {
        Self {
            target,
            offset,
            current_eye: target + offset,
            lerp_factor,
            fov_y: Fix16::HALF_PI,
            aspect,
            near_z: Fix16::HALF,
            far_z: Fix16::from_int(128),
        }
    }

    pub fn snap(&mut self) {
        self.current_eye = self.target + self.offset;
    }

    pub fn step(&mut self, target: Vec3) {
        self.target = target;
        let desired = target + self.offset;
        self.current_eye = self.current_eye.lerp(desired, self.lerp_factor);
    }

    pub fn to_camera3d(&self) -> Camera3d {
        Camera3d::new(
            self.current_eye,
            self.target,
            Vec3::UNIT_Y,
            self.fov_y,
            self.aspect,
            self.near_z,
            self.far_z,
        )
    }
}

/// Spherical orbit camera around `target` using 16-bit full-turn angles.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct OrbitCamera3d {
    pub target: Vec3,
    pub yaw: u16,
    pub pitch: i16,
    pub distance: Fix16,
    pub fov_y: Fix16,
    pub aspect: Fix16,
    pub near_z: Fix16,
    pub far_z: Fix16,
}

impl OrbitCamera3d {
    const MAX_PITCH: i16 = 15_000;

    pub fn new(target: Vec3, yaw: u16, pitch: i16, distance: Fix16, aspect: Fix16) -> Self {
        Self {
            target,
            yaw,
            pitch: pitch.clamp(-Self::MAX_PITCH, Self::MAX_PITCH),
            distance,
            fov_y: Fix16::HALF_PI,
            aspect,
            near_z: Fix16::HALF,
            far_z: Fix16::from_int(128),
        }
    }

    pub fn rotate(&mut self, dyaw: i16, dpitch: i16) {
        self.yaw = self.yaw.wrapping_add(dyaw as u16);
        self.pitch = self
            .pitch
            .saturating_add(dpitch)
            .clamp(-Self::MAX_PITCH, Self::MAX_PITCH);
    }

    pub fn zoom(&mut self, delta: Fix16, min_dist: Fix16, max_dist: Fix16) {
        self.distance = (self.distance + delta).clamp(min_dist, max_dist);
    }

    pub fn to_camera3d(&self) -> Camera3d {
        let (sy, cy) = Fix16::sin_cos16(self.yaw);
        let (sp, cp) = Fix16::sin_cos16(self.pitch as u16);
        let offset = Vec3::new(
            (cp * sy) * self.distance,
            sp * self.distance,
            -(cp * cy) * self.distance,
        );
        Camera3d::new(
            self.target + offset,
            self.target,
            Vec3::UNIT_Y,
            self.fov_y,
            self.aspect,
            self.near_z,
            self.far_z,
        )
    }
}

/// Position, Euler rotation (in `Fix16` radians), and scale transform.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Transform3d {
    pub position: Vec3,
    pub rotation: Vec3,
    pub scale: Vec3,
}

impl Default for Transform3d {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform3d {
    pub const IDENTITY: Self = Self {
        position: Vec3::ZERO,
        rotation: Vec3::ZERO,
        scale: Vec3::new(Fix16::ONE, Fix16::ONE, Fix16::ONE),
    };

    pub const fn new(position: Vec3, rotation: Vec3, scale: Vec3) -> Self {
        Self {
            position,
            rotation,
            scale,
        }
    }

    pub fn to_mat43(&self) -> Mat43 {
        let rx = Fix16::rad_to_angle16(self.rotation.x);
        let ry = Fix16::rad_to_angle16(self.rotation.y);
        let rz = Fix16::rad_to_angle16(self.rotation.z);
        let rot = Mat33::from_rotate_z16(rz)
            .mul_mat33(Mat33::from_rotate_y16(ry))
            .mul_mat33(Mat33::from_rotate_x16(rx));
        let scale = Mat33::from_scale(self.scale.x, self.scale.y, self.scale.z);
        Mat43::from_rot_trans(rot.mul_mat33(scale), self.position)
    }
}

/// Directional light where `dir` points from the surface toward the light source.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DirectionalLight {
    pub dir: Vec3,
    pub ambient: Fix16,
    pub diffuse: Fix16,
}

impl Default for DirectionalLight {
    fn default() -> Self {
        Self {
            dir: Vec3::new(Fix16::ZERO, Fix16::ONE, -Fix16::HALF).normalize(),
            ambient: Fix16::from_ratio(1, 3),
            diffuse: Fix16::from_ratio(2, 3),
        }
    }
}

impl DirectionalLight {
    #[inline]
    pub fn shade_factor(&self, normal: Vec3) -> Fix16 {
        let ndotl = normal.dot(self.dir).max(Fix16::ZERO);
        (self.ambient + self.diffuse * ndotl).clamp(Fix16::ZERO, Fix16::ONE)
    }
}

/// Material description for a 3D mesh face.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FaceMaterial {
    Solid(Rgb1555),
    Gouraud {
        color: Rgb1555,
        shades: [u8; 4],
    },
    Textured {
        tex_idx: u16,
        clut_idx: Option<u16>,
        half_trans: bool,
    },
}

/// Indexed quad or triangle face (triangles encode `indices[3] == indices[2]`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshFace {
    pub indices: [u16; 4],
    pub normal: Vec3,
    pub material: FaceMaterial,
}

/// Borrowed static 3D mesh.
#[derive(Copy, Clone, Debug)]
pub struct Mesh3d<'a> {
    pub vertices: &'a [Vec3],
    pub faces: &'a [MeshFace],
}

/// Placed mesh instance with an affine world transform.
#[derive(Copy, Clone, Debug)]
pub struct Model3d<'a> {
    pub mesh: &'a Mesh3d<'a>,
    pub transform: Mat43,
}

/// Distance thresholds for [`WorldLod3d`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LodThresholds {
    pub near: Fix16,
    pub mid: Fix16,
    pub far: Fix16,
    pub fade_start: Fix16,
}

/// Distance-based level-of-detail selector and fade evaluator.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WorldLod3d {
    pub thresholds: LodThresholds,
}

impl WorldLod3d {
    pub const fn new(thresholds: LodThresholds) -> Self {
        Self { thresholds }
    }

    pub fn select_lod(&self, dist: Fix16) -> Option<u8> {
        if dist <= self.thresholds.near {
            Some(0)
        } else if dist <= self.thresholds.mid {
            Some(1)
        } else if dist <= self.thresholds.far {
            Some(2)
        } else {
            None
        }
    }

    pub fn fade_factor(&self, dist: Fix16) -> Fix16 {
        if dist <= self.thresholds.fade_start {
            return Fix16::ONE;
        }
        if dist >= self.thresholds.far {
            return Fix16::ZERO;
        }
        let span = self.thresholds.far - self.thresholds.fade_start;
        if span.0 <= 0 {
            return Fix16::ZERO;
        }
        let remaining = self.thresholds.far - dist;
        (remaining / span).clamp(Fix16::ZERO, Fix16::ONE)
    }
}

#[inline]
fn lerp_vec3_plane(a: Vec3, b: Vec3, da: Fix16, db: Fix16) -> Vec3 {
    let denom = (da.0 as i64) - (db.0 as i64);
    if denom == 0 {
        return a;
    }
    let da64 = da.0 as i64;
    let interp = |va: Fix16, vb: Fix16| -> Fix16 {
        let diff = (vb.0 as i64) - (va.0 as i64);
        Fix16(((va.0 as i64) + (diff * da64) / denom) as i32)
    };
    Vec3::new(interp(a.x, b.x), interp(a.y, b.y), interp(a.z, b.z))
}

/// Sutherland-Hodgman convex clip of a 3D quad against the plane `(p - eye).dot(forward) >= near_depth`.
///
/// Emits `<= 4` quads/triangles (fan triangles encode `D = C`).
pub fn clip_quad_near(
    quad: &Quad3,
    eye: Vec3,
    forward: Vec3,
    near_depth: Fix16,
) -> ([Quad3; 4], usize) {
    let d = [
        (quad.v[0] - eye).dot(forward) - near_depth,
        (quad.v[1] - eye).dot(forward) - near_depth,
        (quad.v[2] - eye).dot(forward) - near_depth,
        (quad.v[3] - eye).dot(forward) - near_depth,
    ];

    let all_in = d[0].0 >= 0 && d[1].0 >= 0 && d[2].0 >= 0 && d[3].0 >= 0;
    if all_in {
        return ([*quad, Quad3::default(), Quad3::default(), Quad3::default()], 1);
    }
    let all_out = d[0].0 < 0 && d[1].0 < 0 && d[2].0 < 0 && d[3].0 < 0;
    if all_out {
        return ([Quad3::default(); 4], 0);
    }

    let is_tri = quad.v[3] == quad.v[2];
    let in_count = if is_tri { 3 } else { 4 };
    let mut clipped = [Vec3::ZERO; 6];
    let mut out_len = 0usize;

    let mut prev = in_count - 1;
    let mut curr = 0usize;
    while curr < in_count {
        let p_prev = quad.v[prev];
        let p_curr = quad.v[curr];
        let d_prev = d[prev];
        let d_curr = d[curr];
        let prev_in = d_prev.0 >= 0;
        let curr_in = d_curr.0 >= 0;

        if prev_in && curr_in {
            if out_len < clipped.len() {
                clipped[out_len] = p_curr;
                out_len += 1;
            }
        } else if prev_in && !curr_in {
            if out_len < clipped.len() {
                clipped[out_len] = lerp_vec3_plane(p_prev, p_curr, d_prev, d_curr);
                out_len += 1;
            }
        } else if !prev_in && curr_in {
            if out_len + 1 < clipped.len() {
                clipped[out_len] = lerp_vec3_plane(p_prev, p_curr, d_prev, d_curr);
                clipped[out_len + 1] = p_curr;
                out_len += 2;
            }
        }
        prev = curr;
        curr += 1;
    }

    let mut out = [Quad3::default(); 4];
    if out_len < 3 {
        return (out, 0);
    }
    if out_len == 4 {
        out[0] = Quad3 {
            v: [clipped[0], clipped[1], clipped[2], clipped[3]],
        };
        return (out, 1);
    }
    let tri_count = (out_len - 2).min(4);
    let mut i = 0;
    while i < tri_count {
        out[i] = Quad3 {
            v: [clipped[0], clipped[i + 1], clipped[i + 2], clipped[i + 2]],
        };
        i += 1;
    }
    (out, tri_count)
}

#[derive(Copy, Clone, Debug)]
struct Pt2 {
    x: i32,
    y: i32,
}

fn clip_edge(
    input: &[Pt2],
    in_len: usize,
    output: &mut [Pt2; 10],
    inside: impl Fn(Pt2) -> bool,
    intersect: impl Fn(Pt2, Pt2) -> Pt2,
) -> usize {
    if in_len == 0 {
        return 0;
    }
    let mut out_len = 0usize;
    let mut prev = input[in_len - 1];
    let mut prev_in = inside(prev);
    let mut i = 0usize;
    while i < in_len {
        let curr = input[i];
        let curr_in = inside(curr);
        if prev_in && curr_in {
            if out_len < output.len() {
                output[out_len] = curr;
                out_len += 1;
            }
        } else if prev_in && !curr_in {
            if out_len < output.len() {
                output[out_len] = intersect(prev, curr);
                out_len += 1;
            }
        } else if !prev_in && curr_in {
            if out_len + 1 < output.len() {
                output[out_len] = intersect(prev, curr);
                output[out_len + 1] = curr;
                out_len += 2;
            }
        }
        prev = curr;
        prev_in = curr_in;
        i += 1;
    }
    out_len
}

fn clip_quad_rect_i32(
    xs: [i32; 4],
    ys: [i32; 4],
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
) -> ([Quad2; 6], usize) {
    let all_in = (0..4).all(|i| {
        xs[i] >= min_x && xs[i] <= max_x && ys[i] >= min_y && ys[i] <= max_y
    });
    if all_in {
        let q = Quad2 {
            x: [xs[0] as i16, xs[1] as i16, xs[2] as i16, xs[3] as i16],
            y: [ys[0] as i16, ys[1] as i16, ys[2] as i16, ys[3] as i16],
        };
        return ([q, Quad2::default(), Quad2::default(), Quad2::default(), Quad2::default(), Quad2::default()], 1);
    }

    if (0..4).all(|i| xs[i] < min_x)
        || (0..4).all(|i| xs[i] > max_x)
        || (0..4).all(|i| ys[i] < min_y)
        || (0..4).all(|i| ys[i] > max_y)
    {
        return ([Quad2::default(); 6], 0);
    }

    let is_tri = xs[3] == xs[2] && ys[3] == ys[2];
    let mut buf_a = [Pt2 { x: 0, y: 0 }; 10];
    let mut buf_b = [Pt2 { x: 0, y: 0 }; 10];
    let mut len = if is_tri { 3 } else { 4 };
    for i in 0..len {
        buf_a[i] = Pt2 { x: xs[i], y: ys[i] };
    }

    let ix_x = |a: Pt2, b: Pt2, bound: i32| -> Pt2 {
        let dx = (b.x as i64) - (a.x as i64);
        if dx == 0 {
            return Pt2 { x: bound, y: a.y };
        }
        let y = (a.y as i64) + (((b.y as i64) - (a.y as i64)) * ((bound as i64) - (a.x as i64))) / dx;
        Pt2 { x: bound, y: y as i32 }
    };
    let ix_y = |a: Pt2, b: Pt2, bound: i32| -> Pt2 {
        let dy = (b.y as i64) - (a.y as i64);
        if dy == 0 {
            return Pt2 { x: a.x, y: bound };
        }
        let x = (a.x as i64) + (((b.x as i64) - (a.x as i64)) * ((bound as i64) - (a.y as i64))) / dy;
        Pt2 { x: x as i32, y: bound }
    };

    len = clip_edge(&buf_a, len, &mut buf_b, |p| p.x >= min_x, |a, b| ix_x(a, b, min_x));
    len = clip_edge(&buf_b, len, &mut buf_a, |p| p.x <= max_x, |a, b| ix_x(a, b, max_x));
    len = clip_edge(&buf_a, len, &mut buf_b, |p| p.y >= min_y, |a, b| ix_y(a, b, min_y));
    len = clip_edge(&buf_b, len, &mut buf_a, |p| p.y <= max_y, |a, b| ix_y(a, b, max_y));

    let mut out = [Quad2::default(); 6];
    if len < 3 {
        return (out, 0);
    }
    let to_i16 = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    if len == 4 {
        out[0] = Quad2 {
            x: [
                to_i16(buf_a[0].x),
                to_i16(buf_a[1].x),
                to_i16(buf_a[2].x),
                to_i16(buf_a[3].x),
            ],
            y: [
                to_i16(buf_a[0].y),
                to_i16(buf_a[1].y),
                to_i16(buf_a[2].y),
                to_i16(buf_a[3].y),
            ],
        };
        return (out, 1);
    }
    let tri_count = (len - 2).min(6);
    let mut i = 0;
    while i < tri_count {
        out[i] = Quad2 {
            x: [
                to_i16(buf_a[0].x),
                to_i16(buf_a[i + 1].x),
                to_i16(buf_a[i + 2].x),
                to_i16(buf_a[i + 2].x),
            ],
            y: [
                to_i16(buf_a[0].y),
                to_i16(buf_a[i + 1].y),
                to_i16(buf_a[i + 2].y),
                to_i16(buf_a[i + 2].y),
            ],
        };
        i += 1;
    }
    (out, tri_count)
}

/// Clips a 2D quad to native VDP1 centered screen bounds `[-width/2, width/2)` x `[-height/2, height/2)`.
///
/// Emits `<= 6` quads/triangles (fan triangles encode `D = C`).
pub fn clip_quad_screen(quad: &Quad2, width: i16, height: i16) -> ([Quad2; 6], usize) {
    let half_w = width / 2;
    let half_h = height / 2;
    let min_x = -(half_w as i32);
    let max_x = (width as i32) - (half_w as i32) - 1;
    let min_y = -(half_h as i32);
    let max_y = (height as i32) - (half_h as i32) - 1;
    clip_quad_rect_i32(
        [
            quad.x[0] as i32,
            quad.x[1] as i32,
            quad.x[2] as i32,
            quad.x[3] as i32,
        ],
        [
            quad.y[0] as i32,
            quad.y[1] as i32,
            quad.y[2] as i32,
            quad.y[3] as i32,
        ],
        min_x,
        max_x,
        min_y,
        max_y,
    )
}

/// Projected quad queued for Painter's Algorithm sorting and VDP1 submission.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DrawQuad {
    pub screen: Quad2,
    pub depth: Fix16,
    pub material: FaceMaterial,
}

/// Per-frame culling and emission counters for [`Scene3d`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SceneStats {
    pub submitted: u32,
    pub culled_backface: u32,
    pub culled_near: u32,
    pub culled_screen: u32,
    pub emitted: u32,
}

#[cfg(feature = "saturn")]
const GOURAUD_CACHE_CAP: usize = 64;

#[cfg(feature = "saturn")]
struct GouraudCache {
    keys: [Cell<u32>; GOURAUD_CACHE_CAP],
    handles: [Cell<Option<yaul::vdp1::GouraudHandle>>; GOURAUD_CACHE_CAP],
    len: Cell<usize>,
}

#[cfg(feature = "saturn")]
impl GouraudCache {
    fn new() -> Self {
        Self {
            keys: [const { Cell::new(0) }; GOURAUD_CACHE_CAP],
            handles: [const { Cell::new(None) }; GOURAUD_CACHE_CAP],
            len: Cell::new(0),
        }
    }

    fn clear(&mut self) {
        self.len.set(0);
        for i in 0..GOURAUD_CACHE_CAP {
            self.keys[i].set(0);
            self.handles[i].set(None);
        }
    }

    fn get_or_upload(
        &self,
        shades: [u8; 4],
        vram: &mut yaul::vdp1::VramAllocator,
    ) -> Option<yaul::vdp1::GouraudHandle> {
        let key = u32::from_ne_bytes(shades);
        let len = self.len.get();
        for i in 0..len {
            if self.keys[i].get() == key {
                return self.handles[i].get();
            }
        }
        if len >= GOURAUD_CACHE_CAP {
            return None;
        }
        let entries = [
            yaul::vdp1::gouraud_entry(shades[0].min(31), shades[0].min(31), shades[0].min(31)),
            yaul::vdp1::gouraud_entry(shades[1].min(31), shades[1].min(31), shades[1].min(31)),
            yaul::vdp1::gouraud_entry(shades[2].min(31), shades[2].min(31), shades[2].min(31)),
            yaul::vdp1::gouraud_entry(shades[3].min(31), shades[3].min(31), shades[3].min(31)),
        ];
        let handle = vram.upload_gouraud(entries);
        self.keys[len].set(key);
        self.handles[len].set(Some(handle));
        self.len.set(len + 1);
        Some(handle)
    }
}

/// Bounded 3D scene submission queue with near-plane clipping, screen clipping,
/// directional lighting, and global Painter's Algorithm sorting.
pub struct Scene3d {
    quads: Vec<DrawQuad>,
    max_quads: usize,
    width: i16,
    height: i16,
    offscreen_scale: i16,
    camera: Camera3d,
    light: DirectionalLight,
    stats: SceneStats,
    #[cfg(feature = "saturn")]
    gouraud_cache: GouraudCache,
}

impl Scene3d {
    pub fn with_capacity(max_quads: usize) -> Self {
        Self {
            quads: Vec::with_capacity(max_quads),
            max_quads,
            width: 320,
            height: 224,
            offscreen_scale: 6,
            camera: Camera3d::default(),
            light: DirectionalLight::default(),
            stats: SceneStats::default(),
            #[cfg(feature = "saturn")]
            gouraud_cache: GouraudCache::new(),
        }
    }

    pub fn offscreen_scale(&self) -> i16 {
        self.offscreen_scale
    }

    pub fn set_offscreen_scale(&mut self, scale: i16) {
        self.offscreen_scale = scale.clamp(1, 6);
    }

    pub fn begin_frame(&mut self, width: i16, height: i16, camera: Camera3d) {
        self.quads.clear();
        self.width = width;
        self.height = height;
        self.camera = camera;
        self.stats = SceneStats::default();
    }

    pub fn set_light(&mut self, light: DirectionalLight) {
        self.light = light;
    }

    #[cfg(feature = "saturn")]
    pub fn clear_gouraud_cache(&mut self) {
        self.gouraud_cache.clear();
    }

    pub fn submit_quad(
        &mut self,
        quad: &Quad3,
        normal: Vec3,
        mat: FaceMaterial,
        double_sided: bool,
    ) {
        self.stats.submitted += 1;
        if self.quads.len() >= self.max_quads {
            return;
        }

        let unit_normal = if normal == Vec3::ZERO {
            (quad.v[1] - quad.v[0]).cross(quad.v[2] - quad.v[0]).normalize()
        } else {
            normal.normalize()
        };

        if !double_sided && unit_normal != Vec3::ZERO {
            let to_eye = self.camera.eye - quad.v[0];
            if unit_normal.dot(to_eye).0 <= 0 {
                self.stats.culled_backface += 1;
                return;
            }
        }

        let (clipped, count) = clip_quad_near(
            quad,
            self.camera.eye,
            self.camera.forward,
            self.camera.near_z,
        );
        if count == 0 {
            self.stats.culled_near += 1;
            return;
        }

        let shaded_mat = match mat {
            FaceMaterial::Solid(color) => {
                let factor = self.light.shade_factor(unit_normal);
                FaceMaterial::Solid(color.shade(factor))
            }
            other => other,
        };

        let half_w_i = self.width / 2;
        let half_h_i = self.height / 2;
        let half_w = Fix16::from_int(half_w_i as i32);
        let half_h = Fix16::from_int(half_h_i as i32);

        let scr_min_x = -(half_w_i as i32);
        let scr_max_x = (self.width as i32) - (half_w_i as i32) - 1;
        let scr_min_y = -(half_h_i as i32);
        let scr_max_y = (self.height as i32) - (half_h_i as i32) - 1;

        let guard_min_x = scr_min_x * (self.offscreen_scale as i32);
        let guard_max_x = scr_max_x * (self.offscreen_scale as i32);
        let guard_min_y = scr_min_y * (self.offscreen_scale as i32);
        let guard_max_y = scr_max_y * (self.offscreen_scale as i32);

        for cq in clipped.iter().take(count) {
            let mut sx = [0i32; 4];
            let mut sy = [0i32; 4];
            let mut depth_sum: i64 = 0;
            let mut valid = true;
            for i in 0..4 {
                if let Some((px, py, z)) = self.camera.project_point(cq.v[i], half_w, half_h) {
                    sx[i] = px;
                    sy[i] = py;
                    depth_sum += z.0 as i64;
                } else {
                    valid = false;
                    break;
                }
            }
            if !valid {
                self.stats.culled_near += 1;
                continue;
            }

            if (0..4).all(|i| sx[i] < scr_min_x)
                || (0..4).all(|i| sx[i] > scr_max_x)
                || (0..4).all(|i| sy[i] < scr_min_y)
                || (0..4).all(|i| sy[i] > scr_max_y)
            {
                self.stats.culled_screen += 1;
                continue;
            }

            let avg_depth = Fix16((depth_sum >> 2) as i32);
            let within_guard = (0..4).all(|i| {
                sx[i] >= guard_min_x
                    && sx[i] <= guard_max_x
                    && sy[i] >= guard_min_y
                    && sy[i] <= guard_max_y
            });

            if within_guard {
                if self.quads.len() >= self.max_quads {
                    return;
                }
                self.quads.push(DrawQuad {
                    screen: Quad2 {
                        x: [sx[0] as i16, sx[1] as i16, sx[2] as i16, sx[3] as i16],
                        y: [sy[0] as i16, sy[1] as i16, sy[2] as i16, sy[3] as i16],
                    },
                    depth: avg_depth,
                    material: shaded_mat,
                });
                self.stats.emitted += 1;
            } else {
                let (scr_quads, scr_count) =
                    clip_quad_rect_i32(sx, sy, scr_min_x, scr_max_x, scr_min_y, scr_max_y);
                if scr_count == 0 {
                    self.stats.culled_screen += 1;
                    continue;
                }
                for sq in scr_quads.iter().take(scr_count) {
                    if self.quads.len() >= self.max_quads {
                        return;
                    }
                    self.quads.push(DrawQuad {
                        screen: *sq,
                        depth: avg_depth,
                        material: shaded_mat,
                    });
                    self.stats.emitted += 1;
                }
            }
        }
    }

    pub fn submit_mesh(&mut self, mesh: &Mesh3d<'_>, model: &Mat43, double_sided: bool) {
        for face in mesh.faces {
            let mut quad = Quad3::default();
            let mut in_bounds = true;
            for i in 0..4 {
                let idx = face.indices[i] as usize;
                if let Some(&v) = mesh.vertices.get(idx) {
                    quad.v[i] = model.transform_point(v);
                } else {
                    in_bounds = false;
                    break;
                }
            }
            if !in_bounds {
                continue;
            }
            let world_normal = model.transform_vec(face.normal).normalize();
            self.submit_quad(&quad, world_normal, face.material, double_sided);
        }
    }

    /// Global Painter's Algorithm sort descending by average view-space depth.
    pub fn sort_back_to_front(&mut self) {
        self.quads.sort_unstable_by(|a, b| b.depth.cmp(&a.depth));
    }

    pub fn draw_list(&self) -> &[DrawQuad] {
        &self.quads
    }

    pub fn stats(&self) -> SceneStats {
        self.stats
    }

    /// Emits VDP1 commands for all queued quads using a fixed 64-slot Gouraud cache so
    /// repeated per-frame calls never leak VDP1 VRAM.
    #[cfg(feature = "saturn")]
    pub fn submit_to_vdp1(
        &self,
        cmds: &mut yaul::vdp1::CmdList,
        mut vram: Option<&mut yaul::vdp1::VramAllocator>,
        textures: &[yaul::vdp1::TextureHandle],
        cluts: &[yaul::vdp1::ClutHandle],
    ) {
        use yaul::vdp1::{CommandTable, Flip};

        for q in &self.quads {
            let verts = [
                yaul::gamemath::Int16Vec2::new(q.screen.x[0], q.screen.y[0]),
                yaul::gamemath::Int16Vec2::new(q.screen.x[1], q.screen.y[1]),
                yaul::gamemath::Int16Vec2::new(q.screen.x[2], q.screen.y[2]),
                yaul::gamemath::Int16Vec2::new(q.screen.x[3], q.screen.y[3]),
            ];
            match q.material {
                FaceMaterial::Solid(color) => {
                    cmds.push(CommandTable::polygon(verts, color.into()));
                }
                FaceMaterial::Gouraud { color, shades } => {
                    let cached = match vram.as_deref_mut() {
                        Some(alloc) => self.gouraud_cache.get_or_upload(shades, alloc),
                        None => None,
                    };
                    if let Some(handle) = cached {
                        cmds.push(CommandTable::polygon(verts, color.into()).with_gouraud(handle));
                    } else {
                        let avg = (shades[0] as i32
                            + shades[1] as i32
                            + shades[2] as i32
                            + shades[3] as i32)
                            >> 2;
                        let factor = Fix16::from_ratio(avg, 16);
                        cmds.push(CommandTable::polygon(verts, color.shade(factor).into()));
                    }
                }
                FaceMaterial::Textured {
                    tex_idx,
                    clut_idx,
                    half_trans,
                } => {
                    let Some(&tex) = textures.get(tex_idx as usize) else {
                        continue;
                    };
                    let mut cmd = if let Some(ci) = clut_idx {
                        let Some(&clut) = cluts.get(ci as usize) else {
                            continue;
                        };
                        CommandTable::distorted_sprite_clut16(verts, tex, clut, Flip::None)
                    } else {
                        CommandTable::distorted_sprite(verts, tex, Flip::None)
                    };
                    if half_trans {
                        cmd = cmd.with_half_transparent();
                    }
                    cmds.push(cmd);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_clip_all_in_out_and_crossing() {
        let eye = Vec3::ZERO;
        let fwd = Vec3::UNIT_Z;
        let near = Fix16::ONE;

        let all_in = Quad3 {
            v: [
                Vec3::from_ints(-1, 1, 2),
                Vec3::from_ints(1, 1, 2),
                Vec3::from_ints(1, -1, 2),
                Vec3::from_ints(-1, -1, 2),
            ],
        };
        let (out_in, count_in) = clip_quad_near(&all_in, eye, fwd, near);
        assert_eq!(count_in, 1);
        assert_eq!(out_in[0], all_in);

        let all_out = Quad3 {
            v: [
                Vec3::from_ints(-1, 1, -2),
                Vec3::from_ints(1, 1, -2),
                Vec3::from_ints(1, -1, -2),
                Vec3::from_ints(-1, -1, -2),
            ],
        };
        let (_, count_out) = clip_quad_near(&all_out, eye, fwd, near);
        assert_eq!(count_out, 0);

        let crossing = Quad3 {
            v: [
                Vec3::from_ints(-1, 0, 0),
                Vec3::from_ints(1, 0, 0),
                Vec3::from_ints(1, 0, 2),
                Vec3::from_ints(-1, 0, 2),
            ],
        };
        let (out_c, count_c) = clip_quad_near(&crossing, eye, fwd, near);
        assert_eq!(count_c, 1);
        for v in out_c[0].v {
            assert!(v.z >= near);
        }
    }

    #[test]
    fn screen_clip_all_in_out_and_partial() {
        let inside = Quad2 {
            x: [-10, 10, 10, -10],
            y: [-10, -10, 10, 10],
        };
        let (out_in, c_in) = clip_quad_screen(&inside, 320, 224);
        assert_eq!(c_in, 1);
        assert_eq!(out_in[0], inside);

        let outside = Quad2 {
            x: [200, 260, 260, 200],
            y: [0, 0, 20, 20],
        };
        let (_, c_out) = clip_quad_screen(&outside, 320, 224);
        assert_eq!(c_out, 0);

        let partial = Quad2 {
            x: [120, 200, 200, 120],
            y: [-10, -10, 10, 10],
        };
        let (out_p, c_p) = clip_quad_screen(&partial, 320, 224);
        assert_eq!(c_p, 1);
        assert!(out_p[0].x.iter().all(|&x| (-160..=159).contains(&x)));
    }

    #[test]
    fn scene_backface_cull_and_painter_sort() {
        let cam = Camera3d::new(
            Vec3::from_ints(0, 0, 0),
            Vec3::from_ints(0, 0, 10),
            Vec3::UNIT_Y,
            Fix16::HALF_PI,
            Fix16::from_ratio(320, 224),
            Fix16::HALF,
            Fix16::from_int(100),
        );
        let mut scene = Scene3d::with_capacity(16);
        scene.begin_frame(320, 224, cam);

        let near_q = Quad3 {
            v: [
                Vec3::from_ints(-1, 1, 4),
                Vec3::from_ints(1, 1, 4),
                Vec3::from_ints(1, -1, 4),
                Vec3::from_ints(-1, -1, 4),
            ],
        };
        let far_q = Quad3 {
            v: [
                Vec3::from_ints(-1, 1, 10),
                Vec3::from_ints(1, 1, 10),
                Vec3::from_ints(1, -1, 10),
                Vec3::from_ints(-1, -1, 10),
            ],
        };

        // Backfacing quad (+Z normal away from eye at origin) is culled.
        scene.submit_quad(&near_q, Vec3::UNIT_Z, FaceMaterial::Solid(Rgb1555::RED), false);
        assert_eq!(scene.stats().culled_backface, 1);

        scene.submit_quad(&near_q, -Vec3::UNIT_Z, FaceMaterial::Solid(Rgb1555::GREEN), false);
        scene.submit_quad(&far_q, -Vec3::UNIT_Z, FaceMaterial::Solid(Rgb1555::BLUE), false);
        scene.sort_back_to_front();

        let list = scene.draw_list();
        assert_eq!(list.len(), 2);
        assert!(list[0].depth >= list[1].depth);
    }

    #[test]
    fn world_lod_thresholds_and_fade() {
        let lod = WorldLod3d::new(LodThresholds {
            near: Fix16::from_int(10),
            mid: Fix16::from_int(25),
            far: Fix16::from_int(50),
            fade_start: Fix16::from_int(30),
        });
        assert_eq!(lod.select_lod(Fix16::from_int(5)), Some(0));
        assert_eq!(lod.select_lod(Fix16::from_int(15)), Some(1));
        assert_eq!(lod.select_lod(Fix16::from_int(40)), Some(2));
        assert_eq!(lod.select_lod(Fix16::from_int(51)), None);
        assert_eq!(lod.fade_factor(Fix16::from_int(20)), Fix16::ONE);
        assert_eq!(lod.fade_factor(Fix16::from_int(40)), Fix16::HALF);
        assert_eq!(lod.fade_factor(Fix16::from_int(55)), Fix16::ZERO);
    }

    #[test]
    fn camera_projection_keeps_world_y_up() {
        let cam = Camera3d::new(
            Vec3::ZERO,
            Vec3::from_ints(0, 0, 10),
            Vec3::UNIT_Y,
            Fix16::HALF_PI,
            Fix16::ONE,
            Fix16::HALF,
            Fix16::from_int(100),
        );
        let (_, sy_up, _) = cam
            .project_point(Vec3::from_ints(0, 2, 10), Fix16::from_int(160), Fix16::from_int(112))
            .unwrap();
        let (_, sy_down, _) = cam
            .project_point(Vec3::from_ints(0, -2, 10), Fix16::from_int(160), Fix16::from_int(112))
            .unwrap();
        assert!(sy_up < 0);
        assert!(sy_down > 0);
    }
}
