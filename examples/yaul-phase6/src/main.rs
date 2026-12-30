#![no_std]
#![no_main]

use core::fmt::Write;
use core::panic::PanicInfo;
use yaul::fs::{cdfs, wav};
use yaul::prelude::*;
use yaul::scsp::m68k::{
    self, DRIVER_MAGIC, DriverError, DspPreset, SoundDriver, Telemetry, VoiceConfig, WaveBank,
    Waveform,
};
use yaul::vdp2::{BitmapSize, ColorCount, CramMode, Plane, VramBank};
use yaul::{cd, dbgio, mm, smpc, vdp, vdp1, vdp2};

const CHIME_RAM_OFFSET: u32 = 0x01_0000; // 16-bit 22.05 kHz WAV (~32 KiB)
const BEAT_RAM_OFFSET: u32 = 0x02_8000;  // 8-bit 11.025 kHz WAV (~11 KiB)
const TRI_RAM_OFFSET: u32 = 0x03_8000;   // Synth bass (~32 KiB)
const SAW_RAM_OFFSET: u32 = 0x04_8000;   // Synth lead (~32 KiB)

const SEQ_INTERVAL_FRAMES: u32 = 40;
const BASS_NOTES: [u8; 4] = [36, 45, 41, 43]; // C2, A2, F2, G2
const LEAD_NOTES: [u8; 4] = [64, 67, 65, 71]; // E4, G4, F4, B4

const PRESETS: [DspPreset; 4] = [
    DspPreset::Off,
    DspPreset::StereoEcho,
    DspPreset::HallReverb,
    DspPreset::RoomSlapback,
];

fn preset_name(p: u8) -> &'static str {
    match p & 3 {
        0 => "OFF ",
        1 => "ECHO",
        2 => "HALL",
        _ => "ROOM",
    }
}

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

fn setup_vdp2() {
    vdp2::wait_vblank_in();
    vdp2::set_display(false);

    vdp2::set_cram_mode(CramMode::Mode1Rgb555x2048);
    vdp2::cram_clear();

    vdp2::set_cycle_pattern(VramBank::A0, 0x44FF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::A1, 0xFFFF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B0, 0xFFFF, 0xFFFF);
    vdp2::set_cycle_pattern(VramBank::B1, 0xFFFF, 0xFFFF);

    vdp2::cram_write_palette(
        0,
        &[
            Rgb1555::TRANSPARENT,         // 0: transparent center viewport
            Rgb1555::from_rgb(1, 2, 5),   // 1: HUD dark slate
            Rgb1555::RUST_ORANGE,         // 2: title / accent orange
            Rgb1555::CYAN,                // 3: telemetry cyan
            Rgb1555::from_rgb(31, 24, 6), // 4: gold highlight
            Rgb1555::WHITE,               // 5: crisp white
            Rgb1555::from_rgb(8, 31, 10), // 6: pass / active green
            Rgb1555::from_rgb(31, 8, 8),  // 7: fail / mute red
        ],
    );

    vdp2::configure_bitmap(
        Plane::Nbg0,
        ColorCount::Pal256,
        BitmapSize::Size512x256,
        VramBank::A0,
        0,
    );

    vdp2::set_zoom_reduction(0, 0);
    vdp2::set_nbg0_zoom(Fix16::ONE, Fix16::ONE);
    vdp2::set_nbg0_scroll(0, 0);

    for reg in 0..8 {
        vdp2::set_sprite_priority(reg, 5);
    }
    vdp2::set_plane_priority(Plane::Nbg0, 6);

    vdp2::clear_bitmap_bank(VramBank::A0, 0);

    // Top HUD band (y = 0..87) and bottom HUD band (y = 184..223).
    vdp2::fill_bitmap_index(VramBank::A0, 0, 0, 320, 87, 1);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 87, 320, 1, 2);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 184, 320, 1, 3);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 185, 320, 39, 1);

    vdp2::set_bgon(vdp2::BGON_NBG0);
    vdp2::set_solid_back_screen(Rgb1555::from_rgb(2, 4, 8));
    vdp2::set_display(true);
}

fn rect_quad(x0: i16, y0: i16, x1: i16, y1: i16) -> [Int16Vec2; 4] {
    [
        Int16Vec2::new(x0, y0),
        Int16Vec2::new(x1, y0),
        Int16Vec2::new(x1, y1),
        Int16Vec2::new(x0, y1),
    ]
}

fn scale_vu(val: u16, full_scale: i32, max_h: i16) -> i16 {
    let h = ((val as i32) * (max_h as i32)) / full_scale;
    h.clamp(0, max_h as i32) as i16
}

fn draw_panel(
    cmd_list: &mut vdp1::CmdList,
    gourauds: &[vdp1::GouraudHandle; 6],
    telem: &Telemetry,
    voice_env: &[i16; 4],
    beat_on: bool,
    muted: bool,
) {
    cmd_list.begin_frame(320, 224);

    // Outer hardware panel frame + vertical divider between dry voices and DSP meters.
    cmd_list.push(vdp1::CommandTable::polygon(
        rect_quad(12, 92, 308, 179),
        Rgb1555::from_rgb(3, 5, 9),
    ));
    cmd_list.push(vdp1::CommandTable::polyline(
        rect_quad(12, 92, 308, 179),
        Rgb1555::from_rgb(10, 18, 24),
    ));
    cmd_list.push(vdp1::CommandTable::line(
        Int16Vec2::new(172, 98),
        Int16Vec2::new(172, 160),
        Rgb1555::from_rgb(10, 16, 22),
    ));

    let voice_colors = [
        Rgb1555::from_rgb(28, 14, 4),
        Rgb1555::from_rgb(6, 24, 30),
        Rgb1555::from_rgb(8, 28, 12),
        Rgb1555::from_rgb(28, 8, 22),
    ];
    let well_top: i16 = 98;
    let well_bot: i16 = 154;
    let vol_scale = (telem.master_vol as i16) + 1;

    // Left half: 4 voice channel meters (S0 WAV16, S1 WAV8, S2 TRI, S3 SAW) with CA blocks.
    for i in 0..4 {
        let x0: i16 = 24 + (i as i16) * 36;
        let x1: i16 = x0 + 28;
        cmd_list.push(vdp1::CommandTable::polygon(
            rect_quad(x0, well_top, x1, well_bot),
            Rgb1555::from_rgb(1, 3, 6),
        ));
        cmd_list.push(vdp1::CommandTable::polyline(
            rect_quad(x0, well_top, x1, well_bot),
            Rgb1555::from_rgb(6, 10, 14),
        ));

        let active = !muted && (telem.active_mask & (1u16 << i)) != 0 && (i != 1 || beat_on);
        if active {
            let ca_phase = (telem.slot_ca[i] & 0x03) as i16;
            let raw_h = (16 + voice_env[i] + ca_phase * 5).clamp(8, 52);
            let h = ((raw_h * vol_scale) >> 4).clamp(4, 52);
            cmd_list.push(
                vdp1::CommandTable::polygon(
                    rect_quad(x0 + 3, well_bot - 2 - h, x1 - 3, well_bot - 2),
                    voice_colors[i],
                )
                .with_gouraud(gourauds[i]),
            );
            let ca_y = well_bot - 9 - ca_phase * 12;
            cmd_list.push(vdp1::CommandTable::polygon(
                rect_quad(x0 + 4, ca_y, x1 - 4, ca_y + 4),
                Rgb1555::from_rgb(31, 29, 18),
            ));
        }
    }

    // Right half: Stereo SCSP DSP EFREG Wet L/R VU meters + Ring Buffer activity LED bar.
    let wet_specs: [(i16, i16, u16, i32, Rgb1555, usize, Rgb1555); 3] = [
        (
            186,
            218,
            telem.efreg_peak_l,
            3_200,
            Rgb1555::from_rgb(8, 30, 14),
            4,
            Rgb1555::from_rgb(8, 31, 10),
        ),
        (
            228,
            260,
            telem.efreg_peak_r,
            3_200,
            Rgb1555::from_rgb(30, 22, 6),
            4,
            Rgb1555::from_rgb(31, 24, 6),
        ),
        (
            270,
            294,
            telem.dsp_ring_activity,
            3_200,
            Rgb1555::from_rgb(6, 26, 30),
            5,
            Rgb1555::CYAN,
        ),
    ];

    for &(x0, x1, val, full_scale, color, g_idx, tick_col) in &wet_specs {
        cmd_list.push(vdp1::CommandTable::polygon(
            rect_quad(x0, well_top, x1, well_bot),
            Rgb1555::from_rgb(1, 3, 6),
        ));
        cmd_list.push(vdp1::CommandTable::polyline(
            rect_quad(x0, well_top, x1, well_bot),
            Rgb1555::from_rgb(8, 14, 18),
        ));
        let h = scale_vu(val, full_scale, 52);
        if h > 0 {
            let bar_col = if h > 42 {
                Rgb1555::from_rgb(31, 10, 6)
            } else {
                color
            };
            cmd_list.push(
                vdp1::CommandTable::polygon(
                    rect_quad(x0 + 3, well_bot - 2 - h, x1 - 3, well_bot - 2),
                    bar_col,
                )
                .with_gouraud(gourauds[g_idx]),
            );
        }
        cmd_list.push(vdp1::CommandTable::polygon(
            rect_quad(x0 + 2, 158, x1 - 2, 161),
            tick_col,
        ));
    }

    // Overflow-free live M68EC000 heartbeat sweep bar.
    let hb_x0: i16 = 24;
    let hb_x1: i16 = 296;
    cmd_list.push(vdp1::CommandTable::polygon(
        rect_quad(hb_x0, 167, hb_x1, 174),
        Rgb1555::from_rgb(1, 3, 6),
    ));
    let phase = ((telem.heartbeat >> 12) & 0xFF) as i16;
    let fill_w = 8 + phase;
    let head_x = hb_x0 + 2 + fill_w;
    cmd_list.push(
        vdp1::CommandTable::polygon(
            rect_quad(hb_x0 + 2, 168, head_x, 173),
            Rgb1555::CYAN,
        )
        .with_gouraud(gourauds[1]),
    );
    cmd_list.push(vdp1::CommandTable::polygon(
        rect_quad(head_x - 6, 168, head_x, 173),
        Rgb1555::RUST_ORANGE,
    ));

    cmd_list.finish();
}

fn render_fatal(title: &str, msg: &str) -> ! {
    dbgio::with_console(|c| {
        c.set_indexed_mode(VramBank::A0, 2, Some(1));
        c.set_cursor(1, 0);
        let _ = write!(c, "{}", title);
        c.set_indexed_mode(VramBank::A0, 7, Some(1));
        c.set_cursor(1, 2);
        let _ = write!(c, "{}", msg);
    });
    loop {
        vdp::sync(None);
    }
}

fn play_chime(drv: &mut SoundDriver, bank: WaveBank, pitch: u16) -> Result<(), DriverError> {
    let cfg = VoiceConfig::for_wave(bank, pitch)
        .with_pan(-6)
        .with_attenuation(0x10)
        .with_level(7)
        .with_envelope(31, 0, 0, 24)
        .with_looped(false)
        .with_dsp_send(0, 7);
    drv.play_voice(0, &cfg)
}

fn play_beat(drv: &mut SoundDriver, bank: WaveBank, pitch: u16) -> Result<(), DriverError> {
    let cfg = VoiceConfig::for_wave(bank, pitch)
        .with_pan(6)
        .with_attenuation(0x18)
        .with_level(7)
        .with_envelope(31, 0, 0, 31)
        .with_looped(true)
        .with_dsp_send(1, 6);
    drv.play_voice(1, &cfg)
}

fn play_synth(
    drv: &mut SoundDriver,
    slot: u8,
    bank: WaveBank,
    note: u8,
    pan: i8,
    tl: u8,
    dsp_ch: u8,
    dsp_lvl: u8,
) -> Result<(), DriverError> {
    let cfg = VoiceConfig::for_wave(bank, m68k::note_pitch_128(note))
        .with_pan(pan)
        .with_attenuation(tl)
        .with_level(6)
        .with_envelope(31, 6, 0, 24)
        .with_looped(true)
        .with_dsp_send(dsp_ch, dsp_lvl);
    drv.play_voice(slot, &cfg)
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);
    setup_vdp2();

    // 1. Initialize CD-Block and read real RIFF/WAVE assets from ISO9660 disc.
    let cd_ok = cd::init().is_ok();
    let chime_wav = if cd_ok {
        match cdfs::read_file("CHIME.WAV") {
            Ok(bytes) => wav::upload_to_scsp(&bytes, CHIME_RAM_OFFSET).ok(),
            Err(_) => None,
        }
    } else {
        None
    };
    let beat_wav = if cd_ok {
        match cdfs::read_file("BEAT.WAV") {
            Ok(bytes) => wav::upload_to_scsp(&bytes, BEAT_RAM_OFFSET).ok(),
            Err(_) => None,
        }
    } else {
        None
    };

    let (chime, beat) = match (chime_wav, beat_wav) {
        (Some(c), Some(b)) => (c, b),
        _ => render_fatal("YAUL-RS PHASE 6: SCSP DSP + CDFS WAV", "CD/WAV LOAD FAILED"),
    };

    // 2. Upload 2 procedural synth accompaniment waveforms below DSP ring buffer.
    let tri_bank = m68k::upload_waveform(TRI_RAM_OFFSET, Waveform::Triangle);
    let saw_bank = m68k::upload_waveform(SAW_RAM_OFFSET, Waveform::Sawtooth);

    // 3. Boot Motorola 68EC000 sound driver with built-in 24-step SCSP DSP reverb/echo.
    let mut driver = match SoundDriver::boot() {
        Ok(d) => d,
        Err(_) => render_fatal("YAUL-RS PHASE 6: SCSP DSP + CDFS WAV", "M68K BOOT TIMEOUT"),
    };

    let mut vdp1_vram = vdp1::VramAllocator::new();
    let gourauds = [
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(26, 20, 10),
            vdp1::gouraud_entry(28, 18, 8),
            vdp1::gouraud_entry(14, 7, 4),
            vdp1::gouraud_entry(14, 7, 4),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(10, 26, 28),
            vdp1::gouraud_entry(12, 24, 30),
            vdp1::gouraud_entry(4, 10, 20),
            vdp1::gouraud_entry(4, 10, 20),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(12, 28, 14),
            vdp1::gouraud_entry(14, 28, 12),
            vdp1::gouraud_entry(5, 14, 6),
            vdp1::gouraud_entry(5, 14, 6),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(28, 12, 22),
            vdp1::gouraud_entry(30, 10, 18),
            vdp1::gouraud_entry(14, 6, 12),
            vdp1::gouraud_entry(14, 6, 12),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(26, 30, 12),
            vdp1::gouraud_entry(26, 30, 12),
            vdp1::gouraud_entry(8, 22, 8),
            vdp1::gouraud_entry(8, 22, 8),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(24, 28, 30),
            vdp1::gouraud_entry(24, 28, 30),
            vdp1::gouraud_entry(6, 16, 22),
            vdp1::gouraud_entry(6, 16, 22),
        ]),
    ];
    let mut cmd_list = vdp1::CmdList::with_capacity(48);

    // Static top title, CD/WAV status, and bottom control legend on NBG0.
    dbgio::with_console(|c| {
        c.set_indexed_mode(VramBank::A0, 2, Some(1));
        c.set_cursor(1, 0);
        let _ = write!(c, "YAUL-RS PHASE 6: SCSP DSP + CDFS WAV");

        c.set_indexed_mode(VramBank::A0, 6, Some(1));
        c.set_cursor(1, 1);
        let _ = write!(
            c,
            "CD:PASS CHIME:{}B/{}K BEAT:{}B/{}K",
            chime.info.bits_per_sample,
            chime.info.sample_rate / 1000,
            beat.info.bits_per_sample,
            beat.info.sample_rate / 1000
        );

        c.set_indexed_mode(VramBank::A0, 5, Some(1));
        c.set_cursor(1, 25);
        let _ = write!(c, "A:CHIME B:BEAT X:DSP LR:WET UD:VOL");
    });

    let mut preset_idx: usize = 2; // Start on HallReverb so DSP is active immediately.
    let mut wet_level: u8 = 6;
    let mut master_vol: u8 = 15;
    let mut beat_on = true;
    let mut auto_seq = true;
    let mut muted = false;
    let mut step: usize = 0;
    let mut frame: u32 = 0;
    let mut voice_env: [i16; 4] = [28, 26, 24, 24];
    let mut last_err: Option<DriverError> = None;

    if let Err(e) = driver.set_dsp_preset(PRESETS[preset_idx], wet_level) {
        last_err = Some(e);
    }
    if let Err(e) = play_chime(&mut driver, chime.bank, chime.pitch_word) {
        last_err = Some(e);
    }
    if let Err(e) = play_beat(&mut driver, beat.bank, beat.pitch_word) {
        last_err = Some(e);
    }
    if let Err(e) = play_synth(&mut driver, 2, tri_bank, BASS_NOTES[0], -4, 0x1A, 0, 5) {
        last_err = Some(e);
    }
    if let Err(e) = play_synth(&mut driver, 3, saw_bank, LEAD_NOTES[0], 4, 0x24, 1, 7) {
        last_err = Some(e);
    }

    loop {
        let pad = smpc::pad(0);

        if pad.pressed.contains(PadButtons::A) {
            muted = false;
            if let Err(e) = play_chime(&mut driver, chime.bank, chime.pitch_word) {
                last_err = Some(e);
            }
            voice_env[0] = 30;
        }
        if pad.pressed.contains(PadButtons::B) {
            beat_on = !beat_on;
            let res = if beat_on {
                play_beat(&mut driver, beat.bank, beat.pitch_word)
            } else {
                driver.stop_voice(1)
            };
            if let Err(e) = res {
                last_err = Some(e);
            }
            if beat_on {
                voice_env[1] = 28;
            }
        }
        if pad.pressed.contains(PadButtons::X) {
            preset_idx = (preset_idx + 1) & 3;
            if let Err(e) = driver.set_dsp_preset(PRESETS[preset_idx], wet_level) {
                last_err = Some(e);
            }
        }
        if pad.pressed.contains(PadButtons::L) && wet_level > 0 {
            wet_level -= 1;
            if let Err(e) = driver.set_dsp_preset(PRESETS[preset_idx], wet_level) {
                last_err = Some(e);
            }
        }
        if pad.pressed.contains(PadButtons::R) && wet_level < 7 {
            wet_level += 1;
            if let Err(e) = driver.set_dsp_preset(PRESETS[preset_idx], wet_level) {
                last_err = Some(e);
            }
        }
        if pad.pressed.contains(PadButtons::UP) && master_vol < 15 {
            master_vol += 1;
            if let Err(e) = driver.set_master_volume(master_vol) {
                last_err = Some(e);
            }
        }
        if pad.pressed.contains(PadButtons::DOWN) && master_vol > 0 {
            master_vol -= 1;
            if let Err(e) = driver.set_master_volume(master_vol) {
                last_err = Some(e);
            }
        }
        if pad.pressed.contains(PadButtons::Y) {
            auto_seq = !auto_seq;
        }
        if pad.pressed.contains(PadButtons::START) {
            muted = !muted;
            if muted {
                if let Err(e) = driver.stop_all() {
                    last_err = Some(e);
                }
                voice_env = [0; 4];
            } else {
                let _ = play_chime(&mut driver, chime.bank, chime.pitch_word);
                if beat_on {
                    let _ = play_beat(&mut driver, beat.bank, beat.pitch_word);
                }
                let _ = play_synth(
                    &mut driver,
                    2,
                    tri_bank,
                    BASS_NOTES[step],
                    -4,
                    0x1A,
                    0,
                    5,
                );
                let _ = play_synth(
                    &mut driver,
                    3,
                    saw_bank,
                    LEAD_NOTES[step],
                    4,
                    0x24,
                    1,
                    7,
                );
                voice_env = [28, 26, 24, 24];
            }
        }

        if auto_seq && !muted && frame > 0 && (frame % SEQ_INTERVAL_FRAMES) == 0 {
            step = (step + 1) & 3;
            if let Err(e) = play_chime(&mut driver, chime.bank, chime.pitch_word) {
                last_err = Some(e);
            }
            if let Err(e) = play_synth(
                &mut driver,
                2,
                tri_bank,
                BASS_NOTES[step],
                -4,
                0x1A,
                0,
                5,
            ) {
                last_err = Some(e);
            }
            if let Err(e) = play_synth(
                &mut driver,
                3,
                saw_bank,
                LEAD_NOTES[step],
                4,
                0x24,
                1,
                7,
            ) {
                last_err = Some(e);
            }
            voice_env[0] = 30;
            voice_env[2] = 26;
            voice_env[3] = 26;
        }

        for env in &mut voice_env {
            if *env > 8 {
                *env -= 1;
            }
        }

        let telem = driver.telemetry();
        draw_panel(&mut cmd_list, &gourauds, &telem, &voice_env, beat_on, muted);

        if (frame & 3) == 0 {
            let magic_ok = telem.magic == DRIVER_MAGIC;
            let irqs = vdp::vblank_count();
            let rtc = smpc::rtc();
            let heap_kb = mm::stats().used / 1024;

            dbgio::with_console(|c| {
                c.set_indexed_mode(VramBank::A0, if magic_ok { 3 } else { 7 }, Some(1));
                c.set_cursor(1, 2);
                let _ = write!(
                    c,
                    "M68K:{} HBEAT:{:08X} TIMA:{:04X}    ",
                    if magic_ok { "PASS" } else { "FAIL" },
                    telem.heartbeat,
                    telem.timer_ticks & 0xFFFF
                );

                c.set_indexed_mode(VramBank::A0, 4, Some(1));
                c.set_cursor(1, 3);
                let _ = write!(
                    c,
                    "DSP:{} WET:{} RING:{:04X} CMDS:{:04}   ",
                    preset_name(telem.dsp_preset),
                    telem.dsp_wet_level,
                    telem.dsp_ring_activity,
                    telem.cmds_handled
                );

                c.set_indexed_mode(VramBank::A0, 3, Some(1));
                c.set_cursor(1, 4);
                let _ = write!(
                    c,
                    "EFREG L:{:04X} R:{:04X} ACTV:{:04X} VOL:{:02}",
                    telem.efreg_peak_l,
                    telem.efreg_peak_r,
                    telem.active_mask,
                    telem.master_vol
                );

                let labels = [
                    "S0 WAV16 22K ",
                    "S1 WAV8  11K ",
                    "S2 TRI   BASS",
                    "S3 SAW   LEAD",
                ];
                for i in 0..4 {
                    let on = !muted
                        && (telem.active_mask & (1u16 << i)) != 0
                        && (i != 1 || beat_on);
                    c.set_indexed_mode(VramBank::A0, if on { 6 } else { 5 }, Some(1));
                    c.set_cursor(1, 6 + i);
                    let _ = write!(
                        c,
                        "{}  CA:{:X} [{}] DSP:{}",
                        labels[i],
                        telem.slot_ca[i],
                        if on { "ON " } else { "OFF" },
                        if (i & 1) == 0 { "L" } else { "R" }
                    );
                }

                c.set_indexed_mode(VramBank::A0, 3, Some(1));
                c.set_cursor(1, 24);
                let _ = write!(
                    c,
                    "IRQ:{:06} RTC:{:02}:{:02}:{:02} HEAP:{:03}KB",
                    irqs, rtc.hour, rtc.minute, rtc.second, heap_kb
                );

                c.set_indexed_mode(
                    VramBank::A0,
                    if last_err.is_some() { 7 } else { 4 },
                    Some(1),
                );
                c.set_cursor(1, 26);
                let err_txt = match last_err {
                    None => "NONE",
                    Some(DriverError::BootTimeout) => "BOOT",
                    Some(DriverError::CommandTimeout) => "TMO ",
                    Some(DriverError::InvalidSlot) => "SLOT",
                };
                let _ = write!(
                    c,
                    "{} {} OP:{:02} ERR:{} VDP1:{:02}",
                    if muted { "MUTED  " } else { "PLAYING" },
                    if auto_seq { "AUT" } else { "MAN" },
                    telem.last_opcode,
                    err_txt,
                    cmd_list.len()
                );
            });
        }

        vdp::sync(Some(&mut cmd_list));
        frame = frame.wrapping_add(1);
    }
}
