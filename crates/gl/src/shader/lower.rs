//! Turns checked shaders into graphs of values: functions are put where they
//! are called, short loops are written out, and what is known is computed.

use super::graph::{Closed, Graph, Item, NOTHING, Round, TRUE, Value};
use super::layout::Layout;
use super::library::{Duty, Fetch, LIBRARY};
use super::run::Op;
use super::tree::{
    Base, Binary, BuiltIn, Expression, Form, Loop, Role, Statement, Tree, Type, Unary,
};
use super::{Stage, functions};
use std::collections::BTreeMap;
use std::rc::Rc;

/// How much work a shader may make.
const MOST_WORK: usize = 6_000_000;
/// How much work there may be before loops are no longer tried to be written
/// out.
const MOST_TRIED: usize = 1_000_000;
/// How many values a loop may take when it is written out.
const MOST_WRITTEN: usize = 3000;
/// How many rounds are written out.
const MOST_ROUNDS: usize = 256;
/// How deep parts of a shader may nest.
const MOST_DEPTH: usize = 4000;
/// How many words of a list are kept as values even if indices pick them.
const MOST_PICKED: u32 = 64;
/// How many words of memory there may be.
const MOST_MEMORY: u32 = 1 << 17;
/// How much work is done for all lanes instead of only where it is needed.
const CHEAP: u32 = 12;

/// Where a variable lives.
#[derive(Clone, Copy, Debug)]
enum Home {
    /// In slots from this one on.
    Slots(u32),
    /// In memory from this word on, of so many words.
    Memory(u32, u32),
    /// In the uniforms: its first word and texture.
    Uniform(u32, u32),
    /// In a block: its number and the first word.
    Block(u32, u32),
}

/// How the variables of a shader hang together with the world.
#[derive(Clone, Debug, Default)]
pub(super) struct Wiring {
    /// The uniforms: variable, first word and first texture.
    pub uniforms: Vec<(usize, u32, u32)>,
    /// The number of each block among all blocks of the program.
    pub blocks: Vec<u32>,
    /// The attributes and varyings that are read: variable and first word.
    pub inputs: Vec<(usize, u32)>,
    /// The variables whose last values are wanted.
    pub wanted: Vec<usize>,
}

/// What a shader computes.
pub(super) struct Lowered {
    /// The values.
    pub graph: Graph,
    /// The order.
    pub items: Vec<Item>,
    /// The values of the wanted variables.
    pub results: Vec<Vec<Value>>,
}

/// An index that is not known.
#[derive(Clone, Copy, Debug)]
struct Pick {
    /// The index, which is less than the count.
    index: Value,
    /// How many elements there are.
    count: u32,
    /// The words between them.
    stride: u32,
    /// The textures between them.
    units: u32,
}

/// What holds the value a place is part of.
#[derive(Clone, Debug)]
enum Holder {
    /// A variable.
    Home(Home),
    /// A value on its own.
    Values(Rc<Vec<Value>>),
}

/// A part of a variable or value.
#[derive(Clone, Debug)]
struct Place {
    /// What it is part of.
    holder: Holder,
    /// Its first word.
    offset: u32,
    /// Its first texture.
    unit: u32,
    /// The indices that are not known.
    picks: Vec<Pick>,
    /// Its type, before components are taken.
    kind: Type,
    /// How it lies.
    layout: Layout,
    /// The distance between the components of a vector.
    step: u32,
    /// Whether it is a whole block.
    is_whole: bool,
    /// The components that are taken.
    taken: Option<Vec<u8>>,
}

/// Something that statements can leave.
struct Flow {
    /// What it is.
    kind: FlowKind,
    /// The slot that says whether the rest is skipped.
    skip: u32,
    /// The slot that says whether a loop ends.
    out: u32,
}

/// What statements can leave.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FlowKind {
    /// A loop.
    Loop,
    /// A switch.
    Switch,
    /// A function.
    Function,
}

/// Turns a tree into a graph.
pub(super) struct Lower<'a> {
    /// The shader.
    tree: &'a Tree,
    /// What it works on.
    stage: Stage,
    /// The values.
    pub graph: Graph,
    /// Where variables live.
    homes: Vec<Option<Home>>,
    /// The values of variables now.
    slots: Vec<Value>,
    /// What slots held before they changed.
    log: Vec<(u32, Value)>,
    /// The words of memory in use.
    memory: u32,
    /// What statements can leave, the innermost at the end.
    flows: Vec<Flow>,
    /// The global variables that functions change.
    written: Vec<Option<Rc<Vec<usize>>>>,
    /// Whether variables are global.
    is_global: Vec<bool>,
    /// The first slot of the function's result.
    result: u32,
    /// How much was done.
    work: usize,
    /// How many parts are open.
    depth: usize,
    /// Whether the shader is too large.
    is_over: bool,
    /// How many loops are tried to be written out.
    trying: usize,
    /// Whether that failed.
    has_failed: bool,
}

/// Computes an expression whose parts are all known.
pub(super) fn evaluate(expression: &Expression) -> Option<Vec<u32>> {
    let tree = Tree::default();
    let mut lower = Lower::new(&tree, Stage::Vertex);
    let values = lower.value(expression);
    let mut out = Vec::with_capacity(values.len());
    let mut values = values.into_iter();
    let mut is_known = true;
    Layout::DENSE.leaves(&expression.kind, false, 0, 0, &mut |leaf| {
        let bits = values.next().and_then(|value| lower.graph.bits(value));
        is_known &= bits.is_some();
        let bits = bits.unwrap_or(0);
        out.push(if *leaf.base == Base::Bool {
            bits & 1
        } else {
            bits
        });
    });
    is_known.then_some(out)
}

/// Turns a shader into values, or gives nothing if it is too large.
pub(super) fn lower(tree: &Tree, stage: Stage, wiring: &Wiring) -> Option<Lowered> {
    let mut lower = Lower::new(tree, stage);
    lower.connect(wiring);
    for statement in &tree.globals {
        lower.statement(statement);
    }
    lower.call(tree.main, &[]);
    let mut results = Vec::with_capacity(wiring.wanted.len());
    for variable in &wiring.wanted {
        let kind = &tree.variables[*variable].kind;
        let values = match lower.homes[*variable] {
            Some(home) => {
                let place = lower.at_home(home, kind.clone());
                lower.read(&place)
            }
            None => vec![0; kind.words() as usize],
        };
        results.push(values);
    }
    if lower.is_over {
        return None;
    }
    let mut graph = lower.graph;
    let mut items = graph.take_items();
    let counts: Vec<usize> = results.iter().map(Vec::len).collect();
    let mut wanted = results.concat();
    for _ in 0..4 {
        match graph.replay(&items, &mut wanted) {
            Some((new, new_items)) => (graph, items) = (new, new_items),
            None => break,
        }
    }
    let mut wanted = wanted.into_iter();
    let results = counts
        .iter()
        .map(|count| wanted.by_ref().take(*count).collect())
        .collect();
    Some(Lowered {
        graph,
        items,
        results,
    })
}

/// Returns the variable an expression is a part of.
fn root(expression: &Expression) -> Option<usize> {
    match &expression.form {
        Form::Variable(variable) => Some(*variable),
        Form::Member(inner, _) | Form::Index(inner, _) | Form::Swizzle(inner, _) => root(inner),
        _ => None,
    }
}

impl<'a> Lower<'a> {
    /// Makes an empty graph for a shader.
    fn new(tree: &'a Tree, stage: Stage) -> Self {
        let mut graph = Graph::new();
        graph.constant(0);
        let mut is_global = vec![false; tree.variables.len()];
        for statement in &tree.globals {
            if let Statement::Declare(variable, _) = statement {
                is_global[*variable] = true;
            }
        }
        for (variable, is_global) in tree.variables.iter().zip(&mut is_global) {
            *is_global |= matches!(
                variable.role,
                Role::Varying | Role::Color | Role::BuiltIn(_)
            );
        }
        Self {
            tree,
            stage,
            graph,
            homes: vec![None; tree.variables.len()],
            slots: Vec::new(),
            log: Vec::new(),
            memory: 0,
            flows: Vec::new(),
            written: vec![None; tree.functions.len()],
            is_global,
            result: 0,
            work: 0,
            depth: 0,
            is_over: false,
            trying: 0,
            has_failed: false,
        }
    }

    /// Gives uniforms, inputs and outputs their homes.
    fn connect(&mut self, wiring: &Wiring) {
        for (variable, word, unit) in &wiring.uniforms {
            self.homes[*variable] = Some(Home::Uniform(*word, *unit));
        }
        for (variable, first) in &wiring.inputs {
            let entry = &self.tree.variables[*variable];
            let is_attribute = entry.role == Role::Attribute;
            let rows = u32::from(entry.kind.rows);
            let slot = self.reserve(0);
            for word in 0..entry.kind.words() {
                let at = if is_attribute {
                    word / rows * 4 + word % rows
                } else {
                    word
                };
                let value = self.graph.add(Op::Input, [NOTHING; 3], first + at, 0);
                self.slots.push(value);
            }
            self.homes[*variable] = Some(Home::Slots(slot));
        }
        for (number, variable) in self.tree.variables.iter().enumerate() {
            if self.homes[number].is_some() {
                continue;
            }
            match variable.role {
                Role::Block(block) => {
                    let block = wiring.blocks.get(block as usize).copied().unwrap_or(0);
                    self.homes[number] = Some(Home::Block(block, 0));
                }
                Role::Member(block, member) => {
                    let content = &self.tree.blocks[block as usize].content;
                    let layout = Layout {
                        is_block: true,
                        is_row_major: false,
                    };
                    let offset = layout.members(content, true)[member as usize].0;
                    let block = wiring.blocks.get(block as usize).copied().unwrap_or(0);
                    self.homes[number] = Some(Home::Block(block, offset));
                }
                Role::Varying | Role::Color | Role::Attribute => {
                    let slot = self.reserve(variable.kind.words());
                    self.homes[number] = Some(Home::Slots(slot));
                }
                Role::BuiltIn(built_in) => {
                    let slot = self.reserve(0);
                    for word in 0..variable.kind.words() {
                        let value = self.built_in(built_in, word);
                        self.slots.push(value);
                    }
                    self.homes[number] = Some(Home::Slots(slot));
                }
                _ => {}
            }
        }
    }

    /// Returns the first value of a word of a built-in variable.
    fn built_in(&mut self, built_in: BuiltIn, word: u32) -> Value {
        let (op, x) = match built_in {
            BuiltIn::VertexId => (Op::VertexId, 0),
            BuiltIn::InstanceId => (Op::InstanceId, 0),
            BuiltIn::FragCoord => (Op::Corner, word),
            BuiltIn::FrontFacing => (Op::Front, 0),
            BuiltIn::PointCoord => (Op::Point, word),
            BuiltIn::DepthRange => (Op::DepthRange, word),
            _ => return 0,
        };
        self.graph.add(op, [NOTHING; 3], x, 0)
    }

    /// Makes slots that hold zeros and returns the first.
    fn reserve(&mut self, count: u32) -> u32 {
        let first = self.slots.len();
        self.slots.resize(first + count as usize, 0);
        u32::try_from(first).unwrap_or(u32::MAX)
    }

    /// Changes a slot.
    fn set(&mut self, slot: u32, value: Value) {
        let old = std::mem::replace(&mut self.slots[slot as usize], value);
        if old != value {
            self.log.push((slot, old));
        }
    }

    /// Counts work and says whether there may be more.
    fn is_fine(&mut self, work: usize) -> bool {
        self.work = self.work.saturating_add(work);
        self.is_over |= self.work > MOST_WORK || self.depth > MOST_DEPTH;
        !self.is_over
    }

    /// Goes back to the slots there were and returns those that changed with
    /// their last values.
    fn unwind(&mut self, size: usize, log: usize) -> BTreeMap<u32, Value> {
        let mut changes = BTreeMap::new();
        for (slot, old) in self.log.drain(log..).rev() {
            if (slot as usize) < size {
                let last = std::mem::replace(&mut self.slots[slot as usize], old);
                changes.entry(slot).or_insert(last);
            }
        }
        self.slots.truncate(size);
        changes
    }

    /// Does something whose variables are gone after it.
    fn scoped(&mut self, f: &mut dyn FnMut(&mut Self)) {
        let (size, memory) = (self.slots.len(), self.memory);
        f(self);
        self.slots.truncate(size);
        self.memory = memory;
    }

    /// Does something in a part of its own.
    fn part(&mut self, f: &mut dyn FnMut(&mut Self)) -> (Closed, BTreeMap<u32, Value>) {
        let (size, log, memory) = (self.slots.len(), self.log.len(), self.memory);
        self.graph.open(false);
        self.depth += 1;
        if self.is_fine(1) {
            f(self);
        }
        self.depth -= 1;
        let closed = self.graph.close();
        self.memory = memory;
        (closed, self.unwind(size, log))
    }

    /// Does one of two things for each lane.
    fn branch(
        &mut self,
        condition: Value,
        then: &mut dyn FnMut(&mut Self),
        other: &mut dyn FnMut(&mut Self),
    ) {
        match self.graph.bits(condition) {
            Some(0) => return self.scoped(other),
            Some(_) => return self.scoped(then),
            None => {}
        }
        let (mut first, changes) = self.part(then);
        let (mut second, other_changes) = self.part(other);
        let limit = if self.graph.is_once(condition) {
            CHEAP / 4
        } else {
            CHEAP
        };
        let costs = (self.cost(&first), self.cost(&second));
        let is_cheap = matches!(costs, (Some(a), Some(b)) if a + b <= limit);
        if is_cheap {
            self.narrow(&mut first, condition, Op::And);
            self.narrow(&mut second, condition, Op::AndNot);
            self.graph.merge(first);
            self.graph.merge(second);
        } else if first.items.is_empty() {
            let opposite = self.graph.unary(Op::Not, condition);
            self.graph
                .push(Item::If(opposite, second.items, Vec::new()));
        } else {
            self.graph
                .push(Item::If(condition, first.items, second.items));
        }
        let mut slots: Vec<u32> = changes
            .keys()
            .chain(other_changes.keys())
            .copied()
            .collect();
        slots.sort_unstable();
        slots.dedup();
        for slot in slots {
            let old = self.slots[slot as usize];
            let then = changes.get(&slot).copied().unwrap_or(old);
            let other = other_changes.get(&slot).copied().unwrap_or(old);
            let value = self.graph.select(condition, then, other);
            self.set(slot, value);
        }
    }

    /// Says how much work a part is, if all lanes may do it.
    fn cost(&self, closed: &Closed) -> Option<u32> {
        let (kills, others): (Vec<&Item>, Vec<&Item>) = closed
            .items
            .iter()
            .partition(|item| matches!(item, Item::Kill(_)));
        let mut sum = u32::try_from(kills.len()).ok()?;
        for item in others {
            sum += self.graph.cost(std::slice::from_ref(item))?;
        }
        Some(sum)
    }

    /// Makes the lanes that a part gives up depend on a condition, since all
    /// lanes will do it.
    fn narrow(&mut self, closed: &mut Closed, condition: Value, op: Op) {
        let items = std::mem::take(&mut closed.items);
        for item in items {
            let Item::Kill(value) = item else {
                closed.items.push(item);
                continue;
            };
            let value = match self.graph.bits(value) {
                Some(TRUE) if op == Op::And => condition,
                _ => self.graph.binary(op, value, condition),
            };
            self.graph.push(Item::Kill(value));
        }
    }

    /// Does statements in order.
    fn sequence(&mut self, statements: &[Statement]) {
        for (at, statement) in statements.iter().enumerate() {
            if self.has_failed || !self.is_fine(1) {
                return;
            }
            self.statement(statement);
            let Some(flow) = self.flows.last() else {
                continue;
            };
            let skip = self.slots[flow.skip as usize];
            match self.graph.bits(skip) {
                Some(0) => {}
                Some(_) => return,
                None => {
                    let rest = &statements[at + 1..];
                    if !rest.is_empty() {
                        let goes_on = self.graph.unary(Op::Not, skip);
                        self.branch(goes_on, &mut |lower| lower.sequence(rest), &mut |_| {});
                    }
                    return;
                }
            }
        }
    }

    /// Does a statement.
    fn statement(&mut self, statement: &Statement) {
        match statement {
            Statement::Block(parts) => self.scoped(&mut |lower| lower.sequence(parts)),
            Statement::Expression(expression) => {
                self.value(expression);
            }
            Statement::Declare(variable, value) => self.declare(*variable, value.as_ref()),
            Statement::If(condition, then, other) => {
                let condition = self.single(condition);
                self.branch(
                    condition,
                    &mut |lower| lower.statement(then),
                    &mut |lower| {
                        if let Some(other) = other {
                            lower.statement(other);
                        }
                    },
                );
            }
            Statement::Loop(parts) => self.scoped(&mut |lower| lower.repeat(parts)),
            Statement::Switch(value, body) => {
                self.scoped(&mut |lower| lower.switch(value, body));
            }
            Statement::Case(_) => {}
            Statement::Break => self.leave(&[FlowKind::Loop, FlowKind::Switch], true),
            Statement::Continue => self.leave(&[FlowKind::Loop], false),
            Statement::Return(value) => {
                if let Some(value) = value {
                    let values = self.value(value);
                    for (slot, value) in (self.result..).zip(values) {
                        self.set(slot, value);
                    }
                }
                self.leave(&[FlowKind::Function], true);
            }
            Statement::Discard => {
                let all = self.graph.constant(TRUE);
                self.graph.push(Item::Kill(all));
            }
        }
    }

    /// Skips the rest of all that is open up to the innermost of some kinds.
    fn leave(&mut self, kinds: &[FlowKind], ends_loop: bool) {
        let all = self.graph.constant(TRUE);
        for at in (0..self.flows.len()).rev() {
            let (kind, skip, out) = (self.flows[at].kind, self.flows[at].skip, self.flows[at].out);
            self.set(skip, all);
            let is_last = kinds.contains(&kind);
            if kind == FlowKind::Loop && (ends_loop || !is_last) {
                self.set(out, all);
            }
            if is_last {
                break;
            }
        }
    }

    /// Gives a variable a home and its first value.
    fn declare(&mut self, variable: usize, value: Option<&Expression>) {
        let first = value.map(|value| self.value(value));
        let entry = &self.tree.variables[variable];
        let words = entry.kind.words();
        if !self.is_fine(words as usize) {
            return;
        }
        if entry.is_indexed && words > MOST_PICKED {
            let start = self.memory;
            self.memory += words;
            self.graph.memory = self.graph.memory.max(self.memory);
            if self.memory > MOST_MEMORY {
                self.is_over = true;
                return;
            }
            self.homes[variable] = Some(Home::Memory(start, words));
            match first {
                Some(values) => {
                    for (at, value) in (0..).zip(values) {
                        let at = self.graph.constant(at);
                        self.graph.push(Item::Store(start, words, at, value));
                    }
                }
                None => self.graph.push(Item::Clear(start, words)),
            }
            return;
        }
        let slot = self.reserve(0);
        match first {
            Some(values) => self.slots.extend(values),
            None => self.slots.resize(self.slots.len() + words as usize, 0),
        }
        self.homes[variable] = Some(Home::Slots(slot));
    }

    /// Opens something statements can leave.
    fn push_flow(&mut self, kind: FlowKind) {
        let skip = self.reserve(2);
        self.flows.push(Flow {
            kind,
            skip,
            out: skip + 1,
        });
    }

    /// Does a switch.
    fn switch(&mut self, value: &Expression, body: &[Statement]) {
        let value = self.single(value);
        let running = self.reserve(1);
        for statement in body {
            if let Statement::Declare(variable, _) = statement {
                self.declare(*variable, None);
            }
        }
        self.push_flow(FlowKind::Switch);
        let skip = self.flows.last().map_or(0, |flow| flow.skip);
        let mut others = self.graph.constant(TRUE);
        for label in body {
            if let Statement::Case(Some(label)) = label {
                let label = self.graph.constant(*label);
                let is_same = self.graph.binary(Op::EqualInt, value, label);
                others = self.graph.binary(Op::AndNot, others, is_same);
            }
        }
        for segment in body.chunk_by(|_, next| !matches!(next, Statement::Case(_))) {
            let mut runs = self.slots[running as usize];
            let statements = match &segment[0] {
                Statement::Case(label) => {
                    let is_met = match label {
                        Some(label) => {
                            let label = self.graph.constant(*label);
                            self.graph.binary(Op::EqualInt, value, label)
                        }
                        None => others,
                    };
                    runs = self.graph.binary(Op::Or, runs, is_met);
                    self.set(running, runs);
                    &segment[1..]
                }
                _ => segment,
            };
            if statements.is_empty() {
                continue;
            }
            let skip = self.slots[skip as usize];
            let runs = self.graph.binary(Op::AndNot, runs, skip);
            self.branch(runs, &mut |lower| lower.segment(statements), &mut |_| {});
        }
        self.flows.pop();
    }

    /// Does the statements after a label. Their variables already have homes.
    fn segment(&mut self, statements: &[Statement]) {
        for (at, statement) in statements.iter().enumerate() {
            if let Statement::Declare(variable, value) = statement {
                let words = self.tree.variables[*variable].kind.words() as usize;
                let values = match value {
                    Some(value) => self.value(value),
                    None => vec![0; words],
                };
                if let Some(home) = self.homes[*variable] {
                    let place = self.at_home(home, self.tree.variables[*variable].kind.clone());
                    self.write(&place, &values);
                }
                continue;
            }
            self.sequence(std::slice::from_ref(statement));
            let skip = self
                .flows
                .last()
                .map_or(0, |flow| self.slots[flow.skip as usize]);
            match self.graph.bits(skip) {
                Some(0) => {}
                Some(_) => return,
                None => {
                    let rest = &statements[at + 1..];
                    let goes_on = self.graph.unary(Op::Not, skip);
                    self.branch(goes_on, &mut |lower| lower.segment(rest), &mut |_| {});
                    return;
                }
            }
        }
    }

    /// Does a loop: all rounds one after the other if there are few and their
    /// number is known.
    fn repeat(&mut self, parts: &Loop) {
        self.sequence(&parts.start);
        if let Some(variable) = parts.declared {
            self.declare(variable, None);
        }
        if self.work < MOST_TRIED {
            let mark = self.graph.mark();
            let (size, log, memory) = (self.slots.len(), self.log.len(), self.memory);
            self.trying += 1;
            let is_done = self.write_out(parts);
            self.trying -= 1;
            if is_done {
                return;
            }
            self.graph.go_back(&mark);
            self.unwind(size, log);
            self.memory = memory;
            if self.trying > 0 {
                self.has_failed = true;
                return;
            }
            self.has_failed = false;
        } else if self.trying > 0 {
            self.has_failed = true;
            return;
        }
        self.round(parts);
    }

    /// Tries to do all rounds of a loop one after the other.
    fn write_out(&mut self, parts: &Loop) -> bool {
        self.push_flow(FlowKind::Loop);
        let (skip, out) = self
            .flows
            .last()
            .map_or((0, 0), |flow| (flow.skip, flow.out));
        let start = self.graph.nodes.len();
        let mut is_done = false;
        for round in 0..=MOST_ROUNDS {
            if !parts.is_late || round > 0 {
                match self
                    .condition(parts)
                    .map_or(Some(TRUE), |value| self.graph.bits(value))
                {
                    Some(0) => {
                        is_done = true;
                        break;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
            self.set(skip, 0);
            self.statement(&parts.body);
            if self.has_failed || self.is_over {
                break;
            }
            match self.graph.bits(self.slots[out as usize]) {
                Some(0) => {}
                Some(_) => {
                    is_done = true;
                    break;
                }
                None => break,
            }
            if let Some(step) = &parts.step {
                self.value(step);
            }
            if self.graph.nodes.len() - start > MOST_WRITTEN || self.has_failed {
                break;
            }
        }
        self.flows.pop();
        is_done && !self.has_failed
    }

    /// Computes the condition of a loop.
    fn condition(&mut self, parts: &Loop) -> Option<Value> {
        let value = self.single(parts.condition.as_ref()?);
        if let Some(variable) = parts.declared
            && let Some(Home::Slots(slot)) = self.homes[variable]
        {
            self.set(slot, value);
        }
        Some(value)
    }

    /// Does a loop whose rounds are counted when it runs.
    fn round(&mut self, parts: &Loop) {
        self.push_flow(FlowKind::Loop);
        let (skip, out) = self
            .flows
            .last()
            .map_or((0, 0), |flow| (flow.skip, flow.out));
        let mut has_effect = parts.is_late || parts.declared.is_some();
        if let Some(condition) = &parts.condition {
            condition.walk(&mut |part| {
                has_effect |= matches!(
                    part.form,
                    Form::Assign(..) | Form::Step(..) | Form::Call(..) | Form::BuiltIn(..)
                );
            });
        }
        let (size, log, memory) = (self.slots.len(), self.log.len(), self.memory);
        let slots = self.changing(parts);
        self.graph.open(true);
        self.depth += 1;
        let mut carried = Vec::with_capacity(slots.len());
        for slot in &slots {
            let first = self.slots[*slot as usize];
            let value = self.graph.fresh(Op::Phi, *slot);
            carried.push([value, first, NOTHING]);
            self.set(*slot, value);
        }
        let mut condition = NOTHING;
        if !has_effect && let Some(value) = self.condition(parts) {
            condition = value;
        }
        self.graph.open(false);
        if has_effect && !parts.is_late {
            self.stop_unless(parts, out, skip);
        }
        let is_skipped = self.slots[skip as usize];
        let runs = self.graph.unary(Op::Not, is_skipped);
        self.branch(runs, &mut |lower| lower.statement(&parts.body), &mut |_| {});
        let is_out = self.slots[out as usize];
        let stays = self.graph.unary(Op::Not, is_out);
        self.branch(
            stays,
            &mut |lower| {
                if let Some(step) = &parts.step {
                    lower.value(step);
                }
                if parts.is_late {
                    lower.stop_unless(parts, out, skip);
                }
            },
            &mut |_| {},
        );
        let leave = self.slots[out as usize];
        for ([_, _, next], slot) in carried.iter_mut().zip(&slots) {
            *next = self.slots[*slot as usize];
        }
        let body = self.graph.close().items;
        let header = self.graph.close().items;
        self.depth -= 1;
        self.unwind(size, log);
        self.memory = memory;
        self.flows.pop();
        for ([value, ..], slot) in carried.iter().zip(&slots) {
            self.graph.adopt(*value);
            self.set(*slot, *value);
        }
        self.graph.push(Item::Loop(Box::new(Round {
            carried,
            header,
            condition,
            body,
            leave,
        })));
    }

    /// Ends a loop if its condition does not hold.
    fn stop_unless(&mut self, parts: &Loop, out: u32, skip: u32) {
        if let Some(value) = self.condition(parts) {
            let stops = self.graph.unary(Op::Not, value);
            self.set(out, stops);
            self.set(skip, stops);
        }
    }

    /// Returns the slots that may change in a loop.
    fn changing(&mut self, parts: &Loop) -> Vec<u32> {
        let mut variables = Vec::new();
        let mut callees = Vec::new();
        {
            let mut look = |part: &Expression| self.note_change(part, &mut variables, &mut callees);
            if let Some(condition) = &parts.condition {
                condition.walk(&mut look);
            }
            if let Some(step) = &parts.step {
                step.walk(&mut look);
            }
            parts.body.walk(&mut look);
        }
        for callee in callees {
            variables.extend(self.written(callee).iter());
        }
        variables.extend(parts.declared);
        let mut slots = Vec::new();
        for variable in variables {
            if let Some(Home::Slots(first)) = self.homes[variable] {
                slots.extend(first..first + self.tree.variables[variable].kind.words());
            }
        }
        let returns = parts.body.any(&|part| matches!(part, Statement::Return(_)));
        let leaves = parts.body.any(&|part| matches!(part, Statement::Continue));
        let outer = self.flows.len() - 1;
        if returns || leaves {
            for flow in &self.flows[..outer] {
                slots.extend([flow.skip, flow.out]);
            }
        }
        if returns {
            let end = self
                .flows
                .iter()
                .rev()
                .find(|flow| flow.kind == FlowKind::Function);
            slots.extend(self.result..end.map_or(self.result, |flow| flow.skip));
        }
        slots.retain(|slot| (*slot as usize) < self.slots.len());
        slots.sort_unstable();
        slots.dedup();
        slots
    }

    /// Notes which variable an expression changes or which function it calls.
    fn note_change(&self, part: &Expression, variables: &mut Vec<usize>, callees: &mut Vec<usize>) {
        match &part.form {
            Form::Assign(_, target, _) | Form::Step(target, ..) => variables.extend(root(target)),
            Form::BuiltIn(entry, arguments) if LIBRARY[usize::from(*entry)].duty == Duty::Modf => {
                variables.extend(root(&arguments[1]));
            }
            Form::Call(callee, arguments) => {
                let signature = &self.tree.functions[*callee].signature;
                for ((_, role), argument) in signature.iter().zip(arguments) {
                    if matches!(role, Role::Returned | Role::Shared) {
                        variables.extend(root(argument));
                    }
                }
                callees.push(*callee);
            }
            _ => {}
        }
    }

    /// Returns the global variables a function changes.
    fn written(&mut self, function: usize) -> Rc<Vec<usize>> {
        if let Some(known) = &self.written[function] {
            return known.clone();
        }
        let mut variables = Vec::new();
        let mut callees = Vec::new();
        for statement in self.tree.functions[function].body.iter().flatten() {
            statement.walk(&mut |part| self.note_change(part, &mut variables, &mut callees));
        }
        callees.sort_unstable();
        callees.dedup();
        for callee in callees {
            variables.extend(self.written(callee).iter());
        }
        variables.retain(|variable| self.is_global[*variable]);
        variables.sort_unstable();
        variables.dedup();
        let out = Rc::new(variables);
        self.written[function] = Some(out.clone());
        out
    }

    /// Calls a function of the shader and returns its result.
    fn call(&mut self, number: usize, arguments: &[Expression]) -> Vec<Value> {
        let function = &self.tree.functions[number];
        let words = function.result.words();
        if !self.is_fine(words as usize + 8) || self.has_failed {
            return vec![0; words as usize];
        }
        let mut places = Vec::new();
        let mut values = Vec::new();
        for ((kind, role), argument) in function.signature.iter().zip(arguments) {
            if matches!(role, Role::Returned | Role::Shared) {
                let place = self.place(argument);
                values.push(match role {
                    Role::Shared => self.read(&place),
                    _ => vec![0; kind.words() as usize],
                });
                places.push(Some(place));
            } else {
                values.push(self.value(argument));
                places.push(None);
            }
        }
        let (size, memory) = (self.slots.len(), self.memory);
        for (variable, values) in function.parameters.iter().zip(&values) {
            self.declare(*variable, None);
            if let Some(home) = self.homes[*variable] {
                let place = self.at_home(home, self.tree.variables[*variable].kind.clone());
                self.write(&place, values);
            }
        }
        let outer = self.result;
        self.result = self.reserve(words);
        self.push_flow(FlowKind::Function);
        self.depth += 1;
        if let Some(body) = &function.body {
            self.sequence(body);
        }
        self.depth -= 1;
        self.flows.pop();
        let first = self.result as usize;
        let result = self.slots[first..first + words as usize].to_vec();
        self.result = outer;
        for (variable, place) in function.parameters.iter().zip(places) {
            if let (Some(place), Some(home)) = (place, self.homes[*variable]) {
                let own = self.at_home(home, self.tree.variables[*variable].kind.clone());
                let values = self.read(&own);
                self.write(&place, &values);
            }
        }
        self.slots.truncate(size);
        self.memory = memory;
        result
    }

    /// Returns the place of a whole variable.
    fn at_home(&self, home: Home, kind: Type) -> Place {
        let (offset, unit, is_block) = match home {
            Home::Slots(first) => (first, 0, false),
            Home::Memory(..) => (0, 0, false),
            Home::Uniform(word, unit) => (word, unit, false),
            Home::Block(_, first) => (first, 0, true),
        };
        let layout = Layout {
            is_block,
            is_row_major: false,
        };
        Place {
            holder: Holder::Home(home),
            offset,
            unit,
            picks: Vec::new(),
            step: 1,
            kind,
            layout,
            is_whole: false,
            taken: None,
        }
    }

    /// Finds the part of a variable or value an expression means.
    fn place(&mut self, expression: &Expression) -> Place {
        match &expression.form {
            Form::Variable(variable) => {
                let entry = &self.tree.variables[*variable];
                let Some(home) = self.homes[*variable] else {
                    return Self::alone(vec![0; entry.kind.words() as usize], entry.kind.clone());
                };
                let mut place = self.at_home(home, entry.kind.clone());
                match entry.role {
                    Role::Block(_) => place.is_whole = true,
                    Role::Member(block, member) => {
                        let content = &self.tree.blocks[block as usize].content;
                        place.layout.is_row_major = content.members[member as usize].is_row_major;
                    }
                    _ => {}
                }
                place
            }
            Form::Member(value, member) => {
                let mut place = self.place(value);
                let Base::Struct(structure) = place.kind.base.clone() else {
                    return place;
                };
                let at = *member as usize;
                let (offset, layout) = place.layout.members(&structure, place.is_whole)[at];
                let before = &structure.members[..at];
                place.unit += before
                    .iter()
                    .map(|member| member.kind.samplers())
                    .sum::<u32>();
                place.offset += offset;
                place.layout = layout;
                place.is_whole = false;
                place.kind = structure.members[at].kind.clone();
                place
            }
            Form::Index(value, index) => {
                let mut place = self.place(value);
                let index_value = self.single(index);
                let is_signed = index.kind.base == Base::Int;
                self.enter(&mut place, index_value, is_signed);
                place
            }
            Form::Swizzle(value, taken) => {
                let mut place = self.place(value);
                place.taken = Some(match place.taken {
                    Some(old) => taken.iter().map(|at| old[usize::from(*at)]).collect(),
                    None => taken.clone(),
                });
                place
            }
            _ => {
                let values = self.value(expression);
                Self::alone(values, expression.kind.clone())
            }
        }
    }

    /// Makes a place of values that belong to no variable.
    fn alone(values: Vec<Value>, kind: Type) -> Place {
        Place {
            holder: Holder::Values(Rc::new(values)),
            offset: 0,
            unit: 0,
            picks: Vec::new(),
            step: 1,
            kind,
            layout: Layout::DENSE,
            is_whole: false,
            taken: None,
        }
    }

    /// Goes from a list, matrix or vector to one of its elements.
    fn enter(&mut self, place: &mut Place, index: Value, is_signed: bool) {
        let kind = place.kind.clone();
        let (count, stride, units);
        if let Some(length) = kind.list {
            let element = kind.element();
            if place.is_whole
                && let Holder::Home(Home::Block(block, _)) = &mut place.holder
            {
                *block += self.graph.bits(index).unwrap_or(0).min(length - 1);
                place.kind = element;
                return;
            }
            count = length;
            stride = place.layout.list_stride(&element);
            units = element.samplers();
            place.kind = element;
        } else if kind.columns > 1 {
            let (column, row) = place.layout.strides(&kind);
            count = u32::from(kind.columns);
            stride = column;
            units = 0;
            place.step = row;
            place.kind = Type::vector(kind.base, kind.rows);
        } else {
            let taken = place.taken.take();
            count = taken.as_ref().map_or(u32::from(kind.rows), |taken| {
                u32::try_from(taken.len()).unwrap_or(1)
            });
            stride = place.step;
            units = 0;
            place.kind = Type::scalar(kind.base);
            if let Some(taken) = taken {
                let values: Vec<Value> = taken
                    .iter()
                    .map(|at| self.graph.constant(u32::from(*at)))
                    .collect();
                let index = self.bound(index, count, is_signed);
                let index = self.graph.pick(index, &values);
                self.advance(place, index, u32::from(kind.rows), stride, units);
                return;
            }
        }
        let index = self.bound(index, count, is_signed);
        self.advance(place, index, count, stride, units);
    }

    /// Makes sure an index is less than a count.
    fn bound(&mut self, index: Value, count: u32, is_signed: bool) -> Value {
        let last = self.graph.constant(count - 1);
        if !is_signed {
            return self.graph.binary(Op::MinUint, index, last);
        }
        let zero = self.graph.constant(0);
        let index = self.graph.binary(Op::MaxInt, index, zero);
        self.graph.binary(Op::MinInt, index, last)
    }

    /// Moves a place by some elements.
    fn advance(&mut self, place: &mut Place, index: Value, count: u32, stride: u32, units: u32) {
        match self.graph.bits(index) {
            Some(at) => {
                place.offset += at * stride;
                place.unit += at * units;
            }
            None => place.picks.push(Pick {
                index,
                count,
                stride,
                units,
            }),
        }
    }

    /// Calls `f` with the words of a place: where they lie, after how many
    /// textures, and whether they are truth values or textures.
    fn words(place: &Place) -> Vec<(u32, u32, Base)> {
        let mut out = Vec::new();
        if place.kind.is_basic() && place.kind.columns == 1 {
            let rows: Vec<u8> = place
                .taken
                .clone()
                .unwrap_or_else(|| (0..place.kind.rows).collect());
            for row in rows {
                let at = place.offset + u32::from(row) * place.step;
                out.push((at, place.unit, place.kind.base.clone()));
            }
            return out;
        }
        let (offset, unit) = (place.offset, place.unit);
        place
            .layout
            .leaves(&place.kind, place.is_whole, offset, unit, &mut |leaf| {
                let base = match leaf.base {
                    Base::Struct(_) => Base::Void,
                    base => base.clone(),
                };
                out.push((leaf.at, leaf.unit, base));
            });
        out
    }

    /// Reads a place.
    fn read(&mut self, place: &Place) -> Vec<Value> {
        let words = Self::words(place);
        if !self.is_fine(words.len()) {
            return vec![0; words.len()];
        }
        let sum = match &place.holder {
            Holder::Home(Home::Slots(_)) | Holder::Values(_) => 0,
            Holder::Home(_) if place.picks.is_empty() => 0,
            Holder::Home(_) => self.total(&place.picks, |pick| pick.stride),
        };
        let mut out = Vec::with_capacity(words.len());
        for (at, unit, base) in words {
            let value = match &place.holder {
                Holder::Home(Home::Slots(_)) => {
                    self.pick(&|lower, at| lower.slots[at as usize], at, &place.picks)
                }
                Holder::Values(values) => self.pick(&|_, at| values[at as usize], at, &place.picks),
                Holder::Home(home) if matches!(base, Base::Sampler(..)) => {
                    let _ = home;
                    self.texture_unit(unit, &place.picks)
                }
                Holder::Home(Home::Uniform(..)) => {
                    let value = if place.picks.is_empty() {
                        self.graph.add(Op::Word, [NOTHING; 3], at, 0)
                    } else {
                        self.graph.add(Op::WordAt, [sum, NOTHING, NOTHING], at, 0)
                    };
                    self.outer_truth(value, &base)
                }
                Holder::Home(Home::Block(block, _)) => {
                    let value = if place.picks.is_empty() {
                        self.graph.add(Op::BlockWord, [NOTHING; 3], *block, at)
                    } else {
                        self.graph
                            .add(Op::BlockWordAt, [sum, NOTHING, NOTHING], *block, at)
                    };
                    self.outer_truth(value, &base)
                }
                Holder::Home(Home::Memory(start, count)) => {
                    let at = self.graph.constant(at);
                    let index = self.graph.binary(Op::AddInt, sum, at);
                    self.graph
                        .add(Op::Load, [index, NOTHING, NOTHING], *start, *count)
                }
            };
            out.push(value);
        }
        out
    }

    /// Turns the truth values of uniforms into those of steps.
    fn outer_truth(&mut self, value: Value, base: &Base) -> Value {
        if *base != Base::Bool {
            return value;
        }
        let zero = self.graph.constant(0);
        let is_false = self.graph.binary(Op::EqualInt, value, zero);
        self.graph.unary(Op::Not, is_false)
    }

    /// Returns the unit of a texture.
    fn texture_unit(&mut self, unit: u32, picks: &[Pick]) -> Value {
        self.pick_unit(unit, picks)
    }

    /// Picks the unit of a texture by the indices that are not known.
    fn pick_unit(&mut self, unit: u32, picks: &[Pick]) -> Value {
        let Some((pick, rest)) = picks.split_first() else {
            return self.graph.add(Op::Unit, [NOTHING; 3], unit, 0);
        };
        let values: Vec<Value> = (0..pick.count)
            .map(|at| self.pick_unit(unit + at * pick.units, rest))
            .collect();
        self.graph.pick(pick.index, &values)
    }

    /// Adds up indices times their strides.
    fn total(&mut self, picks: &[Pick], stride: impl Fn(&Pick) -> u32) -> Value {
        let mut sum = 0;
        for pick in picks {
            let by = self.graph.constant(stride(pick));
            let part = self.graph.binary(Op::MulInt, pick.index, by);
            sum = self.graph.binary(Op::AddInt, sum, part);
        }
        sum
    }

    /// Picks a word by the indices that are not known.
    fn pick(&mut self, read: &dyn Fn(&Self, u32) -> Value, at: u32, picks: &[Pick]) -> Value {
        let Some((pick, rest)) = picks.split_first() else {
            return read(self, at);
        };
        if !self.is_fine(pick.count as usize) {
            return 0;
        }
        let values: Vec<Value> = (0..pick.count)
            .map(|number| self.pick(read, at + number * pick.stride, rest))
            .collect();
        self.graph.pick(pick.index, &values)
    }

    /// Stores into a place.
    fn write(&mut self, place: &Place, values: &[Value]) {
        let words = Self::words(place);
        if !self.is_fine(words.len()) {
            return;
        }
        match &place.holder {
            Holder::Home(Home::Slots(_)) => {
                for ((at, ..), value) in words.into_iter().zip(values) {
                    self.put(at, *value, &place.picks, None);
                }
            }
            Holder::Home(Home::Memory(start, count)) => {
                let sum = self.total(&place.picks, |pick| pick.stride);
                for ((at, ..), value) in words.into_iter().zip(values) {
                    let at = self.graph.constant(at);
                    let index = self.graph.binary(Op::AddInt, sum, at);
                    self.graph.push(Item::Store(*start, *count, index, *value));
                }
            }
            _ => {}
        }
    }

    /// Stores into the slot the indices pick, where `chosen` holds.
    fn put(&mut self, at: u32, value: Value, picks: &[Pick], chosen: Option<Value>) {
        let Some((pick, rest)) = picks.split_first() else {
            let value = match chosen {
                Some(chosen) => {
                    let old = self.slots[at as usize];
                    self.graph.select(chosen, value, old)
                }
                None => value,
            };
            self.set(at, value);
            return;
        };
        if !self.is_fine(pick.count as usize) {
            return;
        }
        for number in 0..pick.count {
            let same = self.graph.constant(number);
            let mut is_same = self.graph.binary(Op::EqualInt, pick.index, same);
            if let Some(chosen) = chosen {
                is_same = self.graph.binary(Op::And, is_same, chosen);
            }
            self.put(at + number * pick.stride, value, rest, Some(is_same));
        }
    }

    /// Computes an expression that is a single word.
    fn single(&mut self, expression: &Expression) -> Value {
        self.value(expression).first().copied().unwrap_or(0)
    }

    /// Computes an expression.
    pub fn value(&mut self, expression: &Expression) -> Vec<Value> {
        let words = expression.kind.words() as usize;
        if !self.is_fine(1 + words / 4) || self.has_failed {
            return vec![0; words];
        }
        self.depth += 1;
        let out = self.value_inside(expression);
        self.depth -= 1;
        out
    }

    /// Computes an expression after its depth was counted.
    fn value_inside(&mut self, expression: &Expression) -> Vec<Value> {
        let kind = &expression.kind;
        match &expression.form {
            Form::Constant(words) => {
                let mut out = Vec::with_capacity(words.len());
                let mut words = words.iter();
                Layout::DENSE.leaves(kind, false, 0, 0, &mut |leaf| {
                    let bits = words.next().copied().unwrap_or(0);
                    let is_truth = *leaf.base == Base::Bool && bits != 0;
                    out.push(self.graph.constant(if is_truth { TRUE } else { bits }));
                });
                out
            }
            Form::Variable(_) | Form::Member(..) | Form::Index(..) | Form::Swizzle(..) => {
                let place = self.place(expression);
                self.read(&place)
            }
            Form::Unary(operation, value) => {
                let values = self.value(value);
                let op = match (operation, &value.kind.base) {
                    (Unary::Not | Unary::Invert, _) => Op::Not,
                    (Unary::Negate, Base::Float) => Op::Negate,
                    (Unary::Negate, _) => {
                        let zero = self.graph.constant(0);
                        return values
                            .iter()
                            .map(|value| self.graph.binary(Op::SubInt, zero, *value))
                            .collect();
                    }
                };
                values
                    .iter()
                    .map(|value| self.graph.unary(op, *value))
                    .collect()
            }
            Form::Binary(operation, left, right) => self.binary(*operation, left, right),
            Form::Assign(operation, target, value) => {
                let place = self.place(target);
                let mut values = self.value(value);
                if let Some(operation) = operation {
                    let old = self.read(&place);
                    values = self.combine(*operation, (&old, &target.kind), (&values, &value.kind));
                }
                self.write(&place, &values);
                values
            }
            Form::Step(target, is_up, is_new) => {
                let place = self.place(target);
                let old = self.read(&place);
                let (op, one) = match (&kind.base, is_up) {
                    (Base::Float, true) => (Op::Add, 1.0_f32.to_bits()),
                    (Base::Float, false) => (Op::Sub, 1.0_f32.to_bits()),
                    (_, true) => (Op::AddInt, 1),
                    (_, false) => (Op::SubInt, 1),
                };
                let one = self.graph.constant(one);
                let new: Vec<Value> = old
                    .iter()
                    .map(|value| self.graph.binary(op, *value, one))
                    .collect();
                self.write(&place, &new);
                if *is_new { new } else { old }
            }
            Form::Choice(parts) => {
                let [condition, then, other] = &**parts;
                let condition = self.single(condition);
                self.choose(condition, then, other)
            }
            Form::Sequence(parts) => {
                self.value(&parts[0]);
                self.value(&parts[1])
            }
            Form::Construct(parts) => self.construct(kind, parts),
            Form::Call(number, arguments) => self.call(*number, arguments),
            Form::BuiltIn(entry, arguments) => {
                self.library(LIBRARY[usize::from(*entry)].duty, kind, arguments)
            }
        }
    }

    /// Computes one of two values, each only where it is needed.
    fn choose(&mut self, condition: Value, then: &Expression, other: &Expression) -> Vec<Value> {
        let words = then.kind.words();
        let first = self.reserve(words);
        let store = |expression: &Expression, lower: &mut Self| {
            let values = lower.value(expression);
            for (slot, value) in (first..).zip(values) {
                lower.set(slot, value);
            }
        };
        self.branch(condition, &mut |lower| store(then, lower), &mut |lower| {
            store(other, lower)
        });
        let start = first as usize;
        let out = self.slots[start..start + words as usize].to_vec();
        self.slots.truncate(start);
        out
    }

    /// Computes an operation with two operands.
    fn binary(&mut self, operation: Binary, left: &Expression, right: &Expression) -> Vec<Value> {
        if matches!(operation, Binary::Both | Binary::Any) {
            let condition = self.single(left);
            let known = if operation == Binary::Any { TRUE } else { 0 };
            let first = self.reserve(1);
            let known = self.graph.constant(known);
            self.set(first, known);
            let mut then = |lower: &mut Self| {
                let value = lower.single(right);
                lower.set(first, value);
            };
            if operation == Binary::Both {
                self.branch(condition, &mut then, &mut |_| {});
            } else {
                self.branch(condition, &mut |_| {}, &mut then);
            }
            let out = self.slots[first as usize];
            self.slots.truncate(first as usize);
            return vec![out];
        }
        let a = self.value(left);
        let b = self.value(right);
        self.combine(operation, (&a, &left.kind), (&b, &right.kind))
    }

    /// Combines two values.
    fn combine(
        &mut self,
        operation: Binary,
        (a, a_kind): (&[Value], &Type),
        (b, b_kind): (&[Value], &Type),
    ) -> Vec<Value> {
        let base = &a_kind.base;
        let is_float = *base == Base::Float;
        let is_signed = *base == Base::Int;
        if matches!(operation, Binary::Equal | Binary::Unequal) {
            let same = self.same(a_kind, a, b);
            let out = if operation == Binary::Equal {
                same
            } else {
                self.graph.unary(Op::Not, same)
            };
            return vec![out];
        }
        if operation == Binary::Multiply && a_kind.rows * b_kind.rows > 1 {
            let is_product = (a_kind.columns > 1 && b_kind.words() > 1)
                || (b_kind.columns > 1 && a_kind.words() > 1);
            if is_product {
                return self.product((a, a_kind), (b, b_kind));
            }
        }
        let op = match operation {
            Binary::Add if is_float => Op::Add,
            Binary::Subtract if is_float => Op::Sub,
            Binary::Multiply if is_float => Op::Mul,
            Binary::Divide if is_float => Op::Div,
            Binary::Add => Op::AddInt,
            Binary::Subtract => Op::SubInt,
            Binary::Multiply => Op::MulInt,
            Binary::Divide if is_signed => Op::DivInt,
            Binary::Divide => Op::DivUint,
            Binary::Remainder if is_signed => Op::RemInt,
            Binary::Remainder => Op::RemUint,
            Binary::ShiftLeft => Op::ShiftLeft,
            Binary::ShiftRight if is_signed => Op::ShiftRight,
            Binary::ShiftRight => Op::ShiftDown,
            Binary::And => Op::And,
            Binary::Or => Op::Or,
            Binary::ExclusiveOr | Binary::Either => Op::Xor,
            Binary::Less | Binary::Greater | Binary::LessEqual | Binary::GreaterEqual => {
                let is_turned = matches!(operation, Binary::Greater | Binary::GreaterEqual);
                let or_equal = matches!(operation, Binary::LessEqual | Binary::GreaterEqual);
                let (a, b) = if is_turned {
                    (b[0], a[0])
                } else {
                    (a[0], b[0])
                };
                return vec![self.less(base, a, b, or_equal)];
            }
            Binary::Equal | Binary::Unequal | Binary::Both | Binary::Any => return Vec::new(),
        };
        let count = a.len().max(b.len());
        (0..count)
            .map(|at| self.graph.binary(op, a[at % a.len()], b[at % b.len()]))
            .collect()
    }

    /// Compares two words: less, or also equal.
    fn less(&mut self, base: &Base, a: Value, b: Value, or_equal: bool) -> Value {
        let op = match base {
            Base::Float if or_equal => return self.graph.binary(Op::LessEqual, a, b),
            Base::Float => return self.graph.binary(Op::Less, a, b),
            Base::Int => Op::LessInt,
            _ => Op::LessUint,
        };
        if or_equal {
            let is_greater = self.graph.binary(op, b, a);
            return self.graph.unary(Op::Not, is_greater);
        }
        self.graph.binary(op, a, b)
    }

    /// Says whether all parts of two values are equal.
    fn same(&mut self, kind: &Type, a: &[Value], b: &[Value]) -> Value {
        let mut sum = self.graph.constant(TRUE);
        let mut pairs = a.iter().zip(b);
        Layout::DENSE.leaves(kind, false, 0, 0, &mut |leaf| {
            if let Some((a, b)) = pairs.next() {
                let op = if *leaf.base == Base::Float {
                    Op::Equal
                } else {
                    Op::EqualInt
                };
                let part = self.graph.binary(op, *a, *b);
                sum = self.graph.binary(Op::And, sum, part);
            }
        });
        sum
    }

    /// Multiplies matrices with each other or with vectors.
    fn product(
        &mut self,
        (a, a_kind): (&[Value], &Type),
        (b, b_kind): (&[Value], &Type),
    ) -> Vec<Value> {
        let (a_columns, a_rows) = if a_kind.columns > 1 {
            (usize::from(a_kind.columns), usize::from(a_kind.rows))
        } else {
            (usize::from(a_kind.rows), 1)
        };
        let b_rows = usize::from(b_kind.rows);
        let mut out = Vec::new();
        for column in b.chunks(b_rows) {
            for row in 0..a_rows {
                let mut sum = None;
                for (at, factor) in column.iter().enumerate().take(a_columns) {
                    let part = self.graph.binary(Op::Mul, a[at * a_rows + row], *factor);
                    sum = Some(match sum {
                        Some(sum) => self.graph.binary(Op::Add, sum, part),
                        None => part,
                    });
                }
                out.extend(sum);
            }
        }
        out
    }

    /// Turns a word of one type into another.
    fn convert(&mut self, value: Value, from: &Base, to: &Base) -> Value {
        let one = 1.0_f32.to_bits();
        let zero = self.graph.constant(0);
        match (from, to) {
            (Base::Int, Base::Float) => self.graph.unary(Op::FromInt, value),
            (Base::Uint, Base::Float) => self.graph.unary(Op::FromUint, value),
            (Base::Bool, Base::Float | Base::Int | Base::Uint) => {
                let one = self
                    .graph
                    .constant(if *to == Base::Float { one } else { 1 });
                self.graph.binary(Op::And, value, one)
            }
            (Base::Float, Base::Int) => self.graph.unary(Op::ToInt, value),
            (Base::Float, Base::Uint) => self.graph.unary(Op::ToUint, value),
            (Base::Float, Base::Bool) => self.graph.binary(Op::Unequal, value, zero),
            (Base::Int | Base::Uint, Base::Bool) => {
                let is_zero = self.graph.binary(Op::EqualInt, value, zero);
                self.graph.unary(Op::Not, is_zero)
            }
            _ => value,
        }
    }

    /// Puts together a value from others.
    fn construct(&mut self, kind: &Type, parts: &[Expression]) -> Vec<Value> {
        if !kind.is_basic() {
            return parts.iter().flat_map(|part| self.value(part)).collect();
        }
        let first = &parts[0].kind;
        let words = kind.words() as usize;
        let rows = usize::from(kind.rows);
        if parts.len() == 1 && (first.is_scalar() || first.is_matrix() && kind.is_matrix()) {
            let values = self.value(&parts[0]);
            let first_rows = usize::from(first.rows);
            let (zero, one) = (self.graph.constant(0), self.graph.float(1.0));
            if first.is_scalar() {
                let value = self.convert(values[0], &first.base, &kind.base);
                return (0..words)
                    .map(|at| {
                        let is_filled = kind.columns == 1 || at / rows == at % rows;
                        if is_filled { value } else { zero }
                    })
                    .collect();
            }
            return (0..words)
                .map(|at| {
                    let (column, row) = (at / rows, at % rows);
                    if column < usize::from(first.columns) && row < first_rows {
                        values[column * first_rows + row]
                    } else if column == row {
                        one
                    } else {
                        zero
                    }
                })
                .collect();
        }
        let mut out = Vec::with_capacity(words);
        for part in parts {
            for value in self.value(part) {
                if out.len() < words {
                    out.push(self.convert(value, &part.kind.base, &kind.base));
                }
            }
        }
        out
    }

    /// Calls a function of the language.
    fn library(&mut self, duty: Duty, kind: &Type, arguments: &[Expression]) -> Vec<Value> {
        match duty {
            Duty::Texture(how) => self.look(how, kind, arguments),
            Duty::Modf => {
                let values = self.value(&arguments[0]);
                let place = self.place(&arguments[1]);
                let whole: Vec<Value> = values
                    .iter()
                    .map(|value| self.graph.unary(Op::Trunc, *value))
                    .collect();
                self.write(&place, &whole);
                values
                    .iter()
                    .zip(whole)
                    .map(|(value, whole)| self.graph.binary(Op::Sub, *value, whole))
                    .collect()
            }
            Duty::TextureSize => {
                let unit = self.single(&arguments[0]);
                let level = self.single(&arguments[1]);
                (0..kind.words())
                    .map(|at| self.graph.add(Op::Size, [level, unit, NOTHING], at, 0))
                    .collect()
            }
            _ => {
                let values: Vec<Vec<Value>> = arguments
                    .iter()
                    .map(|argument| self.value(argument))
                    .collect();
                let ends = [&arguments[0].kind, &arguments[arguments.len() - 1].kind];
                functions::compute(&mut self.graph, duty, kind, ends, &values)
            }
        }
    }

    /// Looks at a texture.
    fn look(&mut self, how: Fetch, kind: &Type, arguments: &[Expression]) -> Vec<Value> {
        let unit = self.single(&arguments[0]);
        let mut place = self.value(&arguments[1]);
        let Base::Sampler(shape, numbers) = arguments[0].kind.base else {
            return Vec::new();
        };
        let mut rest: Vec<Vec<Value>> = arguments[2..]
            .iter()
            .map(|argument| self.value(argument))
            .collect();
        let offset_at = match () {
            () if how.has_changes => 2,
            () if how.has_level || how.is_exact => 1,
            () => 0,
        };
        let mut offset = [0; 3];
        if how.has_offset {
            for (offset, value) in offset.iter_mut().zip(rest.remove(offset_at)) {
                *offset = self.graph.bits(value).unwrap_or(0).cast_signed();
            }
        }
        let sight = functions::sight(
            &mut self.graph,
            (shape, numbers),
            how,
            unit,
            &mut place,
            &rest,
            (offset, self.stage),
        );
        let out = sight.out;
        let number = u32::try_from(self.graph.sights.len()).unwrap_or(NOTHING);
        self.graph.sights.push(sight);
        self.graph.push(Item::Look(number));
        out[..kind.words() as usize].to_vec()
    }
}
