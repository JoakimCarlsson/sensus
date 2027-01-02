//! Shapes: which properties an object has and where their values are.

use crate::object::Obj;
use crate::symbol::Key;
use gc::{Gc, Heap, Marker, Trace, Weak};
use std::cell::{Cell, RefCell};

/// What can be done with a property.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Attributes(u8);

impl Attributes {
    /// The value can be changed.
    pub const WRITABLE: Attributes = Attributes(1);
    /// Loops over the object see it.
    pub const ENUMERABLE: Attributes = Attributes(2);
    /// It can be deleted and its attributes changed.
    pub const CONFIGURABLE: Attributes = Attributes(4);
    /// The value is a getter and setter.
    pub const ACCESSOR: Attributes = Attributes(8);
    /// None of them.
    pub const NONE: Attributes = Attributes(0);
    /// Those of properties made by assignment.
    pub const ALL: Attributes = Attributes(7);
    /// Those of most properties of the standard library.
    pub const HIDDEN: Attributes = Attributes(5);

    /// Returns the attributes in either set.
    #[inline(always)]
    pub const fn with(self, other: Attributes) -> Attributes {
        Attributes(self.0 | other.0)
    }

    /// Returns the attributes that are not in the other set.
    #[inline(always)]
    pub const fn without(self, other: Attributes) -> Attributes {
        Attributes(self.0 & !other.0)
    }

    /// Returns the attributes with others set or not.
    pub const fn set(self, other: Attributes, on: bool) -> Attributes {
        if on {
            self.with(other)
        } else {
            self.without(other)
        }
    }

    /// Reports whether all attributes of the other set are in this one.
    #[inline(always)]
    pub const fn has(self, other: Attributes) -> bool {
        self.0 & other.0 == other.0
    }

    /// Reports whether the value can be changed.
    #[inline(always)]
    pub const fn is_writable(self) -> bool {
        self.has(Self::WRITABLE)
    }

    /// Reports whether loops see the property.
    #[inline(always)]
    pub const fn is_enumerable(self) -> bool {
        self.has(Self::ENUMERABLE)
    }

    /// Reports whether the property can be deleted.
    #[inline(always)]
    pub const fn is_configurable(self) -> bool {
        self.has(Self::CONFIGURABLE)
    }

    /// Reports whether the value is a getter and setter.
    #[inline(always)]
    pub const fn is_accessor(self) -> bool {
        self.has(Self::ACCESSOR)
    }
}

/// Where a property is and what can be done with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place {
    /// Number of the slot.
    pub slot: u32,
    /// The attributes.
    pub attributes: Attributes,
}

/// A property of a shape.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// The key, or nothing if the property was deleted.
    key: Option<Key>,
    /// Where it is.
    place: Place,
}

/// Properties in the order they were added, with a hash table.
#[derive(Default)]
struct Table {
    /// The properties.
    entries: Vec<Entry>,
    /// Positions of entries plus one by hash. The size is a power of two.
    index: Vec<u32>,
    /// Number of properties that are not deleted.
    count: usize,
    /// Slots of deleted properties.
    free: Vec<u32>,
}

impl Table {
    /// Finds the entry of a key.
    #[inline]
    fn find(&self, key: Key) -> Option<usize> {
        if self.index.is_empty() {
            return None;
        }
        let mask = self.index.len() - 1;
        let mut at = key.hash() as usize & mask;
        loop {
            match self.index[at] {
                0 => return None,
                number => {
                    let entry = number as usize - 1;
                    if self.entries[entry].key == Some(key) {
                        return Some(entry);
                    }
                }
            }
            at = (at + 1) & mask;
        }
    }

    /// Adds a property that does not exist.
    fn add(&mut self, key: Key, place: Place) {
        if (self.entries.len() + 1) * 4 > self.index.len() * 3 {
            self.rebuild();
        }
        self.entries.push(Entry {
            key: Some(key),
            place,
        });
        self.count += 1;
        let number = self.entries.len() as u32;
        self.link(key, number);
    }

    /// Enters the position of a key.
    fn link(&mut self, key: Key, number: u32) {
        let mask = self.index.len() - 1;
        let mut at = key.hash() as usize & mask;
        while self.index[at] != 0 {
            at = (at + 1) & mask;
        }
        self.index[at] = number;
    }

    /// Drops deleted entries and makes room for more.
    fn rebuild(&mut self) {
        self.entries.retain(|entry| entry.key.is_some());
        let size = ((self.entries.len() + 1) * 2).next_power_of_two().max(16);
        self.index.clear();
        self.index.resize(size, 0);
        for at in 0..self.entries.len() {
            if let Some(key) = self.entries[at].key {
                self.link(key, at as u32 + 1);
            }
        }
    }

    /// Deletes a property.
    fn remove(&mut self, entry: usize) {
        self.free.push(self.entries[entry].place.slot);
        self.entries[entry].key = None;
        self.count -= 1;
    }
}

/// Shapes that differ from their parent by one more property.
enum Transitions {
    /// None yet.
    None,
    /// Only one.
    One(Gc<Shape>),
    /// Several.
    Many(Vec<Gc<Shape>>),
}

/// The layout objects share that got the same properties in the same order.
pub struct Shape {
    /// The prototype.
    pub proto: Option<Obj>,
    /// The shape without the last property.
    parent: Option<Gc<Shape>>,
    /// The last property.
    key: Option<Key>,
    /// Where the last property is.
    place: Place,
    /// Number of slots in use.
    slots: Cell<u32>,
    /// Whether the shape belongs to one object and changes with it.
    is_dictionary: bool,
    /// All properties, if they were looked up often or this is a dictionary.
    table: RefCell<Option<Box<Table>>>,
    /// Shapes with one more property.
    transitions: RefCell<Transitions>,
}

/// More properties than this are looked up with a table.
const SHORT: u32 = 6;
/// Objects with more properties get a shape of their own.
const LONG: u32 = 128;

impl Shape {
    /// Makes a shape without properties.
    pub fn new(heap: &Heap, proto: Option<Obj>) -> Gc<Shape> {
        heap.alloc(Shape {
            proto,
            parent: None,
            key: None,
            place: Place {
                slot: 0,
                attributes: Attributes::NONE,
            },
            slots: Cell::new(0),
            is_dictionary: false,
            table: RefCell::new(None),
            transitions: RefCell::new(Transitions::None),
        })
    }

    /// Makes a shape for one object only with the properties of another shape.
    pub fn dictionary(heap: &Heap, from: Gc<Shape>, proto: Option<Obj>) -> Gc<Shape> {
        let mut table = Table::default();
        from.each(|key, place| table.add(key, place));
        if let Some(old) = &*from.table.borrow() {
            table.free.clone_from(&old.free);
        }
        heap.add_external(table.entries.len() * 48);
        heap.alloc(Shape {
            proto,
            parent: None,
            key: None,
            place: from.place,
            slots: Cell::new(from.slots.get()),
            is_dictionary: true,
            table: RefCell::new(Some(Box::new(table))),
            transitions: RefCell::new(Transitions::None),
        })
    }

    /// Reports whether the shape belongs to one object only.
    #[inline(always)]
    pub fn is_dictionary(&self) -> bool {
        self.is_dictionary
    }

    /// Returns the number of slots in use.
    #[inline(always)]
    pub fn slot_count(&self) -> u32 {
        self.slots.get()
    }

    /// Finds a property.
    #[inline]
    pub fn find(&self, key: Key) -> Option<Place> {
        if let Some(table) = &*self.table.borrow() {
            return table.find(key).map(|entry| table.entries[entry].place);
        }
        if self.slots.get() > SHORT {
            return self.find_with_table(key);
        }
        let mut shape = self;
        loop {
            if shape.key? == key {
                return Some(shape.place);
            }
            shape = shape.parent.as_deref()?;
        }
    }

    /// Makes the table and finds a property in it.
    #[cold]
    #[inline(never)]
    fn find_with_table(&self, key: Key) -> Option<Place> {
        let mut table = Table::default();
        self.each(|key, place| table.add(key, place));
        let place = table.find(key).map(|entry| table.entries[entry].place);
        *self.table.borrow_mut() = Some(Box::new(table));
        place
    }

    /// Calls a function with each property in the order they were added.
    pub fn each(&self, mut visit: impl FnMut(Key, Place)) {
        if let Some(table) = &*self.table.borrow() {
            for entry in &table.entries {
                if let Some(key) = entry.key {
                    visit(key, entry.place);
                }
            }
            return;
        }
        let mut chain = Vec::with_capacity(self.slots.get() as usize);
        let mut shape = self;
        while let Some(key) = shape.key {
            chain.push((key, shape.place));
            match shape.parent.as_deref() {
                Some(parent) => shape = parent,
                None => break,
            }
        }
        for (key, place) in chain.into_iter().rev() {
            visit(key, place);
        }
    }

    /// Reports whether a test holds for every property.
    pub fn all(&self, test: impl Fn(Key, Attributes) -> bool) -> bool {
        if let Some(table) = &*self.table.borrow() {
            let mut entries = table.entries.iter();
            return entries.all(|own| own.key.is_none_or(|key| test(key, own.place.attributes)));
        }
        let mut shape = self;
        while let Some(key) = shape.key {
            if !test(key, shape.place.attributes) {
                return false;
            }
            match shape.parent.as_deref() {
                Some(parent) => shape = parent,
                None => break,
            }
        }
        true
    }

    /// Returns the number of properties.
    pub fn count(&self) -> usize {
        match &*self.table.borrow() {
            Some(table) => table.count,
            None => self.slots.get() as usize,
        }
    }

    /// Returns the shape with one more property, which must not exist. The new
    /// property gets the slot after the last one, or for a dictionary perhaps
    /// that of a deleted one.
    pub fn add(this: Gc<Shape>, heap: &Heap, key: Key, attributes: Attributes) -> (Gc<Shape>, u32) {
        if this.is_dictionary {
            return (this, this.add_to_dictionary(key, attributes));
        }
        let slot = this.slots.get();
        let fits = |next: &Gc<Shape>| next.key == Some(key) && next.place.attributes == attributes;
        match &*this.transitions.borrow() {
            Transitions::One(next) if fits(next) => return (*next, slot),
            Transitions::Many(list) => {
                if let Some(next) = list.iter().find(|next| fits(next)) {
                    return (*next, slot);
                }
            }
            _ => {}
        }
        if slot >= LONG {
            let shape = Self::dictionary(heap, this, this.proto);
            return (shape, shape.add_to_dictionary(key, attributes));
        }
        let place = Place { slot, attributes };
        let mut table = None;
        if slot > SHORT && matches!(&*this.transitions.borrow(), Transitions::None) {
            table = this.table.borrow_mut().take();
            if let Some(table) = &mut table {
                table.add(key, place);
            }
        }
        let next = heap.alloc(Shape {
            proto: this.proto,
            parent: Some(this),
            key: Some(key),
            place,
            slots: Cell::new(slot + 1),
            is_dictionary: false,
            table: RefCell::new(table),
            transitions: RefCell::new(Transitions::None),
        });
        let mut transitions = this.transitions.borrow_mut();
        match &mut *transitions {
            Transitions::None => *transitions = Transitions::One(next),
            Transitions::One(first) => *transitions = Transitions::Many(vec![*first, next]),
            Transitions::Many(list) => list.push(next),
        }
        (next, slot)
    }

    /// Adds a property to a dictionary and returns its slot.
    fn add_to_dictionary(&self, key: Key, attributes: Attributes) -> u32 {
        let mut table = self.table.borrow_mut();
        let table = table.get_or_insert_default();
        let slot = table.free.pop().unwrap_or_else(|| {
            let slot = self.slots.get();
            self.slots.set(slot + 1);
            slot
        });
        table.add(key, Place { slot, attributes });
        slot
    }

    /// Changes the attributes of a property of a dictionary.
    pub fn change(&self, key: Key, attributes: Attributes) {
        debug_assert!(self.is_dictionary);
        if let Some(table) = &mut *self.table.borrow_mut()
            && let Some(entry) = table.find(key)
        {
            table.entries[entry].place.attributes = attributes;
        }
    }

    /// Deletes a property of a dictionary.
    pub fn remove(&self, key: Key) {
        debug_assert!(self.is_dictionary);
        if let Some(table) = &mut *self.table.borrow_mut()
            && let Some(entry) = table.find(key)
        {
            table.remove(entry);
        }
    }
}

unsafe impl Trace for Shape {
    fn trace(&self, marker: &mut Marker) {
        self.proto.trace(marker);
        self.parent.trace(marker);
        self.key.trace(marker);
        if self.is_dictionary
            && let Some(table) = &*self.table.borrow()
        {
            for entry in &table.entries {
                entry.key.trace(marker);
            }
        }
        if !matches!(&*self.transitions.borrow(), Transitions::None) {
            marker.defer_weak(self);
        }
    }
}

impl Weak for Shape {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        let mut transitions = self.transitions.borrow_mut();
        match &mut *transitions {
            Transitions::One(next) if !marker.is_marked(*next) => *transitions = Transitions::None,
            Transitions::Many(list) => {
                list.retain(|next| marker.is_marked(*next));
                if list.is_empty() {
                    *transitions = Transitions::None;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Attributes, Shape};
    use crate::string::Chars;
    use crate::symbol::{Atoms, Key};
    use gc::{Gc, Heap};

    /// Returns some keys.
    fn keys(heap: &Heap, atoms: Gc<Atoms>, count: usize) -> Vec<Key> {
        let names = (0..count).map(|number| format!("k{number}"));
        names
            .map(|name| atoms.key_from_chars(heap, Chars::Latin1(name.as_bytes())))
            .collect()
    }

    #[test]
    fn same_properties_give_the_same_shape() {
        let heap = Heap::new();
        heap.pause(|| {
            let keys = keys(&heap, Atoms::new(&heap), 40);
            let root = Shape::new(&heap, None);
            let build = |keys: &[Key]| {
                keys.iter().fold(root, |shape, key| {
                    Shape::add(shape, &heap, *key, Attributes::ALL).0
                })
            };
            let shape = build(&keys);
            assert_eq!(shape, build(&keys));
            assert_ne!(shape, build(&keys[1..]));
            for (slot, key) in keys.iter().enumerate() {
                assert_eq!(shape.find(*key).map(|place| place.slot), Some(slot as u32));
            }
            assert_eq!(build(&keys[..3]).find(keys[3]), None);
            let mut seen = Vec::new();
            shape.each(|key, _| seen.push(key));
            assert_eq!(seen, keys);
        });
    }

    #[test]
    fn dictionaries_delete_and_reuse_slots() {
        let heap = Heap::new();
        heap.pause(|| {
            let keys = keys(&heap, Atoms::new(&heap), 300);
            let mut shape = Shape::new(&heap, None);
            for key in &keys[..200] {
                shape = Shape::add(shape, &heap, *key, Attributes::ALL).0;
            }
            assert!(shape.is_dictionary());
            shape.remove(keys[50]);
            assert_eq!(shape.find(keys[50]), None);
            assert_eq!(shape.count(), 199);
            let (same, slot) = Shape::add(shape, &heap, keys[250], Attributes::NONE);
            assert_eq!((same, slot), (shape, 50));
            shape.change(keys[3], Attributes::HIDDEN);
            assert_eq!(
                shape.find(keys[3]).map(|place| place.attributes),
                Some(Attributes::HIDDEN)
            );
        });
    }
}
