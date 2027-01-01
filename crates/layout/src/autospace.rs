//! The space `text-autospace` puts between ideographs and other letters.

use unicode::Category;

use crate::shaping::Shaped;

/// The first character that can be an ideograph. Texts without any from here on
/// get no space.
pub const FIRST: char = '\u{2e80}';

/// What a character is to the spacing around it.
#[derive(Clone, Copy, PartialEq)]
enum Class {
    /// An ideograph or a kana.
    Ideograph,
    /// A letter or number of another script, but not a fullwidth one.
    Letter,
    /// A mark, which belongs to the character before it.
    Mark,
    /// Anything else.
    Other,
}

/// Returns what a character is to the spacing around it.
fn class(c: char) -> Class {
    use Category::{
        DecimalNumber, LetterNumber, LowercaseLetter, ModifierLetter, OtherLetter, OtherNumber,
        TitlecaseLetter, UppercaseLetter,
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
    if is_kana || unicode::script(c).code() == "Hani" && (is_letter || c > '\u{31ff}') {
        Class::Ideograph
    } else if is_letter && !matches!(c, '\u{ff00}'..='\u{ffef}') {
        Class::Letter
    } else {
        Class::Other
    }
}

/// Returns where in a part of a text space follows: for each pair of an
/// ideograph and another letter, the place of the second one, counted from the
/// start of the part. The pair may go on past the end of the part. Characters
/// at places `is_unspaced` reports get no space beside them.
pub fn places(
    text: &str,
    start: usize,
    end: usize,
    is_unspaced: impl Fn(usize) -> bool,
) -> Vec<u32> {
    let mut before = Class::Other;
    let mut is_inside = false;
    let mut places = Vec::new();
    for (at, c) in text[start..].char_indices() {
        let own = if is_unspaced(start + at) {
            Class::Other
        } else {
            class(c)
        };
        if own != Class::Mark {
            let is_pair = matches!(
                (before, own),
                (Class::Ideograph, Class::Letter) | (Class::Letter, Class::Ideograph)
            );
            if is_pair && is_inside {
                places.push(at as u32);
            }
            before = own;
            is_inside = start + at < end;
            if !is_inside {
                break;
            }
        }
    }
    places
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
