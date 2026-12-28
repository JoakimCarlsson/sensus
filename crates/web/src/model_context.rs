//! WebMCP: the tools a document offers to agents, kept where all worlds of
//! the document see them.

use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, NodeRef, Tree as _, name};
use gc::{Marker, Trace};
use js::object::Obj;
use js::shape::Attributes;
use js::value::{Result, Value};
use js::vm::{ErrorKind, Vm};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the browser was started with the feature `WebMCP`; without it
/// pages see nothing of it.
pub static ENABLED: AtomicBool = AtomicBool::new(false);

/// Reports whether pages see the interfaces of WebMCP.
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// A tool a program registered.
struct Tool {
    /// What it is called by.
    name: String,
    /// What the program passed when it registered the tool.
    given: Obj,
    /// The function that does the work.
    execute: Value,
    /// The signal that takes the tool away when aborted, or `undefined`.
    signal: Value,
}

/// The data of a `ModelContext`.
struct ContextData {
    /// The document whose tools these are.
    document: NodeRef,
    /// The registered tools, in the order they came.
    tools: RefCell<Vec<Tool>>,
}

unsafe impl Trace for ContextData {
    fn trace(&self, marker: &mut Marker) {
        self.document.trace(marker);
        for tool in &*self.tools.borrow() {
            tool.given.trace(marker);
            tool.execute.trace(marker);
            tool.signal.trace(marker);
        }
    }
}

/// Returns the data of a `ModelContext`.
fn context(this: &Obj) -> &ContextData {
    data::<ContextData>(this).expect("the interface was checked")
}

/// Forgets the tools whose signal was aborted.
fn drop_aborted(web: &Web, own: &ContextData) {
    let signals: Vec<Value> = own.tools.borrow().iter().map(|tool| tool.signal).collect();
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
        given,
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
    let mut properties: Vec<(String, Value)> = Vec::new();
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
        properties.push((name, property.into()));
    }
    let listed = web.object_with(&[]);
    for (name, property) in properties {
        web.put(listed, web.key_from(&name), property, Attributes::ALL);
    }
    let fields = [("type", web.text("object")), ("properties", listed.into())];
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
    let mut found = Vec::with_capacity(registered.len());
    for (name, given) in registered {
        let mut fields = vec![("name", web.text(&name))];
        for field in ["description", "inputSchema", "annotations"] {
            let value = web.get(given, web.key(field))?;
            if value != Value::UNDEFINED {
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

/// Returns a promise that was rejected because a tool threw.
fn tool_failed(web: &Web) -> Value {
    crate::error::new_exception(web, "UnknownError", "Tool execution failed").into()
}

/// Settles the promise it captured with what the tool gave.
fn done(vm: &Vm, args: &js::vm::Args) -> Result {
    let web = Web::of(vm);
    if let Some(promise) = args.capture(0).as_object() {
        web.resolve_promise(promise, args.get(0));
    }
    Ok(Value::UNDEFINED)
}

/// Rejects the promise it captured, without telling what the tool threw.
fn failed(vm: &Vm, args: &js::vm::Args) -> Result {
    let web = Web::of(vm);
    if let Some(promise) = args.capture(0).as_object() {
        web.reject_promise(promise, tool_failed(web));
    }
    Ok(Value::UNDEFINED)
}

/// `executeTool(tool, input)`: runs the tool of the name the description
/// carries, in the world that registered it. A tool a form declares waits for
/// the reader to submit the form, so its promise is never settled.
fn execute_tool(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    drop_aborted(web, own);
    let name = web.string_field(args[0], "name").unwrap_or_default();
    let execute = own
        .tools
        .borrow()
        .iter()
        .find(|tool| tool.name == name)
        .map(|tool| tool.execute);
    let promise = web.new_promise();
    let Some(execute) = execute else {
        if !declared(own.document)
            .iter()
            .any(|(known, _)| *known == name)
        {
            web.reject_promise(promise, tool_failed(web));
        }
        return Ok(promise.into());
    };
    let realm = execute
        .as_object()
        .and_then(|function| web.realm_of(function).ok())
        .unwrap_or_else(|| web.realm());
    let outcome = web.in_realm(realm, || {
        let result = web.call(execute, Value::UNDEFINED, &[args[1]]);
        result.map_err(|_| web.take_exception())
    });
    match outcome {
        Ok(value) => {
            let given = web.new_promise();
            web.resolve_promise(given, value);
            let captures = vec![Value::from(promise)];
            let done = web.new_native(web.key(""), 1, done, captures.clone());
            let failed = web.new_native(web.key(""), 1, failed, captures);
            web.then(given, done.into(), failed.into());
        }
        Err(_) => web.reject_promise(promise, tool_failed(web)),
    }
    Ok(promise.into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Document",
        &[call("modelContext", |web, this, _| {
            web.kept(this, "modelContext", || {
                let made = ContextData {
                    document: web.node(this),
                    tools: RefCell::default(),
                };
                Ok(web.new_platform(Interface::named("ModelContext"), made))
            })
        })],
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
