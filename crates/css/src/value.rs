//! Values of properties, as they were written and as they were worked out.

use crate::calc::Calc;
use crate::color::{Color, Named, Rgba};
use crate::property::Property;
use crate::word::Word;
use dom::Atom;
use std::fmt::{self, Write};
use std::rc::Rc;

/// Defines units with their names and what one is in the canonical unit of its
/// kind, or 0 if that depends on something.
macro_rules! units {
    ($($name:ident $text:literal $factor:expr;)*) => {
        /// A unit.
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
        #[allow(missing_docs)]
        pub enum Unit { $($name),* }

        impl Unit {
            /// Returns the unit with a name in letters of any size.
            pub fn find(text: &str) -> Option<Unit> {
                $(if text.eq_ignore_ascii_case($text) { return Some(Unit::$name); })*
                None
            }

            /// Returns the name.
            pub fn name(self) -> &'static str {
                match self { $(Unit::$name => $text),* }
            }

            /// Returns what one is in the canonical unit of its kind, or 0 if
            /// that depends on something.
            pub fn factor(self) -> f64 {
                match self { $(Unit::$name => $factor),* }
            }
        }
    };
}

units! {
    Px "px" 1.0; Em "em" 0.0; Rem "rem" 0.0; Vw "vw" 0.0; Vh "vh" 0.0; Pt "pt" 96.0 / 72.0;
    Cm "cm" 96.0 / 2.54; Mm "mm" 9.6 / 2.54; Q "q" 2.4 / 2.54; In "in" 96.0; Pc "pc" 16.0;
    Ex "ex" 0.0; Rex "rex" 0.0; Ch "ch" 0.0; Rch "rch" 0.0; Cap "cap" 0.0; Rcap "rcap" 0.0;
    Ic "ic" 0.0; Ric "ric" 0.0; Lh "lh" 0.0; Rlh "rlh" 0.0;
    Vi "vi" 0.0; Vb "vb" 0.0; Vmin "vmin" 0.0; Vmax "vmax" 0.0;
    Svw "svw" 0.0; Svh "svh" 0.0; Svi "svi" 0.0; Svb "svb" 0.0; Svmin "svmin" 0.0; Svmax "svmax" 0.0;
    Lvw "lvw" 0.0; Lvh "lvh" 0.0; Lvi "lvi" 0.0; Lvb "lvb" 0.0; Lvmin "lvmin" 0.0; Lvmax "lvmax" 0.0;
    Dvw "dvw" 0.0; Dvh "dvh" 0.0; Dvi "dvi" 0.0; Dvb "dvb" 0.0; Dvmin "dvmin" 0.0; Dvmax "dvmax" 0.0;
    Cqw "cqw" 0.0; Cqh "cqh" 0.0; Cqi "cqi" 0.0; Cqb "cqb" 0.0; Cqmin "cqmin" 0.0; Cqmax "cqmax" 0.0;
    Deg "deg" 1.0; Grad "grad" 0.9; Rad "rad" 180.0 / std::f64::consts::PI; Turn "turn" 360.0;
    S "s" 1.0; Ms "ms" 0.001;
    Hz "hz" 1.0; Khz "khz" 1000.0;
    Dppx "dppx" 1.0; X "x" 1.0; Dpi "dpi" 1.0 / 96.0; Dpcm "dpcm" 2.54 / 96.0;
    Fr "fr" 1.0;
}

/// What a number with a unit measures.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Measure {
    /// A length.
    Length,
    /// An angle.
    Angle,
    /// A time.
    Time,
    /// A frequency.
    Frequency,
    /// A resolution.
    Resolution,
    /// A share of the free space.
    Flex,
}

impl Unit {
    /// Returns what it measures.
    pub fn measure(self) -> Measure {
        match self {
            Unit::Deg | Unit::Grad | Unit::Rad | Unit::Turn => Measure::Angle,
            Unit::S | Unit::Ms => Measure::Time,
            Unit::Hz | Unit::Khz => Measure::Frequency,
            Unit::Dppx | Unit::X | Unit::Dpi | Unit::Dpcm => Measure::Resolution,
            Unit::Fr => Measure::Flex,
            _ => Measure::Length,
        }
    }
}

impl Measure {
    /// Returns the canonical unit.
    pub fn unit(self) -> Unit {
        match self {
            Measure::Length => Unit::Px,
            Measure::Angle => Unit::Deg,
            Measure::Time => Unit::S,
            Measure::Frequency => Unit::Hz,
            Measure::Resolution => Unit::Dppx,
            Measure::Flex => Unit::Fr,
        }
    }
}

/// An address in a value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Address {
    /// What was written.
    pub text: String,
    /// The whole address, or what was written if there is none, with what it
    /// asks of the request as `Asks::join` puts it.
    pub full: String,
}

/// Source with parts that are only known for an element, such as `var()`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Raw {
    /// The source.
    pub text: String,
    /// What addresses in it are relative to.
    pub base: String,
}

/// A function with its arguments.
#[derive(Clone, PartialEq, Debug)]
pub struct Function {
    /// The name.
    pub name: Word,
    /// The arguments, with the marks between them.
    pub items: Vec<Value>,
}

/// A value.
#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    /// A keyword.
    Word(Word),
    /// A name of the page.
    Name(Atom),
    /// Several names of the page written one after another, as one.
    Phrase(Atom),
    /// A number.
    Number(f64),
    /// A percentage.
    Percent(f64),
    /// A number with a unit.
    Size(f64, Unit),
    /// Something that is worked out.
    Calc(Rc<Calc>),
    /// A plain colour.
    Rgba(Rgba),
    /// A colour with a name.
    Named(Named),
    /// Any other colour.
    Color(Rc<Color>),
    /// A text.
    Text(Rc<String>),
    /// An address.
    Url(Rc<Address>),
    /// A comma, slash or bracket between values.
    Mark(char),
    /// A function.
    Function(Rc<Function>),
    /// Several values with the marks between them.
    List(Rc<Vec<Value>>),
    /// Something that can only be read for an element.
    Raw(Rc<Raw>),
    /// What a shorthand gives, which can only be read for an element.
    Part(Property, Rc<Raw>),
}

impl From<Word> for Value {
    fn from(word: Word) -> Self {
        Value::Word(word)
    }
}

impl Value {
    /// No length.
    pub const ZERO: Value = Value::Size(0.0, Unit::Px);

    /// Returns a length in pixels.
    pub fn px(number: f64) -> Value {
        Value::Size(number, Unit::Px)
    }

    /// Returns one value, or a list of several.
    pub fn list(mut items: Vec<Value>) -> Value {
        if items.len() == 1 {
            items.pop().expect("there is one")
        } else {
            Value::List(Rc::new(items))
        }
    }

    /// Returns a text.
    pub fn text(text: impl Into<String>) -> Value {
        Value::Text(Rc::new(text.into()))
    }

    /// Returns a function.
    pub fn function(name: Word, items: Vec<Value>) -> Value {
        Value::Function(Rc::new(Function { name, items }))
    }

    /// Reports whether it is a keyword.
    #[inline]
    pub fn is(&self, word: Word) -> bool {
        matches!(self, Value::Word(own) if *own == word)
    }

    /// Returns the keyword, if it is one.
    #[inline]
    pub fn word(&self) -> Option<Word> {
        match self {
            Value::Word(word) => Some(*word),
            _ => None,
        }
    }

    /// Returns the values of a list, or the only one.
    pub fn items(&self) -> &[Value] {
        match self {
            Value::List(items) => items,
            other => std::slice::from_ref(other),
        }
    }

    /// Returns the values between commas.
    pub fn layers(&self) -> impl Iterator<Item = &[Value]> {
        self.items().split(|item| *item == Value::Mark(','))
    }

    /// Returns the function, if it is one.
    pub fn as_function(&self) -> Option<&Function> {
        match self {
            Value::Function(function) => Some(function),
            _ => None,
        }
    }

    /// Returns the number, if it is a plain one.
    pub fn number(&self) -> Option<f64> {
        match self {
            Value::Number(number) => Some(*number),
            Value::Calc(calc) => match calc.resolve(0.0)? {
                Value::Number(number) => Some(number),
                _ => None,
            },
            _ => None,
        }
    }

    /// Returns the pixels of a length that was worked out, where 100% are
    /// `whole`.
    #[inline]
    pub fn resolve(&self, whole: f64) -> Option<f64> {
        match self {
            Value::Size(number, Unit::Px) => Some(*number),
            Value::Percent(number) => Some(number * whole / 100.0),
            Value::Calc(calc) => match calc.resolve(whole)? {
                Value::Size(number, _) | Value::Number(number) => Some(number),
                Value::Percent(number) => Some(number * whole / 100.0),
                _ => None,
            },
            _ => None,
        }
    }

    /// Returns a plain number, or a percentage as a part of 1.
    pub fn share(&self) -> Option<f64> {
        match self {
            Value::Percent(number) => Some(number / 100.0),
            Value::Calc(calc) => match calc.resolve(1.0)? {
                Value::Percent(number) => Some(number / 100.0),
                Value::Number(number) => Some(number),
                _ => None,
            },
            other => other.number(),
        }
    }

    /// Returns the number in the canonical unit of its kind.
    pub fn canonical(&self) -> Option<f64> {
        match self {
            Value::Size(number, unit) => Some(number * unit.factor()),
            Value::Number(number) => Some(*number),
            Value::Calc(calc) => match calc.resolve(0.0)? {
                Value::Size(number, unit) => Some(number * unit.factor()),
                Value::Number(number) => Some(number),
                _ => None,
            },
            _ => None,
        }
    }

    /// Reports whether it depends on the size of something around it.
    pub fn has_percent(&self) -> bool {
        match self {
            Value::Percent(_) => true,
            Value::Calc(calc) => calc.has_percent(),
            Value::List(items) => items.iter().any(Value::has_percent),
            Value::Function(function) => function.items.iter().any(Value::has_percent),
            _ => false,
        }
    }
}

/// Writes a number the way values show it: at most six digits.
pub fn write_number(out: &mut String, number: f64) {
    if number.is_nan() {
        out.push_str("NaN");
        return;
    }
    if number.is_infinite() {
        out.push_str(if number > 0.0 {
            "infinity"
        } else {
            "-infinity"
        });
        return;
    }
    let size = number.abs();
    if number.fract() == 0.0 && size < 1e15 {
        let _ = write!(out, "{}", number as i64);
        return;
    }
    let before = if size >= 1.0 {
        size.log10().floor() as i32 + 1
    } else {
        0
    };
    let digits = (6 - before).clamp(0, 6) as usize;
    let start = out.len();
    let _ = write!(out, "{number:.digits$}");
    if digits > 0 {
        while out.ends_with('0') {
            out.pop();
        }
        if out.ends_with('.') {
            out.pop();
        }
    }
    if &out[start..] == "-0" {
        out.replace_range(start.., "0");
    }
}

/// Writes a text in quotes.
pub fn write_text(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '\0' => out.push('\u{fffd}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// Writes a name so that it reads as one.
pub fn write_name(out: &mut String, name: &str) {
    let first = name.chars().next();
    for (at, c) in name.chars().enumerate() {
        let is_early_digit = c.is_ascii_digit() && (at == 0 || at == 1 && first == Some('-'));
        match c {
            '\0' => out.push('\u{fffd}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            _ if is_early_digit => {
                let _ = write!(out, "\\{:x} ", c as u32);
            }
            '-' if at == 0 && name.len() == 1 => out.push_str("\\-"),
            '-' | '_' | '0'..='9' | 'a'..='z' | 'A'..='Z' | '\u{80}'.. => out.push(c),
            _ => {
                out.push('\\');
                out.push(c);
            }
        }
    }
}

/// Returns the name of a function the way it is written.
pub fn function_name(word: Word) -> &'static str {
    match word {
        Word::TRANSLATEX => "translateX",
        Word::TRANSLATEY => "translateY",
        Word::TRANSLATEZ => "translateZ",
        Word::SCALEX => "scaleX",
        Word::SCALEY => "scaleY",
        Word::SCALEZ => "scaleZ",
        Word::ROTATEX => "rotateX",
        Word::ROTATEY => "rotateY",
        Word::ROTATEZ => "rotateZ",
        Word::SKEWX => "skewX",
        Word::SKEWY => "skewY",
        other => other.name(),
    }
}

/// Writes values with spaces where they belong.
pub fn write_items(out: &mut String, items: &[Value]) {
    let mut is_first = true;
    let mut is_open = false;
    for item in items {
        let is_tight = matches!(item, Value::Mark(',' | ']' | ';'));
        if !is_first && !is_tight && !is_open {
            out.push(' ');
        }
        is_first = false;
        is_open = *item == Value::Mark('[');
        item.write(out);
    }
}

impl Value {
    /// Writes the value.
    pub fn write(&self, out: &mut String) {
        match self {
            Value::Word(word) => out.push_str(word.name()),
            Value::Name(name) => write_name(out, name.as_str()),
            Value::Number(number) => write_number(out, *number),
            Value::Percent(number) => {
                write_number(out, *number);
                out.push('%');
            }
            Value::Size(number, unit) => {
                write_number(out, *number);
                out.push_str(unit.name());
            }
            Value::Calc(calc) => calc.write(out),
            Value::Rgba(color) => color.write(out),
            Value::Named(color) => out.push_str(color.name()),
            Value::Color(color) => color.write(out),
            Value::Phrase(words) => {
                for (at, word) in words.as_str().split(' ').enumerate() {
                    if at > 0 {
                        out.push(' ');
                    }
                    write_name(out, word);
                }
            }
            Value::Text(text) => write_text(out, text),
            Value::Url(url) => {
                out.push_str("url(");
                write_text(out, &url.text);
                if url.full.contains('\n') {
                    crate::asks::Asks::of(&url.full).1.write(out);
                }
                out.push(')');
            }
            Value::Mark(mark) => out.push(*mark),
            Value::Function(function) => {
                out.push_str(function_name(function.name));
                out.push('(');
                match (function.name, function.items.split_last()) {
                    (Word::CALC_SIZE, Some((Value::Calc(calc), basis))) => {
                        write_items(out, basis);
                        out.push(' ');
                        calc.write_bare(out);
                    }
                    _ => write_items(out, &function.items),
                }
                out.push(')');
            }
            Value::List(items) => write_items(out, items),
            Value::Raw(raw) => out.push_str(&raw.text),
            Value::Part(..) => {}
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        self.write(&mut out);
        f.write_str(&out)
    }
}
