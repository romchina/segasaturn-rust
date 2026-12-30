#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use core::alloc::Layout;
use core::fmt::Write;
use core::panic::PanicInfo;
use core::ptr::read_volatile;
use yaul::cd::{self, SectorLength};
use yaul::cpu::{cache, dmac, exceptions, intc, sci, ubc, wdt};
use yaul::cs0::{arp, dram_cart, usb_cart};
use yaul::dbgio::serial::SerialConsole;
use yaul::dbgio::vdp1_font::Vdp1Font;
use yaul::fs::cdfs;
use yaul::fs::romdisk::{Romdisk, RomdiskBuilder};
use yaul::gamemath::vec::cross_z;
use yaul::gamemath::{Mat43, MatrixStack, Quat};
use yaul::mm;
use yaul::prelude::*;
use yaul::scu::dma::DmaIndirectEntry;
use yaul::scu::dma_queue;
use yaul::smpc::peripheral::{self, Peripheral, PortTopology};
use yaul::vdp1::{ClutHandle, CommandTable, Flip, GouraudHandle, SpriteColorMode, TextureHandle, ZoomPoint};
use yaul::vdp2::cell::{self, CellConfig, CharSize, PlaneSize, PndSize, PndWord1Config};
use yaul::vdp2::effects::{
    self, CoeffDataSize, CoeffMode, ColorCalcMode, LineScrollConfig, LineScrollInterval,
    WindowArea, WindowId, WindowLogic, WindowTarget,
};
use yaul::vdp2::{BitmapSize, ColorCount, CramMode, Plane, ScreenOverMode, VramBank, VramUsage};
use yaul::{bios, dbgio, smpc, vdp, vdp1, vdp2};

const SCREEN_W: usize = 320;
const SCREEN_H: usize = 224;
const HORIZON_Y: i32 = 112;
const VDP1_MAX_CMDS: usize = 512;

// ---------------------------------------------------------------------------
// Collision-free VDP2 512 KiB VRAM layout:
//   Bank A0 (0x25E0_0000): RBG0 8bpp 512x256 Mode 7 ground bitmap (128 KiB)
//   Bank A1 (0x25E2_0000): 0x0400..0x0800 RBG0 32-bit perspective Coeff Table
//   Bank B0 (0x25E4_0000): 0x0000 NBG1 4bpp cells | 0x2000 NBG1 1-word PND (page 33)
//                          0x8000 NBG1 Line Scroll | 0x9000 Back Screen | 0x9400 LNCL
//   Bank B1 (0x25E6_0000): 0x0000 NBG2 4bpp cells | 0x2000 NBG2 1-word PND (page 49)
//                          0x8000 RBG0 RP Table A | 0xA000..0xA200 DMA Queue scratch
// ---------------------------------------------------------------------------
const RBG0_COEFF_OFF: usize = 0x0400;
const RBG0_RP_OFF: usize = 0x8000;

const NBG1_CELL_OFF: usize = 0x0000;
const NBG1_PND_OFF: usize = 0x2000;
const NBG1_PND_PAGE: u8 = 33; // (0x40000 + 0x2000) / 0x2000
const NBG1_SUPP_CHAR: u8 = 0x08; // (0x40000 / 32) >> 10
const NBG1_LS_OFF: usize = 0x8000;
const BACK_TABLE_OFF: usize = 0x9000;
const LNCL_TABLE_OFF: usize = 0x9400;

const NBG2_CELL_OFF: usize = 0x0000;
const NBG2_PND_OFF: usize = 0x2000;
const NBG2_PND_PAGE: u8 = 49; // (0x60000 + 0x2000) / 0x2000
const NBG2_SUPP_CHAR: u8 = 0x0C; // (0x60000 / 32) >> 10

const DMAQ_DIRECT_OFF: usize = 0xA000;
const DMAQ_INDIRECT_OFF: usize = 0xA100;

const W0_X0: u16 = 20;
const W0_Y0: u16 = 62;
const W0_X1: u16 = 300;
const W0_Y1: u16 = 134;

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    vdp2::init(Resolution::Res320x224);
    vdp2::set_solid_back_screen(Rgb1555::RED);
    dbgio::with_console(|c| {
        c.clear();
        c.set_cursor(0, 2);
        c.set_color(Rgb1555::WHITE, Some(Rgb1555::RED));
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

    fn clear(&mut self) {
        self.len = 0;
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Write for LineBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            if self.len >= N {
                break;
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

fn draw_text_compact(
    font: &Vdp1Font,
    list: &mut vdp1::CmdList,
    x: i16,
    y: i16,
    s: &str,
    clut: ClutHandle,
) {
    let mut cx = x;
    let mut single = [0u8; 1];
    for b in s.bytes() {
        if b == b' ' {
            cx = cx.saturating_add(8);
            continue;
        }
        if list.len() + 8 >= VDP1_MAX_CMDS {
            break;
        }
        single[0] = b;
        if let Ok(ch) = core::str::from_utf8(&single) {
            font.draw_str_clut(list, cx, y, ch, clut);
        }
        cx = cx.saturating_add(8);
    }
}

#[derive(Copy, Clone)]
struct TestSummary {
    math_ok: bool,
    sqrt9: i32,
    mm_rom_ok: bool,
    lw_ok: bool,
    rom_ok: bool,
    dmaq_ok: bool,
    dmaq_done: u32,
    dmac_ok: bool,
    cpu_ok: bool,
    wdt_delta: u8,
    sci_brr: u8,
    cd_ok: bool,
    cd_tag: &'static str,
    cd_mask: u8,
    cd_tracks: u8,
    cd_subq_ok: bool,
    io_ok: bool,
    io_cases: u8,
    cart_tag: &'static str,
    usb_flags: u8,
    arp_present: bool,
    vdp_ok: bool,
}

impl TestSummary {
    fn pass_count(&self) -> u8 {
        (self.math_ok as u8)
            + (self.mm_rom_ok as u8)
            + (self.dmaq_ok as u8)
            + (self.cpu_ok as u8)
            + (self.cd_ok as u8)
            + (self.io_ok as u8)
            + (self.vdp_ok as u8)
    }
}

fn run_math_test() -> (bool, i32) {
    let s = Fix16::from_int(9).sqrt();
    let sqrt_ok = (s.0 - Fix16::from_int(3).0).abs() <= 4;

    let ang = Fix16::atan2(Fix16::ONE, Fix16::ONE);
    let quarter_pi = Fix16::PI.0 >> 2;
    let atan_ok = (ang.0 - quarter_pi).abs() <= 256;

    let q = Quat::from_axis_angle(Vec3::from_ints(0, 1, 0), Fix16::HALF_PI);
    let mut stack = MatrixStack::<4>::new();
    stack.push();
    stack.multiply(q.to_mat43());
    let rotated = stack.transform_point(Vec3::from_ints(1, 0, 0));
    let popped = stack.pop();
    let rot_ok = popped
        && rotated.x.0.abs() <= 1024
        && rotated.y.0.abs() <= 1024
        && (rotated.z.0 + Fix16::ONE.0).abs() <= 1024;

    (sqrt_ok && atan_ok && rot_ok, s.to_int())
}

fn run_mm_rom_test() -> (bool, bool, bool) {
    mm::lwram::init();
    let lw_ok = match Layout::from_size_align(256, 8) {
        Ok(layout) => {
            let ptr = mm::lwram::alloc(layout);
            if ptr.is_null() {
                false
            } else {
                let mut match_ok = true;
                for i in 0..256usize {
                    unsafe {
                        ptr.add(i).write_volatile(0xA5u8 ^ (i as u8));
                    }
                }
                for i in 0..256usize {
                    let v = unsafe { ptr.add(i).read_volatile() };
                    if v != (0xA5u8 ^ (i as u8)) {
                        match_ok = false;
                        break;
                    }
                }
                let used_during = mm::lwram::stats().used;
                unsafe { mm::lwram::dealloc(ptr, layout) };
                let used_after = mm::lwram::stats().used;
                match_ok && used_during >= 256 && used_after == 0
            }
        }
        Err(_) => false,
    };

    const PAYLOAD: &[u8] = b"SATURN ROMDISK OK!";
    let mut builder = RomdiskBuilder::new("YAULPAR");
    let rom_ok = if builder.add_file("HELLO.TXT", PAYLOAD).is_ok() {
        let image = builder.build();
        match Romdisk::mount(&image) {
            Ok(rd) => matches!(rd.read_file("HELLO.TXT"), Ok(bytes) if bytes == PAYLOAD),
            Err(_) => false,
        }
    } else {
        false
    };

    (lw_ok && rom_ok, lw_ok, rom_ok)
}

fn run_dmaq_and_dmac_test() -> (bool, u32, bool) {
    dma_queue::init();

    let mut src_direct = [0u32; 16];
    let mut src_indirect = [0u32; 16];
    for i in 0..16usize {
        src_direct[i] = 0x1122_3300u32.wrapping_add(i as u32);
        src_indirect[i] = 0xAABB_CC00u32.wrapping_add((i as u32) * 3);
    }

    let dst_direct = VramBank::B1.base_addr() + DMAQ_DIRECT_OFF;
    let dst_indirect = VramBank::B1.base_addr() + DMAQ_INDIRECT_OFF;
    let table = [DmaIndirectEntry::new(
        dst_indirect as u32,
        src_indirect.as_ptr() as u32,
        64,
    )
    .end()];

    let q0 = dma_queue::enqueue_direct(dst_direct, src_direct.as_ptr() as usize, 64);
    let q1 = dma_queue::enqueue_indirect(&table);
    dma_queue::flush();
    dma_queue::wait();

    let mut direct_ok = q0;
    let mut indirect_ok = q1;
    for i in 0..16usize {
        let rd_d = unsafe { read_volatile((dst_direct + i * 4) as *const u32) };
        let rd_i = unsafe { read_volatile((dst_indirect + i * 4) as *const u32) };
        if rd_d != src_direct[i] {
            direct_ok = false;
        }
        if rd_i != src_indirect[i] {
            indirect_ok = false;
        }
    }
    let done = dma_queue::completed_count();

    // Test SH-2 CPU-DMAC (both blocking transfer_u32 and start_async + wait).
    let mut dmac_src = [0u32; 16];
    let mut dmac_dst = [0u32; 16];
    let mut dmac_dst2 = [0u32; 16];
    for i in 0..16usize {
        dmac_src[i] = 0x55AA_0000u32 ^ ((i as u32) * 0x0101);
    }
    unsafe {
        dmac::transfer_u32(
            dmac::Channel::Ch0,
            dmac_dst.as_mut_ptr(),
            dmac_src.as_ptr(),
            16,
        );
        let cfg = dmac::TransferConfig::mem_to_mem_u32(dmac_dst2.as_mut_ptr(), dmac_src.as_ptr(), 16);
        dmac::start_async(dmac::Channel::Ch0, &cfg);
        dmac::wait(dmac::Channel::Ch0);
    }
    cache::purge_area(dmac_dst.as_ptr() as usize, 64);
    cache::purge_area(dmac_dst2.as_ptr() as usize, 64);
    let mut dmac_ok = true;
    for i in 0..16usize {
        let a = unsafe { read_volatile(cache::uncached_addr(dmac_dst.as_ptr().add(i) as usize) as *const u32) };
        let b = unsafe { read_volatile(cache::uncached_addr(dmac_dst2.as_ptr().add(i) as usize) as *const u32) };
        if a != dmac_src[i] || b != dmac_src[i] {
            dmac_ok = false;
            break;
        }
    }

    (direct_ok && indirect_ok && done >= 2 && dmac_ok, done, dmac_ok)
}

fn run_cpu_test() -> (bool, u8, u8) {
    exceptions::install_defaults();
    ubc::disable_all();

    let (_cks, brr) = sci::brr_for_baud(38_400, bios::clock_speed_get());
    let mut serial = SerialConsole::new();
    serial.init(38_400);

    wdt::init_interval(wdt::WdtClock::Div256);
    let c0 = wdt::counter_get();
    wdt::start();
    let mut c1 = c0;
    for i in 0..40_000u32 {
        intc::nop();
        if (i & 255) == 255 {
            c1 = wdt::counter_get();
            if c1 != c0 {
                break;
            }
        }
    }
    wdt::stop();
    let delta = c1.wrapping_sub(c0);
    (delta > 0, delta, brr)
}

fn run_cd_ext_test() -> (bool, &'static str, u8, u8, bool) {
    if cd::init().is_err() {
        return (false, "EI", 0, 0, false);
    }

    let mut mask = 0u8;

    let (toc_ok, tracks) = match cd::toc_read() {
        Ok(toc) => {
            let count = toc.last_track.saturating_sub(toc.first_track).saturating_add(1);
            (toc.first_track >= 1 && toc.last_track >= toc.first_track, count)
        }
        Err(_) => (false, 0),
    };
    if toc_ok {
        mask |= 0x01;
    }

    let sess_ok = cd::session_info_get(1).is_ok();
    if sess_ok {
        mask |= 0x02;
    }
    let subq_ok = cd::subcode_q_get().is_ok();

    let entry = match cdfs::find("ABS.TXT") {
        Ok(e) => {
            mask |= 0x04;
            e
        }
        Err(_) => {
            return (false, "EF", mask, tracks, subq_ok);
        }
    };

    // 1. Non-blocking async sector read of ABS.TXT.
    let mut async_buf = vec![0u8; cd::SECTOR_SIZE];
    let mut async_ok = false;
    if let Ok(mut st) = cd::read_sectors_async_start(entry.starting_fad, 1) {
        let mut polls = 0u32;
        while st.active && polls < 0x0040_0000 {
            match cd::read_sectors_async_poll(&mut st, &mut async_buf) {
                Ok(n) if n > 0 => {
                    async_ok = true;
                    break;
                }
                Ok(_) => polls += 1,
                Err(_) => break,
            }
        }
    }
    if async_ok {
        mask |= 0x08;
    }

    // 2. SH-2 CPU-DMAC fixed-source transfer from CD-Block DTR.
    let mut dmac_words = vec![0u32; 16];
    let mut play_ok = false;
    let mut dmac_ok = false;
    let mut cmp_ok = false;
    if cd::sector_length_set(SectorLength::Bytes2048).is_ok()
        && cd::selector_reset(0, 0).is_ok()
        && cd::cd_dev_connection_set(0).is_ok()
        && cd::disk_play(0, entry.starting_fad, 1).is_ok()
    {
        let mut polls = 0u32;
        while cd::sector_number_get(0) == 0 && polls < 0x0040_0000 {
            polls += 1;
        }
        if cd::sector_number_get(0) > 0 {
            play_ok = true;
            if cd::transfer_data_dmac(0, 0, &mut dmac_words).is_ok() {
                dmac_ok = true;
                mask |= 0x10;
                cmp_ok = true;
                for i in 0..8usize {
                    let word = unsafe {
                        read_volatile(
                            cache::uncached_addr(dmac_words.as_ptr().add(i) as usize) as *const u32,
                        )
                    };
                    let bytes = word.to_be_bytes();
                    if bytes != async_buf[i * 4..i * 4 + 4] {
                        cmp_ok = false;
                        break;
                    }
                }
                if cmp_ok {
                    mask |= 0x20;
                }
            }
        }
    }

    let first_ascii = (0x20..=0x7E).contains(&async_buf[0]);
    if first_ascii {
        mask |= 0x40;
    }
    let tag = if !toc_ok {
        "ET"
    } else if !sess_ok {
        "ES"
    } else if !async_ok {
        "EA"
    } else if !first_ascii {
        "EC"
    } else if !play_ok {
        "EP"
    } else if !dmac_ok {
        "ED"
    } else if !cmp_ok {
        "EM"
    } else {
        "OK"
    };
    (tag == "OK", tag, mask, tracks, subq_ok)
}

fn run_io_cs0_test() -> (bool, u8, &'static str, u8, bool) {
    let mut cases = 0u8;

    // 1. Digital pad with START pressed (b0 bit 3 active-low = 0xF7).
    let (p_dig, _) = peripheral::decode_port_info(&[0xF1, 0x02, 0xF7, 0xFF]);
    if matches!(p_dig.topology, PortTopology::Direct)
        && matches!(p_dig.devices[0], Peripheral::Digital(b) if b.contains(PadButtons::START))
    {
        cases += 1;
    }

    // 2. 3D Analog control pad.
    let (p_ana, _) = peripheral::decode_port_info(&[0xF1, 0x16, 0xFF, 0xFF, 0x80, 0x40, 0x20, 0x10]);
    if matches!(
        p_ana.devices[0],
        Peripheral::Analog(a) if a.axis_x == 0x80 && a.axis_y == 0x40 && a.trigger_r == 0x20 && a.trigger_l == 0x10
    ) {
        cases += 1;
    }

    // 3. Shuttle Mouse (left button + dx=+5, dy=-4 via sign bit 0x20).
    let (p_mou, _) = peripheral::decode_port_info(&[0xF1, 0xE3, 0x21, 0x05, 0xFC]);
    if matches!(
        p_mou.devices[0],
        Peripheral::Mouse(m) if m.left() && m.dx == 5 && m.dy == -4
    ) {
        cases += 1;
    }

    // 4. Saturn Keyboard ('a' make code 0x1C with pressed flag 0x08).
    let (p_kbd, _) = peripheral::decode_port_info(&[0xF1, 0x34, 0xFF, 0xFF, 0x08, 0x1C]);
    if matches!(
        p_kbd.devices[0],
        Peripheral::Keyboard(k) if k.is_pressed() && k.to_ascii() == Some('a')
    ) {
        cases += 1;
    }

    // 5. 6-port Multitap (2 digital + 2 empty + mouse + keyboard).
    let mtap_pkt = [
        0x16,
        0x02, 0xFF, 0xFF,
        0x02, 0xFE, 0xFF,
        0xF0,
        0xF0,
        0xE3, 0x01, 0x02, 0x03,
        0x34, 0xFF, 0xFF, 0x08, 0x1C,
    ];
    let (p_mt, _) = peripheral::decode_port_info(&mtap_pkt);
    if p_mt.topology == PortTopology::Multitap(6)
        && p_mt.count == 6
        && matches!(p_mt.devices[0], Peripheral::Digital(_))
        && matches!(p_mt.devices[1], Peripheral::Digital(b) if b.contains(PadButtons::B))
        && matches!(p_mt.devices[2], Peripheral::None)
        && matches!(p_mt.devices[4], Peripheral::Mouse(m) if m.dx == 2 && m.dy == 3)
        && matches!(p_mt.devices[5], Peripheral::Keyboard(k) if k.to_ascii() == Some('a'))
    {
        cases += 1;
    }

    // Read live port 0 & probe CS0 cartridge interfaces safely (absent cart is non-fatal).
    let _live_p0 = smpc::port(0);
    let cart_tag = match dram_cart::init() {
        dram_cart::DramCartKind::None => "NO",
        dram_cart::DramCartKind::Ram1Mb => "1M",
        dram_cart::DramCartKind::Ram4Mb => "4M",
    };
    let usb_flags = usb_cart::flags();
    let arp_present = arp::is_present();

    (cases == 5, cases, cart_tag, usb_flags, arp_present)
}

// ---------------------------------------------------------------------------
// VDP2 Scene Setup (Mode 7 RBG0 + NBG1 Cell/LS/W0 + NBG2 Cell/CC + Back/LNCL)
// ---------------------------------------------------------------------------

fn paint_rbg0_mode7_ground() {
    let base = VramBank::A0.base_addr();
    for y in 0..256usize {
        let row = base + y * 512;
        let ty = y >> 4;
        let gy = y & 15;
        for px in (0..512usize).step_by(2) {
            let mut pair = [0u8; 2];
            for k in 0..2usize {
                let x = px + k;
                let tx = x >> 4;
                let gx = x & 15;
                let road = (224..288).contains(&x);
                let stripe = (252..260).contains(&x) && ((y >> 4) & 1) == 0;
                let curb = ((216..224).contains(&x) || (288..296).contains(&x)) && ((ty & 1) == 0);
                pair[k] = if stripe {
                    5 // glowing amber center dashes
                } else if curb {
                    4 // coral road curb
                } else if road {
                    if gy == 0 { 6 } else { 7 } // dark slate tarmac + subtle seam
                } else if gx == 0 || gy == 0 {
                    3 // electric cyan synthwave grid line
                } else if ((tx ^ ty) & 1) == 0 {
                    1 // deep cobalt tile
                } else {
                    2 // rich indigo tile
                };
            }
            let val = ((pair[0] as u16) << 8) | (pair[1] as u16);
            unsafe { core::ptr::write_volatile((row + px) as *mut u16, val) };
        }
    }
}

fn setup_nbg1_ribbon() {
    // 4bpp 8x8 cells (32 bytes per cell) in B0 + 0x0000:
    //   0: transparent
    //   1: mountain peak fill (dark plum)
    //   2: mountain slope left edge (glowing magenta)
    //   3: mountain slope right edge (glowing cyan)
    //   4: horizontal horizon neon stripe
    //   5: solid base grid band
    let mut cells = [0u8; 32 * 6];
    for r in 0..8usize {
        for c in 0..4usize {
            let x0 = c * 2;
            let x1 = x0 + 1;
            // Cell 1: solid indigo fill with faint horizontal line.
            let p1 = if r == 7 { 0x33 } else { 0x11 };
            cells[32 + r * 4 + c] = p1;

            // Cell 2: upward-right mountain ramp.
            let th = 7 - r;
            let l2 = if x0 == th { 2 } else if x0 > th { 1 } else { 0 };
            let r2 = if x1 == th { 2 } else if x1 > th { 1 } else { 0 };
            cells[64 + r * 4 + c] = (l2 << 4) | r2;

            // Cell 3: downward-right mountain ramp.
            let l3 = if x0 == r { 4 } else if x0 < r { 1 } else { 0 };
            let r3 = if x1 == r { 4 } else if x1 < r { 1 } else { 0 };
            cells[96 + r * 4 + c] = (l3 << 4) | r3;

            // Cell 4: glowing horizon grid bars.
            let p4 = if r == 2 || r == 5 { 0x55 } else { 0x00 };
            cells[128 + r * 4 + c] = p4;

            // Cell 5: checkered synth ribbon.
            let hi = if ((x0 + r) & 2) == 0 { 3 } else { 1 };
            let lo = if ((x1 + r) & 2) == 0 { 3 } else { 1 };
            cells[160 + r * 4 + c] = (hi << 4) | lo;
        }
    }
    cell::upload_cells_4bpp(VramBank::B0.base_addr() + NBG1_CELL_OFF, &cells);

    // Clear 64x64 1-word pattern name page at B0 + 0x2000 (page 33).
    let pnd_base = VramBank::B0.base_addr() + NBG1_PND_OFF;
    for row in 0..64usize {
        for col in 0..64usize {
            let tile = if row == 10 {
                // Mountain crest peaks repeating every 8 tiles.
                match col & 7 {
                    1 | 4 => 2,
                    2 | 5 => 3,
                    _ => 0,
                }
            } else if row == 11 {
                match col & 7 {
                    0 => 2,
                    1 | 2 | 4 | 5 => 1,
                    3 => 3,
                    _ => 4,
                }
            } else if row == 12 {
                4
            } else if row == 13 {
                if (col & 1) == 0 { 5 } else { 1 }
            } else if row == 14 || row == 15 {
                4
            } else {
                0
            };
            let pnd = cell::encode_pnd_1word(tile, 0, false, false, false, true);
            cell::write_pnd_1word(pnd_base + (row * 64 + col) * 2, pnd);
        }
    }

    cell::configure_cell(
        Plane::Nbg1,
        &CellConfig {
            color_count: ColorCount::Pal16,
            char_size: CharSize::Cell1x1,
            pnd_size: PndSize::Word1,
            pnd_word1: PndWord1Config {
                cnsm: false,
                sp_prio: false,
                sp_cc: false,
                supp_palette: 1, // CRAM 256..271
                supp_char: NBG1_SUPP_CHAR,
            },
            plane_size: PlaneSize::Size1x1,
            map_offset: 0,
            pages: [NBG1_PND_PAGE; 4],
        },
    );
}

fn setup_nbg2_overlay() {
    // 4bpp 8x8 cells in B1 + 0x0000: sparse glowing diamond lattice (mostly transparent).
    let mut cells = [0u8; 32 * 2];
    for r in 0..8usize {
        for c in 0..4usize {
            let x0 = c * 2;
            let x1 = x0 + 1;
            let d0 = ((x0 as i32) - 4).abs() + ((r as i32) - 4).abs();
            let d1 = ((x1 as i32) - 4).abs() + ((r as i32) - 4).abs();
            let hi = if d0 == 3 { 1 } else if d0 == 2 && ((r & 1) == 0) { 2 } else { 0 };
            let lo = if d1 == 3 { 1 } else if d1 == 2 && ((r & 1) == 0) { 2 } else { 0 };
            cells[32 + r * 4 + c] = (hi << 4) | lo;
        }
    }
    cell::upload_cells_4bpp(VramBank::B1.base_addr() + NBG2_CELL_OFF, &cells);

    let pnd_base = VramBank::B1.base_addr() + NBG2_PND_OFF;
    for row in 0..64usize {
        for col in 0..64usize {
            let tile = if ((row + col) & 3) == 0 { 1 } else { 0 };
            let pnd = cell::encode_pnd_1word(tile, 1, false, false, false, true);
            cell::write_pnd_1word(pnd_base + (row * 64 + col) * 2, pnd);
        }
    }

    cell::configure_cell(
        Plane::Nbg2,
        &CellConfig {
            color_count: ColorCount::Pal16,
            char_size: CharSize::Cell1x1,
            pnd_size: PndSize::Word1,
            pnd_word1: PndWord1Config {
                cnsm: false,
                sp_prio: false,
                sp_cc: false,
                supp_palette: 1, // CRAM 272..287 (pal 1)
                supp_char: NBG2_SUPP_CHAR,
            },
            plane_size: PlaneSize::Size1x1,
            map_offset: 0,
            pages: [NBG2_PND_PAGE; 4],
        },
    );
}

fn setup_back_and_lncl() {
    vdp2::set_back_table(VramBank::B0, BACK_TABLE_OFF, true);
    for y in 0..SCREEN_H {
        let col = if y < (HORIZON_Y as usize) {
            let t = y as u16;
            let r = (1 + (t * 24) / 112).min(31) as u8;
            let g = (1 + (t * 9) / 112).min(31) as u8;
            let b = if t < 56 {
                (5 + (t * 11) / 56).min(31) as u8
            } else {
                (16 - ((t - 56) * 8) / 56).min(31) as u8
            };
            Rgb1555::from_rgb(r, g, b)
        } else {
            Rgb1555::from_rgb(1, 2, 7)
        };
        vdp2::set_back_line(y, col);
    }

    // 16 atmospheric horizon haze colors at CRAM 304..319.
    let haze = [
        Rgb1555::from_rgb(10, 4, 16),
        Rgb1555::from_rgb(14, 5, 18),
        Rgb1555::from_rgb(18, 7, 19),
        Rgb1555::from_rgb(22, 9, 18),
        Rgb1555::from_rgb(24, 11, 15),
        Rgb1555::from_rgb(20, 12, 18),
        Rgb1555::from_rgb(14, 14, 22),
        Rgb1555::from_rgb(8, 12, 22),
        Rgb1555::from_rgb(5, 8, 18),
        Rgb1555::from_rgb(3, 6, 15),
        Rgb1555::from_rgb(2, 4, 12),
        Rgb1555::from_rgb(2, 3, 10),
        Rgb1555::from_rgb(1, 3, 9),
        Rgb1555::from_rgb(1, 2, 8),
        Rgb1555::from_rgb(1, 2, 7),
        Rgb1555::from_rgb(1, 1, 6),
    ];
    for (i, &c) in haze.iter().enumerate() {
        vdp2::cram_write_rgb1555(304 + i, c);
    }

    let mut lncl_indices = [304u16; SCREEN_H];
    for (y, slot) in lncl_indices.iter_mut().enumerate() {
        let dy = y.saturating_sub(HORIZON_Y as usize);
        let idx = (dy / 7).min(15) as u16;
        *slot = 304 + idx;
    }
    effects::set_line_color_table(VramBank::B0, LNCL_TABLE_OFF, true);
    effects::upload_line_color_table(VramBank::B0, LNCL_TABLE_OFF, &lncl_indices);
    effects::set_line_color_enable(effects::LNCL_RBG0);
}

fn setup_vdp2_scene() {
    vdp2::wait_vblank_in();
    vdp2::set_display(false);

    vdp2::set_cram_mode(CramMode::Mode1Rgb555x2048);
    vdp2::cram_clear();

    // A0 = RBG0 bitmap, A1 = RBG0 Coeff table, B0 = NBG1 + LS + Back + LNCL, B1 = NBG2 + RPTA + DMAQ.
    vdp2::set_vram_usage(
        VramUsage::CharOrBitmap,
        VramUsage::CoeffTable,
        VramUsage::None,
        VramUsage::None,
    );
    vdp2::set_cycle_pattern(VramBank::A0, 0xFFFF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::A1, 0xFFFF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B0, 0x15FF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B1, 0x26EE, 0xEEEE);

    // CRAM Bank 0: RBG0 256-color palette (indices 1..7) + VDP1 Bank256 sprite (indices 64..70).
    vdp2::cram_write_palette(
        0,
        &[
            Rgb1555::TRANSPARENT,
            Rgb1555::from_rgb(2, 4, 14),   // 1: cobalt
            Rgb1555::from_rgb(4, 7, 21),   // 2: indigo
            Rgb1555::from_rgb(4, 26, 31),  // 3: neon cyan grid
            Rgb1555::from_rgb(31, 9, 12),  // 4: coral curb
            Rgb1555::from_rgb(31, 25, 5),  // 5: amber stripe
            Rgb1555::from_rgb(9, 11, 18),  // 6: tarmac seam
            Rgb1555::from_rgb(5, 6, 11),   // 7: tarmac
        ],
    );
    let orb_pal = [
        Rgb1555::WHITE,
        Rgb1555::from_rgb(31, 28, 12),
        Rgb1555::from_rgb(31, 16, 4),
        Rgb1555::RUST_ORANGE,
        Rgb1555::from_rgb(24, 6, 16),
        Rgb1555::from_rgb(10, 2, 12),
        Rgb1555::from_rgb(4, 26, 31),
    ];
    for (i, &c) in orb_pal.iter().enumerate() {
        vdp2::cram_write_rgb1555(64 + i, c);
    }

    // CRAM Bank 1 palette 0 (256..271): NBG1 wavy mountain/grid ribbon.
    vdp2::cram_write_rgb1555(256, Rgb1555::TRANSPARENT);
    vdp2::cram_write_rgb1555(257, Rgb1555::from_rgb(6, 2, 14));
    vdp2::cram_write_rgb1555(258, Rgb1555::from_rgb(31, 8, 22));
    vdp2::cram_write_rgb1555(259, Rgb1555::from_rgb(4, 16, 26));
    vdp2::cram_write_rgb1555(260, Rgb1555::from_rgb(8, 28, 31));
    vdp2::cram_write_rgb1555(261, Rgb1555::from_rgb(26, 10, 28));

    // CRAM Bank 1 palette 1 (272..287): NBG2 translucent diamond overlay.
    vdp2::cram_write_rgb1555(272, Rgb1555::TRANSPARENT);
    vdp2::cram_write_rgb1555(273, Rgb1555::from_rgb(18, 28, 31));
    vdp2::cram_write_rgb1555(274, Rgb1555::from_rgb(31, 20, 28));

    // Setup RBG0 8bpp Mode 7 ground bitmap & perspective coefficient table.
    paint_rbg0_mode7_ground();
    vdp2::configure_bitmap(
        Plane::Rbg0,
        ColorCount::Pal256,
        BitmapSize::Size512x256,
        VramBank::A0,
        0,
    );
    vdp2::set_rbg0_rp_table(VramBank::B1, RBG0_RP_OFF, ScreenOverMode::Repeat);
    // Must be called AFTER set_rbg0_rp_table because set_rbg0_rp_table resets KTCTL.
    effects::set_rbg0_coeff_table(
        false,
        true,
        CoeffDataSize::Bits32,
        CoeffMode::ScaleXY,
        false,
        VramBank::A1,
        RBG0_COEFF_OFF,
    );
    let mut coeffs = [0u32; SCREEN_H];
    effects::build_mode7_perspective_coeffs(
        &mut coeffs,
        HORIZON_Y,
        Fix16::from_int(6),
        Fix16::from_int(3),
    );
    effects::upload_rbg0_coeff_32(VramBank::A1, RBG0_COEFF_OFF, &coeffs);

    setup_nbg1_ribbon();
    vdp2::set_nbg1_zoom(Fix16::ONE, Fix16::ONE);
    setup_nbg2_overlay();
    setup_back_and_lncl();

    // Window W0 frames NBG1 horizontally/vertically (Outside = hide outside W0).
    effects::set_window_rect(WindowId::W0, W0_X0, W0_Y0, W0_X1, W0_Y1);
    effects::set_plane_window(
        WindowTarget::Nbg1,
        Some(WindowArea::Outside),
        None,
        None,
        WindowLogic::Or,
    );

    // Hardware Line Scroll for NBG1.
    effects::set_line_scroll(
        Plane::Nbg1,
        &LineScrollConfig {
            enable_x: true,
            enable_y: false,
            enable_zoom_x: false,
            interval: LineScrollInterval::Lines1,
        },
        VramBank::B0,
        NBG1_LS_OFF,
    );

    // Hardware Color Calculation (alpha blending) for NBG2 & subtle RBG0 horizon haze.
    effects::set_color_calc_control(ColorCalcMode::Ratio, false, false);
    effects::set_color_calc_ratio(Plane::Nbg2, 18);
    effects::set_color_calc_ratio(Plane::Rbg0, 5);
    effects::set_color_calc_enable(effects::CC_NBG2 | effects::CC_RBG0);

    // Layer order: Back (0) < RBG0 (2) < NBG1 (3) < NBG2 (4) < VDP1 sprites & HUD (6).
    vdp2::set_plane_priority(Plane::Rbg0, 2);
    vdp2::set_plane_priority(Plane::Nbg1, 3);
    vdp2::set_plane_priority(Plane::Nbg2, 4);
    for reg in 0..8 {
        vdp2::set_sprite_priority(reg, 6);
    }

    // NBG0 is intentionally disabled so 100% of HUD text is rendered via VDP1 Vdp1Font.
    vdp2::set_bgon(vdp2::BGON_NBG1 | vdp2::BGON_NBG2 | vdp2::BGON_RBG0);
    vdp2::set_display(true);
}

// ---------------------------------------------------------------------------
// VDP1 Assets & 3D Gouraud Cube
// ---------------------------------------------------------------------------

struct ParityAssets {
    font: Vdp1Font,
    clut_white: ClutHandle,
    clut_green: ClutHandle,
    clut_yellow: ClutHandle,
    clut_red: ClutHandle,
    clut_cyan: ClutHandle,
    clut_orange: ClutHandle,
    orb_bank256: TextureHandle,
    badge_clut16: TextureHandle,
    badge_clut: ClutHandle,
    gouraud: [GouraudHandle; 6],
}

fn upload_font_clut(vram: &mut vdp1::VramAllocator, fg: Rgb1555) -> ClutHandle {
    let mut pal = [Rgb1555::TRANSPARENT; 16];
    pal[1] = fg;
    vram.upload_clut16(&pal)
}

fn upload_assets(vram: &mut vdp1::VramAllocator) -> ParityAssets {
    let font = Vdp1Font::upload(vram, Rgb1555::WHITE, None);
    let clut_white = font.default_clut();
    let clut_green = upload_font_clut(vram, Rgb1555::from_rgb(8, 31, 10));
    let clut_yellow = upload_font_clut(vram, Rgb1555::from_rgb(31, 28, 6));
    let clut_red = upload_font_clut(vram, Rgb1555::from_rgb(31, 8, 8));
    let clut_cyan = upload_font_clut(vram, Rgb1555::CYAN);
    let clut_orange = upload_font_clut(vram, Rgb1555::RUST_ORANGE);

    // 16x16 8bpp Bank256 glowing orb sprite (indexes CRAM 64..70; 0 = transparent).
    let mut orb_px = [0u8; 16 * 16];
    for y in 0..16i32 {
        for x in 0..16i32 {
            let dx = x * 2 - 15;
            let dy = y * 2 - 15;
            let d2 = dx * dx + dy * dy;
            let sx = dx + 5;
            let sy = dy + 5;
            let sd2 = sx * sx + sy * sy;
            orb_px[(y as usize) * 16 + (x as usize)] = if d2 > 225 {
                0
            } else if d2 > 185 {
                70 // cyan rim
            } else if sd2 < 24 {
                64 // white specular
            } else if sd2 < 64 {
                65 // pale gold
            } else if d2 < 90 {
                66 // amber
            } else if d2 < 140 {
                67 // rust orange
            } else if d2 < 170 {
                68 // magenta shadow
            } else {
                69 // deep plum edge
            };
        }
    }
    let orb_bank256 = vram.upload_8bpp_texture(16, 16, &orb_px);

    // 16x16 4bpp CLUT16 diamond badge sprite.
    let mut badge_pal = [Rgb1555::TRANSPARENT; 16];
    badge_pal[1] = Rgb1555::WHITE;
    badge_pal[2] = Rgb1555::CYAN;
    badge_pal[3] = Rgb1555::from_rgb(4, 14, 28);
    badge_pal[4] = Rgb1555::from_rgb(31, 24, 6);
    badge_pal[5] = Rgb1555::from_rgb(16, 6, 26);
    let badge_clut = vram.upload_clut16(&badge_pal);

    let mut badge_packed = [0u8; 16 * 8];
    for y in 0..16i32 {
        for bx in 0..8usize {
            let mut nib = [0u8; 2];
            for k in 0..2usize {
                let x = (bx * 2 + k) as i32;
                let md = (x - 7).abs() + (y - 7).abs();
                nib[k] = if md > 7 {
                    0
                } else if md == 7 {
                    1
                } else if md == 6 {
                    2
                } else if md <= 2 {
                    4
                } else if ((x ^ y) & 1) == 0 {
                    3
                } else {
                    5
                };
            }
            badge_packed[y as usize * 8 + bx] = (nib[0] << 4) | nib[1];
        }
    }
    let badge_clut16 = vram.upload_4bpp_texture(16, 16, &badge_packed);

    let gouraud = [
        vram.upload_gouraud([
            vdp1::gouraud_entry(26, 26, 31),
            vdp1::gouraud_entry(14, 18, 28),
            vdp1::gouraud_entry(6, 10, 20),
            vdp1::gouraud_entry(16, 20, 28),
        ]),
        vram.upload_gouraud([
            vdp1::gouraud_entry(31, 22, 16),
            vdp1::gouraud_entry(24, 12, 8),
            vdp1::gouraud_entry(12, 6, 4),
            vdp1::gouraud_entry(22, 14, 10),
        ]),
        vram.upload_gouraud([
            vdp1::gouraud_entry(16, 31, 26),
            vdp1::gouraud_entry(8, 22, 20),
            vdp1::gouraud_entry(4, 12, 14),
            vdp1::gouraud_entry(12, 24, 22),
        ]),
        vram.upload_gouraud([
            vdp1::gouraud_entry(31, 18, 28),
            vdp1::gouraud_entry(20, 10, 20),
            vdp1::gouraud_entry(10, 4, 12),
            vdp1::gouraud_entry(22, 12, 22),
        ]),
        vram.upload_gouraud([
            vdp1::gouraud_entry(31, 30, 16),
            vdp1::gouraud_entry(22, 18, 8),
            vdp1::gouraud_entry(12, 10, 4),
            vdp1::gouraud_entry(24, 22, 10),
        ]),
        vram.upload_gouraud([
            vdp1::gouraud_entry(20, 26, 31),
            vdp1::gouraud_entry(10, 16, 24),
            vdp1::gouraud_entry(6, 8, 16),
            vdp1::gouraud_entry(14, 20, 26),
        ]),
    ];

    ParityAssets {
        font,
        clut_white,
        clut_green,
        clut_yellow,
        clut_red,
        clut_cyan,
        clut_orange,
        orb_bank256,
        badge_clut16,
        badge_clut,
        gouraud,
    }
}

fn push_cube(list: &mut vdp1::CmdList, gouraud: &[GouraudHandle; 6], frame: u32) {
    let s = Fix16::ONE;
    let verts = [
        Vec3::new(-s, -s, -s),
        Vec3::new(s, -s, -s),
        Vec3::new(s, s, -s),
        Vec3::new(-s, s, -s),
        Vec3::new(-s, -s, s),
        Vec3::new(s, -s, s),
        Vec3::new(s, s, s),
        Vec3::new(-s, s, s),
    ];
    let faces: [([usize; 4], Rgb1555); 6] = [
        ([0, 3, 2, 1], Rgb1555::from_rgb(8, 22, 31)),
        ([4, 5, 6, 7], Rgb1555::RUST_ORANGE),
        ([0, 1, 5, 4], Rgb1555::from_rgb(10, 30, 22)),
        ([2, 3, 7, 6], Rgb1555::from_rgb(28, 10, 26)),
        ([0, 4, 7, 3], Rgb1555::from_rgb(31, 26, 8)),
        ([1, 2, 6, 5], Rgb1555::from_rgb(12, 18, 31)),
    ];

    // Rotate smoothly with Quat + Mat43 + MatrixStack.
    let a_y = Fix16::from_raw((frame as i32).wrapping_mul(1600));
    let a_x = Fix16::from_raw((frame as i32).wrapping_mul(950));
    let q = Quat::from_axis_angle(Vec3::from_ints(0, 1, 0), a_y)
        * Quat::from_axis_angle(Vec3::from_ints(1, 0, 0), a_x);
    let mut stack = MatrixStack::<4>::new();
    stack.load(Mat43::from_translation(Vec3::from_ints(0, 0, 0)));
    stack.multiply(q.to_mat43());

    let mut proj = [Int16Vec2::ZERO; 8];
    for i in 0..8 {
        let p = stack.transform_point(verts[i]);
        proj[i] = p.project(Fix16::from_int(76), Fix16::from_int(4), 246, 146);
    }

    for (fi, &(idx, color)) in faces.iter().enumerate() {
        let qv = [proj[idx[0]], proj[idx[1]], proj[idx[2]], proj[idx[3]]];
        if cross_z(qv[0], qv[1], qv[2]) < 0 {
            list.push(CommandTable::polygon(qv, color).with_gouraud(gouraud[fi]));
        }
    }
}

fn glass_panel(list: &mut vdp1::CmdList, x0: i16, y0: i16, x1: i16, y1: i16) {
    let quad = [
        Int16Vec2::new(x0, y0),
        Int16Vec2::new(x1, y0),
        Int16Vec2::new(x1, y1),
        Int16Vec2::new(x0, y1),
    ];
    list.push(CommandTable::polygon(quad, Rgb1555::from_rgb(1, 2, 6)).with_half_transparent());
}

fn status_clut(assets: &ParityAssets, ok: bool) -> ClutHandle {
    if ok {
        assets.clut_green
    } else {
        assets.clut_red
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);
    setup_vdp2_scene();

    // Run startup self-tests 1..6 (test 7 turns green once live vdp1::sync ticks).
    let (math_ok, sqrt9) = run_math_test();
    let (mm_rom_ok, lw_ok, rom_ok) = run_mm_rom_test();
    let (dmaq_ok, dmaq_done, dmac_ok) = run_dmaq_and_dmac_test();
    let (cpu_ok, wdt_delta, sci_brr) = run_cpu_test();
    let (cd_ok, cd_tag, cd_mask, cd_tracks, cd_subq_ok) = run_cd_ext_test();
    let (io_ok, io_cases, cart_tag, usb_flags, arp_present) = run_io_cs0_test();

    let mut summary = TestSummary {
        math_ok,
        sqrt9,
        mm_rom_ok,
        lw_ok,
        rom_ok,
        dmaq_ok,
        dmaq_done,
        dmac_ok,
        cpu_ok,
        wdt_delta,
        sci_brr,
        cd_ok,
        cd_tag,
        cd_mask,
        cd_tracks,
        cd_subq_ok,
        io_ok,
        io_cases,
        cart_tag,
        usb_flags,
        arp_present,
        vdp_ok: false,
    };

    let mut vdp1_vram = vdp1::VramAllocator::new();
    let assets = upload_assets(&mut vdp1_vram);
    vdp1::sync::init(VDP1_MAX_CMDS);
    let mut cmd_list = vdp1::CmdList::with_capacity(VDP1_MAX_CMDS);

    let mut cam_x = Fix16::from_int(96);
    let mut cam_y = Fix16::ZERO;
    let mut cam_angle: u8 = 0;
    let mut nbg1_y: i16 = 0;
    let mut win_on = true;
    let mut ls_on = true;
    let mut cc_on = true;
    let mut ls_buf = [Fix16::ZERO; SCREEN_H];
    let mut frame: u32 = 0;
    let mut line = LineBuf::<40>::new();

    loop {
        let pad = smpc::pad(0);
        if pad.pressed.contains(PadButtons::A) {
            win_on = !win_on;
        }
        if pad.pressed.contains(PadButtons::B) {
            ls_on = !ls_on;
        }
        if pad.pressed.contains(PadButtons::X) {
            cc_on = !cc_on;
        }
        if pad.pressed.contains(PadButtons::START) {
            cam_x = Fix16::from_int(96);
            cam_y = Fix16::ZERO;
            cam_angle = 0;
            nbg1_y = 0;
            win_on = true;
            ls_on = true;
            cc_on = true;
        }

        if pad.held.contains(PadButtons::LEFT) {
            cam_x -= Fix16::from_int(3);
            cam_angle = cam_angle.wrapping_sub(1);
        }
        if pad.held.contains(PadButtons::RIGHT) {
            cam_x += Fix16::from_int(3);
            cam_angle = cam_angle.wrapping_add(1);
        }
        if pad.held.contains(PadButtons::UP) {
            cam_y -= Fix16::from_int(3);
            nbg1_y = nbg1_y.wrapping_sub(1);
        }
        if pad.held.contains(PadButtons::DOWN) {
            cam_y += Fix16::from_int(3);
            nbg1_y = nbg1_y.wrapping_add(1);
        }

        cam_y += Fix16::from_ratio(3, 2);

        let sync_st = vdp1::sync::stats();
        if !summary.vdp_ok && frame >= 10 && sync_st.dma_completed > 0 && sync_st.draw_completed > 0 {
            summary.vdp_ok = true;
        }
        let passed = summary.pass_count();

        // Build double-buffered VDP1 command list.
        cmd_list.begin_frame(SCREEN_W as i16, SCREEN_H as i16);

        glass_panel(&mut cmd_list, 4, 4, 315, 26);
        glass_panel(&mut cmd_list, 4, 28, 180, 102);
        glass_panel(&mut cmd_list, 4, 195, 190, 220);

        // Spinning 3D Gouraud cube driven by Quat + Mat43 + MatrixStack.
        push_cube(&mut cmd_list, &assets.gouraud, frame);

        // 8bpp 256-color Bank256 orb sprite + 4bpp CLUT16 diamond badge sprite.
        let pulse = ((Fix16::sin((frame.wrapping_mul(3)) as u8).0) >> 13) as i16;
        let orb_sz = (24 + pulse).clamp(18, 34);
        let badge_sz = (24 - pulse).clamp(18, 34);
        cmd_list.push(CommandTable::scaled_sprite_zoom_bank(
            Int16Vec2::new(36, 154),
            orb_sz,
            orb_sz,
            ZoomPoint::Center,
            assets.orb_bank256,
            SpriteColorMode::Bank256,
            0x0000,
            Flip::None,
        ));
        cmd_list.push(CommandTable::scaled_sprite_zoom_clut16(
            Int16Vec2::new(92, 154),
            badge_sz,
            badge_sz,
            ZoomPoint::Center,
            assets.badge_clut16,
            assets.badge_clut,
            Flip::None,
        ));
        draw_text_compact(&assets.font, &mut cmd_list, 20, 176, "B256", assets.clut_orange);
        draw_text_compact(&assets.font, &mut cmd_list, 76, 176, "CL16", assets.clut_cyan);

        // Header HUD via Vdp1Font.
        draw_text_compact(&assets.font, &mut cmd_list, 8, 6, "YAUL-PARITY", assets.clut_orange);
        line.clear();
        let _ = write!(line, "PASS:{}/7", passed);
        let p_clut = if passed == 7 {
            assets.clut_green
        } else {
            assets.clut_yellow
        };
        draw_text_compact(&assets.font, &mut cmd_list, 240, 6, line.as_str(), p_clut);

        line.clear();
        let _ = write!(
            line,
            "IRQ:{:04} DMA:{:04} DRW:{:04}",
            vdp::vblank_count() % 10000,
            sync_st.dma_completed % 10000,
            sync_st.draw_completed % 10000
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 16, line.as_str(), assets.clut_cyan);

        // 7 automated self-test rows.
        line.clear();
        let _ = write!(line, "MATH {} SQ:{} Q", if summary.math_ok { "OK" } else { "ER" }, summary.sqrt9);
        draw_text_compact(&assets.font, &mut cmd_list, 8, 30, line.as_str(), status_clut(&assets, summary.math_ok));

        line.clear();
        let _ = write!(
            line,
            "MM+R {} LW:{} RM:{}",
            if summary.mm_rom_ok { "OK" } else { "ER" },
            if summary.lw_ok { "1" } else { "0" },
            if summary.rom_ok { "1" } else { "0" }
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 40, line.as_str(), status_clut(&assets, summary.mm_rom_ok));

        line.clear();
        let _ = write!(
            line,
            "DMAQ {} N:{} DC:{}",
            if summary.dmaq_ok { "OK" } else { "ER" },
            summary.dmaq_done,
            if summary.dmac_ok { "1" } else { "0" }
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 50, line.as_str(), status_clut(&assets, summary.dmaq_ok));

        line.clear();
        let _ = write!(
            line,
            "CPU  {} WD:+{} B:{}",
            if summary.cpu_ok { "OK" } else { "ER" },
            summary.wdt_delta,
            summary.sci_brr
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 60, line.as_str(), status_clut(&assets, summary.cpu_ok));

        line.clear();
        let _ = write!(
            line,
            "CD+E {} T{:02} Q{} {:02X}",
            summary.cd_tag,
            summary.cd_tracks,
            if summary.cd_subq_ok { "Y" } else { "-" },
            summary.cd_mask
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 70, line.as_str(), status_clut(&assets, summary.cd_ok));

        line.clear();
        let _ = write!(
            line,
            "IO+C {} {}/5 C:{}",
            if summary.io_ok { "OK" } else { "ER" },
            summary.io_cases,
            summary.cart_tag
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 80, line.as_str(), status_clut(&assets, summary.io_ok));

        line.clear();
        let _ = write!(
            line,
            "VDP  {} U:{:02X} A:{}",
            if summary.vdp_ok { "OK" } else { ".." },
            summary.usb_flags,
            if summary.arp_present { "1" } else { "0" }
        );
        draw_text_compact(
            &assets.font,
            &mut cmd_list,
            8,
            90,
            line.as_str(),
            if summary.vdp_ok {
                assets.clut_green
            } else {
                assets.clut_yellow
            },
        );

        // Bottom controls bar.
        line.clear();
        let _ = write!(
            line,
            "A:W0{} B:LS{} X:CC{}",
            if win_on { "+" } else { "-" },
            if ls_on { "+" } else { "-" },
            if cc_on { "+" } else { "-" }
        );
        draw_text_compact(&assets.font, &mut cmd_list, 8, 198, line.as_str(), assets.clut_white);
        draw_text_compact(&assets.font, &mut cmd_list, 8, 208, "DPAD:PAN START:RST", assets.clut_yellow);

        cmd_list.finish();

        // Submit async double-buffered DMA Level 0 on VBlank-IN, then update VDP2 inside VBlank.
        vdp1::sync::put_list(&cmd_list);
        vdp1::sync::render();

        let rp = effects::mode7_ground_params(
            SCREEN_W as i16,
            HORIZON_Y as i16,
            cam_x,
            cam_y,
            cam_angle,
            Fix16::from_int(2),
            RBG0_COEFF_OFF,
        );
        vdp2::upload_rbg0_rp_table(VramBank::B1, RBG0_RP_OFF, &rp);

        // Smooth wave line scroll on NBG1 ribbon.
        for (y, slot) in ls_buf.iter_mut().enumerate() {
            if ls_on {
                let phase = (y.wrapping_mul(3).wrapping_add((frame as usize).wrapping_mul(2))) as u8;
                *slot = Fix16::sin(phase) * Fix16::from_int(10);
            } else {
                *slot = Fix16::ZERO;
            }
        }
        effects::upload_line_scroll_x(VramBank::B0, NBG1_LS_OFF, &ls_buf);
        vdp2::set_nbg1_scroll(0, nbg1_y as u16);

        // Diagonal gentle drift on translucent NBG2 diamond lattice.
        cell::set_nbg2_scroll((frame / 2) as u16, (frame / 3) as u16);

        effects::set_plane_window(
            WindowTarget::Nbg1,
            if win_on {
                Some(WindowArea::Outside)
            } else {
                None
            },
            None,
            None,
            WindowLogic::Or,
        );
        effects::set_color_calc_enable(if cc_on {
            effects::CC_NBG2 | effects::CC_RBG0
        } else {
            0
        });

        vdp1::sync::wait();
        smpc::poll();
        frame = frame.wrapping_add(1);
    }
}
