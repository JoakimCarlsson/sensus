//! Blocks, allocation and sweeping.

use crate::list::Tracer;
use crate::{AnyGc, Gc, HEADER, Info, InfoOf, Marker, Trace, stack, sys};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::ptr;

/// Size and alignment of a block.
pub(crate) const BLOCK: usize = 64 * 1024;
/// Address space reserved for one heap.
const RESERVE: usize = 16 << 30;
/// Number of blocks in the reservation.
const BLOCKS: usize = RESERVE / BLOCK;
/// The fewest and most blocks memory is asked for at once if more are needed.
const LEAST_STEP: usize = 16;
const MOST_STEP: usize = 256;
/// Cells are multiples of this size.
const GRAIN: usize = 16;
/// Words in a block's mark bitmap.
const MARK_WORDS: usize = BLOCK / GRAIN / 64;
/// Offset of the first cell in a block.
const FIRST: usize = size_of::<Block>().next_multiple_of(GRAIN);
/// The largest cell that shares a block with others.
const SMALL_LIMIT: usize = 8192;
/// Sizes of the cells in shared blocks.
const CLASSES: [usize; 32] = [
    16,
    32,
    48,
    64,
    80,
    96,
    112,
    128,
    144,
    160,
    176,
    192,
    208,
    224,
    240,
    256,
    320,
    384,
    448,
    512,
    640,
    768,
    896,
    1024,
    1280,
    1536,
    2048,
    2560,
    3264,
    4320,
    6480,
    SMALL_LIMIT,
];
/// Maps a size in grains, rounded up, to its class.
const CLASS_OF: [u8; SMALL_LIMIT / GRAIN + 1] = class_table();
/// Bytes allocated before the first collection.
const FIRST_THRESHOLD: usize = 16 << 20;
/// The most free blocks that keep their memory until the next collection.
const MOST_WARM: usize = 512;
/// How many blocks of other sizes are swept before a new one is taken.
const SWEPT_AT_ONCE: usize = 2;

/// Computes [`CLASS_OF`].
const fn class_table() -> [u8; SMALL_LIMIT / GRAIN + 1] {
    let mut table = [0; SMALL_LIMIT / GRAIN + 1];
    let mut grains = 0;
    let mut class = 0;
    while grains < table.len() {
        while CLASSES[class] < grains * GRAIN {
            class += 1;
        }
        table[grains] = class as u8;
        grains += 1;
    }
    table
}

/// The header at the start of every block in use.
#[repr(C)]
pub(crate) struct Block {
    /// Size of each cell in bytes.
    cell_size: usize,
    /// Address just past the last cell handed out.
    end: usize,
    /// The count of bytes of the heap the block belongs to.
    pub(crate) bytes: *const Cell<usize>,
    /// One bit for each grain that starts a marked cell.
    marks: [u64; MARK_WORDS],
}

impl Block {
    /// Returns the word and bit that stand for the cell starting at `start`.
    #[inline(always)]
    fn bit(start: usize) -> (usize, u64) {
        let grain = (start & (BLOCK - 1)) / GRAIN;
        (grain / 64, 1 << (grain % 64))
    }

    /// Reports whether the cell starting at `start` is marked.
    #[inline(always)]
    pub(crate) fn is_marked(&self, start: usize) -> bool {
        let (word, bit) = Self::bit(start);
        self.marks[word] & bit != 0
    }

    /// Marks the cell starting at `start`. Returns whether that was news.
    #[inline(always)]
    pub(crate) fn set_mark(&mut self, start: usize) -> bool {
        let (word, bit) = Self::bit(start);
        let fresh = self.marks[word] & bit == 0;
        self.marks[word] |= bit;
        fresh
    }
}

/// How a block of the reservation is used.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Holds nothing.
    Free,
    /// Holds cells of one class.
    Small,
    /// Starts a cell that spans this many blocks.
    Large(u32),
    /// Continues a large cell that starts earlier.
    Tail,
}

/// Where the next cells of one size class come from.
struct Class {
    /// Swept cells, linked through their second word.
    free: Cell<*mut u8>,
    /// Next untouched cell of the newest block.
    bump: Cell<usize>,
    /// End of the untouched cells.
    limit: Cell<usize>,
    /// Blocks not swept since the last collection.
    unswept: RefCell<Vec<u32>>,
}

/// A callback that reports roots.
type Root = Box<dyn Fn(&mut Marker)>;
/// A callback that tells which words may hold references.
type Words = Box<dyn Fn() -> Range<*const usize>>;

/// Counters describing a heap.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Bytes in cells and in the buffers they own, as last counted.
    pub bytes: usize,
    /// Collections run so far.
    pub collections: usize,
}

/// A garbage-collected heap used by one thread.
pub struct Heap {
    /// Start of the reservation as returned by the system.
    mapping: *mut u8,
    /// First block, aligned to [`BLOCK`].
    base: usize,
    /// How many blocks from the start were asked for.
    ready: Cell<usize>,
    /// How each block touched so far is used.
    uses: RefCell<Vec<Use>>,
    /// Single blocks that were emptied and can be used again.
    spare: RefCell<Vec<u32>>,
    /// Free blocks that still have their memory, as it is likely to be needed
    /// again soon.
    warm: RefCell<Vec<u32>>,
    /// Allocation state of each size class.
    classes: [Class; CLASSES.len()],
    /// Highest address of the owning thread's stack.
    stack_top: usize,
    /// Bytes allocated and still thought alive. Every block knows the place.
    bytes: Box<Cell<usize>>,
    /// Bytes at which the next collection starts.
    threshold: Cell<usize>,
    /// Bytes the last collection left.
    live: Cell<usize>,
    /// Nesting depth of [`Heap::pause`].
    paused: Cell<usize>,
    /// Collections run so far.
    collections: Cell<usize>,
    /// Root callbacks.
    roots: RefCell<Vec<Root>>,
    /// Callbacks for memory that is scanned like the native stack.
    words: RefCell<Vec<Words>>,
    /// Live [`crate::List`] buffers.
    lists: RefCell<Vec<(*const (), Tracer)>>,
    /// Whether every allocation collects, to expose missing roots.
    stress: bool,
}

impl Heap {
    /// Creates an empty heap for the current thread.
    ///
    /// With `SENSUS_GC_STRESS` set in the environment every allocation runs a
    /// collection.
    ///
    /// # Panics
    ///
    /// Panics when the address space cannot be reserved.
    pub fn new() -> Self {
        let mapping = sys::reserve(RESERVE + BLOCK);
        Heap {
            mapping,
            base: (mapping as usize).next_multiple_of(BLOCK),
            ready: Cell::new(0),
            uses: RefCell::default(),
            spare: RefCell::default(),
            warm: RefCell::default(),
            classes: std::array::from_fn(|_| Class {
                free: Cell::new(ptr::null_mut()),
                bump: Cell::new(0),
                limit: Cell::new(0),
                unswept: RefCell::default(),
            }),
            stack_top: sys::stack_top(),
            bytes: Box::default(),
            threshold: Cell::new(FIRST_THRESHOLD),
            live: Cell::new(0),
            paused: Cell::new(0),
            collections: Cell::new(0),
            roots: RefCell::default(),
            words: RefCell::default(),
            lists: RefCell::default(),
            stress: std::env::var_os("SENSUS_GC_STRESS").is_some(),
        }
    }

    /// Moves `value` to the heap. This may run a collection.
    #[inline]
    pub fn alloc<T: Trace>(&self, value: T) -> Gc<T> {
        self.alloc_extra(value, 0)
    }

    /// Moves `value` to the heap with `extra` uninitialized bytes behind it.
    ///
    /// The type's [`Trace`] implementation must know how much of the extra
    /// space is initialized. This may run a collection.
    ///
    /// # Panics
    ///
    /// Panics when the reservation is used up.
    #[inline]
    pub fn alloc_extra<T: Trace>(&self, value: T, extra: usize) -> Gc<T> {
        const { assert!(align_of::<T>() <= 8) };
        let size = HEADER + size_of::<T>() + extra;
        let cell = self.cell(size);
        let gc = unsafe {
            let target = cell.add(HEADER).cast::<T>();
            target.write(value);
            cell.cast::<*const Info>().write(InfoOf::<T>::INFO);
            Gc::from_ptr(target)
        };
        self.bytes.set(self.bytes.get() + size);
        if self.bytes.get() >= self.threshold.get() || self.stress {
            self.collect_if_allowed();
            std::hint::black_box(gc);
        }
        gc
    }

    /// Counts memory a cell owns outside the heap, so that it adds to the
    /// pressure to collect. The count is reset by each collection.
    #[inline]
    pub fn add_external(&self, bytes: usize) {
        self.bytes.set(self.bytes.get() + bytes);
    }

    /// Registers a callback that reports roots at each collection.
    pub fn add_root(&self, root: impl Fn(&mut Marker) + 'static) {
        self.roots.borrow_mut().push(Box::new(root));
    }

    /// Registers a callback that tells at each collection which words may hold
    /// references. Those that do keep their targets alive.
    pub fn add_words(&self, words: impl Fn() -> Range<*const usize> + 'static) {
        self.words.borrow_mut().push(Box::new(words));
    }

    /// Runs `body` without any collection in between.
    pub fn pause<R>(&self, body: impl FnOnce() -> R) -> R {
        self.paused.set(self.paused.get() + 1);
        let result = body();
        self.paused.set(self.paused.get() - 1);
        result
    }

    /// Returns counters describing the heap.
    pub fn stats(&self) -> Stats {
        Stats {
            bytes: self.bytes.get(),
            collections: self.collections.get(),
        }
    }

    /// Starts tracing the vector at `items`.
    pub(crate) fn add_list(&self, items: *const (), tracer: Tracer) {
        self.lists.borrow_mut().push((items, tracer));
    }

    /// Stops tracing the vector at `items`.
    pub(crate) fn remove_list(&self, items: *const ()) {
        let mut lists = self.lists.borrow_mut();
        if let Some(at) = lists.iter().rposition(|(ptr, _)| *ptr == items) {
            lists.swap_remove(at);
        }
    }

    /// Returns an unused cell of at least `size` bytes with a null type word.
    #[inline]
    fn cell(&self, size: usize) -> *mut u8 {
        if size > SMALL_LIMIT {
            return self.large_cell(size);
        }
        let index = CLASS_OF[size.div_ceil(GRAIN)] as usize;
        let class = &self.classes[index];
        let free = class.free.get();
        if !free.is_null() {
            class
                .free
                .set(unsafe { free.cast::<*mut u8>().add(1).read() });
            return free;
        }
        self.bump_cell(index)
    }

    /// Takes a cell from the newest block of a class, or makes room for one.
    fn bump_cell(&self, index: usize) -> *mut u8 {
        let class = &self.classes[index];
        let size = CLASSES[index];
        loop {
            let at = class.bump.get();
            if at + size <= class.limit.get() {
                class.bump.set(at + size);
                let block = (at & !(BLOCK - 1)) as *mut Block;
                unsafe {
                    (*block).end = at + size;
                    (*block).set_mark(at);
                }
                return at as *mut u8;
            }
            let next = class.unswept.borrow_mut().pop();
            let is_emptied = match next {
                Some(number) => self.sweep(number, Some(class)),
                None => {
                    self.sweep_some();
                    true
                }
            };
            let free = class.free.get();
            if !free.is_null() {
                class
                    .free
                    .set(unsafe { free.cast::<*mut u8>().add(1).read() });
                return free;
            }
            if !is_emptied {
                continue;
            }
            let number = self.take_blocks(1);
            self.uses.borrow_mut()[number as usize] = Use::Small;
            let start = self.address(number);
            self.init_block(start, size);
            class.bump.set(start + FIRST);
            class.limit.set(start + BLOCK);
        }
    }

    /// Sweeps a few blocks of any size that wait since the last collection, so
    /// that the next one finds little left to do and their memory is used
    /// before that of new blocks.
    fn sweep_some(&self) {
        for _ in 0..SWEPT_AT_ONCE {
            let next = self
                .classes
                .iter()
                .find_map(|class| class.unswept.borrow_mut().pop());
            let Some(number) = next else { return };
            self.sweep(number, None);
        }
    }

    /// Returns a cell with blocks of its own.
    #[cold]
    fn large_cell(&self, size: usize) -> *mut u8 {
        let count = (FIRST + size).div_ceil(BLOCK);
        let number = self.take_blocks(count);
        let mut uses = self.uses.borrow_mut();
        uses[number as usize] = Use::Large(count as u32);
        uses[number as usize + 1..number as usize + count].fill(Use::Tail);
        let start = self.address(number);
        self.init_block(start, size);
        unsafe { (*(start as *mut Block)).end = start + FIRST + size };
        (start + FIRST) as *mut u8
    }

    /// Writes the header of the block at `start`.
    fn init_block(&self, start: usize, cell_size: usize) {
        unsafe {
            (start as *mut Block).write(Block {
                cell_size,
                end: start + FIRST,
                bytes: &raw const *self.bytes,
                marks: [0; MARK_WORDS],
            });
        }
    }

    /// Finds `count` neighbouring free blocks, asks for their memory and returns
    /// the first.
    ///
    /// # Panics
    ///
    /// Panics when the reservation or the memory is used up.
    fn take_blocks(&self, count: usize) -> u32 {
        let first = self.find_blocks(count);
        let taken = first..first + count as u32;
        self.warm.borrow_mut().retain(|own| !taken.contains(own));
        let end = first as usize + count;
        let ready = self.ready.get();
        let (from, to) = match end > ready {
            true => (
                ready,
                end.max(ready + ready.clamp(LEAST_STEP, MOST_STEP))
                    .min(BLOCKS),
            ),
            false if sys::KEEPS_DISCARDED => return first,
            false => (first as usize, end),
        };
        let start = self.address(from as u32) as *mut u8;
        let is_there = unsafe { sys::commit(start, (to - from) * BLOCK) };
        assert!(is_there, "heap is out of memory");
        self.ready.set(ready.max(to));
        first
    }

    /// Finds `count` neighbouring free blocks and returns the first.
    ///
    /// # Panics
    ///
    /// Panics when the reservation is used up.
    fn find_blocks(&self, count: usize) -> u32 {
        if count == 1
            && let Some(number) = self.spare.borrow_mut().pop()
        {
            return number;
        }
        let mut uses = self.uses.borrow_mut();
        if count > 1 {
            let mut run = 0;
            for at in 0..uses.len() {
                run = if uses[at] == Use::Free { run + 1 } else { 0 };
                if run == count {
                    let first = (at + 1 - count) as u32;
                    let taken = first..first + count as u32;
                    self.spare.borrow_mut().retain(|n| !taken.contains(n));
                    return first;
                }
            }
        }
        let first = uses.len();
        assert!(first + count <= BLOCKS, "heap is out of address space");
        uses.resize(first + count, Use::Free);
        first as u32
    }

    /// Returns the address of a block.
    fn address(&self, number: u32) -> usize {
        self.base + number as usize * BLOCK
    }

    /// Runs a collection unless one is running or collections are paused.
    #[cold]
    #[inline(never)]
    fn collect_if_allowed(&self) {
        if self.paused.get() == 0 {
            self.collect();
        }
    }

    /// Collects if at least so many bytes were allocated since the last time,
    /// for when much of them is likely to be dead. What is dead is freed at
    /// once, as it may own much more than its cells.
    pub fn collect_grown(&self, least: usize) {
        if self.bytes.get() >= self.live.get() + least {
            self.collect_if_allowed();
            self.finish_sweep();
            self.cool();
        }
    }

    /// Finds everything reachable. The rest is freed as space is needed.
    pub fn collect(&self) {
        self.paused.set(self.paused.get() + 1);
        self.cool();
        self.finish_sweep();
        self.clear_marks();
        let mut marker = Marker::new();
        for root in self.roots.borrow().iter() {
            root(&mut marker);
        }
        for (items, tracer) in self.lists.borrow().iter() {
            unsafe { tracer(*items, &mut marker) };
        }
        let mut visit = |word| {
            if let Some(value) = self.find(word) {
                marker.mark_address(value);
            }
        };
        stack::scan(self.stack_top, &mut visit);
        for words in self.words.borrow().iter() {
            let Range { start, end } = words();
            let count = unsafe { end.offset_from_unsigned(start) };
            (0..count).for_each(|at| visit(unsafe { start.add(at).read() }));
        }
        marker.finish();
        self.queue_sweep();
        self.collections.set(self.collections.get() + 1);
        self.paused.set(self.paused.get() - 1);
    }

    /// Finds everything reachable and hands over the cells with a tag.
    pub fn each_live(&self, tag: u8, mut visit: impl FnMut(AnyGc)) {
        self.collect();
        let mut found = Vec::new();
        for (number, usage) in self.uses.borrow().iter().enumerate() {
            if !matches!(usage, Use::Small | Use::Large(_)) {
                continue;
            }
            let start = self.address(number as u32);
            let block = unsafe { &*(start as *const Block) };
            let mut at = start + FIRST;
            while at < block.end {
                let cell = at as *mut u8;
                if block.is_marked(at) {
                    let info = unsafe { cell.cast::<*const Info>().read().as_ref() };
                    if info.is_some_and(|info| (info.tag)() == tag) {
                        found.push(unsafe { AnyGc::from_ptr(cell.add(HEADER)) });
                    }
                }
                if matches!(usage, Use::Large(_)) {
                    break;
                }
                at += block.cell_size;
            }
        }
        found.into_iter().for_each(&mut visit);
    }

    /// Returns the value whose cell contains the address `word`, if any.
    fn find(&self, word: usize) -> Option<*mut u8> {
        let uses = self.uses.borrow();
        let mut number = word.checked_sub(self.base)? / BLOCK;
        while *uses.get(number)? == Use::Tail {
            number -= 1;
        }
        if uses[number] == Use::Free {
            return None;
        }
        let start = self.address(number as u32);
        let block = unsafe { &*(start as *const Block) };
        if word < start + FIRST || word >= block.end {
            return None;
        }
        let offset = word - start - FIRST;
        let cell = (start + FIRST + offset / block.cell_size * block.cell_size) as *mut u8;
        let used = unsafe { !cell.cast::<*const Info>().read().is_null() };
        used.then(|| unsafe { cell.add(HEADER) })
    }

    /// Resets the mark bits of every block.
    fn clear_marks(&self) {
        for (number, usage) in self.uses.borrow().iter().enumerate() {
            if matches!(usage, Use::Small | Use::Large(_)) {
                let block = self.address(number as u32) as *mut Block;
                unsafe { (*block).marks = [0; MARK_WORDS] };
            }
        }
    }

    /// Frees dead large cells and lines up small blocks to be swept lazily.
    fn queue_sweep(&self) {
        for class in &self.classes {
            class.free.set(ptr::null_mut());
        }
        let mut live = 0;
        let count = self.uses.borrow().len();
        for number in 0..count as u32 {
            let usage = self.uses.borrow()[number as usize];
            let start = self.address(number);
            let block = start as *const Block;
            match usage {
                Use::Small => {
                    let (size, marked) = unsafe {
                        let marks = &(*block).marks;
                        let marked: u32 = marks.iter().map(|word| word.count_ones()).sum();
                        ((*block).cell_size, marked as usize)
                    };
                    live += size * marked;
                    let class = &self.classes[CLASS_OF[size / GRAIN] as usize];
                    class.unswept.borrow_mut().push(number);
                }
                Use::Large(span) if unsafe { (*block).is_marked(start + FIRST) } => {
                    live += span as usize * BLOCK;
                }
                Use::Large(span) => {
                    self.free_cell((start + FIRST) as *mut u8);
                    self.free_blocks(number, span);
                }
                Use::Free | Use::Tail => {}
            }
        }
        self.bytes.set(live);
        self.live.set(live);
        self.threshold.set((live * 2).max(FIRST_THRESHOLD));
    }

    /// Runs the destructor of a cell and marks the cell unused.
    fn free_cell(&self, cell: *mut u8) {
        self.drop_cell(cell);
        unsafe { cell.cast::<*const Info>().write(ptr::null()) };
    }

    /// Runs the destructor of a cell if it is used and has one.
    #[inline]
    fn drop_cell(&self, cell: *mut u8) {
        unsafe {
            let info = cell.cast::<*const Info>().read().as_ref();
            if let Some(drop) = info.and_then(|info| info.drop) {
                drop(cell.add(HEADER));
            }
        }
    }

    /// Returns blocks and the memory behind them, except for some that are kept
    /// warm.
    fn free_blocks(&self, first: u32, count: u32) {
        let all = first..first + count;
        let mut warm = self.warm.borrow_mut();
        if warm.len() + count as usize <= MOST_WARM {
            warm.extend(all.clone());
        } else {
            unsafe { sys::discard(self.address(first) as *mut u8, count as usize * BLOCK) };
        }
        let mut uses = self.uses.borrow_mut();
        let mut spare = self.spare.borrow_mut();
        for number in all {
            uses[number as usize] = Use::Free;
            spare.push(number);
        }
    }

    /// Returns the memory of free blocks that nothing needed for a while.
    fn cool(&self) {
        let mut warm = self.warm.take();
        warm.sort_unstable();
        for run in warm.chunk_by(|one, next| next - one <= 1) {
            let count = (run[run.len() - 1] - run[0] + 1) as usize;
            unsafe { sys::discard(self.address(run[0]) as *mut u8, count * BLOCK) };
        }
    }

    /// Frees the unmarked cells of a block. With a class given, its free list
    /// receives them; an entirely empty block is returned instead unless it is
    /// the one the class still takes untouched cells from. Returns whether it was.
    fn sweep(&self, number: u32, class: Option<&Class>) -> bool {
        let start = self.address(number);
        let block = start as *mut Block;
        let (size, end) = unsafe { ((*block).cell_size, (*block).end) };
        let owner = &self.classes[CLASS_OF[size / GRAIN] as usize];
        let is_current = owner.limit.get() == start + BLOCK;
        let is_dead = unsafe { (*block).marks.iter().all(|word| *word == 0) };
        if is_dead && !is_current {
            for at in (start + FIRST..end).step_by(size) {
                self.drop_cell(at as *mut u8);
            }
            self.free_blocks(number, 1);
            return true;
        }
        let mut chain = ptr::null_mut();
        let mut at = start + FIRST;
        while at < end {
            let cell = at as *mut u8;
            unsafe {
                if !(*block).is_marked(at) {
                    if !cell.cast::<*const Info>().read().is_null() {
                        self.free_cell(cell);
                    }
                    cell.cast::<*mut u8>().add(1).write(chain);
                    chain = cell;
                }
            }
            at += size;
        }
        if let Some(class) = class {
            class.free.set(chain);
        } else {
            self.append_free(owner, chain);
        }
        false
    }

    /// Puts a chain of free cells in front of a class's free list.
    fn append_free(&self, class: &Class, chain: *mut u8) {
        if chain.is_null() {
            return;
        }
        let mut last = chain;
        unsafe {
            loop {
                let next = last.cast::<*mut u8>().add(1).read();
                if next.is_null() {
                    break;
                }
                last = next;
            }
            last.cast::<*mut u8>().add(1).write(class.free.get());
        }
        class.free.set(chain);
    }

    /// Sweeps every block still waiting from the last collection.
    fn finish_sweep(&self) {
        for class in &self.classes {
            loop {
                let next = class.unswept.borrow_mut().pop();
                let Some(number) = next else { break };
                self.sweep(number, None);
            }
        }
    }
}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        self.roots.borrow_mut().clear();
        self.words.borrow_mut().clear();
        let count = self.uses.borrow().len();
        for number in 0..count as u32 {
            let usage = self.uses.borrow()[number as usize];
            if !matches!(usage, Use::Small | Use::Large(_)) {
                continue;
            }
            let start = self.address(number);
            let block = start as *const Block;
            let (size, end) = unsafe { ((*block).cell_size, (*block).end) };
            let mut at = start + FIRST;
            while at < end {
                self.free_cell(at as *mut u8);
                at += size;
            }
        }
        unsafe { sys::release(self.mapping, RESERVE + BLOCK) };
    }
}
