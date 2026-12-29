//! Running programs of clients: the `Runtime` domain.

use crate::agent::{Agent, Awaited, Command, Context, Logged, Session, Topic};
use crate::deep::{self, Maker};
use crate::message::{self, Answer, Failure, fail, invalid, is_set, nothing, text, unknown};
use crate::remote::{self, Look};
use gc::Gc;
use js::PromiseState;
use js::object::Obj;
use js::shape::Attributes;
use js::symbol::Key;
use js::value::Value;
use js::vm::{Args, Realm, Vm};
use js::{PromiseData, Spot};
use json::{Json, object};
use std::rc::Rc;
use web::Web;
use web::worker::Failure as Thrown;

/// How much of what programs write is kept for clients that come later.
const MOST_LOGGED: usize = 1000;

/// Runs a command. Returns nothing if the answer comes later.
pub fn run(
    agent: &Rc<Agent>,
    session: &Rc<Session>,
    name: &str,
    command: &Command,
) -> Option<Answer> {
    let params = &command.params;
    let answer = match name {
        "enable" => {
            session.copies.set(is_set(params, "copies"));
            if session.follow(Topic::Runtime, true) {
                let root = session.place;
                for context in &*agent.kept.contexts.borrow() {
                    if agent.root_of(context.place) == root {
                        let shown = describe_context(agent, context);
                        session.send("Runtime.executionContextCreated", shown);
                    }
                }
                let logs = agent.kept.logs.borrow();
                for logged in logs.iter().filter(|one| agent.root_of(one.place) == root) {
                    let shown = agent.show_logged(session, logged);
                    session.send("Runtime.consoleAPICalled", shown);
                }
            }
            if agent.owner.is_some() && !session.is_shadow && agent.web().is_worker_ready() {
                session.send("Inspector.workerScriptLoaded", nothing());
            }
            Ok(nothing())
        }
        "disable" => {
            session.follow(Topic::Runtime, false);
            Ok(nothing())
        }
        "evaluate" => return evaluate(agent, session, command).transpose(),
        "callFunctionOn" => return call_function(agent, session, command).transpose(),
        "awaitPromise" => return await_promise(agent, session, command).transpose(),
        "getProperties" => get_properties(agent, session, params),
        "releaseObject" => text(params, "objectId").and_then(|id| {
            let is_named =
                !params.get("world").is_null() || !params.get("uniqueContextId").is_null();
            let held = agent.handles.find(id).map(|(_, context)| context);
            if !is_named || held == Some(context_for(agent, session, params)?) {
                agent.handles.release(id);
            }
            Ok(nothing())
        }),
        "releaseObjectGroup" => text(params, "objectGroup").map(|group| {
            let number = session.number;
            let fits = |held: &remote::Held| held.session == number && held.group == group;
            agent.handles.release_all(fits);
            nothing()
        }),
        "addBinding" => add_binding(agent, session, params),
        "removeBinding" => text(params, "name").map(|name| {
            session
                .bindings
                .borrow_mut()
                .retain(|(known, _)| known != name);
            nothing()
        }),
        "queryObjects" => query_objects(agent, session, params),
        "globalLexicalScopeNames" => lexical_names(agent, session, params),
        "getIsolateId" => Ok(object! { "id": format!("{:016x}", agent.engine) }),
        "getHeapUsage" => {
            let used = agent.web().heap.stats().bytes as f64;
            Ok(object! { "usedSize": used, "totalSize": used })
        }
        "runIfWaitingForDebugger" => {
            agent.release(session.place);
            Ok(nothing())
        }
        "discardConsoleEntries"
        | "setAsyncCallStackDepth"
        | "setMaxCallStackSizeToCapture"
        | "setCustomObjectFormatterEnabled"
        | "terminateExecution" => Ok(nothing()),
        "compileScript" => compile(agent, session, params),
        _ => unknown(&command.method),
    };
    Some(answer)
}

/// Describes a context.
fn describe_context(agent: &Agent, context: &Context) -> Json {
    let web = agent.web();
    let scope = web.scope_of(context.window);
    let origin = scope.map_or_else(String::new, |scope| scope.origin.borrow().text().to_owned());
    let origin = match &context.world {
        Some(world) if world.starts_with("chrome-extension://") => world.clone(),
        _ if agent.owner.is_some() => agent.address_at(context.place),
        _ if origin == "null" => "://".to_owned(),
        _ => origin,
    };
    let kind = if context.world.is_some() {
        "isolated"
    } else {
        "default"
    };
    object! {
        "context": object! {
            "id": context.id,
            "origin": origin,
            "name": context.world.clone().unwrap_or_default(),
            "uniqueId": unique_id(agent, context.id),
            "auxData": object! {
                "isDefault": context.world.is_none(),
                "type": kind,
                "frameId": agent.frame_id(context.place),
            },
        },
    }
}

/// Returns the name of a context that no other page uses.
fn unique_id(agent: &Agent, id: u32) -> String {
    format!("{}.{id}", agent.engine)
}

impl Agent {
    /// Adds the context of a window or a world in it. Returns its number.
    pub fn add_context(&self, window: Obj, world: Option<&str>) -> u32 {
        let web = self.web();
        let place = web.place_number(window);
        if let Some(world) = world
            && !world.is_empty()
            && let Some(known) = self.context_of(place, Some(world))
        {
            return known;
        }
        let realm = match world {
            Some(name) => web.world(window, name),
            None => web.realm_of_window(window),
        };
        let id = self.next();
        let context = Context {
            id,
            place,
            window,
            realm,
            world: world.map(str::to_owned),
        };
        for session in self.listeners(place, Topic::Runtime) {
            session.send(
                "Runtime.executionContextCreated",
                describe_context(self, &context),
            );
        }
        self.kept.contexts.borrow_mut().push(context);
        let root = self.root_of(place);
        let sessions = self.sessions.borrow().clone();
        for session in sessions.iter().filter(|session| session.place == root) {
            for (name, only) in &*session.bindings.borrow() {
                if only.is_none() || only.as_deref() == world {
                    bind(web, realm, name);
                }
            }
        }
        id
    }

    /// Forgets the contexts of a window that is gone.
    pub fn drop_contexts(&self, window: Obj) {
        let mut gone = Vec::new();
        self.kept.logs.borrow_mut().retain(|logged| {
            let context = self.context(logged.context);
            context.is_ok_and(|(of, _)| of != window)
        });
        self.kept.contexts.borrow_mut().retain(|context| {
            let is_kept = context.window != window;
            if !is_kept {
                gone.push((context.id, context.place));
            }
            is_kept
        });
        let lost: Vec<Awaited> = {
            let mut awaited = self.kept.awaited.borrow_mut();
            let is_lost = |one: &mut Awaited| gone.iter().any(|(id, _)| *id == one.context);
            awaited.extract_if(.., is_lost).collect()
        };
        let is_closing = self.web().is_closing(window);
        for lost in lost.into_iter().filter(|_| !is_closing) {
            let answer = fail("Execution context was destroyed.");
            self.answer(&lost.session, lost.id, answer);
        }
        for (id, place) in gone.iter().filter(|_| !is_closing) {
            self.emit(
                *place,
                Topic::Runtime,
                "Runtime.executionContextDestroyed",
                || {
                    object! {
                        "executionContextId": *id,
                        "executionContextUniqueId": unique_id(self, *id),
                    }
                },
            );
        }
        self.handles
            .release_all(|held| gone.iter().any(|(id, _)| *id == held.context));
    }
}

/// Gives a realm a function that tells clients it was called.
fn bind(web: &Web, realm: Gc<Realm>, name: &str) {
    web.in_realm(realm, || {
        let function = web.new_native(
            web.key(name),
            1,
            |vm: &Vm, args: &Args| {
                let web = Web::of(vm);
                let Some(payload) = args.get(0).as_string().filter(|_| args.list.len() == 1) else {
                    let message = "Invalid arguments: should be exactly one string.";
                    return Err(web.fail(js::vm::ErrorKind::Type, message));
                };
                let name = web.string(args.capture(0));
                let global = web.realm_of(args.callee)?.global;
                web.tell(|watcher| watcher.called(web, global, &name, &payload.to_string()));
                Ok(Value::UNDEFINED)
            },
            vec![web.text(name)],
        );
        let key = web.key(name);
        web.put(realm.global, key, function.into(), Attributes::ALL);
    });
}

/// Adds a function of the client to contexts.
fn add_binding(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let name = text(params, "name")?;
    let world = params.get("executionContextName").as_str();
    let only = params.get("executionContextId").as_i64();
    if only.is_none() {
        let known = (name.to_owned(), world.map(str::to_owned));
        let mut bindings = session.bindings.borrow_mut();
        if !bindings.contains(&known) {
            bindings.push(known);
        }
    }
    let realms: Vec<_> = {
        let contexts = agent.kept.contexts.borrow();
        let fits = |context: &&Context| match only {
            Some(id) => i64::from(context.id) == id,
            None => {
                agent.root_of(context.place) == session.place
                    && (world.is_none() || context.world.as_deref() == world)
            }
        };
        let found = contexts.iter().filter(fits);
        found.map(|context| context.realm).collect()
    };
    for realm in realms {
        bind(agent.web(), realm, name);
    }
    Ok(nothing())
}

/// Returns the number of the context of a world in a frame, which is made if it
/// is not there, with the program it needs. Without a name it is that of the
/// page.
fn world_context(agent: &Agent, session: &Session, world: &Json) -> Result<u32, Failure> {
    let place = agent.place_in(session, world)?;
    let name = world.get("name").as_str();
    if let Some(known) = agent.context_of(place, name) {
        return Ok(known);
    }
    if name.is_none() {
        return fail("Cannot find default execution context");
    }
    let window = agent.window_at(place).expect("the place was checked");
    let id = agent.add_context(window, name);
    if let Some(source) = world.get("source").as_str() {
        let (_, realm) = agent.context(id)?;
        let web = agent.web();
        if let Err(error) = web.probe(realm, || web.run_script(source.as_bytes(), "")) {
            return fail(web.show(error));
        }
    }
    Ok(id)
}

/// Returns the number of the context a command is for.
fn context_for(agent: &Agent, session: &Session, params: &Json) -> Result<u32, Failure> {
    let world = params.get("world");
    if !world.is_null() {
        return world_context(agent, session, world);
    }
    if let Some(name) = params.get("uniqueContextId").as_str() {
        let id = name.split_once('.').and_then(|(engine, id)| {
            let is_own = engine.parse() == Ok(agent.engine);
            id.parse().ok().filter(|_| is_own)
        });
        return id.map_or_else(|| fail("uniqueContextId not found"), Ok);
    }
    let given = params.get("contextId").as_i64();
    let given = given.or_else(|| params.get("executionContextId").as_i64());
    if let Some(id) = given {
        return Ok(u32::try_from(id).unwrap_or(0));
    }
    match agent.context_of(session.place, None) {
        Some(id) => Ok(id),
        None => fail("Cannot find default execution context"),
    }
}

/// Defines the helpers of a console that are not there yet: `$`, `$$` and `$x`.
const ADD_HELPERS: &[u8] = br#"(() => {
    const helpers = {
        $: (selector, at = document) => at.querySelector(selector),
        $$: (selector, at = document) => Array.from(at.querySelectorAll(selector)),
        $x: (path, at = document) => {
            const found = document.evaluate(path, at, null, 0, null);
            if (found.resultType === 1) return found.numberValue;
            if (found.resultType === 2) return found.stringValue;
            if (found.resultType === 3) return found.booleanValue;
            const nodes = [];
            for (let node; (node = found.iterateNext()); ) nodes.push(node);
            return nodes;
        },
    };
    const added = Object.keys(helpers).filter((name) => !(name in globalThis));
    for (const name of added) {
        Object.defineProperty(globalThis, name, { value: helpers[name], configurable: true });
    }
    Object.defineProperty(globalThis, "__helpers", { value: added, configurable: true });
})()"#;

/// Takes away the helpers `ADD_HELPERS` defined.
const REMOVE_HELPERS: &[u8] = br#"(() => {
    for (const name of globalThis.__helpers ?? []) delete globalThis[name];
    delete globalThis.__helpers;
})()"#;

/// Runs a script.
fn evaluate(
    agent: &Agent,
    session: &Rc<Session>,
    command: &Command,
) -> Result<Option<Json>, Failure> {
    let params = &command.params;
    let source = text(params, "expression")?;
    let id = context_for(agent, session, params)?;
    let (_, realm) = agent.context(id)?;
    let web = agent.web();
    let is_loose = is_set(params, "replMode") && source.contains("await");
    let wrapped = format!("(async () => ({source}\n))()");
    let has_helpers = is_set(params, "includeCommandLineAPI") && source.contains('$');
    if is_set(params, "userGesture") {
        web.activate();
    }
    if has_helpers {
        let _ = web.probe(realm, || web.run_script(ADD_HELPERS, ""));
    }
    let result = web.probe(realm, || {
        if is_loose && web.read_script(wrapped.as_bytes(), "", 1).is_ok() {
            return web.run_script(wrapped.as_bytes(), "");
        }
        web.take_exception();
        web.run_script(source.as_bytes(), "")
    });
    if has_helpers {
        let _ = web.probe(realm, || web.run_script(REMOVE_HELPERS, ""));
    }
    finish(agent, session, command, id, result, is_loose)
}

/// Returns the value an argument of a call stands for.
fn argument(agent: &Agent, maker: &Maker, given: &Json) -> Result<Value, Failure> {
    if !given.get("local").is_null() {
        return maker.local(given.get("local"));
    }
    if given.members().iter().any(|(name, _)| name == "plain") {
        return maker.plain(given.get("plain"));
    }
    if let Some(name) = given.get("objectId").as_str() {
        return match agent.handles.find(name) {
            Some((value, _)) => Ok(value),
            None => fail("Could not find object with given id"),
        };
    }
    if let Some(odd) = given.get("unserializableValue").as_str() {
        return match remote::read_odd(odd) {
            Some(value) => Ok(value),
            None => agent
                .web()
                .run_script(odd.as_bytes(), "")
                .or_else(|_| invalid("Couldn't parse value object in call argument")),
        };
    }
    let has_value = given.members().iter().any(|(name, _)| name == "value");
    Ok(match has_value {
        true => remote::read(agent.web(), given.get("value")),
        false => Value::UNDEFINED,
    })
}

/// Calls a function given as text.
fn call_function(
    agent: &Agent,
    session: &Rc<Session>,
    command: &Command,
) -> Result<Option<Json>, Failure> {
    let params = &command.params;
    let source = text(params, "functionDeclaration")?;
    let (this, id) = match params.get("objectId").as_str() {
        Some(name) => match agent.handles.find(name) {
            Some((value, context)) => (Some(value), context),
            None => return fail("Could not find object with given id"),
        },
        None => (None, context_for(agent, session, params)?),
    };
    let (window, realm) = agent.context(id)?;
    let web = agent.web();
    let maker = Maker {
        agent,
        session,
        place: web.place_number(window),
    };
    let this = match params.get("this") {
        Json::Null => this,
        given => Some(web.in_realm(realm, || argument(agent, &maker, given))?),
    };
    let list = web.in_realm(realm, || {
        let given = params.get("arguments").items();
        let list: Result<Vec<Value>, Failure> = given
            .iter()
            .map(|one| argument(agent, &maker, one))
            .collect();
        list.map(|list| web.new_array(&list))
    })?;
    if is_set(params, "userGesture") {
        web.activate();
    }
    let result = web.probe(realm, || {
        let function = web.run_script(format!("({source}\n)").as_bytes(), "")?;
        let is_callable = function
            .as_object()
            .is_some_and(|function| function.is_callable());
        if !is_callable {
            let message = "Given expression does not evaluate to a function";
            return Err(web.fail(js::vm::ErrorKind::Type, message));
        }
        let list = web.list_of(list)?;
        web.call(function, this.unwrap_or_else(|| realm.this()), &list)
    });
    finish(agent, session, command, id, result, false)
}

/// Waits for a promise the client has.
fn await_promise(
    agent: &Agent,
    session: &Rc<Session>,
    command: &Command,
) -> Result<Option<Json>, Failure> {
    let name = text(&command.params, "promiseObjectId")?;
    let Some((value, id)) = agent.handles.find(name) else {
        return fail("Could not find object with given id");
    };
    let is_promise = value
        .as_object()
        .is_some_and(|object| object.data::<PromiseData>().is_some());
    if !is_promise {
        return fail("Could not find promise with given id");
    }
    finish(agent, session, command, id, Ok(value), true)
}

/// Answers a command with what a program returned or threw, now or once a
/// promise is settled.
fn finish(
    agent: &Agent,
    session: &Rc<Session>,
    command: &Command,
    context: u32,
    result: Result<Value, Value>,
    awaits: bool,
) -> Result<Option<Json>, Failure> {
    let params = &command.params;
    let web = agent.web();
    let group = params.get("objectGroup").as_str().unwrap_or("");
    let by_value = is_set(params, "returnByValue");
    let has_preview = is_set(params, "generatePreview");
    let look = Look {
        by_value,
        has_preview,
        group,
        context,
        session: session.number,
        copied: Some(params.get("serializationOptions")).filter(|given| !given.is_null()),
    };
    let value = match result {
        Err(error) => return Ok(Some(thrown(agent, look, error, false))),
        Ok(value) => value,
    };
    if awaits || is_set(params, "awaitPromise") {
        let (_, realm) = agent.context(context)?;
        let promise = web.probe(realm, || web.promise_of(value));
        let promise = match promise {
            Err(error) => return Ok(Some(thrown(agent, look, error, false))),
            Ok(promise) => promise,
        };
        if let Some(data) = promise.data::<PromiseData>() {
            data.set_handled();
        }
        agent.kept.awaited.borrow_mut().push(Awaited {
            promise,
            context,
            session: Rc::clone(session),
            id: command.id,
            by_value,
            has_preview,
            group: group.to_owned(),
            copied: params.get("serializationOptions").clone(),
        });
        return Ok(None);
    }
    shown(agent, look, value).map(Some)
}

/// Shows a value, with a copy of it for WebDriver if one is wanted.
fn show(agent: &Agent, value: Value, look: Look) -> Answer {
    let web = agent.web();
    let Some(options) = look.copied else {
        return remote::show(web, &agent.handles, value, look);
    };
    let kind = options.get("serialization").as_str().unwrap_or("");
    if kind == "plain" {
        let copy = deep::plain(agent, value, &mut Vec::new())?;
        return Ok(object! { "value": copy });
    }
    if kind == "json" {
        return remote::show(web, &agent.handles, value, look);
    }
    let is_released = is_set(options, "isReleased");
    let mut shown = match is_released {
        true => nothing(),
        false => remote::show(web, &agent.handles, value, look)?,
    };
    if kind == "deep" {
        shown.set("deepSerializedValue", deep::copy(agent, value, options)?);
    }
    Ok(shown)
}

/// Returns how values of the console are copied for WebDriver.
fn copies() -> Json {
    object! {
        "serialization": "deep",
        "isReleased": true,
        "additionalParameters": object! { "maxNodeDepth": 0 },
    }
}

/// Describes what a program returned.
fn shown(agent: &Agent, look: Look, value: Value) -> Answer {
    let (_, realm) = agent.context(look.context)?;
    let web = agent.web();
    let result = web.nested(|| web.in_realm(realm, || show(agent, value, look)))?;
    let mut answer = object! { "result": result };
    if look.copied.is_some() {
        answer.set("uniqueContextId", unique_id(agent, look.context));
    }
    Ok(answer)
}

/// Answers a command whose promise is settled.
pub fn settled(agent: &Agent, awaited: &Awaited) {
    let look = Look {
        by_value: awaited.by_value,
        has_preview: awaited.has_preview,
        group: &awaited.group,
        context: awaited.context,
        session: awaited.session.number,
        copied: Some(&awaited.copied).filter(|given| !given.is_null()),
    };
    let data = awaited.promise.data::<PromiseData>();
    let answer = match data.map(|data| (data.state(), data.result())) {
        Some((PromiseState::Rejected, error)) => Ok(thrown(agent, look, error, true)),
        Some((_, value)) => shown(agent, look, value),
        None => fail("Promise was collected"),
    };
    agent.answer(&awaited.session, awaited.id, answer);
}

/// Describes where functions were called.
pub fn stack(spots: &[Spot]) -> Json {
    let frames = spots.iter().map(|spot| {
        object! {
            "functionName": spot.function.clone(),
            "scriptId": spot.script.to_string(),
            "url": if spot.name.starts_with("data:") { "" } else { &*spot.name },
            "lineNumber": spot.line.saturating_sub(1),
            "columnNumber": spot.column.saturating_sub(1),
        }
    });
    object! { "callFrames": Json::Array(frames.collect()) }
}

/// Describes an error a program threw.
fn details(agent: &Agent, look: Look, error: Value, in_promise: bool) -> Json {
    let web = agent.web();
    let spots = error.as_object().map(Vm::error_spots).unwrap_or_default();
    let shown = web.nested(|| {
        let look = Look {
            by_value: false,
            copied: look
                .copied
                .filter(|options| options.get("serialization").as_str() == Some("deep")),
            ..look
        };
        show(agent, error, look)
    });
    let first = spots.first().cloned().unwrap_or_default();
    let mut details = object! {
        "exceptionId": agent.next(),
        "text": if in_promise { "Uncaught (in promise)" } else { "Uncaught" },
        "lineNumber": first.line.saturating_sub(1),
        "columnNumber": first.column.saturating_sub(1),
    };
    if !spots.is_empty() {
        details.set("scriptId", first.script.to_string());
        details.set("url", first.name.clone());
        details.set("stackTrace", stack(&spots));
    }
    if look.copied.is_some() {
        let is_exception = error.as_object().is_some_and(web::error::is_exception);
        let message = web.nested(|| match is_exception {
            true => web::error::describe(web, error).0,
            false => web.show(error),
        });
        details.set("message", message);
    }
    if let Ok(shown) = shown {
        details.set("exception", shown);
    }
    details
}

/// Describes what a command threw.
fn thrown(agent: &Agent, look: Look, error: Value, in_promise: bool) -> Json {
    let details = details(agent, look, error, in_promise);
    let result = details.get("exception").clone();
    let mut answer = object! { "result": result, "exceptionDetails": details };
    if look.copied.is_some() {
        answer.set("uniqueContextId", unique_id(agent, look.context));
    }
    answer
}

/// Lists the members of an object.
fn get_properties(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let name = text(params, "objectId")?;
    let Some((value, context)) = agent.handles.find(name) else {
        return fail("Could not find object with given id");
    };
    let Some(object) = value.as_object() else {
        return fail("Value with given id is not an object");
    };
    let (_, realm) = agent.context(context)?;
    let group = agent.handles.group(name).unwrap_or_default();
    let look = Look {
        by_value: false,
        has_preview: is_set(params, "generatePreview"),
        group: &group,
        context,
        session: session.number,
        copied: None,
    };
    let only_own = is_set(params, "ownProperties");
    let only_accessors = is_set(params, "accessorPropertiesOnly");
    let web = agent.web();
    let show = |value: Value| remote::show(web, &agent.handles, value, look);
    let result = web.probe(realm, || {
        let mut found: Vec<Json> = Vec::new();
        let mut seen: Vec<Key> = Vec::new();
        let mut at = Some(object);
        while let Some(holder) = at {
            for key in web.own_keys(holder)?.iter() {
                if seen.contains(key) {
                    continue;
                }
                seen.push(*key);
                let Some(own) = web.own_property(holder, *key)? else {
                    continue;
                };
                let value = own.data_value();
                if only_accessors && value.is_some() {
                    continue;
                }
                let mut shown = object! {
                    "name": key.display(),
                    "configurable": own.attributes.is_configurable(),
                    "enumerable": own.attributes.is_enumerable(),
                    "isOwn": holder == object,
                };
                if let Some(symbol) = key.as_symbol()
                    && let Ok(symbol) = show(symbol.into())
                {
                    shown.set("symbol", symbol);
                }
                match value {
                    Some(value) => {
                        shown.set("writable", own.attributes.is_writable());
                        if let Ok(value) = show(value) {
                            shown.set("value", value);
                        }
                    }
                    None => {
                        let parts = Vm::accessor_parts(own.value);
                        let (getter, setter) =
                            parts.unwrap_or((Value::UNDEFINED, Value::UNDEFINED));
                        for (name, part) in [("get", getter), ("set", setter)] {
                            if let Ok(part) = show(part) {
                                shown.set(name, part);
                            }
                        }
                    }
                }
                found.push(shown);
            }
            at = if only_own {
                None
            } else {
                web.proto_of(holder)?
            };
        }
        Ok(found)
    });
    let found = match result {
        Err(error) => {
            return Ok(object! {
                "result": Json::Array(Vec::new()),
                "exceptionDetails": details(agent, look, error, false),
            });
        }
        Ok(found) => found,
    };
    let mut internal = Vec::new();
    let mut add = |name: &str, value: Value| {
        if let Ok(value) = show(value) {
            internal.push(object! { "name": name, "value": value });
        }
    };
    if !only_accessors {
        let proto = object.proto().map_or(Value::NULL, Value::from);
        add("[[Prototype]]", proto);
        if let Some(data) = object.data::<PromiseData>() {
            let state = match data.state() {
                PromiseState::Pending => "pending",
                PromiseState::Fulfilled => "fulfilled",
                PromiseState::Rejected => "rejected",
            };
            add("[[PromiseState]]", web.text(state));
            add("[[PromiseResult]]", data.result());
        }
        if let Some((target, handler)) = Vm::proxy_parts(object) {
            add("[[Target]]", target);
            add("[[Handler]]", handler);
        }
        if let Some((is_map, entries)) = web.collection_entries(object) {
            let list = web.in_realm(realm, || {
                let list = web.new_array(&[]);
                for (key, value) in entries.iter() {
                    let entry = match is_map {
                        true => web.object_with(&[("key", *key), ("value", *value)]),
                        false => web.object_with(&[("value", *key)]),
                    };
                    web.push(list, entry.into());
                }
                list
            });
            add("[[Entries]]", list.into());
        }
    }
    Ok(object! {
        "result": Json::Array(found),
        "internalProperties": Json::Array(internal),
    })
}

/// Finds all objects with a prototype.
fn query_objects(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let name = text(params, "prototypeObjectId")?;
    let Some((value, context)) = agent.handles.find(name) else {
        return fail("Could not find object with given id");
    };
    let Some(proto) = value.as_object() else {
        return fail("Prototype should be instance of Object");
    };
    let (_, realm) = agent.context(context)?;
    let web = agent.web();
    let list = web.in_realm(realm, || web.new_array(&web.objects_with(proto)));
    let look = Look {
        group: params.get("objectGroup").as_str().unwrap_or(""),
        context,
        session: session.number,
        ..Look::default()
    };
    let shown = remote::show(web, &agent.handles, list.into(), look)?;
    Ok(object! { "objects": shown })
}

/// Lists the names scripts declare for each other.
fn lexical_names(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let id = context_for(agent, session, params)?;
    let (_, realm) = agent.context(id)?;
    let names = realm.lexicals.borrow();
    let names = names.keys().map(|key| Json::from(key.display()));
    Ok(object! { "names": Json::Array(names.collect()) })
}

/// Checks whether a script can be read.
fn compile(agent: &Agent, session: &Session, params: &Json) -> Answer {
    let source = text(params, "expression")?;
    let id = context_for(agent, session, params)?;
    let (_, realm) = agent.context(id)?;
    let web = agent.web();
    let result = web.probe(realm, || {
        web.read_script(source.as_bytes(), "", 1).map(|_| ())
    });
    let look = Look {
        context: id,
        session: session.number,
        ..Look::default()
    };
    Ok(match result {
        Ok(()) => nothing(),
        Err(error) => object! { "exceptionDetails": details(agent, look, error, false) },
    })
}

impl Agent {
    /// Describes what a program wrote to the console.
    fn show_logged(&self, session: &Session, logged: &Logged) -> Json {
        let copies = copies();
        let look = Look {
            has_preview: true,
            group: "console",
            context: logged.context,
            session: session.number,
            copied: session.copies.get().then_some(&copies),
            ..Look::default()
        };
        let args = logged.args.iter();
        let shown = args.map(|arg| {
            let shown = show(self, *arg, look);
            shown.unwrap_or_else(|_| object! { "type": "undefined" })
        });
        object! {
            "type": logged.level.clone(),
            "args": Json::Array(shown.collect()),
            "executionContextId": logged.context,
            "timestamp": logged.time,
            "stackTrace": stack(&logged.spots),
        }
    }

    /// Tells clients that a program wrote to the console.
    pub fn tell_logged(&self, level: &str, args: &[Value]) {
        let Some(context) = self.running_context() else {
            return;
        };
        let place = self.web().place_number(self.web().realm().global);
        let logged = Logged {
            context,
            place,
            level: level.to_owned(),
            args: args.to_vec(),
            time: message::wall_time() * 1000.0,
            spots: self.web().spots(),
        };
        let mut logged = logged;
        if self.web().scope().window.is_none() {
            for spot in &mut logged.spots {
                if spot.name.starts_with("data:") {
                    spot.name.clear();
                }
            }
        };
        for session in self.listeners(place, Topic::Runtime) {
            let shown = self.show_logged(&session, &logged);
            session.send("Runtime.consoleAPICalled", shown);
        }
        if level == "timeStamp" {
            let label = args.first().and_then(|label| label.as_string());
            let label = label.map(|label| label.to_string()).unwrap_or_default();
            for session in self.listeners(place, Topic::Performance) {
                let params = object! {
                    "title": label.clone(),
                    "metrics": crate::measure::metrics(self),
                };
                session.send("Performance.metrics", params);
            }
        }
        let mut logs = self.kept.logs.borrow_mut();
        logs.push_back(logged);
        if logs.len() > MOST_LOGGED {
            logs.pop_front();
        }
    }

    /// Tells clients that nobody handled an error.
    pub fn tell_thrown(&self, error: Value, failure: &Thrown, promise: Option<Obj>) {
        let Some(context) = self.running_context() else {
            return;
        };
        let place = self.web().place_number(self.web().realm().global);
        let copies = copies();
        for session in self.listeners(place, Topic::Runtime) {
            let look = Look {
                has_preview: true,
                group: "console",
                context,
                session: session.number,
                copied: session.copies.get().then_some(&copies),
                ..Look::default()
            };
            let mut details = details(self, look, error, promise.is_some());
            details.set("executionContextId", context);
            if details.get("url").as_str().is_none_or(str::is_empty) {
                let (line, column) = failure.place;
                details.set("url", failure.name.clone());
                details.set("lineNumber", line.saturating_sub(1));
                details.set("columnNumber", column.saturating_sub(1));
            }
            let params = object! {
                "timestamp": message::wall_time() * 1000.0,
                "exceptionDetails": details,
            };
            session.send("Runtime.exceptionThrown", params);
        }
    }

    /// Tells clients that a program called one of their functions.
    pub fn tell_called(&self, global: Obj, name: &str, payload: &str) {
        let found = {
            let contexts = self.kept.contexts.borrow();
            let context = contexts
                .iter()
                .find(|context| context.realm.global == global);
            context.map(|context| (context.id, context.place))
        };
        let Some((id, place)) = found else { return };
        for session in self.listeners(place, Topic::Runtime) {
            let is_known = {
                let bindings = session.bindings.borrow();
                bindings.iter().any(|(known, _)| known == name)
            };
            if is_known {
                let params = object! {
                    "name": name, "payload": payload, "executionContextId": id,
                };
                session.send("Runtime.bindingCalled", params);
            }
        }
    }
}
