//! The lengths of drawings as programs see them: the place and the size of
//! `svg` elements.

use crate::bind::{Class, both, call};
use crate::form::attribute;
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use dom::{Atom, Namespace, NodeRef};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Thrown, Value};
use layout::tree::Page;

/// The units a program can choose, from the number 1 on, with how many pixels
/// one is. Those that depend on the element have none.
const UNITS: [(&str, Option<f64>); 10] = [
    ("", Some(1.0)),
    ("%", None),
    ("em", None),
    ("ex", None),
    ("px", Some(1.0)),
    ("cm", Some(96.0 / 2.54)),
    ("mm", Some(96.0 / 25.4)),
    ("in", Some(96.0)),
    ("pt", Some(4.0 / 3.0)),
    ("pc", Some(16.0)),
];
/// The unit with a number of its own that programs cannot choose.
const ROOT: &str = "rem";

/// The data of an `SVGAnimatedLength` or `SVGLength`.
struct Length {
    /// The element.
    node: NodeRef,
    /// The attribute.
    name: &'static str,
    /// Whether programs cannot change it.
    is_fixed: bool,
}

unsafe impl Trace for Length {
    fn trace(&self, marker: &mut Marker) {
        self.node.trace(marker);
    }
}

/// A number with a unit.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Amount {
    /// The number.
    number: f64,
    /// The unit.
    unit: &'static str,
}

impl Amount {
    /// Reads a number with a unit.
    fn read(text: &str) -> Option<Amount> {
        let text = text.trim_matches(|own: char| own.is_ascii_whitespace());
        let units = UNITS.iter().skip(1).map(|own| own.0);
        let found = [ROOT].into_iter().chain(units).find_map(|unit| {
            let at = text.len().checked_sub(unit.len())?;
            let is_there = text.get(at..)?.eq_ignore_ascii_case(unit);
            is_there.then_some((&text[..at], unit))
        });
        let (number, unit) = found.unwrap_or((text, ""));
        let is_plain = |own: char| own.is_ascii_digit() || "+-.eE".contains(own);
        let number = number.chars().all(is_plain).then_some(number)?;
        let number = number.parse().ok().filter(|own: &f64| own.is_finite())?;
        Some(Amount { number, unit })
    }

    /// Returns the number programs know the unit by.
    fn kind(self) -> u32 {
        let found = UNITS.iter().position(|own| own.0 == self.unit);
        found.map_or(0, |at| at as u32 + 1)
    }

    /// Returns it as text, with six digits that count.
    fn text(self) -> String {
        let size = self.number.abs();
        let whole = if size > 0.0 {
            size.log10().floor() as i32
        } else {
            0
        };
        let digits = (5 - whole).clamp(0, 40) as usize;
        let mut text = format!("{:.digits$}", self.number);
        if text.contains('.') {
            text.truncate(text.trim_end_matches('0').trim_end_matches('.').len());
        }
        text + self.unit
    }
}

impl Length {
    /// Returns what the attribute says, or what it is without one.
    fn amount(&self) -> Amount {
        let given = attribute(self.node, Atom::new(self.name));
        let usual = match self.name {
            "width" | "height" => Amount {
                number: 100.0,
                unit: "%",
            },
            _ => Amount {
                number: 0.0,
                unit: "",
            },
        };
        given
            .and_then(|given| Amount::read(&given))
            .unwrap_or(usual)
    }

    /// Returns how many pixels one of a unit is.
    fn scale(&self, web: &Web, unit: &str) -> f64 {
        if let Some((_, Some(scale))) = UNITS.iter().find(|own| own.0 == unit) {
            return *scale;
        }
        if unit == "%" {
            return self.whole(web) / 100.0;
        }
        let document = self.node.owner();
        let root = document.children().find(|node| node.as_element().is_some());
        let node = match unit {
            ROOT => root.unwrap_or(self.node),
            _ => self.node,
        };
        let size = web
            .scene(document)
            .map_or(16.0, |scene| scene.style(node).px(css::Property::FONT_SIZE));
        if unit == "ex" { size / 2.0 } else { size }
    }

    /// Returns what percentages are of: the size of the drawing around the
    /// element, or its own if there is none.
    fn whole(&self, web: &Web) -> f64 {
        let is_across = matches!(self.name, "x" | "width");
        let side = if is_across { "width" } else { "height" };
        let is_drawing = |node: &NodeRef| {
            node.as_element()
                .is_some_and(|own| own.namespace == Namespace::Svg && own.local.as_str() == "svg")
        };
        let around = std::iter::successors(self.node.parent(), |node| node.parent());
        let mut drawings: Vec<NodeRef> = around.filter(is_drawing).collect();
        let outer = drawings.pop();
        let measured = web
            .view_of(self.node.owner())
            .and_then(|(_, view)| {
                let number = view.first_spot(outer.unwrap_or(self.node))?;
                let size = view.spot(number).fragment.content_box().size;
                Some(if is_across { size.width } else { size.height }.to_f64())
            })
            .unwrap_or(0.0);
        let boxes = outer.into_iter().chain(drawings.into_iter().rev());
        boxes.fold(measured, |whole, node| {
            let view = attribute(node, Atom::new("viewBox")).and_then(|own| {
                let split = |own: char| own == ',' || own.is_ascii_whitespace();
                let mut parts = own.split(split).filter(|own| !own.is_empty());
                let own = parts.nth(if is_across { 2 } else { 3 })?;
                own.parse().ok().filter(|own: &f64| *own > 0.0)
            });
            if let Some(view) = view {
                return view;
            }
            if Some(node) == outer {
                return whole;
            }
            let own = Length {
                node,
                name: side,
                is_fixed: true,
            }
            .amount();
            match own.unit {
                "%" => own.number * whole / 100.0,
                unit => own.number * self.scale(web, unit),
            }
        })
    }

    /// Changes the attribute.
    fn put(&self, web: &Web, amount: Amount) {
        web.set_attribute(self.node, Atom::new(self.name), &amount.text());
    }

    /// Changes the attribute to a number of pixels in a unit.
    fn put_pixels(&self, web: &Web, pixels: f64, unit: &'static str) {
        let scale = self.scale(web, unit);
        let number = if scale > 0.0 { pixels / scale } else { 0.0 };
        self.put(web, Amount { number, unit });
    }
}

/// Returns the data of a length.
fn length(this: &Obj) -> &Length {
    data::<Length>(this).expect("the interface was checked")
}

/// Returns the data of a length that programs change.
///
/// # Errors
///
/// Fails if they cannot.
fn open<'o>(web: &Web, this: &'o Obj) -> Result<&'o Length> {
    let own = length(this);
    if own.is_fixed {
        let message = "This object is read-only.";
        return Err(web.fail_dom("NoModificationAllowedError", message));
    }
    Ok(own)
}

/// Returns the unit a program knows by a number.
///
/// # Errors
///
/// Fails if there is none, for which `what` says what was tried.
fn unit(web: &Web, number: Value, what: &str) -> Result<&'static str> {
    let number = number.as_number().unwrap_or(0.0);
    let found = UNITS.get((number as usize).wrapping_sub(1));
    let failed = || -> Thrown {
        let message = format!("Cannot {what} unknown or invalid units ({number}).");
        web.fail_dom("NotSupportedError", &message)
    };
    found.map(|own| own.0).ok_or_else(failed)
}

/// Returns the length an element has under a name.
fn own_length(web: &Web, this: Obj, name: &'static str) -> Result {
    web.kept(this, name, || {
        let made = Length {
            node: web.node(this),
            name,
            is_fixed: true,
        };
        Ok(web.new_platform(Interface::named("SVGAnimatedLength"), made))
    })
}

/// Returns one of the two lengths of an `SVGAnimatedLength`.
fn part(web: &Web, this: Obj, name: &'static str) -> Result {
    web.kept(this, name, || {
        let own = length(&this);
        let made = Length {
            node: own.node,
            name: own.name,
            is_fixed: name == "animVal",
        };
        Ok(web.new_platform(Interface::named("SVGLength"), made))
    })
}

/// The data of the `SVGAnimatedString` for the address of a link.
struct Address(NodeRef);

unsafe impl Trace for Address {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns the element an `SVGAnimatedString` is for.
fn linking(this: &Obj) -> NodeRef {
    data::<Address>(this).expect("the interface was checked").0
}

/// Returns the text of an address: of `href`, or else of `xlink:href`.
fn read_address(web: &Web, this: Obj) -> Result {
    let node = linking(&this);
    let element = node.as_element();
    let found = element.and_then(|element| {
        element
            .attribute(dom::name::href)
            .or_else(|| element.attribute_ns(Namespace::XLink, dom::name::href))
    });
    Ok(web.text(found.as_deref().unwrap_or_default()))
}

/// Changes the address: `xlink:href` if that alone is there, else `href`.
fn write_address(web: &Web, this: Obj, args: &[Value]) -> Result {
    let node = linking(&this);
    let value = web.string(args[0]);
    let old = crate::element::find_attribute(node, "xlink:href");
    match old.filter(|_| attribute(node, dom::name::href).is_none()) {
        Some(known) => web.put_attribute(
            node,
            dom::Attribute {
                value: value.into(),
                ..known
            },
        ),
        None => web.set_attribute(node, dom::name::href, &value),
    }
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "SVGAElement",
        &[call("href", |web, this, _| {
            web.kept(this, "href", || {
                let made = Address(web.node(this));
                Ok(web.new_platform(Interface::named("SVGAnimatedString"), made))
            })
        })],
    ),
    (
        "SVGAnimatedString",
        &[
            both(
                "baseVal",
                |web, this, _| read_address(web, this),
                write_address,
            ),
            call("animVal", |web, this, _| read_address(web, this)),
        ],
    ),
    (
        "SVGSVGElement",
        &[
            call("x", |web, this, _| own_length(web, this, "x")),
            call("y", |web, this, _| own_length(web, this, "y")),
            call("width", |web, this, _| own_length(web, this, "width")),
            call("height", |web, this, _| own_length(web, this, "height")),
        ],
    ),
    (
        "SVGAnimatedLength",
        &[
            call("baseVal", |web, this, _| part(web, this, "baseVal")),
            call("animVal", |web, this, _| part(web, this, "animVal")),
        ],
    ),
    (
        "SVGLength",
        &[
            call("unitType", |_, this, _| {
                Ok(length(&this).amount().kind().into())
            }),
            both(
                "value",
                |web, this, _| {
                    let own = length(&this);
                    let amount = own.amount();
                    let pixels = amount.number * own.scale(web, amount.unit);
                    Ok(f64::from(pixels as f32).into())
                },
                |web, this, args| {
                    let own = open(web, &this)?;
                    let pixels = args[0].as_number().unwrap_or(0.0);
                    own.put_pixels(web, pixels, own.amount().unit);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "valueInSpecifiedUnits",
                |_, this, _| Ok(f64::from(length(&this).amount().number as f32).into()),
                |web, this, args| {
                    let own = open(web, &this)?;
                    let number = args[0].as_number().unwrap_or(0.0);
                    let unit = own.amount().unit;
                    own.put(web, Amount { number, unit });
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "valueAsString",
                |web, this, _| Ok(web.text(&length(&this).amount().text())),
                |web, this, args| {
                    let own = open(web, &this)?;
                    let text = web.string(args[0]);
                    let Some(amount) = Amount::read(&text) else {
                        let message = format!("The value provided ('{text}') is invalid.");
                        return Err(web.fail_dom("SyntaxError", &message));
                    };
                    own.put(web, amount);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("newValueSpecifiedUnits", |web, this, args| {
                let own = open(web, &this)?;
                let unit = unit(web, args[0], "set value with")?;
                let number = args[1].as_number().unwrap_or(0.0);
                own.put(web, Amount { number, unit });
                Ok(Value::UNDEFINED)
            }),
            call("convertToSpecifiedUnits", |web, this, args| {
                let own = open(web, &this)?;
                let unit = unit(web, args[0], "convert to")?;
                let amount = own.amount();
                let pixels = amount.number * own.scale(web, amount.unit);
                own.put_pixels(web, pixels, unit);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::Amount;

    /// Lengths are read and written as Chrome does it.
    #[test]
    fn amounts() {
        let again = |text: &str| Amount::read(text).map(|own| (own.kind(), own.text()));
        let is = |text: &str, kind: u32, shown: &str| {
            assert_eq!(again(text), Some((kind, shown.to_owned())), "{text}");
        };
        is(" 320 ", 1, "320");
        is("50%", 2, "50%");
        is("2EM", 3, "2em");
        is("1rem", 0, "1rem");
        is("2.6458333cm", 6, "2.64583cm");
        is("1e2px", 5, "100px");
        for text in ["", "nope", "1 2", "inf", "é", "%", "calc(1px)"] {
            assert_eq!(again(text), None, "{text}");
        }
    }
}
