//! Properties by number and what is known about them.

use crate::generated::{ALIASES, BOUNDS, GROUPS, LOGICAL, LONGHANDS, PROPERTIES};
use crate::grammar::{self, Node};
use crate::value::Value;
use dom::FastMap;
use std::fmt;
use std::sync::OnceLock;

/// A property.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Property(pub u16);

/// What the standards say about a property.
pub struct Definition {
    /// The name.
    pub name: &'static str,
    /// Whether elements take the value of their parents.
    pub is_inherited: bool,
    /// The value without any declaration.
    pub initial: &'static str,
    /// What values look like.
    pub syntax: &'static str,
    /// The properties a shorthand sets.
    pub longhands: &'static [Property],
}

/// How the lines and letters of a text run.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Flow {
    /// Whether lines are vertical.
    pub is_vertical: bool,
    /// Whether vertical lines follow each other from right to left.
    pub is_flipped: bool,
    /// Whether text starts at the right or, in vertical lines, at the bottom.
    pub is_reversed: bool,
}

impl Flow {
    /// Returns which side one of block start, block end, inline start and
    /// inline end is: 0 for the top, then clockwise.
    pub fn side(self, part: u8) -> usize {
        let [first, second] = if self.is_vertical {
            [if self.is_flipped { 1 } else { 3 }, 0]
        } else {
            [0, 3]
        };
        let is_end = part % 2 == 1;
        if part < 2 {
            return if is_end { (first + 2) % 4 } else { first };
        }
        if is_end == self.is_reversed {
            second
        } else {
            (second + 2) % 4
        }
    }
}

/// Returns the names of all properties with their numbers.
fn names() -> &'static FastMap<&'static str, Property> {
    static NAMES: OnceLock<FastMap<&str, Property>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let all = PROPERTIES.iter().enumerate();
        let all = all.map(|(number, property)| (property.name, Property(number as u16)));
        all.chain(ALIASES.iter().copied()).collect()
    })
}

/// Returns where a property stands in the list of those that depend on the
/// direction of text, plus 1.
fn logical_places() -> &'static [u8] {
    static PLACES: OnceLock<Vec<u8>> = OnceLock::new();
    PLACES.get_or_init(|| {
        let mut places = vec![0; PROPERTIES.len()];
        for (place, (property, ..)) in LOGICAL.iter().enumerate() {
            places[property.0 as usize] = place as u8 + 1;
        }
        places
    })
}

impl Property {
    /// Returns the property with a name in small letters.
    pub fn find(name: &str) -> Option<Property> {
        names().get(name).copied()
    }

    /// Returns all properties that are no shorthands.
    pub fn longs() -> impl Iterator<Item = Property> {
        (0..LONGHANDS as u16).map(Property)
    }

    /// Returns all properties.
    pub fn all() -> impl Iterator<Item = Property> {
        (0..PROPERTIES.len() as u16).map(Property)
    }

    /// Returns what the standards say about it.
    #[inline]
    pub fn definition(self) -> &'static Definition {
        &PROPERTIES[self.0 as usize]
    }

    /// Returns the name.
    pub fn name(self) -> &'static str {
        self.definition().name
    }

    /// Reports whether elements take the value of their parents.
    #[inline]
    pub fn is_inherited(self) -> bool {
        self.0 < BOUNDS[3] as u16
    }

    /// Reports whether it only sets others.
    #[inline]
    pub fn is_shorthand(self) -> bool {
        self.0 as usize >= LONGHANDS
    }

    /// Returns what a shorthand sets, or the property itself.
    pub fn longhands(&self) -> &[Property] {
        if self.is_shorthand() {
            self.definition().longhands
        } else {
            std::slice::from_ref(self)
        }
    }

    /// Returns the number of its group and its place there.
    #[inline]
    pub fn place(self) -> (usize, usize) {
        let number = self.0 as usize;
        let mut group = 0;
        while group + 1 < GROUPS && number >= BOUNDS[group + 1] {
            group += 1;
        }
        (group, number - BOUNDS[group])
    }

    /// Returns what values look like.
    pub fn grammar(self) -> &'static Node {
        static ALL: OnceLock<Vec<OnceLock<Node>>> = OnceLock::new();
        let all = ALL.get_or_init(|| PROPERTIES.iter().map(|_| OnceLock::new()).collect());
        all[self.0 as usize].get_or_init(|| grammar::read(self.definition().syntax))
    }

    /// Returns the value without any declaration.
    ///
    /// # Panics
    ///
    /// Panics for shorthands.
    pub fn initial(self) -> Value {
        thread_local! {
            static ALL: Vec<std::cell::OnceCell<Value>> =
                (0..LONGHANDS).map(|_| std::cell::OnceCell::new()).collect();
        }
        ALL.with(|all| {
            let value = all[self.0 as usize].get_or_init(|| {
                let text = self.definition().initial;
                crate::parse::parse_longhand(self, text)
                    .unwrap_or_else(|| panic!("the initial value of {self:?} is not valid: {text}"))
            });
            value.clone()
        })
    }

    /// Reports whether it depends on the direction of text.
    pub fn is_logical(self) -> bool {
        logical_places()[self.0 as usize] != 0
    }

    /// Returns the property it stands for where text runs in a certain way.
    pub fn physical(self, flow: Flow) -> Property {
        let place = logical_places()[self.0 as usize];
        if place == 0 {
            return self;
        }
        let (_, part, ways) = &LOGICAL[place as usize - 1];
        match part {
            0..4 => ways[flow.side(*part)],
            4 => ways[usize::from(!flow.is_vertical)],
            5 => ways[usize::from(flow.is_vertical)],
            _ => {
                let block = flow.side((part - 6) / 2);
                let inline = flow.side(2 + (part - 6) % 2);
                let has = |side| block == side || inline == side;
                ways[match (has(0), has(3)) {
                    (true, true) => 0,
                    (true, false) => 1,
                    (false, false) => 2,
                    (false, true) => 3,
                }]
            }
        }
    }
}

impl fmt::Debug for Property {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
