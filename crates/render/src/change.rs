//! Filters that elements of SVG describe.

use crate::painter::Painter;
use crate::svg::{attribute, numbers};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::NodeRef;
use layout::effects;
use paint::{Area, Blend, Clip, Filter, Matrix, Rect, Surface};
use std::collections::HashMap;
use std::sync::Arc;

/// Returns how light a part of a color is.
fn to_light(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Returns the part of a color that is as light.
fn from_light(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// Changes the colors of a surface, whose parts go up to 1 and are not
/// multiplied by alpha.
fn each(surface: &mut Surface, is_light: bool, change: impl Fn([f32; 4]) -> [f32; 4]) {
    for pixel in &mut surface.pixels {
        let mut own = paint::unpremultiply(*pixel).map(|part| f32::from(part) / 255.0);
        if is_light {
            own[..3].iter_mut().for_each(|part| *part = to_light(*part));
        }
        let mut made = change(own).map(|part| part.clamp(0.0, 1.0));
        if is_light {
            made[..3]
                .iter_mut()
                .for_each(|part| *part = from_light(*part));
        }
        *pixel = paint::premultiply(made.map(|part| (part * 255.0 + 0.5) as u8));
    }
}

/// Returns the function of `feFuncR` and the like.
fn transfer(node: NodeRef) -> impl Fn(f32) -> f32 {
    let read = |name: &str, usual: f64| {
        attribute(node, name)
            .and_then(|own| numbers(&own).first().copied())
            .unwrap_or(usual) as f32
    };
    let kind = attribute(node, "type").unwrap_or_default();
    let table: Vec<f32> = numbers(&attribute(node, "tableValues").unwrap_or_default())
        .into_iter()
        .map(|own| own as f32)
        .collect();
    let (slope, intercept) = (read("slope", 1.0), read("intercept", 0.0));
    let (amplitude, exponent) = (read("amplitude", 1.0), read("exponent", 1.0));
    let offset = read("offset", 0.0);
    move |value: f32| match kind.as_str() {
        "linear" => slope * value + intercept,
        "gamma" => amplitude * value.powf(exponent) + offset,
        "table" if table.len() > 1 => {
            let place = value * (table.len() - 1) as f32;
            let at = (place as usize).min(table.len() - 2);
            table[at] + (table[at + 1] - table[at]) * (place - at as f32)
        }
        "table" if table.len() == 1 => table[0],
        "discrete" if !table.is_empty() => {
            table[((value * table.len() as f32) as usize).min(table.len() - 1)]
        }
        _ => value,
    }
}

/// Makes everything thinner or thicker.
fn thicken(surface: &Surface, across: i32, down: i32, grows: bool) -> Surface {
    let pick = |one: [u8; 4], other: [u8; 4]| {
        std::array::from_fn(|at| {
            if grows {
                one[at].max(other[at])
            } else {
                one[at].min(other[at])
            }
        })
    };
    let mut half = surface.clone();
    for y in 0..surface.height as i32 {
        for x in 0..surface.width as i32 {
            let all = (x - across..=x + across).map(|x| surface.pixel(x, y));
            half.row_mut(y as u32)[x as usize] = all.reduce(pick).unwrap_or_default();
        }
    }
    let mut out = half.clone();
    for y in 0..surface.height as i32 {
        for x in 0..surface.width as i32 {
            let all = (y - down..=y + down).map(|y| half.pixel(x, y));
            out.row_mut(y as u32)[x as usize] = all.reduce(pick).unwrap_or_default();
        }
    }
    out
}

/// Returns the matrix of `feColorMatrix`.
fn color_matrix(node: NodeRef) -> [f32; 20] {
    let values = numbers(&attribute(node, "values").unwrap_or_default());
    let mut own = [0.0; 20];
    for at in 0..4 {
        own[at * 6] = 1.0;
    }
    let first = values.first().copied();
    match attribute(node, "type").as_deref() {
        Some("saturate") => {
            let by = first.unwrap_or(1.0) as f32;
            let light = [0.213, 0.715, 0.072];
            for row in 0..3 {
                for column in 0..3 {
                    let same = if row == column { by } else { 0.0 };
                    own[row * 5 + column] = light[column] * (1.0 - by) + same;
                }
            }
        }
        Some("hueRotate") => {
            let (sin, cos) = (first.unwrap_or(0.0).to_radians() as f32).sin_cos();
            let rows = [
                [
                    0.213, 0.787, -0.213, 0.715, -0.715, -0.715, 0.072, -0.072, 0.928,
                ],
                [
                    0.213, -0.213, 0.143, 0.715, 0.285, 0.140, 0.072, -0.072, -0.283,
                ],
                [
                    0.213, -0.213, -0.787, 0.715, -0.715, 0.715, 0.072, 0.928, 0.072,
                ],
            ];
            for (row, parts) in rows.iter().enumerate() {
                for (column, part) in parts.chunks_exact(3).enumerate() {
                    own[row * 5 + column] = part[0] + cos * part[1] + sin * part[2];
                }
            }
        }
        Some("luminanceToAlpha") => {
            own = [0.0; 20];
            own[15..18].copy_from_slice(&[0.2126, 0.7152, 0.0722]);
        }
        _ if values.len() == 20 => {
            for (part, value) in own.iter_mut().zip(values) {
                *part = value as f32;
            }
        }
        _ => {}
    }
    own
}

impl Painter<'_> {
    /// Changes a surface by all filters of a style. `grows` is how many pixels
    /// one of the page has, and `own` is the box of the element, which
    /// `matrix` maps to pixels of the surface.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn change(
        &mut self,
        surface: &mut Surface,
        node: NodeRef,
        style: &Style,
        value: &Value,
        grows: f32,
        own: Option<&Rect>,
        matrix: &Matrix,
    ) {
        let around = self.around(style);
        for item in value.items() {
            if let Value::Url(address) = item {
                if let Some(target) = self.stage.target(Some(node), &address.text) {
                    self.change_by(surface, target, grows, own, matrix);
                }
                continue;
            }
            let filters = effects::filters(item, &around);
            let filters: Vec<Filter> = filters
                .into_iter()
                .map(|own| crate::painter::scaled(own, grows))
                .collect();
            paint::apply_filter(surface, &filters);
        }
    }

    /// Changes a surface by a `filter` element.
    fn change_by(
        &mut self,
        surface: &mut Surface,
        filter: NodeRef,
        grows: f32,
        own: Option<&Rect>,
        matrix: &Matrix,
    ) {
        if filter
            .as_element()
            .is_none_or(|own| own.local.as_str() != "filter")
        {
            return;
        }
        surface.rasterize();
        let is_relative =
            attribute(filter, "primitiveUnits").as_deref() == Some("objectBoundingBox");
        let size = own.map_or((1.0, 1.0), |own| (own.width, own.height));
        let across = grows * if is_relative { size.0 } else { 1.0 };
        let down = grows * if is_relative { size.1 } else { 1.0 };
        let source = Arc::new(surface.clone());
        let mut results: HashMap<String, Arc<Surface>> = HashMap::new();
        let mut last = source.clone();
        let all = Clip::new(surface.area());
        let empty = || Surface::new(surface.width, surface.height);
        for part in filter.children() {
            let Some(element) = part.as_element() else {
                continue;
            };
            let read = |name: &str, usual: f64| {
                attribute(part, name)
                    .and_then(|own| numbers(&own).first().copied())
                    .unwrap_or(usual) as f32
            };
            let pair = |name: &str| {
                let own = numbers(&attribute(part, name).unwrap_or_default());
                let one = own.first().copied().unwrap_or(0.0) as f32;
                (one, own.get(1).map_or(one, |own| *own as f32))
            };
            let input = |name: &str| -> Arc<Surface> {
                match attribute(part, name).as_deref() {
                    None | Some("") => last.clone(),
                    Some("SourceGraphic") => source.clone(),
                    Some("SourceAlpha") => Arc::new(paint::tinted(&source, [0, 0, 0, 255])),
                    Some(other) => results.get(other).cloned().unwrap_or_else(|| last.clone()),
                }
            };
            let style = self.stage.style(part);
            let is_light = style.word(Property::COLOR_INTERPOLATION_FILTERS) != Word::SRGB;
            let flood = || {
                let mut color = style.rgba(Property::FLOOD_COLOR).0;
                let by = style.number(Property::FLOOD_OPACITY);
                color[3] = (f64::from(color[3]) * by).round() as u8;
                color
            };
            let made = match element.local.as_str() {
                "feGaussianBlur" => {
                    let (one, other) = pair("stdDeviation");
                    let mut own = (*input("in")).clone();
                    paint::apply_filter(&mut own, &[Filter::Blur(one * across, other * down)]);
                    own
                }
                "feOffset" => {
                    let mut own = empty();
                    let x = (read("dx", 0.0) * across).round() as i32;
                    let y = (read("dy", 0.0) * down).round() as i32;
                    own.draw(&input("in"), x, y, 1.0, Blend::Over, &all);
                    own
                }
                "feFlood" => {
                    let mut own = empty();
                    own.pixels.fill(paint::premultiply(flood()));
                    own
                }
                "feMerge" => {
                    let mut own = empty();
                    for layer in part.children() {
                        if layer.as_element().is_none() {
                            continue;
                        }
                        let name = attribute(layer, "in").unwrap_or_default();
                        let from = match name.as_str() {
                            "" => last.clone(),
                            "SourceGraphic" => source.clone(),
                            "SourceAlpha" => Arc::new(paint::tinted(&source, [0, 0, 0, 255])),
                            other => results.get(other).cloned().unwrap_or_else(|| last.clone()),
                        };
                        own.draw(&from, 0, 0, 1.0, Blend::Over, &all);
                    }
                    own
                }
                "feDropShadow" => {
                    let (one, _) = pair("stdDeviation");
                    let one = if attribute(part, "stdDeviation").is_some() {
                        one
                    } else {
                        2.0
                    };
                    let mut own = (*input("in")).clone();
                    let shadow = Filter::Shadow(
                        read("dx", 2.0) * across,
                        read("dy", 2.0) * down,
                        one * across,
                        flood(),
                    );
                    paint::apply_filter(&mut own, &[shadow]);
                    own
                }
                "feBlend" => {
                    let mode = attribute(part, "mode").unwrap_or_default();
                    let mut own = (*input("in2")).clone();
                    let blend = Blend::named(&mode).unwrap_or(Blend::Over);
                    own.draw(&input("in"), 0, 0, 1.0, blend, &all);
                    own
                }
                "feComposite" => {
                    let mut own = (*input("in2")).clone();
                    let top = input("in");
                    match attribute(part, "operator").as_deref() {
                        Some("arithmetic") => {
                            let by = ["k1", "k2", "k3", "k4"].map(|name| read(name, 0.0));
                            for (below, top) in own.pixels.iter_mut().zip(&top.pixels) {
                                let parts: [f32; 4] = std::array::from_fn(|at| {
                                    let one = f32::from(top[at]) / 255.0;
                                    let other = f32::from(below[at]) / 255.0;
                                    by[0] * one * other + by[1] * one + by[2] * other + by[3]
                                });
                                let alpha = parts[3].clamp(0.0, 1.0);
                                *below =
                                    parts.map(|part| (part.clamp(0.0, alpha) * 255.0 + 0.5) as u8);
                            }
                        }
                        operator => {
                            let blend = match operator {
                                Some("in") => Blend::In,
                                Some("out") => Blend::Out,
                                Some("atop") => Blend::Atop,
                                Some("xor") => Blend::Xor,
                                Some("lighter") => Blend::Add,
                                _ => Blend::Over,
                            };
                            own.draw(&top, 0, 0, 1.0, blend, &all);
                        }
                    }
                    own
                }
                "feColorMatrix" => {
                    let mut own = (*input("in")).clone();
                    let by = color_matrix(part);
                    each(&mut own, is_light, |color| {
                        std::array::from_fn(|row| {
                            let row = &by[row * 5..row * 5 + 5];
                            let sum: f32 = row.iter().zip(color).map(|(by, own)| by * own).sum();
                            sum + row[4]
                        })
                    });
                    own
                }
                "feComponentTransfer" => {
                    let mut own = (*input("in")).clone();
                    let find = |name: &str| {
                        let found = part.children().filter(|child| {
                            child
                                .as_element()
                                .is_some_and(|own| own.local.as_str() == name)
                        });
                        found.last().map(transfer)
                    };
                    let all = ["feFuncR", "feFuncG", "feFuncB", "feFuncA"].map(find);
                    each(&mut own, is_light, |color| {
                        std::array::from_fn(|at| match &all[at] {
                            Some(change) => change(color[at]),
                            None => color[at],
                        })
                    });
                    own
                }
                "feMorphology" => {
                    let (one, other) = pair("radius");
                    let grows = attribute(part, "operator").as_deref() == Some("dilate");
                    let own = input("in");
                    let radius = |by: f32| (by.round() as i32).clamp(0, 256);
                    thicken(&own, radius(one * across), radius(other * down), grows)
                }
                "feTile" | "feImage" | "feTurbulence" | "feDisplacementMap"
                | "feDiffuseLighting" | "feSpecularLighting" | "feConvolveMatrix" => {
                    (*input("in")).clone()
                }
                _ => continue,
            };
            let mut made = made;
            let has = |name: &str| attribute(part, name).is_some();
            if !is_relative && ["x", "y", "width", "height"].iter().any(|name| has(name)) {
                let region = own.copied().unwrap_or_default();
                let rect = Rect::new(
                    if has("x") {
                        read("x", 0.0)
                    } else {
                        region.x - region.width * 0.1
                    },
                    if has("y") {
                        read("y", 0.0)
                    } else {
                        region.y - region.height * 0.1
                    },
                    if has("width") {
                        read("width", 0.0)
                    } else {
                        region.width * 1.2
                    },
                    if has("height") {
                        read("height", 0.0)
                    } else {
                        region.height * 1.2
                    },
                );
                keep(&mut made, &rect, matrix);
            }
            let made = Arc::new(made);
            if let Some(name) = attribute(part, "result") {
                results.insert(name, made.clone());
            }
            last = made;
        }
        let mut made = Arc::unwrap_or_clone(last);
        if let Some(own) = own {
            let is_own = attribute(filter, "filterUnits").as_deref() != Some("userSpaceOnUse");
            let side = |name: &str, usual: f64, at: f32, whole: f32| {
                let text = attribute(filter, name);
                let is_share = text.as_ref().is_some_and(|text| text.contains('%'));
                let own = text.and_then(|text| numbers(&text).first().copied());
                let own = own.unwrap_or(usual) as f32;
                let own = if is_share { own / 100.0 } else { own };
                if is_own { at + own * whole } else { own }
            };
            let has_place = !is_own && attribute(filter, "width").is_none();
            if !has_place {
                let rect = Rect::new(
                    side("x", -0.1, own.x, own.width),
                    side("y", -0.1, own.y, own.height),
                    side("width", 1.2, 0.0, own.width),
                    side("height", 1.2, 0.0, own.height),
                );
                keep(&mut made, &rect, matrix);
            }
        }
        *surface = made;
    }
}

/// Removes what is outside of a rectangle.
fn keep(surface: &mut Surface, rect: &Rect, matrix: &Matrix) {
    let area = Area::around(&rect.mapped(matrix)).shared(&surface.area());
    for y in 0..surface.height as i32 {
        let is_in = y >= area.top && y < area.bottom;
        for (x, pixel) in surface.row_mut(y as u32).iter_mut().enumerate() {
            let x = x as i32;
            if !is_in || x < area.left || x >= area.right {
                *pixel = [0; 4];
            }
        }
    }
}
