//! Nodes that make and change sound, connected to each other, as programs of
//! pages build them. A [`Graph`] computes a few samples of all of them at once;
//! an [`engine::Engine`] does so at the pace of a clock or as fast as it can.

pub mod analyser;
pub mod biquad;
pub mod buffer;
pub mod bus;
pub mod compressor;
pub mod convolver;
pub mod delay;
pub mod engine;
pub mod head;
pub mod iir;
pub mod oscillator;
pub mod panner;
pub mod param;
pub mod plain;
pub mod remote;
pub mod schedule;
pub mod shaper;
pub mod spectrum;
#[cfg(test)]
mod tests;

pub use bus::{Block, Bus, MOST_CHANNELS, Meaning, QUANTUM};
pub use param::{Param, Rate};

use std::any::Any;

/// The number of the node whose input is what is heard.
pub const DESTINATION: u32 = 0;
/// The number of the node whose parameters say where the listener is.
pub const LISTENER: u32 = 1;
/// How many quanta pass between looks for nodes nobody needs anymore.
const SWEEP: u64 = 64;

/// How the number of channels of an input is found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// It is the largest of what is connected.
    #[default]
    Max,
    /// It is the largest of what is connected, but not more than a number.
    ClampedMax,
    /// It is always the same.
    Explicit,
}

/// Something the page is told.
#[derive(Debug, PartialEq)]
pub enum News {
    /// A source came to its end.
    Ended(u32),
    /// The first quantum was computed after the clock was started.
    Started,
    /// The clock of a context that computes as fast as it can stopped at a
    /// frame.
    Suspended(u64),
    /// The samples of a piece were computed.
    Rendered(Vec<Vec<f32>>),
    /// A script is to compute samples: the node, which of its buffers, when they
    /// will be heard and what came in.
    Script(u32, usize, f64, Vec<Vec<f32>>),
    /// The program of a node does nothing anymore.
    Finished(u32),
}

/// What a processor of a program did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It is not there yet.
    Missing,
    /// It wants to go on without input.
    Alive,
    /// It is needed only while there is input.
    Idle,
    /// It failed and is never asked again.
    Failed,
}

/// Runs processors that programs of pages define.
pub trait Host {
    /// Lets the processor of a node compute a quantum.
    fn process(
        &mut self,
        node: u32,
        inputs: &[&Bus],
        outputs: &mut [Output],
        params: &[Param],
    ) -> Outcome;

    /// Notes that a node is gone.
    fn forget(&mut self, node: u32);
}

/// A host without processors.
pub struct NoHost;

impl Host for NoHost {
    fn process(&mut self, _: u32, _: &[&Bus], _: &mut [Output], _: &[Param]) -> Outcome {
        Outcome::Missing
    }

    fn forget(&mut self, _: u32) {}
}

/// What nodes know while they compute.
pub struct Env<'a> {
    /// The number of the node.
    pub node: u32,
    /// The first sample.
    pub frame: u64,
    /// Samples in a second.
    pub rate: f64,
    /// How many samples a quantum has.
    pub size: usize,
    /// What the page is told.
    pub news: &'a mut Vec<News>,
    /// Runs processors of programs.
    pub host: &'a mut dyn Host,
    /// The parameters of the listener.
    pub ear: &'a [Param],
}

/// What a node computes with.
pub struct Io<'a> {
    /// What comes in, one for each input. An input without anything that works
    /// has one silent channel and is not active.
    pub inputs: &'a [&'a Bus],
    /// Where the samples go.
    pub outputs: &'a mut [Output],
    /// The parameters.
    pub params: &'a mut [Param],
}

/// What a node does.
pub trait Unit: Any + Send {
    /// Computes a quantum. Returns whether what comes out counts as something
    /// that works.
    fn process(&mut self, io: Io<'_>, env: &mut Env<'_>) -> bool;

    /// Returns for how many seconds something may come out after nothing comes
    /// in anymore.
    fn tail(&self) -> f64 {
        0.0
    }

    /// Reports whether it works without input.
    fn is_source(&self) -> bool {
        false
    }

    /// Reports whether it works though nothing is connected to it and nobody
    /// holds it.
    fn is_busy(&self) -> bool {
        false
    }

    /// Reports whether it is to compute though it does not lead anywhere.
    fn is_drawn(&self) -> bool {
        false
    }

    /// Reports whether it must know where the listener is.
    fn has_ear(&self) -> bool {
        false
    }

    /// Follows the clock while it leads nowhere. Returns whether it ended.
    fn idle(&mut self, _: &Env<'_>, _: &[Param]) -> bool {
        false
    }
}

/// Where a connection ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    /// At an input.
    Input(u32),
    /// At a parameter.
    Param(u32),
}

/// What comes out of a node.
#[derive(Debug, Default)]
pub struct Output {
    /// The samples of the last quantum.
    pub bus: Bus,
    /// What it is connected to.
    targets: Vec<(u32, Port)>,
}

/// A node with its connections.
pub struct Node {
    /// What it does.
    unit: Box<dyn Unit>,
    /// The outputs connected to each input.
    inputs: Vec<Vec<(u32, u32)>>,
    /// The outputs.
    outputs: Vec<Output>,
    /// The parameters.
    pub params: Vec<Param>,
    /// The number of channels the mode is about.
    pub count: usize,
    /// How the number of channels of inputs is found.
    pub mode: Mode,
    /// What the channels stand for.
    pub meaning: Meaning,
    /// Whether a program may still use it.
    is_held: bool,
    /// Until when it works without input.
    until: u64,
    /// When anything could be heard in it last, if nobody holds it.
    loud: u64,
}

impl Node {
    /// Makes a node with a number of inputs and outputs.
    pub fn new(unit: impl Unit, inputs: usize, outputs: usize, params: Vec<Param>) -> Node {
        let make = |_| Output {
            bus: Bus::default(),
            targets: Vec::new(),
        };
        Node {
            unit: Box::new(unit),
            inputs: vec![Vec::new(); inputs],
            outputs: (0..outputs).map(make).collect(),
            params,
            count: 2,
            mode: Mode::Max,
            meaning: Meaning::Speakers,
            is_held: true,
            until: 0,
            loud: 0,
        }
    }

    /// Sets how the number of channels is found.
    pub fn with(mut self, count: usize, mode: Mode, meaning: Meaning) -> Node {
        (self.count, self.mode, self.meaning) = (count, mode, meaning);
        self
    }

    /// Returns the numbers of inputs and outputs.
    pub fn ports(&self) -> (u32, u32) {
        (self.inputs.len() as u32, self.outputs.len() as u32)
    }

    /// Makes room for quanta of a size.
    fn sized(mut self, size: usize) -> Box<Node> {
        for output in &mut self.outputs {
            output.bus = Bus::new(1, size);
        }
        Box::new(self)
    }

    /// Computes for how many frames something may still come out.
    fn tail(&self, rate: f64) -> u64 {
        (self.unit.tail() * rate) as u64
    }
}

/// Nodes and their connections.
pub struct Graph {
    /// Samples in a second.
    rate: f64,
    /// How many samples a quantum has.
    size: usize,
    /// The first sample of the next quantum.
    frame: u64,
    /// The nodes by number.
    nodes: Vec<Option<Box<Node>>>,
    /// Numbers that are not used.
    free: Vec<u32>,
    /// The nodes in the order in which they compute.
    order: Vec<u32>,
    /// The sources that lead nowhere.
    lost: Vec<u32>,
    /// Whether the order must be found again.
    is_stale: bool,
    /// How many nodes nobody holds.
    loose: usize,
    /// Sums of what is connected to inputs.
    sums: Vec<Bus>,
    /// The sum of what is connected to a parameter.
    sum: Bus,
    /// What the page is told.
    pub news: Vec<News>,
}

/// Passes on what comes in.
struct Through;

impl Unit for Through {
    fn process(&mut self, io: Io<'_>, _: &mut Env<'_>) -> bool {
        io.outputs[0].bus.copy(io.inputs[0]);
        true
    }
}

/// Holds the parameters that say where the listener is.
struct Listener;

impl Unit for Listener {
    fn process(&mut self, _: Io<'_>, _: &mut Env<'_>) -> bool {
        true
    }
}

impl Graph {
    /// Makes a graph with a destination and a listener that computes `size`
    /// samples at once.
    pub fn new(rate: f32, channels: usize, size: usize) -> Graph {
        let end = Node::new(Through, 1, 1, Vec::new());
        let end = end.with(channels, Mode::Explicit, Meaning::Speakers);
        let place = [0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0];
        let place = place.map(|value| Param::new(value, f32::MIN, f32::MAX));
        let listener = Node::new(Listener, 0, 0, place.into());
        Graph {
            rate: rate.into(),
            size,
            frame: 0,
            nodes: vec![Some(end.sized(size)), Some(listener.sized(size))],
            free: Vec::new(),
            order: Vec::new(),
            lost: Vec::new(),
            is_stale: true,
            loose: 0,
            sums: Vec::new(),
            sum: Bus::new(1, size),
            news: Vec::new(),
        }
    }

    /// Returns how many samples a second has.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Returns how many samples a quantum has.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Returns the first sample of the next quantum.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Returns the time of the next quantum in seconds.
    pub fn time(&self) -> f64 {
        self.frame as f64 / self.rate
    }

    /// Returns how many nodes there are.
    pub fn len(&self) -> usize {
        self.nodes.len() - self.free.len()
    }

    /// Reports whether there are no nodes, which is never so.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Adds a node and returns its number.
    pub fn add(&mut self, node: Node) -> u32 {
        self.is_stale = true;
        let node = node.sized(self.size);
        if let Some(number) = self.free.pop() {
            self.nodes[number as usize] = Some(node);
            return number;
        }
        self.nodes.push(Some(node));
        self.nodes.len() as u32 - 1
    }

    /// Returns a node.
    ///
    /// # Panics
    ///
    /// Panics if there is none with that number.
    pub fn node(&mut self, number: u32) -> &mut Node {
        self.nodes[number as usize]
            .as_mut()
            .expect("nodes that are held stay")
    }

    /// Returns what a node does.
    ///
    /// # Panics
    ///
    /// Panics if it does something else.
    pub fn unit<T: Unit>(&mut self, number: u32) -> &mut T {
        let unit: &mut dyn Any = &mut *self.node(number).unit;
        unit.downcast_mut().expect("the kind of the node is known")
    }

    /// Notes that what a node wants changed.
    pub fn touch(&mut self) {
        self.is_stale = true;
    }

    /// Notes that no program can use a node anymore.
    pub fn release(&mut self, number: u32) {
        let node = self.node(number);
        if std::mem::replace(&mut node.is_held, false) {
            node.loud = u64::MAX;
            self.loose += 1;
        }
    }

    /// Connects an output to an input or a parameter.
    pub fn connect(&mut self, from: u32, output: u32, to: u32, port: Port) {
        let targets = &mut self.node(from).outputs[output as usize].targets;
        if targets.contains(&(to, port)) {
            return;
        }
        targets.push((to, port));
        let node = self.node(to);
        let sources = match port {
            Port::Input(input) => &mut node.inputs[input as usize],
            Port::Param(param) => &mut node.params[param as usize].sources,
        };
        sources.push((from, output));
        self.is_stale = true;
    }

    /// Ends the connections of a node that fit. Returns whether there were any.
    pub fn disconnect(&mut self, from: u32, fits: impl Fn(u32, u32, Port) -> bool) -> bool {
        let mut gone = Vec::new();
        for (output, own) in (0..).zip(&mut self.node(from).outputs) {
            own.targets.retain(|&(to, port)| {
                let is_gone = fits(output, to, port);
                if is_gone {
                    gone.push((output, to, port));
                }
                !is_gone
            });
        }
        for &(output, to, port) in &gone {
            let Some(node) = &mut self.nodes[to as usize] else {
                continue;
            };
            let sources = match port {
                Port::Input(input) => &mut node.inputs[input as usize],
                Port::Param(param) => &mut node.params[param as usize].sources,
            };
            sources.retain(|source| *source != (from, output));
        }
        self.is_stale |= !gone.is_empty();
        !gone.is_empty()
    }

    /// Reports whether anything is connected to an input.
    pub fn is_connected(&mut self, node: u32) -> bool {
        self.node(node).inputs.iter().any(|input| !input.is_empty())
    }

    /// Finds the order in which nodes compute: what is connected to a node comes
    /// before it, unless both depend on each other.
    fn sort(&mut self) {
        /// Returns what a node depends on, by a running number.
        fn before(node: &Node, mut at: usize) -> Option<u32> {
            if node.unit.has_ear() {
                match at {
                    0 => return Some(LISTENER),
                    _ => at -= 1,
                }
            }
            let params = node.params.iter().map(|param| &param.sources);
            for sources in node.inputs.iter().chain(params) {
                match sources.get(at) {
                    Some((from, _)) => return Some(*from),
                    None => at -= sources.len(),
                }
            }
            None
        }
        self.is_stale = false;
        self.order.clear();
        let mut seen = vec![false; self.nodes.len()];
        let mut stack: Vec<(u32, usize)> = Vec::new();
        let nodes = &self.nodes;
        let drawn = (0..nodes.len() as u32).filter(|number| {
            let node = nodes[*number as usize].as_ref();
            node.is_some_and(|node| node.unit.is_drawn())
        });
        for root in std::iter::once(DESTINATION).chain(drawn) {
            if !std::mem::replace(&mut seen[root as usize], true) {
                stack.push((root, 0));
            }
            while let Some((number, at)) = stack.last_mut() {
                let node = nodes[*number as usize].as_ref();
                let next = node.and_then(|node| before(node, *at));
                *at += 1;
                match next {
                    Some(next) => {
                        if !std::mem::replace(&mut seen[next as usize], true) {
                            stack.push((next, 0));
                        }
                    }
                    None => {
                        self.order.push(*number);
                        stack.pop();
                    }
                }
            }
        }
        self.lost.clear();
        self.lost.extend((0..nodes.len() as u32).filter(|number| {
            let node = nodes[*number as usize].as_ref();
            !seen[*number as usize] && node.is_some_and(|node| node.unit.is_source())
        }));
    }

    /// Returns what comes out of a node, which may be the one that computes.
    fn output<'a>(&'a self, own: (u32, &'a Node), from: (u32, u32)) -> Option<&'a Bus> {
        let node = if own.0 == from.0 {
            own.1
        } else {
            self.nodes[from.0 as usize].as_deref()?
        };
        Some(&node.outputs[from.1 as usize].bus).filter(|bus| bus.is_active)
    }

    /// Computes the next quantum. What is heard is in [`Graph::heard`] then.
    pub fn render(&mut self, host: &mut dyn Host) {
        if self.is_stale {
            self.sort();
        }
        let mut news = std::mem::take(&mut self.news);
        let mut sums = std::mem::take(&mut self.sums);
        let mut sum = std::mem::take(&mut self.sum);
        let order = std::mem::take(&mut self.order);
        for &number in &order {
            let Some(mut node) = self.nodes[number as usize].take() else {
                continue;
            };
            self.run(number, &mut node, &mut sums, &mut sum, &mut news, host);
            self.nodes[number as usize] = Some(node);
        }
        let lost = std::mem::take(&mut self.lost);
        for &number in &lost {
            let env = Env {
                node: number,
                frame: self.frame,
                rate: self.rate,
                size: self.size,
                news: &mut news,
                host,
                ear: &[],
            };
            if let Some(node) = &mut self.nodes[number as usize]
                && node.unit.idle(&env, &node.params)
            {
                env.news.push(News::Ended(number));
            }
        }
        (self.order, self.lost) = (order, lost);
        (self.sums, self.sum, self.news) = (sums, sum, news);
        self.frame += self.size as u64;
        if self.loose > 0 && (self.frame / self.size as u64).is_multiple_of(SWEEP) {
            self.sweep(host);
        }
    }

    /// Lets a node compute a quantum.
    fn run(
        &self,
        number: u32,
        node: &mut Node,
        sums: &mut Vec<Bus>,
        sum: &mut Bus,
        news: &mut Vec<News>,
        host: &mut dyn Host,
    ) {
        for at in 0..node.params.len() {
            let mut has_any = false;
            if !node.params[at].sources.is_empty() {
                sum.clear(1);
                for &from in &node.params[at].sources {
                    if let Some(bus) = self.output((number, node), from) {
                        sum.mix(bus, Meaning::Speakers);
                        has_any = true;
                    }
                }
            }
            let input = has_any.then(|| sum.channel(0));
            node.params[at].compute(self.frame, self.rate, self.size, input);
        }
        if sums.len() < node.inputs.len() {
            sums.resize_with(node.inputs.len(), || Bus::new(1, self.size));
        }
        let mut is_heard = false;
        let mut one = None;
        for (sources, sum) in node.inputs.iter().zip(sums.iter_mut()) {
            let count = match node.mode {
                Mode::Explicit => node.count,
                mode => {
                    let buses = sources
                        .iter()
                        .filter_map(|from| self.output((number, node), *from));
                    let most = buses.map(Bus::count).max().unwrap_or(1).max(1);
                    match mode {
                        Mode::ClampedMax => most.min(node.count),
                        _ => most,
                    }
                }
            };
            if let ([from], 1) = (&sources[..], node.inputs.len())
                && from.0 != number
                && let Some(bus) = self.output((number, node), *from)
                && bus.count() == count
            {
                (one, is_heard) = (Some(*from), true);
                break;
            }
            sum.clear(count);
            sum.is_active = false;
            for from in sources {
                if let Some(bus) = self.output((number, node), *from) {
                    sum.mix(bus, node.meaning);
                    sum.is_active = true;
                    is_heard = true;
                }
            }
        }
        let is_endless = node.tail(self.rate) == u64::MAX;
        if !is_heard && !is_endless && !node.unit.is_source() && node.until <= self.frame {
            for output in &mut node.outputs {
                output.bus.clear(1);
                output.bus.is_active = false;
            }
            return;
        }
        let direct = one.and_then(|(from, output)| {
            let node = self.nodes[from as usize].as_ref()?;
            Some(&node.outputs[output as usize].bus)
        });
        let first = direct.or(sums.first());
        let many: Vec<&Bus>;
        let inputs = match (node.inputs.len(), &first) {
            (0, _) | (_, None) => &[][..],
            (1, Some(first)) => std::slice::from_ref(first),
            (count, _) => {
                many = sums[..count].iter().collect();
                &many
            }
        };
        let ear = match &self.nodes[LISTENER as usize] {
            Some(listener) => &listener.params[..],
            None => &[],
        };
        let mut env = Env {
            node: number,
            frame: self.frame,
            rate: self.rate,
            size: self.size,
            news,
            host,
            ear,
        };
        let io = Io {
            inputs,
            outputs: &mut node.outputs,
            params: &mut node.params,
        };
        let is_active = node.unit.process(io, &mut env);
        if is_heard {
            let end = self.frame + self.size as u64;
            node.until = end.saturating_add(node.tail(self.rate));
        }
        for output in &mut node.outputs {
            output.bus.is_active = is_active;
        }
        if !node.is_held {
            let mut outputs = node.outputs.iter();
            let is_loud = outputs.any(|output| output.bus.is_loud())
                || inputs.iter().any(|bus| bus.is_loud());
            if is_loud || node.loud == u64::MAX {
                node.loud = self.frame;
            }
        }
    }

    /// Replaces samples of the last quantum that are no finite numbers, which no
    /// loudspeaker can play, with silence.
    pub fn mend(&mut self) {
        if let Some(end) = &mut self.nodes[DESTINATION as usize] {
            end.outputs[0].bus.mend();
        }
    }

    /// Returns what the last quantum sounds like.
    pub fn heard(&self) -> &Bus {
        let end = self.nodes[DESTINATION as usize].as_ref();
        &end.expect("the destination stays").outputs[0].bus
    }

    /// Forgets nodes nobody holds and nothing reaches.
    pub fn sweep(&mut self, host: &mut dyn Host) {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = Vec::new();
        for (number, node) in (0..).zip(&self.nodes) {
            let Some(node) = node else { continue };
            let echo = node.tail(self.rate).saturating_add(self.size as u64);
            let leads = node.outputs.iter().any(|output| !output.targets.is_empty());
            let is_loud =
                leads && node.until > self.frame && self.frame <= node.loud.saturating_add(echo);
            if node.is_held || node.unit.is_busy() || is_loud {
                stack.push(number);
            }
        }
        while let Some(number) = stack.pop() {
            if std::mem::replace(&mut seen[number as usize], true) {
                continue;
            }
            if let Some(node) = &self.nodes[number as usize] {
                let targets = node.outputs.iter().flat_map(|output| &output.targets);
                stack.extend(targets.map(|(to, _)| *to));
            }
        }
        for number in 0..self.nodes.len() as u32 {
            if seen[number as usize] || self.nodes[number as usize].is_none() {
                continue;
            }
            self.disconnect(number, |_, _, _| true);
            let node = self.node(number);
            let params = node.params.iter().map(|param| &param.sources);
            let sources = node.inputs.iter().chain(params).flatten();
            let sources: Vec<u32> = sources.map(|source| source.0).collect();
            for from in sources {
                self.disconnect(from, |_, to, _| to == number);
            }
            self.nodes[number as usize] = None;
            self.free.push(number);
            self.loose -= 1;
            self.is_stale = true;
            host.forget(number);
        }
    }
}
