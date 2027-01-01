//! Paints pages that were laid out.

mod border;
mod change;
mod control;
mod cut;
mod decor;
mod gaps;
pub mod gradient;
mod outline;
mod painter;
pub mod plane;
mod primitives;
mod shaped;
mod snapshot;
mod source;
pub mod svg;
mod text;
pub mod trace;

pub use snapshot::{Grain, pictures};

use css::Property;
use css::style::Style;
use dom::NodeRef;
use layout::View;
use layout::tree::Page;
use paint::{Matrix, Paint, Rect, Surface};
use std::rc::Rc;
use std::sync::Arc;

/// A highlighted part of a text.
#[derive(Clone, Debug)]
pub struct Highlighted {
    /// The first byte in the node.
    pub from: u32,
    /// The byte after the last one.
    pub to: u32,
    /// How it looks.
    pub overlay: css::cascade::Overlay,
}

/// The pixels of a part of a page.
#[derive(Clone, Debug)]
pub struct Picture {
    /// The pixels.
    pub surface: Arc<Surface>,
    /// Where they are in the box they are of, as `x`, `y`, width and height.
    pub rect: [f64; 4],
}

/// What painting asks about a page.
pub trait Stage: Page {
    /// Returns what an element such as a picture, drawing or frame shows.
    /// `size` is how many pixels it takes. If `is_smooth` is set, it may have
    /// fewer pixels than it could, but not fewer than that.
    fn shown(&self, node: NodeRef, size: (u32, u32), is_smooth: bool) -> Option<Arc<Surface>>;

    /// Returns the pixels of the picture at an address a style or a drawing
    /// names, as they are shown now. That is asked only where they are seen.
    fn pixels(&self, address: &str, style: &Rc<Style>) -> Option<Arc<Surface>>;

    /// Returns the highlighted parts of a text, those painted first in front.
    fn highlights(&self, node: NodeRef) -> Vec<Highlighted>;

    /// Reports whether the text in an element is being changed: it has the focus
    /// and is a field or can be edited.
    fn is_edited(&self, node: NodeRef) -> bool;

    /// Draws a document made of shapes with a size in pixels of the page, onto
    /// some number of pixels. `is_dark` says whether what shows it is dark.
    fn drawn(
        &self,
        document: NodeRef,
        size: (f64, f64),
        pixels: (u32, u32),
        is_dark: bool,
    ) -> Arc<Surface>;

    /// Returns the whole address for one that is written in an element.
    fn address(&self, near: NodeRef, address: &str) -> Option<String>;

    /// Returns the element an address such as `#name` points to.
    fn target(&self, near: Option<NodeRef>, address: &str) -> Option<NodeRef>;

    /// Returns the picture of an element as it was before the page is changed for
    /// its view transition.
    fn frozen_picture(&self, _node: NodeRef) -> Option<Picture> {
        None
    }

    /// Returns the picture a view transition of an element has of something with
    /// a name, as that was before.
    fn old_picture(&self, _node: NodeRef, _name: dom::Atom) -> Option<Picture> {
        None
    }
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
    let ground = stage.style(root).rgba(Property::BACKGROUND_COLOR).0;
    let whole = Rect::new(0.0, 0.0, size.0 as f32, size.1 as f32);
    painter.fill_rect(&whole, &matrix, &Paint::color(ground));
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
