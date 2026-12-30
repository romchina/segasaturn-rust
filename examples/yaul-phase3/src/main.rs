#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use core::fmt::Write;
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};
use yaul::bup::{self, BackupRam, Device, DirEntry, Language, WriteMode};
use yaul::cd::{self, CdError};
use yaul::cpu::dual::{self, CommMode, CpuId};
use yaul::fs::cdfs;
use yaul::prelude::*;
use yaul::scu::dsp::{self, RamPage};
use yaul::{bios, dbgio, mm, scsp, smpc, vdp, vdp1, vdp2};

static mut SLAVE_OPS: u32 = 0;
static mut SLAVE_ACC: u32 = 0;
static mut SLAVE_IS_SLAVE: u32 = 0;
static mut DSP_IRQ_COUNT: u32 = 0;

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

fn slave_worker() {
    let is_slv = if dual::executor() == CpuId::Slave {
        1u32
    } else {
        0u32
    };
    unsafe {
        let ops_p = dual::uncached_mut_ptr(&raw mut SLAVE_OPS);
        let acc_p = dual::uncached_mut_ptr(&raw mut SLAVE_ACC);
        let id_p = dual::uncached_mut_ptr(&raw mut SLAVE_IS_SLAVE);
        let ops = read_volatile(ops_p).wrapping_add(1);
        let acc = read_volatile(acc_p).wrapping_add(ops);
        write_volatile(id_p, is_slv);
        write_volatile(ops_p, ops);
        write_volatile(acc_p, acc);
    }
}

fn on_dsp_end() {
    unsafe {
        let c = read_volatile(&raw const DSP_IRQ_COUNT);
        write_volatile(&raw mut DSP_IRQ_COUNT, c.wrapping_add(1));
    }
}

#[inline(always)]
fn tri_wave(x: u32) -> u32 {
    let m = x & 63;
    if m < 32 { m } else { 63 - m }
}

fn make_badge_texture() -> Vec<Rgb1555> {
    let size = 16usize;
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let border = x == 0 || y == 0 || x == size - 1 || y == size - 1;
            let diag = x == y || x + y == size - 1;
            let color = if border {
                Rgb1555::WHITE
            } else if diag {
                Rgb1555::from_rgb(31, 24, 6)
            } else if ((x >> 1) ^ (y >> 1)) & 1 == 0 {
                Rgb1555::RUST_ORANGE
            } else {
                Rgb1555::from_rgb(3, 10, 18)
            };
            pixels.push(color);
        }
    }
    pixels
}

fn status_tag(ok: bool) -> (&'static str, Rgb1555) {
    if ok {
        ("[PASS]", Rgb1555::from_rgb(8, 31, 10))
    } else {
        ("[FAIL]", Rgb1555::from_rgb(31, 8, 8))
    }
}

fn cd_err_tag(err: CdError) -> &'static str {
    match err {
        CdError::Busy => "BUSY",
        CdError::Timeout => "TIME",
        CdError::Rejected(_) => "REJ",
        CdError::Wait(_) => "WAIT",
        CdError::DriveStatus(_) => "DRV",
        CdError::InvalidArgument => "ARG",
        CdError::InvalidIso => "ISO",
        CdError::NotFound => "MISS",
    }
}

fn run_dsp_test() -> (bool, u32, u32, dsp::Status) {
    dsp::init();
    unsafe { write_volatile(&raw mut DSP_IRQ_COUNT, 0) };
    dsp::set_end_handler(Some(on_dsp_end));

    let in_a: [u32; 1] = [123];
    let in_b: [u32; 1] = [456];
    let mut out_c: [u32; 1] = [0];

    dsp::data_write(RamPage::Page0, 0, &in_a);
    dsp::data_write(RamPage::Page1, 0, &in_b);
    dsp::data_write(RamPage::Page2, 0, &out_c);
    dsp::program_load(&dsp::PROG_MUL_R0_R1_TO_R2);
    dsp::program_start();
    dsp::program_end_wait();

    dsp::data_read(RamPage::Page2, 0, &mut out_c);
    let status = dsp::status_get();
    let irqs = unsafe { read_volatile(&raw const DSP_IRQ_COUNT) };
    let ok = out_c[0] == 56_088 && irqs >= 1;
    (ok, out_c[0], irqs, status)
}

fn run_cdfs_test() -> (bool, usize, usize, [u8; 34], usize, &'static str) {
    let mut snippet = [b' '; 34];
    if let Err(e) = cd::init() {
        return (false, 0, 0, snippet, 0, cd_err_tag(e));
    }

    let file_count = match cdfs::list_root() {
        Ok(list) => list.len(),
        Err(e) => return (false, 0, 0, snippet, 0, cd_err_tag(e)),
    };

    match cdfs::read_file("ABS.TXT") {
        Ok(bytes) => {
            let n = bytes.len().min(snippet.len());
            for i in 0..n {
                let b = bytes[i];
                snippet[i] = if (0x20..=0x7E).contains(&b) { b } else { b' ' };
            }
            (true, file_count, bytes.len(), snippet, n, "OK")
        }
        Err(e) => (false, file_count, 0, snippet, 0, cd_err_tag(e)),
    }
}

fn run_bup_test() -> (BackupRam, bool, u32, u32, u32, &'static str) {
    let mut bup_ram = BackupRam::init();
    if !bup_ram.is_connected(Device::Internal) {
        return (bup_ram, false, 0, 0, 0, "NOCON");
    }

    let (st, _info) = bup_ram.stat(Device::Internal, 4);
    if st == bup::Status::Unformat {
        let fmt = bup_ram.format(Device::Internal);
        if fmt != bup::Status::Ok {
            return (bup_ram, false, 0, 0, 0, "FMT");
        }
    }

    let mut rd = [0u8; 4];
    let rst = bup_ram.read(Device::Internal, "YAULRUST", &mut rd);
    let prev = if rst == bup::Status::Ok {
        u32::from_be_bytes(rd)
    } else {
        0
    };
    let next = prev.wrapping_add(1);
    let wr = next.to_be_bytes();

    let mut entry = DirEntry::new("YAULRUST", "RUST SDK", Language::English, wr.len() as u32);
    let wst = bup_ram.write(Device::Internal, &mut entry, &wr, WriteMode::Overwrite);
    if wst != bup::Status::Ok {
        return (bup_ram, false, next, 0, 0, "WR");
    }

    let vst = bup_ram.verify(Device::Internal, "YAULRUST", &wr);
    let mut check = [0u8; 4];
    let r2st = bup_ram.read(Device::Internal, "YAULRUST", &mut check);
    let (_, after) = bup_ram.stat(Device::Internal, 4);
    let ok = vst == bup::Status::Ok && r2st == bup::Status::Ok && check == wr;
    let tag = if ok { "OK" } else { "VER" };
    (bup_ram, ok, next, after.free_size, after.free_blocks, tag)
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);

    let cpu_clock = bios::clock_speed_get();
    let hud_bg = Rgb1555::from_rgb(1, 2, 5);
    let panel_bg = Rgb1555::from_rgb(2, 4, 9);
    let orange = Rgb1555::RUST_ORANGE;
    let cyan = Rgb1555::CYAN;
    let gold = Rgb1555::from_rgb(31, 24, 6);
    let white = Rgb1555::WHITE;

    // 1. SCU DSP hardware microcode test.
    let (dsp_ok, dsp_val, dsp_irqs, dsp_st) = run_dsp_test();

    // 2. CD-Block + ISO9660 CDFS read test.
    let (cdfs_ok, cdfs_files, abs_len, abs_snip, abs_snip_len, cdfs_tag) = run_cdfs_test();

    // 3. Saturn BIOS Backup RAM save/verify test.
    let (_bup_ram, bup_ok, bup_boots, bup_free_bytes, bup_free_blks, bup_tag) = run_bup_test();

    // 4. SCSP sound init + Slot 0 looped 440.1 Hz 16-bit sine wave.
    scsp::init();
    scsp::play_sine_tone(0, 0x10000, 0, 12);
    let scsp_word0 = scsp::slot_word_get(0, 0);

    // 5. Dual-Core Slave SH-2 polling mode startup.
    unsafe {
        write_volatile(dual::uncached_mut_ptr(&raw mut SLAVE_OPS), 0);
        write_volatile(dual::uncached_mut_ptr(&raw mut SLAVE_ACC), 0);
        write_volatile(dual::uncached_mut_ptr(&raw mut SLAVE_IS_SLAVE), 0);
    }
    dual::set_comm_mode(CommMode::Polling);
    dual::set_slave_entry(Some(slave_worker));
    let slave_ready = dual::is_slave_ready();

    // Kick the Slave SH-2 once immediately so its executor ID is verified before frame 0 HUD.
    dual::notify_slave();
    let mut spin = 0u32;
    while spin < 10_000 {
        if unsafe { read_volatile(dual::uncached_ptr(&raw const SLAVE_OPS)) } != 0 {
            break;
        }
        spin += 1;
    }

    // Small VDP1 spinning badge texture orbiting in the open band (y=158..194).
    let mut vdp1_vram = vdp1::VramAllocator::new();
    let badge_pixels = make_badge_texture();
    let badge_tex = vdp1_vram.upload_rgb1555_texture(16, 16, &badge_pixels);
    let mut cmd_list = vdp1::CmdList::with_capacity(16);

    // Static VDP2 NBG0 layout.
    vdp2::fill_rect(0, 0, 320, 18, hud_bg);
    vdp2::fill_rect(0, 18, 320, 1, orange);
    vdp2::fill_rect(0, 22, 320, 130, panel_bg);
    vdp2::fill_rect(0, 152, 320, 1, cyan);
    vdp2::fill_rect(0, 198, 320, 1, cyan);
    vdp2::fill_rect(0, 199, 320, 25, hud_bg);

    dbgio::with_console(|c| {
        c.set_cursor(1, 0);
        c.set_color(orange, Some(hud_bg));
        let _ = write!(c, "YAUL-RS PHASE 3 HARDWARE SUITE");

        // Static section headers.
        c.set_color(cyan, Some(panel_bg));
        c.set_cursor(1, 3);
        let _ = write!(c, "1. DUAL-CORE SLAVE SH-2");
        c.set_cursor(1, 6);
        let _ = write!(c, "2. CD-BLOCK + CDFS (ISO9660)");
        c.set_cursor(1, 10);
        let _ = write!(c, "3. SCU DSP MICROCODE");
        c.set_cursor(1, 13);
        let _ = write!(c, "4. BIOS BACKUP RAM (BUP)");
        c.set_cursor(1, 16);
        let _ = write!(c, "5. SCSP PCM SOUND (SLOT 0)");

        // Static DSP results.
        let (dsp_str, dsp_col) = status_tag(dsp_ok);
        c.set_cursor(33, 10);
        c.set_color(dsp_col, Some(panel_bg));
        let _ = write!(c, "{}", dsp_str);
        c.set_cursor(2, 11);
        c.set_color(white, Some(panel_bg));
        let _ = write!(
            c,
            "123*456={} IRQ:{} PC:{:02X} E:{} V:{} Z:{}",
            dsp_val,
            dsp_irqs,
            dsp_st.pc,
            dsp_st.end as u8,
            dsp_st.overflow as u8,
            dsp_st.zero as u8
        );

        // Static CDFS results.
        let (cdfs_str, cdfs_col) = status_tag(cdfs_ok);
        c.set_cursor(33, 6);
        c.set_color(cdfs_col, Some(panel_bg));
        let _ = write!(c, "{}", cdfs_str);
        c.set_cursor(2, 7);
        c.set_color(white, Some(panel_bg));
        let _ = write!(
            c,
            "ROOT:{} ABS.TXT:{}B ST:{}",
            cdfs_files, abs_len, cdfs_tag
        );
        c.set_cursor(2, 8);
        c.set_color(gold, Some(panel_bg));
        let snip = core::str::from_utf8(&abs_snip[..abs_snip_len]).unwrap_or("");
        let _ = write!(c, "{}", snip);

        // Static BUP results.
        let (bup_str, bup_col) = status_tag(bup_ok);
        c.set_cursor(33, 13);
        c.set_color(bup_col, Some(panel_bg));
        let _ = write!(c, "{}", bup_str);
        c.set_cursor(2, 14);
        c.set_color(white, Some(panel_bg));
        let _ = write!(
            c,
            "SAVE 'YAULRUST' BOOTS:{:02} {}",
            bup_boots, bup_tag
        );
        c.set_cursor(2, 15);
        c.set_color(gold, Some(panel_bg));
        let _ = write!(c, "FREE:{}B BLKS:{}", bup_free_bytes, bup_free_blks);
    });

    let mut frame: u32 = 0;
    let mut last_ca: u8 = scsp::slot_ca(0);
    let mut ca_ticks: u32 = 0;

    loop {
        // Trigger Slave SH-2 once per frame via MINIT.
        dual::notify_slave();

        // Poll SCSP Slot 0 playback call address (CA) and count transitions.
        let cur_ca = scsp::slot_ca(0);
        if cur_ca != last_ca {
            last_ca = cur_ca;
            ca_ticks = ca_ticks.wrapping_add(1);
        }

        // Animated VDP2 Back Screen gradient visible in open band (rows 19..24).
        for y in 0..224 {
            let y32 = y as u32;
            let r = tri_wave((y32 >> 2).wrapping_add(frame >> 1)) >> 2;
            let g = tri_wave((y32 >> 3).wrapping_add(frame)) >> 3;
            let b = 4 + (tri_wave((y32 >> 2).wrapping_add(frame >> 2)) >> 1);
            vdp2::set_back_line(y, Rgb1555::from_rgb(r as u8, g as u8, b as u8));
        }

        // Simple orbiting VDP1 textured badge in the bottom open band.
        cmd_list.begin_frame(320, 224);
        let a = (frame.wrapping_mul(3)) as u8;
        let bx = 160 + (Fix16::cos(a) * Fix16::from_int(110)).to_int() as i16;
        let by = 175 + (Fix16::sin(a.wrapping_mul(2)) * Fix16::from_int(10)).to_int() as i16;
        let mut quad = [Int16Vec2::new(0, 0); 4];
        for (i, v) in quad.iter_mut().enumerate() {
            let qa = (frame.wrapping_mul(4) as u8).wrapping_add((i as u8) * 64);
            let dx = (Fix16::cos(qa) * Fix16::from_int(14)).to_int() as i16;
            let dy = (Fix16::sin(qa) * Fix16::from_int(14)).to_int() as i16;
            *v = Int16Vec2::new(bx + dx, by + dy);
        }
        cmd_list.push(vdp1::CommandTable::distorted_sprite(
            quad,
            badge_tex,
            vdp1::Flip::None,
        ));
        cmd_list.finish();

        // Refresh dynamic HUD lines every 4th frame.
        if (frame & 3) == 0 {
            let (ops, acc, is_slv) = unsafe {
                (
                    read_volatile(dual::uncached_ptr(&raw const SLAVE_OPS)),
                    read_volatile(dual::uncached_ptr(&raw const SLAVE_ACC)),
                    read_volatile(dual::uncached_ptr(&raw const SLAVE_IS_SLAVE)),
                )
            };
            let slave_ok = slave_ready && is_slv == 1 && ops > 0;
            let scsp_ok = (scsp_word0 & 0x0020) != 0 && ca_ticks > 0;
            let pass_count = (slave_ok as u8)
                + (cdfs_ok as u8)
                + (dsp_ok as u8)
                + (bup_ok as u8)
                + (scsp_ok as u8);

            let irqs = vdp::vblank_count();
            let rtc = smpc::rtc();
            let heap = mm::stats();
            let cell = (cur_ca & 3) as usize;
            let bar: [u8; 4] = [
                if cell == 0 { b'#' } else { b'.' },
                if cell == 1 { b'#' } else { b'.' },
                if cell == 2 { b'#' } else { b'.' },
                if cell == 3 { b'#' } else { b'.' },
            ];
            let bar_str = core::str::from_utf8(&bar).unwrap_or("....");

            dbgio::with_console(|c| {
                c.set_cursor(1, 1);
                c.set_color(gold, Some(hud_bg));
                let _ = write!(
                    c,
                    "IRQ:{:06} CPU:{}MHZ HEAP:{:05}/{:06}B",
                    irqs,
                    cpu_clock.mhz(),
                    heap.used,
                    heap.total
                );

                // Dynamic Slave SH-2 line.
                let (slv_str, slv_col) = status_tag(slave_ok);
                c.set_cursor(33, 3);
                c.set_color(slv_col, Some(panel_bg));
                let _ = write!(c, "{}", slv_str);
                c.set_cursor(2, 4);
                c.set_color(white, Some(panel_bg));
                let _ = write!(
                    c,
                    "CPU:{} OPS:{:06} ACC:{:08X}  ",
                    if is_slv == 1 { "SLV" } else { "???" },
                    ops,
                    acc
                );

                // Dynamic SCSP line.
                let (scsp_str, scsp_col) = status_tag(scsp_ok);
                c.set_cursor(33, 16);
                c.set_color(scsp_col, Some(panel_bg));
                let _ = write!(c, "{}", scsp_str);
                c.set_cursor(2, 17);
                c.set_color(white, Some(panel_bg));
                let _ = write!(
                    c,
                    "440HZ CA:{} TICKS:{:04} [{}] W0:{:04X}",
                    cur_ca, ca_ticks, bar_str, scsp_word0
                );

                // Footer.
                c.set_cursor(1, 25);
                c.set_color(cyan, Some(hud_bg));
                let _ = write!(
                    c,
                    "RTC:{:04}-{:02}-{:02} {:02}:{:02}:{:02}  PASS:{}/5 ",
                    rtc.year, rtc.month, rtc.day, rtc.hour, rtc.minute, rtc.second, pass_count
                );
                c.set_cursor(1, 26);
                c.set_color(white, Some(hud_bg));
                let _ = write!(c, "PURE RUST + LIBYAUL-RS PHASE 3 DEMO  ");
            });
        }

        vdp::sync(Some(&mut cmd_list));
        frame = frame.wrapping_add(1);
    }
}
