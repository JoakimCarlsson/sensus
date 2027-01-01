//! The animations of documents: starting those that styles ask for, moving them
//! from picture to picture, and what styles are because of them.

use crate::animation::{Course, Origin, Pending, Replaced, animation, own};
use crate::document::{document_of, info};
use crate::effect::{
    Composite, Eased, EffectData, Fill, Keyframe, Moment, Phase, Timing, Values, composite_named,
    direction_named, effect, fill_named, value_in,
};
use crate::event;
use crate::idl::Interface;
use crate::scene::drawn_children;
use crate::sheets::Looks;
use crate::state::Live;
use crate::web::Web;
use css::block::{Block, LazyBlock, Target};
use css::cascade::PseudoKey;
use css::easing::Easing;
use css::sheet::{Rule, RuleKind};
use css::stage::Part;
use css::style::Style;
use css::{Moved, Property, Word};
use dom::{Atom, FastMap, FastSet, Kind, NodeRef};
use gc::{List, Marker, Trace};
use js::object::Obj;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;
use std::time::Duration;

/// An element or one of its pseudo-elements.
type Place = (NodeRef, Option<PseudoKey>);

/// The pseudo-elements that can have animations.
const PSEUDOS: [PseudoKey; 4] = [
    PseudoKey::Before,
    PseudoKey::After,
    PseudoKey::Marker,
    PseudoKey::Backdrop,
];

thread_local! {
    static VERSION: Cell<u64> = const { Cell::new(0) };
    /// Grows whenever it changed for elements that are not noted.
    static WIDE: Cell<u64> = const { Cell::new(0) };
    static TARGETS: Cell<u64> = const { Cell::new(1) };
    static NUMBER: Cell<u64> = const { Cell::new(0) };
}

/// Returns a number that grows whenever animations change styles.
pub fn version() -> u64 {
    VERSION.get()
}

/// Returns a number that grows whenever they can do so for elements that are not
/// noted.
pub fn wide_version() -> u64 {
    WIDE.get()
}

/// Says that animations change styles.
pub fn shake() {
    VERSION.set(VERSION.get() + 1);
    WIDE.set(WIDE.get() + 1);
}

/// An event about an animation that programs are told about with the next
/// picture.
struct Waiting {
    /// The animation.
    animation: Obj,
    /// What the event happens to.
    target: Obj,
    /// The event.
    event: Obj,
    /// When it happened.
    time: Option<f64>,
}

/// What is known about the animations of a document.
#[derive(Default)]
pub struct Motion {
    /// The time of the last picture.
    clock: Cell<f64>,
    /// The task in which it was set.
    turn: Cell<u64>,
    /// The timeline of the document.
    pub timeline: Cell<Option<Obj>>,
    /// The animations that may have an effect or will have one.
    list: RefCell<Vec<Obj>>,
    /// Those by what they are for.
    index: RefCell<FastMap<Place, Vec<Obj>>>,
    /// The version of the targets the index is for.
    indexed: Cell<u64>,
    /// The animations styles name, in their order.
    styled: RefCell<FastMap<Place, Vec<Obj>>>,
    /// The styles when they were looked at last.
    before: RefCell<FastMap<Place, Rc<Style>>>,
    /// Events that wait for the next picture.
    events: RefCell<Vec<Waiting>>,
    /// Whether style sheets speak of animations or transitions.
    pub is_used: Cell<bool>,
    /// The versions of the document and states that were looked at last.
    seen: Cell<Option<(u64, u64)>>,
    /// The turn of the styles that were looked at last.
    turned: Cell<Option<u64>>,
    /// Whether styles are being looked at.
    is_flushing: Cell<bool>,
    /// The elements with animations that changed.
    shaken: RefCell<Vec<NodeRef>>,
    /// The timer for the next picture that matters.
    wake: Cell<u32>,
    /// The last animation that has an effect while its styles are committed.
    limit: Cell<Option<Obj>>,
}

unsafe impl Trace for Motion {
    fn trace(&self, marker: &mut Marker) {
        self.timeline.trace(marker);
        self.list.borrow().trace(marker);
        for ((node, _), list) in &*self.styled.borrow() {
            node.trace(marker);
            list.trace(marker);
        }
        for (node, _) in self.before.borrow().keys() {
            node.trace(marker);
        }
        for waiting in &*self.events.borrow() {
            waiting.animation.trace(marker);
            waiting.target.trace(marker);
            waiting.event.trace(marker);
        }
        self.limit.trace(marker);
        self.shaken.borrow().trace(marker);
    }
}

impl Motion {
    /// Returns the number of the next animation.
    pub fn next_number() -> u64 {
        NUMBER.set(NUMBER.get() + 1);
        NUMBER.get()
    }

    /// Returns the elements whose animations changed, once.
    pub fn take_shaken(&self) -> Vec<NodeRef> {
        self.shaken.take()
    }

    /// Notes that the styles of elements are to be looked at again.
    pub fn look_again(&self) {
        self.seen.set(None);
    }

    /// Notes that a style sheet or attribute may speak of animations.
    pub fn read(&self, text: &str) {
        if !self.is_used.get() && (text.contains("animation") || text.contains("transition")) {
            self.is_used.set(true);
        }
    }
}

/// Returns which animations go before others: those of transitions, then those
/// of styles, then those of programs.
fn compare(one: Obj, other: Obj) -> Ordering {
    let (own, to) = (animation(&one), animation(&other));
    let rank = |origin: &Origin, has_owner: bool| match origin {
        Origin::Transition(_) if has_owner => 0,
        Origin::Style { .. } if has_owner => 1,
        _ => 2,
    };
    let ranks = (
        rank(&own.origin, own.owner.get().is_some()),
        rank(&to.origin, to.owner.get().is_some()),
    );
    if ranks.0 != ranks.1 || ranks.0 == 2 {
        let numbers = own.number.get().cmp(&to.number.get());
        return ranks.0.cmp(&ranks.1).then(numbers);
    }
    let (Some(place), Some(other_place)) = (own.owner.get(), to.owner.get()) else {
        return Ordering::Equal;
    };
    if place.0 != other_place.0 {
        return if crate::node::is_before(place.0, other_place.0) {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let part = |key: Option<PseudoKey>| match key {
        None => 0,
        Some(PseudoKey::Marker) => 1,
        Some(PseudoKey::Before) => 2,
        Some(PseudoKey::After) => 4,
        Some(PseudoKey::Transition(..)) => 5,
        Some(_) => 3,
    };
    part(place.1)
        .cmp(&part(other_place.1))
        .then_with(|| match (place.1, other_place.1) {
            (
                Some(PseudoKey::Transition(part, name)),
                Some(PseudoKey::Transition(other, other_name)),
            ) => crate::transition::rank(place.0, part, name)
                .cmp(&crate::transition::rank(place.0, other, other_name)),
            _ => Ordering::Equal,
        })
        .then_with(|| match (&own.origin, &to.origin) {
            (Origin::Style { index, .. }, Origin::Style { index: other, .. }) => {
                index.get().cmp(&other.get())
            }
            (Origin::Transition(one), Origin::Transition(other)) => {
                let numbers = own.number.get().cmp(&to.number.get());
                numbers.then_with(|| one.target.name().cmp(other.target.name()))
            }
            _ => Ordering::Equal,
        })
}

/// Returns the value of a list for a number, from the start again if it is too
/// short.
fn cycled(style: &Style, property: Property, number: usize) -> css::Value {
    let value = style.get(property);
    let count = value.layers().count().max(1);
    let found = value.layers().nth(number % count);
    found
        .and_then(<[css::Value]>::first)
        .cloned()
        .unwrap_or(Word::NONE.into())
}

/// Returns a time in milliseconds.
fn milliseconds(value: &css::Value) -> Option<f64> {
    value.canonical().map(|seconds| seconds * 1000.0)
}

/// Returns an easing with its text.
fn eased(value: &css::Value) -> Eased {
    Eased {
        easing: Easing::of(value),
        text: value.to_string().into(),
    }
}

/// Returns the name a value is.
fn name_of(value: &css::Value) -> Option<Atom> {
    match value {
        css::Value::Name(name) => Some(*name),
        css::Value::Text(text) => Some(Atom::new(text)),
        css::Value::Word(Word::NONE) => None,
        css::Value::Word(word) => Some(Atom::new(word.name())),
        _ => None,
    }
}

/// Returns the text of a pseudo-element of an element. Names that a transition
/// of a part of a page makes up are not told.
fn pseudo_text(node: NodeRef, key: PseudoKey) -> String {
    let text = match key {
        PseudoKey::Before => "::before",
        PseudoKey::After => "::after",
        PseudoKey::Marker => "::marker",
        PseudoKey::Transition(part, name) => {
            let mut text = format!("::{}", part.name());
            if let Some(name) = name {
                text.push('(');
                let is_root = crate::document::root_element(node.owner()) == Some(node);
                let is_own = !is_root
                    && ["-ua-element-", "-ua-id-"]
                        .iter()
                        .any(|start| name.as_str().starts_with(start));
                match is_own {
                    true => text.push_str("match-element"),
                    false => css::value::write_name(&mut text, name.as_str()),
                }
                text.push(')');
            }
            return text;
        }
        _ => "",
    };
    text.to_owned()
}

/// Reports whether an element asks with `interpolate-size` for something
/// between a keyword for a size and a length.
fn sizes_keywords(style: &Style) -> bool {
    style.word(Property::INTERPOLATE_SIZE) == Word::ALLOW_KEYWORDS
}

/// Returns the timing styles ask for.
fn timing_of(style: &Style, number: usize) -> Timing {
    let get = |property: Property| cycled(style, property, number);
    let word = |property: Property| get(property).word().map_or("", Word::name);
    let iterations = get(Property::ANIMATION_ITERATION_COUNT);
    Timing {
        delay: milliseconds(&get(Property::ANIMATION_DELAY)).unwrap_or(0.0),
        end_delay: 0.0,
        fill: match fill_named(word(Property::ANIMATION_FILL_MODE)) {
            Fill::Auto => Fill::None,
            fill => fill,
        },
        iteration_start: 0.0,
        iterations: iterations.number().unwrap_or(match iterations.word() {
            Some(Word::INFINITE) => f64::INFINITY,
            _ => 1.0,
        }),
        duration: Some(milliseconds(&get(Property::ANIMATION_DURATION)).unwrap_or(0.0)),
        direction: direction_named(word(Property::ANIMATION_DIRECTION)),
        easing: Eased::default(),
    }
}

/// Reports whether a property cannot be animated.
fn is_fixed(property: Property) -> bool {
    let name = property.name();
    name.starts_with("animation")
        || name.starts_with("transition")
        || matches!(
            property,
            Property::DIRECTION | Property::WRITING_MODE | Property::UNICODE_BIDI
        )
}

/// Returns the keyframes of a rule for an animation of a style.
fn keyframes_of(rule: &Rule, style: &Style, number: usize) -> Vec<Keyframe> {
    let usual = eased(&cycled(style, Property::ANIMATION_TIMING_FUNCTION, number));
    let way = cycled(style, Property::ANIMATION_COMPOSITION, number);
    let way = composite_named(way.word().map_or("", Word::name));
    let mut made: Vec<Keyframe> = Vec::new();
    for inner in &*rule.rules.borrow() {
        let RuleKind::Keyframe(places, block) = &inner.kind else {
            continue;
        };
        let block = block.get();
        let find = |property: Property| {
            let value = block.value(Target::Known(property))?;
            let is_usable = !value.word().is_some_and(Word::is_global)
                && !matches!(value, css::Value::Raw(_) | css::Value::Part(..));
            is_usable.then(|| value.clone())
        };
        let easing = find(Property::ANIMATION_TIMING_FUNCTION).map(|value| eased(&value));
        let composite = find(Property::ANIMATION_COMPOSITION);
        let composite = composite.and_then(|value| value.word());
        let list = block.list.iter().filter(|each| {
            !each.is_important
                && !matches!(each.target, Target::Known(property) if is_fixed(property))
        });
        let own = Block {
            list: list.cloned().collect(),
        };
        for place in &*places.borrow() {
            made.push(Keyframe {
                offset: Some(*place),
                place: *place,
                easing: easing.clone().unwrap_or_else(|| usual.clone()),
                composite: Some(composite.map_or(way, |word| composite_named(word.name()))),
                block: Rc::new(own.clone().into()),
                shown: Vec::new(),
            });
        }
    }
    made.sort_by(|one, other| one.place.total_cmp(&other.place));
    let mut merged: Vec<Keyframe> = Vec::with_capacity(made.len());
    for keyframe in made {
        let own = keyframe.block.get().list.clone();
        for earlier in merged.iter().rev() {
            if earlier.place != keyframe.place {
                break;
            }
            let mut block = earlier.block.get_mut();
            block
                .list
                .retain(|each| !own.iter().any(|new| new.target == each.target));
        }
        let same = merged.iter_mut().rev().find(|earlier| {
            earlier.place == keyframe.place
                && earlier.easing == keyframe.easing
                && earlier.composite == keyframe.composite
        });
        match same {
            Some(earlier) => earlier.block.get_mut().list.extend(own),
            None => merged.push(keyframe),
        }
    }
    for keyframe in &mut merged {
        let block = keyframe.block.get();
        let shown = block.list.iter();
        keyframe.shown = shown
            .map(|each| (each.target, each.value.to_string()))
            .collect();
    }
    merged
}

/// Reports whether two lists of keyframes are the same.
fn is_same(one: &[Keyframe], other: &[Keyframe]) -> bool {
    one.len() == other.len()
        && one.iter().zip(other).all(|(one, other)| {
            one.place == other.place
                && one.easing == other.easing
                && one.composite == other.composite
                && *one.block.get() == *other.block.get()
        })
}

/// How a property changes from one value to another.
#[derive(Clone)]
struct Transit {
    /// How long it waits, in milliseconds.
    delay: f64,
    /// How long it takes.
    duration: f64,
    /// How it speeds up.
    easing: css::Value,
    /// Whether it also changes if there is nothing between the values.
    allows_jumps: bool,
}

/// Returns how the properties of a style change.
fn transits(style: &Style, before: &Style) -> Vec<(Target, Transit)> {
    let flow = style.flow();
    let mut found: Vec<(Target, Transit)> = Vec::new();
    let names = style.get(Property::TRANSITION_PROPERTY);
    for (number, name) in names.layers().enumerate() {
        let transit = Transit {
            delay: milliseconds(&cycled(style, Property::TRANSITION_DELAY, number)).unwrap_or(0.0),
            duration: milliseconds(&cycled(style, Property::TRANSITION_DURATION, number))
                .unwrap_or(0.0)
                .max(0.0),
            easing: cycled(style, Property::TRANSITION_TIMING_FUNCTION, number),
            allows_jumps: cycled(style, Property::TRANSITION_BEHAVIOR, number)
                .is(Word::ALLOW_DISCRETE),
        };
        let mut add = |target: Target| {
            let target = match target {
                Target::Known(property) if is_fixed(property) => return,
                Target::Known(property) => Target::Known(property.physical(flow)),
                custom => custom,
            };
            found.push((target, transit.clone()));
        };
        let Some(name) = name.first() else { continue };
        if name.is(Word::ALL) {
            let plain = Property::longs().filter(|property| !property.is_logical());
            plain.for_each(|property| add(Target::Known(property)));
            if !Rc::ptr_eq(&style.custom, &before.custom) {
                let mut names = style.custom.names();
                names.extend(before.custom.names());
                names.sort_by_key(|name| name.as_str());
                names.dedup();
                names.into_iter().for_each(|name| add(Target::Custom(name)));
            }
            continue;
        }
        let Some(name) = name_of(name) else { continue };
        match Target::find(name.as_str()) {
            Some(Target::Known(property)) if property.is_shorthand() => {
                let longs = property.longhands().iter();
                longs.for_each(|property| add(Target::Known(*property)));
            }
            Some(target) => add(target),
            None => {}
        }
    }
    found
}

/// Reports whether a pseudo-element with a style is shown.
fn is_generated(key: PseudoKey, style: &Style) -> bool {
    let content = style.get(Property::CONTENT);
    let is_empty = content.is(Word::NONE) || content.is(Word::NORMAL);
    let is_plain = matches!(
        key,
        PseudoKey::Marker | PseudoKey::Backdrop | PseudoKey::Transition(..)
    );
    !style.get(Property::DISPLAY).is(Word::NONE) && (is_plain || !is_empty)
}

impl Web {
    /// Returns the time of the last picture of a document.
    pub fn clock(&self, document: NodeRef) -> f64 {
        let Some(info) = info(document) else {
            return 0.0;
        };
        let motion = &info.motion;
        let is_new = motion.turn.replace(self.turn.get()) != self.turn.get();
        if is_new && !self.is_frame_due.get() {
            self.set_clock(document);
        }
        motion.clock.get()
    }

    /// Sets the time of the last picture to now.
    pub fn set_clock(&self, document: NodeRef) {
        let Some(info) = info(document) else { return };
        let Some(scope) = info.global.get().and_then(|global| self.scope_of(global)) else {
            return;
        };
        let motion = &info.motion;
        motion.turn.set(self.turn.get());
        motion
            .clock
            .set(self.in_realm(scope.realm(), || self.now()));
        if !motion.list.borrow().is_empty() {
            shake();
        }
    }

    /// Says that animations are for something else now.
    pub fn targets_changed(&self) {
        TARGETS.set(TARGETS.get() + 1);
        shake();
    }

    /// Returns the document an animation belongs to.
    fn document_for_animation(&self, object: Obj) -> Option<NodeRef> {
        let own = animation(&object);
        let target = own
            .effect
            .get()
            .and_then(|object| effect(&object).target.get());
        let place = target.or(own.owner.get().map(|(node, _)| node));
        Some(place.map_or_else(|| self.document(), |node| node.owner()))
    }

    /// Says that what an animation does changed, for what it is for.
    pub fn shake_for(&self, object: Obj) {
        let what = animation(&object).effect.get();
        let target = what.and_then(|what| effect(&what).target.get());
        let Some((node, info)) = target.and_then(|node| Some((node, info(node.owner())?))) else {
            shake();
            return;
        };
        VERSION.set(VERSION.get() + 1);
        let mut shaken = info.motion.shaken.borrow_mut();
        if shaken.last() != Some(&node) {
            shaken.push(node);
        }
    }

    /// Puts the animations at a place in order after some got another origin. An
    /// index that is out of date can name animations that are gone, and is put in
    /// order once it is made again.
    fn sort_again(&self, place: Place) {
        let Some(info) = info(place.0.owner()) else {
            return;
        };
        if info.motion.indexed.get() != TARGETS.get() {
            return;
        }
        if let Some(list) = info.motion.index.borrow_mut().get_mut(&place) {
            list.sort_by(|one, other| compare(*one, *other));
        }
    }

    /// Follows an animation from now on.
    pub fn enlist(&self, object: Obj) {
        let Some(info) = self.document_for_animation(object).and_then(info) else {
            return;
        };
        let mut list = info.motion.list.borrow_mut();
        if !list.contains(&object) {
            list.push(object);
            drop(list);
            let is_indexed = info.motion.indexed.get() == TARGETS.get();
            TARGETS.set(TARGETS.get() + 1);
            self.shake_for(object);
            if is_indexed {
                self.add_to_index(object, &info.motion);
                info.motion.indexed.set(TARGETS.get());
            }
            self.want_frame();
        }
    }

    /// Adds an animation to those of what it is for.
    fn add_to_index(&self, object: Obj, motion: &Motion) {
        let Some(own) = animation(&object).effect.get() else {
            return;
        };
        let own = effect(&own);
        let Some(target) = own.target.get() else {
            return;
        };
        let mut index = motion.index.borrow_mut();
        let list = index.entry((target, own.pseudo.get())).or_default();
        list.push(object);
        list.sort_by(|one, other| compare(*one, *other));
    }

    /// Returns the animations of an element or pseudo-element, the weakest
    /// first.
    fn animations_at(&self, place: Place) -> Vec<Obj> {
        let Some(info) = info(place.0.owner()) else {
            return Vec::new();
        };
        let motion = &info.motion;
        if motion.list.borrow().is_empty() {
            return Vec::new();
        }
        if motion.indexed.replace(TARGETS.get()) != TARGETS.get() {
            let mut index: FastMap<Place, Vec<Obj>> = FastMap::default();
            for object in &*motion.list.borrow() {
                let own = animation(object).effect.get();
                let own = own.as_ref().map(effect);
                if let Some(target) = own.and_then(|own| own.target.get()) {
                    let key = own.and_then(|own| own.pseudo.get());
                    index.entry((target, key)).or_default().push(*object);
                }
            }
            for list in index.values_mut() {
                list.sort_by(|one, other| compare(*one, *other));
            }
            *motion.index.borrow_mut() = index;
        }
        let index = motion.index.borrow();
        index.get(&place).cloned().unwrap_or_default()
    }

    /// Returns the values that the keyframes of an animation of styles do not say
    /// for their beginning or end, as the element has them without animations,
    /// and how they change. Returns nothing for other animations.
    pub fn missing_values(
        &self,
        what: &EffectData,
        at: f64,
    ) -> Option<(String, Vec<(Target, String)>)> {
        let own = what.animation.get()?;
        let Origin::Style { index, .. } = &animation(&own).origin else {
            return None;
        };
        let mut missing: Vec<Target> = Vec::new();
        let keyframes = what.keyframes.borrow();
        for keyframe in &*keyframes {
            for (target, _) in &keyframe.shown {
                let has_it = |other: &Keyframe| {
                    other.place == at && other.shown.iter().any(|(own, _)| own == target)
                };
                if !missing.contains(target) && !keyframes.iter().any(has_it) {
                    missing.push(*target);
                }
            }
        }
        if missing.is_empty() {
            return None;
        }
        let node = what.target.get()?;
        let calm = Live {
            web: self,
            document: node.owner(),
            is_calm: true,
        };
        let looks = self.looks(node.owner());
        let style = match what.pseudo.get() {
            Some(key) => looks.styles.calm_pseudo_in_full(node, key, &calm)?,
            None => looks.styles.calm(node, &calm),
        };
        let easing = cycled(&style, Property::ANIMATION_TIMING_FUNCTION, index.get());
        let values = missing.into_iter().map(|target| {
            let text = match target {
                Target::Known(property) => style.get(property).to_string(),
                Target::Custom(name) => {
                    let value = style.custom.get(name);
                    value.map_or(String::new(), |value| value.to_string())
                }
            };
            (target, text)
        });
        Some((easing.to_string(), values.collect()))
    }

    /// Reports whether the view transition of an element has pseudo-elements
    /// with animations that are not over.
    pub fn has_moving_parts(&self, node: NodeRef) -> bool {
        let Some(info) = info(node.owner()) else {
            return false;
        };
        let list = info.motion.list.borrow();
        list.iter().any(|object| {
            let own = animation(object);
            let is_part = own.effect.get().is_some_and(|what| {
                let what = effect(&what);
                what.target.get() == Some(node)
                    && matches!(what.pseudo.get(), Some(PseudoKey::Transition(..)))
            });
            is_part
                && (own.pending.get() != Pending::None
                    || matches!(self.play_state(*object), "running" | "paused"))
        })
    }

    /// Returns the keyframes with a name for an element or pseudo-element.
    fn keyframes_for(&self, place: Place, name: Atom, looks: &Looks) -> Option<Rc<Rule>> {
        let (node, key) = place;
        if let Some(PseudoKey::Transition(part, group)) = key {
            let is_inner = part == Part::Children;
            if (is_inner || part == Part::Group) && crate::capture::is_move(name, is_inner) {
                let parts = self.parts_of(node)?;
                let group = &parts.groups[parts.find(group?)?];
                return match is_inner {
                    true => group.inner_keyframes.clone(),
                    false => group.keyframes.clone(),
                };
            }
        }
        let found = looks.styles.keyframes(node, name);
        found.or_else(|| looks.styles.own_keyframes(name))
    }

    /// Reports whether an element or pseudo-element has animations.
    pub fn is_moving(&self, node: NodeRef, key: Option<PseudoKey>) -> bool {
        !self.animations_at((node, key)).is_empty()
    }

    /// Reports whether an element has animations that are not over and make it
    /// painted as a whole, even before they start.
    pub fn is_stacking(&self, node: NodeRef, style: &Style) -> bool {
        const STACKING: [Property; 11] = [
            Property::OPACITY,
            Property::TRANSFORM,
            Property::TRANSLATE,
            Property::ROTATE,
            Property::SCALE,
            Property::PERSPECTIVE,
            Property::FILTER,
            Property::BACKDROP_FILTER,
            Property::CLIP_PATH,
            Property::MASK_IMAGE,
            Property::MIX_BLEND_MODE,
        ];
        self.animations_at((node, None)).into_iter().any(|object| {
            let moment = self.moment_of_animation(object);
            let is_over = moment.progress.is_none() && moment.phase != Phase::Before;
            !is_over
                && animation(&object).effect.get().is_some_and(|what| {
                    let targets = effect(&what).targets(style.flow());
                    let stacks = |target: &Target| matches!(target, Target::Known(own) if STACKING.contains(own));
                    targets.iter().any(stacks)
                })
        })
    }

    /// Returns what the animations of an element or pseudo-element set now.
    pub fn moved(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        base: &Rc<Style>,
        work: &dyn Fn(&Rc<LazyBlock>) -> Rc<Style>,
    ) -> Moved {
        let limit = info(node.owner()).and_then(|info| info.motion.limit.get());
        let looks = info(node.owner()).and_then(|info| info.looks.borrow().clone());
        let syntax = |name: Atom| {
            let found = looks.as_ref()?.styles.registration(node, name)?;
            Some(found.syntax)
        };
        let flow = base.flow();
        let mut stack: FastMap<Target, css::Value> = FastMap::default();
        let mut strongest = Block::default();
        for object in self.animations_at((node, key)) {
            let own = animation(&object);
            let is_last = limit == Some(object);
            if own.replaced.get() == Replaced::Removed && !is_last {
                continue;
            }
            let Some(what) = own.effect.get() else {
                continue;
            };
            let moment = match is_last {
                true => self.last_moment_of(what),
                false => self.moment_of(what),
            };
            let Some(progress) = moment.progress else {
                continue;
            };
            let what = effect(&what);
            let is_own = own.changed.get() & own::KEYFRAMES == 0 && own.owner.get().is_some();
            if let Origin::Transition(course) = &own.origin
                && is_own
            {
                let value = self.course_value(course, progress, base, &syntax);
                strongest.push(course.target, value, false);
                continue;
            }
            let keyframes = what.keyframes.borrow();
            let styles: Vec<Rc<Style>> = keyframes.iter().map(|each| work(&each.block)).collect();
            drop(keyframes);
            for target in what.targets(flow) {
                let below = |target: Target| {
                    stack
                        .get(&target)
                        .cloned()
                        .or_else(|| value_in(base, target))
                };
                let scene = Values {
                    styles: &styles,
                    below: &below,
                    flow,
                    current: base.color(),
                    syntax: &syntax,
                    sizes_keywords: sizes_keywords(base),
                };
                if let Some(value) = what.value(target, moment, &scene) {
                    stack.insert(target, value);
                }
            }
            if is_last {
                break;
            }
        }
        let pack = |block: Block| (!block.list.is_empty()).then(|| Rc::new(block.into()));
        let list = stack
            .into_iter()
            .map(|(target, value)| css::block::Declaration {
                target,
                value,
                is_important: false,
            });
        Moved {
            animations: pack(Block {
                list: list.collect(),
            }),
            transitions: pack(strongest),
        }
    }

    /// Returns the value a transition has.
    fn course_value(
        &self,
        course: &Course,
        progress: f64,
        style: &Style,
        syntax: &dyn Fn(Atom) -> Option<String>,
    ) -> css::Value {
        let scene = Values {
            styles: &[],
            below: &|_| None,
            flow: style.flow(),
            current: style.color(),
            syntax,
            sizes_keywords: sizes_keywords(style),
        };
        scene.between(course.target, &course.start, &course.end, progress)
    }

    /// Returns the values an animation leaves behind in the `style` attribute.
    pub fn committed_values(&self, object: Obj, node: NodeRef) -> Vec<(Target, css::Value)> {
        let Some(info) = info(node.owner()) else {
            return Vec::new();
        };
        self.enlist(object);
        info.motion.limit.set(Some(object));
        shake();
        let style = self.style_of(node);
        info.motion.limit.set(None);
        shake();
        let Some(what) = animation(&object).effect.get() else {
            return Vec::new();
        };
        let targets = effect(&what).targets(style.flow());
        let values = targets.into_iter();
        values
            .filter_map(|target| Some((target, value_in(&style, target)?)))
            .collect()
    }

    /// Reports whether an element and all around it are shown.
    pub fn is_rendered(&self, node: NodeRef) -> bool {
        let mut at = Some(node);
        while let Some(node) = at.filter(|node| node.kind() == Kind::Element) {
            if info(node.owner()).is_none() {
                return false;
            }
            if self.style_of(node).get(Property::DISPLAY).is(Word::NONE) {
                return false;
            }
            at = crate::scene::shown_parent(self, node);
        }
        true
    }

    /// Returns the animations of a document that matter and fit, the weakest
    /// first.
    pub fn current_animations(
        &self,
        document: NodeRef,
        fits: impl Fn(NodeRef, Option<PseudoKey>) -> bool,
    ) -> Vec<Obj> {
        let Some(info) = info(document) else {
            return Vec::new();
        };
        let list = info.motion.list.borrow().clone();
        let mut found: Vec<Obj> = list
            .into_iter()
            .filter(|object| {
                let own = animation(object);
                let what = own.effect.get();
                let what = what.as_ref().map(effect);
                let target = what.and_then(|what| what.target.get());
                target.is_some_and(|target| {
                    crate::node::is_connected(target)
                        && fits(target, what.and_then(|what| what.pseudo.get()))
                }) && own.replaced.get() != Replaced::Removed
                    && self.matters(*object)
            })
            .collect();
        found.sort_by(|one, other| compare(*one, *other));
        found
    }

    /// Reports whether an animation has an effect or will have one.
    fn matters(&self, object: Obj) -> bool {
        let moment = self.moment_of_animation(object);
        let is_forward = animation(&object).speed() > 0.0;
        moment.progress.is_some()
            || match moment.phase {
                Phase::Active => true,
                Phase::Before => is_forward,
                Phase::After => animation(&object).speed() < 0.0,
                Phase::Idle => false,
            }
    }

    /// Queues an event about an animation for the next picture.
    pub fn queue_event(&self, object: Obj, target: Obj, made: Obj, time: Option<f64>) {
        let Some(info) = self.document_for_animation(object).and_then(info) else {
            return;
        };
        info.motion.events.borrow_mut().push(Waiting {
            animation: object,
            target,
            event: made,
            time,
        });
        self.want_frame();
    }

    /// Queues an event of an animation of styles or a transition.
    fn queue_phase(&self, object: Obj, kind: &str, elapsed: f64, time: Option<f64>) {
        let own = animation(&object);
        let Some((node, key)) = own.owner.get() else {
            return;
        };
        let realm = self.realm_for(node);
        self.in_realm(realm, || {
            let (interface, name, what) = match &own.origin {
                Origin::Style { name, .. } => ("AnimationEvent", "animationName", name.as_str()),
                Origin::Transition(course) => {
                    ("TransitionEvent", "propertyName", course.target.name())
                }
                Origin::Program => return,
            };
            let fields = [
                (name, self.text(what)),
                ("elapsedTime", (elapsed / 1000.0).into()),
                (
                    "pseudoElement",
                    self.text(&key.map_or(String::new(), |key| pseudo_text(node, key))),
                ),
                ("animation", object.into()),
            ];
            let interface = Interface::find(interface.as_bytes()).expect("it exists");
            let made = event::new_event(self, interface, kind, event::flag::BUBBLES, &fields);
            self.queue_event(object, self.wrapper(node), made, time);
        });
    }

    /// Tells programs that an animation of styles or a transition was canceled.
    pub fn tell_canceled(&self, object: Obj, before: Moment) {
        let own = animation(&object);
        let told = own.told.get().0;
        let is_transition = matches!(own.origin, Origin::Transition(_));
        if told == Phase::Idle || told == Phase::After {
            return;
        }
        let Some(what) = own.effect.get() else { return };
        let timing = effect(&what).timing.borrow();
        let elapsed = match before.phase {
            Phase::Before => 0.0,
            Phase::After => timing.active(),
            _ => {
                let local = self.current_time(object).unwrap_or(0.0);
                (local - timing.delay).clamp(0.0, timing.active())
            }
        };
        let kind = if is_transition {
            "transitioncancel"
        } else {
            "animationcancel"
        };
        self.queue_phase(object, kind, elapsed, None);
    }

    /// Tells programs where an animation of styles or a transition is now, if
    /// that changed.
    fn tell_phase(&self, object: Obj) {
        let own = animation(&object);
        let Some(what) = own.effect.get() else { return };
        if own.owner.get().is_none() {
            return;
        }
        let is_transition = matches!(own.origin, Origin::Transition(_));
        let moment = self.moment_of(what);
        let (before, last) = own.told.get();
        let mut phase = moment.phase;
        if own.pending.get() == Pending::Play && before == Phase::Idle && phase != Phase::Idle {
            if !is_transition {
                return;
            }
            phase = Phase::Before;
        }
        let iteration = moment.iteration.unwrap_or(0.0);
        own.told.set((phase, iteration));
        let timing = effect(&what).timing.borrow().clone();
        let active = timing.active();
        let first = (-timing.delay).min(active).max(0.0);
        let final_time = (timing.end() - timing.delay).min(active).max(0.0);
        let origin = own.start.get();
        let at = |local: f64| origin.map(|start| start + local / own.speed().abs().max(1e-9));
        let started = at(timing.delay.max(0.0));
        let ended = at(timing.delay + active);
        let tell = |kind: &str, elapsed: f64, time: Option<f64>| {
            self.queue_phase(object, kind, elapsed, time);
        };
        if is_transition {
            match (before, phase) {
                (Phase::Idle, Phase::Before) => tell("transitionrun", first, at(0.0)),
                (Phase::Idle, Phase::Active) => {
                    tell("transitionrun", first, at(0.0));
                    tell("transitionstart", first, started);
                }
                (Phase::Idle, Phase::After) => {
                    tell("transitionrun", first, at(0.0));
                    tell("transitionstart", first, started);
                    tell("transitionend", final_time, ended);
                }
                (Phase::Before, Phase::Active) => tell("transitionstart", first, started),
                (Phase::Before, Phase::After) => {
                    tell("transitionstart", first, started);
                    tell("transitionend", final_time, ended);
                }
                (Phase::Active, Phase::After) => tell("transitionend", final_time, ended),
                (Phase::Active, Phase::Before) => tell("transitionend", 0.0, started),
                (Phase::After, Phase::Active) => tell("transitionstart", final_time, ended),
                (Phase::After, Phase::Before) => {
                    tell("transitionstart", final_time, ended);
                    tell("transitionend", 0.0, started);
                }
                _ => {}
            }
            return;
        }
        match (before, phase) {
            (Phase::Idle | Phase::Before, Phase::Active) => tell("animationstart", first, started),
            (Phase::Idle | Phase::Before, Phase::After) => {
                tell("animationstart", first, started);
                tell("animationend", final_time, ended);
            }
            (Phase::Active, Phase::Before) => tell("animationend", 0.0, started),
            (Phase::Active, Phase::Active) if last != iteration => {
                let boundary = if last > iteration {
                    iteration + 1.0
                } else {
                    iteration
                };
                let elapsed = (boundary - timing.iteration_start) * timing.duration.unwrap_or(0.0);
                tell("animationiteration", elapsed, at(timing.delay + elapsed));
            }
            (Phase::Active, Phase::After) => tell("animationend", final_time, ended),
            (Phase::After, Phase::Active) => tell("animationstart", final_time, ended),
            (Phase::After, Phase::Before) => {
                tell("animationstart", final_time, ended);
                tell("animationend", 0.0, started);
            }
            _ => {}
        }
    }

    /// Moves the animations of a document to the time of a new picture and tells
    /// programs what happened.
    pub fn run_motion(&self, document: NodeRef) {
        let Some(info) = info(document) else { return };
        let motion = &info.motion;
        self.set_clock(document);
        if motion.list.borrow().is_empty() && motion.events.borrow().is_empty() {
            return;
        }
        let Some(scope) = info.global.get().and_then(|global| self.scope_of(global)) else {
            return;
        };
        let list = List::from_vec(&self.heap, motion.list.borrow().clone());
        self.enter(scope.realm(), || {
            for object in list.iter() {
                self.update_finished(*object, false, false);
                self.settle(*object);
                self.tell_phase(*object);
            }
            self.replace_animations(&list);
            Ok(())
        });
        self.tell_events(document);
        let before = motion.list.borrow().len();
        motion.list.borrow_mut().retain(|object| {
            let own = animation(object);
            own.replaced.get() != Replaced::Removed
                && (own.pending.get() != Pending::None
                    || matches!(self.play_state(*object), "running" | "paused")
                    || self.matters(*object))
        });
        if motion.list.borrow().len() != before {
            self.targets_changed();
        }
    }

    /// Dispatches the events of animations that wait.
    fn tell_events(&self, document: NodeRef) {
        let Some(info) = info(document) else { return };
        let mut events = info.motion.events.take();
        events.sort_by(|one, other| {
            let times = match (one.time, other.time) {
                (Some(one), Some(other)) => {
                    (one * 1000.0).round().total_cmp(&(other * 1000.0).round())
                }
                (one, other) => one.is_some().cmp(&other.is_some()),
            };
            times.then_with(|| compare(one.animation, other.animation))
        });
        let pairs = events.iter().flat_map(|each| [each.target, each.event]);
        let held = List::from_vec(&self.heap, pairs.collect());
        for pair in held.chunks(2) {
            let realm = self.realm_for(document);
            self.enter(realm, || {
                event::dispatch(self, pair[0], pair[1]);
                Ok(())
            });
        }
    }

    /// Drops finished animations of programs that others hide.
    fn replace_animations(&self, list: &[Obj]) {
        let can_go = |object: &Obj| {
            let own = animation(object);
            own.replaced.get() != Replaced::Removed
                && matches!(own.origin, Origin::Program)
                && own.timeline.get().is_some()
                && self.play_state(*object) == "finished"
                && self.moment_of_animation(*object).progress.is_some()
        };
        let mut over: Vec<Obj> = list.iter().copied().filter(can_go).collect();
        if over.len() < 2 {
            return;
        }
        over.sort_by(|one, other| compare(*one, *other));
        let mut hidden: FastMap<Place, Vec<Target>> = FastMap::default();
        for object in over.into_iter().rev() {
            let own = animation(&object);
            let Some(what) = own.effect.get() else {
                continue;
            };
            let what = effect(&what);
            let Some(node) = what.target.get() else {
                continue;
            };
            let targets = what.targets(css::Flow::default());
            let known = hidden.entry((node, what.pseudo.get())).or_default();
            if own.replaced.get() == Replaced::Active
                && targets.iter().all(|target| known.contains(target))
            {
                own.replaced.set(Replaced::Removed);
                self.tell_removed(object);
                self.targets_changed();
            }
            known.extend(targets);
        }
    }

    /// Asks for the next picture that matters to the animations of a document.
    pub fn plan_motion(&self, document: NodeRef) {
        let Some(info) = info(document) else { return };
        let motion = &info.motion;
        let old = motion.wake.replace(0);
        if old != 0 {
            self.stop_timer(old);
        }
        if !motion.events.borrow().is_empty() {
            self.want_frame();
            return;
        }
        let mut next = f64::INFINITY;
        for object in &*motion.list.borrow() {
            let own = animation(object);
            if own.pending.get() != Pending::None && own.timeline.get().is_some() {
                self.want_frame();
                return;
            }
            let Some(now) = self.current_time(*object) else {
                continue;
            };
            let speed = own.speed();
            if self.play_state(*object) != "running" || speed == 0.0 {
                continue;
            }
            let mut note = |time: f64| {
                let left = (time - now) / speed;
                if left > 0.0 {
                    next = next.min(left);
                }
            };
            note(if speed > 0.0 { own.end() } else { 0.0 });
            if own.owner.get().is_some()
                && let Some(what) = own.effect.get()
            {
                let timing = effect(&what).timing.borrow();
                let (start, stop) = timing.bounds();
                note(start);
                note(stop);
                let duration = timing.duration.unwrap_or(0.0);
                if duration > 0.0 && now >= start && now < stop {
                    let count = ((now - timing.delay) / duration).floor();
                    let ahead = if speed > 0.0 { count + 1.0 } else { count };
                    note(timing.delay + ahead * duration);
                }
            }
        }
        if next.is_finite() {
            let wait = Duration::from_secs_f64((next / 1000.0).min(1e6));
            let number = self.queue_timer(wait, 0, vec![document.erase()], |web, _| {
                web.want_frame();
            });
            motion.wake.set(number);
        }
    }

    /// Reports whether nobody could tell if animations of style sheets ran.
    fn skips_motion(&self) -> bool {
        self.is_unseen.get() && !self.hears_motion.get()
    }

    /// Asks for a picture if the styles of a page changed in a way that can
    /// start animations.
    pub fn notice_motion(&self) {
        if self.is_frame_due.get() || self.skips_motion() {
            return;
        }
        for global in &*self.roots.globals.borrow() {
            let Some(scope) = self.scope_of(*global) else {
                continue;
            };
            if scope.window.is_none() {
                continue;
            }
            let document = scope.document();
            if self.wants_step(document) {
                self.want_frame();
                return;
            }
            let is_new = info(document).is_some_and(|info| {
                info.motion.is_used.get()
                    && info.ready.get() != crate::document::Ready::Loading
                    && info.motion.seen.get() != Some(versions(document))
            });
            if is_new {
                self.want_frame();
                return;
            }
        }
    }

    /// Starts and stops what the styles of a document ask for now.
    pub fn flush_motion(&self, document: NodeRef) {
        if self.skips_motion() {
            return;
        }
        let Some(info) = info(document) else { return };
        let motion = &info.motion;
        let now = versions(document);
        if !motion.is_used.get() || info.global.get().is_none() {
            return;
        }
        let looks = self.looks(document);
        let turn = looks.styles.turn();
        if motion.turned.get() == Some(turn) && !looks.styles.is_touched() {
            motion.seen.set(Some(now));
            return;
        }
        if motion.is_flushing.replace(true) {
            return;
        }
        let realm = self.realm_for(document);
        let is_done = self.in_realm(realm, || self.walk_touched(document, &looks, motion));
        if !is_done {
            self.in_realm(realm, || self.walk_styles(document, &looks, motion));
        }
        motion.turned.set(Some(looks.styles.turn()));
        motion.seen.set(Some(now));
        motion.is_flushing.set(false);
    }

    /// Looks at the styles of all elements that are shown.
    fn walk_styles(&self, document: NodeRef, looks: &Rc<Looks>, motion: &Motion) {
        let _ = looks.styles.take_touched();
        let before = motion.before.take();
        let mut after: FastMap<Place, Rc<Style>> = FastMap::default();
        let mut open: Vec<NodeRef> = crate::document::root_element(document)
            .into_iter()
            .collect();
        let has_parts = self.has_transitions(document, true);
        while let Some(node) = open.pop() {
            if !self.walk_one(node, looks, motion, &before, &mut after) {
                continue;
            }
            if has_parts && let Some(parts) = self.parts_of(node) {
                for (part, name) in &parts.all {
                    let place = (node, Some(PseudoKey::Transition(*part, *name)));
                    self.sync_part(place, &before, &mut after, looks);
                }
            }
            let inner = drawn_children(self, node).into_iter().rev();
            open.extend(inner.filter(|node| node.kind() == Kind::Element));
        }
        self.end_walk(after, motion);
        let _ = looks.styles.take_touched();
    }

    /// Looks at the styles that changed since all were looked at. Reports
    /// whether that is enough, because the same elements are shown as before.
    fn walk_touched(&self, document: NodeRef, looks: &Rc<Looks>, motion: &Motion) -> bool {
        if motion.before.borrow().is_empty() || self.has_transitions(document, true) {
            return false;
        }
        let live = Live::new(self, document);
        let mut before = motion.before.take();
        let mut after = FastMap::default();
        let mut done = FastSet::default();
        let mut is_enough = true;
        while is_enough {
            let Some(touched) = looks.styles.take_touched() else {
                is_enough = false;
                break;
            };
            if touched.is_empty() {
                break;
            }
            for node in touched {
                if !done.insert(node) {
                    continue;
                }
                let own = looks.styles.style(node, &live);
                let is_hidden = own.get(Property::DISPLAY).is(Word::NONE);
                let was_shown = before.contains_key(&(node, None));
                if was_shown && !is_hidden {
                    self.walk_one(node, looks, motion, &before, &mut after);
                    continue;
                }
                let around = css::cascade::shown_parent(node, &live);
                let is_inside = around.is_some_and(|around| before.contains_key(&(around, None)));
                if was_shown || !is_hidden && is_inside {
                    is_enough = false;
                    break;
                }
            }
        }
        for node in done {
            for key in PSEUDOS {
                before.remove(&(node, Some(key)));
            }
        }
        before.extend(after);
        if is_enough {
            self.end_walk(before, motion);
        } else {
            *motion.before.borrow_mut() = before;
        }
        is_enough
    }

    /// Looks at the styles of an element and its pseudo-elements. One that only
    /// its animations showed keeps them when they do not anymore, so that they
    /// end instead of being cancelled. Reports whether what is inside of it is
    /// shown.
    fn walk_one(
        &self,
        node: NodeRef,
        looks: &Rc<Looks>,
        motion: &Motion,
        before: &FastMap<Place, Rc<Style>>,
        after: &mut FastMap<Place, Rc<Style>>,
    ) -> bool {
        let styles = &looks.styles;
        let document = node.owner();
        let live = Live::new(self, document);
        let calm = Live {
            web: self,
            document,
            is_calm: true,
        };
        let has_any = !motion.list.borrow().is_empty();
        let own = if has_any {
            styles.calm(node, &calm)
        } else {
            styles.style(node, &live)
        };
        let is_hidden = own.get(Property::DISPLAY).is(Word::NONE);
        let mut changed = false;
        let has_some = motion.styled.borrow().contains_key(&(node, None));
        let is_kept = is_hidden && (has_some || before.contains_key(&(node, None)));
        if !is_hidden || is_kept {
            changed |= self.sync_animations((node, None), &own, looks, motion);
        }
        changed |= self.sync_transitions((node, None), before, &own, looks);
        if changed {
            styles.renew(node, &live, &calm);
        }
        after.insert((node, None), own.clone());
        if is_hidden
            && styles
                .style(node, &live)
                .get(Property::DISPLAY)
                .is(Word::NONE)
        {
            let was_hidden = before
                .get(&(node, None))
                .is_some_and(|own| own.get(Property::DISPLAY).is(Word::NONE));
            let has_some = motion.styled.borrow().contains_key(&(node, None));
            if !(was_hidden && has_some) {
                after.remove(&(node, None));
            }
            return false;
        }
        for key in PSEUDOS {
            let is_possible = match key {
                PseudoKey::Marker => own.get(Property::DISPLAY).is(Word::LIST_ITEM),
                PseudoKey::Backdrop => crate::info::info(node)
                    .is_some_and(|own| own.is_modal.get() || own.is_popover_open.get()),
                _ => true,
            };
            if !is_possible {
                continue;
            }
            let Some(shown) = styles.pseudo(node, key, &live) else {
                continue;
            };
            let own = if motion.list.borrow().is_empty() {
                Some(shown)
            } else {
                styles.calm_pseudo(node, key, &calm)
            };
            let Some(own) = own else {
                continue;
            };
            if !is_generated(key, &own) {
                continue;
            }
            let place = (node, Some(key));
            let mut changed = self.sync_animations(place, &own, looks, motion);
            changed |= self.sync_transitions(place, before, &own, looks);
            if changed {
                styles.renew(node, &live, &calm);
            }
            after.insert(place, own);
        }
        true
    }

    /// Stops the animations of what is not shown anymore, and keeps the styles
    /// of all that is.
    fn end_walk(&self, after: FastMap<Place, Rc<Style>>, motion: &Motion) {
        let list = List::from_vec(&self.heap, motion.list.borrow().clone());
        let mut has_gone = false;
        for object in list.iter() {
            let own = animation(object);
            if own
                .owner
                .get()
                .is_some_and(|place| !after.contains_key(&place))
            {
                self.cancel(*object);
                own.owner.set(None);
                has_gone = true;
            }
        }
        motion
            .styled
            .borrow_mut()
            .retain(|place, _| after.contains_key(place));
        if has_gone {
            self.targets_changed();
        }
        *motion.before.borrow_mut() = after;
    }

    /// Starts and stops what the styles of a pseudo-element of a view
    /// transition ask for.
    fn sync_part(
        &self,
        place: Place,
        before: &FastMap<Place, Rc<Style>>,
        after: &mut FastMap<Place, Rc<Style>>,
        looks: &Rc<Looks>,
    ) {
        let (node, Some(key)) = place else { return };
        let Some(info) = info(node.owner()) else {
            return;
        };
        let calm = Live {
            web: self,
            document: node.owner(),
            is_calm: true,
        };
        let Some(own) = looks.styles.calm_pseudo(node, key, &calm) else {
            return;
        };
        if !is_generated(key, &own) {
            return;
        }
        let mut changed = self.sync_animations(place, &own, looks, &info.motion);
        changed |= self.sync_transitions(place, before, &own, looks);
        if changed {
            looks.styles.renew(node, &Live::new(self, node), &calm);
        }
        after.insert(place, own);
    }

    /// Makes an animation that belongs to the styles of an element.
    fn new_owned(&self, place: Place, name: &str, origin: Origin, what: EffectData) -> Obj {
        let (node, key) = place;
        what.target.set(Some(node));
        what.pseudo.set(key);
        *what.pseudo_text.borrow_mut() = key.map(|key| pseudo_text(node, key));
        let what = self.new_platform(Interface::named("KeyframeEffect"), what);
        let interface = Interface::find(name.as_bytes()).expect("it exists");
        let proto = self.proto_of_interface(interface);
        let timeline = Some(self.timeline_of(node.owner()));
        let object = self.new_animation(proto, interface, origin, Some(what), timeline);
        animation(&object).owner.set(Some(place));
        object
    }

    /// Starts, changes and stops the animations the styles of an element name.
    /// Reports whether anything changed.
    fn sync_animations(
        &self,
        place: Place,
        style: &Style,
        looks: &Rc<Looks>,
        motion: &Motion,
    ) -> bool {
        let names = style.get(Property::ANIMATION_NAME);
        let old = motion.styled.borrow_mut().remove(&place);
        if names.is(Word::NONE) && old.is_none() {
            return false;
        }
        let old = List::from_vec(&self.heap, old.unwrap_or_default());
        let mut is_left = vec![true; old.len()];
        let mut has_changed = false;
        let mut wanted: Vec<(usize, Atom, Rc<Rule>)> = Vec::new();
        for (number, name) in names.layers().enumerate() {
            let name = name.first().and_then(name_of);
            let rule = name.and_then(|name| self.keyframes_for(place, name, looks));
            if let Some((name, rule)) = name.zip(rule) {
                wanted.push((number, name, rule));
            }
        }
        let made = self.new_array(&[]);
        for (number, name, rule) in wanted.into_iter().rev() {
            let known = (0..old.len()).rev().find(|at| {
                is_left[*at]
                    && matches!(&animation(&old[*at]).origin,
                        Origin::Style { name: own, .. } if *own == name)
            });
            let object = match known {
                Some(at) => {
                    is_left[at] = false;
                    old[at]
                }
                None => {
                    has_changed = true;
                    let origin = Origin::Style {
                        name,
                        index: Cell::new(number),
                        rule: RefCell::default(),
                        is_paused: Cell::new(false),
                    };
                    self.new_owned(place, "CSSAnimation", origin, EffectData::default())
                }
            };
            has_changed |= self.update_styled(object, number, style, rule, known.is_none());
            self.push(made, object.into());
        }
        for (at, object) in old.iter().enumerate() {
            if is_left[at] {
                self.cancel(*object);
                animation(object).owner.set(None);
                has_changed = true;
            }
        }
        let list = made.dense().iter().rev();
        let list: Vec<Obj> = list.filter_map(|value| value.as_object()).collect();
        if !list.is_empty() {
            motion.styled.borrow_mut().insert(place, list);
        }
        if has_changed {
            self.sort_again(place);
        }
        has_changed
    }

    /// Brings an animation up to date with what styles say about it. Reports
    /// whether anything changed.
    fn update_styled(
        &self,
        object: Obj,
        number: usize,
        style: &Style,
        rule: Rc<Rule>,
        is_new: bool,
    ) -> bool {
        let own = animation(&object);
        let Origin::Style {
            index,
            rule: known,
            is_paused,
            ..
        } = &own.origin
        else {
            return false;
        };
        let mut has_changed = index.replace(number) != number;
        let changed = own.changed.get();
        if let Some(what) = own.effect.get()
            && changed & own::EFFECT == 0
        {
            let what = effect(&what);
            let mut timing = timing_of(style, number);
            {
                let before = what.timing.borrow();
                let keeps = |bit: u16| changed & bit != 0;
                if keeps(own::DURATION) {
                    timing.duration = before.duration;
                }
                if keeps(own::DELAY) {
                    timing.delay = before.delay;
                }
                if keeps(own::ITERATIONS) {
                    timing.iterations = before.iterations;
                }
                if keeps(own::DIRECTION) {
                    timing.direction = before.direction;
                }
                if keeps(own::FILL) {
                    timing.fill = before.fill;
                }
                timing.end_delay = before.end_delay;
                timing.iteration_start = before.iteration_start;
                timing.easing = before.easing.clone();
            }
            if *what.timing.borrow() != timing {
                *what.timing.borrow_mut() = timing;
                has_changed = true;
            }
            if changed & own::KEYFRAMES == 0 {
                let made = keyframes_of(&rule, style, number);
                if !is_same(&made, &what.keyframes.borrow()) {
                    *what.keyframes.borrow_mut() = made;
                    has_changed = true;
                }
                let usual = cycled(style, Property::ANIMATION_TIMING_FUNCTION, number);
                *what.usual.borrow_mut() = Easing::of(&usual);
            }
        }
        *known.borrow_mut() = Some(rule);
        let state = cycled(style, Property::ANIMATION_PLAY_STATE, number);
        let pauses = state.is(Word::PAUSED);
        let was_paused = is_paused.replace(pauses);
        if is_new {
            let _ = if pauses {
                self.pause(object)
            } else {
                self.play(object, true)
            };
        } else if was_paused != pauses && changed & own::PLAY_STATE == 0 {
            if pauses {
                let _ = self.pause(object);
            } else if self.play_state(object) == "paused" {
                let _ = self.play(object, false);
            }
            has_changed = true;
        } else if has_changed {
            self.effect_changed(object);
        }
        has_changed
    }

    /// Returns the properties that animations replace at a place, so that a
    /// change of the styles below does not show.
    fn covered_at(&self, place: Place, flow: css::Flow) -> Vec<Target> {
        let mut covered = Vec::new();
        for object in self.animations_at(place) {
            let own = animation(&object);
            if matches!(own.origin, Origin::Transition(_)) && own.owner.get().is_some() {
                continue;
            }
            let Some(what) = own.effect.get() else {
                continue;
            };
            let is_active = self.moment_of(what).progress.is_some();
            let what = effect(&what);
            if is_active && what.composite.get() == Composite::Replace {
                covered.extend(what.targets(flow));
            }
        }
        covered
    }

    /// Starts and stops transitions of an element. Reports whether anything
    /// changed.
    fn sync_transitions(
        &self,
        place: Place,
        before: &FastMap<Place, Rc<Style>>,
        after: &Rc<Style>,
        looks: &Rc<Looks>,
    ) -> bool {
        let running: Vec<Obj> = self
            .animations_at(place)
            .into_iter()
            .filter(|object| {
                let own = animation(object);
                matches!(own.origin, Origin::Transition(_))
                    && own.owner.get().is_some()
                    && self.play_state(*object) != "finished"
            })
            .collect();
        let takes_time = |property: Property| {
            let mut items = after.get(property).items().iter();
            items.any(|item| milliseconds(item).is_some_and(|time| time > 0.0))
        };
        let can_start =
            takes_time(Property::TRANSITION_DURATION) || takes_time(Property::TRANSITION_DELAY);
        if running.is_empty() && !can_start {
            return false;
        }
        let running = List::from_vec(&self.heap, running);
        let old = before.get(&place).cloned().or_else(|| {
            if !looks.styles.has_starting() {
                return None;
            }
            let calm = Live {
                web: self,
                document: place.0.owner(),
                is_calm: true,
            };
            let style = looks.styles.starting(place.0, place.1, &calm)?;
            (!style.get(Property::DISPLAY).is(Word::NONE)).then_some(style)
        });
        let Some(old) = old else { return false };
        if running.is_empty() && old.is_same(after) {
            return false;
        }
        let all = transits(after, &old);
        let mut has_changed = false;
        for object in running.iter() {
            let Origin::Transition(course) = &animation(object).origin else {
                continue;
            };
            if !all.iter().any(|(target, _)| *target == course.target) {
                self.stop_transition(*object);
                has_changed = true;
            }
        }
        let syntax = |name: Atom| {
            let found = looks.styles.registration(place.0, name)?;
            Some(found.syntax)
        };
        let scene = Values {
            styles: &[],
            below: &|_| None,
            flow: after.flow(),
            current: after.color(),
            syntax: &syntax,
            sizes_keywords: sizes_keywords(after),
        };
        let covered = self.covered_at(place, after.flow());
        for (number, (target, transit)) in all.iter().enumerate() {
            let is_same_group = matches!(target, Target::Known(property)
                if old.shares_group(after, *property));
            if is_same_group && running.is_empty() {
                continue;
            }
            let (Some(from), Some(to)) = (value_in(&old, *target), value_in(after, *target)) else {
                continue;
            };
            let current = running.iter().find(|object| {
                let own = animation(object);
                own.owner.get().is_some()
                    && matches!(&own.origin,
                        Origin::Transition(course) if course.target == *target)
            });
            if current.is_none() && from == to {
                continue;
            }
            let is_overridden = all[number + 1..].iter().any(|(later, _)| later == target);
            if is_overridden {
                continue;
            }
            let combined = transit.duration + transit.delay;
            let can_go = |one: &css::Value| {
                combined > 0.0
                    && *one != to
                    && (transit.allows_jumps || scene.is_smooth(*target, one, &to))
            };
            let Some(current) = current else {
                if covered.contains(target) {
                    continue;
                }
                let from = match *target {
                    Target::Known(_) => crate::cssom::settle_value(&from, &old),
                    Target::Custom(_) => from,
                };
                if can_go(&from) {
                    let course = Course {
                        target: *target,
                        start: from.clone(),
                        end: to,
                        back: from,
                        factor: 1.0,
                    };
                    self.start_transition(place, course, transit, 1.0);
                    has_changed = true;
                }
                continue;
            };
            let own = animation(current);
            let Origin::Transition(course) = &own.origin else {
                continue;
            };
            if course.end == to {
                continue;
            }
            let progress = self.moment_of_animation(*current).progress;
            let now = match progress {
                Some(progress) => self.course_value(course, progress, after, &syntax),
                None => course.start.clone(),
            };
            has_changed = true;
            if can_go(&now) {
                let mut factor = 1.0;
                let mut back = now.clone();
                if course.back == to {
                    let share = progress.unwrap_or(0.0);
                    factor = (share * course.factor + (1.0 - course.factor)).abs();
                    factor = factor.clamp(0.0, 1.0);
                    back = course.end.clone();
                }
                let made = Course {
                    target: *target,
                    start: now,
                    end: to,
                    back,
                    factor,
                };
                self.stop_transition(*current);
                self.start_transition(place, made, transit, factor);
            } else {
                self.stop_transition(*current);
            }
        }
        if has_changed {
            self.sort_again(place);
        }
        has_changed
    }

    /// Stops what styles started for an element that left its document and all
    /// inside of it.
    pub fn leave_motion(&self, node: NodeRef) {
        let Some(info) = info(node.owner()) else {
            return;
        };
        let motion = &info.motion;
        for key in [None].into_iter().chain(PSEUDOS.map(Some)) {
            let place = (node, key);
            motion.before.borrow_mut().remove(&place);
            motion.styled.borrow_mut().remove(&place);
        }
        let is_other =
            |place: &Place| place.0 != node || !matches!(place.1, Some(PseudoKey::Transition(..)));
        if self.is_scope(node) {
            motion
                .before
                .borrow_mut()
                .retain(|place, _| is_other(place));
            motion
                .styled
                .borrow_mut()
                .retain(|place, _| is_other(place));
        }
        let list = List::from_vec(&self.heap, motion.list.borrow().clone());
        for object in list.iter() {
            let own = animation(object);
            if own.owner.get().is_some_and(|(owner, _)| owner == node) {
                self.cancel(*object);
                own.owner.set(None);
                self.targets_changed();
            }
        }
    }

    /// Stops a transition for good.
    fn stop_transition(&self, object: Obj) {
        self.cancel(object);
        animation(&object).owner.set(None);
    }

    /// Starts a transition.
    fn start_transition(&self, place: Place, course: Course, transit: &Transit, factor: f64) {
        let keyframe = |at: f64, value: &css::Value| {
            let mut block = Block::default();
            block.push(course.target, value.clone(), false);
            Keyframe {
                offset: Some(at),
                place: at,
                easing: Eased::default(),
                composite: Some(Composite::Replace),
                block: Rc::new(block.into()),
                shown: vec![(course.target, value.to_string())],
            }
        };
        let timing = Timing {
            delay: if transit.delay < 0.0 {
                transit.delay * factor
            } else {
                transit.delay
            },
            duration: Some(transit.duration * factor),
            fill: Fill::Backwards,
            easing: eased(&transit.easing),
            ..Timing::default()
        };
        let what = EffectData {
            timing: RefCell::new(timing),
            keyframes: RefCell::new(vec![
                keyframe(0.0, &course.start),
                keyframe(1.0, &course.end),
            ]),
            ..EffectData::default()
        };
        let origin = Origin::Transition(course);
        let object = self.new_owned(place, "CSSTransition", origin, what);
        let _ = self.play(object, true);
    }

    /// Tells programs that an animation has no effect anymore.
    fn tell_removed(&self, object: Obj) {
        let now = self.current_time(object);
        self.queue_playback(object, "remove", now, now);
    }
}

/// Returns the elements of a document that animations are for.
pub fn moving(document: NodeRef) -> Vec<NodeRef> {
    let Some(info) = info(document) else {
        return Vec::new();
    };
    let list = info.motion.list.borrow();
    let targets = list.iter().filter_map(|object| {
        let what = animation(object).effect.get()?;
        effect(&what).target.get()
    });
    targets.collect()
}

/// Returns the versions of a document and of the states of elements.
fn versions(document: NodeRef) -> (u64, u64) {
    let own = document_of(document);
    (own.version.get() - own.shown.get(), crate::info::version())
}
