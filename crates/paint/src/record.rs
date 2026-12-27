//! Surfaces that note what is drawn on them instead of coloring pixels, so that
//! it can be written as shapes, and can still be turned into pixels when
//! something needs them.

use crate::glyph::{Run, draw_glyphs};
use crate::raster::{Area, Rule};
use crate::source::{Source, Tile};
use crate::surface::{Clip, Paint, Surface};
use font::{Font, Matrix, Outline, Point};
use std::borrow::Cow;
use std::sync::Arc;

/// The outlines something is cut to, the last one first.
#[derive(PartialEq, Debug)]
pub struct Trail {
    /// The outline.
    pub outline: Outline,
    /// Where it is.
    pub matrix: Matrix,
    /// Which parts of it are inside.
    pub rule: Rule,
    /// The outlines that were there before.
    pub before: Option<Arc<Trail>>,
}

/// One thing that was drawn.
#[derive(Clone, Debug)]
pub enum Op {
    /// An outline that was filled.
    Fill {
        /// The outline.
        outline: Outline,
        /// Where it is.
        matrix: Matrix,
        /// Which parts of it are inside.
        rule: Rule,
        /// How it was painted.
        paint: Paint,
        /// Where that had an effect.
        clip: Clip,
    },
    /// Glyphs of a font.
    Glyphs {
        /// The font.
        font: Font,
        /// Its size.
        size: f32,
        /// How far glyphs lean.
        lean: f32,
        /// How much bolder they are.
        bold: f32,
        /// The glyphs with where they are.
        glyphs: Vec<(u16, Point)>,
        /// What each of them stands for, or nothing if that is not known.
        text: Vec<Box<str>>,
        /// Where they are.
        matrix: Matrix,
        /// How they were painted.
        paint: Paint,
        /// Where that had an effect.
        clip: Clip,
    },
}

/// What was drawn on a surface, in order.
#[derive(Clone, Debug, Default)]
pub struct Record {
    /// The things.
    pub ops: Vec<Op>,
}

impl PartialEq for Record {
    /// Records are equal only if they are the same one.
    fn eq(&self, other: &Record) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Record {}

impl Surface {
    /// Makes a surface that notes what is drawn on it.
    pub fn recording(width: u32, height: u32) -> Surface {
        Surface {
            width,
            height,
            pixels: Vec::new(),
            record: Some(Box::default()),
        }
    }

    /// Makes a surface of the same kind as this one with another size.
    pub fn sibling(&self, width: u32, height: u32) -> Surface {
        match self.record {
            Some(_) => Surface::recording(width, height),
            None => Surface::new(width, height),
        }
    }

    /// Returns a clip of all of the surface.
    pub fn clip(&self) -> Clip {
        Clip {
            is_recorded: self.record.is_some(),
            ..Clip::new(self.area())
        }
    }

    /// Turns a surface that notes what is drawn into one with those pixels.
    /// One with pixels is left as it is.
    pub fn rasterize(&mut self) {
        let Some(record) = self.record.take() else {
            return;
        };
        self.pixels = vec![[0; 4]; self.width as usize * self.height as usize];
        for op in &record.ops {
            self.replay(op);
        }
    }

    /// Returns the surface with pixels.
    pub fn solid(self: &Arc<Surface>) -> Cow<'_, Arc<Surface>> {
        if self.record.is_none() {
            return Cow::Borrowed(self);
        }
        let mut own = (**self).clone();
        own.rasterize();
        Cow::Owned(Arc::new(own))
    }

    /// Draws one thing that was noted onto pixels.
    pub fn replay(&mut self, op: &Op) {
        match op {
            Op::Fill {
                outline,
                matrix,
                rule,
                paint,
                clip,
            } => {
                let clip = clip.rebuilt(self.area());
                self.fill(outline, matrix, *rule, paint, &clip);
            }
            Op::Glyphs {
                font,
                size,
                lean,
                bold,
                glyphs,
                matrix,
                paint,
                clip,
                ..
            } => {
                let clip = clip.rebuilt(self.area());
                let run = Run {
                    font,
                    size: *size,
                    lean: *lean,
                    bold: *bold,
                    glyphs,
                    text: &[],
                };
                draw_glyphs(self, &run, matrix, paint, &clip);
            }
        }
    }
}

impl Clip {
    /// Returns the clip of pixels that a noted one stands for.
    fn rebuilt(&self, whole: Area) -> Clip {
        /// Cuts a clip to a trail, the first outline of it first.
        fn follow(clip: Clip, trail: Option<&Trail>) -> Clip {
            let Some(trail) = trail else {
                return clip;
            };
            let clip = follow(clip, trail.before.as_deref());
            clip.within(&trail.outline, &trail.matrix, trail.rule, true)
        }
        follow(Clip::new(self.area.shared(&whole)), self.trail.as_deref())
    }
}

/// Makes the source of a paint one with pixels.
pub(crate) fn solid_paint(paint: &Paint) -> Option<Paint> {
    let Source::Tile(tile) = &paint.source else {
        return None;
    };
    tile.surface.record.as_ref()?;
    Some(Paint {
        source: Source::Tile(Tile {
            surface: tile.surface.solid().into_owned(),
            ..tile.clone()
        }),
        ..paint.clone()
    })
}
