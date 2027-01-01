//! Pictures of parts of a page, as view transitions show them.

use crate::painter::{Painter, scaled};
use crate::plane::Plane;
use crate::{Picture, Shot, Stage};
use css::stage::Part;
use css::transform::Matrix as Space;
use css::{Property, Word, cascade::PseudoKey};
use layout::tree::{BoxId, Captured, Kind, Shown};
use layout::{Place, Step, View, effects};
use paint::{Area, Matrix, Paint, Projection, Rect, Smoothing, Source, Tile};
use std::ops::Range;
use std::sync::Arc;

/// How far around what is seen a picture is painted, in pixels.
const SPARE: f32 = 32.0;
/// How much finer than the page a picture can be.
const FINEST: f64 = 8.0;
/// How many pixels a picture that is finer than the page may have.
const ROOM: f64 = 1e7;

/// Returns a place moved by a map.
fn moved(place: &Place, by: &Space) -> Place {
    Place {
        x: 0.0,
        y: 0.0,
        map: Some(by.after(&place.matrix())),
    }
}

/// How fine a picture is and where its pixels are.
#[derive(Clone, Copy, Debug)]
pub struct Grain {
    /// How many pixels there are for a pixel of the page, across and down.
    pub scale: (f64, f64),
    /// How far the corner is from the corner of a pixel, in pixels.
    pub shift: (f64, f64),
    /// How many pixels there are for a pixel of the page elsewhere.
    pub usual: f64,
    /// The colour behind the page.
    pub base: [u8; 4],
}

impl Grain {
    /// Makes one for something that a map of the plane shows on pixels. Pixels
    /// are kept in line with it unless it turns things. `usual` is how fine the
    /// page is and `base` the colour behind it.
    pub fn of(map: [f64; 6], usual: f64, base: [u8; 4]) -> Grain {
        let [a, b, c, d, e, f] = map;
        let side = |x: f64, y: f64| {
            let length = x.hypot(y);
            let is_usual = !length.is_finite() || (length / usual - 1.0).abs() < 1e-3;
            if is_usual {
                usual
            } else {
                length.clamp(usual / 64.0, usual * FINEST)
            }
        };
        let scale = (side(a, b), side(c, d));
        let is_straight = b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0;
        let is_whole = scale == (usual, usual) && e.is_finite() && f.is_finite();
        let shift = match is_straight && is_whole {
            true => (e - e.floor(), f - f.floor()),
            false => (0.0, 0.0),
        };
        Grain {
            scale,
            shift,
            usual,
            base,
        }
    }

    /// Returns one that is as much coarser as it has to be for a picture of some
    /// pixels to have room, but not coarser than the page.
    fn within(&self, pixels: f64) -> Grain {
        let share = (ROOM / pixels.max(1.0)).sqrt().min(1.0);
        let side = |scale: f64| (scale * share).max(self.usual.min(scale));
        let scale = (side(self.scale.0), side(self.scale.1));
        let shift = match scale == self.scale {
            true => self.shift,
            false => (0.0, 0.0),
        };
        Grain {
            scale,
            shift,
            ..*self
        }
    }

    /// Returns the map from the picture to its pixels.
    fn map(&self) -> Plane {
        let (x, y) = self.scale;
        let scaling = Plane::of(&Space::scaling(x, y, 1.0));
        Plane::translation(self.shift.0, self.shift.1).after(&scaling)
    }
}

/// Paints pictures of the page or of boxes, each as far as it is in a rectangle
/// of the picture.
pub fn pictures(
    view: &View,
    stage: &dyn Stage,
    list: &[(Shown, [f64; 4], Grain)],
    captured: &Captured,
) -> Vec<Option<Picture>> {
    let shot = Shot {
        area: [0.0, 0.0, 1.0, 1.0],
        scale: 1.0,
        base: [0; 4],
    };
    let mut painter = Painter::new(view, stage, &shot, false);
    let all = list.iter();
    all.map(|(shown, limit, grain)| {
        let [x, y, width, height] = limit.map(|side| side as f32);
        painter.picture_of(*shown, captured, Rect::new(x, y, width, height), grain)
    })
    .collect()
}

impl Painter<'_> {
    /// Paints a picture of the page or a box, as far as it is in a rectangle.
    fn picture_of(
        &mut self,
        shown: Shown,
        captured: &Captured,
        limit: Rect,
        grain: &Grain,
    ) -> Option<Picture> {
        let steps = self.view.steps_of(shown, captured);
        self.find_isolated(&steps);
        let before = self.scale;
        let (kept, ranges) = match shown {
            Shown::Page => (Vec::new(), None),
            Shown::Box(id) => {
                let (kept, ranges) = self.move_apart(id, &steps);
                (kept, Some(ranges))
            }
        };
        let area = self.pictured_area(&steps, ranges.as_deref(), &limit, grain);
        let pixels = f64::from(area.width()) * f64::from(area.height());
        let grain = &grain.within(pixels);
        let area = self.pictured_area(&steps, ranges.as_deref(), &limit, grain);
        let map = grain.map();
        let found = (!area.is_empty()).then(|| {
            self.pictured.push(shown);
            self.push_layer(area, map);
            if shown == Shown::Page && grain.base[3] > 0 {
                let color = paint::premultiply(grain.base);
                self.layers
                    .last_mut()
                    .expect("it was added")
                    .surface
                    .pixels
                    .fill(color);
            }
            self.walk(&steps);
            let layer = self.layers.pop().expect("it was added");
            self.pictured.pop();
            let ((across, down), (x, y)) = (grain.scale, grain.shift);
            Picture {
                surface: Arc::new(layer.surface),
                rect: [
                    (f64::from(area.left) - x) / across,
                    (f64::from(area.top) - y) / down,
                    f64::from(area.width()) / across,
                    f64::from(area.height()) / down,
                ],
            }
        });
        self.scale = before;
        for (range, places) in kept.into_iter().rev() {
            self.places[range].copy_from_slice(&places);
        }
        found
    }

    /// Returns which pixels a picture needs that shows some spots, or the page
    /// if there are none given, as far as they are in a rectangle. From then on
    /// things are painted as fine as the picture is.
    fn pictured_area(
        &mut self,
        steps: &[Step],
        ranges: Option<&[Range<u32>]>,
        limit: &Rect,
        grain: &Grain,
    ) -> Area {
        let map = grain.map();
        self.scale = grain.scale.0.max(grain.scale.1);
        let Some(limit) = map.flat().map(|flat| limit.mapped(&flat)) else {
            return Area::new(0, 0, 0, 0);
        };
        let ink = match ranges {
            Some(ranges) => self.ink(ranges.to_vec(), &map),
            None => limit,
        };
        let area = self.with_filters(steps, Area::around(&ink));
        area.shared(&Area::around(&limit))
    }

    /// Grows an area by what the filters of boxes that are painted add.
    fn with_filters(&self, steps: &[Step], area: Area) -> Area {
        let mut far = [0.0f32; 4];
        for step in steps {
            let Step::Enter(spot) = step else { continue };
            let style = self.style(*spot);
            let value = style.get(Property::FILTER);
            if value.is(Word::NONE) {
                continue;
            }
            let own = effects::filters(value, &self.around(style));
            let own: Vec<_> = own
                .into_iter()
                .map(|own| scaled(own, self.scale as f32))
                .collect();
            let grown = paint::grown_by_filter(&own);
            far = std::array::from_fn(|side| far[side].max(grown[side]));
        }
        Area::new(
            area.left.saturating_sub(far[0].ceil() as i32),
            area.top.saturating_sub(far[1].ceil() as i32),
            area.right.saturating_add(far[2].ceil() as i32),
            area.bottom.saturating_add(far[3].ceil() as i32),
        )
    }

    /// Changes the places of a box and all that is painted with it to those they
    /// have relative to its corner. Returns the places before and the spots.
    #[allow(clippy::type_complexity)]
    fn move_apart(
        &mut self,
        id: BoxId,
        steps: &[Step],
    ) -> (Vec<(Range<usize>, Vec<Place>)>, Vec<Range<u32>>) {
        let view = self.view;
        let own = view.pieces_of(id);
        let places: Vec<_> = own.iter().map(|spot| view.page_place(*spot)).collect();
        let left = places.iter().map(|at| at.x.to_f64());
        let left = left.fold(f64::INFINITY, f64::min);
        let top = places.iter().map(|at| at.y.to_f64());
        let top = top.fold(f64::INFINITY, f64::min);
        let mut kept: Vec<(Range<usize>, Vec<Place>)> = Vec::new();
        let mut ranges: Vec<Range<u32>> = Vec::new();
        let first = own.first().map(|spot| {
            let place = &self.places[*spot as usize];
            let (x, y) = (left - places[0].x.to_f64(), top - places[0].y.to_f64());
            place.matrix().after(&Space::translation(x, y, 0.0))
        });
        for (spot, at) in own.iter().zip(&places) {
            let (x, y) = (at.x.to_f64() - left, at.y.to_f64() - top);
            let mut inside = view.places_in(self.stage, *spot);
            for place in &mut inside {
                match &mut place.map {
                    Some(map) => *map = Space::translation(x, y, 0.0).after(map),
                    None => {
                        place.x += x;
                        place.y += y;
                    }
                }
            }
            let range = *spot..view.spot(*spot).end;
            self.replace_places(range.clone(), inside, &mut kept);
            ranges.push(range);
        }
        let back = first.and_then(|first| first.inverse());
        for step in steps {
            let Step::Decor(spot) = step else { continue };
            if ranges.iter().any(|range| range.contains(spot)) {
                continue;
            }
            let range = *spot..view.spot(*spot).end;
            let before = &self.places[range.start as usize..range.end as usize];
            let Some(back) = &back else { continue };
            let inside = before.iter().map(|place| moved(place, back)).collect();
            self.replace_places(range.clone(), inside, &mut kept);
            ranges.push(range);
        }
        (kept, ranges)
    }

    /// Changes the places of some spots and keeps those they had.
    fn replace_places(
        &mut self,
        range: Range<u32>,
        places: Vec<Place>,
        kept: &mut Vec<(Range<usize>, Vec<Place>)>,
    ) {
        let range = range.start as usize..range.end as usize;
        kept.push((range.clone(), self.places[range.clone()].to_vec()));
        self.places[range].copy_from_slice(&places);
    }

    /// Returns how far the picture of a view transition in a spot reaches out of
    /// its box, or nothing for other boxes.
    pub(crate) fn picture_reach(&self, spot: u32) -> Option<f32> {
        let fragment = &self.spot(spot).fragment;
        let own = &self.view.tree[fragment.id];
        let Some(PseudoKey::Transition(part, Some(name))) = own.pseudo else {
            return None;
        };
        let Kind::Replaced(natural) = &own.kind else {
            return None;
        };
        if own.style.word(Property::OVERFLOW_X) != Word::VISIBLE {
            return Some(0.0);
        }
        if let Some(known) = self.reaches.borrow().get(&fragment.id) {
            return Some(*known);
        }
        self.reaches.borrow_mut().insert(fragment.id, 0.0);
        let (width, height) = (natural.width? as f32, natural.height? as f32);
        let rect = if part == Part::Old {
            let picture = self.stage.old_picture(own.node?, name)?;
            let [x, y, width, height] = picture.rect.map(|side| side as f32);
            Rect::new(x, y, width, height)
        } else {
            self.shown_ink(*self.view.tree.shows.get(&fragment.id)?)
                .unwrap_or_else(|| Rect::new(0.0, 0.0, width, height))
        };
        let far = [
            -rect.x,
            -rect.y,
            rect.right() - width,
            rect.bottom() - height,
        ];
        let far = far.into_iter().fold(0.0, f32::max);
        let (wide, high) = (
            fragment.size.width.to_f32() / width.max(1.0),
            fragment.size.height.to_f32() / height.max(1.0),
        );
        let spare = own.view_part().map_or(0.0, |_| width.max(height));
        let reach = (far + spare) * wide.max(high).max(1.0);
        self.reaches.borrow_mut().insert(fragment.id, reach);
        Some(reach)
    }

    /// Returns the rectangle a picture of a box is painted in, from the corner
    /// of the box, or nothing for the page.
    fn shown_ink(&self, shown: Shown) -> Option<Rect> {
        let Shown::Box(id) = shown else { return None };
        let spots = self.view.pieces_of(id);
        let ranges = spots.iter().map(|spot| *spot..self.spot(*spot).end);
        let ink = self.ink(ranges.collect(), &Plane::IDENTITY);
        let bounds = spots.iter().map(|spot| {
            let size = self.spot(*spot).fragment.size;
            let whole = Rect::new(0.0, 0.0, size.width.to_f32(), size.height.to_f32());
            Plane::of_place(&self.places[*spot as usize]).bounds(&whole)
        });
        let own = bounds.reduce(|one, other| one.joined(&other))?;
        Some(Rect::new(
            ink.x - own.x,
            ink.y - own.y,
            ink.width,
            ink.height,
        ))
    }

    /// Reports whether a box is shown as a picture and not where it is.
    pub(crate) fn is_captured(&self, spot: u32) -> bool {
        let boxes = &self.view.tree.captured.boxes;
        !boxes.is_empty() && boxes.contains_key(&self.spot(spot).fragment.id)
    }

    /// Paints a box as it was before the page is changed for its view
    /// transition.
    pub(crate) fn frozen(&mut self, spot: u32) {
        let own = &self.view.tree[self.spot(spot).fragment.id];
        let picture = own.node.and_then(|node| self.stage.frozen_picture(node));
        let Some((picture, matrix)) = picture.zip(self.matrix(spot)) else {
            return;
        };
        let (width, height) = (picture.surface.width as f32, picture.surface.height as f32);
        let [x, y, wide, high] = picture.rect.map(|side| side as f32);
        let map = matrix.after(&Matrix {
            xx: wide / width,
            yx: 0.0,
            xy: 0.0,
            yy: high / height,
            dx: x,
            dy: y,
        });
        let paint = Paint::new(Source::Tile(Tile {
            surface: picture.surface,
            part: [0.0, 0.0, width, height],
            projection: Projection::from(&map),
            repeats: (false, false),
            smoothing: Smoothing::Smooth,
        }));
        self.fill_rect(&Rect::new(x, y, wide, high), &matrix, &paint);
    }

    /// Returns what a picture of a view transition shows, and where the pixels
    /// are, for one that lies in `place`. Returns nothing for other pictures.
    pub(crate) fn transition_picture(
        &mut self,
        spot: u32,
        place: &Rect,
        matrix: &Matrix,
    ) -> Option<Option<(Arc<paint::Surface>, Rect)>> {
        let own = &self.view.tree[self.spot(spot).fragment.id];
        let Some(PseudoKey::Transition(part, Some(name))) = own.pseudo else {
            return None;
        };
        let Kind::Replaced(natural) = &own.kind else {
            return Some(None);
        };
        let size = natural.width.zip(natural.height);
        let Some((width, height)) = size.filter(|(width, height)| width.min(*height) > 0.0) else {
            return Some(None);
        };
        let shares = |room: f32, whole: f64| {
            let is_same = (f64::from(room) - whole).abs() < 1.0;
            if is_same { 1.0 } else { room / whole as f32 }
        };
        let (across, down) = (shares(place.width, width), shares(place.height, height));
        let picture = if part == Part::Old {
            self.stage.old_picture(own.node?, name)
        } else {
            let shown = *self.view.tree.shows.get(&self.spot(spot).fragment.id)?;
            let area = self.clip_area();
            let back = paint::invert(matrix);
            let limit = back.map(|back| {
                let area = Rect::new(
                    area.left as f32,
                    area.top as f32,
                    area.width() as f32,
                    area.height() as f32,
                );
                let seen = area.mapped(&back);
                Rect::new(
                    (seen.x - place.x) / across,
                    (seen.y - place.y) / down,
                    seen.width / across,
                    seen.height / down,
                )
                .grown(SPARE)
            });
            let limit = match (limit, shown) {
                (Some(limit), Shown::Page) => {
                    limit.shared(&Rect::new(0.0, 0.0, width as f32, height as f32))
                }
                (Some(limit), Shown::Box(_)) => limit,
                (None, _) => return Some(None),
            };
            let captured = &self.view.tree.captured;
            let [a, b, c, d, e, f] = [
                matrix.xx, matrix.yx, matrix.xy, matrix.yy, matrix.dx, matrix.dy,
            ]
            .map(f64::from);
            let shown_by = [
                a * f64::from(across),
                b * f64::from(across),
                c * f64::from(down),
                d * f64::from(down),
                a * f64::from(place.x) + c * f64::from(place.y) + e,
                b * f64::from(place.x) + d * f64::from(place.y) + f,
            ];
            let grain = Grain::of(shown_by, self.scale, self.base);
            self.picture_of(shown, captured, limit, &grain)
        };
        Some(picture.map(|picture| {
            let [x, y, wide, high] = picture.rect.map(|side| side as f32);
            let rect = Rect::new(
                place.x + x * across,
                place.y + y * down,
                wide * across,
                high * down,
            );
            (picture.surface, rect)
        }))
    }
}
