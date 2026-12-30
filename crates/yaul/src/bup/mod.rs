//! Saturn BIOS Backup RAM (`0x0600_0354` / `0x0600_0358`) wrapper.

use crate::smpc::{self, SmcCommand};
use alloc::boxed::Box;
use alloc::vec;
use core::ptr::read_volatile;

const BUP_VECTOR_ADDR: usize = 0x0600_0354;
const BUP_INIT_ADDR: usize = 0x0600_0358;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct DeviceConfig {
    /// `0` = disconnected, `1` = internal SRAM, `2` = external cartridge, `3` = serial.
    pub unit_id: u16,
    pub partition_count: u16,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct Stat {
    pub total_size: u32,
    pub total_blocks: u32,
    pub block_size: u32,
    pub free_size: u32,
    pub free_blocks: u32,
    pub data_num: u32,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct DirEntry {
    pub filename: [u8; 12],
    pub comment: [u8; 11],
    pub language: u8,
    pub date: u32,
    pub data_size: u32,
    pub block_size: u16,
}

impl Default for DirEntry {
    fn default() -> Self {
        Self {
            filename: [0; 12],
            comment: [0; 11],
            language: Language::English as u8,
            date: 0,
            data_size: 0,
            block_size: 0,
        }
    }
}

impl DirEntry {
    pub fn new(filename: &str, comment: &str, language: Language, data_size: u32) -> Self {
        let mut entry = Self {
            language: language as u8,
            data_size,
            ..Self::default()
        };
        copy_c_str(&mut entry.filename, filename);
        copy_c_str(&mut entry.comment, comment);
        entry
    }

    pub fn filename_str(&self) -> &str {
        c_bytes_to_str(&self.filename)
    }

    pub fn comment_str(&self) -> &str {
        c_bytes_to_str(&self.comment)
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct Date {
    /// Year minus 1980.
    pub year: u8,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub week: u8,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Device {
    Internal = 0,
    External = 1,
    Serial = 2,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Language {
    Japanese = 0,
    English = 1,
    French = 2,
    German = 3,
    Spanish = 4,
    Italian = 5,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WriteMode {
    Overwrite = 0,
    Protect = 1,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Status {
    Ok,
    Non,
    Unformat,
    WriteProtected,
    NotEnoughMemory,
    NotFound,
    Found,
    NoMatch,
    Broken,
    Unknown(i32),
}

impl Status {
    fn from_raw(code: i32) -> Self {
        match code {
            0 => Status::Ok,
            1 => Status::Non,
            2 => Status::Unformat,
            3 => Status::WriteProtected,
            4 => Status::NotEnoughMemory,
            5 => Status::NotFound,
            6 => Status::Found,
            7 => Status::NoMatch,
            8 => Status::Broken,
            other => Status::Unknown(other),
        }
    }
}

fn copy_c_str(dst: &mut [u8], src: &str) {
    dst.fill(0);
    let max_len = dst.len().saturating_sub(1);
    let n = src.len().min(max_len);
    dst[..n].copy_from_slice(&src.as_bytes()[..n]);
}

fn c_bytes_to_str(buf: &[u8]) -> &str {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("")
}

fn make_c_filename(name: &str) -> [u8; 12] {
    let mut out = [0u8; 12];
    copy_c_str(&mut out, name);
    out
}

fn with_reset_disabled<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    smpc::with_intback_paused(|| {
        let _ = smpc::smc_call(SmcCommand::ResetDisable);
        let result = f();
        let _ = smpc::smc_call(SmcCommand::ResetEnable);
        result
    })
}

/// Owned handle to the Saturn BIOS backup library and its 24 KiB heap workspace.
pub struct BackupRam {
    _lib: Box<[u32]>,
    _work: Box<[u32]>,
    stub_addr: usize,
    pub devices: [DeviceConfig; 3],
}

impl BackupRam {
    /// Initializes the BIOS backup library using heap-allocated `lib` (16 KiB) and
    /// `workarea` (8 KiB) buffers.
    pub fn init() -> Self {
        let mut lib = vec![0u32; 4096].into_boxed_slice();
        let mut work = vec![0u32; 2048].into_boxed_slice();
        let mut devices = [DeviceConfig::default(); 3];

        let stub_addr = with_reset_disabled(|| unsafe {
            let init_ptr = read_volatile(BUP_INIT_ADDR as *const usize);
            let init_fn: extern "C" fn(*mut u32, *mut u32, *mut DeviceConfig) =
                core::mem::transmute(init_ptr);
            init_fn(lib.as_mut_ptr(), work.as_mut_ptr(), devices.as_mut_ptr());
            read_volatile(BUP_VECTOR_ADDR as *const usize)
        });

        Self {
            _lib: lib,
            _work: work,
            stub_addr,
            devices,
        }
    }

    #[inline(always)]
    fn stub_fn(&self, byte_offset: usize) -> usize {
        unsafe { read_volatile((self.stub_addr + byte_offset) as *const usize) }
    }

    /// Returns `true` if the specified backup device is connected.
    #[inline]
    pub fn is_connected(&self, dev: Device) -> bool {
        self.devices[dev as usize].unit_id != 0
    }

    pub fn select_partition(&mut self, dev: Device, partition: u16) -> Status {
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, u16) -> i32 = core::mem::transmute(self.stub_fn(4));
            f(dev as u32, partition)
        });
        Status::from_raw(code)
    }

    pub fn format(&mut self, dev: Device) -> Status {
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32) -> i32 = core::mem::transmute(self.stub_fn(8));
            f(dev as u32)
        });
        Status::from_raw(code)
    }

    pub fn stat(&self, dev: Device, data_size: u32) -> (Status, Stat) {
        let mut st = Stat::default();
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, u32, *mut Stat) -> i32 = core::mem::transmute(self.stub_fn(12));
            f(dev as u32, data_size, &mut st)
        });
        (Status::from_raw(code), st)
    }

    pub fn write(
        &mut self,
        dev: Device,
        entry: &mut DirEntry,
        data: &[u8],
        mode: WriteMode,
    ) -> Status {
        entry.data_size = data.len() as u32;
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, *mut DirEntry, *const u8, u8) -> i32 =
                core::mem::transmute(self.stub_fn(16));
            f(dev as u32, entry, data.as_ptr(), mode as u8)
        });
        Status::from_raw(code)
    }

    pub fn read(&self, dev: Device, filename: &str, dst: &mut [u8]) -> Status {
        let cname = make_c_filename(filename);
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, *const u8, *mut u8) -> i32 =
                core::mem::transmute(self.stub_fn(20));
            f(dev as u32, cname.as_ptr(), dst.as_mut_ptr())
        });
        Status::from_raw(code)
    }

    pub fn delete(&mut self, dev: Device, filename: &str) -> Status {
        let cname = make_c_filename(filename);
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, *const u8) -> i32 = core::mem::transmute(self.stub_fn(24));
            f(dev as u32, cname.as_ptr())
        });
        Status::from_raw(code)
    }

    pub fn dir(&self, dev: Device, filename: &str, out: &mut [DirEntry]) -> i32 {
        let cname = make_c_filename(filename);
        with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, *const u8, u16, *mut DirEntry) -> i32 =
                core::mem::transmute(self.stub_fn(28));
            f(dev as u32, cname.as_ptr(), out.len() as u16, out.as_mut_ptr())
        })
    }

    pub fn verify(&self, dev: Device, filename: &str, data: &[u8]) -> Status {
        let cname = make_c_filename(filename);
        let code = with_reset_disabled(|| unsafe {
            let f: extern "C" fn(u32, *const u8, *const u8) -> i32 =
                core::mem::transmute(self.stub_fn(32));
            f(dev as u32, cname.as_ptr(), data.as_ptr())
        });
        Status::from_raw(code)
    }

    pub fn date_get(&self, encoded: u32) -> Date {
        let mut date = Date::default();
        unsafe {
            let f: extern "C" fn(u32, *mut Date) = core::mem::transmute(self.stub_fn(36));
            f(encoded, &mut date);
        }
        date
    }

    pub fn date_set(&self, date: &Date) -> u32 {
        unsafe {
            let f: extern "C" fn(*const Date) -> u32 = core::mem::transmute(self.stub_fn(40));
            f(date)
        }
    }
}
