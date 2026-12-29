//! The Observable API, which is written in the language itself and set up in a
//! realm when it is first asked for.

use crate::idl::Interface;
use crate::web::{Scope, Web};
use js::value::{Result, Value};

/// A function that takes the global object and the prototype of event targets
/// and defines what belongs to observables.
const SOURCE: &[u8] = include_bytes!("observable.js");

/// The names on the global object it defines.
pub const GLOBALS: [&str; 2] = ["Observable", "Subscriber"];

impl Web {
    /// Defines `Observable`, `Subscriber` and `EventTarget.prototype.when` in
    /// a realm, unless that was done before. What fails is reported.
    pub(crate) fn install_observables(&self, scope: &Scope) {
        if scope.classes.has_observables.replace(true) {
            return;
        }
        self.in_realm(scope.realm(), || {
            let run = || -> Result<Value> {
                let make = self.run_script(SOURCE, "native")?;
                let targets = self.proto_in(scope, Interface::named("EventTarget"));
                self.call(
                    make,
                    Value::UNDEFINED,
                    &[scope.global().into(), targets.into()],
                )
            };
            if run().is_err() {
                let thrown = self.take_exception();
                crate::error::report(self, thrown);
            }
        });
    }
}
