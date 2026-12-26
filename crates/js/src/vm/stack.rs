//! The registers and frames of running functions.

use crate::code::{Compiled, Env};
use crate::object::Obj;
use crate::value::Value;
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, UnsafeCell};

/// Number of registers all running functions have together.
pub(super) const REGISTERS: usize = 1 << 20;
/// Number of functions that can run at once.
pub(super) const FRAMES: usize = 10_000;

/// A running function.
#[derive(Clone)]
pub(super) struct Frame {
    /// The instructions.
    pub code: Gc<Compiled>,
    /// The function.
    pub function: Obj,
    /// The environment the function was made in.
    pub env: Option<Gc<Env>>,
    /// `new.target`
    pub new_target: Value,
    /// The new object if the function was called with `new` by an instruction,
    /// or empty.
    pub instance: Value,
    /// The generator the function belongs to once it was started.
    pub generator: Option<Obj>,
    /// All arguments, if the function looks at them.
    pub args: Vec<Value>,
    /// The first register.
    pub base: usize,
    /// The top of the registers before the call.
    pub old_top: usize,
    /// The next instruction, kept up to date before anything that may fail.
    pub next: usize,
    /// The register of the caller for the result.
    pub to: u16,
    /// Whether native code called the function.
    pub is_entry: bool,
}

unsafe impl Trace for Frame {
    fn trace(&self, marker: &mut Marker) {
        self.code.trace(marker);
        self.function.trace(marker);
        self.env.trace(marker);
        self.new_target.trace(marker);
        self.instance.trace(marker);
        self.generator.trace(marker);
        self.args.trace(marker);
    }
}

/// The registers and frames. Neither ever moves in memory.
pub struct Stack {
    /// The registers. Those below `top` have a value.
    registers: UnsafeCell<Vec<Value>>,
    /// The frames, the running function last.
    frames: UnsafeCell<Vec<Frame>>,
    /// Number of registers in use.
    top: Cell<usize>,
}

impl Stack {
    /// Creates an empty stack. The system provides memory as it is touched.
    pub(super) fn new() -> Stack {
        Stack {
            registers: UnsafeCell::new(Vec::with_capacity(REGISTERS)),
            frames: UnsafeCell::new(Vec::with_capacity(FRAMES)),
            top: Cell::new(0),
        }
    }

    /// Returns the address of a register.
    #[inline(always)]
    pub(super) fn register(&self, number: usize) -> *mut Value {
        unsafe { (*self.registers.get()).as_mut_ptr().add(number) }
    }

    /// Returns the number of registers in use.
    #[inline(always)]
    pub(super) fn top(&self) -> usize {
        self.top.get()
    }

    /// Changes the number of registers in use. All of them must have a value.
    #[inline(always)]
    pub(super) fn set_top(&self, top: usize) {
        self.top.set(top);
    }

    /// Returns the number of frames.
    #[inline(always)]
    pub(super) fn depth(&self) -> usize {
        unsafe { (*self.frames.get()).len() }
    }

    /// Returns the address of the last frame, which must exist.
    #[inline(always)]
    pub(super) fn frame(&self) -> *mut Frame {
        unsafe {
            let frames = &mut *self.frames.get();
            frames.as_mut_ptr().add(frames.len() - 1)
        }
    }

    /// Returns the frames, the running function last.
    pub(super) fn frames(&self) -> &[Frame] {
        unsafe { &*self.frames.get() }
    }

    /// Adds a frame. There must be room for it.
    #[inline(always)]
    pub(super) fn push(&self, frame: Frame) {
        debug_assert!(self.depth() < FRAMES);
        unsafe { (*self.frames.get()).push(frame) };
    }

    /// Removes the last frame, which must exist, and frees its registers.
    #[inline(always)]
    pub(super) fn pop(&self) -> Frame {
        let frame = unsafe { (*self.frames.get()).pop().unwrap_unchecked() };
        self.top.set(frame.old_top);
        frame
    }
}

unsafe impl Trace for Stack {
    fn trace(&self, marker: &mut Marker) {
        for number in 0..self.top.get() {
            unsafe { self.register(number).read() }.trace(marker);
        }
        unsafe { &*self.frames.get() }.trace(marker);
    }
}
