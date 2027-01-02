//! The engine: its heap, what all programs in it share, and realms.

mod convert;
pub mod coverage;
mod finds;
mod function;
mod generator;
mod hooks;
mod module;
mod namespace;
mod operate;
mod property;
mod proxy;
mod quick;
mod resource;
mod run;
mod source;
mod stack;
mod state;

pub use convert::{Hint, parse_big};
pub use function::{Args, BoundData, FunctionData, NativeData, NativeFn, StepFn};
pub use generator::{GeneratorData, Resume};
pub use hooks::{Hooks, OuterData};
pub use module::{Host, Load, Module};
pub use operate::{IsArguments, PrivateMethod, PrivateMethods};
pub use property::{ArgumentsData, Descriptor, Property};
pub use proxy::ProxyData;
pub(crate) use quick::add_step;
pub use source::Place;
pub(crate) use source::global_eval;
pub use state::{Keys, State};

use crate::builtins::{ALL_PARTS, Waiting};
use crate::object::{ArrayData, Obj, Object};
use crate::shape::Shape;
use crate::symbol::{Atoms, Key};
use crate::value::{Kind, Value};
use dom::FastMap;
use finds::Finds;
use gc::{Gc, Heap, Marker, Trace, Weak};
use regex::Regex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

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
    /// `WebAssembly.CompileError`
    Compile,
    /// `WebAssembly.LinkError`
    Link,
    /// `WebAssembly.RuntimeError`
    Runtime,
}

impl ErrorKind {
    /// Returns the name of the constructor.
    pub fn name(self) -> &'static str {
        match self {
            ErrorKind::Plain => "Error",
            ErrorKind::Eval => "EvalError",
            ErrorKind::Range => "RangeError",
            ErrorKind::Reference => "ReferenceError",
            ErrorKind::Syntax => "SyntaxError",
            ErrorKind::Type => "TypeError",
            ErrorKind::Uri => "URIError",
            ErrorKind::Compile => "CompileError",
            ErrorKind::Link => "LinkError",
            ErrorKind::Runtime => "RuntimeError",
        }
    }
}

/// Declares the prototypes.
macro_rules! protos {
    ($($name:ident,)*) => {
        /// Prototypes every realm has.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u8)]
        #[allow(missing_docs)]
        pub enum Proto {
            $($name,)*
        }

        impl Proto {
            /// All prototypes. Those with a parent other than `Object` come
            /// after it.
            const ALL: &[Proto] = &[$(Proto::$name,)*];
        }
    };
}

protos! {
    Object,
    Function,
    AsyncFunction,
    GeneratorFunction,
    AsyncGeneratorFunction,
    Generator,
    AsyncGenerator,
    Iterator,
    AsyncIterator,
    AsyncFromSyncIterator,
    Array,
    Map,
    Set,
    MapIterator,
    SetIterator,
    WeakMap,
    WeakSet,
    WeakRef,
    FinalizationRegistry,
    StringIterator,
    RegExpStringIterator,
    IteratorHelper,
    WrapForValidIterator,
    ArrayBuffer,
    SharedArrayBuffer,
    DataView,
    TypedArray,
    Int8Array,
    Uint8Array,
    Uint8ClampedArray,
    Int16Array,
    Uint16Array,
    Int32Array,
    Uint32Array,
    Float16Array,
    Float32Array,
    Float64Array,
    BigInt64Array,
    BigUint64Array,
    ArrayIterator,
    String,
    Number,
    Boolean,
    Symbol,
    BigInt,
    RegExp,
    Promise,
    Date,
    Duration,
    Instant,
    PlainDate,
    PlainTime,
    PlainDateTime,
    PlainYearMonth,
    PlainMonthDay,
    ZonedDateTime,
    Locale,
    NumberFormat,
    DateTimeFormat,
    DurationFormat,
    PluralRules,
    Collator,
    ListFormat,
    RelativeTimeFormat,
    DisplayNames,
    Segmenter,
    Segments,
    SegmentIterator,
    DisposableStack,
    AsyncDisposableStack,
    Error,
    EvalError,
    RangeError,
    ReferenceError,
    SyntaxError,
    TypeError,
    UriError,
    AggregateError,
    SuppressedError,
    CompileError,
    LinkError,
    RuntimeError,
}

impl Proto {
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
            ErrorKind::Compile => Proto::CompileError,
            ErrorKind::Link => Proto::LinkError,
            ErrorKind::Runtime => Proto::RuntimeError,
        }
    }

    /// Returns the prototype's own prototype.
    fn parent(self) -> Option<Proto> {
        match self {
            Proto::Object => None,
            Proto::AsyncFunction | Proto::GeneratorFunction | Proto::AsyncGeneratorFunction => {
                Some(Proto::Function)
            }
            Proto::Generator
            | Proto::ArrayIterator
            | Proto::MapIterator
            | Proto::SetIterator
            | Proto::StringIterator
            | Proto::RegExpStringIterator
            | Proto::SegmentIterator
            | Proto::IteratorHelper
            | Proto::WrapForValidIterator => Some(Proto::Iterator),
            Proto::Int8Array
            | Proto::Uint8Array
            | Proto::Uint8ClampedArray
            | Proto::Int16Array
            | Proto::Uint16Array
            | Proto::Int32Array
            | Proto::Uint32Array
            | Proto::Float16Array
            | Proto::Float32Array
            | Proto::Float64Array
            | Proto::BigInt64Array
            | Proto::BigUint64Array => Some(Proto::TypedArray),
            Proto::AsyncGenerator | Proto::AsyncFromSyncIterator => Some(Proto::AsyncIterator),
            Proto::EvalError
            | Proto::RangeError
            | Proto::ReferenceError
            | Proto::SyntaxError
            | Proto::TypeError
            | Proto::UriError
            | Proto::AggregateError
            | Proto::SuppressedError
            | Proto::CompileError
            | Proto::LinkError
            | Proto::RuntimeError => Some(Proto::Error),
            _ => Some(Proto::Object),
        }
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
    /// What stands for the global object where programs see it.
    pub outer: Cell<Option<Obj>>,
    /// Global variables that are no properties of the global object.
    pub lexicals: RefCell<FastMap<Key, Lexical>>,
    /// The function that always throws, for `callee` in strict mode.
    pub thrower: Cell<Value>,
    /// The function `eval`, by which direct calls are known.
    pub eval: Cell<Value>,
    /// The first value of `RegExp.prototype.exec`.
    pub exec: Cell<Value>,
    /// The first getters for the flags of regular expressions by their key.
    pub(crate) flag_getters: RefCell<Vec<(Key, Value)>>,
    /// The first iterating method of arrays and `next` of what it returns.
    pub(crate) array_steps: Cell<(Value, Value)>,
    /// The first value of `Iterator`.
    pub iterator_class: Cell<Value>,
    /// The first value of `Array.prototype.toString`.
    pub(crate) array_text: Cell<Value>,
    /// The symbol under which old constructors of `Intl` keep their objects.
    pub(crate) fallback: Cell<Value>,
    /// One bit for each part of the library that was not made yet.
    pub(crate) waiting: Cell<u32>,
    /// The functions of the library that are written in the language.
    pub(crate) hosted: Cell<Option<Obj>>,
    /// The first constructors of the prototypes.
    classes: RefCell<Vec<Value>>,
    /// Its modules by the number of their script.
    modules: module::Modules,
    /// The objects `import.meta` by the number of the script.
    metas: RefCell<FastMap<u32, Obj>>,
    /// The prototypes by number.
    protos: Vec<Obj>,
    /// Shapes of functions without their common properties, for the first few
    /// prototypes.
    lazy_shapes: Vec<Gc<Shape>>,
    /// Shapes without properties for the prototypes, as far as they were needed.
    first_shapes: Vec<Cell<Option<Gc<Shape>>>>,
}

impl Realm {
    /// Returns a prototype.
    #[inline]
    pub fn proto(&self, proto: Proto) -> Obj {
        self.protos[proto as usize]
    }

    /// Returns the value of `this` outside of functions.
    #[inline]
    pub fn this(&self) -> Value {
        self.outer.get().unwrap_or(self.global).into()
    }

    /// Returns the shape of a function whose common properties are not stored
    /// yet. No other objects have it, so that caches tell them apart.
    #[inline]
    fn lazy_shape(&self, proto: Proto) -> Gc<Shape> {
        self.lazy_shapes[proto as usize]
    }

    /// Notes the first constructors of prototypes.
    pub(crate) fn note_classes(&self, vm: &Vm, protos: &[Proto]) {
        for proto in protos {
            let own = vm.own_ordinary(self.proto(*proto), vm.state.keys.constructor);
            let class = own.map_or(Value::UNDEFINED, |own| own.value);
            self.classes.borrow_mut()[*proto as usize] = class;
        }
    }
}

unsafe impl Trace for Realm {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.outer.trace(marker);
        self.classes.borrow().trace(marker);
        self.hosted.trace(marker);
        self.modules
            .borrow()
            .values()
            .for_each(|module| module.trace(marker));
        self.metas
            .borrow()
            .values()
            .for_each(|meta| meta.trace(marker));
        self.thrower.trace(marker);
        self.eval.trace(marker);
        self.exec.trace(marker);
        for (key, getter) in &*self.flag_getters.borrow() {
            key.trace(marker);
            getter.trace(marker);
        }
        let (values, next) = self.array_steps.get();
        values.trace(marker);
        next.trace(marker);
        self.iterator_class.trace(marker);
        self.array_text.trace(marker);
        self.fallback.trace(marker);
        self.protos.trace(marker);
        self.lazy_shapes.trace(marker);
        self.first_shapes.trace(marker);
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

/// The realms of prototypes that stand for a string, number or boolean, whose
/// properties may still have to be made.
struct Homes(RefCell<Vec<(Obj, Gc<Realm>)>>);

unsafe impl Trace for Homes {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

impl Weak for Homes {
    fn propagate(&self, marker: &mut Marker) -> bool {
        let mut found = false;
        for (proto, realm) in &*self.0.borrow() {
            if marker.is_marked(*proto) && !marker.is_marked(*realm) {
                realm.trace(marker);
                found = true;
            }
        }
        found
    }

    fn clear(&self, marker: &Marker) {
        let mut homes = self.0.borrow_mut();
        homes.retain(|(proto, _)| marker.is_marked(*proto));
    }
}

/// Returns a different start for the random numbers of each engine, also in
/// copies of a process, which have the same keys for hashes.
fn seed() -> [u64; 2] {
    use std::hash::{BuildHasher, RandomState};
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let own = (std::process::id(), now.unwrap_or_default());
    let state = RandomState::new();
    [state.hash_one((own, 1)), state.hash_one((own, 2)) | 1]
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
    /// The realms of prototypes that cannot name theirs.
    homes: Gc<Homes>,
    /// Common keys and values the engine holds on to.
    pub state: Gc<State>,
    /// Changes whenever a prototype does, which makes caches invalid.
    pub epoch: Cell<u32>,
    /// The number of the next script.
    next_script: Cell<u32>,
    /// Compiled regular expressions by their flags and pattern.
    pub(crate) regexes: RefCell<FastMap<Vec<u16>, Rc<Regex>>>,
    /// Whether the thread may wait for others.
    pub can_block: Cell<bool>,
    /// Set by another thread to stop the running program.
    pub interrupt: Arc<AtomicBool>,
    /// What loads modules.
    pub host: RefCell<Option<Rc<dyn Host>>>,
    /// What the host does for its objects.
    pub hooks: Cell<Option<&'static Hooks>>,
    /// The scripts that somebody wants to know of.
    watch: RefCell<Option<coverage::Watch>>,
    /// The property the host is asked to store right now.
    resolving: Cell<Option<(Obj, Key)>>,
    /// Data of the host.
    pub extra: Cell<*const ()>,
    /// The number of the next module to load.
    next_load: Cell<u32>,
    /// The number of the next module that waits.
    next_wait: Cell<u32>,
    /// The local time zone.
    pub zone: RefCell<Arc<time::Zone>>,
    /// The language of texts for people if a program names none.
    pub language: RefCell<String>,
    /// The first second, the end and the milliseconds from universal time of the
    /// span of local time that was used last.
    pub(crate) zone_span: Cell<(i64, i64, f64)>,
    /// What scripts that are read now carry for the host.
    pub(crate) mark: RefCell<Rc<crate::code::Mark>>,
    /// The name of the local time last written, with the seconds it holds for.
    pub(crate) zone_name: RefCell<(i64, i64, String)>,
    /// The state of the random numbers.
    random: Cell<[u64; 2]>,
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
        let homes = heap.alloc(Homes(RefCell::default()));
        let state = heap.alloc(State {
            keys: Keys::new(&heap, atoms),
            exception: Cell::new(Value::UNDEFINED),
            origin: Cell::new(None),
            failure: Cell::new(None),
            realm: Cell::new(None),
            stack: stack::Stack::new(),
            jobs: RefCell::default(),
            rejections: RefCell::default(),
            errors: RefCell::default(),
            symbols: RefCell::default(),
            big_keys: RefCell::default(),
            joining: RefCell::default(),
            kept: RefCell::default(),
            registries: RefCell::default(),
            last_match: RefCell::default(),
            last_input: Cell::new(Value::UNDEFINED),
            waits: RefCell::default(),
            loads: RefCell::default(),
            finds: Finds::default(),
            quick: quick::Quick::default(),
        });
        heap.add_root(move |marker| {
            marker.mark(state);
            marker.mark(atoms);
            marker.mark(bare_shape);
            marker.mark(root_shapes);
            marker.mark(homes);
        });
        let here = 0u8;
        let address = std::ptr::from_ref(&here) as usize;
        Vm {
            heap,
            atoms,
            bare_shape,
            root_shapes,
            homes,
            state,
            epoch: Cell::new(0),
            next_script: Cell::new(1),
            regexes: RefCell::default(),
            can_block: Cell::new(true),
            interrupt: Arc::default(),
            host: RefCell::default(),
            hooks: Cell::new(None),
            resolving: Cell::new(None),
            watch: RefCell::default(),
            extra: Cell::new(std::ptr::null()),
            next_load: Cell::new(1),
            next_wait: Cell::new(1),
            zone: RefCell::new(time::Zone::local()),
            language: RefCell::new("en-US".to_owned()),
            zone_span: Cell::new((0, 0, 0.0)),
            mark: RefCell::default(),
            zone_name: RefCell::default(),
            random: Cell::new(seed()),
            stack_limit: address.saturating_sub(STACK_SIZE),
        }
    }

    /// Creates a realm with prototypes that have no properties yet, and makes it
    /// the current one.
    pub fn new_realm(&self) -> Gc<Realm> {
        let realm = self
            .new_realm_with(|shape| Object::with(self, Kind::Object, shape, Waiting::default()));
        if let Some(waiting) = realm.global.data::<Waiting>() {
            waiting.realm.set(Some(realm));
        }
        realm.global.set_lazy(true);
        realm
    }

    /// Creates a realm like [`Vm::new_realm`] whose global object a function
    /// makes. It is given the shape of plain objects.
    pub fn new_realm_with(&self, make: impl FnOnce(Gc<Shape>) -> Obj) -> Gc<Realm> {
        self.heap.pause(|| {
            let mut protos: Vec<Obj> = Vec::with_capacity(Proto::ALL.len());
            for _ in 0..Proto::ALL.len() {
                let waiting = Waiting::default();
                protos.push(Object::with(self, Kind::Object, self.bare_shape, waiting));
            }
            let nothing = NativeData {
                function: |_, _| Ok(Value::UNDEFINED),
                step: Cell::new(None),
                captures: Vec::new(),
                realm: Cell::new(None),
                host: (0, 0),
            };
            let nothing = Object::with(self, Kind::Native, self.bare_shape, nothing);
            nothing.set_callable(false);
            protos[Proto::Function as usize] = nothing;
            let empty = self.text("");
            let list = ArrayData {
                length: Cell::new(0),
                is_writable: Cell::new(true),
            };
            protos[Proto::Array as usize] = Object::with(self, Kind::Array, self.bare_shape, list);
            protos[Proto::String as usize] =
                Object::with(self, Kind::StringObject, self.bare_shape, empty);
            for (proto, value) in [(Proto::Number, Value::ZERO), (Proto::Boolean, Value::FALSE)] {
                protos[proto as usize] = Object::with(self, Kind::Object, self.bare_shape, value);
            }
            for proto in Proto::ALL {
                let parent = proto.parent().map(|parent| protos[parent as usize]);
                protos[*proto as usize].set_proto(self, parent);
            }
            let root = self.root_shape(Some(protos[Proto::Object as usize]));
            let global = make(root);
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
                outer: Cell::new(None),
                lexicals: RefCell::default(),
                hosted: Cell::new(None),
                classes: RefCell::new(vec![Value::UNDEFINED; Proto::ALL.len()]),
                modules: RefCell::default(),
                metas: RefCell::default(),
                thrower: Cell::new(Value::UNDEFINED),
                eval: Cell::new(Value::EMPTY),
                exec: Cell::new(Value::EMPTY),
                flag_getters: RefCell::default(),
                array_steps: Cell::new((Value::EMPTY, Value::EMPTY)),
                iterator_class: Cell::new(Value::UNDEFINED),
                array_text: Cell::new(Value::UNDEFINED),
                fallback: Cell::new(Value::UNDEFINED),
                waiting: Cell::new(ALL_PARTS),
                protos,
                lazy_shapes,
                first_shapes: Proto::ALL.iter().map(|_| Cell::new(None)).collect(),
            });
            if let Some(data) = nothing.data::<NativeData>() {
                data.realm.set(Some(realm));
            }
            self.state.realm.set(Some(realm));
            for proto in &realm.protos {
                if let Some(waiting) = proto.data::<Waiting>() {
                    waiting.realm.set(Some(realm));
                }
            }
            let mut homes = self.homes.0.borrow_mut();
            for proto in [Proto::String, Proto::Number, Proto::Boolean] {
                homes.push((realm.proto(proto), realm));
            }
            drop(homes);
            crate::builtins::install(self);
            let made = Proto::ALL.iter().copied();
            let made = made.filter(|proto| !realm.proto(*proto).is_lazy());
            realm.note_classes(self, &made.collect::<Vec<_>>());
            realm
        })
    }

    /// Reports whether the running program should stop.
    #[inline]
    pub fn is_interrupted(&self) -> bool {
        self.interrupt.load(Ordering::Relaxed)
    }

    /// Lets random numbers follow from a number.
    pub fn seed_random(&self, seed: u64) {
        let mixed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.random.set([mixed ^ (mixed >> 29), seed | 1]);
    }

    /// Returns a random number from 0 to below 1.
    pub fn random(&self) -> f64 {
        let [a, b] = self.random.get();
        let sum = a.wrapping_add(b);
        let mixed = a ^ b;
        let first = a.rotate_left(24) ^ mixed ^ (mixed << 16);
        self.random.set([first, mixed.rotate_left(37)]);
        (sum >> 11) as f64 / (1u64 << 53) as f64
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

    /// Returns the constructor whose instances have a prototype.
    pub fn class_of(&self, proto: Proto) -> Value {
        let realm = self.realm();
        self.complete(realm.proto(proto));
        realm.classes.borrow()[proto as usize]
    }

    /// Returns the shape without properties for a prototype of the current realm.
    #[inline]
    pub fn shape_for(&self, proto: Proto) -> Gc<Shape> {
        let realm = self.realm();
        let place = &realm.first_shapes[proto as usize];
        place.get().unwrap_or_else(|| {
            let shape = self.root_shape(Some(realm.proto(proto)));
            place.set(Some(shape));
            shape
        })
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
