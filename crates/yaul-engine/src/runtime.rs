//! Dual-SH-2 parallel task runtime, nested profiler, event timeline, and cooperative scheduler.
//!
//! Modeled after `celsowm/libsaturn` (`parallel.h`, `profile.h`, `timeline.h`, `task.h`).
//! Zero floating-point arithmetic; `core` + `alloc` only.

use alloc::vec::Vec;

/// Queue priority for [`ParallelRuntime`] (`Urgent` executes first).
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u8)]
pub enum Priority {
    Low = 0,
    Normal = 1,
    High = 2,
    Urgent = 3,
}

/// Target processor preference for a parallel job.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ExecMode {
    Master = 0,
    Slave = 1,
    Auto = 2,
}

/// Lifecycle state of a parallel job slot.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TaskState {
    Free = 0,
    Queued = 1,
    Running = 2,
    Completed = 3,
    Failed = 4,
    Cancelled = 5,
}

/// Generational handle referencing a [`ParallelRuntime`] job slot.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ParallelHandle {
    pub slot: u16,
    pub generation: u16,
}

impl ParallelHandle {
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.generation != 0
    }
}

/// Execution telemetry reported by [`ParallelRuntime`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ParallelStats {
    pub submitted: u32,
    pub completed: u32,
    pub failed: u32,
    pub cancelled: u32,
    pub master_jobs: u32,
    pub slave_jobs: u32,
    pub queued: u32,
}

struct ParallelSlot {
    generation: u16,
    state: TaskState,
    priority: Priority,
    mode: ExecMode,
    order: u32,
    start: usize,
    end: usize,
    work: Option<fn(usize, usize)>,
}

#[cfg(feature = "saturn")]
#[repr(C)]
struct SlaveMailbox {
    work_addr: usize,
    start: usize,
    end: usize,
    state: u32, // 0 = idle, 1 = pending, 2 = running, 3 = done
}

#[cfg(feature = "saturn")]
static mut SLAVE_MAILBOX: SlaveMailbox = SlaveMailbox {
    work_addr: 0,
    start: 0,
    end: 0,
    state: 0,
};

#[cfg(feature = "saturn")]
fn slave_worker_entry() {
    use core::ptr::{read_volatile, write_volatile};
    use core::sync::atomic::{Ordering, compiler_fence};

    let mb = yaul::cpu::dual::uncached_mut_ptr(&raw mut SLAVE_MAILBOX);
    unsafe {
        if read_volatile(&raw const (*mb).state) != 1 {
            return;
        }
        write_volatile(&raw mut (*mb).state, 2);
        let work_addr = read_volatile(&raw const (*mb).work_addr);
        let start = read_volatile(&raw const (*mb).start);
        let end = read_volatile(&raw const (*mb).end);
        compiler_fence(Ordering::SeqCst);
        if work_addr != 0 {
            let func: fn(usize, usize) = core::mem::transmute(work_addr);
            func(start, end);
        }
        compiler_fence(Ordering::SeqCst);
        write_volatile(&raw mut (*mb).state, 3);
    }
    yaul::cpu::dual::notify_master();
}

/// Initializes the Slave SH-2 in polling mode with the runtime's uncached mailbox handler.
#[cfg(feature = "saturn")]
pub fn init_saturn() {
    use core::ptr::write_volatile;

    let mb = yaul::cpu::dual::uncached_mut_ptr(&raw mut SLAVE_MAILBOX);
    unsafe {
        write_volatile(&raw mut (*mb).work_addr, 0);
        write_volatile(&raw mut (*mb).start, 0);
        write_volatile(&raw mut (*mb).end, 0);
        write_volatile(&raw mut (*mb).state, 0);
    }
    yaul::cpu::dual::set_comm_mode(yaul::cpu::dual::CommMode::Polling);
    yaul::cpu::dual::set_slave_entry(Some(slave_worker_entry));
}

/// Bounded priority job queue executing work on Master SH-2 and optionally Slave SH-2.
pub struct ParallelRuntime {
    slots: Vec<ParallelSlot>,
    next_order: u32,
    active_slave_slot: Option<usize>,
    stats: ParallelStats,
}

impl ParallelRuntime {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.min(u16::MAX as usize);
        let mut slots = Vec::with_capacity(cap);
        for _ in 0..cap {
            slots.push(ParallelSlot {
                generation: 1,
                state: TaskState::Free,
                priority: Priority::Normal,
                mode: ExecMode::Auto,
                order: 0,
                start: 0,
                end: 0,
                work: None,
            });
        }
        Self {
            slots,
            next_order: 0,
            active_slave_slot: None,
            stats: ParallelStats::default(),
        }
    }

    fn alloc_slot(&mut self) -> Option<usize> {
        if let Some(idx) = self.slots.iter().position(|s| s.state == TaskState::Free) {
            return Some(idx);
        }
        // Reclaim oldest terminal slot while bumping generation so prior handles go stale.
        let mut best: Option<(usize, u32)> = None;
        for (idx, s) in self.slots.iter().enumerate() {
            if matches!(
                s.state,
                TaskState::Completed | TaskState::Failed | TaskState::Cancelled
            ) {
                match best {
                    None => best = Some((idx, s.order)),
                    Some((_, ord)) if s.order < ord => best = Some((idx, s.order)),
                    _ => {}
                }
            }
        }
        if let Some((idx, _)) = best {
            let slot = &mut self.slots[idx];
            slot.state = TaskState::Free;
            slot.work = None;
            slot.generation = slot.generation.wrapping_add(1);
            if slot.generation == 0 {
                slot.generation = 1;
            }
            return Some(idx);
        }
        None
    }

    /// Submits a single unit job (`work(0, 1)`).
    pub fn submit(
        &mut self,
        priority: Priority,
        mode: ExecMode,
        work: fn(usize, usize),
    ) -> Option<ParallelHandle> {
        self.submit_range(priority, mode, 0, 1, work)
    }

    /// Submits a range job invoking `work(start, end)`.
    pub fn submit_range(
        &mut self,
        priority: Priority,
        mode: ExecMode,
        start: usize,
        end: usize,
        work: fn(usize, usize),
    ) -> Option<ParallelHandle> {
        let idx = self.alloc_slot()?;
        let order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);

        let slot = &mut self.slots[idx];
        slot.state = TaskState::Queued;
        slot.priority = priority;
        slot.mode = mode;
        slot.order = order;
        slot.start = start;
        slot.end = end;
        slot.work = Some(work);

        self.stats.submitted = self.stats.submitted.saturating_add(1);
        self.stats.queued = self.stats.queued.saturating_add(1);

        Some(ParallelHandle {
            slot: idx as u16,
            generation: slot.generation,
        })
    }

    pub fn state(&self, handle: ParallelHandle) -> Option<TaskState> {
        if handle.generation == 0 {
            return None;
        }
        let slot = self.slots.get(handle.slot as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        Some(slot.state)
    }

    pub fn cancel(&mut self, handle: ParallelHandle) -> bool {
        if handle.generation == 0 {
            return false;
        }
        let Some(slot) = self.slots.get_mut(handle.slot as usize) else {
            return false;
        };
        if slot.generation != handle.generation || slot.state != TaskState::Queued {
            return false;
        }
        slot.state = TaskState::Cancelled;
        slot.work = None;
        self.stats.queued = self.stats.queued.saturating_sub(1);
        self.stats.cancelled = self.stats.cancelled.saturating_add(1);
        true
    }

    pub fn release(&mut self, handle: ParallelHandle) -> bool {
        if handle.generation == 0 {
            return false;
        }
        let Some(slot) = self.slots.get_mut(handle.slot as usize) else {
            return false;
        };
        if slot.generation != handle.generation {
            return false;
        }
        if !matches!(
            slot.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        ) {
            return false;
        }
        slot.state = TaskState::Free;
        slot.work = None;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        true
    }

    fn next_queued_index(&self) -> Option<usize> {
        let mut best: Option<(usize, Priority, u32)> = None;
        for (idx, s) in self.slots.iter().enumerate() {
            if s.state == TaskState::Queued {
                match best {
                    None => best = Some((idx, s.priority, s.order)),
                    Some((_, bp, bo)) => {
                        if s.priority > bp || (s.priority == bp && s.order < bo) {
                            best = Some((idx, s.priority, s.order));
                        }
                    }
                }
            }
        }
        best.map(|(idx, _, _)| idx)
    }

    #[cfg(feature = "saturn")]
    fn poll_slave_mailbox(&mut self) -> bool {
        use core::ptr::{read_volatile, write_volatile};
        use core::sync::atomic::{Ordering, compiler_fence};

        let Some(slot_idx) = self.active_slave_slot else {
            return false;
        };
        let mb = yaul::cpu::dual::uncached_mut_ptr(&raw mut SLAVE_MAILBOX);
        let st = unsafe { read_volatile(&raw const (*mb).state) };
        if st == 3 {
            compiler_fence(Ordering::SeqCst);
            unsafe {
                write_volatile(&raw mut (*mb).state, 0);
            }
            self.active_slave_slot = None;
            let slot = &mut self.slots[slot_idx];
            slot.state = TaskState::Completed;
            slot.work = None;
            self.stats.completed = self.stats.completed.saturating_add(1);
            self.stats.slave_jobs = self.stats.slave_jobs.saturating_add(1);
            return true;
        }
        false
    }

    /// Services queued jobs in descending [`Priority`] order (FIFO within equal priority).
    ///
    /// Returns the number of jobs completed during this call.
    pub fn poll(&mut self) -> usize {
        let mut finished = 0usize;

        #[cfg(feature = "saturn")]
        {
            if self.poll_slave_mailbox() {
                finished += 1;
            }
        }

        while let Some(idx) = self.next_queued_index() {
            let mode = self.slots[idx].mode;

            #[cfg(feature = "saturn")]
            {
                let wants_slave = matches!(mode, ExecMode::Slave | ExecMode::Auto);
                if wants_slave && yaul::cpu::dual::is_slave_ready() {
                    if self.active_slave_slot.is_some() {
                        if mode == ExecMode::Slave {
                            // Keep waiting for current Slave job to complete.
                            break;
                        }
                    } else if let Some(work) = self.slots[idx].work {
                        use core::ptr::write_volatile;
                        use core::sync::atomic::{Ordering, compiler_fence};

                        let start = self.slots[idx].start;
                        let end = self.slots[idx].end;
                        self.slots[idx].state = TaskState::Running;
                        self.stats.queued = self.stats.queued.saturating_sub(1);

                        let mb = yaul::cpu::dual::uncached_mut_ptr(&raw mut SLAVE_MAILBOX);
                        unsafe {
                            write_volatile(&raw mut (*mb).work_addr, work as usize);
                            write_volatile(&raw mut (*mb).start, start);
                            write_volatile(&raw mut (*mb).end, end);
                            compiler_fence(Ordering::SeqCst);
                            write_volatile(&raw mut (*mb).state, 1);
                        }
                        self.active_slave_slot = Some(idx);
                        yaul::cpu::dual::notify_slave();
                        continue;
                    }
                }
            }

            let _ = mode;
            let start = self.slots[idx].start;
            let end = self.slots[idx].end;
            let work = self.slots[idx].work.take();
            self.slots[idx].state = TaskState::Running;
            self.stats.queued = self.stats.queued.saturating_sub(1);

            if let Some(f) = work {
                f(start, end);
                self.slots[idx].state = TaskState::Completed;
                self.stats.completed = self.stats.completed.saturating_add(1);
                self.stats.master_jobs = self.stats.master_jobs.saturating_add(1);
            } else {
                self.slots[idx].state = TaskState::Failed;
                self.stats.failed = self.stats.failed.saturating_add(1);
            }
            finished += 1;
        }

        finished
    }

    /// Blocks cooperatively until `handle` reaches a terminal state.
    pub fn wait(&mut self, handle: ParallelHandle) -> Option<TaskState> {
        loop {
            match self.state(handle)? {
                TaskState::Queued | TaskState::Running => {
                    self.poll();
                }
                terminal => return Some(terminal),
            }
        }
    }

    /// Runs until all queued and active jobs reach a terminal state.
    pub fn wait_all(&mut self) {
        while self.stats.queued > 0 || self.active_slave_slot.is_some() {
            self.poll();
        }
    }

    /// Splits `0..total` into chunks of `chunk_size` across Master and (when ready on Saturn) Slave SH-2.
    pub fn parallel_for(&mut self, total: usize, chunk_size: usize, work: fn(usize, usize)) {
        if total == 0 {
            return;
        }
        let step = chunk_size.max(1);

        #[cfg(feature = "saturn")]
        {
            if yaul::cpu::dual::is_slave_ready() && total > step {
                let mid = ((total / 2 + step - 1) / step) * step;
                if mid < total {
                    let slave_handle = self.submit_range(Priority::High, ExecMode::Slave, mid, total, work);
                    let _ = self.poll();
                    let mut pos = 0usize;
                    while pos < mid {
                        let end = (pos + step).min(mid);
                        work(pos, end);
                        self.stats.master_jobs = self.stats.master_jobs.saturating_add(1);
                        self.stats.completed = self.stats.completed.saturating_add(1);
                        pos = end;
                    }
                    if let Some(h) = slave_handle {
                        let _ = self.wait(h);
                        let _ = self.release(h);
                    }
                    return;
                }
            }
        }

        let mut pos = 0usize;
        while pos < total {
            let end = (pos + step).min(total);
            if let Some(h) = self.submit_range(Priority::Normal, ExecMode::Master, pos, end, work) {
                let _ = self.wait(h);
                let _ = self.release(h);
            } else {
                work(pos, end);
                self.stats.master_jobs = self.stats.master_jobs.saturating_add(1);
                self.stats.completed = self.stats.completed.saturating_add(1);
            }
            pos = end;
        }
    }

    #[inline]
    pub fn stats(&self) -> ParallelStats {
        self.stats
    }
}

/// Profiler error bitmask matching `celsowm/libsaturn` `saturn/profile.h`.
pub const PROFILE_ERR_INVALID: u32 = 1;
pub const PROFILE_ERR_DEPTH: u32 = 2;
pub const PROFILE_ERR_ORDER: u32 = 4;
pub const PROFILE_ERR_OVERFLOW: u32 = 8;
pub const PROFILE_ERR_CLOCK: u32 = 16;

/// Accumulated timing counter for a single profiler tag.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfileCounter {
    pub inclusive: u32,
    pub exclusive: u32,
    pub calls: u32,
}

/// Active nested span entry inside [`Profiler`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfileSpan {
    pub started: u32,
    pub children: u32,
    pub tag: u32,
}

/// Nested timing accumulator modeled directly after `celsowm/libsaturn` `saturn/profile.h`.
pub struct Profiler {
    counters: Vec<ProfileCounter>,
    stack: Vec<ProfileSpan>,
    depth: usize,
    errors: u32,
    #[cfg(feature = "saturn")]
    last_frt: u16,
    #[cfg(feature = "saturn")]
    frt_ext: u32,
}

impl Profiler {
    pub fn new(counter_count: usize, stack_capacity: usize) -> Self {
        let mut p = Self {
            counters: alloc::vec![ProfileCounter::default(); counter_count],
            stack: alloc::vec![ProfileSpan::default(); stack_capacity],
            depth: 0,
            errors: 0,
            #[cfg(feature = "saturn")]
            last_frt: 0,
            #[cfg(feature = "saturn")]
            frt_ext: 0,
        };
        if counter_count == 0 || stack_capacity == 0 {
            p.errors = PROFILE_ERR_INVALID;
        }
        p
    }

    pub fn reset(&mut self) {
        for c in &mut self.counters {
            *c = ProfileCounter::default();
        }
        self.depth = 0;
        self.errors = if self.counters.is_empty() || self.stack.is_empty() {
            PROFILE_ERR_INVALID
        } else {
            0
        };
        #[cfg(feature = "saturn")]
        {
            self.last_frt = yaul::cpu::frt::count_get();
            self.frt_ext = 0;
        }
    }

    pub fn enter(&mut self, tag: usize, now: u32) -> bool {
        if self.errors != 0 {
            return false;
        }
        if tag >= self.counters.len() {
            self.errors |= PROFILE_ERR_INVALID;
            return false;
        }
        if self.depth >= self.stack.len() {
            self.errors |= PROFILE_ERR_DEPTH;
            return false;
        }
        self.stack[self.depth] = ProfileSpan {
            started: now,
            children: 0,
            tag: tag as u32,
        };
        self.depth += 1;
        true
    }

    pub fn leave(&mut self, tag: usize, now: u32) -> bool {
        if self.errors != 0 {
            return false;
        }
        if self.depth == 0 || self.stack[self.depth - 1].tag as usize != tag {
            self.errors |= PROFILE_ERR_ORDER;
            return false;
        }
        let span = self.stack[self.depth - 1];
        let elapsed = now.wrapping_sub(span.started);
        if span.children > elapsed {
            self.errors |= PROFILE_ERR_CLOCK;
            return false;
        }
        let exclusive = elapsed - span.children;
        let c = &mut self.counters[tag];
        if u32::MAX - c.inclusive < elapsed
            || u32::MAX - c.exclusive < exclusive
            || c.calls == u32::MAX
            || (self.depth > 1 && u32::MAX - self.stack[self.depth - 2].children < elapsed)
        {
            self.errors |= PROFILE_ERR_OVERFLOW;
            return false;
        }
        c.inclusive += elapsed;
        c.exclusive += exclusive;
        c.calls += 1;
        self.depth -= 1;
        if self.depth > 0 {
            self.stack[self.depth - 1].children += elapsed;
        }
        true
    }

    #[cfg(feature = "saturn")]
    #[inline]
    fn sample_frt_ext(&mut self) -> u32 {
        let raw = yaul::cpu::frt::count_get();
        let delta = raw.wrapping_sub(self.last_frt) as u32;
        self.last_frt = raw;
        self.frt_ext = self.frt_ext.wrapping_add(delta);
        self.frt_ext
    }

    /// Enters a profiler span timestamped by the SH-2 Free-Running Timer (`yaul::cpu::frt::count_get`).
    #[cfg(feature = "saturn")]
    pub fn enter_frt(&mut self, tag: usize) -> bool {
        let now = self.sample_frt_ext();
        self.enter(tag, now)
    }

    /// Leaves a profiler span timestamped by the SH-2 Free-Running Timer (`yaul::cpu::frt::count_get`).
    #[cfg(feature = "saturn")]
    pub fn leave_frt(&mut self, tag: usize) -> bool {
        let now = self.sample_frt_ext();
        self.leave(tag, now)
    }

    #[inline]
    pub fn counter(&self, tag: usize) -> Option<ProfileCounter> {
        self.counters.get(tag).copied()
    }

    #[inline]
    pub const fn errors(&self) -> u32 {
        self.errors
    }

    #[inline]
    pub const fn depth(&self) -> usize {
        self.depth
    }

    #[inline]
    pub fn is_complete(&self) -> bool {
        self.errors == 0 && self.depth == 0 && !self.counters.is_empty() && !self.stack.is_empty()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
struct TimelineEvent {
    tick: u32,
    id: u16,
    fired: bool,
}

/// Bounded tick-based event / keyframe timeline.
pub struct Timeline {
    events: Vec<TimelineEvent>,
    capacity: usize,
    current_tick: u32,
    loop_length: Option<u32>,
}

impl Timeline {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: Vec::with_capacity(capacity),
            capacity,
            current_tick: 0,
            loop_length: None,
        }
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    #[inline]
    pub const fn current_tick(&self) -> u32 {
        self.current_tick
    }

    pub fn set_loop_length(&mut self, ticks: Option<u32>) {
        self.loop_length = ticks.filter(|&t| t > 0);
    }

    /// Inserts an event at `tick` keeping events sorted by tick (FIFO for ties).
    pub fn add_event(&mut self, tick: u32, id: u16) -> bool {
        if self.events.len() >= self.capacity {
            return false;
        }
        let pos = self
            .events
            .iter()
            .position(|e| e.tick > tick)
            .unwrap_or(self.events.len());
        self.events.insert(
            pos,
            TimelineEvent {
                tick,
                id,
                fired: false,
            },
        );
        true
    }

    /// Advances the clock by `dt_ticks`, appending fired event IDs to `out_events`.
    pub fn advance(&mut self, dt_ticks: u32, out_events: &mut Vec<u16>) {
        if dt_ticks == 0 {
            return;
        }
        let mut remaining = dt_ticks;
        while remaining > 0 {
            if let Some(loop_len) = self.loop_length {
                let until_wrap = loop_len.saturating_sub(self.current_tick);
                if until_wrap == 0 {
                    self.reset();
                    continue;
                }
                let step = remaining.min(until_wrap);
                let start = self.current_tick;
                let end = start + step;
                for ev in &mut self.events {
                    if !ev.fired && ev.tick >= start && ev.tick < end {
                        ev.fired = true;
                        out_events.push(ev.id);
                    }
                }
                self.current_tick = end;
                remaining -= step;
                if self.current_tick >= loop_len {
                    self.reset();
                }
            } else {
                let start = self.current_tick;
                let end = start.saturating_add(remaining);
                for ev in &mut self.events {
                    if !ev.fired && ev.tick >= start && ev.tick < end {
                        ev.fired = true;
                        out_events.push(ev.id);
                    }
                }
                self.current_tick = end;
                break;
            }
        }
    }

    /// Rewinds to tick 0 and re-arms all scheduled events.
    pub fn reset(&mut self) {
        self.current_tick = 0;
        for ev in &mut self.events {
            ev.fired = false;
        }
    }

    /// Removes all events and resets to tick 0.
    pub fn clear(&mut self) {
        self.events.clear();
        self.current_tick = 0;
    }
}

/// Generational handle referencing a task inside [`TaskScheduler`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct TaskHandle {
    pub slot: u16,
    pub generation: u16,
}

/// Execution telemetry reported by [`TaskScheduler`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct TaskStats {
    pub ticks: u32,
    pub callbacks_run: u32,
    pub spawned: u32,
    pub despawned: u32,
    pub live: u32,
}

struct CoopTaskSlot {
    generation: u16,
    alive: bool,
    priority: i16,
    order: u32,
    period_ticks: u32,
    elapsed_ticks: u32,
    cb: Option<fn(TaskHandle, u32)>,
}

/// Fixed-capacity cooperative periodic task scheduler modeled after `libsaturn/task.h`.
///
/// Lower `priority` values execute first; equal priorities execute in spawn order.
pub struct TaskScheduler {
    slots: Vec<CoopTaskSlot>,
    next_order: u32,
    live: usize,
    stats: TaskStats,
}

impl TaskScheduler {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.min(u16::MAX as usize);
        let mut slots = Vec::with_capacity(cap);
        for _ in 0..cap {
            slots.push(CoopTaskSlot {
                generation: 1,
                alive: false,
                priority: 0,
                order: 0,
                period_ticks: 0,
                elapsed_ticks: 0,
                cb: None,
            });
        }
        Self {
            slots,
            next_order: 0,
            live: 0,
            stats: TaskStats::default(),
        }
    }

    #[inline]
    pub fn count(&self) -> usize {
        self.live
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub fn stats(&self) -> TaskStats {
        let mut s = self.stats;
        s.live = self.live as u32;
        s
    }

    pub fn spawn(
        &mut self,
        priority: i16,
        period_ticks: u32,
        cb: fn(TaskHandle, u32),
    ) -> Option<TaskHandle> {
        let (idx, slot) = self
            .slots
            .iter_mut()
            .enumerate()
            .find(|(_, s)| !s.alive)?;
        let order = self.next_order;
        self.next_order = self.next_order.wrapping_add(1);
        slot.alive = true;
        slot.priority = priority;
        slot.order = order;
        slot.period_ticks = period_ticks;
        slot.elapsed_ticks = 0;
        slot.cb = Some(cb);
        self.live += 1;
        self.stats.spawned = self.stats.spawned.saturating_add(1);
        Some(TaskHandle {
            slot: idx as u16,
            generation: slot.generation,
        })
    }

    pub fn despawn(&mut self, handle: TaskHandle) -> bool {
        if handle.generation == 0 {
            return false;
        }
        let Some(slot) = self.slots.get_mut(handle.slot as usize) else {
            return false;
        };
        if !slot.alive || slot.generation != handle.generation {
            return false;
        }
        slot.alive = false;
        slot.cb = None;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.live -= 1;
        self.stats.despawned = self.stats.despawned.saturating_add(1);
        true
    }

    pub fn is_alive(&self, handle: TaskHandle) -> bool {
        if handle.generation == 0 {
            return false;
        }
        self.slots
            .get(handle.slot as usize)
            .is_some_and(|s| s.alive && s.generation == handle.generation)
    }

    pub fn clear(&mut self) {
        for slot in &mut self.slots {
            if slot.alive {
                slot.alive = false;
                slot.cb = None;
                slot.generation = slot.generation.wrapping_add(1);
                if slot.generation == 0 {
                    slot.generation = 1;
                }
                self.stats.despawned = self.stats.despawned.saturating_add(1);
            }
        }
        self.live = 0;
    }

    /// Advances all live tasks by `dt_ticks` and executes due callbacks in priority order.
    ///
    /// Returns the number of callbacks invoked during this tick.
    pub fn tick(&mut self, dt_ticks: u32) -> usize {
        self.stats.ticks = self.stats.ticks.saturating_add(1);
        let mut order_list: Vec<(i16, u32, usize)> = Vec::with_capacity(self.live);
        for (idx, slot) in self.slots.iter().enumerate() {
            if slot.alive {
                order_list.push((slot.priority, slot.order, idx));
            }
        }
        order_list.sort_unstable_by_key(|&(prio, ord, _)| (prio, ord));

        let mut invoked = 0usize;
        for (_, _, idx) in order_list {
            let slot = &mut self.slots[idx];
            slot.elapsed_ticks = slot.elapsed_ticks.saturating_add(dt_ticks);
            let due = slot.period_ticks == 0 || slot.elapsed_ticks >= slot.period_ticks;
            if due {
                let dt_arg = slot.elapsed_ticks;
                slot.elapsed_ticks = if slot.period_ticks == 0 {
                    0
                } else {
                    slot.elapsed_ticks - slot.period_ticks
                };
                if let Some(cb) = slot.cb {
                    let handle = TaskHandle {
                        slot: idx as u16,
                        generation: slot.generation,
                    };
                    cb(handle, dt_arg);
                    invoked += 1;
                    self.stats.callbacks_run = self.stats.callbacks_run.saturating_add(1);
                }
            }
        }
        invoked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};

    static PAR_LOG_LEN: AtomicUsize = AtomicUsize::new(0);
    static mut PAR_LOG_BUF: [usize; 64] = [0; 64];
    static TASK_LOG_LEN: AtomicUsize = AtomicUsize::new(0);
    static mut TASK_LOG_BUF: [usize; 64] = [0; 64];

    fn push_par_log(v: usize) {
        let i = PAR_LOG_LEN.fetch_add(1, Ordering::SeqCst);
        if i < 64 {
            unsafe {
                let p = (&raw mut PAR_LOG_BUF).cast::<usize>();
                core::ptr::write(p.add(i), v);
            }
        }
    }

    fn read_par_log() -> Vec<usize> {
        let n = PAR_LOG_LEN.load(Ordering::SeqCst).min(64);
        let mut out = Vec::with_capacity(n);
        unsafe {
            let p = (&raw const PAR_LOG_BUF).cast::<usize>();
            for i in 0..n {
                out.push(core::ptr::read(p.add(i)));
            }
        }
        out
    }

    fn push_task_log(v: usize) {
        let i = TASK_LOG_LEN.fetch_add(1, Ordering::SeqCst);
        if i < 64 {
            unsafe {
                let p = (&raw mut TASK_LOG_BUF).cast::<usize>();
                core::ptr::write(p.add(i), v);
            }
        }
    }

    fn read_task_log() -> Vec<usize> {
        let n = TASK_LOG_LEN.load(Ordering::SeqCst).min(64);
        let mut out = Vec::with_capacity(n);
        unsafe {
            let p = (&raw const TASK_LOG_BUF).cast::<usize>();
            for i in 0..n {
                out.push(core::ptr::read(p.add(i)));
            }
        }
        out
    }

    fn job_a(_s: usize, _e: usize) {
        push_par_log(1);
    }
    fn job_b(_s: usize, _e: usize) {
        push_par_log(2);
    }
    fn job_c(_s: usize, _e: usize) {
        push_par_log(3);
    }
    fn job_d(_s: usize, _e: usize) {
        push_par_log(4);
    }

    static RANGE_SUM: AtomicUsize = AtomicUsize::new(0);
    static RANGE_HITS: AtomicUsize = AtomicUsize::new(0);

    fn range_worker(start: usize, end: usize) {
        let mut local = 0usize;
        for i in start..end {
            local += i;
        }
        RANGE_SUM.fetch_add(local, Ordering::SeqCst);
        RANGE_HITS.fetch_add(end - start, Ordering::SeqCst);
    }

    #[test]
    fn parallel_priority_and_generational_handles() {
        PAR_LOG_LEN.store(0, Ordering::SeqCst);
        let mut rt = ParallelRuntime::new(4);
        let h_low = rt.submit(Priority::Low, ExecMode::Master, job_a).unwrap();
        let h_norm1 = rt.submit(Priority::Normal, ExecMode::Auto, job_b).unwrap();
        let h_urg = rt.submit(Priority::Urgent, ExecMode::Slave, job_c).unwrap();
        let h_norm2 = rt.submit(Priority::Normal, ExecMode::Master, job_d).unwrap();

        assert_eq!(rt.poll(), 4);
        assert_eq!(read_par_log(), alloc::vec![3, 2, 4, 1]);
        assert_eq!(rt.state(h_urg), Some(TaskState::Completed));
        assert_eq!(rt.state(h_low), Some(TaskState::Completed));
        assert_eq!(rt.state(h_norm1), Some(TaskState::Completed));
        assert_eq!(rt.state(h_norm2), Some(TaskState::Completed));

        assert!(rt.release(h_low));
        assert_eq!(rt.state(h_low), None);
        let h_new = rt.submit(Priority::High, ExecMode::Master, job_a).unwrap();
        assert_eq!(h_new.slot, h_low.slot);
        assert_ne!(h_new.generation, h_low.generation);
        assert_eq!(rt.state(h_low), None);
        assert!(rt.cancel(h_new));
        assert_eq!(rt.state(h_new), Some(TaskState::Cancelled));
        assert_eq!(rt.stats().cancelled, 1);
    }

    #[test]
    fn parallel_for_covers_entire_range() {
        RANGE_SUM.store(0, Ordering::SeqCst);
        RANGE_HITS.store(0, Ordering::SeqCst);
        let mut rt = ParallelRuntime::new(8);
        rt.parallel_for(100, 17, range_worker);
        assert_eq!(RANGE_HITS.load(Ordering::SeqCst), 100);
        assert_eq!(RANGE_SUM.load(Ordering::SeqCst), 99 * 100 / 2);
        assert!(rt.stats().master_jobs >= 6);
    }

    #[test]
    fn profiler_nesting_wrap_and_errors() {
        let mut p = Profiler::new(4, 4);
        assert!(p.enter(0, u32::MAX - 50));
        assert!(p.enter(1, u32::MAX - 40));
        assert!(p.leave(1, 20)); // wrapped: 20 - (MAX-40) = 61
        assert!(p.leave(0, 40)); // wrapped: 40 - (MAX-50) = 91
        assert!(p.is_complete());

        let c0 = p.counter(0).unwrap();
        let c1 = p.counter(1).unwrap();
        assert_eq!(c1.inclusive, 61);
        assert_eq!(c1.exclusive, 61);
        assert_eq!(c1.calls, 1);
        assert_eq!(c0.inclusive, 91);
        assert_eq!(c0.exclusive, 30);
        assert_eq!(c0.calls, 1);

        // Order mismatch error
        p.reset();
        assert!(p.enter(0, 10));
        assert!(!p.leave(1, 20));
        assert_ne!(p.errors() & PROFILE_ERR_ORDER, 0);
        assert!(!p.is_complete());

        // Depth overflow error
        let mut small = Profiler::new(2, 1);
        assert!(small.enter(0, 0));
        assert!(!small.enter(1, 1));
        assert_ne!(small.errors() & PROFILE_ERR_DEPTH, 0);
    }

    #[test]
    fn timeline_events_and_looping() {
        let mut tl = Timeline::new(4);
        assert!(tl.add_event(20, 2));
        assert!(tl.add_event(0, 1));
        assert!(tl.add_event(20, 3));
        assert!(tl.add_event(50, 4));
        assert!(!tl.add_event(60, 5)); // full

        let mut fired = Vec::new();
        tl.advance(20, &mut fired);
        assert_eq!(fired, alloc::vec![1]);
        tl.advance(1, &mut fired);
        assert_eq!(fired, alloc::vec![1, 2, 3]);
        tl.advance(100, &mut fired);
        assert_eq!(fired, alloc::vec![1, 2, 3, 4]);

        tl.reset();
        tl.set_loop_length(Some(30));
        fired.clear();
        tl.advance(65, &mut fired);
        // Pass 1: [0,30)->1,2,3; Pass 2: [0,30)->1,2,3; Pass 3: [0,5)->1
        assert_eq!(fired, alloc::vec![1, 2, 3, 1, 2, 3, 1]);
    }

    fn cb_fast(_h: TaskHandle, _dt: u32) {
        push_task_log(10);
    }
    fn cb_slow(_h: TaskHandle, _dt: u32) {
        push_task_log(20);
    }

    #[test]
    fn task_scheduler_priority_and_periods() {
        TASK_LOG_LEN.store(0, Ordering::SeqCst);
        let mut sched = TaskScheduler::new(2);
        let h_slow = sched.spawn(5, 3, cb_slow).unwrap();
        let h_fast = sched.spawn(1, 0, cb_fast).unwrap();
        assert!(sched.spawn(0, 0, cb_fast).is_none());

        assert_eq!(sched.tick(1), 1); // fast only
        assert_eq!(sched.tick(1), 1); // fast only
        assert_eq!(sched.tick(1), 2); // fast (prio 1) then slow (prio 5)
        assert_eq!(read_task_log(), alloc::vec![10, 10, 10, 20]);

        assert!(sched.despawn(h_slow));
        assert!(!sched.is_alive(h_slow));
        assert!(!sched.despawn(h_slow));
        assert!(sched.is_alive(h_fast));
        assert_eq!(sched.count(), 1);
    }
}
