//! What property accesses found lately, for those that see objects of many
//! shapes and for values that are no objects.

use super::Vm;
use crate::code::Cache;
use crate::object::{Accessor, Obj};
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use gc::Gc;
use std::cell::Cell;

/// How many finds are kept, a power of two.
const MOST: usize = 512;

/// Where a property is.
#[derive(Clone, Copy)]
enum Spot {
    /// In a slot of the object itself.
    Own(u32),
    /// In a slot of another object.
    Other(Obj, u32),
    /// In a slot of another object that has a getter.
    Getter(Obj, u32),
    /// Nowhere.
    Nowhere,
}

/// What an access found.
#[derive(Clone, Copy)]
struct Find {
    /// The address of the shape of the object, or of the prototype if the value
    /// is no object.
    origin: usize,
    /// The key.
    key: Key,
    /// The state of all prototypes at that time.
    epoch: u32,
    /// What it found.
    spot: Spot,
}

/// The latest finds by origin and key. They are forgotten rather than marked
/// when the heap is collected, as nothing keeps their shapes and objects.
pub struct Finds(Box<[Cell<Option<Find>>]>);

impl Default for Finds {
    fn default() -> Finds {
        Finds((0..MOST).map(|_| Cell::new(None)).collect())
    }
}

impl Finds {
    /// Returns where a find is kept.
    #[inline(always)]
    fn place(&self, origin: usize, key: Key) -> &Cell<Option<Find>> {
        let mixed = key.hash() as usize ^ origin >> 4 ^ origin >> 13;
        &self.0[mixed & (MOST - 1)]
    }

    /// Returns what an access found if that still holds.
    #[inline(always)]
    fn get(&self, origin: usize, key: Key, epoch: u32) -> Option<Spot> {
        let find = self.place(origin, key).get()?;
        let is_valid = find.origin == origin
            && find.key == key
            && (find.epoch == epoch || matches!(find.spot, Spot::Own(_)));
        is_valid.then_some(find.spot)
    }

    /// Forgets everything.
    pub(super) fn clear(&self) {
        self.0.iter().for_each(|place| place.set(None));
    }
}

impl Vm {
    /// Reads a property and notes where it was found.
    pub(super) fn get_cached(&self, value: Value, cache: &Cache) -> Result {
        self.get_named(value, cache.key, Some(cache))
    }

    /// Reads a property whose key is no index, and is not the length of a
    /// string. Notes in `cache` where it was found.
    ///
    /// # Errors
    ///
    /// Fails for `undefined` and `null` and when a getter does.
    pub(super) fn get_named(&self, value: Value, key: Key, cache: Option<&Cache>) -> Result {
        let start = self.lookup_start(value, key)?;
        let is_object = value.is_object();
        if start.kind() >= Kind::Proxy || (is_object && start.shape().is_dictionary()) {
            return self.get_from(start, key, value);
        }
        let finds = &self.state.finds;
        let epoch = self.epoch.get();
        let spot = match finds.get(origin(start, is_object), key, epoch) {
            Some(spot) => spot,
            None => {
                if !is_object {
                    start.set_prototype();
                }
                let Some(spot) = self.seek(start, key, is_object) else {
                    return self.get_from(start, key, value);
                };
                let find = Find {
                    origin: origin(start, is_object),
                    key,
                    epoch: self.epoch.get(),
                    spot,
                };
                finds.place(find.origin, key).set(Some(find));
                spot
            }
        };
        if let Some(cache) = cache.filter(|_| is_object) {
            self.note_spot(cache, start, spot);
        }
        match spot {
            Spot::Own(slot) => Ok(start.load(slot)),
            Spot::Other(holder, slot) => Ok(holder.load(slot)),
            Spot::Getter(holder, slot) => {
                let pair = unsafe { holder.load(slot).cast::<Accessor>() };
                self.call(pair.getter, value, &[])
            }
            Spot::Nowhere => Ok(Value::UNDEFINED),
        }
    }

    /// Notes in the cache of an instruction what it found.
    fn note_spot(&self, cache: &Cache, start: Obj, spot: Spot) {
        let (holder, slot) = match spot {
            Spot::Own(slot) => (None, slot),
            Spot::Other(holder, slot) | Spot::Getter(holder, slot) => (Some(holder), slot),
            Spot::Nowhere => (Some(self.nothing()), 0),
        };
        let is_getter = matches!(spot, Spot::Getter(..));
        cache.shape.set(Some(start.shape()));
        cache.next.set(is_getter.then_some(start.shape()));
        cache.holder.set(holder);
        cache.slot.set(slot);
        cache.epoch.set(self.epoch.get());
    }

    /// Looks for a property from an object on. Returns nothing if it is in a
    /// place that other objects of the same shape need not share.
    fn seek(&self, start: Obj, key: Key, is_object: bool) -> Option<Spot> {
        let mut next = Some(start);
        while let Some(object) = next {
            if object.kind() >= Kind::Proxy {
                return None;
            }
            if object.is_lazy() {
                self.resolve(object, key);
            }
            let is_start = is_object && object == start;
            if let Some(place) = object.find(key) {
                if is_start && object.shape().is_dictionary() {
                    return None;
                }
                if place.attributes.is_accessor() {
                    let pair = unsafe { object.load(place.slot).cast::<Accessor>() };
                    let is_shared = !is_start && !pair.getter.is_undefined();
                    return is_shared.then_some(Spot::Getter(object, place.slot));
                }
                return Some(if is_start {
                    Spot::Own(place.slot)
                } else {
                    Spot::Other(object, place.slot)
                });
            }
            let is_special = match object.kind() {
                Kind::Object | Kind::Platform => false,
                Kind::Arguments | Kind::StringObject => true,
                Kind::TypedArray => self.typed_key(key).is_some(),
                _ => self.own_ordinary(object, key).is_some(),
            };
            if is_special || (is_start && object.is_lazy() && key == self.state.keys.prototype) {
                return None;
            }
            next = object.proto();
        }
        (!start.is_lazy()).then_some(Spot::Nowhere)
    }
}

/// Returns what finds are kept by: the shape of an object, or the prototype
/// itself if the value is none.
#[inline(always)]
fn origin(start: Obj, is_object: bool) -> usize {
    if is_object {
        Gc::as_ptr(start.shape()) as usize
    } else {
        Gc::as_ptr(start) as usize
    }
}
