//! Memory in blocks of a few sizes, of which each thread keeps some.
//!
//! Blocks of up to 32 KiB are cut from large pieces and are never given back to
//! the system: they go to a list of their size, and from there to whoever asks
//! next. A thread that has too many of a size passes some on to all others.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, UnsafeCell};
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

/// The size of the largest blocks that are kept.
const LARGEST: usize = 32 * 1024;

/// How many sizes there are: 16 to 128 in steps of 16, then four for each
/// power of two.
const SIZES: usize = 8 + 4 * 8;

/// How much is asked of the system at once.
const PIECE: usize = 1024 * 1024;

/// How many bytes in blocks of a size are passed on at once.
const BATCH: usize = 64 * 1024;

/// A block nobody uses. All are large enough for this.
struct Free {
    /// The next one in the list.
    next: *mut Free,
    /// The next list, if this is the first block of one that was passed on.
    batch: *mut Free,
}

/// Returns the number of the size that holds some bytes, at least one and at
/// most [`LARGEST`].
#[inline(always)]
fn class_of(size: usize) -> usize {
    if size <= 128 {
        return (size - 1) >> 4;
    }
    let last = size - 1;
    let power = last.ilog2() as usize;
    (power - 7) * 4 + (last >> (power - 2)) + 4
}

/// Returns how many bytes blocks have, by the number of their size.
const fn size_of_class(class: usize) -> usize {
    if class < 8 {
        return (class + 1) * 16;
    }
    let (power, part) = ((class - 8) / 4, (class - 8) % 4);
    (part + 5) << (power + 5)
}

/// The bytes of all sizes.
const BYTES: [usize; SIZES] = {
    let mut bytes = [0; SIZES];
    let mut class = 0;
    while class < SIZES {
        bytes[class] = size_of_class(class);
        class += 1;
    }
    bytes
};

/// How many blocks of each size are passed on at once. A thread has at most
/// twice as many.
const COUNTS: [usize; SIZES] = {
    let mut counts = [0; SIZES];
    let mut class = 0;
    while class < SIZES {
        counts[class] = BATCH / BYTES[class];
        class += 1;
    }
    counts
};

/// The blocks a thread has.
struct Cache {
    /// Those nobody uses, by size.
    lists: [*mut Free; SIZES],
    /// How many these are.
    counts: [usize; SIZES],
    /// The part of the last piece no block was cut from.
    rest: *mut u8,
    /// How large that is.
    left: usize,
    /// The next one no thread has.
    next: *mut Cache,
}

impl Cache {
    /// Starts without any blocks.
    const EMPTY: Cache = Cache {
        lists: [null_mut(); SIZES],
        counts: [0; SIZES],
        rest: null_mut(),
        left: 0,
        next: null_mut(),
    };

    /// Returns a block of a size, or null if there is no memory.
    ///
    /// # Safety
    ///
    /// No other thread may use the cache.
    #[inline(always)]
    unsafe fn take(&mut self, class: usize) -> *mut u8 {
        let first = self.lists[class];
        if first.is_null() {
            return unsafe { self.make(class) };
        }
        self.lists[class] = unsafe { (*first).next };
        self.counts[class] -= 1;
        first.cast()
    }

    /// Returns a block of a size of which none is left: one that was passed on
    /// or a new one.
    ///
    /// # Safety
    ///
    /// No other thread may use the cache.
    #[cold]
    unsafe fn make(&mut self, class: usize) -> *mut u8 {
        let bytes = BYTES[class];
        if self.left < bytes || !SHARED.is_empty(class) {
            let passed = SHARED.with(|shared| {
                let first = shared.batches[class];
                if !first.is_null() {
                    shared.batches[class] = unsafe { (*first).batch };
                }
                SHARED.note(class, shared.batches[class].is_null());
                first
            });
            if !passed.is_null() {
                self.lists[class] = unsafe { (*passed).next };
                self.counts[class] = COUNTS[class] - 1;
                return passed.cast();
            }
        }
        if self.left < bytes {
            let layout = unsafe { Layout::from_size_align_unchecked(PIECE, 16) };
            let piece = unsafe { System.alloc(layout) };
            if piece.is_null() {
                return piece;
            }
            (self.rest, self.left) = (piece, PIECE);
        }
        let block = self.rest;
        self.rest = unsafe { block.add(bytes) };
        self.left -= bytes;
        block
    }

    /// Takes a block back, and passes some on if there are too many.
    ///
    /// # Safety
    ///
    /// The block must be of that size and not in use, and no other thread may
    /// use the cache.
    #[inline(always)]
    unsafe fn give(&mut self, block: *mut u8, class: usize) {
        let block: *mut Free = block.cast();
        unsafe { (*block).next = self.lists[class] };
        self.lists[class] = block;
        self.counts[class] += 1;
        if self.counts[class] >= 2 * COUNTS[class] {
            unsafe { self.pass_on(class) };
        }
    }

    /// Passes blocks of a size on to all threads.
    ///
    /// # Safety
    ///
    /// No other thread may use the cache.
    #[cold]
    unsafe fn pass_on(&mut self, class: usize) {
        let first = self.lists[class];
        let mut last = first;
        for _ in 1..COUNTS[class] {
            last = unsafe { (*last).next };
        }
        self.lists[class] = unsafe { (*last).next };
        self.counts[class] -= COUNTS[class];
        unsafe { (*last).next = null_mut() };
        SHARED.with(|shared| {
            unsafe { (*first).batch = shared.batches[class] };
            shared.batches[class] = first;
            SHARED.note(class, false);
        });
    }
}

/// What all threads share.
struct Pool {
    /// Lists of blocks that were passed on, by size.
    batches: [*mut Free; SIZES],
    /// The caches of threads that ended.
    caches: *mut Cache,
}

/// The pool with a lock, which is held only for a few steps.
struct Shared {
    /// Whether a thread uses it.
    is_locked: AtomicBool,
    /// Whether there are no lists, by size. This is a hint for those who do not
    /// have the lock.
    are_empty: [AtomicBool; SIZES],
    /// What it holds.
    pool: UnsafeCell<Pool>,
}

/// The lock lets only one thread at a time to what is inside.
unsafe impl Sync for Shared {}

/// What all threads share.
static SHARED: Shared = Shared {
    is_locked: AtomicBool::new(false),
    are_empty: [const { AtomicBool::new(true) }; SIZES],
    pool: UnsafeCell::new(Pool {
        batches: [null_mut(); SIZES],
        caches: null_mut(),
    }),
};

impl Shared {
    /// Reports whether there seem to be no lists of a size.
    fn is_empty(&self, class: usize) -> bool {
        self.are_empty[class].load(Ordering::Relaxed)
    }

    /// Notes whether there are no lists of a size.
    fn note(&self, class: usize, is_empty: bool) {
        self.are_empty[class].store(is_empty, Ordering::Relaxed);
    }

    /// Works with the pool while no other thread does. The work must not ask for
    /// memory other than from the system, and must not panic.
    fn with<T>(&self, work: impl FnOnce(&mut Pool) -> T) -> T {
        while self.is_locked.swap(true, Ordering::Acquire) {
            std::thread::yield_now();
        }
        let made = work(unsafe { &mut *self.pool.get() });
        self.is_locked.store(false, Ordering::Release);
        made
    }
}

/// Gives the cache of a thread back when that ends.
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        let own = CACHE.replace(null_mut());
        IS_LATE.set(true);
        if !own.is_null() {
            SHARED.with(|shared| {
                unsafe { (*own).next = shared.caches };
                shared.caches = own;
            });
        }
    }
}

thread_local! {
    /// The cache of this thread, once it asked for memory.
    static CACHE: Cell<*mut Cache> = const { Cell::new(null_mut()) };
    /// Whether this thread gave its cache back.
    static IS_LATE: Cell<bool> = const { Cell::new(false) };
    /// Gives the cache back in the end.
    static GUARD: Guard = const { Guard };
}

/// Returns a cache for this thread, which has none, or null if it is about to
/// end or if there is no memory.
#[cold]
fn adopt() -> *mut Cache {
    if IS_LATE.get() {
        return null_mut();
    }
    let mut own = SHARED.with(|shared| {
        let first = shared.caches;
        if !first.is_null() {
            shared.caches = unsafe { (*first).next };
        }
        first
    });
    if own.is_null() {
        own = unsafe { System.alloc(Layout::new::<Cache>()) }.cast();
        if own.is_null() {
            return own;
        }
        unsafe { own.write(Cache::EMPTY) };
    }
    CACHE.set(own);
    let _ = GUARD.try_with(|_| ());
    own
}

/// Works with the cache of this thread.
#[inline(always)]
fn with_cache<T>(work: impl FnOnce(&mut Cache) -> T) -> T {
    let mut own = CACHE.get();
    if own.is_null() {
        own = adopt();
    }
    if own.is_null() {
        return with_late(work);
    }
    work(unsafe { &mut *own })
}

/// The cache of threads that are about to end and gave theirs back.
struct Late {
    /// Whether a thread uses it.
    is_locked: AtomicBool,
    /// The cache.
    cache: UnsafeCell<Cache>,
}

/// The lock lets only one thread at a time to what is inside.
unsafe impl Sync for Late {}

/// The cache of threads that are about to end and gave theirs back.
static LATE: Late = Late {
    is_locked: AtomicBool::new(false),
    cache: UnsafeCell::new(Cache::EMPTY),
};

/// Works with the cache of threads that gave theirs back.
#[cold]
fn with_late<T>(work: impl FnOnce(&mut Cache) -> T) -> T {
    while LATE.is_locked.swap(true, Ordering::Acquire) {
        std::thread::yield_now();
    }
    let made = work(unsafe { &mut *LATE.cache.get() });
    LATE.is_locked.store(false, Ordering::Release);
    made
}

/// Memory for a program. Large blocks come from the system.
pub struct Heap;

/// Reports whether something is kept in lists.
#[inline(always)]
fn is_small(layout: Layout) -> bool {
    layout.size() <= LARGEST && layout.align() <= 16
}

/// Blocks are given out once until they are given back, are as large as their
/// size says, and start at multiples of 16 bytes.
unsafe impl GlobalAlloc for Heap {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !is_small(layout) {
            return unsafe { System.alloc(layout) };
        }
        let class = class_of(layout.size().max(1));
        with_cache(|cache| unsafe { cache.take(class) })
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if !is_small(layout) {
            return unsafe { System.dealloc(block, layout) };
        }
        let class = class_of(layout.size().max(1));
        with_cache(|cache| unsafe { cache.give(block, class) });
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !is_small(layout) {
            return unsafe { System.alloc_zeroed(layout) };
        }
        let block = unsafe { self.alloc(layout) };
        if !block.is_null() {
            unsafe { ptr::write_bytes(block, 0, layout.size()) };
        }
        block
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let wanted = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        match (is_small(layout), is_small(wanted)) {
            (false, false) => return unsafe { System.realloc(block, layout, size) },
            (true, true) if class_of(layout.size().max(1)) == class_of(size.max(1)) => {
                return block;
            }
            _ => {}
        }
        let made = unsafe { self.alloc(wanted) };
        if !made.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(block, made, layout.size().min(size));
                self.dealloc(block, layout);
            }
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every size gets the smallest block it fits into.
    #[test]
    fn finds_sizes() {
        for size in 1..=LARGEST {
            let class = class_of(size);
            assert!(BYTES[class] >= size && BYTES[class].is_multiple_of(16));
            assert!(class == 0 || BYTES[class - 1] < size);
        }
        assert_eq!(class_of(LARGEST), SIZES - 1);
    }

    /// Blocks hold what is written to them while threads give back what others
    /// asked for, and end.
    #[test]
    fn keeps_what_is_written() {
        /// Fills a block with a pattern of its own.
        fn make(seed: usize) -> (usize, Layout, u8) {
            let size = seed.wrapping_mul(0x9e37_79b9) % 40_000 + 1;
            let layout = Layout::from_size_align(size, 8).unwrap();
            let block = unsafe { Heap.alloc(layout) };
            assert!((block as usize).is_multiple_of(16));
            unsafe { ptr::write_bytes(block, seed as u8, size) };
            (block as usize, layout, seed as u8)
        }
        let (send, receive) = std::sync::mpsc::sync_channel::<(usize, Layout, u8)>(500);
        let receive = std::sync::Mutex::new(receive);
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let send = send.clone();
                scope.spawn(move || {
                    for at in 0..5000 {
                        let (block, layout, seed) = make(at * 4 + thread);
                        let half = layout.size() / 2 + 1;
                        let block = unsafe { Heap.realloc(block as *mut u8, layout, half) };
                        let layout = Layout::from_size_align(half, 8).unwrap();
                        send.send((block as usize, layout, seed)).unwrap();
                    }
                });
            }
            drop(send);
            for _ in 0..3 {
                scope.spawn(|| {
                    loop {
                        let next = receive.lock().unwrap().recv();
                        let Ok((block, layout, seed)) = next else {
                            break;
                        };
                        let block = block as *mut u8;
                        let kept = unsafe { std::slice::from_raw_parts(block, layout.size()) };
                        assert!(kept.iter().all(|byte| *byte == seed));
                        unsafe { Heap.dealloc(block, layout) };
                    }
                });
            }
        });
    }
}
