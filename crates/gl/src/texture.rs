//! Textures and samplers: what programs do with them and which of their images
//! shaders see.

use crate::context::{Answer, Context, MOST_DEPTH, MOST_SIDE, Packing, UNITS, texture_place};
use crate::extension::{Extension, PACKED};
use crate::format::{self, Format, Kind, Layout};
use crate::image::{Image, Part, Rows};
use crate::names::*;
use crate::object::{Attachment, Object, Sampler, Texture};
use crate::sample::{Params, Unit};
use crate::shader::Numbers;
use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

/// The most levels a texture has.
const MOST_LEVELS: u32 = MOST_SIDE.ilog2() + 1;
/// The most bytes an image may take.
const MOST_BYTES: u64 = 1 << 31;

/// The colors of pixels of the page.
#[derive(Clone, Copy, Debug)]
pub enum Colors<'a> {
    /// Parts of 8 bits.
    Bytes(&'a [[u8; 4]]),
    /// Fractions with more bits, which may lie outside of 0 to 1.
    Numbers(&'a [[f32; 4]]),
}

/// Pixels of the page, the top row first.
#[derive(Clone, Copy, Debug)]
pub struct Picture<'a> {
    /// The pixels.
    pub colors: Colors<'a>,
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Whether they are multiplied by alpha.
    pub is_multiplied: bool,
    /// Whether they are to be.
    pub multiplies: bool,
    /// Whether the last row comes first.
    pub is_flipped: bool,
    /// Whether rows and pixels that are to be left out are.
    pub has_part: bool,
}

/// Returns pixels from one on. If they are to be flipped before a part is
/// chosen, their last row of a width comes first.
fn chosen<'p, T: Copy>(pixels: &'p [T], picture: &Picture, start: usize) -> Cow<'p, [T]> {
    if !(picture.is_flipped && picture.has_part) {
        return Cow::Borrowed(&pixels[start.min(pixels.len())..]);
    }
    let rows = pixels.chunks_exact(picture.width.max(1) as usize);
    Cow::Owned(rows.rev().flatten().skip(start).copied().collect())
}

/// Where texels come from.
#[derive(Clone, Copy, Debug)]
pub enum Source<'a> {
    /// Nowhere: they are zeros.
    None,
    /// An array of a program with the type of its numbers, or 0 for a
    /// `DataView`.
    Bytes(&'a [u8], u32),
    /// The buffer for texels, from a byte on.
    Buffer(i64),
    /// The page.
    Picture(Picture<'a>),
}

/// The image of a texture a function names.
struct Goal {
    /// The texture.
    texture: Rc<Texture>,
    /// The side of a cube.
    side: usize,
    /// The kind of the texture.
    target: u32,
}

/// Returns the type of the arrays that hold numbers of a type.
pub(crate) fn array_type(kind: u32) -> u32 {
    match kind {
        UNSIGNED_SHORT_4_4_4_4
        | UNSIGNED_SHORT_5_5_5_1
        | UNSIGNED_SHORT_5_6_5
        | HALF_FLOAT
        | HALF_FLOAT_OES => UNSIGNED_SHORT,
        UNSIGNED_INT_2_10_10_10_REV
        | UNSIGNED_INT_10F_11F_11F_REV
        | UNSIGNED_INT_5_9_9_9_REV
        | UNSIGNED_INT_24_8 => UNSIGNED_INT,
        FLOAT_32_UNSIGNED_INT_24_8_REV => u32::MAX,
        _ => kind,
    }
}

/// Where texels lie: the bytes from a row and a plane to the next, those before
/// the first texel and all that are needed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Extent {
    /// From a row to the next.
    pub row: usize,
    /// From a plane to the next.
    pub plane: usize,
    /// Before the first texel.
    pub start: usize,
    /// All.
    pub end: usize,
}

impl Packing {
    /// Works out where texels lie. Returns nothing if there are too many, or
    /// rows that are longer than the distance between them.
    pub(crate) fn extent(&self, layout: Layout, size: [u32; 3], is_solid: bool) -> Option<Extent> {
        let [width, height, depth] = size.map(|side| side as usize);
        let skips = self.skips.map(|skip| skip as usize);
        let across = match self.row_length {
            0 if skips[0] > 0 => return None,
            0 => width,
            length if (length as usize) < width.checked_add(skips[0])? => return None,
            length => length as usize,
        };
        let down = match self.image_height {
            0 => height,
            _ if !is_solid => height,
            rows if (rows as usize) < height.checked_add(skips[1])? => return None,
            rows => rows as usize,
        };
        let texel = layout.size();
        let row = across
            .checked_mul(texel)?
            .checked_next_multiple_of(self.alignment as usize)?;
        let plane = row.checked_mul(down)?;
        let skipped = if is_solid { skips[2] } else { 0 };
        let start = plane
            .checked_mul(skipped)?
            .checked_add(row.checked_mul(skips[1])?)?
            .checked_add(skips[0].checked_mul(texel)?)?;
        let end = if size.contains(&0) {
            0
        } else {
            plane
                .checked_mul(depth - 1)?
                .checked_add(row.checked_mul(height - 1)?)?
                .checked_add(width.checked_mul(texel)?)?
                .checked_add(start)?
        };
        Some(Extent {
            row,
            plane,
            start,
            end,
        })
    }
}

/// Writes pixels with many bits into an image, packed as programs would give
/// them.
fn write_numbers(
    image: &mut Image,
    part: Part,
    pixels: &[[f32; 4]],
    picture: &Picture,
    layout: Layout,
    extent: Extent,
) {
    let multiplies = picture.multiplies && !picture.is_multiplied;
    let is_short = layout.kind == UNSIGNED_INT_2_10_10_10_REV && image.format.name == RGB5_A1;
    let given = if is_short {
        Layout {
            base: RGBA,
            kind: UNSIGNED_SHORT_5_5_5_1,
        }
    } else {
        layout
    };
    let texel = given.size();
    let mut bytes = vec![0; pixels.len() * texel];
    for (pixel, out) in pixels.iter().zip(bytes.chunks_exact_mut(texel)) {
        let mut pixel = *pixel;
        if multiplies {
            let alpha = pixel[3];
            for color in &mut pixel[..3] {
                *color *= alpha;
            }
        }
        match layout.kind {
            UNSIGNED_INT_2_10_10_10_REV if is_short => {
                let word = pack_ten(pixel);
                let color = |from: u32, to: u32| (word >> from & 31) << to;
                let short = color(5, 11) | color(15, 6) | color(25, 1) | word >> 31;
                out.copy_from_slice(&(short as u16).to_ne_bytes());
            }
            UNSIGNED_INT_2_10_10_10_REV => out.copy_from_slice(&pack_ten(pixel).to_ne_bytes()),
            _ => layout.write(pixel.map(f32::to_bits), out),
        }
    }
    let rows = Rows {
        bytes: &bytes,
        layout: given,
        row: extent.row / 4 * texel,
        plane: extent.plane / 4 * texel,
        is_flipped: picture.is_flipped && !picture.has_part,
        multiplies: false,
    };
    image.write(part, &rows);
}

/// Packs a color for `UNSIGNED_INT_2_10_10_10_REV`. Fractions are cut off, as
/// Chrome does.
fn pack_ten(pixel: [f32; 4]) -> u32 {
    let part = |at: usize, most: f32| (pixel[at] * most).clamp(0.0, most) as u32;
    part(0, 1023.0) | part(1, 1023.0) << 10 | part(2, 1023.0) << 20 | part(3, 3.0) << 30
}

impl Context {
    /// `bindTexture`
    pub fn bind_texture(&mut self, target: u32, texture: Option<&Rc<Texture>>) {
        if !self.owns_any(texture) {
            return;
        }
        let place = texture_place(target).filter(|place| *place < 2 || self.is_modern);
        let Some(place) = place else {
            self.fail(INVALID_ENUM, "bindTexture: invalid target");
            return;
        };
        if let Some(texture) = texture {
            if texture.target.get() != 0 && texture.target.get() != target {
                let why = "bindTexture: textures can not be used with multiple targets";
                self.fail(INVALID_OPERATION, why);
                return;
            }
            texture.target.set(target);
            texture.tag.is_known.set(true);
        }
        self.units[self.active].textures[place] = texture.cloned();
    }

    /// `deleteTexture`
    pub fn delete_texture(&mut self, texture: &Rc<Texture>) {
        if !self.deletes(texture) {
            return;
        }
        for bound in self.units.iter_mut().flat_map(|unit| &mut unit.textures) {
            bound.take_if(|own| Rc::ptr_eq(own, texture));
        }
        self.detach(&|own| match own {
            Attachment::Texture { texture: own, .. } => Rc::ptr_eq(own, texture),
            Attachment::Renderbuffer(_) => false,
        });
    }

    /// Finds the texture bound to a target.
    fn bound_texture(&mut self, target: u32) -> Option<Rc<Texture>> {
        let place = texture_place(target).filter(|place| *place < 2 || self.is_modern);
        let Some(place) = place else {
            self.fail(INVALID_ENUM, "texture: invalid target");
            return None;
        };
        let found = self.units[self.active].textures[place].clone();
        if found.is_none() {
            self.fail(INVALID_OPERATION, "no texture is bound to the target");
        }
        found
    }

    /// Checks that a target is one of the functions for planes, or of those for
    /// blocks if `is_solid`.
    pub fn is_for(&mut self, target: u32, is_solid: bool) -> bool {
        let is_good = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) == is_solid;
        if !is_good {
            self.fail(INVALID_ENUM, "texture: invalid target");
        }
        is_good
    }

    /// Finds the image functions for images name. `is_solid` tells whether it
    /// has planes.
    fn goal(&mut self, target: u32, is_solid: bool) -> Option<Goal> {
        let (kind, side) = match target {
            TEXTURE_2D if !is_solid => (target, 0),
            TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z if !is_solid => (
                TEXTURE_CUBE_MAP,
                (target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize,
            ),
            TEXTURE_3D | TEXTURE_2D_ARRAY if is_solid => (target, 0),
            _ => {
                self.fail(INVALID_ENUM, "texture: invalid target");
                return None;
            }
        };
        let texture = self.bound_texture(kind)?;
        Some(Goal {
            texture,
            side,
            target: kind,
        })
    }

    /// Checks the number of a level.
    fn is_level(&mut self, level: i32, target: u32) -> bool {
        let most = match target {
            TEXTURE_3D => MOST_DEPTH.ilog2(),
            _ => MOST_LEVELS - 1,
        };
        let is_good = level >= 0 && level as u32 <= most;
        if !is_good {
            self.fail(INVALID_VALUE, "texture: level out of range");
        }
        is_good
    }

    /// Checks the size of a level.
    fn is_size(&mut self, target: u32, level: i32, size: [i32; 3]) -> bool {
        let (side, depth) = match target {
            TEXTURE_3D => (MOST_DEPTH, MOST_DEPTH >> level),
            TEXTURE_2D_ARRAY => (MOST_SIDE, MOST_DEPTH),
            _ => (MOST_SIDE, 1),
        };
        let most = [side >> level, side >> level, depth];
        let fits = (0..3).all(|at| size[at] >= 0 && size[at] as u32 <= most[at]);
        let is_even = |side: i32| (side as u32).is_power_of_two() || side == 0;
        let why = if !fits {
            "texture: width, height or depth out of range"
        } else if target == TEXTURE_CUBE_MAP && size[0] != size[1] {
            "texture: the sides of cube maps have to be squares"
        } else if !self.is_modern && level > 0 && !(is_even(size[0]) && is_even(size[1])) {
            "texture: levels above 0 have to have sides that are powers of 2"
        } else {
            return true;
        };
        self.fail(INVALID_VALUE, why);
        false
    }

    /// Checks the layout and type texels are given in, by their names alone.
    fn is_layout(&mut self, base: u32, kind: u32) -> bool {
        let is_modern = self.is_modern;
        let has_srgb = self.has(Extension::Srgb);
        let has_depth = self.has(Extension::DepthTexture);
        let is_base = match base {
            ALPHA | RGB | RGBA | LUMINANCE | LUMINANCE_ALPHA => true,
            DEPTH_COMPONENT | DEPTH_STENCIL => is_modern || has_depth,
            SRGB_EXT | SRGB_ALPHA_EXT => has_srgb,
            RED | RG | RED_INTEGER | RG_INTEGER | RGB_INTEGER | RGBA_INTEGER => is_modern,
            _ => false,
        };
        if !is_base {
            self.fail(INVALID_ENUM, "texture: invalid format");
            return false;
        }
        let is_kind = match kind {
            UNSIGNED_BYTE
            | UNSIGNED_SHORT_4_4_4_4
            | UNSIGNED_SHORT_5_5_5_1
            | UNSIGNED_SHORT_5_6_5 => true,
            FLOAT => is_modern || self.has(Extension::TextureFloat),
            HALF_FLOAT_OES => !is_modern && self.has(Extension::TextureHalfFloat),
            UNSIGNED_SHORT | UNSIGNED_INT | UNSIGNED_INT_24_8 => is_modern || has_depth,
            BYTE
            | SHORT
            | INT
            | HALF_FLOAT
            | UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
            | UNSIGNED_INT_5_9_9_9_REV
            | FLOAT_32_UNSIGNED_INT_24_8_REV => is_modern,
            _ => false,
        };
        if !is_kind {
            self.fail(INVALID_ENUM, "texture: invalid type");
        }
        is_kind
    }

    /// Finds the format of a new image.
    fn pick(&mut self, internal: u32, base: u32, kind: u32) -> Option<&'static Format> {
        if !self.is_layout(base, kind) {
            return None;
        }
        let is_plain = matches!(internal, ALPHA | RGB | RGBA | LUMINANCE | LUMINANCE_ALPHA);
        let is_known = is_plain
            || if self.is_modern {
                format::find(internal)
                    .is_some_and(|format| format.packing.is_none() && !format.is_gray())
                    && internal != STENCIL_INDEX8
            } else {
                matches!(internal, SRGB_EXT | SRGB_ALPHA_EXT) && self.has(Extension::Srgb)
                    || matches!(internal, DEPTH_COMPONENT | DEPTH_STENCIL)
                        && self.has(Extension::DepthTexture)
            };
        if !is_known {
            let is_packed = format::find(internal)
                .is_some_and(|format| format.packing.is_some() && self.has_packing(format));
            let error = if self.is_modern || is_packed {
                INVALID_VALUE
            } else {
                INVALID_ENUM
            };
            self.fail(error, "texImage: invalid internalformat");
            return None;
        }
        let found = if is_plain || !self.is_modern {
            let found = format::sized(base, kind).filter(|_| internal == base);
            let is_wide = matches!(kind, FLOAT | HALF_FLOAT);
            found.filter(|found| !self.is_modern || found.name != RGB10_A2 && !is_wide)
        } else {
            format::find(internal)
                .filter(|format| format.base == base && format.types.contains(&kind))
        };
        if found.is_none() {
            let why = "texImage: invalid combination of internalformat, format and type";
            self.fail(INVALID_OPERATION, why);
        }
        found
    }

    /// Makes an image if there is memory for it.
    fn new_image(&mut self, format: &'static Format, size: [i32; 3]) -> Option<Image> {
        let size = size.map(|side| side as u32);
        let count: u64 = size.iter().map(|side| u64::from(*side)).product();
        let bytes = match format.class() {
            crate::format::Class::Words => 16,
            _ => 4,
        };
        if count.saturating_mul(bytes) > MOST_BYTES {
            self.fail(OUT_OF_MEMORY, "texture: the image is too large");
            return None;
        }
        Some(Image::new(format, size, 1))
    }

    /// Puts an image into a texture.
    fn set_image(&mut self, goal: &Goal, level: i32, image: Image) {
        self.settle(&goal.texture);
        let mut contents = goal.texture.contents.borrow_mut();
        let level = level as usize;
        if contents.levels.len() <= level {
            contents.levels.resize_with(level + 1, Default::default);
        }
        contents.levels[level][goal.side] = Some(Arc::new(image));
    }

    /// Draws what waits if it changes a texture.
    pub(crate) fn settle(&mut self, texture: &Rc<Texture>) {
        if self.pass.uses(texture) {
            self.pass.finish();
        }
    }

    /// Checks where texels come from and works out where they lie. `None` in
    /// the result stands for zeros.
    #[expect(clippy::option_option, reason = "no source is not an error")]
    fn extent(
        &mut self,
        source: &Source,
        layout: Layout,
        size: [i32; 3],
        is_solid: bool,
    ) -> Option<Option<Extent>> {
        let size = size.map(|side| side as u32);
        let has_buffer = self.buffers.contains_key(&PIXEL_UNPACK_BUFFER);
        match source {
            Source::Buffer(_) if !has_buffer => {
                self.fail(
                    INVALID_OPERATION,
                    "texture: no PIXEL_UNPACK_BUFFER is bound",
                );
                return None;
            }
            Source::Buffer(_) => {
                if self.unpacking.is_flipped || self.unpacking.multiplies {
                    let why = "texture: a buffer can be neither flipped nor multiplied by alpha";
                    self.fail(INVALID_OPERATION, why);
                    return None;
                }
                if self.is_fed(&self.buffers[&PIXEL_UNPACK_BUFFER]) {
                    let why = "texture: the PIXEL_UNPACK_BUFFER is bound for transform feedback";
                    self.fail(INVALID_OPERATION, why);
                    return None;
                }
            }
            _ if has_buffer => {
                self.fail(INVALID_OPERATION, "texture: a PIXEL_UNPACK_BUFFER is bound");
                return None;
            }
            Source::None => return Some(None),
            Source::Picture(_)
                if (layout.base, layout.kind) == (RGBA_INTEGER, UNSIGNED_INT_2_10_10_10_REV) =>
            {
                let why = "texture: the format cannot be used with pixels of the page";
                self.fail(INVALID_VALUE, why);
                return None;
            }
            Source::Picture(_) if layout.kind == UNSIGNED_INT_5_9_9_9_REV => {
                let why = "texture: the type cannot be used with pixels of the page";
                self.fail(INVALID_ENUM, why);
                return None;
            }
            Source::Picture(picture) => {
                let [left, top] = if picture.has_part {
                    [self.unpack.skips[0], self.unpack.skips[1]]
                } else {
                    [0; 2]
                };
                let down = match self.unpack.image_height {
                    rows if is_solid && picture.has_part && rows > 0 => rows,
                    _ => size[1],
                };
                if down < size[1] {
                    self.fail(INVALID_OPERATION, "texture: invalid unpack parameters");
                    return None;
                }
                let before = u64::from(down) * u64::from(size[2]).saturating_sub(1);
                let rows = before + u64::from(size[1]);
                let fits = u64::from(left) + u64::from(size[0]) <= u64::from(picture.width)
                    && u64::from(top) + rows <= u64::from(picture.height);
                if !fits {
                    self.fail(INVALID_OPERATION, "texture: the source is too small");
                    return None;
                }
                return Some(Some(Extent {
                    row: picture.width as usize * 4,
                    plane: picture.width as usize * down as usize * 4,
                    start: (top as usize * picture.width as usize + left as usize) * 4,
                    end: 0,
                }));
            }
            Source::Bytes(_, element) => {
                if *element != array_type(layout.kind) {
                    let why = "texture: the type does not fit the ArrayBufferView";
                    self.fail(INVALID_OPERATION, why);
                    return None;
                }
            }
        }
        if is_solid && (self.unpacking.is_flipped || self.unpacking.multiplies) {
            let why = "texture: planes can be neither flipped nor multiplied by alpha";
            self.fail(INVALID_OPERATION, why);
            return None;
        }
        let Some(extent) = self.unpack.extent(layout, size, is_solid) else {
            self.fail(INVALID_OPERATION, "texture: invalid unpack parameters");
            return None;
        };
        let fits = match source {
            Source::Bytes(bytes, _) => extent.end <= bytes.len(),
            Source::Buffer(offset) => {
                if *offset < 0 {
                    self.fail(INVALID_VALUE, "texture: negative offset");
                    return None;
                }
                let length = self.buffers[&PIXEL_UNPACK_BUFFER].size();
                let is_even = offset % layout.unit() as i64 == 0;
                let end = extent.end.saturating_add(*offset as usize);
                is_even && (extent.end == 0 || end <= length)
            }
            _ => true,
        };
        if !fits {
            self.fail(INVALID_OPERATION, "texture: the source is too small");
            return None;
        }
        Some(Some(extent))
    }

    /// Writes texels into an image.
    fn write(
        &self,
        image: &mut Image,
        part: Part,
        source: &Source,
        layout: Layout,
        extent: Extent,
    ) {
        if part.is_empty() {
            return;
        }
        let mut rows = Rows {
            bytes: &[],
            layout,
            row: extent.row,
            plane: extent.plane,
            is_flipped: self.unpacking.is_flipped,
            multiplies: self.unpacking.multiplies,
        };
        match source {
            Source::None => {}
            Source::Bytes(bytes, _) => {
                rows.bytes = &bytes[extent.start.min(bytes.len())..];
                image.write(part, &rows);
            }
            Source::Buffer(offset) => {
                let buffer = self.buffers[&PIXEL_UNPACK_BUFFER].clone();
                let bytes = buffer.bytes.borrow();
                let start = (*offset as usize).saturating_add(extent.start);
                rows.bytes = &bytes[start.min(bytes.len())..];
                image.write(part, &rows);
            }
            Source::Picture(picture) => {
                self.write_picture(image, part, picture, layout, extent);
            }
        }
    }

    /// Writes pixels of the page into an image.
    fn write_picture(
        &self,
        image: &mut Image,
        part: Part,
        picture: &Picture,
        layout: Layout,
        extent: Extent,
    ) {
        let start = extent.start / 4;
        let pixels = match picture.colors {
            Colors::Bytes(pixels) => chosen(pixels, picture, start),
            Colors::Numbers(pixels) => {
                let pixels = chosen(pixels, picture, start);
                write_numbers(image, part, &pixels, picture, layout, extent);
                return;
            }
        };
        let is_whole = image.format.is_whole();
        let mut rows = Rows {
            bytes: &[],
            layout: Layout {
                base: if is_whole { RGBA_INTEGER } else { RGBA },
                kind: UNSIGNED_BYTE,
            },
            row: extent.row,
            plane: extent.plane,
            is_flipped: picture.is_flipped && !picture.has_part,
            multiplies: picture.multiplies && !picture.is_multiplied,
        };
        let small = format::sized(layout.base, layout.kind).filter(|format| {
            !format.is_even() && format.kind == Kind::Unorm && *format != image.format
        });
        let is_ten = layout.kind == UNSIGNED_INT_2_10_10_10_REV;
        let is_ready = small.is_none() && !is_ten && !(is_whole && rows.multiplies);
        if (picture.multiplies || !picture.is_multiplied) && is_ready {
            rows.bytes = pixels.as_flattened();
            image.write(part, &rows);
            return;
        }
        let mut own = pixels.into_owned();
        for pixel in &mut own {
            let alpha = u32::from(pixel[3]);
            for color in &mut pixel[..3] {
                let value = u32::from(*color);
                if picture.is_multiplied && !picture.multiplies && alpha != 0 {
                    *color = ((value * 255 + alpha / 2) / alpha).min(255) as u8;
                } else if rows.multiplies && !is_ten {
                    *color = ((value * alpha + 127) / 255) as u8;
                }
            }
            if let Some(small) = small.filter(|_| !is_ten) {
                let texel = pixel.map(|part| (f32::from(part) / 255.0).to_bits());
                let texel = small.round(texel).map(f32::from_bits);
                *pixel = texel.map(|part| (part * 255.0).round() as u8);
            }
        }
        if is_ten {
            let numbers = own
                .iter()
                .map(|pixel| pixel.map(|part| f32::from(part) / 255.0));
            let numbers: Vec<[f32; 4]> = numbers.collect();
            write_numbers(image, part, &numbers, picture, layout, extent);
            return;
        }
        rows.multiplies = false;
        rows.bytes = own.as_flattened();
        image.write(part, &rows);
    }

    /// Does what Chrome does for a picture of the page without a size: it fails
    /// and leaves the image a function names without texels.
    pub fn tex_nothing(&mut self, target: u32, level: i32, layout: Layout) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        if self.goal(target, is_solid).is_none() {
            return;
        }
        self.fail(INVALID_VALUE, "texture: the picture has no size");
        if self.is_for(target, false) && (self.is_modern || level == 0) {
            let size = [0, 0, 1];
            self.tex_image(target, level, layout.base, size, 0, layout, Source::None);
        }
    }

    /// `texImage2D` and `texImage3D`
    #[expect(clippy::too_many_arguments, reason = "WebGL has as many")]
    pub fn tex_image(
        &mut self,
        target: u32,
        level: i32,
        internal: u32,
        size: [i32; 3],
        border: i32,
        layout: Layout,
        source: Source,
    ) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        let Some(goal) = self.goal(target, is_solid) else {
            return;
        };
        if !self.is_level(level, goal.target) {
            return;
        }
        let Some(format) = self.pick(internal, layout.base, layout.kind) else {
            return;
        };
        if !self.is_size(goal.target, level, size) {
            return;
        }
        if border != 0 {
            self.fail(INVALID_VALUE, "texImage: the border has to be 0");
            return;
        }
        if format.kind == Kind::Depth {
            let is_wrong = if self.is_modern {
                goal.target == TEXTURE_3D
            } else {
                goal.target != TEXTURE_2D || level != 0 || !matches!(source, Source::None)
            };
            if is_wrong {
                let why = "texImage: depths cannot be given for this target, level or source";
                self.fail(INVALID_OPERATION, why);
                return;
            }
        }
        if goal.texture.contents.borrow().fixed.is_some() {
            self.fail(INVALID_OPERATION, "texImage: the texture is immutable");
            return;
        }
        let Some(extent) = self.extent(&source, layout, size, is_solid) else {
            return;
        };
        let Some(mut image) = self.new_image(format, size) else {
            return;
        };
        if let Some(extent) = extent {
            let part = Part {
                at: [0; 3],
                size: image.size(),
            };
            self.write(&mut image, part, &source, layout, extent);
        }
        self.set_image(&goal, level, image);
    }

    /// Finds the image a part of which is changed and checks the part.
    fn part(
        &mut self,
        target: u32,
        level: i32,
        at: [i32; 3],
        size: [i32; 3],
        is_solid: bool,
    ) -> Option<(Goal, Part, &'static Format)> {
        let goal = self.goal(target, is_solid)?;
        if !self.is_level(level, goal.target) {
            return None;
        }
        if size.iter().chain(&at).any(|value| *value < 0) {
            self.fail(INVALID_VALUE, "texSubImage: negative offset or size");
            return None;
        }
        let Some(image) = goal.texture.image(level as u32, goal.side) else {
            self.fail(INVALID_OPERATION, "texSubImage: there is no image yet");
            return None;
        };
        let whole = image.size();
        let fits = (0..3)
            .all(|axis| i64::from(at[axis]) + i64::from(size[axis]) <= i64::from(whole[axis]));
        if !fits {
            self.fail(INVALID_VALUE, "texSubImage: the part exceeds the image");
            return None;
        }
        let part = Part {
            at: at.map(|value| value as u32),
            size: size.map(|value| value as u32),
        };
        Some((goal, part, image.format))
    }

    /// Changes an image of a texture.
    fn change(&mut self, goal: &Goal, level: i32, change: impl FnOnce(&Context, &mut Image)) {
        self.settle(&goal.texture);
        let mut contents = goal.texture.contents.borrow_mut();
        let sides = contents.levels.get_mut(level as usize);
        if let Some(Some(image)) = sides.map(|sides| &mut sides[goal.side]) {
            change(self, Arc::make_mut(image));
        }
    }

    /// `texSubImage2D` and `texSubImage3D`
    pub fn tex_sub_image(
        &mut self,
        target: u32,
        level: i32,
        at: [i32; 3],
        size: [i32; 3],
        layout: Layout,
        source: Source,
    ) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        let Some(goal) = self.goal(target, is_solid) else {
            return;
        };
        if !self.is_level(level, goal.target) || !self.is_layout(layout.base, layout.kind) {
            return;
        }
        let Some((goal, part, format)) = self.part(target, level, at, size, is_solid) else {
            return;
        };
        let kind = layout.kind;
        let is_same = if self.is_modern {
            format.base == layout.base
                && (format.types.contains(&kind) || kind == HALF_FLOAT && format.is_full_float())
                && !(format.is_full_float() && kind == HALF_FLOAT)
        } else {
            format::sized(layout.base, kind) == Some(format)
        };
        if !is_same || format.kind == Kind::Depth && !self.is_modern {
            let why = "texSubImage: format and type do not fit the image";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if matches!(source, Source::None) {
            self.fail(INVALID_VALUE, "texSubImage: there are no pixels");
            return;
        }
        let Some(Some(extent)) = self.extent(&source, layout, size, is_solid) else {
            return;
        };
        self.change(&goal, level, |own, image| {
            own.write(image, part, &source, layout, extent);
        });
    }

    /// `texStorage2D` and `texStorage3D`
    pub fn tex_storage(&mut self, target: u32, levels: i32, internal: u32, size: [i32; 3]) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        let is_target = is_solid || matches!(target, TEXTURE_2D | TEXTURE_CUBE_MAP);
        if !is_target {
            self.fail(INVALID_ENUM, "texStorage: invalid target");
            return;
        }
        let Some(texture) = self.bound_texture(target) else {
            return;
        };
        let known = format::find(internal);
        let Some(format) = known.filter(|format| {
            !format.is_gray() && format.name != STENCIL_INDEX8 && self.has_packing(format)
        }) else {
            self.fail(INVALID_ENUM, "texStorage: invalid internalformat");
            return;
        };
        if levels < 1 || size.iter().any(|side| *side < 1) {
            self.fail(
                INVALID_VALUE,
                "texStorage: levels and sizes have to be positive",
            );
            return;
        }
        if !self.is_size(target, 0, size) {
            return;
        }
        let longest = match target {
            TEXTURE_3D => size[0].max(size[1]).max(size[2]),
            _ => size[0].max(size[1]),
        };
        if levels as u32 > longest.ilog2() + 1 {
            self.fail(INVALID_OPERATION, "texStorage: too many levels");
            return;
        }
        if target == TEXTURE_3D && (format.kind == Kind::Depth || self.is_flat(format)) {
            let why = "texStorage3D: the format cannot be used for blocks";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if !self.fits_blocks(format, size, 0) {
            return;
        }
        if texture.contents.borrow().fixed.is_some() {
            self.fail(INVALID_OPERATION, "texStorage: the texture is immutable");
            return;
        }
        self.settle(&texture);
        let mut made = Vec::new();
        for level in 0..levels {
            let depth = if target == TEXTURE_3D {
                (size[2] >> level).max(1)
            } else {
                size[2]
            };
            let size = [(size[0] >> level).max(1), (size[1] >> level).max(1), depth];
            let mut sides: crate::object::Sides = Default::default();
            for side in &mut sides[..texture.sides()] {
                let Some(mut image) = self.new_image(format, size) else {
                    return;
                };
                if let Some(packing) = format.packing {
                    let (across, down) = packing.block();
                    let count = (size[0] as usize).div_ceil(across as usize)
                        * (size[1] as usize).div_ceil(down as usize)
                        * size[2] as usize;
                    let part = Part {
                        at: [0; 3],
                        size: image.size(),
                    };
                    image.write_blocks(part, &vec![0; count * packing.bytes()]);
                }
                *side = Some(Arc::new(image));
            }
            made.push(sides);
        }
        let mut contents = texture.contents.borrow_mut();
        contents.levels = made;
        contents.fixed = Some(levels as u32);
    }

    /// Reports whether packed blocks of a format cannot make up blocks with
    /// planes.
    fn is_flat(&self, format: &Format) -> bool {
        use crate::packed::Packing::*;
        matches!(
            format.packing,
            Some(
                Bc1 { .. }
                    | Bc2
                    | Bc3
                    | Etc1
                    | Etc2
                    | Etc2Punch
                    | Etc2Alpha
                    | Eac { .. }
                    | EacPair { .. }
                    | Astc { .. }
            )
        )
    }

    /// Reports whether a format needs no extension that is not in use.
    fn has_packing(&self, format: &Format) -> bool {
        format.packing.is_none()
            || PACKED
                .iter()
                .any(|(extension, names)| names.contains(&format.name) && self.has(*extension))
    }

    /// Checks that a size fits the blocks of a format.
    fn fits_blocks(&mut self, format: &Format, size: [i32; 3], level: i32) -> bool {
        use crate::packed::Packing::*;
        let is_strict = matches!(
            format.packing,
            Some(Bc1 { .. } | Bc2 | Bc3 | Bc4 { .. } | Bc5 { .. } | Bc6 { .. } | Bc7)
        );
        let fits = |side: i32| (i64::from(side) << level) % 4 == 0;
        if is_strict && !(fits(size[0]) && fits(size[1])) {
            let why = "texture: the size has to be a multiple of that of blocks";
            self.fail(INVALID_OPERATION, why);
            return false;
        }
        true
    }

    /// Finds the format of packed blocks.
    fn packed_format(&mut self, name: u32) -> Option<&'static Format> {
        let found = format::find(name)
            .filter(|format| format.packing.is_some() && self.has_packing(format));
        if found.is_none() {
            self.fail(INVALID_ENUM, "compressedTexImage: invalid format");
        }
        found
    }

    /// Returns the bytes of packed blocks. Checks that there are as many as a
    /// size needs.
    fn blocks(
        &mut self,
        format: &Format,
        size: [i32; 3],
        source: &Source,
        count: i32,
    ) -> Option<Vec<u8>> {
        let packing = format.packing?;
        let (across, down) = packing.block();
        let [width, height, depth] = size.map(|side| side as usize);
        let needed = width.div_ceil(across as usize)
            * height.div_ceil(down as usize)
            * depth
            * packing.bytes();
        let has_buffer = self.buffers.contains_key(&PIXEL_UNPACK_BUFFER);
        let bytes = match source {
            Source::Buffer(offset) => {
                if !has_buffer {
                    let why = "compressedTexImage: no PIXEL_UNPACK_BUFFER is bound";
                    self.fail(INVALID_OPERATION, why);
                    return None;
                }
                if *offset < 0 || count < 0 {
                    self.fail(INVALID_VALUE, "compressedTexImage: negative offset or size");
                    return None;
                }
                let buffer = self.buffers[&PIXEL_UNPACK_BUFFER].clone();
                let bytes = buffer.bytes.borrow();
                let start = *offset as usize;
                match bytes.get(start..start + count as usize) {
                    Some(bytes) => bytes.to_vec(),
                    None => {
                        self.fail(
                            INVALID_OPERATION,
                            "compressedTexImage: the buffer is too small",
                        );
                        return None;
                    }
                }
            }
            _ if has_buffer => {
                let why = "compressedTexImage: a PIXEL_UNPACK_BUFFER is bound";
                self.fail(INVALID_OPERATION, why);
                return None;
            }
            Source::Bytes(bytes, _) => bytes.to_vec(),
            _ => Vec::new(),
        };
        if bytes.len() != needed {
            let why = "compressedTexImage: the number of bytes does not fit the size";
            self.fail(INVALID_VALUE, why);
            return None;
        }
        Some(bytes)
    }

    /// `compressedTexImage2D` and `compressedTexImage3D`. `count` is the number
    /// of bytes taken from a buffer.
    #[expect(clippy::too_many_arguments, reason = "WebGL has as many")]
    pub fn compressed_image(
        &mut self,
        target: u32,
        level: i32,
        internal: u32,
        size: [i32; 3],
        border: i32,
        source: Source,
        count: i32,
    ) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        let Some(goal) = self.goal(target, is_solid) else {
            return;
        };
        let Some(format) = self.packed_format(internal) else {
            return;
        };
        if !self.is_level(level, goal.target) || !self.is_size(goal.target, level, size) {
            return;
        }
        if border != 0 {
            self.fail(INVALID_VALUE, "compressedTexImage: the border has to be 0");
            return;
        }
        if format.name == COMPRESSED_RGB_ETC1_WEBGL && is_solid
            || goal.target == TEXTURE_3D && self.is_flat(format)
        {
            let why = "compressedTexImage: the format cannot be used for the target";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let Some(bytes) = self.blocks(format, size, &source, count) else {
            return;
        };
        if !self.fits_blocks(format, size, level) {
            return;
        }
        if goal.texture.contents.borrow().fixed.is_some() {
            self.fail(
                INVALID_OPERATION,
                "compressedTexImage: the texture is immutable",
            );
            return;
        }
        let Some(mut image) = self.new_image(format, size) else {
            return;
        };
        let part = Part {
            at: [0; 3],
            size: image.size(),
        };
        image.write_blocks(part, &bytes);
        self.set_image(&goal, level, image);
    }

    /// `compressedTexSubImage2D` and `compressedTexSubImage3D`
    #[expect(clippy::too_many_arguments, reason = "WebGL has as many")]
    pub fn compressed_sub_image(
        &mut self,
        target: u32,
        level: i32,
        at: [i32; 3],
        size: [i32; 3],
        internal: u32,
        source: Source,
        count: i32,
    ) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        let Some(format) = self.packed_format(internal) else {
            return;
        };
        let Some((goal, part, own)) = self.part(target, level, at, size, is_solid) else {
            return;
        };
        if own != format {
            self.fail(
                INVALID_OPERATION,
                "compressedTexSubImage: the format does not fit the image",
            );
            return;
        }
        let Some(bytes) = self.blocks(format, size, &source, count) else {
            return;
        };
        let whole = goal.texture.image(level as u32, goal.side);
        let whole = whole.map_or([0; 3], |image| image.size());
        let (across, down) = format.packing.map_or((1, 1), |packing| packing.block());
        let fits = |axis: usize, block: u32| {
            let end = part.at[axis] + part.size[axis];
            part.at[axis] % block == 0 && (part.size[axis] % block == 0 || end == whole[axis])
        };
        if !fits(0, across) || !fits(1, down) || format.name == COMPRESSED_RGB_ETC1_WEBGL {
            let why = "compressedTexSubImage: the part does not fit the blocks";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        self.change(&goal, level, |_, image| image.write_blocks(part, &bytes));
    }

    /// `copyTexImage2D`
    pub fn copy_tex_image(
        &mut self,
        target: u32,
        level: i32,
        internal: u32,
        from: [i32; 2],
        size: [i32; 2],
        border: i32,
    ) {
        let Some(goal) = self.goal(target, false) else {
            return;
        };
        let is_plain = matches!(internal, ALPHA | RGB | RGBA | LUMINANCE | LUMINANCE_ALPHA);
        let sized = format::find(internal).filter(|format| {
            self.is_modern && format.packing.is_none() && !format.is_gray() && format.is_color()
        });
        if !is_plain && sized.is_none() {
            self.fail(INVALID_ENUM, "copyTexImage2D: invalid internalformat");
            return;
        }
        let size = [size[0], size[1], 1];
        if !self.is_level(level, goal.target) || !self.is_size(goal.target, level, size) {
            return;
        }
        if border != 0 {
            self.fail(INVALID_VALUE, "copyTexImage2D: the border has to be 0");
            return;
        }
        if self.reads(&goal.texture, level, goal.side, 0) {
            let why = "copyTexImage2D: the texture is read and written at once";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let Some(image) = self.read_source() else {
            return;
        };
        let own = image.0.format;
        let format = sized.or_else(|| {
            let has = |part: usize| own.has(part);
            let fits = match internal {
                ALPHA => has(3),
                LUMINANCE => has(0),
                LUMINANCE_ALPHA => has(0) && has(3),
                RGB => has(2),
                _ => has(2) && has(3),
            };
            let is_small = matches!(own.name, RGBA4 | RGB5_A1 | RGB565) && internal == own.base;
            let kind = match own.kind {
                Kind::Float if own.is_full_float() => FLOAT,
                Kind::Float if self.is_modern => HALF_FLOAT,
                Kind::Float => HALF_FLOAT_OES,
                _ => UNSIGNED_BYTE,
            };
            let base = if own.kind == Kind::Srgb {
                return None;
            } else {
                internal
            };
            let found = if is_small {
                Some(own)
            } else {
                format::sized(base, kind)
            };
            found.filter(|_| fits)
        });
        let is_exact = sized.is_some() || own.kind != Kind::Float;
        let Some(format) = format.filter(|format| self.can_copy(own, format, is_exact)) else {
            let why = "copyTexImage2D: the framebuffer does not have the format";
            self.fail(INVALID_OPERATION, why);
            return;
        };
        if goal.texture.contents.borrow().fixed.is_some() {
            self.fail(
                INVALID_OPERATION,
                "copyTexImage2D: the texture is immutable",
            );
            return;
        }
        let Some(mut made) = self.new_image(format, size) else {
            return;
        };
        let part = Part {
            at: [0; 3],
            size: made.size(),
        };
        copy_part(&mut made, part, &image.0, from, image.1);
        self.set_image(&goal, level, made);
    }

    /// Reports whether texels of a format can become some of another.
    fn can_copy(&self, from: &Format, to: &Format, is_new: bool) -> bool {
        let is_exact = is_new && self.is_modern;
        let has_same_bits = (0..4).all(|part| {
            !to.has(part) || from.bits[part] == to.bits[part] || !is_exact || to.is_gray()
        });
        let has_parts = (0..4).all(|part| !to.has(part) || from.has(part));
        let is_fixed = |format: &Format| matches!(format.kind, Kind::Unorm | Kind::Srgb);
        has_parts
            && has_same_bits
            && (from.kind == to.kind || !self.is_modern && is_fixed(from) && is_fixed(to))
            && to.name != RGB9_E5
    }

    /// `copyTexSubImage2D` and `copyTexSubImage3D`
    pub fn copy_tex_sub_image(
        &mut self,
        target: u32,
        level: i32,
        at: [i32; 3],
        from: [i32; 2],
        size: [i32; 2],
    ) {
        let is_solid = matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY);
        let size = [size[0], size[1], 1];
        let Some((goal, part, format)) = self.part(target, level, at, size, is_solid) else {
            return;
        };
        let Some((image, layer)) = self.read_source() else {
            return;
        };
        if format.packing.is_some()
            || !format.is_color()
            || !self.can_copy(image.format, format, false)
        {
            let why = "copyTexSubImage: the framebuffer does not have the format";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if self.reads(&goal.texture, level, goal.side, part.at[2]) {
            let why = "copyTexSubImage: the texture is read and written at once";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        self.change(&goal, level, |_, own| {
            copy_part(own, part, &image, from, layer)
        });
    }

    /// `generateMipmap`
    pub fn generate_mipmap(&mut self, target: u32) {
        let Some(texture) = self.bound_texture(target) else {
            return;
        };
        self.settle(&texture);
        let (base, last) = self.range(&texture);
        let sides = texture.sides();
        let images: Vec<_> = (0..sides)
            .map_while(|side| texture.image(base, side))
            .collect();
        let Some(first) = images.first().cloned() else {
            self.fail(
                INVALID_OPERATION,
                "generateMipmap: the base level is missing",
            );
            return;
        };
        let is_even = first.width.is_power_of_two() && first.height.is_power_of_two();
        let is_same = images.len() == sides
            && images
                .iter()
                .all(|image| image.size() == first.size() && image.format == first.format);
        let format = first.format;
        let is_smooth = format.is_smooth && !(format.is_full_float() && !self.is_smooth(format));
        let can_draw = self.is_drawable(format) || format.is_gray() || !self.is_modern;
        let why = if first.width == 0 || first.height == 0 {
            "generateMipmap: the base level is empty"
        } else if !is_same || target == TEXTURE_CUBE_MAP && first.width != first.height {
            "generateMipmap: the cube map is incomplete"
        } else if !self.is_modern && !is_even {
            "generateMipmap: the size of the base level is no power of 2"
        } else if format.packing.is_some()
            || format.kind == Kind::Depth
            || !is_smooth
            || !can_draw
            || !self.is_modern && format.kind == Kind::Srgb
        {
            "generateMipmap: the format cannot be made smaller"
        } else {
            let is_solid = target == TEXTURE_3D;
            for (side, image) in images.into_iter().enumerate() {
                let goal = Goal {
                    texture: texture.clone(),
                    side,
                    target,
                };
                let mut next = image;
                for level in base + 1..=last.max(base) {
                    let size = next.size();
                    if size[0] == 1 && size[1] == 1 && (!is_solid || size[2] == 1) {
                        break;
                    }
                    next = Arc::new(next.half(is_solid));
                    self.set_image(&goal, level as i32, (*next).clone());
                }
            }
            return;
        };
        self.fail(INVALID_OPERATION, why);
    }

    /// Returns the first and last level of a texture that are in use.
    fn range(&self, texture: &Texture) -> (u32, u32) {
        let contents = texture.contents.borrow();
        let (base, last) = (contents.base as u32, contents.last as u32);
        match contents.fixed {
            Some(count) => {
                let base = base.min(count - 1);
                (base, last.clamp(base, count - 1))
            }
            None => (base, last.min(MOST_LEVELS - 1)),
        }
    }

    /// Reports whether texels of a format can be mixed.
    fn is_smooth(&self, format: &Format) -> bool {
        if format.kind != Kind::Float || format.packing.is_some() {
            return format.is_smooth;
        }
        if format.is_full_float() {
            self.has(Extension::TextureFloatLinear)
        } else {
            self.is_modern || self.has(Extension::TextureHalfFloatLinear)
        }
    }

    /// Returns the images shaders see in a texture unit, or nothing if they are
    /// not complete.
    pub(crate) fn unit(&self, unit: usize, place: usize) -> Option<Unit> {
        let bound = self.units.get(unit.min(UNITS - 1))?;
        let texture = bound.textures[place].as_ref()?;
        let contents = texture.contents.borrow();
        let params = match &bound.sampler {
            Some(sampler) => *sampler.params.borrow(),
            None => contents.params,
        };
        let (base, last) = self.range(texture);
        let sides = texture.sides();
        let level = |level: u32| {
            let own = contents.levels.get(level as usize)?;
            own[..sides].iter().cloned().collect::<Option<Vec<_>>>()
        };
        let mut images = level(base)?;
        let first = images[0].clone();
        let format = first.format;
        let [width, height, depth] = first.size();
        let is_same =
            |image: &Arc<Image>, size: [u32; 3]| image.size() == size && image.format == format;
        if width == 0
            || height == 0
            || depth == 0
            || sides == 6 && width != height
            || !images.iter().all(|image| is_same(image, first.size()))
        {
            return None;
        }
        if !self.is_modern && !(width.is_power_of_two() && height.is_power_of_two()) {
            let is_clamped = params.wrap[..2].iter().all(|wrap| *wrap == CLAMP_TO_EDGE);
            if !is_clamped || params.uses_levels() {
                return None;
            }
        }
        let is_compared = params.compare_mode != NONE;
        let can_mix = match format.kind {
            Kind::Depth => is_compared || !self.is_modern,
            _ => self.is_smooth(format),
        };
        if params.is_smooth() && !can_mix {
            return None;
        }
        if params.uses_levels() {
            let is_solid = texture.target.get() == TEXTURE_3D;
            let longest = width.max(height).max(if is_solid { depth } else { 1 });
            let end = (base + longest.ilog2()).min(last);
            for number in base + 1..=end {
                let shift = number - base;
                let depth = if is_solid {
                    (depth >> shift).max(1)
                } else {
                    depth
                };
                let size = [(width >> shift).max(1), (height >> shift).max(1), depth];
                let own = level(number)?;
                if !own.iter().all(|image| is_same(image, size)) {
                    return None;
                }
                images.extend(own);
            }
        }
        Some(Unit {
            images,
            sides,
            params,
            is_gray: !self.is_modern,
            is_solid: texture.target.get() == TEXTURE_3D,
        })
    }

    /// Reports whether a level of a texture can be drawn on: the first level in
    /// use, or another one if all levels fit each other.
    pub(crate) fn is_drawn_level(&self, texture: &Texture, level: u32) -> bool {
        let contents = texture.contents.borrow();
        let (base, last) = self.range(texture);
        if contents.fixed.is_some() || level == base && base <= last {
            return true;
        }
        let sides = texture.sides();
        let first = |level: u32| {
            let own = contents.levels.get(level as usize)?;
            let mut own = own[..sides].iter();
            let first = own.next()?.as_ref()?;
            let fits =
                |other: &Arc<Image>| other.size() == first.size() && other.format == first.format;
            own.all(|other| other.as_ref().is_some_and(fits))
                .then_some(first)
        };
        let Some(start) = first(base) else {
            return false;
        };
        let [width, height, depth] = start.size();
        let is_solid = texture.target.get() == TEXTURE_3D;
        let longest = width.max(height).max(if is_solid { depth } else { 1 });
        let end = base.saturating_add(longest.max(1).ilog2()).min(last);
        let less = |side: u32, shift: u32| (side >> shift).max(1);
        (base..=end).contains(&level)
            && (base + 1..=end).all(|number| {
                let shift = number - base;
                let depth = if is_solid { less(depth, shift) } else { depth };
                let size = [less(width, shift), less(height, shift), depth];
                first(number).is_some_and(|own| own.size() == size && own.format == start.format)
            })
    }

    /// Reports whether the texture in a unit holds numbers a sampler can read.
    /// One without images fits all.
    pub(crate) fn fits_sampler(&self, unit: usize, place: usize, numbers: Numbers) -> bool {
        let bound = &self.units[unit.min(UNITS - 1)];
        let Some(texture) = &bound.textures[place] else {
            return true;
        };
        let (base, _) = self.range(texture);
        let Some(image) = texture.image(base, 0) else {
            return true;
        };
        let mode = match &bound.sampler {
            Some(sampler) => sampler.params.borrow().compare_mode,
            None => texture.contents.borrow().params.compare_mode,
        };
        let own = match image.format.kind {
            Kind::Int => Numbers::Int,
            Kind::Uint => Numbers::Uint,
            Kind::Depth if mode != NONE => Numbers::Shadow,
            _ => Numbers::Float,
        };
        own == numbers
    }

    /// Reports whether shaders see an image of a texture in a unit.
    pub(crate) fn sees(&self, unit: usize, place: usize, attachment: &Attachment) -> bool {
        let bound = &self.units[unit.min(UNITS - 1)];
        let (
            Some(texture),
            Attachment::Texture {
                texture: other,
                level,
                ..
            },
        ) = (&bound.textures[place], attachment)
        else {
            return false;
        };
        if !Rc::ptr_eq(texture, other) {
            return false;
        }
        let (base, last) = self.range(texture);
        let uses_levels = match &bound.sampler {
            Some(sampler) => sampler.params.borrow().uses_levels(),
            None => texture.contents.borrow().params.uses_levels(),
        };
        if uses_levels {
            (base..=last).contains(level)
        } else {
            base == *level
        }
    }

    /// Changes a parameter of a texture or sampler. Numbers are given both
    /// ways. Returns the error if it cannot be.
    fn set_param(&self, params: &mut Params, name: u32, value: f32) -> Result<(), u32> {
        let word = value as u32;
        let is_modern = self.is_modern;
        match name {
            TEXTURE_MIN_FILTER => match word {
                NEAREST | LINEAR | NEAREST_MIPMAP_NEAREST..=LINEAR_MIPMAP_LINEAR => {
                    params.min = word;
                }
                _ => return Err(INVALID_ENUM),
            },
            TEXTURE_MAG_FILTER => match word {
                NEAREST | LINEAR => params.mag = word,
                _ => return Err(INVALID_ENUM),
            },
            TEXTURE_WRAP_S | TEXTURE_WRAP_T | TEXTURE_WRAP_R => {
                let at = match name {
                    TEXTURE_WRAP_S => 0,
                    TEXTURE_WRAP_T => 1,
                    _ if is_modern => 2,
                    _ => return Err(INVALID_ENUM),
                };
                match word {
                    REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT => params.wrap[at] = word,
                    MIRROR_CLAMP_TO_EDGE_EXT if self.has(Extension::MirrorClamp) => {
                        params.wrap[at] = word;
                    }
                    _ => return Err(INVALID_ENUM),
                }
            }
            TEXTURE_MAX_ANISOTROPY_EXT if self.has(Extension::FilterAnisotropic) => {
                if value.is_nan() || value < 1.0 {
                    return Err(INVALID_VALUE);
                }
                params.anisotropy = value.min(16.0);
            }
            TEXTURE_MIN_LOD if is_modern => params.min_lod = value,
            TEXTURE_MAX_LOD if is_modern => params.max_lod = value,
            TEXTURE_COMPARE_MODE if is_modern => match word {
                NONE | COMPARE_REF_TO_TEXTURE => params.compare_mode = word,
                _ => return Err(INVALID_ENUM),
            },
            TEXTURE_COMPARE_FUNC if is_modern => match word {
                NEVER..=ALWAYS => params.compare = word,
                _ => return Err(INVALID_ENUM),
            },
            _ => return Err(INVALID_ENUM),
        }
        Ok(())
    }

    /// Returns a parameter of a texture or sampler.
    fn param(&self, params: &Params, name: u32) -> Option<Answer> {
        let is_modern = self.is_modern;
        Some(match name {
            TEXTURE_MIN_FILTER => params.min.into(),
            TEXTURE_MAG_FILTER => params.mag.into(),
            TEXTURE_WRAP_S => params.wrap[0].into(),
            TEXTURE_WRAP_T => params.wrap[1].into(),
            TEXTURE_WRAP_R if is_modern => params.wrap[2].into(),
            TEXTURE_MIN_LOD if is_modern => params.min_lod.into(),
            TEXTURE_MAX_LOD if is_modern => params.max_lod.into(),
            TEXTURE_COMPARE_MODE if is_modern => params.compare_mode.into(),
            TEXTURE_COMPARE_FUNC if is_modern => params.compare.into(),
            TEXTURE_MAX_ANISOTROPY_EXT if self.has(Extension::FilterAnisotropic) => {
                params.anisotropy.into()
            }
            _ => return None,
        })
    }

    /// `texParameterf` and `texParameteri`
    pub fn set_tex_parameter(&mut self, target: u32, name: u32, value: f32) {
        let Some(texture) = self.bound_texture(target) else {
            return;
        };
        let mut contents = texture.contents.borrow_mut();
        let result = match name {
            TEXTURE_BASE_LEVEL | TEXTURE_MAX_LEVEL if self.is_modern => {
                let value = value.round();
                if value < 0.0 {
                    Err(INVALID_VALUE)
                } else {
                    let place = if name == TEXTURE_BASE_LEVEL {
                        &mut contents.base
                    } else {
                        &mut contents.last
                    };
                    *place = value as i32;
                    Ok(())
                }
            }
            _ => self.set_param(&mut contents.params, name, value),
        };
        if let Err(error) = result {
            self.fail(error, "texParameter: invalid parameter");
        }
    }

    /// `getTexParameter`
    pub fn tex_parameter(&mut self, target: u32, name: u32) -> Answer {
        let Some(texture) = self.bound_texture(target) else {
            return Answer::Null;
        };
        let contents = texture.contents.borrow();
        if self.is_modern {
            match name {
                TEXTURE_BASE_LEVEL => return contents.base.into(),
                TEXTURE_MAX_LEVEL => return contents.last.into(),
                TEXTURE_IMMUTABLE_FORMAT => return contents.fixed.is_some().into(),
                TEXTURE_IMMUTABLE_LEVELS => return contents.fixed.unwrap_or(0).into(),
                _ => {}
            }
        }
        self.param(&contents.params, name).unwrap_or_else(|| {
            self.fail(INVALID_ENUM, "getTexParameter: invalid parameter name");
            Answer::Null
        })
    }

    /// `samplerParameterf` and `samplerParameteri`
    pub fn set_sampler_parameter(&mut self, sampler: &Rc<Sampler>, name: u32, value: f32) {
        if !self.owns(sampler) {
            return;
        }
        let result = self.set_param(&mut sampler.params.borrow_mut(), name, value);
        if let Err(error) = result {
            self.fail(error, "samplerParameter: invalid parameter");
        }
    }

    /// `getSamplerParameter`
    pub fn sampler_parameter(&mut self, sampler: &Rc<Sampler>, name: u32) -> Answer {
        if !self.owns(sampler) {
            return Answer::Null;
        }
        let params = *sampler.params.borrow();
        self.param(&params, name).unwrap_or_else(|| {
            self.fail(INVALID_ENUM, "getSamplerParameter: invalid parameter name");
            Answer::Null
        })
    }

    /// `bindSampler`
    pub fn bind_sampler(&mut self, unit: u32, sampler: Option<&Rc<Sampler>>) {
        if !self.owns_any(sampler) {
            return;
        }
        let Some(bound) = self.units.get_mut(unit as usize) else {
            self.fail(INVALID_VALUE, "bindSampler: texture unit out of range");
            return;
        };
        if let Some(sampler) = sampler {
            sampler.tag().is_known.set(true);
        }
        bound.sampler = sampler.cloned();
    }

    /// `deleteSampler`
    pub fn delete_sampler(&mut self, sampler: &Rc<Sampler>) {
        if self.deletes(sampler) {
            for unit in &mut self.units {
                unit.sampler.take_if(|own| Rc::ptr_eq(own, sampler));
            }
        }
    }
}

/// Copies a part of a picture that may lie outside of it in part, which leaves
/// the texels there as they are.
fn copy_part(image: &mut Image, part: Part, from: &Image, start: [i32; 2], layer: u32) {
    let mut own = part;
    let mut place = [0u32; 3];
    place[2] = layer;
    for axis in 0..2 {
        let whole = i64::from([from.width, from.height][axis]);
        let first = i64::from(start[axis]);
        let low = first.clamp(0, whole);
        let high = (first + i64::from(part.size[axis])).clamp(0, whole);
        own.at[axis] = part.at[axis] + (low - first).min(i64::from(part.size[axis])) as u32;
        own.size[axis] = (high - low).max(0) as u32;
        place[axis] = low as u32;
    }
    if !own.is_empty() {
        image.copy(own, from, place);
    }
}
