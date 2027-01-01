//! Turning syntax trees into instructions.

mod class;
mod expression;
mod function;
mod pattern;
mod statement;

use crate::code::{
    Binding, Cache, Code, Compiled, Handler, Op, ScopeInfo, ScopeUse, Script, Surroundings,
    Template, TemplateParts,
};
use crate::string::Str;
use crate::symbol::Key;
use crate::syntax::ast::{Program, Scope, Variable, VariableKind};
use crate::syntax::names::{Name, known};
use crate::value::Value;
use crate::vm::{Realm, Vm};
use dom::FastMap;
use function::surroundings;
use gc::{Gc, Marker, Trace};
use std::cell::Cell;
use std::rc::Rc;

/// Stands for no register. For environments it means the one the function was
/// made in.
pub const NONE: u16 = u16::MAX;

/// A number of a register.
type Reg = u16;

/// Why a function cannot be compiled.
#[derive(Debug)]
pub enum Failure {
    /// A jump is too long for the short form of an instruction.
    Far,
    /// The source is not valid after all.
    Syntax(String, u32),
}

/// The result of compiling something.
type Result<T = ()> = std::result::Result<T, Failure>;

/// Global names a script declares.
#[derive(Default)]
pub struct Globals {
    /// Functions.
    pub functions: Vec<Key>,
    /// Names of `var`, without those of functions.
    pub vars: Vec<Key>,
    /// Functions in blocks that become a `var` if nothing is in the way.
    pub hoisted: Vec<Key>,
    /// `let`, `const` and classes, with whether they are constant.
    pub lexicals: Vec<(Key, bool)>,
}

unsafe impl Trace for Globals {
    fn trace(&self, marker: &mut Marker) {
        self.functions.trace(marker);
        self.vars.trace(marker);
        self.hoisted.trace(marker);
        for (key, _) in &self.lexicals {
            key.trace(marker);
        }
    }
}

/// What is compiled as the top of a source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Goal {
    /// A script, whose variables are global.
    Script,
    /// A module.
    Module,
    /// The source given to a direct or indirect call of `eval`.
    Eval,
}

/// What all functions compiled together share.
struct Unit<'v, 'a> {
    /// The engine.
    vm: &'v Vm,
    /// The texts of names.
    texts: &'v [&'a [u8]],
    /// The keys of names, made when needed.
    keys: Vec<Cell<Option<Key>>>,
    /// The source.
    script: Rc<Script>,
    /// Where global variables are.
    realm: Gc<Realm>,
    /// Whether jumps have only long forms.
    long_jumps: bool,
}

impl Unit<'_, '_> {
    /// Returns the key of a name.
    fn key(&self, name: Name) -> Key {
        let cell = &self.keys[name.0 as usize];
        if let Some(key) = cell.get() {
            return key;
        }
        let string = self.string(name);
        let key = self.vm.atoms.key(&self.vm.heap, string);
        cell.set(Some(key));
        key
    }

    /// Returns a string with the text of a name.
    fn string(&self, name: Name) -> crate::string::JsStr {
        Str::from_wtf8(&self.vm.heap, self.texts[name.0 as usize])
    }

    /// Returns the text of a name for messages.
    fn display(&self, name: Name) -> String {
        String::from_utf8_lossy(self.texts[name.0 as usize]).into_owned()
    }
}

/// Where the value of a variable is kept.
#[derive(Clone, Copy, Debug)]
enum Location {
    /// In a register.
    Register(Reg),
    /// In a slot of the scope's environment.
    Slot(u16),
}

/// A variable of an open scope.
#[derive(Clone, Copy, Debug)]
struct Local {
    /// The name.
    name: Name,
    /// How it came to be.
    kind: VariableKind,
    /// Where its value is.
    location: Location,
    /// Whether its declaration was compiled.
    is_declared: bool,
}

/// An open scope.
struct Open {
    /// The variables.
    locals: Vec<Local>,
    /// The register of its environment.
    env: Option<Reg>,
    /// What functions inside know of it.
    info: Option<Gc<ScopeInfo>>,
    /// What it means for names.
    usage: ScopeUse,
    /// Whether code may jump past declarations, as in `switch`.
    is_switch: bool,
    /// The first register that is free again after it.
    registers: Reg,
}

/// Where a variable was found.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// In a register.
    Register(Reg),
    /// In a slot of the environment `depth` levels around that of a register.
    Slot {
        /// The register of the environment.
        env: Reg,
        /// Number of levels.
        depth: u32,
        /// The slot.
        slot: u16,
    },
    /// Among the global variables, if anywhere.
    Global,
}

/// What must be checked when a variable is used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Check {
    /// Nothing.
    Nothing,
    /// Whether its declaration ran.
    Maybe,
    /// It is certain that its declaration did not run.
    Never,
}

/// A variable a name stands for.
#[derive(Clone, Debug)]
struct Found {
    /// Objects that may have the variable instead, inner ones first.
    objects: Vec<Place>,
    /// Where the variable is.
    place: Place,
    /// How it came to be.
    kind: VariableKind,
    /// What must be checked.
    check: Check,
}

/// A list of jumps whose target is not known yet.
#[derive(Default, Debug)]
struct Label(Vec<usize>);

/// Something that jumps out of a statement must take into account.
struct Target {
    /// What it is.
    kind: TargetKind,
    /// Labels in front of the statement.
    labels: Vec<Name>,
    /// Jumps to its end.
    breaks: Label,
    /// Jumps to the next round.
    continues: Label,
    /// Finished ranges of instructions whose errors it handles.
    ranges: Vec<(u32, u32)>,
    /// Where the current range starts.
    range_start: u32,
}

/// The kinds of [`Target`].
enum TargetKind {
    /// A loop.
    Loop,
    /// `switch`.
    Switch,
    /// Any other statement with a label.
    Labeled,
    /// A `try` block whose errors are handled.
    Catch,
    /// A `try` or `catch` block with a `finally`.
    Finally {
        /// The register for why the `finally` runs; the next one is for the
        /// value.
        state: Reg,
        /// Jumps to the `finally`.
        entries: Label,
        /// Where to go on after it for each reason from 2 on.
        exits: Vec<Exit>,
    },
    /// A loop over an iterator, which must be closed.
    Iterator {
        /// The register of the iterator.
        iterator: Reg,
        /// Whether closing it is waited for.
        is_async: bool,
    },
    /// A destructured iterator, which must be closed if a register is false.
    Pattern {
        /// The register of the iterator.
        iterator: Reg,
        /// The register for whether it is finished.
        done: Reg,
    },
}

/// A way out of a statement.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Exit {
    /// `break` out of the target with this number.
    Break(usize),
    /// `continue` of the target with this number.
    Continue(usize),
    /// `return`.
    Return,
}

/// The name a function gets if it has none of its own.
#[derive(Clone, Copy)]
enum Naming {
    /// No name.
    Nothing,
    /// A name from the source.
    Key(Key),
    /// The key of a property in a register.
    Register(Reg),
}

/// Compiles one function.
struct Compiler<'u, 'v, 'a> {
    /// What it shares with others.
    unit: &'u Unit<'v, 'a>,
    /// The instructions.
    ops: Vec<Op>,
    /// The constants.
    constants: Vec<Value>,
    /// Numbers of constants by their bits.
    constant_numbers: FastMap<u64, u32>,
    /// The caches.
    caches: Vec<Cache>,
    /// The handlers.
    handlers: Vec<Handler>,
    /// Functions inside.
    templates: Vec<Gc<Template>>,
    /// Scopes with calls of `eval`.
    eval_scopes: Vec<Option<Gc<ScopeInfo>>>,
    /// What the sources given to those calls may use.
    eval_surroundings: Vec<Surroundings>,
    /// Ranges of instructions whose handler comes next.
    pending_handlers: Vec<(u32, u32, Reg)>,
    /// The register for the resources the current statements declare.
    resources: Option<Reg>,
    /// Number of parameters.
    params: Reg,
    /// Tagged templates.
    parts: Vec<TemplateParts>,
    /// Instructions with their offset in the source.
    positions: Vec<(u32, u32)>,
    /// The current offset in the source.
    at: u32,
    /// The next free register.
    next: Reg,
    /// Number of registers used at most.
    most: Reg,
    /// Number of registers that must start as `undefined`.
    locals: Reg,
    /// The open scopes.
    scopes: Vec<Open>,
    /// The scopes around the function.
    outer: Option<Gc<ScopeInfo>>,
    /// Statements around this place that jumps out must consider.
    targets: Vec<Target>,
    /// Labels directly in front of the next statement.
    labels: Vec<Name>,
    /// Jumps out of optional chains, inner ones last.
    chains: Vec<Label>,
    /// The register for the value of the last statement, if it is needed.
    completion: Option<Reg>,
    /// Whether the code is in strict mode.
    strict: bool,
    /// Whether the function is async.
    is_async: bool,
    /// Whether the function is a generator.
    is_generator: bool,
    /// Whether the function is the constructor of a class that extends
    /// another.
    is_derived: bool,
    /// Whether variables of the outermost scope are global.
    is_script: bool,
    /// What functions inside may use.
    surroundings: Surroundings,
    /// Functions in blocks that also set a `var`, by offset.
    hoisted: &'a [u32],
}

/// The result of compiling the top of a source.
pub struct Top {
    /// The function to run.
    pub template: Gc<Template>,
    /// Global names it declares.
    pub globals: Gc<Globals>,
    /// The scope of a module.
    pub scope: Option<Gc<ScopeInfo>>,
}

/// Compiles the top of a source. `scope` is what a direct call of `eval` can
/// use.
///
/// # Errors
///
/// Fails when variables declared by `eval` clash with others.
#[allow(clippy::too_many_arguments)]
pub fn compile_program<'a>(
    vm: &Vm,
    program: &Program<'a>,
    names: &[&'a [u8]],
    script: Rc<Script>,
    realm: Gc<Realm>,
    goal: Goal,
    scope: Option<Gc<ScopeInfo>>,
    surroundings: Surroundings,
) -> std::result::Result<Top, (String, u32)> {
    vm.heap.pause(|| {
        for long_jumps in [false, true] {
            let unit = Unit {
                vm,
                texts: names,
                keys: vec![Cell::new(None); names.len()],
                script: script.clone(),
                realm,
                long_jumps,
            };
            match function::compile_top(&unit, program, goal, scope, surroundings) {
                Ok(top) => return Ok(top),
                Err(Failure::Far) => {}
                Err(Failure::Syntax(message, at)) => return Err((message, at)),
            }
        }
        Err(("Script is too large".to_owned(), 0))
    })
}

/// Compiles a function that was not compiled with what is around it.
///
/// # Errors
///
/// Fails when the function is too large.
pub fn compile_template(
    vm: &Vm,
    template: Gc<Template>,
) -> std::result::Result<Gc<Compiled>, (String, u32)> {
    function::compile_lazy(vm, template)
}

impl<'u, 'v, 'a> Compiler<'u, 'v, 'a> {
    /// Adds an instruction and returns its number.
    fn emit(&mut self, code: Code, x: u8, a: Reg, b: u16, c: u16) -> usize {
        self.push(Op { code, x, a, b, c })
    }

    /// Adds an instruction with a wide operand and returns its number.
    fn emit_wide(&mut self, code: Code, x: u8, a: Reg, wide: i32) -> usize {
        self.push(Op::wide(code, x, a, wide))
    }

    /// Adds an instruction and returns its number.
    fn push(&mut self, op: Op) -> usize {
        let number = self.ops.len();
        if self.positions.last().is_none_or(|(_, at)| *at != self.at) {
            self.positions.push((number as u32, self.at));
        }
        self.ops.push(op);
        number
    }

    /// Returns the number of the next instruction.
    fn here(&self) -> u32 {
        self.ops.len() as u32
    }

    /// Adds a long jump and returns it to be completed.
    fn jump(&mut self, code: Code, a: Reg) -> usize {
        self.emit_wide(code, 0, a, 0)
    }

    /// Adds a jump to an earlier instruction.
    fn jump_back(&mut self, target: u32) {
        let distance = target as i32 - self.here() as i32 - 1;
        self.emit_wide(Code::Loop, 0, 0, distance);
    }

    /// Lets a jump end at the next instruction.
    fn land(&mut self, jump: usize) -> Result {
        let distance = self.ops.len() as i32 - jump as i32 - 1;
        self.aim(jump, distance)
    }

    /// Sets how far a jump goes.
    fn aim(&mut self, jump: usize, distance: i32) -> Result {
        let op = &mut self.ops[jump];
        let is_short = matches!(
            op.code,
            Code::JumpIfInt
                | Code::JumpLess
                | Code::JumpLessEqual
                | Code::JumpGreater
                | Code::JumpGreaterEqual
                | Code::JumpStrictEqual
                | Code::JumpEqual
        );
        if is_short {
            op.c = i16::try_from(distance).map_err(|_| Failure::Far)? as u16;
        } else {
            *op = Op::wide(op.code, op.x, op.a, distance);
        }
        Ok(())
    }

    /// Lets several jumps end at the next instruction.
    fn land_all(&mut self, label: Label) -> Result {
        label.0.into_iter().try_for_each(|jump| self.land(jump))
    }

    /// Lets several jumps end at an earlier instruction.
    fn land_at(&mut self, label: Label, target: u32) -> Result {
        label
            .0
            .into_iter()
            .try_for_each(|jump| self.aim(jump, target as i32 - jump as i32 - 1))
    }

    /// Takes a register.
    fn temp(&mut self) -> Reg {
        self.temps(1)
    }

    /// Takes neighbouring registers and returns the first.
    fn temps(&mut self, count: u16) -> Reg {
        let first = self.next;
        self.next = self.next.saturating_add(count);
        self.most = self.most.max(self.next);
        first
    }

    /// Returns the number of a constant.
    fn constant(&mut self, value: Value) -> u32 {
        let next = self.constants.len() as u32;
        let number = *self.constant_numbers.entry(value.bits()).or_insert(next);
        if number == next {
            self.constants.push(value);
        }
        number
    }

    /// Returns a constant that must fit into a short operand.
    fn short_constant(&mut self, value: Value) -> Result<u16> {
        u16::try_from(self.constant(value))
            .map_err(|_| Failure::Syntax("Function is too large".to_owned(), self.at))
    }

    /// Returns the key of a name as a value.
    fn key_value(&self, name: Name) -> Value {
        self.unit.key(name).to_value(&self.unit.vm.heap)
    }

    /// Returns the number of a constant with the key of a name.
    fn name_constant(&mut self, name: Name) -> u32 {
        let value = self.key_value(name);
        self.constant(value)
    }

    /// Makes a cache for a key.
    fn cache(&mut self, key: Key) -> u32 {
        self.caches.push(Cache::new(key));
        self.caches.len() as u32 - 1
    }

    /// Makes a cache for a key if its number still fits into a short operand.
    fn short_cache(&mut self, key: Key) -> Option<u16> {
        let number = u16::try_from(self.caches.len()).ok()?;
        self.caches.push(Cache::new(key));
        Some(number)
    }

    /// Puts a value into a register.
    fn load(&mut self, to: Reg, value: Value) {
        if let Some(int) = value.as_int() {
            self.emit_wide(Code::LoadInt, 0, to, int);
        } else if value.bits() < 256 {
            self.emit_wide(Code::LoadSmall, 0, to, value.bits() as i32);
        } else {
            let number = self.constant(value);
            self.emit_wide(Code::LoadConst, 0, to, number as i32);
        }
    }

    /// Copies a register unless it is the same.
    fn copy(&mut self, to: Reg, from: Reg) {
        if to != from {
            self.emit(Code::Move, 0, to, from, 0);
        }
    }

    /// Adds an instruction that fails with an error of a kind.
    fn throw(&mut self, kind: crate::vm::ErrorKind, message: &str) {
        let message = Str::from_text(&self.unit.vm.heap, message).into();
        let message = self.constant(message);
        self.emit_wide(Code::ThrowError, kind as u8, 0, message as i32);
    }

    /// Returns the register of the environment that is current here.
    fn env(&self) -> Reg {
        let mut scopes = self.scopes.iter().rev();
        scopes.find_map(|scope| scope.env).unwrap_or(NONE)
    }

    /// Returns the scopes a function made here sees.
    fn info(&self) -> Option<Gc<ScopeInfo>> {
        let mut scopes = self.scopes.iter().rev();
        scopes.find_map(|scope| scope.info).or(self.outer)
    }

    /// Opens a scope whose variables get a register each, or a slot if they
    /// outlive the call.
    fn open(&mut self, scope: &Scope<'a>) {
        self.open_with(scope.variables, ScopeUse::Plain, false, |variable| {
            variable.captured.then_some(NONE)
        });
    }

    /// Opens a scope. `home` gives a variable a register of its own choice or
    /// [`NONE`] for a slot. With `params_are_lexical` parameters cannot be read
    /// before they have their value.
    fn open_with(
        &mut self,
        variables: &[Variable],
        usage: ScopeUse,
        params_are_lexical: bool,
        home: impl Fn(&Variable) -> Option<Reg>,
    ) {
        let needs_slot = |variable: &Variable| home(variable) == Some(NONE);
        let is_lexical = |kind: VariableKind| {
            kind.is_lexical() || (params_are_lexical && kind == VariableKind::Param)
        };
        let registers = self.next;
        let slots = variables
            .iter()
            .filter(|variable| needs_slot(variable))
            .count();
        let env = (slots > 0 || usage == ScopeUse::Module).then(|| self.temp());
        let mut bindings = Vec::with_capacity(slots);
        let mut locals = Vec::with_capacity(variables.len());
        for variable in variables {
            let location = if needs_slot(variable) {
                let slot = bindings.len() as u16;
                let mut kind = variable.kind;
                if is_lexical(kind) && !kind.is_constant()
                    || (variable.name == known::THIS && self.is_derived)
                {
                    kind = VariableKind::Let;
                }
                bindings.push(Binding {
                    name: self.unit.key(variable.name),
                    kind,
                    slot,
                });
                Location::Slot(slot)
            } else {
                Location::Register(home(variable).unwrap_or_else(|| self.temp()))
            };
            locals.push(Local {
                name: variable.name,
                kind: variable.kind,
                location,
                is_declared: !is_lexical(variable.kind),
            });
        }
        let mut info = None;
        if let Some(env) = env {
            let has_lexical = locals
                .iter()
                .any(|local| matches!(local.location, Location::Slot(_)) && is_lexical(local.kind));
            let parent = self.env();
            self.emit(Code::NewEnv, has_lexical.into(), env, parent, slots as u16);
            if has_lexical {
                for local in &locals {
                    if let (Location::Slot(slot), VariableKind::Var | VariableKind::Hoisted) =
                        (local.location, local.kind)
                    {
                        let value = self.temp();
                        self.load(value, Value::UNDEFINED);
                        self.emit(Code::StoreEnv, 0, value, env, slot);
                    }
                }
            }
            info = Some(self.unit.vm.heap.alloc(ScopeInfo {
                parent: self.info(),
                bindings,
                usage,
            }));
        }
        self.scopes.push(Open {
            locals,
            env,
            info,
            usage,
            is_switch: false,
            registers,
        });
    }

    /// Opens a scope whose environment holds only the object in a register, or
    /// `undefined` without one.
    fn open_object(&mut self, object: Option<Reg>, usage: ScopeUse) {
        let registers = self.next;
        let parent = (self.env(), self.info());
        let env = self.temp();
        self.emit(Code::NewEnv, 0, env, parent.0, 1);
        if let Some(object) = object {
            self.emit(Code::StoreEnv, 0, object, env, 0);
        }
        let info = self.unit.vm.heap.alloc(ScopeInfo {
            parent: parent.1,
            bindings: Vec::new(),
            usage,
        });
        self.scopes.push(Open {
            locals: Vec::new(),
            env: Some(env),
            info: Some(info),
            usage,
            is_switch: false,
            registers,
        });
    }

    /// Closes the innermost scope and frees its registers.
    fn close(&mut self) {
        if let Some(scope) = self.scopes.pop() {
            self.next = scope.registers;
        }
    }

    /// Finds the variable a name stands for.
    fn resolve(&self, name: Name) -> Found {
        self.resolve_from(name, self.scopes.len(), false)
    }

    /// Finds the variable a name stands for in the first `count` scopes or
    /// around the function. With `skips_with` those of `with` do not count.
    fn resolve_from(&self, name: Name, count: usize, skips_with: bool) -> Found {
        let mut objects = Vec::new();
        let is_plain = name.0 < known::THIS.0
            || name.0 > known::FUNCTION.0
                && !matches!(self.unit.texts[name.0 as usize].first(), Some(b'#' | b'%'));
        let counts = |usage: ScopeUse| is_plain && !(skips_with && usage == ScopeUse::With);
        for scope in self.scopes[..count].iter().rev() {
            if matches!(scope.usage, ScopeUse::With | ScopeUse::Vars) {
                if counts(scope.usage) {
                    objects.push(Place::Slot {
                        env: scope.env.unwrap_or(NONE),
                        depth: 0,
                        slot: 0,
                    });
                }
                continue;
            }
            let local = scope.locals.iter().rev().find(|local| local.name == name);
            if let Some(local) = local {
                let place = match local.location {
                    Location::Register(register) => Place::Register(register),
                    Location::Slot(slot) => Place::Slot {
                        env: scope.env.unwrap_or(NONE),
                        depth: 0,
                        slot,
                    },
                };
                let check = if name == known::THIS && self.is_derived {
                    Check::Maybe
                } else if local.is_declared {
                    Check::Nothing
                } else if scope.is_switch {
                    Check::Maybe
                } else {
                    Check::Never
                };
                return Found {
                    objects,
                    place,
                    kind: local.kind,
                    check,
                };
            }
        }
        let mut depth = 0;
        let mut next = self.outer;
        let key = self.unit.key(name);
        while let Some(info) = next {
            if matches!(info.usage, ScopeUse::With | ScopeUse::Vars) {
                if counts(info.usage) {
                    objects.push(Place::Slot {
                        env: NONE,
                        depth,
                        slot: 0,
                    });
                }
            } else if let Some(binding) = info.bindings.iter().find(|binding| binding.name == key) {
                return Found {
                    objects,
                    place: Place::Slot {
                        env: NONE,
                        depth,
                        slot: binding.slot,
                    },
                    kind: binding.kind,
                    check: if binding.kind.is_lexical() {
                        Check::Maybe
                    } else {
                        Check::Nothing
                    },
                };
            }
            depth += 1;
            next = info.parent;
        }
        Found {
            objects,
            place: Place::Global,
            kind: VariableKind::Var,
            check: Check::Nothing,
        }
    }

    /// Returns a register with an environment and a number of levels that fits
    /// into an instruction.
    fn reach(&mut self, env: Reg, depth: u32) -> (Reg, u8) {
        if let Ok(depth) = u8::try_from(depth) {
            return (env, depth);
        }
        let to = self.temp();
        self.emit(Code::OuterEnv, 0, to, env, depth as u16);
        (to, 0)
    }

    /// Reads a slot.
    fn load_slot(&mut self, to: Reg, env: Reg, depth: u32, slot: u16) {
        let free = self.next;
        let (env, depth) = self.reach(env, depth);
        self.emit(Code::LoadEnv, depth, to, env, slot);
        self.next = free;
    }

    /// Adds the checks a variable needs, whose value is in a register.
    fn check(&mut self, name: Name, check: Check, value: Reg) {
        match check {
            Check::Nothing => {}
            Check::Never => {
                let text = self.unit.display(name);
                let message = format!("Cannot access '{text}' before initialization");
                self.throw(crate::vm::ErrorKind::Reference, &message);
            }
            Check::Maybe if name == known::THIS => {
                self.emit(Code::CheckThis, 0, value, 0, 0);
            }
            Check::Maybe => {
                let number = self.name_constant(name);
                self.emit_wide(Code::CheckDeclared, 0, value, number as i32);
            }
        }
    }

    /// Reads a variable at a known place into a register.
    fn read_place(&mut self, name: Name, found: &Found, to: Reg, is_typeof: bool) -> Result {
        match found.place {
            Place::Register(register) => {
                self.check(name, found.check, register);
                self.copy(to, register);
            }
            Place::Slot { env, depth, slot } => {
                self.load_slot(to, env, depth, slot);
                if found.kind == VariableKind::Import {
                    self.emit(Code::LoadImport, 0, to, to, 0);
                    self.check(name, Check::Maybe, to);
                } else {
                    self.check(name, found.check, to);
                }
            }
            Place::Global => {
                let key = self.unit.key(name);
                let cache = self.cache(key);
                self.emit_wide(Code::GetGlobal, is_typeof.into(), to, cache as i32);
            }
        }
        Ok(())
    }

    /// Looks for a variable in the objects of `with` around this place. Runs
    /// `found` with a register holding the object that has it; the others are
    /// left to what follows, where the returned label must not land.
    fn each_object(
        &mut self,
        name: Name,
        objects: &[Place],
        mut found: impl FnMut(&mut Self, Reg, u16) -> Result,
    ) -> Result<Label> {
        let mut done = Label::default();
        for object in objects {
            let Place::Slot { env, depth, slot } = *object else {
                continue;
            };
            let free = self.next;
            let register = self.temp();
            let has = self.temp();
            self.load_slot(register, env, depth, slot);
            let key = self.key_value(name);
            let key = self.short_constant(key)?;
            self.emit(Code::HasBinding, 0, has, register, key);
            let skip = self.jump(Code::JumpIfNot, has);
            found(self, register, key)?;
            done.0.push(self.jump(Code::Jump, 0));
            self.land(skip)?;
            self.next = free;
        }
        Ok(done)
    }

    /// Reads a variable into a register.
    fn read(&mut self, name: Name, to: Reg, is_typeof: bool) -> Result {
        let found = self.resolve(name);
        let strict = self.strict;
        let done = self.each_object(name, &found.objects, |this, object, key| {
            this.emit(Code::GetBinding, strict.into(), to, object, key);
            Ok(())
        })?;
        self.read_place(name, &found, to, is_typeof)?;
        self.land_all(done)
    }

    /// Writes a register to a variable at a known place. `declares` is for the
    /// first value.
    fn write_place(&mut self, name: Name, found: &Found, from: Reg, declares: bool) -> Result {
        if !declares {
            if found.check != Check::Nothing {
                let free = self.next;
                let old = self.temp();
                match found.place {
                    Place::Register(register) => self.copy(old, register),
                    Place::Slot { env, depth, slot } => self.load_slot(old, env, depth, slot),
                    Place::Global => {}
                }
                self.check(name, found.check, old);
                self.next = free;
            }
            if found.kind.is_constant() || (found.kind == VariableKind::FunctionName && self.strict)
            {
                let number = self.name_constant(name);
                self.emit_wide(Code::ThrowConst, 0, 0, number as i32);
                return Ok(());
            }
            if found.kind == VariableKind::FunctionName {
                return Ok(());
            }
        }
        match found.place {
            Place::Register(register) => self.copy(register, from),
            Place::Slot { env, depth, slot } => {
                let free = self.next;
                let (env, depth) = self.reach(env, depth);
                self.emit(Code::StoreEnv, depth, from, env, slot);
                self.next = free;
            }
            Place::Global => {
                if declares && found.kind.is_lexical() {
                    let number = self.name_constant(name);
                    self.emit_wide(Code::InitGlobal, 0, from, number as i32);
                } else {
                    let key = self.unit.key(name);
                    let cache = self.cache(key);
                    self.emit_wide(Code::SetGlobal, self.strict.into(), from, cache as i32);
                }
            }
        }
        Ok(())
    }

    /// Assigns a register to a variable.
    fn write(&mut self, name: Name, from: Reg) -> Result {
        let found = self.resolve(name);
        let strict = self.strict;
        let done = self.each_object(name, &found.objects, |this, object, key| {
            this.emit(Code::SetBinding, strict.into(), from, object, key);
            Ok(())
        })?;
        self.write_place(name, &found, from, false)?;
        self.land_all(done)
    }

    /// Gives a declared variable its first value.
    fn initialize(&mut self, name: Name, from: Reg) -> Result {
        let mut found = self.resolve(name);
        found.objects.clear();
        if matches!(found.place, Place::Global) {
            found.kind = VariableKind::Let;
        }
        self.write_place(name, &found, from, true)?;
        self.declare(name);
        Ok(())
    }

    /// Notes that the declaration of a variable was compiled.
    fn declare(&mut self, name: Name) {
        for scope in self.scopes.iter_mut().rev() {
            let is_switch = scope.is_switch;
            if let Some(local) = scope
                .locals
                .iter_mut()
                .rev()
                .find(|local| local.name == name)
            {
                local.is_declared = !is_switch;
                return;
            }
        }
    }

    /// Returns the register of a variable that can be used as it is.
    fn direct(&self, name: Name) -> Option<Reg> {
        let found = self.resolve(name);
        match found.place {
            Place::Register(register)
                if found.objects.is_empty() && found.check == Check::Nothing =>
            {
                Some(register)
            }
            _ => None,
        }
    }

    /// Fails because the source is not valid.
    fn fail<T>(&self, message: impl Into<String>) -> Result<T> {
        Err(Failure::Syntax(message.into(), self.at))
    }
}
