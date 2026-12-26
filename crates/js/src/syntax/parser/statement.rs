//! Reading statements.

use super::Parser;
use super::function::Header;
use crate::syntax::ast::{
    Block, Case, Catch, Declarator, Expr, ExprKind, ForInit, ForKind, ForTarget, FunctionKind,
    Pattern, Stmt, StmtKind, VariableKind,
};
use crate::syntax::lexer::{Kind, Result, error};
use crate::syntax::names::known;
use crate::syntax::scope::ScopeKind;

/// Where a statement stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In a list, where functions may be declared after labels.
    List,
    /// As the only one after `if`, a loop and the like.
    Single,
}

impl<'a> Parser<'a> {
    /// Reads a statement or declaration.
    pub(super) fn statement_in_list(&mut self) -> Result<Stmt<'a>> {
        let at = self.token.start;
        let kind = match self.token.kind {
            Kind::Function => {
                self.expect(Kind::Function)?;
                self.function_declaration(at, false, false)?
            }
            Kind::Class => self.class_declaration()?,
            Kind::Const => {
                self.expect(Kind::Const)?;
                self.lexical_declaration(VariableKind::Const)?
            }
            Kind::Ident if self.token.name.0 <= known::USING.0 && !self.token.escaped => {
                if self.at_async_function()? {
                    self.advance()?;
                    self.advance()?;
                    self.function_declaration(at, true, false)?
                } else if let Some(kind) = self.at_declaration(false)? {
                    self.advance()?;
                    if kind == VariableKind::AwaitUsing {
                        self.advance()?;
                    }
                    self.lexical_declaration(kind)?
                } else {
                    return self.statement(Place::List);
                }
            }
            _ => return self.statement(Place::List),
        };
        Ok(Stmt { at, kind })
    }

    /// Reports whether `async function` is next.
    pub(super) fn at_async_function(&mut self) -> Result<bool> {
        if !self.is_word(known::ASYNC) {
            return Ok(false);
        }
        let next = self.peek()?;
        Ok(next.kind == Kind::Function && !next.after_line)
    }

    /// Returns what a declaration that begins with the next word declares.
    fn at_declaration(&mut self, in_for: bool) -> Result<Option<VariableKind>> {
        let name = self.token.name;
        if !matches!(name, known::LET | known::USING | known::AWAIT) || !self.is_word(name) {
            return Ok(None);
        }
        if name == known::AWAIT && !self.context.is_async {
            return Ok(None);
        }
        let next = self.peek()?;
        if name == known::LET {
            let declares = matches!(next.kind, Kind::Ident | Kind::SquareOpen | Kind::BraceOpen);
            return Ok(declares.then_some(VariableKind::Let));
        }
        if next.kind != Kind::Ident || next.after_line {
            return Ok(None);
        }
        if name == known::USING {
            let is_plain_top = !self.is_module && self.tracker.is_top();
            let mut declares = !is_plain_top || in_for;
            if in_for && next.name == known::OF {
                declares = matches!(
                    self.peek_second(next)?.kind,
                    Kind::Assign | Kind::Semicolon | Kind::Comma
                );
            }
            return Ok(declares.then_some(VariableKind::Using));
        }
        if next.name != known::USING || next.escaped {
            return Ok(None);
        }
        let third = self.peek_second(next)?;
        let declares = third.kind == Kind::Ident && !third.after_line;
        if declares {
            self.last_suspend = self.token.start + 1;
            self.has_await |= !self.context.can_return;
        }
        Ok(declares.then_some(VariableKind::AwaitUsing))
    }

    /// Reads a function declaration from after `function`. As the default
    /// export it needs no name.
    pub(super) fn function_declaration(
        &mut self,
        start: u32,
        is_async: bool,
        is_default: bool,
    ) -> Result<StmtKind<'a>> {
        let is_generator = self.eat(Kind::Star)?;
        let name = if is_default && self.token.kind == Kind::ParenOpen {
            (known::STAR_DEFAULT, start)
        } else {
            self.binding_name()?
        };
        let is_plain = !is_async && !is_generator && !self.context.strict;
        let is_top = self.tracker.takes_vars();
        let kind = if is_top {
            VariableKind::TopFunction
        } else {
            VariableKind::BlockFunction
        };
        self.tracker
            .declare(name.0, kind, is_plain, name.1, &self.names)?;
        let function = self.function(&Header {
            name: Some(name),
            kind: FunctionKind::Normal,
            is_async,
            is_generator,
            start,
            is_expression: false,
            read_from: 0,
        })?;
        self.tracker.add_function(function, is_plain && !is_top);
        Ok(StmtKind::Function(function))
    }

    /// Reads a class and declares its name.
    pub(super) fn class_declaration(&mut self) -> Result<StmtKind<'a>> {
        self.check_keyword()?;
        let at = self.token.start;
        let class = self.class(true)?;
        if let Some(name) = class.name {
            self.declare(name, VariableKind::Class, at)?;
        }
        Ok(StmtKind::Class(class))
    }

    /// Reads declarations and the semicolon after them.
    pub(super) fn lexical_declaration(&mut self, kind: VariableKind) -> Result<StmtKind<'a>> {
        let list = self.declarators(kind, false)?;
        self.semicolon()?;
        Ok(StmtKind::Declare(kind, self.arena.add_slice(&list)))
    }

    /// Reads names or patterns with their values. At the start of a `for` loop
    /// values may be missing if `in` or `of` follows.
    fn declarators(&mut self, kind: VariableKind, in_for: bool) -> Result<Vec<Declarator<'a>>> {
        let mut list = Vec::new();
        loop {
            let at = self.token.start;
            let is_using = matches!(kind, VariableKind::Using | VariableKind::AwaitUsing);
            if is_using && self.token.kind != Kind::Ident {
                return self.unexpected();
            }
            let pattern = self.binding_target(kind)?;
            let mut value = None;
            if self.eat(Kind::Assign)? {
                let expr = self.assign()?;
                value = Some(self.keep(expr));
            } else {
                let needs_value = !matches!(pattern, Pattern::Ident(..))
                    || kind == VariableKind::Const
                    || is_using;
                let each = in_for
                    && list.is_empty()
                    && (self.token.kind == Kind::In || self.is_word(known::OF));
                if needs_value && !each {
                    return error(at as usize, "Missing initializer in declaration");
                }
            }
            list.push((pattern, value));
            if !self.eat(Kind::Comma)? {
                return Ok(list);
            }
        }
    }

    /// Reads a statement that is the only one of its place.
    fn single_statement(&mut self) -> Result<&'a Stmt<'a>> {
        let stmt = self.statement(Place::Single)?;
        Ok(self.arena.add(stmt))
    }

    /// Reads the body of a loop.
    fn loop_body(&mut self) -> Result<&'a Stmt<'a>> {
        let outer = self.context;
        self.context.can_break = true;
        self.context.can_continue = true;
        let stmt = self.single_statement()?;
        self.context = outer;
        Ok(stmt)
    }

    /// Reads a statement after `if` or `else`, which old scripts may use to
    /// declare a function.
    fn branch(&mut self) -> Result<&'a Stmt<'a>> {
        if self.token.kind != Kind::Function || self.context.strict {
            return self.single_statement();
        }
        let at = self.token.start;
        self.expect(Kind::Function)?;
        if self.token.kind == Kind::Star {
            return self.unexpected();
        }
        self.tracker.open(ScopeKind::Block);
        let kind = self.function_declaration(at, false, false)?;
        let block = Block {
            scope: self.tracker.close().scope,
            body: self.arena.add_slice(&[Stmt { at, kind }]),
        };
        Ok(self.arena.add(Stmt {
            at,
            kind: StmtKind::Block(self.arena.add(block)),
        }))
    }

    /// Reads an expression in parentheses.
    fn condition(&mut self) -> Result<&'a Expr<'a>> {
        self.expect(Kind::ParenOpen)?;
        let expr = self.expression_with_in()?;
        self.expect(Kind::ParenClose)?;
        Ok(self.keep(expr))
    }

    /// Reads statements in braces.
    fn block(&mut self) -> Result<&'a Block<'a>> {
        self.check_stack()?;
        self.expect(Kind::BraceOpen)?;
        self.tracker.open(ScopeKind::Block);
        let mut body = Vec::new();
        while self.token.kind != Kind::BraceClose {
            let stmt = self.statement_in_list()?;
            body.push(stmt);
        }
        self.advance()?;
        Ok(self.arena.add(Block {
            scope: self.tracker.close().scope,
            body: self.arena.add_slice(&body),
        }))
    }

    /// Reads a statement that is no declaration.
    fn statement(&mut self, place: Place) -> Result<Stmt<'a>> {
        self.check_stack()?;
        let token = self.token;
        self.check_keyword()?;
        let kind = match token.kind {
            Kind::BraceOpen => StmtKind::Block(self.block()?),
            Kind::Semicolon => {
                self.advance()?;
                StmtKind::Empty
            }
            Kind::Var => {
                self.advance()?;
                self.lexical_declaration(VariableKind::Var)?
            }
            Kind::If => {
                self.advance()?;
                let test = self.condition()?;
                let yes = self.branch()?;
                let no = if self.eat(Kind::Else)? {
                    Some(self.branch()?)
                } else {
                    None
                };
                StmtKind::If(test, yes, no)
            }
            Kind::For => self.for_statement()?,
            Kind::While => {
                self.advance()?;
                let test = self.condition()?;
                StmtKind::While(test, self.loop_body()?)
            }
            Kind::Do => {
                self.advance()?;
                let body = self.loop_body()?;
                self.expect(Kind::While)?;
                let test = self.condition()?;
                self.eat(Kind::Semicolon)?;
                StmtKind::DoWhile(body, test)
            }
            Kind::Return => {
                if !self.context.can_return {
                    return error(token.start as usize, "Illegal return statement");
                }
                self.advance()?;
                let ends = matches!(
                    self.token.kind,
                    Kind::Semicolon | Kind::BraceClose | Kind::End
                );
                let mut value = None;
                if !ends && !self.token.after_line {
                    let expr = self.expression()?;
                    value = Some(self.keep(expr));
                }
                self.semicolon()?;
                StmtKind::Return(value)
            }
            Kind::Break | Kind::Continue => self.jump()?,
            Kind::Throw => {
                self.advance()?;
                if self.token.after_line {
                    return error(self.token.start as usize, "Illegal newline after throw");
                }
                let value = self.expression()?;
                self.semicolon()?;
                StmtKind::Throw(self.keep(value))
            }
            Kind::Try => self.try_statement()?,
            Kind::Switch => self.switch()?,
            Kind::With => {
                if self.context.strict {
                    return error(
                        token.start as usize,
                        "Strict mode code may not include a with statement",
                    );
                }
                self.advance()?;
                let object = self.condition()?;
                StmtKind::With(object, self.single_statement()?)
            }
            Kind::Debugger => {
                self.advance()?;
                self.semicolon()?;
                StmtKind::Debugger
            }
            Kind::Function => {
                return error(
                    token.start as usize,
                    "In strict mode code, functions can only be declared at top level or inside a block.",
                );
            }
            Kind::Class | Kind::Const => return self.unexpected(),
            Kind::Import if !matches!(self.peek()?.kind, Kind::ParenOpen | Kind::Dot) => {
                return error(
                    token.start as usize,
                    "Cannot use import statement outside a module",
                );
            }
            _ => return self.expression_statement(place),
        };
        Ok(Stmt {
            at: token.start,
            kind,
        })
    }

    /// Reads an expression as a statement, or a label with its statement.
    fn expression_statement(&mut self, place: Place) -> Result<Stmt<'a>> {
        let token = self.token;
        if token.kind == Kind::Ident && !token.escaped {
            let is_let = token.name == known::LET && self.peek()?.kind == Kind::SquareOpen;
            if is_let || (place == Place::Single && self.at_async_function()?) {
                return error(
                    token.start as usize,
                    "Declaration cannot appear in a single-statement context",
                );
            }
        }
        let no_arguments = self.context.no_arguments;
        if no_arguments && self.is_word(known::ARGUMENTS) {
            self.context.no_arguments = self.peek()?.kind != Kind::Colon;
        }
        let expr = self.expression()?;
        self.context.no_arguments = no_arguments;
        let label = match expr.kind {
            ExprKind::Ident(name) if self.token.kind == Kind::Colon => name,
            _ => {
                self.semicolon()?;
                return Ok(Stmt {
                    at: token.start,
                    kind: StmtKind::Expr(self.keep(expr)),
                });
            }
        };
        if self.labels.iter().any(|(known, _)| *known == label) {
            let label = self.names.display(label);
            return error(
                token.start as usize,
                format!("Label '{label}' has already been declared"),
            );
        }
        self.advance()?;
        if self.at_async_function()? {
            return error(
                self.token.start as usize,
                "Async functions can only be declared at the top level or inside a block.",
            );
        }
        let is_loop = matches!(self.token.kind, Kind::For | Kind::While | Kind::Do);
        self.labels.push((label, false));
        self.label_run = if self.labeled_at == token.start && self.label_run > 0 {
            self.label_run + 1
        } else {
            1
        };
        self.labeled_at = self.token.start;
        if is_loop {
            for label in self.labels.iter_mut().rev().take(self.label_run) {
                label.1 = true;
            }
        }
        let body =
            if self.token.kind == Kind::Function && place == Place::List && !self.context.strict {
                let at = self.token.start;
                self.expect(Kind::Function)?;
                if self.token.kind == Kind::Star {
                    return self.unexpected();
                }
                let kind = self.function_declaration(at, false, false)?;
                Stmt { at, kind }
            } else {
                self.statement(place)?
            };
        self.labels.pop();
        Ok(Stmt {
            at: token.start,
            kind: StmtKind::Labeled(label, self.arena.add(body)),
        })
    }

    /// Reads `break` or `continue`.
    fn jump(&mut self) -> Result<StmtKind<'a>> {
        let token = self.advance()?;
        let is_break = token.kind == Kind::Break;
        let mut label = None;
        if self.token.kind == Kind::Ident && !self.token.after_line {
            let name = self.advance()?.name;
            let known = self.labels.iter().find(|(known, _)| *known == name);
            if !known.is_some_and(|(_, is_loop)| is_break || *is_loop) {
                let name = self.names.display(name);
                return error(token.start as usize, format!("Undefined label '{name}'"));
            }
            label = Some(name);
        } else if is_break && !self.context.can_break {
            return error(token.start as usize, "Illegal break statement");
        } else if !is_break && !self.context.can_continue {
            return error(
                token.start as usize,
                "Illegal continue statement: no surrounding iteration statement",
            );
        }
        self.semicolon()?;
        Ok(if is_break {
            StmtKind::Break(label)
        } else {
            StmtKind::Continue(label)
        })
    }

    /// Reads `try` with its blocks.
    fn try_statement(&mut self) -> Result<StmtKind<'a>> {
        self.advance()?;
        let body = self.block()?;
        let mut catch = None;
        if self.eat(Kind::Catch)? {
            self.tracker.open(ScopeKind::Catch);
            let mut param = None;
            if self.eat(Kind::ParenOpen)? {
                let kind = if self.token.kind == Kind::Ident {
                    VariableKind::Catch
                } else {
                    VariableKind::Let
                };
                param = Some(self.binding_target(kind)?);
                self.expect(Kind::ParenClose)?;
            }
            let body = self.block()?;
            let scope = self.tracker.close().scope;
            let clause: &Catch = self.arena.add(Catch {
                param,
                scope: self.arena.add(scope),
                body,
            });
            catch = Some(clause);
        }
        let finally = if self.eat(Kind::Finally)? {
            Some(self.block()?)
        } else {
            None
        };
        if catch.is_none() && finally.is_none() {
            return error(
                self.token.start as usize,
                "Missing catch or finally after try",
            );
        }
        Ok(StmtKind::Try(body, catch, finally))
    }

    /// Reads `switch` with its cases.
    fn switch(&mut self) -> Result<StmtKind<'a>> {
        self.advance()?;
        let value = self.condition()?;
        self.expect(Kind::BraceOpen)?;
        self.tracker.open(ScopeKind::Block);
        let outer = self.context;
        self.context.can_break = true;
        let mut cases = Vec::new();
        let mut has_default = false;
        while self.token.kind != Kind::BraceClose {
            let at = self.token.start;
            let mut test = None;
            if self.eat(Kind::Case)? {
                let expr = self.expression()?;
                test = Some(self.keep(expr));
            } else {
                self.expect(Kind::Default)?;
                if std::mem::replace(&mut has_default, true) {
                    return error(
                        at as usize,
                        "More than one default clause in switch statement",
                    );
                }
            }
            self.expect(Kind::Colon)?;
            let mut body = Vec::new();
            while !matches!(
                self.token.kind,
                Kind::Case | Kind::Default | Kind::BraceClose
            ) {
                let stmt = self.statement_in_list()?;
                if let StmtKind::Declare(VariableKind::Using | VariableKind::AwaitUsing, _) =
                    stmt.kind
                {
                    return error(
                        stmt.at as usize,
                        "Using declaration cannot appear in the bare case statement.",
                    );
                }
                body.push(stmt);
            }
            cases.push(Case {
                test,
                body: self.arena.add_slice(&body),
            });
        }
        self.context = outer;
        self.advance()?;
        let scope = self.tracker.close().scope;
        let cases = self.arena.add_slice(&cases);
        Ok(StmtKind::Switch(value, self.arena.add(scope), cases))
    }

    /// Reads a `for` loop of any kind.
    fn for_statement(&mut self) -> Result<StmtKind<'a>> {
        self.advance()?;
        let is_await = self.context.is_async && self.is_word(known::AWAIT);
        if is_await {
            self.last_suspend = self.token.start + 1;
            self.has_await |= !self.context.can_return;
            self.advance()?;
        }
        self.expect(Kind::ParenOpen)?;
        self.tracker.open(ScopeKind::Block);
        let first = self.token;
        self.allow_in = false;
        let declared = match first.kind {
            Kind::Var => Some(VariableKind::Var),
            Kind::Const => Some(VariableKind::Const),
            Kind::Ident => self.at_declaration(true)?,
            _ => None,
        };
        let mut init = None;
        if let Some(kind) = declared {
            self.check_keyword()?;
            self.advance()?;
            if kind == VariableKind::AwaitUsing {
                self.advance()?;
            }
            let list = self.declarators(kind, true)?;
            if self.token.kind == Kind::In || self.is_word(known::OF) {
                let [(pattern, value)] = list[..] else {
                    return error(
                        first.start as usize,
                        "Invalid left-hand side in for-loop: Must have a single binding.",
                    );
                };
                let is_of = self.token.kind != Kind::In;
                let is_using = matches!(kind, VariableKind::Using | VariableKind::AwaitUsing);
                let old_form = kind == VariableKind::Var
                    && !is_of
                    && !self.context.strict
                    && matches!(pattern, Pattern::Ident(..));
                if (value.is_some() && !old_form) || (is_using && !is_of) {
                    return error(
                        first.start as usize,
                        "for-in or for-of loop variable declaration may not have an initializer.",
                    );
                }
                return self.for_each(ForTarget::Declare(kind, pattern, value), is_await);
            }
            init = Some(ForInit::Declare(kind, self.arena.add_slice(&list)));
        } else if first.kind != Kind::Semicolon {
            let expr = self.assign_or_pattern()?;
            let is_of = self.is_word(known::OF);
            if is_of || self.token.kind == Kind::In {
                let is_bad = |name| {
                    is_of && first.kind == Kind::Ident && first.name == name && !first.escaped
                };
                let is_async =
                    is_bad(known::ASYNC) && !is_await && matches!(expr.kind, ExprKind::Ident(_));
                if is_bad(known::LET) || is_async {
                    return error(
                        first.start as usize,
                        "The left-hand side of a for-of loop may not be 'let' or 'async'.",
                    );
                }
                self.pending = None;
                let is_pattern = matches!(expr.kind, ExprKind::Array(_) | ExprKind::Object(_));
                let target = if is_pattern {
                    self.pattern_of(&expr, false)?
                } else {
                    self.simple_target(&expr, false, "Invalid left-hand side in for-loop")?
                };
                return self.for_each(ForTarget::Assign(target), is_await);
            }
            self.refuse_pending()?;
            let mut all = vec![expr];
            while self.eat(Kind::Comma)? {
                all.push(self.assign()?);
            }
            let expr = match all[..] {
                [one] => one,
                _ => Expr {
                    at: expr.at,
                    kind: ExprKind::Sequence(self.arena.add_slice(&all)),
                },
            };
            init = Some(ForInit::Expr(self.keep(expr)));
        }
        if is_await {
            return self.unexpected();
        }
        self.allow_in = true;
        self.expect(Kind::Semicolon)?;
        let mut test = None;
        if self.token.kind != Kind::Semicolon {
            let expr = self.expression()?;
            test = Some(self.keep(expr));
        }
        self.expect(Kind::Semicolon)?;
        let mut update = None;
        if self.token.kind != Kind::ParenClose {
            let expr = self.expression()?;
            update = Some(self.keep(expr));
        }
        self.expect(Kind::ParenClose)?;
        let body = self.loop_body()?;
        let scope = self.tracker.close().scope;
        Ok(StmtKind::For {
            scope: self.arena.add(scope),
            init,
            test,
            update,
            body,
        })
    }

    /// Reads a `for` loop from its `in` or `of` on.
    fn for_each(&mut self, target: ForTarget<'a>, is_await: bool) -> Result<StmtKind<'a>> {
        self.allow_in = true;
        if is_await && self.token.kind == Kind::In {
            return self.unexpected();
        }
        self.check_keyword()?;
        let is_in = self.advance()?.kind == Kind::In;
        let kind = match (is_in, is_await) {
            (true, _) => ForKind::In,
            (false, false) => ForKind::Of,
            (false, true) => ForKind::AwaitOf,
        };
        let object = if is_in {
            self.expression()?
        } else {
            self.assign()?
        };
        self.expect(Kind::ParenClose)?;
        let body = self.loop_body()?;
        let scope = self.tracker.close().scope;
        Ok(StmtKind::ForEach {
            scope: self.arena.add(scope),
            kind,
            target: self.arena.add(target),
            object: self.keep(object),
            body,
        })
    }
}
