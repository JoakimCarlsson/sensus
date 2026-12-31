//! The keywords of `position-area`: which go together, in which order they are
//! written and what they are computed to.

use crate::property::Flow;
use crate::value::Value;
use crate::word::Word;

/// The cells of `position-area` in one direction, as the first line and the
/// last of the four around the containing block and the anchor.
pub type Cells = (u8, u8);

/// Reports whether the first edge of a direction is at the right, with `is_x`,
/// or at the bottom.
pub fn is_reversed(flow: Flow, is_x: bool) -> bool {
    match (flow.is_vertical, is_x) {
        (true, true) => flow.is_flipped,
        (false, true) | (true, false) => flow.is_reversed,
        (false, false) => false,
    }
}

/// Reads the value of `position-area` as cells across and down, for a holder
/// whose lines run as `around` says and a box whose lines run as `own` says,
/// which is what `self-` words go by. Returns nothing for `none`.
pub fn cells(items: &[Value], around: Flow, own: Flow) -> Option<[Cells; 2]> {
    let mut words = items.iter().filter_map(Value::word).map(|word| {
        let name = word.name();
        let is_self = name.contains("self-");
        let flow = if is_self { own } else { around };
        let name = name.strip_prefix("self-").unwrap_or(name);
        let (is_span, name) = match name.strip_prefix("span-") {
            Some(rest) => (true, rest.strip_prefix("self-").unwrap_or(rest)),
            None => (false, name),
        };
        let (axis, side) = match name {
            "left" | "right" => (Some(0), name),
            "top" | "bottom" => (Some(1), name),
            "x-start" => (Some(0), "start"),
            "x-end" => (Some(0), "end"),
            "y-start" => (Some(1), "start"),
            "y-end" => (Some(1), "end"),
            "block-start" => (Some(usize::from(!flow.is_vertical)), "start"),
            "block-end" => (Some(usize::from(!flow.is_vertical)), "end"),
            "inline-start" => (Some(usize::from(flow.is_vertical)), "start"),
            "inline-end" => (Some(usize::from(flow.is_vertical)), "end"),
            other => (None, other),
        };
        (axis, is_span, side, flow)
    });
    let first = words.next()?;
    let second = words.next();
    if first.2 == "none" {
        return None;
    }
    let cells = |axis: usize, (_, is_span, side, flow): (Option<usize>, bool, &str, Flow)| {
        let low: Cells = if is_span { (0, 2) } else { (0, 1) };
        let high: Cells = if is_span { (1, 3) } else { (2, 3) };
        match side {
            "left" | "top" => low,
            "right" | "bottom" => high,
            "start" if is_reversed(flow, axis == 0) => high,
            "start" => low,
            "end" if is_reversed(flow, axis == 0) => low,
            "end" => high,
            "center" => (1, 2),
            _ => (0, 3),
        }
    };
    let block = usize::from(!first.3.is_vertical);
    let inline = usize::from(first.3.is_vertical);
    let mut made = [(0, 3); 2];
    match second {
        Some(second) => {
            let one = first
                .0
                .or_else(|| second.0.map(|axis| 1 - axis))
                .unwrap_or(block);
            made[one] = cells(one, first);
            made[1 - one] = cells(1 - one, second);
        }
        None => match first.0 {
            Some(axis) => made[axis] = cells(axis, first),
            None => {
                made[block] = cells(block, first);
                made[inline] = cells(inline, first);
            }
        },
    }
    Some(made)
}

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
