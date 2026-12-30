//! Procedural VDP2 multi-layer star-trench graphics and VDP1 arcade sprite assets.

use alloc::vec::Vec;
use yaul::gamemath::{Fix16, Rgb1555};
use yaul::vdp1::{self, ClutHandle, GouraudHandle, TextureHandle, VramAllocator};
use yaul::vdp2::{
    self, BitmapSize, ColorCount, CramMode, Plane, RotationParams, ScreenOverMode, VramBank,
    VramUsage,
};

pub const RP_TABLE_OFFSET: usize = 0x0000;
pub const BACK_TABLE_OFFSET: usize = 0x1000;

/// Uploaded VDP1 handles for all game sprites and shading tables.
pub struct Sprites {
    pub clut: ClutHandle,
    pub player_center: TextureHandle,
    pub player_left: TextureHandle,
    pub player_right: TextureHandle,
    pub drone: TextureHandle,
    pub fighter: TextureHandle,
    pub cruiser: TextureHandle,
    pub gem: TextureHandle,
    pub boom: [TextureHandle; 3],
    pub gouraud_cyan: GouraudHandle,
    pub gouraud_fire: GouraudHandle,
}

/// Initializes VDP2 with RBG0 cosmic trench, NBG1 parallax stars, and NBG0 arcade HUD.
pub fn setup_vdp2() {
    vdp2::wait_vblank_in();
    vdp2::set_display(false);

    vdp2::set_cram_mode(CramMode::Mode1Rgb555x2048);
    vdp2::cram_clear();

    vdp2::set_vram_usage(
        VramUsage::None,
        VramUsage::None,
        VramUsage::CharOrBitmap,
        VramUsage::None,
    );

    vdp2::set_cycle_pattern(VramBank::A0, 0x44FF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::A1, 0x5555, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B0, 0xFFFF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B1, 0xFFFF, 0xFFFF);

    // Bank 0: NBG0 crisp arcade HUD palette.
    vdp2::cram_write_palette(
        0,
        &[
            Rgb1555::TRANSPARENT,         // 0: transparent playfield window
            Rgb1555::from_rgb(1, 2, 6),   // 1: HUD slate navy
            Rgb1555::RUST_ORANGE,         // 2: orange accent
            Rgb1555::CYAN,                // 3: cyan highlight
            Rgb1555::from_rgb(31, 25, 5), // 4: gold score
            Rgb1555::WHITE,               // 5: crisp white
            Rgb1555::from_rgb(8, 31, 10), // 6: OK green
            Rgb1555::from_rgb(31, 7, 7),  // 7: alert red
        ],
    );

    // Bank 1: NBG1 foreground fast parallax starfield.
    vdp2::cram_write_palette(
        1,
        &[
            Rgb1555::TRANSPARENT,
            Rgb1555::from_rgb(12, 28, 31), // 1: cyan star
            Rgb1555::from_rgb(31, 26, 10), // 2: gold star
            Rgb1555::from_rgb(24, 10, 31), // 3: violet nebula speck
            Rgb1555::WHITE,                // 4: bright spark
        ],
    );

    // Bank 2: RBG0 deep cosmic star-trench palette.
    vdp2::cram_write_palette(
        2,
        &[
            Rgb1555::TRANSPARENT,
            Rgb1555::from_rgb(1, 2, 7),    // 1: deep space void
            Rgb1555::from_rgb(2, 5, 13),   // 2: indigo panel
            Rgb1555::from_rgb(4, 9, 20),   // 3: cobalt trench rail
            Rgb1555::from_rgb(7, 5, 18),   // 4: nebula violet
            Rgb1555::from_rgb(3, 14, 18),  // 5: teal energy vein
            Rgb1555::from_rgb(14, 20, 28), // 6: dim distant star
            Rgb1555::from_rgb(10, 6, 16),  // 7: ridge accent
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
    paint_rbg0_trench(VramBank::B0);
    paint_nbg1_stars(VramBank::A1);

    // Top HUD band (y = 0..17) and bottom HUD band (y = 206..223); center viewport stays open.
    vdp2::fill_bitmap_index(VramBank::A0, 0, 0, 320, 17, 1);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 17, 320, 1, 2);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 206, 320, 1, 3);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 207, 320, 17, 1);

    vdp2::set_bgon(vdp2::BGON_NBG0 | vdp2::BGON_NBG1 | vdp2::BGON_RBG0);
    vdp2::set_solid_back_screen(Rgb1555::from_rgb(1, 2, 5));
    vdp2::set_display(true);
}

fn paint_rbg0_trench(bank: VramBank) {
    for y in 0..256usize {
        let ty = y >> 5;
        let ly = y & 31;
        for x in 0..512usize {
            let tx = x >> 5;
            let lx = x & 31;
            let hash = (x.wrapping_mul(37) ^ y.wrapping_mul(91) ^ (x >> 3).wrapping_mul(17)) & 255;

            let idx = if lx == 0 || ly == 0 {
                if ((tx + ty) & 1) == 0 { 3 } else { 5 }
            } else if lx == 15 && (ly & 3) != 0 && ((tx ^ ty) & 1) == 0 {
                4
            } else if (lx == 1 || lx == 30) && ly >= 10 && ly <= 22 {
                7
            } else if hash == 7 {
                6
            } else if ((tx ^ ty) & 1) != 0 && lx >= 4 && lx <= 27 && ly >= 4 && ly <= 27 {
                2
            } else {
                1
            };
            vdp2::put_bitmap_index(bank, x, y, idx);
        }
    }
}

fn paint_nbg1_stars(bank: VramBank) {
    let mut seed: u32 = 0xCAFE_BABE;
    for _ in 0..140 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let sx = (seed as usize) & 511;
        let sy = ((seed >> 9) as usize) & 255;
        let kind = ((seed >> 18) & 7) as u8;
        let col = match kind {
            0..=2 => 1,
            3..=4 => 4,
            5 => 2,
            _ => 3,
        };
        vdp2::put_bitmap_index(bank, sx, sy, col);
        if kind == 4 && sx + 1 < 512 && sy + 1 < 256 {
            vdp2::put_bitmap_index(bank, sx + 1, sy, 1);
            vdp2::put_bitmap_index(bank, sx, sy + 1, 1);
        }
    }
}

fn pack_4bpp_16x16(pixel: impl Fn(usize, usize) -> u8) -> [u8; 128] {
    let mut out = [0u8; 128];
    for y in 0..16 {
        for xp in 0..8 {
            let p0 = pixel(xp * 2, y) & 0x0F;
            let p1 = pixel(xp * 2 + 1, y) & 0x0F;
            out[y * 8 + xp] = (p0 << 4) | p1;
        }
    }
    out
}

fn arcade_palette() -> [Rgb1555; 16] {
    [
        Rgb1555::TRANSPARENT,          // 0
        Rgb1555::WHITE,                // 1
        Rgb1555::from_rgb(8, 28, 31),  // 2: cyan
        Rgb1555::from_rgb(6, 16, 30),  // 3: sky blue
        Rgb1555::from_rgb(3, 7, 18),   // 4: deep cobalt
        Rgb1555::from_rgb(14, 15, 19), // 5: gunmetal
        Rgb1555::from_rgb(7, 8, 11),   // 6: dark slate
        Rgb1555::RUST_ORANGE,          // 7: rust orange
        Rgb1555::from_rgb(31, 26, 6),  // 8: gold
        Rgb1555::from_rgb(31, 6, 6),   // 9: bright red
        Rgb1555::from_rgb(20, 3, 6),   // 10: crimson
        Rgb1555::from_rgb(8, 30, 12),  // 11: emerald
        Rgb1555::from_rgb(4, 16, 8),   // 12: dark green
        Rgb1555::from_rgb(22, 8, 30),  // 13: violet
        Rgb1555::from_rgb(31, 10, 28), // 14: magenta
        Rgb1555::BLACK,                // 15: black
    ]
}

fn player_pixel(x: usize, y: usize, bank: i32) -> u8 {
    // Symmetric delta fighter narrowed when banking left/right.
    let cx = 7i32;
    let dx_raw = (x as i32) - cx;
    let dx = (dx_raw.abs() * if bank != 0 { 12 } else { 10 }) / 10;
    let yi = y as i32;

    if yi < 1 || yi > 14 {
        return 0;
    }
    if yi == 1 && dx == 0 {
        return 1;
    }
    if (2..=4).contains(&yi) && dx <= 1 {
        return if dx == 0 { 1 } else { 2 };
    }
    if (5..=8).contains(&yi) && dx <= 2 {
        return if dx == 0 { 7 } else if dx == 1 { 8 } else { 2 };
    }
    if (9..=11).contains(&yi) {
        let wing_w = (yi - 5).min(6);
        if dx <= wing_w {
            return if dx <= 1 {
                1
            } else if dx == wing_w {
                if bank < 0 && dx_raw < 0 { 1 } else { 3 }
            } else if dx == wing_w - 1 {
                9
            } else {
                5
            };
        }
    }
    if yi == 12 && dx <= 6 {
        return if dx <= 2 { 5 } else if dx == 5 { 9 } else { 3 };
    }
    if yi == 13 && (dx == 2 || dx == 3) {
        return 7;
    }
    if yi == 14 && dx == 2 {
        return 8;
    }
    0
}

fn drone_pixel(x: usize, y: usize) -> u8 {
    let dx = ((x as i32) - 7).abs();
    let yi = y as i32;
    if yi < 2 || yi > 13 {
        return 0;
    }
    let span = if yi < 8 { yi } else { 14 - yi };
    if dx > span {
        return 0;
    }
    if (6..=9).contains(&yi) && dx <= 1 {
        8
    } else if dx == span {
        9
    } else if yi <= 4 {
        1
    } else {
        10
    }
}

fn fighter_pixel(x: usize, y: usize) -> u8 {
    let dx = ((x as i32) - 7).abs();
    let yi = y as i32;
    if yi < 1 || yi > 14 {
        return 0;
    }
    if yi >= 10 && dx == 0 {
        return 14;
    }
    if (3..=11).contains(&yi) && dx <= 2 {
        return if dx == 0 { 11 } else { 12 };
    }
    if (4..=9).contains(&yi) && (3..=6).contains(&dx) {
        return if dx == 6 { 13 } else if yi == 6 { 1 } else { 11 };
    }
    if yi == 12 && dx <= 4 && dx >= 2 {
        return 13;
    }
    0
}

fn boom_pixel(x: usize, y: usize, frame: u8) -> u8 {
    let dx = (x as i32) - 7;
    let dy = (y as i32) - 7;
    let d2 = dx * dx + dy * dy;
    match frame {
        0 => {
            if d2 <= 10 {
                1
            } else if d2 <= 22 {
                8
            } else if d2 <= 30 && ((x ^ y) & 1) == 0 {
                7
            } else {
                0
            }
        }
        1 => {
            if d2 <= 12 {
                8
            } else if d2 <= 32 {
                7
            } else if d2 <= 46 && ((x + y) & 1) == 0 {
                9
            } else {
                0
            }
        }
        _ => {
            let spark = ((x.wrapping_mul(13) ^ y.wrapping_mul(29)) & 3) == 0;
            if d2 >= 18 && d2 <= 54 && spark {
                if d2 <= 32 { 8 } else { 9 }
            } else if d2 >= 12 && d2 <= 34 && ((x ^ y) & 3) == 1 {
                7
            } else {
                0
            }
        }
    }
}

fn make_cruiser_rgb1555() -> Vec<Rgb1555> {
    let mut out = Vec::with_capacity(32 * 32);
    for y in 0..32i32 {
        for x in 0..32i32 {
            let dx = (x - 15).abs();
            let hull = (y >= 4 && y <= 26 && dx <= (14 - (y - 16).abs() / 2))
                || (y >= 26 && y <= 30 && (dx == 5 || dx == 6 || dx == 10 || dx == 11));
            let col = if !hull {
                Rgb1555::TRANSPARENT
            } else if dx <= 2 && (12..=17).contains(&y) {
                if dx == 0 && (14..=15).contains(&y) {
                    Rgb1555::WHITE
                } else {
                    Rgb1555::from_rgb(31, 10, 26)
                }
            } else if y >= 27 && (dx == 5 || dx == 6 || dx == 10 || dx == 11) {
                Rgb1555::RUST_ORANGE
            } else if dx >= 10 && (10..=22).contains(&y) {
                Rgb1555::from_rgb(24, 6, 8)
            } else if dx == 0 || y == 10 || y == 20 {
                Rgb1555::from_rgb(20, 22, 26)
            } else if ((x + y) & 3) == 0 {
                Rgb1555::from_rgb(8, 10, 15)
            } else {
                Rgb1555::from_rgb(12, 13, 18)
            };
            out.push(col);
        }
    }
    out
}

fn make_gem_rgb1555() -> Vec<Rgb1555> {
    let mut out = Vec::with_capacity(16 * 16);
    for y in 0..16i32 {
        for x in 0..16i32 {
            let m = (x - 7).abs() + (y - 7).abs();
            let col = if m > 6 {
                Rgb1555::TRANSPARENT
            } else if m <= 1 {
                Rgb1555::WHITE
            } else if m <= 3 {
                Rgb1555::from_rgb(31, 27, 6)
            } else if m <= 5 {
                Rgb1555::CYAN
            } else {
                Rgb1555::from_rgb(31, 14, 4)
            };
            out.push(col);
        }
    }
    out
}

/// Uploads all procedural sprites, CLUT16 palette, and Gouraud shading tables into VDP1 VRAM.
pub fn upload_sprites(vram: &mut VramAllocator) -> Sprites {
    let pal = arcade_palette();
    let clut = vram.upload_clut16(&pal);

    let p_c = pack_4bpp_16x16(|x, y| player_pixel(x, y, 0));
    let p_l = pack_4bpp_16x16(|x, y| player_pixel(x, y, -1));
    let p_r = pack_4bpp_16x16(|x, y| player_pixel(x, y, 1));
    let drn = pack_4bpp_16x16(drone_pixel);
    let ftr = pack_4bpp_16x16(fighter_pixel);
    let bm0 = pack_4bpp_16x16(|x, y| boom_pixel(x, y, 0));
    let bm1 = pack_4bpp_16x16(|x, y| boom_pixel(x, y, 1));
    let bm2 = pack_4bpp_16x16(|x, y| boom_pixel(x, y, 2));

    let cruiser_px = make_cruiser_rgb1555();
    let gem_px = make_gem_rgb1555();

    Sprites {
        clut,
        player_center: vram.upload_4bpp_texture(16, 16, &p_c),
        player_left: vram.upload_4bpp_texture(16, 16, &p_l),
        player_right: vram.upload_4bpp_texture(16, 16, &p_r),
        drone: vram.upload_4bpp_texture(16, 16, &drn),
        fighter: vram.upload_4bpp_texture(16, 16, &ftr),
        cruiser: vram.upload_rgb1555_texture(32, 32, &cruiser_px),
        gem: vram.upload_rgb1555_texture(16, 16, &gem_px),
        boom: [
            vram.upload_4bpp_texture(16, 16, &bm0),
            vram.upload_4bpp_texture(16, 16, &bm1),
            vram.upload_4bpp_texture(16, 16, &bm2),
        ],
        gouraud_cyan: vram.upload_gouraud([
            vdp1::gouraud_entry(16, 30, 31),
            vdp1::gouraud_entry(16, 30, 31),
            vdp1::gouraud_entry(4, 16, 26),
            vdp1::gouraud_entry(4, 16, 26),
        ]),
        gouraud_fire: vram.upload_gouraud([
            vdp1::gouraud_entry(31, 28, 12),
            vdp1::gouraud_entry(31, 18, 6),
            vdp1::gouraud_entry(24, 6, 4),
            vdp1::gouraud_entry(24, 6, 4),
        ]),
    }
}
