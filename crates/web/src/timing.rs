//! What pages measure: marks, the time between them and those who watch.

use crate::bind::{Class, NEW, call};
use crate::idl::{Interface, MemberKind};
use crate::object::{data, head};
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};

/// The kinds of entries there are.
const KINDS: [&str; 3] = ["mark", "measure", "paint"];
/// The attributes of `PerformanceTiming` a mark can stand for.
const RESERVED: &str = " navigationStart unloadEventStart unloadEventEnd redirectStart redirectEnd \
     fetchStart domainLookupStart domainLookupEnd connectStart connectEnd secureConnectionStart \
     requestStart responseStart responseEnd domLoading domInteractive domContentLoadedEventStart \
     domContentLoadedEventEnd domComplete loadEventStart loadEventEnd ";

/// Something that was measured.
struct EntryData {
    /// The name.
    name: String,
    /// The kind.
    kind: &'static str,
    /// When it began.
    start: f64,
    /// How long it took.
    duration: f64,
    /// What the program added.
    detail: Value,
}

unsafe impl Trace for EntryData {
    fn trace(&self, marker: &mut Marker) {
        self.detail.trace(marker);
    }
}

/// What a global object measured.
#[derive(Default)]
pub struct Timeline {
    /// The entries by the time they began.
    entries: RefCell<Vec<Obj>>,
    /// Those who watch.
    observers: RefCell<Vec<Obj>>,
    /// Whether they are about to be told.
    is_telling: Cell<bool>,
    /// Whether the first paints were recorded.
    has_painted: Cell<bool>,
}

unsafe impl Trace for Timeline {
    fn trace(&self, marker: &mut Marker) {
        self.entries.borrow().trace(marker);
        self.observers.borrow().trace(marker);
    }
}

/// The data of an observer.
struct ObserverData {
    /// The function that is told.
    callback: Value,
    /// The kinds it watches.
    kinds: RefCell<Vec<String>>,
    /// Whether it named the kinds one by one, once it did.
    is_single: Cell<Option<bool>>,
    /// What it was not told yet.
    news: RefCell<Vec<Obj>>,
}

unsafe impl Trace for ObserverData {
    fn trace(&self, marker: &mut Marker) {
        self.callback.trace(marker);
        self.news.borrow().trace(marker);
    }
}

/// The data of a list of entries an observer is given.
struct ListData(Vec<Obj>);

unsafe impl Trace for ListData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the data of an entry.
fn entry(object: &Obj) -> &EntryData {
    data::<EntryData>(object).expect("the interface was checked")
}

/// Returns the data of an observer.
fn observer(object: &Obj) -> &ObserverData {
    data::<ObserverData>(object).expect("the interface was checked")
}

/// Returns the entries with a kind and name, if those are given.
fn select(web: &Web, entries: &[Obj], kind: Option<&str>, name: Option<&str>) -> Value {
    let fits = |object: &&Obj| {
        let own = entry(object);
        kind.is_none_or(|kind| kind == own.kind) && name.is_none_or(|name| name == own.name)
    };
    let mut chosen: Vec<Obj> = entries.iter().filter(fits).copied().collect();
    chosen.sort_by(|one, other| entry(one).start.total_cmp(&entry(other).start));
    let found: Vec<Value> = chosen.into_iter().map(Value::from).collect();
    web.new_array(&found).into()
}

/// Returns the entries of the current global object or of a list.
fn entries_of(web: &Web, this: Obj) -> Vec<Obj> {
    match data::<ListData>(&this) {
        Some(list) => list.0.clone(),
        None => web.scope().timeline.entries.borrow().clone(),
    }
}

/// Adds an entry to the timeline and tells those who watch.
fn add(web: &Web, object: Obj) {
    let own = entry(&object);
    let timeline = &web.scope().timeline;
    {
        let mut entries = timeline.entries.borrow_mut();
        let place = entries.partition_point(|known| entry(known).start <= own.start);
        entries.insert(place, object);
    }
    let mut is_watched = false;
    for watcher in &*timeline.observers.borrow() {
        let watcher = observer(watcher);
        if watcher.kinds.borrow().iter().any(|kind| kind == own.kind) {
            watcher.news.borrow_mut().push(object);
            is_watched = true;
        }
    }
    if is_watched {
        queue_news(web);
    }
}

/// Tells the observers of the current global object soon.
fn queue_news(web: &Web) {
    if web.scope().timeline.is_telling.replace(true) {
        return;
    }
    let global = web.realm().global;
    web.queue_task(vec![global.erase()], |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let Some(scope) = web.scope_of(global) else {
            return;
        };
        scope.timeline.is_telling.set(false);
        let watchers = scope.timeline.observers.borrow().clone();
        for watcher in watchers {
            let own = observer(&watcher);
            let news = std::mem::take(&mut *own.news.borrow_mut());
            if news.is_empty() {
                continue;
            }
            web.enter(scope.realm(), || {
                let interface = Interface::named("PerformanceObserverEntryList");
                let list = web.new_platform(interface, ListData(news));
                let options = web.object_with(&[("droppedEntriesCount", Value::ZERO)]);
                let given = [list.into(), watcher.into(), options.into()];
                web.call(own.callback, watcher.into(), &given)
            });
        }
    });
}

/// Records the first paint and the first contentful paint of the current
/// window, once.
pub fn note_paint(web: &Web) {
    if web.scope().timeline.has_painted.replace(true) {
        return;
    }
    let start = web.now();
    for name in ["first-paint", "first-contentful-paint"] {
        let made = EntryData {
            name: name.to_owned(),
            kind: "paint",
            start,
            duration: 0.0,
            detail: Value::NULL,
        };
        let object = new_entry(web, None, made);
        add(web, object);
    }
}

/// Makes an entry.
fn new_entry(web: &Web, proto: Option<Obj>, made: EntryData) -> Obj {
    let name = match made.kind {
        "mark" => "PerformanceMark",
        "paint" => "PerformancePaintTiming",
        _ => "PerformanceMeasure",
    };
    let interface = Interface::named(name);
    let proto = proto.unwrap_or_else(|| web.proto_of_interface(interface));
    web.new_platform_with(proto, interface, made)
}

/// Makes a mark from what a program gave.
fn new_mark(web: &Web, proto: Option<Obj>, args: &[Value]) -> Result<Obj> {
    let name = web.string(args[0]);
    if web.scope().window.is_some() && RESERVED.contains(&format!(" {name} ")) {
        let message = format!("'{name}' is part of the PerformanceTiming interface.");
        return Err(web.fail_dom("SyntaxError", &message));
    }
    let start = match web.field(args[1], "startTime").as_number() {
        Some(start) if start < 0.0 => {
            let message = format!("'{name}' cannot have a negative start time.");
            return Err(web.fail(ErrorKind::Type, &message));
        }
        Some(start) => start,
        None => web.now(),
    };
    let detail = web.field(args[1], "detail");
    let detail = if detail.is_nullish() {
        Value::NULL
    } else {
        web.clone_value(detail)?
    };
    let made = EntryData {
        name,
        kind: "mark",
        start,
        duration: 0.0,
        detail,
    };
    Ok(new_entry(web, proto, made))
}

/// Returns the time a mark or number stands for.
fn time_of(web: &Web, value: Value) -> Result<f64> {
    if let Some(time) = value.as_number() {
        if time < 0.0 {
            return Err(web.fail(ErrorKind::Type, "A time cannot be negative."));
        }
        return Ok(time);
    }
    let name = web.string(value);
    let entries = web.scope().timeline.entries.borrow();
    let marks = entries.iter().rev().map(entry);
    let found = marks
        .filter(|known| known.kind == "mark")
        .find(|known| known.name == name);
    if let Some(found) = found {
        return Ok(found.start);
    }
    drop(entries);
    if web.scope().window.is_some() && RESERVED.contains(&format!(" {name} ")) {
        if name == "navigationStart" {
            return Ok(0.0);
        }
        let message = format!("'{name}' is empty: either the event has not happened yet.");
        return Err(web.fail_dom("InvalidAccessError", &message));
    }
    let message = format!("The mark '{name}' does not exist.");
    Err(web.fail_dom("SyntaxError", &message))
}

/// Measures the time between two marks.
fn measure(web: &Web, _: Obj, args: &[Value]) -> Result {
    let options = args[1].as_object();
    let read = |name: &str| options.map_or(Value::UNDEFINED, |_| web.field(args[1], name));
    let (start, end) = (read("start"), read("end"));
    let (duration, detail) = (read("duration"), read("detail"));
    let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
    let is_given = [start, end, duration, detail]
        .iter()
        .any(|value| !value.is_undefined());
    if is_given {
        if !args[2].is_undefined() {
            return fail("If a PerformanceMeasureOptions object was passed, endMark must not be.");
        }
        if start.is_undefined() && end.is_undefined() {
            return fail(
                "If a PerformanceMeasureOptions object was passed, it must have a start or end.",
            );
        }
        if ![start, end, duration]
            .iter()
            .any(|value| value.is_undefined())
        {
            return fail(
                "A PerformanceMeasureOptions object cannot have a start, end and duration.",
            );
        }
    }
    let time = |value: Value| {
        if value.is_undefined() {
            Ok(None)
        } else {
            time_of(web, value).map(Some)
        }
    };
    let duration = time(duration)?;
    let end = match (time(args[2])?, time(end)?, duration) {
        (Some(end), _, _) | (_, Some(end), _) => end,
        (_, _, Some(duration)) if !start.is_undefined() => time_of(web, start)? + duration,
        _ => web.now(),
    };
    let first = if options.is_some() { start } else { args[1] };
    let start = match (time(first)?, duration) {
        (Some(start), _) => start,
        (None, Some(duration)) => end - duration,
        (None, None) => 0.0,
    };
    let detail = if detail.is_nullish() {
        Value::NULL
    } else {
        web.clone_value(detail)?
    };
    let made = EntryData {
        name: web.string(args[0]),
        kind: "measure",
        start,
        duration: end - start,
        detail,
    };
    let object = new_entry(web, None, made);
    add(web, object);
    Ok(object.into())
}

/// Forgets entries of a kind, all or those with a name.
fn clear(web: &Web, kind: &str, name: Value) {
    let name = name.as_string().map(|name| name.to_string());
    let mut entries = web.scope().timeline.entries.borrow_mut();
    entries.retain(|known| {
        let own = entry(known);
        own.kind != kind || name.as_ref().is_some_and(|name| *name != own.name)
    });
}

/// Starts to watch.
fn observe(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = observer(&this);
    let (list, single) = (web.field(args[0], "entryTypes"), web.field(args[0], "type"));
    let is_buffered = web.field(args[0], "buffered") == Value::TRUE;
    let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
    if list.is_undefined() && single.is_undefined() {
        return fail("An observe() call must include either entryTypes or type arguments.");
    }
    if !list.is_undefined()
        && (!single.is_undefined() || !web.field(args[0], "buffered").is_undefined())
    {
        return fail("An observe() call must not include both entryTypes and type arguments.");
    }
    let is_single = list.is_undefined();
    if own
        .is_single
        .get()
        .is_some_and(|before| before != is_single)
    {
        let message = "This PerformanceObserver has performed observe() in the other way.";
        return Err(web.fail_dom("InvalidModificationError", message));
    }
    own.is_single.set(Some(is_single));
    if is_single {
        let kind = web.string(single);
        if !KINDS.contains(&kind.as_str()) {
            return Ok(Value::UNDEFINED);
        }
        if is_buffered {
            let entries = web.scope().timeline.entries.borrow();
            let known = entries.iter().filter(|known| entry(known).kind == kind);
            own.news.borrow_mut().extend(known.copied());
        }
        let mut kinds = own.kinds.borrow_mut();
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    } else {
        let list = list
            .as_object()
            .map(|list| list.dense().to_vec())
            .unwrap_or_default();
        let list = list.into_iter().map(|kind| web.string(kind));
        let list: Vec<String> = list.filter(|kind| KINDS.contains(&kind.as_str())).collect();
        if list.is_empty() {
            return Ok(Value::UNDEFINED);
        }
        *own.kinds.borrow_mut() = list;
    }
    let mut observers = web.scope().timeline.observers.borrow_mut();
    if !observers.contains(&this) {
        observers.push(this);
    }
    drop(observers);
    if !own.news.borrow().is_empty() {
        queue_news(web);
    }
    Ok(Value::UNDEFINED)
}

/// Returns an object with all attributes of another one.
///
/// # Errors
///
/// Fails when reading one of them does.
pub fn to_json(web: &Web, this: Obj, _: &[Value]) -> Result {
    let mut next = head(&this).map(|head| head.interface.get());
    let mut chain = Vec::new();
    while let Some(interface) = next {
        chain.push(interface);
        next = interface.parent();
    }
    let mut fields = Vec::new();
    for interface in chain.into_iter().rev() {
        for member in interface
            .members()
            .filter(|member| member.kind() == MemberKind::Getter)
        {
            let name = member.name();
            let value = web.get(this, web.key(name))?;
            if value.is_object() && !name.starts_with("on") {
                let object = value.as_object().expect("it was checked");
                let method = web.get(object, web.key("toJSON"))?;
                if method.is_object() {
                    fields.push((name, web.call(method, value, &[])?));
                }
            } else if !value.is_undefined() && !name.starts_with("on") {
                fields.push((name, value));
            }
        }
    }
    Ok(web.object_with(&fields).into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Performance PerformanceObserverEntryList",
        &[
            call("getEntries", |web, this, _| {
                Ok(select(web, &entries_of(web, this), None, None))
            }),
            call("getEntriesByType", |web, this, args| {
                let kind = web.string(args[0]);
                Ok(select(web, &entries_of(web, this), Some(&kind), None))
            }),
            call("getEntriesByName", |web, this, args| {
                let kind = args[1].as_string().map(|kind| kind.to_string());
                let name = web.string(args[0]);
                Ok(select(
                    web,
                    &entries_of(web, this),
                    kind.as_deref(),
                    Some(&name),
                ))
            }),
        ],
    ),
    (
        "Performance",
        &[
            call("mark", |web, _, args| {
                let made = new_mark(web, None, args)?;
                add(web, made);
                Ok(made.into())
            }),
            call("measure", measure),
            call("clearMarks", |web, _, args| {
                clear(web, "mark", args[0]);
                Ok(Value::UNDEFINED)
            }),
            call("clearMeasures", |web, _, args| {
                clear(web, "measure", args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Performance PerformanceEntry PerformanceTiming PerformanceNavigation",
        &[call("toJSON", to_json)],
    ),
    (
        "PerformanceEntry",
        &[
            call("name", |web, this, _| Ok(web.text(&entry(&this).name))),
            call("entryType", |web, this, _| Ok(web.text(entry(&this).kind))),
            call("startTime", |_, this, _| Ok(entry(&this).start.into())),
            call("duration", |_, this, _| Ok(entry(&this).duration.into())),
            call("navigationId", |web, _, _| {
                Ok(u32::from(web.scope().window.is_some()).into())
            }),
        ],
    ),
    (
        "PerformanceMark",
        &[call(NEW, |web, proto, args| {
            new_mark(web, Some(proto), args).map(Value::from)
        })],
    ),
    ("PerformancePaintTiming", &[call("toJSON", to_json)]),
    (
        "PerformanceMark PerformanceMeasure",
        &[call("detail", |_, this, _| Ok(entry(&this).detail))],
    ),
    (
        "PerformanceObserver",
        &[
            call(NEW, |web, proto, args| {
                let made = ObserverData {
                    callback: args[0],
                    kinds: RefCell::default(),
                    is_single: Cell::new(None),
                    news: RefCell::default(),
                };
                let interface = Interface::named("PerformanceObserver");
                Ok(web.new_platform_with(proto, interface, made).into())
            }),
            call("observe", observe),
            call("disconnect", |web, this, _| {
                let own = observer(&this);
                own.news.borrow_mut().clear();
                own.kinds.borrow_mut().clear();
                own.is_single.set(None);
                let mut observers = web.scope().timeline.observers.borrow_mut();
                observers.retain(|known| *known != this);
                Ok(Value::UNDEFINED)
            }),
            call("takeRecords", |web, this, _| {
                let news = std::mem::take(&mut *observer(&this).news.borrow_mut());
                Ok(select(web, &news, None, None))
            }),
            call("supportedEntryTypes", |web, _, _| {
                let global = web.realm().global;
                web.kept(global, "supportedEntryTypes", || {
                    let list = web.new_array(&KINDS.map(|kind| web.text(kind)));
                    web.freeze(list);
                    Ok(list)
                })
            }),
        ],
    ),
];
