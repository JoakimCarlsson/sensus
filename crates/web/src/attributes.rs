//! Attributes of elements that show a content attribute in a way of their own.

use crate::bind::{Class, both, call};
use crate::document::{body_of, info};
use crate::form::{attribute, owner_of};
use crate::reflect::{enumerated, parse_integer};
use crate::web::Web;
use dom::{Atom, NodeRef, name};
use js::object::Obj;
use js::value::{Result, Value};

/// Shows an attribute that has a few known values.
fn known(web: &Web, this: Obj, name: &str, local: Atom) -> Result {
    let value = attribute(web.node(this), local);
    let shown = enumerated(this, name, value.as_deref()).flatten();
    Ok(web.text(&shown.unwrap_or_default()))
}

/// Changes a content attribute to a text.
fn put(web: &Web, this: Obj, local: Atom, value: Value) -> Result {
    web.set_attribute(web.node(this), local, &web.string(value));
    Ok(Value::UNDEFINED)
}
/// Sets an attribute that a trusted value may be needed for.
fn put_checked(web: &Web, this: Obj, local: Atom, value: Value) -> Result {
    let node = web.node(this);
    let text = web.compliant_attribute(node, local.as_str(), "", value)?;
    web.set_attribute(node, local, &text);
    Ok(Value::UNDEFINED)
}

/// Shows an attribute that is an address, or that of the document if it is
/// missing.
fn address(web: &Web, this: Obj, local: Atom) -> Result {
    let node = web.node(this);
    let value = attribute(node, local).unwrap_or_default();
    if value.is_empty() {
        let url = info(node.owner()).map(|info| info.url.borrow().to_string());
        return Ok(web.text(&url.unwrap_or_default()));
    }
    let url = web.resolve_url(node.owner(), &value);
    Ok(web.text(&url.map_or(value, |url| url.to_string())))
}

/// Shows a colour of the page, which is an attribute of its body.
fn colour(web: &Web, this: Obj, local: Atom) -> Result {
    let body = body_of(web.node(this)).filter(|body| body.is_html(name::body));
    let value = body.and_then(|body| attribute(body, local));
    Ok(web.text(&value.unwrap_or_default()))
}

/// Changes a colour of the page.
fn set_colour(web: &Web, this: Obj, local: Atom, value: Value) -> Result {
    if let Some(body) = body_of(web.node(this)).filter(|body| body.is_html(name::body)) {
        web.set_attribute(body, local, &web.string(value));
    }
    Ok(Value::UNDEFINED)
}

/// Returns the kind of a button.
fn button_kind(node: NodeRef) -> &'static str {
    match crate::form::control_type(node).as_str() {
        "reset" => "reset",
        "button" => "button",
        _ => "submit",
    }
}

/// Returns `width` or `height` of a field: the size of a button with a
/// picture, and 0 for every other field.
fn input_side(web: &Web, this: Obj, local: Atom, position: usize) -> Result {
    if crate::form::control_type(web.node(this)) == "image" {
        return crate::picture::button_side(web, this, local, position);
    }
    Ok(Value::int(0))
}

/// Shows how fields are filled in, the way it is written in one style.
fn filling(web: &Web, this: Obj) -> Result {
    let value = attribute(web.node(this), name::autocomplete).unwrap_or_default();
    let words: Vec<String> = value
        .split_ascii_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let mut rest = &words[..];
    let Some(last) = rest.last() else {
        return Ok(web.text(""));
    };
    if rest.len() == 1 && (last == "on" || last == "off") {
        return Ok(web.text(last));
    }
    const PLAIN: &str = " name honorific-prefix given-name additional-name family-name \
         honorific-suffix nickname username new-password current-password one-time-code \
         organization-title organization street-address address-line1 address-line2 address-line3 \
         address-level4 address-level3 address-level2 address-level1 country country-name \
         postal-code cc-name cc-given-name cc-additional-name cc-family-name cc-number cc-exp \
         cc-exp-month cc-exp-year cc-csc cc-type transaction-currency transaction-amount language \
         bday bday-day bday-month bday-year sex url photo ";
    const CONTACT: &str = " tel tel-country-code tel-national tel-area-code tel-local \
         tel-local-prefix tel-local-suffix tel-extension email impp ";
    let has_key = last == "webauthn";
    if has_key {
        rest = &rest[..rest.len() - 1];
    }
    let Some((field, mut before)) = rest.split_last() else {
        return Ok(web.text(""));
    };
    let wanted = format!(" {field} ");
    let is_contact = CONTACT.contains(&wanted);
    if !is_contact && !PLAIN.contains(&wanted) {
        return Ok(web.text(""));
    }
    if is_contact
        && let Some((way, rest)) = before.split_last()
        && ["home", "work", "mobile", "fax", "pager"].contains(&way.as_str())
    {
        before = rest;
    }
    if let Some((group, rest)) = before.split_last()
        && ["shipping", "billing"].contains(&group.as_str())
    {
        before = rest;
    }
    let is_fine = match before {
        [] => true,
        [section] => section.starts_with("section-"),
        _ => false,
    };
    Ok(web.text(&if is_fine {
        words.join(" ")
    } else {
        String::new()
    }))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLElement",
        &[call("autocapitalize", |web, this, _| {
            let node = web.node(this);
            let is_control = [
                "input", "button", "select", "textarea", "output", "fieldset",
            ]
            .iter()
            .any(|local| node.is_html(Atom::new(local)));
            if is_control
                && attribute(node, Atom::new("autocapitalize")).is_none()
                && let Some(form) = owner_of(node)
            {
                return known(
                    web,
                    web.wrapper(form),
                    "autocapitalize",
                    Atom::new("autocapitalize"),
                );
            }
            known(web, this, "autocapitalize", Atom::new("autocapitalize"))
        })],
    ),
    (
        "HTMLFormElement",
        &[both(
            "action",
            |web, this, _| address(web, this, name::action),
            |web, this, args| put(web, this, name::action, args[0]),
        )],
    ),
    (
        "HTMLButtonElement HTMLInputElement",
        &[call("formAction", |web, this, _| {
            address(web, this, name::formaction)
        })],
    ),
    (
        "HTMLButtonElement",
        &[
            call("type", |web, this, _| {
                Ok(web.text(button_kind(web.node(this))))
            }),
            call("command", |web, this, _| {
                const COMMANDS: [&str; 6] = [
                    "toggle-popover",
                    "show-popover",
                    "hide-popover",
                    "close",
                    "request-close",
                    "show-modal",
                ];
                let value = attribute(web.node(this), Atom::new("command")).unwrap_or_default();
                let lower = value.to_ascii_lowercase();
                if value.starts_with("--") {
                    return Ok(web.text(&value));
                }
                let is_known = COMMANDS.contains(&lower.as_str());
                Ok(web.text(if is_known { &lower } else { "" }))
            }),
        ],
    ),
    (
        "HTMLInputElement HTMLSelectElement HTMLTextAreaElement",
        &[call("autocomplete", |web, this, _| filling(web, this))],
    ),
    (
        "HTMLInputElement",
        &[
            call("width", |web, this, _| {
                input_side(web, this, name::width, 2)
            }),
            call("height", |web, this, _| {
                input_side(web, this, name::height, 3)
            }),
        ],
    ),
    (
        "HTMLDialogElement",
        &[call("closedBy", |web, this, _| {
            let node = web.node(this);
            let value = attribute(node, Atom::new("closedby")).unwrap_or_default();
            let value = value.to_ascii_lowercase();
            let is_known = ["any", "closerequest", "none"].contains(&value.as_str());
            Ok(web.text(match is_known {
                true => &value,
                false if web.info(node).is_modal.get() => "closerequest",
                false => "none",
            }))
        })],
    ),
    (
        "HTMLIFrameElement",
        &[both(
            "srcdoc",
            |web, this, _| {
                let value = attribute(web.node(this), name::srcdoc);
                Ok(web.text(&value.unwrap_or_default()))
            },
            |web, this, args| put_checked(web, this, name::srcdoc, args[0]),
        )],
    ),
    (
        "HTMLScriptElement",
        &[
            both(
                "src",
                |web, this, _| {
                    let node = web.node(this);
                    let Some(value) = attribute(node, name::src) else {
                        return Ok(web.text(""));
                    };
                    let url = web.resolve_url(node.owner(), &value);
                    Ok(web.text(&url.map_or(value, |url| url.to_string())))
                },
                |web, this, args| put_checked(web, this, name::src, args[0]),
            ),
            both(
                "innerText",
                |web, this, _| Ok(web.text(&web.node(this).text_content())),
                |web, this, args| {
                    crate::html::set_script_text(web, web.node(this), args[0], "innerText")
                },
            ),
            both(
                "textContent",
                |web, this, _| Ok(web.text(&web.node(this).text_content())),
                |web, this, args| {
                    crate::html::set_script_text(web, web.node(this), args[0], "textContent")
                },
            ),
        ],
    ),
    (
        "HTMLTemplateElement",
        &[both(
            "shadowRootSlotAssignment",
            |web, this, _| {
                let local = Atom::new("shadowrootslotassignment");
                let value = attribute(web.node(this), local).unwrap_or_default();
                let is_manual = value.eq_ignore_ascii_case("manual");
                Ok(web.text(if is_manual { "manual" } else { "named" }))
            },
            |web, this, args| put(web, this, Atom::new("shadowrootslotassignment"), args[0]),
        )],
    ),
    (
        "HTMLMarqueeElement",
        &[
            both(
                "loop",
                |web, this, _| {
                    let value = attribute(web.node(this), Atom::new("loop"));
                    let number = value.and_then(|value| parse_integer(&value));
                    let number =
                        number.filter(|number| *number > 0 && *number <= i64::from(i32::MAX));
                    Ok(Value::int(number.unwrap_or(-1) as i32))
                },
                |web, this, args| {
                    let number = args[0].as_number().unwrap_or(0.0);
                    if number > 0.0 || number == -1.0 {
                        let node = web.node(this);
                        web.set_attribute(node, Atom::new("loop"), &number.to_string());
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("start", |_, _, _| Ok(Value::UNDEFINED)),
            call("stop", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
    (
        "Document",
        &[
            both(
                "fgColor",
                |web, this, _| colour(web, this, name::text),
                |web, this, args| set_colour(web, this, name::text, args[0]),
            ),
            both(
                "bgColor",
                |web, this, _| colour(web, this, name::bgcolor),
                |web, this, args| set_colour(web, this, name::bgcolor, args[0]),
            ),
            both(
                "linkColor",
                |web, this, _| colour(web, this, name::link),
                |web, this, args| set_colour(web, this, name::link, args[0]),
            ),
            both(
                "vlinkColor",
                |web, this, _| colour(web, this, Atom::new("vlink")),
                |web, this, args| set_colour(web, this, Atom::new("vlink"), args[0]),
            ),
            both(
                "alinkColor",
                |web, this, _| colour(web, this, Atom::new("alink")),
                |web, this, args| set_colour(web, this, Atom::new("alink"), args[0]),
            ),
            call("clear", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
    (
        "Document Window",
        &[
            call("captureEvents", |_, _, _| Ok(Value::UNDEFINED)),
            call("releaseEvents", |_, _, _| Ok(Value::UNDEFINED)),
        ],
    ),
];
