//! Reading functions, classes and the patterns that declare variables.

use super::{ArrowHead, Context, Parser};
use crate::syntax::ast::{
    Class, Element, Expr, ExprKind, Field, FieldKey, Function, FunctionKind, Item, Key, Member,
    MemberKind, Param, Pattern, Scope, Stmt, StmtKind, Variable, VariableKind,
};
use crate::syntax::lexer::{Kind, Result, Token, error};
use crate::syntax::names::{Name, known};
use crate::syntax::scope::ScopeKind;

/// What is known of a function before its parameters.
#[derive(Clone, Copy)]
pub(super) struct Header {
    /// Its name and where that stands.
    pub name: Option<(Name, u32)>,
    /// What it is.
    pub kind: FunctionKind,
    /// Whether it is async.
    pub is_async: bool,
    /// Whether it is a generator.
    pub is_generator: bool,
    /// Offset of its first byte.
    pub start: u32,
    /// Whether its name is a variable inside of it only.
    pub is_expression: bool,
    /// Offset from which it can be read again.
    pub read_from: u32,
}

/// The parameters of a function.
#[derive(Default)]
struct Params<'a> {
    /// All but the last one if that takes the rest.
    list: Vec<Param<'a>>,
    /// What takes the rest.
    rest: Option<&'a Pattern<'a>>,
}

impl<'a> Params<'a> {
    /// Reports whether all parameters are plain names.
    fn are_simple(&self) -> bool {
        self.rest.is_none()
            && self
                .list
                .iter()
                .all(|param| param.default.is_none() && matches!(param.pattern, Pattern::Ident(..)))
    }

    /// Reports whether expressions are evaluated for them.
    fn have_expressions(&self) -> bool {
        self.list.iter().any(element_has_expressions) || self.rest.is_some_and(has_expressions)
    }

    /// Returns the value of the `length` property.
    fn length(&self) -> u32 {
        let required = self.list.iter().take_while(|param| param.default.is_none());
        required.count() as u32
    }
}

/// Reports whether a pattern evaluates expressions.
fn has_expressions(pattern: &Pattern) -> bool {
    match pattern {
        Pattern::Ident(..) => false,
        Pattern::Target(_) => true,
        Pattern::Object {
            properties, rest, ..
        } => {
            properties.iter().any(|(key, element)| {
                matches!(key, Key::Computed(_)) || element_has_expressions(element)
            }) || rest.is_some_and(has_expressions)
        }
        Pattern::Array { elements, rest, .. } => {
            elements.iter().flatten().any(element_has_expressions)
                || rest.is_some_and(has_expressions)
        }
    }
}

/// Reports whether a pattern or its default evaluates expressions.
fn element_has_expressions(element: &Element) -> bool {
    element.default.is_some() || has_expressions(&element.pattern)
}

/// The initializers of a class that run together.
#[derive(Default)]
struct Initializers<'a> {
    /// What they do.
    fields: Vec<Field<'a>>,
    /// The variables they need.
    variables: Vec<Variable>,
    /// Whether variables are looked up by name.
    dynamic: bool,
    /// Whether one calls `eval`.
    has_eval: bool,
}

/// The members of a class read so far.
#[derive(Default)]
struct Members<'a> {
    /// The constructor.
    constructor: Option<&'a Function<'a>>,
    /// Methods, accessors and computed keys of fields.
    list: Vec<Member<'a>>,
    /// Initializers of instances.
    fields: Initializers<'a>,
    /// Initializers of the class.
    static_fields: Initializers<'a>,
    /// Private names with what declares them.
    private: Vec<(Name, FunctionKind, bool)>,
    /// Whether the class extends another.
    is_derived: bool,
}

impl<'a> Parser<'a> {
    /// Reads a function expression from after `function`.
    pub(super) fn function_expression(
        &mut self,
        start: u32,
        is_async: bool,
    ) -> Result<ExprKind<'a>> {
        let is_generator = self.eat(Kind::Star)?;
        let mut name = None;
        if self.token.kind != Kind::ParenOpen {
            let outer = self.context;
            self.context.is_async = is_async;
            self.context.is_generator = is_generator;
            self.context.await_reserved = false;
            self.context.no_arguments = false;
            name = Some(self.binding_name()?);
            self.context = outer;
        }
        let function = self.function(&Header {
            name,
            kind: FunctionKind::Normal,
            is_async,
            is_generator,
            start,
            is_expression: true,
            read_from: 0,
        })?;
        Ok(ExprKind::Function(function))
    }

    /// Reads a method from its parameters on.
    pub(super) fn method(
        &mut self,
        kind: FunctionKind,
        is_async: bool,
        is_generator: bool,
        start: u32,
    ) -> Result<&'a Function<'a>> {
        self.function(&Header {
            name: None,
            kind,
            is_async,
            is_generator,
            start,
            is_expression: false,
            read_from: 0,
        })
    }

    /// Reads a function from its parameters on.
    pub(super) fn function(&mut self, header: &Header) -> Result<&'a Function<'a>> {
        self.check_stack()?;
        let kind = header.kind;
        let context = Context {
            strict: self.context.strict,
            can_return: true,
            is_async: header.is_async,
            is_generator: header.is_generator,
            in_params: true,
            new_target: true,
            super_property: kind != FunctionKind::Normal,
            super_call: kind == FunctionKind::DerivedConstructor,
            ..Context::default()
        };
        let outer = std::mem::replace(&mut self.context, context);
        let allow_in = std::mem::replace(&mut self.allow_in, true);
        let labels = std::mem::take(&mut self.labels);
        let marks = (self.last_suspend, self.last_await_name);
        let duplicate = self.duplicate_param.take();
        self.tracker.open(ScopeKind::Function);

        let paren = self.expect(Kind::ParenOpen)?;
        let mut params = Params::default();
        while self.token.kind != Kind::ParenClose {
            if self.eat(Kind::Ellipsis)? {
                let pattern = self.binding_target(VariableKind::Param)?;
                params.rest = Some(self.arena.add(pattern));
                if self.token.kind != Kind::ParenClose {
                    return error(
                        self.token.start as usize,
                        "Rest parameter must be last formal parameter",
                    );
                }
                break;
            }
            let param = self.binding_element(VariableKind::Param)?;
            params.list.push(param);
            if self.token.kind != Kind::ParenClose {
                self.expect(Kind::Comma)?;
            }
        }
        self.advance()?;
        match kind {
            FunctionKind::Getter if !params.list.is_empty() || params.rest.is_some() => {
                return error(
                    paren.start as usize,
                    "Getter must not have any formal parameters.",
                );
            }
            FunctionKind::Setter if params.list.len() != 1 || params.rest.is_some() => {
                return error(
                    paren.start as usize,
                    "Setter must have exactly one formal parameter.",
                );
            }
            _ => {}
        }
        self.context.in_params = false;
        let header = Header {
            read_from: paren.start,
            ..*header
        };
        let function = self.function_body(&header, params)?;
        self.duplicate_param = duplicate;
        self.context = outer;
        self.allow_in = allow_in;
        self.labels = labels;
        (self.last_suspend, self.last_await_name) = marks;
        Ok(function)
    }

    /// Reads the body of a function in braces and puts the function together.
    fn function_body(&mut self, header: &Header, params: Params<'a>) -> Result<&'a Function<'a>> {
        let has_own_scope = params.have_expressions();
        let simple = params.are_simple();
        if has_own_scope {
            self.tracker.open(ScopeKind::Body);
        }
        let brace = self.expect(Kind::BraceOpen)?;
        let mut body = Vec::new();
        let was_strict = self.context.strict;
        if self.directives(&mut body)? && !simple {
            return error(
                brace.start as usize,
                "Illegal 'use strict' directive in function with non-simple parameter list",
            );
        }
        while self.token.kind != Kind::BraceClose {
            let stmt = self.statement_in_list()?;
            body.push(stmt);
        }
        let end = self.token.end;
        self.check_params(header, &params, was_strict)?;
        self.advance()?;
        Ok(self.finish_function(header, &params, &body, has_own_scope, end))
    }

    /// Checks names of a function that may only have become invalid by its
    /// body.
    fn check_params(
        &mut self,
        header: &Header,
        params: &Params<'a>,
        was_strict: bool,
    ) -> Result<()> {
        if self.context.strict && !was_strict {
            let context = self.context;
            self.context.is_async = false;
            self.context.is_generator = false;
            if let Some((name, at)) = header.name {
                self.check_binding(name, at)?;
            }
            for param in &params.list {
                if let Pattern::Ident(name, at) = param.pattern {
                    self.check_binding(name, at)?;
                }
            }
            self.context = context;
        }
        let must_be_unique =
            self.context.strict || header.kind != FunctionKind::Normal || !params.are_simple();
        match self.duplicate_param {
            Some(at) if must_be_unique => error(
                at as usize,
                "Duplicate parameter name not allowed in this context",
            ),
            _ => Ok(()),
        }
    }

    /// Closes the scopes of a function and puts it together.
    fn finish_function(
        &mut self,
        header: &Header,
        params: &Params<'a>,
        body: &[Stmt<'a>],
        has_own_scope: bool,
        end: u32,
    ) -> &'a Function<'a> {
        let mut body_scope = None;
        let mut body_hoisted: &[u32] = &[];
        if has_own_scope {
            let (closed, hoisted) = self.tracker.close_function(None);
            let scope: &Scope = self.arena.add(closed.scope);
            body_scope = Some(scope);
            body_hoisted = hoisted;
        }
        let own_name = header
            .name
            .filter(|_| header.is_expression && self.unbound_at != Some(header.start));
        let (closed, hoisted) = self.tracker.close_function(own_name.map(|(name, _)| name));
        self.arena.add(Function {
            name: header.name.map(|(name, _)| name),
            kind: header.kind,
            is_async: header.is_async,
            is_generator: header.is_generator,
            strict: self.context.strict,
            params: self.arena.add_slice(&params.list),
            rest: params.rest,
            simple_params: params.are_simple(),
            length: params.length(),
            scope: closed.scope,
            body_scope,
            body: self.arena.add_slice(body),
            fields: &[],
            hoisted: if has_own_scope { body_hoisted } else { hoisted },
            has_eval: closed.has_eval,
            read_from: header.read_from,
            start: header.start,
            end,
        })
    }

    /// Reads an arrow function from its `=>` on.
    pub(super) fn arrow_function(&mut self, head: ArrowHead<'a>) -> Result<Expr<'a>> {
        self.check_stack()?;
        if self.last_suspend > head.start {
            return error(
                self.last_suspend as usize - 1,
                "Yield and await expressions are not allowed in formal parameters",
            );
        }
        let context = Context {
            can_return: true,
            is_async: head.is_async,
            is_generator: false,
            in_params: false,
            can_break: false,
            can_continue: false,
            await_reserved: false,
            ..self.context
        };
        let marks = (self.last_suspend, self.last_await_name);
        let duplicate = self.duplicate_param.take();
        self.tracker.open_arrow(head.mark, head.has_eval);
        let mut params = Params::default();
        for item in &head.items {
            match item {
                Item::Hole => return self.unexpected(),
                Item::One(expr) => {
                    let param = self.element_of(expr, true)?;
                    self.declare_pattern(&param.pattern, VariableKind::Param)?;
                    params.list.push(param);
                }
                Item::Spread(expr) => {
                    if self.spread_commas.contains(&expr.at) {
                        return error(
                            expr.at as usize,
                            "Rest parameter must be last formal parameter",
                        );
                    }
                    let pattern = self.pattern_of(expr, true)?;
                    self.declare_pattern(&pattern, VariableKind::Param)?;
                    params.rest = Some(self.arena.add(pattern));
                }
            }
        }
        let outer = std::mem::replace(&mut self.context, context);
        let labels = std::mem::take(&mut self.labels);
        self.advance()?;
        let header = Header {
            name: None,
            kind: FunctionKind::Arrow,
            is_async: head.is_async,
            is_generator: false,
            start: head.start,
            is_expression: false,
            read_from: head.start,
        };
        let function = if self.token.kind == Kind::BraceOpen {
            let allow_in = std::mem::replace(&mut self.allow_in, true);
            let function = self.function_body(&header, params)?;
            self.allow_in = allow_in;
            function
        } else {
            let has_own_scope = params.have_expressions();
            if has_own_scope {
                self.tracker.open(ScopeKind::Body);
            }
            let value = self.assign()?;
            self.check_params(&header, &params, true)?;
            let body = [Stmt {
                at: value.at,
                kind: StmtKind::Return(Some(self.keep(value))),
            }];
            let end = self.previous_end;
            self.finish_function(&header, &params, &body, has_own_scope, end)
        };
        self.duplicate_param = duplicate;
        self.context = outer;
        self.labels = labels;
        (self.last_suspend, self.last_await_name) = marks;
        Ok(Expr {
            at: head.start,
            kind: ExprKind::Function(function),
        })
    }

    /// Declares a name.
    pub(super) fn declare(&mut self, name: Name, kind: VariableKind, at: u32) -> Result<()> {
        if kind == VariableKind::Param {
            if self.tracker.declare_param(name) {
                self.duplicate_param.get_or_insert(at);
            }
            return Ok(());
        }
        if name == known::LET && kind.is_lexical() {
            return error(at as usize, "let is disallowed as a lexically bound name");
        }
        self.tracker.declare(name, kind, false, at, &self.names)
    }

    /// Declares all names of a pattern.
    fn declare_pattern(&mut self, pattern: &Pattern<'a>, kind: VariableKind) -> Result<()> {
        match pattern {
            Pattern::Ident(name, at) => self.declare(*name, kind, *at),
            Pattern::Target(_) => Ok(()),
            Pattern::Object {
                properties, rest, ..
            } => {
                for (_, element) in *properties {
                    self.declare_pattern(&element.pattern, kind)?;
                }
                rest.map_or(Ok(()), |rest| self.declare_pattern(rest, kind))
            }
            Pattern::Array { elements, rest, .. } => {
                for element in elements.iter().flatten() {
                    self.declare_pattern(&element.pattern, kind)?;
                }
                rest.map_or(Ok(()), |rest| self.declare_pattern(rest, kind))
            }
        }
    }

    /// Reads a name or pattern and declares what is in it.
    pub(super) fn binding_target(&mut self, kind: VariableKind) -> Result<Pattern<'a>> {
        self.check_stack()?;
        let at = self.token.start;
        match self.token.kind {
            Kind::SquareOpen => {
                self.advance()?;
                let mut elements = Vec::new();
                let mut rest = None;
                while self.token.kind != Kind::SquareClose {
                    if self.eat(Kind::Comma)? {
                        elements.push(None);
                        continue;
                    }
                    if self.eat(Kind::Ellipsis)? {
                        let pattern = self.binding_target(kind)?;
                        rest = Some(self.arena.add(pattern));
                        if self.token.kind != Kind::SquareClose {
                            return error(
                                self.token.start as usize,
                                "Rest element must be last element",
                            );
                        }
                        break;
                    }
                    elements.push(Some(self.binding_element(kind)?));
                    if self.token.kind != Kind::SquareClose {
                        self.expect(Kind::Comma)?;
                    }
                }
                self.advance()?;
                Ok(Pattern::Array {
                    at,
                    elements: self.arena.add_slice(&elements),
                    rest,
                })
            }
            Kind::BraceOpen => {
                self.advance()?;
                let mut properties = Vec::new();
                let mut rest = None;
                while self.token.kind != Kind::BraceClose {
                    if self.eat(Kind::Ellipsis)? {
                        let (name, at) = self.binding_name()?;
                        self.declare(name, kind, at)?;
                        rest = Some(self.arena.add(Pattern::Ident(name, at)));
                        if self.token.kind != Kind::BraceClose {
                            return error(
                                self.token.start as usize,
                                "Rest element must be last element",
                            );
                        }
                        break;
                    }
                    properties.push(self.binding_property(kind)?);
                    if self.token.kind != Kind::BraceClose {
                        self.expect(Kind::Comma)?;
                    }
                }
                self.advance()?;
                Ok(Pattern::Object {
                    at,
                    properties: self.arena.add_slice(&properties),
                    rest,
                })
            }
            _ => {
                let (name, at) = self.binding_name()?;
                self.declare(name, kind, at)?;
                Ok(Pattern::Ident(name, at))
            }
        }
    }

    /// Reads a property of a pattern.
    fn binding_property(&mut self, kind: VariableKind) -> Result<(Key<'a>, Element<'a>)> {
        if self.token.kind == Kind::Private {
            return self.unexpected();
        }
        let (key, token) = self.key()?;
        if self.eat(Kind::Colon)? {
            return Ok((key, self.binding_element(kind)?));
        }
        if token.kind != Kind::Ident {
            return self.unexpected();
        }
        self.check_binding(token.name, token.start)?;
        self.declare(token.name, kind, token.start)?;
        let element = Element {
            pattern: Pattern::Ident(token.name, token.start),
            default: self.initializer()?,
        };
        Ok((key, element))
    }

    /// Reads a name or pattern with its default and declares what is in it.
    fn binding_element(&mut self, kind: VariableKind) -> Result<Element<'a>> {
        Ok(Element {
            pattern: self.binding_target(kind)?,
            default: self.initializer()?,
        })
    }

    /// Reads `=` and a value, if they are next.
    fn initializer(&mut self) -> Result<Option<&'a Expr<'a>>> {
        if !self.eat(Kind::Assign)? {
            return Ok(None);
        }
        let value = self.assign_with_in()?;
        Ok(Some(self.keep(value)))
    }

    /// Reads a class. With `needs_name` it must have one.
    pub(super) fn class(&mut self, needs_name: bool) -> Result<&'a Class<'a>> {
        self.check_stack()?;
        let start = self.token.start;
        let outer = self.context;
        self.context.strict = true;
        self.advance()?;
        let mut name = None;
        if self.token.kind == Kind::Ident {
            name = Some(self.binding_name()?);
        } else if needs_name {
            return self.unexpected();
        }
        self.tracker.open(ScopeKind::Class);
        if let Some((name, at)) = name {
            self.declare(name, VariableKind::ClassName, at)?;
        }
        let mut heritage = None;
        if self.eat(Kind::Extends)? {
            let expr = self.left_hand_side()?;
            if self.token.kind == Kind::Arrow {
                return self.unexpected();
            }
            self.refuse_pending()?;
            heritage = Some(self.keep(expr));
        }
        let mark = self.tracker.end_heritage();
        self.expect(Kind::BraceOpen)?;
        let mut members = Members {
            is_derived: heritage.is_some(),
            ..Members::default()
        };
        while self.token.kind != Kind::BraceClose {
            if !self.eat(Kind::Semicolon)? {
                self.member(&mut members)?;
            }
        }
        let end = self.token.end;
        self.context = outer;
        self.advance()?;
        let fields = self.initializers(members.fields, start, end);
        let static_fields = self.initializers(members.static_fields, start, end);
        self.tracker.unmark(mark);
        let closed = self.tracker.close();
        Ok(self.arena.add(Class {
            name: name.map(|(name, _)| name),
            heritage,
            constructor: members.constructor,
            members: self.arena.add_slice(&members.list),
            fields,
            static_fields,
            scope: closed.scope,
            start,
            end,
        }))
    }

    /// Puts initializers together as a function.
    fn initializers(
        &self,
        initializers: Initializers<'a>,
        start: u32,
        end: u32,
    ) -> Option<&'a Function<'a>> {
        if initializers.fields.is_empty() {
            return None;
        }
        Some(self.arena.add(Function {
            name: None,
            kind: FunctionKind::Fields,
            is_async: false,
            is_generator: false,
            strict: true,
            params: &[],
            rest: None,
            simple_params: true,
            length: 0,
            scope: Scope {
                variables: self.arena.add_slice(&initializers.variables),
                functions: &[],
                dynamic: initializers.dynamic,
            },
            body_scope: None,
            body: &[],
            fields: self.arena.add_slice(&initializers.fields),
            hoisted: &[],
            has_eval: initializers.has_eval,
            read_from: start,
            start,
            end,
        }))
    }

    /// Reads one member of a class.
    fn member(&mut self, members: &mut Members<'a>) -> Result<()> {
        let mut start = self.token.start;
        let mut is_static = false;
        let ends_name = |token: Token| {
            matches!(
                token.kind,
                Kind::ParenOpen | Kind::Assign | Kind::Semicolon | Kind::BraceClose | Kind::End
            )
        };
        if self.is_word(known::STATIC) {
            let next = self.peek()?;
            if !ends_name(next) {
                self.advance()?;
                is_static = true;
                start = self.token.start;
                if next.kind == Kind::BraceOpen {
                    return self.static_block(members, start);
                }
            }
        }
        let mut is_async = false;
        let mut kind = FunctionKind::Method;
        if self.is_word(known::ASYNC) {
            let next = self.peek()?;
            if !ends_name(next) && !next.after_line {
                self.advance()?;
                is_async = true;
            }
        } else if self.is_word(known::GET) || self.is_word(known::SET) {
            let next = self.peek()?;
            if !ends_name(next) && next.kind != Kind::Star {
                kind = if self.token.name == known::GET {
                    FunctionKind::Getter
                } else {
                    FunctionKind::Setter
                };
                self.advance()?;
            }
        }
        let is_generator = kind == FunctionKind::Method && self.eat(Kind::Star)?;
        if !self.at_key() {
            return self.unexpected();
        }
        let (key, token) = self.key()?;
        let is_special = is_async || is_generator || kind != FunctionKind::Method;
        if is_special || self.token.kind == Kind::ParenOpen {
            if let Key::Name(name) = key {
                if is_static && name == known::PROTOTYPE {
                    return error(
                        token.start as usize,
                        "Classes may not have a static property named 'prototype'",
                    );
                }
                if !is_static && name == known::CONSTRUCTOR {
                    if is_special {
                        return error(
                            token.start as usize,
                            "Class constructor may not be an accessor, generator or async",
                        );
                    }
                    if members.constructor.is_some() {
                        return error(
                            token.start as usize,
                            "A class may only have one constructor",
                        );
                    }
                    kind = if members.is_derived {
                        FunctionKind::DerivedConstructor
                    } else {
                        FunctionKind::Constructor
                    };
                    let function = self.method(kind, false, false, start)?;
                    members.constructor = Some(function);
                    return Ok(());
                }
            }
            if let Key::Private(name) = key {
                self.declare_private(members, name, kind, is_static, token.start)?;
            }
            let function = self.method(kind, is_async, is_generator, start)?;
            members.list.push(Member {
                key,
                is_static,
                kind: match kind {
                    FunctionKind::Getter => MemberKind::Getter(function),
                    FunctionKind::Setter => MemberKind::Setter(function),
                    _ => MemberKind::Method(function),
                },
            });
            return Ok(());
        }
        self.field(members, key, is_static, token.start)
    }

    /// Declares a private name of a class.
    fn declare_private(
        &mut self,
        members: &mut Members<'a>,
        name: Name,
        kind: FunctionKind,
        is_static: bool,
        at: u32,
    ) -> Result<()> {
        if name == known::PRIVATE_CONSTRUCTOR {
            return error(
                at as usize,
                "Classes may not have a private field named '#constructor'",
            );
        }
        let mut same = members.private.iter().filter(|(old, ..)| *old == name);
        let first = same.next().copied();
        let has_more = same.next().is_some();
        members.private.push((name, kind, is_static));
        match first {
            None => self
                .tracker
                .declare(name, VariableKind::Private, false, at, &self.names),
            Some((_, old, old_static))
                if !has_more
                    && old_static == is_static
                    && matches!(
                        (old, kind),
                        (FunctionKind::Getter, FunctionKind::Setter)
                            | (FunctionKind::Setter, FunctionKind::Getter)
                    ) =>
            {
                Ok(())
            }
            Some(_) => {
                let name = self.names.display(name);
                error(
                    at as usize,
                    format!("Identifier '{name}' has already been declared"),
                )
            }
        }
    }

    /// Opens the function that initializers run in.
    fn open_initializer(&mut self, is_block: bool) -> Context {
        let context = Context {
            strict: true,
            await_reserved: is_block,
            new_target: true,
            super_property: true,
            no_arguments: true,
            ..Context::default()
        };
        self.tracker.open(ScopeKind::Function);
        std::mem::replace(&mut self.context, context)
    }

    /// Reads the rest of a field.
    fn field(
        &mut self,
        members: &mut Members<'a>,
        key: Key<'a>,
        is_static: bool,
        at: u32,
    ) -> Result<()> {
        let key = match key {
            Key::Name(name) => {
                if name == known::CONSTRUCTOR || (is_static && name == known::PROTOTYPE) {
                    let name = self.names.display(name);
                    return error(
                        at as usize,
                        format!("Classes may not have a field named '{name}'"),
                    );
                }
                FieldKey::Name(name)
            }
            Key::Number(number) => FieldKey::Number(number),
            Key::Private(name) => {
                self.declare_private(members, name, FunctionKind::Fields, is_static, at)?;
                FieldKey::Private(name)
            }
            Key::Computed(_) => {
                let name = format!("%key{}", members.list.len());
                let name = self.names.copy(name.as_bytes());
                self.tracker.declare_hidden(name);
                members.list.push(Member {
                    key,
                    is_static,
                    kind: MemberKind::FieldKey(name),
                });
                FieldKey::Stored(name)
            }
        };
        let outer = self.open_initializer(false);
        if let FieldKey::Private(name) | FieldKey::Stored(name) = key {
            self.tracker.reference(name, at);
        }
        let value = self.initializer()?;
        let closed = self.tracker.close();
        self.context = outer;
        self.semicolon()?;
        let list = if is_static {
            &mut members.static_fields
        } else {
            &mut members.fields
        };
        list.dynamic |= closed.scope.dynamic;
        list.has_eval |= closed.has_eval;
        for variable in closed.scope.variables {
            let mut known = list.variables.iter_mut();
            match known.find(|known| known.name == variable.name) {
                Some(known) => known.captured |= variable.captured,
                None => list.variables.push(*variable),
            }
        }
        list.fields.push(Field::Define { key, value, at });
        Ok(())
    }

    /// Reads a static block.
    fn static_block(&mut self, members: &mut Members<'a>, start: u32) -> Result<()> {
        let outer = self.open_initializer(true);
        let labels = std::mem::take(&mut self.labels);
        self.expect(Kind::BraceOpen)?;
        let mut body = Vec::new();
        while self.token.kind != Kind::BraceClose {
            let stmt = self.statement_in_list()?;
            body.push(stmt);
        }
        let header = Header {
            name: None,
            kind: FunctionKind::StaticBlock,
            is_async: false,
            is_generator: false,
            start,
            is_expression: false,
            read_from: 0,
        };
        let end = self.token.end;
        let function = self.finish_function(&header, &Params::default(), &body, false, end);
        self.context = outer;
        self.labels = labels;
        self.advance()?;
        members.static_fields.fields.push(Field::Block(function));
        Ok(())
    }
}
