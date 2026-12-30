//! Modules: loading their graph, linking and evaluating them.

use super::namespace::{Export, NamespaceData};
use super::{Args, ErrorKind, Proto, Resume, Vm};
use crate::builtins::promise::{Capability, PromiseState, Reaction};
use crate::code::{Env, Script, Surroundings};
use crate::compiler::{Goal, compile_program};
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::{JsStr, Str};
use crate::symbol::Key;
use crate::syntax::arena::Arena;
use crate::syntax::ast::{self, ImportPhase};
use crate::syntax::names::{Name, known};
use crate::syntax::parser::{Options, parse};
use crate::value::{Kind, Result, Thrown, Value};
use dom::FastMap;
use gc::{Gc, Marker, Trace};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What the program around the engine does for modules.
pub trait Host {
    /// Returns the source an object vouches for, which `eval` and the
    /// constructors of functions use in place of the object.
    fn code_of(&self, _vm: &Vm, _value: Value) -> Option<Value> {
        None
    }

    /// Decides whether text given to `eval` or a constructor of functions may
    /// become a program. `is_trusted` says that all of it came from objects
    /// [`Host::code_of`] knows, and `sink` is `eval` or `Function`.
    ///
    /// # Errors
    ///
    /// Fails when it may not.
    fn check_compile(&self, _vm: &Vm, _text: Value, _is_trusted: bool, _sink: &str) -> Result<()> {
        Ok(())
    }

    /// Finds the module a script asks for and calls [`Vm::finish_load`] with
    /// the ticket, now or later.
    fn load(
        &self,
        vm: &Vm,
        referrer: &Script,
        specifier: JsStr,
        attributes: &[(JsStr, JsStr)],
        ticket: u32,
    );

    /// Adds the properties of `import.meta`.
    fn fill_meta(&self, vm: &Vm, script: &Script, meta: Obj);
}

/// How far a module is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    /// Its requests are not loaded.
    New,
    /// It can be linked.
    Unlinked,
    /// It is being linked.
    Linking,
    /// It can be evaluated.
    Linked,
    /// It is being evaluated.
    Evaluating,
    /// It waits for itself or others.
    Waiting,
    /// It ran or failed.
    Evaluated,
}

/// The place of a module among those that wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Order {
    /// It does not wait.
    Unset,
    /// It started to wait as this one.
    Number(u32),
    /// It does not wait anymore.
    Done,
}

/// A module another one asks for.
struct Request {
    /// The name in the source.
    specifier: JsStr,
    /// The attributes.
    attributes: Vec<(JsStr, JsStr)>,
    /// When it is evaluated.
    phase: ImportPhase,
    /// The module once it was loaded.
    module: Cell<Option<Gc<Module>>>,
}

/// Something a module imports.
struct Import {
    /// Which request it comes from.
    request: usize,
    /// Its name there, or nothing for all exports as an object.
    name: Option<Key>,
    /// Its slot here.
    slot: u32,
}

/// Something a module exports from another one.
struct Indirect {
    /// Its name for others.
    name: Key,
    /// Which request it comes from.
    request: usize,
    /// Its name there, or nothing for all exports as an object.
    import: Option<Key>,
}

/// A module.
#[repr(C)]
pub struct Module {
    /// Always [`Kind::Accessor`], which programs never see.
    kind: Kind,
    /// Its source, or nothing for one that has only a default export.
    script: Option<Rc<Script>>,
    /// Its variables.
    env: Gc<Env>,
    /// The function that waits to be run.
    body: Option<Obj>,
    /// Whether it waits for something at the top.
    has_await: bool,
    /// The modules it asks for.
    requests: Vec<Request>,
    /// What it imports.
    imports: Vec<Import>,
    /// Its exported variables by slot.
    locals: Vec<(Key, u32)>,
    /// What it exports from others.
    indirect: Vec<Indirect>,
    /// Requests all of whose exports it exports.
    stars: Vec<usize>,
    /// How far it is.
    status: Cell<Status>,
    /// The error it failed with, or empty.
    error: Cell<Value>,
    /// The lowest number of a module in the same cycle.
    ancestor: Cell<u32>,
    /// The module of its cycle that was evaluated first.
    cycle_root: Cell<Option<Gc<Module>>>,
    /// Its place among those that wait.
    order: Cell<Order>,
    /// Number of modules it waits for.
    pending: Cell<u32>,
    /// Modules that wait for it.
    parents: RefCell<Vec<Gc<Module>>>,
    /// The promise for its evaluation.
    capability: Cell<Option<Capability>>,
    /// The object with its exports.
    namespace: Cell<Option<Obj>>,
    /// The object with its exports that evaluates it when it is used.
    deferred: Cell<Option<Obj>>,
}

unsafe impl Trace for Module {
    fn trace(&self, marker: &mut Marker) {
        self.env.trace(marker);
        self.body.trace(marker);
        for request in &self.requests {
            request.specifier.trace(marker);
            for (key, value) in &request.attributes {
                key.trace(marker);
                value.trace(marker);
            }
            request.module.trace(marker);
        }
        for import in &self.imports {
            import.name.trace(marker);
        }
        for (key, _) in &self.locals {
            key.trace(marker);
        }
        for export in &self.indirect {
            export.name.trace(marker);
            export.import.trace(marker);
        }
        self.error.trace(marker);
        self.cycle_root.trace(marker);
        self.parents.borrow().trace(marker);
        self.capability.trace(marker);
        self.namespace.trace(marker);
        self.deferred.trace(marker);
    }
}

/// Stands for a variable of another module in an environment.
#[repr(C)]
pub(super) struct ImportRef {
    /// Always [`Kind::Accessor`], which programs never see.
    kind: Kind,
    /// The environment of the other module.
    pub env: Gc<Env>,
    /// The slot.
    pub slot: u32,
}

unsafe impl Trace for ImportRef {
    fn trace(&self, marker: &mut Marker) {
        self.env.trace(marker);
    }
}

/// The state of loading a graph of modules.
pub struct Loading {
    /// The promise for all of them.
    promise: Obj,
    /// Whether nothing failed yet.
    is_active: Cell<bool>,
    /// Number of modules still missing.
    pending: Cell<u32>,
    /// Why one of them cannot run. Those that cannot be had at all matter
    /// more, so this one waits for the others.
    failures: RefCell<Vec<(Gc<Module>, usize, Value)>>,
    /// Modules that were seen.
    visited: RefCell<Vec<Gc<Module>>>,
}

unsafe impl Trace for Loading {
    fn trace(&self, marker: &mut Marker) {
        self.promise.trace(marker);
        self.visited.borrow().trace(marker);
        for (_, _, error) in &*self.failures.borrow() {
            error.trace(marker);
        }
    }
}

/// What a module is loaded for.
#[derive(Clone, Copy)]
pub enum Load {
    /// A request of a module in a graph.
    Request(Gc<Loading>, Gc<Module>, usize),
    /// A call of `import()`.
    Dynamic(Capability, ImportPhase),
}

unsafe impl Trace for Load {
    fn trace(&self, marker: &mut Marker) {
        match self {
            Load::Request(loading, module, _) => {
                loading.trace(marker);
                module.trace(marker);
            }
            Load::Dynamic(capability, _) => capability.trace(marker),
        }
    }
}

/// Where an exported name leads.
#[derive(Clone, Copy)]
enum Resolution {
    /// To a variable or namespace.
    Found(Gc<Module>, Target),
    /// Nowhere.
    Missing,
    /// To different places.
    Ambiguous,
}

/// What an exported name stands for in the module that has it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    /// The variable in a slot.
    Slot(u32),
    /// The namespace of the module.
    Namespace,
}

/// Returns the module a native function holds on to.
fn captured(args: &Args) -> Gc<Module> {
    unsafe { args.capture(0).cast::<Module>() }
}

/// Goes on after a module that waits finished.
fn on_fulfilled(vm: &Vm, args: &Args) -> Result {
    vm.module_fulfilled(captured(args));
    Ok(Value::UNDEFINED)
}

/// Goes on after a module that waits failed.
fn on_rejected(vm: &Vm, args: &Args) -> Result {
    vm.module_rejected(captured(args), args.get(0));
    Ok(Value::UNDEFINED)
}

/// Links and evaluates a module for `import()` once its graph is loaded.
fn on_loaded(vm: &Vm, args: &Args) -> Result {
    let module = captured(args);
    let Some(promise) = args.capture(2).as_object() else {
        return Ok(Value::UNDEFINED);
    };
    if vm.link(module).is_err() {
        vm.reject_promise(promise, vm.take_exception());
        return Ok(Value::UNDEFINED);
    }
    let is_deferred = args.capture(1) == Value::TRUE;
    let mut waiting = Vec::new();
    if is_deferred {
        Module::gather_waiting(module, &mut Vec::new(), &mut waiting);
    } else {
        waiting.push(module);
    }
    let namespace = vm.module_namespace(module, is_deferred);
    let promises = vm.new_array(&[]);
    for module in waiting {
        vm.push(promises, vm.evaluate(module).into());
    }
    if promises.dense().is_empty() {
        vm.resolve_promise(promise, namespace.into());
        return Ok(Value::UNDEFINED);
    }
    let left = vm.new_array(&[Value::from(promises.dense().len())]);
    let captures = vec![left.into(), promise.into(), namespace.into()];
    let done = vm.new_native(vm.key(""), 1, on_one_of_all, captures);
    let fail = vm.new_native(vm.key(""), 1, on_any_failed, vec![promise.into()]);
    for one in promises.dense() {
        if let Some(one) = one.as_object() {
            vm.when(one, done, fail);
        }
    }
    Ok(Value::UNDEFINED)
}

/// Counts evaluated modules and resolves a promise after the last one.
fn on_one_of_all(vm: &Vm, args: &Args) -> Result {
    if let (Some(left), Some(promise)) = (args.capture(0).as_object(), args.capture(1).as_object())
    {
        let count = left.dense()[0].as_int().unwrap_or(1) - 1;
        left.replace_dense(0, count.into());
        if count == 0 {
            vm.resolve_promise(promise, args.capture(2));
        }
    }
    Ok(Value::UNDEFINED)
}

/// Rejects a promise because one of several modules failed.
fn on_any_failed(vm: &Vm, args: &Args) -> Result {
    if let Some(promise) = args.capture(0).as_object() {
        vm.reject_promise(promise, args.get(0));
    }
    Ok(Value::UNDEFINED)
}

impl Module {
    /// Returns its source.
    pub fn script(&self) -> Option<&Script> {
        self.script.as_deref()
    }

    /// Returns the names and attributes of the modules it asks for.
    pub fn wanted(&self) -> impl Iterator<Item = (&JsStr, &[(JsStr, JsStr)])> {
        let requests = self.requests.iter();
        requests.map(|request| (&request.specifier, &request.attributes[..]))
    }

    /// Returns the module of a request, which must be loaded.
    fn requested(&self, number: usize) -> Gc<Module> {
        let module = self.requests[number].module.get();
        module.expect("modules are linked after their requests were loaded")
    }

    /// Reports whether it has a source and may be part of a cycle.
    fn is_cyclic(&self) -> bool {
        self.script.is_some()
    }

    /// Collects the names of all exports.
    fn exported_names(this: Gc<Module>, seen: &mut Vec<Gc<Module>>, names: &mut Vec<Key>) {
        if seen.contains(&this) {
            return;
        }
        seen.push(this);
        names.extend(this.locals.iter().map(|(key, _)| *key));
        names.extend(this.indirect.iter().map(|export| export.name));
        for star in &this.stars {
            let mut others = Vec::new();
            Module::exported_names(this.requested(*star), seen, &mut others);
            for name in others {
                if !name.as_atom().is_some_and(|text| text.is("default")) && !names.contains(&name)
                {
                    names.push(name);
                }
            }
        }
    }

    /// Finds what an exported name stands for.
    fn resolve(this: Gc<Module>, name: Key, seen: &mut Vec<(Gc<Module>, Key)>) -> Resolution {
        if seen.contains(&(this, name)) {
            return Resolution::Missing;
        }
        seen.push((this, name));
        if let Some((_, slot)) = this.locals.iter().find(|(key, _)| *key == name) {
            return Resolution::Found(this, Target::Slot(*slot));
        }
        if let Some(export) = this.indirect.iter().find(|export| export.name == name) {
            let other = this.requested(export.request);
            return match export.import {
                None => Resolution::Found(other, Target::Namespace),
                Some(import) => Module::resolve(other, import, seen),
            };
        }
        if name.as_atom().is_some_and(|text| text.is("default")) {
            return Resolution::Missing;
        }
        let mut found: Option<(Gc<Module>, Target)> = None;
        for star in &this.stars {
            match Module::resolve(this.requested(*star), name, seen) {
                Resolution::Ambiguous => return Resolution::Ambiguous,
                Resolution::Missing => {}
                Resolution::Found(module, target) => match found {
                    None => found = Some((module, target)),
                    Some(known) if known != (module, target) => return Resolution::Ambiguous,
                    Some(_) => {}
                },
            }
        }
        found.map_or(Resolution::Missing, |(module, target)| {
            Resolution::Found(module, target)
        })
    }

    /// Collects the modules that wait at the top among those a module that is
    /// evaluated later needs.
    fn gather_waiting(this: Gc<Module>, seen: &mut Vec<Gc<Module>>, found: &mut Vec<Gc<Module>>) {
        if seen.contains(&this) {
            return;
        }
        seen.push(this);
        if !this.is_cyclic() || this.status.get() == Status::Evaluating || this.is_done() {
            return;
        }
        if this.has_await {
            if !found.contains(&this) {
                found.push(this);
            }
            return;
        }
        for request in 0..this.requests.len() {
            Module::gather_waiting(this.requested(request), seen, found);
        }
    }

    /// Reports whether it and all that need each other with it were evaluated.
    fn is_done(&self) -> bool {
        let status = |root: Gc<Module>| root.status.get();
        self.cycle_root.get().map_or(self.status.get(), status) == Status::Evaluated
    }

    /// Reports whether it can be evaluated without waiting.
    fn is_ready(this: Gc<Module>, seen: &mut Vec<Gc<Module>>) -> bool {
        if seen.contains(&this) || !this.is_cyclic() || this.is_done() {
            return true;
        }
        seen.push(this);
        if !matches!(this.status.get(), Status::Linked) {
            return false;
        }
        !this.has_await
            && (0..this.requests.len()).all(|at| Module::is_ready(this.requested(at), seen))
    }

    /// Collects modules that waited only for this one.
    fn gather_ancestors(&self, found: &mut Vec<Gc<Module>>) {
        for parent in &*self.parents.borrow() {
            let root = parent.cycle_root.get();
            if found.contains(parent) || root.is_some_and(|root| !root.error.get().is_empty()) {
                continue;
            }
            parent.pending.set(parent.pending.get() - 1);
            if parent.pending.get() == 0 {
                found.push(*parent);
                if !parent.has_await {
                    parent.gather_ancestors(found);
                }
            }
        }
    }
}

impl Vm {
    /// Reads and compiles a module.
    ///
    /// # Errors
    ///
    /// Fails when the source is not valid.
    pub fn parse_module(&self, source: &[u8], name: &str, first_line: u32) -> Result<Gc<Module>> {
        let script = self.new_script(source.to_vec(), name, first_line);
        let arena = Arena::default();
        let options = Options {
            is_module: true,
            strict: true,
            stack_limit: self.stack_limit,
            ..Options::default()
        };
        let (program, names) = parse(&script.source, &arena, options)
            .map_err(|error| self.fail_syntax(&script, &error))?;
        let texts = names.into_texts();
        let surroundings = Surroundings {
            is_module: true,
            ..Surroundings::default()
        };
        let realm = self.realm();
        let top = compile_program(
            self,
            &program,
            &texts,
            script.clone(),
            realm,
            Goal::Module,
            None,
            surroundings,
        )
        .map_err(|(message, _)| self.fail(ErrorKind::Syntax, &message))?;
        let function = self.new_function(top.template, None);
        self.note_script(top.template);
        let body = self.interpret(function, Value::UNDEFINED, &[], Value::UNDEFINED)?;
        let Some((body, env)) = body
            .as_object()
            .and_then(|body| Some((body, Self::module_env(body)?)))
        else {
            return Err(self.fail(ErrorKind::Plain, "The module did not start"));
        };
        let text = |name: Name| Str::from_wtf8(&self.heap, texts[name.0 as usize]);
        let key = |name: Name| self.atoms.key(&self.heap, text(name));
        let slot = |name: Name| {
            let key = key(name);
            let bindings = top.scope.as_ref().map(|scope| &scope.bindings[..]);
            let mut bindings = bindings.unwrap_or_default().iter();
            let binding = bindings.find(|binding| binding.name == key);
            binding.map_or(0, |binding| binding.slot.into())
        };
        for request in program.requests {
            let unknown = request
                .attributes
                .iter()
                .find(|(name, _)| texts[name.0 as usize] != b"type");
            if let Some((name, _)) = unknown {
                let message = format!("Import attribute '{}' is not supported", *text(*name));
                return Err(self.fail(ErrorKind::Syntax, &message));
            }
        }
        let module = self.heap.pause(|| {
            let mut module = self.empty_module(env);
            module.script = Some(script.clone());
            module.body = Some(body);
            module.has_await = program.has_await;
            for request in program.requests {
                let attributes = request.attributes.iter();
                module.requests.push(Request {
                    specifier: text(request.specifier),
                    attributes: attributes
                        .map(|(key, value)| (text(*key), text(*value)))
                        .collect(),
                    phase: request.phase,
                    module: Cell::new(None),
                });
            }
            for import in program.imports {
                module.imports.push(Import {
                    request: import.request as usize,
                    name: import.name.map(key),
                    slot: slot(import.local),
                });
            }
            for export in program.exports {
                match *export {
                    ast::Export::Local { name, local } => {
                        module.locals.push((key(name), slot(local)));
                    }
                    ast::Export::Indirect {
                        name,
                        request,
                        import,
                    } => module.indirect.push(Indirect {
                        name: key(name),
                        request: request as usize,
                        import: import.map(key),
                    }),
                    ast::Export::Star(request) => module.stars.push(request as usize),
                }
            }
            self.heap.alloc(module)
        });
        debug_assert_eq!(texts[known::DEFAULT.0 as usize], b"default");
        realm.modules.borrow_mut().insert(script.id, module);
        Ok(module)
    }

    /// Returns a module without anything in it.
    fn empty_module(&self, env: Gc<Env>) -> Module {
        Module {
            kind: Kind::Accessor,
            script: None,
            env,
            body: None,
            has_await: false,
            requests: Vec::new(),
            imports: Vec::new(),
            locals: Vec::new(),
            indirect: Vec::new(),
            stars: Vec::new(),
            status: Cell::new(Status::New),
            error: Cell::new(Value::EMPTY),
            ancestor: Cell::new(0),
            cycle_root: Cell::new(None),
            order: Cell::new(Order::Unset),
            pending: Cell::new(0),
            parents: RefCell::default(),
            capability: Cell::new(None),
            namespace: Cell::new(None),
            deferred: Cell::new(None),
        }
    }

    /// Makes a module whose default export is a value, as for JSON.
    pub fn new_value_module(&self, value: Value) -> Gc<Module> {
        let env = Env::new(&self.heap, None, 1, value);
        let mut module = self.empty_module(env);
        module.locals.push((self.key("default"), 0));
        module.status.set(Status::Linked);
        self.heap.alloc(module)
    }

    /// Calls one of two functions once a promise of the engine is settled.
    fn when(&self, promise: Obj, fulfilled: Obj, rejected: Obj) {
        self.add_reaction(
            promise,
            Reaction::Call {
                fulfilled: fulfilled.into(),
                rejected: rejected.into(),
                next: None,
            },
        );
    }

    /// Asks the host for a module.
    fn ask_host(
        &self,
        load: Load,
        script: &Script,
        specifier: JsStr,
        attributes: &[(JsStr, JsStr)],
    ) {
        let ticket = self.next_load.replace(self.next_load.get() + 1);
        self.state.loads.borrow_mut().insert(ticket, load);
        let host = self.host.borrow().clone();
        match host {
            Some(host) => host.load(self, script, specifier, attributes, ticket),
            None => {
                let message = format!("Cannot find module '{}'", *specifier);
                let error = self.new_error(ErrorKind::Type, &message);
                self.finish_load(ticket, Err(error.into()));
            }
        }
    }

    /// Takes a module the host found, or the error that kept it from that.
    pub fn finish_load(&self, ticket: u32, result: std::result::Result<Gc<Module>, Value>) {
        let load = self.state.loads.borrow_mut().remove(&ticket);
        match load {
            None => {}
            Some(Load::Request(loading, module, request)) => {
                if !loading.is_active.get() {
                    return;
                }
                match result {
                    Ok(found) => {
                        module.requests[request].module.set(Some(found));
                        self.load_graph(loading, found);
                    }
                    Err(error) if self.is_syntax_error(error) => {
                        let failure = (module, request, error);
                        loading.failures.borrow_mut().push(failure);
                        self.count_loaded(loading);
                    }
                    Err(error) => {
                        loading.is_active.set(false);
                        self.reject_promise(loading.promise, error);
                    }
                }
            }
            Some(Load::Dynamic(capability, phase)) => {
                self.continue_import(capability, phase, result);
            }
        }
    }

    /// Goes on with `import()` once the module itself is there.
    fn continue_import(
        &self,
        capability: Capability,
        phase: ImportPhase,
        result: std::result::Result<Gc<Module>, Value>,
    ) {
        let Some(promise) = capability.promise.as_object() else {
            return;
        };
        let module = match result {
            Ok(module) => module,
            Err(error) => return self.reject_promise(promise, error),
        };
        if phase == ImportPhase::Source {
            let message = "The module has no source object";
            let error = self.new_error(ErrorKind::Syntax, message);
            return self.reject_promise(promise, error.into());
        }
        let is_deferred = phase == ImportPhase::Defer;
        let captures = vec![Value::cell(module), is_deferred.into(), promise.into()];
        let done = self.new_native(self.key(""), 1, on_loaded, captures);
        let fail = self.new_native(self.key(""), 1, on_any_failed, vec![promise.into()]);
        self.when(self.load_requests(module), done, fail);
    }

    /// Evaluates `import()`.
    pub(super) fn import(
        &self,
        script: &Script,
        specifier: Value,
        options: Value,
        phase: u8,
    ) -> Value {
        let capability = self.own_capability();
        let read = || -> Result<(JsStr, Vec<(JsStr, JsStr)>)> {
            let specifier = self.to_str(specifier)?;
            Ok((specifier, self.import_attributes(options)?))
        };
        match read() {
            Ok((specifier, attributes)) => {
                let phase = match phase {
                    0 => ImportPhase::Evaluation,
                    1 => ImportPhase::Defer,
                    _ => ImportPhase::Source,
                };
                let load = Load::Dynamic(capability, phase);
                self.ask_host(load, script, specifier, &attributes);
            }
            Err(Thrown) => {
                let error = self.take_exception();
                if let Some(promise) = capability.promise.as_object() {
                    self.reject_promise(promise, error);
                }
            }
        }
        capability.promise
    }

    /// Reads the second argument of `import()`.
    fn import_attributes(&self, options: Value) -> Result<Vec<(JsStr, JsStr)>> {
        let mut attributes = Vec::new();
        if options.is_undefined() {
            return Ok(attributes);
        }
        let Some(options) = options.as_object() else {
            let message = "The second argument of import() must be an object";
            return Err(self.fail(ErrorKind::Type, message));
        };
        let with = self.get(options, self.key("with"))?;
        if with.is_undefined() {
            return Ok(attributes);
        }
        let Some(with) = with.as_object() else {
            let message = "The 'with' option must be an object";
            return Err(self.fail(ErrorKind::Type, message));
        };
        let mut is_known = true;
        for key in self.own_keys(with)?.iter() {
            let own = self.own_property(with, *key)?;
            if key.as_symbol().is_some() || !own.is_some_and(|own| own.attributes.is_enumerable()) {
                continue;
            }
            let Some(value) = self.get(with, *key)?.as_string() else {
                let message = "Import attribute value must be a string";
                return Err(self.fail(ErrorKind::Type, message));
            };
            let name = self.to_str(key.to_value(&self.heap))?;
            is_known &= name.is("type");
            attributes.push((name, value));
        }
        if !is_known {
            let message = "An import attribute is not supported";
            return Err(self.fail(ErrorKind::Type, message));
        }
        Ok(attributes)
    }

    /// Loads everything a module needs. Returns a promise that is resolved
    /// once it is there.
    pub fn load_requests(&self, module: Gc<Module>) -> Obj {
        let promise = self.new_promise();
        let loading = self.heap.alloc(Loading {
            promise,
            is_active: Cell::new(true),
            pending: Cell::new(1),
            failures: RefCell::default(),
            visited: RefCell::default(),
        });
        self.load_graph(loading, module);
        promise
    }

    /// Loads what one module of a graph needs.
    fn load_graph(&self, loading: Gc<Loading>, module: Gc<Module>) {
        let is_seen = loading.visited.borrow().contains(&module);
        if module.status.get() == Status::New && !is_seen {
            loading.visited.borrow_mut().push(module);
            let count = module.requests.len();
            loading.pending.set(loading.pending.get() + count as u32);
            for at in 0..count {
                let request = &module.requests[at];
                if let Some(known) = request.module.get() {
                    self.load_graph(loading, known);
                } else if let Some(script) = &module.script {
                    let load = Load::Request(loading, module, at);
                    self.ask_host(load, script, request.specifier, &request.attributes);
                }
                if !loading.is_active.get() {
                    return;
                }
            }
        }
        self.count_loaded(loading);
    }

    /// Reports whether a value is an error of a source that is not valid.
    fn is_syntax_error(&self, error: Value) -> bool {
        let proto = error.as_object().and_then(|error| error.proto());
        proto == Some(self.proto(Proto::SyntaxError))
    }

    /// Returns the error of the module that comes first in the order modules
    /// run in among those that could not be read, whichever was there first.
    fn first_failure(&self, loading: Gc<Loading>) -> Option<Value> {
        let failures = loading.failures.borrow();
        if failures.is_empty() {
            return None;
        }
        let root = *loading.visited.borrow().first()?;
        let mut seen = vec![root];
        let mut path = vec![(root, 0)];
        while let Some((module, at)) = path.pop() {
            let Some(request) = module.requests.get(at) else {
                continue;
            };
            let is_here =
                |failure: &&(Gc<Module>, usize, Value)| failure.0 == module && failure.1 == at;
            if let Some((_, _, error)) = failures.iter().find(is_here) {
                return Some(*error);
            }
            path.push((module, at + 1));
            if let Some(next) = request.module.get().filter(|next| !seen.contains(next)) {
                seen.push(next);
                path.push((next, 0));
            }
        }
        failures.first().map(|(_, _, error)| *error)
    }

    /// Counts a module of a graph that needs nothing more, and settles the
    /// promise after the last one.
    fn count_loaded(&self, loading: Gc<Loading>) {
        loading.pending.set(loading.pending.get() - 1);
        if loading.pending.get() > 0 {
            return;
        }
        loading.is_active.set(false);
        if let Some(error) = self.first_failure(loading) {
            return self.reject_promise(loading.promise, error);
        }
        for module in &*loading.visited.borrow() {
            if module.status.get() == Status::New {
                module.status.set(Status::Unlinked);
            }
        }
        self.resolve_promise(loading.promise, Value::UNDEFINED);
    }

    /// Links a module and those it needs.
    ///
    /// # Errors
    ///
    /// Fails when an import does not exist.
    pub fn link(&self, module: Gc<Module>) -> Result<()> {
        let mut stack = Vec::new();
        let result = self.link_inner(module, &mut stack, &mut 0);
        if result.is_err() {
            for module in stack {
                module.status.set(Status::Unlinked);
            }
        }
        result
    }

    /// Links a module and those of its needs that are not linked yet.
    fn link_inner(
        &self,
        module: Gc<Module>,
        stack: &mut Vec<Gc<Module>>,
        index: &mut u32,
    ) -> Result<()> {
        self.check_stack()?;
        if !matches!(module.status.get(), Status::Unlinked) {
            return Ok(());
        }
        module.status.set(Status::Linking);
        let own = *index;
        module.ancestor.set(own);
        *index += 1;
        stack.push(module);
        for at in 0..module.requests.len() {
            if module.requests[at].phase == ImportPhase::Source {
                continue;
            }
            let required = module.requested(at);
            self.link_inner(required, stack, index)?;
            if required.status.get() == Status::Linking {
                let lowest = module.ancestor.get().min(required.ancestor.get());
                module.ancestor.set(lowest);
            }
        }
        self.bind_imports(module)?;
        if module.ancestor.get() == own {
            while let Some(last) = stack.pop() {
                last.status.set(Status::Linked);
                if last == module {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Fails because a module does not export a name.
    fn fail_export(
        &self,
        module: Gc<Module>,
        request: usize,
        name: Key,
        what: Resolution,
    ) -> Thrown {
        let from = module.requests[request].specifier;
        let name = name.display();
        let message = if matches!(what, Resolution::Ambiguous) {
            format!(
                "The requested module '{}' contains conflicting star exports for name '{name}'",
                *from
            )
        } else {
            format!(
                "The requested module '{}' does not provide an export named '{name}'",
                *from
            )
        };
        self.fail(ErrorKind::Syntax, &message)
    }

    /// Connects the imports of a module with the variables they stand for.
    fn bind_imports(&self, module: Gc<Module>) -> Result<()> {
        for export in &module.indirect {
            let found = Module::resolve(module, export.name, &mut Vec::new());
            if !matches!(found, Resolution::Found(..)) {
                let name = export.import.unwrap_or(export.name);
                return Err(self.fail_export(module, export.request, name, found));
            }
        }
        for import in &module.imports {
            let phase = module.requests[import.request].phase;
            if phase == ImportPhase::Source {
                let message = "The module has no source object";
                return Err(self.fail(ErrorKind::Syntax, message));
            }
            let other = module.requested(import.request);
            let value = match import.name {
                None => self
                    .module_namespace(other, phase == ImportPhase::Defer)
                    .into(),
                Some(name) => match Module::resolve(other, name, &mut Vec::new()) {
                    Resolution::Found(from, Target::Namespace) => {
                        self.module_namespace(from, false).into()
                    }
                    Resolution::Found(from, Target::Slot(slot)) => {
                        Value::cell(self.heap.alloc(ImportRef {
                            kind: Kind::Accessor,
                            env: from.env,
                            slot,
                        }))
                    }
                    found => return Err(self.fail_export(module, import.request, name, found)),
                },
            };
            module.env.store(import.slot, value);
        }
        Ok(())
    }

    /// Returns the object with the exports of a module. A deferred one
    /// evaluates the module when it is used.
    pub fn module_namespace(&self, module: Gc<Module>, is_deferred: bool) -> Obj {
        let known = if is_deferred {
            &module.deferred
        } else {
            &module.namespace
        };
        if let Some(object) = known.get() {
            return object;
        }
        let data = NamespaceData::new(is_deferred.then_some(module));
        let object = Object::with(self, Kind::Namespace, self.bare_shape, data);
        known.set(Some(object));
        let tag = if is_deferred {
            "Deferred Module"
        } else {
            "Module"
        };
        let tag = self.text(tag);
        object.add(self, self.state.keys.to_string_tag, tag, Attributes::NONE);
        object.prevent_extensions(self);
        let mut names = Vec::new();
        Module::exported_names(module, &mut Vec::new(), &mut names);
        let mut exports = Vec::new();
        for name in names {
            if is_deferred && name == self.state.keys.then {
                continue;
            }
            if let Resolution::Found(from, target) = Module::resolve(module, name, &mut Vec::new())
            {
                let export = match target {
                    Target::Slot(slot) => Export::Variable(from.env, slot),
                    Target::Namespace => Export::Namespace(self.module_namespace(from, false)),
                };
                exports.push((name, export));
            }
        }
        exports.sort_by(|(a, _), (b, _)| {
            let text = |key: &Key| key.to_value(&self.heap);
            let (a, b) = (self.to_str(text(a)), self.to_str(text(b)));
            match (a, b) {
                (Ok(a), Ok(b)) => a.chars().compare(b.chars()),
                _ => std::cmp::Ordering::Equal,
            }
        });
        let data = unsafe { object.data_unchecked::<NamespaceData>() };
        data.fill(exports);
        object
    }

    /// Evaluates the module behind a deferred namespace.
    ///
    /// # Errors
    ///
    /// Fails when it would have to wait or fails itself.
    pub(super) fn evaluate_now(&self, module: Gc<Module>) -> Result<()> {
        if !Module::is_ready(module, &mut Vec::new()) {
            let message = "The deferred module cannot be evaluated now";
            return Err(self.fail(ErrorKind::Type, message));
        }
        let promise = self.evaluate(module);
        self.settled(promise)
    }

    /// Fails when a promise is rejected. Its error counts as handled.
    fn settled(&self, promise: Obj) -> Result<()> {
        let data = unsafe { promise.data_unchecked::<crate::builtins::promise::PromiseData>() };
        if data.state() == PromiseState::Rejected {
            data.set_handled();
            return Err(self.throw(data.result()));
        }
        Ok(())
    }

    /// Evaluates a linked module and those it needs. Returns a promise for
    /// that.
    pub fn evaluate(&self, module: Gc<Module>) -> Obj {
        let mut module = module;
        if matches!(module.status.get(), Status::Waiting | Status::Evaluated)
            && let Some(root) = module.cycle_root.get()
        {
            module = root;
        }
        if let Some(promise) = module
            .capability
            .get()
            .and_then(|known| known.promise.as_object())
        {
            return promise;
        }
        let promise = self.new_promise();
        module.capability.set(Some(Capability {
            promise: promise.into(),
            resolve: Value::UNDEFINED,
            reject: Value::UNDEFINED,
        }));
        let mut stack = Vec::new();
        match self.evaluate_inner(module, &mut stack, &mut 0) {
            Ok(()) => {
                if !matches!(module.order.get(), Order::Number(_)) {
                    self.resolve_promise(promise, Value::UNDEFINED);
                }
            }
            Err(Thrown) => {
                let error = self.take_exception();
                for failed in stack {
                    failed.status.set(Status::Evaluated);
                    failed.error.set(error);
                    failed.cycle_root.set(Some(failed));
                }
                self.reject_promise(promise, error);
            }
        }
        promise
    }

    /// Evaluates a module and those of its needs that did not run yet.
    fn evaluate_inner(
        &self,
        module: Gc<Module>,
        stack: &mut Vec<Gc<Module>>,
        index: &mut u32,
    ) -> Result<()> {
        self.check_stack()?;
        if !module.is_cyclic() {
            return Ok(());
        }
        match module.status.get() {
            Status::Waiting | Status::Evaluated => {
                let error = module.error.get();
                if error.is_empty() {
                    return Ok(());
                }
                return Err(self.throw(error));
            }
            Status::Evaluating => return Ok(()),
            _ => {}
        }
        module.status.set(Status::Evaluating);
        let own = *index;
        module.ancestor.set(own);
        module.pending.set(0);
        *index += 1;
        stack.push(module);
        let mut list: Vec<Gc<Module>> = Vec::new();
        for (at, request) in module.requests.iter().enumerate() {
            match request.phase {
                ImportPhase::Source => {}
                ImportPhase::Defer => {
                    Module::gather_waiting(module.requested(at), &mut Vec::new(), &mut list);
                }
                ImportPhase::Evaluation => {
                    let required = module.requested(at);
                    if !list.contains(&required) {
                        list.push(required);
                    }
                }
            }
        }
        for mut required in list {
            self.evaluate_inner(required, stack, index)?;
            if !required.is_cyclic() {
                continue;
            }
            if required.status.get() == Status::Evaluating {
                let lowest = module.ancestor.get().min(required.ancestor.get());
                module.ancestor.set(lowest);
            } else {
                required = required.cycle_root.get().unwrap_or(required);
                if !required.error.get().is_empty() {
                    return Err(self.throw(required.error.get()));
                }
            }
            if matches!(required.order.get(), Order::Number(_)) {
                module.pending.set(module.pending.get() + 1);
                required.parents.borrow_mut().push(module);
            }
        }
        if module.pending.get() > 0 || module.has_await {
            let number = self.next_wait.replace(self.next_wait.get() + 1);
            module.order.set(Order::Number(number));
            if module.pending.get() == 0 {
                self.execute_waiting(module);
            }
        } else {
            self.execute(module)?;
        }
        if module.ancestor.get() == own {
            while let Some(last) = stack.pop() {
                last.status.set(if last.order.get() == Order::Unset {
                    Status::Evaluated
                } else {
                    Status::Waiting
                });
                last.cycle_root.set(Some(module));
                if last == module {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Runs the body of a module.
    fn execute(&self, module: Gc<Module>) -> Result {
        match module.body {
            Some(body) => self.go_on(body, Resume::Next, Value::UNDEFINED),
            None => Ok(Value::UNDEFINED),
        }
    }

    /// Runs the body of a module that waits at the top.
    fn execute_waiting(&self, module: Gc<Module>) {
        let captures = vec![Value::cell(module)];
        let done = self.new_native(self.key(""), 1, on_fulfilled, captures.clone());
        let fail = self.new_native(self.key(""), 1, on_rejected, captures);
        let promise = match self.execute(module) {
            Ok(promise) => promise.as_object(),
            Err(Thrown) => {
                let error = self.take_exception();
                let promise = self.new_promise();
                self.reject_promise(promise, error);
                Some(promise)
            }
        };
        let promise = promise.or_else(|| module.body.and_then(Self::promise_of_paused));
        if let Some(promise) = promise {
            self.when(promise, done, fail);
        }
    }

    /// Settles the promise for the evaluation of a module.
    fn settle_module(&self, module: Gc<Module>, error: Option<Value>) {
        let promise = module
            .capability
            .get()
            .and_then(|known| known.promise.as_object());
        match (promise, error) {
            (Some(promise), Some(error)) => self.reject_promise(promise, error),
            (Some(promise), None) => self.resolve_promise(promise, Value::UNDEFINED),
            (None, _) => {}
        }
    }

    /// Goes on with the modules that waited for one that finished.
    fn module_fulfilled(&self, module: Gc<Module>) {
        if module.status.get() == Status::Evaluated {
            return;
        }
        module.order_done();
        self.settle_module(module, None);
        let mut ready = Vec::new();
        module.gather_ancestors(&mut ready);
        ready.sort_by_key(|module| match module.order.get() {
            Order::Number(number) => number,
            _ => 0,
        });
        for next in ready {
            if next.status.get() == Status::Evaluated {
                continue;
            }
            if next.has_await {
                self.execute_waiting(next);
                continue;
            }
            match self.execute(next) {
                Err(Thrown) => {
                    let error = self.take_exception();
                    self.module_rejected(next, error);
                }
                Ok(_) => {
                    next.order_done();
                    self.settle_module(next, None);
                }
            }
        }
    }

    /// Lets the modules that waited for one that failed fail too.
    fn module_rejected(&self, module: Gc<Module>, error: Value) {
        if module.status.get() == Status::Evaluated {
            return;
        }
        module.error.set(error);
        module.order_done();
        self.settle_module(module, Some(error));
        let parents = module.parents.borrow().clone();
        for parent in parents {
            self.module_rejected(parent, error);
        }
    }

    /// Returns the object `import.meta` of a script, which must be a module.
    pub(super) fn import_meta(&self, script: &Script) -> Value {
        let realm = self.realm();
        if let Some(meta) = realm.metas.borrow().get(&script.id) {
            return (*meta).into();
        }
        let meta = Object::plain(self, self.bare_shape, 2);
        realm.metas.borrow_mut().insert(script.id, meta);
        let host = self.host.borrow().clone();
        if let Some(host) = host {
            host.fill_meta(self, script, meta);
        }
        meta.into()
    }

    /// Reads an imported variable, whose place an environment holds.
    #[inline]
    pub(super) fn load_import(place: Value) -> Value {
        if place.is_empty() || place.is_object() {
            return place;
        }
        let place = unsafe { place.cast::<ImportRef>() };
        place.env.load(place.slot)
    }
}

impl Module {
    /// Notes that it ran or failed and nothing has to wait for it anymore.
    fn order_done(&self) {
        self.order.set(Order::Done);
        self.status.set(Status::Evaluated);
    }
}

/// Modules by the number of their script.
pub(super) type Modules = RefCell<FastMap<u32, Gc<Module>>>;
