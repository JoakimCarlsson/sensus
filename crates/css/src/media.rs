//! Media queries, and the queries about containers that work the same way.

use crate::condition::{self, Condition};
use crate::grammar::{Kind, Range};
use crate::parse::{Input, Reader, split};
use crate::property::Property;
use crate::token::Token;
use crate::value::{Unit, Value};
use std::fmt::{self, Display, Formatter};

/// What a page is shown on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Device {
    /// The width of the viewport in pixels.
    pub width: f64,
    /// The height of the viewport.
    pub height: f64,
    /// The width of the screen.
    pub screen_width: f64,
    /// The height of the screen.
    pub screen_height: f64,
    /// How many dots a pixel has.
    pub ratio: f64,
    /// Whether dark pages are preferred.
    pub is_dark: bool,
    /// Whether the page is printed.
    pub is_print: bool,
    /// Whether less movement is preferred.
    pub is_still: bool,
    /// Whether more contrast is preferred.
    pub has_contrast: bool,
    /// Whether colours are restricted.
    pub has_forced_colors: bool,
    /// How many fingers it can tell apart, 0 without a touch screen.
    pub touches: u32,
    /// Whether less is to show through.
    pub has_less_transparency: bool,
    /// The widest range of colours it shows: sRGB, P3 or Rec. 2020.
    pub gamut: u8,
    /// Whether scripts run.
    pub has_scripts: bool,
    /// Whether pages may choose the width they are laid out in.
    pub is_mobile: bool,
    /// Whether the page is shown in a window of an installed web app's own.
    pub is_standalone: bool,
    /// How the screen is held, and the angle it was turned by, if that does not
    /// follow from its size.
    pub turn: Option<(&'static str, i32)>,
    /// The colour schemes the page names for its root: 1 for light, 2 for dark.
    pub scheme: u8,
    /// How far the window is from the left of the screen.
    pub left: f64,
    /// How far the window is from the top of the screen.
    pub top: f64,
    /// The size of the window with what is around the page, if that differs.
    pub outer: Option<(f64, f64)>,
    /// Whether the window is not shown.
    pub is_hidden: bool,
}

impl Default for Device {
    fn default() -> Self {
        Device {
            width: 1280.0,
            height: 720.0,
            screen_width: 1280.0,
            screen_height: 720.0,
            ratio: 1.0,
            is_dark: false,
            is_print: false,
            is_still: false,
            has_contrast: false,
            has_forced_colors: false,
            touches: 0,
            has_less_transparency: false,
            gamut: 0,
            has_scripts: true,
            is_mobile: false,
            is_standalone: false,
            turn: None,
            scheme: 0,
            left: 0.0,
            top: 0.0,
            outer: None,
            is_hidden: false,
        }
    }
}

/// How two numbers are compared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sign {
    /// `<`
    Less,
    /// `<=`
    AtMost,
    /// `>`
    More,
    /// `>=`
    AtLeast,
    /// `=`
    Same,
}

impl Sign {
    /// Compares two numbers.
    pub fn compare(self, one: f64, other: f64) -> bool {
        match self {
            Sign::Less => one < other,
            Sign::AtMost => one <= other,
            Sign::More => one > other,
            Sign::AtLeast => one >= other,
            Sign::Same => (one - other).abs() < 1e-6,
        }
    }

    /// Returns how it is written.
    pub fn text(self) -> &'static str {
        match self {
            Sign::Less => "<",
            Sign::AtMost => "<=",
            Sign::More => ">",
            Sign::AtLeast => ">=",
            Sign::Same => "=",
        }
    }
}

/// What a feature is tested for.
#[derive(Clone, PartialEq, Debug)]
pub enum Test {
    /// Whether it is there at all.
    Exists,
    /// A value after a colon.
    Is(Value),
    /// Values on one or both sides.
    Range(Option<(Value, Sign)>, Option<(Sign, Value)>),
}

/// A test of a feature.
#[derive(Clone, PartialEq, Debug)]
pub struct Feature {
    /// The name in small letters.
    pub name: String,
    /// What it is tested for.
    pub test: Test,
}

impl Display for Feature {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match &self.test {
            Test::Exists => write!(f, "({})", self.name),
            Test::Is(value) => write!(f, "({}: {value})", self.name),
            Test::Range(low, high) => {
                f.write_str("(")?;
                if let Some((value, sign)) = low {
                    write!(f, "{value} {} ", sign.text())?;
                }
                f.write_str(&self.name)?;
                if let Some((sign, value)) = high {
                    write!(f, " {} {value}", sign.text())?;
                }
                f.write_str(")")
            }
        }
    }
}

/// A media query.
#[derive(Clone, PartialEq, Debug)]
pub struct Query {
    /// `not` or `only` before the type.
    pub modifier: Option<&'static str>,
    /// The type in small letters.
    pub kind: Option<String>,
    /// What else must hold.
    pub condition: Option<Condition<Feature>>,
}

impl Query {
    /// Returns the query that never holds, which stands for invalid ones.
    fn never() -> Query {
        Query {
            modifier: Some("not"),
            kind: Some("all".to_owned()),
            condition: None,
        }
    }

    /// Reports whether it holds.
    fn matches(&self, device: &Device) -> bool {
        let fits = match self.kind.as_deref() {
            None | Some("all") => true,
            Some("screen") => !device.is_print,
            Some("print") => device.is_print,
            _ => false,
        };
        let holds = || {
            let Some(condition) = &self.condition else {
                return Some(true);
            };
            condition.holds(&|feature| evaluate(feature, device))
        };
        if self.modifier == Some("not") {
            return !fits || holds() == Some(false);
        }
        fits && holds() == Some(true)
    }
}

impl Display for Query {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut is_first = true;
        if let Some(modifier) = self.modifier {
            write!(f, "{modifier} ")?;
        }
        if let Some(kind) = &self.kind
            && (kind != "all" || self.modifier.is_some() || self.condition.is_none())
        {
            f.write_str(kind)?;
            is_first = false;
        }
        if let Some(condition) = &self.condition {
            if !is_first {
                f.write_str(" and ")?;
            }
            write!(f, "{condition}")?;
        }
        Ok(())
    }
}

/// Media queries separated by commas.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct MediaList(pub Vec<Query>);

impl Display for MediaList {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for (at, query) in self.0.iter().enumerate() {
            if at > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{query}")?;
        }
        Ok(())
    }
}

impl MediaList {
    /// Reads queries. Invalid ones never hold.
    pub fn parse(text: &str) -> MediaList {
        if text.trim().is_empty() {
            return MediaList::default();
        }
        let pieces = split(text);
        if pieces.iter().all(|piece| piece.token == Token::Whitespace) {
            return MediaList::default();
        }
        let mut list = Vec::new();
        let mut depth = 0;
        let mut start = 0;
        for at in 0..=pieces.len() {
            match pieces.get(at).map(|piece| &piece.token) {
                Some(
                    Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen,
                ) => depth += 1,
                Some(Token::ParenClose | Token::SquareClose | Token::CurlyClose) => depth -= 1,
                Some(Token::Comma) if depth == 0 => {
                    list.push(read_query(Input::part(text, &pieces, start, at)));
                    start = at + 1;
                }
                None => list.push(read_query(Input::part(text, &pieces, start, pieces.len()))),
                _ => {}
            }
        }
        MediaList(list)
    }

    /// Reports whether any of them holds.
    pub fn matches(&self, device: &Device) -> bool {
        self.0.is_empty() || self.0.iter().any(|query| query.matches(device))
    }

    /// Reports whether the result can depend on the size of the viewport.
    pub fn is_always(&self) -> bool {
        self.0.is_empty()
    }
}

/// Reads a single query.
fn read_query(mut input: Input) -> Query {
    read_query_from(&mut input)
        .filter(|_| {
            input.skip_space();
            input.is_done()
        })
        .unwrap_or_else(Query::never)
}

/// Reads a query from tokens.
fn read_query_from(input: &mut Input) -> Option<Query> {
    input.skip_space();
    let start = input.mark();
    let mut word = || {
        input.skip_space();
        match input.next() {
            Some(Token::Ident(name)) => Some(name.to_ascii_lowercase()),
            _ => None,
        }
    };
    let mut first = word();
    let mut modifier = None;
    if let Some(name) = first.as_deref()
        && let Some(found) = ["not", "only"].into_iter().find(|known| *known == name)
    {
        modifier = Some(found);
        first = word();
    }
    let Some(kind) = first else {
        input.back(start);
        let condition = condition::read(input, true, &read_feature)?;
        return Some(Query {
            modifier: None,
            kind: None,
            condition: Some(condition),
        });
    };
    if ["not", "only", "and", "or", "layer"].contains(&kind.as_str()) {
        return None;
    }
    input.skip_space();
    let mut condition = None;
    if !input.is_done() {
        match input.next()? {
            Token::Ident(name) if name.eq_ignore_ascii_case("and") => {}
            _ => return None,
        }
        if !input.skip_space() {
            return None;
        }
        condition = Some(condition::read(input, false, &read_feature)?);
    }
    Some(Query {
        modifier,
        kind: Some(kind),
        condition,
    })
}

/// Reads a comparison if it is the very next thing.
pub fn read_sign_here(input: &mut Input) -> Option<Sign> {
    matches!(input.peek(), Some(Token::Delim('<' | '>' | '='))).then(|| read_sign(input))?
}

/// Reads a comparison.
fn read_sign(input: &mut Input) -> Option<Sign> {
    input.skip_space();
    let mark = input.mark();
    let found = match input.next() {
        Some(Token::Delim('<')) => Sign::Less,
        Some(Token::Delim('>')) => Sign::More,
        Some(Token::Delim('=')) => return Some(Sign::Same),
        _ => {
            input.back(mark);
            return None;
        }
    };
    if input.eat(&Token::Delim('=')) {
        return Some(if found == Sign::Less {
            Sign::AtMost
        } else {
            Sign::AtLeast
        });
    }
    Some(found)
}

/// Reads the value of a feature.
fn read_value(input: &mut Input) -> Option<Value> {
    input.skip_space();
    let start = input.mark();
    if let Some(Token::Ident(name)) = input.next() {
        let name = name.to_ascii_lowercase();
        return Some(Value::Name(dom::Atom::new(&name)));
    }
    input.back(start);
    let mut reader = Reader {
        input: *input,
        property: Property::WIDTH,
        context: crate::parse::Context::default(),
    };
    for kind in [Kind::Ratio, Kind::Number, Kind::Length, Kind::Resolution] {
        reader.input.back(start);
        let mut items = Vec::new();
        if !reader.node(&crate::grammar::Node::Value(kind, Range::ALL), &mut items) {
            continue;
        }
        if kind == Kind::Ratio {
            let has_slash = {
                let mut again = *input;
                let mut found = false;
                while again.mark() < reader.input.mark() {
                    found |= again.next() == Some(&Token::Delim('/'));
                }
                found
            };
            if !has_slash {
                continue;
            }
        }
        *input = reader.input;
        return Some(Value::list(items));
    }
    None
}

/// Names of features, with whether they have a range.
const FEATURES: [(&str, bool); 38] = [
    ("width", true),
    ("height", true),
    ("aspect-ratio", true),
    ("device-width", true),
    ("device-height", true),
    ("device-aspect-ratio", true),
    ("resolution", true),
    ("color", true),
    ("color-index", true),
    ("monochrome", true),
    ("horizontal-viewport-segments", true),
    ("vertical-viewport-segments", true),
    ("-webkit-device-pixel-ratio", true),
    ("inline-size", true),
    ("block-size", true),
    ("orientation", false),
    ("scan", false),
    ("grid", false),
    ("update", false),
    ("overflow-block", false),
    ("overflow-inline", false),
    ("color-gamut", false),
    ("dynamic-range", false),
    ("video-dynamic-range", false),
    ("inverted-colors", false),
    ("pointer", false),
    ("hover", false),
    ("any-pointer", false),
    ("any-hover", false),
    ("display-mode", false),
    ("scripting", false),
    ("prefers-reduced-motion", false),
    ("prefers-reduced-transparency", false),
    ("prefers-reduced-data", false),
    ("prefers-contrast", false),
    ("prefers-color-scheme", false),
    ("forced-colors", false),
    ("-webkit-transform-3d", false),
];

/// Splits `min-` or `max-` from the name of a feature.
fn split_name(name: &str) -> (Option<Sign>, String) {
    if let Some(rest) = name.strip_prefix("-webkit-min-") {
        return (Some(Sign::AtLeast), format!("-webkit-{rest}"));
    }
    if let Some(rest) = name.strip_prefix("-webkit-max-") {
        return (Some(Sign::AtMost), format!("-webkit-{rest}"));
    }
    if let Some(rest) = name.strip_prefix("min-") {
        return (Some(Sign::AtLeast), rest.to_owned());
    }
    if let Some(rest) = name.strip_prefix("max-") {
        return (Some(Sign::AtMost), rest.to_owned());
    }
    (None, name.to_owned())
}

/// Reports whether a value can be that of a feature.
fn is_fitting(name: &str, value: &Value) -> bool {
    match name {
        "width" | "height" | "device-width" | "device-height" | "inline-size" | "block-size" => {
            matches!(value, Value::Size(_, unit) if unit.measure() == crate::value::Measure::Length)
                || matches!(value, Value::Number(number) if *number == 0.0)
                || matches!(value, Value::Calc(_))
        }
        "aspect-ratio" | "device-aspect-ratio" => {
            matches!(value, Value::List(_) | Value::Number(_) | Value::Calc(_))
        }
        "resolution" => {
            matches!(value, Value::Size(_, unit) if unit.measure() == crate::value::Measure::Resolution)
                || matches!(value, Value::Calc(_))
                || matches!(value, Value::Name(name) if name.as_str() == "infinite")
        }
        "-webkit-device-pixel-ratio" => matches!(value, Value::Number(_) | Value::Calc(_)),
        "color"
        | "color-index"
        | "monochrome"
        | "grid"
        | "-webkit-transform-3d"
        | "horizontal-viewport-segments"
        | "vertical-viewport-segments" => {
            matches!(value, Value::Number(number) if number.fract() == 0.0)
                || matches!(value, Value::Calc(_))
        }
        _ => {
            let Value::Name(word) = value else {
                return false;
            };
            words_of(name).contains(&word.as_str())
        }
    }
}

/// Returns the values of a feature that takes words.
fn words_of(name: &str) -> &'static [&'static str] {
    match name {
        "orientation" => &["portrait", "landscape"],
        "scan" => &["interlace", "progressive"],
        "update" => &["none", "slow", "fast"],
        "overflow-block" => &["none", "scroll", "paged"],
        "overflow-inline" => &["none", "scroll"],
        "color-gamut" => &["srgb", "p3", "rec2020"],
        "dynamic-range" | "video-dynamic-range" => &["standard", "high"],
        "inverted-colors" => &["none", "inverted"],
        "pointer" | "any-pointer" => &["none", "coarse", "fine"],
        "hover" | "any-hover" => &["none", "hover"],
        "display-mode" => &[
            "fullscreen",
            "standalone",
            "minimal-ui",
            "browser",
            "window-controls-overlay",
            "picture-in-picture",
        ],
        "scripting" => &["none", "initial-only", "enabled"],
        "prefers-reduced-motion" | "prefers-reduced-transparency" | "prefers-reduced-data" => {
            &["no-preference", "reduce"]
        }
        "prefers-contrast" => &["no-preference", "more", "less", "custom"],
        "prefers-color-scheme" => &["light", "dark"],
        "forced-colors" => &["none", "active"],
        _ => &[],
    }
}

/// Reads a test of a feature in parentheses.
pub fn read_feature(input: &mut Input) -> Option<Feature> {
    if !input.eat(&Token::ParenOpen) {
        return None;
    }
    let feature = read_feature_inner(input)?;
    input.skip_space();
    (input.is_done() || input.eat(&Token::ParenClose)).then_some(feature)
}

/// Reads a test of a feature.
fn read_feature_inner(input: &mut Input) -> Option<Feature> {
    input.skip_space();
    let start = input.mark();
    let has_range = |name: &str| {
        FEATURES
            .iter()
            .any(|(known, ranged)| *known == name && *ranged)
    };
    if let Some(Token::Ident(name)) = input.next() {
        let name = name.to_ascii_lowercase();
        let (sign, base) = split_name(&name);
        let is_known = FEATURES
            .iter()
            .any(|(known, ranged)| *known == base && (sign.is_none() || *ranged));
        if is_known {
            input.skip_space();
            if input.is_done() || input.peek() == Some(&Token::ParenClose) {
                if sign.is_some() {
                    return None;
                }
                return Some(Feature {
                    name,
                    test: Test::Exists,
                });
            }
            if input.eat(&Token::Colon) {
                let value = read_value(input)?;
                if !is_fitting(&base, &value) {
                    return None;
                }
                return Some(Feature {
                    name,
                    test: Test::Is(value),
                });
            }
            if sign.is_some() || !has_range(&base) {
                return None;
            }
            let sign = read_sign(input)?;
            let value = read_value(input)?;
            if !is_fitting(&base, &value) {
                return None;
            }
            return Some(Feature {
                name,
                test: Test::Range(None, Some((sign, value))),
            });
        }
    }
    input.back(start);
    let low = read_value(input)?;
    let sign = read_sign(input)?;
    input.skip_space();
    let Some(Token::Ident(name)) = input.next() else {
        return None;
    };
    let name = name.to_ascii_lowercase();
    if !has_range(&name) || !is_fitting(&name, &low) {
        return None;
    }
    let mut high = None;
    if let Some(other) = read_sign(input) {
        let is_upward = |sign: Sign| matches!(sign, Sign::Less | Sign::AtMost);
        let is_downward = |sign: Sign| matches!(sign, Sign::More | Sign::AtLeast);
        let is_even =
            is_upward(sign) && is_upward(other) || is_downward(sign) && is_downward(other);
        let value = read_value(input)?;
        if !is_even || !is_fitting(&name, &value) {
            return None;
        }
        high = Some((other, value));
    }
    Some(Feature {
        name,
        test: Test::Range(Some((low, sign)), high),
    })
}

/// Returns the number a value stands for, where lengths are in pixels.
pub fn number_of(value: &Value, device: &Device) -> Option<f64> {
    let size = |number: f64, unit: Unit| {
        let factor = match unit {
            Unit::Em | Unit::Rem | Unit::Ic | Unit::Ric => 16.0,
            Unit::Ex | Unit::Rex | Unit::Ch | Unit::Rch => 8.0,
            Unit::Cap | Unit::Rcap => 11.0,
            Unit::Lh | Unit::Rlh => 18.0,
            Unit::Vw
            | Unit::Svw
            | Unit::Lvw
            | Unit::Dvw
            | Unit::Vi
            | Unit::Svi
            | Unit::Lvi
            | Unit::Dvi => device.width / 100.0,
            Unit::Vh
            | Unit::Svh
            | Unit::Lvh
            | Unit::Dvh
            | Unit::Vb
            | Unit::Svb
            | Unit::Lvb
            | Unit::Dvb => device.height / 100.0,
            Unit::Vmin | Unit::Svmin | Unit::Lvmin | Unit::Dvmin => {
                device.width.min(device.height) / 100.0
            }
            Unit::Vmax | Unit::Svmax | Unit::Lvmax | Unit::Dvmax => {
                device.width.max(device.height) / 100.0
            }
            other => other.factor(),
        };
        number * factor
    };
    match value {
        Value::Number(number) => Some(*number),
        Value::Size(number, unit) => Some(size(*number, *unit)),
        Value::List(items) => match &items[..] {
            [first, _, second] => Some(first.number()? / second.number()?),
            _ => None,
        },
        Value::Calc(calc) => {
            let direct = calc.map(&|leaf| match leaf {
                Value::Size(number, unit) => {
                    Value::Size(size(*number, *unit), unit.measure().unit())
                }
                other => other.clone(),
            });
            direct.resolve(0.0)?.canonical()
        }
        _ => None,
    }
}

/// Compares a number with what a feature is tested for, whose values stand for
/// the numbers a function returns.
pub fn compare(
    feature: &Feature,
    own: f64,
    number: &dyn Fn(&Value) -> Option<f64>,
) -> Option<bool> {
    let (sign, _) = split_name(&feature.name);
    Some(match &feature.test {
        Test::Exists => own != 0.0,
        Test::Is(value) => sign.unwrap_or(Sign::Same).compare(own, number(value)?),
        Test::Range(low, high) => {
            let is_above = match low {
                Some((value, sign)) => sign.compare(number(value)?, own),
                None => true,
            };
            let is_below = match high {
                Some((sign, value)) => sign.compare(own, number(value)?),
                None => true,
            };
            is_above && is_below
        }
    })
}

/// Compares a word with what a feature is tested for.
pub fn compare_word(feature: &Feature, own: &str) -> bool {
    match &feature.test {
        Test::Exists => !matches!(own, "none" | "no-preference"),
        Test::Is(Value::Name(word)) => word.as_str() == own,
        _ => false,
    }
}

/// Works out a test for a device.
fn evaluate(feature: &Feature, device: &Device) -> Option<bool> {
    let (_, base) = split_name(&feature.name);
    let own = match base.as_str() {
        "width" => device.width,
        "height" => device.height,
        "device-width" => device.screen_width,
        "device-height" => device.screen_height,
        "aspect-ratio" => device.width / device.height,
        "device-aspect-ratio" => device.screen_width / device.screen_height,
        "resolution" | "-webkit-device-pixel-ratio" => device.ratio,
        "color" => 8.0,
        "color-index" | "monochrome" | "grid" => 0.0,
        "horizontal-viewport-segments" | "vertical-viewport-segments" | "-webkit-transform-3d" => {
            1.0
        }
        "inline-size" | "block-size" => return None,
        name => {
            let word = match name {
                "orientation" if device.width > device.height => "landscape",
                "orientation" => "portrait",
                "scan" => "progressive",
                "update" if device.is_print => "none",
                "update" => "fast",
                "overflow-block" if device.is_print => "paged",
                "overflow-inline" if device.is_print => "none",
                "overflow-block" | "overflow-inline" => "scroll",
                "color-gamut" => {
                    let held = &words_of(name)[..=usize::from(device.gamut.min(2))];
                    let mut held = held.iter().rev();
                    return Some(held.any(|word| compare_word(feature, word)));
                }
                "dynamic-range" | "video-dynamic-range" => "standard",
                "inverted-colors" => "none",
                "pointer" | "any-pointer" if device.touches > 0 => "coarse",
                "pointer" | "any-pointer" => "fine",
                "hover" | "any-hover" if device.touches > 0 => "none",
                "hover" | "any-hover" => "hover",
                "display-mode" if device.is_standalone => "standalone",
                "display-mode" => "browser",
                "scripting" if !device.has_scripts => "none",
                "scripting" => "enabled",
                "prefers-reduced-motion" if device.is_still => "reduce",
                "prefers-reduced-transparency" if device.has_less_transparency => "reduce",
                "prefers-contrast" if device.has_contrast => "more",
                "prefers-color-scheme" if device.is_dark => "dark",
                "prefers-color-scheme" => "light",
                "forced-colors" if device.has_forced_colors => "active",
                "forced-colors" => "none",
                _ => "no-preference",
            };
            return Some(compare_word(feature, word));
        }
    };
    compare(feature, own, &|value| number_of(value, device))
}
