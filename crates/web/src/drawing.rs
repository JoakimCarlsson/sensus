//! Drawing on canvases with a `CanvasRenderingContext2D`.

use crate::bind::{Class, both, call};
use crate::canvas::Canvas;
use crate::codecs::frame::FrameData;
use crate::idl::Interface;
use crate::object::data;
use crate::pen::{PathData, Pen, finite, flat};
use crate::pixels::{PixelData, put};
use crate::web::Web;
use css::color::{self, Exact, Rgba, Surroundings};
use css::media::Device;
use css::style::{Basis, FontSizes, Style};
use css::{Property, Value as CssValue, Word};
use gc::{Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use layout::{Direction, FontSet, Shaped, Spacing};
use paint::{
    Blend, Cap, Clip, Extend, Filter, Gradient, Join, Matrix, Outline, Paint, Point, Rect, Rule,
    Run, Shape, Smoothing, Source, Stroke, Surface, Tile, premultiply,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// What a context was asked for with.
#[derive(Clone, Copy)]
pub struct Settings {
    /// Whether pixels can be transparent.
    pub has_alpha: bool,
    /// Whether colours are those of Display P3.
    pub is_wide: bool,
    /// Whether parts of colours should have 16 bits.
    pub is_deep: bool,
    /// Whether drawing should be shown at once.
    pub is_hasty: bool,
    /// Whether pixels will be read often.
    pub is_read: bool,
}

/// What lines or shapes are painted with.
#[derive(Clone)]
enum Ink {
    /// A colour, with the way it is written.
    Color([u8; 4], String),
    /// A gradient or pattern.
    Object(Obj),
}

/// How text is set.
#[derive(Clone)]
struct Lettering {
    /// The style the font comes from.
    style: Rc<Style>,
    /// The font as it is written.
    font: String,
    /// `textAlign`
    align: String,
    /// `textBaseline`
    baseline: String,
    /// `direction`
    direction: String,
    /// `letterSpacing` with its pixels.
    letter: (String, f32),
    /// `wordSpacing` with its pixels.
    word: (String, f32),
    /// `fontKerning`
    kerning: String,
    /// `fontStretch`
    stretch: String,
    /// `fontVariantCaps`
    caps: String,
    /// `textRendering`
    rendering: String,
    /// `lang`
    language: String,
}

/// The state that can be saved.
#[derive(Clone)]
struct State {
    /// The map from numbers of programs to pixels.
    matrix: [f64; 6],
    /// Where drawing has an effect.
    clip: Option<Clip>,
    /// What shapes are filled with.
    fill: Ink,
    /// What lines are drawn with.
    stroke: Ink,
    /// How lines are drawn.
    pen: Stroke,
    /// How wide lines are.
    width: f64,
    /// How far corners may reach.
    miter: f64,
    /// The lengths of dashes.
    dashes: Vec<f64>,
    /// Where dashes start.
    dash_start: f64,
    /// How strong everything is.
    alpha: f64,
    /// How colours are put onto others, with its name.
    blend: (Blend, String),
    /// The colour of shadows with the way it is written.
    shadow: ([u8; 4], String),
    /// Where shadows are.
    shadow_place: (f64, f64),
    /// How blurred shadows are.
    shadow_blur: f64,
    /// Whether pictures are smooth.
    is_smooth: bool,
    /// How well they are made smooth.
    quality: String,
    /// `filter` with what it stands for.
    filter: (String, CssValue),
    /// How text is set.
    text: Lettering,
}

impl Default for State {
    fn default() -> State {
        let word = |text: &str| text.to_owned();
        let black = ([0, 0, 0, 255], word("#000000"));
        State {
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            clip: None,
            fill: Ink::Color(black.0, black.1.clone()),
            stroke: Ink::Color(black.0, black.1),
            pen: Stroke::default(),
            width: 1.0,
            miter: 10.0,
            dashes: Vec::new(),
            dash_start: 0.0,
            alpha: 1.0,
            blend: (Blend::Over, word("source-over")),
            shadow: ([0; 4], word("rgba(0, 0, 0, 0)")),
            shadow_place: (0.0, 0.0),
            shadow_blur: 0.0,
            is_smooth: true,
            quality: word("low"),
            filter: (word("none"), Word::NONE.into()),
            text: Lettering {
                style: usual_style(),
                font: word("10px sans-serif"),
                align: word("start"),
                baseline: word("alphabetic"),
                direction: word("inherit"),
                letter: (word("0px"), 0.0),
                word: (word("0px"), 0.0),
                kerning: word("auto"),
                stretch: word("normal"),
                caps: word("normal"),
                rendering: word("auto"),
                language: word("inherit"),
            },
        }
    }
}

/// Returns the style of text before a program chose a font.
fn usual_style() -> Rc<Style> {
    let mut style = Style::child_of(&Style::initial());
    style.set(Property::FONT_SIZE, CssValue::px(10.0));
    style.set(Property::FONT_FAMILY, Word::SANS_SERIF.into());
    Rc::new(style)
}

/// A layer that was begun and not ended yet.
struct Layer {
    /// How many states were saved once it was begun.
    depth: usize,
    /// The pixels under it.
    below: Arc<Surface>,
    /// Whether it was begun with a map that cannot be undone, so that nothing
    /// of it is ever seen.
    is_void: bool,
}

/// The data of a context.
pub struct Context {
    /// The canvas.
    canvas: Rc<Canvas>,
    /// The object of the canvas.
    owner: Obj,
    /// What it was asked for with.
    settings: Settings,
    /// The state.
    state: RefCell<State>,
    /// States that were saved.
    saved: RefCell<Vec<State>>,
    /// The path, in pixels.
    pub pen: RefCell<Pen>,
    /// The open layers, the innermost one last.
    layers: RefCell<Vec<Layer>>,
}

unsafe impl Trace for Context {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
        let state = self.state.borrow();
        let saved = self.saved.borrow();
        for state in saved.iter().chain([&*state]) {
            for ink in [&state.fill, &state.stroke] {
                if let Ink::Object(object) = ink {
                    object.trace(marker);
                }
            }
        }
    }
}

/// The data of a `CanvasGradient`.
struct GradientData {
    /// Its shape.
    shape: Shape,
    /// The colours with their places.
    stops: RefCell<Vec<(f64, Exact)>>,
}

unsafe impl Trace for GradientData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `CanvasPattern`.
struct PatternData {
    /// The pixels.
    surface: Arc<Surface>,
    /// Whether programs may look at them.
    is_clean: bool,
    /// Whether it is repeated across and down.
    repeats: (bool, bool),
    /// Where it is.
    matrix: Cell<Matrix>,
}

unsafe impl Trace for PatternData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `TextMetrics`.
struct Measures([f64; 12]);

unsafe impl Trace for Measures {
    fn trace(&self, _: &mut Marker) {}
}

impl Context {
    /// Makes a context for a canvas.
    pub fn new(canvas: Rc<Canvas>, owner: Obj, settings: Settings) -> Context {
        Context {
            canvas,
            owner,
            settings,
            state: RefCell::default(),
            saved: RefCell::default(),
            pen: RefCell::default(),
            layers: RefCell::default(),
        }
    }

    /// Forgets all states, layers and the path.
    pub fn reset(&self) {
        self.state.take();
        self.saved.take();
        self.pen.take();
        self.layers.take();
        self.canvas.is_opaque.set(!self.settings.has_alpha);
    }

    /// Reports whether layers are open, so that the pixels may not be used.
    pub fn has_layers(&self) -> bool {
        !self.layers.borrow().is_empty()
    }

    /// Reports whether the state saved last belongs to a layer.
    fn is_at_layer(&self) -> bool {
        let depth = self.saved.borrow().len();
        let layers = self.layers.borrow();
        layers.last().is_some_and(|layer| layer.depth == depth)
    }

    /// Saves the state and lets drawing go to transparent pixels until the
    /// layer is ended.
    fn begin_layer(&self) {
        let state = self.state.borrow().clone();
        let is_void = paint::invert(&flat(state.matrix)).is_none();
        self.saved.borrow_mut().push(state);
        let below = self.canvas.change(|surface| {
            let empty = Surface::new(surface.width, surface.height);
            std::mem::replace(surface, empty)
        });
        let below = Arc::new(below);
        if !self.has_layers() {
            self.canvas.cover(Some(below.clone()));
        }
        self.layers.borrow_mut().push(Layer {
            depth: self.saved.borrow().len(),
            below,
            is_void,
        });
        self.canvas.is_opaque.set(false);
        let usual = State::default();
        let mut state = self.state.borrow_mut();
        state.alpha = usual.alpha;
        state.blend = usual.blend;
        state.shadow = usual.shadow;
        state.shadow_place = usual.shadow_place;
        state.shadow_blur = usual.shadow_blur;
        state.filter = usual.filter;
    }

    /// Draws the innermost layer onto what is under it, with the state from
    /// before it was begun.
    ///
    /// # Errors
    ///
    /// Fails if the state saved last does not belong to a layer.
    fn end_layer(&self, web: &Web) -> Result<()> {
        let layer = if self.is_at_layer() {
            self.layers.borrow_mut().pop()
        } else {
            None
        };
        let Some(layer) = layer else {
            let message = "There is no layer to end.";
            return Err(web.fail_dom("InvalidStateError", message));
        };
        if !self.has_layers() {
            self.canvas.cover(None);
            self.canvas.is_opaque.set(!self.settings.has_alpha);
        }
        let below = Arc::unwrap_or_clone(layer.below);
        let made = self
            .canvas
            .change(|surface| std::mem::replace(surface, below));
        let before = self.saved.borrow_mut().pop();
        if let Some(state) = before {
            *self.state.borrow_mut() = state;
        }
        if layer.is_void {
            return Ok(());
        }
        let (width, height) = (made.width, made.height);
        let source = Source::Tile(Tile {
            surface: Arc::new(made),
            part: [0.0, 0.0, width as f32, height as f32],
            projection: (&Matrix::IDENTITY).into(),
            repeats: (false, false),
            smoothing: Smoothing::Nearest,
        });
        let outline = rect_outline([0.0, 0.0, width.into(), height.into()]);
        self.draw(web, source, &|surface, paint, clip, shift| {
            surface.fill(&outline, shift, Rule::NonZero, paint, clip);
        });
        Ok(())
    }

    /// Returns the map from numbers of programs to pixels.
    pub fn matrix(&self) -> Matrix {
        flat(self.state.borrow().matrix)
    }

    /// Returns what a colour, gradient or pattern paints. Nothing is returned
    /// if that paints nothing.
    fn source(&self, state: &State, ink: &Ink) -> Option<Source> {
        let object = match ink {
            Ink::Color(color, _) => return Some(Source::Color(premultiply(*color))),
            Ink::Object(object) => object,
        };
        let matrix = flat(state.matrix);
        if let Some(gradient) = data::<GradientData>(object) {
            let mut stops = gradient.stops.borrow().clone();
            stops.sort_by(|one, other| one.0.total_cmp(&other.0));
            let is_flat = match gradient.shape {
                Shape::Line(from, to) => from == to,
                Shape::Circles(from, small, to, large) => from == to && small == large,
                Shape::Turn(..) => false,
            };
            if stops.is_empty() || is_flat {
                return None;
            }
            let stops = stops.iter().map(|(at, color)| {
                let own = color.to(css::color::Space::Srgb);
                let part = |at: usize| {
                    let part = own.parts[at];
                    if part.is_nan() { 0.0 } else { part as f32 }
                };
                let color = [part(0), part(1), part(2), own.alpha as f32];
                (*at as f32, color.map(|part| part.clamp(0.0, 1.0)))
            });
            return Some(Source::Gradient(Arc::new(Gradient {
                shape: gradient.shape,
                stops: stops.collect(),
                is_premultiplied: false,
                extend: Extend::Pad,
                matrix,
            })));
        }
        let pattern = data::<PatternData>(object)?;
        let (width, height) = (pattern.surface.width, pattern.surface.height);
        Some(Source::Tile(Tile {
            surface: pattern.surface.clone(),
            part: [0.0, 0.0, width as f32, height as f32],
            projection: (&matrix.after(&pattern.matrix.get())).into(),
            repeats: pattern.repeats,
            smoothing: smoothing(state),
        }))
    }

    /// Notes that what is drawn with may not be looked at.
    fn note_ink(&self, ink: &Ink) {
        if let Ink::Object(object) = ink
            && let Some(pattern) = data::<PatternData>(object)
            && !pattern.is_clean
        {
            self.canvas.is_clean.set(false);
        }
    }

    /// Draws with shadows, filters and what else the state asks for. `draw`
    /// puts pixels onto a surface after moving them.
    fn draw(&self, web: &Web, source: Source, draw: &dyn Fn(&mut Surface, &Paint, &Clip, &Matrix)) {
        let state = self.state.borrow();
        let mut paint = Paint::new(source);
        paint.alpha = state.alpha as f32;
        let filters = self.filters(web, &state);
        let (x, y) = state.shadow_place;
        let has_shadow = state.shadow.0[3] > 0 && (x != 0.0 || y != 0.0 || state.shadow_blur > 0.0);
        self.canvas.change(|surface| {
            let whole = Clip::new(surface.area());
            let clip = state.clip.clone().unwrap_or_else(|| whole.clone());
            if filters.is_empty() && !has_shadow {
                paint.blend = state.blend.0;
                draw(surface, &paint, &clip, &Matrix::IDENTITY);
                if self.canvas.is_opaque.get() {
                    surface.pixels.iter_mut().for_each(|pixel| pixel[3] = 255);
                }
                return;
            }
            let spread = paint::grown_by_filter(&filters)
                .into_iter()
                .fold(0.0, f32::max);
            let layer = |margin: f32, x: f32, y: f32| {
                let margin = margin.min(1000.0).ceil();
                let more = margin as u32 * 2;
                let mut layer = Surface::new(surface.width + more, surface.height + more);
                let (x, y) = (x + margin, y + margin);
                let mut paint = paint.clone();
                paint.source = paint.source.moved(x, y);
                let shift = Matrix {
                    dx: x,
                    dy: y,
                    ..Matrix::IDENTITY
                };
                let whole = Clip::new(layer.area());
                draw(&mut layer, &paint, &whole, &shift);
                paint::apply_filter(&mut layer, &filters);
                (layer, -margin as i32)
            };
            let shadow = (has_shadow && state.blend.0 != Blend::Copy).then(|| {
                let deviation = (state.shadow_blur / 2.0) as f32;
                let margin = spread + deviation * 3.0;
                let (own, at) = layer(margin, x as f32, y as f32);
                let mut shadow = paint::tinted(&own, state.shadow.0);
                paint::apply_filter(&mut shadow, &[Filter::Blur(deviation, deviation)]);
                (Arc::new(shadow), at)
            });
            let (own, at) = layer(spread, 0.0, 0.0);
            if let Some((shadow, at)) = &shadow {
                surface.draw(shadow, *at, *at, 1.0, state.blend.0, &clip);
            }
            surface.draw(&Arc::new(own), at, at, 1.0, state.blend.0, &clip);
            if self.canvas.is_opaque.get() {
                surface.pixels.iter_mut().for_each(|pixel| pixel[3] = 255);
            }
        });
    }

    /// Returns the filters of a state.
    fn filters(&self, web: &Web, state: &State) -> Vec<Filter> {
        if state.filter.1.is(Word::NONE) {
            return Vec::new();
        }
        let device = web.device.get();
        let basis = basis_for(&state.text.style, &device, web);
        let value = css::style::compute(Property::FILTER, &state.filter.1, &basis);
        let around = Surroundings {
            basis: Some(&basis),
            current: Rgba::BLACK.into(),
            is_dark: false,
        };
        layout::effects::filters(&value, &around)
    }

    /// Fills an outline.
    fn fill(&self, web: &Web, outline: &Outline, matrix: &Matrix, rule: Rule, is_stroke: bool) {
        let source = {
            let state = self.state.borrow();
            let ink = if is_stroke {
                &state.stroke
            } else {
                &state.fill
            };
            self.note_ink(ink);
            self.source(&state, ink)
        };
        let source = match source {
            Some(source) => source,
            None if self.state.borrow().blend.0.is_unbounded() => Source::Color([0; 4]),
            None => return,
        };
        self.draw(web, source, &|surface, paint, clip, shift| {
            surface.fill(outline, &shift.after(matrix), rule, paint, clip);
        });
    }

    /// Returns the outline of lines along an outline.
    fn stroked(&self, outline: &Outline, matrix: &Matrix) -> Outline {
        let state = self.state.borrow();
        let mut pen = state.pen.clone();
        pen.width = state.width as f32;
        pen.miter_limit = state.miter as f32;
        pen.dashes = state.dashes.iter().map(|dash| *dash as f32).collect();
        pen.offset = state.dash_start as f32;
        let scale = (matrix.xx * matrix.yy - matrix.xy * matrix.yx).abs().sqrt();
        paint::stroke(outline, &pen, scale.max(0.01))
    }

    /// Draws lines along an outline that is given in pixels.
    fn stroke_pixels(&self, web: &Web, outline: &Outline) {
        let matrix = self.matrix();
        let Some(back) = paint::invert(&matrix) else {
            return;
        };
        let mut own = outline.clone();
        own.transform(&back);
        let lines = self.stroked(&own, &matrix);
        self.fill(web, &lines, &matrix, Rule::NonZero, true);
    }
}

/// Returns how pictures are made larger or smaller.
fn smoothing(state: &State) -> Smoothing {
    if state.is_smooth {
        Smoothing::Smooth
    } else {
        Smoothing::Nearest
    }
}

/// Returns what values are worked out with for a style.
fn basis_for<'d>(style: &Rc<Style>, device: &'d Device, web: &Web) -> Basis<'d> {
    let fonts = web.book().set(style).sizes();
    let line = style.line_height().unwrap_or(fonts.line);
    let root = FontSizes::guess(16.0);
    Basis {
        font_size: style.font_size(),
        font: fonts,
        line_height: line,
        root_size: 16.0,
        root_font: root,
        root_line: root.line,
        container: (device.width, device.height),
        device,
        is_dark: false,
        is_vertical: false,
        zoom: 1.0,
    }
}

/// Returns the data of a context.
fn context(object: &Obj) -> &Context {
    data::<Context>(object).expect("the interface was checked")
}

/// Returns the style of the element of a context, if it is shown somewhere.
fn element_style(web: &Web, own: &Context) -> Option<Rc<Style>> {
    let node = web.as_node(own.owner.into())?;
    crate::node::is_connected(node).then(|| web.style_of(node))
}

/// Reads a colour. Returns it with the way it is written.
fn read_color(web: &Web, own: &Context, text: &str) -> Option<([u8; 4], String, Exact)> {
    let value = css::parse::parse_longhand(Property::COLOR, text)?;
    if value.word().is_some_and(Word::is_global) || matches!(value, CssValue::Raw(_)) {
        return None;
    }
    let style = if color::is_current(&value) {
        element_style(web, own)
    } else {
        None
    };
    let around = Surroundings {
        basis: None,
        current: style.map_or(Rgba::BLACK.into(), |style| style.color()),
        is_dark: false,
    };
    let exact = color::resolve(&value, &around)?;
    let shown = css::style::shown_color(&value, exact);
    let rgba = exact.to_rgba();
    let is_plain = matches!(
        value,
        CssValue::Rgba(_) | CssValue::Named(_) | CssValue::Word(_)
    ) || matches!(shown, CssValue::Rgba(_));
    let lower = text.trim_start().to_ascii_lowercase();
    let is_old = ["rgb", "hsl", "hwb"]
        .iter()
        .any(|name| lower.starts_with(name));
    let is_plain = is_plain || is_old && !lower.contains("from ");
    let text = if is_plain {
        let [red, green, blue, alpha] = rgba.0;
        if alpha == 255 {
            format!("#{red:02x}{green:02x}{blue:02x}")
        } else {
            let mut text = String::new();
            rgba.write(&mut text);
            text
        }
    } else {
        shown.to_string()
    };
    Some((rgba.0, text, exact))
}

/// Returns what is painted with as programs see it.
fn show_ink(web: &Web, ink: &Ink) -> Value {
    match ink {
        Ink::Color(_, text) => web.text(text),
        Ink::Object(object) => (*object).into(),
    }
}

/// Reads what is painted with. Nothing is returned for text that is no colour.
fn read_ink(web: &Web, own: &Context, value: Value) -> Option<Ink> {
    if let Some(object) = value.as_object() {
        return Some(Ink::Object(object));
    }
    let (color, text, _) = read_color(web, own, &web.string(value))?;
    Some(Ink::Color(color, text))
}

/// Reads the rule an argument names.
fn rule_of(web: &Web, value: Option<&Value>) -> Rule {
    let is_even = value.is_some_and(|value| value.is_string() && web.string(*value) == "evenodd");
    if is_even {
        Rule::EvenOdd
    } else {
        Rule::NonZero
    }
}

/// Returns the outline that is meant, with the map for it and the arguments
/// after a path: that of a `Path2D` in the first argument or the own one.
fn outline_of<'a>(own: &Context, args: &'a [Value]) -> (Outline, Matrix, &'a [Value]) {
    let object = args.first().and_then(|value| value.as_object());
    if let Some(path) = object.as_ref().and_then(data::<PathData>) {
        let outline = path.0.borrow().outline.clone();
        return (outline, own.matrix(), &args[1..]);
    }
    let outline = own.pen.borrow().outline.clone();
    (outline, Matrix::IDENTITY, args)
}

/// Fills a path.
fn fill(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let (outline, matrix, rest) = outline_of(own, args);
    own.fill(web, &outline, &matrix, rule_of(web, rest.first()), false);
    Ok(Value::UNDEFINED)
}

/// Draws lines along a path.
fn stroke(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let (mut outline, matrix, _) = outline_of(own, args);
    outline.transform(&matrix);
    own.stroke_pixels(web, &outline);
    Ok(Value::UNDEFINED)
}

/// Makes drawing have an effect only inside of a path.
fn clip(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let (outline, matrix, rest) = outline_of(own, args);
    let rule = rule_of(web, rest.first());
    let (width, height) = own.canvas.size();
    let mut state = own.state.borrow_mut();
    let before = state
        .clip
        .take()
        .unwrap_or_else(|| Clip::new(paint::Area::new(0, 0, width as i32, height as i32)));
    state.clip = Some(before.within(&outline, &matrix, rule, true));
    Ok(Value::UNDEFINED)
}

/// Reports whether a point is inside of a path or on its lines.
fn is_point_in(web: &Web, this: Obj, args: &[Value], is_stroke: bool) -> Result {
    let own = context(&this);
    let (outline, matrix, rest) = outline_of(own, args);
    let Some([x, y]) = finite::<2>(rest) else {
        return Ok(Value::FALSE);
    };
    let point = Point::new(x as f32, y as f32);
    let to_pixels = own.matrix();
    let Some(back) = paint::invert(&to_pixels) else {
        return Ok(Value::FALSE);
    };
    if !is_stroke {
        let rule = rule_of(web, rest.get(2));
        return Ok(paint::contains(&outline, &matrix, rule, point).into());
    }
    let mut lines = outline;
    if matrix == Matrix::IDENTITY {
        lines.transform(&back);
    }
    let lines = own.stroked(&lines, &to_pixels);
    Ok(paint::contains(&lines, &to_pixels, Rule::NonZero, point).into())
}

/// Returns the outline of a rectangle.
fn rect_outline([x, y, width, height]: [f64; 4]) -> Outline {
    let mut outline = Outline::default();
    let rect = Rect::new(x as f32, y as f32, width as f32, height as f32);
    paint::add_rect(&mut outline, &rect);
    outline
}

/// Makes a rectangle transparent.
fn clear_rect(_: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let Some(rect) = finite::<4>(args) else {
        return Ok(Value::UNDEFINED);
    };
    let matrix = own.matrix();
    let state = own.state.borrow();
    let is_opaque = own.canvas.is_opaque.get();
    let mut paint = Paint::new(Source::Color([0, 0, 0, 255]));
    if !is_opaque {
        paint.blend = Blend::KeepOut;
    }
    own.canvas.change(|surface| {
        let clip = state.clip.clone();
        let clip = clip.unwrap_or_else(|| Clip::new(surface.area()));
        surface.fill(&rect_outline(rect), &matrix, Rule::NonZero, &paint, &clip);
    });
    Ok(Value::UNDEFINED)
}

/// Fills a rectangle.
fn fill_rect(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    if let Some(rect) = finite::<4>(args) {
        let has_any = rect[2] != 0.0 && rect[3] != 0.0;
        if has_any || own.state.borrow().blend.0.is_unbounded() {
            own.fill(
                web,
                &rect_outline(rect),
                &own.matrix(),
                Rule::NonZero,
                false,
            );
        }
    }
    Ok(Value::UNDEFINED)
}

/// Draws the lines around a rectangle.
fn stroke_rect(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let Some([x, y, width, height]) = finite::<4>(args) else {
        return Ok(Value::UNDEFINED);
    };
    if width == 0.0 && height == 0.0 {
        return Ok(Value::UNDEFINED);
    }
    let outline = if width == 0.0 || height == 0.0 {
        let point = |x: f64, y: f64| Point::new(x as f32, y as f32);
        Outline {
            segments: vec![
                paint::Segment::Move(point(x, y)),
                paint::Segment::Line(point(x + width, y + height)),
                paint::Segment::Close,
            ],
        }
    } else {
        rect_outline([x, y, width, height])
    };
    let matrix = own.matrix();
    let lines = own.stroked(&outline, &matrix);
    own.fill(web, &lines, &matrix, Rule::NonZero, true);
    Ok(Value::UNDEFINED)
}

/// Draws a picture.
fn draw_image(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let numbers: Vec<f64> = args[1..]
        .iter()
        .filter_map(|value| value.as_number())
        .collect();
    if numbers.iter().any(|number| !number.is_finite()) {
        return Ok(Value::UNDEFINED);
    }
    let Some(mut found) = web.drawable(args[0])? else {
        return Ok(Value::UNDEFINED);
    };
    if let Some(object) = args[0].as_object()
        && let Some(frame) = data::<FrameData>(&object)
        && let Some(node) = web.as_node(own.owner.into())
        && web
            .style_of(node)
            .get(Property::IMAGE_ORIENTATION)
            .is(Word::NONE)
    {
        found = frame.unturned().unwrap_or(found);
    }
    let (width, height) = found.size;
    let (mut from, mut to) = match numbers[..] {
        [x, y] => ([0.0, 0.0, width, height], [x, y, width, height]),
        [x, y, across, down] => ([0.0, 0.0, width, height], [x, y, across, down]),
        [sx, sy, sw, sh, x, y, across, down] => ([sx, sy, sw, sh], [x, y, across, down]),
        _ => return Ok(Value::UNDEFINED),
    };
    for rect in [&mut from, &mut to] {
        for (at, size) in [(0, 2), (1, 3)] {
            if rect[size] < 0.0 {
                rect[at] += rect[size];
                rect[size] = -rect[size];
            }
        }
    }
    if from[2] == 0.0 || from[3] == 0.0 || to[2] == 0.0 || to[3] == 0.0 {
        return Ok(Value::UNDEFINED);
    }
    let scale = (to[2] / from[2], to[3] / from[3]);
    for (at, size, whole, scale) in [(0, 2, width, scale.0), (1, 3, height, scale.1)] {
        let start = from[at].clamp(0.0, whole);
        let end = (from[at] + from[size]).clamp(0.0, whole);
        to[at] += (start - from[at]) * scale;
        to[size] = (end - start) * scale;
        (from[at], from[size]) = (start, end - start);
    }
    if from[2] <= 0.0 || from[3] <= 0.0 {
        return Ok(Value::UNDEFINED);
    }
    if !found.is_clean {
        own.canvas.is_clean.set(false);
    }
    let matrix = own.matrix();
    let dots = (
        f64::from(found.surface.width) / width,
        f64::from(found.surface.height) / height,
    );
    let part = [
        from[0] * dots.0,
        from[1] * dots.1,
        (from[0] + from[2]) * dots.0,
        (from[1] + from[3]) * dots.1,
    ];
    let place = flat([
        scale.0 / dots.0,
        0.0,
        0.0,
        scale.1 / dots.1,
        to[0] - from[0] * scale.0,
        to[1] - from[1] * scale.1,
    ]);
    let source = Source::Tile(Tile {
        surface: found.surface,
        part: part.map(|side| side as f32),
        projection: (&matrix.after(&place)).into(),
        repeats: (false, false),
        smoothing: smoothing(&own.state.borrow()),
    });
    let outline = rect_outline(to);
    own.draw(web, source, &|surface, paint, clip, shift| {
        surface.fill(&outline, &shift.after(&matrix), Rule::NonZero, paint, clip);
    });
    Ok(Value::UNDEFINED)
}

/// Makes a gradient.
fn new_gradient(web: &Web, shape: Shape) -> Result {
    let made = GradientData {
        shape,
        stops: RefCell::default(),
    };
    Ok(web
        .new_platform(Interface::named("CanvasGradient"), made)
        .into())
}

/// Makes a pattern.
fn new_pattern(web: &Web, _: Obj, args: &[Value]) -> Result {
    let repeats = match web.string(args[1]).as_str() {
        "" | "repeat" => (true, true),
        "repeat-x" => (true, false),
        "repeat-y" => (false, true),
        "no-repeat" => (false, false),
        other => {
            let message = format!(
                "The provided type ('{other}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'."
            );
            return Err(web.fail_dom("SyntaxError", &message));
        }
    };
    let Some(found) = web.drawable(args[0])? else {
        return Ok(Value::NULL);
    };
    let (width, height) = (found.size.0.round() as u32, found.size.1.round() as u32);
    let is_same = (found.surface.width, found.surface.height) == (width, height);
    let surface = if is_same {
        found.surface
    } else {
        Arc::new(crate::pixels::resized(&found.surface, width, height, true))
    };
    let made = PatternData {
        surface,
        is_clean: found.is_clean,
        repeats,
        matrix: Cell::new(Matrix::IDENTITY),
    };
    Ok(web
        .new_platform(Interface::named("CanvasPattern"), made)
        .into())
}

/// Returns pixels as an `ImageData`.
fn get_image_data(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let number = |at: usize| args[at].as_number().unwrap_or(0.0) as i64;
    let [mut x, mut y, mut width, mut height] = [0, 1, 2, 3].map(number);
    if width == 0 || height == 0 {
        let message = "The source width or height is 0.";
        return Err(web.fail_dom("IndexSizeError", message));
    }
    if own.has_layers() {
        let message = "Pixels may not be read while layers are open.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    if !own.canvas.is_clean.get() {
        let message = "The canvas has been tainted by cross-origin data.";
        return Err(web.fail_dom("SecurityError", message));
    }
    if width < 0 {
        x += width;
        width = -width;
    }
    if height < 0 {
        y += height;
        height = -height;
    }
    if width * height > 1 << 28 {
        let message = "Out of memory at ImageData creation";
        return Err(web.fail(ErrorKind::Range, message));
    }
    let limit = |number: i64| number.clamp(i64::from(i32::MIN) / 2, i64::from(i32::MAX) / 2) as i32;
    let space = web.string_field(args[4], "colorSpace");
    let is_wide = space.map_or(own.settings.is_wide, |space| space == "display-p3");
    let format = web.string_field(args[4], "pixelFormat");
    let is_deep = format.as_deref() == Some("rgba-float16");
    let part = [limit(x), limit(y), width as i32, height as i32];
    let surface = own.canvas.snapshot();
    web.image_data_of(&surface, part, is_wide, is_deep)
        .map(Value::from)
}

/// Makes an `ImageData` without content.
fn create_image_data(web: &Web, this: Obj, args: &[Value]) -> Result {
    let object = args[0].as_object();
    if let Some(other) = object.as_ref().and_then(data::<PixelData>) {
        let made = web.new_image_data(other.width, other.height, other.is_wide, false)?;
        return Ok(made.into());
    }
    let number = |at: usize| args[at].as_number().unwrap_or(0.0).abs();
    let (width, height) = (number(0), number(1));
    if width == 0.0 || height == 0.0 {
        let message = "The source width or height is 0.";
        return Err(web.fail_dom("IndexSizeError", message));
    }
    let options = args.get(2).copied().unwrap_or(Value::UNDEFINED);
    let space = web.string_field(options, "colorSpace");
    let is_wide = space.map_or(context(&this).settings.is_wide, |space| {
        space == "display-p3"
    });
    let format = web.string_field(options, "pixelFormat");
    let is_deep = format.as_deref() == Some("rgba-float16");
    let made = web.new_image_data(width as u32, height as u32, is_wide, is_deep)?;
    Ok(made.into())
}

/// Replaces pixels by those of an `ImageData`.
fn put_image_data(web: &Web, this: Obj, args: &[Value]) -> Result {
    let object = args[0].as_object().expect("it was converted");
    let pixels = data::<PixelData>(&object).expect("it was converted");
    if pixels.pixels().is_none() {
        let message = "The source data has been detached.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let number = |at: usize, usual: i64| {
        let given = args.get(at).and_then(|value| value.as_number());
        given.map_or(usual, |given| given as i64)
    };
    let part = [
        number(3, 0),
        number(4, 0),
        number(5, pixels.width.into()),
        number(6, pixels.height.into()),
    ];
    let own = context(&this);
    if own.has_layers() {
        let message = "Pixels may not be written while layers are open.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    put(
        &own.canvas,
        pixels,
        [number(1, 0) as i32, number(2, 0) as i32],
        part,
    );
    if own.canvas.is_opaque.get() {
        own.canvas.change(|surface| {
            surface.pixels.iter_mut().for_each(|pixel| pixel[3] = 255);
        });
    }
    Ok(Value::UNDEFINED)
}

/// Changes the map from numbers of programs to pixels. Does nothing if a
/// number is not finite.
fn turn(this: Obj, by: [f64; 6]) -> Result {
    if by.iter().all(|number| number.is_finite()) {
        let mut state = context(&this).state.borrow_mut();
        let own = state.matrix;
        state.matrix = [
            own[0] * by[0] + own[2] * by[1],
            own[1] * by[0] + own[3] * by[1],
            own[0] * by[2] + own[2] * by[3],
            own[1] * by[2] + own[3] * by[3],
            own[0] * by[4] + own[2] * by[5] + own[4],
            own[1] * by[4] + own[3] * by[5] + own[5],
        ];
    }
    Ok(Value::UNDEFINED)
}

/// Replaces that map.
fn set_transform(web: &Web, this: Obj, args: &[Value]) -> Result {
    let made = if args.len() == 6 {
        match finite::<6>(args) {
            Some(made) => made,
            None => return Ok(Value::UNDEFINED),
        }
    } else {
        web.matrix_in(args[0])?.0.plane()
    };
    if made.iter().all(|number| number.is_finite()) {
        context(&this).state.borrow_mut().matrix = made;
    }
    Ok(Value::UNDEFINED)
}

/// Reads a font. Returns the style and the way it is written.
fn read_font(web: &Web, own: &Context, text: &str) -> Option<(Rc<Style>, String)> {
    let mut found = Vec::new();
    let context = css::parse::Context::default();
    if !css::parse::parse(Property::FONT, text, context, &mut found) {
        return None;
    }
    let is_open = |value: &CssValue| {
        matches!(value, CssValue::Raw(_) | CssValue::Part(..))
            || value.word().is_some_and(Word::is_global)
    };
    if found.iter().any(|(_, value)| is_open(value)) {
        return None;
    }
    let parent = element_style(web, own).unwrap_or_else(usual_style);
    let device = web.device.get();
    let mut basis = basis_for(&parent, &device, web);
    let mut style = Style::child_of(&Style::initial());
    let is_mono = found
        .iter()
        .any(|(property, value)| *property == Property::FONT_FAMILY && value.is(Word::MONOSPACE));
    let size = found.iter().find(|(own, _)| *own == Property::FONT_SIZE);
    let size = css::style::compute_font_size(&size?.1, parent.font_size(), is_mono, &basis);
    basis.font_size = size;
    for (property, value) in &found {
        let made = match (*property, value.word()) {
            (Property::FONT_SIZE, _) => CssValue::px(size),
            (Property::LINE_HEIGHT, _) => Word::NORMAL.into(),
            (Property::FONT_WEIGHT, Some(word @ (Word::BOLDER | Word::LIGHTER))) => {
                let own = parent.number(Property::FONT_WEIGHT);
                CssValue::Number(match (word, own) {
                    (Word::BOLDER, own) if own < 350.0 => 400.0,
                    (Word::BOLDER, own) if own < 550.0 => 700.0,
                    (Word::BOLDER, own) => own.max(900.0),
                    (_, own) if own < 550.0 => own.min(100.0),
                    (_, own) if own < 750.0 => 400.0,
                    _ => 700.0,
                })
            }
            _ => css::style::compute(*property, value, &basis),
        };
        style.set(*property, made);
    }
    let shown = css::shorthand::contract(Property::FONT, &|property| {
        let value = found.iter().find(|(own, _)| *own == property);
        Some(match property {
            Property::FONT_SIZE => CssValue::px(size),
            Property::LINE_HEIGHT => Word::NORMAL.into(),
            Property::FONT_WEIGHT => match style.number(property) {
                400.0 => Word::NORMAL.into(),
                700.0 => Word::BOLD.into(),
                other => CssValue::Number(other),
            },
            _ => value.map_or_else(|| property.initial(), |(_, value)| value.clone()),
        })
    })?;
    Some((Rc::new(style), shown))
}

/// Changes the style of text.
fn restyle(this: Obj, change: impl FnOnce(&mut Style, &mut Lettering)) {
    let mut state = context(&this).state.borrow_mut();
    let mut style = (*state.text.style).clone();
    change(&mut style, &mut state.text);
    state.text.style = Rc::new(style);
}

/// Changes the font.
fn set_font(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    if let Some((style, shown)) = read_font(web, own, &web.string(args[0])) {
        let mut state = own.state.borrow_mut();
        let before = std::mem::replace(&mut state.text.style, style);
        state.text.font = shown;
        let mut style = (*state.text.style).clone();
        for property in [Property::FONT_KERNING, Property::TEXT_RENDERING] {
            style.set(property, before.get(property).clone());
        }
        if style.word(Property::FONT_VARIANT_CAPS) == Word::NORMAL {
            let caps = before.get(Property::FONT_VARIANT_CAPS).clone();
            style.set(Property::FONT_VARIANT_CAPS, caps);
        }
        let device = web.device.get();
        let style = Rc::new(style);
        let basis = basis_for(&style, &device, web);
        for is_letter in [true, false] {
            let spacing = if is_letter {
                &mut state.text.letter
            } else {
                &mut state.text.word
            };
            spacing.1 = read_spacing(&spacing.0, &basis).map_or(0.0, |(_, pixels)| pixels);
        }
        state.text.style = style;
    }
    Ok(Value::UNDEFINED)
}

/// Reads the space between letters or words. Returns the way it is written and
/// its pixels.
fn read_spacing(text: &str, basis: &Basis) -> Option<(String, f32)> {
    let value = css::parse::parse_longhand(Property::LETTER_SPACING, text)?;
    if value.has_percent() || !matches!(value, CssValue::Size(..) | CssValue::Calc(_)) {
        return None;
    }
    let made = css::style::compute(Property::LETTER_SPACING, &value, basis);
    Some((value.to_string(), made.resolve(0.0)? as f32))
}

/// Changes the space between letters or words.
fn set_spacing(web: &Web, this: Obj, value: Value, is_letter: bool) -> Result {
    let mut state = context(&this).state.borrow_mut();
    let device = web.device.get();
    let basis = basis_for(&state.text.style, &device, web);
    if let Some(found) = read_spacing(&web.string(value), &basis) {
        if is_letter {
            state.text.letter = found;
        } else {
            state.text.word = found;
        }
    }
    Ok(Value::UNDEFINED)
}

/// A text that is ready to be drawn.
struct Line {
    /// The glyphs.
    shaped: Shaped,
    /// The fonts.
    set: Rc<FontSet>,
    /// How far left of the place that was given it starts.
    start: f64,
    /// How far below that place the base line is.
    down: f64,
}

/// Returns how far up and down the letters of a font go, as shares of its size
/// that add up to one.
fn em_box(set: &FontSet) -> (f64, f64) {
    let first = set.first();
    let (up, down) = (
        f64::from(first.metrics.ascent),
        f64::from(first.metrics.descent),
    );
    let size = f64::from(first.size);
    if up + down <= 0.0 {
        return (size, 0.0);
    }
    (up / (up + down) * size, down / (up + down) * size)
}

/// Turns text into glyphs.
fn lay_out(web: &Web, own: &Context, text: &str) -> Line {
    let style = element_style(web, own);
    let state = own.state.borrow();
    let lettering = &state.text;
    let is_reversed = match lettering.direction.as_str() {
        "ltr" => false,
        "rtl" => true,
        _ => style.is_some_and(|style| style.word(Property::DIRECTION) == Word::RTL),
    };
    let language = match lettering.language.as_str() {
        "inherit" => web
            .as_node(own.owner.into())
            .map(css::language)
            .unwrap_or_default(),
        own => own.to_owned(),
    };
    let set = web.book().set(&lettering.style);
    let spacing = Spacing {
        letter: lettering.letter.1,
        word: lettering.word.1,
        trims: false,
    };
    let is_space = |c: char| matches!(c, '\t' | '\n' | '\x0b' | '\x0c' | '\r');
    let text: String = text
        .chars()
        .filter(|c| *c != '\0')
        .map(|c| if is_space(c) { ' ' } else { c })
        .collect();
    let direction = if is_reversed {
        Direction::Left
    } else {
        Direction::Right
    };
    let shaped = set.shape_line(&text, &language, direction, spacing);
    let width = f64::from(shaped.width);
    let start = match (lettering.align.as_str(), is_reversed) {
        ("center", _) => width / 2.0,
        ("left", _) | ("start", false) | ("end", true) => 0.0,
        _ => width,
    };
    let first = set.first();
    let (up, below) = em_box(&set);
    let ascent = f64::from(first.metrics.ascent * first.scale());
    let descent = f64::from(first.metrics.descent * first.scale());
    let down = match lettering.baseline.as_str() {
        "top" => up,
        "hanging" => ascent * 0.8,
        "middle" => (up - below) / 2.0,
        "ideographic" => -descent,
        "bottom" => -below,
        _ => 0.0,
    };
    Line {
        shaped,
        set,
        start,
        down,
    }
}

/// Draws text.
fn draw_text(web: &Web, this: Obj, args: &[Value], is_stroke: bool) -> Result {
    let own = context(&this);
    let Some([x, y]) = finite::<2>(&args[1..]) else {
        return Ok(Value::UNDEFINED);
    };
    let most = args.get(3).and_then(|value| value.as_number());
    if most.is_some_and(|most| most.is_nan() || most <= 0.0) {
        return Ok(Value::UNDEFINED);
    }
    let line = lay_out(web, own, &web.string(args[0]));
    let width = f64::from(line.shaped.width);
    let share = most.map_or(1.0, |most| if width > most { most / width } else { 1.0 });
    let place = flat([share, 0.0, 0.0, 1.0, x - line.start * share, y + line.down]);
    let matrix = own.matrix().after(&place);
    if is_stroke {
        let mut outline = Outline::default();
        each_run(&line.shaped, &mut |run| {
            for (glyph, point) in run.glyphs {
                let mut own = paint::glyph_outline(run, *glyph);
                own.transform(&Matrix {
                    dx: point.x,
                    dy: point.y,
                    ..Matrix::IDENTITY
                });
                outline.segments.extend(own.segments);
            }
        });
        outline.transform(&place);
        let to_pixels = own.matrix();
        let lines = own.stroked(&outline, &to_pixels);
        own.fill(web, &lines, &to_pixels, Rule::NonZero, true);
        return Ok(Value::UNDEFINED);
    }
    let source = {
        let state = own.state.borrow();
        own.note_ink(&state.fill);
        own.source(&state, &state.fill)
    };
    let Some(source) = source else {
        return Ok(Value::UNDEFINED);
    };
    own.draw(web, source, &|surface, paint, clip, shift| {
        let matrix = shift.after(&matrix);
        if !paint.blend.is_unbounded() {
            each_run(&line.shaped, &mut |run| {
                paint::draw_glyphs(surface, run, &matrix, paint, clip);
            });
            return;
        }
        let mut layer = Surface::new(surface.width, surface.height);
        let plain = Paint {
            blend: Blend::Over,
            ..paint.clone()
        };
        let whole = Clip::new(layer.area());
        each_run(&line.shaped, &mut |run| {
            paint::draw_glyphs(&mut layer, run, &matrix, &plain, &whole);
        });
        surface.draw(&Arc::new(layer), 0, 0, 1.0, paint.blend, clip);
    });
    Ok(Value::UNDEFINED)
}

/// Calls a function with the glyphs of each font of a line that starts at 0.
fn each_run(shaped: &Shaped, visit: &mut dyn FnMut(&Run<'_>)) {
    let mut x = 0.0;
    for piece in &shaped.pieces {
        let mut glyphs = Vec::with_capacity(piece.glyphs.len());
        for glyph in &piece.glyphs {
            glyphs.push((glyph.id, Point::new(x + glyph.x, -glyph.y)));
            x += glyph.advance;
        }
        visit(&Run {
            font: &piece.used.font,
            size: piece.size,
            lean: piece.used.lean,
            bold: piece.used.bold,
            glyphs: &glyphs,
            text: &[],
        });
    }
}

/// Measures text.
fn measure_text(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let line = lay_out(web, own, &web.string(args[0]));
    let mut around: Option<(Point, Point)> = None;
    each_run(&line.shaped, &mut |run| {
        for (glyph, point) in run.glyphs {
            let outline = paint::glyph_outline(run, *glyph);
            let Some((low, high)) = outline.bounds() else {
                continue;
            };
            let low = Point::new(low.x + point.x, low.y + point.y);
            let high = Point::new(high.x + point.x, high.y + point.y);
            let known = around.get_or_insert((low, high));
            known.0 = Point::new(known.0.x.min(low.x), known.0.y.min(low.y));
            known.1 = Point::new(known.1.x.max(high.x), known.1.y.max(high.y));
        }
    });
    let (low, high) = around.unwrap_or_default();
    let first = line.set.first();
    let scale = first.scale();
    let ascent = f64::from(first.metrics.ascent * scale);
    let descent = f64::from(first.metrics.descent * scale);
    let (up, below) = em_box(&line.set);
    let made = Measures([
        f64::from(line.shaped.width),
        line.start - f64::from(low.x),
        f64::from(high.x) - line.start,
        ascent - line.down,
        descent + line.down,
        -f64::from(low.y) - line.down,
        f64::from(high.y) + line.down,
        up - line.down,
        below + line.down,
        ascent * 0.8 - line.down,
        -line.down,
        -descent - line.down,
    ]);
    Ok(web
        .new_platform(Interface::named("TextMetrics"), made)
        .into())
}

/// Describes a measure of text.
macro_rules! measure {
    ($name:literal $place:literal) => {
        call($name, |_, this, _| {
            let own = data::<Measures>(&this).expect("the interface was checked");
            Ok(Value::number(own.0[$place] + 0.0))
        })
    };
}

/// Describes an attribute that is a text of the state.
macro_rules! word {
    ($name:literal $field:ident) => {
        both(
            $name,
            |web, this, _| Ok(web.text(&context(&this).state.borrow().text.$field)),
            |web, this, args| {
                context(&this).state.borrow_mut().text.$field = web.string(args[0]);
                Ok(Value::UNDEFINED)
            },
        )
    };
}

/// Describes an attribute that is a text of the state and a property of the
/// font.
macro_rules! styled {
    ($name:literal $field:ident $property:ident) => {
        both(
            $name,
            |web, this, _| Ok(web.text(&context(&this).state.borrow().text.$field)),
            |web, this, args| {
                let text = web.string(args[0]);
                let value = css::parse::parse_longhand(Property::$property, &text);
                restyle(this, |style, lettering| {
                    if let Some(value) = value {
                        let device = Device::default();
                        let basis = basis_for(&lettering.style, &device, web);
                        let made = css::style::compute(Property::$property, &value, &basis);
                        style.set(Property::$property, made);
                        lettering.$field = text;
                    }
                });
                Ok(Value::UNDEFINED)
            },
        )
    };
}

/// Describes an attribute that is a number of the state, which changes only if
/// it fits.
macro_rules! number {
    ($name:literal $fits:expr, $($field:tt).+) => {
        both(
            $name,
            |_, this, _| Ok(Value::number(context(&this).state.borrow().$($field).+)),
            |_, this, args| {
                let value = args[0].as_number().unwrap_or(f64::NAN);
                let fits: fn(f64) -> bool = $fits;
                if value.is_finite() && fits(value) {
                    context(&this).state.borrow_mut().$($field).+ = value;
                }
                Ok(Value::UNDEFINED)
            },
        )
    };
}

/// Returns the settings of a context.
fn attributes(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this).settings;
    let tone = web.object_with(&[("mode", web.text("standard"))]);
    let word = |is: bool, yes: &str, no: &str| web.text(if is { yes } else { no });
    let made = web.object_with(&[
        ("alpha", own.has_alpha.into()),
        ("colorSpace", word(own.is_wide, "display-p3", "srgb")),
        ("colorType", word(own.is_deep, "float16", "unorm8")),
        ("desynchronized", own.is_hasty.into()),
        ("toneMapping", tone.into()),
        ("willReadFrequently", own.is_read.into()),
    ]);
    Ok(made.into())
}

/// Changes the lengths of dashes.
fn set_dashes(_: &Web, this: Obj, args: &[Value]) -> Result {
    let list = args[0].as_object().expect("it was converted");
    let numbers = list.dense().iter();
    let mut dashes: Vec<f64> = numbers.filter_map(|value| value.as_number()).collect();
    if dashes.iter().all(|dash| dash.is_finite() && *dash >= 0.0) {
        if dashes.len() % 2 == 1 {
            dashes.extend_from_within(..);
        }
        context(&this).state.borrow_mut().dashes = dashes;
    }
    Ok(Value::UNDEFINED)
}

/// Changes the filter.
fn set_filter(web: &Web, this: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    let value = css::parse::parse_longhand(Property::FILTER, &text);
    let is_open = |value: &CssValue| {
        matches!(value, CssValue::Raw(_)) || value.word().is_some_and(Word::is_global)
    };
    if let Some(value) = value.filter(|value| !is_open(value)) {
        context(&this).state.borrow_mut().filter = (text, value);
    }
    Ok(Value::UNDEFINED)
}

/// The names of the two interfaces that draw.
const BOTH: &str = "CanvasRenderingContext2D OffscreenCanvasRenderingContext2D";

/// The members.
pub const CLASSES: &[Class] = &[
    (
        BOTH,
        &[
            call("canvas", |_, this, _| Ok(context(&this).owner.into())),
            call("getContextAttributes", attributes),
            call("save", |_, this, _| {
                let own = context(&this);
                let state = own.state.borrow().clone();
                own.saved.borrow_mut().push(state);
                Ok(Value::UNDEFINED)
            }),
            call("restore", |web, this, _| {
                let own = context(&this);
                if own.is_at_layer() {
                    let message = "restore() may not end a layer.";
                    return Err(web.fail_dom("InvalidStateError", message));
                }
                let before = own.saved.borrow_mut().pop();
                if let Some(state) = before {
                    *own.state.borrow_mut() = state;
                }
                Ok(Value::UNDEFINED)
            }),
            call("beginLayer", |_, this, _| {
                context(&this).begin_layer();
                Ok(Value::UNDEFINED)
            }),
            call("endLayer", |web, this, _| {
                context(&this).end_layer(web)?;
                Ok(Value::UNDEFINED)
            }),
            call("reset", |_, this, _| {
                let own = context(&this);
                let (width, height) = own.canvas.size();
                own.canvas.reset(width, height);
                Ok(Value::UNDEFINED)
            }),
            call("isContextLost", |_, _, _| Ok(Value::FALSE)),
            call("scale", |_, this, args| match finite::<2>(args) {
                Some([x, y]) => turn(this, [x, 0.0, 0.0, y, 0.0, 0.0]),
                None => Ok(Value::UNDEFINED),
            }),
            call("rotate", |_, this, args| match finite::<1>(args) {
                Some([angle]) => {
                    let (sin, cos) = angle.sin_cos();
                    turn(this, [cos, sin, -sin, cos, 0.0, 0.0])
                }
                None => Ok(Value::UNDEFINED),
            }),
            call("translate", |_, this, args| match finite::<2>(args) {
                Some([x, y]) => turn(this, [1.0, 0.0, 0.0, 1.0, x, y]),
                None => Ok(Value::UNDEFINED),
            }),
            call("transform", |_, this, args| match finite::<6>(args) {
                Some(by) => turn(this, by),
                None => Ok(Value::UNDEFINED),
            }),
            call("getTransform", |web, this, _| {
                let own = context(&this).state.borrow().matrix;
                Ok(web
                    .new_matrix(css::transform::Matrix::flat(own), true)
                    .into())
            }),
            call("setTransform", set_transform),
            call("resetTransform", |_, this, _| {
                context(&this).state.borrow_mut().matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        BOTH,
        &[
            number!("globalAlpha" | alpha | (0.0..=1.0).contains(&alpha), alpha),
            both(
                "globalCompositeOperation",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().blend.1)),
                |web, this, args| {
                    let name = web.string(args[0]);
                    let is_other = ["normal", "plus-lighter"].contains(&name.as_str());
                    if let Some(blend) = Blend::named(&name).filter(|_| !is_other) {
                        context(&this).state.borrow_mut().blend = (blend, name);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "imageSmoothingEnabled",
                |_, this, _| Ok(context(&this).state.borrow().is_smooth.into()),
                |_, this, args| {
                    context(&this).state.borrow_mut().is_smooth = args[0] == Value::TRUE;
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "imageSmoothingQuality",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().quality)),
                |web, this, args| {
                    context(&this).state.borrow_mut().quality = web.string(args[0]);
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "strokeStyle",
                |web, this, _| Ok(show_ink(web, &context(&this).state.borrow().stroke)),
                |web, this, args| {
                    let own = context(&this);
                    if let Some(ink) = read_ink(web, own, args[0]) {
                        own.note_ink(&ink);
                        own.state.borrow_mut().stroke = ink;
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "fillStyle",
                |web, this, _| Ok(show_ink(web, &context(&this).state.borrow().fill)),
                |web, this, args| {
                    let own = context(&this);
                    if let Some(ink) = read_ink(web, own, args[0]) {
                        own.note_ink(&ink);
                        own.state.borrow_mut().fill = ink;
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("createLinearGradient", |web, _, args| {
                let own = finite::<4>(args).unwrap_or_default();
                let [a, b, c, d] = own.map(|number| number as f32);
                new_gradient(web, Shape::Line(Point::new(a, b), Point::new(c, d)))
            }),
            call("createRadialGradient", |web, _, args| {
                let own = finite::<6>(args).unwrap_or_default();
                if own[2] < 0.0 || own[5] < 0.0 {
                    let message = "The radius provided is less than 0.";
                    return Err(web.fail_dom("IndexSizeError", message));
                }
                let [a, b, small, c, d, large] = own.map(|number| number as f32);
                let (from, to) = (Point::new(a, b), Point::new(c, d));
                new_gradient(web, Shape::Circles(from, small, to, large))
            }),
            call("createConicGradient", |web, _, args| {
                let [start, x, y] = finite::<3>(args).unwrap_or_default();
                let center = Point::new(x as f32, y as f32);
                let start = start + std::f64::consts::FRAC_PI_2;
                new_gradient(web, Shape::Turn(center, start as f32))
            }),
            call("createPattern", new_pattern),
        ],
    ),
    (
        BOTH,
        &[
            number!("shadowOffsetX" | _ | true, shadow_place.0),
            number!("shadowOffsetY" | _ | true, shadow_place.1),
            number!("shadowBlur" | blur | blur >= 0.0, shadow_blur),
            both(
                "shadowColor",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().shadow.1)),
                |web, this, args| {
                    let own = context(&this);
                    let found = read_color(web, own, &web.string(args[0]));
                    if let Some((color, text, _)) = found {
                        own.state.borrow_mut().shadow = (color, text);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "filter",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().filter.0)),
                set_filter,
            ),
            call("clearRect", clear_rect),
            call("fillRect", fill_rect),
            call("strokeRect", stroke_rect),
            call("beginPath", |_, this, _| {
                context(&this).pen.take();
                Ok(Value::UNDEFINED)
            }),
            call("fill", fill),
            call("stroke", stroke),
            call("clip", clip),
            call("isPointInPath", |web, this, args| {
                is_point_in(web, this, args, false)
            }),
            call("isPointInStroke", |web, this, args| {
                is_point_in(web, this, args, true)
            }),
            call("drawFocusIfNeeded", crate::lifecycle::NOTHING),
            call("fillText", |web, this, args| {
                draw_text(web, this, args, false)
            }),
            call("strokeText", |web, this, args| {
                draw_text(web, this, args, true)
            }),
            call("measureText", measure_text),
            call("drawImage", draw_image),
            call("createImageData", create_image_data),
            call("getImageData", get_image_data),
            call("putImageData", put_image_data),
        ],
    ),
    (
        BOTH,
        &[
            number!("lineWidth" | width | width > 0.0, width),
            number!("miterLimit" | limit | limit > 0.0, miter),
            number!("lineDashOffset" | _ | true, dash_start),
            both(
                "lineCap",
                |web, this, _| {
                    Ok(web.text(match context(&this).state.borrow().pen.cap {
                        Cap::Butt => "butt",
                        Cap::Round => "round",
                        Cap::Square => "square",
                    }))
                },
                |web, this, args| {
                    context(&this).state.borrow_mut().pen.cap = match web.string(args[0]).as_str() {
                        "round" => Cap::Round,
                        "square" => Cap::Square,
                        _ => Cap::Butt,
                    };
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "lineJoin",
                |web, this, _| {
                    Ok(web.text(match context(&this).state.borrow().pen.join {
                        Join::Miter => "miter",
                        Join::Round => "round",
                        Join::Bevel => "bevel",
                    }))
                },
                |web, this, args| {
                    context(&this).state.borrow_mut().pen.join = match web.string(args[0]).as_str()
                    {
                        "round" => Join::Round,
                        "bevel" => Join::Bevel,
                        _ => Join::Miter,
                    };
                    Ok(Value::UNDEFINED)
                },
            ),
            call("setLineDash", set_dashes),
            call("getLineDash", |web, this, _| {
                let own = context(&this).state.borrow().dashes.clone();
                let values: Vec<Value> = own.into_iter().map(Value::number).collect();
                Ok(web.new_array(&values).into())
            }),
        ],
    ),
    (
        BOTH,
        &[
            both(
                "font",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().text.font)),
                set_font,
            ),
            word!("lang" language),
            word!("textAlign" align),
            word!("textBaseline" baseline),
            word!("direction" direction),
            both(
                "letterSpacing",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().text.letter.0)),
                |web, this, args| set_spacing(web, this, args[0], true),
            ),
            both(
                "wordSpacing",
                |web, this, _| Ok(web.text(&context(&this).state.borrow().text.word.0)),
                |web, this, args| set_spacing(web, this, args[0], false),
            ),
            styled!("fontKerning" kerning FONT_KERNING),
            styled!("fontStretch" stretch FONT_WIDTH),
            styled!("fontVariantCaps" caps FONT_VARIANT_CAPS),
            styled!("textRendering" rendering TEXT_RENDERING),
        ],
    ),
    (
        "CanvasGradient",
        &[call("addColorStop", |web, this, args| {
            let own = data::<GradientData>(&this).expect("the interface was checked");
            let place = args[0].as_number().unwrap_or(0.0);
            if !(0.0..=1.0).contains(&place) {
                let message =
                    format!("The provided value ({place}) is outside the range (0.0, 1.0).");
                return Err(web.fail_dom("IndexSizeError", &message));
            }
            let text = web.string(args[1]);
            let value = css::parse::parse_longhand(Property::COLOR, &text);
            let around = Surroundings {
                basis: None,
                current: Rgba::BLACK.into(),
                is_dark: false,
            };
            let exact = value.and_then(|value| color::resolve(&value, &around));
            let Some(exact) = exact else {
                let message =
                    format!("The value provided ('{text}') could not be parsed as a color.");
                return Err(web.fail_dom("SyntaxError", &message));
            };
            own.stops.borrow_mut().push((place, exact));
            Ok(Value::UNDEFINED)
        })],
    ),
    (
        "CanvasPattern",
        &[call("setTransform", |web, this, args| {
            let own = data::<PatternData>(&this).expect("the interface was checked");
            let made = web.matrix_in(args[0])?.0.plane();
            if made.iter().all(|number| number.is_finite()) {
                own.matrix.set(flat(made));
            }
            Ok(Value::UNDEFINED)
        })],
    ),
    (
        "TextMetrics",
        &[
            measure!("width" 0),
            measure!("actualBoundingBoxLeft" 1),
            measure!("actualBoundingBoxRight" 2),
            measure!("fontBoundingBoxAscent" 3),
            measure!("fontBoundingBoxDescent" 4),
            measure!("actualBoundingBoxAscent" 5),
            measure!("actualBoundingBoxDescent" 6),
            measure!("emHeightAscent" 7),
            measure!("emHeightDescent" 8),
            measure!("hangingBaseline" 9),
            measure!("alphabeticBaseline" 10),
            measure!("ideographicBaseline" 11),
        ],
    ),
];
