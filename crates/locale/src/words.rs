//! Lists, and times as people tell them from now.

use crate::data::Table;
use crate::negotiate::folder;
use crate::number::{
    Amount, Digits, Formatter, Grouping, Kind, Notation, Options, SignDisplay, Width,
};
use crate::part::{Part, fill};
use crate::plural::Rules;
use crate::tag::Tag;
use std::rc::Rc;

/// Writes lists for a language.
pub struct ListFormatter {
    /// The patterns.
    table: Rc<Table>,
    /// What the names of the patterns start with.
    prefix: String,
    /// The language.
    language: String,
}

/// Reports whether a Spanish word starts with the sound of the word before it.
fn starts_like(language: &str, pattern: &str, word: &str) -> Option<&'static str> {
    let word = word.to_lowercase();
    let starts = |all: &[&str]| all.iter().any(|start| word.starts_with(start));
    match (language, pattern) {
        ("es", "{0} y {1}") if starts(&["i", "í", "hi", "hí"]) && !starts(&["hia", "hie"]) => {
            Some("{0} e {1}")
        }
        ("es", "{0} o {1}") if starts(&["o", "ó", "ho", "hó", "8"]) => Some("{0} u {1}"),
        ("es", "{0} o {1}") if word == "11" || starts(&["11 "]) => Some("{0} u {1}"),
        ("he", "{0} ו{1}") if !starts(&["א"]) => {
            let is_hebrew = |c: char| ('\u{5d0}'..='\u{5ea}').contains(&c);
            let is_own = word.chars().next().is_some_and(is_hebrew);
            (!is_own).then_some("{0} ו-{1}")
        }
        _ => None,
    }
}

impl ListFormatter {
    /// Prepares to write lists of a kind: `standard`, `or` or `unit`.
    pub fn new(tag: &Tag, kind: &str, width: Width) -> ListFormatter {
        ListFormatter {
            table: Table::load("words", &folder(tag)),
            prefix: format!("list/{kind}/{}", width.name()),
            language: tag.language.clone(),
        }
    }

    /// Joins the parts of two pieces with a pattern.
    fn join(&self, place: &str, before: Vec<Part>, after: Vec<Part>) -> Vec<Part> {
        let pattern = self.table.get(&format!("{}/{place}", self.prefix));
        let pattern = pattern.unwrap_or("{0}, {1}");
        let next = after.first().map_or("", |part| &part.text);
        let pattern = match place {
            "2" | "end" => starts_like(&self.language, pattern, next).unwrap_or(pattern),
            _ => pattern,
        };
        let mut pieces = [Some(before), Some(after)];
        fill(pattern, |slot| {
            let piece = pieces.get_mut(slot).and_then(Option::take);
            piece.unwrap_or_default()
        })
    }

    /// Writes a list, of whose items some parts are known already.
    pub fn format(&self, mut items: Vec<Vec<Part>>) -> Vec<Part> {
        let count = items.len();
        let Some(mut result) = items.pop() else {
            return Vec::new();
        };
        let mut place = if count == 2 { "2" } else { "end" };
        while let Some(item) = items.pop() {
            if items.is_empty() && count > 2 {
                place = "start";
            }
            result = self.join(place, item, result);
            place = "middle";
        }
        result
    }
}

/// Writes how far times are from now.
pub struct RelativeFormatter {
    /// The names.
    table: Rc<Table>,
    /// What writes numbers.
    numbers: Formatter,
    /// Which form goes with a number.
    rules: Rules,
    /// How long names are.
    width: Width,
    /// Whether words such as yesterday are used.
    has_words: bool,
}

impl RelativeFormatter {
    /// Prepares to write times with the digits of a numbering system.
    pub fn new(tag: &Tag, system: &str, width: Width, has_words: bool) -> RelativeFormatter {
        let options = Options {
            kind: Kind::Plain,
            notation: Notation::Standard,
            digits: Digits::default(),
            grouping: Grouping::Auto,
            sign: SignDisplay::Auto,
        };
        RelativeFormatter {
            table: Table::load("words", &folder(tag)),
            numbers: Formatter::new(tag, system, options),
            rules: Rules::new(tag, false),
            width,
            has_words,
        }
    }

    /// Writes how far a number of a unit is away. Parts of the number have a
    /// kind other than `literal`.
    pub fn format(&self, value: f64, unit: &str) -> Vec<Part> {
        let key = format!("relative/{unit}/{}", self.width.name());
        if self.has_words
            && let Some(word) = self.table.get(&format!("{key}/{}", value + 0.0))
        {
            return vec![Part::new("literal", word)];
        }
        let amount = Amount::from(value.abs());
        let side = if value.is_sign_negative() {
            "past"
        } else {
            "future"
        };
        let form = self.numbers.plural(&amount, self.rules).name();
        let get = |form: &str| self.table.get(&format!("{key}/{side}/{form}"));
        let pattern = get(form).or_else(|| get("other")).unwrap_or("{0}");
        fill(pattern, |_| self.numbers.format(&amount))
    }
}
