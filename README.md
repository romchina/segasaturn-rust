# yaul-rs — Rust on Sega Saturn (SH-2)

**English** | [日本語](README.ja.md) | [中文](README.zh-CN.md)

A pure-Rust `#![no_std]` (+ `alloc`) Sega Saturn SDK powered by **`rustc_codegen_gcc` (`libgccjit`)**, modeled after `yaul-org/libyaul` with idiomatic Rust APIs and a self-contained Docker cross-compilation toolchain that produces ready-to-run ISO9660 and ECMA-130 **`MODE1/2352` `.bin`/`.cue`** images.

## Screenshots

| Mednafen (`yaul-parity`, `PASS:7/7`) | SSF PreviewVer R38 (`yaul-parity`, `PASS:7/7`) | SSF PreviewVer R38 (*STARBLADE*) |
| :---: | :---: | :---: |
| ![Mednafen yaul-parity](docs/screenshots/yaul-parity-mednafen.png) | ![SSF yaul-parity](docs/screenshots/yaul-parity-ssf.png) | ![SSF yaul-game](docs/screenshots/yaul-game-ssf.png) |

| Mednafen (`yaul-engine-demo`, `PASS:8/8`) | SSF PreviewVer R38 (`yaul-engine-demo`, `PASS:8/8`) |
| :---: | :---: |
| ![Mednafen yaul-engine-demo](docs/screenshots/yaul-engine-mednafen.png) | ![SSF yaul-engine-demo](docs/screenshots/yaul-engine-ssf.png) |

## Workspace Structure

```text
crates/yaul/              # Pure-Rust Sega Saturn SDK (zero C dependencies, minimal SH-2/M68K asm)
  asm/crt0.S              # _start entry, stack setup, .bss zeroing, jump to _saturn_main
  asm/sh2.S               # sr/vbr/nop/sleep, cache purge, dual-CPU Slave entry/ICI ISR & exception trampolines
  asm/m68k_sound.S        # Pure MC68000 SCSP polyphonic driver + 24-step hardware DSP reverb/echo (11.3 MHz 68EC000)
  asm/m68k_sound.ld       # M68K vector table (0x000000) and code (0x000400) linker script
  src/lib.rs              # Top-level re-exports and yaul::init()
examples/yaul-showcase/   # Phase 2 demo: VDP1 3D cube + textured sprites + SCU IRQ/DMA + SMPC RTC + alloc heap
examples/yaul-phase3/     # Phase 3 verification: dual SH-2 + CD-Block/CDFS + SCU DSP + BIOS BUP + SCSP
examples/yaul-phase4/     # Phase 4 graphics: RBG0 rotation/zoom + NBG1 parallax + CRAM + VDP1 effects + pad input
examples/yaul-phase5/     # Phase 5 audio: M68EC000 driver + lock-free mailbox + 4-voice polyphonic mixer
examples/yaul-phase6/     # Phase 6 audio pipeline: SCSP DSP reverb/echo + ISO9660/CDFS WAV loading & VU meters
examples/yaul-game/       # Phase 7 complete vertical arcade shmup STARBLADE (all subsystems + AI attract mode)
crates/yaul-engine/       # High-level #![no_std] game runtime absorbed from celsowm/libsaturn (host-testable!)
  src/math.rs             # Fix16/Vec/Mat33/Mat43/Mat4/Quat/Rgb1555/GteMatrix + yaul conversions
  src/render3d.rs         # Near/screen clippers, Scene3d Painter sort, Orbit/Follow cameras, WorldLod3d
  src/anim3d.rs           # Skeleton3d, crossfading AnimPlayer3d, root motion, CPU skinning & vertex anim
  src/water.rs            # Animated VDP1 WaterPlane grid, surface sampling, buoyancy & quad baking
  src/physics2.rs         # Physics2World (generational IDs, moving platforms, sensors), Terrain2, Character2
  src/physics3.rs         # Obb3 sphere cast, multi-impact sphere3_ccd_step, rolling Physics3World
  src/sprite2d.rs         # SpriteAtlas, SpriteAnimPlayer, SpriteBatch & exact TateLayout mapping
  src/audio.rs            # IMA ADPCM (1024-frame blocks), CRI ADX v3, DiscStreamScheduler & MusicPlayer
  src/data.rs             # SLZ1 streaming/in-place decoder, SaveSchema CRC32/BUP, AssetRegistry & BlockCache
  src/runtime.rs          # Master/Slave ParallelRuntime, hierarchical Profiler (FRT), Timeline & Tasks
tools/                    # Host offline baker & build verifier (satlz.py, bake_assets.py, check_build.py, test_tools.py)
examples/yaul-engine-demo/# Phase 9 flagship demo: 3D walker + water + CCD sphere + ADX/IMA + SLZ1 + Dual SH-2 (PASS:8/8)
examples/yaul-parity/     # Phase 8 libyaul parity showcase: Mode 7/Cell/LS/W0/CC + Vdp1Font + 7 self-tests
examples/vdp2-hello/      # Minimal VDP2 + dbgio starter example
boot/                     # saturn.ld (incl. 32 KiB Master/Slave stacks), IP.BIN template & ISO metadata files
targets/                  # sh2eb-unknown-none.json custom target specification
docker/                   # Dockerfile, build-saturn.sh, iso2bin2352.py & sh2eb-linker-wrapper
```

## Ported `yaul` Modules

| Module | Features |
| --- | --- |
| `yaul::bios` | BIOS clock mode query/switch (26/28 MHz), persistent memory, CD player jump |
| `yaul::cpu::{intc,cache,frt,divu,dmac,dual,exceptions,sci,ubc,wdt}` | SH-2 interrupt mask & BIOS CPU vectors (`0x0600_0310`), cache purge/uncached mirror/2-way Cache RAM (`0xC000_0000`), FRT timing, hardware DIVU, CPU-DMAC (async/fixed-src/chained), dual Slave SH-2 boot & `MINIT`/`SINIT` sync, CPU exception handlers with red crash dump, SH7604 SCI serial, UBC hardware breakpoints, WDT watchdog/interval timer |
| `yaul::scu::{ic,dma,dma_queue,dsp,timer}` | SCU interrupt controller (BIOS vectors/masking), 3-level SCU DMA (sync/async/indirect with LWRAM CPU fallback), IRQ-driven `dma_queue` ring (default `Level::Level1`), SCU DSP microcode upload/step/exec/data RAM I/O & `DSP_END` IRQ, Timer 0/1 |
| `yaul::cs0::{dram_cart,usb_cart,arp}` | A-Bus CS0 cartridges: 1 MiB / 4 MiB DRAM expansion cart probe & R/W, FTDI USB Dev Cart FIFO + CRC32 logging, Action Replay Plus (ARP) probe & comms handshake |
| `yaul::mm` | IRQ-safe HWRAM `#[global_allocator]` (~910 KiB, `__heap_start..0x060F0000`), segregated-list `RegionAllocator`, 1 MiB `mm::lwram` allocator (+ 4-byte-aligned RAII `LwramBuf`), and `mm::extram` (`ST-TECH-47` 1 MiB / 4 MiB Extended RAM Cartridge auto-init, `CartKind`, RAII `ExtramBuf`) |
| `yaul::smpc::{pad,peripheral,rtc}` | Asynchronous SMPC `INTBACK` collection, pause guard & sync commands (`SSHON`/`SSHOFF`/`SNDON`/`SNDOFF`/`RESENAB`/`RESDISA`), BCD RTC decoding, Digital Pad / 3D Analog / Racing Wheel / Mission Stick / Mouse / Keyboard / Light Gun & 6-player Multitap decoding |
| `yaul::cd` (+ `cd::ext`) | CD-Block (`0x2589_0000`) commands, status/HW info, CD-DA play/pause/seek/scan, TOC/Session/Subcode Q&RW reads, built-in CD-Block FS (`0x70..0x74`), CPU-DMAC `DTR` transfers & non-blocking async sector reads |
| `yaul::fs::{cdfs,romdisk,wav}` | Read-only ISO9660 parser (+ `DirCache` root cache & single-seek zero-alloc `read_range`), big-endian `-rom1fs-` parser & in-memory `RomdiskBuilder`, RIFF/WAVE PCM parser & SCSP uploader (8/16-bit, integer-only `OCT/FNS`) |
| `yaul::scsp` | SCSP controller (`0x25A0_0000` Sound RAM / `0x25B0_0000` regs), `SNDOFF`/`SNDON`, 16-bit PCM sine playback & `CA` monitoring, CD-DA volume control, M68K driver loader |
| `yaul::scsp::m68k` | Motorola 68EC000 sound driver client (Sound RAM `0x1000` lock-free mailbox, 24-step hardware DSP `OFF`/`ECHO`/`HALL`/`ROOM`, Heartbeat/Timer A/`CA`/`EFREG` peak/ring telemetry, 4 waveforms & polyphonic mixer) |
| `yaul::bup` | Saturn BIOS Backup RAM (`0x0600_0354` / `0x0600_0358`) 32 KiB SRAM format, read, write, verify, delete & directory listing |
| `yaul::game` | Reusable `#![no_std]` game helpers (`Rng32` xorshift32, `Aabb`, `AnimTimer`, `FlashTimer`) |
| `yaul::gamemath` | `Rgb1555`, `Fix16` (16.16 fixed-point, `sin16`/`cos16`/`sin_cos16`/`floor_shift_i32`/`sqrt`/`inv_sqrt`/`tan`/`atan2`/`asin`/`acos`), `GteMatrix` (bit-exact PS1 4.12), `Int16Vec2`/`Int16Vec3`/`Int32Vec*`/`Uint*Vec*`/`Vec2`/`Vec3`, `Mat33`/`Mat43`/`MatrixStack`, `Quat` (`nlerp`/`slerp`/matrix conversion) |
| `yaul::vdp2` (+ `alloc`, `cell`, `effects`) | Shadow register mirror, `Vdp2VramAlloc`, CRAM Mode 0/1/2 (`cram_write_rgb888` / `cram_write_palette_rgb888`), Hi-Res double-density interlace (`Res640x448i`/`Res704x448i`/`Res640x480i`/`Res704x480i`, `set_resolution`, `is_odd_field`/`is_pal`), NBG0 1024×512 8bpp bitmap (`setup_nbg0_hires_8bpp_bitmap`, `clear_hires_8bpp`, `fill_hires_8bpp_rect`, LWRAM-safe CPU-DMAC Ch1 `blit_8bpp_rect_1024`), NBG0..NBG3/RBG0/RBG1 bitmap & Cell/Tilemap modes, 96-byte RBG0 rotation tables & 16/32-bit coefficient tables (Mode 7 perspective ground), Line Scroll, Vertical Cell Scroll, Line Color Screen, Hardware Color Calculation, Special Function/Sprite control, W0/W1/Line/Sprite Windows |
| `yaul::vdp1` (+ `sync`) | 32-byte aligned `CommandTable` (Bank16..256/CLUT16 scaled & distorted sprites, Mesh, half-trans, Shadow, Gouraud, UserClip, jump/skip), `VramPartitions`, `upload_8bpp_texture`, `init_env`/`apply_env` (incl. Hi-Res 8bpp `>352` & double-density interlace `>256`) & double-buffered async `vdp1::sync` (SCU DMA `Level0` + `SpriteEnd`) |
| `yaul::vdp` | Unified frame sync driven by SCU `VBlank-IN` / `VBlank-OUT`, VDP1 commit & automatic SMPC polling |
| `yaul::dbgio` (+ `vdp1_font`, `serial`) | 8×8 ASCII bitmap font, VDP2 NBG0 console (RGB1555 / 8bpp indexed), VDP1 4bpp CLUT16 `Vdp1Font` (works with NBG0 disabled) & SH7604 SCI `SerialConsole` |

## Build & Run

`build-saturn.sh` integrates `iso2bin2352.py` (and the optional Rust accelerator `tools/iso2bin2352`), so every build automatically emits both ISO9660 and an ECMA-130 **`MODE1/2352` `.bin`/`.cue`** image ready for **Mednafen** and **SSF** without manual conversion. It also supports `AUDIO_DIR` / `--audio-dir` for multi-track Red Book **CD-DA** mastering (44.1 kHz 16-bit stereo WAV/PCM with 2-second pregaps) and `CARGO_TARGET_DIR` override for external workspaces.

### Windows (PowerShell)

```powershell
# Build default example yaul-showcase -> out/yaul-showcase.{elf,iso,bin,cue}
.\build.ps1

# Build and emit SH-2 disassembly -> out/yaul-showcase.asm
.\build.ps1 -Disasm

# Build and launch Mednafen (with JP BIOS sega_101.bin, region autodetect disabled)
.\build.ps1 -Run
# Equivalent: mednafen -ss.region_autodetect 0 -ss.region_default jp out\yaul-showcase.cue

# Phase 3 full-subsystem hardware verification
.\build.ps1 -Example yaul-phase3 -Run

# Phase 4 graphics & input (D-Pad pan / L,R rotate / A,B zoom / X offset / Y mosaic / Z auto / Start reset)
.\build.ps1 -Example yaul-phase4 -Run

# Phase 5 M68EC000 + SCSP polyphonic mixer (A/B/C/X voices / Up,Down vol / Left,Right pan / Y seq / Start mute)
.\build.ps1 -Example yaul-phase5 -Run

# Phase 6 SCSP DSP reverb/echo + CDFS WAV (A CHIME.WAV / B toggle BEAT.WAV / X DSP / L,R wet / Up,Down vol / Y seq / Start mute)
.\build.ps1 -Example yaul-phase6 -Run

# Phase 7 playable vertical shmup STARBLADE (Start play / D-Pad move / A,C fire / B shield / X DSP / Y AI demo)
.\build.ps1 -Example yaul-game -Run

# Phase 8 libyaul parity showcase (7 self-tests + Mode 7/Cell/LS/W0/CC + Vdp1Font; D-Pad pan / A W0 / B LS / X CC / Start reset)
.\build.ps1 -Example yaul-parity -Run

# Phase 9 high-level runtime demo (8 self-tests + 3D walker/water/CCD/ADX/IMA/SLZ1/Dual SH-2; A anim / B jump / X water / D-Pad orbit / Start reset)
.\build.ps1 -Example yaul-engine-demo -Run

# Host-side tests & offline asset verification (no Docker required!)
cargo test -p yaul-engine
python tools/test_tools.py
python tools/check_build.py yaul-engine-demo

# Minimal vdp2-hello example
.\build.ps1 -Example vdp2-hello -Run

# Rebuild Docker image after changing docker/Dockerfile, build-saturn.sh, iso2bin2352.py, or sh2eb-linker-wrapper
.\build.ps1 -RebuildImage
```

### Linux / macOS (Docker)

```bash
# Build toolchain image once (compiles binutils, rustc_codegen_gcc, gcc/libgccjit)
docker build -t segasaturn-rust-toolchain -f docker/Dockerfile .

# Build any example -> out/<example>.{elf,iso,bin,cue}
docker run --rm \
  -v "$(pwd):/workspace" \
  -v segasaturn-cargo-cache:/root/.cargo/registry \
  segasaturn-rust-toolchain yaul-parity

# Run with Mednafen
mednafen -ss.region_autodetect 0 -ss.region_default jp out/yaul-parity.cue
```

## Key SH-2 & Saturn Technical Notes

- **Target placeholder & assembly**: `targets/sh2eb-unknown-none.json` uses big-endian 32-bit `"arch": "mips"` as a rustc frontend placeholder (Rust has no built-in SuperH target); `sh2eb-linker-wrapper` rewrites `EM_MIPS` to `EM_SH`. Do not use inline `asm!`/`global_asm!` inside Rust sources—place assembly under `crates/yaul/asm/`.
- **Leading-underscore ABI**: `sh2eb-elf-gcc` defaults to `__USER_LABEL_PREFIX__ = "_"`, so exported assembly symbols use a leading `_` (e.g., `_saturn_main`, `_sh2_sr_set`), and linker symbols provide `___heap_start` / `___heap_end` / `___slave_stack`.
- **Dual SH-2 cache coherency**: Master and Slave SH-2 have separate on-chip caches with no hardware snooping. Access shared mailboxes/counters through the cache-through mirror (`0x2000_0000 | addr`, see `yaul::cpu::dual::uncached_ptr`).
- **`libgcc` link ordering**: GCC's SH-2 backend expects register-preserving helper ABIs for `___udivsi3`, `___ashlsi3`, `___ashrsi3`, and `___lshrsi3`. `sh2eb-linker-wrapper` injects `-lgcc` **before** `libcompiler_builtins-*.rlib` so strong `libgcc.a` routines override weak Rust builtins.
- **HWRAM heap & stacks**: Heap spans `__heap_start..0x060F0000` (safe as SCU DMA source); Slave stack sits at `0x060F0000..0x060F7FFC` (32 KiB), Master stack at `0x060F8000..0x060FFFFC` (32 KiB).
- **SMPC command mutex**: Async VBlank-OUT `INTBACK` and synchronous commands (`SSHON`/`SSHOFF`/`SNDOFF`/`RESDISA`) share `COMREG`. `yaul::smpc::smc_call()` pauses `INTBACK` and waits for `SF.0 == 0` before dispatching to prevent deadlocks.
- **VDP2 hardware constraints**: Most VDP2 registers are write-only (`yaul::vdp2` maintains `SHADOW_REGS[144]`); `TVSTAT.VBLANK` stays `1` while `TVMD.DISP == 0`, so wait for VBlank before blanking; VRAM and CRAM only allow 16/32-bit writes (8bpp single pixels use 16-bit RMW).
- **VDP1 frame start timing**: With `FBCR = 0x0000` (1-cycle auto swap), trigger plotting via `PTMR = 0x0002` (auto draw on frame change) rather than `PTMR = 0x0001` at VBlank-IN to avoid truncating complex lists at VBlank-OUT.
- **CD-Block transfer width**: Sector buffer reads (`0x6300`) use canonical **32-bit reads from `0x2581_8000` (`DTR`)** with `HIRQ_EHST` completion, whereas metadata commands (`0x0200` TOC, `0x2000`/`0x2001` Subcode, `0x7300` File Info) do **not** raise `HIRQ_EHST` and must use **16-bit reads from `0x2589_8000` (`DATATRNS`)** on real hardware/SSF R38.

## Emulator Verification Results

### Phase 3 (`yaul-phase3`, `PASS: 5/5`)
- `SLAVE SH-2`: `[PASS]` (`CPU:SLV`, `OPS` advancing at 60 fps, exact triangular sum `ACC`)
- `CD-Block + CDFS`: `[PASS]` (`ROOT:4`, read 75-byte `ABS.TXT` from ISO9660)
- `SCU DSP`: `[PASS]` (`123*456=56088`, `DSP_END` IRQ fired `IRQ:1`)
- `BIOS BUP`: `[PASS]` (32 KiB `.bkr` persisted across Mednafen restart: `BOOTS:01 -> BOOTS:02`, `FREE:29492B`, `BLKS:509`)
- `SCSP`: `[PASS]` (Slot 0 440.1 Hz 16-bit PCM sine wave, `CA` and `TICKS` advancing)

### Phase 4 (`yaul-phase4`)
- `VDP2 RBG0 + NBG1 + NBG0 + CRAM Mode 1`: `IRQ:000166 -> 000290`, hardware `RBG0` rotation/zoom (`ANG:125 ZM:319 -> ANG:245 ZM:265`) with Color Offset A, independent `NBG1` parallax (`N1:250,125 -> 498,249`), crisp 8bpp indexed `NBG0` HUD
- `VDP1 Advanced Effects`: `CMD:13` — 4bpp CLUT16 + Mesh sprite, UserClip-clipped Gouraud + half-transparent polygon/badge, Shadow rotation + `ZoomPoint::Center` scaling sprite

### Phase 5 (`yaul-phase5`)
- **Toolchain**: Docker image includes `binutils-m68k-linux-gnu`; `build-saturn.sh` assembles pure MC68000 `m68k_sound.S` (1,580 B initial build) and embeds it via `YAUL_M68K_DRIVER_BIN`
- **Mednafen**: `M68K:PASS MAGIC:YAUL VER:0100 VOL:15`, `HBEAT:0007AC35 -> 000A4D88` (~86K loops/s), `TIMA:0000023F -> 00000305` (~99 Hz), `CMDS:0040 -> 0052`, `ACTV:000F`, `ERR:NONE`, live 4-voice (`TRI`/`SIN`/`SQR`/`SAW`) Gouraud meters & `CA` cursors

### Phase 6 (`yaul-phase6`)
- **CDFS WAV pipeline**: `build-saturn.sh` stages `examples/<name>/cd/` into ISO9660 (`CHIME.WAV` 16-bit 22.05 kHz + `BEAT.WAV` 8-bit 11.025 kHz)
- **SCSP hardware DSP reverb/echo**: `m68k_sound.S` (2,264 B) runs a 24-step stereo cross-feedback `MPRO` program with a 64 KiB ring buffer (`0x070000..0x07FFFF`, `RBL_RBP = 0x0138`) and 4 presets (`OFF`/`ECHO`/`HALL`/`ROOM`)
- **Mednafen**: `CD:PASS CHIME:16B/22K BEAT:8B/11K`, `DSP:HALL WET:6`, `RING:042D -> 0582`, `EFREG L:0E21 -> 05C8` / `R:07BD -> 099F`, live Dry + Wet L/R + Ring VU meters

### Phase 7 (`yaul-game` — *STARBLADE*)
- **Full game integration**: `0.BIN` raw ~54–56 KiB uniting VDP2 3-layer stack (banking RBG0 trench + NBG1 stars + NBG0 HUD + hit flash), VDP1 CLUT16/RGB1555/Shadow/Mesh/`ZoomPoint` sprites, 3 CDFS WAV SFX + 3-channel M68K BGM + Hall Reverb, BIOS BUP `HI-SCORE` (`STARBLAD`) & AI attract mode
- **Mednafen & SSF PreviewVer R38**: `BUP:OK`, `WAV:3/3`, `DSP:HALL`, `M68K:OK`, `RG:1EC3 -> 5467` (live DSP reverb ring on SSF after writing `MPRO[0..23]` then ending at `0x0BFE`), `SCR`/`WV`/`IRQ` progressing smoothly at ~60 fps

### Phase 8 (`yaul-parity` — full `libyaul` parity)
- **All 8 examples compile with 0 errors and 0 warnings** (including 0 linker RWX warnings via `-Wl,--no-warn-rwx-segments`) and automatically output ECMA-130 **`MODE1/2352` `.bin`/`.cue`** images via `iso2bin2352.py`
- **Dual-emulator `PASS:7/7`** (`MATH OK`, `MM+R OK`, `DMAQ OK`, `CPU OK`, `CD+E OK T01 QY 7F`, `IO+C OK 5/5 C:4M`, `VDP OK U:FF A:0`):
  - **Mednafen (`out/yaul-parity.cue`)**: `IRQ:0266 DMA:0222 DRW:0222 -> IRQ:0438 DMA:0394 DRW:0394`; Mode 7 perspective grid, NBG1 Cell/Line Scroll clipped to Window `W0`, translucent NBG2 diamond lattice via Color Calc, sunset LNCL sky, Gouraud cube, `B256`/`CL16` sprites & `Vdp1Font` HUD all clean
  - **SSF PreviewVer R38 (`out/yaul-parity.cue` & `out/yaul-game.cue`)**: zero CUE errors out of the box; `yaul-parity` `PASS:7/7` (`IRQ:0301 DMA:0268 DRW:0268 -> IRQ:0474 DMA:0441 DRW:0441`); `yaul-game` running cleanly (`BUP:OK WAV:3/3 DSP:HALL M68K:OK RG:3EF1`)
- **Key hardware-compatibility fixes**:
  - CD-Block metadata transfers (`0x0200`, `0x2000`, `0x2001`, `0x7300`) omit `HIRQ_EHST` wait and read 16-bit words from `0x2589_8000` (`DATATRNS`) while sector transfers (`0x6300`) stay on 32-bit `0x2581_8000` (`DTR`).
  - VDP2 `KTCTL.RAKDBS` fixed to `ST-058` polarity (`Bits32 = 0`, `Bits16 = 1`), `KTAOF` shifts fixed (`>> 18` for 32-bit / `>> 17` for 16-bit), and `vdp2::init()` initializes `ZMXIN1/ZMYIN1 = 1`.

### Phase 9 (`yaul-engine-demo` — absorbing `celsowm/libsaturn`)
- **Host tests & offline tools**: `cargo test -p yaul-engine` (**51/51 passed** in 0.00s, 0 warnings); `python tools/test_tools.py` (**13/13 passed** covering `satlz.py`, `bake_assets.py` texture/atlas/OBJ/IMA/ADX/romdisk, and `check_build.py`).
- **All 9 Saturn examples compile with 0 errors and 0 warnings** (`yaul-engine-demo`: `0.BIN` raw ~165.6 KiB, 17.1% HWRAM, `check_build.py` verified 270/270 `MODE1/2352` sectors).
- **Dual-emulator `PASS:8/8` (identical rendering on Mednafen & SSF PreviewVer R38)**:
  - `3D+G OK 2100`, `ANIM OK WK`, `WATR OK ON`, `PH2T OK E7 TY`, `PH3C OK`, `SLZ  OK BP:Y`, `AUD  AIS CD:Y`, `PAR  OK C3 S1 RY` (Master + Slave SH-2, FRT `Profiler`, 2-way Cache RAM).
  - **Mednafen**: `IRQ:0179 DRW:0043 -> IRQ:0363 DRW:0227` (184/184 = locked 60 fps); **SSF PreviewVer R38**: `PASS:8/8` (`IRQ:0765 DRW:0659`, `MS--`, `------`).

## License & Credits

Released under the [MIT License](LICENSE) (Copyright (c) 2026 romchina).

Credits:
- [`yaul-org/libyaul`](https://github.com/yaul-org/libyaul) (MIT) — architectural reference and `boot/ip.sx` adaptation (Copyright (c) 2012-2019 Anders Montonen)
- [`celsowm/libsaturn`](https://github.com/celsowm/libsaturn) (MIT) — high-level runtime, `SLZ1`, IMA ADPCM / CRI ADX v3, PS1 GTE math, physics, and offline tool format references
- [`rust-lang/rustc_codegen_gcc`](https://github.com/rust-lang/rustc_codegen_gcc) — SuperH SH-2 Rust codegen backend
