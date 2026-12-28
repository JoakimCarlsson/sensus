//! `cookieStore`: the cookies of a window as promises and events.

use crate::bind::{Class, call};
use crate::fetching::Site;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::cell::RefCell;
use std::time::Duration;
use url::Url;

/// How long lies between two looks for changes.
const PAUSE: Duration = Duration::from_millis(100);

/// The data of a cookie store.
struct StoreData {
    /// The window it belongs to.
    global: Obj,
    /// The cookies when changes were last told about.
    seen: RefCell<Vec<(String, String)>>,
}

unsafe impl Trace for StoreData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// Returns the data of a cookie store.
fn store(object: &Obj) -> &StoreData {
    data::<StoreData>(object).expect("the interface was checked")
}

/// Returns the address of a window and the site of the pages around it.
fn place(web: &Web, global: Obj) -> Option<(Url, Site)> {
    let scope = web.scope_of(global)?;
    let info = crate::document::info(scope.document())?;
    let url = info.url.borrow().clone();
    Some((url, web.site_around(global)))
}

/// Returns the names and values a program of a window sees.
fn list(web: &Web, global: Obj) -> Vec<(String, String)> {
    let Some((url, site)) = place(web, global) else {
        return Vec::new();
    };
    let header = web.client.cookies(&url, Some(&site));
    let pairs = header.split("; ").filter(|part| !part.is_empty());
    pairs
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or(("", part));
            (name.to_owned(), value.to_owned())
        })
        .collect()
}

/// Returns the object that describes a cookie.
fn item(web: &Web, pair: &(String, String)) -> Value {
    let fields = [("name", web.text(&pair.0)), ("value", web.text(&pair.1))];
    web.object_with(&fields).into()
}

/// Returns a member of an object a program gave, if it has it.
fn member(web: &Web, given: Obj, name: &'static str) -> Result<Option<String>> {
    let value = web.get(given, web.key(name))?;
    Ok((!value.is_undefined() && !value.is_null()).then(|| web.string(value)))
}

/// Returns the cookies a name or options ask for.
fn asked(web: &Web, this: Obj, given: Value) -> Result<Vec<(String, String)>> {
    let name = match given.as_object() {
        Some(options) => member(web, options, "name")?,
        None if given.is_undefined() => None,
        None => Some(web.string(given)),
    };
    let mut found = list(web, store(&this).global);
    if let Some(name) = name {
        found.retain(|pair| pair.0 == name);
    }
    Ok(found)
}

/// Changes a cookie as the arguments of `set` or `delete` say.
fn change(web: &Web, this: Obj, args: &[Value], is_removal: bool) -> Result {
    let global = store(&this).global;
    let Some((url, site)) = place(web, global) else {
        return Ok(Value::UNDEFINED);
    };
    let first = args.first().copied().unwrap_or(Value::UNDEFINED);
    let options = first.as_object();
    let option = |name| match options {
        Some(options) => member(web, options, name),
        None => Ok(None),
    };
    let name = match options {
        Some(_) => option("name")?.unwrap_or_default(),
        None => web.string(first),
    };
    let value = match args.get(1) {
        Some(value) if options.is_none() && !value.is_undefined() => web.string(*value),
        _ => option("value")?.unwrap_or_default(),
    };
    let path = option("path")?.unwrap_or_else(|| "/".to_owned());
    let same_site = option("sameSite")?.unwrap_or_else(|| "strict".to_owned());
    let mut text = format!("{name}={value}; Path={path}; SameSite={same_site}");
    if url.scheme() == "https" {
        text.push_str("; Secure");
    }
    if let Some(domain) = option("domain")? {
        text.push_str("; Domain=");
        text.push_str(&domain);
    }
    if let Some(options) = options {
        if web.get(options, web.key("partitioned"))? == Value::from(true) {
            text.push_str("; Partitioned");
        }
        if let Some(expires) = web.get(options, web.key("expires"))?.as_number() {
            text.push_str(&format!("; Max-Age={}", (expires - time_now()) / 1000.0));
        }
    }
    if is_removal {
        text.push_str("; Max-Age=0");
    }
    web.client.set_cookie(&url, &text, Some(&site));
    Ok(Value::UNDEFINED)
}

/// Returns the milliseconds since 1970.
fn time_now() -> f64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0.0, |since| since.as_secs_f64() * 1000.0)
}

/// Looks for changes after a pause, again and again while the window lasts.
fn watch(web: &Web, object: Obj) {
    let global = store(&object).global;
    let held = vec![global.erase(), object.erase()];
    web.queue_timer(PAUSE, 0, held, |web, held| {
        let object: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let own = store(&object);
        let now = list(web, own.global);
        let before = own.seen.replace(now.clone());
        let missing = |from: &[(String, String)], in_: &[(String, String)]| {
            let other = from.iter().filter(|pair| !in_.contains(pair));
            other.cloned().collect::<Vec<_>>()
        };
        let changed = missing(&now, &before);
        let mut deleted = missing(&before, &now);
        deleted.retain(|gone| !now.iter().any(|pair| pair.0 == gone.0));
        if !changed.is_empty() || !deleted.is_empty() {
            tell(web, object, &changed, &deleted);
        }
        watch(web, object);
    });
}

/// Fires the `change` event.
fn tell(web: &Web, object: Obj, changed: &[(String, String)], deleted: &[(String, String)]) {
    web.in_realm(web.realm_of_window(store(&object).global), || {
        let array = |pairs: &[(String, String)]| {
            let items: Vec<Value> = pairs.iter().map(|pair| item(web, pair)).collect();
            Value::from(web.new_array(&items))
        };
        let fields = [("changed", array(changed)), ("deleted", array(deleted))];
        let interface = Interface::named("CookieChangeEvent");
        let made = crate::event::new_event(web, interface, "change", 0, &fields);
        crate::event::dispatch(web, object, made);
    });
}

/// Returns the cookie store of a window, which is made first if needed.
fn open(web: &Web, this: Obj) -> Result {
    web.kept(this, "cookieStore", || {
        let scope = web.scope_of(this).expect("the interface was checked");
        let made = web.in_realm(scope.realm(), || {
            let made = StoreData {
                global: this,
                seen: RefCell::new(list(web, this)),
            };
            web.new_platform(Interface::named("CookieStore"), made)
        });
        watch(web, made);
        Ok(made)
    })
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window",
        &[call("cookieStore", |web, this, _| open(web, this))],
    ),
    (
        "CookieStore",
        &[
            call("get", |web, this, args| {
                let given = args.first().copied().unwrap_or(Value::UNDEFINED);
                let found = asked(web, this, given)?;
                Ok(found.first().map_or(Value::NULL, |pair| item(web, pair)))
            }),
            call("getAll", |web, this, args| {
                let given = args.first().copied().unwrap_or(Value::UNDEFINED);
                let found = asked(web, this, given)?;
                let items: Vec<Value> = found.iter().map(|pair| item(web, pair)).collect();
                Ok(web.new_array(&items).into())
            }),
            call("set", |web, this, args| change(web, this, args, false)),
            call("delete", |web, this, args| change(web, this, args, true)),
        ],
    ),
];
