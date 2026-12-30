#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;
use core::panic::PanicInfo;
use yaul::cpu::frt::{self, ClockDiv};
use yaul::gamemath::vec::cross_z;
use yaul::prelude::*;
use yaul::{bios, dbgio, mm, smpc, vdp, vdp1, vdp2};

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    vdp2::set_solid_back_screen(Rgb1555::RED);
    dbgio::with_console(|c| {
        c.clear();
        c.set_cursor(0, 4);
        c.set_color(Rgb1555::WHITE, Some(Rgb1555::RED));
        let _ = writeln!(c, "PANIC:\n{}", info);
    });
    loop {}
}

#[inline(always)]
fn tri_wave(x: u32) -> u32 {
    let m = x & 63;
    if m < 32 { m } else { 63 - m }
}

fn make_rust_emblem_texture() -> Vec<Rgb1555> {
    let size = 32usize;
    let mut pixels = Vec::with_capacity(size * size);
    let orange = Rgb1555::RUST_ORANGE;
    let gold = Rgb1555::from_rgb(31, 24, 6);
    let dark = Rgb1555::from_rgb(4, 5, 9);
    let white = Rgb1555::WHITE;

    for y in 0..size {
        for x in 0..size {
            let border = x < 2 || y < 2 || x >= size - 2 || y >= size - 2;
            let checker = ((x >> 2) ^ (y >> 2)) & 1 == 0;
            let dx = (x as i32) - 15;
            let dy = (y as i32) - 15;
            let d2 = dx * dx + dy * dy;
            let ring = (64..=121).contains(&d2);
            let center_dot = d2 <= 20;

            let color = if border {
                white
            } else if center_dot {
                gold
            } else if ring {
                orange
            } else if checker {
                Rgb1555::from_rgb(3, 10, 18)
            } else {
                dark
            };
            pixels.push(color);
        }
    }
    pixels
}

fn rotated_quad(cx: i16, cy: i16, radius: i32, angle: u8) -> [Int16Vec2; 4] {
    let mut verts = [Int16Vec2::new(0, 0); 4];
    for (i, v) in verts.iter_mut().enumerate() {
        let a = angle.wrapping_add((i as u8) * 64);
        let dx = (Fix16::cos(a) * Fix16::from_int(radius)).to_int() as i16;
        let dy = (Fix16::sin(a) * Fix16::from_int(radius)).to_int() as i16;
        *v = Int16Vec2::new(cx + dx, cy + dy);
    }
    verts
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);

    let cpu_clock = bios::clock_speed_get();
    let hud_bg = Rgb1555::from_rgb(1, 2, 5);
    let orange = Rgb1555::RUST_ORANGE;
    let cyan = Rgb1555::CYAN;
    let gold = Rgb1555::from_rgb(31, 24, 6);

    // Upload a procedural 32x32 RGB1555 texture and Gouraud table to VDP1 VRAM.
    let mut vdp1_vram = vdp1::VramAllocator::new();
    let emblem_pixels = make_rust_emblem_texture();
    let emblem_tex = vdp1_vram.upload_rgb1555_texture(32, 32, &emblem_pixels);
    let cube_gouraud = vdp1_vram.upload_gouraud([
        vdp1::gouraud_entry(24, 24, 24),
        vdp1::gouraud_entry(19, 19, 19),
        vdp1::gouraud_entry(10, 10, 10),
        vdp1::gouraud_entry(15, 15, 15),
    ]);

    // Cube geometry stored in a heap-allocated Vec (proving `alloc` on SH-2).
    let s = 26;
    let cube_verts: Vec<Vec3> = vec![
        Vec3::from_ints(-s, -s, -s),
        Vec3::from_ints(s, -s, -s),
        Vec3::from_ints(s, s, -s),
        Vec3::from_ints(-s, s, -s),
        Vec3::from_ints(-s, -s, s),
        Vec3::from_ints(s, -s, s),
        Vec3::from_ints(s, s, s),
        Vec3::from_ints(-s, s, s),
    ];

    let cube_faces: [([usize; 4], Rgb1555); 6] = [
        ([0, 1, 2, 3], Rgb1555::RUST_ORANGE),
        ([5, 4, 7, 6], Rgb1555::CYAN),
        ([1, 5, 6, 2], Rgb1555::from_rgb(31, 24, 4)),
        ([4, 0, 3, 7], Rgb1555::from_rgb(6, 28, 12)),
        ([4, 5, 1, 0], Rgb1555::from_rgb(24, 6, 30)),
        ([3, 2, 6, 7], Rgb1555::from_rgb(6, 14, 31)),
    ];

    let mut cmd_list = vdp1::CmdList::with_capacity(32);
    let mut visible_faces: Vec<(i32, [Int16Vec2; 4], Rgb1555)> = Vec::with_capacity(6);
    let mut projected = [Int16Vec2::new(0, 0); 8];
    let mut transformed = [Vec3::from_ints(0, 0, 0); 8];

    // Static top banner bar on VDP2 NBG0 (priority 7).
    vdp2::fill_rect(0, 0, 320, 18, hud_bg);
    vdp2::fill_rect(0, 18, 320, 1, orange);
    vdp2::fill_rect(0, 198, 320, 1, cyan);
    vdp2::fill_rect(0, 199, 320, 25, hud_bg);
    dbgio::with_console(|c| {
        c.set_cursor(1, 0);
        c.set_color(orange, Some(hud_bg));
        let _ = write!(c, "YAUL-RS  SEGA SATURN SH-2 [ALLOC+VDP1]");
    });

    let fov = Fix16::from_int(175);
    let z_offset = Fix16::from_int(108);

    let mut frame: u32 = 0;
    let mut cursor_x: i16 = 160;
    let mut cursor_y: i16 = 110;
    let mut last_work_us: u32 = 0;

    loop {
        frt::count_set(0);

        // Read gamepad 1 (polled asynchronously via SMPC System Manager IRQ).
        let pad1 = smpc::pad(0);
        if pad1.held.contains(PadButtons::LEFT) {
            cursor_x = (cursor_x - 2).max(16);
        }
        if pad1.held.contains(PadButtons::RIGHT) {
            cursor_x = (cursor_x + 2).min(304);
        }
        if pad1.held.contains(PadButtons::UP) {
            cursor_y = (cursor_y - 2).max(28);
        }
        if pad1.held.contains(PadButtons::DOWN) {
            cursor_y = (cursor_y + 2).min(188);
        }

        // Update animated VDP2 Back Screen gradient (layer behind VDP1).
        for y in 0..224 {
            let y32 = y as u32;
            let r = tri_wave((y32 >> 2).wrapping_add(frame >> 1)) >> 2;
            let g = tri_wave((y32 >> 3).wrapping_add(frame)) >> 3;
            let b = 4 + (tri_wave((y32 >> 2).wrapping_add(frame >> 2)) >> 1);
            vdp2::set_back_line(y, Rgb1555::from_rgb(r as u8, g as u8, b as u8));
        }

        // Build VDP1 command list in HWRAM.
        cmd_list.begin_frame(320, 224);

        // Rotate and project 3D cube using Fix16 trig.
        let ax = (frame.wrapping_mul(1)) as u8;
        let ay = (frame.wrapping_mul(2)) as u8;
        let az = (frame >> 1) as u8;
        for i in 0..8 {
            let v = cube_verts[i].rotate_x(ax).rotate_y(ay).rotate_z(az);
            transformed[i] = v;
            projected[i] = v.project(fov, z_offset, 160, 108);
        }

        // Backface-cull & painter-sort visible cube faces using heap Vec.
        visible_faces.clear();
        for &(indices, color) in &cube_faces {
            let q = [
                projected[indices[0]],
                projected[indices[1]],
                projected[indices[2]],
                projected[indices[3]],
            ];
            if cross_z(q[0], q[1], q[2]) > 0 {
                let z_sum = transformed[indices[0]].z.0
                    + transformed[indices[1]].z.0
                    + transformed[indices[2]].z.0
                    + transformed[indices[3]].z.0;
                visible_faces.push((z_sum, q, color));
            }
        }
        visible_faces.sort_unstable_by(|a, b| b.0.cmp(&a.0));

        for &(_, q, color) in &visible_faces {
            cmd_list.push(vdp1::CommandTable::polygon(q, color).with_gouraud(cube_gouraud));
        }

        // Two orbiting hardware-textured VDP1 distorted sprites.
        let orbit_a = (frame.wrapping_mul(2)) as u8;
        let orbit_b = orbit_a.wrapping_add(128);
        let sx1 = 160 + (Fix16::cos(orbit_a) * Fix16::from_int(102)).to_int() as i16;
        let sy1 = 108 + (Fix16::sin(orbit_a) * Fix16::from_int(44)).to_int() as i16;
        let sx2 = 160 + (Fix16::cos(orbit_b) * Fix16::from_int(102)).to_int() as i16;
        let sy2 = 108 + (Fix16::sin(orbit_b) * Fix16::from_int(44)).to_int() as i16;

        let spin = (frame.wrapping_mul(3)) as u8;
        cmd_list.push(vdp1::CommandTable::distorted_sprite(
            rotated_quad(sx1, sy1, 22, spin),
            emblem_tex,
            vdp1::Flip::None,
        ));
        cmd_list.push(vdp1::CommandTable::distorted_sprite(
            rotated_quad(sx2, sy2, 22, 0u8.wrapping_sub(spin)),
            emblem_tex,
            vdp1::Flip::None,
        ));

        // D-Pad movable VDP1 polyline frame crosshair.
        let cs = 7;
        cmd_list.push(vdp1::CommandTable::polyline(
            [
                Int16Vec2::new(cursor_x - cs, cursor_y - cs),
                Int16Vec2::new(cursor_x + cs, cursor_y - cs),
                Int16Vec2::new(cursor_x + cs, cursor_y + cs),
                Int16Vec2::new(cursor_x - cs, cursor_y + cs),
            ],
            Rgb1555::WHITE,
        ));

        cmd_list.finish();
        let cmd_count = cmd_list.len();

        // Update VDP2 NBG0 debug HUD every 4th frame to keep frame time well below VBlank.
        if (frame & 3) == 0 {
            let irqs = vdp::vblank_count();
            let rtc = smpc::rtc();
            let heap = mm::stats();
            dbgio::with_console(|c| {
                c.set_cursor(1, 1);
                c.set_color(gold, Some(hud_bg));
                let _ = write!(
                    c,
                    "IRQ:{:06} CPU:{}MHZ FRT:{:04}US  ",
                    irqs,
                    cpu_clock.mhz(),
                    last_work_us.min(9999)
                );

                c.set_cursor(1, 25);
                c.set_color(cyan, Some(hud_bg));
                let _ = write!(
                    c,
                    "RTC:{:04}-{:02}-{:02} {:02}:{:02}:{:02} PAD:{:04X}",
                    rtc.year, rtc.month, rtc.day, rtc.hour, rtc.minute, rtc.second, pad1.held.0
                );

                c.set_cursor(1, 26);
                c.set_color(Rgb1555::WHITE, Some(hud_bg));
                let _ = write!(
                    c,
                    "HEAP:{:05}/{:06}B VDP1:{:02} CMDS",
                    heap.used, heap.total, cmd_count
                );
            });
        }

        let work_ticks = frt::count_get();
        if (frame & 3) != 0 {
            last_work_us = frt::ticks_to_us(work_ticks, ClockDiv::Div32, cpu_clock);
        }

        // Wait for SCU VBlank-IN IRQ, DMA VDP1 command list, draw, and poll SMPC.
        vdp::sync(Some(&mut cmd_list));
        frame = frame.wrapping_add(1);
    }
}
