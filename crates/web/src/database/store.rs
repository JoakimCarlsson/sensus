//! What programs see of stores, indexes and cursors.

use super::base::{Base, Direction, Mode, Pair, Place, Shared};
use super::factory::{database, refresh_names};
use super::key::{self, Found, Key, Path, Range, Units};
use super::transaction::{
    State, What, Work, add, add_quietly, check_active, index_keys, request, show_names, transaction,
};
use crate::bind::{Class, both, call};
use crate::clone::{Message, Reach};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// The data of a store in a transaction.
pub struct StoreData {
    /// The transaction.
    transaction: Obj,
    /// Its number.
    id: u32,
    /// Its name.
    name: RefCell<Units>,
    /// Where the keys of its records are.
    path: Option<Path>,
    /// Whether it makes keys.
    makes_keys: bool,
    /// Whether it was deleted.
    is_gone: Cell<bool>,
    /// The names and numbers of its indexes.
    names: RefCell<Vec<(Units, u32)>>,
    /// The objects for its indexes by their number.
    indexes: RefCell<Vec<(u32, Obj)>>,
}

unsafe impl Trace for StoreData {
    fn trace(&self, marker: &mut Marker) {
        self.transaction.trace(marker);
        for (_, index) in &*self.indexes.borrow() {
            index.trace(marker);
        }
    }
}

impl StoreData {
    /// Returns the data for a store of a transaction.
    pub fn of(base: &Base, transaction: Obj, id: u32) -> Option<StoreData> {
        let store = base.store(id)?;
        Some(StoreData {
            transaction,
            id,
            name: RefCell::new(store.name.clone()),
            path: store.path.clone(),
            makes_keys: store.next.is_some(),
            is_gone: Cell::new(store.is_gone),
            names: RefCell::new(store.index_names()),
            indexes: RefCell::default(),
        })
    }
}

/// The data of an index in a transaction.
struct IndexData {
    /// The store.
    store: Obj,
    /// Its number.
    id: u32,
    /// Its name.
    name: RefCell<Units>,
    /// Where its keys are.
    path: Path,
    /// Whether the items of lists are keys by themselves.
    is_multi: bool,
    /// Whether no two records have the same key.
    is_unique: bool,
    /// Whether it was deleted.
    is_gone: Cell<bool>,
}

unsafe impl Trace for IndexData {
    fn trace(&self, marker: &mut Marker) {
        self.store.trace(marker);
    }
}

/// Returns the data of a store.
fn store(object: &Obj) -> &StoreData {
    data::<StoreData>(object).expect("the object is a store")
}

/// Returns the data of an index.
fn index(object: &Obj) -> &IndexData {
    data::<IndexData>(object).expect("the object is an index")
}

/// Returns the shared database of a transaction.
fn base_of(object: &Obj) -> &Shared {
    &database(&transaction(object).database).link.base
}

/// Notes that a store was deleted.
pub fn delete(object: Obj) {
    let own = store(&object);
    own.is_gone.set(true);
    own.names.borrow_mut().clear();
    for (_, one) in &*own.indexes.borrow() {
        index(one).is_gone.set(true);
    }
}

/// Reads the state of a store and its indexes again after a change was undone.
pub fn refresh(base: &Shared, object: Obj) {
    let own = store(&object);
    let base = base.lock();
    let found = base.store(own.id);
    own.is_gone.set(found.is_none());
    *own.names.borrow_mut() = found.map_or_else(Vec::new, |found| found.index_names());
    if let Some(found) = found {
        own.name.borrow_mut().clone_from(&found.name);
    }
    for (id, one) in &*own.indexes.borrow() {
        let known = found.and_then(|found| found.index(*id));
        let one = index(one);
        one.is_gone.set(known.is_none());
        if let Some(known) = known {
            one.name.borrow_mut().clone_from(&known.name);
        }
    }
}

/// Returns the number, path and kind of the indexes of a store.
pub fn indexes_of(base: &Base, id: u32) -> Vec<(u32, Path, bool)> {
    let indexes = base.store(id).into_iter().flat_map(|store| &store.indexes);
    let indexes = indexes.filter(|index| !index.is_gone);
    indexes
        .map(|index| (index.id, index.path.clone(), index.is_multi))
        .collect()
}

/// Returns where the records of a store or index object are, its transaction
/// and whether it was deleted.
fn source(object: &Obj) -> (Place, Obj, bool) {
    if let Some(own) = data::<StoreData>(object) {
        return ((own.id, None), own.transaction, own.is_gone.get());
    }
    let own = index(object);
    let around = store(&own.store);
    let is_gone = own.is_gone.get() || around.is_gone.get();
    ((around.id, Some(own.id)), around.transaction, is_gone)
}

/// Fails because a store or index was deleted.
fn gone(web: &Web) -> js::value::Thrown {
    let message = "The object store or index has been deleted.";
    web.fail_dom("InvalidStateError", message)
}

/// Returns the place and transaction of a store or index that can be used.
fn usable(web: &Web, this: Obj) -> Result<(Place, Obj)> {
    let (place, transaction, is_gone) = source(&this);
    if is_gone {
        return Err(gone(web));
    }
    check_active(web, transaction)?;
    Ok((place, transaction))
}

/// Fails unless a transaction may change records.
fn check_writable(web: &Web, object: Obj) -> Result<()> {
    if transaction(&object).mode != Mode::Read {
        return Ok(());
    }
    let message = "The transaction is read-only.";
    Err(web.fail_dom("ReadOnlyError", message))
}

/// Copies a value to be stored.
fn copy(web: &Web, change: Obj, value: Value) -> Result<(Arc<Message>, Value)> {
    let own = transaction(&change);
    own.state.set(State::Inactive);
    let packed = Message::pack_for(web, value, &[], Reach::Storage);
    if own.state.get() == State::Inactive {
        own.state.set(State::Active);
    }
    let packed = Arc::new(packed?);
    let (value, _) = packed.unpack(web)?;
    Ok((packed, value))
}

/// Fails because there is something wrong with a key.
fn bad_key(web: &Web, message: &str) -> js::value::Thrown {
    web.fail_dom("DataError", message)
}

/// Stores a record.
fn put(web: &Web, this: Obj, args: &[Value], may_replace: bool) -> Result {
    let own = store(&this);
    let (_, change) = usable(web, this)?;
    check_writable(web, change)?;
    let given = args[1];
    if own.path.is_some() && !given.is_undefined() {
        let message = "The object store uses in-line keys and the key parameter was provided.";
        return Err(bad_key(web, message));
    }
    if own.path.is_none() && !own.makes_keys && given.is_undefined() {
        let message = "The object store uses out-of-line keys and has no key generator and the key parameter was not provided.";
        return Err(bad_key(web, message));
    }
    let mut key = match given.is_undefined() {
        true => None,
        false => Some(key::need(web, given)?),
    };
    let (packed, value) = copy(web, change, args[0])?;
    let mut inside = None;
    if let Some(path) = &own.path {
        match key::extract(web, value, path, false)? {
            Found::Keys(found) => key = found.into_iter().next(),
            Found::Invalid => {
                let message = "Evaluating the object store's key path yielded a value that is not a valid key.";
                return Err(bad_key(web, message));
            }
            Found::Nothing => {
                let place = match path {
                    Path::One(place) if own.makes_keys => place,
                    _ => {
                        let message =
                            "Evaluating the object store's key path did not yield a value.";
                        return Err(bad_key(web, message));
                    }
                };
                if !key::can_store(web, value, place)? {
                    let message = "A generated key could not be inserted into the value.";
                    return Err(bad_key(web, message));
                }
                inside = Some(place.clone());
            }
        }
    }
    let indexes = indexes_of(&base_of(&change).lock(), own.id);
    let keys = match inside {
        Some(_) => Vec::new(),
        None => index_keys(web, value, &indexes)?,
    };
    let work = Work::Put {
        store: own.id,
        value: packed,
        key,
        inside,
        keys,
        may_replace,
    };
    Ok(add(web, change, this.into(), None, work).into())
}

/// Returns a direction by its name.
fn direction_of(web: &Web, value: Value) -> Direction {
    match web.string(value).as_str() {
        "nextunique" => Direction::NextUnique,
        "prev" => Direction::Prev,
        "prevunique" => Direction::PrevUnique,
        _ => Direction::Next,
    }
}

/// Asks for one record.
fn read_one(web: &Web, this: Obj, args: &[Value], what: What) -> Result {
    let (place, transaction) = usable(web, this)?;
    let work = Work::Read {
        place,
        range: Range::read(web, args[0], true)?,
        direction: Direction::Next,
        most: 1,
        what,
        is_list: false,
    };
    Ok(add(web, transaction, this.into(), None, work).into())
}

/// Returns a number of records, where nothing and 0 stand for all.
fn most_of(value: Value) -> usize {
    match value.as_number() {
        Some(count) if count > 0.0 => count as usize,
        _ => usize::MAX,
    }
}

/// Asks for several records, given what programs passed.
fn read_all(web: &Web, this: Obj, args: &[Value], what: What) -> Result {
    let (place, transaction) = usable(web, this)?;
    let given = args[0];
    let count = args.get(1).copied().unwrap_or(Value::UNDEFINED);
    let is_plain = what != What::Record && (key::is_query(web, given) || given.is_undefined());
    let (query, count, direction) = if is_plain {
        (given, count, Direction::Next)
    } else {
        let number = Interface::named("IDBObjectStore");
        let options = web.options_of(number, "getAllRecords", given)?;
        let read = |name: &str| web.field(options, name);
        (
            read("query"),
            read("count"),
            direction_of(web, read("direction")),
        )
    };
    let work = Work::Read {
        place,
        range: Range::read(web, query, false)?,
        direction,
        most: most_of(count),
        what,
        is_list: true,
    };
    Ok(add(web, transaction, this.into(), None, work).into())
}

/// Counts records.
fn count(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (place, transaction) = usable(web, this)?;
    let range = Range::read(web, args[0], false)?;
    let work = Work::Count(place, range);
    Ok(add(web, transaction, this.into(), None, work).into())
}

/// The data of a cursor.
struct CursorData {
    /// The store or index.
    source: Obj,
    /// The order of the records.
    direction: Direction,
    /// Which keys they have.
    range: Range,
    /// Whether values are left out.
    is_key_only: bool,
    /// Where it is.
    at: RefCell<Option<Pair>>,
    /// Where it is to go, if it was told.
    target: RefCell<Option<(Key, Option<Key>)>>,
    /// How many records further it goes.
    steps: Cell<u32>,
    /// Whether it is at a record.
    has_value: Cell<bool>,
    /// The key as programs see it.
    key: Cell<Value>,
    /// The key of the record as programs see it.
    primary: Cell<Value>,
    /// The value.
    value: Cell<Value>,
    /// The request that returned it.
    request: Cell<Option<Obj>>,
}

unsafe impl Trace for CursorData {
    fn trace(&self, marker: &mut Marker) {
        self.source.trace(marker);
        self.key.trace(marker);
        self.primary.trace(marker);
        self.value.trace(marker);
        self.request.trace(marker);
    }
}

/// Returns the data of a cursor.
fn cursor(object: &Obj) -> &CursorData {
    data::<CursorData>(object).expect("the object is a cursor")
}

/// Asks for a cursor.
fn open_cursor(web: &Web, this: Obj, args: &[Value], is_key_only: bool) -> Result {
    let (_, transaction) = usable(web, this)?;
    let made = CursorData {
        source: this,
        direction: direction_of(web, args[1]),
        range: Range::read(web, args[0], false)?,
        is_key_only,
        at: RefCell::default(),
        target: RefCell::default(),
        steps: Cell::new(1),
        has_value: Cell::new(false),
        key: Cell::new(Value::UNDEFINED),
        primary: Cell::new(Value::UNDEFINED),
        value: Cell::new(Value::UNDEFINED),
        request: Cell::new(None),
    };
    let interface = if is_key_only {
        Interface::named("IDBCursor")
    } else {
        Interface::named("IDBCursorWithValue")
    };
    let global = database(&self::transaction(&transaction).database).global;
    let realm = web.realm_of_window(global);
    let made = web.in_realm(realm, || web.new_platform(interface, made));
    let asked = add(web, transaction, this.into(), None, Work::Step(made));
    cursor(&made).request.set(Some(asked));
    Ok(asked.into())
}

/// Moves a cursor. Returns it, or `null` at the end.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn step(web: &Web, base: &Shared, object: Obj) -> Result {
    let own = cursor(&object);
    let (place, _, _) = source(&own.source);
    let target = own.target.take();
    let mut at = own.at.borrow().clone();
    let value = {
        let base = base.lock();
        for _ in 0..own.steps.get() {
            at = base.step(
                place,
                &own.range,
                own.direction,
                at.as_ref(),
                target.as_ref(),
            );
            if at.is_none() {
                break;
            }
        }
        let is_wanted = !own.is_key_only;
        let found = at.as_ref().filter(|_| is_wanted);
        found.and_then(|(_, primary)| base.value(place.0, primary))
    };
    let Some(pair) = at else {
        own.key.set(Value::UNDEFINED);
        own.primary.set(Value::UNDEFINED);
        own.value.set(Value::UNDEFINED);
        return Ok(Value::NULL);
    };
    own.key.set(pair.0.show(web)?);
    own.primary.set(pair.1.show(web)?);
    own.value.set(match value {
        Some(value) => value.unpack(web)?.0,
        None => Value::UNDEFINED,
    });
    *own.at.borrow_mut() = Some(pair);
    own.has_value.set(true);
    Ok(object.into())
}

/// Returns the transaction of a cursor whose source is there.
fn cursor_transaction(web: &Web, own: &CursorData) -> Result<Obj> {
    let (_, transaction, is_gone) = source(&own.source);
    check_active(web, transaction)?;
    if is_gone {
        return Err(gone(web));
    }
    Ok(transaction)
}

/// Fails unless a cursor is at a record.
fn check_value(web: &Web, own: &CursorData) -> Result<()> {
    if own.has_value.get() {
        return Ok(());
    }
    let message = "The cursor is being iterated or has iterated past its end.";
    Err(web.fail_dom("InvalidStateError", message))
}

/// Moves a cursor by some records or to a key.
fn go_on(web: &Web, this: Obj, change: Obj, steps: u32, target: Option<(Key, Option<Key>)>) {
    let own = cursor(&this);
    own.has_value.set(false);
    own.steps.set(steps);
    *own.target.borrow_mut() = target;
    let asked = own.request.get();
    if let Some(asked) = &asked {
        request(asked).is_done.set(false);
    }
    add(web, change, own.source.into(), asked, Work::Step(this));
}

/// Moves a cursor by some records.
fn advance_cursor(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = cursor(&this);
    let steps = args[0].as_number().unwrap_or(0.0) as u32;
    if steps == 0 {
        let message = "A count argument with value 0 (zero) was supplied, must be greater than 0.";
        return Err(web.fail(js::vm::ErrorKind::Type, message));
    }
    let change = cursor_transaction(web, own)?;
    check_value(web, own)?;
    go_on(web, this, change, steps, None);
    Ok(Value::UNDEFINED)
}

/// Moves a cursor to the next record or a key.
fn continue_to(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = cursor(&this);
    let change = cursor_transaction(web, own)?;
    check_value(web, own)?;
    let mut target = None;
    if !args[0].is_undefined() {
        let key = key::need(web, args[0])?;
        let is_back = matches!(own.direction, Direction::Prev | Direction::PrevUnique);
        if let Some((at, _)) = &*own.at.borrow() {
            if !is_back && key <= *at {
                let message = "The parameter is less than or equal to this cursor's position.";
                return Err(bad_key(web, message));
            }
            if is_back && key >= *at {
                let message = "The parameter is greater than or equal to this cursor's position.";
                return Err(bad_key(web, message));
            }
        }
        target = Some((key, None));
    }
    go_on(web, this, change, 1, target);
    Ok(Value::UNDEFINED)
}

/// Moves a cursor of an index to a key and the key of a record.
fn continue_to_primary(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = cursor(&this);
    let change = cursor_transaction(web, own)?;
    let is_index = data::<IndexData>(&own.source).is_some();
    if !is_index || !matches!(own.direction, Direction::Next | Direction::Prev) {
        let message =
            "The cursor's source is not an index or its direction is not 'next' or 'prev'.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    check_value(web, own)?;
    let key = key::need(web, args[0])?;
    let primary = key::need(web, args[1])?;
    let wanted = (key, primary);
    if let Some(at) = &*own.at.borrow() {
        let is_ahead = match own.direction {
            Direction::Next => wanted > *at,
            _ => wanted < *at,
        };
        if !is_ahead {
            let message = "The parameters are not ahead of this cursor's position.";
            return Err(bad_key(web, message));
        }
    }
    go_on(web, this, change, 1, Some((wanted.0, Some(wanted.1))));
    Ok(Value::UNDEFINED)
}

/// Returns the transaction, store and key of the record a cursor is at, which
/// is to be changed.
fn at_record(web: &Web, own: &CursorData) -> Result<(Obj, Obj, Key)> {
    let (_, change, is_gone) = source(&own.source);
    check_active(web, change)?;
    check_writable(web, change)?;
    if is_gone {
        return Err(gone(web));
    }
    check_value(web, own)?;
    if own.is_key_only {
        let message = "The cursor is a key cursor.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let around = match data::<IndexData>(&own.source) {
        Some(index) => index.store,
        None => own.source,
    };
    let primary = own.at.borrow().as_ref().map(|(_, primary)| primary.clone());
    let primary = primary.ok_or_else(|| gone(web))?;
    Ok((change, around, primary))
}

/// Replaces the value of the record a cursor is at.
fn update(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (change, around, primary) = at_record(web, cursor(&this))?;
    let (packed, value) = copy(web, change, args[0])?;
    let around = store(&around);
    if let Some(path) = &around.path {
        let found = key::extract(web, value, path, false)?;
        if !matches!(&found, Found::Keys(keys) if keys.first() == Some(&primary)) {
            let message = "The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor's effective key.";
            return Err(bad_key(web, message));
        }
    }
    let indexes = indexes_of(&base_of(&change).lock(), around.id);
    let work = Work::Put {
        store: around.id,
        value: packed,
        key: Some(primary),
        inside: None,
        keys: index_keys(web, value, &indexes)?,
        may_replace: true,
    };
    Ok(add(web, change, this.into(), None, work).into())
}

/// Deletes the record a cursor is at.
fn delete_at(web: &Web, this: Obj, _: &[Value]) -> Result {
    let (change, around, primary) = at_record(web, cursor(&this))?;
    let work = Work::Delete(store(&around).id, Range::only(primary));
    Ok(add(web, change, this.into(), None, work).into())
}

/// Returns the transaction of a store that can be changed itself.
fn changing(web: &Web, own: &StoreData) -> Result<Obj> {
    let change = own.transaction;
    if transaction(&change).mode != Mode::Upgrade {
        let message = "The database is not running a version change transaction.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if own.is_gone.get() {
        return Err(gone(web));
    }
    check_active(web, change)?;
    Ok(change)
}

/// Fails because there is an index or store with a name.
fn taken(web: &Web) -> js::value::Thrown {
    let message = "An object store or index with the specified name already exists.";
    web.fail_dom("ConstraintError", message)
}

/// Returns the object for an index of a store.
fn index_object(web: &Web, this: Obj, id: u32) -> Option<Obj> {
    let own = store(&this);
    let known = own
        .indexes
        .borrow()
        .iter()
        .find(|(known, _)| *known == id)
        .copied();
    if let Some((_, object)) = known {
        return Some(object);
    }
    let made = {
        let base = base_of(&own.transaction).lock();
        let found = base.store(own.id)?.index(id)?;
        IndexData {
            store: this,
            id,
            name: RefCell::new(found.name.clone()),
            path: found.path.clone(),
            is_multi: found.is_multi,
            is_unique: found.is_unique,
            is_gone: Cell::new(found.is_gone),
        }
    };
    let made = web.new_platform(Interface::named("IDBIndex"), made);
    own.indexes.borrow_mut().push((id, made));
    Some(made)
}

/// Makes an index.
fn create_index(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = store(&this);
    let change = changing(web, own)?;
    let name = key::units(args[0]);
    if own.names.borrow().iter().any(|(known, _)| *known == name) {
        return Err(taken(web));
    }
    let path = Path::read(web, args[1])?;
    let how = (web.flag(args[2], "multiEntry"), web.flag(args[2], "unique"));
    if how.0 && matches!(path, Path::Many(_)) {
        let message = "The keyPath argument was an array and the multiEntry option is true.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    let id = {
        let mut base = base_of(&change).lock();
        let id = base.add_index(transaction(&change).id, own.id, (name, path), how);
        let store = base.store(own.id);
        *own.names.borrow_mut() = store.map_or_else(Vec::new, |store| store.index_names());
        id
    };
    add_quietly(web, change, Work::Fill(own.id, id));
    let made = index_object(web, this, id).expect("the index was made");
    Ok(made.into())
}

/// Returns the number of an index by its name.
fn find_index(web: &Web, own: &StoreData, name: Value) -> Result<u32> {
    let name = key::units(name);
    let names = own.names.borrow();
    let found = names.iter().find(|(known, _)| *known == name);
    found.map(|(_, id)| *id).ok_or_else(|| {
        let message = "The specified index was not found.";
        web.fail_dom("NotFoundError", message)
    })
}

/// Deletes an index.
fn delete_index(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = store(&this);
    let change = changing(web, own)?;
    let id = find_index(web, own, args[0])?;
    base_of(&change)
        .lock()
        .drop_index(transaction(&change).id, own.id, id);
    own.names.borrow_mut().retain(|(_, known)| *known != id);
    if let Some((_, one)) = own.indexes.borrow().iter().find(|(known, _)| *known == id) {
        index(one).is_gone.set(true);
    }
    Ok(Value::UNDEFINED)
}

/// Returns an index.
fn get_index(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = store(&this);
    if own.is_gone.get() {
        return Err(gone(web));
    }
    if transaction(&own.transaction).state.get() == State::Finished {
        let message = "The transaction has finished.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let id = find_index(web, own, args[0])?;
    let made = index_object(web, this, id).expect("the index is there");
    Ok(made.into())
}

/// Renames a store.
fn rename_store(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = store(&this);
    let change = changing(web, own)?;
    let name = key::units(args[0]);
    if *own.name.borrow() == name {
        return Ok(Value::UNDEFINED);
    }
    let owner = transaction(&change).database;
    let names = &database(&owner).names;
    if names.borrow().iter().any(|(known, _)| *known == name) {
        return Err(taken(web));
    }
    base_of(&change)
        .lock()
        .name_store(transaction(&change).id, own.id, name.clone());
    *own.name.borrow_mut() = name;
    refresh_names(owner);
    Ok(Value::UNDEFINED)
}

/// Renames an index.
fn rename_index(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = index(&this);
    let around = store(&own.store);
    if own.is_gone.get() {
        return Err(gone(web));
    }
    let change = changing(web, around)?;
    let name = key::units(args[0]);
    if *own.name.borrow() == name {
        return Ok(Value::UNDEFINED);
    }
    if around
        .names
        .borrow()
        .iter()
        .any(|(known, _)| *known == name)
    {
        return Err(taken(web));
    }
    let id = transaction(&change).id;
    base_of(&change)
        .lock()
        .name_index(id, around.id, own.id, name.clone());
    let mut names = around.names.borrow_mut();
    names.retain(|(_, known)| *known != own.id);
    names.push((name.clone(), own.id));
    names.sort();
    *own.name.borrow_mut() = name;
    Ok(Value::UNDEFINED)
}

/// Returns the path of a store or index, which is always the same object.
fn show_path(web: &Web, this: Obj, path: Option<&Path>) -> Result {
    match path {
        None => Ok(Value::NULL),
        Some(path @ Path::Many(_)) => web.kept(this, "keyPath", || {
            let list = path.show(web).as_object();
            Ok(list.expect("it is a list"))
        }),
        Some(path) => Ok(path.show(web)),
    }
}

/// The data of an `IDBRecord`: its key, that of the record and the value.
struct RecordData([Value; 3]);

unsafe impl Trace for RecordData {
    fn trace(&self, marker: &mut Marker) {
        self.0.iter().for_each(|value| value.trace(marker));
    }
}

/// Makes the object for a record.
///
/// # Errors
///
/// Fails when there is not enough memory.
pub fn new_record(web: &Web, pair: &Pair, value: Value) -> Result {
    let made = RecordData([pair.0.show(web)?, pair.1.show(web)?, value]);
    let interface = Interface::named("IDBRecord");
    Ok(web.new_platform(interface, made).into())
}

/// Returns a part of a record.
fn part<const AT: usize>(_: &Web, this: Obj, _: &[Value]) -> Result {
    let own = data::<RecordData>(&this).expect("the interface was checked");
    Ok(own.0[AT])
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "IDBObjectStore",
        &[
            both(
                "name",
                |web, this, _| Ok(key::show_units(web, &store(&this).name.borrow())),
                rename_store,
            ),
            call("keyPath", |web, this, _| {
                show_path(web, this, store(&this).path.as_ref())
            }),
            call("indexNames", |web, this, _| {
                let names = store(&this).names.borrow().clone();
                Ok(show_names(web, &names))
            }),
            call("transaction", |_, this, _| {
                Ok(store(&this).transaction.into())
            }),
            call("autoIncrement", |_, this, _| {
                Ok(store(&this).makes_keys.into())
            }),
            call("put", |web, this, args| put(web, this, args, true)),
            call("add", |web, this, args| put(web, this, args, false)),
            call("delete", |web, this, args| {
                let (place, change) = usable(web, this)?;
                check_writable(web, change)?;
                let work = Work::Delete(place.0, Range::read(web, args[0], true)?);
                Ok(add(web, change, this.into(), None, work).into())
            }),
            call("clear", |web, this, _| {
                let (place, change) = usable(web, this)?;
                check_writable(web, change)?;
                Ok(add(web, change, this.into(), None, Work::Clear(place.0)).into())
            }),
            call("index", get_index),
            call("createIndex", create_index),
            call("deleteIndex", delete_index),
        ],
    ),
    (
        "IDBObjectStore IDBIndex",
        &[
            call("get", |web, this, args| {
                read_one(web, this, args, What::Value)
            }),
            call("getKey", |web, this, args| {
                read_one(web, this, args, What::Key)
            }),
            call("getAll", |web, this, args| {
                read_all(web, this, args, What::Value)
            }),
            call("getAllKeys", |web, this, args| {
                read_all(web, this, args, What::Key)
            }),
            call("getAllRecords", |web, this, args| {
                read_all(web, this, args, What::Record)
            }),
            call("count", count),
            call("openCursor", |web, this, args| {
                open_cursor(web, this, args, false)
            }),
            call("openKeyCursor", |web, this, args| {
                open_cursor(web, this, args, true)
            }),
        ],
    ),
    (
        "IDBIndex",
        &[
            both(
                "name",
                |web, this, _| Ok(key::show_units(web, &index(&this).name.borrow())),
                rename_index,
            ),
            call("objectStore", |_, this, _| Ok(index(&this).store.into())),
            call("keyPath", |web, this, _| {
                show_path(web, this, Some(&index(&this).path))
            }),
            call("multiEntry", |_, this, _| Ok(index(&this).is_multi.into())),
            call("unique", |_, this, _| Ok(index(&this).is_unique.into())),
        ],
    ),
    (
        "IDBCursor",
        &[
            call("source", |_, this, _| Ok(cursor(&this).source.into())),
            call("direction", |web, this, _| {
                Ok(web.text(match cursor(&this).direction {
                    Direction::Next => "next",
                    Direction::NextUnique => "nextunique",
                    Direction::Prev => "prev",
                    Direction::PrevUnique => "prevunique",
                }))
            }),
            call("key", |_, this, _| Ok(cursor(&this).key.get())),
            call("primaryKey", |_, this, _| Ok(cursor(&this).primary.get())),
            call("request", |_, this, _| {
                Ok(cursor(&this).request.get().map_or(Value::NULL, Value::from))
            }),
            call("advance", advance_cursor),
            call("continue", continue_to),
            call("continuePrimaryKey", continue_to_primary),
            call("update", update),
            call("delete", delete_at),
        ],
    ),
    (
        "IDBCursorWithValue",
        &[call("value", |_, this, _| Ok(cursor(&this).value.get()))],
    ),
    (
        "IDBRecord",
        &[
            call("key", part::<0>),
            call("primaryKey", part::<1>),
            call("value", part::<2>),
        ],
    ),
];
