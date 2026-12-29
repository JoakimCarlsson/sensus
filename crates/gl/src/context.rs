//! The state of a context: what is switched on, what is bound and what can be
//! asked about it.

use crate::blend::Blending;
use crate::extension::Extension;
use crate::format;
use crate::geometry::Vertices;
use crate::image::{Image, MOST_SAMPLES};
use crate::limit;
use crate::names::*;
use crate::object::{
    ATTRIBUTES, Attachment, Attachments, Buffer, COLORS, Feedback, Framebuffer, Object, Program,
    Query, Range, Renderbuffer, STREAMS, Sampler, Shader, Sync, Tag, Texture, VertexArray, visit,
};
use crate::pass::Pass;
use crate::raster::{Clear, Job, Stencil};
use crate::shader::{self, Scratch};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The longest side of images.
pub const MOST_SIDE: u32 = 8192;
/// The longest side of blocks, and the most layers.
pub const MOST_DEPTH: u32 = 2048;
/// How many textures shaders of both kinds can use.
pub const UNITS: usize = 64;
/// How many numbered places for blocks of uniforms there are.
pub const BLOCKS: usize = 72;
/// The most vectors of uniforms a shader has.
const VECTORS: i32 = 4096;
/// The most vectors that go from vertices to pixels.
const VARYINGS: i32 = 31;

/// What a context was asked for with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Whether it is one of WebGL 2.
    pub is_modern: bool,
    /// Whether pixels can be transparent.
    pub alpha: bool,
    /// Whether there are depths.
    pub depth: bool,
    /// Whether there are stencils.
    pub stencil: bool,
    /// Whether edges are smooth.
    pub antialias: bool,
    /// Whether colors are multiplied by alpha.
    pub is_multiplied: bool,
    /// Whether the picture stays after it was shown.
    pub is_kept: bool,
}

/// What a question about a context gives.
#[derive(Clone, Debug)]
pub enum Answer {
    /// Nothing.
    Null,
    /// A truth value.
    Bool(bool),
    /// Several of them.
    Bools(Vec<bool>),
    /// A number.
    Number(f64),
    /// An `Int32Array`.
    Ints(Vec<i32>),
    /// A `Uint32Array`.
    Uints(Vec<u32>),
    /// A `Float32Array`.
    Floats(Vec<f32>),
    /// An array of numbers.
    List(Vec<f64>),
    /// Text.
    Text(String),
    /// An object.
    Object(Handle),
}

impl From<bool> for Answer {
    fn from(value: bool) -> Answer {
        Answer::Bool(value)
    }
}

impl From<i32> for Answer {
    fn from(value: i32) -> Answer {
        Answer::Number(value.into())
    }
}

impl From<u32> for Answer {
    fn from(value: u32) -> Answer {
        Answer::Number(value.into())
    }
}

impl From<f32> for Answer {
    fn from(value: f32) -> Answer {
        Answer::Number(value.into())
    }
}

/// An object of any kind.
#[derive(Clone, Debug)]
pub enum Handle {
    /// A buffer.
    Buffer(Rc<Buffer>),
    /// A framebuffer.
    Framebuffer(Rc<Framebuffer>),
    /// A program.
    Program(Rc<Program>),
    /// A query.
    Query(Rc<Query>),
    /// A renderbuffer.
    Renderbuffer(Rc<Renderbuffer>),
    /// A sampler.
    Sampler(Rc<Sampler>),
    /// A shader.
    Shader(Rc<Shader>),
    /// A sync object.
    Sync(Rc<Sync>),
    /// A texture.
    Texture(Rc<Texture>),
    /// A transform feedback.
    Feedback(Rc<Feedback>),
    /// A vertex array.
    VertexArray(Rc<VertexArray>),
}

/// Implements conversions to answers for objects that may not be there.
macro_rules! handles {
    ($($name:ident)*) => {
        $(impl From<&Option<Rc<$name>>> for Answer {
            fn from(value: &Option<Rc<$name>>) -> Answer {
                match value {
                    Some(value) => Answer::Object(Handle::$name(value.clone())),
                    None => Answer::Null,
                }
            }
        })*
    };
}

handles!(Buffer Framebuffer Program Query Renderbuffer Sampler Shader Texture);

/// How the numbers of programs lie in memory.
#[derive(Clone, Copy, Debug)]
pub struct Packing {
    /// What the start of rows is a multiple of.
    pub alignment: u32,
    /// Texels from a row to the next, or 0.
    pub row_length: u32,
    /// Rows from a plane to the next, or 0.
    pub image_height: u32,
    /// Texels, rows and planes that are left out at the start.
    pub skips: [u32; 3],
}

impl Default for Packing {
    fn default() -> Packing {
        Packing {
            alignment: 4,
            row_length: 0,
            image_height: 0,
            skips: [0; 3],
        }
    }
}

/// How pictures of the page are turned into textures.
#[derive(Clone, Copy, Debug)]
pub struct Unpacking {
    /// Whether the last row comes first.
    pub is_flipped: bool,
    /// Whether colors are multiplied by alpha.
    pub multiplies: bool,
    /// Whether colors are converted.
    pub conversion: u32,
}

/// What is bound to a texture unit.
#[derive(Clone, Debug, Default)]
pub struct Bound {
    /// The textures: planes, cubes, blocks and stacks.
    pub textures: [Option<Rc<Texture>>; 4],
    /// The sampler.
    pub sampler: Option<Rc<Sampler>>,
}

/// Returns the place of a kind of texture in [`Bound::textures`].
pub fn texture_place(target: u32) -> Option<usize> {
    let targets = [TEXTURE_2D, TEXTURE_CUBE_MAP, TEXTURE_3D, TEXTURE_2D_ARRAY];
    targets.iter().position(|known| *known == target)
}

/// The value of an attribute without a buffer.
#[derive(Clone, Copy, Debug)]
pub struct Constant {
    /// The numbers, fractions as the bits of `f32`.
    pub words: [u32; 4],
    /// `FLOAT`, `INT` or `UNSIGNED_INT`.
    pub kind: u32,
}

/// What can be switched on and off.
#[derive(Clone, Copy, Debug, Default)]
pub struct Switches {
    /// Colors are mixed, for each picture.
    pub blend: [bool; COLORS],
    /// Triangles seen from one side are left out.
    pub cull: bool,
    /// Depths are compared.
    pub depth: bool,
    /// Rounding differs from pixel to pixel.
    pub dither: bool,
    /// Depths of triangles are moved.
    pub offset: bool,
    /// Alpha chooses samples.
    pub alpha_coverage: bool,
    /// A share of the samples changes.
    pub coverage: bool,
    /// Only a rectangle changes.
    pub scissor: bool,
    /// Stencils are compared.
    pub stencil: bool,
    /// Nothing is drawn.
    pub discard: bool,
}

/// A context.
pub struct Context {
    /// Its number, which its objects know.
    id: u64,
    /// What it was asked for with.
    pub settings: Settings,
    /// The format of the colors of the drawing buffer.
    pub(crate) format: u32,
    /// Whether it is one of WebGL 2.
    pub(crate) is_modern: bool,
    /// The extensions programs asked for, as bits.
    pub(crate) extensions: u64,
    /// The errors programs were not told yet.
    errors: Vec<u32>,
    /// What went wrong, for people.
    notes: Vec<String>,
    /// What is switched on.
    pub(crate) on: Switches,
    /// How colors are mixed, for each picture.
    pub(crate) blending: [Blending; COLORS],
    /// The color factors can name.
    pub(crate) blend_color: [f32; 4],
    /// The parts of colors that change, for each picture.
    pub(crate) color_mask: [u8; COLORS],
    /// The color pictures are cleared to.
    pub(crate) clear_color: [f32; 4],
    /// The depth they are cleared to.
    pub(crate) clear_depth: f32,
    /// The stencil they are cleared to.
    pub(crate) clear_stencil: i32,
    /// Which side of triangles is left out.
    pub(crate) cull_face: u32,
    /// Which way the corners of triangles seen from the front go.
    pub(crate) front_face: u32,
    /// How depths are compared.
    pub(crate) depth_func: u32,
    /// Whether depths are written.
    pub(crate) depth_mask: bool,
    /// The nearest and farthest depth.
    pub(crate) depth_range: [f32; 2],
    /// How far depths of triangles are moved.
    pub(crate) polygon_offset: [f32; 2],
    /// What happens to stencils on the front and the back.
    pub(crate) stencil: [Stencil; 2],
    /// The share of samples that change.
    pub(crate) coverage: (f32, bool),
    /// The place of the picture.
    pub(crate) viewport: [i32; 4],
    /// The rectangle that changes.
    pub(crate) scissor: [i32; 4],
    /// The width of lines, which does not matter.
    line_width: f32,
    /// How levels are made and how changes are taken, which does not matter.
    hints: [u32; 2],
    /// How memory that is read lies.
    pub(crate) unpack: Packing,
    /// How memory that is written lies.
    pub(crate) pack: Packing,
    /// How pictures of the page are read.
    pub unpacking: Unpacking,
    /// The unit that is changed.
    pub(crate) active: usize,
    /// The textures.
    pub(crate) units: Vec<Bound>,
    /// Buffers by what they are for.
    pub(crate) buffers: HashMap<u32, Rc<Buffer>>,
    /// The numbered places for blocks of uniforms.
    pub(crate) blocks: Vec<Range>,
    /// The vertex array.
    pub(crate) vertices: Rc<VertexArray>,
    /// The one that is there if none is bound.
    own_vertices: Rc<VertexArray>,
    /// The values of attributes without buffers.
    pub(crate) constants: [Constant; ATTRIBUTES],
    /// The program.
    pub(crate) program: Option<Rc<Program>>,
    /// The framebuffer that is drawn on.
    pub(crate) draws_on: Option<Rc<Framebuffer>>,
    /// The one that is read.
    pub(crate) reads_from: Option<Rc<Framebuffer>>,
    /// The drawing buffer.
    pub(crate) own: Rc<Framebuffer>,
    /// The size of the drawing buffer.
    pub(crate) size: [u32; 2],
    /// The renderbuffer.
    pub(crate) renderbuffer: Option<Rc<Renderbuffer>>,
    /// The running queries by what they ask for.
    pub(crate) queries: HashMap<u32, Rc<Query>>,
    /// The transform feedback.
    pub(crate) feedback: Rc<Feedback>,
    /// The transform feedbacks that run, bound or not.
    pub(crate) fed: Vec<Rc<Feedback>>,
    /// The one that is there if none is bound.
    own_feedback: Rc<Feedback>,
    /// What waits to be drawn.
    pub(crate) pass: Pass,
    /// The program that ran for vertices last, with its registers.
    pub(crate) scratch: Option<(Arc<shader::Program>, Scratch)>,
    /// Room for what a vertex shader gives.
    pub(crate) room: Vertices,
    /// The number of the task the program runs in.
    pub(crate) turn: u64,
    /// The number of the draw call among those made at once (`gl_DrawID`).
    pub draw_number: u32,
    /// Whether the drawing buffer has to be cleared before it is used.
    is_stale: bool,
    /// Whether it changed since it was shown.
    is_changed: bool,
    /// The picture that is shown if the drawing buffer has another one.
    front: Option<Arc<Vec<[u8; 4]>>>,
}

/// Returns a number no context had yet.
fn next_id() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(1);
    LAST.fetch_add(1, Ordering::Relaxed)
}

impl Context {
    /// Makes a context for a canvas of some size.
    pub fn new(settings: Settings, size: [u32; 2]) -> Context {
        let id = next_id();
        let size = size.map(|side| side.clamp(1, MOST_SIDE));
        let own_vertices = Rc::new(VertexArray::default());
        let own_feedback = Rc::new(Feedback::default());
        let mut made = Context {
            id,
            settings,
            is_modern: settings.is_modern,
            extensions: 0,
            errors: Vec::new(),
            notes: Vec::new(),
            on: Switches {
                dither: true,
                ..Switches::default()
            },
            blending: [Blending::default(); COLORS],
            blend_color: [0.0; 4],
            color_mask: [15; COLORS],
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            clear_stencil: 0,
            cull_face: BACK,
            front_face: CCW,
            depth_func: LESS,
            depth_mask: true,
            depth_range: [0.0, 1.0],
            polygon_offset: [0.0; 2],
            stencil: [Stencil::default(); 2],
            coverage: (1.0, false),
            viewport: [0, 0, size[0] as i32, size[1] as i32],
            scissor: [0, 0, size[0] as i32, size[1] as i32],
            line_width: 1.0,
            hints: [DONT_CARE; 2],
            unpack: Packing::default(),
            pack: Packing::default(),
            unpacking: Unpacking {
                is_flipped: false,
                multiplies: false,
                conversion: BROWSER_DEFAULT_WEBGL,
            },
            active: 0,
            units: vec![Bound::default(); UNITS],
            buffers: HashMap::new(),
            blocks: vec![Range::default(); BLOCKS],
            vertices: own_vertices.clone(),
            own_vertices,
            constants: [Constant {
                words: [0, 0, 0, format::ONE],
                kind: FLOAT,
            }; ATTRIBUTES],
            program: None,
            draws_on: None,
            reads_from: None,
            own: Rc::default(),
            format: if settings.alpha { RGBA8 } else { RGB8 },
            size: [0; 2],
            renderbuffer: None,
            queries: HashMap::new(),
            feedback: own_feedback.clone(),
            fed: Vec::new(),
            own_feedback,
            pass: Pass::default(),
            scratch: None,
            room: Vertices::default(),
            turn: 0,
            draw_number: 0,
            is_stale: true,
            is_changed: false,
            front: None,
        };
        made.resize(size);
        made
    }

    /// Gives the drawing buffer another size and clears it. The same size
    /// changes nothing.
    pub fn resize(&mut self, size: [u32; 2]) {
        let size = size.map(|side| side.clamp(1, MOST_SIDE));
        if size == self.size {
            return;
        }
        self.size = size;
        self.own = Rc::new(Framebuffer::default());
        let mut images = self.own.images.borrow_mut();
        images.colors[0] = Some(Attachment::Renderbuffer(Rc::default()));
        let deep: Rc<Renderbuffer> = Rc::default();
        if self.settings.depth {
            images.depth = Some(Attachment::Renderbuffer(deep.clone()));
        }
        if self.settings.stencil {
            images.stencil = Some(Attachment::Renderbuffer(deep));
        }
        images.outputs = vec![BACK];
        images.reads = BACK;
        drop(images);
        self.is_stale = true;
        self.is_changed = true;
        self.front = None;
    }

    /// Gives the drawing buffer another size and format, as a program asks for.
    pub fn store(&mut self, size: [u32; 2], format: u32) {
        let is_known = match format {
            RGBA8 => true,
            SRGB8_ALPHA8 => self.is_modern || self.has(Extension::Srgb),
            RGBA16F if self.is_modern => self.has(Extension::ColorBufferFloat),
            RGBA16F => self.has(Extension::ColorBufferHalfFloat),
            _ => false,
        };
        if !self.settings.alpha {
            self.fail(INVALID_OPERATION, "drawingBufferStorage: there is no alpha");
        } else if !is_known {
            self.fail(INVALID_ENUM, "drawingBufferStorage: invalid sizedFormat");
        } else if size.iter().any(|side| *side > MOST_SIDE) {
            self.fail(INVALID_VALUE, "drawingBufferStorage: size too large");
        } else {
            self.format = format;
            self.size = [0; 2];
            self.resize(size);
        }
    }

    /// Returns the format of the colors of the drawing buffer.
    pub fn format(&self) -> u32 {
        self.format
    }

    /// Returns the size of the drawing buffer.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Reports whether an extension is in use.
    pub fn has(&self, extension: Extension) -> bool {
        self.extensions >> extension as u32 & 1 != 0
    }

    /// Returns the images of the framebuffer that is drawn on, or of the
    /// drawing buffer.
    pub(crate) fn frame(&self, reads: bool) -> Rc<Framebuffer> {
        let bound = if reads {
            &self.reads_from
        } else {
            &self.draws_on
        };
        bound.as_ref().unwrap_or(&self.own).clone()
    }

    /// Gets the drawing buffer ready to be used: makes its images and clears
    /// what was shown already.
    pub(crate) fn wake(&mut self, draws: bool) {
        if draws {
            self.is_changed = true;
            self.front = None;
        }
        if !self.is_stale {
            return;
        }
        let is_new = {
            let images = self.own.images.borrow();
            let color = images.colors[0].as_ref();
            color.is_some_and(|color| color.image().is_none())
        };
        if is_new {
            self.make_images();
        } else if !draws && self.front.is_none() {
            self.front = Some(self.resolved());
        }
        self.is_stale = false;
        let known = std::mem::replace(&mut self.own.images.borrow_mut().outputs, vec![BACK]);
        let target = self.target_of(&self.own.clone());
        self.own.images.borrow_mut().outputs = known;
        let clear = Clear {
            colors: vec![Some(([0; 4], 15))],
            depth: Some(1.0),
            stencil: Some((0, 255)),
            area: [0, 0, self.size[0] as i32, self.size[1] as i32],
        };
        self.pass.add(target, Job::Clear(clear));
    }

    /// Makes the images of the drawing buffer.
    fn make_images(&self) {
        let samples = if self.settings.antialias {
            MOST_SAMPLES
        } else {
            1
        };
        let make = |name| {
            let format = format::find(name).expect("the format is known");
            let size = [self.size[0], self.size[1], 1];
            Some(Arc::new(Image::new(format, size, samples)))
        };
        let images = self.own.images.borrow();
        if let Some(Attachment::Renderbuffer(color)) = &images.colors[0] {
            *color.image.borrow_mut() = make(self.format);
        }
        let deep = images.depth.as_ref().or(images.stencil.as_ref());
        if let Some(Attachment::Renderbuffer(deep)) = deep {
            let name = match (self.settings.depth, self.settings.stencil) {
                (true, false) => DEPTH_COMPONENT24,
                (false, _) => STENCIL_INDEX8,
                _ => DEPTH24_STENCIL8,
            };
            *deep.image.borrow_mut() = make(name);
        }
    }

    /// Reports whether the colors of the drawing buffer are not multiplied by
    /// alpha.
    fn is_plain(&self) -> bool {
        self.settings.alpha && !self.settings.is_multiplied
    }

    /// Returns the pixels of the drawing buffer, multiplied by alpha and with
    /// the top row first.
    fn resolved(&mut self) -> Arc<Vec<[u8; 4]>> {
        let mut pixels = self.mixed();
        if self.is_plain() {
            for [red, green, blue, alpha] in Arc::make_mut(&mut pixels) {
                for part in [red, green, blue] {
                    *part = ((u32::from(*part) * u32::from(*alpha) + 127) / 255) as u8;
                }
            }
        }
        pixels
    }

    /// Returns the pixels programs see when they draw the canvas as they were
    /// drawn, if their colors are not multiplied by alpha.
    pub fn plain(&mut self) -> Option<Arc<Vec<[u8; 4]>>> {
        if !self.is_plain() {
            return None;
        }
        self.wake(false);
        Some(self.mixed())
    }

    /// Returns the pixels of the drawing buffer as they were drawn, with the
    /// top row first.
    fn mixed(&mut self) -> Arc<Vec<[u8; 4]>> {
        self.pass.finish();
        let images = self.own.images.borrow();
        let image = images.colors[0].as_ref().and_then(Attachment::image);
        let width = self.size[0] as usize;
        let Some(image) = image else {
            let alpha = if self.settings.alpha { 0 } else { 255 };
            let count = width * self.size[1] as usize;
            return Arc::new(vec![[0, 0, 0, alpha]; count]);
        };
        let crate::image::Texels::Bytes(grid) = &image.texels else {
            let byte = |part: u32| (f32::from_bits(part).clamp(0.0, 1.0) * 255.0).round() as u8;
            let rows = (0..self.size[1] as usize).rev();
            let places = rows.flat_map(|y| y * width..(y + 1) * width);
            return Arc::new(places.map(|at| image.resolve(at).map(byte)).collect());
        };
        let mut pixels = Vec::with_capacity(grid.first.len());
        for y in (0..self.size[1] as usize).rev() {
            let range = y * width..(y + 1) * width;
            let start = pixels.len();
            pixels.extend_from_slice(&grid.first[range.clone()]);
            let Some(mixed) = grid.is_mixed.get(range) else {
                continue;
            };
            for (x, _) in mixed.iter().enumerate().filter(|(_, mixed)| **mixed) {
                let samples = grid.samples(y * width + x);
                pixels[start + x] = std::array::from_fn(|part| {
                    let sum: u32 = samples.iter().map(|own| u32::from(own[part])).sum();
                    ((sum + 2) / 4) as u8
                });
            }
        }
        Arc::new(pixels)
    }

    /// Returns the picture the page shows, multiplied by alpha and with the top
    /// row first.
    pub fn shown(&mut self) -> Arc<Vec<[u8; 4]>> {
        match &self.front {
            Some(front) => front.clone(),
            None => self.resolved(),
        }
    }

    /// Returns the picture programs see when they draw the canvas.
    pub fn picture(&mut self) -> Arc<Vec<[u8; 4]>> {
        self.wake(false);
        self.resolved()
    }

    /// Reports whether something was drawn since the last call of
    /// [`Context::present`].
    pub fn is_changed(&self) -> bool {
        self.is_changed
    }

    /// Notes that the page shows the drawing buffer, which is cleared before
    /// it is used again.
    pub fn present(&mut self) {
        if std::mem::take(&mut self.is_changed) && !self.settings.is_kept {
            self.is_stale = true;
        }
    }

    /// Clears the drawing buffer before it is used again, whatever was asked
    /// for.
    pub fn renew(&mut self) {
        self.is_stale = true;
        self.is_changed = true;
        self.front = None;
    }

    /// Notes the number of the task that runs. Results of queries are only
    /// there in a later one.
    pub fn set_turn(&mut self, turn: u64) {
        self.turn = turn;
    }

    /// Notes an error and why it happened.
    #[cold]
    pub fn fail(&mut self, error: u32, why: &str) {
        if !self.errors.contains(&error) {
            self.errors.push(error);
        }
        if self.notes.len() < 32 {
            let name = match error {
                INVALID_ENUM => "INVALID_ENUM",
                INVALID_VALUE => "INVALID_VALUE",
                INVALID_FRAMEBUFFER_OPERATION => "INVALID_FRAMEBUFFER_OPERATION",
                OUT_OF_MEMORY => "OUT_OF_MEMORY",
                _ => "INVALID_OPERATION",
            };
            self.notes.push(format!("WebGL: {name}: {why}"));
        }
    }

    /// Returns the oldest error and forgets it.
    pub fn take_error(&mut self) -> u32 {
        if std::mem::take(&mut self.pass.is_late) {
            self.fail(
                OUT_OF_MEMORY,
                "draw: it took too long, so some was left out",
            );
        }
        if self.errors.is_empty() {
            NO_ERROR
        } else {
            self.errors.remove(0)
        }
    }

    /// Returns what went wrong since the last call, for people.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// Makes what a new object needs.
    pub(crate) fn tag(&self) -> Tag {
        Tag {
            context: self.id,
            ..Tag::default()
        }
    }

    /// Checks that an object belongs to the context and was not deleted.
    pub fn owns<T: Object>(&mut self, object: &Rc<T>) -> bool {
        let tag = object.tag();
        if tag.context != self.id {
            self.fail(INVALID_OPERATION, "the object belongs to another context");
            return false;
        }
        if tag.is_deleted.get() {
            let error = if T::IS_CODE {
                INVALID_VALUE
            } else {
                INVALID_OPERATION
            };
            self.fail(error, "the object was deleted");
            return false;
        }
        true
    }

    /// Does the same for an object that may be missing.
    pub(crate) fn owns_any<T: Object>(&mut self, object: Option<&Rc<T>>) -> bool {
        let is_deleted = object
            .is_some_and(|object| object.tag().context == self.id && object.tag().is_deleted.get());
        if is_deleted {
            self.fail(INVALID_OPERATION, "the object was deleted");
            return false;
        }
        object.is_none_or(|object| self.owns(object))
    }

    /// Checks an object that is to be deleted. Reports whether it has to be.
    pub(crate) fn deletes<T: Object>(&mut self, object: &Rc<T>) -> bool {
        if object.tag().context != self.id {
            self.fail(INVALID_OPERATION, "the object belongs to another context");
            return false;
        }
        !object.tag().is_deleted.replace(true)
    }

    /// Reports whether an object is one of the context that was used before.
    pub fn is_known<T: Object>(&self, object: &Rc<T>) -> bool {
        let tag = object.tag();
        tag.context == self.id && tag.is_known.get() && !tag.is_deleted.get()
    }

    /// Tells the faces of all objects the context keeps alive.
    pub fn visit(&self, see: &mut dyn FnMut(usize)) {
        for unit in &self.units {
            unit.textures
                .iter()
                .flatten()
                .for_each(|own| visit(own, see));
            unit.sampler.iter().for_each(|own| visit(own, see));
        }
        self.buffers.values().for_each(|own| visit(own, see));
        for range in &self.blocks {
            range.buffer.iter().for_each(|own| visit(own, see));
        }
        visit(&self.vertices, see);
        self.own_vertices.visit(see);
        self.program.iter().for_each(|own| visit(own, see));
        let frames = self.draws_on.iter().chain(&self.reads_from);
        frames.for_each(|own| visit(own, see));
        self.renderbuffer.iter().for_each(|own| visit(own, see));
        self.queries.values().for_each(|own| visit(own, see));
        visit(&self.feedback, see);
        self.own_feedback.visit(see);
    }

    /// Finds what `enable` and `disable` name.
    fn switch(&mut self, name: u32) -> Option<&mut bool> {
        let is_modern = self.is_modern;
        let on = &mut self.on;
        Some(match name {
            BLEND => &mut on.blend[0],
            CULL_FACE => &mut on.cull,
            DEPTH_TEST => &mut on.depth,
            DITHER => &mut on.dither,
            POLYGON_OFFSET_FILL => &mut on.offset,
            SAMPLE_ALPHA_TO_COVERAGE => &mut on.alpha_coverage,
            SAMPLE_COVERAGE => &mut on.coverage,
            SCISSOR_TEST => &mut on.scissor,
            STENCIL_TEST => &mut on.stencil,
            RASTERIZER_DISCARD if is_modern => &mut on.discard,
            _ => return None,
        })
    }

    /// `enable` and `disable`
    pub fn set_enabled(&mut self, name: u32, is_on: bool) {
        match self.switch(name) {
            Some(switch) => *switch = is_on,
            None => self.fail(INVALID_ENUM, "enable: invalid capability"),
        }
        if name == BLEND {
            self.on.blend = [is_on; COLORS];
        }
    }

    /// `isEnabled`
    pub fn is_enabled(&mut self, name: u32) -> bool {
        match self.switch(name) {
            Some(switch) => *switch,
            None => {
                self.fail(INVALID_ENUM, "isEnabled: invalid capability");
                false
            }
        }
    }

    /// Checks the number of a picture for `OES_draw_buffers_indexed`.
    fn is_picture(&mut self, number: u32) -> bool {
        if number as usize >= COLORS {
            self.fail(INVALID_VALUE, "the draw buffer index is too large");
        }
        (number as usize) < COLORS
    }

    /// `enableiOES` and `disableiOES`
    pub fn set_enabled_at(&mut self, name: u32, number: u32, is_on: bool) {
        if name != BLEND {
            self.fail(INVALID_ENUM, "enablei: invalid capability");
        } else if self.is_picture(number) {
            self.on.blend[number as usize] = is_on;
        }
    }

    /// `blendColor`
    pub fn set_blend_color(&mut self, color: [f32; 4]) {
        let is_wide = self.is_modern
            || self.has(Extension::ColorBufferHalfFloat)
            || self.has(Extension::ColorBufferFloatOld);
        self.blend_color = if is_wide {
            color
        } else {
            color.map(|part| limit(part, 0.0, 1.0))
        };
    }

    /// Returns the pictures a function without a number changes, or the one
    /// with a number.
    fn pictures(&mut self, number: Option<u32>) -> std::ops::Range<usize> {
        match number {
            None => 0..COLORS,
            Some(number) if self.is_picture(number) => number as usize..number as usize + 1,
            Some(_) => 0..0,
        }
    }

    /// `blendEquationSeparate`, for all pictures or one.
    pub fn set_blend_equation(&mut self, number: Option<u32>, equations: [u32; 2]) {
        let has_limits = self.is_modern || self.has(Extension::BlendMinmax);
        let is_known = |equation: &u32| match *equation {
            FUNC_ADD | FUNC_SUBTRACT | FUNC_REVERSE_SUBTRACT => true,
            MIN | MAX => has_limits,
            _ => false,
        };
        if !equations.iter().all(is_known) {
            self.fail(INVALID_ENUM, "blendEquation: invalid mode");
            return;
        }
        for at in self.pictures(number) {
            self.blending[at].equations = equations;
        }
    }

    /// `blendFuncSeparate`, for all pictures or one.
    pub fn set_blend_func(&mut self, number: Option<u32>, factors: [u32; 4]) {
        let is_known = |factor: &u32| {
            matches!(
                *factor,
                ZERO | ONE | SRC_COLOR..=SRC_ALPHA_SATURATE | CONSTANT_COLOR..=ONE_MINUS_CONSTANT_ALPHA
            )
        };
        let [color, dest, alpha, dest_alpha] = factors;
        let is_late = |factor: u32| factor == SRC_ALPHA_SATURATE && !self.is_modern;
        if !factors.iter().all(is_known) || is_late(dest) || is_late(dest_alpha) {
            self.fail(INVALID_ENUM, "blendFunc: invalid factor");
            return;
        }
        let is_color = |factor| matches!(factor, CONSTANT_COLOR | ONE_MINUS_CONSTANT_COLOR);
        let is_alpha = |factor| matches!(factor, CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA);
        if is_color(color) && is_alpha(dest) || is_alpha(color) && is_color(dest) {
            let why = "blendFunc: constant color and constant alpha cannot be used together";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        for at in self.pictures(number) {
            self.blending[at].color = [color, dest];
            self.blending[at].alpha = [alpha, dest_alpha];
        }
    }

    /// `colorMask`, for all pictures or one.
    pub fn set_color_mask(&mut self, number: Option<u32>, mask: [bool; 4]) {
        let bits = (0..4).fold(0, |bits, part| bits | u8::from(mask[part]) << part);
        for at in self.pictures(number) {
            self.color_mask[at] = bits;
        }
    }

    /// `clearColor`
    pub fn set_clear_color(&mut self, color: [f32; 4]) {
        self.clear_color = color;
    }

    /// `clearDepth`
    pub fn set_clear_depth(&mut self, depth: f32) {
        self.clear_depth = limit(depth, 0.0, 1.0);
    }

    /// `clearStencil`
    pub fn set_clear_stencil(&mut self, stencil: i32) {
        self.clear_stencil = stencil;
    }

    /// `cullFace`
    pub fn set_cull_face(&mut self, side: u32) {
        match side {
            FRONT | BACK | FRONT_AND_BACK => self.cull_face = side,
            _ => self.fail(INVALID_ENUM, "cullFace: invalid mode"),
        }
    }

    /// `frontFace`
    pub fn set_front_face(&mut self, way: u32) {
        match way {
            CW | CCW => self.front_face = way,
            _ => self.fail(INVALID_ENUM, "frontFace: invalid mode"),
        }
    }

    /// `depthFunc`
    pub fn set_depth_func(&mut self, how: u32) {
        match how {
            NEVER..=ALWAYS => self.depth_func = how,
            _ => self.fail(INVALID_ENUM, "depthFunc: invalid function"),
        }
    }

    /// `depthMask`
    pub fn set_depth_mask(&mut self, writes: bool) {
        self.depth_mask = writes;
    }

    /// `depthRange`
    pub fn set_depth_range(&mut self, near: f32, far: f32) {
        if near > far {
            self.fail(INVALID_OPERATION, "depthRange: zNear > zFar");
            return;
        }
        self.depth_range = [near, far].map(|depth| limit(depth, 0.0, 1.0));
    }

    /// `polygonOffset`
    pub fn set_polygon_offset(&mut self, factor: f32, units: f32) {
        self.polygon_offset = [factor, units];
    }

    /// `lineWidth`
    pub fn set_line_width(&mut self, width: f32) {
        if width > 0.0 {
            self.line_width = width;
        } else {
            self.fail(INVALID_VALUE, "lineWidth: width out of range");
        }
    }

    /// `sampleCoverage`
    pub fn set_sample_coverage(&mut self, share: f32, is_other: bool) {
        self.coverage = (limit(share, 0.0, 1.0), is_other);
    }

    /// `viewport` and `scissor`
    pub fn set_box(&mut self, is_scissor: bool, own: [i32; 4]) {
        if own[2] < 0 || own[3] < 0 {
            self.fail(INVALID_VALUE, "viewport or scissor: negative size");
        } else if is_scissor {
            self.scissor = own;
        } else {
            let most = MOST_SIDE as i32;
            self.viewport = [own[0], own[1], own[2].min(most), own[3].min(most)];
        }
    }

    /// `hint`
    pub fn set_hint(&mut self, name: u32, how: u32) {
        let has_changes = self.is_modern || self.has(Extension::StandardDerivatives);
        let at = match name {
            GENERATE_MIPMAP_HINT => 0,
            FRAGMENT_SHADER_DERIVATIVE_HINT if has_changes => 1,
            _ => return self.fail(INVALID_ENUM, "hint: invalid target"),
        };
        match how {
            DONT_CARE | FASTEST | NICEST => self.hints[at] = how,
            _ => self.fail(INVALID_ENUM, "hint: invalid mode"),
        }
    }

    /// Returns the sides of shapes a function names.
    fn sides(&mut self, face: u32) -> &'static [usize] {
        match face {
            FRONT => &[0],
            BACK => &[1],
            FRONT_AND_BACK => &[0, 1],
            _ => {
                self.fail(INVALID_ENUM, "stencil: invalid face");
                &[]
            }
        }
    }

    /// `stencilFuncSeparate`
    pub fn set_stencil_func(&mut self, face: u32, how: u32, reference: i32, mask: u32) {
        if !(NEVER..=ALWAYS).contains(&how) {
            self.fail(INVALID_ENUM, "stencilFunc: invalid function");
            return;
        }
        for side in self.sides(face) {
            let own = &mut self.stencil[*side];
            own.compare = how;
            own.reference = reference;
            own.mask = mask;
        }
    }

    /// `stencilMaskSeparate`
    pub fn set_stencil_mask(&mut self, face: u32, mask: u32) {
        for side in self.sides(face) {
            self.stencil[*side].writes = mask;
        }
    }

    /// `stencilOpSeparate`
    pub fn set_stencil_op(&mut self, face: u32, actions: [u32; 3]) {
        let is_known = |action: &u32| {
            matches!(
                *action,
                KEEP | ZERO | REPLACE | INCR | DECR | INCR_WRAP | DECR_WRAP | INVERT
            )
        };
        if !actions.iter().all(is_known) {
            self.fail(INVALID_ENUM, "stencilOp: invalid action");
            return;
        }
        for side in self.sides(face) {
            self.stencil[*side].actions = actions;
        }
    }

    /// `pixelStorei`
    pub fn set_pixel_store(&mut self, name: u32, value: i32) {
        let is_modern = self.is_modern;
        let place = match name {
            UNPACK_FLIP_Y_WEBGL => {
                self.unpacking.is_flipped = value != 0;
                return;
            }
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => {
                self.unpacking.multiplies = value != 0;
                return;
            }
            UNPACK_COLORSPACE_CONVERSION_WEBGL => {
                match value as u32 {
                    NONE | BROWSER_DEFAULT_WEBGL => self.unpacking.conversion = value as u32,
                    _ => self.fail(INVALID_VALUE, "pixelStorei: invalid conversion"),
                }
                return;
            }
            PACK_ALIGNMENT | UNPACK_ALIGNMENT => {
                if !matches!(value, 1 | 2 | 4 | 8) {
                    self.fail(INVALID_VALUE, "pixelStorei: invalid alignment");
                    return;
                }
                if name == PACK_ALIGNMENT {
                    &mut self.pack.alignment
                } else {
                    &mut self.unpack.alignment
                }
            }
            PACK_ROW_LENGTH if is_modern => &mut self.pack.row_length,
            PACK_SKIP_PIXELS if is_modern => &mut self.pack.skips[0],
            PACK_SKIP_ROWS if is_modern => &mut self.pack.skips[1],
            UNPACK_ROW_LENGTH if is_modern => &mut self.unpack.row_length,
            UNPACK_IMAGE_HEIGHT if is_modern => &mut self.unpack.image_height,
            UNPACK_SKIP_PIXELS if is_modern => &mut self.unpack.skips[0],
            UNPACK_SKIP_ROWS if is_modern => &mut self.unpack.skips[1],
            UNPACK_SKIP_IMAGES if is_modern => &mut self.unpack.skips[2],
            _ => return self.fail(INVALID_ENUM, "pixelStorei: invalid parameter"),
        };
        if value < 0 {
            self.fail(INVALID_VALUE, "pixelStorei: negative value");
        } else {
            *place = value as u32;
        }
    }

    /// `activeTexture`
    pub fn set_active(&mut self, unit: u32) {
        match unit.checked_sub(TEXTURE0) {
            Some(unit) if (unit as usize) < UNITS => self.active = unit as usize,
            _ => self.fail(INVALID_ENUM, "activeTexture: invalid unit"),
        }
    }

    /// Returns the bits of the parts of the picture that is drawn on: red,
    /// green, blue, alpha, depth and stencil.
    fn bits(&mut self, part: usize) -> Answer {
        if self.draws_on.is_none() {
            let own = self.settings;
            return match part {
                3 if !own.alpha => 0,
                4 => i32::from(own.depth) * 24,
                5 => i32::from(own.stencil) * 8,
                _ => 8,
            }
            .into();
        }
        let frame = self.frame(false);
        if self.status(&frame) != FRAMEBUFFER_COMPLETE {
            self.fail(
                INVALID_FRAMEBUFFER_OPERATION,
                "getParameter: the framebuffer is incomplete",
            );
            return Answer::Null;
        }
        let target = self.target_of(&frame);
        let format = |own: &Option<Attachment>| own.as_ref().and_then(crate::object::format_of);
        let bits = if part < 4 {
            let color = target.colors.first().and_then(format);
            color.map_or(0, |format| format.bits[part])
        } else {
            let deep = format(&target.deep);
            match part {
                4 if target.has_depth => deep.map_or(0, |format| format.depth),
                5 if target.has_stencil => deep.map_or(0, |format| format.stencil),
                _ => 0,
            }
        };
        u32::from(bits).into()
    }

    /// `getParameter`
    pub fn parameter(&mut self, name: u32) -> Answer {
        if let Some(switch) = self.switch(name) {
            return (*switch).into();
        }
        let side = |own: &Stencil, name: u32| -> Answer {
            match name {
                STENCIL_FUNC | STENCIL_BACK_FUNC => own.compare.into(),
                STENCIL_REF | STENCIL_BACK_REF => own.reference.into(),
                STENCIL_VALUE_MASK | STENCIL_BACK_VALUE_MASK => own.mask.into(),
                STENCIL_WRITEMASK | STENCIL_BACK_WRITEMASK => own.writes.into(),
                STENCIL_FAIL | STENCIL_BACK_FAIL => own.actions[0].into(),
                STENCIL_PASS_DEPTH_FAIL | STENCIL_BACK_PASS_DEPTH_FAIL => own.actions[1].into(),
                _ => own.actions[2].into(),
            }
        };
        let unit = &self.units[self.active];
        match name {
            ACTIVE_TEXTURE => (TEXTURE0 + self.active as u32).into(),
            ALIASED_LINE_WIDTH_RANGE => Answer::Floats(vec![1.0, 1.0]),
            ALIASED_POINT_SIZE_RANGE => Answer::Floats(vec![1.0, crate::geometry::LARGEST_POINT]),
            RED_BITS => self.bits(0),
            GREEN_BITS => self.bits(1),
            BLUE_BITS => self.bits(2),
            ALPHA_BITS => self.bits(3),
            DEPTH_BITS => self.bits(4),
            STENCIL_BITS => self.bits(5),
            ARRAY_BUFFER_BINDING => self.bound(ARRAY_BUFFER),
            ELEMENT_ARRAY_BUFFER_BINDING => (&*self.vertices.elements.borrow()).into(),
            BLEND_COLOR => Answer::Floats(self.blend_color.to_vec()),
            BLEND_DST_ALPHA => self.blending[0].alpha[1].into(),
            BLEND_DST_RGB => self.blending[0].color[1].into(),
            BLEND_EQUATION_ALPHA => self.blending[0].equations[1].into(),
            BLEND_EQUATION_RGB => self.blending[0].equations[0].into(),
            BLEND_SRC_ALPHA => self.blending[0].alpha[0].into(),
            BLEND_SRC_RGB => self.blending[0].color[0].into(),
            COLOR_CLEAR_VALUE => Answer::Floats(self.clear_color.to_vec()),
            COLOR_WRITEMASK => mask_answer(self.color_mask[0]),
            COMPRESSED_TEXTURE_FORMATS => Answer::Uints(self.packed_formats()),
            CULL_FACE_MODE => self.cull_face.into(),
            CURRENT_PROGRAM => (&self.program).into(),
            DEPTH_CLEAR_VALUE => self.clear_depth.into(),
            DEPTH_FUNC => self.depth_func.into(),
            DEPTH_RANGE => Answer::Floats(self.depth_range.to_vec()),
            DEPTH_WRITEMASK => self.depth_mask.into(),
            FRAMEBUFFER_BINDING => (&self.draws_on).into(),
            FRONT_FACE => self.front_face.into(),
            GENERATE_MIPMAP_HINT => self.hints[0].into(),
            FRAGMENT_SHADER_DERIVATIVE_HINT
                if self.is_modern || self.has(Extension::StandardDerivatives) =>
            {
                self.hints[1].into()
            }
            IMPLEMENTATION_COLOR_READ_FORMAT | IMPLEMENTATION_COLOR_READ_TYPE => {
                match self.usual_read() {
                    Some(layout) if name == IMPLEMENTATION_COLOR_READ_FORMAT => layout.base.into(),
                    Some(layout) => layout.kind.into(),
                    None => {
                        let why = "getParameter: there is no picture to read";
                        self.fail(INVALID_OPERATION, why);
                        Answer::Null
                    }
                }
            }
            LINE_WIDTH => self.line_width.into(),
            MAX_COMBINED_TEXTURE_IMAGE_UNITS => (UNITS as i32).into(),
            MAX_CUBE_MAP_TEXTURE_SIZE | MAX_RENDERBUFFER_SIZE | MAX_TEXTURE_SIZE => {
                MOST_SIDE.into()
            }
            MAX_FRAGMENT_UNIFORM_VECTORS | MAX_VERTEX_UNIFORM_VECTORS => VECTORS.into(),
            MAX_TEXTURE_IMAGE_UNITS | MAX_VERTEX_TEXTURE_IMAGE_UNITS => (UNITS as i32 / 2).into(),
            MAX_VARYING_VECTORS => VARYINGS.into(),
            MAX_VERTEX_ATTRIBS => (ATTRIBUTES as i32).into(),
            MAX_VIEWPORT_DIMS => Answer::Ints(vec![MOST_SIDE as i32; 2]),
            PACK_ALIGNMENT => self.pack.alignment.into(),
            UNPACK_ALIGNMENT => self.unpack.alignment.into(),
            POLYGON_OFFSET_FACTOR => self.polygon_offset[0].into(),
            POLYGON_OFFSET_UNITS => self.polygon_offset[1].into(),
            RENDERBUFFER_BINDING => (&self.renderbuffer).into(),
            RENDERER => Answer::Text("WebKit WebGL".to_owned()),
            VENDOR => Answer::Text("WebKit".to_owned()),
            VERSION if self.is_modern => {
                Answer::Text("WebGL 2.0 (OpenGL ES 3.0 Chromium)".to_owned())
            }
            VERSION => Answer::Text("WebGL 1.0 (OpenGL ES 2.0 Chromium)".to_owned()),
            SHADING_LANGUAGE_VERSION if self.is_modern => {
                Answer::Text("WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".to_owned())
            }
            SHADING_LANGUAGE_VERSION => {
                Answer::Text("WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".to_owned())
            }
            UNMASKED_VENDOR_WEBGL if self.has(Extension::DebugRendererInfo) => {
                Answer::Text("Sensus".to_owned())
            }
            UNMASKED_RENDERER_WEBGL if self.has(Extension::DebugRendererInfo) => {
                Answer::Text("Sensus (software)".to_owned())
            }
            SAMPLES | SAMPLE_BUFFERS => {
                let frame = self.frame(false);
                let samples = if self.draws_on.is_none() {
                    if self.settings.antialias {
                        MOST_SAMPLES
                    } else {
                        1
                    }
                } else {
                    self.target_of(&frame).samples
                };
                match (name, samples) {
                    (_, 0 | 1) => 0.into(),
                    (SAMPLES, samples) => (samples as i32).into(),
                    _ => 1.into(),
                }
            }
            SAMPLE_COVERAGE_INVERT => self.coverage.1.into(),
            SAMPLE_COVERAGE_VALUE => self.coverage.0.into(),
            SCISSOR_BOX => Answer::Ints(self.scissor.to_vec()),
            VIEWPORT => Answer::Ints(self.viewport.to_vec()),
            STENCIL_CLEAR_VALUE => self.clear_stencil.into(),
            STENCIL_FUNC
            | STENCIL_REF
            | STENCIL_VALUE_MASK
            | STENCIL_WRITEMASK
            | STENCIL_FAIL
            | STENCIL_PASS_DEPTH_FAIL
            | STENCIL_PASS_DEPTH_PASS => side(&self.stencil[0], name),
            STENCIL_BACK_FUNC
            | STENCIL_BACK_REF
            | STENCIL_BACK_VALUE_MASK
            | STENCIL_BACK_WRITEMASK
            | STENCIL_BACK_FAIL
            | STENCIL_BACK_PASS_DEPTH_FAIL
            | STENCIL_BACK_PASS_DEPTH_PASS => side(&self.stencil[1], name),
            SUBPIXEL_BITS => 8.into(),
            TEXTURE_BINDING_2D => (&unit.textures[0]).into(),
            TEXTURE_BINDING_CUBE_MAP => (&unit.textures[1]).into(),
            UNPACK_COLORSPACE_CONVERSION_WEBGL => self.unpacking.conversion.into(),
            UNPACK_FLIP_Y_WEBGL => self.unpacking.is_flipped.into(),
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => self.unpacking.multiplies.into(),
            MAX_TEXTURE_MAX_ANISOTROPY_EXT if self.has(Extension::FilterAnisotropic) => 16.into(),
            VERTEX_ARRAY_BINDING if self.is_modern || self.has(Extension::VertexArrayObject) => {
                if Rc::ptr_eq(&self.vertices, &self.own_vertices) {
                    Answer::Null
                } else {
                    Answer::Object(Handle::VertexArray(self.vertices.clone()))
                }
            }
            MAX_COLOR_ATTACHMENTS | MAX_DRAW_BUFFERS
                if self.is_modern || self.has(Extension::DrawBuffers) =>
            {
                (COLORS as i32).into()
            }
            _ if (DRAW_BUFFER0..DRAW_BUFFER0 + COLORS as u32).contains(&name)
                && (self.is_modern || self.has(Extension::DrawBuffers)) =>
            {
                let frame = self.frame(false);
                let images = frame.images.borrow();
                let own = images.outputs.get((name - DRAW_BUFFER0) as usize);
                own.copied().unwrap_or(NONE).into()
            }
            _ if self.is_modern => self.modern_parameter(name),
            _ => self.fail_parameter(),
        }
    }

    /// Fails because a question is not known.
    fn fail_parameter(&mut self) -> Answer {
        self.fail(INVALID_ENUM, "getParameter: invalid parameter name");
        Answer::Null
    }

    /// Returns a buffer by what it is bound for.
    fn bound(&self, target: u32) -> Answer {
        match self.buffers.get(&target) {
            Some(buffer) => Answer::Object(Handle::Buffer(buffer.clone())),
            None => Answer::Null,
        }
    }

    /// Answers the questions of [`Context::parameter`] only WebGL 2 has.
    fn modern_parameter(&mut self, name: u32) -> Answer {
        let unit = &self.units[self.active];
        match name {
            COPY_READ_BUFFER_BINDING => self.bound(COPY_READ_BUFFER),
            COPY_WRITE_BUFFER_BINDING => self.bound(COPY_WRITE_BUFFER),
            PIXEL_PACK_BUFFER_BINDING => self.bound(PIXEL_PACK_BUFFER),
            PIXEL_UNPACK_BUFFER_BINDING => self.bound(PIXEL_UNPACK_BUFFER),
            TRANSFORM_FEEDBACK_BUFFER_BINDING => self.bound(TRANSFORM_FEEDBACK_BUFFER),
            UNIFORM_BUFFER_BINDING => self.bound(UNIFORM_BUFFER),
            READ_FRAMEBUFFER_BINDING => (&self.reads_from).into(),
            SAMPLER_BINDING => (&unit.sampler).into(),
            TEXTURE_BINDING_3D => (&unit.textures[2]).into(),
            TEXTURE_BINDING_2D_ARRAY => (&unit.textures[3]).into(),
            TRANSFORM_FEEDBACK_BINDING => {
                if Rc::ptr_eq(&self.feedback, &self.own_feedback) {
                    Answer::Null
                } else {
                    Answer::Object(Handle::Feedback(self.feedback.clone()))
                }
            }
            TRANSFORM_FEEDBACK_ACTIVE => self.feedback.mode.get().is_some().into(),
            TRANSFORM_FEEDBACK_PAUSED => self.feedback.is_paused.get().into(),
            READ_BUFFER => self.frame(true).images.borrow().reads.into(),
            PACK_ROW_LENGTH => self.pack.row_length.into(),
            PACK_SKIP_PIXELS => self.pack.skips[0].into(),
            PACK_SKIP_ROWS => self.pack.skips[1].into(),
            UNPACK_ROW_LENGTH => self.unpack.row_length.into(),
            UNPACK_IMAGE_HEIGHT => self.unpack.image_height.into(),
            UNPACK_SKIP_PIXELS => self.unpack.skips[0].into(),
            UNPACK_SKIP_ROWS => self.unpack.skips[1].into(),
            UNPACK_SKIP_IMAGES => self.unpack.skips[2].into(),
            MAX_3D_TEXTURE_SIZE | MAX_ARRAY_TEXTURE_LAYERS => MOST_DEPTH.into(),
            MAX_CLIENT_WAIT_TIMEOUT_WEBGL | MAX_SERVER_WAIT_TIMEOUT => 0.into(),
            MAX_COMBINED_UNIFORM_BLOCKS => 60.into(),
            MAX_VERTEX_UNIFORM_BLOCKS | MAX_FRAGMENT_UNIFORM_BLOCKS => 14.into(),
            MAX_UNIFORM_BLOCK_SIZE => 65536.into(),
            MAX_UNIFORM_BUFFER_BINDINGS => (BLOCKS as i32).into(),
            UNIFORM_BUFFER_OFFSET_ALIGNMENT => 256.into(),
            MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS | MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS => {
                (VECTORS * 4 + 14 * 65536 / 4).into()
            }
            MAX_VERTEX_UNIFORM_COMPONENTS | MAX_FRAGMENT_UNIFORM_COMPONENTS => (VECTORS * 4).into(),
            MAX_ELEMENTS_INDICES | MAX_ELEMENTS_VERTICES => i32::MAX.into(),
            MAX_ELEMENT_INDEX => Answer::Number(f64::from(u32::MAX - 1)),
            MAX_FRAGMENT_INPUT_COMPONENTS | MAX_VERTEX_OUTPUT_COMPONENTS => 128.into(),
            MAX_VARYING_COMPONENTS => (VARYINGS * 4).into(),
            MAX_PROGRAM_TEXEL_OFFSET => 7.into(),
            MIN_PROGRAM_TEXEL_OFFSET => (-8).into(),
            MAX_SAMPLES => (MOST_SAMPLES as i32).into(),
            MAX_TEXTURE_LOD_BIAS => 15.into(),
            MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS => 128.into(),
            MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS => (STREAMS as i32).into(),
            MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS => 4.into(),
            _ => self.fail_parameter(),
        }
    }

    /// `getIndexedParameter`
    pub fn indexed_parameter(&mut self, name: u32, number: u32) -> Answer {
        let at = number as usize;
        let is_indexed = self.has(Extension::DrawBuffersIndexed);
        let of_range = |range: &Range, name: u32| match name {
            TRANSFORM_FEEDBACK_BUFFER_BINDING | UNIFORM_BUFFER_BINDING => (&range.buffer).into(),
            TRANSFORM_FEEDBACK_BUFFER_START | UNIFORM_BUFFER_START => {
                Answer::Number(range.offset as f64)
            }
            _ => Answer::Number(range.size.unwrap_or(0) as f64),
        };
        let range = match name {
            TRANSFORM_FEEDBACK_BUFFER_BINDING
            | TRANSFORM_FEEDBACK_BUFFER_SIZE
            | TRANSFORM_FEEDBACK_BUFFER_START => self.feedback.ranges.borrow().get(at).cloned(),
            UNIFORM_BUFFER_BINDING | UNIFORM_BUFFER_SIZE | UNIFORM_BUFFER_START => {
                self.blocks.get(at).cloned()
            }
            BLEND_EQUATION_RGB | BLEND_EQUATION_ALPHA | BLEND_SRC_RGB | BLEND_SRC_ALPHA
            | BLEND_DST_RGB | BLEND_DST_ALPHA | COLOR_WRITEMASK
                if is_indexed =>
            {
                let Some(own) = self.blending.get(at) else {
                    self.fail(INVALID_VALUE, "getIndexedParameter: index out of range");
                    return Answer::Null;
                };
                return match name {
                    BLEND_EQUATION_RGB => own.equations[0].into(),
                    BLEND_EQUATION_ALPHA => own.equations[1].into(),
                    BLEND_SRC_RGB => own.color[0].into(),
                    BLEND_SRC_ALPHA => own.alpha[0].into(),
                    BLEND_DST_RGB => own.color[1].into(),
                    BLEND_DST_ALPHA => own.alpha[1].into(),
                    _ => mask_answer(self.color_mask[at]),
                };
            }
            _ => {
                self.fail(INVALID_ENUM, "getIndexedParameter: invalid parameter name");
                return Answer::Null;
            }
        };
        match range {
            Some(range) => of_range(&range, name),
            None => {
                self.fail(INVALID_VALUE, "getIndexedParameter: index out of range");
                Answer::Null
            }
        }
    }

    /// Returns the formats of packed textures that can be used.
    fn packed_formats(&self) -> Vec<u32> {
        let known = crate::extension::PACKED.iter();
        let known = known.filter(|(extension, _)| self.has(*extension));
        known.flat_map(|(_, names)| names.clone()).collect()
    }

    /// `createVertexArray`
    pub fn new_vertex_array(&self) -> Rc<VertexArray> {
        Rc::new(VertexArray {
            tag: self.tag(),
            ..VertexArray::default()
        })
    }

    /// `bindVertexArray`
    pub fn bind_vertex_array(&mut self, array: Option<&Rc<VertexArray>>) {
        if !self.owns_any(array) {
            return;
        }
        if let Some(array) = array {
            array.tag.is_known.set(true);
        }
        self.vertices = array.unwrap_or(&self.own_vertices).clone();
    }

    /// `deleteVertexArray`
    pub fn delete_vertex_array(&mut self, array: &Rc<VertexArray>) {
        if self.deletes(array) && Rc::ptr_eq(&self.vertices, array) {
            self.vertices = self.own_vertices.clone();
        }
    }

    /// `createSampler`
    pub fn new_sampler(&self) -> Rc<Sampler> {
        let made = Sampler {
            tag: self.tag(),
            ..Sampler::default()
        };
        made.tag.is_known.set(true);
        Rc::new(made)
    }

    /// `createTransformFeedback`
    pub fn new_feedback(&self) -> Rc<Feedback> {
        Rc::new(Feedback {
            tag: self.tag(),
            ..Feedback::default()
        })
    }

    /// `bindTransformFeedback`
    pub fn bind_feedback(&mut self, target: u32, feedback: Option<&Rc<Feedback>>) {
        if !self.owns_any(feedback) {
            return;
        }
        if target != TRANSFORM_FEEDBACK {
            self.fail(INVALID_ENUM, "bindTransformFeedback: invalid target");
            return;
        }
        if self.is_feeding() {
            let why = "bindTransformFeedback: the transform feedback is active and not paused";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if let Some(feedback) = feedback {
            feedback.tag.is_known.set(true);
        }
        self.feedback = feedback.unwrap_or(&self.own_feedback).clone();
    }

    /// `deleteTransformFeedback`
    pub fn delete_feedback(&mut self, feedback: &Rc<Feedback>) {
        if feedback.tag.context == self.id && feedback.mode.get().is_some() {
            let why = "deleteTransformFeedback: the transform feedback is active";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if self.deletes(feedback) && Rc::ptr_eq(&self.feedback, feedback) {
            self.feedback = self.own_feedback.clone();
        }
    }

    /// Reports whether outputs of vertices are being written.
    pub(crate) fn is_feeding(&self) -> bool {
        self.feedback.mode.get().is_some() && !self.feedback.is_paused.get()
    }

    /// Starts a query.
    pub fn new_query(&self) -> Rc<Query> {
        Rc::new(Query {
            tag: self.tag(),
            ..Query::default()
        })
    }

    /// Returns under which name a running query is kept.
    fn query_place(target: u32) -> Option<u32> {
        match target {
            ANY_SAMPLES_PASSED | ANY_SAMPLES_PASSED_CONSERVATIVE => Some(ANY_SAMPLES_PASSED),
            TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN => Some(target),
            _ => None,
        }
    }

    /// `beginQuery`
    pub fn begin_query(&mut self, target: u32, query: &Rc<Query>) {
        let Some(place) = Self::query_place(target) else {
            self.fail(INVALID_ENUM, "beginQuery: invalid target");
            return;
        };
        if !self.owns(query) {
            return;
        }
        if self.queries.contains_key(&place) || query.is_running.get() {
            self.fail(INVALID_OPERATION, "beginQuery: a query is active already");
            return;
        }
        if query.target.get() != 0 && query.target.get() != target {
            let why = "beginQuery: the query was used for another target";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        query.tag.is_known.set(true);
        query.target.set(target);
        query.is_running.set(true);
        query.shapes.set(0);
        *query.counter.borrow_mut() = Arc::default();
        self.queries.insert(place, query.clone());
    }

    /// `endQuery`
    pub fn end_query(&mut self, target: u32) {
        let Some(place) = Self::query_place(target) else {
            self.fail(INVALID_ENUM, "endQuery: invalid target");
            return;
        };
        match self.queries.get(&place) {
            Some(query) if query.target.get() == target => {
                query.is_running.set(false);
                query.turn.set(self.turn);
                self.queries.remove(&place);
            }
            _ => self.fail(INVALID_OPERATION, "endQuery: there is no active query"),
        }
    }

    /// `deleteQuery`
    pub fn delete_query(&mut self, query: &Rc<Query>) {
        if self.deletes(query) {
            self.queries.retain(|_, own| !Rc::ptr_eq(own, query));
            query.is_running.set(false);
        }
    }

    /// `getQuery`
    pub fn query(&mut self, target: u32, name: u32) -> Option<Rc<Query>> {
        let place = Self::query_place(target);
        let (Some(place), CURRENT_QUERY) = (place, name) else {
            self.fail(INVALID_ENUM, "getQuery: invalid target or parameter name");
            return None;
        };
        let running = self.queries.get(&place);
        running.filter(|own| own.target.get() == target).cloned()
    }

    /// `getQueryParameter`
    pub fn query_parameter(&mut self, query: &Rc<Query>, name: u32) -> Answer {
        if !self.owns(query) {
            return Answer::Null;
        }
        if query.target.get() == 0 || query.is_running.get() {
            self.fail(INVALID_OPERATION, "getQueryParameter: the query is active");
            return Answer::Null;
        }
        let is_there = query.turn.get() != self.turn;
        match name {
            QUERY_RESULT_AVAILABLE => is_there.into(),
            QUERY_RESULT if !is_there => 0.into(),
            QUERY_RESULT if query.target.get() == TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN => {
                Answer::Number(query.shapes.get() as f64)
            }
            QUERY_RESULT => {
                self.pass.finish();
                let count = query.counter.borrow().load(Ordering::Relaxed);
                i32::from(count > 0).into()
            }
            _ => {
                self.fail(INVALID_ENUM, "getQueryParameter: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// `fenceSync`
    pub fn new_sync(&mut self, condition: u32, flags: u32) -> Option<Rc<Sync>> {
        if condition != SYNC_GPU_COMMANDS_COMPLETE {
            self.fail(INVALID_ENUM, "fenceSync: invalid condition");
            return None;
        }
        if flags != 0 {
            self.fail(INVALID_VALUE, "fenceSync: flags must be 0");
            return None;
        }
        let made = Sync {
            tag: self.tag(),
            turn: Cell::new(self.turn),
        };
        made.tag.is_known.set(true);
        Some(Rc::new(made))
    }

    /// `deleteSync`
    pub fn delete_sync(&mut self, sync: &Rc<Sync>) {
        self.deletes(sync);
    }

    /// `clientWaitSync`
    pub fn wait_sync(&mut self, sync: &Rc<Sync>, flags: u32, timeout: f64) -> u32 {
        if !self.owns(sync) {
            return WAIT_FAILED;
        }
        if flags & !SYNC_FLUSH_COMMANDS_BIT != 0 {
            self.fail(INVALID_VALUE, "clientWaitSync: invalid flags");
            return WAIT_FAILED;
        }
        if timeout > 0.0 {
            self.fail(INVALID_OPERATION, "clientWaitSync: the timeout is too long");
            return WAIT_FAILED;
        }
        if sync.turn.get() == self.turn {
            TIMEOUT_EXPIRED
        } else {
            ALREADY_SIGNALED
        }
    }

    /// `waitSync`
    pub fn check_sync(&mut self, sync: &Rc<Sync>, flags: u32, timeout: f64) {
        if !self.owns(sync) {
            return;
        }
        if flags != 0 {
            self.fail(INVALID_VALUE, "waitSync: flags must be 0");
        } else if timeout != -1.0 {
            self.fail(
                INVALID_VALUE,
                "waitSync: the timeout must be TIMEOUT_IGNORED",
            );
        }
    }

    /// `getSyncParameter`
    pub fn sync_parameter(&mut self, sync: &Rc<Sync>, name: u32) -> Answer {
        if !self.owns(sync) {
            return Answer::Null;
        }
        match name {
            OBJECT_TYPE => SYNC_FENCE.into(),
            SYNC_STATUS if sync.turn.get() == self.turn => UNSIGNALED.into(),
            SYNC_STATUS => SIGNALED.into(),
            SYNC_CONDITION => SYNC_GPU_COMMANDS_COMPLETE.into(),
            SYNC_FLAGS => 0.into(),
            _ => {
                self.fail(INVALID_ENUM, "getSyncParameter: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// `finish`
    pub fn finish(&mut self) {
        self.pass.finish();
    }
}

/// Returns the parts of colors that change as truth values.
fn mask_answer(mask: u8) -> Answer {
    Answer::Bools((0..4).map(|part| mask >> part & 1 != 0).collect())
}

/// Makes a buffer, sampler or other object that needs nothing but its tag.
macro_rules! makers {
    ($($function:ident $name:ident $what:literal,)*) => {
        impl Context {
            $(#[doc = concat!("Makes ", $what, ".")]
            pub fn $function(&self) -> Rc<$name> {
                Rc::new($name {
                    tag: self.tag(),
                    ..$name::default()
                })
            })*
        }
    };
}

makers! {
    new_buffer Buffer "a buffer",

    new_texture Texture "a texture",
    new_renderbuffer Renderbuffer "a renderbuffer",
}

impl Context {
    /// Makes a program.
    pub fn new_program(&self) -> Rc<Program> {
        let made = Program {
            tag: self.tag(),
            ..Program::default()
        };
        made.tag.is_known.set(true);
        Rc::new(made)
    }

    /// Makes a framebuffer.
    pub fn new_framebuffer(&self) -> Rc<Framebuffer> {
        Rc::new(Framebuffer {
            tag: self.tag(),
            images: RefCell::new(Attachments {
                outputs: vec![COLOR_ATTACHMENT0],
                reads: COLOR_ATTACHMENT0,
                ..Attachments::default()
            }),
        })
    }
}
