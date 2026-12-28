//! `AudioWorklet`: processors of programs, which run in a thread of their own.

use super::context::{await_module, await_processor, context, play};
use super::node::{Limits, node, set_options};
use super::nodes::add;
use super::{Note, number, numbers};
use crate::bind::{Class, NEW, call};
use crate::clone::Message;
use crate::error::describe;
use crate::fetching::{Credentials, Mode, Request};
use crate::idl::{Interface, dictionary_named};
use crate::object::data;
use crate::port::{self, End};
use crate::shared::{Mailbox, Note as Any, lock};
use crate::web::Web;
use crate::worker::{Failure, Start};
use audio::graph::engine::Engine;
use audio::graph::remote::Worklet as Unit;
use audio::graph::{Bus, Host, MOST_CHANNELS, Node, Outcome, Output, Param, Rate};
use dom::FastMap;
use gc::{Gc, List, Marker, Trace};
use js::buffer::{Element, ViewData};
use js::object::Obj;
use js::value::{Result, Value};
use js::vm::{ErrorKind, Module};
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Mutex};
use url::Url;

/// A parameter of a processor.
#[derive(Clone)]
struct Descriptor {
    /// The name.
    name: String,
    /// The default, least and largest value.
    values: [f32; 3],
    /// Whether it is read once for a quantum.
    is_slow: bool,
}

/// A kind of processors: its name and parameters.
type Definition = (String, Vec<Descriptor>);

/// The kinds of processors a worklet knows, which its page sees too.
type Registry = Arc<Mutex<Vec<Definition>>>;

/// What the page knows of the thread of a worklet.
pub struct Link {
    /// Its mailbox.
    mailbox: Arc<Mailbox>,
    /// The kinds of processors.
    registry: Registry,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.mailbox.stop();
    }
}

/// What a worklet starts with.
pub struct Seed {
    /// What computes the graph.
    engine: Arc<Engine>,
    /// The kinds of processors.
    registry: Registry,
    /// The mailbox of the page and the number of the context there.
    page: (Arc<Mailbox>, u32),
}

/// A module a worklet is to load.
pub struct Order {
    /// Its number.
    ticket: u32,
    /// The address.
    url: Url,
    /// When cookies are sent.
    credentials: Credentials,
}

/// A processor a worklet is to make.
pub struct Plan {
    /// The number of its node.
    node: u32,
    /// The name of its kind.
    name: String,
    /// The options.
    options: Message,
    /// Its port.
    end: End,
}

/// A processor of a program with what it is given.
struct Processor {
    /// The processor.
    object: Obj,
    /// The names of its parameters.
    names: Vec<String>,
    /// The number of channels of inputs and outputs and the number of values of
    /// parameters, as they were last.
    shape: RefCell<Vec<usize>>,
    /// The arrays for all channels and parameters.
    arrays: RefCell<Vec<Obj>>,
    /// The arguments.
    args: Cell<[Value; 3]>,
}

unsafe impl Trace for Processor {
    fn trace(&self, marker: &mut Marker) {
        self.object.trace(marker);
        self.arrays.borrow().trace(marker);
        for value in self.args.get() {
            value.trace(marker);
        }
    }
}

/// What only the global object of an audio worklet has.
pub struct Own {
    /// What it was started with.
    seed: Seed,
    /// The constructors of processors by name.
    classes: RefCell<Vec<(String, Obj)>>,
    /// The processors by the number of their node.
    processors: RefCell<FastMap<u32, Gc<Processor>>>,
    /// The port of the processor that is being made.
    port: Cell<Option<Obj>>,
    /// Whether it is known when to compute next.
    is_due: Cell<bool>,
}

unsafe impl Trace for Own {
    fn trace(&self, marker: &mut Marker) {
        for (_, class) in &*self.classes.borrow() {
            class.trace(marker);
        }
        for processor in self.processors.borrow().values() {
            processor.trace(marker);
        }
        self.port.trace(marker);
    }
}

impl Own {
    /// Makes the state of a new worklet, which computes from now on. `mailbox`
    /// is its own.
    pub fn new(seed: Seed, mailbox: &Arc<Mailbox>) -> Own {
        let mailbox = Arc::clone(mailbox);
        let wake = move || mailbox.put(Any::Sound(Note::Compute));
        seed.engine.hand_over(wake);
        Own {
            seed,
            classes: RefCell::default(),
            processors: RefCell::default(),
            port: Cell::new(None),
            is_due: Cell::new(false),
        }
    }

    /// Tells the page something.
    fn tell(&self, note: Note) {
        self.seed.page.0.put(Any::Sound(note));
    }
}

/// Returns the state of the worklet that runs.
fn own(web: &Web) -> &Own {
    let own = web.scope().worker().audio.as_ref();
    own.expect("only audio worklets are told so")
}

/// Makes the `AudioWorklet` of a context.
pub fn new(web: &Web, of: Obj) -> Obj {
    web.new_platform(Interface::named("AudioWorklet"), Holder(of))
}

/// An object that belongs to another.
struct Holder(Obj);

unsafe impl Trace for Holder {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns what a holder holds.
fn held(object: &Obj) -> Obj {
    data::<Holder>(object).expect("the interface was checked").0
}

/// Returns the map behind an `AudioParamMap`.
pub fn params(object: &Obj) -> Obj {
    held(object)
}

/// Loads a module into the worklet of a context.
fn add_module(web: &Web, this: Obj, args: &[Value]) -> Result {
    let of = held(&this);
    let own = context(&of);
    let document = web.document();
    let text = web.string(args[0]);
    let Some(url) = web.resolve_url(document, &text) else {
        let message = format!("'{text}' is not a valid URL.");
        return Err(web.fail_dom("SyntaxError", &message));
    };
    if web.is_gone(own.global) {
        let message = "This frame is already detached";
        return Err(web.fail_dom("InvalidStateError", message));
    }
    let promise = web.new_promise();
    let wanted = crate::csp::Use::Load {
        destination: "script",
        url: &url,
        nonce: "",
        is_parsed: false,
    };
    if !web.allows(document, None, wanted) {
        let message = "Unable to load a worklet's module.";
        return Err(web.fail_dom("AbortError", message));
    }
    let credentials = match web.string_field(args[1], "credentials").as_deref() {
        Some("omit") => Credentials::Omit,
        Some("include") => Credentials::Include,
        _ => Credentials::SameOrigin,
    };
    let mut link = own.link.borrow_mut();
    let link = link.get_or_insert_with(|| {
        let registry = Registry::default();
        let seed = Seed {
            engine: Arc::clone(&own.engine),
            registry: Arc::clone(&registry),
            page: (Arc::clone(&web.mailbox), own.number),
        };
        let mailbox = Arc::<Mailbox>::default();
        let start = Start::audio(web, Arc::clone(&mailbox), seed);
        web.client.spawn(start);
        Link { mailbox, registry }
    });
    let ticket = await_module(web, of, promise);
    let order = Order {
        ticket,
        url,
        credentials,
    };
    link.mailbox.put(Any::Sound(Note::Load(order)));
    Ok(promise.into())
}

/// Loads a module and what it needs, and runs it.
pub fn load(web: &Web, order: Order) {
    let Order {
        ticket,
        url,
        credentials,
    } = order;
    let key = (
        web.realm().global.as_ptr() as usize,
        String::new(),
        url.to_string(),
    );
    if web.roots.modules.borrow().contains_key(&key) {
        return answer(web, ticket, Ok(()));
    }
    let mut request: Request = web.request(web.document(), url, "audioworklet");
    request.mode = Mode::Cors;
    request.credentials = credentials;
    web.fetch(request, Vec::new(), move |web, _, outcome| {
        let response = outcome.ok().filter(crate::worker::is_script);
        let Some(response) = response else {
            let message = "Unable to load a worklet's module.";
            return answer(web, ticket, Err(("AbortError", message.to_owned())));
        };
        let name = response.url.to_string();
        let text = encoding::decode(&response.body, encoding::Encoding::UTF_8);
        let Ok(module) = web.parse_module(text.as_bytes(), &name, 1) else {
            return refuse(web, ticket);
        };
        web.roots.modules.borrow_mut().insert(key, module);
        let ready = web.load_requests(module);
        let captures = vec![Value::cell(module), ticket.into()];
        let done: js::vm::NativeFn = |vm, args| {
            let web = Web::of(vm);
            let module = unsafe { args.capture(0).cast::<Module>() };
            let ticket = args.capture(1).as_number().unwrap_or(0.0) as u32;
            web.queue_task(vec![module.erase()], move |web, held| {
                let module: Gc<Module> = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                if web.link(module).is_err() {
                    return refuse(web, ticket);
                }
                web.enter(web.realm(), || Ok(web.evaluate(module)));
                answer(web, ticket, Ok(()));
            });
            Ok(Value::UNDEFINED)
        };
        let failed: js::vm::NativeFn = |vm, args| {
            let ticket = args.capture(1).as_number().unwrap_or(0.0) as u32;
            let message = "Unable to load a worklet's module.";
            answer(Web::of(vm), ticket, Err(("AbortError", message.to_owned())));
            Ok(Value::UNDEFINED)
        };
        let done = web.new_native(web.key(""), 0, done, captures.clone());
        let failed = web.new_native(web.key(""), 1, failed, captures);
        web.then(ready, done.into(), failed.into());
        web.checkpoint();
    });
}

/// Tells the page why a module cannot run, which was thrown.
fn refuse(web: &Web, ticket: u32) {
    let error = web.take_exception();
    let (message, ..) = describe(web, error);
    let message = message.split_once(": ").map_or("", |(_, rest)| rest);
    answer(web, ticket, Err(("SyntaxError", message.to_owned())));
}

/// Tells the page whether a module ran.
fn answer(web: &Web, ticket: u32, result: std::result::Result<(), (&str, String)>) {
    let own = own(web);
    let result = result.map_err(|(name, message)| (name.to_owned(), message));
    own.tell(Note::Loaded(own.seed.page.1, ticket, result));
}

/// Reads the parameters a class of processors describes.
fn read_descriptors(web: &Web, class: Obj) -> Result<Vec<Descriptor>> {
    let given = web.get(class, web.key("parameterDescriptors"))?;
    let mut all: Vec<Descriptor> = Vec::new();
    if given.is_undefined() {
        return Ok(all);
    }
    if !given.is_object() || web.get_method(given, web.state.keys.iterator)?.is_none() {
        let message = "The parameterDescriptors are not iterable.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let kind = dictionary_named("AudioParamDescriptor").expect("the interfaces name it");
    let (iterator, next) = web.get_iterator(given)?;
    while let Some(own) = web.next_value(iterator, next)? {
        let own = web.convert_dictionary(kind, own)?;
        let read = |name: &str, usual| super::number(web, own, name, usual) as f32;
        let made = Descriptor {
            name: web.string_field(own, "name").unwrap_or_default(),
            values: [
                read("defaultValue", 0.0),
                read("minValue", (-f32::MAX).into()),
                read("maxValue", f32::MAX.into()),
            ],
            is_slow: web.string_field(own, "automationRate").as_deref() == Some("k-rate"),
        };
        if all.iter().any(|other| other.name == made.name) {
            let message = format!("The parameter '{}' is described twice.", made.name);
            return Err(web.fail_dom("NotSupportedError", &message));
        }
        let [usual, least, most] = made.values;
        if !(least..=most).contains(&usual) {
            let message = format!(
                "The default of the parameter '{}' is outside of its range.",
                made.name
            );
            return Err(web.fail_dom("InvalidStateError", &message));
        }
        all.push(made);
    }
    Ok(all)
}

/// Defines a kind of processors.
fn register(web: &Web, _: Obj, args: &[Value]) -> Result {
    let own = own(web);
    let name = web.string(args[0]);
    if name.is_empty() {
        let message = "The processor name cannot be empty.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    if own.classes.borrow().iter().any(|(known, _)| *known == name) {
        let message =
            format!("An AudioWorkletProcessor with name:\"{name}\" is already registered.");
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    let class = args[1].as_object().filter(|class| class.is_constructor());
    let Some(class) = class else {
        let message = "The provided class definition is not a constructor.";
        return Err(web.fail(ErrorKind::Type, message));
    };
    if !web.get(class, web.state.keys.prototype)?.is_object() {
        let message = "The provided class definition has no prototype.";
        return Err(web.fail(ErrorKind::Type, message));
    }
    let params = read_descriptors(web, class)?;
    lock(&own.seed.registry).push((name.clone(), params));
    own.classes.borrow_mut().push((name, class));
    Ok(Value::UNDEFINED)
}

/// Makes a processor in a task.
pub fn make(web: &Web, plan: Plan) {
    let global = web.realm().global;
    web.queue_task(vec![global.erase()], move |web, _| {
        let own = own(web);
        let number = plan.node;
        web.enter(web.realm(), || {
            let result = construct(web, own, plan);
            own.port.set(None);
            let result = result.map_err(|_| {
                own.seed.engine.graph().unit::<Unit>(number).fail();
                failure(web)
            });
            let (failure, error) = result.err().unzip();
            own.tell(Note::Made(own.seed.page.1, number, failure));
            error.map_or(Ok(()), |error| Err(web.throw(error)))
        });
    });
}

/// Calls the constructor of a processor.
fn construct(web: &Web, own: &Own, plan: Plan) -> Result<()> {
    let classes = own.classes.borrow();
    let class = classes.iter().find(|(name, _)| *name == plan.name);
    let class = class.map(|(_, class)| *class);
    drop(classes);
    let Some(class) = class else {
        return Err(web.fail(ErrorKind::Type, "There is no such processor"));
    };
    own.port.set(Some(port::attach(web, plan.end)));
    let (options, _) = plan.options.unpack(web)?;
    let made = web.construct(class.into(), &[options], class.into())?;
    let made = made.as_object().filter(|made| data::<Port>(made).is_some());
    let Some(object) = made else {
        let message = "The constructor returned something else than a processor.";
        return Err(web.fail(ErrorKind::Type, message));
    };
    let registry = lock(&own.seed.registry);
    let found = registry.iter().find(|(name, _)| *name == plan.name);
    let params = found.map_or(&[][..], |(_, params)| params);
    let processor = Processor {
        object,
        names: params.iter().map(|own| own.name.clone()).collect(),
        shape: RefCell::default(),
        arrays: RefCell::default(),
        args: Cell::new([Value::UNDEFINED; 3]),
    };
    drop(registry);
    let processor = web.heap.alloc(processor);
    own.processors.borrow_mut().insert(plan.node, processor);
    Ok(())
}

/// Takes what a processor threw, and what the page is told of it.
fn failure(web: &Web) -> (Failure, Value) {
    let error = web.take_exception();
    let (message, name, line, column) = describe(web, error);
    let failure = Failure {
        message: format!("Uncaught {message}"),
        name,
        place: (line, column),
    };
    (failure, error)
}

/// Tells the page about what a processor threw, which is thrown again.
fn broken(web: &Web, own: &Own, number: u32) -> js::value::Thrown {
    let (failure, error) = failure(web);
    own.tell(Note::Broken(own.seed.page.1, number, failure));
    web.throw(error)
}

/// Computes what is due in a task, and again when more is.
pub fn compute(web: &Web) {
    if own(web).is_due.replace(true) {
        return;
    }
    let global = web.realm().global;
    web.queue_task(vec![global.erase()], |web, _| step(web));
}

/// Computes what is due.
fn step(web: &Web) {
    let own = own(web);
    own.is_due.set(false);
    let wait = own.seed.engine.step(&mut Runner { web, own });
    if let Some(wait) = wait
        && !own.is_due.replace(true)
    {
        let global = web.realm().global;
        web.queue_timer(wait, 0, vec![global.erase()], |web, _| step(web));
    }
}

/// Runs the processors of a worklet for its engine.
struct Runner<'a> {
    /// The engine of the program.
    web: &'a Web,
    /// The state of the worklet.
    own: &'a Own,
}

impl Host for Runner<'_> {
    fn process(
        &mut self,
        number: u32,
        inputs: &[&Bus],
        outputs: &mut [Output],
        params: &[Param],
    ) -> Outcome {
        let processor = self.own.processors.borrow().get(&number).copied();
        let Some(processor) = processor else {
            return Outcome::Missing;
        };
        let web = self.web;
        let result = web.enter(web.realm(), || {
            let result = run(web, &processor, inputs, outputs, params);
            result.map_err(|_| broken(web, self.own, number))
        });
        match result {
            Some(true) => Outcome::Alive,
            Some(false) => Outcome::Idle,
            None => Outcome::Failed,
        }
    }

    fn forget(&mut self, number: u32) {
        self.own.processors.borrow_mut().remove(&number);
    }
}

/// Lets a processor compute a quantum. Returns whether it wants to go on
/// without input.
fn run(
    web: &Web,
    processor: &Processor,
    inputs: &[&Bus],
    outputs: &mut [Output],
    params: &[Param],
) -> Result<bool> {
    let counts = inputs
        .iter()
        .map(|bus| if bus.is_active { bus.count() } else { 0 });
    let values = params
        .iter()
        .map(|own| own.varying().map_or(1, |own| own.len()));
    let shape: Vec<usize> = counts
        .chain(outputs.iter().map(|output| output.bus.count()))
        .chain(values)
        .collect();
    let is_whole = |array: &Obj| {
        let view = array.data::<ViewData>();
        view.and_then(ViewData::count).unwrap_or(0) > 0
    };
    if *processor.shape.borrow() != shape || !processor.arrays.borrow().iter().all(is_whole) {
        let size = own(web).seed.engine.size();
        arrange(web, processor, shape, (inputs.len(), outputs.len()), size)?;
    }
    let [first, second, third] = processor.args.get();
    let arrays = List::from_vec(&web.heap, processor.arrays.borrow().clone());
    let mut rest = arrays.iter();
    for bus in inputs.iter().filter(|bus| bus.is_active) {
        for (block, array) in bus.channels().iter().zip(&mut rest) {
            super::buffer::put_floats((*array).into(), block);
        }
    }
    let count: usize = outputs.iter().map(|output| output.bus.count()).sum();
    let places: Vec<Obj> = rest.by_ref().take(count).copied().collect();
    for array in &places {
        super::buffer::clear((*array).into());
    }
    for (own, array) in params.iter().zip(rest) {
        match own.varying() {
            Some(values) => super::buffer::put_floats((*array).into(), values),
            None => super::buffer::put_floats((*array).into(), &[own.first()]),
        }
    }
    let object = processor.object;
    let function = web.get(object, web.key("process"))?;
    let result = web.call(function, object.into(), &[first, second, third])?;
    let mut places = arrays.iter().skip(arrays.len() - params.len() - count);
    for output in outputs {
        let count = output.bus.count();
        for (block, array) in output.bus.open(count).iter_mut().zip(&mut places) {
            let samples = super::buffer::floats((*array).into());
            for (own, sample) in block.iter_mut().zip(samples) {
                *own = sample;
            }
        }
    }
    Ok(js::vm::Vm::to_bool(result))
}

/// Makes an object or array of the engine impossible to change.
fn lock_down(web: &Web, object: Obj) {
    object.prevent_extensions(web);
    web.freeze(object);
}

/// Makes the arguments of a processor for numbers of channels and values, and
/// quanta of a size.
fn arrange(
    web: &Web,
    processor: &Processor,
    shape: Vec<usize>,
    (inputs, outputs): (usize, usize),
    size: usize,
) -> Result<()> {
    let mut arrays: List<'_, Obj> = List::new(&web.heap);
    let lists = [web.new_array(&[]), web.new_array(&[]), web.new_object()];
    for (at, count) in shape.iter().enumerate() {
        if at >= inputs + outputs {
            let array = web.new_typed_of(Element::Float32, *count, None)?;
            arrays.push(array);
            let key = web.key_from(&processor.names[at - inputs - outputs]);
            if !web.set(lists[2], key, array.into(), lists[2].into())? {
                let message = "The parameters of the processor cannot be stored.";
                return Err(web.fail(ErrorKind::Type, message));
            }
            continue;
        }
        let port = web.new_array(&[]);
        for _ in 0..*count {
            let array = web.new_typed_of(Element::Float32, size, None)?;
            arrays.push(array);
            web.push(port, array.into());
        }
        lock_down(web, port);
        web.push(lists[usize::from(at >= inputs)], port.into());
    }
    for list in lists {
        lock_down(web, list);
    }
    processor.args.set(lists.map(Value::from));
    *processor.arrays.borrow_mut() = arrays.to_vec();
    *processor.shape.borrow_mut() = shape;
    Ok(())
}

/// Returns how many channels the outputs of a node have, or nothing if the only
/// one follows the only input.
fn output_counts(web: &Web, options: Value, outputs: usize) -> Result<Vec<usize>> {
    let given = web.field(options, "outputChannelCount");
    if given.is_undefined() {
        return Ok(Vec::new());
    }
    let counts = numbers(given);
    if counts.len() != outputs {
        let message = format!(
            "AudioWorkletNode cannot be created: Length of specified 'outputChannelCount' ({}) does not match the given number of outputs ({outputs}).",
            counts.len()
        );
        return Err(web.fail_dom("IndexSizeError", &message));
    }
    let most = MOST_CHANNELS as f64;
    if let Some(count) = counts.iter().find(|own| !(1.0..=most).contains(*own)) {
        let message = format!("The channel count provided ({count}) is outside the range [1, 32].");
        return Err(web.fail_dom("NotSupportedError", &message));
    }
    Ok(counts.iter().map(|count| *count as usize).collect())
}

/// Makes an `AudioWorkletNode`.
fn new_node(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let of = args[0].as_object().expect("it was converted");
    let (name, options) = (web.string(args[1]), args[2]);
    let found = context(&of).link.borrow().as_ref().and_then(|link| {
        let registry = lock(&link.registry);
        let found = registry.iter().find(|(known, _)| *known == name);
        found.map(|(_, params)| (params.clone(), Arc::clone(&link.mailbox)))
    });
    let Some((described, mailbox)) = found else {
        let message = format!(
            "AudioWorkletNode cannot be created: The node name '{name}' is not defined in AudioWorkletGlobalScope."
        );
        return Err(web.fail_dom("InvalidStateError", &message));
    };
    let inputs = number(web, options, "numberOfInputs", 1.0) as usize;
    let outputs = number(web, options, "numberOfOutputs", 1.0) as usize;
    if inputs == 0 && outputs == 0 {
        let message = "AudioWorkletNode cannot be created: Number of inputs and number of outputs cannot be both zero.";
        return Err(web.fail_dom("NotSupportedError", message));
    }
    let counts = output_counts(web, options, outputs)?;
    let given = web.object_with(&[]);
    if let Some(pairs) = web.field(options, "parameterData").as_object() {
        for [name, value] in pairs.dense().as_chunks::<2>().0 {
            let key = web.to_key(*name)?;
            web.put(given, key, *value, js::shape::Attributes::ALL);
        }
    }
    let make = |own: &Descriptor| -> Param {
        let [usual, least, most] = own.values;
        let value = number(web, given.into(), &own.name, usual.into()) as f32;
        let mut made = Param::new(value.clamp(least, most), least, most);
        made.default = usual;
        if own.is_slow {
            made.rate = Rate::Control;
        }
        made
    };
    let params = described.iter().map(make).collect();
    let copy = web.new_object();
    let all = js::shape::Attributes::ALL;
    let given_data = !web.field(options, "parameterData").is_undefined();
    web.put(copy, web.key("numberOfInputs"), inputs.into(), all);
    web.put(copy, web.key("numberOfOutputs"), outputs.into(), all);
    if given_data {
        web.put(copy, web.key("parameterData"), given.into(), all);
    }
    let names = [
        "outputChannelCount",
        "processorOptions",
        "channelCount",
        "channelCountMode",
        "channelInterpretation",
    ];
    for name in names {
        let value = web.field(options, name);
        if !value.is_undefined() {
            web.put(copy, web.key(name), value, all);
        }
    }
    let message = Message::pack(web, copy.into(), &[])?;
    let interface = Interface::named("AudioWorkletNode");
    let made = Node::new(Unit::new(counts), inputs, outputs, params);
    let object = add(web, Some(proto), interface, of, Limits::None, made);
    set_options(web, object, options)?;
    let map = web.new_collection(true);
    let head = crate::object::head(&object).expect("just made");
    let holder = web.new_platform(Interface::named("AudioParamMap"), Holder(map));
    head.keep("parameters", holder.into());
    for (at, own) in described.iter().enumerate() {
        let name = web.text(&own.name);
        let made = web.new_platform(
            Interface::named("AudioParam"),
            super::param::ParamParts::new(object, at as u32),
        );
        web.add_entry(map, name, made.into());
    }
    let (near, far) = End::pair();
    head.keep("port", port::attach(web, near).into());
    let number = node(&object).number;
    let plan = Plan {
        node: number,
        name,
        options: message,
        end: far,
    };
    await_processor(web, of);
    mailbox.put(Any::Sound(Note::Make(Box::new(plan))));
    play(web, of, number, object, true);
    Ok(object.into())
}

/// The data of an `AudioWorkletProcessor`: its port.
struct Port(Obj);

unsafe impl Trace for Port {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Returns a value the constructor kept with a node.
fn kept(this: Obj, name: &str) -> Value {
    crate::object::head(&this)
        .and_then(|head| head.kept(name))
        .unwrap_or(Value::UNDEFINED)
}

/// The members.
pub const CLASSES: &[Class] = &[
    ("Worklet", &[call("addModule", add_module)]),
    ("AudioWorklet", &[]),
    ("WorkletGlobalScope", &[]),
    (
        "AudioWorkletNode",
        &[
            call(NEW, new_node),
            call("parameters", |_, this, _| Ok(kept(this, "parameters"))),
            call("port", |_, this, _| Ok(kept(this, "port"))),
        ],
    ),
    (
        "AudioWorkletGlobalScope",
        &[
            call("registerProcessor", register),
            call("currentFrame", |web, _, _| {
                let engine = &own(web).seed.engine;
                let frame = (engine.time() * engine.rate()).round();
                Ok(Value::number(frame))
            }),
            call("currentTime", |web, _, _| {
                Ok(Value::number(own(web).seed.engine.time()))
            }),
            call("renderQuantumSize", |web, _, _| {
                Ok(own(web).seed.engine.size().into())
            }),
            call("sampleRate", |web, _, _| {
                Ok(Value::number(own(web).seed.engine.rate()))
            }),
        ],
    ),
    (
        "AudioWorkletProcessor",
        &[
            call(NEW, |web, proto, _| {
                let Some(port) = own(web).port.take() else {
                    let message = "Illegal constructor";
                    return Err(web.fail(ErrorKind::Type, message));
                };
                let interface = Interface::named("AudioWorkletProcessor");
                Ok(web.new_platform_with(proto, interface, Port(port)).into())
            }),
            call("port", |_, this, _| {
                let own = data::<Port>(&this).expect("the interface was checked");
                Ok(own.0.into())
            }),
        ],
    ),
];
