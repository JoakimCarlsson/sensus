//! Media Source Extensions: programs append what elements play, in the page or
//! in a worker.

use super::reel::{Content, Reel};
use super::spans::micros;
use super::stock::{Fault, Part, State, Stock};
use super::{Note, ranges};
use crate::bind::{Class, NEW, both, call};
use crate::convert::shown_number;
use crate::event;
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::shared::{Mailbox, lock};
use crate::web::Web;
use gc::{Gc, Marker, Trace};
use js::buffer::BufferData;
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use media::Kind;
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};
use url::Url;

/// Whom somebody can tell something: a mailbox and a number there.
type Reply = (Arc<Mailbox>, u32);

/// Who uses a source.
struct Users {
    /// The program that appends.
    owner: Reply,
    /// The element that plays it.
    player: Option<Reply>,
    /// How many addresses it has.
    addresses: u32,
    /// Whether the element cannot play it anymore.
    is_broken: bool,
}

/// What connects a `MediaSource` with the element that plays it, which may be in
/// another thread.
pub struct Link {
    /// What was appended.
    pub reel: Arc<Reel>,
    /// Who uses it.
    users: Mutex<Users>,
}

/// Tells somebody something.
fn tell(to: &Reply, make: fn(u32) -> Note) {
    to.0.put(crate::shared::Note::Media(make(to.1)));
}

impl Link {
    /// Makes one that nobody plays.
    fn new(owner: Reply) -> Arc<Link> {
        let users = Users {
            owner,
            player: None,
            addresses: 0,
            is_broken: false,
        };
        Arc::new(Link {
            reel: Reel::new(Content::Stock(Stock::new())),
            users: Mutex::new(users),
        })
    }

    /// Lets an element play it. Returns whether that can be, as only one can.
    pub fn attach(&self, mailbox: &Arc<Mailbox>, number: u32) -> bool {
        let mut users = lock(&self.users);
        if users.player.is_some() {
            return false;
        }
        users.player = Some((Arc::clone(mailbox), number));
        users.is_broken = false;
        tell(&users.owner, Note::Opened);
        true
    }

    /// Notes that no element plays it anymore.
    pub fn detach(&self) {
        let mut users = lock(&self.users);
        if users.player.take().is_some() {
            self.reel.with_stock(|stock| *stock = Stock::new());
            tell(&users.owner, Note::Closed);
        }
    }

    /// Notes that the element cannot play it anymore.
    pub fn set_broken(&self) {
        lock(&self.users).is_broken = true;
    }

    /// Reports whether the element cannot play it anymore.
    fn is_broken(&self) -> bool {
        lock(&self.users).is_broken
    }

    /// Returns the duration, if a program said it.
    pub fn duration(&self) -> Option<f64> {
        let duration = self.reel.with_stock(|stock| stock.duration)?;
        (!duration.is_nan()).then_some(duration)
    }

    /// Reports whether somebody may still play it. `is_played` tells whether an
    /// element of the thread of the program is needed itself.
    pub fn is_wanted(&self, is_played: impl Fn(u32) -> bool) -> bool {
        let users = lock(&self.users);
        match &users.player {
            Some((mailbox, number)) if Arc::ptr_eq(mailbox, &users.owner.0) => is_played(*number),
            Some(_) => true,
            None => users.addresses > 0,
        }
    }

    /// Tells the element that something changed.
    fn tell_player(&self) {
        if let Some(player) = &lock(&self.users).player {
            tell(player, Note::Changed);
        }
    }

    /// Lets the element follow a change before the program goes on, if it is in
    /// the same thread.
    fn change_player(&self, web: &Web) {
        let player = {
            let users = lock(&self.users);
            let is_here = |own: &&Reply| Arc::ptr_eq(&own.0, &web.mailbox);
            users.player.as_ref().filter(is_here).map(|own| own.1)
        };
        match player {
            Some(number) => super::follow(web, Note::Changed(number)),
            None => self.tell_player(),
        }
    }

    /// Does something with what was appended.
    fn stock<R>(&self, work: impl FnOnce(&mut Stock) -> R) -> R {
        let done = self.reel.with_stock(work);
        done.expect("a link keeps what was appended")
    }
}

/// The data of a `MediaSource`.
struct Source {
    /// What connects it with the element.
    link: Arc<Link>,
    /// The source buffers.
    buffers: RefCell<Vec<Obj>>,
    /// The list of all source buffers.
    list: Cell<Option<Obj>>,
    /// The list of those an element uses.
    active: Cell<Option<Obj>>,
    /// The `MediaSourceHandle`.
    handle: Cell<Option<Obj>>,
}

unsafe impl Trace for Source {
    fn trace(&self, marker: &mut Marker) {
        self.buffers.borrow().trace(marker);
        self.list.trace(marker);
        self.active.trace(marker);
        self.handle.trace(marker);
    }
}

/// The data of a `SourceBufferList`.
struct BufferList {
    /// The `MediaSource`.
    source: Obj,
    /// Whether it lists only what an element uses.
    is_active: bool,
}

unsafe impl Trace for BufferList {
    fn trace(&self, marker: &mut Marker) {
        self.source.trace(marker);
    }
}

/// The data of a `SourceBuffer`.
struct Buffer {
    /// The `MediaSource`, until it is removed from that.
    source: Cell<Option<Obj>>,
    /// What connects that with the element.
    link: Arc<Link>,
    /// Its number.
    id: u32,
    /// Whether something is appended or removed.
    is_updating: Cell<bool>,
    /// Whether that is something to be removed.
    is_removing: Cell<bool>,
    /// The number of the last such thing.
    turn: Cell<u32>,
}

unsafe impl Trace for Buffer {
    fn trace(&self, marker: &mut Marker) {
        self.source.trace(marker);
    }
}

/// The data of a `MediaSourceHandle`.
pub struct Handle {
    /// What connects the source with the element, until it is given away.
    link: RefCell<Option<Arc<Link>>>,
    /// Whether an element got it, after which it cannot be given away.
    is_used: Cell<bool>,
}

unsafe impl Trace for Handle {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns what connects the source of a handle with an element. A handle that was
/// given away has one that nobody appends to.
pub fn link_of(object: &Obj) -> Option<Arc<Link>> {
    let link = data::<Handle>(object)?.link.borrow().clone();
    Some(link.unwrap_or_else(|| {
        let link = Link::new((Arc::default(), 0));
        link.attach(&Arc::default(), 0);
        link
    }))
}

/// Reports whether an object is a handle.
pub fn is_handle(object: &Obj) -> bool {
    data::<Handle>(object).is_some()
}

/// Notes that an element got an object, which cannot be given away then if it is
/// a handle.
pub fn use_up(object: &Obj) {
    if let Some(handle) = data::<Handle>(object) {
        handle.is_used.set(true);
    }
}

/// Gives a handle away, unless that was done or an element got it.
pub fn give(object: &Obj) -> Option<Arc<Link>> {
    let handle = data::<Handle>(object)?;
    let link = handle.link.borrow_mut();
    { link }.take_if(|_| !handle.is_used.get())
}

/// Makes a handle of one that was given away.
pub fn take(web: &Web, link: Arc<Link>) -> Obj {
    let made = Handle {
        link: RefCell::new(Some(link)),
        is_used: Cell::new(false),
    };
    web.new_platform(Interface::named("MediaSourceHandle"), made)
}

/// Returns the source of this thread an address stands for.
pub fn linked(web: &Web, url: &Url) -> Option<Arc<Link>> {
    if url.scheme() != "blob" {
        return None;
    }
    let text = url.to_string();
    let address = text.split('#').next()?;
    let link = lock(&web.shared.sources).get(address).cloned()?;
    let is_here = Arc::ptr_eq(&lock(&link.users).owner.0, &web.mailbox);
    is_here.then_some(link)
}

/// Gives a source an address. Returns whether the object is one.
pub fn publish(web: &Web, object: &Obj, address: &str) -> bool {
    let Some(source) = data::<Source>(object) else {
        return false;
    };
    lock(&source.link.users).addresses += 1;
    let link = Arc::clone(&source.link);
    lock(&web.shared.sources).insert(address.to_owned(), link);
    true
}

/// Takes the address of a source away.
pub fn revoke(web: &Web, address: &str) {
    if let Some(link) = lock(&web.shared.sources).remove(address) {
        lock(&link.users).addresses -= 1;
    }
}

/// Returns the data of a source.
fn source(object: &Obj) -> &Source {
    data::<Source>(object).expect("the interface was checked")
}

/// Returns the data of a source buffer.
fn buffer(object: &Obj) -> &Buffer {
    data::<Buffer>(object).expect("the interface was checked")
}

/// Fires an event at an object in a task.
fn tell_later(web: &Web, object: Obj, kind: &'static str) {
    web.queue_task(vec![object.erase()], move |web, held| {
        let object: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        fire(web, object, kind);
    });
}

/// Fires an event at an object in its realm.
fn fire(web: &Web, object: Obj, kind: &str) {
    if let Ok(realm) = web.realm_of(object) {
        web.in_realm(realm, || event::fire(web, object, kind, 0));
    }
}

/// Follows an element that plays a source now.
pub fn opened(web: &Web, object: Obj) {
    let link = &source(&object).link;
    let is_played = lock(&link.users).player.is_some();
    if is_played {
        link.stock(|stock| stock.state = State::Open);
        tell_later(web, object, "sourceopen");
    }
}

/// Follows a source that nothing plays anymore.
pub fn closed(web: &Web, object: Obj) {
    let own = source(&object);
    let gone = std::mem::take(&mut *own.buffers.borrow_mut());
    for one in &gone {
        let one = buffer(one);
        one.source.set(None);
        one.is_updating.set(false);
        one.turn.set(one.turn.get() + 1);
    }
    if !gone.is_empty() {
        for list in [own.active.get(), own.list.get()].into_iter().flatten() {
            tell_later(web, list, "removesourcebuffer");
        }
    }
    tell_later(web, object, "sourceclose");
}

/// Returns the source buffers of a list.
fn listed(object: &Obj) -> Vec<Obj> {
    let list = data::<BufferList>(object).expect("the object is a list");
    let own = source(&list.source);
    let all = own.buffers.borrow().clone();
    if !list.is_active {
        return all;
    }
    own.link.stock(|stock| {
        let is_active = |one: &Obj| {
            let part = stock.part(buffer(one).id);
            part.is_some_and(|part| part.is_active)
        };
        all.into_iter().filter(is_active).collect()
    })
}

/// The properties of a `SourceBufferList`.
static LISTED: Rules = Rules {
    item: Some(|_, object, index| listed(&object).get(index as usize).map(|own| (*own).into())),
    count: Some(|_, object| listed(&object).len() as u32),
    ..Rules::NONE
};

/// Returns a list of source buffers.
fn list_of(web: &Web, this: Obj, is_active: bool) -> Obj {
    let own = source(&this);
    let place = if is_active { &own.active } else { &own.list };
    if let Some(known) = place.get() {
        return known;
    }
    let list = BufferList {
        source: this,
        is_active,
    };
    let made = web.new_exotic(Interface::named("SourceBufferList"), &LISTED, list);
    place.set(Some(made));
    made
}

/// Fails because an object is not in the right state.
fn fail_state(web: &Web, message: &str) -> js::value::Thrown {
    web.fail_dom("InvalidStateError", message)
}

/// Fails unless a source is open and nothing is appended to it.
fn check_open(web: &Web, own: &Source) -> Result<()> {
    if own.link.stock(|stock| stock.state) != State::Open {
        return Err(fail_state(
            web,
            "The MediaSource's readyState is not 'open'.",
        ));
    }
    let buffers = own.buffers.borrow();
    if buffers.iter().any(|own| buffer(own).is_updating.get()) {
        let message = "The 'updating' attribute is true on one or more of this MediaSource's \
                       SourceBuffers.";
        return Err(fail_state(web, message));
    }
    Ok(())
}

/// Fails if a source buffer was removed or is changed already. Returns the data
/// of it.
fn check_idle<'o>(web: &Web, this: &'o Obj) -> Result<&'o Buffer> {
    let own = buffer(this);
    if own.source.get().is_none() {
        let message = "This SourceBuffer has been removed from the parent media source.";
        return Err(fail_state(web, message));
    }
    if own.is_updating.get() {
        let message = "This SourceBuffer is still processing an 'appendBuffer' or 'remove' \
                       operation.";
        return Err(fail_state(web, message));
    }
    Ok(own)
}

/// Opens a source again that ended, as more comes.
fn reopen(web: &Web, own: &Buffer) {
    let was_ended = own.link.stock(|stock| {
        let was_ended = stock.is_ended();
        if was_ended {
            stock.state = State::Open;
            stock.fault = None;
        }
        was_ended
    });
    if was_ended && let Some(source) = own.source.get() {
        tell_later(web, source, "sourceopen");
    }
}

/// Changes something about what a source buffer keeps.
fn with_part<R>(own: &Buffer, work: impl FnOnce(&mut Part) -> R) -> Option<R> {
    own.link.stock(|stock| stock.part(own.id).map(work))
}

/// Ends a source, perhaps because of an error.
fn end(web: &Web, this: Obj, fault: Option<Fault>) {
    let own = source(&this);
    own.link.stock(|stock| {
        stock.state = State::Ended;
        stock.fault = fault;
        if fault.is_none() {
            let (_, end) = stock.last();
            stock.duration = end;
        }
    });
    tell_later(web, this, "sourceended");
    own.link.tell_player();
}

/// Changes the duration of a source.
fn set_duration(web: &Web, this: Obj, duration: f64) -> Result {
    if duration.is_nan() || duration < 0.0 {
        let message = match duration.is_nan() {
            true => "The duration is not a number.".to_owned(),
            false => format!(
                "The duration provided ({}) is less than the minimum bound (0).",
                shown_number(duration)
            ),
        };
        return Err(web.fail(ErrorKind::Type, &message));
    }
    let own = source(&this);
    check_open(web, own)?;
    let is_done = own.link.stock(|stock| {
        let (shown, end) = stock.last();
        if duration < shown {
            return false;
        }
        stock.duration = duration.max(end);
        true
    });
    if !is_done {
        let message = "Setting duration below highest presentation timestamp of any buffered \
                       coded frames is disallowed.";
        return Err(fail_state(web, message));
    }
    own.link.change_player(web);
    Ok(Value::UNDEFINED)
}

/// Adds a source buffer.
fn add_buffer(web: &Web, this: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    if text.is_empty() {
        let message = "The type provided is empty";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let kind = Kind::new(&text);
    if kind.is_source() && !kind.is_buffer() {
        let essence = text.split(';').next().unwrap_or_default().trim();
        let message =
            format!("The type provided ('{essence}') is not supported for SourceBuffer creation.");
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    let part = kind.is_source().then(|| Part::new(web.next_number(), kind));
    let Some(part) = part.flatten() else {
        let message = format!("The type provided ('{text}') is unsupported.");
        return Err(web.fail_dom("NotSupportedError", &message));
    };
    let own = source(&this);
    let (state, is_full) = own.link.stock(|stock| (stock.state, stock.is_ready()));
    if state != State::Open {
        return Err(fail_state(
            web,
            "The MediaSource's readyState is not 'open'.",
        ));
    }
    if is_full {
        let message = "This MediaSource has reached the limit of SourceBuffer objects it can \
                       handle. No additional SourceBuffer objects may be added.";
        let error = crate::error::new_quota_error(web, message);
        return Err(web.throw(error.into()));
    }
    let made = Buffer {
        source: Cell::new(Some(this)),
        link: Arc::clone(&own.link),
        id: part.id,
        is_updating: Cell::new(false),
        is_removing: Cell::new(false),
        turn: Cell::new(0),
    };
    own.link.stock(|stock| stock.parts.push(part));
    let made = web.new_platform(Interface::named("SourceBuffer"), made);
    own.buffers.borrow_mut().push(made);
    tell_later(web, list_of(web, this, false), "addsourcebuffer");
    Ok(made.into())
}

/// Removes a source buffer.
fn remove_buffer(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = source(&this);
    let gone = args[0].as_object().expect("it was converted");
    if !own.buffers.borrow().contains(&gone) {
        let message = "The SourceBuffer provided is not contained in this MediaSource.";
        return Err(web.fail_dom("NotFoundError", message));
    }
    let one = buffer(&gone);
    stop_update(web, gone);
    let was_active = with_part(one, |part| part.is_active) == Some(true);
    own.link.stock(|stock| {
        stock.parts.retain(|part| part.id != one.id);
        stock.edition += 1;
    });
    own.buffers.borrow_mut().retain(|own| *own != gone);
    one.source.set(None);
    if was_active {
        tell_later(web, list_of(web, this, true), "removesourcebuffer");
    }
    tell_later(web, list_of(web, this, false), "removesourcebuffer");
    own.link.tell_player();
    Ok(Value::UNDEFINED)
}

/// Stops what a source buffer does, if it does something.
fn stop_update(web: &Web, this: Obj) {
    let own = buffer(&this);
    if own.is_updating.replace(false) {
        own.turn.set(own.turn.get() + 1);
        tell_later(web, this, "abort");
        tell_later(web, this, "updateend");
    }
}

/// Begins to change what a source buffer keeps and does that in a task, unless
/// it is stopped until then.
fn update(web: &Web, this: Obj, work: impl FnOnce(&Web, Obj) -> bool + 'static) {
    let own = buffer(&this);
    own.is_updating.set(true);
    let turn = own.turn.get() + 1;
    own.turn.set(turn);
    tell_later(web, this, "updatestart");
    web.queue_task(vec![this.erase()], move |web, held| {
        let this: Obj = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
        let own = buffer(&this);
        if own.turn.get() != turn || own.source.get().is_none() {
            return;
        }
        let is_good = work(web, this);
        own.is_updating.set(false);
        tell_later(web, this, if is_good { "update" } else { "error" });
        tell_later(web, this, "updateend");
        if let Some(source) = own.source.get().filter(|_| !is_good) {
            end(web, source, Some(Fault::Decode));
        }
        own.link.tell_player();
    });
}

/// Appends bytes to a source buffer.
fn append(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_shared = web.bytes_of(args[0]).is_some_and(|(memory, ..)| {
        let memory = memory.data::<BufferData>();
        memory.is_some_and(|own| own.is_shared)
    });
    if is_shared {
        let message = "The provided ArrayBufferView value must not be shared.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let own = check_idle(web, &this)?;
    if own.link.is_broken() {
        let message = "The HTMLMediaElement.error attribute is not null.";
        return Err(fail_state(web, message));
    }
    let bytes = web.copy_bytes(args[0]).unwrap_or_default();
    reopen(web, own);
    if !own.link.stock(|stock| stock.make_room(own.id, bytes.len())) {
        let message = "The SourceBuffer is full, and cannot free space to append additional \
                       buffers.";
        let error = crate::error::new_quota_error(web, message);
        return Err(web.throw(error.into()));
    }
    own.is_removing.set(false);
    update(web, this, move |web, this| {
        let own = buffer(&this);
        let result = own.link.stock(|stock| stock.append(own.id, &bytes));
        let Ok(outcome) = result else {
            with_part(own, Part::reset);
            return false;
        };
        if let Some(source) = own.source.get().filter(|_| outcome.is_first) {
            let active = web
                .realm_of(source)
                .map(|realm| web.in_realm(realm, || list_of(web, source, true)));
            if let Ok(active) = active {
                tell_later(web, active, "addsourcebuffer");
            }
        }
        true
    });
    Ok(Value::UNDEFINED)
}

/// Removes what a source buffer keeps from one time to another.
fn remove(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = check_idle(web, &this)?;
    let number = |at: usize| args[at].as_number().unwrap_or(0.0);
    let (start, until) = (number(0), number(1));
    let duration = own.link.stock(|stock| stock.duration);
    if duration.is_nan() || start < 0.0 || start > duration {
        let range = format!("(0, {})", shown_number(duration));
        return Err(web.fail_range("TypeError", "start", start, &range));
    }
    if until.is_nan() || until <= start {
        let message = format!(
            "The end value provided ({}) must be greater than the start value provided ({}).",
            shown_number(until),
            shown_number(start)
        );
        return Err(web.fail(ErrorKind::Type, &message));
    }
    reopen(web, own);
    own.is_removing.set(true);
    update(web, this, move |_, this| {
        let own = buffer(&this);
        let until = until.min(9e12);
        own.link.stock(|stock| stock.remove(own.id, start, until));
        true
    });
    Ok(Value::UNDEFINED)
}

/// Stops appending to a source buffer and forgets what was appended in part.
fn abort(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = buffer(&this);
    let state = own.link.stock(|stock| stock.state);
    if own.source.get().is_none() {
        let message = "This SourceBuffer has been removed from the parent media source.";
        return Err(fail_state(web, message));
    }
    if state != State::Open {
        let message = "The parent media source's readyState is not 'open'.";
        return Err(fail_state(web, message));
    }
    if own.is_updating.get() && own.is_removing.get() {
        let message = "Aborting asynchronous remove() operation is disallowed.";
        return Err(fail_state(web, message));
    }
    stop_update(web, this);
    finish_streams(own);
    with_part(own, |part| {
        part.reset();
        part.window = (0.0, f64::INFINITY);
    });
    Ok(Value::UNDEFINED)
}

/// Takes what the parser of a transport stream held back, as Chrome does before it
/// forgets what was appended in part.
fn finish_streams(own: &Buffer) {
    own.link.stock(|stock| {
        if stock.part(own.id).is_some_and(|part| part.is_transport()) {
            let _ = stock.flush(own.id);
        }
    });
}

/// Lets something of another type be appended.
fn change_type(web: &Web, this: Obj, args: &[Value]) -> Result {
    let text = web.string(args[0]);
    if text.is_empty() {
        let message = "The type provided is empty";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let own = check_idle(web, &this)?;
    let kind = Kind::new(&text);
    if !kind.is_change() {
        let message = format!("Changing to the type provided ('{text}') is not supported.");
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    reopen(web, own);
    finish_streams(own);
    with_part(own, |part| {
        part.reset();
        part.change(kind);
    });
    Ok(Value::UNDEFINED)
}

/// Returns a source buffer whose segments were read to their end, and opens the
/// source again.
fn check_between<'o>(web: &Web, this: &'o Obj) -> Result<&'o Buffer> {
    let own = check_idle(web, this)?;
    reopen(web, own);
    if with_part(own, |part| part.is_inside()) == Some(true) {
        let message = "The value may not be set while the SourceBuffer's append state is \
                       'PARSING_MEDIA_SEGMENT'.";
        return Err(fail_state(web, message));
    }
    Ok(own)
}

/// Sets the mode of a source buffer.
fn set_mode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let is_sequence = web.string(args[0]) == "sequence";
    let own = check_idle(web, &this)?;
    if !is_sequence && with_part(own, |part| part.is_timeless) == Some(true) {
        let message = "The mode value provided ('segments') is not supported for a byte stream \
                       without timestamps.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let own = check_between(web, &this)?;
    with_part(own, |part| part.set_sequence(is_sequence));
    Ok(Value::UNDEFINED)
}

/// Sets what is added to the times of what is appended.
fn set_offset(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = check_between(web, &this)?;
    let offset = args[0].as_number().unwrap_or(0.0);
    with_part(own, |part| {
        part.offset = offset;
        if part.is_sequence {
            part.group_start = Some(micros(offset));
        }
    });
    Ok(Value::UNDEFINED)
}

/// Sets from when on, or until when, what is appended is kept.
fn set_window(web: &Web, this: Obj, value: Value, is_end: bool) -> Result {
    let own = check_idle(web, &this)?;
    let time = value.as_number().unwrap_or(f64::NAN);
    let (start, until) = with_part(own, |part| part.window).unwrap_or_default();
    let (start, until) = match is_end {
        true => (start, time),
        false => (time, until),
    };
    if is_end && until.is_nan() {
        return Err(web.fail(ErrorKind::Type, "The value provided is not a number."));
    }
    if is_end && until <= start {
        let is_equal = if until == start { "or equal to " } else { "" };
        let message = format!(
            "The value provided ({}) is less than {is_equal}the minimum bound ({}).",
            shown_number(until),
            shown_number(start)
        );
        return Err(web.fail(ErrorKind::Type, &message));
    }
    if start < 0.0 || until <= start {
        let range = format!("(0, {}]", shown_number(until));
        return Err(web.fail_range("TypeError", "value", start, &range));
    }
    with_part(own, |part| part.window = (start, until));
    Ok(Value::UNDEFINED)
}

/// Returns something about what a source buffer keeps, or what is usual if that
/// was removed.
fn read_part(this: Obj, usual: f64, read: fn(&Part) -> f64) -> Result {
    let found = with_part(buffer(&this), |part| read(part));
    Ok(Value::number(found.unwrap_or(usual)))
}

/// Sets the live part programs named.
fn set_live(web: &Web, this: Obj, live: Option<(f64, f64)>) -> Result {
    let own = source(&this);
    if own.link.stock(|stock| stock.state) != State::Open {
        return Err(fail_state(
            web,
            "The MediaSource's readyState is not 'open'.",
        ));
    }
    if let Some((start, end)) = live.filter(|(start, end)| *start < 0.0 || start > end) {
        let range = format!("[0, {}]", shown_number(end));
        return Err(web.fail_range("TypeError", "start value", start, &range));
    }
    own.link.stock(|stock| stock.live = live);
    Ok(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "MediaSource",
        &[
            call(NEW, |web, proto, _| {
                let number = web.next_number();
                let link = Link::new((Arc::clone(&web.mailbox), number));
                let made = Source {
                    link: Arc::clone(&link),
                    buffers: RefCell::default(),
                    list: Cell::new(None),
                    active: Cell::new(None),
                    handle: Cell::new(None),
                };
                let made = web.new_platform_with(proto, Interface::named("MediaSource"), made);
                let known = &web.roots.players.sources;
                known.borrow_mut().push((number, made, link));
                Ok(made.into())
            }),
            call("handle", |web, this, _| {
                let own = source(&this);
                if own.handle.get().is_none() {
                    let made = take(web, Arc::clone(&own.link));
                    own.handle.set(Some(made));
                }
                Ok(own.handle.get().map_or(Value::NULL, Value::from))
            }),
            call("sourceBuffers", |web, this, _| {
                Ok(list_of(web, this, false).into())
            }),
            call("activeSourceBuffers", |web, this, _| {
                Ok(list_of(web, this, true).into())
            }),
            call("readyState", |web, this, _| {
                let state = source(&this).link.stock(|stock| stock.state);
                Ok(web.text(match state {
                    State::Closed => "closed",
                    State::Open => "open",
                    State::Ended => "ended",
                }))
            }),
            both(
                "duration",
                |_, this, _| {
                    let read = |stock: &mut Stock| match stock.state {
                        State::Closed => f64::NAN,
                        _ => stock.duration,
                    };
                    Ok(Value::number(source(&this).link.stock(read)))
                },
                |web, this, args| set_duration(web, this, args[0].as_number().unwrap_or(f64::NAN)),
            ),
            call("canConstructInDedicatedWorker", |_, _, _| Ok(Value::TRUE)),
            call("addSourceBuffer", add_buffer),
            call("removeSourceBuffer", remove_buffer),
            call("endOfStream", |web, this, args| {
                check_open(web, source(&this))?;
                let fault = args[0].as_string().map(|fault| match fault.is("network") {
                    true => Fault::Network,
                    false => Fault::Decode,
                });
                end(web, this, fault);
                Ok(Value::UNDEFINED)
            }),
            call("setLiveSeekableRange", |web, this, args| {
                let number = |at: usize| args[at].as_number().unwrap_or(0.0);
                set_live(web, this, Some((number(0), number(1))))
            }),
            call("clearLiveSeekableRange", |web, this, _| {
                set_live(web, this, None)
            }),
            call("isTypeSupported", |web, _, args| {
                Ok(Kind::new(&web.string(args[0])).is_source().into())
            }),
        ],
    ),
    ("MediaSourceHandle", &[]),
    (
        "SourceBufferList",
        &[call("length", |_, this, _| {
            Ok((listed(&this).len() as u32).into())
        })],
    ),
    (
        "SourceBuffer",
        &[
            both(
                "mode",
                |web, this, _| {
                    let is_sequence = with_part(buffer(&this), |part| part.is_sequence);
                    Ok(web.text(match is_sequence {
                        Some(true) => "sequence",
                        _ => "segments",
                    }))
                },
                set_mode,
            ),
            call("updating", |_, this, _| {
                Ok(buffer(&this).is_updating.get().into())
            }),
            call("buffered", |web, this, _| {
                let own = buffer(&this);
                if own.source.get().is_none() {
                    let message =
                        "This SourceBuffer has been removed from the parent media source.";
                    return Err(fail_state(web, message));
                }
                let found = own.link.stock(|stock| {
                    let is_ended = stock.is_ended();
                    let part = stock.part(own.id);
                    part.map(|part| part.buffered(is_ended))
                });
                Ok(ranges(web, found.unwrap_or_default().seconds()))
            }),
            both(
                "timestampOffset",
                |_, this, _| read_part(this, 0.0, |part| part.offset),
                set_offset,
            ),
            both(
                "appendWindowStart",
                |_, this, _| read_part(this, 0.0, |part| part.window.0),
                |web, this, args| set_window(web, this, args[0], false),
            ),
            both(
                "appendWindowEnd",
                |_, this, _| read_part(this, f64::INFINITY, |part| part.window.1),
                |web, this, args| set_window(web, this, args[0], true),
            ),
            call("appendBuffer", append),
            call("abort", abort),
            call("changeType", change_type),
            call("remove", remove),
        ],
    ),
];
