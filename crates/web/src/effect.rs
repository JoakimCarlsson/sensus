//! What animations do: their timing and keyframes.

use crate::bind::{Class, Func, NEW, both, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use css::block::{Block, LazyBlock, Target};
use css::cascade::PseudoKey;
use css::easing::Easing;
use css::parse::Context;
use css::{Flow, Property};
use dom::NodeRef;
use gc::{Marker, Trace};
use js::object::Obj;
use js::shape::Attributes;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// What an effect does outside of its active time.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[allow(missing_docs)]
pub enum Fill {
    #[default]
    Auto,
    None,
    Forwards,
    Backwards,
    Both,
}

/// Which way an effect runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[allow(missing_docs)]
pub enum Direction {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// How a value is put onto the one below it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[allow(missing_docs)]
pub enum Composite {
    #[default]
    Replace,
    Add,
    Accumulate,
}

/// The names of the kinds of filling.
const FILLS: [(&str, Fill); 5] = [
    ("auto", Fill::Auto),
    ("none", Fill::None),
    ("forwards", Fill::Forwards),
    ("backwards", Fill::Backwards),
    ("both", Fill::Both),
];
/// The names of the directions.
const DIRECTIONS: [(&str, Direction); 4] = [
    ("normal", Direction::Normal),
    ("reverse", Direction::Reverse),
    ("alternate", Direction::Alternate),
    ("alternate-reverse", Direction::AlternateReverse),
];
/// The names of the ways to compose values.
const COMPOSITES: [(&str, Composite); 3] = [
    ("replace", Composite::Replace),
    ("add", Composite::Add),
    ("accumulate", Composite::Accumulate),
];

/// Returns what a name stands for.
pub fn named<T: Copy>(list: &[(&str, T)], name: &str) -> Option<T> {
    let found = list.iter().find(|(known, _)| *known == name);
    found.map(|(_, value)| *value)
}

/// Returns the name of something.
fn name_in<T: Copy + PartialEq>(list: &[(&'static str, T)], value: T) -> &'static str {
    let found = list.iter().find(|(_, known)| *known == value);
    found.map_or("", |(name, _)| *name)
}

/// Returns the kind of filling with a name.
pub fn fill_named(name: &str) -> Fill {
    named(&FILLS, name).unwrap_or_default()
}

/// Returns the direction with a name.
pub fn direction_named(name: &str) -> Direction {
    named(&DIRECTIONS, name).unwrap_or_default()
}

/// Returns the way to compose with a name.
pub fn composite_named(name: &str) -> Composite {
    named(&COMPOSITES, name).unwrap_or_default()
}

/// An easing with its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Eased {
    /// The easing.
    pub easing: Easing,
    /// How it is written.
    pub text: Rc<str>,
}

impl Default for Eased {
    fn default() -> Self {
        Eased {
            easing: Easing::Linear,
            text: "linear".into(),
        }
    }
}

/// When an effect happens. Times are in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// How long it waits first.
    pub delay: f64,
    /// How long it waits at the end.
    pub end_delay: f64,
    /// What it does outside of its active time.
    pub fill: Fill,
    /// Where the first repetition starts.
    pub iteration_start: f64,
    /// How often it repeats.
    pub iterations: f64,
    /// How long one repetition takes, if that is known.
    pub duration: Option<f64>,
    /// Which way it runs.
    pub direction: Direction,
    /// How it speeds up.
    pub easing: Eased,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            delay: 0.0,
            end_delay: 0.0,
            fill: Fill::Auto,
            iteration_start: 0.0,
            iterations: 1.0,
            duration: None,
            direction: Direction::Normal,
            easing: Eased::default(),
        }
    }
}

/// Where an effect is in its time.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[allow(missing_docs)]
pub enum Phase {
    #[default]
    Idle,
    Before,
    Active,
    After,
}

/// The state of an effect at some time.
#[derive(Clone, Copy, Debug, Default)]
pub struct Moment {
    /// Where it is.
    pub phase: Phase,
    /// How far it is, once it has an effect.
    pub progress: Option<f64>,
    /// The repetition it is in.
    pub iteration: Option<f64>,
}

impl Timing {
    /// Returns how long the effect is active.
    pub fn active(&self) -> f64 {
        let duration = self.duration.unwrap_or(0.0);
        if duration == 0.0 || self.iterations == 0.0 {
            0.0
        } else {
            duration * self.iterations
        }
    }

    /// Returns when it is over.
    pub fn end(&self) -> f64 {
        (self.delay + self.active() + self.end_delay).max(0.0)
    }

    /// Returns when it starts and stops being active.
    pub fn bounds(&self) -> (f64, f64) {
        let end = self.end();
        let clamp = |time: f64| time.min(end).max(0.0);
        (clamp(self.delay), clamp(self.delay + self.active()))
    }

    /// Returns its state at a time of its own.
    pub fn at(&self, local: Option<f64>, is_backwards: bool) -> Moment {
        let Some(local) = local else {
            return Moment::default();
        };
        let (start, stop) = self.bounds();
        let active = self.active();
        let phase = if local < start || is_backwards && local == start {
            Phase::Before
        } else if local > stop || !is_backwards && local == stop {
            Phase::After
        } else {
            Phase::Active
        };
        let passed = match phase {
            Phase::Before if matches!(self.fill, Fill::Backwards | Fill::Both) => {
                Some((local - self.delay).max(0.0))
            }
            Phase::After if matches!(self.fill, Fill::Forwards | Fill::Both) => {
                Some((local - self.delay).min(active).max(0.0))
            }
            Phase::Active => Some(local - self.delay),
            _ => None,
        };
        let Some(passed) = passed else {
            return Moment {
                phase,
                ..Moment::default()
            };
        };
        let duration = self.duration.unwrap_or(0.0);
        let own = if duration == 0.0 {
            if phase == Phase::Before {
                0.0
            } else {
                self.iterations
            }
        } else {
            passed / duration
        };
        let overall = own + self.iteration_start;
        let mut simple = if overall.is_infinite() {
            self.iteration_start % 1.0
        } else {
            overall % 1.0
        };
        let is_at_end = matches!(phase, Phase::Active | Phase::After)
            && passed == active
            && self.iterations != 0.0;
        if simple == 0.0 && is_at_end {
            simple = 1.0;
        }
        let iteration = if phase == Phase::After && self.iterations.is_infinite() {
            f64::INFINITY
        } else if simple == 1.0 {
            overall.floor() - 1.0
        } else {
            overall.floor()
        };
        let is_odd = iteration.is_finite() && iteration % 2.0 == 1.0;
        let is_reversed = match self.direction {
            Direction::Normal => false,
            Direction::Reverse => true,
            Direction::Alternate => is_odd,
            Direction::AlternateReverse => !is_odd,
        };
        let directed = if is_reversed { 1.0 - simple } else { simple };
        let is_before = match phase {
            Phase::Before => !is_reversed,
            Phase::After => is_reversed,
            _ => false,
        };
        Moment {
            phase,
            progress: Some(self.easing.easing.at(directed, is_before)),
            iteration: Some(iteration),
        }
    }
}

/// A keyframe.
#[derive(Clone, Default)]
pub struct Keyframe {
    /// Where it is, if that was said.
    pub offset: Option<f64>,
    /// Where it is.
    pub place: f64,
    /// How values change from it to the next one.
    pub easing: Eased,
    /// How its values are put onto those below, if that was said.
    pub composite: Option<Composite>,
    /// Its values.
    pub block: Rc<LazyBlock>,
    /// The properties a program named, with their values.
    pub shown: Vec<(Target, String)>,
}

impl Keyframe {
    /// Reports whether it sets a longhand.
    fn sets(&self, wanted: Target, flow: Flow) -> bool {
        let block = self.block.get();
        let found = block.list.iter().any(|each| match each.target {
            Target::Known(property) => Target::Known(property.physical(flow)) == wanted,
            own => own == wanted,
        });
        found
    }
}

/// The data of a `KeyframeEffect`.
#[derive(Default)]
pub struct EffectData {
    /// The element.
    pub target: Cell<Option<NodeRef>>,
    /// The pseudo-element.
    pub pseudo: Cell<Option<PseudoKey>>,
    /// Its text.
    pub pseudo_text: RefCell<Option<String>>,
    /// The timing.
    pub timing: RefCell<Timing>,
    /// The keyframes.
    pub keyframes: RefCell<Vec<Keyframe>>,
    /// How values are put onto those below.
    pub composite: Cell<Composite>,
    /// How values change from keyframes that are not there.
    pub usual: RefCell<Easing>,
    /// Whether every repetition goes on where the last one ended.
    pub accumulates: Cell<bool>,
    /// The animation it belongs to.
    pub animation: Cell<Option<Obj>>,
}

unsafe impl Trace for EffectData {
    fn trace(&self, marker: &mut Marker) {
        self.target.trace(marker);
        self.animation.trace(marker);
    }
}

/// Returns the data of an effect.
pub fn effect(object: &Obj) -> &EffectData {
    data::<EffectData>(object).expect("the interface was checked")
}

/// A value of a property at a place.
struct Stop<'k> {
    /// The place.
    place: f64,
    /// How values change from it to the next one.
    easing: &'k Easing,
    /// The value.
    value: css::Value,
}

impl EffectData {
    /// Returns the longhands its keyframes set.
    pub fn targets(&self, flow: Flow) -> Vec<Target> {
        let mut all: Vec<Target> = Vec::new();
        for keyframe in &*self.keyframes.borrow() {
            for each in &keyframe.block.get().list {
                let own = match each.target {
                    Target::Known(property) => Target::Known(property.physical(flow)),
                    own => own,
                };
                if !all.contains(&own) {
                    all.push(own);
                }
            }
        }
        all
    }

    /// Returns the value of a property at a moment. `styles` are those of the
    /// element with the values of each keyframe, `below` is the value without
    /// this effect.
    pub fn value(&self, target: Target, moment: Moment, scene: &Values<'_>) -> Option<css::Value> {
        let progress = moment.progress?;
        let keyframes = self.keyframes.borrow();
        let below = (scene.below)(target)?;
        let mut stops: Vec<Stop> = Vec::with_capacity(keyframes.len() + 2);
        let usual = self.usual.borrow();
        for (keyframe, style) in keyframes.iter().zip(scene.styles) {
            if !keyframe.sets(target, scene.flow) {
                continue;
            }
            let Some(own) = value_in(style, target) else {
                continue;
            };
            let value = match keyframe.composite.unwrap_or(self.composite.get()) {
                Composite::Replace => own,
                composite => scene.onto(target, &below, &own, composite == Composite::Accumulate),
            };
            stops.push(Stop {
                place: keyframe.place,
                easing: &keyframe.easing.easing,
                value,
            });
        }
        let neutral = |place: f64| Stop {
            place,
            easing: &usual,
            value: below.clone(),
        };
        if stops.first().is_none_or(|stop| stop.place > 0.0) {
            stops.insert(0, neutral(0.0));
        }
        if stops.last().is_none_or(|stop| stop.place < 1.0) {
            stops.push(neutral(1.0));
        }
        let last = stops.last().expect("there is one").value.clone();
        let times = moment.iteration.filter(|_| self.accumulates.get());
        let whole = |mut value: css::Value| {
            for _ in 0..(times.unwrap_or(0.0).min(1000.0) as u32) {
                value = scene.onto(target, &last, &value, true);
            }
            value
        };
        let count_at = |place: f64| stops.iter().filter(|stop| stop.place == place).count();
        if progress < 0.0 && count_at(0.0) > 1 {
            return Some(whole(stops[0].value.clone()));
        }
        if progress >= 1.0 && count_at(1.0) > 1 {
            return Some(whole(last.clone()));
        }
        let from = stops
            .iter()
            .rposition(|stop| stop.place <= progress && stop.place < 1.0)
            .or_else(|| stops.iter().rposition(|stop| stop.place == 0.0))
            .unwrap_or(0);
        let (one, other) = (&stops[from], stops.get(from + 1)?);
        let share = (progress - one.place) / (other.place - one.place);
        let share = one.easing.at(share, false);
        Some(whole(scene.between(
            target,
            &one.value,
            &other.value,
            share,
        )))
    }
}

/// What values are worked out with.
pub struct Values<'a> {
    /// The styles with the values of the keyframes.
    pub styles: &'a [Rc<css::style::Style>],
    /// Returns the value of a property without the effect.
    pub below: &'a dyn Fn(Target) -> Option<css::Value>,
    /// How lines and letters run.
    pub flow: Flow,
    /// The colour of the text.
    pub current: css::color::Exact,
    /// Returns the syntax of a registered property.
    pub syntax: &'a dyn Fn(dom::Atom) -> Option<String>,
    /// Whether there is something between a keyword for a size and a length,
    /// as `interpolate-size` asks.
    pub sizes_keywords: bool,
}
impl Values<'_> {
    /// Returns two values of a property as they are mixed, which for sizes
    /// depends on `interpolate-size`: without it a keyword only goes with a
    /// `calc-size()`.
    fn paired(
        &self,
        property: Property,
        one: &css::Value,
        other: &css::Value,
    ) -> (css::Value, css::Value) {
        let is_calc_size = |value: &css::Value| {
            value
                .as_function()
                .is_some_and(|own| own.name == css::Word::CALC_SIZE)
        };
        if self.sizes_keywords || is_calc_size(one) || is_calc_size(other) {
            css::animate::with_keyword_sizes(property, one, other)
        } else {
            (one.clone(), other.clone())
        }
    }
}

/// Returns a value of a property of the page as it is kept.
pub fn raw(text: &str) -> css::Value {
    css::Value::Raw(Rc::new(css::value::Raw {
        text: text.to_owned(),
        base: String::new(),
    }))
}

/// Returns the value a style has; `initial` for a property of the page that was
/// never set.
pub fn value_in(style: &css::style::Style, target: Target) -> Option<css::Value> {
    match target {
        Target::Known(property) => Some(style.get(property).clone()),
        Target::Custom(name) => Some(match style.custom.get(name) {
            Some(text) => raw(&text),
            None => css::Word::INITIAL.into(),
        }),
    }
}

impl Values<'_> {
    /// Mixes two values of a property of the page, if it was registered.
    fn custom(
        &self,
        name: dom::Atom,
        one: &css::Value,
        other: &css::Value,
        way: css::animate::Way,
    ) -> Option<css::Value> {
        let syntax = (self.syntax)(name).filter(|syntax| syntax.trim() != "*")?;
        let read = |value: &css::Value| match value {
            css::Value::Raw(raw) => css::register::read(&syntax, &raw.text, ""),
            _ => None,
        };
        let made = css::animate::custom(&read(one)?, &read(other)?, way, self.current)?;
        let made = match made {
            css::Value::Number(number) if syntax.contains("<integer>") => {
                css::Value::Number((number + 0.5).floor())
            }
            made => made,
        };
        Some(raw(&made.to_string()))
    }

    /// Reports whether there is anything between two values.
    pub fn is_smooth(&self, target: Target, one: &css::Value, other: &css::Value) -> bool {
        match target {
            Target::Known(Property::DISPLAY | Property::CONTENT_VISIBILITY) => false,
            Target::Known(property) => {
                let (one, other) = self.paired(property, one, other);
                css::animate::between(property, &one, &other, 0.5, self.current).is_some()
            }
            Target::Custom(name) => {
                let way = css::animate::Way::Between(0.5);
                self.custom(name, one, other, way).is_some()
            }
        }
    }

    /// Returns the value between two others.
    pub fn between(
        &self,
        target: Target,
        one: &css::Value,
        other: &css::Value,
        share: f64,
    ) -> css::Value {
        match target {
            Target::Known(property) => {
                let (one, other) = self.paired(property, one, other);
                css::animate::step(property, &one, &other, share, self.current)
            }
            Target::Custom(name) => self
                .custom(name, one, other, css::animate::Way::Between(share))
                .unwrap_or_else(|| if share < 0.5 { one } else { other }.clone()),
        }
    }

    /// Returns a value put onto another one.
    fn onto(
        &self,
        target: Target,
        below: &css::Value,
        own: &css::Value,
        accumulates: bool,
    ) -> css::Value {
        match target {
            Target::Known(property) => {
                css::animate::onto(property, below, own, accumulates, self.current)
            }
            Target::Custom(name) => {
                let way = if accumulates {
                    css::animate::Way::Accumulate
                } else {
                    css::animate::Way::Add
                };
                self.custom(name, below, own, way)
                    .unwrap_or_else(|| own.clone())
            }
        }
    }
}

/// Gives keyframes without a place one between those that have one.
fn place_keyframes(keyframes: &mut [Keyframe]) {
    let count = keyframes.len();
    if count == 0 {
        return;
    }
    let mut places: Vec<Option<f64>> = keyframes.iter().map(|each| each.offset).collect();
    places[count - 1].get_or_insert(1.0);
    if count > 1 {
        places[0].get_or_insert(0.0);
    }
    let mut at = 0;
    while at < count {
        if places[at].is_none() {
            let start = places[at - 1].expect("those before are known");
            let known = (at..count).find(|next| places[*next].is_some());
            let next = known.expect("the last one is known");
            let end = places[next].expect("it was just found");
            let step = (end - start) / (next - at + 1) as f64;
            for (number, place) in places[at..next].iter_mut().enumerate() {
                *place = Some(start + step * (number + 1) as f64);
            }
        }
        at += 1;
    }
    for (keyframe, place) in keyframes.iter_mut().zip(places) {
        keyframe.place = place.unwrap_or(0.0);
    }
}

/// Returns the property a member of a keyframe stands for.
fn target_named(name: &str) -> Option<Target> {
    match name {
        "cssFloat" => return Some(Target::Known(Property::FLOAT)),
        "cssOffset" => return Target::find("offset"),
        "float" | "offset" | "easing" | "composite" | "computedOffset" => return None,
        _ => {}
    }
    if name.starts_with("--") {
        return Target::find(name);
    }
    if name.contains('-') {
        return None;
    }
    let property = crate::cssom::property_for(name)?;
    let is_fixed = property.name().starts_with("animation")
        || property.name().starts_with("transition")
        || matches!(
            property,
            Property::ALL | Property::DIRECTION | Property::WRITING_MODE | Property::UNICODE_BIDI
        );
    (!is_fixed).then_some(Target::Known(property))
}

/// Returns the name a program sees a property under.
fn shown_name(target: Target) -> String {
    let name = target.name();
    match name {
        "float" => return "cssFloat".to_owned(),
        "offset" => return "cssOffset".to_owned(),
        _ if name.starts_with("--") => return name.to_owned(),
        _ => {}
    }
    let mut made = String::with_capacity(name.len());
    let mut parts = name.trim_start_matches('-').split('-');
    made.push_str(parts.next().unwrap_or(""));
    for part in parts {
        let mut letters = part.chars();
        made.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        made.push_str(letters.as_str());
    }
    made
}

/// Puts the values of a keyframe into declarations: shorthands first, so that
/// what they consist of goes before them.
fn block_of(values: &[(Target, String)], base: &str) -> (Block, Vec<(Target, String)>) {
    let mut order: Vec<&(Target, String)> = values.iter().collect();
    order.sort_by_key(|(target, _)| {
        let count = match target {
            Target::Known(property) if property.is_shorthand() => property.longhands().len(),
            _ => 0,
        };
        let is_logical = matches!(target, Target::Known(property) if property.is_logical());
        (std::cmp::Reverse(count), !is_logical, target.name())
    });
    let context = Context {
        base,
        is_quirky: false,
    };
    let mut block = Block::default();
    let mut shown = Vec::new();
    for (target, text) in order {
        let mut own = Block::default();
        if !own.set(*target, &css::preprocess(text), false, context) {
            continue;
        }
        shown.push((*target, own.get(*target)));
        for each in own.list {
            block.push(each.target, each.value, false);
        }
    }
    shown.sort_by_key(|(target, _)| {
        values
            .iter()
            .position(|(known, _)| known == target)
            .unwrap_or(0)
    });
    (block, shown)
}

/// The parts of a keyframe a program gave.
#[derive(Default)]
struct Given {
    /// The place.
    offset: Option<f64>,
    /// The easing.
    easing: Option<String>,
    /// How values are composed.
    composite: Option<Composite>,
    /// The values.
    values: Vec<(Target, String)>,
}

impl Web {
    /// Reads the easing a program gave.
    ///
    /// # Errors
    ///
    /// Fails when it is none.
    fn read_easing(&self, text: &str) -> Result<Eased> {
        let Some((easing, text)) = Easing::parse(text) else {
            let message = format!("'{text}' is not a valid value for easing");
            return Err(self.fail(ErrorKind::Type, &message));
        };
        Ok(Eased {
            easing,
            text: text.into(),
        })
    }

    /// Returns the values of an iterable, or the value alone, as an array.
    fn values_of(&self, value: Value) -> Result<Obj> {
        let is_list = value.as_object().is_some();
        if !is_list || self.get_method(value, self.state.keys.iterator)?.is_none() {
            return Ok(self.new_array(&[value]));
        }
        let list = self.new_array(&[]);
        let (iterator, next) = self.get_iterator(value)?;
        while let Some(item) = self.next_value(iterator, next)? {
            self.push(list, item);
        }
        Ok(list)
    }

    /// Reads how values are composed, where `auto` says nothing.
    fn read_composite(&self, value: Value) -> Result<Option<Composite>> {
        let text = self.to_str(value)?.to_string();
        match named(&COMPOSITES, &text) {
            _ if text == "auto" => Ok(None),
            Some(found) => Ok(Some(found)),
            None => {
                let message = format!("'{text}' is not a valid way to compose values");
                Err(self.fail(ErrorKind::Type, &message))
            }
        }
    }

    /// Reads the place of a keyframe.
    fn read_offset(&self, value: Value) -> Result<Option<f64>> {
        if value.is_nullish() {
            return Ok(None);
        }
        let number = self.to_number(value)?;
        if !number.is_finite() {
            return Err(self.fail(ErrorKind::Type, "The offset is not a finite number"));
        }
        Ok(Some(number))
    }

    /// Returns the properties an object of a program sets, by name.
    fn members_of(&self, object: Obj) -> Result<Vec<(Target, js::symbol::Key)>> {
        let mut found = Vec::new();
        for key in self.own_keys(object)?.iter() {
            if key.as_atom().is_none() {
                continue;
            }
            let name = self.to_str(key.to_value(&self.heap))?.to_string();
            let Some(target) = target_named(&name) else {
                continue;
            };
            let own = self.own_property(object, *key)?;
            if own.is_some_and(|own| own.attributes.is_enumerable()) {
                found.push((name, target, *key));
            }
        }
        found.sort_by(|one, other| one.0.cmp(&other.0));
        let found = found.into_iter();
        Ok(found.map(|(_, target, key)| (target, key)).collect())
    }

    /// Reads keyframes: a list of them or lists of the values of properties.
    ///
    /// # Errors
    ///
    /// Fails when they are not valid.
    pub fn read_keyframes(&self, value: Value, base: &str) -> Result<Vec<Keyframe>> {
        let Some(object) = value.as_object() else {
            if value.is_nullish() {
                return Ok(Vec::new());
            }
            return Err(self.fail(ErrorKind::Type, "Keyframes must be an object"));
        };
        let is_list = self.get_method(value, self.state.keys.iterator)?.is_some();
        let given = if is_list {
            self.listed_keyframes(value)?
        } else {
            self.indexed_keyframes(object)?
        };
        let mut last = f64::NEG_INFINITY;
        for offset in given.iter().filter_map(|each| each.offset) {
            if offset < last {
                let message = "Offsets must be monotonically non-decreasing";
                return Err(self.fail(ErrorKind::Type, message));
            }
            last = offset;
            if !(0.0..=1.0).contains(&offset) {
                let message = "Offsets must be null or in the range [0,1]";
                return Err(self.fail(ErrorKind::Type, message));
            }
        }
        let mut made = Vec::with_capacity(given.len());
        for each in given {
            let (block, shown) = block_of(&each.values, base);
            made.push(Keyframe {
                offset: each.offset,
                place: 0.0,
                easing: self.read_easing(each.easing.as_deref().unwrap_or("linear"))?,
                composite: each.composite,
                block: Rc::new(block.into()),
                shown,
            });
        }
        place_keyframes(&mut made);
        Ok(made)
    }

    /// Reads a list of keyframes.
    fn listed_keyframes(&self, value: Value) -> Result<Vec<Given>> {
        let mut made = Vec::new();
        let (iterator, next) = self.get_iterator(value)?;
        while let Some(item) = self.next_value(iterator, next)? {
            let mut given = Given::default();
            if item.is_nullish() {
                made.push(given);
                continue;
            }
            let Some(object) = item.as_object() else {
                return Err(self.fail(ErrorKind::Type, "A keyframe must be an object"));
            };
            let composite = self.get(object, self.key("composite"))?;
            if !composite.is_undefined() {
                given.composite = self.read_composite(composite)?;
            }
            let easing = self.get(object, self.key("easing"))?;
            if !easing.is_undefined() {
                given.easing = Some(self.to_str(easing)?.to_string());
            }
            given.offset = self.read_offset(self.get(object, self.key("offset"))?)?;
            for (target, key) in self.members_of(object)? {
                let text = self.to_str(self.get(object, key)?)?;
                given.values.push((target, text.to_string()));
            }
            made.push(given);
        }
        Ok(made)
    }

    /// Reads keyframes given as lists of the values of properties.
    fn indexed_keyframes(&self, object: Obj) -> Result<Vec<Given>> {
        let read = |name: &str| self.get(object, self.key(name));
        let mut composites = Vec::new();
        let own = read("composite")?;
        if !own.is_undefined() {
            let list = self.values_of(own)?;
            for at in 0..list.dense().len() {
                let value = list.dense()[at];
                composites.push(self.read_composite(value)?);
            }
        }
        let mut easings = Vec::new();
        let own = read("easing")?;
        if !own.is_undefined() {
            let list = self.values_of(own)?;
            for at in 0..list.dense().len() {
                let value = list.dense()[at];
                easings.push(self.to_str(value)?.to_string());
            }
        }
        let mut offsets = Vec::new();
        let own = read("offset")?;
        if !own.is_undefined() {
            let list = self.values_of(own)?;
            for at in 0..list.dense().len() {
                let value = list.dense()[at];
                offsets.push(self.read_offset(value)?);
            }
        }
        let mut made: Vec<(f64, Given)> = Vec::new();
        for (target, key) in self.members_of(object)? {
            let values = self.values_of(self.get(object, key)?)?;
            let count = values.dense().len();
            for number in 0..count {
                let text = self.to_str(values.dense()[number])?.to_string();
                let place = if count == 1 {
                    1.0
                } else {
                    number as f64 / (count - 1) as f64
                };
                match made.iter_mut().find(|(known, _)| *known == place) {
                    Some((_, given)) => given.values.push((target, text)),
                    None => {
                        let given = Given {
                            values: vec![(target, text)],
                            ..Given::default()
                        };
                        made.push((place, given));
                    }
                }
            }
        }
        made.sort_by(|one, other| one.0.total_cmp(&other.0));
        let mut made: Vec<Given> = made.into_iter().map(|(_, given)| given).collect();
        for easing in &easings {
            self.read_easing(easing)?;
        }
        for (number, given) in made.iter_mut().enumerate() {
            given.offset = offsets.get(number).copied().flatten();
            if !easings.is_empty() {
                given.easing = Some(easings[number % easings.len()].clone());
            }
            if !composites.is_empty() {
                given.composite = composites[number % composites.len()];
            }
        }
        Ok(made)
    }

    /// Changes a timing to what the members of a dictionary say.
    ///
    /// # Errors
    ///
    /// Fails when a member is out of range.
    pub fn read_timing(&self, given: Value, timing: &mut Timing) -> Result<()> {
        let number = |name: &str| self.field(given, name).as_number();
        let fail = |message: &str| Err(self.fail(ErrorKind::Type, message));
        let mut made = timing.clone();
        if let Some(start) = number("iterationStart") {
            if start < 0.0 {
                return fail("iterationStart must be non-negative");
            }
            made.iteration_start = start;
        }
        if let Some(iterations) = number("iterations") {
            if iterations.is_nan() || iterations < 0.0 {
                return fail("iterations must be non-negative");
            }
            made.iterations = iterations;
        }
        let duration = self.field(given, "duration");
        if let Some(length) = duration.as_number() {
            if length.is_nan() || length < 0.0 {
                return fail("duration must be non-negative or auto");
            }
            made.duration = Some(length);
        } else if let Some(text) = duration.as_string() {
            if !text.is("auto") {
                return fail("duration must be non-negative or auto");
            }
            made.duration = None;
        }
        if let Some(easing) = self.string_field(given, "easing") {
            made.easing = self.read_easing(&easing)?;
        }
        made.delay = number("delay").unwrap_or(made.delay);
        made.end_delay = number("endDelay").unwrap_or(made.end_delay);
        if let Some(fill) = self.string_field(given, "fill") {
            made.fill = fill_named(&fill);
        }
        if let Some(direction) = self.string_field(given, "direction") {
            made.direction = direction_named(&direction);
        }
        *timing = made;
        Ok(())
    }

    /// Reads the pseudo-element a program named.
    ///
    /// # Errors
    ///
    /// Fails when it is none.
    pub fn read_pseudo(&self, value: Value) -> Result<Option<(PseudoKey, String)>> {
        let Some(text) = value.as_string().map(|text| text.to_string()) else {
            return Ok(None);
        };
        let key = text.starts_with(':').then(|| PseudoKey::find(&text));
        let Some(key) = key.flatten() else {
            let message = format!("'{text}' is not a valid pseudo-element.");
            return Err(self.fail_dom("SyntaxError", &message));
        };
        let is_old = !text.starts_with("::");
        let (name, rest) = text.split_at(text.find('(').unwrap_or(text.len()));
        let text = format!("{}{rest}", name.to_ascii_lowercase());
        let text = if is_old { format!(":{text}") } else { text };
        Ok(Some((key, text)))
    }

    /// Makes an effect from what a program gave. The options are a duration or
    /// a dictionary.
    ///
    /// # Errors
    ///
    /// Fails when something is not valid.
    pub fn new_effect(
        &self,
        proto: Obj,
        target: Option<NodeRef>,
        keyframes: Value,
        options: Value,
    ) -> Result<Obj> {
        let made = EffectData::default();
        made.target.set(target);
        if let Some(duration) = options.as_number() {
            if duration.is_nan() || duration < 0.0 {
                let message = "duration must be non-negative or auto";
                return Err(self.fail(ErrorKind::Type, message));
            }
            made.timing.borrow_mut().duration = Some(duration);
        } else {
            let mut timing = Timing::default();
            self.read_timing(options, &mut timing)?;
            *made.timing.borrow_mut() = timing;
            let composite = self.string_field(options, "composite");
            made.composite
                .set(composite_named(&composite.unwrap_or_default()));
            let iterations = self.string_field(options, "iterationComposite");
            made.accumulates
                .set(iterations.as_deref() == Some("accumulate"));
            if let Some((key, text)) = self.read_pseudo(self.field(options, "pseudoElement"))? {
                made.pseudo.set(Some(key));
                *made.pseudo_text.borrow_mut() = Some(text);
            }
        }
        let owner = target.map_or_else(|| self.document(), |target| target.owner());
        let base = self.base_url(owner).to_string();
        let read = self.read_keyframes(keyframes, &base)?;
        *made.keyframes.borrow_mut() = read;
        Ok(self.new_platform_with(proto, Interface::named("KeyframeEffect"), made))
    }

    /// Returns the timing as a dictionary.
    fn shown_timing(&self, own: &EffectData, resolves: bool) -> Obj {
        let timing = own.timing.borrow();
        let fill = match timing.fill {
            Fill::Auto if resolves => Fill::None,
            fill => fill,
        };
        let duration = match timing.duration {
            Some(duration) => duration.into(),
            None if resolves => Value::from(0),
            None => self.text("auto"),
        };
        self.object_with(&[
            ("delay", timing.delay.into()),
            ("endDelay", timing.end_delay.into()),
            ("fill", self.text(name_in(&FILLS, fill))),
            ("iterationStart", timing.iteration_start.into()),
            ("iterations", timing.iterations.into()),
            ("duration", duration),
            (
                "direction",
                self.text(name_in(&DIRECTIONS, timing.direction)),
            ),
            ("easing", self.text(&timing.easing.text)),
        ])
    }

    /// Returns the keyframes as programs see them. Those of styles have the
    /// values things begin and end with if they do not say them.
    fn shown_keyframes(&self, own: &EffectData) -> Value {
        let list = self.new_array(&[]);
        let add = |place: Option<f64>, at: f64, easing: &str, way: &str, shown: &[_]| {
            let made = self.object_with(&[
                ("offset", place.map_or(Value::NULL, Value::from)),
                ("computedOffset", at.into()),
                ("easing", self.text(easing)),
                ("composite", self.text(way)),
            ]);
            for (target, text) in shown {
                let target: &Target = target;
                let text: &String = text;
                let key = self.key_from(&shown_name(*target));
                self.put(made, key, self.text(text), Attributes::ALL);
            }
            self.push(list, made.into());
        };
        let edge = |at: f64| {
            let (easing, shown) = self.missing_values(own, at)?;
            (!shown.is_empty()).then_some((easing, shown))
        };
        if let Some((easing, shown)) = edge(0.0) {
            add(Some(0.0), 0.0, &easing, "replace", &shown);
        }
        for keyframe in &*own.keyframes.borrow() {
            let composite = keyframe
                .composite
                .map_or("auto", |composite| name_in(&COMPOSITES, composite));
            add(
                keyframe.offset,
                keyframe.place,
                &keyframe.easing.text,
                composite,
                &keyframe.shown,
            );
        }
        if let Some((easing, shown)) = edge(1.0) {
            add(Some(1.0), 1.0, &easing, "replace", &shown);
        }
        list.into()
    }
}

/// Makes a `KeyframeEffect`.
fn construct(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let source = args[0]
        .as_object()
        .filter(|_| args.len() < 2 || args[1].is_undefined());
    if let Some(source) = source.and_then(|source| data::<EffectData>(&source).map(|_| source)) {
        let old = effect(&source);
        let made = EffectData {
            target: old.target.clone(),
            pseudo: old.pseudo.clone(),
            pseudo_text: old.pseudo_text.clone(),
            timing: old.timing.clone(),
            keyframes: old.keyframes.clone(),
            composite: old.composite.clone(),
            usual: old.usual.clone(),
            accumulates: old.accumulates.clone(),
            animation: Cell::new(None),
        };
        let interface = Interface::named("KeyframeEffect");
        return Ok(web.new_platform_with(proto, interface, made).into());
    }
    let target = web.as_node(args[0]);
    let options = args.get(2).copied().unwrap_or(Value::UNDEFINED);
    Ok(web.new_effect(proto, target, args[1], options)?.into())
}

/// Makes the animation of an effect follow a change.
fn changed(web: &Web, this: Obj) {
    if let Some(animation) = effect(&this).animation.get() {
        web.effect_changed(animation);
    }
}

/// Changes the target of an effect.
const SET_TARGET: Func = |web, this, args| {
    web.with_moved_target(this, |own| own.target.set(web.as_node(args[0])));
    Ok(Value::UNDEFINED)
};

/// Changes the pseudo-element of an effect.
const SET_PSEUDO: Func = |web, this, args| {
    let (key, text) = web.read_pseudo(args[0])?.unzip();
    web.with_moved_target(this, |own| {
        own.pseudo.set(key);
        *own.pseudo_text.borrow_mut() = text;
    });
    Ok(Value::UNDEFINED)
};

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "AnimationEffect",
        &[
            call("getTiming", |web, this, _| {
                web.refresh_effect(this);
                Ok(web.shown_timing(effect(&this), false).into())
            }),
            call("getComputedTiming", |web, this, _| {
                web.refresh_effect(this);
                let own = effect(&this);
                let made = web.shown_timing(own, true);
                let animation = own.animation.get();
                let local = animation.and_then(|animation| web.current_time(animation));
                let moment = web.moment_of(this);
                let timing = own.timing.borrow();
                let shown = |number: Option<f64>| number.map_or(Value::NULL, Value::from);
                for (name, value) in [
                    ("startTime", 0.0.into()),
                    ("endTime", timing.end().into()),
                    ("activeDuration", timing.active().into()),
                    ("localTime", shown(local)),
                    ("progress", shown(moment.progress)),
                    ("currentIteration", shown(moment.iteration)),
                ] {
                    web.put(made, web.key(name), value, Attributes::ALL);
                }
                Ok(made.into())
            }),
            call("updateTiming", |web, this, args| {
                web.refresh_effect(this);
                let own = effect(&this);
                let mut timing = own.timing.borrow().clone();
                web.read_timing(args[0], &mut timing)?;
                *own.timing.borrow_mut() = timing;
                if let Some(animation) = own.animation.get() {
                    let has = |name: &str| !web.field(args[0], name).is_undefined();
                    web.timing_set(animation, &has);
                }
                changed(web, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "KeyframeEffect",
        &[
            call(NEW, construct),
            both(
                "target",
                |web, this, _| Ok(web.wrap_or_null(effect(&this).target.get())),
                SET_TARGET,
            ),
            both(
                "pseudoElement",
                |web, this, _| {
                    let text = effect(&this).pseudo_text.borrow();
                    Ok(web.optional(text.as_deref()))
                },
                SET_PSEUDO,
            ),
            both(
                "composite",
                |web, this, _| {
                    let composite = effect(&this).composite.get();
                    Ok(web.text(name_in(&COMPOSITES, composite)))
                },
                |web, this, args| {
                    let name = web.string(args[0]);
                    effect(&this).composite.set(composite_named(&name));
                    changed(web, this);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "iterationComposite",
                |web, this, _| {
                    let accumulates = effect(&this).accumulates.get();
                    Ok(web.text(if accumulates { "accumulate" } else { "replace" }))
                },
                |web, this, args| {
                    let accumulates = web.string(args[0]) == "accumulate";
                    effect(&this).accumulates.set(accumulates);
                    changed(web, this);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("getKeyframes", |web, this, _| {
                web.refresh_effect(this);
                Ok(web.shown_keyframes(effect(&this)))
            }),
            call("setKeyframes", |web, this, args| {
                web.refresh_effect(this);
                let own = effect(&this);
                let owner = own.target.get().map(|target| target.owner());
                let base = web.base_url(owner.unwrap_or_else(|| web.document()));
                let made = web.read_keyframes(args[0], &base.to_string())?;
                *own.keyframes.borrow_mut() = made;
                if let Some(animation) = own.animation.get() {
                    web.keyframes_set(animation);
                }
                changed(web, this);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
