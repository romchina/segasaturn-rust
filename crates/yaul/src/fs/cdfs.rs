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
/// using a single contiguous `disk_play` seek, transferring full middle sectors directly into `dst`.
pub fn read_range(entry: &FileEntry, offset: u32, dst: &mut [u8]) -> Result<usize, CdError> {
    if entry.is_dir {
        return Err(CdError::InvalidArgument);
    }
    if dst.is_empty() || offset >= entry.size {
        return Ok(0);
    }

    let available = (entry.size - offset) as usize;
    let total = dst.len().min(available);
    let first_sec = offset / (SECTOR_SIZE as u32);
    let first_in_sec = (offset % (SECTOR_SIZE as u32)) as usize;
    let last_sec = (offset + (total as u32) - 1) / (SECTOR_SIZE as u32);
    let num_sectors = last_sec - first_sec + 1;
    let start_fad = entry.starting_fad + first_sec;

    if first_in_sec == 0 && (total % SECTOR_SIZE) == 0 {
        cd::read_sectors(start_fad, &mut dst[..total])?;
        return Ok(total);
    }

    cd::sector_length_set(cd::SectorLength::Bytes2048)?;
    cd::selector_reset(0, 0)?;
    cd::cd_dev_connection_set(0)?;
    cd::disk_play(0, start_fad, num_sectors)?;

    let mut scratch = [0u8; SECTOR_SIZE];
    let mut written = 0usize;
    let mut first_pending = first_in_sec != 0;
    let wait_polls_max = 0x0040_0000u32;

    while written < total {
        let mut ready = 0u16;
        let mut polls = 0u32;
        while ready == 0 {
            ready = cd::sector_number_get(0);
            if ready == 0 {
                polls += 1;
                if polls >= wait_polls_max {
                    return Err(CdError::Timeout);
                }
            }
        }

        if first_pending {
            cd::transfer_data(0, 0, &mut scratch)?;
            let take = total.min(SECTOR_SIZE - first_in_sec);
            dst[..take].copy_from_slice(&scratch[first_in_sec..first_in_sec + take]);
            written += take;
            first_pending = false;
            continue;
        }

        let rem = total - written;
        if rem >= SECTOR_SIZE {
            let max_full = rem / SECTOR_SIZE;
            let secs = (ready as usize).min(max_full);
            let chunk = secs * SECTOR_SIZE;
            cd::transfer_data(0, 0, &mut dst[written..written + chunk])?;
            written += chunk;
        } else {
            cd::transfer_data(0, 0, &mut scratch)?;
            dst[written..written + rem].copy_from_slice(&scratch[..rem]);
            written += rem;
        }
    }

    Ok(total)
}
