//! The shading languages GLSL ES 1.00 and 3.00: checks shaders, links them to
//! programs and runs those for many vertices or pixels at once.

/// How many vertices or pixels take a step together. Pixels come in squares of
/// two by two: lanes 4n and 4n+1 are neighbours in a row, 4n+2 and 4n+3 lie
/// below them.
pub const LANES: usize = 32;

/// A number of 32 bits for each lane: the bits of a fraction or whole number,
/// or 0 and 1 for false and true.
pub type Word = [u32; LANES];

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
