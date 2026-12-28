//! The values a shader computes, each only once, and the order in which it
//! does so.

use super::run::Op;
use super::{Numbers, Shape};
use std::collections::HashMap;

/// The number of a value.
pub(super) type Value = u32;

/// Stands for a value that is not there.
pub(super) const NOTHING: Value = u32::MAX;

/// Truth: all bits set.
pub(super) const TRUE: u32 = u32::MAX;

/// How a value is computed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Node {
    /// The operation.
    pub op: Op,
    /// The operands.
    pub args: [Value; 3],
    /// A number that belongs to the operation.
    pub x: u32,
    /// Another such number.
    pub y: u32,
}

/// The values of a look at a texture.
#[derive(Clone, Debug)]
pub(super) struct Sight {
    /// The shape and what is read.
    pub kind: (Shape, Numbers),
    /// The number of the sampler.
    pub unit: Value,
    /// The place.
    pub place: [Value; 3],
    /// The depth to compare with.
    pub depth: Value,
    /// The level.
    pub level: SightLevel,
    /// What is added to the place.
    pub offset: [i32; 3],
    /// The results.
    pub out: [Value; 4],
}

/// The values of the level of a look at a texture.
#[derive(Clone, Copy, Debug)]
pub(super) enum SightLevel {
    /// The one that fits, and what is added to it.
    Bias(Value),
    /// The one given.
    Given(Value),
    /// The one that fits changes of the place.
    Changes([Value; 3], [Value; 3]),
    /// Whole texels.
    Exact(Value),
}

impl Sight {
    /// Calls `f` with all values the look needs.
    pub fn each(&self, f: &mut impl FnMut(Value)) {
        f(self.unit);
        self.place.iter().for_each(|value| f(*value));
        f(self.depth);
        match &self.level {
            SightLevel::Bias(value) | SightLevel::Given(value) | SightLevel::Exact(value) => {
                f(*value);
            }
            SightLevel::Changes(right, down) => {
                right.iter().chain(down).for_each(|value| f(*value))
            }
        }
    }

    /// Replaces all values the look needs.
    fn replace(&mut self, f: impl Fn(Value) -> Value) {
        self.unit = f(self.unit);
        self.place = self.place.map(&f);
        self.depth = f(self.depth);
        self.level = match self.level {
            SightLevel::Bias(value) => SightLevel::Bias(f(value)),
            SightLevel::Given(value) => SightLevel::Given(f(value)),
            SightLevel::Exact(value) => SightLevel::Exact(f(value)),
            SightLevel::Changes(right, down) => SightLevel::Changes(right.map(&f), down.map(&f)),
        };
    }
}

/// Something that is done at its place.
#[derive(Clone, Debug)]
pub(super) enum Item {
    /// Computes a value.
    Compute(Value),
    /// Looks at a texture.
    Look(u32),
    /// Stores where an index picks a word of memory: the first word, how many
    /// there are, the index and the value.
    Store(u32, u32, Value, Value),
    /// Fills memory with zeros: the first word and how many.
    Clear(u32, u32),
    /// Gives up the lanes in which a value is true.
    Kill(Value),
    /// Does the first items where a value is true and the others elsewhere.
    If(Value, Vec<Item>, Vec<Item>),
    /// A loop.
    Loop(Box<Round>),
}

/// A loop.
#[derive(Clone, Debug)]
pub(super) struct Round {
    /// The values that change: what they are in a round, at first and in the
    /// next round.
    pub carried: Vec<[Value; 3]>,
    /// What is done before it is known whether there is another round.
    pub header: Vec<Item>,
    /// Whether there is another round.
    pub condition: Value,
    /// What is done in a round.
    pub body: Vec<Item>,
    /// Whether the round was the last.
    pub leave: Value,
}

/// Items that are being collected.
#[derive(Clone, Debug, Default)]
struct Open {
    /// The items.
    items: Vec<Item>,
    /// Whether they are part of a loop.
    is_loop: bool,
    /// How many entries the journal had at the start.
    journal: usize,
}

/// The items of a part that was closed.
pub(super) struct Closed {
    /// The items.
    pub items: Vec<Item>,
    /// The nodes in them with their values.
    entries: Vec<(Node, Value)>,
}

/// A state to which the graph can go back.
pub(super) struct Mark {
    /// How many nodes there were.
    nodes: usize,
    /// How many entries of lists.
    lists: usize,
    /// How many constants in tables.
    tables: usize,
    /// How many looks.
    sights: usize,
    /// How many values that are computed once.
    once: usize,
    /// How many items each open part had.
    items: Vec<usize>,
    /// How many entries the journal had.
    journal: usize,
}

/// All values of a shader.
#[derive(Clone, Debug, Default)]
pub(super) struct Graph {
    /// How they are computed.
    pub nodes: Vec<Node>,
    /// How many parts are around each value; 0 for those computed once.
    levels: Vec<u16>,
    /// The values lists consist of.
    pub lists: Vec<Value>,
    /// Constants that are picked by index.
    pub tables: Vec<u32>,
    /// The looks at textures.
    pub sights: Vec<Sight>,
    /// The values that depend on uniforms alone, in order.
    pub once: Vec<Value>,
    /// The words of memory that are in use.
    pub memory: u32,
    /// The values by how they are computed.
    known: HashMap<Node, Value>,
    /// What was added to `known`, in order.
    journal: Vec<Node>,
    /// Where lists of values and of constants start, as far as it is still
    /// true.
    starts: [HashMap<Vec<u32>, u32>; 2],
    /// The parts that are being collected, the innermost at the end.
    open: Vec<Open>,
}

impl Graph {
    /// Makes an empty graph with one open part.
    pub fn new() -> Self {
        Self {
            open: vec![Open::default()],
            ..Self::default()
        }
    }

    /// Takes the items of the only part.
    pub fn take_items(&mut self) -> Vec<Item> {
        std::mem::take(&mut self.open[0].items)
    }

    /// Returns the state now.
    pub fn mark(&self) -> Mark {
        Mark {
            nodes: self.nodes.len(),
            lists: self.lists.len(),
            tables: self.tables.len(),
            sights: self.sights.len(),
            once: self.once.len(),
            items: self.open.iter().map(|open| open.items.len()).collect(),
            journal: self.journal.len(),
        }
    }

    /// Goes back to an earlier state with as many open parts.
    pub fn go_back(&mut self, mark: &Mark) {
        for node in self.journal.drain(mark.journal..) {
            self.known.remove(&node);
        }
        self.nodes.truncate(mark.nodes);
        self.levels.truncate(mark.nodes);
        self.lists.truncate(mark.lists);
        self.tables.truncate(mark.tables);
        self.sights.truncate(mark.sights);
        self.once.truncate(mark.once);
        for (open, items) in self.open.iter_mut().zip(&mark.items) {
            open.items.truncate(*items);
        }
    }

    /// Opens a part.
    pub fn open(&mut self, is_loop: bool) {
        let journal = self.journal.len();
        self.open.push(Open {
            items: Vec::new(),
            is_loop,
            journal,
        });
    }

    /// Closes the innermost part. What it computed is no longer known.
    pub fn close(&mut self) -> Closed {
        let level = self.level();
        let open = self.open.pop().expect("a part is open");
        let mut entries = Vec::new();
        let mut kept = open.journal;
        for at in open.journal..self.journal.len() {
            let node = self.journal[at];
            match self.known.get(&node).copied() {
                Some(value) if self.levels[value as usize] >= level => {
                    self.known.remove(&node);
                    entries.push((node, value));
                }
                _ => {
                    self.journal[kept] = node;
                    kept += 1;
                }
            }
        }
        self.journal.truncate(kept);
        Closed {
            items: open.items,
            entries,
        }
    }

    /// Adds the items of a closed part to the innermost open one.
    pub fn merge(&mut self, closed: Closed) {
        let level = self.level();
        self.relevel(&closed.items, level);
        for (node, value) in closed.entries {
            if self.known.insert(node, value).is_none() {
                self.journal.push(node);
            }
        }
        self.open
            .last_mut()
            .expect("a part is open")
            .items
            .extend(closed.items);
    }

    /// Notes that a value belongs to the innermost open part.
    pub fn adopt(&mut self, value: Value) {
        self.levels[value as usize] = self.level();
    }

    /// Takes the value an index picks. The index has to be less than their
    /// number.
    pub fn pick(&mut self, index: Value, values: &[Value]) -> Value {
        if values.iter().all(|value| *value == values[0]) {
            return values[0];
        }
        if let Some(at) = self.bits(index) {
            return values[(at as usize).min(values.len() - 1)];
        }
        let constants: Option<Vec<u32>> = values.iter().map(|value| self.bits(*value)).collect();
        let (op, which) = match &constants {
            Some(_) => (Op::TableAt, 1),
            None => (Op::Pick, 0),
        };
        let words = constants.unwrap_or_else(|| values.to_vec());
        let all = if which == 1 {
            &mut self.tables
        } else {
            &mut self.lists
        };
        let known = self.starts[which].get(&words).copied().filter(|start| {
            let start = *start as usize;
            all.get(start..start + words.len()) == Some(&words[..])
        });
        let start = known.unwrap_or_else(|| {
            let start = u32::try_from(all.len()).unwrap_or(NOTHING);
            all.extend(&words);
            start
        });
        let count = u32::try_from(words.len()).unwrap_or(NOTHING);
        self.starts[which].insert(words, start);
        self.add(op, [index, NOTHING, NOTHING], start, count)
    }

    /// Notes that items are now part of another level.
    fn relevel(&mut self, items: &[Item], level: u16) {
        for item in items {
            match item {
                Item::Compute(value) => self.levels[*value as usize] = level,
                Item::Look(sight) => {
                    for value in self.sights[*sight as usize].out {
                        self.levels[value as usize] = level;
                    }
                }
                _ => {}
            }
        }
    }

    /// Returns the level of the innermost open part.
    fn level(&self) -> u16 {
        u16::try_from(self.open.len()).unwrap_or(u16::MAX)
    }

    /// Adds something that is done.
    pub fn push(&mut self, item: Item) {
        self.open
            .last_mut()
            .expect("a part is open")
            .items
            .push(item);
    }

    /// Returns the bits of a constant.
    pub fn bits(&self, value: Value) -> Option<u32> {
        let node = self.nodes.get(value as usize)?;
        (node.op == Op::Constant).then_some(node.x)
    }

    /// Whether a value depends on uniforms alone.
    pub fn is_once(&self, value: Value) -> bool {
        self.levels[value as usize] == 0
    }

    /// Makes a constant.
    pub fn constant(&mut self, bits: u32) -> Value {
        self.add(Op::Constant, [NOTHING; 3], bits, 0)
    }

    /// Makes a constant fraction.
    pub fn float(&mut self, value: f32) -> Value {
        self.constant(value.to_bits())
    }

    /// Computes something of one value.
    pub fn unary(&mut self, op: Op, a: Value) -> Value {
        self.add(op, [a, NOTHING, NOTHING], 0, 0)
    }

    /// Computes something of two values.
    pub fn binary(&mut self, op: Op, a: Value, b: Value) -> Value {
        self.add(op, [a, b, NOTHING], 0, 0)
    }

    /// Takes `then` where a value is true, otherwise `other`.
    pub fn select(&mut self, condition: Value, then: Value, other: Value) -> Value {
        self.add(Op::Select, [condition, then, other], 0, 0)
    }

    /// Makes a value of its own, such as one that changes in a loop.
    pub fn fresh(&mut self, op: Op, x: u32) -> Value {
        self.insert(
            Node {
                op,
                args: [NOTHING; 3],
                x,
                y: 0,
            },
            self.level(),
        )
    }

    /// Adds a node to the list of all.
    fn insert(&mut self, node: Node, level: u16) -> Value {
        let value = u32::try_from(self.nodes.len()).unwrap_or(NOTHING);
        self.nodes.push(node);
        self.levels.push(level);
        value
    }

    /// Computes a value, unless it is already known or can be found out now.
    pub fn add(&mut self, op: Op, args: [Value; 3], x: u32, y: u32) -> Value {
        let mut node = Node { op, args, x, y };
        if is_commutative(op) && node.args[0] > node.args[1] {
            node.args.swap(0, 1);
        }
        if op.is_pure()
            && let Some(value) = self.simplify(&node)
        {
            return value;
        }
        if let Some(value) = self.known.get(&node) {
            return *value;
        }
        let is_input = matches!(
            op,
            Op::Input | Op::VertexId | Op::InstanceId | Op::Corner | Op::Point | Op::Front
        );
        let is_fixed = matches!(op, Op::Load);
        let mut inner = u16::from(is_input);
        for arg in node.args.iter().filter(|arg| **arg != NOTHING) {
            inner = inner.max(self.levels[*arg as usize]);
        }
        if op == Op::Pick {
            let list = &self.lists[x as usize..(x + y) as usize];
            inner = list.iter().fold(inner, |inner, value| {
                inner.max(self.levels[*value as usize])
            });
        }
        let level = if is_fixed {
            self.level()
        } else if inner == 0 {
            0
        } else {
            let first = usize::from(inner);
            let outer = (first..self.open.len()).find(|at| self.open[*at].is_loop);
            outer.map_or(self.level(), |at| u16::try_from(at).unwrap_or(u16::MAX))
        };
        let value = self.insert(node, level);
        if !is_fixed {
            self.known.insert(node, value);
            self.journal.push(node);
        }
        match level {
            0 => self.once.push(value),
            level => self.open[usize::from(level) - 1]
                .items
                .push(Item::Compute(value)),
        }
        value
    }

    /// Finds a value that a node is equal to.
    fn simplify(&mut self, node: &Node) -> Option<Value> {
        let [a, b, c] = node.args;
        let count = node.args.iter().take_while(|arg| **arg != NOTHING).count();
        let mut bits = [0; 3];
        let known = node.args[..count].iter().zip(&mut bits).all(|(arg, bits)| {
            let value = self.bits(*arg);
            *bits = value.unwrap_or(0);
            value.is_some()
        });
        if known {
            let value = node.op.compute(&bits[..count])?;
            return Some(self.constant(value));
        }
        let (first, second) = (self.bits(a), if count > 1 { self.bits(b) } else { None });
        let zero = Some(0);
        let minus_zero = Some(1 << 31);
        let one = Some(1.0_f32.to_bits());
        let minus_one = Some((-1.0_f32).to_bits());
        let all = Some(TRUE);
        match node.op {
            Op::Add if first == zero || first == minus_zero => Some(b),
            Op::Add | Op::Sub if second == zero || second == minus_zero => Some(a),
            Op::Sub if first == zero || first == minus_zero => Some(self.unary(Op::Negate, b)),
            Op::Mul if first == one => Some(b),
            Op::Mul | Op::Div if second == one => Some(a),
            Op::Mul if first == zero || second == zero => Some(self.constant(0)),
            Op::Mul if first == minus_one => Some(self.unary(Op::Negate, b)),
            Op::Mul if second == minus_one => Some(self.unary(Op::Negate, a)),
            Op::Div => {
                let by = f32::from_bits(second?);
                let turned = 1.0 / by;
                let is_exact = by.is_normal() && turned.is_normal() && by.to_bits() << 9 == 0;
                if !is_exact {
                    return None;
                }
                let turned = self.float(turned);
                Some(self.binary(Op::Mul, a, turned))
            }
            Op::Mix if self.bits(c) == zero => Some(a),
            Op::Mix if self.bits(c) == one => Some(b),
            Op::Pow => self.simplify_power(a, f32::from_bits(second?)),
            Op::Min | Op::Max | Op::MinInt | Op::MaxInt | Op::MinUint | Op::MaxUint if a == b => {
                Some(a)
            }
            Op::Negate | Op::Not if self.nodes[a as usize].op == node.op => {
                Some(self.nodes[a as usize].args[0])
            }
            Op::Abs if matches!(self.nodes[a as usize].op, Op::Negate | Op::Abs) => {
                let inner = self.nodes[a as usize].args[0];
                Some(self.unary(Op::Abs, inner))
            }
            Op::AddInt | Op::Or | Op::Xor if first == zero => Some(b),
            Op::AddInt
            | Op::SubInt
            | Op::Or
            | Op::Xor
            | Op::ShiftLeft
            | Op::ShiftRight
            | Op::ShiftDown
            | Op::AndNot
                if second == zero =>
            {
                Some(a)
            }
            Op::And | Op::MulInt if first == zero || second == zero => Some(self.constant(0)),
            Op::And if first == all => Some(b),
            Op::And if second == all => Some(a),
            Op::And | Op::Or if a == b => Some(a),
            Op::Or if first == all || second == all => Some(self.constant(TRUE)),
            Op::Xor if first == all => Some(self.unary(Op::Not, b)),
            Op::Xor if second == all => Some(self.unary(Op::Not, a)),
            Op::MulInt if first == Some(1) => Some(b),
            Op::MulInt | Op::DivInt | Op::DivUint if second == Some(1) => Some(a),
            Op::DivUint if second?.is_power_of_two() => {
                let by = self.constant(second?.trailing_zeros());
                Some(self.binary(Op::ShiftDown, a, by))
            }
            Op::RemUint if second?.is_power_of_two() => {
                let kept = self.constant(second? - 1);
                Some(self.binary(Op::And, a, kept))
            }
            Op::Select => self.simplify_select(a, b, c),
            _ => None,
        }
    }

    /// Finds products that are equal to a power.
    fn simplify_power(&mut self, a: Value, by: f32) -> Option<Value> {
        let square = |graph: &mut Self, value| graph.binary(Op::Mul, value, value);
        Some(match by {
            1.0 => self.unary(Op::Abs, a),
            2.0 => square(self, a),
            3.0 => {
                let twice = square(self, a);
                let size = self.unary(Op::Abs, a);
                self.binary(Op::Mul, twice, size)
            }
            4.0 => {
                let twice = square(self, a);
                square(self, twice)
            }
            0.5 | -0.5 => {
                let size = self.unary(Op::Abs, a);
                self.unary(if by > 0.0 { Op::Sqrt } else { Op::InverseSqrt }, size)
            }
            _ => return None,
        })
    }

    /// Finds a value that a choice is equal to.
    fn simplify_select(&mut self, condition: Value, then: Value, other: Value) -> Option<Value> {
        if then == other {
            return Some(then);
        }
        if let Some(bits) = self.bits(condition) {
            return Some(if bits >> 31 != 0 { then } else { other });
        }
        let chosen = self.nodes[condition as usize];
        if chosen.op == Op::Not {
            return Some(self.select(chosen.args[0], other, then));
        }
        match (self.bits(then), self.bits(other)) {
            (Some(TRUE), _) => Some(self.binary(Op::Or, condition, other)),
            (_, Some(0)) => Some(self.binary(Op::And, then, condition)),
            (Some(0), _) => Some(self.binary(Op::AndNot, other, condition)),
            _ => {
                let nested = self.nodes[then as usize];
                if nested.op == Op::Select && nested.args[0] == condition {
                    return Some(self.select(condition, nested.args[1], other));
                }
                let nested = self.nodes[other as usize];
                if nested.op == Op::Select && nested.args[0] == condition {
                    return Some(self.select(condition, then, nested.args[2]));
                }
                None
            }
        }
    }

    /// Says how much work items are, or nothing if they have to be left out
    /// where no lane needs them.
    pub fn cost(&self, items: &[Item]) -> Option<u32> {
        items.iter().try_fold(0, |sum: u32, item| match item {
            Item::Compute(value) => Some(sum + cost(self.nodes[*value as usize].op)),
            _ => None,
        })
    }

    /// Builds the graph again without values that never change in loops.
    /// Returns the new values of `wanted`, or `None` if there are none such.
    pub fn replay(&self, items: &[Item], wanted: &mut [Value]) -> Option<(Self, Vec<Item>)> {
        let mut same = HashMap::new();
        find_unchanged(items, &mut same);
        if same.is_empty() {
            return None;
        }
        let mut new = Self::new();
        new.memory = self.memory;
        new.tables.clone_from(&self.tables);
        let mut replay = Replay {
            old: self,
            new,
            same,
            map: vec![NOTHING; self.nodes.len()],
        };
        for value in &self.once {
            replay.compute(*value);
        }
        replay.items(items);
        for value in wanted {
            *value = replay.find(*value);
        }
        let items = replay.new.take_items();
        Some((replay.new, items))
    }
}

/// Finds values of loops that are the same in each round.
fn find_unchanged(items: &[Item], same: &mut HashMap<Value, Value>) {
    for item in items {
        match item {
            Item::If(_, then, other) => {
                find_unchanged(then, same);
                find_unchanged(other, same);
            }
            Item::Loop(round) => {
                for [value, first, next] in &round.carried {
                    if value == next || first == next {
                        same.insert(*value, *first);
                    }
                }
                find_unchanged(&round.header, same);
                find_unchanged(&round.body, same);
            }
            _ => {}
        }
    }
}

/// A graph that is built again.
struct Replay<'a> {
    /// The old graph.
    old: &'a Graph,
    /// The new one.
    new: Graph,
    /// The values that never change with their first ones.
    same: HashMap<Value, Value>,
    /// The new values by the old ones.
    map: Vec<Value>,
}

impl Replay<'_> {
    /// Returns the new value of an old one.
    fn find(&self, value: Value) -> Value {
        if value == NOTHING {
            NOTHING
        } else {
            self.map[value as usize]
        }
    }

    /// Computes a value again.
    fn compute(&mut self, value: Value) {
        let node = self.old.nodes[value as usize];
        let args = node.args.map(|arg| self.find(arg));
        self.map[value as usize] = if node.op == Op::Pick {
            let list = &self.old.lists[node.x as usize..(node.x + node.y) as usize];
            let list: Vec<Value> = list.iter().map(|picked| self.find(*picked)).collect();
            self.new.pick(args[0], &list)
        } else {
            self.new.add(node.op, args, node.x, node.y)
        };
    }

    /// Does items again.
    fn items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Compute(value) => self.compute(*value),
                Item::Look(number) => {
                    let mut sight = self.old.sights[*number as usize].clone();
                    sight.replace(|value| self.find(value));
                    let new = u32::try_from(self.new.sights.len()).unwrap_or(NOTHING);
                    for (out, part) in sight.out.iter_mut().zip(0..) {
                        let value = self.new.fresh(Op::Part, part);
                        self.map[*out as usize] = value;
                        *out = value;
                    }
                    self.new.sights.push(sight);
                    self.new.push(Item::Look(new));
                }
                Item::Store(first, count, index, value) => {
                    let (index, value) = (self.find(*index), self.find(*value));
                    self.new.push(Item::Store(*first, *count, index, value));
                }
                Item::Clear(first, count) => self.new.push(Item::Clear(*first, *count)),
                Item::Kill(value) => {
                    let value = self.find(*value);
                    self.new.push(Item::Kill(value));
                }
                Item::If(condition, then, other) => {
                    let condition = self.find(*condition);
                    let then = self.part(then, false);
                    let other = self.part(other, false);
                    self.new.push(Item::If(condition, then, other));
                }
                Item::Loop(round) => self.round(round),
            }
        }
    }

    /// Does the items of a part again.
    fn part(&mut self, items: &[Item], is_loop: bool) -> Vec<Item> {
        self.new.open(is_loop);
        self.items(items);
        self.new.close().items
    }

    /// Does a loop again.
    fn round(&mut self, round: &Round) {
        let mut carried = Vec::new();
        for [value, first, next] in &round.carried {
            let first = self.find(*first);
            if self.same.contains_key(value) {
                self.map[*value as usize] = first;
                continue;
            }
            carried.push([NOTHING, first, *next]);
        }
        self.new.open(true);
        let mut at = 0;
        for [value, ..] in &round.carried {
            if !self.same.contains_key(value) {
                let new = self.new.fresh(Op::Phi, *value);
                self.map[*value as usize] = new;
                carried[at][0] = new;
                at += 1;
            }
        }
        self.items(&round.header);
        let condition = self.find(round.condition);
        let body = self.part(&round.body, false);
        for [_, _, next] in &mut carried {
            *next = self.find(*next);
        }
        let leave = self.find(round.leave);
        let header = self.new.close().items;
        self.new.push(Item::Loop(Box::new(Round {
            carried,
            header,
            condition,
            body,
            leave,
        })));
    }
}

/// Whether the operands of an operation may change places.
fn is_commutative(op: Op) -> bool {
    matches!(
        op,
        Op::Add
            | Op::Mul
            | Op::Equal
            | Op::Unequal
            | Op::AddInt
            | Op::MulInt
            | Op::And
            | Op::Or
            | Op::Xor
            | Op::EqualInt
            | Op::MinInt
            | Op::MaxInt
            | Op::MinUint
            | Op::MaxUint
    )
}

/// Says how much work an operation is compared to an addition.
pub(super) fn cost(op: Op) -> u32 {
    match op {
        Op::Constant => 0,
        Op::Div | Op::Sqrt | Op::InverseSqrt | Op::Mod | Op::Mix => 3,
        Op::Sin
        | Op::Cos
        | Op::Tan
        | Op::Asin
        | Op::Acos
        | Op::Atan
        | Op::Atan2
        | Op::Exp
        | Op::Exp2
        | Op::Log
        | Op::Log2 => 8,
        Op::Pow | Op::DivInt | Op::RemInt => 16,
        Op::DivUint | Op::RemUint | Op::ToHalf | Op::FromHalf | Op::Pick | Op::Load | Op::Size => {
            24
        }
        Op::WordAt | Op::BlockWordAt | Op::TableAt => 16,
        _ => 1,
    }
}
