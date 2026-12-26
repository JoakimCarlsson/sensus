//! The loop that runs instructions.

use super::operate::function_data;
use super::stack::{FRAMES, Frame, REGISTERS};
use super::{Descriptor, ErrorKind, Proto, Vm};
use crate::code::{Code, Compiled, Env, Op, Script, Surroundings, Template};
use crate::compiler::{Goal, NONE, compile_program, compile_template};
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::Str;
use crate::symbol::{Key, Symbol, SymbolUse};
use crate::syntax::arena::Arena;
use crate::syntax::ast::FunctionKind;
use crate::syntax::parser::{Options, parse};
use crate::value::{Kind, Result, Thrown, Value};
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;

/// How a generator goes on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum Resume {
    /// `next`
    Next = 0,
    /// `throw`
    Throw = 1,
    /// `return`
    Return = 2,
}

/// What a generator is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// It was only called.
    Fresh,
    /// It waits at a `yield`.
    Paused,
    /// It runs.
    Running,
    /// It is finished.
    Done,
}

/// The data of a generator.
pub struct GeneratorData {
    /// What it is doing.
    phase: Cell<Phase>,
    /// Whether the last yielded value is a finished result object.
    is_raw: Cell<bool>,
    /// The function and its registers while it does not run.
    saved: RefCell<Option<(Frame, Vec<Value>)>>,
}

unsafe impl Trace for GeneratorData {
    fn trace(&self, marker: &mut Marker) {
        if let Some((frame, registers)) = &*self.saved.borrow() {
            frame.trace(marker);
            registers.trace(marker);
        }
    }
}

/// Returns the kind of an error by its number.
fn error_kind(number: u8) -> ErrorKind {
    [
        ErrorKind::Plain,
        ErrorKind::Eval,
        ErrorKind::Range,
        ErrorKind::Reference,
        ErrorKind::Syntax,
        ErrorKind::Type,
        ErrorKind::Uri,
    ][usize::from(number)]
}

/// Returns the environment some levels around another.
#[inline(always)]
fn outer(mut env: Gc<Env>, depth: u32) -> Gc<Env> {
    for _ in 0..depth {
        env = unsafe { env.parent.unwrap_unchecked() };
    }
    env
}

impl Vm {
    /// Returns the instructions of a function, compiling it the first time.
    #[inline(always)]
    fn code_of(&self, template: Gc<Template>) -> Result<Gc<Compiled>> {
        match template.code.get() {
            Some(code) => Ok(code),
            None => self.compile(template),
        }
    }

    /// Compiles a function.
    #[cold]
    #[inline(never)]
    fn compile(&self, template: Gc<Template>) -> Result<Gc<Compiled>> {
        compile_template(self, template)
            .map_err(|(message, _)| self.fail(ErrorKind::Syntax, &message))
    }

    /// Adds the frame of a compiled function whose `this` and arguments are in
    /// registers from `base` on.
    #[inline(always)]
    fn enter(
        &self,
        function: Obj,
        base: usize,
        count: usize,
        new_target: Value,
        instance: Value,
        to: Option<u16>,
    ) -> Result<()> {
        let stack = &self.state.stack;
        let data = function_data(&function);
        let code = self.code_of(data.template)?;
        let registers = code.registers as usize;
        if base + registers + count + 1 > REGISTERS || stack.depth() + 1 > FRAMES - 8 {
            return Err(self.fail(ErrorKind::Range, "Maximum call stack size exceeded"));
        }
        let args = if code.needs_arguments {
            unsafe { std::slice::from_raw_parts(stack.register(base + 1), count) }.to_vec()
        } else {
            Vec::new()
        };
        for number in 1 + count.min(code.params as usize)..registers {
            unsafe { stack.register(base + number).write(Value::UNDEFINED) };
        }
        stack.push(Frame {
            code,
            function,
            env: data.env,
            new_target,
            instance,
            generator: None,
            args,
            base,
            old_top: stack.top(),
            next: 0,
            to: to.unwrap_or(0),
            is_entry: to.is_none(),
        });
        stack.set_top(base + registers);
        Ok(())
    }

    /// Runs a compiled function that native code calls.
    pub(super) fn interpret(
        &self,
        function: Obj,
        this: Value,
        list: &[Value],
        new_target: Value,
    ) -> Result {
        self.check_stack()?;
        let template = function_data(&function).template;
        let is_class = matches!(
            template.kind,
            FunctionKind::Constructor | FunctionKind::DerivedConstructor
        );
        if is_class && new_target.is_undefined() {
            return Err(self.fail_class(template));
        }
        let stack = &self.state.stack;
        let base = stack.top();
        if base + list.len() + 1 > REGISTERS {
            return Err(self.fail(ErrorKind::Range, "Maximum call stack size exceeded"));
        }
        unsafe {
            stack.register(base).write(this);
            stack
                .register(base + 1)
                .copy_from(list.as_ptr(), list.len());
        }
        stack.set_top(base + 1 + list.len());
        let before = self.state.realm.get();
        let entered = self.enter(function, base, list.len(), new_target, Value::EMPTY, None);
        let result = match entered {
            Ok(()) => {
                unsafe { (*stack.frame()).old_top = base };
                self.run(false)
            }
            Err(thrown) => {
                stack.set_top(base);
                Err(thrown)
            }
        };
        self.state.realm.set(before);
        result
    }

    /// Fails because a class was called without `new`.
    #[cold]
    fn fail_class(&self, template: Gc<Template>) -> Thrown {
        let name = template.name.display();
        let message = format!("Class constructor {name} cannot be invoked without 'new'");
        self.fail(ErrorKind::Type, &message)
    }

    /// Lets a generator go on. Returns the result object of `next` and the
    /// like.
    ///
    /// # Errors
    ///
    /// Fails when the generator throws or is running already.
    pub fn resume(&self, generator: Value, how: Resume, value: Value) -> Result {
        let object = generator.as_object();
        let Some(data) = object
            .as_ref()
            .and_then(|object| object.data::<GeneratorData>())
        else {
            return Err(self.fail(ErrorKind::Type, "The value is not a generator"));
        };
        let phase = data.phase.get();
        if phase == Phase::Running {
            return Err(self.fail(ErrorKind::Type, "Generator is already running"));
        }
        if phase == Phase::Fresh && how != Resume::Next {
            data.phase.set(Phase::Done);
            *data.saved.borrow_mut() = None;
        }
        if data.phase.get() == Phase::Done {
            return match how {
                Resume::Next => Ok(self.new_iterator_result(Value::UNDEFINED, true).into()),
                Resume::Throw => Err(self.throw(value)),
                Resume::Return => Ok(self.new_iterator_result(value, true).into()),
            };
        }
        self.check_stack()?;
        let stack = &self.state.stack;
        let saved = data.saved.borrow_mut().take();
        let Some((mut frame, registers)) = saved else {
            return Err(self.fail(ErrorKind::Type, "Generator is already running"));
        };
        let base = stack.top();
        if base + registers.len() > REGISTERS || stack.depth() + 1 > FRAMES - 8 {
            *data.saved.borrow_mut() = Some((frame, registers));
            return Err(self.fail(ErrorKind::Range, "Maximum call stack size exceeded"));
        }
        unsafe {
            stack
                .register(base)
                .copy_from(registers.as_ptr(), registers.len());
        }
        frame.base = base;
        frame.old_top = base;
        frame.is_entry = true;
        let mut fails = false;
        if phase == Phase::Paused {
            let op = frame.code.ops[frame.next - 1];
            let to = base + usize::from(op.a);
            unsafe {
                if op.code == Code::YieldRaw {
                    stack.register(to).write(value);
                    stack.register(to + 1).write(Value::int(how as i32));
                } else if how == Resume::Throw {
                    self.state.exception.set(value);
                    fails = true;
                } else {
                    stack.register(to).write(value);
                    frame.next += usize::from(how == Resume::Return);
                }
            }
        }
        stack.set_top(base + registers.len());
        stack.push(frame);
        data.phase.set(Phase::Running);
        let before = self.state.realm.get();
        let result = self.run(fails);
        self.state.realm.set(before);
        if data.phase.get() == Phase::Running {
            data.phase.set(Phase::Done);
            return Ok(self.new_iterator_result(result?, true).into());
        }
        let value = result?;
        if data.is_raw.get() {
            return Ok(value);
        }
        Ok(self.new_iterator_result(value, false).into())
    }

    /// Takes the running generator off the stack to go on later.
    fn suspend(&self, generator: &GeneratorData, phase: Phase, is_raw: bool) {
        let stack = &self.state.stack;
        let base = unsafe { (*stack.frame()).base };
        let count = stack.top() - base;
        let registers = unsafe { std::slice::from_raw_parts(stack.register(base), count) };
        let registers = registers.to_vec();
        let frame = stack.pop();
        self.heap.add_external(count * 8 + size_of::<Frame>());
        *generator.saved.borrow_mut() = Some((frame, registers));
        generator.phase.set(phase);
        generator.is_raw.set(is_raw);
    }

    /// Finds the handler for an error in the running functions up to the one
    /// native code called. Frames without one are removed.
    #[cold]
    #[inline(never)]
    fn unwind(&self) -> Result<()> {
        let stack = &self.state.stack;
        loop {
            let frame = unsafe { &mut *stack.frame() };
            let at = frame.next.saturating_sub(1) as u32;
            let handler = frame
                .code
                .handlers
                .iter()
                .find(|handler| handler.start <= at && at < handler.end);
            if let Some(handler) = handler {
                frame.next = handler.target as usize;
                let register = frame.base + usize::from(handler.register);
                let error = self.state.exception.replace(Value::UNDEFINED);
                unsafe { stack.register(register).write(error) };
                return Ok(());
            }
            if stack.pop().is_entry {
                return Err(Thrown);
            }
        }
    }

    /// Runs the function of the last frame until it returns or pauses. With
    /// `fails` it starts by throwing the current error.
    #[allow(clippy::cognitive_complexity, unused_unsafe)]
    fn run(&self, mut fails: bool) -> Result {
        let stack = &self.state.stack;
        'frame: loop {
            if fails {
                self.unwind()?;
                fails = false;
            }
            let frame = stack.frame();
            let code = unsafe { (*frame).code };
            let regs = unsafe { stack.register((*frame).base) };
            let ops = code.ops.as_ptr();
            let mut pc = unsafe { ops.add((*frame).next) };
            self.state.realm.set(Some(code.template.realm));

            macro_rules! r {
                ($number:expr) => {
                    unsafe { *regs.add($number as usize) }
                };
            }
            macro_rules! set {
                ($number:expr, $value:expr) => {{
                    let value: Value = $value;
                    unsafe { regs.add($number as usize).write(value) }
                }};
            }
            macro_rules! save {
                () => {
                    unsafe { (*frame).next = pc.offset_from(ops) as usize }
                };
            }
            macro_rules! tri {
                ($result:expr) => {{
                    save!();
                    match $result {
                        Ok(value) => value,
                        Err(Thrown) => {
                            fails = true;
                            continue 'frame;
                        }
                    }
                }};
            }
            macro_rules! jump {
                ($distance:expr) => {
                    pc = unsafe { pc.offset($distance as isize) }
                };
            }
            macro_rules! env {
                ($number:expr) => {
                    if $number == NONE {
                        unsafe { (*frame).env }
                    } else {
                        Some(unsafe { r!($number).cast::<Env>() })
                    }
                };
            }
            macro_rules! some_env {
                ($number:expr) => {
                    unsafe { env!($number).unwrap_unchecked() }
                };
            }
            macro_rules! constant {
                ($number:expr) => {
                    unsafe { *code.constants.get_unchecked($number as usize) }
                };
            }
            macro_rules! key {
                ($number:expr) => {
                    tri!(self.to_key(constant!($number)))
                };
            }
            macro_rules! cache {
                ($number:expr) => {
                    unsafe { code.caches.get_unchecked($number as usize) }
                };
            }
            macro_rules! arithmetic {
                ($op:expr, $ints:ident, $doubles:tt) => {{
                    let (left, right) = (r!($op.b), r!($op.c));
                    let small = if left.is_int() && right.is_int() {
                        left.int_bits().$ints(right.int_bits())
                    } else {
                        None
                    };
                    let value = if let Some(small) = small {
                        Value::int(small)
                    } else if let (Some(a), Some(b)) = (left.as_number(), right.as_number()) {
                        Value::number(a $doubles b)
                    } else if $op.code == Code::Add {
                        tri!(self.add(left, right))
                    } else {
                        tri!(self.arithmetic($op.code, left, right))
                    };
                    set!($op.a, value);
                }};
            }
            macro_rules! bits {
                ($op:expr, $left:ident, $right:ident, $value:expr) => {{
                    let (left, right) = (r!($op.b), r!($op.c));
                    let value = if left.is_int() && right.is_int() {
                        let ($left, $right) = (left.int_bits(), right.int_bits());
                        $value
                    } else {
                        tri!(self.arithmetic($op.code, left, right))
                    };
                    set!($op.a, value);
                }};
            }
            macro_rules! compare {
                ($left:expr, $right:expr, $compare:tt, $($order:ident)|+) => {{
                    let (left, right) = ($left, $right);
                    if left.is_int() && right.is_int() {
                        left.int_bits() $compare right.int_bits()
                    } else if let (Some(a), Some(b)) = (left.as_number(), right.as_number()) {
                        a $compare b
                    } else {
                        let order = tri!(self.compare(left, right));
                        matches!(order, $(Some(Ordering::$order))|+)
                    }
                }};
            }
            macro_rules! jump_compare {
                ($op:expr, $compare:tt, $($order:ident)|+) => {
                    if compare!(r!($op.a), r!($op.b), $compare, $($order)|+) != ($op.x != 0) {
                        jump!($op.signed());
                    }
                };
            }
            macro_rules! finish {
                ($value:expr) => {{
                    let value: Value = $value;
                    let done = stack.pop();
                    if done.is_entry {
                        return Ok(value);
                    }
                    let value = if done.instance.is_empty() || value.is_object() {
                        value
                    } else {
                        done.instance
                    };
                    unsafe {
                        let caller = stack.frame();
                        stack
                            .register((*caller).base + usize::from(done.to))
                            .write(value);
                    }
                    continue 'frame;
                }};
            }
            macro_rules! unsupported {
                ($what:literal) => {
                    tri!(Err(self.fail(
                        ErrorKind::Plain,
                        concat!($what, " is not supported yet")
                    )))
                };
            }

            loop {
                let op: Op = unsafe { *pc };
                pc = unsafe { pc.add(1) };
                match op.code {
                    Code::Move => set!(op.a, r!(op.b)),
                    Code::LoadInt => set!(op.a, Value::int(op.get_wide())),
                    Code::LoadSmall => set!(op.a, Value::small(op.get_wide() as u8)),
                    Code::LoadConst => set!(op.a, constant!(op.get_wide())),
                    Code::LoadClosure => {
                        let env = unsafe { (*frame).env };
                        set!(op.a, env.map_or(Value::UNDEFINED, Value::cell));
                    }
                    Code::LoadCallee => set!(op.a, unsafe { (*frame).function }.into()),
                    Code::LoadHome => {
                        let function = unsafe { (*frame).function };
                        set!(op.a, function_data(&function).home.get().into());
                    }
                    Code::LoadNewTarget => set!(op.a, unsafe { (*frame).new_target }),
                    Code::NewEnv => {
                        let first = if op.x != 0 {
                            Value::EMPTY
                        } else {
                            Value::UNDEFINED
                        };
                        let env = Env::new(&self.heap, env!(op.b), op.c.into(), first);
                        set!(op.a, Value::cell(env));
                    }
                    Code::CopyEnv => {
                        let env = Env::copy(&self.heap, some_env!(op.a));
                        set!(op.a, Value::cell(env));
                    }
                    Code::LoadEnv => {
                        let env = outer(some_env!(op.b), op.x.into());
                        set!(op.a, env.load(op.c.into()));
                    }
                    Code::StoreEnv => {
                        let env = outer(some_env!(op.b), op.x.into());
                        env.store(op.c.into(), r!(op.a));
                    }
                    Code::OuterEnv => {
                        let env = outer(some_env!(op.b), op.c.into());
                        set!(op.a, Value::cell(env));
                    }
                    Code::CheckDeclared => {
                        if r!(op.a).is_empty() {
                            let key = key!(op.get_wide());
                            tri!(Err(self.fail_undeclared(key)))
                        }
                    }
                    Code::CheckThis => {
                        if r!(op.a).is_empty() == (op.x == 0) {
                            let message = if op.x == 0 {
                                "Must call super constructor in derived class before accessing \
                                 'this' or returning from derived constructor"
                            } else {
                                "Super constructor may only be called once"
                            };
                            tri!(Err(self.fail(ErrorKind::Reference, message)))
                        }
                    }
                    Code::ThrowConst => tri!(Err(self.fail_constant())),
                    Code::ThrowError => {
                        let message = tri!(self.to_str(constant!(op.get_wide())));
                        let message = message.to_string();
                        tri!(Err(self.fail(error_kind(op.x), &message)))
                    }
                    Code::GetGlobal => {
                        let cache = cache!(op.get_wide());
                        let global = code.template.realm.global;
                        let value = if cache.shape.get() == Some(global.shape())
                            && cache.epoch.get() == self.epoch.get()
                        {
                            global.load(cache.slot.get())
                        } else {
                            tri!(self.get_global(cache, op.x != 0))
                        };
                        set!(op.a, value);
                    }
                    Code::SetGlobal => {
                        let key = cache!(op.get_wide()).key;
                        tri!(self.set_global(key, r!(op.a), op.x != 0));
                    }
                    Code::InitGlobal => {
                        let key = key!(op.get_wide());
                        tri!(self.init_global(key, r!(op.a), op.x));
                    }
                    Code::GetProp => {
                        let value = r!(op.b);
                        let cache = cache!(op.c);
                        let mut found = None;
                        if let Some(object) = value.as_object()
                            && cache.shape.get() == Some(object.shape())
                        {
                            found = match cache.holder.get() {
                                None => Some(object.load(cache.slot.get())),
                                Some(holder) if cache.epoch.get() == self.epoch.get() => {
                                    Some(holder.load(cache.slot.get()))
                                }
                                Some(_) => None,
                            };
                        }
                        let value = match found {
                            Some(found) => found,
                            None => tri!(self.get_cached(value, cache)),
                        };
                        set!(op.a, value);
                    }
                    Code::GetLength => {
                        let value = r!(op.b);
                        let length = match value.kind() {
                            Some(Kind::Array) => unsafe {
                                let array = value.cast::<Object>();
                                let data = array.data_unchecked::<crate::object::ArrayData>();
                                data.length.get().into()
                            },
                            Some(Kind::String) => unsafe { value.cast::<Str>() }.len().into(),
                            _ => tri!(self.get_cached(value, cache!(op.c))),
                        };
                        set!(op.a, length);
                    }
                    Code::SetProp => {
                        let (target, value) = (r!(op.a), r!(op.b));
                        let cache = cache!(op.c);
                        if let Some(object) = target.as_object()
                            && cache.shape.get() == Some(object.shape())
                        {
                            match cache.next.get() {
                                None => {
                                    object.store(cache.slot.get(), value);
                                    continue;
                                }
                                Some(next)
                                    if cache.epoch.get() == self.epoch.get()
                                        && !object.is_prototype() =>
                                {
                                    object.extend(next, cache.slot.get(), value);
                                    continue;
                                }
                                Some(_) => {}
                            }
                        }
                        tri!(self.set_cached(target, cache, value, op.x != 0));
                    }
                    Code::GetIndex => {
                        let (object, index) = (r!(op.b), r!(op.c));
                        if index.is_int()
                            && let Some(object) = object.as_object()
                            && let Some(value) = object.dense().get(index.int_bits() as usize)
                            && !value.is_empty()
                            && object.kind() <= Kind::Bound
                        {
                            set!(op.a, *value);
                            continue;
                        }
                        if object.is_nullish() {
                            let what = if object.is_null() {
                                "null"
                            } else {
                                "undefined"
                            };
                            let message = format!("Cannot read properties of {what}");
                            tri!(Err(self.fail(ErrorKind::Type, &message)))
                        }
                        let key = tri!(self.to_key(index));
                        let value = tri!(self.get_value(object, key));
                        set!(op.a, value);
                    }
                    Code::SetIndex => {
                        let (target, index, value) = (r!(op.a), r!(op.b), r!(op.c));
                        if index.is_int()
                            && let Some(object) = target.as_object()
                            && object.kind() <= Kind::Bound
                            && object.replace_dense(index.int_bits() as u32, value)
                        {
                            continue;
                        }
                        if target.is_nullish() {
                            let what = if target.is_null() {
                                "null"
                            } else {
                                "undefined"
                            };
                            let message = format!("Cannot set properties of {what}");
                            tri!(Err(self.fail(ErrorKind::Type, &message)))
                        }
                        let key = tri!(self.to_key(index));
                        tri!(self.set_value(target, key, value, op.x != 0));
                    }
                    Code::GetSuper => {
                        let key = tri!(self.to_key(r!(op.b + 1)));
                        let start = r!(op.b).as_object().and_then(|home| home.proto());
                        let value = match start.and_then(|start| self.find_property(start, key)) {
                            Some(property) => {
                                tri!(self.read_property(property, r!(op.b + 2)))
                            }
                            None => Value::UNDEFINED,
                        };
                        set!(op.a, value);
                    }
                    Code::SetSuper => {
                        let key = tri!(self.to_key(r!(op.b + 1)));
                        let start = r!(op.b).as_object().and_then(|home| home.proto());
                        let (this, value) = (r!(op.b + 2), r!(op.b + 3));
                        let start = start.or(this.as_object());
                        let is_done = match start {
                            Some(start) => tri!(self.set(start, key, value, this)),
                            None => false,
                        };
                        if !is_done && op.x != 0 {
                            let message = "Cannot assign to read only property of 'super'";
                            tri!(Err(self.fail(ErrorKind::Type, message)))
                        }
                    }
                    Code::GetPrivate => {
                        let value = tri!(self.get_private(r!(op.b), r!(op.c)));
                        set!(op.a, value);
                    }
                    Code::SetPrivate => {
                        tri!(self.set_private(r!(op.a), r!(op.c), r!(op.b)));
                    }
                    Code::AddPrivate => {
                        let object = tri!(self.to_object(r!(op.a)));
                        let key = Self::private_key(r!(op.c));
                        tri!(self.add_private(object, key, r!(op.b), Attributes::WRITABLE));
                    }
                    Code::HasPrivate => {
                        let Some(object) = r!(op.b).as_object() else {
                            let message = "Cannot use 'in' operator to search for a private \
                                           member in a value that is not an object";
                            tri!(Err(self.fail(ErrorKind::Type, message)))
                        };
                        let key = Self::private_key(r!(op.c));
                        set!(op.a, object.find(key).is_some().into());
                    }
                    Code::Delete => {
                        let object = tri!(self.to_object(r!(op.b)));
                        let key = tri!(self.to_key(r!(op.c)));
                        let is_gone = self.delete(object, key);
                        if !is_gone && op.x != 0 {
                            let message = format!("Cannot delete property '{}'", key.display());
                            tri!(Err(self.fail(ErrorKind::Type, &message)))
                        }
                        set!(op.a, is_gone.into());
                    }
                    Code::DeleteGlobal => {
                        let key = key!(op.get_wide());
                        let realm = code.template.realm;
                        let is_lexical = realm.lexicals.borrow().contains_key(&key);
                        let is_gone = !is_lexical && self.delete(realm.global, key);
                        set!(op.a, is_gone.into());
                    }
                    Code::In => {
                        let Some(object) = r!(op.c).as_object() else {
                            let message = "Cannot use 'in' operator to search for a key in a \
                                           value that is not an object";
                            tri!(Err(self.fail(ErrorKind::Type, message)))
                        };
                        let key = tri!(self.to_key(r!(op.b)));
                        set!(op.a, self.has_property(object, key).into());
                    }
                    Code::DefineProp => {
                        let object = unsafe { r!(op.a).cast::<Object>() };
                        let cache = cache!(op.c);
                        let shape = object.shape();
                        let value = r!(op.b);
                        if cache.shape.get() == Some(shape)
                            && let Some(next) = cache.next.get()
                            && !object.is_prototype()
                        {
                            object.extend(next, cache.slot.get(), value);
                            continue;
                        }
                        let wanted = Descriptor::data(value, Attributes::ALL);
                        let is_new = object.find(cache.key).is_none() && !object.is_lazy();
                        tri!(self.define_or_fail(object, cache.key, wanted));
                        let next = object.shape();
                        if is_new
                            && !next.is_dictionary()
                            && next.slot_count() == shape.slot_count() + 1
                        {
                            cache.shape.set(Some(shape));
                            cache.next.set(Some(next));
                            cache.slot.set(shape.slot_count());
                        }
                    }
                    Code::DefineIndex => {
                        let object = unsafe { r!(op.a).cast::<Object>() };
                        let key = tri!(self.to_key(r!(op.b)));
                        let wanted = Descriptor::data(r!(op.c), Attributes::ALL);
                        tri!(self.define_or_fail(object, key, wanted));
                    }
                    Code::DefineMethod => {
                        let object = unsafe { r!(op.a).cast::<Object>() };
                        tri!(self.define_method(object, r!(op.b), r!(op.c), op.x));
                    }
                    Code::SetName => {
                        let function = unsafe { r!(op.a).cast::<Object>() };
                        tri!(self.set_name(function, r!(op.b), op.x));
                    }
                    Code::SetHome => {
                        let function = unsafe { r!(op.a).cast::<Object>() };
                        function_data(&function).home.set(r!(op.b).as_object());
                    }
                    Code::DeclareVar => {
                        let env = outer(some_env!(NONE), op.x.into());
                        let key = key!(op.get_wide());
                        let object = match env.load(0).as_object() {
                            Some(object) => object,
                            None => {
                                let object = Object::plain(self, self.bare_shape, 0);
                                env.store(0, object.into());
                                object
                            }
                        };
                        if object.find(key).is_none() {
                            self.put(object, key, Value::UNDEFINED, Attributes::ALL);
                        }
                    }
                    Code::WithThis => {
                        let object = r!(op.b);
                        let is_vars = object.as_object().is_none_or(|object| {
                            object.proto().is_none() && object.shape() != self.bare_shape
                        });
                        let this = if is_vars { Value::UNDEFINED } else { object };
                        set!(op.a, this);
                    }
                    Code::NewObject => {
                        let shape = self.root_shape(Some(self.proto(Proto::Object)));
                        let count = op.get_wide().clamp(0, 64) as u8;
                        set!(op.a, Object::plain(self, shape, count).into());
                    }
                    Code::NewArray => {
                        let array = self.new_array(&[]);
                        array.reserve_dense(self, op.get_wide() as usize);
                        set!(op.a, array.into());
                    }
                    Code::Push | Code::PushHole => {
                        let array = unsafe { r!(op.a).cast::<Object>() };
                        let is_hole = op.code == Code::PushHole;
                        let value = if is_hole { Value::EMPTY } else { r!(op.b) };
                        array.push_dense(self, value);
                        let count = array.dense().len() as u32;
                        unsafe { array.data_unchecked::<crate::object::ArrayData>() }
                            .length
                            .set(count);
                    }
                    Code::PushAll => {
                        let array = unsafe { r!(op.a).cast::<Object>() };
                        let (iterator, next) = tri!(self.get_iterator(r!(op.b)));
                        while let Some(value) = tri!(self.next_value(iterator, next)) {
                            array.push_dense(self, value);
                        }
                        let count = array.dense().len() as u32;
                        unsafe { array.data_unchecked::<crate::object::ArrayData>() }
                            .length
                            .set(count);
                    }
                    Code::CopyProps => {
                        let object = unsafe { r!(op.a).cast::<Object>() };
                        let except = if op.x != 0 {
                            r!(op.c).as_object()
                        } else {
                            None
                        };
                        tri!(self.copy_properties(object, r!(op.b), except));
                    }
                    Code::SetProto => {
                        let object = unsafe { r!(op.a).cast::<Object>() };
                        let proto = r!(op.b);
                        if proto.is_null() || proto.is_object() {
                            object.set_proto(self, proto.as_object());
                        }
                    }
                    Code::NewRegExp => unsupported!("A regular expression"),
                    Code::TemplateObject => {
                        set!(op.a, self.template_object(code, op.get_wide() as usize));
                    }
                    Code::NewFunction => {
                        let template = code.templates[usize::from(op.b)];
                        set!(op.a, self.new_function(template, env!(op.c)).into());
                    }
                    Code::NewClass => {
                        let template = code.templates[usize::from(op.b)];
                        let heritage = (op.x != 0).then(|| r!(op.a + 1));
                        let made = self.new_class(template, env!(op.c), heritage);
                        let (class, proto) = tri!(made);
                        set!(op.a, class.into());
                        set!(op.a + 1, proto.into());
                    }
                    Code::SetFields => {
                        let class = unsafe { r!(op.a).cast::<Object>() };
                        function_data(&class).fields.set(r!(op.b).as_object());
                    }
                    Code::RunFields => {
                        let class = unsafe { r!(op.b).cast::<Object>() };
                        tri!(self.run_fields(class, r!(op.a)));
                    }
                    Code::NewArguments => {
                        let frame = unsafe { &*frame };
                        let callee = (!code.template.strict).then_some(frame.function);
                        let object = self.new_arguments(&frame.args, callee);
                        set!(op.a, object.into());
                    }
                    Code::RestArguments => {
                        let args = unsafe { &(*frame).args };
                        let rest = args.get(usize::from(op.b)..).unwrap_or_default();
                        set!(op.a, self.new_array(rest).into());
                    }
                    Code::Call | Code::CallEval => {
                        let callee = r!(op.b);
                        let is_array = op.code == Code::CallEval && op.x & 2 != 0;
                        if op.code == Code::CallEval {
                            pc = unsafe { pc.add(1) };
                        }
                        save!();
                        let count = usize::from(op.c);
                        if callee.kind() == Some(Kind::Function) && !is_array {
                            let callee = unsafe { callee.cast::<Object>() };
                            let template = function_data(&callee).template;
                            if matches!(
                                template.kind,
                                FunctionKind::Constructor | FunctionKind::DerivedConstructor
                            ) {
                                tri!(Err(self.fail_class(template)))
                            }
                            let base = unsafe { (*frame).base } + usize::from(op.b) + 1;
                            tri!(self.enter(
                                callee,
                                base,
                                count,
                                Value::UNDEFINED,
                                Value::EMPTY,
                                Some(op.a)
                            ));
                            continue 'frame;
                        }
                        if !callee
                            .as_object()
                            .is_some_and(|callee| callee.is_callable())
                        {
                            let next = unsafe { (*frame).next };
                            tri!(Err(self.fail_call(code, next, false)))
                        }
                        let value = if is_array {
                            let list = unsafe { r!(op.b + 2).cast::<Object>() };
                            tri!(self.call(callee, r!(op.b + 1), list.dense()))
                        } else {
                            let first = unsafe { regs.add(usize::from(op.b) + 2) };
                            let list = unsafe { std::slice::from_raw_parts(first, count) };
                            tri!(self.call(callee, r!(op.b + 1), list))
                        };
                        set!(op.a, value);
                    }
                    Code::CallArray => {
                        let callee = r!(op.b);
                        if !callee
                            .as_object()
                            .is_some_and(|callee| callee.is_callable())
                        {
                            save!();
                            let next = unsafe { (*frame).next };
                            tri!(Err(self.fail_call(code, next, false)))
                        }
                        let list = unsafe { r!(op.b + 2).cast::<Object>() };
                        let value = tri!(self.call(callee, r!(op.b + 1), list.dense()));
                        set!(op.a, value);
                    }
                    Code::New | Code::NewWithArray => {
                        let (callee, new_target) = (r!(op.b), r!(op.b + 1));
                        save!();
                        let object = callee.as_object().filter(|callee| callee.is_constructor());
                        let Some(object) = object else {
                            let next = unsafe { (*frame).next };
                            tri!(Err(self.fail_call(code, next, true)))
                        };
                        if op.code == Code::NewWithArray {
                            let list = unsafe { r!(op.b + 2).cast::<Object>() };
                            let value = tri!(self.construct(callee, list.dense(), new_target));
                            set!(op.a, value);
                            continue;
                        }
                        let count = usize::from(op.c);
                        if object.kind() != Kind::Function {
                            let first = unsafe { regs.add(usize::from(op.b) + 2) };
                            let list = unsafe { std::slice::from_raw_parts(first, count) };
                            let value = tri!(self.construct(callee, list, new_target));
                            set!(op.a, value);
                            continue;
                        }
                        let kind = function_data(&object).template.kind;
                        let instance = if kind == FunctionKind::DerivedConstructor {
                            Value::EMPTY
                        } else {
                            tri!(self.new_instance(new_target, Proto::Object)).into()
                        };
                        set!(op.b + 1, instance);
                        let base = unsafe { (*frame).base } + usize::from(op.b) + 1;
                        tri!(self.enter(object, base, count, new_target, instance, Some(op.a)));
                        continue 'frame;
                    }
                    Code::SuperConstructor => {
                        let class = r!(op.b).as_object();
                        let parent = class.and_then(|class| class.proto());
                        let parent = parent.filter(|parent| parent.is_constructor());
                        let Some(parent) = parent else {
                            let message = "Super constructor is not a constructor";
                            tri!(Err(self.fail(ErrorKind::Type, message)))
                        };
                        set!(op.a, parent.into());
                    }
                    Code::Return => finish!(r!(op.a)),
                    Code::ReturnDerived => {
                        let (value, this) = (r!(op.a), r!(op.b));
                        if value.is_object() {
                            finish!(value);
                        }
                        if !value.is_undefined() {
                            let message =
                                "Derived constructors may only return object or undefined";
                            tri!(Err(self.fail(ErrorKind::Type, message)))
                        }
                        if this.is_empty() {
                            let message = "Must call super constructor in derived class before \
                                           accessing 'this' or returning from derived constructor";
                            tri!(Err(self.fail(ErrorKind::Reference, message)))
                        }
                        finish!(this);
                    }
                    Code::Jump | Code::Loop => jump!(op.get_wide()),
                    Code::JumpIf => {
                        if Self::to_bool(r!(op.a)) {
                            jump!(op.get_wide());
                        }
                    }
                    Code::JumpIfNot => {
                        if !Self::to_bool(r!(op.a)) {
                            jump!(op.get_wide());
                        }
                    }
                    Code::JumpIfNullish => {
                        if r!(op.a).is_nullish() {
                            jump!(op.get_wide());
                        }
                    }
                    Code::JumpIfNotNullish => {
                        if !r!(op.a).is_nullish() {
                            jump!(op.get_wide());
                        }
                    }
                    Code::JumpIfDefined => {
                        if !r!(op.a).is_undefined() {
                            jump!(op.get_wide());
                        }
                    }
                    Code::JumpIfInt => {
                        if r!(op.a) == Value::int(op.b.into()) {
                            jump!(op.signed());
                        }
                    }
                    Code::JumpLess => jump_compare!(op, <, Less),
                    Code::JumpLessEqual => jump_compare!(op, <=, Less | Equal),
                    Code::JumpGreater => jump_compare!(op, >, Greater),
                    Code::JumpGreaterEqual => jump_compare!(op, >=, Greater | Equal),
                    Code::JumpStrictEqual => {
                        if Self::strict_equals(r!(op.a), r!(op.b)) != (op.x != 0) {
                            jump!(op.signed());
                        }
                    }
                    Code::JumpEqual => {
                        if tri!(self.equals(r!(op.a), r!(op.b))) != (op.x != 0) {
                            jump!(op.signed());
                        }
                    }
                    Code::Add => arithmetic!(op, checked_add, +),
                    Code::Sub => arithmetic!(op, checked_sub, -),
                    Code::Mul => {
                        let (left, right) = (r!(op.b), r!(op.c));
                        let value = match (left.as_number(), right.as_number()) {
                            (Some(a), Some(b)) => Value::number(a * b),
                            _ => tri!(self.arithmetic(op.code, left, right)),
                        };
                        set!(op.a, value);
                    }
                    Code::Div => {
                        let (left, right) = (r!(op.b), r!(op.c));
                        let value = match (left.as_number(), right.as_number()) {
                            (Some(a), Some(b)) => Value::number(a / b),
                            _ => tri!(self.arithmetic(op.code, left, right)),
                        };
                        set!(op.a, value);
                    }
                    Code::Mod => {
                        let (left, right) = (r!(op.b), r!(op.c));
                        let value = if left.is_int()
                            && right.is_int()
                            && left.int_bits() >= 0
                            && right.int_bits() > 0
                        {
                            Value::int(left.int_bits() % right.int_bits())
                        } else {
                            tri!(self.arithmetic(op.code, left, right))
                        };
                        set!(op.a, value);
                    }
                    Code::Exp => {
                        let value = tri!(self.arithmetic(op.code, r!(op.b), r!(op.c)));
                        set!(op.a, value);
                    }
                    Code::BitAnd => bits!(op, a, b, Value::int(a & b)),
                    Code::BitOr => bits!(op, a, b, Value::int(a | b)),
                    Code::BitXor => bits!(op, a, b, Value::int(a ^ b)),
                    Code::ShiftLeft => bits!(op, a, b, Value::int(a.wrapping_shl(b as u32))),
                    Code::ShiftRight => bits!(op, a, b, Value::int(a.wrapping_shr(b as u32))),
                    Code::ShiftRightUnsigned => {
                        bits!(op, a, b, Value::from((a as u32).wrapping_shr(b as u32)));
                    }
                    Code::AddInt => {
                        let value = r!(op.b);
                        let by = if op.x == 0 { op.signed() } else { -op.signed() };
                        let small = if value.is_int() {
                            value.int_bits().checked_add(by)
                        } else {
                            None
                        };
                        let value = if let Some(small) = small {
                            Value::int(small)
                        } else if let Some(number) = value.as_number() {
                            Value::number(number + f64::from(by))
                        } else if op.x == 0 {
                            tri!(self.add(value, Value::int(by)))
                        } else {
                            tri!(self.arithmetic(Code::Sub, value, Value::int(-by)))
                        };
                        set!(op.a, value);
                    }
                    Code::AndInt => {
                        let value = r!(op.b);
                        let value = if value.is_int() {
                            Value::int(value.int_bits() & op.signed())
                        } else {
                            tri!(self.arithmetic(Code::BitAnd, value, Value::int(op.signed())))
                        };
                        set!(op.a, value);
                    }
                    Code::Equal => {
                        let is_equal = tri!(self.equals(r!(op.b), r!(op.c)));
                        set!(op.a, is_equal.into());
                    }
                    Code::NotEqual => {
                        let is_equal = tri!(self.equals(r!(op.b), r!(op.c)));
                        set!(op.a, (!is_equal).into());
                    }
                    Code::StrictEqual => {
                        set!(op.a, Self::strict_equals(r!(op.b), r!(op.c)).into());
                    }
                    Code::StrictNotEqual => {
                        set!(op.a, (!Self::strict_equals(r!(op.b), r!(op.c))).into());
                    }
                    Code::Less => {
                        set!(op.a, compare!(r!(op.b), r!(op.c), <, Less).into());
                    }
                    Code::LessEqual => {
                        set!(op.a, compare!(r!(op.b), r!(op.c), <=, Less | Equal).into());
                    }
                    Code::Greater => {
                        set!(op.a, compare!(r!(op.b), r!(op.c), >, Greater).into());
                    }
                    Code::GreaterEqual => {
                        set!(
                            op.a,
                            compare!(r!(op.b), r!(op.c), >=, Greater | Equal).into()
                        );
                    }
                    Code::Instanceof => {
                        let is_instance = tri!(self.instance_of(r!(op.b), r!(op.c)));
                        set!(op.a, is_instance.into());
                    }
                    Code::Negate | Code::BitNot => {
                        let value = tri!(self.unary(op.code, r!(op.b)));
                        set!(op.a, value);
                    }
                    Code::Increment | Code::Decrement => {
                        let value = r!(op.b);
                        let by = if op.code == Code::Increment { 1 } else { -1 };
                        let small = if value.is_int() {
                            value.int_bits().checked_add(by)
                        } else {
                            None
                        };
                        let value = match small {
                            Some(small) => Value::int(small),
                            None => tri!(self.unary(op.code, value)),
                        };
                        set!(op.a, value);
                    }
                    Code::Not => set!(op.a, (!Self::to_bool(r!(op.b))).into()),
                    Code::Typeof => {
                        set!(op.a, self.text(Self::type_name(r!(op.b))));
                    }
                    Code::ToNumber => {
                        let number = tri!(self.to_number(r!(op.b)));
                        set!(op.a, number.into());
                    }
                    Code::ToNumeric => {
                        let value = r!(op.b);
                        if value.is_number() {
                            set!(op.a, value);
                        } else {
                            let value = tri!(self.to_numeric(value));
                            set!(op.a, value);
                        }
                    }
                    Code::ToKey => {
                        if op.x != 0 && r!(op.c).is_nullish() {
                            let message = "Cannot read properties of undefined or null";
                            tri!(Err(self.fail(ErrorKind::Type, message)))
                        }
                        let key = tri!(self.key_value(r!(op.b)));
                        set!(op.a, key);
                    }
                    Code::ToObject => {
                        let object = tri!(self.to_object(r!(op.b)));
                        set!(op.a, object.into());
                    }
                    Code::Concat => {
                        let mut text = tri!(self.to_str(r!(op.b)));
                        for at in 1..op.c {
                            let part = tri!(self.to_str(r!(op.b + at)));
                            text = tri!(self.concat(text, part));
                        }
                        set!(op.a, text.into());
                    }
                    Code::SloppyThis => {
                        let this = r!(op.a);
                        if this.is_nullish() {
                            set!(op.a, code.template.realm.global.into());
                        } else if !this.is_object() {
                            let this = tri!(self.to_object(this));
                            set!(op.a, this.into());
                        }
                    }
                    Code::CheckCoercible => {
                        if r!(op.a).is_nullish() {
                            let what = if r!(op.a).is_null() {
                                "null"
                            } else {
                                "undefined"
                            };
                            let message = format!("Cannot destructure '{what}'");
                            tri!(Err(self.fail(ErrorKind::Type, &message)))
                        }
                    }
                    Code::CheckObject => {
                        tri!(self.iterator_result(r!(op.a)));
                    }
                    Code::GetIterator => {
                        if op.x != 0 {
                            unsupported!("Async iteration");
                        }
                        let (iterator, next) = tri!(self.get_iterator(r!(op.b)));
                        set!(op.a, iterator);
                        set!(op.a + 1, next);
                    }
                    Code::Next => {
                        if let Some(value) = tri!(self.next_value(r!(op.b), r!(op.b + 1))) {
                            set!(op.a, value);
                            pc = unsafe { pc.add(1) };
                        }
                    }
                    Code::CallNext => {
                        let value = tri!(self.call(r!(op.b + 1), r!(op.b), &[r!(op.c)]));
                        set!(op.a, value);
                    }
                    Code::Unpack => {
                        let result = tri!(self.iterator_result(r!(op.b)));
                        let done = tri!(self.get(result, self.state.keys.done));
                        let is_done = Self::to_bool(done);
                        if op.x == 0 || (op.x == 1) == is_done {
                            let value = tri!(self.get(result, self.state.keys.value));
                            set!(op.a, value);
                        }
                        if !is_done {
                            pc = unsafe { pc.add(1) };
                        }
                    }
                    Code::CloseIterator => {
                        tri!(self.close_iterator(r!(op.a), op.x != 0));
                    }
                    Code::GetMethod => {
                        let key = key!(op.c);
                        let method = tri!(self.get_method(r!(op.b), key));
                        set!(op.a, method.into());
                    }
                    Code::ForIn => {
                        let names = tri!(self.new_names(r!(op.b)));
                        set!(op.a, names);
                    }
                    Code::NextName => {
                        if let Some(name) = self.next_name(r!(op.b)) {
                            set!(op.a, name);
                            pc = unsafe { pc.add(1) };
                        }
                    }
                    Code::IteratorResult => {
                        let result = self.new_iterator_result(r!(op.b), op.x != 0);
                        set!(op.a, result.into());
                    }
                    Code::Start => {
                        if code.template.is_async || !code.template.is_generator {
                            unsupported!("An async generator or module");
                        }
                        let function = unsafe { (*frame).function };
                        let proto = tri!(self.get(function, self.state.keys.prototype));
                        let other = self.proto(Proto::Generator);
                        let proto = proto.as_object().unwrap_or(other);
                        let data = GeneratorData {
                            phase: Cell::new(Phase::Fresh),
                            is_raw: Cell::new(false),
                            saved: RefCell::new(None),
                        };
                        let shape = self.root_shape(Some(proto));
                        let generator = Object::with(self, Kind::Object, shape, data);
                        save!();
                        let (is_entry, to) = unsafe {
                            (*frame).generator = Some(generator);
                            ((*frame).is_entry, (*frame).to)
                        };
                        let data = unsafe { generator.data_unchecked::<GeneratorData>() };
                        self.suspend(data, Phase::Fresh, false);
                        if is_entry {
                            return Ok(generator.into());
                        }
                        unsafe {
                            let base = (*stack.frame()).base;
                            stack
                                .register(base + usize::from(to))
                                .write(generator.into());
                        }
                        continue 'frame;
                    }
                    Code::Yield | Code::YieldRaw => {
                        save!();
                        let value = r!(op.b);
                        let generator = unsafe { (*frame).generator };
                        let data = generator
                            .as_ref()
                            .and_then(|generator| generator.data::<GeneratorData>());
                        let Some(data) = data else {
                            unsupported!("An async generator")
                        };
                        let is_raw = op.code == Code::YieldRaw && op.x != 0;
                        self.suspend(data, Phase::Paused, is_raw);
                        return Ok(value);
                    }
                    Code::Throw => tri!(Err(self.throw(r!(op.a)))),
                    Code::HasBinding => {
                        let key = key!(op.c);
                        let has = tri!(self.has_binding(r!(op.b), key));
                        set!(op.a, has.into());
                    }
                    Code::GetBinding => {
                        let key = key!(op.c);
                        let object = tri!(self.to_object(r!(op.b)));
                        if op.x != 0 && !self.has_property(object, key) {
                            let message = format!("{} is not defined", key.display());
                            tri!(Err(self.fail(ErrorKind::Reference, &message)))
                        }
                        let value = tri!(self.get(object, key));
                        set!(op.a, value);
                    }
                    Code::SetBinding => {
                        let key = key!(op.c);
                        let object = tri!(self.to_object(r!(op.b)));
                        if op.x != 0 && !self.has_property(object, key) {
                            let message = format!("{} is not defined", key.display());
                            tri!(Err(self.fail(ErrorKind::Reference, &message)))
                        }
                        tri!(self.set_value(object.into(), key, r!(op.a), op.x != 0));
                    }
                    Code::NewPrivateName => {
                        let text = constant!(op.get_wide()).as_string();
                        let name = Symbol::new(&self.heap, text, SymbolUse::Private);
                        set!(op.a, name.into());
                    }
                    Code::Await => unsupported!("await"),
                    Code::Import => unsupported!("import()"),
                    Code::ImportMeta | Code::LoadImport => unsupported!("A module"),
                    Code::AddResource | Code::Dispose => unsupported!("using"),
                    Code::Debugger | Code::Extra => {}
                }
            }
        }
    }

    /// Runs a script in the current realm and returns the value of its last
    /// statement.
    ///
    /// # Errors
    ///
    /// Fails when the script is not valid or throws.
    pub fn run_script(&self, source: &[u8], name: &str) -> Result {
        let realm = self.realm();
        let script = Rc::new(Script {
            source: source.to_vec(),
            name: name.to_owned(),
            first_line: 1,
            lines: OnceCell::new(),
            id: self.next_script.replace(self.next_script.get() + 1),
        });
        let arena = Arena::default();
        let options = Options {
            stack_limit: self.stack_limit,
            ..Options::default()
        };
        let (program, names) = parse(&script.source, &arena, options)
            .map_err(|error| self.fail(ErrorKind::Syntax, &error.message))?;
        let texts = names.into_texts();
        let top = compile_program(
            self,
            &program,
            &texts,
            script.clone(),
            realm,
            Goal::Script,
            None,
            Surroundings::default(),
        )
        .map_err(|(message, _)| self.fail(ErrorKind::Syntax, &message))?;
        let function = self.new_function(top.template, None);
        self.declare_globals(&top.globals)?;
        self.interpret(function, realm.global.into(), &[], Value::UNDEFINED)
    }

    /// Declares the global variables of a script.
    fn declare_globals(&self, globals: &crate::compiler::Globals) -> Result<()> {
        let realm = self.realm();
        let global = realm.global;
        let clash = |key: Key| {
            let message = format!("Identifier '{}' has already been declared", key.display());
            self.fail(ErrorKind::Syntax, &message)
        };
        let is_lexical = |key: &Key| realm.lexicals.borrow().contains_key(key);
        for (key, _) in &globals.lexicals {
            let own = self.own_property(global, *key);
            if is_lexical(key) || own.is_some_and(|own| !own.attributes.is_configurable()) {
                return Err(clash(*key));
            }
        }
        let vars = globals.functions.iter().chain(&globals.vars);
        if let Some(key) = vars.clone().find(|key| is_lexical(key)) {
            return Err(clash(*key));
        }
        let fixed = Attributes::ALL.without(Attributes::CONFIGURABLE);
        let hoisted = globals.hoisted.iter().filter(|key| !is_lexical(key));
        for key in vars.chain(hoisted) {
            if self.own_property(global, *key).is_none() {
                self.put(global, *key, Value::UNDEFINED, fixed);
            }
        }
        for (key, is_constant) in &globals.lexicals {
            let lexical = super::Lexical {
                value: Value::EMPTY,
                is_constant: *is_constant,
            };
            realm.lexicals.borrow_mut().insert(*key, lexical);
            self.epoch.set(self.epoch.get().wrapping_add(1));
        }
        Ok(())
    }
}
