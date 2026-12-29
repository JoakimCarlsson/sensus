//! The language the standards describe values in.

use crate::generated::TYPES;
use crate::property::Property;
use crate::word::Word;
use std::sync::OnceLock;

/// The range numbers must be in.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Range(pub f64, pub f64);

impl Range {
    /// All numbers.
    pub const ALL: Range = Range(f64::NEG_INFINITY, f64::INFINITY);

    /// Reports whether a number is in the range.
    pub fn has(self, number: f64) -> bool {
        self.0 <= number && number <= self.1
    }
}

/// Values that are read by hand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// `<length>`
    Length,
    /// `<percentage>`
    Percentage,
    /// `<length-percentage>`
    LengthPercentage,
    /// `<number>`
    Number,
    /// `<integer>`
    Integer,
    /// `<angle>`
    Angle,
    /// `<time>`
    Time,
    /// `<resolution>`
    Resolution,
    /// `<flex>`
    Flex,
    /// `<frequency>`
    Frequency,
    /// `<string>`
    Text,
    /// `<url>`
    Url,
    /// `<custom-ident>`
    CustomIdent,
    /// `<dashed-ident>`
    DashedIdent,
    /// `<ident>`
    Ident,
    /// `<color>`
    Color,
    /// `<position>`
    Position,
    /// `<bg-position>`
    BackgroundPosition,
    /// `<ratio>`
    Ratio,
    /// `<easing-function>`
    Easing,
    /// `<transform-origin>`
    TransformOrigin,
    /// `<declaration-value>`
    Anything,
    /// `<zero>`
    Zero,
}

/// A part of a definition.
#[derive(Clone, PartialEq, Debug)]
pub enum Node {
    /// A keyword.
    Word(Word),
    /// A comma, slash or bracket.
    Mark(char),
    /// A value that is read by hand.
    Value(Kind, Range),
    /// Another type.
    Type(usize),
    /// What another property takes.
    Property(Property),
    /// A function.
    Function(Word, Box<Node>),
    /// One after another.
    All(Vec<Node>),
    /// All in any order.
    AnyOrder(Vec<Node>),
    /// At least one in any order.
    Some(Vec<Node>),
    /// One of them.
    One(Vec<Node>),
    /// Several times, separated by commas if the last is set.
    Times(Box<Node>, u32, u32, bool),
    /// Something that must not be empty.
    Filled(Box<Node>),
}

/// Returns the definition of a type.
pub fn type_node(number: usize) -> &'static Node {
    static ALL: OnceLock<Vec<OnceLock<Node>>> = OnceLock::new();
    let all = ALL.get_or_init(|| TYPES.iter().map(|_| OnceLock::new()).collect());
    all[number].get_or_init(|| read(TYPES[number].1))
}

/// Returns the value read by hand with a name.
fn kind(name: &str) -> Option<Kind> {
    Some(match name {
        "length" => Kind::Length,
        "percentage" => Kind::Percentage,
        "length-percentage" => Kind::LengthPercentage,
        "number" => Kind::Number,
        "integer" => Kind::Integer,
        "angle" => Kind::Angle,
        "time" => Kind::Time,
        "resolution" => Kind::Resolution,
        "flex" => Kind::Flex,
        "frequency" => Kind::Frequency,
        "string" => Kind::Text,
        "url" => Kind::Url,
        "custom-ident" => Kind::CustomIdent,
        "dashed-ident" => Kind::DashedIdent,
        "ident" => Kind::Ident,
        "color" => Kind::Color,
        "position" => Kind::Position,
        "bg-position" => Kind::BackgroundPosition,
        "ratio" => Kind::Ratio,
        "easing-function" => Kind::Easing,
        "transform-origin" => Kind::TransformOrigin,
        "declaration-value" => Kind::Anything,
        "zero" => Kind::Zero,
        _ => return None,
    })
}

/// Reads a definition.
///
/// # Panics
///
/// Panics if it is not valid, which a test makes sure of.
pub fn read(text: &str) -> Node {
    let mut reader = Reader { text, at: 0 };
    let node = reader.one();
    assert!(reader.rest().is_empty(), "{text} at {}", reader.at);
    node
}

/// Reads definitions.
struct Reader<'a> {
    /// The text.
    text: &'a str,
    /// The offset of the next character.
    at: usize,
}

/// Puts parts together, or returns the only one.
fn join(mut parts: Vec<Node>, make: fn(Vec<Node>) -> Node) -> Node {
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        make(parts)
    }
}

impl<'a> Reader<'a> {
    /// Returns what is left without spaces in front.
    fn rest(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        let trimmed = rest.trim_start();
        self.at += rest.len() - trimmed.len();
        trimmed
    }

    /// Takes a text if it is next.
    fn eat(&mut self, text: &str) -> bool {
        let found = self.rest().starts_with(text);
        self.at += if found { text.len() } else { 0 };
        found
    }

    /// Reads parts separated by a mark.
    fn separated(
        &mut self,
        mark: &str,
        inner: fn(&mut Self) -> Node,
        make: fn(Vec<Node>) -> Node,
    ) -> Node {
        let mut parts = vec![inner(self)];
        loop {
            let is_longer = mark == "|" && self.rest().starts_with("||");
            if is_longer || !self.eat(mark) {
                return join(parts, make);
            }
            parts.push(inner(self));
        }
    }

    /// Reads alternatives.
    fn one(&mut self) -> Node {
        self.separated("|", Reader::some, Node::One)
    }

    /// Reads what is separated by `||`.
    fn some(&mut self) -> Node {
        self.separated("||", Reader::any_order, Node::Some)
    }

    /// Reads what is separated by `&&`.
    fn any_order(&mut self) -> Node {
        self.separated("&&", Reader::all, Node::AnyOrder)
    }

    /// Reads what follows one another.
    fn all(&mut self) -> Node {
        let mut parts = Vec::new();
        loop {
            let rest = self.rest();
            if rest.is_empty() || rest.starts_with(['|', '&', ']', ')']) {
                return join(parts, Node::All);
            }
            let part = self.simple();
            parts.push(self.repeated(part));
        }
    }

    /// Reads a number, or `∞` as nothing.
    fn number(&mut self) -> Option<f64> {
        let rest = self.rest();
        let end = rest.find(|c: char| !c.is_ascii_digit() && !"-.∞".contains(c));
        let text = &rest[..end.unwrap_or(rest.len())];
        self.at += text.len();
        text.parse().ok()
    }

    /// Reads how often something is there.
    fn repeated(&mut self, node: Node) -> Node {
        let mut node = node;
        loop {
            let next = self.text[self.at..].chars().next();
            match next {
                Some('?') => {
                    self.at += 1;
                    node = Node::Times(Box::new(node), 0, 1, false);
                }
                Some('*') => {
                    self.at += 1;
                    node = Node::Times(Box::new(node), 0, u32::MAX, false);
                }
                Some('+') => {
                    self.at += 1;
                    node = Node::Times(Box::new(node), 1, u32::MAX, false);
                }
                Some('!') => {
                    self.at += 1;
                    node = Node::Filled(Box::new(node));
                }
                Some('#') => {
                    self.at += 1;
                    let (least, most) = if self.text[self.at..].starts_with('{') {
                        self.count()
                    } else {
                        (1, u32::MAX)
                    };
                    node = Node::Times(Box::new(node), least, most, true);
                }
                Some('{') => {
                    let (least, most) = self.count();
                    node = Node::Times(Box::new(node), least, most, false);
                }
                _ => return node,
            }
        }
    }

    /// Reads a count such as `{1,4}`.
    fn count(&mut self) -> (u32, u32) {
        self.eat("{");
        let least = self.number().unwrap_or(0.0) as u32;
        let most = if self.eat(",") {
            self.number().map_or(u32::MAX, |most| most as u32)
        } else {
            least
        };
        self.eat("}");
        (least, most)
    }

    /// Reads a range such as `[0,∞]`.
    fn range(&mut self) -> Range {
        if !self.eat("[") {
            return Range::ALL;
        }
        let mut bound = |infinite: f64| {
            let number = self.number().unwrap_or(infinite);
            let rest = self.rest();
            let end = rest.find([',', ']']).unwrap_or(0);
            self.at += end + 1;
            number
        };
        let least = bound(f64::NEG_INFINITY);
        Range(least, bound(f64::INFINITY))
    }

    /// Reads a single part.
    fn simple(&mut self) -> Node {
        if self.eat("[") {
            let node = self.one();
            assert!(self.eat("]"), "{} at {}", self.text, self.at);
            return node;
        }
        if self.eat("<'") {
            let rest = self.rest();
            let end = rest.find('\'').expect("quotes are closed");
            self.at += end + 2;
            let property = Property::find(&rest[..end]);
            return Node::Property(property.expect("the property is there"));
        }
        if self.eat("<") {
            let rest = self.rest();
            let end = rest.find([' ', '>']).expect("types are closed");
            let name = &rest[..end];
            self.at += end;
            let range = self.range();
            assert!(self.eat(">"), "{} at {}", self.text, self.at);
            if name == "opentype-tag" {
                return Node::Value(Kind::Text, Range(4.0, 4.0));
            }
            if let Some(kind) = kind(name) {
                return Node::Value(kind, range);
            }
            let place = TYPES.binary_search_by(|(known, _)| (*known).cmp(name));
            return Node::Type(place.unwrap_or_else(|_| panic!("<{name}> is not defined")));
        }
        if self.eat("'") {
            let mark = self.rest().chars().next().expect("quotes are closed");
            self.at += mark.len_utf8() + 1;
            return Node::Mark(mark);
        }
        let rest = self.rest();
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
        let end = end.unwrap_or(rest.len());
        if end == 0 {
            let mark = rest.chars().next().expect("there is something");
            self.at += mark.len_utf8();
            return Node::Mark(mark);
        }
        let name = &rest[..end];
        self.at += end;
        let word = Word::find(name).unwrap_or_else(|| panic!("{name} is no word"));
        if self.text[self.at..].starts_with('(') {
            self.at += 1;
            let inner = self.one();
            assert!(self.eat(")"), "{} at {}", self.text, self.at);
            return Node::Function(word, Box::new(inner));
        }
        Node::Word(word)
    }
}
