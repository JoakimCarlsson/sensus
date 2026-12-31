//! Bitmaps that are drawn on.

use crate::raster::{Area, Mask, Raster, Rule};
use crate::record::{Op, Record, Trail, solid_paint};
use crate::source::{Projection, Shader, Smoothing, Source, Tile};
use crate::{Blend, Pixel, Rect, div255, premultiply, unpremultiply};
use font::{Matrix, Outline, Point};
use std::sync::Arc;

/// Pixels that are drawn on. Colors are multiplied by their alpha.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Surface {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// The pixels.
    pub pixels: Vec<Pixel>,
    /// What was drawn, if that is noted instead of coloring pixels, which then
    /// are not there.
    pub record: Option<Box<Record>>,
}

/// Where drawing has an effect.
#[derive(Clone, PartialEq, Debug)]
pub struct Clip {
    /// The pixels that can change.
    pub area: Area,
    /// How much each of them can.
    pub mask: Option<Arc<Mask>>,
    /// The outlines it is cut to, if drawing is noted.
    pub trail: Option<Arc<Trail>>,
    /// Whether drawing is noted, so that no mask is made.
    pub is_recorded: bool,
}

impl Clip {
    /// Makes a clip of whole pixels.
    pub fn new(area: Area) -> Clip {
        Clip {
            area,
            mask: None,
            trail: None,
            is_recorded: false,
        }
    }

    /// Returns what is inside of any of some clips, each of which was made
    /// from this one. Nothing is inside of none of them.
    #[must_use]
    pub fn any(&self, parts: &[Clip]) -> Clip {
        let area = parts
            .iter()
            .map(|part| part.area)
            .filter(|area| !area.is_empty())
            .reduce(|all, own| {
                Area::new(
                    all.left.min(own.left),
                    all.top.min(own.top),
                    all.right.max(own.right),
                    all.bottom.max(own.bottom),
                )
            });
        let Some(area) = area else {
            return Clip::new(Area::default());
        };
        let mut out = Mask::new(area);
        for part in parts.iter().filter(|part| !part.area.is_empty()) {
            for y in part.area.top..part.area.bottom {
                let from = (part.area.left - area.left) as usize;
                let width = part.area.width() as usize;
                let row = &mut out.row_mut(y)[from..from + width];
                for (at, cover) in row.iter_mut().enumerate() {
                    let own = part.mask.as_ref().map_or(255, |mask| {
                        mask.row(y)[(part.area.left - mask.area.left) as usize + at]
                    });
                    let kept = u32::from(*cover) * u32::from(255 - own);
                    *cover = own.saturating_add(div255(kept) as u8);
                }
            }
        }
        Clip {
            mask: Some(Arc::new(out)),
            ..Clip::new(area)
        }
    }

    /// Returns what is inside of this but not inside of `other`, which was made
    /// from the same clip. Nothing is taken away from drawing that is noted.
    #[must_use]
    pub fn without(&self, other: &Clip) -> Clip {
        if self.is_recorded || self.area.is_empty() || other.area.is_empty() {
            return self.clone();
        }
        let area = self.area;
        let shared = area.shared(&other.area);
        let mut out = Mask::new(area);
        for y in area.top..area.bottom {
            let row = out.row_mut(y);
            match &self.mask {
                Some(mask) => {
                    let from = (area.left - mask.area.left) as usize;
                    let width = row.len();
                    row.copy_from_slice(&mask.row(y)[from..from + width]);
                }
                None => row.fill(255),
            }
            if y < shared.top || y >= shared.bottom {
                continue;
            }
            for x in shared.left..shared.right {
                let taken = other
                    .mask
                    .as_ref()
                    .map_or(255, |mask| mask.row(y)[(x - mask.area.left) as usize]);
                let cover = &mut row[(x - area.left) as usize];
                *cover = div255(u32::from(*cover) * u32::from(255 - taken)) as u8;
            }
        }
        Clip {
            mask: Some(Arc::new(out)),
            ..Clip::new(area)
        }
    }

    /// Returns what is also inside an outline.
    #[must_use]
    pub fn within(&self, outline: &Outline, matrix: &Matrix, rule: Rule, is_smooth: bool) -> Clip {
        if self.is_recorded {
            return self.noted(outline, matrix, rule);
        }
        if let Some(area) = whole(outline, matrix).filter(|_| self.mask.is_none()) {
            return Clip::new(self.area.shared(&area));
        }
        let Some((low, high)) = bounds(outline, matrix) else {
            return Clip::new(Area::default());
        };
        let around = Rect::new(low.x, low.y, high.x - low.x, high.y - low.y);
        let area = self.area.shared(&Area::around(&around));
        if area.is_empty() {
            return Clip::new(Area::default());
        }
        let mut raster = Raster::new(area);
        raster.add(outline, matrix);
        let mut mask = raster.mask(rule);
        if !is_smooth {
            let covers = mask.covers.iter_mut();
            covers.for_each(|cover| *cover = if *cover >= 128 { 255 } else { 0 });
        }
        if let Some(before) = &self.mask {
            for y in area.top..area.bottom {
                let from = (area.left - before.area.left) as usize;
                let row = &before.row(y)[from..];
                for (cover, before) in mask.row_mut(y).iter_mut().zip(row) {
                    *cover = div255(u32::from(*cover) * u32::from(*before)) as u8;
                }
            }
        }
        Clip {
            mask: Some(Arc::new(mask)),
            ..Clip::new(area)
        }
    }

    /// Returns what is also inside an outline, for drawing that is noted.
    fn noted(&self, outline: &Outline, matrix: &Matrix, rule: Rule) -> Clip {
        if let Some(area) = whole(outline, matrix) {
            return Clip {
                area: self.area.shared(&area),
                ..self.clone()
            };
        }
        let area = bounds(outline, matrix).map_or_else(Area::default, |(low, high)| {
            let around = Rect::new(low.x, low.y, high.x - low.x, high.y - low.y);
            self.area.shared(&Area::around(&around))
        });
        let trail = Trail {
            outline: outline.clone(),
            matrix: *matrix,
            rule,
            before: self.trail.clone(),
        };
        Clip {
            area,
            trail: Some(Arc::new(trail)),
            ..self.clone()
        }
    }

    /// Returns what is also covered by a mask.
    #[must_use]
    pub fn masked(&self, mask: &Mask) -> Clip {
        let area = self.area.shared(&mask.area);
        if self.is_recorded {
            return Clip {
                area,
                ..self.clone()
            };
        }
        if area.is_empty() {
            return Clip::new(Area::default());
        }
        let mut out = Mask::new(area);
        for y in area.top..area.bottom {
            let from = (area.left - mask.area.left) as usize;
            let own = &mask.row(y)[from..];
            for (at, (place, cover)) in out.row_mut(y).iter_mut().zip(own).enumerate() {
                let before = self.mask.as_ref().map_or(255, |before| {
                    before.row(y)[(area.left - before.area.left) as usize + at]
                });
                *place = div255(u32::from(*cover) * u32::from(before)) as u8;
            }
        }
        Clip {
            mask: Some(Arc::new(out)),
            ..Clip::new(area)
        }
    }
}

/// Returns the lowest and highest coordinates of an outline after a map.
fn bounds(outline: &Outline, matrix: &Matrix) -> Option<(Point, Point)> {
    let (low, high) = outline.bounds()?;
    let own = Rect::new(low.x, low.y, high.x - low.x, high.y - low.y).mapped(matrix);
    let sum = own.x + own.y + own.width + own.height;
    sum.is_finite().then(|| {
        (
            Point::new(own.x, own.y),
            Point::new(own.right(), own.bottom()),
        )
    })
}

/// Returns the pixels of an outline if it is a rectangle of whole pixels.
fn whole(outline: &Outline, matrix: &Matrix) -> Option<Area> {
    let rect = straight(outline, matrix)?;
    let sides = [rect.x, rect.y, rect.right(), rect.bottom()];
    let is_whole = sides.iter().all(|side| (side - side.round()).abs() < 1e-3);
    let [left, top, right, bottom] = sides.map(|side| side.round() as i32);
    is_whole.then(|| Area::new(left, top, right, bottom))
}

/// Returns an outline as a rectangle if it is one with straight sides.
fn straight(outline: &Outline, matrix: &Matrix) -> Option<Rect> {
    use font::Segment::{Close, Line, Move};
    let [Move(a), Line(b), Line(c), Line(d), ref rest @ ..] = outline.segments[..] else {
        return None;
    };
    if !matches!(rest, [] | [Close]) {
        return None;
    }
    let [a, b, c, d] = [a, b, c, d].map(|point| matrix.apply(point));
    let is_straight = (a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y)
        || (a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x);
    is_straight.then(|| {
        let (left, right) = (a.x.min(c.x), a.x.max(c.x));
        let (top, bottom) = (a.y.min(c.y), a.y.max(c.y));
        Rect::new(left, top, right - left, bottom - top)
    })
}

/// How something is painted.
#[derive(Clone, Debug)]
pub struct Paint {
    /// Where the colors come from.
    pub source: Source,
    /// How much of them is used, up to 1.
    pub alpha: f32,
    /// How they are put onto what is there.
    pub blend: Blend,
    /// Whether edges are smooth.
    pub is_smooth: bool,
}

impl Paint {
    /// Makes a paint of one color, whose parts are not multiplied by alpha.
    pub fn color(color: [u8; 4]) -> Paint {
        Paint::new(Source::Color(premultiply(color)))
    }

    /// Makes a paint.
    pub fn new(source: Source) -> Paint {
        Paint {
            source,
            alpha: 1.0,
            blend: Blend::Over,
            is_smooth: true,
        }
    }
}

/// Puts one color onto pixels that are all covered by the same.
#[inline]
fn paint_color(row: &mut [Pixel], color: Pixel, cover: u8, blend: Blend) {
    if blend == Blend::Over {
        let color = scale(color, u32::from(cover));
        if color[3] == 255 {
            row.fill(color);
            return;
        }
        let rest = 255 - u32::from(color[3]);
        for pixel in row {
            for (part, own) in pixel.iter_mut().zip(color) {
                *part = own + div255(u32::from(*part) * rest) as u8;
            }
        }
        return;
    }
    for pixel in row {
        *pixel = blend.mix(scale(color, u32::from(cover)), *pixel);
    }
}

/// Multiplies all parts of a color by a share of 255.
#[inline(always)]
pub(crate) fn scale(pixel: Pixel, share: u32) -> Pixel {
    if share == 255 {
        return pixel;
    }
    pixel.map(|part| div255(u32::from(part) * share) as u8)
}

/// Mixes two colors by a share of 255 of the first one.
#[inline]
fn between(one: Pixel, other: Pixel, share: u32) -> Pixel {
    std::array::from_fn(|at| {
        div255(u32::from(one[at]) * share + u32::from(other[at]) * (255 - share)) as u8
    })
}

impl Surface {
    /// Makes a surface that is transparent.
    pub fn new(width: u32, height: u32) -> Surface {
        Surface {
            width,
            height,
            pixels: vec![[0; 4]; width as usize * height as usize],
            record: None,
        }
    }

    /// Makes a surface from a picture.
    pub fn from_bitmap(bitmap: image::Bitmap) -> Surface {
        let mut pixels = bitmap.pixels;
        if !image::are_opaque(&pixels) {
            for pixel in &mut pixels {
                *pixel = premultiply(*pixel);
            }
        }
        Surface {
            width: bitmap.width,
            height: bitmap.height,
            pixels,
            record: None,
        }
    }

    /// Shows an opaque picture as it is seen with a deficiency of vision, which
    /// is named as tools name it. Other names leave it as it is. The colors
    /// are mixed in linear light with the matrices of Machado, Oliveira and
    /// Fernandes, as Chrome does.
    pub fn see_as(&mut self, deficiency: &str) {
        let linear: [f32; 256] = std::array::from_fn(|value| {
            let value = value as f32 / 255.0;
            match value <= 0.04045 {
                true => value / 12.92,
                false => ((value + 0.055) / 1.055).powf(2.4),
            }
        });
        let coded = |value: f32| {
            let value = value.clamp(0.0, 1.0);
            let value = match value <= 0.003_130_8 {
                true => value * 12.92,
                false => 1.055 * value.powf(1.0 / 2.4) - 0.055,
            };
            (value * 255.0).round() as u8
        };
        let matrix: [[f32; 3]; 3] = match deficiency {
            "blurredVision" => return self.soften(2.0, &linear, coded),
            "reducedContrast" => {
                for pixel in &mut self.pixels {
                    for part in &mut pixel[..3] {
                        *part = coded(linear[usize::from(*part)] + 0.5);
                    }
                }
                return;
            }
            "achromatopsia" => [[0.2126, 0.7152, 0.0722]; 3],
            "deuteranopia" => [
                [0.367, 0.861, -0.228],
                [0.280, 0.673, 0.047],
                [-0.012, 0.043, 0.969],
            ],
            "protanopia" => [
                [0.152, 1.053, -0.205],
                [0.115, 0.786, 0.099],
                [-0.004, -0.048, 1.052],
            ],
            "tritanopia" => [
                [1.256, -0.077, -0.179],
                [-0.078, 0.931, 0.148],
                [0.005, 0.691, 0.304],
            ],
            _ => return,
        };
        for pixel in &mut self.pixels {
            let given = [0, 1, 2].map(|at| linear[usize::from(pixel[at])]);
            for (at, row) in matrix.iter().enumerate() {
                pixel[at] = coded(row[0] * given[0] + row[1] * given[1] + row[2] * given[2]);
            }
        }
    }

    /// Blurs the colors by a standard deviation in linear light. The pixels at
    /// the edges are mixed with the white that lies behind a page.
    fn soften(&mut self, deviation: f32, linear: &[f32; 256], coded: impl Fn(f32) -> u8) {
        let (width, height) = (self.width as usize, self.height as usize);
        if width == 0 || height == 0 {
            return;
        }
        let reach = (deviation * 3.0).ceil() as isize;
        let weight = |at: isize| (-((at * at) as f32) / (2.0 * deviation * deviation)).exp();
        let sum: f32 = (-reach..=reach).map(weight).sum();
        let weights: Vec<f32> = (-reach..=reach).map(|at| weight(at) / sum).collect();
        let mix = |from: &[[f32; 3]], place: usize, step: usize, at: usize, length: usize| {
            let mut mixed = [0.0; 3];
            for (far, weight) in (-reach..=reach).zip(&weights) {
                let other = at as isize + far;
                let is_inside = (0..length as isize).contains(&other);
                let color = match is_inside {
                    true => from[place + other as usize * step],
                    false => [1.0; 3],
                };
                for (mixed, part) in mixed.iter_mut().zip(color) {
                    *mixed += part * weight;
                }
            }
            mixed
        };
        let given: Vec<[f32; 3]> = self
            .pixels
            .iter()
            .map(|pixel| [0, 1, 2].map(|at| linear[usize::from(pixel[at])]))
            .collect();
        let across: Vec<[f32; 3]> = (0..width * height)
            .map(|place| mix(&given, place - place % width, 1, place % width, width))
            .collect();
        for (place, pixel) in self.pixels.iter_mut().enumerate() {
            let mixed = mix(&across, place % width, width, place / width, height);
            for (part, mixed) in pixel.iter_mut().zip(mixed) {
                *part = coded(mixed);
            }
        }
    }

    /// Makes a picture from the surface.
    pub fn to_bitmap(&self) -> image::Bitmap {
        image::Bitmap {
            width: self.width,
            height: self.height,
            pixels: match image::are_opaque(&self.pixels) {
                true => self.pixels.clone(),
                false => self.pixels.iter().map(|own| unpremultiply(*own)).collect(),
            },
        }
    }

    /// Turns the surface into a picture.
    pub fn into_bitmap(self) -> image::Bitmap {
        let mut pixels = self.pixels;
        if !image::are_opaque(&pixels) {
            for pixel in &mut pixels {
                *pixel = unpremultiply(*pixel);
            }
        }
        image::Bitmap {
            width: self.width,
            height: self.height,
            pixels,
        }
    }

    /// Returns all its pixels as an area.
    pub fn area(&self) -> Area {
        Area::new(0, 0, self.width as i32, self.height as i32)
    }

    /// Returns a pixel, which is transparent outside.
    #[inline]
    pub fn pixel(&self, x: i32, y: i32) -> Pixel {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return [0; 4];
        }
        self.pixels[y as usize * self.width as usize + x as usize]
    }

    /// Returns a row.
    #[inline]
    pub fn row(&self, y: u32) -> &[Pixel] {
        let from = y as usize * self.width as usize;
        &self.pixels[from..from + self.width as usize]
    }

    /// Returns a row to be changed.
    #[inline]
    pub fn row_mut(&mut self, y: u32) -> &mut [Pixel] {
        let from = y as usize * self.width as usize;
        &mut self.pixels[from..from + self.width as usize]
    }

    /// Fills an outline.
    pub fn fill(
        &mut self,
        outline: &Outline,
        matrix: &Matrix,
        rule: Rule,
        paint: &Paint,
        clip: &Clip,
    ) {
        let clip_area = clip.area.shared(&self.area());
        if clip_area.is_empty() {
            return;
        }
        if let Some(record) = &mut self.record {
            let is_seen = bounds(outline, matrix).is_some_and(|(low, high)| {
                let around = Rect::new(low.x, low.y, high.x - low.x, high.y - low.y);
                !clip_area.shared(&Area::around(&around)).is_empty()
            });
            if is_seen {
                record.ops.push(Op::Fill {
                    outline: outline.clone(),
                    matrix: *matrix,
                    rule,
                    paint: paint.clone(),
                    clip: clip.clone(),
                });
            }
            return;
        }
        if let Some(solid) = solid_paint(paint) {
            return self.fill(outline, matrix, rule, &solid, clip);
        }
        let around = match bounds(outline, matrix) {
            Some((low, high)) => Rect::new(low.x, low.y, high.x - low.x, high.y - low.y),
            None => Rect::default(),
        };
        let area = clip_area.shared(&Area::around(&around));
        let mut painter = Painter::new(self, paint, clip);
        if painter.blend.is_unbounded() {
            let mut raster = Raster::new(area);
            raster.add(outline, matrix);
            let mask = if area.is_empty() {
                Mask::new(Area::default())
            } else {
                raster.mask(rule)
            };
            painter.everything(clip_area, &mask, paint.is_smooth);
            return;
        }
        if area.is_empty() {
            return;
        }
        if let Some(whole) = whole(outline, matrix) {
            let area = area.shared(&whole);
            for y in area.top..area.bottom {
                painter.run(y, area.left, area.width(), 255);
            }
            return;
        }
        let mut raster = Raster::new(area);
        raster.add(outline, matrix);
        raster.runs(rule, |y, x, length, cover| {
            if paint.is_smooth {
                painter.run(y, x, length, cover);
            } else if cover >= 128 {
                painter.run(y, x, length, 255);
            }
        });
    }

    /// Fills what a mask covers, moved by whole pixels.
    pub fn fill_mask(&mut self, mask: &Mask, x: i32, y: i32, paint: &Paint, clip: &Clip) {
        let moved = Area::new(
            mask.area.left + x,
            mask.area.top + y,
            mask.area.right + x,
            mask.area.bottom + y,
        );
        let clip_area = clip.area.shared(&self.area());
        let area = clip_area.shared(&moved);
        let mut painter = Painter::new(self, paint, clip);
        if painter.blend.is_unbounded() {
            let moved = Mask {
                area: moved,
                covers: mask.covers.clone(),
            };
            painter.everything(clip_area, &moved, true);
            return;
        }
        if area.is_empty() {
            return;
        }
        for row in area.top..area.bottom {
            let from = (area.left - moved.left) as usize;
            let covers = &mask.row(row - y)[from..from + area.width() as usize];
            painter.covers(row, area.left, covers);
        }
    }

    /// Draws another surface with its top left corner at a pixel.
    pub fn draw(
        &mut self,
        other: &Arc<Surface>,
        x: i32,
        y: i32,
        alpha: f32,
        blend: Blend,
        clip: &Clip,
    ) {
        let matrix = Matrix {
            dx: x as f32,
            dy: y as f32,
            ..Matrix::IDENTITY
        };
        let (width, height) = (other.width as f32, other.height as f32);
        let paint = Paint {
            source: Source::Tile(Tile {
                surface: Arc::clone(other),
                part: [0.0, 0.0, width, height],
                projection: Projection::from(&matrix),
                repeats: (false, false),
                smoothing: Smoothing::Nearest,
            }),
            alpha,
            blend,
            is_smooth: true,
        };
        let mut outline = Outline::default();
        crate::add_rect(&mut outline, &Rect::new(0.0, 0.0, width, height));
        self.fill(&outline, &matrix, Rule::NonZero, &paint, clip);
    }
}

/// Paints runs of pixels.
struct Painter<'p> {
    /// What is painted on.
    surface: &'p mut Surface,
    /// Where the colors come from.
    shader: Shader,
    /// How much of them is used, up to 255.
    alpha: u32,
    /// How they are put onto what is there.
    blend: Blend,
    /// Where that has an effect.
    clip: &'p Clip,
    /// The colors of a run.
    colors: Vec<Pixel>,
}

impl<'p> Painter<'p> {
    /// Gets ready to paint.
    fn new(surface: &'p mut Surface, paint: &Paint, clip: &'p Clip) -> Painter<'p> {
        let alpha = (paint.alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let mut shader = Shader::new(&paint.source);
        if let Shader::Color(color) = &mut shader {
            *color = scale(*color, alpha);
        }
        Painter {
            surface,
            alpha: if matches!(shader, Shader::Color(_)) {
                255
            } else {
                alpha
            },
            blend: paint.blend,
            shader,
            clip,
            colors: Vec::new(),
        }
    }

    /// Returns what of the clip some pixels have.
    fn clip_row(&self, y: i32, x: i32, length: usize) -> Option<&'p [u8]> {
        let mask = self.clip.mask.as_ref()?;
        let from = (x - mask.area.left) as usize;
        Some(&mask.row(y)[from..from + length])
    }

    /// Paints pixels that are all covered by the same. They must be inside the
    /// clip and the surface.
    fn run(&mut self, y: i32, x: i32, length: i32, cover: u8) {
        let length = length as usize;
        let clips = self.clip_row(y, x, length);
        if let (Shader::Color(color), None) = (&self.shader, clips) {
            let row = &mut self.surface.row_mut(y as u32)[x as usize..x as usize + length];
            paint_color(row, *color, cover, self.blend);
            return;
        }
        self.load(y, x, length);
        let row = &mut self.surface.row_mut(y as u32)[x as usize..x as usize + length];
        let share = div255(u32::from(cover) * self.alpha);
        let is_whole = clips.is_none() && share == 255 && self.blend == Blend::Over;
        if is_whole && image::are_opaque(&self.colors) {
            row.copy_from_slice(&self.colors);
            return;
        }
        for (at, (pixel, color)) in row.iter_mut().zip(&self.colors).enumerate() {
            let share = match clips {
                Some(clips) => div255(share * u32::from(clips[at])),
                None => share,
            };
            if share > 0 {
                *pixel = self.blend.mix(scale(*color, share), *pixel);
            }
        }
    }

    /// Paints pixels that are covered differently.
    fn covers(&mut self, y: i32, x: i32, covers: &[u8]) {
        let clips = self.clip_row(y, x, covers.len());
        let color = match self.shader {
            Shader::Color(color) => Some(color),
            _ => {
                self.load(y, x, covers.len());
                None
            }
        };
        let row = &mut self.surface.row_mut(y as u32)[x as usize..x as usize + covers.len()];
        for (at, (pixel, cover)) in row.iter_mut().zip(covers).enumerate() {
            if *cover == 0 {
                continue;
            }
            let mut share = div255(u32::from(*cover) * self.alpha);
            if let Some(clips) = clips {
                share = div255(share * u32::from(clips[at]));
            }
            let color = color.unwrap_or_else(|| self.colors[at]);
            *pixel = self.blend.mix(scale(color, share), *pixel);
        }
    }

    /// Fetches the colors of a run.
    fn load(&mut self, y: i32, x: i32, length: usize) {
        self.colors.resize(length, [0; 4]);
        self.shader.fill(x, y, &mut self.colors);
    }

    /// Paints all pixels of an area, also where nothing is covered.
    fn everything(&mut self, area: Area, mask: &Mask, is_smooth: bool) {
        for y in area.top..area.bottom {
            let length = area.width() as usize;
            let clips = self.clip_row(y, area.left, length);
            self.load(y, area.left, length);
            let covers = (y >= mask.area.top && y < mask.area.bottom).then(|| mask.row(y));
            let from = area.left as usize;
            let row = &mut self.surface.row_mut(y as u32)[from..from + length];
            for (at, (pixel, color)) in row.iter_mut().zip(&self.colors).enumerate() {
                let place = area.left + at as i32 - mask.area.left;
                let cover = covers.and_then(|row| row.get(usize::try_from(place).ok()?));
                let mut cover = cover.copied().unwrap_or(0);
                if !is_smooth {
                    cover = if cover >= 128 { 255 } else { 0 };
                }
                let share = div255(u32::from(cover) * self.alpha);
                let own = self.blend.mix(scale(*color, share), *pixel);
                *pixel = match clips {
                    Some(clips) => between(own, *pixel, u32::from(clips[at])),
                    None => own,
                };
            }
        }
    }
}
