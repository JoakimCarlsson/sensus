//! Turns values of programs into those that WebGL works with, and back.

use super::{Own, wrap_as};
use crate::form::attribute;
use crate::idl::Interface;
use crate::object::data;
use crate::picture::{is_complete, with_picture};
use crate::pixels::{BitmapData, PixelData, shift};
use crate::reflect::parse_integer;
use crate::web::Web;
use dom::{NodeRef, name};
use gl::Answer;
use gl::names::*;
use gl::object::Object;
use gl::{Colors, Handle, Picture};
use image::{Deep, Space};
use js::buffer::{Element, ViewData};
use js::object::Obj;
use js::value::{Result, Thrown, Value};
use paint::{Surface, premultiply, unpremultiply};
use std::rc::Rc;
use std::sync::Arc;

/// Returns a number, or 0 for what is missing.
pub fn number(args: &[Value], at: usize) -> f64 {
    let value = args.get(at).copied().unwrap_or(Value::UNDEFINED);
    match value.as_int() {
        Some(own) => own.into(),
        None => value.as_number().unwrap_or(0.0),
    }
}

/// Returns an argument as a number with a sign.
pub fn int(args: &[Value], at: usize) -> i32 {
    number(args, at) as i32
}

/// Returns an argument as a number without a sign.
pub fn uint(args: &[Value], at: usize) -> u32 {
    number(args, at) as u32
}

/// Returns an argument as a long number.
pub fn long(args: &[Value], at: usize) -> i64 {
    number(args, at) as i64
}

/// Returns an argument as a fraction.
pub fn float(args: &[Value], at: usize) -> f32 {
    number(args, at) as f32
}

/// Returns an argument as a truth value.
pub fn flag(args: &[Value], at: usize) -> bool {
    args.get(at) == Some(&Value::TRUE)
}

/// Returns the object of a context an argument stands for.
pub fn own<T: Object + 'static>(args: &[Value], at: usize) -> Option<Rc<T>> {
    let object = args.get(at)?.as_object()?;
    data::<Own<T>>(&object).map(|own| own.0.clone())
}

/// Returns the numbers of a list of texts or numbers that was converted.
pub fn list(args: &[Value], at: usize) -> Vec<Value> {
    let list = args.get(at).and_then(|value| value.as_object());
    list.map_or(Vec::new(), |list| list.dense().to_vec())
}

/// Returns a list of numbers.
pub fn uints(args: &[Value], at: usize) -> Vec<u32> {
    let list = list(args, at);
    list.iter()
        .map(|own| own.as_number().unwrap_or(0.0) as u32)
        .collect()
}

/// Returns a list of texts.
pub fn texts(web: &Web, args: &[Value], at: usize) -> Vec<String> {
    list(args, at).iter().map(|own| web.string(*own)).collect()
}

/// The bytes of a buffer, typed array or data view and the type of its
/// numbers, which is 0 if there is none.
pub struct Bytes {
    /// The first byte.
    start: *mut u8,
    /// How many there are.
    pub length: usize,
    /// The type of the numbers.
    pub kind: u32,
    /// The bytes of a number.
    pub unit: usize,
}

impl Bytes {
    /// Returns those an argument stands for.
    pub fn of(web: &Web, args: &[Value], at: usize) -> Option<Bytes> {
        let value = *args.get(at)?;
        let (buffer, offset, length) = web.bytes_of(value)?;
        let buffer = buffer.data::<js::buffer::BufferData>()?;
        let object = value.as_object()?;
        let element = object.data::<ViewData>().map(|view| view.element);
        let kind = match element {
            Some(Element::Int8) => BYTE,
            Some(Element::Uint8 | Element::Uint8Clamped) => UNSIGNED_BYTE,
            Some(Element::Int16) => SHORT,
            Some(Element::Uint16) => UNSIGNED_SHORT,
            Some(Element::Int32) => INT,
            Some(Element::Uint32) => UNSIGNED_INT,
            Some(Element::Float32) => FLOAT,
            _ => 0,
        };
        Some(Bytes {
            start: if length == 0 {
                std::ptr::null_mut()
            } else {
                unsafe { buffer.start().add(offset) }
            },
            length,
            kind,
            unit: element.map_or(1, Element::size),
        })
    }

    /// Leaves only a part, which is given in numbers. A length of 0 stands for
    /// all that follow. Returns nothing if they are not there.
    pub fn part(mut self, offset: u64, length: u32) -> Option<Bytes> {
        let count = (self.length / self.unit) as u64;
        let left = count.checked_sub(offset)?;
        let length = if length == 0 { left } else { length.into() };
        if length > left {
            return None;
        }
        if length > 0 {
            self.start = unsafe { self.start.add(offset as usize * self.unit) };
        }
        self.length = length as usize * self.unit;
        Some(self)
    }

    /// Returns the bytes.
    ///
    /// # Safety
    ///
    /// No program may run while they are in use.
    pub unsafe fn get(&self) -> &[u8] {
        if self.length == 0 {
            return &[];
        }
        unsafe { std::slice::from_raw_parts(self.start, self.length) }
    }

    /// Returns the bytes to be changed.
    ///
    /// # Safety
    ///
    /// No program may run while they are in use.
    pub unsafe fn get_mut(&mut self) -> &mut [u8] {
        if self.length == 0 {
            return &mut [];
        }
        unsafe { std::slice::from_raw_parts_mut(self.start, self.length) }
    }
}

/// Hands a list of numbers over, as the bits of `f32` if they are fractions.
/// It is a typed array or an array that was converted; `offset` and `length`
/// pick a part. The function is given nothing if that part is not there.
pub fn with_words<R>(
    web: &Web,
    args: &[Value],
    at: usize,
    is_float: bool,
    (offset, length): (u64, u32),
    run: impl FnOnce(Option<&[u32]>) -> R,
) -> R {
    if let Some(bytes) = Bytes::of(web, args, at) {
        let Some(part) = bytes.part(offset, length) else {
            return run(None);
        };
        let bytes = unsafe { part.get() };
        let (start, words, _) = unsafe { bytes.align_to::<u32>() };
        debug_assert!(start.is_empty());
        return run(Some(words));
    }
    let object = args.get(at).and_then(|value| value.as_object());
    let words: Vec<u32> = object.map_or(Vec::new(), |object| {
        let numbers = object
            .dense()
            .iter()
            .map(|own| own.as_number().unwrap_or(0.0));
        if is_float {
            numbers.map(|own| (own as f32).to_bits()).collect()
        } else {
            numbers.map(|own| own as i64 as u32).collect()
        }
    });
    let start = usize::try_from(offset).unwrap_or(usize::MAX);
    let end = match length {
        0 => words.len(),
        length => start.saturating_add(length as usize),
    };
    run(words.get(start..end))
}

/// Makes the object that stands for one of a context.
fn handle(web: &Web, object: &Handle) -> Value {
    match object {
        Handle::Buffer(own) => wrap_as(web, own, Interface::named("WebGLBuffer")),
        Handle::Framebuffer(own) => wrap_as(web, own, Interface::named("WebGLFramebuffer")),
        Handle::Program(own) => wrap_as(web, own, Interface::named("WebGLProgram")),
        Handle::Query(own) => wrap_as(web, own, Interface::named("WebGLQuery")),
        Handle::Renderbuffer(own) => wrap_as(web, own, Interface::named("WebGLRenderbuffer")),
        Handle::Sampler(own) => wrap_as(web, own, Interface::named("WebGLSampler")),
        Handle::Shader(own) => wrap_as(web, own, Interface::named("WebGLShader")),
        Handle::Sync(own) => wrap_as(web, own, Interface::named("WebGLSync")),
        Handle::Texture(own) => wrap_as(web, own, Interface::named("WebGLTexture")),
        Handle::Feedback(own) => wrap_as(web, own, Interface::named("WebGLTransformFeedback")),
        Handle::VertexArray(own) => wrap_as(web, own, Interface::named("WebGLVertexArrayObject")),
    }
}

/// Makes a typed array of numbers.
fn typed(web: &Web, element: Element, words: impl ExactSizeIterator<Item = u32>) -> Result {
    let array = web.new_typed_of(element, words.len(), None)?;
    if let Some(view) = array.data::<ViewData>() {
        for (at, word) in words.enumerate() {
            let [one, two, three, four] = word.to_ne_bytes();
            view.put(at, [one, two, three, four, 0, 0, 0, 0]);
        }
    }
    Ok(array.into())
}

/// Turns an answer into a value.
///
/// # Errors
///
/// Fails if there is no memory for a typed array.
pub fn value(web: &Web, answer: Answer) -> Result {
    Ok(match answer {
        Answer::Null => Value::NULL,
        Answer::Bool(own) => own.into(),
        Answer::Bools(own) => {
            let own: Vec<Value> = own.into_iter().map(Value::from).collect();
            web.new_array(&own).into()
        }
        Answer::Number(own) => Value::number(own),
        Answer::Ints(own) => {
            return typed(web, Element::Int32, own.into_iter().map(|own| own as u32));
        }
        Answer::Uints(own) => return typed(web, Element::Uint32, own.into_iter()),
        Answer::Floats(own) => {
            return typed(web, Element::Float32, own.into_iter().map(f32::to_bits));
        }
        Answer::List(own) => {
            let own: Vec<Value> = own.into_iter().map(Value::number).collect();
            web.new_array(&own).into()
        }
        Answer::Text(own) => web.text(&own),
        Answer::Object(own) => handle(web, &own),
    })
}

/// Returns the document of the picture of an element that is made of shapes and
/// whether programs may look at it.
fn vector_of(node: NodeRef) -> Option<(NodeRef, bool)> {
    let found = with_picture(node, |shown| {
        let loaded = shown.loaded.as_ref()?;
        Some((loaded.vector?, loaded.is_clean))
    });
    found.flatten()
}

/// Reports whether an argument is a picture that is still loading.
pub fn is_loading(web: &Web, args: &[Value], at: usize) -> bool {
    let node = args.get(at).and_then(|source| web.as_node(*source));
    node.is_some_and(|node| node.is_html(name::img) && !is_complete(node))
}

/// Fails because programs may not look at pixels.
fn fail_origin(web: &Web) -> Thrown {
    let message = "The source is not from the origin of the page and may not be loaded.";
    web.fail_dom("SecurityError", message)
}

/// Pixels of the page that go to a texture.
pub struct Pixels {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// The pixels, if they are multiplied by alpha.
    surface: Arc<Surface>,
    /// The pixels, if they are not.
    raw: Option<Vec<[u8; 4]>>,
    /// The pixels with all their bits, instead of the others.
    deep: Option<Deep>,
    /// Whether they are given as they are, whatever the context was told.
    is_fixed: Option<bool>,
}

impl Pixels {
    /// Returns those an argument stands for, or nothing if it has none. The
    /// colors of pictures with more than 8 bits keep them if `space` tells
    /// which ones they are to be. `is_plain` tells whether what files say about
    /// their colors does not count.
    ///
    /// # Errors
    ///
    /// Fails if programs may not look at them.
    pub fn of(
        web: &Web,
        args: &[Value],
        at: usize,
        space: Option<Space>,
        is_plain: bool,
    ) -> Result<Option<Pixels>> {
        let source = args.get(at).copied().unwrap_or(Value::UNDEFINED);
        let object: Option<Obj> = source.as_object();
        if let Some(pixels) = object.as_ref().and_then(data::<PixelData>) {
            return Ok(pixels.pixels().map(|raw| Pixels {
                width: pixels.width,
                height: pixels.height,
                surface: Arc::default(),
                raw: Some(raw),
                deep: None,
                is_fixed: None,
            }));
        }
        if let Some(node) = web.as_node(source).filter(|node| node.is_html(name::img))
            && let Some((document, is_clean)) = vector_of(node)
        {
            if !is_clean {
                return Err(fail_origin(web));
            }
            return Ok(Pixels::drawn(web, node, document));
        }
        if let Some(space) = space
            && let Some(node) = web.as_node(source).filter(|node| node.is_html(name::img))
            && let Some(loaded) = with_picture(node, |shown| shown.loaded.clone()).flatten()
            && loaded.is_clean
            && let Some(deep) = loaded.deep(space)
        {
            return Ok(Some(Pixels {
                width: deep.width,
                height: deep.height,
                surface: Arc::default(),
                raw: None,
                deep: Some(deep),
                is_fixed: None,
            }));
        }
        if is_plain
            && let Some(node) = web.as_node(source).filter(|node| node.is_html(name::img))
            && let Some(loaded) = with_picture(node, |shown| shown.loaded.clone()).flatten()
            && loaded.is_clean
            && let Some(bitmap) = loaded.plain()
        {
            return Ok(Some(Pixels {
                width: bitmap.width,
                height: bitmap.height,
                surface: Arc::default(),
                raw: Some(bitmap.pixels),
                deep: None,
                is_fixed: None,
            }));
        }
        let Ok(found) = web.drawable(source) else {
            web.take_exception();
            return Ok(None);
        };
        let Some(found) = found else {
            return Ok(None);
        };
        if !found.is_clean {
            return Err(fail_origin(web));
        }
        let bitmap = object.as_ref().and_then(data::<BitmapData>);
        let raw = object.and_then(|object| web.plain_pixels(object, &found.surface));
        Ok(Some(Pixels {
            width: found.surface.width,
            height: found.surface.height,
            surface: found.surface,
            raw,
            deep: None,
            is_fixed: bitmap.map(|bitmap| bitmap.is_multiplied),
        }))
    }

    /// Draws the picture made of shapes of an element. One without a size has no
    /// pixels.
    fn drawn(web: &Web, node: NodeRef, document: NodeRef) -> Option<Pixels> {
        let given = |local| {
            let value = attribute(node, local).and_then(|value| parse_integer(&value));
            value
                .filter(|value| (0..=16384).contains(value))
                .map(|value| value as f64)
        };
        let given = (given(name::width), given(name::height));
        let (natural, size) =
            with_picture(node, |shown| (shown.natural(), shown.vector_size(given)))?;
        let is_large = |own: &(f64, f64)| own.0 >= 0.5 && own.1 >= 0.5;
        let Some(size) = size.filter(is_large) else {
            return Some(Pixels {
                width: 0,
                height: 0,
                surface: Arc::default(),
                raw: None,
                deep: None,
                is_fixed: None,
            });
        };
        let own = natural
            .and_then(|own| own.width.zip(own.height))
            .unwrap_or(size);
        let side = |side: f64| side.round().clamp(1.0, 8192.0) as u32;
        let surface = web.draw_still(document, own, (side(size.0), side(size.1)));
        Some(Pixels {
            width: surface.width,
            height: surface.height,
            surface,
            raw: None,
            deep: None,
            is_fixed: None,
        })
    }

    /// Turns the colors into those of Display P3. A bitmap keeps its own, and
    /// those with all their bits were read so.
    pub fn widen(&mut self) {
        if self.is_fixed.is_some() || self.deep.is_some() {
            return;
        }
        let mut known = vec![None; 4096];
        let mut change = |pixel: [u8; 4], run: &dyn Fn([u8; 4]) -> [u8; 4]| {
            let place = u32::from_ne_bytes(pixel).wrapping_mul(0x9e37_79b1) >> 20;
            match known[place as usize] {
                Some((own, made)) if own == pixel => made,
                _ => {
                    let made = run(pixel);
                    known[place as usize] = Some((pixel, made));
                    made
                }
            }
        };
        if let Some(raw) = &mut self.raw {
            for pixel in raw {
                *pixel = change(*pixel, &|pixel| shift(pixel, true));
            }
            return;
        }
        for pixel in &mut Arc::make_mut(&mut self.surface).pixels {
            *pixel = change(*pixel, &|pixel| {
                premultiply(shift(unpremultiply(pixel), true))
            });
        }
    }

    /// Returns them as a context takes them. `has_part` tells whether it leaves
    /// some out as it was told to.
    pub fn picture(&self, gl: &gl::Context, has_part: bool) -> Picture<'_> {
        let colors = match &self.deep {
            Some(deep) => Colors::Numbers(&deep.pixels),
            None => Colors::Bytes(self.raw.as_ref().unwrap_or(&self.surface.pixels)),
        };
        Picture {
            colors,
            width: self.width,
            height: self.height,
            is_multiplied: self.raw.is_none() && self.deep.is_none(),
            multiplies: self.is_fixed.unwrap_or(gl.unpacking.multiplies),
            is_flipped: self.is_fixed.is_none() && gl.unpacking.is_flipped,
            has_part,
        }
    }
}
