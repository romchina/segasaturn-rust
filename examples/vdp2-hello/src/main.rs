#![no_std]
#![no_main]

use core::fmt::Write;
use core::panic::PanicInfo;
use yaul::prelude::*;
use yaul::{dbgio, vdp, vdp2};

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    vdp2::set_solid_back_screen(Rgb1555::RED);
    loop {}
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);

    let panel_bg = Rgb1555::from_rgb(2, 4, 9);
    vdp2::fill_rect(12, 24, 296, 44, panel_bg);
    vdp2::draw_rect_border(12, 24, 296, 44, 2, Rgb1555::RUST_ORANGE);
    dbgio::draw_str_px(24, 38, "YAUL-RS HELLO", Rgb1555::RUST_ORANGE, None, 2);

    loop {
        vdp::sync(None);
        let frame = vdp::vblank_count();

        for y in 0..224 {
            let b = 4 + (((y as u32 + frame) & 31) >> 1) as u8;
            vdp2::set_back_line(y, Rgb1555::from_rgb(2, 4, b));
        }

        dbgio::with_console(|c| {
            c.set_cursor(10, 14);
            c.set_color(Rgb1555::CYAN, Some(panel_bg));
            let _ = write!(c, "VBLANK IRQ: {:06}", frame);
        });
    }
}
