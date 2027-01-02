#!/usr/bin/env python3
"""Post-build validator for Sega Saturn ELF / 0.BIN / MODE1/2352 BIN+CUE outputs.

CLI:
    python tools/check_build.py <example_name> [--out-dir DIR]
"""

from __future__ import annotations

import argparse
import re
import struct
import sys
from pathlib import Path

HWRAM_START = 0x06004000
HWRAM_HEAP_END = 0x060F0000
HWRAM_BUDGET = HWRAM_HEAP_END - HWRAM_START  # 966,656 B
HWRAM_WARN_RATIO = 0.80

SECTOR_USER_SIZE = 2048
SECTOR_RAW_SIZE = 2352
PREGAP_FRAMES = 150  # 00:02:00
SYNC_PATTERN = b"\x00" + b"\xff" * 10 + b"\x00"
EDC_POLY_REFLECTED = 0xD8018001


def _build_edc_lut() -> tuple[int, ...]:
    lut = [0] * 256
    for i in range(256):
        crc = i
        for _ in range(8):
            crc = (crc >> 1) ^ EDC_POLY_REFLECTED if (crc & 1) else (crc >> 1)
        lut[i] = crc
    return tuple(lut)


_EDC_LUT = _build_edc_lut()


def compute_edc(sector: bytes | bytearray, length: int = 2064) -> int:
    """Compute reflected CRC-32 (poly 0xD8018001) over sector[0:length]."""
    lut = _EDC_LUT
    crc = 0
    for b in sector[:length]:
        crc = (crc >> 8) ^ lut[(crc ^ b) & 0xFF]
    return crc


def _to_bcd(value: int) -> int:
    return ((value // 10) << 4) | (value % 10)


def _parse_msf_to_sector(msf: str) -> int:
    m, s, f = (int(part) for part in msf.split(":"))
    return (m * 60 + s) * 75 + f


def parse_cue(cue_path: Path, expected_bin_name: str) -> tuple[list[str], list[str], int | None]:
    """Parse a CUE sheet and confirm Track 01 MODE1/2352 and matching BIN basename.

    Returns (errors, warnings, data_track_end_sector_or_none).
    """
    errors: list[str] = []
    warnings: list[str] = []
    data_end_sector: int | None = None

    if not cue_path.is_file():
        return [f"missing CUE file: {cue_path}"], warnings, None

    text = cue_path.read_text(encoding="utf-8", errors="replace")
    file_matches = re.findall(r'^\s*FILE\s+"([^"]+)"\s+BINARY\s*$', text, flags=re.MULTILINE)
    if not file_matches:
        errors.append(f"{cue_path.name}: missing FILE \"...\" BINARY directive")
    else:
        if file_matches[0] != expected_bin_name:
            errors.append(
                f"{cue_path.name}: FILE basename {file_matches[0]!r} does not match {expected_bin_name!r}"
            )

    if not re.search(r"^\s*TRACK\s+01\s+MODE1/2352\s*$", text, flags=re.MULTILINE):
        errors.append(f"{cue_path.name}: missing TRACK 01 MODE1/2352")

    if not re.search(r"^\s*INDEX\s+01\s+00:00:00\s*$", text, flags=re.MULTILINE):
        warnings.append(f"{cue_path.name}: TRACK 01 INDEX 01 is not 00:00:00")

    # If CD-DA audio tracks follow Track 01, stop MODE1 header verification before Track 02.
    m_track2 = re.search(
        r"^\s*TRACK\s+02\s+AUDIO\s*\n(?:\s*INDEX\s+00\s+(\d{2}:\d{2}:\d{2})|\s*INDEX\s+01\s+(\d{2}:\d{2}:\d{2}))",
        text,
        flags=re.MULTILINE,
    )
    if m_track2:
        msf = m_track2.group(1) or m_track2.group(2)
        data_end_sector = _parse_msf_to_sector(msf)

    return errors, warnings, data_end_sector


def check_bin_sectors(
    bin_path: Path,
    data_sector_limit: int | None = None,
) -> tuple[list[str], int, int]:
    """Validate MODE1/2352 BIN geometry, sync, BCD MSF, mode byte, and EDC CRC-32.

    Returns (errors, total_sectors, checked_data_sectors).
    """
    errors: list[str] = []
    if not bin_path.is_file():
        return [f"missing BIN file: {bin_path}"], 0, 0

    file_size = bin_path.stat().st_size
    if file_size == 0:
        return [f"empty BIN file: {bin_path}"], 0, 0
    if file_size % SECTOR_RAW_SIZE != 0:
        errors.append(
            f"{bin_path.name}: size {file_size} B is not an exact multiple of {SECTOR_RAW_SIZE} B"
        )
        return errors, 0, 0

    total_sectors = file_size // SECTOR_RAW_SIZE
    data_sectors = total_sectors if data_sector_limit is None else min(total_sectors, data_sector_limit)
    if data_sector_limit is not None and data_sector_limit > total_sectors:
        errors.append(
            f"{bin_path.name}: CUE Track 02 starts at sector {data_sector_limit}, "
            f"beyond BIN sector count {total_sectors}"
        )

    with bin_path.open("rb") as f:
        for idx in range(data_sectors):
            sector = f.read(SECTOR_RAW_SIZE)
            if len(sector) != SECTOR_RAW_SIZE:
                errors.append(f"short read at sector {idx}")
                break

            if sector[0:12] != SYNC_PATTERN:
                errors.append(f"sector {idx}: bad sync header")
                break

            fad = idx + PREGAP_FRAMES
            frames = fad % 75
            total_seconds = fad // 75
            seconds = total_seconds % 60
            minutes = total_seconds // 60
            exp_m = _to_bcd(minutes)
            exp_s = _to_bcd(seconds)
            exp_f = _to_bcd(frames)
            if (sector[12], sector[13], sector[14]) != (exp_m, exp_s, exp_f):
                errors.append(
                    f"sector {idx}: bad BCD MSF "
                    f"got {sector[12]:02X}:{sector[13]:02X}:{sector[14]:02X}, "
                    f"expected {exp_m:02X}:{exp_s:02X}:{exp_f:02X}"
                )
                break

            if sector[15] != 0x01:
                errors.append(f"sector {idx}: bad mode byte 0x{sector[15]:02X} (expected 0x01)")
                break

            stored_edc = struct.unpack_from("<I", sector, 2064)[0]
            calc_edc = compute_edc(sector, 2064)
            if stored_edc != calc_edc:
                errors.append(
                    f"sector {idx}: EDC mismatch stored=0x{stored_edc:08X} calc=0x{calc_edc:08X}"
                )
                break

    return errors, total_sectors, data_sectors


def check_build(example_name: str, out_dir: Path | None = None) -> tuple[bool, list[str]]:
    """Validate out/<name>.elf, out/0.BIN, out/<name>.bin, and out/<name>.cue."""
    repo_root = Path(__file__).resolve().parent.parent
    out = Path(out_dir) if out_dir is not None else (repo_root / "out")

    elf_path = out / f"{example_name}.elf"
    zero_bin_path = out / "0.BIN"
    bin_path = out / f"{example_name}.bin"
    cue_path = out / f"{example_name}.cue"

    errors: list[str] = []
    warnings: list[str] = []
    report: list[str] = [f"[check_build] example={example_name} out={out}"]

    if not elf_path.is_file() or elf_path.stat().st_size == 0:
        errors.append(f"missing or empty ELF: {elf_path}")
    else:
        report.append(f"  ELF:   {elf_path.name} ({elf_path.stat().st_size:,} B)")

    if not zero_bin_path.is_file() or zero_bin_path.stat().st_size == 0:
        errors.append(f"missing or empty 0.BIN: {zero_bin_path}")
    else:
        raw_size = zero_bin_path.stat().st_size
        padded_size = ((raw_size + SECTOR_USER_SIZE - 1) // SECTOR_USER_SIZE) * SECTOR_USER_SIZE
        pct = raw_size * 100.0 / HWRAM_BUDGET
        report.append(
            f"  0.BIN: raw={raw_size:,} B, sector-padded={padded_size:,} B / "
            f"{HWRAM_BUDGET:,} B HWRAM ({pct:.1f}%)"
        )
        if raw_size > HWRAM_BUDGET:
            errors.append(
                f"0.BIN ({raw_size:,} B) exceeds HWRAM budget ({HWRAM_BUDGET:,} B)"
            )
        elif raw_size > HWRAM_BUDGET * HWRAM_WARN_RATIO:
            warnings.append(
                f"0.BIN uses {pct:.1f}% of HWRAM budget (> {int(HWRAM_WARN_RATIO * 100)}%)"
            )

    cue_errs, cue_warns, data_limit = parse_cue(cue_path, bin_path.name)
    errors.extend(cue_errs)
    warnings.extend(cue_warns)
    if not cue_errs:
        report.append(f"  CUE:   {cue_path.name} OK (MODE1/2352, FILE={bin_path.name})")

    bin_errs, total_sectors, checked_sectors = check_bin_sectors(bin_path, data_limit)
    errors.extend(bin_errs)
    if not bin_errs:
        report.append(
            f"  BIN:   {bin_path.name} OK ({total_sectors} total sectors, "
            f"{checked_sectors} MODE1 sectors verified: sync/MSF/mode/EDC)"
        )

    for w in warnings:
        report.append(f"  WARN:  {w}")
    for e in errors:
        report.append(f"  FAIL:  {e}")

    ok = not errors
    report.append(f"  RESULT: {'PASS' if ok else 'FAIL'}")
    return ok, report


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Validate Saturn build artifacts in out/")
    parser.add_argument("example", help="Example name (checks out/<name>.{elf,bin,cue} and out/0.BIN)")
    parser.add_argument("--out-dir", type=Path, default=None, help="Override output directory")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    ok, lines = check_build(args.example, out_dir=args.out_dir)
    for line in lines:
        print(line)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
