//! Compiling functions: parameters, variables and what runs before the body.

use super::{
    Compiler, Exit, Failure, Found, Globals, Goal, NONE, Naming, Place, Reg, Result, Top, Unit,
};
use crate::code::{Code, Compiled, ScopeInfo, ScopeUse, Surroundings, Template};
use crate::symbol::Key;
use crate::syntax::arena::Arena;
use crate::syntax::ast::{
    Field, FieldKey, Function, FunctionKind, Pattern, Program, Scope, StmtKind, Variable,
    VariableKind,
};
use crate::syntax::names::{Name, known};
use crate::syntax::parser::{Again, Options, parse_again};
use crate::value::Value;
use crate::vm::Vm;
use dom::FastMap;
use gc::Gc;
use std::cell::Cell;

/// Returns what functions of a kind may use, given what is allowed around them.
pub(super) fn surroundings(kind: FunctionKind, around: Surroundings) -> Surroundings {
    if kind == FunctionKind::Arrow {
        return around;
    }
    Surroundings {
        new_target: true,
        super_property: kind != FunctionKind::Normal,
        super_call: kind == FunctionKind::DerivedConstructor,
        no_arguments: matches!(kind, FunctionKind::Fields | FunctionKind::StaticBlock),
        is_module: around.is_module,
    }
}

/// Makes a compiler for a function.
fn new<'u, 'v, 'a>(
    unit: &'u Unit<'v, 'a>,
    function: &Function<'a>,
    outer: Option<Gc<ScopeInfo>>,
    surroundings: Surroundings,
) -> Compiler<'u, 'v, 'a> {
    let params = function.params.len() as Reg;
    Compiler {
        unit,
        ops: Vec::new(),
        constants: Vec::new(),
        constant_numbers: FastMap::default(),
        caches: Vec::new(),
        handlers: Vec::new(),
        templates: Vec::new(),
        eval_scopes: Vec::new(),
        eval_surroundings: Vec::new(),
        pending_handlers: Vec::new(),
        resources: None,
        params,
        parts: Vec::new(),
        positions: Vec::new(),
        at: function.start,
        next: 1 + params,
        most: 1 + params,
        locals: 1 + params,
        scopes: Vec::new(),
        outer,
        targets: Vec::new(),
        labels: Vec::new(),
        chains: Vec::new(),
        completion: None,
        strict: function.strict,
        is_async: function.is_async,
        is_generator: function.is_generator,
        is_derived: function.kind == FunctionKind::DerivedConstructor,
        is_script: false,
        surroundings,
        hoisted: function.hoisted,
    }
}

/// Makes the template of a function.
fn new_template(
    unit: &Unit,
    function: &Function,
    name: Key,
    scope: Option<Gc<ScopeInfo>>,
    around: Surroundings,
) -> Gc<Template> {
    unit.vm.heap.alloc(Template {
        code: Cell::new(None),
        name,
        kind: function.kind,
        is_async: function.is_async,
        is_generator: function.is_generator,
        strict: function.strict,
        is_named_expression: false,
        is_default_constructor: false,
        length: function.length,
        script: unit.script.clone(),
        start: function.start,
        end: function.end,
        read_from: function.read_from,
        scope,
        surroundings: surroundings(function.kind, around),
        realm: unit.realm,
        instance_slots: Cell::new(4),
    })
}

/// Compiles the top of a source.
pub(super) fn compile_top<'a>(
    unit: &Unit<'_, 'a>,
    program: &Program<'a>,
    goal: Goal,
    scope: Option<Gc<ScopeInfo>>,
    around: Surroundings,
) -> Result<Top> {
    let main = program.main;
    let name = unit.key(known::EMPTY);
    let template = new_template(unit, main, name, scope, around);
    let mut compiler = new(unit, main, scope, around);
    compiler.is_script = goal != Goal::Module && !(goal == Goal::Eval && main.strict);
    let mut globals = Globals::default();
    let info = compiler.top(main, goal, scope.is_some(), &mut globals)?;
    let code = compiler.finish(template)?;
    template.code.set(Some(code));
    Ok(Top {
        template,
        globals: unit.vm.heap.alloc(globals),
        scope: info,
    })
}

/// Reads and compiles a function that is called for the first time.
pub(super) fn compile_lazy(
    vm: &Vm,
    template: Gc<Template>,
) -> std::result::Result<Gc<Compiled>, (String, u32)> {
    let script = template.script.clone();
    let arena = Arena::default();
    let around = template.surroundings;
    let options = Options {
        is_module: around.is_module,
        strict: template.strict,
        in_function: around.new_target,
        in_method: around.super_property,
        in_derived: around.super_call,
        in_field: around.no_arguments,
        stack_limit: vm.stack_limit,
        ..Options::default()
    };
    let own_name = template.name.display();
    let again = Again {
        kind: template.kind,
        is_async: template.is_async,
        is_generator: template.is_generator,
        own_name: template.is_named_expression.then_some(own_name.as_bytes()),
        read_from: template.read_from,
    };
    let (function, names) = parse_again(&script.source, &arena, options, again)
        .map_err(|error| (error.message, error.at))?;
    let texts = names.into_texts();
    vm.heap.pause(|| {
        for long_jumps in [false, true] {
            let unit = Unit {
                vm,
                texts: &texts,
                keys: vec![Cell::new(None); texts.len()],
                script: script.clone(),
                realm: template.realm,
                long_jumps,
            };
            match compile_function(&unit, template, function) {
                Ok(code) => return Ok(code),
                Err(Failure::Far) => {}
                Err(Failure::Syntax(message, at)) => return Err((message, at)),
            }
        }
        Err(("Function is too large".to_owned(), template.start))
    })
}

/// Compiles a function whose template exists.
fn compile_function<'a>(
    unit: &Unit<'_, 'a>,
    template: Gc<Template>,
    function: &Function<'a>,
) -> Result<Gc<Compiled>> {
    let mut compiler = new(unit, function, template.scope, template.surroundings);
    compiler.prologue(function)?;
    if function.kind == FunctionKind::Fields {
        compiler.fields(function.fields)?;
    }
    compiler.statements(function.body)?;
    compiler.at = function.end.saturating_sub(1);
    compiler.return_undefined()?;
    let code = compiler.finish(template)?;
    template.code.set(Some(code));
    Ok(code)
}

impl<'u, 'v, 'a> Compiler<'u, 'v, 'a> {
    /// Puts the compiled function together.
    fn finish(mut self, template: Gc<Template>) -> Result<Gc<Compiled>> {
        if self.most >= NONE - 8 {
            return self.fail("Function is too large");
        }
        self.ops.shrink_to_fit();
        let needs_arguments = self
            .ops
            .iter()
            .any(|op| matches!(op.code, Code::NewArguments | Code::RestArguments))
            || template.kind == FunctionKind::Normal
                && !template.strict
                && template.script.asks_arguments();
        let external = self.ops.len() * 8 + self.caches.len() * 48 + self.constants.len() * 8;
        self.unit.vm.heap.add_external(external);
        Ok(self.unit.vm.heap.alloc(Compiled {
            ops: self.ops,
            constants: self.constants,
            caches: self.caches,
            handlers: self.handlers,
            templates: self.templates,
            scopes: self
                .eval_scopes
                .into_iter()
                .zip(self.eval_surroundings)
                .collect(),
            parts: self.parts,
            positions: self.positions,
            registers: self.most.into(),
            locals: self.locals.into(),
            params: self.params.into(),
            needs_arguments,
            template,
        }))
    }

    /// Compiles the top of a source. Returns the scope of a module.
    fn top(
        &mut self,
        main: &'a Function<'a>,
        goal: Goal,
        has_outer: bool,
        globals: &mut Globals,
    ) -> Result<Option<Gc<ScopeInfo>>> {
        let is_global = |variable: &Variable| match variable.kind {
            VariableKind::Var | VariableKind::Hoisted | VariableKind::TopFunction => {
                goal == Goal::Script || (goal == Goal::Eval && !main.strict)
            }
            kind => goal == Goal::Script && kind.is_lexical(),
        };
        let is_direct = goal == Goal::Eval && has_outer;
        let mut kept = Vec::new();
        for variable in main.scope.variables {
            let key = self.unit.key(variable.name);
            if is_global(variable) {
                if is_direct && !variable.kind.is_lexical() {
                    self.declare_outside(variable, globals)?;
                    continue;
                }
                match variable.kind {
                    VariableKind::Var => globals.vars.push(key),
                    VariableKind::Hoisted => globals.hoisted.push(key),
                    VariableKind::TopFunction => globals.functions.push(key),
                    kind => globals.lexicals.push((key, kind.is_constant())),
                }
            } else if !(is_direct && variable.name == known::THIS) {
                kept.push(*variable);
            }
        }
        let usage = match goal {
            Goal::Module => ScopeUse::Module,
            Goal::Eval if main.strict => ScopeUse::Function,
            _ => ScopeUse::Plain,
        };
        let is_module = goal == Goal::Module;
        self.open_with(&kept, usage, false, |variable| {
            if variable.captured || is_module {
                Some(NONE)
            } else if variable.name == known::THIS {
                Some(0)
            } else {
                None
            }
        });
        let info = self.scopes.last().and_then(|scope| scope.info);
        self.locals = self.next;
        if kept.iter().any(|variable| variable.name == known::THIS) {
            self.initialize_implicit(known::THIS, 0)?;
        }
        if goal != Goal::Module {
            let completion = self.temp();
            self.locals = self.next;
            self.completion = Some(completion);
        }
        for function in main.scope.functions {
            let free = self.next;
            let register = self.temp();
            self.new_function(function, register, None)?;
            let Some(name) = function.name else { continue };
            if goal == Goal::Script {
                self.init_global(name, register, 1);
            } else if goal == Goal::Eval && !main.strict {
                let found = self.resolve(name);
                if found.objects.is_empty() && matches!(found.place, Place::Global) {
                    self.init_global(name, register, 2);
                } else {
                    self.write(name, register)?;
                }
            } else {
                self.initialize(name, register)?;
            }
            self.next = free;
        }
        if is_module {
            let env = self.env();
            self.emit(Code::Start, 0, env, 0, 0);
        }
        self.is_script = goal == Goal::Script;
        self.statements(main.body)?;
        match self.completion {
            Some(register) => {
                self.emit(Code::Return, 0, register, 0, 0);
            }
            None => self.return_undefined()?,
        }
        Ok(info)
    }

    /// Defines a global function: 1 for a script, 2 for `eval` and 3 for a
    /// function in a block that also sets a `var`.
    pub(super) fn init_global(&mut self, name: Name, from: Reg, how: u8) {
        let number = self.name_constant(name);
        self.emit_wide(Code::InitGlobal, how, from, number as i32);
    }

    /// Declares a variable of `eval` in the function around it, or as a global
    /// one.
    fn declare_outside(&mut self, variable: &Variable, globals: &mut Globals) -> Result {
        let key = self.unit.key(variable.name);
        let is_optional = variable.kind == VariableKind::Hoisted;
        let mut depth = 0;
        let mut next = self.outer;
        while let Some(info) = next {
            if info.usage == ScopeUse::Vars {
                let number = self.name_constant(variable.name);
                self.emit_wide(Code::DeclareVar, depth, 0, number as i32);
                return Ok(());
            }
            let known = info.bindings.iter().find(|binding| binding.name == key);
            if let Some(binding) = known {
                let clashes = binding.kind.is_lexical()
                    || matches!(
                        binding.kind,
                        VariableKind::BlockFunction | VariableKind::Import
                    )
                    || (info.usage == ScopeUse::Params
                        && binding.kind != VariableKind::FunctionName);
                if clashes && is_optional {
                    return Ok(());
                }
                if clashes {
                    let name = self.unit.display(variable.name);
                    return self.fail(format!("Identifier '{name}' has already been declared"));
                }
                let is_own = matches!(
                    binding.kind,
                    VariableKind::Var
                        | VariableKind::Hoisted
                        | VariableKind::Param
                        | VariableKind::TopFunction
                        | VariableKind::Implicit
                );
                if is_own && info.usage == ScopeUse::Function {
                    return Ok(());
                }
            }
            depth += 1;
            next = info.parent;
        }
        match variable.kind {
            VariableKind::TopFunction => globals.functions.push(key),
            VariableKind::Hoisted => globals.hoisted.push(key),
            _ => globals.vars.push(key),
        }
        Ok(())
    }

    /// Gives `this` and the like their value, which is in a register.
    fn initialize_implicit(&mut self, name: Name, from: Reg) -> Result {
        let found = self.resolve(name);
        self.write_place(name, &found, from, true)
    }

    /// Compiles what runs before the body of a function.
    fn prologue(&mut self, function: &'a Function<'a>) -> Result {
        let may_declare = function.has_eval && !function.strict;
        if may_declare {
            self.open_object(None, ScopeUse::Vars);
        }
        let params_run = function.body_scope.is_some();
        let uses_arguments = function.scope.variables.iter().any(|variable| {
            variable.name == known::ARGUMENTS
                && matches!(
                    variable.kind,
                    VariableKind::Var | VariableKind::Hoisted | VariableKind::Implicit
                )
        });
        let shares_params = uses_arguments
            && !function.strict
            && function.simple_params
            && !function.params.is_empty();
        let param_register = |name: Name| {
            let at = function.params.iter().rposition(
                |param| matches!(param.pattern, Pattern::Ident(known, _) if known == name),
            );
            at.map(|at| at as Reg + 1)
        };
        self.open_with(
            function.scope.variables,
            if params_run {
                ScopeUse::Params
            } else {
                ScopeUse::Function
            },
            params_run,
            |variable| {
                let is_param = variable.kind == VariableKind::Param;
                if variable.captured || (is_param && shares_params) {
                    Some(NONE)
                } else if is_param {
                    param_register(variable.name)
                } else if variable.name == known::THIS {
                    Some(0)
                } else {
                    None
                }
            },
        );
        self.locals = self.next;
        self.implicits(function)?;
        if function.kind == FunctionKind::Constructor {
            let free = self.next;
            let class = self.temp();
            self.emit(Code::LoadCallee, 0, class, 0, 0);
            self.emit(Code::RunFields, 0, 0, class, 0);
            self.next = free;
        }
        if function.simple_params {
            for variable in function.scope.variables {
                if variable.kind == VariableKind::Param
                    && let Some(register) = param_register(variable.name)
                {
                    self.initialize(variable.name, register)?;
                }
            }
        }
        if uses_arguments {
            self.arguments_object(function, shares_params)?;
        }
        if !function.simple_params {
            self.params(function)?;
        }
        let mut functions = function.scope.functions;
        if let Some(scope) = function.body_scope {
            functions = scope.functions;
            self.body_scope(function, scope, may_declare)?;
        }
        self.functions(functions)?;
        if function.is_generator {
            self.emit(Code::Start, 0, 0, 0, 0);
        }
        Ok(())
    }

    /// Gives `this`, `new.target` and the like their values.
    fn implicits(&mut self, function: &Function<'a>) -> Result {
        for variable in function.scope.variables {
            let code = match (variable.kind, variable.name) {
                (VariableKind::Implicit, known::THIS) => {
                    if !function.strict && function.kind != FunctionKind::Arrow {
                        self.emit(Code::SloppyThis, 0, 0, 0, 0);
                    }
                    self.initialize_implicit(known::THIS, 0)?;
                    continue;
                }
                (VariableKind::Implicit, known::NEW_TARGET) => Code::LoadNewTarget,
                (VariableKind::Implicit, known::HOME) => Code::LoadHome,
                (VariableKind::Implicit, known::FUNCTION) => Code::LoadCallee,
                (VariableKind::FunctionName, _) => Code::LoadCallee,
                _ => continue,
            };
            let free = self.next;
            let found = self.resolve(variable.name);
            let register = match found.place {
                Place::Register(register) => register,
                _ => self.temp(),
            };
            self.emit(code, 0, register, 0, 0);
            self.write_place(variable.name, &found, register, true)?;
            self.next = free;
        }
        Ok(())
    }

    /// Makes the `arguments` object.
    fn arguments_object(&mut self, function: &Function<'a>, shares_params: bool) -> Result {
        let free = self.next;
        let register = self.temp();
        if shares_params {
            let first = self.constants.len() as u16;
            for (at, param) in function.params.iter().enumerate() {
                let Pattern::Ident(name, _) = param.pattern else {
                    continue;
                };
                let is_hidden = function.params[at + 1..].iter().any(
                    |other| matches!(other.pattern, Pattern::Ident(known, _) if known == name),
                );
                let slot = match self.resolve(name).place {
                    Place::Slot { slot, .. } if !is_hidden => Value::int(slot.into()),
                    _ => Value::EMPTY,
                };
                self.constants.push(slot);
            }
            let env = self.env();
            self.emit(Code::NewArguments, 1, register, env, first);
        } else {
            let is_mapped = !function.strict && function.simple_params;
            let kind = if is_mapped { 0 } else { 2 };
            self.emit(Code::NewArguments, kind, register, 0, 0);
        }
        self.initialize(known::ARGUMENTS, register)?;
        self.next = free;
        Ok(())
    }

    /// Gives parameters with defaults and patterns their values.
    fn params(&mut self, function: &Function<'a>) -> Result {
        for (register, param) in (1..).zip(function.params) {
            if let Some(default) = param.default {
                let skip = self.jump(Code::JumpIfDefined, register);
                let naming = self.naming(&param.pattern);
                self.named(default, register, naming)?;
                self.land(skip)?;
            }
            self.assign_pattern(&param.pattern, register, Some(VariableKind::Let))?;
        }
        if let Some(rest) = function.rest {
            let free = self.next;
            let register = self.temp();
            let first = function.params.len() as u16;
            self.emit(Code::RestArguments, 0, register, first, 0);
            self.assign_pattern(rest, register, Some(VariableKind::Let))?;
            self.next = free;
        }
        Ok(())
    }

    /// Opens the scope of a body whose parameters have a scope of their own.
    fn body_scope(
        &mut self,
        function: &Function<'a>,
        scope: &Scope<'a>,
        may_declare: bool,
    ) -> Result {
        if may_declare {
            self.open_object(None, ScopeUse::Vars);
        }
        let outside = self.scopes.len();
        self.open_with(scope.variables, ScopeUse::Function, false, |variable| {
            variable.captured.then_some(NONE)
        });
        let first = self.locals;
        self.locals = self.next;
        for register in first..self.next {
            let is_local = self.scopes.last().is_some_and(|scope| {
                scope.locals.iter().any(|local| {
                    matches!(local.location, super::Location::Register(own) if own == register)
                        && !local.kind.is_lexical()
                })
            });
            if is_local {
                self.load(register, Value::UNDEFINED);
            }
        }
        for variable in scope.variables {
            let is_param = function
                .scope
                .variables
                .iter()
                .any(|param| param.name == variable.name);
            let is_var = matches!(variable.kind, VariableKind::Var | VariableKind::Hoisted);
            if !is_param || !is_var {
                continue;
            }
            let free = self.next;
            let register = self.temp();
            let mut found: Found = self.resolve_from(variable.name, outside, false);
            found.objects.clear();
            self.read_place(variable.name, &found, register, false)?;
            self.initialize(variable.name, register)?;
            self.next = free;
        }
        Ok(())
    }

    /// Makes the functions that exist from the start of the innermost scope.
    pub(super) fn functions(&mut self, functions: &[&'a Function<'a>]) -> Result {
        for function in functions {
            let Some(name) = function.name else { continue };
            let free = self.next;
            let register = self.direct(name).unwrap_or_else(|| self.temp());
            self.new_function(function, register, None)?;
            self.initialize(name, register)?;
            self.next = free;
        }
        Ok(())
    }

    /// Makes a function. `name` is for one that has none in the source.
    pub(super) fn new_function(
        &mut self,
        function: &'a Function<'a>,
        to: Reg,
        name: Option<Key>,
    ) -> Result {
        let number = self.add_template(function, name, false)?;
        self.make(number, to);
        Ok(())
    }

    /// Adds the template of a function. With `at_once` it is compiled too,
    /// because it is about to be called or cannot be read again.
    pub(super) fn add_template(
        &mut self,
        function: &'a Function<'a>,
        name: Option<Key>,
        at_once: bool,
    ) -> Result<u32> {
        let own = function.name.map(|name| match name {
            known::STAR_DEFAULT => self.unit.key(known::DEFAULT),
            name => self.unit.key(name),
        });
        let key = own.or(name).unwrap_or_else(|| self.unit.key(known::EMPTY));
        let mut template = new_template(self.unit, function, key, self.info(), self.surroundings);
        let is_named = function
            .scope
            .variables
            .iter()
            .any(|variable| variable.kind == VariableKind::FunctionName);
        if is_named {
            unsafe { (*template.as_ptr()).is_named_expression = true };
        }
        if at_once {
            compile_function(self.unit, template, function)?;
        }
        std::hint::black_box(&mut template);
        self.keep_template(template)
    }

    /// Makes the function of a template in a register. The instruction has the
    /// upper bits of the number apart.
    pub(super) fn make(&mut self, number: u32, to: Reg) {
        let env = self.env();
        let upper = (number >> 16) as u8;
        self.emit(Code::NewFunction, upper, to, number as u16, env);
    }

    /// Adds a template to those of the function and returns its number.
    pub(super) fn keep_template(&mut self, template: Gc<Template>) -> Result<u32> {
        let number = self.templates.len() as u32;
        self.templates.push(template);
        if number >> 24 != 0 {
            return self.fail("Function is too large");
        }
        Ok(number)
    }

    /// Compiles the initializers of a class.
    fn fields(&mut self, fields: &[Field<'a>]) -> Result {
        for field in fields {
            let free = self.next;
            match field {
                Field::Block(function) => {
                    let callee = self.temps(2);
                    let number = self.add_template(function, None, true)?;
                    self.make(number, callee);
                    let home = self.temp();
                    self.emit(Code::LoadHome, 0, home, 0, 0);
                    self.emit(Code::SetHome, 0, callee, home, 0);
                    self.copy(callee + 1, 0);
                    self.emit(Code::Call, 0, callee, callee, 0);
                }
                Field::Define { key, value, at } => {
                    self.at = *at;
                    let register = self.temp();
                    let name = match key {
                        FieldKey::Name(name) => Naming::Key(self.unit.key(*name)),
                        FieldKey::Number(number) => Naming::Key(self.number_key(*number)),
                        FieldKey::Private(name) => Naming::Key(self.unit.key(*name)),
                        FieldKey::Stored(name) => {
                            let register = self.temp();
                            self.read(*name, register, false)?;
                            Naming::Register(register)
                        }
                    };
                    match value {
                        Some(value) => self.named(value, register, name)?,
                        None => self.load(register, Value::UNDEFINED),
                    }
                    match (key, name) {
                        (FieldKey::Private(name), _) => {
                            let key = self.temp();
                            self.read(*name, key, false)?;
                            self.emit(Code::AddPrivate, 0, 0, register, key);
                        }
                        (_, Naming::Register(key)) => {
                            self.emit(Code::DefineIndex, 0, 0, key, register);
                        }
                        (_, Naming::Key(key)) => self.define(0, key, register),
                        (_, Naming::Nothing) => {}
                    }
                }
            }
            self.next = free;
        }
        Ok(())
    }

    /// Returns `undefined` from the function.
    fn return_undefined(&mut self) -> Result {
        let free = self.next;
        let register = self.temp();
        self.load(register, Value::UNDEFINED);
        self.leave(Exit::Return, register)?;
        self.next = free;
        Ok(())
    }

    /// Returns from the function once nothing stands in the way.
    pub(super) fn emit_return(&mut self, register: Reg) -> Result {
        if self.is_derived {
            let free = self.next;
            let this = self.temp();
            match self.resolve(known::THIS).place {
                Place::Register(own) => self.copy(this, own),
                Place::Slot { env, depth, slot } => self.load_slot(this, env, depth, slot),
                Place::Global => self.copy(this, 0),
            }
            self.emit(Code::ReturnDerived, 0, register, this, 0);
            self.next = free;
        } else {
            let resolves = self.is_async && !self.is_generator;
            self.emit(Code::Return, resolves.into(), register, 0, 0);
        }
        Ok(())
    }

    /// Lets a function in a block also set the `var` of the same name.
    pub(super) fn hoist(&mut self, function: &'a Function<'a>) -> Result {
        let Some(name) = function.name else {
            return Ok(());
        };
        if !self.hoisted.contains(&function.start) {
            return Ok(());
        }
        let free = self.next;
        let register = self.temp();
        self.read(name, register, false)?;
        let count = self
            .scopes
            .iter()
            .rposition(|scope| matches!(scope.usage, ScopeUse::Function | ScopeUse::Vars));
        let count = count.map_or(1, |at| at + 1);
        let found = self.resolve_from(name, count, true);
        if found.objects.is_empty() && matches!(found.place, Place::Global) {
            self.init_global(name, register, 3);
        } else {
            let done = self.each_object(name, &found.objects, |this, object, key| {
                this.emit(Code::SetBinding, 0, register, object, key);
                Ok(())
            })?;
            self.write_place(name, &found, register, false)?;
            self.land_all(done)?;
        }
        self.next = free;
        Ok(())
    }

    /// Compiles `export default` with an expression.
    pub(super) fn export_default(&mut self, stmt: &StmtKind<'a>) -> Result {
        if let StmtKind::ExportDefault(expr) = stmt {
            let free = self.next;
            let register = self.temp();
            let name = Naming::Key(self.unit.key(known::DEFAULT));
            self.named(expr, register, name)?;
            self.initialize(known::STAR_DEFAULT, register)?;
            self.next = free;
        }
        Ok(())
    }
}
