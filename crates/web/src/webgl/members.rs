//! The members of what WebGL has.

use super::values::*;
use super::{
    ActiveData, ContextData, Drawing, LocationData, POWERS, PrecisionData, data, with, wrap_as,
};
use crate::bind::{Class, both, call};
use crate::codecs::frame::FrameData;
use crate::idl::Interface;
use crate::web::Web;
use gl::names::*;
use gl::object::*;
use gl::{Active, Answer, Call, Given, Layout, Location, Sink, Source, Values};
use image::Space;
use js::object::Obj;
use js::value::{Result, Value};
use std::rc::Rc;

/// Runs a function that gives nothing.
fn run(web: &Web, this: Obj, work: impl FnOnce(&mut gl::Context)) -> Result {
    with(web, this, work);
    Ok(Value::UNDEFINED)
}

/// Runs a function that gives an answer, which is `null` for a lost context.
fn ask(web: &Web, this: Obj, work: impl FnOnce(&mut gl::Context) -> Answer) -> Result {
    value(web, with(web, this, work).unwrap_or(Answer::Null))
}

/// Does something with an object, unless there is none.
fn on<T: Object + 'static>(
    web: &Web,
    this: Obj,
    args: &[Value],
    work: fn(&mut gl::Context, &Rc<T>),
) -> Result {
    run(web, this, |gl| {
        if let Some(own) = own(args, 0) {
            work(gl, &own);
        }
    })
}

/// Reports whether an object is one of the context.
fn is_known<T: Object + 'static>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let Some(own) = own::<T>(args, 0) else {
        return Ok(Value::FALSE);
    };
    let known = with(web, this, |gl| gl.is_known(&own));
    Ok(known.unwrap_or(false).into())
}

/// Makes an object. Those of a lost context do nothing.
fn make<T: Object + Default + 'static>(
    web: &Web,
    this: Obj,
    interface: &str,
    work: fn(&gl::Context) -> Rc<T>,
) -> Result {
    let made = with(web, this, |gl| work(gl)).unwrap_or_default();
    let interface = Interface::find(interface.as_bytes()).expect("the interface is known");
    Ok(wrap_as(web, &made, interface))
}

/// `createShader`
fn new_shader(web: &Web, this: Obj, args: &[Value]) -> Result {
    let made = with(web, this, |gl| gl.new_shader(uint(args, 0)));
    let made = made.unwrap_or_else(|| Some(Rc::default()));
    let interface = Interface::named("WebGLShader");
    Ok(made.map_or(Value::NULL, |made| wrap_as(web, &made, interface)))
}

/// `fenceSync`
fn new_sync(web: &Web, this: Obj, args: &[Value]) -> Result {
    let made = with(web, this, |gl| gl.new_sync(uint(args, 0), uint(args, 1))).flatten();
    let interface = Interface::named("WebGLSync");
    Ok(made.map_or(Value::NULL, |made| wrap_as(web, &made, interface)))
}

/// `clientWaitSync`
fn wait_sync(web: &Web, this: Obj, args: &[Value]) -> Result {
    let result = own(args, 0).and_then(|sync| {
        with(web, this, |gl| {
            gl.wait_sync(&sync, uint(args, 1), number(args, 2))
        })
    });
    Ok(result.unwrap_or(WAIT_FAILED).into())
}

/// Returns one of the lists of a program.
fn active(
    web: &Web,
    this: Obj,
    args: &[Value],
    work: fn(&mut gl::Context, &Rc<Program>, u32) -> Option<Active>,
) -> Result {
    let program = own(args, 0);
    let found = program.and_then(|own| with(web, this, |gl| work(gl, &own, uint(args, 1)))?);
    let interface = Interface::named("WebGLActiveInfo");
    Ok(found.map_or(Value::NULL, |found| {
        web.new_platform(interface, ActiveData(found)).into()
    }))
}

/// Returns the place of a uniform that is to be changed.
fn location(args: &[Value]) -> Option<Obj> {
    args.first()?.as_object()
}

/// Changes a uniform.
fn set_uniform(web: &Web, this: Obj, args: &[Value], given: Given) -> Result {
    let object = location(args);
    let place = object.as_ref().and_then(data::<LocationData>);
    run(web, this, |gl| {
        gl.set_uniform(place.map(|own| &own.0), given)
    })
}

/// Returns an argument as the bits of a number of a type.
fn word(args: &[Value], at: usize, kind: u32) -> u32 {
    match kind {
        FLOAT => float(args, at).to_bits(),
        INT => int(args, at) as u32,
        _ => uint(args, at),
    }
}

/// `uniform1f` and those like it.
fn uniform<const N: usize>(web: &Web, this: Obj, args: &[Value], kind: u32) -> Result {
    let words: [u32; N] = std::array::from_fn(|at| word(args, at + 1, kind));
    let given = Given {
        words: &words,
        kind,
        shape: (1, N as u8),
        is_transposed: false,
    };
    set_uniform(web, this, args, given)
}

/// Returns the part of a list the arguments from a place on name.
fn part(args: &[Value], at: usize) -> (u64, u32) {
    (long(args, at) as u64, uint(args, at + 1))
}

/// `uniform1fv` and those like it.
fn uniform_list(web: &Web, this: Obj, args: &[Value], rows: u8, kind: u32) -> Result {
    with_words(web, args, 1, kind == FLOAT, part(args, 2), |words| {
        let given = Given {
            words: words.unwrap_or_default(),
            kind,
            shape: (1, rows),
            is_transposed: false,
        };
        set_uniform(web, this, args, given)
    })
}

/// `uniformMatrix2fv` and those like it.
fn uniform_matrix(web: &Web, this: Obj, args: &[Value], shape: (u8, u8)) -> Result {
    with_words(web, args, 2, true, part(args, 3), |words| {
        let is_transposed = flag(args, 1);
        let is_modern = super::is_version(this, true);
        if is_transposed && !is_modern {
            return run(web, this, |gl| {
                gl.fail(INVALID_VALUE, "uniformMatrix: transpose must be false");
            });
        }
        let given = Given {
            words: words.unwrap_or_default(),
            kind: FLOAT,
            shape,
            is_transposed,
        };
        set_uniform(web, this, args, given)
    })
}

/// `vertexAttrib1f` and those like it.
fn attribute<const N: usize>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let mut words = [0, 0, 0, 1f32.to_bits()];
    for (at, word) in words.iter_mut().enumerate().take(N) {
        *word = float(args, at + 1).to_bits();
    }
    run(web, this, |gl| gl.set_constant(uint(args, 0), words, FLOAT))
}

/// `vertexAttrib1fv` and those like it.
fn attribute_list(web: &Web, this: Obj, args: &[Value], size: usize, kind: u32) -> Result {
    with_words(web, args, 1, kind == FLOAT, (0, 0), |given| {
        run(web, this, |gl| {
            let Some(given) = given.and_then(|given| given.get(..size)) else {
                gl.fail(INVALID_VALUE, "vertexAttrib: the array is too small");
                return;
            };
            let mut words = [0, 0, 0, 1f32.to_bits()];
            words[..size].copy_from_slice(given);
            gl.set_constant(uint(args, 0), words, kind);
        })
    })
}

/// `clearBufferfv` and those like it.
fn clear_buffer(web: &Web, this: Obj, args: &[Value], kind: u32) -> Result {
    let start = (long(args, 3) as u64, 0);
    with_words(web, args, 2, kind == FLOAT, start, |given| {
        run(web, this, |gl| {
            let buffer = uint(args, 0);
            let size = if buffer == COLOR { 4 } else { 1 };
            let Some(given) = given.and_then(|given| given.get(..size)) else {
                gl.fail(INVALID_VALUE, "clearBuffer: the array is too small");
                return;
            };
            let mut words = [0; 4];
            words[..size].copy_from_slice(given);
            let values = match kind {
                FLOAT => Values::Floats(words.map(f32::from_bits)),
                INT => Values::Ints(words.map(|word| word as i32)),
                _ => Values::Uints(words),
            };
            gl.clear_buffer(buffer, int(args, 1), values);
        })
    })
}

/// `bufferData`
fn buffer_data(web: &Web, this: Obj, args: &[Value]) -> Result {
    let (target, usage) = (uint(args, 0), uint(args, 2));
    if args[1].is_number() {
        return run(web, this, |gl| gl.size_buffer(target, long(args, 1), usage));
    }
    let bytes = Bytes::of(web, args, 1);
    run(web, this, |gl| {
        let Some(bytes) = bytes else {
            gl.fail(INVALID_VALUE, "bufferData: no data");
            return;
        };
        let bytes = if args.len() > 3 {
            let (offset, length) = part(args, 3);
            bytes.part(offset, length)
        } else {
            Some(bytes)
        };
        match bytes {
            Some(bytes) => gl.fill_buffer(target, unsafe { bytes.get() }, usage),
            None => gl.fail(INVALID_VALUE, "bufferData: the part exceeds the data"),
        }
    })
}

/// `bufferSubData`
fn buffer_sub_data(web: &Web, this: Obj, args: &[Value]) -> Result {
    let bytes = Bytes::of(web, args, 2);
    run(web, this, |gl| {
        let bytes = bytes.and_then(|bytes| {
            if args.len() > 3 {
                let (offset, length) = part(args, 3);
                bytes.part(offset, length)
            } else {
                Some(bytes)
            }
        });
        match bytes {
            Some(bytes) => {
                gl.change_buffer(uint(args, 0), long(args, 1), unsafe { bytes.get() });
            }
            None => gl.fail(INVALID_VALUE, "bufferSubData: the part exceeds the data"),
        }
    })
}

/// `getBufferSubData`
fn get_buffer_data(web: &Web, this: Obj, args: &[Value]) -> Result {
    let bytes = Bytes::of(web, args, 2);
    run(web, this, |gl| {
        let (offset, length) = part(args, 3);
        match bytes.and_then(|bytes| bytes.part(offset, length)) {
            Some(mut bytes) => {
                gl.read_buffer_data(uint(args, 0), long(args, 1), unsafe { bytes.get_mut() });
            }
            None => gl.fail(
                INVALID_VALUE,
                "getBufferSubData: the part exceeds the array",
            ),
        }
    })
}

/// `readPixels`
fn read_pixels(web: &Web, this: Obj, args: &[Value]) -> Result {
    let area = [0, 1, 2, 3].map(|at| int(args, at));
    let layout = Layout {
        base: uint(args, 4),
        kind: uint(args, 5),
    };
    if args[6].is_number() {
        let sink = Sink::Buffer(long(args, 6));
        return run(web, this, |gl| gl.read_pixels(area, layout, sink));
    }
    let bytes = Bytes::of(web, args, 6);
    run(web, this, |gl| {
        let Some(bytes) = bytes else {
            gl.fail(INVALID_VALUE, "readPixels: there is no array");
            return;
        };
        let Some(mut bytes) = bytes.part(long(args, 7) as u64, 0) else {
            gl.fail(INVALID_VALUE, "readPixels: the offset exceeds the array");
            return;
        };
        let kind = bytes.kind;
        let sink = Sink::Bytes(unsafe { bytes.get_mut() }, kind);
        gl.read_pixels(area, layout, sink);
    })
}

/// Reports whether texels of a type have more than 8 bits, so that Chrome keeps
/// those of pictures.
fn is_deep(kind: u32) -> bool {
    matches!(
        kind,
        FLOAT
            | HALF_FLOAT
            | HALF_FLOAT_OES
            | UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
    )
}

/// Where the texels an argument stands for come from.
enum Origin {
    /// The page.
    Pixels(Pixels),
    /// An array.
    Bytes(Bytes),
    /// A buffer, from a byte on.
    Buffer(i64),
    /// Nowhere.
    None,
    /// A picture that is still loading, which changes nothing.
    Late,
    /// The part that was asked for is not there.
    Wrong,
    /// The source is a `VideoFrame` that was closed.
    Closed,
    /// A picture made of shapes without a size.
    Flat,
    /// The source has no pixels.
    Empty,
}

impl Origin {
    /// Reads an argument, which may be followed by where to start. The type of
    /// texels tells whether pictures keep more than 8 bits.
    ///
    /// # Errors
    ///
    /// Fails if programs may not look at the pixels.
    fn of(web: &Web, this: &Obj, args: &[Value], at: usize, kind: u32) -> Result<Origin> {
        let own = args[at];
        if own.is_number() {
            return Ok(Origin::Buffer(long(args, at)));
        }
        if own.is_nullish() {
            return Ok(Origin::None);
        }
        if let Some(bytes) = Bytes::of(web, args, at) {
            let part = bytes.part(long(args, at + 1) as u64, uint(args, at + 2));
            return Ok(part.map_or(Origin::Wrong, Origin::Bytes));
        }
        if is_loading(web, args, at) {
            return Ok(Origin::Late);
        }
        let object = own.as_object();
        let frame = object.as_ref().and_then(crate::object::data::<FrameData>);
        if frame.is_some_and(|frame| frame.shot().is_none()) {
            return Ok(Origin::Closed);
        }
        let is_wide = context(this).spaces[1].get() == "display-p3";
        let space = is_deep(kind).then(|| match drawing(this).gl.borrow().unpacking.conversion {
            NONE => Space::Own,
            _ if is_wide => Space::DisplayP3,
            _ => Space::Srgb,
        });
        let Some(mut pixels) = Pixels::of(web, args, at, space)? else {
            return Ok(Origin::Empty);
        };
        if pixels.width == 0 {
            return Ok(Origin::Flat);
        }
        if is_wide {
            pixels.widen();
        }
        Ok(Origin::Pixels(pixels))
    }

    /// Hands them over as a context takes them.
    fn pass(
        &self,
        gl: &mut gl::Context,
        has_part: bool,
        run: impl FnOnce(&mut gl::Context, Source),
    ) {
        match self {
            Origin::Pixels(pixels) => {
                let picture = pixels.picture(gl, has_part);
                run(gl, Source::Picture(picture));
            }
            Origin::Bytes(bytes) => run(gl, Source::Bytes(unsafe { bytes.get() }, bytes.kind)),
            Origin::Buffer(offset) => run(gl, Source::Buffer(*offset)),
            Origin::None => run(gl, Source::None),
            Origin::Wrong => {
                let error = if has_part {
                    INVALID_OPERATION
                } else {
                    INVALID_VALUE
                };
                gl.fail(error, "texture: the offset or length exceeds the array");
            }
            Origin::Empty if gl.has_unpack_buffer() => {
                gl.fail(INVALID_OPERATION, "texture: a PIXEL_UNPACK_BUFFER is bound");
            }
            Origin::Empty => gl.fail(INVALID_VALUE, "texture: the source has no pixels"),
            Origin::Closed => gl.fail(INVALID_OPERATION, "texture: the VideoFrame was closed"),
            Origin::Late | Origin::Flat => {}
        }
    }

    /// Returns the size of the pixels.
    fn size(&self) -> [i32; 3] {
        match self {
            Origin::Pixels(own) => [own.width as i32, own.height as i32, 1],
            _ => [0, 0, 1],
        }
    }
}

/// Reads a size, which has a depth if it `IS_SOLID`.
fn size<const IS_SOLID: bool>(args: &[Value], at: usize) -> [i32; 3] {
    let depth = if IS_SOLID { int(args, at + 2) } else { 1 };
    [int(args, at), int(args, at + 1), depth]
}

/// `texImage2D` and `texImage3D`
fn tex_image<const IS_SOLID: bool>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_short = args.len() == 6;
    let last = if is_short {
        5
    } else {
        8 + usize::from(IS_SOLID)
    };
    let layout = Layout {
        base: uint(args, last - 2),
        kind: uint(args, last - 1),
    };
    let given = Origin::of(web, &this, args, last, layout.kind)?;
    let (size, border) = if is_short {
        (given.size(), 0)
    } else {
        (size::<IS_SOLID>(args, 3), int(args, last - 3))
    };
    run(web, this, |gl| {
        let (target, level, internal) = (uint(args, 0), int(args, 1), int(args, 2) as u32);
        if !gl.is_for(uint(args, 0), IS_SOLID) {
            return;
        }
        if matches!(given, Origin::Flat) {
            gl.tex_nothing(target, level, layout);
            return;
        }
        given.pass(gl, !is_short, |gl, source| {
            gl.tex_image(target, level, internal, size, border, layout, source);
        });
    })
}

/// `texSubImage2D` and `texSubImage3D`
fn tex_sub_image<const IS_SOLID: bool>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_short = args.len() == 7;
    let last = if is_short {
        6
    } else {
        8 + 2 * usize::from(IS_SOLID)
    };
    let layout = Layout {
        base: uint(args, last - 2),
        kind: uint(args, last - 1),
    };
    let given = Origin::of(web, &this, args, last, layout.kind)?;
    let depth = usize::from(IS_SOLID);
    let at = [
        int(args, 2),
        int(args, 3),
        if IS_SOLID { int(args, 4) } else { 0 },
    ];
    let size = if is_short {
        given.size()
    } else {
        size::<IS_SOLID>(args, 4 + depth)
    };
    run(web, this, |gl| {
        if !gl.is_for(uint(args, 0), IS_SOLID) {
            return;
        }
        if matches!(given, Origin::Flat) {
            gl.tex_nothing(uint(args, 0), int(args, 1), layout);
            return;
        }
        given.pass(gl, !is_short, |gl, source| {
            gl.tex_sub_image(uint(args, 0), int(args, 1), at, size, layout, source);
        });
    })
}

/// `compressedTexImage2D` and `compressedTexImage3D`
fn compressed_image<const IS_SOLID: bool>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let last = 6 + usize::from(IS_SOLID);
    let is_buffer = args[last].is_number();
    let given = Origin::of(web, &this, args, last + usize::from(is_buffer), 0)?;
    let (size, border) = (size::<IS_SOLID>(args, 3), int(args, last - 1));
    let count = if is_buffer { int(args, last) } else { 0 };
    run(web, this, |gl| {
        let (target, level, internal) = (uint(args, 0), int(args, 1), uint(args, 2));
        if !gl.is_for(uint(args, 0), IS_SOLID) {
            return;
        }
        given.pass(gl, false, |gl, source| {
            gl.compressed_image(target, level, internal, size, border, source, count);
        });
    })
}

/// `compressedTexSubImage2D` and `compressedTexSubImage3D`
fn compressed_sub_image<const IS_SOLID: bool>(web: &Web, this: Obj, args: &[Value]) -> Result {
    let depth = usize::from(IS_SOLID);
    let last = 7 + 2 * depth;
    let is_buffer = args[last].is_number();
    let given = Origin::of(web, &this, args, last + usize::from(is_buffer), 0)?;
    let at = [
        int(args, 2),
        int(args, 3),
        if IS_SOLID { int(args, 4) } else { 0 },
    ];
    let size = size::<IS_SOLID>(args, 4 + depth);
    let count = if is_buffer { int(args, last) } else { 0 };
    run(web, this, |gl| {
        let (target, level, internal) = (uint(args, 0), int(args, 1), uint(args, last - 1));
        if !gl.is_for(uint(args, 0), IS_SOLID) {
            return;
        }
        given.pass(gl, false, |gl, source| {
            gl.compressed_sub_image(target, level, at, size, internal, source, count);
        });
    })
}

/// `shaderSource`
fn shader_source(web: &Web, this: Obj, args: &[Value]) -> Result {
    let text = web.string(args[1]);
    run(web, this, |gl| {
        if let Some(shader) = own(args, 0) {
            gl.set_source(&shader, &text);
        }
    })
}

/// Returns a text of an object that was not deleted.
fn text_of<T: Object + 'static>(
    web: &Web,
    this: Obj,
    args: &[Value],
    pick: fn(&T) -> String,
) -> Result {
    let own = own::<T>(args, 0);
    let text =
        own.and_then(|own| with(web, this, |gl| gl.owns(&own).then(|| pick(&own))).flatten());
    Ok(web.optional(text.as_deref()))
}

/// `getShaderSource`
fn shader_text(web: &Web, this: Obj, args: &[Value]) -> Result {
    text_of::<Shader>(web, this, args, |own| own.source.borrow().clone())
}

/// `getTranslatedShaderSource`
fn shader_translated(web: &Web, this: Obj, args: &[Value]) -> Result {
    text_of::<Shader>(web, this, args, |own| own.compiled.borrow().clone())
}

/// `getShaderInfoLog`
fn shader_log(web: &Web, this: Obj, args: &[Value]) -> Result {
    text_of::<Shader>(web, this, args, |own| own.log.borrow().clone())
}

/// `getProgramInfoLog`
fn program_log(web: &Web, this: Obj, args: &[Value]) -> Result {
    text_of::<Program>(web, this, args, |own| own.log.borrow().clone())
}

/// `getAttachedShaders`
fn attached_shaders(web: &Web, this: Obj, args: &[Value]) -> Result {
    let program = own(args, 0);
    let found = program.and_then(|own| with(web, this, |gl| gl.attached_shaders(&own))?);
    let Some(found) = found else {
        return Ok(Value::NULL);
    };
    let interface = Interface::named("WebGLShader");
    let list = web.new_array(&[]);
    for shader in &found {
        web.push(list, wrap_as(web, shader, interface));
    }
    Ok(list.into())
}

/// `getUniform`
fn get_uniform(web: &Web, this: Obj, args: &[Value]) -> Result {
    let object = args[1].as_object();
    let place = object.as_ref().and_then(data::<LocationData>);
    ask(web, this, |gl| match (own(args, 0), place) {
        (Some(program), Some(place)) => gl.uniform(&program, &place.0),
        _ => Answer::Null,
    })
}

/// `getUniformLocation`
fn uniform_location(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[1]);
    let program = own(args, 0);
    let found: Option<Location> =
        program.and_then(|own| with(web, this, |gl| gl.uniform_location(&own, &name))?);
    let interface = Interface::named("WebGLUniformLocation");
    Ok(found.map_or(Value::NULL, |found| {
        web.new_platform(interface, LocationData(found)).into()
    }))
}

/// Asks a program for the number of something with a name.
fn number_of<R>(
    web: &Web,
    this: Obj,
    args: &[Value],
    work: fn(&mut gl::Context, &Rc<Program>, &str) -> R,
) -> Option<R> {
    let name = web.string(args[1]);
    let program = own(args, 0)?;
    with(web, this, |gl| work(gl, &program, &name))
}

/// `getAttribLocation`
fn attribute_location(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = number_of(web, this, args, gl::Context::attribute_location);
    Ok(found.unwrap_or(-1).into())
}

/// `getFragDataLocation`
fn output_location(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = number_of(web, this, args, gl::Context::output_location);
    Ok(found.unwrap_or(-1).into())
}

/// `getUniformBlockIndex`
fn block_number(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = number_of(web, this, args, gl::Context::block_number);
    Ok(found.unwrap_or(INVALID_INDEX).into())
}

/// `bindAttribLocation`
fn place_attribute(web: &Web, this: Obj, args: &[Value]) -> Result {
    let name = web.string(args[2]);
    run(web, this, |gl| {
        if let Some(program) = own(args, 0) {
            gl.place_attribute(&program, uint(args, 1), &name);
        }
    })
}

/// `transformFeedbackVaryings`
fn set_captured(web: &Web, this: Obj, args: &[Value]) -> Result {
    let names = texts(web, args, 1);
    run(web, this, |gl| {
        if let Some(program) = own(args, 0) {
            gl.set_captured(&program, &names, uint(args, 2));
        }
    })
}

/// `getUniformIndices`
fn uniform_numbers(web: &Web, this: Obj, args: &[Value]) -> Result {
    let names = texts(web, args, 1);
    ask(web, this, |gl| {
        let program = own(args, 0);
        let found = program.and_then(|own| gl.uniform_numbers(&own, &names));
        found.map_or(Answer::Null, |found| {
            Answer::List(found.into_iter().map(f64::from).collect())
        })
    })
}

/// `getActiveUniformBlockName`
fn block_name(web: &Web, this: Obj, args: &[Value]) -> Result {
    ask(web, this, |gl| {
        let program = own(args, 0);
        let found = program.and_then(|own| gl.block_name(&own, uint(args, 1)));
        found.map_or(Answer::Null, Answer::Text)
    })
}

/// `getShaderPrecisionFormat`
fn precision(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = with(web, this, |gl| {
        let is_stage = matches!(uint(args, 0), VERTEX_SHADER | FRAGMENT_SHADER);
        let found = match uint(args, 1) {
            LOW_FLOAT | MEDIUM_FLOAT => Some([15, 15, 10]),
            HIGH_FLOAT => Some([127, 127, 23]),
            LOW_INT | MEDIUM_INT => Some([15, 14, 0]),
            HIGH_INT => Some([31, 30, 0]),
            _ => None,
        };
        let found = found.filter(|_| is_stage);
        if found.is_none() {
            gl.fail(INVALID_ENUM, "getShaderPrecisionFormat: invalid type");
        }
        found
    });
    let interface = Interface::named("WebGLShaderPrecisionFormat");
    Ok(found.flatten().map_or(Value::NULL, |found| {
        web.new_platform(interface, PrecisionData(found)).into()
    }))
}

/// `getVertexAttribOffset`
fn attribute_offset(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = with(web, this, |gl| {
        gl.attribute_offset(uint(args, 0), uint(args, 1))
    });
    Ok(Value::number(found.unwrap_or(0) as f64))
}

/// `checkFramebufferStatus`
fn framebuffer_status(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = with(web, this, |gl| gl.framebuffer_status(uint(args, 0)));
    Ok(found.unwrap_or(FRAMEBUFFER_UNSUPPORTED).into())
}

/// `isEnabled`
fn is_enabled(web: &Web, this: Obj, args: &[Value]) -> Result {
    let found = with(web, this, |gl| gl.is_enabled(uint(args, 0)));
    Ok(found.unwrap_or(false).into())
}

/// Returns the data of a context.
fn context(this: &Obj) -> &ContextData {
    data::<ContextData>(this).expect("the interface was checked")
}

/// Returns what draws for a context.
fn drawing(this: &Obj) -> &Drawing {
    &context(this).drawing
}

/// `isContextLost`
fn is_lost(_: &Web, this: Obj, _: &[Value]) -> Result {
    Ok(drawing(&this).is_lost.get().into())
}

/// `getSupportedExtensions`
fn supported_extensions(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = drawing(&this);
    if own.is_lost.get() {
        return Ok(Value::NULL);
    }
    let list = web.new_array(&[]);
    for name in gl::extension::names(own.wishes.settings.is_modern) {
        web.push(list, web.text(name));
    }
    Ok(list.into())
}

/// `getContextAttributes`
fn attributes(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = drawing(&this);
    if own.is_lost.get() {
        return Ok(Value::NULL);
    }
    let settings = own.wishes.settings;
    let made = web.object_with(&[
        ("alpha", settings.alpha.into()),
        ("antialias", settings.antialias.into()),
        ("depth", settings.depth.into()),
        ("desynchronized", own.wishes.is_hasty.into()),
        ("failIfMajorPerformanceCaveat", own.wishes.needs_card.into()),
        ("powerPreference", web.text(POWERS[own.wishes.power])),
        ("premultipliedAlpha", settings.is_multiplied.into()),
        ("preserveDrawingBuffer", settings.is_kept.into()),
        ("stencil", settings.stencil.into()),
        ("xrCompatible", Value::FALSE),
    ]);
    Ok(made.into())
}

/// Returns a side of the drawing buffer.
fn side(this: Obj, at: usize) -> Result {
    Ok(drawing(&this).gl.borrow().size()[at].into())
}

/// Changes the color space of the drawing buffer or of textures.
fn set_space(web: &Web, this: Obj, args: &[Value], at: usize) -> Result {
    let is_wide = web.string(args[0]) == "display-p3";
    let name = if is_wide { "display-p3" } else { "srgb" };
    context(&this).spaces[at].set(name);
    Ok(Value::UNDEFINED)
}

/// Draws several times with lists of numbers. Each list is followed by where to
/// start in it; `places` are the arguments with the lists of first vertices or
/// offsets, of counts and of copies.
fn multi_draw(
    web: &Web,
    this: Obj,
    args: &[Value],
    places: [Option<usize>; 3],
    kind: Option<usize>,
    count: usize,
) -> Result {
    let times = int(args, count);
    let read = |place: Option<usize>| {
        let Some(place) = place else {
            return Some(Vec::new());
        };
        let part = (long(args, place + 1) as u64, 0);
        with_words(web, args, place, false, part, |words| {
            words?.get(..times as usize).map(<[u32]>::to_vec)
        })
    };
    if times < 0 {
        return run(web, this, |gl| {
            gl.fail(INVALID_VALUE, "multiDraw: negative drawcount")
        });
    }
    let lists = places.map(read);
    run(web, this, |gl| {
        let [Some(firsts), Some(counts), Some(copies)] = lists else {
            gl.fail(INVALID_OPERATION, "multiDraw: drawcount exceeds a list");
            return;
        };
        for at in 0..times as usize {
            gl.draw_number = at as u32;
            gl.draw(Call {
                mode: uint(args, 0),
                first: i64::from(firsts[at] as i32),
                count: counts[at] as i32,
                indexes: kind.map(|kind| uint(args, kind)),
                copies: copies.get(at).map(|own| *own as i32),
            });
        }
        gl.draw_number = 0;
    })
}

/// Both versions of contexts.
const BOTH: &str = "WebGLRenderingContext WebGL2RenderingContext";

/// Extensions with functions that contexts of the newer version have
/// themselves.
const EXTENSIONS: &str = "ANGLE_instanced_arrays OES_vertex_array_object WEBGL_draw_buffers \
                          OES_draw_buffers_indexed WEBGL_debug_shaders";

/// What only stands for something of a context.
const OBJECTS: &str = "WebGLObject WebGLBuffer WebGLFramebuffer WebGLProgram WebGLQuery \
                       WebGLRenderbuffer WebGLSampler WebGLShader WebGLSync WebGLTexture \
                       WebGLTransformFeedback WebGLUniformLocation WebGLVertexArrayObject";

/// Returns the data of a `WebGLActiveInfo`.
fn info(this: &Obj) -> &Active {
    &data::<ActiveData>(this)
        .expect("the interface was checked")
        .0
}

/// Returns the data of a `WebGLShaderPrecisionFormat`.
fn range(this: Obj, at: usize) -> Result {
    let own = data::<PrecisionData>(&this).expect("the interface was checked");
    Ok(own.0[at].into())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        BOTH,
        &[
            call("canvas", |_, this, _| Ok(context(&this).owner.into())),
            call("drawingBufferWidth", |_, this, _| side(this, 0)),
            call("drawingBufferHeight", |_, this, _| side(this, 1)),
            call("drawingBufferFormat", |_, this, _| {
                let has_alpha = drawing(&this).wishes.settings.alpha;
                Ok(if has_alpha { RGBA8 } else { RGB8 }.into())
            }),
            call("drawingBufferStorage", |web, this, args| {
                let [format, width, height] =
                    [0, 1, 2].map(|at| args[at].as_number().unwrap_or(0.0));
                with(web, this, |gl| {
                    gl.store([width, height].map(|side| side as u32), format as u32)
                });
                Ok(Value::UNDEFINED)
            }),
            both(
                "drawingBufferColorSpace",
                |web, this, _| Ok(web.text(context(&this).spaces[0].get())),
                |web, this, args| set_space(web, this, args, 0),
            ),
            both(
                "unpackColorSpace",
                |web, this, _| Ok(web.text(context(&this).spaces[1].get())),
                |web, this, args| set_space(web, this, args, 1),
            ),
            call("activeTexture", |web, this, args| {
                run(web, this, |gl| gl.set_active(uint(args, 0)))
            }),
            call("blendColor", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_color([0, 1, 2, 3].map(|at| float(args, at)))
                })
            }),
            call("blendEquation", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_equation(None, [uint(args, 0); 2])
                })
            }),
            call("blendEquationSeparate", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_equation(None, [uint(args, 0), uint(args, 1)])
                })
            }),
            call("blendFunc", |web, this, args| {
                run(web, this, |gl| {
                    let (from, to) = (uint(args, 0), uint(args, 1));
                    gl.set_blend_func(None, [from, to, from, to]);
                })
            }),
            call("blendFuncSeparate", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_func(None, [0, 1, 2, 3].map(|at| uint(args, at)))
                })
            }),
            call("clear", |web, this, args| {
                run(web, this, |gl| gl.clear(uint(args, 0)))
            }),
            call("clearColor", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_clear_color([0, 1, 2, 3].map(|at| float(args, at)))
                })
            }),
            call("clearDepth", |web, this, args| {
                run(web, this, |gl| gl.set_clear_depth(float(args, 0)))
            }),
            call("clearStencil", |web, this, args| {
                run(web, this, |gl| gl.set_clear_stencil(int(args, 0)))
            }),
            call("colorMask", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_color_mask(None, [0, 1, 2, 3].map(|at| flag(args, at)))
                })
            }),
            call("cullFace", |web, this, args| {
                run(web, this, |gl| gl.set_cull_face(uint(args, 0)))
            }),
            call("depthFunc", |web, this, args| {
                run(web, this, |gl| gl.set_depth_func(uint(args, 0)))
            }),
            call("depthMask", |web, this, args| {
                run(web, this, |gl| gl.set_depth_mask(flag(args, 0)))
            }),
            call("depthRange", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_depth_range(float(args, 0), float(args, 1))
                })
            }),
            call("disable", |web, this, args| {
                run(web, this, |gl| gl.set_enabled(uint(args, 0), false))
            }),
            call("enable", |web, this, args| {
                run(web, this, |gl| gl.set_enabled(uint(args, 0), true))
            }),
            call("disableVertexAttribArray", |web, this, args| {
                run(web, this, |gl| gl.set_attribute_on(uint(args, 0), false))
            }),
            call("enableVertexAttribArray", |web, this, args| {
                run(web, this, |gl| gl.set_attribute_on(uint(args, 0), true))
            }),
            call("frontFace", |web, this, args| {
                run(web, this, |gl| gl.set_front_face(uint(args, 0)))
            }),
            call("generateMipmap", |web, this, args| {
                run(web, this, |gl| gl.generate_mipmap(uint(args, 0)))
            }),
            call("hint", |web, this, args| {
                run(web, this, |gl| gl.set_hint(uint(args, 0), uint(args, 1)))
            }),
            call("lineWidth", |web, this, args| {
                run(web, this, |gl| gl.set_line_width(float(args, 0)))
            }),
            call("pixelStorei", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_pixel_store(uint(args, 0), int(args, 1))
                })
            }),
            call("polygonOffset", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_polygon_offset(float(args, 0), float(args, 1))
                })
            }),
            call("sampleCoverage", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_sample_coverage(float(args, 0), flag(args, 1))
                })
            }),
            call("scissor", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_box(true, [0, 1, 2, 3].map(|at| int(args, at)))
                })
            }),
            call("viewport", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_box(false, [0, 1, 2, 3].map(|at| int(args, at)))
                })
            }),
            call("stencilFunc", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_stencil_func(FRONT_AND_BACK, uint(args, 0), int(args, 1), uint(args, 2));
                })
            }),
            call("stencilFuncSeparate", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_stencil_func(uint(args, 0), uint(args, 1), int(args, 2), uint(args, 3));
                })
            }),
            call("stencilMask", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_stencil_mask(FRONT_AND_BACK, uint(args, 0))
                })
            }),
            call("stencilMaskSeparate", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_stencil_mask(uint(args, 0), uint(args, 1))
                })
            }),
            call("stencilOp", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_stencil_op(FRONT_AND_BACK, [0, 1, 2].map(|at| uint(args, at)))
                })
            }),
            call("stencilOpSeparate", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_stencil_op(uint(args, 0), [1, 2, 3].map(|at| uint(args, at)))
                })
            }),
            call("texParameterf", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_tex_parameter(uint(args, 0), uint(args, 1), float(args, 2))
                })
            }),
            call("texParameteri", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_tex_parameter(uint(args, 0), uint(args, 1), int(args, 2) as f32)
                })
            }),
            call("renderbufferStorage", |web, this, args| {
                run(web, this, |gl| {
                    gl.renderbuffer_storage(
                        uint(args, 0),
                        0,
                        uint(args, 1),
                        [int(args, 2), int(args, 3)],
                    );
                })
            }),
            call("renderbufferStorageMultisample", |web, this, args| {
                run(web, this, |gl| {
                    let size = [int(args, 3), int(args, 4)];
                    gl.renderbuffer_storage(uint(args, 0), int(args, 1), uint(args, 2), size);
                })
            }),
            call("bindBuffer", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_buffer(uint(args, 0), own(args, 1).as_ref())
                })
            }),
            call("bindFramebuffer", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_framebuffer(uint(args, 0), own(args, 1).as_ref())
                })
            }),
            call("bindRenderbuffer", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_renderbuffer(uint(args, 0), own(args, 1).as_ref())
                })
            }),
            call("bindTexture", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_texture(uint(args, 0), own(args, 1).as_ref())
                })
            }),
            call("bindSampler", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_sampler(uint(args, 0), own(args, 1).as_ref())
                })
            }),
            call("bindVertexArray", |web, this, args| {
                run(web, this, |gl| gl.bind_vertex_array(own(args, 0).as_ref()))
            }),
            call("bindTransformFeedback", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_feedback(uint(args, 0), own(args, 1).as_ref())
                })
            }),
            call("bindBufferBase", |web, this, args| {
                run(web, this, |gl| {
                    gl.bind_buffer_range(uint(args, 0), uint(args, 1), own(args, 2).as_ref(), None);
                })
            }),
            call("bindBufferRange", |web, this, args| {
                run(web, this, |gl| {
                    let part = Some((long(args, 3), long(args, 4)));
                    gl.bind_buffer_range(uint(args, 0), uint(args, 1), own(args, 2).as_ref(), part);
                })
            }),
            call("framebufferRenderbuffer", |web, this, args| {
                run(web, this, |gl| {
                    let buffer = own(args, 3);
                    gl.framebuffer_renderbuffer(
                        uint(args, 0),
                        uint(args, 1),
                        uint(args, 2),
                        buffer.as_ref(),
                    );
                })
            }),
            call("framebufferTexture2D", |web, this, args| {
                run(web, this, |gl| {
                    let texture = own(args, 3);
                    let (target, place, kind) = (uint(args, 0), uint(args, 1), uint(args, 2));
                    gl.framebuffer_texture(target, place, kind, texture.as_ref(), int(args, 4));
                })
            }),
            call("framebufferTextureLayer", |web, this, args| {
                run(web, this, |gl| {
                    let texture = own(args, 2);
                    let (level, layer) = (int(args, 3), int(args, 4));
                    gl.framebuffer_layer(
                        uint(args, 0),
                        uint(args, 1),
                        texture.as_ref(),
                        level,
                        layer,
                    );
                })
            }),
            call("copyTexImage2D", |web, this, args| {
                run(web, this, |gl| {
                    let (from, size) = ([int(args, 3), int(args, 4)], [int(args, 5), int(args, 6)]);
                    let (target, level, internal) = (uint(args, 0), int(args, 1), uint(args, 2));
                    gl.copy_tex_image(target, level, internal, from, size, int(args, 7));
                })
            }),
            call("copyTexSubImage2D", |web, this, args| {
                run(web, this, |gl| {
                    let at = [int(args, 2), int(args, 3), 0];
                    let (from, size) = ([int(args, 4), int(args, 5)], [int(args, 6), int(args, 7)]);
                    if !gl.is_for(uint(args, 0), false) {
                        return;
                    }
                    gl.copy_tex_sub_image(uint(args, 0), int(args, 1), at, from, size);
                })
            }),
            call("copyTexSubImage3D", |web, this, args| {
                run(web, this, |gl| {
                    let at = [int(args, 2), int(args, 3), int(args, 4)];
                    let (from, size) = ([int(args, 5), int(args, 6)], [int(args, 7), int(args, 8)]);
                    if !gl.is_for(uint(args, 0), true) {
                        return;
                    }
                    gl.copy_tex_sub_image(uint(args, 0), int(args, 1), at, from, size);
                })
            }),
            call("texStorage2D", |web, this, args| {
                run(web, this, |gl| {
                    let size = [int(args, 3), int(args, 4), 1];
                    if !gl.is_for(uint(args, 0), false) {
                        return;
                    }
                    gl.tex_storage(uint(args, 0), int(args, 1), uint(args, 2), size);
                })
            }),
            call("texStorage3D", |web, this, args| {
                run(web, this, |gl| {
                    let size = [int(args, 3), int(args, 4), int(args, 5)];
                    if !gl.is_for(uint(args, 0), true) {
                        return;
                    }
                    gl.tex_storage(uint(args, 0), int(args, 1), uint(args, 2), size);
                })
            }),
            call("readBuffer", |web, this, args| {
                run(web, this, |gl| gl.read_buffer(uint(args, 0)))
            }),
            call("blitFramebuffer", |web, this, args| {
                run(web, this, |gl| {
                    let corners = |from: usize| [0, 1, 2, 3].map(|at| int(args, from + at));
                    gl.blit(corners(0), corners(4), uint(args, 8), uint(args, 9));
                })
            }),
            call("invalidateFramebuffer", |web, this, args| {
                run(web, this, |gl| {
                    gl.invalidate(uint(args, 0), &uints(args, 1), None)
                })
            }),
            call("invalidateSubFramebuffer", |web, this, args| {
                run(web, this, |gl| {
                    let size = Some([int(args, 4), int(args, 5)]);
                    gl.invalidate(uint(args, 0), &uints(args, 1), size);
                })
            }),
            call("copyBufferSubData", |web, this, args| {
                run(web, this, |gl| {
                    let (start, at, size) = (long(args, 2), long(args, 3), long(args, 4));
                    gl.copy_buffer(uint(args, 0), uint(args, 1), start, at, size);
                })
            }),
            call("clearBufferfi", |web, this, args| {
                run(web, this, |gl| {
                    gl.clear_deep(uint(args, 0), int(args, 1), float(args, 2), int(args, 3))
                })
            }),
            call("drawBuffers", |web, this, args| {
                run(web, this, |gl| gl.draw_buffers(&uints(args, 0)))
            }),
            call("endQuery", |web, this, args| {
                run(web, this, |gl| gl.end_query(uint(args, 0)))
            }),
            call("beginTransformFeedback", |web, this, args| {
                run(web, this, |gl| gl.begin_feedback(uint(args, 0)))
            }),
            call("vertexAttribDivisor", |web, this, args| {
                run(web, this, |gl| gl.set_divisor(uint(args, 0), uint(args, 1)))
            }),
            call("vertexAttribPointer", |web, this, args| {
                run(web, this, |gl| {
                    let (size, kind, stride) = (int(args, 1), uint(args, 2), int(args, 4));
                    let (is_fraction, offset) = (flag(args, 3), long(args, 5));
                    gl.set_pointer(
                        uint(args, 0),
                        size,
                        kind,
                        is_fraction,
                        false,
                        stride,
                        offset,
                    );
                })
            }),
            call("vertexAttribIPointer", |web, this, args| {
                run(web, this, |gl| {
                    let (size, kind, stride) = (int(args, 1), uint(args, 2), int(args, 3));
                    gl.set_pointer(
                        uint(args, 0),
                        size,
                        kind,
                        false,
                        true,
                        stride,
                        long(args, 4),
                    );
                })
            }),
            call("vertexAttribI4i", |web, this, args| {
                run(web, this, |gl| {
                    let words = [1, 2, 3, 4].map(|at| int(args, at) as u32);
                    gl.set_constant(uint(args, 0), words, INT);
                })
            }),
            call("vertexAttribI4ui", |web, this, args| {
                run(web, this, |gl| {
                    let words = [1, 2, 3, 4].map(|at| uint(args, at));
                    gl.set_constant(uint(args, 0), words, UNSIGNED_INT);
                })
            }),
            call("finish", |web, this, _| run(web, this, |gl| gl.finish())),
            call("flush", |web, this, _| run(web, this, |_| ())),
            call("endTransformFeedback", |web, this, _| {
                run(web, this, |gl| gl.end_feedback())
            }),
            call("pauseTransformFeedback", |web, this, _| {
                run(web, this, |gl| gl.pause_feedback(true))
            }),
            call("resumeTransformFeedback", |web, this, _| {
                run(web, this, |gl| gl.pause_feedback(false))
            }),
            call("deleteBuffer", |web, this, args| {
                on(web, this, args, gl::Context::delete_buffer)
            }),
            call("deleteFramebuffer", |web, this, args| {
                on(web, this, args, gl::Context::delete_framebuffer)
            }),
            call("deleteProgram", |web, this, args| {
                on(web, this, args, gl::Context::delete_program)
            }),
            call("deleteRenderbuffer", |web, this, args| {
                on(web, this, args, gl::Context::delete_renderbuffer)
            }),
            call("deleteShader", |web, this, args| {
                on(web, this, args, gl::Context::delete_shader)
            }),
            call("deleteTexture", |web, this, args| {
                on(web, this, args, gl::Context::delete_texture)
            }),
            call("deleteQuery", |web, this, args| {
                on(web, this, args, gl::Context::delete_query)
            }),
            call("deleteSampler", |web, this, args| {
                on(web, this, args, gl::Context::delete_sampler)
            }),
            call("deleteSync", |web, this, args| {
                on(web, this, args, gl::Context::delete_sync)
            }),
            call("deleteTransformFeedback", |web, this, args| {
                on(web, this, args, gl::Context::delete_feedback)
            }),
            call("deleteVertexArray", |web, this, args| {
                on(web, this, args, gl::Context::delete_vertex_array)
            }),
            call("compileShader", |web, this, args| {
                on(web, this, args, gl::Context::compile)
            }),
            call("linkProgram", |web, this, args| {
                on(web, this, args, gl::Context::link)
            }),
            call("validateProgram", |web, this, args| {
                on(web, this, args, gl::Context::validate)
            }),
            call("isBuffer", is_known::<Buffer>),
            call("isFramebuffer", is_known::<Framebuffer>),
            call("isProgram", is_known::<Program>),
            call("isRenderbuffer", is_known::<Renderbuffer>),
            call("isShader", is_known::<Shader>),
            call("isTexture", is_known::<Texture>),
            call("isQuery", is_known::<Query>),
            call("isSampler", is_known::<Sampler>),
            call("isSync", is_known::<Sync>),
            call("isTransformFeedback", is_known::<Feedback>),
            call("isVertexArray", is_known::<VertexArray>),
            call("createBuffer", |web, this, _| {
                make(web, this, "WebGLBuffer", gl::Context::new_buffer)
            }),
            call("createFramebuffer", |web, this, _| {
                make(web, this, "WebGLFramebuffer", gl::Context::new_framebuffer)
            }),
            call("createProgram", |web, this, _| {
                make(web, this, "WebGLProgram", gl::Context::new_program)
            }),
            call("createRenderbuffer", |web, this, _| {
                make(
                    web,
                    this,
                    "WebGLRenderbuffer",
                    gl::Context::new_renderbuffer,
                )
            }),
            call("createTexture", |web, this, _| {
                make(web, this, "WebGLTexture", gl::Context::new_texture)
            }),
            call("createQuery", |web, this, _| {
                make(web, this, "WebGLQuery", gl::Context::new_query)
            }),
            call("createSampler", |web, this, _| {
                make(web, this, "WebGLSampler", gl::Context::new_sampler)
            }),
            call("createTransformFeedback", |web, this, _| {
                make(
                    web,
                    this,
                    "WebGLTransformFeedback",
                    gl::Context::new_feedback,
                )
            }),
            call("createVertexArray", |web, this, _| {
                make(
                    web,
                    this,
                    "WebGLVertexArrayObject",
                    gl::Context::new_vertex_array,
                )
            }),
            call("attachShader", |web, this, args| {
                run(web, this, |gl| {
                    if let (Some(program), Some(shader)) = (own(args, 0), own(args, 1)) {
                        gl.attach_shader(&program, &shader);
                    }
                })
            }),
            call("detachShader", |web, this, args| {
                run(web, this, |gl| {
                    if let (Some(program), Some(shader)) = (own(args, 0), own(args, 1)) {
                        gl.detach_shader(&program, &shader);
                    }
                })
            }),
            call("useProgram", |web, this, args| {
                run(web, this, |gl| gl.use_program(own(args, 0).as_ref()))
            }),
            call("beginQuery", |web, this, args| {
                run(web, this, |gl| {
                    if let Some(query) = own(args, 1) {
                        gl.begin_query(uint(args, 0), &query);
                    }
                })
            }),
            call("samplerParameteri", |web, this, args| {
                run(web, this, |gl| {
                    if let Some(sampler) = own(args, 0) {
                        gl.set_sampler_parameter(&sampler, uint(args, 1), int(args, 2) as f32);
                    }
                })
            }),
            call("samplerParameterf", |web, this, args| {
                run(web, this, |gl| {
                    if let Some(sampler) = own(args, 0) {
                        gl.set_sampler_parameter(&sampler, uint(args, 1), float(args, 2));
                    }
                })
            }),
            call("waitSync", |web, this, args| {
                run(web, this, |gl| {
                    if let Some(sync) = own(args, 0) {
                        gl.check_sync(&sync, uint(args, 1), number(args, 2));
                    }
                })
            }),
            call("uniformBlockBinding", |web, this, args| {
                run(web, this, |gl| {
                    if let Some(program) = own(args, 0) {
                        gl.bind_block(&program, uint(args, 1), uint(args, 2));
                    }
                })
            }),
            call("getBufferParameter", |web, this, args| {
                ask(web, this, |gl| {
                    gl.buffer_parameter(uint(args, 0), uint(args, 1))
                })
            }),
            call("getParameter", |web, this, args| {
                ask(web, this, |gl| gl.parameter(uint(args, 0)))
            }),
            call("getFramebufferAttachmentParameter", |web, this, args| {
                ask(web, this, |gl| {
                    gl.attachment_parameter(uint(args, 0), uint(args, 1), uint(args, 2))
                })
            }),
            call("getRenderbufferParameter", |web, this, args| {
                ask(web, this, |gl| {
                    gl.renderbuffer_parameter(uint(args, 0), uint(args, 1))
                })
            }),
            call("getTexParameter", |web, this, args| {
                ask(web, this, |gl| {
                    gl.tex_parameter(uint(args, 0), uint(args, 1))
                })
            }),
            call("getVertexAttrib", |web, this, args| {
                ask(web, this, |gl| {
                    gl.attribute_parameter(uint(args, 0), uint(args, 1))
                })
            }),
            call("getInternalformatParameter", |web, this, args| {
                ask(web, this, |gl| {
                    gl.format_parameter(uint(args, 0), uint(args, 1), uint(args, 2))
                })
            }),
            call("getIndexedParameter", |web, this, args| {
                ask(web, this, |gl| {
                    gl.indexed_parameter(uint(args, 0), uint(args, 1))
                })
            }),
            call("getQuery", |web, this, args| {
                ask(web, this, |gl| {
                    let found = gl.query(uint(args, 0), uint(args, 1));
                    Answer::from(&found)
                })
            }),
            call("getProgramParameter", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.program_parameter(&own, uint(args, 1)),
                    None => Answer::Null,
                })
            }),
            call("getShaderParameter", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.shader_parameter(&own, uint(args, 1)),
                    None => Answer::Null,
                })
            }),
            call("getQueryParameter", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.query_parameter(&own, uint(args, 1)),
                    None => Answer::Null,
                })
            }),
            call("getSamplerParameter", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.sampler_parameter(&own, uint(args, 1)),
                    None => Answer::Null,
                })
            }),
            call("getSyncParameter", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.sync_parameter(&own, uint(args, 1)),
                    None => Answer::Null,
                })
            }),
            call("getActiveUniforms", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.uniforms_parameter(&own, &uints(args, 1), uint(args, 2)),
                    None => Answer::Null,
                })
            }),
            call("getActiveUniformBlockParameter", |web, this, args| {
                ask(web, this, |gl| match own(args, 0) {
                    Some(own) => gl.block_parameter(&own, uint(args, 1), uint(args, 2)),
                    None => Answer::Null,
                })
            }),
            call("getActiveAttrib", |web, this, args| {
                active(web, this, args, gl::Context::active_attribute)
            }),
            call("getActiveUniform", |web, this, args| {
                active(web, this, args, gl::Context::active_uniform)
            }),
            call("getTransformFeedbackVarying", |web, this, args| {
                active(web, this, args, gl::Context::active_captured)
            }),
            call("uniform1f", |web, this, args| {
                uniform::<1>(web, this, args, FLOAT)
            }),
            call("uniform1i", |web, this, args| {
                uniform::<1>(web, this, args, INT)
            }),
            call("uniform1ui", |web, this, args| {
                uniform::<1>(web, this, args, UNSIGNED_INT)
            }),
            call("uniform1fv", |web, this, args| {
                uniform_list(web, this, args, 1, FLOAT)
            }),
            call("uniform1iv", |web, this, args| {
                uniform_list(web, this, args, 1, INT)
            }),
            call("uniform1uiv", |web, this, args| {
                uniform_list(web, this, args, 1, UNSIGNED_INT)
            }),
            call("vertexAttrib1f", |web, this, args| {
                attribute::<1>(web, this, args)
            }),
            call("vertexAttrib1fv", |web, this, args| {
                attribute_list(web, this, args, 1, FLOAT)
            }),
            call("uniform2f", |web, this, args| {
                uniform::<2>(web, this, args, FLOAT)
            }),
            call("uniform2i", |web, this, args| {
                uniform::<2>(web, this, args, INT)
            }),
            call("uniform2ui", |web, this, args| {
                uniform::<2>(web, this, args, UNSIGNED_INT)
            }),
            call("uniform2fv", |web, this, args| {
                uniform_list(web, this, args, 2, FLOAT)
            }),
            call("uniform2iv", |web, this, args| {
                uniform_list(web, this, args, 2, INT)
            }),
            call("uniform2uiv", |web, this, args| {
                uniform_list(web, this, args, 2, UNSIGNED_INT)
            }),
            call("vertexAttrib2f", |web, this, args| {
                attribute::<2>(web, this, args)
            }),
            call("vertexAttrib2fv", |web, this, args| {
                attribute_list(web, this, args, 2, FLOAT)
            }),
            call("uniform3f", |web, this, args| {
                uniform::<3>(web, this, args, FLOAT)
            }),
            call("uniform3i", |web, this, args| {
                uniform::<3>(web, this, args, INT)
            }),
            call("uniform3ui", |web, this, args| {
                uniform::<3>(web, this, args, UNSIGNED_INT)
            }),
            call("uniform3fv", |web, this, args| {
                uniform_list(web, this, args, 3, FLOAT)
            }),
            call("uniform3iv", |web, this, args| {
                uniform_list(web, this, args, 3, INT)
            }),
            call("uniform3uiv", |web, this, args| {
                uniform_list(web, this, args, 3, UNSIGNED_INT)
            }),
            call("vertexAttrib3f", |web, this, args| {
                attribute::<3>(web, this, args)
            }),
            call("vertexAttrib3fv", |web, this, args| {
                attribute_list(web, this, args, 3, FLOAT)
            }),
            call("uniform4f", |web, this, args| {
                uniform::<4>(web, this, args, FLOAT)
            }),
            call("uniform4i", |web, this, args| {
                uniform::<4>(web, this, args, INT)
            }),
            call("uniform4ui", |web, this, args| {
                uniform::<4>(web, this, args, UNSIGNED_INT)
            }),
            call("uniform4fv", |web, this, args| {
                uniform_list(web, this, args, 4, FLOAT)
            }),
            call("uniform4iv", |web, this, args| {
                uniform_list(web, this, args, 4, INT)
            }),
            call("uniform4uiv", |web, this, args| {
                uniform_list(web, this, args, 4, UNSIGNED_INT)
            }),
            call("vertexAttrib4f", |web, this, args| {
                attribute::<4>(web, this, args)
            }),
            call("vertexAttrib4fv", |web, this, args| {
                attribute_list(web, this, args, 4, FLOAT)
            }),
            call("vertexAttribI4iv", |web, this, args| {
                attribute_list(web, this, args, 4, INT)
            }),
            call("vertexAttribI4uiv", |web, this, args| {
                attribute_list(web, this, args, 4, UNSIGNED_INT)
            }),
            call("uniformMatrix2fv", |web, this, args| {
                uniform_matrix(web, this, args, (2, 2))
            }),
            call("uniformMatrix2x3fv", |web, this, args| {
                uniform_matrix(web, this, args, (2, 3))
            }),
            call("uniformMatrix2x4fv", |web, this, args| {
                uniform_matrix(web, this, args, (2, 4))
            }),
            call("uniformMatrix3x2fv", |web, this, args| {
                uniform_matrix(web, this, args, (3, 2))
            }),
            call("uniformMatrix3fv", |web, this, args| {
                uniform_matrix(web, this, args, (3, 3))
            }),
            call("uniformMatrix3x4fv", |web, this, args| {
                uniform_matrix(web, this, args, (3, 4))
            }),
            call("uniformMatrix4x2fv", |web, this, args| {
                uniform_matrix(web, this, args, (4, 2))
            }),
            call("uniformMatrix4x3fv", |web, this, args| {
                uniform_matrix(web, this, args, (4, 3))
            }),
            call("uniformMatrix4fv", |web, this, args| {
                uniform_matrix(web, this, args, (4, 4))
            }),
            call("clearBufferfv", |web, this, args| {
                clear_buffer(web, this, args, FLOAT)
            }),
            call("clearBufferiv", |web, this, args| {
                clear_buffer(web, this, args, INT)
            }),
            call("clearBufferuiv", |web, this, args| {
                clear_buffer(web, this, args, UNSIGNED_INT)
            }),
            call("drawArrays", |web, this, args| {
                run(web, this, |gl| {
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 1),
                        count: int(args, 2),
                        indexes: None,
                        copies: None,
                    })
                })
            }),
            call("drawElements", |web, this, args| {
                run(web, this, |gl| {
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 3),
                        count: int(args, 1),
                        indexes: Some(uint(args, 2)),
                        copies: None,
                    })
                })
            }),
            call("drawArraysInstanced", |web, this, args| {
                run(web, this, |gl| {
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 1),
                        count: int(args, 2),
                        indexes: None,
                        copies: Some(int(args, 3)),
                    })
                })
            }),
            call("drawElementsInstanced", |web, this, args| {
                run(web, this, |gl| {
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 3),
                        count: int(args, 1),
                        indexes: Some(uint(args, 2)),
                        copies: Some(int(args, 4)),
                    })
                })
            }),
            call("drawRangeElements", |web, this, args| {
                run(web, this, |gl| {
                    if uint(args, 2) < uint(args, 1) {
                        gl.fail(INVALID_VALUE, "drawRangeElements: end is less than start");
                        return;
                    }
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 5),
                        count: int(args, 3),
                        indexes: Some(uint(args, 4)),
                        copies: None,
                    });
                })
            }),
            call("bufferData", buffer_data),
            call("bufferSubData", buffer_sub_data),
            call("getBufferSubData", get_buffer_data),
            call("readPixels", read_pixels),
            call("shaderSource", shader_source),
            call("getShaderSource", shader_text),
            call("getShaderInfoLog", shader_log),
            call("getProgramInfoLog", program_log),
            call("getAttachedShaders", attached_shaders),
            call("getUniform", get_uniform),
            call("getUniformLocation", uniform_location),
            call("getAttribLocation", attribute_location),
            call("getFragDataLocation", output_location),
            call("bindAttribLocation", place_attribute),
            call("transformFeedbackVaryings", set_captured),
            call("getUniformIndices", uniform_numbers),
            call("getUniformBlockIndex", block_number),
            call("getActiveUniformBlockName", block_name),
            call("getShaderPrecisionFormat", precision),
            call("getVertexAttribOffset", attribute_offset),
            call("checkFramebufferStatus", framebuffer_status),
            call("isEnabled", is_enabled),
            call("isContextLost", is_lost),
            call("getError", super::take_error),
            call("getExtension", super::get_extension),
            call("getSupportedExtensions", supported_extensions),
            call("getContextAttributes", attributes),
            call("createShader", new_shader),
            call("fenceSync", new_sync),
            call("clientWaitSync", wait_sync),
            call("compressedTexSubImage2D", compressed_sub_image::<false>),
            call("compressedTexSubImage3D", compressed_sub_image::<true>),
            call("compressedTexImage2D", compressed_image::<false>),
            call("compressedTexImage3D", compressed_image::<true>),
            call("texImage2D", tex_image::<false>),
            call("texImage3D", tex_image::<true>),
            call("texSubImage2D", tex_sub_image::<false>),
            call("texSubImage3D", tex_sub_image::<true>),
        ],
    ),
    (
        EXTENSIONS,
        &[
            call("bindVertexArrayOES", |web, this, args| {
                run(web, this, |gl| gl.bind_vertex_array(own(args, 0).as_ref()))
            }),
            call("drawBuffersWEBGL", |web, this, args| {
                run(web, this, |gl| gl.draw_buffers(&uints(args, 0)))
            }),
            call("vertexAttribDivisorANGLE", |web, this, args| {
                run(web, this, |gl| gl.set_divisor(uint(args, 0), uint(args, 1)))
            }),
            call("enableiOES", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_enabled_at(uint(args, 0), uint(args, 1), true)
                })
            }),
            call("disableiOES", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_enabled_at(uint(args, 0), uint(args, 1), false)
                })
            }),
            call("blendEquationiOES", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_equation(Some(uint(args, 0)), [uint(args, 1); 2])
                })
            }),
            call("blendEquationSeparateiOES", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_equation(Some(uint(args, 0)), [uint(args, 1), uint(args, 2)]);
                })
            }),
            call("blendFunciOES", |web, this, args| {
                run(web, this, |gl| {
                    let (from, to) = (uint(args, 1), uint(args, 2));
                    gl.set_blend_func(Some(uint(args, 0)), [from, to, from, to]);
                })
            }),
            call("blendFuncSeparateiOES", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_blend_func(Some(uint(args, 0)), [1, 2, 3, 4].map(|at| uint(args, at)));
                })
            }),
            call("colorMaskiOES", |web, this, args| {
                run(web, this, |gl| {
                    gl.set_color_mask(Some(uint(args, 0)), [1, 2, 3, 4].map(|at| flag(args, at)));
                })
            }),
            call("deleteVertexArrayOES", |web, this, args| {
                on(web, this, args, gl::Context::delete_vertex_array)
            }),
            call("isVertexArrayOES", is_known::<VertexArray>),
            call("createVertexArrayOES", |web, this, _| {
                make(
                    web,
                    this,
                    "WebGLVertexArrayObjectOES",
                    gl::Context::new_vertex_array,
                )
            }),
            call("drawArraysInstancedANGLE", |web, this, args| {
                run(web, this, |gl| {
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 1),
                        count: int(args, 2),
                        indexes: None,
                        copies: Some(int(args, 3)),
                    })
                })
            }),
            call("drawElementsInstancedANGLE", |web, this, args| {
                run(web, this, |gl| {
                    gl.draw(Call {
                        mode: uint(args, 0),
                        first: long(args, 3),
                        count: int(args, 1),
                        indexes: Some(uint(args, 2)),
                        copies: Some(int(args, 4)),
                    })
                })
            }),
            call("getTranslatedShaderSource", shader_translated),
        ],
    ),
    (OBJECTS, &[]),
    (
        "WEBGL_lose_context",
        &[
            call("loseContext", super::lose),
            call("restoreContext", super::restore),
        ],
    ),
    (
        "WEBGL_compressed_texture_astc",
        &[call("getSupportedProfiles", |web, _, _| {
            Ok(web.new_array(&[web.text("ldr")]).into())
        })],
    ),
    (
        "WEBGL_multi_draw",
        &[
            call("multiDrawArraysWEBGL", |web, this, args| {
                multi_draw(web, this, args, [Some(1), Some(3), None], None, 5)
            }),
            call("multiDrawElementsWEBGL", |web, this, args| {
                multi_draw(web, this, args, [Some(4), Some(1), None], Some(3), 6)
            }),
            call("multiDrawArraysInstancedWEBGL", |web, this, args| {
                multi_draw(web, this, args, [Some(1), Some(3), Some(5)], None, 7)
            }),
            call("multiDrawElementsInstancedWEBGL", |web, this, args| {
                multi_draw(web, this, args, [Some(4), Some(1), Some(6)], Some(3), 8)
            }),
        ],
    ),
    (
        "WebGLActiveInfo",
        &[
            call("size", |_, this, _| Ok(info(&this).size.into())),
            call("type", |_, this, _| Ok(info(&this).kind.into())),
            call("name", |web, this, _| Ok(web.text(&info(&this).name))),
        ],
    ),
    (
        "WebGLShaderPrecisionFormat",
        &[
            call("rangeMin", |_, this, _| range(this, 0)),
            call("rangeMax", |_, this, _| range(this, 1)),
            call("precision", |_, this, _| range(this, 2)),
        ],
    ),
];
