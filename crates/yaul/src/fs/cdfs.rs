//! Minimal ISO9660 (CDFS) read-only parser backed by `yaul::cd`.

use crate::cd::{self, CdError, SECTOR_SIZE};
use alloc::vec;
use alloc::vec::Vec;

const ISO_VD_PRIMARY: u8 = 1;
const ISO_STANDARD_ID: &[u8; 5] = b"CD001";
const DIRENT_FLAG_DIRECTORY: u8 = 0x02;
const PVD_LBA: u32 = 16;

/// Parsed ISO9660 directory entry (file or subdirectory).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FileEntry {
    pub is_dir: bool,
    pub name: [u8; 32],
    pub name_len: u8,
    pub starting_fad: u32,
    pub size: u32,
    pub sector_count: u32,
}

impl FileEntry {
    pub fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }
}

#[inline(always)]
fn be16(buf: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

#[inline(always)]
fn be32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline(always)]
fn sectors_for_len(len: u32) -> u32 {
    if len == 0 {
        0
    } else {
        (len + (SECTOR_SIZE as u32) - 1) / (SECTOR_SIZE as u32)
    }
}

fn eq_ignore_ascii_case(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .all(|(x, y)| x.to_ascii_uppercase() == y.to_ascii_uppercase())
}

fn read_pvd_root_lba() -> Result<u32, CdError> {
    let mut sector = [0u8; SECTOR_SIZE];
    cd::read_sector(cd::lba_to_fad(PVD_LBA), &mut sector)?;

    if sector[0] != ISO_VD_PRIMARY || &sector[1..6] != ISO_STANDARD_ID {
        return Err(CdError::InvalidIso);
    }
    // ISO 7.2.3 logical block size (big-endian half at bytes 130..132).
    if be16(&sector, 130) != (SECTOR_SIZE as u16) {
        return Err(CdError::InvalidIso);
    }

    // Root directory record starts at byte 156; ISO 7.3.3 extent LBA BE half is at +6..+10.
    Ok(be32(&sector, 156 + 6))
}

fn parse_entry(record: &[u8]) -> Option<FileEntry> {
    if record.len() < 34 {
        return None;
    }
    let id_len = record[32] as usize;
    if 33 + id_len > record.len() {
        return None;
    }
    let id = &record[33..33 + id_len];
    if id_len == 0 || id[0] == 0x00 || id[0] == 0x01 {
        return None;
    }

    let is_dir = (record[25] & DIRENT_FLAG_DIRECTORY) != 0;
    let extent_lba = be32(record, 6);
    let size = be32(record, 14);
    let sector_count = sectors_for_len(size);

    let mut clean_len = id_len;
    if !is_dir && clean_len >= 2 && id[clean_len - 2] == b';' {
        clean_len -= 2;
        if clean_len > 0 && id[clean_len - 1] == b'.' {
            clean_len -= 1;
        }
    }
    let copy_len = clean_len.min(31);
    let mut name = [0u8; 32];
    name[..copy_len].copy_from_slice(&id[..copy_len]);

    Some(FileEntry {
        is_dir,
        name,
        name_len: copy_len as u8,
        starting_fad: cd::lba_to_fad(extent_lba),
        size,
        sector_count,
    })
}

fn walk_dir_lba(mut lba: u32) -> Result<Vec<FileEntry>, CdError> {
    let mut sector = [0u8; SECTOR_SIZE];
    let mut entries = Vec::new();
    let mut remaining_sectors: Option<u32> = None;

    loop {
        cd::read_sector(cd::lba_to_fad(lba), &mut sector)?;

        let mut offset = 0usize;
        while offset < SECTOR_SIZE {
            let rec_len = sector[offset] as usize;
            if rec_len == 0 || offset + rec_len > SECTOR_SIZE {
                break;
            }
            let record = &sector[offset..offset + rec_len];
            if offset == 0 && remaining_sectors.is_none() && rec_len >= 34 && record[33] == 0x00 {
                let dir_len = be32(record, 14);
                remaining_sectors = Some(sectors_for_len(dir_len).max(1));
            }
            if let Some(entry) = parse_entry(record) {
                entries.push(entry);
            }
            offset += rec_len;
        }

        let left = remaining_sectors.unwrap_or(1).saturating_sub(1);
        remaining_sectors = Some(left);
        if left == 0 {
            break;
        }
        lba += 1;
    }

    Ok(entries)
}

/// Lists all entries in the ISO9660 root directory.
pub fn list_root() -> Result<Vec<FileEntry>, CdError> {
    let root_lba = read_pvd_root_lba()?;
    walk_dir_lba(root_lba)
}

/// Lists all entries inside a subdirectory entry.
pub fn list_dir(dir: &FileEntry) -> Result<Vec<FileEntry>, CdError> {
    if !dir.is_dir {
        return Err(CdError::InvalidArgument);
    }
    walk_dir_lba(cd::fad_to_lba(dir.starting_fad))
}

/// Finds a file or directory by name (ASCII case-insensitive) in the root directory.
pub fn find(name: &str) -> Result<FileEntry, CdError> {
    let entries = list_root()?;
    entries
        .into_iter()
        .find(|e| eq_ignore_ascii_case(e.name_str(), name))
        .ok_or(CdError::NotFound)
}

/// Finds a file or directory by slash-separated path (ASCII case-insensitive).
pub fn find_path(path: &str) -> Result<FileEntry, CdError> {
    let mut entries = list_root()?;
    let mut current: Option<FileEntry> = None;

    for seg in path.split(|c| c == '/' || c == '\\').filter(|s| !s.is_empty()) {
        if let Some(dir) = current {
            if !dir.is_dir {
                return Err(CdError::NotFound);
            }
            entries = list_dir(&dir)?;
        }
        let found = entries
            .iter()
            .copied()
            .find(|e| eq_ignore_ascii_case(e.name_str(), seg))
            .ok_or(CdError::NotFound)?;
        current = Some(found);
    }

    current.ok_or(CdError::InvalidArgument)
}

/// Reads the full contents of a directory entry (must be a regular file).
pub fn read_entry(entry: &FileEntry) -> Result<Vec<u8>, CdError> {
    if entry.is_dir {
        return Err(CdError::InvalidArgument);
    }
    if entry.size == 0 {
        return Ok(Vec::new());
    }
    let aligned_len = (entry.sector_count as usize) * SECTOR_SIZE;
    let mut buf = vec![0u8; aligned_len];
    cd::read_sectors(entry.starting_fad, &mut buf)?;
    buf.truncate(entry.size as usize);
    Ok(buf)
}

/// Looks up `name` in the ISO9660 root directory and reads its contents into a `Vec<u8>`.
pub fn read_file(name: &str) -> Result<Vec<u8>, CdError> {
    let entry = find(name)?;
    read_entry(&entry)
}

/// Cached ISO9660 root directory listing to avoid re-reading PVD/root sectors on every lookup.
pub struct DirCache {
    entries: Vec<FileEntry>,
}

impl DirCache {
    /// Reads the ISO9660 root directory into memory.
    pub fn load_root() -> Result<Self, CdError> {
        Ok(Self {
            entries: list_root()?,
        })
    }

    /// Finds a cached entry by ASCII case-insensitive name.
    pub fn find(&self, name: &str) -> Option<FileEntry> {
        self.entries
            .iter()
            .copied()
            .find(|e| eq_ignore_ascii_case(e.name_str(), name))
    }

    /// Returns all cached directory entries.
    #[inline]
    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }
}

/// Streams an arbitrary byte slice `[offset .. offset + dst.len()]` from a regular ISO9660 file
/// without heap allocation, reading full middle sectors directly into `dst`.
pub fn read_range(entry: &FileEntry, offset: u32, dst: &mut [u8]) -> Result<usize, CdError> {
    if entry.is_dir {
        return Err(CdError::InvalidArgument);
    }
    if dst.is_empty() || offset >= entry.size {
        return Ok(0);
    }

    let available = (entry.size - offset) as usize;
    let total = dst.len().min(available);
    let mut scratch = [0u8; SECTOR_SIZE];

    let mut cur_offset = offset;
    let mut written = 0usize;

    while written < total {
        let sector_idx = cur_offset / (SECTOR_SIZE as u32);
        let in_sector = (cur_offset % (SECTOR_SIZE as u32)) as usize;
        let rem = total - written;
        let fad = entry.starting_fad + sector_idx;

        if in_sector == 0 && rem >= SECTOR_SIZE {
            let full_bytes = (rem / SECTOR_SIZE) * SECTOR_SIZE;
            cd::read_sectors(fad, &mut dst[written..written + full_bytes])?;
            written += full_bytes;
            cur_offset += full_bytes as u32;
        } else {
            cd::read_sector(fad, &mut scratch)?;
            let take = rem.min(SECTOR_SIZE - in_sector);
            dst[written..written + take].copy_from_slice(&scratch[in_sector..in_sector + take]);
            written += take;
            cur_offset += take as u32;
        }
    }

    Ok(total)
}
