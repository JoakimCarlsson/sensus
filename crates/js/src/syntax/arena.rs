//! Memory for syntax trees, freed all at once.

use std::cell::{Cell, RefCell};
use std::mem::{MaybeUninit, align_of, size_of};

/// Bytes of the first chunk; each later one is twice as large, up to a limit.
const FIRST: usize = 4096;
/// Bytes of the largest usual chunk.
const LARGEST: usize = 1 << 20;

/// Hands out memory that lives as long as the arena.
#[derive(Default)]
pub struct Arena {
    /// All chunks, the current one last.
    chunks: RefCell<Vec<Box<[MaybeUninit<u64>]>>>,
    /// Address of the next free byte.
    next: Cell<usize>,
    /// Address after the current chunk.
    end: Cell<usize>,
}

impl Arena {
    /// Returns the address of `size` free bytes.
    #[inline]
    fn take(&self, size: usize, align: usize) -> usize {
        let start = self.next.get().next_multiple_of(align);
        if start + size > self.end.get() {
            return self.grow(size);
        }
        self.next.set(start + size);
        start
    }

    /// Starts a new chunk and takes its first `size` bytes.
    #[cold]
    fn grow(&self, size: usize) -> usize {
        let mut chunks = self.chunks.borrow_mut();
        let usual = (FIRST << chunks.len().min(16)).min(LARGEST);
        let words = usual.max(size).div_ceil(8);
        let mut chunk = Box::new_uninit_slice(words);
        let start = chunk.as_mut_ptr() as usize;
        self.next.set(start + size);
        self.end.set(start + words * 8);
        chunks.push(chunk);
        start
    }

    /// Moves a value into the arena.
    #[inline]
    pub fn add<T: Copy>(&self, value: T) -> &T {
        const { assert!(align_of::<T>() <= 8) };
        let place = self.take(size_of::<T>(), align_of::<T>()) as *mut T;
        unsafe {
            place.write(value);
            &*place
        }
    }

    /// Copies values into the arena.
    #[inline]
    pub fn add_slice<T: Copy>(&self, values: &[T]) -> &[T] {
        const { assert!(align_of::<T>() <= 8) };
        if values.is_empty() {
            return &[];
        }
        let place = self.take(size_of_val(values), align_of::<T>()) as *mut T;
        unsafe {
            place.copy_from_nonoverlapping(values.as_ptr(), values.len());
            std::slice::from_raw_parts(place, values.len())
        }
    }

    /// Returns the number of bytes in all chunks.
    pub fn size(&self) -> usize {
        self.chunks
            .borrow()
            .iter()
            .map(|chunk| chunk.len() * 8)
            .sum()
    }
}
