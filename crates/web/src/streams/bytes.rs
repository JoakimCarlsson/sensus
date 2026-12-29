//! The controller for streams of bytes, which can be read into memory of the
//! reader.

use super::held;
use super::readable::{Outcome, Request, Source, State, close, fail, reader, stream};
use crate::bind::{Class, call};
use crate::idl::Interface;
use crate::object::data;
use crate::web::Web;
use gc::{List, Marker, Trace};
use js::DataViewData;
use js::buffer::{BufferData, Element, ViewData};
use js::object::{Obj, Object};
use js::value::{Kind, Result, Value};
use js::vm::{ErrorKind, Proto};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// Some bytes of a buffer.
#[derive(Clone, Copy)]
struct Piece {
    /// The buffer.
    buffer: Obj,
    /// The first byte.
    start: usize,
    /// The number of bytes.
    count: usize,
}

/// Memory that is to be filled.
#[derive(Clone, Copy)]
struct Space {
    /// The buffer.
    buffer: Obj,
    /// The length of the whole buffer.
    whole: usize,
    /// The first byte to fill.
    start: usize,
    /// The number of bytes to fill at most.
    count: usize,
    /// How many are filled.
    filled: usize,
    /// How many must be filled.
    least: usize,
    /// The type of the elements, or nothing for a data view.
    element: Option<Element>,
    /// Whether a reader waits for this very memory, or nothing if there is no
    /// reader anymore.
    fills: Option<bool>,
}

unsafe impl Trace for Space {
    fn trace(&self, marker: &mut Marker) {
        self.buffer.trace(marker);
    }
}

impl Space {
    /// Returns the number of bytes of an element.
    fn unit(&self) -> usize {
        self.element.map_or(1, Element::size)
    }
}

/// The data of a controller for bytes.
pub struct ByteController {
    /// The stream.
    pub stream: Obj,
    /// What waits to be read.
    queue: RefCell<VecDeque<Piece>>,
    /// How many bytes that are.
    total: Cell<usize>,
    /// Memory that is to be filled.
    spaces: RefCell<VecDeque<Space>>,
    /// The object through which the source fills the first of it.
    request: Cell<Option<Obj>>,
    /// Whether the source is ready.
    is_started: Cell<bool>,
    /// Whether the stream ends after what waits.
    is_closing: Cell<bool>,
    /// Whether the source must be asked again.
    pulls_again: Cell<bool>,
    /// Whether the source was asked and did not answer.
    is_pulling: Cell<bool>,
    /// How much may wait.
    high: f64,
    /// How much memory is made for readers that give none.
    auto: Option<usize>,
    /// The source.
    source: Cell<Source>,
}

unsafe impl Trace for ByteController {
    fn trace(&self, marker: &mut Marker) {
        self.stream.trace(marker);
        for piece in &*self.queue.borrow() {
            piece.buffer.trace(marker);
        }
        for space in &*self.spaces.borrow() {
            space.trace(marker);
        }
        self.request.trace(marker);
        self.source.get().trace(marker);
    }
}

/// The data of the object through which a source fills memory.
struct FillRequest {
    /// The controller, until the memory was filled.
    controller: Cell<Option<Obj>>,
    /// The memory.
    view: Cell<Value>,
}

unsafe impl Trace for FillRequest {
    fn trace(&self, marker: &mut Marker) {
        self.controller.trace(marker);
        self.view.trace(marker);
    }
}

/// Returns the data of a controller.
pub fn controller(object: &Obj) -> &ByteController {
    data::<ByteController>(object).expect("the object is a controller for bytes")
}

/// Returns the data of a buffer.
fn buffer(object: &Obj) -> &BufferData {
    object.data::<BufferData>().expect("the object is a buffer")
}

/// Moves the memory of a buffer to a new one.
///
/// # Errors
///
/// Fails if the memory cannot be moved.
fn transfer(web: &Web, object: Obj) -> Result<Obj> {
    let old = buffer(&object);
    if old.is_immutable || old.is_shared {
        return Err(web.fail(ErrorKind::Type, "The buffer cannot be transferred"));
    }
    let Some(block) = old.block.borrow_mut().take() else {
        return Err(web.fail(ErrorKind::Type, "The buffer is detached"));
    };
    Ok(web.buffer_from(web.proto(Proto::ArrayBuffer), block, old.max, false))
}

/// Copies bytes from one buffer to another. Both places must be inside.
fn copy(from: Obj, start: usize, to: Obj, at: usize, count: usize) {
    let (from, to) = (buffer(&from), buffer(&to));
    assert!(start + count <= from.len() && at + count <= to.len());
    unsafe {
        let (from, to) = (from.start().add(start), to.start().add(at));
        to.copy_from(from, count);
    }
}

/// Makes a view of a buffer.
fn new_view(
    web: &Web,
    element: Option<Element>,
    buffer: Obj,
    offset: usize,
    bytes: usize,
) -> Value {
    let kind = element.unwrap_or(Element::Uint8);
    let view = ViewData {
        buffer,
        element: kind,
        offset,
        fixed: Some(bytes / kind.size()),
    };
    if element.is_some() {
        return web.new_typed(kind, view, None).into();
    }
    let shape = web.root_shape(Some(web.proto(Proto::DataView)));
    Object::with(web, Kind::Object, shape, DataViewData(view)).into()
}

/// Returns the type of the elements of a view, or nothing for a data view.
fn element_of(view: Value) -> Option<Element> {
    let object = view.as_object()?;
    object.data::<ViewData>().map(|view| view.element)
}

impl ByteController {
    /// Lets go of the source.
    fn forget(&self) {
        self.source.set(Source::Gone);
    }

    /// Reports whether more can come.
    fn is_open(&self) -> bool {
        !self.is_closing.get() && stream(&self.stream).state.get() == State::Readable
    }

    /// Returns how much may still come before too much waits, or nothing if the
    /// stream failed.
    fn space(&self) -> Option<f64> {
        match stream(&self.stream).state.get() {
            State::Errored => None,
            State::Closed => Some(0.0),
            State::Readable => Some(self.high - self.total.get() as f64),
        }
    }

    /// Forgets what waits.
    fn clear(&self) {
        self.queue.borrow_mut().clear();
        self.total.set(0);
    }

    /// Takes the object away through which the source fills memory.
    fn revoke(&self) {
        if let Some(object) = self.request.take()
            && let Some(request) = data::<FillRequest>(&object)
        {
            request.controller.set(None);
            request.view.set(Value::NULL);
        }
    }

    /// Adds bytes that wait.
    fn push(&self, piece: Piece) {
        self.queue.borrow_mut().push_back(piece);
        self.total.set(self.total.get() + piece.count);
    }

    /// Returns the memory that is to be filled first.
    fn first(&self) -> Option<Space> {
        self.spaces.borrow().front().copied()
    }

    /// Changes the memory that is to be filled first.
    fn change_first(&self, change: impl FnOnce(&mut Space)) {
        if let Some(space) = self.spaces.borrow_mut().front_mut() {
            change(space);
        }
    }

    /// Fills memory with what waits. Returns whether that is enough.
    fn fill(&self, space: &mut Space) -> bool {
        let most = self.total.get().min(space.count - space.filled);
        let filled = space.filled + most;
        let whole = filled - filled % space.unit();
        let is_enough = whole >= space.least;
        let mut left = if is_enough {
            whole - space.filled
        } else {
            most
        };
        let mut queue = self.queue.borrow_mut();
        while left > 0
            && let Some(piece) = queue.front_mut()
        {
            let count = left.min(piece.count);
            let at = space.start + space.filled;
            copy(piece.buffer, piece.start, space.buffer, at, count);
            piece.start += count;
            piece.count -= count;
            if piece.count == 0 {
                queue.pop_front();
            }
            self.total.set(self.total.get() - count);
            space.filled += count;
            left -= count;
        }
        is_enough
    }

    /// Fills memory of readers with what waits. Returns what is full.
    fn fill_all<'w>(&self, web: &'w Web) -> List<'w, Space> {
        let mut full = List::new(&web.heap);
        while self.total.get() > 0
            && let Some(mut space) = self.first()
        {
            let is_enough = self.fill(&mut space);
            self.change_first(|first| *first = space);
            if is_enough {
                self.spaces.borrow_mut().pop_front();
                full.push(space);
            }
        }
        full
    }
}

/// Asks the source for more if more is wanted.
fn pull(web: &Web, object: Obj) {
    let own = controller(&object);
    let stream = stream(&own.stream);
    let is_waited_for = stream.waiting(false) > 0 || stream.waiting(true) > 0;
    let has_space = own.space().is_some_and(|space| space > 0.0);
    if !own.is_open() || !own.is_started.get() || !(is_waited_for || has_space) {
        return;
    }
    if own.is_pulling.replace(true) {
        own.pulls_again.set(true);
        return;
    }
    let result = own.source.get().pull(web, object);
    web.when_settled(result, held([object.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        match result {
            Ok(_) => {
                controller(&object).is_pulling.set(false);
                if controller(&object).pulls_again.replace(false) {
                    pull(web, object);
                }
            }
            Err(error) => fail_from_source(web, object, error),
        }
    });
}

/// Lets a stream fail because its source did.
pub fn fail_from_source(web: &Web, object: Obj, error: Value) {
    let own = controller(&object);
    if stream(&own.stream).state.get() != State::Readable {
        return;
    }
    own.revoke();
    own.spaces.borrow_mut().clear();
    own.clear();
    own.forget();
    fail(web, own.stream, error);
}

/// Tells the source that nobody wants more.
pub fn cancel(web: &Web, object: Obj, reason: Value) -> Obj {
    let own = controller(&object);
    own.revoke();
    own.spaces.borrow_mut().clear();
    own.clear();
    let result = own.source.get().cancel(web, reason);
    own.forget();
    result
}

/// Notes that the reader is gone.
pub fn release(object: Obj) {
    let mut spaces = controller(&object).spaces.borrow_mut();
    spaces.truncate(1);
    if let Some(first) = spaces.front_mut() {
        first.fills = None;
    }
}

/// Ends the stream or asks for more after something was read.
fn after_read(web: &Web, object: Obj) {
    let own = controller(&object);
    if own.total.get() == 0 && own.is_closing.get() {
        own.forget();
        close(web, own.stream);
    } else {
        pull(web, object);
    }
}

/// Hands filled memory to the one who waits longest.
fn hand_over(web: &Web, own: &ByteController, space: Space) {
    let stream = stream(&own.stream);
    let is_over = stream.state.get() == State::Closed;
    let view = show(web, space);
    stream.serve(
        web,
        if is_over {
            Outcome::Close(view)
        } else {
            Outcome::Chunk(view)
        },
    );
}

/// Returns the filled part of memory as a view of a new buffer.
fn show(web: &Web, space: Space) -> Value {
    let buffer = transfer(web, space.buffer).unwrap_or(space.buffer);
    new_view(web, space.element, buffer, space.start, space.filled)
}

/// Hands bytes that wait to a request for a chunk.
fn serve_from_queue(web: &Web, object: Obj, request: Request) {
    let own = controller(&object);
    let Some(piece) = own.queue.borrow_mut().pop_front() else {
        return;
    };
    own.total.set(own.total.get() - piece.count);
    after_read(web, object);
    let view = new_view(
        web,
        Some(Element::Uint8),
        piece.buffer,
        piece.start,
        piece.count,
    );
    request.settle(web, Outcome::Chunk(view));
}

/// Lets somebody wait for the next chunk.
pub fn read(web: &Web, object: Obj, request: Request) {
    let own = controller(&object);
    if own.total.get() > 0 {
        return serve_from_queue(web, object, request);
    }
    if let Some(count) = own.auto {
        let buffer = match web.new_buffer(count) {
            Ok(buffer) => buffer,
            Err(_) => {
                let error = web.take_exception();
                return request.settle(web, Outcome::Error(error));
            }
        };
        own.spaces.borrow_mut().push_back(Space {
            buffer,
            whole: count,
            start: 0,
            count,
            filled: 0,
            least: 1,
            element: Some(Element::Uint8),
            fills: Some(false),
        });
    }
    stream(&own.stream).wait(request);
    pull(web, object);
}

/// Copies bytes and adds them. The stream fails if there is no memory.
fn push_copy(web: &Web, object: Obj, piece: Piece) -> Result<()> {
    let own = controller(&object);
    let copied = web.new_buffer(piece.count);
    let Ok(copied) = copied else {
        let error = web.take_exception();
        fail_from_source(web, object, error);
        return Err(web.throw(error));
    };
    copy(piece.buffer, piece.start, copied, 0, piece.count);
    own.push(Piece {
        buffer: copied,
        start: 0,
        count: piece.count,
    });
    Ok(())
}

/// Adds the filled part of memory whose reader is gone to what waits.
fn keep_filled(web: &Web, object: Obj, space: Space) -> Result<()> {
    if space.filled > 0 {
        let piece = Piece {
            buffer: space.buffer,
            start: space.start,
            count: space.filled,
        };
        push_copy(web, object, piece)?;
    }
    controller(&object).spaces.borrow_mut().pop_front();
    Ok(())
}

/// Adds a view of bytes.
///
/// # Errors
///
/// Fails if the memory cannot be moved.
pub fn enqueue(web: &Web, object: Obj, chunk: Value) -> Result<()> {
    let own = controller(&object);
    if !own.is_open() {
        return Ok(());
    }
    let Some((given, start, count)) = web.bytes_of(chunk) else {
        return Err(web.fail(ErrorKind::Type, "The chunk is not a view"));
    };
    let piece = Piece {
        buffer: transfer(web, given)?,
        start,
        count,
    };
    if let Some(first) = own.first() {
        if buffer(&first.buffer).is_detached() {
            let message = "The memory of the request is detached";
            return Err(web.fail(ErrorKind::Type, message));
        }
        own.revoke();
        let moved = transfer(web, first.buffer)?;
        own.change_first(|first| first.buffer = moved);
        if first.fills.is_none() {
            let first = own.first().unwrap_or(first);
            keep_filled(web, object, first)?;
        }
    }
    let stream = stream(&own.stream);
    if stream.has_reader(false) {
        while own.total.get() > 0 && stream.waiting(false) > 0 {
            let waiting = stream.reader.get();
            let request =
                waiting.and_then(|waiting| reader(&waiting).requests.borrow_mut().pop_front());
            if let Some(request) = request {
                serve_from_queue(web, object, request);
            }
        }
        if stream.waiting(false) == 0 {
            own.push(piece);
        } else {
            own.spaces.borrow_mut().pop_front();
            let view = new_view(web, Some(Element::Uint8), piece.buffer, start, count);
            stream.serve(web, Outcome::Chunk(view));
        }
    } else {
        own.push(piece);
        if stream.has_reader(true) {
            for space in own.fill_all(web).iter() {
                hand_over(web, own, *space);
            }
        }
    }
    pull(web, object);
    Ok(())
}

/// Ends the stream once everything was read.
///
/// # Errors
///
/// Fails if a reader has only a part of an element.
pub fn close_from_source(web: &Web, object: Obj) -> Result<()> {
    let own = controller(&object);
    if !own.is_open() {
        return Ok(());
    }
    if own.total.get() > 0 {
        own.is_closing.set(true);
        return Ok(());
    }
    if own
        .first()
        .is_some_and(|first| first.filled % first.unit() != 0)
    {
        let error = web.type_error("There are too few bytes for the last element");
        fail_from_source(web, object, error);
        return Err(web.throw(error));
    }
    own.forget();
    close(web, own.stream);
    Ok(())
}

/// Lets somebody wait until memory is filled.
pub fn read_into(web: &Web, target: Obj, view: Value, least: usize, request: Request) {
    let found = stream(&target);
    found.is_disturbed.set(true);
    if found.state.get() == State::Errored {
        return request.settle(web, Outcome::Error(found.error.get()));
    }
    let object = found.controller();
    let own = controller(&object);
    let element = element_of(view);
    let Some((given, start, count)) = web.bytes_of(view) else {
        return;
    };
    let given = match transfer(web, given) {
        Ok(given) => given,
        Err(_) => {
            let error = web.take_exception();
            return request.settle(web, Outcome::Error(error));
        }
    };
    let mut space = Space {
        buffer: given,
        whole: buffer(&given).len(),
        start,
        count,
        filled: 0,
        least: least * element.map_or(1, Element::size),
        element,
        fills: Some(true),
    };
    if !own.spaces.borrow().is_empty() {
        own.spaces.borrow_mut().push_back(space);
        return found.wait(request);
    }
    if found.state.get() == State::Closed {
        let view = new_view(web, element, given, start, 0);
        return request.settle(web, Outcome::Close(view));
    }
    if own.total.get() > 0 {
        if own.fill(&mut space) {
            let view = show(web, space);
            after_read(web, object);
            return request.settle(web, Outcome::Chunk(view));
        }
        if own.is_closing.get() {
            let error = web.type_error("There are too few bytes for an element");
            fail_from_source(web, object, error);
            return request.settle(web, Outcome::Error(error));
        }
    }
    own.spaces.borrow_mut().push_back(space);
    found.wait(request);
    pull(web, object);
}

/// Notes that the source filled some bytes of the first memory.
fn respond(web: &Web, object: Obj, count: usize) -> Result<()> {
    let own = controller(&object);
    let Some(mut first) = own.first() else {
        return Ok(());
    };
    own.revoke();
    let stream = stream(&own.stream);
    if stream.state.get() == State::Closed {
        if first.fills.is_none() {
            own.spaces.borrow_mut().pop_front();
        }
        let waiting = stream.waiting(true);
        let mut full = List::new(&web.heap);
        for _ in 0..waiting {
            full.extend(own.spaces.borrow_mut().pop_front());
        }
        for space in full.iter() {
            hand_over(web, own, *space);
        }
        pull(web, object);
        return Ok(());
    }
    first.filled += count;
    own.change_first(|space| *space = first);
    if first.fills.is_none() {
        keep_filled(web, object, first)?;
        for space in own.fill_all(web).iter() {
            hand_over(web, own, *space);
        }
    } else if first.filled >= first.least {
        own.spaces.borrow_mut().pop_front();
        let rest = first.filled % first.unit();
        if rest > 0 {
            let piece = Piece {
                buffer: first.buffer,
                start: first.start + first.filled - rest,
                count: rest,
            };
            push_copy(web, object, piece)?;
            first.filled -= rest;
        }
        let full = own.fill_all(web);
        hand_over(web, own, first);
        for space in full.iter() {
            hand_over(web, own, *space);
        }
    }
    pull(web, object);
    Ok(())
}

/// Checks how many bytes the source says it filled.
fn check_count(web: &Web, own: &ByteController, first: Space, count: usize) -> Result<()> {
    let is_over = stream(&own.stream).state.get() == State::Closed;
    if is_over != (count == 0) {
        let message = if is_over {
            "The stream is closed, so no bytes can be written"
        } else {
            "The number of bytes must be greater than 0"
        };
        return Err(web.fail(ErrorKind::Type, message));
    }
    if first.filled + count > first.count {
        return Err(web.fail(ErrorKind::Range, "There are more bytes than space"));
    }
    Ok(())
}

/// Notes that the source filled some bytes, for programs.
///
/// # Errors
///
/// Fails if the number makes no sense.
pub fn respond_checked(web: &Web, object: Obj, count: usize) -> Result<()> {
    let own = controller(&object);
    let Some(first) = own.first() else {
        return Ok(());
    };
    check_count(web, own, first, count)?;
    let moved = transfer(web, first.buffer)?;
    own.change_first(|first| first.buffer = moved);
    respond(web, object, count)
}

/// Notes that the source filled bytes that a view shows, for programs.
///
/// # Errors
///
/// Fails if the view is not one of the memory asked for.
pub fn respond_with_view(web: &Web, object: Obj, view: Value) -> Result<()> {
    let own = controller(&object);
    let (Some(first), Some((given, start, count))) = (own.first(), web.bytes_of(view)) else {
        return Ok(());
    };
    let is_over = stream(&own.stream).state.get() == State::Closed;
    if is_over != (count == 0) {
        check_count(web, own, first, count)?;
    }
    if first.start + first.filled != start || first.whole != buffer(&given).len() {
        return Err(web.fail(ErrorKind::Range, "The view is not where it must be"));
    }
    check_count(web, own, first, count)?;
    let moved = transfer(web, given)?;
    own.change_first(|first| first.buffer = moved);
    respond(web, object, count)
}

/// Returns the object through which the source fills memory, or `null`.
pub fn request_of(web: &Web, object: Obj) -> Value {
    let own = controller(&object);
    if let Some(request) = own.request.get() {
        return request.into();
    }
    let Some(first) = own.first() else {
        return Value::NULL;
    };
    let start = first.start + first.filled;
    let count = first.count - first.filled;
    let view = new_view(web, Some(Element::Uint8), first.buffer, start, count);
    let made = FillRequest {
        controller: Cell::new(Some(object)),
        view: Cell::new(view),
    };
    let request = web.new_platform(Interface::named("ReadableStreamBYOBRequest"), made);
    own.request.set(Some(request));
    request.into()
}

/// Returns the view of a request for bytes, or `null`.
pub fn view_of(request: Value) -> Value {
    let object = request.as_object();
    let data = object.as_ref().and_then(data::<FillRequest>);
    data.map_or(Value::NULL, |request| request.view.get())
}

/// Gives a stream a controller for bytes and starts the source.
///
/// # Errors
///
/// Fails when the source does.
pub fn start(
    web: &Web,
    target: Obj,
    source: Source,
    high: f64,
    auto: Option<usize>,
    begin: impl FnOnce(Obj) -> Result,
) -> Result<Obj> {
    let made = ByteController {
        stream: target,
        queue: RefCell::default(),
        total: Cell::new(0),
        spaces: RefCell::default(),
        request: Cell::new(None),
        is_started: Cell::new(false),
        is_closing: Cell::new(false),
        pulls_again: Cell::new(false),
        is_pulling: Cell::new(false),
        high,
        auto,
        source: Cell::new(source),
    };
    let object = web.new_platform(Interface::named("ReadableByteStreamController"), made);
    stream(&target).set_controller(object);
    let started = begin(object)?;
    let started = web.resolved(started);
    web.when_settled(started, held([object.into()]), |vm, result, held| {
        let (web, object) = (Web::of(vm), super::object(held[0]));
        match result {
            Ok(_) => {
                controller(&object).is_started.set(true);
                pull(web, object);
            }
            Err(error) => fail_from_source(web, object, error),
        }
    });
    Ok(object)
}

/// Makes a stream whose bytes come from the engine. Returns it with its
/// controller.
///
/// # Panics
///
/// Never, as nothing the engine does here fails.
pub fn new_native(web: &Web, source: Source) -> (Obj, Obj) {
    let interface = Interface::named("ReadableStream");
    let made = web.new_platform(interface, super::readable::Stream::default());
    let controller = start(web, made, source, 0.0, None, |_| Ok(Value::UNDEFINED));
    (made, controller.expect("the source does not fail"))
}

/// Makes a stream that holds these bytes and then ends.
pub fn of_bytes(web: &Web, bytes: &[u8]) -> Obj {
    let source = Source::Native {
        pull: |web, _, _| web.resolved(Value::UNDEFINED),
        cancel: |web, _, _| web.resolved(Value::UNDEFINED),
        held: held([]),
    };
    let (made, controller) = new_native(web, source);
    give_all(web, controller, bytes);
    made
}

/// Ends the stream of a source of the browser once everything was read, and
/// gives memory back to readers that wait for it to be filled.
///
/// # Errors
///
/// Fails if a reader has only a part of an element.
pub fn end(web: &Web, object: Obj) -> Result<()> {
    close_from_source(web, object)?;
    let is_over = stream(&controller(&object).stream).state.get() == State::Closed;
    if is_over && !request_of(web, object).is_null() {
        respond_checked(web, object, 0)?;
    }
    Ok(())
}

/// Hands bytes that are all there are to a stream that asks for some.
pub fn give_all(web: &Web, object: Obj, bytes: &[u8]) -> Obj {
    let give = || {
        if !bytes.is_empty() {
            enqueue(web, object, web.new_byte_array(bytes)?)?;
        }
        end(web, object)?;
        Ok(Value::UNDEFINED)
    };
    web.settled(give())
}

/// Returns a promise of a program for memory that is filled.
///
/// # Errors
///
/// Fails if the memory cannot be filled.
pub fn read_into_for_program(web: &Web, this: Obj, args: &[Value]) -> Result {
    let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
    let least = web.field(args[1], "min").as_number().unwrap_or(1.0) as usize;
    let Some((given, _, count)) = web.bytes_of(args[0]) else {
        return fail("The value is not a view");
    };
    if buffer(&given).is_detached() {
        return fail("The view is detached");
    }
    if count == 0 || buffer(&given).is_empty() {
        return fail("The view is empty");
    }
    if least == 0 {
        return fail("The member min must be greater than 0");
    }
    let unit = element_of(args[0]).map_or(1, Element::size);
    if least > count / unit {
        let message = "The member min is larger than the view";
        return Err(web.fail(ErrorKind::Range, message));
    }
    let Some(target) = reader(&this).stream.get() else {
        return fail("The reader was released");
    };
    let promise = web.new_promise();
    read_into(web, target, args[0], least, Request::Promise(promise));
    Ok(promise.into())
}

/// Returns the controller behind a request of a program, whose memory must
/// still be there.
fn controller_of(web: &Web, this: Obj) -> Result<Obj> {
    let request = data::<FillRequest>(&this);
    let found = request.and_then(|request| request.controller.get());
    found.ok_or_else(|| web.fail(ErrorKind::Type, "The request was answered already"))
}

/// Reports whether the memory of a view is gone.
fn is_detached(web: &Web, view: Value) -> bool {
    let found = web.bytes_of(view);
    found.is_none_or(|(object, ..)| buffer(&object).is_detached())
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "ReadableByteStreamController",
        &[
            call("byobRequest", |web, this, _| Ok(request_of(web, this))),
            call("desiredSize", |_, this, _| {
                Ok(controller(&this).space().map_or(Value::NULL, Value::number))
            }),
            call("close", |web, this, _| {
                if !controller(&this).is_open() {
                    let message = "The stream is not in a state that permits close";
                    return Err(web.fail(ErrorKind::Type, message));
                }
                close_from_source(web, this)?;
                Ok(Value::UNDEFINED)
            }),
            call("enqueue", |web, this, args| {
                let fail = |message: &str| Err(web.fail(ErrorKind::Type, message));
                let bytes = web.bytes_of(args[0]);
                if bytes.is_none_or(|(given, _, count)| count == 0 || buffer(&given).is_empty()) {
                    return fail("The chunk has no bytes");
                }
                if !controller(&this).is_open() {
                    return fail("The stream is not in a state that permits enqueue");
                }
                enqueue(web, this, args[0])?;
                Ok(Value::UNDEFINED)
            }),
            call("error", |web, this, args| {
                fail_from_source(web, this, args[0]);
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "ReadableStreamBYOBRequest",
        &[
            call("view", |_, this, _| Ok(view_of(this.into()))),
            call("respond", |web, this, args| {
                let target = controller_of(web, this)?;
                if is_detached(web, view_of(this.into())) {
                    return Err(web.fail(ErrorKind::Type, "The memory is detached"));
                }
                let count = args[0].as_number().unwrap_or(0.0) as usize;
                respond_checked(web, target, count)?;
                Ok(Value::UNDEFINED)
            }),
            call("respondWithNewView", |web, this, args| {
                let target = controller_of(web, this)?;
                if is_detached(web, args[0]) {
                    return Err(web.fail(ErrorKind::Type, "The memory is detached"));
                }
                respond_with_view(web, target, args[0])?;
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
];
