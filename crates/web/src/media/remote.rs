//! Other devices that could play an element: there are none, neither screens in
//! the network nor other loudspeakers.

use super::has;
use crate::bind::{Class, both, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, NodeRef};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::{Cell, RefCell};

/// The data of a `RemotePlayback`.
struct Remote {
    /// The element.
    node: NodeRef,
    /// The functions that want to know whether there are devices, by number.
    watchers: RefCell<Vec<(u32, Value)>>,
    /// The number of the last one.
    last: Cell<u32>,
}

unsafe impl Trace for Remote {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
        for (_, function) in &*self.watchers.borrow() {
            function.trace(marker);
        }
    }
}

/// Returns the attribute that forbids other devices.
fn forbidden() -> Atom {
    Atom::new("disableremoteplayback")
}

/// Returns the data of an object unless its element is not to be played
/// elsewhere.
///
/// # Errors
///
/// Fails if the attribute `disableremoteplayback` is there.
fn remote<'o>(web: &Web, this: &'o Obj) -> Result<&'o Remote> {
    let own = data::<Remote>(this).expect("the interface was checked");
    if has(own.node, forbidden()) {
        let message = "disableRemotePlayback attribute is present.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    Ok(own)
}

/// Reports whether the window of an element is gone.
fn is_detached(web: &Web, own: &Remote) -> bool {
    let global = web.global_for(own.node.owner());
    global.is_none_or(|global| web.is_gone(global))
}

/// Lets a function know whether there are devices.
fn watch(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = remote(web, &this)?;
    if is_detached(web, own) {
        let message = "Availability monitoring is not supported on this device.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let number = own.last.get() + 1;
    own.last.set(number);
    own.watchers.borrow_mut().push((number, args[0]));
    web.queue_in(web.realm().global, this, move |web, this| {
        let own = data::<Remote>(&this).expect("it was held");
        let watchers = own.watchers.borrow();
        let function = watchers.iter().find(|own| own.0 == number).map(|own| own.1);
        drop(watchers);
        if let Some(function) = function {
            web.invoke(function, Value::UNDEFINED, &[Value::FALSE]);
        }
    });
    Ok(number.into())
}

/// Forgets a function that wanted to know that, or all.
fn cancel(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = remote(web, &this)?;
    let mut watchers = own.watchers.borrow_mut();
    let Some(number) = args[0].as_number() else {
        watchers.clear();
        return Ok(Value::UNDEFINED);
    };
    let count = watchers.len();
    watchers.retain(|own| f64::from(own.0) != number);
    if watchers.len() == count {
        let message = "A callback with the given id is not found.";
        return Err(web.fail_dom("NotFoundError", message));
    }
    Ok(Value::UNDEFINED)
}

/// Would let the user choose a device.
fn prompt(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = remote(web, &this)?;
    let (name, message) = if is_detached(web, own) {
        let message = "RemotePlayback::prompt() does not work in a detached window.";
        ("InvalidAccessError", message)
    } else if !web.is_activated() {
        let message = "RemotePlayback::prompt() requires user gesture.";
        ("InvalidAccessError", message)
    } else {
        ("NotFoundError", "No remote playback devices found.")
    };
    Err(web.fail_dom(name, message))
}

/// Chooses what plays the sound of an element. Only the usual device is known.
fn set_sink(web: &Web, this: Obj, args: &[Value]) -> Result {
    let wanted = web.string(args[0]);
    let failure = match wanted.as_str() {
        "" | "default" => None,
        "communications" => Some(("SecurityError", "No permission to use requested device")),
        _ => Some(("NotFoundError", "Requested device not found")),
    };
    let promise = web.new_promise();
    let node = web.node(this);
    web.queue_in(
        web.realm().global,
        promise,
        move |web, promise| match failure {
            None => {
                *web.media(node).sink.borrow_mut() = wanted;
                web.resolve_promise(promise, Value::UNDEFINED);
            }
            Some((name, message)) => {
                let error = crate::error::new_exception(web, name, message);
                web.reject_promise(promise, error.into());
            }
        },
    );
    Ok(promise.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLMediaElement",
        &[
            call("remote", |web, this, _| {
                web.kept(this, "remote", || {
                    let made = Remote {
                        node: web.node(this),
                        watchers: RefCell::default(),
                        last: Cell::new(0),
                    };
                    Ok(web.new_platform(Interface::named("RemotePlayback"), made))
                })
            }),
            both(
                "disableRemotePlayback",
                |web, this, _| Ok(has(web.node(this), forbidden()).into()),
                |web, this, args| {
                    let node = web.node(this);
                    match args[0] == Value::TRUE {
                        true => web.set_attribute(node, forbidden(), ""),
                        false => {
                            web.drop_attribute(node, dom::Namespace::None, forbidden());
                        }
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("sinkId", |web, this, _| {
                Ok(web.text(&web.media(web.node(this)).sink.borrow()))
            }),
            call("setSinkId", set_sink),
        ],
    ),
    (
        "RemotePlayback",
        &[
            call("watchAvailability", watch),
            call("cancelWatchAvailability", cancel),
            call("prompt", prompt),
            call("state", |web, _, _| Ok(web.text("disconnected"))),
        ],
    ),
];
