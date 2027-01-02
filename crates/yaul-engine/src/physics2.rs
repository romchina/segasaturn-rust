//! Fixed-point 2D collision, broadphase, physics world, tile terrain, character controller,
//! waypoint paths, and follow camera modeled after `celsowm/libsaturn` (MIT).
//!
//! Coordinate convention: screen-space `+X` right, `+Y` down (positive gravity accelerates
//! downward, negative jump velocity moves upward, `Terrain2` row `0` is the top row, and
//! [`OneWayFace::Top`] corresponds to `Box2::min_y`).
//!
//! Collision filtering is mutual: two colliders interact when
//! `(a.mask & b.category) != 0 && (b.mask & a.category) != 0`. Queries (`query_aabb` and
//! `find_support`) filter colliders using `(collider.category & mask) != 0`.

use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::math::{Fix16, Vec2};

/// Bitmask bit matching [`Collider2Kind::Static`].
pub const KIND_STATIC: u8 = 1 << (Collider2Kind::Static as u8);
/// Bitmask bit matching [`Collider2Kind::Kinematic`].
pub const KIND_KINEMATIC: u8 = 1 << (Collider2Kind::Kinematic as u8);
/// Bitmask bit matching [`Collider2Kind::Sensor`].
pub const KIND_SENSOR: u8 = 1 << (Collider2Kind::Sensor as u8);
/// Bitmask matching solid colliders (`Static | Kinematic`).
pub const KIND_SOLID: u8 = KIND_STATIC | KIND_KINEMATIC;
/// Bitmask matching all collider kinds.
pub const KIND_ALL: u8 = KIND_STATIC | KIND_KINEMATIC | KIND_SENSOR;

/// Maximum grid cells inserted per collider before falling back to the overflow list.
const MAX_CELLS_PER_BODY: i64 = 64;

/// Generational handle identifying a collider inside [`Physics2World`].
///
/// Valid slots are 1-based; [`Self::NONE`] is always invalid.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Collider2Id {
    pub slot: u16,
    pub generation: u16,
}

impl Collider2Id {
    pub const NONE: Self = Self {
        slot: 0,
        generation: 0,
    };

    #[inline(always)]
    pub const fn is_none(self) -> bool {
        self.slot == 0
    }

    #[inline(always)]
    pub const fn is_some(self) -> bool {
        self.slot != 0
    }
}

/// Participation role of a collider inside [`Physics2World`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Collider2Kind {
    Static = 0,
    Kinematic = 1,
    Sensor = 2,
}

impl Collider2Kind {
    #[inline(always)]
    pub const fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// Blocking face for a one-way collider (in `+Y` down screen-space).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum OneWayFace {
    Top,
    Bottom,
    Left,
    Right,
}

/// Axis-aligned 2D bounding box defined by center and half-extents.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Box2 {
    pub center: Vec2,
    pub half: Vec2,
}

impl Box2 {
    #[inline(always)]
    pub const fn new(center: Vec2, half: Vec2) -> Self {
        Self { center, half }
    }

    #[inline]
    pub fn from_min_max(min_x: Fix16, min_y: Fix16, max_x: Fix16, max_y: Fix16) -> Self {
        let x0 = min_x.to_raw() as i64;
        let y0 = min_y.to_raw() as i64;
        let x1 = max_x.to_raw() as i64;
        let y1 = max_y.to_raw() as i64;
        let (lo_x, hi_x) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let (lo_y, hi_y) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        let cx = lo_x + ((hi_x - lo_x) >> 1);
        let cy = lo_y + ((hi_y - lo_y) >> 1);
        let hx = (cx - lo_x).max(hi_x - cx);
        let hy = (cy - lo_y).max(hi_y - cy);
        Self {
            center: Vec2 {
                x: clamp_i64_to_fix16(cx),
                y: clamp_i64_to_fix16(cy),
            },
            half: Vec2 {
                x: clamp_i64_to_fix16(hx),
                y: clamp_i64_to_fix16(hy),
            },
        }
    }

    #[inline(always)]
    pub fn min_x(self) -> Fix16 {
        clamp_i64_to_fix16((self.center.x.to_raw() as i64) - abs_raw_i64(self.half.x))
    }

    #[inline(always)]
    pub fn max_x(self) -> Fix16 {
        clamp_i64_to_fix16((self.center.x.to_raw() as i64) + abs_raw_i64(self.half.x))
    }

    #[inline(always)]
    pub fn min_y(self) -> Fix16 {
        clamp_i64_to_fix16((self.center.y.to_raw() as i64) - abs_raw_i64(self.half.y))
    }

    #[inline(always)]
    pub fn max_y(self) -> Fix16 {
        clamp_i64_to_fix16((self.center.y.to_raw() as i64) + abs_raw_i64(self.half.y))
    }

    /// Strict interior overlap test (touching edges alone return `false`).
    #[inline]
    pub fn overlaps(self, other: Self) -> bool {
        let (ax0, ay0, ax1, ay1) = box_bounds_i64(self);
        let (bx0, by0, bx1, by1) = box_bounds_i64(other);
        ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0
    }

    /// Inclusive boundary overlap test (shared edges or corners return `true`).
    #[inline]
    pub fn touches(self, other: Self) -> bool {
        let (ax0, ay0, ax1, ay1) = box_bounds_i64(self);
        let (bx0, by0, bx1, by1) = box_bounds_i64(other);
        ax0 <= bx1 && ax1 >= bx0 && ay0 <= by1 && ay1 >= by0
    }

    /// Conservative AABB covering a box with `half` swept linearly from `prev` to `curr`.
    #[inline]
    pub fn swept_aabb(prev: Vec2, curr: Vec2, half: Vec2) -> Self {
        let (lo_x, lo_y, hi_x, hi_y) = swept_bounds_i64(prev, curr, half);
        let cx = lo_x + ((hi_x - lo_x) >> 1);
        let cy = lo_y + ((hi_y - lo_y) >> 1);
        let hx = (cx - lo_x).max(hi_x - cx);
        let hy = (cy - lo_y).max(hi_y - cy);
        Self {
            center: Vec2 {
                x: clamp_i64_to_fix16(cx),
                y: clamp_i64_to_fix16(cy),
            },
            half: Vec2 {
                x: clamp_i64_to_fix16(hx),
                y: clamp_i64_to_fix16(hy),
            },
        }
    }
}

/// Creation parameters for a collider in [`Physics2World`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Collider2Desc {
    pub kind: Collider2Kind,
    pub box2: Box2,
    pub category: u16,
    pub mask: u16,
    pub one_way: Option<OneWayFace>,
}

/// Lifecycle transition for a sensor overlap pair.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SensorEventKind {
    Enter,
    Stay,
    Leave,
}

/// Deterministic sensor overlap event emitted by [`Physics2World::step`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SensorEvent {
    pub sensor: Collider2Id,
    pub other: Collider2Id,
    pub kind: SensorEventKind,
}

#[derive(Copy, Clone)]
struct GridLink2 {
    id: Collider2Id,
    next: u32,
}

const INVALID_LINK: u32 = u32::MAX;

/// Caller-bounded spatial hash grid broadphase returning deterministic sorted candidates.
pub struct SpatialGrid2 {
    cell_size_raw: i64,
    bucket_mask: usize,
    buckets: Vec<u32>,
    links: Vec<GridLink2>,
    overflow: Vec<Collider2Id>,
}

impl SpatialGrid2 {
    /// Allocates a bounded spatial grid with at least 16 power-of-two hash buckets.
    pub fn new(cell_size: Fix16, bucket_count: usize, max_links: usize) -> Self {
        let cell_size_raw = (cell_size.to_raw() as i64).abs().max(1);
        let buckets_len = bucket_count.max(16).next_power_of_two();
        Self {
            cell_size_raw,
            bucket_mask: buckets_len - 1,
            buckets: vec![INVALID_LINK; buckets_len],
            links: Vec::with_capacity(max_links),
            overflow: Vec::new(),
        }
    }

    #[inline(always)]
    pub fn cell_size(&self) -> Fix16 {
        clamp_i64_to_fix16(self.cell_size_raw)
    }

    /// Removes all entries without releasing backing storage.
    pub fn clear(&mut self) {
        self.buckets.fill(INVALID_LINK);
        self.links.clear();
        self.overflow.clear();
    }

    /// Inserts `id` across every grid cell touched by `box2`.
    pub fn insert(&mut self, id: Collider2Id, box2: Box2) {
        let (x0, y0, x1, y1) = box_bounds_i64(box2);
        self.insert_bounds(id, x0, y0, x1, y1);
    }

    /// Inserts `id` using the swept AABB covering `prev_center` and `curr_center`.
    pub fn insert_swept(&mut self, id: Collider2Id, prev_center: Vec2, curr_center: Vec2, half: Vec2) {
        let (x0, y0, x1, y1) = swept_bounds_i64(prev_center, curr_center, half);
        self.insert_bounds(id, x0, y0, x1, y1);
    }

    fn insert_bounds(&mut self, id: Collider2Id, x0: i64, y0: i64, x1: i64, y1: i64) {
        let cx0 = floor_div_i64(x0, self.cell_size_raw);
        let cx1 = floor_div_i64(x1, self.cell_size_raw);
        let cy0 = floor_div_i64(y0, self.cell_size_raw);
        let cy1 = floor_div_i64(y1, self.cell_size_raw);
        let span_x = (cx1 - cx0).saturating_add(1);
        let span_y = (cy1 - cy0).saturating_add(1);
        if span_x <= 0
            || span_y <= 0
            || span_x > MAX_CELLS_PER_BODY
            || span_y > MAX_CELLS_PER_BODY
            || span_x.saturating_mul(span_y) > MAX_CELLS_PER_BODY
        {
            self.overflow.push(id);
            return;
        }
        let needed = (span_x * span_y) as usize;
        if self.links.len().saturating_add(needed) > self.links.capacity() {
            self.overflow.push(id);
            return;
        }
        let mut cy = cy0;
        while cy <= cy1 {
            let mut cx = cx0;
            while cx <= cx1 {
                let bucket = hash_cell2(cx, cy) & self.bucket_mask;
                let link_idx = self.links.len() as u32;
                let prev = self.buckets[bucket];
                self.links.push(GridLink2 { id, next: prev });
                self.buckets[bucket] = link_idx;
                cx += 1;
            }
            cy += 1;
        }
    }

    /// Clears `out` and writes all unique candidate handles overlapping `area`'s grid cells,
    /// sorted ascending by [`Collider2Id`].
    pub fn query(&self, area: Box2, out: &mut Vec<Collider2Id>) {
        let (x0, y0, x1, y1) = box_bounds_i64(area);
        self.query_bounds(x0, y0, x1, y1, out);
    }

    fn query_bounds(&self, x0: i64, y0: i64, x1: i64, y1: i64, out: &mut Vec<Collider2Id>) {
        out.clear();
        out.extend_from_slice(&self.overflow);
        let cx0 = floor_div_i64(x0, self.cell_size_raw);
        let cx1 = floor_div_i64(x1, self.cell_size_raw);
        let cy0 = floor_div_i64(y0, self.cell_size_raw);
        let cy1 = floor_div_i64(y1, self.cell_size_raw);
        let span_x = (cx1 - cx0).saturating_add(1);
        let span_y = (cy1 - cy0).saturating_add(1);
        if span_x <= 0
            || span_y <= 0
            || span_x > MAX_CELLS_PER_BODY
            || span_y > MAX_CELLS_PER_BODY
            || span_x.saturating_mul(span_y) > MAX_CELLS_PER_BODY
        {
            // Area spans too many cells for bounded cell traversal; collect all links.
            for link in &self.links {
                out.push(link.id);
            }
        } else {
            let mut cy = cy0;
            while cy <= cy1 {
                let mut cx = cx0;
                while cx <= cx1 {
                    let mut idx = self.buckets[hash_cell2(cx, cy) & self.bucket_mask];
                    while idx != INVALID_LINK {
                        let link = self.links[idx as usize];
                        out.push(link.id);
                        idx = link.next;
                    }
                    cx += 1;
                }
                cy += 1;
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

#[derive(Copy, Clone)]
struct Slot2 {
    occupied: bool,
    generation: u16,
    kind: Collider2Kind,
    box2: Box2,
    prev_center: Vec2,
    category: u16,
    mask: u16,
    one_way: Option<OneWayFace>,
}

impl Slot2 {
    const EMPTY: Self = Self {
        occupied: false,
        generation: 1,
        kind: Collider2Kind::Static,
        box2: Box2 {
            center: Vec2::ZERO,
            half: Vec2::ZERO,
        },
        prev_center: Vec2::ZERO,
        category: 0,
        mask: 0,
        one_way: None,
    };

    #[inline(always)]
    fn prev_box(&self) -> Box2 {
        Box2 {
            center: self.prev_center,
            half: self.box2.half,
        }
    }

    #[inline(always)]
    fn delta(&self) -> Vec2 {
        Vec2 {
            x: clamp_i64_to_fix16(
                (self.box2.center.x.to_raw() as i64) - (self.prev_center.x.to_raw() as i64),
            ),
            y: clamp_i64_to_fix16(
                (self.box2.center.y.to_raw() as i64) - (self.prev_center.y.to_raw() as i64),
            ),
        }
    }
}

/// Fixed-capacity 2D collider world with swept broadphase and deterministic sensor events.
pub struct Physics2World {
    slots: Vec<Slot2>,
    free_list: Vec<u16>,
    live_count: usize,
    grid: SpatialGrid2,
    grid_dirty: bool,
    candidates: Vec<Collider2Id>,
    prev_pairs: Vec<(Collider2Id, Collider2Id)>,
    curr_pairs: Vec<(Collider2Id, Collider2Id)>,
}

impl Physics2World {
    /// Allocates fixed-capacity storage for up to `capacity` simultaneous colliders.
    pub fn new(capacity: usize, cell_size: Fix16) -> Self {
        let cap = capacity.min(u16::MAX as usize);
        let mut free_list = Vec::with_capacity(cap);
        for idx in (0..cap).rev() {
            free_list.push(idx as u16);
        }
        let buckets = cap.saturating_mul(4).max(16);
        let max_links = cap.saturating_mul(4).max(16);
        let pair_cap = cap.saturating_mul(4).max(16);
        Self {
            slots: vec![Slot2::EMPTY; cap],
            free_list,
            live_count: 0,
            grid: SpatialGrid2::new(cell_size, buckets, max_links),
            grid_dirty: true,
            candidates: Vec::with_capacity(cap),
            prev_pairs: Vec::with_capacity(pair_cap),
            curr_pairs: Vec::with_capacity(pair_cap),
        }
    }

    #[inline(always)]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.live_count
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    /// Inserts a collider and returns its generational handle, or `None` if at capacity.
    pub fn insert(&mut self, desc: Collider2Desc) -> Option<Collider2Id> {
        let idx = self.free_list.pop()? as usize;
        let slot = &mut self.slots[idx];
        let generation = if slot.generation == 0 {
            1
        } else {
            slot.generation
        };
        slot.occupied = true;
        slot.generation = generation;
        slot.kind = desc.kind;
        slot.box2 = desc.box2;
        slot.prev_center = desc.box2.center;
        slot.category = desc.category;
        slot.mask = desc.mask;
        slot.one_way = desc.one_way;
        self.live_count += 1;
        self.grid_dirty = true;
        Some(Collider2Id {
            slot: (idx + 1) as u16,
            generation,
        })
    }

    /// Removes a collider and bumps its slot generation so stale handles are rejected.
    pub fn remove(&mut self, id: Collider2Id) -> bool {
        let Some(idx) = self.resolve_index(id) else {
            return false;
        };
        let slot = &mut self.slots[idx];
        slot.occupied = false;
        slot.generation = next_generation(slot.generation);
        self.free_list.push(idx as u16);
        self.live_count -= 1;
        self.grid_dirty = true;
        true
    }

    #[inline]
    pub fn get_box(&self, id: Collider2Id) -> Option<Box2> {
        let idx = self.resolve_index(id)?;
        Some(self.slots[idx].box2)
    }

    #[inline]
    pub fn get_prev_box(&self, id: Collider2Id) -> Option<Box2> {
        let idx = self.resolve_index(id)?;
        Some(self.slots[idx].prev_box())
    }

    #[inline]
    pub fn get_desc(&self, id: Collider2Id) -> Option<Collider2Desc> {
        let idx = self.resolve_index(id)?;
        let s = &self.slots[idx];
        Some(Collider2Desc {
            kind: s.kind,
            box2: s.box2,
            category: s.category,
            mask: s.mask,
            one_way: s.one_way,
        })
    }

    /// Moves a collider to `new_center`, preserving `prev_center` so `delta` and swept sensor
    /// tests capture motion since the previous [`Self::step`].
    pub fn set_center(&mut self, id: Collider2Id, new_center: Vec2) -> bool {
        let Some(idx) = self.resolve_index(id) else {
            return false;
        };
        self.slots[idx].box2.center = new_center;
        self.grid_dirty = true;
        true
    }

    /// Displacement since the last [`Self::step`].
    pub fn delta(&self, id: Collider2Id) -> Option<Vec2> {
        let idx = self.resolve_index(id)?;
        Some(self.slots[idx].delta())
    }

    /// Finds the highest supporting solid or `OneWayFace::Top` collider under `foot_box`
    /// matching `mask`, returning its handle and carry displacement since the last `step`.
    pub fn find_support(&self, foot_box: Box2, mask: u16) -> Option<(Collider2Id, Vec2)> {
        let (fx0, fy0, fx1, fy1) = box_bounds_i64(foot_box);
        let mut best: Option<(i64, Collider2Id, Vec2)> = None;
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.occupied || (slot.kind.bit() & KIND_SOLID) == 0 || (slot.category & mask) == 0 {
                continue;
            }
            if !matches!(slot.one_way, None | Some(OneWayFace::Top)) {
                continue;
            }
            let (cx0, cy0, cx1, cy1) = box_bounds_i64(slot.box2);
            if fx0 >= cx1 || fx1 <= cx0 {
                continue;
            }
            if fy1 < cy0 || fy0 > cy1 {
                continue;
            }
            if slot.one_way == Some(OneWayFace::Top) {
                let (_, py0, _, _) = box_bounds_i64(slot.prev_box());
                if fy0 > cy0 && fy0 > py0 {
                    continue;
                }
            }
            let id = Collider2Id {
                slot: (idx + 1) as u16,
                generation: slot.generation,
            };
            let take = match best {
                None => true,
                Some((best_top, best_id, _)) => cy0 < best_top || (cy0 == best_top && id < best_id),
            };
            if take {
                best = Some((cy0, id, slot.delta()));
            }
        }
        best.map(|(_, id, delta)| (id, delta))
    }

    /// Writes all live colliders overlapping `area` matching `kind_mask` and `(category & mask) != 0`
    /// into `out`, sorted ascending by [`Collider2Id`].
    pub fn query_aabb(&self, area: Box2, kind_mask: u8, mask: u16, out: &mut Vec<Collider2Id>) {
        out.clear();
        if self.grid_dirty {
            for (idx, slot) in self.slots.iter().enumerate() {
                if !slot.occupied
                    || (slot.kind.bit() & kind_mask) == 0
                    || (slot.category & mask) == 0
                {
                    continue;
                }
                if slot.box2.overlaps(area) {
                    out.push(Collider2Id {
                        slot: (idx + 1) as u16,
                        generation: slot.generation,
                    });
                }
            }
            return;
        }
        self.grid.query(area, out);
        out.retain(|&id| {
            let Some(idx) = self.resolve_index(id) else {
                return false;
            };
            let slot = &self.slots[idx];
            (slot.kind.bit() & kind_mask) != 0
                && (slot.category & mask) != 0
                && slot.box2.overlaps(area)
        });
    }

    /// Rebuilds the swept broadphase, emits deterministic `Enter`/`Stay`/`Leave` sensor events
    /// ordered by `(sensor, other)`, and commits `prev_center = center` for all colliders.
    pub fn step(&mut self, events: &mut Vec<SensorEvent>) {
        events.clear();
        self.grid.clear();
        for (idx, slot) in self.slots.iter().enumerate() {
            if !slot.occupied {
                continue;
            }
            let id = Collider2Id {
                slot: (idx + 1) as u16,
                generation: slot.generation,
            };
            self.grid
                .insert_swept(id, slot.prev_center, slot.box2.center, slot.box2.half);
        }
        self.grid_dirty = false;

        self.curr_pairs.clear();
        for s_idx in 0..self.slots.len() {
            let s = self.slots[s_idx];
            if !s.occupied || s.kind != Collider2Kind::Sensor {
                continue;
            }
            let sensor_id = Collider2Id {
                slot: (s_idx + 1) as u16,
                generation: s.generation,
            };
            let (sx0, sy0, sx1, sy1) = swept_bounds_i64(s.prev_center, s.box2.center, s.box2.half);
            self.grid.query_bounds(sx0, sy0, sx1, sy1, &mut self.candidates);
            for &other_id in &self.candidates {
                if other_id == sensor_id {
                    continue;
                }
                let Some(o_idx) = self.resolve_index(other_id) else {
                    continue;
                };
                let o = self.slots[o_idx];
                if !filters_match(s.category, s.mask, o.category, o.mask) {
                    continue;
                }
                let (ox0, oy0, ox1, oy1) =
                    swept_bounds_i64(o.prev_center, o.box2.center, o.box2.half);
                if sx0 < ox1 && sx1 > ox0 && sy0 < oy1 && sy1 > oy0 {
                    self.curr_pairs.push((sensor_id, other_id));
                }
            }
        }

        // Two-pointer sorted merge emits Enter, Stay, and Leave in deterministic handle order.
        let mut i = 0;
        let mut j = 0;
        while i < self.prev_pairs.len() && j < self.curr_pairs.len() {
            let prev = self.prev_pairs[i];
            let curr = self.curr_pairs[j];
            match prev.cmp(&curr) {
                Ordering::Less => {
                    events.push(SensorEvent {
                        sensor: prev.0,
                        other: prev.1,
                        kind: SensorEventKind::Leave,
                    });
                    i += 1;
                }
                Ordering::Greater => {
                    events.push(SensorEvent {
                        sensor: curr.0,
                        other: curr.1,
                        kind: SensorEventKind::Enter,
                    });
                    j += 1;
                }
                Ordering::Equal => {
                    events.push(SensorEvent {
                        sensor: curr.0,
                        other: curr.1,
                        kind: SensorEventKind::Stay,
                    });
                    i += 1;
                    j += 1;
                }
            }
        }
        while i < self.prev_pairs.len() {
            let prev = self.prev_pairs[i];
            events.push(SensorEvent {
                sensor: prev.0,
                other: prev.1,
                kind: SensorEventKind::Leave,
            });
            i += 1;
        }
        while j < self.curr_pairs.len() {
            let curr = self.curr_pairs[j];
            events.push(SensorEvent {
                sensor: curr.0,
                other: curr.1,
                kind: SensorEventKind::Enter,
            });
            j += 1;
        }

        core::mem::swap(&mut self.prev_pairs, &mut self.curr_pairs);
        self.curr_pairs.clear();

        for slot in &mut self.slots {
            if slot.occupied {
                slot.prev_center = slot.box2.center;
            }
        }
    }

    #[inline]
    fn resolve_index(&self, id: Collider2Id) -> Option<usize> {
        if id.slot == 0 || id.generation == 0 {
            return None;
        }
        let idx = (id.slot - 1) as usize;
        let slot = self.slots.get(idx)?;
        if slot.occupied && slot.generation == id.generation {
            Some(idx)
        } else {
            None
        }
    }
}

/// 2D tile grid collision map (`0` = empty, `1` = solid, `2` = one-way top).
#[derive(Copy, Clone, Debug)]
pub struct Terrain2<'a> {
    pub width: usize,
    pub height: usize,
    pub tile_size: Fix16,
    pub tiles: &'a [u8],
}

impl<'a> Terrain2<'a> {
    #[inline(always)]
    pub const fn new(width: usize, height: usize, tile_size: Fix16, tiles: &'a [u8]) -> Self {
        Self {
            width,
            height,
            tile_size,
            tiles,
        }
    }

    #[inline]
    pub fn tile_at(&self, tx: i32, ty: i32) -> u8 {
        if tx < 0 || ty < 0 {
            return 0;
        }
        let ux = tx as usize;
        let uy = ty as usize;
        if ux >= self.width || uy >= self.height {
            return 0;
        }
        let idx = uy.saturating_mul(self.width).saturating_add(ux);
        self.tiles.get(idx).copied().unwrap_or(0)
    }

    /// Resolves box movement `(pos, half, vel)` against solid (`1`) and one-way top (`2`) tiles.
    /// Returns `(new_pos, new_vel, grounded)`.
    pub fn resolve_box(&self, pos: Vec2, half: Vec2, vel: Vec2) -> (Vec2, Vec2, bool) {
        let ts = (self.tile_size.to_raw() as i64).abs();
        if ts == 0 || self.width == 0 || self.height == 0 {
            return (
                Vec2 {
                    x: clamp_i64_to_fix16((pos.x.to_raw() as i64) + (vel.x.to_raw() as i64)),
                    y: clamp_i64_to_fix16((pos.y.to_raw() as i64) + (vel.y.to_raw() as i64)),
                },
                vel,
                false,
            );
        }
        let hx = abs_raw_i64(half.x);
        let hy = abs_raw_i64(half.y);
        let mut nx = (pos.x.to_raw() as i64) + (vel.x.to_raw() as i64);
        let mut vx = vel.x.to_raw() as i64;
        let prev_y = pos.y.to_raw() as i64;
        let prev_bottom = prev_y + hy;

        // Horizontal sweep against solid tiles only; shrink bottom edge by 1 LSB so floor never snags.
        if vx != 0 {
            let y0 = prev_y - hy;
            let y1 = (prev_y + hy - 1).max(y0);
            let ty0 = floor_div_i64(y0, ts).max(0);
            let ty1 = floor_div_i64(y1, ts).min((self.height as i64) - 1);
            let tx0 = floor_div_i64(nx - hx, ts).max(0);
            let tx1 = floor_div_i64((nx + hx - 1).max(nx - hx), ts).min((self.width as i64) - 1);
            if vx > 0 {
                let mut best_x = nx;
                let mut hit = false;
                let mut ty = ty0;
                while ty <= ty1 {
                    let mut tx = tx0;
                    while tx <= tx1 {
                        if self.tile_at(tx as i32, ty as i32) == 1 {
                            let cand = tx * ts - hx;
                            if !hit || cand < best_x {
                                best_x = cand;
                                hit = true;
                            }
                        }
                        tx += 1;
                    }
                    ty += 1;
                }
                if hit && best_x < nx {
                    nx = best_x;
                    vx = 0;
                }
            } else {
                let mut best_x = nx;
                let mut hit = false;
                let mut ty = ty0;
                while ty <= ty1 {
                    let mut tx = tx0;
                    while tx <= tx1 {
                        if self.tile_at(tx as i32, ty as i32) == 1 {
                            let cand = (tx + 1) * ts + hx;
                            if !hit || cand > best_x {
                                best_x = cand;
                                hit = true;
                            }
                        }
                        tx += 1;
                    }
                    ty += 1;
                }
                if hit && best_x > nx {
                    nx = best_x;
                    vx = 0;
                }
            }
        }

        let mut ny = prev_y + (vel.y.to_raw() as i64);
        let mut vy = vel.y.to_raw() as i64;
        let mut grounded = false;

        // Vertical sweep against solid and one-way top tiles; shrink right edge by 1 LSB.
        let x0 = nx - hx;
        let x1 = (nx + hx - 1).max(x0);
        let tx0 = floor_div_i64(x0, ts).max(0);
        let tx1 = floor_div_i64(x1, ts).min((self.width as i64) - 1);
        if vy >= 0 {
            let probe_y1 = ny + hy;
            let ty0 = floor_div_i64(ny - hy, ts).max(0);
            let ty1 = floor_div_i64(probe_y1, ts).min((self.height as i64) - 1);
            let mut best_y = ny;
            let mut hit = false;
            let mut ty = ty0;
            while ty <= ty1 {
                let tile_top = ty * ts;
                if probe_y1 >= tile_top {
                    let mut tx = tx0;
                    while tx <= tx1 {
                        let t = self.tile_at(tx as i32, ty as i32);
                        let blocks = match t {
                            1 => vy > 0 || (probe_y1 == tile_top),
                            2 => prev_bottom <= tile_top + 1,
                            _ => false,
                        };
                        if blocks {
                            let cand = tile_top - hy;
                            if !hit || cand < best_y {
                                best_y = cand;
                                hit = true;
                            }
                        }
                        tx += 1;
                    }
                }
                ty += 1;
            }
            if hit && best_y <= ny {
                ny = best_y;
                vy = 0;
                grounded = true;
            }
        } else {
            let y0 = ny - hy;
            let ty0 = floor_div_i64(y0, ts).max(0);
            let ty1 = floor_div_i64((ny + hy - 1).max(y0), ts).min((self.height as i64) - 1);
            let mut best_y = ny;
            let mut hit = false;
            let mut ty = ty0;
            while ty <= ty1 {
                let tile_bottom = (ty + 1) * ts;
                let mut tx = tx0;
                while tx <= tx1 {
                    if self.tile_at(tx as i32, ty as i32) == 1 {
                        let cand = tile_bottom + hy;
                        if !hit || cand > best_y {
                            best_y = cand;
                            hit = true;
                        }
                    }
                    tx += 1;
                }
                ty += 1;
            }
            if hit && best_y > ny {
                ny = best_y;
                vy = 0;
            }
        }

        (
            Vec2 {
                x: clamp_i64_to_fix16(nx),
                y: clamp_i64_to_fix16(ny),
            },
            Vec2 {
                x: clamp_i64_to_fix16(vx),
                y: clamp_i64_to_fix16(vy),
            },
            grounded,
        )
    }
}

/// Platformer character state integrating with [`Physics2World`] moving platforms and [`Terrain2`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Character2 {
    pub pos: Vec2,
    pub vel: Vec2,
    pub half: Vec2,
    pub gravity: Fix16,
    pub jump_vel: Fix16,
    pub grounded: bool,
    pub support: Option<Collider2Id>,
    pub collision_mask: u16,
}

impl Character2 {
    #[inline(always)]
    pub const fn new(pos: Vec2, half: Vec2, gravity: Fix16, jump_vel: Fix16) -> Self {
        Self {
            pos,
            vel: Vec2::ZERO,
            half,
            gravity,
            jump_vel,
            grounded: false,
            support: None,
            collision_mask: 0xFFFF,
        }
    }

    /// Advances one fixed tick: applies platform carry, jump/gravity, terrain resolution,
    /// solid/one-way world collider resolution, and updates `grounded` and `support`.
    pub fn step_with_world(
        &mut self,
        world: &Physics2World,
        terrain: Option<&Terrain2<'_>>,
        input_x: Fix16,
        jump_pressed: bool,
    ) {
        if let Some(sup_id) = self.support {
            if let Some(carry) = world.delta(sup_id) {
                self.pos = Vec2 {
                    x: clamp_i64_to_fix16((self.pos.x.to_raw() as i64) + (carry.x.to_raw() as i64)),
                    y: clamp_i64_to_fix16((self.pos.y.to_raw() as i64) + (carry.y.to_raw() as i64)),
                };
            } else {
                self.support = None;
            }
        }

        self.vel.x = input_x;
        if jump_pressed && self.grounded {
            self.vel.y = self.jump_vel;
            self.grounded = false;
            self.support = None;
        }
        self.vel.y = clamp_i64_to_fix16((self.vel.y.to_raw() as i64) + (self.gravity.to_raw() as i64));

        let prev_pos = self.pos;
        let (mut next_pos, mut next_vel, terrain_grounded) = match terrain {
            Some(t) => t.resolve_box(self.pos, self.half, self.vel),
            None => (
                Vec2 {
                    x: clamp_i64_to_fix16((self.pos.x.to_raw() as i64) + (self.vel.x.to_raw() as i64)),
                    y: clamp_i64_to_fix16((self.pos.y.to_raw() as i64) + (self.vel.y.to_raw() as i64)),
                },
                self.vel,
                false,
            ),
        };

        let hx = abs_raw_i64(self.half.x);
        let hy = abs_raw_i64(self.half.y);
        let prev_x = prev_pos.x.to_raw() as i64;
        let prev_y = prev_pos.y.to_raw() as i64;
        let mut nx = next_pos.x.to_raw() as i64;
        let mut ny = next_pos.y.to_raw() as i64;
        let mut vx = next_vel.x.to_raw() as i64;
        let mut vy = next_vel.y.to_raw() as i64;

        // Horizontal resolution against solid and left/right one-way world colliders.
        let dx = nx - prev_x;
        if dx != 0 {
            let y0 = prev_y - hy;
            let y1 = prev_y + hy - 1;
            for slot in &world.slots {
                if !slot.occupied
                    || (slot.kind.bit() & KIND_SOLID) == 0
                    || (slot.category & self.collision_mask) == 0
                {
                    continue;
                }
                if matches!(slot.one_way, Some(OneWayFace::Top) | Some(OneWayFace::Bottom)) {
                    continue;
                }
                let (cx0, cy0, cx1, cy1) = box_bounds_i64(slot.box2);
                if y1 < cy0 || y0 >= cy1 {
                    continue;
                }
                let (px0, _, px1, _) = box_bounds_i64(slot.prev_box());
                if dx > 0 && slot.one_way != Some(OneWayFace::Right) {
                    if prev_x + hx <= cx0.max(px0) + 1 && nx + hx > cx0 && nx - hx < cx1 {
                        nx = cx0 - hx;
                        vx = 0;
                    }
                } else if dx < 0
                    && slot.one_way != Some(OneWayFace::Left)
                    && prev_x - hx >= cx1.min(px1) - 1
                    && nx - hx < cx1
                    && nx + hx > cx0
                {
                    nx = cx1 + hx;
                    vx = 0;
                }
            }
        }

        // Vertical resolution against solid and top/bottom one-way world colliders.
        let mut world_support: Option<(i64, Collider2Id)> = None;
        let x0 = nx - hx;
        let x1 = nx + hx - 1;
        for (idx, slot) in world.slots.iter().enumerate() {
            if !slot.occupied
                || (slot.kind.bit() & KIND_SOLID) == 0
                || (slot.category & self.collision_mask) == 0
            {
                continue;
            }
            if matches!(slot.one_way, Some(OneWayFace::Left) | Some(OneWayFace::Right)) {
                continue;
            }
            let (cx0, cy0, cx1, cy1) = box_bounds_i64(slot.box2);
            if x1 < cx0 || x0 >= cx1 {
                continue;
            }
            let (_, py0, _, py1) = box_bounds_i64(slot.prev_box());
            if vy >= 0 && slot.one_way != Some(OneWayFace::Bottom) {
                let was_above = prev_y + hy <= cy0.max(py0) + 1;
                if was_above && ny + hy >= cy0 && ny - hy < cy1 {
                    let cand_y = cy0 - hy;
                    let id = Collider2Id {
                        slot: (idx + 1) as u16,
                        generation: slot.generation,
                    };
                    let take = match world_support {
                        None => true,
                        Some((best_top, best_id)) => cy0 < best_top || (cy0 == best_top && id < best_id),
                    };
                    if take {
                        ny = cand_y;
                        vy = 0;
                        world_support = Some((cy0, id));
                    }
                }
            } else if vy < 0 && slot.one_way != Some(OneWayFace::Top) {
                let was_below = prev_y - hy >= cy1.min(py1) - 1;
                if was_below && ny - hy < cy1 && ny + hy > cy0 {
                    ny = cy1 + hy;
                    vy = 0;
                }
            }
        }

        next_pos = Vec2 {
            x: clamp_i64_to_fix16(nx),
            y: clamp_i64_to_fix16(ny),
        };
        next_vel = Vec2 {
            x: clamp_i64_to_fix16(vx),
            y: clamp_i64_to_fix16(vy),
        };

        let mut support = world_support.map(|(_, id)| id);
        if support.is_none() && vy >= 0 {
            let foot_hx = clamp_i64_to_fix16((hx - 1).max(1));
            let foot_box = Box2 {
                center: Vec2 {
                    x: next_pos.x,
                    y: clamp_i64_to_fix16(ny + hy),
                },
                half: Vec2 {
                    x: foot_hx,
                    y: Fix16::from_raw(1),
                },
            };
            if let Some((id, _)) = world.find_support(foot_box, self.collision_mask) {
                support = Some(id);
                next_vel.y = Fix16::ZERO;
            }
        }

        self.pos = next_pos;
        self.vel = next_vel;
        self.support = support;
        self.grounded = terrain_grounded || support.is_some();
    }
}

/// Waypoint polyline follower in 2D fixed-point space.
#[derive(Copy, Clone, Debug)]
pub struct Path2<'a> {
    waypoints: &'a [Vec2],
    seg_idx: usize,
    seg_dist: Fix16,
    looping: bool,
    finished: bool,
}

impl<'a> Path2<'a> {
    #[inline(always)]
    pub const fn new(waypoints: &'a [Vec2], looping: bool) -> Self {
        Self {
            waypoints,
            seg_idx: 0,
            seg_dist: Fix16::ZERO,
            looping,
            finished: waypoints.len() <= 1,
        }
    }

    pub fn reset(&mut self) {
        self.seg_idx = 0;
        self.seg_dist = Fix16::ZERO;
        self.finished = self.waypoints.len() <= 1;
    }

    #[inline(always)]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Returns the current interpolated position along the path.
    pub fn position(&self) -> Vec2 {
        match self.waypoints.len() {
            0 => Vec2::ZERO,
            1 => self.waypoints[0],
            n => {
                if self.finished && !self.looping {
                    return self.waypoints[n - 1];
                }
                let a = self.waypoints[self.seg_idx % n];
                let b_idx = if self.looping {
                    (self.seg_idx + 1) % n
                } else {
                    (self.seg_idx + 1).min(n - 1)
                };
                let b = self.waypoints[b_idx];
                let seg_len = seg_len_i64(a, b);
                if seg_len == 0 {
                    return b;
                }
                let t_raw = (((self.seg_dist.to_raw() as i64).clamp(0, seg_len)) << 16) / seg_len;
                lerp_vec2_i64(a, b, t_raw)
            }
        }
    }

    /// Advances along the path by `speed` units, returning `(position, reached_end)`.
    pub fn advance(&mut self, speed: Fix16) -> (Vec2, bool) {
        let n = self.waypoints.len();
        if n == 0 {
            self.finished = true;
            return (Vec2::ZERO, true);
        }
        if n == 1 {
            self.finished = true;
            return (self.waypoints[0], true);
        }
        if self.finished && !self.looping {
            return (self.waypoints[n - 1], true);
        }

        let mut remaining = (speed.to_raw() as i64).max(0);
        let mut reached = false;
        let seg_count = if self.looping { n } else { n - 1 };
        let mut zero_guard = 0usize;

        while remaining > 0 {
            let a = self.waypoints[self.seg_idx];
            let b_idx = (self.seg_idx + 1) % n;
            let b = self.waypoints[b_idx];
            let seg_len = seg_len_i64(a, b);
            let cur = (self.seg_dist.to_raw() as i64).max(0);
            if seg_len == 0 {
                zero_guard += 1;
                if zero_guard > seg_count {
                    reached = true;
                    break;
                }
                if self.seg_idx + 1 < seg_count {
                    self.seg_idx += 1;
                    self.seg_dist = Fix16::ZERO;
                } else if self.looping {
                    self.seg_idx = 0;
                    self.seg_dist = Fix16::ZERO;
                    reached = true;
                } else {
                    self.seg_dist = Fix16::ZERO;
                    self.finished = true;
                    reached = true;
                    break;
                }
                continue;
            }
            zero_guard = 0;
            let left = seg_len - cur;
            if remaining < left {
                self.seg_dist = clamp_i64_to_fix16(cur + remaining);
                remaining = 0;
            } else {
                remaining -= left;
                if self.seg_idx + 1 < seg_count {
                    self.seg_idx += 1;
                    self.seg_dist = Fix16::ZERO;
                } else if self.looping {
                    self.seg_idx = 0;
                    self.seg_dist = Fix16::ZERO;
                    reached = true;
                } else {
                    self.seg_idx = seg_count - 1;
                    self.seg_dist = clamp_i64_to_fix16(seg_len);
                    self.finished = true;
                    reached = true;
                    break;
                }
            }
        }

        (self.position(), reached)
    }
}

/// Smooth 2D follow camera with deadzone and world-bounds clamping.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FollowCamera2d {
    pub center: Vec2,
    pub half_view: Vec2,
    pub deadzone: Vec2,
    pub smooth: Fix16,
    pub bounds_min: Vec2,
    pub bounds_max: Vec2,
}

impl FollowCamera2d {
    #[inline(always)]
    pub const fn new(
        center: Vec2,
        half_view: Vec2,
        deadzone: Vec2,
        smooth: Fix16,
        bounds_min: Vec2,
        bounds_max: Vec2,
    ) -> Self {
        Self {
            center,
            half_view,
            deadzone,
            smooth,
            bounds_min,
            bounds_max,
        }
    }

    /// Snaps the camera center directly onto `target`, clamped to world bounds.
    pub fn snap(&mut self, target: Vec2) -> Vec2 {
        self.center = self.clamp_center(target);
        self.center
    }

    /// Updates the camera toward `target` outside `deadzone`, smooth-lerped by `smooth`,
    /// and clamped to `[bounds_min + half_view, bounds_max - half_view]`.
    pub fn step(&mut self, target: Vec2) -> Vec2 {
        let mut desired = self.center;
        let dz_x = abs_raw_i64(self.deadzone.x);
        let dz_y = abs_raw_i64(self.deadzone.y);
        let cx = self.center.x.to_raw() as i64;
        let cy = self.center.y.to_raw() as i64;
        let tx = target.x.to_raw() as i64;
        let ty = target.y.to_raw() as i64;

        if tx > cx + dz_x {
            desired.x = clamp_i64_to_fix16(tx - dz_x);
        } else if tx < cx - dz_x {
            desired.x = clamp_i64_to_fix16(tx + dz_x);
        }
        if ty > cy + dz_y {
            desired.y = clamp_i64_to_fix16(ty - dz_y);
        } else if ty < cy - dz_y {
            desired.y = clamp_i64_to_fix16(ty + dz_y);
        }

        let t = (self.smooth.to_raw() as i64).clamp(0, Fix16::ONE.to_raw() as i64);
        let next = lerp_vec2_i64(self.center, desired, t);
        self.center = self.clamp_center(next);
        self.center
    }

    fn clamp_center(&self, p: Vec2) -> Vec2 {
        let hvx = abs_raw_i64(self.half_view.x);
        let hvy = abs_raw_i64(self.half_view.y);
        let min_x = (self.bounds_min.x.to_raw() as i64) + hvx;
        let max_x = (self.bounds_max.x.to_raw() as i64) - hvx;
        let min_y = (self.bounds_min.y.to_raw() as i64) + hvy;
        let max_y = (self.bounds_max.y.to_raw() as i64) - hvy;
        let x = if min_x > max_x {
            ((self.bounds_min.x.to_raw() as i64) + (self.bounds_max.x.to_raw() as i64)) >> 1
        } else {
            (p.x.to_raw() as i64).clamp(min_x, max_x)
        };
        let y = if min_y > max_y {
            ((self.bounds_min.y.to_raw() as i64) + (self.bounds_max.y.to_raw() as i64)) >> 1
        } else {
            (p.y.to_raw() as i64).clamp(min_y, max_y)
        };
        Vec2 {
            x: clamp_i64_to_fix16(x),
            y: clamp_i64_to_fix16(y),
        }
    }
}

#[inline(always)]
fn abs_raw_i64(v: Fix16) -> i64 {
    (v.to_raw() as i64).abs()
}

#[inline(always)]
fn clamp_i64_to_fix16(v: i64) -> Fix16 {
    Fix16::from_raw(v.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

#[inline(always)]
fn box_bounds_i64(b: Box2) -> (i64, i64, i64, i64) {
    let cx = b.center.x.to_raw() as i64;
    let cy = b.center.y.to_raw() as i64;
    let hx = abs_raw_i64(b.half.x);
    let hy = abs_raw_i64(b.half.y);
    (cx - hx, cy - hy, cx + hx, cy + hy)
}

#[inline(always)]
fn swept_bounds_i64(prev: Vec2, curr: Vec2, half: Vec2) -> (i64, i64, i64, i64) {
    let hx = abs_raw_i64(half.x);
    let hy = abs_raw_i64(half.y);
    let px = prev.x.to_raw() as i64;
    let py = prev.y.to_raw() as i64;
    let cx = curr.x.to_raw() as i64;
    let cy = curr.y.to_raw() as i64;
    (px.min(cx) - hx, py.min(cy) - hy, px.max(cx) + hx, py.max(cy) + hy)
}

#[inline(always)]
fn floor_div_i64(a: i64, b: i64) -> i64 {
    let q = a / b;
    let r = a % b;
    if r != 0 && a < 0 { q - 1 } else { q }
}

#[inline(always)]
fn hash_cell2(cx: i64, cy: i64) -> usize {
    let x = (cx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let y = (cy as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    ((x ^ y) >> 16) as usize
}

#[inline(always)]
fn next_generation(generation: u16) -> u16 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

#[inline(always)]
fn filters_match(a_cat: u16, a_mask: u16, b_cat: u16, b_mask: u16) -> bool {
    (a_mask & b_cat) != 0 && (b_mask & a_cat) != 0
}

#[inline]
fn isqrt_u64(mut n: u64) -> u64 {
    let mut res: u64 = 0;
    let mut bit: u64 = 1u64 << 62;
    while bit > n {
        bit >>= 2;
    }
    while bit != 0 {
        let sum = res + bit;
        if n >= sum {
            n -= sum;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    if n > res { res + 1 } else { res }
}

#[inline]
fn seg_len_i64(a: Vec2, b: Vec2) -> i64 {
    let dx = (b.x.to_raw() as i64) - (a.x.to_raw() as i64);
    let dy = (b.y.to_raw() as i64) - (a.y.to_raw() as i64);
    let xx = (dx as i128) * (dx as i128);
    let yy = (dy as i128) * (dy as i128);
    let sum = xx + yy;
    if sum <= (u64::MAX as i128) {
        isqrt_u64(sum as u64) as i64
    } else {
        // Shift down by 4 bits (square by 8) to stay within u64 for extreme spans.
        (isqrt_u64((sum >> 8) as u64) as i64) << 4
    }
}

#[inline]
fn lerp_vec2_i64(a: Vec2, b: Vec2, t_q16: i64) -> Vec2 {
    let ax = a.x.to_raw() as i64;
    let ay = a.y.to_raw() as i64;
    let dx = (b.x.to_raw() as i64) - ax;
    let dy = (b.y.to_raw() as i64) - ay;
    Vec2 {
        x: clamp_i64_to_fix16(ax + ((dx * t_q16) >> 16)),
        y: clamp_i64_to_fix16(ay + ((dy * t_q16) >> 16)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(v: i32) -> Fix16 {
        Fix16::from_int(v)
    }

    fn v(x: i32, y: i32) -> Vec2 {
        Vec2 { x: f(x), y: f(y) }
    }

    #[test]
    fn generational_handles_reject_stale_ids() {
        let mut world = Physics2World::new(2, f(16));
        let desc = Collider2Desc {
            kind: Collider2Kind::Static,
            box2: Box2::new(v(0, 0), v(4, 4)),
            category: 1,
            mask: 1,
            one_way: None,
        };
        let a = world.insert(desc).unwrap();
        let b = world.insert(desc).unwrap();
        assert!(world.insert(desc).is_none());
        assert!(world.remove(a));
        assert!(!world.remove(a));
        assert!(world.get_box(a).is_none());
        assert!(!world.set_center(a, v(10, 10)));
        assert!(world.delta(a).is_none());

        let c = world.insert(desc).unwrap();
        assert_eq!(c.slot, a.slot);
        assert_ne!(c.generation, a.generation);
        assert!(world.get_box(a).is_none());
        assert!(world.get_box(c).is_some());
        assert!(world.get_box(b).is_some());
    }

    #[test]
    fn moving_platform_delta_support_and_carry() {
        let mut world = Physics2World::new(8, f(16));
        let mut events = Vec::new();
        let plat = world
            .insert(Collider2Desc {
                kind: Collider2Kind::Kinematic,
                box2: Box2::new(v(50, 100), v(20, 4)),
                category: 1,
                mask: 1,
                one_way: None,
            })
            .unwrap();

        let mut ch = Character2::new(v(50, 88), v(6, 8), Fix16::ZERO, f(-5));
        ch.step_with_world(&world, None, Fix16::ZERO, false);
        assert!(ch.grounded);
        assert_eq!(ch.support, Some(plat));

        // Move platform right by +5 and up by -2.
        assert!(world.set_center(plat, v(55, 98)));
        assert_eq!(world.delta(plat), Some(v(5, -2)));

        let foot = Box2::new(v(50, 96), v(5, 1));
        assert_eq!(world.find_support(foot, 1), Some((plat, v(5, -2))));

        ch.step_with_world(&world, None, Fix16::ZERO, false);
        assert_eq!(ch.pos, v(55, 86));
        assert!(ch.grounded);
        assert_eq!(ch.support, Some(plat));

        world.step(&mut events);
        assert_eq!(world.delta(plat), Some(Vec2::ZERO));
    }

    #[test]
    fn one_way_platform_blocks_from_above_only() {
        let mut world = Physics2World::new(4, f(16));
        let plat = world
            .insert(Collider2Desc {
                kind: Collider2Kind::Static,
                box2: Box2::new(v(50, 50), v(20, 4)),
                category: 1,
                mask: 1,
                one_way: Some(OneWayFace::Top),
            })
            .unwrap();

        // Jumping up from underneath passes cleanly through the platform.
        let mut ch = Character2::new(v(50, 66), v(6, 8), Fix16::ZERO, f(-8));
        ch.vel.y = f(-20);
        ch.step_with_world(&world, None, Fix16::ZERO, false);
        assert_eq!(ch.pos.y, f(46));
        assert!(!ch.grounded);
        assert_eq!(ch.support, None);

        // Falling from above lands on the platform top surface (y = 50 - 4 = 46).
        let mut ch2 = Character2::new(v(50, 34), v(6, 8), f(6), f(-8));
        ch2.step_with_world(&world, None, Fix16::ZERO, false);
        assert_eq!(ch2.pos.y, f(38));
        assert!(ch2.grounded);
        assert_eq!(ch2.support, Some(plat));
    }

    #[test]
    fn sensor_enter_stay_leave_and_swept_detection() {
        let mut world = Physics2World::new(8, f(16));
        let mut events = Vec::new();

        let s1 = world
            .insert(Collider2Desc {
                kind: Collider2Kind::Sensor,
                box2: Box2::new(v(50, 50), v(2, 20)),
                category: 0x02,
                mask: 0x01,
                one_way: None,
            })
            .unwrap();
        let s2 = world
            .insert(Collider2Desc {
                kind: Collider2Kind::Sensor,
                box2: Box2::new(v(50, 50), v(4, 20)),
                category: 0x02,
                mask: 0x01,
                one_way: None,
            })
            .unwrap();
        let fast = world
            .insert(Collider2Desc {
                kind: Collider2Kind::Kinematic,
                box2: Box2::new(v(0, 50), v(2, 2)),
                category: 0x01,
                mask: 0x02,
                one_way: None,
            })
            .unwrap();
        let ignored = world
            .insert(Collider2Desc {
                kind: Collider2Kind::Kinematic,
                box2: Box2::new(v(50, 50), v(4, 4)),
                category: 0x04,
                mask: 0x04,
                one_way: None,
            })
            .unwrap();

        // First step: no filtered overlaps.
        world.step(&mut events);
        assert!(events.is_empty());

        // Fast sweep tunnels straight across both thin sensors from x=0 to x=100.
        world.set_center(fast, v(100, 50));
        world.step(&mut events);
        assert_eq!(
            events,
            vec![
                SensorEvent {
                    sensor: s1,
                    other: fast,
                    kind: SensorEventKind::Enter
                },
                SensorEvent {
                    sensor: s2,
                    other: fast,
                    kind: SensorEventKind::Enter
                },
            ]
        );

        // Move back inside both sensors: Stay.
        world.set_center(fast, v(50, 50));
        world.step(&mut events);
        assert_eq!(
            events,
            vec![
                SensorEvent {
                    sensor: s1,
                    other: fast,
                    kind: SensorEventKind::Stay
                },
                SensorEvent {
                    sensor: s2,
                    other: fast,
                    kind: SensorEventKind::Stay
                },
            ]
        );

        // Move far away and step: Leave in deterministic order.
        world.set_center(fast, v(200, 50));
        world.step(&mut events);
        assert_eq!(
            events,
            vec![
                SensorEvent {
                    sensor: s1,
                    other: fast,
                    kind: SensorEventKind::Stay
                },
                SensorEvent {
                    sensor: s2,
                    other: fast,
                    kind: SensorEventKind::Stay
                },
            ]
        );
        // Next step commits at x=200 with no overlap -> Leave.
        world.step(&mut events);
        assert_eq!(
            events,
            vec![
                SensorEvent {
                    sensor: s1,
                    other: fast,
                    kind: SensorEventKind::Leave
                },
                SensorEvent {
                    sensor: s2,
                    other: fast,
                    kind: SensorEventKind::Leave
                },
            ]
        );
        let _ = ignored;

        // Deterministic query_aabb sorted by Collider2Id.
        let mut out = Vec::new();
        world.query_aabb(Box2::new(v(50, 50), v(10, 10)), KIND_ALL, 0xFFFF, &mut out);
        assert_eq!(out, vec![s1, s2, ignored]);
    }

    #[test]
    fn terrain2_and_character2_jump_land_and_one_way() {
        // 4x4 grid, 16px tiles: row 2 has a one-way platform, row 3 is solid floor.
        let tiles = [
            0, 0, 0, 0,
            0, 0, 0, 0,
            0, 2, 2, 0,
            1, 1, 1, 1,
        ];
        let terrain = Terrain2::new(4, 4, f(16), &tiles);
        let world = Physics2World::new(4, f(16));

        let mut ch = Character2::new(v(24, 40), v(4, 8), f(2), f(-12));
        ch.step_with_world(&world, Some(&terrain), Fix16::ZERO, false);
        assert_eq!(ch.pos.y, f(40));
        assert!(ch.grounded);

        // Jump upward through one-way tile at row 2 (y=32).
        ch.step_with_world(&world, Some(&terrain), Fix16::ZERO, true);
        assert!(!ch.grounded);
        assert!(ch.pos.y < f(32));

        // Let gravity pull character back down onto the one-way platform (top=32 -> center=24).
        for _ in 0..20 {
            ch.step_with_world(&world, Some(&terrain), Fix16::ZERO, false);
        }
        assert!(ch.grounded);
        assert_eq!(ch.pos.y, f(24));
    }

    #[test]
    fn path2_non_looping_and_looping() {
        let pts = [v(0, 0), v(10, 0), v(10, 10)];
        let mut p = Path2::new(&pts, false);
        let (pos, done) = p.advance(f(5));
        assert_eq!(pos, v(5, 0));
        assert!(!done);

        let (pos, done) = p.advance(f(10));
        assert_eq!(pos, v(10, 5));
        assert!(!done);

        let (pos, done) = p.advance(f(10));
        assert_eq!(pos, v(10, 10));
        assert!(done);
        assert!(p.is_finished());

        let loop_pts = [v(0, 0), v(10, 0)];
        let mut lp = Path2::new(&loop_pts, true);
        let (pos, wrapped) = lp.advance(f(25));
        assert_eq!(pos, v(5, 0));
        assert!(wrapped);
        assert!(!lp.is_finished());
    }

    #[test]
    fn follow_camera2d_deadzone_smooth_and_bounds() {
        let mut cam = FollowCamera2d::new(
            v(160, 112),
            v(160, 112),
            v(20, 10),
            Fix16::HALF,
            v(0, 0),
            v(640, 448),
        );

        // Inside deadzone -> stationary.
        assert_eq!(cam.step(v(175, 118)), v(160, 112));

        // Outside deadzone on +X by 40 -> desired = 200, half lerp = 180.
        assert_eq!(cam.step(v(220, 112)), v(180, 112));

        // Far beyond bounds -> clamped to [half_view, bounds_max - half_view].
        assert_eq!(cam.snap(v(1000, 1000)), v(480, 336));
        assert_eq!(cam.snap(v(-500, -500)), v(160, 112));
    }
}
