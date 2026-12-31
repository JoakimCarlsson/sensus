//! Attributes of interfaces that show content attributes.

use crate::idl::{Member, Reader, Reflection, tag};
use crate::node::root;
use crate::web::Web;
use dom::{Atom, NodeRef, Tree, name};
use js::object::Obj;
use js::value::{Result, Value};

/// Marks a getter that reflects. Never called itself.
pub const GET: usize = 1;
/// Marks a setter that reflects. Never called itself.
pub const SET: usize = 2;
/// Marks a stringifier that reflects. Never called itself.
pub const STRINGIFY: usize = 3;

/// Attributes with a few known values: the interface or nothing for all, the
/// name, the values with what they are shown as after `=`, the value for a
/// missing attribute and that for an unknown value; `-` stands for `null`.
const ENUMERATED: &[(&str, &str, &str, &str, &str)] = &[
    (
        "",
        "crossOrigin",
        "anonymous use-credentials =anonymous",
        "-",
        "anonymous",
    ),
    ("", "referrerPolicy", REFERRER, "", ""),
    ("", "fetchPriority", "high low auto", "auto", "auto"),
    ("", "dir", "ltr rtl auto", "", ""),
    (
        "",
        "autocapitalize",
        "off=none none on=sentences sentences words characters",
        "",
        "sentences",
    ),
    (
        "",
        "inputMode",
        "none text tel url email numeric decimal search",
        "",
        "",
    ),
    (
        "",
        "enterKeyHint",
        "enter done go next previous search send",
        "",
        "",
    ),
    ("", "loading", "lazy eager", "eager", "eager"),
    ("", "decoding", "sync async auto", "auto", "auto"),
    (
        "",
        "preload",
        "none metadata auto =auto",
        "metadata",
        "metadata",
    ),
    (
        "",
        "popoverTargetAction",
        "toggle show hide",
        "toggle",
        "toggle",
    ),
    ("", "formMethod", "get post dialog", "", "get"),
    ("", "formEnctype", ENCODINGS, "", FORM),
    ("HTMLFormElement", "method", "get post dialog", "get", "get"),
    ("HTMLFormElement", "enctype", ENCODINGS, FORM, FORM),
    ("HTMLFormElement", "encoding", ENCODINGS, FORM, FORM),
    ("HTMLFormElement", "autocomplete", "on off", "on", "on"),
    ("HTMLInputElement", "type", INPUTS, "text", "text"),
    (
        "HTMLButtonElement",
        "type",
        "submit reset button",
        "submit",
        "submit",
    ),
    (
        "HTMLLinkElement",
        "as",
        "fetch audio document embed font image manifest object report script sharedworker style track video worker xslt",
        "",
        "",
    ),
    (
        "HTMLTableCellElement",
        "scope",
        "row col rowgroup colgroup",
        "",
        "",
    ),
    (
        "HTMLTrackElement",
        "kind",
        "subtitles captions descriptions chapters metadata",
        "subtitles",
        "metadata",
    ),
    (
        "HTMLMarqueeElement",
        "behavior",
        "scroll slide alternate",
        "scroll",
        "scroll",
    ),
    (
        "HTMLMarqueeElement",
        "direction",
        "up right down left",
        "left",
        "left",
    ),
    (
        "HTMLTemplateElement",
        "shadowRootMode",
        "open closed",
        "",
        "",
    ),
    (
        "",
        "colorSpace",
        "limited-srgb display-p3",
        "limited-srgb",
        "limited-srgb",
    ),
];
/// Known referrer policies.
const REFERRER: &str = "no-referrer no-referrer-when-downgrade same-origin origin strict-origin \
                        origin-when-cross-origin strict-origin-when-cross-origin unsafe-url";
/// The usual encoding of forms.
const FORM: &str = "application/x-www-form-urlencoded";
/// Known encodings of forms.
const ENCODINGS: &str = "application/x-www-form-urlencoded multipart/form-data text/plain";
/// Known kinds of controls.
const INPUTS: &str = "hidden text search tel url email password date month week time \
                      datetime-local number range color checkbox radio file submit image reset \
                      button";

/// Returns what an enumerated attribute shows.
///
/// The outer option says whether the attribute is enumerated at all; the inner
/// one is empty for `null`.
pub fn enumerated(this: Obj, name: &str, value: Option<&str>) -> Option<Option<String>> {
    let interface = crate::object::head(&this)?.interface.get();
    let found = ENUMERATED.iter().find(|(owner, known, ..)| {
        *known == name && (owner.is_empty() || *owner == interface.name())
    })?;
    let (_, _, values, missing, invalid) = found;
    let shown: &str = match value {
        None => missing,
        Some(value) => {
            let mut known = values.split_ascii_whitespace();
            let found = known.find_map(|known| {
                let (from, to) = known.split_once('=').unwrap_or((known, known));
                from.eq_ignore_ascii_case(value).then_some(to)
            });
            found.unwrap_or(invalid)
        }
    };
    Some((shown != "-").then(|| shown.to_owned()))
}

/// Reads an integer at the start of a text.
pub fn parse_integer(text: &str) -> Option<i64> {
    let text = text.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let (sign, digits) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let end = digits
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let number = digits[..end].parse::<i64>().unwrap_or(i64::MAX);
    Some(sign * number)
}

/// Reads a floating point number at the start of a text.
pub fn parse_double(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let bytes = text.as_bytes();
    let digits = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        at
    };
    let start = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    let mut end = digits(start);
    let mut has_digits = end > start;
    if bytes.get(end) == Some(&b'.') {
        let after = digits(end + 1);
        has_digits |= after > end + 1;
        let has_exponent = end > start && matches!(bytes.get(end + 1), Some(b'e' | b'E'));
        if after > end + 1 || has_exponent {
            end = after;
        }
    }
    if !has_digits {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'-' | b'+')));
        let after = digits(end + 1 + sign);
        if after > end + 1 + sign {
            end = after;
        }
    }
    text[..end]
        .parse()
        .ok()
        .filter(|number: &f64| number.is_finite())
}

/// Adds what the interface definitions leave out: the size of an `input` is a
/// positive number that is 20 unless the element says otherwise.
fn amend(reflection: &mut Reflection, node: NodeRef) {
    if reflection.name == "size" && node.is_html(name::input) {
        reflection.kind = 4;
        reflection.default = Some(20.0);
    }
}

/// Returns the number an attribute shows.
fn number(reflection: &Reflection, value: Option<&str>, kind: u8) -> Value {
    let fallback = reflection.default.unwrap_or(match reflection.kind {
        4 | 5 => 1.0,
        3 if kind == 7 => -1.0,
        _ => 0.0,
    });
    if kind >= tag::FLOAT {
        let found = value.and_then(parse_double);
        let found = found.filter(|number| reflection.kind != 4 || *number > 0.0);
        return Value::number(found.unwrap_or(fallback));
    }
    let Some(found) = value.and_then(parse_integer) else {
        return Value::number(fallback);
    };
    let (low, high) = reflection.range;
    if !low.is_nan() {
        if found < 0 {
            return Value::number(fallback);
        }
        return Value::number((found as f64).clamp(low, high));
    }
    let lowest = match (reflection.kind, kind) {
        (4 | 5, _) => 1,
        (3, _) => 0,
        (_, 7) => i64::from(i32::MIN),
        _ => 0,
    };
    if found < lowest || found > i64::from(i32::MAX) {
        return Value::number(fallback);
    }
    Value::number(found as f64)
}

/// Returns the elements a list of names in an attribute stands for.
fn elements_by_id(node: NodeRef, value: &str) -> Vec<NodeRef> {
    let top = root(node);
    let mut found = Vec::new();
    for wanted in value.split_ascii_whitespace() {
        let mut nodes = top.descendants();
        let element = nodes.find(|node| {
            node.as_element()
                .is_some_and(|element| element.id() == *wanted)
        });
        found.extend(element);
    }
    found
}

/// Reports whether an element may be shown to programs that look at another.
fn is_in_reach(node: NodeRef, target: NodeRef) -> bool {
    let mut top = root(node);
    loop {
        if root(target) == top {
            return true;
        }
        match top.as_shadow() {
            Some(shadow) => top = root(shadow.host),
            None => return false,
        }
    }
}

/// Returns the elements an attribute links to.
pub fn linked(node: NodeRef, local: Atom) -> Option<Vec<NodeRef>> {
    let element = node.as_element()?;
    if let Some(info) = crate::info::info(node) {
        let linked = info.linked.borrow();
        if let Some((_, nodes)) = linked.iter().find(|(known, _)| *known == local) {
            let nodes = nodes.iter().copied();
            return Some(nodes.filter(|target| is_in_reach(node, *target)).collect());
        }
    }
    let value = element.attribute(local)?.to_string();
    Some(elements_by_id(node, &value))
}

/// Links an attribute to elements.
fn link(web: &Web, node: NodeRef, local: Atom, targets: Option<Vec<NodeRef>>) {
    match targets {
        Some(targets) => {
            web.set_attribute(node, local, "");
            let info = web.info(node);
            let mut linked = info.linked.borrow_mut();
            linked.retain(|(known, _)| *known != local);
            linked.push((local, targets));
        }
        None => {
            web.drop_attribute(node, dom::Namespace::None, local);
            if let Some(info) = crate::info::info(node) {
                info.linked
                    .borrow_mut()
                    .retain(|(known, _)| *known != local);
            }
        }
    }
}

/// Returns the type behind marks for conversion.
fn plain_type(reader: &mut Reader) -> u8 {
    loop {
        let kind = reader.byte();
        if !(tag::CLAMP..=tag::SHARED).contains(&kind) {
            return kind;
        }
    }
}

/// Returns what an attribute shows.
///
/// # Errors
///
/// Fails when an object cannot be made.
pub fn get(web: &Web, this: Obj, member: Member) -> Result {
    let mut reflection = member.reflection();
    let Some(node) = web.as_node(this.into()) else {
        let head = crate::object::head(&this).expect("the interface was checked");
        return Ok(head.kept(member.name()).unwrap_or(Value::NULL));
    };
    amend(&mut reflection, node);
    let element = node.as_element().expect("only elements reflect");
    let local = Atom::new(reflection.name);
    let value = element.attribute(local);
    let mut reader = reflection.value;
    let kind = plain_type(&mut reader);
    match kind {
        tag::BOOLEAN => Ok(value.is_some().into()),
        tag::STRING | tag::USV_STRING | tag::BYTE_STRING => {
            let value = value.map(|value| value.to_string());
            if let Some(shown) = enumerated(this, member.name(), value.as_deref()) {
                return Ok(web.optional(shown.as_deref()));
            }
            let value = value.unwrap_or_default();
            if reflection.kind == 2 {
                if !element.has_attribute(local) {
                    return Ok(web.text(""));
                }
                return Ok(match web.resolve_url(node.owner(), &value) {
                    Some(url) => web.text(&url.to_string()),
                    None => web.text(&value),
                });
            }
            Ok(web.text(&value))
        }
        tag::BYTE..=tag::UNRESTRICTED_DOUBLE => Ok(number(&reflection, value.as_deref(), kind)),
        tag::NULLABLE => match plain_type(&mut reader) {
            tag::INTERFACE => {
                drop(value);
                let nodes = linked(node, local).unwrap_or_default();
                Ok(web.wrap_or_null(nodes.first().copied()))
            }
            tag::FROZEN => {
                drop(value);
                let Some(nodes) = linked(node, local) else {
                    return Ok(Value::NULL);
                };
                show_linked(web, this, member.name(), &nodes)
            }
            tag::BOOLEAN => Ok(value.is_some().into()),
            _ => {
                let value = value.map(|value| value.to_string());
                match enumerated(this, member.name(), value.as_deref()) {
                    Some(shown) => Ok(web.optional(shown.as_deref())),
                    None => Ok(web.optional(value.as_deref())),
                }
            }
        },
        tag::INTERFACE => {
            drop(value);
            crate::tokens::list_for(web, this, member.name(), local)
        }
        _ => Ok(Value::UNDEFINED),
    }
}

/// Returns linked elements as an array that stays the same while they do.
fn show_linked(web: &Web, this: Obj, name: &'static str, nodes: &[NodeRef]) -> Result {
    let head = crate::object::head(&this).expect("the interface was checked");
    if let Some(known) = head.kept(name).and_then(Value::as_object) {
        let same = known.dense().len() == nodes.len()
            && known
                .dense()
                .iter()
                .zip(nodes)
                .all(|(known, node)| web.as_node(*known) == Some(*node));
        if same {
            return Ok(known.into());
        }
    }
    let list = web.new_array(&[]);
    for node in nodes {
        web.push(list, web.wrap(*node));
    }
    web.freeze(list);
    head.keep(name, list.into());
    Ok(list.into())
}

/// Changes what an attribute shows.
///
/// # Errors
///
/// Fails when the value is out of range.
pub fn set(web: &Web, this: Obj, member: Member, value: Value) -> Result {
    let mut reflection = member.reflection();
    let Some(node) = web.as_node(this.into()) else {
        let head = crate::object::head(&this).expect("the interface was checked");
        head.keep(member.name(), value);
        return Ok(Value::UNDEFINED);
    };
    amend(&mut reflection, node);
    let local = Atom::new(reflection.name);
    let mut reader = reflection.value;
    let mut kind = plain_type(&mut reader);
    if kind == tag::NULLABLE {
        kind = plain_type(&mut reader);
        if kind == tag::INTERFACE {
            let target = web.as_node(value).map(|node| vec![node]);
            link(web, node, local, target);
            return Ok(Value::UNDEFINED);
        }
        if kind == tag::FROZEN {
            let targets = value.as_object().map(|list| {
                let nodes = list.dense().iter();
                nodes.filter_map(|value| web.as_node(*value)).collect()
            });
            link(web, node, local, targets);
            return Ok(Value::UNDEFINED);
        }
        if value.is_nullish() {
            web.drop_attribute(node, dom::Namespace::None, local);
            return Ok(Value::UNDEFINED);
        }
    }
    let text = match kind {
        tag::BOOLEAN => {
            if value == Value::TRUE {
                web.set_attribute(node, local, "");
            } else {
                web.drop_attribute(node, dom::Namespace::None, local);
            }
            return Ok(Value::UNDEFINED);
        }
        tag::BYTE..=tag::UNRESTRICTED_DOUBLE => {
            let number = value.as_number().unwrap_or(0.0);
            let is_bad = match reflection.kind {
                3 => kind == 7 && number < 0.0,
                4 => number == 0.0 && kind != 7 && kind < tag::FLOAT,
                _ => false,
            };
            if is_bad {
                return Err(crate::exotic::fail_index(web));
            }
            if reflection.kind == 4 && kind >= tag::FLOAT && number <= 0.0 {
                return Ok(Value::UNDEFINED);
            }
            let is_unsigned = kind == 8;
            let limit = f64::from(i32::MAX);
            let least = if reflection.kind == 5 { 1.0 } else { 0.0 };
            let number = if is_unsigned && (number > limit || number < least) {
                reflection.default.unwrap_or(least)
            } else {
                number
            };
            web.to_str(Value::number(number))?.to_string()
        }
        _ => web.string(value),
    };
    web.set_attribute(node, local, &text);
    Ok(Value::UNDEFINED)
}
