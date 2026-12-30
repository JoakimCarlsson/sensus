//! Says what markup may contain: the configurations of the Sanitizer API.

use dom::{Atom, FastSet, Namespace, name};

/// The name of an element or attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Name {
    /// The name without a prefix.
    pub local: Atom,
    /// The namespace.
    pub namespace: Namespace,
}

impl Name {
    /// Creates a name.
    pub fn new(local: impl Into<Atom>, namespace: Namespace) -> Self {
        Name {
            local: local.into(),
            namespace,
        }
    }

    /// Returns what names are sorted by: first those without a namespace, then
    /// by namespace and name, each by UTF-16 code units.
    fn order(&self) -> (Vec<u16>, Vec<u16>) {
        (units(self.namespace.url()), units(self.local.as_str()))
    }

    /// Reports whether an attribute is a custom data attribute.
    fn is_data(&self) -> bool {
        self.namespace == Namespace::None && self.local.as_str().starts_with("data-")
    }
}

/// Returns the UTF-16 code units of a text.
fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// An element that is allowed, and which attributes it may have.
#[derive(Clone, Debug, PartialEq)]
pub struct Allowed {
    /// The element.
    pub name: Name,
    /// Attributes only it may have.
    pub attributes: Option<Vec<Name>>,
    /// Attributes only it may not have.
    pub remove_attributes: Option<Vec<Name>>,
}

/// What happens to an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// It stays.
    Keep,
    /// It goes with everything inside.
    Remove,
    /// It goes, but what is inside stays.
    Unwrap,
}

/// Which elements, attributes and other nodes markup may contain. Of a list of
/// what is allowed and one of what is not only one can be there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sanitizer {
    /// The elements that are allowed.
    pub elements: Option<Vec<Allowed>>,
    /// The elements that are not.
    pub remove_elements: Option<Vec<Name>>,
    /// The elements only the contents of which are.
    pub unwrap_elements: Option<Vec<Name>>,
    /// The targets of processing instructions that are allowed.
    pub instructions: Option<Vec<Atom>>,
    /// The targets of those that are not.
    pub remove_instructions: Option<Vec<Atom>>,
    /// The attributes every element may have.
    pub attributes: Option<Vec<Name>>,
    /// The attributes none may have.
    pub remove_attributes: Option<Vec<Name>>,
    /// Whether comments are allowed.
    pub comments: Option<bool>,
    /// Whether custom data attributes are.
    pub data_attributes: Option<bool>,
    /// Whether addresses may be programs.
    pub script_urls: Option<bool>,
}

/// The HTML elements that are safe and the attributes only they have.
const HTML_SAFE: &str = "a href hreflang type;abbr;address;article;aside;b;bdi;bdo;\
blockquote cite;body;br;caption;cite;code;col span;colgroup span;data value;dd;del cite datetime;dfn;\
div;dl;dt;em;figcaption;figure;footer;h1;h2;h3;h4;h5;h6;head;header;hgroup;hr;html;i;\
ins cite datetime;kbd;li value;main;mark;menu;nav;ol reversed start type;p;pre;q;rp;rt;ruby;s;samp;\
search;section;small;span;strong;sub;sup;table;tbody;td colspan headers rowspan;tfoot;\
th abbr colspan headers rowspan scope;thead;time datetime;title;tr;u;ul;var;wbr";

/// The MathML elements that are safe and the attributes only they have.
const MATHML_SAFE: &str = "a href hreflang type;math;merror;mfrac;mi;mmultiscripts;mn;\
mo fence form largeop lspace maxsize minsize movablelimits rspace separator stretchy symmetric;\
mover accent;mpadded depth height lspace voffset width;mphantom;mprescripts;mroot;mrow;ms;\
mspace depth height width;msqrt;mstyle;msub;msubsup;msup;mtable;mtd columnspan rowspan;mtext;mtr;\
munder accentunder;munderover accent accentunder;semantics";

/// The SVG elements that are safe and the attributes only they have.
const SVG_SAFE: &str = "a href hreflang type;circle cx cy pathLength r;defs;desc;\
ellipse cx cy pathLength rx ry;foreignObject height width x y;g;line pathLength x1 x2 y1 y2;\
marker markerHeight markerUnits markerWidth orient preserveAspectRatio refX refY viewBox;metadata;\
path d pathLength;polygon pathLength points;polyline pathLength points;\
rect height pathLength rx ry width x y;svg height preserveAspectRatio viewBox width x y;\
text dx dy lengthAdjust rotate textLength x y;\
textPath lengthAdjust method path side spacing startOffset textLength;title;\
tspan dx dy lengthAdjust rotate textLength x y";

/// The attributes that are safe on every element.
const SAFE_ATTRIBUTES: &str = "alignment-baseline baseline-shift clip-path clip-rule color \
color-interpolation cursor dir direction display displaystyle dominant-baseline fill fill-opacity \
fill-rule font-family font-size font-size-adjust font-stretch font-style font-variant font-weight \
lang letter-spacing marker-end marker-mid marker-start mathbackground mathcolor mathsize opacity \
paint-order pointer-events scriptlevel shape-rendering stop-color stop-opacity stroke \
stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit \
stroke-opacity stroke-width text-anchor text-decoration text-overflow text-rendering title \
transform transform-origin unicode-bidi vector-effect visibility white-space word-spacing \
writing-mode";

/// The elements that can run programs.
const UNSAFE: [(&str, Namespace); 8] = [
    ("base", Namespace::Html),
    ("embed", Namespace::Html),
    ("frame", Namespace::Html),
    ("iframe", Namespace::Html),
    ("object", Namespace::Html),
    ("script", Namespace::Html),
    ("script", Namespace::Svg),
    ("use", Namespace::Svg),
];

/// Returns the attributes without a namespace that a list names.
fn attributes_in(list: &str) -> Vec<Name> {
    list.split_ascii_whitespace()
        .map(|local| Name::new(local, Namespace::None))
        .collect()
}

/// Reads one of the lists of safe elements.
fn safe_in(list: &str, namespace: Namespace) -> impl Iterator<Item = Allowed> {
    list.split(';').map(move |entry| {
        let (local, own) = entry.split_once(' ').unwrap_or((entry, ""));
        Allowed {
            name: Name::new(local, namespace),
            attributes: Some(attributes_in(own)),
            remove_attributes: None,
        }
    })
}

/// Reports whether an address is a program.
fn is_script_url(value: &str) -> bool {
    let start = value.trim_start_matches(|at: char| at <= ' ');
    let mut letters = start.chars().filter(|at| !matches!(at, '\t' | '\n' | '\r'));
    "javascript:".chars().all(|wanted| {
        letters
            .next()
            .is_some_and(|at| at.eq_ignore_ascii_case(&wanted))
    })
}

/// Reports whether an element cannot be replaced by what is inside, since that
/// would change what the rest means.
fn is_fixed(element: &Name) -> bool {
    match element.namespace {
        Namespace::Html => element.local == name::html,
        Namespace::Svg => element.local == name::svg,
        Namespace::MathMl => element.local == name::math,
        _ => false,
    }
}

/// Reports whether an attribute of an element is an address that is opened.
fn navigates(element: Name, attribute: Name) -> bool {
    let is_link = attribute.local == name::href;
    let is_plain = attribute.namespace == Namespace::None;
    let is_any = is_plain || attribute.namespace == Namespace::XLink;
    match element.namespace {
        Namespace::Html if is_plain => matches!(
            (element.local.as_str(), attribute.local.as_str()),
            ("a" | "area", "href") | ("button" | "input", "formaction") | ("form", "action")
        ),
        Namespace::Svg => is_link && is_any && element.local == name::a,
        Namespace::MathMl => is_link && is_any,
        _ => false,
    }
}

/// Reports whether an attribute names what an animation changes and that is an
/// address.
fn animates_url(element: Name, attribute: Name, value: &str) -> bool {
    element.namespace == Namespace::Svg
        && attribute.namespace == Namespace::None
        && matches!(
            element.local.as_str(),
            "animate" | "animateTransform" | "set"
        )
        && attribute.local.as_str() == "attributeName"
        && matches!(value, "href" | "xlink:href")
}

/// Reports whether something is in a list twice.
fn repeats<T: Copy + Eq + std::hash::Hash>(list: &[T]) -> bool {
    let mut seen = FastSet::default();
    !list.iter().all(|one| seen.insert(*one))
}

/// Reports whether two lists have something in common.
fn meet(one: &[Name], other: &[Name]) -> bool {
    let known: FastSet<Name> = one.iter().copied().collect();
    other.iter().any(|name| known.contains(name))
}

/// Takes something out of a list. Reports whether it was there.
fn take<T: PartialEq>(list: &mut Option<Vec<T>>, wanted: &T) -> bool {
    let Some(list) = list else { return false };
    let before = list.len();
    list.retain(|one| one != wanted);
    list.len() != before
}

/// Reports whether a list that may be missing has something.
fn has<T: PartialEq>(list: &Option<Vec<T>>, wanted: &T) -> bool {
    list.as_ref().is_some_and(|list| list.contains(wanted))
}

/// Returns a list that may be missing.
fn all(list: &Option<Vec<Name>>) -> &[Name] {
    list.as_deref().unwrap_or_default()
}

/// Returns a list without repetitions of those that are to stay.
fn distinct(list: Vec<Name>, stays: impl Fn(&Name) -> bool) -> Vec<Name> {
    let mut seen = FastSet::default();
    list.into_iter()
        .filter(|name| seen.insert(*name) && stays(name))
        .collect()
}

impl Sanitizer {
    /// Returns the configuration that is used if there is no other: all that
    /// is known to be safe.
    pub fn safe() -> Self {
        let elements = safe_in(HTML_SAFE, Namespace::Html)
            .chain(safe_in(MATHML_SAFE, Namespace::MathMl))
            .chain(safe_in(SVG_SAFE, Namespace::Svg));
        Sanitizer {
            elements: Some(elements.collect()),
            instructions: Some(Vec::new()),
            attributes: Some(attributes_in(SAFE_ATTRIBUTES)),
            comments: Some(false),
            data_attributes: Some(false),
            script_urls: Some(false),
            ..Sanitizer::default()
        }
    }

    /// Fills in what a configuration does not say, which allows it if
    /// `permits` is set.
    pub fn complete(&mut self, permits: bool) {
        if self.elements.is_none() {
            self.remove_elements.get_or_insert_default();
        }
        if self.attributes.is_none() {
            self.remove_attributes.get_or_insert_default();
        } else {
            self.data_attributes.get_or_insert(permits);
        }
        if self.instructions.is_none() && self.remove_instructions.is_none() {
            match permits {
                true => self.remove_instructions = Some(Vec::new()),
                false => self.instructions = Some(Vec::new()),
            }
        }
        for own in self.elements.iter_mut().flatten() {
            if own.attributes.is_none() {
                own.remove_attributes.get_or_insert_default();
            }
        }
        self.comments.get_or_insert(permits);
        self.script_urls.get_or_insert(permits);
    }

    /// Reports whether a complete configuration contradicts and repeats
    /// nothing.
    pub fn is_valid(&self) -> bool {
        if self.elements.is_some() && self.remove_elements.is_some()
            || self.instructions.is_some() && self.remove_instructions.is_some()
            || self.attributes.is_some() && self.remove_attributes.is_some()
        {
            return false;
        }
        let rules = self.elements.as_deref().unwrap_or_default();
        let mut named: Vec<Name> = rules.iter().map(|own| own.name).collect();
        named.extend(all(&self.remove_elements));
        let unwrapped = all(&self.unwrap_elements);
        if repeats(&named)
            || repeats(unwrapped)
            || unwrapped.iter().any(is_fixed)
            || meet(&named, unwrapped)
            || repeats(self.instructions.as_deref().unwrap_or_default())
            || repeats(self.remove_instructions.as_deref().unwrap_or_default())
            || repeats(all(&self.attributes))
            || repeats(all(&self.remove_attributes))
        {
            return false;
        }
        let is_list = self.attributes.is_some();
        let is_data = self.data_attributes == Some(true);
        if !is_list && self.data_attributes.is_some()
            || is_data && all(&self.attributes).iter().any(Name::is_data)
        {
            return false;
        }
        let shared = if is_list {
            &self.attributes
        } else {
            &self.remove_attributes
        };
        let shared: FastSet<Name> = all(shared).iter().copied().collect();
        rules.iter().all(|own| {
            let (more, fewer) = (all(&own.attributes), all(&own.remove_attributes));
            let is_fitting = if is_list {
                fewer.iter().all(|name| shared.contains(name))
                    && !(is_data && more.iter().any(Name::is_data))
            } else {
                !(own.attributes.is_some() && own.remove_attributes.is_some())
                    && !fewer.iter().any(|name| shared.contains(name))
            };
            is_fitting
                && !repeats(more)
                && !repeats(fewer)
                && !more.iter().any(|name| shared.contains(name))
        })
    }

    /// Sorts all lists, the way programs get to see them.
    pub fn sort(&mut self) {
        for own in self.elements.iter_mut().flatten() {
            for list in [&mut own.attributes, &mut own.remove_attributes] {
                list.iter_mut()
                    .for_each(|list| list.sort_by_cached_key(Name::order));
            }
        }
        if let Some(list) = &mut self.elements {
            list.sort_by_cached_key(|own| own.name.order());
        }
        for list in [
            &mut self.remove_elements,
            &mut self.unwrap_elements,
            &mut self.attributes,
            &mut self.remove_attributes,
        ] {
            list.iter_mut()
                .for_each(|list| list.sort_by_cached_key(Name::order));
        }
        for list in [&mut self.instructions, &mut self.remove_instructions] {
            list.iter_mut()
                .for_each(|list| list.sort_by_cached_key(|target| units(target.as_str())));
        }
    }

    /// Allows an element. Reports whether that changes something.
    pub fn allow_element(&mut self, mut element: Allowed) -> bool {
        if self.elements.is_none() {
            if element.attributes.is_some() || !all(&element.remove_attributes).is_empty() {
                return false;
            }
            let is_changed = take(&mut self.unwrap_elements, &element.name);
            return take(&mut self.remove_elements, &element.name) || is_changed;
        }
        let is_changed = take(&mut self.unwrap_elements, &element.name);
        let (more, fewer) = (element.attributes.take(), element.remove_attributes.take());
        if self.attributes.is_some() {
            let shared = all(&self.attributes);
            let is_data = self.data_attributes == Some(true);
            element.attributes = more.map(|list| {
                distinct(list, |name| {
                    !shared.contains(name) && !(is_data && name.is_data())
                })
            });
            element.remove_attributes =
                fewer.map(|list| distinct(list, |name| shared.contains(name)));
        } else {
            let shared = all(&self.remove_attributes);
            element.remove_attributes = match &more {
                Some(_) => None,
                None => fewer
                    .clone()
                    .map(|list| distinct(list, |name| !shared.contains(name))),
            };
            element.attributes = more
                .map(|list| distinct(list, |name| !has(&fewer, name) && !shared.contains(name)));
        }
        let rules = self.elements.get_or_insert_default();
        match rules.iter_mut().find(|own| own.name == element.name) {
            Some(own) if *own == element => is_changed,
            Some(own) => {
                *own = element;
                true
            }
            None => {
                rules.push(element);
                true
            }
        }
    }

    /// Takes an element out of those that are allowed. Reports whether it was
    /// there.
    fn drop_rule(&mut self, element: Name) -> bool {
        let Some(rules) = &mut self.elements else {
            return false;
        };
        let before = rules.len();
        rules.retain(|own| own.name != element);
        rules.len() != before
    }

    /// Forbids an element. Reports whether that changes something.
    pub fn remove_element(&mut self, element: Name) -> bool {
        let is_changed = take(&mut self.unwrap_elements, &element);
        if self.elements.is_some() {
            return self.drop_rule(element) || is_changed;
        }
        let removed = self.remove_elements.get_or_insert_default();
        if removed.contains(&element) {
            return is_changed;
        }
        removed.push(element);
        true
    }

    /// Forbids an element, but not what is inside. Reports whether that
    /// changes something.
    pub fn unwrap_element(&mut self, element: Name) -> bool {
        if is_fixed(&element) {
            return false;
        }
        let was_allowed = self.drop_rule(element);
        let was_removed = take(&mut self.remove_elements, &element);
        let unwrapped = self.unwrap_elements.get_or_insert_default();
        if unwrapped.contains(&element) {
            return was_allowed || was_removed;
        }
        unwrapped.push(element);
        true
    }

    /// Allows an attribute on all elements. Reports whether that changes
    /// something.
    pub fn allow_attribute(&mut self, attribute: Name) -> bool {
        let Some(shared) = &mut self.attributes else {
            return take(&mut self.remove_attributes, &attribute);
        };
        let is_data = self.data_attributes == Some(true) && attribute.is_data();
        if is_data || shared.contains(&attribute) {
            return false;
        }
        shared.push(attribute);
        for own in self.elements.iter_mut().flatten() {
            take(&mut own.attributes, &attribute);
        }
        true
    }

    /// Forbids an attribute on all elements. Reports whether that changes
    /// something.
    pub fn remove_attribute(&mut self, attribute: Name) -> bool {
        let mut is_changed = take(&mut self.attributes, &attribute);
        if self.attributes.is_none() {
            let removed = self.remove_attributes.get_or_insert_default();
            if removed.contains(&attribute) {
                return false;
            }
            removed.push(attribute);
            is_changed = true;
        }
        for own in self.elements.iter_mut().flatten() {
            is_changed |= take(&mut own.attributes, &attribute);
            take(&mut own.remove_attributes, &attribute);
        }
        is_changed
    }

    /// Allows or forbids comments. Reports whether that changes something.
    pub fn set_comments(&mut self, allows: bool) -> bool {
        self.comments.replace(allows) != Some(allows)
    }

    /// Allows or forbids addresses that are programs. Reports whether that
    /// changes something.
    pub fn set_script_urls(&mut self, allows: bool) -> bool {
        self.script_urls.replace(allows) != Some(allows)
    }

    /// Allows or forbids custom data attributes. Reports whether that changes
    /// something.
    pub fn set_data_attributes(&mut self, allows: bool) -> bool {
        let Some(shared) = &mut self.attributes else {
            return false;
        };
        if self.data_attributes == Some(allows) {
            return false;
        }
        if allows {
            shared.retain(|name| !name.is_data());
            for list in self.elements.iter_mut().flatten() {
                let own = list.attributes.iter_mut();
                own.for_each(|list| list.retain(|name| !name.is_data()));
            }
        }
        self.data_attributes = Some(allows);
        true
    }

    /// Allows processing instructions with a target. Reports whether that
    /// changes something.
    pub fn allow_instruction(&mut self, target: Atom) -> bool {
        let Some(allowed) = &mut self.instructions else {
            return take(&mut self.remove_instructions, &target);
        };
        let is_new = !allowed.contains(&target);
        if is_new {
            allowed.push(target);
        }
        is_new
    }

    /// Forbids processing instructions with a target. Reports whether that
    /// changes something.
    pub fn remove_instruction(&mut self, target: Atom) -> bool {
        if self.instructions.is_some() {
            return take(&mut self.instructions, &target);
        }
        let removed = self.remove_instructions.get_or_insert_default();
        let is_new = !removed.contains(&target);
        if is_new {
            removed.push(target);
        }
        is_new
    }

    /// Forbids all that can run programs, given the names of the attributes
    /// that handle events. Reports whether that changes something.
    pub fn remove_unsafe(&mut self, handlers: &[Atom]) -> bool {
        let mut is_changed = false;
        for (local, namespace) in UNSAFE {
            is_changed |= self.remove_element(Name::new(local, namespace));
        }
        for local in handlers {
            is_changed |= self.remove_attribute(Name::new(*local, Namespace::None));
        }
        if self.script_urls == Some(true) {
            self.script_urls = Some(false);
            is_changed = true;
        }
        is_changed
    }

    /// Returns what happens to an element.
    pub fn action(&self, element: Name) -> Action {
        if has(&self.unwrap_elements, &element) {
            return Action::Unwrap;
        }
        let is_kept = match &self.elements {
            Some(rules) => rules.iter().any(|own| own.name == element),
            None => !has(&self.remove_elements, &element),
        };
        if is_kept {
            Action::Keep
        } else {
            Action::Remove
        }
    }

    /// Reports whether comments stay.
    pub fn allows_comments(&self) -> bool {
        self.comments == Some(true)
    }

    /// Reports whether a processing instruction with a target stays.
    pub fn allows_instruction(&self, target: Atom) -> bool {
        match &self.instructions {
            Some(allowed) => allowed.contains(&target),
            None => !has(&self.remove_instructions, &target),
        }
    }

    /// Reports whether an attribute of an element stays.
    pub fn allows_attribute(&self, element: Name, attribute: Name, value: &str) -> bool {
        let rules = self.elements.as_deref().unwrap_or_default();
        let own = rules.iter().find(|own| own.name == element);
        if own.is_some_and(|own| has(&own.remove_attributes, &attribute)) {
            return false;
        }
        let more = own.and_then(|own| own.attributes.as_ref());
        let is_named = more.is_some_and(|list| list.contains(&attribute));
        let is_allowed = match &self.attributes {
            Some(shared) => {
                is_named
                    || shared.contains(&attribute)
                    || self.data_attributes == Some(true) && attribute.is_data()
            }
            None => (is_named || more.is_none()) && !has(&self.remove_attributes, &attribute),
        };
        is_allowed
            && (self.script_urls == Some(true)
                || !(navigates(element, attribute) && is_script_url(value)
                    || animates_url(element, attribute, value)))
    }
}
