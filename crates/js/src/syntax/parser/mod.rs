//! Turning scripts and modules into syntax trees.

mod expression;
mod function;
mod module;
mod statement;

use super::arena::Arena;
use super::ast::ImportPhase;
use super::ast::{
    Export, Expr, ExprKind, Function, FunctionKind, Import, Item, ModuleRequest, Program, Stmt,
    StmtKind,
};
use super::lexer::{Kind, Lexer, Result, Token, error};
use super::names::{Name, Names, known};
use super::scope::{Mark, ScopeKind, Tracker};
use std::collections::HashSet;

/// The message for scripts that are nested too deeply.
pub const TOO_DEEP: &str = "Maximum call stack size exceeded";

/// What surrounds the source and what it is.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options<'o> {
    /// Whether it is a module.
    pub is_module: bool,
    /// Whether it is given to a direct call of `eval`.
    pub is_eval: bool,
    /// Whether it is in strict mode from the start.
    pub strict: bool,
    /// Whether `new.target` is allowed.
    pub in_function: bool,
    /// Whether `super.a` is allowed.
    pub in_method: bool,
    /// Whether `super()` is allowed.
    pub in_derived: bool,
    /// Whether `arguments` is forbidden, as in the initializers of fields.
    pub in_field: bool,
    /// Private names of the classes around it, with `#`.
    pub private_names: &'o [&'o [u8]],
    /// Lowest address the stack may reach, or 0 for a megabyte from here.
    pub stack_limit: usize,
}

/// What the current place in the source allows.
#[derive(Clone, Copy, Default)]
struct Context {
    /// Strict mode.
    strict: bool,
    /// `return`
    can_return: bool,
    /// `await` waits.
    is_async: bool,
    /// `yield` yields.
    is_generator: bool,
    /// The parameters of a function are read.
    in_params: bool,
    /// `await` is reserved without being usable, as in static blocks.
    await_reserved: bool,
    /// `new.target`
    new_target: bool,
    /// `super.a`
    super_property: bool,
    /// `super()`
    super_call: bool,
    /// `arguments` is forbidden.
    no_arguments: bool,
    /// `break` without a label.
    can_break: bool,
    /// `continue` without a label.
    can_continue: bool,
}

/// The parameters of an arrow function that were read as an expression.
struct ArrowHead<'a> {
    /// The parameters.
    items: Vec<Item<'a>>,
    /// Where they begin among the references.
    mark: Mark,
    /// Offset of the first byte.
    start: u32,
    /// Whether the function is async.
    is_async: bool,
    /// Whether they call `eval`.
    has_eval: bool,
}

/// Reads a script.
pub struct Parser<'a> {
    /// Holds the tree.
    arena: &'a Arena,
    /// Splits the source.
    lexer: Lexer<'a>,
    /// Names and strings.
    names: Names<'a>,
    /// Finds out where names belong.
    tracker: Tracker<'a>,
    /// The next token.
    token: Token,
    /// Offset after the token before.
    previous_end: u32,
    /// What is allowed here.
    context: Context,
    /// Whether `in` is an operator here.
    allow_in: bool,
    /// Whether the source is a module.
    is_module: bool,
    /// Something only allowed if an object literal becomes a pattern.
    pending: Option<(u32, &'static str)>,
    /// The parameters of an arrow function whose `=>` is the next token.
    arrow: Option<ArrowHead<'a>>,
    /// Where the last `yield` or `await` expression stands, plus one.
    last_suspend: u32,
    /// Where `await` was last used as a name, plus one.
    last_await_name: u32,
    /// Number of calls of `eval` so far.
    evals: u32,
    /// Whether the top waits for something.
    has_await: bool,
    /// The labels around this place and whether they are on loops.
    labels: Vec<(Name, bool)>,
    /// Lowest address the stack may reach.
    stack_limit: usize,
    /// Where operands of `...` begin that a comma follows.
    spread_commas: Vec<u32>,
    /// Offset after the last parenthesis that a comma stands before.
    last_comma: u32,
    /// Where a parameter has the name of an earlier one.
    duplicate_param: Option<u32>,
    /// Number of labels directly before the statement at `labeled_at`.
    label_run: usize,
    /// Where the statement after the last label starts.
    labeled_at: u32,
    /// What a module asks for.
    requests: Vec<ModuleRequest<'a>>,
    /// What a module imports.
    imports: Vec<Import>,
    /// What a module exports.
    exports: Vec<Export>,
    /// The exported names.
    exported: HashSet<Name>,
    /// Where a function expression starts that does not see its own name.
    unbound_at: Option<u32>,
    /// Exported variables with their name for others and offset.
    exported_locals: Vec<(Name, Name, u32)>,
}

/// Reads a script or module. Returns the tree and its names.
///
/// # Errors
///
/// Fails when the source is not valid.
pub fn parse<'a>(
    source: &'a [u8],
    arena: &'a Arena,
    options: Options,
) -> Result<(Program<'a>, Names<'a>)> {
    let mut parser = Parser::new(source, arena, options)?;
    let program = parser.program(options)?;
    Ok((program, parser.names))
}

/// Reads a source that consists of one function expression. Returns it as the
/// value of a script.
///
/// # Errors
///
/// Fails when the source is something else.
pub fn parse_function<'a>(
    source: &'a [u8],
    arena: &'a Arena,
    options: Options,
) -> Result<(Program<'a>, Names<'a>)> {
    let mut parser = Parser::new(source, arena, options)?;
    parser.unbound_at = Some(0);
    parser.tracker.open(ScopeKind::Top);
    let expr = parser.primary()?;
    if parser.token.kind != Kind::End || !matches!(expr.kind, ExprKind::Function(_)) {
        return parser.unexpected();
    }
    let body = [Stmt {
        at: 0,
        kind: StmtKind::Expr(arena.add(expr)),
    }];
    let program = parser.finish(&body, options)?;
    Ok((program, parser.names))
}

/// What is known of a function that is read again.
#[derive(Clone, Copy, Debug)]
pub struct Again<'o> {
    /// What it is.
    pub kind: FunctionKind,
    /// Whether it is async.
    pub is_async: bool,
    /// Whether it is a generator.
    pub is_generator: bool,
    /// The name it has inside of itself.
    pub own_name: Option<&'o [u8]>,
    /// Offset at which to start.
    pub read_from: u32,
}

/// Reads one function of a source that was read before.
///
/// # Errors
///
/// Fails only when the stack is used up.
pub fn parse_again<'a>(
    source: &'a [u8],
    arena: &'a Arena,
    options: Options,
    again: Again,
) -> Result<(&'a Function<'a>, Names<'a>)> {
    let mut parser = Parser::new(source, arena, options)?;
    parser.lexer.at = again.read_from as usize;
    parser.tracker.open(ScopeKind::Top);
    parser.advance()?;
    let function = if again.kind == FunctionKind::Arrow {
        parser.context.is_async = false;
        parser.context.is_generator = false;
        match parser.assign()?.kind {
            ExprKind::Function(function) => function,
            _ => return parser.unexpected(),
        }
    } else {
        let name = again.own_name.map(|name| (parser.names.copy(name), 0));
        parser.function(&function::Header {
            name,
            kind: again.kind,
            is_async: again.is_async,
            is_generator: again.is_generator,
            start: again.read_from,
            is_expression: name.is_some(),
            read_from: 0,
        })?
    };
    Ok((function, parser.names))
}

impl<'a> Parser<'a> {
    /// Creates a parser and reads the first token.
    fn new(source: &'a [u8], arena: &'a Arena, options: Options) -> Result<Self> {
        let marker = 0u8;
        let here = &raw const marker as usize;
        let mut parser = Parser {
            arena,
            lexer: Lexer {
                source,
                at: 0,
                html_comments: !options.is_module,
            },
            names: Names::new(arena),
            tracker: Tracker::new(arena),
            token: Token {
                kind: Kind::End,
                start: 0,
                end: 0,
                name: known::EMPTY,
                number: 0.0,
                after_line: false,
                escaped: false,
                cooked: None,
                is_tail: false,
            },
            previous_end: 0,
            context: Context {
                strict: options.strict || options.is_module,
                is_async: options.is_module,
                new_target: options.in_function,
                super_property: options.in_method,
                super_call: options.in_derived,
                no_arguments: options.in_field,
                ..Context::default()
            },
            allow_in: true,
            is_module: options.is_module,
            pending: None,
            arrow: None,
            last_suspend: 0,
            last_await_name: 0,
            evals: 0,
            has_await: false,
            labels: Vec::new(),
            stack_limit: match options.stack_limit {
                0 => here.saturating_sub(1 << 20),
                limit => limit,
            },
            spread_commas: Vec::new(),
            last_comma: 0,
            duplicate_param: None,
            label_run: 0,
            labeled_at: 0,
            requests: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            exported: HashSet::new(),
            unbound_at: None,
            exported_locals: Vec::new(),
        };
        parser.tracker.is_module = options.is_module;
        parser.token = parser.lexer.next(&mut parser.names)?;
        Ok(parser)
    }

    /// Reads the whole source.
    fn program(&mut self, options: Options) -> Result<Program<'a>> {
        self.tracker.open(ScopeKind::Top);
        let mut body = Vec::new();
        self.directives(&mut body)?;
        while self.token.kind != Kind::End {
            let stmt = if self.is_module {
                self.module_item()?
            } else {
                self.statement_in_list()?
            };
            body.push(stmt);
        }
        self.finish(&body, options)
    }

    /// Closes the top scope and puts the program together.
    fn finish(&mut self, body: &[Stmt<'a>], options: Options) -> Result<Program<'a>> {
        for (local, name, at) in std::mem::take(&mut self.exported_locals) {
            if !self.tracker.is_declared(local) {
                let local = self.names.display(local);
                return error(
                    at as usize,
                    format!("Export '{local}' is not defined in module"),
                );
            }
            let import = self.imports.iter().find(|import| import.local == local);
            self.exports.push(match import {
                Some(import) if self.is_forwarded(import) => Export::Indirect {
                    name,
                    request: import.request,
                    import: import.name,
                },
                _ => Export::Local { name, local },
            });
        }
        let (closed, hoisted) = self.tracker.close_function(None);
        for (name, at) in self.tracker.unresolved() {
            let text = self.names.text(name);
            if text.first() == Some(&b'#') && !options.private_names.contains(&text) {
                let text = self.names.display(name);
                return error(
                    at as usize,
                    format!("Private field '{text}' must be declared in an enclosing class"),
                );
            }
        }
        let main = Function {
            name: None,
            kind: if options.is_eval {
                FunctionKind::Arrow
            } else {
                FunctionKind::Normal
            },
            is_async: self.is_module && self.has_await,
            is_generator: false,
            strict: self.context.strict,
            params: &[],
            rest: None,
            simple_params: true,
            length: 0,
            scope: closed.scope,
            body_scope: None,
            body: self.arena.add_slice(body),
            fields: &[],
            hoisted,
            has_eval: closed.has_eval,
            read_from: 0,
            start: 0,
            end: self.lexer.source.len() as u32,
        };
        Ok(Program {
            main: self.arena.add(main),
            is_module: self.is_module,
            has_await: self.has_await,
            requests: self.arena.add_slice(&self.requests),
            imports: self.arena.add_slice(&self.imports),
            exports: self.arena.add_slice(&self.exports),
        })
    }

    /// Reports whether exporting an import leads to the other module instead of
    /// a variable of this one.
    fn is_forwarded(&self, import: &Import) -> bool {
        let request = &self.requests[import.request as usize];
        import.name.is_some() || request.phase == ImportPhase::Evaluation
    }

    /// Moves on by one token and returns the one before.
    #[inline]
    fn advance(&mut self) -> Result<Token> {
        let next = self.lexer.next(&mut self.names)?;
        let token = std::mem::replace(&mut self.token, next);
        self.previous_end = token.end;
        Ok(token)
    }

    /// Returns the token after the next one.
    fn peek(&mut self) -> Result<Token> {
        let at = self.lexer.at;
        let token = self.lexer.next(&mut self.names);
        self.lexer.at = at;
        token
    }

    /// Returns the token after `next`, which [`Parser::peek`] returned.
    fn peek_second(&mut self, next: Token) -> Result<Token> {
        let at = std::mem::replace(&mut self.lexer.at, next.end as usize);
        let token = self.lexer.next(&mut self.names);
        self.lexer.at = at;
        token
    }

    /// Takes the next token if it is of a kind.
    #[inline]
    fn eat(&mut self, kind: Kind) -> Result<bool> {
        if self.token.kind != kind {
            return Ok(false);
        }
        self.check_keyword()?;
        self.advance()?;
        Ok(true)
    }

    /// Takes the next token, which must be of a kind.
    #[inline]
    fn expect(&mut self, kind: Kind) -> Result<Token> {
        if self.token.kind != kind {
            return self.unexpected();
        }
        self.check_keyword()?;
        self.advance()
    }

    /// Fails if the next token is a reserved word with escapes.
    fn check_keyword(&self) -> Result<()> {
        if self.token.escaped && self.token.kind.is_keyword() {
            return error(
                self.token.start as usize,
                "Keyword must not contain escaped characters",
            );
        }
        Ok(())
    }

    /// Reports whether the next token is a word that is only special here.
    #[inline]
    fn is_word(&self, name: Name) -> bool {
        self.token.kind == Kind::Ident && self.token.name == name && !self.token.escaped
    }

    /// Takes the next token if it is a word that is only special here.
    fn eat_word(&mut self, name: Name) -> Result<bool> {
        let found = self.is_word(name);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    /// Fails because of the next token.
    fn unexpected<T>(&self) -> Result<T> {
        let token = self.token;
        let message = match token.kind {
            Kind::End => "Unexpected end of input".to_owned(),
            Kind::Number | Kind::BigInt => "Unexpected number".to_owned(),
            Kind::String => "Unexpected string".to_owned(),
            Kind::Template => "Unexpected template string".to_owned(),
            Kind::Ident => format!("Unexpected identifier '{}'", self.names.display(token.name)),
            _ => {
                let text = &self.lexer.source[token.start as usize..token.end as usize];
                format!("Unexpected token '{}'", String::from_utf8_lossy(text))
            }
        };
        error(token.start as usize, message)
    }

    /// Takes a semicolon or accepts its absence where that is allowed.
    fn semicolon(&mut self) -> Result<()> {
        match self.token.kind {
            Kind::Semicolon => self.advance().map(|_| ()),
            Kind::BraceClose | Kind::End => Ok(()),
            _ if self.token.after_line => Ok(()),
            _ => self.unexpected(),
        }
    }

    /// Fails if the stack is nearly used up.
    fn check_stack(&self) -> Result<()> {
        let marker = 0u8;
        if (&raw const marker as usize) < self.stack_limit {
            return error(self.token.start as usize, TOO_DEEP);
        }
        Ok(())
    }

    /// Fails if a name is reserved here.
    fn check_name(&mut self, name: Name, at: u32) -> Result<()> {
        if name.0 > known::PUBLIC.0 {
            return Ok(());
        }
        let context = self.context;
        let message = match name {
            known::YIELD if context.is_generator || context.strict => {
                "Unexpected strict mode reserved word"
            }
            known::AWAIT => {
                if context.is_async || context.await_reserved || self.is_module {
                    "Unexpected reserved word"
                } else {
                    self.last_await_name = at + 1;
                    return Ok(());
                }
            }
            known::LET
            | known::STATIC
            | known::IMPLEMENTS
            | known::INTERFACE
            | known::PACKAGE
            | known::PRIVATE
            | known::PROTECTED
            | known::PUBLIC
                if context.strict =>
            {
                "Unexpected strict mode reserved word"
            }
            known::ARGUMENTS if context.no_arguments => {
                "'arguments' is not allowed in class field initializer or static initialization block"
            }
            _ => return Ok(()),
        };
        error(at as usize, message)
    }

    /// Fails if a name cannot be declared or assigned to here.
    fn check_binding(&mut self, name: Name, at: u32) -> Result<()> {
        self.check_name(name, at)?;
        if self.context.strict && matches!(name, known::EVAL | known::ARGUMENTS) {
            return error(at as usize, "Unexpected eval or arguments in strict mode");
        }
        Ok(())
    }

    /// Takes a name that is about to be declared.
    fn binding_name(&mut self) -> Result<(Name, u32)> {
        if self.token.kind != Kind::Ident {
            return self.unexpected();
        }
        self.check_binding(self.token.name, self.token.start)?;
        let token = self.advance()?;
        Ok((token.name, token.start))
    }

    /// Reads directives at the start of a script or function. Returns whether
    /// one of them asks for strict mode.
    fn directives(&mut self, body: &mut Vec<Stmt<'a>>) -> Result<bool> {
        let mut old_escape = None;
        let mut found = false;
        while self.token.kind == Kind::String {
            let token = self.token;
            let stmt = self.statement_in_list()?;
            let is_directive = matches!(
                stmt.kind,
                StmtKind::Expr(Expr { kind: ExprKind::String(_), at }) if *at == token.start
            );
            body.push(stmt);
            if !is_directive {
                break;
            }
            if token.escaped {
                old_escape = Some(token.start);
            }
            if token.name == known::USE_STRICT && token.end - token.start == 12 {
                self.context.strict = true;
                found = true;
            }
            if let Some(at) = old_escape
                && self.context.strict
            {
                return error(
                    at as usize,
                    "Octal escape sequences are not allowed in strict mode.",
                );
            }
        }
        Ok(found)
    }

    /// Puts an expression into the arena.
    #[inline]
    fn keep(&self, expr: Expr<'a>) -> &'a Expr<'a> {
        self.arena.add(expr)
    }
}

#[cfg(test)]
mod tests;
