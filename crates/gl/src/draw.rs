//! Draw calls: checks everything they depend on, runs the shader for vertices
//! and hands the shapes over.

use crate::blend::Mixer;
use crate::context::Context;
use crate::crew;
use crate::extension::Extension;
use crate::format::{Kind, half_to_float};
use crate::geometry::{Geometry, Setup, Vertices, shape_count};
use crate::limit;
use crate::names::*;
use crate::object::{ATTRIBUTES, Attachment, IndexRange, Linked, Pointer};
use crate::pass::Target;
use crate::program::shape_of;
use crate::raster::{Draw, Job, Rules, band_count};
use crate::sample::Units;
use crate::shader::{self, LANES, Scratch, Shape, Surroundings, VertexInput, VertexOutput, Word};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How many vertices are worked on before shapes are made of them.
const BATCH: usize = 1 << 16;
/// How many vertices or shapes a thread takes at once.
const PIECE: usize = 1024;
/// The most vertices of a draw call, so that every call ends.
const MOST_VERTICES: usize = 1 << 26;
/// How long a draw call may take.
const LONGEST: Duration = Duration::from_secs(10);
/// How many pixels shapes cover before they are handed over.
const MOST_PIXELS: u64 = 1 << 27;
/// The most memory the vertices of one copy and their shapes may need.
const MOST_ROOM: usize = 1 << 30;
/// How much memory shapes take before they are handed over.
const MOST_SHAPES: usize = 32 << 20;

/// What is drawn.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    /// The kind of shapes.
    pub mode: u32,
    /// The first vertex, or the first byte of the indexes.
    pub first: i64,
    /// How many vertices there are.
    pub count: i32,
    /// The type of the indexes, if there are any.
    pub indexes: Option<u32>,
    /// How often it is drawn, if that was asked for.
    pub copies: Option<i32>,
}

/// The vertices of a draw call.
struct List {
    /// The numbers of vertices to run the shader for, if they do not follow
    /// each other.
    numbers: Option<Vec<u32>>,
    /// The first number.
    first: u32,
    /// How many vertices the shader runs for.
    count: usize,
    /// The places of the corners among those, if they are not in order.
    corners: Option<Vec<u32>>,
    /// The parts of the list that belong together: start and length.
    runs: Vec<(usize, usize)>,
}

impl List {
    /// Returns how many vertices or corners a copy has, whichever are more.
    fn weight(&self) -> usize {
        let corners = self.corners.as_ref().map_or(0, Vec::len);
        self.count.max(corners).max(1)
    }

    /// Reports whether copies of it can be drawn in reasonable time and memory,
    /// with some words for each vertex.
    fn is_bearable(&self, copies: usize, width: usize) -> bool {
        let each = size_of::<crate::geometry::Shape>() + 32 + width * 16;
        let all = self.weight().saturating_mul(copies);
        all <= MOST_VERTICES && self.weight().saturating_mul(each) <= MOST_ROOM
    }
}

/// An attribute with what its buffer holds.
struct Stream<'a> {
    /// Its location.
    location: usize,
    /// How many copies share a value, or 0 if each vertex has its own.
    divisor: u32,
    /// The bytes from a value to the next.
    step: usize,
    /// The bytes of a value.
    length: usize,
    /// How many numbers a value has.
    size: usize,
    /// The type of a number.
    kind: u32,
    /// Whether whole numbers stay what they are.
    is_whole: bool,
    /// Whether whole numbers stand for those up to 1.
    is_fraction: bool,
    /// The bytes from the first value on.
    bytes: &'a [u8],
}

impl<'a> Stream<'a> {
    /// Makes a stream of the bytes of a buffer.
    fn new(location: usize, pointer: &Pointer, bytes: &'a [u8]) -> Stream<'a> {
        Stream {
            location,
            divisor: pointer.divisor,
            step: pointer.step(),
            length: pointer.bytes(),
            size: pointer.size as usize,
            kind: pointer.kind,
            is_whole: pointer.is_whole,
            is_fraction: pointer.is_fraction,
            bytes: bytes.get(pointer.offset as usize..).unwrap_or_default(),
        }
    }

    /// Reads the values for lanes, whose numbers are given.
    fn read(&self, numbers: &[usize], out: &mut [Word; 4]) {
        let row = |number: usize| {
            let start = number * self.step;
            self.bytes.get(start..start + self.length)
        };
        if self.kind == FLOAT {
            for (lane, number) in numbers.iter().enumerate() {
                let Some(row) = row(*number) else { continue };
                for (part, word) in row.as_chunks::<4>().0.iter().enumerate() {
                    out[part][lane] = u32::from_ne_bytes(*word);
                }
            }
            return;
        }
        let (is_whole, is_fraction) = (self.is_whole, self.is_fraction);
        let signed = |value: i32, most: f32| {
            if is_whole {
                value as u32
            } else if is_fraction {
                (value as f32 / most).max(-1.0).to_bits()
            } else {
                (value as f32).to_bits()
            }
        };
        let plain = |value: u32, most: f32| {
            if is_whole {
                value
            } else if is_fraction {
                (value as f32 / most).to_bits()
            } else {
                (value as f32).to_bits()
            }
        };
        for (lane, number) in numbers.iter().enumerate() {
            let Some(row) = row(*number) else { continue };
            let short = |at: usize| u16::from_ne_bytes([row[at * 2], row[at * 2 + 1]]);
            let word = |at: usize| {
                let at = at * 4;
                u32::from_ne_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]])
            };
            for (part, out) in out.iter_mut().enumerate().take(self.size) {
                out[lane] = match self.kind {
                    BYTE => signed((row[part] as i8).into(), 127.0),
                    UNSIGNED_BYTE => plain(row[part].into(), 255.0),
                    SHORT => signed((short(part) as i16).into(), 32767.0),
                    UNSIGNED_SHORT => plain(short(part).into(), 65535.0),
                    HALF_FLOAT => half_to_float(short(part)).to_bits(),
                    INT => signed(word(part) as i32, i32::MAX as f32),
                    UNSIGNED_INT => plain(word(part), u32::MAX as f32),
                    INT_2_10_10_10_REV => {
                        let bits = if part == 3 { 2 } else { 10 };
                        let value = (word(0) << (32 - bits - part as u32 * 10)) as i32;
                        signed(value >> (32 - bits), ((1 << (bits - 1)) - 1) as f32)
                    }
                    _ => {
                        let bits = if part == 3 { 2 } else { 10 };
                        let value = word(0) >> (part * 10) & ((1 << bits) - 1);
                        plain(value, ((1 << bits) - 1) as f32)
                    }
                };
            }
        }
    }
}

/// What the threads that run a vertex shader share.
struct Shading<'a> {
    /// The program.
    program: &'a shader::Program,
    /// What it sees.
    around: Surroundings<'a>,
    /// The attributes from buffers.
    streams: Vec<Stream<'a>>,
    /// The attributes that are the same for all vertices, and room for others.
    constants: Vec<[Word; 4]>,
    /// The vertices.
    list: &'a List,
    /// The first copy.
    copy: usize,
    /// How many words are kept for a vertex.
    width: usize,
}

/// The places vertices are written to.
struct Slots<'a> {
    /// The number of the first one.
    start: usize,
    /// Their places.
    places: &'a mut [[f32; 4]],
    /// The sizes of points.
    sizes: &'a mut [f32],
    /// The words pixels take.
    words: &'a mut [u32],
}

impl Shading<'_> {
    /// Runs the shader for some vertices.
    fn run(&self, scratch: &mut Scratch, input: &mut [[Word; 4]], slots: &mut Slots) {
        let mut out = VertexOutput::default();
        let mut number = [0usize; LANES];
        let mut other = [0usize; LANES];
        let (mut vertex, mut instance) = ([0; LANES], [0; LANES]);
        let count = slots.places.len();
        for start in (0..count).step_by(LANES) {
            let lanes = (count - start).min(LANES);
            for lane in 0..lanes {
                let own = slots.start + start + lane;
                let (copy, at) = (own / self.list.count, own % self.list.count);
                let at = match &self.list.numbers {
                    Some(numbers) => numbers[at],
                    None => self.list.first + at as u32,
                };
                number[lane] = at as usize;
                vertex[lane] = at;
                instance[lane] = (self.copy + copy) as u32;
            }
            for stream in &self.streams {
                let out = &mut input[stream.location];
                match stream.divisor {
                    0 => stream.read(&number[..lanes], out),
                    divisor => {
                        for lane in 0..lanes {
                            other[lane] = (instance[lane] / divisor) as usize;
                        }
                        stream.read(&other[..lanes], out);
                    }
                }
            }
            let given = VertexInput {
                attributes: input,
                vertex: &vertex,
                instance: &instance,
                count: lanes,
            };
            self.program
                .run_vertices(scratch, &self.around, &given, &mut out);
            for lane in 0..lanes {
                let at = start + lane;
                slots.places[at] =
                    [0, 1, 2, 3].map(|part| f32::from_bits(out.position[part][lane]));
                slots.sizes[at] = f32::from_bits(out.size[lane]);
                let words = &mut slots.words[at * self.width..(at + 1) * self.width];
                for (word, own) in words.iter_mut().zip(&out.varyings) {
                    *word = own[lane];
                }
            }
        }
    }

    /// Runs the shader for all vertices, on several threads if there are many.
    fn all(&self, scratch: &mut Scratch, out: &mut Vertices, count: usize) {
        out.width = self.width;
        out.places.resize(count, [0.0; 4]);
        out.sizes.resize(count, 1.0);
        out.words.resize(count * self.width, 0);
        let threads = threads_for(count);
        if threads == 1 {
            let mut slots = Slots {
                start: 0,
                places: &mut out.places,
                sizes: &mut out.sizes,
                words: &mut out.words,
            };
            self.run(scratch, &mut self.constants.clone(), &mut slots);
            return;
        }
        let mut words = out.words.chunks_mut((PIECE * self.width).max(1));
        let pieces = out
            .places
            .chunks_mut(PIECE)
            .zip(out.sizes.chunks_mut(PIECE));
        let pieces = pieces.enumerate().map(|(at, (places, sizes))| Slots {
            start: at * PIECE,
            places,
            sizes,
            words: words.next().unwrap_or_default(),
        });
        let queue = Mutex::new(pieces);
        let work = |scratch: &mut Scratch| {
            let mut input = self.constants.clone();
            loop {
                let next = queue.lock().ok().and_then(|mut queue| queue.next());
                let Some(mut slots) = next else { return };
                self.run(scratch, &mut input, &mut slots);
            }
        };
        let help = || work(&mut self.program.start());
        crew::share(threads - 1, &help, || work(scratch));
    }
}

/// Returns how many threads some vertices or shapes are worth.
fn threads_for(count: usize) -> usize {
    if count < PIECE * 4 {
        return 1;
    }
    (count / (PIECE * 2)).min(crew::processors()).min(12)
}

impl Context {
    /// Draws shapes.
    pub fn draw(&mut self, call: Call) {
        if call.mode > TRIANGLE_FAN {
            self.fail(INVALID_ENUM, "draw: invalid mode");
            return;
        }
        if let Some(kind) = call.indexes {
            let has_long = self.is_modern || self.has(Extension::ElementIndexUint);
            let is_known = match kind {
                UNSIGNED_BYTE | UNSIGNED_SHORT => true,
                UNSIGNED_INT => has_long,
                _ => false,
            };
            if !is_known {
                self.fail(INVALID_ENUM, "drawElements: invalid type");
                return;
            }
        }
        if call.first < 0 || call.count < 0 || call.copies.is_some_and(|copies| copies < 0) {
            self.fail(INVALID_VALUE, "draw: negative offset or count");
            return;
        }
        if call.indexes.is_none() && call.first + i64::from(call.count) - 1 > i64::from(i32::MAX) {
            self.fail(INVALID_OPERATION, "drawArrays: first + count is too large");
            return;
        }
        let program = self.program.as_ref().filter(|own| own.is_linked.get());
        let linked = program.and_then(|own| own.linked.borrow().clone());
        let Some(mut linked) = linked else {
            self.fail(INVALID_OPERATION, "draw: no valid shader program is in use");
            return;
        };
        if let Some(place) = linked.draw_number
            && linked.words.get(place) != Some(&self.draw_number)
            && let Some(own) = Arc::make_mut(&mut linked.words).get_mut(place)
        {
            *own = self.draw_number;
        }
        let Some(target) = self.target() else { return };
        if let Err(why) = self.check(&call, &linked, &target) {
            self.fail(INVALID_OPERATION, why);
            return;
        }
        let copies = call.copies.unwrap_or(1) as usize;
        if copies == 0 {
            return;
        }
        let list = match self.list(&call) {
            Ok(Some(list)) => list,
            Ok(None) => return,
            Err(why) => return self.fail(INVALID_OPERATION, why),
        };
        if let Err(why) = self.check_streams(&linked, &list, copies) {
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if self.is_feeding()
            && let Err(why) = self.check_feedback(&linked, call.count as usize, copies)
        {
            self.fail(INVALID_OPERATION, why);
            return;
        }
        if !list.is_bearable(copies, linked.code.varyings.len()) {
            self.fail(OUT_OF_MEMORY, "draw: there are too many vertices");
            return;
        }
        self.pass.turn_to(&target);
        self.render(&call, &linked, target, &list, copies);
    }

    /// Checks everything that does not depend on vertices.
    fn check(&self, call: &Call, linked: &Linked, target: &Target) -> Result<(), &'static str> {
        if self.is_feeding() {
            if self.has_shared_feedback() {
                return Err("draw: a buffer of the transform feedback is bound elsewhere");
            }
            if self.feedback.mode.get() != Some(call.mode) {
                return Err("draw: the mode is not the one of the transform feedback");
            }
            if call.indexes.is_some() {
                return Err("drawElements: the transform feedback is active");
            }
            let own = self.feedback.program.borrow();
            let is_same = match (&*own, &self.program) {
                (Some(own), Some(current)) => Rc::ptr_eq(own, current),
                _ => false,
            };
            if !is_same {
                return Err("draw: the transform feedback uses another program");
            }
        }
        let [front, back] = &self.stencil;
        let limit = |own: i32| own.clamp(0, 255);
        let differs = front.mask & 255 != back.mask & 255
            || front.writes & 255 != back.writes & 255
            || limit(front.reference) != limit(back.reference);
        if self.on.stencil && target.has_stencil && differs {
            return Err("draw: front and back stencils settings do not match");
        }
        let format = |own: &Option<Attachment>| own.as_ref().and_then(crate::object::format_of);
        for (number, own) in target.colors.iter().enumerate() {
            let Some(format) = format(own) else { continue };
            if self.on.blend[number] && format.is_full_float() && !self.has(Extension::FloatBlend) {
                return Err("draw: mixing numbers of 32 bits needs EXT_float_blend");
            }
            if self.on.discard || self.color_mask[number] == 0 {
                continue;
            }
            let number = number as u32;
            let mut outputs = linked.code.outputs.iter();
            let output = outputs.find(|own| {
                linked.is_spread || (own.location..own.location + own.count).contains(&number)
            });
            let Some(output) = output else {
                return Err("draw: active draw buffers with missing fragment shader outputs");
            };
            let fits = match output.kind {
                shader::Kind::Int(_) => format.kind == Kind::Int,
                shader::Kind::Uint(_) => format.kind == Kind::Uint,
                _ => !format.is_whole(),
            };
            if !fits {
                return Err("draw: a fragment shader output does not fit its buffer");
            }
        }
        for (number, block) in linked.code.blocks.iter().enumerate() {
            let range = &self.blocks[linked.bindings[number] as usize];
            let Some(buffer) = &range.buffer else {
                return Err("draw: a uniform block is not backed by a buffer");
            };
            if range.length() < block.size as usize {
                return Err("draw: the buffer of a uniform block is too small");
            }
            if self.is_fed(buffer) {
                return Err("draw: a buffer is read and written at once");
            }
        }
        let mut kinds: HashMap<u32, shader::Kind> = HashMap::new();
        for (unit, kind) in sampler_units(linked) {
            if *kinds.entry(unit).or_insert(kind) != kind {
                return Err("draw: two samplers of different types use the same texture unit");
            }
            let shader::Kind::Sampler(shape, numbers) = kind else {
                continue;
            };
            let (unit, place) = (unit as usize, place_of(shape));
            if !self.fits_sampler(unit, place, numbers) {
                return Err("draw: the texture format does not fit the sampler type");
            }
            if self.is_looped(unit, place) {
                return Err("draw: a texture is read and written at once");
            }
        }
        Ok(())
    }

    /// Reports whether a texture that shaders look up is drawn on, even if no
    /// output goes there.
    fn is_looped(&self, unit: usize, place: usize) -> bool {
        let Some(frame) = &self.draws_on else {
            return false;
        };
        let images = frame.images.borrow();
        let deep = [&images.depth, &images.stencil, &images.both];
        let mut all = images.colors.iter().chain(deep).flatten();
        all.any(|own| self.sees(unit, place, own)) && self.unit(unit, place).is_some()
    }

    /// Works out which vertices are drawn. Returns nothing if there are none.
    fn list(&self, call: &Call) -> Result<Option<List>, &'static str> {
        let count = call.count as usize;
        let Some(kind) = call.indexes else {
            if count == 0 {
                return Ok(None);
            }
            return Ok(Some(List {
                numbers: None,
                first: call.first as u32,
                count,
                corners: None,
                runs: vec![(0, count)],
            }));
        };
        let elements = self.vertices.elements.borrow();
        let Some(buffer) = &*elements else {
            return Err("drawElements: no ELEMENT_ARRAY_BUFFER is bound");
        };
        let unit = match kind {
            UNSIGNED_BYTE => 1,
            UNSIGNED_SHORT => 2,
            _ => 4,
        };
        let start = call.first as usize;
        if !start.is_multiple_of(unit) {
            return Err("drawElements: the offset does not fit the type");
        }
        if count == 0 {
            return Ok(None);
        }
        let bytes = buffer.bytes.borrow();
        let end = start.checked_add(count * unit);
        let Some(bytes) = end.and_then(|end| bytes.get(start..end)) else {
            return Err("drawElements: the buffer is too small");
        };
        let index = |at: usize| -> u32 {
            match unit {
                1 => bytes[at].into(),
                2 => u16::from_ne_bytes([bytes[at * 2], bytes[at * 2 + 1]]).into(),
                _ => {
                    let own = &bytes[at * 4..at * 4 + 4];
                    u32::from_ne_bytes([own[0], own[1], own[2], own[3]])
                }
            }
        };
        let stop = u32::MAX >> (32 - unit * 8);
        let restarts = self.is_modern;
        let range: IndexRange = (kind, start, count, restarts);
        let known = buffer
            .ranges
            .borrow()
            .iter()
            .find(|own| own.0 == range)
            .map(|own| own.1);
        let limits = known.unwrap_or_else(|| {
            let (mut low, mut high) = (u32::MAX, 0);
            for at in 0..count {
                let own = index(at);
                if !(restarts && own == stop) {
                    (low, high) = (low.min(own), high.max(own));
                }
            }
            let limits = (low <= high).then_some([low, high]);
            let mut ranges = buffer.ranges.borrow_mut();
            if ranges.len() > 64 {
                ranges.clear();
            }
            ranges.push((range, limits));
            limits
        });
        let Some([low, high]) = limits else {
            return Ok(None);
        };
        let span = (high - low) as usize + 1;
        let mut corners = Vec::with_capacity(count);
        let mut runs = Vec::new();
        let mut begin = 0;
        let mut numbers = None;
        if span > count * 3 + 64 {
            let mut places: HashMap<u32, u32> = HashMap::with_capacity(count);
            let mut list = Vec::new();
            for at in 0..count {
                let own = index(at);
                if restarts && own == stop {
                    runs.push((begin, corners.len() - begin));
                    begin = corners.len();
                    continue;
                }
                corners.push(*places.entry(own).or_insert_with(|| {
                    list.push(own);
                    list.len() as u32 - 1
                }));
            }
            numbers = Some(list);
        } else {
            for at in 0..count {
                let own = index(at);
                if restarts && own == stop {
                    runs.push((begin, corners.len() - begin));
                    begin = corners.len();
                    continue;
                }
                corners.push(own - low);
            }
        }
        runs.push((begin, corners.len() - begin));
        Ok(Some(List {
            first: low,
            count: numbers.as_ref().map_or(span, Vec::len),
            numbers,
            corners: Some(corners),
            runs,
        }))
    }

    /// Checks the buffers attributes come from.
    fn check_streams(
        &self,
        linked: &Linked,
        list: &List,
        copies: usize,
    ) -> Result<(), &'static str> {
        let pointers = self.vertices.pointers.borrow();
        if pointers.iter().any(|own| own.is_on && own.buffer.is_none()) {
            return Err("draw: an attribute array is enabled but has no buffer");
        }
        let last = match &list.numbers {
            Some(numbers) => numbers.iter().copied().max().unwrap_or(0) as usize,
            None => list.first as usize + list.count - 1,
        };
        let mut has_plain = false;
        let mut has_any = false;
        for (location, kind) in locations(linked) {
            let own = &pointers[location];
            let wanted = match kind {
                shader::Kind::Int(_) => INT,
                shader::Kind::Uint(_) => UNSIGNED_INT,
                _ => FLOAT,
            };
            let given = match own.kind {
                _ if !own.is_on => self.constants[location].kind,
                _ if !own.is_whole => FLOAT,
                BYTE | SHORT | INT => INT,
                _ => UNSIGNED_INT,
            };
            if wanted != given {
                return Err("draw: an attribute does not have the type the shader wants");
            }
            has_any = true;
            has_plain |= !own.is_on || own.divisor == 0;
            let Some(buffer) = own.buffer.as_ref().filter(|_| own.is_on) else {
                continue;
            };
            let last = match own.divisor {
                0 => last,
                divisor => (copies - 1) / divisor as usize,
            };
            let end = last
                .checked_mul(own.step())
                .and_then(|end| end.checked_add(own.bytes() + own.offset as usize));
            if end.is_none_or(|end| end > buffer.size()) {
                return Err("draw: a vertex buffer is not big enough for the draw call");
            }
            if self.is_fed(buffer) {
                return Err("draw: a buffer is read and written at once");
            }
        }
        if !self.is_modern && has_any && !has_plain {
            return Err("draw: at least one enabled attribute must have a divisor of 0");
        }
        Ok(())
    }

    /// Checks that all outputs of vertices can be written.
    fn check_feedback(
        &self,
        linked: &Linked,
        count: usize,
        copies: usize,
    ) -> Result<(), &'static str> {
        let count = self.fed_count(count) * copies;
        let end = self.feedback.written.get().saturating_add(count);
        let ranges = self.feedback.ranges.borrow();
        for (number, bytes) in strides(linked).into_iter().enumerate() {
            if end.saturating_mul(bytes) > ranges[number].length() {
                return Err("draw: a transform feedback buffer is too small");
            }
        }
        Ok(())
    }

    /// Returns how many vertices of a list make up whole shapes.
    fn fed_count(&self, count: usize) -> usize {
        let step = match self.feedback.mode.get() {
            Some(LINES) => 2,
            Some(TRIANGLES) => 3,
            _ => 1,
        };
        count / step * step
    }

    /// Runs the vertex shader and hands the shapes over.
    fn render(&mut self, call: &Call, linked: &Linked, target: Target, list: &List, copies: usize) {
        let mut units = Units::default();
        for (unit, kind) in sampler_units(linked) {
            let shader::Kind::Sampler(shape, _) = kind else {
                continue;
            };
            let unit = unit as usize;
            if units.0.len() <= unit {
                units.0.resize(unit + 1, None);
            }
            if units.0[unit].is_none() {
                units.0[unit] = self.unit(unit, place_of(shape));
            }
        }
        let units = Arc::new(units);
        let blocks: Vec<Arc<Vec<u8>>> = linked
            .code
            .blocks
            .iter()
            .zip(&linked.bindings)
            .map(|(block, binding)| {
                let range = &self.blocks[*binding as usize];
                let buffer = range.buffer.as_ref().map(|buffer| buffer.bytes.borrow());
                let end = range.offset + block.size as usize;
                let bytes = buffer
                    .as_ref()
                    .and_then(|bytes| bytes.get(range.offset..end));
                Arc::new(bytes.unwrap_or_default().to_vec())
            })
            .collect();
        let [near, far] = self.depth_range;
        let depth_range = [near, far, far - near];
        let is_feeding = self.is_feeding();
        let width = if is_feeding {
            let ends = linked.code.captured.iter().map(|own| {
                let (columns, rows) = shape_of(own.kind);
                own.first as usize + usize::from(columns) * usize::from(rows) * own.count as usize
            });
            ends.max().unwrap_or(0).max(linked.code.varyings.len())
        } else {
            linked.code.varyings.len()
        };
        let slices: Vec<&[u8]> = blocks.iter().map(|block| &block[..]).collect();
        let array = self.vertices.clone();
        let pointers = array.pointers.borrow();
        let mut constants = vec![[[0; LANES]; 4]; ATTRIBUTES];
        let mut held = Vec::new();
        for (location, _) in locations(linked) {
            let own = &pointers[location];
            match &own.buffer {
                Some(buffer) if own.is_on => {
                    held.push((location, own, buffer.bytes.borrow()));
                    constants[location][3] =
                        [if own.is_whole { 1 } else { crate::format::ONE }; LANES];
                }
                _ => {
                    let words = self.constants[location].words;
                    constants[location] = words.map(|word| [word; LANES]);
                }
            }
        }
        let area = self.area(&target);
        let view = self.viewport.map(f64::from);
        let mut inner = area;
        if call.mode != POINTS {
            let [x, y, width, height] = self.viewport;
            inner = [
                area[0].max(x),
                area[1].max(y),
                area[2].min(x.saturating_add(width)),
                area[3].min(y.saturating_add(height)),
            ];
        }
        let deep = target.deep.as_ref().and_then(crate::object::format_of);
        let is_left_front = self.front_face == CCW;
        let culls = |face: u32| {
            self.on.cull && (self.cull_face == face || self.cull_face == FRONT_AND_BACK)
        };
        let setup = Setup {
            view: [
                view[0].clamp(-65536.0, 65536.0),
                view[1].clamp(-65536.0, 65536.0),
                view[2],
                view[3],
            ],
            depths: self.depth_range.map(f64::from),
            rows: [inner[1], inner[3]],
            is_left_front,
            culls: [culls(FRONT), culls(BACK)],
            offset: if self.on.offset {
                self.polygon_offset.map(f64::from)
            } else {
                [0.0; 2]
            },
            step: match deep.map(|format| format.depth) {
                Some(32) => None,
                Some(16) => Some(1.0 / 65536.0),
                _ => Some(1.0 / 16_777_216.0),
            },
            blends: &linked.code.varyings,
        };
        let is_drawn = !self.on.discard && inner[0] < inner[2] && inner[1] < inner[3];
        let mut scratch = match self.scratch.take() {
            Some((program, mut scratch)) if Arc::ptr_eq(&program, &linked.code) => {
                scratch.renew();
                scratch
            }
            _ => linked.code.start(),
        };
        let counter = self.queries.get(&ANY_SAMPLES_PASSED);
        let counter: Option<Arc<AtomicU64>> = counter.map(|own| own.counter.borrow().clone());
        let rules = self.rules(&target);
        let job = |geometry: Vec<Geometry>| {
            Job::Draw(Box::new(Draw {
                program: linked.code.clone(),
                words: linked.words.clone(),
                units: linked.units.clone(),
                blocks: blocks.clone(),
                textures: units.clone(),
                depth_range,
                rules: rules.clone(),
                geometry,
                counter: counter.clone(),
                area: inner,
            }))
        };
        let begin = Instant::now();
        let mut geometry: Vec<Geometry> = Vec::new();
        let mut vertices = std::mem::take(&mut self.room);
        let batch = (BATCH / list.weight()).max(1);
        for copy in (0..copies).step_by(batch) {
            let own = batch.min(copies - copy);
            let shading = Shading {
                program: &linked.code,
                around: Surroundings {
                    words: &linked.words,
                    units: &linked.units,
                    blocks: &slices,
                    textures: &*units,
                    depth_range,
                },
                streams: held
                    .iter()
                    .map(|(location, pointer, bytes)| Stream::new(*location, pointer, bytes))
                    .collect(),
                constants: constants.clone(),
                list,
                copy,
                width,
            };
            shading.all(&mut scratch, &mut vertices, own * list.count);
            if is_feeding {
                self.feed(linked, &vertices, call.count as usize, own);
            }
            if is_drawn {
                assemble(
                    &mut geometry,
                    &setup,
                    &vertices,
                    call.mode,
                    list,
                    own,
                    target.size[1],
                );
                geometry.retain(|own| !own.shapes.is_empty());
                let pixels: u64 = geometry.iter().map(|own| own.cost).sum();
                let size: usize = geometry.iter().map(Geometry::size).sum();
                if size > MOST_SHAPES || pixels > MOST_PIXELS {
                    let given = std::mem::take(&mut geometry);
                    self.pass.add(target.clone(), job(given));
                }
            }
            if begin.elapsed() > LONGEST {
                self.fail(OUT_OF_MEMORY, "draw: it takes too long");
                break;
            }
        }
        drop(held);
        if vertices.places.capacity() <= BATCH * 16 {
            self.room = vertices;
        }
        self.scratch = Some((linked.code.clone(), scratch));
        if geometry.is_empty() {
            return;
        }
        let job = job(geometry);
        self.pass.add(target, job);
    }

    /// Returns what happens to pixels besides their shader.
    fn rules(&self, target: &Target) -> Arc<Rules> {
        let is_sampled = target.samples > 1;
        let has_depth = self.on.depth && target.has_depth;
        let mixer = |number: usize| {
            let format = target.colors[number]
                .as_ref()
                .and_then(crate::object::format_of);
            let is_whole = format.is_some_and(crate::format::Format::is_whole);
            let own = self.blending[number];
            let is_on = self.on.blend[number] && !is_whole && own != Default::default();
            Mixer {
                mask: self.color_mask[number],
                blending: is_on.then_some(own),
                constant: match format {
                    Some(format) if format.kind == Kind::Float => self.blend_color,
                    _ => self.blend_color.map(|part| limit(part, 0.0, 1.0)),
                },
                dithers: self.on.dither,
            }
        };
        Arc::new(Rules {
            depth: has_depth.then_some(self.depth_func),
            writes_depth: has_depth && self.depth_mask,
            stencil: (self.on.stencil && target.has_stencil).then_some(self.stencil),
            mixers: (0..target.colors.len()).map(mixer).collect(),
            is_alpha_spread: self.on.alpha_coverage && is_sampled,
            coverage: (self.on.coverage && is_sampled).then_some(self.coverage),
        })
    }

    /// Writes outputs of vertices to buffers.
    fn feed(&mut self, linked: &Linked, vertices: &Vertices, length: usize, copies: usize) {
        let count = self.fed_count(length);
        let feedback = self.feedback.clone();
        let start = feedback.written.get();
        let ranges = feedback.ranges.borrow();
        let strides = strides(linked);
        let mut offset = 0;
        for (number, own) in linked.code.captured.iter().enumerate() {
            let (columns, rows) = shape_of(own.kind);
            let words = usize::from(columns) * usize::from(rows) * own.count as usize;
            let at = if linked.is_together { 0 } else { number };
            let range = &ranges[at];
            let Some(buffer) = &range.buffer else {
                continue;
            };
            buffer.change(|bytes| {
                for copy in 0..copies {
                    for vertex in 0..count {
                        let from = (copy * length + vertex) * vertices.width + own.first as usize;
                        let to =
                            range.offset + (start + copy * count + vertex) * strides[at] + offset;
                        let Some(out) = bytes.get_mut(to..to + words * 4) else {
                            return;
                        };
                        let from = &vertices.words[from..from + words];
                        for (out, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(from) {
                            *out = word.to_ne_bytes();
                        }
                    }
                }
            });
            if linked.is_together {
                offset += words * 4;
            }
        }
        let written = count * copies;
        feedback.written.set(start + written);
        if let Some(query) = self.queries.get(&TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN) {
            let step = match feedback.mode.get() {
                Some(LINES) => 2,
                Some(TRIANGLES) => 3,
                _ => 1,
            };
            query
                .shapes
                .set(query.shapes.get() + (written / step) as u64);
        }
    }
}

/// Makes shapes of vertices, on several threads if there are many.
fn assemble(
    made: &mut Vec<Geometry>,
    setup: &Setup,
    vertices: &Vertices,
    mode: u32,
    list: &List,
    copies: usize,
    height: u32,
) {
    let mut starts = Vec::with_capacity(list.runs.len() + 1);
    let mut total = 0;
    for (_, length) in &list.runs {
        starts.push(total);
        total += shape_count(mode, *length);
    }
    let bands = band_count(height);
    let make = |range: std::ops::Range<usize>| {
        let mut geometry = Geometry::default();
        for number in range {
            let (copy, number) = (number / total, number % total);
            let run = starts.partition_point(|start| *start <= number) - 1;
            let (begin, length) = list.runs[run];
            let vertex = |at: usize| {
                let at = begin + at;
                let own = list
                    .corners
                    .as_ref()
                    .map_or(at, |corners| corners[at] as usize);
                copy * list.count + own
            };
            setup.shape(
                &mut geometry,
                vertices,
                mode,
                number - starts[run],
                length,
                vertex,
            );
        }
        geometry.sort(bands);
        geometry
    };
    let count = total * copies;
    let threads = threads_for(count);
    if threads == 1 {
        if count > 0 {
            made.push(make(0..count));
        }
        return;
    }
    let piece = count.div_ceil(threads * 2);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let parts = Mutex::new(Vec::new());
    let work = || {
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            if at * piece >= count {
                return;
            }
            let own = make(at * piece..count.min((at + 1) * piece));
            if let Ok(mut parts) = parts.lock() {
                parts.push((at, own));
            }
        }
    };
    crew::share(threads - 1, &work, work);
    let mut parts = parts.into_inner().unwrap_or_default();
    parts.sort_by_key(|(at, _)| *at);
    made.extend(parts.into_iter().map(|(_, geometry)| geometry));
}

/// Returns the bytes from a vertex to the next in each buffer outputs are
/// written to.
fn strides(linked: &Linked) -> Vec<usize> {
    let own = linked.code.captured.iter().map(|own| {
        let (columns, rows) = shape_of(own.kind);
        usize::from(columns) * usize::from(rows) * own.count as usize * 4
    });
    if linked.is_together {
        vec![own.sum()]
    } else {
        own.collect()
    }
}

/// Returns the locations a program takes attributes from, with their types.
fn locations(linked: &Linked) -> impl Iterator<Item = (usize, shader::Kind)> {
    let own = linked.code.attributes.iter();
    let own = own.filter(|own| (own.location as usize) < ATTRIBUTES);
    own.flat_map(|own| {
        let columns = match own.kind {
            shader::Kind::Matrix(columns, _) => u32::from(columns),
            _ => 1,
        };
        let last = (own.location + columns).min(ATTRIBUTES as u32);
        (own.location..last).map(|at| (at as usize, own.kind))
    })
}

/// Returns the texture units a program uses, with the types of the samplers.
fn sampler_units(linked: &Linked) -> impl Iterator<Item = (u32, shader::Kind)> {
    let own = linked.code.uniforms.iter();
    let own = own.filter(|own| matches!(own.kind, shader::Kind::Sampler(..)));
    own.flat_map(|own| {
        let range = own.offset as usize..(own.offset + own.count) as usize;
        let units = linked.units.get(range).unwrap_or_default();
        units.iter().map(|unit| (*unit, own.kind))
    })
}

/// Returns the place of a shape in [`crate::context::Bound::textures`].
fn place_of(shape: Shape) -> usize {
    match shape {
        Shape::Plane => 0,
        Shape::Cube => 1,
        Shape::Solid => 2,
        Shape::Stack => 3,
    }
}
