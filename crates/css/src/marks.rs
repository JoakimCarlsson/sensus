//! A quick test whether an element or those around it have what a selector
//! names. It says yes too often, but never no by mistake.

use crate::matching::in_quirks;
use crate::selector::{Combinator, Compound, Selector, Simple, State};
use dom::{Atom, NodeRef, name};

/// Returns what an id or class is looked up by: itself, or in small letters if
/// its case does not matter because the document `is_quirky`.
#[inline]
pub fn folded(name: Atom, is_quirky: bool) -> Atom {
    if is_quirky { name.to_lowercase() } else { name }
}

/// Two of 256 bits for each name, id, class and attribute, one in each half.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Marks([u128; 2]);

impl Marks {
    /// Adds a name. `kind` keeps ids, classes, elements and attributes apart.
    #[inline]
    fn add(&mut self, kind: u32, name: Atom) {
        let mixed = (name.number() ^ kind << 28).wrapping_mul(0x9e37_79b1);
        self.0[0] |= 1 << (mixed >> 25);
        self.0[1] |= 1 << (mixed >> 18 & 127);
    }

    /// Returns both.
    #[inline]
    #[must_use]
    pub fn and(self, other: Marks) -> Marks {
        Marks([self.0[0] | other.0[0], self.0[1] | other.0[1]])
    }

    /// Reports whether all of `wanted` are there.
    #[inline]
    pub fn have(self, wanted: Marks) -> bool {
        (wanted.0[0] & !self.0[0]) | (wanted.0[1] & !self.0[1]) == 0
    }

    /// Returns a number that is most often another one for other marks.
    #[inline]
    pub fn digest(self) -> u64 {
        let [one, other] = self.0;
        let mix = |all: u64, part: u128| {
            let all = (all.rotate_left(5) ^ part as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
            (all.rotate_left(5) ^ (part >> 64) as u64).wrapping_mul(0x517c_c1b7_2722_0a95)
        };
        mix(mix(0, one), other)
    }

    /// Returns what an element has.
    pub fn of(node: NodeRef) -> Marks {
        let marks = Marks::without_id(node);
        match node.as_element() {
            Some(element) => marks.with_id(folded(element.id(), in_quirks(node))),
            None => marks,
        }
    }

    /// Adds an id, unless it is empty.
    #[inline]
    #[must_use]
    pub fn with_id(mut self, id: Atom) -> Marks {
        if !id.is_empty() {
            self.add(1, id);
        }
        self
    }

    /// Returns what an element has apart from its id.
    pub fn without_id(node: NodeRef) -> Marks {
        let mut marks = Marks::default();
        let Some(element) = node.as_element() else {
            return marks;
        };
        marks.add(0, element.local);
        let is_quirky = in_quirks(node);
        for class in element.classes().iter() {
            marks.add(2, folded(*class, is_quirky));
        }
        for attribute in element.attributes().iter() {
            marks.add(3, attribute.local);
        }
        marks
    }

    /// Calls a function with the ids an element must have to pass a compound.
    pub fn each_id(compound: &Compound, visit: &mut dyn FnMut(Atom)) {
        for simple in &compound.0 {
            match simple {
                Simple::Id(id) => visit(*id),
                Simple::Is(list) | Simple::Where(list) | Simple::Parent(list) => {
                    if let [only] = &list.0[..] {
                        Marks::each_id(&only.parts[0].0, visit);
                    }
                }
                _ => {}
            }
        }
    }

    /// Adds what an element must have to pass a compound. If `is_quirky`, the
    /// case of ids and classes does not matter.
    fn require(&mut self, compound: &Compound, is_quirky: bool) {
        for simple in &compound.0 {
            match simple {
                Simple::Name(_, name) if name.exact == name.lower => self.add(0, name.lower),
                Simple::Id(id) => self.add(1, folded(*id, is_quirky)),
                Simple::Class(class) => self.add(2, folded(*class, is_quirky)),
                Simple::Attribute(test) if test.name.exact == test.name.lower => {
                    self.add(3, test.name.lower);
                }
                Simple::State(State::Link | State::AnyLink) => self.add(3, name::href),
                Simple::Is(list) | Simple::Where(list) | Simple::Parent(list) => {
                    if let [only] = &list.0[..] {
                        self.require(&only.parts[0].0, is_quirky);
                    }
                }
                _ => {}
            }
        }
    }

    /// Returns what a selector needs of an element and of those around it.
    pub fn wanted(selector: &Selector, is_quirky: bool) -> (Marks, Marks) {
        let (mut own, mut around) = (Marks::default(), Marks::default());
        own.require(&selector.parts[0].0, is_quirky);
        for pair in selector.parts.windows(2) {
            if matches!(pair[0].1, Combinator::Descendant | Combinator::Child) {
                around.require(&pair[1].0, is_quirky);
            }
        }
        (own, around)
    }
}
