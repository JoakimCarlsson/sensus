//! Queries about containers: what `@container` asks for.

use crate::Word;
use crate::condition::{self, Condition};
use crate::media::{self, Feature, Sign, read_feature};
use crate::parse::{Input, split};
use crate::position_area;
use crate::property::{Flow, Property};
use crate::style::{Basis, compute};
use crate::token::Token;
use crate::value::Value;
use crate::value::write_name;
use dom::Atom;
use std::fmt::{self, Display, Formatter};

/// A condition on a container.
#[derive(Clone, PartialEq, Debug)]
pub enum ContainerTest {
    /// The size.
    Size(Feature),
    /// A size compared with something only the container knows, as it was
    /// written.
    Late(String),
    /// Values of its properties.
    Style(Box<Condition<StyleTest>>),
    /// The state of scrolling.
    Scroll(Box<Condition<ScrollTest>>),
    /// Which fallback of anchor positioning is applied.
    Anchored(Box<Condition<AnchoredTest>>),
}

impl Display for ContainerTest {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            ContainerTest::Size(feature) => write!(f, "{feature}"),
            ContainerTest::Late(text) => f.write_str(text),
            ContainerTest::Style(condition) => write_inside(f, "style", condition),
            ContainerTest::Scroll(condition) => write_inside(f, "scroll-state", condition),
            ContainerTest::Anchored(condition) => write_inside(f, "anchored", condition),
        }
    }
}

/// Writes the condition of a function, whose only test needs no parentheses of
/// its own.
fn write_inside<T: Display>(
    f: &mut Formatter<'_>,
    name: &str,
    condition: &Condition<T>,
) -> fmt::Result {
    match condition {
        Condition::Test(test) => write!(f, "{name}({test})"),
        other => write!(f, "{name}({})", Wrapped(other)),
    }
}

/// Writes a condition whose tests are in parentheses.
struct Wrapped<'a, T>(&'a Condition<T>);

impl<T: Display> Display for Wrapped<'_, T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut join = |list: &[Condition<T>], word: &str| {
            for (at, part) in list.iter().enumerate() {
                if at > 0 {
                    write!(f, " {word} ")?;
                }
                write!(f, "{}", Wrapped(part))?;
            }
            Ok(())
        };
        match self.0 {
            Condition::Test(test) => write!(f, "({test})"),
            Condition::Not(inner) => write!(f, "not {}", Wrapped(inner)),
            Condition::And(list) => join(list, "and"),
            Condition::Or(list) => join(list, "or"),
            Condition::Group(inner) => write!(f, "({})", Wrapped(inner)),
            Condition::Unknown(text) => f.write_str(text),
        }
    }
}

/// A test of the values of a container.
#[derive(Clone, PartialEq, Debug)]
pub enum StyleTest {
    /// Whether a property of the page has a value.
    Exists(Atom),
    /// Whether it has this one.
    Is(Atom, String),
    /// Values that are compared one after the other.
    Range(Vec<String>, Vec<Sign>),
}

impl Display for StyleTest {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let write = |f: &mut Formatter<'_>, name: Atom| {
            let mut out = String::new();
            write_name(&mut out, name.as_str());
            f.write_str(&out)
        };
        match self {
            StyleTest::Exists(name) => write(f, *name),
            StyleTest::Is(name, value) => {
                write(f, *name)?;
                write!(f, ": {value}")
            }
            StyleTest::Range(parts, signs) => {
                f.write_str(&parts[0])?;
                for (part, sign) in parts[1..].iter().zip(signs) {
                    write!(f, " {} {part}", sign.text())?;
                }
                Ok(())
            }
        }
    }
}

/// A test of how a container is scrolled.
#[derive(Clone, PartialEq, Debug)]
pub struct ScrollTest {
    /// What is asked: `stuck`, `snapped`, `scrollable` or `scrolled`.
    name: &'static str,
    /// The side or axis, if one is named.
    wanted: Option<String>,
}

impl Display for ScrollTest {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)?;
        match &self.wanted {
            Some(wanted) => write!(f, ": {wanted}"),
            None => Ok(()),
        }
    }
}

/// How an element and the box it scrolls in stand to each other. Sides are
/// counted clockwise from the top.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollState {
    /// The sides it is stuck to.
    pub stuck: [bool; 4],
    /// Whether it is snapped to on the horizontal and vertical axis.
    pub snapped: [bool; 2],
    /// The sides it can be scrolled towards.
    pub scrollable: [bool; 4],
    /// The sides it was scrolled towards last.
    pub scrolled: [bool; 4],
}

impl ScrollTest {
    /// Reports whether a container in a state is what is asked for.
    pub fn holds(&self, state: &ScrollState, flow: Flow) -> bool {
        let sides = match self.name {
            "stuck" => state.stuck,
            "snapped" => {
                let [x, y] = state.snapped;
                [y, x, y, x]
            }
            "scrollable" => state.scrollable,
            _ => state.scrolled,
        };
        let axis = |is_vertical: bool| match is_vertical {
            true => sides[0] || sides[2],
            false => sides[1] || sides[3],
        };
        match self.wanted.as_deref() {
            None => sides.contains(&true),
            Some("none") => !sides.contains(&true),
            Some("top") => sides[0],
            Some("right") => sides[1],
            Some("bottom") => sides[2],
            Some("left") => sides[3],
            Some("block-start") => sides[flow.side(0)],
            Some("block-end") => sides[flow.side(1)],
            Some("inline-start") => sides[flow.side(2)],
            Some("inline-end") => sides[flow.side(3)],
            Some("x") => axis(false),
            Some("y") => axis(true),
            Some("block") => axis(!flow.is_vertical),
            Some("inline") => axis(flow.is_vertical),
            Some(_) => axis(false) && axis(true),
        }
    }
}

/// A test of the fallback that is applied to a box placed by an anchor.
#[derive(Clone, PartialEq, Debug)]
pub enum AnchoredTest {
    /// Whether any of them is.
    Applied,
    /// Whether none is.
    Unapplied,
    /// Whether it is one with this rule of `@position-try` and these tactics.
    Tried(Option<Atom>, Vec<Word>),
    /// Whether it is a `position-area` with these keywords, where nothing
    /// stands for `any`.
    Area(Vec<Option<Word>>),
}

impl Display for AnchoredTest {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str("fallback")?;
        match self {
            AnchoredTest::Applied => Ok(()),
            AnchoredTest::Unapplied => f.write_str(": none"),
            AnchoredTest::Tried(name, tactics) => {
                f.write_str(":")?;
                if let Some(name) = name {
                    let mut out = String::new();
                    write_name(&mut out, name.as_str());
                    write!(f, " {out}")?;
                }
                tactics
                    .iter()
                    .try_for_each(|tactic| write!(f, " {}", tactic.name()))
            }
            AnchoredTest::Area(words) => {
                f.write_str(":")?;
                words
                    .iter()
                    .try_for_each(|word| write!(f, " {}", word.map_or("any", Word::name)))
            }
        }
    }
}

/// Which fallback a box placed by an anchor has, and how the lines of its
/// containing block run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchored {
    /// Its place in `position-try-fallbacks`, counted from 1, or 0 for none.
    pub entry: usize,
    /// How the lines of the containing block run.
    pub around: Flow,
}

/// Reports whether a word is a tactic of `position-try-fallbacks`.
fn is_tactic(word: Word) -> bool {
    matches!(
        word,
        Word::FLIP_BLOCK | Word::FLIP_INLINE | Word::FLIP_START | Word::FLIP_X | Word::FLIP_Y
    )
}

impl AnchoredTest {
    /// Reports whether a box is as asked, given the fallback it has, the value
    /// of its `position-try-fallbacks` and how its own lines run.
    pub fn holds(&self, state: Anchored, fallbacks: &Value, own: Flow) -> bool {
        let entry = state.entry.checked_sub(1).and_then(|at| {
            let mut entries = fallbacks.items().split(|item| *item == Value::Mark(','));
            entries.nth(at)
        });
        let Some(entry) = entry else {
            return *self == AnchoredTest::Unapplied;
        };
        let entry = match entry {
            [Value::List(items)] => &items[..],
            entry => entry,
        };
        let name = entry.iter().find_map(|item| match item {
            Value::Name(name) => Some(*name),
            _ => None,
        });
        let mut words = entry.iter().filter_map(Value::word);
        let is_tried = name.is_some() || words.clone().any(is_tactic);
        match self {
            AnchoredTest::Applied => true,
            AnchoredTest::Unapplied => false,
            AnchoredTest::Tried(wanted, tactics) => {
                is_tried && *wanted == name && words.eq(tactics.iter().copied())
            }
            AnchoredTest::Area(wanted) => {
                let applied = position_area::cells(entry, state.around, own);
                !is_tried
                    && words.next().is_some()
                    && applied.is_some_and(|applied| fits_area(wanted, applied, state.around, own))
            }
        }
    }
}

/// Reports whether the cells of an applied `position-area` are those the
/// keywords of a query ask for. An axis that `any` stands for, or that a lone
/// keyword of the other one says nothing about, may be anything.
fn fits_area(
    wanted: &[Option<Word>],
    applied: [position_area::Cells; 2],
    around: Flow,
    own: Flow,
) -> bool {
    let read = |filler: Word| {
        let items: Vec<Value> = wanted
            .iter()
            .map(|word| word.unwrap_or(filler).into())
            .collect();
        position_area::cells(&items, around, own)
    };
    let (Some(one), Some(other)) = (read(Word::SPAN_ALL), read(Word::CENTER)) else {
        return false;
    };
    let is_lone = matches!(wanted, [Some(word)] if !matches!(*word, Word::CENTER | Word::SPAN_ALL));
    (0..2).all(|axis| {
        let is_free = one[axis] != other[axis] || is_lone && one[axis] == (0, 3);
        is_free || one[axis] == applied[axis]
    })
}

/// The name and condition of `@container`.
#[derive(Clone, PartialEq, Debug)]
pub struct ContainerQuery {
    /// The name of the container.
    pub name: Option<Atom>,
    /// What must hold.
    pub condition: Option<Condition<ContainerTest>>,
}

impl ContainerQuery {
    /// Writes the name and condition.
    pub fn text(&self) -> String {
        let mut out = String::new();
        if let Some(name) = self.name {
            write_name(&mut out, name.as_str());
        }
        if let Some(condition) = &self.condition {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&condition.to_string());
        }
        out
    }

    /// Reports whether everything that is asked is known.
    pub fn is_known(&self) -> bool {
        let condition = self.condition.as_ref();
        condition.is_none_or(|condition| {
            condition.is_known(&|test| match test {
                ContainerTest::Size(_) | ContainerTest::Late(_) => true,
                ContainerTest::Style(inner) => inner.is_known(&|_| true),
                ContainerTest::Scroll(inner) => inner.is_known(&|_| true),
                ContainerTest::Anchored(inner) => inner.is_known(&|_| true),
            })
        })
    }

    /// Returns what a container must be to be asked.
    pub fn needs(&self) -> Needs {
        let mut needs = Needs::default();
        if let Some(condition) = &self.condition {
            needs.add(condition);
        }
        needs
    }
}

/// What a container must let others ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Needs {
    /// The width.
    pub width: bool,
    /// The height.
    pub height: bool,
    /// The size along lines.
    pub inline: bool,
    /// The size across lines.
    pub block: bool,
    /// The state of scrolling.
    pub scroll: bool,
    /// The fallback of anchor positioning.
    pub anchored: bool,
    /// Values of its properties, or something that is only known then.
    pub values: bool,
}

impl Needs {
    /// Adds what a condition asks for.
    fn add(&mut self, condition: &Condition<ContainerTest>) {
        match condition {
            Condition::Test(ContainerTest::Size(feature)) => self.add_feature(&feature.name),
            Condition::Test(ContainerTest::Late(text)) => {
                self.values = true;
                for piece in split(text) {
                    if let Token::Ident(name) = &piece.token {
                        self.add_feature(&name.to_ascii_lowercase());
                    }
                }
            }
            Condition::Test(ContainerTest::Scroll(_)) => self.scroll = true,
            Condition::Test(ContainerTest::Anchored(_)) => self.anchored = true,
            Condition::Test(ContainerTest::Style(_)) | Condition::Unknown(_) => self.values = true,
            Condition::Not(inner) | Condition::Group(inner) => self.add(inner),
            Condition::And(list) | Condition::Or(list) => {
                list.iter().for_each(|inner| self.add(inner));
            }
        }
    }

    /// Adds what a feature is about.
    fn add_feature(&mut self, name: &str) {
        match base_name(name) {
            "width" => self.width = true,
            "height" => self.height = true,
            "inline-size" => self.inline = true,
            "block-size" => self.block = true,
            "aspect-ratio" | "orientation" => (self.width, self.height) = (true, true),
            _ => {}
        }
    }

    /// Reports whether an element with a `container-type` can be asked.
    pub fn fit(self, kind: &Value, is_vertical: bool) -> bool {
        let has = |word: Word| kind.items().iter().any(|item| item.is(word));
        if self.scroll && !has(Word::SCROLL_STATE) || self.anchored && !has(Word::ANCHORED) {
            return false;
        }
        if has(Word::SIZE) {
            return true;
        }
        let needs_inline = self.inline || if is_vertical { self.height } else { self.width };
        let needs_block = self.block || if is_vertical { self.width } else { self.height };
        !needs_block && (!needs_inline || has(Word::INLINE_SIZE))
    }
}

/// Returns the name of a feature without `min-` and `max-`.
pub fn base_name(name: &str) -> &str {
    let rest = name.strip_prefix("min-");
    rest.or_else(|| name.strip_prefix("max-")).unwrap_or(name)
}

/// Reads the names and conditions of `@container`.
pub fn read_containers(text: &str) -> Option<Vec<ContainerQuery>> {
    let pieces = split(text);
    let mut input = Input::new(text, &pieces);
    let mut queries = Vec::new();
    loop {
        input.skip_space();
        let mark = input.mark();
        let mut name = None;
        if let Some(Token::Ident(word)) = input.next()
            && !["not", "and", "or"]
                .iter()
                .any(|taken| word.eq_ignore_ascii_case(taken))
        {
            let is_taken = Word::find(word)
                .is_some_and(|word| word.is_global() || matches!(word, Word::NONE | Word::DEFAULT));
            if is_taken {
                return None;
            }
            name = Some(Atom::new(word));
        } else {
            input.back(mark);
        }
        input.skip_space();
        let mut condition = None;
        if !input.is_done() && input.peek() != Some(&Token::Comma) {
            condition = Some(condition::read(&mut input, true, &read_test)?);
        }
        if name.is_none() && condition.is_none() {
            return None;
        }
        queries.push(ContainerQuery { name, condition });
        input.skip_space();
        if input.is_done() {
            return Some(queries);
        }
        if !input.eat(&Token::Comma) {
            return None;
        }
    }
}

/// Reports whether a test in parentheses is about the size of containers.
pub fn read_size(text: &str) -> Option<Feature> {
    let pieces = split(text);
    let feature = read_feature(&mut Input::new(text, &pieces))?;
    let base = base_name(&feature.name);
    matches!(
        base,
        "width" | "height" | "inline-size" | "block-size" | "aspect-ratio" | "orientation"
    )
    .then_some(feature)
}

/// Reads a test of a container.
fn read_test(input: &mut Input) -> Option<ContainerTest> {
    if let Some(Token::Function(name)) = input.peek() {
        let name = name.to_ascii_lowercase();
        if !matches!(name.as_str(), "style" | "scroll-state" | "anchored") {
            return None;
        }
        input.next();
        let from = input.offset();
        let end = input.skip_group();
        let text = input.between(from, end);
        return Some(match name.as_str() {
            "style" => ContainerTest::Style(Box::new(read_inside(text, &read_style)?)),
            "anchored" => ContainerTest::Anchored(Box::new(read_inside(text, &read_anchored)?)),
            _ => ContainerTest::Scroll(Box::new(read_inside(text, &read_scroll)?)),
        });
    }
    if input.peek() != Some(&Token::ParenOpen) {
        return None;
    }
    let from = input.offset();
    input.next();
    input.skip_block();
    let text = input.source(from).trim_end();
    if let Some(feature) = read_size(text) {
        return Some(ContainerTest::Size(feature));
    }
    let lower = text.to_ascii_lowercase();
    if !["var(", "env(", "attr("]
        .iter()
        .any(|name| lower.contains(name))
    {
        return None;
    }
    let inside = text.strip_prefix('(')?;
    let is_plain = !inside.trim_start().starts_with('(')
        && !inside.trim_start().to_ascii_lowercase().starts_with("not ");
    let test = ContainerTest::Late(text.to_owned());
    let mut needs = Needs::default();
    needs.add(&Condition::Test(test.clone()));
    (is_plain && needs != Needs::default()).then_some(test)
}

/// Reads what is in a function: a single test or a condition of those in
/// parentheses.
fn read_inside<T>(text: &str, test: &dyn Fn(&str) -> Option<T>) -> Option<Condition<T>> {
    if let Some(found) = test(text) {
        return Some(Condition::Test(found));
    }
    let pieces = split(text);
    let mut input = Input::new(text, &pieces);
    let read = |input: &mut Input| {
        if !input.eat(&Token::ParenOpen) {
            return None;
        }
        let from = input.offset();
        let end = input.skip_group();
        test(input.between(from, end))
    };
    let found = condition::read(&mut input, true, &read)?;
    input.skip_space();
    input.is_done().then_some(found)
}

/// Splits a text at some tokens that are not in brackets. Returns nothing if a
/// token is there that values must not have.
fn split_signs(text: &str) -> Option<(Vec<&str>, Vec<Sign>)> {
    let pieces = split(text);
    let mut input = Input::new(text, &pieces);
    let (mut parts, mut signs) = (Vec::new(), Vec::new());
    let mut start = 0;
    while !input.is_done() {
        let end = input.offset();
        if let Some(sign) = media::read_sign_here(&mut input) {
            parts.push(text[start..end].trim());
            signs.push(sign);
            start = input.offset();
            continue;
        }
        match input.next()? {
            Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => {
                input.skip_block();
            }
            Token::Semicolon | Token::Delim('!') | Token::ParenClose => return None,
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    Some((parts, signs))
}

/// Reads what `style()` holds: a test of a value or a condition of those.
pub fn read_style_query(text: &str) -> Option<Condition<StyleTest>> {
    read_inside(text, &read_style)
}

/// Reads a test of the values of a container.
fn read_style(text: &str) -> Option<StyleTest> {
    let pieces = split(text);
    let mut input = Input::new(text, &pieces);
    input.skip_space();
    if let Some(Token::Ident(name)) = input.next()
        && name.starts_with("--")
    {
        let name = Atom::new(name);
        input.skip_space();
        if input.is_done() {
            return Some(StyleTest::Exists(name));
        }
        if input.eat(&Token::Colon) {
            let value = &text[input.offset()..];
            split_plain(value)?;
            return Some(StyleTest::Is(name, value.trim().to_owned()));
        }
    }
    let (parts, signs) = split_signs(text)?;
    let is_upward = |sign: &Sign| matches!(sign, Sign::Less | Sign::AtMost);
    let is_downward = |sign: &Sign| matches!(sign, Sign::More | Sign::AtLeast);
    let is_even = signs.iter().all(is_upward) || signs.iter().all(is_downward);
    let is_fine = match signs.len() {
        1 => true,
        2 => is_even,
        _ => false,
    };
    let is_single = |part: &&str| !part.is_empty() && !part.contains(':');
    (is_fine && parts.iter().all(is_single)).then(|| {
        let parts = parts.into_iter().map(str::to_owned).collect();
        StyleTest::Range(parts, signs)
    })
}

/// Returns nothing if a value has a token at its top that ends it.
fn split_plain(text: &str) -> Option<()> {
    let pieces = split(text);
    let mut input = Input::new(text, &pieces);
    while let Some(token) = input.next() {
        match token {
            Token::Function(_) | Token::ParenOpen | Token::SquareOpen | Token::CurlyOpen => {
                input.skip_block();
            }
            Token::Semicolon | Token::Delim('!') | Token::ParenClose => return None,
            _ => {}
        }
    }
    Some(())
}

/// Reads a test of the fallback of a box placed by an anchor.
fn read_anchored(text: &str) -> Option<AnchoredTest> {
    let (name, value) = match text.split_once(':') {
        Some((name, value)) => (name, Some(value)),
        None => (text, None),
    };
    if !name.trim().eq_ignore_ascii_case("fallback") {
        return None;
    }
    let Some(value) = value else {
        return Some(AnchoredTest::Applied);
    };
    let (mut name, mut tactics, mut area) = (None, Vec::new(), Vec::new());
    for part in value.split_ascii_whitespace() {
        if part.starts_with("--") {
            if name.replace(Atom::new(part)).is_some() {
                return None;
            }
            continue;
        }
        let word = Word::find(&part.to_ascii_lowercase());
        match word {
            Some(word) if is_tactic(word) && !tactics.contains(&word) => tactics.push(word),
            Some(word) if position_area::is_keyword(word) => area.push(Some(word)),
            _ if part.eq_ignore_ascii_case("any") => area.push(None),
            Some(Word::NONE) if value.trim().eq_ignore_ascii_case("none") => {
                return Some(AnchoredTest::Unapplied);
            }
            _ => return None,
        }
    }
    let is_tried = name.is_some() || !tactics.is_empty();
    let is_area = match area[..] {
        [] => false,
        [_] => true,
        [Some(one), Some(other)] => position_area::canonical(&[one, other]).is_some(),
        [_, _] => true,
        _ => return None,
    };
    match (is_tried, is_area) {
        (true, false) if area.is_empty() => Some(AnchoredTest::Tried(name, tactics)),
        (false, true) => Some(AnchoredTest::Area(area)),
        _ => None,
    }
}

/// Reads a test of how a container is scrolled.
fn read_scroll(text: &str) -> Option<ScrollTest> {
    const SIDES: [&str; 9] = [
        "none",
        "top",
        "right",
        "bottom",
        "left",
        "block-start",
        "block-end",
        "inline-start",
        "inline-end",
    ];
    const AXES: [&str; 4] = ["x", "y", "block", "inline"];
    let (name, wanted) = match text.split_once(':') {
        Some((name, wanted)) => (name, Some(wanted.trim().to_ascii_lowercase())),
        None => (text, None),
    };
    let name = name.trim().to_ascii_lowercase();
    let name = ["stuck", "snapped", "scrollable", "scrolled"]
        .into_iter()
        .find(|known| *known == name)?;
    if let Some(wanted) = &wanted {
        let wanted = wanted.as_str();
        let is_fine = match name {
            "stuck" => SIDES.contains(&wanted),
            "snapped" => AXES.contains(&wanted) || ["none", "both"].contains(&wanted),
            _ => SIDES.contains(&wanted) || AXES.contains(&wanted),
        };
        if !is_fine {
            return None;
        }
    }
    Some(ScrollTest { name, wanted })
}

/// Returns what a text in a comparison measures, as a number for its kind, and
/// how much, if it is a number of some kind.
pub fn amount_of(text: &str, basis: &Basis) -> Option<(u8, f64)> {
    const KINDS: &str = "<number> | <length> | <percentage> | <angle> | <time> | <resolution>";
    let value = crate::register::read(KINDS, text, "")?;
    let value = compute(Property::CONTENT, &value, basis);
    let value = match &value {
        Value::Calc(calc) => calc.resolve(0.0)?,
        other => other.clone(),
    };
    match value {
        Value::Number(number) => Some((0, number)),
        Value::Percent(number) => Some((1, number)),
        Value::Size(_, unit) => Some((2 + unit.measure() as u8, value.canonical()?)),
        _ => None,
    }
}
