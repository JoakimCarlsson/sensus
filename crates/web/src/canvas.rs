//! Canvases: their size, their pixels and what draws on them.

use crate::bind::{Class, NEW, both, call};
use crate::drawing::Context;
use crate::files::Blob;
use crate::form::attribute;
use crate::idl::Interface;
use crate::object::data;
use crate::pixels::BitmapData;
use crate::reflect::parse_integer;
use crate::web::Web;
use crate::webgl::{Drawing, POWERS, Wishes};
use dom::{NodeRef, name};
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use paint::Surface;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// Above this many pixels a canvas has none.
const MOST_PIXELS: u64 = 1 << 28;

/// The pixels of a canvas and what it is used for.
pub struct Canvas {
    /// The size.
    size: Cell<(u32, u32)>,
    /// The pixels, or nothing while they are all transparent.
    surface: RefCell<Option<Arc<Surface>>>,
    /// The pixels the page shows while layers are open: what was there before
    /// the outermost one was begun.
    covered: RefCell<Option<Arc<Surface>>>,
    /// Whether programs may look at them.
    pub is_clean: Cell<bool>,
    /// What draws on it.
    pub context: Cell<Option<Obj>>,
    /// Whether what draws on it never leaves it transparent.
    pub is_opaque: Cell<bool>,
    /// Whether it was given away.
    pub is_given: Cell<bool>,
    /// The pixels an element shares with the `OffscreenCanvas` that draws on
    /// it.
    link: RefCell<Option<Link>>,
    /// How often its pixels were changed.
    changes: Cell<u32>,
}

/// Pixels that two canvases share, which may be in different threads.
pub type Link = Arc<Mutex<Option<Arc<Surface>>>>;

unsafe impl Trace for Canvas {
    fn trace(&self, marker: &mut Marker) {
        self.context.trace(marker);
    }
}

impl Canvas {
    /// Makes a transparent canvas.
    pub fn new(width: u32, height: u32) -> Canvas {
        Canvas {
            size: Cell::new((width, height)),
            surface: RefCell::default(),
            covered: RefCell::default(),
            is_clean: Cell::new(true),
            context: Cell::new(None),
            is_opaque: Cell::new(false),
            is_given: Cell::new(false),
            link: RefCell::default(),
            changes: Cell::new(0),
        }
    }

    /// Makes a canvas that draws on another one.
    pub fn linked(width: u32, height: u32, link: Option<Link>) -> Canvas {
        let canvas = Canvas::new(width, height);
        *canvas.link.borrow_mut() = link;
        canvas
    }

    /// Returns what it shares with another canvas.
    pub fn link(&self) -> Option<Link> {
        self.link.borrow().clone()
    }

    /// Starts to share pixels with another canvas and returns them.
    fn share(&self) -> Link {
        self.link.borrow_mut().get_or_insert_default().clone()
    }

    /// Returns the size.
    pub fn size(&self) -> (u32, u32) {
        self.size.get()
    }

    /// Reports whether it is too large to have pixels, or empty.
    fn is_hollow(&self) -> bool {
        let (width, height) = self.size();
        let count = u64::from(width) * u64::from(height);
        count == 0 || count > MOST_PIXELS
    }

    /// Makes the pixels it starts with.
    fn fresh(&self) -> Surface {
        let (width, height) = if self.is_hollow() {
            (0, 0)
        } else {
            self.size()
        };
        let mut surface = Surface::new(width, height);
        if self.is_opaque.get() {
            surface.pixels.fill([0, 0, 0, 255]);
        }
        surface
    }

    /// Returns a number that changes with the pixels, and is 0 before anything
    /// was drawn.
    pub fn changes(&self) -> u32 {
        if self.is_given.get()
            && let Some(link) = &*self.link.borrow()
        {
            let shared = crate::shared::lock(link);
            let place = shared.as_ref().map(|own| Arc::as_ptr(own) as usize);
            return place.map_or(0, |place| (place >> 4) as u32 | 1);
        }
        let drawn = self.drawing().map_or(0, |drawing| drawing.changes.get());
        self.changes.get().wrapping_add(drawn)
    }

    /// Notes that the pixels changed.
    fn note_change(&self) {
        self.changes.set(self.changes.get().wrapping_add(1));
    }

    /// Changes the pixels.
    pub fn change<R>(&self, change: impl FnOnce(&mut Surface) -> R) -> R {
        self.note_change();
        let mut own = self.surface.borrow_mut();
        let surface = own.get_or_insert_with(|| Arc::new(self.fresh()));
        let link = self.link.borrow();
        let mut shared = link.as_ref().map(|link| crate::shared::lock(link));
        if let Some(shared) = &mut shared {
            shared.take();
        }
        let result = change(Arc::make_mut(surface));
        if let Some(shared) = &mut shared {
            **shared = Some(self.covered.borrow().as_ref().unwrap_or(surface).clone());
        }
        result
    }

    /// Keeps what the page shows while layers are drawn, or ends that.
    pub fn cover(&self, shown: Option<Arc<Surface>>) {
        *self.covered.borrow_mut() = shown;
    }

    /// Returns what draws on it, if that is WebGL.
    fn drawing(&self) -> Option<Rc<Drawing>> {
        self.context
            .get()
            .as_ref()
            .and_then(crate::webgl::drawing_of)
    }

    /// Shares pixels with the element it draws on, if there is one.
    pub fn show_on_link(&self, shown: impl FnOnce() -> Arc<Surface>) {
        if let Some(link) = &*self.link.borrow() {
            *crate::shared::lock(link) = Some(shown());
        }
    }

    /// Returns the pixels as the page shows them.
    pub fn shown(&self) -> Arc<Surface> {
        if let Some(covered) = &*self.covered.borrow() {
            return covered.clone();
        }
        match self.drawing() {
            Some(drawing) if !self.is_hollow() => drawing.shown(),
            _ => self.snapshot(),
        }
    }

    /// Returns the pixels as they were drawn, if their colors are not
    /// multiplied by alpha.
    pub fn plain(&self) -> Option<Arc<Vec<[u8; 4]>>> {
        let drawing = self.drawing().filter(|_| !self.is_hollow());
        drawing.and_then(|drawing| drawing.plain())
    }

    /// Returns the pixels as they are now.
    pub fn snapshot(&self) -> Arc<Surface> {
        if self.is_given.get()
            && let Some(link) = &*self.link.borrow()
            && let Some(shared) = &*crate::shared::lock(link)
        {
            return shared.clone();
        }
        if let Some(drawing) = self.drawing().filter(|_| !self.is_hollow()) {
            return drawing.picture();
        }
        let mut own = self.surface.borrow_mut();
        own.get_or_insert_with(|| Arc::new(self.fresh())).clone()
    }

    /// Replaces the pixels.
    pub fn replace(&self, surface: Option<Arc<Surface>>) {
        if surface.is_some() {
            self.note_change();
        }
        *self.surface.borrow_mut() = surface;
    }

    /// Makes it transparent again, with another size.
    pub fn reset(&self, width: u32, height: u32) {
        self.size.set((width, height));
        self.surface.borrow_mut().take();
        self.covered.borrow_mut().take();
        self.is_clean.set(true);
        if let Some(drawing) = self.drawing() {
            drawing.resize(width, height);
        }
        if let Some(object) = self.context.get()
            && let Some(context) = data::<Context>(&object)
        {
            context.reset();
        }
    }
}

/// The data of an `OffscreenCanvas`.
pub struct Offscreen(pub Rc<Canvas>);

unsafe impl Trace for Offscreen {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of an `ImageBitmapRenderingContext`.
struct Transferring {
    /// The canvas.
    canvas: Rc<Canvas>,
    /// The object of the canvas.
    owner: Obj,
}

unsafe impl Trace for Transferring {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
    }
}

/// Returns the size the attributes of a canvas give it.
fn size_of(node: NodeRef) -> (u32, u32) {
    let side = |local, usual| {
        let value = attribute(node, local).and_then(|value| parse_integer(&value));
        let value = value.filter(|value| (0..=i64::from(i32::MAX)).contains(value));
        value.map_or(usual, |value| value as u32)
    };
    (side(name::width, 300), side(name::height, 150))
}

/// Returns the canvas of an element.
pub fn element_canvas(web: &Web, node: NodeRef) -> Rc<Canvas> {
    let own = web.info(node);
    let mut canvas = own.canvas.borrow_mut();
    let canvas = canvas.get_or_insert_with(|| {
        let (width, height) = size_of(node);
        Rc::new(Canvas::new(width, height))
    });
    canvas.clone()
}

impl Web {
    /// Returns the canvas an object stands for.
    pub fn canvas_of(&self, object: Obj) -> Option<Rc<Canvas>> {
        if let Some(offscreen) = data::<Offscreen>(&object) {
            return Some(offscreen.0.clone());
        }
        let node = self
            .as_node(object.into())
            .filter(|node| node.is_html(name::canvas))?;
        Some(element_canvas(self, node))
    }

    /// Follows a change of the size of a canvas.
    pub fn canvas_resized(&self, node: NodeRef) {
        let known = crate::info::info(node).and_then(|info| info.canvas.borrow().clone());
        if let Some(canvas) = known
            && !canvas.is_given.get()
        {
            let (width, height) = size_of(node);
            canvas.reset(width, height);
        }
    }

    /// Makes an `OffscreenCanvas`.
    pub fn new_offscreen(&self, canvas: Rc<Canvas>) -> Obj {
        self.new_platform(Interface::named("OffscreenCanvas"), Offscreen(canvas))
    }
}

/// Returns what draws on a canvas.
fn get_context(web: &Web, this: Obj, args: &[Value]) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    let is_element = data::<Offscreen>(&this).is_none();
    let kind = web.string(args[0]);
    let options = args[1].as_object();
    let option = |name: &str| -> Result {
        match options {
            Some(options) => web.get(options, web.key(name)),
            None => Ok(Value::UNDEFINED),
        }
    };
    let flag = |value: Value| js::vm::Vm::to_bool(value);
    let check = || {
        if !canvas.is_given.get() {
            return Ok(());
        }
        let message =
            "Cannot get context from a canvas that has transferred its control to offscreen.";
        Err(web.fail_dom("InvalidStateError", message))
    };
    match kind.as_str() {
        "2d" => {
            let alpha = option("alpha")?;
            let color_type = option("colorType")?;
            let space = option("colorSpace")?;
            let settings = crate::drawing::Settings {
                has_alpha: alpha.is_undefined() || flag(alpha),
                is_wide: read_choice(web, space, &["srgb", "display-p3"])? == 1,
                is_deep: read_choice(web, color_type, &["unorm8", "float16"])? == 1,
                is_hasty: flag(option("desynchronized")?),
                is_read: flag(option("willReadFrequently")?),
            };
            check()?;
            if let Some(known) = canvas.context.get() {
                let is_same = data::<Context>(&known).is_some();
                return Ok(if is_same { known.into() } else { Value::NULL });
            }
            canvas.is_opaque.set(!settings.has_alpha);
            canvas.replace(None);
            let interface = if is_element {
                Interface::named("CanvasRenderingContext2D")
            } else {
                Interface::named("OffscreenCanvasRenderingContext2D")
            };
            let context = Context::new(canvas.clone(), this, settings);
            let made = web.new_platform(interface, context);
            canvas.context.set(Some(made));
            Ok(made.into())
        }
        "bitmaprenderer" => {
            flag(option("alpha")?);
            check()?;
            if let Some(known) = canvas.context.get() {
                let is_same = data::<Transferring>(&known).is_some();
                return Ok(if is_same { known.into() } else { Value::NULL });
            }
            let made = Transferring {
                canvas: canvas.clone(),
                owner: this,
            };
            let made = web.new_platform(Interface::named("ImageBitmapRenderingContext"), made);
            canvas.context.set(Some(made));
            Ok(made.into())
        }
        "webgl" | "experimental-webgl" | "webgl2" => {
            let usual = |value: Value, usual: bool| {
                if value.is_undefined() {
                    usual
                } else {
                    flag(value)
                }
            };
            let is_modern = kind == "webgl2";
            let alpha = usual(option("alpha")?, true);
            let antialias = usual(option("antialias")?, true);
            let depth = usual(option("depth")?, true);
            let is_hasty = flag(option("desynchronized")?);
            let needs_card = flag(option("failIfMajorPerformanceCaveat")?);
            let power = read_choice(web, option("powerPreference")?, POWERS)?;
            let is_multiplied = usual(option("premultipliedAlpha")?, true);
            let is_kept = flag(option("preserveDrawingBuffer")?);
            let stencil = flag(option("stencil")?);
            check()?;
            if let Some(known) = canvas.context.get() {
                let is_same = crate::webgl::is_version(known, is_modern);
                return Ok(if is_same { known.into() } else { Value::NULL });
            }
            let wishes = Wishes {
                settings: gl::Settings {
                    is_modern,
                    alpha,
                    depth,
                    stencil,
                    antialias,
                    is_multiplied,
                    is_kept,
                },
                is_hasty,
                power,
                needs_card,
            };
            let Some(made) = crate::webgl::new_context(web, &canvas, this, wishes) else {
                return Ok(Value::NULL);
            };
            canvas.replace(None);
            canvas.context.set(Some(made));
            Ok(made.into())
        }
        _ => Ok(Value::NULL),
    }
}

/// Returns the place of a word an option can be, the first if it is missing.
fn read_choice(web: &Web, value: Value, known: &[&str]) -> Result<usize> {
    if value.is_undefined() {
        return Ok(0);
    }
    let text = web.to_str(value)?.to_string();
    known.iter().position(|word| *word == text).ok_or_else(|| {
        let message = format!("The provided value '{text}' is not a valid enum value.");
        web.fail(js::vm::ErrorKind::Type, &message)
    })
}

/// The pixels of a canvas that are to be written.
struct Written {
    /// The pixels.
    surface: Arc<Surface>,
    /// The same as they were drawn, if their colors are not multiplied by
    /// alpha.
    plain: Option<Arc<Vec<[u8; 4]>>>,
}

impl Written {
    /// Takes those of a canvas.
    fn of(canvas: &Canvas) -> Written {
        Written {
            surface: canvas.snapshot(),
            plain: canvas.plain(),
        }
    }

    /// Returns them without alpha in the colors.
    fn bitmap(&self) -> image::Bitmap {
        match &self.plain {
            Some(plain) => image::Bitmap {
                width: self.surface.width,
                height: self.surface.height,
                pixels: plain.to_vec(),
            },
            None => self.surface.to_bitmap(),
        }
    }
}

/// Writes pixels in a format. Returns them with the type.
fn write(own: &Written, kind: &str, quality: Value) -> (Vec<u8>, &'static str) {
    let surface = &own.surface;
    let quality = quality
        .as_number()
        .filter(|quality| (0.0..=1.0).contains(quality));
    match kind.to_ascii_lowercase().as_str() {
        "image/jpeg" => {
            let mut bitmap = surface.to_bitmap();
            for (pixel, own) in bitmap.pixels.iter_mut().zip(&surface.pixels) {
                *pixel = [own[0], own[1], own[2], 255];
            }
            let quality = (quality.unwrap_or(0.92) * 100.0).round() as u8;
            (
                image::write_jpeg(&bitmap, quality, quality >= 100),
                "image/jpeg",
            )
        }
        "image/webp" => {
            let quality = quality.unwrap_or(0.8);
            let quality = (quality < 1.0).then(|| (quality * 100.0).round() as u8);
            (image::write_webp(&own.bitmap(), quality), "image/webp")
        }
        _ => (image::write_png(&own.bitmap()), "image/png"),
    }
}

/// Fails if programs may not look at the pixels of a canvas.
fn check_clean(web: &Web, canvas: &Canvas) -> Result<()> {
    if canvas.is_clean.get() {
        return Ok(());
    }
    Err(web.fail_dom("SecurityError", "Tainted canvases may not be exported."))
}

/// Fails while layers are open on a canvas, whose pixels may not be used then.
///
/// # Errors
///
/// Fails with an `InvalidStateError` if a layer is open.
pub fn check_layers(web: &Web, canvas: &Canvas) -> Result<()> {
    let is_open = canvas
        .context
        .get()
        .is_some_and(|object| data::<Context>(&object).is_some_and(Context::has_layers));
    if !is_open {
        return Ok(());
    }
    Err(web.fail_dom("InvalidStateError", "Layers are open on the canvas."))
}

/// Returns the pixels as an address.
fn to_data_url(web: &Web, this: Obj, args: &[Value]) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    check_clean(web, &canvas)?;
    check_layers(web, &canvas)?;
    if canvas.is_hollow() {
        return Ok(web.text("data:,"));
    }
    let (bytes, kind) = write(&Written::of(&canvas), &web.string(args[0]), args[1]);
    let text = crate::coding::to_base64(&bytes);
    Ok(web.text(&format!("data:{kind};base64,{text}")))
}

/// Hands the pixels over as a `Blob`.
fn to_blob(web: &Web, this: Obj, args: &[Value]) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    check_clean(web, &canvas)?;
    check_layers(web, &canvas)?;
    let surface = (!canvas.is_hollow()).then(|| Written::of(&canvas));
    let kind = web.string(args[1]);
    let quality = args[2];
    let callback = args[0].as_object().expect("it was converted");
    let held = vec![web.realm().global.erase(), callback.erase()];
    web.queue_task(held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let callback: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let blob = surface.map(|surface| write(&surface, &kind, quality));
        let realm = web.scope_of(global).map(crate::web::Scope::realm);
        let made = match (blob, realm) {
            (Some((bytes, kind)), Some(realm)) => {
                web.in_realm(realm, || web.new_blob(Blob::new(bytes, kind)).into())
            }
            _ => Value::NULL,
        };
        web.invoke(callback.into(), Value::UNDEFINED, &[made]);
    });
    Ok(Value::UNDEFINED)
}

/// Returns a promise of a `Blob` with the pixels.
fn convert_to_blob(web: &Web, this: Obj, args: &[Value]) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    if canvas.is_given.get() {
        let message = "The canvas was given away.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    check_clean(web, &canvas)?;
    check_layers(web, &canvas)?;
    if canvas.is_hollow() {
        let message = "The size of the canvas is zero.";
        return Err(web.fail_dom("IndexSizeError", message));
    }
    let kind = web.string_field(args[0], "type").unwrap_or_default();
    let quality = web.field(args[0], "quality");
    let (bytes, kind) = write(&Written::of(&canvas), &kind, quality);
    Ok(web.new_blob(Blob::new(bytes, kind)).into())
}

/// Takes the pixels of an `OffscreenCanvas` away as an `ImageBitmap`.
fn to_bitmap(web: &Web, this: Obj, _: &[Value]) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    if canvas.is_given.get() || canvas.context.get().is_none() {
        let message = "Cannot transfer an ImageBitmap from an OffscreenCanvas with no context.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    check_layers(web, &canvas)?;
    let surface = match canvas.drawing() {
        Some(drawing) => drawing.take(),
        None => canvas.snapshot(),
    };
    canvas.replace(None);
    Ok(web.new_image_bitmap(surface, canvas.is_clean.get()).into())
}

/// Lets an `OffscreenCanvas` draw on an element.
fn transfer_control(web: &Web, this: Obj, _: &[Value]) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    if canvas.is_given.get() || canvas.context.get().is_some() {
        let message = "Cannot transfer control from a canvas that has a rendering context.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    canvas.is_given.set(true);
    let (width, height) = canvas.size();
    let made = Canvas::linked(width, height, Some(canvas.share()));
    Ok(web.new_offscreen(Rc::new(made)).into())
}

/// Shows the pixels of an `ImageBitmap` on a canvas, or nothing.
fn transfer_bitmap(web: &Web, this: Obj, args: &[Value]) -> Result {
    let context = data::<Transferring>(&this).expect("the interface was checked");
    let bitmap = args[0].as_object();
    let Some(bitmap) = bitmap.as_ref().and_then(data::<BitmapData>) else {
        context.canvas.replace(None);
        return Ok(Value::UNDEFINED);
    };
    let Some(surface) = bitmap.surface.borrow_mut().take() else {
        let message = "The input ImageBitmap has been detached";
        return Err(web.fail_dom("InvalidStateError", message));
    };
    context.canvas.is_clean.set(bitmap.is_clean.get());
    context.canvas.replace(Some(surface));
    Ok(Value::UNDEFINED)
}

/// Changes a side of a canvas element.
fn set_side(web: &Web, this: Obj, value: Value, local: dom::Atom, usual: u32) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    if canvas.is_given.get() {
        let message = "Cannot resize canvas after call to transferControlToOffscreen().";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let number = value.as_number().unwrap_or(0.0);
    let number = if number > f64::from(i32::MAX) {
        f64::from(usual)
    } else {
        number
    };
    web.set_attribute(web.node(this), local, &number.to_string());
    Ok(Value::UNDEFINED)
}

/// Changes a side of an `OffscreenCanvas`.
fn set_offscreen_side(
    web: &Web,
    this: Obj,
    change: impl FnOnce((u32, u32)) -> (u32, u32),
) -> Result {
    let canvas = web.canvas_of(this).expect("the interface was checked");
    let (width, height) = change(canvas.size());
    canvas.reset(width, height);
    Ok(Value::UNDEFINED)
}

/// Returns a number as a side of a canvas.
fn side(value: Value) -> u32 {
    value.as_number().unwrap_or(0.0) as u32
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "HTMLCanvasElement",
        &[
            both(
                "width",
                |web, this, _| Ok(size_of(web.node(this)).0.into()),
                |web, this, args| set_side(web, this, args[0], name::width, 300),
            ),
            both(
                "height",
                |web, this, _| Ok(size_of(web.node(this)).1.into()),
                |web, this, args| set_side(web, this, args[0], name::height, 150),
            ),
            call("toDataURL", to_data_url),
            call("toBlob", to_blob),
            call("transferControlToOffscreen", transfer_control),
        ],
    ),
    (
        "HTMLCanvasElement OffscreenCanvas",
        &[call("getContext", get_context)],
    ),
    (
        "OffscreenCanvas",
        &[
            call(NEW, |web, proto, args| {
                let canvas = Rc::new(Canvas::new(side(args[0]), side(args[1])));
                let interface = Interface::named("OffscreenCanvas");
                let made = web.new_platform_with(proto, interface, Offscreen(canvas));
                Ok(made.into())
            }),
            both(
                "width",
                |web, this, _| Ok(web.canvas_of(this).map_or(0, |own| own.size().0).into()),
                |web, this, args| {
                    let width = side(args[0]);
                    set_offscreen_side(web, this, |size| (width, size.1))
                },
            ),
            both(
                "height",
                |web, this, _| Ok(web.canvas_of(this).map_or(0, |own| own.size().1).into()),
                |web, this, args| {
                    let height = side(args[0]);
                    set_offscreen_side(web, this, |size| (size.0, height))
                },
            ),
            call("transferToImageBitmap", to_bitmap),
            call("convertToBlob", convert_to_blob),
        ],
    ),
    (
        "ImageBitmapRenderingContext",
        &[
            call("canvas", |_, this, _| {
                let context = data::<Transferring>(&this).expect("the interface was checked");
                Ok(context.owner.into())
            }),
            call("transferFromImageBitmap", transfer_bitmap),
        ],
    ),
];
