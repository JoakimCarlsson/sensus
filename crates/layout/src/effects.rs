//! Filters of CSS as changes of pixels.

use css::Word;
use css::color::{self, Surroundings};
use css::value::{Function, Value};
use paint::Filter;
use std::sync::Arc;

/// The share of red, green and blue in how bright a colour is.
const BRIGHTNESS: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// Returns a filter that mixes red, green and blue and leaves alpha.
fn mix(rows: [[f32; 3]; 3]) -> Filter {
    let mut out = [0.0; 20];
    for (at, row) in rows.iter().enumerate() {
        out[at * 5..at * 5 + 3].copy_from_slice(row);
    }
    out[18] = 1.0;
    Filter::Mix(out)
}

/// Returns a filter that makes colours more or less strong; 1 leaves them.
fn saturate(share: f32) -> Filter {
    mix(std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let own = BRIGHTNESS[column] * (1.0 - share);
            if row == column { own + share } else { own }
        })
    }))
}

/// Returns a filter that turns hues by an angle in radians.
fn turn(angle: f32) -> Filter {
    let (sin, cos) = angle.sin_cos();
    let [r, g, b] = [0.213, 0.715, 0.072];
    mix([
        [
            r + cos * (1.0 - r) - sin * r,
            g - cos * g - sin * g,
            b - cos * b + sin * (1.0 - b),
        ],
        [
            r - cos * r + sin * 0.143,
            g + cos * (1.0 - g) + sin * 0.140,
            b - cos * b - sin * 0.283,
        ],
        [
            r - cos * r - sin * (1.0 - r),
            g - cos * g + sin * g,
            b + cos * (1.0 - b) + sin * b,
        ],
    ])
}

/// Returns a filter that makes colours brown by a share.
fn sepia(share: f32) -> Filter {
    let whole = [
        [0.393, 0.769, 0.189],
        [0.349, 0.686, 0.168],
        [0.272, 0.534, 0.131],
    ];
    mix(std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            let same = if row == column { 1.0 } else { 0.0 };
            same + (whole[row][column] - same) * share
        })
    }))
}

/// Returns a filter that looks up colours, and alpha if `is_alpha` is set.
fn look(is_alpha: bool, change: impl Fn(f32) -> f32) -> Filter {
    let same = std::array::from_fn(|at| at as u8);
    let changed = std::array::from_fn(|at| {
        let value = change(at as f32 / 255.0);
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    });
    Filter::Look(Arc::new(if is_alpha {
        [same, same, same, changed]
    } else {
        [changed, changed, changed, same]
    }))
}

/// Returns the filter of a function.
fn filter(function: &Function, around: &Surroundings) -> Option<Filter> {
    let first = function.items.first();
    let share = first.and_then(Value::share).unwrap_or(1.0).max(0.0) as f32;
    Some(match function.name {
        Word::BLUR => {
            let size = first.and_then(|value| value.resolve(0.0)).unwrap_or(0.0);
            Filter::Blur(size as f32, size as f32)
        }
        Word::BRIGHTNESS => look(false, |value| value * share),
        Word::CONTRAST => look(false, |value| (value - 0.5) * share + 0.5),
        Word::GRAYSCALE => saturate(1.0 - share.min(1.0)),
        Word::SATURATE => saturate(share),
        Word::SEPIA => sepia(share.min(1.0)),
        Word::INVERT => {
            let share = share.min(1.0);
            look(false, |value| share + value * (1.0 - 2.0 * share))
        }
        Word::OPACITY => look(true, |value| value * share.min(1.0)),
        Word::HUE_ROTATE => {
            let angle = first.and_then(Value::canonical).unwrap_or(0.0);
            turn(angle.to_radians() as f32)
        }
        Word::DROP_SHADOW => {
            let lengths = function.items.iter().filter_map(|item| item.resolve(0.0));
            let lengths: Vec<f32> = lengths.map(|length| length as f32).collect();
            let mut colors = function.items.iter();
            let own = colors.find_map(|item| color::resolve(item, around));
            let own = own.unwrap_or(around.current).to_rgba().0;
            let part = |at: usize| lengths.get(at).copied().unwrap_or(0.0);
            Filter::Shadow(part(0), part(1), part(2), own)
        }
        _ => return None,
    })
}

/// Returns the filters of a value of `filter` that was worked out. Those that
/// point to elements are left out.
pub fn filters(value: &Value, around: &Surroundings) -> Vec<Filter> {
    let items = value.items().iter();
    let functions = items.filter_map(Value::as_function);
    functions
        .filter_map(|function| filter(function, around))
        .collect()
}
