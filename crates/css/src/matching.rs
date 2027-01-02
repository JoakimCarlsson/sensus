//! Testing elements against selectors.

use crate::block::{Block, LazyBlock};
use crate::cascade::PseudoKey;
use crate::container::{Anchored, ScrollState};
use crate::parse::Context;
use crate::reach::{Reach, Sought, Ties};
use crate::selector::{
    AttributeTest, CaseRule, Combinator, Comparison, Compound, NamespaceRule, Nth, Selector,
    SelectorList, Simple, State,
};
use crate::stage::Parts;
use crate::style::{FontSizes, Style};
use crate::token::preprocess;
use dom::{Atom, Element, Kind, Mode, Namespace, NodeRef, Quirks, Tree, name};
use std::rc::Rc;

/// Declarations of animations.
#[derive(Clone, Default)]
pub struct Moved {
    /// Those that go before the ones of rules without `!important`.
    pub animations: Option<Rc<LazyBlock>>,
    /// Those that go before all others.
    pub transitions: Option<Rc<LazyBlock>>,
}

/// Knows what the tree alone does not say about elements.
pub trait Environment {
    /// Reports whether an element is in a state, or nothing to have it worked
    /// out from the attributes.
    fn state(&self, _node: NodeRef, _state: State) -> Option<bool> {
        None
    }

    /// Reports whether a pseudo-element is in a state, or nothing if that is what
    /// is true of its element.
    fn part_state(&self, _node: NodeRef, _key: PseudoKey, _state: State) -> Option<bool> {
        None
    }

    /// Reports whether a custom element set a state of its own.
    fn has_custom_state(&self, _node: NodeRef, _name: Atom) -> bool {
        false
    }

    /// Returns the value of a control whose direction follows from what is
    /// written in it, or nothing if its direction does not.
    fn directed_value(&self, node: NodeRef) -> Option<String> {
        if node.is_html(name::textarea) {
            return Some(node.text_content());
        }
        Some(node.as_element()?.attribute(name::value)?.to_string())
    }

    /// Reports whether an element has a view transition with one of the types.
    fn has_transition_type(&self, _node: NodeRef, _types: &[Atom]) -> bool {
        false
    }

    /// Reports whether an element that is not the root has a view transition
    /// of its own.
    fn is_scope(&self, _node: NodeRef) -> bool {
        false
    }

    /// Returns the view transition of an element while it is shown.
    fn parts(&self, _node: NodeRef) -> Option<Rc<Parts>> {
        None
    }

    /// Returns the whole address of a text in an attribute.
    fn address(&self, _node: NodeRef, text: &str) -> String {
        text.trim().to_owned()
    }

    /// Returns the `width` and `height` attributes of the `source` element an
    /// image shows a picture of, if that has one of them.
    fn source_sides(&self, _node: NodeRef) -> Option<[Option<String>; 2]> {
        None
    }

    /// Returns the slot that shows a node.
    fn slot(&self, _node: NodeRef) -> Option<NodeRef> {
        None
    }

    /// Returns the sizes of the letters of the font of a style.
    fn fonts(&self, style: &Style) -> FontSizes {
        FontSizes::guess(style.font_size())
    }

    /// Returns the declarations of the element itself.
    fn inline(&self, node: NodeRef) -> Option<Rc<LazyBlock>> {
        let element = node.as_element()?;
        let text = element.attribute(name::style)?;
        let block = Block::parse(&preprocess(&text), Context::default());
        Some(Rc::new(block.into()))
    }

    /// Returns the size of the content of an element that is a container.
    fn container_size(&self, _node: NodeRef) -> Option<(f64, f64)> {
        None
    }

    /// Returns how an element that is a container is scrolled.
    fn scroll_state(&self, _node: NodeRef) -> Option<ScrollState> {
        None
    }

    /// Returns which fallback of anchor positioning an element that is a
    /// container has.
    fn anchored(&self, _node: NodeRef) -> Option<Anchored> {
        None
    }

    /// Reports whether something animates an element or pseudo-element.
    fn is_moving(&self, _node: NodeRef, _pseudo: Option<PseudoKey>) -> bool {
        false
    }

    /// Reports whether no animation is for an element or a pseudo-element of it,
    /// also if this knows of no animations otherwise.
    fn is_still(&self, _node: NodeRef, _pseudo: Option<PseudoKey>) -> bool {
        false
    }

    /// Returns what animations set now. They are given the style without them
    /// and a function that works out the style with some declarations.
    fn moved(
        &self,
        _node: NodeRef,
        _pseudo: Option<PseudoKey>,
        _base: &Rc<Style>,
        _work: &dyn Fn(&Rc<LazyBlock>) -> Rc<Style>,
    ) -> Moved {
        Moved::default()
    }
}

/// An environment that knows nothing more than the tree.
pub struct Plain;

impl Environment for Plain {}

/// What selectors are tested with.
#[derive(Clone, Copy)]
pub struct Matcher<'e> {
    /// Knows the states of elements.
    environment: &'e dyn Environment,
    /// What `:scope` stands for; the root element if nothing.
    scope: Option<NodeRef>,
    /// What `:has()` is tested for.
    anchor: Option<NodeRef>,
    /// The host of the shadow tree the selectors come from.
    host: Option<NodeRef>,
    /// Whether elements are taken for one that is alone and has no name,
    /// namespace or attributes, as in the style sheets of cues.
    is_nameless: bool,
    /// Where what matters about the tree is noted.
    ties: Option<&'e Ties>,
    /// The elements the answer matters for, seen from the one being tested.
    reach: Reach,
}

/// Reports whether a simple selector speaks of the root of the scope, itself
/// or inside of `:is()`, `:where()` and `:not()`.
pub(crate) fn names_scope(simple: &Simple) -> bool {
    match simple {
        Simple::Scope | Simple::Nesting | Simple::Implied | Simple::Parent(_) => true,
        Simple::Is(list) | Simple::Where(list) | Simple::Not(list) => list.0.iter().any(|own| {
            own.parts
                .iter()
                .any(|(compound, _)| compound.0.iter().any(names_scope))
        }),
        _ => false,
    }
}

/// Reports whether a simple selector tests for the host of a shadow tree,
/// itself or inside of `:is()`, `:where()` and `:not()`.
pub(crate) fn names_host(simple: &Simple) -> bool {
    match simple {
        Simple::Host(_) | Simple::HostContext(_) => true,
        Simple::Is(list) | Simple::Where(list) | Simple::Not(list) | Simple::Parent(list) => {
            list.0.iter().any(|own| {
                own.parts
                    .first()
                    .is_some_and(|(compound, _)| compound.0.iter().any(names_host))
            })
        }
        _ => false,
    }
}

/// How many slots that show each other are followed before what the last one
/// shows is taken to be something.
const MOST_NESTED_SLOTS: usize = 32;

/// Returns the host of the shadow tree a node is in.
fn host_of(node: NodeRef) -> Option<NodeRef> {
    node.ancestors()
        .find_map(|around| around.as_shadow().map(|shadow| shadow.host))
}

/// Returns a node and its ancestors, the nearest first.
fn inclusive_ancestors(node: NodeRef) -> impl Iterator<Item = NodeRef> {
    std::iter::once(node).chain(node.ancestors())
}

/// Returns the next element after a node.
fn next_element(node: NodeRef) -> Option<NodeRef> {
    std::iter::successors(node.next(), |node| node.next()).find(|node| node.kind() == Kind::Element)
}

/// Returns the element before a node.
fn previous_element(node: NodeRef) -> Option<NodeRef> {
    std::iter::successors(node.previous(), |node| node.previous())
        .find(|node| node.kind() == Kind::Element)
}

/// Reports whether an element is an HTML element in an HTML document.
fn is_plain_html(node: NodeRef, element: &Element) -> bool {
    element.namespace == Namespace::Html
        && node
            .owner()
            .as_document()
            .is_some_and(|document| document.mode.get() == Mode::Html)
}

/// Returns the level of an HTML heading element, from 1 to 6.
fn heading_level(node: NodeRef) -> Option<i32> {
    let element = node.as_element()?;
    if element.namespace != Namespace::Html {
        return None;
    }
    let level = match element.local.as_str() {
        "h1" => 1,
        "h2" => 2,
        "h3" => 3,
        "h4" => 4,
        "h5" => 5,
        "h6" => 6,
        _ => return None,
    };
    Some((level + heading_offset(node)).min(9))
}

/// Returns what `headingoffset` on an element and around it adds to the level
/// of a heading, up to an element with `headingreset`.
fn heading_offset(node: NodeRef) -> i32 {
    let (offset, reset) = (Atom::new("headingoffset"), Atom::new("headingreset"));
    let mut sum = 0_i32;
    for node in inclusive_ancestors(node) {
        let Some(element) = node.as_element() else {
            continue;
        };
        let own = element
            .attribute(offset)
            .and_then(|value| value.trim().parse::<u32>().ok());
        sum = sum.saturating_add(own.unwrap_or(0).min(8) as i32);
        if element.attribute(reset).is_some() {
            break;
        }
    }
    sum
}

/// What came of a try to match the parts of a selector.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    /// All match.
    Fits,
    /// They do not, and an earlier sibling or an ancestor farther away may.
    TrySibling,
    /// They do not, and only an ancestor farther away may.
    TryAncestor,
    /// They do not, whichever ancestor is tried.
    Never,
}

/// Reports whether the document of a node is in quirks mode.
pub(crate) fn in_quirks(node: NodeRef) -> bool {
    node.owner()
        .as_document()
        .is_some_and(|document| document.quirks.get() == Quirks::Yes)
}

impl<'e> Matcher<'e> {
    /// Creates a matcher.
    pub fn new(environment: &'e dyn Environment) -> Self {
        Matcher {
            environment,
            scope: None,
            anchor: None,
            host: None,
            is_nameless: false,
            ties: None,
            reach: Reach::OWN,
        }
    }

    /// Notes what matters about the tree from now on.
    #[must_use]
    pub(crate) fn noting(self, ties: &'e Ties) -> Self {
        Matcher {
            ties: Some(ties),
            ..self
        }
    }

    /// Notes what is found as something that matters for the whole page.
    #[must_use]
    pub(crate) fn wide(self) -> Self {
        Matcher {
            reach: Reach::WHOLE,
            ..self
        }
    }

    /// Notes what is found as something that matters for the element and all
    /// inside of it.
    #[must_use]
    pub(crate) fn inside(self) -> Self {
        Matcher {
            reach: Reach::OWN.and(Reach::INNER),
            ..self
        }
    }

    /// Notes that the siblings on one side of an element matter.
    #[inline]
    fn note_around(&self, node: NodeRef, is_after: bool) {
        if let Some(ties) = self.ties {
            ties.ask_around(node, is_after, self.reach);
        }
    }

    /// Takes elements for one that is alone and has no name, namespace or
    /// attributes.
    #[must_use]
    pub fn nameless(self) -> Self {
        Matcher {
            is_nameless: true,
            ..self
        }
    }

    /// Sets what `:scope` stands for.
    #[must_use]
    pub fn with_scope(self, scope: NodeRef) -> Self {
        Matcher {
            scope: Some(scope),
            ..self
        }
    }

    /// Sets the host of the shadow tree the selectors come from.
    #[must_use]
    pub fn with_host(self, host: Option<NodeRef>) -> Self {
        Matcher { host, ..self }
    }

    /// Reports whether an element matches any selector of a list. Selectors
    /// for pseudo-elements match no element.
    pub fn matches(&self, list: &SelectorList, node: NodeRef) -> bool {
        list.0
            .iter()
            .any(|selector| selector.pseudo.is_none() && self.matches_one(selector, node))
    }

    /// Reports whether an element matches a selector, apart from its
    /// pseudo-element.
    pub fn matches_one(&self, selector: &Selector, node: NodeRef) -> bool {
        self.try_from(&selector.parts, node) == Outcome::Fits
    }

    /// Tests whether an element matches the first of the parts, and others match
    /// the rest. A way that failed is not tried again from farther away if that
    /// cannot help, as each way would then be tried as often as there are
    /// elements for all parts before it.
    fn try_from(&self, parts: &[(Compound, Combinator)], node: NodeRef) -> Outcome {
        let Some(((compound, combinator), rest)) = parts.split_first() else {
            return Outcome::Fits;
        };
        if !self.matches_compound(compound, node) {
            return Outcome::TrySibling;
        }
        if rest.is_empty() {
            return Outcome::Fits;
        }
        if self.is_nameless {
            return Outcome::Never;
        }
        let inner = Matcher {
            reach: match self.ties {
                Some(_) => self.reach.before(*combinator),
                None => self.reach,
            },
            ..*self
        };
        let is_beside = matches!(combinator, Combinator::Next | Combinator::Later);
        if is_beside {
            self.note_around(node, false);
        }
        let mut at = node;
        loop {
            let next = match is_beside {
                true => previous_element(at),
                false => self.parent(at),
            };
            let Some(next) = next else {
                return match is_beside {
                    true => Outcome::TryAncestor,
                    false => Outcome::Never,
                };
            };
            let outcome = inner.try_from(rest, next);
            match (outcome, combinator) {
                (Outcome::Fits | Outcome::Never, _) | (_, Combinator::Next) => return outcome,
                (_, Combinator::Child) => return Outcome::TryAncestor,
                (Outcome::TryAncestor, Combinator::Later) => return outcome,
                _ => at = next,
            }
        }
    }

    /// Returns the parent element, or the host above a shadow tree the
    /// selectors come from.
    pub(crate) fn parent(&self, node: NodeRef) -> Option<NodeRef> {
        if Some(node) == self.host {
            return None;
        }
        let parent = node.parent()?;
        let is_top = self.scope == Some(parent) || self.anchor == Some(parent);
        match parent.kind() {
            Kind::Element => Some(parent),
            Kind::Shadow => self
                .host
                .filter(|host| {
                    parent
                        .as_shadow()
                        .is_some_and(|shadow| shadow.host == *host)
                })
                .or(is_top.then_some(parent)),
            _ => is_top.then_some(parent),
        }
    }

    /// Reports whether an element passes all tests of a compound.
    pub fn matches_compound(&self, compound: &Compound, node: NodeRef) -> bool {
        let Some(element) = node.as_element() else {
            return compound.0.iter().all(|simple| match simple {
                Simple::Scope | Simple::Nesting | Simple::Implied => self.scope == Some(node),
                Simple::Anchor => self.anchor == Some(node),
                _ => false,
            });
        };
        if self.is_nameless {
            return compound
                .0
                .iter()
                .all(|simple| self.fits_nameless(simple, node));
        }
        if self.host == Some(node) {
            let is_root = self.scope == Some(node) && compound.0.iter().any(names_scope);
            if !is_root && !compound.0.iter().any(names_host) {
                return false;
            }
        }
        compound
            .0
            .iter()
            .all(|simple| self.matches_simple(simple, node, element))
    }

    /// Reports whether an element passes all of some tests, such as those that
    /// follow `::part()`.
    pub fn matches_tests(&self, tests: &[Simple], node: NodeRef) -> bool {
        node.as_element().is_some_and(|element| {
            tests
                .iter()
                .all(|test| self.matches_simple(test, node, element))
        })
    }

    /// Reports whether an element without a name passes one test.
    fn fits_nameless(&self, simple: &Simple, node: NodeRef) -> bool {
        match simple {
            Simple::Any(namespace) => fits(*namespace, Namespace::None),
            Simple::Is(list) | Simple::Where(list) => self.matches(list, node),
            Simple::Not(list) => !self.matches(list, node),
            Simple::Root | Simple::Empty | Simple::Only(_) => true,
            Simple::Scope | Simple::Nesting | Simple::Implied => true,
            _ => false,
        }
    }

    /// Reports whether an element passes one test.
    fn matches_simple(&self, simple: &Simple, node: NodeRef, element: &Element) -> bool {
        match simple {
            Simple::Any(namespace) => fits(*namespace, element.namespace),
            Simple::Name(namespace, name) => {
                (element.local == name.exact
                    || (element.local == name.lower && is_plain_html(node, element)))
                    && (name.exact == name.lower
                        || element.local == name.lower
                        || !is_plain_html(node, element))
                    && fits(*namespace, element.namespace)
            }
            Simple::Id(id) => {
                element.id() == *id
                    || (!element.id().is_empty()
                        && in_quirks(node)
                        && id.is_any_folded(&[element.id()]))
            }
            Simple::Class(class) => {
                let classes = element.classes();
                classes.contains(class)
                    || (!classes.is_empty() && in_quirks(node) && class.is_any_folded(&classes))
            }
            Simple::Attribute(test) => matches_attribute(test, node, element),
            Simple::State(State::HasSlotted) => {
                if let Some(ties) = self.ties {
                    ties.has_slotted.set(true);
                }
                self.has_slotted(node, 0)
            }
            Simple::State(state) => self
                .environment
                .state(node, *state)
                .unwrap_or_else(|| usual_state(node, element, *state)),
            Simple::Root => node
                .parent()
                .is_some_and(|parent| parent.kind() == Kind::Document),
            Simple::Empty => {
                if let Some(ties) = self.ties {
                    ties.ask(node, |asked| asked.empty = asked.empty.and(self.reach));
                }
                node.children().all(|child| match child.kind() {
                    Kind::Element => false,
                    Kind::Text | Kind::CData => child
                        .as_character()
                        .is_none_or(|text| text.data().is_empty()),
                    _ => true,
                })
            }
            Simple::Scope | Simple::Nesting | Simple::Implied => match self.scope {
                Some(scope) => scope == node,
                None => node
                    .parent()
                    .is_some_and(|parent| parent.kind() == Kind::Document),
            },
            Simple::Anchor => self.anchor == Some(node),
            Simple::Nth(nth) => self.matches_nth(nth, node, element),
            Simple::Is(list) | Simple::Where(list) | Simple::Parent(list) => {
                self.matches(list, node)
            }
            Simple::Only(of_type) => {
                self.note_around(node, false);
                self.note_around(node, true);
                let is_same = |other: &NodeRef| {
                    !of_type
                        || other.as_element().is_some_and(|other| {
                            other.local == element.local && other.namespace == element.namespace
                        })
                };
                let after = std::iter::successors(next_element(node), |node| next_element(*node));
                let before =
                    std::iter::successors(previous_element(node), |node| previous_element(*node));
                !after.chain(before).any(|other| is_same(&other))
            }
            Simple::Not(list) => !self.matches(list, node),
            Simple::Has(list) => {
                let is_found = self.finds(list, node);
                if let Some(ties) = self.ties {
                    let sought = Sought {
                        list: list.clone(),
                        scope: self.scope,
                        host: self.host,
                        reach: self.reach,
                        is_found,
                    };
                    ties.ask_has(node, sought);
                }
                is_found
            }
            Simple::Lang(ranges) => {
                let language = language(node);
                ranges
                    .iter()
                    .any(|range| matches_language(range, &language))
            }
            Simple::Heading(levels) => heading_level(node)
                .is_some_and(|level| levels.is_empty() || levels.contains(&level)),
            Simple::Dir(rtl) => {
                if let Some(ties) = self.ties {
                    if let Some(around) = directed_by_text(node) {
                        ties.ask_direction(around, runs_right_to_left(around));
                    }
                }
                is_right_to_left(node, &|node| self.environment.directed_value(node)) == *rtl
            }
            Simple::DirOther(_) => false,
            Simple::Host(list) => {
                self.host == Some(node)
                    && list
                        .as_ref()
                        .is_none_or(|list| self.with_host(None).matches(list, node))
            }
            Simple::HostContext(list) => {
                self.host == Some(node)
                    && inclusive_ancestors(node)
                        .any(|node| self.with_host(None).matches(list, node))
            }
            Simple::Custom(name) => self.environment.has_custom_state(node, *name),
            Simple::TransitionType(types) => self.environment.has_transition_type(node, types),
        }
    }

    /// Reports whether `:has()` finds something from an element.
    fn finds(&self, list: &SelectorList, node: NodeRef) -> bool {
        let matcher = Matcher {
            anchor: Some(node),
            ties: None,
            ..*self
        };
        list.0.iter().any(|selector| matcher.has(selector, node))
    }

    /// Reports whether `:has()` finds now what it was asked for before.
    pub(crate) fn finds_again(&self, sought: &Sought, node: NodeRef) -> bool {
        let matcher = Matcher {
            scope: sought.scope,
            host: sought.host,
            ..*self
        };
        matcher.finds(&sought.list, node)
    }

    /// Reports whether an element is a slot that shows something: a node that
    /// is assigned to it and is, if it is a slot itself, not empty once it is
    /// replaced by what it shows. `depth` counts the slots followed to it.
    fn has_slotted(&self, slot: NodeRef, depth: usize) -> bool {
        if !slot.is_html(name::slot) {
            return false;
        }
        host_of(slot).is_some_and(|host| {
            host.children().any(|child| {
                self.environment.slot(child) == Some(slot) && self.shows_something(child, depth)
            })
        })
    }

    /// Reports whether something is left of a node once slots are replaced by
    /// what they show, or by their own content if they show nothing.
    fn shows_something(&self, node: NodeRef, depth: usize) -> bool {
        match node.kind() {
            Kind::Element if node.is_html(name::slot) && host_of(node).is_some() => {
                depth >= MOST_NESTED_SLOTS
                    || self.has_slotted(node, depth + 1)
                    || node
                        .children()
                        .any(|child| self.shows_something(child, depth + 1))
            }
            Kind::Element | Kind::Text | Kind::CData => true,
            _ => false,
        }
    }

    /// Reports whether anything around `anchor` matches a selector that starts
    /// there. The host of a shadow tree is looked into that tree.
    fn has(&self, selector: &Selector, anchor: NodeRef) -> bool {
        let below = |top: NodeRef| {
            top.descendants()
                .any(|node| node.kind() == Kind::Element && self.matches_one(selector, node))
        };
        let Some((_, leading)) = selector.parts.iter().rev().nth(1) else {
            return false;
        };
        if matches!(leading, Combinator::Descendant | Combinator::Child) {
            let tree = anchor.any_shadow().filter(|_| self.host == Some(anchor));
            return below(tree.unwrap_or(anchor));
        }
        let Some((_, leading)) = selector.parts.iter().rev().nth(1) else {
            return false;
        };
        if matches!(leading, Combinator::Descendant | Combinator::Child) {
            return below(anchor);
        }
        std::iter::successors(next_element(anchor), |node| next_element(*node))
            .any(|node| self.matches_one(selector, node) || below(node))
    }

    /// Reports whether an element has the right place among its siblings.
    fn matches_nth(&self, nth: &Nth, node: NodeRef, element: &Element) -> bool {
        self.note_around(node, nth.from_end);
        let counts = |other: NodeRef| {
            if nth.of_type {
                other.as_element().is_some_and(|other| {
                    other.local == element.local && other.namespace == element.namespace
                })
            } else {
                let wide = self.wide();
                nth.of.as_ref().is_none_or(|list| wide.matches(list, other))
            }
        };
        if nth.of.is_some() && !counts(node) {
            return false;
        }
        let step = if nth.from_end {
            next_element
        } else {
            previous_element
        };
        let mut index = 1;
        let mut at = node;
        while let Some(other) = step(at) {
            at = other;
            if counts(other) {
                index += 1;
                if nth.step == 0 && index > nth.offset {
                    return false;
                }
            }
        }
        let distance = i64::from(index) - i64::from(nth.offset);
        let step = i64::from(nth.step);
        if step == 0 {
            distance == 0
        } else {
            distance % step == 0 && distance / step >= 0
        }
    }

    /// Returns the elements below `root` that match, in document order.
    pub fn find<'m>(
        &'m self,
        root: NodeRef,
        list: &'m SelectorList,
    ) -> impl Iterator<Item = NodeRef> + 'm {
        root.descendants()
            .filter(move |node| node.kind() == Kind::Element && self.matches(list, *node))
    }
}

/// Reports whether a namespace is the wanted one.
#[inline]
pub(crate) fn fits(rule: NamespaceRule, namespace: Namespace) -> bool {
    match rule {
        NamespaceRule::Any | NamespaceRule::Every => true,
        NamespaceRule::Only(wanted) | NamespaceRule::Prefixed(_, wanted) => wanted == namespace,
    }
}

/// Reports whether HTML compares the values of an attribute without case.
fn ignores_case(attribute: &str) -> bool {
    matches!(
        attribute,
        "accept"
            | "accept-charset"
            | "align"
            | "alink"
            | "axis"
            | "bgcolor"
            | "charset"
            | "checked"
            | "clear"
            | "codetype"
            | "color"
            | "compact"
            | "declare"
            | "defer"
            | "dir"
            | "direction"
            | "disabled"
            | "enctype"
            | "face"
            | "frame"
            | "hreflang"
            | "http-equiv"
            | "lang"
            | "language"
            | "link"
            | "media"
            | "method"
            | "multiple"
            | "nohref"
            | "noresize"
            | "noshade"
            | "nowrap"
            | "readonly"
            | "rel"
            | "rev"
            | "rules"
            | "scope"
            | "scrolling"
            | "selected"
            | "shape"
            | "target"
            | "text"
            | "type"
            | "valign"
            | "valuetype"
            | "vlink"
    )
}

/// Reports whether an element passes a test for an attribute.
fn matches_attribute(test: &AttributeTest, node: NodeRef, element: &Element) -> bool {
    let html = is_plain_html(node, element);
    let name = if html {
        test.name.lower
    } else {
        test.name.exact
    };
    let ignore = match test.case {
        CaseRule::Ignore => true,
        CaseRule::Exact => false,
        CaseRule::Usual => {
            test.comparison != Comparison::Exists && html && ignores_case(name.as_str())
        }
    };
    element.attributes().iter().any(|attribute| {
        attribute.local == name
            && fits(test.namespace, attribute.namespace)
            && compare(
                test.comparison,
                &attribute.value,
                &test.value,
                ignore && (test.case == CaseRule::Ignore || attribute.namespace == Namespace::None),
            )
    })
}

/// Compares the value of an attribute with the wanted one.
fn compare(comparison: Comparison, value: &str, wanted: &str, ignore: bool) -> bool {
    let (value, wanted) = (value.as_bytes(), wanted.as_bytes());
    let equal = |one: &[u8], other: &[u8]| {
        if ignore {
            one.eq_ignore_ascii_case(other)
        } else {
            one == other
        }
    };
    let starts = value
        .get(..wanted.len())
        .is_some_and(|start| equal(start, wanted));
    match comparison {
        Comparison::Exists => true,
        Comparison::Equal => equal(value, wanted),
        Comparison::Word => {
            !wanted.is_empty()
                && value
                    .split(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c))
                    .any(|word| equal(word, wanted))
        }
        Comparison::Dash => starts && (value.len() == wanted.len() || value[wanted.len()] == b'-'),
        Comparison::Prefix => !wanted.is_empty() && starts,
        Comparison::Suffix => {
            !wanted.is_empty()
                && value.len() >= wanted.len()
                && equal(&value[value.len() - wanted.len()..], wanted)
        }
        Comparison::Substring => {
            !wanted.is_empty()
                && value
                    .windows(wanted.len())
                    .any(|window| equal(window, wanted))
        }
    }
}

/// Returns the node to ask for the language of one that does not say it: the
/// parent, or the host of a shadow root.
pub fn language_parent(node: NodeRef) -> Option<NodeRef> {
    let host = || node.as_shadow().map(|shadow| shadow.host);
    node.parent().or_else(host)
}

/// Returns the language a node itself says. The plain `lang` attribute counts
/// only on HTML and SVG elements.
pub fn own_language(node: NodeRef) -> Option<String> {
    let element = node.as_element()?;
    let is_plain = matches!(element.namespace, Namespace::Html | Namespace::Svg);
    let value = element
        .attribute_ns(Namespace::Xml, name::lang)
        .or_else(|| element.attribute(name::lang).filter(|_| is_plain));
    value.map(|value| value.to_string())
}

/// Returns the language of an element, empty if unknown.
///
/// The search goes up the tree and from a shadow root to its host.
pub fn language(node: NodeRef) -> String {
    let mut around = std::iter::successors(Some(node), |node| language_parent(*node));
    let own = around.find_map(own_language);
    own.unwrap_or_else(|| pragma_language(node))
}

/// Returns the default language a `meta` element with `http-equiv` of
/// `content-language` declares in the document of a node, if it names exactly
/// one language.
pub fn pragma_language(node: NodeRef) -> String {
    let document = node.owner();
    let found = document.descendants().find(|node| {
        node.is_html(name::meta)
            && node.as_element().is_some_and(|element| {
                element
                    .attribute(name::http_equiv)
                    .is_some_and(|value| value.eq_ignore_ascii_case("content-language"))
            })
    });
    let content = found
        .and_then(|node| {
            let element = node.as_element()?;
            element
                .attribute(name::content)
                .map(|value| value.to_string())
        })
        .map(|value| value.trim().to_string())
        .unwrap_or_default();
    let from_header = || {
        let header = document.as_document()?.language.borrow().trim().to_string();
        Some(header)
    };
    let content = if found.is_some() {
        content
    } else {
        from_header().unwrap_or_default()
    };
    if content.contains(',') {
        return String::new();
    }
    content
}

/// Compares a language with a range as RFC 4647 filters do.
fn matches_language(range: &str, language: &str) -> bool {
    if range.is_empty() || language.is_empty() {
        return range.is_empty() && language.is_empty();
    }
    let mut parts = language.split('-');
    let mut wanted = range.split('-');
    let first = parts.next().unwrap_or_default();
    let first_wanted = wanted.next().unwrap_or_default();
    if first_wanted != "*" && !first.eq_ignore_ascii_case(first_wanted) {
        return false;
    }
    wanted.filter(|part| *part != "*").all(|part| {
        for other in parts.by_ref() {
            if other.eq_ignore_ascii_case(part) {
                return true;
            }
            if other.len() == 1 {
                return false;
            }
        }
        false
    })
}

/// Returns the element whose text decides how that of an element runs: itself or
/// one around it.
fn directed_by_text(node: NodeRef) -> Option<NodeRef> {
    let decides = |node: NodeRef| {
        let element = node.as_element()?;
        let value = element.attribute(name::dir);
        let is = |word: &str| {
            value
                .as_ref()
                .is_some_and(|value| value.eq_ignore_ascii_case(word))
        };
        if is("rtl") || is("ltr") {
            return Some(None);
        }
        (is("auto") || element.local == name::bdi).then_some(Some(node))
    };
    inclusive_ancestors(node).find_map(decides).flatten()
}

/// Reports whether the text of an element runs from right to left by its
/// `dir` attributes. The function returns what is written in a control whose
/// direction follows from that.
pub fn is_right_to_left(node: NodeRef, value_of: &dyn Fn(NodeRef) -> Option<String>) -> bool {
    for node in inclusive_ancestors(node) {
        let Some(element) = node.as_element() else {
            continue;
        };
        let value = element
            .attribute(name::dir)
            .map(|value| value.to_ascii_lowercase());
        let is_telephone = node.is_html(name::input)
            && element
                .attribute(Atom::new("type"))
                .is_some_and(|kind| kind.eq_ignore_ascii_case("tel"));
        if is_telephone && !matches!(value.as_deref(), Some("rtl" | "ltr" | "auto")) {
            return false;
        }
        match value.as_deref() {
            Some("rtl") => return true,
            Some("ltr") => return false,
            Some("auto") if node.is_html(name::input) || node.is_html(name::textarea) => {
                return value_of(node).is_some_and(|value| starts_right_to_left(&value));
            }
            Some("auto") => return runs_right_to_left(node),
            _ if element.local == name::bdi => return runs_right_to_left(node),
            _ => {}
        }
    }
    false
}

/// Reports whether the text in an element with `dir=auto` runs from right to
/// left. What counts is that of its descendants except those below `script`,
/// `style`, `textarea` and `bdi` elements and below elements with a direction
/// of their own.
pub(crate) fn runs_right_to_left(node: NodeRef) -> bool {
    text_direction(node).unwrap_or(false)
}

/// Returns whether the first text that has a direction in a node runs from right
/// to left.
fn text_direction(node: NodeRef) -> Option<bool> {
    let mut child = node.first();
    while let Some(at) = child {
        child = at.next();
        if let Some(text) = at.as_text() {
            let found = strong_direction(&text);
            if found.is_some() {
                return found;
            }
            continue;
        }
        let Some(element) = at.as_element() else {
            continue;
        };
        let skipped = at.is_html(name::script)
            || at.is_html(name::style)
            || at.is_html(name::textarea)
            || at.is_html(name::bdi)
            || element.attribute(name::dir).is_some_and(|value| {
                ["rtl", "ltr", "auto"]
                    .iter()
                    .any(|known| value.eq_ignore_ascii_case(known))
            });
        if !skipped {
            let found = text_direction(at);
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// Reports whether the first character with a strong direction runs from right to
/// left.
fn starts_right_to_left(text: &str) -> bool {
    strong_direction(text).unwrap_or(false)
}

/// Returns whether the first character with a strong direction, a letter or a
/// direction mark, runs from right to left.
fn strong_direction(text: &str) -> Option<bool> {
    text.chars()
        .find(|c| c.is_alphabetic() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}'))
        .map(|c| {
            matches!(u32::from(c), 0x200f | 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff | 0x10800..=0x10fff | 0x1e800..=0x1efff)
        })
}

/// Reports whether an element is a form control that can be disabled.
fn can_be_disabled(node: NodeRef) -> bool {
    [
        name::button,
        name::input,
        name::select,
        name::textarea,
        name::optgroup,
        name::option,
        name::fieldset,
    ]
    .iter()
    .any(|local| node.is_html(*local))
}

/// Reports whether an element is a form control that is disabled by itself or
/// by a group around it.
pub fn is_disabled(node: NodeRef) -> bool {
    let has = |node: NodeRef| {
        node.as_element()
            .is_some_and(|element| element.has_attribute(name::disabled))
    };
    if !can_be_disabled(node) {
        return false;
    }
    if has(node) {
        return true;
    }
    if node.is_html(name::option) {
        return option_owner(node).is_some_and(|owner| owner.is_html(name::optgroup) && has(owner));
    }
    if node.is_html(name::optgroup) {
        return false;
    }
    let mut below = node;
    for ancestor in node.ancestors() {
        if ancestor.is_html(name::fieldset) && has(ancestor) {
            let legend = ancestor
                .children()
                .find(|child| child.is_html(name::legend));
            if legend != Some(below) {
                return true;
            }
        }
        below = ancestor;
    }
    false
}

/// Returns the list or group an option belongs to, or the list of a group.
/// Those inside of another option or anything else that cannot have them belong
/// to nothing.
fn option_owner(node: NodeRef) -> Option<NodeRef> {
    let around = node.ancestors().find(|node| {
        [
            name::select,
            name::optgroup,
            name::option,
            name::datalist,
            name::hr,
        ]
        .iter()
        .any(|local| node.is_html(*local))
    });
    let may_be_group = node.is_html(name::option);
    around.filter(|around| {
        around.is_html(name::select) || may_be_group && around.is_html(name::optgroup)
    })
}

/// Reports whether an element is shown as disabled. Options and their groups
/// are also if the list around them is.
fn looks_disabled(node: NodeRef) -> bool {
    let is_part = node.is_html(name::option) || node.is_html(name::optgroup);
    is_disabled(node) || is_part && option_owner(node).is_some_and(looks_disabled)
}

/// Works out a state from the attributes of an element.
fn usual_state(node: NodeRef, element: &Element, state: State) -> bool {
    let has = |name: Atom| element.has_attribute(name);
    let kind = || {
        element
            .attribute(name::type_)
            .map_or_else(|| "text".to_owned(), |kind| kind.to_ascii_lowercase())
    };
    let is_input = node.is_html(name::input);
    let is_text = |kind: &str| {
        !matches!(
            kind,
            "hidden"
                | "range"
                | "color"
                | "checkbox"
                | "radio"
                | "file"
                | "submit"
                | "image"
                | "reset"
                | "button"
        )
    };
    let is_editable = || {
        if (is_input && is_text(&kind())) || node.is_html(name::textarea) {
            return !has(name::readonly) && !is_disabled(node);
        }
        inclusive_ancestors(node)
            .find_map(|node| {
                let value = node.as_element()?.attribute(name::contenteditable)?;
                Some(!value.eq_ignore_ascii_case("false"))
            })
            .unwrap_or(false)
    };
    match state {
        State::AnyLink | State::Link => {
            let is_html = node.is_html(name::a) || node.is_html(name::area);
            let is_svg = element.namespace == Namespace::Svg && element.local == name::a;
            (is_html || is_svg) && has(name::href)
                || is_svg && element.attribute_ns(Namespace::XLink, name::href).is_some()
        }
        State::Checked => {
            (is_input && has(name::checked) && matches!(kind().as_str(), "checkbox" | "radio"))
                || (node.is_html(name::option) && has(name::selected))
        }
        State::Default => {
            (is_input && has(name::checked) && matches!(kind().as_str(), "checkbox" | "radio"))
                || (node.is_html(name::option) && has(name::selected))
        }
        State::Defined => {
            element.namespace != Namespace::Html || !element.local.as_str().contains('-')
        }
        State::Disabled => looks_disabled(node),
        State::Enabled => can_be_disabled(node) && !looks_disabled(node),
        State::Indeterminate => node.is_html(name::progress) && !has(name::value),
        State::Open => {
            (node.is_html(name::details) || node.is_html(name::dialog)) && has(name::open)
        }
        State::Required | State::Optional => {
            let control = is_input || node.is_html(name::select) || node.is_html(name::textarea);
            let is_required = has(name::required)
                && !(is_input
                    && matches!(
                        kind().as_str(),
                        "hidden" | "range" | "color" | "submit" | "image" | "reset" | "button"
                    ));
            control && is_required == (state == State::Required)
        }
        State::PlaceholderShown => {
            let empty = if is_input {
                !has(name::value) && is_text(&kind())
            } else {
                node.is_html(name::textarea) && node.text_content().is_empty()
            };
            empty && has(name::placeholder)
        }
        State::ReadWrite => is_editable(),
        State::ReadOnly => !is_editable(),
        _ => false,
    }
}
