#!/usr/bin/env python3
"""SLZ1 compression/decompression tool wire-compatible with celsowm/libsaturn.

Layout (all header words big-endian):
    0   4B  magic b"SLZ1"
    4   u32 decoded size in bytes
    8   u32 margin: minimum extra buffer bytes so in-place decoding works when
            the file is placed at the tail of a (decoded + margin)-byte buffer
            (including 4-byte align-down tail placement as in sat_load_lz)
   12   u32 payload size in bytes (bytes following this 16-byte header)
   16   ..  LZ4-style sequences:
            - token: (min(lits, 15) << 4) | (min(match_len - 4, 15) if match else 0)
            - if lits nibble == 15: append 255 bytes while remaining >= 255, then final < 255
            - lits raw literal bytes
            - if at end of payload: stop (final sequence has NO offset/length bytes)
            - 2-byte big-endian offset (1..=65535) back from output cursor
            - if match nibble == 15: extend length as above; copy match_len + 4 bytes
              (byte-by-byte, overlap allowed for RLE)

CLI:
    python tools/satlz.py compress <in> <out.slz>
    python tools/satlz.py decompress <in.slz> <out>
    python tools/satlz.py info <in.slz>
"""

from __future__ import annotations

import argparse
import struct
import sys
from pathlib import Path

MAGIC = b"SLZ1"
HEADER_SIZE = 16
MIN_MATCH = 4
WINDOW = 0xFFFF
_CHAIN_LIMIT = 24


def _append_ext_length(out: bytearray, extra: int) -> None:
    while extra >= 255:
        out.append(255)
        extra -= 255
    out.append(extra)


def _read_ext_length(payload: bytes | bytearray, pos: int, end: int, base: int) -> tuple[int, int]:
    value = base
    while True:
        if pos >= end:
            raise ValueError("SLZ1 truncated length extension")
        b = payload[pos]
        pos += 1
        value += b
        if b != 255:
            return value, pos


def _emit_sequence(
    out: bytearray,
    data: bytes,
    lit_start: int,
    lit_end: int,
    offset: int,
    match_len: int,
) -> None:
    lits = lit_end - lit_start
    m_enc = (match_len - MIN_MATCH) if match_len else 0
    token = (min(lits, 15) << 4) | (min(m_enc, 15) if match_len else 0)
    out.append(token)
    if lits >= 15:
        _append_ext_length(out, lits - 15)
    out.extend(data[lit_start:lit_end])
    if match_len:
        if not (1 <= offset <= WINDOW):
            raise ValueError(f"SLZ1 match offset out of range: {offset}")
        out.extend(struct.pack(">H", offset))
        if m_enc >= 15:
            _append_ext_length(out, m_enc - 15)


def compress_payload(data: bytes) -> bytes:
    """Compress raw bytes into an SLZ1 payload (without the 16-byte header)."""
    n = len(data)
    out = bytearray()
    heads: dict[bytes, list[int]] = {}
    i = 0
    lit_start = 0
    limit = n - MIN_MATCH

    while i <= limit:
        key = data[i : i + 4]
        chain = heads.get(key)
        best_len = 0
        best_off = 0
        if chain:
            for j in reversed(chain[-_CHAIN_LIMIT:]):
                off = i - j
                if off > WINDOW:
                    break
                k = MIN_MATCH
                max_k = n - i
                while k < max_k and data[j + k] == data[i + k]:
                    k += 1
                if k > best_len:
                    best_len = k
                    best_off = off

        if best_len >= MIN_MATCH:
            _emit_sequence(out, data, lit_start, i, best_off, best_len)
            end = i + best_len
            while i < end:
                if i <= limit:
                    sub_key = data[i : i + 4]
                    sub_chain = heads.get(sub_key)
                    if sub_chain is None:
                        heads[sub_key] = [i]
                    else:
                        sub_chain.append(i)
                        if len(sub_chain) > 4 * _CHAIN_LIMIT:
                            del sub_chain[:-_CHAIN_LIMIT]
                i += 1
            lit_start = i
        else:
            if chain is None:
                heads[key] = [i]
            else:
                chain.append(i)
                if len(chain) > 4 * _CHAIN_LIMIT:
                    del chain[:-_CHAIN_LIMIT]
            i += 1

    # Always emit a final literals-only sequence so payload is non-empty and
    # no match ever terminates at p == in_end (required by lz.cpp).
    _emit_sequence(out, data, lit_start, n, 0, 0)
    return bytes(out)


def in_place_margin(payload: bytes, decoded: int) -> int:
    """Compute the minimum margin for safe forward in-place decoding.

    Matches celsowm/libsaturn's sat_load_lz placement: the full .slz file is
    placed at `start = (decoded + margin - file_size) & ~3`, and decoding writes
    forward from index 0 while reading from `start + HEADER_SIZE`.
    Because `& ~3` rounds down by at most 3 bytes, this margin is also safe for
    exact unaligned tail placement (`start = decoded + margin - file_size`).
    """
    end = len(payload)
    if end == 0:
        raise ValueError("SLZ1 payload must not be empty")
    file_size = HEADER_SIZE + end
    need = 0  # Minimum required offset of payload relative to destination[0].
    i = 0
    o = 0

    while True:
        if i >= end:
            raise ValueError("SLZ1 unexpected end of payload")
        token = payload[i]
        i += 1
        lits = token >> 4
        if lits == 15:
            lits, i = _read_ext_length(payload, i, end, lits)
        if i + lits > end:
            raise ValueError("SLZ1 truncated literal run")
        # Literal k is read from payload_start + i + k and written to o + k.
        if lits:
            need = max(need, o - i)
        o += lits
        i += lits
        if i >= end:
            break
        if end - i < 2:
            raise ValueError("SLZ1 truncated match offset")
        i += 2
        m = token & 0x0F
        if m == 15:
            m, i = _read_ext_length(payload, i, end, m)
        m += MIN_MATCH
        if i >= end:
            raise ValueError("SLZ1 match sequence cannot terminate payload")
        # Match writes o .. o + m - 1 while next unread byte is at payload_start + i.
        need = max(need, o + m - i)
        o += m

    if o != decoded:
        raise ValueError(f"SLZ1 payload decodes to {o} bytes, expected {decoded}")

    margin = need - HEADER_SIZE + file_size + 3 - decoded
    return max(margin, file_size - decoded, 0)


def read_header(blob: bytes) -> tuple[int, int, int]:
    """Parse the 16-byte SLZ1 header and return (decoded, margin, payload_size)."""
    if len(blob) < HEADER_SIZE:
        raise ValueError("SLZ1 file shorter than 16-byte header")
    if blob[:4] != MAGIC:
        raise ValueError("not an SLZ1 file (bad magic)")
    return struct.unpack_from(">III", blob, 4)


def compress(data: bytes) -> bytes:
    """Compress raw bytes into a complete SLZ1 blob (16-byte BE header + payload)."""
    payload = compress_payload(data)
    margin = in_place_margin(payload, len(data))
    return MAGIC + struct.pack(">III", len(data), margin, len(payload)) + payload


def decompress(blob: bytes) -> bytes:
    """Decompress an SLZ1 blob strictly following libsaturn's lz.cpp rules."""
    decoded, _margin, payload_size = read_header(blob)
    if payload_size == 0 or payload_size > len(blob) - HEADER_SIZE:
        raise ValueError("SLZ1 invalid payload size")
    payload = blob[HEADER_SIZE : HEADER_SIZE + payload_size]
    out = bytearray()
    i = 0
    end = payload_size

    while i < end:
        token = payload[i]
        i += 1
        lits = token >> 4
        if lits == 15:
            lits, i = _read_ext_length(payload, i, end, lits)
        if lits > end - i:
            raise ValueError("SLZ1 truncated literals")
        if lits > decoded - len(out):
            raise ValueError("SLZ1 literal overflow")
        out.extend(payload[i : i + lits])
        i += lits

        if i == end:
            break

        if end - i < 2:
            raise ValueError("SLZ1 truncated match offset")
        offset = (payload[i] << 8) | payload[i + 1]
        i += 2
        length = token & 0x0F
        if length == 15:
            length, i = _read_ext_length(payload, i, end, length)
        length += MIN_MATCH
        if offset == 0 or offset > len(out):
            raise ValueError(f"SLZ1 bad match offset: {offset}")
        if length > decoded - len(out):
            raise ValueError("SLZ1 match overflow")
        if i == end:
            raise ValueError("SLZ1 match sequence cannot terminate payload")
        for _ in range(length):
            out.append(out[-offset])

    if len(out) != decoded:
        raise ValueError(f"SLZ1 decoded size mismatch: got {len(out)}, expected {decoded}")
    return bytes(out)


def decompress_in_place(blob: bytes, align_down_4: bool = True) -> bytes:
    """Simulate libsaturn's forward in-place decode in a single (decoded + margin) buffer.

    Raises RuntimeError if any output write overwrites an unread compressed byte.
    """
    decoded, margin, payload_size = read_header(blob)
    file_size = HEADER_SIZE + payload_size
    if payload_size == 0 or file_size > len(blob):
        raise ValueError("SLZ1 invalid payload size")

    buf_size = decoded + margin
    if buf_size < file_size:
        raise RuntimeError(f"SLZ1 buffer too small: {buf_size} < {file_size}")
    start = (buf_size - file_size) & ~3 if align_down_4 else (buf_size - file_size)
    buf = bytearray(buf_size)
    buf[start : start + file_size] = blob[:file_size]

    p = start + HEADER_SIZE
    in_end = p + payload_size
    out = 0
    out_end = decoded

    while p < in_end:
        seq_start = p
        token = buf[p]
        p += 1
        lits = token >> 4
        if lits == 15:
            while True:
                if p >= in_end:
                    raise ValueError("SLZ1 truncated literal length")
                b = buf[p]
                p += 1
                lits += b
                if b != 255:
                    break
        if lits > in_end - p:
            raise ValueError("SLZ1 truncated literals")
        if lits > out_end - out:
            raise ValueError("SLZ1 literal overflow")
        lit_pos = p
        p += lits

        offset = 0
        length = 0
        if p != in_end:
            if in_end - p < 2:
                raise ValueError("SLZ1 truncated match offset")
            offset = (buf[p] << 8) | buf[p + 1]
            p += 2
            length = token & 0x0F
            if length == 15:
                while True:
                    if p >= in_end:
                        raise ValueError("SLZ1 truncated match length")
                    b = buf[p]
                    p += 1
                    length += b
                    if b != 255:
                        break
            length += MIN_MATCH
            if offset == 0 or offset > out + lits:
                raise ValueError(f"SLZ1 bad match offset: {offset}")
            if length > out_end - out - lits:
                raise ValueError("SLZ1 match overflow")
            if p == in_end:
                raise ValueError("SLZ1 match sequence cannot terminate payload")

        # Validate per-byte non-overwrite for literals and match bytes.
        for k in range(lits):
            dst = out + k
            src = lit_pos + k
            if dst > src:
                raise RuntimeError(
                    f"SLZ1 in-place literal clobber at out={dst}, src={src}, seq={seq_start}"
                )
            buf[dst] = buf[src]
        out += lits

        if length:
            if out + length > p:
                raise RuntimeError(
                    f"SLZ1 in-place match clobber: write [{out}, {out + length}) > unread {p}"
                )
            for _ in range(length):
                buf[out] = buf[out - offset]
                out += 1

    if out != out_end:
        raise ValueError(f"SLZ1 decoded size mismatch: got {out}, expected {out_end}")
    return bytes(buf[:decoded])


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="SLZ1 compressor/decompressor for Sega Saturn")
    sub = parser.add_subparsers(dest="command", required=True)

    p_comp = sub.add_parser("compress", help="Compress a file to SLZ1")
    p_comp.add_argument("input", type=Path)
    p_comp.add_argument("output", type=Path)

    p_decomp = sub.add_parser("decompress", help="Decompress an SLZ1 file")
    p_decomp.add_argument("input", type=Path)
    p_decomp.add_argument("output", type=Path)

    p_info = sub.add_parser("info", help="Print SLZ1 header metadata")
    p_info.add_argument("input", type=Path)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)

    if args.command == "compress":
        raw = args.input.read_bytes()
        blob = compress(raw)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_bytes(blob)
        decoded, margin, payload_size = read_header(blob)
        ratio = (len(blob) * 100.0 / decoded) if decoded else 0.0
        print(
            f"SLZ1 compress: {decoded} -> {len(blob)} B "
            f"(payload={payload_size} B, margin={margin} B, {ratio:.1f}%)"
        )
        return 0

    if args.command == "decompress":
        blob = args.input.read_bytes()
        raw = decompress(blob)
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_bytes(raw)
        print(f"SLZ1 decompress: {len(blob)} -> {len(raw)} B")
        return 0

    if args.command == "info":
        blob = args.input.read_bytes()
        decoded, margin, payload_size = read_header(blob)
        file_size = len(blob)
        ratio = (file_size * 100.0 / decoded) if decoded else 0.0
        print(f"magic:        SLZ1")
        print(f"file_size:    {file_size} B")
        print(f"decoded_size: {decoded} B")
        print(f"margin:       {margin} B (buffer={decoded + margin} B)")
        print(f"payload_size: {payload_size} B")
        print(f"ratio:        {ratio:.2f}%")
        return 0

    return 1


if __name__ == "__main__":
    raise SystemExit(main())
