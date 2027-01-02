//! Source of values with parts that are only known for an element, and what
//! follows from it alone, which is found out once.

use crate::function::{has_call, is_dashed_name};
use crate::parse::{self, Piece, split};
use crate::property::Property;
use crate::substitute::is_replaced;
use crate::token::Token;
use crate::value::Value;
use dom::Atom;
use std::cell::{OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;

/// How many results of reading one source are kept.
const MOST_READ: usize = 8;

/// Values that were read, by their longhands.
pub type Found = Rc<[(Property, Value)]>;

/// What a text with values in place of functions was read as for a property:
/// nothing if it is not valid.
type Reading = (Property, Box<str>, Option<Found>);

/// A part of a source.
#[derive(Clone, Debug)]
pub enum Part {
    /// Text that stays as it is.
    Text(Range<usize>),
    /// The value of a property of the page, and the text that is used without
    /// one.
    Custom(Atom, Option<Range<usize>>),
}

/// Source with parts that are only known for an element, such as `var()`.
#[derive(Clone, Debug)]
pub struct Raw {
    /// The source.
    pub text: String,
    /// What addresses in it are relative to.
    pub base: String,
    /// Whether anything in it is replaced.
    is_replaced: OnceCell<bool>,
    /// Whether the result can differ between elements that share their parent
    /// and rules.
    is_of_element: OnceCell<bool>,
    /// The source to share with others.
    shared: OnceCell<Rc<str>>,
    /// Its parts, or nothing if it has others than [`Part`] knows.
    parts: OnceCell<Option<Box<[Part]>>>,
    /// What it was read as last.
    readings: RefCell<Vec<Reading>>,
}

impl PartialEq for Raw {
    fn eq(&self, other: &Raw) -> bool {
        self.text == other.text && self.base == other.base
    }
}

impl Eq for Raw {}

impl Raw {
    /// Keeps a source with what addresses in it are relative to.
    pub fn new(text: String, base: String) -> Raw {
        Raw {
            text,
            base,
            is_replaced: OnceCell::new(),
            is_of_element: OnceCell::new(),
            shared: OnceCell::new(),
            parts: OnceCell::new(),
            readings: RefCell::default(),
        }
    }

    /// Reports whether anything in it is replaced.
    pub fn needs_element(&self) -> bool {
        *self
            .is_replaced
            .get_or_init(|| parse::needs_element(&split(&self.text)) == Some(true))
    }

    /// Reports whether the result can differ between elements that share their
    /// parent and rules.
    pub fn is_of_element(&self) -> bool {
        *self.is_of_element.get_or_init(|| {
            let text = &self.text;
            text.contains("attr(") || text.contains("sibling-") || has_call(text)
        })
    }

    /// Returns the source to share with others.
    pub fn shared(&self) -> Rc<str> {
        self.shared
            .get_or_init(|| self.text.as_str().into())
            .clone()
    }

    /// Returns its parts, or nothing if it has others than [`Part`] knows.
    pub fn parts(&self) -> Option<&[Part]> {
        self.parts
            .get_or_init(|| parts_of(&self.text, &split(&self.text)))
            .as_deref()
    }

    /// Reads the text it became as the value of a property. Returns nothing if
    /// that is not valid.
    pub fn read(&self, property: Property, text: &str) -> Option<Found> {
        let mut readings = self.readings.borrow_mut();
        let known = readings
            .iter()
            .find(|(own, known, _)| *own == property && **known == *text);
        if let Some((_, _, found)) = known {
            return found.clone();
        }
        let context = parse::Context {
            base: &self.base,
            is_quirky: false,
        };
        let mut found = Vec::new();
        let is_valid = parse::parse(property, text, context, &mut found);
        let found: Option<Found> = is_valid.then(|| found.into());
        if readings.len() == MOST_READ {
            readings.remove(0);
        }
        readings.push((property, text.into(), found.clone()));
        found
    }
}

/// Splits a source into its parts. Returns nothing if anything but `var()` with
/// a plain name is replaced in it.
fn parts_of(text: &str, pieces: &[Piece]) -> Option<Box<[Part]>> {
    let start_of = |at: usize| pieces.get(at).map_or(text.len(), |piece| piece.start);
    let mut parts = Vec::new();
    let (mut from, mut at) = (0, 0);
    while at < pieces.len() {
        let name = match &pieces[at].token {
            Token::Function(name) if is_replaced(name) => name,
            _ => {
                at += 1;
                continue;
            }
        };
        if !name.eq_ignore_ascii_case("var") {
            return None;
        }
        parts.push(Part::Text(from..pieces[at].start));
        let first = at + 1;
        let (mut level, mut comma) = (1, None);
        at = first;
        while at < pieces.len() {
            match pieces[at].token {
                Token::Function(_) | Token::ParenOpen => level += 1,
                Token::SquareOpen | Token::CurlyOpen if comma.is_none() => return None,
                Token::ParenClose => level -= 1,
                Token::Comma if level == 1 && comma.is_none() => comma = Some(at),
                _ => {}
            }
            if level == 0 {
                break;
            }
            at += 1;
        }
        let mut words = pieces[first..comma.unwrap_or(at)]
            .iter()
            .filter(|piece| piece.token != Token::Whitespace);
        let (Some(Token::Ident(own)), None) =
            (words.next().map(|piece| &piece.token), words.next())
        else {
            return None;
        };
        if !is_dashed_name(own) {
            return None;
        }
        let other = comma.map(|comma| start_of(comma) + 1..start_of(at));
        parts.push(Part::Custom(Atom::new(own), other));
        at += 1;
        from = start_of(at);
    }
    parts.push(Part::Text(from..text.len()));
    Some(parts.into())
}
