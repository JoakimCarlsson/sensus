//! The marking phase: finding every cell that is still reachable.

use crate::heap::{BLOCK, Block};
use crate::{AnyGc, Gc, HEADER, Info, Trace};
use std::collections::HashMap;
use std::ptr::NonNull;

/// A container that holds some of its cells weakly, such as a `WeakMap`.
///
/// Its [`Trace`] implementation calls [`Marker::defer_weak`] on itself. Once
/// everything strongly reachable is marked, `propagate` runs until no container
/// finds anything new, and then `clear` removes the entries that died.
pub trait Weak: Trace {
    /// Marks values whose keys are alive. Returns whether anything was marked.
    fn propagate(&self, marker: &mut Marker) -> bool;

    /// Drops the entries whose cells were not marked.
    fn clear(&self, marker: &Marker);
}

/// Collects the cells that are reachable.
pub struct Marker {
    /// Marked cells whose references have not been reported yet.
    pending: Vec<NonNull<u8>>,
    /// Weak containers found alive.
    weak: Vec<NonNull<dyn Weak>>,
    /// Cells that are marked once the cell at an address is.
    waiting: HashMap<usize, Vec<AnyGc>>,
}

impl Marker {
    /// Creates a marker with nothing marked.
    pub(crate) fn new() -> Self {
        Marker {
            pending: Vec::with_capacity(256),
            weak: Vec::new(),
            waiting: HashMap::new(),
        }
    }

    /// Marks a cell and queues it for tracing.
    #[inline]
    pub fn mark<T>(&mut self, cell: Gc<T>) {
        self.mark_address(cell.as_ptr().cast());
    }

    /// Marks a cell of unknown type and queues it for tracing.
    #[inline]
    pub fn mark_any(&mut self, cell: AnyGc) {
        self.mark_address(cell.as_ptr());
    }

    /// Reports whether a cell was found alive.
    #[inline]
    pub fn is_marked<T>(&self, cell: Gc<T>) -> bool {
        self.is_marked_any(cell.erase())
    }

    /// Reports whether a cell of unknown type was found alive.
    #[inline]
    pub fn is_marked_any(&self, cell: AnyGc) -> bool {
        let start = cell.as_ptr() as usize - HEADER;
        let block = (start & !(BLOCK - 1)) as *const Block;
        unsafe { (*block).is_marked(start) }
    }

    /// Registers a live weak container for the end of marking.
    pub fn defer_weak(&mut self, container: &dyn Weak) {
        let ptr: *const (dyn Weak + '_) = container;
        let ptr: *mut (dyn Weak + 'static) = unsafe { std::mem::transmute(ptr) };
        self.weak.push(unsafe { NonNull::new_unchecked(ptr) });
    }

    /// Marks a cell as soon as another one is, which was not found yet. This
    /// counts until all containers are asked to propagate again.
    pub fn mark_with(&mut self, key: AnyGc, value: AnyGc) {
        let place = key.as_ptr() as usize;
        self.waiting.entry(place).or_default().push(value);
    }

    /// Marks the cell whose value starts at `value`.
    #[inline]
    pub(crate) fn mark_address(&mut self, value: *mut u8) {
        let start = value as usize - HEADER;
        let block = (start & !(BLOCK - 1)) as *mut Block;
        if unsafe { (*block).set_mark(start) } {
            self.pending.push(unsafe { NonNull::new_unchecked(value) });
        }
    }

    /// Traces queued cells until none are left.
    fn drain(&mut self) {
        while let Some(value) = self.pending.pop() {
            let value = value.as_ptr();
            unsafe {
                let info = &**value.sub(HEADER).cast::<*const Info>();
                (info.trace)(value, self);
            }
            if !self.waiting.is_empty()
                && let Some(cells) = self.waiting.remove(&(value as usize))
            {
                cells.into_iter().for_each(|cell| self.mark_any(cell));
            }
        }
    }

    /// Finishes marking and clears dead entries from weak containers.
    pub(crate) fn finish(&mut self) {
        loop {
            self.drain();
            self.waiting.clear();
            let mut found = false;
            let mut index = 0;
            while index < self.weak.len() {
                let container = self.weak[index];
                found |= unsafe { container.as_ref() }.propagate(self);
                index += 1;
            }
            if !found && self.pending.is_empty() {
                break;
            }
        }
        for container in std::mem::take(&mut self.weak) {
            unsafe { container.as_ref() }.clear(self);
        }
    }
}
