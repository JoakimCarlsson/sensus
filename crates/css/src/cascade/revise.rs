//! Keeping the styles that changes of a page do not matter for.

use super::{Entry, PseudoKey, RuleSet, Styles, shown_parent};
use crate::matching::{Environment, Matcher};
use crate::property::Property;
use crate::reach::{Echoes, Reach, Sort};
use crate::sheet::{Rule, RuleKind};
use crate::style::Style;
use crate::word::Word;
use dom::{
    Atom, Change, Changes, FastMap, FastSet, Kind, Namespace, NodeRef, Quirks, STYLED, Tree, name,
};
use std::rc::Rc;

/// What a change of an attribute can matter for apart from selectors that name
/// it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Weight {
    /// Nothing.
    None,
    /// The declarations of the element.
    Declarations,
    /// The element, what it shows and its states.
    Element,
    /// Anything.
    Whole,
}

/// Attributes of HTML elements that change nothing that is shown.
const QUIET: [&str; 12] = [
    "role",
    "title",
    "tabindex",
    "rel",
    "nonce",
    "itemprop",
    "itemscope",
    "itemtype",
    "itemid",
    "accesskey",
    "onclick",
    "onload",
];

/// Attributes that mean something for elements of any name.
const COMMON: [&str; 12] = [
    "contenteditable",
    "dir",
    "exportparts",
    "headingoffset",
    "headingreset",
    "hidden",
    "inert",
    "lang",
    "name",
    "part",
    "popover",
    "slot",
];

/// Elements whose attributes say what they load or where they lead.
const LOADING: [&str; 10] = [
    "a", "audio", "area", "canvas", "embed", "iframe", "img", "script", "source", "video",
];

/// Attributes that matter only for the element with one of these names that has
/// them.
const LOADED: [&str; 26] = [
    "allow",
    "allowfullscreen",
    "alt",
    "async",
    "autoplay",
    "crossorigin",
    "decoding",
    "defer",
    "download",
    "fetchpriority",
    "frameborder",
    "height",
    "href",
    "hreflang",
    "loading",
    "loop",
    "ping",
    "playsinline",
    "poster",
    "preload",
    "referrerpolicy",
    "sizes",
    "src",
    "srcset",
    "target",
    "width",
];

/// Elements that are never shown unless a page asks for it.
const HIDDEN: [&str; 7] = [
    "base", "link", "meta", "script", "style", "template", "title",
];

/// Elements that show more than the boxes of what is in them.
const PARTICULAR: [&str; 15] = [
    "audio",
    "datalist",
    "details",
    "fieldset",
    "legend",
    "map",
    "object",
    "optgroup",
    "option",
    "picture",
    "select",
    "selectedcontent",
    "slot",
    "textarea",
    "video",
];

/// Those of them for which a text in them means nothing.
const WORDLESS: [&str; 5] = ["audio", "fieldset", "map", "picture", "video"];

/// Elements with a value.
const CONTROLS: [&str; 7] = [
    "button", "fieldset", "input", "object", "output", "select", "textarea",
];

/// Properties that decide how large units that go by letters are.
const LETTERS: [Property; 6] = [
    Property::FONT_FAMILY,
    Property::FONT_SIZE,
    Property::FONT_STYLE,
    Property::FONT_WEIGHT,
    Property::FONT_WIDTH,
    Property::LINE_HEIGHT,
];

/// Returns the host of the shadow tree a node is in.
fn host_of(node: NodeRef) -> Option<NodeRef> {
    let top = std::iter::successors(Some(node), |node| node.parent()).last();
    top?.as_shadow().map(|shadow| shadow.host)
}

/// Returns the name of an HTML element, and else an empty text.
fn html_name(node: NodeRef) -> &'static str {
    match node.as_element() {
        Some(element) if element.namespace == Namespace::Html => element.local.as_str(),
        _ => "",
    }
}

/// Returns what a change of an attribute can matter for.
fn weigh(node: NodeRef, attribute: Atom, stayed: bool) -> Weight {
    let Some(element) = node.as_element() else {
        return Weight::Whole;
    };
    if attribute == name::style {
        return Weight::Declarations;
    }
    if attribute == name::id || attribute == name::class {
        return Weight::None;
    }
    let text = attribute.as_str();
    match element.namespace {
        Namespace::Html => {}
        Namespace::Svg if !COMMON.contains(&text) => return Weight::Element,
        _ => return Weight::Whole,
    }
    if text.starts_with("data-") || text.starts_with("aria-") || QUIET.contains(&text) {
        return Weight::None;
    }
    let own = element.local.as_str();
    let is_button = matches!(own, "button" | "input" | "select" | "textarea");
    if text == "hidden" || text == "disabled" && is_button {
        return Weight::Element;
    }
    if COMMON.contains(&text) {
        return Weight::Whole;
    }
    let is_unknown = text.contains('-') && !matches!(text, "accept-charset" | "http-equiv");
    if is_unknown || own.contains('-') || HIDDEN.contains(&own) && own != "base" {
        return Weight::None;
    }
    if !LOADING.contains(&own) || !LOADED.contains(&text) {
        return Weight::Whole;
    }
    if own == "a" && stayed {
        return Weight::None;
    }
    if own == "source" && matches!(text, "width" | "height") {
        return Weight::Whole;
    }
    Weight::Element
}

/// Returns the element a node is in, or whose shadow tree it is in.
fn outer(node: NodeRef) -> Option<NodeRef> {
    let parent = node.parent()?;
    Some(parent.as_shadow().map_or(parent, |shadow| shadow.host))
}

/// Calls a function with a node and all below it, shadow trees included.
fn each_below(top: NodeRef, visit: &mut dyn FnMut(NodeRef)) {
    let mut open = vec![top];
    while let Some(node) = open.pop() {
        visit(node);
        open.extend(node.any_shadow());
        open.extend(node.children());
    }
}

impl RuleSet {
    /// Returns for which elements changes of others matter.
    fn echoes(&self) -> &Echoes {
        self.echoes.get_or_init(|| {
            let mut echoes = Echoes::default();
            let mut add = |entry: &Entry| {
                echoes.add(entry.selector());
                let containers = &entry.setting.containers;
                echoes.asks_values |= !containers.is_empty();
                let mut queries = containers.iter().flat_map(|rule| match &rule.kind {
                    RuleKind::Container(queries) => queries.as_slice(),
                    _ => &[],
                });
                echoes.asks_custom |= queries.any(|query| query.needs().values);
                let mut scope = entry.setting.scope.as_ref();
                while let Some(own) = scope {
                    let lists = own.start.iter().chain(&own.end);
                    lists.for_each(|list| echoes.add_everywhere(list));
                    echoes.add_within(entry.selector());
                    scope = own.around.as_ref();
                }
            };
            let lists = self.lists.iter().flat_map(|list| &list.entries);
            let others = [&self.hosts, &self.slotted, &self.parts, &self.cues];
            let all = self.elements.entries.iter().chain(lists);
            all.chain(others.into_iter().flatten()).for_each(&mut add);
            echoes
        })
    }
}

/// What has to be worked out again.
struct Plan<'p> {
    /// The styles.
    styles: &'p Styles,
    /// The rules of all trees.
    sets: Vec<Rc<RuleSet>>,
    /// Knows the states of elements.
    live: &'p dyn Environment,
    /// The same without animations.
    calm: &'p dyn Environment,
    /// Elements whose styles can be other ones now, or those of what is inside
    /// of them.
    marked: FastMap<NodeRef, Reach>,
    /// The elements around those.
    path: FastSet<NodeRef>,
    /// The elements whose styles changed in a way that matters for those inside
    /// of them.
    changed: FastSet<NodeRef>,
    /// Nodes that came and may be shown.
    came: Vec<NodeRef>,
    /// The nodes near which `:has()` can find something else, and all around them.
    sought: FastSet<NodeRef>,
    /// The hosts of shadow trees that all inside of is to be looked at again for.
    hosts: Vec<NodeRef>,
    /// Whether everything has to be.
    is_whole: bool,
    /// Whether the boxes of the page change.
    has_boxes: bool,
}

impl Plan<'_> {
    /// Returns for which elements a name of an element matters.
    fn echo(&self, sort: Sort, name: Atom) -> Reach {
        let all = self.sets.iter().map(|set| set.echoes().of(sort, name));
        all.fold(Reach::NONE, Reach::and)
    }

    /// Reports whether any rules are as a test says.
    fn any(&self, test: impl Fn(&Echoes) -> bool) -> bool {
        self.sets.iter().any(|set| test(set.echoes()))
    }

    /// Returns the style of an element that was worked out.
    fn known(&self, node: NodeRef) -> Option<Rc<Style>> {
        self.styles.cache.borrow().get(&node).cloned()
    }

    /// Reports whether what is in a node can be seen.
    fn is_shown(&self, node: NodeRef) -> bool {
        let mut at = Some(node);
        while let Some(node) = at {
            if let Some(style) = self.known(node) {
                return !style.get(Property::DISPLAY).is(Word::NONE);
            }
            at = outer(node);
        }
        true
    }

    /// Marks an element, or what is inside of it.
    fn mark(&mut self, node: NodeRef, reach: Reach) {
        let known = self.marked.entry(node).or_default();
        *known = known.and(reach);
        let mut at = Some(node);
        while let Some(node) = at {
            if !self.path.insert(node) {
                break;
            }
            at = outer(node);
        }
    }

    /// Marks the elements that something about an element matters for.
    fn spread(&mut self, node: NodeRef, reach: Reach) {
        if reach == Reach::NONE {
            return;
        }
        if reach.has(Reach::WHOLE) {
            self.is_whole = true;
            return;
        }
        if reach.has(Reach::AROUND) {
            match outer(node).filter(|around| around.kind() == Kind::Element) {
                Some(around) => self.mark(around, Reach::INNER),
                None => self.mark(node, Reach::OWN.and(Reach::INNER)),
            }
        }
        if reach.has(Reach::HOSTED) {
            let hosts = std::iter::successors(host_of(node), |host| host_of(*host));
            hosts.for_each(|host| self.mark(host, Reach::INNER));
        }
        if reach.has(Reach::OWN) {
            self.mark(node, Reach::OWN);
        }
        if reach.has(Reach::INNER) {
            self.mark(node, Reach::INNER);
        }
        let later = [
            (Reach::LATER, Reach::OWN),
            (Reach::LATER_INNER, Reach::INNER),
        ];
        for (_, own) in later.into_iter().filter(|(later, _)| reach.has(*later)) {
            let all = std::iter::successors(node.next(), |node| node.next());
            for other in all.filter(|other| other.kind() == Kind::Element) {
                self.mark(other, own);
            }
        }
    }

    /// Notes that `:has()` can find something else near a node that changed.
    fn look_around(&mut self, node: NodeRef) {
        let around = std::iter::successors(Some(node), |node| {
            node.parent()
                .or_else(|| node.as_shadow().map(|shadow| shadow.host))
        });
        for node in around {
            if !self.sought.insert(node) {
                break;
            }
        }
    }

    /// Marks what depends on what `:has()` finds near the nodes that changed, if
    /// it finds something else now.
    fn seek_again(&mut self) {
        if self.sought.is_empty() {
            return;
        }
        let is_far = self.any(|echoes| echoes.seeks_far);
        let sought = std::mem::take(&mut self.sought);
        let matcher = Matcher::new(self.live);
        for anchor in self.styles.ties.anchors() {
            let is_near = |node: NodeRef| sought.contains(&node);
            if is_far || is_near(anchor) || anchor.parent().is_some_and(is_near) {
                let ties = &self.styles.ties;
                let reach = ties.seek_again(anchor, |own| matcher.finds_again(own, anchor));
                self.spread(anchor, reach);
            }
        }
    }

    /// Follows a change of the page.
    fn follow(&mut self, change: Change) {
        match change {
            Change::Name(node, kind, name) => {
                let sort = match kind {
                    dom::Named::Id => Sort::Id,
                    dom::Named::Class => Sort::Class,
                };
                self.spread(node, self.echo(sort, name));
                if self.any(|echoes| echoes.seeks(sort, name)) {
                    self.look_around(node);
                }
                self.has_boxes |= sort == Sort::Id || self.is_borrowed(node);
            }
            Change::Attribute(node, name, stayed) => self.follow_attribute(node, name, stayed),
            Change::Child {
                parent,
                child,
                is_last,
            } => self.follow_child(parent, child, is_last),
            Change::Text(node) => {
                if let Some(parent) = node.parent() {
                    self.follow_text(parent);
                }
            }
            Change::Shown(_) => self.has_boxes = true,
            Change::Defined(node) => self.follow_state(node, |echoes| echoes.defined),
            Change::State(node) => self.follow_state(node, |echoes| echoes.states),
        }
    }

    /// Follows a state of an element. The function tells for which elements that
    /// matters by some rules.
    fn follow_state(&mut self, node: NodeRef, reach: impl Fn(&Echoes) -> Reach) {
        let all = self.sets.iter().map(|set| reach(set.echoes()));
        self.spread(node, all.fold(Reach::NONE, Reach::and));
        if self.any(|echoes| echoes.seeks_states) {
            self.look_around(node);
        }
    }

    /// Reports whether the styles of an element can be used for boxes that are
    /// not its own.
    fn is_borrowed(&self, node: NodeRef) -> bool {
        let is_drawn = node
            .as_element()
            .is_some_and(|element| element.namespace != Namespace::Html);
        self.styles.has_lent.get() || is_drawn && self.known(node).is_none()
    }

    /// Follows a change of an attribute.
    fn follow_attribute(&mut self, node: NodeRef, name: Atom, stayed: bool) {
        self.spread(node, self.echo(Sort::Attribute, name));
        let mut is_sought = self.any(|echoes| echoes.seeks(Sort::Attribute, name));
        if self.styles.ties.attributes.borrow().contains(&name) {
            self.spread(node, Reach::OWN.and(Reach::INNER));
        }
        match weigh(node, name, stayed) {
            Weight::None => {}
            Weight::Declarations => {
                self.spread(node, Reach::OWN);
                self.has_boxes |= self.is_borrowed(node);
            }
            Weight::Element => {
                let asks_validity = self.any(|echoes| echoes.asks_validity);
                self.is_whole |= asks_validity && CONTROLS.contains(&html_name(node));
                let states = self.sets.iter().map(|set| set.echoes().states);
                let states = states.fold(Reach::OWN, Reach::and);
                self.spread(node, states);
                is_sought |= self.any(|echoes| echoes.seeks_states);
                self.has_boxes |= self.is_shown(node);
            }
            Weight::Whole => self.is_whole = true,
        }
        if is_sought {
            self.look_around(node);
        }
    }

    /// Follows a change of a text in a node.
    fn follow_text(&mut self, parent: NodeRef) {
        self.is_whole |= self.styles.ties.is_turned(parent) || html_name(parent) == "textarea";
        self.spread(parent, self.styles.ties.of(parent).empty);
        if self.any(|echoes| echoes.seeks_all) {
            self.look_around(parent);
        }
        self.has_boxes |= self.is_shown(parent);
    }

    /// Follows a node that came or left.
    fn follow_child(&mut self, parent: NodeRef, child: NodeRef, is_last: bool) {
        let is_unseen = child.kind() != Kind::Element
            || child.parent().is_none()
            || HIDDEN.contains(&html_name(child));
        if !is_unseen || parent.any_shadow().is_some() || host_of(parent).is_some() {
            self.styles.touched.borrow_mut().take();
        }
        let is_mute = matches!(child.kind(), Kind::Comment | Kind::Instruction);
        if is_mute {
            return;
        }
        let is_slot = |node: NodeRef| html_name(node) == "slot";
        let host = host_of(parent).filter(|_| is_slot(child) || child.descendants().any(is_slot));
        let before = self.known(child);
        let is_element = child.kind() == Kind::Element;
        let ties = &self.styles.ties;
        let mut is_whole = ties.is_turned(parent)
            || ties.has_slotted.get()
            || parent.kind() == Kind::Document
            || PARTICULAR.contains(&html_name(parent))
                && (child.kind() == Kind::Element || !WORDLESS.contains(&html_name(parent)));
        let asks_all = self.any(|echoes| echoes.seeks_all || echoes.seeks_states);
        let asks_validity = self.any(|echoes| echoes.asks_validity);
        let mut is_sought = asks_all || is_element && self.any(|echoes| echoes.seeks_beside);
        each_below(child, &mut |node| {
            let Some(element) = node.as_element() else {
                return;
            };
            let own = html_name(node);
            is_whole |= own == "base" || asks_validity && CONTROLS.contains(&own);
            is_sought = is_sought
                || self.any(|echoes| {
                    echoes.seeks(Sort::Element, element.local)
                        || echoes.seeks(Sort::Id, element.id())
                        || element
                            .classes()
                            .iter()
                            .any(|name| echoes.seeks(Sort::Class, *name))
                        || element
                            .attributes()
                            .iter()
                            .any(|own| echoes.seeks(Sort::Attribute, own.local))
                });
            self.styles.drop_one(node);
        });
        self.is_whole |= is_whole;
        if is_sought {
            self.look_around(parent);
        }
        let asked = self.styles.ties.of(parent);
        self.spread(parent, asked.empty);
        if is_element {
            let before = if is_last { Reach::NONE } else { asked.before };
            self.spread_children(parent, before.and(asked.after));
        }
        if let Some(host) = host {
            self.mark(host, Reach::INNER);
            self.has_boxes = true;
        }
        if self.has_boxes || !self.is_shown(parent) {
            return;
        }
        let is_body = html_name(parent) == "html" && html_name(child) == "body";
        if child.parent() == Some(parent) && !is_body {
            self.came.push(child);
            return;
        }
        self.has_boxes = match before {
            Some(style) => is_body || !style.get(Property::DISPLAY).is(Word::NONE),
            None => !HIDDEN.contains(&html_name(child)),
        };
    }

    /// Marks the elements that the children of a node matter for.
    fn spread_children(&mut self, parent: NodeRef, reach: Reach) {
        if reach == Reach::NONE {
            return;
        }
        if reach.has(Reach::WHOLE) {
            self.is_whole = true;
            return;
        }
        let is_own = reach.has(Reach::OWN.and(Reach::LATER));
        let is_inner = reach.has(Reach::INNER.and(Reach::LATER_INNER));
        for child in parent.children().filter(|own| own.kind() == Kind::Element) {
            if is_own {
                self.mark(child, Reach::OWN);
            }
            if is_inner {
                self.mark(child, Reach::INNER);
            }
        }
    }

    /// Works out the styles of all elements that are marked, and of those
    /// inside of elements whose style changed.
    fn run(&mut self, document: NodeRef) {
        let root = document
            .children()
            .find(|node| node.kind() == Kind::Element);
        let mut open: Vec<(NodeRef, bool)> = root.map(|root| (root, false)).into_iter().collect();
        while let Some((node, is_forced)) = open.pop() {
            if self.is_whole {
                return;
            }
            let is_around = self.path.contains(&node);
            let marked = self.marked.get(&node).copied().unwrap_or_default();
            let mut is_inner = is_forced || marked.has(Reach::INNER);
            let mut is_changed = false;
            if self.styles.cache.borrow().contains_key(&node) {
                let is_wanted = is_forced
                    || marked.has(Reach::OWN)
                    || !self.changed.is_empty()
                        && shown_parent(node, self.live)
                            .is_some_and(|parent| self.changed.contains(&parent));
                if is_wanted {
                    let (changes, is_deep) = self.rework(node);
                    is_changed = changes;
                    is_inner |= is_deep;
                }
            } else if !is_around {
                continue;
            }
            if !(is_inner || is_around || is_changed) {
                continue;
            }
            let inner = node.children().chain(
                node.any_shadow()
                    .into_iter()
                    .flat_map(|shadow| shadow.children()),
            );
            let inner = inner.filter(|inner| inner.kind() == Kind::Element);
            open.extend(inner.map(|inner| (inner, is_inner)));
        }
    }

    /// Marks the elements that rules which came or left are for. They are those
    /// of a document and not of its shadow trees.
    fn meet(&mut self, rules: &RuleSet) {
        let others = [&rules.hosts, &rules.slotted, &rules.parts, &rules.cues];
        let is_moving = |key: &PseudoKey| matches!(key, PseudoKey::Transition(..));
        if others.iter().any(|list| !list.is_empty()) || rules.pseudos.keys().any(is_moving) {
            self.is_whole = true;
            return;
        }
        let nodes: Vec<NodeRef> = self.styles.cache.borrow().keys().copied().collect();
        for node in nodes {
            if self.styles.is_met(rules, None, node, self.live) {
                self.spread(node, Reach::OWN);
            }
            for key in rules.pseudos.keys() {
                if self.styles.is_met(rules, Some(*key), node, self.live) {
                    self.spread(node, Reach::OWN.and(Reach::INNER));
                    self.styles.touch(node);
                    self.has_boxes = true;
                }
            }
        }
    }

    /// Works out the styles of all that hosts of shadow trees show whose own
    /// values others ask for.
    fn run_hosts(&mut self, document: NodeRef) {
        let mut known = FastSet::default();
        loop {
            let hosts = std::mem::take(&mut self.hosts);
            let hosts: Vec<NodeRef> = hosts.into_iter().filter(|own| known.insert(*own)).collect();
            if hosts.is_empty() || self.is_whole {
                return;
            }
            self.marked.clear();
            self.path.clear();
            hosts.iter().for_each(|own| self.mark(*own, Reach::INNER));
            self.run(document);
        }
    }

    /// Reports whether what changed between two styles of an element matters for
    /// those inside of it.
    fn is_passed_on(&self, own: &Style, other: &Style) -> bool {
        let taken = self.styles.ties.taken.borrow();
        own.passes_on_more_than(other, taken.iter().copied())
    }

    /// Works out the style of an element again. Reports whether it is another
    /// one in a way that matters for the elements inside of it, and whether all
    /// of them can have other ones then.
    fn rework(&mut self, node: NodeRef) -> (bool, bool) {
        let styles = self.styles;
        let Some(old) = self.known(node) else {
            return (false, false);
        };
        let root_before = (styles.root.get(), styles.root_zoom.get());
        let around = shown_parent(node, self.live);
        let parent = around.map(|parent| styles.style(parent, self.live));
        let made = styles.compute(node, None, parent.as_ref(), self.live);
        let made = made.expect("elements always have one");
        if (styles.root.get(), styles.root_zoom.get()) != root_before {
            self.is_whole = true;
            return (true, true);
        }
        let mut is_changed = !made.is_same(&old);
        let mut has_other_box = !made.has_same_values(&old);
        let mut is_deep = false;
        let mut is_passed = false;
        if is_changed {
            let is_other = |property: Property| made.get(property) != old.get(property);
            is_deep = is_other(Property::CONTAINER_TYPE)
                || is_other(Property::CONTAINER_NAME)
                || self.any(|echoes| echoes.asks_values)
                    && (is_other(Property::WRITING_MODE) || LETTERS.into_iter().any(is_other))
                || self.any(|echoes| echoes.asks_custom) && !made.has_same_custom(&old);
            let is_root = around.is_none() && node.parent().is_some_and(|own| own == node.owner());
            if is_deep && let Some(host) = host_of(node) {
                self.hosts.push(host);
            }
            if is_root && LETTERS.into_iter().any(is_other) {
                self.is_whole = true;
                return (true, true);
            }
            is_passed = self.is_passed_on(&made, &old);
            styles.cache.borrow_mut().insert(node, made.clone());
        }
        let own = if is_changed { made } else { old };
        let was_calm = styles.calm.borrow().get(&node).cloned();
        styles.calm_pseudos.borrow_mut().forget(node);
        if was_calm.is_none() && !self.calm.is_still(node, None) {
            self.has_boxes = true;
            styles.touch(node);
        }
        if let Some(old) = was_calm {
            let parent = around.map(|parent| styles.calm(parent, self.calm));
            let same = styles.same_when_calm(node, parent.as_ref(), self.calm);
            let made = same.or_else(|| styles.compute(node, None, parent.as_ref(), self.calm));
            let made = made.expect("elements always have one");
            if !Rc::ptr_eq(&made, &old) {
                is_changed |= !made.is_same(&old);
                has_other_box |= !made.has_same_values(&old);
                is_passed |= self.is_passed_on(&made, &old);
                styles.calm.borrow_mut().insert(node, made);
            }
        }
        for (key, old) in styles.pseudos_of(node) {
            if let PseudoKey::Transition(..) = key {
                styles.pseudos.borrow_mut().forget(node);
                self.has_boxes = true;
                break;
            }
            let made = styles.compute(node, Some(key), Some(&own), self.live);
            let compare = |test: fn(&Style, &Style) -> bool| match (&made, &old) {
                (Some(made), Some(old)) => test(made, old),
                (None, None) => true,
                _ => false,
            };
            let is_still = self.calm.is_still(node, Some(key));
            let (is_same, looks_same) = (compare(Style::is_same), compare(Style::has_same_values));
            if !is_same || !is_still {
                styles.pseudos.borrow_mut().insert(node, key, made);
                has_other_box |= !looks_same || !is_still;
                styles.touch(node);
            }
        }
        if is_changed {
            has_other_box |= styles.has_lent.get();
            styles.touch(node);
        }
        self.has_boxes |= has_other_box;
        if is_passed {
            self.changed.insert(node);
        }
        (is_passed, is_deep)
    }

    /// Reports whether any of the nodes that came is shown.
    fn shows_any(&self) -> bool {
        self.came.iter().any(|node| {
            if node.parent().is_none() || !self.is_shown(*node) {
                return false;
            }
            if node.kind() != Kind::Element || self.is_borrowed(*node) {
                return true;
            }
            let has_place = shown_parent(*node, self.live).is_some();
            has_place
                && !self
                    .styles
                    .style(*node, self.live)
                    .get(Property::DISPLAY)
                    .is(Word::NONE)
        })
    }
}

impl Styles {
    /// Returns a number that grows whenever the boxes of the page can change
    /// because of styles, or because of what is in the page.
    pub fn turn(&self) -> u64 {
        self.turn.get()
    }

    /// Returns the style of an element if it is the same without animations,
    /// because none is for it and those around it have the same one without them
    /// too. `around` is that of its parent without animations.
    pub(super) fn same_when_calm(
        &self,
        node: NodeRef,
        around: Option<&Rc<Style>>,
        calm: &dyn Environment,
    ) -> Option<Rc<Style>> {
        let cache = self.cache.borrow();
        let parent = shown_parent(node, calm).and_then(|parent| cache.get(&parent));
        let has_same_parent = match (around, parent) {
            (Some(own), Some(other)) => Rc::ptr_eq(own, other) || own.is_same(other),
            (None, None) => true,
            _ => false,
        };
        let own = cache.get(&node).filter(|_| has_same_parent)?;
        calm.is_still(node, None).then(|| own.clone())
    }

    /// Notes that the style of an element or of its pseudo-elements changed.
    fn touch(&self, node: NodeRef) {
        const MOST: usize = 4096;
        let mut touched = self.touched.borrow_mut();
        if touched.as_ref().is_some_and(|all| all.len() >= MOST) {
            *touched = None;
        }
        if let Some(all) = &mut *touched {
            all.push(node);
        }
    }

    /// Reports whether styles changed since somebody asked which.
    pub fn is_touched(&self) -> bool {
        let touched = self.touched.borrow();
        touched.as_ref().is_none_or(|all| !all.is_empty())
    }

    /// Returns the elements whose styles changed since this was asked last, or
    /// nothing if any can have.
    pub fn take_touched(&self) -> Option<Vec<NodeRef>> {
        let touched = self.touched.replace(Some(Vec::new()))?;
        let cache = self.cache.borrow();
        Some(
            touched
                .into_iter()
                .filter(|node| cache.contains_key(node))
                .collect(),
        )
    }

    /// Says that the boxes of the page can change.
    pub(super) fn advance(&self) {
        self.turn.set(self.turn.get() + 1);
    }

    /// Says that the style of an element can be another one, or those of what is
    /// inside of it, although nothing in the page changed.
    pub fn spoil(&self, node: NodeRef, reach: Reach) {
        if self.cache.borrow().contains_key(&node) {
            self.spoiled.borrow_mut().push((node, reach));
        }
    }

    /// Returns the styles of the pseudo-elements of an element that were asked
    /// for.
    fn pseudos_of(&self, node: NodeRef) -> Vec<(PseudoKey, Option<Rc<Style>>)> {
        let pseudos = self.pseudos.borrow();
        let usual = pseudos.usual.iter().zip(PseudoKey::USUALS);
        let usual = usual.filter_map(|(styles, key)| Some((key, styles.get(&node)?.clone())));
        let others = pseudos.others.iter();
        let others = others.filter(|((own, _), _)| *own == node);
        usual
            .chain(others.map(|((_, key), style)| (*key, style.clone())))
            .collect()
    }

    /// Forgets all about a node that came or left.
    fn drop_one(&self, node: NodeRef) {
        let flags = node.flags.get();
        if flags & STYLED == 0 {
            return;
        }
        node.flags.set(flags & !STYLED);
        self.cache.borrow_mut().remove(&node);
        self.calm.borrow_mut().remove(&node);
        self.pseudos.borrow_mut().forget(node);
        self.calm_pseudos.borrow_mut().forget(node);
        self.ties.forget(node);
    }

    /// Forgets what is kept so that styles are worked out faster.
    fn forget_shortcuts(&self) {
        self.looked.set(None);
        self.shared.borrow_mut().clear();
        self.hints.borrow_mut().clear();
        self.marks.borrow_mut().clear();
        self.cues.borrow_mut().clear();
        self.starts.borrow_mut().clear();
        let cache = self.cache.borrow();
        let mut calm = self.calm.borrow_mut();
        calm.retain(|node, _| cache.contains_key(node));
    }

    /// Works out again what changes of a document matter for. `calm` knows of no
    /// animations.
    pub fn revise(&self, changes: &Changes, live: &dyn Environment, calm: &dyn Environment) {
        self.revise_with(changes, None, false, live, calm);
    }

    /// Does so after rules of a document came or left, which matter only for the
    /// elements they match. The rules are collected again already.
    pub fn revise_for(
        &self,
        document: NodeRef,
        rules: &[Rc<Rule>],
        changes: &Changes,
        live: &dyn Environment,
        calm: &dyn Environment,
    ) {
        self.revise_with(changes, Some((document, rules)), false, live, calm);
    }

    /// Does so. Keeps what is only for rules and elements that did not change if
    /// `is_motion`, because nothing but what animations set did.
    pub(super) fn revise_with(
        &self,
        changes: &Changes,
        moved: Option<(NodeRef, &[Rc<Rule>])>,
        is_motion: bool,
        live: &dyn Environment,
        calm: &dyn Environment,
    ) {
        let spoiled = std::mem::take(&mut *self.spoiled.borrow_mut());
        if changes.is_whole {
            self.clear();
            return;
        }
        let first = changes.list.first().map(|change| match change {
            Change::Name(node, ..)
            | Change::Attribute(node, ..)
            | Change::Text(node)
            | Change::Shown(node)
            | Change::Defined(node)
            | Change::State(node)
            | Change::Child { parent: node, .. } => *node,
        });
        let Some(document) = first
            .or(spoiled.first().map(|(node, _)| *node))
            .or(moved.map(|(document, _)| document))
            .map(|node| node.owner())
        else {
            return;
        };
        let (shared_browser, shared_quirks) = (self.browser.clone(), self.quirks.clone());
        let controls = super::CONTROLS.with(Rc::clone);
        let mut sets = vec![shared_browser, shared_quirks, controls];
        sets.extend(self.scopes.borrow().values().cloned());
        let moved = moved.map(|(document, rules)| {
            let is_quirky = document
                .as_document()
                .is_some_and(|document| document.quirks.get() == Quirks::Yes);
            Rc::new(RuleSet::apart(rules, &self.device.get(), is_quirky))
        });
        sets.extend(moved.clone());
        let mut plan = Plan {
            styles: self,
            sets,
            live,
            calm,
            marked: FastMap::default(),
            path: FastSet::default(),
            changed: FastSet::default(),
            came: Vec::new(),
            sought: FastSet::default(),
            hosts: Vec::new(),
            is_whole: false,
            has_boxes: !self.overlays.borrow().is_empty(),
        };
        if !is_motion {
            self.forget_shortcuts();
        }
        self.overlays.borrow_mut().clear();
        self.calm_pseudos.borrow_mut().others.clear();
        for change in &changes.list {
            plan.follow(*change);
            if plan.is_whole {
                self.clear();
                return;
            }
        }
        for (node, reach) in spoiled {
            if self.cache.borrow().contains_key(&node) {
                plan.spread(node, reach);
            }
        }
        plan.seek_again();
        if let Some(rules) = &moved {
            plan.meet(rules);
        }
        plan.run(document);
        plan.run_hosts(document);
        if plan.is_whole {
            self.clear();
            return;
        }
        if plan.has_boxes || plan.shows_any() {
            self.advance();
        }
    }
}
