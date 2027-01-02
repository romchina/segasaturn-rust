//! Data compression (`SLZ1`), Backup RAM save schema (CRC32), asset registry, and block cache.
//!
//! Modeled after `celsowm/libsaturn` (`lz.h`, `lz.cpp`, `tools/satlz.py`, `save_schema.h`, `asset.h`).
//! Zero floating-point arithmetic; `core` + `alloc` only.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Four-byte big-endian magic identifying an `SLZ1` compressed stream.
pub const SLZ1_MAGIC: [u8; 4] = *b"SLZ1";
/// Byte size of the `SLZ1` header.
pub const SLZ1_HEADER_BYTES: usize = 16;
/// Minimum LZ match length in bytes.
pub const SLZ1_MIN_MATCH: usize = 4;
/// Maximum back-reference offset (`1..=65535`).
pub const SLZ1_WINDOW: usize = 0xFFFF;
const SLZ1_HASH_BITS: usize = 12;
const SLZ1_HASH_SIZE: usize = 1 << SLZ1_HASH_BITS;
const SLZ1_CHAIN_LIMIT: usize = 24;

/// Byte size of the `SaveSchema` wire header.
pub const SAVE_HEADER_BYTES: usize = 16;
/// Default capacity for [`AssetRegistry`].
pub const ASSET_DEFAULT_CAPACITY: usize = 32;

/// Errors returned by compression, save schema, and asset management APIs.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DataError {
    InvalidMagic,
    InvalidHeader,
    InvalidArgument,
    BufferTooSmall,
    CorruptData,
    VersionMismatch,
    ChecksumMismatch,
    NotFound,
    CapacityFull,
    StaleHandle,
    IoError,
}

#[inline(always)]
fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[inline(always)]
fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

/// Parsed 16-byte `SLZ1` header.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Slz1Header {
    pub decoded: u32,
    pub margin: u32,
    pub payload: u32,
}

/// Parses the 16-byte `SLZ1` header at the start of `file`.
pub fn slz1_read_header(file: &[u8]) -> Result<Slz1Header, DataError> {
    if file.len() < SLZ1_HEADER_BYTES {
        return Err(DataError::InvalidHeader);
    }
    if file[0..4] != SLZ1_MAGIC {
        return Err(DataError::InvalidMagic);
    }
    Ok(Slz1Header {
        decoded: be32(&file[4..8]),
        margin: be32(&file[8..12]),
        payload: be32(&file[12..16]),
    })
}

/// Incremental `SLZ1` streaming decoder mirroring `celsowm/libsaturn` `lz_stream.hpp`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Slz1Stream {
    in_pos: usize,
    in_end: usize,
    out_pos: usize,
    out_end: usize,
}

impl Slz1Stream {
    /// Initializes a stream after validating header, payload length, and output capacity.
    pub fn begin(file: &[u8], capacity: usize) -> Result<Self, DataError> {
        if file.len() < SLZ1_HEADER_BYTES {
            return Err(DataError::InvalidArgument);
        }
        let h = slz1_read_header(file)?;
        if h.payload == 0 || (h.payload as usize) > file.len() - SLZ1_HEADER_BYTES {
            return Err(DataError::CorruptData);
        }
        if (h.decoded as usize) > capacity {
            return Err(DataError::BufferTooSmall);
        }
        Ok(Self {
            in_pos: SLZ1_HEADER_BYTES,
            in_end: SLZ1_HEADER_BYTES + (h.payload as usize),
            out_pos: 0,
            out_end: h.decoded as usize,
        })
    }

    #[inline]
    pub const fn is_done(&self) -> bool {
        self.in_pos == self.in_end
    }

    #[inline]
    pub const fn decoded_bytes(&self) -> usize {
        self.out_pos
    }

    #[inline]
    pub const fn expected_bytes(&self) -> usize {
        self.out_end
    }

    fn extend_len(file: &[u8], p: &mut usize, limit: usize, n: &mut usize) -> bool {
        loop {
            if *p >= limit {
                return false;
            }
            let b = file[*p];
            *p += 1;
            match n.checked_add(b as usize) {
                Some(sum) => *n = sum,
                None => return false,
            }
            if b != 255 {
                return true;
            }
        }
    }

    /// Decodes complete sequences available in `file[..available_len]` into `dst`.
    pub fn step(
        &mut self,
        file: &[u8],
        available_len: usize,
        dst: &mut [u8],
    ) -> Result<(), DataError> {
        let limit = available_len.min(file.len()).min(self.in_end);
        if self.out_end > dst.len() {
            return Err(DataError::BufferTooSmall);
        }
        if limit <= self.in_pos && limit != self.in_end {
            return Ok(());
        }
        let whole_present = limit == self.in_end;
        while self.in_pos < limit {
            let mut p = self.in_pos;
            let token = file[p];
            p += 1;

            let mut lits = (token >> 4) as usize;
            if lits == 15 && !Self::extend_len(file, &mut p, limit, &mut lits) {
                return if whole_present {
                    Err(DataError::CorruptData)
                } else {
                    Ok(())
                };
            }
            if lits > limit - p {
                return if whole_present {
                    Err(DataError::CorruptData)
                } else {
                    Ok(())
                };
            }
            if lits > self.out_end - self.out_pos {
                return Err(DataError::CorruptData);
            }
            let lit_start = p;
            p += lits;

            let mut offset = 0usize;
            let mut match_len = 0usize;
            if p != self.in_end {
                if limit - p < 2 {
                    return if whole_present {
                        Err(DataError::CorruptData)
                    } else {
                        Ok(())
                    };
                }
                offset = be16(&file[p..p + 2]) as usize;
                p += 2;
                match_len = (token & 15) as usize;
                if match_len == 15 && !Self::extend_len(file, &mut p, limit, &mut match_len) {
                    return if whole_present {
                        Err(DataError::CorruptData)
                    } else {
                        Ok(())
                    };
                }
                match_len = match_len
                    .checked_add(SLZ1_MIN_MATCH)
                    .ok_or(DataError::CorruptData)?;
                if offset == 0
                    || offset > self.out_pos + lits
                    || match_len > self.out_end - self.out_pos - lits
                    || p == self.in_end
                {
                    return Err(DataError::CorruptData);
                }
            }

            // Byte-by-byte copy handles overlapping matches safely.
            for i in 0..lits {
                dst[self.out_pos + i] = file[lit_start + i];
            }
            self.out_pos += lits;
            if match_len > 0 {
                let src = self.out_pos - offset;
                for i in 0..match_len {
                    let b = dst[src + i];
                    dst[self.out_pos + i] = b;
                }
                self.out_pos += match_len;
            }
            self.in_pos = p;
        }
        if self.in_pos == self.in_end && self.out_pos != self.out_end {
            return Err(DataError::CorruptData);
        }
        Ok(())
    }
}

/// Decodes a complete `SLZ1` file into `dst`, returning the decoded byte count.
pub fn slz1_decode(file: &[u8], dst: &mut [u8]) -> Result<usize, DataError> {
    let mut stream = Slz1Stream::begin(file, dst.len())?;
    stream.step(file, file.len(), dst)?;
    Ok(stream.decoded_bytes())
}

/// Decodes an `SLZ1` file placed at the tail `buf[buf.len() - file_len..]` into `buf[0..decoded]`
/// with zero heap allocations.
pub fn slz1_decode_in_place(buf: &mut [u8], file_len: usize) -> Result<usize, DataError> {
    if file_len < SLZ1_HEADER_BYTES || file_len > buf.len() {
        return Err(DataError::InvalidArgument);
    }
    let file_start = buf.len() - file_len;
    let h = slz1_read_header(&buf[file_start..])?;
    if h.payload == 0 || (h.payload as usize) > file_len - SLZ1_HEADER_BYTES {
        return Err(DataError::CorruptData);
    }
    let decoded = h.decoded as usize;
    let needed = decoded
        .checked_add(h.margin as usize)
        .ok_or(DataError::InvalidHeader)?;
    if buf.len() < needed {
        return Err(DataError::BufferTooSmall);
    }

    let mut in_pos = file_start + SLZ1_HEADER_BYTES;
    let in_end = in_pos + (h.payload as usize);
    let mut out_pos = 0usize;

    while in_pos < in_end {
        let mut p = in_pos;
        let token = buf[p];
        p += 1;

        let mut lits = (token >> 4) as usize;
        if lits == 15 && !Slz1Stream::extend_len(buf, &mut p, in_end, &mut lits) {
            return Err(DataError::CorruptData);
        }
        if lits > in_end - p || lits > decoded - out_pos {
            return Err(DataError::CorruptData);
        }
        let lit_start = p;
        p += lits;

        let mut offset = 0usize;
        let mut match_len = 0usize;
        if p != in_end {
            if in_end - p < 2 {
                return Err(DataError::CorruptData);
            }
            offset = be16(&buf[p..p + 2]) as usize;
            p += 2;
            match_len = (token & 15) as usize;
            if match_len == 15 && !Slz1Stream::extend_len(buf, &mut p, in_end, &mut match_len) {
                return Err(DataError::CorruptData);
            }
            match_len = match_len
                .checked_add(SLZ1_MIN_MATCH)
                .ok_or(DataError::CorruptData)?;
            if offset == 0
                || offset > out_pos + lits
                || match_len > decoded - out_pos - lits
                || p == in_end
            {
                return Err(DataError::CorruptData);
            }
        }

        // Verify output never overtakes unread input.
        if lits > 0 && out_pos > lit_start {
            return Err(DataError::CorruptData);
        }
        for i in 0..lits {
            let b = buf[lit_start + i];
            buf[out_pos + i] = b;
        }
        out_pos += lits;
        if match_len > 0 {
            if out_pos + match_len > p {
                return Err(DataError::CorruptData);
            }
            let src = out_pos - offset;
            for i in 0..match_len {
                let b = buf[src + i];
                buf[out_pos + i] = b;
            }
            out_pos += match_len;
        }
        in_pos = p;
    }

    if out_pos != decoded {
        return Err(DataError::CorruptData);
    }
    Ok(decoded)
}

#[inline(always)]
fn slz1_hash4(data: &[u8], i: usize) -> usize {
    let v = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
    ((v.wrapping_mul(2_654_435_761)) >> (32 - SLZ1_HASH_BITS)) as usize
}

fn slz1_push_ext_len(out: &mut Vec<u8>, mut n: usize) {
    while n >= 255 {
        out.push(255);
        n -= 255;
    }
    out.push(n as u8);
}

fn slz1_emit_sequence(
    out: &mut Vec<u8>,
    input: &[u8],
    lit_start: usize,
    lit_end: usize,
    offset: usize,
    match_len: usize,
) {
    let lits = lit_end - lit_start;
    let m = if match_len > 0 {
        match_len - SLZ1_MIN_MATCH
    } else {
        0
    };
    let hi = lits.min(15) as u8;
    let lo = if match_len > 0 { m.min(15) as u8 } else { 0 };
    out.push((hi << 4) | lo);
    if lits >= 15 {
        slz1_push_ext_len(out, lits - 15);
    }
    out.extend_from_slice(&input[lit_start..lit_end]);
    if match_len > 0 {
        out.extend_from_slice(&(offset as u16).to_be_bytes());
        if m >= 15 {
            slz1_push_ext_len(out, m - 15);
        }
    }
}

fn slz1_compute_margin(payload: &[u8], decoded: usize) -> u32 {
    let file_size = (SLZ1_HEADER_BYTES + payload.len()) as isize;
    let dec = decoded as isize;
    let mut need: isize = 0;
    let mut i = 0usize;
    let mut o = 0usize;
    let end = payload.len();

    while i < end {
        let t = payload[i];
        i += 1;
        let mut lits = (t >> 4) as usize;
        if lits == 15 {
            loop {
                let b = payload[i];
                i += 1;
                lits += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        if lits > 0 {
            let cand = (o as isize) - (i as isize);
            if cand > need {
                need = cand;
            }
        }
        o += lits;
        i += lits;
        if i >= end {
            break;
        }
        i += 2; // u16 BE offset
        let mut m = (t & 15) as usize;
        if m == 15 {
            loop {
                let b = payload[i];
                i += 1;
                m += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        m += SLZ1_MIN_MATCH;
        let cand = (o as isize) + (m as isize) - (i as isize);
        if cand > need {
            need = cand;
        }
        o += m;
    }

    // Account for 4-byte alignment slack matching `tools/satlz.py`.
    let m1 = need - (SLZ1_HEADER_BYTES as isize) + file_size + 3 - dec;
    let m2 = file_size - dec;
    let best = m1.max(m2).max(0);
    best as u32
}

/// Compresses `input` into a complete `SLZ1` byte vector matching `celsowm/libsaturn` `satlz.py`,
/// returning `(encoded_file, in_place_margin)`.
pub fn slz1_encode(input: &[u8]) -> (Vec<u8>, u32) {
    let n = input.len();
    let mut payload = Vec::new();
    let mut head = [u32::MAX; SLZ1_HASH_SIZE];
    let mut prev = vec![u32::MAX; n];

    let mut i = 0usize;
    let mut lit = 0usize;
    while i + SLZ1_MIN_MATCH <= n {
        let h = slz1_hash4(input, i);
        let mut cand = head[h];
        prev[i] = cand;
        head[h] = i as u32;

        let mut best_len = 0usize;
        let mut best_off = 0usize;
        let mut steps = 0usize;
        while cand != u32::MAX && steps < SLZ1_CHAIN_LIMIT {
            let c = cand as usize;
            let off = i - c;
            if off > SLZ1_WINDOW {
                break;
            }
            if input[c..c + 4] == input[i..i + 4] {
                let mut mlen = 4usize;
                while i + mlen < n && input[c + mlen] == input[i + mlen] {
                    mlen += 1;
                }
                if mlen > best_len {
                    best_len = mlen;
                    best_off = off;
                    if i + best_len == n {
                        break;
                    }
                }
            }
            cand = prev[c];
            steps += 1;
        }

        // Reserve at least 1 byte or emit trailing literals-only sequence at end.
        if best_len >= SLZ1_MIN_MATCH {
            slz1_emit_sequence(&mut payload, input, lit, i, best_off, best_len);
            let next_i = i + best_len;
            let mut k = i + 1;
            while k < next_i && k + SLZ1_MIN_MATCH <= n {
                let hk = slz1_hash4(input, k);
                prev[k] = head[hk];
                head[hk] = k as u32;
                k += 1;
            }
            i = next_i;
            lit = i;
        } else {
            i += 1;
        }
    }

    // Always emit a trailing literals-only sequence (`offset = 0, match_len = 0`).
    slz1_emit_sequence(&mut payload, input, lit, n, 0, 0);

    let margin = slz1_compute_margin(&payload, n);
    let mut file = Vec::with_capacity(SLZ1_HEADER_BYTES + payload.len());
    file.extend_from_slice(&SLZ1_MAGIC);
    file.extend_from_slice(&(n as u32).to_be_bytes());
    file.extend_from_slice(&margin.to_be_bytes());
    file.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    file.extend_from_slice(&payload);
    (file, margin)
}

/// 16-entry nibble lookup table for standard IEEE 802.3 CRC-32 (`0xEDB8_8320`).
const CRC32_NIBBLE_LUT: [u32; 16] = [
    0x0000_0000,
    0x1DB7_1064,
    0x3B6E_20C8,
    0x26D9_30AC,
    0x76DC_4190,
    0x6B6B_51F4,
    0x4DB2_6158,
    0x5005_713C,
    0xEDB8_8320,
    0xF00F_9344,
    0xD6D6_A3E8,
    0xCB61_B38C,
    0x9B64_C2B0,
    0x86D3_D2D4,
    0xA00A_E278,
    0xBDBD_F21C,
];

/// Computes standard IEEE CRC-32 using a compact 16-entry nibble table.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        crc = (crc >> 4) ^ CRC32_NIBBLE_LUT[(crc & 0x0F) as usize];
        crc = (crc >> 4) ^ CRC32_NIBBLE_LUT[(crc & 0x0F) as usize];
    }
    !crc
}

/// Parsed 16-byte big-endian `SaveSchema` header.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SaveSchemaHeader {
    pub magic: u32,
    pub version: u16,
    pub header_size: u16,
    pub payload_size: u32,
    pub checksum: u32,
}

/// Versioned, CRC32-verified wire prefix for Backup RAM save payloads.
pub struct SaveSchema;

impl SaveSchema {
    /// Returns the total wire size (`SAVE_HEADER_BYTES + payload_size`).
    pub fn requirements(payload_size: usize) -> Result<usize, DataError> {
        let total = SAVE_HEADER_BYTES
            .checked_add(payload_size)
            .ok_or(DataError::InvalidArgument)?;
        if payload_size > u32::MAX as usize {
            return Err(DataError::InvalidArgument);
        }
        Ok(total)
    }

    /// Writes the 16-byte header and payload bytes into `out`.
    pub fn encode_into(
        magic: u32,
        version: u16,
        payload: &[u8],
        out: &mut [u8],
    ) -> Result<usize, DataError> {
        let wire_size = Self::requirements(payload.len())?;
        if out.len() < wire_size {
            return Err(DataError::BufferTooSmall);
        }
        let checksum = crc32_ieee(payload);
        out[0..4].copy_from_slice(&magic.to_be_bytes());
        out[4..6].copy_from_slice(&version.to_be_bytes());
        out[6..8].copy_from_slice(&(SAVE_HEADER_BYTES as u16).to_be_bytes());
        out[8..12].copy_from_slice(&(payload.len() as u32).to_be_bytes());
        out[12..16].copy_from_slice(&checksum.to_be_bytes());
        out[SAVE_HEADER_BYTES..wire_size].copy_from_slice(payload);
        Ok(wire_size)
    }

    /// Parses the 16-byte big-endian save header without verifying the payload CRC.
    pub fn parse_header(buf: &[u8]) -> Result<SaveSchemaHeader, DataError> {
        if buf.len() < SAVE_HEADER_BYTES {
            return Err(DataError::InvalidHeader);
        }
        Ok(SaveSchemaHeader {
            magic: be32(&buf[0..4]),
            version: be16(&buf[4..6]),
            header_size: be16(&buf[6..8]),
            payload_size: be32(&buf[8..12]),
            checksum: be32(&buf[12..16]),
        })
    }

    /// Validates magic, version, header size, bounds, and CRC-32, returning the payload slice.
    pub fn validate_and_slice<'a>(
        buf: &'a [u8],
        expected_magic: u32,
        expected_version: u16,
    ) -> Result<&'a [u8], DataError> {
        let hdr = Self::parse_header(buf)?;
        if hdr.magic != expected_magic {
            return Err(DataError::InvalidMagic);
        }
        if hdr.version != expected_version {
            return Err(DataError::VersionMismatch);
        }
        if hdr.header_size as usize != SAVE_HEADER_BYTES {
            return Err(DataError::InvalidHeader);
        }
        let end = SAVE_HEADER_BYTES
            .checked_add(hdr.payload_size as usize)
            .ok_or(DataError::InvalidHeader)?;
        if end > buf.len() {
            return Err(DataError::BufferTooSmall);
        }
        let payload = &buf[SAVE_HEADER_BYTES..end];
        if crc32_ieee(payload) != hdr.checksum {
            return Err(DataError::ChecksumMismatch);
        }
        Ok(payload)
    }

    /// Encodes and writes a verified save file into internal Saturn Backup RAM.
    #[cfg(feature = "saturn")]
    pub fn save_bup(
        name: &str,
        comment: &str,
        magic: u32,
        version: u16,
        payload: &[u8],
    ) -> Result<(), DataError> {
        let wire_len = Self::requirements(payload.len())?;
        let mut wire = vec![0u8; wire_len];
        Self::encode_into(magic, version, payload, &mut wire)?;

        let mut bup = yaul::bup::BackupRam::init();
        if !bup.is_connected(yaul::bup::Device::Internal) {
            return Err(DataError::IoError);
        }
        let mut entry = yaul::bup::DirEntry::new(
            name,
            comment,
            yaul::bup::Language::English,
            wire_len as u32,
        );
        match bup.write(
            yaul::bup::Device::Internal,
            &mut entry,
            &wire,
            yaul::bup::WriteMode::Overwrite,
        ) {
            yaul::bup::Status::Ok => Ok(()),
            yaul::bup::Status::NotEnoughMemory => Err(DataError::BufferTooSmall),
            _ => Err(DataError::IoError),
        }
    }

    /// Loads and verifies a save file from internal Saturn Backup RAM into `out`.
    #[cfg(feature = "saturn")]
    pub fn load_bup(
        name: &str,
        magic: u32,
        version: u16,
        out: &mut [u8],
    ) -> Result<usize, DataError> {
        let bup = yaul::bup::BackupRam::init();
        if !bup.is_connected(yaul::bup::Device::Internal) {
            return Err(DataError::IoError);
        }
        let mut entries = [yaul::bup::DirEntry::default(); 1];
        let found = bup.dir(yaul::bup::Device::Internal, name, &mut entries);
        if found <= 0 {
            return Err(DataError::NotFound);
        }
        let total_size = entries[0].data_size as usize;
        if total_size < SAVE_HEADER_BYTES {
            return Err(DataError::InvalidHeader);
        }
        let mut raw = vec![0u8; total_size];
        if bup.read(yaul::bup::Device::Internal, name, &mut raw) != yaul::bup::Status::Ok {
            return Err(DataError::IoError);
        }
        let payload = Self::validate_and_slice(&raw, magic, version)?;
        if out.len() < payload.len() {
            return Err(DataError::BufferTooSmall);
        }
        out[..payload.len()].copy_from_slice(payload);
        Ok(payload.len())
    }
}

/// Logical asset classification matching `celsowm/libsaturn` `asset.h`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum AssetKind {
    Data = 0,
    Texture = 1,
    Font = 2,
    Sound = 3,
    Stream = 4,
}

/// Generational handle referencing a registered [`AssetEntry`].
///
/// `generation == 0` never identifies a live asset.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct AssetHandle {
    pub slot: u16,
    pub generation: u16,
}

impl AssetHandle {
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.generation != 0
    }
}

/// Metadata record stored inside [`AssetRegistry`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssetEntry {
    pub path: String,
    pub kind: AssetKind,
    pub size: u32,
    pub offset: u32,
    pub tag: u32,
}

struct AssetSlot {
    generation: u16,
    entry: Option<AssetEntry>,
}

/// Fixed-capacity generational registry mapping logical asset paths to metadata.
pub struct AssetRegistry {
    slots: Vec<AssetSlot>,
    count: usize,
}

impl AssetRegistry {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.min(u16::MAX as usize);
        let mut slots = Vec::with_capacity(cap);
        for _ in 0..cap {
            slots.push(AssetSlot {
                generation: 1,
                entry: None,
            });
        }
        Self { slots, count: 0 }
    }

    pub fn with_default_capacity() -> Self {
        Self::new(ASSET_DEFAULT_CAPACITY)
    }

    #[inline]
    pub fn count(&self) -> usize {
        self.count
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            if slot.entry.take().is_some() {
                slot.generation = slot.generation.wrapping_add(1);
                if slot.generation == 0 {
                    slot.generation = 1;
                }
            }
        }
        self.count = 0;
    }

    pub fn register(
        &mut self,
        path: &str,
        kind: AssetKind,
        size: u32,
        offset: u32,
        tag: u32,
    ) -> Result<AssetHandle, DataError> {
        if path.is_empty() {
            return Err(DataError::InvalidArgument);
        }
        if self.find_by_path(path).is_some() {
            return Err(DataError::InvalidArgument);
        }
        let Some((idx, slot)) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| s.entry.is_none())
        else {
            return Err(DataError::CapacityFull);
        };
        slot.entry = Some(AssetEntry {
            path: String::from(path),
            kind,
            size,
            offset,
            tag,
        });
        self.count += 1;
        Ok(AssetHandle {
            slot: idx as u16,
            generation: slot.generation,
        })
    }

    pub fn unregister(&mut self, handle: AssetHandle) -> Result<(), DataError> {
        let slot = self
            .slots
            .get_mut(handle.slot as usize)
            .ok_or(DataError::StaleHandle)?;
        if handle.generation == 0 || slot.generation != handle.generation || slot.entry.is_none() {
            return Err(DataError::StaleHandle);
        }
        slot.entry = None;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.count -= 1;
        Ok(())
    }

    pub fn find_by_path(&self, path: &str) -> Option<AssetHandle> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if let Some(ref e) = slot.entry
                && e.path == path
            {
                return Some(AssetHandle {
                    slot: idx as u16,
                    generation: slot.generation,
                });
            }
        }
        None
    }

    pub fn get(&self, handle: AssetHandle) -> Option<&AssetEntry> {
        if handle.generation == 0 {
            return None;
        }
        let slot = self.slots.get(handle.slot as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        slot.entry.as_ref()
    }

    pub fn get_mut(&mut self, handle: AssetHandle) -> Option<&mut AssetEntry> {
        if handle.generation == 0 {
            return None;
        }
        let slot = self.slots.get_mut(handle.slot as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        slot.entry.as_mut()
    }
}

/// Usage counters reported by [`BlockCache`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct BlockCacheStats {
    pub used: usize,
    pub capacity: usize,
    pub hits: u32,
    pub misses: u32,
    pub fills: u32,
    pub evictions: u32,
}

struct CacheSlot {
    valid: bool,
    asset_key: u32,
    block_index: u32,
    last_used: u64,
    used_len: usize,
    data: Vec<u8>,
}

/// Fixed-capacity LRU byte-block cache preallocated at construction time.
pub struct BlockCache {
    block_size: usize,
    slots: Vec<CacheSlot>,
    clock: u64,
    stats: BlockCacheStats,
}

impl BlockCache {
    pub fn new(block_size: usize, block_count: usize) -> Self {
        let mut slots = Vec::with_capacity(block_count);
        for _ in 0..block_count {
            slots.push(CacheSlot {
                valid: false,
                asset_key: 0,
                block_index: 0,
                last_used: 0,
                used_len: 0,
                data: vec![0u8; block_size],
            });
        }
        Self {
            block_size,
            slots,
            clock: 0,
            stats: BlockCacheStats {
                used: 0,
                capacity: block_count,
                ..BlockCacheStats::default()
            },
        }
    }

    #[inline]
    pub const fn block_size(&self) -> usize {
        self.block_size
    }

    pub fn stats(&self) -> BlockCacheStats {
        let mut s = self.stats;
        s.used = self.slots.iter().filter(|c| c.valid).count();
        s
    }

    pub fn get(&mut self, asset_key: u32, block_index: u32) -> Option<&[u8]> {
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some(slot) = self
            .slots
            .iter_mut()
            .find(|c| c.valid && c.asset_key == asset_key && c.block_index == block_index)
        {
            slot.last_used = now;
            self.stats.hits = self.stats.hits.saturating_add(1);
            return Some(&slot.data[..slot.used_len]);
        }
        self.stats.misses = self.stats.misses.saturating_add(1);
        None
    }

    pub fn insert(
        &mut self,
        asset_key: u32,
        block_index: u32,
        bytes: &[u8],
    ) -> Result<(), DataError> {
        if self.slots.is_empty() {
            return Err(DataError::CapacityFull);
        }
        if bytes.len() > self.block_size {
            return Err(DataError::BufferTooSmall);
        }
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;

        let target_idx = if let Some(idx) = self
            .slots
            .iter()
            .position(|c| c.valid && c.asset_key == asset_key && c.block_index == block_index)
        {
            idx
        } else if let Some(idx) = self.slots.iter().position(|c| !c.valid) {
            idx
        } else {
            let mut lru_idx = 0usize;
            let mut lru_time = self.slots[0].last_used;
            for (i, c) in self.slots.iter().enumerate().skip(1) {
                if c.last_used < lru_time {
                    lru_time = c.last_used;
                    lru_idx = i;
                }
            }
            self.stats.evictions = self.stats.evictions.saturating_add(1);
            lru_idx
        };

        let slot = &mut self.slots[target_idx];
        slot.valid = true;
        slot.asset_key = asset_key;
        slot.block_index = block_index;
        slot.last_used = now;
        slot.used_len = bytes.len();
        slot.data[..bytes.len()].copy_from_slice(bytes);
        self.stats.fills = self.stats.fills.saturating_add(1);
        Ok(())
    }

    pub fn invalidate_asset(&mut self, asset_key: u32) {
        for slot in &mut self.slots {
            if slot.valid && slot.asset_key == asset_key {
                slot.valid = false;
                slot.used_len = 0;
            }
        }
    }

    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            slot.valid = false;
            slot.used_len = 0;
            slot.last_used = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_slz1(data: &[u8]) {
        let (encoded, margin) = slz1_encode(data);
        let hdr = slz1_read_header(&encoded).unwrap();
        assert_eq!(hdr.decoded as usize, data.len());
        assert_eq!(hdr.margin, margin);
        assert_eq!(hdr.payload as usize, encoded.len() - SLZ1_HEADER_BYTES);

        // Standard decode
        let mut out = vec![0xAAu8; data.len()];
        let dec_len = slz1_decode(&encoded, &mut out).unwrap();
        assert_eq!(dec_len, data.len());
        assert_eq!(out.as_slice(), data);

        // Incremental streaming decode (byte by byte)
        let mut stream = Slz1Stream::begin(&encoded, data.len()).unwrap();
        let mut stream_out = vec![0x55u8; data.len()];
        for avail in SLZ1_HEADER_BYTES..=encoded.len() {
            stream.step(&encoded, avail, &mut stream_out).unwrap();
        }
        assert!(stream.is_done());
        assert_eq!(stream_out.as_slice(), data);

        // In-place decode at tail of `decoded + margin` buffer
        let buf_len = data.len() + (margin as usize);
        let mut inplace = vec![0u8; buf_len];
        inplace[buf_len - encoded.len()..].copy_from_slice(&encoded);
        let ip_len = slz1_decode_in_place(&mut inplace, encoded.len()).unwrap();
        assert_eq!(ip_len, data.len());
        assert_eq!(&inplace[..data.len()], data);
    }

    #[test]
    fn slz1_roundtrips_all_patterns() {
        // Empty
        roundtrip_slz1(&[]);
        // Short
        roundtrip_slz1(b"hi!");
        // Pure RLE (overlapping match offset = 1)
        let rle = vec![0x42u8; 2000];
        let (enc_rle, _) = slz1_encode(&rle);
        assert!(enc_rle.len() < 64, "RLE did not compress: {}", enc_rle.len());
        roundtrip_slz1(&rle);

        // Repetitive pattern
        let mut rep = Vec::new();
        for i in 0..120u8 {
            rep.extend_from_slice(b"SATURN_ENGINE_TILE_");
            rep.push(i & 7);
        }
        roundtrip_slz1(&rep);

        // Pseudorandom (incompressible)
        let mut lfsr = 0xACE1_u32;
        let mut rnd = Vec::with_capacity(512);
        for _ in 0..512 {
            lfsr ^= lfsr << 13;
            lfsr ^= lfsr >> 17;
            lfsr ^= lfsr << 5;
            rnd.push((lfsr & 0xFF) as u8);
        }
        roundtrip_slz1(&rnd);

        // Mixed
        let mut mixed = Vec::new();
        mixed.extend_from_slice(&rnd[..100]);
        mixed.extend_from_slice(&vec![7u8; 400]);
        mixed.extend_from_slice(&rnd[100..250]);
        mixed.extend_from_slice(&rep[..300]);
        roundtrip_slz1(&mixed);
    }

    #[test]
    fn slz1_rejects_corrupt_streams() {
        let mut bad_magic = vec![0u8; 20];
        assert_eq!(slz1_read_header(&bad_magic), Err(DataError::InvalidMagic));
        bad_magic[0..4].copy_from_slice(&SLZ1_MAGIC);

        // Bad offset (0) in match sequence followed by trailing terminator byte.
        let mut bad_off = Vec::new();
        bad_off.extend_from_slice(&SLZ1_MAGIC);
        bad_off.extend_from_slice(&10u32.to_be_bytes());
        bad_off.extend_from_slice(&16u32.to_be_bytes());
        bad_off.extend_from_slice(&5u32.to_be_bytes());
        bad_off.extend_from_slice(&[0x10, b'A', 0x00, 0x00, 0x00]);
        let mut dst = [0u8; 10];
        assert_eq!(slz1_decode(&bad_off, &mut dst), Err(DataError::CorruptData));

        // Offset past start of output.
        bad_off[SLZ1_HEADER_BYTES + 3] = 5;
        assert_eq!(slz1_decode(&bad_off, &mut dst), Err(DataError::CorruptData));

        // Missing end terminator (match ends right at in_end).
        let mut no_end = Vec::new();
        no_end.extend_from_slice(&SLZ1_MAGIC);
        no_end.extend_from_slice(&5u32.to_be_bytes());
        no_end.extend_from_slice(&16u32.to_be_bytes());
        no_end.extend_from_slice(&4u32.to_be_bytes());
        no_end.extend_from_slice(&[0x10, b'A', 0x00, 0x01]);
        assert_eq!(slz1_decode(&no_end, &mut dst), Err(DataError::CorruptData));
    }

    #[test]
    fn save_schema_crc32_and_tamper_detection() {
        // Known IEEE CRC-32 test vector: CRC32("123456789") == 0xCBF43926.
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);

        let payload = [0x01u8, 0x02, 0x03, 0x04, 0xDE, 0xAD, 0xBE, 0xEF];
        let mut wire = [0u8; 64];
        let written = SaveSchema::encode_into(0x4C53_4156, 3, &payload, &mut wire).unwrap();
        assert_eq!(written, SAVE_HEADER_BYTES + payload.len());

        let slice = SaveSchema::validate_and_slice(&wire[..written], 0x4C53_4156, 3).unwrap();
        assert_eq!(slice, &payload);

        assert_eq!(
            SaveSchema::validate_and_slice(&wire[..written], 0x1111_2222, 3),
            Err(DataError::InvalidMagic)
        );
        assert_eq!(
            SaveSchema::validate_and_slice(&wire[..written], 0x4C53_4156, 4),
            Err(DataError::VersionMismatch)
        );

        wire[SAVE_HEADER_BYTES] ^= 0x01;
        assert_eq!(
            SaveSchema::validate_and_slice(&wire[..written], 0x4C53_4156, 3),
            Err(DataError::ChecksumMismatch)
        );
    }

    #[test]
    fn asset_registry_generations_and_block_cache_lru() {
        let mut reg = AssetRegistry::new(2);
        let h1 = reg.register("cd/a.bin", AssetKind::Data, 1024, 0, 1).unwrap();
        let h2 = reg.register("cd/b.tex", AssetKind::Texture, 2048, 1024, 2).unwrap();
        assert_eq!(reg.count(), 2);
        assert_eq!(reg.register("cd/c.bin", AssetKind::Data, 64, 0, 3), Err(DataError::CapacityFull));
        assert_eq!(reg.find_by_path("cd/b.tex"), Some(h2));

        reg.unregister(h1).unwrap();
        assert!(reg.get(h1).is_none());
        assert_eq!(reg.unregister(h1), Err(DataError::StaleHandle));

        let h3 = reg.register("cd/c.sfx", AssetKind::Sound, 512, 0, 4).unwrap();
        assert_eq!(h3.slot, h1.slot);
        assert_ne!(h3.generation, h1.generation);
        assert!(reg.get(h1).is_none());
        assert_eq!(reg.get(h3).unwrap().kind, AssetKind::Sound);

        // LRU eviction: insert 1, 2; touch 1; insert 3 -> evicts 2.
        let mut cache = BlockCache::new(16, 2);
        cache.insert(1, 0, b"aaaa").unwrap();
        cache.insert(2, 0, b"bbbb").unwrap();
        assert_eq!(cache.get(1, 0), Some(b"aaaa".as_slice()));
        cache.insert(3, 0, b"cccc").unwrap();
        assert_eq!(cache.get(2, 0), None);
        assert_eq!(cache.get(1, 0), Some(b"aaaa".as_slice()));
        assert_eq!(cache.get(3, 0), Some(b"cccc".as_slice()));
        assert_eq!(cache.stats().evictions, 1);
    }
}
