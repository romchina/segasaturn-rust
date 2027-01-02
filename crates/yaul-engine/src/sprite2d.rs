//! 2D sprite atlases, clip animation player, bounded layer-sorted draw batches,
//! and exact pixel-edge TATE (rotated vertical monitor) layout mapping modeled after
//! `celsowm/libsaturn` (MIT).

use alloc::vec::Vec;

/// Integer 2D screen-space rectangle (`+X` right, `+Y` down).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Rect2i {
    pub x: i16,
    pub y: i16,
    pub w: i16,
    pub h: i16,
}

impl Rect2i {
    #[inline(always)]
    pub const fn new(x: i16, y: i16, w: i16, h: i16) -> Self {
        Self { x, y, w, h }
    }

    #[inline(always)]
    pub const fn right(self) -> i32 {
        (self.x as i32) + (self.w as i32)
    }

    #[inline(always)]
    pub const fn bottom(self) -> i32 {
        (self.y as i32) + (self.h as i32)
    }

    #[inline(always)]
    pub const fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

/// Metadata for a single sprite frame within a [`SpriteAtlas`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SpriteFrame {
    pub tex_idx: u16,
    pub clut_idx: Option<u16>,
    pub w: u16,
    pub h: u16,
    pub pivot_x: i16,
    pub pivot_y: i16,
}

/// Borrowed slice of [`SpriteFrame`] entries.
#[derive(Copy, Clone, Debug)]
pub struct SpriteAtlas<'a> {
    pub frames: &'a [SpriteFrame],
}

impl<'a> SpriteAtlas<'a> {
    #[inline(always)]
    pub const fn new(frames: &'a [SpriteFrame]) -> Self {
        Self { frames }
    }

    #[inline]
    pub fn get(&self, idx: u16) -> Option<&SpriteFrame> {
        self.frames.get(idx as usize)
    }
}

/// Animation sequence referencing frame indices in a [`SpriteAtlas`].
#[derive(Copy, Clone, Debug)]
pub struct SpriteClip<'a> {
    pub frame_indices: &'a [u16],
    pub ticks_per_frame: u16,
    pub looping: bool,
}

/// Frame-stepped sprite animation cursor.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SpriteAnimPlayer {
    pub clip_idx: u16,
    pub frame_cursor: u16,
    pub tick_acc: u16,
    pub finished: bool,
}

impl SpriteAnimPlayer {
    #[inline(always)]
    pub const fn new(clip_idx: u16) -> Self {
        Self {
            clip_idx,
            frame_cursor: 0,
            tick_acc: 0,
            finished: false,
        }
    }

    /// Switches to `clip_idx`, resetting cursor unless `!restart && self.clip_idx == clip_idx`.
    pub fn play(&mut self, clip_idx: u16, restart: bool) {
        if !restart && self.clip_idx == clip_idx {
            return;
        }
        self.clip_idx = clip_idx;
        self.frame_cursor = 0;
        self.tick_acc = 0;
        self.finished = false;
    }

    /// Advances playback by one tick against `clips`.
    pub fn step(&mut self, clips: &[SpriteClip<'_>]) {
        let Some(clip) = clips.get(self.clip_idx as usize) else {
            self.finished = true;
            return;
        };
        if clip.frame_indices.is_empty() {
            self.finished = true;
            return;
        }
        if self.finished {
            return;
        }
        let tpf = clip.ticks_per_frame.max(1);
        self.tick_acc = self.tick_acc.saturating_add(1);
        if self.tick_acc >= tpf {
            self.tick_acc = 0;
            let next = (self.frame_cursor as usize) + 1;
            if next < clip.frame_indices.len() {
                self.frame_cursor = next as u16;
            } else if clip.looping {
                self.frame_cursor = 0;
            } else {
                self.frame_cursor = (clip.frame_indices.len() - 1) as u16;
                self.finished = true;
            }
        }
    }

    /// Returns the atlas frame index for the current animation frame, if valid.
    #[inline]
    pub fn current_frame_index(&self, clips: &[SpriteClip<'_>]) -> Option<u16> {
        let clip = clips.get(self.clip_idx as usize)?;
        clip.frame_indices.get(self.frame_cursor as usize).copied()
    }
}

/// Queued 2D sprite draw command.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SpriteDrawCmd {
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
    pub tex_idx: u16,
    pub clut_idx: Option<u16>,
    pub hflip: bool,
    pub vflip: bool,
    pub layer: i16,
}

/// Bounded sprite draw command list with stable layer sorting and zero allocations after `new`.
pub struct SpriteBatch {
    cmds: Vec<SpriteDrawCmd>,
    capacity: usize,
}

impl SpriteBatch {
    pub fn new(capacity: usize) -> Self {
        Self {
            cmds: Vec::with_capacity(capacity),
            capacity,
        }
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.cmds.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    #[inline(always)]
    pub fn clear(&mut self) {
        self.cmds.clear();
    }

    /// Appends `cmd`, returning `false` without reallocating when at capacity.
    #[inline]
    pub fn push(&mut self, cmd: SpriteDrawCmd) -> bool {
        if self.cmds.len() >= self.capacity {
            return false;
        }
        self.cmds.push(cmd);
        true
    }

    /// Builds and pushes a draw command from `frame` anchored at `(x, y)` minus its pivot.
    pub fn push_from_frame(
        &mut self,
        frame: &SpriteFrame,
        x: i16,
        y: i16,
        hflip: bool,
        vflip: bool,
        layer: i16,
    ) -> bool {
        let px = if hflip {
            (frame.w as i16).saturating_sub(frame.pivot_x)
        } else {
            frame.pivot_x
        };
        let py = if vflip {
            (frame.h as i16).saturating_sub(frame.pivot_y)
        } else {
            frame.pivot_y
        };
        self.push(SpriteDrawCmd {
            x: x.saturating_sub(px),
            y: y.saturating_sub(py),
            w: frame.w,
            h: frame.h,
            tex_idx: frame.tex_idx,
            clut_idx: frame.clut_idx,
            hflip,
            vflip,
            layer,
        })
    }

    /// Stably sorts queued commands by ascending `layer`, preserving submission order on ties.
    #[inline]
    pub fn sort_by_layer(&mut self) {
        self.cmds.sort_by_key(|cmd| cmd.layer);
    }

    #[inline(always)]
    pub fn as_slice(&self) -> &[SpriteDrawCmd] {
        &self.cmds
    }
}

/// Playfield orientation for TATE / vertical display mapping.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TateRotation {
    Upright,
    RotCw,
    RotCcw,
}

/// Exact pixel-edge playfield and border-panel layout for upright or rotated TATE displays.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct TateLayout {
    pub logical_w: u16,
    pub logical_h: u16,
    pub screen_w: u16,
    pub screen_h: u16,
    pub scale_num: u16,
    pub scale_den: u16,
    pub rotation: TateRotation,
    pub exact: bool,
    pub panel_count: u8,
    pub field: Rect2i,
    pub panel: [Rect2i; 2],
}

impl TateLayout {
    /// Computes the maximal aspect-preserving playfield and unused border panels for
    /// `(logical_w, logical_h)` oriented by `rotation` inside `(screen_w, screen_h)`.
    ///
    /// Returns `None` if any dimension is zero.
    pub fn new(
        screen_w: u16,
        screen_h: u16,
        logical_w: u16,
        logical_h: u16,
        rotation: TateRotation,
    ) -> Option<Self> {
        if screen_w == 0 || screen_h == 0 || logical_w == 0 || logical_h == 0 {
            return None;
        }
        let (rot_w, rot_h) = match rotation {
            TateRotation::Upright => (logical_w as u64, logical_h as u64),
            TateRotation::RotCw | TateRotation::RotCcw => (logical_h as u64, logical_w as u64),
        };
        let sw = screen_w as u64;
        let sh = screen_h as u64;

        let (raw_num, raw_den) = if sw * rot_h <= sh * rot_w {
            (sw, rot_w)
        } else {
            (sh, rot_h)
        };
        let g = gcd_u64(raw_num, raw_den);
        let scale_num = (raw_num / g) as u16;
        let scale_den = (raw_den / g) as u16;

        let fw = (rot_w * (scale_num as u64)) / (scale_den as u64);
        let fh = (rot_h * (scale_num as u64)) / (scale_den as u64);
        let fx = (sw.saturating_sub(fw)) / 2;
        let fy = (sh.saturating_sub(fh)) / 2;
        let field = Rect2i::new(fx as i16, fy as i16, fw as i16, fh as i16);

        let mut panel = [Rect2i::default(); 2];
        let mut panel_count = 0u8;
        let right = fx + fw;
        let bottom = fy + fh;

        if fx > 0 || right < sw {
            if fx > 0 {
                panel[panel_count as usize] = Rect2i::new(0, 0, fx as i16, screen_h as i16);
                panel_count += 1;
            }
            if right < sw {
                panel[panel_count as usize] =
                    Rect2i::new(right as i16, 0, (sw - right) as i16, screen_h as i16);
                panel_count += 1;
            }
        } else if fy > 0 || bottom < sh {
            if fy > 0 {
                panel[panel_count as usize] = Rect2i::new(0, 0, screen_w as i16, fy as i16);
                panel_count += 1;
            }
            if bottom < sh {
                panel[panel_count as usize] =
                    Rect2i::new(0, bottom as i16, screen_w as i16, (sh - bottom) as i16);
                panel_count += 1;
            }
        }

        let exact = scale_den == 1;
        Some(Self {
            logical_w,
            logical_h,
            screen_w,
            screen_h,
            scale_num,
            scale_den,
            rotation,
            exact,
            panel_count,
            field,
            panel,
        })
    }

    /// Maps a logical pixel-edge coordinate `(lx, ly)` to its exact screen-space edge coordinate.
    ///
    /// Adjacent logical rectangles share identical edge coordinates, guaranteeing zero gaps and
    /// zero overlaps even under rational downscaling (e.g. `5/7`).
    #[inline]
    pub fn map_edge(&self, lx: i32, ly: i32) -> (i16, i16) {
        let lw = self.logical_w as i64;
        let lh = self.logical_h as i64;
        let (rx, ry) = match self.rotation {
            TateRotation::Upright => (lx as i64, ly as i64),
            TateRotation::RotCw => (lh - (ly as i64), lx as i64),
            TateRotation::RotCcw => (ly as i64, lw - (lx as i64)),
        };
        let num = self.scale_num as i64;
        let den = self.scale_den as i64;
        let sx = (self.field.x as i64) + div_round_i64(rx * num, den);
        let sy = (self.field.y as i64) + div_round_i64(ry * num, den);
        (
            sx.clamp(i16::MIN as i64, i16::MAX as i64) as i16,
            sy.clamp(i16::MIN as i64, i16::MAX as i64) as i16,
        )
    }

    /// Maps a logical rectangle by transforming its opposite pixel edges via [`Self::map_edge`].
    #[inline]
    pub fn map_rect(&self, r: Rect2i) -> Rect2i {
        let (x0, y0) = self.map_edge(r.x as i32, r.y as i32);
        let (x1, y1) = self.map_edge((r.x as i32) + (r.w as i32), (r.y as i32) + (r.h as i32));
        let min_x = x0.min(x1);
        let max_x = x0.max(x1);
        let min_y = y0.min(y1);
        let max_y = y0.max(y1);
        let w = ((max_x as i32) - (min_x as i32)).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let h = ((max_y as i32) - (min_y as i32)).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        Rect2i::new(min_x, min_y, w, h)
    }
}

#[inline]
const fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    if a == 0 { 1 } else { a }
}

#[inline]
const fn div_round_i64(num: i64, den: i64) -> i64 {
    let half = den / 2;
    if num >= 0 {
        (num + half) / den
    } else {
        (num - half) / den
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anim_player_loop_and_non_loop() {
        let clips = [
            SpriteClip {
                frame_indices: &[10, 11, 12],
                ticks_per_frame: 2,
                looping: true,
            },
            SpriteClip {
                frame_indices: &[20, 21],
                ticks_per_frame: 1,
                looping: false,
            },
        ];
        let mut p = SpriteAnimPlayer::new(0);
        assert_eq!(p.current_frame_index(&clips), Some(10));
        p.step(&clips);
        assert_eq!(p.current_frame_index(&clips), Some(10));
        p.step(&clips);
        assert_eq!(p.current_frame_index(&clips), Some(11));
        for _ in 0..4 {
            p.step(&clips);
        }
        assert_eq!(p.current_frame_index(&clips), Some(10));
        assert!(!p.finished);

        p.play(0, false);
        assert_eq!(p.current_frame_index(&clips), Some(10));

        p.play(1, false);
        assert_eq!(p.current_frame_index(&clips), Some(20));
        p.step(&clips);
        assert_eq!(p.current_frame_index(&clips), Some(21));
        assert!(!p.finished);
        p.step(&clips);
        assert_eq!(p.current_frame_index(&clips), Some(21));
        assert!(p.finished);
    }

    #[test]
    fn sprite_batch_bounds_and_stable_layer_sort() {
        let mut batch = SpriteBatch::new(3);
        assert!(batch.push(SpriteDrawCmd {
            tex_idx: 1,
            layer: 5,
            ..SpriteDrawCmd::default()
        }));
        assert!(batch.push(SpriteDrawCmd {
            tex_idx: 2,
            layer: 1,
            ..SpriteDrawCmd::default()
        }));
        assert!(batch.push(SpriteDrawCmd {
            tex_idx: 3,
            layer: 5,
            ..SpriteDrawCmd::default()
        }));
        assert!(!batch.push(SpriteDrawCmd {
            tex_idx: 4,
            layer: 0,
            ..SpriteDrawCmd::default()
        }));
        batch.sort_by_layer();
        let tex_order: Vec<u16> = batch.as_slice().iter().map(|c| c.tex_idx).collect();
        assert_eq!(tex_order, [2, 1, 3]);
    }

    #[test]
    fn tate_layout_640x224_exact_side_panels() {
        for rot in [TateRotation::RotCw, TateRotation::RotCcw] {
            let layout = TateLayout::new(640, 224, 224, 448, rot).unwrap();
            assert!(layout.exact);
            assert_eq!((layout.scale_num, layout.scale_den), (1, 1));
            assert_eq!(layout.field, Rect2i::new(96, 0, 448, 224));
            assert_eq!(layout.panel_count, 2);
            assert_eq!(layout.panel[0], Rect2i::new(0, 0, 96, 224));
            assert_eq!(layout.panel[1], Rect2i::new(544, 0, 96, 224));
            assert_eq!(layout.map_rect(Rect2i::new(0, 0, 224, 448)), layout.field);
        }
    }

    #[test]
    fn tate_layout_320x224_rational_5_7_and_upright() {
        for rot in [TateRotation::RotCw, TateRotation::RotCcw] {
            let layout = TateLayout::new(320, 224, 224, 448, rot).unwrap();
            assert!(!layout.exact);
            assert_eq!((layout.scale_num, layout.scale_den), (5, 7));
            assert_eq!(layout.field, Rect2i::new(0, 32, 320, 160));
            assert_eq!(layout.panel_count, 2);
            assert_eq!(layout.panel[0], Rect2i::new(0, 0, 320, 32));
            assert_eq!(layout.panel[1], Rect2i::new(0, 192, 320, 32));
            assert_eq!(layout.map_rect(Rect2i::new(0, 0, 224, 448)), layout.field);
        }

        let upright = TateLayout::new(320, 224, 224, 448, TateRotation::Upright).unwrap();
        assert!(!upright.exact);
        assert_eq!((upright.scale_num, upright.scale_den), (1, 2));
        assert_eq!(upright.field, Rect2i::new(104, 0, 112, 224));
        assert_eq!(upright.panel_count, 2);
        assert_eq!(upright.panel[0], Rect2i::new(0, 0, 104, 224));
        assert_eq!(upright.panel[1], Rect2i::new(216, 0, 104, 224));
        assert!(TateLayout::new(0, 224, 224, 448, TateRotation::Upright).is_none());
    }

    #[test]
    fn tate_layout_adjacent_rects_have_zero_gap_or_overlap() {
        for rot in [
            TateRotation::Upright,
            TateRotation::RotCw,
            TateRotation::RotCcw,
        ] {
            let layout = TateLayout::new(320, 224, 224, 448, rot).unwrap();
            let xs = [0i16, 37, 91, 140, 224];
            let ys = [0i16, 53, 129, 271, 448];

            for row in 0..(ys.len() - 1) {
                for col in 0..(xs.len() - 2) {
                    let a = layout.map_rect(Rect2i::new(
                        xs[col],
                        ys[row],
                        xs[col + 1] - xs[col],
                        ys[row + 1] - ys[row],
                    ));
                    let b = layout.map_rect(Rect2i::new(
                        xs[col + 1],
                        ys[row],
                        xs[col + 2] - xs[col + 1],
                        ys[row + 1] - ys[row],
                    ));
                    match rot {
                        TateRotation::Upright => {
                            assert_eq!(a.right(), b.x as i32);
                            assert_eq!(a.y, b.y);
                            assert_eq!(a.h, b.h);
                        }
                        TateRotation::RotCw => {
                            assert_eq!(a.bottom(), b.y as i32);
                            assert_eq!(a.x, b.x);
                            assert_eq!(a.w, b.w);
                        }
                        TateRotation::RotCcw => {
                            assert_eq!(b.bottom(), a.y as i32);
                            assert_eq!(a.x, b.x);
                            assert_eq!(a.w, b.w);
                        }
                    }
                }
            }
        }
    }
}
