//! Rounding.

use std::cmp::Ordering;

/// How numbers are rounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Mode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl Mode {
    /// All modes with their names.
    pub const ALL: [(&'static str, Mode); 9] = [
        ("ceil", Mode::Ceil),
        ("floor", Mode::Floor),
        ("expand", Mode::Expand),
        ("trunc", Mode::Trunc),
        ("halfCeil", Mode::HalfCeil),
        ("halfFloor", Mode::HalfFloor),
        ("halfExpand", Mode::HalfExpand),
        ("halfTrunc", Mode::HalfTrunc),
        ("halfEven", Mode::HalfEven),
    ];

    /// Returns the mode that does for a number what this one does for the
    /// number with the other sign.
    #[must_use]
    pub fn negated(self) -> Mode {
        match self {
            Mode::Ceil => Mode::Floor,
            Mode::Floor => Mode::Ceil,
            Mode::HalfCeil => Mode::HalfFloor,
            Mode::HalfFloor => Mode::HalfCeil,
            other => other,
        }
    }

    /// Reports whether to round away from zero. `rest` tells whether there is
    /// anything to round, `half` how it compares to the middle, and `is_odd`
    /// whether the number nearer to zero is odd.
    pub fn rounds_up(self, is_negative: bool, rest: bool, half: Ordering, is_odd: bool) -> bool {
        if !rest {
            return false;
        }
        let on_tie = match self {
            Mode::Ceil => return !is_negative,
            Mode::Floor => return is_negative,
            Mode::Expand => return true,
            Mode::Trunc => return false,
            Mode::HalfCeil => !is_negative,
            Mode::HalfFloor => is_negative,
            Mode::HalfExpand => true,
            Mode::HalfTrunc => false,
            Mode::HalfEven => is_odd,
        };
        half == Ordering::Greater || half == Ordering::Equal && on_tie
    }
}

/// Rounds a number to a multiple of `step`, which is positive.
pub fn round(value: i128, step: i128, mode: Mode) -> i128 {
    let size = value.abs();
    let (whole, rest) = (size / step, size % step);
    let half = (rest * 2).cmp(&step);
    let up = mode.rounds_up(value < 0, rest != 0, half, whole % 2 == 1);
    (whole + i128::from(up)) * step * value.signum()
}

/// Rounds a number as if zero were below all numbers.
pub fn round_upwards(value: i128, step: i128, mode: Mode) -> i128 {
    let (whole, rest) = (value.div_euclid(step), value.rem_euclid(step));
    let half = (rest * 2).cmp(&step);
    let up = mode.rounds_up(false, rest != 0, half, whole.rem_euclid(2) == 1);
    (whole + i128::from(up)) * step
}

/// Returns a quotient rounded once. The divisor is positive and below 2^70.
pub fn ratio(value: i128, by: i128) -> f64 {
    let size = value.unsigned_abs();
    let by = by.unsigned_abs();
    if size == 0 {
        return 0.0;
    }
    let shift = size.leading_zeros();
    let scaled = size << shift;
    let sticky = u128::from(!scaled.is_multiple_of(by));
    let quotient = (scaled / by) | sticky;
    let result = quotient as f64 / 2f64.powi(shift as i32);
    if value < 0 { -result } else { result }
}

#[cfg(test)]
mod tests {
    use super::{Mode, ratio, round, round_upwards};

    #[test]
    fn numbers_are_rounded() {
        assert_eq!(round(-15, 10, Mode::HalfExpand), -20);
        assert_eq!(round(-15, 10, Mode::HalfCeil), -10);
        assert_eq!(round(25, 10, Mode::HalfEven), 20);
        assert_eq!(round_upwards(-15, 10, Mode::Trunc), -20);
        assert_eq!(ratio(1, 3), 1.0 / 3.0);
        assert_eq!(ratio(-7, 2), -3.5);
        assert_eq!(ratio(1 << 100, 1), 2f64.powi(100));
    }
}
