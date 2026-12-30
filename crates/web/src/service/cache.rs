//! `Cache` and `CacheStorage`: responses programs keep.

use crate::bind::{Class, call};
use crate::fetching::{Request, pack_url, unpack_url};
use crate::http::{self, Guard, Packed, joined};
use crate::idl::Interface;
use crate::mime::split_list;
use crate::object::data;

use crate::streams;
use crate::web::Web;
use gc::{Marker, Trace};
use ipc::{Input, Pack, Store, pack_struct};
use js::object::Obj;
use js::value::{Kind, Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use url::Url;

/// A response with the request it is for.
#[derive(Clone)]
pub struct Entry {
    /// The request.
    request: Request,
    /// The response.
    response: Packed,
}

impl Pack for Entry {
    fn pack(&self, out: &mut Vec<u8>) {
        pack_url(&self.request.url, out);
        self.request.method.pack(out);
        self.request.headers.pack(out);
        self.response.pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let mut request = Request::get(unpack_url(input)?, "empty");
        request.method = Pack::unpack(input)?;
        request.headers = Pack::unpack(input)?;
        Some(Entry {
            request,
            response: Pack::unpack(input)?,
        })
    }
}

/// A cache.
#[derive(Default)]
struct Drawer {
    /// Its number.
    id: u32,
    /// Its name.
    name: String,
    /// Whether it was deleted. Programs that opened it can still use it.
    is_gone: bool,
    /// What is in it.
    entries: Vec<Entry>,
}

pack_struct!(Drawer {
    id,
    name,
    is_gone,
    entries
});

/// The caches of an origin in the order they were made.
#[derive(Default)]
pub struct Cabinet {
    /// The number of the last one.
    last: u32,
    /// All.
    drawers: Vec<Drawer>,
}

pack_struct!(Cabinet { last, drawers });

impl Cabinet {
    /// Returns those that were not deleted.
    fn present(&self) -> impl Iterator<Item = &Drawer> {
        self.drawers.iter().filter(|own| !own.is_gone)
    }

    /// Returns the number of the one with a name, which is made if needed.
    fn open(&mut self, name: String) -> u32 {
        if let Some(own) = self.present().find(|own| own.name == name) {
            return own.id;
        }
        self.last += 1;
        self.drawers.push(Drawer {
            id: self.last,
            name,
            ..Drawer::default()
        });
        self.last
    }
}

/// The data of a `Cache`.
#[derive(Clone)]
struct CacheData {
    /// The caches of its origin.
    cabinet: Arc<Store<Cabinet>>,
    /// Its number there.
    id: u32,
}

unsafe impl Trace for CacheData {
    fn trace(&self, _: &mut Marker) {}
}

impl CacheData {
    /// Looks at the entries.
    fn see<R>(&self, work: impl FnOnce(&[Entry]) -> R) -> R {
        let cabinet = self.cabinet.lock();
        let own = cabinet.drawers.iter().find(|own| own.id == self.id);
        work(own.map_or(&[], |own| &own.entries))
    }

    /// Changes the entries.
    fn change<R: Default>(&self, work: impl FnOnce(&mut Vec<Entry>) -> R) -> R {
        let mut cabinet = self.cabinet.lock();
        let mut drawers = cabinet.drawers.iter_mut();
        let own = drawers.find(|own| own.id == self.id);
        own.map(|own| work(&mut own.entries)).unwrap_or_default()
    }
}

/// Returns the data of a cache.
fn cache(object: &Obj) -> &CacheData {
    data::<CacheData>(object).expect("the object is a cache")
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

/// Returns the caches of the origin.
fn cabinet(web: &Web) -> Result<Arc<Store<Cabinet>>> {
    check_origin(web)?;
    let key = web.storage_key(web.realm().global);
    Ok(web.shared.cabinet(&key))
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
        return Ok(cache(&this).see(<[Entry]>::to_vec));
    }
    let Some(request) = wanted(web, args[0], options)? else {
        return Ok(Vec::new());
    };
    Ok(cache(&this).see(|all| {
        let found = all.iter().filter(|entry| is_for(entry, &request, options));
        found.cloned().collect()
    }))
}

/// Stores a response in place of those for the same request.
fn store(cache: &CacheData, request: Request, response: Packed) {
    cache.change(|all| {
        all.retain(|entry| !is_for(entry, &request, Options::default()));
        all.push(Entry { request, response });
    });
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
    cache: CacheData,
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
fn new_batch(web: &Web, cache: &CacheData, requests: Vec<Request>, is_fetched: bool) -> Obj {
    let made = Batch {
        cache: cache.clone(),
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
    let object = new_batch(web, cache(&this), vec![request], false);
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
    let object = new_batch(web, cache(&this), requests, true);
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
    let found = {
        let cabinet = cabinet(web)?;
        let cabinet = cabinet.lock();
        let mut own = cabinet
            .present()
            .filter(|own| name.as_ref().is_none_or(|name| *name == own.name));
        own.find_map(|own| {
            let mut own = own.entries.iter();
            own.find(|entry| is_for(entry, &request, options)).cloned()
        })
    };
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
                let has = cabinet(web)?.lock().present().any(|own| own.name == name);
                Ok(has.into())
            }),
            call("open", |web, _, args| {
                let name = web.string(args[0]);
                let cabinet = cabinet(web)?;
                let id = cabinet.lock().open(name);
                let made = CacheData { cabinet, id };
                Ok(web.new_platform(Interface::named("Cache"), made).into())
            }),
            call("delete", |web, _, args| {
                let name = web.string(args[0]);
                let cabinet = cabinet(web)?;
                let mut cabinet = cabinet.lock();
                let mut drawers = cabinet.drawers.iter_mut();
                let own = drawers.find(|own| !own.is_gone && own.name == name);
                Ok(own.map(|own| own.is_gone = true).is_some().into())
            }),
            call("keys", |web, _, _| {
                let cabinet = cabinet(web)?;
                let names = cabinet.lock();
                let names: Vec<String> = names.present().map(|own| own.name.clone()).collect();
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
                let is_changed = cache(&this).change(|all| {
                    let count = all.len();
                    all.retain(|entry| !is_for(entry, &request, options));
                    all.len() < count
                });
                Ok(is_changed.into())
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
