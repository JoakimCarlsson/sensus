//! Reads and checks expressions.

use super::library::{self, Duty};
use super::parser::{Meaning, Parsed, Parser};
use super::tokens::Token;
use super::tree::{Base, Binary, BuiltIn, Expression, Form, Role, Type, Unary};
use super::{Stage, limits, lower};
use std::sync::Arc;

/// Returns the operation of a symbol with how strongly it binds.
fn binary_symbol(symbol: &str) -> Option<(Binary, u8)> {
    Some(match symbol {
        "||" => (Binary::Any, 1),
        "^^" => (Binary::Either, 2),
        "&&" => (Binary::Both, 3),
        "|" => (Binary::Or, 4),
        "^" => (Binary::ExclusiveOr, 5),
        "&" => (Binary::And, 6),
        "==" => (Binary::Equal, 7),
        "!=" => (Binary::Unequal, 7),
        "<" => (Binary::Less, 8),
        ">" => (Binary::Greater, 8),
        "<=" => (Binary::LessEqual, 8),
        ">=" => (Binary::GreaterEqual, 8),
        "<<" => (Binary::ShiftLeft, 9),
        ">>" => (Binary::ShiftRight, 9),
        "+" => (Binary::Add, 10),
        "-" => (Binary::Subtract, 10),
        "*" => (Binary::Multiply, 11),
        "/" => (Binary::Divide, 11),
        "%" => (Binary::Remainder, 11),
        _ => return None,
    })
}

/// Returns what a symbol such as `+=` does before it stores.
fn assign_symbol(symbol: &str) -> Option<Option<Binary>> {
    if symbol == "=" {
        return Some(None);
    }
    let operation = symbol.strip_suffix('=')?;
    let (operation, strength) = binary_symbol(operation)?;
    (!matches!(strength, 1..=3 | 7 | 8)).then_some(Some(operation))
}

/// Makes an expression of its parts.
fn make(form: Form, kind: Type) -> Expression {
    let mut depth = 0;
    form.each_part(&mut |part| depth = depth.max(part.depth));
    Expression {
        form,
        kind,
        depth: depth.saturating_add(1),
    }
}

/// Makes a constant.
fn constant(words: impl Into<Arc<[u32]>>, kind: Type) -> Expression {
    make(Form::Constant(words.into()), kind)
}

/// Whether the value is known.
fn is_constant(expression: &Expression) -> bool {
    matches!(expression.form, Form::Constant(_))
}

impl Parser {
    /// Makes an expression and computes it if all its parts are known.
    fn finish(&self, form: Form, kind: Type) -> Parsed<Expression> {
        let mut is_known = true;
        form.each_part(&mut |part| is_known &= is_constant(part));
        let expression = make(form, kind);
        if usize::from(expression.depth) > limits::DEPTH {
            return Err(super::tokens::Fault::whole("Expression too complex."));
        }
        if is_known && let Some(value) = lower::evaluate(&expression) {
            return Ok(constant(value, expression.kind));
        }
        Ok(expression)
    }

    /// Reads expressions separated by commas.
    pub fn expression(&mut self) -> Parsed<Expression> {
        let mut left = self.assignment()?;
        while self.take(",") {
            let right = self.assignment()?;
            for side in [&left, &right] {
                let is_refused =
                    self.is_modern() && (side.kind.base == Base::Void || side.kind.has_list());
                if is_refused {
                    let reason = "sequence operator is not allowed for void, arrays, or structs containing arrays";
                    return Err(self.fault(",", reason));
                }
            }
            let kind = right.kind.clone();
            if !self.is_modern() && is_constant(&left) && is_constant(&right) {
                left = right;
                continue;
            }
            let parts = Box::new([left, right]);
            left = make(Form::Sequence(parts), kind);
            self.check_depth(&left)?;
        }
        Ok(left)
    }

    /// Refuses expressions that are too deep.
    fn check_depth(&self, expression: &Expression) -> Parsed<()> {
        if usize::from(expression.depth) > limits::DEPTH {
            return Err(super::tokens::Fault::whole("Expression too complex."));
        }
        Ok(())
    }

    /// Reads an expression without commas.
    pub fn assignment(&mut self) -> Parsed<Expression> {
        self.enter()?;
        let left = self.binary(1)?;
        let out = if self.take("?") {
            self.choice(left)?
        } else {
            let operation = match self.peek() {
                Token::Symbol(symbol) => {
                    assign_symbol(symbol).map(|operation| (operation, *symbol))
                }
                _ => None,
            };
            match operation {
                Some((operation, symbol)) => {
                    self.advance();
                    self.check_target(&left, "assign")?;
                    let right = self.assignment()?;
                    self.assign(operation, symbol, left, right)?
                }
                None => left,
            }
        };
        self.leave();
        Ok(out)
    }

    /// Makes an assignment.
    fn assign(
        &mut self,
        operation: Option<Binary>,
        symbol: &str,
        left: Expression,
        right: Expression,
    ) -> Parsed<Expression> {
        let kind = left.kind.clone();
        let result = match operation {
            None => {
                if kind.has_sampler() {
                    let reason = "undefined operation for structs containing samplers";
                    return Err(self.fault("=", reason));
                }
                if !self.is_modern() && kind.list.is_some() {
                    return Err(self.fault("=", "Invalid operation for arrays"));
                }
                if !self.is_modern() && kind.has_list() {
                    let reason = "undefined operation for structs containing arrays";
                    return Err(self.fault("=", reason));
                }
                right.kind.clone()
            }
            Some(operation) => self.binary_kind(operation, symbol, &left, &right)?,
        };
        if result != kind || kind.base == Base::Void {
            let reason = format!("cannot convert from '{}' to '{kind}'", right.kind);
            return Err(self.fault("assign", reason));
        }
        self.finish(
            Form::Assign(operation, Box::new(left), Box::new(right)),
            kind,
        )
    }

    /// Reads what follows a question mark.
    fn choice(&mut self, condition: Expression) -> Parsed<Expression> {
        if condition.kind != Type::BOOL {
            return Err(self.fault("", "boolean expression expected"));
        }
        self.depth -= 1;
        let then = self.expression()?;
        self.depth += 1;
        self.expect(":")?;
        let other = self.assignment()?;
        if then.kind != other.kind {
            let reason = format!(
                "mismatching ternary operator operand types '{} and '{}'",
                then.kind, other.kind
            );
            return Err(self.fault("?:", reason));
        }
        let kind = then.kind.clone();
        let reason = match &kind.base {
            Base::Void => "ternary operator is not allowed for void",
            Base::Sampler(..) => "ternary operator is not allowed for opaque types",
            _ if kind.list.is_some() => {
                "ternary operator is not allowed for arrays in ESSL 1.0 and webgl"
            }
            Base::Struct(_) => {
                "ternary operator is not allowed for structures in ESSL 1.0 and webgl"
            }
            _ => {
                return self.finish(Form::Choice(Box::new([condition, then, other])), kind);
            }
        };
        Err(self.fault("?:", reason))
    }

    /// Reads operations that bind at least as strongly as `least`.
    fn binary(&mut self, least: u8) -> Parsed<Expression> {
        let mut left = self.unary()?;
        loop {
            let Token::Symbol(symbol) = *self.peek() else {
                return Ok(left);
            };
            let Some((operation, strength)) = binary_symbol(symbol) else {
                return Ok(left);
            };
            if strength < least {
                return Ok(left);
            }
            self.advance();
            let right = self.binary(strength + 1)?;
            let kind = self.binary_kind(operation, symbol, &left, &right)?;
            left = self.finish(
                Form::Binary(operation, Box::new(left), Box::new(right)),
                kind,
            )?;
        }
    }

    /// Checks the operands of an operation and returns the type of its result.
    fn binary_kind(
        &self,
        operation: Binary,
        symbol: &str,
        left: &Expression,
        right: &Expression,
    ) -> Parsed<Type> {
        let (a, b) = (&left.kind, &right.kind);
        let is_bitwise = matches!(
            operation,
            Binary::And
                | Binary::Or
                | Binary::ExclusiveOr
                | Binary::ShiftLeft
                | Binary::ShiftRight
                | Binary::Remainder
        );
        if is_bitwise && !self.is_modern() {
            let reason = "bit-wise operator supported in GLSL ES 3.00 and above only";
            return Err(self.fault(symbol, reason));
        }
        if a.contains(&|kind| matches!(kind.base, Base::Sampler(..))) {
            let reason = if matches!(a.base, Base::Struct(_)) {
                "undefined operation for structs containing samplers"
            } else {
                "Invalid operation for variables with an opaque type"
            };
            return Err(self.fault(symbol, reason));
        }
        let mismatch = || {
            let reason = format!(
                "wrong operand types - no operation '{symbol}' exists that takes a left-hand operand of type '{a}' and a right operand of type '{b}' (or there is no acceptable conversion)"
            );
            self.fault(symbol, reason)
        };
        match operation {
            Binary::Equal | Binary::Unequal => {
                if a != b || a.base == Base::Void {
                    return Err(mismatch());
                }
                if !self.is_modern() && a.has_list() {
                    let reason = if a.list.is_some() {
                        "Invalid operation for arrays"
                    } else {
                        "undefined operation for structs containing arrays"
                    };
                    return Err(self.fault(symbol, reason));
                }
                return Ok(Type::BOOL);
            }
            Binary::Less | Binary::Greater | Binary::LessEqual | Binary::GreaterEqual => {
                if a != b {
                    return Err(mismatch());
                }
                if !a.is_scalar() || a.base == Base::Bool {
                    let reason = "comparison operator only defined for scalars";
                    return Err(self.fault(symbol, reason));
                }
                return Ok(Type::BOOL);
            }
            Binary::Both | Binary::Either | Binary::Any => {
                for (side, kind) in [("Left", a), ("Right", b)] {
                    if *kind != Type::BOOL {
                        let reason = format!("{side} hand side of {symbol} must be a scalar bool");
                        return Err(self.fault(symbol, reason));
                    }
                }
                return Ok(Type::BOOL);
            }
            _ => {}
        }
        if !a.is_basic() || !b.is_basic() || a.base == Base::Bool || b.base == Base::Bool {
            return Err(mismatch());
        }
        if matches!(operation, Binary::ShiftLeft | Binary::ShiftRight) {
            let is_fine = a.is_whole() && b.is_whole() && (b.rows == 1 || a.rows == b.rows);
            return if is_fine {
                Ok(a.clone())
            } else {
                Err(mismatch())
            };
        }
        if a.base != b.base || is_bitwise && !a.is_whole() {
            return Err(mismatch());
        }
        if a.is_scalar() || b.is_scalar() {
            return Ok(if a.is_scalar() { b.clone() } else { a.clone() });
        }
        if operation == Binary::Multiply && (a.columns > 1 || b.columns > 1) {
            return Self::product_kind(a, b).ok_or_else(mismatch);
        }
        if a == b {
            Ok(a.clone())
        } else {
            Err(mismatch())
        }
    }

    /// Returns the type of a product with a matrix, if there is one.
    fn product_kind(a: &Type, b: &Type) -> Option<Type> {
        if a.columns == 1 {
            return (a.rows == b.rows).then(|| Type::vector(Base::Float, b.columns));
        }
        if b.columns == 1 {
            return (a.columns == b.rows).then(|| Type::vector(Base::Float, a.rows));
        }
        (a.columns == b.rows).then(|| Type::matrix(b.columns, a.rows))
    }

    /// Reads signs and what they stand before.
    fn unary(&mut self) -> Parsed<Expression> {
        let Token::Symbol(symbol) = *self.peek() else {
            return self.postfix();
        };
        let operation = match symbol {
            "-" => Some(Unary::Negate),
            "!" => Some(Unary::Not),
            "~" => Some(Unary::Invert),
            "+" | "++" | "--" => None,
            _ => return self.postfix(),
        };
        self.advance();
        self.enter()?;
        let operand = self.unary()?;
        self.leave();
        let kind = operand.kind.clone();
        if symbol == "~" && !self.is_modern() {
            let reason = "bit-wise operator supported in GLSL ES 3.00 and above only";
            return Err(self.fault(symbol, reason));
        }
        let is_fine = match symbol {
            "!" => kind == Type::BOOL,
            "~" => kind.is_basic() && kind.is_whole(),
            _ => kind.is_basic() && kind.base != Base::Bool,
        };
        if matches!(symbol, "++" | "--") {
            self.check_target(&operand, symbol)?;
        }
        if !is_fine {
            return Err(self.fault(symbol, Self::wrong_operand(symbol, &kind)));
        }
        match operation {
            Some(operation) => self.finish(Form::Unary(operation, Box::new(operand)), kind),
            None if symbol == "+" => Ok(operand),
            None => self.finish(Form::Step(Box::new(operand), symbol == "++", true), kind),
        }
    }

    /// Says that an operation does not take a type.
    fn wrong_operand(symbol: &str, kind: &Type) -> String {
        format!(
            "wrong operand type - no operation '{symbol}' exists that takes an operand of type {kind} (or there is no acceptable conversion)"
        )
    }

    /// Reads a value with the indices, members and steps after it.
    fn postfix(&mut self) -> Parsed<Expression> {
        let mut value = self.primary()?;
        loop {
            if self.take("[") {
                let index = self.expression()?;
                self.expect("]")?;
                value = self.index(value, index)?;
            } else if self.take(".") {
                value = self.member(value)?;
            } else if self.is_at("++") || self.is_at("--") {
                let is_up = self.is_at("++");
                let symbol = if is_up { "++" } else { "--" };
                self.advance();
                self.check_target(&value, symbol)?;
                let kind = value.kind.clone();
                if !kind.is_basic() || kind.base == Base::Bool {
                    return Err(self.fault(symbol, Self::wrong_operand(symbol, &kind)));
                }
                value = self.finish(Form::Step(Box::new(value), is_up, false), kind)?;
            } else {
                return Ok(value);
            }
        }
    }

    /// Reads a number, a name, a call or brackets.
    fn primary(&mut self) -> Parsed<Expression> {
        let token = self.peek().clone();
        match token {
            Token::Int(value) => {
                self.advance();
                Ok(constant([value], Type::INT))
            }
            Token::Uint(value) => {
                self.advance();
                Ok(constant([value], Type::scalar(Base::Uint)))
            }
            Token::Float(value) => {
                self.advance();
                Ok(constant([value.to_bits()], Type::FLOAT))
            }
            Token::Symbol("(") => {
                self.advance();
                let value = self.expression()?;
                self.expect(")")?;
                Ok(value)
            }
            Token::Name(name) if matches!(&*name, "true" | "false") => {
                self.advance();
                Ok(constant([u32::from(&*name == "true")], Type::BOOL))
            }
            Token::Name(name) if self.is_type(&name) => {
                if !self.is_constructor() {
                    self.advance();
                    return Err(self.syntax());
                }
                let kind = self.constructor_type()?;
                self.expect("(")?;
                let arguments = self.arguments()?;
                self.construct(kind, arguments)
            }
            _ => {
                let name = self.name()?;
                if self.take("(") {
                    let arguments = self.arguments()?;
                    return self.call(&name, arguments);
                }
                self.variable(&name)
            }
        }
    }

    /// Reads arguments up to the closing bracket.
    fn arguments(&mut self) -> Parsed<Vec<Expression>> {
        let mut out = Vec::new();
        if self.take(")") {
            return Ok(out);
        }
        if matches!(self.peek(), Token::Name(name) if &**name == "void") {
            self.advance();
            self.expect(")")?;
            return Ok(out);
        }
        loop {
            out.push(self.assignment()?);
            if !self.take(",") {
                self.expect(")")?;
                return Ok(out);
            }
        }
    }

    /// Makes the value of a variable.
    fn variable(&mut self, name: &str) -> Parsed<Expression> {
        match self.find(name) {
            Some(Meaning::Variable(variable)) => {
                let entry = &mut self.tree.variables[variable];
                entry.is_used = true;
                if let Some(value) = &entry.value {
                    return Ok(constant(value.clone(), entry.kind.clone()));
                }
                Ok(make(Form::Variable(variable), entry.kind.clone()))
            }
            Some(Meaning::Number(value)) => Ok(constant([value.cast_unsigned()], Type::INT)),
            Some(_) => Err(self.fault(name, "variable expected")),
            None if name == "gl_FragDepthEXT" && self.allowed.version == 100 => {
                Err(self.fault("GL_EXT_frag_depth", "extension is disabled"))
            }
            None => Err(self.fault(name, "undeclared identifier")),
        }
    }

    /// Says which variable an expression is a part of.
    fn root(expression: &Expression) -> Option<usize> {
        match &expression.form {
            Form::Variable(variable) => Some(*variable),
            Form::Member(inner, _) | Form::Index(inner, _) | Form::Swizzle(inner, _) => {
                Self::root(inner)
            }
            _ => None,
        }
    }

    /// Takes an element of a list, a column or a component.
    fn index(&mut self, value: Expression, index: Expression) -> Parsed<Expression> {
        let kind = &value.kind;
        let (count, result) = if let Some(count) = kind.list {
            (count, kind.element())
        } else if kind.is_matrix() {
            (
                u32::from(kind.columns),
                Type::vector(Base::Float, kind.rows),
            )
        } else if kind.is_vector() {
            (u32::from(kind.rows), Type::scalar(kind.base.clone()))
        } else {
            let reason = " left of '[' is not of type array, matrix, or vector ";
            return Err(self.fault("expression", reason));
        };
        if !index.kind.is_scalar() || !index.kind.is_whole() {
            return Err(self.fault("[]", "integer expression required"));
        }
        let root = Self::root(&value);
        if let Form::Constant(words) = &index.form {
            let at = words[0];
            if index.kind.base == Base::Int && at.cast_signed() < 0 {
                return Err(self.fault("[]", "index expression is negative"));
            }
            if at >= count {
                let reason = if kind.list.is_some() {
                    "array index out of range"
                } else if kind.is_matrix() {
                    "matrix field selection out of range"
                } else {
                    "vector field selection out of range"
                };
                return Err(self.fault("[]", reason));
            }
        } else {
            self.check_index(&value, root, &index)?;
            if let Some(root) = root {
                self.tree.variables[root].is_indexed = true;
            }
        }
        self.finish(Form::Index(Box::new(value), Box::new(index)), result)
    }

    /// Checks an index that is not constant.
    fn check_index(
        &self,
        value: &Expression,
        root: Option<usize>,
        index: &Expression,
    ) -> Parsed<()> {
        let role = root.map(|root| self.tree.variables[root].role);
        if self.is_modern() {
            if value.kind.has_sampler() && value.kind.list.is_some() {
                let reason = "array index for samplers must be constant integral expressions";
                return Err(self.fault("[", reason));
            }
            if matches!(role, Some(Role::Block(_))) && matches!(value.form, Form::Variable(_)) {
                let reason =
                    "array index for interface blocks must be constant integral expressions";
                return Err(self.fault("[", reason));
            }
            if role == Some(Role::Color) && value.kind.list.is_some() {
                let reason =
                    "array index for fragment outputs must be constant integral expression";
                return Err(self.fault("[", reason));
            }
            return Ok(());
        }
        let is_free = self.allowed.stage == Stage::Vertex
            && role == Some(Role::Uniform)
            && !value.kind.has_sampler();
        if is_free {
            return Ok(());
        }
        let mut is_fine = true;
        index.walk(&mut |part| {
            if let Form::Variable(variable) = part.form {
                is_fine &= self.tree.variables[variable].is_counter;
            }
        });
        if is_fine {
            return Ok(());
        }
        Err(self.fault(
            "index",
            "Index expression can only contain const or loop symbols",
        ))
    }

    /// Reads what follows a dot.
    fn member(&mut self, value: Expression) -> Parsed<Expression> {
        let Token::Name(name) = self.peek().clone() else {
            return Err(self.syntax());
        };
        self.advance();
        if value.kind.list.is_some() {
            if self.is_modern() && &*name == "length" && self.take("(") {
                self.expect(")")?;
                let count = value.kind.list.unwrap_or(0);
                let mut has_effect = false;
                value.walk(&mut |part| {
                    has_effect |= matches!(
                        part.form,
                        Form::Assign(..) | Form::Step(..) | Form::Call(..)
                    );
                });
                let count = constant([count], Type::INT);
                if has_effect {
                    return Ok(make(Form::Sequence(Box::new([value, count])), Type::INT));
                }
                return Ok(count);
            }
            return Err(self.fault(".", "cannot apply dot operator to an array"));
        }
        if let Base::Struct(structure) = &value.kind.base {
            let Some(at) = structure
                .members
                .iter()
                .position(|member| member.name == *name)
            else {
                return Err(self.fault(&*name, " no such field in structure"));
            };
            let kind = structure.members[at].kind.clone();
            let at = u32::try_from(at).unwrap_or(u32::MAX);
            return self.finish(Form::Member(Box::new(value), at), kind);
        }
        if !value.kind.is_vector() {
            let reason =
                " field selection requires structure, vector, or interface block on left hand side";
            return Err(self.fault(&*name, reason));
        }
        let sets = ["xyzw", "rgba", "stpq"];
        let set = sets
            .iter()
            .find(|set| name.chars().all(|letter| set.contains(letter)));
        let Some(set) = set.filter(|_| name.len() <= 4) else {
            return Err(self.fault(&*name, "illegal vector field selection"));
        };
        let picked: Vec<u8> = name
            .bytes()
            .filter_map(|letter| set.bytes().position(|other| other == letter))
            .filter_map(|at| u8::try_from(at).ok())
            .collect();
        if picked.iter().any(|at| *at >= value.kind.rows) {
            return Err(self.fault(&*name, "vector field selection out of range"));
        }
        let rows = u8::try_from(picked.len()).unwrap_or(1);
        let kind = Type::vector(value.kind.base.clone(), rows);
        self.finish(Form::Swizzle(Box::new(value), picked), kind)
    }

    /// Refuses to store into what is no place or may not change.
    fn check_target(&self, target: &Expression, symbol: &str) -> Parsed<()> {
        let mut inner = target;
        loop {
            match &inner.form {
                Form::Variable(_) => break,
                Form::Swizzle(value, picked) => {
                    let is_twice = picked
                        .iter()
                        .enumerate()
                        .any(|(at, one)| picked[..at].contains(one));
                    if is_twice {
                        let reason = " l-value of swizzle cannot have duplicate components";
                        return Err(self.fault(symbol, reason));
                    }
                    inner = value;
                }
                Form::Member(value, _) | Form::Index(value, _) => inner = value,
                Form::Constant(_) => {
                    return Err(self.fault(symbol, "l-value required (can't modify a const)"));
                }
                _ => return Err(self.fault(symbol, " l-value required")),
            }
        }
        let Form::Variable(variable) = inner.form else {
            return Ok(());
        };
        let variable = &self.tree.variables[variable];
        if variable.is_counter {
            let reason = "Loop index cannot be statically assigned to within the body of the loop";
            return Err(self.fault(&*variable.name, reason));
        }
        let what = match variable.role {
            Role::Constant => "a const",
            Role::Attribute => "an attribute",
            Role::Uniform | Role::Block(_) | Role::Member(..) => "a uniform",
            Role::Varying if self.allowed.stage == Stage::Fragment => {
                if self.is_modern() {
                    "an input"
                } else {
                    "a varying"
                }
            }
            Role::BuiltIn(
                BuiltIn::VertexId
                | BuiltIn::InstanceId
                | BuiltIn::FragCoord
                | BuiltIn::FrontFacing
                | BuiltIn::PointCoord
                | BuiltIn::DepthRange,
            ) => "a built-in input",
            _ if target.kind.has_sampler() => "a sampler",
            _ => return Ok(()),
        };
        let reason = format!(
            "l-value required (can't modify {what} \"{}\")",
            variable.name
        );
        Err(self.fault(symbol, reason))
    }

    /// Makes a value of a type from others.
    fn construct(&mut self, mut kind: Type, arguments: Vec<Expression>) -> Parsed<Expression> {
        let refuse = |reason: &str| Err(self.fault("constructor", reason));
        if arguments.is_empty() {
            return refuse("constructor does not have any arguments");
        }
        for argument in &arguments {
            if argument.kind.base == Base::Void {
                return refuse("cannot convert a void");
            }
            if argument.kind.has_sampler() {
                return refuse(&format!(
                    "cannot convert a variable with type {}",
                    argument.kind
                ));
            }
        }
        let count = u32::try_from(arguments.len()).unwrap_or(u32::MAX);
        if let Some(size) = &mut kind.list {
            if *size == 0 {
                *size = count;
            }
            if *size != count {
                return refuse("array constructor needs one argument per array element");
            }
            let element = kind.element();
            if arguments.iter().any(|argument| argument.kind != element) {
                return refuse("Array constructor argument has an incorrect type");
            }
            return self.finish(Form::Construct(arguments), kind);
        }
        if let Base::Struct(structure) = &kind.base {
            if structure.members.len() != arguments.len() {
                return refuse(
                    "Number of constructor parameters does not match the number of structure fields",
                );
            }
            let is_same = structure
                .members
                .iter()
                .zip(&arguments)
                .all(|(member, argument)| member.kind == argument.kind);
            if !is_same {
                return refuse("Structure constructor arguments do not match structure fields");
            }
            return self.finish(Form::Construct(arguments), kind);
        }
        if matches!(kind.base, Base::Void | Base::Sampler(..)) {
            return refuse(&format!("cannot construct this type: {kind}"));
        }
        for argument in &arguments {
            if argument.kind.list.is_some() {
                return refuse("constructing from a non-dereferenced array");
            }
            if matches!(argument.kind.base, Base::Struct(_)) {
                return refuse("a struct cannot be used as a constructor argument for this type");
            }
        }
        if kind.is_matrix() && arguments.iter().any(|argument| argument.kind.is_matrix()) {
            if arguments.len() > 1 {
                return refuse("constructing matrix from matrix can only take one argument");
            }
            return self.finish(Form::Construct(arguments), kind);
        }
        let wanted = kind.words();
        if arguments.len() > 1 || !arguments[0].kind.is_scalar() {
            let mut given = 0;
            for argument in &arguments {
                if given >= wanted {
                    return refuse("too many arguments");
                }
                given += argument.kind.words();
            }
            if given < wanted {
                return refuse("not enough data provided for construction");
            }
        }
        self.finish(Form::Construct(arguments), kind)
    }

    /// Calls a function by its name.
    fn call(&mut self, name: &str, arguments: Vec<Expression>) -> Parsed<Expression> {
        let kinds: Vec<&Type> = arguments.iter().map(|argument| &argument.kind).collect();
        match self.find(name) {
            Some(Meaning::Functions(functions)) => {
                let found = functions.iter().copied().find(|number| {
                    let signature = &self.tree.functions[*number].signature;
                    signature.len() == kinds.len()
                        && signature
                            .iter()
                            .zip(&kinds)
                            .all(|((wanted, _), given)| wanted == *given)
                });
                if let Some(number) = found {
                    return self.call_own(number, arguments);
                }
            }
            Some(_) => return Err(self.fault(name, "function name expected")),
            None => {}
        }
        let mut missing = None;
        for (at, entry) in (0..).zip(library::LIBRARY) {
            if entry.name != name || !entry.is_known(&self.allowed) {
                continue;
            }
            let Some(kind) = entry.accept(&kinds) else {
                continue;
            };
            if let Some(extension) = entry.missing(&self.allowed) {
                missing = Some(extension);
                continue;
            }
            return self.call_library(at, entry.duty, kind, arguments);
        }
        if let Some(extension) = missing {
            return Err(self.fault(extension, "extension is disabled"));
        }
        Err(self.fault(name, "no matching overloaded function found"))
    }

    /// Calls a function of the shader.
    fn call_own(&mut self, number: usize, arguments: Vec<Expression>) -> Parsed<Expression> {
        let function = &self.tree.functions[number];
        let kind = function.result.clone();
        let roles: Vec<Role> = function.signature.iter().map(|(_, role)| *role).collect();
        for (role, argument) in roles.iter().zip(&arguments) {
            if matches!(role, Role::Returned | Role::Shared) {
                self.check_target(argument, "assign").map_err(|_| {
                    let reason = "Constant value cannot be passed for 'out' or 'inout' parameters.";
                    self.fault("argument", reason)
                })?;
            }
        }
        let call = make(Form::Call(number, arguments), kind);
        self.check_depth(&call)?;
        Ok(call)
    }

    /// Calls a function of the language.
    fn call_library(
        &mut self,
        entry: u16,
        duty: Duty,
        kind: Type,
        arguments: Vec<Expression>,
    ) -> Parsed<Expression> {
        let name = library::LIBRARY[usize::from(entry)].name;
        match duty {
            Duty::Modf => self.check_target(&arguments[1], "assign")?,
            Duty::Texture(how) if how.has_offset => {
                let at = match () {
                    () if how.has_changes => 4,
                    () if how.has_level || how.is_exact => 3,
                    () => 2,
                };
                let Form::Constant(words) = &arguments[at].form else {
                    let reason = "Texture offset must be a constant expression";
                    return Err(self.fault(name, reason));
                };
                for word in words.iter() {
                    let offset = word.cast_signed();
                    if offset < limits::OFFSETS.0 || offset > limits::OFFSETS.1 {
                        let reason = "Texture offset value out of valid range";
                        return Err(self.fault(offset.to_string(), reason));
                    }
                }
            }
            _ => {}
        }
        let is_unknown = matches!(
            duty,
            Duty::Texture(_)
                | Duty::TextureSize
                | Duty::Modf
                | Duty::ChangeRight
                | Duty::ChangeDown
                | Duty::Change
        );
        if is_unknown {
            let call = make(Form::BuiltIn(entry, arguments), kind);
            self.check_depth(&call)?;
            return Ok(call);
        }
        self.finish(Form::BuiltIn(entry, arguments), kind)
    }
}
