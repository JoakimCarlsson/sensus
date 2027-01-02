//! `Map`, `Set`, their weak variants, `WeakRef` and `FinalizationRegistry`.

use super::iterator::show_step;
use crate::bigint::BigInt;
use crate::object::{Obj, Object};
use crate::symbol::SymbolUse;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, StepFn, Vm, add_step};
use dom::FastMap;
use gc::{Gc, Marker, Trace, Weak};
use std::cell::{Cell, RefCell};

/// Returns a value that is the same bits for all keys that count as equal.
pub(super) fn hash_key(vm: &Vm, value: Value) -> Value {
    if let Some(string) = value.as_string() {
        let key = vm.atoms.key(&vm.heap, string);
        return key
            .as_index()
            .map_or_else(|| key.to_value(&vm.heap), Value::lazy);
    }
    if let Some(number) = value.as_number() {
        return Value::number(if number == 0.0 { 0.0 } else { number });
    }
    if let Some(big) = BigInt::of(value) {
        let text = format!("n{}", big.number.to_text(36));
        let symbol = vm.state.big_keys.borrow().get(&text).copied();
        return symbol.unwrap_or_else(|| {
            let symbol = crate::symbol::Symbol::new(&vm.heap, None, SymbolUse::Private).into();
            vm.state.big_keys.borrow_mut().insert(text, symbol);
            symbol
        });
    }
    value
}

/// An entry of a table.
#[derive(Clone, Copy)]
struct Entry {
    /// The key as it is found, or empty for a deleted entry.
    hashed: Value,
    /// The key as it was given.
    key: Value,
    /// The value.
    value: Value,
}

/// Entries in the order they were added. Iterators stay valid while they
/// change.
#[derive(Default)]
pub struct Table {
    /// The entries, with gaps where some were deleted.
    entries: Vec<Entry>,
    /// Positions of the entries by key.
    index: FastMap<Value, usize>,
    /// How often gaps were removed, with how many entries were before each
    /// position then; iterators catch up with it.
    moves: Vec<Vec<usize>>,
}

/// The data of maps and sets.
pub struct TableData {
    /// The entries.
    table: RefCell<Table>,
    /// Whether it is a map.
    is_map: bool,
}

impl TableData {
    /// Reports whether it is a map.
    pub fn is_map(&self) -> bool {
        self.is_map
    }
}

unsafe impl Trace for TableData {
    fn trace(&self, marker: &mut Marker) {
        for entry in &self.table.borrow().entries {
            entry.hashed.trace(marker);
            entry.key.trace(marker);
            entry.value.trace(marker);
        }
    }
}

/// A position in a table that stays valid while it changes.
#[derive(Clone, Copy, Default)]
struct Cursor {
    /// The next entry.
    at: usize,
    /// How many of the table's moves it took part in.
    moves: usize,
}

impl Table {
    /// Returns the value of a key.
    fn get(&self, hashed: Value) -> Option<Value> {
        let at = *self.index.get(&hashed)?;
        Some(self.entries[at].value)
    }

    /// Adds or changes an entry.
    fn set(&mut self, hashed: Value, key: Value, value: Value) {
        if let Some(at) = self.index.get(&hashed) {
            self.entries[*at].value = value;
            return;
        }
        self.index.insert(hashed, self.entries.len());
        let key = if key.as_number() == Some(0.0) {
            Value::ZERO
        } else {
            key
        };
        self.entries.push(Entry { hashed, key, value });
    }

    /// Deletes an entry. Returns whether there was one.
    fn delete(&mut self, hashed: Value) -> bool {
        let Some(at) = self.index.remove(&hashed) else {
            return false;
        };
        self.entries[at] = Entry {
            hashed: Value::EMPTY,
            key: Value::EMPTY,
            value: Value::EMPTY,
        };
        if self.entries.len() > 32 && self.index.len() < self.entries.len() / 4 {
            self.compact();
        }
        true
    }

    /// Removes the gaps.
    fn compact(&mut self) {
        let mut before = Vec::with_capacity(self.entries.len() + 1);
        let mut kept = 0;
        for entry in &self.entries {
            before.push(kept);
            kept += usize::from(!entry.hashed.is_empty());
        }
        before.push(kept);
        self.moves.push(before);
        self.entries.retain(|entry| !entry.hashed.is_empty());
        for (at, entry) in self.entries.iter().enumerate() {
            self.index.insert(entry.hashed, at);
        }
    }

    /// Deletes all entries.
    fn clear(&mut self) {
        self.moves.push(vec![0; self.entries.len() + 1]);
        self.entries.clear();
        self.index.clear();
    }

    /// Returns the entry at a cursor and moves it on.
    fn next(&self, cursor: &mut Cursor) -> Option<Entry> {
        for moved in &self.moves[cursor.moves..] {
            cursor.at = moved[cursor.at.min(moved.len() - 1)];
        }
        cursor.moves = self.moves.len();
        while let Some(entry) = self.entries.get(cursor.at) {
            cursor.at += 1;
            if !entry.hashed.is_empty() {
                return Some(*entry);
            }
        }
        None
    }
}

impl Vm {
    /// Calls a function with each pair an iterator returns.
    ///
    /// # Errors
    ///
    /// Fails when the iterator or the function does.
    pub fn each_entry(
        &self,
        items: Value,
        mut visit: impl FnMut(Value, Value) -> Result<()>,
    ) -> Result<()> {
        let (iterator, next) = self.get_iterator(items)?;
        while let Some(item) = self.next_value(iterator, next)? {
            let mut add = || -> Result<()> {
                let Some(pair) = item.as_object() else {
                    let message =
                        format!("Iterator value {} is not an entry object", self.show(item));
                    return Err(self.fail(ErrorKind::Type, &message));
                };
                let key = self.get(pair, crate::symbol::Key::index(0))?;
                let value = self.get(pair, crate::symbol::Key::index(1))?;
                visit(key, value)
            };
            if let Err(thrown) = add() {
                self.close_iterator(iterator, true)?;
                return Err(thrown);
            }
        }
        Ok(())
    }

    /// Makes a map or set.
    fn new_table(&self, proto: Obj, is_map: bool) -> Obj {
        let data = TableData {
            table: RefCell::default(),
            is_map,
        };
        Object::with(self, Kind::Object, self.root_shape(Some(proto)), data)
    }

    /// Makes an empty map or set.
    pub fn new_collection(&self, is_map: bool) -> Obj {
        let proto = if is_map { Proto::Map } else { Proto::Set };
        self.new_table(self.proto(proto), is_map)
    }

    /// Returns whether an object is a map and its entries, if it is a map or
    /// set. The values of a set are its keys.
    pub fn collection_entries(&self, object: Obj) -> Option<(bool, gc::List<'_, (Value, Value)>)> {
        let data = object.data::<TableData>()?;
        let mut list = gc::List::new(&self.heap);
        let table = data.table.borrow();
        let there = table
            .entries
            .iter()
            .filter(|entry| !entry.hashed.is_empty());
        list.extend(there.map(|entry| (entry.key, entry.value)));
        Some((data.is_map, list))
    }

    /// Adds an entry to a map or set.
    pub fn add_entry(&self, object: Obj, key: Value, value: Value) {
        if let Some(data) = object.data::<TableData>() {
            let hashed = hash_key(self, key);
            data.table.borrow_mut().set(hashed, key, value);
            self.heap.add_external(48);
        }
    }

    /// Removes an entry from a map or set.
    pub fn remove_entry(&self, object: Obj, key: Value) {
        if let Some(data) = object.data::<TableData>() {
            data.table.borrow_mut().delete(hash_key(self, key));
        }
    }

    /// Removes all entries from a map or set.
    pub fn clear_entries(&self, object: Obj) {
        if let Some(data) = object.data::<TableData>() {
            data.table.borrow_mut().clear();
        }
    }

    /// Calls a method of maps or sets on one that stands behind an object of the
    /// host, whatever programs did to the methods they see.
    ///
    /// # Errors
    ///
    /// Fails when a function that is called does, or without such a method.
    pub fn call_collection(
        &self,
        store: Obj,
        name: &str,
        owner: Value,
        callee: Obj,
        list: &[Value],
    ) -> Result {
        let is_map = store.data::<TableData>().is_some_and(|data| data.is_map);
        let method: NativeFn = match (name, is_map) {
            ("entries", true) => map_entries,
            ("entries", false) => set_entries,
            ("keys", true) => map_keys,
            ("keys", false) => set_values,
            ("values", true) => map_values,
            ("values", false) => set_values,
            ("has", true) => map_has,
            ("has", false) => set_has,
            ("size", true) => map_size,
            ("size", false) => set_size,
            ("delete", true) => map_delete,
            ("delete", false) => set_delete,
            ("clear", true) => map_clear,
            ("clear", false) => set_clear,
            ("get", true) => map_get,
            ("set", true) => map_set,
            ("add", false) => set_add,
            ("forEach", _) => {
                let first = list.first().copied().unwrap_or(Value::UNDEFINED);
                let function = self.to_function(first)?;
                let this = list.get(1).copied().unwrap_or(Value::UNDEFINED);
                let store = table(self, store.into(), is_map)?;
                let mut cursor = Cursor::default();
                loop {
                    let entry = entries(&store).borrow().next(&mut cursor);
                    let Some(entry) = entry else { break };
                    self.call(function, this, &[entry.value, entry.key, owner])?;
                }
                return Ok(Value::UNDEFINED);
            }
            _ => return Err(self.fail(ErrorKind::Type, "There is no such method")),
        };
        method(
            self,
            &Args {
                this: store.into(),
                new_target: Value::UNDEFINED,
                callee,
                list,
            },
        )
    }

    /// Fails because a method was called on something else.
    pub(super) fn fail_receiver(&self, class: &str, method: &str) -> crate::value::Thrown {
        let message = format!("Method {class}.prototype.{method} called on incompatible receiver");
        self.fail(ErrorKind::Type, &message)
    }

    /// Fails because a constructor was called without `new`.
    pub(super) fn fail_new(&self, class: &str) -> crate::value::Thrown {
        let message = format!("Constructor {class} requires 'new'");
        self.fail(ErrorKind::Type, &message)
    }
}

/// Returns the table a method was called on.
fn table(vm: &Vm, this: Value, is_map: bool) -> Result<Obj> {
    let object = this.as_object().filter(|object| {
        object
            .data::<TableData>()
            .is_some_and(|data| data.is_map == is_map)
    });
    let class = if is_map { "Map" } else { "Set" };
    object.ok_or_else(|| vm.fail_receiver(class, "method"))
}

/// Returns the entries of a table.
fn entries(object: &Obj) -> &RefCell<Table> {
    &unsafe { object.data_unchecked::<TableData>() }.table
}

/// `new Map()`
fn construct_map(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Map"));
    }
    let proto = vm.proto_for(args.new_target, Proto::Map)?;
    let map = vm.new_table(proto, true);
    if args.get(0).is_nullish() {
        return Ok(map.into());
    }
    let adder = vm.to_function(vm.get(map, vm.key("set"))?)?;
    vm.each_entry(args.get(0), |key, value| {
        vm.call(adder, map.into(), &[key, value]).map(drop)
    })?;
    Ok(map.into())
}

/// Adds everything an iterator returns to a set or weak set.
fn add_all(vm: &Vm, set: Obj, items: Value) -> Result {
    if items.is_nullish() {
        return Ok(set.into());
    }
    let adder = vm.to_function(vm.get(set, vm.key("add"))?)?;
    let (iterator, next) = vm.get_iterator(items)?;
    while let Some(value) = vm.next_value(iterator, next)? {
        if let Err(thrown) = vm.call(adder, set.into(), &[value]) {
            vm.close_iterator(iterator, true)?;
            return Err(thrown);
        }
    }
    Ok(set.into())
}

/// `new Set()`
fn construct_set(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Set"));
    }
    let proto = vm.proto_for(args.new_target, Proto::Set)?;
    add_all(vm, vm.new_table(proto, false), args.get(0))
}

/// `Map.prototype.get`
fn map_get(vm: &Vm, args: &Args) -> Result {
    let map = table(vm, args.this, true)?;
    let hashed = hash_key(vm, args.get(0));
    Ok(entries(&map)
        .borrow()
        .get(hashed)
        .unwrap_or(Value::UNDEFINED))
}

/// `Map.prototype.set`
fn map_set(vm: &Vm, args: &Args) -> Result {
    let map = table(vm, args.this, true)?;
    let hashed = hash_key(vm, args.get(0));
    entries(&map)
        .borrow_mut()
        .set(hashed, args.get(0), args.get(1));
    vm.heap.add_external(48);
    Ok(args.this)
}

/// `Map.prototype.getOrInsert`
fn map_get_or_insert(vm: &Vm, args: &Args) -> Result {
    let map = table(vm, args.this, true)?;
    let hashed = hash_key(vm, args.get(0));
    let mut table = entries(&map).borrow_mut();
    if let Some(value) = table.get(hashed) {
        return Ok(value);
    }
    table.set(hashed, args.get(0), args.get(1));
    Ok(args.get(1))
}

/// `Map.prototype.getOrInsertComputed`
fn map_get_or_compute(vm: &Vm, args: &Args) -> Result {
    let map = table(vm, args.this, true)?;
    let function = vm.to_function(args.get(1))?;
    let hashed = hash_key(vm, args.get(0));
    let known = entries(&map).borrow().get(hashed);
    if let Some(value) = known {
        return Ok(value);
    }
    let key = if args.get(0).as_number() == Some(0.0) {
        Value::ZERO
    } else {
        args.get(0)
    };
    let value = vm.call(function, Value::UNDEFINED, &[key])?;
    entries(&map).borrow_mut().set(hashed, key, value);
    Ok(value)
}

/// `Set.prototype.add`
fn set_add(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let hashed = hash_key(vm, args.get(0));
    entries(&set)
        .borrow_mut()
        .set(hashed, args.get(0), args.get(0));
    vm.heap.add_external(48);
    Ok(args.this)
}

/// Declares the methods maps and sets have in common.
macro_rules! shared {
    ($is_map:literal, $clear:ident, $delete:ident, $has:ident, $size:ident, $each:ident) => {
        /// `clear`
        fn $clear(vm: &Vm, args: &Args) -> Result {
            let object = table(vm, args.this, $is_map)?;
            entries(&object).borrow_mut().clear();
            Ok(Value::UNDEFINED)
        }

        /// `delete`
        fn $delete(vm: &Vm, args: &Args) -> Result {
            let object = table(vm, args.this, $is_map)?;
            let hashed = hash_key(vm, args.get(0));
            Ok(entries(&object).borrow_mut().delete(hashed).into())
        }

        /// `has`
        fn $has(vm: &Vm, args: &Args) -> Result {
            let object = table(vm, args.this, $is_map)?;
            let hashed = hash_key(vm, args.get(0));
            Ok(entries(&object).borrow().index.contains_key(&hashed).into())
        }

        /// `size`
        fn $size(vm: &Vm, args: &Args) -> Result {
            let object = table(vm, args.this, $is_map)?;
            Ok(entries(&object).borrow().index.len().into())
        }

        /// `forEach`
        fn $each(vm: &Vm, args: &Args) -> Result {
            let object = table(vm, args.this, $is_map)?;
            let function = vm.to_function(args.get(0))?;
            let mut cursor = Cursor::default();
            loop {
                let entry = entries(&object).borrow().next(&mut cursor);
                let Some(entry) = entry else { break };
                let list = [entry.value, entry.key, object.into()];
                vm.call(function, args.get(1), &list)?;
            }
            Ok(Value::UNDEFINED)
        }
    };
}

shared!(true, map_clear, map_delete, map_has, map_size, map_each);
shared!(false, set_clear, set_delete, set_has, set_size, set_each);

/// `Map.groupBy`
fn map_group_by(vm: &Vm, args: &Args) -> Result {
    let groups = vm.group(args, Ok)?;
    let map = vm.new_table(vm.proto(Proto::Map), true);
    for (key, group) in groups {
        let hashed = hash_key(vm, key);
        entries(&map).borrow_mut().set(hashed, key, group.into());
    }
    Ok(map.into())
}

/// The data of an iterator of a map or set.
pub(super) struct TableIterator {
    /// The map or set, or nothing once it is finished.
    object: Cell<Option<Obj>>,
    /// Where it is.
    cursor: Cell<Cursor>,
    /// Whether it returns keys.
    has_keys: bool,
    /// Whether it returns values.
    has_values: bool,
    /// Whether it goes over a map.
    is_map: bool,
}

unsafe impl Trace for TableIterator {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
    }
}

/// Makes an iterator.
fn iterate(vm: &Vm, this: Value, is_map: bool, has_keys: bool, has_values: bool) -> Result {
    let object = table(vm, this, is_map)?;
    let data = TableIterator {
        object: Cell::new(Some(object)),
        cursor: Cell::default(),
        has_keys,
        has_values,
        is_map,
    };
    let proto = if is_map {
        Proto::MapIterator
    } else {
        Proto::SetIterator
    };
    let shape = vm.root_shape(Some(vm.proto(proto)));
    Ok(Object::with(vm, Kind::Object, shape, data).into())
}

/// `Map.prototype.entries`
fn map_entries(vm: &Vm, args: &Args) -> Result {
    iterate(vm, args.this, true, true, true)
}

/// `Map.prototype.keys`
fn map_keys(vm: &Vm, args: &Args) -> Result {
    iterate(vm, args.this, true, true, false)
}

/// `Map.prototype.values`
fn map_values(vm: &Vm, args: &Args) -> Result {
    iterate(vm, args.this, true, false, true)
}

/// `Set.prototype.entries`
fn set_entries(vm: &Vm, args: &Args) -> Result {
    iterate(vm, args.this, false, true, true)
}

/// `Set.prototype.values`
fn set_values(vm: &Vm, args: &Args) -> Result {
    iterate(vm, args.this, false, false, true)
}

/// Returns the next value of an iterator of a map or set, or nothing at the end.
fn iterator_step(vm: &Vm, this: Value, is_map: bool) -> Result<Option<Value>> {
    let this = this.as_object();
    let data = this
        .as_ref()
        .and_then(|this| this.data::<TableIterator>())
        .filter(|data| data.is_map == is_map);
    let Some(data) = data else {
        let class = if is_map {
            "Map Iterator"
        } else {
            "Set Iterator"
        };
        return Err(vm.fail_receiver(class, "next"));
    };
    let mut found = None;
    if let Some(object) = data.object.get() {
        let mut cursor = data.cursor.get();
        found = entries(&object).borrow().next(&mut cursor);
        data.cursor.set(cursor);
    }
    let Some(entry) = found else {
        data.object.set(None);
        return Ok(None);
    };
    let value = match (data.has_keys, data.has_values) {
        (true, true) => vm.new_array(&[entry.key, entry.value]).into(),
        (true, false) => entry.key,
        _ => entry.value,
    };
    Ok(Some(value))
}

/// Returns the next value of an iterator of a map.
fn map_step(vm: &Vm, this: Value) -> Result<Option<Value>> {
    iterator_step(vm, this, true)
}

/// Returns the next value of an iterator of a set.
fn set_step(vm: &Vm, this: Value) -> Result<Option<Value>> {
    iterator_step(vm, this, false)
}

/// `next` of iterators of maps.
fn map_iterator_next(vm: &Vm, args: &Args) -> Result {
    map_step(vm, args.this).map(|stepped| show_step(vm, stepped))
}

/// `next` of iterators of sets.
fn set_iterator_next(vm: &Vm, args: &Args) -> Result {
    set_step(vm, args.this).map(|stepped| show_step(vm, stepped))
}

/// Another set, or something that behaves like one.
struct Other {
    /// The object.
    object: Value,
    /// Its size.
    size: f64,
    /// Its method `has`.
    has: Value,
    /// Its method `keys`.
    keys: Value,
}

impl Other {
    /// Reads an argument.
    fn read(vm: &Vm, value: Value) -> Result<Other> {
        let Some(object) = value.as_object() else {
            return Err(vm.fail(ErrorKind::Type, "The argument is not an object"));
        };
        let size = vm.to_number(vm.get(object, vm.key("size"))?)?;
        if size.is_nan() {
            return Err(vm.fail(ErrorKind::Type, "The 'size' property is not a number"));
        }
        let size = vm.to_integer(size.into())?;
        if size < 0.0 {
            return Err(vm.fail(ErrorKind::Range, "The 'size' property is negative"));
        }
        let has = vm.to_function(vm.get(object, vm.key("has"))?)?;
        let keys = vm.to_function(vm.get(object, vm.key("keys"))?)?;
        Ok(Other {
            object: value,
            size,
            has,
            keys,
        })
    }

    /// Reports whether it has a value.
    fn contains(&self, vm: &Vm, value: Value) -> Result<bool> {
        Ok(Vm::to_bool(vm.call(self.has, self.object, &[value])?))
    }

    /// Calls a function with each value until it returns `false`.
    fn each(&self, vm: &Vm, mut visit: impl FnMut(Value) -> bool) -> Result<()> {
        let iterator = vm.call(self.keys, self.object, &[])?;
        let Some(object) = iterator.as_object() else {
            return Err(vm.fail(ErrorKind::Type, "The iterator is not an object"));
        };
        let next = vm.get(object, vm.state.keys.next)?;
        while let Some(value) = vm.next_value(iterator, next)? {
            if !visit(value) {
                return vm.close_iterator(iterator, false);
            }
        }
        Ok(())
    }
}

/// Calls a function with each value of a set until it returns `false`.
fn each_value(set: Obj, mut visit: impl FnMut(Value) -> Result<bool>) -> Result<()> {
    let mut cursor = Cursor::default();
    loop {
        let entry = entries(&set).borrow().next(&mut cursor);
        let Some(entry) = entry else { return Ok(()) };
        if !visit(entry.key)? {
            return Ok(());
        }
    }
}

/// Makes a copy of a set.
fn copy_set(vm: &Vm, set: Obj) -> Obj {
    let copy = vm.new_table(vm.proto(Proto::Set), false);
    let from = entries(&set).borrow();
    let mut to = entries(&copy).borrow_mut();
    for entry in from.entries.iter().filter(|entry| !entry.hashed.is_empty()) {
        to.set(entry.hashed, entry.key, entry.value);
    }
    drop(to);
    copy
}

/// Reports whether a set has a value.
fn contains(vm: &Vm, set: Obj, value: Value) -> bool {
    let hashed = hash_key(vm, value);
    entries(&set).borrow().index.contains_key(&hashed)
}

/// Adds a value to a set.
fn insert(vm: &Vm, set: Obj, value: Value) {
    let value = if value.as_number() == Some(0.0) {
        Value::ZERO
    } else {
        value
    };
    let hashed = hash_key(vm, value);
    entries(&set).borrow_mut().set(hashed, value, value);
}

/// Returns the number of values of a set.
fn size(set: Obj) -> f64 {
    entries(&set).borrow().index.len() as f64
}

/// `Set.prototype.union`
fn union(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    let iterator = vm.call(other.keys, other.object, &[])?;
    let Some(object) = iterator.as_object() else {
        return Err(vm.fail(ErrorKind::Type, "The iterator is not an object"));
    };
    let next = vm.get(object, vm.state.keys.next)?;
    let result = copy_set(vm, set);
    while let Some(value) = vm.next_value(iterator, next)? {
        insert(vm, result, value);
    }
    Ok(result.into())
}

/// `Set.prototype.intersection`
fn intersection(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    let result = vm.new_table(vm.proto(Proto::Set), false);
    if size(set) <= other.size {
        each_value(set, |value| {
            if other.contains(vm, value)? {
                insert(vm, result, value);
            }
            Ok(true)
        })?;
    } else {
        other.each(vm, |value| {
            if contains(vm, set, value) {
                insert(vm, result, value);
            }
            true
        })?;
    }
    Ok(result.into())
}

/// `Set.prototype.difference`
fn difference(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    let result = copy_set(vm, set);
    let remove = |value| {
        let hashed = hash_key(vm, value);
        entries(&result).borrow_mut().delete(hashed);
    };
    if size(set) <= other.size {
        each_value(result, |value| {
            if other.contains(vm, value)? {
                remove(value);
            }
            Ok(true)
        })?;
    } else {
        other.each(vm, |value| {
            remove(value);
            true
        })?;
    }
    Ok(result.into())
}

/// `Set.prototype.symmetricDifference`
fn symmetric_difference(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    let iterator = vm.call(other.keys, other.object, &[])?;
    let Some(object) = iterator.as_object() else {
        return Err(vm.fail(ErrorKind::Type, "The iterator is not an object"));
    };
    let next = vm.get(object, vm.state.keys.next)?;
    let result = copy_set(vm, set);
    while let Some(value) = vm.next_value(iterator, next)? {
        if contains(vm, set, value) {
            let hashed = hash_key(vm, value);
            entries(&result).borrow_mut().delete(hashed);
        } else {
            insert(vm, result, value);
        }
    }
    Ok(result.into())
}

/// `Set.prototype.isSubsetOf`
fn is_subset_of(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    if size(set) > other.size {
        return Ok(Value::FALSE);
    }
    let mut all = true;
    each_value(set, |value| {
        all = other.contains(vm, value)?;
        Ok(all)
    })?;
    Ok(all.into())
}

/// `Set.prototype.isSupersetOf`
fn is_superset_of(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    if size(set) < other.size {
        return Ok(Value::FALSE);
    }
    let mut all = true;
    other.each(vm, |value| {
        all = contains(vm, set, value);
        all
    })?;
    Ok(all.into())
}

/// `Set.prototype.isDisjointFrom`
fn is_disjoint_from(vm: &Vm, args: &Args) -> Result {
    let set = table(vm, args.this, false)?;
    let other = Other::read(vm, args.get(0))?;
    let mut none = true;
    if size(set) <= other.size {
        each_value(set, |value| {
            none = !other.contains(vm, value)?;
            Ok(none)
        })?;
    } else {
        other.each(vm, |value| {
            none = !contains(vm, set, value);
            none
        })?;
    }
    Ok(none.into())
}

/// Entries whose keys may vanish.
struct WeakTable(RefCell<FastMap<Value, Value>>);

unsafe impl Trace for WeakTable {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

/// Reports whether what a value points to is reachable.
fn is_marked(marker: &Marker, value: Value) -> bool {
    value
        .as_cell()
        .is_none_or(|cell| marker.is_marked_any(cell))
}

impl Weak for WeakTable {
    fn propagate(&self, marker: &mut Marker) -> bool {
        let mut found = false;
        for (key, value) in &*self.0.borrow() {
            if is_marked(marker, *value) {
                continue;
            }
            if is_marked(marker, *key) {
                value.trace(marker);
                found = true;
            } else if let (Some(key), Some(value)) = (key.as_cell(), value.as_cell()) {
                marker.mark_with(key, value);
            }
        }
        found
    }

    fn clear(&self, marker: &Marker) {
        self.0.borrow_mut().retain(|key, _| is_marked(marker, *key));
    }
}

/// The data of weak maps and sets.
pub struct WeakData {
    /// The entries.
    table: Gc<WeakTable>,
    /// Whether it is a map.
    is_map: bool,
}

impl WeakData {
    /// Reports whether it is a map.
    pub fn is_map(&self) -> bool {
        self.is_map
    }
}

unsafe impl Trace for WeakData {
    fn trace(&self, marker: &mut Marker) {
        self.table.trace(marker);
    }
}

/// Reports whether a value can be held weakly.
fn can_be_weak(value: Value) -> bool {
    value.is_object()
        || value
            .as_symbol()
            .is_some_and(|symbol| symbol.usage != SymbolUse::Registered)
}

/// Makes a weak map or set.
fn new_weak(vm: &Vm, args: &Args, is_map: bool) -> Result<Obj> {
    let (class, proto) = if is_map {
        ("WeakMap", Proto::WeakMap)
    } else {
        ("WeakSet", Proto::WeakSet)
    };
    if args.new_target.is_undefined() {
        return Err(vm.fail_new(class));
    }
    let proto = vm.proto_for(args.new_target, proto)?;
    let table = vm.heap.alloc(WeakTable(RefCell::default()));
    let data = WeakData { table, is_map };
    let shape = vm.root_shape(Some(proto));
    Ok(Object::with(vm, Kind::Object, shape, data))
}

/// Returns the entries of the weak map or set a method was called on.
fn weak_table(vm: &Vm, args: &Args, is_map: bool) -> Result<Gc<WeakTable>> {
    let object = args.this.as_object();
    let data = object
        .as_ref()
        .and_then(|object| object.data::<WeakData>())
        .filter(|data| data.is_map == is_map);
    let class = if is_map { "WeakMap" } else { "WeakSet" };
    data.map(|data| data.table)
        .ok_or_else(|| vm.fail_receiver(class, "method"))
}

/// Fails unless a value can be held weakly.
fn check_weak(vm: &Vm, value: Value, usage: &str) -> Result<()> {
    if can_be_weak(value) {
        return Ok(());
    }
    let message = format!("Invalid value used {usage}");
    Err(vm.fail(ErrorKind::Type, &message))
}

/// `new WeakMap()`
fn construct_weak_map(vm: &Vm, args: &Args) -> Result {
    let map = new_weak(vm, args, true)?;
    if !args.get(0).is_nullish() {
        let adder = vm.to_function(vm.get(map, vm.key("set"))?)?;
        vm.each_entry(args.get(0), |key, value| {
            vm.call(adder, map.into(), &[key, value]).map(drop)
        })?;
    }
    Ok(map.into())
}

/// `new WeakSet()`
fn construct_weak_set(vm: &Vm, args: &Args) -> Result {
    let set = new_weak(vm, args, false)?;
    add_all(vm, set, args.get(0))
}

/// `WeakMap.prototype.get`
fn weak_get(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, true)?;
    let value = table.0.borrow().get(&args.get(0)).copied();
    Ok(value.unwrap_or(Value::UNDEFINED))
}

/// `WeakMap.prototype.set`
fn weak_set(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, true)?;
    check_weak(vm, args.get(0), "as weak map key")?;
    table.0.borrow_mut().insert(args.get(0), args.get(1));
    vm.heap.add_external(24);
    Ok(args.this)
}

/// `WeakMap.prototype.getOrInsert`
fn weak_get_or_insert(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, true)?;
    check_weak(vm, args.get(0), "as weak map key")?;
    let mut entries = table.0.borrow_mut();
    Ok(*entries.entry(args.get(0)).or_insert(args.get(1)))
}

/// `WeakMap.prototype.getOrInsertComputed`
fn weak_get_or_compute(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, true)?;
    check_weak(vm, args.get(0), "as weak map key")?;
    let function = vm.to_function(args.get(1))?;
    let known = table.0.borrow().get(&args.get(0)).copied();
    if let Some(value) = known {
        return Ok(value);
    }
    let value = vm.call(function, Value::UNDEFINED, &[args.get(0)])?;
    table.0.borrow_mut().insert(args.get(0), value);
    Ok(value)
}

/// `WeakSet.prototype.add`
fn weak_add(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, false)?;
    check_weak(vm, args.get(0), "in weak set")?;
    table.0.borrow_mut().insert(args.get(0), Value::TRUE);
    vm.heap.add_external(24);
    Ok(args.this)
}

/// `WeakMap.prototype.delete`
fn weak_map_delete(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, true)?;
    let old = table.0.borrow_mut().remove(&args.get(0));
    Ok(old.is_some().into())
}

/// `WeakSet.prototype.delete`
fn weak_set_delete(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, false)?;
    let old = table.0.borrow_mut().remove(&args.get(0));
    Ok(old.is_some().into())
}

/// `WeakMap.prototype.has`
fn weak_map_has(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, true)?;
    let has = table.0.borrow().contains_key(&args.get(0));
    Ok(has.into())
}

/// `WeakSet.prototype.has`
fn weak_set_has(vm: &Vm, args: &Args) -> Result {
    let table = weak_table(vm, args, false)?;
    let has = table.0.borrow().contains_key(&args.get(0));
    Ok(has.into())
}

/// A value that may vanish.
struct WeakCell(Cell<Value>);

unsafe impl Trace for WeakCell {
    fn trace(&self, marker: &mut Marker) {
        marker.defer_weak(self);
    }
}

impl Weak for WeakCell {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        if !is_marked(marker, self.0.get()) {
            self.0.set(Value::UNDEFINED);
        }
    }
}

/// `new WeakRef()`
fn construct_weak_ref(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("WeakRef"));
    }
    if !can_be_weak(args.get(0)) {
        let message = "WeakRef: invalid target";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let proto = vm.proto_for(args.new_target, Proto::WeakRef)?;
    vm.keep_alive(args.get(0));
    let cell = vm.heap.alloc(WeakCell(Cell::new(args.get(0))));
    Ok(Object::with(vm, Kind::Object, vm.root_shape(Some(proto)), cell).into())
}

/// `WeakRef.prototype.deref`
fn deref(vm: &Vm, args: &Args) -> Result {
    let object = args.this.as_object();
    let cell = object
        .as_ref()
        .and_then(|object| object.data::<Gc<WeakCell>>());
    let Some(cell) = cell else {
        return Err(vm.fail_receiver("WeakRef", "deref"));
    };
    let value = cell.0.get();
    vm.keep_alive(value);
    Ok(value)
}

/// What a registry waits for.
struct Registration {
    /// The object that may vanish, or `undefined` once it did.
    target: Value,
    /// What the function is told.
    held: Value,
    /// What the registration can be cancelled with, or empty.
    token: Value,
}

/// The registrations of a registry.
struct Registrations(RefCell<Vec<Registration>>);

unsafe impl Trace for Registrations {
    fn trace(&self, marker: &mut Marker) {
        for registration in &*self.0.borrow() {
            registration.held.trace(marker);
        }
        marker.defer_weak(self);
    }
}

impl Weak for Registrations {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        for registration in &mut *self.0.borrow_mut() {
            if !is_marked(marker, registration.target) {
                registration.target = Value::UNDEFINED;
            }
            if !is_marked(marker, registration.token) {
                registration.token = Value::EMPTY;
            }
        }
    }
}

/// The data of a registry.
struct RegistryData {
    /// The function that is told.
    function: Value,
    /// The registrations.
    list: Gc<Registrations>,
}

unsafe impl Trace for RegistryData {
    fn trace(&self, marker: &mut Marker) {
        self.function.trace(marker);
        self.list.trace(marker);
    }
}

impl Vm {
    /// Keeps a value until the jobs ran.
    fn keep_alive(&self, value: Value) {
        self.state.kept.borrow_mut().push(value);
    }

    /// Tells registries which of their objects vanished. The host calls this
    /// between tasks.
    pub fn run_finalizers(&self) {
        let registries = self.state.registries.borrow().clone();
        for registry in registries {
            let Some(data) = registry.data::<RegistryData>() else {
                continue;
            };
            let mut gone = gc::List::new(&self.heap);
            data.list.0.borrow_mut().retain(|registration| {
                let is_gone = registration.target.is_undefined();
                if is_gone {
                    gone.push(registration.held);
                }
                !is_gone
            });
            for held in gone.iter() {
                if self
                    .call(data.function, Value::UNDEFINED, &[*held])
                    .is_err()
                {
                    let error = self.take_exception();
                    self.state.errors.borrow_mut().push(error);
                }
            }
        }
        let keep = |registry: &Obj| {
            let data = registry.data::<RegistryData>();
            data.is_some_and(|data| !data.list.0.borrow().is_empty())
        };
        self.state.registries.borrow_mut().retain(keep);
    }
}

/// `new FinalizationRegistry()`
fn construct_registry(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("FinalizationRegistry"));
    }
    let function = vm.to_function(args.get(0))?;
    let proto = vm.proto_for(args.new_target, Proto::FinalizationRegistry)?;
    let list = vm.heap.alloc(Registrations(RefCell::default()));
    let data = RegistryData { function, list };
    Ok(Object::with(vm, Kind::Object, vm.root_shape(Some(proto)), data).into())
}

/// Returns the registry a method was called on.
fn registry(vm: &Vm, args: &Args, method: &str) -> Result<Obj> {
    let object = args.this.as_object();
    object
        .filter(|object| object.data::<RegistryData>().is_some())
        .ok_or_else(|| vm.fail_receiver("FinalizationRegistry", method))
}

/// `FinalizationRegistry.prototype.register`
fn register(vm: &Vm, args: &Args) -> Result {
    let object = registry(vm, args, "register")?;
    let (target, held, token) = (args.get(0), args.get(1), args.get(2));
    if !can_be_weak(target) {
        let message = "FinalizationRegistry.prototype.register: invalid target";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    if Vm::same_value(target, held) {
        let message = "The target and the held value must not be the same";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    if !can_be_weak(token) && !token.is_undefined() {
        return Err(vm.fail(ErrorKind::Type, "Invalid unregister token"));
    }
    if let Some(data) = object.data::<RegistryData>() {
        data.list.0.borrow_mut().push(Registration {
            target,
            held,
            token: if token.is_undefined() {
                Value::EMPTY
            } else {
                token
            },
        });
    }
    let mut registries = vm.state.registries.borrow_mut();
    if !registries.contains(&object) {
        registries.push(object);
    }
    Ok(Value::UNDEFINED)
}

/// `FinalizationRegistry.prototype.unregister`
fn unregister(vm: &Vm, args: &Args) -> Result {
    let object = registry(vm, args, "unregister")?;
    if !can_be_weak(args.get(0)) {
        return Err(vm.fail(ErrorKind::Type, "Invalid unregister token"));
    }
    let Some(data) = object.data::<RegistryData>() else {
        return Ok(Value::FALSE);
    };
    let mut list = data.list.0.borrow_mut();
    let before = list.len();
    list.retain(|registration| registration.token != args.get(0));
    Ok((list.len() != before).into())
}

/// Adds the constructors and methods.
pub(super) fn install(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::Map);
    let map = vm.add_constructor("Map", 0, construct_map, proto);
    vm.add_methods(map, &[("groupBy", 2, map_group_by)]);
    vm.add_getter(map, keys.species, "[Symbol.species]", super::itself);
    let method = vm.add_method(proto, vm.key("entries"), "entries", 0, map_entries);
    let hidden = crate::shape::Attributes::HIDDEN;
    vm.put(proto, keys.iterator, method.into(), hidden);
    vm.add_methods(
        proto,
        &[
            ("clear", 0, map_clear),
            ("delete", 1, map_delete),
            ("forEach", 1, map_each),
            ("get", 1, map_get),
            ("getOrInsert", 2, map_get_or_insert),
            ("getOrInsertComputed", 2, map_get_or_compute),
            ("has", 1, map_has),
            ("keys", 0, map_keys),
            ("set", 2, map_set),
            ("values", 0, map_values),
        ],
    );
    vm.add_getter(proto, vm.key("size"), "size", map_size);
    vm.add_tag(proto, "Map");

    let proto = vm.proto(Proto::Set);
    let set = vm.add_constructor("Set", 0, construct_set, proto);
    vm.add_getter(set, keys.species, "[Symbol.species]", super::itself);
    let method = vm.add_method(proto, vm.key("values"), "values", 0, set_values);
    vm.put(proto, keys.iterator, method.into(), hidden);
    vm.put(proto, vm.key("keys"), method.into(), hidden);
    vm.add_methods(
        proto,
        &[
            ("add", 1, set_add),
            ("clear", 0, set_clear),
            ("delete", 1, set_delete),
            ("difference", 1, difference),
            ("entries", 0, set_entries),
            ("forEach", 1, set_each),
            ("has", 1, set_has),
            ("intersection", 1, intersection),
            ("isDisjointFrom", 1, is_disjoint_from),
            ("isSubsetOf", 1, is_subset_of),
            ("isSupersetOf", 1, is_superset_of),
            ("symmetricDifference", 1, symmetric_difference),
            ("union", 1, union),
        ],
    );
    vm.add_getter(proto, vm.key("size"), "size", set_size);
    vm.add_tag(proto, "Set");

    let iterators: [(Proto, &str, NativeFn, StepFn); 2] = [
        (
            Proto::MapIterator,
            "Map Iterator",
            map_iterator_next,
            map_step,
        ),
        (
            Proto::SetIterator,
            "Set Iterator",
            set_iterator_next,
            set_step,
        ),
    ];
    for (proto, name, next, step) in iterators {
        let method = vm.add_method(vm.proto(proto), vm.state.keys.next, "next", 0, next);
        add_step(method, step);
        vm.add_tag(vm.proto(proto), name);
    }

    let proto = vm.proto(Proto::WeakMap);
    vm.add_constructor("WeakMap", 0, construct_weak_map, proto);
    vm.add_methods(
        proto,
        &[
            ("delete", 1, weak_map_delete),
            ("get", 1, weak_get),
            ("getOrInsert", 2, weak_get_or_insert),
            ("getOrInsertComputed", 2, weak_get_or_compute),
            ("has", 1, weak_map_has),
            ("set", 2, weak_set),
        ],
    );
    vm.add_tag(proto, "WeakMap");
    let proto = vm.proto(Proto::WeakSet);
    vm.add_constructor("WeakSet", 0, construct_weak_set, proto);
    vm.add_methods(
        proto,
        &[
            ("add", 1, weak_add),
            ("delete", 1, weak_set_delete),
            ("has", 1, weak_set_has),
        ],
    );
    vm.add_tag(proto, "WeakSet");
    let proto = vm.proto(Proto::WeakRef);
    vm.add_constructor("WeakRef", 1, construct_weak_ref, proto);
    vm.add_methods(proto, &[("deref", 0, deref)]);
    vm.add_tag(proto, "WeakRef");
    let proto = vm.proto(Proto::FinalizationRegistry);
    vm.add_constructor("FinalizationRegistry", 1, construct_registry, proto);
    vm.add_methods(
        proto,
        &[("register", 2, register), ("unregister", 1, unregister)],
    );
    vm.add_tag(proto, "FinalizationRegistry");
}
