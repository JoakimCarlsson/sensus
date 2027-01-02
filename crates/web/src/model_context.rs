//! WebMCP: the tools a document offers to agents, kept where all worlds of
//! the document see them.

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, NodeRef, Tree as _, name};
use gc::{List, Marker, Trace};
use js::Spot;
use js::object::Obj;
use js::shape::Attributes;
use js::value::{Result, Value};
use js::vm::{ErrorKind, Vm};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Whether the browser was started with the feature `WebMCP`; without it
/// pages see nothing of it.
pub static ENABLED: AtomicBool = AtomicBool::new(false);

/// Reports whether pages see the interfaces of WebMCP.
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// How many runs of tools a document remembers.
const MOST_CALLS: usize = 100;

/// A tool a program registered.
struct Tool {
    /// Its number among all tools ever registered, which a tool of the same
    /// name that comes later does not share.
    id: u32,
    /// What it is called by.
    name: String,
    /// What the program passed when it registered the tool.
    given: Obj,
    /// The function that does the work.
    execute: Value,
    /// The signal that takes the tool away when aborted, or `undefined`.
    signal: Value,
    /// Where it was registered.
    spots: Vec<Spot>,
}

/// The data of a `ModelContext`.
struct ContextData {
    /// The document whose tools these are.
    document: NodeRef,
    /// The registered tools, in the order they came.
    tools: RefCell<Vec<Tool>>,
    /// The runs of tools that clients of the browser may still ask about.
    calls: RefCell<Vec<Invocation>>,
}

unsafe impl Trace for ContextData {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
        for tool in &*self.tools.borrow() {
            tool.given.trace(marker);
            tool.execute.trace(marker);
            tool.signal.trace(marker);
        }
        for call in &*self.calls.borrow() {
            call.promise.trace(marker);
            if let Some(ended) = &call.ended {
                ended.exception.trace(marker);
            }
        }
    }
}

/// Returns the data of a `ModelContext`.
fn context(this: &Obj) -> &ContextData {
    data::<ContextData>(this).expect("the interface was checked")
}

/// Forgets the tools whose signal was aborted.
fn drop_aborted(web: &Web, own: &ContextData) {
    let signals = own.tools.borrow().iter().map(|tool| tool.signal).collect();
    let signals: List<'_, Value> = web.hold(signals);
    let is_aborted = |signal: &Value| {
        signal.as_object().is_some_and(|signal| {
            web.get(signal, web.key("aborted"))
                .is_ok_and(|value| value == Value::TRUE)
        })
    };
    let mut gone = signals
        .iter()
        .map(is_aborted)
        .collect::<Vec<_>>()
        .into_iter();
    own.tools
        .borrow_mut()
        .retain(|_| !gone.next().unwrap_or(false));
}

/// `registerTool(tool, options)`: keeps a tool.
///
/// # Errors
///
/// Fails when the tool has no name or no `execute` function, or when another
/// one of the same name is registered.
fn register_tool(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    drop_aborted(web, own);
    let given = web.to_object(args[0])?;
    let name = web.string_field(args[0], "name").unwrap_or_default();
    let execute = web.get(given, web.key("execute"))?;
    let is_callable = execute
        .as_object()
        .is_some_and(|object| object.is_callable());
    if name.is_empty() || !is_callable {
        let message = "Failed to execute 'registerTool' on 'ModelContext': a tool needs a name \
                       and an execute function.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    if own.tools.borrow().iter().any(|tool| tool.name == name) {
        let message = format!("Duplicate tool name: {name}");
        return Err(web.fail_dom("InvalidStateError", &message));
    }
    let signal = match args[1].as_object() {
        Some(options) => web.get(options, web.key("signal"))?,
        None => Value::UNDEFINED,
    };
    own.tools.borrow_mut().push(Tool {
        name,
        id: next_number(),
        given,
        spots: web.spots(),
        execute,
        signal,
    });
    Ok(Value::UNDEFINED)
}

/// `unregisterTool(name)`: forgets a tool.
fn unregister_tool(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    context(&this)
        .tools
        .borrow_mut()
        .retain(|tool| tool.name != name);
    Ok(Value::UNDEFINED)
}

/// Returns the forms of a document that declare a tool, with the name each
/// declares.
fn declared(document: NodeRef) -> Vec<(String, NodeRef)> {
    let toolname = Atom::new("toolname");
    document
        .descendants()
        .filter(|node| node.is_html(name::form))
        .filter_map(|node| Some((crate::form::attribute(node, toolname)?, node)))
        .collect()
}

/// Returns the schema of what the controls of a form take.
fn form_schema(web: &Web, form: NodeRef) -> Value {
    let listed = web.object_with(&[]);
    for node in form.descendants() {
        let is_control = [name::input, name::select, name::textarea]
            .iter()
            .any(|local| node.is_html(*local));
        let Some(name) = crate::form::attribute(node, name::name).filter(|_| is_control) else {
            continue;
        };
        let kind = crate::form::attribute(node, Atom::new("type")).unwrap_or_default();
        let kind = match kind.to_ascii_lowercase().as_str() {
            "number" | "range" => "number",
            "checkbox" => "boolean",
            _ => "string",
        };
        let property = web.object_with(&[("type", web.text(kind))]);
        web.put(
            listed,
            web.key_from(&name),
            property.into(),
            Attributes::ALL,
        );
    }
    let required = form
        .descendants()
        .filter(|node| crate::form::attribute(*node, Atom::new("required")).is_some())
        .filter_map(|node| crate::form::attribute(node, name::name))
        .map(|name| web.text(&name));
    let fields = [
        ("type", web.text("object")),
        ("properties", listed.into()),
        ("required", web.array_of(required).into()),
    ];
    web.object_with(&fields).into()
}

/// `getTools()`: describes the registered tools and those forms declare.
fn get_tools(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    drop_aborted(web, own);
    let registered: Vec<(String, Obj)> = own
        .tools
        .borrow()
        .iter()
        .map(|tool| (tool.name.clone(), tool.given))
        .collect();
    let _given = web.hold(registered.iter().map(|one| one.1).collect());
    let mut found = web.hold(Vec::with_capacity(registered.len()));
    for (name, given) in registered {
        let mut kept = web.hold(vec![web.text(&name)]);
        let mut fields = vec![("name", kept[0])];
        for field in ["description", "inputSchema", "annotations"] {
            let value = web.get(given, web.key(field))?;
            if value != Value::UNDEFINED {
                kept.push(value);
                fields.push((field, value));
            }
        }
        found.push(web.object_with(&fields).into());
    }
    for (name, form) in declared(own.document) {
        let description =
            crate::form::attribute(form, Atom::new("tooldescription")).unwrap_or_default();
        let fields = [
            ("name", web.text(&name)),
            ("description", web.text(&description)),
            ("inputSchema", form_schema(web, form)),
        ];
        found.push(web.object_with(&fields).into());
    }
    Ok(web.resolved(web.new_array(&found).into()).into())
}

/// A tool as a browser's tools are told about it.
pub struct Listed {
    /// What tells it apart from all others the document had.
    pub id: String,
    /// The schema of what it gives, as JSON, if it has one.
    pub output: Option<String>,
    /// What it is called by.
    pub name: String,
    /// What it does.
    pub description: String,
    /// The schema of what it takes, as JSON, if it has one.
    pub schema: Option<String>,
    /// Whether it only reads, gives content that is not to be trusted and
    /// submits its form by itself, if the program or form says any of that.
    pub hints: Option<(bool, bool, bool)>,
    /// The form that declares it, if one does.
    pub form: Option<NodeRef>,
    /// Where it was registered, unless a form declares it.
    pub spots: Vec<Spot>,
}

/// Returns the data of the `ModelContext` of a document, made if need be.
///
/// # Errors
///
/// Fails when the interface cannot be made.
fn kept_context(web: &Web, document: Obj) -> Result {
    web.kept(document, "modelContext", || {
        let made = ContextData {
            document: web.node(document),
            tools: RefCell::default(),
            calls: RefCell::default(),
        };
        Ok(web.new_platform(Interface::named("ModelContext"), made))
    })
}

/// Returns the forms of a document that name a tool but do not say what it
/// does, which is no tool then.
pub fn undescribed(document: NodeRef) -> Vec<NodeRef> {
    let forms = declared(document).into_iter().map(|(_, form)| form);
    let is_described =
        |form: &NodeRef| crate::form::attribute(*form, Atom::new("tooldescription")).is_some();
    forms.filter(|form| !is_described(form)).collect()
}

/// Returns the tools a document offers, those programs registered first.
pub fn listed(web: &Web, document: NodeRef) -> Vec<Listed> {
    let Some(wrapper) = web.wrap(document).as_object() else {
        return Vec::new();
    };
    let Some(own) = kept_context(web, wrapper)
        .ok()
        .and_then(|own| own.as_object())
    else {
        return Vec::new();
    };
    let own = context(&own);
    drop_aborted(web, own);
    let registered: Vec<(u32, String, Obj, Vec<Spot>)> = own
        .tools
        .borrow()
        .iter()
        .map(|tool| (tool.id, tool.name.clone(), tool.given, tool.spots.clone()))
        .collect();
    let _given = web.hold(registered.iter().map(|one| one.2).collect());
    let json = |value: Value| {
        let text = web.stringify(value, Value::UNDEFINED, Value::UNDEFINED);
        text.ok()
            .filter(|text| !text.is_nullish())
            .map(|text| web.string(text))
    };
    let field =
        |object: Obj, name: &str| web.get(object, web.key(name)).unwrap_or(Value::UNDEFINED);
    let mut found: Vec<Listed> = registered
        .into_iter()
        .map(|(id, name, given, spots)| {
            let description = field(given, "description");
            let hints = field(given, "annotations").as_object().map(|hints| {
                let is_set = |name: &str| field(hints, name) == Value::TRUE;
                (
                    is_set("readOnlyHint"),
                    is_set("untrustedContentHint"),
                    false,
                )
            });
            Listed {
                id: id.to_string(),
                output: json(field(given, "outputSchema")),
                name,
                description: web.string(description),
                schema: json(field(given, "inputSchema")),
                hints,
                form: None,
                spots,
            }
        })
        .collect();
    for (name, form) in declared(own.document) {
        let attribute = |name: &str| crate::form::attribute(form, Atom::new(name));
        let Some(description) = attribute("tooldescription") else {
            continue;
        };
        let is_automatic = attribute("toolautosubmit").is_some();
        found.push(Listed {
            id: name.clone(),
            output: None,
            name,
            description,
            schema: json(form_schema(web, form)),
            hints: is_automatic.then_some((false, false, true)),
            form: Some(form),
            spots: Vec::new(),
        });
    }
    found
}

/// Returns a number no tool and no run of a tool had before.
fn next_number() -> u32 {
    static LAST: AtomicU32 = AtomicU32::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

/// One run of a tool.
struct Invocation {
    /// Its number.
    number: u32,
    /// The identifier of the tool.
    tool: String,
    /// What the tool was given, as JSON.
    input: String,
    /// What the program that asked for the run waits on.
    promise: Obj,
    /// How it ended, once it did.
    ended: Option<Ended>,
    /// Whether clients were told that it began.
    is_begun: bool,
    /// Whether clients were told how it ended.
    is_told: bool,
}

/// How a run of a tool ended.
#[derive(Clone)]
pub struct Ended {
    /// `Completed`, `Canceled` or `Error`.
    pub status: &'static str,
    /// What the tool gave, as JSON.
    pub output: Option<String>,
    /// What was wrong, unless the run succeeded.
    pub error: Option<String>,
    /// What the tool threw, or `undefined`.
    pub exception: Value,
}

impl Ended {
    /// Returns the end of a run that gave nothing.
    fn without_output(status: &'static str, error: String, exception: Value) -> Ended {
        Ended {
            status,
            output: None,
            error: Some(error),
            exception,
        }
    }
}

/// What happened to a run of a tool.
pub enum Progress {
    /// It began.
    Invoked {
        /// The number of the run.
        number: u32,
        /// The identifier of the tool.
        tool: String,
        /// What the tool was given, as JSON.
        input: String,
    },
    /// It ended.
    Responded {
        /// The number of the run.
        number: u32,
        /// How it ended.
        ended: Ended,
    },
}

/// Returns a promise that was rejected because a tool threw.
fn tool_failed(web: &Web) -> Value {
    crate::error::new_exception(web, "UnknownError", "Tool execution failed").into()
}

/// Returns a value as JSON, if it has such a form.
fn to_json(web: &Web, value: Value) -> Option<String> {
    let text = web.stringify(value, Value::UNDEFINED, Value::UNDEFINED);
    let text = text.ok().filter(|text| !text.is_nullish());
    text.map(|text| web.string(text))
}

/// Ends a run that is still under way and settles what waits for it.
fn end(web: &Web, own: &ContextData, number: u32, ended: Ended, value: Value) -> bool {
    let promise = {
        let mut calls = own.calls.borrow_mut();
        let call = calls
            .iter_mut()
            .find(|call| call.number == number && call.ended.is_none());
        let Some(call) = call else {
            return false;
        };
        call.ended = Some(ended.clone());
        call.promise
    };
    match ended.status {
        "Completed" => web.resolve_promise(promise, value),
        "Canceled" => {
            let reason = crate::error::new_exception(web, "AbortError", "Tool was canceled");
            web.reject_promise(promise, reason.into());
        }
        _ => web.reject_promise(promise, tool_failed(web)),
    }
    true
}

/// Ends the run whose context and number a native function captured.
fn settle(vm: &Vm, args: &js::vm::Args, is_done: bool) -> Result {
    let web = Web::of(vm);
    let number = args.capture(1).as_number().unwrap_or(0.0) as u32;
    if let Some(holder) = args.capture(0).as_object() {
        let value = args.get(0);
        let ended = match is_done {
            true => Ended {
                status: "Completed",
                output: to_json(web, value),
                error: None,
                exception: Value::UNDEFINED,
            },
            false => Ended::without_output("Error", String::new(), value),
        };
        end(web, context(&holder), number, ended, value);
    }
    Ok(Value::UNDEFINED)
}

/// Ends a run with what the tool gave.
fn done(vm: &Vm, args: &js::vm::Args) -> Result {
    settle(vm, args, true)
}

/// Ends a run with what the tool threw, which the program that asked for the
/// run is not told.
fn failed(vm: &Vm, args: &js::vm::Args) -> Result {
    settle(vm, args, false)
}

/// Runs the tool of an identifier with an input in the world that registered
/// it. A tool a form declares waits for the reader to submit the form, so its
/// run does not end unless the input does not fit. Returns the number of the
/// run and the promise of its outcome, or `None` if there is no such tool.
fn start(web: &Web, holder: Obj, id: &str, input: Value) -> Option<(u32, Obj)> {
    let own = context(&holder);
    drop_aborted(web, own);
    let execute = own
        .tools
        .borrow()
        .iter()
        .find(|tool| tool.id.to_string() == id)
        .map(|tool| tool.execute);
    let form = declared(own.document)
        .into_iter()
        .find(|(name, _)| name == id);
    if execute.is_none() && form.is_none() {
        return None;
    }
    let number = next_number();
    let promise = web.new_promise();
    {
        let shown = to_json(web, input).unwrap_or_else(|| "{}".to_owned());
        let mut calls = own.calls.borrow_mut();
        if calls.len() >= MOST_CALLS {
            calls.remove(0);
        }
        calls.push(Invocation {
            number,
            tool: id.to_owned(),
            input: shown,
            promise,
            ended: None,
            is_begun: false,
            is_told: false,
        });
    }
    let Some(execute) = execute else {
        let (_, form) = form?;
        let fields: Vec<String> = form
            .descendants()
            .filter_map(|node| crate::form::attribute(node, name::name))
            .collect();
        let keys = input.as_object().and_then(|input| web.own_keys(input).ok());
        let unknown = keys
            .iter()
            .flat_map(|keys| keys.iter())
            .map(|key| key.display())
            .find(|key| !fields.contains(key));
        if let Some(unknown) = unknown {
            let message = format!(
                "Input contains a parameter \"{unknown}\" but there is no such parameter for the tool"
            );
            let ended = Ended::without_output("Error", message, Value::UNDEFINED);
            end(web, own, number, ended, Value::UNDEFINED);
        }
        return Some((number, promise));
    };
    let realm = execute
        .as_object()
        .and_then(|function| web.realm_of(function).ok())
        .unwrap_or_else(|| web.realm());
    let outcome = web.in_realm(realm, || {
        let result = web.call(execute, Value::UNDEFINED, &[input]);
        result.map_err(|_| web.take_exception())
    });
    match outcome {
        Ok(value) => {
            let given = web.new_promise();
            web.resolve_promise(given, value);
            let captures = vec![Value::from(holder), Value::from(f64::from(number))];
            let done = web.new_native(web.key(""), 1, done, captures.clone());
            let failed = web.new_native(web.key(""), 1, failed, captures);
            web.then(given, done.into(), failed.into());
        }
        Err(thrown) => {
            let ended = Ended::without_output("Error", String::new(), thrown);
            end(web, own, number, ended, Value::UNDEFINED);
        }
    }
    Some((number, promise))
}

/// `executeTool(tool, input)`: runs the tool of the name the description
/// carries.
fn execute_tool(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    drop_aborted(web, own);
    let name = web.string_field(args[0], "name").unwrap_or_default();
    let id = own
        .tools
        .borrow()
        .iter()
        .find(|tool| tool.name == name)
        .map_or_else(|| name.clone(), |tool| tool.id.to_string());
    if let Some((_, promise)) = start(web, this, &id, args[1]) {
        return Ok(promise.into());
    }
    let promise = web.new_promise();
    web.reject_promise(promise, tool_failed(web));
    Ok(promise.into())
}

/// Returns the `ModelContext` of a document, made if need be.
fn context_of(web: &Web, document: NodeRef) -> Option<Obj> {
    let wrapper = web.wrap(document).as_object()?;
    kept_context(web, wrapper).ok()?.as_object()
}

/// Runs a tool of a document for a client of the browser. Returns the number of
/// the run, or `None` if there is no such tool.
pub fn invoke(web: &Web, document: NodeRef, id: &str, input: Value) -> Option<u32> {
    let holder = context_of(web, document)?;
    start(web, holder, id, input).map(|(number, _)| number)
}

/// Cancels a run of a tool of a document. Reports whether it was under way.
pub fn cancel(web: &Web, document: NodeRef, number: u32) -> bool {
    let Some(holder) = context_of(web, document) else {
        return false;
    };
    let ended = Ended::without_output("Canceled", String::new(), Value::UNDEFINED);
    end(web, context(&holder), number, ended, Value::UNDEFINED)
}

/// Returns what happened to the runs of the tools of a document that was not
/// yet taken. With `take` false nothing is marked as taken. What a tool threw
/// stays alive until the next call.
pub fn progress(web: &Web, document: NodeRef, take: bool) -> Vec<Progress> {
    let Some(holder) = context_of(web, document) else {
        return Vec::new();
    };
    let mut calls = context(&holder).calls.borrow_mut();
    calls.retain(|call| !call.is_told);
    let mut found = Vec::new();
    for call in calls.iter_mut() {
        if !call.is_begun {
            found.push(Progress::Invoked {
                number: call.number,
                tool: call.tool.clone(),
                input: call.input.clone(),
            });
        }
        if let Some(ended) = &call.ended {
            found.push(Progress::Responded {
                number: call.number,
                ended: ended.clone(),
            });
        }
        if take {
            call.is_begun = true;
            call.is_told = call.ended.is_some();
        }
    }
    found
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Document",
        &[call("modelContext", |web, this, _| kept_context(web, this))],
    ),
    (
        "ModelContext",
        &[
            call("registerTool", register_tool),
            call("unregisterTool", unregister_tool),
            call("getTools", get_tools),
            call("executeTool", execute_tool),
        ],
    ),
];
