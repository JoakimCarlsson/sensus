//! Carries out the steps of a program for many lanes at once.

#[cfg(target_arch = "x86_64")]
use super::math::Fast;
use super::math::{self, Plain, Wide};
use super::{LANES, Level, Lookup, Numbers, Shape, Surroundings, Word};

/// A register that lies well in the caches.
#[derive(Clone, Copy, Debug)]
#[repr(C, align(64))]
pub(super) struct Register(pub Word);

impl Register {
    /// A register full of zeros.
    pub const ZERO: Self = Self([0; LANES]);
}

/// Stands for an operand that is not there.
pub(super) const NONE: u16 = u16::MAX;

/// A step of a program.
#[derive(Clone, Copy, Debug)]
pub(super) struct Step {
    /// What is done.
    pub op: Op,
    /// The register that takes the result.
    pub to: u16,
    /// The registers of the operands.
    pub args: [u16; 8],
    /// A number that belongs to the operation: a place or another step.
    pub x: u32,
    /// Another such number.
    pub y: u32,
}

/// How a texture is looked up: the registers of what the shader gives.
#[derive(Clone, Debug)]
pub(super) struct Look {
    /// The shape and what is read.
    pub kind: (Shape, Numbers),
    /// The number of the sampler.
    pub unit: u16,
    /// The place.
    pub place: [u16; 3],
    /// The depth to compare with.
    pub depth: u16,
    /// The level.
    pub level: LookLevel,
    /// What is added to the place.
    pub offset: [i32; 3],
    /// The registers that take the result.
    pub out: [u16; 4],
}

/// The registers of the level of a look at a texture.
#[derive(Clone, Copy, Debug)]
pub(super) enum LookLevel {
    /// See [`Level::Bias`].
    Bias(u16),
    /// See [`Level::Given`].
    Given(u16),
    /// See [`Level::Changes`].
    Changes([u16; 3], [u16; 3]),
    /// See [`Level::Exact`].
    Exact(u16),
}

/// The steps of a shader and what they refer to.
#[derive(Clone, Debug, Default)]
pub(super) struct Code {
    /// What depends on uniforms alone.
    pub once: Vec<Step>,
    /// What is done for each group of lanes.
    pub steps: Vec<Step>,
    /// The values of the first registers.
    pub constants: Vec<u32>,
    /// How many registers there are.
    pub registers: usize,
    /// Lists of constants that are looked up by index.
    pub tables: Vec<u32>,
    /// Lists of registers of which one is taken.
    pub lists: Vec<u16>,
    /// The looks at textures.
    pub looks: Vec<Look>,
}

impl Code {
    /// Makes the registers.
    pub fn start(&self) -> Vec<Register> {
        let mut registers = vec![Register::ZERO; self.registers];
        for (register, value) in registers.iter_mut().zip(&self.constants) {
            *register = Register([*value; LANES]);
        }
        registers
    }
}

/// What the lanes get from outside.
#[derive(Clone, Copy)]
pub(super) enum Input<'a> {
    /// Vertices: their attributes, number and instance.
    Vertex(&'a [[Word; 4]], &'a Word, &'a Word),
    /// Pixels: the mixed words, `gl_FragCoord`, `gl_PointCoord` and whether
    /// the front is seen.
    Pixel(&'a [Word], [&'a Word; 4], [&'a Word; 2], bool),
    /// Nothing.
    Nothing,
}

/// The state of a run.
pub(super) struct Machine<'a> {
    /// What the steps refer to.
    pub code: &'a Code,
    /// What all lanes see.
    pub around: &'a Surroundings<'a>,
    /// What the lanes get.
    pub input: Input<'a>,
    /// The lanes that work.
    pub mask: u32,
    /// The lanes whose result counts.
    pub covered: u32,
    /// The lanes that were given up.
    pub killed: u32,
    /// The lanes that worked before each branch and loop.
    pub saved: &'a mut Vec<u32>,
    /// How many rounds loops may still take.
    pub rounds: u32,
}

/// A lane's bit for each of eight lanes.
const BITS: [u32; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

/// Reads the four parts of a register.
#[inline(always)]
fn load<S: Wide>(register: &Register) -> [S; 4] {
    let (parts, _) = register.0.as_chunks::<8>();
    [
        S::load(&parts[0]),
        S::load(&parts[1]),
        S::load(&parts[2]),
        S::load(&parts[3]),
    ]
}

/// Writes the four parts of a register.
#[inline(always)]
fn store<S: Wide>(register: &mut Register, value: [S; 4]) {
    let (parts, _) = register.0.as_chunks_mut::<8>();
    value[0].store(&mut parts[0]);
    value[1].store(&mut parts[1]);
    value[2].store(&mut parts[2]);
    value[3].store(&mut parts[3]);
}

/// Returns the lanes in which a register is true.
#[inline(always)]
fn truth<S: Wide>(register: &Register) -> u32 {
    let [a, b, c, d] = load::<S>(register);
    a.bits() | b.bits() << 8 | c.bits() << 16 | d.bits() << 24
}

/// Returns the number all lanes share, if they do.
#[inline(always)]
fn shared<S: Wide>(register: &Register) -> Option<u32> {
    let first = S::splat(register.0[0]);
    let [a, b, c, d] = load::<S>(register).map(|part| part.equal_int(first));
    (a.and(b).and(c.and(d)).bits() == 0xff).then_some(register.0[0])
}

/// Declares the operations and the loop that carries them out.
macro_rules! operations {
    ($($(#[$doc:meta])* $name:ident($($arg:ident),+) => $value:expr;)*) => {
        /// What a step does.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub(super) enum Op {
            $($(#[$doc])* $name,)*
            /// A constant with the bits `x`.
            Constant,
            /// The uniform word `x`.
            Word,
            /// The uniform word at `x` and an index, which is less than `y`.
            WordAt,
            /// The number of the texture unit of sampler `x`.
            Unit,
            /// The word `y` of the block `x`.
            BlockWord,
            /// The word of block `x` at `y` and an index.
            BlockWordAt,
            /// Part `x` of the depth range.
            DepthRange,
            /// The word at `x` and an index in the tables; there are `y`.
            TableAt,
            /// Input word `x`: of an attribute or a varying.
            Input,
            /// The number of the vertex.
            VertexId,
            /// The number of the instance.
            InstanceId,
            /// Part `x` of `gl_FragCoord`.
            Corner,
            /// Part `x` of `gl_PointCoord`.
            Point,
            /// Whether the front is seen.
            Front,
            /// The value an index picks of the list of `y` values at `x`.
            Pick,
            /// The word an index picks of the `y` words of memory at `x`.
            Load,
            /// Stores the second operand where an index picks one of the `y`
            /// words of memory at `x`.
            Store,
            /// Fills the `y` words of memory at `x` with zeros.
            Clear,
            /// Part `x` of the size of a texture: level and unit.
            Size,
            /// Look `x` at a texture.
            Look,
            /// Part `x` of the result of a look.
            Part,
            /// The value a loop goes on with.
            Phi,
            /// Copies a register.
            Copy,
            /// Goes to step `x` unless a lane has the operand true.
            Enter,
            /// Goes to step `x` unless a lane has the operand false.
            Else,
            /// Ends a branch.
            End,
            /// Starts a loop.
            Begin,
            /// Leaves the loop to step `x` unless a lane has the operand true.
            Test,
            /// Gives a value to the next round in the lanes that work.
            Carry,
            /// Goes to step `x` for the lanes that have the operand false.
            Repeat,
            /// Goes to step `x`.
            RepeatAll,
            /// Gives up the lanes that have the operand true.
            Kill,
        }

        impl Op {
            /// Computes one lane, for operations that only need operands.
            pub fn compute(self, args: &[u32]) -> Option<u32> {
                type S = Plain;
                let mut args = args.iter().map(|bits| S::splat(*bits));
                let value = match self {
                    $(Self::$name => {
                        $(let $arg = args.next()?;)+
                        $value
                    })*
                    _ => return None,
                };
                let mut out = [0; 8];
                value.store(&mut out);
                Some(out[0])
            }

            /// Whether the result follows from the operands alone.
            pub fn is_pure(self) -> bool {
                matches!(self, $(Self::$name)|*)
            }
        }

        /// Carries out steps.
        #[inline(always)]
        fn execute<S: Wide>(steps: &[Step], registers: &mut [Register], machine: &mut Machine) {
            let mut next = 0;
            while let Some(step) = steps.get(next) {
                next += 1;
                match step.op {
                    $(Op::$name => {
                        let mut operands = step.args.iter();
                        $(let $arg = match operands.next() {
                            Some(at) => load::<S>(&registers[usize::from(*at)]),
                            None => [S::splat(0); 4],
                        };)+
                        let mut out = [S::splat(0); 4];
                        let mut part = 0;
                        while part < 4 {
                            $(let $arg = $arg[part];)+
                            out[part] = $value;
                            part += 1;
                        }
                        store(&mut registers[usize::from(step.to)], out);
                    })*
                    Op::Input => {
                        let at = step.x as usize;
                        let word = match machine.input {
                            Input::Vertex(attributes, ..) => {
                                attributes.get(at / 4).map(|words| &words[at % 4])
                            }
                            Input::Pixel(words, ..) => words.get(at),
                            Input::Nothing => None,
                        };
                        let value = word.copied().unwrap_or([0; LANES]);
                        registers[usize::from(step.to)] = Register(value);
                    }
                    Op::Copy => {
                        let value = registers[usize::from(step.args[0])];
                        registers[usize::from(step.to)] = value;
                    }
                    Op::Enter => {
                        machine.saved.push(machine.mask);
                        machine.mask &= truth::<S>(&registers[usize::from(step.args[0])]);
                        if machine.mask == 0 {
                            next = step.x as usize;
                        }
                    }
                    Op::Else => {
                        let saved = machine.saved.last().copied().unwrap_or(0);
                        machine.mask =
                            saved & !truth::<S>(&registers[usize::from(step.args[0])]);
                        if machine.mask == 0 {
                            next = step.x as usize;
                        }
                    }
                    Op::End => machine.mask = machine.saved.pop().unwrap_or(0),
                    Op::Begin => machine.saved.push(machine.mask),
                    Op::Test => {
                        machine.mask &= truth::<S>(&registers[usize::from(step.args[0])]);
                        if machine.mask == 0 {
                            machine.mask = machine.saved.pop().unwrap_or(0);
                            next = step.x as usize;
                        }
                    }
                    Op::Carry => {
                        let mut value = registers[usize::from(step.args[0])];
                        if machine.mask != u32::MAX {
                            let bits = S::load(&BITS);
                            let new = load::<S>(&value);
                            let old = load::<S>(&registers[usize::from(step.to)]);
                            let mut out = new;
                            let mut part = 0;
                            while part < 4 {
                                let lanes = S::splat(machine.mask >> (part * 8)).and(bits);
                                out[part] = lanes.equal_int(bits).select(new[part], old[part]);
                                part += 1;
                            }
                            store(&mut value, out);
                        }
                        registers[usize::from(step.to)] = value;
                    }
                    Op::Repeat | Op::RepeatAll => {
                        if step.op == Op::Repeat {
                            machine.mask &= !truth::<S>(&registers[usize::from(step.args[0])]);
                        }
                        machine.mask &= !machine.killed;
                        machine.rounds = machine.rounds.saturating_sub(1);
                        if machine.mask != 0 && machine.rounds > 0 {
                            next = step.x as usize;
                        } else {
                            machine.mask = machine.saved.pop().unwrap_or(0);
                        }
                    }
                    Op::Kill => {
                        machine.killed |=
                            machine.mask & truth::<S>(&registers[usize::from(step.args[0])]);
                        if machine.covered & !machine.killed == 0 {
                            return;
                        }
                    }
                    Op::WordAt | Op::BlockWordAt | Op::TableAt => {
                        let index = registers[usize::from(step.args[0])];
                        let same = shared::<S>(&index);
                        registers[usize::from(step.to)] = machine.gather(step, &index, same);
                    }
                    Op::Pick | Op::Load | Op::Store | Op::Clear => {
                        machine.pick(step, registers);
                    }
                    Op::Look => machine.look(step.x, registers),
                    _ => machine.fetch(step, registers),
                }
            }
        }
    };
}

operations! {
    /// The other sign of a fraction.
    Negate(a) => math::negate(a);
    /// A fraction without its sign.
    Abs(a) => math::abs(a);
    /// The sign of a fraction as -1, 0 or 1.
    Sign(a) => math::sign(a);
    /// Rounds down.
    Floor(a) => a.floor();
    /// Rounds up.
    Ceil(a) => a.ceil();
    /// Rounds to zero.
    Trunc(a) => a.trunc();
    /// Rounds to the nearest.
    Round(a) => a.round();
    /// What is left after rounding down.
    Fract(a) => a.sub(a.floor());
    /// The square root.
    Sqrt(a) => a.sqrt();
    /// One divided by the square root.
    InverseSqrt(a) => S::float(1.0).div(a.sqrt());
    /// The sine.
    Sin(a) => math::sin(a);
    /// The cosine.
    Cos(a) => math::cos(a);
    /// The tangent.
    Tan(a) => math::tan(a);
    /// The arc sine.
    Asin(a) => math::asin(a);
    /// The arc cosine.
    Acos(a) => math::acos(a);
    /// The arc tangent.
    Atan(a) => math::atan(a);
    /// The angle of a point, given as y and x.
    Atan2(a, b) => math::atan2(a, b);
    /// The power of e.
    Exp(a) => math::exp(a);
    /// The power of two.
    Exp2(a) => math::exp2(a);
    /// The natural logarithm.
    Log(a) => math::log(a);
    /// The logarithm to the base of two.
    Log2(a) => math::log2(a);
    /// A power.
    Pow(a, b) => math::pow(a, b);
    /// The sum of fractions.
    Add(a, b) => a.add(b);
    /// The difference of fractions.
    Sub(a, b) => a.sub(b);
    /// The product of fractions.
    Mul(a, b) => a.mul(b);
    /// The quotient of fractions.
    Div(a, b) => a.div(b);
    /// The smaller fraction.
    Min(a, b) => a.min(b);
    /// The greater fraction.
    Max(a, b) => a.max(b);
    /// What is left of a fraction after whole multiples of another.
    Mod(a, b) => a.sub(b.mul(a.div(b).floor()));
    /// Mixes two fractions.
    Mix(a, b, c) => a.mul(S::float(1.0).sub(c)).add(b.mul(c));
    /// Compares fractions: less.
    Less(a, b) => a.less(b);
    /// Compares fractions: less or equal.
    LessEqual(a, b) => a.less_equal(b);
    /// Compares fractions: equal.
    Equal(a, b) => a.equal(b);
    /// Compares fractions: not equal.
    Unequal(a, b) => a.unequal(b);
    /// The change to the right pixel.
    ChangeRight(a) => a.change_right();
    /// The change to the pixel below.
    ChangeDown(a) => a.change_down();

    /// The sum of whole numbers.
    AddInt(a, b) => a.add_int(b);
    /// The difference of whole numbers.
    SubInt(a, b) => a.sub_int(b);
    /// The product of whole numbers.
    MulInt(a, b) => a.mul_int(b);
    /// The quotient of whole numbers with a sign.
    DivInt(a, b) => a.div_int(math::divisor(b));
    /// What is left after dividing whole numbers with a sign.
    RemInt(a, b) => {
        let b = math::divisor(b);
        a.sub_int(b.mul_int(a.div_int(b)))
    };
    /// The quotient of whole numbers without a sign.
    DivUint(a, b) => a.each_with(b, |a, b| a / if b == 0 { u32::MAX } else { b });
    /// What is left after dividing whole numbers without a sign.
    RemUint(a, b) => a.each_with(b, |a, b| a % if b == 0 { u32::MAX } else { b });
    /// The bits set in both.
    And(a, b) => a.and(b);
    /// The bits set in the first but not in the second.
    AndNot(a, b) => a.and_not(b);
    /// The bits set in one of both.
    Or(a, b) => a.or(b);
    /// The bits that differ.
    Xor(a, b) => a.xor(b);
    /// The bits that are not set.
    Not(a) => a.xor(S::splat(u32::MAX));
    /// Shifts left.
    ShiftLeft(a, b) => a.shift_left(b);
    /// Shifts right and keeps the sign.
    ShiftRight(a, b) => a.shift_right(b);
    /// Shifts right and fills with zeros.
    ShiftDown(a, b) => a.shift_down(b);
    /// Compares whole numbers with a sign: less.
    LessInt(a, b) => a.less_int(b);
    /// Compares whole numbers without a sign: less.
    LessUint(a, b) => {
        let half = S::splat(1 << 31);
        a.xor(half).less_int(b.xor(half))
    };
    /// Compares whole numbers: equal.
    EqualInt(a, b) => a.equal_int(b);
    /// The smaller whole number with a sign.
    MinInt(a, b) => a.min_int(b);
    /// The greater whole number with a sign.
    MaxInt(a, b) => a.max_int(b);
    /// The smaller whole number without a sign.
    MinUint(a, b) => a.min_uint(b);
    /// The greater whole number without a sign.
    MaxUint(a, b) => a.max_uint(b);
    /// A whole number without its sign.
    AbsInt(a) => a.max_int(S::splat(0).sub_int(a));
    /// The sign of a whole number as -1, 0 or 1.
    SignInt(a) => a.max_int(S::splat(u32::MAX)).min_int(S::splat(1));
    /// Turns a fraction into a whole number with a sign.
    ToInt(a) => math::to_int(a);
    /// Turns a fraction into a whole number without a sign.
    ToUint(a) => math::to_uint(a);
    /// Turns a whole number with a sign into a fraction.
    FromInt(a) => a.int_to_float();
    /// Turns a whole number without a sign into a fraction.
    FromUint(a) => math::from_uint(a);
    /// Turns a fraction into one of 16 bits.
    ToHalf(a) => a.each(math::to_half);
    /// Turns a fraction of 16 bits into one of 32.
    FromHalf(a) => a.each(math::from_half);
    /// The second operand where the first is true, otherwise the third.
    Select(a, b, c) => a.select(b, c);

    /// `a * b + c`.
    MulAdd(a, b, c) => a.mul(b).add(c);
    /// `a * b - c`.
    MulSub(a, b, c) => a.mul(b).sub(c);
    /// `c - a * b`.
    SubMul(a, b, c) => c.sub(a.mul(b));
    /// `(a + b) * c`.
    AddMul(a, b, c) => a.add(b).mul(c);
    /// `(a - b) * c`.
    SubTimes(a, b, c) => a.sub(b).mul(c);
    /// `a * b * c`.
    MulMul(a, b, c) => a.mul(b).mul(c);
    /// `a + b + c`.
    AddAdd(a, b, c) => a.add(b).add(c);
    /// `a - b + c`.
    SubAdd(a, b, c) => a.sub(b).add(c);
    /// `|a - b|`.
    AbsSub(a, b) => math::abs(a.sub(b));
    /// `|a| - b`.
    SubAbs(a, b) => math::abs(a).sub(b);
    /// The first bounded by the others: `min(max(a, b), c)`.
    Clamp(a, b, c) => a.max(b).min(c);
    /// `max(min(a, b), c)`.
    ClampDown(a, b, c) => a.min(b).max(c);
    /// The third operand where the first is less than the second, otherwise
    /// the fourth.
    SelectLess(a, b, c, d) => a.less(b).select(c, d);
    /// The same for less or equal.
    SelectLessEqual(a, b, c, d) => a.less_equal(b).select(c, d);
    /// `a * b + c * d`.
    Dot2(a, b, c, d) => a.mul(b).add(c.mul(d));
    /// `a * b + c * d + e * f`.
    Dot3(a, b, c, d, e, f) => a.mul(b).add(c.mul(d)).add(e.mul(f));
    /// `a * b + c * d + e * f + g * h`.
    Dot4(a, b, c, d, e, f, g, h) => {
        a.mul(b).add(c.mul(d)).add(e.mul(f)).add(g.mul(h))
    };
    /// `e + a * b + c * d`.
    MulAdd2(a, b, c, d, e) => e.add(a.mul(b)).add(c.mul(d));
    /// `g + a * b + c * d + e * f`.
    MulAdd3(a, b, c, d, e, f, g) => {
        g.add(a.mul(b)).add(c.mul(d)).add(e.mul(f))
    };
    /// `a * b + c * d + e`, where the products come first.
    Dot2Add(a, b, c, d, e) => a.mul(b).add(c.mul(d)).add(e);
    /// `a * b + c * d + e * f + g`, where the products come first.
    Dot3Add(a, b, c, d, e, f, g) => a.mul(b).add(c.mul(d)).add(e.mul(f)).add(g);
}

impl Machine<'_> {
    /// Reads words outside of the registers by index, where `same` is the
    /// index if all lanes share it.
    #[inline(never)]
    fn gather(&self, step: &Step, index: &Register, same: Option<u32>) -> Register {
        let (x, y) = (step.x as usize, step.y);
        let read = |index: u32| -> u32 {
            let words = match step.op {
                Op::WordAt => {
                    return self
                        .around
                        .words
                        .get(x + index as usize)
                        .copied()
                        .unwrap_or(0);
                }
                Op::BlockWordAt => return self.block_word(step.x, y.saturating_add(index)),
                _ => &self.code.tables[x..x + y as usize],
            };
            words.get(index as usize).copied().unwrap_or(0)
        };
        match same {
            Some(index) => Register([read(index); LANES]),
            None => Register(index.0.map(read)),
        }
    }

    /// Reads a word of a block.
    fn block_word(&self, block: u32, word: u32) -> u32 {
        let bytes = self.around.blocks.get(block as usize).and_then(|block| {
            let start = word as usize * 4;
            block.get(start..start + 4)?.try_into().ok()
        });
        u32::from_le_bytes(bytes.unwrap_or_default())
    }

    /// Takes values from registers by index or stores one there.
    #[inline(never)]
    fn pick(&self, step: &Step, registers: &mut [Register]) {
        let (x, y) = (step.x as usize, step.y as usize);
        match step.op {
            Op::Clear => registers[x..x + y].fill(Register::ZERO),
            Op::Store => {
                let index = registers[usize::from(step.args[0])].0;
                let value = registers[usize::from(step.args[1])].0;
                let memory = &mut registers[x..x + y];
                for lane in 0..LANES {
                    if self.mask >> lane & 1 != 0
                        && let Some(word) = memory.get_mut(index[lane] as usize)
                    {
                        word.0[lane] = value[lane];
                    }
                }
            }
            op => {
                let index = registers[usize::from(step.args[0])].0;
                let mut out = Register::ZERO;
                for (lane, (out, index)) in out.0.iter_mut().zip(index).enumerate() {
                    let index = (index as usize).min(y - 1) + x;
                    let register = match op {
                        Op::Pick => usize::from(self.code.lists[index]),
                        _ => index,
                    };
                    *out = registers[register].0[lane];
                }
                registers[usize::from(step.to)] = out;
            }
        }
    }

    /// Reads what comes from outside and is rarely asked for.
    #[inline(never)]
    #[expect(
        clippy::cast_possible_wrap,
        reason = "levels are whole numbers with a sign"
    )]
    fn fetch(&self, step: &Step, registers: &mut [Register]) {
        let x = step.x as usize;
        let number = match (step.op, self.input) {
            (Op::VertexId, Input::Vertex(_, vertex, _)) => {
                registers[usize::from(step.to)] = Register(*vertex);
                return;
            }
            (Op::InstanceId, Input::Vertex(.., instance)) => {
                registers[usize::from(step.to)] = Register(*instance);
                return;
            }
            (Op::Corner, Input::Pixel(_, corner, ..)) => {
                registers[usize::from(step.to)] = Register(*corner[x]);
                return;
            }
            (Op::Point, Input::Pixel(_, _, point, _)) => {
                registers[usize::from(step.to)] = Register(*point[x]);
                return;
            }
            (Op::Front, Input::Pixel(.., is_front)) => {
                if is_front {
                    u32::MAX
                } else {
                    0
                }
            }
            (Op::Word, _) => self.around.words.get(x).copied().unwrap_or(0),
            (Op::Unit, _) => self.around.units.get(x).copied().unwrap_or(0),
            (Op::BlockWord, _) => self.block_word(step.x, step.y),
            (Op::DepthRange, _) => self.around.depth_range[x].to_bits(),
            (Op::Size, _) => {
                let levels = registers[usize::from(step.args[0])].0;
                let units = registers[usize::from(step.args[1])].0;
                let mut out = Register::ZERO;
                let mut known: Option<(u32, u32, u32)> = None;
                for ((out, level), unit) in out.0.iter_mut().zip(levels).zip(units) {
                    *out = match known {
                        Some((old_level, old_unit, size))
                            if (old_level, old_unit) == (level, unit) =>
                        {
                            size
                        }
                        _ => self.around.textures.size(unit, level as i32)[x],
                    };
                    known = Some((level, unit, *out));
                }
                registers[usize::from(step.to)] = out;
                return;
            }
            _ => 0,
        };
        registers[usize::from(step.to)] = Register([number; LANES]);
    }

    /// Looks at a texture.
    #[inline(never)]
    fn look(&self, number: u32, registers: &mut [Register]) {
        let look = &self.code.looks[number as usize];
        let read = |at: u16| {
            if at == NONE {
                &Register::ZERO.0
            } else {
                &registers[usize::from(at)].0
            }
        };
        let vector = |at: &[u16; 3]| [*read(at[0]), *read(at[1]), *read(at[2])];
        let place = vector(&look.place);
        let changes = match &look.level {
            LookLevel::Changes(right, down) => Some((vector(right), vector(down))),
            _ => None,
        };
        let level = match (&look.level, &changes) {
            (LookLevel::Changes(..), Some((right, down))) => Level::Changes(right, down),
            (LookLevel::Bias(bias), _) => Level::Bias((*bias != NONE).then(|| read(*bias))),
            (LookLevel::Given(level), _) => Level::Given(read(*level)),
            (LookLevel::Exact(level), _) => Level::Exact(read(*level)),
            (LookLevel::Changes(..), None) => Level::Bias(None),
        };
        let how = Lookup {
            kind: look.kind,
            place: &place,
            depth: (look.depth != NONE).then(|| read(look.depth)),
            level,
            offset: look.offset,
        };
        let units = read(look.unit);
        let mut out = [[0; LANES]; 4];
        let mut left = self.mask;
        while left != 0 {
            let unit = units[left.trailing_zeros() as usize];
            let same = (0..LANES).filter(|lane| units[*lane] == unit);
            let mask = same.fold(0, |mask, lane| mask | 1 << lane) & left;
            left &= !mask;
            if mask == self.mask {
                self.around.textures.look_up(unit, &how, mask, &mut out);
            } else {
                let mut part = [[0; LANES]; 4];
                self.around.textures.look_up(unit, &how, mask, &mut part);
                for (out, part) in out.iter_mut().zip(&part) {
                    for lane in (0..LANES).filter(|lane| mask >> lane & 1 != 0) {
                        out[lane] = part[lane];
                    }
                }
            }
        }
        for (to, out) in look.out.iter().zip(out) {
            if *to != NONE {
                registers[usize::from(*to)] = Register(out);
            }
        }
    }

    /// Carries out steps in the fastest way the processor knows.
    pub fn run(&mut self, steps: &[Step], registers: &mut [Register]) {
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            return unsafe { run_fast(steps, registers, self) };
        }
        self.run_plain(steps, registers);
    }

    /// Carries out steps without anything special of the processor.
    pub fn run_plain(&mut self, steps: &[Step], registers: &mut [Register]) {
        execute::<Plain>(steps, registers, self);
    }
}

/// Carries out steps on a processor that knows AVX2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn run_fast(steps: &[Step], registers: &mut [Register], machine: &mut Machine) {
    execute::<Fast>(steps, registers, machine);
}
