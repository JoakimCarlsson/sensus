//! Borders, outlines and lines between columns and cells.

use crate::decor::{Boxes, Image};
use crate::painter::Painter;
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use layout::Corners;
use layout::fragment::{Extra, Fragment, Lattice, Stroke as Line};
use layout::geometry::Len;
use layout::shape::border_box;
use layout::shape::four;
use layout::tree::{Kind, flag};
use paint::{Blend, Cap, Matrix, Outline, Paint, Point, Projection, Rect, Rule, Segment, Source};
use paint::{Stroke, Tile};

/// The styles of borders, clockwise from the top.
const STYLES: [Property; 4] = [
    Property::BORDER_TOP_STYLE,
    Property::BORDER_RIGHT_STYLE,
    Property::BORDER_BOTTOM_STYLE,
    Property::BORDER_LEFT_STYLE,
];
/// The colors of borders.
const COLORS: [Property; 4] = [
    Property::BORDER_TOP_COLOR,
    Property::BORDER_RIGHT_COLOR,
    Property::BORDER_BOTTOM_COLOR,
    Property::BORDER_LEFT_COLOR,
];
/// The widths of borders.
const WIDTHS: [Property; 4] = [
    Property::BORDER_TOP_WIDTH,
    Property::BORDER_RIGHT_WIDTH,
    Property::BORDER_BOTTOM_WIDTH,
    Property::BORDER_LEFT_WIDTH,
];

/// A part of a border on each side: from where to where across it, and in
/// which color.
#[derive(Clone, Copy, Default)]
struct Pass {
    /// Where it starts from the outside.
    from: [f32; 4],
    /// Where it ends.
    to: [f32; 4],
    /// Its colors, if there is something on the side.
    colors: [Option<[u8; 4]>; 4],
}

/// Returns the color of the sides that are away from the light.
fn shade(color: [u8; 4]) -> [u8; 4] {
    let [red, green, blue, alpha] = color;
    let most = f32::from(red.max(green).max(blue)) / 255.0;
    let by = ((most - 0.33) / most.max(1e-3)).max(0.0);
    let part = |own: u8| (f32::from(own) * by) as u8;
    [part(red), part(green), part(blue), alpha]
}

/// Returns the color of the sides that are in the light.
fn light(color: [u8; 4]) -> [u8; 4] {
    if color[..3].iter().all(|part| *part < 32) {
        [76, 76, 76, color[3]]
    } else {
        color
    }
}

/// Returns how far a picture around a box goes beyond its borders.
pub(crate) fn outset(style: &Style) -> [f32; 4] {
    let items: Vec<&Value> = style
        .get(Property::BORDER_IMAGE_OUTSET)
        .items()
        .iter()
        .collect();
    let Some(own) = four(&items) else {
        return [0.0; 4];
    };
    std::array::from_fn(|at| match own[at] {
        Value::Number(by) => (by * style.px(WIDTHS[at])) as f32,
        other => other.resolve(0.0).unwrap_or(0.0) as f32,
    })
}

/// Returns a rectangle with its sides moved in, and the radii of its corners.
fn inside(rect: &Rect, corners: &Corners, by: [f32; 4]) -> (Rect, Corners) {
    let [top, right, bottom, left] = by;
    let made = Rect::new(
        rect.x + left,
        rect.y + top,
        (rect.width - left - right).max(0.0),
        (rect.height - top - bottom).max(0.0),
    );
    (made, corners.inside(by))
}

/// Returns the part of a border that belongs to a side: up to the lines
/// through the corners.
fn wedge(outer: &Rect, corners: &Corners, sides: [f32; 4], side: usize, outline: &mut Outline) {
    let [top, right, bottom, left] = sides;
    let ends = [
        ((outer.x, outer.y), (left, top)),
        ((outer.right(), outer.y), (-right, top)),
        ((outer.right(), outer.bottom()), (-right, -bottom)),
        ((outer.x, outer.bottom()), (left, -bottom)),
    ];
    let deep = |at: usize| {
        let ((x, y), (across, down)) = ends[at];
        let radius = corners.radii[at];
        let far = |own: f32, by: f32| if by == 0.0 { 1.0 } else { own / by.abs() };
        let by = far(radius.0, across).max(far(radius.1, down)).max(1.0);
        Point::new(x + across * by, y + down * by)
    };
    let (one, other) = (side, (side + 1) % 4);
    let point = |at: usize| Point::new(ends[at].0.0, ends[at].0.1);
    outline.segments.extend([
        Segment::Move(point(one)),
        Segment::Line(point(other)),
        Segment::Line(deep(other)),
        Segment::Line(deep(one)),
        Segment::Close,
    ]);
}

/// Returns the lengths of dashes and gaps for a line, so that it starts and
/// ends with a dash.
pub(crate) fn dashes(length: f32, width: f32, is_dotted: bool) -> Stroke {
    let is_round = is_dotted && width > 1.5;
    let (dash, gap) = if is_dotted {
        (width, width)
    } else if width >= 3.0 {
        (width * 2.0, width * 2.0)
    } else {
        (width * 3.0, width * 2.0)
    };
    let count = ((length + gap) / (dash + gap)).round().max(2.0);
    let gap = ((length - count * dash) / (count - 1.0)).max(0.0);
    Stroke {
        width,
        cap: if is_round { Cap::Round } else { Cap::Butt },
        dashes: if is_round {
            vec![0.0, dash + gap]
        } else {
            vec![dash, gap]
        },
        offset: 0.0,
        has_dots: is_round,
        ..Stroke::default()
    }
}

impl<'a> Painter<'a> {
    /// Paints the borders of a box.
    pub(crate) fn border(&mut self, spot: u32, boxes: &Boxes, matrix: &Matrix) {
        let style = self.style(spot);
        if let Some(shaped) = self.shaped(spot, boxes) {
            return self.shaped_border(&shaped, matrix);
        }
        if !style.get(Property::BORDER_IMAGE_SOURCE).is(Word::NONE)
            && self.border_image(spot, boxes, matrix)
        {
            return;
        }
        if boxes.sides == [0.0; 4] {
            return;
        }
        let looks = STYLES.map(|property| style.word(property));
        let colors = COLORS.map(|property| style.rgba(property).0);
        let gap = self.view.tree[self.spot(spot).fragment.id]
            .is(flag::FIELDSET)
            .then(|| self.legend(spot))
            .flatten();
        if let Some(legend) = gap {
            let mut around = Outline::default();
            paint::add_rect(&mut around, &boxes.border.grown(1.0));
            let own = legend.to_rect();
            let hole = Rect::new(own.x, boxes.border.y - 1.0, own.width, boxes.sides[0] + 1.0);
            paint::add_rect(&mut around, &hole);
            self.within(&around, matrix, Rule::EvenOdd, |painter| {
                let (rect, corners) = (&boxes.border, &boxes.corners);
                painter.sides(rect, corners, boxes.sides, looks, colors, matrix);
            });
            return;
        }
        self.sides(
            &boxes.border,
            &boxes.corners,
            boxes.sides,
            looks,
            colors,
            matrix,
        );
    }

    /// Paints what the borders of a box cover in an opaque color, whatever
    /// their colors are.
    pub(crate) fn border_mask(&mut self, spot: u32, boxes: &Boxes, matrix: &Matrix) {
        const OPAQUE: [u8; 4] = [255, 255, 255, 255];
        if let Some(mut shaped) = self.shaped(spot, boxes) {
            shaped.color = OPAQUE;
            return self.shaped_border(&shaped, matrix);
        }
        let style = self.style(spot);
        let looks = STYLES.map(|property| match style.word(property) {
            look @ (Word::NONE | Word::HIDDEN | Word::DASHED | Word::DOTTED | Word::DOUBLE) => look,
            _ => Word::SOLID,
        });
        self.sides(
            &boxes.border,
            &boxes.corners,
            boxes.sides,
            looks,
            [OPAQUE; 4],
            matrix,
        );
    }

    /// Paints four sides around a rectangle, inside of it.
    fn sides(
        &mut self,
        rect: &Rect,
        corners: &Corners,
        widths: [f32; 4],
        looks: [Word; 4],
        colors: [[u8; 4]; 4],
        matrix: &Matrix,
    ) {
        let mut passes = [Pass::default(); 2];
        let mut has_dashes = false;
        for side in 0..4 {
            let (width, color) = (widths[side], colors[side]);
            if width <= 0.0 || color[3] == 0 {
                continue;
            }
            let is_first = side == 0 || side == 3;
            let mut add = |at: usize, from: f32, to: f32, color: [u8; 4]| {
                passes[at].from[side] = from;
                passes[at].to[side] = to;
                passes[at].colors[side] = Some(color);
            };
            match looks[side] {
                Word::NONE | Word::HIDDEN => {}
                Word::DASHED | Word::DOTTED => has_dashes = true,
                Word::DOUBLE if width * matrix.xx.abs().max(matrix.yy.abs()) >= 3.0 => {
                    let line = (width / 3.0).round().max(1.0).min(width / 2.0);
                    let line = if width < 3.0 { width / 3.0 } else { line };
                    add(0, 0.0, line, color);
                    add(1, width - line, width, color);
                }
                Word::INSET | Word::OUTSET => {
                    let is_dark = is_first == (looks[side] == Word::INSET);
                    let own = if is_dark { shade(color) } else { light(color) };
                    add(0, 0.0, width, own);
                }
                Word::GROOVE | Word::RIDGE
                    if width * matrix.xx.abs().max(matrix.yy.abs()) < 2.0 =>
                {
                    add(0, 0.0, width, color);
                }
                Word::GROOVE | Word::RIDGE => {
                    let is_dark = is_first == (looks[side] == Word::GROOVE);
                    let (one, other) = if is_dark {
                        (shade(color), light(color))
                    } else {
                        (light(color), shade(color))
                    };
                    let half = if width >= 2.0 {
                        let first = (width / 2.0).round();
                        if matches!(side, 1 | 2) {
                            width - first
                        } else {
                            first
                        }
                    } else {
                        width / 2.0
                    };
                    add(0, 0.0, half, one);
                    add(1, half, width, other);
                }
                _ => add(0, 0.0, width, color),
            }
        }
        for pass in &passes {
            self.pass(rect, corners, widths, pass, matrix);
        }
        if has_dashes {
            self.dashed(rect, corners, widths, looks, colors, matrix);
        }
    }

    /// Paints a part of the borders on all sides.
    fn pass(
        &mut self,
        rect: &Rect,
        corners: &Corners,
        widths: [f32; 4],
        pass: &Pass,
        matrix: &Matrix,
    ) {
        let mut ring = Outline::default();
        let (outer, outer_corners) = inside(rect, corners, pass.from);
        let (inner, inner_corners) = inside(rect, corners, pass.to);
        outer_corners.add(&mut ring, &outer);
        if !inner.is_empty() {
            inner_corners.add(&mut ring, &inner);
        }
        let mut done = [false; 4];
        for side in 0..4 {
            let Some(color) = pass.colors[side].filter(|_| !done[side]) else {
                continue;
            };
            let same: [bool; 4] = std::array::from_fn(|at| pass.colors[at] == Some(color));
            let paint = Paint::color(color);
            let is_all = (0..4).all(|at| same[at] || widths[at] <= 0.0);
            for at in 0..4 {
                done[at] |= same[at];
            }
            if is_all {
                self.fill(&ring, matrix, Rule::EvenOdd, &paint);
                continue;
            }
            let is_round = !corners.is_square();
            if same.iter().filter(|own| **own).count() == 1
                && !is_round
                && self.lone_side(rect, widths, pass, side, &paint, matrix)
            {
                continue;
            }
            let mut wedges = Outline::default();
            for at in (0..4).filter(|at| same[*at]) {
                wedge(rect, corners, widths, at, &mut wedges);
            }
            self.within(&wedges, matrix, Rule::NonZero, |painter| {
                painter.fill(&ring, matrix, Rule::EvenOdd, &paint);
            });
        }
    }

    /// Paints a side as a rectangle if the sides next to it have no width, and
    /// reports whether it did.
    fn lone_side(
        &mut self,
        rect: &Rect,
        widths: [f32; 4],
        pass: &Pass,
        side: usize,
        paint: &Paint,
        matrix: &Matrix,
    ) -> bool {
        if widths[(side + 1) % 4] > 0.0 || widths[(side + 3) % 4] > 0.0 {
            return false;
        }
        let (from, to) = (pass.from[side], pass.to[side]);
        let own = match side {
            0 => Rect::new(rect.x, rect.y + from, rect.width, to - from),
            1 => Rect::new(rect.right() - to, rect.y, to - from, rect.height),
            2 => Rect::new(rect.x, rect.bottom() - to, rect.width, to - from),
            _ => Rect::new(rect.x + from, rect.y, to - from, rect.height),
        };
        self.fill_rect(&own, matrix, paint);
        true
    }

    /// Paints the sides that are made of dashes or dots.
    fn dashed(
        &mut self,
        rect: &Rect,
        corners: &Corners,
        widths: [f32; 4],
        looks: [Word; 4],
        colors: [[u8; 4]; 4],
        matrix: &Matrix,
    ) {
        let scale = matrix.xx.hypot(matrix.yx).max(1e-3);
        let is_round = !corners.is_square();
        let half = widths.map(|width| width / 2.0);
        let (middle, middle_corners) = inside(rect, corners, half);
        for side in 0..4 {
            let (width, color) = (widths[side], colors[side]);
            let is_dotted = looks[side] == Word::DOTTED;
            if width <= 0.0 || color[3] == 0 || !is_dotted && looks[side] != Word::DASHED {
                continue;
            }
            let paint = Paint::color(color);
            let mut line = Outline::default();
            let mut ring = Outline::default();
            wedge(rect, corners, widths, side, &mut ring);
            if is_round {
                middle_corners.add(&mut line, &middle);
                let length = (middle.width + middle.height) * 2.0;
                let pen = dashes(length, width, is_dotted);
                let made = paint::stroke(&line, &pen, scale);
                self.within(&ring, matrix, Rule::NonZero, |painter| {
                    painter.fill(&made, matrix, Rule::NonZero, &paint);
                });
                continue;
            }
            let is_across = side % 2 == 0;
            let length = if is_across { rect.width } else { rect.height };
            let pen = dashes(length, width, is_dotted);
            let cut = if pen.cap == Cap::Round {
                width / 2.0
            } else {
                0.0
            };
            let (one, other) = if is_across {
                let y = if side == 0 {
                    rect.y + width / 2.0
                } else {
                    rect.bottom() - width / 2.0
                };
                ((rect.x + cut, y), (rect.right() - cut, y))
            } else {
                let x = if side == 3 {
                    rect.x + width / 2.0
                } else {
                    rect.right() - width / 2.0
                };
                ((x, rect.y + cut), (x, rect.bottom() - cut))
            };
            line.segments.push(Segment::Move(Point::new(one.0, one.1)));
            line.segments
                .push(Segment::Line(Point::new(other.0, other.1)));
            let made = paint::stroke(&line, &pen, scale);
            let same = (0..4).all(|at| {
                widths[at] <= 0.0 || looks[at] == looks[side] && colors[at] == colors[side]
            });
            if same {
                self.fill(&made, matrix, Rule::NonZero, &paint);
            } else {
                self.within(&ring, matrix, Rule::NonZero, |painter| {
                    painter.fill(&made, matrix, Rule::NonZero, &paint);
                });
            }
        }
    }

    /// Reports whether a box may have an outline, or lines its cells share.
    pub(crate) fn has_frame(&self, spot: u32) -> bool {
        self.style(spot).word(Property::OUTLINE_STYLE) != Word::NONE
            || self.spot(spot).fragment.extra.is_some()
    }

    /// Paints the outline of a box, and the lines its cells share.
    pub(crate) fn frame(&mut self, spot: u32) {
        let style = self.style(spot);
        let fragment = &self.spot(spot).fragment;
        if let Some(Extra::Table(grid, Some(lattice))) = fragment.extra.as_deref()
            && let Some(matrix) = self.matrix(spot)
        {
            self.table_lines(spot, lattice, &grid.to_rect(), &matrix);
        }
        let look = style.word(Property::OUTLINE_STYLE);
        let width = style.px(Property::OUTLINE_WIDTH) as f32;
        let kind = &self.view.tree[fragment.id];
        let is_column = matches!(kind.kind, Kind::Column | Kind::ColumnGroup);
        if look == Word::NONE || width <= 0.0 || kind.is(flag::ANONYMOUS) || is_column {
            return;
        }
        let Some(matrix) = self.matrix(spot) else {
            return;
        };
        let look = if look == Word::AUTO {
            Word::SOLID
        } else {
            look
        };
        let color = match style.get(Property::OUTLINE_COLOR) {
            Value::Word(Word::AUTO) => style.color().to_rgba().0,
            _ => style.rgba(Property::OUTLINE_COLOR).0,
        };
        let offset = match style.word(Property::OUTLINE_OFFSET) {
            Word::INSET => -width,
            _ => self.px(spot, Property::OUTLINE_OFFSET),
        };
        if !style.get(Property::BORDER_SHAPE).is(Word::NONE) {
            let boxes = self.boxes(spot, &matrix);
            if let Some(shaped) = self.shaped(spot, &boxes) {
                return self.shaped_outline(&shaped, (offset, width), look, color, &matrix);
            }
        }
        let by = offset + width;
        let border = self.snap(&border_box(fragment).to_rect(), &matrix);
        let corners = Corners::of(style, &border);
        let across = by.max(width - border.width / 2.0);
        let down = by.max(width - border.height / 2.0);
        let rect = Rect::new(
            border.x - across,
            border.y - down,
            border.width + across * 2.0,
            border.height + down * 2.0,
        );
        let corners = corners.inside([-down, -across, -down, -across]);
        self.sides(&rect, &corners, [width; 4], [look; 4], [color; 4], &matrix);
    }

    /// Paints a line from one point to another.
    pub(crate) fn line(
        &mut self,
        (from, to): (Point, Point),
        width: f32,
        look: Word,
        color: [u8; 4],
        matrix: &Matrix,
    ) {
        if width <= 0.0 || color[3] == 0 || matches!(look, Word::NONE | Word::HIDDEN) {
            return;
        }
        let is_across = from.y == to.y;
        let half = width / 2.0;
        let rect = if is_across {
            Rect::new(from.x, from.y - half, to.x - from.x, width)
        } else {
            Rect::new(from.x - half, from.y, width, to.y - from.y)
        };
        let rect = self.snap(&rect, matrix);
        let mut widths = [0.0; 4];
        widths[if is_across { 0 } else { 3 }] = width;
        let look = match look {
            Word::INSET => Word::RIDGE,
            Word::OUTSET => Word::GROOVE,
            other => other,
        };
        let none = Corners::default();
        self.sides(&rect, &none, widths, [look; 4], [color; 4], matrix);
    }

    /// Paints the lines the cells of a table share, or of a piece of one that was
    /// cut only those that are in it.
    fn table_lines(&mut self, spot: u32, own: &Lattice, grid: &Rect, matrix: &Matrix) {
        let fragment = &self.spot(spot).fragment;
        let Some(part) = &fragment.part else {
            return self.lattice(own, grid, fragment, matrix);
        };
        let Some(piece) = self.piece_outline(spot, matrix) else {
            return;
        };
        let moved = matrix.after(&Matrix {
            dx: -part.at.x.to_f32(),
            dy: -part.at.y.to_f32(),
            ..Matrix::IDENTITY
        });
        self.within(&piece, matrix, Rule::NonZero, |painter| {
            let whole = layout::Bounds::new(Default::default(), part.size);
            painter.lattice(own, &whole.to_rect(), fragment, &moved);
        });
    }

    /// Paints the lines cells share.
    fn lattice(&mut self, own: &Lattice, grid: &Rect, fragment: &Fragment, matrix: &Matrix) {
        let axes = fragment.axes;
        let outer = layout::Size::new(
            Len::px(f64::from(grid.width)),
            Len::px(f64::from(grid.height)),
        );
        let point = |x: Len, y: Len| {
            let at = axes.offset(layout::Logical::new(x, y), layout::Size::default(), outer);
            Point::new(grid.x + at.x.to_f32(), grid.y + at.y.to_f32())
        };
        let mut lines: Vec<(Line, Point, Point)> = Vec::new();
        for (row, strokes) in own.across.iter().enumerate() {
            for (column, stroke) in strokes.iter().enumerate() {
                let (Some(stroke), Some(y)) = (stroke, own.rows.get(row)) else {
                    continue;
                };
                let (Some(from), Some(to)) = (own.columns.get(column), own.columns.get(column + 1))
                else {
                    continue;
                };
                let reach = |at: usize| {
                    let above = row
                        .checked_sub(1)
                        .and_then(|row| own.down.get(row)?.get(at)?.as_ref());
                    let below = own.down.get(row).and_then(|line| line.get(at)?.as_ref());
                    let widths = [above, below].map(|own| own.map_or(Len::ZERO, |own| own.width));
                    widths[0].max(widths[1]).half()
                };
                let (from, to) = (
                    *from.min(to) - reach(column),
                    *to.max(from) + reach(column + 1),
                );
                lines.push((*stroke, point(from, *y), point(to, *y)));
            }
        }
        for (row, strokes) in own.down.iter().enumerate() {
            for (column, stroke) in strokes.iter().enumerate() {
                let (Some(stroke), Some(x)) = (stroke, own.columns.get(column)) else {
                    continue;
                };
                let (Some(from), Some(to)) = (own.rows.get(row), own.rows.get(row + 1)) else {
                    continue;
                };
                lines.push((*stroke, point(*x, *from), point(*x, *to)));
            }
        }
        lines.sort_by_key(|line| line.0.width);
        for (stroke, from, to) in lines {
            let (from, to) = if from.x > to.x || from.y > to.y {
                (to, from)
            } else {
                (from, to)
            };
            let width = stroke.width.to_f32();
            self.line((from, to), width, stroke.style, stroke.color.0, matrix);
        }
    }

    /// Paints a picture around a box and reports whether there is one.
    fn border_image(&mut self, spot: u32, boxes: &Boxes, matrix: &Matrix) -> bool {
        let style = self.style(spot);
        let Some(image) = self.image(spot, style.get(Property::BORDER_IMAGE_SOURCE)) else {
            return false;
        };
        let [top, right, bottom, left] = outset(style);
        let border = &boxes.border;
        let area = Rect::new(
            border.x - left,
            border.y - top,
            border.width + left + right,
            border.height + top + bottom,
        );
        let surface = match &image {
            Image::Pixels(surface, _) => surface.clone(),
            Image::File(address, _) => match self.stage.pixels(address, style) {
                Some(surface) => surface,
                None => return false,
            },
            Image::Vector(document, natural) => {
                let size = (
                    natural.width.unwrap_or(f64::from(area.width)),
                    natural.height.unwrap_or(f64::from(area.height)),
                );
                match self.vector(*document, size, self.style(spot)) {
                    Some(surface) => surface,
                    None => return true,
                }
            }
            Image::Filtered(source, filters) => {
                let natural = source.natural();
                let own = Rect::new(
                    0.0,
                    0.0,
                    natural.width.map_or(area.width, |own| own as f32),
                    natural.height.map_or(area.height, |own| own as f32),
                );
                match self.filtered(spot.into(), source, filters, &own) {
                    Some(surface) => std::sync::Arc::new(surface),
                    None => return true,
                }
            }
            _ => {
                let own = Rect::new(0.0, 0.0, area.width, area.height);
                let scale = Matrix {
                    xx: self.scale as f32,
                    yy: self.scale as f32,
                    ..Matrix::IDENTITY
                };
                let pixels = paint::Area::around(&own.mapped(&scale));
                let mut outline = Outline::default();
                paint::add_rect(&mut outline, &own);
                let made = self.apart(pixels, |painter| {
                    painter.picture(spot, &image, &own, (&outline, &own), &scale, Blend::Over);
                });
                let Some((surface, _)) = made else {
                    return true;
                };
                std::sync::Arc::new(surface)
            }
        };
        let (width, height) = (surface.width as f32, surface.height as f32);
        let by = match &image {
            Image::Plain(_) | Image::Gradient(_) => self.scale as f32,
            _ => {
                let own = image.natural().width.unwrap_or(f64::from(width)) as f32;
                if own > 0.0 { width / own } else { 1.0 }
            }
        };
        let slices = style.get(Property::BORDER_IMAGE_SLICE).items();
        let is_filled = slices.iter().any(|own| own.is(Word::FILL));
        let slices: Vec<&Value> = slices.iter().filter(|own| own.word().is_none()).collect();
        let whole = |at: usize| if at % 2 == 1 { width } else { height };
        let slices: [f32; 4] = four(&slices).map_or([0.0; 4], |own| {
            std::array::from_fn(|at| {
                let own = match own[at] {
                    Value::Number(number) => *number as f32 * by,
                    other => other.resolve(f64::from(whole(at))).unwrap_or(0.0) as f32,
                };
                own.clamp(0.0, whole(at))
            })
        });
        let items: Vec<&Value> = style
            .get(Property::BORDER_IMAGE_WIDTH)
            .items()
            .iter()
            .collect();
        let mut widths: [f32; 4] = four(&items).map_or(boxes.sides, |own| {
            std::array::from_fn(|at| {
                let whole = if at % 2 == 1 { area.width } else { area.height };
                match own[at] {
                    Value::Number(number) => *number as f32 * boxes.sides[at],
                    Value::Word(_) => slices[at] / by,
                    other => other.resolve(f64::from(whole)).unwrap_or(0.0) as f32,
                }
            })
        });
        let fit = (area.width / (widths[1] + widths[3]).max(1e-6))
            .min(area.height / (widths[0] + widths[2]).max(1e-6));
        if fit < 1.0 {
            widths = widths.map(|own| own * fit);
        }
        let words = style.get(Property::BORDER_IMAGE_REPEAT).items();
        let first = words.first().and_then(Value::word).unwrap_or(Word::STRETCH);
        let second = words.get(1).and_then(Value::word).unwrap_or(first);
        let from_x = [0.0, slices[3], width - slices[1], width];
        let from_y = [0.0, slices[0], height - slices[2], height];
        let to_x = [
            area.x,
            area.x + widths[3],
            area.right() - widths[1],
            area.right(),
        ];
        let to_y = [
            area.y,
            area.y + widths[0],
            area.bottom() - widths[2],
            area.bottom(),
        ];
        let smoothing = Self::smoothing(style);
        for row in 0..3 {
            for column in 0..3 {
                if row == 1 && column == 1 && !is_filled {
                    continue;
                }
                let part = [
                    from_x[column],
                    from_y[row],
                    from_x[column + 1],
                    from_y[row + 1],
                ];
                let place = Rect::new(
                    to_x[column],
                    to_y[row],
                    to_x[column + 1] - to_x[column],
                    to_y[row + 1] - to_y[row],
                );
                let (own_width, own_height) = (part[2] - part[0], part[3] - part[1]);
                if own_width <= 0.0 || own_height <= 0.0 || place.is_empty() {
                    continue;
                }
                let scale = match (row, column) {
                    (0, 1) => place.height / own_height,
                    (2, 1) => place.height / own_height,
                    (1, 0 | 2) => place.width / own_width,
                    (1, 1) if widths[0] > 0.0 && slices[0] > 0.0 => widths[0] / slices[0],
                    _ => 1.0 / by,
                };
                let across = Way::new(place.x, place.width, own_width * scale, first, column == 1);
                let down = Way::new(place.y, place.height, own_height * scale, second, row == 1);
                let tile = |x: f32, y: f32| {
                    let map = matrix.after(&Matrix {
                        xx: across.size / own_width,
                        yx: 0.0,
                        xy: 0.0,
                        yy: down.size / own_height,
                        dx: x,
                        dy: y,
                    });
                    let map = map.after(&Matrix {
                        dx: -part[0],
                        dy: -part[1],
                        ..Matrix::IDENTITY
                    });
                    Paint::new(Source::Tile(Tile {
                        surface: surface.clone(),
                        part,
                        projection: Projection::from(&map),
                        repeats: (false, false),
                        smoothing,
                    }))
                };
                for y in down.starts(place.y, place.bottom()) {
                    for x in across.starts(place.x, place.right()) {
                        let own = Rect::new(x, y, across.size, down.size).shared(&place);
                        self.fill_rect(&self.snap(&own, matrix), matrix, &tile(x, y));
                    }
                }
            }
        }
        true
    }
}

/// How the pictures of a border follow each other along a side.
struct Way {
    /// Where one starts.
    start: f32,
    /// How large each is.
    size: f32,
    /// How far it is to the next one.
    step: f32,
    /// How many there are, if that is known.
    count: Option<usize>,
}

impl Way {
    /// Places pictures of a size in a room. Those at corners fill it.
    fn new(from: f32, room: f32, size: f32, repeat: Word, is_middle: bool) -> Way {
        let fills = Way {
            start: from,
            size: room,
            step: room,
            count: Some(1),
        };
        if !is_middle || size <= 0.0 {
            return fills;
        }
        match repeat {
            Word::REPEAT => Way {
                start: from + (room - size) / 2.0,
                size,
                step: size,
                count: None,
            },
            Word::ROUND => {
                let count = (room / size).round().max(1.0);
                Way {
                    start: from,
                    size: room / count,
                    step: room / count,
                    count: Some(count as usize),
                }
            }
            Word::SPACE => {
                let count = (room / size + 1e-4).floor();
                let gap = (room - count * size) / (count + 1.0);
                Way {
                    start: from + gap,
                    size,
                    step: size + gap,
                    count: Some(count as usize),
                }
            }
            _ => fills,
        }
    }

    /// Returns where the pictures between two places start.
    fn starts(&self, low: f32, high: f32) -> Vec<f32> {
        if let Some(count) = self.count {
            return (0..count.min(10_000))
                .map(|at| self.start + self.step * at as f32)
                .collect();
        }
        let first = ((low - self.start - self.size) / self.step).floor() + 1.0;
        let count = ((high - self.start) / self.step).ceil() - first;
        (0..count.clamp(0.0, 10_000.0) as usize)
            .map(|at| self.start + (first + at as f32) * self.step)
            .collect()
    }
}
