//! The engine: its heap, what all programs in it share, and realms.

mod convert;
mod function;
mod operate;
mod property;
mod run;
mod stack;
mod state;

pub use convert::{Hint, parse_big};
pub use function::{Args, BoundData, FunctionData, NativeData, NativeFn};
pub use operate::{PrivateMethod, PrivateMethods};
pub use property::{Descriptor, Property};
pub use run::{GeneratorData, Resume};
pub use state::{Keys, State};

use crate::object::{Obj, Object};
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

/// Prototypes every realm has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[allow(missing_docs)]
pub enum Proto {
    Object,
    Function,
    AsyncFunction,
    GeneratorFunction,
    AsyncGeneratorFunction,
    Generator,
    AsyncGenerator,
    Iterator,
    AsyncIterator,
    Array,
    ArrayIterator,
    String,
    Number,
    Boolean,
    Symbol,
    BigInt,
    RegExp,
    Promise,
    Error,
    EvalError,
    RangeError,
    ReferenceError,
    SyntaxError,
    TypeError,
    UriError,
}

impl Proto {
    /// Number of prototypes.
    const COUNT: usize = Proto::UriError as usize + 1;

    /// Returns the prototype of errors of a kind.
    pub fn of_error(kind: ErrorKind) -> Proto {
        match kind {
            ErrorKind::Plain => Proto::Error,
            ErrorKind::Eval => Proto::EvalError,
            ErrorKind::Range => Proto::RangeError,
            ErrorKind::Reference => Proto::ReferenceError,
            ErrorKind::Syntax => Proto::SyntaxError,
            ErrorKind::Type => Proto::TypeError,
            ErrorKind::Uri => Proto::UriError,
        }
    }

    /// Returns the prototype's own prototype.
    fn parent(self) -> Option<Proto> {
        match self {
            Proto::Object => None,
            Proto::AsyncFunction | Proto::GeneratorFunction | Proto::AsyncGeneratorFunction => {
                Some(Proto::Function)
            }
            Proto::Generator | Proto::ArrayIterator => Some(Proto::Iterator),
            Proto::AsyncGenerator => Some(Proto::AsyncIterator),
            Proto::EvalError
            | Proto::RangeError
            | Proto::ReferenceError
            | Proto::SyntaxError
            | Proto::TypeError
            | Proto::UriError => Some(Proto::Error),
            _ => Some(Proto::Object),
        }
    }

    /// Returns all prototypes, parents of others first where they are listed
    /// first.
    fn all() -> [Proto; Proto::COUNT] {
        use Proto::*;
        [
            Object,
            Function,
            AsyncFunction,
            GeneratorFunction,
            AsyncGeneratorFunction,
            Generator,
            AsyncGenerator,
            Iterator,
            AsyncIterator,
            Array,
            ArrayIterator,
            String,
            Number,
            Boolean,
            Symbol,
            BigInt,
            RegExp,
            Promise,
            Error,
            EvalError,
            RangeError,
            ReferenceError,
            SyntaxError,
            TypeError,
            UriError,
        ]
    }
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
    /// The prototypes by number.
    protos: Vec<Obj>,
    /// Shapes of functions without their common properties, for the first few
    /// prototypes.
    lazy_shapes: Vec<Gc<Shape>>,
}

impl Realm {
    /// Returns a prototype.
    #[inline]
    pub fn proto(&self, proto: Proto) -> Obj {
        self.protos[proto as usize]
    }

    /// Returns the shape of a function whose common properties are not stored
    /// yet. No other objects have it, so that caches tell them apart.
    #[inline]
    fn lazy_shape(&self, proto: Proto) -> Gc<Shape> {
        self.lazy_shapes[proto as usize]
    }
}

unsafe impl Trace for Realm {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.protos.trace(marker);
        self.lazy_shapes.trace(marker);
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
    /// Common keys and values the engine holds on to.
    pub state: Gc<State>,
    /// Changes whenever a prototype does, which makes caches invalid.
    pub epoch: Cell<u32>,
    /// The number of the next script.
    next_script: Cell<u32>,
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
        let state = heap.alloc(State {
            keys: Keys::new(&heap, atoms),
            exception: Cell::new(Value::UNDEFINED),
            realm: Cell::new(None),
            stack: stack::Stack::new(),
        });
        heap.add_root(move |marker| {
            marker.mark(state);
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
            state,
            epoch: Cell::new(0),
            next_script: Cell::new(1),
            stack_limit: address.saturating_sub(STACK_SIZE),
        }
    }

    /// Creates a realm with prototypes that have no properties yet, and makes it
    /// the current one.
    pub fn new_realm(&self) -> Gc<Realm> {
        self.heap.pause(|| {
            let mut protos: Vec<Obj> = Vec::with_capacity(Proto::COUNT);
            for _ in 0..Proto::COUNT {
                protos.push(Object::plain(self, self.bare_shape, 0));
            }
            for proto in Proto::all() {
                let parent = proto.parent().map(|parent| protos[parent as usize]);
                protos[proto as usize].set_proto(self, parent);
            }
            let root = self.root_shape(Some(protos[Proto::Object as usize]));
            let global = Object::plain(self, root, 0);
            global.set_prototype();
            let functions = &protos[..=Proto::AsyncGeneratorFunction as usize];
            let lazy_shapes = functions
                .iter()
                .map(|proto| {
                    proto.set_prototype();
                    Shape::new(&self.heap, Some(*proto))
                })
                .collect();
            let realm = self.heap.alloc(Realm {
                global,
                lexicals: RefCell::default(),
                protos,
                lazy_shapes,
            });
            self.state.realm.set(Some(realm));
            crate::builtins::install(self);
            realm
        })
    }

    /// Returns the current realm, which is made if there is none.
    #[inline]
    pub fn realm(&self) -> Gc<Realm> {
        match self.state.realm.get() {
            Some(realm) => realm,
            None => self.new_realm(),
        }
    }

    /// Returns a prototype of the current realm.
    #[inline]
    pub fn proto(&self, proto: Proto) -> Obj {
        self.realm().proto(proto)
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
