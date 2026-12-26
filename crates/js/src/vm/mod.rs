//! The engine: its heap, what all programs in it share, and realms.

use crate::object::Obj;
use crate::shape::Shape;
use crate::symbol::{Atoms, Key};
use crate::value::Value;
use dom::FastMap;
use gc::{Gc, Heap, Marker, Trace, Weak};
use std::cell::{Cell, RefCell};

/// Bytes of native stack that programs may use.
const STACK_SIZE: usize = 6 << 20;

/// The kinds of errors the language has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum ErrorKind {
    /// `Error`
    Plain,
    /// `EvalError`
    Eval,
    /// `RangeError`
    Range,
    /// `ReferenceError`
    Reference,
    /// `SyntaxError`
    Syntax,
    /// `TypeError`
    Type,
    /// `URIError`
    Uri,
}

/// A global variable made by `let`, `const` or a class.
#[derive(Clone, Copy, Debug)]
pub struct Lexical {
    /// The value, or empty before its declaration ran.
    pub value: Value,
    /// Whether it cannot be assigned to.
    pub is_constant: bool,
}

/// Global variables and the standard library that belongs to them.
pub struct Realm {
    /// The global object.
    pub global: Obj,
    /// Global variables that are no properties of the global object.
    pub lexicals: RefCell<FastMap<Key, Lexical>>,
}

unsafe impl Trace for Realm {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        for (key, lexical) in &*self.lexicals.borrow() {
            key.trace(marker);
            lexical.value.trace(marker);
        }
    }
}

/// Shapes without properties by the address of their prototype. Those nobody
/// uses anymore vanish.
struct RootShapes(RefCell<FastMap<usize, Gc<Shape>>>);

unsafe impl Trace for RootShapes {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

impl Weak for RootShapes {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        let mut shapes = self.0.borrow_mut();
        shapes.retain(|_, shape| marker.is_marked(*shape));
    }
}

/// An engine, used by one thread.
pub struct Vm {
    /// Where everything lives.
    pub heap: Heap,
    /// The strings that are keys.
    pub atoms: Gc<Atoms>,
    /// The shape of objects without prototype and properties.
    pub bare_shape: Gc<Shape>,
    /// The other shapes without properties.
    root_shapes: Gc<RootShapes>,
    /// Changes whenever a prototype does, which makes caches invalid.
    pub epoch: Cell<u32>,
    /// The lowest address the native stack may reach.
    pub stack_limit: usize,
}

impl Vm {
    /// Creates an engine for the current thread.
    pub fn new() -> Vm {
        let heap = Heap::new();
        let atoms = Atoms::new(&heap);
        let bare_shape = Shape::new(&heap, None);
        let root_shapes = heap.alloc(RootShapes(RefCell::default()));
        heap.add_root(move |marker| {
            marker.mark(atoms);
            marker.mark(bare_shape);
            marker.mark(root_shapes);
        });
        let here = 0u8;
        let address = std::ptr::from_ref(&here) as usize;
        Vm {
            heap,
            atoms,
            bare_shape,
            root_shapes,
            epoch: Cell::new(0),
            stack_limit: address.saturating_sub(STACK_SIZE),
        }
    }

    /// Returns the shape without properties for a prototype.
    pub fn root_shape(&self, proto: Option<Obj>) -> Gc<Shape> {
        let Some(proto) = proto else {
            return self.bare_shape;
        };
        let address = proto.as_ptr() as usize;
        if let Some(shape) = self.root_shapes.0.borrow().get(&address) {
            return *shape;
        }
        proto.set_prototype();
        let shape = Shape::new(&self.heap, Some(proto));
        self.root_shapes.0.borrow_mut().insert(address, shape);
        shape
    }
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}
