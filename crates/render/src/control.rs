//! Pictures, drawings and controls.

use crate::painter::Painter;
use css::{Property, Value, Word};
use layout::fragment::{Extra, Shape};
use layout::shape;
use layout::tree::{Control, Kind, flag};
use paint::{Blend, Cap, Join, Smoothing, Stroke, Tile};
use paint::{Matrix, Outline, Paint, Point, Projection, Rect, Rule, Segment, Source};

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
        if matches!(own.kind, Kind::Shapes(_)) {
            let size = (f64::from(content.width), f64::from(content.height));
            let moved = matrix.after(&Matrix {
                dx: content.x,
                dy: content.y,
                ..Matrix::IDENTITY
            });
            if style.word(Property::OVERFLOW_X) == Word::VISIBLE {
                return self.drawing(node, size, &moved);
            }
            let mut outline = Outline::default();
            paint::add_rect(&mut outline, &content);
            return self.within(&outline, &matrix, Rule::NonZero, |painter| {
                painter.drawing(node, size, &moved);
            });
        }
        let part = own.view_part();
        let place = part.map_or(place, |part| whole(&place, &part));
        let seen = if style.word(Property::OVERFLOW_X) == Word::VISIBLE {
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
        let Some(surface) = self.stage.shown(node, size, is_smooth) else {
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
        let border = self.boxes(spot, &matrix);
        let sides: [f32; 4] = [
            content.y - border.border.y,
            border.border.right() - content.right(),
            border.border.bottom() - content.bottom(),
            content.x - border.border.x,
        ];
        let corners = shape::inner_radii(&border.corners, sides);
        let mut outline = Outline::default();
        if corners == shape::Corners::default() {
            return self.fill_rect(&seen, &matrix, &paint);
        }
        shape::add(&mut outline, &content, &corners);
        self.within(&outline, &matrix, Rule::NonZero, |painter| {
            painter.fill_rect(&seen, &matrix, &paint);
        });
    }

    /// Fills a rectangle with round corners.
    fn round(&mut self, rect: &Rect, radius: f32, matrix: &Matrix, color: [u8; 4]) {
        let mut outline = Outline::default();
        let corners = paint::round_corners(rect, [(radius, radius); 4]);
        shape::add(&mut outline, rect, &corners);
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
        if style.word(Property::APPEARANCE) == Word::NONE {
            return;
        }
        let boxes = self.boxes(spot, &matrix);
        let accent = match style.get(Property::ACCENT_COLOR).word() {
            Some(Word::AUTO) => ACCENT,
            _ => style.rgba(Property::ACCENT_COLOR).0,
        };
        let white = [255; 4];
        let content = boxes.content;
        let middle = content.y + content.height / 2.0;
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
        let corners = paint::round_corners(&track, [(high / 2.0, high / 2.0); 4]);
        shape::add(&mut outline, &track, &corners);
        self.within(&outline, matrix, Rule::NonZero, |painter| {
            let filled = Rect::new(track.x, track.y, track.width * share, track.height);
            painter.fill_rect(&filled, matrix, &Paint::color(color));
        });
    }
}
