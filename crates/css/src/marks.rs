//! A quick test whether an element or those around it have what a selector
//! names. It says yes too often, but never no by mistake.

use crate::selector::{Combinator, Compound, Selector, Simple};
use dom::{Atom, NodeRef};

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

    /// Returns what an element has.
    pub fn of(node: NodeRef) -> Marks {
        let mut marks = Marks::default();
        let Some(element) = node.as_element() else {
            return marks;
        };
        marks.add(0, element.local);
        if !element.id().is_empty() {
            marks.add(1, element.id());
        }
        for class in element.classes().iter() {
            marks.add(2, *class);
        }
        for attribute in element.attributes().iter() {
            marks.add(3, attribute.local);
        }
        marks
    }

    /// Adds what an element must have to pass a compound. If `is_quirky`, the
    /// case of ids and classes does not matter, so they say nothing.
    fn require(&mut self, compound: &Compound, is_quirky: bool) {
        for simple in &compound.0 {
            match simple {
                Simple::Name(_, name) if name.exact == name.lower => self.add(0, name.lower),
                Simple::Id(id) if !is_quirky => self.add(1, *id),
                Simple::Class(class) if !is_quirky => self.add(2, *class),
                Simple::Attribute(test) if test.name.exact == test.name.lower => {
                    self.add(3, test.name.lower);
                }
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
