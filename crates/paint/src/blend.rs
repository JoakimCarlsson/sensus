//! Putting colors onto each other.

use crate::{Pixel, div255};

/// How colors are put onto those that are there.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Blend {
    /// Over them.
    #[default]
    Over,
    /// Only where something is.
    In,
    /// Only where nothing is.
    Out,
    /// Over them, only where something is.
    Atop,
    /// Below them.
    Below,
    /// Keeps what is there where the new is.
    KeepIn,
    /// Keeps what is there where the new is not.
    KeepOut,
    /// Below them, only where the new is.
    KeepAtop,
    /// Either where the other is not.
    Xor,
    /// Instead of them.
    Copy,
    /// Adds both.
    Add,
    /// Removes everything.
    Clear,
    /// Multiplies both.
    Multiply,
    /// Multiplies what both lack.
    Screen,
    /// Multiplies or screens, by what is there.
    Overlay,
    /// The darker one.
    Darken,
    /// The lighter one.
    Lighten,
    /// Brightens what is there.
    ColorDodge,
    /// Darkens what is there.
    ColorBurn,
    /// Multiplies or screens, by the new.
    HardLight,
    /// A softer way of that.
    SoftLight,
    /// What both differ.
    Difference,
    /// What both differ, softer.
    Exclusion,
    /// The hue of the new.
    Hue,
    /// The saturation of the new.
    Saturation,
    /// The hue and saturation of the new.
    Color,
    /// The luminosity of the new.
    Luminosity,
}

impl Blend {
    /// Reports whether it also changes pixels where nothing new is.
    pub fn is_unbounded(self) -> bool {
        use Blend::{Clear, Copy, In, KeepAtop, KeepIn, Out};
        matches!(self, In | Out | KeepIn | KeepAtop | Copy | Clear)
    }

    /// Returns the way with a name of CSS or canvas.
    pub fn named(name: &str) -> Option<Blend> {
        Some(match name {
            "source-over" | "normal" => Blend::Over,
            "source-in" => Blend::In,
            "source-out" => Blend::Out,
            "source-atop" => Blend::Atop,
            "destination-over" => Blend::Below,
            "destination-in" => Blend::KeepIn,
            "destination-out" => Blend::KeepOut,
            "destination-atop" => Blend::KeepAtop,
            "xor" => Blend::Xor,
            "copy" => Blend::Copy,
            "lighter" | "plus-lighter" => Blend::Add,
            "clear" => Blend::Clear,
            "multiply" => Blend::Multiply,
            "screen" => Blend::Screen,
            "overlay" => Blend::Overlay,
            "darken" => Blend::Darken,
            "lighten" => Blend::Lighten,
            "color-dodge" => Blend::ColorDodge,
            "color-burn" => Blend::ColorBurn,
            "hard-light" => Blend::HardLight,
            "soft-light" => Blend::SoftLight,
            "difference" => Blend::Difference,
            "exclusion" => Blend::Exclusion,
            "hue" => Blend::Hue,
            "saturation" => Blend::Saturation,
            "color" => Blend::Color,
            "luminosity" => Blend::Luminosity,
            _ => return None,
        })
    }

    /// Puts a color onto another one.
    #[inline]
    pub fn mix(self, top: Pixel, below: Pixel) -> Pixel {
        let (high, low) = (u32::from(top[3]), u32::from(below[3]));
        let sum = |own: u32, other: u32| -> Pixel {
            std::array::from_fn(|at| {
                let both = u32::from(top[at]) * own + u32::from(below[at]) * other;
                div255(both).min(255) as u8
            })
        };
        match self {
            Blend::Over => sum(255, 255 - high),
            Blend::In => sum(low, 0),
            Blend::Out => sum(255 - low, 0),
            Blend::Atop => sum(low, 255 - high),
            Blend::Below => sum(255 - low, 255),
            Blend::KeepIn => sum(0, high),
            Blend::KeepOut => sum(0, 255 - high),
            Blend::KeepAtop => sum(255 - low, high),
            Blend::Xor => sum(255 - low, 255 - high),
            Blend::Copy => top,
            Blend::Add => std::array::from_fn(|at| top[at].saturating_add(below[at])),
            Blend::Clear => [0; 4],
            _ => self.mix_colors(top, below),
        }
    }

    /// Puts a color onto another one in a way that changes the color.
    fn mix_colors(self, top: Pixel, below: Pixel) -> Pixel {
        if top[3] == 0 {
            return below;
        }
        if below[3] == 0 {
            return top;
        }
        let part = |value: u8| f32::from(value) / 255.0;
        let (high, low) = (part(top[3]), part(below[3]));
        let own: [f32; 3] = std::array::from_fn(|at| (part(top[at]) / high).min(1.0));
        let there: [f32; 3] = std::array::from_fn(|at| (part(below[at]) / low).min(1.0));
        let mixed = match self {
            Blend::Hue => with_light(with_range(own, range(there)), light(there)),
            Blend::Saturation => with_light(with_range(there, range(own)), light(there)),
            Blend::Color => with_light(own, light(there)),
            Blend::Luminosity => with_light(there, light(own)),
            _ => std::array::from_fn(|at| self.mix_part(own[at], there[at])),
        };
        let alpha = high + low - high * low;
        let finish = |value: f32| (value * 255.0 + 0.5) as u8;
        let mut out = [0, 0, 0, finish(alpha)];
        for at in 0..3 {
            let sum = (1.0 - low) * part(top[at])
                + (1.0 - high) * part(below[at])
                + high * low * mixed[at];
            out[at] = finish(sum.clamp(0.0, alpha));
        }
        out
    }

    /// Mixes red, green or blue of two colors.
    fn mix_part(self, top: f32, below: f32) -> f32 {
        let hard = |top: f32, below: f32| {
            if top <= 0.5 {
                2.0 * top * below
            } else {
                let own = 2.0 * top - 1.0;
                own + below - own * below
            }
        };
        match self {
            Blend::Multiply => top * below,
            Blend::Screen => top + below - top * below,
            Blend::Overlay => hard(below, top),
            Blend::Darken => top.min(below),
            Blend::Lighten => top.max(below),
            Blend::ColorDodge if below == 0.0 => 0.0,
            Blend::ColorDodge if top >= 1.0 => 1.0,
            Blend::ColorDodge => (below / (1.0 - top)).min(1.0),
            Blend::ColorBurn if below >= 1.0 => 1.0,
            Blend::ColorBurn if top <= 0.0 => 0.0,
            Blend::ColorBurn => 1.0 - ((1.0 - below) / top).min(1.0),
            Blend::HardLight => hard(top, below),
            Blend::SoftLight if top <= 0.5 => below - (1.0 - 2.0 * top) * below * (1.0 - below),
            Blend::SoftLight => {
                let own = if below <= 0.25 {
                    ((16.0 * below - 12.0) * below + 4.0) * below
                } else {
                    below.sqrt()
                };
                below + (2.0 * top - 1.0) * (own - below)
            }
            Blend::Difference => (top - below).abs(),
            Blend::Exclusion => top + below - 2.0 * top * below,
            _ => top,
        }
    }
}

/// Returns how light a color is.
fn light([red, green, blue]: [f32; 3]) -> f32 {
    0.3 * red + 0.59 * green + 0.11 * blue
}

/// Returns how far the parts of a color are apart.
fn range([red, green, blue]: [f32; 3]) -> f32 {
    red.max(green).max(blue) - red.min(green).min(blue)
}

/// Returns a color with another lightness.
fn with_light(color: [f32; 3], wanted: f32) -> [f32; 3] {
    let by = wanted - light(color);
    let color = color.map(|part| part + by);
    let own = light(color);
    let low = color[0].min(color[1]).min(color[2]);
    let high = color[0].max(color[1]).max(color[2]);
    color.map(|part| {
        let mut part = part;
        if low < 0.0 {
            part = own + (part - own) * own / (own - low);
        }
        if high > 1.0 {
            part = own + (part - own) * (1.0 - own) / (high - own);
        }
        part
    })
}

/// Returns a color whose parts are a given range apart.
fn with_range(color: [f32; 3], wanted: f32) -> [f32; 3] {
    let low = color[0].min(color[1]).min(color[2]);
    let own = range(color);
    if own <= 0.0 {
        return [0.0; 3];
    }
    color.map(|part| (part - low) * wanted / own)
}
