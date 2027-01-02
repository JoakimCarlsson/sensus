//! Going from one document of a window to the next: what both are told about it
//! and the view transition that shows it.

use crate::document::info;
use crate::event;
use crate::idl::Interface;
use crate::navigation::{Entry, Landing};
use crate::voyage::kind_of;
use crate::web::Web;
use css::sheet::RuleKind;
use dom::NodeRef;
use js::object::Obj;
use js::value::Value;
use std::rc::Rc;

/// How a document came to be shown.
pub struct Arrival {
    /// What was shown before, if this one may know.
    pub from: Option<Rc<Entry>>,
    /// The way in the words of `NavigationType`.
    pub kind: &'static str,
}

impl Web {
    /// Returns the types of the view transition a document wants when it is left
    /// or shown, or nothing if it wants none.
    fn wanted_crossing(&self, document: NodeRef) -> Option<Vec<String>> {
        let looks = self.looks(document);
        let rules = looks.styles.rules(document)?;
        let rule = rules.crossing.as_ref()?;
        let RuleKind::ViewTransition(list) = &rule.kind else {
            return None;
        };
        let list = list.borrow();
        css::descriptor::crossing(&list)
    }

    /// Notes how a document came to be shown, in the words of `NavigationType`.
    pub fn note_way(&self, document: NodeRef, from: Option<Rc<Entry>>, kind: &'static str) {
        if let Some(own) = info(document) {
            *own.arrival.borrow_mut() = Some(Arrival { from, kind });
        }
    }

    /// Tells the document of a window that another one is about to take its
    /// place. Gives back what is to be shown, unless a view transition has to
    /// look at the document first, which goes on with it then.
    pub fn swap(&self, global: Obj, landing: Landing) -> Option<Landing> {
        let scope = self.scope_of(global).expect("the object is a window");
        let document = scope.document();
        let place = self.place(global);
        let is_told = info(document).is_some_and(|own| own.is_revealed.get());
        if !is_told || place.is_first() {
            return Some(landing);
        }
        let is_near = landing.stays_in(&self.origin_of(global));
        let is_hidden = info(document).is_some_and(|own| own.is_hidden.get());
        let is_shown = is_near && !is_hidden && landing.may_be_shown();
        let was_leaving = place.set_leaving(true);
        let object = self.in_realm(scope.realm(), || {
            let types = is_shown.then(|| self.wanted_crossing(document)).flatten();
            let object = types.map(|types| self.start_crossing(document, &types));
            let activation = is_near.then(|| {
                let from = self.shown_entry(global);
                let entry = landing.entry();
                self.new_activation(global, from.as_ref(), &entry, kind_of(landing.how()))
            });
            let activation = activation.and_then(|made| made.ok());
            let fields = [
                ("activation", activation.map_or(Value::NULL, Into::into)),
                ("viewTransition", object.map_or(Value::NULL, Into::into)),
            ];
            let interface = Interface::named("PageSwapEvent");
            let made = event::new_event(self, interface, "pageswap", 0, &fields);
            event::dispatch(self, global, made);
            object
        });
        place.set_leaving(was_leaving);
        match object {
            Some(object) if !scope.window().is_closed.get() => {
                let ticket = landing.ticket();
                let left = self.hold_landing(object, landing);
                if left.is_none() {
                    place.await_landing(ticket);
                }
                left
            }
            _ => Some(landing),
        }
    }

    /// Tells a document that it is shown for the first time and starts to show
    /// the view transition that leads to it.
    pub fn tell_reveal(&self, global: Obj, document: NodeRef) {
        let Some(own) = info(document) else {
            return;
        };
        if own.is_revealed.replace(true) {
            return;
        }
        let realm = self.realm_of_window(global);
        let object = self.in_realm(realm, || {
            let is_due = own.crossing.borrow().is_some() && !own.is_hidden.get();
            let types = is_due.then(|| self.wanted_crossing(document)).flatten();
            let Some(types) = types else {
                own.crossing.take();
                return None;
            };
            self.receive_crossing(document, &types)
        });
        self.enter(realm, || {
            let fields = [("viewTransition", object.map_or(Value::NULL, Into::into))];
            let interface = Interface::named("PageRevealEvent");
            let made = event::new_event(self, interface, "pagereveal", 0, &fields);
            event::dispatch(self, global, made);
            Ok(())
        });
        if let Some(object) = object {
            self.activate_crossing(object);
        }
    }
}
