//! Pictures, drawings and controls.

use crate::painter::Painter;
use css::style::Style;
use css::{Property, Value, Word};
use layout::Corners;
use layout::fragment::{Extra, Shape};
use layout::tree::{Control, Kind, flag};
use paint::{Blend, Cap, Extend, Gradient, Join, Smoothing, Stroke, Tile};
use paint::{Matrix, Outline, Paint, Point, Projection, Rect, Rule, Segment, Source};
use std::sync::Arc;

/// The color of controls that are on.
const ACCENT: [u8; 4] = [0, 117, 255, 255];
/// The color of the edges of controls.
const EDGE: [u8; 4] = [118, 118, 118, 255];
/// The color of what is not filled.
const TRACK: [u8; 4] = [239, 239, 239, 255];
/// How many pixels a side of a picture gets at most if only a part is shown.
const MOST_PIXELS: f32 = 4096.0;

/// Returns where a whole picture is, if a part of it, given in shares of the
/// whole, is in some place.
fn whole(place: &Rect, part: &Rect) -> Rect {
    let (width, height) = (place.width / part.width, place.height / part.height);
    Rect::new(
        place.x - part.x * width,
        place.y - part.y * height,
        width,
        height,
    )
}

/// Returns the outline of a rectangle.
fn rect_outline(rect: &Rect) -> Outline {
    let mut outline = Outline::default();
    paint::add_rect(&mut outline, rect);
    outline
}

/// Returns the map and the rectangle to draw a bar with as if it ran from
/// left to right, so that it runs as the lines of its writing mode and
/// direction do.
fn along(style: &Style, content: &Rect, matrix: &Matrix) -> (Matrix, Rect) {
    let mode = style.word(Property::WRITING_MODE);
    let is_backwards = style.word(Property::DIRECTION) == Word::RTL;
    let is_vertical = matches!(
        mode,
        Word::VERTICAL_RL | Word::VERTICAL_LR | Word::SIDEWAYS_RL | Word::SIDEWAYS_LR
    );
    if !is_vertical && !is_backwards {
        return (*matrix, *content);
    }
    let is_reversed = is_backwards != (mode == Word::SIDEWAYS_LR);
    let sign = if is_reversed { -1.0 } else { 1.0 };
    let (turn, length, breadth) = if is_vertical {
        let turn = Matrix {
            xx: 0.0,
            yx: sign,
            xy: -1.0,
            yy: 0.0,
            dx: content.right(),
            dy: if is_reversed {
                content.bottom()
            } else {
                content.y
            },
        };
        (turn, content.height, content.width)
    } else {
        let turn = Matrix {
            xx: -1.0,
            dx: content.right(),
            dy: content.y,
            ..Matrix::IDENTITY
        };
        (turn, content.width, content.height)
    };
    (matrix.after(&turn), Rect::new(0.0, 0.0, length, breadth))
}

impl Painter<'_> {
    /// Paints what is in a spot that is no box: text, a picture or a control.
    pub(crate) fn content(&mut self, spot: u32) {
        let fragment = &self.spot(spot).fragment;
        if matches!(fragment.shape, Shape::Text(_)) {
            return self.text(spot);
        }
        let own = &self.view.tree[fragment.id];
        if matches!(own.kind, Kind::Replaced(_) | Kind::Shapes(_)) {
            return self.replaced(spot);
        }
        if let Some(control) = &own.control {
            self.control(spot, control);
        }
    }

    /// Paints only what is inside of the edge a box cuts its content off at,
    /// and inside of its outer edge where the two may cross.
    fn within_edges(
        &mut self,
        spot: u32,
        inner: &Outline,
        matrix: &Matrix,
        paint: impl FnOnce(&mut Self),
    ) {
        match self.bent_border(spot, matrix) {
            Some(outer) => self.within(&outer, matrix, Rule::EvenOdd, |painter| {
                painter.within(inner, matrix, Rule::EvenOdd, paint);
            }),
            None => self.within(inner, matrix, Rule::NonZero, paint),
        }
    }

    /// Paints a picture, drawing or frame.
    fn replaced(&mut self, spot: u32) {
        let fragment = &self.spot(spot).fragment;
        let own = &self.view.tree[fragment.id];
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        let content = fragment.content_box().to_rect();
        let place = match fragment.extra.as_deref() {
            Some(Extra::Picture(place)) => place.to_rect(),
            _ => content,
        };
        if content.is_empty() || place.is_empty() || own.is(flag::SKIPS) {
            return;
        }
        let exact = place;
        let (content, place) = (self.snap(&content, &matrix), self.snap(&place, &matrix));
        let style = self.style(spot);
        let generated = style.get(Property::CONTENT);
        let Some(node) = own.node.filter(|_| !matches!(generated, Value::Url(_))) else {
            if let Some(image) = self.image(spot, generated) {
                let to = (&rect_outline(&content), &content);
                self.picture(spot, &image, &place, to, &matrix, Blend::Over);
            }
            return;
        };
        let part = own.view_part();
        let place = part.map_or(place, |part| whole(&place, &part));
        let exact = part.map_or(exact, |part| self.snap(&whole(&exact, &part), &matrix));
        let transition = self.transition_picture(spot, &exact, &matrix);
        let (transition, place) = match transition {
            Some(Some((surface, place))) => (Some(surface), place),
            Some(None) => return,
            None => (None, place),
        };
        if matches!(own.kind, Kind::Shapes(_)) {
            let size = (f64::from(content.width), f64::from(content.height));
            let moved = matrix.after(&Matrix {
                dx: content.x,
                dy: content.y,
                ..Matrix::IDENTITY
            });
            let is_open = |axis: Property| style.word(axis) == Word::VISIBLE;
            if is_open(Property::OVERFLOW_X) && is_open(Property::OVERFLOW_Y) {
                return self.drawing(node, size, &moved);
            }
            let clip = self.content_clip(spot, &matrix);
            return self.within_clip(clip, |painter| {
                painter.drawing(node, size, &moved);
            });
        }
        let is_transition = transition.is_some();
        let seen = if is_transition || style.word(Property::OVERFLOW_X) == Word::VISIBLE {
            place
        } else {
            place.shared(&content)
        };
        if !self.reaches(&seen, &matrix) {
            return;
        }
        let most = part.map_or(f32::MAX, |_| MOST_PIXELS);
        let across = (place.width * matrix.xx.hypot(matrix.yx)).min(most);
        let down = (place.height * matrix.xy.hypot(matrix.yy)).min(most);
        let size = (across.round().max(1.0) as u32, down.round().max(1.0) as u32);
        let smoothing = Self::smoothing(style);
        let is_smooth = smoothing == Smoothing::Smooth;
        let shown = transition.or_else(|| self.stage.shown(node, size, is_smooth));
        let Some(surface) = shown else {
            return;
        };
        let (width, height) = (surface.width as f32, surface.height as f32);
        if width == 0.0 || height == 0.0 {
            return;
        }
        let map = matrix.after(&Matrix {
            xx: place.width / width,
            yx: 0.0,
            xy: 0.0,
            yy: place.height / height,
            dx: place.x,
            dy: place.y,
        });
        let paint = Paint::new(Source::Tile(Tile {
            surface,
            part: [0.0, 0.0, width, height],
            projection: Projection::from(&map),
            repeats: (false, false),
            smoothing,
        }));
        if is_transition {
            if style.word(Property::OVERFLOW_X) == Word::VISIBLE {
                return self.fill_rect(&place, &matrix, &paint);
            }
            let outline = self.clip_shape(spot, &matrix);
            return self.within_edges(spot, &outline, &matrix, |painter| {
                painter.fill_rect(&place, &matrix, &paint);
            });
        }
        let border = self.boxes(spot, &matrix);
        let sides: [f32; 4] = [
            content.y - border.border.y,
            border.border.right() - content.right(),
            border.border.bottom() - content.bottom(),
            content.x - border.border.x,
        ];
        let corners = if style.word(Property::OVERFLOW_X) == Word::VISIBLE {
            Corners::default()
        } else {
            border.corners.inside(sides)
        };
        let mut outline = Outline::default();
        if corners.is_square() {
            return self.fill_rect(&seen, &matrix, &paint);
        }
        corners.add(&mut outline, &content);
        self.within_edges(spot, &outline, &matrix, |painter| {
            painter.fill_rect(&seen, &matrix, &paint);
        });
    }

    /// Fills a rectangle with round corners.
    fn round(&mut self, rect: &Rect, radius: f32, matrix: &Matrix, color: [u8; 4]) {
        let mut outline = Outline::default();
        let corners = Corners::round(rect, [(radius, radius); 4]);
        corners.add(&mut outline, rect);
        self.fill(&outline, matrix, Rule::NonZero, &Paint::color(color));
    }

    /// Paints a line through points.
    fn path(&mut self, points: &[(f32, f32)], width: f32, matrix: &Matrix, color: [u8; 4]) {
        let mut outline = Outline::default();
        for (at, (x, y)) in points.iter().enumerate() {
            let point = Point::new(*x, *y);
            outline.segments.push(if at == 0 {
                Segment::Move(point)
            } else {
                Segment::Line(point)
            });
        }
        let pen = Stroke {
            width,
            cap: Cap::Butt,
            join: Join::Miter,
            ..Stroke::default()
        };
        let made = paint::stroke(&outline, &pen, matrix.xx.hypot(matrix.yx));
        self.fill(&made, matrix, Rule::NonZero, &Paint::color(color));
    }

    /// Paints the parts of a control that are no text.
    fn control(&mut self, spot: u32, control: &Control) {
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        let style = self.style(spot);
        let is_bare = style.word(Property::APPEARANCE) == Word::NONE;
        let is_plain = is_bare || style.is_dressed;
        let boxes = self.boxes(spot, &matrix);
        let accent = match style.get(Property::ACCENT_COLOR).word() {
            Some(Word::AUTO) => ACCENT,
            _ => style.rgba(Property::ACCENT_COLOR).0,
        };
        let white = [255; 4];
        let (matrix, content) = match control {
            Control::Range(_) | Control::Progress(_) | Control::Meter(..) => {
                along(style, &boxes.content, &matrix)
            }
            _ => (matrix, boxes.content),
        };
        let middle = content.y + content.height / 2.0;
        if is_bare
            && !matches!(
                control,
                Control::Color(_) | Control::Progress(_) | Control::Meter(..)
            )
        {
            return;
        }
        match control {
            Control::Check(state) => {
                let size = content.width.min(content.height);
                let own = Rect::new(content.x, content.y, size, size);
                let part = size / 13.0;
                if *state == Some(false) {
                    self.round(&own, 2.5 * part, &matrix, EDGE);
                    self.round(&own.grown(-part), 1.5 * part, &matrix, white);
                    return;
                }
                self.round(&own, 2.5 * part, &matrix, accent);
                let at = |x: f32, y: f32| (own.x + x * part, own.y + y * part);
                if state.is_none() {
                    self.path(&[at(3.0, 6.5), at(10.0, 6.5)], 2.0 * part, &matrix, white);
                } else {
                    let points = [at(2.8, 6.8), at(5.3, 9.2), at(10.2, 3.8)];
                    self.path(&points, 1.8 * part, &matrix, white);
                }
            }
            Control::Radio(is_on) => {
                let size = content.width.min(content.height);
                let own = Rect::new(content.x, content.y, size, size);
                let part = size / 13.0;
                let edge = if *is_on { accent } else { EDGE };
                self.round(&own, size / 2.0, &matrix, edge);
                self.round(&own.grown(-part), size / 2.0, &matrix, white);
                if *is_on {
                    self.round(&own.grown(-3.0 * part), size / 2.0, &matrix, accent);
                }
            }
            Control::Range(share) => {
                let size = 16.0f32.min(content.height.max(1.0));
                let track = Rect::new(content.x, middle - 4.0, content.width, 8.0);
                self.round(&track, 4.0, &matrix, [178, 178, 178, 255]);
                self.round(&track.grown(-1.0), 3.0, &matrix, TRACK);
                let at = content.x + (content.width - size) * *share as f32;
                let filled = Rect::new(content.x, track.y, at + size / 2.0 - content.x, 8.0);
                self.round(&filled, 4.0, &matrix, accent);
                let thumb = Rect::new(at, middle - size / 2.0, size, size);
                self.round(&thumb, size / 2.0, &matrix, accent);
            }
            Control::Color(color) => {
                let own = content.grown(-4.0);
                self.fill_rect(&own.grown(1.0), &matrix, &Paint::color(EDGE));
                self.fill_rect(&own, &matrix, &Paint::color(*color));
            }
            Control::Progress(share) if is_plain => {
                self.fill_rect(&content, &matrix, &Paint::color([128, 128, 128, 255]));
                let width = content.width * share.unwrap_or(0.0).clamp(0.0, 1.0) as f32;
                let filled = Rect::new(content.x, content.y, width, content.height);
                self.fill_rect(&filled, &matrix, &Paint::color([0, 128, 0, 255]));
            }
            Control::Meter(share, distance) if is_plain => {
                let high = content.height / 2.0;
                let bar = Rect::new(content.x, content.y + high / 2.0, content.width, high);
                self.shaded(&bar, &matrix, [0xdd_dddd, 0xee_eeee, 0xcc_cccc]);
                let colors = match distance {
                    0 => [0xaa_dd77, 0xcc_eeaa, 0x77_aa33],
                    1 => [0xff_ee77, 0xff_ffcc, 0xdd_bb33],
                    _ => [0xff_7777, 0xff_cccc, 0xdd_4444],
                };
                let width = bar.width * share.clamp(0.0, 1.0) as f32;
                let filled = Rect::new(bar.x, bar.y, width, bar.height);
                self.shaded(&filled, &matrix, colors);
            }
            Control::Progress(share) => {
                self.bar(&content, share.unwrap_or(0.0), accent, &matrix);
            }
            Control::Meter(share, distance) => {
                let color = match distance {
                    0 => [16, 124, 16, 255],
                    1 => [255, 185, 0, 255],
                    _ => [216, 59, 1, 255],
                };
                self.bar(&content, *share, color, &matrix);
            }
            Control::Menu(..) => {
                let right = boxes.padding.right() - 5.0;
                let middle = boxes.padding.y + boxes.padding.height / 2.0;
                let points = [
                    (right - 8.0, middle - 2.0),
                    (right - 4.0, middle + 2.0),
                    (right, middle - 2.0),
                ];
                let color = style.color().to_rgba().0;
                self.path(&points, 1.6, &matrix, color);
            }
            _ => {}
        }
    }

    /// Fills a rectangle with a shine from top to bottom: a color at its edges,
    /// one near the top and one in the middle.
    fn shaded(&mut self, rect: &Rect, matrix: &Matrix, colors: [u32; 3]) {
        let [edge, light, dark] = colors.map(|color| {
            let part = |shift: u32| (color >> shift & 255) as f32 / 255.0;
            [part(16), part(8), part(0), 1.0]
        });
        let gradient = Gradient {
            shape: paint::Shape::Line(
                Point::new(rect.x, rect.y),
                Point::new(rect.x, rect.bottom()),
            ),
            stops: vec![
                (0.0, edge),
                (0.2, light),
                (0.45, dark),
                (0.55, dark),
                (1.0, edge),
            ],
            is_premultiplied: true,
            extend: Extend::Pad,
            matrix: *matrix,
        };
        let paint = Paint::new(Source::Gradient(Arc::new(gradient)));
        self.fill_rect(rect, matrix, &paint);
    }

    /// Paints a bar that is filled by a share.
    fn bar(&mut self, content: &Rect, share: f64, color: [u8; 4], matrix: &Matrix) {
        let high = content.height * 0.5;
        let track = Rect::new(content.x, content.y + high / 2.0, content.width, high);
        self.round(&track, high / 2.0, matrix, [178, 178, 178, 255]);
        self.round(&track.grown(-1.0), high / 2.0, matrix, TRACK);
        let share = share.clamp(0.0, 1.0) as f32;
        if share <= 0.0 {
            return;
        }
        let mut outline = Outline::default();
        let corners = Corners::round(&track, [(high / 2.0, high / 2.0); 4]);
        corners.add(&mut outline, &track);
        self.within(&outline, matrix, Rule::NonZero, |painter| {
            let filled = Rect::new(track.x, track.y, track.width * share, track.height);
            painter.fill_rect(&filled, matrix, &Paint::color(color));
        });
    }
}
