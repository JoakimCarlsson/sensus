//! `StylePropertyMap` and `StylePropertyMapReadOnly`.

use super::numeric::Tree;
use super::reify::{
    has_reference, has_unsupported_computed, is_global, is_list, is_opaque_shorthand, is_valid,
    known, layers, reify_text, reify_value,
};
use super::{OpaqueData, make, opaque_object, text_of, tree_of, type_error};
use crate::bind::{Class, call};
use crate::iterate::PAIR;
use crate::object::data;
use crate::web::Web;
use css::Property;
use css::block::{Block, LazyBlock, Target};
use css::parse::Context;
use css::value::Value as Css;
use dom::NodeRef;
use gc::{List, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use std::rc::Rc;

/// Where the declarations of a map are.
enum MapData {
    /// In the `style` attribute of an element.
    Inline(NodeRef),
    /// In a style rule.
    Rule(Obj),
    /// They are the values an element has.
    Computed(NodeRef),
}

unsafe impl Trace for MapData {
    fn trace(&self, marker: &mut Marker) {
        match self {
            MapData::Inline(node) | MapData::Computed(node) => node.trace(marker),
            MapData::Rule(rule) => rule.trace(marker),
        }
    }
}

/// Returns the data of a map.
fn map(object: &Obj) -> &MapData {
    data::<MapData>(object).expect("the interface was checked")
}

/// Returns the property with a name.
///
/// # Errors
///
/// Fails when there is none.
fn target_of(web: &Web, name: Value) -> Result<Target> {
    Target::find(&web.string(name)).ok_or_else(|| type_error(web, "Invalid property name"))
}

/// Returns the declarations of a map that is not computed.
fn block_of(web: &Web, own: &MapData) -> Option<Rc<LazyBlock>> {
    match own {
        MapData::Inline(node) => web.inline_block(*node),
        MapData::Rule(rule) => crate::cssom::rule_block(*rule),
        MapData::Computed(_) => None,
    }
}

/// Changes the declarations of a map. The function reports whether it changed
/// something.
///
/// # Errors
///
/// Fails when a reaction to the change does.
fn edit(web: &Web, own: &MapData, change: impl FnOnce(&mut Block) -> bool) -> Result<()> {
    web.with_reactions(|| -> Result {
        match own {
            MapData::Inline(node) => crate::cssom::edit_inline(web, *node, change),
            MapData::Rule(rule) => crate::cssom::edit_rule(web, *rule, change),
            MapData::Computed(_) => {}
        }
        Ok(Value::UNDEFINED)
    })?;
    Ok(())
}

/// The properties that take numbers but no percentages as numeric values.
const NUMBERS_ONLY: [&str; 1] = ["shape-image-threshold"];

/// Reports whether a value is one of a property that has no object for it.
fn is_unsupported_value(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|object| data::<OpaqueData>(&object).is_some_and(|own| own.property.is_some()))
}

/// Returns the values of a declared property.
fn declared<'w>(web: &'w Web, block: &LazyBlock, target: Target) -> List<'w, Value> {
    let mut all: List<'w, Value> = List::new(&web.heap);
    if let Target::Known(property) = target
        && property.is_shorthand()
    {
        let (text, pending) = {
            let block = block.get();
            let first = property.longhands().first();
            let pending = first.and_then(|first| match block.value(known(*first)) {
                Some(Css::Part(own, raw)) if *own == property => Some(raw.text.clone()),
                _ => None,
            });
            (block.get(target), pending)
        };
        let text = pending.unwrap_or(text);
        if !text.is_empty() {
            let made = reify_text(web, target, &text);
            all.push(made.into());
        }
        return all;
    }
    let value = block.get().value(target).cloned();
    if let Some(value) = value {
        for layer in layers(target, &value) {
            let made = reify_value(web, target, &layer, false);
            all.push(made.into());
        }
    }
    if all.len() > 1 && all.iter().any(is_unsupported_value) {
        let text = block.get().get(target);
        let mut whole: List<'w, Value> = List::new(&web.heap);
        whole.push(opaque_object(web, Some(target), &text, false).into());
        return whole;
    }
    all
}

/// Returns the computed values of a property of an element.
fn computed<'w>(web: &'w Web, node: NodeRef, target: Target) -> List<'w, Value> {
    let mut all: List<'w, Value> = List::new(&web.heap);
    if !crate::cssom::is_styled(web, node) {
        return all;
    }
    let style = web.style_of(node);
    match target {
        Target::Custom(name) => {
            if let Some(text) = style.custom.get(name) {
                let made = reify_text(web, target, &text);
                all.push(made.into());
            }
        }
        Target::Known(property) if property.is_shorthand() => {
            let text = shared_by_sides(&style, property)
                .unwrap_or_else(|| web.shown_value(node, None, target));
            if has_unsupported_computed(target, &text) {
                let made = opaque_object(web, Some(target), &text, false);
                all.push(made.into());
            } else if !text.is_empty() {
                let made = reify_text(web, target, &text);
                all.push(made.into());
            }
        }
        Target::Known(property) => {
            let value = style.get(property.physical(style.flow())).clone();
            let text = value.to_string();
            if has_unsupported_computed(target, &text) {
                let made = opaque_object(web, Some(target), &text, false);
                all.push(made.into());
                return all;
            }
            for layer in layers(target, &value) {
                let made = reify_value(web, target, &layer, true);
                all.push(made.into());
            }
        }
    }
    all
}

/// Returns the computed value that all sides of a shorthand for edges have, if
/// they have the same one. Unlike what is shown for them, its percentages are
/// not worked out.
fn shared_by_sides(style: &css::style::Style, property: Property) -> Option<String> {
    let name = property.name();
    if !(["margin", "padding", "inset"].iter()).any(|own| name.starts_with(own)) {
        return None;
    }
    let mut sides = property
        .longhands()
        .iter()
        .map(|side| style.get(side.physical(style.flow())).to_string());
    let first = sides.next()?;
    sides.all(|side| side == first).then_some(first)
}

/// Returns all values of a property of a map.
fn values<'w>(web: &'w Web, this: Obj, target: Target) -> List<'w, Value> {
    match map(&this) {
        MapData::Computed(node) => computed(web, *node, target),
        own => match block_of(web, own) {
            Some(block) => declared(web, &block, target),
            None => List::new(&web.heap),
        },
    }
}

/// Returns the names of the properties a map has, in the order they are gone
/// through.
fn names(web: &Web, this: Obj) -> Vec<&'static str> {
    match map(&this) {
        MapData::Computed(node) => {
            if !crate::cssom::is_styled(web, *node) {
                return Vec::new();
            }
            let mut names: Vec<&'static str> = Property::longs().map(Property::name).collect();
            names.sort_by_key(|name| (name.starts_with('-'), *name));
            let style = web.style_of(*node);
            names.extend(style.custom.names().into_iter().map(|name| name.as_str()));
            names
        }
        own => block_of(web, own).map_or_else(Vec::new, |block| {
            let block = block.get();
            block.list.iter().map(|each| each.target.name()).collect()
        }),
    }
}

/// Returns the text a value stands for when it is set.
///
/// # Errors
///
/// Fails when the property does not take it.
fn text_for(web: &Web, target: Target, value: Value) -> Result<String> {
    let refused = || type_error(web, "Invalid value for the property");
    let Some(object) = value.as_object() else {
        let text = web.string(value);
        return is_valid(target, &text).then_some(text).ok_or_else(refused);
    };
    let is_custom = matches!(target, Target::Custom(_));
    if let Some(own) = data::<OpaqueData>(&object)
        && !is_custom
        && own.property.is_some_and(|property| property != target)
    {
        return Err(refused());
    }
    let text = text_of(web, object);
    if is_opaque_shorthand(target) && tree_of(object).is_some() {
        return Err(refused());
    }
    if NUMBERS_ONLY.contains(&target.name()) && tree_of(object).is_some() && text.contains('%') {
        return Err(refused());
    }
    if !is_custom && let Some(Tree::Unit(_, unit)) = tree_of(object) {
        let wrapped = format!("calc({text})");
        if unit == "number" && !is_valid(target, &wrapped) {
            return Err(refused());
        }
        if is_valid(target, &text) {
            return Ok(text);
        }
        return is_valid(target, &wrapped)
            .then_some(wrapped)
            .ok_or_else(refused);
    }
    is_valid(target, &text).then_some(text).ok_or_else(refused)
}

/// Does `set`, or `append` if `is_append` is set.
///
/// # Errors
///
/// Fails when the property or a value is not valid.
fn set(web: &Web, this: Obj, args: &[Value], is_append: bool) -> Result {
    let target = target_of(web, args[0])?;
    let values = &args[1..];
    let takes_several = is_list(target);
    if is_append && values.is_empty() && takes_several {
        return Ok(Value::UNDEFINED);
    }
    if values.is_empty() || (is_append && !takes_several) || (values.len() > 1 && !takes_several) {
        return Err(type_error(web, "The property does not take these values"));
    }
    let mut texts = Vec::with_capacity(values.len() + 1);
    for value in values {
        let text = text_for(web, target, *value)?;
        let is_whole = is_global(text.trim()) || has_reference(&text);
        if is_whole && (is_append || values.len() > 1) {
            return Err(type_error(web, "The value cannot be part of a list"));
        }
        texts.push(text);
    }
    let own = map(&this);
    if is_append && let Some(block) = block_of(web, own) {
        let before = block.get().get(target);
        if !before.is_empty() {
            texts.insert(0, before);
        }
    }
    let text = css::preprocess(&texts.join(", ")).into_owned();
    if !is_valid(target, &text) {
        return Err(type_error(web, "Invalid value for the property"));
    }
    let base = match own {
        MapData::Inline(node) => web.base_url(node.owner()).to_string(),
        _ => web.base_url(web.document()).to_string(),
    };
    edit(web, own, |block| {
        let context = Context {
            base: &base,
            is_quirky: false,
        };
        block.set(target, &text, false, context)
    })?;
    Ok(Value::UNDEFINED)
}

/// Makes a map.
fn new_map(web: &Web, name: &str, own: MapData) -> Obj {
    make(web, None, name, own)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "StylePropertyMapReadOnly",
        &[
            call("get", |web, this, args| {
                let target = target_of(web, args[0])?;
                let all = values(web, this, target);
                Ok(all.first().copied().unwrap_or(Value::UNDEFINED))
            }),
            call("getAll", |web, this, args| {
                let target = target_of(web, args[0])?;
                let all = values(web, this, target);
                Ok(web.new_array(&all).into())
            }),
            call("has", |web, this, args| {
                let target = target_of(web, args[0])?;
                Ok((!values(web, this, target).is_empty()).into())
            }),
            call("size", |web, this, _| {
                Ok((names(web, this).len() as u32).into())
            }),
            call(PAIR, |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                let Some(name) = names(web, this).get(index).copied() else {
                    return Ok(Value::UNDEFINED);
                };
                let Some(target) = Target::find(name) else {
                    return Ok(Value::UNDEFINED);
                };
                let all = values(web, this, target);
                let mut pair: List<'_, Value> = List::new(&web.heap);
                pair.push(web.text(name));
                let all = web.new_array(&all);
                pair.push(all.into());
                Ok(web.new_array(&pair).into())
            }),
        ],
    ),
    (
        "StylePropertyMap",
        &[
            call("set", |web, this, args| set(web, this, args, false)),
            call("append", |web, this, args| set(web, this, args, true)),
            call("delete", |web, this, args| {
                let target = target_of(web, args[0])?;
                edit(web, map(&this), |block| block.remove(target))?;
                Ok(Value::UNDEFINED)
            }),
            call("clear", |web, this, _| {
                edit(web, map(&this), |block| {
                    let had = !block.list.is_empty();
                    block.list.clear();
                    had
                })?;
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "Element",
        &[call("computedStyleMap", |web, this, _| {
            web.kept(this, "computedStyleMap", || {
                let own = MapData::Computed(web.node(this));
                Ok(new_map(web, "StylePropertyMapReadOnly", own))
            })
        })],
    ),
    (
        "HTMLElement SVGElement MathMLElement",
        &[call("attributeStyleMap", |web, this, _| {
            web.kept(this, "attributeStyleMap", || {
                let own = MapData::Inline(web.node(this));
                Ok(new_map(web, "StylePropertyMap", own))
            })
        })],
    ),
    (
        "CSSStyleRule",
        &[call("styleMap", |web, this, _| {
            web.kept(this, "styleMap", || {
                Ok(new_map(web, "StylePropertyMap", MapData::Rule(this)))
            })
        })],
    ),
];
