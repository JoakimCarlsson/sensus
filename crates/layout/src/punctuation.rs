//! `text-spacing-trim`: fullwidth punctuation beside other punctuation takes
//! half its width, as the `halt` and `vhal` features of the font have it.

use crate::shaping::{Piece, Shaped};
use font::{Feature, Glyph, Request};
use unicode::{Category, Script, category};

/// What punctuation is to its neighbours.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    /// A mark with its ink in the second half.
    Open,
    /// A mark with its ink in the first half.
    Close,
    /// A mark with its ink in the middle, or the ideographic space.
    Middle,
    /// A dot or colon, whose ink is where the font of its language has it.
    Unknown,
}

/// Returns the class of a character, or nothing if it is no fullwidth
/// punctuation.
fn class_of(c: char) -> Option<Class> {
    Some(match c {
        '\u{2018}' | '\u{201c}' | '\u{3008}' | '\u{300a}' | '\u{300c}' | '\u{300e}'
        | '\u{3010}' | '\u{3014}' | '\u{3016}' | '\u{3018}' | '\u{301a}' | '\u{301d}'
        | '\u{ff08}' | '\u{ff3b}' | '\u{ff5b}' | '\u{ff5f}' => Class::Open,
        '\u{2019}' | '\u{201d}' | '\u{3009}' | '\u{300b}' | '\u{300d}' | '\u{300f}'
        | '\u{3011}' | '\u{3015}' | '\u{3017}' | '\u{3019}' | '\u{301b}' | '\u{301e}'
        | '\u{301f}' | '\u{ff09}' | '\u{ff3d}' | '\u{ff5d}' | '\u{ff60}' => Class::Close,
        '\u{3000}' | '\u{30fb}' => Class::Middle,
        '\u{3001}' | '\u{3002}' | '\u{ff0c}' | '\u{ff0e}' | '\u{ff1a}' | '\u{ff1b}' => {
            Class::Unknown
        }
        _ => return None,
    })
}

/// Reports whether a text may have punctuation to trim.
pub(crate) fn may_trim(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(|c| class_of(c).is_some())
}

/// How a glyph changes when it takes half its width, in pixels.
#[derive(Clone, Copy)]
struct Half {
    /// What is added to its advance.
    advance: f32,
    /// How far it moves to the right.
    x: f32,
    /// How far it moves up.
    y: f32,
}

/// A fullwidth punctuation mark of a text.
#[derive(Clone, Copy)]
struct Mark {
    /// What it is.
    class: Class,
    /// Where its glyph is: the piece and the place in it.
    place: (usize, usize),
    /// What takes half of it away.
    half: Half,
    /// Whether it still has its whole width.
    is_full: bool,
}

/// Returns the piece and the place in it of the glyph for the character at a
/// byte. Glyphs are mostly in the order of the text, so that it is looked for
/// by halves before all of them are gone through.
pub(crate) fn place_of(shaped: &Shaped, at: usize) -> Option<(usize, usize)> {
    let at = at as u32;
    let starts_before = |piece: &Piece| piece.glyphs.first().is_none_or(|own| own.cluster <= at);
    let piece = shaped.pieces.partition_point(starts_before);
    let guess = piece.checked_sub(1).and_then(|piece| {
        let glyphs = &shaped.pieces[piece].glyphs;
        let number = glyphs.partition_point(|own| own.cluster < at);
        let is_found = glyphs.get(number).is_some_and(|own| own.cluster == at);
        is_found.then_some((piece, number))
    });
    guess.or_else(|| {
        let mut pieces = shaped.pieces.iter().enumerate();
        pieces.find_map(|(piece, own)| {
            let number = own.glyphs.iter().position(|own| own.cluster == at)?;
            Some((piece, number))
        })
    })
}

/// Returns the mark a character at a byte is, if its font can make it half as
/// wide.
fn mark_at(shaped: &Shaped, c: char, at: usize, language: &str, script: Script) -> Option<Mark> {
    let class = class_of(c)?;
    let (piece, number) = place_of(shaped, at)?;
    let own = &shaped.pieces[piece];
    let is_sized =
        own.used.features.iter().any(|feature| {
            feature.value != 0 && matches!(&feature.tag, b"pwid" | b"palt" | b"vpal")
        });
    if is_sized {
        return None;
    }
    let tag = if own.is_upright { *b"vhal" } else { *b"halt" };
    let shape = |features: &[Feature]| -> Option<Glyph> {
        let request = Request {
            joins: (false, false),
            script,
            language,
            is_reversed: false,
            is_vertical: own.is_upright,
            features,
        };
        let mut buffer = [0; 4];
        own.used
            .font
            .shape(c.encode_utf8(&mut buffer), &request)
            .into_iter()
            .next()
    };
    let full = shape(&own.used.features)?;
    let mut features = own.used.features.clone();
    features.push(Feature { tag, value: 1 });
    let less = shape(&features)?;
    let scale = own.size / own.used.font.face.units;
    let half = Half {
        advance: (less.advance - full.advance) * scale,
        x: (less.x - full.x) * scale,
        y: (less.y - full.y) * scale,
    };
    let is_full = own.glyphs[number].advance >= full.advance * scale - 1.0;
    if half.advance >= 0.0 && class != Class::Middle {
        return None;
    }
    let moved = if own.is_upright { -half.y } else { half.x };
    let class = match class {
        Class::Unknown if moved.abs() < 0.5 => Class::Close,
        Class::Unknown if moved > half.advance * 0.75 => Class::Middle,
        other => other,
    };
    Some(Mark {
        class,
        place: (piece, number),
        half,
        is_full,
    })
}

/// Makes a mark take half its width.
fn halve(shaped: &mut Shaped, mark: Mark) {
    let piece = &mut shaped.pieces[mark.place.0];
    let glyph = &mut piece.glyphs[mark.place.1];
    glyph.advance += mark.half.advance;
    glyph.x += mark.half.x;
    glyph.y += mark.half.y;
    piece.width += mark.half.advance;
    shaped.width += mark.half.advance;
}

/// Trims all punctuation of a shaped text.
pub(crate) fn trim_all(shaped: &mut Shaped, text: &str, language: &str, script: Script) {
    for (at, c) in text.char_indices() {
        let mark = mark_at(shaped, c, at, language, script).filter(|mark| mark.is_full);
        if let Some(mark) = mark.filter(|_| c != '\u{3000}') {
            halve(shaped, mark);
        }
    }
}

/// Trims the punctuation of a shaped text that stands beside other
/// punctuation: a closing mark before a closing or middle one, and an opening
/// mark after any of the three. A narrow bracket counts as a neighbour too: one
/// that closes after a closing mark, and one that opens before an opening one.
pub(crate) fn trim_pairs(shaped: &mut Shaped, text: &str, language: &str, script: Script) {
    let mut before: Option<Mark> = None;
    let mut last = None;
    for (at, c) in text.char_indices() {
        let next = mark_at(shaped, c, at, language, script).filter(|mark| mark.is_full);
        let is = |c: char, wanted: Category| class_of(c).is_none() && category(c) == wanted;
        match (before, next) {
            (Some(first), Some(second)) => match (first.class, second.class) {
                (Class::Close, Class::Close | Class::Middle) => halve(shaped, first),
                (Class::Open | Class::Middle | Class::Close, Class::Open) => halve(shaped, second),
                _ => {}
            },
            (Some(first), None) if first.class == Class::Close => {
                let is_narrow_quote = class_of(c) == Some(Class::Close);
                if is(c, Category::ClosePunctuation) || is_narrow_quote {
                    halve(shaped, first);
                }
            }
            (None, Some(second)) if second.class == Class::Open => {
                let is_open = |last: char| {
                    is(last, Category::OpenPunctuation) || class_of(last) == Some(Class::Open)
                };
                if last.is_some_and(is_open) {
                    halve(shaped, second);
                }
            }
            _ => {}
        }
        before = next;
        last = Some(c);
    }
}

/// Returns how much narrower the opening mark at the start of a line, or the
/// closing mark at its end if `is_end`, may be. `c` is the character at byte
/// `at` of a shaped text. Nothing is returned for other characters, for a
/// mark that is already half as wide or for a font that cannot make it so.
pub(crate) fn edge_half(
    shaped: &Shaped,
    c: char,
    at: usize,
    is_end: bool,
    language: &str,
) -> Option<f32> {
    let mark = mark_at(shaped, c, at, language, unicode::script('\u{56fd}'))?;
    let wanted = if is_end { Class::Close } else { Class::Open };
    (mark.class == wanted && mark.is_full).then_some(-mark.half.advance)
}

/// Returns how much wider an opening mark at the start of a line is made
/// again, if it was trimmed for the mark before it, which `before` is and which
/// is on the line above.
pub(crate) fn edge_restore(
    shaped: &Shaped,
    before: char,
    c: char,
    at: usize,
    language: &str,
) -> Option<f32> {
    class_of(before)?;
    let mark = mark_at(shaped, c, at, language, unicode::script('\u{56fd}'))?;
    (mark.class == Class::Open && !mark.is_full).then_some(-mark.half.advance)
}

/// Trims a pair of marks of which the first ends one shaped text and the
/// second starts the next one, each given with its character and the byte it
/// is at. Returns the first or the second text trimmed, and whether it is the
/// first, if one of them changes.
pub(crate) fn trim_across(
    first: (&Shaped, char, usize),
    second: (&Shaped, char, usize),
    language: &str,
) -> Option<(bool, Shaped)> {
    let han = unicode::script('国');
    let read = |(shaped, c, at): (&Shaped, char, usize)| {
        let mark = mark_at(shaped, c, at, language, han);
        let class = mark.map_or_else(|| class_of(c), |mark| Some(mark.class));
        class.map(|class| (class, mark))
    };
    let (one, two) = (read(first)?, read(second)?);
    let (is_first, shaped, mark) = match (one.0, two.0) {
        (Class::Close, Class::Close | Class::Middle) => {
            (true, first.0, one.1.filter(|mark| mark.is_full)?)
        }
        (Class::Open | Class::Middle | Class::Close, Class::Open) => {
            (false, second.0, two.1.filter(|mark| mark.is_full)?)
        }
        _ => return None,
    };
    let mut shaped = shaped.clone();
    halve(&mut shaped, mark);
    Some((is_first, shaped))
}
