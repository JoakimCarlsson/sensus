//! Short ways for what programs do all the time. They are only taken where no
//! program can tell them from the long ones.

use super::{NativeData, Proto, Vm};
use crate::object::{ArrayData, Obj, Object};
use crate::shape::Attributes;
use crate::string::{JsStr, Str};
use crate::symbol::Key;
use crate::value::{Kind, Result, Type, Value};
use dom::FastMap;
use gc::{Marker, Trace};
use regex::Regex;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// How many lists of names are kept, a power of two.
const MOST_TRAILS: usize = 64;

/// The types `typeof` tells, by the number [`type_number`] gives them.
const TYPES: [&str; 8] = [
    "undefined",
    "object",
    "boolean",
    "number",
    "string",
    "symbol",
    "bigint",
    "function",
];

/// Returns the number of the type `typeof` tells for a value.
fn type_number(value: Value) -> usize {
    match value.type_of() {
        Type::Undefined => 0,
        Type::Null => 1,
        Type::Boolean => 2,
        Type::Number => 3,
        Type::String => 4,
        Type::Symbol => 5,
        Type::BigInt => 6,
        Type::Object if value.kind() == Some(Kind::Masked) => 0,
        Type::Object if value.as_object().is_some_and(|object| object.is_callable()) => 7,
        Type::Object => 1,
    }
}

/// The names loops see in objects of a shape.
struct Trail {
    /// The address of the shape.
    shape: usize,
    /// The state of all prototypes at that time.
    epoch: u32,
    /// The names.
    names: Rc<[Key]>,
}

/// What short ways need.
pub struct Quick {
    /// The strings of one character up to U+00FF that were needed so far.
    letters: Box<[Cell<Option<JsStr>>]>,
    /// The names of types that were needed so far, by their number.
    types: [Cell<Option<JsStr>>; TYPES.len()],
    /// An object whose first slot is `undefined`, for caches of properties that
    /// do not exist.
    nothing: Cell<Option<Obj>>,
    /// The latest names of loops by shape. They are forgotten rather than marked
    /// when the heap is collected.
    trails: RefCell<Vec<Option<Trail>>>,
    /// Compiled patterns by the addresses of the pattern and the flags, forgotten
    /// like the names.
    pub(crate) patterns: RefCell<FastMap<(usize, usize), Rc<Regex>>>,
    /// The state of all prototypes and the realm for which the flags of regular
    /// expressions were found unchanged.
    flags: Cell<Option<(u32, usize)>>,
}

impl Default for Quick {
    fn default() -> Quick {
        Quick {
            letters: (0..256).map(|_| Cell::new(None)).collect(),
            types: std::array::from_fn(|_| Cell::new(None)),
            nothing: Cell::new(None),
            trails: RefCell::new((0..MOST_TRAILS).map(|_| None).collect()),
            patterns: RefCell::default(),
            flags: Cell::new(None),
        }
    }
}

unsafe impl Trace for Quick {
    fn trace(&self, marker: &mut Marker) {
        self.letters.iter().for_each(|letter| letter.trace(marker));
        self.types.iter().for_each(|name| name.trace(marker));
        self.nothing.trace(marker);
        self.trails.borrow_mut().fill_with(|| None);
        self.patterns.borrow_mut().clear();
        self.flags.set(None);
    }
}

/// Returns the place of a shape among the lists of names.
fn trail_place(shape: usize) -> usize {
    (shape >> 4 ^ shape >> 11) & (MOST_TRAILS - 1)
}

/// Reports whether all an object has are properties in slots, which are stored
/// already.
#[inline]
fn is_bare(object: Obj) -> bool {
    object.kind() < Kind::Arguments
        && !object.is_lazy()
        && object.dense().is_empty()
        && !object.is_sparse()
}

impl Vm {
    /// Returns the string of one code unit.
    #[inline]
    pub fn letter(&self, unit: u16) -> JsStr {
        match self.state.quick.letters.get(usize::from(unit)) {
            Some(place) => place.get().unwrap_or_else(|| self.new_letter(unit)),
            None => Str::wide(&self.heap, &[unit]),
        }
    }

    /// Makes the string of a character up to U+00FF. It is an atom unless it
    /// stands for an index.
    #[cold]
    fn new_letter(&self, unit: u16) -> JsStr {
        let string = Str::wide(&self.heap, &[unit]);
        let atom = self.atoms.key(&self.heap, string).as_atom();
        let letter = atom.unwrap_or(string);
        self.state.quick.letters[usize::from(unit)].set(Some(letter));
        letter
    }

    /// Returns what `typeof` says.
    pub fn type_name(value: Value) -> &'static str {
        TYPES[type_number(value)]
    }

    /// Returns an object whose first slot is `undefined`.
    pub(super) fn nothing(&self) -> Obj {
        let place = &self.state.quick.nothing;
        place.get().unwrap_or_else(|| {
            let object = Object::plain(self, self.bare_shape, 1);
            object.add(
                self,
                self.state.keys.value,
                Value::UNDEFINED,
                Attributes::ALL,
            );
            place.set(Some(object));
            object
        })
    }

    /// Returns what `typeof` says as a string.
    pub(super) fn type_text(&self, value: Value) -> Value {
        let number = type_number(value);
        let place = &self.state.quick.types[number];
        let known = place.get().unwrap_or_else(|| {
            let key = self.key(TYPES[number]);
            let name = key.as_atom().unwrap_or_else(|| self.letter(0));
            place.set(Some(name));
            name
        });
        known.into()
    }

    /// Returns a part of a string.
    #[inline]
    pub fn part_of(&self, text: JsStr, start: usize, end: usize) -> JsStr {
        if end == start + 1 {
            return self.letter(text.chars().at(start));
        }
        Str::substring(&self.heap, text, start, end)
    }

    /// Returns the names a loop sees in an object if they were listed for its
    /// shape and nothing changed since.
    pub(super) fn known_names(&self, object: Obj) -> Option<Rc<[Key]>> {
        if !is_bare(object) || object.shape().is_dictionary() {
            return None;
        }
        let shape = object.shape().as_ptr() as usize;
        let trails = self.state.quick.trails.borrow();
        let trail = trails[trail_place(shape)].as_ref()?;
        let is_valid = trail.shape == shape && trail.epoch == self.epoch.get();
        is_valid.then(|| trail.names.clone())
    }

    /// Keeps the names a loop sees in an object for others of its shape, if they
    /// depend on nothing else. Returns whether they do not.
    pub(super) fn keep_names(&self, object: Obj, names: &Rc<[Key]>) -> bool {
        if !is_bare(object) || object.shape().is_dictionary() {
            return false;
        }
        let mut next = object.proto();
        while let Some(proto) = next {
            if !is_bare(proto) {
                return false;
            }
            next = proto.proto();
        }
        let shape = object.shape().as_ptr() as usize;
        self.state.quick.trails.borrow_mut()[trail_place(shape)] = Some(Trail {
            shape,
            epoch: self.epoch.get(),
            names: names.clone(),
        });
        true
    }

    /// Returns whether all properties of an object are values in slots, so that
    /// reading them runs no program.
    pub(crate) fn is_plain_data(&self, object: Obj) -> bool {
        object.kind() == Kind::Object
            && is_bare(object)
            && object
                .shape()
                .all(|_, attributes| !attributes.is_accessor())
    }

    /// Reports whether assigning a property to an object adds it to the object
    /// or replaces a value there.
    fn takes_plainly(target: Obj, key: Key) -> bool {
        if let Some(place) = target.find(key) {
            return place.attributes.is_writable();
        }
        let mut next = target.proto();
        while let Some(proto) = next {
            if proto.kind() >= Kind::Arguments || proto.is_lazy() || proto.find(key).is_some() {
                return false;
            }
            next = proto.proto();
        }
        true
    }

    /// Copies all properties loops see and symbols to an object, except those
    /// `is_hidden` tells, if that runs no program. With `assigns` they are
    /// assigned instead of defined. Returns whether it did.
    pub(crate) fn copy_plainly(
        &self,
        target: Obj,
        source: Obj,
        assigns: bool,
        is_hidden: impl Fn(Key) -> bool,
    ) -> bool {
        if target == source
            || target.kind() != Kind::Object
            || target.is_lazy()
            || !target.is_extensible()
            || !self.is_plain_data(source)
        {
            return false;
        }
        let shape = source.shape();
        if assigns
            && !shape.all(|key, attributes| {
                !attributes.is_enumerable() || Self::takes_plainly(target, key)
            })
        {
            return false;
        }
        let is_whole = target.shape().slot_count() == 0
            && !target.shape().is_dictionary()
            && !shape.is_dictionary()
            && target.proto() == source.proto()
            && !target.is_prototype()
            && shape.all(|key, own| own == Attributes::ALL && !key.is_private() && !is_hidden(key));
        if is_whole {
            for slot in 0..shape.slot_count() {
                target.extend(shape, slot, source.load(slot));
            }
            return true;
        }
        shape.each(|key, place| {
            if !place.attributes.is_enumerable() || key.is_private() || is_hidden(key) {
                return;
            }
            let value = source.load(place.slot);
            match target.find(key) {
                Some(own) if assigns || own.attributes == Attributes::ALL => {
                    target.store(own.slot, value);
                }
                Some(_) => self.put(target, key, value, Attributes::ALL),
                None => target.add(self, key, value, Attributes::ALL),
            }
        });
        true
    }

    /// Reports whether going over an array gives its elements, all of which are
    /// there.
    pub(crate) fn gives_elements(&self, array: Obj) -> bool {
        if array.kind() != Kind::Array || array.shape().slot_count() != 0 {
            return false;
        }
        let data = unsafe { array.data_unchecked::<ArrayData>() };
        let realm = self.realm();
        let proto = realm.proto(Proto::Array);
        if array.proto() != Some(proto)
            || array.dense().len() != data.length.get() as usize
            || array.dense().iter().any(|value| value.is_empty())
        {
            return false;
        }
        let keys = &self.state.keys;
        let steps = realm.proto(Proto::ArrayIterator);
        let values = self.own_ordinary(proto, keys.iterator);
        let next = self.own_ordinary(steps, keys.next);
        let (first_values, first_next) = realm.array_steps.get();
        values.is_some_and(|own| own.value == first_values)
            && next.is_some_and(|own| own.value == first_next)
    }

    /// Adds an element after the last one of an ordinary array. Returns whether
    /// that was possible.
    #[inline]
    pub(crate) fn append(&self, array: Obj, index: u32, value: Value) -> bool {
        if array.kind() != Kind::Array
            || array.dense().len() != index as usize
            || array.is_sparse()
            || array.is_prototype()
            || !array.is_extensible()
            || array.dense_attributes() != Attributes::ALL
        {
            return false;
        }
        let data = unsafe { array.data_unchecked::<ArrayData>() };
        if !data.is_writable.get() {
            return false;
        }
        array.push_dense(self, value);
        data.length.set(data.length.get().max(index + 1));
        true
    }

    /// Takes the next value from an iterator of the library whose method `next`
    /// is its first one, without an object for the result. Returns nothing if it
    /// is another one.
    #[inline]
    pub(super) fn step(&self, iterator: Value, next: Value) -> Option<Result<Option<Value>>> {
        let method = next
            .as_object()
            .filter(|next| next.kind() == Kind::Native)?;
        let data = unsafe { method.data_unchecked::<NativeData>() };
        let step = data.step.get()?;
        let before = self.state.realm.replace(data.realm.get());
        let result = step(self, iterator);
        self.state.realm.set(before);
        Some(result)
    }

    /// Reports whether nobody changed the getters that tell the flags of a
    /// regular expression.
    pub(crate) fn has_first_flags(&self, object: Obj) -> bool {
        let realm = self.realm();
        let proto = realm.proto(Proto::RegExp);
        if object.shape().slot_count() != 1 || object.proto() != Some(proto) || proto.is_lazy() {
            return false;
        }
        let now = Some((self.epoch.get(), realm.as_ptr() as usize));
        if self.state.quick.flags.get() == now {
            return true;
        }
        let firsts = realm.flag_getters.borrow();
        let is_first = |(key, first): &(Key, Value)| {
            let own = self.own_ordinary(proto, *key);
            own.is_some_and(|own| own.value == *first)
        };
        let are_first = !firsts.is_empty() && firsts.iter().all(is_first);
        if are_first {
            self.state.quick.flags.set(now);
        }
        are_first
    }
}

/// Lets loops use a shorter way than calling the method `next` of an iterator.
pub(crate) fn add_step(method: Obj, step: super::StepFn) {
    if let Some(data) = method.data::<NativeData>() {
        data.step.set(Some(step));
    }
}
