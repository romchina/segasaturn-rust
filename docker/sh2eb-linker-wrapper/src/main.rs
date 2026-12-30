// Linker wrapper for Sega Saturn (sh2eb-elf) with rustc_codegen_gcc.
// Because rustc's frontend uses "arch": "mips" as a big-endian 32-bit placeholder,
// rustc itself may emit stub/metadata/allocator-shim objects or archive members
// marked EM_MIPS (0x0008). Rewrite those ELF32 BE headers in-place to EM_SH (0x002A)
// and clear e_flags before invoking sh2eb-elf-gcc.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{exit, Command};

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS32: u8 = 1;
const ELFDATA2MSB: u8 = 2;
const E_MACHINE_OFFSET: usize = 0x12;
const E_FLAGS_OFFSET: usize = 0x24;
const EM_MIPS_BE: [u8; 2] = [0x00, 0x08];
const EM_SH_BE: [u8; 2] = [0x00, 0x2A];
const AR_MAGIC: &[u8; 8] = b"!<arch>\n";

fn patch_elf_slice(buf: &mut [u8]) -> bool {
    if buf.len() < 0x28 {
        return false;
    }
    if buf[0..4] != ELF_MAGIC || buf[4] != ELFCLASS32 || buf[5] != ELFDATA2MSB {
        return false;
    }
    if buf[E_MACHINE_OFFSET..E_MACHINE_OFFSET + 2] == EM_MIPS_BE {
        buf[E_MACHINE_OFFSET..E_MACHINE_OFFSET + 2].copy_from_slice(&EM_SH_BE);
        buf[E_FLAGS_OFFSET..E_FLAGS_OFFSET + 4].copy_from_slice(&[0, 0, 0, 0]);
        return true;
    }
    false
}

fn patch_object_file(path: &Path) {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut hdr = [0u8; 0x28];
    if file.read_exact(&mut hdr).is_err() {
        return;
    }
    if patch_elf_slice(&mut hdr) {
        let _ = file.seek(SeekFrom::Start(0));
        let _ = file.write_all(&hdr);
    }
}

fn patch_archive_file(path: &Path) {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || &magic != AR_MAGIC {
        return;
    }
    let total_len = match file.metadata() {
        Ok(m) => m.len(),
        Err(_) => return,
    };

    let mut pos: u64 = 8;
    while pos + 60 <= total_len {
        if file.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut ar_hdr = [0u8; 60];
        if file.read_exact(&mut ar_hdr).is_err() {
            break;
        }
        if &ar_hdr[58..60] != b"`\n" {
            break;
        }
        let size_str = match std::str::from_utf8(&ar_hdr[48..58]) {
            Ok(s) => s.trim(),
            Err(_) => break,
        };
        let member_size: u64 = match size_str.parse() {
            Ok(n) => n,
            Err(_) => break,
        };
        let data_pos = pos + 60;
        if member_size >= 0x28 && data_pos + 0x28 <= total_len {
            let mut elf_hdr = [0u8; 0x28];
            if file.read_exact(&mut elf_hdr).is_ok() && patch_elf_slice(&mut elf_hdr) {
                let _ = file.seek(SeekFrom::Start(data_pos));
                let _ = file.write_all(&elf_hdr);
            }
        }
        let padded = member_size + (member_size & 1);
        pos = match data_pos.checked_add(padded) {
            Some(next) => next,
            None => break,
        };
    }
}

fn maybe_patch_path(raw: &str) {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let path = Path::new(trimmed);
    if !path.is_file() {
        return;
    }
    if trimmed.ends_with(".o") {
        patch_object_file(path);
    } else if trimmed.ends_with(".a") || trimmed.ends_with(".rlib") {
        patch_archive_file(path);
    }
}

fn maybe_patch_response_file(path_str: &str) {
    let content = match fs::read_to_string(path_str) {
        Ok(c) => c,
        Err(_) => return,
    };
    for line in content.lines() {
        let entry = line.trim();
        if !entry.is_empty() {
            maybe_patch_path(entry);
        }
    }
}

fn main() {
    let mut cmd = Command::new("/opt/sh2eb-elf/bin/sh2eb-elf-gcc");

    for arg in env::args().skip(1) {
        if arg == "-Wl,-melf32btsmip" {
            continue;
        }
        if let Some(resp) = arg.strip_prefix('@') {
            maybe_patch_response_file(resp);
        } else {
            maybe_patch_path(&arg);
        }
        // GCC's SH-2 backend expects libgcc's register-preserving assembly libcalls
        // (___udivsi3, ___ashlsi3, ___ashrsi3, ___lshrsi3). Linking -lgcc before
        // libcompiler_builtins lets strong libgcc definitions beat weak Rust ones.
        if arg.contains("libcompiler_builtins") && arg.ends_with(".rlib") {
            cmd.arg("-lgcc");
        }
        cmd.arg(arg);
    }

    let status = cmd
        .status()
        .expect("Failed to execute /opt/sh2eb-elf/bin/sh2eb-elf-gcc");

    exit(status.code().unwrap_or(1));
}
