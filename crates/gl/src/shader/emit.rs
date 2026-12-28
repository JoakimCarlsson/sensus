//! Turns graphs of values into steps over registers: leaves out what nobody
//! needs, joins operations that follow each other and hands out registers.

use super::graph::{Graph, Item, NOTHING, Node, Round, SightLevel, TRUE, Value};
use super::run::{Code, Look, LookLevel, NONE, Op, Step};

/// A step before registers are known.
#[derive(Clone, Copy, Debug)]
struct Draft {
    /// The operation.
    op: Op,
    /// The value that is computed.
    to: Value,
    /// The operands.
    args: [Value; 8],
    /// A number that belongs to the operation.
    x: u32,
    /// Another such number.
    y: u32,
}

/// The steps of a shader with the registers of the wanted values.
pub(super) struct Emitted {
    /// The steps.
    pub code: Code,
    /// The registers.
    pub results: Vec<Vec<u16>>,
}

/// Works out steps.
struct Emitter<'a> {
    /// The values.
    graph: &'a Graph,
    /// Whether values are needed.
    is_live: Vec<bool>,
    /// How often values are needed.
    uses: Vec<u32>,
    /// The part each value is computed in; 0 for those computed once.
    parts: Vec<u32>,
    /// How many parts there are.
    part_count: u32,
    /// What each value is computed with, after joining.
    tiles: Vec<Option<Tile>>,
    /// The steps so far.
    drafts: Vec<Draft>,
    /// The first and last steps of loops, outer ones first.
    loops: Vec<(usize, usize)>,
    /// How many values there are, copies included.
    count: u32,
}

/// An operation with up to eight operands.
#[derive(Clone, Copy, Debug)]
struct Tile {
    /// The operation.
    op: Op,
    /// The operands.
    args: [Value; 8],
}

/// Turns a graph into steps, or gives nothing if it needs too many registers.
pub(super) fn emit(graph: &Graph, items: &[Item], results: &[Vec<Value>]) -> Option<Emitted> {
    let count = graph.nodes.len();
    let mut emitter = Emitter {
        graph,
        is_live: vec![false; count],
        uses: vec![0; count],
        parts: vec![0; count],
        part_count: 1,
        tiles: vec![None; count],
        drafts: Vec::new(),
        loops: Vec::new(),
        count: u32::try_from(count).ok()?,
    };
    emitter.find_live(items, results);
    emitter.count_uses(items, results);
    emitter.join(&graph.once);
    emitter.join_items(items);
    for value in &graph.once {
        emitter.compute(*value);
    }
    let once = std::mem::take(&mut emitter.drafts);
    emitter.draft_items(items);
    let steps = std::mem::take(&mut emitter.drafts);
    Allocator::new(&emitter).allocate(&once, &steps, results)
}

/// Makes eight operands out of fewer.
fn operands(values: &[Value]) -> [Value; 8] {
    let mut out = [NOTHING; 8];
    out[..values.len()].copy_from_slice(values);
    out
}

impl Emitter<'_> {
    /// Notes that a value is needed with all it is made of. Says whether that
    /// is news.
    fn mark(&mut self, value: Value) -> bool {
        if value == NOTHING || self.is_live[value as usize] {
            return false;
        }
        let mut waiting = vec![value];
        while let Some(value) = waiting.pop() {
            if value == NOTHING || std::mem::replace(&mut self.is_live[value as usize], true) {
                continue;
            }
            let node = self.graph.nodes[value as usize];
            waiting.extend(node.args);
            if node.op == Op::Pick {
                waiting.extend(self.list(&node));
            }
        }
        true
    }

    /// Returns the values a node picks from.
    fn list(&self, node: &Node) -> &[Value] {
        &self.graph.lists[node.x as usize..(node.x + node.y) as usize]
    }

    /// Finds all values that are needed.
    fn find_live(&mut self, items: &[Item], results: &[Vec<Value>]) {
        for value in results.iter().flatten() {
            self.mark(*value);
        }
        loop {
            let mut is_news = false;
            self.sweep(items, &mut is_news);
            if !is_news {
                break;
            }
        }
    }

    /// Goes through items and marks what those need that have to be done. Says
    /// whether there are any.
    fn sweep(&mut self, items: &[Item], is_news: &mut bool) -> bool {
        let mut is_needed = false;
        for item in items {
            is_needed |= match item {
                Item::Compute(value) => self.is_live[*value as usize],
                Item::Look(number) => {
                    let sight = &self.graph.sights[*number as usize];
                    let is_live = sight.out.iter().any(|value| self.is_live[*value as usize]);
                    if is_live {
                        sight.each(&mut |value| *is_news |= self.mark(value));
                    }
                    is_live
                }
                Item::Store(_, _, index, value) => {
                    *is_news |= self.mark(*index) | self.mark(*value);
                    true
                }
                Item::Clear(..) => true,
                Item::Kill(value) => {
                    *is_news |= self.mark(*value);
                    true
                }
                Item::If(condition, then, other) => {
                    let is_needed = self.sweep(then, is_news) | self.sweep(other, is_news);
                    if is_needed {
                        *is_news |= self.mark(*condition);
                    }
                    is_needed
                }
                Item::Loop(round) => self.sweep_round(round, is_news),
            };
        }
        is_needed
    }

    /// Does the same for a loop.
    fn sweep_round(&mut self, round: &Round, is_news: &mut bool) -> bool {
        let mut is_needed = false;
        for [value, first, next] in &round.carried {
            if self.is_live[*value as usize] {
                *is_news |= self.mark(*first) | self.mark(*next);
                is_needed = true;
            }
        }
        is_needed |= self.sweep(&round.header, is_news) | self.sweep(&round.body, is_news);
        if is_needed {
            *is_news |= self.mark(round.condition) | self.mark(round.leave);
        }
        is_needed
    }

    /// Notes that a value is used.
    fn count_use(&mut self, value: Value) {
        if value != NOTHING {
            self.uses[value as usize] += 1;
        }
    }

    /// Counts how often the needed values are used and notes where they are
    /// computed.
    fn count_uses(&mut self, items: &[Item], results: &[Vec<Value>]) {
        for value in 0..self.graph.nodes.len() {
            if self.is_live[value] {
                let node = self.graph.nodes[value];
                node.args.iter().for_each(|arg| self.count_use(*arg));
                if node.op == Op::Pick {
                    for at in node.x..node.x + node.y {
                        self.count_use(self.graph.lists[at as usize]);
                    }
                }
            }
        }
        results
            .iter()
            .flatten()
            .for_each(|value| self.count_use(*value));
        self.count_items(items);
    }

    /// Counts the uses of items.
    fn count_items(&mut self, items: &[Item]) {
        let part = self.part_count;
        self.part_count += 1;
        for item in items {
            match item {
                Item::Compute(value) => self.parts[*value as usize] = part,
                Item::Look(number) => {
                    let sight = &self.graph.sights[*number as usize];
                    for value in sight.out {
                        self.parts[value as usize] = part;
                    }
                    sight.each(&mut |value| self.count_use(value));
                }
                Item::Store(_, _, index, value) => {
                    self.count_use(*index);
                    self.count_use(*value);
                }
                Item::Clear(..) => {}
                Item::Kill(value) => self.count_use(*value),
                Item::If(condition, then, other) => {
                    self.count_use(*condition);
                    self.count_items(then);
                    self.count_items(other);
                }
                Item::Loop(round) => {
                    for value in round.carried.iter().flatten() {
                        self.count_use(*value);
                    }
                    self.count_use(round.condition);
                    self.count_use(round.leave);
                    self.count_items(&round.header);
                    self.count_items(&round.body);
                }
            }
        }
    }

    /// Joins the operations of items.
    fn join_items(&mut self, items: &[Item]) {
        let values: Vec<Value> = items
            .iter()
            .filter_map(|item| match item {
                Item::Compute(value) => Some(*value),
                _ => None,
            })
            .collect();
        self.join(&values);
        for item in items {
            match item {
                Item::If(_, then, other) => {
                    self.join_items(then);
                    self.join_items(other);
                }
                Item::Loop(round) => {
                    self.join_items(&round.header);
                    self.join_items(&round.body);
                }
                _ => {}
            }
        }
    }

    /// Joins operations whose result is used by one other of the same part.
    fn join(&mut self, values: &[Value]) {
        for value in values.iter().rev() {
            let at = *value as usize;
            if self.is_live[at] && self.uses[at] > 0 {
                let node = self.graph.nodes[at];
                let tile = self.tile(*value);
                self.tiles[at] = Some(tile.unwrap_or(Tile {
                    op: node.op,
                    args: operands(&node.args),
                }));
            }
        }
    }

    /// Returns the operands of a value if it has the operation `op` and only
    /// the value `user` uses it.
    fn only(&self, value: Value, op: Op, user: Value) -> Option<[Value; 2]> {
        let node = self.graph.nodes.get(value as usize)?;
        let is_fine = node.op == op
            && self.uses[value as usize] == 1
            && self.parts[value as usize] == self.parts[user as usize];
        is_fine.then_some([node.args[0], node.args[1]])
    }

    /// Splits a value into products that are added one after the other and
    /// what comes before them. The values taken apart are added to `taken`.
    fn products(&self, value: Value, taken: &mut Vec<Value>) -> (Value, Vec<[Value; 2]>) {
        let mut products = Vec::new();
        let mut rest = value;
        loop {
            let user = value;
            let [a, b] = match self.graph.nodes[rest as usize].op {
                Op::Add if products.is_empty() || self.only(rest, Op::Add, user).is_some() => {
                    let args = self.graph.nodes[rest as usize].args;
                    [args[0], args[1]]
                }
                _ => break,
            };
            let (first, second) = (self.only(a, Op::Mul, user), self.only(b, Op::Mul, user));
            let limit = 4 - products.len();
            match (first, second) {
                (Some(first), Some(second)) if limit >= 2 => {
                    if !products.is_empty() {
                        taken.push(rest);
                    }
                    taken.extend([a, b]);
                    products.extend([second, first]);
                    rest = NOTHING;
                    break;
                }
                (Some(product), _) if limit >= 2 => {
                    if !products.is_empty() {
                        taken.push(rest);
                    }
                    taken.push(a);
                    products.push(product);
                    rest = b;
                }
                (None, Some(product)) if limit >= 2 => {
                    if !products.is_empty() {
                        taken.push(rest);
                    }
                    taken.push(b);
                    products.push(product);
                    rest = a;
                }
                _ => break,
            }
        }
        products.reverse();
        (rest, products)
    }

    /// Finds an operation that does the work of a value and of those that only
    /// it uses.
    fn tile(&mut self, value: Value) -> Option<Tile> {
        let node = self.graph.nodes[value as usize];
        let [a, b, c] = node.args;
        let mut taken = Vec::new();
        let (op, args): (Op, Vec<Value>) = match node.op {
            Op::Add => self.sum(value, a, b, &mut taken)?,
            Op::Sub => {
                if let Some([x, y]) = self.only(a, Op::Mul, value) {
                    taken.push(a);
                    (Op::MulSub, vec![x, y, b])
                } else if let Some([x, y]) = self.only(b, Op::Mul, value) {
                    taken.push(b);
                    (Op::SubMul, vec![x, y, a])
                } else {
                    let [x, _] = self.only(a, Op::Abs, value)?;
                    taken.push(a);
                    (Op::SubAbs, vec![x, b])
                }
            }
            Op::Mul => {
                let mut found = None;
                for (inner, other) in [(a, b), (b, a)] {
                    for (op, joined) in [
                        (Op::Add, Op::AddMul),
                        (Op::Sub, Op::SubTimes),
                        (Op::Mul, Op::MulMul),
                    ] {
                        if found.is_none()
                            && let Some([x, y]) = self.only(inner, op, value)
                        {
                            found = Some((inner, joined, vec![x, y, other]));
                        }
                    }
                }
                let (inner, op, args) = found?;
                taken.push(inner);
                (op, args)
            }
            Op::Abs => {
                let [x, y] = self.only(a, Op::Sub, value)?;
                taken.push(a);
                (Op::AbsSub, vec![x, y])
            }
            Op::Min | Op::Max => {
                let (inner, joined) = if node.op == Op::Min {
                    (Op::Max, Op::Clamp)
                } else {
                    (Op::Min, Op::ClampDown)
                };
                let [x, bound] = self.only(a, inner, value)?;
                taken.push(a);
                (joined, vec![x, bound, b])
            }
            Op::Select => {
                let (joined, [x, y]) = if let Some(args) = self.only(a, Op::Less, value) {
                    (Op::SelectLess, args)
                } else {
                    (Op::SelectLessEqual, self.only(a, Op::LessEqual, value)?)
                };
                taken.push(a);
                (joined, vec![x, y, b, c])
            }
            _ => return None,
        };
        for value in taken {
            self.uses[value as usize] = 0;
        }
        Some(Tile {
            op,
            args: operands(&args),
        })
    }

    /// Finds an operation for a sum.
    fn sum(
        &self,
        value: Value,
        a: Value,
        b: Value,
        taken: &mut Vec<Value>,
    ) -> Option<(Op, Vec<Value>)> {
        let (rest, products) = self.products(value, taken);
        if !products.is_empty() {
            let mut args: Vec<Value> = products.concat();
            if rest != NOTHING {
                args.push(rest);
            }
            let op = match (products.len(), rest) {
                (2, NOTHING) => Op::Dot2,
                (3, NOTHING) => Op::Dot3,
                (_, NOTHING) => Op::Dot4,
                (1, _) => Op::MulAdd,
                (2, _) => Op::MulAdd2,
                _ => Op::MulAdd3,
            };
            return Some((op, args));
        }
        for (inner, other) in [(a, b), (b, a)] {
            if let Some([x, y]) = self.only(inner, Op::Add, value) {
                let mut inner_taken = Vec::new();
                let (rest, products) = self.products(inner, &mut inner_taken);
                if rest == NOTHING && products.len() < 4 {
                    let op = if products.len() == 2 {
                        Op::Dot2Add
                    } else {
                        Op::Dot3Add
                    };
                    taken.push(inner);
                    taken.extend(inner_taken);
                    let mut args = products.concat();
                    args.push(other);
                    return Some((op, args));
                }
                if self.only(x, Op::Mul, value).is_none() && self.only(y, Op::Mul, value).is_none()
                {
                    taken.push(inner);
                    return Some((Op::AddAdd, vec![x, y, other]));
                }
            }
            if let Some([x, y]) = self.only(inner, Op::Sub, value)
                && self.only(x, Op::Mul, value).is_none()
                && self.only(y, Op::Mul, value).is_none()
            {
                taken.push(inner);
                return Some((Op::SubAdd, vec![x, y, other]));
            }
        }
        None
    }

    /// Adds a step.
    fn draft(&mut self, op: Op, to: Value, args: &[Value], x: u32, y: u32) {
        self.drafts.push(Draft {
            op,
            to,
            args: operands(args),
            x,
            y,
        });
    }

    /// Computes a value if it is needed on its own.
    fn compute(&mut self, value: Value) {
        let at = value as usize;
        if !self.is_live[at] || self.uses[at] == 0 {
            return;
        }
        let node = self.graph.nodes[at];
        if node.op == Op::Constant {
            return;
        }
        if let Some(tile) = self.tiles[at] {
            self.draft(tile.op, value, &tile.args, node.x, node.y);
        }
    }

    /// Does items in order.
    fn draft_items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Compute(value) => self.compute(*value),
                Item::Look(number) => {
                    let sight = &self.graph.sights[*number as usize];
                    if sight.out.iter().any(|value| self.is_live[*value as usize]) {
                        self.draft(Op::Look, NOTHING, &[], *number, 0);
                    }
                }
                Item::Store(first, count, index, value) => {
                    self.draft(Op::Store, NOTHING, &[*index, *value], *first, *count);
                }
                Item::Clear(first, count) => self.draft(Op::Clear, NOTHING, &[], *first, *count),
                Item::Kill(value) => self.draft(Op::Kill, NOTHING, &[*value], 0, 0),
                Item::If(condition, then, other) => self.draft_if(*condition, then, other),
                Item::Loop(round) => self.draft_round(round),
            }
        }
    }

    /// Returns the number of the next step.
    fn next(&self) -> u32 {
        u32::try_from(self.drafts.len()).unwrap_or(NOTHING)
    }

    /// Does a branch.
    fn draft_if(&mut self, condition: Value, then: &[Item], other: &[Item]) {
        if !self.is_live[condition as usize] {
            return;
        }
        let enter = self.drafts.len();
        self.draft(Op::Enter, NOTHING, &[condition], 0, 0);
        self.draft_items(then);
        let middle = self.drafts.len();
        self.draft(Op::Else, NOTHING, &[condition], 0, 0);
        self.draft_items(other);
        if self.drafts.len() == middle + 1 {
            self.drafts.pop();
        } else {
            self.drafts[middle].x = self.next();
        }
        self.drafts[enter].x = u32::try_from(middle).unwrap_or(NOTHING);
        if middle == enter + 1 && self.drafts.len() == middle {
            self.drafts.pop();
            return;
        }
        self.draft(Op::End, NOTHING, &[], 0, 0);
    }

    /// Does a loop.
    fn draft_round(&mut self, round: &Round) {
        let mut carried = round.carried.clone();
        carried.retain(|[value, ..]| self.is_live[*value as usize]);
        let mut is_news = false;
        let is_needed = !carried.is_empty()
            || self.sweep(&round.header, &mut is_news)
            || self.sweep(&round.body, &mut is_news);
        if !is_needed {
            return;
        }
        for [value, first, _] in &carried {
            self.draft(Op::Copy, *value, &[*first], 0, 0);
        }
        self.draft(Op::Begin, NOTHING, &[], 0, 0);
        let entry = self.loops.len();
        let start = self.next();
        self.loops.push((self.drafts.len(), 0));
        self.draft_items(&round.header);
        let test = self.drafts.len();
        let has_test = round.condition != NOTHING && self.graph.bits(round.condition) != Some(TRUE);
        if has_test {
            self.draft(Op::Test, NOTHING, &[round.condition], 0, 0);
        }
        self.draft_items(&round.body);
        let values: Vec<Value> = carried.iter().map(|[value, ..]| *value).collect();
        for [value, _, next] in &mut carried {
            if next != value && values.contains(next) {
                let copy = self.count;
                self.count += 1;
                self.draft(Op::Copy, copy, &[*next], 0, 0);
                *next = copy;
            }
        }
        for [value, _, next] in &carried {
            if next != value {
                self.draft(Op::Carry, *value, &[*next], 0, 0);
            }
        }
        match self.graph.bits(round.leave) {
            Some(TRUE) => self.draft(Op::End, NOTHING, &[], 0, 0),
            Some(_) => self.draft(Op::RepeatAll, NOTHING, &[], start, 0),
            None => self.draft(Op::Repeat, NOTHING, &[round.leave], start, 0),
        }
        self.loops[entry].1 = self.drafts.len() - 1;
        if has_test {
            self.drafts[test].x = self.next();
        }
    }
}

/// Hands out registers.
struct Allocator<'a, 'b> {
    /// What the steps are about.
    emitter: &'a Emitter<'b>,
    /// The registers of values.
    registers: Vec<u16>,
    /// The step that first gives each value.
    first: Vec<u32>,
    /// The step that uses each value last.
    last: Vec<u32>,
    /// The registers that are free, the best at the end.
    free: Vec<u16>,
    /// How many registers there are.
    count: usize,
    /// The result.
    code: Code,
}

/// Stands for steps that never come.
const NEVER: u32 = u32::MAX;

impl<'a, 'b> Allocator<'a, 'b> {
    /// Starts without any registers.
    fn new(emitter: &'a Emitter<'b>) -> Self {
        let count = emitter.count as usize;
        Self {
            emitter,
            registers: vec![NONE; count],
            first: vec![NEVER; count],
            last: vec![0; count],
            free: Vec::new(),
            count: 0,
            code: Code::default(),
        }
    }

    /// Calls `f` with the values a step reads.
    fn reads(&self, draft: &Draft, f: &mut dyn FnMut(Value)) {
        draft
            .args
            .iter()
            .filter(|value| **value != NOTHING)
            .for_each(|value| f(*value));
        let graph = self.emitter.graph;
        match draft.op {
            Op::Pick => graph.lists[draft.x as usize..(draft.x + draft.y) as usize]
                .iter()
                .for_each(|value| f(*value)),
            Op::Look => graph.sights[draft.x as usize].each(&mut |value| {
                if value != NOTHING {
                    f(value);
                }
            }),
            _ => {}
        }
    }

    /// Calls `f` with the values a step gives.
    fn writes(&self, draft: &Draft, f: &mut dyn FnMut(Value)) {
        if draft.op == Op::Look {
            let out = self.emitter.graph.sights[draft.x as usize].out;
            out.iter()
                .filter(|value| self.emitter.is_live[**value as usize])
                .for_each(|v| f(*v));
        } else if draft.to != NOTHING {
            f(draft.to);
        }
    }

    /// Gives a value a register that is new or no longer used.
    fn give(&mut self, value: Value) -> Option<()> {
        let register = match self.free.pop() {
            Some(register) => register,
            None => {
                self.count += 1;
                u16::try_from(self.count - 1)
                    .ok()
                    .filter(|register| *register != NONE)?
            }
        };
        self.registers[value as usize] = register;
        Some(())
    }

    /// Finds for how long the values of some steps are needed.
    fn measure(&mut self, steps: &[Draft], loops: &[(usize, usize)]) {
        let mut around: Vec<(u32, u32)> = Vec::new();
        let mut loops = loops.iter().peekable();
        for (at, step) in (0..).zip(steps) {
            around.retain(|(_, end)| *end >= at);
            while let Some((start, end)) = loops.peek() {
                if *start as u64 > u64::from(at) {
                    break;
                }
                let place = |step: usize| u32::try_from(step).unwrap_or(NEVER);
                around.push((place(*start), place(*end)));
                loops.next();
            }
            let mut touched = Vec::new();
            self.reads(step, &mut |value| touched.push(value));
            self.writes(step, &mut |value| {
                let first = &mut { self.first[value as usize] };
                if *first == NEVER {
                    touched.push(value | 1 << 31);
                } else {
                    touched.push(value);
                }
            });
            for value in touched {
                let is_new = value >> 31 != 0;
                let value = (value & !(1 << 31)) as usize;
                if is_new {
                    self.first[value] = at;
                }
                let first = self.first[value];
                let outer = around
                    .iter()
                    .find(|(start, _)| first == NEVER || *start > first);
                let end = outer.map_or(at, |(_, end)| *end);
                self.last[value] = self.last[value].max(end);
            }
        }
    }

    /// Hands out registers for steps in order.
    fn assign(&mut self, steps: &[Draft]) -> Option<()> {
        let mut ending: Vec<Vec<Value>> = vec![Vec::new(); steps.len() + 1];
        for step in steps {
            let mut touched = Vec::new();
            self.reads(step, &mut |value| touched.push(value));
            self.writes(step, &mut |value| touched.push(value));
            for value in touched {
                let last = self.last[value as usize] as usize;
                let is_free = self.registers[value as usize] == NONE;
                if is_free && last < steps.len() {
                    ending[last].push(value);
                }
            }
        }
        for (at, step) in steps.iter().enumerate() {
            let mut ended = std::mem::take(&mut ending[at]);
            ended.sort_unstable();
            ended.dedup();
            let mut given = Vec::new();
            self.writes(step, &mut |value| given.push(value));
            for value in &ended {
                let register = self.registers[*value as usize];
                if register != NONE {
                    self.free.push(register);
                }
            }
            for value in given {
                if self.registers[value as usize] == NONE {
                    self.give(value)?;
                    if ended.contains(&value) {
                        self.free.push(self.registers[value as usize]);
                    }
                }
            }
        }
        Some(())
    }

    /// Turns a draft into a step.
    fn finish(&mut self, draft: &Draft, memory: u32) -> Option<Step> {
        let find = |value: Value| {
            if value == NOTHING {
                NONE
            } else {
                self.registers[value as usize]
            }
        };
        let args = draft.args.map(find);
        let mut x = draft.x;
        match draft.op {
            Op::Load | Op::Store | Op::Clear => x += memory,
            Op::Pick => {
                let start = u32::try_from(self.code.lists.len()).ok()?;
                let list = &self.emitter.graph.lists[x as usize..(x + draft.y) as usize];
                self.code
                    .lists
                    .extend(list.iter().map(|value| find(*value)));
                x = start;
            }
            Op::Look => {
                let sight = &self.emitter.graph.sights[x as usize];
                let number = u32::try_from(self.code.looks.len()).ok()?;
                self.code.looks.push(Look {
                    kind: sight.kind,
                    unit: find(sight.unit),
                    place: sight.place.map(find),
                    depth: find(sight.depth),
                    level: match sight.level {
                        SightLevel::Bias(value) => LookLevel::Bias(find(value)),
                        SightLevel::Given(value) => LookLevel::Given(find(value)),
                        SightLevel::Exact(value) => LookLevel::Exact(find(value)),
                        SightLevel::Changes(right, down) => {
                            LookLevel::Changes(right.map(find), down.map(find))
                        }
                    },
                    offset: sight.offset,
                    out: sight.out.map(find),
                });
                x = number;
            }
            _ => {}
        }
        Some(Step {
            op: draft.op,
            to: find(draft.to),
            args,
            x,
            y: draft.y,
        })
    }

    /// Makes the final code.
    fn allocate(
        mut self,
        once: &[Draft],
        steps: &[Draft],
        results: &[Vec<Value>],
    ) -> Option<Emitted> {
        let graph = self.emitter.graph;
        let mut is_kept = vec![false; self.emitter.count as usize];
        for step in steps {
            self.reads(step, &mut |value| is_kept[value as usize] = true);
        }
        results
            .iter()
            .flatten()
            .for_each(|value| is_kept[*value as usize] = true);
        for (value, node) in (0..).zip(&graph.nodes) {
            if node.op == Op::Constant && self.emitter.is_live[value as usize] {
                self.give(value)?;
                self.code.constants.push(node.x);
            }
        }
        for step in once {
            if is_kept[step.to as usize] {
                self.give(step.to)?;
            }
        }
        self.measure(once, &[]);
        self.assign(once)?;
        self.measure(steps, &self.emitter.loops);
        for value in results.iter().flatten() {
            self.last[*value as usize] = NEVER;
        }
        self.assign(steps)?;
        let memory = u32::try_from(self.count).ok()?;
        self.code.once = once
            .iter()
            .map(|draft| self.finish(draft, memory))
            .collect::<Option<_>>()?;
        self.code.steps = steps
            .iter()
            .map(|draft| self.finish(draft, memory))
            .collect::<Option<_>>()?;
        self.code.registers = self.count + graph.memory as usize;
        self.code.tables.clone_from(&graph.tables);
        let results = results
            .iter()
            .map(|values| {
                values
                    .iter()
                    .map(|value| self.registers[*value as usize])
                    .collect()
            })
            .collect();
        Some(Emitted {
            code: self.code,
            results,
        })
    }
}
