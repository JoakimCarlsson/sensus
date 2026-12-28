//! Drawing on canvases with WebGL.

mod members;
mod values;

pub use members::CLASSES;

use crate::canvas::Canvas;
use crate::event::{dispatch, flag, new_event};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use gl::extension::Extension;
use gl::names::{CONTEXT_LOST_WEBGL, INVALID_OPERATION, NO_ERROR};
use gl::object::Object;
use js::object::Obj;
use js::value::{Result, Value};
use paint::Surface;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// After this many errors a context keeps quiet about others.
const MOST_NOTES: u32 = 256;

/// What a program asked for with `getContext`.
#[derive(Clone, Copy)]
pub struct Wishes {
    /// What the context needs.
    pub settings: gl::Settings,
    /// Whether pixels are to be shown without delay.
    pub is_hasty: bool,
    /// Which graphics card is to be used: the place of a word in [`POWERS`].
    pub power: usize,
    /// Whether there has to be a graphics card.
    pub needs_card: bool,
}

/// What `powerPreference` can be.
pub const POWERS: &[&str] = &["default", "low-power", "high-performance"];

/// What draws on a canvas.
pub struct Drawing {
    /// The canvas.
    canvas: Rc<Canvas>,
    /// What draws.
    gl: RefCell<gl::Context>,
    /// What was asked for.
    wishes: Wishes,
    /// Whether the context was lost.
    is_lost: Cell<bool>,
    /// Whether a program may get it back.
    is_restorable: Cell<bool>,
    /// The errors since it was lost.
    errors: RefCell<Vec<u32>>,
    /// Whether it waits for the next picture of the page.
    is_waiting: Cell<bool>,
    /// How often a program worked with it after it had drawn.
    pub changes: Cell<u32>,
    /// How many errors the console was told about.
    notes: Cell<u32>,
}

impl Drawing {
    /// Makes a surface of pixels.
    fn surface(&self, gl: &gl::Context, pixels: Arc<Vec<[u8; 4]>>) -> Arc<Surface> {
        let [width, height] = gl.size();
        Arc::new(Surface {
            width,
            height,
            pixels: Arc::unwrap_or_clone(pixels),
            record: None,
        })
    }

    /// Returns the pixels as programs see them.
    pub fn picture(&self) -> Arc<Surface> {
        let mut gl = self.gl.borrow_mut();
        let pixels = gl.picture();
        self.surface(&gl, pixels)
    }

    /// Returns the pixels as the page shows them.
    pub fn shown(&self) -> Arc<Surface> {
        let mut gl = self.gl.borrow_mut();
        let pixels = gl.shown();
        self.surface(&gl, pixels)
    }

    /// Returns the pixels as they were drawn, if their colors are not
    /// multiplied by alpha.
    pub fn plain(&self) -> Option<Arc<Vec<[u8; 4]>>> {
        self.gl.borrow_mut().plain()
    }

    /// Follows the size of the canvas.
    pub fn resize(&self, width: u32, height: u32) {
        self.gl.borrow_mut().resize([width, height]);
    }

    /// Takes the pixels away.
    pub fn take(&self) -> Arc<Surface> {
        let surface = self.picture();
        self.gl.borrow_mut().renew();
        surface
    }

    /// Notes an error while the context is lost.
    fn fail(&self, error: u32) {
        if self.is_lost.get() {
            let mut errors = self.errors.borrow_mut();
            if !errors.contains(&error) {
                errors.push(error);
            }
        } else {
            let why = "loseContext: the context is not lost";
            self.gl.borrow_mut().fail(error, why);
        }
    }
}

/// The data of a `WebGLRenderingContext` or `WebGL2RenderingContext`.
struct ContextData {
    /// What draws.
    drawing: Rc<Drawing>,
    /// The object of the canvas.
    owner: Obj,
    /// The extensions in use, by name.
    extensions: RefCell<Vec<(&'static str, Obj)>>,
    /// The names of the color spaces of the drawing buffer and of textures.
    spaces: [Cell<&'static str>; 2],
}

unsafe impl Trace for ContextData {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
        for (_, extension) in &*self.extensions.borrow() {
            extension.trace(marker);
        }
        self.drawing
            .gl
            .borrow()
            .visit(&mut |face| mark(marker, face));
    }
}

/// Marks the object with an address.
fn mark(marker: &mut Marker, face: usize) {
    marker.mark(unsafe { object_at(face) });
}

/// Returns the object with an address.
///
/// # Safety
///
/// It must come from [`wrap_as`], and the object must be alive.
unsafe fn object_at(face: usize) -> Obj {
    unsafe { Gc::from_ptr(face as *mut js::object::Object) }
}

/// The data of an extension.
struct ExtensionData {
    /// The object of the context.
    context: Obj,
    /// Which one it is.
    extension: Extension,
    /// Whether the context was lost since it was made.
    is_over: Cell<bool>,
}

unsafe impl Trace for ExtensionData {
    fn trace(&self, marker: &mut Marker) {
        self.context.trace(marker);
    }
}

/// The data of a `WebGLObject`.
struct Own<T: Object>(Rc<T>);

unsafe impl<T: Object + 'static> Trace for Own<T> {
    fn trace(&self, marker: &mut Marker) {
        self.0.visit(&mut |face| mark(marker, face));
    }
}

impl<T: Object> Drop for Own<T> {
    fn drop(&mut self) {
        self.0.tag().face.set(0);
    }
}

/// The data of a `WebGLUniformLocation`.
struct LocationData(gl::Location);

unsafe impl Trace for LocationData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `WebGLActiveInfo`.
struct ActiveData(gl::Active);

unsafe impl Trace for ActiveData {
    fn trace(&self, _: &mut Marker) {}
}

/// The data of a `WebGLShaderPrecisionFormat`: the lowest and highest exponent
/// and the bits.
struct PrecisionData([i32; 3]);

unsafe impl Trace for PrecisionData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns what draws on a canvas with an object, if that is WebGL.
pub fn drawing_of(object: &Obj) -> Option<Rc<Drawing>> {
    data::<ContextData>(object).map(|own| own.drawing.clone())
}

/// Returns the object of a context for that or one of its extensions, or
/// nothing if the extension does not belong to it anymore.
fn context_of(this: Obj) -> Option<Obj> {
    match data::<ExtensionData>(&this) {
        Some(own) => (!own.is_over.get()).then_some(own.context),
        None => Some(this),
    }
}

/// Runs a function with what draws. Returns nothing if the context was lost.
fn with<R>(web: &Web, this: Obj, work: impl FnOnce(&mut gl::Context) -> R) -> Option<R> {
    let context = context_of(this)?;
    let own = &data::<ContextData>(&context)?.drawing;
    if own.is_lost.get() {
        return None;
    }
    let mut gl = own.gl.borrow_mut();
    gl.set_turn(web.turn.get());
    let result = work(&mut gl);
    let notes = gl.take_notes();
    let is_changed = gl.is_changed();
    drop(gl);
    if is_changed {
        own.changes.set(own.changes.get().wrapping_add(1));
    }
    if is_changed && !own.is_waiting.replace(true) {
        web.roots.drawings.borrow_mut().push(context);
        web.want_frame();
    }
    if !notes.is_empty() {
        tell(web, own, &notes);
    }
    Some(result)
}

/// Tells the console what went wrong.
#[cold]
fn tell(web: &Web, own: &Drawing, notes: &[String]) {
    for note in notes {
        let count = own.notes.get() + 1;
        own.notes.set(count);
        if count <= MOST_NOTES {
            let _ = crate::console::warn(web, note);
        }
        if count == MOST_NOTES {
            let last = "WebGL: too many errors, no more errors will be reported to the console \
                        for this context.";
            let _ = crate::console::warn(web, last);
        }
    }
}

/// Returns the object that stands for one of a context, which is made at the
/// first time.
fn wrap_as<T: Object + 'static>(web: &Web, object: &Rc<T>, interface: Interface) -> Value {
    let face = object.tag().face.get();
    if face != 0 {
        return unsafe { object_at(face) }.into();
    }
    let made = web.new_platform(interface, Own(object.clone()));
    object.tag().face.set(made.as_ptr() as usize);
    made.into()
}

/// Makes a context for a canvas. Returns nothing if there can be none, which
/// the canvas is told about.
pub fn new_context(web: &Web, canvas: &Rc<Canvas>, owner: Obj, wishes: Wishes) -> Option<Obj> {
    if wishes.needs_card {
        let why = "Failed to create a WebGL context: failIfMajorPerformanceCaveat is set and \
                   there is no graphics card.";
        let fields = [("statusMessage", web.text(why))];
        send(web, owner, "webglcontextcreationerror", &fields);
        return None;
    }
    let (width, height) = canvas.size();
    let drawing = Drawing {
        canvas: canvas.clone(),
        gl: RefCell::new(gl::Context::new(wishes.settings, [width, height])),
        wishes,
        is_lost: Cell::new(false),
        is_restorable: Cell::new(false),
        errors: RefCell::default(),
        is_waiting: Cell::new(false),
        changes: Cell::new(0),
        notes: Cell::new(0),
    };
    let made = ContextData {
        drawing: Rc::new(drawing),
        owner,
        extensions: RefCell::default(),
        spaces: [Cell::new("srgb"), Cell::new("srgb")],
    };
    let interface = if wishes.settings.is_modern {
        Interface::named("WebGL2RenderingContext")
    } else {
        Interface::named("WebGLRenderingContext")
    };
    Some(web.new_platform(interface, made))
}

/// Reports whether an object is a context of a version of WebGL.
pub fn is_version(object: Obj, is_modern: bool) -> bool {
    data::<ContextData>(&object)
        .is_some_and(|own| own.drawing.wishes.settings.is_modern == is_modern)
}

/// Tells a canvas about its context. Returns whether nobody stopped what would
/// happen.
fn send(web: &Web, canvas: Obj, kind: &str, fields: &[(&str, Value)]) -> bool {
    let interface = Interface::named("WebGLContextEvent");
    let made = new_event(web, interface, kind, flag::CANCELABLE, fields);
    dispatch(web, canvas, made)
}

/// Runs a function with a context in a task of its own.
fn later(web: &Web, context: Obj, work: impl FnOnce(&Web, &ContextData) + 'static) {
    let held = vec![web.realm().global.erase(), context.erase()];
    web.queue_task(held, move |web, held| {
        let global: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let context: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let Some(scope) = web.scope_of(global) else {
            return;
        };
        web.enter(scope.realm(), || {
            if let Some(own) = data::<ContextData>(&context) {
                work(web, own);
            }
            Ok(())
        });
    });
}

/// `loseContext`
fn lose(web: &Web, this: Obj, _: &[Value]) -> Result {
    let Some(context) = data::<ExtensionData>(&this).map(|own| own.context) else {
        return Ok(Value::UNDEFINED);
    };
    let own = data::<ContextData>(&context).expect("it is a context");
    let drawing = &own.drawing;
    if drawing.is_lost.get() {
        drawing.fail(INVALID_OPERATION);
        return Ok(Value::UNDEFINED);
    }
    drawing.is_lost.set(true);
    drawing.is_restorable.set(false);
    *drawing.errors.borrow_mut() = vec![CONTEXT_LOST_WEBGL];
    own.extensions.borrow_mut().retain(|(_, extension)| {
        let Some(own) = data::<ExtensionData>(extension) else {
            return false;
        };
        let stays = own.extension == Extension::LoseContext;
        own.is_over.set(!stays);
        stays
    });
    let [width, height] = drawing.gl.borrow().size();
    *drawing.gl.borrow_mut() = gl::Context::new(drawing.wishes.settings, [width, height]);
    later(web, context, |web, own| {
        let is_wanted = !send(web, own.owner, "webglcontextlost", &[]);
        own.drawing.is_restorable.set(is_wanted);
    });
    Ok(Value::UNDEFINED)
}

/// `restoreContext`
fn restore(web: &Web, this: Obj, _: &[Value]) -> Result {
    let Some(context) = data::<ExtensionData>(&this).map(|own| own.context) else {
        return Ok(Value::UNDEFINED);
    };
    let own = data::<ContextData>(&context).expect("it is a context");
    if !own.drawing.is_lost.get() || !own.drawing.is_restorable.get() {
        own.drawing.fail(INVALID_OPERATION);
        return Ok(Value::UNDEFINED);
    }
    later(web, context, |web, own| {
        if own.drawing.is_lost.replace(false) {
            own.drawing.errors.borrow_mut().clear();
            let (width, height) = own.drawing.canvas.size();
            own.drawing.resize(width, height);
            send(web, own.owner, "webglcontextrestored", &[]);
        }
    });
    Ok(Value::UNDEFINED)
}

/// `getError`
fn take_error(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = data::<ContextData>(&this).expect("the interface was checked");
    if own.drawing.is_lost.get() {
        let mut errors = own.drawing.errors.borrow_mut();
        let error = if errors.is_empty() {
            NO_ERROR
        } else {
            errors.remove(0)
        };
        return Ok(error.into());
    }
    let error = with(web, this, gl::Context::take_error);
    Ok(error.unwrap_or(NO_ERROR).into())
}

/// `getExtension`
fn get_extension(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[0]);
    let Some(Some((name, extension))) = with(web, this, |gl| gl.extend(&name)) else {
        return Ok(Value::NULL);
    };
    let own = data::<ContextData>(&this).expect("the interface was checked");
    let known = own.extensions.borrow();
    if let Some((_, object)) = known.iter().find(|(own, _)| *own == name) {
        return Ok((*object).into());
    }
    drop(known);
    let made = match Interface::find(name.as_bytes()) {
        Some(interface) => web.new_platform(
            interface,
            ExtensionData {
                context: this,
                extension,
                is_over: Cell::new(false),
            },
        ),
        None => {
            let mirror = gl::names::MIRROR_CLAMP_TO_EDGE_EXT;
            web.object_with(&[("MIRROR_CLAMP_TO_EDGE_EXT", mirror.into())])
        }
    };
    own.extensions.borrow_mut().push((name, made));
    Ok(made.into())
}

impl Web {
    /// Reports whether people can see the canvas of a context.
    fn is_visible(&self, own: &ContextData) -> bool {
        match self.as_node(own.owner.into()) {
            Some(node) => crate::node::is_connected(node) && self.is_rendered(node),
            None => own.drawing.canvas.link().is_some(),
        }
    }

    /// Shows what was drawn since the last picture of the page.
    pub fn present_drawings(&self) {
        if self.roots.drawings.borrow().is_empty() {
            return;
        }
        for context in self.roots.drawings.take() {
            let Some(data) = data::<ContextData>(&context) else {
                continue;
            };
            let own = &data.drawing;
            own.is_waiting.set(false);
            if !own.is_lost.get() && own.gl.borrow().is_changed() && self.is_visible(data) {
                own.canvas.show_on_link(|| own.shown());
                own.gl.borrow_mut().present();
            }
        }
    }
}
