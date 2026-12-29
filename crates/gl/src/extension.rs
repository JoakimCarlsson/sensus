//! The extensions of WebGL that programs can ask for.

use crate::context::Context;
use crate::names::*;
use std::ops::RangeInclusive;

/// An extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extension {
    /// `ANGLE_instanced_arrays`
    InstancedArrays,
    /// `EXT_blend_minmax`
    BlendMinmax,
    /// `EXT_color_buffer_float`
    ColorBufferFloat,
    /// `EXT_color_buffer_half_float`
    ColorBufferHalfFloat,
    /// `EXT_float_blend`
    FloatBlend,
    /// `EXT_frag_depth`
    FragDepth,
    /// `EXT_shader_texture_lod`
    ShaderTextureLod,
    /// `EXT_sRGB`
    Srgb,
    /// `EXT_texture_compression_bptc`
    CompressionBptc,
    /// `EXT_texture_compression_rgtc`
    CompressionRgtc,
    /// `EXT_texture_filter_anisotropic`
    FilterAnisotropic,
    /// `EXT_texture_mirror_clamp_to_edge`
    MirrorClamp,
    /// `OES_draw_buffers_indexed`
    DrawBuffersIndexed,
    /// `OES_element_index_uint`
    ElementIndexUint,
    /// `OES_fbo_render_mipmap`
    FboRenderMipmap,
    /// `OES_standard_derivatives`
    StandardDerivatives,
    /// `OES_texture_float`
    TextureFloat,
    /// `OES_texture_float_linear`
    TextureFloatLinear,
    /// `OES_texture_half_float`
    TextureHalfFloat,
    /// `OES_texture_half_float_linear`
    TextureHalfFloatLinear,
    /// `OES_vertex_array_object`
    VertexArrayObject,
    /// `WEBGL_color_buffer_float`
    ColorBufferFloatOld,
    /// `WEBGL_compressed_texture_astc`
    CompressedAstc,
    /// `WEBGL_compressed_texture_etc`
    CompressedEtc,
    /// `WEBGL_compressed_texture_etc1`
    CompressedEtc1,
    /// `WEBGL_compressed_texture_s3tc`
    CompressedS3tc,
    /// `WEBGL_compressed_texture_s3tc_srgb`
    CompressedS3tcSrgb,
    /// `WEBGL_debug_renderer_info`
    DebugRendererInfo,
    /// `WEBGL_debug_shaders`
    DebugShaders,
    /// `WEBGL_depth_texture`
    DepthTexture,
    /// `WEBGL_draw_buffers`
    DrawBuffers,
    /// `WEBGL_lose_context`
    LoseContext,
    /// `WEBGL_multi_draw`
    MultiDraw,
}

use Extension::*;

/// The versions of WebGL an extension belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum For {
    /// Only WebGL 1.
    Old,
    /// Only WebGL 2.
    Modern,
    /// Both.
    Both,
}

/// All extensions with their names, in the order they are listed in.
static KNOWN: &[(&str, Extension, For)] = &[
    ("ANGLE_instanced_arrays", InstancedArrays, For::Old),
    ("EXT_blend_minmax", BlendMinmax, For::Old),
    ("EXT_color_buffer_float", ColorBufferFloat, For::Modern),
    (
        "EXT_color_buffer_half_float",
        ColorBufferHalfFloat,
        For::Both,
    ),
    ("EXT_float_blend", FloatBlend, For::Both),
    ("EXT_frag_depth", FragDepth, For::Old),
    ("EXT_shader_texture_lod", ShaderTextureLod, For::Old),
    ("EXT_texture_compression_bptc", CompressionBptc, For::Both),
    ("EXT_texture_compression_rgtc", CompressionRgtc, For::Both),
    (
        "EXT_texture_filter_anisotropic",
        FilterAnisotropic,
        For::Both,
    ),
    ("EXT_texture_mirror_clamp_to_edge", MirrorClamp, For::Both),
    ("EXT_sRGB", Srgb, For::Old),
    ("OES_draw_buffers_indexed", DrawBuffersIndexed, For::Modern),
    ("OES_element_index_uint", ElementIndexUint, For::Old),
    ("OES_fbo_render_mipmap", FboRenderMipmap, For::Old),
    ("OES_standard_derivatives", StandardDerivatives, For::Old),
    ("OES_texture_float", TextureFloat, For::Old),
    ("OES_texture_float_linear", TextureFloatLinear, For::Both),
    ("OES_texture_half_float", TextureHalfFloat, For::Old),
    (
        "OES_texture_half_float_linear",
        TextureHalfFloatLinear,
        For::Old,
    ),
    ("OES_vertex_array_object", VertexArrayObject, For::Old),
    ("WEBGL_color_buffer_float", ColorBufferFloatOld, For::Old),
    ("WEBGL_compressed_texture_astc", CompressedAstc, For::Both),
    ("WEBGL_compressed_texture_etc", CompressedEtc, For::Both),
    ("WEBGL_compressed_texture_etc1", CompressedEtc1, For::Both),
    ("WEBGL_compressed_texture_s3tc", CompressedS3tc, For::Both),
    (
        "WEBGL_compressed_texture_s3tc_srgb",
        CompressedS3tcSrgb,
        For::Both,
    ),
    ("WEBGL_debug_renderer_info", DebugRendererInfo, For::Both),
    ("WEBGL_debug_shaders", DebugShaders, For::Both),
    ("WEBGL_depth_texture", DepthTexture, For::Old),
    ("WEBGL_draw_buffers", DrawBuffers, For::Old),
    ("WEBGL_lose_context", LoseContext, For::Both),
    ("WEBGL_multi_draw", MultiDraw, For::Both),
];

/// The names of packed formats by the extension that has them.
pub static PACKED: &[(Extension, RangeInclusive<u32>)] = &[
    (
        CompressionBptc,
        COMPRESSED_RGBA_BPTC_UNORM_EXT..=COMPRESSED_RGB_BPTC_UNSIGNED_FLOAT_EXT,
    ),
    (
        CompressionRgtc,
        COMPRESSED_RED_RGTC1_EXT..=COMPRESSED_SIGNED_RED_GREEN_RGTC2_EXT,
    ),
    (
        CompressedAstc,
        COMPRESSED_RGBA_ASTC_4X4..=COMPRESSED_RGBA_ASTC_4X4 + 13,
    ),
    (
        CompressedAstc,
        COMPRESSED_RGBA_ASTC_4X4 + 32..=COMPRESSED_RGBA_ASTC_4X4 + 45,
    ),
    (
        CompressedEtc,
        COMPRESSED_R11_EAC..=COMPRESSED_SRGB8_ALPHA8_ETC2_EAC,
    ),
    (
        CompressedEtc1,
        COMPRESSED_RGB_ETC1_WEBGL..=COMPRESSED_RGB_ETC1_WEBGL,
    ),
    (
        CompressedS3tc,
        COMPRESSED_RGB_S3TC_DXT1_EXT..=COMPRESSED_RGBA_S3TC_DXT5_EXT,
    ),
    (
        CompressedS3tcSrgb,
        COMPRESSED_SRGB_S3TC_DXT1_EXT..=COMPRESSED_SRGB_ALPHA_S3TC_DXT5_EXT,
    ),
];

/// The first format of ASTC blocks.
const COMPRESSED_RGBA_ASTC_4X4: u32 = 0x93b0;

/// Reports whether extensions for a version belong to a context.
fn fits(version: For, is_modern: bool) -> bool {
    version == For::Both || is_modern == (version == For::Modern)
}

/// Returns the names of the extensions of a version of WebGL.
pub fn names(is_modern: bool) -> impl Iterator<Item = &'static str> {
    let known = KNOWN.iter();
    known.filter_map(move |(name, _, version)| fits(*version, is_modern).then_some(*name))
}

impl Context {
    /// `getExtension`: switches an extension on. Returns its name as the
    /// specification writes it.
    pub fn extend(&mut self, name: &str) -> Option<(&'static str, Extension)> {
        let is_same = |known: &&(&str, Extension, For)| {
            known.0.eq_ignore_ascii_case(name) && fits(known.2, self.is_modern)
        };
        let (name, extension, _) = KNOWN.iter().find(is_same)?;
        let more: &[Extension] = match extension {
            TextureFloat => &[ColorBufferFloatOld, FloatBlend],
            TextureHalfFloat => &[ColorBufferHalfFloat],
            ColorBufferFloat | ColorBufferFloatOld => &[FloatBlend],
            MultiDraw if !self.is_modern => &[InstancedArrays],
            _ => &[],
        };
        for own in more.iter().chain([extension]) {
            self.extensions |= 1 << *own as u32;
        }
        Some((name, *extension))
    }
}
