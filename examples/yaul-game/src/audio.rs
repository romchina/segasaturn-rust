//! CD-Block/WAV SFX + 3-channel M68EC000 chiptune BGM + SCSP Hall Reverb audio engine.

use yaul::cd::{self, CdError};
use yaul::fs::{cdfs, wav::{self, WavError}};
use yaul::scsp::m68k::{
    self, DRIVER_MAGIC, DspPreset, SoundDriver, Telemetry, VoiceConfig, WaveBank, Waveform,
};

const LASER_OFF: u32 = 0x01_0000;
const BOOM_OFF: u32 = 0x01_8000;
const PICKUP_OFF: u32 = 0x02_0000;
const TRI_OFF: u32 = 0x02_8000;
const SQR_OFF: u32 = 0x03_8000;
const SAW_OFF: u32 = 0x04_8000;

const DSP_PRESETS: [DspPreset; 4] = [
    DspPreset::HallReverb,
    DspPreset::StereoEcho,
    DspPreset::RoomSlapback,
    DspPreset::Off,
];

// Upbeat 16-step space-shooter chiptune progression (Am -> F -> G -> E).
const BASS_SEQ: [u8; 16] = [
    45, 45, 45, 52, 41, 41, 41, 48, 43, 43, 43, 50, 40, 40, 47, 52,
];
const ARP_SEQ: [u8; 16] = [
    69, 72, 76, 72, 65, 69, 72, 69, 67, 71, 74, 71, 64, 68, 71, 76,
];
const LEAD_SEQ: [u8; 16] = [
    76, 0, 79, 81, 76, 0, 72, 74, 74, 0, 79, 76, 71, 0, 74, 76,
];

const BGM_STEP_FRAMES: u32 = 10;

pub struct GameAudio {
    driver: Option<SoundDriver>,
    laser: Option<(WaveBank, u16)>,
    boom: Option<(WaveBank, u16)>,
    pickup: Option<(WaveBank, u16)>,
    tri_bank: WaveBank,
    sqr_bank: WaveBank,
    saw_bank: WaveBank,
    pub wav_count: u8,
    pub cd_diag: &'static str,
    pub pvd_head: u32,
    preset_idx: usize,
    bgm_step: usize,
    bgm_tick: u32,
}

fn load_wav_slot(name: &str, ram_offset: u32) -> (Option<(WaveBank, u16)>, &'static str) {
    let bytes = match cdfs::read_file(name) {
        Ok(b) => b,
        Err(e) => {
            let tag = match e {
                CdError::Busy => "R:BSY",
                CdError::Timeout => "R:TMO",
                CdError::Rejected(_) => "R:REJ",
                CdError::Wait(_) => "R:WAI",
                CdError::DriveStatus(_) => "R:DRV",
                CdError::InvalidArgument => "R:ARG",
                CdError::InvalidIso => "R:ISO",
                CdError::NotFound => "R:404",
            };
            return (None, tag);
        }
    };
    match wav::upload_to_scsp(&bytes, ram_offset) {
        Ok(loaded) => (Some((loaded.bank, loaded.pitch_word)), "OK"),
        Err(e) => {
            let tag = match e {
                WavError::InvalidHeader => "W:HDR",
                WavError::UnsupportedFormat => "W:FMT",
                WavError::Truncated => "W:TRN",
                WavError::TooLarge => "W:BIG",
            };
            (None, tag)
        }
    }
}

impl GameAudio {
    /// Initializes CD-Block, loads 3 `.WAV` SFX into Sound RAM, uploads synth waves,
    /// boots the M68EC000 driver, and enables SCSP Hardware Hall Reverb.
    pub fn init() -> Self {
        let (laser, boom, pickup, cd_diag, pvd_head) = match cd::init() {
            Err(e) => {
                let tag = match e {
                    CdError::Busy => "I:BSY",
                    CdError::Timeout => "I:TMO",
                    CdError::Rejected(_) => "I:REJ",
                    CdError::Wait(_) => "I:WAI",
                    CdError::DriveStatus(_) => "I:DRV",
                    CdError::InvalidArgument => "I:ARG",
                    CdError::InvalidIso => "I:ISO",
                    CdError::NotFound => "I:404",
                };
                (None, None, None, tag, 0u32)
            }
            Ok(()) => {
                let (l, lt) = load_wav_slot("LASER.WAV", LASER_OFF);
                let (b, bt) = load_wav_slot("BOOM.WAV", BOOM_OFF);
                let (p, pt) = load_wav_slot("PICKUP.WAV", PICKUP_OFF);
                let diag = if l.is_none() {
                    lt
                } else if b.is_none() {
                    bt
                } else if p.is_none() {
                    pt
                } else {
                    "OK"
                };
                let pvd_head = if l.is_none() || b.is_none() || p.is_none() {
                    let mut sec = [0u8; cd::SECTOR_SIZE];
                    if cd::read_sector(cd::lba_to_fad(16), &mut sec).is_ok() {
                        u32::from_be_bytes([sec[0], sec[1], sec[2], sec[3]])
                    } else {
                        0xDEAD_BEEF
                    }
                } else {
                    0
                };
                (l, b, p, diag, pvd_head)
            }
        };
        let wav_count = (laser.is_some() as u8) + (boom.is_some() as u8) + (pickup.is_some() as u8);

        let tri_bank = m68k::upload_waveform(TRI_OFF, Waveform::Triangle);
        let sqr_bank = m68k::upload_waveform(SQR_OFF, Waveform::Square);
        let saw_bank = m68k::upload_waveform(SAW_OFF, Waveform::Sawtooth);

        let mut driver = SoundDriver::boot().ok();
        if let Some(drv) = driver.as_mut() {
            let _ = drv.set_dsp_preset(DSP_PRESETS[0], 5);
        }

        Self {
            driver,
            laser,
            boom,
            pickup,
            tri_bank,
            sqr_bank,
            saw_bank,
            wav_count,
            cd_diag,
            pvd_head,
            preset_idx: 0,
            bgm_step: 0,
            bgm_tick: 0,
        }
    }

    pub fn play_laser(&mut self) {
        if let (Some(drv), Some((bank, pitch))) = (self.driver.as_mut(), self.laser) {
            let cfg = VoiceConfig::for_wave(bank, pitch)
                .with_pan(-4)
                .with_attenuation(0x28)
                .with_level(6)
                .with_envelope(31, 0, 0, 28)
                .with_looped(false)
                .with_dsp_send(0, 5);
            let _ = drv.play_voice(0, &cfg);
        }
    }

    pub fn play_boom(&mut self) {
        if let (Some(drv), Some((bank, pitch))) = (self.driver.as_mut(), self.boom) {
            let cfg = VoiceConfig::for_wave(bank, pitch)
                .with_pan(4)
                .with_attenuation(0x14)
                .with_level(7)
                .with_envelope(31, 0, 0, 24)
                .with_looped(false)
                .with_dsp_send(1, 7);
            let _ = drv.play_voice(1, &cfg);
        }
    }

    pub fn play_pickup(&mut self) {
        if let (Some(drv), Some((bank, pitch))) = (self.driver.as_mut(), self.pickup) {
            let cfg = VoiceConfig::for_wave(bank, pitch)
                .with_pan(0)
                .with_attenuation(0x18)
                .with_level(7)
                .with_envelope(31, 0, 0, 24)
                .with_looped(false)
                .with_dsp_send(0, 7);
            let _ = drv.play_voice(2, &cfg);
        }
    }

    pub fn tick_bgm(&mut self, active: bool) {
        if !active {
            return;
        }
        if self.bgm_tick % BGM_STEP_FRAMES == 0 {
            if let Some(drv) = self.driver.as_mut() {
                let s = self.bgm_step & 15;
                let bass = VoiceConfig::for_wave(self.tri_bank, m68k::note_pitch_128(BASS_SEQ[s]))
                    .with_pan(-5)
                    .with_attenuation(0x28)
                    .with_level(5)
                    .with_envelope(31, 10, 0, 24)
                    .with_looped(true)
                    .with_dsp_send(0, 3);
                let _ = drv.play_voice(3, &bass);

                let arp = VoiceConfig::for_wave(self.sqr_bank, m68k::note_pitch_128(ARP_SEQ[s]))
                    .with_pan(6)
                    .with_attenuation(0x38)
                    .with_level(5)
                    .with_envelope(31, 14, 0, 24)
                    .with_looped(true)
                    .with_dsp_send(1, 5);
                let _ = drv.play_voice(4, &arp);

                let lead_note = LEAD_SEQ[s];
                if lead_note > 0 {
                    let lead =
                        VoiceConfig::for_wave(self.saw_bank, m68k::note_pitch_128(lead_note))
                            .with_pan(0)
                            .with_attenuation(0x30)
                            .with_level(5)
                            .with_envelope(31, 8, 0, 24)
                            .with_looped(true)
                            .with_dsp_send(0, 6);
                    let _ = drv.play_voice(5, &lead);
                }
                self.bgm_step = (self.bgm_step + 1) & 15;
            }
        }
        self.bgm_tick = self.bgm_tick.wrapping_add(1);
    }

    pub fn cycle_dsp(&mut self) {
        self.preset_idx = (self.preset_idx + 1) & 3;
        if let Some(drv) = self.driver.as_mut() {
            let wet = if matches!(DSP_PRESETS[self.preset_idx], DspPreset::Off) {
                0
            } else {
                5
            };
            let _ = drv.set_dsp_preset(DSP_PRESETS[self.preset_idx], wet);
        }
    }

    pub fn dsp_name(&self) -> &'static str {
        match DSP_PRESETS[self.preset_idx] {
            DspPreset::HallReverb => "HALL",
            DspPreset::StereoEcho => "ECHO",
            DspPreset::RoomSlapback => "ROOM",
            DspPreset::Off => "OFF ",
        }
    }

    pub fn is_ok(&self) -> bool {
        self.driver
            .as_ref()
            .is_some_and(|d| d.telemetry().magic == DRIVER_MAGIC)
    }

    pub fn telemetry(&self) -> Option<Telemetry> {
        self.driver.as_ref().map(|d| d.telemetry())
    }
}
