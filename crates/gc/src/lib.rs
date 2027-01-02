//! The garbage-collected heap shared by JavaScript objects and DOM nodes.
//!
//! The collector is non-moving mark and sweep. Memory comes from one reserved
//! address range split into 64 KiB blocks, each holding cells of a single size.
//! The native stack and registers are scanned conservatively, so a [`Gc`] held
//! in a local variable keeps its target alive. A [`Gc`] stored in ordinary Rust
//! heap memory does not: it must be reached by the [`Trace`] implementation of
//! a live cell, by a root registered with [`Heap::add_root`], or sit in a
//! [`List`].

mod heap;
mod list;
mod marker;
mod stack;
#[cfg_attr(windows, path = "sys_windows.rs")]
mod sys;

pub use heap::{Heap, Stats};
pub use list::List;
pub use marker::{Marker, Weak};
pub use sys::{commit, map, release};

use std::any::TypeId;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ops::Deref;
use std::ptr::NonNull;

/// A value that can live on the heap and report the cells it refers to.
///
/// # Safety
///
/// `trace` must report every [`Gc`] the value holds, and `Drop` must not read
/// through any of them, because their targets may already be freed.
pub unsafe trait Trace: 'static {
    /// Returns a number that tells kinds of cells apart for
    /// [`Heap::each_live`].
    fn tag() -> u8
    where
        Self: Sized,
    {
        0
    }

    /// Reports every cell this value refers to.
    fn trace(&self, marker: &mut Marker);
}

/// What the collector knows about the type stored in a cell.
pub(crate) struct Info {
    /// Reports the references of the value at the given address.
    pub(crate) trace: unsafe fn(*const u8, &mut Marker),
    /// Runs the destructor of the value, when it has one.
    pub(crate) drop: Option<unsafe fn(*mut u8)>,
    /// Identifies the stored type.
    pub(crate) type_id: TypeId,
    /// The tag of the stored type.
    pub(crate) tag: fn() -> u8,
}

/// Carries the type information of `T` as a constant.
struct InfoOf<T>(PhantomData<T>);

impl<T: Trace> InfoOf<T> {
    /// The type information of `T`.
    const INFO: &'static Info = &Info {
        trace: trace_value::<T>,
        drop: if std::mem::needs_drop::<T>() {
            Some(drop_value::<T>)
        } else {
            None
        },
        type_id: TypeId::of::<T>(),
        tag: T::tag,
    };
}

/// Traces the `T` stored at `value`.
///
/// # Safety
///
/// `value` must point to an initialized `T`.
unsafe fn trace_value<T: Trace>(value: *const u8, marker: &mut Marker) {
    unsafe { &*value.cast::<T>() }.trace(marker);
}

/// Drops the `T` stored at `value`.
///
/// # Safety
///
/// `value` must point to an initialized `T` that is never used again.
unsafe fn drop_value<T>(value: *mut u8) {
    unsafe { value.cast::<T>().drop_in_place() };
}

/// Size of the type word in front of every value.
pub(crate) const HEADER: usize = 8;

/// A pointer to a value on the heap. Copying it is free.
pub struct Gc<T> {
    /// Address of the value, just after its type word.
    ptr: NonNull<T>,
}

impl<T> Gc<T> {
    /// Rebuilds a pointer from an address obtained with [`Gc::as_ptr`].
    ///
    /// # Safety
    ///
    /// `ptr` must come from a live `Gc<T>` or [`AnyGc`] of the same type.
    #[inline(always)]
    pub unsafe fn from_ptr(ptr: *mut T) -> Self {
        Gc {
            ptr: unsafe { NonNull::new_unchecked(ptr) },
        }
    }

    /// Returns the address of the value.
    #[inline(always)]
    pub fn as_ptr(self) -> *mut T {
        self.ptr.as_ptr()
    }

    /// Reports whether both pointers name the same cell.
    #[inline(always)]
    pub fn ptr_eq(self, other: Self) -> bool {
        self.ptr == other.ptr
    }

    /// Counts memory the value got outside the heap after it was made, like
    /// [`Heap::add_external`].
    #[inline]
    pub fn add_external(self, bytes: usize) {
        let block = (self.as_ptr() as usize & !(heap::BLOCK - 1)) as *const heap::Block;
        let count = unsafe { &*(*block).bytes };
        count.set(count.get() + bytes);
    }

    /// Forgets the type of the value.
    #[inline(always)]
    pub fn erase(self) -> AnyGc {
        AnyGc {
            ptr: self.ptr.cast(),
        }
    }
}

impl<T> Clone for Gc<T> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Gc<T> {}

impl<T> Deref for Gc<T> {
    type Target = T;

    #[inline(always)]
    fn deref(&self) -> &T {
        unsafe { self.ptr.as_ref() }
    }
}

impl<T> PartialEq for Gc<T> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.ptr == other.ptr
    }
}

impl<T> Eq for Gc<T> {}

impl<T> Hash for Gc<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.ptr.hash(state);
    }
}

impl<T> fmt::Debug for Gc<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Gc({:p})", self.ptr)
    }
}

/// A pointer to a heap value whose type is only known at run time.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct AnyGc {
    /// Address of the value, just after its type word.
    ptr: NonNull<u8>,
}

impl AnyGc {
    /// Rebuilds a pointer from an address obtained with [`AnyGc::as_ptr`].
    ///
    /// # Safety
    ///
    /// `ptr` must be the address of a live value on a [`Heap`].
    #[inline(always)]
    pub unsafe fn from_ptr(ptr: *mut u8) -> Self {
        AnyGc {
            ptr: unsafe { NonNull::new_unchecked(ptr) },
        }
    }

    /// Returns the address of the value.
    #[inline(always)]
    pub fn as_ptr(self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// Returns the typed pointer when the value is a `T`.
    pub fn downcast<T: Trace>(self) -> Option<Gc<T>> {
        let info = unsafe { &**self.as_ptr().sub(HEADER).cast::<*const Info>() };
        (info.type_id == TypeId::of::<T>()).then(|| Gc {
            ptr: self.ptr.cast(),
        })
    }
}

unsafe impl<T: Trace> Trace for Gc<T> {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        marker.mark(*self);
    }
}

unsafe impl Trace for AnyGc {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        marker.mark_any(*self);
    }
}

unsafe impl Trace for () {
    #[inline]
    fn trace(&self, _: &mut Marker) {}
}

unsafe impl<T: Trace> Trace for Option<T> {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        if let Some(value) = self {
            value.trace(marker);
        }
    }
}

unsafe impl<T: Trace> Trace for Vec<T> {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        for value in self {
            value.trace(marker);
        }
    }
}

unsafe impl<A: Trace, B: Trace> Trace for (A, B) {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
        self.1.trace(marker);
    }
}

unsafe impl<T: Trace> Trace for Box<T> {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        (**self).trace(marker);
    }
}

unsafe impl<T: Trace + Copy> Trace for std::cell::Cell<T> {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        self.get().trace(marker);
    }
}

unsafe impl<T: Trace> Trace for std::cell::RefCell<T> {
    #[inline]
    fn trace(&self, marker: &mut Marker) {
        unsafe { &*self.as_ptr() }.trace(marker);
    }
}

#[cfg(test)]
mod tests;
