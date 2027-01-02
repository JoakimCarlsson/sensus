//! Finding the rules for elements and picking the values that win.

mod revise;

use crate::block::{LazyBlock, Target, units};
use crate::container::{
    ContainerQuery, ContainerTest, Needs, StyleTest, amount_of, base_name, read_size,
};
use crate::function::Function;
use crate::generated::BOUNDS;
use crate::generated::LONGHANDS;
use crate::hints;
use crate::marks::{Marks, folded};
use crate::matching::{Environment, Matcher, Moved, fits, in_quirks, names_host, names_scope};
use crate::media::{self, Device, Feature, compare, compare_word, number_of};
use crate::parse;
use crate::property::{Flow, Property};
use crate::raw::Found;
pub use crate::reach::Reach;
use crate::reach::{Echoes, Ties};
use crate::register::{Registration, Registry, work_out};
use crate::selector::{
    BUTTON_SIDES, Combinator, Compound, PseudoElement, Selector, SelectorList, Simple, State,
};
use crate::sheet::{Rule, RuleKind, Sheet};
use crate::stage::{Part, PartTest, Parts};
use crate::style::{
    Basis, Custom, FontSizes, Style, compute, compute_font_size, is_fixed_size, magnified,
};
use crate::substitute::{Values, fill, substitute};
use crate::value::{Raw, Value};
use crate::word::Word;
use dom::{Atom, Changes, FastHasher, FastMap, FastSet, Kind, Namespace, NodeRef, Quirks, STYLED};
use std::cell::{Cell, OnceCell, RefCell};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

/// A pseudo-element that has a style of its own.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[allow(missing_docs)]
pub enum PseudoKey {
    Before,
    After,
    Marker,
    Placeholder,
    FirstLine,
    FirstLetter,
    Selection,
    Backdrop,
    FileSelectorButton,
    DetailsContent,
    Highlight(Option<Atom>),
    /// `::column::scroll-marker` of the column with a number.
    ColumnMarker(u32),
    Transition(Part, Option<Atom>),
    Other(Atom),
}

impl PseudoKey {
    /// Returns the pseudo-element a selector ends with, if it has a style.
    fn of(pseudo: &PseudoElement) -> Option<PseudoKey> {
        Some(match pseudo {
            PseudoElement::Before => PseudoKey::Before,
            PseudoElement::After => PseudoKey::After,
            PseudoElement::Marker => PseudoKey::Marker,
            PseudoElement::Placeholder => PseudoKey::Placeholder,
            PseudoElement::FirstLine => PseudoKey::FirstLine,
            PseudoElement::FirstLetter => PseudoKey::FirstLetter,
            PseudoElement::Selection => PseudoKey::Selection,
            PseudoElement::Backdrop => PseudoKey::Backdrop,
            PseudoElement::FileSelectorButton => PseudoKey::FileSelectorButton,
            PseudoElement::DetailsContent => PseudoKey::DetailsContent,
            PseudoElement::Highlight(name) => PseudoKey::Highlight(*name),
            PseudoElement::Transition(part, test) => {
                let name = match test {
                    Some(test) if test.has_star || !test.classes.is_empty() => return None,
                    Some(test) => test.name,
                    None => None,
                };
                PseudoKey::Transition(*part, name)
            }
            PseudoElement::Other(name) => PseudoKey::Other(*name),
            PseudoElement::Cue(_) => {
                let mut name = String::new();
                pseudo.write(&mut name);
                PseudoKey::Other(Atom::new(name.trim_start_matches(':')))
            }
            PseudoElement::Slotted(..) | PseudoElement::Part(_) => return None,
        })
    }

    /// Returns `::scroll-marker`.
    pub fn scroll_marker() -> PseudoKey {
        PseudoKey::Other(Atom::new("scroll-marker"))
    }

    /// Returns `::scroll-marker-group`.
    pub fn scroll_marker_group() -> PseudoKey {
        PseudoKey::Other(Atom::new("scroll-marker-group"))
    }

    /// Returns the button that scrolls to a side: 0 for the top, then clockwise.
    pub fn scroll_button(side: usize) -> PseudoKey {
        let name = format!("scroll-button({})", BUTTON_SIDES[0][side % 4]);
        PseudoKey::Other(Atom::new(&name))
    }

    /// Reports whether it is a button that scrolls, or all of them.
    pub fn is_scroll_button(self) -> bool {
        matches!(self, PseudoKey::Other(name) if name.as_str().starts_with("scroll-button("))
    }

    /// Reports whether it marks a place that can be scrolled to.
    pub fn is_scroll_marker(self) -> bool {
        match self {
            PseudoKey::ColumnMarker(_) => true,
            PseudoKey::Other(name) => {
                matches!(name.as_str(), "scroll-marker" | "column::scroll-marker")
            }
            _ => false,
        }
    }

    /// Reports whether its box is beside that of its element.
    pub fn is_beside(self) -> bool {
        let PseudoKey::Other(_) = self else {
            return false;
        };
        self.is_scroll_button() || self == PseudoKey::scroll_marker_group()
    }

    /// Returns to which side a button scrolls whose element has a flow, 0 for
    /// the top, then clockwise.
    pub fn button_side(self, flow: Flow) -> Option<usize> {
        let PseudoKey::Other(name) = self else {
            return None;
        };
        let side = name.as_str().strip_prefix("scroll-button(")?;
        let side = side.strip_suffix(')')?;
        let [physical, logical] = BUTTON_SIDES;
        let own = physical.iter().position(|own| *own == side);
        own.or_else(|| {
            let part = logical.iter().position(|own| *own == side)?;
            Some(flow.side(part as u8))
        })
    }

    /// Returns the key a pseudo-element of an element with a flow is kept with:
    /// buttons are named by the side they scroll to.
    pub fn settled(self, flow: Flow) -> PseudoKey {
        self.button_side(flow)
            .map_or(self, PseudoKey::scroll_button)
    }

    /// Returns the pseudo-elements whose rules are also for this one, whose
    /// element has a flow.
    fn others(self, flow: Flow) -> Vec<PseudoKey> {
        if let PseudoKey::ColumnMarker(_) = self {
            return vec![PseudoKey::Other(Atom::new("column::scroll-marker"))];
        }
        let Some(side) = self.button_side(flow) else {
            return Vec::new();
        };
        let logical = (0..4_u8).filter(|part| flow.side(*part) == side);
        let logical = logical.map(|part| BUTTON_SIDES[1][usize::from(part)]);
        let names = logical.chain(["*", BUTTON_SIDES[0][side]]);
        let keys = names.map(|name| PseudoKey::Other(Atom::new(&format!("scroll-button({name})"))));
        keys.filter(|key| *key != self).collect()
    }

    /// Returns the key that the rules for a pseudo-element are kept by.
    fn of_rules(pseudo: &PseudoElement) -> Option<PseudoKey> {
        match pseudo {
            PseudoElement::Transition(part, _) => Some(PseudoKey::Transition(*part, None)),
            _ => PseudoKey::of(pseudo),
        }
    }

    /// Returns the key its rules are kept by.
    fn for_rules(self) -> PseudoKey {
        match self {
            PseudoKey::Transition(part, _) => PseudoKey::Transition(part, None),
            other => other,
        }
    }

    /// The pseudo-elements that many elements are asked for, by their number.
    const USUALS: [PseudoKey; USUAL] = [
        PseudoKey::Before,
        PseudoKey::After,
        PseudoKey::Marker,
        PseudoKey::Placeholder,
        PseudoKey::FirstLine,
        PseudoKey::FirstLetter,
        PseudoKey::Backdrop,
        PseudoKey::FileSelectorButton,
        PseudoKey::DetailsContent,
    ];

    /// Returns its number below [`USUAL`], if it is one that many elements are
    /// asked for.
    #[inline]
    fn usual(self) -> Option<usize> {
        Some(match self {
            PseudoKey::Before => 0,
            PseudoKey::After => 1,
            PseudoKey::Marker => 2,
            PseudoKey::Placeholder => 3,
            PseudoKey::FirstLine => 4,
            PseudoKey::FirstLetter => 5,
            PseudoKey::Backdrop => 6,
            PseudoKey::FileSelectorButton => 7,
            PseudoKey::DetailsContent => 8,
            _ => return None,
        })
    }

    /// Returns a bit that stands for it, if it is one that many elements are
    /// asked for.
    #[inline]
    fn bit(self) -> Option<u16> {
        self.usual().map(|number| 1 << number)
    }

    /// Returns the pseudo-element around a part of a view transition.
    fn around(self, parts: Option<&Parts>) -> Option<PseudoKey> {
        let PseudoKey::Transition(part, name) = self else {
            return None;
        };
        let (outer, name) = match part {
            Part::Whole => return None,
            Part::Old | Part::New => (Part::Pair, name),
            Part::Pair | Part::Children => (Part::Group, name),
            Part::Group => {
                let around = parts.and_then(|parts| {
                    let own = &parts.groups[parts.find(name?)?];
                    Some(parts.groups[own.around?].name)
                });
                match around {
                    Some(_) => (Part::Children, around),
                    None => (Part::Whole, None),
                }
            }
        };
        Some(PseudoKey::Transition(outer, name))
    }

    /// Reports whether it stands for a highlighted part of a text.
    pub fn is_highlight(self) -> bool {
        match self {
            PseudoKey::Selection | PseudoKey::Highlight(_) => true,
            PseudoKey::Other(name) => matches!(
                name.as_str(),
                "target-text" | "search-text" | "spelling-error" | "grammar-error"
            ),
            _ => false,
        }
    }

    /// Returns the pseudo-element with a name such as `::before`.
    pub fn find(name: &str) -> Option<PseudoKey> {
        let list = SelectorList::parse(name)?;
        let [selector] = &list.0[..] else {
            return None;
        };
        PseudoKey::of(selector.pseudo.as_ref()?)
    }
}

/// Returns the sizes of a font that `font-size-adjust` gives a height of its
/// small letters: what follows from the letters grows or shrinks with them.
/// The sizes stay as they are when another measure is adjusted.
fn adjusted(own: FontSizes, adjust: &Value, size: f64) -> FontSizes {
    let share = match adjust.items() {
        [value] => value.number(),
        _ => None,
    };
    match share {
        Some(share) if own.ex > 0.0 => FontSizes {
            line: own.line,
            ..own.times(share * size / own.ex)
        },
        _ => own,
    }
}

/// The properties that change how highlighted text looks.
const HIGHLIT: [Property; 11] = [
    Property::COLOR,
    Property::BACKGROUND_COLOR,
    Property::TEXT_DECORATION_LINE,
    Property::TEXT_DECORATION_STYLE,
    Property::TEXT_DECORATION_COLOR,
    Property::TEXT_DECORATION_THICKNESS,
    Property::TEXT_UNDERLINE_OFFSET,
    Property::TEXT_SHADOW,
    Property::WEBKIT_TEXT_FILL_COLOR,
    Property::WEBKIT_TEXT_STROKE_COLOR,
    Property::WEBKIT_TEXT_STROKE_WIDTH,
];

/// How a highlighted part of a text looks.
#[derive(Clone, Debug)]
pub struct Overlay {
    /// The values.
    pub style: Rc<Style>,
    /// Which of [`HIGHLIT`] are asked for, as bits.
    has: u16,
    /// Whether its color is that of what it is on.
    is_current: bool,
}

impl Overlay {
    /// Makes one that asks for nothing.
    pub fn plain(base: &Rc<Style>) -> Overlay {
        Overlay {
            style: Rc::new(Style::child_of(base)),
            has: 0,
            is_current: false,
        }
    }

    /// Reports whether it asks for a color of its own, for letters or behind
    /// them.
    pub fn has_colors(&self) -> bool {
        self.has & 0b11 != 0
    }

    /// Adds a color behind letters and one for them.
    pub fn colored(mut self, behind: Value, letters: Value) -> Overlay {
        let style = Rc::make_mut(&mut self.style);
        style.set(Property::BACKGROUND_COLOR, behind);
        style.set(Property::COLOR, letters);
        self.has |= 0b11;
        self.is_current = false;
        self
    }

    /// Returns the color letters get, if it asks for one.
    pub fn letters(&self) -> Option<[u8; 4]> {
        let has = |property: Property| {
            let at = HIGHLIT.iter().position(|own| *own == property);
            at.is_some_and(|at| self.has & 1 << at != 0)
        };
        if has(Property::WEBKIT_TEXT_FILL_COLOR) {
            return Some(self.style.rgba(Property::WEBKIT_TEXT_FILL_COLOR).0);
        }
        (has(Property::COLOR) && !self.is_current).then(|| self.style.rgba(Property::COLOR).0)
    }
}

/// What the attribute `pseudo` of the elements in a cue says.
pub const CUE_PART: &str = "cue-part";

/// Where a declaration comes from, the weakest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Origin {
    /// The browser.
    Browser,
    /// Attributes for looks.
    Hint,
    /// The page.
    Page,
}

/// What decides between declarations that are not important.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Level {
    /// Where it comes from.
    origin: Origin,
    /// How far out the tree of the rule is.
    context: u16,
    /// Whether it belongs to the element itself.
    is_inline: bool,
    /// The place of the layer.
    layer: u32,
}

/// A selector that matches, with what decides about its declarations.
#[derive(Clone, Debug)]
struct Match {
    /// The level.
    level: Level,
    /// How specific the selector is.
    specificity: u32,
    /// How near the root of the scope is, more for nearer ones.
    nearness: u32,
    /// The place in the source.
    order: u32,
    /// The declarations.
    block: Rc<LazyBlock>,
}

/// Where a scope starts and ends.
#[derive(Debug)]
struct Scope {
    /// Where it starts.
    start: Option<SelectorList>,
    /// Where it ends.
    end: Option<SelectorList>,
    /// The scope around it.
    around: Option<Rc<Scope>>,
    /// Where it starts without a start: at the element around the style sheet,
    /// or above all elements of the tree that adopted it.
    implicit: Option<NodeRef>,
}

/// What rules have to do with what is around them.
#[derive(Clone, Default, Debug)]
struct Setting {
    /// The number of the layer.
    layer: usize,
    /// The containers they depend on.
    containers: Vec<Rc<Rule>>,
    /// The scope they are in.
    scope: Option<Rc<Scope>>,
    /// Whether they are only for how elements start.
    is_starting: bool,
}

/// A selector of a rule.
#[derive(Clone, Debug)]
struct Entry {
    /// The rule and the number of the selector.
    selectors: Rc<SelectorList>,
    /// The number of the selector.
    number: usize,
    /// The declarations.
    block: Rc<LazyBlock>,
    /// The place in the source.
    order: u32,
    /// What is around the rule.
    setting: Rc<Setting>,
    /// What the selector needs of the element and of those around it.
    wanted: (Marks, Marks),
}

impl Entry {
    /// Returns the selector.
    #[inline]
    fn selector(&self) -> &Selector {
        &self.selectors.0[self.number]
    }
}

/// How many classes an element can have to be looked up by what it is like.
const MOST_CLASSES: usize = 4;

/// How many numbers [`Buckets`] keep for what elements are like.
const MOST_KNOWN: usize = 1 << 20;

/// How many pseudo-elements many elements are asked for.
const USUAL: usize = 9;

/// What elements have in common that the same selectors can match, as far as
/// that follows from the elements alone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Likeness {
    /// What the elements have, without their ids.
    marks: Marks,
    /// The classes, with empty ones at the end.
    classes: [Atom; MOST_CLASSES],
    /// The name.
    local: Atom,
    /// The namespace.
    namespace: Namespace,
    /// Whether they are the root of their document.
    is_root: bool,
}

impl Hash for Likeness {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.marks.digest());
    }
}

impl Likeness {
    /// Returns the classes.
    fn classes(&self) -> &[Atom] {
        let count = self.classes.iter().take_while(|own| !own.is_empty());
        &self.classes[..count.count()]
    }

    /// Reports whether a test of an element like this can hold, and whether it
    /// is sure to.
    fn judge(&self, simple: &Simple) -> (bool, bool) {
        match simple {
            Simple::Any(namespace) => {
                let fits = fits(*namespace, self.namespace);
                (fits, fits)
            }
            Simple::Name(namespace, name) => {
                let fits = fits(*namespace, self.namespace);
                let is_same = name.exact == name.lower && self.local == name.exact;
                (fits, fits && is_same)
            }
            Simple::Class(class) => (true, self.classes().contains(class)),
            Simple::Root => (self.is_root, self.is_root),
            _ => (true, false),
        }
    }
}

/// What is asked about an element whose rules are looked for.
#[derive(Clone, Copy, Debug)]
struct Looked {
    /// The element.
    node: NodeRef,
    /// The root of its tree.
    root: NodeRef,
    /// What it has.
    own: Marks,
    /// Its id.
    id: Atom,
    /// What it is like, unless it has too many classes.
    likeness: Option<Likeness>,
}

impl Looked {
    /// Looks at a node.
    fn at(node: NodeRef) -> Looked {
        let plain = Marks::without_id(node);
        let mut looked = Looked {
            node,
            root: root_of(node),
            own: plain,
            id: Atom::EMPTY,
            likeness: None,
        };
        let Some(element) = node.as_element() else {
            return looked;
        };
        let is_quirky = in_quirks(node);
        looked.id = folded(element.id(), is_quirky);
        looked.own = plain.with_id(looked.id);
        let own = element.classes();
        if own.len() <= MOST_CLASSES {
            let mut classes = [Atom::EMPTY; MOST_CLASSES];
            let all = own.iter().map(|class| folded(*class, is_quirky));
            classes
                .iter_mut()
                .zip(all)
                .for_each(|(to, class)| *to = class);
            looked.likeness = Some(Likeness {
                marks: plain,
                classes,
                local: element.local,
                namespace: element.namespace,
                is_root: is_root_element(node),
            });
        }
        looked
    }
}

/// A selector that elements like some can match, by its number.
#[derive(Clone, Copy, Debug)]
struct Candidate(u32);

impl Candidate {
    /// Set if all those elements match it.
    const SURE: u32 = 1 << 31;
    /// Set if it asks for something around the element.
    const AROUND: u32 = 1 << 30;

    /// Returns the number of the selector.
    #[inline]
    fn number(self) -> usize {
        (self.0 & !(Candidate::SURE | Candidate::AROUND)) as usize
    }
}

/// The selectors elements can match, by what those are like.
#[derive(Default, Debug)]
struct Known {
    /// The selectors.
    lists: FastMap<Likeness, Rc<[Candidate]>>,
    /// How much is kept.
    size: usize,
}

/// Selectors by what the element must have.
#[derive(Default, Debug)]
struct Buckets {
    /// All selectors. The other lists have their numbers.
    entries: Vec<Entry>,
    /// By id.
    ids: FastMap<Atom, Vec<u32>>,
    /// By class.
    classes: FastMap<Atom, Vec<u32>>,
    /// By name.
    names: FastMap<Atom, Vec<u32>>,
    /// All others.
    others: Vec<u32>,
    /// The ids that selectors name for the element itself.
    named_ids: FastSet<Atom>,
    /// What was found for elements.
    known: RefCell<Known>,
}

/// What a selector is looked up by.
#[derive(Clone, Copy, PartialEq)]
enum Key {
    /// The id.
    Id(Atom),
    /// A class.
    Class(Atom),
    /// The name.
    Name(Atom),
}

/// Finds what a compound is looked up by. A list of alternatives leads to one
/// for each of them.
fn keys_of(compound: &Compound, is_quirky: bool) -> Vec<Key> {
    let mut best = Vec::new();
    let mut is_name = true;
    for simple in &compound.0 {
        match simple {
            Simple::Id(id) => return vec![Key::Id(folded(*id, is_quirky))],
            Simple::Class(class) => {
                let class = folded(*class, is_quirky);
                (best, is_name) = (vec![Key::Class(class)], false);
            }
            Simple::Name(_, name) if best.is_empty() => best = vec![Key::Name(name.lower)],
            Simple::Is(list) | Simple::Parent(list) | Simple::Where(list)
                if is_name && (best.is_empty() || list.0.len() == 1) =>
            {
                let all = list.0.iter();
                let all = all.map(|own| keys_of(&own.parts[0].0, is_quirky));
                let all: Vec<Vec<Key>> = all.collect();
                if !all.is_empty() && all.iter().all(|keys| !keys.is_empty()) {
                    best = all.into_iter().flatten().collect();
                    is_name = best.iter().any(|key| matches!(key, Key::Name(_)));
                }
            }
            _ => {}
        }
    }
    best.dedup();
    best
}

impl Buckets {
    /// Adds a selector.
    fn add(&mut self, entry: Entry, is_quirky: bool) {
        let number = self.entries.len() as u32;
        let subject = &entry.selector().parts[0].0;
        Marks::each_id(subject, &mut |id| {
            self.named_ids.insert(folded(id, is_quirky));
        });
        let keys = keys_of(subject, is_quirky);
        self.entries.push(entry);
        if keys.is_empty() {
            self.others.push(number);
            return;
        }
        for key in keys {
            let list = match key {
                Key::Id(id) => {
                    self.named_ids.insert(id);
                    self.ids.entry(id).or_default()
                }
                Key::Class(class) => self.classes.entry(class).or_default(),
                Key::Name(name) => self.names.entry(name).or_default(),
            };
            list.push(number);
        }
    }

    /// Calls a function with the number of every selector that can match an
    /// element with an id, classes and a name.
    fn each_number(&self, id: Atom, classes: &[Atom], local: Atom, visit: &mut dyn FnMut(u32)) {
        if !id.is_empty()
            && let Some(list) = self.ids.get(&id)
        {
            list.iter().for_each(|number| visit(*number));
        }
        if !self.classes.is_empty() {
            for class in classes {
                if let Some(list) = self.classes.get(class) {
                    list.iter().for_each(|number| visit(*number));
                }
            }
        }
        if let Some(list) = self.names.get(&local) {
            list.iter().for_each(|number| visit(*number));
        } else if !self.names.is_empty() {
            let lower = local.to_lowercase();
            if lower != local
                && let Some(list) = self.names.get(&lower)
            {
                list.iter().for_each(|number| visit(*number));
            }
        }
        self.others.iter().for_each(|number| visit(*number));
    }

    /// Calls a function with every selector that can match an element.
    fn each(&self, node: NodeRef, mut visit: impl FnMut(&Entry)) {
        let Some(element) = node.as_element() else {
            return;
        };
        let is_quirky = in_quirks(node);
        let id = folded(element.id(), is_quirky);
        let classes = element.classes();
        let lower: Vec<Atom>;
        let classes = if is_quirky {
            lower = classes.iter().map(|class| class.to_lowercase()).collect();
            &lower[..]
        } else {
            &classes[..]
        };
        self.each_number(id, classes, element.local, &mut |number| {
            visit(&self.entries[number as usize]);
        });
    }

    /// Returns a selector if an element like some can match it.
    fn judge(&self, number: u32, likeness: &Likeness) -> Option<Candidate> {
        let entry = &self.entries[number as usize];
        if !likeness.marks.have(entry.wanted.0) {
            return None;
        }
        let parts = &entry.selector().parts;
        let is_visited = |simple: &Simple| matches!(simple, Simple::State(State::Visited));
        if parts.iter().any(|part| part.0.0.iter().any(is_visited)) {
            return None;
        }
        let mut is_sure = parts.len() == 1 && entry.setting.scope.is_none();
        for simple in &parts[0].0.0 {
            let (can_hold, holds) = likeness.judge(simple);
            if !can_hold {
                return None;
            }
            is_sure &= holds;
        }
        let sure = if is_sure { Candidate::SURE } else { 0 };
        let around = match entry.wanted.1 == Marks::default() {
            true => 0,
            false => Candidate::AROUND,
        };
        Some(Candidate(number | sure | around))
    }

    /// Returns the selectors that elements like some can match. None of them
    /// names the id of the element.
    fn candidates(&self, likeness: &Likeness) -> Rc<[Candidate]> {
        if let Some(list) = self.known.borrow().lists.get(likeness) {
            return list.clone();
        }
        let mut list = Vec::new();
        let classes = likeness.classes();
        self.each_number(Atom::EMPTY, classes, likeness.local, &mut |number| {
            list.extend(self.judge(number, likeness));
        });
        let list: Rc<[Candidate]> = list.into();
        let mut known = self.known.borrow_mut();
        known.size += list.len() + 32;
        if known.size <= MOST_KNOWN {
            known.lists.insert(*likeness, list.clone());
        }
        list
    }

    /// Reports whether there is nothing.
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A layer with its name, the one around it and its place among all.
#[derive(Debug)]
struct Layer {
    /// The name; empty for those without one.
    name: String,
    /// The layer around it.
    around: usize,
    /// The place, more for stronger ones.
    place: u32,
}

/// The rules of a document or shadow tree.
#[derive(Default, Debug)]
pub struct RuleSet {
    /// Rules for elements.
    elements: Buckets,
    /// The places in `lists` of the rules for pseudo-elements.
    pseudos: FastMap<PseudoKey, usize>,
    /// The same for the pseudo-elements that many elements are asked for.
    places: [Option<usize>; USUAL],
    /// Rules for pseudo-elements.
    lists: Vec<Buckets>,
    /// The bits of the pseudo-elements there are rules for.
    usual: u16,
    /// Rules for the host.
    hosts: Vec<Entry>,
    /// Rules for what slots show.
    slotted: Vec<Entry>,
    /// Rules for parts of shadow trees.
    parts: Vec<Entry>,
    /// Rules for parts of cues.
    cues: Vec<Entry>,
    /// Whether the rules are those of a shadow tree.
    is_shadow: bool,
    /// Where scopes without a start begin in the sheet being collected.
    implicit: Option<NodeRef>,
    /// The layers; the first one stands for no layer.
    layers: Vec<Layer>,
    /// Keyframes by name.
    pub keyframes: FastMap<Atom, Rc<Rule>>,
    /// Descriptions of fonts.
    pub fonts: Vec<Rc<Rule>>,
    /// Styles of counters by name.
    pub counters: FastMap<Atom, Rc<Rule>>,
    /// Registered properties.
    pub registry: Registry,
    /// Rules for pages.
    pub pages: Vec<Rc<Rule>>,
    /// The rule for view transitions from and to other documents.
    pub crossing: Option<Rc<Rule>>,
    /// Palettes of fonts and places to try, by name.
    pub named: Vec<Rc<Rule>>,
    /// Functions by name.
    pub functions: FastMap<Atom, Rc<Function>>,
    /// The layers that named rules are in, by the kind and name.
    named_layers: FastMap<(u8, Atom), usize>,
    /// How many selectors there are.
    count: u32,
    /// Whether ids and classes are compared without case.
    is_quirky: bool,
    /// Whether a query about the viewport was asked.
    pub depends_on_device: bool,
    /// Whether there are rules for how elements start.
    has_starting: bool,
    /// For which elements changes of others matter, once that was asked.
    echoes: OnceCell<Echoes>,
}

/// Returns the text of a string in quotes.
pub fn unquote(text: &str) -> Option<String> {
    match parse::split(text).into_iter().next()?.token {
        crate::Token::String(text) => Some(text.into_owned()),
        _ => None,
    }
}

impl RuleSet {
    /// Collects the rules of style sheets that hold for a device.
    pub fn new(sheets: &[Rc<Sheet>], device: &Device, is_quirky: bool) -> RuleSet {
        RuleSet::owned(sheets, &[], false, device, is_quirky)
    }

    /// Collects like [`RuleSet::new`]. `roots` says for each sheet where a
    /// scope without a start begins in it, and `is_shadow` whether the sheets
    /// are those of a shadow tree.
    fn owned(
        sheets: &[Rc<Sheet>],
        roots: &[NodeRef],
        is_shadow: bool,
        device: &Device,
        is_quirky: bool,
    ) -> RuleSet {
        let mut set = RuleSet {
            is_quirky,
            is_shadow,
            ..RuleSet::default()
        };
        set.layers.push(Layer {
            name: String::new(),
            around: 0,
            place: 0,
        });
        for (at, sheet) in sheets.iter().enumerate() {
            if !sheet.is_disabled.get() {
                set.implicit = roots.get(at).copied();
                set.depends_on_device |= !sheet.media.borrow().is_always();
                if sheet.media.borrow().matches(device) {
                    set.collect(&sheet.rules.borrow(), &Rc::default(), device, 0);
                }
            }
        }
        set.order_layers();
        set
    }

    /// Collects rules that are for a document, apart from all others.
    fn apart(rules: &[Rc<Rule>], device: &Device, is_quirky: bool) -> RuleSet {
        let mut set = RuleSet::owned(&[], &[], false, device, is_quirky);
        set.collect(rules, &Rc::default(), device, 0);
        set
    }

    /// Returns the rules for elements or for a pseudo-element, if there are
    /// any.
    #[inline]
    fn buckets(&self, key: Option<PseudoKey>) -> Option<&Buckets> {
        let Some(key) = key else {
            return Some(&self.elements);
        };
        let at = match key.usual() {
            Some(number) => self.places[number],
            None => self.pseudos.get(&key.for_rules()).copied(),
        };
        at.map(|at| &self.lists[at])
    }

    /// Returns the number of a layer inside of another one.
    fn layer(&mut self, name: Option<&str>, around: usize) -> usize {
        let Some(name) = name else {
            self.layers.push(Layer {
                name: String::new(),
                around,
                place: 0,
            });
            return self.layers.len() - 1;
        };
        let mut at = around;
        for part in name.split('.') {
            let mut known = self.layers.iter().enumerate().skip(1);
            let found = known.find(|(_, layer)| layer.around == at && layer.name == part);
            at = match found {
                Some((number, _)) => number,
                None => {
                    self.layers.push(Layer {
                        name: part.to_owned(),
                        around: at,
                        place: 0,
                    });
                    self.layers.len() - 1
                }
            };
        }
        at
    }

    /// Gives every layer its place: later ones are stronger, and what is in no
    /// deeper layer is the strongest.
    fn order_layers(&mut self) {
        let mut next = 0;
        let mut stack = vec![(0, false)];
        while let Some((number, is_open)) = stack.pop() {
            if is_open {
                next += 1;
                self.layers[number].place = next;
                continue;
            }
            stack.push((number, true));
            let inner = (1..self.layers.len()).rev();
            stack.extend(
                inner
                    .filter(|other| self.layers[*other].around == number)
                    .map(|other| (other, false)),
            );
        }
    }

    /// Adds a selector of a rule where it belongs.
    fn add(&mut self, selectors: &Rc<SelectorList>, block: &Rc<LazyBlock>, setting: &Rc<Setting>) {
        self.count += 1;
        for (number, selector) in selectors.0.iter().enumerate() {
            let entry = Entry {
                selectors: selectors.clone(),
                number,
                block: block.clone(),
                order: self.count,
                setting: setting.clone(),
                wanted: Marks::wanted(selector, self.is_quirky),
            };
            match &selector.pseudo {
                Some(PseudoElement::Slotted(..)) => self.slotted.push(entry),
                Some(PseudoElement::Part(_)) => self.parts.push(entry),
                None if has_host(&selector.parts[0].0) => {
                    let subject = &selector.parts[0].0;
                    let is_only_host = subject
                        .0
                        .iter()
                        .any(|test| matches!(test, Simple::Host(_) | Simple::HostContext(_)));
                    if !is_only_host {
                        self.elements.add(entry.clone(), self.is_quirky);
                    }
                    self.hosts.push(entry);
                }
                None => {
                    if self.is_shadow && entry.setting.scope.is_some() {
                        self.hosts.push(entry.clone());
                    }
                    self.elements.add(entry, self.is_quirky);
                }
                Some(pseudo) => {
                    if matches!(pseudo, PseudoElement::Cue(_)) {
                        self.cues.push(entry.clone());
                    }
                    let Some(key) = PseudoKey::of_rules(pseudo) else {
                        continue;
                    };
                    self.usual |= key.bit().unwrap_or(0);
                    let is_quirky = self.is_quirky;
                    let next = self.lists.len();
                    let at = *self.pseudos.entry(key).or_insert(next);
                    if at == next {
                        self.lists.push(Buckets::default());
                    }
                    if let Some(number) = key.usual() {
                        self.places[number] = Some(at);
                    }
                    self.lists[at].add(entry, is_quirky);
                }
            }
        }
    }

    /// Keeps a rule with a name unless there is one in a stronger layer.
    fn wins(&mut self, kind: u8, name: Atom, layer: usize) -> bool {
        match self.named_layers.get(&(kind, name)) {
            Some(known) if *known != 0 && layer != 0 && *known > layer => false,
            Some(0) if layer != 0 => false,
            _ => {
                self.named_layers.insert((kind, name), layer);
                true
            }
        }
    }

    /// Collects rules.
    fn collect(
        &mut self,
        rules: &[Rc<Rule>],
        setting: &Rc<Setting>,
        device: &Device,
        depth: usize,
    ) {
        for rule in rules {
            let inner = rule.rules.borrow();
            match &rule.kind {
                RuleKind::Style(selectors, block) => {
                    let selectors = selectors.borrow().clone();
                    self.add(&selectors, block, setting);
                    self.collect_inside(&inner, &selectors, setting, device, depth);
                }
                RuleKind::Nested(block) => {
                    let scope = SelectorList::parse(":where(:scope)").expect("it is valid");
                    self.add(&Rc::new(scope), block, setting);
                }
                RuleKind::Media(media) => {
                    self.depends_on_device = true;
                    if media.borrow().matches(device) {
                        self.collect(&inner, setting, device, depth);
                    }
                }
                RuleKind::Supports(_, holds) => {
                    if *holds {
                        self.collect(&inner, setting, device, depth);
                    }
                }
                RuleKind::Import(import) => {
                    let media = import.media.borrow();
                    self.depends_on_device |= !media.is_always();
                    if !media.matches(device)
                        || import.supports.as_ref().is_some_and(|(_, holds)| !holds)
                    {
                        continue;
                    }
                    let mut changed = (**setting).clone();
                    if let Some(name) = &import.layer {
                        let name = (!name.is_empty()).then_some(name.as_str());
                        changed.layer = self.layer(name, setting.layer);
                    }
                    if let Some((_, start, end)) = &import.scope {
                        changed.scope = Some(Rc::new(Scope {
                            start: start.clone(),
                            end: end.clone(),
                            around: setting.scope.clone(),
                            implicit: self.implicit,
                        }));
                    }
                    let sheet = import.sheet.borrow().clone();
                    if let Some(sheet) = sheet
                        && depth < 32
                    {
                        self.collect(&sheet.rules.borrow(), &Rc::new(changed), device, depth + 1);
                    }
                }
                _ => self.collect_group(rule, &inner, None, setting, device, depth),
            }
        }
    }

    /// Collects what is inside of a style rule.
    fn collect_inside(
        &mut self,
        rules: &[Rc<Rule>],
        around: &Rc<SelectorList>,
        setting: &Rc<Setting>,
        device: &Device,
        depth: usize,
    ) {
        for rule in rules {
            let inner = rule.rules.borrow();
            match &rule.kind {
                RuleKind::Style(selectors, block) => {
                    let selectors = selectors.borrow().clone();
                    self.add(&selectors, block, setting);
                    self.collect_inside(&inner, &selectors, setting, device, depth);
                }
                RuleKind::Nested(block) => self.add(around, block, setting),
                RuleKind::Media(media) => {
                    self.depends_on_device = true;
                    if media.borrow().matches(device) {
                        self.collect_inside(&inner, around, setting, device, depth);
                    }
                }
                RuleKind::Supports(_, holds) => {
                    if *holds {
                        self.collect_inside(&inner, around, setting, device, depth);
                    }
                }
                _ => self.collect_group(rule, &inner, Some(around), setting, device, depth),
            }
        }
    }

    /// Collects a rule that changes what is around others, or has a name.
    fn collect_group(
        &mut self,
        rule: &Rc<Rule>,
        inner: &[Rc<Rule>],
        around: Option<&Rc<SelectorList>>,
        setting: &Rc<Setting>,
        device: &Device,
        depth: usize,
    ) {
        let mut changed = (**setting).clone();
        match &rule.kind {
            RuleKind::Container(_) => changed.containers.push(rule.clone()),
            RuleKind::Starting => {
                changed.is_starting = true;
                self.has_starting = true;
            }
            RuleKind::Layer(name) => changed.layer = self.layer(name.as_deref(), setting.layer),
            RuleKind::LayerNames(names) => {
                for name in names {
                    self.layer(Some(name), setting.layer);
                }
                return;
            }
            RuleKind::Scope(start, end) => {
                changed.scope = Some(Rc::new(Scope {
                    start: start.clone(),
                    end: end.clone(),
                    around: setting.scope.clone(),
                    implicit: self.implicit,
                }));
                self.collect(inner, &Rc::new(changed), device, depth);
                return;
            }
            RuleKind::Keyframes(name) => {
                let name = *name.borrow();
                if self.wins(0, name, setting.layer) {
                    self.keyframes.insert(name, rule.clone());
                }
                return;
            }
            RuleKind::CounterStyle(name, _) => {
                let name = *name.borrow();
                if self.wins(1, name, setting.layer) {
                    self.counters.insert(name, rule.clone());
                }
                return;
            }
            RuleKind::FontFace(..) | RuleKind::FontFeatures(..) => {
                self.fonts.push(rule.clone());
                return;
            }
            RuleKind::Function(function) => {
                if self.wins(3, function.name, setting.layer) {
                    self.depends_on_device |= function.asks_about_device();
                    self.functions.insert(function.name, function.clone());
                }
                return;
            }
            RuleKind::Page(..) => {
                self.pages.push(rule.clone());
                return;
            }
            RuleKind::ViewTransition(_) => {
                if self.wins(4, Atom::new(""), setting.layer) {
                    self.crossing = Some(rule.clone());
                }
                return;
            }
            RuleKind::Property(name, list) => {
                if self.wins(2, *name, setting.layer)
                    && let Some(mut registration) = registration(&list.borrow())
                {
                    if let Some(text) = &registration.initial {
                        self.depends_on_device |=
                            !crate::register::is_independent(text) || text.contains('v');
                        registration.initial = Some(crate::register::compute_initial(
                            &registration.syntax,
                            text,
                            device,
                        ));
                    }
                    self.registry.insert(*name, registration);
                }
                return;
            }
            RuleKind::FontPalette(..) => {
                self.named.push(rule.clone());
                self.fonts.push(rule.clone());
                return;
            }
            RuleKind::PositionTry(..) => {
                self.named.push(rule.clone());
                return;
            }
            _ => return,
        }
        let changed = Rc::new(changed);
        match around {
            Some(around) => self.collect_inside(inner, around, &changed, device, depth),
            None => self.collect(inner, &changed, device, depth),
        }
    }
}

/// Reads what `@property` registers.
pub fn registration(list: &[(Box<str>, Box<str>)]) -> Option<Registration> {
    let get = |name: &str| {
        list.iter()
            .find(|(known, _)| **known == *name)
            .map(|(_, value)| &**value)
    };
    let syntax = get("syntax")
        .and_then(unquote)
        .filter(|syntax| crate::register::is_syntax(syntax))
        .unwrap_or_else(|| "*".to_owned());
    let is_inherited = !get("inherits").is_some_and(|value| value.eq_ignore_ascii_case("false"));
    let initial = get("initial-value").map(Rc::from);
    let is_fine = match &initial {
        Some(text) => {
            let pieces = crate::parse::split(text);
            let is_alone = crate::parse::needs_element(&pieces) == Some(false);
            is_alone
                && crate::register::is_independent(text)
                && (syntax.trim() == "*" || crate::register::matches(syntax.trim(), text))
        }
        None => syntax.trim() == "*",
    };
    is_fine.then_some(Registration {
        syntax: syntax.trim().to_owned(),
        is_inherited,
        initial,
    })
}

/// Reports whether a rule that names the pseudo-element `inner` after its part
/// or slotted element is one for `key`.
fn is_for(inner: Option<&PseudoElement>, key: Option<PseudoKey>) -> bool {
    match inner {
        None => key.is_none(),
        Some(inner) => key.is_some() && PseudoKey::of(inner) == key,
    }
}

/// Reports whether a compound tests for the host.
fn has_host(compound: &Compound) -> bool {
    compound.0.iter().any(names_host)
}

/// A style that several elements share, with what it was made from.
struct Shared {
    /// The pseudo-element it is for, if it is for one.
    key: Option<PseudoKey>,
    /// The style of the parent.
    parent: Rc<Style>,
    /// The blocks that match, with where they come from.
    blocks: Box<[(usize, u32)]>,
    /// The style.
    style: Rc<Style>,
}

impl Shared {
    /// Returns what stands for a selector that matches among those a shared
    /// style was made from.
    #[inline]
    fn part_of(each: &Match) -> (usize, u32) {
        (Rc::as_ptr(&each.block) as usize, each.level.layer)
    }

    /// Returns a number that is most often another one for other styles.
    fn digest(key: Option<PseudoKey>, parent: &Rc<Style>, matches: &[Match]) -> u64 {
        let mut state = FastHasher::default();
        key.hash(&mut state);
        state.write_usize(Rc::as_ptr(parent) as usize);
        for (block, level) in matches.iter().map(Shared::part_of) {
            state.write_usize(block);
            state.write_u32(level);
        }
        state.finish()
    }

    /// Reports whether it was made from the same.
    fn is_of(&self, key: Option<PseudoKey>, parent: &Rc<Style>, matches: &[Match]) -> bool {
        Rc::ptr_eq(&self.parent, parent)
            && self.key == key
            && self.blocks.len() == matches.len()
            && matches
                .iter()
                .zip(&self.blocks)
                .all(|(each, own)| Shared::part_of(each) == *own)
    }
}

/// Styles of pseudo-elements; nothing for those no rule is for.
#[derive(Default)]
struct PseudoStyles {
    /// Those of the pseudo-elements that many elements are asked for.
    usual: [FastMap<NodeRef, Option<Rc<Style>>>; USUAL],
    /// Those of others.
    others: FastMap<(NodeRef, PseudoKey), Option<Rc<Style>>>,
}

impl PseudoStyles {
    /// Returns a style if it is known.
    fn get(&self, node: NodeRef, key: PseudoKey) -> Option<&Option<Rc<Style>>> {
        match key.usual() {
            Some(number) => self.usual[number].get(&node),
            None => self.others.get(&(node, key)),
        }
    }

    /// Keeps a style.
    fn insert(&mut self, node: NodeRef, key: PseudoKey, style: Option<Rc<Style>>) {
        match key.usual() {
            Some(number) => self.usual[number].insert(node, style),
            None => self.others.insert((node, key), style),
        };
    }

    /// Forgets the styles of the pseudo-elements of an element.
    fn forget(&mut self, node: NodeRef) {
        for styles in &mut self.usual {
            styles.remove(&node);
        }
        self.others.retain(|(known, _), _| *known != node);
    }

    /// Forgets the styles of elements that are gone.
    fn forget_dead(&mut self, is_alive: &impl Fn(&NodeRef) -> bool) {
        for styles in &mut self.usual {
            styles.retain(|node, _| is_alive(node));
        }
        self.others.retain(|(node, _), _| is_alive(node));
    }

    /// Forgets all styles.
    fn clear(&mut self) {
        self.usual.iter_mut().for_each(FastMap::clear);
        self.others.clear();
    }
}

/// The styles of everything in a document.
pub struct Styles {
    /// The rules of the browser.
    browser: Rc<RuleSet>,
    /// The rules of the browser for old pages.
    quirks: Rc<RuleSet>,
    /// The rules of the document and shadow trees by their root.
    scopes: RefCell<FastMap<NodeRef, Rc<RuleSet>>>,
    /// Which pseudo-elements some rule can be for, by their bits, once that is
    /// known.
    styled: Cell<Option<u16>>,
    /// Styles that were worked out.
    cache: RefCell<FastMap<NodeRef, Rc<Style>>>,
    /// How highlighted parts of elements look.
    overlays: RefCell<FastMap<(NodeRef, PseudoKey), Option<Overlay>>>,
    /// Those of pseudo-elements.
    pseudos: RefCell<PseudoStyles>,
    /// Styles by a number for what they were made from.
    shared: RefCell<FastMap<u64, Vec<Shared>>>,
    /// The declarations attributes stand for, for elements that share them.
    hints: RefCell<Vec<Rc<LazyBlock>>>,
    /// What the page is shown on.
    pub device: Cell<Device>,
    /// Properties that scripts registered.
    pub registry: RefCell<Registry>,
    /// The size of the font of the root element with that of its letters and
    /// lines.
    root: Cell<(f64, FontSizes, f64)>,
    /// The `zoom` of the root element.
    root_zoom: Cell<f64>,
    /// Whether the rules of `@starting-style` are used now.
    is_starting: Cell<bool>,
    /// Whether the styles of pseudo-elements without content are wanted.
    wants_bare: Cell<bool>,
    /// What stands for the style of a pseudo-element without content.
    bare: Rc<Style>,
    /// Whether rules for a pseudo-element are collected, whose element can be
    /// its container.
    is_inside: Cell<bool>,
    /// The pseudo-element rules are tested for.
    tested: Cell<Option<PseudoKey>>,
    /// Styles of pseudo-elements without what animations change.
    calm_pseudos: RefCell<PseudoStyles>,
    /// Styles without what animations change.
    calm: RefCell<FastMap<NodeRef, Rc<Style>>>,
    /// What elements and all around them have.
    marks: RefCell<FastMap<NodeRef, Marks>>,
    /// Whether scopes start at elements, as far as that was asked.
    starts: Starts,
    /// Declarations for cues without those that mean nothing there.
    cues: RefCell<Vec<Rc<LazyBlock>>>,
    /// The element whose rules were looked for last.
    looked: Cell<Option<Looked>>,
    /// Places for values that are not in use.
    spare: RefCell<Vec<Picked>>,
    /// What matters about the tree for the styles that were worked out.
    ties: Ties,
    /// Elements whose styles are to be worked out again although nothing in the
    /// tree changed, with those around them for which that is so too.
    spoiled: RefCell<Vec<(NodeRef, Reach)>>,
    /// Elements whose styles changed since somebody asked, or nothing if any can
    /// have.
    touched: RefCell<Option<Vec<NodeRef>>>,
    /// Grows whenever the boxes of the page can change.
    turn: Cell<u64>,
    /// Whether styles were worked out for boxes that are not those of their
    /// elements.
    has_lent: Cell<bool>,
}

thread_local! {
    static BROWSER: (Rc<RuleSet>, Rc<RuleSet>) = (
        read_own(include_str!("browser.css")),
        read_own(include_str!("quirks.css")),
    );
    static CONTROLS: Rc<RuleSet> = read_own(include_str!("controls.css"));
    static PARTS: [Rc<LazyBlock>; 6] = [
        "isolation: isolate",
        "animation-name: -ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter",
        "animation-name: -ua-view-transition-fade-in, -ua-mix-blend-mode-plus-lighter",
        "animation-name: -ua-view-transition-fade-out",
        "animation-name: -ua-view-transition-fade-in",
        "view-transition-name: root; view-transition-group: contain",
    ].map(read_block);
}

/// Reads a style sheet of the browser.
fn read_own(text: &str) -> Rc<RuleSet> {
    let sheet = Sheet::parse(crate::block::Source {
        text: text.to_owned(),
        ..Default::default()
    });
    Rc::new(RuleSet::new(&[sheet], &Device::default(), false))
}

/// Reports whether a property means something for cues.
fn fits_cues(property: Property) -> bool {
    const NAMES: [&str; 5] = [
        "background-",
        "font-",
        "outline-",
        "text-decoration-",
        "white-space-",
    ];
    matches!(
        property,
        Property::COLOR
            | Property::LINE_HEIGHT
            | Property::OPACITY
            | Property::TEXT_COMBINE_UPRIGHT
            | Property::TEXT_SHADOW
            | Property::TEXT_WRAP_MODE
            | Property::VISIBILITY
    ) || NAMES.iter().any(|own| property.name().starts_with(own))
}

/// Reports whether a value has something loaded from an address that the
/// declaration does not name itself. What comes from an attribute must not, so
/// that attributes are not sent to a server.
fn loads_address(value: &Value, written: &str) -> bool {
    let is_from_outside = |text: &str| !written.contains(text);
    match value {
        Value::Url(address) => is_from_outside(&address.text),
        Value::List(items) => items.iter().any(|item| loads_address(item, written)),
        Value::Function(function) => {
            let is_set = function.name.name() == "image-set";
            function.items.iter().any(|item| match item {
                Value::Text(text) => is_set && is_from_outside(text),
                item => loads_address(item, written),
            })
        }
        _ => false,
    }
}

/// What was picked for a property.
#[derive(Clone, Default)]
struct Pick {
    /// The value that won, once there is one.
    value: Option<Value>,
    /// Only values below this level can win, after a value that goes back.
    limit: Option<Level>,
    /// The number of the block that must not win again.
    not: Option<usize>,
}

/// Works out the values that a style needs from others.
struct Resolver<'a> {
    /// The element.
    node: NodeRef,
    /// The declared properties of the page, not worked out yet.
    declared: FastMap<Atom, Value>,
    /// Those being worked out, each with the place of the first one here that
    /// it is in a circle with.
    open: Vec<(Atom, Option<usize>)>,
    /// Those that were worked out in a circle, with the first one of it that
    /// was open then.
    circles: FastMap<Atom, Atom>,
    /// Those that were worked out.
    done: FastMap<Atom, Option<Rc<str>>>,
    /// Those of the parent.
    parent: Rc<Custom>,
    /// What is registered.
    registry: &'a [&'a Registry],
    /// What lengths are worked out with.
    basis: Option<Basis<'a>>,
    /// The functions of the page, the nearest ones first.
    functions: &'a [&'a FastMap<Atom, Rc<Function>>],
    /// What the page is shown on.
    device: &'a Device,
    /// Asks about the containers of the element.
    containers: &'a dyn Fn(&[ContainerQuery]) -> bool,
    /// Whether the value of an attribute went into what is being worked out.
    has_attribute: bool,
    /// The custom properties that such values went into.
    tainted: Vec<Atom>,
    /// Where the attributes that were read are noted.
    ties: &'a Ties,
}

impl Resolver<'_> {
    /// Returns what is registered about a property.
    fn registration(&self, name: Atom) -> Option<&Registration> {
        self.registry
            .iter()
            .find_map(|registry| registry.get(&name))
    }

    /// Returns the value a property has without a declaration.
    fn undeclared(&self, name: Atom) -> Option<Rc<str>> {
        match self.registration(name) {
            Some(known) if !known.is_inherited => known.initial.clone(),
            Some(known) => self.parent.get(name).or_else(|| known.initial.clone()),
            None => self.parent.get(name),
        }
    }

    /// Returns the place of the first open property that one that was worked
    /// out shares a circle with, if there is one.
    fn circle_start(&self, name: Atom) -> Option<usize> {
        let mut start = self.circles.get(&name)?;
        loop {
            let at = self.open.iter().position(|(open, _)| open == start);
            if at.is_some() {
                return at;
            }
            start = self.circles.get(start)?;
        }
    }

    /// Notes that the last open property is in a circle with the one at a
    /// place and all in between.
    fn close_circle(&mut self, at: usize) {
        if let Some((_, reach)) = self.open.last_mut() {
            *reach = Some(reach.map_or(at, |reach| reach.min(at)));
        }
    }
}

impl Values for Resolver<'_> {
    fn custom(&mut self, name: Atom) -> Option<Rc<str>> {
        if let Some(value) = self.done.get(&name).cloned() {
            self.has_attribute |= self.tainted.contains(&name);
            if let Some(at) = self.circle_start(name) {
                self.close_circle(at);
            }
            return value;
        }
        if let Some(at) = self.open.iter().position(|(open, _)| *open == name) {
            self.close_circle(at);
            return None;
        }
        let Some(declared) = self.declared.get(&name).cloned() else {
            return self.undeclared(name);
        };
        self.open.push((name, None));
        let had_attribute = std::mem::take(&mut self.has_attribute);
        let mut value = match &declared {
            Value::Raw(raw) => {
                if raw.needs_element() {
                    fill(raw, self).map(|text| Rc::from(text.trim_start()))
                } else {
                    Some(raw.shared())
                }
            }
            _ => None,
        };
        if self.has_attribute {
            self.tainted.push(name);
        }
        self.has_attribute |= had_attribute;
        let reach = self.open.pop().and_then(|(_, reach)| reach);
        if let Some(reach) = reach {
            value = None;
            if reach < self.open.len() {
                self.circles.insert(name, self.open[reach].0);
                self.close_circle(reach);
            }
        }
        let word = match (&declared, &value) {
            (Value::Word(word), _) => Some(*word),
            (_, Some(text)) if text.len() <= LONGEST_GLOBAL => {
                Word::find(text).filter(|word| word.is_global())
            }
            _ => None,
        };
        let registered = self.registration(name).cloned();
        value = match word {
            Some(Word::INHERIT) => self
                .parent
                .get(name)
                .or_else(|| registered.as_ref().and_then(|known| known.initial.clone())),
            Some(Word::INITIAL) => registered.as_ref().and_then(|known| known.initial.clone()),
            Some(_) => self.undeclared(name),
            None => match (&registered, value) {
                (None, value) => value,
                (Some(known), value) => {
                    let made = match (&value, &self.basis) {
                        (Some(text), Some(basis)) => work_out(&known.syntax, text, basis),
                        (text, _) => text.clone(),
                    };
                    made.or_else(|| self.undeclared(name))
                }
            },
        };
        self.done.insert(name, value.clone());
        value
    }

    fn attribute(&mut self, name: &str) -> Option<String> {
        self.ties.attributes.borrow_mut().insert(Atom::new(name));
        let element = self.node.as_element()?;
        let value = element
            .attribute(Atom::new(name))
            .map(|value| value.to_string());
        let value = value.or_else(|| {
            let lower = name.to_ascii_lowercase();
            element
                .attribute(Atom::new(&lower))
                .map(|value| value.to_string())
        });
        self.has_attribute |= value.is_some();
        value
    }

    fn siblings(&mut self, is_count: bool) -> usize {
        self.ties.ask_around(self.node, is_count, Reach::WHOLE);
        self.ties.ask_around(self.node, false, Reach::WHOLE);
        let is_element = |node: &NodeRef| node.as_element().is_some();
        let before = std::iter::successors(self.node.previous(), |node| node.previous());
        let index = before.filter(is_element).count() + 1;
        if !is_count {
            return index;
        }
        let after = std::iter::successors(self.node.next(), |node| node.next());
        index + after.filter(is_element).count()
    }

    fn test(&mut self, name: &str, inside: &str) -> bool {
        match name {
            "supports" => crate::condition::supports(inside),
            "media" => self.basis.as_ref().is_some_and(|basis| {
                let whole = media::MediaList::parse(&format!("({inside})")).matches(basis.device);
                whole || media::MediaList::parse(inside).matches(basis.device)
            }),
            _ => false,
        }
    }

    fn amount(&mut self, text: &str) -> Option<(u8, f64)> {
        amount_of(text, self.basis.as_ref()?)
    }

    fn inherited(&mut self, name: Atom) -> Option<Rc<str>> {
        self.parent.get(name)
    }

    fn initial(&mut self, name: Atom) -> Option<Rc<str>> {
        self.registration(name)
            .and_then(|known| known.initial.clone())
    }

    fn meaning(&mut self, name: Atom, value: &str) -> Option<Option<Rc<str>>> {
        let registered = self.registration(name).cloned();
        let initial = registered.as_ref().and_then(|known| known.initial.clone());
        Some(match Word::find(value).filter(|word| word.is_global()) {
            Some(Word::INITIAL) => initial,
            Some(Word::INHERIT) => self.parent.get(name).or(initial),
            Some(_) => self.undeclared(name),
            None => {
                let text = substitute(value, self)?;
                Some(match (&registered, &self.basis) {
                    (Some(known), Some(basis)) => work_out(&known.syntax, &text, basis)?,
                    _ => text.into(),
                })
            }
        })
    }

    fn function(&mut self, name: Atom) -> Option<Rc<Function>> {
        self.functions
            .iter()
            .find_map(|functions| functions.get(&name).cloned())
    }

    fn computed(&mut self, syntax: &str, text: &str) -> Option<String> {
        match &self.basis {
            Some(basis) => work_out(syntax, text, basis).map(|made| made.to_string()),
            None => crate::register::matches(syntax, text).then(|| text.to_owned()),
        }
    }

    fn fits_media(&mut self, media: &media::MediaList) -> bool {
        media.matches(self.device)
    }

    fn fits_containers(&mut self, queries: &[ContainerQuery]) -> bool {
        (self.containers)(queries)
    }
}

/// Answers with the values of an element that is a container.
struct Contained<'a> {
    /// Its style.
    style: &'a Style,
    /// What knows its attributes.
    inner: Resolver<'a>,
}

impl Values for Contained<'_> {
    fn custom(&mut self, name: Atom) -> Option<Rc<str>> {
        self.style.custom.get(name)
    }

    fn attribute(&mut self, name: &str) -> Option<String> {
        self.inner.attribute(name)
    }

    fn siblings(&mut self, is_count: bool) -> usize {
        self.inner.siblings(is_count)
    }

    fn test(&mut self, name: &str, inside: &str) -> bool {
        self.inner.test(name, inside)
    }

    fn amount(&mut self, text: &str) -> Option<(u8, f64)> {
        self.inner.amount(text)
    }

    fn inherited(&mut self, name: Atom) -> Option<Rc<str>> {
        self.inner.inherited(name)
    }

    fn initial(&mut self, name: Atom) -> Option<Rc<str>> {
        self.inner.initial(name)
    }

    fn meaning(&mut self, name: Atom, value: &str) -> Option<Option<Rc<str>>> {
        self.inner.meaning(name, value)
    }

    fn function(&mut self, name: Atom) -> Option<Rc<Function>> {
        self.inner.function(name)
    }

    fn computed(&mut self, syntax: &str, text: &str) -> Option<String> {
        self.inner.computed(syntax, text)
    }

    fn fits_media(&mut self, media: &media::MediaList) -> bool {
        self.inner.fits_media(media)
    }
}

impl Contained<'_> {
    /// Reports whether a test of the values of the container holds.
    fn fits(&mut self, test: &StyleTest) -> bool {
        match test {
            StyleTest::Exists(name) => {
                let own = self.style.custom.get(*name);
                let usual = self
                    .inner
                    .registration(*name)
                    .map(|own| own.initial.clone());
                own.is_some() && Some(own) != usual
            }
            StyleTest::Is(name, value) => {
                let own = self.style.custom.get(*name);
                let known = self.inner.registration(*name).cloned();
                let initial = known.as_ref().and_then(|known| known.initial.clone());
                let word = Word::find(value).filter(|word| word.is_global());
                let is_inherited = known.as_ref().is_none_or(|known| known.is_inherited);
                let around = self.inner.parent.get(*name).or_else(|| initial.clone());
                let wanted = match word {
                    Some(Word::INITIAL) => initial,
                    Some(Word::INHERIT) => around,
                    Some(_) if is_inherited => around,
                    Some(_) => initial,
                    None => {
                        let Some(text) = substitute(value, self) else {
                            return false;
                        };
                        let made = match (&known, &self.inner.basis) {
                            (Some(known), Some(basis)) => work_out(&known.syntax, &text, basis),
                            _ => Some(text.as_str().into()),
                        };
                        if made.is_none() {
                            return false;
                        }
                        made
                    }
                };
                own.as_deref().map(str::trim) == wanted.as_deref().map(str::trim)
            }
            StyleTest::Range(parts, signs) => {
                let amounts: Option<Vec<(u8, f64)>> =
                    parts.iter().map(|part| self.amount(part)).collect();
                amounts.is_some_and(|amounts| {
                    amounts.windows(2).zip(signs).all(|(pair, sign)| {
                        (pair[0].0 == pair[1].0 || pair.contains(&(0, 0.0)))
                            && sign.compare(pair[0].1, pair[1].1)
                    })
                })
            }
        }
    }

    /// Returns what a side of a comparison measures and how much.
    fn amount(&mut self, part: &str) -> Option<(u8, f64)> {
        let is_name = part.starts_with("--") && !part.contains(char::is_whitespace);
        let text = match is_name {
            true => self.style.custom.get(Atom::new(part))?.to_string(),
            false => substitute(part, self)?,
        };
        amount_of(&text, self.inner.basis.as_ref()?)
    }
}

/// The place of the rules of a document among those of shadow trees, whose
/// places are lower the deeper they are.
const OUTERMOST: u16 = 1000;

/// Returns the place of the rules of the tree an element is in among those of
/// all trees.
fn context_of(node: NodeRef) -> u16 {
    let mut depth = 0;
    let mut root = root_of(node);
    while let Some(shadow) = root.as_shadow() {
        depth += 1;
        root = root_of(shadow.host);
    }
    OUTERMOST.saturating_sub(depth)
}

/// Returns the declarations that a view transition has for one of its parts.
fn own_block(parts: Option<&Parts>, part: Part, name: Atom) -> Option<Rc<LazyBlock>> {
    let group = &parts?.groups[parts?.find(name)?];
    match part {
        Part::Group => return Some(group.block.clone()),
        Part::Children => return Some(group.inner_block.clone()),
        _ => {}
    }
    let has_both = group.old.is_some() && group.new.is_some();
    PARTS.with(|blocks| match part {
        Part::Pair if has_both => Some(blocks[0].clone()),
        Part::Old if has_both => Some(blocks[1].clone()),
        Part::New if has_both => Some(blocks[2].clone()),
        Part::Old if group.old.is_some() => Some(blocks[3].clone()),
        Part::New if group.new.is_some() => Some(blocks[4].clone()),
        _ => None,
    })
}

/// Reads a rule with keyframes of the browser.
pub fn read_keyframes(text: &str) -> Option<Rc<Rule>> {
    let sheet = Sheet::parse(crate::block::Source {
        text: text.to_owned(),
        ..Default::default()
    });
    let rules = sheet.rules.borrow();
    rules.first().cloned()
}

/// Reads declarations of the browser.
pub fn read_block(text: &str) -> Rc<LazyBlock> {
    let block = crate::block::Block::parse(text, parse::Context::default());
    Rc::new(block.into())
}

/// Returns the parent of a node in the tree that is shown: the slot it is in,
/// or the host above a shadow tree.
pub fn shown_parent(node: NodeRef, environment: &dyn Environment) -> Option<NodeRef> {
    let parent = node.parent()?;
    match parent.kind() {
        Kind::Element if parent.shadow().is_some() => environment.slot(node),
        Kind::Element => Some(parent),
        Kind::Shadow => parent.as_shadow().map(|shadow| shadow.host),
        _ => None,
    }
}

/// The length of the longest word that stands for a value of any property.
const LONGEST_GLOBAL: usize = "revert-layer".len();

/// Reports whether any of some declarations can give a pseudo-element content.
fn has_content(matches: &[Match]) -> bool {
    matches.iter().any(|each| {
        let block = each.block.get();
        let mut list = block.list.iter();
        list.any(|one| one.target == Target::Known(Property::CONTENT))
    })
}

/// Returns the root of the tree a node is in.
fn root_of(node: NodeRef) -> NodeRef {
    let mut at = node;
    while let Some(parent) = at.parent() {
        at = parent;
    }
    at
}

/// Reports whether the page names dark colours for its root, where the root
/// asks for none itself.
pub(crate) fn has_page_scheme(device: &Device) -> bool {
    device.scheme & 2 != 0 && (device.is_dark || device.scheme & 1 == 0)
}

/// Reports whether a node is the root element.
fn is_root_element(node: NodeRef) -> bool {
    node.parent()
        .is_some_and(|parent| parent.kind() == Kind::Document)
}

impl Default for Styles {
    fn default() -> Self {
        let (browser, quirks) = BROWSER.with(Clone::clone);
        Styles {
            browser,
            quirks,
            scopes: RefCell::default(),
            styled: Cell::new(None),
            cache: RefCell::default(),
            overlays: RefCell::default(),
            pseudos: RefCell::default(),
            shared: RefCell::default(),
            hints: RefCell::default(),
            device: Cell::new(Device::default()),
            registry: RefCell::default(),
            root: Cell::new((16.0, FontSizes::guess(16.0), 18.0)),
            root_zoom: Cell::new(1.0),
            is_starting: Cell::new(false),
            wants_bare: Cell::new(false),
            bare: Style::initial(),
            calm: RefCell::default(),
            marks: RefCell::default(),
            starts: Starts::default(),
            is_inside: Cell::new(false),
            tested: Cell::new(None),
            calm_pseudos: RefCell::default(),
            cues: RefCell::default(),
            looked: Cell::new(None),
            spare: RefCell::default(),
            ties: Ties::default(),
            spoiled: RefCell::default(),
            touched: RefCell::default(),
            turn: Cell::new(0),
            has_lent: Cell::new(false),
        }
    }
}

impl Styles {
    /// Forgets all styles, but not the rules.
    pub fn clear(&self) {
        self.cache.borrow_mut().clear();
        self.overlays.borrow_mut().clear();
        self.pseudos.borrow_mut().clear();
        self.shared.borrow_mut().clear();
        self.hints.borrow_mut().clear();
        self.calm.borrow_mut().clear();
        self.calm_pseudos.borrow_mut().clear();
        self.looked.set(None);
        self.marks.borrow_mut().clear();
        self.starts.borrow_mut().clear();
        self.cues.borrow_mut().clear();
        self.ties.clear();
        self.spoiled.borrow_mut().clear();
        self.touched.borrow_mut().take();
        self.has_lent.set(false);
        self.advance();
    }

    /// Forgets nodes that are gone, as nothing here keeps them. This has to be
    /// done whenever the heap is collected.
    pub fn forget_dead(&self, is_alive: impl Fn(&NodeRef) -> bool) {
        self.scopes.borrow_mut().retain(|node, _| is_alive(node));
        self.cache.borrow_mut().retain(|node, _| is_alive(node));
        self.calm.borrow_mut().retain(|node, _| is_alive(node));
        self.marks.borrow_mut().retain(|node, _| is_alive(node));
        let mut overlays = self.overlays.borrow_mut();
        overlays.retain(|(node, _), _| is_alive(node));
        let mut starts = self.starts.borrow_mut();
        starts.retain(|(_, node), _| is_alive(node));
        self.pseudos.borrow_mut().forget_dead(&is_alive);
        self.calm_pseudos.borrow_mut().forget_dead(&is_alive);
        self.spoiled.borrow_mut().retain(|(node, _)| is_alive(node));
        if let Some(touched) = &mut *self.touched.borrow_mut() {
            touched.retain(&is_alive);
        }
        self.looked.set(None);
        self.ties.forget_dead(&is_alive);
    }

    /// Works out the style of an element and its pseudo-elements again, and
    /// those of the elements inside of it that depend on that. `calm` knows of
    /// no animations.
    pub fn renew(&self, node: NodeRef, environment: &dyn Environment, calm: &dyn Environment) {
        self.overlays.borrow_mut().clear();
        self.spoil(node, Reach::OWN);
        self.revise_with(&Changes::default(), None, true, environment, calm);
    }

    /// Reports whether there are rules for how elements start.
    pub fn has_starting(&self) -> bool {
        self.scopes
            .borrow()
            .values()
            .any(|rules| rules.has_starting)
    }

    /// Returns the style an element or pseudo-element starts with when it is
    /// shown first.
    pub fn starting(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        let around = match key {
            Some(_) => Some(self.calm(node, environment)),
            None => shown_parent(node, environment).map(|parent| self.calm(parent, environment)),
        };
        self.is_starting.set(true);
        let style = self.compute(node, key, around.as_ref(), environment);
        self.is_starting.set(false);
        style
    }

    /// Returns the style of an element without what animations change. The
    /// environment must know of none.
    pub fn calm(&self, node: NodeRef, environment: &dyn Environment) -> Rc<Style> {
        if let Some(style) = self.calm.borrow().get(&node) {
            return style.clone();
        }
        let around = shown_parent(node, environment).map(|parent| self.calm(parent, environment));
        let same = self.same_when_calm(node, around.as_ref(), environment);
        let style = same.or_else(|| self.compute(node, None, around.as_ref(), environment));
        let style = style.expect("elements always have one");
        node.flags.set(node.flags.get() | STYLED);
        self.calm.borrow_mut().insert(node, style.clone());
        style
    }

    /// Returns the style of a pseudo-element without what animations change.
    pub fn calm_pseudo(
        &self,
        node: NodeRef,
        key: PseudoKey,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        if !matches!(key, PseudoKey::Transition(..)) {
            let around = self.calm(node, environment);
            let live = self.cache.borrow().get(&node).cloned();
            if live.is_some_and(|live| Rc::ptr_eq(&live, &around))
                && environment.is_still(node, Some(key))
                && let Some(known) = self.pseudos.borrow().get(node, key)
            {
                return known.clone();
            }
            return self.compute(node, Some(key), Some(&around), environment);
        }
        let first = self.calm(node, environment);
        self.nested(node, key, first, &self.calm_pseudos, environment)
    }

    /// Returns the style of a part of a view transition, which inherits from
    /// the part around it, and that of the first one from `outer`. Styles are
    /// kept in `cache`.
    fn nested(
        &self,
        node: NodeRef,
        key: PseudoKey,
        outer: Rc<Style>,
        cache: &RefCell<PseudoStyles>,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        let parts = environment.parts(node);
        let mut open = vec![key];
        let mut style = Some(outer.clone());
        while let Some(next) = open[open.len() - 1].around(parts.as_deref()) {
            if let Some(known) = cache.borrow().get(node, next) {
                style = known.clone();
                break;
            }
            open.push(next);
        }
        while let Some(key) = open.pop() {
            let around = style.unwrap_or_else(|| outer.clone());
            style = self.compute(node, Some(key), Some(&around), environment);
            cache.borrow_mut().insert(node, key, style.clone());
        }
        style
    }

    /// Returns the keyframes of the browser with a name.
    pub fn own_keyframes(&self, name: Atom) -> Option<Rc<Rule>> {
        self.browser.keyframes.get(&name).cloned()
    }

    /// Returns the root of the tree whose rules set a property of an element:
    /// that of its document or of a shadow tree around it, in it, or with a
    /// slot it is shown in.
    pub fn source_tree(
        &self,
        node: NodeRef,
        property: Property,
        environment: &dyn Environment,
    ) -> NodeRef {
        let own = root_of(node);
        let mut matches = self.matches(node, None, environment);
        if let Some(block) = environment.inline(node) {
            matches.push(Match {
                level: Level {
                    origin: Origin::Page,
                    context: context_of(node),
                    is_inline: true,
                    layer: 0,
                },
                specificity: 0,
                nearness: 0,
                order: 0,
                block,
            });
        }
        let found = matches.iter().filter_map(|each| {
            let block = each.block.get();
            let mut list = block.list.iter();
            let set = list.find(|one| one.target == Target::Known(property))?;
            let level = each.level;
            let context = match set.is_important {
                true => u16::MAX - level.context,
                false => level.context,
            };
            let order = (each.specificity, each.nearness, each.order);
            let place = (level.origin, context, level.is_inline, level.layer);
            Some(((set.is_important, place, order), level))
        });
        let Some((_, level)) = found.max_by_key(|(order, _)| *order) else {
            return own;
        };
        if level.is_inline || level.origin != Origin::Page {
            return own;
        }
        let mut hosts: Vec<NodeRef> = Vec::new();
        let mut root = own;
        while let Some(host) = root.as_shadow().map(|shadow| shadow.host) {
            hosts.push(host);
            root = root_of(host);
        }
        let depth = usize::from(OUTERMOST - level.context.min(OUTERMOST));
        if depth <= hosts.len() {
            let steps = hosts.len() - depth;
            return steps
                .checked_sub(1)
                .map_or(own, |step| root_of(hosts[step]));
        }
        let mut slots =
            std::iter::successors(environment.slot(node), |slot| environment.slot(*slot));
        match slots.nth(depth - hosts.len() - 1) {
            Some(slot) => root_of(slot),
            None => node.shadow().unwrap_or(own),
        }
    }

    /// Returns what is registered about a property of the page.
    pub fn registration(&self, node: NodeRef, name: Atom) -> Option<Registration> {
        if let Some(known) = self.registry.borrow().get(&name) {
            return Some(known.clone());
        }
        let rules = self.rules(root_of(node))?;
        rules.registry.get(&name).cloned()
    }

    /// Returns the keyframes with a name that an element sees.
    pub fn keyframes(&self, node: NodeRef, name: Atom) -> Option<Rc<Rule>> {
        let scopes = self.scopes.borrow();
        let find = |root: NodeRef| scopes.get(&root)?.keyframes.get(&name).cloned();
        let mut root = root_of(node);
        loop {
            if let Some(found) = find(root) {
                return Some(found);
            }
            match root.as_shadow() {
                Some(shadow) => root = root_of(shadow.host),
                None => break,
            }
        }
        node.shadow().and_then(find)
    }

    /// Forgets the rules of all trees.
    pub fn clear_rules(&self) {
        self.scopes.borrow_mut().clear();
        self.styled.set(None);
        self.clear();
    }

    /// Returns the `@page` rules of a document or shadow tree.
    pub fn page_rules(&self, root: NodeRef) -> Vec<Rc<Rule>> {
        let scopes = self.scopes.borrow();
        scopes
            .get(&root)
            .map_or_else(Vec::new, |set| set.pages.clone())
    }

    /// Forgets the rules of a tree that is not shown anymore.
    pub fn drop_rules(&self, root: NodeRef) {
        if self.scopes.borrow_mut().remove(&root).is_some() {
            self.styled.set(None);
            self.starts.borrow_mut().clear();
        }
    }

    /// Reports whether the rules of a tree matter only for what is in it and
    /// for its host.
    pub fn is_closed(&self, root: NodeRef) -> bool {
        let scopes = self.scopes.borrow();
        scopes.get(&root).is_none_or(|set| {
            set.fonts.is_empty()
                && set.counters.is_empty()
                && set.registry.is_empty()
                && set.pages.is_empty()
                && set.named.is_empty()
                && set.crossing.is_none()
        })
    }

    /// Sets the style sheets of a document or shadow tree.
    pub fn set_sheets(&self, root: NodeRef, sheets: &[Rc<Sheet>]) {
        self.set_owned_sheets(root, sheets, &[]);
    }

    /// Sets the style sheets like [`Styles::set_sheets`]. `roots` says for each
    /// sheet where a scope without a start begins in it.
    pub fn set_owned_sheets(&self, root: NodeRef, sheets: &[Rc<Sheet>], roots: &[NodeRef]) {
        let is_quirky = root
            .owner()
            .as_document()
            .is_some_and(|document| document.quirks.get() == Quirks::Yes);
        let is_shadow = root.as_shadow().is_some();
        let set = RuleSet::owned(sheets, roots, is_shadow, &self.device.get(), is_quirky);
        self.scopes.borrow_mut().insert(root, Rc::new(set));
        self.starts.borrow_mut().clear();
        self.styled.set(None);
    }

    /// Returns the rules of a document or shadow tree.
    pub fn rules(&self, root: NodeRef) -> Option<Rc<RuleSet>> {
        self.scopes.borrow().get(&root).cloned()
    }

    /// Reports whether rules of the page are for a pseudo-element that a test
    /// holds for.
    pub fn has_rules_for(&self, test: impl Fn(PseudoKey) -> bool) -> bool {
        let scopes = self.scopes.borrow();
        scopes
            .values()
            .any(|rules| rules.pseudos.keys().any(|key| test(*key)))
    }

    /// Reports whether no rule of the browser or the page can be for a
    /// pseudo-element, whatever its element is.
    fn is_unstyled(&self, key: PseudoKey) -> bool {
        let Some(bit) = key.bit() else {
            return false;
        };
        let known = self.styled.get().unwrap_or_else(|| {
            let found = self.find_styled();
            self.styled.set(Some(found));
            found
        });
        known & bit == 0
    }

    /// Finds the bits of the pseudo-elements some rule can be for. Rules for
    /// what slots show and for parts can be for all of them.
    fn find_styled(&self) -> u16 {
        let bits = |rules: &RuleSet| match rules.slotted.is_empty() && rules.parts.is_empty() {
            true => rules.usual,
            false => u16::MAX,
        };
        let scopes = self.scopes.borrow();
        let own = [&self.browser, &self.quirks].into_iter();
        let all = own.chain(scopes.values()).map(|rules| bits(rules));
        all.fold(CONTROLS.with(|rules| bits(rules)), |all, one| all | one)
    }

    /// Reports whether the rules depend on what the page is shown on.
    pub fn depends_on_device(&self) -> bool {
        self.scopes
            .borrow()
            .values()
            .any(|rules| rules.depends_on_device)
    }

    /// Returns the style of an element.
    pub fn style(&self, node: NodeRef, environment: &dyn Environment) -> Rc<Style> {
        if let Some(style) = self.cache.borrow().get(&node) {
            return style.clone();
        }
        let mut open = vec![node];
        let mut parent_style = None;
        while let Some(parent) = shown_parent(*open.last().expect("there is one"), environment) {
            if let Some(style) = self.cache.borrow().get(&parent) {
                parent_style = Some(style.clone());
                break;
            }
            open.push(parent);
        }
        while let Some(node) = open.pop() {
            let style = self.compute(node, None, parent_style.as_ref(), environment);
            let style = style.expect("elements always have one");
            node.flags.set(node.flags.get() | STYLED);
            self.cache.borrow_mut().insert(node, style.clone());
            parent_style = Some(style);
        }
        parent_style.expect("there was one element")
    }

    /// Returns the style an element has in something that is not its parent.
    pub fn style_in(
        &self,
        node: NodeRef,
        around: &Rc<Style>,
        environment: &dyn Environment,
    ) -> Rc<Style> {
        self.has_lent.set(true);
        self.compute(node, None, Some(around), environment)
            .expect("elements always have one")
    }

    /// Returns the style a pseudo-element of an element would have inside of
    /// something with the style `around`, or nothing if no rule is for it.
    pub fn pseudo_in(
        &self,
        node: NodeRef,
        key: PseudoKey,
        around: &Rc<Style>,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        self.has_lent.set(true);
        self.compute(node, Some(key), Some(around), environment)
    }

    /// Returns the style of a pseudo-element as programs see it, or nothing if no
    /// rule is for it.
    pub fn pseudo_in_full(
        &self,
        node: NodeRef,
        key: PseudoKey,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        self.in_full(node, key, environment, Styles::pseudo, Styles::style)
    }

    /// Returns the style of a pseudo-element without what animations change as
    /// programs see it, or nothing if no rule is for it.
    pub fn calm_pseudo_in_full(
        &self,
        node: NodeRef,
        key: PseudoKey,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        self.in_full(node, key, environment, Styles::calm_pseudo, Styles::calm)
    }

    /// Returns the style of a pseudo-element that `find` finds, and works it out
    /// if that only stands for one without content. `around` finds the style of
    /// the element.
    fn in_full(
        &self,
        node: NodeRef,
        key: PseudoKey,
        environment: &dyn Environment,
        find: impl Fn(&Styles, NodeRef, PseudoKey, &dyn Environment) -> Option<Rc<Style>>,
        around: impl Fn(&Styles, NodeRef, &dyn Environment) -> Rc<Style>,
    ) -> Option<Rc<Style>> {
        let style = find(self, node, key, environment)?;
        if !Rc::ptr_eq(&style, &self.bare) {
            return Some(style);
        }
        let around = around(self, node, environment);
        self.wants_bare.set(true);
        let style = self.compute(node, Some(key), Some(&around), environment);
        self.wants_bare.set(false);
        style
    }

    /// Returns the style of a pseudo-element, or nothing if no rule is for it. If
    /// no rule gives it content, it is that of one that is not shown.
    pub fn pseudo(
        &self,
        node: NodeRef,
        key: PseudoKey,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        let is_plain = self.is_unstyled(key) && !self.is_starting.get();
        if is_plain && !environment.is_moving(node, Some(key)) {
            return None;
        }
        if let Some(style) = self.pseudos.borrow().get(node, key) {
            return style.clone();
        }
        if matches!(key, PseudoKey::Transition(..)) {
            let first = self.style(node, environment);
            return self.nested(node, key, first, &self.pseudos, environment);
        }
        let parent = self.style(node, environment);
        let style = self.compute(node, Some(key), Some(&parent), environment);
        self.pseudos.borrow_mut().insert(node, key, style.clone());
        style
    }

    /// Returns how a highlighted part of an element looks, or nothing if no rule
    /// is for it. What the rules do not say is taken from the element around it.
    pub fn highlight(
        &self,
        node: NodeRef,
        key: PseudoKey,
        environment: &dyn Environment,
    ) -> Option<Overlay> {
        let mut open = vec![node];
        let mut around: Option<Overlay> = None;
        loop {
            let last = *open.last().expect("there is one");
            if let Some(known) = self.overlays.borrow().get(&(last, key)) {
                around = known.clone();
                open.pop();
                break;
            }
            match shown_parent(last, environment) {
                Some(parent) => open.push(parent),
                None => break,
            }
        }
        while let Some(node) = open.pop() {
            around = self.overlay(node, key, around.as_ref(), environment);
            self.overlays
                .borrow_mut()
                .insert((node, key), around.clone());
        }
        around
    }

    /// Works out how a highlighted part of an element looks from how it looks in
    /// the element around it.
    fn overlay(
        &self,
        node: NodeRef,
        key: PseudoKey,
        around: Option<&Overlay>,
        environment: &dyn Environment,
    ) -> Option<Overlay> {
        let mut matches = self.matches(node, Some(key), environment);
        let base = self.style(node, environment);
        let made = self.compute(node, Some(key), Some(&base), environment);
        let mut style = made.unwrap_or_else(|| Rc::new(Style::child_of(&base)));
        matches.sort_by_key(|each| (each.level, each.specificity, each.nearness, each.order));
        let (mut has, mut is_current) = (0, false);
        for each in &matches {
            for declaration in &each.block.get().list {
                let Target::Known(property) = declaration.target else {
                    continue;
                };
                let Some(at) = HIGHLIT.iter().position(|own| *own == property) else {
                    continue;
                };
                let word = declaration.value.word();
                if word.is_some_and(|word| word != Word::INITIAL && word.is_global()) {
                    has &= !(1 << at);
                    continue;
                }
                has |= 1 << at;
                if property == Property::COLOR {
                    is_current = word == Some(Word::CURRENTCOLOR);
                }
            }
        }
        if let Some(around) = around {
            let own = Rc::make_mut(&mut style);
            for (at, property) in HIGHLIT.into_iter().enumerate() {
                if has & 1 << at != 0 || around.has & 1 << at == 0 {
                    continue;
                }
                has |= 1 << at;
                if property == Property::COLOR {
                    is_current = around.is_current;
                    if is_current {
                        continue;
                    }
                }
                own.set(property, around.style.get(property).clone());
            }
        }
        (has != 0 || !matches.is_empty()).then_some(Overlay {
            style,
            has,
            is_current,
        })
    }

    /// Returns what an element and all around it have, hosts of shadow trees
    /// included.
    fn marks(&self, node: NodeRef) -> Marks {
        if let Some(marks) = self.marks.borrow().get(&node) {
            return *marks;
        }
        let parent = node.parent().map(|parent| match parent.as_shadow() {
            Some(shadow) => shadow.host,
            None => parent,
        });
        let around = parent.filter(|parent| parent.as_element().is_some());
        let around = around.map_or(Marks::default(), |parent| self.marks(parent));
        let marks = Marks::of(node).and(around);
        self.marks.borrow_mut().insert(node, marks);
        marks
    }

    /// Returns what is asked about an element whose rules are looked for.
    #[inline]
    fn look(&self, node: NodeRef) -> Looked {
        if let Some(looked) = self.looked.get()
            && looked.node == node
        {
            return looked;
        }
        let looked = Looked::at(node);
        self.looked.set(Some(looked));
        looked
    }

    /// Collects the rules of a set that match an element.
    #[allow(clippy::too_many_arguments)]
    fn collect(
        &self,
        rules: &RuleSet,
        buckets: &Buckets,
        looked: &Looked,
        around: &OnceCell<Marks>,
        matcher: &Matcher,
        base: Level,
        environment: &dyn Environment,
        out: &mut Vec<Match>,
    ) {
        if buckets.is_empty() {
            return;
        }
        let node = looked.node;
        let all = || *around.get_or_init(|| self.marks(node));
        let is_named = !looked.id.is_empty() && buckets.named_ids.contains(&looked.id);
        if let Some(likeness) = looked.likeness.as_ref().filter(|_| !is_named) {
            for candidate in &*buckets.candidates(likeness) {
                let entry = &buckets.entries[candidate.number()];
                if candidate.0 & Candidate::AROUND != 0 && !all().have(entry.wanted.1) {
                    continue;
                }
                let is_sure = candidate.0 & Candidate::SURE != 0;
                self.check(
                    rules,
                    entry,
                    node,
                    None,
                    is_sure,
                    matcher,
                    base,
                    environment,
                    out,
                );
            }
            return;
        }
        buckets.each(node, |entry| {
            if looked.own.have(entry.wanted.0) && all().have(entry.wanted.1) {
                self.check(
                    rules,
                    entry,
                    node,
                    None,
                    false,
                    matcher,
                    base,
                    environment,
                    out,
                );
            }
        });
    }

    /// Reports whether any rule of a set is for an element or a pseudo-element of
    /// it.
    fn is_met(
        &self,
        rules: &RuleSet,
        key: Option<PseudoKey>,
        node: NodeRef,
        environment: &dyn Environment,
    ) -> bool {
        let Some(buckets) = rules.buckets(key) else {
            return false;
        };
        let was_inside = self.is_inside.replace(is_around(node, key));
        let was_tested = self.tested.replace(key);
        let matcher = Matcher::new(environment).noting(&self.ties);
        let base = Level {
            origin: Origin::Browser,
            context: 0,
            is_inline: false,
            layer: 0,
        };
        let mut out = Vec::new();
        self.collect(
            rules,
            buckets,
            &self.look(node),
            &OnceCell::new(),
            &matcher,
            base,
            environment,
            &mut out,
        );
        self.is_inside.set(was_inside);
        self.tested.set(was_tested);
        !out.is_empty()
    }

    /// Adds the declarations of a selector if it matches. `part` is the element
    /// in a shadow tree of the browser that its pseudo-element stands for, and
    /// `is_sure` tells that the element is known to match.
    #[allow(clippy::too_many_arguments)]
    fn check(
        &self,
        rules: &RuleSet,
        entry: &Entry,
        node: NodeRef,
        part: Option<NodeRef>,
        is_sure: bool,
        matcher: &Matcher,
        base: Level,
        environment: &dyn Environment,
        out: &mut Vec<Match>,
    ) {
        if entry.setting.is_starting && !self.is_starting.get() {
            return;
        }
        let selector = entry.selector();
        if let Some(PseudoElement::Transition(_, Some(test))) = &selector.pseudo
            && !self.fits_part(test, node, environment)
        {
            return;
        }
        let mut nearness = 0;
        match &entry.setting.scope {
            None => {
                if !is_sure && !matcher.matches_one(selector, node) {
                    return;
                }
            }
            Some(scope) => {
                match nearest_scope(scope, selector, node, &matcher.wide(), &self.starts) {
                    Some(distance) => nearness = u32::MAX - distance,
                    None => return,
                }
            }
        }
        if !selector.pseudo_states.is_empty()
            && !selector.pseudo_states.iter().all(|state| {
                if let Some(PseudoKey::Transition(own, name)) = self.tested.get() {
                    let parts = environment.parts(node);
                    return parts.is_some_and(|parts| parts.is_only(own, name));
                }
                let of_part = part.is_none().then(|| self.tested.get()).flatten();
                let of_part = of_part.and_then(|key| environment.part_state(node, key, *state));
                if let Some(own) = of_part {
                    return own;
                }
                let is_known = part.is_some() || *state != State::Hover;
                is_known
                    && environment
                        .state(part.unwrap_or(node), *state)
                        .unwrap_or(false)
            })
        {
            return;
        }
        let fits = entry
            .setting
            .containers
            .iter()
            .all(|rule| self.fits_container(rule, node, environment));
        if !fits {
            return;
        }
        out.push(Match {
            level: Level {
                layer: rules.layers[entry.setting.layer].place,
                ..base
            },
            specificity: selector.specificity.0,
            nearness,
            order: entry.order,
            block: entry.block.clone(),
        });
    }

    /// Reports whether the part of a view transition whose rules are collected
    /// is one that a selector asks for.
    fn fits_part(&self, test: &PartTest, node: NodeRef, environment: &dyn Environment) -> bool {
        let Some(PseudoKey::Transition(_, Some(name))) = self.tested.get() else {
            return false;
        };
        if test.name.is_some_and(|wanted| wanted != name) {
            return false;
        }
        test.classes.is_empty()
            || environment.parts(node).is_some_and(|parts| {
                let own = parts.find(name).map(|at| &parts.groups[at].classes);
                own.is_some_and(|own| test.classes.iter().all(|class| own.contains(class)))
            })
    }

    /// Returns the rules with functions that the element of a node can call:
    /// those of its tree and then those of the trees around it.
    fn function_rules(&self, node: NodeRef) -> Vec<Rc<RuleSet>> {
        let scopes = self.scopes.borrow();
        let mut out = Vec::new();
        let mut root = Some(root_of(node));
        while let Some(at) = root {
            out.extend(
                scopes
                    .get(&at)
                    .filter(|rules| !rules.functions.is_empty())
                    .cloned(),
            );
            root = at.as_shadow().map(|shadow| root_of(shadow.host));
        }
        out
    }

    /// Reports whether the nearest container of an element has what a rule
    /// asks for.
    fn fits_container(&self, rule: &Rule, node: NodeRef, environment: &dyn Environment) -> bool {
        let RuleKind::Container(queries) = &rule.kind else {
            return true;
        };
        queries
            .iter()
            .any(|query| self.fits_query(query, node, environment))
    }

    /// Returns what the values of an element are worked out with.
    fn basis_of<'a>(
        &self,
        node: NodeRef,
        style: &Style,
        device: &'a Device,
        environment: &dyn Environment,
    ) -> Basis<'a> {
        let font = environment.fonts(style);
        let (root_size, root_font, root_line) = self.root_letters(node, environment);
        Basis {
            font_size: style.font_size(),
            font,
            line_height: style.line_height().unwrap_or(font.line),
            root_size,
            root_font,
            root_line,
            container: self.container_sizes(node, false, environment),
            device,
            is_dark: style.is_dark(device),
            is_vertical: style.flow().is_vertical,
            zoom: style.zoom,
        }
    }

    /// Returns the size of the font of the root element with the sizes of its
    /// letters and the height of its lines.
    fn root_letters(&self, node: NodeRef, environment: &dyn Environment) -> (f64, FontSizes, f64) {
        let (size, ..) = self.root.get();
        let mut nodes = node.owner().children();
        let root = nodes.find(|node| node.as_element().is_some());
        let style = root.and_then(|root| self.cache.borrow().get(&root).cloned());
        let Some(style) = style else {
            return self.root.get();
        };
        let font = environment.fonts(&style);
        (size, font, style.line_height().unwrap_or(font.line))
    }

    /// Reports whether the nearest container a query is for is as it asks.
    fn fits_query(
        &self,
        query: &ContainerQuery,
        node: NodeRef,
        environment: &dyn Environment,
    ) -> bool {
        let needs = query.needs();
        let Some(found) = self.container(node, query.name, needs, environment) else {
            return false;
        };
        let Some(condition) = &query.condition else {
            return true;
        };
        if !query.is_known() {
            return false;
        }
        let style = self.style(found, environment);
        let device = self.device.get();
        let basis = self.basis_of(found, &style, &device, environment);
        let registries = self.registry.borrow();
        let rules = self.scopes.borrow().get(&root_of(found)).cloned();
        let mut lists: Vec<&Registry> = vec![&registries];
        if let Some(rules) = &rules {
            lists.push(&rules.registry);
        }
        let around = shown_parent(found, environment);
        let around = around.map(|around| self.style(around, environment).custom.clone());
        let functions = rules.as_ref().map(|rules| &rules.functions);
        let functions: Vec<_> = functions.into_iter().collect();
        let values = RefCell::new(Contained {
            style: &style,
            inner: Resolver {
                node: found,
                declared: FastMap::default(),
                open: Vec::new(),
                circles: FastMap::default(),
                done: FastMap::default(),
                parent: around.unwrap_or_default(),
                registry: &lists,
                basis: Some(basis),
                functions: &functions,
                device: &device,
                containers: &|_| false,
                has_attribute: false,
                tainted: Vec::new(),
                ties: &self.ties,
            },
        });
        let size = |feature: &Feature| {
            let own = environment.container_size(found)?;
            fits_size(feature, own, basis.is_vertical, &basis)
        };
        let holds = condition.holds(&|test| match test {
            ContainerTest::Size(feature) => size(feature),
            ContainerTest::Late(text) => {
                let text = substitute(text, &mut *values.borrow_mut())?;
                size(&read_size(&text)?)
            }
            ContainerTest::Style(inner) => {
                inner.holds(&|test| Some(values.borrow_mut().fits(test)))
            }
            ContainerTest::Scroll(inner) => {
                let state = environment.scroll_state(found)?;
                inner.holds(&|test| Some(test.holds(&state, style.flow())))
            }
            ContainerTest::Anchored(inner) => {
                let state = environment.anchored(found)?;
                let fallbacks = style.get(Property::POSITION_TRY_FALLBACKS);
                inner.holds(&|test| Some(test.holds(state, fallbacks, style.flow())))
            }
        });
        holds == Some(true)
    }

    /// Returns the nearest container with a name that can be asked for
    /// something.
    fn container(
        &self,
        node: NodeRef,
        name: Option<Atom>,
        needs: Needs,
        environment: &dyn Environment,
    ) -> Option<NodeRef> {
        let needs_size = needs.width || needs.height || needs.inline || needs.block;
        let is_part = self.is_inside.get() || !needs_size && self.tested.get().is_some();
        let mut at = match is_part {
            true => Some(node),
            false => shown_parent(node, environment),
        };
        while let Some(node) = at {
            let style = self.style(node, environment);
            let is_vertical = style.flow().is_vertical;
            let is_fitting = needs.fit(style.get(Property::CONTAINER_TYPE), is_vertical);
            let is_named = name.is_none_or(|name| {
                let names = style.get(Property::CONTAINER_NAME).items();
                names.iter().any(|own| *own == Value::Name(name))
            });
            if is_fitting && is_named {
                return Some(node);
            }
            at = shown_parent(node, environment);
        }
        None
    }

    /// Returns the declarations that match an element or its pseudo-element.
    /// Those for a highlight with a name are also those for all names.
    fn matches(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        environment: &dyn Environment,
    ) -> Vec<Match> {
        let mut found = self.matches_for(node, key, environment);
        if let Some(PseudoKey::Highlight(Some(_))) = key {
            found.extend(self.matches_for(node, Some(PseudoKey::Highlight(None)), environment));
        }
        let has_others =
            |key: &PseudoKey| key.is_scroll_button() || matches!(key, PseudoKey::ColumnMarker(_));
        if let Some(key) = key.filter(has_others) {
            let flow = self.style(node, environment).flow();
            for other in key.others(flow) {
                found.extend(self.matches_as(node, Some(other), Some(key), environment));
            }
        }
        found
    }

    /// Returns the declarations of the rules that are for an element or for
    /// exactly one pseudo-element of it.
    fn matches_for(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        environment: &dyn Environment,
    ) -> Vec<Match> {
        self.matches_as(node, key, key, environment)
    }

    /// Returns the declarations of the rules that are for an element or for
    /// exactly one pseudo-element of it, whose states are those of `tested`.
    fn matches_as(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        tested: Option<PseudoKey>,
        environment: &dyn Environment,
    ) -> Vec<Match> {
        let was_inside = self.is_inside.replace(is_around(node, tested));
        let was_tested = self.tested.replace(tested);
        let mut out = Vec::with_capacity(if key.is_none() { 16 } else { 0 });
        let matcher = Matcher::new(environment).noting(&self.ties);
        let looked = self.look(node);
        let around = OnceCell::new();
        let level = |origin, context| Level {
            origin,
            context,
            is_inline: false,
            layer: 0,
        };
        let is_quirky = node
            .owner()
            .as_document()
            .is_some_and(|document| document.quirks.get() == Quirks::Yes);
        let browser = level(Origin::Browser, 0);
        for rules in [Some(&self.browser), is_quirky.then_some(&self.quirks)]
            .into_iter()
            .flatten()
        {
            if let Some(found) = rules.buckets(key) {
                self.collect(
                    rules,
                    found,
                    &looked,
                    &around,
                    &matcher,
                    browser,
                    environment,
                    &mut out,
                );
            }
        }
        let own = match key {
            Some(PseudoKey::Transition(part, Some(name))) => {
                own_block(environment.parts(node).as_deref(), part, name)
            }
            None if environment.is_scope(node) => Some(PARTS.with(|blocks| blocks[5].clone())),
            _ => None,
        };
        if let Some(block) = own {
            out.push(Match {
                level: Level {
                    layer: u32::MAX,
                    ..browser
                },
                specificity: u32::MAX,
                nearness: 0,
                order: u32::MAX,
                block,
            });
        }
        let scopes = self.scopes.borrow();
        let root = looked.root;
        let mut depth = 0;
        let mut at = root;
        while let Some(shadow) = at.as_shadow() {
            depth += 1;
            at = root_of(shadow.host);
        }
        let context = |depth: u16| OUTERMOST.saturating_sub(depth);
        let browsers = root
            .as_shadow()
            .filter(|shadow| shadow.options.get().is_browsers);
        if let Some(shadow) = browsers {
            let matcher = matcher.with_host(Some(shadow.host));
            let rules = CONTROLS.with(Rc::clone);
            let own = Level {
                context: browser.context + 1,
                ..browser
            };
            if let Some(found) = rules.buckets(key) {
                self.collect(
                    &rules,
                    found,
                    &looked,
                    &around,
                    &matcher,
                    own,
                    environment,
                    &mut out,
                );
            }
            if key.is_none() {
                let outer = level(Origin::Page, context(depth - 1));
                self.collect_named(node, shadow.host, outer, &scopes, environment, &mut out);
            }
        } else if let Some(rules) = scopes.get(&root) {
            let host = root.as_shadow().map(|shadow| shadow.host);
            let matcher = matcher.with_host(host);
            let base = level(Origin::Page, context(depth));
            if let Some(found) = rules.buckets(key) {
                self.collect(
                    rules,
                    found,
                    &looked,
                    &around,
                    &matcher,
                    base,
                    environment,
                    &mut out,
                );
            }
        }
        if let Some(shadow) = node.shadow()
            && let Some(rules) = scopes.get(&shadow)
        {
            let matcher = matcher.with_host(Some(node));
            let base = level(Origin::Page, context(depth + 1));
            if key.is_none() {
                for entry in &rules.hosts {
                    self.check(
                        rules,
                        entry,
                        node,
                        None,
                        false,
                        &matcher,
                        base,
                        environment,
                        &mut out,
                    );
                }
            } else if let Some(found) = rules.buckets(key) {
                found.each(node, |entry| {
                    if has_host(&entry.selector().parts[0].0) {
                        self.check(
                            rules,
                            entry,
                            node,
                            None,
                            false,
                            &matcher,
                            base,
                            environment,
                            &mut out,
                        );
                    }
                });
            }
        }
        let mut slot = environment.slot(node);
        let mut inner = depth;
        while let Some(found) = slot {
            inner += 1;
            let root = root_of(found);
            if let Some(rules) = scopes.get(&root) {
                let host = root.as_shadow().map(|shadow| shadow.host);
                let matcher = matcher.with_host(host);
                let base = level(Origin::Page, context(inner));
                for entry in &rules.slotted {
                    let selector = entry.selector();
                    let Some(PseudoElement::Slotted(compound, after)) = &selector.pseudo else {
                        continue;
                    };
                    if is_for(after.as_deref(), key)
                        && matcher.with_host(None).matches_compound(compound, node)
                        && matcher.wide().matches_one(selector, found)
                    {
                        out.push(Match {
                            level: Level {
                                layer: rules.layers[entry.setting.layer].place,
                                ..base
                            },
                            specificity: selector.specificity.0,
                            nearness: 0,
                            order: entry.order,
                            block: entry.block.clone(),
                        });
                    }
                }
            }
            slot = environment.slot(found);
        }
        self.collect_parts(node, key, depth, &scopes, &matcher, &mut out, &context);
        self.is_inside.set(was_inside);
        self.tested.set(was_tested);
        out
    }

    /// Collects the rules pages have for an element in a shadow tree of the
    /// browser, which they know as a pseudo-element of the host or as a part of
    /// a cue.
    fn collect_named(
        &self,
        node: NodeRef,
        host: NodeRef,
        base: Level,
        scopes: &FastMap<NodeRef, Rc<RuleSet>>,
        environment: &dyn Environment,
        out: &mut Vec<Match>,
    ) {
        let Some(element) = node.as_element() else {
            return;
        };
        let Some(name) = element
            .attribute(Atom::new("pseudo"))
            .map(|name| name.to_string())
        else {
            return;
        };
        let key = PseudoKey::Other(Atom::new(&name));
        let outer = root_of(host);
        let above = outer.as_shadow().map(|shadow| shadow.host);
        let matcher = Matcher::new(environment)
            .noting(&self.ties)
            .with_host(above)
            .inside();
        let first = out.len();
        let inner = Level {
            context: base.context + 1,
            ..base
        };
        let around = std::iter::successors(Some(node), |node| node.parent());
        let own = around.into_iter().find_map(|node| scopes.get(&node));
        let sources = [
            (own, inner, matcher.nameless()),
            (scopes.get(&outer), base, matcher),
        ];
        let was_inside = self.is_inside.replace(true);
        for (rules, base, matcher) in sources {
            let Some(rules) = rules else {
                continue;
            };
            let mut check = |entry: &Entry| {
                self.check(
                    rules,
                    entry,
                    host,
                    Some(node),
                    false,
                    &matcher,
                    base,
                    environment,
                    out,
                );
            };
            if let Some(found) = rules.buckets(Some(key)) {
                found.each(host, &mut check);
            }
            if name != CUE_PART {
                continue;
            }
            for entry in &rules.cues {
                let Some(PseudoElement::Cue(all)) = &entry.selector().pseudo else {
                    continue;
                };
                let inside = Matcher::new(environment).noting(&self.ties);
                if all.iter().any(|one| inside.matches_compound(one, node)) {
                    check(entry);
                }
            }
        }
        self.is_inside.set(was_inside);
        if name != CUE_PART && name != "cue" {
            return;
        }
        for each in &mut out[first..] {
            let mut own = each.block.get().clone();
            own.list
                .retain(|own| matches!(own.target, Target::Known(property) if fits_cues(property)));
            each.block = Rc::new(own.into());
            self.cues.borrow_mut().push(each.block.clone());
        }
    }

    /// Collects the rules for the parts of shadow trees that an element is, or
    /// for one of its pseudo-elements.
    #[allow(clippy::too_many_arguments)]
    fn collect_parts(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        depth: u16,
        scopes: &FastMap<NodeRef, Rc<RuleSet>>,
        matcher: &Matcher,
        out: &mut Vec<Match>,
        context: &dyn Fn(u16) -> u16,
    ) {
        let Some(element) = node.as_element() else {
            return;
        };
        let Some(own) = element.attribute(dom::name::part) else {
            return;
        };
        let mut names: Vec<Atom> = own.split_ascii_whitespace().map(Atom::new).collect();
        let mut root = root_of(node);
        let mut depth = depth;
        while let Some(shadow) = root.as_shadow() {
            let host = shadow.host;
            let outer = root_of(host);
            let above = outer.as_shadow().map(|shadow| shadow.host);
            let sources = [
                (root, Some(host), depth),
                (outer, above, depth.saturating_sub(1)),
            ];
            root = outer;
            depth = depth.saturating_sub(1);
            for (tree, around, depth) in sources {
                let Some(rules) = scopes.get(&tree) else {
                    continue;
                };
                let matcher = matcher.with_host(around);
                for entry in &rules.parts {
                    let selector = entry.selector();
                    let Some(PseudoElement::Part(part)) = &selector.pseudo else {
                        continue;
                    };
                    if is_for(part.inner.as_ref(), key)
                        && part.names.iter().all(|name| names.contains(name))
                        && matcher.with_host(None).matches_tests(&part.tests, node)
                        && matcher.inside().matches_one(selector, host)
                    {
                        out.push(Match {
                            level: Level {
                                origin: Origin::Page,
                                context: context(depth),
                                is_inline: false,
                                layer: rules.layers[entry.setting.layer].place,
                            },
                            specificity: selector.specificity.0,
                            nearness: 0,
                            order: entry.order,
                            block: entry.block.clone(),
                        });
                    }
                }
            }
            let exported = host.as_element().and_then(|element| {
                element
                    .attribute(Atom::new("exportparts"))
                    .map(|text| text.to_string())
            });
            let Some(exported) = exported else {
                return;
            };
            names = exported
                .split(',')
                .filter_map(|pair| {
                    let (inner, outer) = pair.split_once(':').unwrap_or((pair, pair));
                    let is_own = names.contains(&Atom::new(inner.trim()));
                    is_own.then(|| Atom::new(outer.trim()))
                })
                .collect();
        }
    }

    /// Returns the kept declarations that equal those of an element's
    /// attributes, and whether they stay as long as shared styles do.
    fn keep_hints(&self, block: Rc<LazyBlock>) -> (Rc<LazyBlock>, bool) {
        let mut kept = self.hints.borrow_mut();
        if let Some(same) = kept.iter().find(|own| *own.get() == *block.get()) {
            return (same.clone(), true);
        }
        let has_room = kept.len() < 64;
        if has_room {
            kept.push(block.clone());
        }
        (block, has_room)
    }

    /// Works out the style of an element or pseudo-element.
    fn compute(
        &self,
        node: NodeRef,
        key: Option<PseudoKey>,
        parent: Option<&Rc<Style>>,
        environment: &dyn Environment,
    ) -> Option<Rc<Style>> {
        let mut matches = self.matches(node, key, environment);
        let is_empty = matches.is_empty();
        let mut can_share = parent.is_some() && !matches!(key, Some(PseudoKey::Transition(..)));
        if key.is_none() {
            let inline = Level {
                origin: Origin::Page,
                context: 0,
                is_inline: true,
                layer: 0,
            };
            if let Some(block) = environment.inline(node)
                && !block.get().list.is_empty()
            {
                can_share = false;
                matches.push(Match {
                    level: Level {
                        context: context_of(node),
                        ..inline
                    },
                    specificity: 0,
                    nearness: 0,
                    order: 0,
                    block,
                });
            }
            if let Some(block) = hints::of(node, environment) {
                let (block, is_shared) = self.keep_hints(block);
                can_share &= is_shared;
                matches.push(Match {
                    level: Level {
                        origin: Origin::Hint,
                        context: 0,
                        is_inline: false,
                        layer: 0,
                    },
                    specificity: 0,
                    nearness: 0,
                    order: 0,
                    block,
                });
            }
        }
        let is_moving = !self.is_starting.get() && environment.is_moving(node, key);
        if is_moving || self.is_starting.get() {
            can_share = false;
        } else if key.is_some() && is_empty {
            return None;
        }
        if !is_moving
            && !self.is_starting.get()
            && !self.wants_bare.get()
            && matches!(key, Some(PseudoKey::Before | PseudoKey::After))
            && !has_content(&matches)
        {
            return Some(self.bare.clone());
        }
        if matches.len() > 1 {
            matches.sort_unstable_by_key(|each| {
                (each.level, each.specificity, each.nearness, each.order)
            });
        }
        let share = parent.filter(|_| can_share).map(|parent| {
            let number = Shared::digest(key, parent, &matches);
            (number, parent)
        });
        if let Some((number, parent)) = &share
            && let Some(list) = self.shared.borrow().get(number)
            && let Some(own) = list.iter().find(|own| own.is_of(key, parent, &matches))
        {
            return Some(own.style.clone());
        }
        let is_root = key.is_none() && is_root_element(node);
        let pick =
            |moved: &Moved| self.pick(node, &matches, moved, parent, is_root, key, environment);
        let (style, is_own) = pick(&Moved::default());
        let mut style = Rc::new(style);
        if is_moving {
            let moved = environment.moved(node, key, &style, &|block| {
                let moved = Moved {
                    animations: Some(block.clone()),
                    transitions: None,
                };
                Rc::new(pick(&moved).0)
            });
            if moved.animations.is_some() || moved.transitions.is_some() {
                style = Rc::new(pick(&moved).0);
            }
        }
        let tried = self.tried(node, &style, environment, &pick);
        if !tried.is_empty() {
            Rc::make_mut(&mut style).tried = Some(tried.into());
        }
        if let Some((number, parent)) = share
            && !is_own
        {
            let made = Shared {
                key,
                parent: parent.clone(),
                blocks: matches.iter().map(Shared::part_of).collect(),
                style: style.clone(),
            };
            let mut shared = self.shared.borrow_mut();
            shared.entry(number).or_default().push(made);
        }
        Some(style)
    }

    /// Returns the styles an element would have with each rule of
    /// `@position-try` its style names; `pick` works out a style with more
    /// declarations.
    fn tried(
        &self,
        node: NodeRef,
        style: &Style,
        environment: &dyn Environment,
        pick: &dyn Fn(&Moved) -> (Style, bool),
    ) -> Vec<(Atom, Style)> {
        let value = style.get(Property::POSITION_TRY_FALLBACKS);
        if value.is(Word::NONE) {
            return Vec::new();
        }
        let names = value.items().iter().flat_map(|item| match item {
            Value::List(items) => &items[..],
            item => std::slice::from_ref(item),
        });
        let scopes = self.scopes.borrow();
        let slots = std::iter::successors(environment.slot(node), |slot| environment.slot(*slot));
        let mut roots: Vec<NodeRef> = slots.map(root_of).collect();
        roots.push(root_of(node));
        let rules: Vec<&Rc<Rule>> = roots
            .iter()
            .filter_map(|root| scopes.get(root))
            .flat_map(|own| own.named.iter())
            .collect();
        names
            .filter_map(|item| {
                let Value::Name(name) = item else {
                    return None;
                };
                let block = rules.iter().rev().find_map(|rule| match &rule.kind {
                    RuleKind::PositionTry(own, block) if own == name => Some(block.clone()),
                    _ => None,
                })?;
                let moved = Moved {
                    animations: Some(block),
                    transitions: None,
                };
                Some((*name, pick(&moved).0))
            })
            .collect()
    }

    /// Returns the size of the nearest container on each side, which can be the
    /// element itself for its pseudo-elements.
    fn container_sizes(
        &self,
        node: NodeRef,
        is_inside: bool,
        environment: &dyn Environment,
    ) -> (f64, f64) {
        let device = self.device.get();
        let (mut width, mut height) = (None, None);
        let mut at = match is_inside {
            true => Some(node),
            false => shown_parent(node, environment),
        };
        while let Some(node) = at {
            if width.is_some() && height.is_some() {
                break;
            }
            let style = self.style(node, environment);
            let kind = style.get(Property::CONTAINER_TYPE).items();
            let is_size = kind.iter().any(|item| item.is(Word::SIZE));
            let is_inline = kind.iter().any(|item| item.is(Word::INLINE_SIZE));
            if (is_size || is_inline)
                && let Some((own_width, own_height)) = environment.container_size(node)
            {
                let is_vertical = style.flow().is_vertical;
                if is_size || !is_vertical {
                    width.get_or_insert(own_width);
                }
                if is_size || is_vertical {
                    height.get_or_insert(own_height);
                }
            }
            at = shown_parent(node, environment);
        }
        (
            width.unwrap_or(device.width),
            height.unwrap_or(device.height),
        )
    }

    /// Picks the values that win and works them out. Also reports whether the
    /// result depends on the element itself.
    #[allow(clippy::too_many_arguments)]
    fn pick(
        &self,
        node: NodeRef,
        matches: &[Match],
        moved: &Moved,
        parent: Option<&Rc<Style>>,
        is_root: bool,
        key: Option<PseudoKey>,
        environment: &dyn Environment,
    ) -> (Style, bool) {
        let initial = Style::initial();
        let parent = parent.unwrap_or(&initial);
        let device = self.device.get();
        let mut style = Style::child_of(parent);
        let mut picked = self.spare_picked();
        let mut custom: FastMap<Atom, Pick> = FastMap::default();
        let flow = {
            let mut has_flow = false;
            for each in matches {
                has_flow |= each.block.get().list.iter().any(|declaration| {
                    matches!(
                        declaration.target,
                        Target::Known(
                            Property::DIRECTION
                                | Property::WRITING_MODE
                                | Property::TEXT_ORIENTATION
                        )
                    )
                });
            }
            has_flow
        };
        let mut is_own = false;
        if flow {
            let mut first = self.spare_picked();
            let mut none = FastMap::default();
            pick_values(
                matches,
                &Moved::default(),
                Default::default(),
                &mut first,
                &mut none,
                true,
            );
            let early = [
                Property::DIRECTION,
                Property::WRITING_MODE,
                Property::TEXT_ORIENTATION,
            ];
            for property in early {
                if let Some(value) = first.take(property) {
                    let value = match value.word() {
                        Some(Word::INITIAL) => property.initial(),
                        Some(word) if word.is_global() => parent.get(property).clone(),
                        Some(_) => value,
                        None => continue,
                    };
                    style.set(property, value);
                }
            }
            self.keep_picked(first);
        }
        pick_values(
            matches,
            moved,
            style.flow(),
            &mut picked,
            &mut custom,
            false,
        );
        picked.keep_applying(key);
        let zoom = picked.take(Property::ZOOM).map(|value| match value.word() {
            Some(Word::INHERIT) => parent.get(Property::ZOOM).clone(),
            _ => value,
        });
        let own_zoom = zoom
            .as_ref()
            .and_then(Value::share)
            .filter(|share| *share > 0.0)
            .unwrap_or(1.0);
        let is_shape = |node: NodeRef| {
            let element = node.as_element();
            element.is_some_and(|element| element.namespace == Namespace::Svg)
        };
        let own_zoom =
            if parent.zoom != 1.0 && is_shape(node) && node.parent().is_some_and(is_shape) {
                own_zoom / parent.zoom
            } else {
                own_zoom
            };
        if own_zoom != 1.0 {
            style.set(Property::ZOOM, Value::Number(own_zoom));
            style.zoom *= own_zoom;
            for number in 0..BOUNDS[3] {
                let property = Property(number as u16);
                style.set(property, magnified(parent.get(property), own_zoom));
            }
        }

        let root = self.root.get();
        let mut basis = Basis {
            font_size: parent.font_size() * own_zoom,
            font: FontSizes::guess(parent.font_size() * own_zoom),
            line_height: 0.0,
            root_size: if is_root { 16.0 } else { root.0 },
            root_font: root.1,
            root_line: root.2,
            container: (device.width, device.height),
            device: &device,
            is_dark: false,
            is_vertical: style.flow().is_vertical,
            zoom: style.zoom,
        };
        let moving = moved.animations.iter().chain(&moved.transitions);
        let blocks = matches.iter().map(|each| &each.block).chain(moving);
        let units = blocks.fold(0, |all, block| all | block.units());
        let has_letters = units & units::FONT != 0;
        if units & units::CONTAINER != 0 {
            basis.container = self.container_sizes(node, is_around(node, key), environment);
            is_own = true;
        }
        if has_letters && !is_root {
            (basis.root_size, basis.root_font, basis.root_line) =
                self.root_letters(node, environment);
        }
        if !is_root && style.zoom != self.root_zoom.get() {
            let by = style.zoom / self.root_zoom.get();
            basis.root_size *= by;
            basis.root_font = basis.root_font.times(by);
            basis.root_line *= by;
        }
        let letters = |style: &Style| match has_letters {
            true => environment.fonts(style),
            false => FontSizes::guess(style.font_size()),
        };
        let registries = self.registry.borrow();
        let own_rules = self.scopes.borrow().get(&root_of(node)).cloned();
        let mut lists: Vec<&Registry> = vec![&registries];
        if let Some(rules) = &own_rules {
            lists.push(&rules.registry);
        }
        let outer_rules = self.function_rules(node);
        let functions: Vec<_> = outer_rules.iter().map(|rules| &rules.functions).collect();
        let asked = Cell::new(false);
        let containers = |queries: &[ContainerQuery]| {
            asked.set(true);
            queries
                .iter()
                .any(|query| self.fits_query(query, node, environment))
        };
        let mut resolver = Resolver {
            node,
            declared: custom
                .into_iter()
                .filter_map(|(name, pick)| Some((name, pick.value?)))
                .collect(),
            open: Vec::new(),
            circles: FastMap::default(),
            done: FastMap::default(),
            parent: parent.custom.clone(),
            registry: &lists,
            basis: None,
            functions: &functions,
            device: &device,
            containers: &containers,
            has_attribute: false,
            tainted: Vec::new(),
            ties: &self.ties,
        };
        is_own |= resolver.declared.values().any(|value| match value {
            Value::Raw(raw) => raw.is_of_element(),
            _ => false,
        });
        let mut last: Option<(Rc<Raw>, Property, Option<Found>)> = None;
        let mut declared: Vec<(Property, Value)> = Vec::with_capacity(picked.touched.len());
        let needs_custom = !resolver.declared.is_empty();
        let font_size_first = picked.take(Property::FONT_SIZE);
        let family = picked.take(Property::FONT_FAMILY);
        let scheme = picked.take(Property::COLOR_SCHEME);
        let flow = style.flow();
        let mut settle =
            |property: Property, value: Value, resolver: &mut Resolver| -> Option<Value> {
                let made = match &value {
                    Value::Raw(raw) => {
                        is_own |= raw.is_of_element();
                        resolver.has_attribute = false;
                        let text = fill(raw, resolver)?;
                        let made = raw.read(property, &text)?.last()?.1.clone();
                        if resolver.has_attribute && loads_address(&made, &raw.text) {
                            return None;
                        }
                        made
                    }
                    Value::Part(shorthand, raw) => {
                        is_own |= raw.is_of_element();
                        let is_same = last.as_ref().is_some_and(|(known, from, _)| {
                            Rc::ptr_eq(known, raw) && from == shorthand
                        });
                        if !is_same {
                            resolver.has_attribute = false;
                            let text = fill(raw, resolver);
                            let mut found = text.and_then(|text| raw.read(*shorthand, &text));
                            if resolver.has_attribute
                                && found
                                    .iter()
                                    .flat_map(|found| found.iter())
                                    .any(|(_, value)| loads_address(value, &raw.text))
                            {
                                found = None;
                            }
                            last = Some((raw.clone(), *shorthand, found));
                        }
                        let (_, _, found) = last.as_ref()?;
                        let mut found = found.as_ref()?.iter().rev();
                        let found = found.find(|(own, _)| own.physical(flow) == property)?;
                        found.1.clone()
                    }
                    _ => value,
                };
                Some(made)
            };
        let zoom = style.zoom;
        let unset = |property: Property| {
            if property.is_inherited() {
                parent.get(property).clone()
            } else {
                initial.get(property).clone()
            }
        };
        let global = |property: Property, word: Word| match word {
            Word::INITIAL | Word::UNSET | Word::REVERT | Word::REVERT_LAYER
                if LINES.iter().any(|(_, width)| *width == property) =>
            {
                Value::px(3.0 * zoom)
            }
            Word::INHERIT => {
                self.ties.taken.borrow_mut().insert(property);
                magnified(parent.get(property), own_zoom)
            }
            Word::INITIAL => initial.get(property).clone(),
            _ => unset(property),
        };
        for (property, value) in [
            (Property::FONT_FAMILY, family),
            (Property::COLOR_SCHEME, scheme),
        ] {
            let Some(value) = value else { continue };
            let made = settle(property, value, &mut resolver);
            style.set(
                property,
                match made.as_ref().map(Value::word) {
                    None => unset(property),
                    Some(Some(word)) if word.is_global() => global(property, word),
                    _ => made.expect("it is there"),
                },
            );
        }
        let is_mono =
            |style: &Style| *style.get(Property::FONT_FAMILY) == Value::Word(Word::MONOSPACE);
        let was_mono = is_mono(parent);
        let now_mono = is_mono(&style);
        if let Some(value) = font_size_first {
            let made = settle(Property::FONT_SIZE, value, &mut resolver);
            if let Some(is_fixed) = made.as_ref().and_then(is_fixed_size) {
                style.has_fixed_size = is_fixed;
            }
            let around = parent.font_size() * own_zoom;
            let size = match made.as_ref().map(|value| (value, value.word())) {
                None => around,
                Some((_, Some(Word::INITIAL))) => 16.0 * zoom,
                Some((_, Some(word))) if word.is_global() => around,
                Some((value, _)) => {
                    basis.font = letters(parent).times(own_zoom);
                    basis.line_height = parent.line_height().unwrap_or(basis.font.line) * own_zoom;
                    compute_font_size(value, around, now_mono, &basis)
                }
            };
            style.set(Property::FONT_SIZE, Value::px(size));
        } else if was_mono != now_mono || own_zoom != 1.0 {
            let factor = match (was_mono, now_mono) {
                _ if style.has_fixed_size => 1.0,
                (false, true) => 13.0 / 16.0,
                (true, false) => 16.0 / 13.0,
                _ => 1.0,
            };
            let size = parent.font_size() * factor * own_zoom;
            style.set(Property::FONT_SIZE, Value::px(size));
        }
        basis.font_size = style.font_size();
        if is_root {
            basis.root_size = basis.font_size;
        }
        basis.is_dark = style.is_dark(&device)
            || (is_root && !style.has_color_scheme() && has_page_scheme(&device));
        let needs_fonts = matches.iter().any(|_| true);
        if needs_fonts {
            for property in [
                Property::FONT_WEIGHT,
                Property::FONT_STYLE,
                Property::FONT_WIDTH,
                Property::FONT_SIZE_ADJUST,
            ] {
                let Some(value) = picked.take(property) else {
                    continue;
                };
                let made = settle(property, value, &mut resolver);
                let made = match made {
                    None => unset(property),
                    Some(Value::Word(word)) if word.is_global() => global(property, word),
                    Some(Value::Word(Word::BOLDER)) => bolder(parent.number(property)),
                    Some(Value::Word(Word::LIGHTER)) => lighter(parent.number(property)),
                    Some(value) => compute(property, &value, &basis),
                };
                style.set(property, made);
            }
        }
        basis.font = letters(&style);
        let aspect = style.get(Property::FONT_SIZE_ADJUST);
        if has_letters && *aspect != Value::Word(Word::NONE) {
            basis.font = adjusted(basis.font, aspect, style.font_size());
        }
        if is_root {
            basis.root_font = basis.font;
        }
        if let Some(value) = picked.take(Property::LINE_HEIGHT) {
            let parent_line = parent.line_height().unwrap_or(basis.font.line);
            basis.line_height = parent_line * own_zoom;
            let made = settle(Property::LINE_HEIGHT, value, &mut resolver);
            let made = match made {
                None => unset(Property::LINE_HEIGHT),
                Some(Value::Word(word)) if word.is_global() => global(Property::LINE_HEIGHT, word),
                Some(value) => compute(Property::LINE_HEIGHT, &value, &basis),
            };
            style.set(Property::LINE_HEIGHT, made);
        }
        basis.line_height = style.line_height().unwrap_or(basis.font.line);
        if is_root {
            basis.root_line = basis.line_height;
            self.root
                .set((basis.root_size, basis.root_font, basis.root_line));
            self.root_zoom.set(style.zoom);
        }

        if needs_custom {
            resolver.done.clear();
            resolver.circles.clear();
            resolver.basis = Some(basis);
        }
        if let Some(value) = picked.take(Property::ACCENT_COLOR) {
            let made = settle(Property::ACCENT_COLOR, value, &mut resolver);
            let made = match made {
                None => unset(Property::ACCENT_COLOR),
                Some(Value::Word(word)) if word.is_global() => global(Property::ACCENT_COLOR, word),
                Some(value) => {
                    let above = parent.get(Property::ACCENT_COLOR);
                    let outer = crate::color::set_accent(accent_of(above, parent.color()));
                    let made = compute(Property::ACCENT_COLOR, &value, &basis);
                    crate::color::set_accent(outer);
                    made
                }
            };
            style.set(Property::ACCENT_COLOR, made);
        }
        let accent = style.get(Property::ACCENT_COLOR).clone();
        let outer_accent = crate::color::set_accent(accent_of(&accent, parent.color()));
        if needs_custom {
            let names: Vec<Atom> = resolver.declared.keys().copied().collect();
            for name in names {
                resolver.custom(name);
            }
        }
        let resets = lists
            .iter()
            .flat_map(|registry| registry.iter())
            .filter(|(_, known)| !known.is_inherited || known.initial.is_some());
        let mut own_custom = std::mem::take(&mut resolver.done);
        for (name, known) in resets {
            let is_missing = !own_custom.contains_key(name);
            if is_missing && (!known.is_inherited || parent.custom.get(*name).is_none()) {
                own_custom.insert(*name, known.initial.clone());
            }
        }
        if !own_custom.is_empty() {
            resolver.done = own_custom.clone();
            style.custom = Rc::new(Custom {
                parent: Some(parent.custom.clone()),
                own: own_custom,
            });
        }
        if let Some(value) = picked.take(Property::COLOR) {
            let made = settle(Property::COLOR, value, &mut resolver);
            let made = match made {
                None => unset(Property::COLOR),
                Some(Value::Word(Word::CURRENTCOLOR)) => parent.get(Property::COLOR).clone(),
                Some(Value::Word(word)) if word.is_global() => global(Property::COLOR, word),
                Some(value) if crate::color::is_current(&value) => {
                    let around = crate::color::Surroundings {
                        basis: Some(&basis),
                        current: parent.color(),
                        is_dark: basis.is_dark,
                    };
                    match crate::color::resolve(&value, &around) {
                        Some(exact) => crate::style::shown_color(&value, exact),
                        None => unset(Property::COLOR),
                    }
                }
                Some(value) => compute(Property::COLOR, &value, &basis),
            };
            style.set(Property::COLOR, made);
        } else if is_root && basis.is_dark {
            style.set(Property::COLOR, Value::Rgba(crate::color::Rgba::WHITE));
        }
        crate::color::set_accent(accent_of(&accent, style.color()));
        for (line, width) in LINES {
            if picked.values[line.0 as usize].is_some() {
                style.set(width, Value::px(3.0 * zoom));
            }
        }
        for number in picked.touched.iter().copied() {
            if let Some(value) = picked.values[number as usize]
                .take()
                .and_then(|pick| pick.value)
            {
                declared.push((Property(number), value));
            }
        }
        for (property, value) in declared {
            let made = match settle(property, value, &mut resolver) {
                None => unset(property),
                Some(Value::Word(word)) if word.is_global() => global(property, word),
                Some(value) => compute(property, &value, &basis),
            };
            style.set(property, made);
        }
        crate::color::set_accent(outer_accent);
        adjust(&mut style, parent, is_root, node, key);
        style.is_dressed = key.is_none()
            && style.word(Property::APPEARANCE) != Word::NONE
            && matches.iter().any(dresses);
        self.keep_picked(picked);
        (style, is_own || asked.get())
    }

    /// Returns places for values without any.
    fn spare_picked(&self) -> Picked {
        let spare = self.spare.borrow_mut().pop();
        spare.unwrap_or_else(Picked::new)
    }

    /// Keeps the places for values to be used again.
    fn keep_picked(&self, mut picked: Picked) {
        for number in &picked.touched {
            picked.values[*number as usize] = None;
        }
        picked.touched.clear();
        self.spare.borrow_mut().push(picked);
    }
}

/// Returns the color `accent-color` asks for, if it does not leave it to the
/// system. `current` is the color of the text.
fn accent_of(value: &Value, current: crate::color::Exact) -> Option<crate::color::Rgba> {
    let around = crate::color::Surroundings {
        basis: None,
        current,
        is_dark: false,
    };
    crate::color::resolve(value, &around).map(|color| color.to_rgba())
}

/// Reports whether a container with a size is what a feature asks for.
fn fits_size(
    feature: &Feature,
    (width, height): (f64, f64),
    is_vertical: bool,
    basis: &Basis,
) -> Option<bool> {
    let own = match base_name(&feature.name) {
        "width" => width,
        "height" => height,
        "inline-size" if is_vertical => height,
        "inline-size" => width,
        "block-size" if is_vertical => width,
        "block-size" => height,
        "aspect-ratio" => width / height,
        "orientation" => {
            let word = match width > height {
                true => "landscape",
                false => "portrait",
            };
            return Some(compare_word(feature, word));
        }
        _ => return None,
    };
    let number = |value: &Value| match value {
        Value::Size(..) | Value::Calc(_) => {
            let made = compute(Property::CONTENT, value, basis);
            made.resolve(0.0).or_else(|| made.number())
        }
        other => number_of(other, basis.device),
    };
    compare(feature, own, &number)
}

/// Returns the weight that is bolder than another one.
fn bolder(weight: f64) -> Value {
    Value::Number(match weight {
        weight if weight < 350.0 => 400.0,
        weight if weight < 550.0 => 700.0,
        weight if weight < 900.0 => 900.0,
        weight => weight,
    })
}

/// Returns the weight that is lighter than another one.
fn lighter(weight: f64) -> Value {
    Value::Number(match weight {
        weight if weight < 100.0 => weight,
        weight if weight < 550.0 => 100.0,
        weight if weight < 750.0 => 400.0,
        _ => 700.0,
    })
}

/// Whether scopes start at elements, by the address of the scope.
type Starts = RefCell<FastMap<(*const Scope, NodeRef), bool>>;

/// Returns how near the root of the scope of a selector is, if the element
/// matches in one.
fn nearest_scope(
    scope: &Rc<Scope>,
    selector: &Selector,
    node: NodeRef,
    matcher: &Matcher,
    starts: &Starts,
) -> Option<u32> {
    let climb = match scope.implicit {
        Some(implicit) => matcher.with_scope(implicit),
        None => *matcher,
    };
    let mut distance = 0;
    let mut at = Some(node);
    while let Some(root) = at {
        let is_start = match &scope.start {
            Some(start) => is_scope_root(scope, start, root, matcher, &climb, starts),
            None => match scope.implicit {
                Some(implicit) => root == implicit,
                None => is_root_element(root),
            },
        };
        if is_start {
            let own = matcher.with_scope(root);
            let ends = |node: NodeRef| {
                scope.end.as_ref().is_some_and(|end| {
                    end.0
                        .iter()
                        .any(|end| own.matches_one(end, node) && starts_in(end, node, root))
                })
            };
            let mut inside = Some(node);
            let mut is_beyond = false;
            while let Some(node) = inside {
                if ends(node) {
                    is_beyond = true;
                    break;
                }
                if node == root {
                    break;
                }
                inside = climb.parent(node);
            }
            if !is_beyond && own.matches_one(selector, node) && starts_in(selector, node, root) {
                return Some(distance);
            }
        }
        distance += 1;
        at = climb.parent(root);
    }
    None
}

/// Reports whether an element below the root of a scope, or the root itself,
/// is where the selector can match: the root only if the selector speaks of it.
fn starts_in(selector: &Selector, node: NodeRef, root: NodeRef) -> bool {
    node != root
        || selector
            .parts
            .iter()
            .any(|(compound, _)| compound.0.iter().any(names_scope))
}

/// Reports whether a scope can start at an element. `climb` knows the way up, and
/// `starts` what was found before.
fn is_scope_root(
    scope: &Scope,
    start: &SelectorList,
    root: NodeRef,
    matcher: &Matcher,
    climb: &Matcher,
    starts: &Starts,
) -> bool {
    let place = (std::ptr::from_ref(scope), root);
    let known = starts.borrow().get(&place).copied();
    known.unwrap_or_else(|| {
        let found = finds_scope_root(scope, start, root, matcher, climb, starts);
        starts.borrow_mut().insert(place, found);
        found
    })
}

/// Finds out whether a scope can start at an element.
fn finds_scope_root(
    scope: &Scope,
    start: &SelectorList,
    root: NodeRef,
    matcher: &Matcher,
    climb: &Matcher,
    starts: &Starts,
) -> bool {
    let Some(around) = &scope.around else {
        return matcher.matches(start, root);
    };
    let mut at = Some(root);
    while let Some(outer) = at {
        let is_outer = match (&around.start, around.implicit) {
            (Some(start), _) => is_scope_root(around, start, outer, matcher, climb, starts),
            (None, Some(implicit)) => outer == implicit,
            (None, None) => is_root_element(outer),
        };
        if is_outer && matcher.with_scope(outer).matches(start, root) {
            return true;
        }
        at = climb.parent(outer);
    }
    false
}

/// The values that won so far, by property.
struct Picked {
    /// The values.
    values: Vec<Option<Pick>>,
    /// The properties with a value, in no order.
    touched: Vec<u16>,
}

impl Picked {
    /// Starts without values.
    fn new() -> Picked {
        Picked {
            values: vec![None; LONGHANDS],
            touched: Vec::with_capacity(64),
        }
    }

    /// Takes the value of a property.
    fn take(&mut self, property: Property) -> Option<Value> {
        self.values[property.0 as usize]
            .take()
            .and_then(|pick| pick.value)
    }

    /// Forgets the values of properties that do not apply to a pseudo-element.
    fn keep_applying(&mut self, key: Option<PseudoKey>) {
        let Some(key @ (PseudoKey::Marker | PseudoKey::FirstLetter | PseudoKey::FirstLine)) = key
        else {
            return;
        };
        for &number in &self.touched {
            if !applies_to(Property(number), key) {
                self.values[number as usize] = None;
            }
        }
    }
}

/// Reports whether declarations of a property apply to `::marker`,
/// `::first-letter` or `::first-line`, which `key` names.
fn applies_to(property: Property, key: PseudoKey) -> bool {
    let name = property.name();
    let starts = |all: &[&str]| all.iter().any(|start| name.starts_with(start));
    if key == PseudoKey::Marker {
        return starts(&[
            "-webkit-text",
            "animation",
            "color",
            "content",
            "counter-",
            "cursor",
            "direction",
            "font",
            "hyphen",
            "letter-spacing",
            "line-break",
            "line-height",
            "overflow-wrap",
            "quotes",
            "ruby-",
            "tab-size",
            "text-align",
            "text-indent",
            "text-autospace",
            "text-combine-upright",
            "text-decoration",
            "text-emphasis",
            "text-rendering",
            "text-shadow",
            "text-spacing",
            "text-transform",
            "text-underline",
            "text-wrap",
            "transition",
            "unicode-bidi",
            "white-space",
            "word-",
        ]);
    }
    let is_never = matches!(
        name,
        "position" | "transform" | "translate" | "rotate" | "scale" | "word-break" | "display"
    ) || starts(&["transition"]);
    let is_of_line = key == PseudoKey::FirstLine
        && (matches!(name, "float") || starts(&["border", "margin", "padding"]));
    !is_never && !is_of_line
}

/// Picks values from the strongest declaration to the weakest.
fn pick_values(
    matches: &[Match],
    moved: &Moved,
    flow: crate::Flow,
    picked: &mut Picked,
    custom: &mut FastMap<Atom, Pick>,
    is_flow_only: bool,
) {
    let mut offer =
        |target: Target, value: &Value, level: Level, is_important: bool, number: usize| {
            let pick = match target {
                Target::Known(property) => {
                    let is_flow = matches!(
                        property,
                        Property::DIRECTION | Property::WRITING_MODE | Property::TEXT_ORIENTATION
                    );
                    if is_flow_only && !is_flow {
                        return;
                    }
                    let property = property.physical(flow);
                    let is_of_page = level.origin == Origin::Page && number != usize::MAX;
                    if property == Property::OVERLAY && is_of_page {
                        return;
                    }
                    let place = &mut picked.values[property.0 as usize];
                    if place.is_none() {
                        picked.touched.push(property.0);
                    }
                    place.get_or_insert_default()
                }
                Target::Custom(name) => {
                    if is_flow_only {
                        return;
                    }
                    custom.entry(name).or_default()
                }
            };
            if pick.value.is_some() || pick.not == Some(number) {
                return;
            }
            if let Some(limit) = pick.limit
                && (is_important || level >= limit)
            {
                return;
            }
            match value.word() {
                Some(Word::REVERT) => {
                    let origin = if level.origin == Origin::Browser {
                        Origin::Browser
                    } else {
                        Origin::Hint
                    };
                    pick.limit = Some(Level {
                        origin,
                        context: 0,
                        is_inline: false,
                        layer: 0,
                    });
                }
                Some(Word::REVERT_LAYER) => pick.limit = Some(level),
                Some(Word::REVERT_RULE) => pick.not = Some(number),
                _ => pick.value = Some(value.clone()),
            }
        };
    let strongest = Level {
        origin: Origin::Page,
        context: u16::MAX,
        is_inline: true,
        layer: u32::MAX,
    };
    if let Some(block) = &moved.transitions {
        for each in block.get().list.iter().rev() {
            offer(each.target, &each.value, strongest, false, usize::MAX);
        }
    }
    let has_important = |each: &Match| {
        each.block
            .get()
            .list
            .iter()
            .any(|declaration| declaration.is_important)
    };
    if matches.iter().any(has_important) {
        let mut order: Vec<usize> = (0..matches.len())
            .filter(|at| has_important(&matches[*at]))
            .collect();
        order.sort_by_key(|at| {
            let each = &matches[*at];
            let level = each.level;
            let layer = if level.is_inline { 0 } else { level.layer };
            (
                level.origin,
                !level.is_inline,
                level.context,
                layer,
                std::cmp::Reverse(*at),
            )
        });
        for at in order {
            let each = &matches[at];
            for declaration in each.block.get().list.iter().rev() {
                if declaration.is_important {
                    offer(declaration.target, &declaration.value, each.level, true, at);
                }
            }
        }
    }
    if let Some(block) = &moved.animations {
        for each in block.get().list.iter().rev() {
            offer(each.target, &each.value, strongest, false, usize::MAX - 1);
        }
    }
    for (at, each) in matches.iter().enumerate().rev() {
        for declaration in each.block.get().list.iter().rev() {
            if !declaration.is_important {
                offer(
                    declaration.target,
                    &declaration.value,
                    each.level,
                    false,
                    at,
                );
            }
        }
    }
    for number in &picked.touched {
        if *number != Property::FONT_SIZE.0
            && let Some(pick) = &mut picked.values[*number as usize]
            && pick.value.is_none()
        {
            pick.value = Some(Word::UNSET.into());
        }
    }
    for pick in custom.values_mut() {
        pick.value.get_or_insert(Word::UNSET.into());
    }
}

/// Reports whether declarations of a page give a control a background or border.
fn dresses(each: &Match) -> bool {
    let is_dress = |property: Property| {
        let name = property.name();
        let is_other = matches!(
            name,
            "background-repeat"
                | "background-blend-mode"
                | "border-collapse"
                | "border-spacing"
                | "border-shape"
        );
        !is_other && (name.starts_with("background-") || name.starts_with("border-"))
    };
    each.level.origin == Origin::Page
        && each.block.get().list.iter().any(|declaration| {
            !declaration.value.is(Word::REVERT)
                && matches!(declaration.target, Target::Known(property) if is_dress(property))
        })
}

/// The kinds of lines with their widths.
const LINES: [(Property, Property); 5] = [
    (Property::BORDER_TOP_STYLE, Property::BORDER_TOP_WIDTH),
    (Property::BORDER_RIGHT_STYLE, Property::BORDER_RIGHT_WIDTH),
    (Property::BORDER_BOTTOM_STYLE, Property::BORDER_BOTTOM_WIDTH),
    (Property::BORDER_LEFT_STYLE, Property::BORDER_LEFT_WIDTH),
    (Property::OUTLINE_STYLE, Property::OUTLINE_WIDTH),
];

/// Returns what `display` becomes for boxes that must be blocks.
pub fn as_block(display: &Value) -> Value {
    let word = match display.word() {
        Some(
            Word::INLINE
            | Word::INLINE_BLOCK
            | Word::TABLE_ROW_GROUP
            | Word::TABLE_HEADER_GROUP
            | Word::TABLE_FOOTER_GROUP
            | Word::TABLE_ROW
            | Word::TABLE_CELL
            | Word::TABLE_COLUMN_GROUP
            | Word::TABLE_COLUMN
            | Word::TABLE_CAPTION
            | Word::RUBY_BASE
            | Word::RUBY_TEXT
            | Word::RUBY_BASE_CONTAINER
            | Word::RUBY_TEXT_CONTAINER
            | Word::RUN_IN,
        ) => Word::BLOCK,
        Some(Word::INLINE_TABLE) => Word::TABLE,
        Some(Word::INLINE_FLEX) => Word::FLEX,
        Some(Word::INLINE_GRID) => Word::GRID,
        Some(Word::INLINE_GRID_LANES) => Word::GRID_LANES,
        Some(Word::WEBKIT_INLINE_BOX) => Word::WEBKIT_BOX,
        Some(Word::RUBY) => return Value::list(vec![Word::BLOCK.into(), Word::RUBY.into()]),
        Some(Word::MATH) => return Value::list(vec![Word::BLOCK.into(), Word::MATH.into()]),
        Some(_) => return display.clone(),
        None => {
            let items = display.items().iter();
            return Value::list(
                items
                    .filter(|item| !item.is(Word::INLINE))
                    .cloned()
                    .collect(),
            );
        }
    };
    word.into()
}

/// Returns what `display` becomes for a `-webkit-box` whose lines are
/// clamped, which holds them as a block does.
fn clamped_display(style: &Style) -> Option<Word> {
    let flow = match style.word(Property::DISPLAY) {
        Word::WEBKIT_BOX => Word::FLOW_ROOT,
        Word::WEBKIT_INLINE_BOX => Word::INLINE_BLOCK,
        _ => return None,
    };
    let is_down = style.word(Property::WEBKIT_BOX_ORIENT) == Word::VERTICAL;
    let is_clamped = style.get(Property::MAX_LINES).number().is_some();
    (is_down && is_clamped).then_some(flow)
}

/// Gives a `-webkit-box` the values of a flex container that its own
/// properties stand for, which are all it goes by.
fn lay_legacy_box(style: &mut Style) {
    let is_down = style.word(Property::WEBKIT_BOX_ORIENT) == Word::VERTICAL;
    let is_reversed = style.word(Property::WEBKIT_BOX_DIRECTION) == Word::REVERSE;
    let direction = match (is_down, is_reversed) {
        (false, false) => Word::ROW,
        (false, true) => Word::ROW_REVERSE,
        (true, false) => Word::COLUMN,
        (true, true) => Word::COLUMN_REVERSE,
    };
    let pack = match style.word(Property::WEBKIT_BOX_PACK) {
        Word::JUSTIFY => Word::SPACE_BETWEEN,
        other => other,
    };
    let align = style.word(Property::WEBKIT_BOX_ALIGN);
    style.set(Property::FLEX_DIRECTION, direction.into());
    style.set(Property::JUSTIFY_CONTENT, pack.into());
    style.set(Property::ALIGN_ITEMS, align.into());
}

/// Reports whether an element is around its pseudo-element, so that it can be its
/// container.
fn is_around(node: NodeRef, key: Option<PseudoKey>) -> bool {
    let is_root = || {
        let parent = node.parent();
        parent.is_some_and(|parent| parent.kind() == Kind::Document)
    };
    key.is_some_and(|key| !key.is_beside() || is_root())
}

/// Returns the side that lines are at in an element with an alignment of its
/// parent.
pub fn side_of(parent: &Style, align: Word) -> Word {
    let is_reversed = parent.word(Property::DIRECTION) == Word::RTL;
    match (align, is_reversed) {
        (Word::START, false) | (Word::END, true) => Word::LEFT,
        (Word::START, true) | (Word::END, false) => Word::RIGHT,
        (other, _) => other,
    }
}

/// Changes values that depend on others of the same element.
fn adjust(style: &mut Style, parent: &Style, is_root: bool, node: NodeRef, key: Option<PseudoKey>) {
    let initial = Style::initial();
    for (line, width) in LINES {
        if style.shares_group(&initial, line) {
            continue;
        }
        let is_none = matches!(style.word(line), Word::NONE | Word::HIDDEN);
        if is_none {
            style.set(width, Value::ZERO);
        }
    }
    let is_in_front = match key {
        None => style.word(Property::OVERLAY) == Word::AUTO,
        other => other == Some(PseudoKey::Backdrop),
    };
    if is_in_front {
        if !matches!(style.word(Property::POSITION), Word::ABSOLUTE | Word::FIXED) {
            style.set(Property::POSITION, Word::ABSOLUTE.into());
        }
        if style.get(Property::DISPLAY).is(Word::CONTENTS) {
            style.set(Property::DISPLAY, Word::BLOCK.into());
        }
    }
    let display = style.get(Property::DISPLAY).clone();
    style.original_display = display.word().unwrap_or(Word::BLOCK);
    let position = style.word(Property::POSITION);
    let is_out = matches!(position, Word::ABSOLUTE | Word::FIXED);
    if is_out && !style.get(Property::FLOAT).is(Word::NONE) {
        style.set(Property::FLOAT, Word::NONE.into());
    }
    if let Some(flow) = clamped_display(style) {
        style.set(Property::DISPLAY, flow.into());
    }
    if matches!(
        style.word(Property::DISPLAY),
        Word::WEBKIT_BOX | Word::WEBKIT_INLINE_BOX
    ) {
        lay_legacy_box(style);
    }
    let is_floating = !style.get(Property::FLOAT).is(Word::NONE);
    let is_item = {
        let around = parent.get(Property::DISPLAY).word();
        let is_item = matches!(
            around,
            Some(
                Word::FLEX
                    | Word::INLINE_FLEX
                    | Word::GRID
                    | Word::INLINE_GRID
                    | Word::GRID_LANES
                    | Word::INLINE_GRID_LANES
            )
        );
        is_item
            && !is_root
            && !matches!(
                key,
                Some(PseudoKey::Marker | PseudoKey::FirstLetter | PseudoKey::FirstLine)
            )
            && !key.is_some_and(|key| key.is_beside() || key.is_scroll_marker())
    };
    let _ = node;
    let is_shown = !matches!(display.word(), Some(Word::NONE | Word::CONTENTS));
    if is_root && display.is(Word::CONTENTS) {
        style.set(Property::DISPLAY, Word::BLOCK.into());
    } else if is_shown && (is_out || is_floating || is_root || is_item) {
        style.set(Property::DISPLAY, as_block(&display));
    }
    if !style.shares_group(&initial, Property::OVERFLOW_X) {
        let (across, down) = (
            style.word(Property::OVERFLOW_X),
            style.word(Property::OVERFLOW_Y),
        );
        let scrolls = |word: Word| !matches!(word, Word::VISIBLE | Word::CLIP);
        let close = |word: Word| {
            if word == Word::VISIBLE {
                Word::AUTO
            } else {
                word
            }
        };
        if scrolls(across) || scrolls(down) {
            style.set(Property::OVERFLOW_X, close(across).into());
            style.set(Property::OVERFLOW_Y, close(down).into());
        }
    }
    if style.word(Property::CONTENT_VISIBILITY) == Word::AUTO {
        for property in [
            Property::CONTAIN_INTRINSIC_WIDTH,
            Property::CONTAIN_INTRINSIC_HEIGHT,
        ] {
            let items = style.get(property).items();
            if !items.iter().any(|item| item.is(Word::AUTO)) {
                let mut made = vec![Value::Word(Word::AUTO)];
                made.extend(items.iter().cloned());
                style.set(property, Value::List(Rc::new(made)));
            }
        }
    }
    if style.get(Property::TEXT_ALIGN).is(Word::MATCH_PARENT) {
        let own = match parent.word(Property::TEXT_ALIGN) {
            _ if is_root => Word::START,
            own => side_of(parent, own),
        };
        style.set(Property::TEXT_ALIGN, own.into());
    }
    if style.get(Property::JUSTIFY_ITEMS).is(Word::LEGACY) {
        let around = parent.get(Property::JUSTIFY_ITEMS);
        let is_legacy =
            around.items().len() > 1 && around.items().iter().any(|item| item.is(Word::LEGACY));
        let made = if is_legacy {
            around.clone()
        } else {
            Word::NORMAL.into()
        };
        style.set(Property::JUSTIFY_ITEMS, made);
    }
}

/// Returns the combinator before the last compound of a selector.
pub fn last_combinator(selector: &Selector) -> Option<Combinator> {
    (selector.parts.len() > 1).then(|| selector.parts[0].1)
}
