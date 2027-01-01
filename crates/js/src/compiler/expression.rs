//! Compiling expressions.

use super::{Check, Compiler, Exit, Found, Label, NONE, Naming, Place, Reg, Result};
use crate::bigint::BigInt;
use crate::code::{Code, TemplateParts, method};
use crate::symbol::Key;
use crate::syntax::ast::bare;
use crate::syntax::ast::{
    self, AssignOp, BinaryOp, Expr, ExprKind, Item, LogicalOp, Pattern, Property, Quasi, UnaryOp,
};
use crate::syntax::names::{Name, known};
use crate::value::Value;
use crate::vm::ErrorKind;
use std::cell::Cell;

/// Reports whether evaluating an expression surely runs nothing else.
fn is_still(expr: &Expr) -> bool {
    matches!(
        bare(expr).kind,
        ExprKind::Number(_)
            | ExprKind::String(_)
            | ExprKind::BigInt(_)
            | ExprKind::Boolean(_)
            | ExprKind::Null
            | ExprKind::This
            | ExprKind::Ident(_)
            | ExprKind::Regex(..)
            | ExprKind::Function(_)
    )
}

/// Something that can be read and assigned to, whose parts are evaluated.
pub(super) enum Reference {
    /// A variable. If a register is given, it holds the object of a `with` that
    /// has the variable, or `undefined`.
    Variable(Name, Found, Option<Reg>),
    /// A property with a known key of the object in a register.
    Property(Reg, Key),
    /// A property whose object and key are in registers.
    Index(Reg, Reg),
    /// A property of `super`: neighbouring registers for the object methods
    /// look for it in, the key, `this` and a value.
    Super(Reg),
    /// A private name, whose object and name are in registers.
    Private(Reg, Reg),
    /// A call, which cannot be assigned to.
    Invalid,
}

/// Reports whether evaluating an expression may change a variable in a register
/// of the same function. Says so for expressions nested deeper than `depth`.
pub(super) fn may_assign(expr: &Expr, depth: u32) -> bool {
    let Some(depth) = depth.checked_sub(1) else {
        return true;
    };
    let any = |exprs: &[Expr]| exprs.iter().any(|expr| may_assign(expr, depth));
    let items = |items: &[Item]| {
        items.iter().any(|item| match item {
            Item::Hole => false,
            Item::One(expr) | Item::Spread(expr) => may_assign(expr, depth),
        })
    };
    match expr.kind {
        ExprKind::Number(_)
        | ExprKind::String(_)
        | ExprKind::BigInt(_)
        | ExprKind::Boolean(_)
        | ExprKind::Null
        | ExprKind::This
        | ExprKind::Ident(_)
        | ExprKind::Regex(..)
        | ExprKind::Function(_)
        | ExprKind::SuperMember(_)
        | ExprKind::NewTarget
        | ExprKind::ImportMeta => false,
        ExprKind::Paren(inner)
        | ExprKind::Unary(_, inner)
        | ExprKind::Member(inner, ..)
        | ExprKind::PrivateMember(inner, ..)
        | ExprKind::Chain(inner)
        | ExprKind::PrivateIn(_, inner)
        | ExprKind::SuperIndex(inner)
        | ExprKind::Await(inner) => may_assign(inner, depth),
        ExprKind::Binary(_, a, b) | ExprKind::Logical(_, a, b) | ExprKind::Index(a, b, ..) => {
            may_assign(a, depth) || may_assign(b, depth)
        }
        ExprKind::Conditional(a, b, c) => {
            may_assign(a, depth) || may_assign(b, depth) || may_assign(c, depth)
        }
        ExprKind::Call { callee, args, .. } => may_assign(callee, depth) || items(args),
        ExprKind::New(callee, args) => may_assign(callee, depth) || items(args),
        ExprKind::Array(list) => items(list),
        ExprKind::Template(_, values) => any(values),
        ExprKind::Sequence(list) => any(list),
        _ => true,
    }
}

/// Reports whether compiling an expression touches the register for its result
/// only at the very end.
fn writes_last(expr: &Expr) -> bool {
    matches!(
        bare(expr).kind,
        ExprKind::Number(_)
            | ExprKind::String(_)
            | ExprKind::Boolean(_)
            | ExprKind::Null
            | ExprKind::Binary(..)
            | ExprKind::Call { .. }
            | ExprKind::New(..)
            | ExprKind::Member(..)
            | ExprKind::Index(..)
            | ExprKind::Function(_)
            | ExprKind::Await(_)
    )
}

/// Returns the instruction for an operator with two operands.
fn binary_code(op: BinaryOp) -> Code {
    match op {
        BinaryOp::Add => Code::Add,
        BinaryOp::Sub => Code::Sub,
        BinaryOp::Mul => Code::Mul,
        BinaryOp::Div => Code::Div,
        BinaryOp::Mod => Code::Mod,
        BinaryOp::Exp => Code::Exp,
        BinaryOp::ShiftLeft => Code::ShiftLeft,
        BinaryOp::ShiftRight => Code::ShiftRight,
        BinaryOp::ShiftRightUnsigned => Code::ShiftRightUnsigned,
        BinaryOp::BitAnd => Code::BitAnd,
        BinaryOp::BitOr => Code::BitOr,
        BinaryOp::BitXor => Code::BitXor,
        BinaryOp::Equal => Code::Equal,
        BinaryOp::NotEqual => Code::NotEqual,
        BinaryOp::StrictEqual => Code::StrictEqual,
        BinaryOp::StrictNotEqual => Code::StrictNotEqual,
        BinaryOp::Less => Code::Less,
        BinaryOp::LessEqual => Code::LessEqual,
        BinaryOp::Greater => Code::Greater,
        BinaryOp::GreaterEqual => Code::GreaterEqual,
        BinaryOp::Instanceof => Code::Instanceof,
        BinaryOp::In => Code::In,
    }
}

/// Returns the value of a literal that is a small integer.
fn small_int(expr: &Expr) -> Option<i16> {
    match bare(expr).kind {
        ExprKind::Number(number) if number.trunc() == number && number.abs() < 32768.0 => {
            (number != 0.0 || number.is_sign_positive()).then_some(number as i16)
        }
        _ => None,
    }
}

/// Returns the offset that errors about reading an expression name: that of the
/// last name or index of a property.
fn place(expr: &Expr) -> u32 {
    match expr.kind {
        ExprKind::Member(.., at) | ExprKind::PrivateMember(.., at) => at,
        ExprKind::Index(.., at) => at,
        _ => expr.at,
    }
}

impl<'u, 'v, 'a> Compiler<'u, 'v, 'a> {
    /// Evaluates an expression into any register, perhaps that of a variable.
    pub(super) fn any(&mut self, expr: &Expr<'a>) -> Result<Reg> {
        match bare(expr).kind {
            ExprKind::Ident(name) => {
                if let Some(register) = self.direct(name) {
                    return Ok(register);
                }
            }
            ExprKind::This => {
                if let Some(register) = self.direct(known::THIS) {
                    return Ok(register);
                }
            }
            ExprKind::Assign(op, target, value) => {
                self.at = expr.at;
                return self.assignment(op, target, value);
            }
            _ => {}
        }
        let to = self.temp();
        self.to(expr, to)?;
        Ok(to)
    }

    /// Evaluates an expression into a register that stays the same while others
    /// are evaluated.
    fn stable(&mut self, expr: &Expr<'a>, later: &[&Expr<'a>]) -> Result<Reg> {
        let is_variable = matches!(bare(expr).kind, ExprKind::Ident(_) | ExprKind::Assign(..));
        if is_variable && later.iter().any(|later| may_assign(later, 8)) {
            let to = self.temp();
            self.to(expr, to)?;
            return Ok(to);
        }
        self.any(expr)
    }

    /// Evaluates what a pattern takes apart into a register that stays the same
    /// while the parts are assigned, perhaps to the variable it came from.
    pub(super) fn source(&mut self, expr: &Expr<'a>) -> Result<Reg> {
        if matches!(bare(expr).kind, ExprKind::Ident(_) | ExprKind::Assign(..)) {
            let to = self.temp();
            self.to(expr, to)?;
            return Ok(to);
        }
        self.any(expr)
    }

    /// Evaluates an expression for its effects only.
    pub(super) fn discard(&mut self, expr: &Expr<'a>) -> Result {
        let free = self.next;
        let inner = bare(expr);
        match inner.kind {
            ExprKind::Update {
                increment, target, ..
            } => {
                self.at = inner.at;
                self.update(increment, true, target, None)?;
            }
            ExprKind::Sequence(list) => list.iter().try_for_each(|expr| self.discard(expr))?,
            ExprKind::Logical(op, left, right) if op != LogicalOp::Coalesce => {
                let mut label = Label::default();
                self.jump_if(left, op == LogicalOp::Or, &mut label)?;
                self.discard(right)?;
                self.land_all(label)?;
            }
            _ => {
                self.any(expr)?;
            }
        }
        self.next = free;
        Ok(())
    }

    /// Returns the name a function gets from what it is assigned to.
    pub(super) fn naming(&self, pattern: &Pattern<'a>) -> Naming {
        match pattern {
            Pattern::Ident(name, _) => Naming::Key(self.unit.key(*name)),
            _ => Naming::Nothing,
        }
    }

    /// Evaluates an expression into a register; a function without a name gets
    /// one.
    pub(super) fn named(&mut self, expr: &Expr<'a>, to: Reg, name: Naming) -> Result {
        self.at = expr.at;
        match (bare(expr).kind, name) {
            (ExprKind::Function(function), Naming::Key(key)) if function.name.is_none() => {
                self.new_function(function, to, Some(key))
            }
            (ExprKind::Function(function), Naming::Register(key)) if function.name.is_none() => {
                self.new_function(function, to, None)?;
                self.emit(Code::SetName, 0, to, key, 0);
                Ok(())
            }
            (ExprKind::Class(class), _) if class.name.is_none() => self.class(class, to, name),
            _ => self.to(expr, to),
        }
    }

    /// Returns the key a number stands for.
    pub(super) fn number_key(&self, number: f64) -> Key {
        let vm = self.unit.vm;
        let text = crate::number::to_string(number);
        vm.atoms.key(
            &vm.heap,
            crate::string::Str::latin1(&vm.heap, text.as_bytes()),
        )
    }

    /// Makes a cache for the key of a property, or returns nothing for an index or
    /// if the function has too many of them, so that the key goes into a register.
    fn property_cache(&mut self, key: Key) -> Option<u16> {
        match key.as_index() {
            Some(_) => None,
            None => self.short_cache(key),
        }
    }

    /// Defines a property with a known key.
    pub(super) fn define(&mut self, object: Reg, key: Key, value: Reg) {
        if let Some(cache) = self.property_cache(key) {
            self.emit(Code::DefineProp, 0, object, value, cache);
        } else {
            let free = self.next;
            let register = self.temp();
            self.load_key(register, key);
            self.emit(Code::DefineIndex, 0, object, register, value);
            self.next = free;
        }
    }

    /// Puts a key into a register.
    pub(super) fn load_key(&mut self, to: Reg, key: Key) {
        let value = match key.as_index() {
            Some(index) => Value::from(index),
            None => key.to_value(&self.unit.vm.heap),
        };
        self.load(to, value);
    }

    /// Evaluates the key of a property into a register.
    pub(super) fn key(&mut self, key: &ast::Key<'a>, to: Reg) -> Result {
        match key {
            ast::Key::Name(name) => {
                let key = self.unit.key(*name);
                self.load_key(to, key);
            }
            ast::Key::Number(number) => {
                let key = self.number_key(*number);
                self.load_key(to, key);
            }
            ast::Key::Computed(expr) => {
                self.to(expr, to)?;
                self.emit(Code::ToKey, 0, to, to, 0);
            }
            ast::Key::Private(name) => self.read(*name, to, false)?,
        }
        Ok(())
    }

    /// Returns a key known from the source.
    pub(super) fn known_key(&self, key: &ast::Key<'a>) -> Option<Key> {
        match key {
            ast::Key::Name(name) => Some(self.unit.key(*name)),
            ast::Key::Number(number) => Some(self.number_key(*number)),
            ast::Key::Computed(expr) => match bare(expr).kind {
                ExprKind::String(name) => Some(self.unit.key(name)),
                ExprKind::Number(number) => Some(self.number_key(number)),
                _ => None,
            },
            ast::Key::Private(_) => None,
        }
    }

    /// Reads a property with a known key.
    pub(super) fn get(&mut self, to: Reg, object: Reg, key: Key) {
        let Some(cache) = self.property_cache(key) else {
            let free = self.next;
            let register = self.temp();
            self.load_key(register, key);
            self.emit(Code::GetIndex, 0, to, object, register);
            self.next = free;
            return;
        };
        let code = if key == self.unit.key(known::LENGTH) {
            Code::GetLength
        } else {
            Code::GetProp
        };
        self.emit(code, 0, to, object, cache);
    }

    /// Evaluates an expression into a register.
    pub(super) fn to(&mut self, expr: &Expr<'a>, to: Reg) -> Result {
        let free = self.next;
        self.at = expr.at;
        match expr.kind {
            ExprKind::Number(number) => self.load(to, Value::number(number)),
            ExprKind::String(name) => {
                let value = if self.unit.texts[name.0 as usize].len() < 32 {
                    self.key_value(name)
                } else {
                    self.unit.string(name).into()
                };
                let value = if value.is_string() {
                    value
                } else {
                    self.unit.string(name).into()
                };
                self.load(to, value);
            }
            ExprKind::BigInt(name) => {
                let value = BigInt::from_literal(&self.unit.vm.heap, &self.unit.display(name));
                self.load(to, value);
            }
            ExprKind::Boolean(value) => self.load(to, Value::bool(value)),
            ExprKind::Null => self.load(to, Value::NULL),
            ExprKind::This => self.read(known::THIS, to, false)?,
            ExprKind::Ident(name) => self.ident(name, to)?,
            ExprKind::Regex(pattern, flags) => {
                let pattern = self.unit.string(pattern).into();
                let flags = self.unit.string(flags).into();
                let both = self.temps(2);
                self.load(both, pattern);
                self.load(both + 1, flags);
                self.emit(Code::NewRegExp, 0, to, both, 0);
            }
            ExprKind::Template(quasis, values) => self.template(quasis, values, to)?,
            ExprKind::Tagged(callee, quasis, values) => self.tagged(callee, quasis, values, to)?,
            ExprKind::Array(items) => {
                let array = self.temp();
                self.array(items, array)?;
                self.copy(to, array);
            }
            ExprKind::Object(properties) => {
                let object = self.temp();
                self.object(properties, object)?;
                self.copy(to, object);
            }
            ExprKind::Function(function) => self.new_function(function, to, None)?,
            ExprKind::Class(class) => self.class(class, to, Naming::Nothing)?,
            ExprKind::Unary(op, operand) => self.unary(op, operand, to)?,
            ExprKind::Update {
                increment,
                prefix,
                target,
            } => self.update(increment, prefix, target, Some(to))?,
            ExprKind::Binary(op, left, right) => self.binary(op, left, right, to)?,
            ExprKind::Logical(op, left, right) => {
                let result = self.temp();
                self.to(left, result)?;
                let end = self.short_circuit(op, result);
                self.to(right, result)?;
                self.land(end)?;
                self.copy(to, result);
            }
            ExprKind::Assign(op, target, value) => {
                let register = self.assignment(op, target, value)?;
                self.copy(to, register);
            }
            ExprKind::Conditional(test, yes, no) => {
                let result = self.temp();
                let mut other = Label::default();
                self.jump_if(test, false, &mut other)?;
                self.to(yes, result)?;
                let end = self.jump(Code::Jump, 0);
                self.land_all(other)?;
                self.to(no, result)?;
                self.land(end)?;
                self.copy(to, result);
            }
            ExprKind::Call {
                callee,
                args,
                optional,
            } => self.call(expr, callee, args, optional, to)?,
            ExprKind::New(callee, args) => {
                let start = self.temps(2);
                self.callee(callee, start)?;
                self.copy(start + 1, start);
                let count = self.arguments(args)?;
                self.at = expr.at;
                match count {
                    Some(count) => self.emit(Code::New, 0, to, start, count),
                    None => self.emit(Code::NewWithArray, 0, to, start, 0),
                };
            }
            ExprKind::Member(object, name, optional, _) => {
                let object = self.any(object)?;
                self.leave_chain(object, optional);
                self.at = place(expr);
                let key = self.unit.key(name);
                self.get(to, object, key);
            }
            ExprKind::Index(object, index, optional, _) => {
                let object = self.stable(object, &[index])?;
                self.leave_chain(object, optional);
                self.at = place(expr);
                if let ExprKind::String(name) = bare(index).kind {
                    let key = self.unit.key(name);
                    self.get(to, object, key);
                } else {
                    let index = self.any(index)?;
                    self.at = place(expr);
                    self.emit(Code::GetIndex, 0, to, object, index);
                }
            }
            ExprKind::PrivateMember(object, name, optional, _) => {
                let object = self.any(object)?;
                self.leave_chain(object, optional);
                let key = self.private_name(name)?;
                self.at = place(expr);
                self.emit(Code::GetPrivate, 0, to, object, key);
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                let start = self.super_reference(expr)?;
                self.emit(Code::GetSuper, 0, to, start, 0);
            }
            ExprKind::SuperCall(args) => self.super_call(args, to)?,
            ExprKind::Chain(inner) => {
                self.chains.push(Label::default());
                let result = self.temp();
                self.to(inner, result)?;
                self.end_chain(result, Value::UNDEFINED)?;
                self.copy(to, result);
            }
            ExprKind::PrivateIn(name, object) => {
                let object = self.any(object)?;
                let key = self.private_name(name)?;
                self.emit(Code::HasPrivate, 0, to, object, key);
            }
            ExprKind::Sequence(list) => {
                if let Some((last, others)) = list.split_last() {
                    others.iter().try_for_each(|expr| self.discard(expr))?;
                    self.to(last, to)?;
                }
            }
            ExprKind::Paren(inner) => self.to(inner, to)?,
            ExprKind::Yield(value) => {
                let register = self.temp();
                match value {
                    Some(value) => self.to(value, register)?,
                    None => self.load(register, Value::UNDEFINED),
                }
                self.at = expr.at;
                if self.is_async {
                    self.emit(Code::Await, 0, register, register, 0);
                }
                self.pause(to, register)?;
            }
            ExprKind::YieldAll(value) => self.yield_all(value, to)?,
            ExprKind::Await(value) => {
                let value = self.any(value)?;
                self.at = expr.at;
                self.emit(Code::Await, 0, to, value, 0);
            }
            ExprKind::NewTarget => self.read(known::NEW_TARGET, to, false)?,
            ExprKind::ImportMeta => {
                self.emit(Code::ImportMeta, 0, to, 0, 0);
            }
            ExprKind::ImportCall(phase, specifier, options) => {
                let later: Vec<&Expr> = options.into_iter().collect();
                let specifier = self.stable(specifier, &later)?;
                let options = match options {
                    Some(options) => self.any(options)?,
                    None => NONE,
                };
                self.emit(Code::Import, phase as u8, to, specifier, options);
            }
        }
        self.next = free;
        Ok(())
    }

    /// Reads a variable.
    fn ident(&mut self, name: Name, to: Reg) -> Result {
        if name == known::UNDEFINED {
            let found = self.resolve(name);
            if found.objects.is_empty() && matches!(found.place, Place::Global) {
                self.load(to, Value::UNDEFINED);
                return Ok(());
            }
        }
        self.read(name, to, false)
    }

    /// Returns a register with a private name.
    fn private_name(&mut self, name: Name) -> Result<Reg> {
        if let Some(register) = self.direct(name) {
            return Ok(register);
        }
        let register = self.temp();
        self.read(name, register, false)?;
        Ok(register)
    }

    /// Leaves the current optional chain if a register is `undefined` or `null`
    /// and `optional` is set.
    fn leave_chain(&mut self, register: Reg, optional: bool) {
        if optional {
            let jump = self.jump(Code::JumpIfNullish, register);
            if let Some(chain) = self.chains.last_mut() {
                chain.0.push(jump);
            }
        }
    }

    /// Ends an optional chain. When it was left early the result is `other`.
    fn end_chain(&mut self, result: Reg, other: Value) -> Result {
        let chain = self.chains.pop().unwrap_or_default();
        if chain.0.is_empty() {
            return Ok(());
        }
        let end = self.jump(Code::Jump, 0);
        self.land_all(chain)?;
        self.load(result, other);
        self.land(end)
    }

    /// Adds the jump that leaves out the second operand of an operator.
    fn short_circuit(&mut self, op: LogicalOp, left: Reg) -> usize {
        let code = match op {
            LogicalOp::And => Code::JumpIfNot,
            LogicalOp::Or => Code::JumpIf,
            LogicalOp::Coalesce => Code::JumpIfNotNullish,
        };
        self.jump(code, left)
    }

    /// Evaluates a template.
    fn template(&mut self, quasis: &[Quasi], values: &[Expr<'a>], to: Reg) -> Result {
        let start = self.next;
        let mut count = 0;
        let text = |this: &mut Self, quasi: &Quasi| {
            let name = quasi.cooked.unwrap_or(quasi.raw);
            if name != known::EMPTY {
                let register = this.temp();
                let value = this.unit.string(name).into();
                this.load(register, value);
                return 1;
            }
            0
        };
        count += text(self, &quasis[0]);
        for (at, value) in values.iter().enumerate() {
            let register = self.temp();
            self.to(value, register)?;
            let is_simple = matches!(
                bare(value).kind,
                ExprKind::Number(_) | ExprKind::String(_) | ExprKind::Template(..)
            );
            if at + 1 < values.len() && !is_simple {
                self.emit(Code::Concat, 0, register, register, 1);
            }
            count += 1;
            count += text(self, &quasis[at + 1]);
        }
        if count == 0 {
            let empty = self.unit.string(known::EMPTY).into();
            self.load(to, empty);
        } else {
            self.emit(Code::Concat, 0, to, start, count);
        }
        Ok(())
    }

    /// Calls a function with a template.
    fn tagged(
        &mut self,
        callee: &Expr<'a>,
        quasis: &[Quasi],
        values: &[Expr<'a>],
        to: Reg,
    ) -> Result {
        let start = self.temps(2);
        self.callee_with_this(callee, start)?;
        let at = self.at;
        let cooked = quasis
            .iter()
            .map(|quasi| match quasi.cooked {
                Some(name) => self.unit.string(name).into(),
                None => Value::UNDEFINED,
            })
            .collect();
        let raw = quasis.iter();
        let raw = raw
            .map(|quasi| self.unit.string(quasi.raw).into())
            .collect();
        self.parts.push(TemplateParts {
            cooked,
            raw,
            object: Cell::new(Value::UNDEFINED),
        });
        let number = self.parts.len() as i32 - 1;
        let register = self.temp();
        self.emit_wide(Code::TemplateObject, 0, register, number);
        for value in values {
            let register = self.temp();
            self.to(value, register)?;
        }
        self.at = at;
        self.emit(Code::Call, 0, to, start, values.len() as u16 + 1);
        Ok(())
    }

    /// Makes an array of a literal.
    fn array(&mut self, items: &[Item<'a>], array: Reg) -> Result {
        self.emit_wide(Code::NewArray, 0, array, items.len() as i32);
        for item in items {
            let free = self.next;
            match item {
                Item::Hole => {
                    self.emit(Code::PushHole, 0, array, 0, 0);
                }
                Item::One(expr) => {
                    let value = self.any(expr)?;
                    self.emit(Code::Push, 0, array, value, 0);
                }
                Item::Spread(expr) => {
                    let value = self.any(expr)?;
                    self.at = expr.at;
                    self.emit(Code::PushAll, 0, array, value, 0);
                }
            }
            self.next = free;
        }
        Ok(())
    }

    /// Makes an object of a literal.
    fn object(&mut self, properties: &[Property<'a>], object: Reg) -> Result {
        self.emit_wide(Code::NewObject, 0, object, properties.len() as i32);
        for property in properties {
            let free = self.next;
            match property {
                Property::Value(key, value) => {
                    if let Some(key) = self.known_key(key) {
                        let register = match bare(value).kind {
                            ExprKind::Ident(_) => self.any(value)?,
                            _ => {
                                let register = self.temp();
                                self.named(value, register, Naming::Key(key))?;
                                register
                            }
                        };
                        self.define(object, key, register);
                    } else {
                        let start = self.temps(2);
                        self.key(key, start)?;
                        self.named(value, start + 1, Naming::Register(start))?;
                        self.emit(Code::DefineIndex, 0, object, start, start + 1);
                    }
                }
                Property::Prototype(value) => {
                    let value = self.any(value)?;
                    self.emit(Code::SetProto, 0, object, value, 0);
                }
                Property::Spread(value) => {
                    let value = self.any(value)?;
                    self.emit(Code::CopyProps, 0, object, value, 0);
                }
                Property::Method(key, function) => {
                    self.define_method(object, key, function, method::ENUMERABLE)?;
                }
                Property::Getter(key, function) => {
                    let flags = method::ENUMERABLE | method::GETTER;
                    self.define_method(object, key, function, flags)?;
                }
                Property::Setter(key, function) => {
                    let flags = method::ENUMERABLE | method::SETTER;
                    self.define_method(object, key, function, flags)?;
                }
            }
            self.next = free;
        }
        Ok(())
    }

    /// Defines a method of an object or class.
    pub(super) fn define_method(
        &mut self,
        object: Reg,
        key: &ast::Key<'a>,
        function: &'a ast::Function<'a>,
        flags: u8,
    ) -> Result {
        let start = self.temps(2);
        self.key(key, start)?;
        let prefix = flags & (method::GETTER | method::SETTER);
        let name = match key {
            ast::Key::Private(name) => Some(self.unit.key(*name)),
            _ => self.known_key(key),
        };
        let name = name.filter(|_| prefix == 0);
        self.new_function(function, start + 1, name)?;
        if name.is_none() {
            self.emit(Code::SetName, prefix, start + 1, start, 0);
        }
        self.emit(Code::DefineMethod, flags, object, start, start + 1);
        Ok(())
    }

    /// Evaluates an operator with one operand.
    fn unary(&mut self, op: UnaryOp, operand: &Expr<'a>, to: Reg) -> Result {
        let code = match op {
            UnaryOp::Minus => {
                if let ExprKind::Number(number) = operand.kind {
                    self.load(to, Value::number(-number));
                    return Ok(());
                }
                Code::Negate
            }
            UnaryOp::Plus => Code::ToNumber,
            UnaryOp::Not => Code::Not,
            UnaryOp::BitNot => Code::BitNot,
            UnaryOp::Typeof => {
                if let ExprKind::Ident(name) = bare(operand).kind
                    && self.direct(name).is_none()
                {
                    self.read(name, to, true)?;
                    self.emit(Code::Typeof, 0, to, to, 0);
                    return Ok(());
                }
                Code::Typeof
            }
            UnaryOp::Void => {
                self.discard(operand)?;
                self.load(to, Value::UNDEFINED);
                return Ok(());
            }
            UnaryOp::Delete => return self.delete(operand, to),
        };
        let at = self.at;
        let operand = self.any(operand)?;
        self.at = at;
        self.emit(code, 0, to, operand, 0);
        Ok(())
    }

    /// Evaluates `delete`.
    fn delete(&mut self, operand: &Expr<'a>, to: Reg) -> Result {
        let strict = self.strict.into();
        match bare(operand).kind {
            ExprKind::Member(object, name, optional, _) => {
                let object = self.any(object)?;
                self.leave_chain(object, optional);
                let register = self.temp();
                let key = self.unit.key(name);
                self.load_key(register, key);
                self.emit(Code::Delete, strict, to, object, register);
            }
            ExprKind::Index(object, index, optional, _) => {
                let object = self.stable(object, &[index])?;
                self.leave_chain(object, optional);
                let index = self.any(index)?;
                self.emit(Code::Delete, strict, to, object, index);
            }
            ExprKind::Chain(inner) => {
                self.chains.push(Label::default());
                let result = self.temp();
                self.delete(inner, result)?;
                self.end_chain(result, Value::TRUE)?;
                self.copy(to, result);
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                self.super_reference(operand)?;
                self.throw(ErrorKind::Reference, "Unsupported reference to 'super'");
            }
            ExprKind::Ident(name) => {
                let found = self.resolve(name);
                let done = self.each_object(name, &found.objects, |this, object, key| {
                    let register = this.temp();
                    this.emit_wide(Code::LoadConst, 0, register, key.into());
                    this.emit(Code::Delete, 0, to, object, register);
                    Ok(())
                })?;
                if matches!(found.place, Place::Global) {
                    let number = self.name_constant(name);
                    self.emit_wide(Code::DeleteGlobal, 0, to, number as i32);
                } else {
                    self.load(to, Value::FALSE);
                }
                self.land_all(done)?;
            }
            _ => {
                self.discard(operand)?;
                self.load(to, Value::TRUE);
            }
        }
        Ok(())
    }

    /// Evaluates an operator with two operands.
    fn binary(&mut self, op: BinaryOp, left: &Expr<'a>, right: &Expr<'a>, to: Reg) -> Result {
        let at = self.at;
        let mut chain = vec![(op, right)];
        let mut first = left;
        while let ExprKind::Binary(op, left, right) = first.kind {
            chain.push((op, right));
            first = left;
        }
        let last = chain.len() - 1;
        let mut value = NONE;
        for (number, (op, right)) in chain.into_iter().rev().enumerate() {
            let free = self.next;
            if number == 0 {
                value = self.stable(first, &[right])?;
            }
            let short = small_int(right)
                .filter(|_| matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::BitAnd));
            let operand = match short {
                Some(_) => NONE,
                None => self.any(right)?,
            };
            self.at = at;
            self.next = free.max(if number == 0 { 0 } else { value + 1 });
            let target = if number == last { to } else { self.temp() };
            match (short, op) {
                (Some(int), BinaryOp::Add) => {
                    self.emit(Code::AddInt, 0, target, value, int as u16);
                }
                (Some(int), BinaryOp::Sub) => {
                    self.emit(Code::AddInt, 1, target, value, int as u16);
                }
                (Some(int), _) => {
                    self.emit(Code::AndInt, 0, target, value, int as u16);
                }
                (None, op) => {
                    self.emit(binary_code(op), 0, target, value, operand);
                }
            }
            value = target;
        }
        Ok(())
    }

    /// Jumps to a label if an expression is true or false, as `sense` says.
    pub(super) fn jump_if(&mut self, expr: &Expr<'a>, sense: bool, label: &mut Label) -> Result {
        let free = self.next;
        let expr = bare(expr);
        self.at = expr.at;
        match expr.kind {
            ExprKind::Unary(UnaryOp::Not, operand) => self.jump_if(operand, !sense, label)?,
            ExprKind::Boolean(value) => {
                if value == sense {
                    label.0.push(self.jump(Code::Jump, 0));
                }
            }
            ExprKind::Logical(op, left, right) if op != LogicalOp::Coalesce => {
                if (op == LogicalOp::Or) == sense {
                    self.jump_if(left, sense, label)?;
                    self.jump_if(right, sense, label)?;
                } else {
                    let mut skip = Label::default();
                    self.jump_if(left, !sense, &mut skip)?;
                    self.jump_if(right, sense, label)?;
                    self.land_all(skip)?;
                }
            }
            ExprKind::Binary(op, left, right) if !self.unit.long_jumps => {
                let (code, sense) = match op {
                    BinaryOp::Less => (Code::JumpLess, sense),
                    BinaryOp::LessEqual => (Code::JumpLessEqual, sense),
                    BinaryOp::Greater => (Code::JumpGreater, sense),
                    BinaryOp::GreaterEqual => (Code::JumpGreaterEqual, sense),
                    BinaryOp::StrictEqual => (Code::JumpStrictEqual, sense),
                    BinaryOp::StrictNotEqual => (Code::JumpStrictEqual, !sense),
                    BinaryOp::Equal => (Code::JumpEqual, sense),
                    BinaryOp::NotEqual => (Code::JumpEqual, !sense),
                    _ => {
                        let value = self.any(expr)?;
                        let code = if sense { Code::JumpIf } else { Code::JumpIfNot };
                        label.0.push(self.jump(code, value));
                        self.next = free;
                        return Ok(());
                    }
                };
                let left = self.stable(left, &[right])?;
                let right = self.any(right)?;
                self.at = expr.at;
                label
                    .0
                    .push(self.emit(code, (!sense).into(), left, right, 0));
            }
            _ => {
                let value = self.any(expr)?;
                let code = if sense { Code::JumpIf } else { Code::JumpIfNot };
                label.0.push(self.jump(code, value));
            }
        }
        self.next = free;
        Ok(())
    }

    /// Evaluates the parts of `super.a` or `super[a]`.
    fn super_reference(&mut self, expr: &Expr<'a>) -> Result<Reg> {
        let start = self.temps(4);
        self.read(known::THIS, start + 2, false)?;
        match bare(expr).kind {
            ExprKind::SuperMember(name) => {
                let key = self.unit.key(name);
                self.load_key(start + 1, key);
            }
            ExprKind::SuperIndex(index) => self.to(index, start + 1)?,
            _ => {}
        }
        self.read(known::HOME, start, false)?;
        self.emit(Code::SuperBase, 0, start, start, 0);
        Ok(start)
    }

    /// Evaluates the parts of something to assign to. Registers of variables
    /// are only used as they are if evaluating `later` cannot change them.
    pub(super) fn reference(&mut self, expr: &Expr<'a>, later: &[&Expr<'a>]) -> Result<Reference> {
        let expr = bare(expr);
        self.at = place(expr);
        let found = match expr.kind {
            ExprKind::Ident(name) => self.variable(name)?,
            ExprKind::Member(object, name, ..) => {
                let object = self.stable(object, later)?;
                Reference::Property(object, self.unit.key(name))
            }
            ExprKind::Index(object, index, ..) => {
                let mut all = vec![index];
                all.extend(later);
                let object = self.stable(object, &all)?;
                if let ExprKind::String(name) = bare(index).kind {
                    Reference::Property(object, self.unit.key(name))
                } else {
                    Reference::Index(object, self.stable(index, later)?)
                }
            }
            ExprKind::PrivateMember(object, name, ..) => {
                let object = self.stable(object, later)?;
                Reference::Private(object, self.private_name(name)?)
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                Reference::Super(self.super_reference(expr)?)
            }
            _ => {
                self.discard(expr)?;
                self.throw(ErrorKind::Reference, "Invalid left-hand side in assignment");
                Reference::Invalid
            }
        };
        self.at = match expr.kind {
            ExprKind::Member(object, ..)
            | ExprKind::PrivateMember(object, ..)
            | ExprKind::Index(object, ..) => place(object),
            _ => expr.at,
        };
        Ok(found)
    }

    /// Finds out which variable a name stands for before a value for it is
    /// evaluated.
    pub(super) fn variable(&mut self, name: Name) -> Result<Reference> {
        let mut found = self.resolve(name);
        let objects = std::mem::take(&mut found.objects);
        if objects.is_empty() {
            return Ok(Reference::Variable(name, found, None));
        }
        let register = self.temp();
        self.load(register, Value::UNDEFINED);
        let done = self.each_object(name, &objects, |this, object, _| {
            this.copy(register, object);
            Ok(())
        })?;
        self.land_all(done)?;
        Ok(Reference::Variable(name, found, Some(register)))
    }

    /// Reads what a reference stands for.
    fn read_reference(&mut self, reference: &Reference, to: Reg) -> Result {
        match reference {
            Reference::Variable(name, found, object) => {
                let Some(object) = *object else {
                    return self.read_place(*name, found, to, false);
                };
                let other = self.jump(Code::JumpIfNullish, object);
                let key = self.key_value(*name);
                let key = self.short_constant(key)?;
                self.emit(Code::GetBinding, self.strict.into(), to, object, key);
                let end = self.jump(Code::Jump, 0);
                self.land(other)?;
                self.read_place(*name, found, to, false)?;
                self.land(end)
            }
            Reference::Property(object, key) => {
                self.get(to, *object, *key);
                Ok(())
            }
            Reference::Index(object, key) => {
                self.emit(Code::GetIndex, 0, to, *object, *key);
                Ok(())
            }
            Reference::Super(start) => {
                self.emit(Code::GetSuper, 0, to, *start, 0);
                Ok(())
            }
            Reference::Private(object, key) => {
                self.emit(Code::GetPrivate, 0, to, *object, *key);
                Ok(())
            }
            Reference::Invalid => Ok(()),
        }
    }

    /// Assigns a register to what a reference stands for.
    pub(super) fn write_reference(&mut self, reference: &Reference, from: Reg) -> Result {
        let strict = self.strict.into();
        match reference {
            Reference::Variable(name, found, object) => {
                let Some(object) = *object else {
                    return self.write_place(*name, found, from, false);
                };
                let other = self.jump(Code::JumpIfNullish, object);
                let key = self.key_value(*name);
                let key = self.short_constant(key)?;
                self.emit(Code::SetBinding, strict, from, object, key);
                let end = self.jump(Code::Jump, 0);
                self.land(other)?;
                self.write_place(*name, found, from, false)?;
                self.land(end)?;
            }
            Reference::Property(object, key) => {
                if let Some(cache) = self.property_cache(*key) {
                    self.emit(Code::SetProp, strict, *object, from, cache);
                    return Ok(());
                }
                let free = self.next;
                let register = self.temp();
                self.load_key(register, *key);
                self.emit(Code::SetIndex, strict, *object, register, from);
                self.next = free;
            }
            Reference::Index(object, key) => {
                self.emit(Code::SetIndex, strict, *object, *key, from);
            }
            Reference::Super(start) => {
                self.copy(start + 3, from);
                self.emit(Code::SetSuper, strict, 0, *start, 0);
            }
            Reference::Private(object, key) => {
                self.emit(Code::SetPrivate, 0, *object, from, *key);
            }
            Reference::Invalid => {}
        }
        Ok(())
    }

    /// Evaluates an assignment. Returns the register of the value, whose
    /// temporary registers are still taken.
    pub(super) fn assignment(
        &mut self,
        op: AssignOp,
        target: &Pattern<'a>,
        value: &Expr<'a>,
    ) -> Result<Reg> {
        let at = self.at;
        let mut reference = match target {
            Pattern::Ident(name, _) => self.variable(*name)?,
            Pattern::Target(expr) => self.reference(expr, &[value])?,
            Pattern::Object { .. } | Pattern::Array { .. } => {
                let value = self.source(value)?;
                self.assign_pattern(target, value, None)?;
                return Ok(value);
            }
        };
        let own = match &reference {
            Reference::Variable(_, found, None)
                if found.check == Check::Nothing
                    && !found.kind.is_constant()
                    && found.kind != ast::VariableKind::FunctionName =>
            {
                match found.place {
                    Place::Register(register) => Some(register),
                    _ => None,
                }
            }
            _ => None,
        };
        let naming = self.naming(target);
        let known = match &reference {
            Reference::Variable(_, found, None)
                if op == AssignOp::Plain
                    && self.strict
                    && matches!(found.place, Place::Global)
                    && found.objects.is_empty()
                    && !is_still(value) =>
            {
                self.note_global(target)?
            }
            _ => None,
        };
        match op {
            AssignOp::Plain => {
                if let Some(own) = own.filter(|_| writes_last(value)) {
                    self.named(value, own, naming)?;
                    return Ok(own);
                }
                let register = match bare(value).kind {
                    ExprKind::Ident(_) => self.any(value)?,
                    _ => {
                        let register = self.temp();
                        self.named(value, register, naming)?;
                        register
                    }
                };
                self.at = at;
                if let Some((name, known)) = known {
                    self.check_global(name, known)?;
                }
                self.write_reference(&reference, register)?;
                Ok(register)
            }
            AssignOp::Binary(op) => {
                self.fix_key(&mut reference);
                let result = self.temp();
                let old = match own.filter(|_| !may_assign(value, 8)) {
                    Some(own) => own,
                    None => {
                        self.read_reference(&reference, result)?;
                        result
                    }
                };
                match small_int(value) {
                    Some(int) if matches!(op, BinaryOp::Add | BinaryOp::Sub) => {
                        let subtract = (op == BinaryOp::Sub).into();
                        let to = own.unwrap_or(result);
                        self.emit(Code::AddInt, subtract, to, old, int as u16);
                    }
                    _ => {
                        let value = self.any(value)?;
                        self.at = at;
                        self.emit(binary_code(op), 0, own.unwrap_or(result), old, value);
                    }
                }
                if let Some(own) = own {
                    return Ok(own);
                }
                self.write_reference(&reference, result)?;
                Ok(result)
            }
            AssignOp::Logical(op) => {
                self.fix_key(&mut reference);
                let result = self.temp();
                self.read_reference(&reference, result)?;
                let end = self.short_circuit(op, result);
                self.named(value, result, naming)?;
                self.write_reference(&reference, result)?;
                self.land(end)?;
                Ok(result)
            }
        }
    }

    /// Notes in a register whether there is the global variable something is
    /// about to be assigned to.
    fn note_global(&mut self, target: &Pattern<'a>) -> Result<Option<(Name, Reg)>> {
        let Pattern::Ident(name, _) = target else {
            return Ok(None);
        };
        let known = self.temp();
        let key = self.unit.key(*name);
        let cache = self.cache(key);
        self.emit_wide(Code::HasGlobal, 0, known, cache as i32);
        Ok(Some((*name, known)))
    }

    /// Fails unless there was a global variable, as a register says.
    fn check_global(&mut self, name: Name, known: Reg) -> Result {
        let skip = self.jump(Code::JumpIf, known);
        let message = format!("{} is not defined", self.unit.display(name));
        self.throw(crate::vm::ErrorKind::Reference, &message);
        self.land(skip)
    }

    /// Turns the key of a reference into one that can be used twice.
    fn fix_key(&mut self, reference: &mut Reference) {
        match reference {
            Reference::Index(object, key) => {
                let fixed = self.temp();
                self.emit(Code::ToKey, 1, fixed, *key, *object);
                *key = fixed;
            }
            Reference::Super(start) => {
                let key = *start + 1;
                self.emit(Code::ToKey, 0, key, key, 0);
            }
            _ => {}
        }
    }

    /// Evaluates `++` or `--`. `to` is for the result if it is needed.
    fn update(
        &mut self,
        increment: bool,
        prefix: bool,
        target: &Expr<'a>,
        to: Option<Reg>,
    ) -> Result {
        let code = if increment {
            Code::Increment
        } else {
            Code::Decrement
        };
        if let ExprKind::Ident(name) = bare(target).kind
            && let Some(own) = self.direct(name)
        {
            let kind = self.resolve(name).kind;
            if !kind.is_constant() && kind != ast::VariableKind::FunctionName {
                if let Some(to) = to.filter(|_| !prefix) {
                    self.emit(Code::ToNumeric, 0, to, own, 0);
                    self.emit(code, 0, own, to, 0);
                } else {
                    self.emit(code, 1, own, own, 0);
                    if let Some(to) = to {
                        self.copy(to, own);
                    }
                }
                return Ok(());
            }
        }
        let at = self.at;
        let mut reference = match bare(target).kind {
            ExprKind::Index(object, index, ..) => {
                let start = self.temps(2);
                self.to(object, start)?;
                self.to(index, start + 1)?;
                Reference::Index(start, start + 1)
            }
            _ => self.reference(target, &[])?,
        };
        self.at = at;
        self.fix_key(&mut reference);
        let old = self.temp();
        let new = self.temp();
        self.read_reference(&reference, old)?;
        self.emit(Code::ToNumeric, 0, old, old, 0);
        self.emit(code, 0, new, old, 0);
        self.write_reference(&reference, new)?;
        if let Some(to) = to {
            self.copy(to, if prefix { new } else { old });
        }
        Ok(())
    }

    /// Evaluates a function to be called into a register. One written in place
    /// is compiled at once.
    fn callee(&mut self, callee: &Expr<'a>, to: Reg) -> Result {
        if let ExprKind::Function(function) = bare(callee).kind {
            self.at = callee.at;
            let number = self.add_template(function, None, true)?;
            self.make(number, to);
            return Ok(());
        }
        self.to(callee, to)
    }

    /// Evaluates a function to be called and its `this` into two neighbouring
    /// registers.
    fn callee_with_this(&mut self, callee: &Expr<'a>, start: Reg) -> Result {
        let free = self.next;
        let inner = bare(callee);
        let this = start + 1;
        self.at = inner.at;
        match inner.kind {
            ExprKind::Member(object, name, optional, _) => {
                self.to(object, this)?;
                self.leave_chain(this, optional);
                self.at = place(inner);
                let key = self.unit.key(name);
                self.get(start, this, key);
            }
            ExprKind::Index(object, index, optional, _) => {
                self.to(object, this)?;
                self.leave_chain(this, optional);
                let index = self.any(index)?;
                self.at = place(inner);
                self.emit(Code::GetIndex, 0, start, this, index);
            }
            ExprKind::PrivateMember(object, name, optional, _) => {
                self.to(object, this)?;
                self.leave_chain(this, optional);
                let key = self.private_name(name)?;
                self.at = place(inner);
                self.emit(Code::GetPrivate, 0, start, this, key);
            }
            ExprKind::SuperMember(_) | ExprKind::SuperIndex(_) => {
                let reference = self.super_reference(inner)?;
                self.copy(this, reference + 2);
                self.emit(Code::GetSuper, 0, start, reference, 0);
            }
            ExprKind::Ident(name) => {
                let found = self.resolve(name);
                let strict = self.strict.into();
                let done = self.each_object(name, &found.objects, |compiler, object, key| {
                    compiler.emit(Code::GetBinding, strict, start, object, key);
                    compiler.emit(Code::WithThis, 0, this, object, 0);
                    Ok(())
                })?;
                self.read_place(name, &found, start, false)?;
                self.load(this, Value::UNDEFINED);
                self.land_all(done)?;
            }
            ExprKind::Chain(chain) => {
                self.chains.push(Label::default());
                self.callee_with_this(chain, start)?;
                self.end_chain(start, Value::UNDEFINED)?;
            }
            _ => {
                self.callee(callee, start)?;
                self.load(this, Value::UNDEFINED);
            }
        }
        self.next = free;
        Ok(())
    }

    /// Evaluates arguments into the next registers. Returns their number, or
    /// nothing if they are in an array because some are spread.
    fn arguments(&mut self, args: &[Item<'a>]) -> Result<Option<u16>> {
        if args.iter().any(|item| matches!(item, Item::Spread(_))) {
            let array = self.temp();
            self.array(args, array)?;
            return Ok(None);
        }
        for item in args {
            if let Item::One(expr) = item {
                let register = self.temp();
                self.to(expr, register)?;
            }
        }
        Ok(Some(args.len() as u16))
    }

    /// Evaluates a call.
    fn call(
        &mut self,
        expr: &Expr<'a>,
        callee: &Expr<'a>,
        args: &[Item<'a>],
        optional: bool,
        to: Reg,
    ) -> Result {
        let start = self.temps(2);
        self.callee_with_this(callee, start)?;
        self.leave_chain(start, optional);
        let count = self.arguments(args)?;
        self.at = expr.at;
        let is_eval = matches!(bare(callee).kind, ExprKind::Ident(known::EVAL)) && !optional;
        if is_eval {
            let scope = self.info();
            self.eval_scopes.push(scope);
            self.eval_surroundings.push(self.surroundings);
            let number = self.eval_scopes.len() as i32 - 1;
            let flags = u8::from(self.strict) | u8::from(count.is_none()) << 1;
            self.emit(Code::CallEval, flags, to, start, count.unwrap_or(0));
            let env = self.env();
            self.emit_wide(Code::Extra, 0, env, number);
            return Ok(());
        }
        match count {
            Some(count) => self.emit(Code::Call, 0, to, start, count),
            None => self.emit(Code::CallArray, 0, to, start, 0),
        };
        Ok(())
    }

    /// Evaluates `super()`.
    fn super_call(&mut self, args: &[Item<'a>], to: Reg) -> Result {
        let at = self.at;
        let start = self.temps(2);
        self.read(known::FUNCTION, start, false)?;
        self.emit(Code::SuperConstructor, 0, start, start, 0);
        self.read(known::NEW_TARGET, start + 1, false)?;
        let count = self.arguments(args)?;
        self.at = at;
        let made = self.temp();
        match count {
            Some(count) => self.emit(Code::New, 1, made, start, count),
            None => self.emit(Code::NewWithArray, 1, made, start, 0),
        };
        let old = self.temp();
        let this = self.resolve(known::THIS);
        match this.place {
            Place::Register(register) => self.copy(old, register),
            Place::Slot { env, depth, slot } => self.load_slot(old, env, depth, slot),
            Place::Global => {}
        }
        self.emit(Code::CheckThis, 1, old, 0, 0);
        self.write_place(known::THIS, &this, made, true)?;
        self.read(known::FUNCTION, start, false)?;
        self.emit(Code::RunFields, 0, made, start, 0);
        self.copy(to, made);
        Ok(())
    }

    /// Pauses a generator with a value and takes what it is resumed with.
    fn pause(&mut self, to: Reg, value: Reg) -> Result {
        self.emit(Code::Yield, 0, to, value, 0);
        let goes_on = self.jump(Code::Jump, 0);
        let free = self.next;
        let register = self.temp();
        self.copy(register, to);
        if self.is_async {
            self.emit(Code::Await, 0, register, register, 0);
        }
        self.leave(Exit::Return, register)?;
        self.next = free;
        self.land(goes_on)
    }

    /// Evaluates `yield*`.
    fn yield_all(&mut self, value: &Expr<'a>, to: Reg) -> Result {
        let is_async = self.is_async;
        let iterator = self.temps(2);
        let received = self.temps(2);
        let mode = received + 1;
        let call = self.temps(4);
        let result = self.temp();
        self.to(value, result)?;
        self.emit(Code::GetIterator, is_async.into(), iterator, result, 0);
        self.load(received, Value::UNDEFINED);
        self.load(mode, Value::ZERO);
        let start = self.here();
        let throws = self.emit(Code::JumpIfInt, 0, mode, 1, 0);
        let returns = self.emit(Code::JumpIfInt, 0, mode, 2, 0);
        self.emit(Code::CallNext, 0, result, iterator, received);
        let mut common = Label(vec![self.jump(Code::Jump, 0)]);

        self.land(throws)?;
        let key = self.method_key("throw")?;
        self.emit(Code::GetMethod, 0, call, iterator, key);
        let missing = self.jump(Code::JumpIfNullish, call);
        self.copy(call + 1, iterator);
        self.copy(call + 2, received);
        self.emit(Code::Call, 0, result, call, 1);
        common.0.push(self.jump(Code::Jump, 0));
        self.land(missing)?;
        self.close_iterator(iterator, is_async, false)?;
        self.throw(
            ErrorKind::Type,
            "The iterator does not provide a 'throw' method",
        );

        self.land(returns)?;
        let key = self.method_key("return")?;
        self.emit(Code::GetMethod, 0, call, iterator, key);
        let exists = self.jump(Code::JumpIfNotNullish, call);
        if is_async {
            self.emit(Code::Await, 0, received, received, 0);
        }
        self.leave(Exit::Return, received)?;
        self.land(exists)?;
        self.copy(call + 1, iterator);
        self.copy(call + 2, received);
        self.emit(Code::Call, 0, result, call, 1);
        if is_async {
            self.emit(Code::Await, 0, result, result, 0);
        }
        self.emit(Code::Unpack, 1, call, result, 0);
        let done = self.jump(Code::Jump, 0);
        let goes_on = self.jump(Code::Jump, 0);
        self.land(done)?;
        self.leave(Exit::Return, call)?;

        self.land_all(common)?;
        if is_async {
            self.emit(Code::Await, 0, result, result, 0);
        }
        self.emit(Code::Unpack, 1, call, result, 0);
        let finished = self.jump(Code::Jump, 0);
        self.land(goes_on)?;
        if is_async {
            let vm = self.unit.vm;
            self.get(call, result, vm.state.keys.value);
            self.emit(Code::YieldRaw, 0, received, call, 0);
            let others = self.emit(Code::JumpIfInt, 0, mode, 2, 1);
            self.jump_back(start);
            debug_assert_eq!(others + 2, self.ops.len());
            let first = self.here();
            self.emit(Code::Await, 0, received, received, 0);
            let end = self.here();
            self.jump_back(start);
            self.add_handler(first, end, self.here(), received);
            self.load(mode, Value::int(1));
        } else {
            self.emit(Code::YieldRaw, 1, received, result, 0);
        }
        self.jump_back(start);
        self.land(finished)?;
        self.copy(to, call);
        Ok(())
    }

    /// Returns the constant with the key of a method.
    pub(super) fn method_key(&mut self, name: &str) -> Result<u16> {
        let vm = self.unit.vm;
        let key = vm
            .atoms
            .key_from_chars(&vm.heap, crate::string::Chars::Latin1(name.as_bytes()));
        self.short_constant(key.to_value(&vm.heap))
    }
}
