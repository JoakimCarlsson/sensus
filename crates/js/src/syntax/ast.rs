//! The syntax tree. All nodes live in an arena.

use super::names::Name;

/// An expression and where it starts.
#[derive(Clone, Copy, Debug)]
pub struct Expr<'a> {
    /// Offset in the source.
    pub at: u32,
    /// What it is.
    pub kind: ExprKind<'a>,
}

/// Removes parentheses.
pub fn bare<'e, 'a>(mut expr: &'e Expr<'a>) -> &'e Expr<'a> {
    while let ExprKind::Paren(inner) = expr.kind {
        expr = inner;
    }
    expr
}

/// Operators with one operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnaryOp {
    /// `-`
    Minus,
    /// `+`
    Plus,
    /// `!`
    Not,
    /// `~`
    BitNot,
    /// `typeof`
    Typeof,
    /// `void`
    Void,
    /// `delete`
    Delete,
}

/// Operators with two operands that are both evaluated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    ShiftLeft,
    ShiftRight,
    ShiftRightUnsigned,
    BitAnd,
    BitOr,
    BitXor,
    Equal,
    NotEqual,
    StrictEqual,
    StrictNotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Instanceof,
    In,
}

/// Operators that may leave out their second operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LogicalOp {
    /// `&&`
    And,
    /// `||`
    Or,
    /// `??`
    Coalesce,
}

/// How an assignment combines the old and new value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssignOp {
    /// `=`
    Plain,
    /// Such as `+=`.
    Binary(BinaryOp),
    /// Such as `&&=`.
    Logical(LogicalOp),
}

/// When a dynamically imported module is evaluated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImportPhase {
    /// At once.
    Evaluation,
    /// `import defer`
    Defer,
    /// `import source`
    Source,
}

/// The kinds of expressions.
#[derive(Clone, Copy, Debug)]
pub enum ExprKind<'a> {
    /// A number.
    Number(f64),
    /// A string.
    String(Name),
    /// A big integer by its digits, perhaps with `0x` and the like in front.
    BigInt(Name),
    /// `true` or `false`.
    Boolean(bool),
    /// `null`
    Null,
    /// `this`
    This,
    /// A variable.
    Ident(Name),
    /// A regular expression with its flags.
    Regex(Name, Name),
    /// A template.
    Template(&'a [Quasi], &'a [Expr<'a>]),
    /// A template handed to a function.
    Tagged(&'a Expr<'a>, &'a [Quasi], &'a [Expr<'a>]),
    /// An array.
    Array(&'a [Item<'a>]),
    /// An object.
    Object(&'a [Property<'a>]),
    /// A function.
    Function(&'a Function<'a>),
    /// A class.
    Class(&'a Class<'a>),
    /// An operator with one operand.
    Unary(UnaryOp, &'a Expr<'a>),
    /// `++` or `--`.
    Update {
        /// Whether the value grows.
        increment: bool,
        /// Whether the result is the new value.
        prefix: bool,
        /// What is changed.
        target: &'a Expr<'a>,
    },
    /// An operator with two operands.
    Binary(BinaryOp, &'a Expr<'a>, &'a Expr<'a>),
    /// An operator that may leave out its second operand.
    Logical(LogicalOp, &'a Expr<'a>, &'a Expr<'a>),
    /// An assignment.
    Assign(AssignOp, &'a Pattern<'a>, &'a Expr<'a>),
    /// `? :`
    Conditional(&'a Expr<'a>, &'a Expr<'a>, &'a Expr<'a>),
    /// A call.
    Call {
        /// The function.
        callee: &'a Expr<'a>,
        /// The arguments.
        args: &'a [Item<'a>],
        /// Whether `?.` stands before the arguments.
        optional: bool,
    },
    /// `new`
    New(&'a Expr<'a>, &'a [Item<'a>]),
    /// `a.b`, whether it was written `a?.b`, and where the name starts.
    Member(&'a Expr<'a>, Name, bool, u32),
    /// `a[b]`, whether it was written `a?.[b]`, and where the bracket stands.
    Index(&'a Expr<'a>, &'a Expr<'a>, bool, u32),
    /// `a.#b`, whether it was written `a?.#b`, and where the name starts.
    PrivateMember(&'a Expr<'a>, Name, bool, u32),
    /// `super.a`
    SuperMember(Name),
    /// `super[a]`
    SuperIndex(&'a Expr<'a>),
    /// `super()`
    SuperCall(&'a [Item<'a>]),
    /// The whole of a chain with `?.` in it.
    Chain(&'a Expr<'a>),
    /// `#a in b`
    PrivateIn(Name, &'a Expr<'a>),
    /// Expressions separated by commas.
    Sequence(&'a [Expr<'a>]),
    /// An expression in parentheses.
    Paren(&'a Expr<'a>),
    /// `yield`
    Yield(Option<&'a Expr<'a>>),
    /// `yield*`
    YieldAll(&'a Expr<'a>),
    /// `await`
    Await(&'a Expr<'a>),
    /// `new.target`
    NewTarget,
    /// `import.meta`
    ImportMeta,
    /// `import()`
    ImportCall(ImportPhase, &'a Expr<'a>, Option<&'a Expr<'a>>),
}

/// The text between two expressions of a template.
#[derive(Clone, Copy, Debug)]
pub struct Quasi {
    /// The text with escapes replaced, if all are valid.
    pub cooked: Option<Name>,
    /// The text as written.
    pub raw: Name,
}

/// An element of an array or an argument.
#[derive(Clone, Copy, Debug)]
pub enum Item<'a> {
    /// Nothing between two commas.
    Hole,
    /// One value.
    One(Expr<'a>),
    /// `...` and something to iterate over.
    Spread(Expr<'a>),
}

/// The name of a property.
#[derive(Clone, Copy, Debug)]
pub enum Key<'a> {
    /// Known from the source.
    Name(Name),
    /// A number.
    Number(f64),
    /// An expression in brackets.
    Computed(&'a Expr<'a>),
    /// `#a`
    Private(Name),
}

/// A part of an object literal.
#[derive(Clone, Copy, Debug)]
pub enum Property<'a> {
    /// `a: b`, or `a` alone.
    Value(Key<'a>, Expr<'a>),
    /// `__proto__: a`
    Prototype(Expr<'a>),
    /// A method.
    Method(Key<'a>, &'a Function<'a>),
    /// `get a() {}`
    Getter(Key<'a>, &'a Function<'a>),
    /// `set a(b) {}`
    Setter(Key<'a>, &'a Function<'a>),
    /// `...a`
    Spread(Expr<'a>),
}

/// Something that takes a value: a variable, a property or parts of either.
#[derive(Clone, Copy, Debug)]
pub enum Pattern<'a> {
    /// A variable, and where it stands.
    Ident(Name, u32),
    /// A property.
    Target(&'a Expr<'a>),
    /// Properties of an object.
    Object {
        /// Where it stands.
        at: u32,
        /// The properties.
        properties: &'a [(Key<'a>, Element<'a>)],
        /// What takes all others.
        rest: Option<&'a Pattern<'a>>,
    },
    /// Elements of something to iterate over.
    Array {
        /// Where it stands.
        at: u32,
        /// The elements, with `None` for those that are skipped.
        elements: &'a [Option<Element<'a>>],
        /// What takes all others.
        rest: Option<&'a Pattern<'a>>,
    },
}

/// A pattern and the value it takes when there is none.
#[derive(Clone, Copy, Debug)]
pub struct Element<'a> {
    /// What takes the value.
    pub pattern: Pattern<'a>,
    /// The value instead of `undefined`.
    pub default: Option<&'a Expr<'a>>,
}

/// How a variable came to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VariableKind {
    /// `var`
    Var,
    /// A `var` that exists because of a function in a block.
    Hoisted,
    /// A function at the top of a function or script.
    TopFunction,
    /// A parameter.
    Param,
    /// `let`
    Let,
    /// `const`
    Const,
    /// `using`
    Using,
    /// `await using`
    AwaitUsing,
    /// A class.
    Class,
    /// A function in a block.
    BlockFunction,
    /// The parameter of `catch`.
    Catch,
    /// The name of a function expression inside of it.
    FunctionName,
    /// The name of a class inside of it.
    ClassName,
    /// Something imported from another module.
    Import,
    /// A private name of a class.
    Private,
    /// `this`, `arguments` and other things every function has.
    Implicit,
    /// Storage the compiler asked for.
    Hidden,
}

impl VariableKind {
    /// Reports whether the variable cannot be read before its declaration ran.
    pub fn is_lexical(self) -> bool {
        matches!(
            self,
            VariableKind::Let
                | VariableKind::Const
                | VariableKind::Using
                | VariableKind::AwaitUsing
                | VariableKind::Class
                | VariableKind::ClassName
        )
    }

    /// Reports whether assigning to the variable is an error.
    pub fn is_constant(self) -> bool {
        matches!(
            self,
            VariableKind::Const
                | VariableKind::Using
                | VariableKind::AwaitUsing
                | VariableKind::ClassName
                | VariableKind::Import
        )
    }
}

/// A variable of a scope.
#[derive(Clone, Copy, Debug)]
pub struct Variable {
    /// Its name.
    pub name: Name,
    /// How it came to be.
    pub kind: VariableKind,
    /// Whether a function inside uses it, so that it must outlive the call.
    pub captured: bool,
}

/// A region of the source with its own variables.
#[derive(Clone, Copy, Debug)]
pub struct Scope<'a> {
    /// The variables.
    pub variables: &'a [Variable],
    /// Functions that exist from the start of the scope.
    pub functions: &'a [&'a Function<'a>],
    /// Whether variables may be looked up by name while the program runs,
    /// because of `eval`.
    pub dynamic: bool,
}

/// What a function is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FunctionKind {
    /// A declaration or expression.
    Normal,
    /// An arrow function.
    Arrow,
    /// A method of an object or class.
    Method,
    /// A getter.
    Getter,
    /// A setter.
    Setter,
    /// The constructor of a class.
    Constructor,
    /// The constructor of a class that extends another.
    DerivedConstructor,
    /// The initializers of all fields of a class, or of all static ones with
    /// the static blocks.
    Fields,
    /// A static block.
    StaticBlock,
}

/// A parameter.
pub type Param<'a> = Element<'a>;

/// A function.
#[derive(Clone, Copy, Debug)]
pub struct Function<'a> {
    /// Its name in the source.
    pub name: Option<Name>,
    /// What it is.
    pub kind: FunctionKind,
    /// Whether it is an async function.
    pub is_async: bool,
    /// Whether it is a generator.
    pub is_generator: bool,
    /// Whether it is in strict mode.
    pub strict: bool,
    /// The parameters.
    pub params: &'a [Param<'a>],
    /// What takes all further arguments.
    pub rest: Option<&'a Pattern<'a>>,
    /// Whether all parameters are plain names.
    pub simple_params: bool,
    /// The value of the `length` property.
    pub length: u32,
    /// The parameters and, if they are simple, all variables of the body.
    pub scope: Scope<'a>,
    /// The variables of the body if the parameters are not simple.
    pub body_scope: Option<&'a Scope<'a>>,
    /// The statements.
    pub body: &'a [Stmt<'a>],
    /// The fields of a class for [`FunctionKind::Fields`].
    pub fields: &'a [Field<'a>],
    /// Where functions in blocks start that also set a `var` with their name.
    pub hoisted: &'a [u32],
    /// Whether the function calls `eval` directly, itself or in an arrow
    /// function.
    pub has_eval: bool,
    /// Offset from which it can be read again: the parameters, or the first byte
    /// of an arrow function.
    pub read_from: u32,
    /// Offset of the first byte.
    pub start: u32,
    /// Offset after the last byte.
    pub end: u32,
}

/// A class.
#[derive(Clone, Copy, Debug)]
pub struct Class<'a> {
    /// Its name in the source.
    pub name: Option<Name>,
    /// What it extends.
    pub heritage: Option<&'a Expr<'a>>,
    /// The constructor, if it is written.
    pub constructor: Option<&'a Function<'a>>,
    /// Methods and accessors, and the keys of fields that are computed.
    pub members: &'a [Member<'a>],
    /// The initializers of instance fields.
    pub fields: Option<&'a Function<'a>>,
    /// The initializers of static fields and static blocks.
    pub static_fields: Option<&'a Function<'a>>,
    /// Holds the name, private names and computed keys.
    pub scope: Scope<'a>,
    /// Offset of the first byte.
    pub start: u32,
    /// Offset after the last byte.
    pub end: u32,
}

/// What a member of a class is.
#[derive(Clone, Copy, Debug)]
pub enum MemberKind<'a> {
    /// A method.
    Method(&'a Function<'a>),
    /// A getter.
    Getter(&'a Function<'a>),
    /// A setter.
    Setter(&'a Function<'a>),
    /// A field whose computed key is stored in this variable.
    FieldKey(Name),
}

/// A member of a class.
#[derive(Clone, Copy, Debug)]
pub struct Member<'a> {
    /// Its name.
    pub key: Key<'a>,
    /// Whether it belongs to the class itself.
    pub is_static: bool,
    /// What it is.
    pub kind: MemberKind<'a>,
}

/// Something done when an instance or class is initialized.
#[derive(Clone, Copy, Debug)]
pub enum Field<'a> {
    /// Defines a field.
    Define {
        /// Its name.
        key: FieldKey,
        /// Its value.
        value: Option<&'a Expr<'a>>,
        /// Where it stands.
        at: u32,
    },
    /// Runs a static block.
    Block(&'a Function<'a>),
}

/// The name of a field.
#[derive(Clone, Copy, Debug)]
pub enum FieldKey {
    /// Known from the source.
    Name(Name),
    /// A number.
    Number(f64),
    /// Computed before and stored in a variable of the class.
    Stored(Name),
    /// `#a`
    Private(Name),
}

/// A statement and where it starts.
#[derive(Clone, Copy, Debug)]
pub struct Stmt<'a> {
    /// Offset in the source.
    pub at: u32,
    /// What it is.
    pub kind: StmtKind<'a>,
}

/// A declared pattern with its first value.
pub type Declarator<'a> = (Pattern<'a>, Option<&'a Expr<'a>>);

/// What comes before the first round of a `for` loop.
#[derive(Clone, Copy, Debug)]
pub enum ForInit<'a> {
    /// Declarations.
    Declare(VariableKind, &'a [Declarator<'a>]),
    /// An expression.
    Expr(&'a Expr<'a>),
}

/// What takes the values of a `for` loop over something.
#[derive(Clone, Copy, Debug)]
pub enum ForTarget<'a> {
    /// A new variable or several, with the first value old scripts may give.
    Declare(VariableKind, Pattern<'a>, Option<&'a Expr<'a>>),
    /// Something that exists.
    Assign(Pattern<'a>),
}

/// What a `for` loop goes over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ForKind {
    /// `in`
    In,
    /// `of`
    Of,
    /// `for await`
    AwaitOf,
}

/// A part of a `switch` statement.
#[derive(Clone, Copy, Debug)]
pub struct Case<'a> {
    /// What it is for, or `None` for `default`.
    pub test: Option<&'a Expr<'a>>,
    /// The statements.
    pub body: &'a [Stmt<'a>],
}

/// The part of `try` that handles errors.
#[derive(Clone, Copy, Debug)]
pub struct Catch<'a> {
    /// What takes the error.
    pub param: Option<Pattern<'a>>,
    /// Holds the parameter.
    pub scope: &'a Scope<'a>,
    /// The block.
    pub body: &'a Block<'a>,
}

/// Statements in braces.
#[derive(Clone, Copy, Debug)]
pub struct Block<'a> {
    /// The variables.
    pub scope: Scope<'a>,
    /// The statements.
    pub body: &'a [Stmt<'a>],
}

/// The kinds of statements.
#[derive(Clone, Copy, Debug)]
pub enum StmtKind<'a> {
    /// Nothing.
    Empty,
    /// An expression.
    Expr(&'a Expr<'a>),
    /// Declarations of variables.
    Declare(VariableKind, &'a [Declarator<'a>]),
    /// A function, which exists already when this runs.
    Function(&'a Function<'a>),
    /// A class.
    Class(&'a Class<'a>),
    /// Statements in braces.
    Block(&'a Block<'a>),
    /// `if`
    If(&'a Expr<'a>, &'a Stmt<'a>, Option<&'a Stmt<'a>>),
    /// `for (;;)`
    For {
        /// The variables.
        scope: &'a Scope<'a>,
        /// Done before the first round.
        init: Option<ForInit<'a>>,
        /// Tested before each round.
        test: Option<&'a Expr<'a>>,
        /// Done after each round.
        update: Option<&'a Expr<'a>>,
        /// Done in each round.
        body: &'a Stmt<'a>,
    },
    /// `for (in)` or `for (of)`
    ForEach {
        /// The variables.
        scope: &'a Scope<'a>,
        /// What it goes over.
        kind: ForKind,
        /// What takes the values.
        target: &'a ForTarget<'a>,
        /// The object.
        object: &'a Expr<'a>,
        /// Done in each round.
        body: &'a Stmt<'a>,
    },
    /// `while`
    While(&'a Expr<'a>, &'a Stmt<'a>),
    /// `do`
    DoWhile(&'a Stmt<'a>, &'a Expr<'a>),
    /// `return`
    Return(Option<&'a Expr<'a>>),
    /// `break`
    Break(Option<Name>),
    /// `continue`
    Continue(Option<Name>),
    /// `throw`
    Throw(&'a Expr<'a>),
    /// `try`
    Try(&'a Block<'a>, Option<&'a Catch<'a>>, Option<&'a Block<'a>>),
    /// `switch`
    Switch(&'a Expr<'a>, &'a Scope<'a>, &'a [Case<'a>]),
    /// A statement with a label.
    Labeled(Name, &'a Stmt<'a>),
    /// `with`
    With(&'a Expr<'a>, &'a Stmt<'a>),
    /// `debugger`
    Debugger,
    /// `export default` and an expression.
    ExportDefault(&'a Expr<'a>),
}

/// A module that another one asks for.
#[derive(Clone, Copy, Debug)]
pub struct ModuleRequest<'a> {
    /// The name in the source.
    pub specifier: Name,
    /// The attributes after `with`.
    pub attributes: &'a [(Name, Name)],
    /// When it is evaluated.
    pub phase: ImportPhase,
}

/// Something a module imports.
#[derive(Clone, Copy, Debug)]
pub struct Import {
    /// Which request it comes from.
    pub request: u32,
    /// Its name there, or `None` for all exports as an object.
    pub name: Option<Name>,
    /// Its name here.
    pub local: Name,
}

/// Something a module exports.
#[derive(Clone, Copy, Debug)]
pub enum Export {
    /// A variable of the module.
    Local {
        /// Its name for others.
        name: Name,
        /// Its name here.
        local: Name,
    },
    /// An export of another module, or all of them as an object.
    Indirect {
        /// Its name for others.
        name: Name,
        /// Which request it comes from.
        request: u32,
        /// Its name there, or `None` for all exports as an object.
        import: Option<Name>,
    },
    /// All exports of another module.
    Star(u32),
}

/// A whole script or module.
#[derive(Clone, Copy, Debug)]
pub struct Program<'a> {
    /// The top as a function without parameters.
    pub main: &'a Function<'a>,
    /// Whether it is a module.
    pub is_module: bool,
    /// Whether it waits for something at the top.
    pub has_await: bool,
    /// The modules it asks for.
    pub requests: &'a [ModuleRequest<'a>],
    /// What it imports.
    pub imports: &'a [Import],
    /// What it exports.
    pub exports: &'a [Export],
}
