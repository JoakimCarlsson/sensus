//! Writing what was drawn on a surface as operators of a page.

use crate::file::{File, number, numbers};
use crate::font::Fonts;
use ::font::{Matrix, Outline, Point, Segment};
use paint::{
    Area, Blend, Clip, Extend, Gradient, Op, Paint, Rect, Rule, Run, Shape, Smoothing, Source,
    Surface, Tile, Trail, add_rect, glyph_outline, unpremultiply,
};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

/// The most copies of a repeated picture that are written one by one.
const MOST_COPIES: i64 = 4000;
/// The most times the colors of a repeating gradient are written again.
const MOST_PERIODS: i32 = 100;

/// What all pages of a file share.
#[derive(Default)]
pub(crate) struct Shared {
    /// The file.
    pub file: File,
    /// The fonts.
    pub fonts: Fonts,
    /// The names and numbers of pictures and forms.
    objects: Vec<usize>,
    /// The graphics states that were written, by their entries.
    states: HashMap<String, usize>,
    /// The graphics states by their numbers.
    state_ids: Vec<usize>,
    /// The shadings.
    shadings: Vec<usize>,
    /// The names of pictures that were written, by their address.
    pictures: HashMap<(usize, bool), usize>,
}

impl Shared {
    /// Returns the dictionary of everything that content names.
    pub(crate) fn resources(&self) -> String {
        let mut out = String::from("<< /ProcSet [/PDF /Text /ImageC /ImageB] /Font <<");
        for (name, subset) in self.fonts.subsets.iter().enumerate() {
            let _ = write!(out, " /F{name} {} 0 R", subset.id);
        }
        let lists = [
            (">> /XObject <<", "X", &self.objects),
            (">> /ExtGState <<", "G", &self.state_ids),
            (">> /Shading <<", "S", &self.shadings),
        ];
        for (start, letter, ids) in lists {
            out.push_str(start);
            for (name, id) in ids.iter().enumerate() {
                let _ = write!(out, " /{letter}{name} {id} 0 R");
            }
        }
        out.push_str(">> >>");
        out
    }

    /// Returns the name of a graphics state with some entries.
    fn state(&mut self, entries: String) -> usize {
        *self.states.entry(entries).or_insert_with_key(|entries| {
            let id = self.file.add(format!("<< /Type /ExtGState {entries} >>"));
            self.state_ids.push(id);
            self.state_ids.len() - 1
        })
    }

    /// Returns the name of the state for some opacity and way of mixing.
    fn opacity(&mut self, alpha: f32, blend: Blend) -> usize {
        let mode = match blend {
            Blend::Multiply => "Multiply",
            Blend::Screen => "Screen",
            Blend::Overlay => "Overlay",
            Blend::Darken => "Darken",
            Blend::Lighten => "Lighten",
            Blend::ColorDodge => "ColorDodge",
            Blend::ColorBurn => "ColorBurn",
            Blend::HardLight => "HardLight",
            Blend::SoftLight => "SoftLight",
            Blend::Difference => "Difference",
            Blend::Exclusion => "Exclusion",
            Blend::Hue => "Hue",
            Blend::Saturation => "Saturation",
            Blend::Color => "Color",
            Blend::Luminosity => "Luminosity",
            _ => "Normal",
        };
        let alpha = (alpha.clamp(0.0, 1.0) * 1000.0).round() / 1000.0;
        self.state(format!("/ca {alpha} /CA {alpha} /BM /{mode} /SMask /None"))
    }

    /// Writes a picture and returns its number in the file.
    fn image_object(&mut self, surface: &Surface, is_smooth: bool) -> usize {
        let (width, height) = (surface.width as usize, surface.height as usize);
        let mut color = Vec::with_capacity(width * height * 3);
        let mut alpha = Vec::with_capacity(width * height);
        for pixel in &surface.pixels {
            let own = unpremultiply(*pixel);
            color.extend_from_slice(&own[..3]);
            alpha.push(own[3]);
        }
        let interpolate = if is_smooth { " /Interpolate true" } else { "" };
        let entries = |space: &str| {
            format!(
                "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /ColorSpace /{space} /BitsPerComponent 8{interpolate}"
            )
        };
        let mask = alpha.iter().any(|alpha| *alpha != 255).then(|| {
            let id = self.file.reserve();
            self.file.set_packed(id, &entries("DeviceGray"), &alpha);
            id
        });
        let mut own = entries("DeviceRGB");
        if let Some(mask) = mask {
            let _ = write!(own, " /SMask {mask} 0 R");
        }
        let stride = width * 3;
        let mut rows = Vec::with_capacity((stride + 1) * height);
        for y in 0..height {
            rows.push(2);
            let row = &color[y * stride..(y + 1) * stride];
            match y.checked_sub(1) {
                Some(above) => {
                    let above = &color[above * stride..y * stride];
                    rows.extend(row.iter().zip(above).map(|(own, up)| own.wrapping_sub(*up)));
                }
                None => rows.extend_from_slice(row),
            }
        }
        let packed = compress::zlib(&rows);
        let id = self.file.reserve();
        if width * height > 4096 {
            let photo = image::write_jpeg(&surface.to_bitmap(), 92);
            if photo.len() * 2 < packed.len() {
                self.file
                    .set_stream(id, &format!("{own} /Filter /DCTDecode"), &photo);
                return id;
            }
        }
        let own = format!(
            "{own} /Filter /FlateDecode /DecodeParms << /Predictor 12 /Colors 3 /Columns {width} >>"
        );
        self.file.set_stream(id, &own, &packed);
        id
    }

    /// Returns the name of a picture that is kept while the file is written.
    fn image(&mut self, surface: &Arc<Surface>, is_smooth: bool, is_kept: bool) -> usize {
        let key = (Arc::as_ptr(surface).addr(), is_smooth);
        if let Some(name) = self.pictures.get(&key).filter(|_| is_kept) {
            return *name;
        }
        let id = self.image_object(surface, is_smooth);
        self.objects.push(id);
        let name = self.objects.len() - 1;
        if is_kept {
            self.pictures.insert(key, name);
        }
        name
    }

    /// Writes a surface that was noted as a form and returns its name.
    fn form(&mut self, surface: &Surface) -> usize {
        let content = Content::of(self, surface);
        let entries = format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 {} {}] \
             /Group << /S /Transparency >> /Resources {RESOURCES} 0 R",
            surface.width, surface.height
        );
        let id = self.file.reserve();
        self.objects.push(id);
        self.file.set_packed(id, &entries, content.as_bytes());
        self.objects.len() - 1
    }
}

/// The number of the object that holds the dictionary of resources.
pub(crate) const RESOURCES: usize = 1;

/// The operators for one surface, in its pixels, down from the top.
pub(crate) struct Content<'a> {
    /// What the file shares.
    shared: &'a mut Shared,
    /// The operators.
    out: String,
    /// All pixels of the surface.
    whole: Area,
    /// The clip that is in force, by its outlines and pixels.
    clip: Option<(usize, Area)>,
}

impl<'a> Content<'a> {
    /// Returns the operators for a surface that was noted.
    pub(crate) fn of(shared: &'a mut Shared, surface: &Surface) -> String {
        let mut content = Content {
            shared,
            out: String::new(),
            whole: surface.area(),
            clip: None,
        };
        for op in surface.record.iter().flat_map(|record| &record.ops) {
            content.op(op);
        }
        if content.clip.is_some() {
            content.out.push_str("Q\n");
        }
        content.out
    }

    /// Writes one thing that was drawn.
    fn op(&mut self, op: &Op) {
        match op {
            Op::Fill {
                outline,
                matrix,
                rule,
                paint,
                clip,
            } => {
                self.clip(clip);
                self.fill(outline, matrix, *rule, paint, clip.area);
            }
            Op::Glyphs {
                font,
                size,
                lean,
                bold,
                glyphs,
                text,
                matrix,
                paint,
                clip,
            } => {
                self.clip(clip);
                let run = Run {
                    font,
                    size: *size,
                    lean: *lean,
                    bold: *bold,
                    glyphs,
                    text,
                };
                self.glyphs(&run, matrix, paint, clip.area);
            }
        }
    }

    /// Makes a clip the one in force.
    fn clip(&mut self, clip: &Clip) {
        let trail = clip.trail.as_ref().map_or(0, |own| Arc::as_ptr(own).addr());
        let key = (trail, clip.area.shared(&self.whole));
        if self.clip == Some(key) {
            return;
        }
        if self.clip.is_some() {
            self.out.push_str("Q\n");
        }
        self.clip = Some(key);
        self.out.push_str("q\n");
        if key.1 != self.whole {
            let area = key.1;
            numbers(
                &mut self.out,
                &[
                    area.left as f32,
                    area.top as f32,
                    area.width() as f32,
                    area.height() as f32,
                ],
            );
            self.out.push_str("re W n\n");
        }
        self.trail(clip.trail.as_deref());
    }

    /// Cuts to the outlines of a trail.
    fn trail(&mut self, trail: Option<&Trail>) {
        let Some(trail) = trail else {
            return;
        };
        self.trail(trail.before.as_deref());
        self.path(&trail.outline, &trail.matrix);
        self.out.push_str(match trail.rule {
            Rule::NonZero => "W n\n",
            Rule::EvenOdd => "W* n\n",
        });
    }

    /// Writes an outline after a map.
    fn path(&mut self, outline: &Outline, matrix: &Matrix) {
        let out = &mut self.out;
        let mut last = Point::default();
        let mut start = Point::default();
        let point = |out: &mut String, own: Point| {
            number(out, own.x);
            number(out, own.y);
        };
        for segment in &outline.segments {
            match *segment {
                Segment::Move(to) => {
                    last = matrix.apply(to);
                    start = last;
                    point(out, last);
                    out.push_str("m ");
                }
                Segment::Line(to) => {
                    last = matrix.apply(to);
                    point(out, last);
                    out.push_str("l ");
                }
                Segment::Quad(one, to) => {
                    let (one, to) = (matrix.apply(one), matrix.apply(to));
                    for end in [last, to] {
                        let own = Point::new(
                            end.x + (one.x - end.x) * 2.0 / 3.0,
                            end.y + (one.y - end.y) * 2.0 / 3.0,
                        );
                        point(out, own);
                    }
                    point(out, to);
                    out.push_str("c ");
                    last = to;
                }
                Segment::Cubic(one, two, to) => {
                    last = matrix.apply(to);
                    point(out, matrix.apply(one));
                    point(out, matrix.apply(two));
                    point(out, last);
                    out.push_str("c ");
                }
                Segment::Close => {
                    out.push_str("h ");
                    last = start;
                }
            }
        }
    }

    /// Writes the operator that colors what follows, with its opacity.
    fn color(&mut self, color: [u8; 4], alpha: f32, blend: Blend) {
        let [red, green, blue, own] = unpremultiply(color);
        let state = self.shared.opacity(alpha * f32::from(own) / 255.0, blend);
        let _ = write!(self.out, "/G{state} gs ");
        for part in [red, green, blue] {
            number(&mut self.out, f32::from(part) / 255.0);
        }
        self.out.push_str("rg\n");
    }

    /// Fills an outline.
    fn fill(&mut self, outline: &Outline, matrix: &Matrix, rule: Rule, paint: &Paint, clip: Area) {
        let operator = match rule {
            Rule::NonZero => "f\n",
            Rule::EvenOdd => "f*\n",
        };
        match &paint.source {
            Source::Color(color) => {
                self.color(*color, paint.alpha, paint.blend);
                match (rule, ring_sides(outline)) {
                    (Rule::EvenOdd, Some(sides)) => {
                        self.path(&sides, matrix);
                        self.out.push_str("f\n");
                    }
                    _ => {
                        self.path(outline, matrix);
                        self.out.push_str(operator);
                    }
                }
            }
            Source::Gradient(gradient) => {
                if !self.gradient(outline, matrix, rule, paint, gradient, clip) {
                    self.raster(outline, matrix, rule, paint, clip);
                }
            }
            Source::Tile(tile) => {
                if !self.tile(outline, matrix, rule, paint, tile, clip) {
                    self.raster(outline, matrix, rule, paint, clip);
                }
            }
        }
    }

    /// Returns the pixels around an outline that can change.
    fn around(&self, outline: &Outline, matrix: &Matrix, clip: Area) -> Area {
        let mut own = outline.clone();
        own.transform(matrix);
        own.bounds().map_or_else(Area::default, |(low, high)| {
            Area::new(
                low.x.floor() as i32,
                low.y.floor() as i32,
                high.x.ceil() as i32,
                high.y.ceil() as i32,
            )
            .shared(&clip)
            .shared(&self.whole)
        })
    }

    /// Fills an outline with pixels, for what cannot be written as shapes.
    fn raster(
        &mut self,
        outline: &Outline,
        matrix: &Matrix,
        rule: Rule,
        paint: &Paint,
        clip: Area,
    ) {
        let area = self.around(outline, matrix, clip);
        if area.is_empty() {
            return;
        }
        let mut surface = Surface::new(area.width() as u32, area.height() as u32);
        let (x, y) = (-area.left as f32, -area.top as f32);
        let shift = Matrix {
            dx: x,
            dy: y,
            ..Matrix::IDENTITY
        };
        let own = Paint {
            source: paint.source.moved(x, y),
            alpha: 1.0,
            blend: Blend::Over,
            is_smooth: paint.is_smooth,
        };
        let all = surface.clip();
        surface.fill(outline, &shift.after(matrix), rule, &own, &all);
        let name = self.shared.image(&Arc::new(surface), true, false);
        let state = self.shared.opacity(paint.alpha, paint.blend);
        let _ = write!(self.out, "q /G{state} gs ");
        numbers(
            &mut self.out,
            &[
                area.width() as f32,
                0.0,
                0.0,
                -area.height() as f32,
                area.left as f32,
                area.bottom as f32,
            ],
        );
        let _ = writeln!(self.out, "cm /X{name} Do Q");
    }

    /// Fills an outline with a picture or a surface that was noted. Returns
    /// `false` if that cannot be written as it is.
    fn tile(
        &mut self,
        outline: &Outline,
        matrix: &Matrix,
        rule: Rule,
        paint: &Paint,
        tile: &Tile,
        clip: Area,
    ) -> bool {
        let map = tile.projection.0;
        if map[6] != 0.0 || map[7] != 0.0 || map[8] != 1.0 {
            return false;
        }
        let place = Matrix {
            xx: map[0],
            xy: map[1],
            dx: map[2],
            yx: map[3],
            yy: map[4],
            dy: map[5],
        };
        let (width, height) = (tile.surface.width as f32, tile.surface.height as f32);
        let [left, top, right, bottom] = tile.part;
        let is_whole = left <= 0.0 && top <= 0.0 && right >= width && bottom >= height;
        if width < 1.0 || height < 1.0 || right <= left || bottom <= top {
            return true;
        }
        let (across, down) = (right - left, bottom - top);
        let mut copies = [(0i64, 1i64); 2];
        if tile.repeats.0 || tile.repeats.1 {
            let Some(back) = paint::invert(&place) else {
                return true;
            };
            let area = self.around(outline, matrix, clip);
            let corners = paint::Rect::new(
                area.left as f32,
                area.top as f32,
                area.width() as f32,
                area.height() as f32,
            )
            .mapped(&back);
            let range = |repeats: bool, from: f32, to: f32, start: f32, size: f32| {
                if !repeats {
                    return (0, 1);
                }
                let first = ((from - start) / size).floor() as i64;
                (first, ((to - start) / size).ceil() as i64)
            };
            copies = [
                range(tile.repeats.0, corners.x, corners.right(), left, across),
                range(tile.repeats.1, corners.y, corners.bottom(), top, down),
            ];
        }
        let count = (copies[0].1 - copies[0].0).saturating_mul(copies[1].1 - copies[1].0);
        if count > MOST_COPIES {
            return false;
        }
        let is_form = tile.surface.record.is_some() && is_whole && count == 1;
        let name = if is_form {
            self.shared.form(&tile.surface)
        } else {
            let solid = tile.surface.solid();
            let is_kept = tile.surface.record.is_none();
            let is_smooth = tile.smoothing == Smoothing::Smooth;
            self.shared.image(&solid, is_smooth, is_kept)
        };
        let state = self.shared.opacity(paint.alpha, paint.blend);
        let _ = write!(self.out, "q /G{state} gs ");
        self.path(outline, matrix);
        self.out.push_str(match rule {
            Rule::NonZero => "W n\n",
            Rule::EvenOdd => "W* n\n",
        });
        for y in copies[1].0..copies[1].1 {
            for x in copies[0].0..copies[0].1 {
                let own = place.after(&Matrix {
                    dx: x as f32 * across,
                    dy: y as f32 * down,
                    ..Matrix::IDENTITY
                });
                self.out.push_str("q ");
                numbers(
                    &mut self.out,
                    &[own.xx, own.yx, own.xy, own.yy, own.dx, own.dy],
                );
                self.out.push_str("cm ");
                if !is_whole {
                    numbers(&mut self.out, &[left, top, across, down]);
                    self.out.push_str("re W n ");
                }
                if !is_form {
                    numbers(&mut self.out, &[width, 0.0, 0.0, -height, 0.0, height]);
                    self.out.push_str("cm ");
                }
                let _ = writeln!(self.out, "/X{name} Do Q");
            }
        }
        self.out.push_str("Q\n");
        true
    }

    /// Fills an outline with a gradient as a shading. Returns `false` for the
    /// kinds there is none for.
    fn gradient(
        &mut self,
        outline: &Outline,
        matrix: &Matrix,
        rule: Rule,
        paint: &Paint,
        gradient: &Gradient,
        clip: Area,
    ) -> bool {
        if matches!(gradient.shape, Shape::Turn(..)) {
            return false;
        }
        let Some(back) = paint::invert(&gradient.matrix) else {
            return true;
        };
        let stops = straight_stops(gradient);
        let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
            return true;
        };
        let (mut from, mut to) = (first.0, last.0.max(first.0 + 1e-4));
        let mut all = stops.clone();
        if gradient.extend != Extend::Pad {
            let area = self.around(outline, matrix, clip);
            let corners = [
                (area.left, area.top),
                (area.right, area.top),
                (area.left, area.bottom),
                (area.right, area.bottom),
            ]
            .map(|(x, y)| back.apply(Point::new(x as f32, y as f32)));
            let places = corners.map(|point| match gradient.shape {
                Shape::Line(start, end) => {
                    let (x, y) = (end.x - start.x, end.y - start.y);
                    ((point.x - start.x) * x + (point.y - start.y) * y) / (x * x + y * y)
                }
                Shape::Circles(center, small, _, large) => {
                    let far = (point.x - center.x).hypot(point.y - center.y);
                    (far - small) / (large - small)
                }
                Shape::Turn(..) => 0.0,
            });
            let period = to - from;
            let low = places.into_iter().fold(f32::MAX, f32::min);
            let low = match gradient.shape {
                Shape::Circles(..) => from.min(0.0),
                _ => low,
            };
            let high = places.into_iter().fold(f32::MIN, f32::max);
            let begin = (((low - from) / period).floor() as i32).clamp(-MOST_PERIODS, 0);
            let end = (((high - from) / period).ceil() as i32).clamp(1, MOST_PERIODS);
            all.clear();
            for turn in begin..end {
                let is_reversed = gradient.extend == Extend::Reflect && turn.rem_euclid(2) == 1;
                let shift = turn as f32 * period;
                if is_reversed {
                    let own = stops.iter().rev();
                    all.extend(own.map(|(at, color)| (from + (to - *at) + shift, *color)));
                } else {
                    all.extend(stops.iter().map(|(at, color)| (*at + shift, *color)));
                }
            }
            (from, to) = (all[0].0, all[all.len() - 1].0);
        }
        let coords = match gradient.shape {
            Shape::Line(start, end) => {
                let at = |t: f32| {
                    [
                        start.x + (end.x - start.x) * t,
                        start.y + (end.y - start.y) * t,
                    ]
                };
                [at(from), at(to)].concat()
            }
            Shape::Circles(one, small, two, large) => {
                let at = |t: f32| {
                    [
                        one.x + (two.x - one.x) * t,
                        one.y + (two.y - one.y) * t,
                        (small + (large - small) * t).max(0.0),
                    ]
                };
                [at(from), at(to)].concat()
            }
            Shape::Turn(..) => return false,
        };
        let kind = if coords.len() == 4 { 2 } else { 3 };
        let spread: Vec<(f32, [f32; 4])> = all
            .iter()
            .map(|(at, color)| (((*at - from) / (to - from)).clamp(0.0, 1.0), *color))
            .collect();
        let mut place = String::new();
        numbers(&mut place, &coords);
        let color = self.shading(kind, &place, &spread, 0..3);
        let state = self.shared.opacity(paint.alpha, paint.blend);
        let _ = write!(self.out, "q /G{state} gs ");
        self.path(outline, matrix);
        self.out.push_str(match rule {
            Rule::NonZero => "W n\n",
            Rule::EvenOdd => "W* n\n",
        });
        let own = gradient.matrix;
        let mut map = String::new();
        numbers(&mut map, &[own.xx, own.yx, own.xy, own.yy, own.dx, own.dy]);
        if spread.iter().any(|(_, color)| color[3] < 1.0) {
            let gray = self.shading(kind, &place, &spread, 3..4);
            let mask = self.shared.file.reserve();
            let entries = format!(
                "/Type /XObject /Subtype /Form /BBox [0 0 {} {}] \
                 /Group << /S /Transparency /CS /DeviceGray >> /Resources {RESOURCES} 0 R",
                self.whole.right, self.whole.bottom
            );
            let content = format!("q {map}cm /S{gray} sh Q");
            self.shared
                .file
                .set_packed(mask, &entries, content.as_bytes());
            let masked = self
                .shared
                .state(format!("/SMask << /S /Luminosity /G {mask} 0 R >>"));
            let _ = write!(self.out, "/G{masked} gs ");
        }
        let _ = writeln!(self.out, "{map}cm /S{color} sh Q");
        true
    }

    /// Writes a shading of some parts of the colors of stops and returns its
    /// name.
    fn shading(
        &mut self,
        kind: u8,
        coords: &str,
        stops: &[(f32, [f32; 4])],
        parts: std::ops::Range<usize>,
    ) -> usize {
        let color = |own: &[f32; 4]| {
            let mut out = String::new();
            numbers(&mut out, &own[parts.clone()]);
            out
        };
        let pieces: Vec<String> = stops
            .windows(2)
            .map(|pair| {
                format!(
                    "<< /FunctionType 2 /Domain [0 1] /N 1 /C0 [{}] /C1 [{}] >>",
                    color(&pair[0].1),
                    color(&pair[1].1)
                )
            })
            .collect();
        let mut last = 0.0f32;
        let mut bounds = String::new();
        for stop in stops.iter().take(stops.len() - 1).skip(1) {
            last = stop.0.max(last + 1e-6).min(1.0);
            let _ = write!(bounds, "{last:.6} ");
        }
        let function = format!(
            "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{bounds}] /Encode [{}] >>",
            pieces.join(" "),
            "0 1 ".repeat(pieces.len())
        );
        let space = if parts.len() == 1 {
            "DeviceGray"
        } else {
            "DeviceRGB"
        };
        let id = self.shared.file.add(format!(
            "<< /ShadingType {kind} /ColorSpace /{space} /Coords [{coords}] \
             /Function {function} /Extend [true true] >>"
        ));
        self.shared.shadings.push(id);
        self.shared.shadings.len() - 1
    }

    /// Writes glyphs as text of a font.
    fn glyphs(&mut self, run: &Run<'_>, matrix: &Matrix, paint: &Paint, clip: Area) {
        let face = &run.font.face;
        let color = match paint.source {
            Source::Color(color) => color,
            _ => [0, 0, 0, 255],
        };
        let is_plain = matches!(paint.source, Source::Color(_)) && !face.has_colors();
        if !is_plain {
            self.painted_glyphs(run, matrix, paint, clip);
        }
        let font = self.shared.fonts.of(&mut self.shared.file, run);
        let face_has_text = !run.text.is_empty();
        self.color(color, paint.alpha, paint.blend);
        let _ = writeln!(self.out, "BT /F{font} 1 Tf");
        if !is_plain {
            self.out.push_str("3 Tr\n");
        }
        let mut pen: Option<Point> = None;
        for (at, (glyph, point)) in run.glyphs.iter().enumerate() {
            let said = face_has_text.then(|| run.text.get(at).map_or("", |own| &**own));
            let subset = &mut self.shared.fonts.subsets[font];
            let code = subset.glyph(*glyph, said);
            let width = subset.width(*glyph);
            match pen.filter(|pen| (pen.y - point.y).abs() < 1e-3) {
                Some(pen) => {
                    let gap = (pen.x - point.x) / run.size * 1000.0;
                    if gap.abs() > 0.05 {
                        number(&mut self.out, gap);
                    }
                }
                None => {
                    if pen.is_some() {
                        self.out.push_str("] TJ\n");
                    }
                    let own = matrix.after(&Matrix {
                        xx: run.size,
                        yx: 0.0,
                        xy: 0.0,
                        yy: -run.size,
                        dx: point.x,
                        dy: point.y,
                    });
                    for part in [own.xx, own.yx, own.xy, own.yy] {
                        let _ = write!(self.out, "{part:.4} ");
                    }
                    numbers(&mut self.out, &[own.dx, own.dy]);
                    self.out.push_str("Tm [");
                }
            }
            let _ = write!(self.out, "<{code:04X}>");
            pen = Some(Point::new(point.x + width * run.size / 1000.0, point.y));
        }
        if pen.is_some() {
            self.out.push_str("] TJ\n");
        }
        if !is_plain {
            self.out.push_str("0 Tr\n");
        }
        self.out.push_str("ET\n");
    }

    /// Draws glyphs that have colors of their own, or are painted with more
    /// than one color, as shapes and pictures.
    fn painted_glyphs(&mut self, run: &Run<'_>, matrix: &Matrix, paint: &Paint, clip: Area) {
        let face = &run.font.face;
        for (glyph, point) in run.glyphs {
            let moved = matrix.after(&Matrix {
                dx: point.x,
                dy: point.y,
                ..Matrix::IDENTITY
            });
            let layers = face.layers(*glyph, 0);
            for layer in &layers {
                let outline = glyph_outline(run, layer.glyph);
                let own = Paint {
                    source: match layer.color {
                        Some(color) => Source::Color(paint::premultiply(color)),
                        None => paint.source.clone(),
                    },
                    ..paint.clone()
                };
                self.fill(&outline, &moved, Rule::NonZero, &own, clip);
            }
            if !layers.is_empty() {
                continue;
            }
            let picture = face
                .picture(*glyph, run.size)
                .and_then(|picture| Some((image::read(picture.data).ok()?, picture)));
            let Some((read, picture)) = picture else {
                let outline = glyph_outline(run, *glyph);
                self.fill(&outline, &moved, Rule::NonZero, paint, clip);
                continue;
            };
            let surface = Arc::new(Surface::from_bitmap(image::Bitmap::clone(read.first())));
            let scale = run.size / picture.size;
            let height = surface.height as f32;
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
            let width = surface.width as f32;
            let name = self.shared.image(&surface, true, false);
            let state = self.shared.opacity(paint.alpha, paint.blend);
            let _ = write!(self.out, "q /G{state} gs ");
            let own = place.after(&Matrix {
                xx: width,
                yx: 0.0,
                xy: 0.0,
                yy: -height,
                dx: 0.0,
                dy: height,
            });
            numbers(
                &mut self.out,
                &[own.xx, own.yx, own.xy, own.yy, own.dx, own.dy],
            );
            let _ = writeln!(self.out, "cm /X{name} Do Q");
        }
    }
}

/// Returns the left, top, right and bottom of five segments that draw an
/// upright rectangle.
fn bounds_of(segments: &[Segment]) -> Option<[f32; 4]> {
    let [
        Segment::Move(a),
        Segment::Line(b),
        Segment::Line(c),
        Segment::Line(d),
        Segment::Close,
    ] = *segments
    else {
        return None;
    };
    let is_upright = a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x;
    is_upright.then(|| [a.x.min(c.x), a.y.min(c.y), a.x.max(c.x), a.y.max(c.y)])
}

/// Returns the area between two upright rectangles, one inside of the other,
/// as rectangles that do not overlap. Viewers paint a hairline where the sides
/// of the two coincide, so sides without width are left out.
fn ring_sides(outline: &Outline) -> Option<Outline> {
    if outline.segments.len() != 10 {
        return None;
    }
    let [left, top, right, bottom] = bounds_of(&outline.segments[..5])?;
    let [from, down, to, up] = bounds_of(&outline.segments[5..])?;
    if from < left || down < top || to > right || up > bottom {
        return None;
    }
    let mut sides = Outline::default();
    for [x, y, end, low] in [
        [left, top, right, down],
        [left, up, right, bottom],
        [left, down, from, up],
        [to, down, right, up],
    ] {
        if end > x && low > y {
            add_rect(&mut sides, &Rect::new(x, y, end - x, low - y));
        }
    }
    Some(sides)
}

/// Returns the stops of a gradient with colors that are not multiplied by their
/// alpha. A color that cannot be seen takes those beside it, as mixing
/// multiplied colors would.
fn straight_stops(gradient: &Gradient) -> Vec<(f32, [f32; 4])> {
    if !gradient.is_premultiplied {
        return gradient.stops.clone();
    }
    let straight = |color: [f32; 4]| {
        let alpha = color[3];
        if alpha <= 0.0 {
            return color;
        }
        [color[0] / alpha, color[1] / alpha, color[2] / alpha, alpha]
    };
    let mut out = Vec::with_capacity(gradient.stops.len());
    for (number, (at, color)) in gradient.stops.iter().enumerate() {
        if color[3] > 0.0 {
            out.push((*at, straight(*color)));
            continue;
        }
        let before = number.checked_sub(1).map(|other| gradient.stops[other].1);
        let after = gradient.stops.get(number + 1).map(|other| other.1);
        for beside in [before, after].into_iter().flatten() {
            let own = straight(beside);
            out.push((*at, [own[0], own[1], own[2], 0.0]));
        }
    }
    out
}
