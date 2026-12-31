//! Filters that elements of SVG describe.

use crate::painter::Painter;
use crate::primitives::tile;
use crate::source::{Ground, convolved, displaced, lit, turbulent};
use crate::svg::{attribute, measure, numbers};
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::NodeRef;
use layout::effects;
use paint::{Area, Blend, Clip, Filter, Matrix, Rect, Surface};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Returns how light a part of a color is.
pub(crate) fn to_light(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Returns the part of a color that is as light.
pub(crate) fn from_light(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// Reports whether a value takes the color of the element, which keeps what is
/// made with it from being read.
fn mentions_current_color(value: &Value) -> bool {
    let mut text = String::new();
    value.write(&mut text);
    text.to_ascii_lowercase().contains("currentcolor")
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
        let mut is_tainted = false;
        for item in value.items() {
            is_tainted |= !matches!(item, Value::Url(_)) && mentions_current_color(item);
            if let Value::Url(address) = item {
                if let Some(target) = self.stage.target(Some(node), &address.text) {
                    self.change_by(surface, target, grows, own, matrix, is_tainted);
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

    /// Returns a rectangle around the regions of the `filter` elements a
    /// value of `filter` names, in the user space of an element with the box
    /// `own`. What those make can reach there even where the element paints
    /// nothing.
    pub(crate) fn filter_regions(&self, node: NodeRef, value: &Value, own: &Rect) -> Option<Rect> {
        let regions = value.items().iter().filter_map(|item| {
            let Value::Url(address) = item else {
                return None;
            };
            let filter = self.stage.target(Some(node), &address.text)?;
            filter
                .as_element()
                .filter(|own| own.local.as_str() == "filter")?;
            filter_region(filter, own, self.stage.style(filter).font_size())
        });
        regions.reduce(|one, other| one.joined(&other))
    }

    /// Changes a surface by a `filter` element.
    fn change_by(
        &mut self,
        surface: &mut Surface,
        filter: NodeRef,
        grows: f32,
        own: Option<&Rect>,
        matrix: &Matrix,
        is_tainted_already: bool,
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
        let back = paint::invert(matrix);
        let ground = Ground {
            grows,
            scale: (across, down),
            matrix,
            own: own.copied().unwrap_or_default(),
            is_relative,
        };
        let font_size = self.stage.style(filter).font_size();
        let region = own.and_then(|own| filter_region(filter, own, font_size));
        let limit = region.map_or(surface.area(), |region| {
            Area::around(&region.mapped(matrix)).shared(&surface.area())
        });
        let whole_rect = region.unwrap_or(ground.own);
        let mut regions: HashMap<String, Area> = HashMap::new();
        let mut last_area = limit;
        let mut tainted: HashSet<String> = HashSet::new();
        let mut last_tainted = is_tainted_already;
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
            let region_named = |name: Option<&str>| match name {
                Some("SourceGraphic" | "SourceAlpha") => limit,
                Some(other) => regions.get(other).copied().unwrap_or(last_area),
                None => last_area,
            };
            let region_of = |name: &str| {
                region_named(
                    attribute(part, name)
                        .as_deref()
                        .filter(|own| !own.is_empty()),
                )
            };
            let area_of = |from: Option<Area>| {
                let base = from.unwrap_or(limit);
                let is_told = ["x", "y", "width", "height"]
                    .iter()
                    .any(|name| attribute(part, name).is_some());
                let Some(back) = back.filter(|_| is_told) else {
                    return base;
                };
                let usual = Rect::new(
                    base.left as f32,
                    base.top as f32,
                    base.width() as f32,
                    base.height() as f32,
                )
                .mapped(&back);
                let told = subregion(part, &ground, usual);
                Area::around(&told.mapped(matrix)).shared(&limit)
            };
            let style = self.stage.style(part);
            let is_light = style.word(Property::COLOR_INTERPOLATION_FILTERS) != Word::SRGB;
            let is_named_tainted = |name: Option<&str>| match name {
                Some("SourceGraphic" | "SourceAlpha") => is_tainted_already,
                Some(other) if !other.is_empty() => tainted.contains(other),
                _ => last_tainted,
            };
            let is_map_tainted = is_named_tainted(attribute(part, "in2").as_deref());
            let takes_color = |name: &str, property: Property| {
                element.local.as_str() == name && mentions_current_color(style.get(property))
            };
            let takes_input = match element.local.as_str() {
                "feFlood" | "feTurbulence" | "feImage" => false,
                "feMerge" => part
                    .children()
                    .filter(|layer| layer.as_element().is_some())
                    .any(|layer| is_named_tainted(attribute(layer, "in").as_deref())),
                "feBlend" | "feComposite" | "feDisplacementMap" => {
                    is_map_tainted || is_named_tainted(attribute(part, "in").as_deref())
                }
                _ => is_named_tainted(attribute(part, "in").as_deref()),
            };
            let is_tainted = takes_input
                || takes_color("feFlood", Property::FLOOD_COLOR)
                || takes_color("feDropShadow", Property::FLOOD_COLOR)
                || takes_color("feDiffuseLighting", Property::LIGHTING_COLOR)
                || takes_color("feSpecularLighting", Property::LIGHTING_COLOR);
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
                "feTile" => {
                    let from = region_of("in");
                    let to = area_of(None);
                    tile(&input("in"), from, to)
                }
                "feImage" => {
                    let place = area_of(None);
                    let region = subregion(part, &ground, whole_rect);
                    let mut made = self.filter_image(part, &source, region, &ground);
                    keep(&mut made, place);
                    made
                }
                "feTurbulence" => turbulent(part, &source, area_of(None), &ground, is_light),
                "feDisplacementMap" if is_map_tainted => (*input("in")).clone(),
                "feDisplacementMap" => {
                    let area = area_of(Some(union(region_of("in"), region_of("in2"))));
                    displaced(part, &input("in"), &input("in2"), area, &ground, is_light)
                }
                "feDiffuseLighting" | "feSpecularLighting" => {
                    let area = area_of(Some(region_of("in")));
                    lit(part, &style, &input("in"), area, &ground, is_light)
                }
                "feConvolveMatrix" => {
                    let area = area_of(Some(region_of("in")));
                    convolved(part, &input("in"), area, is_light)
                }
                _ => continue,
            };
            let from = match element.local.as_str() {
                "feFlood" | "feTurbulence" | "feImage" | "feTile" => None,
                "feMerge" => part
                    .children()
                    .filter(|layer| layer.as_element().is_some())
                    .map(|layer| region_named(attribute(layer, "in").as_deref()))
                    .reduce(union),
                "feBlend" | "feComposite" | "feDisplacementMap" => {
                    Some(union(region_of("in"), region_of("in2")))
                }
                _ => Some(region_of("in")),
            };
            let area = area_of(from);
            let mut made = made;
            keep(&mut made, area);
            let made = Arc::new(made);
            if let Some(name) = attribute(part, "result") {
                regions.insert(name.clone(), area);
                results.insert(name, made.clone());
            }
            if is_tainted && let Some(name) = attribute(part, "result") {
                tainted.insert(name);
            }
            last_tainted = is_tainted;
            last_area = area;
            last = made;
        }
        let mut made = Arc::unwrap_or_clone(last);
        keep(&mut made, limit);
        *surface = made;
    }
}

/// Returns the smallest area around two.
fn union(one: Area, other: Area) -> Area {
    if one.is_empty() {
        return other;
    }
    if other.is_empty() {
        return one;
    }
    Area::new(
        one.left.min(other.left),
        one.top.min(other.top),
        one.right.max(other.right),
        one.bottom.max(other.bottom),
    )
}

/// Returns the rectangle a primitive is told to cover, in user space. What it
/// is not told is taken from `usual`.
fn subregion(part: NodeRef, ground: &Ground, usual: Rect) -> Rect {
    let own = ground.own;
    let side = |name: &str, at: f32, whole: f32, usual: f32| {
        let Some(text) = attribute(part, name) else {
            return usual;
        };
        let Some(value) = numbers(&text).first().copied() else {
            return usual;
        };
        let value = value as f32;
        let is_share = text.trim_end().ends_with('%');
        let value = if is_share { value / 100.0 } else { value };
        if ground.is_relative || is_share {
            at + value * whole
        } else {
            value
        }
    };
    Rect::new(
        side("x", own.x, own.width, usual.x),
        side("y", own.y, own.height, usual.y),
        side("width", 0.0, own.width, usual.width),
        side("height", 0.0, own.height, usual.height),
    )
}

/// Returns the region of a `filter` element in user space, if it has one.
/// `font_size` is what its lengths in `em` are measured with.
fn filter_region(filter: NodeRef, own: &Rect, font_size: f64) -> Option<Rect> {
    let is_own = attribute(filter, "filterUnits").as_deref() != Some("userSpaceOnUse");
    if !is_own && attribute(filter, "width").is_none() {
        return None;
    }
    let side = |name: &str, usual: f64, at: f32, whole: f32| {
        let value = attribute(filter, name).and_then(|text| measure(&text, 1.0, font_size));
        let value = value.unwrap_or(usual) as f32;
        if is_own { at + value * whole } else { value }
    };
    Some(Rect::new(
        side("x", -0.1, own.x, own.width),
        side("y", -0.1, own.y, own.height),
        side("width", 1.2, 0.0, own.width),
        side("height", 1.2, 0.0, own.height),
    ))
}

/// Removes what is outside of an area.
fn keep(surface: &mut Surface, area: Area) {
    let area = area.shared(&surface.area());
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
