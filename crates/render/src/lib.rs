//! Paints pages that were laid out.

mod border;
mod change;
mod control;
mod decor;
mod gaps;
pub mod gradient;
mod outline;
mod painter;
pub mod plane;
pub mod svg;
mod text;
pub mod trace;

use dom::NodeRef;
use layout::View;
use layout::tree::Page;
use paint::{Matrix, Surface};
use std::sync::Arc;

/// What painting asks about a page.
pub trait Stage: Page {
    /// Returns what an element such as a picture, drawing or frame shows.
    /// `size` is how many pixels it takes. If `is_smooth` is set, it may have
    /// fewer pixels than it could, but not fewer than that.
    fn shown(&self, node: NodeRef, size: (u32, u32), is_smooth: bool) -> Option<Arc<Surface>>;

    /// Draws a document made of shapes with a size in pixels of the page, onto
    /// some number of pixels.
    fn drawn(&self, document: NodeRef, size: (f64, f64), pixels: (u32, u32)) -> Arc<Surface>;

    /// Returns the whole address for one that is written in an element.
    fn address(&self, near: NodeRef, address: &str) -> Option<String>;

    /// Returns the element an address such as `#name` points to.
    fn target(&self, near: Option<NodeRef>, address: &str) -> Option<NodeRef>;
}

/// What part of a page is painted, and how.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Shot {
    /// The part of the window, as `x`, `y`, width and height. It may be
    /// larger than the window.
    pub area: [f64; 4],
    /// How many pixels a pixel of the page has.
    pub scale: f64,
    /// The color below everything.
    pub base: [u8; 4],
}

/// Draws an `svg` element with a size in pixels of the page onto some number of
/// pixels.
pub fn draw(stage: &dyn Stage, root: NodeRef, size: (f64, f64), pixels: (u32, u32)) -> Surface {
    let view = View::new(stage, None);
    let shot = Shot {
        area: [0.0, 0.0, f64::from(pixels.0), f64::from(pixels.1)],
        scale: 1.0,
        base: [0; 4],
    };
    let mut painter = painter::Painter::new(&view, stage, &shot, false);
    painter.scale = f64::from(pixels.0) / size.0.max(1e-6);
    let matrix = Matrix {
        xx: (f64::from(pixels.0) / size.0.max(1e-6)) as f32,
        yy: (f64::from(pixels.1) / size.1.max(1e-6)) as f32,
        ..Matrix::IDENTITY
    };
    painter.drawing(root, size, &matrix);
    painter.end()
}

/// Paints a page.
pub fn paint(view: &View, stage: &dyn Stage, shot: &Shot) -> Surface {
    painter::Painter::new(view, stage, shot, false).run()
}

/// Paints a part of a page as shapes that are noted, not as pixels. The base
/// color of the shot is not painted. `has_backgrounds` is whether backgrounds
/// are painted where styles do not insist on them.
pub fn record(view: &View, stage: &dyn Stage, shot: &Shot, has_backgrounds: bool) -> Surface {
    let mut painter = painter::Painter::new(view, stage, shot, true);
    painter.omits_backgrounds = !has_backgrounds;
    painter.run()
}
