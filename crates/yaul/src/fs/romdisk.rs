//! Read-only big-endian `-rom1fs-` (ROMFS) parser and builder.
//!
//! Matches the standard Linux/KOS `genromfs` layout:
//! - Superblock: `b"-rom1fs-"`, big-endian `full_size`, big-endian `checksum` covering
//!   the first `min(512, full_size)` bytes (wrapping sum equals `0`), and a NUL-terminated
//!   16-byte-aligned volume name.
//! - File headers: 16-byte-aligned `[next_and_mode, spec_info, size, checksum]` followed
//!   by a NUL-terminated 16-byte-aligned entry name and (for files/symlinks) 16-byte-aligned data.

use alloc::string::String;
use alloc::vec::Vec;

const ROMFS_MAGIC: &[u8; 8] = b"-rom1fs-";
const MAX_SYMLINK_HOPS: usize = 8;

/// Errors returned by [`Romdisk`] mounting, lookup, and [`RomdiskBuilder`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RomdiskError {
    TooSmall,
    InvalidMagic,
    InvalidSize,
    InvalidChecksum,
    InvalidHeader,
    InvalidPath,
    NotFound,
    NotAFile,
}

/// `-rom1fs-` entry type (`mode & 0x07`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum RomFileType {
    HardLink = 0,
    Directory = 1,
    RegularFile = 2,
    SymLink = 3,
    BlockDevice = 4,
    CharDevice = 5,
    Socket = 6,
    Fifo = 7,
}

impl RomFileType {
    const fn from_mode(mode: u32) -> Self {
        match mode & 0x07 {
            0 => RomFileType::HardLink,
            1 => RomFileType::Directory,
            2 => RomFileType::RegularFile,
            3 => RomFileType::SymLink,
            4 => RomFileType::BlockDevice,
            5 => RomFileType::CharDevice,
            6 => RomFileType::Socket,
            _ => RomFileType::Fifo,
        }
    }
}

#[inline(always)]
const fn align16(n: usize) -> usize {
    (n + 15) & !15
}

#[inline(always)]
fn be32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn sum_words_be(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        sum = sum.wrapping_add(be32(bytes, i));
        i += 4;
    }
    sum
}

fn compute_checksum(bytes: &[u8]) -> u32 {
    0u32.wrapping_sub(sum_words_be(bytes))
}

fn parse_cstr_padded(bytes: &[u8], start: usize, limit: usize) -> Option<(&str, usize)> {
    if start >= limit || limit > bytes.len() {
        return None;
    }
    let slice = &bytes[start..limit];
    let nul_pos = slice.iter().position(|&b| b == 0)?;
    let name = core::str::from_utf8(&slice[..nul_pos]).ok()?;
    let end = start + align16(nul_pos + 1);
    if end > limit {
        return None;
    }
    Some((name, end))
}

/// Mounted read-only `-rom1fs-` image backed by a byte slice.
#[derive(Copy, Clone, Debug)]
pub struct Romdisk<'a> {
    data: &'a [u8],
    full_size: usize,
    volume_name: &'a str,
    root_offset: usize,
}

impl<'a> Romdisk<'a> {
    /// Validates and mounts a big-endian `-rom1fs-` image from `data`.
    pub fn mount(data: &'a [u8]) -> Result<Self, RomdiskError> {
        if data.len() < 32 {
            return Err(RomdiskError::TooSmall);
        }
        if &data[0..8] != ROMFS_MAGIC {
            return Err(RomdiskError::InvalidMagic);
        }

        let full_size = be32(data, 8) as usize;
        if full_size < 32 || full_size > data.len() {
            return Err(RomdiskError::InvalidSize);
        }

        let check_len = full_size.min(512) & !3;
        if sum_words_be(&data[..check_len]) != 0 {
            return Err(RomdiskError::InvalidChecksum);
        }

        let (volume_name, root_offset) =
            parse_cstr_padded(data, 16, full_size).ok_or(RomdiskError::InvalidHeader)?;

        Ok(Self {
            data: &data[..full_size],
            full_size,
            volume_name,
            root_offset,
        })
    }

    /// Returns the filesystem volume name from the superblock.
    #[inline(always)]
    pub const fn volume_name(&self) -> &'a str {
        self.volume_name
    }

    /// Returns the declared filesystem byte size from the superblock.
    #[inline(always)]
    pub const fn full_size(&self) -> usize {
        self.full_size
    }

    /// Iterates over entries in the root directory (skipping `.` and `..`).
    pub fn root_entries(&self) -> RomDirIter<'a> {
        RomDirIter {
            disk: *self,
            offset: self.root_offset,
        }
    }

    fn parse_entry_at(&self, offset: usize) -> Option<RomEntry<'a>> {
        if offset == 0 || (offset & 0x0F) != 0 || offset + 16 > self.full_size {
            return None;
        }
        let next_and_mode = be32(self.data, offset);
        let spec_info = be32(self.data, offset + 4);
        let size = be32(self.data, offset + 8) as usize;
        let (name, data_offset) = parse_cstr_padded(self.data, offset + 16, self.full_size)?;

        let file_type = RomFileType::from_mode(next_and_mode);
        let executable = (next_and_mode & 0x08) != 0;
        let next_offset = (next_and_mode & !0x0F) as usize;

        if matches!(file_type, RomFileType::RegularFile | RomFileType::SymLink)
            && data_offset.checked_add(size)? > self.full_size
        {
            return None;
        }

        Some(RomEntry {
            disk: *self,
            name,
            file_type,
            executable,
            spec_info,
            size,
            data_offset,
            next_offset,
        })
    }

    fn resolve_hard_link(&self, mut entry: RomEntry<'a>) -> Option<RomEntry<'a>> {
        for _ in 0..MAX_SYMLINK_HOPS {
            if entry.file_type != RomFileType::HardLink {
                return Some(entry);
            }
            entry = self.parse_entry_at(entry.spec_info as usize)?;
        }
        None
    }

    /// Looks up a file or directory by `/`‑separated relative or absolute path.
    pub fn find(&self, path: &str) -> Option<RomEntry<'a>> {
        let mut iter = self.root_entries();
        let mut found: Option<RomEntry<'a>> = None;

        for part in path.split('/').filter(|s| !s.is_empty()) {
            if part == "." {
                continue;
            }
            let entry = iter.find(|e| e.name == part)?;
            let resolved = self.resolve_hard_link(entry)?;
            found = Some(resolved);
            iter = resolved.entries();
        }

        found
    }

    /// Reads the byte slice of a regular file at `path` directly from the mounted image.
    pub fn read_file(&self, path: &str) -> Result<&'a [u8], RomdiskError> {
        let entry = self.find(path).ok_or(RomdiskError::NotFound)?;
        if entry.file_type != RomFileType::RegularFile {
            return Err(RomdiskError::NotAFile);
        }
        Ok(entry.data())
    }
}

/// Parsed `-rom1fs-` directory entry borrowing from the mounted image.
#[derive(Copy, Clone, Debug)]
pub struct RomEntry<'a> {
    disk: Romdisk<'a>,
    name: &'a str,
    file_type: RomFileType,
    executable: bool,
    spec_info: u32,
    size: usize,
    data_offset: usize,
    next_offset: usize,
}

impl<'a> RomEntry<'a> {
    #[inline(always)]
    pub const fn name(&self) -> &'a str {
        self.name
    }

    #[inline(always)]
    pub const fn file_type(&self) -> RomFileType {
        self.file_type
    }

    #[inline(always)]
    pub const fn is_executable(&self) -> bool {
        self.executable
    }

    #[inline(always)]
    pub const fn is_dir(&self) -> bool {
        matches!(self.file_type, RomFileType::Directory)
    }

    #[inline(always)]
    pub const fn is_file(&self) -> bool {
        matches!(self.file_type, RomFileType::RegularFile)
    }

    #[inline(always)]
    pub const fn size(&self) -> usize {
        self.size
    }

    #[inline(always)]
    pub const fn spec_info(&self) -> u32 {
        self.spec_info
    }

    /// Returns the raw payload slice for regular files and symlinks (empty for directories).
    pub fn data(&self) -> &'a [u8] {
        match self.file_type {
            RomFileType::RegularFile | RomFileType::SymLink => {
                &self.disk.data[self.data_offset..self.data_offset + self.size]
            }
            _ => &[],
        }
    }

    /// Returns an iterator over child entries if this entry is a directory.
    pub fn entries(&self) -> RomDirIter<'a> {
        let start = if self.file_type == RomFileType::Directory {
            self.spec_info as usize
        } else {
            0
        };
        RomDirIter {
            disk: self.disk,
            offset: start,
        }
    }
}

/// Iterator over entries within a single `-rom1fs-` directory (skipping `.` and `..`).
#[derive(Copy, Clone, Debug)]
pub struct RomDirIter<'a> {
    disk: Romdisk<'a>,
    offset: usize,
}

impl<'a> Iterator for RomDirIter<'a> {
    type Item = RomEntry<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.offset != 0 && self.offset < self.disk.full_size {
            let entry = self.disk.parse_entry_at(self.offset)?;
            self.offset = entry.next_offset;
            if entry.name == "." || entry.name == ".." {
                continue;
            }
            return Some(entry);
        }
        self.offset = 0;
        None
    }
}

enum BuilderNodeKind {
    File(Vec<u8>),
    Dir(Vec<BuilderNode>),
}

struct BuilderNode {
    name: String,
    kind: BuilderNodeKind,
}

/// Builds 16-byte-aligned big-endian `-rom1fs-` images in memory (`alloc::vec::Vec`).
pub struct RomdiskBuilder {
    volume_name: String,
    root: Vec<BuilderNode>,
}

impl RomdiskBuilder {
    /// Creates a new builder with the specified superblock volume name.
    pub fn new(volume_name: &str) -> Self {
        Self {
            volume_name: String::from(volume_name),
            root: Vec::new(),
        }
    }

    fn split_path(path: &str) -> Result<Vec<&str>, RomdiskError> {
        let mut parts = Vec::new();
        for seg in path.split('/') {
            if seg.is_empty() {
                continue;
            }
            if seg == "." || seg == ".." || seg.contains('\0') {
                return Err(RomdiskError::InvalidPath);
            }
            parts.push(seg);
        }
        if parts.is_empty() {
            return Err(RomdiskError::InvalidPath);
        }
        Ok(parts)
    }

    fn ensure_dir<'b>(
        list: &'b mut Vec<BuilderNode>,
        name: &str,
    ) -> Result<&'b mut Vec<BuilderNode>, RomdiskError> {
        if let Some(pos) = list.iter().position(|n| n.name == name) {
            return match &mut list[pos].kind {
                BuilderNodeKind::Dir(children) => Ok(children),
                BuilderNodeKind::File(_) => Err(RomdiskError::InvalidPath),
            };
        }
        list.push(BuilderNode {
            name: String::from(name),
            kind: BuilderNodeKind::Dir(Vec::new()),
        });
        match &mut list.last_mut().unwrap().kind {
            BuilderNodeKind::Dir(children) => Ok(children),
            BuilderNodeKind::File(_) => Err(RomdiskError::InvalidPath),
        }
    }

    /// Creates a directory (and any missing parent directories) at `path`.
    pub fn add_dir(&mut self, path: &str) -> Result<(), RomdiskError> {
        let parts = Self::split_path(path)?;
        let mut cur = &mut self.root;
        for seg in parts {
            cur = Self::ensure_dir(cur, seg)?;
        }
        Ok(())
    }

    /// Adds or replaces a regular file at `path` (creating missing parent directories).
    pub fn add_file(&mut self, path: &str, data: &[u8]) -> Result<(), RomdiskError> {
        let parts = Self::split_path(path)?;
        let (file_name, dirs) = parts.split_last().ok_or(RomdiskError::InvalidPath)?;
        let mut cur = &mut self.root;
        for seg in dirs {
            cur = Self::ensure_dir(cur, seg)?;
        }
        if let Some(pos) = cur.iter().position(|n| n.name == *file_name) {
            match &mut cur[pos].kind {
                BuilderNodeKind::File(buf) => {
                    buf.clear();
                    buf.extend_from_slice(data);
                    return Ok(());
                }
                BuilderNodeKind::Dir(_) => return Err(RomdiskError::InvalidPath),
            }
        }
        cur.push(BuilderNode {
            name: String::from(*file_name),
            kind: BuilderNodeKind::File(data.to_vec()),
        });
        Ok(())
    }

    fn emit_list(buf: &mut Vec<u8>, nodes: &[BuilderNode]) -> u32 {
        if nodes.is_empty() {
            return 0;
        }
        let first_off = buf.len() as u32;
        for (i, node) in nodes.iter().enumerate() {
            let hdr_off = buf.len();
            let name_bytes = node.name.as_bytes();
            let name_padded = align16(name_bytes.len() + 1);
            let hdr_len = 16 + name_padded;
            buf.resize(hdr_off + hdr_len, 0);
            buf[hdr_off + 16..hdr_off + 16 + name_bytes.len()].copy_from_slice(name_bytes);

            let (file_type, spec_info, size) = match &node.kind {
                BuilderNodeKind::File(data) => {
                    let data_off = buf.len();
                    let padded_data = align16(data.len());
                    buf.resize(data_off + padded_data, 0);
                    buf[data_off..data_off + data.len()].copy_from_slice(data);
                    (RomFileType::RegularFile as u32, 0u32, data.len() as u32)
                }
                BuilderNodeKind::Dir(children) => {
                    let child_off = Self::emit_list(buf, children);
                    (RomFileType::Directory as u32, child_off, 0u32)
                }
            };

            let next_off = if i + 1 < nodes.len() {
                buf.len() as u32
            } else {
                0u32
            };
            let next_and_mode = (next_off & !0x0F) | (file_type & 0x07);
            buf[hdr_off..hdr_off + 4].copy_from_slice(&next_and_mode.to_be_bytes());
            buf[hdr_off + 4..hdr_off + 8].copy_from_slice(&spec_info.to_be_bytes());
            buf[hdr_off + 8..hdr_off + 12].copy_from_slice(&size.to_be_bytes());
            buf[hdr_off + 12..hdr_off + 16].copy_from_slice(&0u32.to_be_bytes());
            let hdr_csum = compute_checksum(&buf[hdr_off..hdr_off + hdr_len]);
            buf[hdr_off + 12..hdr_off + 16].copy_from_slice(&hdr_csum.to_be_bytes());
        }
        first_off
    }

    /// Consumes the builder and returns a complete 16-byte-aligned `-rom1fs-` image
    /// with valid per-header and superblock big-endian checksums.
    pub fn build(self) -> Vec<u8> {
        let vol_bytes = self.volume_name.as_bytes();
        let vol_len = vol_bytes.iter().position(|&b| b == 0).unwrap_or(vol_bytes.len());
        let vol_padded = align16(vol_len + 1);

        let mut buf = Vec::with_capacity(16 + vol_padded);
        buf.resize(16 + vol_padded, 0);
        buf[0..8].copy_from_slice(ROMFS_MAGIC);
        buf[16..16 + vol_len].copy_from_slice(&vol_bytes[..vol_len]);

        let _ = Self::emit_list(&mut buf, &self.root);

        let full_size = buf.len() as u32;
        buf[8..12].copy_from_slice(&full_size.to_be_bytes());
        buf[12..16].copy_from_slice(&0u32.to_be_bytes());
        let super_len = buf.len().min(512) & !3;
        let super_csum = compute_checksum(&buf[..super_len]);
        buf[12..16].copy_from_slice(&super_csum.to_be_bytes());
        buf
    }
}
