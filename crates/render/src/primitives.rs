//! The primitives of filters that make pixels from the places of other pixels.

use paint::{Area, Pixel, Surface};

/// Returns a part of a color as the light it stands for.
type Lighten = fn(f32) -> f32;

/// Returns the parts of a pixel, up to 1 and not multiplied by alpha.
fn parts(pixel: Pixel) -> [f32; 4] {
    paint::unpremultiply(pixel).map(|part| f32::from(part) / 255.0)
}

/// Returns the pixel of parts up to 1 that are not multiplied by alpha.
fn pixel(parts: [f32; 4]) -> Pixel {
    paint::premultiply(parts.map(|part| (part.clamp(0.0, 1.0) * 255.0 + 0.5) as u8))
}

/// Returns a surface of the size of another whose pixels are worked out.
fn made(of: &Surface, area: Area, mut at: impl FnMut(i32, i32) -> Pixel) -> Surface {
    let mut out = Surface::new(of.width, of.height);
    let area = area.shared(&out.area());
    for y in area.top..area.bottom {
        let row = &mut out.row_mut(y as u32)[area.left as usize..area.right as usize];
        for (x, own) in (area.left..).zip(row) {
            *own = at(x, y);
        }
    }
    out
}

/// Fills an area with copies of what is in another area of a surface.
pub(crate) fn tile(input: &Surface, from: Area, to: Area) -> Surface {
    let from = from.shared(&input.area());
    if from.is_empty() {
        return Surface::new(input.width, input.height);
    }
    made(input, to, |x, y| {
        input.pixel(
            from.left + (x - from.left).rem_euclid(from.width()),
            from.top + (y - from.top).rem_euclid(from.height()),
        )
    })
}

/// How `feDisplacementMap` moves pixels.
pub(crate) struct Displacement {
    /// Which part of the map moves across and which down.
    pub(crate) channels: (usize, usize),
    /// How many pixels a whole part moves across and down.
    pub(crate) scale: (f32, f32),
    /// Changes a part of the map into the space the filter works in.
    pub(crate) lighten: Option<Lighten>,
}

impl Displacement {
    /// Returns the input with each pixel taken from where the map says.
    pub(crate) fn apply(&self, input: &Surface, map: &Surface, area: Area) -> Surface {
        made(input, area, |x, y| {
            let color = parts(map.pixel(x, y));
            let shift = |channel: usize, scale: f32| {
                let value = color[channel];
                let value = match self.lighten {
                    Some(lighten) if channel < 3 => lighten(value),
                    _ => value,
                };
                scale * (value - 0.5)
            };
            let across = x as f32 + 0.5 + shift(self.channels.0, self.scale.0);
            let down = y as f32 + 0.5 + shift(self.channels.1, self.scale.1);
            input.pixel(across.floor() as i32, down.floor() as i32)
        })
    }
}

/// The size of the lattice of the noise.
const SIZE: usize = 256;

/// The most the generator of the noise returns, plus one.
const RANGE: i64 = 2_147_483_647;

/// The noise of `feTurbulence`, as the specification defines it.
pub(crate) struct Noise {
    /// Which gradient each place of the lattice has.
    lattice: [usize; SIZE * 2 + 2],
    /// The gradients of each of the four channels.
    gradients: [[[f64; 2]; SIZE * 2 + 2]; 4],
}

/// Returns the number that follows another one.
fn random(seed: i64) -> i64 {
    let next = 16807 * (seed % 127_773) - 2836 * (seed / 127_773);
    if next <= 0 { next + RANGE } else { next }
}

/// Where the noise repeats, as lattice places.
#[derive(Clone, Copy)]
struct Stitch {
    /// The width and height after which it repeats.
    size: (i64, i64),
    /// The first place that wraps around.
    wrap: (i64, i64),
}

impl Noise {
    /// Makes the noise of a seed.
    pub(crate) fn new(seed: i64) -> Box<Noise> {
        let mut own = Box::new(Noise {
            lattice: [0; SIZE * 2 + 2],
            gradients: [[[0.0; 2]; SIZE * 2 + 2]; 4],
        });
        let mut seed = if seed <= 0 {
            -(seed % (RANGE - 1)) + 1
        } else {
            seed.min(RANGE - 1)
        };
        for channel in 0..4 {
            for at in 0..SIZE {
                own.lattice[at] = at;
                let gradient: [f64; 2] = std::array::from_fn(|_| {
                    seed = random(seed);
                    ((seed % (SIZE as i64 * 2)) - SIZE as i64) as f64 / SIZE as f64
                });
                let length = gradient[0].hypot(gradient[1]).max(1e-9);
                own.gradients[channel][at] = gradient.map(|part| part / length);
            }
        }
        for at in (1..SIZE).rev() {
            seed = random(seed);
            own.lattice.swap(at, (seed % SIZE as i64) as usize);
        }
        for at in 0..SIZE + 2 {
            own.lattice[SIZE + at] = own.lattice[at];
            for channel in &mut own.gradients {
                channel[SIZE + at] = channel[at];
            }
        }
        own
    }

    /// Returns the noise of the four channels at a point.
    fn at(&self, point: (f64, f64), stitch: Option<Stitch>) -> [f64; 4] {
        let split = |value: f64| {
            let moved = value + 4096.0;
            let whole = moved.floor() as i64;
            (whole, moved - moved.floor())
        };
        let ((mut x0, rx0), (mut y0, ry0)) = (split(point.0), split(point.1));
        let (mut x1, mut y1) = (x0 + 1, y0 + 1);
        if let Some(stitch) = stitch {
            let wrap = |value: &mut i64, limit: i64, size: i64| {
                if *value >= limit {
                    *value -= size;
                }
            };
            wrap(&mut x0, stitch.wrap.0, stitch.size.0);
            wrap(&mut x1, stitch.wrap.0, stitch.size.0);
            wrap(&mut y0, stitch.wrap.1, stitch.size.1);
            wrap(&mut y1, stitch.wrap.1, stitch.size.1);
        }
        let low = |value: i64| (value & (SIZE as i64 - 1)) as usize;
        let (left, right) = (self.lattice[low(x0)], self.lattice[low(x1)]);
        let corners = [
            (self.lattice[left + low(y0)], (rx0, ry0)),
            (self.lattice[right + low(y0)], (rx0 - 1.0, ry0)),
            (self.lattice[left + low(y1)], (rx0, ry0 - 1.0)),
            (self.lattice[right + low(y1)], (rx0 - 1.0, ry0 - 1.0)),
        ];
        let ease = |value: f64| value * value * (3.0 - 2.0 * value);
        let (across, down) = (ease(rx0), ease(ry0));
        let mix = |one: f64, other: f64, by: f64| one + by * (other - one);
        std::array::from_fn(|channel| {
            let [a, b, c, d] = corners.map(|(at, (x, y))| {
                let [gx, gy] = self.gradients[channel][at];
                x * gx + y * gy
            });
            mix(mix(a, b, across), mix(c, d, across), down)
        })
    }
}

/// What `feTurbulence` asks for.
pub(crate) struct Turbulence {
    /// The frequencies across and down.
    pub(crate) frequency: (f64, f64),
    /// How many times noise of twice the frequency is added.
    pub(crate) octaves: u32,
    /// The seed.
    pub(crate) seed: i64,
    /// Whether the noise is summed with its sign.
    pub(crate) is_fractal: bool,
    /// The tile whose borders have to meet, as `x`, `y`, width and height.
    pub(crate) stitch: Option<[f64; 4]>,
}

impl Turbulence {
    /// Fills an area. `place` leads from a pixel to the user space, and
    /// `shown` changes a part of a color to what is stored.
    pub(crate) fn fill(
        &self,
        of: &Surface,
        area: Area,
        place: impl Fn(f64, f64) -> (f64, f64),
        shown: Option<Lighten>,
    ) -> Surface {
        let noise = Noise::new(self.seed);
        let mut frequency = self.frequency;
        let mut stitch = None;
        if let Some([x, y, width, height]) = self.stitch
            && width > 0.0
            && height > 0.0
        {
            let fit = |frequency: f64, side: f64| {
                if frequency == 0.0 {
                    return 0.0;
                }
                let low = (side * frequency).floor() / side;
                let high = (side * frequency).ceil() / side;
                if frequency / low < high / frequency {
                    low
                } else {
                    high
                }
            };
            frequency = (fit(frequency.0, width), fit(frequency.1, height));
            let size = (
                (width * frequency.0 + 0.5) as i64,
                (height * frequency.1 + 0.5) as i64,
            );
            stitch = Some(Stitch {
                size,
                wrap: (
                    (x * frequency.0 + 4096.0) as i64 + size.0,
                    (y * frequency.1 + 4096.0) as i64 + size.1,
                ),
            });
        }
        made(of, area, |x, y| {
            let (x, y) = place(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let mut point = (x * frequency.0, y * frequency.1);
            let mut stitch = stitch;
            let mut ratio = 1.0;
            let mut sum = [0.0; 4];
            for _ in 0..self.octaves {
                for (sum, own) in sum.iter_mut().zip(noise.at(point, stitch)) {
                    *sum += if self.is_fractal { own } else { own.abs() } / ratio;
                }
                point = (point.0 * 2.0, point.1 * 2.0);
                ratio *= 2.0;
                if let Some(stitch) = &mut stitch {
                    stitch.size = (stitch.size.0 * 2, stitch.size.1 * 2);
                    stitch.wrap = (stitch.wrap.0 * 2 - 4096, stitch.wrap.1 * 2 - 4096);
                }
            }
            let mut color = sum.map(|sum| {
                let own = if self.is_fractal {
                    (sum + 1.0) / 2.0
                } else {
                    sum
                };
                own.clamp(0.0, 1.0) as f32
            });
            if let Some(shown) = shown {
                color[..3].iter_mut().for_each(|part| *part = shown(*part));
            }
            pixel(color)
        })
    }
}

/// A point or direction in space.
type Space = [f32; 3];

/// Returns a direction with a length of 1.
fn unit(of: Space) -> Space {
    let length = dot(of, of).sqrt();
    if length == 0.0 {
        return of;
    }
    of.map(|part| part / length)
}

/// Returns the dot product of two directions.
fn dot(one: Space, other: Space) -> f32 {
    one[0] * other[0] + one[1] * other[1] + one[2] * other[2]
}

/// Where the light of a lighting primitive comes from, in pixels.
pub(crate) enum Light {
    /// Far away, in one direction.
    Distant(Space),
    /// A point.
    Point(Space),
    /// A point that shines towards another.
    Spot {
        /// Where it is.
        at: Space,
        /// What it shines at.
        towards: Space,
        /// How fast it fades away from there.
        focus: f32,
        /// The cosine of the widest angle it reaches, if it has one.
        limit: Option<f32>,
    },
    /// None, which leaves everything dark.
    None,
}

impl Light {
    /// Returns the direction to the light from a point, and how much of its
    /// color arrives there.
    fn reach(&self, from: Space) -> (Space, f32) {
        let to = |at: &Space| unit(std::array::from_fn(|axis| at[axis] - from[axis]));
        match self {
            Light::Distant(direction) => (*direction, 1.0),
            Light::Point(at) => (to(at), 1.0),
            Light::Spot {
                at,
                towards,
                focus,
                limit,
            } => {
                let own = to(at);
                let axis = unit(std::array::from_fn(|axis| towards[axis] - at[axis]));
                let along = -dot(own, axis);
                if along <= 0.0 || limit.is_some_and(|limit| along < limit) {
                    return (own, 0.0);
                }
                (own, along.powf(*focus))
            }
            Light::None => ([0.0, 0.0, 1.0], 0.0),
        }
    }
}

/// What `feDiffuseLighting` or `feSpecularLighting` asks for.
pub(crate) struct Lighting {
    /// The light.
    pub(crate) light: Light,
    /// Its color in the space the filter works in.
    pub(crate) color: Space,
    /// How many pixels high a whole alpha is.
    pub(crate) height: f32,
    /// The constant of the reflection.
    pub(crate) constant: f32,
    /// The exponent of a shine, if it is one.
    pub(crate) exponent: Option<f32>,
}

impl Lighting {
    /// Returns an area lit, taking the alpha of the input as its height.
    /// `shown` changes a part of a color to what is stored.
    pub(crate) fn apply(&self, input: &Surface, area: Area, shown: Option<Lighten>) -> Surface {
        let inside = area.shared(&input.area());
        made(input, area, |x, y| {
            let alpha = |x: i32, y: i32| {
                let x = x.clamp(inside.left, inside.right - 1);
                let y = y.clamp(inside.top, inside.bottom - 1);
                f32::from(input.pixel(x, y)[3]) / 255.0
            };
            let slope = |along: &dyn Fn(i32, i32) -> f32, at: (bool, bool)| {
                let steps = i32::from(!at.0) + i32::from(!at.1);
                if steps == 0 {
                    return 0.0;
                }
                let (from, to) = (-i32::from(!at.0), i32::from(!at.1));
                let mut sum = 0.0;
                let mut weights = 0.0;
                for (other, weight) in [(-1, 1.0), (0, 2.0), (1, 1.0)] {
                    sum += weight * (along(to, other) - along(from, other));
                    weights += weight;
                }
                sum / (weights * steps as f32)
            };
            let sides_x = (x == inside.left, x == inside.right - 1);
            let sides_y = (y == inside.top, y == inside.bottom - 1);
            let across = slope(&|step, other| alpha(x + step, y + other), sides_x);
            let down = slope(&|step, other| alpha(x + other, y + step), sides_y);
            let normal = unit([-self.height * across, -self.height * down, 1.0]);
            let from = [x as f32 + 0.5, y as f32 + 0.5, self.height * alpha(x, y)];
            let (to, arrives) = self.light.reach(from);
            let strength = match self.exponent {
                None => self.constant * dot(normal, to).max(0.0),
                Some(exponent) => {
                    let half = unit([to[0], to[1], to[2] + 1.0]);
                    self.constant * dot(normal, half).max(0.0).powf(exponent)
                }
            };
            let mut color = self
                .color
                .map(|part| (part * strength * arrives).clamp(0.0, 1.0));
            let cover = match self.exponent {
                None => 1.0,
                Some(_) => color[0].max(color[1]).max(color[2]),
            };
            if let Some(shown) = shown {
                color = color.map(shown);
            }
            let byte = |part: f32| (part.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let [red, green, blue] = color;
            match self.exponent {
                None => [byte(red), byte(green), byte(blue), byte(cover)],
                Some(_) => {
                    let alpha = byte(cover);
                    [
                        byte(red).min(alpha),
                        byte(green).min(alpha),
                        byte(blue).min(alpha),
                        alpha,
                    ]
                }
            }
        })
    }
}

/// What lies outside of what `feConvolveMatrix` reads.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Edge {
    /// The pixels at the border, on and on.
    Duplicate,
    /// The pixels of the other side.
    Wrap,
    /// Nothing.
    None,
}

/// What `feConvolveMatrix` asks for.
pub(crate) struct Convolution {
    /// The columns and rows of the matrix.
    pub(crate) order: (usize, usize),
    /// The matrix, row by row.
    pub(crate) kernel: Vec<f32>,
    /// What the sum is divided by.
    pub(crate) divisor: f32,
    /// What is added to it.
    pub(crate) bias: f32,
    /// Which cell of the matrix lies on the pixel that is made.
    pub(crate) target: (i32, i32),
    /// What lies outside.
    pub(crate) edge: Edge,
    /// Whether alpha stays as it was.
    pub(crate) keeps_alpha: bool,
    /// Changes a part of a color into the space the filter works in, and back.
    pub(crate) light: Option<(Lighten, Lighten)>,
}

impl Convolution {
    /// Returns an area of the input with the matrix applied around each pixel.
    pub(crate) fn apply(&self, input: &Surface, area: Area) -> Surface {
        let inside = area.shared(&input.area());
        let read = |x: i32, y: i32| -> [f32; 4] {
            let (x, y) = match self.edge {
                Edge::Duplicate => (
                    x.clamp(inside.left, inside.right - 1),
                    y.clamp(inside.top, inside.bottom - 1),
                ),
                Edge::Wrap => (
                    inside.left + (x - inside.left).rem_euclid(inside.width()),
                    inside.top + (y - inside.top).rem_euclid(inside.height()),
                ),
                Edge::None if x < inside.left || x >= inside.right => return [0.0; 4],
                Edge::None if y < inside.top || y >= inside.bottom => return [0.0; 4],
                Edge::None => (x, y),
            };
            let mut color = parts(input.pixel(x, y));
            if let Some((lighten, _)) = self.light {
                color[..3]
                    .iter_mut()
                    .for_each(|part| *part = lighten(*part));
            }
            if !self.keeps_alpha {
                for at in 0..3 {
                    color[at] *= color[3];
                }
            }
            color
        };
        let (columns, rows) = (self.order.0 as i32, self.order.1 as i32);
        made(input, inside, |x, y| {
            let mut sum = [0.0; 4];
            for row in 0..rows {
                for column in 0..columns {
                    let own = read(x - self.target.0 + column, y - self.target.1 + row);
                    let at = (rows - row - 1) * columns + (columns - column - 1);
                    let by = self.kernel[at as usize];
                    for (sum, own) in sum.iter_mut().zip(own) {
                        *sum += own * by;
                    }
                }
            }
            let own = f32::from(input.pixel(x, y)[3]) / 255.0;
            let alpha = if self.keeps_alpha {
                own
            } else {
                (sum[3] / self.divisor + self.bias).clamp(0.0, 1.0)
            };
            let mut color = [0.0, 0.0, 0.0, alpha];
            for at in 0..3 {
                color[at] = if self.keeps_alpha {
                    (sum[at] / self.divisor + self.bias).clamp(0.0, 1.0)
                } else if alpha > 0.0 {
                    let premultiplied = sum[at] / self.divisor + self.bias * alpha;
                    premultiplied.clamp(0.0, alpha) / alpha
                } else {
                    0.0
                };
            }
            if let Some((_, shown)) = self.light {
                color[..3].iter_mut().for_each(|part| *part = shown(*part));
            }
            pixel(color)
        })
    }
}
