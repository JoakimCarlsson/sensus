//! Opening and deleting databases, and what programs see of open ones.

use super::base::{Address, Link, Mode, Nudge};
use super::key::{self, Path, Units};
use super::transaction::{
    self, advance, check_active, dispatch_active, new_request, new_transaction, request,
    show_names, store_object,
};
use crate::bind::{Class, call};
use crate::error::new_exception;
use crate::event::{self, flag};
use crate::idl::Interface;
use crate::object::{data, head};
use crate::shared::lock;
use crate::web::Web;
use gc::{Gc, List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::sync::Arc;

/// How far a request to open or delete a database is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// It waits for its turn.
    Start,
    /// It told others that it wants the database.
    Telling,
    /// It told the program that others do not let go of the database.
    Blocked,
    /// It has the database.
    Running,
}

/// What a request to open or delete a database has.
pub struct Opening {
    /// Its place among others.
    link: Link,
    /// The name.
    name: Units,
    /// The version it wants, unless any is fine.
    version: Option<u64>,
    /// Whether the database is to be deleted.
    is_delete: bool,
    /// How far it is.
    stage: Cell<Stage>,
}

/// The data of an open database.
pub struct DatabaseData {
    /// Its place among others.
    pub link: Link,
    /// The global object it belongs to.
    pub global: Obj,
    /// The name.
    name: Units,
    /// The version.
    version: Cell<u64>,
    /// The names and numbers of its stores.
    pub names: RefCell<Vec<(Units, u32)>>,
    /// Whether the program is done with it.
    pub is_closing: Cell<bool>,
    /// The transactions that are not over.
    pub transactions: RefCell<Vec<Obj>>,
    /// The transaction that changes the version.
    pub upgrade: Cell<Option<Obj>>,
}

unsafe impl Trace for DatabaseData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        self.transactions.borrow().trace(marker);
        self.upgrade.trace(marker);
    }
}

/// Returns the data of an open database.
pub fn database(object: &Obj) -> &DatabaseData {
    data::<DatabaseData>(object).expect("the object is a database")
}

/// Returns a new address of an engine.
fn new_address(web: &Web) -> Address {
    Address {
        mailbox: Arc::clone(&web.mailbox),
        number: web.next_number(),
    }
}

/// Fails if the current program has no origin of its own.
fn check_origin(web: &Web) -> Result<()> {
    if web.scope().origin.borrow().is_opaque() {
        let message = "access to the Indexed Database API is denied in this context.";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(())
}

/// Asks for a database to be opened or deleted.
fn ask(web: &Web, name: Value, version: Option<u64>, is_delete: bool) -> Result {
    check_origin(web)?;
    let name = key::units(name);
    let origin = web.storage_key(web.realm().global);
    let base = {
        let mut bases = lock(&web.shared.bases);
        Arc::clone(bases.entry((origin, name.clone())).or_default())
    };
    let address = new_address(web);
    lock(&base).wait(address.clone());
    let number = address.number;
    let opening = Opening {
        link: Link { base, address },
        name,
        version,
        is_delete,
        stage: Cell::new(Stage::Start),
    };
    let made = new_request(web, Value::NULL, None, Some(opening));
    web.roots.databases.borrow_mut().insert(number, made);
    web.mailbox
        .put(crate::shared::Note::Database(number, Nudge::Go));
    Ok(made.into())
}

/// Follows what an engine is told about a database.
pub fn notify(web: &Web, number: u32, nudge: Nudge) {
    let known = web.roots.databases.borrow().get(&number).copied();
    let Some(object) = known else { return };
    let global = match data::<DatabaseData>(&object) {
        Some(own) => own.global,
        None => request(&object).global,
    };
    web.queue_task(vec![global.erase(), object.erase()], move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        web.in_realm(web.realm_of_window(global), || match nudge {
            _ if data::<DatabaseData>(&object).is_none() => go_on(web, object),
            Nudge::Go => {
                let waiting = database(&object).transactions.borrow().clone();
                for one in List::from_vec(&web.heap, waiting).iter() {
                    advance(web, *one);
                }
            }
            Nudge::Change(old, new) => {
                let own = database(&object);
                if !own.is_closing.get() {
                    fire_change(web, object, "versionchange", (old, new));
                }
                lock(&own.link.base).heard(&own.link.address);
                let next = lock(&own.link.base).next_in(&web.mailbox);
                let databases = web.roots.databases.borrow();
                let next = next.and_then(|next| databases.get(&next).copied());
                drop(databases);
                if let Some(next) = next {
                    let realm = web.realm_of_window(request(&next).global);
                    web.in_realm(realm, || go_on(web, next));
                }
            }
        });
    });
}

/// Makes the event for a change from one version to another.
fn new_change(web: &Web, kind: &str, (old, new): (u64, Option<u64>)) -> Obj {
    let show = |version: u64| Value::number(version as f64);
    let fields = [
        ("oldVersion", show(old)),
        ("newVersion", new.map_or(Value::NULL, show)),
    ];
    let interface = Interface::named("IDBVersionChangeEvent");
    event::new_event(web, interface, kind, 0, &fields)
}

/// Tells an object that a version changes.
fn fire_change(web: &Web, target: Obj, kind: &str, versions: (u64, Option<u64>)) {
    let made = new_change(web, kind, versions);
    event::dispatch(web, target, made);
}

/// What a request for a database does next.
enum Next {
    /// Nothing for now.
    Wait,
    /// Fail because the version is higher.
    TooOld,
    /// Use the database as it is.
    Connect,
    /// Tell the program that others use the database.
    Tell(u64, Option<u64>),
    /// Change it from a version to another.
    Upgrade(u64, u64),
    /// Say that it was deleted, with the version it had.
    Deleted(u64),
}

/// Returns what a request for a database does next.
fn plan(opening: &Opening) -> Next {
    let mut base = lock(&opening.link.base);
    let stage = opening.stage.get();
    if stage == Stage::Running || !base.is_next(&opening.link.address) {
        return Next::Wait;
    }
    let old = base.version;
    let new = match opening.is_delete {
        true => None,
        false => Some(opening.version.unwrap_or(old.max(1))),
    };
    match new {
        Some(new) if new < old => return Next::TooOld,
        Some(new) if new == old => return Next::Connect,
        None if old == 0 => return Next::Deleted(0),
        _ => {}
    }
    if base.is_used() {
        if stage == Stage::Start {
            base.ask(new);
            opening.stage.set(Stage::Telling);
        } else if stage == Stage::Telling && base.is_heard() {
            opening.stage.set(Stage::Blocked);
            return Next::Tell(old, new);
        }
        return Next::Wait;
    }
    opening.stage.set(Stage::Running);
    match new {
        Some(new) => Next::Upgrade(old, new),
        None => {
            base.erase();
            Next::Deleted(old)
        }
    }
}

/// Goes on with a request for a database.
fn go_on(web: &Web, object: Obj) {
    let own = request(&object);
    let Some(opening) = &own.opening else { return };
    match plan(opening) {
        Next::Wait => {}
        Next::Tell(old, new) => fire_change(web, object, "blocked", (old, new)),
        Next::TooOld => {
            let message = "The requested version is less than the existing version.";
            let error = new_exception(web, "VersionError", message);
            finish(web, object, Err(error.into()));
        }
        Next::Connect => {
            let made = connect(web, opening);
            finish(web, object, Ok(made.into()));
        }
        Next::Deleted(old) => {
            own.settle(Ok(Value::UNDEFINED));
            let made = new_change(web, "success", (old, None));
            event::dispatch(web, object, made);
            forget(web, opening);
        }
        Next::Upgrade(old, new) => upgrade(web, object, old, new),
    }
}

/// Makes the object for an open database.
fn connect(web: &Web, opening: &Opening) -> Obj {
    let address = new_address(web);
    let number = address.number;
    let base = Arc::clone(&opening.link.base);
    let (version, names) = {
        let mut base = lock(&base);
        base.connect(address.clone());
        (base.version, base.names())
    };
    let made = DatabaseData {
        link: Link { base, address },
        global: web.realm().global,
        name: opening.name.clone(),
        version: Cell::new(version),
        names: RefCell::new(names),
        is_closing: Cell::new(false),
        transactions: RefCell::default(),
        upgrade: Cell::new(None),
    };
    let object = web.new_platform(Interface::named("IDBDatabase"), made);
    web.roots.databases.borrow_mut().insert(number, object);
    object
}

/// Lets a program change a database.
fn upgrade(web: &Web, object: Obj, old: u64, new: u64) {
    let own = request(&object);
    let Some(opening) = &own.opening else { return };
    let made = connect(web, opening);
    let connection = database(&made);
    let scope = connection.names.borrow().clone();
    let how = ("default".to_owned(), Some(object));
    let change = new_transaction(web, made, Mode::Upgrade, scope, how);
    let id = transaction::transaction(&change).id;
    lock(&opening.link.base).set_version(id, new);
    connection.version.set(new);
    connection.upgrade.set(Some(change));
    own.settle(Ok(made.into()));
    own.transaction.set(Some(change));
    let event = new_change(web, "upgradeneeded", (old, Some(new)));
    let (_, has_thrown) = dispatch_active(web, change, object, event);
    if has_thrown {
        let message = "Uncaught exception in event handler.";
        let error = new_exception(web, "AbortError", message);
        transaction::abort(web, change, error.into());
    }
    advance(web, change);
}

/// Follows the end of the transaction that changed a database.
pub fn upgraded(web: &Web, object: Obj, made: Obj, is_fine: bool) {
    let own = request(&object);
    own.transaction.set(None);
    if is_fine && !database(&made).is_closing.get() {
        return finish(web, object, Ok(made.into()));
    }
    let message = if is_fine {
        "The connection was closed."
    } else {
        "Version change transaction was aborted in upgradeneeded event handler."
    };
    let error = new_exception(web, "AbortError", message);
    close(web, made);
    finish(web, object, Err(error.into()));
}

/// Ends a request for a database and lets the next one have its turn.
fn finish(web: &Web, object: Obj, outcome: std::result::Result<Value, Value>) {
    let own = request(&object);
    let is_fine = outcome.is_ok();
    own.settle(outcome);
    if is_fine {
        event::fire(web, object, "success", 0);
    } else {
        event::fire(web, object, "error", flag::BUBBLES | flag::CANCELABLE);
    }
    if let Some(opening) = &own.opening {
        forget(web, opening);
    }
}

/// Forgets a request for a database that is over.
fn forget(web: &Web, opening: &Opening) {
    let link = &opening.link;
    web.roots
        .databases
        .borrow_mut()
        .remove(&link.address.number);
    link.leave();
}

/// Closes a database once its transactions are over.
fn close(web: &Web, object: Obj) {
    database(&object).is_closing.set(true);
    close_if_over(web, object);
}

/// Lets go of a database that is to be closed and has no transactions.
pub fn close_if_over(web: &Web, object: Obj) {
    let own = database(&object);
    if own.is_closing.get() && own.transactions.borrow().is_empty() {
        let number = own.link.address.number;
        web.roots.databases.borrow_mut().remove(&number);
        own.link.leave();
    }
}

/// Reads the version and names again after a change was undone.
pub fn refresh(object: Obj) {
    let own = database(&object);
    let base = lock(&own.link.base);
    own.version.set(base.version);
    *own.names.borrow_mut() = base.names();
}

/// Reads the names again after a change.
pub fn refresh_names(object: Obj) {
    let own = database(&object);
    let names = lock(&own.link.base).names();
    *own.names.borrow_mut() = names;
}

impl Web {
    /// Closes the databases of a global object that ends.
    pub fn drop_databases(&self, global: Obj) {
        let all: Vec<Obj> = self.roots.databases.borrow().values().copied().collect();
        for object in List::from_vec(&self.heap, all).iter() {
            let (owner, link) = match data::<DatabaseData>(object) {
                Some(own) => (own.global, Some(&own.link)),
                None => {
                    let own = request(object);
                    (own.global, own.opening.as_ref().map(|own| &own.link))
                }
            };
            if let Some(link) = link.filter(|_| owner == global) {
                let number = link.address.number;
                self.roots.databases.borrow_mut().remove(&number);
                link.leave();
            }
        }
    }
}

/// Starts a transaction.
fn start(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = database(&this);
    let state = |message: &str| Err(web.fail_dom("InvalidStateError", message));
    if own.upgrade.get().is_some() {
        return state("A version change transaction is running.");
    }
    if own.is_closing.get() {
        return state("The database connection is closing.");
    }
    let mut wanted: Vec<Units> = match args[0].as_object() {
        Some(list) => list.dense().iter().map(|name| key::units(*name)).collect(),
        None => vec![key::units(args[0])],
    };
    wanted.sort();
    wanted.dedup();
    let names = own.names.borrow().clone();
    let mut scope = Vec::with_capacity(wanted.len());
    for name in wanted {
        match names.iter().find(|(known, _)| *known == name) {
            Some(found) => scope.push(found.clone()),
            None => {
                let message = "One of the specified object stores was not found.";
                return Err(web.fail_dom("NotFoundError", message));
            }
        }
    }
    if scope.is_empty() {
        let message = "The storeNames parameter was empty.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    let mode = match web.string(args[1]).as_str() {
        "readonly" => Mode::Read,
        "readwrite" => Mode::Write,
        _ => {
            let message =
                "The mode provided ('versionchange') is not one of 'readonly' or 'readwrite'.";
            return Err(web.fail(js::vm::ErrorKind::Type, message));
        }
    };
    let durability = web.string_field(args[2], "durability");
    let how = (durability.unwrap_or_else(|| "default".to_owned()), None);
    let made = new_transaction(web, this, mode, scope, how);
    web.roots.new_transactions.borrow_mut().push(made);
    Ok(made.into())
}

/// Returns the transaction in which stores of a database can change.
fn changing(web: &Web, this: Obj) -> Result<Obj> {
    let Some(change) = database(&this).upgrade.get() else {
        let message = "The database is not running a version change transaction.";
        return Err(web.fail_dom("InvalidStateError", message));
    };
    check_active(web, change)?;
    Ok(change)
}

/// Makes a store.
fn create_store(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = database(&this);
    let change = changing(web, this)?;
    let path = web.field(args[1], "keyPath");
    let path = match path.is_nullish() {
        true => None,
        false => Some(Path::read(web, path)?),
    };
    let name = key::units(args[0]);
    if own.names.borrow().iter().any(|(known, _)| *known == name) {
        let message = "An object store with the specified name already exists.";
        return Err(web.fail_dom("ConstraintError", message));
    }
    let makes_keys = web.flag(args[1], "autoIncrement");
    let is_simple = match &path {
        None => true,
        Some(Path::One(place)) => !place.is_empty(),
        Some(Path::Many(_)) => false,
    };
    if makes_keys && !is_simple {
        let message =
            "The autoIncrement option was set but the keyPath option was empty or an array.";
        return Err(web.fail_dom("InvalidAccessError", message));
    }
    let id = transaction::transaction(&change).id;
    let id = lock(&own.link.base).add_store(id, name, path, makes_keys);
    refresh_names(this);
    let made = store_object(web, change, id).expect("the store was made");
    Ok(made.into())
}

/// Deletes a store.
fn delete_store(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = database(&this);
    let change = changing(web, this)?;
    let name = key::units(args[0]);
    let found = own
        .names
        .borrow()
        .iter()
        .find(|(known, _)| *known == name)
        .cloned();
    let Some((_, id)) = found else {
        let message = "The specified object store was not found.";
        return Err(web.fail_dom("NotFoundError", message));
    };
    let made = store_object(web, change, id);
    lock(&own.link.base).drop_store(transaction::transaction(&change).id, id);
    if let Some(made) = made {
        super::store::delete(made);
    }
    refresh_names(this);
    Ok(Value::UNDEFINED)
}

/// Returns the names and versions of all databases of the origin.
fn list(web: &Web, _: Obj, _: &[Value]) -> Result {
    check_origin(web)?;
    let origin = web.storage_key(web.realm().global);
    let found: Vec<(Units, u64)> = {
        let bases = lock(&web.shared.bases);
        let own = bases.iter().filter(|((of, _), _)| *of == origin);
        let versions = own.map(|((_, name), base)| {
            let base = lock(base);
            (name.clone(), base.before.unwrap_or(base.version))
        });
        versions.filter(|(_, version)| *version > 0).collect()
    };
    let list = web.new_array(&[]);
    for (name, version) in found {
        let fields = [
            ("name", key::show_units(web, &name)),
            ("version", Value::number(version as f64)),
        ];
        let info = web.object_with(&fields);
        web.push(list, info.into());
    }
    Ok(list.into())
}

/// Returns the factory of a global object.
fn factory(web: &Web, this: Obj, _: &[Value]) -> Result {
    debug_assert!(head(&this).is_some());
    web.kept(this, "indexedDB", || {
        Ok(web.new_platform(Interface::named("IDBFactory"), ()))
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    ("Window WorkerGlobalScope", &[call("indexedDB", factory)]),
    (
        "IDBFactory",
        &[
            call("open", |web, _, args| {
                let version = args[1].as_number().map(|version| version as u64);
                if version == Some(0) {
                    let message = "The version provided must not be 0.";
                    return Err(web.fail(js::vm::ErrorKind::Type, message));
                }
                ask(web, args[0], version, false)
            }),
            call("deleteDatabase", |web, _, args| {
                ask(web, args[0], None, true)
            }),
            call("databases", list),
            call("cmp", |web, _, args| {
                let first = key::need(web, args[0])?;
                let order = first.cmp(&key::need(web, args[1])?);
                Ok(Value::from(order as i32))
            }),
        ],
    ),
    (
        "IDBDatabase",
        &[
            call("name", |web, this, _| {
                Ok(key::show_units(web, &database(&this).name))
            }),
            call("version", |_, this, _| {
                Ok(Value::number(database(&this).version.get() as f64))
            }),
            call("objectStoreNames", |web, this, _| {
                let names = database(&this).names.borrow().clone();
                Ok(show_names(web, &names))
            }),
            call("transaction", start),
            call("close", |web, this, _| {
                close(web, this);
                Ok(Value::UNDEFINED)
            }),
            call("createObjectStore", create_store),
            call("deleteObjectStore", delete_store),
        ],
    ),
];
