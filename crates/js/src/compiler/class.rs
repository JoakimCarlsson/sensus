//! Compiling classes.

use super::{Compiler, NONE, Naming, Reg, Result, surroundings};
use crate::code::{Code, Compiled, Op, ScopeUse, Template, method};
use crate::symbol::Key;
use crate::syntax::ast::{self, Class, FunctionKind, MemberKind, VariableKind};
use crate::syntax::names::known;
use crate::value::Value;
use gc::Gc;
use std::cell::Cell;

impl<'u, 'v, 'a> Compiler<'u, 'v, 'a> {
    /// Makes a class. `naming` is for one without a name.
    pub(super) fn class(&mut self, class: &'a Class<'a>, to: Reg, naming: Naming) -> Result {
        let free = self.next;
        let strict = std::mem::replace(&mut self.strict, true);
        let at = self.at;
        self.open_with(class.scope.variables, ScopeUse::Plain, false, |variable| {
            variable.captured.then_some(NONE)
        });
        for variable in class.scope.variables {
            if variable.kind == VariableKind::Private {
                let free = self.next;
                let register = self.temp();
                let number = self.name_constant(variable.name);
                self.emit_wide(Code::NewPrivateName, 0, register, number as i32);
                self.initialize(variable.name, register)?;
                self.next = free;
            }
        }
        let constructor = self.temps(2);
        let proto = constructor + 1;
        if let Some(heritage) = class.heritage {
            self.to(heritage, proto)?;
        }
        let name = match (class.name, naming) {
            (Some(name), _) => Some(self.unit.key(name)),
            (None, Naming::Key(key)) => Some(key),
            _ => None,
        };
        let template = match class.constructor {
            Some(function) => {
                let number = self.add_template(function, name, false)?;
                let template = self.templates[number as usize];
                unsafe {
                    (*template.as_ptr()).start = class.start;
                    (*template.as_ptr()).end = class.end;
                }
                number
            }
            None => self.default_constructor(class, name)?,
        };
        let Ok(template) = u16::try_from(template) else {
            return self.fail("Function is too large");
        };
        self.at = at;
        let env = self.env();
        let extends = class.heritage.is_some().into();
        self.emit(Code::NewClass, extends, constructor, template, env);
        if let (None, Naming::Register(key)) = (class.name, naming) {
            self.emit(Code::SetName, 0, constructor, key, 0);
        }
        for member in class.members {
            let free = self.next;
            let object = if member.is_static { constructor } else { proto };
            let is_private = matches!(member.key, ast::Key::Private(_));
            let (object, scope) = if is_private && !member.is_static {
                (constructor, method::INSTANCE)
            } else {
                (object, 0)
            };
            match member.kind {
                MemberKind::Method(function) => {
                    self.define_method(object, &member.key, function, scope)?;
                }
                MemberKind::Getter(function) => {
                    self.define_method(object, &member.key, function, scope | method::GETTER)?;
                }
                MemberKind::Setter(function) => {
                    self.define_method(object, &member.key, function, scope | method::SETTER)?;
                }
                MemberKind::FieldKey(name) => {
                    let register = self.temp();
                    self.key(&member.key, register)?;
                    self.initialize(name, register)?;
                }
            }
            self.next = free;
        }
        if let Some(name) = class.name {
            self.initialize(name, constructor)?;
        }
        if let Some(fields) = class.fields {
            let function = self.temp();
            self.initializer(fields, function, proto)?;
            self.emit(Code::SetFields, 0, constructor, function, 0);
        }
        if let Some(fields) = class.static_fields {
            let start = self.temps(2);
            self.initializer(fields, start, constructor)?;
            self.copy(start + 1, constructor);
            self.emit(Code::Call, 0, start, start, 0);
        }
        self.close();
        self.strict = strict;
        self.copy(to, constructor);
        self.next = free;
        Ok(())
    }

    /// Makes the function that runs initializers.
    fn initializer(&mut self, fields: &'a ast::Function<'a>, to: Reg, home: Reg) -> Result {
        let number = self.add_template(fields, None, true)?;
        self.make(number, to);
        self.emit(Code::SetHome, 0, to, home, 0);
        Ok(())
    }

    /// Makes the constructor of a class that has none.
    fn default_constructor(&mut self, class: &Class<'a>, name: Option<Key>) -> Result<u32> {
        let is_derived = class.heritage.is_some();
        let kind = if is_derived {
            FunctionKind::DerivedConstructor
        } else {
            FunctionKind::Constructor
        };
        let unit = self.unit;
        let template: Gc<Template> = unit.vm.heap.alloc(Template {
            code: Cell::new(None),
            name: name.unwrap_or_else(|| unit.key(known::EMPTY)),
            kind,
            is_async: false,
            is_generator: false,
            strict: true,
            is_named_expression: false,
            is_default_constructor: true,
            length: 0,
            script: unit.script.clone(),
            start: class.start,
            end: class.end,
            read_from: class.start,
            scope: self.info(),
            surroundings: surroundings(kind, self.surroundings),
            realm: unit.realm,
            instance_slots: Cell::new(4),
        });
        let op = |code, x, a, b, c| Op { code, x, a, b, c };
        let ops = if is_derived {
            vec![
                op(Code::LoadCallee, 0, 1, 0, 0),
                op(Code::SuperConstructor, 0, 2, 1, 0),
                op(Code::LoadNewTarget, 0, 3, 0, 0),
                op(Code::RestArguments, 0, 4, 0, 0),
                op(Code::NewWithArray, 1, 0, 2, 0),
                op(Code::RunFields, 0, 0, 1, 0),
                op(Code::Return, 0, 0, 0, 0),
            ]
        } else {
            vec![
                op(Code::LoadCallee, 0, 1, 0, 0),
                op(Code::RunFields, 0, 0, 1, 0),
                Op::wide(Code::LoadSmall, 0, 1, Value::UNDEFINED.bits() as i32),
                op(Code::Return, 0, 1, 0, 0),
            ]
        };
        let code = unit.vm.heap.alloc(Compiled {
            ops,
            constants: Vec::new(),
            caches: Vec::new(),
            handlers: Vec::new(),
            templates: Vec::new(),
            scopes: Vec::new(),
            parts: Vec::new(),
            positions: Vec::new(),
            registers: 5,
            locals: 1,
            params: 0,
            needs_arguments: is_derived,
            template,
        });
        template.code.set(Some(code));
        self.keep_template(template)
    }
}
