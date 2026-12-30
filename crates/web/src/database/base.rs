//! What databases hold. All engines that use one share it.

use super::key::{Key, Path, Range, Units};
use crate::clone::Message;
use crate::shared::{Mailbox, Note, find_mailbox, is_live, tell_far};
use ipc::{Input, Pack, Store as Shelf, pack_enum, pack_struct};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Bound;
use std::sync::Arc;

/// A database engines share, also those of other processes.
pub type Shared = Arc<Shelf<Base>>;

/// The origins and names of all databases that were ever asked for.
pub type Names = BTreeSet<(String, Units)>;

/// What an engine is told about a database.
#[derive(Clone, Copy, Debug)]
pub enum Nudge {
    /// Something may go on.
    Go,
    /// Somebody wants the database for itself, to change the version from one
    /// to another or to delete it.
    Change(u64, Option<u64>),
}

pack_enum!(Nudge {
    0 => Go,
    1 => Change(old, new),
});

/// Something of an engine that is told about a database.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Address {
    /// The number of the engine among those of all processes.
    pub engine: u64,
    /// The number there.
    pub number: u32,
}

pack_struct!(Address { engine, number });

impl Address {
    /// Tells it something.
    pub fn nudge(&self, nudge: Nudge) {
        match find_mailbox(self.engine) {
            Some(mailbox) => mailbox.put(Note::Database(self.number, nudge)),
            None => tell_far(self, nudge),
        }
    }
}

/// What a transaction may do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Look at records.
    Read,
    /// Change records.
    Write,
    /// Change everything.
    Upgrade,
}

pack_enum!(Mode {
    0 => Read,
    1 => Write,
    2 => Upgrade,
});

/// The order in which records are found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    /// From the first to the last.
    Next,
    /// The same, with the first record of each key.
    NextUnique,
    /// From the last to the first.
    Prev,
    /// The same, with the first record of each key.
    PrevUnique,
}

/// A stored value.
#[derive(Clone)]
pub struct Record {
    /// The value.
    pub value: Arc<Message>,
    /// Its keys in indexes, by their number.
    pub keys: Vec<(u32, Key)>,
}

pack_struct!(Record { value, keys });

/// An index of a store.
pub struct Index {
    /// Its number.
    pub id: u32,
    /// Its name.
    pub name: Units,
    /// Where its keys are.
    pub path: Path,
    /// Whether the items of lists are keys by themselves.
    pub is_multi: bool,
    /// Whether no two records have the same key.
    pub is_unique: bool,
    /// Whether all records are in it.
    pub is_ready: bool,
    /// Whether it was deleted.
    pub is_gone: bool,
    /// Its keys with those of the records.
    entries: BTreeSet<(Key, Key)>,
}

pack_struct!(Index {
    id,
    name,
    path,
    is_multi,
    is_unique,
    is_ready,
    is_gone,
    entries,
});

/// A store of records.
pub struct Store {
    /// Its number.
    pub id: u32,
    /// Its name.
    pub name: Units,
    /// Where the keys of its records are, if they are in them.
    pub path: Option<Path>,
    /// The next key it makes, if it makes any.
    pub next: Option<f64>,
    /// Whether it was deleted.
    pub is_gone: bool,
    /// The records.
    records: BTreeMap<Key, Record>,
    /// The indexes.
    pub indexes: Vec<Index>,
}

pack_struct!(Store {
    id,
    name,
    path,
    next,
    is_gone,
    records,
    indexes,
});

/// Something a transaction did, as what undoes it.
enum Undo {
    /// A record was changed: the store, its key and what it was before.
    Record(u32, Key, Option<Record>),
    /// All records of a store were deleted.
    Clear(u32, BTreeMap<Key, Record>),
    /// A store made a key.
    Next(u32, f64),
    /// A store was made.
    AddStore(u32),
    /// A store was deleted.
    DropStore(u32),
    /// A store was renamed.
    NameStore(u32, Units),
    /// An index was made.
    AddIndex(u32, u32),
    /// An index was deleted.
    DropIndex(u32, u32),
    /// An index was renamed.
    NameIndex(u32, u32, Units),
    /// The version was changed.
    Version(u64),
}

pack_enum!(Undo {
    0 => Record(store, key, record),
    1 => Clear(store, records),
    2 => Next(store, key),
    3 => AddStore(store),
    4 => DropStore(store),
    5 => NameStore(store, name),
    6 => AddIndex(store, index),
    7 => DropIndex(store, index),
    8 => NameIndex(store, index, name),
    9 => Version(version),
});

/// A transaction that is not over.
struct Entry {
    /// Its number.
    id: u32,
    /// The connection it belongs to.
    owner: Address,
    /// What it may do.
    mode: Mode,
    /// The stores it uses.
    scope: Vec<u32>,
    /// What it did.
    undo: Vec<Undo>,
}

pack_struct!(Entry {
    id,
    owner,
    mode,
    scope,
    undo,
});

/// Somebody who uses the database.
struct Connection {
    /// Who.
    address: Address,
    /// Whether it knows that somebody else wants the database.
    has_heard: bool,
}

pack_struct!(Connection { address, has_heard });

/// Where the records of a store or index are: the numbers of both.
pub type Place = (u32, Option<u32>);

/// A key in an index with that of the record.
pub type Pair = (Key, Key);

/// A database.
#[derive(Default)]
pub struct Base {
    /// Its version, or 0 if there is none.
    pub version: u64,
    /// The version before the change that is not over.
    pub before: Option<u64>,
    /// The stores.
    pub stores: Vec<Store>,
    /// The number of the next thing.
    next_id: u32,
    /// Who uses it.
    connections: Vec<Connection>,
    /// Who wants to use, change or delete it.
    waiting: VecDeque<Address>,
    /// The transactions in the order in which they were made.
    entries: Vec<Entry>,
}

impl Pack for Base {
    fn pack(&self, out: &mut Vec<u8>) {
        (self.version, self.before).pack(out);
        self.stores.pack(out);
        self.next_id.pack(out);
        self.connections.pack(out);
        self.waiting.pack(out);
        self.entries.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let mut base = Base {
            version: Pack::unpack(input)?,
            before: Pack::unpack(input)?,
            stores: Pack::unpack(input)?,
            next_id: Pack::unpack(input)?,
            connections: Pack::unpack(input)?,
            waiting: Pack::unpack(input)?,
            entries: Pack::unpack(input)?,
        };
        base.purge();
        Some(base)
    }
}

/// The last key a store makes.
const MOST_KEY: f64 = 9_007_199_254_740_992.0;

/// Returns the key a store makes after one, which is infinite if there is none.
fn after(key: f64) -> f64 {
    if key >= MOST_KEY {
        f64::INFINITY
    } else {
        key + 1.0
    }
}

/// Returns the end of two that leaves fewer pairs.
fn tighter(a: Bound<Pair>, b: Bound<Pair>, is_lower: bool) -> Bound<Pair> {
    let (pair_a, pair_b) = match (&a, &b) {
        (Bound::Unbounded, _) => return b,
        (_, Bound::Unbounded) => return a,
        (
            Bound::Included(pair_a) | Bound::Excluded(pair_a),
            Bound::Included(pair_b) | Bound::Excluded(pair_b),
        ) => (pair_a, pair_b),
    };
    let order = pair_a.cmp(pair_b);
    let is_first = match order {
        std::cmp::Ordering::Equal => matches!(a, Bound::Excluded(_)),
        std::cmp::Ordering::Less => !is_lower,
        std::cmp::Ordering::Greater => is_lower,
    };
    if is_first { a } else { b }
}

/// Reports whether nothing can be between two ends.
fn is_empty<T: Ord>(lower: &Bound<T>, upper: &Bound<T>) -> bool {
    match (lower, upper) {
        (Bound::Included(low), Bound::Included(high)) => low > high,
        (
            Bound::Included(low) | Bound::Excluded(low),
            Bound::Included(high) | Bound::Excluded(high),
        ) => low >= high,
        _ => false,
    }
}

/// Returns the ends of a range among the pairs of an index.
fn pairs_of(range: &Range) -> (Bound<Pair>, Bound<Pair>) {
    let lower = match &range.lower {
        Bound::Included(key) => Bound::Included((key.clone(), Key::First)),
        Bound::Excluded(key) => Bound::Excluded((key.clone(), Key::Last)),
        Bound::Unbounded => Bound::Unbounded,
    };
    let upper = match &range.upper {
        Bound::Included(key) => Bound::Included((key.clone(), Key::Last)),
        Bound::Excluded(key) => Bound::Excluded((key.clone(), Key::First)),
        Bound::Unbounded => Bound::Unbounded,
    };
    (lower, upper)
}

impl Store {
    /// Changes or deletes a record and returns what it was before.
    fn place(&mut self, key: &Key, record: Option<Record>) -> Option<Record> {
        let old = match &record {
            Some(record) => self.records.insert(key.clone(), record.clone()),
            None => self.records.remove(key),
        };
        for index in &mut self.indexes {
            let keys_of = |record: &Option<Record>| -> Vec<Pair> {
                let keys = record.iter().flat_map(|record| &record.keys);
                keys.filter(|(id, _)| *id == index.id)
                    .map(|(_, own)| (own.clone(), key.clone()))
                    .collect()
            };
            for pair in keys_of(&old) {
                index.entries.remove(&pair);
            }
            index.entries.extend(keys_of(&record));
        }
        old
    }

    /// Returns an index.
    pub fn index(&self, id: u32) -> Option<&Index> {
        self.indexes.iter().find(|index| index.id == id)
    }

    /// Returns an index to be changed.
    fn index_mut(&mut self, id: u32) -> Option<&mut Index> {
        self.indexes.iter_mut().find(|index| index.id == id)
    }

    /// Returns the names and numbers of the indexes in order.
    pub fn index_names(&self) -> Vec<(Units, u32)> {
        let indexes = self.indexes.iter().filter(|index| !index.is_gone);
        let mut names: Vec<_> = indexes
            .map(|index| (index.name.clone(), index.id))
            .collect();
        names.sort();
        names
    }

    /// Returns the pairs between two ends.
    fn scan<'s>(
        &'s self,
        index: Option<u32>,
        lower: Bound<Pair>,
        upper: Bound<Pair>,
    ) -> Box<dyn DoubleEndedIterator<Item = (&'s Key, &'s Key)> + 's> {
        let Some(index) = index else {
            let (lower, upper) = (lower.map(|pair| pair.0), upper.map(|pair| pair.0));
            if is_empty(&lower, &upper) {
                return Box::new(std::iter::empty());
            }
            let found = self.records.range((lower, upper));
            return Box::new(found.map(|(key, _)| (key, key)));
        };
        match self.index(index) {
            Some(index) if !is_empty(&lower, &upper) => {
                let found = index.entries.range((lower, upper));
                Box::new(found.map(|(key, primary)| (key, primary)))
            }
            _ => Box::new(std::iter::empty()),
        }
    }

    /// Returns the first pair with a key.
    fn first_with(&self, index: Option<u32>, key: &Key) -> Option<Pair> {
        let (lower, upper) = pairs_of(&Range::only(key.clone()));
        let first = self.scan(index, lower, upper).next();
        first.map(|(key, primary)| (key.clone(), primary.clone()))
    }
}

impl Base {
    /// Returns a new number.
    fn new_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    /// Returns a store.
    pub fn store(&self, id: u32) -> Option<&Store> {
        self.stores.iter().find(|store| store.id == id)
    }

    /// Returns a store to be changed.
    fn store_mut(&mut self, id: u32) -> Option<&mut Store> {
        self.stores.iter_mut().find(|store| store.id == id)
    }

    /// Returns the names and numbers of the stores in order.
    pub fn names(&self) -> Vec<(Units, u32)> {
        let stores = self.stores.iter().filter(|store| !store.is_gone);
        let mut names: Vec<_> = stores.map(|store| (store.name.clone(), store.id)).collect();
        names.sort();
        names
    }

    /// Notes what undoes something a transaction did.
    fn note(&mut self, transaction: u32, undo: Undo) {
        let mut entries = self.entries.iter_mut();
        if let Some(entry) = entries.find(|entry| entry.id == transaction) {
            entry.undo.push(undo);
        }
    }

    /// Starts a transaction and returns its number.
    pub fn begin(&mut self, owner: Address, mode: Mode, scope: Vec<u32>) -> u32 {
        let id = self.new_id();
        self.entries.push(Entry {
            id,
            owner,
            mode,
            scope,
            undo: Vec::new(),
        });
        id
    }

    /// Reports whether no transaction before one is in its way.
    pub fn can_run(&self, transaction: u32) -> bool {
        let at = self
            .entries
            .iter()
            .position(|entry| entry.id == transaction);
        let Some(at) = at else { return false };
        let own = &self.entries[at];
        self.entries[..at].iter().all(|other| {
            let is_apart = other.scope.iter().all(|id| !own.scope.contains(id));
            is_apart || other.mode == Mode::Read && own.mode == Mode::Read
        })
    }

    /// Ends a transaction and keeps what it did or not.
    pub fn end(&mut self, transaction: u32, is_kept: bool) {
        let at = self
            .entries
            .iter()
            .position(|entry| entry.id == transaction);
        let Some(at) = at else { return };
        let entry = self.entries.remove(at);
        if !is_kept {
            entry
                .undo
                .into_iter()
                .rev()
                .for_each(|undo| self.undo(undo));
        }
        if entry.mode == Mode::Upgrade {
            self.before = None;
            self.stores.retain(|store| !store.is_gone);
            for store in &mut self.stores {
                store.indexes.retain(|index| !index.is_gone);
            }
        }
        for other in &self.entries {
            other.owner.nudge(Nudge::Go);
        }
    }

    /// Undoes something.
    fn undo(&mut self, undo: Undo) {
        match undo {
            Undo::Record(store, key, old) => {
                if let Some(store) = self.store_mut(store) {
                    store.place(&key, old);
                }
            }
            Undo::Clear(store, records) => {
                if let Some(store) = self.store_mut(store) {
                    for (key, record) in records {
                        store.place(&key, Some(record));
                    }
                }
            }
            Undo::Next(store, next) => {
                if let Some(store) = self.store_mut(store) {
                    store.next = Some(next);
                }
            }
            Undo::AddStore(id) => self.stores.retain(|store| store.id != id),
            Undo::DropStore(id) => {
                if let Some(store) = self.store_mut(id) {
                    store.is_gone = false;
                }
            }
            Undo::NameStore(id, name) => {
                if let Some(store) = self.store_mut(id) {
                    store.name = name;
                }
            }
            Undo::AddIndex(store, id) => {
                if let Some(store) = self.store_mut(store) {
                    store.indexes.retain(|index| index.id != id);
                }
            }
            Undo::DropIndex(store, id) => {
                let store = self.store_mut(store);
                if let Some(index) = store.and_then(|store| store.index_mut(id)) {
                    index.is_gone = false;
                }
            }
            Undo::NameIndex(store, id, name) => {
                let store = self.store_mut(store);
                if let Some(index) = store.and_then(|store| store.index_mut(id)) {
                    index.name = name;
                }
            }
            Undo::Version(version) => self.version = version,
        }
    }

    /// Changes the version in a transaction.
    pub fn set_version(&mut self, transaction: u32, version: u64) {
        let old = std::mem::replace(&mut self.version, version);
        self.before = Some(old);
        self.note(transaction, Undo::Version(old));
    }

    /// Makes a store.
    pub fn add_store(
        &mut self,
        transaction: u32,
        name: Units,
        path: Option<Path>,
        makes_keys: bool,
    ) -> u32 {
        let id = self.new_id();
        self.stores.push(Store {
            id,
            name,
            path,
            next: makes_keys.then_some(1.0),
            is_gone: false,
            records: BTreeMap::new(),
            indexes: Vec::new(),
        });
        self.note(transaction, Undo::AddStore(id));
        id
    }

    /// Deletes a store.
    pub fn drop_store(&mut self, transaction: u32, id: u32) {
        if let Some(store) = self.store_mut(id) {
            store.is_gone = true;
            self.note(transaction, Undo::DropStore(id));
        }
    }

    /// Renames a store.
    pub fn name_store(&mut self, transaction: u32, id: u32, name: Units) {
        if let Some(store) = self.store_mut(id) {
            let old = std::mem::replace(&mut store.name, name);
            self.note(transaction, Undo::NameStore(id, old));
        }
    }

    /// Makes an index that has no records yet: its name, path and whether it
    /// takes lists apart and allows no two records with the same key.
    pub fn add_index(
        &mut self,
        transaction: u32,
        store: u32,
        (name, path): (Units, Path),
        (is_multi, is_unique): (bool, bool),
    ) -> u32 {
        let id = self.new_id();
        let made = Index {
            id,
            name,
            path,
            is_multi,
            is_unique,
            is_ready: false,
            is_gone: false,
            entries: BTreeSet::new(),
        };
        if let Some(own) = self.store_mut(store) {
            own.indexes.push(made);
            self.note(transaction, Undo::AddIndex(store, id));
        }
        id
    }

    /// Deletes an index.
    pub fn drop_index(&mut self, transaction: u32, store: u32, id: u32) {
        let own = self.store_mut(store);
        if let Some(index) = own.and_then(|own| own.index_mut(id)) {
            index.is_gone = true;
            self.note(transaction, Undo::DropIndex(store, id));
        }
    }

    /// Renames an index.
    pub fn name_index(&mut self, transaction: u32, store: u32, id: u32, name: Units) {
        let own = self.store_mut(store);
        if let Some(index) = own.and_then(|own| own.index_mut(id)) {
            let old = std::mem::replace(&mut index.name, name);
            self.note(transaction, Undo::NameIndex(store, id, old));
        }
    }

    /// Puts all records of a store into a new index, given their keys there.
    /// Returns whether that is possible.
    pub fn fill_index(&mut self, store: u32, id: u32, keys: Vec<(Key, Vec<Key>)>) -> bool {
        let Some(own) = self.store_mut(store) else {
            return true;
        };
        for (key, found) in keys {
            if let Some(record) = own.records.get_mut(&key) {
                let found = found.iter().map(|one| (id, one.clone()));
                record.keys.extend(found);
            }
            let Some(index) = own.index_mut(id) else {
                return true;
            };
            for one in found {
                index.entries.insert((one, key.clone()));
            }
        }
        let Some(index) = own.index_mut(id) else {
            return true;
        };
        index.is_ready = true;
        let next = index.entries.iter().skip(1);
        !index.is_unique || index.entries.iter().zip(next).all(|(a, b)| a.0 != b.0)
    }

    /// Makes a key. Returns nothing if there is none left.
    pub fn make_key(&mut self, transaction: u32, store: u32) -> Option<Key> {
        let own = self.store_mut(store)?;
        let next = own.next?;
        if next > MOST_KEY {
            return None;
        }
        own.next = Some(after(next));
        self.note(transaction, Undo::Next(store, next));
        Some(Key::Number(next))
    }

    /// Lets a store make a key again whose record could not be stored.
    pub fn reset_keys(&mut self, store: u32, next: Option<f64>) {
        if let Some(own) = self.store_mut(store) {
            own.next = next;
        }
    }

    /// Keeps a store from making keys up to one it was given.
    pub fn skip_keys(&mut self, transaction: u32, store: u32, key: &Key) {
        let Key::Number(number) = key else { return };
        let Some(own) = self.store_mut(store) else {
            return;
        };
        if let Some(next) = own.next
            && *number >= next
        {
            own.next = Some(after(number.floor()));
            self.note(transaction, Undo::Next(store, next));
        }
    }

    /// Stores a record.
    ///
    /// # Errors
    ///
    /// Returns why it cannot be stored.
    pub fn put(
        &mut self,
        transaction: u32,
        store: u32,
        key: Key,
        record: Record,
        may_replace: bool,
    ) -> Result<(), &'static str> {
        let Some(own) = self.store_mut(store) else {
            return Ok(());
        };
        if !may_replace && own.records.contains_key(&key) {
            return Err("Key already exists in the object store.");
        }
        for (id, wanted) in &record.keys {
            let Some(index) = own.index(*id) else {
                continue;
            };
            if !index.is_unique || !index.is_ready {
                continue;
            }
            let (lower, upper) = pairs_of(&Range::only(wanted.clone()));
            if index
                .entries
                .range((lower, upper))
                .any(|(_, primary)| *primary != key)
            {
                return Err(
                    "Unable to add key to index: at least one key does not satisfy the uniqueness requirements.",
                );
            }
        }
        let old = own.place(&key, Some(record));
        self.note(transaction, Undo::Record(store, key, old));
        Ok(())
    }

    /// Deletes the records of a store with some keys.
    pub fn delete(&mut self, transaction: u32, store: u32, range: &Range) {
        let Some(own) = self.store_mut(store) else {
            return;
        };
        let (lower, upper) = pairs_of(range);
        let keys: Vec<Key> = own
            .scan(None, lower, upper)
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            let own = self.store_mut(store).expect("it was there");
            let old = own.place(&key, None);
            self.note(transaction, Undo::Record(store, key, old));
        }
    }

    /// Deletes all records of a store.
    pub fn clear(&mut self, transaction: u32, store: u32) {
        let Some(own) = self.store_mut(store) else {
            return;
        };
        let records = std::mem::take(&mut own.records);
        for index in &mut own.indexes {
            index.entries.clear();
        }
        self.note(transaction, Undo::Clear(store, records));
    }

    /// Returns the value of a record.
    pub fn value(&self, store: u32, key: &Key) -> Option<Arc<Message>> {
        let record = self.store(store)?.records.get(key)?;
        Some(Arc::clone(&record.value))
    }

    /// Returns all records of a store.
    pub fn records(&self, store: u32) -> Vec<(Key, Arc<Message>)> {
        let records = self
            .store(store)
            .into_iter()
            .flat_map(|store| &store.records);
        records
            .map(|(key, record)| (key.clone(), Arc::clone(&record.value)))
            .collect()
    }

    /// Counts records.
    pub fn count(&self, (store, index): Place, range: &Range) -> usize {
        let (lower, upper) = pairs_of(range);
        self.store(store)
            .map_or(0, |store| store.scan(index, lower, upper).count())
    }

    /// Returns the keys of up to `most` records.
    pub fn find(
        &self,
        (store, index): Place,
        range: &Range,
        direction: Direction,
        most: usize,
    ) -> Vec<Pair> {
        let Some(store) = self.store(store) else {
            return Vec::new();
        };
        let (lower, upper) = pairs_of(range);
        let found = store.scan(index, lower, upper);
        let copy = |(key, primary): (&Key, &Key)| (key.clone(), primary.clone());
        let is_unique = matches!(direction, Direction::NextUnique | Direction::PrevUnique);
        let is_back = matches!(direction, Direction::Prev | Direction::PrevUnique);
        let found: Box<dyn Iterator<Item = (&Key, &Key)>> = if is_back {
            Box::new(found.rev())
        } else {
            found
        };
        if !is_unique {
            return found.take(most).map(copy).collect();
        }
        let mut pairs: Vec<Pair> = Vec::new();
        for (key, primary) in found {
            let is_full = pairs.len() == most;
            match pairs.last_mut() {
                Some(last) if last.0 == *key => {
                    if is_back {
                        last.1 = primary.clone();
                    }
                }
                _ if is_full => break,
                _ => pairs.push((key.clone(), primary.clone())),
            }
        }
        pairs
    }

    /// Returns the keys of the next record after a place, or at another one
    /// further on if that is given.
    pub fn step(
        &self,
        (store, index): Place,
        range: &Range,
        direction: Direction,
        after: Option<&Pair>,
        target: Option<&(Key, Option<Key>)>,
    ) -> Option<Pair> {
        let store = self.store(store)?;
        let (mut lower, mut upper) = pairs_of(range);
        let is_back = matches!(direction, Direction::Prev | Direction::PrevUnique);
        let is_unique = matches!(direction, Direction::NextUnique | Direction::PrevUnique);
        let edge = if is_back { Key::First } else { Key::Last };
        let after = after.map(|(key, primary)| {
            let primary = if is_unique { &edge } else { primary };
            Bound::Excluded((key.clone(), primary.clone()))
        });
        let target = target.map(|(key, primary)| {
            let edge = if is_back { Key::Last } else { Key::First };
            Bound::Included((key.clone(), primary.clone().unwrap_or(edge)))
        });
        for end in [after, target].into_iter().flatten() {
            if is_back {
                upper = tighter(upper, end, false);
            } else {
                lower = tighter(lower, end, true);
            }
        }
        let mut found = store.scan(index, lower, upper);
        let copy = |(key, primary): (&Key, &Key)| (key.clone(), primary.clone());
        match direction {
            Direction::Next | Direction::NextUnique => found.next().map(copy),
            Direction::Prev => found.next_back().map(copy),
            Direction::PrevUnique => {
                let (key, _) = found.next_back()?;
                store.first_with(index, key)
            }
        }
    }

    /// Notes somebody who uses the database.
    pub fn connect(&mut self, address: Address) {
        self.connections.push(Connection {
            address,
            has_heard: false,
        });
    }

    /// Notes somebody who wants to use, change or delete the database.
    pub fn wait(&mut self, address: Address) {
        self.waiting.push_back(address);
    }

    /// Reports whether it is somebody's turn.
    pub fn is_next(&self, address: &Address) -> bool {
        self.waiting.front() == Some(address)
    }

    /// Returns the number of who is next if that is in an engine.
    pub fn next_in(&self, mailbox: &Arc<Mailbox>) -> Option<u32> {
        let first = self.waiting.front()?;
        (first.engine == mailbox.number()).then_some(first.number)
    }

    /// Reports whether somebody uses the database.
    pub fn is_used(&self) -> bool {
        !self.connections.is_empty()
    }

    /// Tells all who use the database that somebody else wants it.
    pub fn ask(&mut self, new: Option<u64>) {
        for connection in &mut self.connections {
            connection.has_heard = false;
            connection.address.nudge(Nudge::Change(self.version, new));
        }
    }

    /// Reports whether all who use the database know that somebody wants it.
    pub fn is_heard(&self) -> bool {
        self.connections.iter().all(|one| one.has_heard)
    }

    /// Notes that somebody knows that somebody else wants the database.
    pub fn heard(&mut self, address: &Address) {
        for connection in &mut self.connections {
            connection.has_heard |= connection.address == *address;
        }
        self.wake_next();
    }

    /// Lets the next who wants the database try.
    fn wake_next(&self) {
        if let Some(next) = self.waiting.front() {
            next.nudge(Nudge::Go);
        }
    }

    /// Deletes everything.
    pub fn erase(&mut self) {
        self.stores.clear();
        self.version = 0;
    }

    /// Reports whether somebody who used the database or wanted to is gone with
    /// a process.
    pub fn has_dead(&self) -> bool {
        self.dead().next().is_some()
    }

    /// Returns those who are gone with their process.
    fn dead(&self) -> impl Iterator<Item = Address> {
        let connections = self.connections.iter().map(|one| one.address);
        let all = connections.chain(self.waiting.iter().copied());
        all.filter(|address| !is_live(address.engine))
    }

    /// Forgets those who are gone with their process.
    pub fn purge(&mut self) {
        for address in self.dead().collect::<Vec<_>>() {
            self.leave(&address);
        }
    }

    /// Forgets somebody who used the database or wanted to.
    pub fn leave(&mut self, address: &Address) {
        let own = self.entries.iter().filter(|entry| entry.owner == *address);
        let own: Vec<u32> = own.map(|entry| entry.id).collect();
        for transaction in own.into_iter().rev() {
            self.end(transaction, false);
        }
        let count = (self.connections.len(), self.waiting.len());
        self.connections.retain(|one| one.address != *address);
        self.waiting.retain(|one| one != address);
        if count != (self.connections.len(), self.waiting.len()) {
            self.wake_next();
        }
    }
}

/// Somebody who uses a database or wants to, until this is dropped.
pub struct Link {
    /// The database.
    pub base: Shared,
    /// Who.
    pub address: Address,
}

impl Link {
    /// Forgets that it is there.
    pub fn leave(&self) {
        self.base.lock().leave(&self.address);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.leave();
    }
}
