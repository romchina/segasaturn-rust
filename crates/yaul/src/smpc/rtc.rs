//! Sega Saturn Real-Time Clock (RTC) decoded from SMPC `INTBACK` OREGs.

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RtcTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub weekday: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[inline(always)]
const fn bcd_to_bin(bcd: u8) -> u8 {
    ((bcd >> 4) * 10) + (bcd & 0x0F)
}

impl RtcTime {
    pub const ZERO: Self = Self {
        year: 0,
        month: 0,
        day: 0,
        weekday: 0,
        hour: 0,
        minute: 0,
        second: 0,
    };

    pub(crate) fn from_oreg(oreg: &[u8]) -> Self {
        if oreg.len() < 8 {
            return Self::ZERO;
        }
        Self {
            year: (bcd_to_bin(oreg[1]) as u16) * 100 + (bcd_to_bin(oreg[2]) as u16),
            weekday: oreg[3] >> 4,
            month: oreg[3] & 0x0F,
            day: bcd_to_bin(oreg[4]),
            hour: bcd_to_bin(oreg[5]),
            minute: bcd_to_bin(oreg[6]),
            second: bcd_to_bin(oreg[7]),
        }
    }
}
