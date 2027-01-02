//! Which elements a change of one element can matter for, as far as that
//! follows from the selectors of style sheets.

use crate::matching::runs_right_to_left;
use crate::property::Property;
use crate::selector::{Combinator, Compound, PseudoElement, Selector, SelectorList, Simple, State};
use dom::{Atom, FastMap, FastSet, NodeRef, STYLED};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Elements seen from one of them, as bits.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Reach(u8);

impl Reach {
    /// No element.
    pub const NONE: Reach = Reach(0);
    /// The element itself.
    pub const OWN: Reach = Reach(1);
    /// Those inside of it, also in its shadow tree and in slots.
    pub const INNER: Reach = Reach(2);
    /// Its later siblings.
    pub const LATER: Reach = Reach(4);
    /// Those inside of its later siblings.
    pub const LATER_INNER: Reach = Reach(8);
    /// All of the page.
    pub const WHOLE: Reach = Reach(16);
    /// Those inside of the host of its shadow tree, also in slots.
    pub const HOSTED: Reach = Reach(32);
    /// All children of the node it is in, and those inside of them.
    pub const AROUND: Reach = Reach(64);

    /// Returns the elements of both.
    #[must_use]
    pub const fn and(self, other: Reach) -> Reach {
        Reach(self.0 | other.0)
    }

    /// Reports whether any of the elements of another one are in it.
    #[inline]
    pub const fn has(self, other: Reach) -> bool {
        self.0 & other.0 != 0
    }

    /// Returns the elements seen from one that a combinator leads to, if these
    /// are those seen from the one after the combinator.
    #[must_use]
    pub fn before(self, combinator: Combinator) -> Reach {
        if self.has(Reach::WHOLE) {
            return Reach::WHOLE;
        }
        if self.has(Reach::HOSTED) {
            return Reach::HOSTED;
        }
        match combinator {
            Combinator::Descendant | Combinator::Child => Reach::INNER,
            Combinator::Next | Combinator::Later => {
                if self.has(Reach::AROUND) {
                    return Reach::AROUND;
                }
                let inner = self.has(Reach::INNER.and(Reach::LATER_INNER));
                let own = self.has(Reach::OWN.and(Reach::LATER));
                let inner = if inner {
                    Reach::LATER_INNER
                } else {
                    Reach::NONE
                };
                let own = if own { Reach::LATER } else { Reach::NONE };
                inner.and(own)
            }
        }
    }
}

/// What a name in a selector is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sort {
    /// The name of an element.
    Element,
    /// An id.
    Id,
    /// A class.
    Class,
    /// The name of an attribute.
    Attribute,
}

/// What selectors say about the elements that changes matter for.
#[derive(Default, Debug)]
pub struct Echoes {
    /// For which elements a name of an element matters.
    names: FastMap<(Sort, Atom), Reach>,
    /// For which elements a state of an element matters.
    pub states: Reach,
    /// For which elements matters whether an element is defined.
    pub defined: Reach,
    /// The names inside of `:has()`.
    sought: FastSet<(Sort, Atom)>,
    /// Whether what is inside of `:has()` can depend on any change.
    pub seeks_all: bool,
    /// Whether what is inside of `:has()` depends on states.
    pub seeks_states: bool,
    /// Whether what is inside of `:has()` depends on which siblings are next to
    /// each other.
    pub seeks_beside: bool,
    /// Whether what is inside of `:has()` asks about elements around the one it
    /// starts from, so that it can depend on changes anywhere.
    pub seeks_far: bool,
    /// Whether rules ask for the values of containers.
    pub asks_values: bool,
    /// Whether they ask for those of its own properties or others than sizes.
    pub asks_custom: bool,
    /// Whether rules ask whether values of controls are valid, or which one of
    /// them is the usual one.
    pub asks_validity: bool,
}

/// Reports whether a compound has a test that only elements with some name can
/// pass.
fn is_named(compound: &Compound) -> bool {
    compound.0.iter().any(|simple| match simple {
        Simple::Name(..) | Simple::Id(_) | Simple::Class(_) | Simple::Attribute(_) => true,
        Simple::Is(list) | Simple::Where(list) | Simple::Parent(list) => {
            list.0.iter().all(|one| is_named(&one.parts[0].0))
        }
        _ => false,
    })
}

impl Echoes {
    /// Returns for which elements a name of an element matters.
    pub fn of(&self, sort: Sort, name: Atom) -> Reach {
        let get = |name: Atom| self.names.get(&(sort, name)).copied().unwrap_or_default();
        get(name).and(get(name.to_lowercase()))
    }

    /// Reports whether `:has()` looks for a name.
    pub fn seeks(&self, sort: Sort, name: Atom) -> bool {
        self.seeks_all
            || !self.sought.is_empty()
                && (self.sought.contains(&(sort, name))
                    || self.sought.contains(&(sort, name.to_lowercase())))
    }

    /// Adds a name that matters for some elements.
    fn add_name(&mut self, sort: Sort, name: Atom, reach: Reach) {
        for name in [name, name.to_lowercase()] {
            let known = self.names.entry((sort, name)).or_default();
            *known = known.and(reach);
        }
    }

    /// Adds a selector of a rule.
    pub fn add(&mut self, selector: &Selector) {
        let inside = Reach::OWN.and(Reach::INNER);
        let reach = match &selector.pseudo {
            None
            | Some(
                PseudoElement::Before
                | PseudoElement::After
                | PseudoElement::Marker
                | PseudoElement::FirstLine
                | PseudoElement::FirstLetter
                | PseudoElement::Backdrop,
            ) => Reach::OWN,
            Some(PseudoElement::Slotted(compound, _)) => {
                self.add_compound(compound, Reach::OWN);
                Reach::HOSTED
            }
            Some(PseudoElement::Part(part)) => {
                for test in &part.tests {
                    self.add_simple(test, Reach::OWN);
                }
                inside
            }
            Some(PseudoElement::Cue(compounds)) => {
                for compound in compounds {
                    self.add_compound(compound, Reach::WHOLE);
                }
                Reach::WHOLE
            }
            Some(_) => inside,
        };
        if !selector.pseudo_states.is_empty() {
            self.states = self.states.and(inside);
        }
        self.add_from(selector, reach);
    }

    /// Adds the lists that say where a scope starts and ends.
    pub fn add_everywhere(&mut self, list: &SelectorList) {
        for selector in &list.0 {
            self.add_from(selector, Reach::WHOLE);
        }
    }

    /// Adds a selector of a rule in a scope, which can start anywhere.
    pub fn add_within(&mut self, selector: &Selector) {
        self.add_from(selector, Reach::OWN.and(Reach::INNER));
    }

    /// Adds the compounds of a selector whose last one is for an element that
    /// matters for some.
    fn add_from(&mut self, selector: &Selector, mut reach: Reach) {
        for (compound, combinator) in &selector.parts {
            self.add_compound(compound, reach);
            reach = reach.before(*combinator);
        }
    }

    /// Adds the tests of a compound.
    fn add_compound(&mut self, compound: &Compound, reach: Reach) {
        for simple in &compound.0 {
            self.add_simple(simple, reach);
        }
    }

    /// Adds a test.
    fn add_simple(&mut self, simple: &Simple, reach: Reach) {
        match simple {
            Simple::Id(name) => self.add_name(Sort::Id, *name, reach),
            Simple::Class(name) => self.add_name(Sort::Class, *name, reach),
            Simple::Attribute(test) => self.add_name(Sort::Attribute, test.name.exact, reach),
            Simple::State(State::Defined) => {
                self.states = self.states.and(reach);
                self.defined = self.defined.and(reach);
            }
            Simple::State(_) | Simple::Custom(_) | Simple::TransitionType(_) => {
                self.asks_validity |= matches!(
                    simple,
                    Simple::State(
                        State::Valid
                            | State::Invalid
                            | State::UserValid
                            | State::UserInvalid
                            | State::Default
                            | State::Indeterminate
                    )
                );
                self.states = self.states.and(reach);
            }
            Simple::Is(list) | Simple::Where(list) | Simple::Not(list) | Simple::Parent(list) => {
                for selector in &list.0 {
                    self.add_from(selector, reach);
                }
            }
            Simple::Host(Some(list)) => {
                let reach = match reach.has(Reach::HOSTED) {
                    true => Reach::OWN.and(Reach::INNER),
                    false => reach,
                };
                for selector in &list.0 {
                    self.add_from(selector, reach);
                }
            }
            Simple::HostContext(list) => {
                for selector in &list.0 {
                    self.add_from(selector, Reach::OWN.and(Reach::INNER));
                }
            }
            Simple::Nth(nth) => {
                let is_far = reach.has(Reach::WHOLE.and(Reach::HOSTED));
                let reach = if is_far { Reach::WHOLE } else { Reach::AROUND };
                for selector in nth.of.iter().flat_map(|list| &list.0) {
                    self.add_from(selector, reach);
                }
            }
            Simple::Has(list) => {
                for selector in &list.0 {
                    self.seek(selector);
                }
            }
            _ => {}
        }
    }

    /// Adds a selector inside of `:has()`.
    fn seek(&mut self, selector: &Selector) {
        for (compound, combinator) in &selector.parts {
            self.seeks_beside |= *combinator == Combinator::Next;
            let is_anchor = compound.0.iter().any(|own| matches!(own, Simple::Anchor));
            self.seeks_all |= !is_anchor && !is_named(compound);
            for simple in &compound.0 {
                self.seek_simple(simple);
            }
        }
    }

    /// Adds a test inside of `:has()`.
    fn seek_simple(&mut self, simple: &Simple) {
        let mut add = |sort: Sort, name: Atom| {
            self.sought.insert((sort, name));
            self.sought.insert((sort, name.to_lowercase()));
        };
        match simple {
            Simple::Name(_, name) => add(Sort::Element, name.exact),
            Simple::Id(name) => add(Sort::Id, *name),
            Simple::Class(name) => add(Sort::Class, *name),
            Simple::Attribute(test) => add(Sort::Attribute, test.name.exact),
            Simple::Any(_) | Simple::Anchor | Simple::Root => {}
            Simple::State(State::HasSlotted) => self.seeks_all = true,
            Simple::State(_) | Simple::Custom(_) => self.seeks_states = true,
            Simple::Is(list) | Simple::Where(list) | Simple::Not(list) | Simple::Parent(list) => {
                for selector in &list.0 {
                    self.seeks_far |= selector.parts.len() > 1;
                    self.seeks_beside |= selector.parts.len() > 1;
                    for (compound, _) in &selector.parts {
                        compound.0.iter().for_each(|one| self.seek_simple(one));
                    }
                }
            }
            Simple::Host(_) | Simple::HostContext(_) => {
                self.seeks_all = true;
                self.seeks_far = true;
            }
            _ => self.seeks_all = true,
        }
    }
}

/// How an element was asked about its place among others.
#[derive(Clone, Copy, Default, Debug)]
pub struct Asked {
    /// For which elements, seen from a child, matters what is before it.
    pub before: Reach,
    /// The same for what is after it.
    pub after: Reach,
    /// For which elements matters whether this one is empty.
    pub empty: Reach,
}

/// What `:has()` was asked for from an element.
#[derive(Debug)]
pub struct Sought {
    /// What it looks for.
    pub list: Rc<SelectorList>,
    /// What `:scope` stands for.
    pub scope: Option<NodeRef>,
    /// The host of the shadow tree the selectors come from.
    pub host: Option<NodeRef>,
    /// The elements the answer matters for.
    pub reach: Reach,
    /// The answer.
    pub is_found: bool,
}

impl Sought {
    /// Reports whether the same is asked.
    fn is_like(&self, other: &Sought) -> bool {
        Rc::ptr_eq(&self.list, &other.list) && self.scope == other.scope && self.host == other.host
    }
}

/// What matters about the tree for the styles that were worked out.
#[derive(Default, Debug)]
pub struct Ties {
    /// Which elements were asked what.
    asked: RefCell<FastMap<NodeRef, Asked>>,
    /// The elements from which `:has()` was looked at.
    anchors: RefCell<FastMap<NodeRef, Vec<Sought>>>,
    /// The elements whose direction follows from their text and was asked for,
    /// with whether that is from right to left.
    directed: RefCell<FastMap<NodeRef, bool>>,
    /// Whether it was asked what slots show.
    pub has_slotted: Cell<bool>,
    /// The attributes whose values went into styles.
    pub attributes: RefCell<FastSet<Atom>>,
    /// The properties elements took from their parents because they asked for
    /// that.
    pub taken: RefCell<FastSet<Property>>,
}

impl Ties {
    /// Notes what an element was asked.
    pub fn ask(&self, node: NodeRef, note: impl FnOnce(&mut Asked)) {
        note(self.asked.borrow_mut().entry(node).or_default());
    }

    /// Notes that the siblings of an element before or after it matter for some
    /// elements seen from it.
    pub fn ask_around(&self, node: NodeRef, is_after: bool, reach: Reach) {
        let Some(parent) = node.parent() else {
            return;
        };
        self.ask(parent, |asked| {
            let side = match is_after {
                true => &mut asked.after,
                false => &mut asked.before,
            };
            *side = side.and(reach);
        });
    }

    /// Notes that the text of an element was asked for its direction, and whether
    /// that is from right to left.
    pub fn ask_direction(&self, node: NodeRef, is_reversed: bool) {
        node.flags.set(node.flags.get() | STYLED);
        self.directed.borrow_mut().insert(node, is_reversed);
    }

    /// Reports whether an element has another direction now because of what
    /// changed in a node.
    pub fn is_turned(&self, node: NodeRef) -> bool {
        let directed = self.directed.borrow();
        !directed.is_empty()
            && std::iter::successors(Some(node), |node| node.parent()).any(|node| {
                let known = directed.get(&node);
                known.is_some_and(|known| *known != runs_right_to_left(node))
            })
    }

    /// Notes that `:has()` was looked at from an element.
    pub fn ask_has(&self, node: NodeRef, mut sought: Sought) {
        node.flags.set(node.flags.get() | STYLED);
        let mut anchors = self.anchors.borrow_mut();
        let all = anchors.entry(node).or_default();
        if let Some(at) = all.iter().position(|own| own.is_like(&sought)) {
            sought.reach = sought.reach.and(all.swap_remove(at).reach);
        }
        all.push(sought);
    }

    /// Returns what an element was asked.
    pub fn of(&self, node: NodeRef) -> Asked {
        self.asked.borrow().get(&node).copied().unwrap_or_default()
    }

    /// Returns the elements from which `:has()` was looked at.
    pub fn anchors(&self) -> Vec<NodeRef> {
        self.anchors.borrow().keys().copied().collect()
    }

    /// Looks at what `:has()` was asked for from an element again. Returns for
    /// which elements that has another answer now.
    pub fn seek_again(&self, node: NodeRef, answer: impl Fn(&Sought) -> bool) -> Reach {
        let mut reach = Reach::NONE;
        let Some(mut all) = self.anchors.borrow_mut().remove(&node) else {
            return reach;
        };
        for own in &mut all {
            let now = answer(own);
            if std::mem::replace(&mut own.is_found, now) != now {
                reach = reach.and(own.reach);
            }
        }
        self.anchors.borrow_mut().insert(node, all);
        reach
    }

    /// Forgets an element.
    pub fn forget(&self, node: NodeRef) {
        self.asked.borrow_mut().remove(&node);
        self.anchors.borrow_mut().remove(&node);
        self.directed.borrow_mut().remove(&node);
    }

    /// Forgets elements that are gone, and what was asked in scopes that are.
    pub fn forget_dead(&self, is_alive: &impl Fn(&NodeRef) -> bool) {
        self.asked.borrow_mut().retain(|node, _| is_alive(node));
        self.directed.borrow_mut().retain(|node, _| is_alive(node));
        self.anchors.borrow_mut().retain(|node, all| {
            all.retain(|own| own.scope.iter().chain(&own.host).all(is_alive));
            is_alive(node)
        });
    }

    /// Forgets all.
    pub fn clear(&self) {
        self.asked.borrow_mut().clear();
        self.anchors.borrow_mut().clear();
        self.directed.borrow_mut().clear();
        self.has_slotted.set(false);
        self.attributes.borrow_mut().clear();
        self.taken.borrow_mut().clear();
    }
}
