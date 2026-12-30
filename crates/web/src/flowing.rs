//! Streams of markup that is read right into a page, such as those
//! `streamHTML` returns.

use crate::document::info;
use crate::markup::{Place, around, context_of, options_for};
use crate::node::is_connected;
use crate::observer::Change;
use crate::sanitizer::Asked;
use crate::script::{Pending, Source, is_script};
use crate::streams::writable::{self, Sink};
use crate::streams::{self, Held, held};
use crate::web::Web;
use dom::{FastSet, NodeRef};
use gc::{Gc, Marker, Trace};
use html::{Parser, Step};
use js::object::{Obj, Object};
use js::value::{Kind, Result, Value};
use js::vm::Realm;
use std::cell::{Cell, RefCell};

/// The data of what reads such a stream.
struct Flow {
    /// The parser, until it is done.
    parser: RefCell<Option<Parser>>,
    /// The document of the node the stream was asked of.
    document: NodeRef,
    /// The node the markup goes into.
    target: NodeRef,
    /// The child it comes before, if it is not the end.
    before: Option<NodeRef>,
    /// Whether scripts run.
    runs: bool,
    /// Where errors are made.
    realm: Gc<Realm>,
    /// The controller of the stream.
    controller: Cell<Option<Obj>>,
    /// The promise for the end.
    end: Cell<Option<Obj>>,
    /// The script the parser waits for.
    blocking: RefCell<Option<Pending>>,
    /// The scripts that run once everything was read.
    deferred: RefCell<Vec<Pending>>,
    /// Whether the parser runs right now, or a script it waited for.
    is_running: Cell<bool>,
    /// The style sheet whose end was not read yet.
    style: Cell<Option<NodeRef>>,
    /// Whether nothing more is to be read.
    is_stopped: Cell<bool>,
    /// Why the stream failed.
    error: Cell<Option<Value>>,
}

unsafe impl Trace for Flow {
    fn trace(&self, marker: &mut Marker) {
        if let Some(parser) = &*self.parser.borrow() {
            parser.trace(marker);
        }
        self.document.trace(marker);
        self.target.trace(marker);
        self.before.trace(marker);
        self.style.trace(marker);
        self.realm.trace(marker);
        self.controller.trace(marker);
        self.end.trace(marker);
        self.blocking.borrow().trace(marker);
        let deferred = self.deferred.borrow();
        deferred.iter().for_each(|script| script.trace(marker));
        self.error.trace(marker);
    }
}

/// Returns the data of what reads a stream.
fn flow(object: &Obj) -> &Flow {
    object.data::<Flow>().expect("the object reads a stream")
}

/// Reports whether a document was shown in a window that is gone.
fn is_gone(web: &Web, document: NodeRef) -> bool {
    let global = info(document).and_then(|info| info.global.get());
    let scope = global.and_then(|global| web.scope_of(global));
    scope.is_some_and(|scope| {
        let window = scope.window.as_ref();
        window.is_some_and(|window| window.is_closed.get())
    })
}

/// Starts a stream of markup that goes somewhere, which is cleaned if `is_safe`
/// is set.
///
/// # Errors
///
/// Fails when nothing can go there or no policy agrees.
pub(crate) fn stream(web: &Web, this: Obj, args: &[Value], place: Place, is_safe: bool) -> Result {
    let node = web.node(this);
    let realm = web.realm_for(node);
    let checked = match is_safe {
        true => Asked::Options(args[0], None),
        false => {
            let sink = place.sink(node, true);
            let ask = || web.compliant_wish(args[0], &sink, (false, true));
            web.in_realm(realm, ask)?.0
        }
    };
    let Some(target) = around(web, node, place)? else {
        let message = "The node has no parent.";
        return Err(web.fail_dom("HierarchyRequestError", message));
    };
    let context = context_of(web, target);
    if is_script(context) {
        let message = "Markup cannot be streamed into a script.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let document = node.owner();
    if is_gone(web, document) {
        let message = "The document is not shown anymore.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let wish = checked.settle(web)?;
    let before = match place {
        Place::Inside | Place::Last => None,
        Place::First => target.first(),
        Place::Before => Some(node),
        Place::After | Place::Instead => node.next(),
    };
    let object = web.heap.pause(|| {
        let options = options_for(web, document);
        let mut parser = Parser::live(&web.heap, context, (target, before), options);
        parser.sanitize(wish.filter);
        let made = Flow {
            parser: RefCell::new(Some(parser)),
            document,
            target,
            before,
            runs: wish.runs,
            realm,
            controller: Cell::new(None),
            end: Cell::new(None),
            blocking: RefCell::default(),
            deferred: RefCell::default(),
            is_running: Cell::new(false),
            style: Cell::new(None),
            is_stopped: Cell::new(false),
            error: Cell::new(None),
        };
        Object::with(web, Kind::Object, web.bare_shape, made)
    });
    let sink = Sink::Native {
        write,
        close,
        abort: |web, held, _| {
            web.stop_flow(streams::object(held[0]));
            web.resolved(Value::UNDEFINED)
        },
        held: held([object.into()]),
    };
    let (made, controller) = web.in_realm(realm, || writable::new_native(web, sink, 1.0))?;
    flow(&object).controller.set(Some(controller));
    if let Some(info) = info(document) {
        info.flows.borrow_mut().push(object);
    }
    match place {
        Place::Inside => web.replace_all(target, None),
        Place::Instead => web.remove(node),
        _ => {}
    }
    Ok(made.into())
}

/// Reads a chunk of a stream.
fn write(web: &Web, held: &Held, chunk: Value) -> Obj {
    let object = streams::object(held[0]);
    let own = flow(&object);
    let text = match web.to_str(chunk) {
        Ok(text) => text.to_string(),
        Err(thrown) => {
            let promise = web.settled(Err(thrown));
            web.stop_flow(object);
            return promise;
        }
    };
    let is_moved = own
        .before
        .is_some_and(|before| before.parent() != Some(own.target));
    if is_moved && !own.is_stopped.get() {
        web.lose_flow(object);
    }
    if own.error.get().is_none() {
        if let Some(parser) = &mut *own.parser.borrow_mut() {
            parser.feed(&text);
        }
        web.run_flow(object);
    }
    match own.error.get() {
        Some(error) => web.rejected(error),
        None => web.resolved(Value::UNDEFINED),
    }
}

/// Follows the end of a stream.
fn close(web: &Web, held: &Held) -> Obj {
    let object = streams::object(held[0]);
    let own = flow(&object);
    let promise = web.new_promise();
    own.end.set(Some(promise));
    if let Some(parser) = &mut *own.parser.borrow_mut() {
        parser.finish();
    }
    web.run_flow(object);
    promise
}

impl Web {
    /// Reads what came of a stream until that ends or a script must be there
    /// first.
    fn run_flow(&self, object: Obj) {
        let own = flow(&object);
        if own.is_running.replace(true) {
            return;
        }
        while own.blocking.borrow().is_none() && !own.is_stopped.get() {
            let (step, is_lost) = {
                let mut parser = own.parser.borrow_mut();
                let Some(parser) = &mut *parser else { break };
                let step = self.heap.pause(|| parser.run(&self.heap));
                (step, parser.is_lost())
            };
            self.follow_flow(own);
            if is_lost {
                self.lose_flow(object);
                break;
            }
            match step {
                Step::NeedInput => break,
                Step::Remove => {
                    let mut parser = own.parser.borrow_mut();
                    let removed = parser.as_mut().map(Parser::take_removed);
                    drop(parser);
                    self.remove_replaced(own.document, removed.unwrap_or_default());
                }
                Step::Script(node) => self.run_flowing(object, node),
                Step::Done => self.end_flow(object),
            }
        }
        own.is_running.set(false);
        if own.is_stopped.get() {
            self.stop_flow(object);
        }
    }

    /// Runs a script that was read from a stream, or lets it wait.
    fn run_flowing(&self, object: Obj, node: NodeRef) {
        let own = flow(&object);
        let script = self.info(node);
        if self.is_idle() {
            self.checkpoint();
        }
        if own.is_stopped.get() {
            script.is_started.set(true);
        } else if own.runs && node.owner() != own.document && is_connected(node) {
            script.is_started.set(true);
        } else if own.runs && is_connected(node) {
            script.is_parsed.set(true);
            script.flow.set(Some(object));
            self.trust_parsed_script(node);
            self.prepare_script(node);
        }
    }

    /// Follows the end of what was read from a stream.
    fn end_flow(&self, object: Obj) {
        let own = flow(&object);
        let parser = own.parser.borrow_mut().take();
        if let Some(node) = parser.and_then(|parser| parser.unfinished()) {
            self.silence_scripts(node);
        }
        self.forget_flow(object);
        if let Some(end) = own.end.take() {
            self.resolve_promise(end, Value::UNDEFINED);
        }
        if !own.deferred.borrow().is_empty() {
            self.queue_task(vec![object.erase()], |web, held| {
                web.run_flow_deferred(unsafe { Gc::from_ptr(held[0].as_ptr().cast()) });
            });
        }
    }

    /// Runs the scripts of a stream that waited for its end and are there.
    fn run_flow_deferred(&self, object: Obj) {
        let own = flow(&object);
        loop {
            let is_there = own
                .deferred
                .borrow()
                .first()
                .is_some_and(|next| !matches!(*next.source.borrow(), Source::Waiting));
            if !is_there {
                return;
            }
            let next = own.deferred.borrow_mut().remove(0);
            self.run_prepared(&next);
        }
    }

    /// Notes a script from a stream that is being loaded. The parser waits for
    /// it if `is_blocking` is set.
    pub(crate) fn queue_flowing(&self, object: Obj, pending: Pending, is_blocking: bool) {
        let own = flow(&object);
        match is_blocking {
            true => *own.blocking.borrow_mut() = Some(pending),
            false => own.deferred.borrow_mut().push(pending),
        }
    }

    /// Runs a script from a stream that was loaded, once it is its turn.
    /// Returns the script if it did not wait for the stream.
    pub(crate) fn flowing_arrived(
        &self,
        object: Obj,
        node: NodeRef,
        source: Source,
    ) -> Option<Source> {
        let own = flow(&object);
        let blocking = own
            .blocking
            .borrow_mut()
            .take_if(|script| script.node == node);
        if let Some(pending) = blocking {
            *pending.source.borrow_mut() = source;
            own.is_running.set(true);
            self.run_prepared(&pending);
            self.checkpoint();
            own.is_running.set(false);
            self.run_flow(object);
            return None;
        }
        let at = own
            .deferred
            .borrow()
            .iter()
            .position(|script| script.node == node);
        let Some(at) = at else {
            return (!own.is_stopped.get()).then_some(source);
        };
        *own.deferred.borrow()[at].source.borrow_mut() = source;
        if own.parser.borrow().is_none() {
            self.run_flow_deferred(object);
        }
        None
    }

    /// Does what nodes that came from a stream ask for.
    fn follow_flow(&self, own: &Flow) {
        let (added, grown, open) = {
            let mut parser = own.parser.borrow_mut();
            let Some(parser) = &mut *parser else { return };
            (
                parser.take_added(),
                parser.take_grown(),
                parser.open_style(),
            )
        };
        let (nodes, olds): (Vec<NodeRef>, Vec<String>) = grown.into_iter().unzip();
        let (added, nodes) = (self.hold(added), self.hold(nodes));
        let closed = own.style.replace(open).filter(|style| open != Some(*style));
        self.with_reactions(|| {
            for node in added.iter().copied() {
                if node.shadow().is_some() {
                    self.has_shadows.set(true);
                }
                if !own.runs && is_script(node) {
                    self.silence_scripts(node);
                }
                if let Some(parent) = node.parent() {
                    let change = Change::Children {
                        added: &[node],
                        removed: &[],
                        previous: node.previous(),
                        next: node.next(),
                    };
                    self.record(parent, change);
                }
                if node.kind() != dom::Kind::Element {
                    continue;
                }
                self.bind_flowing(node);
                if !is_connected(node) {
                    if crate::picture::is_picture(node) && self.global_for(node.owner()).is_some() {
                        self.update_picture(node);
                    }
                } else if !is_script(node) && open != Some(node) {
                    self.element_connected(node);
                }
            }
            for (node, old) in nodes.iter().zip(&olds) {
                self.record(*node, Change::Data { old });
            }
            let mut told: FastSet<NodeRef> = open.into_iter().collect();
            let parents = added.iter().chain(nodes.iter());
            let parents = parents.filter_map(|node| node.parent()).chain(closed);
            for parent in parents.filter(|parent| !is_script(*parent)) {
                if told.insert(parent) {
                    self.children_changed(parent);
                }
            }
        });
    }

    /// Lets a stream fail with a `DOMException`.
    fn fail_flow(&self, object: Obj, name: &str, message: &str) {
        let own = flow(&object);
        let error = self.in_realm(own.realm, || {
            self.fail_dom(name, message);
            self.take_exception()
        });
        own.error.set(Some(error));
        if let Some(controller) = own.controller.get() {
            writable::fail_if_writable(self, controller, error);
        }
        if let Some(end) = own.end.take() {
            self.reject_promise(end, error);
        }
        self.stop_flow(object);
    }

    /// Lets a stream fail since the node its markup comes before is not there
    /// anymore.
    fn lose_flow(&self, object: Obj) {
        let message = "The node the markup comes before was moved.";
        self.fail_flow(object, "HierarchyRequestError", message);
    }

    /// Stops reading a stream, now or once the parser returns.
    fn stop_flow(&self, object: Obj) {
        let own = flow(&object);
        own.is_stopped.set(true);
        if own.is_running.get() {
            return;
        }
        let parser = own.parser.borrow_mut().take();
        if let Some(node) = parser.and_then(|parser| parser.open_script()) {
            self.silence_scripts(node);
        }
        if let Some(style) = own.style.take() {
            self.children_changed(style);
        }
        let blocking = own.blocking.borrow_mut().take();
        let deferred = own.deferred.take();
        for script in blocking.iter().chain(&deferred) {
            self.release_frames(script.node.owner(), script.node);
        }
        self.forget_flow(object);
    }

    /// Forgets a stream that is over.
    fn forget_flow(&self, object: Obj) {
        if let Some(info) = info(flow(&object).document) {
            info.flows.borrow_mut().retain(|known| *known != object);
        }
    }

    /// Lets all streams into a document fail that is not shown anymore.
    pub(crate) fn fail_flows(&self, document: NodeRef) {
        let flows = info(document).map(|info| info.flows.borrow().clone());
        for object in flows.unwrap_or_default() {
            let message = "The document is not shown anymore.";
            self.fail_flow(object, "InvalidStateError", message);
        }
    }
}
