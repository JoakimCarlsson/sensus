//! Buffers and the attributes of vertices that come from them.

use crate::context::{Answer, Constant, Context, Handle};
use crate::extension::Extension;
use crate::names::*;
use crate::object::{ATTRIBUTES, Buffer, Object, Pointer, Range, STREAMS};
use std::rc::Rc;

impl Context {
    /// Reports whether buffers can be bound to a target.
    fn is_buffer_target(&self, target: u32) -> bool {
        match target {
            ARRAY_BUFFER | ELEMENT_ARRAY_BUFFER => true,
            COPY_READ_BUFFER
            | COPY_WRITE_BUFFER
            | PIXEL_PACK_BUFFER
            | PIXEL_UNPACK_BUFFER
            | TRANSFORM_FEEDBACK_BUFFER
            | UNIFORM_BUFFER => self.is_modern,
            _ => false,
        }
    }

    /// Notes what a buffer is used for. Indexes and other things cannot be
    /// mixed.
    fn is_fit(&mut self, target: u32, buffer: &Rc<Buffer>) -> bool {
        let is_neutral = matches!(target, COPY_READ_BUFFER | COPY_WRITE_BUFFER);
        let purpose = if target == ELEMENT_ARRAY_BUFFER {
            target
        } else {
            ARRAY_BUFFER
        };
        let own = buffer.purpose.get();
        if is_neutral && own != 0 {
            return true;
        }
        if own != 0 && own != purpose {
            let why = "bindBuffer: buffers for indexes cannot be used for anything else";
            self.fail(INVALID_OPERATION, why);
            return false;
        }
        buffer.purpose.set(purpose);
        true
    }

    /// `bindBuffer`
    pub fn bind_buffer(&mut self, target: u32, buffer: Option<&Rc<Buffer>>) {
        if !self.owns_any(buffer) {
            return;
        }
        if !self.is_buffer_target(target) {
            self.fail(INVALID_ENUM, "bindBuffer: invalid target");
            return;
        }

        if let Some(buffer) = buffer {
            if !self.is_fit(target, buffer) {
                return;
            }
            buffer.tag().is_known.set(true);
        }
        self.put_buffer(target, buffer);
    }

    /// Binds a buffer that was checked.
    fn put_buffer(&mut self, target: u32, buffer: Option<&Rc<Buffer>>) {
        match buffer {
            _ if target == ELEMENT_ARRAY_BUFFER => {
                *self.vertices.elements.borrow_mut() = buffer.cloned();
            }
            Some(buffer) => {
                self.buffers.insert(target, buffer.clone());
            }
            None => {
                self.buffers.remove(&target);
            }
        }
    }

    /// `bindBufferBase`, and `bindBufferRange` if a part is given.
    pub fn bind_buffer_range(
        &mut self,
        target: u32,
        number: u32,
        buffer: Option<&Rc<Buffer>>,
        part: Option<(i64, i64)>,
    ) {
        if !self.owns_any(buffer) {
            return;
        }
        let most = match target {
            TRANSFORM_FEEDBACK_BUFFER => STREAMS,
            UNIFORM_BUFFER => self.blocks.len(),
            _ => return self.fail(INVALID_ENUM, "bindBufferBase: invalid target"),
        };
        if number as usize >= most {
            self.fail(INVALID_VALUE, "bindBufferBase: index out of range");
            return;
        }
        if target == TRANSFORM_FEEDBACK_BUFFER && self.feedback.mode.get().is_some() {
            let why = "bindBufferBase: the transform feedback is active";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let mut range = Range {
            buffer: buffer.cloned(),
            ..Range::default()
        };
        if let (Some((offset, size)), Some(_)) = (part, buffer) {
            let step = if target == UNIFORM_BUFFER { 256 } else { 4 };
            let is_even = target == UNIFORM_BUFFER || size % 4 == 0;
            if offset < 0 || size <= 0 || offset % step != 0 || !is_even {
                self.fail(INVALID_VALUE, "bindBufferRange: invalid offset or size");
                return;
            }
            range.offset = offset as usize;
            range.size = Some(size as usize);
        }
        if let Some(buffer) = buffer {
            if !self.is_fit(target, buffer) {
                return;
            }
            buffer.tag.is_known.set(true);
        }
        self.put_buffer(target, buffer);
        if target == UNIFORM_BUFFER {
            self.blocks[number as usize] = range;
        } else {
            self.feedback.ranges.borrow_mut()[number as usize] = range;
        }
    }

    /// `deleteBuffer`
    pub fn delete_buffer(&mut self, buffer: &Rc<Buffer>) {
        if !self.deletes(buffer) {
            return;
        }
        let is_it = |own: &mut Rc<Buffer>| Rc::ptr_eq(own, buffer);
        self.buffers.retain(|_, own| !Rc::ptr_eq(own, buffer));
        self.vertices.elements.borrow_mut().take_if(is_it);
        for pointer in &mut *self.vertices.pointers.borrow_mut() {
            pointer.buffer.take_if(is_it);
        }
        for range in &mut self.blocks {
            if range.buffer.take_if(is_it).is_some() {
                *range = Range::default();
            }
        }
        for range in &mut *self.feedback.ranges.borrow_mut() {
            if range.buffer.take_if(is_it).is_some() {
                *range = Range::default();
            }
        }
    }

    /// Finds the buffer bound to a target, which programs change or read.
    fn bound_buffer(&mut self, target: u32) -> Option<Rc<Buffer>> {
        if !self.is_buffer_target(target) {
            self.fail(INVALID_ENUM, "buffer: invalid target");
            return None;
        }
        let found = if target == ELEMENT_ARRAY_BUFFER {
            self.vertices.elements.borrow().clone()
        } else {
            self.buffers.get(&target).cloned()
        };
        let Some(found) = found else {
            self.fail(INVALID_OPERATION, "buffer: no buffer is bound");
            return None;
        };
        let is_busy =
            self.is_feeding() || target != TRANSFORM_FEEDBACK_BUFFER || self.is_elsewhere(&found);
        if is_busy && self.is_fed(&found) {
            let why = "buffer: the buffer is bound for transform feedback";
            self.fail(INVALID_OPERATION, why);
            return None;
        }
        Some(found)
    }

    /// Reports whether outputs of vertices can be written to a buffer.
    pub(crate) fn is_fed(&self, buffer: &Rc<Buffer>) -> bool {
        let is_it = |own: &Rc<Buffer>| Rc::ptr_eq(own, buffer);
        let mut all = std::iter::once(&self.feedback).chain(&self.fed);
        all.any(|feedback| {
            let ranges = feedback.ranges.borrow();
            let mut ranges = ranges.iter().filter_map(|range| range.buffer.as_ref());
            ranges.any(is_it)
        })
    }

    /// Reports whether a buffer is bound anywhere but for transform feedback.
    fn is_elsewhere(&self, buffer: &Rc<Buffer>) -> bool {
        let is_it = |own: &Rc<Buffer>| Rc::ptr_eq(own, buffer);
        let pointers = self.vertices.pointers.borrow();
        let elements = self.vertices.elements.borrow();
        self.buffers
            .iter()
            .any(|(target, own)| *target != TRANSFORM_FEEDBACK_BUFFER && is_it(own))
            || elements.as_ref().is_some_and(is_it)
            || self
                .blocks
                .iter()
                .any(|range| range.buffer.as_ref().is_some_and(is_it))
            || pointers
                .iter()
                .any(|own| own.buffer.as_ref().is_some_and(is_it))
    }

    /// Reports whether a buffer of the transform feedback is bound anywhere
    /// else.
    pub(crate) fn has_shared_feedback(&self) -> bool {
        let ranges = self.feedback.ranges.borrow();
        let mut buffers = ranges.iter().filter_map(|range| range.buffer.as_ref());
        buffers.any(|buffer| self.is_elsewhere(buffer))
    }

    /// Reports whether a buffer for texels is bound.
    pub fn has_unpack_buffer(&self) -> bool {
        self.buffers.contains_key(&PIXEL_UNPACK_BUFFER)
    }

    /// Checks how a buffer is said to be used.
    fn is_usage(&mut self, usage: u32) -> bool {
        let is_known = match usage {
            STREAM_DRAW | STATIC_DRAW | DYNAMIC_DRAW => true,
            STREAM_READ | STREAM_COPY | STATIC_READ | STATIC_COPY | DYNAMIC_READ | DYNAMIC_COPY => {
                self.is_modern
            }
            _ => false,
        };
        if !is_known {
            self.fail(INVALID_ENUM, "bufferData: invalid usage");
        }
        is_known
    }

    /// `bufferData` with a size, which fills the buffer with zeros.
    pub fn size_buffer(&mut self, target: u32, size: i64, usage: u32) {
        let Some(buffer) = self.bound_buffer(target) else {
            return;
        };
        if !self.is_usage(usage) {
            return;
        }
        if size < 0 {
            self.fail(INVALID_VALUE, "bufferData: negative size");
            return;
        }
        if size > 1 << 31 {
            self.fail(OUT_OF_MEMORY, "bufferData: the size is too large");
            return;
        }
        buffer.usage.set(usage);
        buffer.change(|bytes| *bytes = vec![0; size as usize]);
    }

    /// `bufferData` with bytes.
    pub fn fill_buffer(&mut self, target: u32, given: &[u8], usage: u32) {
        let Some(buffer) = self.bound_buffer(target) else {
            return;
        };
        if !self.is_usage(usage) {
            return;
        }
        buffer.usage.set(usage);
        buffer.change(|bytes| {
            bytes.clear();
            bytes.extend_from_slice(given);
        });
    }

    /// `bufferSubData`
    pub fn change_buffer(&mut self, target: u32, offset: i64, given: &[u8]) {
        let Some(buffer) = self.bound_buffer(target) else {
            return;
        };
        let start = usize::try_from(offset).ok();
        let end = start.and_then(|start| start.checked_add(given.len()));
        match (start, end) {
            (Some(start), Some(end)) if end <= buffer.size() => {
                buffer.change(|bytes| bytes[start..end].copy_from_slice(given));
            }
            _ => self.fail(INVALID_VALUE, "bufferSubData: the part exceeds the buffer"),
        }
    }

    /// `copyBufferSubData`
    pub fn copy_buffer(&mut self, from: u32, to: u32, start: i64, at: i64, size: i64) {
        let (Some(source), Some(target)) = (self.bound_buffer(from), self.bound_buffer(to)) else {
            return;
        };
        let is_plain = |buffer: &Rc<Buffer>| buffer.purpose.get() == ELEMENT_ARRAY_BUFFER;
        let is_known = |buffer: &Rc<Buffer>| buffer.purpose.get() != 0;
        if is_known(&source) && is_known(&target) && is_plain(&source) != is_plain(&target) {
            let why = "copyBufferSubData: indexes cannot be copied to other buffers";
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let fits = |start: i64, buffer: &Rc<Buffer>| {
            start >= 0
                && size >= 0
                && start
                    .checked_add(size)
                    .is_some_and(|end| end as usize <= buffer.size())
        };
        let is_same = Rc::ptr_eq(&source, &target);
        let overlaps =
            is_same && start < at.saturating_add(size) && at < start.saturating_add(size);
        if !fits(start, &source) || !fits(at, &target) || overlaps {
            self.fail(
                INVALID_VALUE,
                "copyBufferSubData: the part exceeds a buffer",
            );
            return;
        }
        let range = start as usize..(start + size) as usize;
        if is_same {
            target.change(|bytes| bytes.copy_within(range, at as usize));
            return;
        }
        let source = source.bytes.borrow();
        target.change(|bytes| {
            bytes[at as usize..(at + size) as usize].copy_from_slice(&source[range]);
        });
    }

    /// `getBufferSubData`
    pub fn read_buffer_data(&mut self, target: u32, offset: i64, out: &mut [u8]) {
        let Some(buffer) = self.bound_buffer(target) else {
            return;
        };
        let bytes = buffer.bytes.borrow();
        let start = usize::try_from(offset).ok();
        let end = start.and_then(|start| start.checked_add(out.len()));
        match start
            .zip(end)
            .and_then(|(start, end)| bytes.get(start..end))
        {
            Some(own) => out.copy_from_slice(own),
            None => self.fail(
                INVALID_VALUE,
                "getBufferSubData: the part exceeds the buffer",
            ),
        }
    }

    /// `getBufferParameter`
    pub fn buffer_parameter(&mut self, target: u32, name: u32) -> Answer {
        if !self.is_buffer_target(target) {
            self.fail(INVALID_ENUM, "getBufferParameter: invalid target");
            return Answer::Null;
        }
        let found = if target == ELEMENT_ARRAY_BUFFER {
            self.vertices.elements.borrow().clone()
        } else {
            self.buffers.get(&target).cloned()
        };
        let Some(buffer) = found else {
            self.fail(INVALID_OPERATION, "getBufferParameter: no buffer is bound");
            return Answer::Null;
        };
        match name {
            BUFFER_SIZE => Answer::Number(buffer.size() as f64),
            BUFFER_USAGE => match buffer.usage.get() {
                0 => STATIC_DRAW.into(),
                usage => usage.into(),
            },
            _ => {
                self.fail(INVALID_ENUM, "getBufferParameter: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// Checks the number of an attribute.
    fn is_attribute(&mut self, number: u32) -> bool {
        let fits = (number as usize) < ATTRIBUTES;
        if !fits {
            self.fail(INVALID_VALUE, "vertexAttrib: index out of range");
        }
        fits
    }

    /// `enableVertexAttribArray` and `disableVertexAttribArray`
    pub fn set_attribute_on(&mut self, number: u32, is_on: bool) {
        if self.is_attribute(number) {
            self.vertices.pointers.borrow_mut()[number as usize].is_on = is_on;
        }
    }

    /// `vertexAttribDivisor`
    pub fn set_divisor(&mut self, number: u32, divisor: u32) {
        if self.is_attribute(number) {
            self.vertices.pointers.borrow_mut()[number as usize].divisor = divisor;
        }
    }

    /// Sets the value of an attribute without a buffer. `kind` is `FLOAT`,
    /// `INT` or `UNSIGNED_INT`.
    pub fn set_constant(&mut self, number: u32, words: [u32; 4], kind: u32) {
        if self.is_attribute(number) {
            self.constants[number as usize] = Constant { words, kind };
        }
    }

    /// `vertexAttribPointer`, and `vertexAttribIPointer` if numbers stay
    /// `is_whole`.
    #[expect(clippy::too_many_arguments, reason = "WebGL has as many")]
    pub fn set_pointer(
        &mut self,
        number: u32,
        size: i32,
        kind: u32,
        is_fraction: bool,
        is_whole: bool,
        stride: i32,
        offset: i64,
    ) {
        let is_packed = matches!(kind, INT_2_10_10_10_REV | UNSIGNED_INT_2_10_10_10_REV);
        let unit = match kind {
            BYTE | UNSIGNED_BYTE => 1,
            SHORT | UNSIGNED_SHORT => 2,
            FLOAT if !is_whole => 4,
            HALF_FLOAT if self.is_modern && !is_whole => 2,
            INT | UNSIGNED_INT if self.is_modern => 4,
            _ if is_packed && self.is_modern && !is_whole => 4,
            _ => {
                self.fail(INVALID_ENUM, "vertexAttribPointer: invalid type");
                return;
            }
        };
        if !self.is_attribute(number) {
            return;
        }
        if !(1..=4).contains(&size) || !(0..=255).contains(&stride) || offset < 0 {
            self.fail(
                INVALID_VALUE,
                "vertexAttribPointer: invalid size, stride or offset",
            );
            return;
        }
        let buffer = self.buffers.get(&ARRAY_BUFFER).cloned();
        let why = if buffer.is_none() && offset != 0 {
            "vertexAttribPointer: no ARRAY_BUFFER is bound"
        } else if is_packed && size != 4 {
            "vertexAttribPointer: packed types have 4 numbers"
        } else if offset % unit != 0 || i64::from(stride) % unit != 0 {
            "vertexAttribPointer: stride or offset do not fit the type"
        } else {
            let own = &mut self.vertices.pointers.borrow_mut()[number as usize];
            *own = Pointer {
                is_on: own.is_on,
                divisor: own.divisor,
                buffer,
                size: size as u32,
                kind,
                is_fraction,
                is_whole,
                stride: stride as u32,
                offset: offset as u64,
            };
            return;
        };
        self.fail(INVALID_OPERATION, why);
    }

    /// `getVertexAttrib`
    pub fn attribute_parameter(&mut self, number: u32, name: u32) -> Answer {
        if !self.is_attribute(number) {
            return Answer::Null;
        }
        let constant = self.constants[number as usize];
        let pointers = self.vertices.pointers.borrow();
        let own = &pointers[number as usize];
        let has_divisor = self.is_modern || self.has(Extension::InstancedArrays);
        match name {
            VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => match &own.buffer {
                Some(buffer) => Answer::Object(Handle::Buffer(buffer.clone())),
                None => Answer::Null,
            },
            VERTEX_ATTRIB_ARRAY_ENABLED => own.is_on.into(),
            VERTEX_ATTRIB_ARRAY_SIZE => own.size.into(),
            VERTEX_ATTRIB_ARRAY_STRIDE => own.stride.into(),
            VERTEX_ATTRIB_ARRAY_TYPE => own.kind.into(),
            VERTEX_ATTRIB_ARRAY_NORMALIZED => own.is_fraction.into(),
            VERTEX_ATTRIB_ARRAY_INTEGER if self.is_modern => own.is_whole.into(),
            VERTEX_ATTRIB_ARRAY_DIVISOR if has_divisor => own.divisor.into(),
            CURRENT_VERTEX_ATTRIB => match constant.kind {
                INT => Answer::Ints(constant.words.iter().map(|word| *word as i32).collect()),
                UNSIGNED_INT => Answer::Uints(constant.words.to_vec()),
                _ => Answer::Floats(
                    constant
                        .words
                        .iter()
                        .map(|word| f32::from_bits(*word))
                        .collect(),
                ),
            },
            _ => {
                drop(pointers);
                self.fail(INVALID_ENUM, "getVertexAttrib: invalid parameter name");
                Answer::Null
            }
        }
    }

    /// `getVertexAttribOffset`
    pub fn attribute_offset(&mut self, number: u32, name: u32) -> u64 {
        if !self.is_attribute(number) {
            return 0;
        }
        if name != VERTEX_ATTRIB_ARRAY_POINTER {
            self.fail(
                INVALID_ENUM,
                "getVertexAttribOffset: invalid parameter name",
            );
            return 0;
        }
        self.vertices.pointers.borrow()[number as usize].offset
    }
}
