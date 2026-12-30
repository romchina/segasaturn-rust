#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::fmt::Write;
use core::panic::PanicInfo;
use yaul::prelude::*;
use yaul::vdp1::{UserClipMode, ZoomPoint};
use yaul::vdp2::{
    BitmapSize, ColorCount, ColorOffsetReg, CramMode, Plane, RotationParams, ScreenOverMode,
    VramBank, VramUsage,
};
use yaul::{dbgio, smpc, vdp, vdp1, vdp2};

const RP_TABLE_OFFSET: usize = 0x0000;
const BACK_TABLE_OFFSET: usize = 0x1000;

const CLIP_X0: i16 = 116;
const CLIP_Y0: i16 = 68;
const CLIP_X1: i16 = 204;
const CLIP_Y1: i16 = 156;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    vdp2::set_display(true);
    vdp2::set_solid_back_screen(Rgb1555::RED);
    dbgio::with_console(|c| {
        c.set_indexed_mode(VramBank::A0, 5, Some(7));
        c.clear();
        c.set_cursor(0, 4);
        let _ = writeln!(c, "PANIC:\n{}", info);
    });
    loop {}
}

fn setup_vdp2_layers() {
    vdp2::wait_vblank_in();
    vdp2::set_display(false);

    vdp2::set_cram_mode(CramMode::Mode1Rgb555x2048);
    vdp2::cram_clear();

    // Bank isolation: A0 = NBG0 HUD, A1 = NBG1 parallax, B0 = RBG0 exclusive, B1 = RP table + Back.
    vdp2::set_vram_usage(
        VramUsage::None,
        VramUsage::None,
        VramUsage::CharOrBitmap,
        VramUsage::None,
    );

    // 256-color bitmaps need 2 slots at 1x (NBG0) and 4 slots for up to 1/2 reduction (NBG1).
    vdp2::set_cycle_pattern(VramBank::A0, 0x44FF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::A1, 0x5555, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B0, 0xFFFF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B1, 0xFFFF, 0xFFFF);

    // Bank 0 CRAM: NBG0 HUD palette.
    vdp2::cram_write_palette(
        0,
        &[
            Rgb1555::TRANSPARENT,
            Rgb1555::from_rgb(1, 2, 5), // 1: hud bg
            Rgb1555::RUST_ORANGE,       // 2: orange
            Rgb1555::CYAN,              // 3: cyan
            Rgb1555::from_rgb(31, 24, 6), // 4: gold
            Rgb1555::WHITE,             // 5: white
            Rgb1555::from_rgb(8, 31, 10), // 6: green
            Rgb1555::from_rgb(31, 8, 8),  // 7: red
        ],
    );

    // Bank 1 CRAM: NBG1 transparent parallax grid & stars.
    vdp2::cram_write_palette(
        1,
        &[
            Rgb1555::TRANSPARENT,
            Rgb1555::from_rgb(6, 26, 31),  // 1: cyan grid
            Rgb1555::from_rgb(31, 28, 12), // 2: warm star
            Rgb1555::from_rgb(28, 12, 31), // 3: magenta accent
            Rgb1555::from_rgb(10, 31, 16), // 4: mint cross
        ],
    );

    // Bank 2 CRAM: RBG0 vivid rotating tile plane.
    vdp2::cram_write_palette(
        2,
        &[
            Rgb1555::TRANSPARENT,
            Rgb1555::from_rgb(2, 5, 14),   // 1: deep cobalt
            Rgb1555::from_rgb(4, 12, 26),  // 2: electric blue
            Rgb1555::RUST_ORANGE,          // 3: rust orange
            Rgb1555::from_rgb(31, 22, 4),  // 4: golden amber
            Rgb1555::from_rgb(28, 9, 6),   // 5: coral
            Rgb1555::from_rgb(26, 27, 29), // 6: ivory border
            Rgb1555::from_rgb(3, 18, 22),  // 7: teal
            Rgb1555::from_rgb(7, 8, 13),   // 8: slate
        ],
    );

    vdp2::configure_bitmap(
        Plane::Nbg0,
        ColorCount::Pal256,
        BitmapSize::Size512x256,
        VramBank::A0,
        0,
    );
    vdp2::configure_bitmap(
        Plane::Nbg1,
        ColorCount::Pal256,
        BitmapSize::Size512x256,
        VramBank::A1,
        1,
    );
    vdp2::configure_bitmap(
        Plane::Rbg0,
        ColorCount::Pal256,
        BitmapSize::Size512x256,
        VramBank::B0,
        2,
    );

    vdp2::set_back_table(VramBank::B1, BACK_TABLE_OFFSET, true);
    vdp2::set_rbg0_rp_table(VramBank::B1, RP_TABLE_OFFSET, ScreenOverMode::Repeat);
    let init_rp = RotationParams::identity();
    vdp2::upload_rbg0_rp_table(VramBank::B1, RP_TABLE_OFFSET, &init_rp);

    vdp2::set_zoom_reduction(0, 1);
    vdp2::set_nbg0_zoom(Fix16::ONE, Fix16::ONE);
    vdp2::set_nbg1_zoom(Fix16::ONE, Fix16::ONE);
    vdp2::set_nbg0_scroll(0, 0);
    vdp2::set_nbg1_scroll(0, 0);

    // Layer order: Back (0) < RBG0 (2) < NBG1 (4) < VDP1 sprites (5) < NBG0 HUD (7).
    vdp2::set_plane_priority(Plane::Rbg0, 2);
    vdp2::set_plane_priority(Plane::Nbg1, 4);
    for reg in 0..8 {
        vdp2::set_sprite_priority(reg, 5);
    }
    vdp2::set_plane_priority(Plane::Nbg0, 7);

    vdp2::clear_bitmap_bank(VramBank::A0, 0);
    vdp2::clear_bitmap_bank(VramBank::A1, 0);
    paint_rbg0_pattern(VramBank::B0);
    paint_nbg1_overlay(VramBank::A1);

    // Draw static HUD bars on NBG0 leaving center viewport transparent.
    vdp2::fill_bitmap_index(VramBank::A0, 0, 0, 320, 24, 1);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 24, 320, 1, 2);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 191, 320, 1, 3);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 192, 320, 32, 1);

    vdp2::set_bgon(vdp2::BGON_NBG0 | vdp2::BGON_NBG1 | vdp2::BGON_RBG0);
    vdp2::set_solid_back_screen(Rgb1555::from_rgb(1, 2, 6));
    vdp2::set_display(true);
}

fn paint_rbg0_pattern(bank: VramBank) {
    for y in 0..256 {
        let ty = y >> 5;
        let ly = y & 31;
        for x in 0..512 {
            let tx = x >> 5;
            let lx = x & 31;
            let checker = ((tx ^ ty) & 1) != 0;
            let border = lx < 2 || ly < 2 || lx >= 30 || ly >= 30;
            let dx = (lx as i32) - 15;
            let dy = (ly as i32) - 15;
            let manhattan = dx.abs() + dy.abs();

            let idx = if border {
                if ((tx + ty) & 3) == 0 { 4 } else { 6 }
            } else if checker {
                if manhattan <= 6 {
                    4
                } else if manhattan <= 10 {
                    3
                } else if ((tx ^ (ty >> 1)) & 1) == 0 {
                    2
                } else {
                    7
                }
            } else if manhattan <= 4 {
                5
            } else if ((lx + ly) & 7) == 0 {
                8
            } else {
                1
            };
            vdp2::put_bitmap_index(bank, x, y, idx);
        }
    }
}

fn paint_nbg1_overlay(bank: VramBank) {
    for y in 0..256 {
        for x in 0..512 {
            let lx = x & 63;
            let ly = y & 63;
            let on_grid = lx == 0 || ly == 0;
            let star_cx = (x & 63) as i32 - 32;
            let star_cy = (y & 63) as i32 - 32;
            let star = (star_cx == 0 && star_cy.abs() <= 4)
                || (star_cy == 0 && star_cx.abs() <= 4);
            let corner_dot = (lx == 16 || lx == 48) && (ly == 16 || ly == 48);

            let idx = if star {
                if (((x >> 6) + (y >> 6)) & 1) == 0 {
                    2
                } else {
                    4
                }
            } else if corner_dot {
                3
            } else if on_grid {
                1
            } else {
                0
            };
            if idx != 0 {
                vdp2::put_bitmap_index(bank, x, y, idx);
            }
        }
    }
}

fn make_emblem_rgb1555() -> Vec<Rgb1555> {
    let size = 32usize;
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let border = x < 2 || y < 2 || x >= size - 2 || y >= size - 2;
            let dx = (x as i32) - 15;
            let dy = (y as i32) - 15;
            let d2 = dx * dx + dy * dy;
            let color = if border {
                Rgb1555::WHITE
            } else if d2 <= 22 {
                Rgb1555::from_rgb(31, 24, 6)
            } else if (56..=120).contains(&d2) {
                Rgb1555::RUST_ORANGE
            } else if ((x >> 2) ^ (y >> 2)) & 1 == 0 {
                Rgb1555::from_rgb(4, 18, 28)
            } else {
                Rgb1555::from_rgb(3, 6, 12)
            };
            pixels.push(color);
        }
    }
    pixels
}

fn make_clut16_palette() -> [Rgb1555; 16] {
    [
        Rgb1555::TRANSPARENT,
        Rgb1555::WHITE,
        Rgb1555::RUST_ORANGE,
        Rgb1555::from_rgb(31, 24, 4),
        Rgb1555::CYAN,
        Rgb1555::from_rgb(28, 8, 28),
        Rgb1555::from_rgb(8, 30, 14),
        Rgb1555::from_rgb(4, 10, 24),
        Rgb1555::from_rgb(20, 6, 4),
        Rgb1555::from_rgb(16, 16, 20),
        Rgb1555::from_rgb(31, 16, 12),
        Rgb1555::from_rgb(10, 22, 31),
        Rgb1555::from_rgb(22, 31, 12),
        Rgb1555::from_rgb(31, 6, 10),
        Rgb1555::from_rgb(6, 12, 16),
        Rgb1555::BLACK,
    ]
}

fn make_clut16_diamond_4bpp() -> [u8; 16 * 16 / 2] {
    let mut out = [0u8; 128];
    for y in 0..16 {
        for x_pair in 0..8 {
            let x0 = x_pair * 2;
            let x1 = x0 + 1;
            let p0 = clut_pixel(x0, y);
            let p1 = clut_pixel(x1, y);
            out[y * 8 + x_pair] = (p0 << 4) | p1;
        }
    }
    out
}

fn clut_pixel(x: usize, y: usize) -> u8 {
    let dx = (x as i32) - 7;
    let dy = (y as i32) - 7;
    let m = dx.abs() + dy.abs();
    if m == 7 {
        1
    } else if m == 6 || m == 5 {
        2
    } else if m == 4 || m == 3 {
        4
    } else if m <= 2 {
        3
    } else if x == 0 || y == 0 || x == 15 || y == 15 {
        5
    } else {
        0
    }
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

#[inline(always)]
fn tri_wave(x: u32) -> i16 {
    let m = (x & 63) as i16;
    if m < 32 { m } else { 63 - m }
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);
    setup_vdp2_layers();

    // Upload VDP1 assets: RGB1555 emblem, 4bpp CLUT16 diamond + palette, Gouraud table.
    let mut vdp1_vram = vdp1::VramAllocator::new();
    let emblem_pixels = make_emblem_rgb1555();
    let emblem_tex = vdp1_vram.upload_rgb1555_texture(32, 32, &emblem_pixels);
    let clut_pal = make_clut16_palette();
    let clut_handle = vdp1_vram.upload_clut16(&clut_pal);
    let clut_bytes = make_clut16_diamond_4bpp();
    let clut_tex = vdp1_vram.upload_4bpp_texture(16, 16, &clut_bytes);
    let gouraud = vdp1_vram.upload_gouraud([
        vdp1::gouraud_entry(26, 20, 12),
        vdp1::gouraud_entry(12, 26, 24),
        vdp1::gouraud_entry(8, 12, 28),
        vdp1::gouraud_entry(28, 10, 18),
    ]);

    let mut cmd_list = vdp1::CmdList::with_capacity(24);

    // Static top title and bottom legend on NBG0.
    dbgio::with_console(|c| {
        c.set_indexed_mode(VramBank::A0, 2, Some(1));
        c.set_cursor(1, 0);
        let _ = write!(c, "YAUL-RS PHASE 4  RBG0+NBG1+VDP1 FX");

        c.set_indexed_mode(VramBank::A0, 5, Some(1));
        c.set_cursor(1, 26);
        let _ = write!(c, "DPAD:PAN LR:ROT AB:ZOOM X:COF Y:MOS");
    });

    let mut frame: u32 = 0;
    let mut auto_motion = true;
    let mut coff_enabled = true;
    let mut mosaic_enabled = false;
    let mut rbg_angle: u8 = 0;
    let mut rbg_zoom_q8: i32 = 256; // 1.0x = 256
    let mut pan_x: i32 = 0;
    let mut pan_y: i32 = 0;
    let mut nbg1_x: i32 = 0;
    let mut nbg1_y: i32 = 0;

    loop {
        let pad = smpc::pad(0);
        if pad.pressed.contains(PadButtons::X) {
            coff_enabled = !coff_enabled;
        }
        if pad.pressed.contains(PadButtons::Y) {
            mosaic_enabled = !mosaic_enabled;
        }
        if pad.pressed.contains(PadButtons::Z) {
            auto_motion = !auto_motion;
        }
        if pad.pressed.contains(PadButtons::START) {
            rbg_angle = 0;
            rbg_zoom_q8 = 256;
            pan_x = 0;
            pan_y = 0;
            nbg1_x = 0;
            nbg1_y = 0;
            auto_motion = true;
            coff_enabled = true;
            mosaic_enabled = false;
        }

        if pad.held.contains(PadButtons::LEFT) {
            pan_x = pan_x.wrapping_sub(3);
        }
        if pad.held.contains(PadButtons::RIGHT) {
            pan_x = pan_x.wrapping_add(3);
        }
        if pad.held.contains(PadButtons::UP) {
            pan_y = pan_y.wrapping_sub(3);
        }
        if pad.held.contains(PadButtons::DOWN) {
            pan_y = pan_y.wrapping_add(3);
        }
        if pad.held.contains(PadButtons::L) {
            rbg_angle = rbg_angle.wrapping_sub(2);
        }
        if pad.held.contains(PadButtons::R) {
            rbg_angle = rbg_angle.wrapping_add(2);
        }
        if pad.held.contains(PadButtons::A) {
            rbg_zoom_q8 = (rbg_zoom_q8 - 4).max(128);
        }
        if pad.held.contains(PadButtons::B) {
            rbg_zoom_q8 = (rbg_zoom_q8 + 4).min(512);
        }

        let effective_zoom_q8 = if auto_motion {
            rbg_angle = rbg_angle.wrapping_add(1);
            pan_x = pan_x.wrapping_add(1);
            nbg1_x = (nbg1_x + 2) & 511;
            nbg1_y = (nbg1_y + 1) & 255;
            let wave = Fix16::sin((frame >> 1) as u8).0; // -65536..65536
            (rbg_zoom_q8 + (wave >> 10)).clamp(128, 512)
        } else {
            rbg_zoom_q8
        };

        // Upload RBG0 hardware rotation parameter table (affine 2D around screen center).
        let inv_scale = Fix16(effective_zoom_q8 << 8);
        let rp = RotationParams::affine_2d(
            160,
            112,
            rbg_angle,
            inv_scale,
            inv_scale,
            Fix16::from_int(pan_x),
            Fix16::from_int(pan_y),
        );
        vdp2::upload_rbg0_rp_table(VramBank::B1, RP_TABLE_OFFSET, &rp);

        // Scroll NBG1 parallax overlay independently.
        vdp2::set_nbg1_scroll(nbg1_x as u16, nbg1_y as u16);

        // Toggle VDP2 Color Offset A tint pulse on RBG0.
        if coff_enabled {
            let r_off = tri_wave(frame) - 12;
            let b_off = 24 - tri_wave(frame.wrapping_add(16));
            vdp2::set_color_offset_rgb(ColorOffsetReg::A, r_off, -6, b_off);
            vdp2::enable_color_offset(Plane::Rbg0, ColorOffsetReg::A);
        } else {
            vdp2::disable_color_offset(Plane::Rbg0);
        }

        // Toggle VDP2 hardware Mosaic on NBG1.
        if mosaic_enabled {
            vdp2::set_mosaic(vdp2::BGON_NBG1, 4, 4);
        } else {
            vdp2::set_mosaic(0, 1, 1);
        }

        // Build VDP1 command list showcasing CLUT16+Mesh, UserClip+Gouraud+HalfTrans, ZoomPoint+Shadow.
        cmd_list.begin_frame(320, 224);

        // 1. Left side: 4bpp CLUT16 diamond drawn with hardware checkerboard Mesh transparency.
        let mesh_x = 58 + (Fix16::sin((frame.wrapping_mul(2)) as u8) * Fix16::from_int(12)).to_int() as i16;
        let mesh_y = 112 + (Fix16::cos((frame.wrapping_mul(3)) as u8) * Fix16::from_int(26)).to_int() as i16;
        cmd_list.push(
            vdp1::CommandTable::distorted_sprite_clut16(
                rotated_quad(mesh_x, mesh_y, 26, (frame.wrapping_mul(3)) as u8),
                clut_tex,
                clut_handle,
                vdp1::Flip::None,
            )
            .with_mesh(true),
        );

        // 2. Center: User Clipping box framing a rotating Gouraud+Half-Transparent polygon
        //    and Half-Transparent emblem sprite cleanly clipped at its edges.
        cmd_list.push(vdp1::CommandTable::user_clip(
            CLIP_X0, CLIP_Y0, CLIP_X1, CLIP_Y1,
        ));
        cmd_list.push(
            vdp1::CommandTable::polygon(
                rotated_quad(160, 112, 58, (frame.wrapping_mul(2)) as u8),
                Rgb1555::from_rgb(28, 12, 24),
            )
            .with_gouraud_half_transparent(gouraud)
            .with_user_clip(UserClipMode::Inside),
        );
        cmd_list.push(
            vdp1::CommandTable::distorted_sprite(
                rotated_quad(160, 112, 34, 0u8.wrapping_sub((frame.wrapping_mul(2)) as u8)),
                emblem_tex,
                vdp1::Flip::None,
            )
            .with_half_transparent()
            .with_user_clip(UserClipMode::Inside),
        );
        cmd_list.push(vdp1::CommandTable::user_clip(0, 0, 319, 223));
        cmd_list.push(vdp1::CommandTable::polyline(
            [
                Int16Vec2::new(CLIP_X0, CLIP_Y0),
                Int16Vec2::new(CLIP_X1, CLIP_Y0),
                Int16Vec2::new(CLIP_X1, CLIP_Y1),
                Int16Vec2::new(CLIP_X0, CLIP_Y1),
            ],
            Rgb1555::WHITE,
        ));

        // 3. Right side: bright VDP1 pad + Hardware Shadow diamond + ZoomPoint::Center pulsing sprite.
        cmd_list.push(vdp1::CommandTable::polygon(
            [
                Int16Vec2::new(230, 84),
                Int16Vec2::new(294, 84),
                Int16Vec2::new(294, 146),
                Int16Vec2::new(230, 146),
            ],
            Rgb1555::from_rgb(12, 20, 26),
        ));
        let pulse = 32 + ((Fix16::sin((frame.wrapping_mul(3)) as u8) * Fix16::from_int(14)).to_int() as i16);
        cmd_list.push(
            vdp1::CommandTable::polygon(
                rotated_quad(266, 120, (pulse as i32) / 2 + 4, (frame.wrapping_mul(2)) as u8),
                Rgb1555::BLACK,
            )
            .with_shadow(),
        );
        cmd_list.push(vdp1::CommandTable::scaled_sprite_zoom(
            Int16Vec2::new(260, 112),
            pulse,
            pulse,
            ZoomPoint::Center,
            emblem_tex,
            vdp1::Flip::None,
        ));

        cmd_list.finish();
        let cmd_count = cmd_list.len();

        // Update NBG0 indexed HUD every 4th frame.
        if (frame & 3) == 0 {
            let irqs = vdp::vblank_count();
            let rtc = smpc::rtc();
            dbgio::with_console(|c| {
                c.set_indexed_mode(VramBank::A0, 4, Some(1));
                c.set_cursor(1, 1);
                let _ = write!(
                    c,
                    "IRQ:{:06} ANG:{:03} ZM:{:03} CMD:{:02}",
                    irqs, rbg_angle, effective_zoom_q8, cmd_count
                );

                c.set_indexed_mode(VramBank::A0, 3, Some(1));
                c.set_cursor(1, 25);
                let _ = write!(
                    c,
                    "N1:{:03},{:03} COF:{} MOS:{} {} {:02}:{:02}:{:02}",
                    nbg1_x,
                    nbg1_y,
                    if coff_enabled { "ON " } else { "OFF" },
                    if mosaic_enabled { "4X" } else { "1X" },
                    if auto_motion { "AUT" } else { "MAN" },
                    rtc.hour,
                    rtc.minute,
                    rtc.second
                );
            });
        }

        vdp::sync(Some(&mut cmd_list));
        frame = frame.wrapping_add(1);
    }
}
