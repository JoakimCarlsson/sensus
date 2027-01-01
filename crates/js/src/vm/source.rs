//! Running source text: scripts, `eval` and functions made from text.

use super::{Args, ErrorKind, Lexical, Vm};
use crate::code::{Compiled, Env, Mark, ScopeInfo, Script, Surroundings};
use crate::compiler::{Globals, Goal, Top, compile_program};
use crate::object::Obj;
use crate::shape::Attributes;
use crate::string::{Builder, Chars, JsStr};
use crate::symbol::Key;
use crate::syntax::arena::Arena;
use crate::syntax::lexer::SyntaxError;
use crate::syntax::parser::{Options, parse, parse_function};
use crate::value::{Result, Thrown, Value};
use gc::{Gc, Marker, Trace};
use std::cell::OnceCell;
use std::fmt::Write;
use std::rc::Rc;

/// The largest number of functions a stack trace shows.
const SHOWN_FRAMES: usize = 10;

/// `eval` when it is not called directly.
pub(crate) fn global_eval(vm: &Vm, args: &Args) -> Result {
    let Some(text) = vm.code_to_eval(args.get(0))? else {
        return Ok(args.get(0));
    };
    vm.check_evaluation()?;
    vm.eval(&text.to_wtf8(), None, None, Surroundings::default(), false)
}

/// A compiled script. What it holds must be kept alive by the native stack.
pub struct Program {
    /// What runs it.
    function: Obj,
    /// The names it declares.
    globals: Gc<Globals>,
}

impl Vm {
    /// Returns a source as a script with a number of its own.
    pub(super) fn new_script(&self, source: Vec<u8>, name: &str, first_line: u32) -> Rc<Script> {
        Rc::new(Script {
            mark: self.mark.borrow().clone(),
            alias: Script::alias_in(&source),
            source,
            name: name.to_owned(),
            first_line,
            places: OnceCell::new(),
            asks_arguments: OnceCell::new(),
            id: self.next_script.replace(self.next_script.get() + 1),
        })
    }

    /// Returns the mark of text the program that runs now makes a script of:
    /// its own, starting from the same address.
    pub fn text_mark(&self) -> Rc<Mark> {
        let Some(frame) = self.state.stack.frames().last() else {
            return self.mark.borrow().clone();
        };
        let script = &frame.code.template.script;
        if script.mark.base.is_some() {
            return Rc::clone(&script.mark);
        }
        Rc::new(Mark {
            base: Some(script.name.clone()),
            ..Mark::clone(&script.mark)
        })
    }

    /// Returns text a program made as a script with a mark.
    fn new_text_script(&self, source: &[u8], mark: &Rc<Mark>) -> Rc<Script> {
        self.marked(mark, || self.new_script(source.to_vec(), "<anonymous>", 1))
    }

    /// Fails because a source is not valid.
    pub(super) fn fail_syntax(&self, script: &Script, error: &SyntaxError) -> Thrown {
        if error.message == crate::syntax::parser::TOO_DEEP {
            return self.fail(ErrorKind::Range, &error.message);
        }
        let thrown = self.fail(ErrorKind::Syntax, &error.message);
        if let Some(object) = self.state.exception.get().as_object() {
            let (line, column) = script.position(error.at);
            let title = format!(
                "{}:{line}:{column}\nSyntaxError: {}",
                script.shown_name(),
                error.message
            );
            self.add_stack(object, &title);
        }
        thrown
    }

    /// Calls a function; the scripts that are read meanwhile carry a mark for
    /// the host.
    pub fn marked<R>(&self, mark: &Rc<Mark>, body: impl FnOnce() -> R) -> R {
        let before = self.mark.replace(Rc::clone(mark));
        let done = body();
        self.mark.replace(before);
        done
    }

    /// Runs a script in the current realm and returns the value of its last
    /// statement.
    ///
    /// # Errors
    ///
    /// Fails when the script is not valid or throws.
    pub fn run_script(&self, source: &[u8], name: &str) -> Result {
        self.run_script_at(source, name, 1)
    }

    /// Runs a script whose first line has another number than 1.
    ///
    /// # Errors
    ///
    /// Fails when the script is not valid or throws.
    pub fn run_script_at(&self, source: &[u8], name: &str, first_line: u32) -> Result {
        let program = self.read_script(source, name, first_line)?;
        self.run_program(&program)
    }

    /// Reports whether a source can be read as a script, without compiling it.
    pub fn is_script(&self, source: &[u8]) -> bool {
        let options = Options {
            stack_limit: self.stack_limit,
            ..Options::default()
        };
        parse(source, &Arena::default(), options).is_ok()
    }

    /// Compiles a script for the current realm.
    ///
    /// # Errors
    ///
    /// Fails when the script is not valid.
    pub fn read_script(&self, source: &[u8], name: &str, first_line: u32) -> Result<Program> {
        let script = self.new_script(source.to_vec(), name, first_line);
        let options = Options {
            stack_limit: self.stack_limit,
            ..Options::default()
        };
        let top = self.compile_source(&script, options, Goal::Script, None, false)?;
        let function = self.new_function(top.template, None);
        self.note_script(top.template);
        Ok(Program {
            function,
            globals: top.globals,
        })
    }

    /// Runs a compiled script.
    ///
    /// # Errors
    ///
    /// Fails when it throws.
    pub fn run_program(&self, program: &Program) -> Result {
        self.declare_globals(&program.globals)?;
        let this = self.realm().this();
        self.interpret(program.function, this, &[], Value::UNDEFINED)
    }

    /// Reads and compiles the top of a source. With `is_function` it must be
    /// one function expression.
    fn compile_source(
        &self,
        script: &Rc<Script>,
        options: Options,
        goal: Goal,
        scope: Option<Gc<ScopeInfo>>,
        is_function: bool,
    ) -> Result<Top> {
        let arena = Arena::default();
        let read = if is_function { parse_function } else { parse };
        let (program, names) = read(&script.source, &arena, options)
            .map_err(|error| self.fail_syntax(script, &error))?;
        let texts = names.into_texts();
        let surroundings = Surroundings {
            new_target: options.in_function,
            super_property: options.in_method,
            super_call: options.in_derived,
            no_arguments: options.in_field,
            is_module: options.is_module,
        };
        compile_program(
            self,
            &program,
            &texts,
            script.clone(),
            self.realm(),
            goal,
            scope,
            surroundings,
        )
        .map_err(|(message, _)| self.fail(ErrorKind::Syntax, &message))
    }

    /// Runs the source given to `eval`. A direct call has a scope.
    ///
    /// # Errors
    ///
    /// Fails when the source is not valid or throws.
    pub(super) fn eval(
        &self,
        source: &[u8],
        scope: Option<Gc<ScopeInfo>>,
        env: Option<Gc<Env>>,
        around: Surroundings,
        strict: bool,
    ) -> Result {
        self.check_stack()?;
        let mut private_names = Vec::new();
        let mut next = scope;
        while let Some(info) = next {
            for binding in &info.bindings {
                let name = binding.name.display();
                if name.starts_with('#') {
                    private_names.push(name.into_bytes());
                }
            }
            next = info.parent;
        }
        let private_names: Vec<&[u8]> = private_names.iter().map(Vec::as_slice).collect();
        let options = Options {
            is_eval: true,
            strict,
            in_function: around.new_target,
            in_method: around.super_property,
            in_derived: around.super_call,
            in_field: around.no_arguments,
            private_names: &private_names,
            stack_limit: self.stack_limit,
            ..Options::default()
        };
        let script = self.new_text_script(source, &self.text_mark());
        let top = self.compile_source(&script, options, Goal::Eval, scope, false)?;
        self.declare_eval(&top.globals)?;
        let function = self.new_function(top.template, env);
        self.note_script(top.template);
        let this = self.realm().this();
        self.interpret(function, this, &[], Value::UNDEFINED)
    }

    /// Returns the source an object vouches for, as the host knows it.
    pub fn vouched_code(&self, value: Value) -> Option<Value> {
        let host = self.host.borrow().clone();
        host.and_then(|host| host.code_of(self, value))
    }

    /// Asks the host whether text may become a program.
    ///
    /// # Errors
    ///
    /// Fails when it may not.
    pub fn check_compile(&self, text: Value, is_trusted: bool, sink: &str) -> Result<()> {
        let host = self.host.borrow().clone();
        match host {
            Some(host) => host.check_compile(self, text, is_trusted, sink),
            None => Ok(()),
        }
    }

    /// Returns the source `eval` is to run for its argument, or nothing if the
    /// argument is returned as it is.
    ///
    /// # Errors
    ///
    /// Fails when the host does not allow it.
    pub(super) fn code_to_eval(&self, value: Value) -> Result<Option<JsStr>> {
        let (code, is_trusted) = match self.vouched_code(value) {
            Some(code) => (code, true),
            None => (value, false),
        };
        let Some(text) = code.as_string() else {
            return Ok(None);
        };
        self.check_compile(code, is_trusted, "eval")?;
        Ok(Some(text))
    }

    /// Checks the text given to a constructor of functions, whose parts must be
    /// valid on their own.
    ///
    /// # Errors
    ///
    /// Fails when they are not.
    pub fn check_code(&self, prefix: &str, params: Chars, body: Chars) -> Result<()> {
        let parts = [("", Some(params), None), ("", None, Some(body))];
        for (_, params, body) in parts {
            let mut text = Builder::with_capacity(64);
            text.push_text(prefix);
            text.push_text(" anonymous(");
            if let Some(params) = params {
                text.push_chars(params);
            }
            text.push_text("\n) {\n");
            if let Some(body) = body {
                text.push_chars(body);
            }
            text.push_text("\n}");
            let script = self.new_script(text.build(&self.heap).to_wtf8(), "<anonymous>", 1);
            let options = Options {
                stack_limit: self.stack_limit,
                ..Options::default()
            };
            let arena = Arena::default();
            parse_function(&script.source, &arena, options)
                .map_err(|error| self.fail_syntax(&script, &error))?;
        }
        Ok(())
    }

    /// Returns the function whose source is given.
    ///
    /// # Errors
    ///
    /// Fails when the source is something else.
    pub fn new_function_from(&self, source: &[u8], mark: &Rc<Mark>) -> Result {
        let script = self.new_text_script(source, mark);
        let options = Options {
            stack_limit: self.stack_limit,
            ..Options::default()
        };
        let top = self.compile_source(&script, options, Goal::Script, None, true)?;
        let function = self.new_function(top.template, None);
        self.note_script(top.template);
        self.interpret(function, Value::UNDEFINED, &[], Value::UNDEFINED)
    }

    /// Fails because a global name is taken.
    fn fail_clash(&self, key: Key) -> Thrown {
        let message = format!("Identifier '{}' has already been declared", key.display());
        self.fail(ErrorKind::Syntax, &message)
    }

    /// Fails unless functions and variables can be added to the global object.
    fn check_globals(&self, globals: &Globals) -> Result<()> {
        let global = self.realm().global;
        let can_extend = self.can_extend(global)?;
        for key in &globals.functions {
            let fits = match self.own_property(global, *key)? {
                None => can_extend,
                Some(own) => {
                    let attributes = own.attributes;
                    attributes.is_configurable()
                        || (attributes.is_writable() && attributes.is_enumerable())
                }
            };
            if !fits {
                let message = format!("Cannot redefine global function '{}'", key.display());
                return Err(self.fail(ErrorKind::Type, &message));
            }
        }
        for key in &globals.vars {
            if !can_extend && self.own_property(global, *key)?.is_none() {
                let message = format!("Cannot define global variable '{}'", key.display());
                return Err(self.fail(ErrorKind::Type, &message));
            }
        }
        Ok(())
    }

    /// Adds variables to the global object unless they exist.
    fn add_globals(&self, globals: &Globals, attributes: Attributes) -> Result<()> {
        let realm = self.realm();
        let global = realm.global;
        let is_lexical = |key: &Key| realm.lexicals.borrow().contains_key(key);
        let hoisted = globals.hoisted.iter().filter(|key| !is_lexical(key));
        for key in globals.vars.iter().chain(hoisted) {
            if self.own_property(global, *key)?.is_none() && self.can_extend(global)? {
                self.put(global, *key, Value::UNDEFINED, attributes);
            }
        }
        Ok(())
    }

    /// Declares the global variables of a script.
    fn declare_globals(&self, globals: &Globals) -> Result<()> {
        let realm = self.realm();
        let is_lexical = |key: &Key| realm.lexicals.borrow().contains_key(key);
        for (key, _) in &globals.lexicals {
            let own = self.own_property(realm.global, *key)?;
            if is_lexical(key) || own.is_some_and(|own| !own.attributes.is_configurable()) {
                return Err(self.fail_clash(*key));
            }
        }
        let mut vars = globals.functions.iter().chain(&globals.vars);
        if let Some(key) = vars.find(|key| is_lexical(key)) {
            return Err(self.fail_clash(*key));
        }
        self.check_globals(globals)?;
        let fixed = Attributes::ALL.without(Attributes::CONFIGURABLE);
        self.add_globals(globals, fixed)?;
        for (key, is_constant) in &globals.lexicals {
            let lexical = Lexical {
                value: Value::EMPTY,
                is_constant: *is_constant,
            };
            realm.lexicals.borrow_mut().insert(*key, lexical);
            self.epoch.set(self.epoch.get().wrapping_add(1));
        }
        Ok(())
    }

    /// Declares the global variables of a source given to `eval`.
    fn declare_eval(&self, globals: &Globals) -> Result<()> {
        let realm = self.realm();
        let is_lexical = |key: &Key| realm.lexicals.borrow().contains_key(key);
        let mut vars = globals.functions.iter().chain(&globals.vars);
        if let Some(key) = vars.find(|key| is_lexical(key)) {
            return Err(self.fail_clash(*key));
        }
        self.check_globals(globals)?;
        self.add_globals(globals, Attributes::ALL)
    }

    /// Returns where the running functions are, the last one first.
    pub fn places(&self) -> Vec<Place> {
        let frames = self.state.stack.frames().iter().rev();
        let frames = frames.filter(|frame| frame.code.template.script.name != "native");
        frames
            .take(SHOWN_FRAMES)
            .map(|frame| Place {
                code: frame.code,
                next: frame.next,
                is_new: !frame.instance.is_empty(),
                this: unsafe { self.state.stack.register(frame.base).read() },
            })
            .collect()
    }
}

/// A place in a function that runs or ran.
#[derive(Clone, Copy)]
pub struct Place {
    /// The function.
    code: Gc<Compiled>,
    /// The next instruction.
    next: usize,
    /// Whether it was called with `new`.
    is_new: bool,
    /// What `this` was.
    this: Value,
}

unsafe impl Trace for Place {
    fn trace(&self, marker: &mut Marker) {
        self.code.trace(marker);
        self.this.trace(marker);
    }
}

impl Place {
    /// Returns the class of the object the function was called on, if it was
    /// called as a method.
    fn receiver(&self, vm: &Vm) -> Option<String> {
        let this = self.this.as_object()?;
        let is_method = !self.is_new
            && !matches!(
                this.kind(),
                crate::value::Kind::Outer | crate::value::Kind::Proxy
            );
        let is_global = || this == vm.realm().global;
        (is_method && !is_global()).then(|| vm.class_name(this))
    }

    /// Returns the name of the function, the script, and the line and column,
    /// which count from 1.
    pub fn describe(&self) -> (String, Rc<Script>, u32, u32) {
        let template = self.code.template;
        let offset = self.code.offset(self.next.saturating_sub(1) as u32);
        let (line, column) = template.script.position(offset);
        let name = template.name.display();
        (name, template.script.clone(), line, column)
    }

    /// Returns places as text, one per line.
    pub fn list(vm: &Vm, places: &[Place]) -> String {
        let mut text = String::new();
        for place in places {
            let (name, script, line, column) = place.describe();
            let at = format!("{}:{line}:{column}", script.shown_name());
            let class = place.receiver(vm);
            let _ = if let Some(class) = class {
                let name = if name.is_empty() {
                    "<anonymous>"
                } else {
                    &name
                };
                match name.starts_with(&class) {
                    true => write!(text, "\n    at {name} ({at})"),
                    false => write!(text, "\n    at {class}.{name} ({at})"),
                }
            } else if name.is_empty() {
                write!(text, "\n    at {at}")
            } else if place.is_new {
                write!(text, "\n    at new {name} ({at})")
            } else {
                write!(text, "\n    at {name} ({at})")
            };
        }
        text
    }
}
