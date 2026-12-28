//! Values of a page as clients see them.

use crate::message::{Answer, Failure, fail};
use dom::NodeRef;
use gc::Trace;
use js::object::Obj;
use js::string::Str;
use js::symbol::Key;
use js::value::{Kind, Value};
use js::vm::Vm;
use js::{Nature, PromiseData, PromiseState};
use json::{Json, object};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use web::Web;

/// How deep values are copied.
const MOST_DEPTH: usize = 296;
/// How many members a preview shows.
const SHOWN_MEMBERS: usize = 5;
/// How many items of a list a preview shows.
const SHOWN_ITEMS: usize = 100;

/// A value a client holds on to.
pub struct Held {
    /// The value.
    pub value: Value,
    /// The number of the context.
    pub context: u32,
    /// The number of the session.
    pub session: u32,
    /// The group it is released with.
    pub group: String,
}

/// The values clients hold on to.
#[derive(Default)]
pub struct Handles {
    /// The number of the last one.
    last: Cell<u32>,
    /// The values by number.
    all: RefCell<HashMap<u32, Held>>,
}

impl Handles {
    /// Makes an empty collection whose values the engine keeps alive.
    pub fn new(web: &Web) -> Rc<Handles> {
        let handles = Rc::new(Handles::default());
        let inner = handles.clone();
        web.heap.add_root(move |marker| {
            for held in inner.all.borrow().values() {
                held.value.trace(marker);
            }
        });
        handles
    }

    /// Holds on to a value. Returns its name.
    pub fn hold(&self, held: Held) -> String {
        let number = self.last.get() + 1;
        self.last.set(number);
        let name = format!("{}.{number}", held.context);
        self.all.borrow_mut().insert(number, held);
        name
    }

    /// Returns the value with a name and the number of its context.
    pub fn find(&self, name: &str) -> Option<(Value, u32)> {
        let (_, number) = name.split_once('.')?;
        let all = self.all.borrow();
        let held = all.get(&number.parse().ok()?)?;
        Some((held.value, held.context))
    }

    /// Returns the group of the value with a name.
    pub fn group(&self, name: &str) -> Option<String> {
        let (_, number) = name.split_once('.')?;
        let all = self.all.borrow();
        Some(all.get(&number.parse().ok()?)?.group.clone())
    }

    /// Lets go of the value with a name.
    pub fn release(&self, name: &str) {
        let number = name.split_once('.').and_then(|(_, one)| one.parse().ok());
        if let Some(number) = number {
            self.all.borrow_mut().remove(&number);
        }
    }

    /// Lets go of all values that fit.
    pub fn release_all(&self, fits: impl Fn(&Held) -> bool) {
        self.all.borrow_mut().retain(|_, held| !fits(held));
    }
}

/// How a value is shown.
#[derive(Clone, Copy, Default)]
pub struct Look<'l> {
    /// Whether all of it is copied.
    pub by_value: bool,
    /// Whether the first members are shown.
    pub has_preview: bool,
    /// The group it is released with.
    pub group: &'l str,
    /// The context.
    pub context: u32,
    /// The session.
    pub session: u32,
    /// How it is copied for WebDriver, if it is.
    pub copied: Option<&'l Json>,
}

/// Returns a number that JSON cannot hold as text.
pub fn odd_number(number: f64) -> Option<&'static str> {
    if number.is_nan() {
        Some("NaN")
    } else if number == f64::INFINITY {
        Some("Infinity")
    } else if number == f64::NEG_INFINITY {
        Some("-Infinity")
    } else if number == 0.0 && number.is_sign_negative() {
        Some("-0")
    } else {
        None
    }
}

/// Returns text of a page, where halves of pairs become something else.
fn clean(value: Value) -> String {
    value
        .as_string()
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// Returns a short description of a node.
pub fn describe_node(node: NodeRef) -> String {
    use dom::Kind as NodeKind;
    match node.kind() {
        NodeKind::Element => {
            let element = node.as_element().expect("it is an element");
            let mut text = element.local.as_str().to_owned();
            if let Some(id) = element.attribute(dom::name::id).filter(|id| !id.is_empty()) {
                text.push('#');
                text.push_str(&id);
            }
            if let Some(classes) = element.attribute(dom::name::class) {
                for class in classes.split_ascii_whitespace() {
                    text.push('.');
                    text.push_str(class);
                }
            }
            text
        }
        _ => crate::nodes::node_name(node),
    }
}

/// Returns the word for an object that is special.
fn subtype(web: &Web, object: Obj) -> Option<&'static str> {
    if web.as_node(object.into()).is_some() {
        return Some("node");
    }
    if web::error::is_exception(object) {
        return Some("error");
    }
    Some(match Vm::nature(object) {
        Nature::Array => "array",
        Nature::Error => "error",
        Nature::Date => "date",
        Nature::RegExp => "regexp",
        Nature::Map => "map",
        Nature::Set => "set",
        Nature::WeakMap => "weakmap",
        Nature::WeakSet => "weakset",
        Nature::Iterator => "iterator",
        Nature::Generator => "generator",
        Nature::Promise => "promise",
        Nature::Proxy => "proxy",
        Nature::TypedArray => "typedarray",
        Nature::Buffer => "arraybuffer",
        Nature::DataView => "dataview",
        Nature::Host if is_list(web, object) => "array",
        _ => return None,
    })
}

/// Reports whether an object of the platform is a list.
fn is_list(web: &Web, object: Obj) -> bool {
    let name = web.class_name(object);
    ["NodeList", "HTMLCollection", "DOMTokenList"].contains(&name.as_str())
}

/// Returns how many items a list has.
fn count_of(web: &Web, object: Obj) -> usize {
    if let Some(size) = Vm::size_of(object) {
        return size;
    }
    let count = web.length_of(object);
    count.map_or(0, |count| count as usize)
}

/// Describes an object in a few words.
pub fn describe(web: &Web, object: Obj) -> String {
    if let Some(node) = web.as_node(object.into()) {
        return describe_node(node);
    }
    let class = web.class_name(object);
    if web::error::is_exception(object) {
        let (message, ..) = web::error::describe(web, object.into());
        return message;
    }
    match Vm::nature(object) {
        Nature::Function => web.source_of(object),
        Nature::Array => format!("{class}({})", object_length(web, object)),
        Nature::TypedArray | Nature::Buffer | Nature::DataView => {
            format!("{class}({})", count_of(web, object))
        }
        Nature::Map | Nature::Set => {
            let entries = web.collection_entries(object);
            format!("{class}({})", entries.map_or(0, |(_, list)| list.len()))
        }
        Nature::Error => describe_error(web, object, &class),
        Nature::Date => {
            let text = web.to_str(object.into());
            text.map_or(class, |text| text.to_string())
        }
        Nature::RegExp => match Vm::regexp_parts(object) {
            Some((source, flags)) => format!("/{}/{}", *source, *flags),
            None => class,
        },
        Nature::Proxy => match Vm::proxy_parts(object) {
            Some((target, _)) => match target.as_object() {
                Some(target) => format!("Proxy({})", web.class_name(target)),
                None => "Proxy".to_owned(),
            },
            None => "Proxy".to_owned(),
        },
        Nature::Boxed => match Vm::boxed(object) {
            Some(value) if value.is_string() => format!("{class}{{\"{}\"}}", clean(value)),
            Some(value) => format!("{class}{{{}}}", web.show(value)),
            None => class,
        },
        Nature::Host if is_list(web, object) => {
            format!("{class}({})", count_of(web, object))
        }
        _ => class,
    }
}

/// Returns the length of an array.
fn object_length(web: &Web, object: Obj) -> usize {
    web.length_of(object).map_or(0, |length| length as usize)
}

/// Describes an error with its stack, whose first line is what the error says
/// now: its name, or that of its class if it has no own one, and its message.
fn describe_error(web: &Web, object: Obj, class: &str) -> String {
    let read = |name: &str| {
        let value = web.peek(object, web.key(name));
        value.filter(|value| value.is_string()).map(clean)
    };
    let stack = web.stack_of(object).or_else(|| read("stack"));
    let message = read("message").unwrap_or_default();
    let is_plain = |name: &String| name == "Error" && class != "Object";
    let name = read("name").filter(|name| !is_plain(name));
    let name = name.unwrap_or_else(|| class.to_owned());
    let header = match message.is_empty() {
        true => name,
        false => format!("{name}: {message}"),
    };
    let Some(stack) = stack.filter(|stack| !stack.is_empty()) else {
        return header;
    };
    if stack.starts_with(&header) {
        return stack;
    }
    match stack.find("\n    at ") {
        Some(at) => format!("{header}{}", &stack[at..]),
        None => header,
    }
}

/// Copies a value.
///
/// # Errors
///
/// Fails when it is too deep, refers to itself or cannot be copied.
pub fn copy(web: &Web, value: Value) -> Result<Json, Failure> {
    copy_inside(web, value, &mut Vec::new())
}

/// Copies a value found inside the given objects, the outermost one first.
///
/// # Errors
///
/// Fails as [`copy`] does.
fn copy_inside(web: &Web, value: Value, around: &mut Vec<Obj>) -> Result<Json, Failure> {
    if around.len() > MOST_DEPTH {
        let endless = around
            .iter()
            .enumerate()
            .any(|(at, one)| around[..at].contains(one));
        return fail(match endless {
            true => "Object reference chain is too long",
            false => "CBOR: stack limit exceeded",
        });
    }
    if value.is_nullish() {
        return Ok(Json::Null);
    }
    if let Some(value) = value.as_bool() {
        return Ok(value.into());
    }
    if let Some(number) = value.as_number() {
        return Ok(number.into());
    }
    if value.is_string() {
        return Ok(clean(value).into());
    }
    let Some(object) = value.as_object() else {
        return fail("Object couldn't be returned by value");
    };
    if Vm::nature(object) == Nature::Array {
        let count = object_length(web, object);
        let mut items = Vec::with_capacity(count.min(1 << 16));
        around.push(object);
        for index in 0..count {
            let item = web.get(object, web.index_key(index as f64));
            let item = item.map_err(|_| failed(web))?;
            items.push(copy_inside(web, item, around)?);
        }
        around.pop();
        return Ok(Json::Array(items));
    }
    let mut members = Vec::new();
    let keys = web.own_keys(object).map_err(|_| failed(web))?;
    around.push(object);
    for key in keys.iter().filter(|key| key.as_symbol().is_none()) {
        let own = web.own_property(object, *key).map_err(|_| failed(web))?;
        if !own.is_some_and(|own| own.attributes.is_enumerable()) {
            continue;
        }
        let item = web.get(object, *key).map_err(|_| failed(web))?;
        if item.is_undefined() {
            continue;
        }
        members.push((key.display(), copy_inside(web, item, around)?));
    }
    around.pop();
    Ok(Json::Object(members))
}

/// Forgets what a program threw while a value was looked at.
fn failed(web: &Web) -> Failure {
    let error = web.take_exception();
    Failure {
        code: -32000,
        message: web.show(error),
    }
}

/// Shows a value to a client.
///
/// # Errors
///
/// Fails when it is to be copied and cannot be.
pub fn show(web: &Web, handles: &Handles, value: Value, look: Look) -> Answer {
    if value.is_undefined() {
        return Ok(object! { "type": "undefined" });
    }
    if value.is_null() {
        return Ok(object! { "type": "object", "subtype": "null", "value": Json::Null });
    }
    if let Some(value) = value.as_bool() {
        return Ok(object! { "type": "boolean", "value": value });
    }
    if let Some(number) = value.as_number() {
        return Ok(match odd_number(number) {
            Some(text) => object! {
                "type": "number", "unserializableValue": text, "description": text,
            },
            None => object! {
                "type": "number", "value": number, "description": js::number::to_string(number),
            },
        });
    }
    if value.is_string() {
        return Ok(object! { "type": "string", "value": clean(value) });
    }
    if value.is_bigint() {
        let text = format!("{}n", web.show(value));
        return Ok(object! {
            "type": "bigint", "unserializableValue": text.clone(), "description": text,
        });
    }
    let hold = || {
        handles.hold(Held {
            value,
            context: look.context,
            session: look.session,
            group: look.group.to_owned(),
        })
    };
    if let Some(symbol) = value.as_symbol() {
        if look.by_value {
            return fail("Object couldn't be returned by value");
        }
        let description = Key::symbol(symbol).display();
        return Ok(object! {
            "type": "symbol", "description": description, "objectId": hold(),
        });
    }
    let object = value.as_object().expect("nothing else is left");
    let is_function = object.is_callable() && object.kind() != Kind::Masked;
    let mut shown = object! { "type": if is_function { "function" } else { "object" } };
    if look.by_value {
        shown.set("value", copy(web, value)?);
        return Ok(shown);
    }
    if let Some(subtype) = subtype(web, object).filter(|_| !is_function) {
        shown.set("subtype", subtype);
    }
    let class = web.class_name(object);
    shown.set("className", class);
    shown.set("description", describe(web, object));
    shown.set("objectId", hold());
    if look.has_preview && !is_function {
        shown.set("preview", preview(web, object));
    }
    Ok(shown)
}

/// Returns a value as a member of a preview.
fn preview_member(web: &Web, name: String, value: Value) -> Json {
    let mut shown = object! { "name": name, "type": Vm::type_name(value) };
    let text = match value.as_object() {
        Some(object) if object.is_callable() => String::new(),
        Some(object) => {
            if let Some(subtype) = subtype(web, object) {
                shown.set("subtype", subtype);
            }
            describe(web, object)
        }
        None if value.is_null() => {
            shown.set("type", "object");
            shown.set("subtype", "null");
            "null".to_owned()
        }
        None if value.is_bigint() => format!("{}n", web.show(value)),
        None => match value.as_number().and_then(odd_number) {
            Some(text) => text.to_owned(),
            None => web.show(value),
        },
    };
    let text = match text.char_indices().nth(100) {
        Some(_) => {
            let start: String = text.chars().take(50).collect();
            let count = text.chars().count();
            let end: String = text.chars().skip(count - 49).collect();
            format!("{start}\u{2026}{end}")
        }
        None => text,
    };
    shown.set("value", text);
    shown
}

/// Returns the first members of an object.
fn preview(web: &Web, object: Obj) -> Json {
    let mut shown = object! { "type": "object", "description": describe(web, object) };
    let subtype = subtype(web, object);
    if let Some(subtype) = subtype {
        shown.set("subtype", subtype);
    }
    let mut properties = Vec::new();
    let mut has_more = false;
    if let Some(data) = object.data::<PromiseData>() {
        let state = match data.state() {
            PromiseState::Pending => "pending",
            PromiseState::Fulfilled => "fulfilled",
            PromiseState::Rejected => "rejected",
        };
        properties.push(object! {
            "name": "[[PromiseState]]", "type": "string", "value": state,
        });
        let result = "[[PromiseResult]]".to_owned();
        properties.push(preview_member(web, result, data.result()));
    }
    let is_list = matches!(subtype, Some("array" | "typedarray"));
    let most = if is_list { SHOWN_ITEMS } else { SHOWN_MEMBERS };
    if object.kind() != Kind::Proxy
        && let Ok(keys) = web.own_keys(object)
    {
        for key in keys.iter().filter(|key| key.as_symbol().is_none()) {
            let Ok(Some(own)) = web.own_property(object, *key) else {
                web.take_exception();
                continue;
            };
            if !own.attributes.is_enumerable() {
                continue;
            }
            if properties.len() >= most {
                has_more = true;
                break;
            }
            let name = key.display();
            properties.push(match own.data_value() {
                Some(value) => preview_member(web, name, value),
                None => object! { "name": name, "type": "accessor" },
            });
        }
    }
    if let Some((is_map, entries)) = web.collection_entries(object) {
        let member = |value: Value| {
            let mut shown = preview_member(web, String::new(), value);
            let text = shown.get("value").clone();
            shown.set("description", text);
            shown.set("overflow", false);
            shown.set("properties", Json::Array(Vec::new()));
            shown
        };
        has_more |= entries.len() > SHOWN_MEMBERS;
        let entries = entries.iter().take(SHOWN_MEMBERS);
        let entries = entries.map(|(key, value)| match is_map {
            true => object! { "key": member(*key), "value": member(*value) },
            false => object! { "value": member(*key) },
        });
        shown.set("entries", Json::Array(entries.collect()));
    }
    shown.set("overflow", has_more);
    shown.set("properties", Json::Array(properties));
    shown
}

/// Makes a value of a page from JSON.
pub fn read(web: &Web, json: &Json) -> Value {
    match json {
        Json::Null => Value::NULL,
        Json::Bool(value) => (*value).into(),
        Json::Number(number) => Value::number(*number),
        Json::String(text) => Str::from_text(&web.heap, text).into(),
        Json::Array(items) => {
            let list = web.new_array(&[]);
            for item in items {
                let value = read(web, item);
                web.push(list, value);
            }
            list.into()
        }
        Json::Object(members) => {
            let made = web.new_object();
            for (name, value) in members {
                let value = read(web, value);
                web.put(made, web.key_from(name), value, js::shape::Attributes::ALL);
            }
            made.into()
        }
    }
}

/// Makes a value of a page from the text of a number JSON cannot hold.
pub fn read_odd(text: &str) -> Option<Value> {
    Some(match text {
        "NaN" => Value::number(f64::NAN),
        "Infinity" => Value::number(f64::INFINITY),
        "-Infinity" => Value::number(f64::NEG_INFINITY),
        "-0" => Value::number(-0.0),
        _ => return None,
    })
}
