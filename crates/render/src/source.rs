//! The primitives of filters that are described by elements: `feImage`,
//! `feTurbulence`, `feDisplacementMap`, `feConvolveMatrix` and the lighting.

use crate::painter::Painter;
use crate::primitives::{Convolution, Displacement, Edge, Light, Lighting, Turbulence};
use crate::svg::{attribute, link, numbers};
use css::Property;
use css::style::Style;
use dom::NodeRef;
use paint::{Area, Matrix, Outline, Point, Projection, Rect, Rule, Smoothing, Surface, Tile};
use paint::{Paint, Source};

/// Where the primitives of one filter are worked out.
pub(crate) struct Ground<'g> {
    /// How many pixels one of the page has.
    pub(crate) grows: f32,
    /// What one unit of a length of a primitive is, across and down.
    pub(crate) scale: (f32, f32),
    /// Maps the user space to pixels.
    pub(crate) matrix: &'g Matrix,
    /// The box of the element.
    pub(crate) own: Rect,
    /// Whether lengths are parts of that box.
    pub(crate) is_relative: bool,
}

impl Ground<'_> {
    /// Returns a point of an element in pixels, from its attributes.
    fn point(&self, node: NodeRef, names: [&str; 3]) -> [f32; 3] {
        let [x, y, z] = names.map(|name| number(node, name, 0.0));
        let (x, y) = if self.is_relative {
            (
                self.own.x + x * self.own.width,
                self.own.y + y * self.own.height,
            )
        } else {
            (x, y)
        };
        let at = self.matrix.apply(Point::new(x, y));
        let deep = if self.is_relative {
            self.own.width.hypot(self.own.height) / std::f32::consts::SQRT_2
        } else {
            1.0
        };
        [at.x, at.y, z * deep * self.grows]
    }
}

/// Returns the number of an attribute, or what it is without one.
fn number(node: NodeRef, name: &str, usual: f32) -> f32 {
    attribute(node, name)
        .and_then(|own| numbers(&own).first().copied())
        .map_or(usual, |own| own as f32)
}

/// Returns where the light of a lighting primitive comes from.
fn light(part: NodeRef, ground: &Ground) -> Light {
    for child in part.children() {
        let Some(element) = child.as_element() else {
            continue;
        };
        match element.local.as_str() {
            "feDistantLight" => {
                let (across, down) = number(child, "azimuth", 0.0).to_radians().sin_cos();
                let (up, flat) = number(child, "elevation", 0.0).to_radians().sin_cos();
                return Light::Distant([down * flat, across * flat, up]);
            }
            "fePointLight" => return Light::Point(ground.point(child, ["x", "y", "z"])),
            "feSpotLight" => {
                let limit = attribute(child, "limitingConeAngle")
                    .and_then(|own| numbers(&own).first().copied())
                    .map(|own| (own.abs() as f32).to_radians().cos());
                return Light::Spot {
                    at: ground.point(child, ["x", "y", "z"]),
                    towards: ground.point(child, ["pointsAtX", "pointsAtY", "pointsAtZ"]),
                    focus: number(child, "specularExponent", 1.0),
                    limit,
                };
            }
            _ => {}
        }
    }
    Light::None
}

/// Returns `feDiffuseLighting` or `feSpecularLighting` applied to an area.
pub(crate) fn lit(
    part: NodeRef,
    style: &Style,
    input: &Surface,
    area: Area,
    ground: &Ground,
    is_light: bool,
) -> Surface {
    let is_shine = part
        .as_element()
        .is_some_and(|own| own.local.as_str() == "feSpecularLighting");
    let [red, green, blue, _] = style.rgba(Property::LIGHTING_COLOR).0;
    let color = [red, green, blue].map(|part| {
        let own = f32::from(part) / 255.0;
        if is_light {
            crate::change::to_light(own)
        } else {
            own
        }
    });
    let constant = if is_shine {
        "specularConstant"
    } else {
        "diffuseConstant"
    };
    let lighting = Lighting {
        light: light(part, ground),
        color,
        height: number(part, "surfaceScale", 1.0) * ground.grows,
        constant: number(part, constant, 1.0).max(0.0),
        exponent: is_shine.then(|| number(part, "specularExponent", 1.0).clamp(1.0, 128.0)),
    };
    lighting.apply(
        input,
        area,
        is_light.then_some(crate::change::from_light as fn(f32) -> f32),
    )
}

/// Returns `feTurbulence` filling an area.
pub(crate) fn turbulent(
    part: NodeRef,
    like: &Surface,
    area: Area,
    ground: &Ground,
    is_light: bool,
) -> Surface {
    let Some(back) = paint::invert(ground.matrix) else {
        return Surface::new(like.width, like.height);
    };
    let frequency = numbers(&attribute(part, "baseFrequency").unwrap_or_default());
    let across = frequency.first().copied().unwrap_or(0.0).max(0.0);
    let down = frequency.get(1).copied().unwrap_or(across).max(0.0);
    let is_stitched = attribute(part, "stitchTiles").as_deref() == Some("stitch");
    let turbulence = Turbulence {
        frequency: (across, down),
        octaves: number(part, "numOctaves", 1.0).clamp(0.0, 9.0) as u32,
        seed: number(part, "seed", 0.0) as i64,
        is_fractal: attribute(part, "type").as_deref() == Some("fractalNoise"),
        stitch: is_stitched.then(|| {
            let corner = |x: i32, y: i32| back.apply(Point::new(x as f32, y as f32));
            let (low, high) = (corner(area.left, area.top), corner(area.right, area.bottom));
            [low.x, low.y, high.x - low.x, high.y - low.y].map(f64::from)
        }),
    };
    turbulence.fill(
        like,
        area,
        |x, y| {
            let at = back.apply(Point::new(x as f32, y as f32));
            (f64::from(at.x), f64::from(at.y))
        },
        is_light.then_some(crate::change::from_light as fn(f32) -> f32),
    )
}

/// Returns `feDisplacementMap` of an area.
pub(crate) fn displaced(
    part: NodeRef,
    input: &Surface,
    map: &Surface,
    area: Area,
    ground: &Ground,
    is_light: bool,
) -> Surface {
    let channel = |name: &str| match attribute(part, name).as_deref() {
        Some("R") => 0,
        Some("G") => 1,
        Some("B") => 2,
        _ => 3,
    };
    let scale = number(part, "scale", 0.0);
    let displacement = Displacement {
        channels: (channel("xChannelSelector"), channel("yChannelSelector")),
        scale: (scale * ground.scale.0, scale * ground.scale.1),
        lighten: is_light.then_some(crate::change::to_light as fn(f32) -> f32),
    };
    displacement.apply(input, map, area)
}

/// Returns `feConvolveMatrix` of an area, which is transparent if the matrix
/// is not a whole one.
pub(crate) fn convolved(part: NodeRef, input: &Surface, area: Area, is_light: bool) -> Surface {
    let empty = || Surface::new(input.width, input.height);
    let order = attribute(part, "order").map_or_else(|| vec![3.0], |own| numbers(&own));
    let across = order.first().copied().unwrap_or(3.0);
    let down = order.get(1).copied().unwrap_or(across);
    if across < 1.0 || down < 1.0 || across * down > 2500.0 {
        return empty();
    }
    let order = (across as usize, down as usize);
    let kernel: Vec<f32> = numbers(&attribute(part, "kernelMatrix").unwrap_or_default())
        .into_iter()
        .map(|own| own as f32)
        .collect();
    if kernel.len() != order.0 * order.1 {
        return empty();
    }
    let sum: f32 = kernel.iter().sum();
    let divisor = number(part, "divisor", if sum == 0.0 { 1.0 } else { sum });
    let target = (
        number(part, "targetX", (order.0 / 2) as f32) as i32,
        number(part, "targetY", (order.1 / 2) as f32) as i32,
    );
    let convolution = Convolution {
        order,
        kernel,
        divisor: if divisor == 0.0 { 1.0 } else { divisor },
        bias: number(part, "bias", 0.0),
        target,
        edge: match attribute(part, "edgeMode").as_deref() {
            Some("wrap") => Edge::Wrap,
            Some("none") => Edge::None,
            _ => Edge::Duplicate,
        },
        keeps_alpha: attribute(part, "preserveAlpha").as_deref() == Some("true"),
        light: is_light.then_some((
            crate::change::to_light as fn(f32) -> f32,
            crate::change::from_light as fn(f32) -> f32,
        )),
    };
    convolution.apply(input, area)
}

impl Painter<'_> {
    /// Returns what `feImage` shows: an element of the page or a picture,
    /// placed in the region of the primitive.
    pub(crate) fn filter_image(
        &mut self,
        part: NodeRef,
        like: &Surface,
        region: Rect,
        ground: &Ground,
    ) -> Surface {
        let empty = Surface::new(like.width, like.height);
        let Some(address) = link(part) else {
            return empty;
        };
        if address.starts_with('#') {
            let Some(target) = self.stage.target(Some(part), &address) else {
                return empty;
            };
            let shift = |name: &str, at: f32| {
                let is_told = attribute(part, name).is_some();
                if is_told { f64::from(at) } else { 0.0 }
            };
            let matrix = ground.matrix.after(&Matrix {
                dx: shift("x", region.x) as f32,
                dy: shift("y", region.y) as f32,
                ..Matrix::IDENTITY
            });
            let area = like.area();
            let made = self.apart(area, |painter| painter.referred(target, &matrix));
            return made.map_or(empty, |(surface, _)| surface);
        }
        let style = self.stage.style(part);
        let Some(address) = self.stage.address(part, &address) else {
            return empty;
        };
        let Some(picture) = self.stage.picture(&address, &style) else {
            return empty;
        };
        let natural = (
            picture.natural.width.unwrap_or(f64::from(region.width)),
            picture.natural.height.unwrap_or(f64::from(region.height)),
        );
        let surface = match picture.vector {
            Some(vector) => {
                let pixels = (
                    (region.width * ground.grows).ceil().max(1.0) as u32,
                    (region.height * ground.grows).ceil().max(1.0) as u32,
                );
                let size = (f64::from(region.width), f64::from(region.height));
                self.stage.drawn(vector, size, pixels, false)
            }
            None => match self.stage.pixels(&address, &style) {
                Some(own) => own,
                None => return empty,
            },
        };
        if natural.0 <= 0.0 || natural.1 <= 0.0 || region.width <= 0.0 || region.height <= 0.0 {
            return empty;
        }
        let ratio = attribute(part, "preserveAspectRatio").unwrap_or_default();
        let room = (f64::from(region.width), f64::from(region.height));
        let natural = if picture.vector.is_some() {
            room
        } else {
            natural
        };
        let (map, _) = crate::svg::fit(&ratio, natural, room);
        let placed = ground
            .matrix
            .after(&Matrix {
                dx: region.x,
                dy: region.y,
                ..Matrix::IDENTITY
            })
            .after(&map);
        let (across, down) = (surface.width as f32, surface.height as f32);
        let pixels = placed.after(&Matrix {
            xx: natural.0 as f32 / across,
            yy: natural.1 as f32 / down,
            ..Matrix::IDENTITY
        });
        let shown = Rect::new(0.0, 0.0, natural.0 as f32, natural.1 as f32);
        let mut outline = Outline::default();
        paint::add_rect(&mut outline, &shown);
        let paint = Paint::new(Source::Tile(Tile {
            surface,
            part: [0.0, 0.0, across, down],
            projection: Projection::from(&pixels),
            repeats: (false, false),
            smoothing: Smoothing::Smooth,
        }));
        let made = self.apart(like.area(), |painter| {
            painter.fill(&outline, &placed, Rule::NonZero, &paint);
        });
        made.map_or(empty, |(surface, _)| surface)
    }
}
