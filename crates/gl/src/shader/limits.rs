//! How much shaders may use, as Chrome tells programs that ask.

/// Places for attributes.
pub const ATTRIBUTES: u32 = 16;
/// Rows of four words for uniforms outside of blocks, for each stage.
pub const UNIFORM_VECTORS: u32 = 4096;
/// Rows of four words that go from vertices to pixels.
pub const VARYING_VECTORS: u32 = 31;
/// Textures of a stage.
pub const UNITS: u32 = 32;
/// Textures of both stages.
pub const ALL_UNITS: u32 = 64;
/// Buffers that take colors.
pub const DRAW_BUFFERS: u32 = 6;
/// The least and greatest offset of texels.
pub const OFFSETS: (i32, i32) = (-8, 7);
/// Blocks of uniforms of a stage.
pub const BLOCKS: u32 = 14;
/// Bytes in a block of uniforms.
pub const BLOCK_SIZE: u32 = 65536;
/// Words written to buffers for a vertex.
pub const CAPTURED_WORDS: u32 = 128;
/// Words of an output that goes to a buffer of its own.
pub const SEPARATE_WORDS: u32 = 4;
/// Outputs that go to buffers of their own.
pub const SEPARATE_OUTPUTS: u32 = 4;

/// How deep expressions, statements and calls may nest.
pub(super) const DEPTH: usize = 256;
/// How deep structures may nest in WebGL.
pub(super) const STRUCTURE_DEPTH: u32 = 4;
/// How many words a variable may take.
pub(super) const VARIABLE_WORDS: u32 = 1 << 22;
/// How many words all variables of a shader's own may take.
pub(super) const OWN_WORDS: u32 = 1 << 22;
