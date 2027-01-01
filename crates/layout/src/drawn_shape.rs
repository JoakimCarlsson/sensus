//! The outline of `shape()`, whose commands are those of a path written with
//! values of CSS.

use crate::shape::place;
use css::Word;
use css::value::{Function, Value};
use paint::{Outline, Rule};
use std::fmt::Write;

/// Where the path is while commands are read.
#[derive(Clone, Copy, Default)]
struct Pen {
    /// The point it is at.
    at: (f64, f64),
    /// Where the part that is drawn now began.
    start: (f64, f64),
}

/// Returns the point after `to` or `by`.
fn target(items: &[Value], is_by: bool, pen: &Pen, size: (f64, f64)) -> (f64, f64) {
    let (x, y) = place(items, size);
    if is_by {
        (pen.at.0 + x, pen.at.1 + y)
    } else {
        (x, y)
    }
}

/// Returns a control point, which is told from the start or end of its part or
/// from the corner of the box.
fn control(
    items: &[Value],
    is_by: bool,
    pen: &Pen,
    end: (f64, f64),
    size: (f64, f64),
) -> Option<(f64, f64)> {
    let from = items.iter().position(|item| item.is(Word::FROM));
    let (own, base) = match from {
        Some(at) => (&items[..at], items.get(at + 1)?.word()?),
        None if is_by => (items, Word::START),
        None => (items, Word::ORIGIN),
    };
    let base = match base {
        Word::START => pen.at,
        Word::END => end,
        _ => (0.0, 0.0),
    };
    let (x, y) = place(own, size);
    Some((base.0 + x, base.1 + y))
}

/// Returns where `hline` or `vline` leads along its direction.
fn along(value: &Value, is_by: bool, at: f64, whole: f64) -> Option<f64> {
    let own = match value.word() {
        Some(Word::LEFT | Word::TOP | Word::X_START | Word::Y_START) => 0.0,
        Some(Word::CENTER) => whole / 2.0,
        Some(Word::RIGHT | Word::BOTTOM | Word::X_END | Word::Y_END) => whole,
        _ => value.resolve(whole)?,
    };
    Some(if is_by { at + own } else { own })
}

/// Adds the `A` command for `arc`.
fn arc(
    out: &mut String,
    rest: &[Value],
    end: (f64, f64),
    (width, height): (f64, f64),
) -> Option<()> {
    let flag = |word: Word| u8::from(rest.iter().any(|item| item.is(word)));
    let angle = rest
        .iter()
        .position(|item| item.is(Word::ROTATE))
        .and_then(|at| rest.get(at + 1))
        .and_then(Value::canonical)
        .unwrap_or(0.0);
    let radii: Vec<&Value> = rest
        .iter()
        .take_while(|item| item.word().is_none())
        .collect();
    let (rx, ry) = match radii[..] {
        [one] => {
            let own = one.resolve(width.hypot(height) / std::f64::consts::SQRT_2)?;
            (own, own)
        }
        [one, other, ..] => (one.resolve(width)?, other.resolve(height)?),
        [] => return None,
    };
    let _ = write!(
        out,
        "A{} {} {angle} {} {} {} {}",
        rx.abs(),
        ry.abs(),
        flag(Word::LARGE),
        flag(Word::CW),
        end.0,
        end.1
    );
    Some(())
}

/// Adds the command of a path that one command of `shape()` stands for.
fn command(out: &mut String, part: &[Value], pen: &mut Pen, size: (f64, f64)) -> Option<()> {
    let name = part.first()?.word()?;
    if name == Word::CLOSE {
        out.push('Z');
        pen.at = pen.start;
        return Some(());
    }
    let is_by = part.get(1)?.is(Word::BY);
    let rest = &part[2..];
    let split = rest
        .iter()
        .position(|item| item.is(Word::WITH) || item.is(Word::OF));
    let (point, rest) = match split {
        Some(at) => (&rest[..at], &rest[at + 1..]),
        None => (rest, &rest[rest.len()..]),
    };
    let end = match name {
        Word::HLINE => (along(point.first()?, is_by, pen.at.0, size.0)?, pen.at.1),
        Word::VLINE => (pen.at.0, along(point.first()?, is_by, pen.at.1, size.1)?),
        _ => target(point, is_by, pen, size),
    };
    let mut controls = rest
        .split(|item| *item == Value::Mark('/'))
        .filter(|own| !own.is_empty())
        .map(|own| control(own, is_by, pen, end, size));
    match name {
        Word::MOVE => {
            let _ = write!(out, "M{} {}", end.0, end.1);
            pen.start = end;
        }
        Word::LINE | Word::HLINE | Word::VLINE => {
            let _ = write!(out, "L{} {}", end.0, end.1);
        }
        Word::CURVE => {
            let one = controls.next()??;
            match controls.next() {
                Some(other) => {
                    let other = other?;
                    let _ = write!(out, "C{} {} {} {}", one.0, one.1, other.0, other.1);
                }
                None => {
                    let _ = write!(out, "Q{} {}", one.0, one.1);
                }
            }
            let _ = write!(out, " {} {}", end.0, end.1);
        }
        Word::SMOOTH => match controls.next() {
            Some(other) => {
                let other = other?;
                let _ = write!(out, "S{} {} {} {}", other.0, other.1, end.0, end.1);
            }
            None => {
                let _ = write!(out, "T{} {}", end.0, end.1);
            }
        },
        Word::ARC => arc(out, rest, end, size)?,
        _ => return None,
    }
    pen.at = end;
    Some(())
}

/// Returns the outline of `shape()` in a box of some size, from its corner.
pub(crate) fn drawn_shape(function: &Function, size: (f64, f64)) -> Option<(Outline, Rule)> {
    let items: Vec<Value> = function
        .items
        .iter()
        .map(|item| match item {
            Value::Number(number) => Value::px(*number),
            other => other.clone(),
        })
        .collect();
    let mut parts = items.split(|item| *item == Value::Mark(','));
    let first = parts.next()?;
    let rule = if first.iter().any(|item| item.is(Word::EVENODD)) {
        Rule::EvenOdd
    } else {
        Rule::NonZero
    };
    let from = first.iter().position(|item| item.is(Word::FROM))?;
    let start = place(&first[from + 1..], size);
    let mut pen = Pen { at: start, start };
    let mut out = format!("M{} {}", start.0, start.1);
    for part in parts {
        command(&mut out, part, &mut pen, size)?;
    }
    Some((paint::read_commands(&out).0, rule))
}
