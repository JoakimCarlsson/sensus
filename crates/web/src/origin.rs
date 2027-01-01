//! Where documents come from and what those of one origin see of another.

use crate::bind::{Class, NEW, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::{WINDOW, Web};
use dom::NodeRef;
use gc::{List, Marker, Trace};
use js::object::{Accessor, Obj, Object};
use js::shape::Attributes;
use js::symbol::Key;
use js::value::{Kind, Result, Thrown, Value};
use js::vm::{OuterData, Property};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;

/// The interface of locations.
pub const LOCATION: Interface = Interface::named("Location");
/// What other origins see of a window.
const WINDOW_NAMES: [&str; 13] = [
    "window",
    "self",
    "location",
    "close",
    "closed",
    "focus",
    "blur",
    "frames",
    "length",
    "top",
    "opener",
    "parent",
    "postMessage",
];
/// What other origins see of a location.
const LOCATION_NAMES: [&str; 2] = ["href", "replace"];
/// The number of the last origin that is like no other.
static LAST: AtomicU64 = AtomicU64::new(0);

/// Where a document comes from. Clones share the domain the page chose, as
/// documents that took over an origin do.
#[derive(Clone, Debug)]
pub struct Origin {
    /// What others are told.
    text: Arc<str>,
    /// Tells it from others with the same text, or 0.
    number: u64,
    /// The domain the page chose.
    domain: Arc<Mutex<Option<Arc<str>>>>,
}

impl Default for Origin {
    fn default() -> Origin {
        Origin::opaque()
    }
}

impl Origin {
    /// Makes an origin that is like no other.
    pub fn opaque() -> Origin {
        Origin {
            text: "null".into(),
            number: LAST.fetch_add(1, Ordering::Relaxed) + 1,
            domain: Arc::default(),
        }
    }

    /// Returns the origin of an address, or nothing if it has none itself.
    pub fn of(url: &Url) -> Option<Origin> {
        let text = match url.scheme() {
            "about" => return None,
            "file" => "file://".to_owned(),
            _ => url.origin(),
        };
        if text == "null" {
            return Some(Origin::opaque());
        }
        Some(Origin {
            text: text.into(),
            number: 0,
            domain: Arc::default(),
        })
    }

    /// Returns what others are told.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the domain the page chose, if it did.
    pub fn domain(&self) -> Option<Arc<str>> {
        self.domain
            .lock()
            .expect("nothing panics holding it")
            .clone()
    }

    /// Chooses the domain, for every document that shares this origin.
    pub fn set_domain(&self, host: &str) {
        *self.domain.lock().expect("nothing panics holding it") = Some(host.into());
    }

    /// Reports whether it is like no other.
    pub fn is_opaque(&self) -> bool {
        self.number != 0
    }

    /// Returns text that differs for origins that do.
    pub fn key(&self) -> Arc<str> {
        match self.number {
            0 => Arc::clone(&self.text),
            number => format!("null {number}").into(),
        }
    }

    /// Returns the scheme with the part of the host that has one owner.
    pub fn site(&self) -> String {
        if self.is_opaque() {
            return self.key().to_string();
        }
        let Some(url) = Url::parse(&self.text, None) else {
            return self.text.to_string();
        };
        let host = url.hostname();
        let host = url::registrable_domain(&host).unwrap_or(&host);
        format!("{}://{host}", url.scheme())
    }

    /// Reports whether both have one owner.
    pub fn is_same_site(&self, other: &Origin) -> bool {
        self.site() == other.site()
    }

    /// Reports whether programs of one see everything of the other.
    pub fn is_near(&self, other: &Origin) -> bool {
        if self.number != other.number {
            return false;
        }
        match (self.domain(), other.domain()) {
            (None, None) => self.text == other.text,
            (Some(one), Some(two)) => {
                one == two && self.text.split(':').next() == other.text.split(':').next()
            }
            _ => false,
        }
    }
}

/// The data of the object other origins see instead of a window or location.
struct Stranger(Obj);

unsafe impl Trace for Stranger {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of a location: its window.
pub struct LocationData(pub Obj);

unsafe impl Trace for LocationData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Fails because an object is of another origin.
#[cold]
pub fn fail_access(web: &Web) -> Thrown {
    let message = "Blocked a frame from accessing a cross-origin frame.";
    web.fail_dom("SecurityError", message)
}

/// Returns the window a window or location belongs to.
fn window_of(object: Obj) -> Obj {
    data::<LocationData>(&object).map_or(object, |location| location.0)
}

/// Returns what the running program may see of another window or location.
pub fn enter(web: &Web, global: Obj) -> Obj {
    if web.is_near(web.realm().global, window_of(global)) {
        global
    } else {
        stranger(web, global)
    }
}

/// Returns the object the running program sees instead of another one.
fn stranger(web: &Web, target: Obj) -> Obj {
    let scope = web.scope();
    let known = scope.strangers.borrow();
    if let Some((_, known)) = known.iter().find(|(known, _)| *known == target) {
        return *known;
    }
    drop(known);
    let is_location = data::<LocationData>(&target).is_some();
    let (interface, names) = if is_location {
        (LOCATION, &LOCATION_NAMES[..])
    } else {
        (WINDOW, &WINDOW_NAMES[..])
    };
    let platform = crate::object::Platform {
        head: crate::object::Head::new(Interface::named("EventTarget")),
        data: Stranger(target),
    };
    let object = Object::with(web, Kind::Host, web.bare_shape, platform);
    let draft = web.new_object();
    for name in names {
        let key = web.key(name);
        if let Some(member) = interface.members_named(name.as_bytes()).next() {
            web.add_member(draft, interface, member, key);
        }
        let Some(own) = web.own_ordinary(draft, key) else {
            continue;
        };
        if own.attributes.is_accessor() {
            let attributes = Attributes::ACCESSOR.with(Attributes::CONFIGURABLE);
            object.add(web, key, trim_accessor(web, own.value, name), attributes);
        } else {
            object.add(web, key, own.value, Attributes::CONFIGURABLE);
        }
    }
    let keys = &web.state.keys;
    let hidden = [
        web.key("then"),
        keys.to_string_tag,
        keys.has_instance,
        keys.is_concat_spreadable,
    ];
    for key in hidden {
        object.add(web, key, Value::UNDEFINED, Attributes::CONFIGURABLE);
    }
    scope.strangers.borrow_mut().push((target, object));
    object
}

/// Returns the accessor of an attribute with only the part others may use.
fn trim_accessor(web: &Web, value: Value, name: &str) -> Value {
    let pair = unsafe { value.cast::<Accessor>() };
    let getter = if name == "href" {
        Value::UNDEFINED
    } else {
        pair.getter
    };
    let setter = if ["href", "location"].contains(&name) {
        pair.setter
    } else {
        Value::UNDEFINED
    };
    Value::cell(Accessor::new(web, getter, setter))
}

/// Returns the window or location behind what others see.
pub fn behind(object: &Obj) -> Option<Obj> {
    data::<Stranger>(object).map(|stranger| stranger.0)
}

/// Returns a property of what others see of an object, if it is one.
///
/// # Errors
///
/// Fails for all that others must not see.
pub fn own(web: &Web, object: Obj, key: Key) -> Option<Result<Property>> {
    let target = behind(&object)?;
    let show = |value, attributes| Some(Ok(Property { value, attributes }));
    let mut frames = web
        .scope_of(target)
        .map(|scope| web.frames(scope.document()))
        .unwrap_or_default();
    if let Some(index) = key.as_index()
        && let Some(frame) = frames.get(index as usize)
    {
        let attributes = Attributes::CONFIGURABLE.with(Attributes::ENUMERABLE);
        return show(web.outer_of(*frame), attributes);
    }
    let own = web.own_ordinary(object, key);
    if let Some(own) = own
        && !own.value.is_undefined()
    {
        return Some(Ok(own));
    }
    if let Some(name) = key.as_atom() {
        frames.retain(|frame| {
            let scope = web.scope_of(*frame);
            scope.is_some_and(|scope| name.is(&scope.window().name.borrow()))
        });
        if let Some(frame) = frames.first() {
            return show(web.outer_of(*frame), Attributes::CONFIGURABLE);
        }
    }
    Some(own.ok_or_else(|| fail_access(web)))
}

/// Adds the keys of what others see of a window.
pub fn keys(web: &Web, object: Obj, keys: &mut List<'_, Key>) {
    let scope = behind(&object).and_then(|target| web.scope_of(target));
    let count = scope.map_or(0, |scope| web.frames(scope.document()).len());
    keys.extend((0..count as u32).map(Key::index));
}

/// The data of an origin a program can compare.
struct OriginData(Origin);

unsafe impl Trace for OriginData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the origin of an object.
fn origin(object: &Obj) -> &Origin {
    &data::<OriginData>(object)
        .expect("the interface was checked")
        .0
}

/// Returns the origin a value has or names.
fn find_origin(web: &Web, value: Value) -> Option<Origin> {
    let read = |text: &str| Url::parse(text, None).map(|url| Origin::of(&url).unwrap_or_default());
    let Some(object) = value.as_object() else {
        let text = value.as_string()?.to_string();
        return read(&text);
    };
    if let Some(known) = data::<OriginData>(&object) {
        return Some(known.0.clone());
    }
    let inner = web.inner_of(object);
    if let Some(scope) = web.scope_of(inner) {
        return Some(scope.origin.borrow().clone());
    }
    if let Some(node) = web.as_node(value) {
        let is_math = node.as_element().is_some_and(|element| {
            element.namespace == dom::Namespace::MathMl && element.local == dom::name::a
        });
        let href = match is_math {
            true => crate::form::attribute(node, dom::name::href),
            false => crate::activation::address_of(node),
        }?;
        let url = web.resolve_url(node.owner(), &href)?;
        return Some(Origin::of(&url).unwrap_or_default());
    }
    let name = crate::object::head(&object)?.interface.get().name();
    match name {
        "URL" => read(&web.string(web.get(object, web.key("href")).ok()?)),
        "MessageEvent" => {
            let text = web.string(web.get(object, web.key("origin")).ok()?);
            if text.is_empty() {
                return None;
            }
            Some(read(&text).unwrap_or_default())
        }
        _ => None,
    }
}

/// The members.
pub const CLASSES: &[Class] = &[(
    "Origin",
    &[
        call(NEW, |web, proto, _| {
            let made = OriginData(Origin::opaque());
            Ok(web
                .new_platform_with(proto, Interface::named("Origin"), made)
                .into())
        }),
        call("from", |web, _, args| {
            let Some(found) = find_origin(web, args[0]) else {
                return Err(web.fail(js::vm::ErrorKind::Type, "The value has no origin."));
            };
            Ok(web
                .new_platform(Interface::named("Origin"), OriginData(found))
                .into())
        }),
        call("opaque", |_, this, _| Ok(origin(&this).is_opaque().into())),
        call("isSameOrigin", |_, this, args| {
            let other = args[0].as_object().expect("the argument was converted");
            let (one, two) = (origin(&this), origin(&other));
            Ok((one.key() == two.key()).into())
        }),
        call("isSameSite", |_, this, args| {
            let other = args[0].as_object().expect("the argument was converted");
            Ok(origin(&this).is_same_site(origin(&other)).into())
        }),
    ],
)];

/// Returns the domain of a document. One that no window shows has that of the
/// programs asking.
pub fn domain_of(web: &Web, document: NodeRef) -> String {
    let global = web.global_for(document);
    let Some(scope) = web.scope_of(global.unwrap_or(web.realm().global)) else {
        return String::new();
    };
    let origin = scope.origin.borrow();
    match origin.domain() {
        Some(domain) => domain.to_string(),
        None => Url::parse(&origin.text, None).map_or_else(String::new, |url| url.hostname()),
    }
}

/// Changes the domain of a document to one it belongs to.
///
/// # Errors
///
/// Fails if it does not belong to it.
pub fn set_domain(web: &Web, document: NodeRef, text: &str) -> Result<()> {
    let fail = |why: &str| {
        let message = format!("Failed to set the 'domain' property on 'Document': {why}");
        web.fail_dom("SecurityError", &message)
    };
    let scope = web
        .global_for(document)
        .and_then(|global| web.scope_of(global))
        .filter(|scope| scope.document() == document && !scope.window().is_closed.get())
        .ok_or_else(|| fail("the document has no window."))?;
    if scope
        .window()
        .confines
        .get()
        .has(crate::confines::Confines::DOMAIN)
    {
        return Err(fail("the document is sandboxed."));
    }
    let own = domain_of(web, document);
    let host = Url::parse(&format!("http://{text}/"), None)
        .filter(|_| !text.is_empty() && !own.is_empty())
        .map(|url| url.hostname())
        .ok_or_else(|| fail(&format!("'{text}' is not a domain of the document.")))?;
    let is_numeric = own.starts_with('[') || own.bytes().all(|b| b == b'.' || b.is_ascii_digit());
    let is_within = own
        .strip_suffix(&host)
        .is_some_and(|rest| rest.ends_with('.'))
        && !is_numeric
        && url::public_suffix(&own).len() < host.len();
    if host != own && !is_within {
        return Err(fail(&format!("'{text}' is not a domain of the document.")));
    }
    if !scope.window().is_keyed.get() {
        scope.origin.borrow().set_domain(&host);
    }
    Ok(())
}

impl Web {
    /// Reports whether programs of one window see everything of another.
    pub fn is_near(&self, one: Obj, other: Obj) -> bool {
        one == other
            || match (self.scope_of(one), self.scope_of(other)) {
                (Some(one), Some(other)) => one.origin.borrow().is_near(&other.origin.borrow()),
                _ => true,
            }
    }

    /// Returns the origin of a global object as text.
    pub fn origin_of(&self, global: Obj) -> String {
        self.scope_of(global)
            .map_or_else(String::new, |scope| scope.origin.borrow().text().to_owned())
    }

    /// Returns the object a member is used on behind one that stands for it.
    ///
    /// # Errors
    ///
    /// Fails when the running program must not use the member.
    pub fn reach_behind(&self, object: Obj, name: &str) -> Result<Obj> {
        let target = match object.data::<OuterData>() {
            Some(outer) => outer.global.get(),
            None => match behind(&object) {
                Some(target) => target,
                None => return Ok(object),
            },
        };
        let is_free = WINDOW_NAMES.contains(&name) || LOCATION_NAMES.contains(&name);
        if is_free || self.is_near(self.realm().global, window_of(target)) {
            return Ok(target);
        }
        Err(fail_access(self))
    }
}
