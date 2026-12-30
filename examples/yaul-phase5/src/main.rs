#![no_std]
#![no_main]

use core::fmt::Write;
use core::panic::PanicInfo;
use yaul::prelude::*;
use yaul::scsp::m68k::{
    self, DRIVER_MAGIC, DriverError, SoundDriver, Telemetry, VoiceConfig, WaveBank, Waveform,
};
use yaul::vdp2::{BitmapSize, ColorCount, CramMode, Plane, VramBank};
use yaul::{dbgio, mm, smpc, vdp, vdp1, vdp2};

const WAVE_OFFSETS: [u32; 4] = [0x01_0000, 0x02_0000, 0x03_0000, 0x04_0000];
const WAVE_KINDS: [Waveform; 4] = [
    Waveform::Triangle,
    Waveform::Sine,
    Waveform::Square,
    Waveform::Sawtooth,
];
const WAVE_NAMES: [&str; 4] = ["TRI", "SIN", "SQR", "SAW"];
const BASE_PANS: [i8; 4] = [-8, -3, 3, 8];
const BASE_TL: [u8; 4] = [0x14, 0x1C, 0x24, 0x20];
const NOTE_NAMES: [&str; 12] = [
    "C ", "C#", "D ", "D#", "E ", "F ", "F#", "G ", "G#", "A ", "A#", "B ",
];

// 8-step polyphonic chord/arpeggio progression (C -> Am -> F -> G).
const SEQ_NOTES: [[u8; 8]; 4] = [
    [36, 36, 45, 45, 41, 41, 43, 43], // Slot 0: TRI bass
    [60, 64, 60, 64, 57, 60, 59, 62], // Slot 1: SIN pad
    [67, 72, 69, 72, 65, 69, 67, 71], // Slot 2: SQR arp
    [76, 79, 76, 74, 72, 76, 74, 79], // Slot 3: SAW lead
];

const SEQ_INTERVAL_FRAMES: u32 = 24;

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

    // Bank 0 CRAM: NBG0 8bpp HUD palette.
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

    // Layer order: Back (0) < VDP1 sprites (5) < NBG0 HUD (6).
    for reg in 0..8 {
        vdp2::set_sprite_priority(reg, 5);
    }
    vdp2::set_plane_priority(Plane::Nbg0, 6);

    vdp2::clear_bitmap_bank(VramBank::A0, 0);

    // Top HUD band (y = 0..87) and bottom HUD band (y = 184..223); center stays transparent.
    vdp2::fill_bitmap_index(VramBank::A0, 0, 0, 320, 87, 1);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 87, 320, 1, 2);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 184, 320, 1, 3);
    vdp2::fill_bitmap_index(VramBank::A0, 0, 185, 320, 39, 1);

    vdp2::set_bgon(vdp2::BGON_NBG0);
    vdp2::set_solid_back_screen(Rgb1555::from_rgb(2, 4, 8));
    vdp2::set_display(true);
}

fn note_label(midi: u8) -> (&'static str, i8) {
    let idx = (midi % 12) as usize;
    let oct = (midi / 12) as i8 - 1;
    (NOTE_NAMES[idx], oct)
}

fn effective_pan(slot: usize, offset: i8) -> i8 {
    (BASE_PANS[slot] + offset).clamp(-15, 15)
}

fn trigger_voice(
    drv: &mut SoundDriver,
    banks: &[WaveBank; 4],
    slot: usize,
    note: u8,
    pan_offset: i8,
) -> Result<(), DriverError> {
    let cfg = VoiceConfig::for_wave(banks[slot], m68k::note_pitch_128(note))
        .with_pan(effective_pan(slot, pan_offset))
        .with_attenuation(BASE_TL[slot])
        .with_level(7)
        .with_envelope(31, 4, 0, 24)
        .with_looped(true);
    drv.play_voice(slot as u8, &cfg)
}

fn rect_quad(x0: i16, y0: i16, x1: i16, y1: i16) -> [Int16Vec2; 4] {
    [
        Int16Vec2::new(x0, y0),
        Int16Vec2::new(x1, y0),
        Int16Vec2::new(x1, y1),
        Int16Vec2::new(x0, y1),
    ]
}

fn render_hud_error(err: DriverError) -> ! {
    dbgio::with_console(|c| {
        c.set_indexed_mode(VramBank::A0, 2, Some(1));
        c.set_cursor(1, 0);
        let _ = write!(c, "YAUL-RUST PHASE 5: M68K + SCSP MIXER");

        c.set_indexed_mode(VramBank::A0, 7, Some(1));
        c.set_cursor(1, 2);
        let _ = write!(c, "M68K BOOT FAILED: {:?}", err);
    });
    loop {
        vdp::sync(None);
    }
}

fn draw_mixer_bars(
    cmd_list: &mut vdp1::CmdList,
    gourauds: &[vdp1::GouraudHandle; 4],
    telem: &Telemetry,
    voice_env: &[i16; 4],
    pan_offset: i8,
    muted: bool,
) {
    cmd_list.begin_frame(320, 224);

    // Outer hardware panel frame.
    cmd_list.push(vdp1::CommandTable::polygon(
        rect_quad(12, 92, 308, 179),
        Rgb1555::from_rgb(3, 5, 9),
    ));
    cmd_list.push(vdp1::CommandTable::polyline(
        rect_quad(12, 92, 308, 179),
        Rgb1555::from_rgb(10, 18, 24),
    ));

    let bar_colors = [
        Rgb1555::from_rgb(28, 12, 4),
        Rgb1555::from_rgb(6, 22, 30),
        Rgb1555::from_rgb(8, 28, 12),
        Rgb1555::from_rgb(28, 8, 20),
    ];

    let vol_scale = (telem.master_vol as i16) + 1; // 1..=16

    for i in 0..4 {
        let x0: i16 = 28 + (i as i16) * 68;
        let x1: i16 = x0 + 56;
        let well_top: i16 = 98;
        let well_bot: i16 = 154;

        // Meter well background + border.
        cmd_list.push(vdp1::CommandTable::polygon(
            rect_quad(x0, well_top, x1, well_bot),
            Rgb1555::from_rgb(1, 3, 6),
        ));
        cmd_list.push(vdp1::CommandTable::polyline(
            rect_quad(x0, well_top, x1, well_bot),
            Rgb1555::from_rgb(6, 10, 14),
        ));

        let active = !muted && (telem.active_mask & (1u16 << i)) != 0;
        let ca_phase = (telem.slot_ca[i] & 0x03) as i16;

        if active {
            // Animated Gouraud level bar driven by envelope + CA phase + master volume.
            let raw_h = (16 + voice_env[i] + ca_phase * 5).clamp(8, 52);
            let h = ((raw_h * vol_scale) >> 4).clamp(4, 52);
            cmd_list.push(
                vdp1::CommandTable::polygon(
                    rect_quad(x0 + 4, well_bot - 2 - h, x1 - 4, well_bot - 2),
                    bar_colors[i],
                )
                .with_gouraud(gourauds[i]),
            );

            // Moving bright Call Address (CA 0..3) phase block inside the meter well.
            let ca_y = well_bot - 10 - ca_phase * 12;
            cmd_list.push(vdp1::CommandTable::polygon(
                rect_quad(x0 + 6, ca_y, x1 - 6, ca_y + 5),
                Rgb1555::from_rgb(31, 29, 18),
            ));
        }

        // Stereo pan slider rail & indicator dot.
        let pan = effective_pan(i, pan_offset) as i16;
        let track_y: i16 = 160;
        cmd_list.push(vdp1::CommandTable::line(
            Int16Vec2::new(x0 + 2, track_y),
            Int16Vec2::new(x1 - 2, track_y),
            Rgb1555::from_rgb(8, 12, 16),
        ));
        let dot_x = x0 + 2 + ((pan + 15) * 46) / 30;
        cmd_list.push(vdp1::CommandTable::polygon(
            rect_quad(dot_x, track_y - 2, dot_x + 5, track_y + 2),
            if active {
                Rgb1555::WHITE
            } else {
                Rgb1555::from_rgb(10, 10, 12)
            },
        ));
    }

    // Bottom live M68EC000 heartbeat sweep bar driven directly by heartbeat counter.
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

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);
    setup_vdp2();

    // Boot real Motorola 68EC000 sound driver running inside SCSP Sound RAM.
    let mut driver = match SoundDriver::boot() {
        Ok(d) => d,
        Err(e) => render_hud_error(e),
    };

    // Upload 4 distinct 16-bit procedural PCM waveforms into Sound RAM (above driver/mailbox).
    let mut banks = [WaveBank {
        ram_offset: 0,
        loop_samples: 0,
        is_8bit: false,
    }; 4];
    for i in 0..4 {
        banks[i] = m68k::upload_waveform(WAVE_OFFSETS[i], WAVE_KINDS[i]);
    }

    let mut vdp1_vram = vdp1::VramAllocator::new();
    let gourauds = [
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(26, 20, 10),
            vdp1::gouraud_entry(28, 18, 8),
            vdp1::gouraud_entry(16, 8, 4),
            vdp1::gouraud_entry(14, 7, 4),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(10, 26, 28),
            vdp1::gouraud_entry(12, 24, 30),
            vdp1::gouraud_entry(4, 12, 22),
            vdp1::gouraud_entry(4, 10, 20),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(12, 28, 14),
            vdp1::gouraud_entry(14, 28, 12),
            vdp1::gouraud_entry(5, 16, 6),
            vdp1::gouraud_entry(5, 14, 6),
        ]),
        vdp1_vram.upload_gouraud([
            vdp1::gouraud_entry(28, 12, 22),
            vdp1::gouraud_entry(30, 10, 18),
            vdp1::gouraud_entry(16, 6, 12),
            vdp1::gouraud_entry(14, 6, 12),
        ]),
    ];
    let mut cmd_list = vdp1::CmdList::with_capacity(40);

    // Static title and control legend on NBG0.
    dbgio::with_console(|c| {
        c.set_indexed_mode(VramBank::A0, 2, Some(1));
        c.set_cursor(1, 0);
        let _ = write!(c, "YAUL-RUST PHASE 5: M68K + SCSP MIXER");

        c.set_indexed_mode(VramBank::A0, 4, Some(1));
        c.set_cursor(1, 5);
        let _ = write!(c, "CH WAVE NOTE PAN  CA  STATE");

        c.set_indexed_mode(VramBank::A0, 5, Some(1));
        c.set_cursor(1, 25);
        let _ = write!(c, "A/B/C/X:TRIG U/D:VOL L/R:PAN Y:SEQ");
    });

    let mut master_vol: u8 = 15;
    let mut pan_offset: i8 = 0;
    let mut auto_seq = true;
    let mut muted = false;
    let mut step: usize = 0;
    let mut frame: u32 = 0;
    let mut current_notes = [
        SEQ_NOTES[0][0],
        SEQ_NOTES[1][0],
        SEQ_NOTES[2][0],
        SEQ_NOTES[3][0],
    ];
    let mut voice_env: [i16; 4] = [28, 28, 28, 28];
    let mut last_err: Option<DriverError> = None;

    // Immediately trigger all 4 voices so polyphonic activity is visible on frame 0.
    for i in 0..4 {
        if let Err(e) = trigger_voice(&mut driver, &banks, i, current_notes[i], pan_offset) {
            last_err = Some(e);
        }
    }

    loop {
        let pad = smpc::pad(0);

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
                for i in 0..4 {
                    if let Err(e) =
                        trigger_voice(&mut driver, &banks, i, current_notes[i], pan_offset)
                    {
                        last_err = Some(e);
                    }
                    voice_env[i] = 28;
                }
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
        if pad.pressed.contains(PadButtons::LEFT) && pan_offset > -12 {
            pan_offset -= 2;
            for i in 0..4 {
                if let Err(e) =
                    driver.set_voice_mix(i as u8, BASE_TL[i], 7, effective_pan(i, pan_offset))
                {
                    last_err = Some(e);
                }
            }
        }
        if pad.pressed.contains(PadButtons::RIGHT) && pan_offset < 12 {
            pan_offset += 2;
            for i in 0..4 {
                if let Err(e) =
                    driver.set_voice_mix(i as u8, BASE_TL[i], 7, effective_pan(i, pan_offset))
                {
                    last_err = Some(e);
                }
            }
        }

        // Manual per-voice triggers: A/B/C/X -> Slots 0..3.
        let trigger_buttons = [
            PadButtons::A,
            PadButtons::B,
            PadButtons::C,
            PadButtons::X,
        ];
        for (i, &btn) in trigger_buttons.iter().enumerate() {
            if pad.pressed.contains(btn) {
                muted = false;
                if let Err(e) = trigger_voice(&mut driver, &banks, i, current_notes[i], pan_offset)
                {
                    last_err = Some(e);
                }
                voice_env[i] = 30;
            }
        }

        // Auto-sequencer advances chord/arpeggio step every 24 frames.
        if auto_seq && !muted && frame > 0 && (frame % SEQ_INTERVAL_FRAMES) == 0 {
            step = (step + 1) & 7;
            for i in 0..4 {
                current_notes[i] = SEQ_NOTES[i][step];
                if let Err(e) = trigger_voice(&mut driver, &banks, i, current_notes[i], pan_offset)
                {
                    last_err = Some(e);
                }
                voice_env[i] = 28;
            }
        }

        for env in &mut voice_env {
            if *env > 8 {
                *env -= 1;
            }
        }

        let telem = driver.telemetry();
        draw_mixer_bars(&mut cmd_list, &gourauds, &telem, &voice_env, pan_offset, muted);

        // Refresh NBG0 HUD every 4th frame.
        if (frame & 3) == 0 {
            let magic_ok = telem.magic == DRIVER_MAGIC;
            let magic_bytes = telem.magic.to_be_bytes();
            let irqs = vdp::vblank_count();
            let rtc = smpc::rtc();
            let heap_kb = mm::stats().used / 1024;

            dbgio::with_console(|c| {
                c.set_indexed_mode(VramBank::A0, if magic_ok { 6 } else { 7 }, Some(1));
                c.set_cursor(1, 1);
                let _ = write!(
                    c,
                    "M68K:{} MAGIC:{}{}{}{} VER:{:04X} VOL:{:02}",
                    if magic_ok { "PASS" } else { "FAIL" },
                    magic_bytes[0] as char,
                    magic_bytes[1] as char,
                    magic_bytes[2] as char,
                    magic_bytes[3] as char,
                    telem.version,
                    telem.master_vol
                );

                c.set_indexed_mode(VramBank::A0, 3, Some(1));
                c.set_cursor(1, 2);
                let _ = write!(
                    c,
                    "HBEAT:{:08X}  TIMA:{:08X}      ",
                    telem.heartbeat, telem.timer_ticks
                );

                c.set_indexed_mode(VramBank::A0, 4, Some(1));
                c.set_cursor(1, 3);
                let _ = write!(
                    c,
                    "CMDS:{:04}  ACTV:{:04X}  {} ST:{:02} ",
                    telem.cmds_handled,
                    telem.active_mask,
                    if auto_seq { "AUTO" } else { "MAN " },
                    step
                );

                for i in 0..4 {
                    let on = !muted && (telem.active_mask & (1u16 << i)) != 0;
                    let (nname, noct) = note_label(current_notes[i]);
                    let pan = effective_pan(i, pan_offset);
                    let pan_dir = if pan < 0 {
                        'L'
                    } else if pan > 0 {
                        'R'
                    } else {
                        'C'
                    };
                    c.set_indexed_mode(VramBank::A0, if on { 6 } else { 5 }, Some(1));
                    c.set_cursor(1, 6 + i);
                    let _ = write!(
                        c,
                        "S{} {}  {}{} {}{:02}  {:X}   [{}]  ",
                        i,
                        WAVE_NAMES[i],
                        nname,
                        noct,
                        pan_dir,
                        pan.abs(),
                        telem.slot_ca[i],
                        if on { "ON " } else { "OFF" }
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
                    "{}  OP:{:02}  ERR:{}  VDP1:{:02}",
                    if muted { "MUTED  " } else { "PLAYING" },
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
