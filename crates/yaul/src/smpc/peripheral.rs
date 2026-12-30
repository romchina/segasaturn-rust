//! Sega Saturn SMPC peripheral decoding (multitap, digital/analog pads, racing wheel,
//! mission stick, mouse, keyboard, and light gun).

use super::pad::PadButtons;

/// Maximum number of logical device slots per Saturn controller port (6-port multitap).
pub const MAX_DEVICES_PER_PORT: usize = 6;

/// VDP2 horizontal latch counter register offset (`HCNT`).
const VDP2_REG_HCNT: usize = 0x0008;

/// VDP2 vertical latch counter register offset (`VCNT`).
const VDP2_REG_VCNT: usize = 0x000A;

/// Saturn controller port topology decoded from the SMPC port status header byte.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PortTopology {
    Disconnected,
    Direct,
    Multitap(u8),
}

/// Saturn 3D Control Pad (analog mode, SMPC ID `0x16`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AnalogPad {
    pub buttons: PadButtons,
    pub axis_x: u8,
    pub axis_y: u8,
    pub trigger_r: u8,
    pub trigger_l: u8,
}

/// Saturn Racing Controller wheel (SMPC ID `0x13`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct RacingWheel {
    pub buttons: PadButtons,
    pub wheel: u8,
}

/// Saturn Mission Stick analog flight stick (SMPC ID `0x15`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MissionStick {
    pub buttons: PadButtons,
    pub axis_x: u8,
    pub axis_y: u8,
    pub throttle: u8,
}

/// Saturn Shuttle Mouse / Mouse state (SMPC ID `0xE3`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MouseState {
    pub buttons: u8,
    pub dx: i16,
    pub dy: i16,
    pub x_overflow: bool,
    pub y_overflow: bool,
}

impl MouseState {
    #[inline(always)]
    pub const fn left(self) -> bool {
        (self.buttons & 0x01) != 0
    }

    #[inline(always)]
    pub const fn right(self) -> bool {
        (self.buttons & 0x02) != 0
    }

    #[inline(always)]
    pub const fn middle(self) -> bool {
        (self.buttons & 0x04) != 0
    }

    #[inline(always)]
    pub const fn start(self) -> bool {
        (self.buttons & 0x08) != 0
    }
}

/// Saturn Keyboard state (SMPC ID `0x34`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct KeyboardState {
    pub buttons: PadButtons,
    pub flags: u8,
    pub scancode: u8,
}

impl KeyboardState {
    /// Returns `true` if the make (key-down) bit (`0x08`) is set.
    #[inline(always)]
    pub const fn is_pressed(self) -> bool {
        (self.flags & 0x08) != 0
    }

    /// Returns `true` if the break (key-up) bit (`0x01`) is set.
    #[inline(always)]
    pub const fn is_released(self) -> bool {
        (self.flags & 0x01) != 0
    }

    /// Translates common PS/2 Set 2 make scancodes reported by the Saturn keyboard to ASCII.
    pub const fn to_ascii(self) -> Option<char> {
        let shift = (self.flags & 0x40) != 0;
        match self.scancode {
            0x1C => Some(if shift { 'A' } else { 'a' }),
            0x32 => Some(if shift { 'B' } else { 'b' }),
            0x21 => Some(if shift { 'C' } else { 'c' }),
            0x23 => Some(if shift { 'D' } else { 'd' }),
            0x24 => Some(if shift { 'E' } else { 'e' }),
            0x2B => Some(if shift { 'F' } else { 'f' }),
            0x34 => Some(if shift { 'G' } else { 'g' }),
            0x33 => Some(if shift { 'H' } else { 'h' }),
            0x43 => Some(if shift { 'I' } else { 'i' }),
            0x3B => Some(if shift { 'J' } else { 'j' }),
            0x42 => Some(if shift { 'K' } else { 'k' }),
            0x4B => Some(if shift { 'L' } else { 'l' }),
            0x3A => Some(if shift { 'M' } else { 'm' }),
            0x31 => Some(if shift { 'N' } else { 'n' }),
            0x44 => Some(if shift { 'O' } else { 'o' }),
            0x4D => Some(if shift { 'P' } else { 'p' }),
            0x15 => Some(if shift { 'Q' } else { 'q' }),
            0x2D => Some(if shift { 'R' } else { 'r' }),
            0x1B => Some(if shift { 'S' } else { 's' }),
            0x2C => Some(if shift { 'T' } else { 't' }),
            0x3C => Some(if shift { 'U' } else { 'u' }),
            0x2A => Some(if shift { 'V' } else { 'v' }),
            0x1D => Some(if shift { 'W' } else { 'w' }),
            0x22 => Some(if shift { 'X' } else { 'x' }),
            0x35 => Some(if shift { 'Y' } else { 'y' }),
            0x1A => Some(if shift { 'Z' } else { 'z' }),
            0x45 => Some(if shift { ')' } else { '0' }),
            0x16 => Some(if shift { '!' } else { '1' }),
            0x1E => Some(if shift { '@' } else { '2' }),
            0x26 => Some(if shift { '#' } else { '3' }),
            0x25 => Some(if shift { '$' } else { '4' }),
            0x2E => Some(if shift { '%' } else { '5' }),
            0x36 => Some(if shift { '^' } else { '6' }),
            0x3D => Some(if shift { '&' } else { '7' }),
            0x3E => Some(if shift { '*' } else { '8' }),
            0x46 => Some(if shift { '(' } else { '9' }),
            0x29 => Some(' '),
            0x5A => Some('\n'),
            0x66 => Some('\x08'),
            0x0D => Some('\t'),
            0x76 => Some('\x1B'),
            0x4E => Some(if shift { '_' } else { '-' }),
            0x55 => Some(if shift { '+' } else { '=' }),
            0x54 => Some(if shift { '{' } else { '[' }),
            0x5B => Some(if shift { '}' } else { ']' }),
            0x5D => Some(if shift { '|' } else { '\\' }),
            0x4C => Some(if shift { ':' } else { ';' }),
            0x52 => Some(if shift { '"' } else { '\'' }),
            0x41 => Some(if shift { '<' } else { ',' }),
            0x49 => Some(if shift { '>' } else { '.' }),
            0x4A => Some(if shift { '?' } else { '/' }),
            0x0E => Some(if shift { '~' } else { '`' }),
            _ => None,
        }
    }
}

/// Saturn Light Gun / Virtua Gun / Stunner state (SMPC ID `0x25` + VDP2 `HCNT`/`VCNT`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct LightGunState {
    pub buttons: u8,
    pub trigger: bool,
    pub start: bool,
    pub offscreen: bool,
    pub hcnt: u16,
    pub vcnt: u16,
}

impl LightGunState {
    /// Updates `hcnt` and `vcnt` from VDP2 external-latch registers (`0x0008` / `0x000A`).
    pub fn latch_from_vdp2(&mut self) {
        self.hcnt = crate::vdp2::read_reg(VDP2_REG_HCNT) & 0x03FF;
        self.vcnt = crate::vdp2::read_reg(VDP2_REG_VCNT) & 0x03FF;
    }

    /// Converts latched `HCNT` into normal-resolution horizontal pixel coordinates (`HCNT >> 1`).
    #[inline(always)]
    pub const fn pixel_x(self) -> u16 {
        self.hcnt >> 1
    }

    /// Returns the latched scanline coordinate (`VCNT`).
    #[inline(always)]
    pub const fn pixel_y(self) -> u16 {
        self.vcnt
    }
}

/// Decoded state for a single logical device connected directly or via multitap.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Peripheral {
    None,
    Digital(PadButtons),
    Analog(AnalogPad),
    Racing(RacingWheel),
    Mission(MissionStick),
    Mouse(MouseState),
    Keyboard(KeyboardState),
    LightGun(LightGunState),
    Unknown { id: u8, size: u8, data: [u8; 6] },
}

/// Full decoded topology and device array for one Saturn controller port.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PortInfo {
    pub topology: PortTopology,
    pub count: usize,
    pub devices: [Peripheral; MAX_DEVICES_PER_PORT],
}

impl PortInfo {
    pub const EMPTY: Self = Self {
        topology: PortTopology::Disconnected,
        count: 0,
        devices: [Peripheral::None; MAX_DEVICES_PER_PORT],
    };
}

#[inline(always)]
fn decode_buttons(b0: u8, b1: u8) -> PadButtons {
    let raw = (((b0 ^ 0xFF) as u16) << 8) | ((b1 ^ 0xFF) as u16);
    PadButtons(raw)
}

fn decode_device(id_byte: u8, payload: &[u8]) -> Peripheral {
    let size = (id_byte & 0x0F) as usize;
    match id_byte {
        0x02 if payload.len() >= 2 => Peripheral::Digital(decode_buttons(payload[0], payload[1])),
        0x16 if payload.len() >= 6 => Peripheral::Analog(AnalogPad {
            buttons: decode_buttons(payload[0], payload[1]),
            axis_x: payload[2],
            axis_y: payload[3],
            trigger_r: payload[4],
            trigger_l: payload[5],
        }),
        0x13 if payload.len() >= 3 => Peripheral::Racing(RacingWheel {
            buttons: decode_buttons(payload[0], payload[1]),
            wheel: payload[2],
        }),
        0x15 if payload.len() >= 5 => Peripheral::Mission(MissionStick {
            buttons: decode_buttons(payload[0], payload[1]),
            axis_x: payload[2],
            axis_y: payload[3],
            throttle: payload[4],
        }),
        0xE3 if payload.len() >= 3 => {
            let b0 = payload[0];
            let dx_raw = payload[1] as i16;
            let dy_raw = payload[2] as i16;
            let dx = if (b0 & 0x10) != 0 {
                dx_raw - 256
            } else {
                dx_raw
            };
            let dy = if (b0 & 0x20) != 0 {
                dy_raw - 256
            } else {
                dy_raw
            };
            Peripheral::Mouse(MouseState {
                buttons: b0 & 0x0F,
                dx,
                dy,
                x_overflow: (b0 & 0x40) != 0,
                y_overflow: (b0 & 0x80) != 0,
            })
        }
        0x34 if payload.len() >= 4 => Peripheral::Keyboard(KeyboardState {
            buttons: decode_buttons(payload[0], payload[1]),
            flags: payload[2],
            scancode: payload[3],
        }),
        0x25 if payload.len() >= 5 => {
            let b0 = payload[0];
            let active_low = b0 ^ 0xFF;
            let hcnt = u16::from_be_bytes([payload[1], payload[2]]) & 0x03FF;
            let vcnt = u16::from_be_bytes([payload[3], payload[4]]) & 0x03FF;
            Peripheral::LightGun(LightGunState {
                buttons: active_low,
                trigger: (active_low & 0x01) != 0,
                start: (active_low & 0x02) != 0,
                offscreen: (active_low & 0x04) != 0,
                hcnt,
                vcnt,
            })
        }
        _ => {
            let mut data = [0u8; 6];
            let n = payload.len().min(6);
            data[..n].copy_from_slice(&payload[..n]);
            Peripheral::Unknown {
                id: id_byte,
                size: size as u8,
                data,
            }
        }
    }
}

/// Pure decoder parsing a single Saturn controller port (direct or multitap) from SMPC
/// `INTBACK` peripheral bytes. Returns `(PortInfo, bytes_consumed)`.
///
/// Header conventions handled:
/// - `0xF0` (or `hdr & 0x0F == 0`): disconnected (`1` byte consumed).
/// - `0xF1` or `0x01`: direct single peripheral.
/// - `(hdr >> 4) != 0x0F`: multitap carrying `hdr & 0x0F` device slots (e.g. `0x16`).
pub fn decode_port_info(bytes: &[u8]) -> (PortInfo, usize) {
    if bytes.is_empty() {
        return (PortInfo::EMPTY, 0);
    }

    let hdr = bytes[0];
    let top = (hdr >> 4) & 0x0F;
    let num_ports = (hdr & 0x0F) as usize;

    if (top == 0x0F && num_ports == 0) || num_ports == 0 {
        return (PortInfo::EMPTY, 1);
    }

    let topology = if hdr == 0x01 || (top == 0x0F && num_ports == 1) {
        PortTopology::Direct
    } else {
        PortTopology::Multitap(num_ports as u8)
    };

    let slot_count = num_ports.min(MAX_DEVICES_PER_PORT);
    let mut info = PortInfo {
        topology,
        count: slot_count,
        devices: [Peripheral::None; MAX_DEVICES_PER_PORT],
    };

    let mut pos = 1usize;
    for slot in 0..num_ports {
        if pos >= bytes.len() {
            break;
        }
        let id_byte = bytes[pos];
        let p_type = (id_byte >> 4) & 0x0F;
        let size = (id_byte & 0x0F) as usize;

        if p_type == 0x0F || size == 0 {
            pos += 1;
            continue;
        }
        if pos + 1 + size > bytes.len() {
            pos = bytes.len();
            break;
        }

        let payload = &bytes[pos + 1..pos + 1 + size];
        if slot < MAX_DEVICES_PER_PORT {
            info.devices[slot] = decode_device(id_byte, payload);
        }
        pos += 1 + size;
    }

    (info, pos)
}
