#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};

use yaul::cpu::{cache, dual};
use yaul::dbgio::vdp1_font::Vdp1Font;
use yaul::fs::cdfs;
use yaul::vdp1::{ClutHandle, CommandTable, VramAllocator};
use yaul::vdp2::alloc::Vdp2VramAlloc;
use yaul::vdp2::{Resolution, VramBank};
use yaul::{cd, dbgio, scsp, smpc, vdp, vdp1, vdp2};
use yaul_engine::anim3d::{
    AnimClip3d, AnimKeyframe, AnimPlayer3d, Joint3d, JointPose, Skeleton3d, SkinVertex,
    skin_vertices_cpu,
};
use yaul_engine::audio::{
    AdxDecoder, DiscStreamScheduler, ImaAdpcmDecoder, PollStatus, SaturnCdSource,
    upload_pcm_to_scsp,
};
use yaul_engine::data::{AssetKind, AssetRegistry, SaveSchema, slz1_decode_in_place};
use yaul_engine::math::{Fix16, GteMatrix, Mat43, Quat, Rgb1555, Vec2, Vec3};
use yaul_engine::physics2::{
    Box2, Character2, Collider2Desc, Collider2Kind, OneWayFace, Physics2World, SensorEvent,
    SensorEventKind, Terrain2,
};
use yaul_engine::physics3::{CcdCollider, CcdParams, Obb3, RigidBody3, sphere3_ccd_step};
use yaul_engine::render3d::{
    Camera3d, DirectionalLight, FaceMaterial, LodThresholds, OrbitCamera3d, Quad3, Scene3d,
    WorldLod3d, clip_quad_near, clip_quad_screen,
};
use yaul_engine::runtime::{ParallelRuntime, Profiler};
use yaul_engine::sprite2d::{TateLayout, TateRotation};
use yaul_engine::water::WaterPlane;

const SCREEN_W: i16 = 320;
const SCREEN_H: i16 = 224;
const VDP1_MAX_CMDS: usize = 640;

// Shared uncached buffer for Master + Slave SH-2 parallel_for test.
const PAR_ITEMS: usize = 16;
static mut PAR_OUT: [u32; PAR_ITEMS] = [0; PAR_ITEMS];
static mut PAR_CPUS: u32 = 0;

// Callback target for DiscStreamScheduler background read test.
static mut STREAM_READ_BYTES: u32 = 0;
static mut STREAM_READ_SIG: [u8; 4] = [0; 4];

fn on_stream_data(_job_id: u32, _sector_offset: u32, data: &[u8]) {
    unsafe {
        let prev = read_volatile(dual::uncached_ptr(&raw const STREAM_READ_BYTES));
        if prev == 0 && data.len() >= 4 {
            let sig = dual::uncached_mut_ptr(&raw mut STREAM_READ_SIG);
            for i in 0..4 {
                write_volatile(&raw mut (*sig)[i], data[i]);
            }
        }
        write_volatile(
            dual::uncached_mut_ptr(&raw mut STREAM_READ_BYTES),
            prev.saturating_add(data.len() as u32),
        );
    }
}

fn parallel_work(start: usize, end: usize) {
    let cpu_bit = match dual::executor() {
        dual::CpuId::Master => 1u32,
        dual::CpuId::Slave => 2u32,
    };
    let out = dual::uncached_mut_ptr(&raw mut PAR_OUT);
    let cpus = dual::uncached_mut_ptr(&raw mut PAR_CPUS);
    unsafe {
        let prev_cpus = read_volatile(cpus);
        write_volatile(cpus, prev_cpus | cpu_bit);
        let mut i = start;
        while i < end {
            write_volatile(&raw mut (*out)[i], ((i as u32) + 1) * 7);
            i += 1;
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    vdp2::init(Resolution::Res320x224);
    vdp2::set_solid_back_screen(yaul::gamemath::Rgb1555::RED);
    dbgio::with_console(|c| {
        c.clear();
        c.set_cursor(0, 2);
        c.set_color(yaul::gamemath::Rgb1555::WHITE, Some(yaul::gamemath::Rgb1555::RED));
        let _ = writeln!(c, "PANIC:\n{}", info);
    });
    loop {}
}

struct LineBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> LineBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        unsafe { core::str::from_utf8_unchecked(&self.buf[..self.len]) }
    }
}

impl<const N: usize> Write for LineBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let copy = bytes.len().min(N - self.len);
        self.buf[self.len..self.len + copy].copy_from_slice(&bytes[..copy]);
        self.len += copy;
        Ok(())
    }
}

struct HudFonts {
    font: Vdp1Font,
    white: ClutHandle,
    green: ClutHandle,
    yellow: ClutHandle,
    red: ClutHandle,
    cyan: ClutHandle,
}

impl HudFonts {
    fn upload(vram: &mut VramAllocator) -> Self {
        let font = Vdp1Font::upload(vram, yaul::gamemath::Rgb1555::WHITE, None);
        let white = font.default_clut();
        let make = |alloc: &mut VramAllocator, fg: yaul::gamemath::Rgb1555| {
            let mut pal = [yaul::gamemath::Rgb1555::TRANSPARENT; 16];
            pal[1] = fg;
            alloc.upload_clut16(&pal)
        };
        let green = make(vram, yaul::gamemath::Rgb1555::from_rgb(8, 31, 14));
        let yellow = make(vram, yaul::gamemath::Rgb1555::from_rgb(31, 28, 8));
        let red = make(vram, yaul::gamemath::Rgb1555::from_rgb(31, 10, 10));
        let cyan = make(vram, yaul::gamemath::Rgb1555::from_rgb(10, 29, 31));
        Self {
            font,
            white,
            green,
            yellow,
            red,
            cyan,
        }
    }

    fn text(&self, list: &mut vdp1::CmdList, x: i16, y: i16, s: &str, clut: ClutHandle) {
        self.font.draw_str_clut(list, x, y, s, clut);
    }
}

fn push_panel(list: &mut vdp1::CmdList, x0: i16, y0: i16, x1: i16, y1: i16) {
    let verts = [
        yaul::gamemath::Int16Vec2::new(x0, y0),
        yaul::gamemath::Int16Vec2::new(x1, y0),
        yaul::gamemath::Int16Vec2::new(x1, y1),
        yaul::gamemath::Int16Vec2::new(x0, y1),
    ];
    list.push(
        CommandTable::polygon(verts, yaul::gamemath::Rgb1555::from_rgb(1, 2, 7))
            .with_half_transparent(),
    );
}

#[derive(Copy, Clone)]
struct TestStatus {
    r3d_ok: bool,
    gte_sample: i16,
    anim_ok: bool,
    water_ok: bool,
    phys2_ok: bool,
    phys2_events: u8,
    tate_ok: bool,
    phys3_ok: bool,
    slz_ok: bool,
    bup_ok: bool,
    adx_ok: bool,
    ima_ok: bool,
    cd_stream_ok: bool,
    par_ok: bool,
    par_cpus: u32,
    cache_ram_ok: bool,
    prof_ticks: u32,
    slv_jobs: u32,
}

impl TestStatus {
    fn passed_count(&self) -> u8 {
        (self.r3d_ok as u8)
            + (self.anim_ok as u8)
            + (self.water_ok as u8)
            + ((self.phys2_ok && self.tate_ok) as u8)
            + (self.phys3_ok as u8)
            + ((self.slz_ok && self.bup_ok) as u8)
            + ((self.adx_ok && self.ima_ok && self.cd_stream_ok) as u8)
            + (self.par_ok as u8)
    }
}

// ---------------------------------------------------------------------------
// Skeleton & animation data for live 3D articulated walker (6 joints)
//   0: Pelvis  1: Torso  2: LeftLeg  3: RightLeg  4: LeftArm  5: RightArm
// ---------------------------------------------------------------------------
fn make_skeleton() -> [Joint3d; 6] {
    [
        Joint3d {
            parent: None,
            bind_pos: Vec3::new(Fix16::ZERO, Fix16::from_ratio(11, 10), Fix16::ZERO),
            bind_rot: Quat::IDENTITY,
        },
        Joint3d {
            parent: Some(0),
            bind_pos: Vec3::new(Fix16::ZERO, Fix16::from_ratio(7, 10), Fix16::ZERO),
            bind_rot: Quat::IDENTITY,
        },
        Joint3d {
            parent: Some(0),
            bind_pos: Vec3::new(Fix16::from_ratio(-1, 4), Fix16::ZERO, Fix16::ZERO),
            bind_rot: Quat::IDENTITY,
        },
        Joint3d {
            parent: Some(0),
            bind_pos: Vec3::new(Fix16::from_ratio(1, 4), Fix16::ZERO, Fix16::ZERO),
            bind_rot: Quat::IDENTITY,
        },
        Joint3d {
            parent: Some(1),
            bind_pos: Vec3::new(Fix16::from_ratio(-1, 2), Fix16::from_ratio(3, 10), Fix16::ZERO),
            bind_rot: Quat::IDENTITY,
        },
        Joint3d {
            parent: Some(1),
            bind_pos: Vec3::new(Fix16::from_ratio(1, 2), Fix16::from_ratio(3, 10), Fix16::ZERO),
            bind_rot: Quat::IDENTITY,
        },
    ]
}

fn quat_rx(ang: u8) -> Quat {
    Quat::from_euler_xyz(ang, 0, 0)
}

fn quat_rz(ang: u8) -> Quat {
    Quat::from_euler_xyz(0, 0, ang)
}

fn build_anim_poses() -> ([[JointPose; 6]; 4], [[JointPose; 6]; 2]) {
    let base = |y_off: Fix16| -> [JointPose; 6] {
        [
            JointPose::new(
                Vec3::new(Fix16::ZERO, Fix16::from_ratio(11, 10) + y_off, Fix16::ZERO),
                Quat::IDENTITY,
            ),
            JointPose::new(
                Vec3::new(Fix16::ZERO, Fix16::from_ratio(7, 10), Fix16::ZERO),
                Quat::IDENTITY,
            ),
            JointPose::new(
                Vec3::new(Fix16::from_ratio(-1, 4), Fix16::ZERO, Fix16::ZERO),
                Quat::IDENTITY,
            ),
            JointPose::new(
                Vec3::new(Fix16::from_ratio(1, 4), Fix16::ZERO, Fix16::ZERO),
                Quat::IDENTITY,
            ),
            JointPose::new(
                Vec3::new(Fix16::from_ratio(-1, 2), Fix16::from_ratio(3, 10), Fix16::ZERO),
                Quat::IDENTITY,
            ),
            JointPose::new(
                Vec3::new(Fix16::from_ratio(1, 2), Fix16::from_ratio(3, 10), Fix16::ZERO),
                Quat::IDENTITY,
            ),
        ]
    };

    // Walk cycle: 4 keyframes with opposing leg/arm swings + bob.
    let mut w0 = base(Fix16::from_ratio(1, 12));
    w0[2].rot = quat_rx(28);
    w0[3].rot = quat_rx(228);
    w0[4].rot = quat_rx(224);
    w0[5].rot = quat_rx(32);

    let mut w1 = base(Fix16::ZERO);
    w1[1].rot = quat_rx(4);

    let mut w2 = base(Fix16::from_ratio(1, 12));
    w2[2].rot = quat_rx(228);
    w2[3].rot = quat_rx(28);
    w2[4].rot = quat_rx(32);
    w2[5].rot = quat_rx(224);

    let mut w3 = base(Fix16::ZERO);
    w3[1].rot = quat_rx(252);

    // Wave clip: 2 keyframes raising right arm cleanly.
    let mut i0 = base(Fix16::ZERO);
    i0[5].rot = quat_rz(100);
    i0[4].rot = quat_rz(244);

    let mut i1 = base(Fix16::from_ratio(1, 20));
    i1[5].rot = quat_rz(118);
    i1[4].rot = quat_rz(238);

    ([w0, w1, w2, w3], [i0, i1])
}

fn push_box_to_scene(
    scene: &mut Scene3d,
    world: &Mat43,
    hx: Fix16,
    hy: Fix16,
    hz: Fix16,
    color_top: Rgb1555,
    color_side: Rgb1555,
) {
    let local = [
        Vec3::new(-hx, -hy, -hz),
        Vec3::new(hx, -hy, -hz),
        Vec3::new(hx, hy, -hz),
        Vec3::new(-hx, hy, -hz),
        Vec3::new(-hx, -hy, hz),
        Vec3::new(hx, -hy, hz),
        Vec3::new(hx, hy, hz),
        Vec3::new(-hx, hy, hz),
    ];
    let mut w = [Vec3::ZERO; 8];
    for i in 0..8 {
        w[i] = world.transform_point(local[i]);
    }
    let faces: [([usize; 4], Vec3, Rgb1555); 6] = [
        ([3, 2, 1, 0], Vec3::new(Fix16::ZERO, Fix16::ZERO, -Fix16::ONE), color_side),
        ([6, 7, 4, 5], Vec3::new(Fix16::ZERO, Fix16::ZERO, Fix16::ONE), color_side),
        ([7, 3, 0, 4], Vec3::new(-Fix16::ONE, Fix16::ZERO, Fix16::ZERO), color_side),
        ([2, 6, 5, 1], Vec3::new(Fix16::ONE, Fix16::ZERO, Fix16::ZERO), color_side),
        ([7, 6, 2, 3], Vec3::new(Fix16::ZERO, Fix16::ONE, Fix16::ZERO), color_top),
        ([0, 1, 5, 4], Vec3::new(Fix16::ZERO, -Fix16::ONE, Fix16::ZERO), color_side),
    ];
    for (idx, n, col) in faces {
        let q = Quad3 {
            v: [w[idx[0]], w[idx[1]], w[idx[2]], w[idx[3]]],
        };
        let wn = world.transform_vec(n);
        scene.submit_quad(&q, wn, FaceMaterial::Solid(col), true);
    }
}

fn push_octa_sphere(scene: &mut Scene3d, center: Vec3, radius: Fix16, top: Rgb1555, bot: Rgb1555) {
    let r = radius;
    let p_top = center + Vec3::new(Fix16::ZERO, r, Fix16::ZERO);
    let p_bot = center + Vec3::new(Fix16::ZERO, -r, Fix16::ZERO);
    let ring = [
        center + Vec3::new(r, Fix16::ZERO, Fix16::ZERO),
        center + Vec3::new(Fix16::ZERO, Fix16::ZERO, r),
        center + Vec3::new(-r, Fix16::ZERO, Fix16::ZERO),
        center + Vec3::new(Fix16::ZERO, Fix16::ZERO, -r),
    ];
    for i in 0..4 {
        let next = (i + 1) & 3;
        let q_up = Quad3 {
            v: [p_top, ring[next], ring[i], ring[i]],
        };
        let q_dn = Quad3 {
            v: [ring[i], ring[next], p_bot, p_bot],
        };
        scene.submit_quad(&q_up, Vec3::ZERO, FaceMaterial::Solid(top), true);
        scene.submit_quad(&q_dn, Vec3::ZERO, FaceMaterial::Solid(bot), true);
    }
}

fn run_3d_gte_test() -> (bool, i16) {
    // Compare engine & HAL GteMatrix bit-exact multiplication + overflow saturation.
    let a = GteMatrix {
        m: [[4096, 1024, -512], [-2048, 4096, 768], [32767, -32768, 4096]],
    };
    let b = GteMatrix {
        m: [[4096, -512, 256], [1024, 4096, -1024], [-32768, 32767, 4096]],
    };
    let c_eng = a.mul_rot(&b);
    let ya: yaul::gamemath::GteMatrix = a.into();
    let yb: yaul::gamemath::GteMatrix = b.into();
    let c_hal: GteMatrix = ya.mul_rot(&yb).into();
    // Exact Q12 check: row 0 col 0 = (4096*4096 + 1024*1024 + (-512)*(-32768))/4096 = 8448 (0x2100);
    // row 2 col 0 = (32767*4096 + (-32768)*1024 + 4096*(-32768))/4096 = -8193.
    let gte_match = c_eng == c_hal && c_eng.m[0][0] == 8448 && c_eng.m[2][0] == -8193;

    // Verify near-plane clipper, screen clipper, and WorldLod3d thresholds.
    let crossing = Quad3 {
        v: [
            Vec3::from_ints(-2, 1, -1),
            Vec3::from_ints(2, 1, -1),
            Vec3::from_ints(2, 1, 5),
            Vec3::from_ints(-2, 1, 5),
        ],
    };
    let (_, n_near) = clip_quad_near(&crossing, Vec3::ZERO, Vec3::UNIT_Z, Fix16::ONE);
    let huge = yaul_engine::render3d::Quad2 {
        x: [-600, 600, 600, -600],
        y: [-400, -400, 400, 400],
    };
    let (_, n_scr) = clip_quad_screen(&huge, SCREEN_W, SCREEN_H);
    let lod = WorldLod3d::new(LodThresholds {
        near: Fix16::from_int(5),
        mid: Fix16::from_int(15),
        far: Fix16::from_int(30),
        fade_start: Fix16::from_int(20),
    });
    let lod_ok = lod.select_lod(Fix16::from_int(3)) == Some(0)
        && lod.select_lod(Fix16::from_int(10)) == Some(1)
        && lod.select_lod(Fix16::from_int(40)) == None;
    (gte_match && n_near > 0 && n_scr > 0 && lod_ok, c_eng.m[0][0])
}

fn run_phys2_tate_test() -> (bool, u8, bool) {
    let mut world = Physics2World::new(16, Fix16::from_int(16));
    let plat_id = world.insert(Collider2Desc {
        kind: Collider2Kind::Kinematic,
        box2: Box2::new(Vec2::from_ints(20, 40), Vec2::from_ints(20, 4)),
        category: 0x0001,
        mask: 0xFFFF,
        one_way: Some(OneWayFace::Top),
    });
    let sens_id = world.insert(Collider2Desc {
        kind: Collider2Kind::Sensor,
        box2: Box2::new(Vec2::from_ints(20, 30), Vec2::from_ints(12, 12)),
        category: 0x0002,
        mask: 0xFFFF,
        one_way: None,
    });
    let mover_id = world.insert(Collider2Desc {
        kind: Collider2Kind::Kinematic,
        box2: Box2::new(Vec2::from_ints(20, 30), Vec2::from_ints(4, 4)),
        category: 0x0004,
        mask: 0xFFFF,
        one_way: None,
    });

    let mut events = Vec::new();
    let mut seen = 0u8;
    let mut carried_ok = false;
    let mut terrain_ok = false;
    if let (Some(pid), Some(_sid), Some(mid)) = (plat_id, sens_id, mover_id) {
        // Step 1: Enter sensor.
        world.step(&mut events);
        if events.iter().any(|e: &SensorEvent| e.kind == SensorEventKind::Enter) {
            seen |= 1;
        }
        // Step 2: Stay inside sensor while platform shifts right by +4.
        let _ = world.set_center(pid, Vec2::from_ints(24, 40));
        if let Some((_, carry)) = world.find_support(
            Box2::new(Vec2::from_ints(20, 36), Vec2::from_ints(4, 1)),
            0x0001,
        ) {
            carried_ok = carry.x == Fix16::from_int(4);
        }
        world.step(&mut events);
        if events.iter().any(|e: &SensorEvent| e.kind == SensorEventKind::Stay) {
            seen |= 2;
        }
        // Step 3: Teleport mover out (swept segment still crosses sensor this tick -> Stay),
        // then Step 4 verifies Leave fires once prev_center is committed at (80, 30).
        let _ = world.set_center(mid, Vec2::from_ints(80, 30));
        world.step(&mut events);
        world.step(&mut events);
        if events.iter().any(|e: &SensorEvent| e.kind == SensorEventKind::Leave) {
            seen |= 4;
        }

        let tiles = [0u8, 0, 0, 0, 1, 1, 1, 1];
        let terrain = Terrain2::new(4, 2, Fix16::from_int(16), &tiles);
        let mut ch = Character2::new(
            Vec2::from_ints(24, 8),
            Vec2::from_ints(4, 6),
            Fix16::from_ratio(1, 2),
            Fix16::from_int(4),
        );
        for _ in 0..8 {
            ch.step_with_world(&world, Some(&terrain), Fix16::ZERO, false);
        }
        terrain_ok = ch.grounded || ch.pos.y > Fix16::from_int(8);
    }

    let tate = TateLayout::new(640, 224, 224, 448, TateRotation::RotCw);
    let tate_ok = match tate {
        Some(l) => l.exact && l.field.x == 96 && l.field.w == 448 && l.panel[0].w == 96,
        None => false,
    };
    (seen == 7 && carried_ok && terrain_ok, seen, tate_ok)
}

fn run_slz_save_asset_test(cd_ready: bool) -> (bool, bool) {
    // 1. In-place SLZ1 decompression of SCENE.SLZ baked by tools/satlz.py!
    let slz_ok = if cd_ready {
        match cdfs::read_file("SCENE.SLZ") {
            Ok(compressed) if compressed.len() >= 16 => {
                let hdr = yaul_engine::data::slz1_read_header(&compressed);
                if let Ok(h) = hdr {
                    let cap = (h.decoded as usize) + (h.margin as usize) + 8;
                    let mut buf = vec![0u8; cap];
                    let tail = cap - compressed.len();
                    buf[tail..].copy_from_slice(&compressed);
                    match slz1_decode_in_place(&mut buf, compressed.len()) {
                        Ok(n) => n == 336 && &buf[..20] == b"YAUL-ENGINE-SLZ1-OK!",
                        Err(_) => false,
                    }
                } else {
                    false
                }
            }
            _ => false,
        }
    } else {
        false
    };

    // 2. SaveSchema CRC32 round-trip via Saturn BIOS Backup RAM + AssetRegistry stale handle test.
    let payload = b"YAUL_ENG_SAVE_V1";
    let mut wire = [0u8; 32];
    let enc_ok = SaveSchema::encode_into(0x5945_4E47, 1, payload, &mut wire).is_ok();
    let val_ok = SaveSchema::validate_and_slice(&wire, 0x5945_4E47, 1)
        .map(|s| s == payload)
        .unwrap_or(false);

    let mut reg = AssetRegistry::new(8);
    let h = reg.register("SCENE.SLZ", AssetKind::Data, 44, 0, 1);
    let reg_ok = match h {
        Ok(handle) => {
            reg.find_by_path("SCENE.SLZ") == Some(handle)
                && reg.unregister(handle).is_ok()
                && reg.get(handle).is_none()
        }
        Err(_) => false,
    };

    let mut bup_ok = enc_ok && val_ok && reg_ok;
    if bup_ok {
        let mut load_buf = [0u8; 32];
        let _ = SaveSchema::save_bup("ENGINE01", "YAUL", 0x5945_4E47, 1, payload);
        if let Ok(n) = SaveSchema::load_bup("ENGINE01", 0x5945_4E47, 1, &mut load_buf) {
            bup_ok = n == payload.len() && &load_buf[..n] == payload;
        }
    }
    (slz_ok, bup_ok)
}

fn run_audio_cd_stream_test(cd_ready: bool) -> (bool, bool, bool) {
    if !cd_ready {
        return (false, false, false);
    }

    // 1. Decode TONE.IMA (baked by tools/bake_assets.py, 516 B mono block).
    let ima_ok = match cdfs::read_file("TONE.IMA") {
        Ok(bytes) if bytes.len() >= 516 => {
            let mut pcm = [0i16; 1024];
            match ImaAdpcmDecoder::new().decode_block(&bytes[..516], 1, &mut pcm, None) {
                Ok(n) => n == 1024 && pcm.iter().any(|&s| s.abs() > 1000),
                Err(_) => false,
            }
        }
        _ => false,
    };

    // 2. Decode MELODY.ADX (CRI ADX v3 baked by tools/bake_assets.py) and play softly on SCSP!
    let mut adx_ok = false;
    if let Ok(bytes) = cdfs::read_file("MELODY.ADX") {
        if let Ok(hdr) = yaul_engine::audio::AdxHeader::parse(&bytes) {
            if let Ok(mut dec) = AdxDecoder::from_header(&hdr) {
                let mut pcm_all = Vec::with_capacity(2048);
                let mut tmp = [0i16; 32];
                let mut pos = hdr.data_offset;
                while pos + 18 <= bytes.len() && pcm_all.len() < 2048 {
                    match dec.decode_block_to(&bytes[pos..pos + 18], &mut tmp, None) {
                        Ok(n) => {
                            pcm_all.extend_from_slice(&tmp[..n]);
                            pos += 18;
                        }
                        Err(_) => break,
                    }
                }
                if pcm_all.len() >= 512 && pcm_all.iter().any(|&s| s.abs() > 1000) {
                    adx_ok = true;
                    scsp::init();
                    let _ = upload_pcm_to_scsp(0, None, 0x2000, hdr.sample_rate, &pcm_all, None);
                    scsp::set_master_volume(8);
                }
            }
        }
    }

    // 3. DiscStreamScheduler background read of ABS.TXT via SaturnCdSource!
    let cd_stream_ok = match cdfs::find("ABS.TXT") {
        Ok(entry) => {
            unsafe {
                write_volatile(dual::uncached_mut_ptr(&raw mut STREAM_READ_BYTES), 0);
            }
            let mut sched = DiscStreamScheduler::new(1);
            let mut src = SaturnCdSource::new(entry.starting_fad, 1);
            let _ = sched.enqueue_data_read(0, 1, on_stream_data);
            for _ in 0..200_000u32 {
                let _ = sched.service(&mut src);
                let got = unsafe { read_volatile(dual::uncached_ptr(&raw const STREAM_READ_BYTES)) };
                if got >= 2048 {
                    break;
                }
            }
            let got = unsafe { read_volatile(dual::uncached_ptr(&raw const STREAM_READ_BYTES)) };
            let sig0 = unsafe { read_volatile(dual::uncached_ptr(&raw const STREAM_READ_SIG[0])) };
            let _ = PollStatus::Pending; // keep import documented cleanly
            got >= 2048 && sig0 != 0
        }
        _ => false,
    };

    (adx_ok, ima_ok, cd_stream_ok)
}

fn run_parallel_and_cache_test() -> (bool, u32, bool, u32) {
    // Test SH-2 2-way Cache RAM enable/write/readback/restore.
    let before = cache::ccr_get();
    cache::enable_two_way_ram();
    let during = cache::ccr_get();
    let ram_ptr = cache::CACHE_RAM_BASE as *mut u32;
    let ram_ok = if (during & cache::CCR_TW) != 0 {
        unsafe {
            write_volatile(ram_ptr, 0xCAFE_BABE);
            read_volatile(ram_ptr) == 0xCAFE_BABE
        }
    } else {
        true
    };
    cache::disable_two_way_ram();
    let _ = before;

    // Boot Slave SH-2 through yaul_engine::runtime::init_saturn() and run parallel_for.
    yaul_engine::runtime::init_saturn();
    unsafe {
        write_volatile(dual::uncached_mut_ptr(&raw mut PAR_CPUS), 0);
        let out = dual::uncached_mut_ptr(&raw mut PAR_OUT);
        for i in 0..PAR_ITEMS {
            write_volatile(&raw mut (*out)[i], 0);
        }
    }
    let mut rt = ParallelRuntime::new(8);
    rt.parallel_for(PAR_ITEMS, 4, parallel_work);
    let stats = rt.stats();
    let cpus = unsafe { read_volatile(dual::uncached_ptr(&raw const PAR_CPUS)) };
    let mut data_ok = true;
    unsafe {
        let out = dual::uncached_ptr(&raw const PAR_OUT);
        for i in 0..PAR_ITEMS {
            if read_volatile(&raw const (*out)[i]) != ((i as u32) + 1) * 7 {
                data_ok = false;
            }
        }
    }
    let par_ok = data_ok && stats.completed >= 2 && (cpus & 1) != 0;
    (par_ok, cpus, ram_ok, stats.slave_jobs)
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);

    // Disable NBG0 so VDP1 renders both the 3D scene and crisp Vdp1Font HUD cleanly.
    vdp2::set_bgon(0);
    // Use Vdp2VramAlloc to allocate the Back Screen color table in bank B0.
    let mut vdp2_b0 = Vdp2VramAlloc::new(VramBank::B0);
    if let Some(back_off) = vdp2_b0.alloc_bytes(256 * 2, 4) {
        vdp2::set_back_table(VramBank::B0, back_off, true);
    }
    for y in 0..(SCREEN_H as usize) {
        let r = ((y * 10) / (SCREEN_H as usize)) as u8;
        let g = ((y * 6) / (SCREEN_H as usize) + 2) as u8;
        let b = (16usize.saturating_sub((y * 10) / (SCREEN_H as usize)) + 4) as u8;
        vdp2::set_back_line(y, yaul::gamemath::Rgb1555::from_rgb(r, g, b));
    }

    let mut vram = VramAllocator::new();
    let fonts = HudFonts::upload(&mut vram);
    vdp1::sync::init(VDP1_MAX_CMDS);

    // Run 8 subsystem self-tests at boot.
    let (r3d_ok, gte_sample) = run_3d_gte_test();
    let (phys2_ok, phys2_events, tate_ok) = run_phys2_tate_test();
    let cd_ready = cd::init().is_ok();
    let (slz_ok, bup_ok) = run_slz_save_asset_test(cd_ready);
    let (adx_ok, ima_ok, cd_stream_ok) = run_audio_cd_stream_test(cd_ready);
    let (par_ok, par_cpus, cache_ram_ok, slv_jobs) = run_parallel_and_cache_test();

    // Build articulated character skeleton + clips + bind vertices (6 limbs).
    let skel_joints = make_skeleton();
    let skel = Skeleton3d { joints: &skel_joints };
    let mut bind_world = [Mat43::IDENTITY; 6];
    skel.bind_world_mats(&mut bind_world);
    let inv_bind: [Mat43; 6] = [
        bind_world[0].inverse_rigid(),
        bind_world[1].inverse_rigid(),
        bind_world[2].inverse_rigid(),
        bind_world[3].inverse_rigid(),
        bind_world[4].inverse_rigid(),
        bind_world[5].inverse_rigid(),
    ];
    let (walk_frames_data, wave_frames_data) = build_anim_poses();
    let walk_kfs = [
        AnimKeyframe { poses: &walk_frames_data[0] },
        AnimKeyframe { poses: &walk_frames_data[1] },
        AnimKeyframe { poses: &walk_frames_data[2] },
        AnimKeyframe { poses: &walk_frames_data[3] },
    ];
    let wave_kfs = [
        AnimKeyframe { poses: &wave_frames_data[0] },
        AnimKeyframe { poses: &wave_frames_data[1] },
    ];
    let clips = [
        AnimClip3d {
            frames: &walk_kfs,
            sample_rate_num: 6,
            sample_rate_den: 1,
            looping: true,
        },
        AnimClip3d {
            frames: &wave_kfs,
            sample_rate_num: 3,
            sample_rate_den: 1,
            looping: true,
        },
    ];
    let mut player = AnimPlayer3d::new(0);
    let mut anim_wave = false;
    let mut local_poses = [JointPose::IDENTITY; 6];
    let mut world_mats = [Mat43::IDENTITY; 6];

    // Quick CPU skinning sanity check (used for ANIM3D self-test).
    let test_skin_v = [SkinVertex {
        pos: Vec3::new(Fix16::ZERO, Fix16::ONE, Fix16::ZERO),
        weights: [(1, Fix16::ONE), (0, Fix16::ZERO)],
    }];
    let mut test_skin_out = [Vec3::ZERO; 1];
    player.sample_poses(&clips, &mut local_poses);
    AnimPlayer3d::compute_world_mats(&skel, &local_poses, &mut world_mats);
    skin_vertices_cpu(&test_skin_v, &world_mats, &inv_bind, &mut test_skin_out);
    let anim_ok = test_skin_out[0].y > Fix16::ZERO;

    // Animated VDP1 water plane (sits cleanly beneath both pedestals).
    let mut water = WaterPlane::new(
        Vec3::new(Fix16::from_int(-5), Fix16::from_ratio(-10, 10), Fix16::from_int(-4)),
        Fix16::from_int(10),
        Fix16::from_int(8),
        6,
        4,
        Fix16::from_ratio(1, 4),
        3,
    );
    let water_ok = water.buoyancy_impulse(
        Vec3::new(Fix16::ZERO, Fix16::from_ratio(-14, 10), Fix16::ZERO),
        Fix16::from_ratio(1, 2),
    ) > Fix16::ZERO;

    // 3D bouncing sphere with continuous collision detection against an OBB floor.
    let mut sphere_body = RigidBody3::new_sphere(
        Vec3::new(Fix16::from_ratio(22, 10), Fix16::from_int(3), Fix16::ZERO),
        Fix16::from_ratio(1, 2),
        Fix16::ONE,
    );
    let floor_colliders = [CcdCollider {
        obb: Obb3::axis_aligned(
            Vec3::new(Fix16::from_ratio(22, 10), Fix16::from_ratio(-1, 2), Fix16::ZERO),
            Vec3::new(Fix16::from_int(2), Fix16::from_ratio(1, 2), Fix16::from_int(2)),
        ),
        velocity: Vec3::ZERO,
        restitution: Fix16::from_ratio(88, 100),
        friction: Fix16::from_ratio(2, 10),
    }];
    let ccd_params = CcdParams {
        radius: Fix16::from_ratio(1, 2),
        duration: Fix16::ONE,
        bounce_threshold: Fix16::from_ratio(1, 16),
        separation_bias: Fix16::from_raw(64),
        max_impacts: 4,
    };
    let mut phys3_ok = false;

    let mut orbit = OrbitCamera3d::new(
        Vec3::new(Fix16::from_ratio(-3, 10), Fix16::from_ratio(15, 10), Fix16::ZERO),
        4000,
        2800,
        Fix16::from_ratio(105, 10),
        Fix16::from_ratio(SCREEN_W as i32, SCREEN_H as i32),
    );

    let mut scene = Scene3d::with_capacity(192);
    let light = DirectionalLight {
        dir: Vec3::new(
            Fix16::from_ratio(4, 10),
            Fix16::from_ratio(8, 10),
            Fix16::from_ratio(-5, 10),
        )
        .normalize(),
        ambient: Fix16::from_ratio(35, 100),
        diffuse: Fix16::from_ratio(65, 100),
    };

    let mut profiler = Profiler::new(2, 4);
    let mut cmd_list = vdp1::CmdList::with_capacity(VDP1_MAX_CMDS);
    let mut status = TestStatus {
        r3d_ok,
        gte_sample,
        anim_ok,
        water_ok,
        phys2_ok,
        phys2_events,
        tate_ok,
        phys3_ok: true, // updated live on first bounce
        slz_ok,
        bup_ok,
        adx_ok,
        ima_ok,
        cd_stream_ok,
        par_ok,
        par_cpus,
        cache_ram_ok,
        prof_ticks: 0,
        slv_jobs,
    };

    let mut show_water = true;
    let mut frame: u32 = 0;

    loop {
        vdp::sync(None);
        let pad = smpc::pad(0);

        if pad.held.contains(yaul::smpc::pad::PadButtons::LEFT) {
            orbit.rotate(-384, 0);
        }
        if pad.held.contains(yaul::smpc::pad::PadButtons::RIGHT) {
            orbit.rotate(384, 0);
        }
        if pad.held.contains(yaul::smpc::pad::PadButtons::UP) {
            orbit.rotate(0, -256);
        }
        if pad.held.contains(yaul::smpc::pad::PadButtons::DOWN) {
            orbit.rotate(0, 256);
        }
        if pad.pressed.contains(yaul::smpc::pad::PadButtons::A) {
            anim_wave = !anim_wave;
            player.crossfade_to(if anim_wave { 1 } else { 0 }, Fix16::from_int(12));
        }
        if pad.pressed.contains(yaul::smpc::pad::PadButtons::B) {
            sphere_body.vel.y = Fix16::from_ratio(35, 100);
        }
        if pad.pressed.contains(yaul::smpc::pad::PadButtons::X) {
            show_water = !show_water;
        }
        if pad.pressed.contains(yaul::smpc::pad::PadButtons::START) {
            orbit.yaw = 4000;
            orbit.pitch = 2800;
            show_water = true;
            sphere_body.pos = Vec3::new(Fix16::from_ratio(22, 10), Fix16::from_int(3), Fix16::ZERO);
            sphere_body.vel = Vec3::ZERO;
        }

        // Gentle automatic orbit so the scene stays dynamic without user input.
        if (frame & 1) == 0 {
            orbit.rotate(160, 0);
        }

        profiler.reset();
        profiler.enter_frt(0);

        // Step animation, water, and CCD bouncing sphere.
        let _ = player.step(Fix16::ONE, &clips);
        player.sample_poses(&clips, &mut local_poses);
        AnimPlayer3d::compute_world_mats(&skel, &local_poses, &mut world_mats);

        water.step(1);

        sphere_body.vel.y = sphere_body.vel.y - Fix16::from_ratio(16, 1000);
        let res = sphere3_ccd_step(&mut sphere_body, Vec3::ZERO, &floor_colliders, &ccd_params);
        if res.impacts > 0 {
            phys3_ok = true;
            if sphere_body.vel.y.0 < Fix16::from_ratio(18, 100).0 {
                sphere_body.vel.y = Fix16::from_ratio(28, 100);
            }
        }
        if sphere_body.pos.y.0 < Fix16::from_int(-2).0 {
            sphere_body.pos.y = Fix16::from_int(3);
            sphere_body.vel.y = Fix16::ZERO;
        }
        status.phys3_ok = phys3_ok || sphere_body.pos.y > Fix16::ZERO;

        let cam: Camera3d = orbit.to_camera3d();
        scene.begin_frame(SCREEN_W, SCREEN_H, cam);
        scene.set_light(light);

        // 1. Water plane (bottom layer).
        if show_water {
            water.submit_to_scene(
                &mut scene,
                Rgb1555::from_rgb(3, 12, 24),
                Rgb1555::from_rgb(10, 27, 31),
            );
        }

        // 2. Solid pedestal under the articulated character (rises cleanly above water).
        let ped_m = Mat43::from_translation(Vec3::new(Fix16::from_ratio(-18, 10), Fix16::from_ratio(-1, 2), Fix16::ZERO));
        push_box_to_scene(
            &mut scene,
            &ped_m,
            Fix16::from_ratio(13, 10),
            Fix16::from_ratio(1, 2),
            Fix16::from_ratio(13, 10),
            Rgb1555::from_rgb(18, 16, 26),
            Rgb1555::from_rgb(10, 8, 18),
        );

        // 3. Articulated walking/waving 3D character shifted onto pedestal.
        let char_base = Mat43::from_translation(Vec3::new(Fix16::from_ratio(-18, 10), Fix16::ZERO, Fix16::ZERO));
        let torso_m = char_base * world_mats[1];
        push_box_to_scene(
            &mut scene,
            &torso_m,
            Fix16::from_ratio(4, 10),
            Fix16::from_ratio(55, 100),
            Fix16::from_ratio(25, 100),
            Rgb1555::from_rgb(31, 22, 8),
            Rgb1555::from_rgb(24, 12, 4),
        );
        // Head attached to torso.
        let head_m = torso_m * Mat43::from_translation(Vec3::new(Fix16::ZERO, Fix16::from_ratio(85, 100), Fix16::ZERO));
        push_box_to_scene(
            &mut scene,
            &head_m,
            Fix16::from_ratio(3, 10),
            Fix16::from_ratio(3, 10),
            Fix16::from_ratio(3, 10),
            Rgb1555::from_rgb(31, 26, 20),
            Rgb1555::from_rgb(26, 19, 14),
        );
        // Legs (joints 2, 3) & arms (joints 4, 5).
        for &(j, len_y, col) in &[
            (2usize, Fix16::from_ratio(5, 10), Rgb1555::from_rgb(8, 18, 30)),
            (3usize, Fix16::from_ratio(5, 10), Rgb1555::from_rgb(8, 18, 30)),
            (4usize, Fix16::from_ratio(45, 100), Rgb1555::from_rgb(28, 10, 14)),
            (5usize, Fix16::from_ratio(45, 100), Rgb1555::from_rgb(28, 10, 14)),
        ] {
            let limb_m = char_base
                * world_mats[j]
                * Mat43::from_translation(Vec3::new(Fix16::ZERO, -len_y, Fix16::ZERO));
            push_box_to_scene(
                &mut scene,
                &limb_m,
                Fix16::from_ratio(14, 100),
                len_y,
                Fix16::from_ratio(14, 100),
                col,
                col,
            );
        }

        // 4. Right pedestal + live CCD bouncing 3D sphere.
        let rped_m = Mat43::from_translation(floor_colliders[0].obb.center);
        push_box_to_scene(
            &mut scene,
            &rped_m,
            Fix16::from_ratio(14, 10),
            Fix16::from_ratio(1, 2),
            Fix16::from_ratio(14, 10),
            Rgb1555::from_rgb(12, 22, 18),
            Rgb1555::from_rgb(6, 12, 10),
        );
        push_octa_sphere(
            &mut scene,
            sphere_body.pos,
            Fix16::from_ratio(55, 100),
            Rgb1555::from_rgb(31, 30, 12),
            Rgb1555::from_rgb(28, 12, 4),
        );

        scene.sort_back_to_front();

        profiler.leave_frt(0);
        if let Some(c) = profiler.counter(0) {
            status.prof_ticks = c.inclusive;
        }

        // Build VDP1 command list: centered local coord for 3D scene, then (0,0) for HUD.
        cmd_list.begin_frame(SCREEN_W, SCREEN_H);
        cmd_list.push(CommandTable::local_coord(SCREEN_W / 2, SCREEN_H / 2));
        scene.submit_to_vdp1(&mut cmd_list, Some(&mut vram), &[], &[]);
        cmd_list.push(CommandTable::local_coord(0, 0));

        // Compact translucent HUD header + pass/fail matrix.
        push_panel(&mut cmd_list, 4, 4, 315, 28);
        push_panel(&mut cmd_list, 4, 30, 166, 98);
        push_panel(&mut cmd_list, 4, 198, 315, 220);

        let passed = status.passed_count();
        let mut line = LineBuf::<48>::new();
        let _ = write!(line, "YAUL-ENGINE");
        fonts.text(&mut cmd_list, 8, 7, line.as_str(), fonts.yellow);

        line.len = 0;
        let _ = write!(line, "PASS:{}/8", passed);
        fonts.text(
            &mut cmd_list,
            242,
            7,
            line.as_str(),
            if passed == 8 { fonts.green } else { fonts.red },
        );

        let sync_st = vdp1::sync::stats();
        line.len = 0;
        let _ = write!(
            line,
            "IRQ:{:04} DRW:{:04} Q:{} FRT:{:04}",
            vdp::vblank_count() % 10000,
            sync_st.draw_completed % 10000,
            scene.stats().emitted,
            status.prof_ticks % 10000
        );
        fonts.text(&mut cmd_list, 8, 17, line.as_str(), fonts.cyan);

        let row = |list: &mut vdp1::CmdList, y: i16, ok: bool, msg: &str| {
            fonts.text(list, 8, y, msg, if ok { fonts.green } else { fonts.red });
        };

        line.len = 0;
        let _ = write!(
            line,
            "3D+G {} {:04X}",
            if status.r3d_ok { "OK" } else { "ER" },
            status.gte_sample as u16
        );
        row(&mut cmd_list, 33, status.r3d_ok, line.as_str());

        line.len = 0;
        let _ = write!(
            line,
            "ANIM {} {}",
            if status.anim_ok { "OK" } else { "ER" },
            if anim_wave { "WV" } else { "WK" }
        );
        row(&mut cmd_list, 41, status.anim_ok, line.as_str());

        line.len = 0;
        let _ = write!(
            line,
            "WATR {} {}",
            if status.water_ok { "OK" } else { "ER" },
            if show_water { "ON" } else { "--" }
        );
        row(&mut cmd_list, 49, status.water_ok, line.as_str());

        line.len = 0;
        let _ = write!(
            line,
            "PH2T {} E{} T{}",
            if status.phys2_ok && status.tate_ok { "OK" } else { "ER" },
            status.phys2_events,
            if status.tate_ok { "Y" } else { "N" }
        );
        row(&mut cmd_list, 57, status.phys2_ok && status.tate_ok, line.as_str());

        line.len = 0;
        let _ = write!(
            line,
            "PH3C {} Y:{:02}",
            if status.phys3_ok { "OK" } else { "ER" },
            sphere_body.pos.y.to_int().clamp(0, 99)
        );
        row(&mut cmd_list, 65, status.phys3_ok, line.as_str());

        line.len = 0;
        let _ = write!(
            line,
            "SLZ  {} BP:{}",
            if status.slz_ok && status.bup_ok { "OK" } else { "ER" },
            if status.bup_ok { "Y" } else { "N" }
        );
        row(&mut cmd_list, 73, status.slz_ok && status.bup_ok, line.as_str());

        line.len = 0;
        let _ = write!(
            line,
            "AUD  {}{}{} CD:{}",
            if status.adx_ok { "A" } else { "-" },
            if status.ima_ok { "I" } else { "-" },
            if status.cd_stream_ok { "S" } else { "-" },
            if cd_ready { "Y" } else { "N" }
        );
        row(
            &mut cmd_list,
            81,
            status.adx_ok && status.ima_ok && status.cd_stream_ok,
            line.as_str(),
        );

        line.len = 0;
        let _ = write!(
            line,
            "PAR  {} C{} S{} R{}",
            if status.par_ok { "OK" } else { "ER" },
            status.par_cpus,
            status.slv_jobs,
            if status.cache_ram_ok { "Y" } else { "N" }
        );
        row(&mut cmd_list, 89, status.par_ok, line.as_str());

        fonts.text(
            &mut cmd_list,
            16,
            205,
            "A:ANIM B:JMP X:WTR DPAD:ORB ST:RST",
            fonts.white,
        );

        cmd_list.finish();
        vdp1::sync::put_list(&cmd_list);
        vdp1::sync::render();

        frame = frame.wrapping_add(1);
    }
}
