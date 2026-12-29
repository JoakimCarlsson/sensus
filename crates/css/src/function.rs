//! Functions that pages define with `@function`, and calls of them.

use crate::condition;
use crate::container::{ContainerQuery, StyleTest, read_style_query};
use crate::media::MediaList;
use crate::parse::{Input, Piece, split};
use crate::substitute::{Values, substitute};
use crate::token::Token;
use crate::word::Word;
use dom::{Atom, FastMap};
use std::cell::RefCell;
use std::rc::Rc;

/// A parameter of a function.
#[derive(Debug)]
pub struct Parameter {
    /// Its name, with two dashes.
    pub name: Atom,
    /// What its values look like; anything if there is no syntax.
    pub syntax: Option<String>,
    /// The value without an argument.
    pub default: Option<String>,
}

/// A part of the body of a function.
#[derive(Debug)]
pub enum Statement {
    /// A local value, or the result if the name is `result`.
    Declare(Atom, String),
    /// `@media`
    Media(MediaList, Vec<Statement>),
    /// `@supports` whose condition holds.
    Supports(bool, Vec<Statement>),
    /// `@container`
    Container(Vec<ContainerQuery>, Vec<Statement>),
}

/// A function of a page.
#[derive(Debug)]
pub struct Function {
    /// Its name, with two dashes.
    pub name: Atom,
    /// Its parameters in order.
    pub parameters: Vec<Parameter>,
    /// What the result looks like; anything if there is no syntax.
    pub returns: Option<String>,
    /// What it does.
    pub body: Vec<Statement>,
}

impl Function {
    /// Reports whether the body asks about the device.
    pub fn asks_about_device(&self) -> bool {
        /// Reports whether one of the statements is or holds `@media`.
        fn any(list: &[Statement]) -> bool {
            list.iter().any(|statement| match statement {
                Statement::Declare(..) => false,
                Statement::Media(..) => true,
                Statement::Supports(_, inner) | Statement::Container(_, inner) => any(inner),
            })
        }
        any(&self.body)
    }
}

/// Reports whether a name of a function is that of a function of a page.
pub fn is_dashed_name(name: &str) -> bool {
    name.len() > 2 && name.starts_with("--")
}

/// Reports whether a text calls a function of a page.
pub fn has_call(text: &str) -> bool {
    text.contains("--")
        && split(text)
            .iter()
            .any(|piece| matches!(&piece.token, Token::Function(name) if is_dashed_name(name)))
}

/// Returns how a token changes how deep inside brackets one is.
fn step(token: &Token) -> i32 {
    match token {
        Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => 1,
        Token::ParenClose | Token::SquareClose | Token::CurlyClose => -1,
        _ => 0,
    }
}

/// Splits a text at the commas outside of brackets.
pub fn arguments(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut from) = (0, 0);
    for piece in split(text) {
        depth += step(&piece.token);
        if depth == 0 && piece.token == Token::Comma {
            out.push(&text[from..piece.start]);
            from = piece.start + 1;
        }
    }
    out.push(&text[from..]);
    out
}

/// Reads the type of a parameter or result: a part of a syntax, or `type()`
/// around a whole one.
pub(crate) fn read_type(text: &str) -> Option<String> {
    let text = text.trim();
    let is_type_function = text
        .get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case("type("));
    let syntax = if is_type_function {
        text[5..].strip_suffix(')')?.trim()
    } else {
        if text.contains('|') || text == "*" {
            return None;
        }
        text
    };
    crate::register::is_syntax(syntax).then(|| syntax.to_owned())
}

/// Reads one parameter.
fn read_parameter(text: &str) -> Option<Parameter> {
    let pieces = split(text);
    let mut depth = 0;
    let mut colon = None;
    for piece in &pieces {
        if depth == 0 && piece.token == Token::Colon {
            colon = Some(piece.start);
            break;
        }
        depth += step(&piece.token);
    }
    let (head, default) = match colon {
        Some(at) => (&text[..at], Some(text[at + 1..].trim())),
        None => (text, None),
    };
    let head = head.trim();
    let pieces = split(head);
    let Some(Piece {
        token: Token::Ident(name),
        ..
    }) = pieces.first()
    else {
        return None;
    };
    if !is_dashed_name(name) {
        return None;
    }
    let after = pieces
        .get(1)
        .map_or("", |piece| &head[piece.start..])
        .trim();
    let syntax = match after {
        "" => None,
        after => Some(read_type(after)?),
    };
    if let Some(default) = default {
        let mut depth = 0;
        for piece in split(default) {
            let is_broken = matches!(piece.token, Token::BadString | Token::BadUrl)
                || depth == 0 && matches!(piece.token, Token::Semicolon | Token::Delim('!'));
            depth += step(&piece.token);
            if is_broken || depth < 0 {
                return None;
            }
        }
        let is_late = crate::parse::needs_element(&split(default))?;
        let is_word = Word::find(default).is_some_and(|word| word.is_global());
        if depth != 0
            || !is_late
                && !is_word
                && syntax
                    .as_deref()
                    .is_some_and(|syntax| !crate::register::matches(syntax, default))
        {
            return None;
        }
    }
    Some(Parameter {
        name: Atom::new(name),
        syntax,
        default: default.map(str::to_owned),
    })
}

/// Reads what follows `@function`: the name, the parameters and the type of
/// the result. Returns a function without a body.
pub fn read_prelude(prelude: &str) -> Option<Function> {
    let pieces = split(prelude);
    let Some(Piece {
        token: Token::Function(name),
        ..
    }) = pieces.first()
    else {
        return None;
    };
    if !is_dashed_name(name) {
        return None;
    }
    let mut depth = 0;
    let close = pieces.iter().position(|piece| {
        depth += step(&piece.token);
        depth == 0
    })?;
    if pieces[close].token != Token::ParenClose {
        return None;
    }
    let open = prelude.find('(')? + 1;
    let inside = prelude[open..pieces[close].start].trim();
    let mut parameters: Vec<Parameter> = Vec::new();
    if !inside.is_empty() {
        for text in arguments(inside) {
            let parameter = read_parameter(text.trim())?;
            if parameters.iter().any(|known| known.name == parameter.name) {
                return None;
            }
            parameters.push(parameter);
        }
    }
    let rest = prelude[pieces[close].start + 1..].trim();
    let returns = match rest {
        "" => None,
        rest => {
            let (word, kind) = rest.split_once(char::is_whitespace)?;
            if !word.eq_ignore_ascii_case("returns") {
                return None;
            }
            Some(read_type(kind)?)
        }
    };
    Some(Function {
        name: Atom::new(name),
        parameters,
        returns,
        body: Vec::new(),
    })
}

/// What a name stands for inside of a call.
enum Local<'a> {
    /// A value declared in the body.
    Declared(&'a str),
    /// A parameter with its argument, if there is one.
    Given(&'a Parameter, Option<String>),
    /// A parameter whose value was worked out.
    Known(Option<Rc<str>>),
}

/// The values inside of a call of a function.
struct Frame<'a, 'b> {
    /// What the call is part of.
    outer: &'b mut dyn Values,
    /// The function.
    function: &'a Function,
    /// Its parameters and local values.
    locals: FastMap<Atom, Local<'a>>,
    /// The values of the parameters, once worked out.
    given: FastMap<Atom, Option<Rc<str>>>,
    /// Those that were worked out.
    done: FastMap<Atom, Option<Rc<str>>>,
    /// Those being worked out, to find circles.
    open: Vec<Atom>,
    /// Those in a circle.
    broken: Vec<Atom>,
    /// Whether the function calls itself.
    is_circular: bool,
}

impl Frame<'_, '_> {
    /// Works out a local value or parameter.
    fn work_out(&mut self, name: Atom) -> Option<Rc<str>> {
        match self.locals.get(&name)? {
            Local::Known(value) => value.clone(),
            Local::Declared(text) => {
                let text = *text;
                match Word::find(text).filter(|word| word.is_global()) {
                    Some(word) => self.word_value(name, word),
                    None => {
                        let made: Rc<str> = substitute(text, self)?.trim().into();
                        match Word::find(&made).filter(|word| word.is_global()) {
                            Some(word) => self.word_value(name, word),
                            None => Some(made),
                        }
                    }
                }
            }
            Local::Given(parameter, argument) => {
                let parameter: &Parameter = parameter;
                let argument = argument.clone();
                let syntax = parameter.syntax.as_deref();
                let given = argument.and_then(|text| self.typed(syntax, text));
                given
                    .or_else(|| {
                        let default = parameter.default.as_deref()?;
                        match Word::find(default).filter(|word| word.is_global()) {
                            Some(Word::INHERIT) => {
                                self.outer.custom(name).map(|own| own.to_string())
                            }
                            Some(_) => None,
                            None => {
                                let made = substitute(default, self)?;
                                self.typed(syntax, made.trim().to_owned())
                            }
                        }
                    })
                    .map(Rc::from)
            }
        }
    }

    /// Returns what a keyword of all properties stands for as the value of a
    /// name inside of the body.
    fn word_value(&mut self, name: Atom, word: Word) -> Option<Rc<str>> {
        match word {
            Word::INITIAL => self.given.get(&name).cloned().flatten(),
            Word::INHERIT => self.outer.custom(name),
            _ => None,
        }
    }

    /// Returns a value as its syntax computes it, or nothing if it does not
    /// fit.
    fn typed(&mut self, syntax: Option<&str>, text: String) -> Option<String> {
        match syntax {
            None | Some("*") => Some(text),
            Some(syntax) => self.outer.computed(syntax, &text),
        }
    }
}

impl Values for Frame<'_, '_> {
    fn custom(&mut self, name: Atom) -> Option<Rc<str>> {
        if let Some(value) = self.done.get(&name) {
            return value.clone();
        }
        if let Some(at) = self.open.iter().position(|open| *open == name) {
            let circle = self.open[at..].to_vec();
            self.broken.extend(circle);
            return None;
        }
        if !self.locals.contains_key(&name) {
            return self.outer.custom(name);
        }
        self.open.push(name);
        let mut value = self.work_out(name);
        self.open.pop();
        if self.broken.contains(&name) {
            value = None;
        }
        self.done.insert(name, value.clone());
        value
    }

    fn attribute(&mut self, name: &str) -> Option<String> {
        self.outer.attribute(name)
    }

    fn siblings(&mut self, is_count: bool) -> usize {
        self.outer.siblings(is_count)
    }

    fn test(&mut self, name: &str, inside: &str) -> bool {
        self.outer.test(name, inside)
    }

    fn amount(&mut self, text: &str) -> Option<(u8, f64)> {
        self.outer.amount(text)
    }

    fn inherited(&mut self, name: Atom) -> Option<Rc<str>> {
        self.outer.custom(name)
    }

    fn initial(&mut self, name: Atom) -> Option<Rc<str>> {
        self.given.get(&name).cloned().flatten()
    }

    fn meaning(&mut self, name: Atom, value: &str) -> Option<Option<Rc<str>>> {
        match Word::find(value).filter(|word| word.is_global()) {
            Some(Word::INITIAL) => Some(self.initial(name)),
            Some(Word::INHERIT) => Some(self.inherited(name)),
            _ => substitute(value, self).map(|text| Some(text.into())),
        }
    }

    fn function(&mut self, name: Atom) -> Option<Rc<Function>> {
        self.outer.function(name)
    }

    fn enter_circle(&mut self, name: Atom) -> bool {
        let is_circle = self.outer.enter_circle(name) || self.function.name == name;
        self.is_circular |= is_circle;
        is_circle
    }

    fn computed(&mut self, syntax: &str, text: &str) -> Option<String> {
        self.outer.computed(syntax, text)
    }

    fn fits_media(&mut self, media: &MediaList) -> bool {
        self.outer.fits_media(media)
    }

    fn fits_containers(&mut self, queries: &[ContainerQuery]) -> bool {
        self.outer.fits_containers(queries)
    }
}

/// Reports whether the condition of `if()` holds: `style()`, `media()` and
/// `supports()` joined by `not`, `and` and `or`.
pub fn if_holds(values: &mut dyn Values, condition: &str) -> bool {
    let pieces = split(condition);
    let mut input = Input::new(condition, &pieces);
    let test = |input: &mut Input| {
        let Some(Token::Function(name)) = input.peek() else {
            return None;
        };
        let name = name.to_ascii_lowercase();
        input.next();
        let from = input.offset();
        let end = input.skip_group();
        Some((name, input.between(from, end).trim().to_owned()))
    };
    let Some(found) = condition::read(&mut input, true, &test) else {
        return false;
    };
    input.skip_space();
    if !input.is_done() {
        return false;
    }
    let values = RefCell::new(values);
    let holds = found.holds(&|(name, inside)| {
        let mut values = values.borrow_mut();
        Some(match name.as_str() {
            "style" => {
                let query = read_style_query(inside)?;
                let inner = RefCell::new(&mut **values);
                query.holds(&|test| Some(passes(&mut **inner.borrow_mut(), test)))?
            }
            _ => values.test(name, inside),
        })
    });
    holds == Some(true)
}

/// Reports whether a test of the values that `style()` asks about holds.
fn passes(values: &mut dyn Values, test: &StyleTest) -> bool {
    match test {
        StyleTest::Exists(name) => {
            let own = values.custom(*name);
            own.is_some() && own != values.initial(*name)
        }
        StyleTest::Is(name, value) => {
            let own = values.custom(*name);
            let Some(wanted) = values.meaning(*name, value) else {
                return false;
            };
            own.as_deref().map(str::trim) == wanted.as_deref().map(str::trim)
        }
        StyleTest::Range(parts, signs) => {
            let amounts: Option<Vec<(u8, f64)>> = parts
                .iter()
                .map(|part| {
                    let is_name = part.starts_with("--") && !part.contains(char::is_whitespace);
                    let text = match is_name {
                        true => values.custom(Atom::new(part))?.to_string(),
                        false => substitute(part, values)?,
                    };
                    values.amount(&text)
                })
                .collect();
            amounts.is_some_and(|amounts| {
                amounts.windows(2).zip(signs).all(|(pair, sign)| {
                    (pair[0].0 == pair[1].0 || pair.contains(&(0, 0.0)))
                        && sign.compare(pair[0].1, pair[1].1)
                })
            })
        }
    }
}

/// Adds the declarations of a body that apply.
fn collect<'a>(
    list: &'a [Statement],
    values: &mut dyn Values,
    locals: &mut FastMap<Atom, Local<'a>>,
    result: &mut Option<&'a str>,
) {
    for statement in list {
        match statement {
            Statement::Declare(name, text) if name.as_str() == "result" => *result = Some(text),
            Statement::Declare(name, text) => {
                locals.insert(*name, Local::Declared(text));
            }
            Statement::Media(media, inner) => {
                if values.fits_media(media) {
                    collect(inner, values, locals, result);
                }
            }
            Statement::Supports(holds, inner) => {
                if *holds {
                    collect(inner, values, locals, result);
                }
            }
            Statement::Container(queries, inner) => {
                if values.fits_containers(queries) {
                    collect(inner, values, locals, result);
                }
            }
        }
    }
}

/// Returns what a call of a function of the page stands for. The arguments
/// were substituted where the call is; those that have no value are nothing.
/// Returns nothing if there is no such function, there are too many arguments
/// or too few for the parameters without a default, the function calls itself
/// or its result is not valid.
pub fn call(values: &mut dyn Values, name: Atom, arguments: Vec<Option<String>>) -> Option<String> {
    let function = values.function(name)?;
    let missing = function.parameters.get(arguments.len()..)?;
    if missing.iter().any(|parameter| parameter.default.is_none()) || values.enter_circle(name) {
        return None;
    }
    let mut arguments = arguments.into_iter();
    let mut locals = FastMap::default();
    for parameter in &function.parameters {
        let argument = arguments.next().flatten();
        locals.insert(parameter.name, Local::Given(parameter, argument));
    }
    let mut frame = Frame {
        outer: values,
        function: &function,
        locals,
        given: FastMap::default(),
        done: FastMap::default(),
        open: Vec::new(),
        broken: Vec::new(),
        is_circular: false,
    };
    for parameter in &function.parameters {
        let value = frame.custom(parameter.name);
        frame.given.insert(parameter.name, value);
    }
    let mut locals: FastMap<Atom, Local> = frame
        .given
        .iter()
        .map(|(name, value)| (*name, Local::Known(value.clone())))
        .collect();
    let mut result = None;
    collect(&function.body, frame.outer, &mut locals, &mut result);
    frame.locals = locals;
    let text = result?;
    let calling: Vec<Atom> = frame
        .locals
        .iter()
        .filter(|(_, local)| matches!(local, Local::Declared(text) if has_call(text)))
        .map(|(name, _)| *name)
        .collect();
    for name in calling {
        frame.custom(name);
    }
    if Word::find(text).is_some_and(|word| word.is_global()) {
        return (!frame.is_circular).then(|| text.to_owned());
    }
    let made = substitute(text, &mut frame)?;
    let made = frame.typed(function.returns.as_deref(), made.trim().to_owned())?;
    (!frame.is_circular).then_some(made)
}
