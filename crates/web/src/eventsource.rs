//! `EventSource`: a response that never ends and tells about events.

use crate::bind::{Class, NEW, call};
use crate::event;
use crate::fetching::{Credentials, Mode, Piece, Response};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};
use std::time::Duration;
use url::Url;

/// How long to wait before a source is asked again.
const PAUSE: Duration = Duration::from_secs(3);
/// It is not connected.
const CONNECTING: u32 = 0;
/// Events can come.
const OPEN: u32 = 1;
/// It is over.
const CLOSED: u32 = 2;

/// Reads the lines of a source.
#[derive(Default)]
struct Lines {
    /// The start of a line that is not complete.
    rest: Vec<u8>,
    /// Whether the last byte was a carriage return.
    after_return: bool,
    /// Whether a line was read.
    is_begun: bool,
    /// The data of the next event.
    data: String,
    /// The type of the next event.
    kind: String,
    /// The number of the next event.
    id: String,
    /// The number as of the last blank line, which is what a source that
    /// connects again asks to continue after.
    ended: String,
}

/// Something a line asks for.
enum Step {
    /// Tell programs about an event with a type and data.
    Tell(String, String),
    /// Wait this long before connecting again.
    Pause(Duration),
}

impl Lines {
    /// Takes bytes and returns what they ask for, with the number of the last
    /// event at that point.
    fn feed(&mut self, bytes: &[u8]) -> Vec<(Step, String)> {
        let mut out = Vec::new();
        for byte in bytes {
            let was_return = std::mem::replace(&mut self.after_return, *byte == b'\r');
            match byte {
                b'\n' if was_return => {}
                b'\n' | b'\r' => {
                    let line = std::mem::take(&mut self.rest);
                    if let Some(step) = self.line(&line) {
                        out.push((step, self.id.clone()));
                    }
                }
                _ => self.rest.push(*byte),
            }
        }
        out
    }

    /// Follows one line.
    fn line(&mut self, line: &[u8]) -> Option<Step> {
        let line = String::from_utf8_lossy(line);
        let mut line = &*line;
        if !std::mem::replace(&mut self.is_begun, true) {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if line.is_empty() {
            self.id.clone_into(&mut self.ended);
            let kind = std::mem::take(&mut self.kind);
            let mut data = std::mem::take(&mut self.data);
            data.pop()?;
            return Some(Step::Tell(kind, data));
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "event" => value.clone_into(&mut self.kind),
            "id" if !value.contains('\0') => value.clone_into(&mut self.id),
            "retry" if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                return value
                    .parse()
                    .ok()
                    .map(Duration::from_millis)
                    .map(Step::Pause);
            }
            _ => {}
        }
        None
    }
}

/// The data of an `EventSource`.
struct SourceData {
    /// The address.
    url: Url,
    /// Whether cookies are sent to others.
    with_credentials: bool,
    /// How far it is.
    state: Cell<u32>,
    /// The number of the request.
    ticket: Cell<u32>,
    /// The number of the timer that connects again.
    timer: Cell<u32>,
    /// How long that takes.
    pause: Cell<Duration>,
    /// Reads the response.
    lines: RefCell<Lines>,
    /// The number of the last event.
    last: RefCell<String>,
    /// The origin events come from.
    origin: RefCell<String>,
    /// The global object it belongs to.
    global: Obj,
}

unsafe impl Trace for SourceData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// Returns the data of a source.
fn source(object: &Obj) -> &SourceData {
    data::<SourceData>(object).expect("the object is a source")
}

/// Makes an `EventSource` and connects it.
fn new_source(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    let Some(url) = web.resolve_url(web.document(), &text) else {
        let message = format!("Cannot open an EventSource to '{text}'. The URL is invalid.");
        return Err(web.fail_dom("SyntaxError", &message));
    };
    let made = SourceData {
        url,
        with_credentials: web.flag(args[1], "withCredentials"),
        state: Cell::new(CONNECTING),
        ticket: Cell::new(0),
        timer: Cell::new(0),
        pause: Cell::new(PAUSE),
        lines: RefCell::default(),
        last: RefCell::default(),
        origin: RefCell::default(),
        global: web.realm().global,
    };
    let object = web.new_platform_with(proto, Interface::named("EventSource"), made);
    web.roots.sources.borrow_mut().push(object);
    connect(web, object);
    Ok(object.into())
}

/// Asks for the events of a source.
fn connect(web: &Web, object: Obj) {
    let own = source(&object);
    own.timer.set(0);
    let Some(scope) = web.scope_of(own.global) else {
        return;
    };
    let mut request = web.request(scope.document(), own.url.clone(), "");
    web.guard(&mut request, scope.document(), None);
    request.api = "EventSource";
    request.initiator = "other";
    request.origin = web.origin_of(own.global);
    request.mode = Mode::Cors;
    request.credentials = if own.with_credentials {
        Credentials::Include
    } else {
        Credentials::SameOrigin
    };
    request.cache = "no-store".to_owned();
    let mut add = |name: &str, value: &str| {
        let header = (name.to_owned(), value.to_owned());
        request.own_headers.push(header);
    };
    add("Accept", "text/event-stream");
    add("Cache-Control", "no-cache");
    let last = own.last.borrow();
    if !last.is_empty() {
        let bytes: String = last.bytes().map(char::from).collect();
        add("Last-Event-ID", &bytes);
    }
    drop(last);
    let ticket = web.fetch_pieces(request, vec![object.erase()], |web, held, piece| {
        let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let realm = web.realm_of_window(source(&object).global);
        web.in_realm(realm, || follow(web, object, piece));
    });
    own.ticket.set(ticket);
}

/// Follows a part of the response of a source.
fn follow(web: &Web, object: Obj, piece: Piece) {
    let own = source(&object);
    if own.state.get() == CLOSED {
        return;
    }
    match piece {
        Piece::Start(response) => begin(web, object, &response),
        Piece::Data(bytes) => {
            let steps = own.lines.borrow_mut().feed(&bytes);
            for (step, last) in steps {
                match step {
                    Step::Pause(pause) => own.pause.set(pause),
                    Step::Tell(kind, data) => {
                        *own.last.borrow_mut() = last;
                        tell(web, object, &kind, &data);
                    }
                }
                if own.state.get() == CLOSED {
                    return;
                }
            }
            let last = own.lines.borrow().ended.clone();
            *own.last.borrow_mut() = last;
        }
        Piece::End(_) => try_later(web, object),
        Piece::Failed(why) if why.starts_with("net::") && why != "net::ERR_ABORTED" => {
            try_later(web, object);
        }
        Piece::Failed(_) => fail(web, object),
    }
}

/// Follows the start of a response.
fn begin(web: &Web, object: Obj, response: &Response) {
    let own = source(&object);
    let is_known = response
        .mime()
        .is_some_and(|kind| kind.essence == "text/event-stream");
    if response.status != 200 || !is_known {
        return fail(web, object);
    }
    *own.origin.borrow_mut() = response.url.origin();
    let id = own.last.borrow().clone();
    *own.lines.borrow_mut() = Lines {
        ended: id.clone(),
        id,
        ..Lines::default()
    };
    own.state.set(OPEN);
    event::fire(web, object, "open", 0);
}

/// Tells programs about an event of a source.
fn tell(web: &Web, object: Obj, kind: &str, data: &str) {
    let own = source(&object);
    let kind = if kind.is_empty() { "message" } else { kind };
    let fields = [
        ("data", web.text(data)),
        ("origin", web.text(&own.origin.borrow())),
        ("lastEventId", web.text(&own.last.borrow())),
    ];
    let made = event::new_event(web, Interface::named("MessageEvent"), kind, 0, &fields);
    event::dispatch(web, object, made);
}

/// Connects a source again after a pause.
fn try_later(web: &Web, object: Obj) {
    let own = source(&object);
    own.state.set(CONNECTING);
    let held = vec![own.global.erase(), object.erase()];
    let number = web.queue_timer(own.pause.get(), 0, held, |web, held| {
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        connect(web, object);
    });
    own.timer.set(number);
    event::fire(web, object, "error", 0);
}

/// Ends a source and tells programs.
fn fail(web: &Web, object: Obj) {
    close(web, object);
    event::fire(web, object, "error", 0);
}

/// Ends a source.
fn close(web: &Web, object: Obj) {
    let own = source(&object);
    own.state.set(CLOSED);
    web.stop_fetch(own.ticket.get());
    if own.timer.get() != 0 {
        web.stop_timer(own.timer.take());
    }
    let mut sources = web.roots.sources.borrow_mut();
    sources.retain(|known| *known != object);
}

impl Web {
    /// Ends the sources of a global object. Programs are told if they still
    /// run.
    pub fn drop_sources(&self, global: Obj, tells: bool) {
        let all = self.roots.sources.borrow().clone();
        for object in List::from_vec(&self.heap, all).iter() {
            if source(object).global != global {
                continue;
            }
            close(self, *object);
            if tells {
                let held = vec![global.erase(), object.erase()];
                self.queue_task(held, |web, held| {
                    let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
                    let realm = web.realm_of_window(source(&object).global);
                    web.in_realm(realm, || event::fire(web, object, "error", 0));
                });
            }
        }
    }
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "EventSource",
    &[
        call(NEW, new_source),
        call("url", |web, this, _| {
            Ok(web.text(&source(&this).url.to_string()))
        }),
        call("withCredentials", |_, this, _| {
            Ok(source(&this).with_credentials.into())
        }),
        call("readyState", |_, this, _| {
            Ok(source(&this).state.get().into())
        }),
        call("close", |web, this, _| {
            close(web, this);
            Ok(Value::UNDEFINED)
        }),
    ],
)];
