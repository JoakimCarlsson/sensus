//! Changing surfaces as filters of CSS do.

use crate::blur::blur;
use crate::raster::Area;
use crate::surface::{Clip, Surface, scale};
use crate::{Blend, Pixel, premultiply, unpremultiply};
use std::sync::Arc;

/// A change of a surface.
#[derive(Clone, PartialEq, Debug)]
pub enum Filter {
    /// Blurs by standard deviations across and down.
    Blur(f32, f32),
    /// Mixes the parts of colors, which are not multiplied by alpha and go up
    /// to 1. Has four rows of five numbers, the last one of which is added.
    Mix([f32; 20]),
    /// Looks up red, green, blue and alpha, which are not multiplied by it, in
    /// tables.
    Look(Arc<[[u8; 256]; 4]>),
    /// Puts a shadow below. Has how far right and down it is, its standard
    /// deviation and its color.
    Shadow(f32, f32, f32, [u8; 4]),
}

/// Returns how far a filter spreads pixels to the left, up, right and down.
pub fn grown(filters: &[Filter]) -> [f32; 4] {
    let mut out = [0.0f32; 4];
    for filter in filters {
        let own = match filter {
            Filter::Blur(across, down) => {
                let (across, down) = (across * 3.0, down * 3.0);
                [across, down, across, down]
            }
            Filter::Shadow(x, y, deviation, _) => {
                let far = deviation * 3.0;
                [far - x, far - y, far + x, far + y].map(|side| side.max(0.0))
            }
            _ => [0.0; 4],
        };
        out.iter_mut().zip(own).for_each(|(side, own)| *side += own);
    }
    out.map(f32::ceil)
}

/// Returns a surface that has one color wherever another one has any, as
/// strong as it is there.
pub fn tinted(surface: &Surface, color: [u8; 4]) -> Surface {
    let color = premultiply(color);
    let tint = |pixel: &Pixel| scale(color, u32::from(pixel[3]));
    Surface {
        width: surface.width,
        height: surface.height,
        pixels: surface.pixels.iter().map(tint).collect(),
        record: None,
    }
}

/// Changes a surface.
pub fn apply(surface: &mut Surface, filters: &[Filter]) {
    if !filters.is_empty() {
        surface.rasterize();
    }
    for filter in filters {
        match filter {
            Filter::Blur(across, down) => blur(surface, *across, *down),
            Filter::Mix(numbers) => {
                for pixel in &mut surface.pixels {
                    let own = unpremultiply(*pixel).map(|part| f32::from(part) / 255.0);
                    let mixed = std::array::from_fn(|row| {
                        let row = &numbers[row * 5..row * 5 + 5];
                        let sum: f32 = row.iter().zip(own).map(|(by, part)| by * part).sum();
                        ((sum + row[4]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                    });
                    *pixel = premultiply(mixed);
                }
            }
            Filter::Look(tables) => {
                for pixel in &mut surface.pixels {
                    let own = unpremultiply(*pixel);
                    let found = std::array::from_fn(|at| tables[at][usize::from(own[at])]);
                    *pixel = premultiply(found);
                }
            }
            Filter::Shadow(x, y, deviation, color) => {
                let mut shadow = tinted(surface, *color);
                blur(&mut shadow, *deviation, *deviation);
                let mut out = Surface::new(surface.width, surface.height);
                let clip = Clip::new(Area::new(0, 0, i32::MAX, i32::MAX));
                let (x, y) = (x.round() as i32, y.round() as i32);
                out.draw(&Arc::new(shadow), x, y, 1.0, Blend::Over, &clip);
                let own = Arc::new(std::mem::take(surface));
                out.draw(&own, 0, 0, 1.0, Blend::Over, &clip);
                *surface = out;
            }
        }
    }
}
