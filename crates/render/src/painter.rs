//! Goes through the steps of painting, with surfaces for what is painted as a
//! whole.

use crate::cut::Cut;
use crate::plane::Plane;
use crate::{Shot, Stage};
use css::color::Surroundings;
use css::style::Style;
use css::value::Value;
use css::{Property, Word};
use dom::NodeRef;
use layout::effects;
use layout::ellipsis::Elision;
use layout::fragment::Shape;
use layout::shape::{self, border_box};
use layout::tree::{BoxId, Shown, flag};
use layout::view::Clipping;
use layout::{Corners, Place, Spot, Step, View};
use paint::{Area, Blend, Clip, Filter, Matrix, Outline, Paint, Rect, Rule, Smoothing, Source};
use paint::{Surface, Tile};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// The most pixels a side of a surface has.
const MOST: i32 = 16_384;
/// How many pixels something seen in perspective may have.
const ROOM: f64 = 1e7;
/// What part of a pixel is there only because numbers are not exact.
const DUST: f32 = 1.0 / 256.0;
/// How much finer than the page something is painted at most that is seen from
/// close by.
const FINEST: f64 = 16.0;
/// How much larger something has to be seen to be painted finer.
const CLOSE: f64 = 1.5;

/// The farthest pixels are mirrored for a filter that reads a backdrop.
const MOST_MIRRORED: f32 = 600.0;

/// A surface that is painted on.
pub(crate) struct Layer {
    /// The pixels.
    pub surface: Surface,
    /// The map from the window to them.
    pub map: Plane,
    /// Where painting has an effect, the last one now.
    pub clips: Vec<Clip>,
}

/// How something painted as a whole is put onto what is below.
struct Group {
    /// Its spot.
    spot: u32,
    /// How opaque it is.
    opacity: f32,
    /// How colors are mixed.
    blend: Blend,
    /// How many pixels one of the page has, if something changes them.
    change: Option<f32>,
    /// The map from its pixels to those of the layer below.
    onto: Plane,
    /// What it is cut to, in the box.
    clip: Option<Cut>,
    /// Whether it has masks.
    has_mask: bool,
}

/// What a step that starts something left to be ended.
enum Open {
    /// Nothing.
    Plain,
    /// A clip.
    Clip,
    /// A layer.
    Group(Box<Group>),
}

/// Paints a page.
pub(crate) struct Painter<'a> {
    /// The page.
    pub view: &'a View,
    /// What is asked about it.
    pub stage: &'a dyn Stage,
    /// How many pixels a pixel of the page has.
    pub scale: f64,
    /// Where all spots are.
    pub places: Vec<Place>,
    /// The surfaces, the last one on top.
    pub layers: Vec<Layer>,
    /// What was started.
    opens: Vec<Open>,
    /// What has something in it whose colors are mixed with it.
    isolated: HashSet<u32>,
    /// The fonts.
    pub book: Rc<layout::Book>,
    /// Whether the page is dark.
    pub is_dark: bool,
    /// Whether backgrounds are left out, as on paper.
    pub omits_backgrounds: bool,
    /// What is left out of lines that are too long.
    pub elision: Elision,
    /// What pictures are being painted of, the innermost one last.
    pub pictured: Vec<Shown>,
    /// The colour behind the page.
    pub base: [u8; 4],
    /// How far pictures of view transitions reach out of their boxes.
    pub(crate) reaches: RefCell<HashMap<BoxId, f32>>,
    /// Whether lines may go with the text in a box, as far as that is known.
    pub(crate) lined: RefCell<Vec<Option<bool>>>,
    /// The style without any declaration.
    pub(crate) usual: Rc<Style>,
}

impl<'a> Painter<'a> {
    /// Gets ready to paint a part of a page. `is_noting` is whether what is
    /// drawn is noted as shapes instead of colored into pixels.
    pub fn new(view: &'a View, stage: &'a dyn Stage, shot: &Shot, is_noting: bool) -> Painter<'a> {
        let [x, y, width, height] = shot.area;
        let side = |own: f64| ((own * shot.scale).round() as i32).clamp(1, MOST * 2) as u32;
        let mut surface = if is_noting {
            Surface::recording(side(width), side(height))
        } else {
            Surface::new(side(width), side(height))
        };
        if shot.base[3] > 0 {
            surface.pixels.fill(paint::premultiply(shot.base));
        }
        let clip = surface.clip();
        Painter {
            view,
            stage,
            scale: shot.scale,
            places: view.places(stage),
            layers: vec![Layer {
                surface,
                map: Plane::scaling(shot.scale).after(&Plane::translation(-x, -y)),
                clips: vec![clip],
            }],
            opens: Vec::new(),
            isolated: HashSet::new(),
            book: stage.book(),
            is_dark: stage.device().is_dark,
            omits_backgrounds: false,
            elision: view.elided(stage, |node| stage.is_edited(node)),
            pictured: Vec::new(),
            base: shot.base,
            reaches: RefCell::default(),
            lined: RefCell::new(vec![None; view.tree.boxes.len()]),
            usual: Style::initial(),
        }
    }

    /// Paints everything and returns it.
    pub fn run(mut self) -> Surface {
        let steps = self.view.steps();
        self.find_isolated(steps);
        self.walk(steps);
        self.end()
    }

    /// Goes through steps of painting.
    pub(crate) fn walk(&mut self, steps: &[Step]) {
        let mut at = 0;
        while at < steps.len() {
            match steps[at] {
                Step::Enter(spot) => {
                    if self.elision.hides(spot) || !self.enter(spot, &steps[at..]) {
                        at += steps[at..]
                            .iter()
                            .position(|step| *step == Step::Leave(spot))
                            .unwrap_or(0);
                    }
                }
                Step::Leave(_) => self.leave(),
                Step::Clip(spot) => self.clip_to(spot),
                Step::Cut(spot) => self.clip_floats(spot),
                Step::Unclip => {
                    self.layer().clips.pop();
                }
                Step::Decor(spot) if self.is_seen(spot) => self.decor(spot),
                Step::Content(spot) if self.is_seen(spot) => self.content(spot),
                Step::Outline(spot) if self.has_frame(spot) && self.is_seen(spot) => {
                    self.frame(spot);
                }
                Step::Frozen(spot) => self.frozen(spot),
                _ => {}
            }
            at += 1;
        }
    }

    /// Returns what was painted.
    pub fn end(mut self) -> Surface {
        self.layers.swap_remove(0).surface
    }

    /// Reports whether what is drawn is noted as shapes.
    pub fn is_noting(&self) -> bool {
        self.layers[0].surface.record.is_some()
    }

    /// Returns the pixels of a document made of shapes that is shown with some
    /// size.
    pub fn vector(
        &self,
        document: NodeRef,
        size: (f64, f64),
        style: &Style,
    ) -> Option<Arc<Surface>> {
        let side = |own: f64| (own * self.scale).round().clamp(1.0, 4096.0) as u32;
        (size.0 > 0.0 && size.1 > 0.0).then(|| {
            let pixels = (side(size.0), side(size.1));
            let is_dark = style.shows_dark(&self.stage.device());
            self.stage.drawn(document, size, pixels, is_dark)
        })
    }

    /// Finds what has to be painted as a whole because of something in it: what
    /// is mixed with colors, and what a changed backdrop must not see past.
    pub(crate) fn find_isolated(&mut self, steps: &[Step]) {
        let mut open: Vec<u32> = Vec::new();
        for step in steps {
            match step {
                Step::Enter(spot) => {
                    let style = self.view.style(*spot);
                    if !style.get(Property::MIX_BLEND_MODE).is(Word::NORMAL)
                        && let Some(around) = open.last()
                        && *around != 0
                    {
                        self.isolated.insert(*around);
                    }
                    if !style.get(Property::BACKDROP_FILTER).is(Word::NONE)
                        && let Some(root) = open
                            .iter()
                            .rev()
                            .find(|around| self.stops_backdrop(**around))
                        && *root != 0
                    {
                        self.isolated.insert(*root);
                    }
                    open.push(*spot);
                }
                Step::Leave(_) => {
                    open.pop();
                }
                _ => {}
            }
        }
    }

    /// Tells whether a spot is as far as a changed backdrop of something in it
    /// looks back. The name the root element has for view transitions does not
    /// make it such a one.
    fn stops_backdrop(&self, spot: u32) -> bool {
        let style = self.view.style(spot);
        let is_named = !style.get(Property::VIEW_TRANSITION_NAME).is(Word::NONE);
        let is_root = self.view.tree[self.spot(spot).fragment.id].is(flag::ROOT);
        is_named && !is_root || is_backdrop_root(style)
    }

    /// Returns the layer on top.
    pub fn layer(&mut self) -> &mut Layer {
        self.layers.last_mut().expect("there is always one")
    }

    /// Returns a spot.
    pub fn spot(&self, number: u32) -> &'a Spot {
        self.view.spot(number)
    }

    /// Returns the style of a spot.
    pub fn style(&self, number: u32) -> &'a Rc<Style> {
        self.view.style(number)
    }

    /// Returns what colors of a style are worked out with.
    pub fn around(&self, style: &Style) -> Surroundings<'static> {
        Surroundings {
            basis: None,
            current: style.color(),
            is_dark: self.is_dark,
        }
    }

    /// Reports whether a spot can be seen.
    fn is_seen(&self, number: u32) -> bool {
        if self.elision.hides(number)
            || self.style(number).word(Property::VISIBILITY) != Word::VISIBLE
        {
            return false;
        }
        self.layers
            .last()
            .and_then(|layer| layer.clips.last())
            .is_some_and(|clip| !clip.area.is_empty())
    }

    /// Returns the map from a spot to the pixels of the layer on top.
    pub fn plane(&self, number: u32) -> Plane {
        let layer = self.layers.last().expect("there is always one");
        let place = &self.places[number as usize];
        match &place.map {
            Some(_) => layer.map.after(&Plane::of_place(place)),
            None => layer.map.moved(place.x, place.y),
        }
    }

    /// Returns that map if it is flat.
    pub fn matrix(&self, number: u32) -> Option<Matrix> {
        self.plane(number).flat()
    }

    /// Fills an outline.
    pub fn fill(&mut self, outline: &Outline, matrix: &Matrix, rule: Rule, paint: &Paint) {
        let layer = self.layers.last_mut().expect("there is always one");
        let clip = layer.clips.last().expect("there is always one");
        layer.surface.fill(outline, matrix, rule, paint, clip);
    }

    /// Fills a rectangle.
    pub fn fill_rect(&mut self, rect: &Rect, matrix: &Matrix, paint: &Paint) {
        if rect.is_empty() {
            return;
        }
        let mut outline = Outline::default();
        paint::add_rect(&mut outline, rect);
        self.fill(&outline, matrix, Rule::NonZero, paint);
    }

    /// Paints with what is outside of an outline left alone.
    pub fn within(
        &mut self,
        outline: &Outline,
        matrix: &Matrix,
        rule: Rule,
        paint: impl FnOnce(&mut Self),
    ) {
        let layer = self.layer();
        let clip = layer.clips.last().expect("there is always one");
        let own = clip.within(outline, matrix, rule, true);
        if own.area.is_empty() {
            return;
        }
        layer.clips.push(own);
        paint(self);
        self.layer().clips.pop();
    }
    /// Paints with a clip in place of the one there is.
    pub(crate) fn within_clip(&mut self, clip: Clip, paint: impl FnOnce(&mut Self)) {
        if clip.area.is_empty() {
            return;
        }
        self.layer().clips.push(clip);
        paint(self);
        self.layer().clips.pop();
    }

    /// Paints with what is outside of a cut left alone.
    pub(crate) fn within_cut(&mut self, cut: &Cut, matrix: &Matrix, paint: impl FnOnce(&mut Self)) {
        let layer = self.layer();
        let before = layer.clips.last().expect("there is always one");
        let own = cut.apply(before, matrix);
        if own.area.is_empty() {
            return;
        }
        layer.clips.push(own);
        paint(self);
        self.layer().clips.pop();
    }

    /// Paints onto a surface of its own, which covers a rectangle of pixels,
    /// and returns it with its first pixel.
    pub fn apart(
        &mut self,
        area: Area,
        paint: impl FnOnce(&mut Self),
    ) -> Option<(Surface, (i32, i32))> {
        let area = Area::new(
            area.left,
            area.top,
            area.right.min(area.left.saturating_add(MOST)),
            area.bottom.min(area.top.saturating_add(MOST)),
        );
        if area.is_empty() {
            return None;
        }
        let map = self.layer().map;
        self.push_layer(area, map);
        paint(self);
        let layer = self.layers.pop().expect("it was added");
        Some((layer.surface, (area.left, area.top)))
    }

    /// Adds a layer for some pixels of the one a map leads to.
    pub(crate) fn push_layer(&mut self, area: Area, map: Plane) {
        let (width, height) = (area.width() as u32, area.height() as u32);
        let surface = self.layer().surface.sibling(width, height);
        let moved = Plane::translation(-f64::from(area.left), -f64::from(area.top));
        self.layers.push(Layer {
            clips: vec![surface.clip()],
            surface,
            map: moved.after(&map),
        });
    }

    /// Puts a surface onto the layer on top.
    pub fn draw(&mut self, surface: Surface, at: (i32, i32), alpha: f32, blend: Blend) {
        let layer = self.layers.last_mut().expect("there is always one");
        let clip = layer.clips.last().expect("there is always one");
        layer
            .surface
            .draw(&Arc::new(surface), at.0, at.1, alpha, blend, clip);
    }

    /// Returns the area painting has an effect on.
    pub fn clip_area(&self) -> Area {
        let layer = self.layers.last().expect("there is always one");
        let clip = layer.clips.last().expect("there is always one");
        clip.area.shared(&layer.surface.area())
    }

    /// Reports whether anything in a rectangle can be seen.
    pub fn reaches(&self, rect: &Rect, matrix: &Matrix) -> bool {
        let area = Area::around(&rect.mapped(matrix));
        !area.shared(&self.clip_area()).is_empty()
    }

    /// Moves the sides of a rectangle to whole pixels, if they are straight.
    pub fn snap(&self, rect: &Rect, matrix: &Matrix) -> Rect {
        if matrix.xy != 0.0 || matrix.yx != 0.0 || matrix.xx <= 0.0 || matrix.yy <= 0.0 {
            return *rect;
        }
        let near = |at: f32, scale: f32, shift: f32| {
            let own = f64::from(at) * f64::from(scale) + f64::from(shift);
            ((own + 1e-4).round() - f64::from(shift)) / f64::from(scale)
        };
        let (left, right) = (
            near(rect.x, matrix.xx, matrix.dx),
            near(rect.right(), matrix.xx, matrix.dx),
        );
        let (top, bottom) = (
            near(rect.y, matrix.yy, matrix.dy),
            near(rect.bottom(), matrix.yy, matrix.dy),
        );
        Rect::new(
            left as f32,
            top as f32,
            (right - left) as f32,
            (bottom - top) as f32,
        )
    }

    /// Returns the spots that are painted with one: those in it, and those
    /// that are placed elsewhere. The steps begin with the one that starts it.
    fn painted_with(&self, spot: u32, steps: &[Step]) -> Vec<Range<u32>> {
        let mut all = vec![spot..self.spot(spot).end];
        for step in steps {
            match step {
                Step::Leave(own) if *own == spot => break,
                Step::Decor(own) if !all.iter().any(|known| known.contains(own)) => {
                    all.push(*own..self.spot(*own).end);
                }
                _ => {}
            }
        }
        all
    }

    /// Reports whether nothing of an element is seen because it is transparent.
    fn is_unseen(&self, spot: u32) -> bool {
        let style = self.style(spot);
        let own = &self.view.tree[self.spot(spot).fragment.id];
        style.number(Property::OPACITY) <= 0.0
            && !own.is(flag::ANONYMOUS)
            && own.node.is_some()
            && style.get(Property::BACKDROP_FILTER).is(Word::NONE)
            && !matches!(
                self.spot(spot).fragment.shape,
                Shape::Text(_) | Shape::Line(_)
            )
            && !self.is_captured(spot)
    }

    /// Returns the pixels some spots may change.
    pub(crate) fn ink(&self, spots: Vec<Range<u32>>, map: &Plane) -> Rect {
        let mut all: Option<Rect> = None;
        let mut unseen = 0..0;
        for number in spots.into_iter().flatten() {
            if unseen.contains(&number) {
                continue;
            }
            if self.is_unseen(number) {
                unseen = number..self.spot(number).end;
                continue;
            }
            let fragment = &self.spot(number).fragment;
            let style = self.style(number);
            let size = fragment.size;
            let mut far = [0.0f32; 4];
            let mut reach = |by: f32| far = far.map(|own| own.max(by));
            match &fragment.shape {
                Shape::Text(_) => {
                    reach(style.font_size() as f32);
                    reach(self.text_reach(number));
                    for shadow in crate::decor::shadows(style.get(Property::TEXT_SHADOW)) {
                        let own = shadow.blur * 1.5 + style.font_size() as f32;
                        reach(own + shadow.x.abs().max(shadow.y.abs()));
                    }
                }
                Shape::Line(_) => continue,
                _ => {
                    if let Some(own) = self.picture_reach(number) {
                        reach(own);
                    }
                    for shadow in crate::decor::shadows(style.get(Property::BOX_SHADOW)) {
                        let own = shadow.blur * 1.5 + shadow.spread.max(0.0);
                        reach(own + shadow.x.abs().max(shadow.y.abs()));
                    }
                    if style.word(Property::OUTLINE_STYLE) != Word::NONE {
                        let own = style.px(Property::OUTLINE_WIDTH) + 2.0;
                        reach((own + style.px(Property::OUTLINE_OFFSET).max(0.0)) as f32);
                    }
                    if !style.get(Property::BORDER_IMAGE_SOURCE).is(Word::NONE) {
                        reach(crate::border::outset(style).into_iter().fold(0.0, f32::max));
                    }
                }
            }
            let [top, right, bottom, left] = far;
            let rect = Rect::new(
                -left,
                -top,
                size.width.to_f32() + left + right,
                size.height.to_f32() + top + bottom,
            );
            let mut own = rect;
            if !style.get(Property::BORDER_SHAPE).is(Word::NONE)
                && let Some(bounds) = self.shaped_bounds(number)
            {
                own = own.joined(&bounds);
            }
            if matches!(fragment.shape, Shape::Block) && fragment.children.is_empty() {
                own = own.joined(&fragment.spill.to_rect());
            }
            let place = Plane::of_place(&self.places[number as usize]);
            let own = map.after(&place).bounds(&own);
            all = Some(all.map_or(own, |known| known.joined(&own)));
        }
        all.unwrap_or_default()
    }

    /// Starts something painted as a whole and reports whether any of it can be
    /// seen. The steps begin with the one that starts it.
    fn enter(&mut self, spot: u32, steps: &[Step]) -> bool {
        if spot == 0 {
            self.opens.push(Open::Plain);
            return true;
        }
        let style = self.style(spot);
        let own = &self.view.tree[self.spot(spot).fragment.id];
        let plane = self.plane(spot);
        let is_transformed = self.places[spot as usize].map.is_some();
        if is_transformed {
            let is_hidden =
                plane.size() < 0.0 && style.word(Property::BACKFACE_VISIBILITY) == Word::HIDDEN;
            if is_hidden || plane.size().abs() < 1e-12 {
                return false;
            }
        }
        let is_element = !own.is(flag::ANONYMOUS) && own.node.is_some();
        let flat = plane.flat();
        let is_pictured = self.pictured.last() == Some(&Shown::Box(self.spot(spot).fragment.id));
        let is_covered = !is_pictured && !own.is(flag::ROOT) && self.is_captured(spot);
        let is = |property: Property, usual: Word| {
            let is_apart = is_pictured
                && matches!(
                    property,
                    Property::MIX_BLEND_MODE | Property::BACKDROP_FILTER
                );
            !is_element || is_apart || is_covered || style.get(property).is(usual)
        };
        let opacity = if is_element && !is_covered {
            style.number(Property::OPACITY) as f32
        } else {
            1.0
        };
        if opacity <= 0.0 && is(Property::BACKDROP_FILTER, Word::NONE) {
            return false;
        }
        let blend = if is(Property::MIX_BLEND_MODE, Word::NORMAL) {
            Blend::Over
        } else {
            let word = style.word(Property::MIX_BLEND_MODE);
            Blend::named(word.name()).unwrap_or(Blend::Over)
        };
        let grows = plane.size().abs().sqrt() as f32;
        let has_filter = !is(Property::FILTER, Word::NONE);
        let mut far = [0.0; 4];
        if has_filter {
            let value = style.get(Property::FILTER);
            let own = effects::filters(value, &self.around(style));
            let own: Vec<Filter> = own.into_iter().map(|own| scaled(own, grows)).collect();
            far = paint::grown_by_filter(&own);
            if value
                .items()
                .iter()
                .any(|item| matches!(item, Value::Url(_)))
            {
                far = far.map(|own| own + 64.0 * grows);
            }
        }
        let clip = if is(Property::CLIP_PATH, Word::NONE) {
            let is_cut = own.is(flag::OUT) && !is(Property::CLIP, Word::AUTO);
            is_cut.then(|| {
                let (outline, rule) = self.clip_rect(spot, style.get(Property::CLIP));
                Cut::of(outline, rule)
            })
        } else {
            self.clip_outline(spot, style.get(Property::CLIP_PATH))
        };
        if !is(Property::BACKDROP_FILTER, Word::NONE)
            && let Some(matrix) = &flat
        {
            self.change_backdrop(spot, matrix, grows, opacity);
        }
        let has_mask = !is(Property::MASK_IMAGE, Word::NONE);
        let needs_layer = flat.is_none()
            || opacity < 1.0
            || blend != Blend::Over
            || has_filter
            || has_mask
            || self.isolated.contains(&spot);
        if !needs_layer {
            let Some(cut) = clip else {
                self.opens.push(Open::Plain);
                return true;
            };
            let matrix = flat.unwrap_or(Matrix::IDENTITY);
            let layer = self.layer();
            let before = layer.clips.last().expect("there is always one");
            let own = cut.apply(before, &matrix);
            if own.area.is_empty() {
                return false;
            }
            layer.clips.push(own);
            self.opens.push(Open::Clip);
            return true;
        }
        let below = self.layer().map;
        let mut map = if flat.is_some() {
            below
        } else {
            let place = Plane::of_place(&self.places[spot as usize]);
            let Some(back) = place.inverse() else {
                return false;
            };
            Plane::scaling(self.scale).after(&back)
        };
        let grow = |area: Area, by: [f32; 4]| {
            Area::new(
                area.left.saturating_sub(by[0] as i32),
                area.top.saturating_sub(by[1] as i32),
                area.right.saturating_add(by[2] as i32),
                area.bottom.saturating_add(by[3] as i32),
            )
        };
        let mut ink = self.ink(self.painted_with(spot, steps), &map);
        if has_filter && let Some(node) = own.node {
            let fragment = &self.spot(spot).fragment;
            let value = style.get(Property::FILTER);
            let border = border_box(fragment).to_rect();
            if let Some(region) = self.filter_regions(node, value, &border) {
                let place = Plane::of_place(&self.places[spot as usize]);
                ink = ink.joined(&map.after(&place).bounds(&region));
            }
        }
        let ink = match flat.is_some() {
            true => Area::around(&ink),
            false => Area::around(&ink.grown(-DUST)),
        };
        let mut area = grow(ink, far);
        let back = [far[2], far[3], far[0], far[1]];
        let mut change = 1.0;
        if flat.is_some() {
            area = area.shared(&grow(self.clip_area(), back));
        } else {
            let (Some(up), Some(down)) = (below.inverse(), map.inverse()) else {
                return false;
            };
            let clip = self.clip_area();
            let seen = map.after(&up).seen(&rect_of(&clip, 1.0));
            area = area.shared(&grow(Area::around(&seen), back));
            let nearest = below.after(&down).growth(&rect_of(&area, 1.0));
            change = fineness(&area, &clip, nearest);
            if change != 1.0 {
                map = Plane::scaling(change).after(&map);
                area = Area::around(&rect_of(&area, change as f32));
            }
        }
        if area.is_empty() {
            return false;
        }
        area.right = area.right.min(area.left.saturating_add(MOST));
        area.bottom = area.bottom.min(area.top.saturating_add(MOST));
        self.push_layer(area, map);
        let own = self.layer().map;
        let Some(back) = own.inverse() else {
            self.layers.pop();
            return false;
        };
        self.opens.push(Open::Group(Box::new(Group {
            spot,
            opacity,
            blend,
            change: has_filter.then_some(grows * change as f32),
            onto: below.after(&back),
            clip,
            has_mask,
        })));
        true
    }

    /// Ends something painted as a whole.
    fn leave(&mut self) {
        let group = match self.opens.pop() {
            Some(Open::Group(group)) => group,
            Some(Open::Clip) => {
                self.layer().clips.pop();
                return;
            }
            _ => return,
        };
        if let Some(grows) = group.change {
            let style = self.style(group.spot);
            let fragment = &self.spot(group.spot).fragment;
            let own = border_box(fragment).to_rect();
            let matrix = self.matrix(group.spot).unwrap_or(Matrix::IDENTITY);
            let node = self.view.tree[fragment.id].node;
            let mut surface = std::mem::take(&mut self.layer().surface);
            if let Some(node) = node {
                let value = style.get(Property::FILTER);
                self.change(&mut surface, node, style, value, grows, Some(&own), &matrix);
            }
            self.layer().surface = surface;
        }
        if group.has_mask {
            self.mask(group.spot);
        }
        let layer = self.layers.pop().expect("it was added");
        let mut clipped = false;

        if let Some(cut) = &group.clip
            && let Some(matrix) = self.matrix(group.spot)
        {
            let own = self.layer();
            let before = own.clips.last().expect("there is always one");
            let clip = cut.apply(before, &matrix);
            own.clips.push(clip);
            clipped = true;
        }
        self.put(layer.surface, &group);
        if clipped {
            self.layer().clips.pop();
        }
    }

    /// Puts the surface of a group onto the layer below.
    fn put(&mut self, surface: Surface, group: &Group) {
        if let Some(matrix) = group.onto.flat()
            && [matrix.xx, matrix.yy] == [1.0, 1.0]
            && [matrix.xy, matrix.yx] == [0.0, 0.0]
        {
            let at = (matrix.dx.round() as i32, matrix.dy.round() as i32);
            self.draw(surface, at, group.opacity, group.blend);
            return;
        }
        let (width, height) = (surface.width as f32, surface.height as f32);
        let outline = group.onto.outline(&Rect::new(0.0, 0.0, width, height));
        let paint = Paint {
            source: Source::Tile(Tile {
                surface: Arc::new(surface),
                part: [0.0, 0.0, width, height],
                projection: group.onto.projection(),
                repeats: (false, false),
                smoothing: Smoothing::Smooth,
            }),
            alpha: group.opacity,
            blend: group.blend,
            is_smooth: true,
        };
        self.fill(&outline, &Matrix::IDENTITY, Rule::NonZero, &paint);
    }

    /// Changes what is below a box.
    fn change_backdrop(&mut self, spot: u32, matrix: &Matrix, grows: f32, opacity: f32) {
        let style = self.style(spot);
        let fragment = &self.spot(spot).fragment;
        let node = self.view.tree[fragment.id].node;
        if self.view.tree[fragment.id].is(flag::ROOT) {
            return;
        }
        let value = style.get(Property::BACKDROP_FILTER);
        let own_box = border_box(fragment).to_rect();
        let is_referring = value
            .items()
            .iter()
            .any(|item| matches!(item, Value::Url(_)));
        let filters = effects::filters(value, &self.around(style));
        let filters: Vec<Filter> = filters.into_iter().map(|own| scaled(own, grows)).collect();
        let mut rect = self.snap(&own_box, matrix);
        if let Some(bounds) = self.shaped_bounds(spot) {
            rect = rect.joined(&bounds);
        }
        let corners = Corners::of(self.style(spot), &rect);
        let area = Area::around(&rect.mapped(matrix)).shared(&self.clip_area());
        let is_idle = filters.is_empty() && !is_referring;
        if area.is_empty() || is_idle || self.layer().surface.record.is_some() {
            return;
        }
        let below = match node.filter(|_| is_referring) {
            Some(node) => {
                let mut below = mirrored_blur(&mut self.layer().surface, area, &[]);
                let moved = Matrix {
                    dx: matrix.dx - area.left as f32,
                    dy: matrix.dy - area.top as f32,
                    ..*matrix
                };
                self.change(
                    &mut below,
                    node,
                    style,
                    value,
                    grows,
                    Some(&own_box),
                    &moved,
                );
                below
            }
            None => mirrored_blur(&mut self.layer().surface, area, &filters),
        };
        let mut outline = Outline::default();
        corners.add(&mut outline, &rect);
        let clip = match self.shaped_backdrop(spot, matrix) {
            Some(clip) => clip,
            None => {
                let before = self.layer().clips.last().expect("there is always one");
                before.within(&outline, matrix, Rule::NonZero, true)
            }
        };
        self.within_clip(clip, |painter| {
            painter.draw(below, (area.left, area.top), opacity, Blend::Over);
        });
    }

    /// Lets only what is inside of a box be seen.
    fn clip_to(&mut self, spot: u32) {
        let matrix = (spot != 0).then(|| self.matrix(spot)).flatten();
        let own = matrix.map(|matrix| self.content_clip(spot, &matrix));
        let layer = self.layer();
        let before = layer.clips.last().expect("there is always one");
        let own = own.unwrap_or_else(|| before.clone());
        layer.clips.push(own);
    }

    /// Starts the clip of a float in a box that ends after some of its content.
    fn clip_floats(&mut self, spot: u32) {
        let matrix = self.matrix(spot);
        let rect = self.view.shown_content(spot).to_rect();
        let rect = matrix.map(|matrix| (self.snap(&rect, &matrix), matrix));
        let layer = self.layer();
        let before = layer.clips.last().expect("there is always one");
        let own = match rect {
            Some((rect, matrix)) => {
                let mut outline = Outline::default();
                paint::add_rect(&mut outline, &rect);
                before.within(&outline, &matrix, Rule::NonZero, true)
            }
            None => before.clone(),
        };
        layer.clips.push(own);
    }

    /// Returns what is seen of the content of a box that cuts it off.
    pub(crate) fn content_clip(&self, spot: u32, matrix: &Matrix) -> Clip {
        let layer = self.layers.last().expect("there is always one");
        let before = layer.clips.last().expect("there is always one");
        match self.shaped_content(spot, before, matrix) {
            Some(clip) => clip,
            None => {
                let inner = self.clip_shape(spot, matrix);
                match self.bent_border(spot, matrix) {
                    Some(outer) => before.within(&outer, matrix, Rule::EvenOdd, true).within(
                        &inner,
                        matrix,
                        Rule::EvenOdd,
                        true,
                    ),
                    None => before.within(&inner, matrix, Rule::NonZero, true),
                }
            }
        }
    }

    /// Returns the outer edge of a box whose corners have shapes other than
    /// round ones. A shaped inner edge may cross itself and the outer one, and
    /// content is seen only where it is inside of both, as the border leaves it.
    pub(crate) fn bent_border(&self, spot: u32, matrix: &Matrix) -> Option<Outline> {
        let border = border_box(&self.spot(spot).fragment).to_rect();
        let border = self.snap(&border, matrix);
        let corners = Corners::of(self.style(spot), &border);
        let clipping = Clipping::of(&self.view.tree[self.spot(spot).fragment.id]);
        let is_within = clipping.by <= 0.0 && clipping.is_free == [false; 2];
        (is_within && corners.is_bent()).then(|| {
            let mut outline = Outline::default();
            corners.add(&mut outline, &border);
            outline
        })
    }

    /// Returns what of a box that cuts off its content is seen.
    pub(crate) fn clip_shape(&self, spot: u32, matrix: &Matrix) -> Outline {
        let fragment = &self.spot(spot).fragment;
        let style = self.style(spot);
        let border = self.snap(&border_box(fragment).to_rect(), matrix);
        let sides = shape::sides(&fragment.border);
        let mut rect = self.snap(&fragment.padding_box().to_rect(), matrix);
        let mut corners = Corners::of(style, &border).inside(sides);
        let clipping = Clipping::of(&self.view.tree[fragment.id]);
        let mut inset = sides;
        if clipping.edge == Word::CONTENT_BOX {
            rect = self.snap(&fragment.content_box().to_rect(), matrix);
            let padding = shape::sides(&fragment.padding);
            inset = std::array::from_fn(|side| sides[side] + padding[side]);
        } else if clipping.edge == Word::BORDER_BOX {
            rect = border;
            inset = [0.0; 4];
        }
        let by = clipping.by as f32;
        if by != 0.0 || inset != sides {
            rect = rect.grown(by);
            corners = Corners::of(style, &border).inside(inset.map(|own| own - by));
        }
        let far = 1e6;
        if clipping.is_free[0] {
            rect = Rect::new(rect.x - far, rect.y, rect.width + far * 2.0, rect.height);
            corners = Default::default();
        }
        if clipping.is_free[1] {
            rect = Rect::new(rect.x, rect.y - far, rect.width, rect.height + far * 2.0);
            corners = Default::default();
        }
        let mut outline = Outline::default();
        corners.add(&mut outline, &rect);
        outline
    }
}

/// Returns the rectangle of an area that is made larger or smaller.
fn rect_of(area: &Area, by: f32) -> Rect {
    Rect::new(
        area.left as f32 * by,
        area.top as f32 * by,
        area.width() as f32 * by,
        area.height() as f32 * by,
    )
}

/// Returns how much finer than the page an area in perspective is painted, or
/// coarser if it has too many pixels, given what can be seen and how much larger
/// its nearest part looks there.
fn fineness(area: &Area, clip: &Area, nearest: f64) -> f64 {
    let count = |area: &Area| f64::from(area.width()) * f64::from(area.height());
    let pixels = count(area).max(1.0);
    let most = (ROOM / pixels).sqrt();
    if nearest < CLOSE || most < 1.0 {
        return most.min(1.0);
    }
    let enough = (4.0 * count(clip) / pixels).sqrt().max(1.0);
    nearest.min(FINEST).min(enough).min(most)
}

/// Returns the pixels of a rectangle of a surface with filters applied to them.
/// Where the filters reach past the rectangle they find its pixels mirrored at
/// its sides, so that blurred edges do not fade.
fn mirrored_blur(surface: &mut Surface, area: Area, filters: &[Filter]) -> Surface {
    let (width, height) = (area.width(), area.height());
    let margin = paint::grown_by_filter(filters)
        .into_iter()
        .fold(0.0, f32::max)
        .min(MOST_MIRRORED)
        .ceil() as i32;
    let mirror = |at: i32, size: i32| {
        let at = at.rem_euclid(size * 2);
        if at < size { at } else { size * 2 - 1 - at }
    };
    let mut padded = Surface::new((width + margin * 2) as u32, (height + margin * 2) as u32);
    for y in 0..height + margin * 2 {
        let from = area.top + mirror(y - margin, height);
        let from = &surface.row(from as u32)[area.left as usize..area.right as usize];
        for (x, pixel) in (0..).zip(padded.row_mut(y as u32)) {
            *pixel = from[mirror(x - margin, width) as usize];
        }
    }
    paint::apply_filter(&mut padded, filters);
    if margin == 0 {
        return padded;
    }
    let mut out = Surface::new(width as u32, height as u32);
    for y in 0..height {
        let from = &padded.row((y + margin) as u32)[margin as usize..(margin + width) as usize];
        out.row_mut(y as u32).copy_from_slice(from);
    }
    out
}

/// Tells whether a box is as far as a changed backdrop of something in it looks
/// back. An animation whose effect stays counts as one that may change what
/// makes such a box.
fn is_backdrop_root(style: &Style) -> bool {
    let is_set = |property: Property, usual: Word| !style.get(property).is(usual);
    let will_be = style.get(Property::WILL_CHANGE).items().iter().any(|item| {
        let name = match item {
            Value::Name(name) => name.as_str(),
            Value::Word(word) => word.name(),
            _ => return false,
        };
        matches!(
            name,
            "opacity" | "filter" | "backdrop-filter" | "mask" | "clip-path" | "mix-blend-mode"
        )
    });
    let is_held = is_set(Property::ANIMATION_NAME, Word::NONE)
        && style
            .get(Property::ANIMATION_FILL_MODE)
            .items()
            .iter()
            .any(|mode| mode.is(Word::FORWARDS) || mode.is(Word::BOTH));
    will_be
        || is_held
        || is_set(Property::CLIP_PATH, Word::NONE)
        || is_set(Property::MASK_IMAGE, Word::NONE)
        || is_set(Property::FILTER, Word::NONE)
        || is_set(Property::BACKDROP_FILTER, Word::NONE)
        || is_set(Property::MIX_BLEND_MODE, Word::NORMAL)
}

/// Returns a filter for a page with more pixels.
pub(crate) fn scaled(filter: Filter, by: f32) -> Filter {
    match filter {
        Filter::Blur(across, down) => Filter::Blur(across * by, down * by),
        Filter::Shadow(x, y, blur, color) => Filter::Shadow(x * by, y * by, blur * by, color),
        other => other,
    }
}
