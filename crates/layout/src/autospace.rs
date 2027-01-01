//! The space `text-autospace` puts between ideographs and other letters.

use css::style::Style;
use css::{Property, Word};
use unicode::Category;

use crate::shaping::{Piece, Shaped};

/// The first character that can be an ideograph. Texts without any from here on
/// get no space.
pub const FIRST: char = '\u{2e80}';

/// Which pairs of characters get space, as `text-autospace` tells.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    /// Whether ideographs beside letters do.
    letters: bool,
    /// Whether ideographs beside digits do.
    digits: bool,
    /// Whether punctuation is as letters are, which it is in Chinese.
    marks: bool,
}

impl Wanted {
    /// Reads the property for a text in a language. Nothing is returned if no
    /// pair gets space.
    pub fn of(style: &Style, language: &str) -> Option<Wanted> {
        let value = style.get(Property::TEXT_AUTOSPACE);
        if value.is(Word::NO_AUTOSPACE) {
            return None;
        }
        let has = |word: Word| value.items().iter().any(|item| item.is(word));
        let names_none = ![
            Word::IDEOGRAPH_ALPHA,
            Word::IDEOGRAPH_NUMERIC,
            Word::PUNCTUATION,
        ]
        .into_iter()
        .any(has);
        let main = language.split('-').next().unwrap_or("");
        let made = Wanted {
            letters: names_none || has(Word::IDEOGRAPH_ALPHA),
            digits: names_none || has(Word::IDEOGRAPH_NUMERIC),
            marks: matches!(main, "zh" | "yue" | "cmn"),
        };
        (made.letters || made.digits).then_some(made)
    }

    /// Reports whether an ideograph beside a character gets space.
    fn takes(self, other: Class) -> bool {
        match other {
            Class::Letter => self.letters,
            Class::Digit => self.digits,
            Class::Sign => self.letters && self.marks,
            _ => false,
        }
    }
}

/// What a character is to the spacing around it.
#[derive(Clone, Copy, PartialEq)]
enum Class {
    /// An ideograph or a kana.
    Ideograph,
    /// A letter of another script, but not a fullwidth one.
    Letter,
    /// A digit.
    Digit,
    /// Punctuation that can be part of a word or number of another script.
    Sign,
    /// A mark, which belongs to the character before it.
    Mark,
    /// Anything else.
    Other,
}

/// Returns what a character is to the spacing around it.
fn class(c: char) -> Class {
    use Category::{
        DecimalNumber, LetterNumber, LowercaseLetter, ModifierLetter, OtherLetter, OtherNumber,
        OtherPunctuation, TitlecaseLetter, UppercaseLetter,
    };
    let category = unicode::category(c);
    if category.is_mark() {
        return Class::Mark;
    }
    let is_letter = matches!(
        category,
        UppercaseLetter
            | LowercaseLetter
            | TitlecaseLetter
            | ModifierLetter
            | OtherLetter
            | DecimalNumber
            | LetterNumber
            | OtherNumber
    );
    let is_kana = matches!(c, '\u{3041}'..='\u{30ff}' | '\u{31c0}'..='\u{31ff}')
        && (is_letter || category == Category::OtherSymbol);
    let is_sign = category == OtherPunctuation
        && c < '\u{2000}'
        && !matches!(c, '"' | '\'' | '*' | '/' | '\u{b7}');
    if is_kana || unicode::script(c).code() == "Hani" && (is_letter || c > '\u{31ff}') {
        Class::Ideograph
    } else if matches!(c, '\u{ff00}'..='\u{ffef}') {
        Class::Other
    } else if category == DecimalNumber {
        Class::Digit
    } else if is_letter {
        Class::Letter
    } else if is_sign {
        Class::Sign
    } else {
        Class::Other
    }
}

/// Returns where in a part of a text space follows: for each pair of an
/// ideograph and another letter, the place of the second one, counted from the
/// start of the part. The pair may go on past the end of the part, or have its
/// first letter before the start if only marks on that are in the part.
/// Characters at places `is_unspaced` reports get no space beside them.
pub fn places(
    text: &str,
    (start, end): (usize, usize),
    wanted: Wanted,
    is_unspaced: impl Fn(usize) -> bool,
) -> Vec<u32> {
    let class_at = |at: usize, c: char| match is_unspaced(at) {
        true => Class::Other,
        false => class(c),
    };
    let starts_with_mark = text[start..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_ascii() && class(c) == Class::Mark);
    let mut before = Class::Other;
    if starts_with_mark {
        let earlier = text[..start].char_indices().rev();
        let mut found = earlier.map(|(at, c)| class_at(at, c));
        before = found.find(|own| *own != Class::Mark).unwrap_or(before);
    }
    let mut is_inside = false;
    let mut places = Vec::new();
    for (at, c) in text[start..].char_indices() {
        let own = class_at(start + at, c);
        if own != Class::Mark {
            let is_pair = before == Class::Ideograph && wanted.takes(own)
                || own == Class::Ideograph && wanted.takes(before);
            if is_pair && is_inside {
                places.push(at as u32);
            }
            before = own;
        }
        is_inside = start + at < end;
        if !is_inside {
            break;
        }
    }
    places
}

/// Widens the first glyph of a shaped text that runs to the right by an amount
/// that is before it.
pub fn apply_before(shaped: &mut Shaped, amount: f32) {
    let first = shaped.pieces.first_mut();
    let Some((piece, glyph)) = first.and_then(|piece| {
        let Piece { glyphs, width, .. } = piece;
        glyphs.first_mut().map(|glyph| (width, glyph))
    }) else {
        return;
    };
    glyph.advance += amount;
    glyph.x += amount;
    *piece += amount;
    shaped.width += amount;
}

/// Widens the glyph before each place of a shaped text by an amount.
/// `is_reversed` says that glyphs are in the order opposite to the text.
pub fn apply(shaped: &mut Shaped, places: &[u32], amount: f32, is_reversed: bool) {
    for place in places {
        let glyphs = shaped
            .pieces
            .iter_mut()
            .enumerate()
            .flat_map(|(piece, own)| own.glyphs.iter().map(move |glyph| (piece, glyph)));
        let before = glyphs
            .enumerate()
            .filter(|(_, (_, glyph))| glyph.cluster < *place)
            .max_by_key(|(order, (_, glyph))| {
                let order = *order as isize;
                (glyph.cluster, if is_reversed { -order } else { order })
            })
            .map(|(_, (piece, glyph))| (piece, glyph.cluster));
        let Some((piece, cluster)) = before else {
            continue;
        };
        let own = &mut shaped.pieces[piece];
        let mut found = own
            .glyphs
            .iter_mut()
            .filter(|glyph| glyph.cluster == cluster);
        let glyph = if is_reversed {
            found.next()
        } else {
            found.last()
        };
        if let Some(glyph) = glyph {
            glyph.advance += amount;
            if is_reversed {
                glyph.x += amount;
            }
            own.width += amount;
            shaped.width += amount;
        }
    }
}
