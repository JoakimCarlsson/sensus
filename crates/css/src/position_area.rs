//! The keywords of `position-area`: which go together, in which order they are
//! written and what they are computed to.

use crate::word::Word;

/// The axis the keyword of a `position-area` is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    /// The horizontal one.
    Across,
    /// The vertical one.
    Down,
    /// The block one.
    Block,
    /// The inline one.
    Inline,
    /// The block one of the element itself.
    SelfBlock,
    /// The inline one of the element itself.
    SelfInline,
    /// Whichever its place says.
    Either,
    /// Whichever its place says, by the element itself.
    SelfEither,
    /// Both: `center` and `span-all`.
    Both,
}

/// Returns the axis of a keyword, or nothing if it is none of `position-area`.
fn axis(word: Word) -> Option<Axis> {
    let name = word.name();
    let plain = name.strip_prefix("span-").unwrap_or(name);
    Some(match plain {
        "center" => Axis::Both,
        "all" if name == "span-all" => Axis::Both,
        "left" | "right" | "x-start" | "x-end" | "self-x-start" | "self-x-end" => Axis::Across,
        "top" | "bottom" | "y-start" | "y-end" | "self-y-start" | "self-y-end" => Axis::Down,
        "block-start" | "block-end" => Axis::Block,
        "inline-start" | "inline-end" => Axis::Inline,
        "self-block-start" | "self-block-end" => Axis::SelfBlock,
        "self-inline-start" | "self-inline-end" => Axis::SelfInline,
        "start" | "end" => Axis::Either,
        "self-start" | "self-end" => Axis::SelfEither,
        _ => return None,
    })
}

/// Reports whether an axis is the one that is written second.
fn is_second(axis: Axis) -> bool {
    matches!(axis, Axis::Down | Axis::Inline | Axis::SelfInline)
}

/// Reports whether a word is a keyword of `position-area`.
pub fn is_keyword(word: Word) -> bool {
    axis(word).is_some()
}

/// Returns one or two keywords the way `position-area` writes them, or nothing
/// if they do not go together.
pub fn canonical(words: &[Word]) -> Option<Vec<Word>> {
    let &[one, other] = words else {
        return match words {
            [one] if is_keyword(*one) => Some(vec![*one]),
            _ => None,
        };
    };
    let (first, second) = (axis(one)?, axis(other)?);
    match (first, second) {
        (Axis::Both, Axis::Both) if one == other => Some(vec![one]),
        (Axis::Both, Axis::Both) => Some(vec![one, other]),
        (Axis::Either, Axis::Either) | (Axis::SelfEither, Axis::SelfEither) => {
            Some(if one == other {
                vec![one]
            } else {
                vec![one, other]
            })
        }
        (Axis::Both, own) | (own, Axis::Both) => {
            let (word, both) = if first == Axis::Both {
                (other, one)
            } else {
                (one, other)
            };
            if matches!(own, Axis::Either | Axis::SelfEither) {
                Some(vec![one, other])
            } else if both.name() == "span-all" {
                Some(vec![word])
            } else if is_second(own) {
                Some(vec![both, word])
            } else {
                Some(vec![word, both])
            }
        }
        (Axis::Across, Axis::Down)
        | (Axis::Block, Axis::Inline)
        | (Axis::SelfBlock, Axis::SelfInline) => Some(vec![one, other]),
        (Axis::Down, Axis::Across)
        | (Axis::Inline, Axis::Block)
        | (Axis::SelfInline, Axis::SelfBlock) => Some(vec![other, one]),
        _ => None,
    }
}

/// Returns a keyword of a logical axis without the name of the axis.
fn without_axis(word: Word) -> Word {
    let name = word.name().replace("block-", "").replace("inline-", "");
    Word::find(&name).unwrap_or(word)
}

/// Returns a keyword that says nothing about its axis with the name of one.
fn with_axis(word: Word, is_inline: bool) -> Word {
    let part = if is_inline { "inline-" } else { "block-" };
    let name = word.name();
    let name = match name.rfind("start").or_else(|| name.rfind("end")) {
        Some(at) => format!("{}{part}{}", &name[..at], &name[at..]),
        None => return word,
    };
    Word::find(&name).unwrap_or(word)
}

/// Returns what keywords in their written order are computed to. Where both
/// axes are named by the keywords, the names are left out.
pub fn computed(words: &[Word]) -> Vec<Word> {
    let &[one, other] = words else {
        return words.to_vec();
    };
    let (Some(first), Some(second)) = (axis(one), axis(other)) else {
        return words.to_vec();
    };
    let is_logical = |axis| {
        matches!(
            axis,
            Axis::Block | Axis::Inline | Axis::SelfBlock | Axis::SelfInline
        )
    };
    let is_either = |axis| matches!(axis, Axis::Either | Axis::SelfEither);
    if one.name() == "span-all" && is_either(second) {
        return vec![with_axis(other, true)];
    }
    if other.name() == "span-all" && is_either(first) {
        return vec![with_axis(one, false)];
    }
    let shorten = is_logical(first) && is_logical(second)
        || is_logical(first) && second == Axis::Both
        || first == Axis::Both && is_logical(second);
    if !shorten {
        return words.to_vec();
    }
    let short = [without_axis(one), without_axis(other)];
    if short[0] == short[1] {
        vec![short[0]]
    } else {
        short.to_vec()
    }
}
