//! Reading the values of properties.

use crate::calc::{self, Calc, Shape};
use crate::color;
use crate::grammar::{Kind, Node, Range, type_node};
use crate::property::Property;
use crate::shorthand;
use crate::token::{Token, Tokenizer};
use crate::value::{Address, Measure, Raw, Unit, Value};
use crate::word::Word;
use dom::Atom;
use std::rc::Rc;

/// What values are read with.
#[derive(Clone, Copy, Debug, Default)]
pub struct Context<'a> {
    /// What addresses are relative to.
    pub base: &'a str,
    /// Whether the mistakes of old pages are allowed.
    pub is_quirky: bool,
}

/// A token with where it starts.
pub struct Piece<'a> {
    /// The token.
    pub token: Token<'a>,
    /// Its offset.
    pub start: usize,
    /// The keyword a name or function is.
    pub word: Option<Word>,
}

/// Splits text into tokens.
pub fn split(text: &str) -> Vec<Piece<'_>> {
    let mut tokenizer = Tokenizer::new(text);
    let mut pieces = Vec::new();
    loop {
        let start = tokenizer.position();
        let Some(token) = tokenizer.next() else {
            return pieces;
        };
        let word = match &token {
            Token::Ident(name) | Token::Function(name) => Word::find(name),
            _ => None,
        };
        pieces.push(Piece { token, start, word });
    }
}

/// Tokens that are being read.
#[derive(Clone, Copy)]
pub struct Input<'t, 'a> {
    /// The tokens.
    pieces: &'t [Piece<'a>],
    /// The number of the next one.
    at: usize,
    /// The text.
    text: &'a str,
    /// The offset where the tokens end.
    end: usize,
}

/// Returns the number a word stands for in calculations.
pub fn numeric_word(word: Word) -> Option<f64> {
    Some(match word {
        Word::E => std::f64::consts::E,
        Word::PI => std::f64::consts::PI,
        Word::INFINITY => f64::INFINITY,
        Word::NEGATIVE_INFINITY => f64::NEG_INFINITY,
        Word::NAN => f64::NAN,
        _ => return None,
    })
}

impl<'t, 'a> Input<'t, 'a> {
    /// Starts at the first token.
    pub fn new(text: &'a str, pieces: &'t [Piece<'a>]) -> Self {
        Input {
            pieces,
            at: 0,
            text,
            end: text.len(),
        }
    }

    /// Starts at one of several tokens and ends before another one.
    pub fn part(text: &'a str, pieces: &'t [Piece<'a>], from: usize, to: usize) -> Self {
        Input {
            pieces: &pieces[from..to],
            at: 0,
            text,
            end: pieces.get(to).map_or(text.len(), |piece| piece.start),
        }
    }

    /// Reads a text.
    pub fn with<R>(text: &str, read: impl FnOnce(&mut Input) -> R) -> Option<R> {
        let pieces = split(text);
        let mut input = Input::new(text, &pieces);
        let result = read(&mut input);
        input.skip_space();
        input.is_done().then_some(result)
    }

    /// Takes the next token.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&'t Token<'a>> {
        let piece = self.pieces.get(self.at)?;
        self.at += 1;
        Some(&piece.token)
    }

    /// Returns the next token.
    pub fn peek(&self) -> Option<&'t Token<'a>> {
        self.pieces.get(self.at).map(|piece| &piece.token)
    }

    /// Returns the keyword the next token is, for names and functions.
    pub fn peek_word(&self) -> Option<Word> {
        self.pieces.get(self.at)?.word
    }

    /// Skips spaces and reports whether there were any.
    pub fn skip_space(&mut self) -> bool {
        let start = self.at;
        while self.peek() == Some(&Token::Whitespace) {
            self.at += 1;
        }
        self.at > start
    }

    /// Reports whether everything was read.
    pub fn is_done(&self) -> bool {
        self.at >= self.pieces.len()
    }

    /// Takes a token if it is next.
    pub fn eat(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        self.at += usize::from(found);
        found
    }

    /// Takes a keyword if it is next.
    pub fn eat_word(&mut self, word: Word) -> bool {
        let found = self.peek_word() == Some(word) && matches!(self.peek(), Some(Token::Ident(_)));
        self.at += usize::from(found);
        found
    }

    /// Takes a name that is a keyword.
    pub fn word(&mut self) -> Option<Word> {
        if !matches!(self.peek(), Some(Token::Ident(_))) {
            return None;
        }
        let word = self.peek_word()?;
        self.at += 1;
        Some(word)
    }

    /// Returns where it is, to come back.
    pub fn mark(&self) -> usize {
        self.at
    }

    /// Goes back to a mark.
    pub fn back(&mut self, mark: usize) {
        self.at = mark;
    }

    /// Returns the offset of the next token.
    pub fn offset(&self) -> usize {
        self.pieces
            .get(self.at)
            .map_or(self.end, |piece| piece.start)
    }

    /// Returns the source from an offset to the next token.
    pub fn source(&self, start: usize) -> &'a str {
        &self.text[start..self.offset()]
    }

    /// Returns the source between two offsets.
    pub fn between(&self, start: usize, end: usize) -> &'a str {
        &self.text[start..end]
    }

    /// Skips the rest of a block, after its opening token, and returns the
    /// offset of its closing one.
    pub fn skip_group(&mut self) -> usize {
        self.skip_block();
        match self.pieces.get(self.at.wrapping_sub(1)) {
            Some(piece) if piece.token == Token::ParenClose => piece.start,
            _ => self.end,
        }
    }

    /// Skips the rest of a block, after its opening token.
    pub fn skip_block(&mut self) {
        let mut depth = 1;
        while let Some(token) = self.next() {
            match token {
                Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => {
                    depth += 1;
                }
                Token::ParenClose | Token::SquareClose | Token::CurlyClose => {
                    depth -= 1;
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
        }
    }
}

/// Reads values by their definitions.
pub struct Reader<'t, 'a> {
    /// The tokens.
    pub input: Input<'t, 'a>,
    /// The property values are read for.
    pub property: Property,
    /// What they are read with.
    pub context: Context<'a>,
}

/// Reports whether a definition can match nothing.
fn can_be_empty(node: &Node) -> bool {
    match node {
        Node::Times(_, 0, ..) => true,
        Node::Times(inner, ..) => can_be_empty(inner),
        Node::Type(number) => can_be_empty(type_node(*number)),
        Node::Property(property) => can_be_empty(property.grammar()),
        Node::All(parts) | Node::AnyOrder(parts) => parts.iter().all(can_be_empty),
        Node::Some(parts) | Node::One(parts) => parts.iter().any(can_be_empty),
        _ => false,
    }
}

/// Returns an address that was written, together with the whole one.
pub fn address(text: &str, base: &str) -> Value {
    let full = if text.starts_with('#') || text.is_empty() {
        text.to_owned()
    } else {
        let base = url::Url::parse(base, None);
        url::Url::parse(text, base.as_ref()).map_or_else(|| text.to_owned(), |url| url.to_string())
    };
    Value::Url(Rc::new(Address {
        text: text.to_owned(),
        full,
    }))
}

/// Properties that take lengths without units in old pages.
fn takes_bare_lengths(property: Property) -> bool {
    const NAMES: [Property; 25] = [
        Property::BACKGROUND_POSITION,
        Property::BORDER_SPACING,
        Property::BORDER_TOP_WIDTH,
        Property::BORDER_RIGHT_WIDTH,
        Property::BORDER_BOTTOM_WIDTH,
        Property::BORDER_LEFT_WIDTH,
        Property::BOTTOM,
        Property::CLIP,
        Property::FONT_SIZE,
        Property::HEIGHT,
        Property::LEFT,
        Property::LETTER_SPACING,
        Property::MARGIN_TOP,
        Property::MARGIN_RIGHT,
        Property::MARGIN_BOTTOM,
        Property::MARGIN_LEFT,
        Property::PADDING_TOP,
        Property::PADDING_RIGHT,
        Property::PADDING_BOTTOM,
        Property::PADDING_LEFT,
        Property::RIGHT,
        Property::TEXT_INDENT,
        Property::TOP,
        Property::VERTICAL_ALIGN,
        Property::WIDTH,
    ];
    NAMES.contains(&property)
        || [
            Property::MIN_WIDTH,
            Property::MAX_WIDTH,
            Property::MIN_HEIGHT,
            Property::MAX_HEIGHT,
            Property::WORD_SPACING,
            Property::BACKGROUND_POSITION_X,
            Property::BACKGROUND_POSITION_Y,
        ]
        .contains(&property)
}

/// Properties that take colours without `#` in old pages.
fn takes_bare_colors(property: Property) -> bool {
    [
        Property::BACKGROUND_COLOR,
        Property::BORDER_TOP_COLOR,
        Property::BORDER_RIGHT_COLOR,
        Property::BORDER_BOTTOM_COLOR,
        Property::BORDER_LEFT_COLOR,
        Property::COLOR,
    ]
    .contains(&property)
}

impl Reader<'_, '_> {
    /// Reads what matches a definition and adds it to `out`. Nothing is taken
    /// or added if it does not match.
    pub fn node(&mut self, node: &Node, out: &mut Vec<Value>) -> bool {
        let (start, length) = (self.input.mark(), out.len());
        let found = self.node_inner(node, out);
        if !found {
            self.input.back(start);
            out.truncate(length);
        }
        found
    }

    /// Does what [`Reader::node`] is for.
    fn node_inner(&mut self, node: &Node, out: &mut Vec<Value>) -> bool {
        match node {
            Node::Word(word) => {
                self.input.skip_space();
                let found = self.input.eat_word(*word);
                if found {
                    out.push(Value::Word(*word));
                }
                found
            }
            Node::Mark(mark) => {
                self.input.skip_space();
                let token = match mark {
                    ',' => Token::Comma,
                    '[' => Token::SquareOpen,
                    ']' => Token::SquareClose,
                    other => Token::Delim(*other),
                };
                let found = self.input.eat(&token);
                if found {
                    out.push(Value::Mark(*mark));
                }
                found
            }
            Node::Value(kind, range) => self.kind(*kind, *range, out),
            Node::Type(number) => self.node_inner(type_node(*number), out),
            Node::Property(property) => self.node_inner(property.grammar(), out),
            Node::Function(word, inner) => {
                self.input.skip_space();
                let is_next = self.input.peek_word() == Some(*word)
                    && matches!(self.input.peek(), Some(Token::Function(_)));
                if !is_next {
                    return false;
                }
                self.input.next();
                let mut items = Vec::new();
                if !self.node(inner, &mut items) {
                    return false;
                }
                self.input.skip_space();
                if !self.input.is_done() && !self.input.eat(&Token::ParenClose) {
                    return false;
                }
                out.push(Value::function(*word, items));
                true
            }
            Node::All(parts) => self.all(parts, out),
            Node::AnyOrder(parts) => self.any_order(parts, true, out),
            Node::Some(parts) => self.any_order(parts, false, out),
            Node::One(parts) => self.one(parts, out),
            Node::Times(inner, least, most, has_commas) => {
                let mut count = 0;
                while count < *most {
                    let (start, length) = (self.input.mark(), out.len());
                    if count > 0 && *has_commas {
                        self.input.skip_space();
                        if !self.input.eat(&Token::Comma) {
                            break;
                        }
                        out.push(Value::Mark(','));
                    }
                    let before = self.input.mark();
                    if !self.node(inner, out) || self.input.mark() == before {
                        self.input.back(start);
                        out.truncate(length);
                        break;
                    }
                    count += 1;
                }
                count >= *least
            }
            Node::Filled(inner) => {
                let length = out.len();
                self.node(inner, out) && out.len() > length
            }
        }
    }

    /// Reads parts that follow one another. A comma goes with what is next to
    /// it.
    fn all(&mut self, parts: &[Node], out: &mut Vec<Value>) -> bool {
        let first = out.len();
        let mut wants_more = None;
        for (at, part) in parts.iter().enumerate() {
            if *part == Node::Mark(',') {
                if out.len() == first {
                    continue;
                }
                self.input.skip_space();
                if !self.input.eat(&Token::Comma) {
                    return parts[at + 1..].iter().all(can_be_empty);
                }
                out.push(Value::Mark(','));
                wants_more = Some(out.len());
                continue;
            }
            if !self.node(part, out) {
                return false;
            }
        }
        wants_more != Some(out.len())
    }

    /// Reads parts in any order: all of them, or at least one.
    fn any_order(&mut self, parts: &[Node], needs_all: bool, out: &mut Vec<Value>) -> bool {
        let mut found: Vec<Option<Vec<Value>>> = parts.iter().map(|_| None).collect();
        let mut count = 0;
        loop {
            let mut has_progress = false;
            for (part, place) in parts.iter().zip(&mut found) {
                if place.is_some() {
                    continue;
                }
                let before = self.input.mark();
                let mut values = Vec::new();
                if self.node(part, &mut values) && self.input.mark() > before && !values.is_empty()
                {
                    *place = Some(values);
                    has_progress = true;
                    count += 1;
                    break;
                }
                self.input.back(before);
            }
            if !has_progress {
                break;
            }
        }
        let is_complete = if needs_all {
            let mut all = parts.iter().zip(&found);
            all.all(|(part, place)| place.is_some() || can_be_empty(part))
        } else {
            count > 0
        };
        if is_complete {
            out.extend(found.into_iter().flatten().flatten());
        }
        is_complete
    }

    /// Reads the alternative that takes the most.
    fn one(&mut self, parts: &[Node], out: &mut Vec<Value>) -> bool {
        self.input.skip_space();
        let start = self.input.mark();
        let next = self.input.peek_word();
        let mut best: Option<(usize, Vec<Value>)> = None;
        for part in parts {
            if let Node::Word(word) | Node::Function(word, _) = part
                && next != Some(*word)
            {
                continue;
            }
            let mut values = Vec::new();
            if self.node(part, &mut values) {
                let end = self.input.mark();
                let is_better = match &best {
                    None => true,
                    Some((far, known)) => {
                        let is_name = matches!(known.first(), Some(Value::Name(_)));
                        let is_word = matches!(values.first(), Some(Value::Word(_)));
                        end > *far || end == *far && is_name && is_word
                    }
                };
                if is_better {
                    best = Some((end, values));
                }
            }
            self.input.back(start);
        }
        let Some((end, values)) = best else {
            return false;
        };
        self.input.back(end);
        out.extend(values);
        true
    }

    /// Reads a value that is read by hand.
    fn kind(&mut self, kind: Kind, range: Range, out: &mut Vec<Value>) -> bool {
        self.input.skip_space();
        let value = match kind {
            Kind::Length
            | Kind::Percentage
            | Kind::LengthPercentage
            | Kind::Number
            | Kind::Integer
            | Kind::Angle
            | Kind::Time
            | Kind::Resolution
            | Kind::Flex
            | Kind::Frequency
            | Kind::Zero => self.numeric(kind, range),
            Kind::Text => match self.input.next() {
                Some(Token::String(text)) => Some(Value::text(text.as_ref())),
                _ => None,
            },
            Kind::Url => self.url(),
            Kind::CustomIdent => match self.input.next() {
                Some(Token::Ident(name)) => self.custom_name(name),
                _ => None,
            },
            Kind::DashedIdent => match self.input.next() {
                Some(Token::Ident(name)) if name.starts_with("--") => {
                    Some(Value::Name(Atom::new(name)))
                }
                _ => None,
            },
            Kind::Ident => match self.input.next() {
                Some(Token::Ident(name)) => Some(Value::Name(Atom::new(name))),
                _ => None,
            },
            Kind::Color => self.color(),
            Kind::Position => return self.position(false, out),
            Kind::BackgroundPosition => return self.position(true, out),
            Kind::Ratio => return self.ratio(out),
            Kind::Easing => self.easing(),
            Kind::TransformOrigin => return self.origin(out),
            Kind::Anything => {
                let start = self.input.offset();
                let mut depth = 0;
                while let Some(token) = self.input.peek() {
                    match token {
                        Token::Function(_) | Token::ParenOpen => depth += 1,
                        Token::ParenClose if depth == 0 => break,
                        Token::ParenClose => depth -= 1,
                        _ => {}
                    }
                    self.input.next();
                }
                let text = self.input.source(start).trim().to_owned();
                (!text.is_empty()).then(|| {
                    Value::Raw(Rc::new(Raw {
                        text,
                        base: String::new(),
                    }))
                })
            }
        };
        let is_found = value.is_some();
        out.extend(value);
        is_found
    }

    /// Returns a name of the page, unless it is a keyword that cannot be one.
    fn custom_name(&self, name: &str) -> Option<Value> {
        let word = Word::find(name);
        if let Some(word) = word {
            let is_line = matches!(
                self.property,
                Property::GRID_ROW_START
                    | Property::GRID_ROW_END
                    | Property::GRID_COLUMN_START
                    | Property::GRID_COLUMN_END
                    | Property::GRID_TEMPLATE_ROWS
                    | Property::GRID_TEMPLATE_COLUMNS
            );
            let is_reserved = match word {
                Word::SPAN => is_line,
                Word::AUTO => {
                    is_line
                        || matches!(
                            self.property,
                            Property::PAGE | Property::WILL_CHANGE | Property::VIEW_TRANSITION_NAME
                        )
                }
                Word::NONE => !is_line && self.property != Property::FONT_FAMILY,
                Word::DEFAULT => true,
                Word::NORMAL | Word::ONLY => self.property == Property::COLOR_SCHEME,
                Word::ALL => self.property == Property::WILL_CHANGE,
                _ => word.is_global(),
            };
            if is_reserved {
                return None;
            }
        }
        if self.property == Property::WILL_CHANGE && name.eq_ignore_ascii_case("will-change") {
            return None;
        }
        Some(Value::Name(Atom::new(name)))
    }

    /// Reads an address.
    fn url(&mut self) -> Option<Value> {
        match self.input.next()? {
            Token::Url(text) => Some(address(text, self.context.base)),
            Token::Function(name)
                if name.eq_ignore_ascii_case("url") || name.eq_ignore_ascii_case("src") =>
            {
                self.input.skip_space();
                let Some(Token::String(text)) = self.input.next() else {
                    return None;
                };
                self.input.skip_space();
                let is_closed = self.input.is_done() || self.input.eat(&Token::ParenClose);
                is_closed.then(|| address(text, self.context.base))
            }
            _ => None,
        }
    }

    /// Reads a colour.
    pub fn color(&mut self) -> Option<Value> {
        let start = self.input.mark();
        let found = color::read(&mut self.input);
        if found.is_some() || !self.context.is_quirky || !takes_bare_colors(self.property) {
            return found;
        }
        self.input.back(start);
        let text = match self.input.next()? {
            Token::Ident(name) => name.to_string(),
            Token::Number(number, true) if *number >= 0.0 => format!("{number:06}"),
            Token::Dimension(number, true, unit) if *number >= 0.0 => {
                format!("{:0>6}", format!("{number}{unit}"))
            }
            _ => return None,
        };
        if text.len() != 3 && text.len() != 6 {
            return None;
        }
        color::read_hex(&text).map(Value::Rgba)
    }

    /// Reads a number, percentage or number with a unit.
    pub fn numeric(&mut self, kind: Kind, range: Range) -> Option<Value> {
        let measure = match kind {
            Kind::Length | Kind::LengthPercentage => Some(Measure::Length),
            Kind::Angle => Some(Measure::Angle),
            Kind::Time => Some(Measure::Time),
            Kind::Resolution => Some(Measure::Resolution),
            Kind::Flex => Some(Measure::Flex),
            Kind::Frequency => Some(Measure::Frequency),
            _ => None,
        };
        match self.input.next()? {
            Token::Number(number, is_whole) => {
                let number = *number;
                match kind {
                    Kind::Number => range.has(number).then_some(Value::Number(number)),
                    Kind::Integer => {
                        (*is_whole && range.has(number)).then_some(Value::Number(number))
                    }
                    Kind::Length | Kind::LengthPercentage => {
                        let is_bare = self.context.is_quirky && takes_bare_lengths(self.property);
                        let is_fine = number == 0.0 || is_bare && range.has(number);
                        is_fine.then_some(Value::Size(number, Unit::Px))
                    }
                    Kind::Zero => (number == 0.0).then_some(Value::Size(0.0, Unit::Deg)),
                    _ => None,
                }
            }
            Token::Percentage(number) => {
                let is_fine = matches!(kind, Kind::Percentage | Kind::LengthPercentage);
                (is_fine && range.has(*number)).then_some(Value::Percent(*number))
            }
            Token::Dimension(number, _, unit) => {
                let unit = Unit::find(unit)?;
                if Some(unit.measure()) != measure {
                    return None;
                }
                let factor = if unit.factor() == 0.0 {
                    1.0
                } else {
                    unit.factor()
                };
                range
                    .has(number * factor)
                    .then_some(Value::Size(*number, unit))
            }
            Token::Function(name) => {
                let name = Word::find(name).filter(|name| calc::is_math(*name))?;
                let mixes = kind == Kind::LengthPercentage;
                let (calc, shape) = calc::read(&mut self.input, name, mixes, &[])?;
                let is_fine = is_of_kind(shape, kind, measure);
                is_fine.then(|| Value::Calc(Rc::new(calc)))
            }
            _ => None,
        }
    }

    /// Reads a ratio.
    fn ratio(&mut self, out: &mut Vec<Value>) -> bool {
        let range = Range(0.0, f64::INFINITY);
        let Some(first) = self.numeric(Kind::Number, range) else {
            return false;
        };
        let mark = self.input.mark();
        self.input.skip_space();
        let second = if self.input.eat(&Token::Delim('/')) {
            self.input.skip_space();
            match self.numeric(Kind::Number, range) {
                Some(second) => second,
                None => return false,
            }
        } else {
            self.input.back(mark);
            Value::Number(1.0)
        };
        out.extend([first, Value::Mark('/'), second]);
        true
    }

    /// Reads how something changes over time.
    fn easing(&mut self) -> Option<Value> {
        let word = self.input.peek_word()?;
        let is_function = matches!(self.input.next()?, Token::Function(_));
        if !is_function {
            let is_known = matches!(
                word,
                Word::LINEAR
                    | Word::EASE
                    | Word::EASE_IN
                    | Word::EASE_OUT
                    | Word::EASE_IN_OUT
                    | Word::STEP_START
                    | Word::STEP_END
            );
            return is_known.then_some(match word {
                Word::STEP_START => Value::function(
                    Word::STEPS,
                    vec![Value::Number(1.0), Value::Mark(','), Word::START.into()],
                ),
                Word::STEP_END => Value::function(Word::STEPS, vec![Value::Number(1.0)]),
                word => word.into(),
            });
        }
        let mut items = Vec::new();
        match word {
            Word::CUBIC_BEZIER => {
                for at in 0..4 {
                    if at > 0 {
                        self.comma(&mut items)?;
                    }
                    let is_time = at % 2 == 0;
                    let range = if is_time { Range(0.0, 1.0) } else { Range::ALL };
                    self.input.skip_space();
                    items.push(self.numeric(Kind::Number, range)?);
                }
            }
            Word::STEPS => {
                self.input.skip_space();
                items.push(self.numeric(Kind::Integer, Range(1.0, f64::INFINITY))?);
                if self.comma(&mut items).is_some() {
                    self.input.skip_space();
                    let way = self.input.word()?;
                    let is_known = matches!(
                        way,
                        Word::START
                            | Word::END
                            | Word::JUMP_START
                            | Word::JUMP_END
                            | Word::JUMP_NONE
                            | Word::JUMP_BOTH
                    );
                    let is_one = items[0].number().is_some_and(|number| number < 2.0);
                    if !is_known || way == Word::JUMP_NONE && is_one {
                        return None;
                    }
                    if matches!(way, Word::END | Word::JUMP_END) {
                        items.pop();
                    } else {
                        items.push(way.into());
                    }
                }
            }
            Word::LINEAR => loop {
                self.input.skip_space();
                let mut number = None;
                let mut places = Vec::new();
                let mut is_split = false;
                loop {
                    self.input.skip_space();
                    let mark = self.input.mark();
                    if number.is_none()
                        && let Some(found) = self.numeric(Kind::Number, Range::ALL)
                    {
                        number = Some(found);
                        is_split = !places.is_empty();
                        continue;
                    }
                    self.input.back(mark);
                    match self.numeric(Kind::Percentage, Range::ALL) {
                        Some(found) if places.len() < 2 && !is_split => places.push(found),
                        _ => {
                            self.input.back(mark);
                            break;
                        }
                    }
                }
                items.push(number?);
                items.extend(places);
                if self.comma(&mut items).is_none() {
                    if !items.contains(&Value::Mark(',')) {
                        return None;
                    }
                    break;
                }
            },
            _ => return None,
        }
        self.input.skip_space();
        let is_closed = self.input.is_done() || self.input.eat(&Token::ParenClose);
        is_closed.then(|| Value::function(word, items))
    }

    /// Takes a comma and adds it.
    fn comma(&mut self, items: &mut Vec<Value>) -> Option<()> {
        self.input.skip_space();
        self.input
            .eat(&Token::Comma)
            .then(|| items.push(Value::Mark(',')))
    }

    /// Reads one part of a position: a side or a length.
    fn position_part(&mut self) -> Option<Value> {
        let mark = self.input.mark();
        self.input.skip_space();
        let start = self.input.mark();
        if let Some(word) = self.input.word() {
            let is_side = matches!(
                word,
                Word::LEFT
                    | Word::RIGHT
                    | Word::TOP
                    | Word::BOTTOM
                    | Word::CENTER
                    | Word::X_START
                    | Word::X_END
                    | Word::Y_START
                    | Word::Y_END
            );
            if is_side {
                return Some(word.into());
            }
        } else {
            self.input.back(start);
            let found = self.numeric(Kind::LengthPercentage, Range::ALL);
            if found.is_some() {
                return found;
            }
        }
        self.input.back(mark);
        None
    }

    /// Reads a position and adds the horizontal and then the vertical part.
    /// Three parts are only allowed for backgrounds.
    fn position(&mut self, is_background: bool, out: &mut Vec<Value>) -> bool {
        let start = self.input.mark();
        let mut marks = Vec::with_capacity(4);
        let mut parts = Vec::with_capacity(4);
        while parts.len() < 4 {
            let Some(part) = self.position_part() else {
                break;
            };
            parts.push(part);
            marks.push(self.input.mark());
        }
        while !parts.is_empty() {
            if let Some((across, down)) = place(&parts, is_background) {
                out.extend(across);
                out.extend(down);
                return true;
            }
            parts.pop();
            marks.pop();
            self.input.back(marks.last().copied().unwrap_or(start));
        }
        false
    }

    /// Reads the origin of a transform.
    fn origin(&mut self, out: &mut Vec<Value>) -> bool {
        let mut parts = Vec::with_capacity(2);
        while parts.len() < 2 {
            let Some(part) = self.position_part() else {
                break;
            };
            parts.push(part);
        }
        let Some((across, down)) = place(&parts, false) else {
            return false;
        };
        out.extend(across);
        out.extend(down);
        if parts.len() == 2 {
            let mark = self.input.mark();
            self.input.skip_space();
            match self.numeric(Kind::Length, Range::ALL) {
                Some(depth) => out.push(depth),
                None => self.input.back(mark),
            }
        }
        true
    }

    /// Reads a value of the property it is for, up to where it ends.
    pub fn longhand(&mut self, property: Property) -> Option<Value> {
        let before = std::mem::replace(&mut self.property, property);
        let mut items = Vec::new();
        let found = self.node(property.grammar(), &mut items);
        self.property = before;
        let is_broken = match property {
            Property::GRID_TEMPLATE_AREAS => {
                matches!(items.first(), Some(Value::Text(_))) && !crate::areas::is_valid(&items)
            }
            Property::ANIMATION_NAME => {
                let is_empty = |item: &Value| matches!(item, Value::Text(text) if text.is_empty());
                items.iter().any(is_empty)
            }
            _ => false,
        };
        (found && !items.is_empty() && !is_broken).then(|| tidy(property, items))
    }
}

/// Sorts the parts of a position into horizontal and vertical ones.
fn place(parts: &[Value], is_background: bool) -> Option<(Vec<Value>, Vec<Value>)> {
    let is_across = |value: &Value| {
        matches!(
            value.word(),
            Some(Word::LEFT | Word::RIGHT | Word::X_START | Word::X_END)
        )
    };
    let is_down = |value: &Value| {
        matches!(
            value.word(),
            Some(Word::TOP | Word::BOTTOM | Word::Y_START | Word::Y_END)
        )
    };
    let is_center = |value: &Value| value.is(Word::CENTER);
    let is_size = |value: &Value| value.word().is_none();
    let center = || vec![Value::Word(Word::CENTER)];
    match parts {
        [one] if is_down(one) => Some((center(), vec![one.clone()])),
        [one] => Some((vec![one.clone()], center())),
        [one, other] => {
            if is_down(one) && (is_across(other) || is_center(other))
                || is_center(one) && is_across(other)
            {
                return Some((vec![other.clone()], vec![one.clone()]));
            }
            if is_down(one) || is_across(other) {
                return None;
            }
            Some((vec![one.clone()], vec![other.clone()]))
        }
        [one, two, three] if is_background => {
            let (first, second) = if is_size(two) && !is_size(one) && !is_center(one) {
                (vec![one.clone(), two.clone()], vec![three.clone()])
            } else if is_size(three) && !is_size(one) && !is_size(two) && !is_center(two) {
                (vec![one.clone()], vec![two.clone(), three.clone()])
            } else {
                return None;
            };
            sort_sides(first, second)
        }
        [one, two, three, four] => {
            let is_fine = is_size(two) && is_size(four);
            let has_sides = [one, three]
                .iter()
                .all(|side| is_across(side) || is_down(side));
            if !is_fine || !has_sides {
                return None;
            }
            sort_sides(
                vec![one.clone(), two.clone()],
                vec![three.clone(), four.clone()],
            )
        }
        _ => None,
    }
}

/// Puts the horizontal part of a position first.
fn sort_sides(first: Vec<Value>, second: Vec<Value>) -> Option<(Vec<Value>, Vec<Value>)> {
    let across = |part: &[Value]| {
        matches!(
            part[0].word(),
            Some(Word::LEFT | Word::RIGHT | Word::X_START | Word::X_END)
        )
    };
    let down = |part: &[Value]| {
        matches!(
            part[0].word(),
            Some(Word::TOP | Word::BOTTOM | Word::Y_START | Word::Y_END)
        )
    };
    let center = |part: &[Value]| part[0].is(Word::CENTER);
    if (across(&first) || center(&first)) && (down(&second) || center(&second)) {
        return Some((first, second));
    }
    if (down(&first) || center(&first)) && (across(&second) || center(&second)) {
        return Some((second, first));
    }
    None
}

/// Reports whether what a calculation results in can be a value of a kind.
fn is_of_kind(shape: Shape, kind: Kind, measure: Option<Measure>) -> bool {
    match kind {
        Kind::Number | Kind::Integer => shape.is_number(),
        Kind::Percentage => shape.is_percent(),
        Kind::LengthPercentage => shape.is(Measure::Length) || shape.is_percent(),
        _ => measure.is_some_and(|measure| shape.is(measure)),
    }
}

/// Drops values at the end that repeat others, for the four sides of a box.
pub fn shorten_sides(items: &mut Vec<Value>) {
    if items.len() == 4 && items[3] == items[1] {
        items.pop();
    }
    if items.len() == 3 && items[2] == items[0] {
        items.pop();
    }
    if items.len() == 2 && items[1] == items[0] {
        items.pop();
    }
}

/// Brings the names of fonts into one form: a text if they need quotes, and
/// otherwise a name.
fn tidy_family(items: &[Value]) -> Vec<Value> {
    let layers = items.split(|item| *item == Value::Mark(','));
    let layers = layers.map(|layer| {
        let text = match layer {
            [Value::Text(text)] => {
                let mut tokenizer = Tokenizer::new(text);
                let is_name = matches!(tokenizer.next(), Some(Token::Ident(name)) if name == text.as_str())
                    && tokenizer.next().is_none();
                if is_name && Word::find(text).is_none() {
                    return vec![Value::Name(Atom::new(text))];
                }
                return layer.to_vec();
            }
            [_] => return layer.to_vec(),
            several => several.iter().map(|item| match item {
                Value::Name(name) => name.as_str(),
                other => other.word().map_or("", Word::name),
            }),
        };
        vec![Value::text(text.collect::<Vec<_>>().join(" "))]
    });
    join_layers(layers.collect())
}

/// Brings a value into the shortest form.
fn tidy(property: Property, mut items: Vec<Value>) -> Value {
    match property {
        Property::OPACITY
        | Property::FILL_OPACITY
        | Property::STROKE_OPACITY
        | Property::STOP_OPACITY
        | Property::FLOOD_OPACITY
        | Property::SHAPE_IMAGE_THRESHOLD => {
            if let [Value::Percent(share)] = items[..] {
                items[0] = Value::Number(share / 100.0);
            }
        }
        Property::FONT_FAMILY => items = tidy_family(&items),
        Property::ANIMATION_NAME => {
            for item in &mut items {
                if let Value::Text(text) = item {
                    let is_kept = Word::find(text).is_some_and(|word| {
                        word.is_global() || matches!(word, Word::NONE | Word::DEFAULT)
                    });
                    if !is_kept {
                        *item = Value::Name(Atom::new(text));
                    }
                }
            }
        }
        Property::ANIMATION_RANGE_START | Property::ANIMATION_RANGE_END => {
            let usual = match property {
                Property::ANIMATION_RANGE_START => 0.0,
                _ => 100.0,
            };
            let mut is_named = false;
            items.retain(|item| {
                let is_usual = is_named && *item == Value::Percent(usual);
                is_named = item.word().is_some();
                !is_usual
            });
        }
        Property::DISPLAY => tidy_display(&mut items),
        Property::BORDER_TOP_LEFT_RADIUS
        | Property::BORDER_TOP_RIGHT_RADIUS
        | Property::BORDER_BOTTOM_LEFT_RADIUS
        | Property::BORDER_BOTTOM_RIGHT_RADIUS
        | Property::BORDER_START_START_RADIUS
        | Property::BORDER_START_END_RADIUS
        | Property::BORDER_END_START_RADIUS
        | Property::BORDER_END_END_RADIUS => {
            items.retain(|item| *item != Value::Mark('/'));
            shorten_sides(&mut items);
        }
        Property::BORDER_SPACING
        | Property::BORDER_IMAGE_OUTSET
        | Property::BORDER_IMAGE_REPEAT
        | Property::BORDER_IMAGE_WIDTH
        | Property::MASK_BORDER_OUTSET
        | Property::MASK_BORDER_REPEAT
        | Property::MASK_BORDER_WIDTH
        | Property::SCROLL_SNAP_ALIGN => shorten_sides(&mut items),
        Property::BORDER_IMAGE_SLICE | Property::MASK_BORDER_SLICE => {
            let fill = items.last().filter(|item| item.is(Word::FILL)).cloned();
            if fill.is_some() {
                items.pop();
            }
            shorten_sides(&mut items);
            items.extend(fill);
        }
        Property::BACKGROUND_REPEAT | Property::MASK_REPEAT => {
            let layers = items.split(|item| *item == Value::Mark(','));
            let layers: Vec<_> = layers.map(tidy_repeat).collect();
            items = join_layers(layers);
        }
        Property::BACKGROUND_SIZE | Property::MASK_SIZE => {
            let layers = items.split(|item| *item == Value::Mark(','));
            let layers = layers.map(|layer| match layer {
                [first, second] if second.is(Word::AUTO) => vec![first.clone()],
                other => other.to_vec(),
            });
            items = join_layers(layers.collect());
        }
        Property::TEXT_EMPHASIS_STYLE if items.len() == 2 => {
            items.retain(|item| !item.is(Word::FILLED));
        }
        Property::TEXT_EMPHASIS_POSITION => items.retain(|item| !item.is(Word::RIGHT)),
        Property::GRID_AUTO_FLOW if items.len() == 2 => items.retain(|item| !item.is(Word::ROW)),
        Property::SCROLL_SNAP_TYPE if items.len() == 2 => {
            items.retain(|item| !item.is(Word::PROXIMITY));
        }
        Property::ALIGN_CONTENT
        | Property::ALIGN_ITEMS
        | Property::ALIGN_SELF
        | Property::JUSTIFY_ITEMS
        | Property::JUSTIFY_SELF => items.retain(|item| !item.is(Word::FIRST)),
        Property::TRANSLATE => {
            let is_none = |item: &Value| *item == Value::ZERO;
            if items.len() == 3 && is_none(&items[2]) {
                items.pop();
            }
            if items.len() == 2 && is_none(&items[1]) {
                items.pop();
            }
        }
        Property::SCALE => {
            for item in &mut items {
                if let Value::Percent(number) = item {
                    *item = Value::Number(*number / 100.0);
                }
            }
            if items.len() == 3 && items[2] == Value::Number(1.0) {
                items.pop();
            }
            if items.len() == 2 && items[1] == items[0] {
                items.pop();
            }
        }
        Property::ROTATE if items.len() > 1 => tidy_rotate(&mut items),
        Property::SHAPE_OUTSIDE | Property::CLIP_PATH if items.len() == 2 => {
            let default = if property == Property::CLIP_PATH {
                Word::BORDER_BOX
            } else {
                Word::MARGIN_BOX
            };
            items.retain(|item| !item.is(default));
        }
        Property::OFFSET_PATH if items.len() == 2 => {
            items.retain(|item| !item.is(Word::BORDER_BOX));
        }
        Property::CONTAIN => {
            let has = |word: Word| items.iter().any(|item| item.is(word));
            let is_content = has(Word::LAYOUT) && has(Word::STYLE) && has(Word::PAINT);
            if items.len() == 4 && is_content && has(Word::SIZE) {
                items = vec![Word::STRICT.into()];
            } else if items.len() == 3 && is_content {
                items = vec![Word::CONTENT.into()];
            }
        }
        Property::OVERFLOW_X | Property::OVERFLOW_Y => {
            if items[0].is(Word::OVERLAY) {
                items[0] = Word::AUTO.into();
            }
        }
        Property::OVERFLOW_CLIP_MARGIN if items.len() == 2 => {
            if items[1] == Value::ZERO {
                items.pop();
            } else {
                items.retain(|item| !item.is(Word::PADDING_BOX));
            }
        }
        _ => {}
    }
    Value::list(items)
}

/// Puts layers together with commas between them.
pub fn join_layers(layers: Vec<Vec<Value>>) -> Vec<Value> {
    let mut items = Vec::new();
    for (at, layer) in layers.into_iter().enumerate() {
        if at > 0 {
            items.push(Value::Mark(','));
        }
        items.extend(layer);
    }
    items
}

/// Brings a way to repeat a picture into the shortest form.
fn tidy_repeat(layer: &[Value]) -> Vec<Value> {
    match layer {
        [first, second] if first == second => vec![first.clone()],
        [first, second] if first.is(Word::REPEAT) && second.is(Word::NO_REPEAT) => {
            vec![Word::REPEAT_X.into()]
        }
        [first, second] if first.is(Word::NO_REPEAT) && second.is(Word::REPEAT) => {
            vec![Word::REPEAT_Y.into()]
        }
        other => other.to_vec(),
    }
}

/// Brings a rotation around an axis into the shortest form.
fn tidy_rotate(items: &mut Vec<Value>) {
    if items.len() != 4 {
        if items[0].is(Word::Z) {
            items.remove(0);
        }
        return;
    }
    let axis = [items[0].number(), items[1].number(), items[2].number()];
    let zero = Some(0.0);
    let is_set = |part: Option<f64>| part.is_some_and(|part| part > 0.0);
    let word = match axis {
        [x, y, z] if is_set(x) && y == zero && z == zero => Some(Word::X),
        [x, y, z] if x == zero && is_set(y) && z == zero => Some(Word::Y),
        [x, y, z] if x == zero && y == zero && is_set(z) => None,
        _ => return,
    };
    items.drain(..3);
    if let Some(word) = word {
        items.insert(0, word.into());
    }
}

/// Brings `display` into the shortest form.
fn tidy_display(items: &mut Vec<Value>) {
    let has = |word: Word| items.iter().any(|item| item.is(word));
    if items.len() < 2 {
        let one = items[0].word();
        let other = match one {
            Some(Word::FLOW) => Word::BLOCK,
            Some(Word::WEBKIT_FLEX) => Word::FLEX,
            Some(Word::WEBKIT_INLINE_FLEX) => Word::INLINE_FLEX,
            _ => return,
        };
        items[0] = other.into();
        return;
    }
    let is_inline = has(Word::INLINE);
    if has(Word::LIST_ITEM) {
        items.retain(|item| !item.is(Word::BLOCK) && !item.is(Word::FLOW));
        return;
    }
    let short = if has(Word::FLOW) {
        items.retain(|item| !item.is(Word::FLOW));
        return;
    } else if has(Word::FLOW_ROOT) {
        if is_inline {
            Word::INLINE_BLOCK
        } else {
            Word::FLOW_ROOT
        }
    } else if has(Word::TABLE) {
        if is_inline {
            Word::INLINE_TABLE
        } else {
            Word::TABLE
        }
    } else if has(Word::FLEX) {
        if is_inline {
            Word::INLINE_FLEX
        } else {
            Word::FLEX
        }
    } else if has(Word::GRID) {
        if is_inline {
            Word::INLINE_GRID
        } else {
            Word::GRID
        }
    } else if has(Word::RUBY) {
        if is_inline { Word::RUBY } else { return }
    } else if has(Word::MATH) {
        if is_inline { Word::MATH } else { return }
    } else {
        return;
    };
    if !has(Word::RUN_IN) {
        *items = vec![short.into()];
    }
}

/// Reports whether a name is that of a function that counts siblings.
pub fn is_sibling_function(name: &str) -> bool {
    name.eq_ignore_ascii_case("sibling-index") || name.eq_ignore_ascii_case("sibling-count")
}

/// Reports whether a value whose only unknown parts are counts of siblings is
/// valid with any count.
fn is_valid_count(property: Property, text: &str, pieces: &[Piece], context: Context) -> bool {
    let is_only = pieces.iter().all(|piece| match &piece.token {
        Token::Function(name) => {
            is_sibling_function(name)
                || !["var", "env", "attr", "if"]
                    .iter()
                    .any(|known| name.eq_ignore_ascii_case(known))
        }
        _ => true,
    });
    if !is_only {
        return true;
    }
    let made = crate::substitute::substitute(text, &mut crate::substitute::Counts);
    made.is_some_and(|text| parse(property, &text, context, &mut Vec::new()))
}

/// Reports whether a value has parts that are only known for an element.
/// Returns nothing if those are not valid.
pub fn needs_element(pieces: &[Piece]) -> Option<bool> {
    let mut found = false;
    for (at, piece) in pieces.iter().enumerate() {
        let Token::Function(name) = &piece.token else {
            continue;
        };
        let is_var = name.eq_ignore_ascii_case("var");
        let is_sibling = is_sibling_function(name);
        let is_other = is_sibling
            || ["env", "attr", "if"]
                .iter()
                .any(|known| name.eq_ignore_ascii_case(known));
        if !is_var && !is_other {
            continue;
        }
        found = true;
        let mut rest = pieces[at + 1..]
            .iter()
            .filter(|piece| piece.token != Token::Whitespace);
        let first = rest.next().map(|piece| &piece.token);
        let is_fine = match first {
            None | Some(Token::ParenClose) => is_sibling,
            Some(_) if is_sibling => false,
            Some(Token::Ident(name)) => !is_var || name.starts_with("--") && name.len() > 2,
            _ => !is_var && name.eq_ignore_ascii_case("if"),
        };
        if !is_fine {
            return None;
        }
        if is_var
            && !matches!(
                rest.next().map(|piece| &piece.token),
                None | Some(Token::Comma | Token::ParenClose)
            )
        {
            return None;
        }
    }
    Some(found)
}

/// Reads a value of a property that is no shorthand.
pub fn parse_longhand(property: Property, text: &str) -> Option<Value> {
    let mut found = Vec::new();
    parse(property, text, Context::default(), &mut found);
    found.pop().map(|(_, value)| value)
}

/// Reads a value and adds what it sets to `out`. Reports whether it is
/// valid.
pub fn parse(
    property: Property,
    text: &str,
    context: Context,
    out: &mut Vec<(Property, Value)>,
) -> bool {
    let pieces = split(text);
    let mut input = Input::new(text, &pieces);
    input.skip_space();
    if let Some(word) = input.word().filter(|word| word.is_global()) {
        input.skip_space();
        if input.is_done() {
            if property == Property::ALL {
                out.extend(shorthand::everything().map(|each| (each, word.into())));
            } else {
                out.extend(property.longhands().iter().map(|each| (*each, word.into())));
            }
            return true;
        }
    }
    match needs_element(&pieces) {
        None => return false,
        Some(true) if !is_valid_count(property, text, &pieces, context) => return false,
        Some(true) => {
            let raw = Rc::new(Raw {
                text: text.trim().to_owned(),
                base: context.base.to_owned(),
            });
            if property == Property::ALL {
                out.extend(
                    shorthand::everything().map(|each| (each, Value::Part(property, raw.clone()))),
                );
            } else if property.is_shorthand() {
                let all = property.longhands().iter();
                out.extend(all.map(|each| (*each, Value::Part(property, raw.clone()))));
            } else {
                out.push((property, Value::Raw(raw)));
            }
            return true;
        }
        Some(false) => {}
    }
    let mut reader = Reader {
        input: Input::new(text, &pieces),
        property,
        context,
    };
    let start = out.len();
    let found = if property.is_shorthand() {
        shorthand::expand(property, &mut reader, out).is_some()
    } else {
        let value = reader.longhand(property);
        let found = value.is_some();
        out.extend(value.map(|value| (property, value)));
        found
    };
    reader.input.skip_space();
    if !found || !reader.input.is_done() {
        out.truncate(start);
        return false;
    }
    true
}

/// Returns the range that numbers of a kind must be in for a property.
pub fn range_of(node: &Node, value: &Value) -> Option<Range> {
    match node {
        Node::Value(kind, range) => {
            let fits = match value {
                Value::Number(_) => matches!(kind, Kind::Number | Kind::Integer),
                Value::Percent(_) => matches!(kind, Kind::Percentage | Kind::LengthPercentage),
                Value::Size(_, unit) => match unit.measure() {
                    Measure::Length => matches!(kind, Kind::Length | Kind::LengthPercentage),
                    Measure::Angle => *kind == Kind::Angle,
                    Measure::Time => *kind == Kind::Time,
                    Measure::Flex => *kind == Kind::Flex,
                    Measure::Resolution => *kind == Kind::Resolution,
                    Measure::Frequency => *kind == Kind::Frequency,
                },
                _ => false,
            };
            fits.then_some(*range)
        }
        Node::Type(number) => range_of(type_node(*number), value),
        Node::Property(property) => range_of(property.grammar(), value),
        Node::All(parts) | Node::AnyOrder(parts) | Node::Some(parts) | Node::One(parts) => {
            parts.iter().find_map(|part| range_of(part, value))
        }
        Node::Times(inner, ..) | Node::Filled(inner) => range_of(inner, value),
        _ => None,
    }
}

/// Reports whether numbers of a property are whole.
pub fn is_integer(node: &Node) -> bool {
    match node {
        Node::Value(kind, _) => *kind == Kind::Integer,
        Node::Type(number) => is_integer(type_node(*number)),
        Node::All(parts) | Node::AnyOrder(parts) | Node::Some(parts) | Node::One(parts) => {
            parts.iter().any(is_integer)
        }
        Node::Times(inner, ..) | Node::Filled(inner) => is_integer(inner),
        _ => false,
    }
}

/// Returns a calculation as a value.
pub fn from_calc(calc: Calc) -> Value {
    match calc {
        Calc::Leaf(value) => value,
        other => Value::Calc(Rc::new(other)),
    }
}
