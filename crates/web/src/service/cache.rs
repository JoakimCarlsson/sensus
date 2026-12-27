//! `Cache` and `CacheStorage`: responses programs keep.

use crate::bind::{Class, call};
use crate::fetching::Request;
use crate::http::{self, Guard, Packed, joined};
use crate::idl::Interface;
use crate::mime::split_list;
use crate::object::data;
use crate::shared::lock;
use crate::streams;
use crate::web::Web;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Kind, Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use url::Url;

/// A response with the request it is for.
#[derive(Clone)]
pub struct Entry {
    /// The request.
    request: Request,
    /// The response.
    response: Packed,
}

/// The entries of a cache. Programs can use it after it was deleted.
type Entries = Arc<Mutex<Vec<Entry>>>;

/// The caches by origin, with their names in the order they were made.
pub type Caches = HashMap<String, Vec<(String, Entries)>>;

/// The data of a `Cache`.
struct CacheData(Entries);

unsafe impl Trace for CacheData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the entries of a cache.
fn entries(object: &Obj) -> &Entries {
    &data::<CacheData>(object).expect("the object is a cache").0
}

/// What does not matter when requests are compared.
#[derive(Clone, Copy, Default)]
struct Options {
    /// The part of the address after the question mark.
    no_search: bool,
    /// The method.
    no_method: bool,
    /// The headers the server named.
    no_vary: bool,
}

impl Options {
    /// Reads them.
    fn read(web: &Web, given: Value) -> Options {
        Options {
            no_search: web.flag(given, "ignoreSearch"),
            no_method: web.flag(given, "ignoreMethod"),
            no_vary: web.flag(given, "ignoreVary"),
        }
    }
}

/// Returns an address as it is compared.
fn compared(url: &Url, options: Options) -> String {
    let mut text = url.without_fragment().to_string();
    if options.no_search
        && let Some(at) = text.find('?')
    {
        text.truncate(at);
    }
    text
}

/// Reports whether an entry is for a request.
fn is_for(entry: &Entry, request: &Request, options: Options) -> bool {
    if !options.no_method && request.method != "GET" {
        return false;
    }
    if compared(&entry.request.url, options) != compared(&request.url, options) {
        return false;
    }
    let vary = joined(&entry.response.headers, "vary").unwrap_or_default();
    options.no_vary
        || split_list(&vary).into_iter().all(|name| {
            name != "*" && joined(&entry.request.headers, name) == joined(&request.headers, name)
        })
}

/// Fails if the current program has no origin of its own.
fn check_origin(web: &Web) -> Result<()> {
    if web.scope().origin.borrow().is_opaque() {
        let message = "Cache storage is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(())
}

/// Does something with the caches of the origin.
fn with_all<R>(web: &Web, work: impl FnOnce(&mut Vec<(String, Entries)>) -> R) -> Result<R> {
    check_origin(web)?;
    let key = web.storage_key(web.realm().global);
    Ok(work(lock(&web.shared.caches).entry(key).or_default()))
}

/// Returns the request a program looks for, or nothing for one no entry can
/// be for.
fn wanted(web: &Web, value: Value, options: Options) -> Result<Option<Request>> {
    let request = http::request_for(web, value)?;
    Ok(Some(request).filter(|own| options.no_method || own.method == "GET"))
}

/// Returns the entries for a request, or all if none is given.
fn find(web: &Web, this: Obj, args: &[Value]) -> Result<Vec<Entry>> {
    let options = Options::read(web, args[1]);
    if args[0].is_undefined() {
        return Ok(lock(entries(&this)).clone());
    }
    let Some(request) = wanted(web, args[0], options)? else {
        return Ok(Vec::new());
    };
    let all = lock(entries(&this));
    let found = all.iter().filter(|entry| is_for(entry, &request, options));
    Ok(found.cloned().collect())
}

/// Stores a response in place of those for the same request.
fn store(all: &Entries, request: Request, response: Packed) {
    let mut all = lock(all);
    all.retain(|entry| !is_for(entry, &request, Options::default()));
    all.push(Entry { request, response });
}

/// Fails unless a request can be stored.
fn check_request(web: &Web, request: &Request) -> Result<()> {
    let message = if !["http", "https"].contains(&request.url.scheme()) {
        format!("Request scheme '{}' is unsupported", request.url.scheme())
    } else if request.method != "GET" {
        format!("Request method '{}' is unsupported", request.method)
    } else {
        return Ok(());
    };
    Err(web.fail(ErrorKind::Type, &message))
}

/// Returns why a response cannot be stored, if that is so.
fn flaw(response: Obj) -> Option<&'static str> {
    let (status, headers) = http::head_of(response);
    let vary = joined(&headers, "vary").unwrap_or_default();
    if status == 206 {
        Some("Partial response (status code 206) is unsupported")
    } else if split_list(&vary).contains(&"*") {
        Some("Vary header contains *")
    } else {
        None
    }
}

/// Responses that are fetched or read to be stored together.
struct Batch {
    /// The cache.
    cache: Entries,
    /// The requests.
    requests: Vec<Request>,
    /// The responses that are complete.
    responses: RefCell<Vec<Option<Packed>>>,
    /// How many are missing.
    missing: Cell<usize>,
    /// Whether they are fetched, so that they must have worked.
    is_fetched: bool,
    /// The promise for the end.
    promise: Obj,
}

unsafe impl Trace for Batch {
    fn trace(&self, marker: &mut Marker) {
        self.promise.trace(marker);
    }
}

/// Returns the batch a kept value is.
fn batch(object: &Obj) -> &Batch {
    object.data::<Batch>().expect("it is a batch")
}

/// Makes a batch.
fn new_batch(web: &Web, cache: &Entries, requests: Vec<Request>, is_fetched: bool) -> Obj {
    let made = Batch {
        cache: Arc::clone(cache),
        responses: RefCell::new(vec![None; requests.len()]),
        missing: Cell::new(requests.len()),
        requests,
        is_fetched,
        promise: web.new_promise(),
    };
    js::object::Object::with(web, Kind::Object, web.bare_shape, made)
}

/// Reads a response of a batch and stores all once the last one is complete.
fn take(web: &Web, object: Obj, at: Value, response: Obj) {
    let own = batch(&object);
    let (status, _) = http::head_of(response);
    let has_failed = own.is_fetched && !(200..300).contains(&status);
    let flaw = flaw(response).or_else(|| has_failed.then_some("Request failed"));
    if let Some(flaw) = flaw {
        return web.reject_promise(own.promise, web.type_error(flaw));
    }
    let body = http::read_body(web, response);
    let held = streams::held([object.into(), at, response.into()]);
    web.when_settled(body, held, |vm, body, held| {
        let web = Web::of(vm);
        let object = streams::object(held[0]);
        let own = batch(&object);
        let body = match body {
            Ok(body) => body,
            Err(error) => return web.reject_promise(own.promise, error),
        };
        let at = held[1].as_number().unwrap_or(0.0) as usize;
        let packed = http::pack(web, streams::object(held[2]), body);
        own.responses.borrow_mut()[at] = Some(packed);
        own.missing.set(own.missing.get() - 1);
        if own.missing.get() == 0 && is_pending(own.promise) {
            let responses = own.responses.take().into_iter().flatten();
            for (request, response) in own.requests.iter().zip(responses) {
                store(&own.cache, request.clone(), response);
            }
            web.resolve_promise(own.promise, Value::UNDEFINED);
        }
    });
}

/// Reports whether a promise is not settled.
fn is_pending(promise: Obj) -> bool {
    let own = promise.data::<js::PromiseData>();
    own.is_some_and(|own| own.state() == js::PromiseState::Pending)
}

/// `put`
fn put(web: &Web, this: Obj, args: &[Value]) -> Result {
    let request = http::request_for(web, args[0])?;
    check_request(web, &request)?;
    let response = streams::object(args[1]);
    if let Some(flaw) = flaw(response) {
        return Err(web.fail(ErrorKind::Type, flaw));
    }
    http::check_unused(web, response)?;
    let object = new_batch(web, entries(&this), vec![request], false);
    take(web, object, Value::int(0), response);
    Ok(batch(&object).promise.into())
}

/// Fetches responses and stores them.
fn add_all(web: &Web, this: Obj, given: &[Value]) -> Result {
    let mut objects = Vec::with_capacity(given.len());
    let mut requests: Vec<Request> = Vec::with_capacity(given.len());
    for value in given {
        let object = http::new_request_object(web, *value)?;
        let request = http::request_for(web, object.into())?;
        check_request(web, &request)?;
        objects.push(object);
        requests.push(request);
    }
    if requests.is_empty() {
        return Ok(Value::UNDEFINED);
    }
    let is_twice = requests.iter().enumerate().any(|(at, one)| {
        let mut before = requests[..at].iter();
        before.any(|other| {
            compared(&other.url, Options::default()) == compared(&one.url, Options::default())
                && other.headers == one.headers
        })
    });
    if is_twice {
        let message = "Cache.addAll(): duplicate requests";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let objects = gc::List::from_vec(&web.heap, objects);
    let object = new_batch(web, entries(&this), requests, true);
    for (at, request) in objects.iter().enumerate() {
        let coming = streams::object(http::send(web, *request)?);
        let held = streams::held([object.into(), (at as u32).into()]);
        web.when_settled(coming, held, |vm, response, held| {
            let web = Web::of(vm);
            let object = streams::object(held[0]);
            match response {
                Ok(response) => take(web, object, held[1], streams::object(response)),
                Err(error) => web.reject_promise(batch(&object).promise, error),
            }
        });
    }
    Ok(batch(&object).promise.into())
}

/// Shows responses in a list that cannot be changed.
fn show_all(web: &Web, found: &[Entry], show: impl Fn(&Entry) -> Result<Obj>) -> Result {
    let list = web.new_array(&[]);
    for entry in found {
        web.push(list, show(entry)?.into());
    }
    web.freeze(list);
    Ok(list.into())
}

/// Returns the first response for a request in any cache or one of them.
fn match_any(web: &Web, _: Obj, args: &[Value]) -> Result {
    let options = Options::read(web, args[1]);
    let name = web.string_field(args[1], "cacheName");
    let Some(request) = wanted(web, args[0], options)? else {
        return Ok(Value::UNDEFINED);
    };
    let found = with_all(web, |all| {
        let mut own = all
            .iter()
            .filter(|(known, _)| name.as_ref().is_none_or(|name| name == known));
        own.find_map(|(_, own)| {
            let own = lock(own);
            let mut own = own.iter();
            own.find(|entry| is_for(entry, &request, options)).cloned()
        })
    })?;
    Ok(found.map_or(Value::UNDEFINED, |entry| {
        http::unpack(web, &entry.response).into()
    }))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window WorkerGlobalScope",
        &[call("caches", |web, this, _| {
            check_origin(web)?;
            web.kept(this, "caches", || {
                Ok(web.new_platform(Interface::named("CacheStorage"), ()))
            })
        })],
    ),
    (
        "CacheStorage",
        &[
            call("match", match_any),
            call("has", |web, _, args| {
                let name = web.string(args[0]);
                let has = with_all(web, |all| all.iter().any(|(known, _)| *known == name))?;
                Ok(has.into())
            }),
            call("open", |web, _, args| {
                let name = web.string(args[0]);
                let found = with_all(web, |all| {
                    if let Some((_, own)) = all.iter().find(|(known, _)| *known == name) {
                        return Arc::clone(own);
                    }
                    let made = Entries::default();
                    all.push((name, Arc::clone(&made)));
                    made
                })?;
                Ok(web
                    .new_platform(Interface::named("Cache"), CacheData(found))
                    .into())
            }),
            call("delete", |web, _, args| {
                let name = web.string(args[0]);
                let is_gone = with_all(web, |all| {
                    let place = all.iter().position(|(known, _)| *known == name);
                    place.map(|at| all.remove(at)).is_some()
                })?;
                Ok(is_gone.into())
            }),
            call("keys", |web, _, _| {
                let names: Vec<String> = with_all(web, |all| {
                    all.iter().map(|(name, _)| name.clone()).collect()
                })?;
                let names: Vec<Value> = names.iter().map(|name| web.text(name)).collect();
                Ok(web.new_array(&names).into())
            }),
        ],
    ),
    (
        "Cache",
        &[
            call("match", |web, this, args| {
                let found = find(web, this, args)?;
                Ok(found.first().map_or(Value::UNDEFINED, |entry| {
                    http::unpack(web, &entry.response).into()
                }))
            }),
            call("matchAll", |web, this, args| {
                let found = find(web, this, args)?;
                show_all(web, &found, |entry| Ok(http::unpack(web, &entry.response)))
            }),
            call("add", |web, this, args| add_all(web, this, &args[..1])),
            call("addAll", |web, this, args| {
                let list = args[0].as_object();
                let list = list.map(|list| list.dense().to_vec()).unwrap_or_default();
                add_all(web, this, &list)
            }),
            call("put", put),
            call("delete", |web, this, args| {
                let options = Options::read(web, args[1]);
                let Some(request) = wanted(web, args[0], options)? else {
                    return Ok(Value::FALSE);
                };
                let mut all = lock(entries(&this));
                let count = all.len();
                all.retain(|entry| !is_for(entry, &request, options));
                Ok((all.len() < count).into())
            }),
            call("keys", |web, this, args| {
                let found = find(web, this, args)?;
                show_all(web, &found, |entry| {
                    http::show_request(web, entry.request.clone(), Guard::Immutable)
                })
            }),
        ],
    ),
];
