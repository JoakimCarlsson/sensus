//! Reading expressions.

use super::{ArrowHead, Parser};
use crate::syntax::ast::bare;
use crate::syntax::ast::{
    AssignOp, BinaryOp, Element, Expr, ExprKind, FunctionKind, ImportPhase, Item, Key, LogicalOp,
    Pattern, Property, Quasi, UnaryOp,
};
use crate::syntax::lexer::{Kind, Result, Token, error};
use crate::syntax::names::{Name, decode_wtf8, known};

/// The message for something that cannot be assigned to.
const BAD_TARGET: &str = "Invalid left-hand side in assignment";

/// Fails if a part of a pattern is a call.
fn refuse_call(pattern: &Pattern) -> Result<()> {
    match pattern {
        Pattern::Target(expr) if matches!(bare(expr).kind, ExprKind::Call { .. }) => {
            error(expr.at as usize, "Invalid destructuring assignment target")
        }
        _ => Ok(()),
    }
}

/// The meaning of an operator between two operands.
#[derive(Clone, Copy)]
enum Infix {
    /// Evaluates both operands.
    Binary(BinaryOp),
    /// May leave out the second one.
    Logical(LogicalOp),
}

/// Returns how strongly an operator binds and what it does. 0 means that the
/// token is no operator.
#[inline]
fn infix(kind: Kind) -> (u8, Infix) {
    use BinaryOp as B;
    let binary = |strength, op| (strength, Infix::Binary(op));
    match kind {
        Kind::QuestionQuestion => (1, Infix::Logical(LogicalOp::Coalesce)),
        Kind::OrOr => (2, Infix::Logical(LogicalOp::Or)),
        Kind::AndAnd => (3, Infix::Logical(LogicalOp::And)),
        Kind::Or => binary(4, B::BitOr),
        Kind::Xor => binary(5, B::BitXor),
        Kind::And => binary(6, B::BitAnd),
        Kind::Equal => binary(7, B::Equal),
        Kind::NotEqual => binary(7, B::NotEqual),
        Kind::StrictEqual => binary(7, B::StrictEqual),
        Kind::StrictNotEqual => binary(7, B::StrictNotEqual),
        Kind::Less => binary(8, B::Less),
        Kind::LessEqual => binary(8, B::LessEqual),
        Kind::Greater => binary(8, B::Greater),
        Kind::GreaterEqual => binary(8, B::GreaterEqual),
        Kind::Instanceof => binary(8, B::Instanceof),
        Kind::In => binary(8, B::In),
        Kind::ShiftLeft => binary(9, B::ShiftLeft),
        Kind::ShiftRight => binary(9, B::ShiftRight),
        Kind::ShiftRightUnsigned => binary(9, B::ShiftRightUnsigned),
        Kind::Plus => binary(10, B::Add),
        Kind::Minus => binary(10, B::Sub),
        Kind::Star => binary(11, B::Mul),
        Kind::Slash => binary(11, B::Div),
        Kind::Percent => binary(11, B::Mod),
        Kind::StarStar => binary(12, B::Exp),
        _ => binary(0, B::Add),
    }
}

/// Returns what an assignment operator does.
fn assign_op(kind: Kind) -> Option<AssignOp> {
    use BinaryOp as B;
    Some(match kind {
        Kind::Assign => AssignOp::Plain,
        Kind::PlusAssign => AssignOp::Binary(B::Add),
        Kind::MinusAssign => AssignOp::Binary(B::Sub),
        Kind::StarAssign => AssignOp::Binary(B::Mul),
        Kind::SlashAssign => AssignOp::Binary(B::Div),
        Kind::PercentAssign => AssignOp::Binary(B::Mod),
        Kind::StarStarAssign => AssignOp::Binary(B::Exp),
        Kind::ShiftLeftAssign => AssignOp::Binary(B::ShiftLeft),
        Kind::ShiftRightAssign => AssignOp::Binary(B::ShiftRight),
        Kind::ShiftRightUnsignedAssign => AssignOp::Binary(B::ShiftRightUnsigned),
        Kind::AndAssign => AssignOp::Binary(B::BitAnd),
        Kind::OrAssign => AssignOp::Binary(B::BitOr),
        Kind::XorAssign => AssignOp::Binary(B::BitXor),
        Kind::AndAndAssign => AssignOp::Logical(LogicalOp::And),
        Kind::OrOrAssign => AssignOp::Logical(LogicalOp::Or),
        Kind::QuestionQuestionAssign => AssignOp::Logical(LogicalOp::Coalesce),
        _ => return None,
    })
}

impl<'a> Parser<'a> {
    /// Reads an expression, perhaps with commas.
    pub(super) fn expression(&mut self) -> Result<Expr<'a>> {
        let first = self.assign()?;
        if self.token.kind != Kind::Comma {
            return Ok(first);
        }
        let mut all = vec![first];
        while self.eat(Kind::Comma)? {
            all.push(self.assign()?);
        }
        Ok(Expr {
            at: first.at,
            kind: ExprKind::Sequence(self.arena.add_slice(&all)),
        })
    }

    /// Reads an expression in which `in` is an operator.
    pub(super) fn expression_with_in(&mut self) -> Result<Expr<'a>> {
        let old = std::mem::replace(&mut self.allow_in, true);
        let expr = self.expression();
        self.allow_in = old;
        expr
    }

    /// Reads an expression without commas.
    pub(super) fn assign(&mut self) -> Result<Expr<'a>> {
        let outer = self.pending.take();
        let expr = self.assign_or_pattern()?;
        self.refuse_pending()?;
        self.pending = outer;
        Ok(expr)
    }

    /// Reads an expression without commas in which `in` is an operator.
    pub(super) fn assign_with_in(&mut self) -> Result<Expr<'a>> {
        let old = std::mem::replace(&mut self.allow_in, true);
        let expr = self.assign();
        self.allow_in = old;
        expr
    }

    /// Fails if an object literal is only valid as a pattern.
    pub(super) fn refuse_pending(&mut self) -> Result<()> {
        match self.pending.take() {
            Some((at, message)) => error(at as usize, message),
            None => Ok(()),
        }
    }

    /// Reads an expression without commas that may turn out to be a pattern.
    pub(super) fn assign_or_pattern(&mut self) -> Result<Expr<'a>> {
        self.check_stack()?;
        let start = self.token.start;
        if self.context.is_generator && self.is_word(known::YIELD) {
            return self.yield_expression();
        }
        let outer = self.pending.take();
        let left = self.conditional()?;
        if self.token.kind == Kind::Arrow {
            let is_head = matches!(left.kind, ExprKind::Sequence([])) && left.at == start;
            return match self.arrow.take() {
                Some(head) if is_head && !self.token.after_line => {
                    self.pending = outer;
                    self.arrow_function(head)
                }
                _ => self.unexpected(),
            };
        }
        let Some(op) = assign_op(self.token.kind) else {
            if self.pending.is_some()
                && !matches!(left.kind, ExprKind::Object(_) | ExprKind::Array(_))
            {
                self.refuse_pending()?;
            }
            self.pending = outer.or(self.pending);
            return Ok(left);
        };
        let at = self.token.start;
        let target = if op == AssignOp::Plain {
            self.pending = None;
            self.pattern_of(&left, false)?
        } else {
            self.refuse_pending()?;
            self.simple_target(&left, matches!(op, AssignOp::Logical(_)), BAD_TARGET)?
        };
        self.advance()?;
        let value = self.assign()?;
        self.pending = outer;
        Ok(Expr {
            at,
            kind: ExprKind::Assign(op, self.arena.add(target), self.keep(value)),
        })
    }

    /// Turns an expression into something with one place for a value.
    /// `no_call` forbids calls also where old scripts may have them.
    pub(super) fn simple_target(
        &mut self,
        expr: &Expr<'a>,
        no_call: bool,
        message: &str,
    ) -> Result<Pattern<'a>> {
        match expr.kind {
            ExprKind::Ident(name) => {
                self.check_binding(name, expr.at)?;
                Ok(Pattern::Ident(name, expr.at))
            }
            ExprKind::Member(_, _, false, _)
            | ExprKind::Index(_, _, false, _)
            | ExprKind::PrivateMember(_, _, false, _)
            | ExprKind::SuperMember(_)
            | ExprKind::SuperIndex(_) => Ok(Pattern::Target(self.keep(*expr))),
            ExprKind::Call { .. } if !self.context.strict && !no_call => {
                Ok(Pattern::Target(self.keep(*expr)))
            }
            ExprKind::Paren(inner) => {
                self.simple_target(inner, no_call, message)?;
                Ok(Pattern::Target(self.keep(*expr)))
            }
            _ => error(expr.at as usize, message),
        }
    }

    /// Turns an expression into a pattern. With `declares` it may only consist
    /// of names.
    pub(super) fn pattern_of(&mut self, expr: &Expr<'a>, declares: bool) -> Result<Pattern<'a>> {
        match expr.kind {
            ExprKind::Array(items) => {
                let mut elements = Vec::with_capacity(items.len());
                let mut rest = None;
                for (at, item) in items.iter().enumerate() {
                    match item {
                        Item::Hole => elements.push(None),
                        Item::One(expr) => elements.push(Some(self.element_of(expr, declares)?)),
                        Item::Spread(expr) => {
                            if at + 1 != items.len() || self.comma_after_spread(expr) {
                                return error(
                                    expr.at as usize,
                                    "Rest element must be last element",
                                );
                            }
                            let inner = self.pattern_of(expr, declares)?;
                            refuse_call(&inner)?;
                            rest = Some(self.arena.add(inner));
                        }
                    }
                }
                Ok(Pattern::Array {
                    at: expr.at,
                    elements: self.arena.add_slice(&elements),
                    rest,
                })
            }
            ExprKind::Object(properties) => {
                let mut found = Vec::with_capacity(properties.len());
                let mut rest = None;
                for (at, property) in properties.iter().enumerate() {
                    match property {
                        Property::Value(key, value) => {
                            found.push((*key, self.element_of(value, declares)?));
                        }
                        Property::Prototype(value) => {
                            let element = self.element_of(value, declares)?;
                            found.push((Key::Name(known::PROTO), element));
                        }
                        Property::Spread(expr) => {
                            if at + 1 != properties.len() || self.comma_after_spread(expr) {
                                return error(
                                    expr.at as usize,
                                    "Rest element must be last element",
                                );
                            }
                            let inner = if declares {
                                self.pattern_of(expr, true)?
                            } else {
                                self.simple_target(expr, true, "`...` must be followed by an assignable reference in assignment contexts")?
                            };
                            if declares && !matches!(inner, Pattern::Ident(..)) {
                                return error(
                                    expr.at as usize,
                                    "`...` must be followed by an identifier in declaration contexts",
                                );
                            }
                            rest = Some(self.arena.add(inner));
                        }
                        Property::Method(..) | Property::Getter(..) | Property::Setter(..) => {
                            return error(
                                expr.at as usize,
                                "Invalid destructuring assignment target",
                            );
                        }
                    }
                }
                Ok(Pattern::Object {
                    at: expr.at,
                    properties: self.arena.add_slice(&found),
                    rest,
                })
            }
            ExprKind::Ident(_) => self.simple_target(expr, false, BAD_TARGET),
            _ if declares => error(expr.at as usize, "Invalid destructuring assignment target"),
            _ => self.simple_target(expr, false, BAD_TARGET),
        }
    }

    /// Reports whether a comma follows the operand of `...` in the source.
    fn comma_after_spread(&self, expr: &Expr<'a>) -> bool {
        self.spread_commas.contains(&expr.at)
    }

    /// Turns an expression into a pattern with a default.
    pub(super) fn element_of(&mut self, expr: &Expr<'a>, declares: bool) -> Result<Element<'a>> {
        if let ExprKind::Assign(AssignOp::Plain, target, value) = expr.kind {
            if declares {
                self.check_declares(target)?;
            }
            refuse_call(target)?;
            return Ok(Element {
                pattern: *target,
                default: Some(value),
            });
        }
        let pattern = self.pattern_of(expr, declares)?;
        refuse_call(&pattern)?;
        Ok(Element {
            pattern,
            default: None,
        })
    }

    /// Fails if a pattern has something else than names in it.
    fn check_declares(&self, pattern: &Pattern<'a>) -> Result<()> {
        match pattern {
            Pattern::Ident(..) => Ok(()),
            Pattern::Target(expr) => {
                error(expr.at as usize, "Invalid destructuring assignment target")
            }
            Pattern::Object {
                properties, rest, ..
            } => {
                for (_, element) in *properties {
                    self.check_declares(&element.pattern)?;
                }
                rest.map_or(Ok(()), |rest| self.check_declares(rest))
            }
            Pattern::Array { elements, rest, .. } => {
                for element in elements.iter().flatten() {
                    self.check_declares(&element.pattern)?;
                }
                rest.map_or(Ok(()), |rest| self.check_declares(rest))
            }
        }
    }

    /// Reads `yield` and its operand.
    fn yield_expression(&mut self) -> Result<Expr<'a>> {
        let token = self.advance()?;
        if self.context.in_params {
            return error(
                token.start as usize,
                "Yield expression not allowed in formal parameter",
            );
        }
        self.last_suspend = token.start + 1;
        let ends = matches!(
            self.token.kind,
            Kind::End
                | Kind::BraceClose
                | Kind::ParenClose
                | Kind::SquareClose
                | Kind::Colon
                | Kind::Comma
                | Kind::Semicolon
                | Kind::In
        );
        let kind = if self.token.after_line || ends {
            ExprKind::Yield(None)
        } else if self.eat(Kind::Star)? {
            let value = self.assign()?;
            ExprKind::YieldAll(self.keep(value))
        } else {
            let value = self.assign()?;
            ExprKind::Yield(Some(self.keep(value)))
        };
        Ok(Expr {
            at: token.start,
            kind,
        })
    }

    /// Reads an expression that may have `? :`.
    fn conditional(&mut self) -> Result<Expr<'a>> {
        let test = self.binary(1)?;
        if self.token.kind != Kind::Question {
            return Ok(test);
        }
        self.refuse_pending()?;
        self.advance()?;
        let yes = self.assign_with_in()?;
        self.expect(Kind::Colon)?;
        let no = self.assign()?;
        Ok(Expr {
            at: test.at,
            kind: ExprKind::Conditional(self.keep(test), self.keep(yes), self.keep(no)),
        })
    }

    /// Reads operands and the operators between them that bind at least as
    /// strongly as asked.
    fn binary(&mut self, least: u8) -> Result<Expr<'a>> {
        let mut left = if self.token.kind == Kind::Private {
            let token = self.advance()?;
            if self.token.kind != Kind::In || !self.allow_in || least > 8 {
                return self.unexpected();
            }
            self.tracker.reference(token.name, token.start);
            self.advance()?;
            let right = self.binary(9)?;
            Expr {
                at: token.start,
                kind: ExprKind::PrivateIn(token.name, self.keep(right)),
            }
        } else {
            self.unary()?
        };
        loop {
            let (strength, op) = infix(self.token.kind);
            if strength < least || strength == 0 || (self.token.kind == Kind::In && !self.allow_in)
            {
                return Ok(left);
            }
            self.check_keyword()?;
            self.refuse_pending()?;
            if matches!(left.kind, ExprKind::Sequence([])) {
                return self.unexpected();
            }
            if strength == 12 && matches!(left.kind, ExprKind::Unary(..) | ExprKind::Await(_)) {
                return error(
                    left.at as usize,
                    "Unary operator used immediately before exponentiation expression. Parenthesis must be used to disambiguate operator precedence",
                );
            }
            let place = self.token;
            self.advance()?;
            let right = self.binary(if strength == 12 { 12 } else { strength + 1 })?;
            let mixes = |expr: &Expr| {
                matches!(
                    expr.kind,
                    ExprKind::Logical(LogicalOp::And | LogicalOp::Or, ..)
                )
            };
            let kind = match op {
                Infix::Binary(op) => ExprKind::Binary(op, self.keep(left), self.keep(right)),
                Infix::Logical(op) => {
                    if op == LogicalOp::Coalesce && (mixes(&left) || mixes(&right)) {
                        return error(place.start as usize, "Unexpected token '??'");
                    }
                    ExprKind::Logical(op, self.keep(left), self.keep(right))
                }
            };
            left = Expr { at: left.at, kind };
        }
    }

    /// Reads an operand with operators before or after it.
    fn unary(&mut self) -> Result<Expr<'a>> {
        let token = self.token;
        let op = match token.kind {
            Kind::Minus => UnaryOp::Minus,
            Kind::Plus => UnaryOp::Plus,
            Kind::Not => UnaryOp::Not,
            Kind::Tilde => UnaryOp::BitNot,
            Kind::Typeof => UnaryOp::Typeof,
            Kind::Void => UnaryOp::Void,
            Kind::Delete => UnaryOp::Delete,
            Kind::PlusPlus | Kind::MinusMinus => {
                self.advance()?;
                let target = self.unary()?;
                self.refuse_pending()?;
                return self.update(token, target, true);
            }
            Kind::Ident if self.is_word(known::AWAIT) && self.context.is_async => {
                return self.await_expression();
            }
            _ => return self.postfix(),
        };
        self.check_stack()?;
        self.check_keyword()?;
        self.advance()?;
        let operand = self.unary()?;
        self.refuse_pending()?;
        if op == UnaryOp::Delete {
            self.check_delete(&operand)?;
        }
        Ok(Expr {
            at: token.start,
            kind: ExprKind::Unary(op, self.keep(operand)),
        })
    }

    /// Fails if something can never be deleted.
    fn check_delete(&self, operand: &Expr<'a>) -> Result<()> {
        match operand.kind {
            ExprKind::Ident(_) if self.context.strict => error(
                operand.at as usize,
                "Delete of an unqualified identifier in strict mode.",
            ),
            ExprKind::PrivateMember(..) => {
                error(operand.at as usize, "Private fields can not be deleted")
            }
            ExprKind::Paren(inner) | ExprKind::Chain(inner) => self.check_delete(inner),
            _ => Ok(()),
        }
    }

    /// Reads `await` and its operand.
    fn await_expression(&mut self) -> Result<Expr<'a>> {
        self.check_stack()?;
        let token = self.advance()?;
        if self.context.in_params {
            return error(
                token.start as usize,
                "Illegal await-expression in formal parameters of async function",
            );
        }
        self.last_suspend = token.start + 1;
        if !self.context.can_return {
            self.has_await = true;
        }
        let operand = self.unary()?;
        self.refuse_pending()?;
        Ok(Expr {
            at: token.start,
            kind: ExprKind::Await(self.keep(operand)),
        })
    }

    /// Puts `++` or `--` around its operand.
    fn update(&mut self, token: Token, target: Expr<'a>, prefix: bool) -> Result<Expr<'a>> {
        let message = if prefix {
            "Invalid left-hand side expression in prefix operation"
        } else {
            "Invalid left-hand side expression in postfix operation"
        };
        self.simple_target(&target, false, message)?;
        Ok(Expr {
            at: if prefix { token.start } else { target.at },
            kind: ExprKind::Update {
                increment: token.kind == Kind::PlusPlus,
                prefix,
                target: self.keep(target),
            },
        })
    }

    /// Reads an operand with `++` or `--` after it.
    fn postfix(&mut self) -> Result<Expr<'a>> {
        let expr = self.left_hand_side()?;
        if matches!(self.token.kind, Kind::PlusPlus | Kind::MinusMinus) && !self.token.after_line {
            self.refuse_pending()?;
            let token = self.advance()?;
            return self.update(token, expr, false);
        }
        Ok(expr)
    }

    /// Reads an operand with calls and property accesses.
    pub(super) fn left_hand_side(&mut self) -> Result<Expr<'a>> {
        let first = match self.token.kind {
            Kind::New => self.new_expression()?,
            Kind::Super => self.super_expression()?,
            Kind::Import => self.import_expression()?,
            _ => self.primary()?,
        };
        self.accesses(first, true)
    }

    /// Reads calls and property accesses after an operand. Without `calls` only
    /// what belongs to the operand of `new`.
    fn accesses(&mut self, mut expr: Expr<'a>, calls: bool) -> Result<Expr<'a>> {
        let mut in_chain = false;
        let mut named_at = expr.at;
        loop {
            let optional = self.token.kind == Kind::OptionalDot;
            let goes_on = matches!(
                self.token.kind,
                Kind::Dot | Kind::SquareOpen | Kind::Template
            ) || (calls
                && matches!(self.token.kind, Kind::ParenOpen | Kind::OptionalDot));
            if !goes_on {
                if optional {
                    return error(
                        self.token.start as usize,
                        "Invalid optional chain from new expression",
                    );
                }
                break;
            }
            if self.pending.is_some() {
                self.refuse_pending()?;
            }
            if matches!(expr.kind, ExprKind::Sequence([])) {
                return self.unexpected();
            }
            in_chain |= optional;
            let mut kind = self.token.kind;
            if optional {
                self.advance()?;
                kind = match self.token.kind {
                    Kind::SquareOpen | Kind::ParenOpen => self.token.kind,
                    Kind::Template => {
                        return error(
                            self.token.start as usize,
                            "Invalid tagged template on optional chain",
                        );
                    }
                    _ => Kind::Dot,
                };
            }
            let mut at = expr.at;
            let made = match kind {
                Kind::Dot => {
                    if !optional {
                        self.advance()?;
                    }
                    let token = self.advance()?;
                    named_at = token.start;
                    let object = self.keep(expr);
                    if token.kind == Kind::Private {
                        self.tracker.reference(token.name, token.start);
                        ExprKind::PrivateMember(object, token.name, optional, named_at)
                    } else {
                        ExprKind::Member(object, self.property_name(token)?, optional, named_at)
                    }
                }
                Kind::SquareOpen => {
                    let bracket = self.advance()?.start;
                    let index = self.expression_with_in()?;
                    self.expect(Kind::SquareClose)?;
                    ExprKind::Index(self.keep(expr), self.keep(index), optional, bracket)
                }
                Kind::ParenOpen => {
                    if matches!(bare(&expr).kind, ExprKind::Ident(known::EVAL)) && !optional {
                        self.evals += 1;
                        self.tracker.note_eval();
                    }
                    at = match expr.kind {
                        ExprKind::Member(..) | ExprKind::PrivateMember(..) => named_at,
                        ExprKind::Index(..) => self.token.start,
                        _ => at,
                    };
                    let args = self.arguments()?;
                    ExprKind::Call {
                        callee: self.keep(expr),
                        args,
                        optional,
                    }
                }
                _ => {
                    if in_chain {
                        return error(
                            self.token.start as usize,
                            "Invalid tagged template on optional chain",
                        );
                    }
                    at = self.token.start;
                    let (quasis, values) = self.template(true)?;
                    ExprKind::Tagged(self.keep(expr), quasis, values)
                }
            };
            expr = Expr { at, kind: made };
        }
        if in_chain {
            expr = Expr {
                at: expr.at,
                kind: ExprKind::Chain(self.keep(expr)),
            };
        }
        Ok(expr)
    }

    /// Returns the name a token stands for after a dot.
    pub(super) fn property_name(&self, token: Token) -> Result<Name> {
        if token.kind == Kind::Ident || token.kind.is_keyword() {
            return Ok(token.name);
        }
        let text = &self.lexer.source[token.start as usize..token.end as usize];
        error(
            token.start as usize,
            if token.kind == Kind::End {
                "Unexpected end of input".to_owned()
            } else {
                format!("Unexpected token '{}'", String::from_utf8_lossy(text))
            },
        )
    }

    /// Reads arguments in parentheses.
    fn arguments(&mut self) -> Result<&'a [Item<'a>]> {
        let items = self.argument_items()?;
        self.refuse_pending()?;
        Ok(self.arena.add_slice(&items))
    }

    /// Reads arguments in parentheses that may turn out to be parameters.
    fn argument_items(&mut self) -> Result<Vec<Item<'a>>> {
        self.expect(Kind::ParenOpen)?;
        let old = std::mem::replace(&mut self.allow_in, true);
        let mut items = Vec::new();
        let mut after_comma = false;
        while self.token.kind != Kind::ParenClose {
            if self.eat(Kind::Ellipsis)? {
                let expr = self.assign_or_pattern()?;
                if self.token.kind == Kind::Comma {
                    self.spread_commas.push(expr.at);
                }
                items.push(Item::Spread(expr));
            } else {
                items.push(Item::One(self.assign_or_pattern()?));
            }
            after_comma = self.token.kind == Kind::Comma;
            if self.token.kind != Kind::ParenClose {
                self.expect(Kind::Comma)?;
            }
        }
        self.allow_in = old;
        self.advance()?;
        if after_comma {
            self.last_comma = self.previous_end;
        }
        Ok(items)
    }

    /// Reads `new` with its operand, or `new.target`.
    fn new_expression(&mut self) -> Result<Expr<'a>> {
        self.check_stack()?;
        self.check_keyword()?;
        let token = self.advance()?;
        if self.eat(Kind::Dot)? {
            if !self.is_word(known::TARGET) {
                return self.unexpected();
            }
            if !self.context.new_target {
                return error(
                    token.start as usize,
                    "new.target expression is not allowed here",
                );
            }
            self.advance()?;
            self.tracker.reference(known::NEW_TARGET, token.start);
            return Ok(Expr {
                at: token.start,
                kind: ExprKind::NewTarget,
            });
        }
        let first = match self.token.kind {
            Kind::New => self.new_expression()?,
            Kind::Super => self.super_expression()?,
            Kind::Import => {
                let expr = self.import_expression()?;
                if matches!(expr.kind, ExprKind::ImportCall(..)) {
                    return error(expr.at as usize, "Cannot use new with import");
                }
                expr
            }
            _ => self.primary()?,
        };
        if matches!(first.kind, ExprKind::SuperCall(_)) {
            return error(first.at as usize, "'super' keyword unexpected here");
        }
        let callee = self.accesses(first, false)?;
        if matches!(callee.kind, ExprKind::Sequence([])) {
            return self.unexpected();
        }
        self.refuse_pending()?;
        let args = if self.token.kind == Kind::ParenOpen {
            self.arguments()?
        } else {
            &[]
        };
        Ok(Expr {
            at: token.start,
            kind: ExprKind::New(self.keep(callee), args),
        })
    }

    /// Reads `super` with what must follow it.
    fn super_expression(&mut self) -> Result<Expr<'a>> {
        self.check_keyword()?;
        let token = self.advance()?;
        let bad = || error(token.start as usize, "'super' keyword unexpected here");
        let kind = match self.token.kind {
            Kind::ParenOpen if self.context.super_call => {
                self.tracker.reference(known::THIS, token.start);
                self.tracker.reference(known::NEW_TARGET, token.start);
                self.tracker.reference(known::FUNCTION, token.start);
                ExprKind::SuperCall(self.arguments()?)
            }
            Kind::Dot if self.context.super_property => {
                self.advance()?;
                let name = self.advance()?;
                if name.kind == Kind::Private {
                    return error(name.start as usize, "Unexpected private field");
                }
                ExprKind::SuperMember(self.property_name(name)?)
            }
            Kind::SquareOpen if self.context.super_property => {
                self.advance()?;
                let index = self.expression_with_in()?;
                self.expect(Kind::SquareClose)?;
                ExprKind::SuperIndex(self.keep(index))
            }
            _ => return bad(),
        };
        if !matches!(kind, ExprKind::SuperCall(_)) {
            self.tracker.reference(known::THIS, token.start);
            self.tracker.reference(known::HOME, token.start);
        }
        Ok(Expr {
            at: token.start,
            kind,
        })
    }

    /// Reads `import()` or `import.meta`.
    fn import_expression(&mut self) -> Result<Expr<'a>> {
        self.check_keyword()?;
        let token = self.advance()?;
        let mut phase = ImportPhase::Evaluation;
        if self.eat(Kind::Dot)? {
            if self.is_word(known::META) && self.is_module {
                self.advance()?;
                return Ok(Expr {
                    at: token.start,
                    kind: ExprKind::ImportMeta,
                });
            }
            phase = if self.is_word(known::DEFER) {
                ImportPhase::Defer
            } else if self.is_word(known::SOURCE) {
                ImportPhase::Source
            } else if self.is_word(known::META) {
                return error(
                    token.start as usize,
                    "Cannot use 'import.meta' outside a module",
                );
            } else {
                return self.unexpected();
            };
            self.advance()?;
        }
        self.expect(Kind::ParenOpen)?;
        let specifier = self.assign_with_in()?;
        let mut options = None;
        if self.eat(Kind::Comma)? && self.token.kind != Kind::ParenClose {
            let expr = self.assign_with_in()?;
            options = Some(self.keep(expr));
            self.eat(Kind::Comma)?;
        }
        self.expect(Kind::ParenClose)?;
        Ok(Expr {
            at: token.start,
            kind: ExprKind::ImportCall(phase, self.keep(specifier), options),
        })
    }

    /// Reads an operand.
    pub(super) fn primary(&mut self) -> Result<Expr<'a>> {
        let token = self.token;
        let at = token.start;
        self.check_keyword()?;
        let kind = match token.kind {
            Kind::Ident => return self.name_expression(),
            Kind::Number => {
                if token.escaped && self.context.strict {
                    return error(
                        at as usize,
                        "Octal literals are not allowed in strict mode.",
                    );
                }
                self.advance()?;
                ExprKind::Number(token.number)
            }
            Kind::String => {
                self.check_string(token)?;
                self.advance()?;
                ExprKind::String(token.name)
            }
            Kind::BigInt => {
                self.advance()?;
                ExprKind::BigInt(token.name)
            }
            Kind::This => {
                self.advance()?;
                self.tracker.reference(known::THIS, at);
                ExprKind::This
            }
            Kind::Null => {
                self.advance()?;
                ExprKind::Null
            }
            Kind::True | Kind::False => {
                self.advance()?;
                ExprKind::Boolean(token.kind == Kind::True)
            }
            Kind::Template => {
                let (quasis, values) = self.template(false)?;
                ExprKind::Template(quasis, values)
            }
            Kind::ParenOpen => return self.parenthesized(),
            Kind::SquareOpen => self.array()?,
            Kind::BraceOpen => self.object()?,
            Kind::Function => {
                self.advance()?;
                self.function_expression(at, false)?
            }
            Kind::Class => ExprKind::Class(self.class(false)?),
            Kind::Slash | Kind::SlashAssign => self.regex(at)?,
            _ => return self.unexpected(),
        };
        Ok(Expr { at, kind })
    }

    /// Fails if a string has escapes that strict mode forbids.
    pub(super) fn check_string(&self, token: Token) -> Result<()> {
        if token.escaped && self.context.strict {
            return error(
                token.start as usize,
                "Octal escape sequences are not allowed in strict mode.",
            );
        }
        Ok(())
    }

    /// Reads a regular expression.
    fn regex(&mut self, at: u32) -> Result<ExprKind<'a>> {
        let (pattern, flags) = self.lexer.regex(at as usize, &mut self.names)?;
        let text = self.names.display(flags);
        let Some(parsed) = regex::Flags::parse(&text) else {
            return error(at as usize, "Invalid regular expression flags");
        };
        let units = decode_wtf8(self.names.text(pattern));
        if let Err(message) = regex::check(&units, parsed) {
            let pattern = self.names.display(pattern);
            return error(
                at as usize,
                format!("Invalid regular expression: /{pattern}/{text}: {message}"),
            );
        }
        self.token.end = self.lexer.at as u32;
        self.advance()?;
        Ok(ExprKind::Regex(pattern, flags))
    }

    /// Reads an operand that begins with a name.
    fn name_expression(&mut self) -> Result<Expr<'a>> {
        let token = self.token;
        let at = token.start;
        let mark = self.tracker.mark();
        self.tracker.unmark(mark);
        let evals = self.evals;
        self.check_name(token.name, at)?;
        self.advance()?;
        if token.name == known::ASYNC && !token.escaped && !self.token.after_line {
            let kind = self.token.kind;
            match kind {
                Kind::Function => {
                    self.check_keyword()?;
                    self.advance()?;
                    return Ok(Expr {
                        at,
                        kind: self.function_expression(at, true)?,
                    });
                }
                Kind::Ident if self.peek()?.kind == Kind::Arrow => {
                    let name = self.advance()?;
                    if name.name == known::AWAIT {
                        return error(name.start as usize, "Unexpected reserved word");
                    }
                    self.check_name(name.name, name.start)?;
                    let param = Expr {
                        at: name.start,
                        kind: ExprKind::Ident(name.name),
                    };
                    self.arrow = Some(ArrowHead {
                        items: vec![Item::One(param)],
                        mark,
                        start: at,
                        is_async: true,
                        has_eval: false,
                    });
                    return Ok(Expr {
                        at,
                        kind: ExprKind::Sequence(&[]),
                    });
                }
                Kind::ParenOpen => return self.async_call_or_arrow(at),
                _ => {}
            }
        }
        if self.token.kind == Kind::Arrow {
            let param = Expr {
                at,
                kind: ExprKind::Ident(token.name),
            };
            self.arrow = Some(ArrowHead {
                items: vec![Item::One(param)],
                mark,
                start: at,
                is_async: false,
                has_eval: self.evals != evals,
            });
            return Ok(Expr {
                at,
                kind: ExprKind::Sequence(&[]),
            });
        }
        self.tracker.reference(token.name, at);
        Ok(Expr {
            at,
            kind: ExprKind::Ident(token.name),
        })
    }

    /// Reads what follows `async` when that is a parenthesis.
    fn async_call_or_arrow(&mut self, at: u32) -> Result<Expr<'a>> {
        let mark = self.tracker.mark();
        let evals = self.evals;
        let outer = self.pending.take();
        let items = self.argument_items()?;
        self.tracker.unmark(mark);
        if self.token.kind == Kind::Arrow && !self.token.after_line {
            self.pending = outer;
            if self.last_await_name > at {
                return error(
                    self.last_await_name as usize - 1,
                    "Unexpected reserved word",
                );
            }
            self.arrow = Some(ArrowHead {
                items,
                mark,
                start: at,
                is_async: true,
                has_eval: self.evals != evals,
            });
            return Ok(Expr {
                at,
                kind: ExprKind::Sequence(&[]),
            });
        }
        self.refuse_pending()?;
        self.pending = outer;
        self.tracker.reference(known::ASYNC, at);
        let callee = Expr {
            at,
            kind: ExprKind::Ident(known::ASYNC),
        };
        Ok(Expr {
            at,
            kind: ExprKind::Call {
                callee: self.keep(callee),
                args: self.arena.add_slice(&items),
                optional: false,
            },
        })
    }

    /// Reads an expression in parentheses or the parameters of an arrow
    /// function.
    fn parenthesized(&mut self) -> Result<Expr<'a>> {
        let at = self.token.start;
        let mark = self.tracker.mark();
        let evals = self.evals;
        let outer = self.pending.take();
        let items = self.argument_items()?;
        self.tracker.unmark(mark);
        if self.token.kind == Kind::Arrow {
            self.pending = outer;
            self.arrow = Some(ArrowHead {
                items,
                mark,
                start: at,
                is_async: false,
                has_eval: self.evals != evals,
            });
            return Ok(Expr {
                at,
                kind: ExprKind::Sequence(&[]),
            });
        }
        self.refuse_pending()?;
        self.pending = outer;
        if items.is_empty() || self.last_comma == self.previous_end {
            return error(self.previous_end as usize - 1, "Unexpected token ')'");
        }
        let mut all = Vec::with_capacity(items.len());
        for item in &items {
            match item {
                Item::One(expr) => all.push(*expr),
                _ => return error(at as usize, "Unexpected token '...'"),
            }
        }
        let inner = match all[..] {
            [one] => one,
            _ => Expr {
                at: all[0].at,
                kind: ExprKind::Sequence(self.arena.add_slice(&all)),
            },
        };
        Ok(Expr {
            at,
            kind: ExprKind::Paren(self.keep(inner)),
        })
    }

    /// Reads an array literal.
    fn array(&mut self) -> Result<ExprKind<'a>> {
        self.advance()?;
        let old = std::mem::replace(&mut self.allow_in, true);
        let mut items = Vec::new();
        while self.token.kind != Kind::SquareClose {
            match self.token.kind {
                Kind::Comma => {
                    self.advance()?;
                    items.push(Item::Hole);
                    continue;
                }
                Kind::Ellipsis => {
                    self.advance()?;
                    let expr = self.assign_or_pattern()?;
                    if self.token.kind == Kind::Comma {
                        self.spread_commas.push(expr.at);
                    }
                    items.push(Item::Spread(expr));
                }
                _ => items.push(Item::One(self.assign_or_pattern()?)),
            }
            if self.token.kind != Kind::SquareClose {
                self.expect(Kind::Comma)?;
            }
        }
        self.allow_in = old;
        self.advance()?;
        Ok(ExprKind::Array(self.arena.add_slice(&items)))
    }

    /// Reads the name of a property. Returns it with the token it began with.
    pub(super) fn key(&mut self) -> Result<(Key<'a>, Token)> {
        let token = self.advance()?;
        let key = match token.kind {
            Kind::String => {
                self.check_string(token)?;
                Key::Name(token.name)
            }
            Kind::Number => {
                if token.escaped && self.context.strict {
                    return error(
                        token.start as usize,
                        "Octal literals are not allowed in strict mode.",
                    );
                }
                Key::Number(token.number)
            }
            Kind::BigInt => {
                let expr = Expr {
                    at: token.start,
                    kind: ExprKind::BigInt(token.name),
                };
                Key::Computed(self.keep(expr))
            }
            Kind::SquareOpen => {
                let expr = self.assign_with_in()?;
                self.expect(Kind::SquareClose)?;
                Key::Computed(self.keep(expr))
            }
            Kind::Private => Key::Private(token.name),
            _ => Key::Name(self.property_name(token)?),
        };
        Ok((key, token))
    }

    /// Reports whether the next token begins the name of a property.
    pub(super) fn at_key(&self) -> bool {
        let kind = self.token.kind;
        matches!(
            kind,
            Kind::Ident
                | Kind::String
                | Kind::Number
                | Kind::BigInt
                | Kind::SquareOpen
                | Kind::Private
        ) || kind.is_keyword()
    }

    /// Reads an object literal.
    fn object(&mut self) -> Result<ExprKind<'a>> {
        self.advance()?;
        let old = std::mem::replace(&mut self.allow_in, true);
        let mut properties = Vec::new();
        let mut has_prototype = false;
        while self.token.kind != Kind::BraceClose {
            let property = self.property()?;
            if matches!(property, Property::Prototype(_)) {
                if has_prototype && self.pending.is_none() {
                    self.pending = Some((
                        self.previous_end,
                        "Duplicate __proto__ fields are not allowed in object literals",
                    ));
                }
                has_prototype = true;
            }
            properties.push(property);
            if self.token.kind != Kind::BraceClose {
                self.expect(Kind::Comma)?;
            }
        }
        self.allow_in = old;
        self.advance()?;
        Ok(ExprKind::Object(self.arena.add_slice(&properties)))
    }

    /// Reads one property of an object literal.
    fn property(&mut self) -> Result<Property<'a>> {
        let start = self.token.start;
        if self.eat(Kind::Ellipsis)? {
            let expr = self.assign_or_pattern()?;
            if self.token.kind == Kind::Comma {
                self.spread_commas.push(expr.at);
            }
            return Ok(Property::Spread(expr));
        }
        let mut is_generator = self.eat(Kind::Star)?;
        let mut is_async = false;
        let mut kind = FunctionKind::Method;
        if !is_generator && self.token.kind == Kind::Ident && !self.token.escaped {
            let word = self.token.name;
            if matches!(word, known::ASYNC | known::GET | known::SET) {
                let next = self.peek()?;
                let starts_key = matches!(
                    next.kind,
                    Kind::Ident
                        | Kind::String
                        | Kind::Number
                        | Kind::BigInt
                        | Kind::SquareOpen
                        | Kind::Private
                ) || next.kind.is_keyword();
                if word == known::ASYNC {
                    if (starts_key || next.kind == Kind::Star) && !next.after_line {
                        self.advance()?;
                        is_async = true;
                        is_generator = self.eat(Kind::Star)?;
                    }
                } else if starts_key {
                    self.advance()?;
                    kind = if word == known::GET {
                        FunctionKind::Getter
                    } else {
                        FunctionKind::Setter
                    };
                }
            }
        }
        if self.token.kind == Kind::Private {
            return self.unexpected();
        }
        let (key, token) = self.key()?;
        let is_method = is_generator || is_async || kind != FunctionKind::Method;
        if is_method || self.token.kind == Kind::ParenOpen {
            let function = self.method(kind, is_async, is_generator, start)?;
            return Ok(match kind {
                FunctionKind::Getter => Property::Getter(key, function),
                FunctionKind::Setter => Property::Setter(key, function),
                _ => Property::Method(key, function),
            });
        }
        if self.eat(Kind::Colon)? {
            let value = self.assign_or_pattern()?;
            let is_prototype = matches!(key, Key::Name(known::PROTO));
            return Ok(if is_prototype {
                Property::Prototype(value)
            } else {
                Property::Value(key, value)
            });
        }
        if token.kind != Kind::Ident {
            if token.kind.is_keyword() || !matches!(token.kind, Kind::String | Kind::Number) {
                let text = &self.lexer.source[token.start as usize..token.end as usize];
                let text = String::from_utf8_lossy(text);
                return error(token.start as usize, format!("Unexpected token '{text}'"));
            }
            return self.unexpected();
        }
        self.check_name(token.name, token.start)?;
        self.tracker.reference(token.name, token.start);
        let mut value = Expr {
            at: token.start,
            kind: ExprKind::Ident(token.name),
        };
        if self.token.kind == Kind::Assign {
            self.check_binding(token.name, token.start)?;
            let place = self.token.start;
            self.advance()?;
            let default = self.assign_with_in()?;
            self.pending = self
                .pending
                .or(Some((place, "Invalid shorthand property initializer")));
            let pattern = Pattern::Ident(token.name, token.start);
            value.kind =
                ExprKind::Assign(AssignOp::Plain, self.arena.add(pattern), self.keep(default));
        }
        Ok(Property::Value(key, value))
    }

    /// Reads a template. `tagged` allows escapes that are not valid.
    fn template(&mut self, tagged: bool) -> Result<(&'a [Quasi], &'a [Expr<'a>])> {
        let mut quasis = Vec::new();
        let mut values = Vec::new();
        loop {
            let token = self.token;
            if token.cooked.is_none() && !tagged {
                return error(token.start as usize, "Invalid escape sequence in template");
            }
            quasis.push(Quasi {
                cooked: token.cooked,
                raw: token.name,
            });
            self.advance()?;
            if token.is_tail {
                break;
            }
            values.push(self.expression_with_in()?);
            if self.token.kind != Kind::BraceClose {
                return self.unexpected();
            }
            self.lexer.at = self.token.end as usize;
            self.token.cooked = None;
            self.token.escaped = false;
            self.lexer.template(&mut self.token, &mut self.names)?;
        }
        Ok((self.arena.add_slice(&quasis), self.arena.add_slice(&values)))
    }
}
