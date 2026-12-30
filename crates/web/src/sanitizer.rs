//! `Sanitizer` and what programs ask of the parser with the options of methods
//! such as `setHTML`.

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, Namespace};
use gc::{Marker, Trace};
use html::{Allowed, Name};
use js::object::Obj;
use js::shape::Attributes;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::RefCell;
use std::rc::Rc;

/// The interface of the objects.
const INTERFACE: Interface = Interface::named("Sanitizer");

/// The data of a `Sanitizer`: its configuration.
struct Own(RefCell<html::Sanitizer>);

unsafe impl Trace for Own {
    fn trace(&self, _: &mut Marker) {}
}

/// What a program asks of the parser.
#[derive(Clone, Default)]
pub struct Wish {
    /// Whether scripts run.
    pub runs: bool,
    /// What is left out, if something is.
    pub filter: Option<Rc<html::Sanitizer>>,
}

/// What a program or a policy asks of the parser, which may be wrong.
pub enum Asked {
    /// What a policy agreed to.
    Wish(Wish),
    /// The options of a method. If it is not one that keeps the page safe, it
    /// says whether scripts run anyway.
    Options(Value, Option<bool>),
}

impl Asked {
    /// Returns what is asked.
    ///
    /// # Errors
    ///
    /// Fails when the configuration contradicts itself.
    pub fn settle(self, web: &Web) -> Result<Wish> {
        match self {
            Asked::Wish(wish) => Ok(wish),
            Asked::Options(options, None) => web.read_wish(options, true),
            Asked::Options(options, Some(runs)) => {
                let mut wish = web.read_wish(options, false)?;
                wish.runs |= runs;
                Ok(wish)
            }
        }
    }
}

thread_local! {
    /// The attributes that handle events.
    static HANDLERS: Vec<Atom> = crate::trusted::handlers();
    /// What is left out unless a program says so.
    static SAFE: Rc<html::Sanitizer> = Rc::new(safe());
}

/// Returns what methods that keep a page safe leave out if a program does not
/// say.
fn safe() -> html::Sanitizer {
    let mut made = html::Sanitizer::safe();
    HANDLERS.with(|handlers| made.remove_unsafe(handlers));
    made
}

/// Returns the configuration of an object.
fn config(object: &Obj) -> &RefCell<html::Sanitizer> {
    &data::<Own>(object).expect("the interface was checked").0
}

/// Reads the name of an element or attribute, which is in `namespace` if it
/// does not say.
fn name_in(web: &Web, value: Value, namespace: Namespace) -> Name {
    if value.as_object().is_none() {
        return Name::new(web.string(value).as_str(), namespace);
    }
    let url = web.string_field(value, "namespace").unwrap_or_default();
    let local = web.string_field(value, "name").unwrap_or_default();
    Name::new(local.as_str(), Namespace::from_url(&url))
}

/// Reads the target of a processing instruction.
fn target_in(web: &Web, value: Value) -> Atom {
    match value.as_object() {
        Some(_) => Atom::new(&web.string_field(value, "target").unwrap_or_default()),
        None => Atom::new(&web.string(value)),
    }
}

/// Reads a list of a dictionary, if it is there.
fn list_in<T>(
    web: &Web,
    from: Value,
    name: &str,
    read: impl Fn(Value) -> T,
) -> Result<Option<Vec<T>>> {
    let Some(list) = web.field(from, name).as_object() else {
        return Ok(None);
    };
    let list = web.list_of(list)?;
    Ok(Some(list.iter().map(|value| read(*value)).collect()))
}

/// Reads an element that is allowed, with its attributes.
fn allowed_in(web: &Web, value: Value) -> Result<Allowed> {
    let attribute = |value| name_in(web, value, Namespace::None);
    let attributes = list_in(web, value, "attributes", attribute)?;
    let removed = list_in(web, value, "removeAttributes", attribute)?;
    Ok(Allowed {
        name: name_in(web, value, Namespace::Html),
        remove_attributes: match attributes.is_none() && removed.is_none() {
            true => Some(Vec::new()),
            false => removed,
        },
        attributes,
    })
}

/// Reads a configuration from its dictionary. What it does not say is allowed
/// if `permits` is set.
///
/// # Errors
///
/// Fails when it contradicts itself.
fn config_in(web: &Web, from: Value, permits: bool) -> Result<html::Sanitizer> {
    let element = |value| name_in(web, value, Namespace::Html);
    let attribute = |value| name_in(web, value, Namespace::None);
    let target = |value| target_in(web, value);
    let flag = |name: &str| {
        let value = web.field(from, name);
        (!value.is_undefined()).then_some(value == Value::TRUE)
    };
    let elements = list_in(web, from, "elements", |value| allowed_in(web, value))?;
    let mut made = html::Sanitizer {
        elements: elements
            .map(|list| list.into_iter().collect::<Result<Vec<Allowed>>>())
            .transpose()?,
        remove_elements: list_in(web, from, "removeElements", element)?,
        unwrap_elements: list_in(web, from, "replaceWithChildrenElements", element)?,
        instructions: list_in(web, from, "processingInstructions", target)?,
        remove_instructions: list_in(web, from, "removeProcessingInstructions", target)?,
        attributes: list_in(web, from, "attributes", attribute)?,
        remove_attributes: list_in(web, from, "removeAttributes", attribute)?,
        comments: flag("comments"),
        data_attributes: flag("dataAttributes"),
        script_urls: flag("javascriptURLs"),
    };
    made.complete(permits);
    if !made.is_valid() {
        let message = "The sanitizer configuration contradicts or repeats itself.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    Ok(made)
}

/// Reads a configuration from an object, a dictionary or the name of one.
///
/// # Errors
///
/// Fails when it contradicts itself.
fn config_of(web: &Web, from: Value, permits: bool) -> Result<html::Sanitizer> {
    match from.as_object() {
        None => Ok(html::Sanitizer::safe()),
        Some(object) => match data::<Own>(&object) {
            Some(own) => Ok(own.0.borrow().clone()),
            None => config_in(web, from, permits),
        },
    }
}

/// Makes an object of members that are there.
fn object_with(web: &Web, members: &[(&str, Option<Value>)]) -> Value {
    let made = web.new_object();
    for (name, value) in members {
        if let Some(value) = value {
            web.put(made, web.key(name), *value, Attributes::ALL);
        }
    }
    made.into()
}

/// Makes an array of what a list holds.
fn array_with<T>(web: &Web, list: &[T], make: impl Fn(&T) -> Value) -> Value {
    let made = web.new_array(&[]);
    for (at, one) in list.iter().enumerate() {
        web.put(made, web.key(&at.to_string()), make(one), Attributes::ALL);
    }
    made.into()
}

/// Returns a name the way programs see it.
fn show_name(web: &Web, name: &Name) -> [(&'static str, Option<Value>); 2] {
    let url = Some(name.namespace.url()).filter(|url| !url.is_empty());
    [
        ("name", Some(web.text(name.local.as_str()))),
        ("namespace", Some(web.optional(url))),
    ]
}

/// Returns a list of names the way programs see it.
fn show_names(web: &Web, list: &Option<Vec<Name>>) -> Option<Value> {
    let show = |name: &Name| object_with(web, &show_name(web, name));
    list.as_ref().map(|list| array_with(web, list, show))
}

/// `Sanitizer.get`
fn show(web: &Web, this: Obj, _: &[Value]) -> Result {
    let mut own = config(&this).borrow().clone();
    own.sort();
    let elements = |own: &Allowed| {
        let [name, namespace] = show_name(web, &own.name);
        let more = show_names(web, &own.attributes);
        let fewer = show_names(web, &own.remove_attributes);
        let members = [
            name,
            namespace,
            ("attributes", more),
            ("removeAttributes", fewer),
        ];
        object_with(web, &members)
    };
    let targets = |list: &Option<Vec<Atom>>| {
        let show = |target: &Atom| object_with(web, &[("target", Some(web.text(target.as_str())))]);
        list.as_ref().map(|list| array_with(web, list, show))
    };
    let allowed = own.elements.as_ref();
    Ok(web.heap.pause(|| {
        let members = [
            (
                "elements",
                allowed.map(|list| array_with(web, list, elements)),
            ),
            ("removeElements", show_names(web, &own.remove_elements)),
            (
                "replaceWithChildrenElements",
                show_names(web, &own.unwrap_elements),
            ),
            ("processingInstructions", targets(&own.instructions)),
            (
                "removeProcessingInstructions",
                targets(&own.remove_instructions),
            ),
            ("attributes", show_names(web, &own.attributes)),
            ("removeAttributes", show_names(web, &own.remove_attributes)),
            ("comments", own.comments.map(Value::from)),
            ("dataAttributes", own.data_attributes.map(Value::from)),
            ("javascriptURLs", own.script_urls.map(Value::from)),
        ];
        object_with(web, &members)
    }))
}

impl Web {
    /// Reads what the options of a method ask of the parser. Without `is_safe`
    /// everything is allowed that is not said.
    ///
    /// # Errors
    ///
    /// Fails when the configuration contradicts itself.
    pub fn read_wish(&self, options: Value, is_safe: bool) -> Result<Wish> {
        let from = self.field(options, "sanitizer");
        let runs = !is_safe && self.flag(options, "runScripts");
        if from.is_undefined() || is_safe && from.as_object().is_none() {
            let filter = is_safe.then(|| SAFE.with(Rc::clone));
            return Ok(Wish { runs, filter });
        }
        let mut made = config_of(self, from, !is_safe)?;
        if is_safe {
            HANDLERS.with(|handlers| made.remove_unsafe(handlers));
        }
        Ok(Wish {
            runs,
            filter: Some(Rc::new(made)),
        })
    }

    /// Returns a copy of options to give to a policy, which cannot change those
    /// a program made: the configuration becomes a `Sanitizer`.
    ///
    /// # Errors
    ///
    /// Fails when the configuration contradicts itself.
    pub fn copy_wish(&self, options: Value, runs: bool) -> Result {
        let from = self.field(options, "sanitizer");
        let runs = runs || self.flag(options, "runScripts");
        let made = match from.is_undefined() {
            true => None,
            false => {
                let own = Own(RefCell::new(config_of(self, from, true)?));
                Some(self.new_platform(INTERFACE, own).into())
            }
        };
        let members = [("sanitizer", made), ("runScripts", Some(runs.into()))];
        Ok(object_with(self, &members))
    }

    /// Reports whether options ask for something that a policy has to agree
    /// to.
    pub fn needs_vetting(&self, options: Value) -> bool {
        let from = self.field(options, "sanitizer");
        let is_empty = from.as_object().is_some_and(|object| {
            data::<Own>(&object).is_none()
                && self.own_keys(object).is_ok_and(|keys| keys.is_empty())
        });
        self.flag(options, "runScripts") || !from.is_undefined() && !is_empty
    }
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "Sanitizer",
    &[
        call(NEW, |web, proto, args| {
            let own = config_of(web, args[0], true)?;
            let own = Own(RefCell::new(own));
            Ok(web.new_platform_with(proto, INTERFACE, own).into())
        }),
        call("get", show),
        call("allowElement", |web, this, args| {
            let element = allowed_in(web, args[0])?;
            Ok(config(&this).borrow_mut().allow_element(element).into())
        }),
        call("removeElement", |web, this, args| {
            let element = name_in(web, args[0], Namespace::Html);
            Ok(config(&this).borrow_mut().remove_element(element).into())
        }),
        call("replaceElementWithChildren", |web, this, args| {
            let element = name_in(web, args[0], Namespace::Html);
            Ok(config(&this).borrow_mut().unwrap_element(element).into())
        }),
        call("allowProcessingInstruction", |web, this, args| {
            let target = target_in(web, args[0]);
            Ok(config(&this).borrow_mut().allow_instruction(target).into())
        }),
        call("removeProcessingInstruction", |web, this, args| {
            let target = target_in(web, args[0]);
            Ok(config(&this).borrow_mut().remove_instruction(target).into())
        }),
        call("allowAttribute", |web, this, args| {
            let attribute = name_in(web, args[0], Namespace::None);
            Ok(config(&this).borrow_mut().allow_attribute(attribute).into())
        }),
        call("removeAttribute", |web, this, args| {
            let attribute = name_in(web, args[0], Namespace::None);
            Ok(config(&this)
                .borrow_mut()
                .remove_attribute(attribute)
                .into())
        }),
        call("setComments", |_, this, args| {
            let allows = args[0] == Value::TRUE;
            Ok(config(&this).borrow_mut().set_comments(allows).into())
        }),
        call("setDataAttributes", |_, this, args| {
            let allows = args[0] == Value::TRUE;
            Ok(config(&this)
                .borrow_mut()
                .set_data_attributes(allows)
                .into())
        }),
        call("setJavascriptURLs", |_, this, args| {
            let allows = args[0] == Value::TRUE;
            Ok(config(&this).borrow_mut().set_script_urls(allows).into())
        }),
        call("removeUnsafe", |_, this, _| {
            let mut own = config(&this).borrow_mut();
            Ok(HANDLERS.with(|handlers| own.remove_unsafe(handlers)).into())
        }),
    ],
)];
