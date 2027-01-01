//! The pseudo-elements a view transition is shown with, as styles and layout
//! see them.

use crate::block::LazyBlock;
use crate::cascade::PseudoKey;
use crate::sheet::Rule;
use dom::{Atom, FastMap, NodeRef};
use std::rc::Rc;

/// What a pseudo-element of a view transition is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Part {
    /// `::view-transition`, which holds all others.
    Whole,
    /// `::view-transition-group()`
    Group,
    /// `::view-transition-group-children()`
    Children,
    /// `::view-transition-image-pair()`
    Pair,
    /// `::view-transition-old()`
    Old,
    /// `::view-transition-new()`
    New,
}

impl Part {
    /// All of them.
    pub const ALL: [Part; 6] = [
        Part::Whole,
        Part::Group,
        Part::Children,
        Part::Pair,
        Part::Old,
        Part::New,
    ];

    /// Returns the name of the pseudo-element.
    pub fn name(self) -> &'static str {
        match self {
            Part::Whole => "view-transition",
            Part::Group => "view-transition-group",
            Part::Children => "view-transition-group-children",
            Part::Pair => "view-transition-image-pair",
            Part::Old => "view-transition-old",
            Part::New => "view-transition-new",
        }
    }

    /// Returns the one with a name, unless that stands without an argument.
    pub fn with_argument(name: &str) -> Option<Part> {
        let mut parts = Part::ALL.into_iter().skip(1);
        parts.find(|part| part.name() == name)
    }
}

/// Which groups of a view transition a pseudo-element is for.
#[derive(Clone, PartialEq, Debug)]
pub struct PartTest {
    /// The name, or nothing for all.
    pub name: Option<Atom>,
    /// Whether `*` is written.
    pub has_star: bool,
    /// The classes that a group must have.
    pub classes: Box<[Atom]>,
}

impl PartTest {
    /// Reports whether it is for every group.
    pub fn is_universal(&self) -> bool {
        self.name.is_none() && self.classes.is_empty()
    }
}

/// An element or one of its pseudo-elements that has a name.
pub type Named = (NodeRef, Option<PseudoKey>);

/// Something with a name that takes part in a view transition.
#[derive(Clone, Debug)]
pub struct Group {
    /// The name.
    pub name: Atom,
    /// The classes.
    pub classes: Rc<[Atom]>,
    /// The number of the group it is nested in.
    pub around: Option<usize>,
    /// Whether other groups are nested in it.
    pub has_inner: bool,
    /// The size of the picture of it as it was.
    pub old: Option<(f64, f64)>,
    /// The size of the picture of it as it is.
    pub new: Option<(f64, f64)>,
    /// The element that has the name now.
    pub node: Option<Named>,
    /// The declarations for the group.
    pub block: Rc<LazyBlock>,
    /// The declarations for what holds the groups nested in it.
    pub inner_block: Rc<LazyBlock>,
    /// The keyframes of the group.
    pub keyframes: Option<Rc<Rule>>,
    /// The keyframes of what holds the groups nested in it.
    pub inner_keyframes: Option<Rc<Rule>>,
}

/// The view transition of an element while it is shown.
#[derive(Clone, Debug, Default)]
pub struct Parts {
    /// The groups, those behind others first. A group stands after the one it
    /// is nested in.
    pub groups: Vec<Group>,
    /// The numbers of the groups by their names.
    by_name: FastMap<Atom, usize>,
    /// All pseudo-elements in the order of their tree.
    pub all: Vec<(Part, Option<Atom>)>,
    /// The places of the pseudo-elements in that order.
    ranks: FastMap<(Part, Option<Atom>), usize>,
}

impl Parts {
    /// Makes them of groups in their order.
    pub fn new(groups: Vec<Group>) -> Parts {
        let numbered = groups.iter().enumerate();
        let by_name = numbered.map(|(at, group)| (group.name, at)).collect();
        let mut made = Parts {
            groups,
            by_name,
            ..Parts::default()
        };
        made.all = made.in_order();
        let numbered = made.all.iter().enumerate();
        made.ranks = numbered.map(|(at, part)| (*part, at)).collect();
        made
    }

    /// Returns the place of a pseudo-element in the order of their tree.
    pub fn rank(&self, part: Part, name: Option<Atom>) -> usize {
        self.ranks.get(&(part, name)).copied().unwrap_or(0)
    }

    /// Returns the number of the group with a name.
    pub fn find(&self, name: Atom) -> Option<usize> {
        self.by_name.get(&name).copied()
    }

    /// Reports whether a group has a pseudo-element.
    fn has_at(&self, part: Part, at: usize) -> bool {
        let group = &self.groups[at];
        match part {
            Part::Whole => false,
            Part::Group | Part::Pair => true,
            Part::Children => group.has_inner,
            Part::Old => group.old.is_some(),
            Part::New => group.new.is_some(),
        }
    }

    /// Reports whether a pseudo-element is the only one in what is around it.
    pub fn is_only(&self, part: Part, name: Option<Atom>) -> bool {
        let Some(at) = name.and_then(|name| self.find(name)) else {
            return false;
        };
        let group = &self.groups[at];
        match part {
            Part::Whole => false,
            Part::Group => {
                let around = group.around;
                let mut same = self.groups.iter().filter(|other| other.around == around);
                same.nth(1).is_none()
            }
            Part::Pair | Part::Children => !group.has_inner,
            Part::Old => group.new.is_none(),
            Part::New => group.old.is_none(),
        }
    }

    /// Returns all pseudo-elements in the order of their tree.
    fn in_order(&self) -> Vec<(Part, Option<Atom>)> {
        let mut inner: Vec<Vec<usize>> = vec![Vec::new(); self.groups.len()];
        let mut open: Vec<usize> = Vec::new();
        for (at, group) in self.groups.iter().enumerate() {
            match group.around {
                Some(around) => inner[around].push(at),
                None => open.push(at),
            }
        }
        open.reverse();
        let mut found = vec![(Part::Whole, None)];
        while let Some(at) = open.pop() {
            let name = Some(self.groups[at].name);
            for part in [
                Part::Group,
                Part::Pair,
                Part::Old,
                Part::New,
                Part::Children,
            ] {
                if self.has_at(part, at) {
                    found.push((part, name));
                }
            }
            open.extend(inner[at].iter().rev());
        }
        found
    }
}
