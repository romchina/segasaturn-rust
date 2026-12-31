//! IRQ-safe HWRAM heap allocator powering Rust's `alloc` crate (`Vec`, `Box`, `String`, etc.).

use crate::cpu::intc;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr;

unsafe extern "C" {
    static mut __heap_start: u8;
    static mut __heap_end: u8;
}

const ALIGN_BASE: usize = 8;
const MIN_BLOCK_SIZE: usize = 16;

#[repr(C)]
struct FreeNode {
    size: usize,
    next: *mut FreeNode,
}

struct HeapInner {
    initialized: bool,
    total_bytes: usize,
    used_bytes: usize,
    alloc_count: usize,
    free_head: *mut FreeNode,
}

pub struct SaturnAllocator {
    inner: UnsafeCell<HeapInner>,
}

unsafe impl Sync for SaturnAllocator {}

#[derive(Copy, Clone, Debug)]
pub struct HeapStats {
    pub total: usize,
    pub used: usize,
    pub free: usize,
    pub alloc_count: usize,
}

#[inline(always)]
const fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

impl SaturnAllocator {
    pub const fn new() -> Self {
        Self {
            inner: UnsafeCell::new(HeapInner {
                initialized: false,
                total_bytes: 0,
                used_bytes: 0,
                alloc_count: 0,
                free_head: ptr::null_mut(),
            }),
        }
    }

    unsafe fn ensure_init(inner: &mut HeapInner) {
        if inner.initialized {
            return;
        }
        let start = align_up(ptr::addr_of_mut!(__heap_start) as usize, ALIGN_BASE);
        let end = (ptr::addr_of_mut!(__heap_end) as usize) & !(ALIGN_BASE - 1);
        let total = end.saturating_sub(start);
        inner.initialized = true;
        inner.total_bytes = total;
        inner.used_bytes = 0;
        inner.alloc_count = 0;

        if total >= MIN_BLOCK_SIZE {
            let head = start as *mut FreeNode;
            unsafe {
                (*head).size = total;
                (*head).next = ptr::null_mut();
            }
            inner.free_head = head;
        }
    }

    fn alloc_impl(&self, layout: Layout) -> *mut u8 {
        intc::without_interrupts(|| unsafe {
            let inner = &mut *self.inner.get();
            Self::ensure_init(inner);

            let req_align = layout.align().max(4);
            let req_size = layout.size().max(1);

            let mut prev: *mut FreeNode = ptr::null_mut();
            let mut cur = inner.free_head;

            while !cur.is_null() {
                let raw = cur as usize;
                let block_size = (*cur).size;
                let min_payload = raw + core::mem::size_of::<FreeNode>();
                let aligned_ptr = align_up(min_payload, req_align);
                let needed = align_up((aligned_ptr - raw) + req_size, ALIGN_BASE);

                if needed <= block_size {
                    let rem = block_size - needed;
                    let next_free = if rem >= MIN_BLOCK_SIZE {
                        let tail = (raw + needed) as *mut FreeNode;
                        (*tail).size = rem;
                        (*tail).next = (*cur).next;
                        tail
                    } else {
                        (*cur).next
                    };

                    if prev.is_null() {
                        inner.free_head = next_free;
                    } else {
                        (*prev).next = next_free;
                    }

                    let actual_used = if rem >= MIN_BLOCK_SIZE { needed } else { block_size };
                    (*cur).size = actual_used;
                    // Back-pointer right before returned pointer so dealloc recovers `raw`.
                    *((aligned_ptr - core::mem::size_of::<usize>()) as *mut usize) = raw;

                    inner.used_bytes += actual_used;
                    inner.alloc_count += 1;
                    return aligned_ptr as *mut u8;
                }

                prev = cur;
                cur = (*cur).next;
            }

            ptr::null_mut()
        })
    }

    fn dealloc_impl(&self, ptr: *mut u8) {
        if ptr.is_null() {
            return;
        }
        intc::without_interrupts(|| unsafe {
            let inner = &mut *self.inner.get();
            let raw = *((ptr as usize - core::mem::size_of::<usize>()) as *const usize);
            let node = raw as *mut FreeNode;
            let freed_size = (*node).size;

            inner.used_bytes = inner.used_bytes.saturating_sub(freed_size);
            inner.alloc_count = inner.alloc_count.saturating_sub(1);

            // Insert sorted by address to enable O(1) adjacent coalescing.
            let mut prev: *mut FreeNode = ptr::null_mut();
            let mut cur = inner.free_head;
            while !cur.is_null() && (cur as usize) < raw {
                prev = cur;
                cur = (*cur).next;
            }

            (*node).next = cur;
            if prev.is_null() {
                inner.free_head = node;
            } else {
                (*prev).next = node;
            }

            // Coalesce with next block if contiguous.
            if !cur.is_null() && raw + (*node).size == (cur as usize) {
                (*node).size += (*cur).size;
                (*node).next = (*cur).next;
            }

            // Coalesce with previous block if contiguous.
            if !prev.is_null() && (prev as usize) + (*prev).size == raw {
                (*prev).size += (*node).size;
                (*prev).next = (*node).next;
            }
        });
    }
}

unsafe impl GlobalAlloc for SaturnAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.alloc_impl(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.dealloc_impl(ptr);
    }
}

#[cfg(feature = "global-allocator")]
#[global_allocator]
static ALLOCATOR: SaturnAllocator = SaturnAllocator::new();

/// Explicitly initializes the HWRAM heap (also lazily initialized on first allocation).
pub fn init() {
    #[cfg(feature = "global-allocator")]
    intc::without_interrupts(|| unsafe {
        let inner = &mut *ALLOCATOR.inner.get();
        SaturnAllocator::ensure_init(inner);
    });
}

/// Returns current HWRAM heap usage statistics.
pub fn stats() -> HeapStats {
    #[cfg(feature = "global-allocator")]
    {
        intc::without_interrupts(|| unsafe {
            let inner = &mut *ALLOCATOR.inner.get();
            SaturnAllocator::ensure_init(inner);
            HeapStats {
                total: inner.total_bytes,
                used: inner.used_bytes,
                free: inner.total_bytes.saturating_sub(inner.used_bytes),
                alloc_count: inner.alloc_count,
            }
        })
    }
    #[cfg(not(feature = "global-allocator"))]
    {
        HeapStats {
            total: 0,
            used: 0,
            free: 0,
            alloc_count: 0,
        }
    }
}

const REGION_NUM_CLASSES: usize = 24;
const BLOCK_FLAG_USED: usize = 1;

#[repr(C)]
struct BlockHeader {
    /// Physical address of the previous block in the region (`0` for the first block).
    prev_phys: usize,
    /// Total block size (multiple of `ALIGN_BASE`) OR'd with `BLOCK_FLAG_USED`.
    size_flags: usize,
}

#[repr(C)]
struct FreeLinks {
    prev_free: *mut BlockHeader,
    next_free: *mut BlockHeader,
}

const BLOCK_HDR_SIZE: usize = core::mem::size_of::<BlockHeader>();
const FREE_LINKS_SIZE: usize = core::mem::size_of::<FreeLinks>();
const MIN_REGION_BLOCK: usize = BLOCK_HDR_SIZE + FREE_LINKS_SIZE;

struct RegionInner {
    initialized: bool,
    region_start: usize,
    region_end: usize,
    total_bytes: usize,
    used_bytes: usize,
    alloc_count: usize,
    free_mask: u32,
    heads: [*mut BlockHeader; REGION_NUM_CLASSES],
}

/// Reusable segregated power-of-two free-list allocator with O(1) class lookup and coalescing.
pub struct RegionAllocator {
    inner: UnsafeCell<RegionInner>,
}

unsafe impl Sync for RegionAllocator {}

impl RegionAllocator {
    pub const fn new() -> Self {
        Self {
            inner: UnsafeCell::new(RegionInner {
                initialized: false,
                region_start: 0,
                region_end: 0,
                total_bytes: 0,
                used_bytes: 0,
                alloc_count: 0,
                free_mask: 0,
                heads: [ptr::null_mut(); REGION_NUM_CLASSES],
            }),
        }
    }

    #[inline(always)]
    fn size_class(size: usize) -> usize {
        let base_shift = MIN_REGION_BLOCK.trailing_zeros();
        let msb = usize::BITS - 1 - size.leading_zeros();
        msb.saturating_sub(base_shift).min((REGION_NUM_CLASSES - 1) as u32) as usize
    }

    #[inline(always)]
    unsafe fn free_links(block: *mut BlockHeader) -> *mut FreeLinks {
        ((block as usize) + BLOCK_HDR_SIZE) as *mut FreeLinks
    }

    #[inline]
    unsafe fn link_free(inner: &mut RegionInner, block: *mut BlockHeader) {
        let size = unsafe { (*block).size_flags & !BLOCK_FLAG_USED };
        let cls = Self::size_class(size);
        let head = inner.heads[cls];
        unsafe {
            let links = Self::free_links(block);
            (*links).prev_free = ptr::null_mut();
            (*links).next_free = head;
            if !head.is_null() {
                (*Self::free_links(head)).prev_free = block;
            }
        }
        inner.heads[cls] = block;
        inner.free_mask |= 1u32 << cls;
    }

    #[inline]
    unsafe fn unlink_free(inner: &mut RegionInner, block: *mut BlockHeader) {
        let size = unsafe { (*block).size_flags & !BLOCK_FLAG_USED };
        let cls = Self::size_class(size);
        unsafe {
            let links = Self::free_links(block);
            let prev = (*links).prev_free;
            let next = (*links).next_free;
            if prev.is_null() {
                inner.heads[cls] = next;
                if next.is_null() {
                    inner.free_mask &= !(1u32 << cls);
                }
            } else {
                (*Self::free_links(prev)).next_free = next;
            }
            if !next.is_null() {
                (*Self::free_links(next)).prev_free = prev;
            }
        }
    }

    /// Initializes (or resets) this allocator to manage `[start, start + size)`.
    ///
    /// # Safety
    /// The caller must own `[start, start + size)` exclusively as valid writable RAM.
    pub unsafe fn init(&self, start: usize, size: usize) {
        intc::without_interrupts(|| unsafe {
            let inner = &mut *self.inner.get();
            let aligned_start = align_up(start, ALIGN_BASE);
            let aligned_end = start.saturating_add(size) & !(ALIGN_BASE - 1);
            let total = aligned_end.saturating_sub(aligned_start);

            inner.initialized = true;
            inner.region_start = aligned_start;
            inner.region_end = aligned_end;
            inner.total_bytes = total;
            inner.used_bytes = 0;
            inner.alloc_count = 0;
            inner.free_mask = 0;
            inner.heads = [ptr::null_mut(); REGION_NUM_CLASSES];

            if total >= MIN_REGION_BLOCK {
                let first = aligned_start as *mut BlockHeader;
                (*first).prev_phys = 0;
                (*first).size_flags = total;
                Self::link_free(inner, first);
            }
        });
    }

    #[inline]
    pub fn is_initialized(&self) -> bool {
        intc::without_interrupts(|| unsafe { (*self.inner.get()).initialized })
    }

    /// Allocates a block matching `layout`, returning null if uninitialized or out of memory.
    pub fn alloc(&self, layout: Layout) -> *mut u8 {
        intc::without_interrupts(|| unsafe {
            let inner = &mut *self.inner.get();
            if !inner.initialized {
                return ptr::null_mut();
            }

            let req_align = layout.align().max(core::mem::size_of::<usize>());
            let req_size = layout.size().max(1);
            let header_plus_back = BLOCK_HDR_SIZE + core::mem::size_of::<usize>();
            let min_needed = align_up(header_plus_back.saturating_add(req_size), ALIGN_BASE)
                .max(MIN_REGION_BLOCK);

            let start_cls = Self::size_class(min_needed);
            let mut mask = inner.free_mask & (!0u32 << start_cls);

            while mask != 0 {
                let cls = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                let mut cur = inner.heads[cls];

                while !cur.is_null() {
                    let raw = cur as usize;
                    let block_size = (*cur).size_flags & !BLOCK_FLAG_USED;
                    let Some(min_payload) = raw.checked_add(header_plus_back) else {
                        cur = (*Self::free_links(cur)).next_free;
                        continue;
                    };
                    let aligned_ptr = align_up(min_payload, req_align);
                    let needed = align_up(
                        aligned_ptr.saturating_sub(raw).saturating_add(req_size),
                        ALIGN_BASE,
                    )
                    .max(MIN_REGION_BLOCK);

                    if needed <= block_size {
                        Self::unlink_free(inner, cur);

                        let rem = block_size - needed;
                        let actual_used = if rem >= MIN_REGION_BLOCK {
                            let tail_addr = raw + needed;
                            let tail = tail_addr as *mut BlockHeader;
                            (*tail).prev_phys = raw;
                            (*tail).size_flags = rem;
                            let after_tail = raw + block_size;
                            if after_tail < inner.region_end {
                                (*(after_tail as *mut BlockHeader)).prev_phys = tail_addr;
                            }
                            Self::link_free(inner, tail);
                            needed
                        } else {
                            block_size
                        };

                        (*cur).size_flags = actual_used | BLOCK_FLAG_USED;
                        *((aligned_ptr - core::mem::size_of::<usize>()) as *mut usize) = raw;

                        inner.used_bytes += actual_used;
                        inner.alloc_count += 1;
                        return aligned_ptr as *mut u8;
                    }

                    cur = (*Self::free_links(cur)).next_free;
                }
            }

            ptr::null_mut()
        })
    }

    /// Frees a pointer previously returned by [`RegionAllocator::alloc`], coalescing neighbors.
    ///
    /// # Safety
    /// `ptr` must be null or a live pointer allocated by this allocator and not yet freed.
    pub unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        if ptr.is_null() {
            return;
        }
        intc::without_interrupts(|| unsafe {
            let inner = &mut *self.inner.get();
            if !inner.initialized {
                return;
            }
            let block_addr = *((ptr as usize - core::mem::size_of::<usize>()) as *const usize);
            let mut block = block_addr as *mut BlockHeader;
            let mut block_size = (*block).size_flags & !BLOCK_FLAG_USED;

            inner.used_bytes = inner.used_bytes.saturating_sub(block_size);
            inner.alloc_count = inner.alloc_count.saturating_sub(1);
            (*block).size_flags = block_size;

            // Coalesce with physically next block if free.
            let next_addr = block_addr + block_size;
            if next_addr < inner.region_end {
                let next_hdr = next_addr as *mut BlockHeader;
                if ((*next_hdr).size_flags & BLOCK_FLAG_USED) == 0 {
                    Self::unlink_free(inner, next_hdr);
                    block_size += (*next_hdr).size_flags;
                    (*block).size_flags = block_size;
                    let after_next = block_addr + block_size;
                    if after_next < inner.region_end {
                        (*(after_next as *mut BlockHeader)).prev_phys = block_addr;
                    }
                }
            }

            // Coalesce with physically previous block if free.
            let prev_addr = (*block).prev_phys;
            if prev_addr != 0 && prev_addr >= inner.region_start {
                let prev_hdr = prev_addr as *mut BlockHeader;
                if ((*prev_hdr).size_flags & BLOCK_FLAG_USED) == 0 {
                    Self::unlink_free(inner, prev_hdr);
                    let merged_size = (*prev_hdr).size_flags + block_size;
                    (*prev_hdr).size_flags = merged_size;
                    let after_merged = prev_addr + merged_size;
                    if after_merged < inner.region_end {
                        (*(after_merged as *mut BlockHeader)).prev_phys = prev_addr;
                    }
                    block = prev_hdr;
                }
            }

            Self::link_free(inner, block);
        });
    }

    pub fn stats(&self) -> HeapStats {
        intc::without_interrupts(|| unsafe {
            let inner = &*self.inner.get();
            HeapStats {
                total: inner.total_bytes,
                used: inner.used_bytes,
                free: inner.total_bytes.saturating_sub(inner.used_bytes),
                alloc_count: inner.alloc_count,
            }
        })
    }
}

/// Allocator managing Sega Saturn Low Work RAM (`0x0020_0000..0x0030_0000`, 1 MiB).
pub mod lwram {
    use super::{HeapStats, RegionAllocator};
    use core::alloc::Layout;

    pub const LWRAM_BASE: usize = 0x0020_0000;
    pub const LWRAM_SIZE: usize = 0x0010_0000;

    static ALLOCATOR: RegionAllocator = RegionAllocator::new();

    /// Explicitly initializes (or resets) the 1 MiB LWRAM region allocator.
    pub fn init() {
        unsafe { ALLOCATOR.init(LWRAM_BASE, LWRAM_SIZE) };
    }

    /// Allocates memory from LWRAM (lazily initializes on first use).
    pub fn alloc(layout: Layout) -> *mut u8 {
        if !ALLOCATOR.is_initialized() {
            init();
        }
        ALLOCATOR.alloc(layout)
    }

    /// Frees memory previously returned by [`alloc`].
    ///
    /// # Safety
    /// `ptr` must be null or a live pointer allocated from [`alloc`].
    pub unsafe fn dealloc(ptr: *mut u8, layout: Layout) {
        unsafe { ALLOCATOR.dealloc(ptr, layout) };
    }

    /// Returns current LWRAM usage statistics (lazily initializes if needed).
    pub fn stats() -> HeapStats {
        if !ALLOCATOR.is_initialized() {
            init();
        }
        ALLOCATOR.stats()
    }

    /// Owned, 4-byte-aligned byte buffer allocated from Low Work RAM (`0x0020_0000..0x0030_0000`).
    pub struct LwramBuf {
        ptr: *mut u8,
        len: usize,
        layout: Layout,
    }

    impl LwramBuf {
        /// Allocates a zero-initialized `len`-byte buffer from LWRAM aligned to 4 bytes.
        pub fn new_zeroed(len: usize) -> Option<Self> {
            if len == 0 {
                return None;
            }
            let layout = Layout::from_size_align(len, 4).ok()?;
            let ptr = alloc(layout);
            if ptr.is_null() {
                return None;
            }
            unsafe {
                core::ptr::write_bytes(ptr, 0, len);
            }
            Some(Self { ptr, len, layout })
        }

        #[inline(always)]
        pub fn as_slice(&self) -> &[u8] {
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }

        #[inline(always)]
        pub fn as_mut_slice(&mut self) -> &mut [u8] {
            unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
        }

        #[inline(always)]
        pub fn len(&self) -> usize {
            self.len
        }

        #[inline(always)]
        pub fn is_empty(&self) -> bool {
            self.len == 0
        }

        #[inline(always)]
        pub fn as_ptr(&self) -> *const u8 {
            self.ptr
        }

        #[inline(always)]
        pub fn as_mut_ptr(&mut self) -> *mut u8 {
            self.ptr
        }
    }

    impl Drop for LwramBuf {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe { dealloc(self.ptr, self.layout) };
                self.ptr = core::ptr::null_mut();
            }
        }
    }
}

/// Allocator managing Sega Saturn 1 MiB (`0x5A`) / 4 MiB (`0x5C`) Extended RAM Cartridges
/// mapped at `0x0240_0000` (cached) / `0x2240_0000` (uncached), initialized per `ST-TECH-47`.
pub mod extram {
    use super::{HeapStats, RegionAllocator};
    use crate::cpu::{cache, intc};
    use core::alloc::Layout;
    use core::ptr::{read_volatile, write_volatile};

    pub const EXTRAM_CACHED_BASE: usize = 0x0240_0000;
    pub const EXTRAM_UNCACHED_BASE: usize = 0x2240_0000;
    pub const CART_ID_ADDR: usize = 0x24FF_FFFF;
    pub const CART_ENABLE_ADDR: usize = 0x257E_FFFE;
    pub const SCU_ASR0: usize = 0x25FE_00B0;
    pub const SCU_AREF: usize = 0x25FE_00B8;

    #[derive(Copy, Clone, Debug, Eq, PartialEq)]
    pub enum CartKind {
        None,
        Ram1M,
        Ram4M,
    }

    static ALLOCATOR: RegionAllocator = RegionAllocator::new();
    static mut DETECTED_KIND: CartKind = CartKind::None;

    /// Safely detects and initializes an inserted 1 MiB or 4 MiB Extended RAM Cartridge.
    /// Does NOT modify `CART_ENABLE_ADDR` or SCU A-Bus registers unless the cartridge ID
    /// matches `0x5A` (1 MiB) or `0x5C` (4 MiB), leaving Backup RAM carts undisturbed.
    pub fn init() -> CartKind {
        let id = unsafe { read_volatile(CART_ID_ADDR as *const u8) };
        let (kind, size) = match id {
            0x5C => (CartKind::Ram4M, 4 * 1024 * 1024),
            0x5A => (CartKind::Ram1M, 512 * 1024), // Contiguous Bank 0
            _ => {
                unsafe { DETECTED_KIND = CartKind::None };
                return CartKind::None;
            }
        };

        unsafe {
            write_volatile(CART_ENABLE_ADDR as *mut u16, 0x0001);
            // Dummy uncached read + short delay to flush the SH-2 write buffer before SCU config.
            let _ = read_volatile(CART_ID_ADDR as *const u8);
            for _ in 0..64 {
                intc::nop();
            }
            write_volatile(SCU_ASR0 as *mut u32, 0x2330_1FF0);
            write_volatile(SCU_AREF as *mut u32, 0x0000_0013);
            for _ in 0..256 {
                intc::nop();
            }

            let p0 = EXTRAM_UNCACHED_BASE as *mut u32;
            let p1 = (EXTRAM_UNCACHED_BASE + size - 4) as *mut u32;
            let patterns = [(0xA55A_5AA5u32, 0x1234_5678u32), (0x5AA5_A55Au32, 0x8765_4321u32)];
            for (v0, v1) in patterns {
                write_volatile(p0, v0);
                write_volatile(p1, v1);
                if read_volatile(p0) != v0 || read_volatile(p1) != v1 {
                    DETECTED_KIND = CartKind::None;
                    return CartKind::None;
                }
            }

            cache::purge();
            ALLOCATOR.init(EXTRAM_CACHED_BASE, size);
            DETECTED_KIND = kind;
        }
        kind
    }

    #[inline(always)]
    pub fn kind() -> CartKind {
        unsafe { read_volatile(&raw const DETECTED_KIND) }
    }

    #[inline(always)]
    pub fn is_available() -> bool {
        kind() != CartKind::None && ALLOCATOR.is_initialized()
    }

    pub fn alloc(layout: Layout) -> *mut u8 {
        if !is_available() {
            return core::ptr::null_mut();
        }
        ALLOCATOR.alloc(layout)
    }

    /// Frees memory previously returned by [`alloc`].
    ///
    /// # Safety
    /// `ptr` must be null or a live pointer allocated from [`alloc`].
    pub unsafe fn dealloc(ptr: *mut u8, layout: Layout) {
        if is_available() {
            unsafe { ALLOCATOR.dealloc(ptr, layout) };
        }
    }

    pub fn stats() -> HeapStats {
        if !is_available() {
            return HeapStats {
                total: 0,
                used: 0,
                free: 0,
                alloc_count: 0,
            };
        }
        ALLOCATOR.stats()
    }

    /// Owned, 4-byte-aligned byte buffer allocated from an Extended RAM Cartridge.
    pub struct ExtramBuf {
        ptr: *mut u8,
        len: usize,
        layout: Layout,
    }

    impl ExtramBuf {
        pub fn new_zeroed(len: usize) -> Option<Self> {
            if len == 0 || !is_available() {
                return None;
            }
            let layout = Layout::from_size_align(len, 4).ok()?;
            let ptr = alloc(layout);
            if ptr.is_null() {
                return None;
            }
            unsafe {
                core::ptr::write_bytes(ptr, 0, len);
            }
            Some(Self { ptr, len, layout })
        }

        #[inline(always)]
        pub fn as_slice(&self) -> &[u8] {
            unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
        }

        #[inline(always)]
        pub fn as_mut_slice(&mut self) -> &mut [u8] {
            unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
        }

        #[inline(always)]
        pub fn len(&self) -> usize {
            self.len
        }

        #[inline(always)]
        pub fn is_empty(&self) -> bool {
            self.len == 0
        }

        #[inline(always)]
        pub fn as_ptr(&self) -> *const u8 {
            self.ptr
        }

        #[inline(always)]
        pub fn as_mut_ptr(&mut self) -> *mut u8 {
            self.ptr
        }
    }

    impl Drop for ExtramBuf {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                unsafe { dealloc(self.ptr, self.layout) };
                self.ptr = core::ptr::null_mut();
            }
        }
    }
}
