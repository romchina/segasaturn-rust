# yaul-rs — Rust on Sega Saturn (SH-2)

[English](README.md) | **日本語** | [中文](README.zh-CN.md)

**`rustc_codegen_gcc` (`libgccjit`)** を利用した、セガサターン向けの純 Rust `#![no_std]` (+ `alloc`) 開発フレームワークです。`yaul-org/libyaul` のモジュール構成を参考に Rust らしい型安全な API で再実装し、Docker コンテナで SH-2 / MC68000 のクロスコンパイルから ISO9660 および ECMA-130 **`MODE1/2352` `.bin`/`.cue`** 生成までを一貫して行います。

## スクリーンショット

| Mednafen (`yaul-parity`, `PASS:7/7`) | SSF PreviewVer R38 (`yaul-parity`, `PASS:7/7`) | SSF PreviewVer R38 (*STARBLADE*) |
| :---: | :---: | :---: |
| ![Mednafen yaul-parity](docs/screenshots/yaul-parity-mednafen.png) | ![SSF yaul-parity](docs/screenshots/yaul-parity-ssf.png) | ![SSF yaul-game](docs/screenshots/yaul-game-ssf.png) |

| Mednafen (`yaul-engine-demo`, `PASS:8/8`) | SSF PreviewVer R38 (`yaul-engine-demo`, `PASS:8/8`) |
| :---: | :---: |
| ![Mednafen yaul-engine-demo](docs/screenshots/yaul-engine-mednafen.png) | ![SSF yaul-engine-demo](docs/screenshots/yaul-engine-ssf.png) |

## ワークスペース構成

```text
crates/yaul/              # 純 Rust セガサターン SDK（C 依存なし・最小限の SH-2/M68K アセンブリのみ）
  asm/crt0.S              # _start エントリ、スタック初期化、.bss クリア、_saturn_main 呼び出し
  asm/sh2.S               # sr/vbr/nop/sleep、キャッシュパージ、Slave SH-2 エントリ/ICI ISR・例外トランポリン
  asm/m68k_sound.S        # 純 MC68000 SCSP ポリフォニックドライバ + 24 ステップ DSP リバーブ/エコー（11.3 MHz）
  asm/m68k_sound.ld       # M68K ベクタテーブル（0x000000）およびコード領域（0x000400）リンクスクリプト
  src/lib.rs              # 公開エクスポートおよび yaul::init()
examples/yaul-showcase/   # Phase 2 デモ：VDP1 3D キューブ + テクスチャスプライト + SCU IRQ/DMA + RTC + alloc ヒープ
examples/yaul-phase3/     # Phase 3 検証：デュアル SH-2 + CD-Block/CDFS + SCU DSP + BIOS BUP + SCSP
examples/yaul-phase4/     # Phase 4 描画：RBG0 回転拡大縮小 + NBG1 パララックス + CRAM + VDP1 エフェクト + パッド操作
examples/yaul-phase5/     # Phase 5 音響：M68EC000 ドライバ + メールボックス + 4 ボイス・ポリフォニックミキサー
examples/yaul-phase6/     # Phase 6 音響パイプライン：SCSP ハードウェア DSP リバーブ + CDFS WAV 読み込み・VU メーター
examples/yaul-game/       # Phase 7 縦スクロール STG『STARBLADE』（全サブシステム統合 + AI デモ）
crates/yaul-engine/       # celsowm/libsaturn 由来の高レベル #![no_std] ランタイム（ホストテスト対応）
  src/math.rs             # Fix16/Vec/Mat33/Mat43/Mat4/Quat/Rgb1555/GteMatrix + yaul 変換
  src/render3d.rs         # 近/画面クリップ、Scene3d Painter ソート、Orbit/Follow カメラ、WorldLod3d
  src/anim3d.rs           # Skeleton3d、クロスフェード AnimPlayer3d、Root Motion、CPU スキニング/頂点アニメ
  src/water.rs            # アニメ付き VDP1 WaterPlane、水面高さ/浮力計算、クアッドベイク
  src/physics2.rs         # Physics2World（世代付きハンドル/移動床/センサー）、Terrain2、Character2
  src/physics3.rs         # Obb3 球スイープ、多衝突 sphere3_ccd_step、回転 Physics3World
  src/sprite2d.rs         # SpriteAtlas、SpriteAnimPlayer、SpriteBatch、厳密な TateLayout 変換
  src/audio.rs            # IMA ADPCM（1024 frame ブロック）、CRI ADX v3、DiscStreamScheduler、MusicPlayer
  src/data.rs             # SLZ1 ストリーム/インプレース展開、SaveSchema CRC32/BUP、AssetRegistry/BlockCache
  src/runtime.rs          # Master/Slave ParallelRuntime、階層 Profiler（FRT）、Timeline、TaskScheduler
tools/                    # ホスト側オフライン変換・検証ツール（satlz.py、bake_assets.py、check_build.py、test_tools.py）
examples/yaul-engine-demo/# Phase 9 代表デモ：3D 歩行 + 水面 + CCD 球 + ADX/IMA + SLZ1 + Dual SH-2（PASS:8/8）
examples/yaul-parity/     # Phase 8 libyaul 完全機能対照デモ：Mode 7/Cell/LS/W0/CC + Vdp1Font + 7 項目自己診断
examples/vdp2-hello/      # 最小構成 VDP2 + dbgio サンプル
boot/                     # saturn.ld（Master/Slave 各 32 KiB スタック）、IP.BIN テンプレート、ISO メタデータ
targets/                  # sh2eb-unknown-none.json カスタムターゲット定義
docker/                   # Dockerfile、build-saturn.sh、iso2bin2352.py、sh2eb-linker-wrapper
```

## 移植済み `yaul` モジュール

| モジュール | 機能 |
| --- | --- |
| `yaul::bios` | BIOS クロックモード取得・切替（26/28 MHz）、電源断保持メモリ、CD プレイヤー呼び出し |
| `yaul::cpu::{intc,cache,frt,divu,dmac,dual,exceptions,sci,ubc,wdt}` | SH-2 割り込みマスク・BIOS ベクタ（`0x0600_0310`）、キャッシュパージ/非キャッシュ領域/2-way Cache RAM（`0xC000_0000`）、FRT 計時、DIVU、CPU-DMAC（非同期/固定元/チェーン）、Slave SH-2 起動と `MINIT`/`SINIT` 同期、CPU 例外捕捉と赤画面ダンプ、SH7604 SCI シリアル、UBC ハードウェアブレークポイント、WDT ウォッチドッグ/インターバルタイマ |
| `yaul::scu::{ic,dma,dma_queue,dsp,timer}` | SCU 割り込みコントローラ（BIOS ベクタ/マスク）、3 段階 SCU DMA（同期/非同期/Indirect・LWRAM 安全フォールバック）、IRQ 駆動 `dma_queue` リング（既定 `Level::Level1`）、SCU DSP マイクロコード転送/ステップ/実行・`DSP_END` 割り込み、Timer 0/1 |
| `yaul::cs0::{dram_cart,usb_cart,arp}` | A-Bus CS0 拡張カートリッジ：1 MiB/4 MiB 拡張 RAM カード検出・R/W、FTDI USB 開発カートリッジ FIFO + CRC32 ログ、Action Replay Plus (ARP) 検出・ハンドシェイク |
| `yaul::mm` | HWRAM（約 910 KiB、`__heap_start..0x060F0000`）ベースの IRQ 安全 `#[global_allocator]`、`RegionAllocator` 分離フリーリスト、1 MiB `mm::lwram` アロケータ（4 バイト境界 RAII `LwramBuf` 付き）、および `mm::extram`（`ST-TECH-47` 1 MiB / 4 MiB 拡張 RAM カートリッジ自動初期化、`CartKind`、RAII `ExtramBuf`） |
| `yaul::smpc::{pad,peripheral,rtc}` | SMPC 非同期 `INTBACK` 取得、一時停止ガード付き同期コマンド（`SSHON`/`SSHOFF`/`SNDON`/`SNDOFF`/`RESENAB`/`RESDISA`）、BCD RTC デコード、標準パッド/3D アナログ/レーシング/ミッションスティック/マウス/キーボード/ライトガン・6 人マルチタップ対応デコーダ |
| `yaul::cd` (+ `cd::ext`) | CD-Block（`0x2589_0000`）コマンド実行、ステータス/HW 情報、CD-DA 再生/一時停止/シーク/スキャン、TOC/Session/Subcode Q&RW 取得、内蔵 FS（`0x70..0x74`）、CPU-DMAC `DTR` 転送・非同期セクタ読み込み |
| `yaul::fs::{cdfs,romdisk,wav}` | 読み取り専用 ISO9660 パーサ（`DirCache` ルートキャッシュ & 単一シーク・ゼロアロケーション `read_range` 付き）、ビッグエンディアン `-rom1fs-` パーサ・メモリ構築器 `RomdiskBuilder`、RIFF/WAVE PCM 解析・SCSP 転送（8/16-bit、整数演算 `OCT/FNS`） |
| `yaul::scsp` | SCSP サウンドコントローラ（`0x25A0_0000` Sound RAM / `0x25B0_0000` レジスタ）、`SNDOFF`/`SNDON`、16-bit PCM サイン波再生・`CA` 監視、CD-DA 音量制御、M68K ドライバローダ |
| `yaul::scsp::m68k` | Motorola 68EC000 サウンドドライバクライアント（Sound RAM `0x1000` ロックフリーメールボックス、24 ステップ DSP `OFF`/`ECHO`/`HALL`/`ROOM`、Heartbeat/Timer A/`CA`/`EFREG` ピーク/リング計測、4 波形・ポリフォニックミキサー） |
| `yaul::bup` | セガサターン BIOS バックアップ RAM（`0x0600_0354` / `0x0600_0358`）32 KiB SRAM フォーマット・読み書き・検証・削除・一覧取得 |
| `yaul::game` | 汎用 `#![no_std]` ゲーム補助（`Rng32` xorshift32、`Aabb`、`AnimTimer`、`FlashTimer`） |
| `yaul::gamemath` | `Rgb1555`、`Fix16`（16.16 固定小数点、`sin16`/`cos16`/`sin_cos16`/`floor_shift_i32`/`sqrt`/`inv_sqrt`/`tan`/`atan2`/`asin`/`acos`）、`GteMatrix`（bit-exact PS1 4.12）、`Int16Vec2`/`Int16Vec3`/`Int32Vec*`/`Uint*Vec*`/`Vec2`/`Vec3`、`Mat33`/`Mat43`/`MatrixStack`、`Quat`（`nlerp`/`slerp`/行列変換） |
| `yaul::vdp2` (+ `alloc`, `cell`, `effects`) | シャドウレジスタミラー、`Vdp2VramAlloc`、CRAM Mode 0/1/2（`cram_write_rgb888` / `cram_write_palette_rgb888`）、Hi-Res 倍密度インタレース（`Res640x448i`/`Res704x448i`/`Res640x480i`/`Res704x480i`、`set_resolution`、`is_odd_field`/`is_pal`）、NBG0 1024×512 8bpp ビットマップ（`setup_nbg0_hires_8bpp_bitmap`、`clear_hires_8bpp`、`fill_hires_8bpp_rect`、LWRAM 安全 CPU-DMAC Ch1 `blit_8bpp_rect_1024`）、NBG0..NBG3/RBG0/RBG1 ビットマップおよびセル／タイルマップモード、96 バイト RBG0 回転テーブル・16/32-bit 係数テーブル（Mode 7 透視地面）、ラインスクロール、垂直セルスクロール、ラインカラー画面、ハードウェアカラー演算、特殊機能/スプライト制御、W0/W1/ライン/スプライトウィンドウ |
| `yaul::vdp1` (+ `sync`) | 32 バイト境界 `CommandTable`（Bank16..256/CLUT16 拡大縮小・変形スプライト、メッシュ、半透明、シャドウ、グーロー、ユーザークリップ、ジャンプ/スキップ）、`VramPartitions`、`upload_8bpp_texture`、`init_env`/`apply_env`（Hi-Res 8bpp `>352`・倍密度インタレース `>256` 対応）、ダブルバッファ非同期 `vdp1::sync`（SCU DMA `Level0` + `SpriteEnd`） |
| `yaul::vdp` | SCU `VBlank-IN` / `VBlank-OUT` 割り込み駆動の統合フレーム同期、VDP1 コミット・SMPC 自動ポーリング |
| `yaul::dbgio` (+ `vdp1_font`, `serial`) | 8×8 ASCII ビットマップフォント、VDP2 NBG0 コンソール（RGB1555 / 8bpp インデックス）、VDP1 4bpp CLUT16 `Vdp1Font`（NBG0 無効時でも描画可）、SH7604 SCI `SerialConsole` |

## ビルドと実行

`build-saturn.sh` に `iso2bin2352.py`（および任意の Rust 高速版 `tools/iso2bin2352`）が組み込まれており、ビルドごとに ISO9660 に加えて **Mednafen / SSF 双方でそのまま起動できる ECMA-130 `MODE1/2352` `.bin`/`.cue`** が自動生成されます。`AUDIO_DIR` / `--audio-dir` によるマルチトラック **CD-DA** マスタリング（44.1 kHz 16-bit ステレオ WAV/PCM、2 秒 pregap 自動付加）と `CARGO_TARGET_DIR` 上書きにも対応しています。

### Windows (PowerShell)

```powershell
# 既定の yaul-showcase をビルド -> out/yaul-showcase.{elf,iso,bin,cue}
.\build.ps1

# SH-2 逆アセンブリを出力 -> out/yaul-showcase.asm
.\build.ps1 -Disasm

# ビルドして Mednafen で起動（日本版 BIOS sega_101.bin、リージョン自動判別オフ）
.\build.ps1 -Run
# 同等コマンド: mednafen -ss.region_autodetect 0 -ss.region_default jp out\yaul-showcase.cue

# Phase 3 全サブシステム検証
.\build.ps1 -Example yaul-phase3 -Run

# Phase 4 描画・操作デモ（十字キー移動 / L,R 回転 / A,B 拡縮 / X 色オフセット / Y モザイク / Z 自動 / Start リセット）
.\build.ps1 -Example yaul-phase4 -Run

# Phase 5 M68EC000 + SCSP ミキサー（A/B/C/X 発音 / 上下音量 / 左右パン / Y シーケンス / Start 消音）
.\build.ps1 -Example yaul-phase5 -Run

# Phase 6 SCSP DSP リバーブ + CDFS WAV（A CHIME.WAV / B BEAT.WAV 切替 / X DSP / L,R ウェット / 上下音量 / Y 自動 / Start 消音）
.\build.ps1 -Example yaul-phase6 -Run

# Phase 7 縦スクロール STG『STARBLADE』（Start 開始 / 十字キー移動 / A,C ショット / B シールド / X DSP / Y AI デモ）
.\build.ps1 -Example yaul-game -Run

# Phase 8 libyaul 機能対照デモ（7 項目自己診断 + Mode 7/Cell/LS/W0/CC + Vdp1Font；十字キー移動 / A W0 / B LS / X CC / Start リセット）
.\build.ps1 -Example yaul-parity -Run

# Phase 9 高レベルランタイムデモ（8 項目自己診断 + 3D 歩行/水面/CCD/ADX/IMA/SLZ1/Dual SH-2；A アニメ / B ジャンプ / X 水面 / 十字キー回転 / Start リセット）
.\build.ps1 -Example yaul-engine-demo -Run

# ホスト単体テスト・オフラインツール検証（Docker 不要）
cargo test -p yaul-engine
python tools/test_tools.py
python tools/check_build.py yaul-engine-demo

# 最小サンプル vdp2-hello
.\build.ps1 -Example vdp2-hello -Run

# docker/Dockerfile・build-saturn.sh・iso2bin2352.py・sh2eb-linker-wrapper 更新後のイメージ再構築
.\build.ps1 -RebuildImage
```

### Linux / macOS (Docker)

```bash
# 初回のみツールチェーンイメージを構築（binutils / rustc_codegen_gcc / gcc/libgccjit）
docker build -t segasaturn-rust-toolchain -f docker/Dockerfile .

# 任意のサンプルをビルド -> out/<example>.{elf,iso,bin,cue}
docker run --rm \
  -v "$(pwd):/workspace" \
  -v segasaturn-cargo-cache:/root/.cargo/registry \
  segasaturn-rust-toolchain yaul-parity

# Mednafen で起動
mednafen -ss.region_autodetect 0 -ss.region_default jp out/yaul-parity.cue
```

## SH-2 / セガサターン技術上の要点

- **ターゲットプレースホルダとアセンブリ制約**：`targets/sh2eb-unknown-none.json` は rustc フロントエンド用にビッグエンディアン 32-bit `"arch": "mips"` をプレースホルダとして使用し、`sh2eb-linker-wrapper` が `EM_MIPS` を `EM_SH` に書き換えます。Rust ソース内でインライン `asm!`/`global_asm!` は使わず、アセンブリは `crates/yaul/asm/` に集約しています。
- **先頭アンダースコア ABI**：`sh2eb-elf-gcc` は `__USER_LABEL_PREFIX__ = "_"` が既定のため、公開アセンブリシンボルには `_` を付与し（例：`_saturn_main`、`_sh2_sr_set`）、リンカスクリプトでも `___heap_start` / `___heap_end` / `___slave_stack` を提供しています。
- **デュアル SH-2 キャッシュ一貫性**：Master / Slave SH-2 は独立したキャッシュを持ちスヌーピングがないため、共有メールボックスやカウンタはキャッシュスルー領域（`0x2000_0000 | addr`、`yaul::cpu::dual::uncached_ptr`）経由でアクセスします。
- **`libgcc` リンク順序**：GCC の SH-2 バックエンドは `___udivsi3`、`___ashlsi3`、`___ashrsi3`、`___lshrsi3` に対してレジスタ保存 ABI を仮定しています。`sh2eb-linker-wrapper` は `libcompiler_builtins-*.rlib` **より前**に `-lgcc` を挿入し、強シンボルの `libgcc.a` を優先させています。
- **HWRAM ヒープとスタック配置**：ヒープは `__heap_start..0x060F0000`（SCU DMA 転送元として安全）、Slave スタックは `0x060F0000..0x060F7FFC`（32 KiB）、Master スタックは `0x060F8000..0x060FFFFC`（32 KiB）です。
- **SMPC コマンド排他**：非同期 VBlank-OUT `INTBACK` と同期コマンド（`SSHON`/`SSHOFF`/`SNDOFF`/`RESDISA`）は `COMREG` を共有するため、`yaul::smpc::smc_call()` は `INTBACK` を一時停止して `SF.0 == 0` を確認してから送信します。
- **VDP2 ハードウェア制約**：大半の VDP2 レジスタはライトオンリーのため `SHADOW_REGS[144]` でミラー管理しています。`TVMD.DISP == 0` 中は `TVSTAT.VBLANK` が常時 `1` になるため画面消灯前に VBlank を待ち、VRAM / CRAM へは 16/32-bit 書き込みのみを使用します（8bpp 単ピクセルは 16-bit RMW）。
- **VDP1 描画開始タイミング**：`FBCR = 0x0000`（1 サイクル自動切替）では `PTMR = 0x0002`（フレーム切替時に自動描画開始）を用い、VBlank-IN での `PTMR = 0x0001` 起動による VBlank-OUT 途切れを防いでいます。
- **CD-Block 転送幅の違い**：セクタバッファ読み込み（`0x6300`）は **`0x2581_8000`（`DTR`）の 32-bit 読み込み**と `HIRQ_EHST` 待ちを行う一方、メタデータ取得コマンド（`0x0200` TOC、`0x2000`/`0x2001` Subcode、`0x7300` File Info）は `HIRQ_EHST` を立てず、実機・SSF R38 では **`0x2589_8000`（`DATATRNS`）の 16-bit 読み込み**が必要です。

## エミュレータ検証結果

### Phase 3（`yaul-phase3`, `PASS: 5/5`）
- `SLAVE SH-2`：`[PASS]`（`CPU:SLV`、60 fps で `OPS` 増加、正確な三角数 `ACC`）
- `CD-Block + CDFS`：`[PASS]`（`ROOT:4`、ISO9660 から 75 バイトの `ABS.TXT` を読み込み）
- `SCU DSP`：`[PASS]`（`123*456=56088`、`DSP_END` 割り込み `IRQ:1`）
- `BIOS BUP`：`[PASS]`（Mednafen 再起動を跨いで 32 KiB `.bkr` が永続化：`BOOTS:01 -> BOOTS:02`、`FREE:29492B`、`BLKS:509`）
- `SCSP`：`[PASS]`（Slot 0 で 440.1 Hz 16-bit PCM サイン波再生、`CA` と `TICKS` 進行）

### Phase 4（`yaul-phase4`）
- `VDP2 RBG0 + NBG1 + NBG0 + CRAM Mode 1`：`IRQ:000166 -> 000290`、`RBG0` 回転拡大縮小（`ANG:125 ZM:319 -> ANG:245 ZM:265`）+ Color Offset A、独立した `NBG1` パララックス（`N1:250,125 -> 498,249`）、8bpp インデックス `NBG0` HUD
- `VDP1 拡張エフェクト`：`CMD:13` — 4bpp CLUT16 + メッシュ、ユーザークリップ付きグーロー + 半透明、シャドウ回転 + `ZoomPoint::Center` 拡大縮小

### Phase 5（`yaul-phase5`）
- **ツールチェーン**：`binutils-m68k-linux-gnu` を Docker イメージに追加し、`m68k_sound.S` を `YAUL_M68K_DRIVER_BIN` 経由で組み込み
- **Mednafen**：`M68K:PASS MAGIC:YAUL VER:0100 VOL:15`、`HBEAT:0007AC35 -> 000A4D88`（約 86K ループ/秒）、`TIMA:0000023F -> 00000305`（約 99 Hz）、`CMDS:0040 -> 0052`、`ACTV:000F`、`ERR:NONE`、4 波形グーローメーターと `CA` カーソルがリアルタイム動作

### Phase 6（`yaul-phase6`）
- **CDFS WAV パイプライン**：`examples/<name>/cd/` を ISO9660 に自動同梱（`CHIME.WAV` 16-bit 22.05 kHz + `BEAT.WAV` 8-bit 11.025 kHz）
- **SCSP ハードウェア DSP リバーブ/エコー**：`m68k_sound.S`（2,264 B）の 24 ステップ `MPRO` プログラム + 64 KiB リングバッファ（`0x070000..0x07FFFF`、`RBL_RBP = 0x0138`）、4 プリセット（`OFF`/`ECHO`/`HALL`/`ROOM`）
- **Mednafen**：`CD:PASS CHIME:16B/22K BEAT:8B/11K`、`DSP:HALL WET:6`、`RING:042D -> 0582`、`EFREG L:0E21 -> 05C8` / `R:07BD -> 099F`

### Phase 7（`yaul-game` — *STARBLADE*）
- **全サブシステム統合**：`0.BIN` 約 54–56 KiB で VDP2 3 層（バンク付き RBG0 トレンチ + NBG1 星空 + NBG0 HUD + 被弾フラッシュ）、VDP1 CLUT16/RGB1555/Shadow/Mesh/`ZoomPoint`、CDFS WAV 効果音 3 種 + 3 ch BGM + Hall リバーブ、BIOS BUP ハイスコア（`STARBLAD`）と AI デモを統合
- **Mednafen & SSF PreviewVer R38**：`BUP:OK`、`WAV:3/3`、`DSP:HALL`、`M68K:OK`、`RG:1EC3 -> 5467`（`MPRO[0..23]` 書き込み後に `0x0BFE` を終端更新することで SSF 上で DSP リバーブが稼働）、約 60 fps で安定動作

### Phase 8（`yaul-parity` — `libyaul` 機能対照）
- **全 8 サンプルが 0 エラー / 0 警告でビルド成功**（`-Wl,--no-warn-rwx-segments` によりリンカ警告もゼロ）。`iso2bin2352.py` により ECMA-130 **`MODE1/2352` `.bin`/`.cue`** を自動生成
- **両エミュレータで `PASS:7/7`**（`MATH OK`、`MM+R OK`、`DMAQ OK`、`CPU OK`、`CD+E OK T01 QY 7F`、`IO+C OK 5/5 C:4M`、`VDP OK U:FF A:0`）：
  - **Mednafen (`out/yaul-parity.cue`)**：`IRQ:0266 DMA:0222 DRW:0222 -> IRQ:0438 DMA:0394 DRW:0394`。Mode 7 透視グリッド、ウィンドウ `W0` でクリップした NBG1 セル/ラインスクロール、カラー演算による NBG2 半透明ダイヤ格子、夕景 LNCL 空、グーロー立方体、`B256`/`CL16` スプライト、`Vdp1Font` HUD がすべて正常描画
  - **SSF PreviewVer R38 (`out/yaul-parity.cue` & `out/yaul-game.cue`)**：CUE エラーなしでそのまま起動し、`yaul-parity` が `PASS:7/7`（`IRQ:0301 DMA:0268 DRW:0268 -> IRQ:0474 DMA:0441 DRW:0441`）、`yaul-game` も正常稼働（`BUP:OK WAV:3/3 DSP:HALL M68K:OK RG:3EF1`）
- **主な実機互換性修正**：
  - CD-Block メタデータ転送（`0x0200`、`0x2000`、`0x2001`、`0x7300`）の `HIRQ_EHST` 待ちを削除し、読み込み口を `0x2589_8000`（`DATATRNS`）16-bit に変更（セクタ転送 `0x6300` は `0x2581_8000` 32-bit を維持）。
  - VDP2 `KTCTL.RAKDBS` を `ST-058` 極性（`Bits32 = 0`、`Bits16 = 1`）へ修正、`KTAOF` シフト量を `>> 18`（32-bit）/ `>> 17`（16-bit）へ修正、`vdp2::init()` に `ZMXIN1/ZMYIN1 = 1` を追加。

### Phase 9（`yaul-engine-demo` — `celsowm/libsaturn` 統合）
- **ホストテスト & オフラインツール**：`cargo test -p yaul-engine`（**51/51 合格**、0.00s、0 警告）、`python tools/test_tools.py`（**13/13 合格**：`satlz.py`、`bake_assets.py`、`check_build.py`）。
- **全 9 サンプルが 0 エラー / 0 警告でビルド成功**（`yaul-engine-demo`：`0.BIN` 約 165.6 KiB、HWRAM 17.1%、`check_build.py` で 270/270 `MODE1/2352` セクタ検証済み）。
- **両エミュレータで `PASS:8/8`（Mednafen / SSF PreviewVer R38 で完全一致描画）**：
  - `3D+G OK 2100`、`ANIM OK WK`、`WATR OK ON`、`PH2T OK E7 TY`、`PH3C OK`、`SLZ  OK BP:Y`、`AUD  AIS CD:Y`、`PAR  OK C3 S1 RY`（Master + Slave SH-2、FRT `Profiler`、2-way Cache RAM）。
  - **Mednafen**：`IRQ:0179 DRW:0043 -> IRQ:0363 DRW:0227`（184/184 = 60 fps 張り付き）；**SSF PreviewVer R38**：`PASS:8/8`（`IRQ:0765 DRW:0659`、`MS--`、`------`）。

## ライセンスとクレジット

[MIT License](LICENSE) の下で公開しています（Copyright (c) 2026 romchina）。

クレジット：
- [`yaul-org/libyaul`](https://github.com/yaul-org/libyaul)（MIT）— アーキテクチャ参考および `boot/ip.sx` の元実装（Copyright (c) 2012-2019 Anders Montonen）
- [`celsowm/libsaturn`](https://github.com/celsowm/libsaturn)（MIT）— 高レベルランタイム、`SLZ1`、IMA ADPCM / CRI ADX v3、PS1 GTE 演算、物理、オフラインツール仕様の参考
- [`rust-lang/rustc_codegen_gcc`](https://github.com/rust-lang/rustc_codegen_gcc) — SuperH SH-2 向け Rust コード生成バックエンド
