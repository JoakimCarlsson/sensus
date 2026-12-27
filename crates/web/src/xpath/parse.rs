//! The grammar of XPath 1.0.

use dom::Atom;

/// How deep an expression may nest.
const DEEPEST: u32 = 200;

/// Where the nodes of a step are, seen from the node before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Namespace,
    Parent,
    Preceding,
    PrecedingSibling,
    Itself,
}

/// The names of the axes.
const AXES: [(&str, Axis); 13] = [
    ("ancestor", Axis::Ancestor),
    ("ancestor-or-self", Axis::AncestorOrSelf),
    ("attribute", Axis::Attribute),
    ("child", Axis::Child),
    ("descendant", Axis::Descendant),
    ("descendant-or-self", Axis::DescendantOrSelf),
    ("following", Axis::Following),
    ("following-sibling", Axis::FollowingSibling),
    ("namespace", Axis::Namespace),
    ("parent", Axis::Parent),
    ("preceding", Axis::Preceding),
    ("preceding-sibling", Axis::PrecedingSibling),
    ("self", Axis::Itself),
];

/// Which nodes a step wants.
#[derive(Clone, PartialEq, Debug)]
pub enum Test {
    /// Those with a name, or any, in a namespace if one is given.
    Name {
        /// The address of the namespace.
        space: Option<Box<str>>,
        /// The name, or nothing for any.
        local: Option<Atom>,
    },
    /// All nodes.
    Any,
    /// Text.
    Text,
    /// Comments.
    Comment,
    /// Processing instructions, with a name if one is given.
    Instruction(Option<Box<str>>),
}

/// A step of a path.
#[derive(Clone, PartialEq, Debug)]
pub struct Step {
    /// Where the nodes are.
    pub axis: Axis,
    /// Which are wanted.
    pub test: Test,
    /// What else has to hold for them.
    pub filters: Vec<Expr>,
}

/// The functions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Function {
    Boolean,
    Ceiling,
    Concat,
    Contains,
    Count,
    False,
    Floor,
    Id,
    Lang,
    Last,
    LocalName,
    Name,
    NamespaceUri,
    NormalizeSpace,
    Not,
    Number,
    Position,
    Round,
    StartsWith,
    String,
    StringLength,
    Substring,
    SubstringAfter,
    SubstringBefore,
    Sum,
    Translate,
    True,
}

/// The names of the functions with the fewest and the most arguments.
const FUNCTIONS: [(&str, Function, usize, usize); 27] = [
    ("boolean", Function::Boolean, 1, 1),
    ("ceiling", Function::Ceiling, 1, 1),
    ("concat", Function::Concat, 2, usize::MAX),
    ("contains", Function::Contains, 2, 2),
    ("count", Function::Count, 1, 1),
    ("false", Function::False, 0, 0),
    ("floor", Function::Floor, 1, 1),
    ("id", Function::Id, 1, 1),
    ("lang", Function::Lang, 1, 1),
    ("last", Function::Last, 0, 0),
    ("local-name", Function::LocalName, 0, 1),
    ("name", Function::Name, 0, 1),
    ("namespace-uri", Function::NamespaceUri, 0, 1),
    ("normalize-space", Function::NormalizeSpace, 0, 1),
    ("not", Function::Not, 1, 1),
    ("number", Function::Number, 0, 1),
    ("position", Function::Position, 0, 0),
    ("round", Function::Round, 1, 1),
    ("starts-with", Function::StartsWith, 2, 2),
    ("string", Function::String, 0, 1),
    ("string-length", Function::StringLength, 0, 1),
    ("substring", Function::Substring, 2, 3),
    ("substring-after", Function::SubstringAfter, 2, 2),
    ("substring-before", Function::SubstringBefore, 2, 2),
    ("sum", Function::Sum, 1, 1),
    ("translate", Function::Translate, 3, 3),
    ("true", Function::True, 0, 0),
];

/// What is done with two values.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Operator {
    Or,
    And,
    Equal,
    Unequal,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Union,
}

/// Where a path starts.
#[derive(Clone, PartialEq, Debug)]
pub enum Start {
    /// At the node the expression is about.
    Here,
    /// At the top of its tree.
    Root,
    /// At the nodes another expression finds, if more has to hold for them.
    From(Box<Expr>, Vec<Expr>),
}

/// An expression.
#[derive(Clone, PartialEq, Debug)]
pub enum Expr {
    /// A number.
    Number(f64),
    /// Text.
    Text(Box<str>),
    /// Something done with two others.
    Both(Operator, Box<Expr>, Box<Expr>),
    /// A number with the other sign.
    Negative(Box<Expr>),
    /// A call of a function.
    Call(Function, Vec<Expr>),
    /// A path to nodes.
    Path(Start, Vec<Step>),
}

/// Why an expression cannot be used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Problem {
    /// It is not in the grammar.
    Syntax,
    /// It has a prefix that stands for nothing.
    Namespace,
    /// The function for prefixes threw.
    Thrown,
}

/// Finds the address of the namespace a prefix stands for.
pub type Resolve<'r> = &'r mut dyn FnMut(&str) -> Result<Option<String>, Problem>;

/// The state of reading an expression.
struct Parser<'t, 'r> {
    /// What is left.
    rest: &'t str,
    /// How deep the place is.
    depth: u32,
    /// Finds namespaces.
    resolve: Resolve<'r>,
}

/// Reads an expression.
///
/// # Errors
///
/// Fails when it is not one.
pub fn parse(text: &str, resolve: Resolve) -> Result<Expr, Problem> {
    let mut parser = Parser {
        rest: text,
        depth: 0,
        resolve,
    };
    let made = parser.binary(0)?;
    parser.skip();
    if parser.rest.is_empty() {
        Ok(made)
    } else {
        Err(Problem::Syntax)
    }
}

/// Reports whether a character starts a name.
fn starts_name(c: char) -> bool {
    c.is_ascii_alphabetic()
        || c == '_'
        || matches!(c, '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{2ff}'
            | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}' | '\u{200c}'..='\u{200d}'
            | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}'
            | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
}

/// Reports whether a character may be in a name.
fn continues_name(c: char) -> bool {
    starts_name(c)
        || c.is_ascii_digit()
        || matches!(c, '-' | '.' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}')
}

/// Returns the length of the name at the start of a text.
fn name_length(text: &str) -> usize {
    if !text.starts_with(starts_name) {
        return 0;
    }
    text.find(|c| !continues_name(c)).unwrap_or(text.len())
}

/// The operators by how strongly they bind, the weakest first. Longer signs
/// come before those they start with.
const LEVELS: [&[(&str, Operator)]; 6] = [
    &[("or", Operator::Or)],
    &[("and", Operator::And)],
    &[("!=", Operator::Unequal), ("=", Operator::Equal)],
    &[
        ("<=", Operator::LessEqual),
        (">=", Operator::GreaterEqual),
        ("<", Operator::Less),
        (">", Operator::Greater),
    ],
    &[("+", Operator::Add), ("-", Operator::Subtract)],
    &[
        ("*", Operator::Multiply),
        ("div", Operator::Divide),
        ("mod", Operator::Remainder),
    ],
];

impl<'t> Parser<'t, '_> {
    /// Skips space.
    fn skip(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    /// Takes a sign if it is next.
    fn take(&mut self, sign: &str) -> bool {
        self.skip();
        match self.rest.strip_prefix(sign) {
            Some(rest) => {
                self.rest = rest;
                true
            }
            None => false,
        }
    }

    /// Takes a sign that has to be next.
    fn need(&mut self, sign: &str) -> Result<(), Problem> {
        if self.take(sign) {
            Ok(())
        } else {
            Err(Problem::Syntax)
        }
    }

    /// Takes a name if one is next.
    fn name(&mut self) -> Option<&'t str> {
        self.skip();
        let (name, rest) = self.rest.split_at(name_length(self.rest));
        if name.is_empty() {
            return None;
        }
        self.rest = rest;
        Some(name)
    }

    /// Takes an operator of a level if one is next.
    fn operator(&mut self, level: usize) -> Option<Operator> {
        self.skip();
        let name = &self.rest[..name_length(self.rest)];
        for (sign, operator) in LEVELS[level] {
            let is_word = sign.starts_with(|c: char| c.is_ascii_alphabetic());
            if is_word && name == *sign || !is_word && self.rest.starts_with(sign) {
                self.rest = &self.rest[sign.len()..];
                return Some(*operator);
            }
        }
        None
    }

    /// Reads operators of a level and stronger ones.
    fn binary(&mut self, level: usize) -> Result<Expr, Problem> {
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        while let Some(operator) = self.operator(level) {
            let right = self.binary(level + 1)?;
            left = Expr::Both(operator, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// Reads signs and what they are for.
    fn unary(&mut self) -> Result<Expr, Problem> {
        let mut is_negative = false;
        let mut has_sign = false;
        while self.take("-") {
            is_negative = !is_negative;
            has_sign = true;
        }
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err(Problem::Syntax);
        }
        let mut made = self.path()?;
        while self.take("|") {
            let right = self.path()?;
            made = Expr::Both(Operator::Union, Box::new(made), Box::new(right));
        }
        self.depth -= 1;
        Ok(match (has_sign, is_negative) {
            (false, _) => made,
            (true, true) => Expr::Negative(Box::new(made)),
            (true, false) => Expr::Call(Function::Number, vec![made]),
        })
    }

    /// Reads something that is not a path.
    fn primary(&mut self) -> Result<Option<Expr>, Problem> {
        self.skip();
        let Some(first) = self.rest.chars().next() else {
            return Err(Problem::Syntax);
        };
        match first {
            '"' | '\'' => {
                let inner = &self.rest[1..];
                let end = inner.find(first).ok_or(Problem::Syntax)?;
                self.rest = &inner[end + 1..];
                return Ok(Some(Expr::Text(inner[..end].into())));
            }
            '(' => {
                self.rest = &self.rest[1..];
                let made = self.binary(0)?;
                self.need(")")?;
                return Ok(Some(made));
            }
            '0'..='9' | '.' => return Ok(self.number()),
            _ => {}
        }
        let length = name_length(self.rest);
        let after = self.rest[length..].trim_start_matches([' ', '\t', '\r', '\n']);
        let name = &self.rest[..length];
        let is_node_test = ["node", "text", "comment", "processing-instruction"].contains(&name);
        if length == 0 || is_node_test || !after.starts_with('(') {
            return Ok(None);
        }
        let known = FUNCTIONS.iter().find(|(known, ..)| *known == name);
        let (_, function, fewest, most) = *known.ok_or(Problem::Syntax)?;
        self.rest = &after[1..];
        let mut args = Vec::new();
        if !self.take(")") {
            loop {
                args.push(self.binary(0)?);
                if !self.take(",") {
                    break;
                }
            }
            self.need(")")?;
        }
        if args.len() < fewest || args.len() > most {
            return Err(Problem::Syntax);
        }
        Ok(Some(Expr::Call(function, args)))
    }

    /// Reads a number, or nothing if a step such as `..` is next.
    fn number(&mut self) -> Option<Expr> {
        let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
        let whole = digits(self.rest);
        let mut length = whole;
        if self.rest[length..].starts_with('.') {
            length += 1 + digits(&self.rest[length + 1..]);
        }
        if whole == 0 && length <= 1 {
            return None;
        }
        let text = &self.rest[..length];
        self.rest = &self.rest[length..];
        Some(Expr::Number(text.parse().unwrap_or(f64::NAN)))
    }

    /// Reads what has to hold for nodes.
    fn filters(&mut self) -> Result<Vec<Expr>, Problem> {
        let mut filters = Vec::new();
        while self.take("[") {
            filters.push(self.binary(0)?);
            self.need("]")?;
        }
        Ok(filters)
    }

    /// Reads a path or something that is not one.
    fn path(&mut self) -> Result<Expr, Problem> {
        let mut steps = Vec::new();
        if self.take("//") {
            steps.push(everything());
            self.steps(&mut steps)?;
            return Ok(Expr::Path(Start::Root, shorten(steps)));
        }
        if self.take("/") {
            if self.is_step() {
                self.steps(&mut steps)?;
            }
            return Ok(Expr::Path(Start::Root, shorten(steps)));
        }
        let Some(first) = self.primary()? else {
            self.steps(&mut steps)?;
            return Ok(Expr::Path(Start::Here, shorten(steps)));
        };
        let filters = self.filters()?;
        if self.take("//") {
            steps.push(everything());
            self.steps(&mut steps)?;
        } else if self.take("/") {
            self.steps(&mut steps)?;
        } else if filters.is_empty() {
            return Ok(first);
        }
        Ok(Expr::Path(
            Start::From(Box::new(first), filters),
            shorten(steps),
        ))
    }

    /// Reports whether a step is next.
    fn is_step(&mut self) -> bool {
        self.skip();
        self.rest.starts_with(['.', '@', '*']) || self.rest.starts_with(starts_name)
    }

    /// Reads steps.
    fn steps(&mut self, steps: &mut Vec<Step>) -> Result<(), Problem> {
        loop {
            steps.push(self.step()?);
            if self.take("//") {
                steps.push(everything());
            } else if !self.take("/") {
                return Ok(());
            }
        }
    }

    /// Reads a step.
    fn step(&mut self) -> Result<Step, Problem> {
        for (sign, axis) in [("..", Axis::Parent), (".", Axis::Itself)] {
            if self.take(sign) {
                return Ok(Step {
                    axis,
                    test: Test::Any,
                    filters: Vec::new(),
                });
            }
        }
        let mut axis = Axis::Child;
        if self.take("@") {
            axis = Axis::Attribute;
        } else {
            let before = self.rest;
            if let Some(name) = self.name() {
                if self.take("::") {
                    let known = AXES.iter().find(|(known, _)| *known == name);
                    axis = known.ok_or(Problem::Syntax)?.1;
                } else {
                    self.rest = before;
                }
            }
        }
        let test = self.test()?;
        let filters = self.filters()?;
        Ok(Step {
            axis,
            test,
            filters,
        })
    }

    /// Reads which nodes a step wants.
    fn test(&mut self) -> Result<Test, Problem> {
        if self.take("*") {
            return Ok(Test::Name {
                space: None,
                local: None,
            });
        }
        let name = self.name().ok_or(Problem::Syntax)?;
        if self.take("(") {
            let made = match name {
                "node" => Test::Any,
                "text" => Test::Text,
                "comment" => Test::Comment,
                "processing-instruction" => {
                    self.skip();
                    let wanted = match self.rest.starts_with(['"', '\'']) {
                        true => self.primary()?,
                        false => None,
                    };
                    Test::Instruction(match wanted {
                        Some(Expr::Text(name)) => Some(name),
                        _ => None,
                    })
                }
                _ => return Err(Problem::Syntax),
            };
            self.need(")")?;
            return Ok(made);
        }
        let Some(rest) = self.rest.strip_prefix(':') else {
            return Ok(Test::Name {
                space: None,
                local: Some(Atom::new(name)),
            });
        };
        self.rest = rest;
        let local = if let Some(rest) = self.rest.strip_prefix('*') {
            self.rest = rest;
            None
        } else {
            let (local, rest) = self.rest.split_at(name_length(self.rest));
            if local.is_empty() {
                return Err(Problem::Syntax);
            }
            self.rest = rest;
            Some(Atom::new(local))
        };
        let space = (self.resolve)(name)?.ok_or(Problem::Namespace)?;
        Ok(Test::Name {
            space: Some(space.into()),
            local,
        })
    }
}

/// Returns the step `//` stands for.
fn everything() -> Step {
    Step {
        axis: Axis::DescendantOrSelf,
        test: Test::Any,
        filters: Vec::new(),
    }
}

/// Reports whether an expression depends on the number of the node it is about
/// among others, or is one.
fn is_positional(expr: &Expr) -> bool {
    match expr {
        Expr::Number(_) | Expr::Negative(_) => true,
        Expr::Text(_) | Expr::Path(..) => false,
        Expr::Both(operator, left, right) => match operator {
            Operator::Add
            | Operator::Subtract
            | Operator::Multiply
            | Operator::Divide
            | Operator::Remainder => true,
            _ => uses_position(left) || uses_position(right),
        },
        Expr::Call(function, args) => {
            let is_number = matches!(
                function,
                Function::Ceiling
                    | Function::Count
                    | Function::Floor
                    | Function::Last
                    | Function::Number
                    | Function::Position
                    | Function::Round
                    | Function::StringLength
                    | Function::Sum
            );
            is_number || args.iter().any(uses_position)
        }
    }
}

/// Reports whether an expression has the number of the node it is about among
/// others in it.
fn uses_position(expr: &Expr) -> bool {
    match expr {
        Expr::Number(_) | Expr::Text(_) => false,
        Expr::Negative(inner) => uses_position(inner),
        Expr::Both(_, left, right) => uses_position(left) || uses_position(right),
        Expr::Call(Function::Position | Function::Last, _) => true,
        Expr::Call(_, args) => args.iter().any(uses_position),
        Expr::Path(Start::From(inner, _), _) => uses_position(inner),
        Expr::Path(..) => false,
    }
}

/// Makes one step of `//` and the one after it where that finds the same.
fn shorten(steps: Vec<Step>) -> Vec<Step> {
    let mut made: Vec<Step> = Vec::with_capacity(steps.len());
    for mut step in steps {
        let merges = step.axis == Axis::Child
            && !step.filters.iter().any(is_positional)
            && made.last().is_some_and(|last| *last == everything());
        if merges {
            made.pop();
            step.axis = Axis::Descendant;
        }
        made.push(step);
    }
    made
}
