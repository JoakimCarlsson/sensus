//! Objects whose properties come from the page: lists by index, maps by name.

use crate::idl::Interface;
use crate::object::{Head, head};
use crate::web::Web;
use gc::List;
use js::object::Obj;
use js::shape::Attributes;
use js::symbol::Key;
use js::value::{Result, Value};
use js::vm::{Descriptor, ErrorKind, Property};

/// Returns something of an object by index or name.
type Get<K, T> = Option<fn(&Web, Obj, K) -> T>;
/// Changes something of an object by index or name.
type Set<K> = Option<fn(&Web, Obj, K, Value) -> Result<()>>;
/// Changes something of an object by name.
type SetNamed = fn(&Web, Obj, &str, Value) -> Result<()>;
/// Finds something of an object by name.
type Named<R> = Option<fn(&Web, Obj, &str) -> R>;

/// The functions behind such properties. Those missing do nothing.
pub struct Rules {
    /// Returns the value at an index.
    pub item: Get<u32, Option<Value>>,
    /// Returns the number of indexes.
    pub count: Option<fn(&Web, Obj) -> u32>,
    /// Returns the value for a name.
    pub named: Named<Option<Value>>,
    /// Returns all names.
    pub names: Option<fn(&Web, Obj) -> Vec<String>>,
    /// Changes the value at an index.
    pub set_item: Set<u32>,
    /// Changes the value for a name.
    pub set_named: Option<SetNamed>,
    /// Removes a name.
    pub delete_named: Named<Result<()>>,
    /// Whether assigning to a name shadows it instead of failing.
    pub is_shadowable: bool,
}

impl Rules {
    /// Rules that do nothing.
    pub const NONE: Rules = Rules {
        item: None,
        count: None,
        named: None,
        names: None,
        set_item: None,
        set_named: None,
        delete_named: None,
        is_shadowable: false,
    };
}

/// Returns the head and rules of an object, if it has some.
fn rules(object: &Obj) -> Option<(&Head, &'static Rules)> {
    let head = head(object)?;
    Some((head, head.rules.get()?))
}

/// Returns the text of a key that can be a name.
fn name_of(key: Key) -> Option<String> {
    if let Some(index) = key.as_index() {
        return Some(index.to_string());
    }
    key.as_atom().map(|atom| atom.to_string())
}

/// Returns the attributes of a property by name.
fn named_attributes(rules: &Rules, interface: Interface) -> Attributes {
    Attributes::CONFIGURABLE
        .set(
            Attributes::WRITABLE,
            rules.set_named.is_some() || rules.is_shadowable,
        )
        .set(Attributes::ENUMERABLE, !interface.hides_names())
}

/// Reports whether an object or its prototypes have a property that hides one
/// by name.
fn is_hidden(web: &Web, object: Obj, key: Key) -> Result<bool> {
    if web.own_ordinary(object, key).is_some() {
        return Ok(true);
    }
    let mut next = object.proto();
    while let Some(proto) = next {
        if web.own_ordinary(proto, key).is_some() {
            return Ok(true);
        }
        next = proto.proto();
    }
    Ok(false)
}

/// Returns the property by name an object shows for a key.
fn visible(web: &Web, object: Obj, key: Key) -> Result<Option<Property>> {
    let Some((head, rules)) = rules(&object) else {
        return Ok(None);
    };
    let (Some(named), Some(name)) = (rules.named, name_of(key)) else {
        return Ok(None);
    };
    let interface = head.interface.get();
    if !interface.overrides() && is_hidden(web, object, key)? {
        return Ok(None);
    }
    Ok(named(web, object, &name).map(|value| Property {
        value,
        attributes: named_attributes(rules, interface),
    }))
}

/// Returns a property of an object.
///
/// # Errors
///
/// Fails when the functions behind it do.
pub fn own(web: &Web, object: Obj, key: Key) -> Result<Option<Property>> {
    if let Some(own) = crate::origin::own(web, object, key) {
        return own.map(Some);
    }
    let Some((head, rules)) = rules(&object) else {
        return Ok(web.own_ordinary(object, key));
    };
    if let (Some(index), Some(item)) = (key.as_index(), rules.item) {
        let found = item(web, object, index).map(|value| Property {
            value,
            attributes: Attributes::CONFIGURABLE
                .with(Attributes::ENUMERABLE)
                .set(Attributes::WRITABLE, rules.set_item.is_some()),
        });
        if found.is_some() || rules.named.is_none() {
            return Ok(found);
        }
    }
    if head.interface.get().overrides()
        && let Some(found) = visible(web, object, key)?
    {
        return Ok(Some(found));
    }
    if let Some(found) = web.own_ordinary(object, key) {
        return Ok(Some(found));
    }
    visible(web, object, key)
}

/// Assigns to a property. Returns whether it is one of the page's.
///
/// # Errors
///
/// Fails when the functions behind it do.
pub fn set(web: &Web, object: Obj, key: Key, value: Value) -> Result<bool> {
    if let Some(own) = crate::origin::own(web, object, key) {
        return match own?.setter() {
            Some(_) => Ok(false),
            None => Err(crate::origin::fail_access(web)),
        };
    }
    let Some((_, rules)) = rules(&object) else {
        return Ok(false);
    };
    if let (Some(index), Some(set)) = (key.as_index(), rules.set_item) {
        web.with_reactions(|| set(web, object, index, value))?;
        return Ok(true);
    }
    if let (Some(set), Some(name)) = (rules.set_named, name_of(key)) {
        set(web, object, &name, value)?;
        return Ok(true);
    }
    Ok(false)
}

/// Defines a property. Returns whether that was possible.
///
/// # Errors
///
/// Fails when the functions behind it do.
pub fn define(web: &Web, object: Obj, key: Key, wanted: Descriptor) -> Result<bool> {
    if crate::origin::behind(&object).is_some() {
        return Err(crate::origin::fail_access(web));
    }
    let Some((head, rules)) = rules(&object) else {
        return web.define_ordinary(object, key, wanted);
    };
    if let (Some(index), Some(_)) = (key.as_index(), rules.item) {
        let (Some(set), Some(value)) = (rules.set_item, wanted.value) else {
            return Ok(false);
        };
        web.with_reactions(|| set(web, object, index, value))?;
        return Ok(true);
    }
    if let (Some(_), Some(name)) = (rules.named, name_of(key))
        && !crate::object::is_a(object, crate::web::WINDOW)
    {
        let overrides = head.interface.get().overrides();
        if overrides || web.own_ordinary(object, key).is_none() {
            if let Some(set) = rules.set_named {
                let Some(value) = wanted.value else {
                    return Ok(false);
                };
                set(web, object, &name, value)?;
                return Ok(true);
            }
            if visible(web, object, key)?.is_some() {
                return Ok(false);
            }
        }
    }
    web.define_ordinary(object, key, wanted)
}

/// Deletes a property. Returns whether that was possible.
///
/// # Errors
///
/// Fails when the functions behind it do.
pub fn delete(web: &Web, object: Obj, key: Key) -> Result<bool> {
    if crate::origin::behind(&object).is_some() {
        return Err(crate::origin::fail_access(web));
    }
    let Some((_, rules)) = rules(&object) else {
        return Ok(web.delete_ordinary(object, key));
    };
    if let (Some(index), Some(item)) = (key.as_index(), rules.item) {
        return Ok(item(web, object, index).is_none());
    }
    if visible(web, object, key)?.is_some() {
        let (Some(delete), Some(name)) = (rules.delete_named, name_of(key)) else {
            return Ok(false);
        };
        delete(web, object, &name)?;
        return Ok(true);
    }
    Ok(web.delete_ordinary(object, key))
}

/// Adds the keys of properties that come from the page.
///
/// # Errors
///
/// Never fails so far.
pub fn keys(web: &Web, object: Obj, keys: &mut List<'_, Key>) -> Result<()> {
    if crate::origin::behind(&object).is_some() {
        crate::origin::keys(web, object, keys);
        return Ok(());
    }
    let Some((head, rules)) = rules(&object) else {
        return Ok(());
    };
    if let (Some(count), Some(_)) = (rules.count, rules.item) {
        for index in 0..count(web, object) {
            keys.push(Key::index(index));
        }
    }
    if let Some(names) = rules.names {
        let overrides = head.interface.get().overrides();
        for name in names(web, object) {
            let key = web.key_from(&name);
            if overrides || !is_hidden(web, object, key)? {
                keys.push(key);
            }
        }
    }
    Ok(())
}

/// Fails because an index is not there.
#[cold]
pub fn fail_index(web: &Web) -> js::value::Thrown {
    web.fail_dom("IndexSizeError", "The index is not in the allowed range")
}

/// Fails because an object cannot be changed.
#[cold]
pub fn fail_fixed(web: &Web) -> js::value::Thrown {
    web.fail(ErrorKind::Type, "The object cannot be changed")
}
