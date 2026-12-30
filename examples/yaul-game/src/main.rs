#![no_std]
#![no_main]

extern crate alloc;

mod assets;
mod audio;

use assets::{RP_TABLE_OFFSET, Sprites};
use audio::GameAudio;
use core::fmt::Write;
use core::panic::PanicInfo;
use yaul::bup::{self, BackupRam, Device, DirEntry, Language, WriteMode};
use yaul::game::{Aabb, AnimTimer, FlashTimer, Rng32};
use yaul::prelude::*;
use yaul::vdp1::ZoomPoint;
use yaul::vdp2::{ColorOffsetReg, Plane, RotationParams, VramBank};
use yaul::{dbgio, smpc, vdp, vdp1, vdp2};

const MAX_PBULLETS: usize = 16;
const MAX_ENEMIES: usize = 12;
const MAX_EBULLETS: usize = 16;
const MAX_EXPLOSIONS: usize = 10;
const MAX_GEMS: usize = 6;
const VDP1_CMD_CAP: usize = 160;
const BUP_SAVE_NAME: &str = "STARBLAD";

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

#[derive(Copy, Clone, Eq, PartialEq)]
enum GameMode {
    Attract,
    Playing,
    GameOver,
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum EnemyKind {
    Drone,
    Fighter,
    Cruiser,
}

#[derive(Copy, Clone)]
struct Player {
    x: i16,
    y: i16,
    vx: i16,
    lives: u8,
    power: u8,
    invuln: u8,
    fire_cd: u8,
    shield_cd: u8,
    shield_ticks: u8,
}

#[derive(Copy, Clone)]
struct Bullet {
    active: bool,
    x: i16,
    y: i16,
    vx: i16,
    vy: i16,
}

impl Bullet {
    const EMPTY: Self = Self {
        active: false,
        x: 0,
        y: 0,
        vx: 0,
        vy: 0,
    };
}

#[derive(Copy, Clone)]
struct Enemy {
    active: bool,
    kind: EnemyKind,
    x: i16,
    y: i16,
    base_x: i16,
    vy: i16,
    hp: i16,
    max_hp: i16,
    phase: u8,
    fire_cd: u8,
}

impl Enemy {
    const EMPTY: Self = Self {
        active: false,
        kind: EnemyKind::Drone,
        x: 0,
        y: 0,
        base_x: 0,
        vy: 1,
        hp: 1,
        max_hp: 1,
        phase: 0,
        fire_cd: 40,
    };

    const fn half_extents(&self) -> (i16, i16) {
        match self.kind {
            EnemyKind::Cruiser => (14, 13),
            _ => (7, 7),
        }
    }
}

#[derive(Copy, Clone)]
struct Explosion {
    active: bool,
    x: i16,
    y: i16,
    anim: AnimTimer,
}

impl Explosion {
    const EMPTY: Self = Self {
        active: false,
        x: 0,
        y: 0,
        anim: AnimTimer::new(3, 4, false),
    };
}

#[derive(Copy, Clone)]
struct Gem {
    active: bool,
    x: i16,
    y: i16,
    phase: u8,
}

impl Gem {
    const EMPTY: Self = Self {
        active: false,
        x: 0,
        y: 0,
        phase: 0,
    };
}

struct SaveData {
    hi_score: u32,
    plays: u32,
}

fn load_save(bup: &mut BackupRam) -> (bool, SaveData) {
    if !bup.is_connected(Device::Internal) {
        return (false, SaveData { hi_score: 1000, plays: 0 });
    }
    let (st, _) = bup.stat(Device::Internal, 8);
    if st == bup::Status::Unformat && bup.format(Device::Internal) != bup::Status::Ok {
        return (false, SaveData { hi_score: 1000, plays: 0 });
    }
    let mut buf = [0u8; 8];
    let data = if bup.read(Device::Internal, BUP_SAVE_NAME, &mut buf) == bup::Status::Ok {
        let hi = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]).max(1000);
        let plays = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        SaveData { hi_score: hi, plays }
    } else {
        SaveData { hi_score: 1000, plays: 0 }
    };
    let next = SaveData {
        hi_score: data.hi_score,
        plays: data.plays.wrapping_add(1),
    };
    let ok = write_save(bup, &next);
    (ok, next)
}

fn write_save(bup: &mut BackupRam, data: &SaveData) -> bool {
    let mut buf = [0u8; 8];
    buf[0..4].copy_from_slice(&data.hi_score.to_be_bytes());
    buf[4..8].copy_from_slice(&data.plays.to_be_bytes());
    let mut entry = DirEntry::new(BUP_SAVE_NAME, "STARBLADE", Language::English, 8);
    bup.write(Device::Internal, &mut entry, &buf, WriteMode::Overwrite) == bup::Status::Ok
        && bup.verify(Device::Internal, BUP_SAVE_NAME, &buf) == bup::Status::Ok
}

#[inline(always)]
fn push_safe(list: &mut vdp1::CmdList, cmd: vdp1::CommandTable) {
    if list.len() + 2 < VDP1_CMD_CAP {
        list.push(cmd);
    }
}

#[inline(always)]
fn rect_quad(x0: i16, y0: i16, x1: i16, y1: i16) -> [Int16Vec2; 4] {
    [
        Int16Vec2::new(x0, y0),
        Int16Vec2::new(x1, y0),
        Int16Vec2::new(x1, y1),
        Int16Vec2::new(x0, y1),
    ]
}

fn spawn_enemy(
    enemies: &mut [Enemy; MAX_ENEMIES],
    kind: EnemyKind,
    x: i16,
    y: i16,
    vy: i16,
    phase: u8,
) {
    for e in enemies.iter_mut() {
        if !e.active {
            let max_hp = match kind {
                EnemyKind::Drone => 1,
                EnemyKind::Fighter => 2,
                EnemyKind::Cruiser => 10,
            };
            *e = Enemy {
                active: true,
                kind,
                x,
                y,
                base_x: x,
                vy,
                hp: max_hp,
                max_hp,
                phase,
                fire_cd: 36 + (phase & 31),
            };
            return;
        }
    }
}

fn spawn_wave(enemies: &mut [Enemy; MAX_ENEMIES], wave: u32, rng: &mut Rng32) {
    // Classic V-formation of Drones plus Fighters and periodic Heavy Cruisers.
    let cx = rng.range_i16(96, 224);
    for i in -2i16..=2 {
        let x = (cx + i * 30).clamp(28, 292);
        let y = 26 - i.abs() * 14;
        spawn_enemy(enemies, EnemyKind::Drone, x, y, 2, (i * 24) as u8);
    }
    spawn_enemy(enemies, EnemyKind::Fighter, 64, 18, 1, 0);
    spawn_enemy(enemies, EnemyKind::Fighter, 256, 18, 1, 128);
    if (wave & 1) == 0 {
        let bx = rng.range_i16(80, 240);
        spawn_enemy(enemies, EnemyKind::Cruiser, bx, 12, 1, 64);
    }
}

fn spawn_explosion(explosions: &mut [Explosion; MAX_EXPLOSIONS], x: i16, y: i16) {
    for ex in explosions.iter_mut() {
        if !ex.active {
            *ex = Explosion {
                active: true,
                x,
                y,
                anim: AnimTimer::new(3, 4, false),
            };
            return;
        }
    }
}

fn spawn_gem(gems: &mut [Gem; MAX_GEMS], x: i16, y: i16) {
    for g in gems.iter_mut() {
        if !g.active {
            *g = Gem {
                active: true,
                x,
                y,
                phase: 0,
            };
            return;
        }
    }
}

fn fire_player(bullets: &mut [Bullet; MAX_PBULLETS], player: &Player) {
    let offsets: &[(i16, i16, i16)] = match player.power {
        1 => &[(0, -8, 0)],
        2 => &[(-6, -6, 0), (6, -6, 0)],
        _ => &[(0, -9, 0), (-9, -4, -1), (9, -4, 1)],
    };
    for &(dx, dy, vx) in offsets {
        for b in bullets.iter_mut() {
            if !b.active {
                *b = Bullet {
                    active: true,
                    x: player.x + dx,
                    y: player.y + dy,
                    vx,
                    vy: -6,
                };
                break;
            }
        }
    }
}

fn fire_enemy(ebullets: &mut [Bullet; MAX_EBULLETS], x: i16, y: i16, px: i16, vx_bias: i16) {
    for b in ebullets.iter_mut() {
        if !b.active {
            let dx = (px - x).clamp(-64, 64);
            let aim = if dx > 20 {
                1
            } else if dx < -20 {
                -1
            } else {
                0
            };
            *b = Bullet {
                active: true,
                x,
                y,
                vx: aim + vx_bias,
                vy: 3,
            };
            return;
        }
    }
}

fn ai_steer(
    player: &Player,
    enemies: &[Enemy; MAX_ENEMIES],
    ebullets: &[Bullet; MAX_EBULLETS],
    gems: &[Gem; MAX_GEMS],
) -> (i16, i16, bool) {
    let mut target_x = 160i16;
    let mut found_gem = false;

    for g in gems.iter() {
        if g.active && g.y > 40 && g.y < player.y + 8 {
            target_x = g.x;
            found_gem = true;
            break;
        }
    }

    if !found_gem {
        let mut best_y = -100i16;
        for e in enemies.iter() {
            if e.active && e.y > best_y && e.y < 165 {
                best_y = e.y;
                target_x = e.x;
            }
        }
    }

    let mut dx = 0i16;
    if target_x < player.x - 5 {
        dx = -3;
    } else if target_x > player.x + 5 {
        dx = 3;
    }

    // Dodge incoming enemy bullets when inside danger window.
    for b in ebullets.iter() {
        if b.active {
            let bdx = b.x - player.x;
            let bdy = player.y - b.y;
            if bdx.abs() < 22 && (-8..=44).contains(&bdy) {
                dx = if bdx >= 0 { -3 } else { 3 };
                break;
            }
        }
    }

    let dy = if player.y > 176 {
        -2
    } else if player.y < 162 {
        2
    } else {
        0
    };

    (dx, dy, true)
}

fn reset_run(
    player: &mut Player,
    pbullets: &mut [Bullet; MAX_PBULLETS],
    enemies: &mut [Enemy; MAX_ENEMIES],
    ebullets: &mut [Bullet; MAX_EBULLETS],
    explosions: &mut [Explosion; MAX_EXPLOSIONS],
    gems: &mut [Gem; MAX_GEMS],
    rng: &mut Rng32,
) -> (u32, u32, u16) {
    *player = Player {
        x: 160,
        y: 170,
        vx: 0,
        lives: 3,
        power: 2,
        invuln: 45,
        fire_cd: 0,
        shield_cd: 0,
        shield_ticks: 0,
    };
    *pbullets = [Bullet::EMPTY; MAX_PBULLETS];
    *enemies = [Enemy::EMPTY; MAX_ENEMIES];
    *ebullets = [Bullet::EMPTY; MAX_EBULLETS];
    *explosions = [Explosion::EMPTY; MAX_EXPLOSIONS];
    *gems = [Gem::EMPTY; MAX_GEMS];
    spawn_wave(enemies, 1, rng);
    (0, 1, 140)
}

fn render_sprites(
    cmd_list: &mut vdp1::CmdList,
    sprites: &Sprites,
    player: &Player,
    pbullets: &[Bullet; MAX_PBULLETS],
    enemies: &[Enemy; MAX_ENEMIES],
    ebullets: &[Bullet; MAX_EBULLETS],
    explosions: &[Explosion; MAX_EXPLOSIONS],
    gems: &[Gem; MAX_GEMS],
    frame: u32,
) {
    cmd_list.begin_frame(320, 224);

    // Gems drawn with hardware ZoomPoint::Center pulsing scale.
    for g in gems.iter() {
        if g.active {
            let sz = 12 + (((Fix16::sin(g.phase).0) >> 14) as i16);
            push_safe(
                cmd_list,
                vdp1::CommandTable::scaled_sprite_zoom(
                    Int16Vec2::new(g.x, g.y),
                    sz.clamp(10, 20),
                    sz.clamp(10, 20),
                    ZoomPoint::Center,
                    sprites.gem,
                    vdp1::Flip::None,
                ),
            );
        }
    }

    // Player hardware shadow + thruster + banked CLUT16 starfighter + Mesh shield.
    let show_player = (player.invuln == 0) || ((frame & 2) == 0);
    if show_player {
        push_safe(
            cmd_list,
            vdp1::CommandTable::polygon(
                rect_quad(player.x - 5, player.y + 1, player.x + 11, player.y + 13),
                Rgb1555::BLACK,
            )
            .with_shadow(),
        );
        let flame = 5 + ((frame & 3) as i16);
        push_safe(
            cmd_list,
            vdp1::CommandTable::polygon(
                rect_quad(player.x - 2, player.y + 6, player.x + 2, player.y + 6 + flame),
                Rgb1555::RUST_ORANGE,
            )
            .with_gouraud(sprites.gouraud_fire),
        );
        let ship_tex = if player.vx < 0 {
            sprites.player_left
        } else if player.vx > 0 {
            sprites.player_right
        } else {
            sprites.player_center
        };
        push_safe(
            cmd_list,
            vdp1::CommandTable::normal_sprite_clut16(
                Int16Vec2::new(player.x - 8, player.y - 8),
                ship_tex,
                sprites.clut,
                vdp1::Flip::None,
            ),
        );
    }
    if player.shield_ticks > 0 {
        push_safe(
            cmd_list,
            vdp1::CommandTable::polygon(
                rect_quad(player.x - 13, player.y - 13, player.x + 13, player.y + 13),
                Rgb1555::CYAN,
            )
            .with_mesh(true)
            .with_gouraud(sprites.gouraud_cyan),
        );
    }

    // Player plasma bolts.
    for b in pbullets.iter() {
        if b.active {
            push_safe(
                cmd_list,
                vdp1::CommandTable::polygon(
                    rect_quad(b.x - 1, b.y - 5, b.x + 2, b.y + 3),
                    Rgb1555::WHITE,
                )
                .with_gouraud(sprites.gouraud_cyan),
            );
        }
    }

    // Enemies (Drone / Fighter / 32x32 Heavy Cruiser with HP bar).
    for e in enemies.iter() {
        if !e.active {
            continue;
        }
        match e.kind {
            EnemyKind::Drone => push_safe(
                cmd_list,
                vdp1::CommandTable::normal_sprite_clut16(
                    Int16Vec2::new(e.x - 8, e.y - 8),
                    sprites.drone,
                    sprites.clut,
                    vdp1::Flip::None,
                ),
            ),
            EnemyKind::Fighter => push_safe(
                cmd_list,
                vdp1::CommandTable::normal_sprite_clut16(
                    Int16Vec2::new(e.x - 8, e.y - 8),
                    sprites.fighter,
                    sprites.clut,
                    vdp1::Flip::None,
                ),
            ),
            EnemyKind::Cruiser => {
                push_safe(
                    cmd_list,
                    vdp1::CommandTable::normal_sprite(
                        Int16Vec2::new(e.x - 16, e.y - 16),
                        sprites.cruiser,
                        vdp1::Flip::None,
                    ),
                );
                let bar_w = ((e.hp as i32) * 28 / (e.max_hp as i32)).clamp(2, 28) as i16;
                push_safe(
                    cmd_list,
                    vdp1::CommandTable::polygon(
                        rect_quad(e.x - 14, e.y - 20, e.x + 14, e.y - 17),
                        Rgb1555::from_rgb(8, 4, 6),
                    ),
                );
                push_safe(
                    cmd_list,
                    vdp1::CommandTable::polygon(
                        rect_quad(e.x - 14, e.y - 20, e.x - 14 + bar_w, e.y - 17),
                        Rgb1555::from_rgb(31, 10, 6),
                    ),
                );
            }
        }
    }

    // Enemy plasma orbs.
    for b in ebullets.iter() {
        if b.active {
            push_safe(
                cmd_list,
                vdp1::CommandTable::polygon(
                    rect_quad(b.x - 2, b.y - 2, b.x + 3, b.y + 3),
                    Rgb1555::from_rgb(31, 8, 28),
                ),
            );
        }
    }

    // 3-frame animated explosions.
    for ex in explosions.iter() {
        if ex.active {
            let f = (ex.anim.frame() as usize).min(2);
            push_safe(
                cmd_list,
                vdp1::CommandTable::normal_sprite_clut16(
                    Int16Vec2::new(ex.x - 8, ex.y - 8),
                    sprites.boom[f],
                    sprites.clut,
                    vdp1::Flip::None,
                ),
            );
        }
    }

    cmd_list.finish();
}

#[unsafe(no_mangle)]
pub extern "C" fn saturn_main() -> ! {
    yaul::init(Resolution::Res320x224);
    assets::setup_vdp2();

    let mut bup_ram = BackupRam::init();
    let (bup_ok, mut save) = load_save(&mut bup_ram);

    let mut audio = GameAudio::init();

    let mut vdp1_vram = vdp1::VramAllocator::new();
    let sprites = assets::upload_sprites(&mut vdp1_vram);
    let mut cmd_list = vdp1::CmdList::with_capacity(VDP1_CMD_CAP);

    let mut rng = Rng32::new(0x57A1_B1AD);
    let mut mode = GameMode::Attract;
    let mut player = Player {
        x: 160,
        y: 170,
        vx: 0,
        lives: 3,
        power: 2,
        invuln: 0,
        fire_cd: 0,
        shield_cd: 0,
        shield_ticks: 0,
    };
    let mut pbullets = [Bullet::EMPTY; MAX_PBULLETS];
    let mut enemies = [Enemy::EMPTY; MAX_ENEMIES];
    let mut ebullets = [Bullet::EMPTY; MAX_EBULLETS];
    let mut explosions = [Explosion::EMPTY; MAX_EXPLOSIONS];
    let mut gems = [Gem::EMPTY; MAX_GEMS];
    let (mut score, mut wave, mut next_wave_ticks) = reset_run(
        &mut player,
        &mut pbullets,
        &mut enemies,
        &mut ebullets,
        &mut explosions,
        &mut gems,
        &mut rng,
    );

    let mut flash = FlashTimer::new();
    let mut game_over_ticks: u16 = 0;
    let mut rbg_bank: i16 = 0;
    let mut frame: u32 = 0;

    loop {
        let pad = smpc::pad(0);

        if pad.pressed.contains(PadButtons::X) {
            audio.cycle_dsp();
        }

        let (move_dx, move_dy, want_fire) = match mode {
            GameMode::Attract => {
                if pad.pressed.contains(PadButtons::START)
                    || pad.pressed.contains(PadButtons::A)
                    || pad.pressed.contains(PadButtons::B)
                    || pad.pressed.contains(PadButtons::C)
                {
                    mode = GameMode::Playing;
                    let (s, w, nt) = reset_run(
                        &mut player,
                        &mut pbullets,
                        &mut enemies,
                        &mut ebullets,
                        &mut explosions,
                        &mut gems,
                        &mut rng,
                    );
                    score = s;
                    wave = w;
                    next_wave_ticks = nt;
                }
                ai_steer(&player, &enemies, &ebullets, &gems)
            }
            GameMode::Playing => {
                if pad.pressed.contains(PadButtons::Y) {
                    mode = GameMode::Attract;
                }
                if pad.pressed.contains(PadButtons::B) && player.shield_cd == 0 {
                    player.shield_ticks = 60;
                    player.shield_cd = 240;
                    for b in ebullets.iter_mut() {
                        if b.active && (b.x - player.x).abs() < 48 && (b.y - player.y).abs() < 48 {
                            b.active = false;
                        }
                    }
                    audio.play_pickup();
                }
                let mut dx = 0i16;
                let mut dy = 0i16;
                if pad.held.contains(PadButtons::LEFT) {
                    dx -= 3;
                }
                if pad.held.contains(PadButtons::RIGHT) {
                    dx += 3;
                }
                if pad.held.contains(PadButtons::UP) {
                    dy -= 3;
                }
                if pad.held.contains(PadButtons::DOWN) {
                    dy += 3;
                }
                let fire = pad.held.contains(PadButtons::A) || pad.held.contains(PadButtons::C);
                (dx, dy, fire)
            }
            GameMode::GameOver => {
                game_over_ticks = game_over_ticks.saturating_add(1);
                if pad.pressed.contains(PadButtons::START) || game_over_ticks >= 300 {
                    mode = if pad.pressed.contains(PadButtons::START) {
                        GameMode::Playing
                    } else {
                        GameMode::Attract
                    };
                    game_over_ticks = 0;
                    let (s, w, nt) = reset_run(
                        &mut player,
                        &mut pbullets,
                        &mut enemies,
                        &mut ebullets,
                        &mut explosions,
                        &mut gems,
                        &mut rng,
                    );
                    score = s;
                    wave = w;
                    next_wave_ticks = nt;
                }
                (0, 0, false)
            }
        };

        if mode != GameMode::GameOver {
            player.vx = move_dx;
            player.x = (player.x + move_dx).clamp(16, 304);
            player.y = (player.y + move_dy).clamp(28, 194);
            if player.invuln > 0 {
                player.invuln -= 1;
            }
            if player.fire_cd > 0 {
                player.fire_cd -= 1;
            }
            if player.shield_cd > 0 {
                player.shield_cd -= 1;
            }
            if player.shield_ticks > 0 {
                player.shield_ticks -= 1;
            }

            if want_fire && player.fire_cd == 0 {
                fire_player(&mut pbullets, &player);
                player.fire_cd = 7;
                audio.play_laser();
            }

            // Advance player bullets.
            for b in pbullets.iter_mut() {
                if b.active {
                    b.x += b.vx;
                    b.y += b.vy;
                    if b.y < 14 || b.x < 4 || b.x > 316 {
                        b.active = false;
                    }
                }
            }

            // Advance enemies and enemy fire.
            let mut active_enemies = 0u32;
            for e in enemies.iter_mut() {
                if !e.active {
                    continue;
                }
                active_enemies += 1;
                e.phase = e.phase.wrapping_add(3);
                e.y += e.vy;
                if matches!(e.kind, EnemyKind::Fighter) {
                    let sway = ((Fix16::sin(e.phase).0) >> 12) as i16;
                    e.x = (e.base_x + sway).clamp(20, 300);
                } else if matches!(e.kind, EnemyKind::Cruiser) {
                    let sway = ((Fix16::sin(e.phase >> 1).0) >> 12) as i16;
                    e.x = (e.base_x + sway).clamp(32, 288);
                    if e.y > 76 && (frame & 1) == 0 {
                        e.y = 76;
                    }
                }
                if e.fire_cd > 0 {
                    e.fire_cd -= 1;
                } else if e.y > 24 && e.y < 150 {
                    match e.kind {
                        EnemyKind::Drone => {
                            e.fire_cd = 90;
                            if (rng.next_u32() & 3) == 0 {
                                fire_enemy(&mut ebullets, e.x, e.y + 8, player.x, 0);
                            }
                        }
                        EnemyKind::Fighter => {
                            e.fire_cd = 58;
                            fire_enemy(&mut ebullets, e.x, e.y + 8, player.x, 0);
                        }
                        EnemyKind::Cruiser => {
                            e.fire_cd = 48;
                            fire_enemy(&mut ebullets, e.x - 10, e.y + 12, player.x, -1);
                            fire_enemy(&mut ebullets, e.x + 10, e.y + 12, player.x, 1);
                        }
                    }
                }
                if e.y > 218 {
                    e.active = false;
                }
            }

            if next_wave_ticks > 0 {
                next_wave_ticks -= 1;
            }
            if active_enemies <= 1 || next_wave_ticks == 0 {
                wave = wave.wrapping_add(1);
                spawn_wave(&mut enemies, wave, &mut rng);
                next_wave_ticks = 160;
            }

            // Advance enemy bullets.
            for b in ebullets.iter_mut() {
                if b.active {
                    b.x += b.vx;
                    b.y += b.vy;
                    if b.y > 214 || b.x < 4 || b.x > 316 {
                        b.active = false;
                    }
                }
            }

            // Collisions: player bullets -> enemies.
            for pb in pbullets.iter_mut() {
                if !pb.active {
                    continue;
                }
                let pbox = Aabb::from_center(pb.x, pb.y, 3, 5);
                for e in enemies.iter_mut() {
                    if !e.active {
                        continue;
                    }
                    let (hw, hh) = e.half_extents();
                    let ebox = Aabb::from_center(e.x, e.y, hw, hh);
                    if pbox.intersects(&ebox) {
                        pb.active = false;
                        e.hp -= 1;
                        if e.hp <= 0 {
                            e.active = false;
                            let pts = match e.kind {
                                EnemyKind::Drone => 100,
                                EnemyKind::Fighter => 250,
                                EnemyKind::Cruiser => 1000,
                            };
                            score = score.saturating_add(pts);
                            if score > save.hi_score {
                                save.hi_score = score;
                            }
                            spawn_explosion(&mut explosions, e.x, e.y);
                            if matches!(e.kind, EnemyKind::Cruiser) {
                                flash.trigger(16);
                                spawn_gem(&mut gems, e.x, e.y);
                            } else if (rng.next_u32() & 7) == 0 {
                                spawn_gem(&mut gems, e.x, e.y);
                            }
                            audio.play_boom();
                        }
                        break;
                    }
                }
            }

            // Collisions: gems -> player.
            let pbox = Aabb::from_center(player.x, player.y, 7, 7);
            for g in gems.iter_mut() {
                if !g.active {
                    continue;
                }
                g.phase = g.phase.wrapping_add(10);
                g.y += 1;
                if g.y > 214 {
                    g.active = false;
                    continue;
                }
                if pbox.contains_point(g.x, g.y) {
                    g.active = false;
                    score = score.saturating_add(500);
                    if score > save.hi_score {
                        save.hi_score = score;
                    }
                    if player.power < 3 {
                        player.power += 1;
                    }
                    audio.play_pickup();
                }
            }

            // Collisions: enemy bullets/ships -> player.
            if player.invuln == 0 && player.shield_ticks == 0 {
                let mut hit = false;
                for eb in ebullets.iter_mut() {
                    if eb.active && pbox.contains_point(eb.x, eb.y) {
                        eb.active = false;
                        hit = true;
                        break;
                    }
                }
                if !hit {
                    for e in enemies.iter_mut() {
                        if !e.active {
                            continue;
                        }
                        let (hw, hh) = e.half_extents();
                        if pbox.intersects(&Aabb::from_center(e.x, e.y, hw, hh)) {
                            e.active = false;
                            spawn_explosion(&mut explosions, e.x, e.y);
                            hit = true;
                            break;
                        }
                    }
                }
                if hit {
                    spawn_explosion(&mut explosions, player.x, player.y);
                    flash.trigger(20);
                    audio.play_boom();
                    player.invuln = 75;
                    if mode == GameMode::Playing {
                        player.lives = player.lives.saturating_sub(1);
                        if player.lives == 0 {
                            mode = GameMode::GameOver;
                            game_over_ticks = 0;
                            let _ = write_save(&mut bup_ram, &save);
                        }
                    }
                }
            }
        }

        // Advance explosions.
        for ex in explosions.iter_mut() {
            if ex.active && !ex.anim.advance() {
                ex.active = false;
            }
        }

        // Step chiptune BGM through M68EC000 + SCSP Hall Reverb.
        audio.tick_bgm(mode != GameMode::GameOver);

        // Update VDP2 RBG0 banking star-trench + NBG1 fast parallax starfield + Color Offset flash.
        let target_bank: i16 = if player.vx < 0 {
            5
        } else if player.vx > 0 {
            -5
        } else {
            0
        };
        if (frame & 1) == 0 {
            if rbg_bank < target_bank {
                rbg_bank += 1;
            } else if rbg_bank > target_bank {
                rbg_bank -= 1;
            }
        }
        let wave_zoom = (Fix16::sin((frame >> 2) as u8).0) >> 12;
        let inv_scale = Fix16((232 + wave_zoom) << 8);
        let rp = RotationParams::affine_2d(
            160,
            112,
            (rbg_bank as i8) as u8,
            inv_scale,
            inv_scale,
            Fix16::ZERO,
            Fix16::from_int(-((frame * 2) as i32)),
        );
        vdp2::upload_rbg0_rp_table(VramBank::B1, RP_TABLE_OFFSET, &rp);
        let nbg1_y = (256u32.wrapping_sub((frame * 4) & 255)) & 255;
        vdp2::set_nbg1_scroll(0, nbg1_y as u16);

        if flash.is_active() {
            let f = flash.intensity(28);
            vdp2::set_color_offset_rgb(ColorOffsetReg::A, f, f / 3, -f / 4);
            vdp2::enable_color_offset(Plane::Rbg0, ColorOffsetReg::A);
            flash.tick();
        } else {
            vdp2::disable_color_offset(Plane::Rbg0);
        }

        render_sprites(
            &mut cmd_list,
            &sprites,
            &player,
            &pbullets,
            &enemies,
            &ebullets,
            &explosions,
            &gems,
            frame,
        );

        // Update crisp NBG0 arcade HUD every 4th frame.
        if (frame & 3) == 0 {
            let irqs = vdp::vblank_count();
            let rtc = smpc::rtc();
            let telem = audio.telemetry();
            let ef_peak = telem
                .map(|t| t.efreg_peak_l.max(t.efreg_peak_r))
                .unwrap_or(0);
            let ring_nz = telem.map(|t| t.dsp_ring_activity).unwrap_or(0);
            let m68k_ok = audio.is_ok();

            dbgio::with_console(|c| {
                c.set_indexed_mode(VramBank::A0, 4, Some(1));
                c.set_cursor(1, 0);
                let _ = write!(
                    c,
                    "SCR:{:06} HI:{:06} WV:{:02} LV:{} PW:{} ",
                    score,
                    save.hi_score,
                    wave.min(99),
                    player.lives,
                    player.power
                );

                c.set_indexed_mode(
                    VramBank::A0,
                    if bup_ok && audio.wav_count == 3 { 6 } else { 7 },
                    Some(1),
                );
                c.set_cursor(1, 1);
                if audio.wav_count == 3 {
                    let _ = write!(
                        c,
                        "STARBLADE BUP:{} WAV:3/3 DSP:{}      ",
                        if bup_ok { "OK" } else { "NO" },
                        audio.dsp_name()
                    );
                } else {
                    let _ = write!(
                        c,
                        "STARBLADE {} {:08X} DSP:{}  ",
                        audio.cd_diag,
                        audio.pvd_head,
                        audio.dsp_name()
                    );
                }

                c.set_indexed_mode(
                    VramBank::A0,
                    match mode {
                        GameMode::Attract => 2,
                        GameMode::Playing => 5,
                        GameMode::GameOver => 7,
                    },
                    Some(1),
                );
                c.set_cursor(1, 26);
                let banner = match mode {
                    GameMode::Attract => "DEMO:PRESS START      ",
                    GameMode::Playing => "DPAD A:FIRE B:SHD X:DS",
                    GameMode::GameOver => "GAME OVER! PRESS START",
                };
                if ef_peak > 0 {
                    let _ = write!(c, "{} EF:{:04X}       ", banner, ef_peak);
                } else {
                    let _ = write!(c, "{} RG:{:04X}       ", banner, ring_nz);
                }

                c.set_indexed_mode(VramBank::A0, 3, Some(1));
                c.set_cursor(1, 27);
                let _ = write!(
                    c,
                    "M68K:{} IRQ:{:06} RTC:{:02}:{:02}:{:02} V:{:03}",
                    if m68k_ok { "OK" } else { "ER" },
                    irqs,
                    rtc.hour,
                    rtc.minute,
                    rtc.second,
                    cmd_list.len()
                );
            });
        }

        vdp::sync(Some(&mut cmd_list));
        frame = frame.wrapping_add(1);
    }
}
