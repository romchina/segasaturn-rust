//! Hierarchical skeletal animation, CPU vertex skinning, and quantized vertex animation.

use crate::math::{Fix16, Mat43, Quat, Vec3};

/// Single joint in a skeletal hierarchy.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Joint3d {
    pub parent: Option<usize>,
    pub bind_pos: Vec3,
    pub bind_rot: Quat,
}

/// Borrowed skeleton joint array (parents should precede children).
#[derive(Copy, Clone, Debug)]
pub struct Skeleton3d<'a> {
    pub joints: &'a [Joint3d],
}

impl<'a> Skeleton3d<'a> {
    #[inline(always)]
    pub const fn joint_count(&self) -> usize {
        self.joints.len()
    }

    /// Computes world-space bind matrices for every joint into `out`.
    pub fn bind_world_mats(&self, out: &mut [Mat43]) {
        let count = self.joints.len().min(out.len());
        for i in 0..count {
            let joint = self.joints[i];
            let local = Mat43::from_rot_trans(joint.bind_rot.to_mat33(), joint.bind_pos);
            out[i] = match joint.parent {
                Some(p) if p < i => out[p].mul_mat43(local),
                _ => local,
            };
        }
    }
}

/// Local-space joint pose for a single animation keyframe.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct JointPose {
    pub pos: Vec3,
    pub rot: Quat,
}

impl Default for JointPose {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl JointPose {
    pub const IDENTITY: Self = Self {
        pos: Vec3::ZERO,
        rot: Quat::IDENTITY,
    };

    #[inline(always)]
    pub const fn new(pos: Vec3, rot: Quat) -> Self {
        Self { pos, rot }
    }

    #[inline]
    pub fn lerp(&self, other: &Self, t: Fix16) -> Self {
        Self {
            pos: self.pos.lerp(other.pos, t),
            rot: self.rot.slerp(other.rot, t),
        }
    }
}

/// Keyframe storing one local pose per joint.
#[derive(Copy, Clone, Debug)]
pub struct AnimKeyframe<'a> {
    pub poses: &'a [JointPose],
}

/// Skeletal animation clip with rational sample rate (`frames = ticks * num / den`).
#[derive(Copy, Clone, Debug)]
pub struct AnimClip3d<'a> {
    pub frames: &'a [AnimKeyframe<'a>],
    pub sample_rate_num: u16,
    pub sample_rate_den: u16,
    pub looping: bool,
}

impl<'a> AnimClip3d<'a> {
    #[inline(always)]
    pub const fn frame_count(&self) -> usize {
        self.frames.len()
    }

    #[inline(always)]
    pub const fn frames_per_tick(&self) -> Fix16 {
        Fix16::from_ratio(self.sample_rate_num as i32, self.sample_rate_den as i32)
    }
}

fn wrap_or_clamp_pos(pos: Fix16, frame_count: usize, looping: bool) -> Fix16 {
    if frame_count <= 1 {
        return Fix16::ZERO;
    }
    let len = Fix16::from_int(frame_count as i32);
    if looping {
        let mut p = pos.0 % len.0;
        if p < 0 {
            p += len.0;
        }
        Fix16(p)
    } else {
        let max_pos = Fix16::from_int((frame_count - 1) as i32);
        pos.clamp(Fix16::ZERO, max_pos)
    }
}

fn sample_clip_joint(clip: &AnimClip3d<'_>, frame_pos: Fix16, joint_idx: usize) -> JointPose {
    let n = clip.frames.len();
    if n == 0 {
        return JointPose::IDENTITY;
    }
    let clamped = wrap_or_clamp_pos(frame_pos, n, clip.looping);
    let f0 = (clamped.to_int() as usize).min(n - 1);
    let f1 = if clip.looping {
        (f0 + 1) % n
    } else {
        (f0 + 1).min(n - 1)
    };
    let frac = clamped.fract();
    let p0 = clip.frames[f0]
        .poses
        .get(joint_idx)
        .copied()
        .unwrap_or(JointPose::IDENTITY);
    if f0 == f1 || frac.0 == 0 {
        return p0;
    }
    let p1 = clip.frames[f1]
        .poses
        .get(joint_idx)
        .copied()
        .unwrap_or(p0);
    p0.lerp(&p1, frac)
}

/// Fixed-point skeletal animation state machine with crossfading and root motion.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AnimPlayer3d {
    pub clip_idx: usize,
    pub frame_pos: Fix16,
    prev_clip_idx: usize,
    prev_frame_pos: Fix16,
    blend_elapsed: Fix16,
    blend_duration: Fix16,
    blending: bool,
}

impl AnimPlayer3d {
    pub const fn new(clip_idx: usize) -> Self {
        Self {
            clip_idx,
            frame_pos: Fix16::ZERO,
            prev_clip_idx: clip_idx,
            prev_frame_pos: Fix16::ZERO,
            blend_elapsed: Fix16::ZERO,
            blend_duration: Fix16::ZERO,
            blending: false,
        }
    }

    pub fn play(&mut self, clip_idx: usize) {
        self.clip_idx = clip_idx;
        self.frame_pos = Fix16::ZERO;
        self.prev_clip_idx = clip_idx;
        self.prev_frame_pos = Fix16::ZERO;
        self.blend_elapsed = Fix16::ZERO;
        self.blend_duration = Fix16::ZERO;
        self.blending = false;
    }

    pub fn crossfade_to(&mut self, clip_idx: usize, duration_ticks: Fix16) {
        if duration_ticks.0 <= 0 {
            self.play(clip_idx);
            return;
        }
        self.prev_clip_idx = self.clip_idx;
        self.prev_frame_pos = self.frame_pos;
        self.clip_idx = clip_idx;
        self.frame_pos = Fix16::ZERO;
        self.blend_elapsed = Fix16::ZERO;
        self.blend_duration = duration_ticks;
        self.blending = true;
    }

    #[inline(always)]
    pub const fn is_blending(&self) -> bool {
        self.blending
    }

    #[inline]
    pub fn blend_weight(&self) -> Fix16 {
        if !self.blending || self.blend_duration.0 <= 0 {
            return Fix16::ONE;
        }
        (self.blend_elapsed / self.blend_duration).clamp(Fix16::ZERO, Fix16::ONE)
    }

    /// Advances playback by `dt_ticks` and returns the root motion delta (joint 0).
    pub fn step(&mut self, dt_ticks: Fix16, clips: &[AnimClip3d<'_>]) -> Vec3 {
        let mut root_delta = Vec3::ZERO;

        if let Some(clip) = clips.get(self.clip_idx) {
            let n = clip.frames.len();
            if n > 0 {
                let before_pos = sample_clip_joint(clip, self.frame_pos, 0).pos;
                let df = clip.frames_per_tick() * dt_ticks;
                let raw_next = self.frame_pos + df;
                let wrapped_next = wrap_or_clamp_pos(raw_next, n, clip.looping);
                let after_pos = sample_clip_joint(clip, wrapped_next, 0).pos;

                if clip.looping && n > 1 && raw_next >= Fix16::from_int(n as i32) {
                    let start_pos = sample_clip_joint(clip, Fix16::ZERO, 0).pos;
                    let end_pos = clip.frames[n - 1]
                        .poses
                        .first()
                        .map(|p| p.pos)
                        .unwrap_or(start_pos);
                    root_delta = (end_pos - before_pos) + (after_pos - start_pos);
                } else {
                    root_delta = after_pos - before_pos;
                }
                self.frame_pos = wrapped_next;
            }
        }

        if self.blending {
            if let Some(prev_clip) = clips.get(self.prev_clip_idx) {
                let n = prev_clip.frames.len();
                if n > 0 {
                    let df = prev_clip.frames_per_tick() * dt_ticks;
                    self.prev_frame_pos =
                        wrap_or_clamp_pos(self.prev_frame_pos + df, n, prev_clip.looping);
                }
            }
            self.blend_elapsed += dt_ticks;
            if self.blend_elapsed >= self.blend_duration {
                self.blending = false;
            }
        }

        root_delta
    }

    /// Samples blended local joint poses into `out_local`.
    pub fn sample_poses(&self, clips: &[AnimClip3d<'_>], out_local: &mut [JointPose]) {
        let Some(curr_clip) = clips.get(self.clip_idx) else {
            return;
        };
        let blend_t = self.blend_weight();
        let prev_clip = if self.blending {
            clips.get(self.prev_clip_idx)
        } else {
            None
        };

        for (i, slot) in out_local.iter_mut().enumerate() {
            let curr = sample_clip_joint(curr_clip, self.frame_pos, i);
            *slot = if let Some(pc) = prev_clip {
                let prev = sample_clip_joint(pc, self.prev_frame_pos, i);
                prev.lerp(&curr, blend_t)
            } else {
                curr
            };
        }
    }

    /// Evaluates forward kinematics from `local_poses` into `out_world`.
    pub fn compute_world_mats(
        skeleton: &Skeleton3d<'_>,
        local_poses: &[JointPose],
        out_world: &mut [Mat43],
    ) {
        let count = skeleton.joints.len().min(local_poses.len()).min(out_world.len());
        for i in 0..count {
            let pose = local_poses[i];
            let local_mat = Mat43::from_rot_trans(pose.rot.to_mat33(), pose.pos);
            out_world[i] = match skeleton.joints[i].parent {
                Some(p) if p < i => out_world[p].mul_mat43(local_mat),
                _ => local_mat,
            };
        }
    }

    /// Computes the world transform for a prop socket attached to `joint_idx`.
    #[inline]
    pub fn attachment_world_mat(
        joint_idx: usize,
        local_offset: Mat43,
        world_mats: &[Mat43],
    ) -> Mat43 {
        if let Some(&joint_world) = world_mats.get(joint_idx) {
            joint_world.mul_mat43(local_offset)
        } else {
            local_offset
        }
    }
}

/// Bind-pose vertex with up to two joint influences (`(joint_idx, weight)`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SkinVertex {
    pub pos: Vec3,
    pub weights: [(u8, Fix16); 2],
}

/// Performs two-bone linear blend skinning on the CPU using inverse bind matrices.
pub fn skin_vertices_cpu(
    bind_verts: &[SkinVertex],
    world_mats: &[Mat43],
    inv_bind: &[Mat43],
    out: &mut [Vec3],
) {
    let vert_count = bind_verts.len().min(out.len());
    let mat_count = world_mats.len().min(inv_bind.len());
    for i in 0..vert_count {
        let v = bind_verts[i];
        let mut acc = Vec3::ZERO;
        for (joint_idx, weight) in v.weights {
            if weight.0 == 0 {
                continue;
            }
            let j = joint_idx as usize;
            if j >= mat_count {
                continue;
            }
            let skin_mat = world_mats[j].mul_mat43(inv_bind[j]);
            let transformed = skin_mat.transform_point(v.pos);
            acc += transformed.scale(weight);
        }
        out[i] = acc;
    }
}

/// Transforms rigid single-bone vertices directly by `world_mats` (no inverse bind required).
pub fn skin_vertices_rigid(local_verts: &[(Vec3, u8)], world_mats: &[Mat43], out: &mut [Vec3]) {
    let count = local_verts.len().min(out.len());
    for i in 0..count {
        let (pos, joint_idx) = local_verts[i];
        if let Some(&mat) = world_mats.get(joint_idx as usize) {
            out[i] = mat.transform_point(pos);
        } else {
            out[i] = pos;
        }
    }
}

/// Frame-major quantized vertex animation asset (`[frame][vertex * 3 + axis]`).
#[derive(Copy, Clone, Debug)]
pub struct VertexAnimAsset<'a> {
    pub positions: &'a [i16],
    pub scale: Vec3,
    pub offset: Vec3,
    pub frame_count: u16,
    pub vertex_count: u16,
    pub sample_rate_num: u16,
    pub sample_rate_den: u16,
    pub flags: u16,
    pub face_shades: Option<&'a [u8]>,
    pub vertex_gouraud: Option<&'a [u8]>,
}

impl<'a> VertexAnimAsset<'a> {
    /// Dequantizes frame `frame_idx` into `out`, returning the number of vertices written.
    pub fn decode_frame(&self, frame_idx: usize, out: &mut [Vec3]) -> usize {
        if frame_idx >= self.frame_count as usize || self.vertex_count == 0 {
            return 0;
        }
        let vc = self.vertex_count as usize;
        let base = frame_idx * vc * 3;
        let count = vc.min(out.len());
        let mut written = 0usize;
        for v in 0..count {
            let idx = base + v * 3;
            if idx + 2 >= self.positions.len() {
                break;
            }
            let rx = self.positions[idx] as i64;
            let ry = self.positions[idx + 1] as i64;
            let rz = self.positions[idx + 2] as i64;
            out[v] = Vec3::new(
                Fix16(((self.scale.x.0 as i64) * rx + (self.offset.x.0 as i64)) as i32),
                Fix16(((self.scale.y.0 as i64) * ry + (self.offset.y.0 as i64)) as i32),
                Fix16(((self.scale.z.0 as i64) * rz + (self.offset.z.0 as i64)) as i32),
            );
            written += 1;
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: Fix16, b: Fix16, tol: i32) -> bool {
        (a.0 as i64 - b.0 as i64).abs() <= tol as i64
    }

    #[test]
    fn fk_hierarchy_and_attachment_socket() {
        let skel = Skeleton3d {
            joints: &[
                Joint3d {
                    parent: None,
                    bind_pos: Vec3::ZERO,
                    bind_rot: Quat::IDENTITY,
                },
                Joint3d {
                    parent: Some(0),
                    bind_pos: Vec3::from_ints(0, 2, 0),
                    bind_rot: Quat::IDENTITY,
                },
            ],
        };
        let local = [
            JointPose::new(
                Vec3::from_ints(1, 0, 0),
                Quat::from_axis_angle(Vec3::UNIT_Z, -Fix16::HALF_PI),
            ),
            JointPose::new(Vec3::from_ints(0, 2, 0), Quat::IDENTITY),
        ];
        let mut world = [Mat43::IDENTITY; 2];
        AnimPlayer3d::compute_world_mats(&skel, &local, &mut world);
        // Rotating (0, 2, 0) by -90 deg around Z yields (2, 0, 0); + root (1, 0, 0) => (3, 0, 0).
        let child_pos = world[1].transform_point(Vec3::ZERO);
        assert!(approx(child_pos.x, Fix16::from_int(3), 16));
        assert!(approx(child_pos.y, Fix16::ZERO, 16));

        let socket = AnimPlayer3d::attachment_world_mat(
            1,
            Mat43::from_translation(Vec3::from_ints(0, 1, 0)),
            &world,
        );
        let tip = socket.transform_point(Vec3::ZERO);
        assert!(approx(tip.x, Fix16::from_int(4), 16));
    }

    #[test]
    fn loop_wrap_root_motion_and_crossfade() {
        let f0 = [JointPose::new(Vec3::from_ints(0, 0, 0), Quat::IDENTITY)];
        let f1 = [JointPose::new(Vec3::from_ints(4, 0, 0), Quat::IDENTITY)];
        let frames_a = [AnimKeyframe { poses: &f0 }, AnimKeyframe { poses: &f1 }];

        let g0 = [JointPose::new(
            Vec3::from_ints(0, 10, 0),
            Quat::from_axis_angle(Vec3::UNIT_Y, Fix16::HALF_PI),
        )];
        let frames_b = [AnimKeyframe { poses: &g0 }];

        let clips = [
            AnimClip3d {
                frames: &frames_a,
                sample_rate_num: 1,
                sample_rate_den: 1,
                looping: true,
            },
            AnimClip3d {
                frames: &frames_b,
                sample_rate_num: 1,
                sample_rate_den: 1,
                looping: false,
            },
        ];

        let mut player = AnimPlayer3d::new(0);
        let delta1 = player.step(Fix16::ONE, &clips);
        assert_eq!(delta1, Vec3::from_ints(4, 0, 0));
        assert_eq!(player.frame_pos, Fix16::ONE);

        // Wrapping from frame 1 back to frame 0 yields 0 root delta on the wrap seam.
        let delta2 = player.step(Fix16::ONE, &clips);
        assert_eq!(player.frame_pos, Fix16::ZERO);
        assert_eq!(delta2, Vec3::ZERO);

        player.crossfade_to(1, Fix16::from_int(2));
        let _ = player.step(Fix16::ONE, &clips);
        let mut out = [JointPose::IDENTITY; 1];
        player.sample_poses(&clips, &mut out);
        assert!(approx(out[0].pos.y, Fix16::from_int(5), 8));
        assert!(player.is_blending());
        let _ = player.step(Fix16::ONE, &clips);
        assert!(!player.is_blending());
    }

    #[test]
    fn cpu_skinning_and_vertex_anim_decode() {
        let skel = Skeleton3d {
            joints: &[
                Joint3d {
                    parent: None,
                    bind_pos: Vec3::ZERO,
                    bind_rot: Quat::IDENTITY,
                },
                Joint3d {
                    parent: Some(0),
                    bind_pos: Vec3::from_ints(0, 2, 0),
                    bind_rot: Quat::IDENTITY,
                },
            ],
        };
        let mut bind_world = [Mat43::IDENTITY; 2];
        skel.bind_world_mats(&mut bind_world);
        let inv_bind = [bind_world[0].inverse_rigid(), bind_world[1].inverse_rigid()];
        let posed = [
            Mat43::from_translation(Vec3::from_ints(0, 0, 0)),
            Mat43::from_translation(Vec3::from_ints(2, 2, 0)),
        ];
        let verts = [SkinVertex {
            pos: Vec3::from_ints(0, 2, 0),
            weights: [(0, Fix16::HALF), (1, Fix16::HALF)],
        }];
        let mut out = [Vec3::ZERO; 1];
        skin_vertices_cpu(&verts, &posed, &inv_bind, &mut out);
        assert_eq!(out[0], Vec3::from_ints(1, 2, 0));

        let rigid = [(Vec3::from_ints(0, 1, 0), 1u8)];
        skin_vertices_rigid(&rigid, &posed, &mut out);
        assert_eq!(out[0], Vec3::from_ints(2, 3, 0));

        let raw_pos: [i16; 6] = [100, -200, 0, 300, 400, -100];
        let asset = VertexAnimAsset {
            positions: &raw_pos,
            scale: Vec3::new(
                Fix16::from_ratio(1, 100),
                Fix16::from_ratio(1, 100),
                Fix16::from_ratio(1, 100),
            ),
            offset: Vec3::from_ints(1, 2, 3),
            frame_count: 2,
            vertex_count: 1,
            sample_rate_num: 1,
            sample_rate_den: 2,
            flags: 0,
            face_shades: None,
            vertex_gouraud: None,
        };
        let decoded = asset.decode_frame(1, &mut out);
        assert_eq!(decoded, 1);
        // `Fix16::from_ratio(1, 100)` truncates by ~0.36 raw units, so *400 is within ~144 raw.
        assert!(approx(out[0].x, Fix16::from_int(4), 256));
        assert!(approx(out[0].y, Fix16::from_int(6), 256));
        assert!(approx(out[0].z, Fix16::from_int(2), 256));

        let exact_asset = VertexAnimAsset {
            positions: &[128, -256, 64],
            scale: Vec3::new(
                Fix16::from_ratio(1, 128),
                Fix16::from_ratio(1, 128),
                Fix16::from_ratio(1, 128),
            ),
            offset: Vec3::from_ints(1, 2, 3),
            frame_count: 1,
            vertex_count: 1,
            sample_rate_num: 1,
            sample_rate_den: 1,
            flags: 0,
            face_shades: None,
            vertex_gouraud: None,
        };
        assert_eq!(exact_asset.decode_frame(0, &mut out), 1);
        assert_eq!(out[0], Vec3::new(Fix16::from_int(2), Fix16::ZERO, Fix16::from_int(3) + Fix16::HALF));
    }
}
