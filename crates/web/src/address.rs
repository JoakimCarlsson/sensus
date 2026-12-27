//! `URL` and `URLSearchParams`.

use crate::bind::{Class, NEW, both, call};
use crate::idl::Interface;
use crate::iterate::PAIR;
use crate::object::data;
use crate::web::Web;
use encoding::Encoding;
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use url::{Part, Url};

/// The data of a `URL`.
struct AddressData {
    /// The address.
    url: RefCell<Url>,
    /// The names and values in its query, once somebody asked.
    params: Cell<Option<Obj>>,
}

unsafe impl Trace for AddressData {
    fn trace(&self, marker: &mut Marker) {
        self.params.trace(marker);
    }
}

/// The data of a `URLSearchParams`.
struct ParamsData {
    /// The names and values.
    list: RefCell<Vec<(String, String)>>,
    /// The `URL` they belong to.
    owner: Cell<Option<Obj>>,
}

unsafe impl Trace for ParamsData {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
    }
}

/// Returns a part of an address as programs see it.
pub fn part_of(url: &Url, part: Part) -> String {
    let marked = |mark: char, text: Option<&str>| match text {
        Some(text) if !text.is_empty() => format!("{mark}{text}"),
        _ => String::new(),
    };
    match part {
        Part::Protocol => format!("{}:", url.scheme()),
        Part::Username => url.username().to_owned(),
        Part::Password => url.password().to_owned(),
        Part::Host => url.host_and_port(),
        Part::Hostname => url.hostname(),
        Part::Port => url.port().map(|port| port.to_string()).unwrap_or_default(),
        Part::Pathname => url.path(),
        Part::Search => marked('?', url.query()),
        Part::Hash => marked('#', url.fragment()),
    }
}

/// Returns the data of a `URL`.
fn address(object: &Obj) -> &AddressData {
    data::<AddressData>(object).expect("the object is an address")
}

/// Returns the data of a `URLSearchParams`.
fn params(object: &Obj) -> &ParamsData {
    data::<ParamsData>(object).expect("the object is a list of parameters")
}

/// Returns the names and values of an object if it is a `URLSearchParams`.
pub fn params_text(object: Obj) -> Option<String> {
    data::<ParamsData>(&object).map(|params| write(&params.list.borrow()))
}

/// Writes names and values as a query.
fn write(list: &[(String, String)]) -> String {
    let pairs = list
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()));
    url::serialize_form(pairs, Encoding::UTF_8)
}

/// Returns a part of the address of an object.
fn get_part(web: &Web, this: Obj, part: Part) -> Result {
    Ok(web.text(&part_of(&address(&this).url.borrow(), part)))
}

/// Changes a part of the address of an object.
fn set_part(web: &Web, this: Obj, part: Part, value: Value) -> Result {
    address(&this)
        .url
        .borrow_mut()
        .set(part, &web.string(value));
    if part == Part::Search {
        refresh(this);
    }
    Ok(Value::UNDEFINED)
}

/// Reads the parameters of an address again.
fn refresh(this: Obj) {
    let address = address(&this);
    if let Some(object) = address.params.get() {
        let url = address.url.borrow();
        *params(&object).list.borrow_mut() = url::parse_form(url.query().unwrap_or("").as_bytes());
    }
}

/// Brings the address in line with its parameters.
fn follow(this: Obj) {
    let params = params(&this);
    if let Some(owner) = params.owner.get() {
        let query = write(&params.list.borrow());
        let query = Some(query).filter(|query| !query.is_empty());
        address(&owner).url.borrow_mut().set_raw_query(query);
    }
}

/// Reads the address and base that are the first arguments.
fn parse(web: &Web, args: &[Value]) -> Option<Url> {
    let base = if args[1].is_undefined() {
        None
    } else {
        Some(Url::parse(&web.string(args[1]), None)?)
    };
    Url::parse(&web.string(args[0]), base.as_ref())
}

/// Makes the object for an address.
fn new_address(web: &Web, proto: Obj, url: Url) -> Obj {
    let made = AddressData {
        url: RefCell::new(url),
        params: Cell::new(None),
    };
    web.new_platform_with(proto, Interface::named("URL"), made)
}

/// Makes the list of parameters from what a program gave.
fn new_params(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let mut list = Vec::new();
    match args[0].as_object() {
        None => {
            let text = web.string(args[0]);
            let text = text.strip_prefix('?').unwrap_or(&text);
            list = url::parse_form(text.as_bytes());
        }
        Some(given) => {
            let given = given.dense();
            if given.first().is_some_and(|first| first.is_object()) {
                for pair in given {
                    let pair = pair.as_object().expect("the argument was converted");
                    let [name, value] = pair.dense() else {
                        let message = "Invalid URLSearchParams: each pair must have two items";
                        return Err(web.fail(ErrorKind::Type, message));
                    };
                    list.push((web.string(*name), web.string(*value)));
                }
            } else {
                for pair in given.as_chunks::<2>().0 {
                    let (name, value) = (web.string(pair[0]), web.string(pair[1]));
                    match list.iter_mut().find(|(known, _)| *known == name) {
                        Some((_, known)) => *known = value,
                        None => list.push((name, value)),
                    }
                }
            }
        }
    }
    let made = ParamsData {
        list: RefCell::new(list),
        owner: Cell::new(None),
    };
    let interface = Interface::named("URLSearchParams");
    Ok(web.new_platform_with(proto, interface, made).into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "URL",
        &[
            call(NEW, |web, proto, args| {
                let Some(url) = parse(web, args) else {
                    let shown = web.string(args[0]);
                    let message = format!("Failed to construct 'URL': Invalid URL '{shown}'");
                    return Err(web.fail(ErrorKind::Type, &message));
                };
                Ok(new_address(web, proto, url).into())
            }),
            call("parse", |web, _, args| {
                let proto = web.proto_of_interface(Interface::named("URL"));
                let url = parse(web, args);
                Ok(url.map_or(Value::NULL, |url| new_address(web, proto, url).into()))
            }),
            call("canParse", |web, _, args| {
                Ok(parse(web, args).is_some().into())
            }),
            both(
                "href",
                |web, this, _| Ok(web.text(&address(&this).url.borrow().to_string())),
                |web, this, args| {
                    let text = web.string(args[0]);
                    let Some(url) = Url::parse(&text, None) else {
                        let message = format!(
                            "Failed to set the 'href' property on 'URL': Invalid URL '{text}'"
                        );
                        return Err(web.fail(ErrorKind::Type, &message));
                    };
                    *address(&this).url.borrow_mut() = url;
                    refresh(this);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("toJSON", |web, this, _| {
                Ok(web.text(&address(&this).url.borrow().to_string()))
            }),
            call("origin", |web, this, _| {
                Ok(web.text(&address(&this).url.borrow().origin()))
            }),
            both(
                "protocol",
                |web, this, _| get_part(web, this, Part::Protocol),
                |web, this, args| set_part(web, this, Part::Protocol, args[0]),
            ),
            both(
                "username",
                |web, this, _| get_part(web, this, Part::Username),
                |web, this, args| set_part(web, this, Part::Username, args[0]),
            ),
            both(
                "password",
                |web, this, _| get_part(web, this, Part::Password),
                |web, this, args| set_part(web, this, Part::Password, args[0]),
            ),
            both(
                "host",
                |web, this, _| get_part(web, this, Part::Host),
                |web, this, args| set_part(web, this, Part::Host, args[0]),
            ),
            both(
                "hostname",
                |web, this, _| get_part(web, this, Part::Hostname),
                |web, this, args| set_part(web, this, Part::Hostname, args[0]),
            ),
            both(
                "port",
                |web, this, _| get_part(web, this, Part::Port),
                |web, this, args| set_part(web, this, Part::Port, args[0]),
            ),
            both(
                "pathname",
                |web, this, _| get_part(web, this, Part::Pathname),
                |web, this, args| set_part(web, this, Part::Pathname, args[0]),
            ),
            both(
                "search",
                |web, this, _| get_part(web, this, Part::Search),
                |web, this, args| set_part(web, this, Part::Search, args[0]),
            ),
            both(
                "hash",
                |web, this, _| get_part(web, this, Part::Hash),
                |web, this, args| set_part(web, this, Part::Hash, args[0]),
            ),
            call("searchParams", |web, this, _| {
                if let Some(known) = address(&this).params.get() {
                    return Ok(known.into());
                }
                let made = ParamsData {
                    list: RefCell::default(),
                    owner: Cell::new(Some(this)),
                };
                let made = web.new_platform(Interface::named("URLSearchParams"), made);
                address(&this).params.set(Some(made));
                refresh(this);
                Ok(made.into())
            }),
        ],
    ),
    (
        "URLSearchParams",
        &[
            call(NEW, new_params),
            call(PAIR, |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let pair = params(&this).list.borrow().get(index).cloned();
                Ok(pair.map_or(Value::UNDEFINED, |(name, value)| {
                    let name = web.text(&name);
                    web.new_array(&[name, web.text(&value)]).into()
                }))
            }),
            call("size", |_, this, _| {
                Ok((params(&this).list.borrow().len() as u32).into())
            }),
            call("append", |web, this, args| {
                let pair = (web.string(args[0]), web.string(args[1]));
                params(&this).list.borrow_mut().push(pair);
                follow(this);
                Ok(Value::UNDEFINED)
            }),
            call("delete", |web, this, args| {
                let name = web.string(args[0]);
                let value = (!args[1].is_undefined()).then(|| web.string(args[1]));
                params(&this).list.borrow_mut().retain(|(known, own)| {
                    *known != name || value.as_ref().is_some_and(|value| value != own)
                });
                follow(this);
                Ok(Value::UNDEFINED)
            }),
            call("get", |web, this, args| {
                let name = web.string(args[0]);
                let list = params(&this).list.borrow();
                let found = list.iter().find(|(known, _)| *known == name);
                Ok(web.optional(found.map(|(_, value)| value.as_str())))
            }),
            call("getAll", |web, this, args| {
                let name = web.string(args[0]);
                let found = web.new_array(&[]);
                for (known, value) in &*params(&this).list.borrow() {
                    if *known == name {
                        web.push(found, web.text(value));
                    }
                }
                Ok(found.into())
            }),
            call("has", |web, this, args| {
                let name = web.string(args[0]);
                let value = (!args[1].is_undefined()).then(|| web.string(args[1]));
                let list = params(&this).list.borrow();
                let has = list.iter().any(|(known, own)| {
                    *known == name && value.as_ref().is_none_or(|value| value == own)
                });
                Ok(has.into())
            }),
            call("set", |web, this, args| {
                let (name, value) = (web.string(args[0]), web.string(args[1]));
                {
                    let mut list = params(&this).list.borrow_mut();
                    match list.iter().position(|(known, _)| *known == name) {
                        Some(at) => {
                            list[at].1 = value;
                            let mut index = 0;
                            list.retain(|(known, _)| {
                                index += 1;
                                index <= at + 1 || *known != name
                            });
                        }
                        None => list.push((name, value)),
                    }
                }
                follow(this);
                Ok(Value::UNDEFINED)
            }),
            call("sort", |_, this, _| {
                params(&this)
                    .list
                    .borrow_mut()
                    .sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
                follow(this);
                Ok(Value::UNDEFINED)
            }),
            call("toString", |web, this, _| {
                Ok(web.text(&write(&params(&this).list.borrow())))
            }),
        ],
    ),
];
