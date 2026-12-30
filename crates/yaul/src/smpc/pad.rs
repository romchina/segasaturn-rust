//! Sega Saturn digital controller state with edge-detection helpers.

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PadButtons(pub u16);

impl PadButtons {
    pub const NONE: Self = Self(0);
    pub const RIGHT: Self = Self(1 << 15);
    pub const LEFT: Self = Self(1 << 14);
    pub const DOWN: Self = Self(1 << 13);
    pub const UP: Self = Self(1 << 12);
    pub const START: Self = Self(1 << 11);
    pub const A: Self = Self(1 << 10);
    pub const C: Self = Self(1 << 9);
    pub const B: Self = Self(1 << 8);
    pub const R: Self = Self(1 << 7);
    pub const X: Self = Self(1 << 6);
    pub const Y: Self = Self(1 << 5);
    pub const Z: Self = Self(1 << 4);
    pub const L: Self = Self(1 << 3);

    #[inline(always)]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DigitalPad {
    pub connected: bool,
    pub held: PadButtons,
    pub pressed: PadButtons,
    pub released: PadButtons,
}

impl DigitalPad {
    pub const EMPTY: Self = Self {
        connected: false,
        held: PadButtons::NONE,
        pressed: PadButtons::NONE,
        released: PadButtons::NONE,
    };

    pub(crate) fn update(&mut self, connected: bool, raw: u16) {
        let prev = self.held.0;
        self.connected = connected;
        self.held = PadButtons(if connected { raw } else { 0 });
        self.pressed = PadButtons(self.held.0 & !prev);
        self.released = PadButtons(prev & !self.held.0);
    }

    #[inline(always)]
    pub(crate) fn clear_edges(&mut self) {
        self.pressed = PadButtons::NONE;
        self.released = PadButtons::NONE;
    }
}
