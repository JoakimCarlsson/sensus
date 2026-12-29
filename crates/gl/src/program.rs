//! Shaders and programs: how they are made, what can be asked about them and
//! the values of their uniforms.

use crate::context::{Answer, Context, UNITS};
use crate::extension::Extension;
use crate::names::*;
use crate::object::{ATTRIBUTES, Linked, Location, Program, STREAMS, Shader};
use crate::shader::{self, Features, Kind, Numbers, Shape, Stage, Uniform};
use std::rc::Rc;
use std::sync::Arc;

/// What `getActiveUniform` and its relatives give: a size, a type and a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Active {
    /// How many elements there are.
    pub size: u32,
    /// The type of an element.
    pub kind: u32,
    /// The name.
    pub name: String,
}

/// The numbers a uniform is set to.
#[derive(Clone, Copy, Debug)]
pub struct Given<'a> {
    /// The numbers, fractions as the bits of `f32`.
    pub words: &'a [u32],
    /// `FLOAT`, `INT` or `UNSIGNED_INT`.
    pub kind: u32,
    /// How many columns and rows there are. Vectors have a single column.
    pub shape: (u8, u8),
    /// Whether matrices are given row by row.
    pub is_transposed: bool,
}

/// Returns the name WebGL has for a type.
pub fn kind_name(kind: Kind) -> u32 {
    let vector = |names: [u32; 4], rows: u8| names[usize::from(rows.clamp(1, 4)) - 1];
    match kind {
        Kind::Float(rows) => vector([FLOAT, FLOAT_VEC2, FLOAT_VEC3, FLOAT_VEC4], rows),
        Kind::Int(rows) => vector([INT, INT_VEC2, INT_VEC3, INT_VEC4], rows),
        Kind::Uint(rows) => vector(
            [
                UNSIGNED_INT,
                UNSIGNED_INT_VEC2,
                UNSIGNED_INT_VEC3,
                UNSIGNED_INT_VEC4,
            ],
            rows,
        ),
        Kind::Bool(rows) => vector([BOOL, BOOL_VEC2, BOOL_VEC3, BOOL_VEC4], rows),
        Kind::Matrix(columns, rows) => match (columns, rows) {
            (2, 2) => FLOAT_MAT2,
            (2, 3) => FLOAT_MAT2x3,
            (2, _) => FLOAT_MAT2x4,
            (3, 2) => FLOAT_MAT3x2,
            (3, 3) => FLOAT_MAT3,
            (3, _) => FLOAT_MAT3x4,
            (_, 2) => FLOAT_MAT4x2,
            (_, 3) => FLOAT_MAT4x3,
            _ => FLOAT_MAT4,
        },
        Kind::Sampler(shape, numbers) => {
            let own = match shape {
                Shape::Plane => [
                    SAMPLER_2D,
                    INT_SAMPLER_2D,
                    UNSIGNED_INT_SAMPLER_2D,
                    SAMPLER_2D_SHADOW,
                ],
                Shape::Cube => [
                    SAMPLER_CUBE,
                    INT_SAMPLER_CUBE,
                    UNSIGNED_INT_SAMPLER_CUBE,
                    SAMPLER_CUBE_SHADOW,
                ],
                Shape::Solid => [
                    SAMPLER_3D,
                    INT_SAMPLER_3D,
                    UNSIGNED_INT_SAMPLER_3D,
                    SAMPLER_3D,
                ],
                Shape::Stack => [
                    SAMPLER_2D_ARRAY,
                    INT_SAMPLER_2D_ARRAY,
                    UNSIGNED_INT_SAMPLER_2D_ARRAY,
                    SAMPLER_2D_ARRAY_SHADOW,
                ],
            };
            match numbers {
                Numbers::Float => own[0],
                Numbers::Int => own[1],
                Numbers::Uint => own[2],
                Numbers::Shadow => own[3],
            }
        }
    }
}

/// Returns how many columns and rows a type has.
pub fn shape_of(kind: Kind) -> (u8, u8) {
    match kind {
        Kind::Float(rows) | Kind::Int(rows) | Kind::Uint(rows) | Kind::Bool(rows) => (1, rows),
        Kind::Matrix(columns, rows) => (columns, rows),
        Kind::Sampler(..) => (1, 1),
    }
}

/// Splits a name into what comes before the last index and the index.
fn split_index(name: &str) -> Option<(&str, u32)> {
    let rest = name.strip_suffix(']')?;
    let (base, digits) = rest.rsplit_once('[')?;
    let is_number = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    let is_plain = digits.len() == 1 || !digits.starts_with('0');
    (is_number && is_plain).then(|| Some((base, digits.parse().ok()?)))?
}

/// The uniform that stands for `gl_DrawID` in shaders.
const DRAW_NUMBER: &str = "numberOfTheDrawCall";

/// The macro that stands for that of `GL_ANGLE_multi_draw`.
const HAS_NUMBER: &str = "HAS_NUMBER_OF_THE_DRAW_CALL";

/// Returns the name of the extension a line of a shader switches on.
fn switched_on(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start();
    let (name, how) = rest.strip_prefix("extension")?.split_once(':')?;
    let how = how.trim_start();
    let is_on = ["enable", "require"]
        .iter()
        .any(|word| how.starts_with(word));
    is_on.then_some(name.trim())
}

/// Puts a uniform in the place of `gl_DrawID` if a shader switches on
/// `GL_ANGLE_multi_draw`.
fn number_draws(source: &str) -> Option<String> {
    let is_it = |line: &str| switched_on(line) == Some("GL_ANGLE_multi_draw");
    source.lines().position(is_it)?;
    let last = source
        .lines()
        .filter(|line| switched_on(line).is_some())
        .count();
    let mut made = String::with_capacity(source.len() + 64);
    let mut count = 0;
    for line in source.lines() {
        if is_it(line) {
            made.push_str("#define ");
            made.push_str(HAS_NUMBER);
            made.push_str(" 1");
        } else {
            let line = line.replace("gl_DrawID", DRAW_NUMBER);
            made.push_str(&line.replace("GL_ANGLE_multi_draw", HAS_NUMBER));
        }
        made.push('\n');
        if switched_on(line).is_some() {
            count += 1;
            if count == last && source.contains("gl_DrawID") {
                made.push_str("uniform highp int ");
                made.push_str(DRAW_NUMBER);
                made.push_str(";\n");
            }
        }
    }
    Some(made)
}

/// Reports whether a shader asks for several draw buffers, without which its
/// single color only goes to the first.
fn wants_buffers(source: &str) -> bool {
    let is_it = |line: &str| matches!(switched_on(line), Some("GL_EXT_draw_buffers" | "all"));
    source.lines().any(is_it)
}

/// Reports whether a name is kept for WebGL.
fn is_reserved(name: &str) -> bool {
    ["gl_", "webgl_", "_webgl_"]
        .iter()
        .any(|start| name.starts_with(start))
}

impl Context {
    /// Checks the length and the characters of a name.
    fn is_name(&mut self, name: &str) -> bool {
        let most = if self.is_modern { 1024 } else { 256 };
        let is_good = |byte: u8| {
            matches!(byte, 9..=13 | 32..=126)
                && !matches!(byte, b'"' | b'$' | b'`' | b'@' | b'\\' | b'\'')
        };
        if name.len() > most {
            self.fail(INVALID_VALUE, "the name is too long");
        } else if !name.bytes().all(is_good) {
            self.fail(INVALID_VALUE, "the name has invalid characters");
        } else {
            return true;
        }
        false
    }

    /// `createShader`
    pub fn new_shader(&mut self, kind: u32) -> Option<Rc<Shader>> {
        if !matches!(kind, VERTEX_SHADER | FRAGMENT_SHADER) {
            self.fail(INVALID_ENUM, "createShader: invalid type");
            return None;
        }
        let made = Shader {
            tag: self.tag(),
            is_fragment: kind == FRAGMENT_SHADER,
            ..Shader::default()
        };
        made.tag.is_known.set(true);
        Some(Rc::new(made))
    }

    /// `deleteShader`
    pub fn delete_shader(&mut self, shader: &Rc<Shader>) {
        if shader.uses.get() == 0 {
            self.deletes(shader);
        } else if self.owns(shader) {
            shader.is_doomed.set(true);
        }
    }

    /// `shaderSource`
    pub fn set_source(&mut self, shader: &Rc<Shader>, source: &str) {
        if self.owns(shader) {
            *shader.source.borrow_mut() = source.to_owned();
        }
    }

    /// `compileShader`
    pub fn compile(&mut self, shader: &Rc<Shader>) {
        if !self.owns(shader) {
            return;
        }
        let features = Features {
            is_modern: self.is_modern,
            derivatives: self.has(Extension::StandardDerivatives),
            depth: self.has(Extension::FragDepth),
            lod: self.has(Extension::ShaderTextureLod),
            buffers: self.has(Extension::DrawBuffers),
        };
        let source = shader.source.borrow().clone();
        let numbered = if shader.stage() == Stage::Vertex && self.has(Extension::MultiDraw) {
            number_draws(&source)
        } else {
            None
        };
        let given = numbered.as_deref().unwrap_or(&source);
        let (code, log) = match shader::Shader::compile(given, shader.stage(), features) {
            Ok(code) => (Some(Arc::new(code)), String::new()),
            Err(log) => (None, log),
        };
        *shader.code.borrow_mut() = code;
        *shader.log.borrow_mut() = log;
        *shader.compiled.borrow_mut() = source;
    }

    /// `getShaderParameter`
    pub fn shader_parameter(&mut self, shader: &Rc<Shader>, name: u32) -> Answer {
        if !self.owns(shader) {
            return Answer::Null;
        }
        match name {
            DELETE_STATUS => shader.is_doomed.get().into(),
            COMPILE_STATUS => shader.code.borrow().is_some().into(),
            SHADER_TYPE if shader.is_fragment => FRAGMENT_SHADER.into(),
            SHADER_TYPE => VERTEX_SHADER.into(),
            _ => {
                self.fail(INVALID_ENUM, "getShaderParameter: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// `createProgram` made it; `deleteProgram` deletes it, at once or when it
    /// is not in use anymore.
    pub fn delete_program(&mut self, program: &Rc<Program>) {
        if program.uses.get() > 0 {
            if self.owns(program) {
                program.is_doomed.set(true);
            }
            return;
        }
        if self.deletes(program) {
            self.free(program);
        }
    }

    /// Lets go of the shaders of a program that was deleted.
    fn free(&mut self, program: &Rc<Program>) {
        for shader in program.shaders.take().into_iter().flatten() {
            self.release(&shader);
        }
    }

    /// Notes that a program does not have a shader anymore.
    fn release(&mut self, shader: &Rc<Shader>) {
        shader.uses.set(shader.uses.get() - 1);
        if shader.uses.get() == 0 && shader.is_doomed.get() {
            self.deletes(shader);
        }
    }

    /// Notes that a program is not in use at a place anymore.
    pub(crate) fn drop_program(&mut self, program: &Rc<Program>) {
        program.uses.set(program.uses.get() - 1);
        if program.uses.get() == 0 && program.is_doomed.get() && self.deletes(program) {
            self.free(program);
        }
    }

    /// `attachShader`
    pub fn attach_shader(&mut self, program: &Rc<Program>, shader: &Rc<Shader>) {
        if !self.owns(program) || !self.owns(shader) {
            return;
        }
        let mut shaders = program.shaders.borrow_mut();
        let place = &mut shaders[usize::from(shader.is_fragment)];
        if place.is_some() {
            self.fail(
                INVALID_OPERATION,
                "attachShader: there is a shader of this type already",
            );
            return;
        }
        *place = Some(shader.clone());
        shader.uses.set(shader.uses.get() + 1);
    }

    /// `detachShader`
    pub fn detach_shader(&mut self, program: &Rc<Program>, shader: &Rc<Shader>) {
        if !self.owns(program) || !self.owns(shader) {
            return;
        }
        let place = usize::from(shader.is_fragment);
        let own = program.shaders.borrow_mut()[place].take_if(|own| Rc::ptr_eq(own, shader));
        match own {
            Some(own) => self.release(&own),
            None => self.fail(
                INVALID_OPERATION,
                "detachShader: the shader is not attached",
            ),
        }
    }

    /// `getAttachedShaders`
    pub fn attached_shaders(&mut self, program: &Rc<Program>) -> Option<Vec<Rc<Shader>>> {
        let owns = self.owns(program);
        owns.then(|| program.shaders.borrow().iter().flatten().cloned().collect())
    }

    /// `bindAttribLocation`
    pub fn place_attribute(&mut self, program: &Rc<Program>, number: u32, name: &str) {
        if !self.owns(program) || !self.is_name(name) {
            return;
        }
        if is_reserved(name) {
            self.fail(
                INVALID_OPERATION,
                "bindAttribLocation: the name is reserved",
            );
            return;
        }
        if number as usize >= ATTRIBUTES {
            self.fail(INVALID_VALUE, "bindAttribLocation: index out of range");
            return;
        }
        let mut places = program.places.borrow_mut();
        places.retain(|(known, _)| known != name);
        places.push((name.to_owned(), number));
    }

    /// `transformFeedbackVaryings`
    pub fn set_captured(&mut self, program: &Rc<Program>, names: &[String], mode: u32) {
        if !self.owns(program) {
            return;
        }
        match mode {
            SEPARATE_ATTRIBS if names.len() > STREAMS => {
                self.fail(
                    INVALID_VALUE,
                    "transformFeedbackVaryings: too many varyings",
                );
            }
            INTERLEAVED_ATTRIBS | SEPARATE_ATTRIBS => {
                *program.captured.borrow_mut() = (names.to_vec(), mode == INTERLEAVED_ATTRIBS);
            }
            _ => self.fail(INVALID_ENUM, "transformFeedbackVaryings: invalid mode"),
        }
    }

    /// `linkProgram`
    pub fn link(&mut self, program: &Rc<Program>) {
        if !self.owns(program) {
            return;
        }
        let feedback = self.feedback.program.borrow().clone();
        if self.feedback.mode.get().is_some()
            && feedback.is_some_and(|own| Rc::ptr_eq(&own, program))
        {
            let why = "linkProgram: the program is used by an active transform feedback";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        program.turns.set(program.turns.get() + 1);
        program.is_valid.set(false);
        let result = self.linked(program);
        program.is_linked.set(result.is_ok());
        match result {
            Ok(linked) => {
                *program.linked.borrow_mut() = Some(linked);
                program.log.borrow_mut().clear();
            }
            Err(log) => {
                *program.log.borrow_mut() = log;
                let is_current = self
                    .program
                    .as_ref()
                    .is_some_and(|own| Rc::ptr_eq(own, program));
                if !is_current {
                    program.linked.borrow_mut().take();
                }
            }
        }
    }

    /// Links the shaders of a program.
    fn linked(&self, program: &Program) -> Result<Linked, String> {
        let shaders = program.shaders.borrow();
        let code = |at: usize, name: &str| {
            let shader = shaders[at].as_ref();
            let shader = shader.ok_or_else(|| format!("No {name} shader is attached.\n"))?;
            let code = shader.code.borrow().clone();
            code.ok_or_else(|| format!("The {name} shader is not compiled.\n"))
        };
        let (vertex, fragment) = (code(0, "vertex")?, code(1, "fragment")?);
        let places = program.places.borrow();
        let captured = program.captured.borrow();
        let mut code = shader::Program::link(&vertex, &fragment, &places, &captured.0)?;
        let numbers = code.uniforms.iter().position(|own| own.name == DRAW_NUMBER);
        let draw_number = numbers.map(|at| code.uniforms.remove(at).offset as usize);
        let words = |own: &shader::Captured| {
            let (columns, rows) = shape_of(own.kind);
            u32::from(columns) * u32::from(rows) * own.count
        };
        if captured.1 && code.captured.iter().map(words).sum::<u32>() > 128 {
            return Err("Too many varyings are captured.\n".to_owned());
        }
        if !captured.1 && code.captured.iter().any(|own| words(own) > 4) {
            return Err("A captured varying is too large.\n".to_owned());
        }
        let spreads = |own: &Rc<Shader>| self.is_modern || wants_buffers(&own.compiled.borrow());
        Ok(Linked {
            is_spread: !self.is_modern
                && code.is_spread
                && shaders[1].as_ref().is_some_and(spreads),
            words: Arc::new(vec![0; code.words as usize]),
            units: Arc::new(vec![0; code.units as usize]),
            bindings: vec![0; code.blocks.len()],
            is_together: captured.1,
            draw_number,
            code: Arc::new(code),
        })
    }

    /// `useProgram`
    pub fn use_program(&mut self, program: Option<&Rc<Program>>) {
        if !self.owns_any(program) {
            return;
        }
        if self.is_feeding() {
            let why = "useProgram: the transform feedback is active and not paused";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if program.is_some_and(|program| !program.is_linked.get()) {
            self.fail(INVALID_OPERATION, "useProgram: the program is not linked");
            return;
        }
        if let Some(program) = program {
            program.uses.set(program.uses.get() + 1);
        }
        if let Some(old) = std::mem::replace(&mut self.program, program.cloned()) {
            self.drop_program(&old);
        }
    }

    /// `validateProgram`
    pub fn validate(&mut self, program: &Rc<Program>) {
        if self.owns(program) {
            program.is_valid.set(program.is_linked.get());
        }
    }

    /// Returns a program as it was linked, or nothing and an error.
    fn code(&mut self, program: &Rc<Program>) -> Option<Linked> {
        if !self.owns(program) {
            return None;
        }
        if !program.is_linked.get() {
            self.fail(INVALID_OPERATION, "the program is not linked");
            return None;
        }
        program.linked.borrow().clone()
    }

    /// `getProgramParameter`
    pub fn program_parameter(&mut self, program: &Rc<Program>, name: u32) -> Answer {
        if !self.owns(program) {
            return Answer::Null;
        }
        let linked = program.linked.borrow();
        let linked = linked.as_ref().filter(|_| program.is_linked.get());
        let count = |own: fn(&shader::Program) -> usize| -> Answer {
            (linked.map_or(0, |linked| own(&linked.code)) as u32).into()
        };
        match name {
            DELETE_STATUS => program.is_doomed.get().into(),
            LINK_STATUS => program.is_linked.get().into(),
            VALIDATE_STATUS => program.is_valid.get().into(),
            ATTACHED_SHADERS => (program.shaders.borrow().iter().flatten().count() as u32).into(),
            ACTIVE_ATTRIBUTES => count(|code| code.attributes.len()),
            ACTIVE_UNIFORMS => count(|code| code.uniforms.len()),
            ACTIVE_UNIFORM_BLOCKS if self.is_modern => count(|code| code.blocks.len()),
            TRANSFORM_FEEDBACK_VARYINGS if self.is_modern => count(|code| code.captured.len()),
            TRANSFORM_FEEDBACK_BUFFER_MODE if self.is_modern => if program.captured.borrow().1
                || linked.is_none_or(|linked| linked.code.captured.is_empty())
            {
                INTERLEAVED_ATTRIBS
            } else {
                SEPARATE_ATTRIBS
            }
            .into(),
            _ => {
                self.fail(INVALID_ENUM, "getProgramParameter: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// `getActiveAttrib`
    pub fn active_attribute(&mut self, program: &Rc<Program>, number: u32) -> Option<Active> {
        let owns = self.owns(program);
        let linked = program.linked.borrow().clone().filter(|_| owns);
        let found = linked
            .as_ref()
            .and_then(|linked| linked.code.attributes.get(number as usize));
        if found.is_none() && owns {
            self.fail(INVALID_VALUE, "getActiveAttrib: index out of range");
        }
        found.map(|own| Active {
            size: 1,
            kind: kind_name(own.kind),
            name: own.name.clone(),
        })
    }

    /// `getActiveUniform`
    pub fn active_uniform(&mut self, program: &Rc<Program>, number: u32) -> Option<Active> {
        let owns = self.owns(program);
        let linked = program.linked.borrow().clone().filter(|_| owns);
        let found = linked
            .as_ref()
            .and_then(|linked| linked.code.uniforms.get(number as usize));
        if found.is_none() && owns {
            self.fail(INVALID_VALUE, "getActiveUniform: index out of range");
        }
        found.map(|own| Active {
            size: own.count,
            kind: kind_name(own.kind),
            name: own.name.clone(),
        })
    }

    /// `getTransformFeedbackVarying`
    pub fn active_captured(&mut self, program: &Rc<Program>, number: u32) -> Option<Active> {
        let owns = self.owns(program);
        let linked = program.linked.borrow().clone().filter(|_| owns);
        let found = linked
            .as_ref()
            .and_then(|linked| linked.code.captured.get(number as usize));
        if found.is_none() && owns {
            self.fail(
                INVALID_VALUE,
                "getTransformFeedbackVarying: index out of range",
            );
        }
        found.map(|own| Active {
            size: own.count,
            kind: kind_name(own.kind),
            name: own.name.clone(),
        })
    }

    /// `getAttribLocation`
    pub fn attribute_location(&mut self, program: &Rc<Program>, name: &str) -> i32 {
        if !self.is_name(name) {
            return -1;
        }
        let Some(linked) = self.code(program) else {
            return -1;
        };
        let mut attributes = linked.code.attributes.iter();
        let found = attributes.find(|own| own.name == name && !is_reserved(name));
        found.map_or(-1, |own| own.location as i32)
    }

    /// `getFragDataLocation`
    pub fn output_location(&mut self, program: &Rc<Program>, name: &str) -> i32 {
        let Some(linked) = self.code(program) else {
            return -1;
        };
        let find = |name: &str| {
            let mut outputs = linked.code.outputs.iter();
            outputs.find(|own| own.name == name || own.name.strip_suffix("[0]") == Some(name))
        };
        if is_reserved(name) {
            return -1;
        }
        if let Some(own) = find(name) {
            return own.location as i32;
        }
        let Some((base, at)) = split_index(name) else {
            return -1;
        };
        let own = find(base).filter(|own| own.name.ends_with("[0]") && at < own.count);
        own.map_or(-1, |own| (own.location + at) as i32)
    }

    /// `getUniformLocation`
    pub fn uniform_location(&mut self, program: &Rc<Program>, name: &str) -> Option<Location> {
        if !self.is_name(name) {
            return None;
        }
        let linked = self.code(program)?;
        if is_reserved(name) {
            return None;
        }
        let find = |name: &str| {
            let is_it = |own: &Uniform| {
                own.block.is_none()
                    && (own.name == name
                        || own.is_list && own.name.strip_suffix("[0]") == Some(name))
            };
            linked.code.uniforms.iter().position(is_it)
        };
        let (uniform, element) = match find(name) {
            Some(uniform) => (uniform, 0),
            None => {
                let (base, element) = split_index(name)?;
                let uniform = find(base)?;
                let own = &linked.code.uniforms[uniform];
                (own.is_list && element < own.count).then_some((uniform, element))?
            }
        };
        Some(Location {
            program: program.clone(),
            turn: program.turns.get(),
            uniform,
            element,
        })
    }

    /// Finds what a place of the current program stands for.
    fn located(&mut self, location: &Location) -> Option<Uniform> {
        let is_current = |own: &Rc<Program>| Rc::ptr_eq(own, &location.program);
        if !self.program.as_ref().is_some_and(is_current)
            || location.turn != location.program.turns.get()
        {
            let why = "uniform: the location is not one of the current program";
            self.fail(INVALID_OPERATION, why);
            return None;
        }
        let linked = location.program.linked.borrow();
        linked
            .as_ref()?
            .code
            .uniforms
            .get(location.uniform)
            .cloned()
    }

    /// Sets a uniform or elements of one.
    pub fn set_uniform(&mut self, location: Option<&Location>, given: Given) {
        let Some(location) = location else { return };
        let Some(own) = self.located(location) else {
            return;
        };
        let (columns, rows) = given.shape;
        let size = usize::from(columns) * usize::from(rows);
        if given.words.len() < size || !given.words.len().is_multiple_of(size) {
            self.fail(INVALID_VALUE, "uniform: invalid number of values");
            return;
        }
        let count = given.words.len() / size;
        let fits = match own.kind {
            Kind::Float(_) | Kind::Matrix(..) => given.kind == FLOAT,
            Kind::Int(_) => given.kind == INT,
            Kind::Uint(_) => given.kind == UNSIGNED_INT,
            Kind::Bool(_) => true,
            Kind::Sampler(..) => given.kind == INT,
        };
        if !fits || shape_of(own.kind) != given.shape || count > 1 && !own.is_list {
            self.fail(
                INVALID_OPERATION,
                "uniform: the function does not fit the uniform",
            );
            return;
        }
        let count = count.min((own.count - location.element) as usize);
        let words = &given.words[..count * size];
        let is_unit = |word: &u32| (*word as usize) < UNITS;
        if matches!(own.kind, Kind::Sampler(..)) && !words.iter().all(is_unit) {
            self.fail(INVALID_VALUE, "uniform: texture unit out of range");
            return;
        }
        let mut linked = location.program.linked.borrow_mut();
        let Some(linked) = &mut *linked else { return };
        let start = own.offset as usize + location.element as usize * size;
        if matches!(own.kind, Kind::Sampler(..)) {
            let units = Arc::make_mut(&mut linked.units);
            units[start..start + count].copy_from_slice(words);
            return;
        }
        let out = &mut Arc::make_mut(&mut linked.words)[start..start + count * size];
        if matches!(own.kind, Kind::Bool(_)) {
            for (out, word) in out.iter_mut().zip(words) {
                let is_set = match given.kind {
                    FLOAT => f32::from_bits(*word) != 0.0,
                    _ => *word != 0,
                };
                *out = is_set.into();
            }
        } else if given.is_transposed {
            let (columns, rows) = (usize::from(columns), usize::from(rows));
            for (out, own) in out.chunks_exact_mut(size).zip(words.chunks_exact(size)) {
                for (at, out) in out.iter_mut().enumerate() {
                    *out = own[at % rows * columns + at / rows];
                }
            }
        } else {
            out.copy_from_slice(words);
        }
    }

    /// `getUniform`
    pub fn uniform(&mut self, program: &Rc<Program>, location: &Location) -> Answer {
        let Some(linked) = self.code(program) else {
            return Answer::Null;
        };
        if !Rc::ptr_eq(program, &location.program) || location.turn != program.turns.get() {
            let why = "getUniform: the location is not one of the program";
            self.fail(INVALID_OPERATION, why);
            return Answer::Null;
        }
        let Some(own) = linked.code.uniforms.get(location.uniform) else {
            return Answer::Null;
        };
        let (columns, rows) = shape_of(own.kind);
        let size = usize::from(columns) * usize::from(rows);
        let start = own.offset as usize + location.element as usize * size;
        if let Kind::Sampler(..) = own.kind {
            return linked.units[start].into();
        }
        let words = &linked.words[start..start + size];
        let float = |word: &u32| f32::from_bits(*word);
        match own.kind {
            Kind::Float(1) => float(&words[0]).into(),
            Kind::Int(1) => (words[0] as i32).into(),
            Kind::Uint(1) => words[0].into(),
            Kind::Bool(1) => (words[0] != 0).into(),
            Kind::Int(_) => Answer::Ints(words.iter().map(|word| *word as i32).collect()),
            Kind::Uint(_) => Answer::Uints(words.to_vec()),
            Kind::Bool(_) => Answer::Bools(words.iter().map(|word| *word != 0).collect()),
            _ => Answer::Floats(words.iter().map(float).collect()),
        }
    }

    /// `getUniformIndices`
    pub fn uniform_numbers(&mut self, program: &Rc<Program>, names: &[String]) -> Option<Vec<u32>> {
        let linked = self.code(program)?;
        let find = |name: &String| {
            let is_it = |own: &Uniform| {
                own.name == *name || own.is_list && own.name.strip_suffix("[0]") == Some(name)
            };
            let found = linked.code.uniforms.iter().position(is_it);
            found.map_or(INVALID_INDEX, |at| at as u32)
        };
        Some(names.iter().map(find).collect())
    }

    /// `getActiveUniforms`
    pub fn uniforms_parameter(
        &mut self,
        program: &Rc<Program>,
        numbers: &[u32],
        name: u32,
    ) -> Answer {
        let Some(linked) = self.code(program) else {
            return Answer::Null;
        };
        let uniforms = &linked.code.uniforms;
        if numbers
            .iter()
            .any(|number| *number as usize >= uniforms.len())
        {
            self.fail(INVALID_VALUE, "getActiveUniforms: index out of range");
            return Answer::Null;
        }
        let own = numbers.iter().map(|number| &uniforms[*number as usize]);
        let list = |of: fn(&Uniform) -> f64| Answer::List(own.clone().map(of).collect());
        match name {
            UNIFORM_TYPE => list(|own| kind_name(own.kind).into()),
            UNIFORM_SIZE => list(|own| own.count.into()),
            UNIFORM_BLOCK_INDEX => list(|own| own.block.map_or(-1.0, f64::from)),
            UNIFORM_OFFSET => list(|own| own.block.map_or(-1.0, |_| own.offset.into())),
            UNIFORM_ARRAY_STRIDE => list(|own| own.block.map_or(-1.0, |_| own.list_stride.into())),
            UNIFORM_MATRIX_STRIDE => {
                list(|own| own.block.map_or(-1.0, |_| own.matrix_stride.into()))
            }
            UNIFORM_IS_ROW_MAJOR => Answer::Bools(own.map(|own| own.is_row_major).collect()),
            _ => {
                self.fail(INVALID_ENUM, "getActiveUniforms: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// `getUniformBlockIndex`
    pub fn block_number(&mut self, program: &Rc<Program>, name: &str) -> u32 {
        if !self.is_name(name) {
            return INVALID_INDEX;
        }
        let Some(linked) = self.code(program) else {
            return INVALID_INDEX;
        };
        let mut blocks = linked.code.blocks.iter();
        let is_it =
            |own: &shader::Block| own.name == name || own.name.strip_suffix("[0]") == Some(name);
        blocks.position(is_it).map_or(INVALID_INDEX, |at| at as u32)
    }

    /// Finds a block of a program by its number.
    fn block(&mut self, program: &Rc<Program>, number: u32) -> Option<(shader::Block, Linked)> {
        let linked = self.code(program)?;
        let Some(own) = linked.code.blocks.get(number as usize).cloned() else {
            self.fail(INVALID_VALUE, "the uniform block index is out of range");
            return None;
        };
        Some((own, linked))
    }

    /// `getActiveUniformBlockName`
    pub fn block_name(&mut self, program: &Rc<Program>, number: u32) -> Option<String> {
        self.block(program, number).map(|(own, _)| own.name)
    }

    /// `getActiveUniformBlockParameter`
    pub fn block_parameter(&mut self, program: &Rc<Program>, number: u32, name: u32) -> Answer {
        let Some((own, linked)) = self.block(program, number) else {
            return Answer::Null;
        };
        let members = linked.code.uniforms.iter().enumerate();
        let members = members.filter(|(_, uniform)| uniform.block == Some(number));
        match name {
            UNIFORM_BLOCK_BINDING => linked.bindings[number as usize].into(),
            UNIFORM_BLOCK_DATA_SIZE => own.size.into(),
            UNIFORM_BLOCK_ACTIVE_UNIFORMS => (members.count() as u32).into(),
            UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => {
                Answer::Uints(members.map(|(at, _)| at as u32).collect())
            }
            UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER => own.users[0].into(),
            UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => own.users[1].into(),
            _ => {
                let why = "getActiveUniformBlockParameter: invalid parameter name";
                self.fail(INVALID_ENUM, why);
                Answer::Null
            }
        }
    }

    /// `uniformBlockBinding`
    pub fn bind_block(&mut self, program: &Rc<Program>, number: u32, binding: u32) {
        if self.block(program, number).is_none() {
            return;
        }
        if binding as usize >= self.blocks.len() {
            self.fail(INVALID_VALUE, "uniformBlockBinding: binding out of range");
            return;
        }
        if let Some(linked) = &mut *program.linked.borrow_mut() {
            linked.bindings[number as usize] = binding;
        }
    }

    /// `beginTransformFeedback`
    pub fn begin_feedback(&mut self, mode: u32) {
        if !matches!(mode, POINTS | LINES | TRIANGLES) {
            self.fail(INVALID_ENUM, "beginTransformFeedback: invalid mode");
            return;
        }
        let feedback = self.feedback.clone();
        let program = self.program.clone();
        let linked = program.as_ref().and_then(|own| own.linked.borrow().clone());
        let why = if feedback.mode.get().is_some() {
            "beginTransformFeedback: the transform feedback is active already"
        } else if let Some(linked) = linked {
            let needed = match linked.code.captured.len() {
                0 => 0,
                _ if linked.is_together => 1,
                count => count,
            };
            let ranges = feedback.ranges.borrow();
            let is_there = ranges[..needed].iter().all(|range| range.buffer.is_some());
            let mut given = ranges.iter().filter_map(|range| range.buffer.as_ref());
            let is_twice = std::iter::from_fn(|| given.next())
                .enumerate()
                .any(|(at, own)| {
                    let others = ranges.iter().filter_map(|range| range.buffer.as_ref());
                    others.skip(at + 1).any(|other| Rc::ptr_eq(own, other))
                });
            if needed == 0 {
                "beginTransformFeedback: the program captures nothing"
            } else if !is_there {
                "beginTransformFeedback: a buffer is missing"
            } else if is_twice {
                "beginTransformFeedback: a buffer is bound twice"
            } else {
                feedback.mode.set(Some(mode));
                feedback.is_paused.set(false);
                feedback.written.set(0);
                self.fed.retain(|own| own.mode.get().is_some());
                self.fed.push(feedback.clone());
                if let Some(program) = &program {
                    program.uses.set(program.uses.get() + 1);
                }
                *feedback.program.borrow_mut() = program;
                return;
            }
        } else {
            "beginTransformFeedback: there is no program"
        };
        self.fail(INVALID_OPERATION, why);
    }

    /// `endTransformFeedback`
    pub fn end_feedback(&mut self) {
        if self.feedback.mode.take().is_none() {
            self.fail(INVALID_OPERATION, "endTransformFeedback: nothing is active");
            return;
        }
        self.feedback.is_paused.set(false);
        self.fed.retain(|own| own.mode.get().is_some());
        let program = self.feedback.program.borrow_mut().take();
        if let Some(program) = program {
            self.drop_program(&program);
        }
    }

    /// `pauseTransformFeedback` and `resumeTransformFeedback`
    pub fn pause_feedback(&mut self, pauses: bool) {
        let feedback = self.feedback.clone();
        if feedback.mode.get().is_none() || feedback.is_paused.get() == pauses {
            let why = "transform feedback: it is not active, or paused or resumed already";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let own = feedback.program.borrow().clone();
        let is_same = match (&own, &self.program) {
            (Some(own), Some(current)) => Rc::ptr_eq(own, current),
            _ => false,
        };
        if !pauses && !is_same {
            let why = "resumeTransformFeedback: another program is in use";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        feedback.is_paused.set(pauses);
    }
}
