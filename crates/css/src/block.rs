//! Declarations, as scripts see and change them.

use crate::condition::strip_important;
use crate::parse::{self, Context};
use crate::property::Property;
use crate::shorthand;
use crate::value::{Raw, Value, write_name};
use crate::word::Word;
use dom::Atom;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::ops::Range;
use std::rc::Rc;

/// What a declaration sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Target {
    /// A property of the standards.
    Known(Property),
    /// One of the page, with its two dashes.
    Custom(Atom),
}

impl Target {
    /// Returns the property with a name.
    pub fn find(name: &str) -> Option<Target> {
        if name.starts_with("--") {
            return (name.len() > 2).then(|| Target::Custom(Atom::new(name)));
        }
        if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            Property::find(&name.to_ascii_lowercase()).map(Target::Known)
        } else {
            Property::find(name).map(Target::Known)
        }
    }

    /// Returns the name.
    pub fn name(self) -> &'static str {
        match self {
            Target::Known(property) => property.name(),
            Target::Custom(name) => name.as_str(),
        }
    }
}

/// A declaration.
#[derive(Clone, PartialEq, Debug)]
pub struct Declaration {
    /// What it sets.
    pub target: Target,
    /// The value. That of a property of the page is always source.
    pub value: Value,
    /// Whether it goes before others.
    pub is_important: bool,
}

/// Declarations in order.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Block {
    /// The declarations. Each property is only there once.
    pub list: Vec<Declaration>,
}

/// Returns what a declaration sets, or nothing if it is not valid.
fn read(target: Target, value: &str, context: Context) -> Option<Vec<(Target, Value)>> {
    match target {
        Target::Custom(_) => {
            let text = value.trim();
            let pieces = parse::split(text);
            let is_broken = pieces
                .iter()
                .any(|piece| matches!(piece.token, crate::Token::BadString | crate::Token::BadUrl));
            if is_broken || !has_even_brackets(&pieces) {
                return None;
            }
            let word = match &pieces[..] {
                [only] => only.word.filter(|word| word.is_global()),
                _ => None,
            };
            if let Some(word) = word {
                return Some(vec![(target, word.into())]);
            }
            parse::needs_element(&pieces)?;
            let raw = Raw {
                text: text.to_owned(),
                base: context.base.to_owned(),
            };
            Some(vec![(target, Value::Raw(Rc::new(raw)))])
        }
        Target::Known(property) => {
            let mut found = Vec::new();
            parse::parse(property, value, context, &mut found).then(|| {
                let found = found.into_iter();
                found
                    .map(|(property, value)| (Target::Known(property), value))
                    .collect()
            })
        }
    }
}

/// Reports whether every closing bracket has an opening one, and there is no
/// mark that ends a declaration.
fn has_even_brackets(pieces: &[parse::Piece]) -> bool {
    use crate::Token;
    let mut open = Vec::new();
    for piece in pieces {
        match &piece.token {
            Token::Function(_) | Token::ParenOpen => open.push(Token::ParenClose),
            Token::SquareOpen => open.push(Token::SquareClose),
            Token::CurlyOpen => open.push(Token::CurlyClose),
            closing @ (Token::ParenClose | Token::SquareClose | Token::CurlyClose)
                if open.pop().as_ref() != Some(closing) =>
            {
                return false;
            }
            Token::Semicolon | Token::Delim('!') if open.is_empty() => return false,
            _ => {}
        }
    }
    true
}

impl Block {
    /// Reads declarations and leaves out those that are not valid.
    pub fn parse(text: &str, context: Context) -> Block {
        let mut block = Block::default();
        crate::sheet::read_declarations(text, context, &mut block);
        block
    }

    /// Returns the place of a property.
    fn place(&self, target: Target) -> Option<usize> {
        self.list.iter().position(|each| each.target == target)
    }

    /// Adds a declaration at the end in place of an earlier one, unless that
    /// one is important and it is not.
    pub fn push(&mut self, target: Target, value: Value, is_important: bool) {
        if let Some(place) = self.place(target) {
            if self.list[place].is_important && !is_important {
                return;
            }
            self.list.remove(place);
        }
        self.list.push(Declaration {
            target,
            value,
            is_important,
        });
    }

    /// Adds what the source of a declaration sets. Reports whether it is
    /// valid.
    pub fn read(&mut self, name: &str, value: &str, context: Context) -> bool {
        let Some(target) = Target::find(name) else {
            return false;
        };
        let (value, is_important) = strip_important(value);
        let Some(found) = read(target, value, context) else {
            return false;
        };
        if name.eq_ignore_ascii_case("text-align-all") {
            self.keep_last_line(is_important);
        }
        for (target, value) in found {
            self.push(target, value, is_important);
        }
        true
    }

    /// Lets the last line still follow the parent if `text-align` says so for
    /// all lines, before `text-align-all` changes the others.
    fn keep_last_line(&mut self, is_important: bool) {
        let last = Target::Known(Property::TEXT_ALIGN_LAST);
        let align = self.value(Target::Known(Property::TEXT_ALIGN));
        let is_kept = align.is_some_and(|align| align.is(Word::MATCH_PARENT));
        if is_kept && self.value(last).is_none() {
            self.push(last, Word::MATCH_PARENT.into(), is_important);
        }
    }

    /// Sets a property where it is, or at the end. Reports whether anything
    /// changed.
    pub fn set(
        &mut self,
        target: Target,
        value: &str,
        is_important: bool,
        context: Context,
    ) -> bool {
        let Some(found) = read(target, value, context) else {
            return false;
        };
        let mut has_changed = false;
        for (target, value) in found {
            let made = Declaration {
                target,
                value,
                is_important,
            };
            match self.place(target) {
                Some(place) if self.list[place] == made => {}
                Some(place) => {
                    self.list[place] = made;
                    has_changed = true;
                }
                None => {
                    self.list.push(made);
                    has_changed = true;
                }
            }
        }
        has_changed
    }

    /// Removes a property. Reports whether it was there.
    pub fn remove(&mut self, target: Target) -> bool {
        let before = self.list.len();
        match target {
            Target::Known(Property::ALL) => {
                self.list.retain(|each| {
                    !matches!(each.target, Target::Known(property)
                        if !matches!(property, Property::DIRECTION | Property::UNICODE_BIDI))
                });
            }
            Target::Known(property) if property.is_shorthand() => {
                let longhands = property.longhands();
                self.list.retain(
                    |each| !matches!(each.target, Target::Known(own) if longhands.contains(&own)),
                );
            }
            _ => self.list.retain(|each| each.target != target),
        }
        self.list.len() < before
    }

    /// Returns the value of a property that is no shorthand.
    pub fn value(&self, target: Target) -> Option<&Value> {
        self.place(target).map(|place| &self.list[place].value)
    }

    /// Writes the value of a property, empty if there is none.
    pub fn get(&self, target: Target) -> String {
        match target {
            Target::Known(property) if property.is_shorthand() => {
                let mut importance = None;
                let longhands = property.longhands();
                for longhand in longhands {
                    let Some(place) = self.place(Target::Known(*longhand)) else {
                        return String::new();
                    };
                    let own = self.list[place].is_important;
                    if *importance.get_or_insert(own) != own {
                        return String::new();
                    }
                }
                let get = |property| self.value(Target::Known(property)).cloned();
                shorthand::contract(property, &get).unwrap_or_default()
            }
            _ => self.value(target).map(Value::to_string).unwrap_or_default(),
        }
    }

    /// Reports whether a property is important.
    pub fn is_important(&self, target: Target) -> bool {
        let has = |target| {
            self.place(target)
                .is_some_and(|place| self.list[place].is_important)
        };
        match target {
            Target::Known(property) if property.is_shorthand() => {
                let mut longhands = property.longhands().iter();
                longhands.len() > 0 && longhands.all(|longhand| has(Target::Known(*longhand)))
            }
            _ => has(target),
        }
    }

    /// Writes the declarations, with shorthands where those are possible.
    pub fn write(&self) -> String {
        let mut out = String::new();
        let mut written = vec![false; self.list.len()];
        for at in 0..self.list.len() {
            if written[at] {
                continue;
            }
            let each = &self.list[at];
            if let Target::Known(property) = each.target {
                let found = shorthands_of(property)
                    .iter()
                    .find_map(|shorthand| self.contract(*shorthand, each.is_important, &written));
                if let Some((shorthand, text, places)) = found {
                    places.into_iter().for_each(|place| written[place] = true);
                    write_declaration(&mut out, shorthand.name(), &text, each.is_important);
                    continue;
                }
            }
            written[at] = true;
            let text = each.value.to_string();
            write_declaration(&mut out, each.target.name(), &text, each.is_important);
        }
        out
    }

    /// Writes a shorthand if all it sets is there and not written yet.
    fn contract(
        &self,
        shorthand: Property,
        is_important: bool,
        written: &[bool],
    ) -> Option<(Property, String, Vec<usize>)> {
        let mut places = Vec::new();
        let all: &mut dyn Iterator<Item = Property> = if shorthand == Property::ALL {
            &mut shorthand::everything()
        } else {
            &mut shorthand.longhands().iter().copied()
        };
        for longhand in all {
            let place = self.place(Target::Known(longhand))?;
            if written[place] || self.list[place].is_important != is_important {
                return None;
            }
            places.push(place);
        }
        let get = |property| self.value(Target::Known(property)).cloned();
        let text = shorthand::contract(shorthand, &get).filter(|text| !text.is_empty())?;
        Some((shorthand, text, places))
    }
}

/// Writes a declaration.
fn write_declaration(out: &mut String, name: &str, value: &str, is_important: bool) {
    if !out.is_empty() {
        out.push(' ');
    }
    if name.starts_with("--") {
        write_name(out, name);
    } else {
        out.push_str(name);
    }
    out.push(':');
    if !value.is_empty() || !name.starts_with("--") {
        out.push(' ');
    }
    out.push_str(value);
    if is_important {
        out.push_str(" !important");
    }
    out.push(';');
}

/// Returns the shorthands that set a property, the longest first.
fn shorthands_of(property: Property) -> &'static [Property] {
    use std::sync::OnceLock;
    static ALL: OnceLock<Vec<Vec<Property>>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let mut lists = vec![Vec::new(); Property::longs().count()];
        for shorthand in Property::all().filter(|property| property.is_shorthand()) {
            let name = shorthand.name();
            let is_old = name.starts_with("page-break");
            let is_unwritten = name.starts_with("corner") && !name.ends_with("-shape")
                || name.starts_with("border-")
                    && name.ends_with("-radius")
                    && name != "border-radius";
            if is_old || is_unwritten || shorthand == Property::ALL {
                continue;
            }
            for longhand in shorthand.longhands() {
                lists[longhand.0 as usize].push(shorthand);
            }
        }
        for (number, list) in lists.iter_mut().enumerate() {
            list.sort_by_key(|shorthand: &Property| {
                (
                    std::cmp::Reverse(shorthand.longhands().len()),
                    shorthand.name(),
                )
            });
            let own = Property(number as u16);
            if !matches!(own, Property::DIRECTION | Property::UNICODE_BIDI) {
                list.insert(0, Property::ALL);
            }
        }
        lists
    });
    &all[property.0 as usize]
}

/// Removes the declarations a `@position-try` rule does not take.
fn keep_fallback(block: &mut Block) {
    block.list.retain(|each| {
        let Target::Known(property) = each.target else {
            return false;
        };
        let name = property.name();
        let is_taken = name.starts_with("inset")
            || name.starts_with("margin")
            || name.starts_with("min-")
            || name.starts_with("max-")
            || matches!(
                name,
                "top"
                    | "right"
                    | "bottom"
                    | "left"
                    | "width"
                    | "height"
                    | "block-size"
                    | "inline-size"
                    | "justify-self"
                    | "align-self"
                    | "position-anchor"
                    | "position-area"
            );
        is_taken && !each.is_important
    });
}

/// Declarations that are only read when they are needed.
#[derive(Debug, Default)]
pub struct LazyBlock {
    /// The source and where the declarations are, until they are read.
    source: RefCell<Option<(Rc<Source>, Range<usize>)>>,
    /// The declarations.
    block: RefCell<Block>,
    /// Whether they are those of a keyframe, which takes fewer of them.
    is_keyframe: bool,
    /// Whether they are those of a `@position-try` rule, which takes only
    /// what says where a box is put and how large it is.
    is_fallback: bool,
    /// What its values depend on, once somebody asked.
    units: Cell<Option<u8>>,
}

/// The source of a style sheet.
#[derive(Debug, Default)]
pub struct Source {
    /// The text.
    pub text: String,
    /// What addresses are relative to.
    pub base: String,
    /// Whether the mistakes of old pages are allowed.
    pub is_quirky: bool,
}

impl Source {
    /// Returns what values are read with.
    pub fn context(&self) -> Context<'_> {
        Context {
            base: &self.base,
            is_quirky: self.is_quirky,
        }
    }
}

impl LazyBlock {
    /// Keeps the source of declarations.
    pub fn new(source: Rc<Source>, range: Range<usize>) -> LazyBlock {
        LazyBlock {
            source: RefCell::new(Some((source, range))),
            block: RefCell::default(),
            is_keyframe: false,
            is_fallback: false,
            units: Cell::new(None),
        }
    }

    /// Keeps the source of the declarations of a keyframe.
    pub fn keyframe(source: Rc<Source>, range: Range<usize>) -> LazyBlock {
        LazyBlock {
            is_keyframe: true,
            ..LazyBlock::new(source, range)
        }
    }

    /// Keeps the source of the declarations of a `@position-try` rule.
    pub fn fallback(source: Rc<Source>, range: Range<usize>) -> LazyBlock {
        LazyBlock {
            is_fallback: true,
            ..LazyBlock::new(source, range)
        }
    }

    /// Removes what the rule these declarations are in does not take, after
    /// a program changed them.
    pub fn keep_allowed(&self) {
        if self.is_fallback {
            keep_fallback(&mut self.block.borrow_mut());
        }
    }

    /// Reads the declarations if that was not done yet.
    fn load(&self) {
        if let Some((source, range)) = self.source.take() {
            let mut block = Block::parse(&source.text[range], source.context());
            if self.is_keyframe {
                block.list.retain(|each| {
                    let is_fine = match each.target {
                        Target::Known(
                            Property::ANIMATION_TIMING_FUNCTION | Property::ANIMATION_COMPOSITION,
                        ) => true,
                        Target::Known(property) => !property.name().starts_with("animation-"),
                        Target::Custom(_) => true,
                    };
                    is_fine && !each.is_important
                });
            }
            if self.is_fallback {
                keep_fallback(&mut block);
            }
            *self.block.borrow_mut() = block;
        }
    }

    /// Returns the declarations.
    #[inline]
    pub fn get(&self) -> Ref<'_, Block> {
        if self.source.borrow().is_some() {
            self.load();
        }
        self.block.borrow()
    }

    /// Returns what the values depend on, as the bits of [`units`].
    pub fn units(&self) -> u8 {
        let known = self.units.get().unwrap_or_else(|| {
            let mut found = 0;
            for declaration in &self.get().list {
                let own = units::of(&declaration.value);
                if matches!(declaration.target, Target::Custom(_)) {
                    units::note(own);
                }
                found |= own;
            }
            self.units.set(Some(found));
            found
        });
        match known & units::CUSTOM {
            0 => known,
            _ => known | units::noted(),
        }
    }

    /// Returns the declarations to change them.
    pub fn get_mut(&self) -> RefMut<'_, Block> {
        self.load();
        self.units.set(None);
        self.block.borrow_mut()
    }
}

impl From<Block> for LazyBlock {
    fn from(block: Block) -> Self {
        LazyBlock {
            source: RefCell::default(),
            block: RefCell::new(block),
            is_keyframe: false,
            is_fallback: false,
            units: Cell::new(None),
        }
    }
}

/// What values can depend on besides the size of the font.
pub mod units {
    use crate::token::Token;
    use crate::value::{Unit, Value};
    use std::cell::Cell;

    /// The size of containers.
    pub const CONTAINER: u8 = 1;
    /// The letters of the font and the height of lines.
    pub const FONT: u8 = 2;
    /// Properties of the page.
    pub const CUSTOM: u8 = 4;

    thread_local! {
        static NOTED: Cell<u8> = const { Cell::new(0) };
    }

    /// Notes what a property of a page depends on.
    pub(super) fn note(bits: u8) {
        NOTED.set(NOTED.get() | bits);
    }

    /// Returns what properties of pages depended on so far.
    pub(super) fn noted() -> u8 {
        NOTED.get()
    }

    /// Returns what a number with a unit depends on.
    fn of_unit(unit: Unit) -> u8 {
        match unit {
            Unit::Cqw | Unit::Cqh | Unit::Cqi | Unit::Cqb | Unit::Cqmin | Unit::Cqmax => CONTAINER,
            Unit::Ex
            | Unit::Rex
            | Unit::Ch
            | Unit::Rch
            | Unit::Cap
            | Unit::Rcap
            | Unit::Ic
            | Unit::Ric
            | Unit::Lh
            | Unit::Rlh => FONT,
            _ => 0,
        }
    }

    /// Returns what a value depends on.
    pub fn of(value: &Value) -> u8 {
        match value {
            Value::Size(_, unit) => of_unit(*unit),
            Value::List(items) => items.iter().fold(0, |all, item| all | of(item)),
            Value::Function(function) => function.items.iter().fold(0, |all, item| all | of(item)),
            Value::Calc(calc) => {
                let found = Cell::new(0);
                let _ = calc.map(&|leaf| {
                    found.set(found.get() | of(leaf));
                    leaf.clone()
                });
                found.get()
            }
            Value::Raw(raw) | Value::Part(_, raw) => {
                let pieces = crate::parse::split(&raw.text);
                pieces.iter().fold(0, |all, piece| {
                    all | match &piece.token {
                        Token::Dimension(_, _, unit) => Unit::find(unit).map_or(0, of_unit),
                        Token::Function(name) if crate::function::is_dashed_name(name) => {
                            CUSTOM | FONT | CONTAINER
                        }
                        Token::Function(_) => CUSTOM,
                        _ => 0,
                    }
                })
            }
            _ => 0,
        }
    }
}
