//! Exceptions of the platform and what happens to errors nobody handles.

use crate::bind::{Class, NEW, call};
use crate::event;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use crate::worker::Failure;
use gc::{Marker, Trace};
use js::PromiseData;
use js::object::Obj;
use js::string::JsStr;
use js::value::{Result, Value};

/// The interface of exceptions.
const EXCEPTION: Interface = Interface::named("DOMException");
/// The interface of exceptions for too much of something.
const QUOTA_ERROR: Interface = Interface::named("QuotaExceededError");

/// Names of exceptions that have a number.
const CODES: [(&str, i32); 25] = [
    ("IndexSizeError", 1),
    ("HierarchyRequestError", 3),
    ("WrongDocumentError", 4),
    ("InvalidCharacterError", 5),
    ("NoModificationAllowedError", 7),
    ("NotFoundError", 8),
    ("NotSupportedError", 9),
    ("InUseAttributeError", 10),
    ("InvalidStateError", 11),
    ("SyntaxError", 12),
    ("InvalidModificationError", 13),
    ("NamespaceError", 14),
    ("InvalidAccessError", 15),
    ("TypeMismatchError", 17),
    ("SecurityError", 18),
    ("NetworkError", 19),
    ("AbortError", 20),
    ("URLMismatchError", 21),
    ("QuotaExceededError", 22),
    ("TimeoutError", 23),
    ("InvalidNodeTypeError", 24),
    ("DataCloneError", 25),
    ("", 0),
    ("", 0),
    ("", 0),
];

/// The data of an exception.
pub struct ExceptionData {
    /// The name.
    pub name: JsStr,
    /// The message.
    pub message: JsStr,
}

unsafe impl Trace for ExceptionData {
    fn trace(&self, marker: &mut Marker) {
        self.name.trace(marker);
        self.message.trace(marker);
    }
}

/// Makes an exception with a prototype.
fn make(web: &Web, proto: Obj, name: Value, message: Value) -> Result<Obj> {
    let exception = ExceptionData {
        name: web.to_str(name)?,
        message: web.to_str(message)?,
    };
    let title = format!("{}: {}", *exception.name, *exception.message);
    let object = web.new_platform_with(proto, EXCEPTION, exception);
    web.add_stack(object, &title);
    Ok(object)
}

/// Makes an exception of the current realm.
pub fn new_exception(web: &Web, name: &str, message: &str) -> Obj {
    let proto = web.proto_of_interface(EXCEPTION);
    let made = make(web, proto, web.text(name), web.text(message));
    made.expect("both are strings")
}

/// Makes an exception of the current realm from strings of a program.
///
/// # Errors
///
/// Fails if they are no strings.
pub fn copy(web: &Web, name: Value, message: Value) -> Result<Obj> {
    make(web, web.proto_of_interface(EXCEPTION), name, message)
}

/// Reports whether an object is an exception of the platform.
pub fn is_exception(object: Obj) -> bool {
    data::<ExceptionData>(&object).is_some()
}

/// Returns the name and message of an exception that holds nothing else.
pub fn plain_parts(object: &Obj) -> Option<(String, String)> {
    let own = data::<ExceptionData>(object)?;
    let is_plain = crate::object::head(object)?.interface.get() == EXCEPTION;
    is_plain.then(|| (own.name.to_string(), own.message.to_string()))
}

/// Reports whether a value is an exception with a name.
pub fn is_named(value: Value, name: &str) -> bool {
    value
        .as_object()
        .is_some_and(|object| data::<ExceptionData>(&object).is_some_and(|data| data.name.is(name)))
}

/// Returns a part of an exception.
fn read(web: &Web, this: Obj, part: fn(&ExceptionData) -> Value) -> Result {
    data::<ExceptionData>(&this)
        .map(part)
        .ok_or_else(|| web.fail(js::vm::ErrorKind::Type, "Illegal invocation"))
}

/// Returns what is kept with an exception, or `null`.
fn kept(this: Obj, name: &str) -> Value {
    crate::object::head(&this)
        .and_then(|head| head.kept(name))
        .unwrap_or(Value::NULL)
}

/// Makes the exception for something that takes too much room.
pub fn new_quota_error(web: &Web, message: &str) -> Obj {
    let proto = web.proto_of_interface(QUOTA_ERROR);
    let made = make(
        web,
        proto,
        web.text("QuotaExceededError"),
        web.text(message),
    );
    let made = made.expect("both are strings");
    if let Some(head) = crate::object::head(&made) {
        head.interface.set(QUOTA_ERROR);
    }
    made
}

/// Makes the error of a socket stream, with a prototype, a message and the
/// code and reason its connection ends with.
///
/// # Errors
///
/// Fails if the message is no string.
pub fn new_socket_error(
    web: &Web,
    proto: Obj,
    message: Value,
    code: Option<u16>,
    reason: &str,
) -> Result<Obj> {
    let made = make(web, proto, web.text("WebSocketError"), message)?;
    if let Some(head) = crate::object::head(&made) {
        head.interface.set(Interface::named("WebSocketError"));
        let code = code.map_or(Value::NULL, |code| u32::from(code).into());
        head.keep("closeCode", code);
        head.keep("reason", web.text(reason));
    }
    Ok(made)
}

/// Makes the error about a constraint that cannot be met, with a prototype.
///
/// # Errors
///
/// Fails if the message is no string.
pub fn new_constraint_error(
    web: &Web,
    proto: Obj,
    constraint: Value,
    message: Value,
) -> Result<Obj> {
    let made = make(web, proto, web.text("OverconstrainedError"), message)?;
    if let Some(head) = crate::object::head(&made) {
        head.interface.set(Interface::named("OverconstrainedError"));
        head.keep("constraint", constraint);
    }
    Ok(made)
}

/// Returns the code and reason an error of a socket stream was made with, or
/// nothing for any other value.
pub fn socket_error_parts(web: &Web, value: Value) -> Option<(Option<u16>, String)> {
    let object = value.as_object()?;
    let head = crate::object::head(&object)?;
    if head.interface.get() != Interface::named("WebSocketError") {
        return None;
    }
    let code = kept(object, "closeCode")
        .as_number()
        .map(|code| code as u16);
    Some((code, web.string(kept(object, "reason"))))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "DOMException",
        &[
            call(NEW, |web, proto, args| {
                let name = args[1];
                make(web, proto, name, args[0]).map(Value::from)
            }),
            call("name", |web, this, _| {
                read(web, this, |data| data.name.into())
            }),
            call("message", |web, this, _| {
                read(web, this, |data| data.message.into())
            }),
            call("code", |web, this, _| {
                read(web, this, |data| {
                    let found = CODES.iter().find(|(name, _)| data.name.is(name));
                    found.map_or(0, |(_, code)| *code).into()
                })
            }),
        ],
    ),
    (
        "QuotaExceededError",
        &[
            call(NEW, |web, proto, args| {
                let read = |name: &str| web.field(args[1], name).as_number();
                let (quota, requested) = (read("quota"), read("requested"));
                let is_bad = [quota, requested]
                    .iter()
                    .flatten()
                    .any(|number| *number < 0.0)
                    || matches!((quota, requested), (Some(quota), Some(requested)) if requested < quota);
                if is_bad {
                    let message = "The quota or the requested amount is out of range.";
                    return Err(web.fail(js::vm::ErrorKind::Range, message));
                }
                let name = web.text("QuotaExceededError");
                let made = make(web, proto, name, args[0])?;
                if let Some(head) = crate::object::head(&made) {
                    let show = |number: Option<f64>| number.map_or(Value::NULL, Value::from);
                    head.interface.set(QUOTA_ERROR);
                    head.keep("quota", show(quota));
                    head.keep("requested", show(requested));
                }
                Ok(made.into())
            }),
            call("quota", |_, this, _| Ok(kept(this, "quota"))),
            call("requested", |_, this, _| Ok(kept(this, "requested"))),
        ],
    ),
    (
        "OverconstrainedError",
        &[
            call(NEW, |web, proto, args| {
                new_constraint_error(web, proto, args[0], args[1]).map(Value::from)
            }),
            call("constraint", |_, this, _| Ok(kept(this, "constraint"))),
        ],
    ),
];

/// Describes an error for people: the message, script, line and column.
pub fn describe(web: &Web, error: Value) -> (String, String, u32, u32) {
    let mut message = web.show(error);
    let mut place = (String::new(), 0, 0);
    if let Some(object) = error.as_object() {
        if let Some(exception) = data::<ExceptionData>(&object) {
            message = format!("{}: {}", *exception.name, *exception.message);
        }
        let stack = web
            .get(object, web.state.keys.stack)
            .unwrap_or(Value::UNDEFINED);
        web.take_exception();
        if let Some(found) = place_in(&web.string(stack)) {
            place = found;
        }
    }
    if let Some(found) = web.take_origin(error).filter(|_| place.0.is_empty()) {
        place = found;
    }
    (message, place.0, place.1, place.2)
}

/// Finds the script, line and column in the text of a stack: the place a
/// script that could not be read names first, or else the first frame.
fn place_in(stack: &str) -> Option<(String, u32, u32)> {
    let mut lines = stack.lines();
    let title = lines.next()?;
    let is_unread = lines
        .next()
        .is_some_and(|line| line.starts_with("SyntaxError: "));
    let line = match is_unread {
        true => title,
        false => stack
            .lines()
            .find(|line| line.trim_start().starts_with("at "))?,
    };
    let line = line.trim_start().trim_start_matches("at ");
    let place = match line.rfind('(') {
        Some(open) => line[open + 1..].trim_end_matches(')'),
        None => line,
    };
    let (rest, column) = place.rsplit_once(':')?;
    let (name, row) = rest.rsplit_once(':')?;
    Some((name.to_owned(), row.parse().ok()?, column.parse().ok()?))
}

/// Tells the page about an error nobody handled, and the console if the page
/// does not care.
pub fn report(web: &Web, error: Value) {
    if web.is_interrupted() {
        return;
    }
    let failure = failure_of(web, error);
    report_failure(web, &failure, error);
}

/// Describes an error nobody handled.
fn failure_of(web: &Web, error: Value) -> Failure {
    let (message, mut name, line, column) = describe(web, error);
    if name.is_empty() || name == "<anonymous>" {
        let scope = web.scope();
        if let Some(window) = scope.window.as_ref() {
            name = crate::document::info(window.document())
                .map(|info| info.url.borrow().to_string())
                .unwrap_or_default();
        }
    }
    Failure {
        message: format!("Uncaught {message}"),
        name,
        place: (line, column),
    }
}

/// Tells the page that a script of a stranger failed, but not how, and the
/// console what happened if the page does not care.
pub fn report_muted(web: &Web, error: Value) {
    if web.is_interrupted() {
        return;
    }
    let failure = failure_of(web, error);
    let hidden = Failure {
        message: "Script error.".to_owned(),
        name: String::new(),
        place: (0, 0),
    };
    if !tell_page(web, &hidden, Value::NULL) {
        tell_console(web, &failure, error);
    }
}

/// Tells the page about an error that was described, and the console if the
/// page does not care.
pub fn report_failure(web: &Web, failure: &Failure, error: Value) {
    if !tell_page(web, failure, error) {
        tell_console(web, failure, error);
    }
}

/// Fires `error` at the global object for an error that was described. Reports
/// whether the page took care of it.
fn tell_page(web: &Web, failure: &Failure, error: Value) -> bool {
    let global = web.realm().global;
    let is_told = web.is_reporting.replace(true);
    let handled = !is_told && web.scope_of(global).is_some() && {
        let fields = [
            ("message", web.text(&failure.message)),
            ("filename", web.text(&failure.name)),
            ("lineno", failure.place.0.into()),
            ("colno", failure.place.1.into()),
            ("error", error),
        ];
        let made = event::new_event(web, Interface::named("ErrorEvent"), "error", 2, &fields);
        !event::dispatch(web, global, made)
    };
    web.is_reporting.set(is_told);
    handled
}

/// Tells the console, or the maker of a worker, about an error the page did
/// not take care of.
fn tell_console(web: &Web, failure: &Failure, error: Value) {
    let Failure {
        message,
        name,
        place: (line, column),
    } = failure;
    let copy = Failure {
        message: message.clone(),
        name: name.clone(),
        place: (*line, *column),
    };
    web.tell(|watcher| watcher.threw(web, error, failure, None));
    if !web.tell_maker(copy) {
        let text = format!("{message}\n    at {name}:{line}:{column}");
        web.client.console("error", &text);
    }
}

/// Tells the page about promises that were rejected and not handled.
pub fn report_rejections(web: &Web) {
    let rejected = web.state.rejections.take();
    if rejected.is_empty() {
        return;
    }
    let held = rejected
        .iter()
        .flat_map(|(promise, realm)| [promise.erase(), realm.erase()])
        .collect();
    web.queue_task(held, |web, held| {
        for pair in held.chunks_exact(2) {
            let promise: Obj = unsafe { gc::Gc::from_ptr(pair[0].as_ptr().cast()) };
            let realm: gc::Gc<js::vm::Realm> = unsafe { gc::Gc::from_ptr(pair[1].as_ptr().cast()) };
            let Some(state) = promise.data::<PromiseData>() else {
                continue;
            };
            let fields = [("promise", promise.into()), ("reason", state.result())];
            let interface = Interface::named("PromiseRejectionEvent");
            let tell = |name: &str, flags| {
                web.in_realm(realm, || {
                    let made = event::new_event(web, interface, name, flags, &fields);
                    event::dispatch(web, realm.global, made)
                })
            };
            if state.is_reported() {
                if state.is_handled() {
                    tell("rejectionhandled", 0);
                }
                continue;
            }
            if state.is_handled() {
                continue;
            }
            state.set_reported();
            let error = state.result();
            if tell("unhandledrejection", 2) {
                let (message, name, line, column) = describe(web, error);
                let text = format!("Uncaught (in promise) {message}");
                let failure = Failure {
                    message: text.clone(),
                    name,
                    place: (line, column),
                };
                web.tell(|watcher| watcher.threw(web, error, &failure, Some(promise)));
                web.client.console("error", &text);
            }
        }
    });
}
