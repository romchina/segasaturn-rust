#![no_std]
//! Pure-Rust `#![no_std]` Sega Saturn SDK modeled after `yaul-org/libyaul`.

extern crate alloc;

pub mod bios;
pub mod bup;
pub mod cd;
pub mod cpu;
pub mod cs0;
pub mod dbgio;
pub(crate) mod dbgio_vdp1;
pub mod fs;
pub mod game;
pub mod gamemath;
pub mod mm;
pub mod scsp;
pub mod scu;
pub mod smpc;
pub mod vdp;
pub mod vdp1;
pub mod vdp2;
pub mod video;

pub mod prelude {
    pub use crate::gamemath::{Fix16, Int16Vec2, Rgb1555, Vec2, Vec3};
    pub use crate::smpc::pad::PadButtons;
    pub use crate::vdp2::Resolution;
}

/// Initializes core Sega Saturn hardware subsystems and enables SH-2 interrupts.
pub fn init(resolution: vdp2::Resolution) {
    cpu::intc::mask_set(15);
    mm::init();
    scu::dma::init();
    scu::ic::mask_set(scu::ic::Mask::ALL);
    cpu::frt::init(cpu::frt::ClockDiv::Div32);

    vdp2::init(resolution);
    vdp1::init_env(
        resolution.width() as u16,
        resolution.height() as u16,
        gamemath::Rgb1555::TRANSPARENT,
    );
    vdp::init();
    smpc::init();

    // Unmask all SH-2 interrupt levels once SCU handlers are installed.
    cpu::intc::mask_set(0);
}

/// Fallback trap symbol referenced by `rustc_codegen_gcc` when lowering panic-on-abort traps on SH-2.
#[unsafe(no_mangle)]
pub extern "C" fn abort() -> ! {
    cpu::intc::mask_set(15);
    vdp2::set_solid_back_screen(gamemath::Rgb1555::RED);
    loop {}
}
