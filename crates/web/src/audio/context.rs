//! `BaseAudioContext`, `AudioContext` and `OfflineAudioContext`: a graph of
//! nodes and the clock it follows.

use super::buffer::{RATES, decode_file, new_buffer, silent, take_bytes};
use super::node::{Limits, fixed, node, set_count};
use super::nodes::script_sizes;
use super::worklet::{self, Link};
use super::{Note, number};
use crate::bind::{Class, NEW, call};
use crate::event::{self, new_event};
use crate::idl::Interface;
use crate::object::data;
use crate::shared::Note as Any;
use crate::web::Web;
use crate::worker::Failure;
use audio::Sound;
use audio::graph::engine::{Engine, Tally};
use audio::graph::oscillator::{Form, Wave};
use audio::graph::remote::Script;
use audio::graph::{DESTINATION, Graph, LISTENER, MOST_CHANNELS, News, QUANTUM};
use audio::sink::{Silent, Sink};
use dom::FastMap;
use gc::{Gc, Marker, Trace};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::ErrorKind;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

/// The rate sound is played with if a program does not care.
const USUAL_RATE: f32 = 48_000.0;
/// The most seconds a quantum may last.
const LONGEST_QUANTUM: f32 = 6.0;
/// The number of channels that are played.
const CHANNELS: usize = 2;

/// What the clock of a context does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// It stands still.
    Suspended,
    /// It runs.
    Running,
    /// It never runs again.
    Closed,
}

/// What only contexts have that compute as fast as they can.
struct Offline {
    /// The number of channels.
    channels: usize,
    /// The number of samples, if there is an end.
    length: Option<usize>,
    /// The promises for when the clock stops at frames.
    stops: RefCell<Vec<(u64, Obj)>>,
    /// The promises for pieces of samples, with how many each has.
    pieces: RefCell<VecDeque<(usize, Obj)>>,
    /// The first frame after all pieces that were asked for.
    asked: Cell<usize>,
    /// Whether the clock stopped before a frame a program chose.
    is_paused: Cell<bool>,
}

/// A node that is to be told something.
struct Busy {
    /// The node.
    object: Obj,
    /// Whether it will certainly be told something.
    is_awaited: bool,
}

/// Who waits for a file that is being decoded.
struct Wish {
    /// The promise.
    promise: Obj,
    /// What is called with the sound.
    done: Option<Obj>,
    /// What is called when it cannot be decoded.
    failed: Option<Obj>,
}

/// The data of a context.
pub struct Context {
    /// What computes its graph.
    pub engine: Arc<Engine>,
    /// The window it belongs to.
    pub global: Obj,
    /// Its number.
    pub number: u32,
    /// What programs are told the clock does.
    state: Cell<State>,
    /// Whether the clock is to run.
    is_wanted: Cell<bool>,
    /// Whether the clock ran since it was to run.
    is_moving: Cell<bool>,
    /// Whether a program stopped the clock.
    is_halted: Cell<bool>,
    /// What only fast contexts have.
    offline: Option<Offline>,
    /// Nodes that are to be told something, by number.
    busy: RefCell<FastMap<u32, Busy>>,
    /// The promises for when the clock runs.
    waits: RefCell<Vec<Obj>>,
    /// The promises for modules, by number.
    modules: RefCell<FastMap<u32, Obj>>,
    /// How many processors of programs are being made.
    making: Cell<u32>,
    /// Who waits for files, by number.
    wishes: RefCell<FastMap<u32, Wish>>,
    /// The way to the thread that decodes files, once there is one.
    decoder: RefCell<Option<Sender<(u32, Vec<u8>)>>>,
    /// The promises for other sinks.
    moves: RefCell<Vec<Obj>>,
    /// The promises for when the clock stood still.
    halts: RefCell<Vec<Obj>>,
    /// The time between the graph and the sink, in seconds.
    latency: f64,
    /// Whether nothing is to be heard.
    is_mute: Cell<bool>,
    /// The waves with names that were used.
    waves: RefCell<Vec<(Form, Arc<Wave>)>>,
    /// The thread that runs processors of programs.
    pub link: RefCell<Option<Link>>,
    /// What the program that runs is told about playback.
    tally: Cell<Option<Tally>>,
}

unsafe impl Trace for Context {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
        if let Some(offline) = &self.offline {
            for (_, promise) in &*offline.stops.borrow() {
                promise.trace(marker);
            }
            for (_, promise) in &*offline.pieces.borrow() {
                promise.trace(marker);
            }
        }
        for busy in self.busy.borrow().values() {
            busy.object.trace(marker);
        }
        self.waits.borrow().trace(marker);
        for promise in self.modules.borrow().values() {
            promise.trace(marker);
        }
        for wish in self.wishes.borrow().values() {
            wish.promise.trace(marker);
            wish.done.trace(marker);
            wish.failed.trace(marker);
        }
        self.moves.borrow().trace(marker);
        self.halts.borrow().trace(marker);
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        self.engine.close();
    }
}

impl Context {
    /// Returns how many samples it computes in a second.
    pub fn rate(&self) -> u32 {
        self.engine.rate() as u32
    }

    /// Returns a wave with a name.
    pub fn wave(&self, form: Form) -> Arc<Wave> {
        let mut waves = self.waves.borrow_mut();
        if let Some((_, wave)) = waves.iter().find(|(known, _)| *known == form) {
            return Arc::clone(wave);
        }
        let wave = Arc::new(Wave::named(self.engine.rate() as f32, form));
        waves.push((form, Arc::clone(&wave)));
        wave
    }

    /// Reports whether something will happen without the program.
    fn is_awaited(&self) -> bool {
        let is_waiting = !self.modules.borrow().is_empty() || !self.wishes.borrow().is_empty();
        if is_waiting || self.making.get() > 0 {
            return true;
        }
        self.is_wanted.get()
            && (!self.is_moving.get()
                || self.offline.is_some()
                || self.busy.borrow().values().any(|busy| busy.is_awaited))
    }

    /// Stops everything.
    fn close(&self) {
        self.state.set(State::Closed);
        self.is_wanted.set(false);
        self.engine.close();
        self.busy.borrow_mut().clear();
        self.waits.borrow_mut().clear();
        self.link.take();
    }
}

/// Returns the data of a context.
///
/// # Panics
///
/// Panics if the object is something else.
pub fn context(object: &Obj) -> &Context {
    data::<Context>(object).expect("the interface was checked")
}

/// Does something with a context in a task, unless its window is gone.
fn later(web: &Web, this: Obj, work: impl FnOnce(&Web, Obj, &Context) + 'static) {
    let held = vec![context(&this).global.erase(), this.erase()];
    web.queue_task(held, move |web, held| {
        let this: Obj = unsafe { Gc::from_ptr(held[1].as_ptr().cast()) };
        let own = context(&this);
        if !web.is_gone(own.global) {
            let realm = web.realm_of_window(own.global);
            web.in_realm(realm, || work(web, this, own));
        }
    });
}

/// Tells a program in a task that something changed.
fn tell(web: &Web, this: Obj, kind: &'static str) {
    later(web, this, move |web, this, _| {
        event::fire(web, this, kind, 0);
    });
}

/// Changes what programs are told the clock does, and tells them so.
fn enter(web: &Web, this: Obj, state: State) {
    if context(&this).state.replace(state) != state {
        tell(web, this, "statechange");
    }
}

/// Lets the clock of a context run.
fn begin(web: &Web, this: Obj) {
    let own = context(&this);
    if !own.is_wanted.replace(true) {
        own.is_moving.set(false);
        web.roots.sounds.borrow_mut().insert(own.number, this);
        own.engine.start();
    }
}

/// Lets the clock of a context stand still.
fn halt(web: &Web, this: Obj) {
    let own = context(&this);
    own.is_wanted.set(false);
    own.engine.stop();
    settle(web, own);
}

/// Forgets a context that programs do not hold if nothing can happen to it.
fn settle(web: &Web, own: &Context) {
    let is_idle = !own.is_wanted.get()
        && own.waits.borrow().is_empty()
        && own.moves.borrow().is_empty()
        && own.halts.borrow().is_empty()
        && own.modules.borrow().is_empty()
        && own.making.get() == 0
        && own.wishes.borrow().is_empty();
    if is_idle {
        web.roots.sounds.borrow_mut().remove(&own.number);
    }
}

/// Reports whether sound may start by itself.
fn may_start(web: &Web) -> bool {
    super::is_free() || web.was_active()
}

/// Notes that a node will be told something: that it ended, or that it is to
/// compute. A clock that waited for the user may start.
pub fn play(web: &Web, this: Obj, number: u32, object: Obj, is_awaited: bool) {
    let own = context(&this);
    if own.state.get() == State::Closed {
        return;
    }
    let busy = Busy { object, is_awaited };
    own.busy.borrow_mut().insert(number, busy);
    if own.offline.is_none() && !own.is_halted.get() && may_start(web) {
        begin(web, this);
    }
}

/// Notes that a node will certainly end.
pub fn will_end(this: Obj, number: u32) {
    if let Some(busy) = context(&this).busy.borrow_mut().get_mut(&number) {
        busy.is_awaited = true;
    }
}

/// Follows what the thread of a context told.
pub fn notify(web: &Web, number: u32, news: News) {
    let this = web.roots.sounds.borrow().get(&number).copied();
    let Some(this) = this else { return };
    later(web, this, move |web, this, own| match news {
        News::Started => started(web, this, own),
        News::Ended(number) => {
            let busy = own.busy.borrow_mut().remove(&number);
            if let Some(busy) = busy {
                event::fire(web, busy.object, "ended", 0);
            }
        }
        News::Finished(number) => {
            own.busy.borrow_mut().remove(&number);
        }
        News::Suspended(frame) => {
            let Some(offline) = &own.offline else { return };
            if own.state.get() == State::Closed {
                return;
            }
            own.is_wanted.set(false);
            offline.is_paused.set(true);
            enter(web, this, State::Suspended);
            let mut stops = offline.stops.borrow_mut();
            let found = stops.iter().position(|(known, _)| *known == frame);
            let promise = found.map(|at| stops.swap_remove(at).1);
            drop(stops);
            if let Some(promise) = promise {
                web.resolve_promise(promise, Value::UNDEFINED);
            }
        }
        News::Rendered(samples) => rendered(web, this, own, &samples),
        News::Script(number, which, time, input) => {
            compute(web, own, number, (which, time), &input);
        }
    });
}

/// Follows a clock that runs now.
fn started(web: &Web, this: Obj, own: &Context) {
    if !own.is_wanted.get() || own.is_moving.replace(true) {
        return;
    }
    let waits = own.waits.take();
    if own.offline.is_some() && waits.is_empty() {
        return;
    }
    own.state.set(State::Running);
    for promise in waits {
        web.resolve_promise(promise, Value::UNDEFINED);
    }
    tell(web, this, "statechange");
}

/// Hands over a piece of samples. A context that computed all is closed then.
fn rendered(web: &Web, this: Obj, own: &Context, samples: &[Vec<f32>]) {
    let Some(offline) = &own.offline else { return };
    let Some((count, promise)) = offline.pieces.borrow_mut().pop_front() else {
        return;
    };
    if offline.pieces.borrow().is_empty() {
        own.is_wanted.set(false);
    }
    let is_over = offline.pieces.borrow().is_empty() && offline.length == Some(offline.asked.get());
    let rate = own.engine.rate() as f32;
    let made = new_buffer(web, samples, count, rate);
    match made {
        Ok(buffer) => web.resolve_promise(promise, buffer.into()),
        Err(_) => {
            let error = web.take_exception();
            web.reject_promise(promise, error);
        }
    }
    if is_over && own.state.get() != State::Closed {
        own.state.set(State::Closed);
        own.engine.close();
        own.busy.borrow_mut().clear();
        if let Ok(buffer) = made {
            let interface = Interface::named("OfflineAudioCompletionEvent");
            let fields = [("renderedBuffer", buffer.into())];
            let made = new_event(web, interface, "complete", 0, &fields);
            event::dispatch(web, this, made);
        }
        tell(web, this, "statechange");
    }
    settle(web, own);
}

/// Lets a program compute the samples of a script processor.
fn compute(web: &Web, own: &Context, number: u32, (which, time): (usize, f64), input: &[Vec<f32>]) {
    let object = own.busy.borrow().get(&number).map(|busy| busy.object);
    if let Some(object) = object {
        let answer = run_script(web, object, time, input, own.engine.rate() as f32);
        match answer {
            Ok(answer) => {
                let mut graph = own.engine.graph();
                graph.unit::<Script>(number).answer(which, answer);
            }
            Err(_) => {
                web.take_exception();
            }
        }
    }
    own.engine.answered();
}

/// Tells a script processor about samples and returns what the program made of
/// them.
fn run_script(
    web: &Web,
    object: Obj,
    time: f64,
    input: &[Vec<f32>],
    rate: f32,
) -> Result<Vec<Vec<f32>>> {
    let has_listener = crate::object::head(&object)
        .and_then(|head| head.listeners().map(|all| !all.is_empty()))
        .unwrap_or(false);
    if !has_listener {
        return Ok(Vec::new());
    }
    let (size, count) = script_sizes(object);
    let input = new_buffer(web, input, size, rate)?;
    let output = new_buffer(web, &vec![vec![0.0; size]; count], size, rate)?;
    let fields = [
        ("playbackTime", Value::number(time)),
        ("inputBuffer", input.into()),
        ("outputBuffer", output.into()),
    ];
    let interface = Interface::named("AudioProcessingEvent");
    let made = new_event(web, interface, "audioprocess", 0, &fields);
    event::dispatch(web, object, made);
    Ok(super::buffer::parts(&output).samples())
}

/// Answers the promise for a module.
pub fn loaded(
    web: &Web,
    number: u32,
    ticket: u32,
    result: std::result::Result<(), (String, String)>,
) {
    let this = web.roots.sounds.borrow().get(&number).copied();
    let Some(this) = this else { return };
    later(web, this, move |web, _, own| {
        let promise = own.modules.borrow_mut().remove(&ticket);
        settle(web, own);
        let Some(promise) = promise else { return };
        let Err((name, message)) = result else {
            return web.resolve_promise(promise, Value::UNDEFINED);
        };
        let error = match name.as_str() {
            "SyntaxError" => web.new_error(ErrorKind::Syntax, &message),
            "TypeError" => web.new_error(ErrorKind::Type, &message),
            _ => crate::error::new_exception(web, &name, &message),
        };
        web.reject_promise(promise, error.into());
    });
}

/// Notes that a processor is being made, which it says once it is.
pub fn await_processor(web: &Web, this: Obj) {
    let own = context(&this);
    own.making.set(own.making.get() + 1);
    web.roots.sounds.borrow_mut().insert(own.number, this);
}

/// Follows that a processor was made, or tells its node why it was not.
pub fn made(web: &Web, number: u32, node: u32, failure: Option<Failure>) {
    if let Some(failure) = failure {
        broken(web, number, node, failure);
    }
    let this = web.roots.sounds.borrow().get(&number).copied();
    let Some(this) = this else { return };
    later(web, this, |web, _, own| {
        own.making.set(own.making.get().saturating_sub(1));
        settle(web, own);
    });
}

/// Tells a node that its processor failed.
pub fn broken(web: &Web, number: u32, node: u32, failure: Failure) {
    let this = web.roots.sounds.borrow().get(&number).copied();
    let Some(this) = this else { return };
    later(web, this, move |web, _, own| {
        let object = own.busy.borrow().get(&node).map(|busy| busy.object);
        let Some(object) = object else { return };
        let fields = [
            ("message", web.text(&failure.message)),
            ("filename", web.text(&failure.name)),
            ("lineno", failure.place.0.into()),
            ("colno", failure.place.1.into()),
        ];
        let interface = Interface::named("ErrorEvent");
        let made = new_event(web, interface, "processorerror", 0, &fields);
        event::dispatch(web, object, made);
    });
}

/// Adds a promise for a module. Returns its number.
pub fn await_module(web: &Web, this: Obj, promise: Obj) -> u32 {
    let own = context(&this);
    let ticket = web.next_number();
    own.modules.borrow_mut().insert(ticket, promise);
    web.roots.sounds.borrow_mut().insert(own.number, this);
    ticket
}

/// Makes an object for a context around its engine.
fn build(
    web: &Web,
    proto: Obj,
    graph: Graph,
    offline: Option<Offline>,
    latency: usize,
    is_mute: bool,
) -> Obj {
    let number = web.next_number();
    let mailbox = Arc::clone(&web.mailbox);
    let tell = move |news| mailbox.put(Any::Sound(Note::Graph(number, news)));
    let rate = graph.rate();
    let engine = match &offline {
        Some(_) => Engine::hasty(graph, tell),
        None => Engine::paced(graph, 2 * latency, sink(rate, is_mute), tell),
    };
    let name = if offline.is_some() {
        "OfflineAudioContext"
    } else {
        "AudioContext"
    };
    let made = Context {
        engine,
        global: web.realm().global,
        number,
        state: Cell::new(State::Suspended),
        is_wanted: Cell::new(false),
        is_moving: Cell::new(false),
        is_halted: Cell::new(false),
        offline,
        busy: RefCell::default(),
        waits: RefCell::default(),
        modules: RefCell::default(),
        making: Cell::new(0),
        wishes: RefCell::default(),
        decoder: RefCell::default(),
        moves: RefCell::default(),
        halts: RefCell::default(),
        latency: latency as f64 / rate,
        is_mute: Cell::new(is_mute),
        waves: RefCell::default(),
        link: RefCell::default(),
        tally: Cell::new(None),
    };
    web.new_platform_with(proto, Interface::named(name), made)
}

/// Returns what makes the sink of a context.
fn sink(rate: f64, is_mute: bool) -> impl Fn() -> Box<dyn Sink> + Send + 'static {
    move || match is_mute {
        true => Box::new(Silent::new(rate as u32, CHANNELS)),
        false => super::sink(rate as u32, CHANNELS),
    }
}

/// Reads how many samples a program wants to have computed at once, given how
/// many the sink takes.
///
/// # Errors
///
/// Fails if there are none or too many.
fn read_size(web: &Web, options: Value, rate: f32, usual: usize) -> Result<usize> {
    let hint = web.field(options, "renderSizeHint");
    let Some(size) = hint.as_number() else {
        let is_hardware = !hint.is_undefined() && web.string(hint) == "hardware";
        return Ok(if is_hardware { usual } else { QUANTUM });
    };
    let most = (LONGEST_QUANTUM * rate).floor();
    if !(1.0..=f64::from(most)).contains(&size) {
        let message =
            format!("The renderSizeHint provided ({size}) is outside the range [1, {most}].");
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    Ok(size as usize)
}

/// Returns how many samples wait between the graph and the sink for the latency
/// a program wants.
fn latency_of(web: &Web, hint: Value, rate: f32) -> usize {
    const SHORT: f32 = 0.01;
    const LONG: f32 = 0.02;
    const USUAL: f32 = 512.0;
    const MOST: usize = 8192;
    if let Some(seconds) = hint.as_number() {
        let wanted = (seconds.max(0.0) * f64::from(rate)).min(MOST as f64) as usize;
        return wanted.div_ceil(QUANTUM).max(1) * QUANTUM;
    }
    let wanted = match web.string(hint).as_str() {
        "balanced" => (SHORT * rate) as usize,
        "playback" => ((LONG * rate) as usize).next_power_of_two(),
        _ => (USUAL * rate / USUAL_RATE).ceil() as usize,
    };
    wanted.max(QUANTUM)
}

/// Fails because the window of a program is gone.
fn check_window(web: &Web) -> Result<()> {
    if web.is_gone(web.realm().global) {
        let message = "The document is not fully active.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    Ok(())
}

/// Reads which sink a program wants: whether nothing is to be heard.
fn read_sink(web: &Web, wanted: Value) -> Result<bool> {
    if wanted.is_object() {
        return Ok(true);
    }
    let name = web.string(wanted);
    if name.is_empty() {
        return Ok(false);
    }
    let message = format!("AudioContext.setSinkId(): failed: the device {name} is not found.");
    Err(web.fail_dom("NotFoundError", &message))
}

/// Makes an `AudioContext`.
fn new_context(web: &Web, proto: Obj, args: &[Value]) -> Result {
    check_window(web)?;
    let options = args[0];
    let rate = number(web, options, "sampleRate", USUAL_RATE.into()) as f32;
    if !RATES.contains(&rate) {
        let message = format!(
            "The hardware sample rate provided ({rate}) is outside the range [3000, 768000]."
        );
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    let is_mute = read_sink(web, web.field(options, "sinkId"))?;
    let latency = latency_of(web, web.field(options, "latencyHint"), rate);
    let size = read_size(web, options, rate, latency)?;
    let this = build(
        web,
        proto,
        Graph::new(rate, CHANNELS, size),
        None,
        latency.max(size),
        is_mute,
    );
    if may_start(web) {
        context(&this).state.set(State::Running);
        remember(web, this, Tally::default());
        begin(web, this);
    }
    Ok(this.into())
}

/// Makes an `OfflineAudioContext`.
fn new_offline(web: &Web, proto: Obj, args: &[Value]) -> Result {
    check_window(web)?;
    let (channels, length, rate) = if args.len() == 1 {
        let read = |name: &str, usual| number(web, args[0], name, usual);
        (
            read("numberOfChannels", 1.0),
            web.field(args[0], "length").as_number(),
            read("sampleRate", 0.0),
        )
    } else {
        let read = |at: usize| args[at].as_number().unwrap_or(0.0);
        (read(0), Some(read(1)), read(2))
    };
    let message = if !(1.0..=MOST_CHANNELS as f64).contains(&channels) {
        format!("The number of channels provided ({channels}) is outside the range [1, 32].")
    } else if length.is_some_and(|length| length < 1.0) {
        "The number of frames provided (0) is less than the minimum bound (1).".to_owned()
    } else if !RATES.contains(&(rate as f32)) {
        format!("The sampleRate provided ({rate}) is outside the range [3000, 768000].")
    } else {
        let offline = Offline {
            channels: channels as usize,
            length: length.map(|length| length as usize),
            stops: RefCell::default(),
            pieces: RefCell::default(),
            asked: Cell::new(0),
            is_paused: Cell::new(false),
        };
        let options = if args.len() == 1 {
            args[0]
        } else {
            Value::UNDEFINED
        };
        let size = read_size(web, options, rate as f32, QUANTUM)?;
        let graph = Graph::new(rate as f32, channels as usize, size);
        return Ok(build(web, proto, graph, Some(offline), size, false).into());
    };
    Err(web.fail_dom("NotSupportedError", &message))
}

/// Fails if nothing can be done with a context anymore.
fn check_open(web: &Web, own: &Context, what: &str) -> Result<()> {
    if web.is_gone(own.global) {
        let message = format!("Cannot {what} a context without a window.");
        return Err(web.fail_dom("InvalidStateError", &message));
    }
    if own.state.get() == State::Closed {
        let message = format!("Cannot {what} a closed AudioContext.");
        return Err(web.fail_dom("InvalidStateError", &message));
    }
    Ok(())
}

/// Lets the clock of an `AudioContext` run as soon as it may.
fn resume(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    check_open(web, own, "resume")?;
    let promise = web.new_promise();
    own.is_halted.set(false);
    if own.is_wanted.get() && own.is_moving.get() {
        web.resolve_promise(promise, Value::UNDEFINED);
        return Ok(promise.into());
    }
    own.waits.borrow_mut().push(promise);
    if may_start(web) {
        begin(web, this);
    }
    Ok(promise.into())
}

/// Lets the clock of an `AudioContext` stand still.
fn suspend(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    check_open(web, own, "suspend")?;
    own.is_halted.set(true);
    if own.waits.borrow().is_empty() {
        halt(web, this);
        enter(web, this, State::Suspended);
        return Ok(Value::UNDEFINED);
    }
    let promise = web.new_promise();
    own.halts.borrow_mut().push(promise);
    halt(web, this);
    later(web, this, |web, this, own| {
        let waits = own.waits.take();
        if own.state.get() == State::Closed || waits.is_empty() {
            return;
        }
        own.state.set(State::Running);
        for promise in waits {
            web.resolve_promise(promise, Value::UNDEFINED);
        }
        event::fire(web, this, "statechange", 0);
    });
    later(web, this, |web, this, own| {
        for promise in own.halts.take() {
            web.resolve_promise(promise, Value::UNDEFINED);
        }
        if own.is_halted.get() && own.state.get() != State::Closed {
            enter(web, this, State::Suspended);
        }
        settle(web, own);
    });
    Ok(promise.into())
}

/// Rejects promises because their context was closed.
fn reject_all(web: &Web, promises: Vec<Obj>) {
    for promise in promises {
        let message = "The AudioContext was closed.";
        let error = crate::error::new_exception(web, "InvalidStateError", message);
        web.reject_promise(promise, error.into());
    }
}

/// Ends an `AudioContext`.
fn close(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    check_open(web, own, "close")?;
    own.close();
    reject_all(web, own.moves.take());
    settle(web, own);
    tell(web, this, "statechange");
    Ok(Value::UNDEFINED)
}

/// Changes the sink of an `AudioContext`.
fn set_sink(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    check_open(web, own, "change the sink of")?;
    let is_mute = read_sink(web, args[0])?;
    let promise = web.new_promise();
    if is_mute == own.is_mute.get() && own.moves.borrow().is_empty() {
        web.resolve_promise(promise, Value::UNDEFINED);
        return Ok(promise.into());
    }
    own.moves.borrow_mut().push(promise);
    web.roots.sounds.borrow_mut().insert(own.number, this);
    later(web, this, move |web, this, own| {
        let promise = {
            let mut moves = own.moves.borrow_mut();
            if moves.is_empty() {
                return;
            }
            moves.remove(0)
        };
        let was_running = own.is_wanted.get();
        if was_running {
            halt(web, this);
            own.state.set(State::Suspended);
            event::fire(web, this, "statechange", 0);
        }
        own.is_mute.set(is_mute);
        crate::object::head(&this)
            .expect("the interface was checked")
            .forget("sinkId");
        let make = sink(own.engine.rate(), is_mute);
        own.engine.change_sink(make);
        web.resolve_promise(promise, Value::UNDEFINED);
        tell(web, this, "sinkchange");
        if was_running && own.state.get() != State::Closed {
            begin(web, this);
        }
        settle(web, own);
    });
    Ok(promise.into())
}

/// Lets a fast context compute the next piece: as many quanta as it takes for
/// the samples a program wants, or all there are.
fn start_rendering(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let offline = own.offline.as_ref().expect("the interface was checked");
    if web.is_gone(own.global) || own.state.get() == State::Closed {
        let message = "cannot call startRendering on an OfflineAudioContext in a stopped state.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let asked = offline.asked.get();
    let left = offline.length.map(|length| length - asked);
    if left == Some(0) {
        let message = "cannot call startRendering after all frames were asked for";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let size = own.engine.size();
    let count = match args[0].as_number() {
        Some(wanted) => (wanted as usize).max(1).next_multiple_of(size),
        None => left.unwrap_or(size),
    };
    let count = left.map_or(count, |left| left.min(count));
    let until = asked + count;
    if !own.engine.render(until as u64, offline.channels, count) {
        let message = "There is not enough memory for the samples.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    offline.asked.set(until);
    let promise = web.new_promise();
    offline.pieces.borrow_mut().push_back((count, promise));
    if !offline.is_paused.get() {
        enter(web, this, State::Running);
        begin(web, this);
    }
    Ok(promise.into())
}

/// Ends a fast context. What it did not compute yet will never be there.
fn close_offline(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    check_open(web, own, "close")?;
    let offline = own.offline.as_ref().expect("the interface was checked");
    let stops = offline.stops.take().into_iter().map(|(_, promise)| promise);
    let waits = own.waits.take();
    own.close();
    for (_, promise) in offline.pieces.take() {
        let message = "The OfflineAudioContext was closed.";
        let error = crate::error::new_exception(web, "AbortError", message);
        web.reject_promise(promise, error.into());
    }
    reject_all(web, stops.chain(waits).collect());
    settle(web, own);
    tell(web, this, "statechange");
    Ok(Value::UNDEFINED)
}

/// Stops the clock of a fast context at a time.
fn suspend_offline(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    let offline = own.offline.as_ref().expect("the interface was checked");
    let time = args[0].as_number().unwrap_or(0.0);
    let rate = own.engine.rate();
    let frame = (time.max(0.0) * rate) as u64;
    let frame = frame.next_multiple_of(own.engine.size() as u64);
    let now = (own.engine.time() * rate).round() as u64;
    let length = offline.length;
    let message = if own.state.get() == State::Closed || web.is_gone(own.global) {
        "the rendering is already finished".to_owned()
    } else if time < 0.0 {
        format!("negative suspend time ({time}) is not allowed")
    } else if let Some(length) = length.filter(|length| time * rate >= *length as f64) {
        format!(
            "cannot schedule a suspend at {time} seconds because it is greater than or equal to the total render duration of {length} frames ({} seconds)",
            length as f64 / rate
        )
    } else if frame < now {
        format!(
            "suspend({time}) failed to suspend at frame {frame} because the rendering already passed it"
        )
    } else if !own.engine.stop_at(frame) {
        format!("cannot schedule more than one suspend at frame {frame} ({time} seconds)")
    } else {
        let promise = web.new_promise();
        offline.stops.borrow_mut().push((frame, promise));
        return Ok(promise.into());
    };
    Err(web.fail_dom("InvalidStateError", &message))
}

/// Lets the clock of a fast context go on.
fn resume_offline(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    let offline = own.offline.as_ref().expect("the interface was checked");
    let is_open = own.state.get() != State::Closed && !web.is_gone(own.global);
    if !is_open || offline.asked.get() == 0 {
        let message = "cannot resume an offline context that has not started";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let promise = web.new_promise();
    if own.is_wanted.get() {
        web.resolve_promise(promise, Value::UNDEFINED);
        return Ok(promise.into());
    }
    own.waits.borrow_mut().push(promise);
    own.state.set(State::Running);
    offline.is_paused.set(false);
    begin(web, this);
    Ok(promise.into())
}

/// Turns a file into an `AudioBuffer` in another thread.
fn decode(web: &Web, this: Obj, args: &[Value]) -> Result {
    let own = context(&this);
    if web.is_gone(own.global) {
        let message = "Cannot decode audio data: The document is no longer active.";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let promise = web.new_promise();
    let wish = Wish {
        promise,
        done: args[1].as_object(),
        failed: args[2].as_object(),
    };
    let ticket = web.next_number();
    own.wishes.borrow_mut().insert(ticket, wish);
    web.roots.sounds.borrow_mut().insert(own.number, this);
    match take_bytes(args[0]) {
        Some(bytes) => {
            let mut decoder = own.decoder.borrow_mut();
            let decoder = decoder.get_or_insert_with(|| start_decoder(web, own));
            if decoder.send((ticket, bytes)).is_err() {
                decoded(web, own.number, ticket, None);
            }
        }
        None => later(web, this, move |web, _, own| {
            let error = ("DataCloneError", "Cannot decode detached ArrayBuffer");
            answer(web, own, ticket, Err(error));
        }),
    }
    Ok(promise.into())
}

/// Starts the thread that decodes the files of a context, one after another.
fn start_decoder(web: &Web, own: &Context) -> Sender<(u32, Vec<u8>)> {
    let (sender, files) = channel::<(u32, Vec<u8>)>();
    let mailbox = Arc::clone(&web.mailbox);
    let number = own.number;
    let rate = own.engine.rate().round() as u32;
    std::thread::spawn(move || {
        for (ticket, bytes) in files {
            let sound = decode_file(bytes, Some(rate));
            mailbox.put(Any::Sound(Note::Decoded(number, ticket, sound)));
        }
    });
    sender
}

/// Hands over a file that was decoded.
pub fn decoded(web: &Web, number: u32, ticket: u32, sound: Option<Sound>) {
    let this = web.roots.sounds.borrow().get(&number).copied();
    let Some(this) = this else { return };
    later(web, this, move |web, _, own| {
        let rate = own.engine.rate() as f32;
        let sound = sound.filter(|sound| !sound.is_empty());
        let made = sound
            .and_then(|sound| new_buffer(web, &sound.channels, sound.len(), rate).ok())
            .ok_or(("EncodingError", "Unable to decode audio data"));
        if made.is_err() {
            web.take_exception();
        }
        answer(web, own, ticket, made);
    });
}

/// Tells who waits for a file what came of it.
fn answer(web: &Web, own: &Context, ticket: u32, made: std::result::Result<Obj, (&str, &str)>) {
    let wish = own.wishes.borrow_mut().remove(&ticket);
    settle(web, own);
    let Some(wish) = wish else { return };
    let undefined = Value::UNDEFINED;
    match made {
        Ok(buffer) => {
            if let Some(done) = wish.done {
                web.invoke(done.into(), undefined, &[buffer.into()]);
            }
            web.resolve_promise(wish.promise, buffer.into());
        }
        Err((name, message)) => {
            let error = crate::error::new_exception(web, name, message);
            web.reject_promise(wish.promise, error.into());
            if let Some(failed) = wish.failed {
                web.invoke(failed.into(), undefined, &[error.into()]);
            }
        }
    }
}

/// Returns the context time that is heard now and the time of the page.
fn timestamp(web: &Web, this: Obj, _: &[Value]) -> Result {
    let own = context(&this);
    let heard = own.engine.heard().filter(|heard| *heard > 0.0);
    let scope = web.scope_of(own.global).filter(|_| heard.is_some());
    let now = scope.map_or(0.0, |scope| scope.now());
    let fields = [
        ("contextTime", Value::number(heard.unwrap_or(0.0))),
        ("performanceTime", Value::number(now)),
    ];
    Ok(web.object_with(&fields).into())
}

/// The data of an `AudioPlaybackStats`: its context.
struct Stats(Obj);

unsafe impl Trace for Stats {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Keeps what was counted of playback until the program that runs is over.
fn remember(web: &Web, of: Obj, counted: Tally) {
    context(&of).tally.set(Some(counted));
    let forget: js::vm::NativeFn = |_, args| {
        if let Some(of) = args.capture(0).as_object() {
            context(&of).tally.set(None);
        }
        Ok(Value::UNDEFINED)
    };
    web.queue_microtask(forget, vec![of.into()]);
}

/// Returns what was counted of playback, which stays the same until the program
/// that runs is over.
fn tally(web: &Web, this: &Obj) -> Tally {
    let of = data::<Stats>(this).expect("the interface was checked").0;
    let own = context(&of);
    if let Some(known) = own.tally.get() {
        return known;
    }
    let made = own.engine.tally();
    remember(web, of, made);
    made
}

/// The attributes of an `AudioPlaybackStats` in order.
const STATS: [&str; 6] = [
    "underrunDuration",
    "underrunEvents",
    "totalDuration",
    "averageLatency",
    "minimumLatency",
    "maximumLatency",
];

/// Returns such an attribute.
fn stat<const AT: usize>(web: &Web, this: Obj, _: &[Value]) -> Result {
    let of = data::<Stats>(&this).expect("the interface was checked").0;
    let played = |own: &Tally| {
        let engine = &context(&of).engine;
        (own.quanta * engine.size() as u64) as f64 / engine.rate()
    };
    let own = tally(web, &this);
    Ok(Value::number(match AT {
        0 => own.missed,
        1 => own.gaps.into(),
        2 => played(&own) + own.missed,
        3 => own.latency(),
        4 => own.least,
        _ => own.most,
    }))
}

impl Web {
    /// Ends the contexts of a window.
    pub fn drop_sounds(&self, global: Obj) {
        self.roots.sounds.borrow_mut().retain(|_, this| {
            let own = context(this);
            let is_gone = own.global == global;
            if is_gone {
                own.close();
            }
            !is_gone
        });
    }

    /// Reports whether a context will certainly tell something.
    pub fn has_busy_sounds(&self) -> bool {
        let sounds = self.roots.sounds.borrow();
        sounds.values().any(|this| context(this).is_awaited())
    }
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "BaseAudioContext",
        &[
            call("destination", |web, this, _| {
                web.kept(this, "destination", || {
                    let own = context(&this);
                    let (limits, count) = match &own.offline {
                        Some(offline) => (Limits::Offline, offline.channels),
                        None => (Limits::Destination(CHANNELS), CHANNELS),
                    };
                    let made = fixed(web, this, "AudioDestinationNode", DESTINATION, limits);
                    set_count(web, made, count.into())?;
                    Ok(made)
                })
            }),
            call("listener", |web, this, _| {
                web.kept(this, "listener", || {
                    let limits = Limits::None;
                    Ok(fixed(web, this, "AudioListener", LISTENER, limits))
                })
            }),
            call("sampleRate", |_, this, _| {
                Ok(Value::number(context(&this).engine.rate()))
            }),
            call("currentTime", |_, this, _| {
                Ok(Value::number(context(&this).engine.time()))
            }),
            call("renderQuantumSize", |_, this, _| {
                Ok(context(&this).engine.size().into())
            }),
            call("state", |web, this, _| {
                let own = context(&this);
                let name = match own.state.get() {
                    _ if web.is_gone(own.global) => "closed",
                    State::Suspended => "suspended",
                    State::Running => "running",
                    State::Closed => "closed",
                };
                Ok(web.text(name))
            }),
            call("audioWorklet", |web, this, _| {
                web.kept(this, "audioWorklet", || Ok(worklet::new(web, this)))
            }),
            call("createBuffer", |web, _, args| {
                let read = |at: usize| args[at].as_number().unwrap_or(0.0);
                silent(web, None, read(0), read(1), read(2))
            }),
            call("decodeAudioData", decode),
        ],
    ),
    (
        "AudioContext",
        &[
            call(NEW, new_context),
            call("baseLatency", |_, this, _| {
                Ok(Value::number(context(&this).latency))
            }),
            call("outputLatency", |_, this, _| {
                Ok(Value::number(context(&this).engine.tally().latency()))
            }),
            call("sinkId", |web, this, _| {
                if !context(&this).is_mute.get() {
                    return Ok(web.text(""));
                }
                web.kept(this, "sinkId", || {
                    Ok(web.new_platform(Interface::named("AudioSinkInfo"), ()))
                })
            }),
            call("playbackStats", |web, this, _| {
                web.kept(this, "playbackStats", || {
                    let interface = Interface::named("AudioPlaybackStats");
                    Ok(web.new_platform(interface, Stats(this)))
                })
            }),
            call("getOutputTimestamp", timestamp),
            call("resume", resume),
            call("suspend", suspend),
            call("close", close),
            call("setSinkId", set_sink),
        ],
    ),
    (
        "OfflineAudioContext",
        &[
            call(NEW, new_offline),
            call("length", |_, this, _| {
                let offline = context(&this).offline.as_ref();
                let length = offline.and_then(|own| own.length);
                Ok(length.map_or(Value::NULL, Value::from))
            }),
            call("startRendering", start_rendering),
            call("suspend", suspend_offline),
            call("resume", resume_offline),
            call("close", close_offline),
        ],
    ),
    (
        "AudioSinkInfo",
        &[call("type", |web, _, _| Ok(web.text("none")))],
    ),
    (
        "AudioDestinationNode",
        &[call("maxChannelCount", |_, this, _| {
            let of = node(&this).context;
            let offline = context(&of).offline.as_ref();
            Ok(offline.map_or(CHANNELS, |own| own.channels).into())
        })],
    ),
    (
        "AudioPlaybackStats",
        &[
            call("underrunDuration", stat::<0>),
            call("underrunEvents", stat::<1>),
            call("totalDuration", stat::<2>),
            call("averageLatency", stat::<3>),
            call("minimumLatency", stat::<4>),
            call("maximumLatency", stat::<5>),
            call("resetLatency", |_, this, _| {
                let of = data::<Stats>(&this).expect("the interface was checked").0;
                context(&of).engine.reset_latency();
                context(&of).tally.set(None);
                Ok(Value::UNDEFINED)
            }),
            call("toJSON", |web, this, _| {
                let made = web.new_object();
                for name in STATS {
                    let key = web.key(name);
                    let value = web.get(this, key)?;
                    web.put(made, key, value, js::shape::Attributes::ALL);
                }
                Ok(made.into())
            }),
        ],
    ),
];
