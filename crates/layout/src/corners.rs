//! The corners of boxes: round ones and those of other shapes.

use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use paint::{Matrix, Outline, Point, Rect, Rule, Segment};

/// The radii of corners, clockwise from the top left one.
type Radii = [(f32, f32); 4];

/// The properties of corners, clockwise from the top left one.
const RADII: [Property; 4] = [
    Property::BORDER_TOP_LEFT_RADIUS,
    Property::BORDER_TOP_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_RIGHT_RADIUS,
    Property::BORDER_BOTTOM_LEFT_RADIUS,
];

/// The properties of their shapes.
const SHAPES: [Property; 4] = [
    Property::CORNER_TOP_LEFT_SHAPE,
    Property::CORNER_TOP_RIGHT_SHAPE,
    Property::CORNER_BOTTOM_RIGHT_SHAPE,
    Property::CORNER_BOTTOM_LEFT_SHAPE,
];

/// The parameter of a superellipse from which on it is a square corner.
const SQUARE: f32 = 16.0;

/// How many lines a curve is made of.
const STEPS: usize = 48;

/// Corners that are not all round, which follow the ones of the box they were
/// made for.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Bends {
    /// The parameters of the superellipses.
    curves: [f32; 4],
    /// The radii of the box.
    radii: Radii,
    /// The size of the box.
    size: (f32, f32),
    /// How far the sides were moved in since, clockwise from the top.
    moved: [f32; 4],
}

/// The corners of a rectangle.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Corners {
    /// Their radii.
    pub radii: Radii,
    /// The size of the rectangle.
    size: (f32, f32),
    /// Their shapes, if they are not all round.
    bends: Option<Bends>,
}

/// Reads the parameter of the superellipse a corner is a part of.
fn curve(value: &Value) -> f32 {
    match value {
        Value::Function(function) => match function.items.first() {
            Some(Value::Word(_)) | None => {
                let is_less = value.to_string().contains('-');
                if is_less { -SQUARE } else { SQUARE }
            }
            Some(number) => {
                let number = number.number().unwrap_or(1.0) as f32;
                number.clamp(-SQUARE, SQUARE)
            }
        },
        Value::Word(Word::SCOOP) => -1.0,
        Value::Word(Word::BEVEL) => 0.0,
        Value::Word(Word::NOTCH) => -SQUARE,
        Value::Word(Word::SQUARE) => SQUARE,
        Value::Word(Word::SQUIRCLE) => 2.0,
        _ => 1.0,
    }
}

/// Returns the radius of a corner whose side is moved out. `coverage` is the
/// share of the box its corner takes.
fn grown(radius: f32, by: f32, coverage: f32) -> f32 {
    if radius <= 0.0 {
        return 0.0;
    }
    if radius > by || coverage > 1.0 {
        return radius + by;
    }
    let rest = (1.0 - radius / by).powi(3) * (1.0 - coverage.powi(3));
    radius + by * (1.0 - rest)
}

/// Returns the radii of a corner of a box of a size whose sides are moved in.
fn moved_radius(own: (f32, f32), size: (f32, f32), by: (f32, f32)) -> (f32, f32) {
    let coverage = 2.0 * (own.0 / size.0).min(own.1 / size.1);
    let move_one = |radius: f32, by: f32| {
        if by < 0.0 {
            grown(radius, -by, coverage)
        } else {
            radius - by
        }
    };
    (move_one(own.0, by.0), move_one(own.1, by.1))
}

/// Returns how far the sides at each corner are moved, across and down.
fn at_corners([top, right, bottom, left]: [f32; 4]) -> Radii {
    [(left, top), (right, top), (right, bottom), (left, bottom)]
}

impl Corners {
    /// Reports whether some corner is rounded and all of them are round.
    pub fn is_rounded(&self) -> bool {
        self.bends.is_none() && self.radii != Radii::default()
    }

    /// Returns the corners a style asks for in a rectangle.
    pub fn of(style: &Style, rect: &Rect) -> Corners {
        let read = |property: Property| {
            let items = style.get(property).items();
            let first = &items[0];
            let second = items.get(1).unwrap_or(first);
            let x = first.resolve(f64::from(rect.width)).unwrap_or(0.0);
            let y = second.resolve(f64::from(rect.height)).unwrap_or(0.0);
            if x <= 0.0 || y <= 0.0 {
                (0.0, 0.0)
            } else {
                (x as f32, y as f32)
            }
        };
        let radii = RADII.map(read);
        if radii == Radii::default() || !style.get(Property::BORDER_SHAPE).is(Word::NONE) {
            return Corners::default();
        }
        let mut made = Corners::round(rect, radii);
        let curves = SHAPES.map(|property| curve(style.get(property)));
        if curves != [1.0; 4] {
            made.bends = Some(Bends {
                curves,
                radii: made.radii,
                size: made.size,
                moved: [0.0; 4],
            });
        }
        made
    }

    /// Returns round corners of a rectangle, which are made smaller if they do
    /// not fit into it.
    pub fn round(rect: &Rect, radii: Radii) -> Corners {
        Corners {
            radii: paint::round_corners(rect, radii),
            size: (rect.width, rect.height),
            bends: None,
        }
    }

    /// Reports whether all are square.
    pub fn is_square(&self) -> bool {
        self.radii == Radii::default() && self.bends.is_none()
    }

    /// Makes a corner square.
    pub fn cut(&mut self, at: usize) {
        self.radii[at] = (0.0, 0.0);
        if let Some(bends) = &mut self.bends {
            bends.radii[at] = (0.0, 0.0);
        }
    }

    /// Returns the corners of the rectangle whose sides are moved in, clockwise
    /// from the top, or out if that is negative.
    #[must_use]
    pub fn inside(&self, sides: [f32; 4]) -> Corners {
        if self.is_square() {
            return *self;
        }
        let by = at_corners(sides);
        let [top, right, bottom, left] = sides;
        let radii = std::array::from_fn(|at| {
            let own = self.radii[at];
            let made = moved_radius(own, self.size, by[at]);
            if own.0 <= 0.0 || own.1 <= 0.0 || made.0 <= 0.0 || made.1 <= 0.0 {
                (0.0, 0.0)
            } else {
                made
            }
        });
        Corners {
            radii,
            size: (self.size.0 - left - right, self.size.1 - top - bottom),
            bends: self.bends.map(|bends| Bends {
                moved: std::array::from_fn(|side| bends.moved[side] + sides[side]),
                ..bends
            }),
        }
    }

    /// Reports whether the corners have shapes other than round ones, whose
    /// outlines may cross themselves.
    pub fn is_bent(&self) -> bool {
        self.bends.is_some()
    }

    /// Adds a rectangle with these corners to an outline.
    pub fn add(&self, outline: &mut Outline, rect: &Rect) {
        let Some(bends) = &self.bends else {
            return if self.is_square() {
                paint::add_rect(outline, rect);
            } else {
                paint::add_round_rect(outline, rect, self.radii);
            };
        };
        let mut points = Vec::new();
        for at in [1, 2, 3, 0] {
            bends.corner(at, rect, &mut points);
        }
        points.rotate_right(1);
        for (at, point) in points.into_iter().enumerate() {
            outline.segments.push(if at == 0 {
                Segment::Move(point)
            } else {
                Segment::Line(point)
            });
        }
        outline.segments.push(Segment::Close);
    }

    /// Reports whether a point of a rectangle with these corners, from its top
    /// left, is not cut off.
    pub fn holds(&self, x: f32, y: f32) -> bool {
        let (width, height) = self.size;
        if self.bends.is_some() {
            let mut outline = Outline::default();
            self.add(&mut outline, &Rect::new(0.0, 0.0, width, height));
            let point = Point::new(x, y);
            return paint::contains(&outline, &Matrix::IDENTITY, Rule::NonZero, point);
        }
        let places = [
            (x, y),
            (width - x, y),
            (width - x, height - y),
            (x, height - y),
        ];
        self.radii
            .iter()
            .zip(places)
            .all(|((across, down), (x, y))| {
                if x >= *across || y >= *down || *across <= 0.0 {
                    return true;
                }
                let (x, y) = (1.0 - x / across, 1.0 - y / down);
                x * x + y * y <= 1.0
            })
    }
}

/// Returns a point moved along a direction.
fn along(from: Point, way: Point, by: f32) -> Point {
    Point::new(from.x + way.x * by, from.y + way.y * by)
}

/// Returns a direction with the length 1.
fn unit(x: f32, y: f32) -> Point {
    let length = x.hypot(y).max(1e-9);
    Point::new(x / length, y / length)
}

/// Returns where the lines through two points in two directions meet.
fn meeting(one: Point, way: Point, other: Point, across: Point) -> Option<Point> {
    let cross = way.x * across.y - way.y * across.x;
    if cross.abs() < 1e-6 {
        return None;
    }
    let by = ((other.x - one.x) * across.y - (other.y - one.y) * across.x) / cross;
    Some(along(one, way, by))
}

/// Cuts a polygon to a rectangle.
fn cut_to(rect: &Rect, points: Vec<Point>) -> Vec<Point> {
    let sides: [(bool, f32, f32); 4] = [
        (true, 1.0, rect.x),
        (true, -1.0, -rect.right()),
        (false, 1.0, rect.y),
        (false, -1.0, -rect.bottom()),
    ];
    sides
        .iter()
        .fold(points, |points, (is_across, sign, edge)| {
            let deep = |own: &Point| if *is_across { own.x } else { own.y } * sign - edge;
            let mut kept = Vec::with_capacity(points.len() + 2);
            for (at, own) in points.iter().enumerate() {
                let before = &points[(at + points.len() - 1) % points.len()];
                let (from, to) = (deep(before), deep(own));
                if (from < 0.0) != (to < 0.0) {
                    let part = from / (from - to);
                    kept.push(Point::new(
                        before.x + (own.x - before.x) * part,
                        before.y + (own.y - before.y) * part,
                    ));
                }
                if to >= 0.0 {
                    kept.push(*own);
                }
            }
            kept
        })
}

impl Bends {
    /// Adds the points of a corner of a rectangle, clockwise.
    fn corner(&self, at: usize, rect: &Rect, points: &mut Vec<Point>) {
        let (outer, back, on) = match at {
            0 => ((rect.x, rect.y), (0.0, 1.0), (1.0, 0.0)),
            1 => ((rect.right(), rect.y), (-1.0, 0.0), (0.0, 1.0)),
            2 => ((rect.right(), rect.bottom()), (0.0, -1.0), (-1.0, 0.0)),
            _ => ((rect.x, rect.bottom()), (1.0, 0.0), (0.0, -1.0)),
        };
        let point = |(x, y): (f32, f32)| Point::new(x, y);
        let (outer, back, on) = (point(outer), point(back), point(on));
        let mut cut = vec![outer];
        self.path(at, outer, back, on, &mut cut);
        if cut.len() < 3 {
            points.push(outer);
            return;
        }
        let cut = cut_to(rect, cut);
        let from = cut
            .iter()
            .position(|own| (own.x - outer.x).abs() + (own.y - outer.y).abs() < 1e-3);
        match from {
            Some(from) => {
                points.extend((1..cut.len()).map(|by| cut[(from + by) % cut.len()]));
            }
            None => points.push(outer),
        }
    }

    /// Adds the points of the curve of a corner. `outer` is the corner without
    /// it, `back` the direction of the side before it and `on` that of the side
    /// after it, both away from the corner.
    fn path(&self, at: usize, outer: Point, back: Point, on: Point, points: &mut Vec<Point>) {
        let curve = self.curves[at];
        let radius = self.radii[at];
        let by = at_corners(self.moved)[at];
        let made = moved_radius(radius, self.size, by);
        let inset = (radius.0 - made.0, radius.1 - made.1);
        let is_beside = at % 2 == 1;
        let turn = |own: (f32, f32)| if is_beside { (own.1, own.0) } else { own };
        let ((start_radius, end_radius), (start_inset, end_inset)) = (turn(radius), turn(inset));
        if start_radius <= 0.0 || end_radius <= 0.0 || curve >= SQUARE {
            return;
        }
        let first_outer = along(along(outer, back, -end_inset), on, -start_inset);
        let first_start = along(first_outer, back, end_radius);
        let first_end = along(first_outer, on, start_radius);
        let power = curve.abs().exp2();
        let half = 0.5f32.powf(1.0 / power);
        let half = if curve < 0.0 { 1.0 - half } else { half };
        let control = half / (std::f32::consts::SQRT_2 - 1.0) - std::f32::consts::FRAC_1_SQRT_2;
        let control = control.clamp(0.0, 1.0);
        let gap = (end_inset - start_inset).clamp(-start_radius, end_radius);
        if curve <= 0.0 && (gap == -start_radius || gap == end_radius) {
            return;
        }
        let (mut start_control, mut end_control) = (control, control);
        if gap != 0.0 {
            let rest = start_radius.powi(2) + end_radius.powi(2) - gap * gap;
            let rest = rest.max(0.0).sqrt();
            let x = end_radius * gap + start_radius * rest;
            let y = -start_radius * gap + end_radius * rest;
            let own = start_radius * y / (start_radius * y + end_radius * x);
            start_control = if curve < 0.0 {
                own * 2.0 * control
            } else {
                1.0 - (1.0 - own) * 2.0 * (1.0 - control)
            };
            end_control = 2.0 * control - start_control;
        }
        let normal =
            |own: Point| Point::new(back.x * own.x + on.x * own.y, back.y * own.x + on.y * own.y);
        let start_normal = normal(unit(
            (1.0 - start_control) * start_radius,
            start_control * end_radius,
        ));
        let end_normal = normal(unit(
            end_control * start_radius,
            (1.0 - end_control) * end_radius,
        ));
        let mut start = along(first_start, start_normal, start_inset);
        let mut end = along(first_end, end_normal, end_inset);
        let start_way = Point::new(start_normal.y, -start_normal.x);
        let end_way = Point::new(-end_normal.y, end_normal.x);
        let (mut first, mut last) = (start, end);
        if start_inset < 0.0 {
            first = meeting(start, start_way, outer, back).unwrap_or(start);
            if curve >= 0.0 {
                start = first;
            }
        }
        if end_inset < 0.0 {
            last = meeting(end, end_way, outer, on).unwrap_or(end);
            if curve >= 0.0 {
                end = last;
            }
        }
        let high = (end.x - start.x) * on.x + (end.y - start.y) * on.y;
        let corner = along(end, on, -high);
        let center = along(start, on, high);
        points.push(first);
        let is_crossed = curve < 0.0
            && start_inset < 0.0
            && end_inset < 0.0
            && (-end_inset >= start_radius || -start_inset >= end_radius);
        let own_way = Point::new(start.x - first.x, start.y - first.y);
        let other_way = Point::new(end.x - last.x, end.y - last.y);
        let crossing = is_crossed
            .then(|| meeting(first, own_way, last, other_way))
            .flatten()
            .filter(|own| {
                let within = |from: Point, to: Point| {
                    let slack = 1e-3;
                    own.x >= from.x.min(to.x) - slack
                        && own.x <= from.x.max(to.x) + slack
                        && own.y >= from.y.min(to.y) - slack
                        && own.y <= from.y.max(to.y) + slack
                };
                within(first, start) || within(last, end)
            });
        let mut bend = |center: Point, place: &dyn Fn(f32) -> (f32, f32)| {
            points.extend((0..=STEPS).map(|step| {
                let turn = step as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
                let (x, y) = place(turn.sin().powi(2));
                Point::new(
                    center.x + (end.x - center.x) * x + (start.x - center.x) * y,
                    center.y + (end.y - center.y) * x + (start.y - center.y) * y,
                )
            }));
        };
        if let Some(crossing) = crossing {
            points.push(crossing);
        } else if curve <= -SQUARE {
            points.extend([start, center, end]);
        } else if curve > 0.0 || curve <= -1.0 {
            let center = if curve < 0.0 { corner } else { center };
            bend(center, &|t| {
                (t.powf(1.0 / power), (1.0 - t).max(0.0).powf(1.0 / power))
            });
        } else if curve < 0.0 {
            let center = meeting(start, start_way, end, end_way).unwrap_or(start);
            bend(center, &|t| {
                (1.0 - (1.0 - t).max(0.0).sqrt(), 1.0 - t.sqrt())
            });
        }
        points.push(last);
    }
}
