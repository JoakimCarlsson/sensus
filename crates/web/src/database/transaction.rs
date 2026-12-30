//! Requests, and the transactions that carry them out one after another.

use super::base::{Direction, Mode, Pair, Place, Record};
use super::factory::{self, database};
use super::key::{self, Found, Key, Path, Range, Units};
use super::store::{self, StoreData};
use crate::bind::{Class, call};
use crate::clone::Message;
use crate::error::new_exception;
use crate::event::{self, flag};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;

/// Which part of records is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// The key of the record.
    Key,
    /// The value.
    Value,
    /// Everything.
    Record,
}

/// Something to do in a transaction.
pub enum Work {
    /// Store a record.
    Put {
        /// The store.
        store: u32,
        /// The value.
        value: Arc<Message>,
        /// The key, unless one is to be made.
        key: Option<Key>,
        /// Where in the value a key that is made goes.
        inside: Option<Units>,
        /// The keys in indexes.
        keys: Vec<(u32, Key)>,
        /// Whether it may replace another record.
        may_replace: bool,
    },
    /// Return records.
    Read {
        /// Where they are.
        place: Place,
        /// Which keys they have.
        range: Range,
        /// Their order.
        direction: Direction,
        /// How many there are at most.
        most: usize,
        /// What is returned of each.
        what: What,
        /// Whether a list is returned.
        is_list: bool,
    },
    /// Count records.
    Count(Place, Range),
    /// Delete records of a store.
    Delete(u32, Range),
    /// Delete all records of a store.
    Clear(u32),
    /// Move a cursor.
    Step(Obj),
    /// Put the records of a store into a new index.
    Fill(u32, u32),
}

/// The data of a request.
pub struct RequestData {
    /// Whether it is over.
    pub is_done: Cell<bool>,
    /// What it returned.
    pub result: Cell<Value>,
    /// Why it failed.
    pub error: Cell<Value>,
    /// The store, index or cursor it was made with.
    source: Value,
    /// The transaction it is part of.
    pub transaction: Cell<Option<Obj>>,
    /// The global object it belongs to.
    pub global: Obj,
    /// What only requests for databases have.
    pub opening: Option<factory::Opening>,
}

unsafe impl Trace for RequestData {
    fn trace(&self, marker: &mut Marker) {
        self.result.trace(marker);
        self.error.trace(marker);
        self.source.trace(marker);
        self.transaction.trace(marker);
        self.global.trace(marker);
    }
}

/// Returns the data of a request.
pub fn request(object: &Obj) -> &RequestData {
    data::<RequestData>(object).expect("the object is a request")
}

/// Makes a request.
pub fn new_request(
    web: &Web,
    source: Value,
    transaction: Option<Obj>,
    opening: Option<factory::Opening>,
) -> Obj {
    let interface = if opening.is_some() {
        Interface::named("IDBOpenDBRequest")
    } else {
        Interface::named("IDBRequest")
    };
    let made = RequestData {
        is_done: Cell::new(false),
        result: Cell::new(Value::UNDEFINED),
        error: Cell::new(Value::NULL),
        source,
        transaction: Cell::new(transaction),
        global: web.realm().global,
        opening,
    };
    web.new_platform(interface, made)
}

impl RequestData {
    /// Ends the request with what it returned or why it failed.
    pub fn settle(&self, outcome: std::result::Result<Value, Value>) {
        let (result, error) = match outcome {
            Ok(result) => (result, Value::NULL),
            Err(error) => (Value::UNDEFINED, error),
        };
        self.is_done.set(true);
        self.result.set(result);
        self.error.set(error);
    }
}

/// How far a transaction is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// Requests can be made.
    Active,
    /// It waits for its requests.
    Inactive,
    /// It takes no more requests.
    Committing,
    /// It is over.
    Finished,
}

/// The data of a transaction.
pub struct TransactionData {
    /// The connection.
    pub database: Obj,
    /// Its number in the database.
    pub id: u32,
    /// What it may do.
    pub mode: Mode,
    /// How safe its changes are to be, as the program said.
    durability: String,
    /// How far it is.
    pub state: Cell<State>,
    /// Why it was undone.
    error: Cell<Value>,
    /// What is to be done, with the requests for it.
    queue: RefCell<VecDeque<(Option<Obj>, Work)>>,
    /// The names and numbers of the stores it may use.
    scope: Vec<(Units, u32)>,
    /// The objects for stores by their number.
    stores: RefCell<Vec<(u32, Obj)>>,
    /// Whether the transactions before it are over.
    is_started: Cell<bool>,
    /// Whether there is a task that does the next thing.
    is_busy: Cell<bool>,
    /// The request to open the database whose version it changes.
    opener: Option<Obj>,
}

unsafe impl Trace for TransactionData {
    fn trace(&self, marker: &mut Marker) {
        self.database.trace(marker);
        self.error.trace(marker);
        self.opener.trace(marker);
        for (request, work) in &*self.queue.borrow() {
            request.trace(marker);
            if let Work::Step(cursor) = work {
                cursor.trace(marker);
            }
        }
        for (_, store) in &*self.stores.borrow() {
            store.trace(marker);
        }
    }
}

/// Returns the data of a transaction.
pub fn transaction(object: &Obj) -> &TransactionData {
    data::<TransactionData>(object).expect("the object is a transaction")
}

/// Makes a transaction with some stores.
pub fn new_transaction(
    web: &Web,
    owner: Obj,
    mode: Mode,
    scope: Vec<(Units, u32)>,
    (durability, opener): (String, Option<Obj>),
) -> Obj {
    let own = database(&owner);
    let ids = scope.iter().map(|(_, id)| *id).collect();
    let id = own
        .link
        .base
        .lock()
        .begin(own.link.address.clone(), mode, ids);
    let made = TransactionData {
        database: owner,
        id,
        mode,
        durability,
        state: Cell::new(State::Active),
        error: Cell::new(Value::NULL),
        queue: RefCell::default(),
        scope,
        stores: RefCell::default(),
        is_started: Cell::new(false),
        is_busy: Cell::new(false),
        opener,
    };
    let object = web.new_platform(Interface::named("IDBTransaction"), made);
    own.transactions.borrow_mut().push(object);
    object
}

/// Returns what an event goes to after a request or transaction.
pub fn parent_of(object: Obj) -> Option<Obj> {
    if let Some(request) = data::<RequestData>(&object) {
        return request.transaction.get();
    }
    data::<TransactionData>(&object).map(|own| own.database)
}

/// Runs a function with an object in a task of the global object of a
/// connection.
fn later(web: &Web, owner: Obj, object: Obj, work: fn(&Web, Obj)) {
    let global = database(&owner).global;
    web.queue_task(vec![global.erase(), object.erase()], move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        web.in_realm(web.realm_of_window(global), || work(web, object));
    });
}

/// Fails unless requests can be made in a transaction.
///
/// # Errors
///
/// Fails if none can be made.
pub fn check_active(web: &Web, object: Obj) -> Result<()> {
    if transaction(&object).state.get() == State::Active {
        return Ok(());
    }
    let message = "The transaction is not active.";
    Err(web.fail_dom("TransactionInactiveError", message))
}

/// Adds something to do to a transaction. Returns the request for it, which is
/// the one given or a new one of a source.
pub fn add(web: &Web, object: Obj, source: Value, again: Option<Obj>, work: Work) -> Obj {
    let made = again.unwrap_or_else(|| new_request(web, source, Some(object), None));
    let own = transaction(&object);
    own.queue.borrow_mut().push_back((Some(made), work));
    advance(web, object);
    made
}

/// Adds something to do to a transaction that nobody waits for.
pub fn add_quietly(web: &Web, object: Obj, work: Work) {
    let own = transaction(&object);
    own.queue.borrow_mut().push_back((None, work));
    advance(web, object);
}

/// Goes on with a transaction: does the next thing soon, or ends it.
pub fn advance(web: &Web, object: Obj) {
    let own = transaction(&object);
    if own.state.get() == State::Finished || own.is_busy.get() {
        return;
    }
    if !own.is_started.get() {
        let can_run = database(&own.database).link.base.lock().can_run(own.id);
        if !can_run {
            return;
        }
        own.is_started.set(true);
    }
    if own.queue.borrow().is_empty() {
        if own.state.get() != State::Active {
            commit(web, object);
        }
        return;
    }
    own.is_busy.set(true);
    later(web, own.database, object, run_next);
}

/// Does the next thing in a transaction and tells its request.
fn run_next(web: &Web, object: Obj) {
    let own = transaction(&object);
    own.is_busy.set(false);
    if own.state.get() == State::Finished {
        return;
    }
    let next = own.queue.borrow_mut().pop_front();
    let Some((made, work)) = next else { return };
    let outcome = run(web, object, work).map_err(|_| web.take_exception());
    match made {
        Some(made) => {
            request(&made).settle(outcome);
            tell(web, object, made);
        }
        None => {
            if let Err(error) = outcome {
                abort(web, object, error);
            }
        }
    }
    advance(web, object);
}

/// Tells a request of a transaction that it is over.
fn tell(web: &Web, object: Obj, made: Obj) {
    let error = request(&made).error.get();
    let (kind, flags) = if error.is_null() {
        ("success", 0)
    } else {
        ("error", flag::BUBBLES | flag::CANCELABLE)
    };
    let event = event::new_event(web, event::EVENT, kind, flags, &[]);
    let (is_fine, has_thrown) = dispatch_active(web, object, made, event);
    let state = transaction(&object).state.get();
    if state == State::Finished {
        return;
    }
    if has_thrown && state != State::Committing {
        let message = "Uncaught exception in event handler.";
        abort(
            web,
            object,
            new_exception(web, "AbortError", message).into(),
        );
    } else if !error.is_null() && is_fine {
        abort(web, object, error);
    }
}

/// Tells an object about an event while a transaction takes requests. Returns
/// whether nobody stopped what comes next and whether a program failed.
pub fn dispatch_active(web: &Web, object: Obj, target: Obj, event: Obj) -> (bool, bool) {
    let own = transaction(&object);
    if own.state.get() == State::Inactive {
        own.state.set(State::Active);
    }
    let before = web.failures.get();
    let is_fine = event::dispatch(web, target, event);
    if own.state.get() == State::Active {
        own.state.set(State::Inactive);
    }
    (is_fine, web.failures.get() != before)
}

/// Fails with an exception about a rule that was broken.
fn broken(web: &Web, message: &str) -> js::value::Thrown {
    web.fail_dom("ConstraintError", message)
}

/// Returns the keys of a value in indexes, given by their number, path and
/// whether they take lists apart.
///
/// # Errors
///
/// Fails when reading the value does.
pub fn index_keys(
    web: &Web,
    value: Value,
    indexes: &[(u32, Path, bool)],
) -> Result<Vec<(u32, Key)>> {
    let mut keys = Vec::new();
    for (id, path, is_multi) in indexes {
        if let Found::Keys(found) = key::extract(web, value, path, *is_multi)? {
            keys.extend(found.into_iter().map(|key| (*id, key)));
        }
    }
    Ok(keys)
}

/// Does something in a transaction and returns the result for its request.
fn run(web: &Web, object: Obj, work: Work) -> Result {
    let own = transaction(&object);
    let base = &database(&own.database).link.base;
    match work {
        Work::Put {
            store,
            mut value,
            key,
            inside,
            mut keys,
            may_replace,
        } => {
            let next = base.lock().store(store).and_then(|own| own.next);
            let key = match key {
                Some(key) => {
                    base.lock().skip_keys(own.id, store, &key);
                    key
                }
                None => {
                    let made = base.lock().make_key(own.id, store);
                    made.ok_or_else(|| broken(web, "The key generator has no keys left."))?
                }
            };
            if let Some(inside) = inside {
                let (copy, _) = value.unpack(web)?;
                key::store(web, copy, &inside, &key)?;
                value = Arc::new(Message::pack(web, copy, &[])?);
                let indexes = store::indexes_of(&base.lock(), store);
                keys = index_keys(web, copy, &indexes)?;
            }
            let shown = key.show(web)?;
            let record = Record { value, keys };
            let done = base.lock().put(own.id, store, key, record, may_replace);
            if let Err(why) = done {
                base.lock().reset_keys(store, next);
                return Err(broken(web, why));
            }
            Ok(shown)
        }
        Work::Read {
            place,
            range,
            direction,
            most,
            what,
            is_list,
        } => {
            let found = find(&base.lock(), place, &range, direction, (most, what));
            if !is_list {
                return match found.into_iter().next() {
                    Some(found) => show(web, found, what),
                    None => Ok(Value::UNDEFINED),
                };
            }
            let list = web.new_array(&[]);
            for found in found {
                let shown = show(web, found, what)?;
                web.push(list, shown);
            }
            Ok(list.into())
        }
        Work::Count(place, range) => {
            let count = base.lock().count(place, &range);
            Ok(Value::number(count as f64))
        }
        Work::Delete(store, range) => {
            base.lock().delete(own.id, store, &range);
            Ok(Value::UNDEFINED)
        }
        Work::Clear(store) => {
            base.lock().clear(own.id, store);
            Ok(Value::UNDEFINED)
        }
        Work::Step(cursor) => store::step(web, base, cursor),
        Work::Fill(store, index) => {
            let (records, wanted) = {
                let base = base.lock();
                let own = base.store(store).and_then(|own| own.index(index));
                let wanted = own.map(|own| (index, own.path.clone(), own.is_multi));
                (base.records(store), Vec::from_iter(wanted))
            };
            let mut keys = Vec::with_capacity(records.len());
            for (key, value) in records {
                let (value, _) = value.unpack(web)?;
                let found = index_keys(web, value, &wanted)?;
                keys.push((key, found.into_iter().map(|(_, key)| key).collect()));
            }
            if base.lock().fill_index(store, index, keys) {
                return Ok(Value::UNDEFINED);
            }
            let message = "Unable to add key to index: at least one key does not satisfy the uniqueness requirements.";
            Err(broken(web, message))
        }
    }
}

/// A record that was found, with its value if that is asked for.
type Hit = (Pair, Option<Arc<Message>>);

/// Finds records.
fn find(
    base: &super::base::Base,
    place: Place,
    range: &Range,
    direction: Direction,
    (most, what): (usize, What),
) -> Vec<Hit> {
    let pairs = base.find(place, range, direction, most);
    let pairs = pairs.into_iter().map(|pair| {
        let value = (what != What::Key).then(|| base.value(place.0, &pair.1));
        (pair, value.flatten())
    });
    pairs.collect()
}

/// Returns what programs see of a record that was found.
fn show(web: &Web, (pair, value): Hit, what: What) -> Result {
    let value = match &value {
        Some(value) => value.unpack(web)?.0,
        None => Value::UNDEFINED,
    };
    match what {
        What::Key => pair.1.show(web),
        What::Value => Ok(value),
        What::Record => store::new_record(web, &pair, value),
    }
}

/// Ends a transaction and keeps what it did.
fn commit(web: &Web, object: Obj) {
    let own = transaction(&object);
    own.state.set(State::Committing);
    own.is_busy.set(true);
    database(&own.database).link.base.lock().end(own.id, true);
    later(web, own.database, object, |web, object| {
        let own = transaction(&object);
        own.state.set(State::Finished);
        leave(object);
        event::fire(web, object, "complete", 0);
        if let Some(opener) = own.opener {
            factory::upgraded(web, opener, own.database, true);
        }
        factory::close_if_over(web, own.database);
    });
}

/// Takes a transaction that is over from its connection.
fn leave(object: Obj) {
    let own = transaction(&object);
    let owner = database(&own.database);
    owner.transactions.borrow_mut().retain(|one| *one != object);
    if own.opener.is_some() {
        owner.upgrade.set(None);
    }
}

/// Undoes a transaction because of an error, or `null` if the program asked
/// for it.
pub fn abort(web: &Web, object: Obj, error: Value) {
    let own = transaction(&object);
    if own.state.replace(State::Finished) == State::Finished {
        return;
    }
    own.error.set(error);
    let owner = database(&own.database);
    owner.link.base.lock().end(own.id, false);
    if own.opener.is_some() {
        factory::refresh(own.database);
        owner.is_closing.set(true);
        for (_, store) in &*own.stores.borrow() {
            store::refresh(&owner.link.base, *store);
        }
    }
    let waiting = own.queue.take();
    for made in waiting.into_iter().filter_map(|(made, _)| made) {
        let message = "The transaction was aborted, so the request cannot be fulfilled.";
        let error = new_exception(web, "AbortError", message);
        request(&made).settle(Err(error.into()));
        later(web, own.database, made, |web, made| {
            event::fire(web, made, "error", flag::BUBBLES | flag::CANCELABLE);
        });
    }
    later(web, own.database, object, |web, object| {
        let own = transaction(&object);
        leave(object);
        event::fire(web, object, "abort", flag::BUBBLES);
        if let Some(opener) = own.opener {
            factory::upgraded(web, opener, own.database, false);
        }
        factory::close_if_over(web, own.database);
    });
}

/// Lets transactions that were made by the program that ended take no more
/// requests.
pub fn settle_new(web: &Web) {
    for object in web.roots.new_transactions.take() {
        let own = transaction(&object);
        if own.state.get() == State::Active {
            own.state.set(State::Inactive);
        }
        advance(web, object);
    }
}

/// Returns the object for a store of a transaction.
pub fn store_object(web: &Web, object: Obj, id: u32) -> Option<Obj> {
    let own = transaction(&object);
    let known = own
        .stores
        .borrow()
        .iter()
        .find(|(known, _)| *known == id)
        .copied();
    if let Some((_, store)) = known {
        return Some(store);
    }
    let made = StoreData::of(&database(&own.database).link.base.lock(), object, id)?;
    let made = web.new_platform(Interface::named("IDBObjectStore"), made);
    own.stores.borrow_mut().push((id, made));
    Some(made)
}

/// Returns a store by its name.
fn object_store(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = transaction(&this);
    if own.state.get() == State::Finished {
        let message = "The transaction has finished.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let name = key::units(args[0]);
    let names = names_of(own);
    let found = names.iter().find(|(known, _)| *known == name);
    let found = found.and_then(|(_, id)| store_object(web, this, *id));
    found.map(Value::from).ok_or_else(|| {
        let message = "The specified object store was not found.";
        web.fail_dom("NotFoundError", message)
    })
}

/// Returns the names and numbers of the stores a transaction may use.
fn names_of(own: &TransactionData) -> Vec<(Units, u32)> {
    if own.mode == Mode::Upgrade {
        return database(&own.database).names.borrow().clone();
    }
    own.scope.clone()
}

/// Returns a list of names as programs see it.
pub fn show_names(web: &Web, names: &[(Units, u32)]) -> Value {
    let names = names.iter();
    let names = names.map(|(name, _)| name.clone());
    crate::dialog::new_names(web, names.collect()).into()
}

/// Returns a part of a request that is over.
fn read(web: &Web, this: Obj, part: fn(&RequestData) -> Value) -> Result {
    let own = request(&this);
    if own.is_done.get() {
        return Ok(part(own));
    }
    let message = "The request has not finished.";
    Err(web.fail_dom("InvalidStateError", message))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "IDBRequest",
        &[
            call("result", |web, this, _| {
                read(web, this, |own| own.result.get())
            }),
            call("error", |web, this, _| {
                read(web, this, |own| own.error.get())
            }),
            call("source", |_, this, _| Ok(request(&this).source)),
            call("transaction", |_, this, _| {
                let transaction = request(&this).transaction.get();
                Ok(transaction.map_or(Value::NULL, Value::from))
            }),
            call("readyState", |web, this, _| {
                let is_done = request(&this).is_done.get();
                Ok(web.text(if is_done { "done" } else { "pending" }))
            }),
        ],
    ),
    ("IDBOpenDBRequest", &[]),
    (
        "IDBTransaction",
        &[
            call("objectStoreNames", |web, this, _| {
                Ok(show_names(web, &names_of(transaction(&this))))
            }),
            call("mode", |web, this, _| {
                Ok(web.text(match transaction(&this).mode {
                    Mode::Read => "readonly",
                    Mode::Write => "readwrite",
                    Mode::Upgrade => "versionchange",
                }))
            }),
            call("durability", |web, this, _| {
                Ok(web.text(&transaction(&this).durability))
            }),
            call("db", |_, this, _| Ok(transaction(&this).database.into())),
            call("error", |_, this, _| Ok(transaction(&this).error.get())),
            call("objectStore", object_store),
            call("commit", |web, this, _| {
                let own = transaction(&this);
                if own.state.get() != State::Active {
                    let message = "The transaction is not active.";
                    return Err(web.fail_dom("InvalidStateError", message));
                }
                own.state.set(State::Committing);
                advance(web, this);
                Ok(Value::UNDEFINED)
            }),
            call("abort", |web, this, _| {
                let state = transaction(&this).state.get();
                if matches!(state, State::Committing | State::Finished) {
                    let message = "The transaction is finished or committing.";
                    return Err(web.fail_dom("InvalidStateError", message));
                }
                abort(web, this, Value::NULL);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
