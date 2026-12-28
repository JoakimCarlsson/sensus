//! Framebuffers and renderbuffers: what is drawn on, how it is cleared, read
//! and copied.

use crate::context::{Answer, Context, Handle, MOST_SIDE};
use crate::extension::Extension;
use crate::format::{self, Drawn, Format, Kind, Layout, from_srgb, to_srgb};
use crate::image::{Image, MOST_SAMPLES, Texels};
use crate::limit;
use crate::names::*;
use crate::object::{Attachment, Attachments, COLORS, Framebuffer, Renderbuffer, Texture};
use crate::pass::Target;
use crate::raster::{Clear, Job};
use crate::texture::array_type;
use std::rc::Rc;
use std::sync::Arc;

/// Where pixels that are read go.
pub enum Sink<'a> {
    /// Into an array of a program with the type of its numbers.
    Bytes(&'a mut [u8], u32),
    /// Into the buffer for pixels, from a byte on.
    Buffer(i64),
}

/// The values `clearBuffer` fills a picture with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Values {
    /// Fractions.
    Floats([f32; 4]),
    /// Whole numbers with a sign.
    Ints([i32; 4]),
    /// Whole numbers without a sign.
    Uints([u32; 4]),
}

impl Context {
    /// Reports whether images of a format can be drawn on.
    pub(crate) fn is_drawable(&self, format: &Format) -> bool {
        let has_float =
            self.has(Extension::ColorBufferFloat) || self.has(Extension::ColorBufferFloatOld);
        let has_half =
            self.has(Extension::ColorBufferFloat) || self.has(Extension::ColorBufferHalfFloat);
        match format.drawn {
            Drawn::Yes => true,
            Drawn::Float => has_float,
            Drawn::Half => has_half,
            Drawn::OnlyHalf => !self.is_modern && self.has(Extension::ColorBufferHalfFloat),
            Drawn::No => false,
        }
    }

    /// Reports why a framebuffer cannot be drawn on, or
    /// `FRAMEBUFFER_COMPLETE`.
    pub(crate) fn status(&self, frame: &Rc<Framebuffer>) -> u32 {
        if Rc::ptr_eq(frame, &self.own) {
            return FRAMEBUFFER_COMPLETE;
        }
        let images = frame.images.borrow();
        let deep = [&images.depth, &images.stencil, &images.both];
        let mut size = None;
        let mut samples = None;
        let mut is_mixed = false;
        let mut has_sizes = false;
        for (number, own) in images.colors.iter().chain(deep).enumerate() {
            let Some(own) = own else { continue };
            let Some(image) = own.image() else {
                return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            };
            let format = image.format;
            let fits = match number.checked_sub(COLORS) {
                None => format.is_color() && self.is_drawable(format),
                Some(0) if self.is_modern => format.depth > 0,
                Some(0) => format.depth > 0 && format.stencil == 0,
                Some(1) if self.is_modern => format.stencil > 0,
                Some(1) => format.stencil > 0 && format.depth == 0,
                Some(_) => format.depth > 0 && format.stencil > 0,
            };
            let is_usable = match own {
                Attachment::Texture { texture, level, .. } => self.is_drawn_level(texture, *level),
                Attachment::Renderbuffer(_) => true,
            };
            if !fits
                || !is_usable
                || !own.has_sides()
                || image.width == 0
                || image.height == 0
                || own.layer() >= image.depth
            {
                return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
            let own_size = [image.width, image.height];
            has_sizes |= *size.get_or_insert(own_size) != own_size;
            is_mixed |= *samples.get_or_insert(image.samples) != image.samples;
        }
        if size.is_none() {
            return FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
        }
        if has_sizes {
            return FRAMEBUFFER_INCOMPLETE_DIMENSIONS;
        }
        if is_mixed {
            return FRAMEBUFFER_INCOMPLETE_MULTISAMPLE;
        }
        let count = deep.iter().filter(|own| own.is_some()).count();
        let is_same = match (deep[0], deep[1]) {
            (Some(depth), Some(stencil)) => {
                self.is_modern && depth.is_same(stencil) && depth.layer() == stencil.layer()
            }
            _ => count < 2,
        };
        let mut colors = images.colors.iter().flatten();
        let is_twice = std::iter::from_fn(|| colors.next())
            .enumerate()
            .any(|(at, own)| {
                let others = images.colors.iter().flatten().skip(at + 1);
                let mut same =
                    others.filter(|other| other.is_same(own) && other.layer() == own.layer());
                same.next().is_some()
            });
        if !is_same || is_twice {
            return FRAMEBUFFER_UNSUPPORTED;
        }
        FRAMEBUFFER_COMPLETE
    }

    /// Returns the pictures of a framebuffer.
    pub(crate) fn target_of(&self, frame: &Rc<Framebuffer>) -> Target {
        let images = frame.images.borrow();
        let colors: Vec<Option<Attachment>> = images
            .outputs
            .iter()
            .enumerate()
            .map(|(number, output)| match *output {
                NONE => None,
                _ => images.colors[number].clone(),
            })
            .collect();
        let deep = images.both.as_ref();
        let depth = deep.or(images.depth.as_ref());
        let stencil = deep.or(images.stencil.as_ref());
        let mut size = [u32::MAX; 2];
        let mut samples = 1;
        let all = images.colors.iter().flatten().chain(depth).chain(stencil);
        for image in all.filter_map(Attachment::image) {
            size = [size[0].min(image.width), size[1].min(image.height)];
            samples = image.samples;
        }
        if size[0] == u32::MAX {
            size = [0; 2];
        }
        Target {
            colors,
            deep: depth.or(stencil).cloned(),
            has_depth: depth.is_some(),
            has_stencil: stencil.is_some(),
            size,
            samples,
        }
    }

    /// Returns the pictures that are drawn on. Fails if they are not complete.
    pub(crate) fn target(&mut self) -> Option<Target> {
        let frame = self.frame(false);
        if self.draws_on.is_none() {
            self.wake(true);
        } else if self.status(&frame) != FRAMEBUFFER_COMPLETE {
            self.fail(
                INVALID_FRAMEBUFFER_OPERATION,
                "the framebuffer is not complete",
            );
            return None;
        }
        Some(self.target_of(&frame))
    }

    /// Returns the picture that is read with its layer. Fails if there is none
    /// that can be copied.
    pub(crate) fn read_source(&mut self) -> Option<(Arc<Image>, u32)> {
        let own = self.read_attachment()?;
        if self.pass.touches(&own) {
            self.pass.finish();
        }
        let image = own.image()?;
        if image.samples > 1 && self.reads_from.is_some() {
            self.fail(INVALID_OPERATION, "a picture with samples cannot be read");
            return None;
        }
        Some((image, own.layer()))
    }

    /// Returns the picture that is read.
    fn read_attachment(&mut self) -> Option<Attachment> {
        let frame = self.frame(true);
        if self.reads_from.is_none() {
            self.wake(false);
        } else if self.status(&frame) != FRAMEBUFFER_COMPLETE {
            self.fail(
                INVALID_FRAMEBUFFER_OPERATION,
                "the framebuffer is not complete",
            );
            return None;
        }
        let images = frame.images.borrow();
        let own = match images.reads {
            NONE => None,
            BACK => images.colors[0].clone(),
            number => images.colors[(number - COLOR_ATTACHMENT0) as usize].clone(),
        };
        if own.is_none() {
            self.fail(INVALID_OPERATION, "there is no picture to read");
        }
        own
    }

    /// Reports whether an image of a texture is the one that is read.
    pub(crate) fn reads(&self, texture: &Rc<Texture>, level: i32, side: usize, layer: u32) -> bool {
        let Some(frame) = &self.reads_from else {
            return false;
        };
        let images = frame.images.borrow();
        let own = images.reads.checked_sub(COLOR_ATTACHMENT0);
        let own = own.and_then(|at| images.colors.get(at as usize)?.as_ref());
        let other = Attachment::Texture {
            texture: texture.clone(),
            level: level as u32,
            side,
            layer,
        };
        own.is_some_and(|own| own.is_same(&other) && own.layer() == layer)
    }

    /// Takes images that were deleted from the framebuffers in use.
    pub(crate) fn detach(&mut self, is_gone: &dyn Fn(&Attachment) -> bool) {
        for frame in self.draws_on.iter().chain(&self.reads_from) {
            let mut images = frame.images.borrow_mut();
            let Attachments {
                colors,
                depth,
                stencil,
                both,
                ..
            } = &mut *images;
            for own in colors.iter_mut().chain([depth, stencil, both]) {
                own.take_if(|own| is_gone(own));
            }
        }
    }

    /// `bindFramebuffer`
    pub fn bind_framebuffer(&mut self, target: u32, frame: Option<&Rc<Framebuffer>>) {
        if !self.owns_any(frame) {
            return;
        }
        let (draws, reads) = match target {
            FRAMEBUFFER => (true, true),
            DRAW_FRAMEBUFFER if self.is_modern => (true, false),
            READ_FRAMEBUFFER if self.is_modern => (false, true),
            _ => return self.fail(INVALID_ENUM, "bindFramebuffer: invalid target"),
        };
        if let Some(frame) = frame {
            frame.tag.is_known.set(true);
        }
        if draws {
            self.draws_on = frame.cloned();
        }
        if reads {
            self.reads_from = frame.cloned();
        }
    }

    /// `deleteFramebuffer`
    pub fn delete_framebuffer(&mut self, frame: &Rc<Framebuffer>) {
        if self.deletes(frame) {
            self.draws_on.take_if(|own| Rc::ptr_eq(own, frame));
            self.reads_from.take_if(|own| Rc::ptr_eq(own, frame));
        }
    }

    /// Finds the framebuffer a target names. Nothing stands for the drawing
    /// buffer.
    fn frame_at(&mut self, target: u32) -> Option<Option<Rc<Framebuffer>>> {
        match target {
            FRAMEBUFFER => Some(self.draws_on.clone()),
            DRAW_FRAMEBUFFER if self.is_modern => Some(self.draws_on.clone()),
            READ_FRAMEBUFFER if self.is_modern => Some(self.reads_from.clone()),
            _ => {
                self.fail(INVALID_ENUM, "framebuffer: invalid target");
                None
            }
        }
    }

    /// `checkFramebufferStatus`
    pub fn framebuffer_status(&mut self, target: u32) -> u32 {
        match self.frame_at(target) {
            Some(Some(frame)) => self.status(&frame),
            Some(None) => FRAMEBUFFER_COMPLETE,
            None => 0,
        }
    }

    /// Reports how many color attachments programs may name.
    fn colors(&self) -> u32 {
        if self.is_modern || self.has(Extension::DrawBuffers) {
            COLORS as u32
        } else {
            1
        }
    }

    /// Attaches something to a framebuffer, or takes it away.
    fn attach(&mut self, target: u32, place: u32, own: Option<Attachment>) {
        let Some(frame) = self.frame_at(target) else {
            return;
        };
        let Some(frame) = frame else {
            self.fail(INVALID_OPERATION, "no framebuffer is bound");
            return;
        };
        let mut images = frame.images.borrow_mut();
        match place {
            DEPTH_ATTACHMENT => images.depth = own,
            STENCIL_ATTACHMENT => images.stencil = own,
            DEPTH_STENCIL_ATTACHMENT if self.is_modern => {
                images.depth = own.clone();
                images.stencil = own;
            }
            DEPTH_STENCIL_ATTACHMENT => images.both = own,
            _ => {
                let number = place.checked_sub(COLOR_ATTACHMENT0);
                match number {
                    Some(number) if number < self.colors() => {
                        images.colors[number as usize] = own;
                    }

                    _ => self.fail(INVALID_ENUM, "framebuffer: invalid attachment"),
                }
            }
        }
    }

    /// `framebufferRenderbuffer`
    pub fn framebuffer_renderbuffer(
        &mut self,
        target: u32,
        place: u32,
        kind: u32,
        buffer: Option<&Rc<Renderbuffer>>,
    ) {
        if !self.owns_any(buffer) {
            return;
        }
        if kind != RENDERBUFFER {
            self.fail(INVALID_ENUM, "framebufferRenderbuffer: invalid target");
            return;
        }
        if let Some(buffer) = buffer
            && !buffer.tag.is_known.get()
        {
            let why = "framebufferRenderbuffer: the renderbuffer was never bound";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        self.attach(target, place, buffer.cloned().map(Attachment::Renderbuffer));
    }

    /// `framebufferTexture2D`
    pub fn framebuffer_texture(
        &mut self,
        target: u32,
        place: u32,
        kind: u32,
        texture: Option<&Rc<Texture>>,
        level: i32,
    ) {
        if !self.owns_any(texture) {
            return;
        }
        let (own, side) = match kind {
            TEXTURE_2D => (TEXTURE_2D, 0),
            TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z => (
                TEXTURE_CUBE_MAP,
                (kind - TEXTURE_CUBE_MAP_POSITIVE_X) as usize,
            ),
            _ => {
                self.fail(INVALID_ENUM, "framebufferTexture2D: invalid texture target");
                return;
            }
        };
        let Some(texture) = texture else {
            self.attach(target, place, None);
            return;
        };
        if texture.target.get() != own {
            let why = "framebufferTexture2D: the texture has another target";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let has_levels = self.is_modern || self.has(Extension::FboRenderMipmap);
        if level < 0 || level as u32 > MOST_SIDE.ilog2() || level != 0 && !has_levels {
            self.fail(INVALID_VALUE, "framebufferTexture2D: invalid level");
            return;
        }
        let own = Attachment::Texture {
            texture: texture.clone(),
            level: level as u32,
            side,
            layer: 0,
        };
        self.attach(target, place, Some(own));
    }

    /// `framebufferTextureLayer`
    pub fn framebuffer_layer(
        &mut self,
        target: u32,
        place: u32,
        texture: Option<&Rc<Texture>>,
        level: i32,
        layer: i32,
    ) {
        if !self.owns_any(texture) {
            return;
        }
        let Some(texture) = texture else {
            self.attach(target, place, None);
            return;
        };
        let most = match texture.target.get() {
            TEXTURE_3D => crate::context::MOST_DEPTH.ilog2(),
            TEXTURE_2D_ARRAY => MOST_SIDE.ilog2(),
            _ => {
                let why = "framebufferTextureLayer: the texture has no layers";
                self.fail(INVALID_OPERATION, why);
                return;
            }
        };
        if level < 0
            || level as u32 > most
            || layer < 0
            || layer as u32 >= crate::context::MOST_DEPTH
        {
            self.fail(
                INVALID_VALUE,
                "framebufferTextureLayer: invalid level or layer",
            );
            return;
        }
        let own = Attachment::Texture {
            texture: texture.clone(),
            level: level as u32,
            side: 0,
            layer: layer as u32,
        };
        self.attach(target, place, Some(own));
    }

    /// `getFramebufferAttachmentParameter`
    pub fn attachment_parameter(&mut self, target: u32, place: u32, name: u32) -> Answer {
        let Some(frame) = self.frame_at(target) else {
            return Answer::Null;
        };
        let Some(frame) = frame else {
            return self.own_parameter(place, name);
        };
        let images = frame.images.borrow();
        let own = match place {
            DEPTH_ATTACHMENT => &images.depth,
            STENCIL_ATTACHMENT => &images.stencil,
            DEPTH_STENCIL_ATTACHMENT if self.is_modern => {
                let is_same = match (&images.depth, &images.stencil) {
                    (Some(depth), Some(stencil)) => depth.is_same(stencil),
                    (None, None) => true,
                    _ => false,
                };
                if !is_same {
                    let why = "getFramebufferAttachmentParameter: depth and stencil differ";
                    self.fail(INVALID_OPERATION, why);
                    return Answer::Null;
                }
                &images.depth
            }
            DEPTH_STENCIL_ATTACHMENT => &images.both,
            _ => {
                let number = place.checked_sub(COLOR_ATTACHMENT0);
                match number.filter(|number| *number < self.colors()) {
                    Some(number) => &images.colors[number as usize],
                    None => {
                        let why = "getFramebufferAttachmentParameter: invalid attachment";
                        self.fail(INVALID_ENUM, why);
                        return Answer::Null;
                    }
                }
            }
        };
        let Some(own) = own else {
            return match name {
                FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => 0.into(),
                FRAMEBUFFER_ATTACHMENT_OBJECT_NAME if self.is_modern => Answer::Null,
                _ => {
                    let error = if self.is_modern {
                        INVALID_OPERATION
                    } else {
                        INVALID_ENUM
                    };
                    self.fail(
                        error,
                        "getFramebufferAttachmentParameter: nothing is attached",
                    );
                    Answer::Null
                }
            };
        };
        let format = crate::object::format_of(own);
        let has_type = self.is_modern
            || self.has(Extension::ColorBufferFloatOld)
            || self.has(Extension::ColorBufferHalfFloat);
        match (name, own) {
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, Attachment::Texture { .. }) => TEXTURE.into(),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, _) => RENDERBUFFER.into(),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, Attachment::Texture { texture, .. }) => {
                Answer::Object(Handle::Texture(texture.clone()))
            }
            (FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, Attachment::Renderbuffer(buffer)) => {
                Answer::Object(Handle::Renderbuffer(buffer.clone()))
            }
            (FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL, Attachment::Texture { level, .. }) => {
                (*level).into()
            }
            (
                FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE,
                Attachment::Texture { texture, side, .. },
            ) => {
                if texture.target.get() == TEXTURE_CUBE_MAP {
                    (TEXTURE_CUBE_MAP_POSITIVE_X + *side as u32).into()
                } else {
                    0.into()
                }
            }
            (FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER, Attachment::Texture { layer, .. })
                if self.is_modern =>
            {
                (*layer).into()
            }
            (FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING, _)
                if self.is_modern || self.has(Extension::Srgb) =>
            {
                match format {
                    Some(format) if format.kind == Kind::Srgb => SRGB,
                    _ => LINEAR,
                }
                .into()
            }
            (FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE, _) if has_type => {
                if place == DEPTH_STENCIL_ATTACHMENT {
                    let why = "getFramebufferAttachmentParameter: depth and stencil differ";
                    self.fail(INVALID_OPERATION, why);
                    return Answer::Null;
                }
                let is_stencil = place == STENCIL_ATTACHMENT;
                match format {
                    Some(format) => component_type(format, is_stencil).into(),
                    None => NONE.into(),
                }
            }
            _ if self.is_modern && component(name).is_some() => {
                let part = component(name).unwrap_or(0);
                let bits = format.map_or(0, |format| match part {
                    0..4 => format.bits[part],
                    4 => format.depth,
                    _ => format.stencil,
                });
                u32::from(bits).into()
            }
            _ => {
                let why = "getFramebufferAttachmentParameter: invalid parameter name";
                self.fail(INVALID_ENUM, why);
                Answer::Null
            }
        }
    }

    /// Answers [`Context::attachment_parameter`] for the drawing buffer.
    fn own_parameter(&mut self, place: u32, name: u32) -> Answer {
        if !self.is_modern {
            let why = "getFramebufferAttachmentParameter: no framebuffer is bound";
            self.fail(INVALID_OPERATION, why);
            return Answer::Null;
        }
        let settings = self.settings;
        let (is_there, is_color) = match place {
            BACK => (true, true),
            DEPTH => (settings.depth, false),
            STENCIL => (settings.stencil, false),
            _ => {
                let why = "getFramebufferAttachmentParameter: invalid attachment";
                self.fail(INVALID_ENUM, why);
                return Answer::Null;
            }
        };
        let bits = |part: usize| -> u32 {
            match part {
                3 if is_color => u32::from(settings.alpha) * 8,
                0..3 if is_color => 8,
                4 if place == DEPTH => 24,
                5 if place == STENCIL => 8,
                _ => 0,
            }
        };
        match name {
            FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE if is_there => FRAMEBUFFER_DEFAULT.into(),
            FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => NONE.into(),
            FRAMEBUFFER_ATTACHMENT_OBJECT_NAME if !is_there => Answer::Null,
            _ if !is_there => {
                let why = "getFramebufferAttachmentParameter: nothing is attached";
                self.fail(INVALID_OPERATION, why);
                Answer::Null
            }
            FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING => LINEAR.into(),
            FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE if place == STENCIL => UNSIGNED_INT.into(),
            FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE => UNSIGNED_NORMALIZED.into(),
            _ => match component(name) {
                Some(part) => bits(part).into(),
                None => {
                    let why = "getFramebufferAttachmentParameter: invalid parameter name";
                    self.fail(INVALID_ENUM, why);
                    Answer::Null
                }
            },
        }
    }

    /// `drawBuffers`
    pub fn draw_buffers(&mut self, outputs: &[u32]) {
        let frame = self.draws_on.clone();
        if outputs.len() > COLORS {
            self.fail(INVALID_VALUE, "drawBuffers: too many buffers");
            return;
        }
        let Some(frame) = frame else {
            match outputs {
                [NONE | BACK] => self.own.images.borrow_mut().outputs = outputs.to_vec(),
                [output] if !(COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 32).contains(output) => {
                    self.fail(INVALID_ENUM, "drawBuffers: invalid buffer");
                }
                _ => self.fail(
                    INVALID_OPERATION,
                    "drawBuffers: the drawing buffer has one BACK",
                ),
            }
            return;
        };
        for (number, output) in outputs.iter().enumerate() {
            let own = COLOR_ATTACHMENT0 + number as u32;
            let is_name = matches!(*output, NONE | BACK)
                || (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 32).contains(output);
            if !is_name {
                self.fail(INVALID_ENUM, "drawBuffers: invalid buffer");
                return;
            }
            if *output != NONE && *output != own {
                self.fail(
                    INVALID_OPERATION,
                    "drawBuffers: COLOR_ATTACHMENTi_EXT or NONE",
                );
                return;
            }
        }
        frame.images.borrow_mut().outputs = outputs.to_vec();
    }

    /// `readBuffer`
    pub fn read_buffer(&mut self, source: u32) {
        let is_color = (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 32).contains(&source);
        if !matches!(source, NONE | BACK) && !is_color {
            self.fail(INVALID_ENUM, "readBuffer: invalid source");
            return;
        }
        let fits = match &self.reads_from {
            None => !is_color,
            Some(_) => source == NONE || is_color && source - COLOR_ATTACHMENT0 < COLORS as u32,
        };
        if fits {
            self.frame(true).images.borrow_mut().reads = source;
        } else {
            self.fail(
                INVALID_OPERATION,
                "readBuffer: the framebuffer does not have the source",
            );
        }
    }

    /// `bindRenderbuffer`
    pub fn bind_renderbuffer(&mut self, target: u32, buffer: Option<&Rc<Renderbuffer>>) {
        if !self.owns_any(buffer) {
            return;
        }
        if target != RENDERBUFFER {
            self.fail(INVALID_ENUM, "bindRenderbuffer: invalid target");
            return;
        }
        if let Some(buffer) = buffer {
            buffer.tag.is_known.set(true);
        }
        self.renderbuffer = buffer.cloned();
    }

    /// `deleteRenderbuffer`
    pub fn delete_renderbuffer(&mut self, buffer: &Rc<Renderbuffer>) {
        if !self.deletes(buffer) {
            return;
        }
        self.renderbuffer.take_if(|own| Rc::ptr_eq(own, buffer));
        self.detach(&|own| match own {
            Attachment::Renderbuffer(own) => Rc::ptr_eq(own, buffer),
            Attachment::Texture { .. } => false,
        });
    }

    /// Finds the bound renderbuffer.
    fn bound_renderbuffer(&mut self, target: u32) -> Option<Rc<Renderbuffer>> {
        if target != RENDERBUFFER {
            self.fail(INVALID_ENUM, "renderbuffer: invalid target");
            return None;
        }
        if self.renderbuffer.is_none() {
            self.fail(INVALID_OPERATION, "renderbuffer: no renderbuffer is bound");
        }
        self.renderbuffer.clone()
    }

    /// Finds the format of renderbuffers with a name.
    fn renderbuffer_format(&self, name: u32) -> Option<&'static Format> {
        let own = match name {
            DEPTH_STENCIL => DEPTH24_STENCIL8,
            _ => name,
        };
        let format = format::find(own)?;
        let is_known = if self.is_modern {
            true
        } else {
            match name {
                RGBA4 | RGB5_A1 | RGB565 | DEPTH_COMPONENT16 | STENCIL_INDEX8 | DEPTH_STENCIL => {
                    true
                }
                SRGB8_ALPHA8 => self.has(Extension::Srgb),
                RGBA32F => self.has(Extension::ColorBufferFloatOld),
                RGBA16F | RGB16F => self.has(Extension::ColorBufferHalfFloat),
                _ => false,
            }
        };
        (is_known && self.is_drawable(format)).then_some(format)
    }

    /// `renderbufferStorageMultisample`, or `renderbufferStorage` without
    /// samples.
    pub fn renderbuffer_storage(&mut self, target: u32, samples: i32, name: u32, size: [i32; 2]) {
        let Some(buffer) = self.bound_renderbuffer(target) else {
            return;
        };
        let Some(format) = self.renderbuffer_format(name) else {
            self.fail(INVALID_ENUM, "renderbufferStorage: invalid internalformat");
            return;
        };
        let fits = |side: &i32| *side >= 0 && *side as u32 <= MOST_SIDE;
        if !size.iter().all(fits) || samples < 0 {
            self.fail(INVALID_VALUE, "renderbufferStorage: size out of range");
            return;
        }
        let most = if format.is_whole() {
            0
        } else {
            MOST_SAMPLES as i32
        };
        if samples > most || samples > 0 && name == DEPTH_STENCIL {
            self.fail(INVALID_OPERATION, "renderbufferStorage: too many samples");
            return;
        }
        let own = Attachment::Renderbuffer(buffer.clone());
        if self.pass.touches(&own) {
            self.pass.finish();
        }
        let count = if samples > 0 { MOST_SAMPLES } else { 1 };
        let mut image = Image::new(format, [size[0] as u32, size[1] as u32, 1], count);
        if let Texels::Depth(depths, _) = &mut image.texels {
            depths.fill(1.0);
        }
        *buffer.image.borrow_mut() = Some(Arc::new(image));
        buffer.asked.set(name);
        buffer
            .samples
            .set(if samples > 0 { MOST_SAMPLES as u32 } else { 0 });
    }

    /// `getRenderbufferParameter`
    pub fn renderbuffer_parameter(&mut self, target: u32, name: u32) -> Answer {
        let Some(buffer) = self.bound_renderbuffer(target) else {
            return Answer::Null;
        };
        let image = buffer.image.borrow();
        let bits = |part: usize| -> Answer {
            let format = image.as_ref().map(|image| image.format);
            u32::from(format.map_or(0, |format| format.bits[part])).into()
        };
        let part = |own: fn(&Image) -> u32| -> Answer { image.as_deref().map_or(0, own).into() };
        match name {
            RENDERBUFFER_WIDTH => part(|image| image.width),
            RENDERBUFFER_HEIGHT => part(|image| image.height),
            RENDERBUFFER_INTERNAL_FORMAT => match buffer.asked.get() {
                0 => RGBA4.into(),
                name => name.into(),
            },
            RENDERBUFFER_RED_SIZE => bits(0),
            RENDERBUFFER_GREEN_SIZE => bits(1),
            RENDERBUFFER_BLUE_SIZE => bits(2),
            RENDERBUFFER_ALPHA_SIZE => bits(3),
            RENDERBUFFER_DEPTH_SIZE => part(|image| image.format.depth.into()),
            RENDERBUFFER_STENCIL_SIZE => part(|image| image.format.stencil.into()),
            RENDERBUFFER_SAMPLES if self.is_modern => buffer.samples.get().into(),
            _ => {
                self.fail(
                    INVALID_ENUM,
                    "getRenderbufferParameter: invalid parameter name",
                );
                Answer::Null
            }
        }
    }

    /// `getInternalformatParameter`
    pub fn format_parameter(&mut self, target: u32, name: u32, parameter: u32) -> Answer {
        if target != RENDERBUFFER {
            self.fail(INVALID_ENUM, "getInternalformatParameter: invalid target");
            return Answer::Null;
        }
        let sized = match name {
            RGB => RGB8,
            RGBA => RGBA8,
            _ => name,
        };
        let Some(format) = self.renderbuffer_format(sized) else {
            self.fail(
                INVALID_ENUM,
                "getInternalformatParameter: invalid internalformat",
            );
            return Answer::Null;
        };
        if parameter != SAMPLES_NAME {
            self.fail(
                INVALID_ENUM,
                "getInternalformatParameter: invalid parameter name",
            );
            return Answer::Null;
        }
        Answer::Ints(if format.is_whole() {
            Vec::new()
        } else {
            vec![MOST_SAMPLES as i32]
        })
    }

    /// Returns the pixels that can change: left, bottom, right and top.
    pub(crate) fn area(&self, target: &Target) -> [i32; 4] {
        let [width, height] = target.size.map(|side| side as i32);
        if !self.on.scissor {
            return [0, 0, width, height];
        }
        let [x, y, across, up] = self.scissor;
        [
            x.clamp(0, width),
            y.clamp(0, height),
            x.saturating_add(across).clamp(0, width),
            y.saturating_add(up).clamp(0, height),
        ]
    }

    /// `clear`
    pub fn clear(&mut self, mask: u32) {
        if mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) != 0 {
            self.fail(INVALID_VALUE, "clear: invalid mask");
            return;
        }
        let Some(target) = self.target() else { return };
        if self.on.discard {
            return;
        }
        let has_color = mask & COLOR_BUFFER_BIT != 0;
        let formats = target.colors.iter().flatten();
        let mut formats = formats.filter_map(crate::object::format_of);
        if has_color && formats.any(Format::is_whole) {
            self.fail(INVALID_OPERATION, "clear: whole numbers cannot be cleared");
            return;
        }
        let color = self.clear_color.map(f32::to_bits);
        let colors = (0..target.colors.len())
            .map(|number| has_color.then_some((color, self.color_mask[number])))
            .collect();
        let has_depth = mask & DEPTH_BUFFER_BIT != 0 && self.depth_mask;
        let has_stencil = mask & STENCIL_BUFFER_BIT != 0;
        let clear = Clear {
            colors,
            depth: has_depth.then(|| self.round_depth(&target, self.clear_depth)),
            stencil: has_stencil.then(|| {
                let own = &self.stencil[0];
                (self.clear_stencil as u8, own.writes as u8)
            }),
            area: self.area(&target),
        };
        self.pass.add(target, Job::Clear(clear));
    }

    /// Rounds a depth to what a picture can hold.
    fn round_depth(&self, target: &Target, depth: f32) -> f32 {
        let format = target.deep.as_ref().and_then(crate::object::format_of);
        format.map_or(depth, |format| crate::image::round_depth(format, depth))
    }

    /// `clearBufferfv`, `clearBufferiv` and `clearBufferuiv`
    pub fn clear_buffer(&mut self, buffer: u32, number: i32, values: Values) {
        let is_known = match buffer {
            COLOR => true,
            DEPTH => matches!(values, Values::Floats(_)),
            STENCIL => matches!(values, Values::Ints(_)),
            _ => false,
        };
        if !is_known {
            self.fail(INVALID_ENUM, "clearBuffer: invalid buffer");
            return;
        }
        let most = if buffer == COLOR { COLORS as i32 } else { 1 };
        if !(0..most).contains(&number) {
            self.fail(INVALID_VALUE, "clearBuffer: invalid drawbuffer");
            return;
        }
        let Some(target) = self.target() else { return };
        if self.on.discard {
            return;
        }
        let mut colors = vec![None; target.colors.len()];
        let (mut depth, mut stencil) = (None, None);
        match (buffer, values) {
            (DEPTH, Values::Floats(values)) if self.depth_mask => {
                let value = limit(values[0], 0.0, 1.0);
                depth = Some(self.round_depth(&target, value));
            }
            (STENCIL, Values::Ints(values)) => {
                stencil = Some((values[0] as u8, self.stencil[0].writes as u8));
            }
            (COLOR, _) => {
                let number = number as usize;
                let own = target.colors.get(number).and_then(Option::as_ref);
                let format = own.and_then(crate::object::format_of);
                let Some(format) = format else { return };
                let (words, fits) = match values {
                    Values::Floats(values) => (values.map(f32::to_bits), !format.is_whole()),
                    Values::Ints(values) => {
                        (values.map(|value| value as u32), format.kind == Kind::Int)
                    }
                    Values::Uints(values) => (values, format.kind == Kind::Uint),
                };
                if !fits {
                    self.fail(
                        INVALID_OPERATION,
                        "clearBuffer: the type does not fit the buffer",
                    );
                    return;
                }
                colors[number] = Some((words, self.color_mask[number]));
            }
            _ => {}
        }
        let area = self.area(&target);
        let clear = Clear {
            colors,
            depth,
            stencil,
            area,
        };
        self.pass.add(target, Job::Clear(clear));
    }

    /// `clearBufferfi`
    pub fn clear_deep(&mut self, buffer: u32, number: i32, depth: f32, stencil: i32) {
        if buffer != DEPTH_STENCIL {
            self.fail(INVALID_ENUM, "clearBufferfi: invalid buffer");
            return;
        }
        if number != 0 {
            self.fail(INVALID_VALUE, "clearBufferfi: invalid drawbuffer");
            return;
        }
        let Some(target) = self.target() else { return };
        if self.on.discard {
            return;
        }
        let depth = self.round_depth(&target, limit(depth, 0.0, 1.0));
        let clear = Clear {
            colors: vec![None; target.colors.len()],
            depth: self.depth_mask.then_some(depth),
            stencil: Some((stencil as u8, self.stencil[0].writes as u8)),
            area: self.area(&target),
        };
        self.pass.add(target, Job::Clear(clear));
    }

    /// Returns the layout pixels of the picture that is read can be read in
    /// besides the one all pictures of its kind have.
    pub(crate) fn usual_read(&mut self) -> Option<Layout> {
        let frame = self.frame(true);
        if self.reads_from.is_some() && self.status(&frame) != FRAMEBUFFER_COMPLETE {
            return None;
        }
        let format = if self.reads_from.is_none() {
            if frame.images.borrow().reads == NONE {
                return None;
            }
            format::find(RGBA8)?
        } else {
            let images = frame.images.borrow();
            let number = images.reads.checked_sub(COLOR_ATTACHMENT0)?;
            images.colors[number as usize].as_ref()?.image()?.format
        };
        if !self.is_modern {
            return Some(match format.kind {
                Kind::Float => Layout {
                    base: if format.has(3) { RGBA } else { RGB },
                    kind: if format.is_full_float() {
                        FLOAT
                    } else {
                        HALF_FLOAT_OES
                    },
                },
                _ => usual_layout(format),
            });
        }
        Some(usual_layout(format))
    }

    /// `readPixels`
    pub fn read_pixels(&mut self, own: [i32; 4], layout: Layout, sink: Sink) {
        let [x, y, width, height] = own;
        let (has_base, has_kind) = self.is_read_layout(layout);
        if !has_base || !has_kind {
            self.fail(INVALID_ENUM, "readPixels: invalid format or type");
            return;
        }
        if width < 0 || height < 0 {
            self.fail(INVALID_VALUE, "readPixels: negative size");
            return;
        }
        let own = self.buffers.get(&PIXEL_PACK_BUFFER);
        let has_buffer = own.is_some();
        if own.is_some_and(|own| self.is_fed(own)) {
            let why = "readPixels: the PIXEL_PACK_BUFFER is bound for transform feedback";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if has_buffer != matches!(sink, Sink::Buffer(_)) {
            let why = "readPixels: a PIXEL_PACK_BUFFER is bound or missing";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let Some(attachment) = self.read_attachment() else {
            return;
        };
        if self.pass.touches(&attachment) {
            self.pass.finish();
        }
        let Some(image) = attachment.image() else {
            return;
        };
        if image.samples > 1 && self.reads_from.is_some() {
            self.fail(INVALID_OPERATION, "readPixels: the picture has samples");
            return;
        }
        let format = image.format;
        let plain = match format.kind {
            Kind::Float => (RGBA, FLOAT),
            Kind::Int => (RGBA_INTEGER, INT),
            Kind::Uint => (RGBA_INTEGER, UNSIGNED_INT),
            _ => (RGBA, UNSIGNED_BYTE),
        };
        let is_wide = format.name == RGB10_A2
            && (layout.base, layout.kind) == (RGBA, UNSIGNED_INT_2_10_10_10_REV);
        if (layout.base, layout.kind) != plain && Some(layout) != self.usual_read() && !is_wide {
            let why = "readPixels: format and type do not fit the picture";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if let Sink::Bytes(_, element) = &sink
            && *element != array_type(layout.kind)
        {
            let why = "readPixels: the type does not fit the ArrayBufferView";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let Some(extent) = self
            .pack
            .extent(layout, [width as u32, height as u32, 1], false)
        else {
            self.fail(INVALID_OPERATION, "readPixels: invalid pack parameters");
            return;
        };
        let layer = attachment.layer();
        let quick = match &image.texels {
            Texels::Bytes(grid)
                if (layout.base, layout.kind) == (RGBA, UNSIGNED_BYTE)
                    && matches!(format.kind, Kind::Unorm | Kind::Srgb)
                    && !grid.is_mixed.contains(&true) =>
            {
                Some(&grid.first)
            }
            _ => None,
        };
        let work = |bytes: &mut [u8]| {
            let texel = layout.size();
            for row in 0..height {
                let from = i64::from(y) + i64::from(row);
                if from < 0 || from >= i64::from(image.height) {
                    continue;
                }
                let start = extent.start + row as usize * extent.row;
                let first = i64::from(x).clamp(0, image.width.into());
                let last = (i64::from(x) + i64::from(width)).clamp(first, image.width.into());
                if first >= last {
                    continue;
                }
                let place = image.place(0, from as u32, layer);
                if let Some(own) = quick {
                    let own = &own[place + first as usize..place + last as usize];
                    let at = start + (first - i64::from(x)) as usize * 4;
                    let own = own.as_flattened();
                    if !own.is_empty() {
                        bytes[at..at + own.len()].copy_from_slice(own);
                    }
                    continue;
                }
                for across in first..last {
                    let color = image.resolve(place + across as usize);
                    let at = start + (across - i64::from(x)) as usize * texel;
                    layout.write(color, &mut bytes[at..at + texel]);
                }
            }
        };
        match sink {
            Sink::Bytes(bytes, _) if extent.end <= bytes.len() => work(bytes),
            Sink::Buffer(offset) if offset < 0 => {
                self.fail(INVALID_VALUE, "readPixels: negative offset");
            }
            Sink::Buffer(offset) => {
                let buffer = self.buffers[&PIXEL_PACK_BUFFER].clone();
                let end = extent.end.saturating_add(offset as usize);
                if end > buffer.size() || offset % layout.unit() as i64 != 0 {
                    self.fail(INVALID_OPERATION, "readPixels: the buffer is too small");
                    return;
                }
                buffer.change(|bytes| work(&mut bytes[(offset as usize).min(end)..]));
            }
            Sink::Bytes(..) => {
                self.fail(
                    INVALID_OPERATION,
                    "readPixels: the ArrayBufferView is too small",
                );
            }
        }
    }

    /// Reports whether pixels can be read in a layout and in a type at all.
    fn is_read_layout(&self, layout: Layout) -> (bool, bool) {
        let is_modern = self.is_modern;
        let has_base = match layout.base {
            ALPHA | RGB | RGBA => true,
            RED | RG | RED_INTEGER | RG_INTEGER | RGB_INTEGER | RGBA_INTEGER => is_modern,
            _ => false,
        };
        let has_kind = match layout.kind {
            UNSIGNED_BYTE
            | UNSIGNED_SHORT_4_4_4_4
            | UNSIGNED_SHORT_5_5_5_1
            | UNSIGNED_SHORT_5_6_5 => true,
            FLOAT => {
                is_modern
                    || self.has(Extension::TextureFloat)
                    || self.has(Extension::ColorBufferFloatOld)
                    || self.has(Extension::ColorBufferHalfFloat)
            }
            HALF_FLOAT_OES => {
                !is_modern
                    && (self.has(Extension::TextureHalfFloat)
                        || self.has(Extension::ColorBufferHalfFloat))
            }
            BYTE
            | SHORT
            | UNSIGNED_SHORT
            | INT
            | UNSIGNED_INT
            | HALF_FLOAT
            | UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
            | UNSIGNED_INT_5_9_9_9_REV => is_modern,
            _ => false,
        };
        (has_base, has_kind)
    }

    /// `blitFramebuffer`. Both rectangles are given by two corners.
    pub fn blit(&mut self, from: [i32; 4], to: [i32; 4], mask: u32, filter: u32) {
        if mask & !(COLOR_BUFFER_BIT | DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) != 0 {
            self.fail(INVALID_VALUE, "blitFramebuffer: invalid mask");
            return;
        }
        if !matches!(filter, NEAREST | LINEAR) {
            self.fail(INVALID_ENUM, "blitFramebuffer: invalid filter");
            return;
        }
        let is_deep = mask & (DEPTH_BUFFER_BIT | STENCIL_BUFFER_BIT) != 0;
        if is_deep && filter != NEAREST {
            let why = "blitFramebuffer: depths and stencils need NEAREST";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let too_far = |own: [i32; 4]| {
            own[2]
                .checked_sub(own[0])
                .is_none_or(|side| side == i32::MIN)
                || own[3]
                    .checked_sub(own[1])
                    .is_none_or(|side| side == i32::MIN)
        };
        if too_far(from) || too_far(to) {
            self.fail(INVALID_VALUE, "blitFramebuffer: the rectangle is too large");
            return;
        }
        let source = self.frame(true);
        if self.reads_from.is_none() {
            self.wake(false);
        }
        if self.status(&source) != FRAMEBUFFER_COMPLETE {
            self.fail(
                INVALID_FRAMEBUFFER_OPERATION,
                "blitFramebuffer: the framebuffer is not complete",
            );
            return;
        }
        let Some(target) = self.target() else { return };
        self.pass.finish();
        let source_target = self.target_of(&source);
        if target.samples > 1 {
            let why = "blitFramebuffer: the target must not have samples";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if source_target.samples > 1 && from != to {
            let why = "blitFramebuffer: the rectangles have to be the same";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let mut copies: Vec<(Attachment, Attachment, bool)> = Vec::new();
        if mask & COLOR_BUFFER_BIT != 0 {
            let images = source.images.borrow();
            let own = match images.reads {
                NONE => None,
                BACK => images.colors[0].clone(),
                number => images.colors[(number - COLOR_ATTACHMENT0) as usize].clone(),
            };
            if own.is_none() && target.colors.iter().any(Option::is_some) {
                let why = "blitFramebuffer: there is no picture to read";
                self.fail(INVALID_OPERATION, why);
                return;
            }
            if let Some(own) = own {
                let format = crate::object::format_of(&own);
                for other in target.colors.iter().flatten() {
                    let (Some(format), Some(to_format)) = (format, crate::object::format_of(other))
                    else {
                        continue;
                    };
                    let group = |format: &Format| match format.kind {
                        Kind::Int => 1,
                        Kind::Uint => 2,
                        _ => 0,
                    };
                    let why = if group(format) != group(to_format) {
                        "blitFramebuffer: the formats do not fit each other"
                    } else if format.is_whole() && filter == LINEAR {
                        "blitFramebuffer: whole numbers cannot be mixed"
                    } else if source_target.samples > 1 && format != to_format {
                        "blitFramebuffer: samples need the same format"
                    } else if own.is_same(other) && own.layer() == other.layer() {
                        "blitFramebuffer: a picture cannot be copied to itself"
                    } else {
                        copies.push((own.clone(), other.clone(), false));
                        continue;
                    };
                    self.fail(INVALID_OPERATION, why);
                    return;
                }
            }
        }
        let lacks = |bit: u32, source: bool, target: bool| mask & bit != 0 && target && !source;
        if lacks(DEPTH_BUFFER_BIT, source_target.has_depth, target.has_depth)
            || lacks(
                STENCIL_BUFFER_BIT,
                source_target.has_stencil,
                target.has_stencil,
            )
        {
            let why = "blitFramebuffer: there are no depths or stencils to read";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let has_depth = mask & DEPTH_BUFFER_BIT != 0 && source_target.has_depth && target.has_depth;
        let has_stencil =
            mask & STENCIL_BUFFER_BIT != 0 && source_target.has_stencil && target.has_stencil;
        if (has_depth || has_stencil)
            && let (Some(own), Some(other)) = (&source_target.deep, &target.deep)
        {
            let (one, two) = (
                crate::object::format_of(own),
                crate::object::format_of(other),
            );
            if one != two || own.is_same(other) && own.layer() == other.layer() {
                let why = "blitFramebuffer: depths need the same format and other pictures";
                self.fail(INVALID_OPERATION, why);
                return;
            }
            copies.push((own.clone(), other.clone(), true));
        }
        let area = self.area(&target);
        for (own, other, is_deep) in copies {
            let Some(image) = own.image() else { continue };
            let Some(mut made) = other.swap(None) else {
                continue;
            };
            let blit = Blit {
                from,
                to,
                area,
                size: source_target.size,
                is_smooth: filter == LINEAR,
                layers: [own.layer(), other.layer()],
                parts: [!is_deep || has_depth, !is_deep || has_stencil],
            };
            blit.copy(&image, Arc::make_mut(&mut made));
            other.swap(Some(made));
        }
    }

    /// `invalidateFramebuffer` and `invalidateSubFramebuffer`. The pictures
    /// stay as they are.
    pub fn invalidate(&mut self, target: u32, places: &[u32], size: Option<[i32; 2]>) {
        let Some(frame) = self.frame_at(target) else {
            return;
        };
        for place in places {
            let is_known = match &frame {
                None => matches!(*place, COLOR | DEPTH | STENCIL),
                Some(_) => {
                    matches!(
                        *place,
                        DEPTH_ATTACHMENT | STENCIL_ATTACHMENT | DEPTH_STENCIL_ATTACHMENT
                    ) || (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + COLORS as u32).contains(place)
                }
            };
            if !is_known {
                let is_color = (COLOR_ATTACHMENT0..COLOR_ATTACHMENT0 + 32).contains(place);
                let error = if is_color && frame.is_some() {
                    INVALID_OPERATION
                } else {
                    INVALID_ENUM
                };
                self.fail(error, "invalidateFramebuffer: invalid attachment");
                return;
            }
        }
        if size.is_some_and(|size| size[0] < 0 || size[1] < 0) {
            self.fail(INVALID_VALUE, "invalidateSubFramebuffer: negative size");
        }
    }
}

/// The name of the number of samples in [`Context::format_parameter`].
const SAMPLES_NAME: u32 = crate::names::SAMPLES;

/// Returns the layout pixels of a format can be read in besides that of its
/// kind.
fn usual_layout(format: &Format) -> Layout {
    let base = match (
        format.is_whole(),
        format.has(1),
        format.has(2),
        format.has(3),
    ) {
        (true, false, ..) => RED_INTEGER,
        (true, _, false, _) => RG_INTEGER,
        (true, _, _, false) => RGB_INTEGER,
        (true, ..) => RGBA_INTEGER,
        (_, false, ..) => RED,
        (_, _, false, _) => RG,
        (_, _, _, false) => RGB,
        _ => RGBA,
    };
    let kind = match (format.name, format.kind) {
        (RGB565, _) => UNSIGNED_SHORT_5_6_5,
        (RGBA4, _) => UNSIGNED_SHORT_4_4_4_4,
        (RGB5_A1, _) => UNSIGNED_SHORT_5_5_5_1,
        (RGB10_A2 | RGB10_A2UI, _) => UNSIGNED_INT_2_10_10_10_REV,
        (R11F_G11F_B10F, _) => UNSIGNED_INT_10F_11F_11F_REV,
        (_, Kind::Float) if format.is_full_float() => FLOAT,
        (_, Kind::Float) => HALF_FLOAT,
        (_, Kind::Int) => match format.bits[0] {
            8 => BYTE,
            16 => SHORT,
            _ => INT,
        },
        (_, Kind::Uint) => match format.bits[0] {
            8 => UNSIGNED_BYTE,
            16 => UNSIGNED_SHORT,
            _ => UNSIGNED_INT,
        },
        _ => UNSIGNED_BYTE,
    };
    Layout { base, kind }
}

/// Returns the part of a format whose size a name asks for: red, green, blue,
/// alpha, depth or stencil.
fn component(name: u32) -> Option<usize> {
    let names = [
        FRAMEBUFFER_ATTACHMENT_RED_SIZE,
        FRAMEBUFFER_ATTACHMENT_GREEN_SIZE,
        FRAMEBUFFER_ATTACHMENT_BLUE_SIZE,
        FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE,
        FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE,
        FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE,
    ];
    names.iter().position(|known| *known == name)
}

/// Returns the type of the numbers of a format.
fn component_type(format: &Format, is_stencil: bool) -> u32 {
    match format.kind {
        Kind::Unorm | Kind::Srgb => UNSIGNED_NORMALIZED,
        Kind::Snorm => SIGNED_NORMALIZED,
        Kind::Float => FLOAT,
        Kind::Int => INT,
        Kind::Uint => UNSIGNED_INT,
        Kind::Depth if is_stencil => UNSIGNED_INT,
        Kind::Depth if format.depth == 32 => FLOAT,
        Kind::Depth => UNSIGNED_NORMALIZED,
    }
}

/// Copies a rectangle of a picture to one of another.
struct Blit {
    /// Two corners of the source.
    from: [i32; 4],
    /// Two corners of the target.
    to: [i32; 4],
    /// The pixels that can change.
    area: [i32; 4],
    /// The size of the source.
    size: [u32; 2],
    /// Whether neighbours are mixed.
    is_smooth: bool,
    /// The layers of the source and the target.
    layers: [u32; 2],
    /// Whether depths and stencils change.
    parts: [bool; 2],
}

impl Blit {
    /// Returns the place in the source for the middle of a pixel of the target,
    /// if it lies in the source.
    fn place(&self, axis: usize, at: i32) -> Option<f64> {
        let [from, end] = [self.from[axis], self.from[axis + 2]].map(f64::from);
        let [to, last] = [self.to[axis], self.to[axis + 2]].map(f64::from);
        let share = (f64::from(at) + 0.5 - to) / (last - to);
        let place = from + share * (end - from);
        (place >= 0.0 && place < f64::from(self.size[axis])).then_some(place)
    }

    /// Copies the texels.
    fn copy(&self, from: &Image, to: &mut Image) {
        let bounds = |axis: usize| {
            let (one, two) = (self.to[axis], self.to[axis + 2]);
            one.min(two).max(self.area[axis])..one.max(two).min(self.area[axis + 2])
        };
        let (is_encoded, encodes) = (from.format.kind == Kind::Srgb, to.format.kind == Kind::Srgb);
        let convert = |texel: [u32; 4]| -> [f32; 4] {
            let mut color = texel.map(f32::from_bits);
            if is_encoded {
                color[..3]
                    .iter_mut()
                    .for_each(|part| *part = from_srgb(*part));
            }
            color
        };
        let places: Vec<Option<f64>> = bounds(0).map(|x| self.place(0, x)).collect();
        let left = bounds(0).start;
        for y in bounds(1) {
            let Some(down) = self.place(1, y) else {
                continue;
            };
            for (number, across) in places.iter().enumerate() {
                let Some(across) = *across else { continue };
                let at = to.place((left + number as i32) as u32, y as u32, self.layers[1]);
                let load = |x: f64, y: f64| {
                    let x = x.clamp(0.0, f64::from(self.size[0]) - 1.0) as u32;
                    let y = y.clamp(0.0, f64::from(self.size[1]) - 1.0) as u32;
                    from.resolve(from.place(x, y, self.layers[0]))
                };
                if from.format.is_whole() {
                    to.store(at, crate::image::clamp_whole(to.format, load(across, down)));
                    continue;
                }
                if !from.format.is_color() {
                    let mut texel = load(across, down);
                    let old = to.load(at);
                    for part in 0..2 {
                        if !self.parts[part] {
                            texel[part] = old[part];
                        }
                    }
                    to.store(at, texel);
                    continue;
                }
                let mut color = if self.is_smooth {
                    let (x, y) = (across - 0.5, down - 0.5);
                    let share = [(x - x.floor()) as f32, (y - y.floor()) as f32];
                    let texel =
                        |right: f64, up: f64| convert(load(x.floor() + right, y.floor() + up));
                    let corners = [
                        texel(0.0, 0.0),
                        texel(1.0, 0.0),
                        texel(0.0, 1.0),
                        texel(1.0, 1.0),
                    ];
                    std::array::from_fn(|part| {
                        let [one, two, three, four] = corners.map(|corner| corner[part]);
                        let lower = one + (two - one) * share[0];
                        let upper = three + (four - three) * share[0];
                        lower + (upper - lower) * share[1]
                    })
                } else {
                    convert(load(across, down))
                };
                if encodes {
                    color[..3]
                        .iter_mut()
                        .for_each(|part| *part = to_srgb(*part));
                }
                to.store(at, color.map(f32::to_bits));
            }
        }
    }
}
