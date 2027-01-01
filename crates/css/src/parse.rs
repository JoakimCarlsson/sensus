//! Reading the values of properties.

use crate::asks::Asks;
use crate::calc::{self, Calc, Shape};
use crate::color::{self, Color};
use crate::generated::TYPES;
use crate::grammar::{Kind, Node, Range, type_node};
use crate::position_area;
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
    let full = full.replace('\n', "");
    Value::Url(Rc::new(Address {
        text: text.to_owned(),
        full,
    }))
}

/// Returns an address together with what it asks of the request.
pub fn asking(address: Value, asks: &Asks) -> Value {
    match address {
        Value::Url(own) if *asks != Asks::default() => Value::Url(Rc::new(Address {
            text: own.text.clone(),
            full: asks.join(&own.full),
        })),
        own => own,
    }
}

/// Returns which functions for anchors the lengths of a property can use:
/// insets take both, sizes and margins only `anchor-size()`.
fn anchors_of(property: Property) -> u8 {
    let name = property.name();
    if matches!(name, "top" | "left" | "right" | "bottom") || name.starts_with("inset-") {
        calc::ANCHOR | calc::ANCHOR_SIZE
    } else if name.starts_with("margin-")
        || name.starts_with("min-")
        || name.starts_with("max-")
        || matches!(name, "width" | "height" | "block-size" | "inline-size")
    {
        calc::ANCHOR_SIZE
    } else {
        0
    }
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
            Node::Type(number) if TYPES[*number].0 == "position-area" => self.position_area(out),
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
                if *word == Word::CALC_SIZE {
                    let items = self.calc_size(0);
                    let is_found = items.is_some();
                    out.extend(items.map(|items| Value::function(*word, items)));
                    return is_found;
                }
                let mut items = Vec::new();
                if !self.node(inner, &mut items) {
                    return false;
                }
                self.input.skip_space();
                if !self.input.is_done() && !self.input.eat(&Token::ParenClose) {
                    return false;
                }
                if !tidy_symbols(*word, &mut items) {
                    return false;
                }
                drop_decimal_style(*word, &mut items);
                drop_default_radii(*word, &mut items);
                tidy_shape(*word, &mut items);
                let is_filter =
                    matches!(self.property, Property::FILTER | Property::BACKDROP_FILTER);
                if is_filter && !tidy_filter(*word, &mut items) {
                    return false;
                }
                if is_gradient(*word) {
                    let is_radial = word.name().ends_with("radial-gradient");
                    if is_radial && !is_sound_radial(&items) {
                        return false;
                    }
                    drop_shape(&mut items);
                    tidy_gradient(&mut items);
                }
                if *word == Word::PALETTE_MIX {
                    tidy_palette_mix(&mut items);
                }
                if *word == Word::FILTER && !items.iter().all(is_sound_filter) {
                    return false;
                }
                if matches!(
                    *word,
                    Word::IMAGE_SET | Word::WEBKIT_IMAGE_SET | Word::IMAGE | Word::FILTER
                ) {
                    for item in &mut items {
                        if let Value::Text(text) = item {
                            *item = address(text, self.context.base);
                        }
                    }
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
        let mut order = Vec::new();
        loop {
            let mut has_progress = false;
            for (number, (part, place)) in parts.iter().zip(&mut found).enumerate() {
                if place.is_some() {
                    continue;
                }
                let before = self.input.mark();
                let mut values = Vec::new();
                if self.node(part, &mut values) && self.input.mark() > before && !values.is_empty()
                {
                    *place = Some(values);
                    has_progress = true;
                    order.push(number);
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
            !order.is_empty()
        };
        if is_complete {
            let keeps_order = matches!(
                self.property,
                Property::POSITION_TRY_FALLBACKS
                    | Property::HANGING_PUNCTUATION
                    | Property::WORD_SPACE_TRANSFORM
            ) && parts.iter().all(is_keyword);
            if !keeps_order {
                order.sort_unstable();
            }
            for number in order {
                out.extend(found[number].take().into_iter().flatten());
            }
        }
        is_complete
    }

    /// Reads one or two keywords of `position-area` and adds them in the
    /// order they are written in.
    fn position_area(&mut self, out: &mut Vec<Value>) -> bool {
        let mut words = Vec::with_capacity(2);
        while words.len() < 2 {
            let mark = self.input.mark();
            self.input.skip_space();
            match self
                .input
                .word()
                .filter(|word| position_area::is_keyword(*word))
            {
                Some(word) => words.push(word),
                None => {
                    self.input.back(mark);
                    break;
                }
            }
        }
        let Some(words) = position_area::canonical(&words) else {
            return false;
        };
        out.extend(words.into_iter().map(Value::Word));
        true
    }
    /// Reads the arguments of `calc-size()` and its closing bracket: what the
    /// size is based on and what is worked out from that. `depth` counts the
    /// functions of this kind around it.
    fn calc_size(&mut self, depth: usize) -> Option<Vec<Value>> {
        self.input.skip_space();
        let basis = self.size_basis(depth)?;
        self.input.skip_space();
        if !self.input.eat(&Token::Comma) {
            return None;
        }
        let names: &[Word] = if basis.is(Word::ANY) {
            &[]
        } else {
            &[Word::SIZE]
        };
        let (calc, shape) = calc::read(&mut self.input, Word::CALC, true, names)?;
        let is_length = shape.is(Measure::Length) || shape.is_percent();
        is_length.then(|| vec![basis, Value::Mark(','), Value::Calc(Rc::new(calc))])
    }

    /// Reads what a `calc-size()` is based on: a keyword for a size, `any`, a
    /// length or another such function.
    fn size_basis(&mut self, depth: usize) -> Option<Value> {
        const MOST_NESTED: usize = 32;
        let is_largest = matches!(
            self.property,
            Property::MAX_WIDTH
                | Property::MAX_HEIGHT
                | Property::MAX_BLOCK_SIZE
                | Property::MAX_INLINE_SIZE
        );
        let is_flexed = matches!(self.property, Property::FLEX | Property::FLEX_BASIS);
        if let Some(Token::Function(_)) = self.input.peek()
            && self.input.peek_word() == Some(Word::CALC_SIZE)
        {
            self.input.next();
            let items = (depth < MOST_NESTED).then(|| self.calc_size(depth + 1))?;
            return items.map(|items| Value::function(Word::CALC_SIZE, items));
        }
        if let Some(Token::Ident(_)) = self.input.peek() {
            let word = self.input.word()?;
            let is_known = match word {
                Word::AUTO => !is_largest,
                Word::CONTENT => is_flexed,
                Word::ANY
                | Word::MIN_CONTENT
                | Word::MAX_CONTENT
                | Word::FIT_CONTENT
                | Word::STRETCH
                | Word::WEBKIT_FILL_AVAILABLE => true,
                _ => false,
            };
            return is_known.then_some(Value::Word(word));
        }
        if matches!(self.input.peek(), Some(Token::Number(..))) {
            return None;
        }
        let value = self.numeric(Kind::LengthPercentage, Range(0.0, f64::INFINITY))?;
        Some(match value {
            Value::Size(number, unit) if unit.factor() != 0.0 => Value::px(number * unit.factor()),
            other => other,
        })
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
                Some(Token::String(text)) if range.1.is_finite() => {
                    let tag = text.trim_end_matches(' ');
                    let is_tag = text.is_ascii()
                        && range.0 <= tag.len() as f64
                        && text.len() as f64 <= range.1;
                    is_tag.then(|| Value::text(tag))
                }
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
        let is_joining = ["and", "or", "not"]
            .iter()
            .any(|word| name.eq_ignore_ascii_case(word));
        if is_joining && self.property == Property::CONTAINER_NAME {
            return None;
        }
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
                Word::NONE => {
                    !is_line
                        && !matches!(
                            self.property,
                            Property::FONT_FAMILY
                                | Property::COLOR_SCHEME
                                | Property::VIEW_TRANSITION_GROUP
                        )
                }
                _ if self.property == Property::FONT_FAMILY => false,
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
                let asks = Asks::read(|| self.input.next().cloned())?;
                Some(asking(address(text, self.context.base), &asks))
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
                        let keeps_number = number == 0.0
                            && matches!(
                                self.property,
                                Property::BORDER_IMAGE_OUTSET
                                    | Property::BORDER_IMAGE_WIDTH
                                    | Property::STROKE_WIDTH
                                    | Property::STROKE_DASHOFFSET
                            );
                        if keeps_number {
                            return Some(Value::Number(0.0));
                        }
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
                let anchors = anchors_of(self.property);
                let (calc, shape) = if anchors == 0 || measure != Some(Measure::Length) {
                    calc::read(&mut self.input, name, mixes, &[])?
                } else {
                    calc::read_anchored(&mut self.input, name, mixes, anchors)?
                };
                let is_fine = is_of_kind(shape, kind, measure);
                is_fine.then(|| match calc {
                    Calc::Leaf(value @ Value::Function(_)) => value,
                    other => Value::Calc(Rc::new(other)),
                })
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
            Property::GRID_TEMPLATE_ROWS | Property::GRID_TEMPLATE_COLUMNS => {
                let is_filling = |item: &Value| {
                    let function = item.as_function();
                    let function = function.filter(|own| own.name == Word::REPEAT);
                    function
                        .and_then(|own| own.items.first())
                        .is_some_and(|first| first.is(Word::AUTO_FILL) || first.is(Word::AUTO_FIT))
                };
                items.iter().filter(|item| is_filling(item)).count() > 1
            }
            Property::ANIMATION_NAME => {
                let is_empty = |item: &Value| matches!(item, Value::Text(text) if text.is_empty());
                items.iter().any(is_empty)
            }
            Property::FONT_FAMILY => items.split(|item| *item == Value::Mark(',')).any(|layer| {
                let [Value::Name(name)] = layer else {
                    return false;
                };
                Word::find(name.as_str())
                    .is_some_and(|word| word.is_global() || word == Word::DEFAULT)
            }),
            Property::OFFSET_PATH => items.iter().any(|item| {
                let function = item.as_function();
                is_empty_path(item)
                    || function.is_some_and(|own| {
                        own.name == Word::PATH
                            && own.items.iter().any(|part| {
                                matches!(part.word(), Some(Word::NONZERO | Word::EVENODD))
                            })
                    })
            }),
            Property::CLIP_PATH | Property::SHAPE_OUTSIDE => items.iter().any(is_empty_path),
            _ => false,
        };
        (found && !items.is_empty() && !is_broken).then(|| tidy(property, items))
    }
}

/// Reports whether a value is `path()` with data that draws nothing, which has
/// to begin by moving somewhere.
fn is_empty_path(value: &Value) -> bool {
    let function = value.as_function().filter(|own| own.name == Word::PATH);
    function.is_some_and(|own| {
        !own.items.iter().any(
            |item| matches!(item, Value::Text(text) if text.trim_start().starts_with(['M', 'm'])),
        )
    })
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

/// Brings the sides named by `text-box-edge` into the shortest form: a side
/// that a single name stands for is left out.
fn shorten_text_edge(items: &mut Vec<Value>) {
    let [over, under] = items.as_slice() else {
        return;
    };
    let (over, under) = (over.word(), under.word());
    let is_same = matches!(
        over,
        Some(Word::TEXT | Word::IDEOGRAPHIC | Word::IDEOGRAPHIC_INK)
    ) && over == under;
    let is_over_text = matches!(over, Some(Word::CAP | Word::EX)) && under == Some(Word::TEXT);
    if is_same || is_over_text {
        items.pop();
    } else if over == Some(Word::TEXT) && under == Some(Word::ALPHABETIC) {
        items.remove(0);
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
                let is_phrase = text.contains(' ')
                    && text.split(' ').all(|word| {
                        let mut tokenizer = Tokenizer::new(word);
                        matches!(tokenizer.next(), Some(Token::Ident(name)) if name == word)
                            && tokenizer.next().is_none()
                    });
                if is_phrase {
                    return vec![Value::Phrase(Atom::new(text))];
                }
                return layer.to_vec();
            }
            [_] => return layer.to_vec(),
            several => several.iter().map(|item| match item {
                Value::Name(name) => name.as_str(),
                other => other.word().map_or("", Word::name),
            }),
        };
        let text = text.collect::<Vec<_>>().join(" ");
        let is_plain = text.split(' ').all(|word| {
            let mut tokenizer = Tokenizer::new(word);
            matches!(tokenizer.next(), Some(Token::Ident(name)) if name == word)
                && tokenizer.next().is_none()
        });
        match is_plain {
            true => vec![Value::Phrase(Atom::new(&text))],
            false => vec![Value::text(text)],
        }
    });
    join_layers(layers.collect())
}

/// Brings `palette-mix()` into its form: the way of mixing is left out if it
/// is the usual one, shares follow their palettes, missing shares are worked
/// out where all others are plain percentages, and shares that are all even
/// are left out.
fn tidy_palette_mix(items: &mut Vec<Value>) {
    let mut groups: Vec<Vec<Value>> = items
        .split(|item| *item == Value::Mark(','))
        .map(<[Value]>::to_vec)
        .collect();
    let mut method = None;
    if groups
        .first()
        .and_then(|first| first.first())
        .is_some_and(|item| item.is(Word::IN))
    {
        let mut way = groups.remove(0);
        if way.get(1).is_some_and(|item| item.is(Word::XYZ)) {
            way[1] = Word::XYZ_D65.into();
        }
        if way.get(2).is_some_and(|item| item.is(Word::SHORTER)) {
            way.truncate(2);
        }
        let is_usual = way.len() == 2 && way[1].is(Word::OKLAB);
        method = (!is_usual).then_some(way);
    }
    for group in &mut groups {
        if group.len() == 2 && matches!(group[0], Value::Percent(_) | Value::Calc(_)) {
            group.swap(0, 1);
        }
    }
    let plain = |group: &Vec<Value>| match group.get(1) {
        Some(Value::Percent(share)) => Some(Some(*share)),
        None => Some(None),
        Some(_) => None,
    };
    let shares: Option<Vec<Option<f64>>> = groups.iter().map(plain).collect();
    if let Some(shares) = shares {
        let given: f64 = shares.iter().flatten().sum();
        let missing = shares.iter().filter(|share| share.is_none()).count();
        let is_filled = missing > 0 && missing < shares.len() && given <= 100.0;
        let rest = (100.0 - given) / missing.max(1) as f64;
        let filled: Vec<Option<f64>> = shares
            .iter()
            .map(|share| share.or(is_filled.then_some(rest)))
            .collect();
        let even = 100.0 / filled.len() as f64;
        let is_even = filled.iter().all(|share| *share == Some(even));
        for (group, share) in groups.iter_mut().zip(filled) {
            group.truncate(1);
            if !is_even {
                group.extend(share.map(Value::Percent));
            }
        }
    }
    *items = method
        .into_iter()
        .chain(groups)
        .collect::<Vec<_>>()
        .join(&Value::Mark(','));
}

/// Reports whether an argument of `filter()` is sound: a filter function in
/// it must take what it takes in `filter`.
fn is_sound_filter(item: &Value) -> bool {
    match item {
        Value::Function(function) if !is_gradient(function.name) => {
            tidy_filter(function.name, &mut function.items.clone())
        }
        _ => true,
    }
}

/// Brings a function of `filter` into its form: shares that cannot be more
/// than all are cut off there. Fails for what is negative and must not be.
fn tidy_filter(name: Word, items: &mut [Value]) -> bool {
    match name {
        Word::HUE_ROTATE => true,
        Word::DROP_SHADOW => {
            let mut lengths = items
                .iter()
                .filter(|item| matches!(item, Value::Size(..) | Value::Calc(_)));
            !matches!(lengths.nth(2), Some(Value::Size(blur, _)) if *blur < 0.0)
        }
        _ => {
            let has_limit = matches!(
                name,
                Word::GRAYSCALE | Word::INVERT | Word::OPACITY | Word::SEPIA
            );
            match items.first_mut() {
                Some(Value::Size(amount, _)) => *amount >= 0.0,
                Some(Value::Number(amount)) => {
                    let is_fine = *amount >= 0.0;
                    if has_limit {
                        *amount = amount.min(1.0);
                    }
                    is_fine
                }
                Some(Value::Percent(amount)) => {
                    let is_fine = *amount >= 0.0;
                    if has_limit {
                        *amount = amount.min(100.0);
                    }
                    is_fine
                }
                _ => true,
            }
        }
    }
}

/// Reports whether the sizes of a radial gradient fit its shape: a circle has
/// at most one, which is a length, and a single one that is a percentage needs
/// an ellipse with another.
fn is_sound_radial(items: &[Value]) -> bool {
    let prefix = items
        .split(|item| *item == Value::Mark(',') || item.is(Word::AT))
        .next()
        .unwrap_or_default();
    let is_size =
        |item: &&Value| matches!(item, Value::Size(..) | Value::Percent(_) | Value::Calc(_));
    let is_extent = |item: &&Value| {
        matches!(
            item.word(),
            Some(
                Word::CLOSEST_SIDE
                    | Word::CLOSEST_CORNER
                    | Word::FARTHEST_SIDE
                    | Word::FARTHEST_CORNER
            )
        )
    };
    if prefix
        .iter()
        .any(|item| !is_size(&item) && item.word().is_none())
    {
        return true;
    }
    let sizes: Vec<&Value> = prefix.iter().filter(is_size).collect();
    let extents = prefix.iter().filter(is_extent).count();
    let has = |word: Word| prefix.iter().any(|item| item.is(word));
    let lone_percent = sizes.len() == 1 && extents == 0 && sizes[0].has_percent();
    if has(Word::CIRCLE) {
        sizes.len() + extents <= 1 && !sizes.iter().any(|size| size.has_percent())
    } else if has(Word::ELLIPSE) {
        sizes.len() != 1 || extents == 1
    } else {
        !lone_percent
    }
}

/// Reports whether a function makes a gradient.
fn is_gradient(word: Word) -> bool {
    word.name().ends_with("gradient")
}

/// Leaves out the shape and size of a radial gradient where its other words
/// or the defaults say it.
fn drop_shape(items: &mut Vec<Value>) {
    let end_of = |items: &[Value]| {
        items
            .iter()
            .position(|item| *item == Value::Mark(',') || item.is(Word::AT) || item.is(Word::IN))
            .unwrap_or(items.len())
    };
    let end = end_of(items);
    if let Some(at) = items[..end]
        .iter()
        .position(|item| item.is(Word::FARTHEST_CORNER))
    {
        items.remove(at);
    }
    let end = end_of(items);
    let sizes = items[..end]
        .iter()
        .filter(|item| matches!(item, Value::Size(..) | Value::Percent(_) | Value::Calc(_)))
        .count();
    let is_circle = items[..end].iter().any(|item| item.is(Word::CIRCLE));
    let said = match sizes {
        0 if !is_circle => Word::ELLIPSE,
        1 => Word::CIRCLE,
        2 => Word::ELLIPSE,
        _ => return,
    };
    if let Some(at) = items[..end].iter().position(|item| item.is(said)) {
        items.remove(at);
    }
    if items.first() == Some(&Value::Mark(',')) {
        items.remove(0);
    }
}

/// Puts the way colours are mixed last in what a gradient starts with, and
/// leaves it out if it is the usual one: `oklab` if a colour is not of the
/// old kind and `srgb` otherwise.
fn tidy_gradient(items: &mut Vec<Value>) {
    let end = items
        .iter()
        .position(|item| *item == Value::Mark(','))
        .unwrap_or(items.len());
    let Some(at) = items[..end].iter().position(|item| item.is(Word::IN)) else {
        return;
    };
    let is_way = |item: &Value| {
        item.word().is_some_and(|word| {
            matches!(
                word,
                Word::SHORTER | Word::LONGER | Word::INCREASING | Word::DECREASING
            )
        })
    };
    let length = match items.get(at + 2) {
        Some(next) if is_way(next) => 4,
        _ => 2,
    };
    if at + length > end {
        return;
    }
    let mut way: Vec<Value> = items.drain(at..at + length).collect();
    let mut end = end - length;
    if way[1].is(Word::XYZ) {
        way[1] = Word::XYZ_D65.into();
    }
    if way.get(2).is_some_and(|item| item.is(Word::SHORTER)) {
        way.truncate(2);
    }
    let is_new = items.iter().any(|item| {
        matches!(item, Value::Color(color) if !matches!(**color, Color::Legacy(_) | Color::System(_)))
    });
    let usual = if is_new { Word::OKLAB } else { Word::SRGB };
    if way.len() > 2 || !way[1].is(usual) {
        let added = way.len();
        items.splice(end..end, way);
        end += added;
    }
    if end == 0 && !items.is_empty() {
        items.remove(0);
    }
}

/// Gives every counter name of a counter property the number it takes when none
/// is written, except the name of list items, which is told apart by that.
fn with_counter_numbers(items: Vec<Value>, usual: f64) -> Vec<Value> {
    let mut made = Vec::with_capacity(items.len() * 2);
    let mut iter = items.into_iter().peekable();
    while let Some(item) = iter.next() {
        let is_name = match &item {
            Value::Name(name) => name.as_str() != "list-item",
            Value::Word(word) => {
                *word != Word::NONE && !word.is_global() && *word != Word::LIST_ITEM
            }
            _ => false,
        };
        let has_number = match iter.peek() {
            Some(Value::Number(_) | Value::Calc(_)) => true,
            Some(Value::Function(function)) => function.name.name() != "reversed",
            _ => false,
        };
        made.push(item);
        if is_name && !has_number {
            made.push(Value::Number(usual));
        }
    }
    made
}

/// Brings `border-shape` into its form: the boxes its shapes have without
/// being written are left out, and two shapes that are the same in the same box
/// are one.
fn tidy_border_shape(items: &mut Vec<Value>) {
    let mut shapes: Vec<(Value, Option<Word>)> = Vec::new();
    for item in items.iter() {
        match (item, shapes.last_mut()) {
            (Value::Word(word), Some(last)) => last.1 = Some(*word),
            _ => shapes.push((item.clone(), None)),
        }
    }
    let is_one = matches!(
        &shapes[..],
        [(one, first), (other, second)] if one == other
            && first.unwrap_or(Word::BORDER_BOX) == second.unwrap_or(Word::PADDING_BOX)
    );
    if is_one {
        shapes[0].1 = Some(shapes[0].1.unwrap_or(Word::BORDER_BOX));
        shapes.truncate(1);
    }
    let usual: &[Word] = if shapes.len() == 2 {
        &[Word::BORDER_BOX, Word::PADDING_BOX]
    } else {
        &[Word::HALF_BORDER_BOX]
    };
    *items = shapes
        .into_iter()
        .enumerate()
        .flat_map(|(at, (shape, word))| {
            let word = word.filter(|word| usual.get(at) != Some(word));
            std::iter::once(shape).chain(word.map(Value::Word))
        })
        .collect();
}

/// Reports whether a part of a definition is a keyword that may be left out,
/// or one of several.
fn is_keyword(node: &Node) -> bool {
    match node {
        Node::Word(_) => true,
        Node::One(parts) => parts.iter().all(is_keyword),
        Node::Times(inner, _, 1, _) => is_keyword(inner),
        _ => false,
    }
}

/// Returns all three numbers of `hyphenate-limit-chars`: how many letters a
/// word, its part before a hyphen and its part after one have at least. What is
/// left out is as the one before, or `auto` where that is the whole word.
pub(crate) fn spread_hyphen_limits(items: &[Value]) -> [Value; 3] {
    let auto = || Value::Word(Word::AUTO);
    let word = items.first().cloned().unwrap_or_else(auto);
    let before = items.get(1).cloned().unwrap_or_else(auto);
    let after = items.get(2).unwrap_or(&before).clone();
    [word, before, after]
}

/// Leaves out numbers of `hyphenate-limit-chars` at the end that follow from
/// those before them.
pub(crate) fn shorten_hyphen_limits(items: &mut Vec<Value>) {
    if items.len() == 3 && items[2] == items[1] {
        items.pop();
    }
    if items.len() == 2 && items[1].is(Word::AUTO) {
        items.pop();
    }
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
        Property::COUNTER_RESET | Property::COUNTER_SET | Property::COUNTER_INCREMENT => {
            items = with_counter_numbers(
                items,
                if property == Property::COUNTER_INCREMENT {
                    1.0
                } else {
                    0.0
                },
            );
        }
        Property::FONT_FEATURE_SETTINGS => {
            let layers = items
                .split(|item| *item == Value::Mark(','))
                .map(|layer| match layer {
                    [tag, Value::Word(Word::ON)] => vec![tag.clone()],
                    [tag, Value::Word(Word::OFF)] => vec![tag.clone(), Value::Number(0.0)],
                    [tag, Value::Number(number)] if *number == 1.0 => vec![tag.clone()],
                    other => other.to_vec(),
                })
                .collect();
            items = join_layers(layers);
        }
        Property::FONT_SIZE_ADJUST if items.len() == 2 && items[0].is(Word::EX_HEIGHT) => {
            items.remove(0);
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
        Property::FONT_STYLE if matches!(&items[..], [word, Value::Size(angle, _)] if word.is(Word::OBLIQUE) && *angle == 0.0) =>
        {
            items = vec![Word::NORMAL.into()];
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
                [one] if !matches!(one.word(), Some(Word::AUTO | Word::COVER | Word::CONTAIN)) => {
                    vec![one.clone(), Word::AUTO.into()]
                }
                [first, second] if first.is(Word::AUTO) && second.is(Word::AUTO) => {
                    vec![first.clone()]
                }
                other => other.to_vec(),
            });
            items = join_layers(layers.collect());
        }
        Property::HYPHENATE_LIMIT_CHARS => shorten_hyphen_limits(&mut items),
        Property::TEXT_JUSTIFY if items[0].is(Word::DISTRIBUTE) => {
            items[0] = Word::INTER_CHARACTER.into();
        }
        Property::TEXT_DECORATION_INSET if items.len() == 2 && items[0] == items[1] => {
            items.pop();
        }
        Property::TEXT_EMPHASIS_STYLE if items.len() == 2 => {
            items.retain(|item| !item.is(Word::FILLED));
        }
        Property::TEXT_EMPHASIS_POSITION => items.retain(|item| !item.is(Word::RIGHT)),
        Property::TEXT_BOX_EDGE => shorten_text_edge(&mut items),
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
        Property::BORDER_SHAPE => tidy_border_shape(&mut items),
        Property::OFFSET_PATH if items.len() == 2 => {
            items.retain(|item| !item.is(Word::BORDER_BOX));
        }
        Property::GRID_TEMPLATE_ROWS | Property::GRID_TEMPLATE_COLUMNS
            if !items.iter().any(|item| item.is(Word::SUBGRID)) =>
        {
            drop_empty_names(&mut items);
        }
        Property::GRID_TEMPLATE_AREAS => crate::areas::tidy(&mut items),
        Property::GRID_ROW_START
        | Property::GRID_ROW_END
        | Property::GRID_COLUMN_START
        | Property::GRID_COLUMN_END
            if items.len() == 3 && items.iter().any(|item| item.is(Word::SPAN)) =>
        {
            items.retain(|item| *item != Value::Number(1.0));
        }
        Property::MARGIN_TRIM if items.len() == 2 => items = vec![Word::BLOCK.into()],
        Property::FLEX_WRAP
            if items.len() == 2 && items.iter().any(|item| item.is(Word::BALANCE)) =>
        {
            items.retain(|item| !item.is(Word::WRAP));
        }
        Property::OVERFLOW_X | Property::OVERFLOW_Y => {
            if items[0].is(Word::OVERLAY) {
                items[0] = Word::AUTO.into();
            }
        }
        Property::OVERFLOW_CLIP_MARGIN => {
            let is_padding = items[0].is(Word::PADDING_BOX);
            if items.len() == 2 {
                if items[1] == Value::ZERO && !is_padding {
                    items.pop();
                } else {
                    items.retain(|item| !item.is(Word::PADDING_BOX));
                }
            } else if is_padding {
                items[0] = Value::ZERO;
            }
        }
        _ => {}
    }
    Value::list(items)
}

/// Removes the brackets of lines without names, also inside `repeat()`.
pub fn drop_empty_names(items: &mut Vec<Value>) {
    let mut at = 0;
    while at < items.len() {
        if items[at] == Value::Mark('[') && items.get(at + 1) == Some(&Value::Mark(']')) {
            items.drain(at..at + 2);
            continue;
        }
        if let Value::Function(function) = &mut items[at] {
            drop_empty_names(&mut Rc::make_mut(function).items);
        }
        at += 1;
    }
}

/// Brings `symbols()` into its form: `symbolic` is left out as it is the usual
/// system. Fails when `numeric` or `alphabetic` has fewer than two symbols.
fn tidy_symbols(name: Word, items: &mut Vec<Value>) -> bool {
    if name != Word::SYMBOLS {
        return true;
    }
    let count = items
        .iter()
        .filter(|item| matches!(item, Value::Text(_)))
        .count();
    let needs_two = items
        .first()
        .is_some_and(|first| first.is(Word::NUMERIC) || first.is(Word::ALPHABETIC));
    if needs_two && count < 2 {
        return false;
    }
    if items.first().is_some_and(|first| first.is(Word::SYMBOLIC)) {
        items.remove(0);
    }
    true
}

/// Removes the counter style of `counter()` and `counters()` when it is
/// `decimal`, which is what they use without one.
fn drop_decimal_style(name: Word, items: &mut Vec<Value>) {
    if !matches!(name, Word::COUNTER | Word::COUNTERS) || items.len() < 3 {
        return;
    }
    let is_decimal = match items.last() {
        Some(Value::Name(style)) => style.as_str().eq_ignore_ascii_case("decimal"),
        Some(Value::Word(style)) => style.name().eq_ignore_ascii_case("decimal"),
        _ => false,
    };
    if is_decimal && items[items.len() - 2] == Value::Mark(',') {
        items.truncate(items.len() - 2);
    }
}

/// Removes the radii of a `circle()` or `ellipse()` that are all
/// `closest-side`, which is what they are without being written.
fn drop_default_radii(name: Word, items: &mut Vec<Value>) {
    if !matches!(name, Word::CIRCLE | Word::ELLIPSE) {
        return;
    }
    let count = items.iter().take_while(|item| !item.is(Word::AT)).count();
    if items[..count]
        .iter()
        .all(|item| item.is(Word::CLOSEST_SIDE))
    {
        items.drain(..count);
    }
}

/// Leaves out what a `shape()` has without being written: `nonzero`, small
/// arcs that run counterclockwise and are not turned, and a second radius that
/// equals the first.
fn tidy_drawing(items: &mut Vec<Value>) {
    if items.first().is_some_and(|item| item.is(Word::NONZERO)) {
        items.remove(0);
        if items.first() == Some(&Value::Mark(',')) {
            items.remove(0);
        }
    }
    items.retain(|item| !item.is(Word::SMALL) && !item.is(Word::CCW));
    let mut at = 0;
    while at < items.len() {
        let is_still = matches!(
            items.get(at + 1),
            Some(Value::Size(angle, _)) if *angle == 0.0
        );
        if items[at].is(Word::ROTATE) && is_still {
            items.drain(at..at + 2);
            continue;
        }
        if items[at].is(Word::OF) && at + 2 < items.len() && items[at + 1] == items[at + 2] {
            items.remove(at + 2);
        }
        at += 1;
    }
}

/// Brings a basic shape into its shortest form: `nonzero` and a rounding of
/// nothing are what `polygon()` and `path()` have without being written, the
/// vertical radii of `inset()` are left out where they equal the horizontal
/// ones, and the data of a path is written with single spaces.
fn tidy_shape(name: Word, items: &mut Vec<Value>) {
    match name {
        Word::SHAPE => tidy_drawing(items),
        Word::RAY => items.retain(|item| !item.is(Word::CLOSEST_SIDE)),
        Word::POLYGON | Word::PATH => {
            let mut at = 0;
            if items.first().is_some_and(|item| item.is(Word::NONZERO)) {
                items.remove(0);
            }
            if items.first().is_some_and(|item| item.is(Word::ROUND)) {
                if matches!(items.get(1), Some(Value::Size(size, _)) if *size == 0.0) {
                    items.drain(0..2);
                } else {
                    at = 2;
                }
            }
            if at == 0 && items.first() == Some(&Value::Mark(',')) {
                items.remove(0);
            }
            if name == Word::PATH {
                for item in items.iter_mut() {
                    if let Value::Text(data) = item {
                        *item = Value::text(spaced_path(data));
                    }
                }
            }
        }
        Word::INSET => {
            let round = items.iter().position(|item| item.is(Word::ROUND));
            let slash = items.iter().position(|item| *item == Value::Mark('/'));
            if let (Some(round), Some(slash)) = (round, slash) {
                let mut across = items[round + 1..slash].to_vec();
                let mut down = items[slash + 1..].to_vec();
                shorten_sides(&mut across);
                shorten_sides(&mut down);
                items.truncate(round + 1);
                let is_same = across == down;
                items.extend(across);
                if !is_same {
                    items.push(Value::Mark('/'));
                    items.extend(down);
                }
            }
        }
        _ => {}
    }
}

/// Returns the data of a path with one space between its commands and numbers.
/// The two flags of an arc may be written without anything between them and
/// what follows. What cannot be read is returned as it is.
fn spaced_path(data: &str) -> String {
    let bytes = data.as_bytes();
    let mut out: Vec<&str> = Vec::new();
    let (mut at, mut command, mut count) = (0, b' ', 0usize);
    while at < bytes.len() {
        let byte = bytes[at];
        if byte.is_ascii_whitespace() || byte == b',' {
            at += 1;
            continue;
        }
        let start = at;
        if byte.is_ascii_alphabetic() {
            (command, count) = (byte, 0);
            at += 1;
        } else if matches!(command, b'a' | b'A') && matches!(count % 7, 3 | 4) {
            if !matches!(byte, b'0' | b'1') {
                return data.to_owned();
            }
            count += 1;
            at += 1;
        } else {
            let digits = |at: &mut usize| {
                while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
                    *at += 1;
                }
            };
            at += usize::from(matches!(byte, b'+' | b'-'));
            digits(&mut at);
            if bytes.get(at) == Some(&b'.') {
                at += 1;
                digits(&mut at);
            }
            if matches!(bytes.get(at), Some(b'e' | b'E')) {
                at += 1;
                at += usize::from(matches!(bytes.get(at), Some(b'+' | b'-')));
                digits(&mut at);
            }
            if !bytes[start..at].iter().any(u8::is_ascii_digit) {
                return data.to_owned();
            }
            count += 1;
        }
        out.push(&data[start..at]);
    }
    out.join(" ")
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
    } else if has(Word::GRID_LANES) {
        if is_inline {
            Word::INLINE_GRID_LANES
        } else {
            Word::GRID_LANES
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
        Token::Function(name) if crate::function::is_dashed_name(name) => false,
        Token::Function(name) => {
            is_sibling_function(name)
                || !["var", "env", "attr", "if", "inherit", "random-item"]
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

/// Reports whether the pieces after the opening parenthesis of
/// `random-item()` are a key and after a comma items: brackets match, an item
/// in curly brackets is nothing else, and none has `!` or `;` of its own.
fn has_key_and_items(pieces: &[Piece]) -> bool {
    let mut open = Vec::new();
    let (mut commas, mut held, mut is_closed) = (0_u32, 0_u32, false);
    for piece in pieces {
        let token = &piece.token;
        match token {
            Token::Whitespace => continue,
            Token::BadString | Token::BadUrl => return false,
            Token::Semicolon | Token::Delim('!') if open.is_empty() => return false,
            Token::Comma if open.is_empty() => {
                if commas == 0 && held == 0 {
                    return false;
                }
                commas += 1;
                (held, is_closed) = (0, false);
                continue;
            }
            Token::ParenClose if open.is_empty() => return commas > 0,
            _ if is_closed => return false,
            Token::CurlyOpen if open.is_empty() && held > 0 => return false,
            Token::Function(_) | Token::ParenOpen => open.push(Token::ParenClose),
            Token::SquareOpen => open.push(Token::SquareClose),
            Token::CurlyOpen => open.push(Token::CurlyClose),
            Token::ParenClose | Token::SquareClose | Token::CurlyClose => {
                if open.pop().as_ref() != Some(token) {
                    return false;
                }
                is_closed = open.is_empty() && *token == Token::CurlyClose;
            }
            _ => {}
        }
        held += 1;
    }
    commas > 0 && open.iter().all(|closer| *closer != Token::CurlyClose)
}

/// Reports whether there is a `!` or `;` outside of all brackets, which no
/// value may have.
fn has_own_mark(pieces: &[Piece]) -> bool {
    let mut depth = 0_i64;
    pieces.iter().any(|piece| {
        match piece.token {
            Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => {
                depth += 1;
            }
            Token::ParenClose | Token::SquareClose | Token::CurlyClose => depth -= 1,
            Token::Delim('!') | Token::Semicolon => return depth == 0,
            _ => {}
        }
        false
    })
}

/// Reports whether the pieces after the opening parenthesis of `var()` have
/// arguments that are allowed: up to the parenthesis that closes the call,
/// brackets match, there is no `!` or `;` outside of them, and curly brackets
/// outside of others hold the whole of an argument.
fn is_fallback(pieces: &[Piece]) -> bool {
    let mut open = Vec::new();
    let (mut commas, mut held, mut is_block) = (0, false, false);
    for piece in pieces {
        if open.is_empty() {
            match &piece.token {
                Token::Whitespace => continue,
                Token::ParenClose => return true,
                Token::Comma if commas == 0 => {
                    (commas, held, is_block) = (1, false, false);
                    continue;
                }
                Token::CurlyOpen if held => return false,
                Token::CurlyOpen => is_block = true,
                _ if is_block => return false,
                _ => {}
            }
            held = true;
        }
        match &piece.token {
            Token::BadString | Token::BadUrl => return false,
            Token::Semicolon | Token::Delim('!') if open.is_empty() => return false,
            Token::Function(_) | Token::ParenOpen => open.push(Token::ParenClose),
            Token::SquareOpen => open.push(Token::SquareClose),
            Token::CurlyOpen => open.push(Token::CurlyClose),
            token @ (Token::ParenClose | Token::SquareClose | Token::CurlyClose) => {
                if open.pop().as_ref() != Some(token) {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

/// Reports whether a value has parts that are only known for an element.
/// Returns nothing if those are not valid.
pub fn needs_element(pieces: &[Piece]) -> Option<bool> {
    let mut found = false;
    for (at, piece) in pieces.iter().enumerate() {
        let Token::Function(name) = &piece.token else {
            continue;
        };
        let is_var = name.eq_ignore_ascii_case("var") || name.eq_ignore_ascii_case("inherit");
        let is_sibling = is_sibling_function(name);
        let is_other = is_sibling
            || ["env", "attr", "if"]
                .iter()
                .any(|known| name.eq_ignore_ascii_case(known));
        if crate::function::is_dashed_name(name) {
            if !are_arguments(&pieces[at + 1..]) {
                return None;
            }
            found = true;
            continue;
        }
        if name.eq_ignore_ascii_case("random-item") {
            if !has_key_and_items(&pieces[at + 1..]) {
                return None;
            }
            found = true;
            continue;
        }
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
            Some(Token::Comma) if is_var => false,
            Some(_) if is_var => true,
            Some(Token::Ident(_)) => true,
            _ => name.eq_ignore_ascii_case("if"),
        };
        if !is_fine {
            return None;
        }
        if is_var && !is_fallback(&pieces[at + 1..]) {
            return None;
        }
        let has_block = || {
            pieces[at..]
                .iter()
                .any(|piece| piece.token == Token::CurlyOpen)
        };
        if name.eq_ignore_ascii_case("inherit") && has_block() && !are_arguments(&pieces[at + 1..])
        {
            return None;
        }
    }
    if found && has_own_mark(pieces) {
        return None;
    }
    Some(found)
}

/// Reports whether the pieces after the opening parenthesis of a call of a
/// function of the page start with a valid list of arguments: none is empty,
/// one with curly brackets is nothing but the brackets and what they hold, and
/// none has `!` or `;` of its own.
fn are_arguments(pieces: &[Piece]) -> bool {
    let mut depth = 0_u32;
    let mut count = 0_u32;
    let mut held = 0_u32;
    let mut is_block = false;
    let mut is_closed = false;
    for piece in pieces {
        let token = &piece.token;
        if matches!(token, Token::Whitespace) {
            continue;
        }
        if matches!(token, Token::BadString | Token::BadUrl) {
            return false;
        }
        let ends_argument = depth == 0 && matches!(token, Token::Comma | Token::ParenClose);
        if ends_argument {
            let is_empty_call = *token == Token::ParenClose && count == 0 && !is_block;
            if held == 0 && !is_empty_call {
                return false;
            }
            if *token == Token::ParenClose {
                return true;
            }
            count += 1;
            (held, is_block, is_closed) = (0, false, false);
            continue;
        }
        let own_level = depth == u32::from(is_block);
        if is_closed || own_level && matches!(token, Token::Semicolon | Token::Delim('!')) {
            return false;
        }
        if depth == 0 && *token == Token::CurlyOpen {
            if held > 0 {
                return false;
            }
            is_block = true;
            depth = 1;
            continue;
        }
        match token {
            Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => {
                depth += 1;
            }
            Token::ParenClose | Token::SquareClose | Token::CurlyClose => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                if depth == 0 && is_block {
                    is_closed = true;
                    continue;
                }
            }
            _ => {}
        }
        held += 1;
    }
    held > 0 || count == 0
}

/// Reads a value of a property that is no shorthand.
pub fn parse_longhand(property: Property, text: &str) -> Option<Value> {
    let mut found = Vec::new();
    parse(property, text, Context::default(), &mut found);
    found.pop().map(|(_, value)| value)
}

thread_local! {
    /// Whether a value was read that lets content be skipped while nobody sees
    /// it, or its size be remembered.
    static SKIPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Reports whether a style on this thread may let content be skipped while
/// nobody sees it, or its size be remembered.
pub fn may_skip() -> bool {
    SKIPS.get()
}

/// Notes whether a sheet has values that let content be skipped, before they are
/// read.
pub(crate) fn note_skips_in(text: &str) {
    let has = |name: &str, fits: fn(&str) -> bool| {
        text.match_indices(name).any(|(at, _)| {
            let rest = text[at..].split([';', '}']).next().unwrap_or_default();
            rest.split_once(':')
                .is_some_and(|(_, value)| fits(value.trim()))
        })
    };
    let is_other = |value: &str| !matches!(value, "hidden" | "visible");
    if !may_skip()
        && (has("content-visibility", is_other)
            || has("contain-intrinsic-", |value| value.contains("auto")))
    {
        SKIPS.set(true);
    }
}

/// Notes a value that lets content be skipped.
fn note_skips(property: Property, text: &str) {
    let may = match property {
        Property::CONTENT_VISIBILITY => !matches!(text.trim(), "hidden" | "visible"),
        Property::CONTAIN_INTRINSIC_SIZE
        | Property::CONTAIN_INTRINSIC_WIDTH
        | Property::CONTAIN_INTRINSIC_HEIGHT
        | Property::CONTAIN_INTRINSIC_INLINE_SIZE
        | Property::CONTAIN_INTRINSIC_BLOCK_SIZE => text.contains("auto"),
        _ => return,
    };
    if may {
        SKIPS.set(true);
    }
}

/// Reads a value and adds what it sets to `out`. Reports whether it is
/// valid.
pub fn parse(
    property: Property,
    text: &str,
    context: Context,
    out: &mut Vec<(Property, Value)>,
) -> bool {
    note_skips(property, text);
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
