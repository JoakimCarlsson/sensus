//! The functions and variables the languages bring.

use super::tree::{Base, BuiltIn, Precision, Type};
use super::{Features, Numbers, Shape, Stage, limits};

/// How a texture is looked up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Fetch {
    /// Whether the place is divided by its last component.
    pub is_projected: bool,
    /// Whether the level is given.
    pub has_level: bool,
    /// Whether the changes of the place are given.
    pub has_changes: bool,
    /// Whether an offset in texels is given.
    pub has_offset: bool,
    /// Whether the place is a texel.
    pub is_exact: bool,
}

/// What a function of the language does. The names are those of the language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[rustfmt::skip]
pub(super) enum Duty {
    Radians, Degrees, Sin, Cos, Tan, Asin, Acos, Atan, Sinh, Cosh, Tanh, Asinh, Acosh, Atanh,
    Pow, Exp, Log, Exp2, Log2, Sqrt, InverseSqrt,
    Abs, Sign, Floor, Trunc, Round, RoundEven, Ceil, Fract, Mod, Modf, Min, Max, Clamp, Mix, Step,
    Smoothstep, IsNan, IsInf, SameBits,
    PackSnorm, UnpackSnorm, PackUnorm, UnpackUnorm, PackHalf, UnpackHalf,
    Length, Distance, Dot, Cross, Normalize, FaceForward, Reflect, Refract,
    MatrixCompMult, OuterProduct, Transpose, Determinant, Inverse,
    Less, LessEqual, Greater, GreaterEqual, Equal, NotEqual, Any, All, Not,
    ChangeRight, ChangeDown, Change,
    TextureSize,
    Texture(Fetch),
}

/// A function of the language with one kind of parameters.
pub(super) struct Entry {
    /// Its name.
    pub name: &'static str,
    /// The versions that have it and what else has to hold: `1` and `3` for
    /// the versions, `v` and `f` for the stages, `d` and `l` for extensions.
    needs: &'static str,
    /// The type of the result, as [`Fit`] reads it.
    result: &'static str,
    /// The types of the parameters.
    parameters: &'static str,
    /// What it does.
    pub duty: Duty,
}

/// Makes an entry of the table.
const fn entry(
    name: &'static str,
    needs: &'static str,
    result: &'static str,
    parameters: &'static str,
    duty: Duty,
) -> Entry {
    Entry {
        name,
        needs,
        result,
        parameters,
        duty,
    }
}

/// Makes the way a texture is looked up from letters: `p`rojected, `l`evel,
/// `c`hanges, `o`ffset, `e`xact.
const fn fetch(letters: &str) -> Duty {
    let mut how = Fetch {
        is_projected: false,
        has_level: false,
        has_changes: false,
        has_offset: false,
        is_exact: false,
    };
    let bytes = letters.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'p' => how.is_projected = true,
            b'l' => how.has_level = true,
            b'c' => how.has_changes = true,
            b'o' => how.has_offset = true,
            _ => how.is_exact = true,
        }
        at += 1;
    }
    Duty::Texture(how)
}

/// All functions of the languages.
#[rustfmt::skip]
pub(super) const LIBRARY: &[Entry] = &[
    entry("radians", "13", "F", "F", Duty::Radians),
    entry("degrees", "13", "F", "F", Duty::Degrees),
    entry("sin", "13", "F", "F", Duty::Sin),
    entry("cos", "13", "F", "F", Duty::Cos),
    entry("tan", "13", "F", "F", Duty::Tan),
    entry("asin", "13", "F", "F", Duty::Asin),
    entry("acos", "13", "F", "F", Duty::Acos),
    entry("atan", "13", "F", "F", Duty::Atan),
    entry("atan", "13", "F", "F F", Duty::Atan),
    entry("sinh", "3", "F", "F", Duty::Sinh),
    entry("cosh", "3", "F", "F", Duty::Cosh),
    entry("tanh", "3", "F", "F", Duty::Tanh),
    entry("asinh", "3", "F", "F", Duty::Asinh),
    entry("acosh", "3", "F", "F", Duty::Acosh),
    entry("atanh", "3", "F", "F", Duty::Atanh),
    entry("pow", "13", "F", "F F", Duty::Pow),
    entry("exp", "13", "F", "F", Duty::Exp),
    entry("log", "13", "F", "F", Duty::Log),
    entry("exp2", "13", "F", "F", Duty::Exp2),
    entry("log2", "13", "F", "F", Duty::Log2),
    entry("sqrt", "13", "F", "F", Duty::Sqrt),
    entry("inversesqrt", "13", "F", "F", Duty::InverseSqrt),
    entry("abs", "13", "F", "F", Duty::Abs),
    entry("abs", "3", "I", "I", Duty::Abs),
    entry("sign", "13", "F", "F", Duty::Sign),
    entry("sign", "3", "I", "I", Duty::Sign),
    entry("floor", "13", "F", "F", Duty::Floor),
    entry("trunc", "3", "F", "F", Duty::Trunc),
    entry("round", "3", "F", "F", Duty::Round),
    entry("roundEven", "3", "F", "F", Duty::RoundEven),
    entry("ceil", "13", "F", "F", Duty::Ceil),
    entry("fract", "13", "F", "F", Duty::Fract),
    entry("mod", "13", "F", "F f", Duty::Mod),
    entry("mod", "13", "F", "F F", Duty::Mod),
    entry("modf", "3", "F", "F F", Duty::Modf),
    entry("min", "13", "F", "F f", Duty::Min),
    entry("min", "13", "F", "F F", Duty::Min),
    entry("min", "3", "I", "I i", Duty::Min),
    entry("min", "3", "I", "I I", Duty::Min),
    entry("min", "3", "U", "U u", Duty::Min),
    entry("min", "3", "U", "U U", Duty::Min),
    entry("max", "13", "F", "F f", Duty::Max),
    entry("max", "13", "F", "F F", Duty::Max),
    entry("max", "3", "I", "I i", Duty::Max),
    entry("max", "3", "I", "I I", Duty::Max),
    entry("max", "3", "U", "U u", Duty::Max),
    entry("max", "3", "U", "U U", Duty::Max),
    entry("clamp", "13", "F", "F f f", Duty::Clamp),
    entry("clamp", "13", "F", "F F F", Duty::Clamp),
    entry("clamp", "3", "I", "I i i", Duty::Clamp),
    entry("clamp", "3", "I", "I I I", Duty::Clamp),
    entry("clamp", "3", "U", "U u u", Duty::Clamp),
    entry("clamp", "3", "U", "U U U", Duty::Clamp),
    entry("mix", "13", "F", "F F f", Duty::Mix),
    entry("mix", "13", "F", "F F F", Duty::Mix),
    entry("mix", "3", "F", "F F B", Duty::Mix),
    entry("step", "13", "F", "f F", Duty::Step),
    entry("step", "13", "F", "F F", Duty::Step),
    entry("smoothstep", "13", "F", "f f F", Duty::Smoothstep),
    entry("smoothstep", "13", "F", "F F F", Duty::Smoothstep),
    entry("isnan", "3", "B", "F", Duty::IsNan),
    entry("isinf", "3", "B", "F", Duty::IsInf),
    entry("floatBitsToInt", "3", "I", "F", Duty::SameBits),
    entry("floatBitsToUint", "3", "U", "F", Duty::SameBits),
    entry("intBitsToFloat", "3", "F", "I", Duty::SameBits),
    entry("uintBitsToFloat", "3", "F", "U", Duty::SameBits),
    entry("packSnorm2x16", "3", "u", "v2", Duty::PackSnorm),
    entry("unpackSnorm2x16", "3", "v2", "u", Duty::UnpackSnorm),
    entry("packUnorm2x16", "3", "u", "v2", Duty::PackUnorm),
    entry("unpackUnorm2x16", "3", "v2", "u", Duty::UnpackUnorm),
    entry("packHalf2x16", "3", "u", "v2", Duty::PackHalf),
    entry("unpackHalf2x16", "3", "v2", "u", Duty::UnpackHalf),
    entry("length", "13", "f", "F", Duty::Length),
    entry("distance", "13", "f", "F F", Duty::Distance),
    entry("dot", "13", "f", "F F", Duty::Dot),
    entry("cross", "13", "v3", "v3 v3", Duty::Cross),
    entry("normalize", "13", "F", "F", Duty::Normalize),
    entry("faceforward", "13", "F", "F F F", Duty::FaceForward),
    entry("reflect", "13", "F", "F F", Duty::Reflect),
    entry("refract", "13", "F", "F F f", Duty::Refract),
    entry("matrixCompMult", "13", "M", "M M", Duty::MatrixCompMult),
    entry("outerProduct", "3", "O", "V W", Duty::OuterProduct),
    entry("transpose", "3", "T", "M", Duty::Transpose),
    entry("determinant", "3", "f", "S", Duty::Determinant),
    entry("inverse", "3", "M", "S", Duty::Inverse),
    entry("lessThan", "13", "L", "V V", Duty::Less),
    entry("lessThan", "13", "L", "J J", Duty::Less),
    entry("lessThan", "3", "L", "K K", Duty::Less),
    entry("lessThanEqual", "13", "L", "V V", Duty::LessEqual),
    entry("lessThanEqual", "13", "L", "J J", Duty::LessEqual),
    entry("lessThanEqual", "3", "L", "K K", Duty::LessEqual),
    entry("greaterThan", "13", "L", "V V", Duty::Greater),
    entry("greaterThan", "13", "L", "J J", Duty::Greater),
    entry("greaterThan", "3", "L", "K K", Duty::Greater),
    entry("greaterThanEqual", "13", "L", "V V", Duty::GreaterEqual),
    entry("greaterThanEqual", "13", "L", "J J", Duty::GreaterEqual),
    entry("greaterThanEqual", "3", "L", "K K", Duty::GreaterEqual),
    entry("equal", "13", "L", "V V", Duty::Equal),
    entry("equal", "13", "L", "J J", Duty::Equal),
    entry("equal", "3", "L", "K K", Duty::Equal),
    entry("equal", "13", "L", "L L", Duty::Equal),
    entry("notEqual", "13", "L", "V V", Duty::NotEqual),
    entry("notEqual", "13", "L", "J J", Duty::NotEqual),
    entry("notEqual", "3", "L", "K K", Duty::NotEqual),
    entry("notEqual", "13", "L", "L L", Duty::NotEqual),
    entry("any", "13", "b", "L", Duty::Any),
    entry("all", "13", "b", "L", Duty::All),
    entry("not", "13", "L", "L", Duty::Not),
    entry("dFdx", "1df", "F", "F", Duty::ChangeRight),
    entry("dFdy", "1df", "F", "F", Duty::ChangeDown),
    entry("fwidth", "1df", "F", "F", Duty::Change),
    entry("dFdx", "3f", "F", "F", Duty::ChangeRight),
    entry("dFdy", "3f", "F", "F", Duty::ChangeDown),
    entry("fwidth", "3f", "F", "F", Duty::Change),
    entry("texture2D", "1", "G", "g2 v2", fetch("")),
    entry("texture2D", "1f", "G", "g2 v2 f", fetch("")),
    entry("texture2DProj", "1", "G", "g2 v3", fetch("p")),
    entry("texture2DProj", "1f", "G", "g2 v3 f", fetch("p")),
    entry("texture2DProj", "1", "G", "g2 v4", fetch("p")),
    entry("texture2DProj", "1f", "G", "g2 v4 f", fetch("p")),
    entry("texture2DLod", "1v", "G", "g2 v2 f", fetch("l")),
    entry("texture2DProjLod", "1v", "G", "g2 v3 f", fetch("pl")),
    entry("texture2DProjLod", "1v", "G", "g2 v4 f", fetch("pl")),
    entry("textureCube", "1", "G", "gC v3", fetch("")),
    entry("textureCube", "1f", "G", "gC v3 f", fetch("")),
    entry("textureCubeLod", "1v", "G", "gC v3 f", fetch("l")),
    entry("texture2DLodEXT", "1lf", "G", "g2 v2 f", fetch("l")),
    entry("texture2DProjLodEXT", "1lf", "G", "g2 v3 f", fetch("pl")),
    entry("texture2DProjLodEXT", "1lf", "G", "g2 v4 f", fetch("pl")),
    entry("textureCubeLodEXT", "1lf", "G", "gC v3 f", fetch("l")),
    entry("texture2DGradEXT", "1lf", "G", "g2 v2 v2 v2", fetch("c")),
    entry("texture2DProjGradEXT", "1lf", "G", "g2 v3 v2 v2", fetch("pc")),
    entry("texture2DProjGradEXT", "1lf", "G", "g2 v4 v2 v2", fetch("pc")),
    entry("textureCubeGradEXT", "1lf", "G", "gC v3 v3 v3", fetch("c")),
    entry("textureSize", "3", "w2", "g2 i", Duty::TextureSize),
    entry("textureSize", "3", "w3", "g3 i", Duty::TextureSize),
    entry("textureSize", "3", "w2", "gC i", Duty::TextureSize),
    entry("textureSize", "3", "w3", "gA i", Duty::TextureSize),
    entry("textureSize", "3", "w2", "s2 i", Duty::TextureSize),
    entry("textureSize", "3", "w2", "sC i", Duty::TextureSize),
    entry("textureSize", "3", "w3", "sA i", Duty::TextureSize),
    entry("texture", "3", "G", "g2 v2", fetch("")),
    entry("texture", "3f", "G", "g2 v2 f", fetch("")),
    entry("texture", "3", "G", "g3 v3", fetch("")),
    entry("texture", "3f", "G", "g3 v3 f", fetch("")),
    entry("texture", "3", "G", "gC v3", fetch("")),
    entry("texture", "3f", "G", "gC v3 f", fetch("")),
    entry("texture", "3", "G", "gA v3", fetch("")),
    entry("texture", "3f", "G", "gA v3 f", fetch("")),
    entry("texture", "3", "f", "s2 v3", fetch("")),
    entry("texture", "3f", "f", "s2 v3 f", fetch("")),
    entry("texture", "3", "f", "sC v4", fetch("")),
    entry("texture", "3f", "f", "sC v4 f", fetch("")),
    entry("texture", "3", "f", "sA v4", fetch("")),
    entry("textureProj", "3", "G", "g2 v3", fetch("p")),
    entry("textureProj", "3f", "G", "g2 v3 f", fetch("p")),
    entry("textureProj", "3", "G", "g2 v4", fetch("p")),
    entry("textureProj", "3f", "G", "g2 v4 f", fetch("p")),
    entry("textureProj", "3", "G", "g3 v4", fetch("p")),
    entry("textureProj", "3f", "G", "g3 v4 f", fetch("p")),
    entry("textureProj", "3", "f", "s2 v4", fetch("p")),
    entry("textureProj", "3f", "f", "s2 v4 f", fetch("p")),
    entry("textureLod", "3", "G", "g2 v2 f", fetch("l")),
    entry("textureLod", "3", "G", "g3 v3 f", fetch("l")),
    entry("textureLod", "3", "G", "gC v3 f", fetch("l")),
    entry("textureLod", "3", "G", "gA v3 f", fetch("l")),
    entry("textureLod", "3", "f", "s2 v3 f", fetch("l")),
    entry("textureOffset", "3", "G", "g2 v2 w2", fetch("o")),
    entry("textureOffset", "3f", "G", "g2 v2 w2 f", fetch("o")),
    entry("textureOffset", "3", "G", "g3 v3 w3", fetch("o")),
    entry("textureOffset", "3f", "G", "g3 v3 w3 f", fetch("o")),
    entry("textureOffset", "3", "G", "gA v3 w2", fetch("o")),
    entry("textureOffset", "3f", "G", "gA v3 w2 f", fetch("o")),
    entry("textureOffset", "3", "f", "s2 v3 w2", fetch("o")),
    entry("textureOffset", "3f", "f", "s2 v3 w2 f", fetch("o")),
    entry("texelFetch", "3", "G", "g2 w2 i", fetch("e")),
    entry("texelFetch", "3", "G", "g3 w3 i", fetch("e")),
    entry("texelFetch", "3", "G", "gA w3 i", fetch("e")),
    entry("texelFetchOffset", "3", "G", "g2 w2 i w2", fetch("eo")),
    entry("texelFetchOffset", "3", "G", "g3 w3 i w3", fetch("eo")),
    entry("texelFetchOffset", "3", "G", "gA w3 i w2", fetch("eo")),
    entry("textureProjOffset", "3", "G", "g2 v3 w2", fetch("po")),
    entry("textureProjOffset", "3f", "G", "g2 v3 w2 f", fetch("po")),
    entry("textureProjOffset", "3", "G", "g2 v4 w2", fetch("po")),
    entry("textureProjOffset", "3f", "G", "g2 v4 w2 f", fetch("po")),
    entry("textureProjOffset", "3", "G", "g3 v4 w3", fetch("po")),
    entry("textureProjOffset", "3f", "G", "g3 v4 w3 f", fetch("po")),
    entry("textureProjOffset", "3", "f", "s2 v4 w2", fetch("po")),
    entry("textureProjOffset", "3f", "f", "s2 v4 w2 f", fetch("po")),
    entry("textureLodOffset", "3", "G", "g2 v2 f w2", fetch("lo")),
    entry("textureLodOffset", "3", "G", "g3 v3 f w3", fetch("lo")),
    entry("textureLodOffset", "3", "G", "gA v3 f w2", fetch("lo")),
    entry("textureLodOffset", "3", "f", "s2 v3 f w2", fetch("lo")),
    entry("textureProjLod", "3", "G", "g2 v3 f", fetch("pl")),
    entry("textureProjLod", "3", "G", "g2 v4 f", fetch("pl")),
    entry("textureProjLod", "3", "G", "g3 v4 f", fetch("pl")),
    entry("textureProjLod", "3", "f", "s2 v4 f", fetch("pl")),
    entry("textureProjLodOffset", "3", "G", "g2 v3 f w2", fetch("plo")),
    entry("textureProjLodOffset", "3", "G", "g2 v4 f w2", fetch("plo")),
    entry("textureProjLodOffset", "3", "G", "g3 v4 f w3", fetch("plo")),
    entry("textureProjLodOffset", "3", "f", "s2 v4 f w2", fetch("plo")),
    entry("textureGrad", "3", "G", "g2 v2 v2 v2", fetch("c")),
    entry("textureGrad", "3", "G", "g3 v3 v3 v3", fetch("c")),
    entry("textureGrad", "3", "G", "gC v3 v3 v3", fetch("c")),
    entry("textureGrad", "3", "G", "gA v3 v2 v2", fetch("c")),
    entry("textureGrad", "3", "f", "s2 v3 v2 v2", fetch("c")),
    entry("textureGrad", "3", "f", "sC v4 v3 v3", fetch("c")),
    entry("textureGrad", "3", "f", "sA v4 v2 v2", fetch("c")),
    entry("textureGradOffset", "3", "G", "g2 v2 v2 v2 w2", fetch("co")),
    entry("textureGradOffset", "3", "G", "g3 v3 v3 v3 w3", fetch("co")),
    entry("textureGradOffset", "3", "G", "gA v3 v2 v2 w2", fetch("co")),
    entry("textureGradOffset", "3", "f", "s2 v3 v2 v2 w2", fetch("co")),
    entry("textureGradOffset", "3", "f", "sA v4 v2 v2 w2", fetch("co")),
    entry("textureProjGrad", "3", "G", "g2 v3 v2 v2", fetch("pc")),
    entry("textureProjGrad", "3", "G", "g2 v4 v2 v2", fetch("pc")),
    entry("textureProjGrad", "3", "G", "g3 v4 v3 v3", fetch("pc")),
    entry("textureProjGrad", "3", "f", "s2 v4 v2 v2", fetch("pc")),
    entry("textureProjGradOffset", "3", "G", "g2 v3 v2 v2 w2", fetch("pco")),
    entry("textureProjGradOffset", "3", "G", "g2 v4 v2 v2 w2", fetch("pco")),
    entry("textureProjGradOffset", "3", "G", "g3 v4 v3 v3 w3", fetch("pco")),
    entry("textureProjGradOffset", "3", "f", "s2 v4 v2 v2 w2", fetch("pco")),
];

/// What a shader may use.
#[derive(Clone, Copy, Debug)]
pub(super) struct Allowed {
    /// 100 or 300.
    pub version: u32,
    /// What the shader works on.
    pub stage: Stage,
    /// The extensions that are switched on.
    pub enabled: Features,
    /// Whether `WEBGL_draw_buffers` is there.
    pub has_buffers: bool,
}

impl Entry {
    /// Says whether shaders of a kind have the function, no matter which
    /// extensions they switched on.
    pub fn is_known(&self, allowed: &Allowed) -> bool {
        let is_vertex = allowed.stage == Stage::Vertex;
        self.needs
            .contains(if allowed.version == 100 { '1' } else { '3' })
            && !(self.needs.contains('v') && !is_vertex)
            && !(self.needs.contains('f') && is_vertex)
    }

    /// Returns the extension that is missing, if one is.
    pub fn missing(&self, allowed: &Allowed) -> Option<&'static str> {
        if self.needs.contains('d') && !allowed.enabled.derivatives {
            Some("GL_OES_standard_derivatives")
        } else if self.needs.contains('l') && !allowed.enabled.lod {
            Some("GL_EXT_shader_texture_lod")
        } else {
            None
        }
    }

    /// Returns the type of the result for arguments of some types, if the
    /// function takes them.
    pub fn accept(&self, arguments: &[&Type]) -> Option<Type> {
        let mut fit = Fit::default();
        let mut parameters = self.parameters.split(' ');
        for argument in arguments {
            if argument.list.is_some() || !fit.takes(parameters.next()?, argument) {
                return None;
            }
        }
        if parameters.next().is_some() {
            return None;
        }
        Some(fit.result(self.result))
    }
}

/// What the letters in signatures stand for during a comparison.
///
/// `F`, `I`, `U` and `B` are scalars or vectors of one size; `V`, `J`, `K` and
/// `L` the same without scalars; small letters are scalars; `v` and `w` with a
/// digit are vectors of fractions and whole numbers; `M` is a matrix, `S` a
/// square one; `g` and `s` with a shape are textures with and without colors.
#[derive(Default)]
struct Fit {
    /// The size of vectors.
    rows: Option<u8>,
    /// The size of the second vector of `outerProduct`.
    others: u8,
    /// The size of matrices.
    matrix: Option<(u8, u8)>,
    /// What a texture gives.
    numbers: Option<Numbers>,
}

impl Fit {
    /// Says whether a parameter takes an argument.
    fn takes(&mut self, parameter: &str, argument: &Type) -> bool {
        let bytes = parameter.as_bytes();
        let base = match bytes[0] {
            b'F' | b'V' | b'W' | b'f' | b'v' | b'M' | b'S' => Base::Float,
            b'I' | b'J' | b'i' | b'w' => Base::Int,
            b'U' | b'K' | b'u' => Base::Uint,
            b'B' | b'L' | b'b' => Base::Bool,
            _ => return self.takes_texture(bytes, argument),
        };
        if argument.base != base {
            return false;
        }
        if matches!(bytes[0], b'M' | b'S') {
            let size = (argument.columns, argument.rows);
            return size.0 > 1
                && (bytes[0] == b'M' || size.0 == size.1)
                && *self.matrix.get_or_insert(size) == size;
        }
        if argument.columns > 1 {
            return false;
        }
        match bytes[0] {
            b'f' | b'i' | b'u' | b'b' => argument.rows == 1,
            b'v' | b'w' => argument.rows == bytes[1] - b'0',
            b'W' => {
                self.others = argument.rows;
                argument.rows > 1
            }
            letter => {
                let is_vector = matches!(letter, b'V' | b'J' | b'K' | b'L');
                (argument.rows > 1 || !is_vector)
                    && *self.rows.get_or_insert(argument.rows) == argument.rows
            }
        }
    }

    /// Says whether a parameter takes a texture.
    fn takes_texture(&mut self, bytes: &[u8], argument: &Type) -> bool {
        let Base::Sampler(shape, numbers) = argument.base else {
            return false;
        };
        self.numbers = Some(numbers);
        let wanted = match bytes[1] {
            b'2' => Shape::Plane,
            b'3' => Shape::Solid,
            b'C' => Shape::Cube,
            _ => Shape::Stack,
        };
        shape == wanted && (bytes[0] == b's') == (numbers == Numbers::Shadow)
    }

    /// Returns the type of the result.
    fn result(&self, result: &str) -> Type {
        let bytes = result.as_bytes();
        let rows = self.rows.unwrap_or(1);
        let (columns, high) = self.matrix.unwrap_or((1, 1));
        match bytes[0] {
            b'F' => Type::vector(Base::Float, rows),
            b'I' => Type::vector(Base::Int, rows),
            b'U' => Type::vector(Base::Uint, rows),
            b'B' | b'L' => Type::vector(Base::Bool, rows),
            b'f' => Type::FLOAT,
            b'u' => Type::scalar(Base::Uint),
            b'b' => Type::BOOL,
            b'v' => Type::vector(Base::Float, bytes[1] - b'0'),
            b'w' => Type::vector(Base::Int, bytes[1] - b'0'),
            b'M' => Type::matrix(columns, high),
            b'T' => Type::matrix(high, columns),
            b'O' => Type::matrix(self.others, rows),
            _ => match self.numbers {
                Some(Numbers::Int) => Type::vector(Base::Int, 4),
                Some(Numbers::Uint) => Type::vector(Base::Uint, 4),
                _ => Type::vector(Base::Float, 4),
            },
        }
    }
}

/// Returns a variable of the language with its type and precision.
pub(super) fn find_variable(
    name: &str,
    allowed: &Allowed,
) -> Option<(BuiltIn, Type, Option<Precision>)> {
    let is_vertex = allowed.stage == Stage::Vertex;
    let is_modern = allowed.version == 300;
    let vector = |rows| Type::vector(Base::Float, rows);
    let colors = |count| Type {
        list: Some(count),
        ..vector(4)
    };
    let high = Some(Precision::High);
    let medium = Some(Precision::Medium);
    Some(match name {
        "gl_Position" if is_vertex => (BuiltIn::Position, vector(4), high),
        "gl_PointSize" if is_vertex => (
            BuiltIn::PointSize,
            Type::FLOAT,
            if is_modern { high } else { medium },
        ),
        "gl_VertexID" if is_vertex && is_modern => (BuiltIn::VertexId, Type::INT, high),
        "gl_InstanceID" if is_vertex && is_modern => (BuiltIn::InstanceId, Type::INT, high),
        "gl_FragCoord" if !is_vertex => (
            BuiltIn::FragCoord,
            vector(4),
            if is_modern { high } else { medium },
        ),
        "gl_FrontFacing" if !is_vertex => (BuiltIn::FrontFacing, Type::BOOL, None),
        "gl_PointCoord" if !is_vertex => (BuiltIn::PointCoord, vector(2), medium),
        "gl_FragColor" if !is_vertex && !is_modern => (BuiltIn::FragColor, vector(4), medium),
        "gl_FragData" if !is_vertex && !is_modern => {
            let count = if allowed.enabled.buffers {
                limits::DRAW_BUFFERS
            } else {
                1
            };
            (BuiltIn::FragData, colors(count), medium)
        }
        "gl_FragDepth" if !is_vertex && is_modern => (BuiltIn::FragDepth, Type::FLOAT, high),
        "gl_FragDepthEXT" if !is_vertex && !is_modern && allowed.enabled.depth => {
            (BuiltIn::FragDepth, Type::FLOAT, high)
        }
        _ => return None,
    })
}

/// Returns a constant of the language.
pub(super) fn find_constant(name: &str, allowed: &Allowed) -> Option<i32> {
    let is_modern = allowed.version == 300;
    Some(match name {
        "gl_MaxVertexAttribs" => limits::ATTRIBUTES.cast_signed(),
        "gl_MaxVertexUniformVectors" | "gl_MaxFragmentUniformVectors" => {
            limits::UNIFORM_VECTORS.cast_signed()
        }
        "gl_MaxVaryingVectors" if !is_modern => limits::VARYING_VECTORS.cast_signed(),
        "gl_MaxVertexOutputVectors" | "gl_MaxFragmentInputVectors" if is_modern => {
            limits::VARYING_VECTORS.cast_signed() + 1
        }
        "gl_MaxVertexTextureImageUnits" | "gl_MaxTextureImageUnits" => limits::UNITS.cast_signed(),
        "gl_MaxCombinedTextureImageUnits" => limits::ALL_UNITS.cast_signed(),
        "gl_MaxDrawBuffers" if !is_modern && !allowed.has_buffers => 1,
        "gl_MaxDrawBuffers" => limits::DRAW_BUFFERS.cast_signed(),
        "gl_MinProgramTexelOffset" if is_modern => limits::OFFSETS.0,
        "gl_MaxProgramTexelOffset" if is_modern => limits::OFFSETS.1,
        _ => return None,
    })
}
