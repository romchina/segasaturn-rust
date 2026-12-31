//! Fast native converter from 2048-byte/sector ISO9660 to ECMA-130 Yellow Book
//! MODE1/2352 BIN + CUE (bit-exact match with `docker/iso2bin2352.py`).

use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::ExitCode;

const SECTOR_USER_SIZE: usize = 2048;
const SECTOR_RAW_SIZE: usize = 2352;
const PREGAP_FRAMES: usize = 150;
const SYNC_PATTERN: [u8; 12] = [
    0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
];
const EDC_POLY_REFLECTED: u32 = 0xD801_8001;
const GF_POLY: usize = 0x11D;

struct Tables {
    edc_lut: [u32; 256],
    ecc_f: [u8; 256],
    ecc_b: [u8; 256],
}

impl Tables {
    fn build() -> Self {
        let mut edc_lut = [0u32; 256];
        for i in 0usize..256 {
            let mut c = i as u32;
            for _ in 0..8 {
                if (c & 1) != 0 {
                    c = (c >> 1) ^ EDC_POLY_REFLECTED;
                } else {
                    c >>= 1;
                }
            }
            edc_lut[i] = c;
        }

        let mut ecc_f = [0u8; 256];
        let mut ecc_b = [0u8; 256];
        for i in 0usize..256 {
            let j = if (i & 0x80) != 0 {
                ((i << 1) ^ GF_POLY) as u8
            } else {
                (i << 1) as u8
            };
            ecc_f[i] = j;
            ecc_b[(i as u8 ^ j) as usize] = i as u8;
        }

        Self {
            edc_lut,
            ecc_f,
            ecc_b,
        }
    }

    #[inline]
    fn compute_edc(&self, data: &[u8]) -> u32 {
        let mut crc = 0u32;
        for &b in data {
            crc = (crc >> 8) ^ self.edc_lut[((crc ^ b as u32) & 0xFF) as usize];
        }
        crc
    }

    #[inline]
    fn compute_ecc_block(
        &self,
        sector: &mut [u8; SECTOR_RAW_SIZE],
        src_offset: usize,
        dst_offset: usize,
        major_count: usize,
        minor_count: usize,
        major_mult: usize,
        minor_inc: usize,
    ) {
        let size = major_count * minor_count;
        for major in 0..major_count {
            let mut index = (major >> 1) * major_mult + (major & 1);
            let mut ecc_a = 0u8;
            let mut ecc_b = 0u8;
            for _ in 0..minor_count {
                let temp = sector[src_offset + index];
                index += minor_inc;
                if index >= size {
                    index -= size;
                }
                ecc_a = self.ecc_f[(ecc_a ^ temp) as usize];
                ecc_b ^= temp;
            }
            let p0 = self.ecc_b[(self.ecc_f[ecc_a as usize] ^ ecc_b) as usize];
            sector[dst_offset + major] = p0;
            sector[dst_offset + major + major_count] = p0 ^ ecc_b;
        }
    }

    fn encode_mode1_sector(
        &self,
        user_data: &[u8],
        sector_index: usize,
        out_buf: &mut [u8; SECTOR_RAW_SIZE],
    ) -> io::Result<()> {
        let fad = sector_index + PREGAP_FRAMES;
        let frames = fad % 75;
        let total_seconds = fad / 75;
        let seconds = total_seconds % 60;
        let minutes = total_seconds / 60;
        if minutes > 99 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("MSF minutes out of BCD range (0..99): {minutes}"),
            ));
        }

        out_buf[0..12].copy_from_slice(&SYNC_PATTERN);
        out_buf[12] = to_bcd(minutes);
        out_buf[13] = to_bcd(seconds);
        out_buf[14] = to_bcd(frames);
        out_buf[15] = 0x01;

        let len = user_data.len();
        out_buf[16..16 + len].copy_from_slice(user_data);
        if len < SECTOR_USER_SIZE {
            out_buf[16 + len..2064].fill(0);
        }

        let edc = self.compute_edc(&out_buf[..2064]);
        out_buf[2064..2068].copy_from_slice(&edc.to_le_bytes());
        out_buf[2068..2076].fill(0);

        self.compute_ecc_block(out_buf, 12, 2076, 86, 24, 2, 86);
        self.compute_ecc_block(out_buf, 12, 2248, 52, 43, 86, 88);
        Ok(())
    }
}

#[inline(always)]
fn to_bcd(val: usize) -> u8 {
    (((val / 10) << 4) | (val % 10)) as u8
}

fn read_chunk(reader: &mut impl Read, buf: &mut [u8; SECTOR_USER_SIZE]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < SECTOR_USER_SIZE {
        let n = reader.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn format_msf(sector_index: usize) -> String {
    let frames = sector_index % 75;
    let total_seconds = sector_index / 75;
    let seconds = total_seconds % 60;
    let minutes = total_seconds / 60;
    format!("{minutes:02}:{seconds:02}:{frames:02}")
}

fn read_audio_pcm(path: &Path) -> io::Result<Vec<u8>> {
    let data = std::fs::read(path)?;
    let is_wav = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wav"));
    if !is_wav {
        return Ok(data);
    }
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid RIFF WAVE header in {}", path.display()),
        ));
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    let mut pcm: Option<&[u8]> = None;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let start = pos + 8;
        let Some(end) = start.checked_add(size) else {
            break;
        };
        if end > data.len() {
            break;
        }
        if id == b"fmt " && size >= 16 {
            let afmt = u16::from_le_bytes([data[start], data[start + 1]]);
            let ch = u16::from_le_bytes([data[start + 2], data[start + 3]]);
            let rate = u32::from_le_bytes([
                data[start + 4],
                data[start + 5],
                data[start + 6],
                data[start + 7],
            ]);
            let bits = u16::from_le_bytes([data[start + 14], data[start + 15]]);
            fmt = Some((afmt, ch, rate, bits));
        } else if id == b"data" {
            pcm = Some(&data[start..end]);
        }
        pos = end + (size & 1);
    }
    let Some((afmt, ch, rate, bits)) = fmt else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Missing fmt chunk in {}", path.display()),
        ));
    };
    let Some(pcm_bytes) = pcm else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Missing data chunk in {}", path.display()),
        ));
    };
    if afmt != 1 || ch != 2 || rate != 44100 || bits != 16 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "WAV {} must be 44100Hz 16-bit stereo PCM (got fmt={afmt}, ch={ch}, rate={rate}, bits={bits})",
                path.display()
            ),
        ));
    }
    Ok(pcm_bytes.to_vec())
}

fn run(
    input_iso: &str,
    output_bin: &str,
    output_cue: &str,
    audio_tracks: &[String],
) -> io::Result<usize> {
    let tables = Tables::build();
    let mut fin = BufReader::with_capacity(1 << 20, File::open(input_iso)?);
    let mut fout = BufWriter::with_capacity(1 << 20, File::create(output_bin)?);

    let mut in_buf = [0u8; SECTOR_USER_SIZE];
    let mut out_buf = [0u8; SECTOR_RAW_SIZE];
    let zero_sector = [0u8; SECTOR_RAW_SIZE];
    let mut sector_count = 0usize;

    loop {
        let n = read_chunk(&mut fin, &mut in_buf)?;
        if n == 0 {
            break;
        }
        tables.encode_mode1_sector(&in_buf[..n], sector_count, &mut out_buf)?;
        fout.write_all(&out_buf)?;
        sector_count += 1;
    }

    let bin_basename = Path::new(output_bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(output_bin);
    let mut cue_text = format!(
        "FILE \"{bin_basename}\" BINARY\n  TRACK 01 MODE1/2352\n    INDEX 01 00:00:00\n"
    );

    let min_audio_sectors = 300usize;
    for (i, audio_path) in audio_tracks.iter().enumerate() {
        let track_num = i + 2;
        if track_num > 99 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "CD-DA track count exceeds Red Book maximum of 99",
            ));
        }
        let pcm = read_audio_pcm(Path::new(audio_path))?;
        let pregap_start = sector_count;
        for _ in 0..PREGAP_FRAMES {
            fout.write_all(&zero_sector)?;
        }
        sector_count += PREGAP_FRAMES;
        let track_start = sector_count;

        let n_sectors = ((pcm.len() + SECTOR_RAW_SIZE - 1) / SECTOR_RAW_SIZE).max(min_audio_sectors);
        fout.write_all(&pcm)?;
        let pad = n_sectors * SECTOR_RAW_SIZE - pcm.len();
        if pad > 0 {
            let mut rem = pad;
            while rem > 0 {
                let take = rem.min(zero_sector.len());
                fout.write_all(&zero_sector[..take])?;
                rem -= take;
            }
        }
        sector_count += n_sectors;

        cue_text.push_str(&format!(
            "  TRACK {track_num:02} AUDIO\n    INDEX 00 {}\n    INDEX 01 {}\n",
            format_msf(pregap_start),
            format_msf(track_start)
        ));
    }

    fout.flush()?;
    std::fs::write(output_cue, cue_text.as_bytes())?;
    Ok(sector_count)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!(
            "Usage: {} <input.iso> <output.bin> <output.cue> [--audio-dir <dir>] [track02.wav ...]",
            args[0]
        );
        return ExitCode::FAILURE;
    }
    let mut audio_tracks: Vec<String> = Vec::new();
    let mut i = 4usize;
    while i < args.len() {
        if args[i] == "--audio-dir" && i + 1 < args.len() {
            let dir = Path::new(&args[i + 1]);
            let mut found = Vec::new();
            if let Ok(rd) = std::fs::read_dir(dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if p.is_file() {
                        let ok = p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                            e.eq_ignore_ascii_case("wav")
                                || e.eq_ignore_ascii_case("raw")
                                || e.eq_ignore_ascii_case("pcm")
                        });
                        if ok {
                            found.push(p.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            found.sort();
            audio_tracks.extend(found);
            i += 2;
        } else {
            audio_tracks.push(args[i].clone());
            i += 1;
        }
    }
    match run(&args[1], &args[2], &args[3], &audio_tracks) {
        Ok(sectors) => {
            println!("Converted {sectors} sectors -> {}", args[2]);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Error: {e}");
            ExitCode::FAILURE
        }
    }
}
