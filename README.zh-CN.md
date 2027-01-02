# yaul-rs — Rust on Sega Saturn (SH-2)

[English](README.md) | [日本語](README.ja.md) | **中文**

基于 **`rustc_codegen_gcc` (`libgccjit`)** 的世嘉土星（Sega Saturn）纯 Rust `#![no_std]` (+ `alloc`) 开发框架，参考 `yaul-org/libyaul` 模块划分以地道 Rust API 重写核心子系统，并在 Docker 容器内完成交叉编译与 ISO/BIN/CUE 打包。

## 实机级双模拟器截图（Screenshots）

| Mednafen (`yaul-parity`, `PASS:7/7`) | SSF PreviewVer R38 (`yaul-parity`, `PASS:7/7`) | SSF PreviewVer R38 (*STARBLADE*) |
| :---: | :---: | :---: |
| ![Mednafen yaul-parity](docs/screenshots/yaul-parity-mednafen.png) | ![SSF yaul-parity](docs/screenshots/yaul-parity-ssf.png) | ![SSF yaul-game](docs/screenshots/yaul-game-ssf.png) |

| Mednafen (`yaul-engine-demo`, `PASS:8/8`) | SSF PreviewVer R38 (`yaul-engine-demo`, `PASS:8/8`) |
| :---: | :---: |
| ![Mednafen yaul-engine-demo](docs/screenshots/yaul-engine-mednafen.png) | ![SSF yaul-engine-demo](docs/screenshots/yaul-engine-ssf.png) |

## Workspace 结构

```text
crates/yaul/              # 纯 Rust Sega Saturn SDK（零 C 依赖，仅含极少 SH-2/M68K 汇编原语）
  asm/crt0.S              # _start 入口、栈初始化、.bss 清零、跳转 _saturn_main
  asm/sh2.S               # sr/vbr/nop/sleep、cache purge、双核 Slave SH-2 入口/ICI ISR 与异常跳板
  asm/m68k_sound.S        # 纯 MC68000 SCSP 多声部声音驱动 + 24 步硬件 DSP 混响/回声（11.3 MHz 68EC000）
  asm/m68k_sound.ld       # M68K 向量表（0x000000）与代码段（0x000400）链接脚本
  src/lib.rs              # 统一导出与 yaul::init()
examples/yaul-showcase/   # Phase 2 演示：VDP1 3D 立方体 + 纹理精灵 + SCU IRQ/DMA + SMPC RTC + alloc 堆
examples/yaul-phase3/     # Phase 3 全子系统验证：双核 SH-2 + CD-Block/CDFS + SCU DSP + BIOS BUP + SCSP
examples/yaul-phase4/     # Phase 4 图形与交互演示：RBG0 旋转缩放 + NBG1 视差 + CRAM + VDP1 进阶特效 + 手柄交互
examples/yaul-phase5/     # Phase 5 音频与交互演示：M68EC000 声卡驱动 + 共享邮箱 + 4 声部复音混音器
examples/yaul-phase6/     # Phase 6 音频管线演示：SCSP 硬件 DSP 混响/回声 + ISO9660/CDFS WAV 加载与 VU 表
examples/yaul-game/       # Phase 7 完整可玩纵版射击游戏 STARBLADE（整合全部子系统 + AI 演示）
crates/yaul-engine/       # 吸收自 celsowm/libsaturn 的高层 #![no_std] 游戏运行时（支持宿主机 cargo test）
  src/math.rs             # Fix16/Vec/Mat33/Mat43/Mat4/Quat/Rgb1555/GteMatrix + yaul 互转
  src/render3d.rs         # 近/屏裁剪、Scene3d Painter 排序、Orbit/Follow 相机、WorldLod3d
  src/anim3d.rs           # Skeleton3d、混合 AnimPlayer3d、Root Motion、CPU 蒙皮与顶点动画
  src/water.rs            # 动态 VDP1 WaterPlane 水面网格、波高采样、浮力与离线烘焙
  src/physics2.rs         # Physics2World（代际句柄/移动平台/传感器）、Terrain2、Character2
  src/physics3.rs         # Obb3 球体扫掠、多碰撞 sphere3_ccd_step、滚动 Physics3World
  src/sprite2d.rs         # SpriteAtlas、SpriteAnimPlayer、SpriteBatch 与精确 TateLayout 竖屏映射
  src/audio.rs            # IMA ADPCM（1024 帧块）、CRI ADX v3、DiscStreamScheduler、MusicPlayer
  src/data.rs             # SLZ1 流式/原地解压、SaveSchema CRC32/BUP、AssetRegistry 与 BlockCache
  src/runtime.rs          # 主从双 SH-2 ParallelRuntime、层级 Profiler（FRT）、Timeline 与任务调度
tools/                    # 宿主机离线烘焙与校验工具（satlz.py、bake_assets.py、check_build.py、test_tools.py）
examples/yaul-engine-demo/# Phase 9 旗舰演示：3D 骨骼角色 + 水面 + CCD 球 + ADX/IMA + SLZ1 + 双核（PASS:8/8）
examples/yaul-parity/     # Phase 8 libyaul 全功能对齐展示：Mode 7/Cell/LS/W0/CC + Vdp1Font + 7 项自检
examples/vdp2-hello/      # 极简 VDP2 + dbgio 示例
boot/                     # saturn.ld 链接脚本（含主/从 32 KiB 独立栈）、IP.BIN 模板与 ISO 元数据文件
targets/                  # sh2eb-unknown-none.json 自定义目标定义
docker/                   # Dockerfile、build-saturn.sh、iso2bin2352.py 与 sh2eb-linker-wrapper
```

## 已移植的 `yaul` 模块

| 模块 | 功能 |
| --- | --- |
| `yaul::bios` | BIOS 时钟模式查询/切换（26/28 MHz）、断电保留内存、CD 播放器跳转 |
| `yaul::cpu::{intc,cache,frt,divu,dmac,dual,exceptions,sci,ubc,wdt}` | SH-2 中断屏蔽与 BIOS CPU 向量（`0x0600_0310`）、Cache 刷新/无缓存地址/2-Way Cache RAM（`0xC000_0000`）、FRT 微秒计时、DIVU 硬件除法、CPU-DMAC（含异步/固定源/链式）、双核 Slave SH-2 启动与 `MINIT`/`SINIT` 同步、CPU 异常捕获与红屏诊断、SH7604 SCI 串口、UBC 硬件断点、WDT 看门狗/间隔定时器 |
| `yaul::scu::{ic,dma,dma_queue,dsp,timer}` | SCU 中断控制器（BIOS 向量安装/掩码）、3 级 SCU DMA（含异步/Indirect 模式与 LWRAM 安全回退）、IRQ 驱动 `dma_queue` 环形队列（默认 `Level::Level1`）、SCU DSP 微码加载/单步/执行/数据 RAM I/O 与 `DSP_END` 中断、Timer 0/1 |
| `yaul::cs0::{dram_cart,usb_cart,arp}` | A-Bus CS0 扩展卡接口：1 MiB/4 MiB 扩展 DRAM 卡探测与读写、FTDI USB 开发卡 FIFO + CRC32 日志协议、Action Replay Plus (ARP) 探测与通信握手 |
| `yaul::mm` | 基于 HWRAM（约 910 KiB，`__heap_start..0x060F0000`）的 IRQ 安全 `#[global_allocator]`、`RegionAllocator` 分离链表分配器、1 MiB `mm::lwram` 管理（含 4 字节对齐 RAII `LwramBuf`），以及 `mm::extram`（`ST-TECH-47` 1 MiB / 4 MiB 扩展 RAM 卡自动探测与分配、`CartKind`、RAII `ExtramBuf`） |
| `yaul::smpc::{pad,peripheral,rtc}` | SMPC `INTBACK` 异步中断采集、安全暂停与同步命令（`SSHON`/`SSHOFF`/`SNDON`/`SNDOFF`/`RESENAB`/`RESDISA`）、RTC BCD 解码、手柄/3D 模拟/赛车方向盘/飞行摇杆/鼠标/键盘/光枪与 6 口 Multitap 全外设解码 |
| `yaul::cd` (+ `cd::ext`) | CD-Block（`0x2589_0000`）命令执行、状态/硬件信息查询、CD-DA 播放/暂停/定位/扫描、TOC/Session/Subcode Q&RW 读取、内置文件系统（`0x70..0x74`）、CPU-DMAC `DTR` 传输与非阻塞异步扇区读取 |
| `yaul::fs::{cdfs,romdisk,wav}` | ISO9660 只读解析（含 `DirCache` 根目录缓存与单次寻道零分配 `read_range`）、`-rom1fs-` 只读 ROMDisk 解析与内存构建器 `RomdiskBuilder`、RIFF/WAVE PCM 解析与 SCSP 上传（8/16-bit、无浮点 `OCT/FNS`） |
| `yaul::scsp` | SCSP 声音控制器（`0x25A0_0000` Sound RAM / `0x25B0_0000` 寄存器）、`SNDOFF`/`SNDON`、16-bit PCM 槽位正弦波播放与 `CA` 监控、CD-DA 音量控制、M68K 驱动加载接口 |
| `yaul::scsp::m68k` | 真实 Motorola 68EC000 声音驱动客户端（Sound RAM `0x1000` 无锁邮箱、SCSP 24 步硬件 DSP `OFF`/`ECHO`/`HALL`/`ROOM`、Heartbeat/Timer A/`CA`/`EFREG` 峰值/Ring 缓冲遥测、4 种波形与多声部混音控制） |
| `yaul::bup` | 世嘉土星 BIOS Backup RAM（`0x0600_0354` / `0x0600_0358`）32 KiB 内置 SRAM 格式化、读写、校验、删除与目录枚举 |
| `yaul::game` | 通用 `#![no_std]` 游戏工具（`Rng32` xorshift32、`Aabb` 碰撞箱、`AnimTimer` 帧动画、`FlashTimer` 闪光衰减） |
| `yaul::gamemath` | `Rgb1555`、`Fix16`（16.16 定点、`sin16`/`cos16`/`sin_cos16`/`floor_shift_i32`/`sqrt`/`inv_sqrt`/`tan`/`atan2`/`asin`/`acos`）、`GteMatrix`（bit-exact PS1 4.12）、`Int16Vec2`/`Int16Vec3`/`Int32Vec*`/`Uint*Vec*`/`Vec2`/`Vec3`、`Mat33`/`Mat43`/`MatrixStack`、`Quat`（`nlerp`/`slerp`/旋转矩阵） |
| `yaul::vdp2` (+ `alloc`, `cell`, `effects`) | 影子寄存器镜像、`Vdp2VramAlloc`、CRAM Mode 0/1/2（`cram_write_rgb888` / `cram_write_palette_rgb888`）、Hi-Res 双倍隔行扫描（`Res640x448i`/`Res704x448i`/`Res640x480i`/`Res704x480i`、`set_resolution`、`is_odd_field`/`is_pal`）、NBG0 1024×512 8bpp 位图（`setup_nbg0_hires_8bpp_bitmap`、`clear_hires_8bpp`、`fill_hires_8bpp_rect`、LWRAM 安全 CPU-DMAC Ch1 `blit_8bpp_rect_1024`）、NBG0..NBG3/RBG0/RBG1 位图与 Cell/Tilemap 模式、RBG0 96 字节旋转表与 16/32-bit 系数表（Mode 7 透视地面）、Line Scroll、Vertical Cell Scroll、Line Color Screen、Hardware Color Calculation、Special Function/Sprite 控制、W0/W1/Line/Sprite 窗口 |
| `yaul::vdp1` (+ `sync`) | 32 字节对齐 `CommandTable`（含 Bank16..256/CLUT16 缩放与变形精灵、Mesh、半透明、Shadow、Gouraud、UserClip、跳转/跳过）、`VramPartitions` 分区分配器、`upload_8bpp_texture`、`init_env`/`apply_env`（支持 Hi-Res 8bpp `>352` 与双倍隔行 `>256`）与双缓冲异步 `vdp1::sync`（SCU DMA `Level0` + `SpriteEnd`） |
| `yaul::vdp` | 基于 SCU `VBlank-IN` / `VBlank-OUT` 中断的统一帧同步、VDP1 提交流程与 SMPC 自动轮询 |
| `yaul::dbgio` (+ `vdp1_font`, `serial`) | 8×8 ASCII 点阵字体、VDP2 NBG0 调试终端（RGB1555 / 8bpp 索引色）、VDP1 4bpp CLUT16 `Vdp1Font`（NBG0 关闭时可用）与 SH7604 SCI `SerialConsole` |

## 构建与运行

`build-saturn.sh` 已集成 `iso2bin2352.py`（以及可选的 Rust 原生加速器 `tools/iso2bin2352`），每次构建都会自动生成 ISO9660 以及兼容 **Mednafen** 和 **SSF** 的 **`MODE1/2352` `.bin`/`.cue`** 镜像；同时支持 `AUDIO_DIR` / `--audio-dir` 多音轨红皮书 **CD-DA** 封盘（44.1 kHz 16-bit 立体声 WAV/PCM，自动附带 2 秒 pregap）和外部工程的 `CARGO_TARGET_DIR` 覆盖。

### Windows (PowerShell)

```powershell
# 默认构建并打包 yaul-showcase（输出 out/yaul-showcase.{elf,iso,bin,cue}）
.\build.ps1

# 构建并输出 SH-2 反汇编到 out/yaul-showcase.asm
.\build.ps1 -Disasm

# 构建并直接启动本机 Mednafen（关闭自动区域检测，使用日版 BIOS sega_101.bin）
.\build.ps1 -Run
# 等价命令：mednafen -ss.region_autodetect 0 -ss.region_default jp out\yaul-showcase.cue

# 构建并运行 Phase 3 全子系统硬件验证演示
.\build.ps1 -Example yaul-phase3 -Run

# 构建并运行 Phase 4 图形与交互演示（方向键平移 / L,R 旋转 / A,B 缩放 / X 色偏 / Y 马赛克 / Z 自动切换 / Start 重置）
.\build.ps1 -Example yaul-phase4 -Run

# 构建并运行 Phase 5 M68EC000 + SCSP 复音混音器（A/B/C/X 触发声部 / 上下主音量 / 左右声像 / Y 自动音序 / Start 静音恢复）
.\build.ps1 -Example yaul-phase5 -Run

# 构建并运行 Phase 6 SCSP DSP 混响/回声 + CDFS WAV（A 触发 CHIME.WAV / B 开关 BEAT.WAV / X 切换 DSP / L,R 湿声 / 上下主音量 / Y 自动音序 / Start 静音）
.\build.ps1 -Example yaul-phase6 -Run

# 构建并游玩纵版射击游戏 STARBLADE（Start 开始 / 方向键移动 / A,C 射击 / B 护盾 / X 切换 DSP 预设 / Y 返回 AI 演示）
.\build.ps1 -Example yaul-game -Run

# 构建并运行 libyaul 全功能对齐展示（7 项自检 + Mode 7/Cell/LS/W0/CC + Vdp1Font；方向键平移 / A 切换窗口 / B 切换行卷动 / X 切换混合 / Start 重置）
.\build.ps1 -Example yaul-parity -Run

# Phase 9 高层运行时旗舰演示（8 项自检 + 3D 骨骼角色/水面/CCD/ADX/IMA/SLZ1/双核；A 切动作 / B 跳跃 / X 开关水面 / 方向键旋转 / Start 重置）
.\build.ps1 -Example yaul-engine-demo -Run

# 宿主机单元测试与离线工具校验（无需 Docker）
cargo test -p yaul-engine
python tools/test_tools.py
python tools/check_build.py yaul-engine-demo

# 构建极简示例 vdp2-hello
.\build.ps1 -Example vdp2-hello -Run

# 修改 docker/Dockerfile、build-saturn.sh、iso2bin2352.py 或 sh2eb-linker-wrapper 后重建镜像
.\build.ps1 -RebuildImage
```

### Linux / macOS (Docker)

```bash
# 首次构建工具链镜像（编译 binutils、rustc_codegen_gcc、gcc/libgccjit）
docker build -t segasaturn-rust-toolchain -f docker/Dockerfile .

# 构建任意示例 -> out/<example>.{elf,iso,bin,cue}
docker run --rm \
  -v "$(pwd):/workspace" \
  -v segasaturn-cargo-cache:/root/.cargo/registry \
  segasaturn-rust-toolchain yaul-parity

# 使用 Mednafen 运行
mednafen -ss.region_autodetect 0 -ss.region_default jp out/yaul-parity.cue
```

## 关键 SH-2 技术要点

- **目标占位与汇编限制**：`targets/sh2eb-unknown-none.json` 使用 `"arch": "mips"` 大端 32 位作为前端占位（Rust 内置无 SuperH），`sh2eb-linker-wrapper` 会将 `rustc` 产出的 `EM_MIPS` 头重写为 `EM_SH`。请勿在 Rust 代码内直接编写 `asm!`/`global_asm!`，汇编统一放在 `crates/yaul/asm/`。
- **前导下划线 ABI**：`sh2eb-elf-gcc` 默认 `__USER_LABEL_PREFIX__ = "_"`，汇编导出符号需带前导 `_`（例如 `_saturn_main`、`_sh2_sr_set`），链接脚本符号需同时提供 `___heap_start` / `___heap_end` / `___slave_stack`。
- **双核主/从 Cache 一致性**：Master 与 Slave SH-2 各自拥有独立片上 Cache 且无硬件窥探，共享邮箱/计数器需通过无缓存镜像（`0x2000_0000 | addr`，见 `yaul::cpu::dual::uncached_ptr`）访问。
- **`libgcc` 与 `compiler_builtins` 链接顺序**：GCC SH-2 后端对 `___udivsi3`、`___ashlsi3`、`___ashrsi3`、`___lshrsi3` 假定的是保留 `r2` 等寄存器的特殊汇编 ABI。`sh2eb-linker-wrapper` 会在 `libcompiler_builtins-*.rlib` **之前**插入 `-lgcc`，确保强符号的 `libgcc.a` 汇编实现优先于弱符号的 Rust `compiler_builtins` 实现。
- **HWRAM 堆与主/从栈布局**：堆位于 `__heap_start..0x060F0000`（可直接作为 SCU DMA 源地址）；Slave 栈位于 `0x060F0000..0x060F7FFC`（32 KiB），Master 栈位于 `0x060F8000..0x060FFFFC`（32 KiB）。
- **SMPC 命令互斥**：异步 VBlank-OUT `INTBACK` 与同步命令（如 `SSHON`/`SSHOFF`/`SNDOFF`/`RESDISA`）共享 `COMREG`，`yaul::smpc::smc_call()` 会先暂停 `INTBACK` 并等待 `SF.0 == 0` 再发命令，避免死锁。
- **VDP2 硬件访问约束**：绝大部分 VDP2 寄存器只写（`yaul::vdp2` 维护 `SHADOW_REGS[144]` 影子镜像）；`TVMD.DISP == 0` 时 `TVSTAT.VBLANK` 恒为 1，关屏前必须先等 VBlank；VRAM 与 CRAM 仅使用 16/32-bit 写入（8bpp 单像素使用 16-bit RMW）。
- **VDP1 帧触发时机**：在 `FBCR = 0x0000`（单周期自动切换帧缓冲）下使用 `PTMR = 0x0002`（帧切换后自动开始绘制），避免在 VBlank-IN 用 `PTMR = 0x0001` 启动导致 VBlank-OUT 截断复杂命令列表。
- **CD-Block 传输宽度差异**：扇区缓冲读（`0x6300`）走标准 **`0x2581_8000` 32-bit 读取（`DTR`）**并等待 `HIRQ_EHST`；而元数据命令（`0x0200` TOC、`0x2000`/`0x2001` Subcode、`0x7300` File Info）不会置位 `HIRQ_EHST`，在真机/SSF R38 下必须走 **`0x2589_8000`（`DATATRNS`）16-bit 读取**。

## Mednafen 与 SSF 验证结果

### Phase 3（`yaul-phase3`，`PASS: 5/5`）
- `SLAVE SH-2`：`[PASS]`（`CPU:SLV`，`OPS` 随帧率 60 fps 递增，`ACC` 为精确三角和）
- `CD-Block + CDFS`：`[PASS]`（`ROOT:4`，读取 `ABS.TXT` 75 字节并输出内容）
- `SCU DSP`：`[PASS]`（`123*456=56088`，`DSP_END` 中断触发 `IRQ:1`）
- `BIOS BUP`：`[PASS]`（正常关闭 Mednafen 后 `.bkr` 32 KiB 落盘，不重建镜像二次启动实测 `BOOTS:01 -> BOOTS:02` 跨重启持久化，`FREE:29492B`, `BLKS:509`）
- `SCSP`：`[PASS]`（Slot 0 440.1 Hz 16-bit PCM 正弦波，`CA` 与 `TICKS` 持续推进）

### Phase 4（`yaul-phase4`）
- `VDP2 RBG0 + NBG1 + NBG0 + CRAM Mode 1`：间隔 2s 两帧实测 `IRQ:000166 -> 000290`、`RBG0` 硬件旋转缩放（`ANG:125 ZM:319 -> ANG:245 ZM:265`）叠加 Color Offset A 色偏、`NBG1` 透明视差网格独立滚动（`N1:250,125 -> 498,249`）、`NBG0` 8bpp 索引色 HUD 清晰显示
- `VDP1 进阶特效`：`CMD:13` 全部完整绘制 — 左侧 4bpp CLUT16 + Mesh 棋盘格透明精灵、中间白框 UserClip 精确裁剪 Gouraud+半透明多边形与半透明徽章、右侧底座 + Shadow 旋转阴影 + `ZoomPoint::Center` 缩放精灵

### Phase 5（`yaul-phase5`）
- **工具链扩展**：Docker 镜像新增 `binutils-m68k-linux-gnu` 层，`build-saturn.sh` 汇编纯 MC68000 `m68k_sound.S`（1,580 字节，含 1,024 字节向量表与 556 字节驱动代码）并通过 `YAUL_M68K_DRIVER_BIN` 嵌入 `crates/yaul`
- **SH-2 ↔ M68EC000 隔离与实测**：`SoundDriver::boot()` 后由 68EC000 独占 SCSP 寄存器（`0x100000`），避免 `MSLC`/`CA` 与 `KYONEX` 竞争；间隔 2s 两帧实测 `M68K:PASS MAGIC:YAUL VER:0100 VOL:15`、`HBEAT:0007AC35 -> 000A4D88`（约 86K 循环/秒）、`TIMA:0000023F -> 00000305`（约 99 Hz）、`CMDS:0040 -> 0052`（`ST:01 -> ST:04`、`ACTV:000F`、`ERR:NONE`、`VDP1:33`），4 路复音（`TRI`/`SIN`/`SQR`/`SAW`）的 VDP1 Gouraud 电平条、声像滑块、`CA` 游标与心跳进度条全部实时推进

### Phase 6（`yaul-phase6`）
- **CDFS WAV 管线**：`build-saturn.sh` 自动将 `examples/<name>/cd/` 打入 ISO9660（含 `CHIME.WAV` 16-bit 22.05 kHz `32,812 B` 与 `BEAT.WAV` 8-bit 11.025 kHz `11,069 B`，ISO 共 6 文件 / 273 扇区）
- **SCSP 硬件 DSP 混响/回声**：`m68k_sound.S`（`2,264 B`）新增 24 步立体声交叉反馈 `MPRO` 微码（`NOFL` = `w3` bit 8）、64 KiB 延迟环形缓冲（`0x070000..0x07FFFF`，`RBL_RBP = 0x0138`）及 4 种预设（`OFF`/`ECHO`/`HALL`/`ROOM`），实时发布 `EFREG[14..15]` 峰值与环形缓冲活动度
- **Mednafen 实测（间隔 2s 两帧，`Clean exit=True`）**：`CD:PASS CHIME:16B/22K BEAT:8B/11K`、`M68K:PASS`、`HBEAT:00046DD2 -> 000642A7`、`TIMA:01DA -> 029E`、`DSP:HALL WET:6`、`RING:042D -> 0582`、`EFREG L:0E21 -> 05C8` / `R:07BD -> 099F`、`CMDS:0017 -> 0020`、`ACTV:000F`、`ERR:NONE`、`VDP1:38`；右侧 3 条 VDP1 Gouraud VU 表随实时湿声/环缓冲幅度明显跳动
- **全工作空间零回归**：`vdp2-hello`、`yaul-showcase`、`yaul-phase3`、`yaul-phase4`、`yaul-phase5`（已补齐 `WaveBank::is_8bit`）、`yaul-phase6` 全部零 Rust 警告构建通过

### Phase 7（`yaul-game` — *STARBLADE*）
- **子系统全整合**：`0.BIN` 仅 `53,856 B`（ISO 7 文件 / 266 扇区，`532 KiB`），集成 VDP2 3 层（倾转缩放 RBG0 深空战壕 + NBG1 视差星空 + NBG0 HUD + Color Offset A 打击闪光）、VDP1 精灵管线（CLUT16 倾转战机/Drone/Fighter/3 帧爆炸、32×32 RGB1555 重型巡洋舰 + 血条、Shadow 阴影、Mesh 护盾、`ZoomPoint::Center` 宝石）、CDFS 3 个 `.WAV` 音效（`LASER.WAV`、`BOOM.WAV` 8-bit、`PICKUP.WAV`）+ 3 声部 Chiptune BGM + SCSP Hall Reverb、BIOS BUP 高分存档（`STARBLAD`）及 AI 演示模式
- **Mednafen 实测（间隔 2.5s 两帧，`Clean exit=True`）**：`BUP:OK`、`WAV:3/3`、`DSP:HALL`、`M68K:OK`、`SCR:002300 -> 005100`（`HI:005100`、`WV:03 -> WV:04`）、`EF:03CC -> 0369`、`IRQ:000412 -> 000564`（稳跑 60 fps）、`RTC:01:43:38 -> 01:43:40`、`V:032 -> 028`
- **SSF PreviewVer R38 实测与真机兼容性修复（`MODE1/2352` + 完整 EDC/ECC，开启声音与窗口 VSync）**：
  - 将 `yaul::cd` 数据口修正为世嘉 SBL 标准 **`0x2581_8000` 32-bit 读取**（`16-bit` 读取在 SSF/Yabause 下返回 `0`），并补齐 `CD_STATUS_WAIT` 重试与 `HIRQ_ESEL`/`HIRQ_DRDY`/`HIRQ_EHST` 严格握手
  - 调整 `m68k_sound.S` 的 `MPRO` 写入顺序以落在 `0x0BFE`（`MPRO[127]` word 3），触发 SSF 硬件 DSP 编译与执行
  - SSF 实测（间隔 5s 两帧，`------` 正常声音/约 60 fps）：`STARBLADE BUP:OK WAV:3/3 DSP:HALL`、`M68K:OK`、`RG:1EC3 -> 5467`（DSP 环形缓冲实时混响）、`SCR:004100 -> 006600`、`WV:04 -> 06`、`IRQ:000607 -> 000932`；Mednafen 回归同步通过（`WAV:3/3`、`EF:03E3`）
  - 注：SSF 不支持 `MODE1/2048` 镜像（报 `CUE Sheet error. Type error.`），在 SSF 上需使用 `MODE1/2352` 原始扇区格式
- **全工作空间零回归**：全部 7 个示例均零 Rust 警告构建通过

### Phase 8（`yaul-parity` 与 `libyaul` 全功能对齐）
- **全部 8 个示例 0 错误 / 0 警告构建通过**：`build-saturn.sh` 已加入 `-Wl,--no-warn-rwx-segments` 清零链接器 RWX 警告，并集成 `iso2bin2352.py` 自动生成符合 ECMA-130 规范的 **`MODE1/2352` `.bin`/`.cue`**（含 Sync、BCD MSF、EDC CRC-32 与 P/Q Reed-Solomon ECC），Mednafen 与 SSF 开箱即跑、无需手工转码。
- **双模拟器实测 `PASS:7/7`**（`MATH OK`、`MM+R OK`、`DMAQ OK`、`CPU OK`、`CD+E OK T01 QY 7F`、`IO+C OK 5/5 C:4M`、`VDP OK U:FF A:0`）：
  - **Mednafen（`out/yaul-parity.cue`）**：`IRQ:0266 DMA:0222 DRW:0222 -> IRQ:0438 DMA:0394 DRW:0394` 同步推进；Mode 7 透视网格、NBG1 Cell/行滚动 + 窗口 `W0` 裁剪、NBG2 硬件半透明钻石网格、日落 LNCL 天空、Gouraud 立方体、`B256`/`CL16` 精灵与 `Vdp1Font` HUD 均清晰正常。
  - **SSF PreviewVer R38（`out/yaul-parity.cue` & `out/yaul-game.cue`）**：零 CUE 错误直接启动；`yaul-parity` `PASS:7/7`（`IRQ:0301 DMA:0268 DRW:0268 -> IRQ:0474 DMA:0441 DRW:0441`），`yaul-game` 正常运行（`BUP:OK WAV:3/3 DSP:HALL M68K:OK RG:3EF1`）。
- **联调修复的关键真机级兼容性问题**：
  - `CD-Block` 元数据命令（`0x0200` TOC、`0x2000` Subcode Q、`0x2001` Subcode R-W、`0x7300` File Info）不置位 `HIRQ_EHST`，且在 SSF R38 下须从 **`0x2589_8000`（`DATATRNS`）按 16-bit 读取**；扇区缓冲读（`0x6300`）继续走 **`0x2581_8000` 32-bit `DTR`**。
  - VDP2 `KTCTL.RAKDBS` 极性修正为 `ST-058` 标准（`Bits32 = 0`、`Bits16 = 1`），`KTAOF` 块移位修正为 `>> 18`（32-bit）/ `>> 17`（16-bit），`vdp2::init()` 补齐 `ZMXIN1/ZMYIN1 = 1`。

### Phase 9（`yaul-engine-demo` — 吸收 `celsowm/libsaturn`）
- **宿主机测试与离线工具链**：`cargo test -p yaul-engine`（**51/51 通过**，0.00s，0 警告）；`python tools/test_tools.py`（**13/13 通过**，覆盖 `satlz.py`、`bake_assets.py` 与 `check_build.py`）。
- **全部 9 个土星示例 0 错误 / 0 警告构建通过**（`yaul-engine-demo`：`0.BIN` raw 约 165.6 KiB，HWRAM 占比 17.1%，`check_build.py` 校验 270/270 `MODE1/2352` 扇区全部通过）。
- **双模拟器实测 `PASS:8/8`（Mednafen 与 SSF PreviewVer R38 画面完全一致）**：
  - `3D+G OK 2100`、`ANIM OK WK`、`WATR OK ON`、`PH2T OK E7 TY`、`PH3C OK`、`SLZ  OK BP:Y`、`AUD  AIS CD:Y`、`PAR  OK C3 S1 RY`（主从双 SH-2、FRT `Profiler`、2-Way Cache RAM）。
  - **Mednafen**：`IRQ:0179 DRW:0043 -> IRQ:0363 DRW:0227`（184/184 帧 = 稳跑 60 fps）；**SSF PreviewVer R38**：`PASS:8/8`（`IRQ:0765 DRW:0659`、`MS--`、`------`）。

## License & Credits

本项目基于 [MIT License](LICENSE) 开源（Copyright (c) 2026 romchina）。

致谢：
- [`yaul-org/libyaul`](https://github.com/yaul-org/libyaul)（MIT）—— 架构参考及 `boot/ip.sx` 适配来源（Copyright (c) 2012-2019 Anders Montonen）
- [`celsowm/libsaturn`](https://github.com/celsowm/libsaturn)（MIT）—— 高层运行时、`SLZ1`、IMA ADPCM / CRI ADX v3、PS1 GTE 数学、物理与离线工具格式参考
- [`rust-lang/rustc_codegen_gcc`](https://github.com/rust-lang/rustc_codegen_gcc) —— 提供 SuperH SH-2 Rust 代码生成后端支持
