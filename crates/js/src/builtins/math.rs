//! `Math`.

use crate::number;
use crate::shape::Attributes;
use crate::value::{Result, Value};
use crate::vm::{Args, ErrorKind, Vm};

/// Declares functions that turn one number into another.
macro_rules! unary {
    ($($name:ident = $text:literal, |$x:ident| $body:expr;)*) => {
        $(
            #[doc = concat!("`Math.", $text, "`")]
            fn $name(vm: &Vm, args: &Args) -> Result {
                let $x = vm.to_number(args.get(0))?;
                Ok(Value::number($body))
            }
        )*
    };
}

unary! {
    acos = "acos", |x| x.acos();
    acosh = "acosh", |x| x.acosh();
    asin = "asin", |x| x.asin();
    asinh = "asinh", |x| if x == 0.0 || !x.is_finite() { x } else { x.asinh() };
    atan = "atan", |x| x.atan();
    atanh = "atanh", |x| x.abs().atanh().copysign(x);
    cbrt = "cbrt", |x| x.cbrt();
    ceil = "ceil", |x| x.ceil();
    cos = "cos", |x| x.cos();
    cosh = "cosh", |x| x.cosh();
    exp = "exp", |x| x.exp();
    expm1 = "expm1", |x| x.exp_m1();
    floor = "floor", |x| x.floor();
    fround = "fround", |x| f64::from(x as f32);
    f16round = "f16round", |x| crate::buffer::half_to_double(crate::buffer::double_to_half(x));
    log = "log", |x| x.ln();
    log10 = "log10", |x| x.log10();
    log1p = "log1p", |x| x.ln_1p();
    log2 = "log2", |x| x.log2();
    round = "round", |x| if x.fract() == 0.0 || !x.is_finite() {
        x
    } else {
        let down = x.floor();
        (if x - down >= 0.5 { down + 1.0 } else { down }).copysign(x)
    };
    sign = "sign", |x| if x == 0.0 || x.is_nan() { x } else { x.signum() };
    sin = "sin", |x| x.sin();
    sinh = "sinh", |x| x.sinh();
    sqrt = "sqrt", |x| x.sqrt();
    tan = "tan", |x| x.tan();
    tanh = "tanh", |x| x.tanh();
    trunc = "trunc", |x| x.trunc();
}

/// `Math.abs`
fn abs(vm: &Vm, args: &Args) -> Result {
    if let Some(int) = args.get(0).as_int() {
        return Ok(Value::number(f64::from(int).abs()));
    }
    Ok(vm.to_number(args.get(0))?.abs().into())
}

/// `Math.atan2`
fn atan2(vm: &Vm, args: &Args) -> Result {
    let y = vm.to_number(args.get(0))?;
    let x = vm.to_number(args.get(1))?;
    Ok(y.atan2(x).into())
}

/// `Math.clz32`
fn clz32(vm: &Vm, args: &Args) -> Result {
    let value = number::to_int32(vm.to_number(args.get(0))?);
    Ok(value.leading_zeros().into())
}

/// `Math.hypot`
fn hypot(vm: &Vm, args: &Args) -> Result {
    let mut numbers = Vec::with_capacity(args.list.len());
    for value in args.list {
        numbers.push(vm.to_number(*value)?.abs());
    }
    if numbers.contains(&f64::INFINITY) {
        return Ok(f64::INFINITY.into());
    }
    if numbers.iter().any(|number| number.is_nan()) {
        return Ok(Value::NAN);
    }
    let largest = numbers.iter().copied().fold(0.0, f64::max);
    if largest == 0.0 {
        return Ok(Value::ZERO);
    }
    let (mut sum, mut rest) = (0.0, 0.0);
    for number in numbers {
        let part = number / largest;
        let term = part * part - rest;
        let next = sum + term;
        rest = (next - sum) - term;
        sum = next;
    }
    Ok((sum.sqrt() * largest).into())
}

/// `Math.imul`
fn imul(vm: &Vm, args: &Args) -> Result {
    let left = number::to_int32(vm.to_number(args.get(0))?);
    let right = number::to_int32(vm.to_number(args.get(1))?);
    Ok(left.wrapping_mul(right).into())
}

/// Returns the largest or smallest of all arguments.
fn extreme(vm: &Vm, args: &Args, start: f64, is_better: fn(f64, f64) -> bool) -> Result {
    let mut best = start;
    for value in args.list {
        let number = vm.to_number(*value)?;
        if number.is_nan() || (!best.is_nan() && is_better(number, best)) {
            best = number;
        }
    }
    Ok(best.into())
}

/// `Math.max`
fn max(vm: &Vm, args: &Args) -> Result {
    if let [a, b] = args.list
        && let (Some(a), Some(b)) = (a.as_int(), b.as_int())
    {
        return Ok(a.max(b).into());
    }
    extreme(vm, args, f64::NEG_INFINITY, |new, old| {
        new > old || (new == 0.0 && old == 0.0 && old.is_sign_negative())
    })
}

/// `Math.min`
fn min(vm: &Vm, args: &Args) -> Result {
    if let [a, b] = args.list
        && let (Some(a), Some(b)) = (a.as_int(), b.as_int())
    {
        return Ok(a.min(b).into());
    }
    extreme(vm, args, f64::INFINITY, |new, old| {
        new < old || (new == 0.0 && old == 0.0 && new.is_sign_negative())
    })
}

/// `Math.pow`
fn pow(vm: &Vm, args: &Args) -> Result {
    let base = vm.to_number(args.get(0))?;
    let exponent = vm.to_number(args.get(1))?;
    Ok(number::power(base, exponent).into())
}

/// `Math.random`
fn random(vm: &Vm, _: &Args) -> Result {
    Ok(vm.random().into())
}

/// `Math.sumPrecise`
fn sum_precise(vm: &Vm, args: &Args) -> Result {
    if args.get(0).is_nullish() {
        return Err(vm.fail(ErrorKind::Type, "The items are undefined or null"));
    }
    let (iterator, next) = vm.get_iterator(args.get(0))?;
    let mut exact = ExactSum::default();
    let mut count = 0u64;
    while let Some(value) = vm.next_value(iterator, next)? {
        let Some(number) = value.as_number() else {
            let thrown = vm.fail(ErrorKind::Type, "The item is not a number");
            vm.close_iterator(iterator, true)?;
            return Err(thrown);
        };
        count += 1;
        exact.add(number);
    }
    if count == 0 {
        return Ok((-0.0).into());
    }
    Ok(exact.total().into())
}

/// Adds numbers without rounding until the end.
#[derive(Default)]
struct ExactSum {
    /// Numbers whose sum is exact, from small to large, that do not overlap.
    parts: Vec<f64>,
    /// How often the sum left the range of numbers, in units of 2^1024.
    overflow: f64,
    /// The sum of infinite numbers and those that are not a number.
    special: f64,
    /// Whether anything but `-0` was added.
    has_value: bool,
}

/// 2^1023
const HUGE: f64 = 8.98846567431158e307;

impl ExactSum {
    /// Adds a number.
    fn add(&mut self, number: f64) {
        if !number.is_finite() {
            self.special += number;
            self.has_value = true;
            return;
        }
        if number != 0.0 || number.is_sign_positive() {
            self.has_value = true;
        }
        let mut x = number;
        let mut kept = 0;
        for at in 0..self.parts.len() {
            let mut y = self.parts[at];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y);
            }
            let mut high = x + y;
            if high.is_infinite() {
                let sign = high.signum();
                self.overflow += sign;
                x = (x - sign * HUGE) - sign * HUGE;
                if x.abs() < y.abs() {
                    std::mem::swap(&mut x, &mut y);
                }
                high = x + y;
            }
            let low = y - (high - x);
            if low != 0.0 {
                self.parts[kept] = low;
                kept += 1;
            }
            x = high;
        }
        self.parts.truncate(kept);
        if x != 0.0 {
            self.parts.push(x);
        }
    }

    /// Returns the sum rounded once.
    fn total(&self) -> f64 {
        if self.special != 0.0 || self.special.is_nan() {
            return self.special;
        }
        if !self.has_value {
            return -0.0;
        }
        let mut rest = self.parts.clone();
        let mut high = 0.0;
        let mut low = 0.0;
        if self.overflow != 0.0 {
            let next = rest.pop().unwrap_or(0.0);
            if self.overflow.abs() > 1.0 || (self.overflow > 0.0) == (next > 0.0) || next == 0.0 {
                return f64::INFINITY.copysign(self.overflow);
            }
            let half = self.overflow * HUGE;
            high = half + next / 2.0;
            low = next / 2.0 - (high - half);
            low *= 2.0;
            if (high * 2.0).is_infinite() {
                let sticks_out = rest.last().map_or(0.0, |last| last.signum()) * high.signum();
                let half_step = HUGE / 9_007_199_254_740_992.0;
                let is_edge =
                    high.abs() == HUGE && low * high.signum() == -half_step && sticks_out < 0.0;
                return if is_edge {
                    f64::MAX.copysign(high)
                } else {
                    f64::INFINITY.copysign(high)
                };
            }
            high *= 2.0;
        }
        while let Some(part) = rest.pop() {
            if low != 0.0 {
                rest.push(part);
                break;
            }
            let x = high;
            high = x + part;
            low = part - (high - x);
        }
        if let Some(next) = rest.last()
            && low != 0.0
            && (low < 0.0) == (*next < 0.0)
        {
            let double = low * 2.0;
            let rounded = high + double;
            if double == rounded - high {
                high = rounded;
            }
        }
        high
    }
}

/// Adds the object.
pub(super) fn install(vm: &Vm) {
    let math = vm.add_namespace("Math");
    let constants = [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ];
    for (name, value) in constants {
        vm.put(math, vm.key(name), value.into(), Attributes::NONE);
    }
    vm.add_methods(
        math,
        &[
            ("abs", 1, abs),
            ("acos", 1, acos),
            ("acosh", 1, acosh),
            ("asin", 1, asin),
            ("asinh", 1, asinh),
            ("atan", 1, atan),
            ("atan2", 2, atan2),
            ("atanh", 1, atanh),
            ("cbrt", 1, cbrt),
            ("ceil", 1, ceil),
            ("clz32", 1, clz32),
            ("cos", 1, cos),
            ("cosh", 1, cosh),
            ("exp", 1, exp),
            ("expm1", 1, expm1),
            ("f16round", 1, f16round),
            ("floor", 1, floor),
            ("fround", 1, fround),
            ("hypot", 2, hypot),
            ("imul", 2, imul),
            ("log", 1, log),
            ("log10", 1, log10),
            ("log1p", 1, log1p),
            ("log2", 1, log2),
            ("max", 2, max),
            ("min", 2, min),
            ("pow", 2, pow),
            ("random", 0, random),
            ("round", 1, round),
            ("sign", 1, sign),
            ("sin", 1, sin),
            ("sinh", 1, sinh),
            ("sqrt", 1, sqrt),
            ("sumPrecise", 1, sum_precise),
            ("tan", 1, tan),
            ("tanh", 1, tanh),
            ("trunc", 1, trunc),
        ],
    );
}
