#!/usr/bin/env python3
"""Host-side asset baker for Sega Saturn (Rust / yaul-engine & libsaturn compatible).

Subcommands:
    texture <in.png> <out_prefix> --mode 4bpp|8bpp|rgb1555 [--tate cw|ccw] [--rust-const NAME]
    atlas   <png_dir> <out_prefix> [--mode 4bpp|8bpp|rgb1555] [--rust-const NAME]
    mesh    <in.obj> <out.rs> [--name MESH_NAME] [--scale 1.0]
    adpcm   <in.wav> <out.ima>
    adx     <in.wav> <out.adx> [--raw] [--loop]
    romdisk <in_dir> <out.rom> [--volume NAME] [--slz1]
"""

from __future__ import annotations

import argparse
import math
import re
import struct
import sys
import wave
from dataclasses import dataclass
from pathlib import Path

try:
    from PIL import Image
except ImportError:  # pragma: no cover - Pillow is optional for non-image commands
    Image = None  # type: ignore[assignment]

try:
    from . import satlz
except ImportError:
    import satlz  # type: ignore[no-redef]


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------

def _sanitize_ident(name: str, fallback: str = "ASSET") -> str:
    cleaned = re.sub(r"[^A-Za-z0-9]+", "_", name).strip("_").upper()
    if not cleaned:
        return fallback
    if cleaned[0].isdigit():
        cleaned = f"_{cleaned}"
    return cleaned


def _require_pil():
    if Image is None:
        raise RuntimeError(
            "Pillow (PIL) is required for texture/atlas commands. Install with: pip install pillow"
        )
    return Image


def _align8(n: int) -> int:
    return (n + 7) & ~7


def _align16(n: int) -> int:
    return (n + 15) & ~15


def _next_pow2(n: int) -> int:
    p = 1
    while p < n:
        p <<= 1
    return p


def rgba_to_rgb1555(r: int, g: int, b: int, a: int) -> int:
    """Convert RGBA8888 to Saturn VDP1 RGB1555 (`1BBBBBGGGGGRRRRR`), transparent=0x0000."""
    if a < 128:
        return 0x0000
    return 0x8000 | ((b >> 3) << 10) | ((g >> 3) << 5) | (r >> 3)


def _img_pixels(img):
    if hasattr(img, "get_flattened_data"):
        return img.get_flattened_data()
    return img.getdata()


def _quantize_rgba_to_indexed(
    rgba_img,
    max_opaque_colors: int,
) -> tuple[bytes, list[int]]:
    """Quantize an RGBA image to palette indices with index 0 reserved for transparent."""
    pil_image = _require_pil()
    w, h = rgba_img.size
    pixels = list(_img_pixels(rgba_img))

    unique_colors: dict[int, int] = {}
    opaque_rgb_samples: list[tuple[int, int, int]] = []
    for r, g, b, a in pixels:
        c = rgba_to_rgb1555(r, g, b, a)
        if c == 0x0000:
            continue
        opaque_rgb_samples.append((r, g, b))
        if c not in unique_colors:
            unique_colors[c] = len(unique_colors) + 1

    if len(unique_colors) <= max_opaque_colors:
        clut = [0x0000] * (max_opaque_colors + 1)
        for color1555, idx in unique_colors.items():
            clut[idx] = color1555
        indices = bytearray(w * h)
        for i, (r, g, b, a) in enumerate(pixels):
            c = rgba_to_rgb1555(r, g, b, a)
            indices[i] = 0 if c == 0x0000 else unique_colors[c]
        return bytes(indices), clut

    # Quantize only opaque pixels via Pillow MEDIANCUT so transparent pixels never consume a slot.
    sample_img = pil_image.new("RGB", (len(opaque_rgb_samples), 1))
    sample_img.putdata(opaque_rgb_samples)
    q_img = sample_img.quantize(colors=max_opaque_colors, method=pil_image.Quantize.MEDIANCUT)
    raw_pal = q_img.getpalette() or []
    q_indices = list(_img_pixels(q_img))

    # Deduplicate palette entries after conversion to 15-bit Saturn RGB1555.
    clut = [0x0000] * (max_opaque_colors + 1)
    pal_to_sat_idx: dict[int, int] = {}
    sat_color_to_idx: dict[int, int] = {}
    next_slot = 1
    for p_idx in range(max_opaque_colors):
        base = p_idx * 3
        if base + 2 >= len(raw_pal):
            break
        r, g, b = raw_pal[base], raw_pal[base + 1], raw_pal[base + 2]
        c1555 = rgba_to_rgb1555(r, g, b, 255)
        if c1555 in sat_color_to_idx:
            pal_to_sat_idx[p_idx] = sat_color_to_idx[c1555]
        elif next_slot <= max_opaque_colors:
            pal_to_sat_idx[p_idx] = next_slot
            sat_color_to_idx[c1555] = next_slot
            clut[next_slot] = c1555
            next_slot += 1

    indices = bytearray(w * h)
    q_cursor = 0
    for i, (r, g, b, a) in enumerate(pixels):
        if a < 128:
            indices[i] = 0
        else:
            p_idx = q_indices[q_cursor]
            q_cursor += 1
            indices[i] = pal_to_sat_idx.get(p_idx, 1)

    return bytes(indices), clut


def encode_image(
    rgba_img,
    mode: str,
    tate: str | None = None,
) -> tuple[bytes, bytes | None, dict[str, int]]:
    """Encode a PIL RGBA image into Saturn texture bytes (+ optional CLUT BE bytes)."""
    pil_image = _require_pil()
    if mode not in ("4bpp", "8bpp", "rgb1555"):
        raise ValueError(f"unsupported texture mode: {mode}")

    img = rgba_img.convert("RGBA")
    if tate == "cw":
        img = img.transpose(pil_image.Transpose.ROTATE_270)
    elif tate == "ccw":
        img = img.transpose(pil_image.Transpose.ROTATE_90)
    elif tate is not None:
        raise ValueError(f"unsupported tate orientation: {tate}")

    orig_w, orig_h = img.size
    pad_w = max(8, _align8(orig_w))
    if pad_w != orig_w:
        padded = pil_image.new("RGBA", (pad_w, orig_h), (0, 0, 0, 0))
        padded.paste(img, (0, 0))
        img = padded

    if mode == "rgb1555":
        pixels = _img_pixels(img)
        tex = bytearray(pad_w * orig_h * 2)
        for i, (r, g, b, a) in enumerate(pixels):
            struct.pack_into(">H", tex, i * 2, rgba_to_rgb1555(r, g, b, a))
        clut_bytes = None
        bpp = 16
        stride = pad_w * 2
        clut_entries = 0
    elif mode == "8bpp":
        indices, clut = _quantize_rgba_to_indexed(img, 255)
        tex = bytearray(indices)
        clut_bytes = struct.pack(f">{len(clut)}H", *clut)
        bpp = 8
        stride = pad_w
        clut_entries = len(clut)
    else:  # 4bpp
        indices, clut = _quantize_rgba_to_indexed(img, 15)
        row_bytes = pad_w // 2
        tex = bytearray(row_bytes * orig_h)
        for y in range(orig_h):
            src_row = y * pad_w
            dst_row = y * row_bytes
            for x in range(0, pad_w, 2):
                hi = indices[src_row + x] & 0x0F
                lo = indices[src_row + x + 1] & 0x0F
                tex[dst_row + (x >> 1)] = (hi << 4) | lo
        clut_bytes = struct.pack(f">{len(clut)}H", *clut)
        bpp = 4
        stride = row_bytes
        clut_entries = len(clut)

    meta = {
        "width": pad_w,
        "height": orig_h,
        "orig_width": orig_w,
        "orig_height": orig_h,
        "bpp": bpp,
        "stride_bytes": stride,
        "clut_entries": clut_entries,
    }
    return bytes(tex), clut_bytes, meta


def bake_texture(
    input_path: Path,
    out_prefix: Path,
    mode: str = "rgb1555",
    tate: str | None = None,
    rust_const: str | None = None,
) -> dict[str, object]:
    """Convert a PNG image into Saturn texture .bin (+ .clut for paletted, + optional .rs)."""
    pil_image = _require_pil()
    with pil_image.open(input_path) as im:
        tex, clut_bytes, meta = encode_image(im, mode, tate=tate)

    out_prefix = Path(out_prefix)
    out_prefix.parent.mkdir(parents=True, exist_ok=True)
    bin_path = Path(f"{out_prefix}.bin")
    bin_path.write_bytes(tex)

    clut_path: Path | None = None
    if clut_bytes is not None:
        clut_path = Path(f"{out_prefix}.clut")
        clut_path.write_bytes(clut_bytes)

    rs_path: Path | None = None
    if rust_const:
        ident = _sanitize_ident(rust_const)
        rs_path = Path(f"{out_prefix}.rs")
        lines = [
            "//! `#![no_std]`-compatible Saturn texture constants generated by tools/bake_assets.py.",
            "",
            f"#[allow(dead_code)]",
            f"pub const {ident}_WIDTH: u16 = {meta['width']};",
            f"#[allow(dead_code)]",
            f"pub const {ident}_HEIGHT: u16 = {meta['height']};",
            f"#[allow(dead_code)]",
            f"pub const {ident}_ORIG_WIDTH: u16 = {meta['orig_width']};",
            f"#[allow(dead_code)]",
            f"pub const {ident}_ORIG_HEIGHT: u16 = {meta['orig_height']};",
            f"#[allow(dead_code)]",
            f"pub const {ident}_BPP: u8 = {meta['bpp']};",
            f"#[allow(dead_code)]",
            f"pub const {ident}_STRIDE_BYTES: usize = {meta['stride_bytes']};",
            f"#[allow(dead_code)]",
            f'pub const {ident}_TEX: &[u8] = include_bytes!("{bin_path.name}");',
        ]
        if clut_path is not None:
            lines.extend([
                f"#[allow(dead_code)]",
                f"pub const {ident}_CLUT_ENTRIES: usize = {meta['clut_entries']};",
                f"#[allow(dead_code)]",
                f'pub const {ident}_CLUT: &[u8] = include_bytes!("{clut_path.name}");',
            ])
        lines.append("")
        rs_path.write_text("\n".join(lines), encoding="utf-8")

    return {
        "bin": bin_path,
        "clut": clut_path,
        "rs": rs_path,
        **meta,
    }


# ---------------------------------------------------------------------------
# Atlas shelf-packer
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class PackedSprite:
    name: str
    x: int
    y: int
    w: int
    h: int
    pivot_x: int
    pivot_y: int


def _try_shelf_pack(
    items: list[tuple[str, int, int]],
    sheet_w: int,
) -> tuple[int, list[PackedSprite]] | None:
    cursor_x = 0
    cursor_y = 0
    shelf_h = 0
    placed: list[PackedSprite] = []
    for name, w, h in items:
        if w > sheet_w:
            return None
        if cursor_x + w > sheet_w:
            cursor_y += shelf_h
            cursor_x = 0
            shelf_h = 0
        placed.append(
            PackedSprite(
                name=name,
                x=cursor_x,
                y=cursor_y,
                w=w,
                h=h,
                pivot_x=w // 2,
                pivot_y=h // 2,
            )
        )
        cursor_x += w
        if h > shelf_h:
            shelf_h = h
    total_h = cursor_y + shelf_h
    return total_h, placed


def bake_atlas(
    png_dir: Path,
    out_prefix: Path,
    mode: str = "rgb1555",
    rust_const: str | None = None,
) -> dict[str, object]:
    """Shelf-pack PNG sprites from png_dir into a power-of-two Saturn texture atlas."""
    pil_image = _require_pil()
    png_dir = Path(png_dir)
    png_files = sorted(p for p in png_dir.iterdir() if p.is_file() and p.suffix.lower() == ".png")
    if not png_files:
        raise ValueError(f"no PNG files found in {png_dir}")

    loaded: list[tuple[str, object]] = []
    for path in png_files:
        with pil_image.open(path) as im:
            loaded.append((path.stem, im.convert("RGBA").copy()))

    # Sort tallest first for tighter shelf packing.
    pack_order = sorted(
        ((name, img.size[0], img.size[1]) for name, img in loaded),
        key=lambda item: (-item[2], -item[1], item[0]),
    )
    max_w = max(w for _, w, _ in pack_order)
    total_area = sum(w * h for _, w, h in pack_order)
    min_sheet_w = max(8, _next_pow2(max_w))

    best: tuple[int, int, int, list[PackedSprite]] | None = None
    sheet_w = min_sheet_w
    max_try_w = max(min_sheet_w, min(1024, _next_pow2(max(max_w, int(math.sqrt(total_area)) * 4))))
    while sheet_w <= max_try_w:
        res = _try_shelf_pack(pack_order, sheet_w)
        if res is not None:
            raw_h, placed = res
            sheet_h = max(8, _next_pow2(raw_h))
            area = sheet_w * sheet_h
            aspect_penalty = abs(sheet_w - sheet_h)
            cand = (area, aspect_penalty, sheet_w, placed)
            if best is None or (cand[0], cand[1]) < (best[0], best[1]):
                best = cand
        sheet_w <<= 1

    if best is None:
        sheet_w = max(8, _next_pow2(sum(w for _, w, _ in pack_order)))
        res = _try_shelf_pack(pack_order, sheet_w)
        assert res is not None
        raw_h, placed = res
        sheet_h = max(8, _next_pow2(raw_h))
    else:
        _, _, sheet_w, placed = best
        sheet_h = best[0] // sheet_w

    images_by_name = dict(loaded)
    sheet = pil_image.new("RGBA", (sheet_w, sheet_h), (0, 0, 0, 0))
    for sp in placed:
        sheet.paste(images_by_name[sp.name], (sp.x, sp.y))

    # Deterministic alphabetical frame list in emitted Rust metadata.
    frames = sorted(placed, key=lambda s: s.name)
    tex, clut_bytes, meta = encode_image(sheet, mode)

    out_prefix = Path(out_prefix)
    out_prefix.parent.mkdir(parents=True, exist_ok=True)
    bin_path = Path(f"{out_prefix}.bin")
    bin_path.write_bytes(tex)

    clut_path: Path | None = None
    if clut_bytes is not None:
        clut_path = Path(f"{out_prefix}.clut")
        clut_path.write_bytes(clut_bytes)

    ident = _sanitize_ident(rust_const or out_prefix.name, fallback="ATLAS")
    rs_path = Path(f"{out_prefix}.rs")
    lines = [
        "//! `#![no_std]`-compatible Saturn sprite atlas metadata generated by tools/bake_assets.py.",
        "",
        "#[derive(Copy, Clone, Debug, Eq, PartialEq)]",
        "pub struct AtlasFrame {",
        "    pub name: &'static str,",
        "    pub x: u16,",
        "    pub y: u16,",
        "    pub w: u16,",
        "    pub h: u16,",
        "    pub pivot_x: i16,",
        "    pub pivot_y: i16,",
        "}",
        "",
        f"#[allow(dead_code)]",
        f"pub const {ident}_WIDTH: u16 = {meta['width']};",
        f"#[allow(dead_code)]",
        f"pub const {ident}_HEIGHT: u16 = {meta['height']};",
        f"#[allow(dead_code)]",
        f"pub const {ident}_BPP: u8 = {meta['bpp']};",
        f"#[allow(dead_code)]",
        f'pub const {ident}_TEX: &[u8] = include_bytes!("{bin_path.name}");',
    ]
    if clut_path is not None:
        lines.extend([
            f"#[allow(dead_code)]",
            f"pub const {ident}_CLUT_ENTRIES: usize = {meta['clut_entries']};",
            f"#[allow(dead_code)]",
            f'pub const {ident}_CLUT: &[u8] = include_bytes!("{clut_path.name}");',
        ])

    lines.append("")
    used_const_names: set[str] = set()
    for idx, frame in enumerate(frames):
        frame_ident = _sanitize_ident(frame.name, fallback=f"FRAME_{idx}")
        if frame_ident in used_const_names:
            frame_ident = f"{frame_ident}_{idx}"
        used_const_names.add(frame_ident)
        lines.append(f"#[allow(dead_code)]")
        lines.append(f"pub const {ident}_FRAME_{frame_ident}: usize = {idx};")

    lines.extend([
        "",
        f"#[allow(dead_code)]",
        f"pub const {ident}_FRAMES: [AtlasFrame; {len(frames)}] = [",
    ])
    for frame in frames:
        escaped = frame.name.replace("\\", "\\\\").replace('"', '\\"')
        lines.append(
            f'    AtlasFrame {{ name: "{escaped}", x: {frame.x}, y: {frame.y}, '
            f"w: {frame.w}, h: {frame.h}, pivot_x: {frame.pivot_x}, pivot_y: {frame.pivot_y} }},"
        )
    lines.extend(["];", ""])
    rs_path.write_text("\n".join(lines), encoding="utf-8")

    return {
        "bin": bin_path,
        "clut": clut_path,
        "rs": rs_path,
        "frames": frames,
        **meta,
    }


# ---------------------------------------------------------------------------
# OBJ -> Q16.16 Saturn mesh Rust module
# ---------------------------------------------------------------------------

def _to_q16(value: float) -> int:
    q = int(round(value * 65536.0))
    return max(-0x8000_0000, min(0x7FFF_FFFF, q))


def _vec_sub(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _vec_cross(a: tuple[float, float, float], b: tuple[float, float, float]) -> tuple[float, float, float]:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _vec_normalize(v: tuple[float, float, float]) -> tuple[float, float, float]:
    length = math.sqrt(v[0] * v[0] + v[1] * v[1] + v[2] * v[2])
    if length <= 1e-12:
        return (0.0, 0.0, 0.0)
    inv = 1.0 / length
    return (v[0] * inv, v[1] * inv, v[2] * inv)


def _quantize_gouraud(
    normal: tuple[float, float, float],
    light_dir: tuple[float, float, float],
) -> int:
    if normal == (0.0, 0.0, 0.0):
        return 16
    dot = normal[0] * light_dir[0] + normal[1] * light_dir[1] + normal[2] * light_dir[2]
    # 16 = neutral (dot == 0), 1..31 covers full [-1, +1] range cleanly.
    val = int(round(16.0 + dot * 15.0))
    return max(0, min(31, val))


def parse_obj(obj_path: Path, scale: float = 1.0) -> dict[str, object]:
    """Parse Wavefront .obj geometry into Saturn quad faces (tris encoded with D = C)."""
    verts: list[tuple[float, float, float]] = []
    faces: list[tuple[int, int, int, int]] = []

    text = Path(obj_path).read_text(encoding="utf-8", errors="replace")
    for raw_line in text.splitlines():
        line = raw_line.split("#", 1)[0].strip()
        if not line:
            continue
        parts = line.split()
        cmd = parts[0]
        if cmd == "v" and len(parts) >= 4:
            x, y, z = float(parts[1]) * scale, float(parts[2]) * scale, float(parts[3]) * scale
            verts.append((x, y, z))
        elif cmd == "f" and len(parts) >= 4:
            indices: list[int] = []
            for tok in parts[1:]:
                v_str = tok.split("/", 1)[0]
                v_idx = int(v_str)
                if v_idx < 0:
                    v_idx = len(verts) + v_idx
                else:
                    v_idx -= 1
                if not (0 <= v_idx < len(verts)):
                    raise ValueError(f"OBJ vertex index out of range: {tok}")
                indices.append(v_idx)
            if len(indices) == 3:
                faces.append((indices[0], indices[1], indices[2], indices[2]))
            elif len(indices) == 4:
                faces.append((indices[0], indices[1], indices[2], indices[3]))
            else:
                v0 = indices[0]
                for i in range(1, len(indices) - 1):
                    faces.append((v0, indices[i], indices[i + 1], indices[i + 1]))

    if len(verts) > 65535:
        raise ValueError(f"OBJ vertex count {len(verts)} exceeds Saturn u16 index limit (65535)")

    face_normals: list[tuple[float, float, float]] = []
    accum: list[list[float]] = [[0.0, 0.0, 0.0] for _ in verts]

    for a, b, c, d in faces:
        e1 = _vec_sub(verts[b], verts[a])
        e2 = _vec_sub(verts[c], verts[a])
        fn = _vec_normalize(_vec_cross(e1, e2))
        if fn == (0.0, 0.0, 0.0) and d != c:
            fn = _vec_normalize(_vec_cross(_vec_sub(verts[c], verts[a]), _vec_sub(verts[d], verts[a])))
        face_normals.append(fn)
        unique_face_verts = (a, b, c) if d == c else (a, b, c, d)
        seen: set[int] = set()
        for vi in unique_face_verts:
            if vi not in seen:
                seen.add(vi)
                accum[vi][0] += fn[0]
                accum[vi][1] += fn[1]
                accum[vi][2] += fn[2]

    vertex_normals = [_vec_normalize((ax, ay, az)) for ax, ay, az in accum]
    light_dir = _vec_normalize((-0.4, 0.7, 0.6))
    vertex_gouraud = [_quantize_gouraud(n, light_dir) for n in vertex_normals]
    face_gouraud = [
        (
            vertex_gouraud[a],
            vertex_gouraud[b],
            vertex_gouraud[c],
            vertex_gouraud[d],
        )
        for a, b, c, d in faces
    ]

    return {
        "verts": verts,
        "faces": faces,
        "face_normals": face_normals,
        "vertex_normals": vertex_normals,
        "vertex_gouraud": vertex_gouraud,
        "face_gouraud": face_gouraud,
    }


def bake_mesh(
    obj_path: Path,
    out_rs: Path,
    name: str | None = None,
    scale: float = 1.0,
) -> dict[str, object]:
    """Convert an .obj mesh into `#![no_std]`-compatible Q16.16 Rust arrays."""
    obj_path = Path(obj_path)
    out_rs = Path(out_rs)
    ident = _sanitize_ident(name or obj_path.stem, fallback="MESH")
    data = parse_obj(obj_path, scale=scale)

    verts: list[tuple[float, float, float]] = data["verts"]  # type: ignore[assignment]
    faces: list[tuple[int, int, int, int]] = data["faces"]  # type: ignore[assignment]
    face_normals: list[tuple[float, float, float]] = data["face_normals"]  # type: ignore[assignment]
    vertex_normals: list[tuple[float, float, float]] = data["vertex_normals"]  # type: ignore[assignment]
    vertex_gouraud: list[int] = data["vertex_gouraud"]  # type: ignore[assignment]
    face_gouraud: list[tuple[int, int, int, int]] = data["face_gouraud"]  # type: ignore[assignment]

    lines = [
        "//! `#![no_std]`-compatible Q16.16 Saturn mesh generated by tools/bake_assets.py.",
        "//!",
        "//! Triangles are encoded as degenerate quads with D = C.",
        "//! Gouraud brightness values are quantized to 0..=31 (16 = neutral).",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_VERTEX_COUNT: usize = {len(verts)};",
        "#[allow(dead_code)]",
        f"pub const {ident}_FACE_COUNT: usize = {len(faces)};",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_VERTS: [[i32; 3]; {len(verts)}] = [",
    ]
    for x, y, z in verts:
        lines.append(f"    [{_to_q16(x)}, {_to_q16(y)}, {_to_q16(z)}],")
    lines.extend([
        "];",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_NORMALS: [[i32; 3]; {len(vertex_normals)}] = [",
    ])
    for nx, ny, nz in vertex_normals:
        lines.append(f"    [{_to_q16(nx)}, {_to_q16(ny)}, {_to_q16(nz)}],")
    lines.extend([
        "];",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_VERTEX_GOURAUD: [u8; {len(vertex_gouraud)}] = [",
    ])
    if vertex_gouraud:
        for i in range(0, len(vertex_gouraud), 16):
            chunk = ", ".join(str(v) for v in vertex_gouraud[i : i + 16])
            lines.append(f"    {chunk},")
    lines.extend([
        "];",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_FACES: [[u16; 4]; {len(faces)}] = [",
    ])
    for a, b, c, d in faces:
        lines.append(f"    [{a}, {b}, {c}, {d}],")
    lines.extend([
        "];",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_FACE_NORMALS: [[i32; 3]; {len(face_normals)}] = [",
    ])
    for nx, ny, nz in face_normals:
        lines.append(f"    [{_to_q16(nx)}, {_to_q16(ny)}, {_to_q16(nz)}],")
    lines.extend([
        "];",
        "",
        "#[allow(dead_code)]",
        f"pub const {ident}_FACE_GOURAUD: [[u8; 4]; {len(faces)}] = [",
    ])
    for g0, g1, g2, g3 in face_gouraud:
        lines.append(f"    [{g0}, {g1}, {g2}, {g3}],")
    lines.extend(["];", ""])

    out_rs.parent.mkdir(parents=True, exist_ok=True)
    out_rs.write_text("\n".join(lines), encoding="utf-8")
    return {
        "out_rs": out_rs,
        "name": ident,
        "vertex_count": len(verts),
        "face_count": len(faces),
        **data,
    }


# ---------------------------------------------------------------------------
# WAV loading helper
# ---------------------------------------------------------------------------

def _read_wav_pcm16(wav_path: Path, allow_8bit: bool = True) -> tuple[list[int], int, int]:
    """Read mono/stereo PCM WAV and return interleaved signed 16-bit samples, rate, channels."""
    with wave.open(str(wav_path), "rb") as wf:
        if wf.getcomptype() != "NONE":
            raise ValueError(f"unsupported compressed WAV type: {wf.getcomptype()}")
        channels = wf.getnchannels()
        sample_width = wf.getsampwidth()
        sample_rate = wf.getframerate()
        frame_count = wf.getnframes()
        raw = wf.readframes(frame_count)

    if channels not in (1, 2):
        raise ValueError(f"WAV must be mono or stereo (got {channels} channels)")

    if sample_width == 2:
        count = len(raw) // 2
        samples = list(struct.unpack(f"<{count}h", raw[: count * 2]))
    elif sample_width == 1 and allow_8bit:
        samples = [((b - 128) << 8) for b in raw]
    else:
        raise ValueError(f"unsupported WAV sample width: {sample_width * 8}-bit")

    if not samples:
        raise ValueError("WAV file contains no audio frames")
    return samples, sample_rate, channels


# ---------------------------------------------------------------------------
# libsaturn-compatible IMA ADPCM codec (ima.hpp)
# ---------------------------------------------------------------------------

IMA_BLOCK_FRAMES = 1024
IMA_STEP_TABLE = (
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31,
    34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118,
    130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371,
    408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166,
    1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024,
    3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845,
    8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500,
    20350, 22385, 24623, 27086, 29794, 32767,
)
IMA_INDEX_DELTA = (-1, -1, -1, -1, 2, 4, 6, 8)


def ima_block_bytes(channels: int) -> int:
    """Exact block byte size matching libsaturn ima.hpp."""
    payload = ((IMA_BLOCK_FRAMES - 1) * channels + 1) // 2
    return (4 * channels + payload + 3) & ~3


def _ima_encode_sample(sample: int, predictor: int, index: int) -> tuple[int, int, int]:
    step = IMA_STEP_TABLE[index]
    diff = sample - predictor
    code = 0
    if diff < 0:
        code = 8
        diff = -diff
    mag = 0
    if diff >= step:
        mag |= 4
        diff -= step
    if diff >= (step >> 1):
        mag |= 2
        diff -= step >> 1
    if diff >= (step >> 2):
        mag |= 1
    code |= mag
    delta = step >> 3
    if mag & 4:
        delta += step
    if mag & 2:
        delta += step >> 1
    if mag & 1:
        delta += step >> 2
    predictor = max(-32768, min(32767, predictor + (-delta if (code & 8) else delta)))
    index = max(0, min(88, index + IMA_INDEX_DELTA[mag]))
    return code, predictor, index


def _ima_decode_nibble(code: int, predictor: int, index: int) -> tuple[int, int]:
    step = IMA_STEP_TABLE[index]
    mag = code & 7
    delta = step >> 3
    if mag & 4:
        delta += step
    if mag & 2:
        delta += step >> 1
    if mag & 1:
        delta += step >> 2
    predictor = max(-32768, min(32767, predictor + (-delta if (code & 8) else delta)))
    index = max(0, min(88, index + IMA_INDEX_DELTA[mag]))
    return predictor, index


def encode_ima_adpcm(samples: list[int], channels: int) -> bytes:
    """Encode interleaved signed 16-bit PCM to libsaturn IMA ADPCM blocks."""
    if channels not in (1, 2):
        raise ValueError(f"channels must be 1 or 2 (got {channels})")
    frames = len(samples) // channels
    if frames == 0:
        raise ValueError("no PCM frames to encode")

    block_size = ima_block_bytes(channels)
    num_blocks = (frames + IMA_BLOCK_FRAMES - 1) // IMA_BLOCK_FRAMES
    out = bytearray(num_blocks * block_size)
    indices = [0] * channels

    for blk in range(num_blocks):
        start_frame = blk * IMA_BLOCK_FRAMES
        block_off = blk * block_size
        predictors = [samples[start_frame * channels + ch] for ch in range(channels)]
        for ch in range(channels):
            struct.pack_into(">hBB", out, block_off + 4 * ch, predictors[ch], indices[ch], 0)

        payload_off = block_off + 4 * channels
        nibble_num = 0
        for f in range(1, IMA_BLOCK_FRAMES):
            src_frame = min(start_frame + f, frames - 1)
            for ch in range(channels):
                sample = samples[src_frame * channels + ch]
                code, predictors[ch], indices[ch] = _ima_encode_sample(
                    sample, predictors[ch], indices[ch]
                )
                at = payload_off + (nibble_num >> 1)
                if nibble_num & 1:
                    out[at] |= code
                else:
                    out[at] = code << 4
                nibble_num += 1

    return bytes(out)


def decode_ima_adpcm(blob: bytes, channels: int) -> list[int]:
    """Reference decoder matching libsaturn ima.hpp, returning interleaved S16 samples."""
    if channels not in (1, 2):
        raise ValueError(f"channels must be 1 or 2 (got {channels})")
    block_size = ima_block_bytes(channels)
    if len(blob) == 0 or len(blob) % block_size != 0:
        raise ValueError(f"invalid IMA ADPCM size {len(blob)} for block size {block_size}")

    out: list[int] = []
    for off in range(0, len(blob), block_size):
        predictors = [0] * channels
        indices = [0] * channels
        for ch in range(channels):
            pred, idx, _reserved = struct.unpack_from(">hBB", blob, off + 4 * ch)
            if idx > 88:
                raise ValueError(f"invalid IMA step index: {idx}")
            predictors[ch] = pred
            indices[ch] = idx
            out.append(pred)

        payload_off = off + 4 * channels
        if channels == 2:
            for frame in range(1, IMA_BLOCK_FRAMES):
                packed = blob[payload_off + frame - 1]
                predictors[0], indices[0] = _ima_decode_nibble(
                    packed >> 4, predictors[0], indices[0]
                )
                predictors[1], indices[1] = _ima_decode_nibble(
                    packed & 0x0F, predictors[1], indices[1]
                )
                out.append(predictors[0])
                out.append(predictors[1])
        else:
            for frame in range(1, IMA_BLOCK_FRAMES):
                nib = frame - 1
                packed = blob[payload_off + (nib >> 1)]
                code = (packed >> 4) if (nib & 1) == 0 else (packed & 0x0F)
                predictors[0], indices[0] = _ima_decode_nibble(
                    code, predictors[0], indices[0]
                )
                out.append(predictors[0])
    return out


def bake_adpcm(wav_path: Path, out_ima: Path) -> dict[str, int]:
    """Convert 8/16-bit mono/stereo WAV to libsaturn IMA ADPCM (.ima)."""
    samples, sample_rate, channels = _read_wav_pcm16(Path(wav_path), allow_8bit=True)
    blob = encode_ima_adpcm(samples, channels)
    out_ima = Path(out_ima)
    out_ima.parent.mkdir(parents=True, exist_ok=True)
    out_ima.write_bytes(blob)
    frames = len(samples) // channels
    return {
        "frames": frames,
        "sample_rate": sample_rate,
        "channels": channels,
        "bytes": len(blob),
        "block_bytes": ima_block_bytes(channels),
    }


# ---------------------------------------------------------------------------
# CRI ADX v3 encoder/decoder (matching libsaturn adx.hpp)
# ---------------------------------------------------------------------------

ADX_BLOCK_FRAMES = 32
ADX_FRAME_BYTES = 18
ADX_DEFAULT_CUTOFF = 500


def adx_lpc_coeffs(sample_rate: int, cutoff: int = ADX_DEFAULT_CUTOFF) -> tuple[int, int, int]:
    """Compute CRI ADX 2-pole LPC fixed-point coefficients (c0, c1) and effective cutoff."""
    if sample_rate <= 0:
        raise ValueError(f"invalid sample rate: {sample_rate}")
    eff_cutoff = cutoff if sample_rate > 2 * cutoff else max(1, sample_rate // 4)
    a = math.sqrt(2.0) - math.cos(2.0 * math.pi * eff_cutoff / sample_rate)
    b = math.sqrt(2.0) - 1.0
    c = (a - math.sqrt((a + b) * (a - b))) / b
    c0 = int(round(c * 2.0 * 4096.0))
    c1 = int(round(-c * c * 4096.0))
    if not (-32768 <= c0 <= 32767 and -32768 <= c1 <= 32767):
        raise ValueError(f"ADX LPC coefficient overflow: {(c0, c1)}")
    return c0, c1, eff_cutoff


def _adx_encode_frame_with_scale(
    samples32: list[int],
    c0: int,
    c1: int,
    prev1: int,
    prev2: int,
    scale: int,
) -> tuple[bytes, int, int, int]:
    nibbles = bytearray(ADX_BLOCK_FRAMES)
    p1, p2 = prev1, prev2
    sq_err = 0
    for i, target in enumerate(samples32):
        pred = (c0 * p1 + c1 * p2) >> 12
        residual = target - pred
        if scale == 0:
            q = 0
        else:
            q = int(round(residual / scale))
            if q < -8:
                q = -8
            elif q > 7:
                q = 7
        recon = max(-32768, min(32767, pred + q * scale))
        err = target - recon
        sq_err += err * err
        nibbles[i] = q & 0x0F
        p2, p1 = p1, recon

    packed = bytearray(16)
    for i in range(16):
        packed[i] = (nibbles[i * 2] << 4) | nibbles[i * 2 + 1]
    return struct.pack(">H", scale) + bytes(packed), p1, p2, sq_err


def _adx_encode_channel_frame(
    samples32: list[int],
    c0: int,
    c1: int,
    prev1: int,
    prev2: int,
) -> tuple[bytes, int, int]:
    # Initial open-loop scale estimate from true samples.
    p1, p2 = prev1, prev2
    max_pos = 0
    max_neg = 0
    for target in samples32:
        pred = (c0 * p1 + c1 * p2) >> 12
        res = target - pred
        if res > max_pos:
            max_pos = res
        elif -res > max_neg:
            max_neg = -res
        p2, p1 = p1, target

    est_scale = max((max_pos + 6) // 7, (max_neg + 7) // 8)
    est_scale = max(0, min(0x7FFF, est_scale))

    if est_scale == 0:
        frame, np1, np2, _ = _adx_encode_frame_with_scale(samples32, c0, c1, prev1, prev2, 0)
        return frame, np1, np2

    # Try nearby scales around estimate and pick the lowest closed-loop MSE.
    candidates = sorted({max(1, min(0x7FFF, est_scale + d)) for d in (-1, 0, 1, 2)})
    best: tuple[int, bytes, int, int] | None = None
    for s in candidates:
        frame, np1, np2, err = _adx_encode_frame_with_scale(samples32, c0, c1, prev1, prev2, s)
        if best is None or err < best[0]:
            best = (err, frame, np1, np2)

    assert best is not None
    return best[1], best[2], best[3]


def encode_adx(
    samples: list[int],
    sample_rate: int,
    channels: int,
    raw: bool = False,
    loop: bool = False,
    cutoff: int = ADX_DEFAULT_CUTOFF,
) -> bytes:
    """Encode interleaved signed 16-bit PCM to CRI ADX v3 (or libsaturn --raw payload)."""
    if channels not in (1, 2):
        raise ValueError(f"channels must be 1 or 2 (got {channels})")
    total_frames = len(samples) // channels
    if total_frames == 0:
        raise ValueError("no PCM frames to encode")

    c0, c1, eff_cutoff = adx_lpc_coeffs(sample_rate, cutoff=cutoff)
    num_blocks = (total_frames + ADX_BLOCK_FRAMES - 1) // ADX_BLOCK_FRAMES

    prev1 = [0] * channels
    prev2 = [0] * channels
    frame_data = bytearray()

    for blk in range(num_blocks):
        base = blk * ADX_BLOCK_FRAMES
        for ch in range(channels):
            block_samples = [
                samples[(base + i) * channels + ch] if (base + i) < total_frames else 0
                for i in range(ADX_BLOCK_FRAMES)
            ]
            frame, prev1[ch], prev2[ch] = _adx_encode_channel_frame(
                block_samples, c0, c1, prev1[ch], prev2[ch]
            )
            frame_data.extend(frame)

    if raw:
        return struct.pack(">hh", c0, c1) + bytes(frame_data)

    if loop:
        data_offset = 50
        copyright_offset = data_offset - 4
        header = bytearray(data_offset)
        struct.pack_into(
            ">HHBBBBIIHBB",
            header,
            0,
            0x8000,
            copyright_offset,
            3,              # encoding type 3 (CRI ADX standard)
            ADX_FRAME_BYTES,
            4,              # 4-bit ADPCM
            channels,
            sample_rate,
            total_frames,
            eff_cutoff,
            3,              # version 3
            0,              # flags (unencrypted)
        )
        struct.pack_into(
            ">IIIIII",
            header,
            20,
            0,                              # reserved / alignment
            1,                              # loop enabled
            0,                              # loop start sample
            data_offset,                    # loop start byte offset
            total_frames,                   # loop end sample
            data_offset + len(frame_data),  # loop end byte offset
        )
        header[44:50] = b"(c)CRI"
    else:
        data_offset = 36
        copyright_offset = data_offset - 4
        header = bytearray(data_offset)
        struct.pack_into(
            ">HHBBBBIIHBB",
            header,
            0,
            0x8000,
            copyright_offset,
            3,
            ADX_FRAME_BYTES,
            4,
            channels,
            sample_rate,
            total_frames,
            eff_cutoff,
            3,
            0,
        )
        header[30:36] = b"(c)CRI"

    eof_marker = b"\x80\x00" + b"\x00" * 16
    return bytes(header) + bytes(frame_data) + eof_marker


def decode_adx(blob: bytes, raw: bool = False, channels: int = 1) -> tuple[list[int], int, int]:
    """Reference CRI ADX v3 decoder matching libsaturn adx.hpp."""
    if raw:
        if len(blob) < 4:
            raise ValueError("raw ADX payload too short")
        c0, c1 = struct.unpack_from(">hh", blob, 0)
        data = blob[4:]
        sample_rate = 0
        ch_count = channels
        total_samples = (len(data) // (ADX_FRAME_BYTES * ch_count)) * ADX_BLOCK_FRAMES
    else:
        if len(blob) < 36 or blob[:2] != b"\x80\x00":
            raise ValueError("invalid ADX magic/header")
        copyright_off = struct.unpack_from(">H", blob, 2)[0]
        data_off = copyright_off + 4
        if data_off < 24 or data_off > len(blob) or blob[data_off - 6 : data_off] != b"(c)CRI":
            raise ValueError("invalid ADX (c)CRI copyright marker")
        enc, frame_bytes, bit_depth, ch_count = blob[4], blob[5], blob[6], blob[7]
        if (enc, frame_bytes, bit_depth) != (3, ADX_FRAME_BYTES, 4) or ch_count not in (1, 2):
            raise ValueError("unsupported ADX encoding parameters")
        sample_rate, total_samples, cutoff = struct.unpack_from(">IIH", blob, 8)
        c0, c1, _ = adx_lpc_coeffs(sample_rate, cutoff=cutoff)
        data = blob[data_off:]

    block_size = ADX_FRAME_BYTES * ch_count
    prev1 = [0] * ch_count
    prev2 = [0] * ch_count
    out: list[int] = []
    pos = 0

    while pos + block_size <= len(data):
        first_scale = struct.unpack_from(">H", data, pos)[0]
        if first_scale & 0x8000:
            break  # 0x8000 EOF marker
        ch_decoded: list[list[int]] = []
        for ch in range(ch_count):
            off = pos + ch * ADX_FRAME_BYTES
            scale = struct.unpack_from(">H", data, off)[0]
            if scale & 0x8000:
                raise ValueError("unexpected ADX end marker mid-block")
            p1, p2 = prev1[ch], prev2[ch]
            buf: list[int] = []
            for b in data[off + 2 : off + ADX_FRAME_BYTES]:
                for nib in (b >> 4, b & 0x0F):
                    delta = nib - 16 if nib >= 8 else nib
                    pred = (c0 * p1 + c1 * p2) >> 12
                    s = max(-32768, min(32767, pred + delta * scale))
                    p2, p1 = p1, s
                    buf.append(s)
            prev1[ch], prev2[ch] = p1, p2
            ch_decoded.append(buf)
        for i in range(ADX_BLOCK_FRAMES):
            for ch in range(ch_count):
                out.append(ch_decoded[ch][i])
        pos += block_size

    return out[: total_samples * ch_count], sample_rate, ch_count


def bake_adx(
    wav_path: Path,
    out_adx: Path,
    raw: bool = False,
    loop: bool = False,
    cutoff: int = ADX_DEFAULT_CUTOFF,
) -> dict[str, int]:
    """Convert 16-bit mono/stereo WAV to CRI ADX v3 (or --raw libsaturn payload)."""
    samples, sample_rate, channels = _read_wav_pcm16(Path(wav_path), allow_8bit=False)
    blob = encode_adx(samples, sample_rate, channels, raw=raw, loop=loop, cutoff=cutoff)
    out_adx = Path(out_adx)
    out_adx.parent.mkdir(parents=True, exist_ok=True)
    out_adx.write_bytes(blob)
    return {
        "frames": len(samples) // channels,
        "sample_rate": sample_rate,
        "channels": channels,
        "bytes": len(blob),
    }


# ---------------------------------------------------------------------------
# Big-endian -rom1fs- (ROMDISK) builder matching crates/yaul/src/fs/romdisk.rs
# ---------------------------------------------------------------------------

ROMFS_MAGIC = b"-rom1fs-"
ROMFS_DIR = 1
ROMFS_FILE = 2


def _be32_sum(buf: bytes | bytearray, start: int = 0, end: int | None = None) -> int:
    stop = len(buf) if end is None else end
    total = 0
    for off in range(start, stop - ((stop - start) & 3), 4):
        total = (total + struct.unpack_from(">I", buf, off)[0]) & 0xFFFFFFFF
    return total


def _romfs_checksum(buf: bytes | bytearray, start: int = 0, end: int | None = None) -> int:
    return (-_be32_sum(buf, start, end)) & 0xFFFFFFFF


def _emit_romfs_dir(buf: bytearray, directory: Path) -> int:
    entries = sorted(directory.iterdir(), key=lambda p: p.name)
    if not entries:
        return 0

    first_off = len(buf)
    for idx, entry in enumerate(entries):
        hdr_off = len(buf)
        name_bytes = entry.name.encode("utf-8")
        if b"\x00" in name_bytes:
            raise ValueError(f"invalid NUL byte in entry name: {entry.name!r}")
        name_padded = _align16(len(name_bytes) + 1)
        hdr_len = 16 + name_padded
        buf.extend(bytes(hdr_len))
        buf[hdr_off + 16 : hdr_off + 16 + len(name_bytes)] = name_bytes

        if entry.is_dir():
            child_off = _emit_romfs_dir(buf, entry)
            file_type = ROMFS_DIR
            spec_info = child_off
            size = 0
        elif entry.is_file():
            payload = entry.read_bytes()
            data_off = len(buf)
            padded_len = _align16(len(payload))
            buf.extend(payload)
            if padded_len > len(payload):
                buf.extend(bytes(padded_len - len(payload)))
            assert data_off == hdr_off + hdr_len
            file_type = ROMFS_FILE
            spec_info = 0
            size = len(payload)
        else:
            raise ValueError(f"unsupported filesystem entry type: {entry}")

        next_off = len(buf) if (idx + 1 < len(entries)) else 0
        next_and_mode = (next_off & ~0x0F) | (file_type & 0x07)
        struct.pack_into(">IIII", buf, hdr_off, next_and_mode, spec_info, size, 0)
        hdr_csum = _romfs_checksum(buf, hdr_off, hdr_off + hdr_len)
        struct.pack_into(">I", buf, hdr_off + 12, hdr_csum)

    return first_off


def build_romdisk(in_dir: Path, volume_name: str | None = None) -> bytes:
    """Build a 16-byte-aligned big-endian -rom1fs- image matching yaul::fs::romdisk."""
    in_dir = Path(in_dir)
    if not in_dir.is_dir():
        raise ValueError(f"romdisk input is not a directory: {in_dir}")

    vol_str = volume_name if volume_name is not None else (in_dir.name or "ROMDISK")
    vol_bytes = vol_str.encode("utf-8").split(b"\x00", 1)[0]
    vol_padded = _align16(len(vol_bytes) + 1)

    buf = bytearray(16 + vol_padded)
    buf[0:8] = ROMFS_MAGIC
    buf[16 : 16 + len(vol_bytes)] = vol_bytes

    _emit_romfs_dir(buf, in_dir)

    full_size = len(buf)
    struct.pack_into(">II", buf, 8, full_size, 0)
    super_len = min(full_size, 512) & ~3
    super_csum = _romfs_checksum(buf, 0, super_len)
    struct.pack_into(">I", buf, 12, super_csum)
    return bytes(buf)


def bake_romdisk(
    in_dir: Path,
    out_rom: Path,
    volume_name: str | None = None,
    use_slz1: bool = False,
) -> dict[str, int]:
    """Build a -rom1fs- image (optionally SLZ1-compressed) and write it to out_rom."""
    image = build_romdisk(Path(in_dir), volume_name=volume_name)
    raw_size = len(image)
    out_data = satlz.compress(image) if use_slz1 else image
    out_rom = Path(out_rom)
    out_rom.parent.mkdir(parents=True, exist_ok=True)
    out_rom.write_bytes(out_data)
    return {
        "raw_bytes": raw_size,
        "written_bytes": len(out_data),
        "slz1": 1 if use_slz1 else 0,
    }


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Sega Saturn asset baking tool")
    sub = parser.add_subparsers(dest="command", required=True)

    p_tex = sub.add_parser("texture", help="Convert PNG to Saturn texture (+ optional CLUT/RS)")
    p_tex.add_argument("input", type=Path)
    p_tex.add_argument("out_prefix", type=Path)
    p_tex.add_argument("--mode", choices=("4bpp", "8bpp", "rgb1555"), required=True)
    p_tex.add_argument("--tate", choices=("cw", "ccw"), default=None)
    p_tex.add_argument("--rust-const", default=None)

    p_atlas = sub.add_parser("atlas", help="Shelf-pack PNG directory into Saturn texture atlas")
    p_atlas.add_argument("png_dir", type=Path)
    p_atlas.add_argument("out_prefix", type=Path)
    p_atlas.add_argument("--mode", choices=("4bpp", "8bpp", "rgb1555"), default="rgb1555")
    p_atlas.add_argument("--rust-const", default=None)

    p_mesh = sub.add_parser("mesh", help="Convert Wavefront .obj to Q16.16 Rust mesh module")
    p_mesh.add_argument("input", type=Path)
    p_mesh.add_argument("output", type=Path)
    p_mesh.add_argument("--name", default=None)
    p_mesh.add_argument("--scale", type=float, default=1.0)

    p_adpcm = sub.add_parser("adpcm", help="Convert 8/16-bit WAV to libsaturn IMA ADPCM (.ima)")
    p_adpcm.add_argument("input", type=Path)
    p_adpcm.add_argument("output", type=Path)

    p_adx = sub.add_parser("adx", help="Convert 16-bit WAV to CRI ADX v3 (.adx)")
    p_adx.add_argument("input", type=Path)
    p_adx.add_argument("output", type=Path)
    p_adx.add_argument("--raw", action="store_true", help="Emit libsaturn raw (c0,c1)+frames")
    p_adx.add_argument("--loop", action="store_true", help="Emit ADX v3 full-clip loop header")

    p_rom = sub.add_parser("romdisk", help="Build big-endian -rom1fs- image")
    p_rom.add_argument("in_dir", type=Path)
    p_rom.add_argument("output", type=Path)
    p_rom.add_argument("--volume", default=None)
    p_rom.add_argument("--slz1", action="store_true", help="Compress output with satlz (SLZ1)")

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command == "texture":
        info = bake_texture(
            args.input, args.out_prefix, mode=args.mode, tate=args.tate, rust_const=args.rust_const
        )
        print(
            f"[texture] {info['width']}x{info['height']} (orig {info['orig_width']}x{info['orig_height']}), "
            f"{info['bpp']}bpp -> {info['bin']}"
            + (f" + {info['clut']}" if info["clut"] else "")
            + (f" + {info['rs']}" if info["rs"] else "")
        )
        return 0

    if args.command == "atlas":
        info = bake_atlas(
            args.png_dir, args.out_prefix, mode=args.mode, rust_const=args.rust_const
        )
        print(
            f"[atlas] {len(info['frames'])} sprite(s) packed into {info['width']}x{info['height']} "
            f"({info['bpp']}bpp) -> {info['bin']} + {info['rs']}"
        )
        return 0

    if args.command == "mesh":
        info = bake_mesh(args.input, args.output, name=args.name, scale=args.scale)
        print(
            f"[mesh] {info['name']}: {info['vertex_count']} verts, {info['face_count']} faces -> {info['out_rs']}"
        )
        return 0

    if args.command == "adpcm":
        info = bake_adpcm(args.input, args.output)
        print(
            f"[adpcm] {info['frames']} frames, {info['sample_rate']} Hz, {info['channels']}ch, "
            f"{info['bytes']} B (block={info['block_bytes']} B) -> {args.output}"
        )
        return 0

    if args.command == "adx":
        info = bake_adx(args.input, args.output, raw=args.raw, loop=args.loop)
        print(
            f"[adx] {info['frames']} frames, {info['sample_rate']} Hz, {info['channels']}ch, "
            f"{info['bytes']} B ({'raw' if args.raw else 'cri-v3'}) -> {args.output}"
        )
        return 0

    if args.command == "romdisk":
        info = bake_romdisk(args.in_dir, args.output, volume_name=args.volume, use_slz1=args.slz1)
        tag = " + SLZ1" if info["slz1"] else ""
        print(
            f"[romdisk] {info['raw_bytes']} B -> {info['written_bytes']} B{tag} -> {args.output}"
        )
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
