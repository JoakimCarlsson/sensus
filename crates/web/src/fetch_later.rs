//! `fetchLater`: requests that are sent when their time comes or their
//! document goes away.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{Args, ErrorKind, Vm};

use crate::abort;
use crate::bind::{Class, call};
use crate::fetching;
use crate::http::later_request;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;

/// The bytes a document and those of its origin inside it may hold back for
/// one origin.
const PER_ORIGIN: usize = 64 << 10;

/// The bytes a document of another origin than the one around all of it may
/// hold back.
const PER_STRANGER: usize = 8 << 10;

/// A request that was not sent yet.
pub struct Pending {
    /// Tells it from others.
    number: u32,
    /// The global object that asked for it, as an address.
    owner: usize,
    /// The global object whose quota it takes from, as an address.
    payer: usize,
    /// The origin it goes to.
    origin: String,
    /// How many bytes of the quota it takes.
    size: usize,
    /// What is to be sent.
    request: fetching::Request,
    /// What the result of the call reads.
    is_sent: Rc<Cell<bool>>,
}

/// The data of a `FetchLaterResult`.
struct ResultData(Rc<Cell<bool>>);

unsafe impl gc::Trace for ResultData {
    fn trace(&self, _: &mut gc::Marker) {}
}

/// Reports whether an address may be asked for later.
fn is_allowed(url: &url::Url) -> bool {
    let host = url.hostname();
    match url.scheme() {
        "https" => true,
        "http" => {
            host == "localhost"
                || host.ends_with(".localhost")
                || host.starts_with("127.")
                || host == "[::1]"
        }
        _ => false,
    }
}

/// Holds back the bytes of a request from the quota of the running document.
///
/// # Errors
///
/// Fails with a `QuotaExceededError` when the document may not hold back that
/// much.
fn take_quota(web: &Web, origin: &str, size: usize) -> Result<usize> {
    let global = web.realm().global;
    let parent = |at: &Obj| web.parent_of(*at);
    let top = std::iter::successors(Some(global), parent).last();
    let top = top.unwrap_or(global);
    let is_stranger = web.origin_of(global) != web.origin_of(top);
    let payer = if is_stranger { global } else { top };
    let payer = payer.as_ptr() as usize;
    let limit = if is_stranger {
        PER_STRANGER
    } else {
        PER_ORIGIN
    };
    let held: usize = web
        .roots
        .deferred
        .borrow()
        .iter()
        .filter(|own| own.payer == payer && (is_stranger || own.origin == origin))
        .map(|own| own.size)
        .sum();
    let left = limit.saturating_sub(held);
    if size > left {
        let message = "The fetchLater quota is exceeded.";
        let error = crate::error::new_quota_error(web, message);
        if let Some(head) = crate::object::head(&error) {
            head.keep("quota", Value::number(left as f64));
            head.keep("requested", Value::number(size as f64));
        }
        return Err(web.throw(error.into()));
    }
    Ok(payer)
}

/// Sends the request with a number, if it still waits.
fn send(web: &Web, number: u32) {
    let found = {
        let mut deferred = web.roots.deferred.borrow_mut();
        let place = deferred.iter().position(|own| own.number == number);
        place.map(|place| deferred.remove(place))
    };
    if let Some(mut own) = found {
        own.request.is_lasting = true;
        own.is_sent.set(true);
        web.fetch(own.request, Vec::new(), |_, _, _| {});
    }
}

/// Takes back a request because its signal was aborted.
fn on_abort(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let number = args.capture(0).as_number().map(|number| number as u32);
    let mut deferred = web.roots.deferred.borrow_mut();
    deferred.retain(|own| Some(own.number) != number);
    Ok(Value::UNDEFINED)
}

/// `fetchLater`
fn fetch_later(web: &Web, _: Obj, args: &[Value]) -> Result {
    let after = web.field(args[1], "activateAfter").as_number();
    if after.is_some_and(|after| after < 0.0) {
        let message = "activateAfter must not be negative.";
        return Err(web.fail(ErrorKind::Range, message));
    }
    let later = later_request(web, args)?;
    if !is_allowed(&later.request.url) {
        let message = "fetchLater only takes potentially trustworthy HTTP URLs.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let origin = later.request.url.origin();
    let payer = take_quota(web, &origin, later.size)?;
    let number = web.next_ticket.get();
    web.next_ticket.set(number + 1);
    let is_sent = Rc::new(Cell::new(false));
    let global = web.realm().global;
    web.roots.deferred.borrow_mut().push(Pending {
        number,
        owner: global.as_ptr() as usize,
        payer,
        origin,
        size: later.size,
        request: later.request,
        is_sent: Rc::clone(&is_sent),
    });
    let captures = vec![number.into()];
    let function = web.new_native(web.key(""), 0, on_abort, captures);
    abort::add_algorithm(later.signal, function.into());
    if let Some(after) = after {
        let delay = Duration::from_secs_f64(after.min(1e12) / 1000.0);
        web.queue_timer(delay, 0, vec![global.erase()], move |web, _| {
            send(web, number);
        });
    }
    let interface = Interface::named("FetchLaterResult");
    Ok(web.new_platform(interface, ResultData(is_sent)).into())
}

impl Web {
    /// Sends what a global object that goes away still holds back.
    pub fn send_deferred(&self, global: Obj) {
        let owner = global.as_ptr() as usize;
        let waiting: Vec<u32> = self
            .roots
            .deferred
            .borrow()
            .iter()
            .filter(|own| own.owner == owner)
            .map(|own| own.number)
            .collect();
        for number in waiting {
            send(self, number);
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    ("Window", &[call("fetchLater", fetch_later)]),
    (
        "FetchLaterResult",
        &[call("activated", |_, this, _| {
            let own = data::<ResultData>(&this).expect("the interface was checked");
            Ok(own.0.get().into())
        })],
    ),
];
