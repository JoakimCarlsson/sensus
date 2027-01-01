//! Drawing glyphs.

use crate::raster::{Area, Mask, Raster, Rule};
use crate::record::Op;
use crate::source::{Projection, Smoothing, Source, Tile};
use crate::stroke::{Stroke, stroke};
use crate::surface::{Clip, Paint, Surface};
use crate::{Rect, add_rect};
use font::{Face, Font, Matrix, Outline, Point, Segment};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// The most bytes of masks that are kept.
const MOST_KEPT: usize = 8 << 20;
/// Above this size in pixels glyphs are not kept.
const LARGE: f32 = 200.0;

/// Glyphs of one font.
#[derive(Clone, Copy)]
pub struct Run<'a> {
    /// The font.
    pub font: &'a Font,
    /// Its size.
    pub size: f32,
    /// How far glyphs lean to the right, as a share of their height.
    pub lean: f32,
    /// How much bolder glyphs are made, as a share of the size.
    pub bold: f32,
    /// The glyphs with where they are, down from the top.
    pub glyphs: &'a [(u16, Point)],
    /// What each glyph stands for, for text that can be selected. Empty if
    /// that does not matter.
    pub text: &'a [Box<str>],
}

/// What a kept mask is for.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    /// The address of the face.
    face: usize,
    /// The places of its axes.
    places: Vec<u32>,
    /// The glyph.
    glyph: u16,
    /// The map from the units of the font to pixels.
    map: [u32; 4],
    /// How much bolder it is.
    bold: u32,
    /// Where in a pixel it starts, in quarters.
    part: (u8, u8),
}

/// Masks and pictures of glyphs.
#[derive(Default)]
struct Kept {
    /// The masks with the faces they are from.
    masks: HashMap<Key, (Arc<Face>, Rc<Mask>)>,
    /// How many bytes the masks have.
    bytes: usize,
    /// Pictures by the address of the face, the glyph and their size.
    pictures: HashMap<(usize, u16, u32), (Arc<Face>, Option<Arc<Surface>>)>,
}

thread_local! {
    /// What this thread has drawn lately.
    static KEPT: RefCell<Kept> = RefCell::default();
}

/// Returns the outline of a glyph with its size, down from the base line.
pub fn glyph_outline(run: &Run<'_>, glyph: u16) -> Outline {
    let mut outline = run.font.face.outline(glyph, &run.font.places);
    let scale = run.size / run.font.face.units;
    outline.transform(&Matrix {
        xx: scale,
        yx: 0.0,
        xy: scale * run.lean,
        yy: -scale,
        dx: 0.0,
        dy: 0.0,
    });
    if run.bold > 0.0 {
        let pen = Stroke {
            width: run.size * run.bold,
            ..Stroke::default()
        };
        outline
            .segments
            .extend(stroke(&outline, &pen, 1.0).segments);
    }
    outline
}

/// Moves the corners of an outline to the corners of pixels.
fn square_up(outline: &mut Outline) {
    let snap = |point: &mut Point| {
        point.x = (point.x - 0.5).ceil();
        point.y = (point.y - 0.5).ceil();
    };
    for segment in &mut outline.segments {
        match segment {
            Segment::Move(to) | Segment::Line(to) => snap(to),
            Segment::Quad(one, to) => [one, to].into_iter().for_each(snap),
            Segment::Cubic(one, two, to) => [one, two, to].into_iter().for_each(snap),
            Segment::Close => {}
        }
    }
}

/// Draws glyphs.
pub fn draw_glyphs(
    surface: &mut Surface,
    run: &Run<'_>,
    matrix: &Matrix,
    paint: &Paint,
    clip: &Clip,
) {
    if let Some(record) = &mut surface.record {
        if !clip.area.is_empty() {
            record.ops.push(Op::Glyphs {
                font: run.font.clone(),
                size: run.size,
                lean: run.lean,
                bold: run.bold,
                glyphs: run.glyphs.to_vec(),
                text: run.text.to_vec(),
                matrix: *matrix,
                paint: paint.clone(),
                clip: clip.clone(),
            });
        }
        return;
    }
    let face = &run.font.face;
    let has_colors = face.has_colors();
    let large = run.size * matrix.xx.hypot(matrix.yx).max(matrix.xy.hypot(matrix.yy));
    if !large.is_finite() {
        return;
    }
    let is_level = matrix.yx == 0.0 && matrix.xy == 0.0 || matrix.xx == 0.0 && matrix.yy == 0.0;
    let is_blocky = is_level && run.lean == 0.0 && run.bold == 0.0 && face.is_blocky();
    for (glyph, point) in run.glyphs {
        if has_colors && draw_colors(surface, run, *glyph, *point, matrix, paint, clip) {
            continue;
        }
        let place = matrix.apply(*point);
        if is_blocky {
            let own = Matrix {
                dx: place.x,
                dy: place.y,
                ..*matrix
            };
            let mut outline = glyph_outline(run, *glyph);
            outline.transform(&own);
            square_up(&mut outline);
            surface.fill(&outline, &Matrix::IDENTITY, Rule::NonZero, paint, clip);
            continue;
        }
        if large > LARGE {
            let outline = glyph_outline(run, *glyph);
            let own = Matrix {
                dx: place.x,
                dy: place.y,
                ..*matrix
            };
            surface.fill(&outline, &own, Rule::NonZero, paint, clip);
            continue;
        }
        if !place.x.is_finite() || !place.y.is_finite() || place.x.abs().max(place.y.abs()) > 1e6 {
            continue;
        }
        let is_level = matrix.yx == 0.0 && matrix.xy == 0.0 && large < 32.0;
        let (x, y) = if is_level {
            (place.x.round(), place.y.round())
        } else {
            (place.x + 0.125, place.y + 0.125)
        };
        let part = (((x - x.floor()) * 4.0) as u8, ((y - y.floor()) * 4.0) as u8);
        let key = Key {
            face: Arc::as_ptr(face).addr(),
            places: run
                .font
                .places
                .iter()
                .map(|place| place.to_bits())
                .collect(),
            glyph: *glyph,
            map: [
                matrix.xx * run.size,
                matrix.yx * run.size,
                matrix.xy * run.size,
                matrix.yy * run.size,
            ]
            .map(f32::to_bits),
            bold: (run.bold.to_bits() >> 8) ^ run.lean.to_bits(),
            part,
        };
        let mask = KEPT.with_borrow_mut(|kept| kept.mask(key, run, *glyph, matrix, part));
        if !mask.covers.is_empty() {
            surface.fill_mask(&mask, x.floor() as i32, y.floor() as i32, paint, clip);
        }
    }
}

impl Kept {
    /// Returns the mask of a glyph.
    fn mask(
        &mut self,
        key: Key,
        run: &Run<'_>,
        glyph: u16,
        matrix: &Matrix,
        part: (u8, u8),
    ) -> Rc<Mask> {
        if let Some((_, mask)) = self.masks.get(&key) {
            return Rc::clone(mask);
        }
        let mut outline = glyph_outline(run, glyph);
        outline.transform(&Matrix {
            dx: f32::from(part.0) / 4.0,
            dy: f32::from(part.1) / 4.0,
            ..*matrix
        });
        let area = outline.bounds().map_or(Area::default(), |(low, high)| {
            Area::around(&Rect::new(low.x, low.y, high.x - low.x, high.y - low.y))
        });
        let mut raster = Raster::new(area);
        raster.add(&outline, &Matrix::IDENTITY);
        let mask = Rc::new(raster.mask(Rule::NonZero));
        if self.bytes > MOST_KEPT {
            self.masks.clear();
            self.bytes = 0;
        }
        self.bytes += mask.covers.len() + 128;
        let face = Arc::clone(&run.font.face);
        self.masks.insert(key, (face, Rc::clone(&mask)));
        mask
    }

    /// Returns the picture of a glyph.
    fn picture(
        &mut self,
        face: &Arc<Face>,
        glyph: u16,
        size: f32,
        data: &[u8],
    ) -> Option<Arc<Surface>> {
        let key = (Arc::as_ptr(face).addr(), glyph, size.to_bits());
        if self.pictures.len() > 1000 {
            self.pictures.clear();
        }
        let entry = self.pictures.entry(key).or_insert_with(|| {
            let picture = image::read(data).ok();
            let surface = picture.map(|picture| Arc::new(Surface::from_bitmap(picture.bitmap)));
            (Arc::clone(face), surface)
        });
        entry.1.clone()
    }
}

/// Draws a glyph with its own colors and reports whether it has any.
fn draw_colors(
    surface: &mut Surface,
    run: &Run<'_>,
    glyph: u16,
    point: Point,
    matrix: &Matrix,
    paint: &Paint,
    clip: &Clip,
) -> bool {
    let face = &run.font.face;
    let palette = run.font.palette.as_deref().map(Vec::as_slice);
    let layers = face.layers(glyph, palette);
    let moved = matrix.after(&Matrix {
        dx: point.x,
        dy: point.y,
        ..Matrix::IDENTITY
    });
    for layer in &layers {
        let outline = glyph_outline(run, layer.glyph);
        let own = Paint {
            source: match layer.color {
                Some(color) => Source::Color(crate::premultiply(color)),
                None => paint.source.clone(),
            },
            ..paint.clone()
        };
        surface.fill(&outline, &moved, Rule::NonZero, &own, clip);
    }
    if !layers.is_empty() {
        return true;
    }
    let Some(picture) = face.picture(glyph, run.size) else {
        return false;
    };
    let own = KEPT.with_borrow_mut(|kept| kept.picture(face, glyph, picture.size, picture.data));
    let Some(own) = own else {
        return false;
    };
    let scale = run.size / picture.size;
    let (width, height) = (own.width as f32, own.height as f32);
    let top = if picture.is_from_bottom {
        picture.top + height
    } else {
        picture.top
    };
    let place = moved.after(&Matrix {
        xx: scale,
        yx: 0.0,
        xy: 0.0,
        yy: scale,
        dx: picture.left * scale,
        dy: -top * scale,
    });
    let alpha = match paint.source {
        Source::Color(color) => f32::from(color[3]) / 255.0,
        _ => 1.0,
    };
    let own = Paint {
        source: Source::Tile(Tile {
            surface: own,
            part: [0.0, 0.0, width, height],
            projection: Projection::from(&place),
            repeats: (false, false),
            smoothing: Smoothing::Smooth,
        }),
        alpha: paint.alpha * alpha,
        ..paint.clone()
    };
    let mut outline = Outline::default();
    add_rect(&mut outline, &Rect::new(0.0, 0.0, width, height));
    surface.fill(&outline, &place, Rule::NonZero, &own, clip);
    true
}
