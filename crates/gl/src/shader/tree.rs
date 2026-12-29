//! What a checked shader consists of: types, variables, functions and
//! statements.

use super::library::{Duty, LIBRARY};
use super::{Kind, Numbers, Shape};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// How exact numbers have to be at least.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Precision {
    /// `lowp`.
    Low,
    /// `mediump`.
    Medium,
    /// `highp`.
    High,
}

/// What a value or its components are.
#[derive(Clone, Debug)]
pub(super) enum Base {
    /// Nothing.
    Void,
    /// Fractions.
    Float,
    /// Whole numbers with a sign.
    Int,
    /// Whole numbers without a sign.
    Uint,
    /// Truth values.
    Bool,
    /// A texture.
    Sampler(Shape, Numbers),
    /// A structure.
    Struct(Arc<Structure>),
}

impl PartialEq for Base {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Void, Self::Void)
            | (Self::Float, Self::Float)
            | (Self::Int, Self::Int)
            | (Self::Uint, Self::Uint)
            | (Self::Bool, Self::Bool) => true,
            (Self::Sampler(shape, numbers), Self::Sampler(other_shape, other_numbers)) => {
                shape == other_shape && numbers == other_numbers
            }
            (Self::Struct(structure), Self::Struct(other)) => Arc::ptr_eq(structure, other),
            _ => false,
        }
    }
}

/// The members of a structure or block.
#[derive(Debug)]
pub(super) struct Structure {
    /// Its name, empty if it has none.
    pub name: String,
    /// Its members.
    pub members: Vec<Member>,
    /// How many structures are in each other, this one included.
    pub depth: u32,
}

/// A member of a structure or block.
#[derive(Clone, Debug)]
pub(super) struct Member {
    /// Its name.
    pub name: String,
    /// Its type.
    pub kind: Type,
    /// How exact it is.
    pub precision: Option<Precision>,
    /// Whether matrices in it lie row by row in a block.
    pub is_row_major: bool,
}

/// The type of a value.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Type {
    /// What it consists of.
    pub base: Base,
    /// How many columns a matrix has, otherwise 1.
    pub columns: u8,
    /// How many components a vector or column has.
    pub rows: u8,
    /// How many elements a list has; 0 if that is not known yet.
    pub list: Option<u32>,
}

impl Type {
    /// Nothing.
    pub const VOID: Self = Self::scalar(Base::Void);
    /// A fraction.
    pub const FLOAT: Self = Self::scalar(Base::Float);
    /// A whole number with a sign.
    pub const INT: Self = Self::scalar(Base::Int);
    /// A truth value.
    pub const BOOL: Self = Self::scalar(Base::Bool);

    /// A single value.
    pub const fn scalar(base: Base) -> Self {
        Self {
            base,
            columns: 1,
            rows: 1,
            list: None,
        }
    }

    /// A vector, or a single value for one row.
    pub const fn vector(base: Base, rows: u8) -> Self {
        Self {
            base,
            columns: 1,
            rows,
            list: None,
        }
    }

    /// A matrix.
    pub const fn matrix(columns: u8, rows: u8) -> Self {
        Self {
            base: Base::Float,
            columns,
            rows,
            list: None,
        }
    }

    /// Whether it is one number or truth value.
    pub fn is_scalar(&self) -> bool {
        self.is_basic() && self.columns == 1 && self.rows == 1
    }

    /// Whether it is a vector.
    pub fn is_vector(&self) -> bool {
        self.is_basic() && self.columns == 1 && self.rows > 1
    }

    /// Whether it is a matrix.
    pub fn is_matrix(&self) -> bool {
        self.list.is_none() && self.columns > 1
    }

    /// Whether it consists of nothing but numbers or truth values in a scalar,
    /// vector or matrix.
    pub fn is_basic(&self) -> bool {
        self.list.is_none()
            && matches!(self.base, Base::Float | Base::Int | Base::Uint | Base::Bool)
    }

    /// Whether its components are whole numbers.
    pub fn is_whole(&self) -> bool {
        matches!(self.base, Base::Int | Base::Uint)
    }

    /// Whether there is a texture in it.
    pub fn has_sampler(&self) -> bool {
        self.contains(&|kind| matches!(kind.base, Base::Sampler(..)))
    }

    /// Whether there is a list in it.
    pub fn has_list(&self) -> bool {
        self.contains(&|kind| kind.list.is_some())
    }

    /// Whether it or one of its members is as `asked`.
    pub fn contains(&self, asked: &impl Fn(&Self) -> bool) -> bool {
        asked(self)
            || match &self.base {
                Base::Struct(structure) => structure
                    .members
                    .iter()
                    .any(|member| member.kind.contains(asked)),
                _ => false,
            }
    }

    /// Returns the type of the elements of a list.
    pub fn element(&self) -> Self {
        Self {
            list: None,
            ..self.clone()
        }
    }

    /// Returns how many words it takes, where a texture counts as one.
    pub fn words(&self) -> u32 {
        let one = match &self.base {
            Base::Void => 0,
            Base::Sampler(..) => 1,
            Base::Struct(structure) => structure.members.iter().fold(0, |sum: u32, member| {
                sum.saturating_add(member.kind.words())
            }),
            _ => u32::from(self.columns) * u32::from(self.rows),
        };
        one.saturating_mul(self.list.unwrap_or(1))
    }

    /// Returns how many textures are in it.
    pub fn samplers(&self) -> u32 {
        let one = match &self.base {
            Base::Sampler(..) => 1,
            Base::Struct(structure) => structure.members.iter().fold(0, |sum: u32, member| {
                sum.saturating_add(member.kind.samplers())
            }),
            _ => 0,
        };
        one.saturating_mul(self.list.unwrap_or(1))
    }

    /// Returns the type of an element as programs outside of shaders see it.
    pub fn outside(&self) -> Kind {
        match &self.base {
            Base::Float if self.columns > 1 => Kind::Matrix(self.columns, self.rows),
            Base::Float | Base::Void | Base::Struct(_) => Kind::Float(self.rows),
            Base::Int => Kind::Int(self.rows),
            Base::Uint => Kind::Uint(self.rows),
            Base::Bool => Kind::Bool(self.rows),
            Base::Sampler(shape, numbers) => Kind::Sampler(*shape, *numbers),
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(count) = self.list {
            write!(f, "{count}-element array of ")?;
        }
        if self.columns > 1 {
            write!(f, "{}X{} matrix of ", self.columns, self.rows)?;
        } else if self.rows > 1 {
            write!(f, "{}-component vector of ", self.rows)?;
        }
        match &self.base {
            Base::Void => f.write_str("void"),
            Base::Float => f.write_str("float"),
            Base::Int => f.write_str("int"),
            Base::Uint => f.write_str("uint"),
            Base::Bool => f.write_str("bool"),
            Base::Sampler(shape, numbers) => f.write_str(sampler_name(*shape, *numbers)),
            Base::Struct(structure) => write!(f, "structure '{}'", structure.name),
        }
    }
}

/// The names of the types of textures.
pub(super) const SAMPLERS: [(&str, Shape, Numbers); 15] = [
    ("sampler2D", Shape::Plane, Numbers::Float),
    ("samplerCube", Shape::Cube, Numbers::Float),
    ("sampler3D", Shape::Solid, Numbers::Float),
    ("sampler2DArray", Shape::Stack, Numbers::Float),
    ("sampler2DShadow", Shape::Plane, Numbers::Shadow),
    ("samplerCubeShadow", Shape::Cube, Numbers::Shadow),
    ("sampler2DArrayShadow", Shape::Stack, Numbers::Shadow),
    ("isampler2D", Shape::Plane, Numbers::Int),
    ("isamplerCube", Shape::Cube, Numbers::Int),
    ("isampler3D", Shape::Solid, Numbers::Int),
    ("isampler2DArray", Shape::Stack, Numbers::Int),
    ("usampler2D", Shape::Plane, Numbers::Uint),
    ("usamplerCube", Shape::Cube, Numbers::Uint),
    ("usampler3D", Shape::Solid, Numbers::Uint),
    ("usampler2DArray", Shape::Stack, Numbers::Uint),
];

/// Returns the name of a type of textures.
fn sampler_name(shape: Shape, numbers: Numbers) -> &'static str {
    SAMPLERS
        .iter()
        .find(|(_, other, kind)| *other == shape && *kind == numbers)
        .map_or("sampler", |(name, ..)| name)
}

/// What a variable is there for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// It belongs to the shader itself.
    Plain,
    /// It never changes after its start.
    Constant,
    /// A parameter whose value the caller gives.
    Given,
    /// A parameter the function gives a value.
    Returned,
    /// A parameter that is both.
    Shared,
    /// An input of vertices.
    Attribute,
    /// What vertices give to pixels.
    Varying,
    /// A color.
    Color,
    /// The same for all vertices or pixels.
    Uniform,
    /// A whole block of uniforms, by its number.
    Block(u32),
    /// A member of a block without a name of its own: the numbers of both.
    Member(u32, u32),
    /// A variable of the language.
    BuiltIn(BuiltIn),
}

/// The variables the language brings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuiltIn {
    /// `gl_Position`.
    Position,
    /// `gl_PointSize`.
    PointSize,
    /// `gl_VertexID`.
    VertexId,
    /// `gl_InstanceID`.
    InstanceId,
    /// `gl_FragCoord`.
    FragCoord,
    /// `gl_FrontFacing`.
    FrontFacing,
    /// `gl_PointCoord`.
    PointCoord,
    /// `gl_FragColor`.
    FragColor,
    /// `gl_FragData`.
    FragData,
    /// `gl_FragDepth`.
    FragDepth,
    /// `gl_DepthRange`.
    DepthRange,
}

/// A variable.
#[derive(Clone, Debug)]
pub(super) struct Variable {
    /// Its name.
    pub name: String,
    /// Its type.
    pub kind: Type,
    /// What it is there for.
    pub role: Role,
    /// How exact it is.
    pub precision: Option<Precision>,
    /// Whether it is given the same value for equal inputs in all programs.
    pub is_invariant: bool,
    /// Whether pixels get the value of one vertex.
    pub is_flat: bool,
    /// Whether it is taken inside of the shape.
    pub is_centroid: bool,
    /// The location the shader asks for.
    pub location: Option<u32>,
    /// The value of a constant.
    pub value: Option<Arc<[u32]>>,
    /// Whether it counts loops that WebGL 1 allows, so nothing else may
    /// change it.
    pub is_counter: bool,
    /// Whether a part of it is chosen by an index that is not constant.
    pub is_indexed: bool,
    /// Whether the shader mentions it.
    pub is_used: bool,
}

/// A block of uniforms.
#[derive(Clone, Debug)]
pub(super) struct Interface {
    /// Its name.
    pub name: String,
    /// Its members.
    pub content: Arc<Structure>,
    /// How many of them there are if it is a list.
    pub list: Option<u32>,
    /// Whether its members are used through a name.
    pub has_instance: bool,
}

/// An operation with one operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unary {
    /// `-`.
    Negate,
    /// `!`.
    Not,
    /// `~`.
    Invert,
}

/// An operation with two operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Binary {
    /// `+`.
    Add,
    /// `-`.
    Subtract,
    /// `*`, by component or as linear algebra has it.
    Multiply,
    /// `/`.
    Divide,
    /// `%`.
    Remainder,
    /// `<<`.
    ShiftLeft,
    /// `>>`.
    ShiftRight,
    /// `<`.
    Less,
    /// `>`.
    Greater,
    /// `<=`.
    LessEqual,
    /// `>=`.
    GreaterEqual,
    /// `==`.
    Equal,
    /// `!=`.
    Unequal,
    /// `&`.
    And,
    /// `^`.
    ExclusiveOr,
    /// `|`.
    Or,
    /// `&&`.
    Both,
    /// `^^`.
    Either,
    /// `||`.
    Any,
}

/// Something that has a value.
#[derive(Clone, Debug)]
pub(super) struct Expression {
    /// How it is made.
    pub form: Form,
    /// The type of the value.
    pub kind: Type,
    /// How many expressions are in each other.
    pub depth: u16,
}

/// How a value is made.
#[derive(Clone, Debug)]
pub(super) enum Form {
    /// A value that is known: its words.
    Constant(Arc<[u32]>),
    /// The value of a variable.
    Variable(usize),
    /// A member of a structure.
    Member(Box<Expression>, u32),
    /// An element of a list, a column of a matrix or a component of a vector.
    Index(Box<Expression>, Box<Expression>),
    /// Some components of a vector.
    Swizzle(Box<Expression>, Vec<u8>),
    /// An operation with one operand.
    Unary(Unary, Box<Expression>),
    /// An operation with two operands.
    Binary(Binary, Box<Expression>, Box<Expression>),
    /// `=`, or an operation whose result is stored in its first operand.
    Assign(Option<Binary>, Box<Expression>, Box<Expression>),
    /// `++` or `--`: whether it adds and whether the new value counts.
    Step(Box<Expression>, bool, bool),
    /// `?:`.
    Choice(Box<[Expression; 3]>),
    /// `,`.
    Sequence(Box<[Expression; 2]>),
    /// Puts together a value of the type from others.
    Construct(Vec<Expression>),
    /// Calls a function of the shader.
    Call(usize, Vec<Expression>),
    /// Calls a function of the language by its number in the table.
    BuiltIn(u16, Vec<Expression>),
}

/// A statement.
#[derive(Clone, Debug)]
pub(super) enum Statement {
    /// Several statements.
    Block(Vec<Statement>),
    /// Computes something.
    Expression(Expression),
    /// Brings a variable to life, with its first value.
    Declare(usize, Option<Expression>),
    /// `if`.
    If(Expression, Box<Statement>, Option<Box<Statement>>),
    /// A loop.
    Loop(Box<Loop>),
    /// `switch`, whose cases are statements among the others.
    Switch(Expression, Vec<Statement>),
    /// `case`, or `default` without a number.
    Case(Option<u32>),
    /// `break`.
    Break,
    /// `continue`.
    Continue,
    /// `return`.
    Return(Option<Expression>),
    /// `discard`.
    Discard,
}

/// The parts of a loop.
#[derive(Clone, Debug)]
pub(super) struct Loop {
    /// What is done before it.
    pub start: Vec<Statement>,
    /// The variable its condition declares.
    pub declared: Option<usize>,
    /// Goes on while this holds.
    pub condition: Option<Expression>,
    /// What is done after each round.
    pub step: Option<Expression>,
    /// What is done in each round.
    pub body: Statement,
    /// Whether the condition is looked at after each round.
    pub is_late: bool,
}

/// A function.
#[derive(Clone, Debug)]
pub(super) struct Function {
    /// Its name.
    pub name: String,
    /// The type of its result.
    pub result: Type,
    /// The variables of its parameters.
    pub parameters: Vec<usize>,
    /// The types and roles of its parameters.
    pub signature: Vec<(Type, Role)>,
    /// What it does, if that is known.
    pub body: Option<Vec<Statement>>,
}

/// A checked shader.
#[derive(Clone, Debug, Default)]
pub(super) struct Tree {
    /// All variables. Others name them by their number.
    pub variables: Vec<Variable>,
    /// The blocks of uniforms.
    pub blocks: Vec<Interface>,
    /// All functions.
    pub functions: Vec<Function>,
    /// The number of `main`.
    pub main: usize,
    /// The global variables with their first values, in order.
    pub globals: Vec<Statement>,
}

impl Form {
    /// Calls `f` with the expressions it is made of.
    pub fn each_part<'a>(&'a self, f: &mut dyn FnMut(&'a Expression)) {
        match self {
            Self::Constant(_) | Self::Variable(_) => {}
            Self::Member(value, _)
            | Self::Swizzle(value, _)
            | Self::Unary(_, value)
            | Self::Step(value, ..) => f(value),
            Self::Index(left, right)
            | Self::Binary(_, left, right)
            | Self::Assign(_, left, right) => {
                f(left);
                f(right);
            }
            Self::Choice(parts) => parts.iter().for_each(f),
            Self::Sequence(parts) => parts.iter().for_each(f),
            Self::Construct(parts) | Self::Call(_, parts) | Self::BuiltIn(_, parts) => {
                parts.iter().for_each(f);
            }
        }
    }
}

impl Expression {
    /// Calls `f` with the expression and all it is made of.
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Self)) {
        f(self);
        self.form.each_part(&mut |part| part.walk(f));
    }

    /// Says whether computing it does more than give a value.
    pub fn has_effect(&self) -> bool {
        let mut has_effect = false;
        self.walk(&mut |part| {
            has_effect |= match part.form {
                Form::Assign(..) | Form::Step(..) | Form::Call(..) => true,
                Form::BuiltIn(number, _) => LIBRARY[usize::from(number)].duty == Duty::Modf,
                _ => false,
            };
        });
        has_effect
    }

    /// Returns what a condition is known to be.
    pub fn known(&self) -> Option<bool> {
        match &self.form {
            Form::Constant(words) => Some(words[0] != 0),
            _ => None,
        }
    }
}

impl Statement {
    /// Calls `f` with all expressions in it, except for those that are known
    /// not to be reached.
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Expression)) {
        match self {
            Self::Block(parts) => parts.iter().for_each(|part| part.walk(f)),
            Self::Expression(value) | Self::Declare(_, Some(value)) | Self::Return(Some(value)) => {
                value.walk(f);
            }
            Self::If(condition, then, other) => {
                condition.walk(f);
                if condition.known() != Some(false) {
                    then.walk(f);
                }
                if let Some(other) = other
                    && condition.known() != Some(true)
                {
                    other.walk(f);
                }
            }
            Self::Loop(parts) => {
                parts.start.iter().for_each(|part| part.walk(f));
                if let Some(condition) = &parts.condition {
                    condition.walk(f);
                    if condition.known() == Some(false) && !parts.is_late {
                        return;
                    }
                }
                parts.body.walk(f);
                if let Some(step) = &parts.step {
                    step.walk(f);
                }
            }
            Self::Switch(value, body) => {
                value.walk(f);
                body.iter().for_each(|part| part.walk(f));
            }
            Self::Declare(_, None)
            | Self::Case(_)
            | Self::Break
            | Self::Continue
            | Self::Return(None)
            | Self::Discard => {}
        }
    }

    /// Says whether nothing is done.
    fn is_empty(&self) -> bool {
        match self {
            Self::Block(parts) => parts.iter().all(Self::is_empty),
            Self::Expression(value) => !value.has_effect(),
            _ => matches!(self, Self::Case(_)),
        }
    }

    /// Says whether it or a part of it that belongs to the same function is as
    /// `asked`.
    pub fn any(&self, asked: &impl Fn(&Self) -> bool) -> bool {
        asked(self)
            || match self {
                Self::Block(parts) | Self::Switch(_, parts) => {
                    parts.iter().any(|part| part.any(asked))
                }
                Self::If(_, then, other) => {
                    then.any(asked) || other.as_ref().is_some_and(|other| other.any(asked))
                }
                Self::Loop(parts) => parts.body.any(asked),
                _ => false,
            }
    }
}

impl Tree {
    /// Says which variables the shader needs: those it mentions where it may
    /// get to and where something comes of it.
    pub fn used(&self) -> Vec<bool> {
        let mut usage = Usage {
            tree: self,
            is_used: vec![false; self.variables.len()],
            is_called: vec![false; self.functions.len()],
            bodies: vec![&self.globals],
            waiting: HashMap::new(),
        };
        usage
            .bodies
            .extend(self.functions[self.main].body.as_deref());
        while let Some(body) = usage.bodies.pop() {
            usage.statements(body);
        }
        usage.is_used
    }
}

/// Finds the variables a shader needs.
struct Usage<'a> {
    /// The shader.
    tree: &'a Tree,
    /// Whether variables are needed.
    is_used: Vec<bool>,
    /// Whether functions are called.
    is_called: Vec<bool>,
    /// The bodies that are still to be looked at.
    bodies: Vec<&'a [Statement]>,
    /// The first values of variables that were not needed yet.
    waiting: HashMap<usize, &'a Expression>,
}

impl<'a> Usage<'a> {
    /// Looks at statements.
    fn statements(&mut self, statements: &'a [Statement]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    /// Looks at a statement.
    fn statement(&mut self, statement: &'a Statement) {
        match statement {
            Statement::Block(parts) => self.statements(parts),
            Statement::Expression(value) if value.has_effect() => self.expression(value),
            Statement::Declare(variable, Some(value)) => {
                if self.is_used[*variable] || value.has_effect() {
                    self.expression(value);
                } else {
                    self.waiting.insert(*variable, value);
                }
            }
            Statement::Return(Some(value)) => self.expression(value),
            Statement::If(condition, then, other) => {
                self.expression(condition);
                if condition.known() != Some(false) {
                    self.statement(then);
                }
                if let Some(other) = other
                    && condition.known() != Some(true)
                {
                    self.statement(other);
                }
            }
            Statement::Loop(parts) => {
                self.statements(&parts.start);
                if let Some(condition) = &parts.condition {
                    self.expression(condition);
                    if condition.known() == Some(false) && !parts.is_late {
                        return;
                    }
                }
                self.statement(&parts.body);
                if let Some(step) = &parts.step {
                    self.expression(step);
                }
            }
            Statement::Switch(value, body)
                if value.has_effect() || !body.iter().all(Statement::is_empty) =>
            {
                self.expression(value);
                self.statements(body);
            }
            _ => {}
        }
    }

    /// Looks at an expression whose value is needed.
    fn expression(&mut self, value: &'a Expression) {
        match &value.form {
            Form::Variable(variable) => {
                self.is_used[*variable] = true;
                if let Some(first) = self.waiting.remove(variable) {
                    self.expression(first);
                }
            }
            Form::Call(function, _) if !self.is_called[*function] => {
                self.is_called[*function] = true;
                self.bodies
                    .extend(self.tree.functions[*function].body.as_deref());
            }
            Form::Sequence(parts) if !parts[0].has_effect() => {
                return self.expression(&parts[1]);
            }
            _ => {}
        }
        value.form.each_part(&mut |part| self.expression(part));
    }
}
