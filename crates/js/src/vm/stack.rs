//! The registers and frames of running functions.

use crate::code::{Code, Compiled, Env};
use crate::object::Obj;
use crate::syntax::ast::FunctionKind;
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

/// Where a function that is about to be added has its registers and where its
/// result goes.
#[derive(Clone, Copy)]
pub(super) struct Landing {
    /// The register of `this`, which the arguments follow.
    pub base: usize,
    /// The top of the registers before the call.
    pub old_top: usize,
    /// The register of the caller for the result.
    pub to: u16,
}

impl Frame {
    /// Reports whether all that is left to do is to return what register
    /// `result` gets from the function that was called last.
    fn is_over(&self, mut result: u16) -> bool {
        const FAR: usize = 64;
        let template = self.code.template;
        let is_plain = template.strict
            && !template.is_async
            && !template.is_generator
            && template.kind != FunctionKind::DerivedConstructor
            && self.instance.is_empty();
        let at = self.next.saturating_sub(1) as u32;
        let mut handlers = self.code.handlers.iter();
        if !is_plain || handlers.any(|own| own.start <= at && at < own.end) {
            return false;
        }
        let mut next = self.next;
        for _ in 0..FAR {
            let Some(op) = self.code.ops.get(next) else {
                return false;
            };
            next += 1;
            match op.code {
                Code::Jump if op.get_wide() >= 0 => next += op.get_wide() as usize,
                Code::Move if op.b == result => result = op.a,
                Code::Move if op.a != result => {}
                Code::Return => return op.x == 0 && op.a == result,
                _ => return false,
            }
        }
        false
    }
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
    /// Number of registers in use. It is never lower in a function than it was in
    /// its caller, as what the caller has above it would not be kept alive.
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

    /// Removes the last frame, which must exist, and frees its registers. Returns
    /// whether native code called the function, the new object it was called for
    /// and the register of the caller for the result.
    #[inline(always)]
    pub(super) fn leave(&self) -> (bool, Value, u16) {
        unsafe {
            let frames = &mut *self.frames.get();
            let last = frames.len() - 1;
            let frame = frames.as_mut_ptr().add(last);
            self.top.set((*frame).old_top);
            let left = ((*frame).is_entry, (*frame).instance, (*frame).to);
            frames.set_len(last);
            if (*frame).args.capacity() != 0 {
                (&raw mut (*frame).args).drop_in_place();
            }
            left
        }
    }

    /// Makes room for a function that an instruction calls with `count`
    /// arguments: removes the functions native code did not call since that only
    /// wait for the result of another one to return it. Returns where the new
    /// function goes.
    #[cold]
    pub(super) fn collapse(&self, landing: Landing, count: usize) -> Landing {
        let frames = unsafe { &mut *self.frames.get() };
        let first = frames.iter().rposition(|own| own.is_entry).unwrap_or(0);
        let old = frames.split_off(first);
        let mut gone: Option<Landing> = None;
        let mut shift = 0;
        let mut rest = old.into_iter().peekable();
        while let Some(mut frame) = rest.next() {
            let next = rest.peek().map(|own| (own.base, own.to));
            let (end, to) = next.unwrap_or((landing.base, landing.to));
            let start = frame.base;
            if let Some(gone) = gone.take() {
                shift = start - gone.base;
                frame.to = gone.to;
                frame.old_top = gone.old_top;
            } else if !frame.is_entry {
                frame.old_top -= shift;
            }
            frame.base = start - shift;
            if !frame.is_entry && frame.is_over(to) {
                gone = Some(Landing {
                    base: frame.base,
                    old_top: frame.old_top,
                    to: frame.to,
                });
                continue;
            }
            self.pull(start, end - start, shift);
            frames.push(frame);
        }
        let place = gone.unwrap_or(Landing {
            base: landing.base - shift,
            old_top: landing.old_top - shift,
            to: landing.to,
        });
        self.pull(landing.base, count + 1, landing.base - place.base);
        self.set_top(place.old_top);
        place
    }

    /// Moves registers down.
    fn pull(&self, start: usize, count: usize, by: usize) {
        let from = self.register(start);
        unsafe { from.sub(by).copy_from(from, count) };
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
