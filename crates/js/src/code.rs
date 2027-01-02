//! Compiled functions.

use crate::object::Object;
use crate::shape::Shape;
use crate::string::JsStr;
use crate::symbol::Key;
use crate::syntax::ast::{FunctionKind, VariableKind};
use crate::value::Value;
use crate::vm::Realm;
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

/// Lists the operations.
macro_rules! operations {
    ($($(#[$doc:meta])* $name:ident,)*) => {
        /// What an instruction does. `a`, `b` and `c` name registers unless
        /// stated otherwise, `r[x]` is the value of a register and `wide` is
        /// the number made of `b` and `c`.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u8)]
        pub enum Code {
            $($(#[$doc])* $name,)*
        }
    };
}

operations! {
    /// `r[a] = r[b]`
    Move,
    /// `r[a]` = the integer `wide`
    LoadInt,
    /// `r[a]` = the value with the bits `wide`
    LoadSmall,
    /// `r[a]` = constant `wide`
    LoadConst,
    /// `r[a]` = the environment the function was made in
    LoadClosure,
    /// `r[a]` = the function itself
    LoadCallee,
    /// `r[a]` = the object methods look for `super` in
    LoadHome,
    /// `r[a]` = `new.target`
    LoadNewTarget,
    /// `r[a]` = a new environment with `c` slots inside of `r[b]`; with
    /// `x` its slots are empty instead of `undefined`
    NewEnv,
    /// `r[a]` = a copy of the environment `r[a]`
    CopyEnv,
    /// `r[a]` = slot `c` of the environment `x` levels around `r[b]`
    LoadEnv,
    /// Slot `c` of the environment `x` levels around `r[b]` = `r[a]`
    StoreEnv,
    /// `r[a]` = the environment `c` levels around `r[b]`
    OuterEnv,
    /// Fails if `r[a]` is empty, naming the variable constant `wide`
    CheckDeclared,
    /// Fails if `r[a]` is empty, as `this` before `super()`, or with `x` if it
    /// is not
    CheckThis,
    /// Fails because the variable constant `wide` is constant
    ThrowConst,
    /// Fails with an error of kind `x` and the message constant `wide`
    ThrowError,
    /// `r[a]` = the global variable of cache `wide`; with `x` a missing one
    /// is `undefined`
    GetGlobal,
    /// `r[a]` = whether there is the global variable of cache `wide`
    HasGlobal,
    /// The global variable of cache `wide` = `r[a]`; `x` is strict mode
    SetGlobal,
    /// Gives the global variable constant `wide` its first value `r[a]`; `x` is
    /// 0 for `let` and the like, 1 for a function, 2 for one of `eval` and 3 for
    /// one in a block
    InitGlobal,
    /// `r[a] = r[b].cache[c]`
    GetProp,
    /// `r[a] = r[b].length` with cache `c`
    GetLength,
    /// `r[a].cache[c] = r[b]`; `x` is strict mode
    SetProp,
    /// `r[a] = r[b][r[c]]`
    GetIndex,
    /// `r[a][r[b]] = r[c]`; `x` is strict mode
    SetIndex,
    /// `r[a]` = property `r[b+1]` of the prototype of `r[b]` for `r[b+2]`
    GetSuper,
    /// `r[a]` = the prototype of the object `r[b]`, or `null`
    SuperBase,
    /// Property `r[b+1]` of the prototype of `r[b]` for `r[b+2]` =
    /// `r[b+3]`; `x` is strict mode
    SetSuper,
    /// `r[a] = r[b].#r[c]`
    GetPrivate,
    /// `r[a].#r[c] = r[b]`
    SetPrivate,
    /// Adds the private field `r[c]` with the value `r[b]` to `r[a]`
    AddPrivate,
    /// `r[a]` = whether `r[b]` has the private name `r[c]`
    HasPrivate,
    /// `r[a]` = whether `delete r[b][r[c]]` succeeded; `x` is strict mode
    Delete,
    /// `r[a]` = whether the global variable constant `wide` was deleted
    DeleteGlobal,
    /// `r[a] = r[b] in r[c]`
    In,
    /// Defines the property of cache `c` of `r[a]` as `r[b]`
    DefineProp,
    /// Defines property `r[b]` of `r[a]` as `r[c]`
    DefineIndex,
    /// Defines the method `r[c]` as property `r[b]` of `r[a]`; `x` is a
    /// combination of [`method`] flags
    DefineMethod,
    /// Gives the function `r[a]` the name `r[b]` after `get` or `set`, as `x`
    /// says
    SetName,
    /// Lets the function `r[a]` look for `super` in the prototype of `r[b]`
    SetHome,
    /// Declares the variable constant `wide` of `eval` in the object that is in
    /// slot 0 of the environment `x` levels around the function
    DeclareVar,
    /// `r[a]` = the object `r[b]` of a `with` as `this` for a call
    WithThis,
    /// `r[a]` = a new object with room for `wide` properties
    NewObject,
    /// `r[a]` = a new array with room for `wide` elements
    NewArray,
    /// Adds `r[b]` to the array `r[a]`
    Push,
    /// Adds a hole to the array `r[a]`
    PushHole,
    /// Adds everything `r[b]` iterates over to the array `r[a]`
    PushAll,
    /// Copies the properties of `r[b]` to `r[a]`; with `x` except those with
    /// the keys in the array `r[c]`
    CopyProps,
    /// Sets the prototype of `r[a]` to `r[b]` if that can be one
    SetProto,
    /// `r[a]` = a new regular expression with pattern `r[b]` and flags
    /// `r[b+1]`
    NewRegExp,
    /// `r[a]` = the object for tagged template `wide`
    TemplateObject,
    /// `r[a]` = a new function of template `b`, whose number has `x` as its
    /// upper bits, in the environment `r[c]`
    NewFunction,
    /// `r[a]`, `r[a+1]` = a new class of template `b` and its prototype; its
    /// environment is in `r[a]` and with `x` it extends `r[a+1]`
    NewClass,
    /// Lets the class `r[a]` run `r[b]` for each instance
    SetFields,
    /// Runs the initializers of the class `r[b]` for the instance `r[a]`
    RunFields,
    /// `r[a]` = the `arguments` object; with `x` it shares the parameters,
    /// whose environment is `r[b]` and slots constant `c`
    NewArguments,
    /// `r[a]` = an array of the arguments from number `b` on
    RestArguments,
    /// `r[a]` = call of `r[b]` with `this` = `r[b+1]` and `c` arguments
    Call,
    /// `r[a]` = call of `r[b]` with `this` = `r[b+1]` and the array
    /// `r[b+2]` as arguments
    CallArray,
    /// Like `Call` but `r[b]` may be `eval`; the next instruction has the
    /// number of the scope in `wide` and environment in `a`; `x` is strict
    /// mode plus 2 if the arguments are an array
    CallEval,
    /// `r[a]` = `new r[b]` with `new.target` = `r[b+1]` and `c` arguments
    New,
    /// `r[a]` = `new r[b]` with `new.target` = `r[b+1]` and the array
    /// `r[b+2]` as arguments
    NewWithArray,
    /// `r[a]` = what the class `r[b]` extends
    SuperConstructor,
    /// Returns `r[a]`; with `x` the promise of an async function for it
    Return,
    /// Returns `r[a]` from the constructor of a derived class whose `this` is
    /// `r[b]`
    ReturnDerived,
    /// Goes on `wide` instructions further
    Jump,
    /// Jumps if `r[a]` is true
    JumpIf,
    /// Jumps if `r[a]` is false
    JumpIfNot,
    /// Jumps if `r[a]` is `undefined` or `null`
    JumpIfNullish,
    /// Jumps if `r[a]` is neither `undefined` nor `null`
    JumpIfNotNullish,
    /// Jumps if `r[a]` is not `undefined`
    JumpIfDefined,
    /// Jumps `c` instructions if `r[a]` is the integer `b`
    JumpIfInt,
    /// Jumps `c` instructions if `r[a] < r[b]` is not `x`
    JumpLess,
    /// Jumps `c` instructions if `r[a] <= r[b]` is not `x`
    JumpLessEqual,
    /// Jumps `c` instructions if `r[a] > r[b]` is not `x`
    JumpGreater,
    /// Jumps `c` instructions if `r[a] >= r[b]` is not `x`
    JumpGreaterEqual,
    /// Jumps `c` instructions if `r[a] === r[b]` is not `x`
    JumpStrictEqual,
    /// Jumps `c` instructions if `r[a] == r[b]` is not `x`
    JumpEqual,
    /// Like a jump back at the end of a loop
    Loop,
    /// `r[a] = r[b] + r[c]`
    Add,
    /// `r[a] = r[b] - r[c]`
    Sub,
    /// `r[a] = r[b] * r[c]`
    Mul,
    /// `r[a] = r[b] / r[c]`
    Div,
    /// `r[a] = r[b] % r[c]`
    Mod,
    /// `r[a] = r[b] ** r[c]`
    Exp,
    /// `r[a] = r[b] & r[c]`
    BitAnd,
    /// `r[a] = r[b] | r[c]`
    BitOr,
    /// `r[a] = r[b] ^ r[c]`
    BitXor,
    /// `r[a] = r[b] << r[c]`
    ShiftLeft,
    /// `r[a] = r[b] >> r[c]`
    ShiftRight,
    /// `r[a] = r[b] >>> r[c]`
    ShiftRightUnsigned,
    /// `r[a] = r[b]` + the integer `c`, where `r[b]` may be anything
    AddInt,
    /// `r[a] = r[b] & c`
    AndInt,
    /// `r[a] = r[b] == r[c]`
    Equal,
    /// `r[a] = r[b] != r[c]`
    NotEqual,
    /// `r[a] = r[b] === r[c]`
    StrictEqual,
    /// `r[a] = r[b] !== r[c]`
    StrictNotEqual,
    /// `r[a] = r[b] < r[c]`
    Less,
    /// `r[a] = r[b] <= r[c]`
    LessEqual,
    /// `r[a] = r[b] > r[c]`
    Greater,
    /// `r[a] = r[b] >= r[c]`
    GreaterEqual,
    /// `r[a] = r[b] instanceof r[c]`
    Instanceof,
    /// `r[a] = -r[b]`
    Negate,
    /// `r[a] = ~r[b]`
    BitNot,
    /// `r[a] = !r[b]`
    Not,
    /// `r[a] = typeof r[b]`
    Typeof,
    /// `r[a] = +r[b]`
    ToNumber,
    /// `r[a]` = `r[b]` as a number or big integer
    ToNumeric,
    /// `r[a]` = `r[b]` as the key of a property; with `x` of the object `r[c]`,
    /// which must not be `undefined` or `null`
    ToKey,
    /// `r[a]` = `r[b]` as an object
    ToObject,
    /// `r[a]` = `r[b]` + 1, which with `x` may be no number yet
    Increment,
    /// `r[a]` = `r[b]` - 1, which with `x` may be no number yet
    Decrement,
    /// `r[a]` = the `c` values from `r[b]` on as one string
    Concat,
    /// `r[a]` = `this` as functions outside of strict mode see it
    SloppyThis,
    /// Fails if `r[a]` is `undefined` or `null` and cannot be taken apart
    CheckCoercible,
    /// Fails if `r[a]` is no object; `x` says what it should have been
    CheckObject,
    /// `r[a]`, `r[a+1]` = the iterator of `r[b]` and its method `next`; with
    /// `x` an async one
    GetIterator,
    /// `r[a]` = the next value of the iterator `r[b]`, `r[b+1]`; skips the
    /// next instruction if there is one
    Next,
    /// `r[a]` = the result of calling `next` of the iterator `r[b]`,
    /// `r[b+1]` with `r[c]`, if there is one
    CallNext,
    /// Skips the next instruction if the result `r[b]` says that the iterator
    /// goes on. `r[a]` = its value, for `x` = 1 only when it is finished and for
    /// 2 only when it goes on
    Unpack,
    /// Closes the iterator `r[a]`, `r[a+1]`; with `x` errors are ignored
    CloseIterator,
    /// `r[a]` = the method constant `c` of `r[b]`, or `undefined`
    GetMethod,
    /// `r[a]` = something to go over the names of `r[b]` with
    ForIn,
    /// `r[a]` = the next name of `r[b]`; skips the next instruction if there is
    /// one
    NextName,
    /// `r[a]` = `{ value: r[b], done: x }`
    IteratorResult,
    /// Pauses a generator that was only called, or a module whose environment
    /// is `r[a]`
    Start,
    /// Pauses a generator with `r[b]`. `r[a]` is what it is resumed with;
    /// skips the next instruction if it should return that
    Yield,
    /// Like `Yield`, but `r[a+1]` is how it is resumed: 0 for `next`, 1 for
    /// `throw` and 2 for `return`; with `x` `r[b]` is a finished result
    YieldRaw,
    /// `r[a]` = what the promise `r[b]` is resolved with
    Await,
    /// Throws `r[a]`; with `x` again
    Throw,
    /// `r[a]` = whether the object `r[b]` of a `with` has the variable
    /// constant `c`
    HasBinding,
    /// `r[a]` = variable constant `c` of the object `r[b]` of a `with`; `x`
    /// is strict mode
    GetBinding,
    /// Variable constant `c` of the object `r[b]` of a `with` = `r[a]`; `x`
    /// is strict mode
    SetBinding,
    /// `r[a]` = the promise of `import(r[b], r[c])` in phase `x`
    Import,
    /// `r[a]` = `import.meta`
    ImportMeta,
    /// `r[a]` = the variable of another module that `r[b]` stands for
    LoadImport,
    /// `r[a]` = a new private name described by constant `wide`
    NewPrivateName,
    /// Adds the resource `r[b]` to the list `r[a]`, which may be `undefined`;
    /// `x` is whether it is disposed of asynchronously
    AddResource,
    /// Disposes of the last resource of the list `r[a]`. `r[a+1]` is whether
    /// there is an error and `r[a+2]` which. `r[b]` = what to wait for; skips
    /// the next instruction if nothing is left
    Dispose,
    /// Ends the program for a debugger
    Debugger,
    /// Holds operands of the instruction before
    Extra,
}

/// Flags of [`Code::DefineMethod`].
pub mod method {
    /// The function is a getter.
    pub const GETTER: u8 = 1;
    /// The function is a setter.
    pub const SETTER: u8 = 2;
    /// Loops see the property.
    pub const ENUMERABLE: u8 = 4;
    /// The name is private and the method belongs to instances.
    pub const INSTANCE: u8 = 8;
}

/// An instruction.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Op {
    /// What it does.
    pub code: Code,
    /// A small operand.
    pub x: u8,
    /// The first operand, usually the register for the result.
    pub a: u16,
    /// The second operand.
    pub b: u16,
    /// The third operand.
    pub c: u16,
}

impl Op {
    /// Makes an instruction with a wide operand.
    pub fn wide(code: Code, x: u8, a: u16, wide: i32) -> Op {
        Op {
            code,
            x,
            a,
            b: wide as u16,
            c: (wide >> 16) as u16,
        }
    }

    /// Returns the wide operand.
    #[inline(always)]
    pub fn get_wide(self) -> i32 {
        i32::from(self.b) | i32::from(self.c) << 16
    }

    /// Returns the last operand as a signed number.
    #[inline(always)]
    pub fn signed(self) -> i32 {
        i32::from(self.c as i16)
    }
}

/// What an access to a property found last time.
pub struct Cache {
    /// The key.
    pub key: Key,
    /// The shape of the object.
    pub shape: Cell<Option<Gc<Shape>>>,
    /// The object that has the property if it is another one. For an access
    /// that adds the property this is nothing.
    pub holder: Cell<Option<Gc<Object>>>,
    /// The shape after adding the property.
    pub next: Cell<Option<Gc<Shape>>>,
    /// The slot.
    pub slot: Cell<u32>,
    /// The state of all prototypes at that time.
    pub epoch: Cell<u32>,
}

impl Cache {
    /// Makes an empty cache.
    pub fn new(key: Key) -> Cache {
        Cache {
            key,
            shape: Cell::new(None),
            holder: Cell::new(None),
            next: Cell::new(None),
            slot: Cell::new(0),
            epoch: Cell::new(0),
        }
    }
}

/// Instructions whose errors are handled.
#[derive(Clone, Copy, Debug)]
pub struct Handler {
    /// The first instruction.
    pub start: u32,
    /// The instruction after the last one.
    pub end: u32,
    /// Where to go on.
    pub target: u32,
    /// The register for the error.
    pub register: u16,
}

/// What a host knows of a script, which holds for the modules it asks for too.
#[derive(Clone, Debug, Default)]
pub struct Mark {
    /// The nonce policies know it by.
    pub nonce: String,
    /// How much servers are told about it, or nothing if the page decides.
    pub policy: String,
    /// Whether cookies go to other origins.
    pub sends_all: bool,
    /// The address that relative names start from, if not that of the script.
    pub base: Option<String>,
}

/// How many bytes of a source are counted together.
const BLOCK: usize = 1024;

/// What places in a source are found with.
pub struct Places {
    /// Offsets at which lines start.
    lines: Vec<u32>,
    /// How many units of UTF-16 are before each block of bytes.
    units: Vec<u32>,
}

impl Places {
    /// Looks through a source.
    fn of(source: &[u8]) -> Places {
        let mut lines = vec![0];
        let mut before = 0;
        for (at, byte) in source.iter().enumerate() {
            if *byte == b'\n' || (before == b'\r' && *byte != b'\n') {
                lines.push(at as u32 + u32::from(*byte == b'\n'));
            }
            before = *byte;
        }
        let mut count = 0;
        let blocks = source.chunks(BLOCK).map(|block| {
            count += units_in(block);
            count
        });
        let units = std::iter::once(0).chain(blocks).collect();
        Places { lines, units }
    }

    /// Returns how many units of UTF-16 are before an offset of the source.
    fn units_before(&self, source: &[u8], offset: usize) -> u32 {
        let block = offset / BLOCK;
        self.units[block] + units_in(&source[block * BLOCK..offset])
    }
}

/// The source of functions and what they have in common.
pub struct Script {
    /// The source as WTF-8.
    pub source: Vec<u8>,
    /// Where it comes from.
    pub name: String,
    /// What it calls itself with `sourceURL`, if it does.
    pub alias: Option<String>,
    /// Line of the first character, counted from 1.
    pub first_line: u32,
    /// What places in it are found with, made when needed.
    pub places: OnceCell<Places>,
    /// Whether something in it may ask functions for their `arguments`, found
    /// when needed.
    pub asks_arguments: OnceCell<bool>,
    /// What the host wants to know when it asks for modules.
    pub mark: Rc<Mark>,
    /// A number different from that of all other scripts.
    pub id: u32,
}

impl Script {
    /// Reports whether something in it may ask functions for their
    /// `arguments`.
    pub fn asks_arguments(&self) -> bool {
        const MARK: &[u8] = b".arguments";
        *self.asks_arguments.get_or_init(|| {
            let mut parts = self.source.split(|byte| *byte == MARK[0]).skip(1);
            parts.any(|part| part.starts_with(&MARK[1..]))
        })
    }

    /// Returns the name programs and users see.
    pub fn shown_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }

    /// Returns the name a source gives itself in a comment.
    pub fn alias_in(source: &[u8]) -> Option<String> {
        const MARK: &str = "//# sourceURL=";
        let text = std::str::from_utf8(source).ok()?;
        let start = text.rfind(MARK)? + MARK.len();
        let line = text[start..].lines().next().unwrap_or("").trim();
        let is_fit = !line.is_empty() && !line.contains(['"', '\'', ' ', '\t']);
        is_fit.then(|| line.to_owned())
    }

    /// Returns the line and column of an offset, both counted from 1.
    pub fn position(&self, offset: u32) -> (u32, u32) {
        let places = self.places.get_or_init(|| Places::of(&self.source));
        let lines = &places.lines;
        let line = lines.partition_point(|start| *start <= offset).max(1) - 1;
        let start = (lines[line] as usize).min(self.source.len());
        let end = (offset as usize).clamp(start, self.source.len());
        let before = |offset| places.units_before(&self.source, offset);
        let column = before(end) - before(start);
        (line as u32 + self.first_line, column + 1)
    }
}

/// Returns how many units of UTF-16 a text in UTF-8 has: one for each character,
/// and another one for those of four bytes.
fn units_in(text: &[u8]) -> u32 {
    let units = |byte: &u8| u32::from(*byte & 0xc0 != 0x80) + u32::from(*byte >= 0xf0);
    text.iter().map(units).sum()
}

/// A variable that functions inside of its scope can use.
#[derive(Clone, Copy, Debug)]
pub struct Binding {
    /// The name.
    pub name: Key,
    /// How it came to be.
    pub kind: VariableKind,
    /// The slot of the environment.
    pub slot: u16,
}

/// What a scope around a function means for names in it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ScopeUse {
    /// Its variables are found by name.
    Plain,
    /// It belongs to a function, with its own `this`.
    Function,
    /// It belongs to the parameters of a function whose body has another one.
    Params,
    /// Slot 0 holds the object of a `with`.
    With,
    /// Slot 0 holds an object for variables that `eval` declares.
    Vars,
    /// The top of a module.
    Module,
}

/// A scope around a function, kept to compile the function when it is called.
/// Each has an environment while the program runs.
pub struct ScopeInfo {
    /// The scope around it.
    pub parent: Option<Gc<ScopeInfo>>,
    /// The variables.
    pub bindings: Vec<Binding>,
    /// What it means.
    pub usage: ScopeUse,
}

unsafe impl Trace for ScopeInfo {
    fn trace(&self, marker: &mut Marker) {
        self.parent.trace(marker);
        for binding in &self.bindings {
            binding.name.trace(marker);
        }
    }
}

/// What the source of a function may use from around it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Surroundings {
    /// `new.target`
    pub new_target: bool,
    /// `super.a`
    pub super_property: bool,
    /// `super()`
    pub super_call: bool,
    /// `arguments` is forbidden.
    pub no_arguments: bool,
    /// The function is in a module.
    pub is_module: bool,
}

/// A function in the source, from which closures are made.
pub struct Template {
    /// The compiled function, if it was called.
    pub code: Cell<Option<Gc<Compiled>>>,
    /// The name.
    pub name: Key,
    /// What it is.
    pub kind: FunctionKind,
    /// Whether it is async.
    pub is_async: bool,
    /// Whether it is a generator.
    pub is_generator: bool,
    /// Whether it is in strict mode.
    pub strict: bool,
    /// Whether it is an expression whose name is known inside of it.
    pub is_named_expression: bool,
    /// Whether it is the constructor of a class that has none.
    pub is_default_constructor: bool,
    /// The value of `length`.
    pub length: u32,
    /// The source.
    pub script: Rc<Script>,
    /// Offset of the first byte for `toString`.
    pub start: u32,
    /// Offset after the last byte for `toString`.
    pub end: u32,
    /// Offset at which reading it again starts: the parameters, or the start of
    /// an arrow function.
    pub read_from: u32,
    /// The scopes around it.
    pub scope: Option<Gc<ScopeInfo>>,
    /// What it may use from around it.
    pub surroundings: Surroundings,
    /// Where the global variables are.
    pub realm: Gc<Realm>,
    /// Slots that instances made with `new` get at once.
    pub instance_slots: Cell<u8>,
}

unsafe impl Trace for Template {
    fn trace(&self, marker: &mut Marker) {
        self.code.trace(marker);
        self.name.trace(marker);
        self.scope.trace(marker);
        self.realm.trace(marker);
    }
}

/// The parts of a tagged template.
pub struct TemplateParts {
    /// The texts with escapes replaced, or `undefined`.
    pub cooked: Vec<Value>,
    /// The texts as written.
    pub raw: Vec<Value>,
    /// The array handed to the function, once it was made.
    pub object: Cell<Value>,
}

/// A compiled function.
pub struct Compiled {
    /// The instructions.
    pub ops: Vec<Op>,
    /// Numbers, strings and keys.
    pub constants: Vec<Value>,
    /// Caches of property accesses.
    pub caches: Vec<Cache>,
    /// Handlers of errors, inner ones first.
    pub handlers: Vec<Handler>,
    /// Functions and classes inside of it.
    pub templates: Vec<Gc<Template>>,
    /// Scopes with calls of `eval`.
    pub scopes: Vec<(Option<Gc<ScopeInfo>>, Surroundings)>,
    /// Tagged templates.
    pub parts: Vec<TemplateParts>,
    /// Instructions with the offset in the source they come from, by number.
    pub positions: Vec<(u32, u32)>,
    /// Number of registers.
    pub registers: u32,
    /// Number of registers for `this`, parameters and variables, which start
    /// as `undefined`.
    pub locals: u32,
    /// Number of parameters.
    pub params: u32,
    /// Whether it looks at arguments beyond its parameters.
    pub needs_arguments: bool,
    /// What was compiled.
    pub template: Gc<Template>,
}

impl Compiled {
    /// Returns the offset in the source an instruction comes from.
    pub fn offset(&self, instruction: u32) -> u32 {
        let after = self.positions.partition_point(|(at, _)| *at <= instruction);
        after
            .checked_sub(1)
            .map_or(self.template.start, |at| self.positions[at].1)
    }

    /// Returns a constant that is a string.
    pub fn string(&self, constant: usize) -> Option<JsStr> {
        self.constants[constant].as_string()
    }
}

unsafe impl Trace for Compiled {
    fn trace(&self, marker: &mut Marker) {
        self.constants.trace(marker);
        for cache in &self.caches {
            cache.key.trace(marker);
            cache.shape.trace(marker);
            cache.holder.trace(marker);
            cache.next.trace(marker);
        }
        self.templates.trace(marker);
        for (scope, _) in &self.scopes {
            scope.trace(marker);
        }
        for parts in &self.parts {
            parts.cooked.trace(marker);
            parts.raw.trace(marker);
            parts.object.trace(marker);
        }
        self.template.trace(marker);
    }
}

/// Variables that outlive a call.
#[repr(C)]
pub struct Env {
    /// The environment around it.
    pub parent: Option<Gc<Env>>,
    /// Number of slots. The cell also tells the compiler that memory reached
    /// through a shared reference changes, as the slots behind it do.
    count: Cell<u32>,
}

impl Env {
    /// Makes an environment whose slots have a value.
    pub fn new(heap: &gc::Heap, parent: Option<Gc<Env>>, count: u32, value: Value) -> Gc<Env> {
        let env = heap.alloc_extra(
            Env {
                parent,
                count: Cell::new(0),
            },
            count as usize * 8,
        );
        unsafe {
            for slot in 0..count as usize {
                env.slots().add(slot).write(value);
            }
        }
        env.count.set(count);
        env
    }

    /// Makes a copy.
    pub fn copy(heap: &gc::Heap, from: Gc<Env>) -> Gc<Env> {
        let env = Env::new(heap, from.parent, from.count.get(), Value::UNDEFINED);
        unsafe {
            env.slots()
                .copy_from_nonoverlapping(from.slots(), from.count.get() as usize);
        }
        env
    }

    /// Returns the address of the slots.
    #[inline(always)]
    fn slots(&self) -> *mut Value {
        let this: *const Env = self;
        unsafe { this.add(1).cast::<Value>().cast_mut() }
    }

    /// Returns the value of a slot.
    #[inline(always)]
    pub fn load(&self, slot: u32) -> Value {
        debug_assert!(slot < self.count.get());
        unsafe { self.slots().add(slot as usize).read() }
    }

    /// Changes the value of a slot.
    #[inline(always)]
    pub fn store(&self, slot: u32, value: Value) {
        debug_assert!(slot < self.count.get());
        unsafe { self.slots().add(slot as usize).write(value) };
    }
}

unsafe impl Trace for Env {
    fn trace(&self, marker: &mut Marker) {
        self.parent.trace(marker);
        for slot in 0..self.count.get() {
            self.load(slot).trace(marker);
        }
    }
}
