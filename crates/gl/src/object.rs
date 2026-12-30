//! What programs make: buffers, textures, framebuffers, shaders and more.

use crate::format::Format;
use crate::image::Image;
use crate::names::*;
use crate::sample::Params;
use crate::shader::{self, Stage};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

/// The most color pictures a framebuffer has.
pub const COLORS: usize = crate::shader::limits::DRAW_BUFFERS as usize;
/// The most attributes vertices have.
pub const ATTRIBUTES: usize = 16;
/// The most outputs that are written to buffers of their own.
pub const STREAMS: usize = 4;

/// What all objects have.
#[derive(Debug, Default)]
pub struct Tag {
    /// The number of the context that made it.
    pub context: u64,
    /// Whether it was deleted.
    pub is_deleted: Cell<bool>,
    /// Whether it was ever used, before which it only is a name.
    pub is_known: Cell<bool>,
    /// What stands for it outside of this crate, or 0.
    pub face: Cell<usize>,
}

/// An object of a context.
pub trait Object {
    /// Whether the use of a deleted one is a wrong value rather than a wrong
    /// operation.
    const IS_CODE: bool = false;

    /// Returns what all objects have.
    fn tag(&self) -> &Tag;

    /// Tells the faces of other objects it keeps alive.
    fn visit(&self, visit: &mut dyn FnMut(usize)) {
        let _ = visit;
    }
}

/// Tells the face of an object and those it keeps alive.
pub fn visit<T: Object>(object: &Rc<T>, visit: &mut dyn FnMut(usize)) {
    let face = object.tag().face.get();
    if face != 0 {
        visit(face);
    } else {
        object.visit(visit);
    }
}

/// Implements [`Object`] for types that keep nothing else alive.
macro_rules! objects {
    ($($name:ident)*) => {
        $(impl Object for $name {
            fn tag(&self) -> &Tag {
                &self.tag
            }
        })*
    };
}

objects!(Buffer Texture Sampler Renderbuffer Query Sync);

impl Object for Shader {
    const IS_CODE: bool = true;

    fn tag(&self) -> &Tag {
        &self.tag
    }
}

/// A buffer.
#[derive(Debug, Default)]
pub struct Buffer {
    /// What all objects have.
    pub tag: Tag,
    /// Its bytes.
    pub bytes: RefCell<Vec<u8>>,
    /// How it is said to be used.
    pub usage: Cell<u32>,
    /// What it was used for first: `ELEMENT_ARRAY_BUFFER`, something else, or 0
    /// if that is open.
    pub purpose: Cell<u32>,
    /// The smallest and largest index in parts of it that were drawn: the type,
    /// the start, the count, whether shapes can end within, and the result.
    pub ranges: RefCell<Vec<(IndexRange, Option<[u32; 2]>)>>,
}

/// A part of a buffer with indexes: their type, the start, the count and
/// whether the largest one ends a shape.
pub type IndexRange = (u32, usize, usize, bool);

impl Buffer {
    /// Changes its bytes.
    pub fn change<R>(&self, change: impl FnOnce(&mut Vec<u8>) -> R) -> R {
        self.ranges.borrow_mut().clear();
        change(&mut self.bytes.borrow_mut())
    }

    /// Returns how many bytes it has.
    pub fn size(&self) -> usize {
        self.bytes.borrow().len()
    }
}

/// The sides of a level of a texture.
pub type Sides = [Option<Arc<Image>>; 6];

/// The images of a texture and how it is looked up.
#[derive(Debug)]
pub struct Contents {
    /// How it is looked up.
    pub params: Params,
    /// The first level in use.
    pub base: i32,
    /// The last level in use.
    pub last: i32,
    /// The levels.
    pub levels: Vec<Sides>,
    /// The number of levels, if it cannot change anymore.
    pub fixed: Option<u32>,
}

impl Default for Contents {
    fn default() -> Contents {
        Contents {
            params: Params::default(),
            base: 0,
            last: 1000,
            levels: Vec::new(),
            fixed: None,
        }
    }
}

/// A texture.
#[derive(Debug, Default)]
pub struct Texture {
    /// What all objects have.
    pub tag: Tag,
    /// Its shape, or 0 before it was bound.
    pub target: Cell<u32>,
    /// Its images.
    pub contents: RefCell<Contents>,
}

impl Texture {
    /// Returns an image.
    pub fn image(&self, level: u32, side: usize) -> Option<Arc<Image>> {
        let contents = self.contents.borrow();
        contents.levels.get(level as usize)?.get(side)?.clone()
    }

    /// Returns how many sides it has.
    pub fn sides(&self) -> usize {
        if self.target.get() == TEXTURE_CUBE_MAP {
            6
        } else {
            1
        }
    }
}

/// How textures are looked up, apart from them.
#[derive(Debug, Default)]
pub struct Sampler {
    /// What all objects have.
    pub tag: Tag,
    /// The parameters.
    pub params: RefCell<Params>,
}

/// An image that is only drawn on.
#[derive(Debug, Default)]
pub struct Renderbuffer {
    /// What all objects have.
    pub tag: Tag,
    /// The image, once it has one.
    pub image: RefCell<Option<Arc<Image>>>,
    /// The format it was asked for with.
    pub asked: Cell<u32>,
    /// The number of samples it was asked for with.
    pub samples: Cell<u32>,
}

/// An image a framebuffer draws on.
#[derive(Clone, Debug)]
pub enum Attachment {
    /// A level of a texture.
    Texture {
        /// The texture.
        texture: Rc<Texture>,
        /// The level.
        level: u32,
        /// The side of a cube.
        side: usize,
        /// The layer.
        layer: u32,
    },
    /// A renderbuffer.
    Renderbuffer(Rc<Renderbuffer>),
}

impl Attachment {
    /// Returns the image.
    pub fn image(&self) -> Option<Arc<Image>> {
        match self {
            Attachment::Texture {
                texture,
                level,
                side,
                ..
            } => texture.image(*level, *side),
            Attachment::Renderbuffer(buffer) => buffer.image.borrow().clone(),
        }
    }

    /// Takes the image away, or puts it back.
    pub fn swap(&self, image: Option<Arc<Image>>) -> Option<Arc<Image>> {
        match self {
            Attachment::Texture {
                texture,
                level,
                side,
                ..
            } => {
                let mut contents = texture.contents.borrow_mut();
                let sides = contents.levels.get_mut(*level as usize)?;
                std::mem::replace(&mut sides[*side], image)
            }
            Attachment::Renderbuffer(buffer) => {
                std::mem::replace(&mut *buffer.image.borrow_mut(), image)
            }
        }
    }

    /// Reports whether the other sides of a cube have images that fit, if it is
    /// a side of one.
    pub fn has_sides(&self) -> bool {
        let Attachment::Texture { texture, level, .. } = self else {
            return true;
        };
        let contents = texture.contents.borrow();
        let Some(sides) = contents.levels.get(*level as usize) else {
            return false;
        };
        let Some(first) = &sides[0] else {
            return false;
        };
        sides[..texture.sides()].iter().all(|own| {
            let own = own.as_ref();
            own.is_some_and(|own| own.size() == first.size() && own.format == first.format)
        })
    }

    /// Returns the layer.
    pub fn layer(&self) -> u32 {
        match self {
            Attachment::Texture { layer, .. } => *layer,
            Attachment::Renderbuffer(_) => 0,
        }
    }

    /// Reports whether another one has the same image.
    pub fn is_same(&self, other: &Attachment) -> bool {
        match (self, other) {
            (
                Attachment::Texture {
                    texture,
                    level,
                    side,
                    ..
                },
                Attachment::Texture {
                    texture: other,
                    level: other_level,
                    side: other_side,
                    ..
                },
            ) => Rc::ptr_eq(texture, other) && level == other_level && side == other_side,
            (Attachment::Renderbuffer(own), Attachment::Renderbuffer(other)) => {
                Rc::ptr_eq(own, other)
            }
            _ => false,
        }
    }

    /// Tells the face of its object.
    pub fn visit(&self, see: &mut dyn FnMut(usize)) {
        match self {
            Attachment::Texture { texture, .. } => visit(texture, see),
            Attachment::Renderbuffer(buffer) => visit(buffer, see),
        }
    }
}

/// The images a framebuffer has.
#[derive(Clone, Debug, Default)]
pub struct Attachments {
    /// The colors.
    pub colors: [Option<Attachment>; COLORS],
    /// The depth.
    pub depth: Option<Attachment>,
    /// The stencil.
    pub stencil: Option<Attachment>,
    /// Both, as WebGL 1 has a place of its own for them.
    pub both: Option<Attachment>,
    /// The attachment each output goes to, or `NONE`.
    pub outputs: Vec<u32>,
    /// The attachment that is read, or `NONE`.
    pub reads: u32,
}

/// A framebuffer.
#[derive(Debug, Default)]
pub struct Framebuffer {
    /// What all objects have.
    pub tag: Tag,
    /// Its images.
    pub images: RefCell<Attachments>,
}

impl Object for Framebuffer {
    fn tag(&self) -> &Tag {
        &self.tag
    }

    fn visit(&self, visit: &mut dyn FnMut(usize)) {
        let images = self.images.borrow();
        let others = [&images.depth, &images.stencil, &images.both];
        for own in images.colors.iter().chain(others).flatten() {
            own.visit(visit);
        }
    }
}

/// A shader.
#[derive(Debug, Default)]
pub struct Shader {
    /// What all objects have.
    pub tag: Tag,
    /// Whether it is for pixels.
    pub is_fragment: bool,
    /// Its text.
    pub source: RefCell<String>,
    /// The text that was compiled.
    pub compiled: RefCell<String>,
    /// The checked shader.
    pub code: RefCell<Option<Arc<shader::Shader>>>,
    /// What was wrong with it.
    pub log: RefCell<String>,
    /// How many programs it belongs to.
    pub uses: Cell<u32>,
    /// Whether it is deleted once it belongs to none.
    pub is_doomed: Cell<bool>,
}

impl Shader {
    /// Returns what it works on.
    pub fn stage(&self) -> Stage {
        if self.is_fragment {
            Stage::Fragment
        } else {
            Stage::Vertex
        }
    }
}

/// A program as it was linked.
#[derive(Clone, Debug)]
pub struct Linked {
    /// The code.
    pub code: Arc<shader::Program>,
    /// The values of uniforms.
    pub words: Arc<Vec<u32>>,
    /// The units of samplers.
    pub units: Arc<Vec<u32>>,
    /// The binding of each block.
    pub bindings: Vec<u32>,
    /// Where the number of the draw call goes among the values.
    pub draw_number: Option<usize>,
    /// Whether the single color goes to all pictures.
    pub is_spread: bool,
    /// Whether outputs are written to a single buffer.
    pub is_together: bool,
}

/// A program.
#[derive(Debug, Default)]
pub struct Program {
    /// What all objects have.
    pub tag: Tag,
    /// The shaders for vertices and pixels.
    pub shaders: RefCell<[Option<Rc<Shader>>; 2]>,
    /// The places asked for attributes.
    pub places: RefCell<Vec<(String, u32)>>,
    /// The outputs to be written to buffers, and whether to a single one.
    pub captured: RefCell<(Vec<String>, bool)>,
    /// The program, if it was linked.
    pub linked: RefCell<Option<Linked>>,
    /// What was wrong with it.
    pub log: RefCell<String>,
    /// Whether the last check succeeded.
    pub is_valid: Cell<bool>,
    /// Whether the last attempt to link it succeeded.
    pub is_linked: Cell<bool>,
    /// How often it was linked, which makes places of uniforms invalid.
    pub turns: Cell<u32>,
    /// How many contexts and transform feedbacks use it.
    pub uses: Cell<u32>,
    /// Whether it is deleted once none does.
    pub is_doomed: Cell<bool>,
}

impl Object for Program {
    const IS_CODE: bool = true;

    fn tag(&self) -> &Tag {
        &self.tag
    }

    fn visit(&self, see: &mut dyn FnMut(usize)) {
        for shader in self.shaders.borrow().iter().flatten() {
            visit(shader, see);
        }
    }
}

/// Where an attribute of vertices comes from.
#[derive(Clone, Debug)]
pub struct Pointer {
    /// Whether it comes from a buffer.
    pub is_on: bool,
    /// The buffer.
    pub buffer: Option<Rc<Buffer>>,
    /// How many numbers there are.
    pub size: u32,
    /// Their type.
    pub kind: u32,
    /// Whether whole numbers become fractions.
    pub is_fraction: bool,
    /// Whether they stay whole.
    pub is_whole: bool,
    /// The bytes between vertices, or 0 if they follow each other.
    pub stride: u32,
    /// Where the first one is.
    pub offset: u64,
    /// How many copies share a value, or 0 if each vertex has its own.
    pub divisor: u32,
}

impl Default for Pointer {
    fn default() -> Pointer {
        Pointer {
            is_on: false,
            buffer: None,
            size: 4,
            kind: FLOAT,
            is_fraction: false,
            is_whole: false,
            stride: 0,
            offset: 0,
            divisor: 0,
        }
    }
}

impl Pointer {
    /// Returns the bytes of a value.
    pub fn bytes(&self) -> usize {
        match self.kind {
            BYTE | UNSIGNED_BYTE => self.size as usize,
            SHORT | UNSIGNED_SHORT | HALF_FLOAT => self.size as usize * 2,
            INT_2_10_10_10_REV | UNSIGNED_INT_2_10_10_10_REV => 4,
            _ => self.size as usize * 4,
        }
    }

    /// Returns the bytes from a value to the next.
    pub fn step(&self) -> usize {
        match self.stride {
            0 => self.bytes(),
            stride => stride as usize,
        }
    }
}

/// Where the attributes of vertices come from.
#[derive(Debug, Default)]
pub struct VertexArray {
    /// What all objects have.
    pub tag: Tag,
    /// The attributes.
    pub pointers: RefCell<[Pointer; ATTRIBUTES]>,
    /// The buffer with indexes.
    pub elements: RefCell<Option<Rc<Buffer>>>,
}

impl Object for VertexArray {
    fn tag(&self) -> &Tag {
        &self.tag
    }

    fn visit(&self, see: &mut dyn FnMut(usize)) {
        let pointers = self.pointers.borrow();
        for buffer in pointers.iter().filter_map(|own| own.buffer.as_ref()) {
            visit(buffer, see);
        }
        if let Some(buffer) = &*self.elements.borrow() {
            visit(buffer, see);
        }
    }
}

/// A question about what is drawn.
#[derive(Debug, Default)]
pub struct Query {
    /// What all objects have.
    pub tag: Tag,
    /// What it asks for, or 0 before it began.
    pub target: Cell<u32>,
    /// Counts samples that pass.
    pub counter: RefCell<Arc<AtomicU64>>,
    /// Counts shapes that were written.
    pub shapes: Cell<u64>,
    /// Whether it runs.
    pub is_running: Cell<bool>,
    /// The turn of the program it ended in.
    pub turn: Cell<u64>,
}

/// A place in the order of commands.
#[derive(Debug, Default)]
pub struct Sync {
    /// What all objects have.
    pub tag: Tag,
    /// The turn of the program it was made in.
    pub turn: Cell<u64>,
}

/// A part of a buffer that is bound to a numbered place.
#[derive(Clone, Debug, Default)]
pub struct Range {
    /// The buffer.
    pub buffer: Option<Rc<Buffer>>,
    /// The first byte.
    pub offset: usize,
    /// How many bytes there are, or nothing for the rest of the buffer.
    pub size: Option<usize>,
}

impl Range {
    /// Returns how many bytes of its buffer it has.
    pub fn length(&self) -> usize {
        let whole = self.buffer.as_ref().map_or(0, |buffer| buffer.size());
        let rest = whole.saturating_sub(self.offset);
        self.size.map_or(rest, |size| size.min(rest))
    }
}

/// Buffers the outputs of vertices are written to.
#[derive(Debug, Default)]
pub struct Feedback {
    /// What all objects have.
    pub tag: Tag,
    /// The buffers.
    pub ranges: RefCell<[Range; STREAMS]>,
    /// The kind of shapes while it runs.
    pub mode: Cell<Option<u32>>,
    /// Whether it pauses.
    pub is_paused: Cell<bool>,
    /// How many vertices were written.
    pub written: Cell<usize>,
    /// The program it runs with.
    pub program: RefCell<Option<Rc<Program>>>,
}

impl Object for Feedback {
    fn tag(&self) -> &Tag {
        &self.tag
    }

    fn visit(&self, see: &mut dyn FnMut(usize)) {
        for range in &*self.ranges.borrow() {
            if let Some(buffer) = &range.buffer {
                visit(buffer, see);
            }
        }
        if let Some(program) = &*self.program.borrow() {
            visit(program, see);
        }
    }
}

/// The place of a uniform.
#[derive(Clone, Debug)]
pub struct Location {
    /// The program.
    pub program: Rc<Program>,
    /// How often it had been linked.
    pub turn: u32,
    /// The number of the uniform.
    pub uniform: usize,
    /// The element of a list.
    pub element: u32,
}

/// Returns the format of an image of an attachment.
pub fn format_of(attachment: &Attachment) -> Option<&'static Format> {
    attachment.image().map(|image| image.format)
}
