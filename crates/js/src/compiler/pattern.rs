//! Compiling patterns that take values apart.

use super::expression::Reference;
use super::{Compiler, Reg, Result, TargetKind};
use crate::code::Code;
use crate::syntax::ast::{Element, Key, Pattern, VariableKind};
use crate::value::Value;

/// What takes a value, whose parts are evaluated.
enum Taker {
    /// Something that exists.
    Reference(Reference),
    /// A new variable or another pattern.
    Pattern,
}

impl<'u, 'v, 'a> Compiler<'u, 'v, 'a> {
    /// Assigns a register to a pattern. `declares` says that its names are new
    /// variables and of which kind.
    pub(super) fn assign_pattern(
        &mut self,
        pattern: &Pattern<'a>,
        from: Reg,
        declares: Option<VariableKind>,
    ) -> Result {
        let free = self.next;
        match pattern {
            Pattern::Ident(name, _) if declares.is_some() => self.initialize(*name, from)?,
            Pattern::Ident(name, _) => self.write(*name, from)?,
            Pattern::Target(expr) => {
                let reference = self.reference(expr, &[])?;
                self.write_reference(&reference, from)?;
            }
            Pattern::Object {
                at,
                properties,
                rest,
            } => {
                self.at = *at;
                self.emit(Code::CheckCoercible, 0, from, 0, 0);
                self.object_pattern(properties, *rest, from, declares)?;
            }
            Pattern::Array { at, elements, rest } => {
                self.at = *at;
                let is_simple = declares.is_some()
                    && rest.is_none()
                    && elements.iter().flatten().all(|element| {
                        element.default.is_none() && matches!(element.pattern, Pattern::Ident(..))
                    });
                if is_simple {
                    self.simple_array_pattern(elements, from)?;
                } else {
                    self.array_pattern(elements, *rest, from, declares)?;
                }
            }
        }
        self.next = free;
        Ok(())
    }

    /// Evaluates the parts of what will take a value.
    fn taker(&mut self, pattern: &Pattern<'a>, declares: Option<VariableKind>) -> Result<Taker> {
        Ok(match pattern {
            Pattern::Ident(name, _) if declares.is_none() => {
                Taker::Reference(self.variable(*name)?)
            }
            Pattern::Target(expr) => Taker::Reference(self.reference(expr, &[])?),
            _ => Taker::Pattern,
        })
    }

    /// Hands a value to what takes it, or a default if it is `undefined`.
    fn give(
        &mut self,
        element: &Element<'a>,
        taker: &Taker,
        value: Reg,
        declares: Option<VariableKind>,
    ) -> Result {
        if let Some(default) = element.default {
            let skip = self.jump(Code::JumpIfDefined, value);
            let naming = self.naming(&element.pattern);
            self.named(default, value, naming)?;
            self.land(skip)?;
        }
        match taker {
            Taker::Reference(reference) => self.write_reference(reference, value),
            Taker::Pattern => self.assign_pattern(&element.pattern, value, declares),
        }
    }

    /// Takes the properties of an object.
    fn object_pattern(
        &mut self,
        properties: &[(Key<'a>, Element<'a>)],
        rest: Option<&Pattern<'a>>,
        from: Reg,
        declares: Option<VariableKind>,
    ) -> Result {
        let keys = rest.map(|_| self.temp());
        if let Some(keys) = keys {
            self.emit_wide(Code::NewArray, 0, keys, properties.len() as i32);
        }
        for (key, element) in properties {
            let free = self.next;
            let known = self.known_key(key);
            let register = self.temp();
            if known.is_none() || keys.is_some() {
                self.key(key, register)?;
            }
            if let Some(keys) = keys {
                self.emit(Code::Push, 0, keys, register, 0);
            }
            let taker = self.taker(&element.pattern, declares)?;
            let value = self.temp();
            match known {
                Some(key) => self.get(value, from, key)?,
                None => {
                    self.emit(Code::GetIndex, 0, value, from, register);
                }
            }
            self.give(element, &taker, value, declares)?;
            self.next = free;
        }
        if let (Some(rest), Some(keys)) = (rest, keys) {
            let taker = self.taker(rest, declares)?;
            let value = self.temp();
            self.emit_wide(Code::NewObject, 0, value, 0);
            self.emit(Code::CopyProps, 1, value, from, keys);
            let element = Element {
                pattern: *rest,
                default: None,
            };
            self.give(&element, &taker, value, declares)?;
        }
        Ok(())
    }

    /// Takes elements into new variables. Nothing in between can fail, so there
    /// is no need to remember whether the iterator must be closed.
    fn simple_array_pattern(&mut self, elements: &[Option<Element<'a>>], from: Reg) -> Result {
        let iterator = self.temps(2);
        let value = self.temp();
        self.emit(Code::GetIterator, 0, iterator, from, 0);
        let mut ends = Vec::new();
        for element in elements {
            self.emit(Code::Next, 0, value, iterator, 0);
            ends.push(self.jump(Code::Jump, 0));
            if let Some(Element {
                pattern: Pattern::Ident(name, _),
                ..
            }) = element
            {
                self.initialize(*name, value)?;
            }
        }
        self.emit(Code::CloseIterator, 0, iterator, 0, 0);
        if elements.is_empty() {
            return Ok(());
        }
        let done = self.jump(Code::Jump, 0);
        for (end, element) in ends.into_iter().zip(elements) {
            self.land(end)?;
            self.load(value, Value::UNDEFINED);
            if let Some(Element {
                pattern: Pattern::Ident(name, _),
                ..
            }) = element
            {
                self.initialize(*name, value)?;
            }
        }
        self.land(done)
    }

    /// Takes the next value of an iterator, or `undefined` if a register says
    /// that it is finished.
    fn next_value(&mut self, iterator: Reg, done: Reg, value: Reg) -> Result {
        self.load(value, Value::UNDEFINED);
        let skip = self.jump(Code::JumpIf, done);
        self.load(done, Value::TRUE);
        self.emit(Code::Next, 0, value, iterator, 0);
        let end = self.jump(Code::Jump, 0);
        self.load(done, Value::FALSE);
        self.land(skip)?;
        self.land(end)
    }

    /// Takes the elements of something to iterate over.
    fn array_pattern(
        &mut self,
        elements: &[Option<Element<'a>>],
        rest: Option<&Pattern<'a>>,
        from: Reg,
        declares: Option<VariableKind>,
    ) -> Result {
        let iterator = self.temps(2);
        let done = self.temp();
        let error = self.temp();
        self.emit(Code::GetIterator, 0, iterator, from, 0);
        self.load(done, Value::FALSE);
        self.enter(TargetKind::Pattern { iterator, done }, Vec::new());
        for element in elements {
            let free = self.next;
            match element {
                None => {
                    let value = self.temp();
                    self.next_value(iterator, done, value)?;
                }
                Some(element) => {
                    let taker = self.taker(&element.pattern, declares)?;
                    let value = self.temp();
                    self.next_value(iterator, done, value)?;
                    self.give(element, &taker, value, declares)?;
                }
            }
            self.next = free;
        }
        if let Some(rest) = rest {
            let taker = self.taker(rest, declares)?;
            let array = self.temp();
            let value = self.temp();
            self.emit_wide(Code::NewArray, 0, array, 0);
            let start = self.here();
            let finished = self.jump(Code::JumpIf, done);
            self.load(done, Value::TRUE);
            self.emit(Code::Next, 0, value, iterator, 0);
            let end = self.jump(Code::Jump, 0);
            self.load(done, Value::FALSE);
            self.emit(Code::Push, 0, array, value, 0);
            self.jump_back(start);
            self.land(finished)?;
            self.land(end)?;
            let element = Element {
                pattern: *rest,
                default: None,
            };
            self.give(&element, &taker, array, declares)?;
        }
        let before = self.pending_handlers.len();
        self.leave_handled(error);
        let handled = self.pending_handlers.len() - before;
        let finished = self.jump(Code::JumpIf, done);
        self.emit(Code::CloseIterator, 0, iterator, 0, 0);
        self.land(finished)?;
        let end = self.jump(Code::Jump, 0);
        self.handle_here(handled);
        let finished = self.jump(Code::JumpIf, done);
        self.emit(Code::CloseIterator, 1, iterator, 0, 0);
        self.land(finished)?;
        self.emit(Code::Throw, 1, error, 0, 0);
        self.land(end)
    }
}
