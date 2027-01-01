//! `navigator.plugins` and `navigator.mimeTypes`, which are empty where no
//! viewer shows PDF files in pages.

use crate::bind::{Class, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::web::Web;
use js::object::Obj;
use js::value::{Result, Value};

/// The properties of the lists: none.
static EMPTY: Rules = Rules {
    item: Some(|_, _, _| None),
    count: Some(|_, _| 0),
    ..Rules::NONE
};

/// Returns a list of a navigator, always the same one.
///
/// # Errors
///
/// Fails if the list cannot be kept.
fn list(web: &Web, this: Obj, name: &'static str, interface: &str) -> Result {
    web.kept(this, name, || {
        Ok(web.new_exotic(Interface::named(interface), &EMPTY, ()))
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator",
        &[
            call("plugins", |web, this, _| {
                list(web, this, "plugins", "PluginArray")
            }),
            call("mimeTypes", |web, this, _| {
                list(web, this, "mimeTypes", "MimeTypeArray")
            }),
        ],
    ),
    (
        "PluginArray MimeTypeArray",
        &[
            call("length", |_, _, _| Ok(Value::ZERO)),
            call("item", |_, _, _| Ok(Value::NULL)),
            call("namedItem", |_, _, _| Ok(Value::NULL)),
            call("refresh", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
];
