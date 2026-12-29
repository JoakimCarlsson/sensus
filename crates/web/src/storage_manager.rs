//! `navigator.storage`: how much a page keeps and whether it stays.

use js::value::{Result, Value};

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::web::Web;

/// The number of bytes an origin is told it may keep.
const QUOTA: f64 = (10_u64 << 30) as f64;

/// Fails for a global object whose origin keeps nothing.
///
/// # Errors
///
/// Fails with a `TypeError` when the origin is opaque.
fn check_origin(web: &Web) -> Result<()> {
    if web.scope().origin.borrow().is_opaque() {
        return Err(crate::event::fail_type(
            web,
            "The current context has no storage.",
        ));
    }
    Ok(())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Navigator WorkerNavigator",
        &[call("storage", |web, this, _| {
            web.kept(this, "storage", || {
                Ok(web.new_platform(Interface::named("StorageManager"), ()))
            })
        })],
    ),
    (
        "StorageManager",
        &[
            call("persisted", |web, _, _| {
                check_origin(web)?;
                Ok(Value::FALSE)
            }),
            call("persist", |web, _, _| {
                check_origin(web)?;
                Ok(Value::FALSE)
            }),
            call("estimate", |web, _, _| {
                check_origin(web)?;
                let fields = [
                    ("usage", Value::number(0.0)),
                    ("quota", Value::number(QUOTA)),
                ];
                Ok(web.object_with(&fields).into())
            }),
        ],
    ),
];
