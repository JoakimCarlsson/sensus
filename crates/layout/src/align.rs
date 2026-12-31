//! Sharing out the room that is left around and between things.

use crate::geometry::Len;
use css::value::Value;
use css::{Property, Word};

/// Where something is put in a room.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Placement {
    /// The place, such as `center`.
    pub word: Word,
    /// Whether it must not stick out at the start, if that is said.
    pub is_safe: Option<bool>,
    /// Whether the last base line is meant.
    pub is_last: bool,
}

/// Reads a value such as `safe center` or `last baseline`.
pub fn read(value: &Value) -> Placement {
    let mut made = Placement {
        word: Word::NORMAL,
        is_safe: None,
        is_last: false,
    };
    for word in value.items().iter().filter_map(Value::word) {
        match word {
            Word::SAFE => made.is_safe = Some(true),
            Word::UNSAFE => made.is_safe = Some(false),
            Word::LAST => made.is_last = true,
            Word::FIRST | Word::LEGACY => {}
            other => made.word = other,
        }
    }
    made
}

/// Returns where an item that is in the flow is put: what it says itself or
/// what the box around it says for all. `anchor-center` is `center` there.
pub fn of_item(
    own: &css::style::Style,
    around: &css::style::Style,
    names: (Property, Property),
) -> Placement {
    let mut made = read(own.get(names.0));
    if made.word == Word::AUTO {
        made = read(around.get(names.1));
    }
    if made.word == Word::ANCHOR_CENTER {
        made.word = Word::CENTER;
    }
    made
}

/// How things are put one after the other.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Spread {
    /// The room before the first.
    pub before: Len,
    /// The room added between two.
    pub between: Len,
    /// What is left over because the room cannot be shared evenly.
    pub rest: i32,
}

impl Spread {
    /// Returns the room added after one of the things.
    pub fn after(&self, at: usize) -> Len {
        let more = i32::from((at as i32) < self.rest);
        self.between + Len(more)
    }
}

/// Shares out the room for a number of things. `is_turned` tells whether the
/// first is at the end of the writing direction, and `is_left` whether it is at
/// the left, or nothing if they do not follow each other along lines.
pub fn spread(
    own: Placement,
    free: Len,
    count: usize,
    is_turned: bool,
    is_left: Option<bool>,
) -> Spread {
    let count = count as i32;
    let shared = |parts: i32| (Len(free.0 / parts), free.0 % parts);
    let is_open = free > Len::ZERO;
    let mut made = Spread::default();
    let place = match own.word {
        Word::SPACE_BETWEEN if is_open && count > 1 => {
            (made.between, made.rest) = shared(count - 1);
            return made;
        }
        Word::SPACE_AROUND if is_open && count > 0 => {
            made.between = Len(free.0 / count);
            made.before = made.between.half();
            return made;
        }
        Word::SPACE_EVENLY if is_open && count > 0 => {
            made.between = Len(free.0 / (count + 1));
            made.before = made.between;
            return made;
        }
        Word::SPACE_BETWEEN | Word::SPACE_AROUND | Word::SPACE_EVENLY if !is_open => Len::ZERO,
        Word::SPACE_AROUND | Word::SPACE_EVENLY | Word::CENTER => free.half(),
        Word::FLEX_END => free,
        Word::START | Word::SELF_START if is_turned => free,
        Word::END | Word::SELF_END if !is_turned => free,
        Word::LEFT if is_left == Some(false) => free,
        Word::RIGHT if is_left == Some(true) => free,
        Word::LEFT | Word::RIGHT if is_left.is_none() && is_turned => free,
        _ => Len::ZERO,
    };
    made.before = if own.is_safe == Some(true) && !is_open {
        if is_turned { free } else { Len::ZERO }
    } else {
        place
    };
    made
}
