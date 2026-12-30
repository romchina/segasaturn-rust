#!/usr/bin/env python3
"""Convert a 2048-byte/sector ISO9660 image to ECMA-130 Yellow Book MODE1/2352 BIN + CUE."""

import os
import struct
import sys

SECTOR_USER_SIZE = 2048
SECTOR_RAW_SIZE = 2352
PREGAP_FRAMES = 150  # 00:02:00 (2s * 75 sectors/s)

SYNC_PATTERN = b"\x00" + b"\xff" * 10 + b"\x00"
ZEROS_8 = b"\x00" * 8
EDC_POLY_REFLECTED = 0xD8018001
GF_POLY = 0x11D


def _build_edc_lut() -> tuple[int, ...]:
    lut = [0] * 256
    for i in range(256):
        c = i
        for _ in range(8):
            if c & 1:
                c = (c >> 1) ^ EDC_POLY_REFLECTED
            else:
                c >>= 1
        lut[i] = c
    return tuple(lut)


def _build_ecc_luts() -> tuple[bytes, bytes]:
    f_lut = bytearray(256)
    b_lut = bytearray(256)
    for i in range(256):
        j = ((i << 1) ^ GF_POLY) if (i & 0x80) else (i << 1)
        f_lut[i] = j
        b_lut[i ^ j] = i
    return bytes(f_lut), bytes(b_lut)


EDC_LUT = _build_edc_lut()
ECC_F_LUT, ECC_B_LUT = _build_ecc_luts()


def _to_bcd(val: int) -> int:
    return ((val // 10) << 4) | (val % 10)


def _compute_edc(data: bytearray | bytes, length: int = 2064) -> int:
    lut = EDC_LUT
    crc = 0
    for b in data[:length]:
        crc = (crc >> 8) ^ lut[(crc ^ b) & 0xFF]
    return crc


def _compute_ecc_block(
    sector: bytearray,
    src_offset: int,
    dst_offset: int,
    major_count: int,
    minor_count: int,
    major_mult: int,
    minor_inc: int,
) -> None:
    f_lut = ECC_F_LUT
    b_lut = ECC_B_LUT
    size = major_count * minor_count
    for major in range(major_count):
        index = (major >> 1) * major_mult + (major & 1)
        ecc_a = 0
        ecc_b = 0
        for _ in range(minor_count):
            temp = sector[src_offset + index]
            index += minor_inc
            if index >= size:
                index -= size
            ecc_a = f_lut[ecc_a ^ temp]
            ecc_b ^= temp
        p0 = b_lut[f_lut[ecc_a] ^ ecc_b]
        sector[dst_offset + major] = p0
        sector[dst_offset + major + major_count] = p0 ^ ecc_b


def encode_mode1_sector(user_data: bytes, sector_index: int, out_buf: bytearray) -> None:
    """Encode one 2048-byte user data block (zero-padded if shorter) into out_buf[0:2352]."""
    data_len = len(user_data)
    if data_len > SECTOR_USER_SIZE:
        raise ValueError(f"user_data exceeds {SECTOR_USER_SIZE} bytes: {data_len}")

    fad = sector_index + PREGAP_FRAMES
    frames = fad % 75
    total_seconds = fad // 75
    seconds = total_seconds % 60
    minutes = total_seconds // 60
    if minutes > 99:
        raise ValueError(f"MSF minutes out of BCD range (0..99): {minutes}")

    # Bytes 0..12: Sync pattern
    out_buf[0:12] = SYNC_PATTERN
    # Bytes 12..16: BCD MSF header + mode 1
    out_buf[12] = _to_bcd(minutes)
    out_buf[13] = _to_bcd(seconds)
    out_buf[14] = _to_bcd(frames)
    out_buf[15] = 0x01
    # Bytes 16..2064: User data (zero-pad final short sector)
    out_buf[16 : 16 + data_len] = user_data
    if data_len < SECTOR_USER_SIZE:
        out_buf[16 + data_len : 2064] = bytes(SECTOR_USER_SIZE - data_len)
    # Bytes 2064..2068: Little-endian EDC CRC-32 over bytes 0..2064
    edc = _compute_edc(out_buf, 2064)
    struct.pack_into("<I", out_buf, 2064, edc)
    # Bytes 2068..2076: 8 zero intermediate bytes
    out_buf[2068:2076] = ZEROS_8
    # Bytes 2076..2248: P-parity (43 x 2-lane RS(26, 24) over bytes 12..2076)
    _compute_ecc_block(out_buf, 12, 2076, 86, 24, 2, 86)
    # Bytes 2248..2352: Q-parity (26 x 2-lane RS(45, 43) over bytes 12..2248)
    _compute_ecc_block(out_buf, 12, 2248, 52, 43, 86, 88)


def convert_iso_to_bin_cue(input_iso: str, output_bin: str, output_cue: str) -> int:
    sector_buf = bytearray(SECTOR_RAW_SIZE)
    sector_count = 0

    with open(input_iso, "rb") as fin, open(output_bin, "wb") as fout:
        while True:
            chunk = fin.read(SECTOR_USER_SIZE)
            if not chunk:
                break
            encode_mode1_sector(chunk, sector_count, sector_buf)
            fout.write(sector_buf)
            sector_count += 1

    bin_basename = os.path.basename(output_bin)
    cue_text = (
        f'FILE "{bin_basename}" BINARY\n'
        f"  TRACK 01 MODE1/2352\n"
        f"    INDEX 01 00:00:00\n"
    )
    with open(output_cue, "w", encoding="ascii", newline="\n") as fcue:
        fcue.write(cue_text)

    return sector_count


def main(argv: list[str]) -> int:
    if len(argv) != 4:
        sys.stderr.write(f"Usage: {argv[0]} <input.iso> <output.bin> <output.cue>\n")
        return 1
    convert_iso_to_bin_cue(argv[1], argv[2], argv[3])
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
