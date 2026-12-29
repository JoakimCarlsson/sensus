//! The shading languages GLSL ES 1.00 and 3.00: checks shaders, links them to
//! programs and runs those for many vertices or pixels at once.

mod emit;
mod expressions;
mod functions;
mod graph;
mod layout;
mod library;
pub mod limits;
mod link;
mod lower;
mod math;
mod parser;
mod run;
#[cfg(test)]
mod tests;
mod tokens;
mod tree;

use run::{Input, Machine, NONE, Register};
use std::sync::Arc;

/// How many vertices or pixels take a step together. Pixels come in squares of
/// two by two: lanes 4n and 4n+1 are neighbours in a row, 4n+2 and 4n+3 lie in
/// the next one, whose `gl_FragCoord.y` is greater by one.
pub const LANES: usize = 32;

/// A number of 32 bits for each lane: the bits of a fraction or whole number,
/// or 0 and 1 for false and true.
pub type Word = [u32; LANES];

/// How many rounds loops may take in a draw call before they are cut off.
const MOST_ROUNDS: u32 = 1 << 28;

/// How many rounds loops may take in a single run.
const MOST_ROUNDS_OF_RUN: u32 = 1 << 22;

/// What a shader works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The corners of shapes.
    Vertex,
    /// The pixels in them.
    Fragment,
}

/// What shaders may use beyond their language. All are extensions of WebGL 1
/// that programs have to ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Features {
    /// Whether version 3.00 of the language is known, as in WebGL 2.
    pub is_modern: bool,
    /// `OES_standard_derivatives`.
    pub derivatives: bool,
    /// `EXT_frag_depth`.
    pub depth: bool,
    /// `EXT_shader_texture_lod`.
    pub lod: bool,
    /// `WEBGL_draw_buffers`.
    pub buffers: bool,
}

/// A type of values that programs outside of shaders see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Fractions: how many rows.
    Float(u8),
    /// Whole numbers with a sign.
    Int(u8),
    /// Whole numbers without a sign.
    Uint(u8),
    /// Truth values.
    Bool(u8),
    /// A matrix: columns and rows.
    Matrix(u8, u8),
    /// A texture that is looked up.
    Sampler(Shape, Numbers),
}

impl Kind {
    /// Returns how many words a value takes.
    #[must_use]
    pub fn words(self) -> u32 {
        match self {
            Self::Float(rows) | Self::Int(rows) | Self::Uint(rows) | Self::Bool(rows) => {
                u32::from(rows)
            }
            Self::Matrix(columns, rows) => u32::from(columns) * u32::from(rows),
            Self::Sampler(..) => 1,
        }
    }
}

/// The shape of a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A plane.
    Plane,
    /// The six sides of a cube.
    Cube,
    /// A block.
    Solid,
    /// Planes above each other.
    Stack,
}

/// What looking up a texture gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Numbers {
    /// Fractions.
    Float,
    /// Whole numbers with a sign.
    Int,
    /// Whole numbers without a sign.
    Uint,
    /// The share of depths that pass a comparison.
    Shadow,
}

/// An input of a vertex shader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    /// Its name.
    pub name: String,
    /// Its type.
    pub kind: Kind,
    /// The number of its first place; a matrix takes one for each column.
    pub location: u32,
}

/// A value that is the same for all lanes, as `getActiveUniform` lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uniform {
    /// Its name, with members of structures and `[0]` for lists.
    pub name: String,
    /// The type of an element.
    pub kind: Kind,
    /// How many elements there are.
    pub count: u32,
    /// Whether it is a list, even one of a single element.
    pub is_list: bool,
    /// Where it lies in the uniform words outside of blocks, for samplers in
    /// the units, or in bytes in its block.
    pub offset: u32,
    /// The block it is in.
    pub block: Option<u32>,
    /// The bytes between elements of a list in a block.
    pub list_stride: u32,
    /// The bytes between columns or rows of a matrix in a block.
    pub matrix_stride: u32,
    /// Whether a matrix in a block lies row by row.
    pub is_row_major: bool,
}

/// A block of uniforms that a buffer holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// Its name.
    pub name: String,
    /// How many bytes it takes.
    pub size: u32,
    /// Whether the vertex and the fragment shader use it.
    pub users: [bool; 2],
}

/// How a value of vertices becomes one of pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// Mixed with regard to perspective.
    Smooth,
    /// The value of the last vertex.
    Flat,
}

/// Looks up textures for shaders.
pub trait Textures: Sync {
    /// Reads texels for the lanes in `mask`. `unit` is the texture unit the
    /// uniform of the sampler names, which is the same for all lanes.
    fn look_up(&self, unit: u32, how: &Lookup, mask: u32, out: &mut [Word; 4]);

    /// Returns the size of a level of a texture: width, height and depth or
    /// layers.
    fn size(&self, unit: u32, level: i32) -> [u32; 3];
}

/// Which texels are read.
pub struct Lookup<'a> {
    /// The shape and what is read.
    pub kind: (Shape, Numbers),
    /// The place: fractions of the texture or, for [`Level::Exact`] texels.
    pub place: &'a [Word; 3],
    /// The depth to compare with.
    pub depth: Option<&'a Word>,
    /// The level.
    pub level: Level<'a>,
    /// What is added to the place, in texels.
    pub offset: [i32; 3],
}

/// Which level of a texture is read.
pub enum Level<'a> {
    /// The one that fits the change of the place between the pixels of each
    /// square, and what is added to it.
    Bias(Option<&'a Word>),
    /// The one given, as a fraction.
    Given(&'a Word),
    /// The one that fits these changes of the place to the right and down.
    Changes(&'a [Word; 3], &'a [Word; 3]),
    /// One texel of the level given as a whole number, as `texelFetch` reads.
    Exact(&'a Word),
}

/// What all lanes see.
pub struct Surroundings<'a> {
    /// The uniforms outside of blocks. Each element takes as many words as it
    /// has numbers; matrices lie column by column.
    pub words: &'a [u32],
    /// The texture units of samplers.
    pub units: &'a [u32],
    /// The content of each block. What lies outside reads as 0.
    pub blocks: &'a [&'a [u8]],
    /// The textures.
    pub textures: &'a dyn Textures,
    /// The nearest and farthest depth and the difference between them.
    pub depth_range: [f32; 3],
}

/// A checked shader.
#[derive(Clone, Debug)]
pub struct Shader {
    /// What it works on.
    stage: Stage,
    /// The version of its language: 100 or 300.
    version: u32,
    /// What it consists of.
    tree: Arc<tree::Tree>,
}

impl Shader {
    /// Checks a shader.
    ///
    /// # Errors
    /// The information log: a line such as
    /// `ERROR: 0:12: 'x' : undeclared identifier` for each fault.
    pub fn compile(source: &str, stage: Stage, features: Features) -> Result<Self, String> {
        let read = || {
            let source = tokens::preprocess(source, features)?;
            let version = source.version;
            let allowed = library::Allowed {
                version,
                stage,
                enabled: source.enabled,
                has_buffers: features.buffers || features.is_modern,
            };
            let tree = parser::parse(source.lexemes, allowed, source.is_invariant)?;
            Ok(Self {
                stage,
                version,
                tree: Arc::new(tree),
            })
        };
        read().map_err(|fault: tokens::Fault| fault.to_string())
    }

    /// Returns the version of its language: 100 or 300.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Returns what it works on.
    #[must_use]
    pub fn stage(&self) -> Stage {
        self.stage
    }
}

/// An output of a vertex shader that is written to buffers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Captured {
    /// Its name as it was asked for.
    pub name: String,
    /// The type of an element.
    pub kind: Kind,
    /// How many elements there are.
    pub count: u32,
    /// The number of its first word in [`VertexOutput::varyings`]. The others
    /// follow, matrices column by column.
    pub first: u32,
}

/// A color a fragment shader gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// Its name, with `[0]` for lists.
    pub name: String,
    /// The number of the first draw buffer it goes to.
    pub location: u32,
    /// The type of an element.
    pub kind: Kind,
    /// How many draw buffers it goes to.
    pub count: u32,
}

/// A vertex and a fragment shader that work together.
#[derive(Clone, Debug)]
pub struct Program {
    /// The inputs of vertices. Built-in ones have the location [`u32::MAX`].
    pub attributes: Vec<Attribute>,
    /// The uniforms in use, those in blocks included.
    pub uniforms: Vec<Uniform>,
    /// The blocks of uniforms in use.
    pub blocks: Vec<Block>,
    /// How many words [`Surroundings::words`] has to have.
    pub words: u32,
    /// How many units [`Surroundings::units`] has to have.
    pub units: u32,
    /// What pixels take from vertices: how each word is mixed.
    pub varyings: Vec<Blend>,
    /// The outputs of vertices that are written to buffers.
    pub captured: Vec<Captured>,
    /// The colors.
    pub outputs: Vec<Output>,
    /// Whether the single color goes to all draw buffers (`gl_FragColor`).
    pub is_spread: bool,
    /// Whether pixels give their depth.
    pub uses_depth: bool,
    /// Whether pixels may be left out.
    pub uses_discard: bool,
    /// Whether pixels read `gl_FragCoord`.
    pub uses_corner: bool,
    /// Whether pixels read `gl_PointCoord`.
    pub uses_point: bool,
    /// Whether vertices write `gl_PointSize`.
    pub uses_size: bool,
    /// Both shaders as steps.
    halves: [link::Half; 2],
}

impl Program {
    /// Links two shaders. `places` are the locations asked for attributes and
    /// `captured` the outputs of vertices to write to buffers.
    ///
    /// # Errors
    /// The information log.
    pub fn link(
        vertex: &Shader,
        fragment: &Shader,
        places: &[(String, u32)],
        captured: &[String],
    ) -> Result<Self, String> {
        link::link(vertex, fragment, places, captured)
    }

    /// Checks whether the captured outputs may go to buffers of their own, as
    /// `SEPARATE_ATTRIBS` asks for. Linking only checks that all of them fit
    /// into one buffer.
    ///
    /// # Errors
    /// The information log.
    pub fn check_separate(&self) -> Result<(), String> {
        let limit = limits::SEPARATE_WORDS;
        for captured in &self.captured {
            let words = captured.kind.words() * captured.count;
            if words > limit {
                return Err(format!(
                    "Transform feedback varying {} components ({words}) exceed the maximum separate components ({limit}).\n",
                    captured.name
                ));
            }
        }
        Ok(())
    }

    /// Returns the registers that runs work in. Each thread needs its own.
    /// They take the uniforms in at the first run after this or
    /// [`Scratch::renew`].
    #[must_use]
    pub fn start(&self) -> Scratch {
        Scratch::default()
    }

    /// Runs the vertex shader for up to [`LANES`] vertices.
    pub fn run_vertices(
        &self,
        scratch: &mut Scratch,
        around: &Surroundings,
        input: &VertexInput,
        out: &mut VertexOutput,
    ) {
        let used = u32::MAX >> (LANES - input.count.clamp(1, LANES));
        let half = &self.halves[0];
        let lanes = Input::Vertex(input.attributes, input.vertex, input.instance);
        half.run(scratch, 0, around, lanes, [used; 2]);
        let read = |register: u16, other: u32| match register {
            NONE => [other; LANES],
            register => scratch.registers[0][usize::from(register)].0,
        };
        out.position = half
            .position
            .map_or([[0; LANES]; 4], |all| all.map(|at| read(at, 0)));
        out.size = read(half.extra.unwrap_or(NONE), 1_f32.to_bits());
        out.varyings.clear();
        out.varyings
            .extend(half.varyings.iter().map(|register| read(*register, 0)));
    }

    /// Runs the fragment shader for up to eight squares of pixels.
    pub fn run_pixels(
        &self,
        scratch: &mut Scratch,
        around: &Surroundings,
        input: &PixelInput,
        out: &mut PixelOutput,
    ) {
        let squares =
            (input.mask | input.mask >> 1 | input.mask >> 2 | input.mask >> 3) & 0x1111_1111;
        let half = &self.halves[1];
        let lanes = Input::Pixel(input.varyings, input.position, input.point, input.is_front);
        let killed = half.run(scratch, 1, around, lanes, [squares * 15, input.mask]);
        out.mask = input.mask & !killed;
        let registers = &scratch.registers[1];
        let count = half
            .colors
            .iter()
            .map(|(location, ..)| location + 1)
            .max()
            .unwrap_or(0);
        out.colors.resize(count, [[0; LANES]; 4]);
        for (location, component, register) in &half.colors {
            out.colors[*location][*component] = registers[usize::from(*register)].0;
        }
        if let Some(register) = half.extra {
            out.depth = registers[usize::from(register)].0;
        }
    }
}

/// The registers of a program, kept between runs.
#[derive(Clone, Debug, Default)]
pub struct Scratch {
    /// Whether what follows from the uniforms alone was computed.
    is_ready: [bool; 2],
    /// The registers of both shaders.
    registers: [Vec<Register>; 2],
    /// Room for the lanes that wait while others work.
    saved: Vec<u32>,
    /// How many rounds loops may still take.
    rounds: u32,
}

impl Scratch {
    /// Makes the next runs take in the uniforms, units and blocks again. Has
    /// to be called when any of them changed since the last run: before each
    /// draw call.
    pub fn renew(&mut self) {
        self.is_ready = [false; 2];
    }
}

impl link::Half {
    /// Runs a shader and returns the lanes that were given up. `stage` is 0
    /// for vertices and 1 for pixels, `masks` are the lanes that work and
    /// those whose result counts.
    fn run(
        &self,
        scratch: &mut Scratch,
        stage: usize,
        around: &Surroundings,
        input: Input,
        masks: [u32; 2],
    ) -> u32 {
        let registers = &mut scratch.registers[stage];
        scratch.saved.clear();
        let mut machine = Machine {
            code: &self.code,
            around,
            input: Input::Nothing,
            mask: u32::MAX,
            covered: u32::MAX,
            killed: 0,
            saved: &mut scratch.saved,
            rounds: 0,
        };
        if !scratch.is_ready[stage] {
            if registers.is_empty() {
                *registers = self.code.start();
            }
            machine.run(&self.code.once, registers);
            scratch.is_ready[stage] = true;
            scratch.rounds = MOST_ROUNDS;
        }
        let rounds = scratch.rounds.min(MOST_ROUNDS_OF_RUN);
        machine.input = input;
        [machine.mask, machine.covered] = masks;
        machine.rounds = rounds;
        machine.run(&self.code.steps, registers);
        scratch.rounds -= rounds - machine.rounds;
        machine.killed
    }
}

/// What a vertex shader gets.
pub struct VertexInput<'a> {
    /// The attributes by location. Those of matrices take a location for each
    /// column.
    pub attributes: &'a [[Word; 4]],
    /// `gl_VertexID`.
    pub vertex: &'a Word,
    /// `gl_InstanceID`.
    pub instance: &'a Word,
    /// How many lanes are in use: the first ones.
    pub count: usize,
}

/// What a vertex shader gives.
#[derive(Clone, Debug)]
pub struct VertexOutput {
    /// `gl_Position`.
    pub position: [Word; 4],
    /// `gl_PointSize`.
    pub size: Word,
    /// The words pixels take, numbered as [`Program::varyings`], and then
    /// those that are only captured.
    pub varyings: Vec<Word>,
}

impl Default for VertexOutput {
    fn default() -> Self {
        Self {
            position: [[0; LANES]; 4],
            size: [0; LANES],
            varyings: Vec::new(),
        }
    }
}

/// What a fragment shader gets.
pub struct PixelInput<'a> {
    /// The pixels that are covered. The others of their squares have to have
    /// values too, as derivatives are taken from them.
    pub mask: u32,
    /// The mixed words, numbered as [`Program::varyings`].
    pub varyings: &'a [Word],
    /// `gl_FragCoord`.
    pub position: [&'a Word; 4],
    /// `gl_PointCoord`.
    pub point: [&'a Word; 2],
    /// `gl_FrontFacing`.
    pub is_front: bool,
}

/// What a fragment shader gives.
#[derive(Clone, Debug)]
pub struct PixelOutput {
    /// The covered pixels that were not discarded.
    pub mask: u32,
    /// The colors by location.
    pub colors: Vec<[Word; 4]>,
    /// `gl_FragDepth`, if the program writes it.
    pub depth: Word,
}

impl Default for PixelOutput {
    fn default() -> Self {
        Self {
            mask: 0,
            colors: Vec::new(),
            depth: [0; LANES],
        }
    }
}
