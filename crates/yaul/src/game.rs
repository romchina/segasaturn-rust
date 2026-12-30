//! Reusable `#![no_std]` arcade game utilities (PRNG, AABB collision, animation & flash timers).

/// Deterministic xorshift32 pseudo-random number generator (zero allocations).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Rng32 {
    state: u32,
}

impl Rng32 {
    /// Creates a new generator; a zero seed is replaced with a fixed non-zero constant.
    #[inline(always)]
    pub const fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0x9E37_79B9 } else { seed },
        }
    }

    /// Advances the generator and returns the next 32-bit pseudo-random value.
    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }

    /// Returns a value in `0..bound` (returns `0` when `bound == 0`).
    #[inline]
    pub fn range_u32(&mut self, bound: u32) -> u32 {
        if bound == 0 {
            0
        } else {
            self.next_u32() % bound
        }
    }

    /// Returns a value in `min..=max` (returns `min` when `max <= min`).
    #[inline]
    pub fn range_i16(&mut self, min: i16, max: i16) -> i16 {
        if max <= min {
            return min;
        }
        let span = ((max as i32) - (min as i32) + 1) as u32;
        min + (self.range_u32(span) as i16)
    }
}

/// Axis-aligned bounding box in screen-space pixel coordinates.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Aabb {
    pub x: i16,
    pub y: i16,
    pub w: i16,
    pub h: i16,
}

impl Aabb {
    /// Constructs a bounding box centered at `(cx, cy)` with half-extents `(half_w, half_h)`.
    #[inline(always)]
    pub const fn from_center(cx: i16, cy: i16, half_w: i16, half_h: i16) -> Self {
        Self {
            x: cx - half_w,
            y: cy - half_h,
            w: half_w * 2,
            h: half_h * 2,
        }
    }

    /// Returns `true` if `self` and `other` overlap.
    #[inline(always)]
    pub const fn intersects(&self, other: &Self) -> bool {
        self.x < other.x + other.w
            && self.x + self.w > other.x
            && self.y < other.y + other.h
            && self.y + self.h > other.y
    }

    /// Returns `true` if point `(px, py)` lies inside this box.
    #[inline(always)]
    pub const fn contains_point(&self, px: i16, py: i16) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// Fixed-rate sprite animation frame timer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct AnimTimer {
    frame: u8,
    frame_count: u8,
    tick: u8,
    ticks_per_frame: u8,
    looping: bool,
}

impl AnimTimer {
    /// Creates a new animation timer starting at frame `0`.
    #[inline(always)]
    pub const fn new(frame_count: u8, ticks_per_frame: u8, looping: bool) -> Self {
        Self {
            frame: 0,
            frame_count: if frame_count == 0 { 1 } else { frame_count },
            tick: 0,
            ticks_per_frame: if ticks_per_frame == 0 {
                1
            } else {
                ticks_per_frame
            },
            looping,
        }
    }

    /// Advances the timer by one game frame. Returns `true` while still active;
    /// returns `false` once a non-looping animation completes its final frame.
    pub fn advance(&mut self) -> bool {
        self.tick = self.tick.saturating_add(1);
        if self.tick >= self.ticks_per_frame {
            self.tick = 0;
            if self.frame + 1 < self.frame_count {
                self.frame += 1;
            } else if self.looping {
                self.frame = 0;
            } else {
                return false;
            }
        }
        true
    }

    /// Current animation frame index (`0..frame_count`).
    #[inline(always)]
    pub const fn frame(&self) -> u8 {
        self.frame
    }

    /// Resets playback back to frame `0`.
    #[inline(always)]
    pub fn reset(&mut self) {
        self.frame = 0;
        self.tick = 0;
    }
}

/// Screen/entity flash countdown timer with linear intensity decay.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct FlashTimer {
    remaining: u8,
    max_ticks: u8,
}

impl FlashTimer {
    #[inline(always)]
    pub const fn new() -> Self {
        Self {
            remaining: 0,
            max_ticks: 1,
        }
    }

    /// Starts (or extends) a flash lasting `ticks` frames.
    #[inline]
    pub fn trigger(&mut self, ticks: u8) {
        if ticks > self.remaining {
            self.remaining = ticks;
            self.max_ticks = if ticks == 0 { 1 } else { ticks };
        }
    }

    /// Advances the flash countdown by one frame.
    #[inline]
    pub fn tick(&mut self) {
        if self.remaining > 0 {
            self.remaining -= 1;
        }
    }

    /// Returns `true` while the flash is still active.
    #[inline(always)]
    pub const fn is_active(&self) -> bool {
        self.remaining > 0
    }

    /// Returns the current flash intensity scaled to `0..=max_level`.
    #[inline]
    pub fn intensity(&self, max_level: i16) -> i16 {
        if self.remaining == 0 || self.max_ticks == 0 {
            0
        } else {
            ((self.remaining as i32) * (max_level as i32) / (self.max_ticks as i32)) as i16
        }
    }
}
