#!/usr/bin/env python3
"""Unit test suite for tools/satlz.py, tools/bake_assets.py, and tools/check_build.py.

Uses tempfile.TemporaryDirectory() exclusively and leaves zero stray files in the repo.
"""

from __future__ import annotations

import importlib.util
import math
import random
import struct
import subprocess
import sys
import tempfile
import unittest
import wave
from pathlib import Path

from PIL import Image

TOOLS_DIR = Path(__file__).resolve().parent
REPO_ROOT = TOOLS_DIR.parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import bake_assets  # noqa: E402
import check_build  # noqa: E402
import satlz  # noqa: E402


def _load_iso2bin2352():
    path = REPO_ROOT / "docker" / "iso2bin2352.py"
    spec = importlib.util.spec_from_file_location("iso2bin2352", path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _write_sine_wav(
    path: Path,
    sample_rate: int,
    channels: int,
    num_frames: int,
    sample_width: int = 2,
    freq_l: float = 440.0,
    freq_r: float = 660.0,
    amp: float = 0.65,
) -> list[int]:
    interleaved: list[int] = []
    raw = bytearray()
    for i in range(num_frames):
        t = i / sample_rate
        sl = int(round(math.sin(2.0 * math.pi * freq_l * t) * 32767.0 * amp))
        sr = int(round(math.sin(2.0 * math.pi * freq_r * t) * 32767.0 * amp))
        vals = (sl,) if channels == 1 else (sl, sr)
        for v in vals:
            v = max(-32768, min(32767, v))
            if sample_width == 2:
                interleaved.append(v)
                raw.extend(struct.pack("<h", v))
            elif sample_width == 1:
                u8 = max(0, min(255, (v >> 8) + 128))
                interleaved.append((u8 - 128) << 8)
                raw.append(u8)
            else:
                raise ValueError(sample_width)

    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(channels)
        wf.setsampwidth(sample_width)
        wf.setframerate(sample_rate)
        wf.writeframes(bytes(raw))
    return interleaved


def _snr_db(orig: list[int], decoded: list[int]) -> float:
    n = min(len(orig), len(decoded))
    sig = 0.0
    err = 0.0
    for i in range(n):
        s = float(orig[i])
        d = s - float(decoded[i])
        sig += s * s
        err += d * d
    if err == 0.0:
        return 120.0
    return 10.0 * math.log10(sig / err)


def _be32_sum(buf: bytes, start: int = 0, end: int | None = None) -> int:
    stop = len(buf) if end is None else end
    total = 0
    for off in range(start, stop - ((stop - start) & 3), 4):
        total = (total + struct.unpack_from(">I", buf, off)[0]) & 0xFFFFFFFF
    return total


def _parse_romfs_entries(image: bytes) -> dict[str, bytes]:
    """Independent -rom1fs- parser matching crates/yaul/src/fs/romdisk.rs."""
    assert len(image) >= 32
    assert image[0:8] == b"-rom1fs-"
    full_size = struct.unpack_from(">I", image, 8)[0]
    assert full_size == len(image)
    check_len = min(full_size, 512) & ~3
    assert _be32_sum(image, 0, check_len) == 0, "superblock checksum invalid"

    def parse_cstr(start: int) -> tuple[str, int]:
        nul = image.index(b"\x00", start)
        name = image[start:nul].decode("utf-8")
        end = start + (((nul - start + 1) + 15) & ~15)
        return name, end

    _vol, root_off = parse_cstr(16)
    files: dict[str, bytes] = {}

    def walk(offset: int, prefix: str) -> None:
        while offset != 0:
            assert (offset & 0x0F) == 0
            next_and_mode, spec_info, size = struct.unpack_from(">III", image, offset)
            name, data_off = parse_cstr(offset + 16)
            assert _be32_sum(image, offset, data_off) == 0, f"bad header checksum for {name}"
            ftype = next_and_mode & 0x07
            full_path = f"{prefix}/{name}" if prefix else name
            if ftype == 1:
                walk(spec_info, full_path)
            elif ftype == 2:
                files[full_path] = image[data_off : data_off + size]
            offset = next_and_mode & ~0x0F

    walk(root_off, "")
    return files


class TestSatlz(unittest.TestCase):
    def test_roundtrip_and_inplace_simulation(self) -> None:
        rng = random.Random(0x5E6A5A70)
        long_lit = rng.randbytes(900)
        cases = {
            "empty": b"",
            "single": b"A",
            "short3": b"XYZ",
            "short4": b"ABCD",
            "hello": b"hello saturn!",
            "rle": b"\x5A" * 5000,
            "periodic3": b"ABC" * 1500,
            "periodic300": bytes(range(256)) + bytes(range(44)),
            "long_periodic300": (bytes(range(256)) + bytes(range(44))) * 12,
            "mixed": (
                long_lit
                + (b"SATURN_VDP1_" * 120)
                + rng.randbytes(310)
                + b"\x00" * 600
                + rng.randbytes(17)
            ),
            "window_edge": b"HEAD" + rng.randbytes(65531) + b"HEAD" + b"TAIL" * 20,
            "random": rng.randbytes(4096),
        }

        for name, data in cases.items():
            with self.subTest(case=name):
                blob = satlz.compress(data)
                decoded, margin, payload_size = satlz.read_header(blob)
                self.assertEqual(decoded, len(data))
                self.assertEqual(payload_size, len(blob) - satlz.HEADER_SIZE)
                self.assertGreater(payload_size, 0)
                self.assertGreaterEqual(margin, 0)
                self.assertEqual(satlz.decompress(blob), data)
                self.assertEqual(satlz.decompress_in_place(blob, align_down_4=True), data)
                self.assertEqual(satlz.decompress_in_place(blob, align_down_4=False), data)

    def test_corrupt_streams_rejected(self) -> None:
        valid = satlz.compress(b"ABCD" * 50 + b"end!")
        bad_cases = [
            b"",
            b"SLZ1\x00\x00",
            b"BAD!" + valid[4:],
            # Zero payload length
            b"SLZ1" + struct.pack(">III", 0, 0, 0),
            # Payload length exceeds file
            b"SLZ1" + struct.pack(">III", 4, 16, 99),
            # Truncated file
            valid[:-1],
            # Decoded size mismatch
            b"SLZ1" + struct.pack(">III", 9999, 100, len(valid) - 16) + valid[16:],
            # Bad match offset = 0
            b"SLZ1" + struct.pack(">III", 8, 32, 8) + bytes([0x40, 1, 2, 3, 4, 0, 0, 0x00]),
            # Match offset beyond output length
            b"SLZ1" + struct.pack(">III", 8, 32, 8) + bytes([0x40, 1, 2, 3, 4, 0, 5, 0x00]),
            # Match sequence terminating payload (missing trailing literal token)
            b"SLZ1" + struct.pack(">III", 8, 32, 7) + bytes([0x40, 1, 2, 3, 4, 0, 4]),
            # Truncated extended length byte
            b"SLZ1" + struct.pack(">III", 20, 32, 2) + bytes([0xF0, 255]),
        ]
        for idx, bad in enumerate(bad_cases):
            with self.subTest(bad_case=idx):
                with self.assertRaises(ValueError):
                    satlz.decompress(bad)

    def test_cli(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            src = d / "src.bin"
            slz = d / "src.slz"
            dst = d / "dst.bin"
            src.write_bytes(b"SEGA SATURN! " * 100)

            r = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "satlz.py"), "compress", str(src), str(slz)],
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertIn("SLZ1 compress", r.stdout)

            r = subprocess.run(
                [sys.executable, str(TOOLS_DIR / "satlz.py"), "info", str(slz)],
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertIn("decoded_size:", r.stdout)

            subprocess.run(
                [sys.executable, str(TOOLS_DIR / "satlz.py"), "decompress", str(slz), str(dst)],
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertEqual(dst.read_bytes(), src.read_bytes())


class TestBakeAssets(unittest.TestCase):
    def test_texture_modes_and_tate(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            # 5x3 asymmetric image (odd width to test padding to multiple of 8).
            img = Image.new("RGBA", (5, 3), (0, 0, 0, 0))
            img.putpixel((0, 0), (255, 0, 0, 255))    # red
            img.putpixel((4, 0), (0, 255, 0, 255))    # green
            img.putpixel((0, 2), (0, 0, 255, 255))    # blue
            img.putpixel((2, 1), (0, 0, 0, 255))      # opaque black -> 0x8000
            src = d / "sprite.png"
            img.save(src)

            # RGB1555
            info16 = bake_assets.bake_texture(src, d / "tex16", mode="rgb1555", rust_const="TEST_16")
            self.assertEqual((info16["width"], info16["height"]), (8, 3))
            raw16 = (d / "tex16.bin").read_bytes()
            self.assertEqual(len(raw16), 8 * 3 * 2)
            # (0,0)=red=0x801F, (1,0)=transparent=0x0000, (4,0)=green=0x83E0, (2,1)=opaque black=0x8000
            self.assertEqual(struct.unpack_from(">H", raw16, 0)[0], 0x801F)
            self.assertEqual(struct.unpack_from(">H", raw16, 2)[0], 0x0000)
            self.assertEqual(struct.unpack_from(">H", raw16, 8)[0], 0x83E0)
            self.assertEqual(struct.unpack_from(">H", raw16, (8 + 2) * 2)[0], 0x8000)
            rs16 = (d / "tex16.rs").read_text(encoding="utf-8")
            self.assertIn("pub const TEST_16_WIDTH: u16 = 8;", rs16)

            # 8bpp
            info8 = bake_assets.bake_texture(src, d / "tex8", mode="8bpp")
            self.assertEqual((info8["width"], info8["height"]), (8, 3))
            raw8 = (d / "tex8.bin").read_bytes()
            clut8 = (d / "tex8.clut").read_bytes()
            self.assertEqual(len(raw8), 8 * 3)
            self.assertEqual(len(clut8), 256 * 2)
            self.assertEqual(struct.unpack_from(">H", clut8, 0)[0], 0x0000)
            self.assertEqual(raw8[1], 0)
            self.assertEqual(struct.unpack_from(">H", clut8, raw8[0] * 2)[0], 0x801F)
            self.assertEqual(struct.unpack_from(">H", clut8, raw8[8 + 2] * 2)[0], 0x8000)

            # 4bpp with >15 colors to exercise quantization path
            grad = Image.new("RGBA", (10, 6), (0, 0, 0, 0))
            for y in range(6):
                for x in range(10):
                    if x == 0 and y == 0:
                        continue  # transparent
                    grad.putpixel((x, y), (x * 25, y * 40, (x + y) * 15, 255))
            grad_path = d / "grad.png"
            grad.save(grad_path)
            info4 = bake_assets.bake_texture(grad_path, d / "tex4", mode="4bpp", rust_const="TEST_4")
            self.assertEqual((info4["width"], info4["height"]), (16, 6))
            raw4 = (d / "tex4.bin").read_bytes()
            clut4 = (d / "tex4.clut").read_bytes()
            self.assertEqual(len(raw4), (16 // 2) * 6)
            self.assertEqual(len(clut4), 16 * 2)
            self.assertEqual(struct.unpack_from(">H", clut4, 0)[0], 0x0000)
            # Pixel (0,0) transparent -> high nibble 0; pixel (1,0) opaque -> low nibble != 0.
            self.assertEqual(raw4[0] >> 4, 0)
            self.assertNotEqual(raw4[0] & 0x0F, 0)

            # Tate CW: 5x3 -> 3x5 padded to 8x5. Original (0,0) red lands at (2,0).
            bake_assets.bake_texture(src, d / "cw", mode="rgb1555", tate="cw")
            raw_cw = (d / "cw.bin").read_bytes()
            self.assertEqual(len(raw_cw), 8 * 5 * 2)
            self.assertEqual(struct.unpack_from(">H", raw_cw, 2 * 2)[0], 0x801F)  # (2,0)
            self.assertEqual(struct.unpack_from(">H", raw_cw, (4 * 8 + 2) * 2)[0], 0x83E0)  # (2,4)

            # Tate CCW: 5x3 -> 3x5 padded to 8x5. Original (4,0) green lands at (0,0).
            bake_assets.bake_texture(src, d / "ccw", mode="rgb1555", tate="ccw")
            raw_ccw = (d / "ccw.bin").read_bytes()
            self.assertEqual(len(raw_ccw), 8 * 5 * 2)
            self.assertEqual(struct.unpack_from(">H", raw_ccw, 0)[0], 0x83E0)  # (0,0)
            self.assertEqual(struct.unpack_from(">H", raw_ccw, (4 * 8 + 0) * 2)[0], 0x801F)  # (0,4)

    def test_atlas_shelf_pack(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            sprites = d / "sprites"
            sprites.mkdir()
            specs = [
                ("hero", 12, 16, (255, 0, 0, 255)),
                ("coin", 8, 8, (255, 255, 0, 255)),
                ("boss", 20, 24, (0, 255, 0, 255)),
                ("bullet", 6, 4, (0, 255, 255, 255)),
            ]
            for name, w, h, color in specs:
                im = Image.new("RGBA", (w, h), color)
                im.save(sprites / f"{name}.png")

            info = bake_assets.bake_atlas(sprites, d / "atlas", mode="rgb1555", rust_const="SPR")
            w = info["width"]
            h = info["height"]
            self.assertEqual(w & (w - 1), 0)
            self.assertEqual(h & (h - 1), 0)
            frames = info["frames"]
            self.assertEqual(len(frames), 4)
            # Bounds and non-overlap checks.
            for i, a in enumerate(frames):
                self.assertGreaterEqual(a.x, 0)
                self.assertGreaterEqual(a.y, 0)
                self.assertLessEqual(a.x + a.w, w)
                self.assertLessEqual(a.y + a.h, h)
                self.assertEqual((a.pivot_x, a.pivot_y), (a.w // 2, a.h // 2))
                for b in frames[i + 1 :]:
                    overlap = (
                        a.x < b.x + b.w and a.x + a.w > b.x and a.y < b.y + b.h and a.y + a.h > b.y
                    )
                    self.assertFalse(overlap, f"frames overlap: {a} vs {b}")

            rs = (d / "atlas.rs").read_text(encoding="utf-8")
            self.assertIn("pub struct AtlasFrame", rs)
            self.assertIn("pub const SPR_FRAMES: [AtlasFrame; 4]", rs)
            self.assertIn("pub const SPR_FRAME_HERO: usize", rs)

    def test_mesh_obj_quad_and_tri(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            obj = d / "prism.obj"
            obj.write_text(
                "\n".join([
                    "# quad + tri test",
                    "v -1.0 0.0 0.0",
                    "v  1.0 0.0 0.0",
                    "v  1.0 1.0 0.0",
                    "v -1.0 1.0 0.0",
                    "v  0.0 0.0 1.5",
                    "f 1/1/1 2/2/1 3/3/1 4/4/1",
                    "f -5 -4 -1",
                ]),
                encoding="utf-8",
            )
            out_rs = d / "prism.rs"
            info = bake_assets.bake_mesh(obj, out_rs, name="prism", scale=2.0)
            self.assertEqual(info["vertex_count"], 5)
            self.assertEqual(info["face_count"], 2)
            faces = info["faces"]
            # Quad stays 4 distinct verts; tri sets D = C.
            self.assertEqual(faces[0], (0, 1, 2, 3))
            self.assertEqual(faces[1], (0, 1, 4, 4))
            for g_quad in info["face_gouraud"]:
                for g in g_quad:
                    self.assertTrue(0 <= g <= 31)
            self.assertEqual(info["face_gouraud"][1][2], info["face_gouraud"][1][3])
            text = out_rs.read_text(encoding="utf-8")
            self.assertIn("pub const PRISM_VERTS: [[i32; 3]; 5]", text)
            self.assertIn("pub const PRISM_FACES: [[u16; 4]; 2]", text)
            self.assertIn("131072", text)  # 1.0 * scale 2.0 in Q16.16
            self.assertIn("196608", text)  # 1.5 * scale 2.0 in Q16.16

    def test_adpcm_mono_and_stereo_snr(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            for channels, width in ((1, 2), (2, 2), (1, 1)):
                with self.subTest(channels=channels, width=width):
                    wav_path = d / f"sine_{channels}ch_{width*8}b.wav"
                    ima_path = d / f"sine_{channels}ch_{width*8}b.ima"
                    orig = _write_sine_wav(
                        wav_path, sample_rate=22050, channels=channels, num_frames=4096, sample_width=width
                    )
                    info = bake_assets.bake_adpcm(wav_path, ima_path)
                    expected_blk = 516 if channels == 1 else 1032
                    self.assertEqual(info["block_bytes"], expected_blk)
                    blob = ima_path.read_bytes()
                    self.assertEqual(len(blob), 4 * expected_blk)
                    # Reserved header byte must be 0, step_index in 0..88.
                    for off in range(0, len(blob), expected_blk):
                        for ch in range(channels):
                            _pred, idx, res = struct.unpack_from(">hBB", blob, off + 4 * ch)
                            self.assertEqual(res, 0)
                            self.assertLessEqual(idx, 88)
                    decoded = bake_assets.decode_ima_adpcm(blob, channels)
                    snr = _snr_db(orig, decoded)
                    self.assertGreater(snr, 25.0, f"IMA SNR too low: {snr:.2f} dB")

    def test_adx_standard_and_raw_snr(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            for channels in (1, 2):
                with self.subTest(channels=channels):
                    wav_path = d / f"adx_{channels}ch.wav"
                    orig = _write_sine_wav(
                        wav_path, sample_rate=22050, channels=channels, num_frames=2048, sample_width=2
                    )

                    # Standard CRI ADX v3 (non-looping)
                    std_path = d / f"std_{channels}ch.adx"
                    bake_assets.bake_adx(wav_path, std_path, raw=False, loop=False)
                    blob = std_path.read_bytes()
                    self.assertEqual(blob[:2], b"\x80\x00")
                    data_off = struct.unpack_from(">H", blob, 2)[0] + 4
                    self.assertEqual(blob[data_off - 6 : data_off], b"(c)CRI")
                    self.assertEqual(blob[4:8], bytes((3, 18, 4, channels)))
                    self.assertEqual(blob[18], 3)  # version 3
                    self.assertEqual(blob[-18:-16], b"\x80\x00")
                    dec_std, rate, ch = bake_assets.decode_adx(blob, raw=False)
                    self.assertEqual((rate, ch), (22050, channels))
                    snr_std = _snr_db(orig, dec_std)
                    self.assertGreater(snr_std, 20.0, f"ADX std SNR too low: {snr_std:.2f} dB")

                    # Standard CRI ADX v3 with --loop
                    loop_path = d / f"loop_{channels}ch.adx"
                    bake_assets.bake_adx(wav_path, loop_path, raw=False, loop=True)
                    lblob = loop_path.read_bytes()
                    ldata_off = struct.unpack_from(">H", lblob, 2)[0] + 4
                    self.assertEqual(lblob[ldata_off - 6 : ldata_off], b"(c)CRI")
                    self.assertEqual(struct.unpack_from(">I", lblob, 24)[0], 1)  # loop enabled

                    # Raw payload matching libsaturn adx.hpp
                    raw_path = d / f"raw_{channels}ch.adx"
                    bake_assets.bake_adx(wav_path, raw_path, raw=True)
                    rblob = raw_path.read_bytes()
                    self.assertEqual(len(rblob), 4 + (2048 // 32) * 18 * channels)
                    dec_raw, _, _ = bake_assets.decode_adx(rblob, raw=True, channels=channels)
                    snr_raw = _snr_db(orig, dec_raw)
                    self.assertGreater(snr_raw, 20.0, f"ADX raw SNR too low: {snr_raw:.2f} dB")

    def test_romdisk_and_slz1(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            src_dir = d / "rom_src"
            (src_dir / "data" / "sub").mkdir(parents=True)
            (src_dir / "empty_dir").mkdir()
            expected = {
                "hello.txt": b"Hello Sega Saturn ROMFS!",
                "zero.bin": b"",
                "data/table.bin": bytes(range(256)) * 3,  # > 512 B total image
                "data/sub/odd.dat": b"1234567890abc",
            }
            for rel, content in expected.items():
                (src_dir / rel).write_bytes(content)

            rom_path = d / "assets.rom"
            bake_assets.bake_romdisk(src_dir, rom_path, volume_name="SATTEST", use_slz1=False)
            image = rom_path.read_bytes()
            self.assertEqual(_parse_romfs_entries(image), expected)

            slz_path = d / "assets.rom.slz"
            bake_assets.bake_romdisk(src_dir, slz_path, volume_name="SATTEST", use_slz1=True)
            decompressed = satlz.decompress_in_place(slz_path.read_bytes())
            self.assertEqual(decompressed, image)


class TestCheckBuild(unittest.TestCase):
    def _make_synthetic_out(self, out_dir: Path, name: str = "demo", zero_bin_size: int = 4096) -> Path:
        iso2bin = _load_iso2bin2352()
        iso_path = out_dir / f"{name}.iso"
        bin_path = out_dir / f"{name}.bin"
        cue_path = out_dir / f"{name}.cue"
        # 200 sectors crosses 00:02:00 -> 00:04:50 MSF rollover cleanly.
        iso_data = bytes((i & 0xFF) for i in range(200 * 2048))
        iso_path.write_bytes(iso_data)
        iso2bin.convert_iso_to_bin_cue(str(iso_path), str(bin_path), str(cue_path))
        (out_dir / f"{name}.elf").write_bytes(b"\x7fELF" + b"\x00" * 64)
        (out_dir / "0.BIN").write_bytes(b"\x00" * zero_bin_size)
        return bin_path

    def test_valid_bin_cue_passes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_dir = Path(td)
            self._make_synthetic_out(out_dir)
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertTrue(ok, "\n".join(lines))

    def test_hwram_warning_and_overflow(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_dir = Path(td)
            warn_size = int(check_build.HWRAM_BUDGET * 0.85)
            self._make_synthetic_out(out_dir, zero_bin_size=warn_size)
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertTrue(ok, "\n".join(lines))
            self.assertTrue(any("WARN:" in ln for ln in lines))

            (out_dir / "0.BIN").write_bytes(b"\x00" * (check_build.HWRAM_BUDGET + 16))
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertFalse(ok)
            self.assertTrue(any("HWRAM budget" in ln for ln in lines))

    def test_corrupted_edc_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_dir = Path(td)
            bin_path = self._make_synthetic_out(out_dir)
            buf = bytearray(bin_path.read_bytes())
            # Flip a byte inside user data of sector 12 without updating EDC.
            buf[12 * 2352 + 100] ^= 0x01
            bin_path.write_bytes(buf)
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertFalse(ok)
            self.assertTrue(any("EDC mismatch" in ln for ln in lines), "\n".join(lines))

    def test_corrupted_sync_mode_msf_and_cue_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            out_dir = Path(td)
            bin_path = self._make_synthetic_out(out_dir)
            orig = bin_path.read_bytes()

            # Bad sync
            b = bytearray(orig)
            b[5] = 0x00
            bin_path.write_bytes(b)
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertFalse(ok)
            self.assertTrue(any("bad sync" in ln for ln in lines))

            # Bad mode
            b = bytearray(orig)
            b[15] = 0x02
            bin_path.write_bytes(b)
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertFalse(ok)
            self.assertTrue(any("bad mode" in ln for ln in lines))

            # Bad MSF
            b = bytearray(orig)
            b[14] = 0x99
            bin_path.write_bytes(b)
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertFalse(ok)
            self.assertTrue(any("bad BCD MSF" in ln for ln in lines))

            # Restore BIN, break CUE filename
            bin_path.write_bytes(orig)
            (out_dir / "demo.cue").write_text(
                'FILE "wrong.bin" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n',
                encoding="ascii",
            )
            ok, lines = check_build.check_build("demo", out_dir=out_dir)
            self.assertFalse(ok)
            self.assertTrue(any("does not match" in ln for ln in lines))


if __name__ == "__main__":
    unittest.main(verbosity=2)
