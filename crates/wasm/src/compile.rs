//! Checks functions and turns them into what [`crate::run`] executes.
//!
//! Both happen in one pass over the bytes. Each operand has a slot of its own
//! that follows from its place on the stack, but variables and constants are
//! only copied there when that is needed: most instructions read variables where
//! they are and write their result to a variable that is set right after.

use crate::heap::{HeapOp, encode};
use crate::module::{Constant, Module, func};
use crate::read::{Reader, Result};
use crate::run::{Catch, Catcher, LINK, Op, base};
use crate::simd::{Form, SIMD};
use crate::threads::ATOMICS;
use crate::types::{Field, Func, Heap, Ref, Shape, Storage, TypeRef, Val};
use std::collections::HashSet;

/// The most variables of a function.
const MOST_LOCALS: usize = 50_000;
/// The most elements an instruction makes an array of.
const MOST_FIXED: usize = 10_000;
/// The most targets of a jump by a table.
const MOST_TARGETS: usize = 65_520;
/// The most slots of a function.
const MOST_SLOTS: u32 = 0xffff;

/// A compiled function.
#[derive(Debug, Default)]
pub struct Code {
    /// The number of slots for parameters and, from bit 32 on, of all slots;
    /// then the instructions.
    pub(crate) words: Box<[u64]>,
    /// What catches exceptions, the innermost first.
    pub(crate) catchers: Box<[Catcher]>,
}

/// Where the value of an operand is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    /// In its own slot.
    Own,
    /// In that of a variable.
    Local(u32),
    /// Nowhere: it is a constant.
    Constant(u64),
}

/// An operand on the stack.
#[derive(Clone, Copy, Debug)]
struct Operand {
    /// Its type.
    ty: Val,
    /// Its own slot.
    slot: u32,
    /// Where its value is.
    place: Place,
}

/// The kinds of blocks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A whole function.
    Func,
    /// `block`
    Block,
    /// `loop`
    Loop,
    /// `if` before `else`
    If,
    /// What follows `else`.
    Else,
    /// `try` before the first `catch`
    Try,
    /// What follows a `catch`.
    Catch,
    /// What follows `catch_all`.
    CatchAll,
    /// `try_table`
    TryTable,
}

/// The parameters and results of a block.
#[derive(Clone, Copy, Debug)]
struct Signature {
    /// The type that tells them.
    ty: Option<TypeRef>,
    /// The only result otherwise.
    one: Option<Val>,
}

impl Signature {
    /// Returns the types of the parameters.
    fn params(&self) -> &[Val] {
        self.ty.as_ref().map_or(&[], |ty| &func(ty).params)
    }

    /// Returns the types of the results.
    fn results(&self) -> &[Val] {
        match &self.ty {
            Some(ty) => &func(ty).results,
            None => self.one.as_slice(),
        }
    }
}

/// A word that is completed once the target of its jump is known.
#[derive(Clone, Copy, Debug)]
enum Patch {
    /// The distance goes to the upper half of a word. Some words follow it.
    Far(u32, u32),
    /// The distance goes to the last operand of a word.
    Near(u32),
    /// The distance from another word is a word.
    Entry(u32, u32),
    /// It is the target of a catcher.
    Catcher(u32),
}

/// A block that is open.
#[derive(Debug)]
struct Block {
    /// Its kind.
    kind: Kind,
    /// Its parameters and results.
    signature: Signature,
    /// The number of operands below it.
    height: usize,
    /// The first slot of its parameters and results.
    slot: u32,
    /// Whether the rest of it never runs, so that any operands are there.
    is_open: bool,
    /// Whether it never runs at all.
    was_dead: bool,
    /// The number of variables that had been set before it.
    set_before: usize,
    /// The jumps to its end.
    patches: Vec<Patch>,
    /// The jump to what follows `else`.
    otherwise: Option<Patch>,
    /// Its first word.
    start: u32,
    /// The number of blocks opened before it.
    number: u32,
    /// What it catches and where that goes on, for `try_table`.
    catches: Vec<(Catch, usize)>,
}

/// Something a jump depends on.
#[derive(Clone, Copy, Debug)]
enum Test {
    /// Whether a slot is not 0.
    Set(u32),
    /// Whether a slot is 0.
    Unset(u32),
    /// A comparison by its number, of a slot and another one or, if the last
    /// part is set, a small number.
    Compare(usize, u32, u32, bool),
    /// Whether a reference is null.
    Null(u32),
    /// Whether a reference is not null.
    Full(u32),
    /// Whether a reference has a type.
    Is(u32, u64),
    /// Whether a reference does not have a type.
    IsNot(u32, u64),
}

/// The numbers of the opposites of comparisons of integers.
const OPPOSITES: [usize; 10] = [1, 0, 8, 9, 6, 7, 4, 5, 2, 3];

/// Returns the opposite of a comparison.
fn opposite(which: usize) -> usize {
    which / 10 * 10 + OPPOSITES[which % 10]
}

impl Test {
    /// Returns the test for the opposite.
    fn opposite(self) -> Test {
        match self {
            Test::Set(slot) => Test::Unset(slot),
            Test::Unset(slot) => Test::Set(slot),
            Test::Compare(which, a, b, is_small) => Test::Compare(opposite(which), a, b, is_small),
            Test::Null(slot) => Test::Full(slot),
            Test::Full(slot) => Test::Null(slot),
            Test::Is(slot, word) => Test::IsNot(slot, word),
            Test::IsNot(slot, word) => Test::Is(slot, word),
        }
    }
}

/// Puts an instruction into a word.
fn encoded(op: usize, a: u32, b: u32, c: u32) -> u64 {
    op as u64 | u64::from(a as u16) << 16 | u64::from(b as u16) << 32 | u64::from(c) << 48
}

/// Returns the place among those with a small number of an instruction of the
/// binary form.
fn small_form(code: usize) -> Option<usize> {
    Some(match code {
        0x46..=0x4f => code - 0x46,
        0x51..=0x5a => code - 0x51 + 10,
        0x6a => 20,
        0x6c => 21,
        0x71..=0x78 => code - 0x71 + 22,
        0x7c => 30,
        0x7e => 31,
        0x83..=0x8a => code - 0x83 + 32,
        _ => return None,
    })
}

/// Reports whether the operands of an instruction can be exchanged.
fn is_symmetric(code: usize) -> bool {
    matches!(
        code,
        0x46 | 0x47 | 0x51 | 0x52 | 0x6a | 0x6c | 0x71..=0x73 | 0x7c | 0x7e | 0x83..=0x85
    )
}

/// Returns the types of the operands and the result of an instruction that
/// computes a number, and whether it has two operands.
fn numeric(code: u8) -> (Val, bool, Val) {
    use Val::{F32, F64, I32, I64};
    match code {
        0x45 => (I32, false, I32),
        0x46..=0x4f => (I32, true, I32),
        0x50 => (I64, false, I32),
        0x51..=0x5a => (I64, true, I32),
        0x5b..=0x60 => (F32, true, I32),
        0x61..=0x66 => (F64, true, I32),
        0x67..=0x69 | 0xc0 | 0xc1 => (I32, false, I32),
        0x6a..=0x78 => (I32, true, I32),
        0x79..=0x7b | 0xc2..=0xc4 => (I64, false, I64),
        0x7c..=0x8a => (I64, true, I64),
        0x8b..=0x91 => (F32, false, F32),
        0x92..=0x98 => (F32, true, F32),
        0x99..=0x9f => (F64, false, F64),
        0xa0..=0xa6 => (F64, true, F64),
        0xa7 => (I64, false, I32),
        0xa8 | 0xa9 | 0xbc => (F32, false, I32),
        0xaa | 0xab => (F64, false, I32),
        0xac | 0xad => (I32, false, I64),
        0xae | 0xaf => (F32, false, I64),
        0xb0 | 0xb1 | 0xbd => (F64, false, I64),
        0xb2 | 0xb3 | 0xbe => (I32, false, F32),
        0xb4 | 0xb5 => (I64, false, F32),
        0xb6 => (F64, false, F32),
        0xb7 | 0xb8 => (I32, false, F64),
        0xb9 | 0xba | 0xbf => (I64, false, F64),
        _ => (F32, false, F64),
    }
}

/// Returns the type of the value, the binary logarithm of the number of bytes
/// and whether it is written, for the instructions 0x28 to 0x3e.
fn access(code: u8) -> (Val, u8, bool) {
    use Val::{F32, F64, I32, I64};
    match code {
        0x28 => (I32, 2, false),
        0x29 => (I64, 3, false),
        0x2a => (F32, 2, false),
        0x2b => (F64, 3, false),
        0x2c | 0x2d => (I32, 0, false),
        0x2e | 0x2f => (I32, 1, false),
        0x30 | 0x31 => (I64, 0, false),
        0x32 | 0x33 => (I64, 1, false),
        0x34 | 0x35 => (I64, 2, false),
        0x36 => (I32, 2, true),
        0x37 => (I64, 3, true),
        0x38 => (F32, 2, true),
        0x39 => (F64, 3, true),
        0x3a => (I32, 0, true),
        0x3b => (I32, 1, true),
        0x3c => (I64, 0, true),
        0x3d => (I64, 1, true),
        _ => (I64, 2, true),
    }
}

/// Returns the instructions that read a field of a structure and an element of
/// an array. For small ones it matters whether their sign is kept.
fn getters(storage: Storage, signed: bool) -> (HeapOp, HeapOp) {
    match (storage, signed) {
        (Storage::I8, true) => (HeapOp::GetByteSigned, HeapOp::ArrayGetByteSigned),
        (Storage::I8, false) => (HeapOp::GetByte, HeapOp::ArrayGetByte),
        (Storage::I16, true) => (HeapOp::GetShortSigned, HeapOp::ArrayGetShortSigned),
        (Storage::I16, false) => (HeapOp::GetShort, HeapOp::ArrayGetShort),
        _ => match storage.size() {
            4 => (HeapOp::GetWord, HeapOp::ArrayGetWord),
            8 => (HeapOp::GetSlot, HeapOp::ArrayGetSlot),
            _ => (HeapOp::GetPair, HeapOp::ArrayGetPair),
        },
    }
}

/// Returns the instructions that write a field of a structure and an element of
/// an array.
fn setters(storage: Storage) -> (HeapOp, HeapOp) {
    match storage.size() {
        1 => (HeapOp::SetWord, HeapOp::ArraySetByte),
        2 => (HeapOp::SetWord, HeapOp::ArraySetShort),
        4 => (HeapOp::SetWord, HeapOp::ArraySetWord),
        8 => (HeapOp::SetSlot, HeapOp::ArraySetSlot),
        _ => (HeapOp::SetPair, HeapOp::ArraySetPair),
    }
}

/// Where a memory instruction reads or writes.
#[derive(Clone, Copy)]
struct Target {
    /// The memory.
    memory: u32,
    /// The type of an address.
    address: Val,
    /// What is added to it.
    offset: u64,
}

/// Compiles a function.
struct Compiler<'m> {
    /// The module.
    module: &'m Module,
    /// The bytes of the function.
    reader: Reader<'m>,
    /// Whether jumps never use the short form.
    is_far: bool,
    /// Whether a jump did not fit the short form.
    is_near_broken: bool,
    /// Whether this is a constant expression.
    is_constant: bool,
    /// The functions a constant expression refers to.
    referred: Vec<u32>,
    /// What the last instruction of a constant expression is worth alone.
    simple: Option<Constant>,
    /// Whether the code at this place never runs.
    is_dead: bool,
    /// The types of the variables.
    locals: Vec<Val>,
    /// Their slots.
    local_slots: Vec<u32>,
    /// Whether they have a value.
    is_set: Vec<bool>,
    /// Those that got their first value, in order.
    set: Vec<u32>,
    /// The operands.
    operands: Vec<Operand>,
    /// How many of them may be in variables.
    lazy: usize,
    /// The first slot behind the operands.
    top: u32,
    /// The largest number of slots in use.
    most: u32,
    /// The open blocks.
    blocks: Vec<Block>,
    /// The number of blocks so far.
    number: u32,
    /// The instructions.
    words: Vec<u64>,
    /// What catches exceptions.
    catchers: Vec<Catcher>,
    /// The last instruction if it wrote the slot of the last operand.
    last: Option<usize>,
    /// Where the link of the function is.
    link: u32,
    /// The types of the results of the function.
    results: &'m [Val],
}

impl<'m> Compiler<'m> {
    /// Starts to compile a function, whose block is still to be opened. Unless
    /// `emits` is set it is only checked.
    fn new(
        module: &'m Module,
        reader: Reader<'m>,
        signature: Signature,
        results: &'m [Val],
        emits: bool,
    ) -> Self {
        let mut own = Compiler {
            module,
            reader,
            is_far: false,
            is_near_broken: false,
            is_constant: false,
            referred: Vec::new(),
            simple: None,
            is_dead: !emits,
            locals: Vec::new(),
            local_slots: Vec::new(),
            is_set: Vec::new(),
            set: Vec::new(),
            operands: Vec::new(),
            lazy: 0,
            top: 0,
            most: Func::slots(results),
            blocks: Vec::new(),
            number: 0,
            words: vec![0],
            catchers: Vec::new(),
            last: None,
            link: 0,
            results,
        };
        for param in signature.params() {
            own.add_local(*param, true);
        }
        own.link = own.top;
        own.top += LINK;
        own
    }

    /// Adds a variable.
    fn add_local(&mut self, ty: Val, is_set: bool) {
        self.locals.push(ty);
        self.local_slots.push(self.top);
        self.is_set.push(is_set || ty.has_default());
        self.top += ty.width();
    }

    /// Opens a block.
    fn push_block(&mut self, kind: Kind, signature: Signature, params: usize) {
        let height = self.operands.len() - params;
        let slot = self
            .operands
            .get(height)
            .map_or(self.top, |first| first.slot);
        self.grow(slot + Func::slots(signature.results()));
        self.blocks.push(Block {
            kind,
            signature,
            height,
            slot,
            is_open: false,
            was_dead: self.is_dead,
            set_before: self.set.len(),
            patches: Vec::new(),
            otherwise: None,
            start: self.words.len() as u32,
            number: self.number,
            catches: Vec::new(),
        });
        self.number += 1;
        self.last = None;
    }

    /// Notes that slots up to one are used.
    fn grow(&mut self, top: u32) {
        self.most = self.most.max(top);
    }

    /// Returns the innermost block.
    fn block(&mut self) -> &mut Block {
        self.blocks.last_mut().expect("the function is a block")
    }

    /// Fails because of a type.
    #[cold]
    fn mismatch<T>(&self, found: Val, wanted: Val) -> Result<T> {
        self.reader.fail(format!(
            "type mismatch: expected type {wanted}, found type {found}"
        ))
    }

    /// Writes an instruction.
    fn emit(&mut self, op: usize, a: u32, b: u32, c: u32) {
        if !self.is_dead {
            self.last = None;
            self.words.push(encoded(op, a, b, c));
        }
    }

    /// Writes an instruction with an operand of 32 bits.
    fn emit_wide(&mut self, op: usize, a: u32, wide: u32) {
        self.emit(op, a, wide, wide >> 16);
    }

    /// Writes a word that belongs to the last instruction.
    fn emit_word(&mut self, word: u64) {
        if !self.is_dead {
            self.words.push(word);
        }
    }

    /// Writes an instruction that exists only inside.
    fn emit_inner(&mut self, op: Op, a: u32, b: u32, c: u32) {
        self.emit(base::INNER + op as usize, a, b, c);
    }

    /// Writes an instruction for the heap.
    fn emit_heap(&mut self, op: HeapOp, a: u32, b: u32, c: u32) {
        self.emit(base::HEAP + op as usize, a, b, c);
    }

    /// Adds an operand in its own slot, which is returned.
    fn push(&mut self, ty: Val) -> u32 {
        let slot = self.top;
        self.push_at(ty, Place::Own);
        slot
    }

    /// Adds an operand.
    fn push_at(&mut self, ty: Val, place: Place) {
        self.operands.push(Operand {
            ty,
            slot: self.top,
            place,
        });
        self.lazy += usize::from(matches!(place, Place::Local(_)));
        self.top += ty.width();
        self.grow(self.top);
    }

    /// Adds an operand and writes the instruction that computes it. Its first
    /// operand is the slot for the result.
    fn compute(&mut self, ty: Val, op: usize, b: u32, c: u32) {
        let slot = self.push(ty);
        self.emit(op, slot, b, c);
        if !self.is_dead {
            self.last = Some(self.words.len() - 1);
        }
    }

    /// Does the same with an operand of 32 bits.
    fn compute_wide(&mut self, ty: Val, op: usize, wide: u32) {
        self.compute(ty, op, wide, wide >> 16);
    }

    /// Takes the last operand, whatever its type is.
    fn pop_any(&mut self) -> Result<Operand> {
        let block = self.blocks.last().expect("the function is a block");
        if self.operands.len() == block.height {
            if block.is_open {
                return Ok(Operand {
                    ty: Val::Bottom,
                    slot: self.top,
                    place: Place::Own,
                });
            }
            return self
                .reader
                .fail("type mismatch: not enough arguments on the stack");
        }
        let operand = self.operands.pop().expect("there is one above the block");
        self.lazy -= usize::from(matches!(operand.place, Place::Local(_)));
        self.top = operand.slot;
        Ok(operand)
    }

    /// Takes the last operand, which must have a type.
    fn pop(&mut self, wanted: Val) -> Result<Operand> {
        let operand = self.pop_any()?;
        if !operand.ty.is(wanted) {
            return self.mismatch(operand.ty, wanted);
        }
        Ok(operand)
    }

    /// Takes the last operand, which must be a reference.
    fn pop_ref(&mut self) -> Result<(Operand, Ref)> {
        let operand = self.pop_any()?;
        match operand.ty {
            Val::Ref(own) => Ok((operand, own)),
            Val::Bottom => Ok((operand, Ref::full(Heap::Never))),
            other => self.reader.fail(format!(
                "type mismatch: expected a reference, found type {other}"
            )),
        }
    }

    /// Takes operands of some types and puts each into its own slot. Returns
    /// the first of these slots.
    fn pop_all(&mut self, types: &[Val]) -> Result<u32> {
        for ty in types.iter().rev() {
            let count = self.operands.len();
            if count > self.block().height {
                self.settle(count - 1);
            }
            self.pop(*ty)?;
        }
        Ok(self.top)
    }

    /// Adds operands in their own slots.
    fn push_all(&mut self, types: &[Val]) {
        for ty in types {
            self.push(*ty);
        }
    }

    /// Writes the instruction that copies something to a slot.
    fn copy_to(&mut self, slot: u32, operand: Operand) {
        let from = match operand.place {
            Place::Own => operand.slot,
            Place::Local(from) => from,
            Place::Constant(bits) => return self.store_constant(slot, bits),
        };
        if from != slot {
            let op = if operand.ty == Val::V128 {
                Op::CopyPair
            } else {
                Op::Copy
            };
            self.emit_inner(op, slot, from, 0);
        }
    }

    /// Writes the instruction that stores a constant.
    fn store_constant(&mut self, slot: u32, bits: u64) {
        if bits >> 32 == 0 {
            self.emit_wide(base::INNER + Op::Const as usize, slot, bits as u32);
        } else if i64::from(bits as i32) == bits as i64 {
            self.emit_wide(base::INNER + Op::ConstSigned as usize, slot, bits as u32);
        } else {
            self.emit_inner(Op::ConstWide, slot, 0, 0);
            self.emit_word(bits);
        }
    }

    /// Puts an operand on the stack into its own slot.
    fn settle(&mut self, at: usize) {
        let operand = self.operands[at];
        if operand.place != Place::Own {
            self.copy_to(operand.slot, operand);
            self.lazy -= usize::from(matches!(operand.place, Place::Local(_)));
            self.operands[at].place = Place::Own;
        }
    }

    /// Puts all operands that are in variables into their own slots.
    fn settle_all(&mut self) {
        let mut at = self.operands.len();
        while self.lazy > 0 {
            at -= 1;
            if matches!(self.operands[at].place, Place::Local(_)) {
                self.settle(at);
            }
        }
    }

    /// Returns the slot where an operand that was taken can be read.
    fn read(&mut self, operand: Operand) -> u32 {
        match operand.place {
            Place::Own => operand.slot,
            Place::Local(slot) => slot,
            Place::Constant(bits) => {
                self.store_constant(operand.slot, bits);
                operand.slot
            }
        }
    }

    /// Notes that the rest of the block never runs.
    fn stop(&mut self) {
        let block = self.blocks.last_mut().expect("the function is a block");
        block.is_open = true;
        let height = block.height;
        self.drop_to(height);
        self.is_dead = true;
        self.last = None;
    }

    /// Drops operands above a height.
    fn drop_to(&mut self, height: usize) {
        while self.operands.len() > height {
            if let Some(operand) = self.operands.pop() {
                self.lazy -= usize::from(matches!(operand.place, Place::Local(_)));
                self.top = operand.slot;
            }
        }
    }

    /// Returns the block a jump leads to.
    fn target(&mut self, depth: u32) -> Result<usize> {
        let count = self.blocks.len();
        if depth as usize >= count {
            return self.reader.fail(format!("unknown label {depth}"));
        }
        Ok(count - 1 - depth as usize)
    }

    /// Returns the types a jump to a block takes along.
    fn label(&self, target: usize) -> (Signature, bool) {
        let block = &self.blocks[target];
        (block.signature, block.kind == Kind::Loop)
    }

    /// Checks that the last operands fit a jump to a block. With `replaces` they
    /// have the types of its label afterwards.
    fn check_label(&mut self, target: usize, replaces: bool) -> Result<usize> {
        let (signature, is_loop) = self.label(target);
        let types = if is_loop {
            signature.params()
        } else {
            signature.results()
        };
        self.check_types(types, replaces)?;
        Ok(types.len())
    }

    /// Checks the types of the last operands.
    fn check_types(&mut self, types: &[Val], replaces: bool) -> Result<()> {
        if types.is_empty() {
            return Ok(());
        }
        let mut taken = Vec::with_capacity(types.len());
        for ty in types.iter().rev() {
            taken.push(self.pop(*ty)?);
        }
        for (operand, ty) in taken.iter().rev().zip(types) {
            let ty = if replaces { *ty } else { operand.ty };
            self.push_at(ty, operand.place);
        }
        Ok(())
    }

    /// Reports whether the last operands must be copied for a jump to a block.
    fn needs_copies(&self, target: usize, count: usize) -> bool {
        let block = &self.blocks[target];
        if block.kind == Kind::Func {
            return true;
        }
        let from = &self.operands[self.operands.len() - count..];
        count > 0 && (from[0].slot != block.slot || from.iter().any(|own| own.place != Place::Own))
    }

    /// Writes copies of the last operands to the slots of a block. None of them
    /// overwrites what another one still reads, since their own slots are
    /// behind.
    fn copy_all(&mut self, target: usize, count: usize) {
        let mut slot = self.blocks[target].slot;
        for at in self.operands.len() - count..self.operands.len() {
            let operand = self.operands[at];
            self.copy_to(slot, operand);
            slot += operand.ty.width();
        }
    }

    /// Writes the instructions that return the last operands.
    fn emit_return(&mut self) {
        if self.is_dead {
            return;
        }
        let count = self.results.len();
        let first = self.operands.len() - count;
        match Func::slots(self.results) {
            0 => self.emit_inner(Op::Return, self.link, 0, 0),
            1 => {
                let operand = self.operands[first];
                let slot = self.read(operand);
                self.emit_inner(Op::ReturnOne, self.link, slot, 0);
            }
            slots => {
                for at in first..self.operands.len() {
                    let operand = self.operands[at];
                    self.copy_to(operand.slot, operand);
                }
                let slot = self.operands[first].slot;
                self.emit_inner(Op::ReturnMany, self.link, slot, slots);
            }
        }
    }

    /// Completes a word with the place of a jump's target.
    fn fix(&mut self, patch: Patch, target: u32) {
        match patch {
            Patch::Far(at, more) => {
                let by = target as i32 - (at + 1 + more) as i32;
                self.words[at as usize] |= u64::from(by as u32) << 32;
            }
            Patch::Near(at) => {
                let by = target as i32 - (at + 1) as i32;
                self.is_near_broken |= i16::try_from(by).is_err();
                self.words[at as usize] |= u64::from(by as u16) << 48;
            }
            Patch::Entry(at, from) => {
                self.words[at as usize] = (i64::from(target) - i64::from(from)) as u64;
            }
            Patch::Catcher(at) => self.catchers[at as usize].target = target,
        }
    }

    /// Lets the jump of a word lead to the next instruction.
    fn fix_here(&mut self, patch: Patch) {
        self.last = None;
        self.fix(patch, self.words.len() as u32);
    }

    /// Lets the jump of a word lead to a block.
    fn connect(&mut self, patch: Patch, target: usize) {
        if self.is_dead {
            return;
        }
        let block = &mut self.blocks[target];
        if block.kind == Kind::Loop {
            let start = block.start;
            self.fix(patch, start);
        } else {
            block.patches.push(patch);
        }
    }

    /// Writes a jump that always happens.
    fn emit_jump(&mut self) -> Patch {
        let at = self.words.len() as u32;
        self.emit_inner(Op::Jump, 0, 0, 0);
        Patch::Far(at, 0)
    }

    /// Writes a jump that depends on a test.
    fn emit_test(&mut self, test: Test) -> Patch {
        let at = self.words.len() as u32;
        let (op, slot, word) = match test {
            Test::Set(slot) => (Op::JumpIf, slot, None),
            Test::Unset(slot) => (Op::JumpUnless, slot, None),
            Test::Null(slot) => (Op::JumpNull, slot, None),
            Test::Full(slot) => (Op::JumpFull, slot, None),
            Test::Is(slot, word) => (Op::JumpCast, slot, Some(word)),
            Test::IsNot(slot, word) => (Op::JumpNotCast, slot, Some(word)),
            Test::Compare(which, a, b, is_small) => {
                let start = if is_small {
                    base::SMALL_BRANCH
                } else {
                    base::BRANCH
                };
                self.emit(start + which, a, b, 0);
                return Patch::Near(at);
            }
        };
        self.emit_inner(op, slot, 0, 0);
        match word {
            Some(word) => {
                self.emit_word(word);
                Patch::Far(at, 1)
            }
            None => Patch::Far(at, 0),
        }
    }

    /// Writes a jump to a block that takes the last operands along.
    fn jump_to(&mut self, target: usize, count: usize) {
        if self.blocks[target].kind == Kind::Func {
            return self.emit_return();
        }
        self.copy_all(target, count);
        let patch = self.emit_jump();
        self.connect(patch, target);
    }

    /// Writes a jump to a block that depends on a test.
    fn jump_if(&mut self, test: Test, target: usize, count: usize) {
        if self.is_dead {
            return;
        }
        if self.needs_copies(target, count) {
            let patch = self.emit_test(test.opposite());
            self.jump_to(target, count);
            self.fix_here(patch);
        } else {
            let patch = self.emit_test(test);
            self.connect(patch, target);
        }
    }

    /// Turns an operand that was taken into a test. If the last instruction only
    /// compared something for it, the comparison becomes part of the test.
    fn test_of(&mut self, operand: Operand) -> Test {
        let slot = self.read(operand);
        let Some((which, a, b, is_small)) = self.last_comparison(operand) else {
            return Test::Set(slot);
        };
        self.words.pop();
        self.last = None;
        match which {
            Comparison::Zero => Test::Unset(b),
            Comparison::WideZero => Test::Compare(10, b, 0, true),
            Comparison::Other(which) => Test::Compare(which, a, b, is_small),
        }
    }

    /// Returns the comparison the last instruction made for an operand that was
    /// taken.
    fn last_comparison(&self, operand: Operand) -> Option<(Comparison, u32, u32, bool)> {
        let last = self.last?;
        if operand.place != Place::Own || last + 1 != self.words.len() || self.is_dead {
            return None;
        }
        let word = self.words[last];
        if (word >> 16) as u16 != operand.slot as u16 {
            return None;
        }
        let op = word as u16 as usize;
        let (b, c) = (
            u32::from((word >> 32) as u16),
            u32::from((word >> 48) as u16),
        );
        let which = match op {
            0 => return Some((Comparison::Zero, 0, b, false)),
            _ if self.is_far => return None,
            0xb => return Some((Comparison::WideZero, 0, b, false)),
            0x1..=0xa => op - 1,
            0xc..=0x15 => op - 2,
            _ => {
                let which = op.checked_sub(base::SMALL)?;
                if which >= 20 {
                    return None;
                }
                return Some((Comparison::Other(which), b, c, true));
            }
        };
        Some((Comparison::Other(which), b, c, false))
    }

    /// Reads the parameters and results of a block.
    fn signature(&mut self) -> Result<Signature> {
        let start = self.reader.at;
        let code = self.reader.i33()?;
        if code >= 0 {
            return Ok(Signature {
                ty: Some(self.func_type(code as u32)?),
                one: None,
            });
        }
        if code == -64 {
            return Ok(Signature {
                ty: None,
                one: None,
            });
        }
        self.reader.at = start;
        Ok(Signature {
            ty: None,
            one: Some(self.reader.val(&self.module.types, 0)?),
        })
    }

    /// Returns a type of the module by its number.
    fn type_at(&self, index: u32) -> Result<TypeRef> {
        match self.module.types.get(index as usize) {
            Some(own) => Ok(*own),
            None => self.reader.fail(format!("unknown type {index}")),
        }
    }

    /// Returns a type of functions by its number.
    fn func_type(&self, index: u32) -> Result<TypeRef> {
        let own = self.type_at(index)?;
        if own.as_func().is_none() {
            return self
                .reader
                .fail(format!("type {index} is not a function type"));
        }
        Ok(own)
    }

    /// Reads the number of a type of structures.
    fn struct_type(&mut self) -> Result<TypeRef> {
        let index = self.reader.u32()?;
        let own = self.type_at(index)?;
        if !matches!(own.shape, Shape::Struct(_)) {
            return self
                .reader
                .fail(format!("type {index} is not a struct type"));
        }
        Ok(own)
    }

    /// Reads the number of a type of arrays.
    fn array_type(&mut self) -> Result<(TypeRef, Field)> {
        let index = self.reader.u32()?;
        let own = self.type_at(index)?;
        match own.shape {
            Shape::Array(field) => Ok((own, field)),
            _ => self
                .reader
                .fail(format!("type {index} is not an array type")),
        }
    }

    /// Opens a block of the program.
    fn open(&mut self, kind: Kind, signature: Signature) -> Result<()> {
        let params = signature.params();
        self.check_types(params, true)?;
        self.settle_all();
        if matches!(kind, Kind::Loop | Kind::If) {
            for at in self.operands.len() - params.len()..self.operands.len() {
                self.settle(at);
            }
        }
        self.push_block(kind, signature, params.len());
        Ok(())
    }

    /// Checks that the operands of a block are its results and drops them after
    /// copying them to its slots.
    fn close(&mut self) -> Result<()> {
        let at = self.blocks.len() - 1;
        let signature = self.blocks[at].signature;
        let results = signature.results();
        self.check_types(results, false)?;
        let height = self.blocks[at].height;
        if self.operands.len() != height + results.len() {
            return self.reader.fail(format!(
                "type mismatch: expected {} elements on the stack, found {}",
                results.len(),
                self.operands.len() - height
            ));
        }
        if self.blocks[at].kind == Kind::Func {
            self.emit_return();
        } else if !self.is_dead {
            self.copy_all(at, results.len());
        }
        self.drop_to(height);
        Ok(())
    }

    /// Forgets which variables got their first value since a block started.
    fn forget_set(&mut self, before: usize) {
        for local in self.set.drain(before..) {
            self.is_set[local as usize] = false;
        }
    }

    /// Ends a part of a block and starts another one.
    fn next_part(&mut self, kind: Kind) -> Result<()> {
        self.close()?;
        let at = self.blocks.len() - 1;
        if !self.is_dead {
            let patch = self.emit_jump();
            self.connect(patch, at);
        }
        let block = &mut self.blocks[at];
        block.kind = kind;
        block.is_open = false;
        self.is_dead = block.was_dead;
        self.top = block.slot;
        self.last = None;
        let before = block.set_before;
        self.forget_set(before);
        Ok(())
    }

    /// Ends the innermost block.
    fn end(&mut self) -> Result<()> {
        self.close()?;
        let is_live = !self.is_dead;
        let block = self.blocks.pop().expect("there is one");
        let signature = block.signature;
        if block.kind == Kind::If && signature.params() != signature.results() {
            let types = signature.params().iter().zip(signature.results());
            let fits = signature.params().len() == signature.results().len()
                && types.into_iter().all(|(param, result)| param.is(*result));
            if !fits {
                return self
                    .reader
                    .fail("type mismatch: an if without else must return its parameters");
            }
        }
        self.forget_set(block.set_before);
        self.is_dead = block.was_dead;
        let is_reached = is_live || !block.patches.is_empty() || block.otherwise.is_some();
        self.add_catchers(&block, is_live);
        if let Some(patch) = block.otherwise {
            self.fix_here(patch);
        }
        for patch in block.patches {
            self.fix_here(patch);
        }
        self.is_dead |= !is_reached;
        self.top = block.slot;
        self.last = None;
        self.push_all(signature.results());
        Ok(())
    }

    /// Notes what a `try_table` catches. What leads out of the function is
    /// returned by instructions here, which the end of the block jumps over.
    fn add_catchers(&mut self, block: &Block, is_live: bool) {
        if self.is_dead {
            return;
        }
        let end = self.words.len() as u32;
        let mut over = None;
        for (how, target) in &block.catches {
            let index = self.catchers.len() as u32;
            let leaves = self.blocks[*target].kind == Kind::Func;
            self.catchers.push(Catcher {
                start: block.start,
                end,
                block: block.number,
                how: *how,
                target: 0,
                slot: if leaves {
                    block.slot
                } else {
                    self.blocks[*target].slot
                },
            });
            if !leaves {
                self.connect(Patch::Catcher(index), *target);
                continue;
            }
            if is_live && over.is_none() {
                over = Some(self.emit_jump());
            }
            self.fix_here(Patch::Catcher(index));
            let slots = Func::slots(self.results);
            self.grow(block.slot + slots);
            self.emit_inner(Op::ReturnMany, self.link, block.slot, slots);
        }
        if let Some(over) = over {
            self.fix_here(over);
        }
    }

    /// Starts to handle exceptions in a `try` of the old kind.
    fn catch(&mut self, tag: Option<u32>) -> Result<()> {
        let at = self.blocks.len() - 1;
        if !matches!(self.blocks[at].kind, Kind::Try | Kind::Catch) {
            return self.reader.fail("catch without try");
        }
        let is_first = self.blocks[at].kind == Kind::Try;
        let kind = if tag.is_some() {
            Kind::Catch
        } else {
            Kind::CatchAll
        };
        if is_first {
            self.blocks[at].otherwise = None;
        }
        self.next_part(kind)?;
        if is_first && !self.is_dead {
            let end = self.words.len() as u32;
            self.blocks[at].catches = vec![(Catch::All, end as usize)];
        }
        let types = match tag {
            Some(tag) => self.tag(tag)?,
            None => &[],
        };
        let block = &self.blocks[at];
        let (start, slot, number) = (block.start, block.slot, block.number);
        if !self.is_dead {
            let end = self.blocks[at].catches[0].1 as u32;
            self.catchers.push(Catcher {
                start,
                end,
                block: number,
                how: tag.map_or(Catch::OldAll, Catch::Old),
                target: self.words.len() as u32,
                slot,
            });
        }
        self.top = slot + 1;
        self.grow(slot + 1);
        self.push_all(types);
        Ok(())
    }

    /// Returns the types of what exceptions with a tag carry.
    fn tag(&self, index: u32) -> Result<&'m [Val]> {
        match self.module.tags.get(index as usize) {
            Some(own) => Ok(&func(own).params),
            None => self.reader.fail(format!("unknown tag {index}")),
        }
    }

    /// Opens a `try_table`.
    fn try_table(&mut self) -> Result<()> {
        let signature = self.signature()?;
        let count = self.reader.count(MOST_TARGETS, "catches")?;
        let mut catches = Vec::with_capacity(count.min(64));
        for _ in 0..count {
            let code = self.reader.byte()?;
            let mut types = Vec::new();
            let how = match code {
                0 | 1 => {
                    let tag = self.reader.u32()?;
                    types.extend_from_slice(self.tag(tag)?);
                    if code == 0 {
                        Catch::Tag(tag)
                    } else {
                        Catch::TagRef(tag)
                    }
                }
                2 => Catch::All,
                3 => Catch::AllRef,
                _ => return self.reader.fail("malformed catch"),
            };
            if code & 1 == 1 {
                types.push(Val::Ref(Ref::full(Heap::Exn)));
            }
            let depth = self.reader.u32()?;
            let target = self.target(depth)?;
            let (label, is_loop) = self.label(target);
            let wanted = if is_loop {
                label.params()
            } else {
                label.results()
            };
            let fits = types.len() == wanted.len()
                && types
                    .iter()
                    .zip(wanted)
                    .all(|(own, wanted)| own.is(*wanted));
            if !fits {
                return self
                    .reader
                    .fail("type mismatch: a catch does not fit its label");
            }
            catches.push((how, target));
        }
        let params = signature.params();
        self.check_types(params, true)?;
        self.settle_all();
        self.push_block(Kind::TryTable, signature, params.len());
        self.block().catches = catches;
        Ok(())
    }

    /// Reads a memory and an offset.
    fn read_target(&mut self, most: u8) -> Result<Target> {
        let align = self.reader.u32()?;
        if align >= 0x80 {
            return self.reader.fail("malformed memop flags");
        }
        let memory = if align & 0x40 != 0 {
            self.reader.u32()?
        } else {
            0
        };
        let address = self.memory(memory)?;
        if align & 0x3f > most.into() {
            return self
                .reader
                .fail("alignment must not be larger than natural");
        }
        let offset = if address == Val::I64 {
            self.reader.u64()?
        } else {
            self.reader.u32()?.into()
        };
        Ok(Target {
            memory,
            address,
            offset,
        })
    }

    /// Returns the type of the addresses of a memory.
    fn memory(&self, index: u32) -> Result<Val> {
        match self.module.memories.get(index as usize) {
            Some(own) => Ok(own.limits.address()),
            None => self.reader.fail(format!("unknown memory {index}")),
        }
    }

    /// Reads the number of a memory and returns it with the type of addresses.
    fn read_memory(&mut self) -> Result<(u32, Val)> {
        let index = self.reader.u32()?;
        Ok((index, self.memory(index)?))
    }

    /// Reads the number of a table and returns it with the type of indexes and
    /// that of the elements.
    fn read_table(&mut self) -> Result<(u32, Val, Ref)> {
        let index = self.reader.u32()?;
        match self.module.tables.get(index as usize) {
            Some(own) => Ok((index, own.limits.address(), own.element)),
            None => self.reader.fail(format!("unknown table {index}")),
        }
    }

    /// Reads the number of an element segment and returns it with the type of
    /// its elements.
    fn read_segment(&mut self) -> Result<(u32, Ref)> {
        let index = self.reader.u32()?;
        match self.module.elements.get(index as usize) {
            Some(own) => Ok((index, own.val)),
            None => self.reader.fail(format!("unknown elem segment {index}")),
        }
    }

    /// Reads the number of a data segment.
    fn read_data(&mut self) -> Result<u32> {
        let index = self.reader.u32()?;
        match self.module.data_count {
            None => self.reader.fail("data count section required"),
            Some(count) if index >= count => {
                self.reader.fail(format!("unknown data segment {index}"))
            }
            _ => Ok(index),
        }
    }

    /// Compiles reading from memory.
    fn load(&mut self, ty: Val, op: usize, wide_op: usize, target: Target) -> Result<()> {
        let index = self.pop(target.address)?;
        let slot = self.read(index);
        if op != wide_op && self.is_simple(target) {
            self.compute(ty, op, slot, target.offset as u32);
        } else {
            self.compute(ty, wide_op, slot, target.memory);
            self.emit_word(target.offset);
        }
        Ok(())
    }

    /// Reports whether a target is one the short instructions can use.
    fn is_simple(&self, target: Target) -> bool {
        target.memory == 0 && target.address == Val::I32 && target.offset <= 0xffff
    }

    /// Compiles writing to memory.
    fn store(&mut self, ty: Val, at: usize, target: Target) -> Result<()> {
        let value = self.pop(ty)?;
        let index = self.pop(target.address)?;
        let value = self.read(value);
        let index = self.read(index);
        if self.is_simple(target) {
            self.emit(base::MEMORY + at, index, value, target.offset as u32);
        } else {
            self.emit(base::WIDE_MEMORY + at, index, value, target.memory);
            self.emit_word(target.offset);
        }
        Ok(())
    }

    /// Compiles an instruction that computes a number.
    fn numeric(&mut self, code: u8) -> Result<()> {
        let (operand, is_binary, result) = numeric(code);
        let code = usize::from(code);
        let op = base::NUMERIC + code - 0x45;
        if !is_binary {
            let value = self.pop(operand)?;
            if code == 0x45 && self.invert(value) {
                self.push(result);
                self.last = Some(self.words.len() - 1);
                return Ok(());
            }
            let slot = self.read(value);
            self.compute(result, op, slot, 0);
            return Ok(());
        }
        let mut second = self.pop(operand)?;
        let mut first = self.pop(operand)?;
        if is_symmetric(code) && matches!(first.place, Place::Constant(_)) {
            (first, second) = (second, first);
        }
        if let Place::Constant(bits) = second.place {
            let is_subtraction = matches!(code, 0x6b | 0x7d);
            let number = if operand == Val::I32 {
                i64::from(bits as i32)
            } else {
                bits as i64
            };
            let number = if is_subtraction {
                number.wrapping_neg()
            } else {
                number
            };
            let form = small_form(code - usize::from(is_subtraction));
            if let (Some(form), Ok(number)) = (form, i16::try_from(number)) {
                let slot = self.read(first);
                self.compute(result, base::SMALL + form, slot, u32::from(number as u16));
                return Ok(());
            }
        }
        let b = self.read(first);
        let c = self.read(second);
        self.compute(result, op, b, c);
        Ok(())
    }

    /// Turns the comparison that computed an operand into its opposite. Returns
    /// whether there was one.
    fn invert(&mut self, operand: Operand) -> bool {
        let found = self.last_comparison(operand);
        let Some((Comparison::Other(which), _, _, is_small)) = found else {
            return false;
        };
        let start = if is_small {
            base::SMALL
        } else if which < 10 {
            base::NUMERIC + 1
        } else {
            base::NUMERIC + 2
        };
        let last = self.words.len() - 1;
        self.words[last] = self.words[last] & !0xffff | (start + opposite(which)) as u64;
        true
    }

    /// Returns the number of a variable and its type.
    fn read_local(&mut self) -> Result<(usize, Val)> {
        let index = self.reader.u32()? as usize;
        match self.locals.get(index) {
            Some(ty) => Ok((index, *ty)),
            None => self.reader.fail(format!("unknown local {index}")),
        }
    }

    /// Compiles changing a variable.
    fn set_local(&mut self, index: usize, ty: Val) -> Result<()> {
        let value = self.pop(ty)?;
        if !self.is_set[index] {
            self.is_set[index] = true;
            self.set.push(index as u32);
        }
        if self.is_dead {
            return Ok(());
        }
        let slot = self.local_slots[index];
        let mut is_read = false;
        if self.lazy > 0 {
            for at in 0..self.operands.len() {
                if self.operands[at].place == Place::Local(slot) {
                    self.settle(at);
                    is_read = true;
                }
            }
        }
        if value.place == Place::Own
            && !is_read
            && let Some(last) = self.last
        {
            let word = self.words[last];
            if (word >> 16) as u16 == value.slot as u16 {
                self.words[last] = word & !0xffff_0000 | u64::from(slot as u16) << 16;
                self.last = None;
                return Ok(());
            }
        }
        self.copy_to(slot, value);
        self.last = None;
        Ok(())
    }

    /// Compiles picking one of two operands.
    fn select(&mut self, ty: Option<Val>) -> Result<()> {
        let test = self.pop(Val::I32)?;
        let (second, first) = match ty {
            Some(ty) => (self.pop(ty)?, self.pop(ty)?),
            None => (self.pop_any()?, self.pop_any()?),
        };
        let ty = match ty {
            Some(ty) => ty,
            None => {
                let ty = if first.ty == Val::Bottom {
                    second.ty
                } else {
                    first.ty
                };
                if matches!(ty, Val::Ref(_)) {
                    return self
                        .reader
                        .fail("type mismatch: select without type takes only numbers");
                }
                if !second.ty.is(ty) {
                    return self.mismatch(second.ty, ty);
                }
                ty
            }
        };
        let (test, b, c) = (self.read(test), self.read(first), self.read(second));
        let op = if ty == Val::V128 {
            Op::SelectPair
        } else {
            Op::Select
        };
        self.compute(ty, base::INNER + op as usize, b, c);
        self.emit_word(test.into());
        Ok(())
    }

    /// Compiles a jump by a table.
    fn jump_table(&mut self) -> Result<()> {
        let count = self.reader.count(MOST_TARGETS, "targets")?;
        let mut targets = Vec::with_capacity(count.min(1024) + 1);
        for _ in 0..=count {
            let depth = self.reader.u32()?;
            targets.push(self.target(depth)?);
        }
        let index = self.pop(Val::I32)?;
        let mut arity = None;
        let mut seen = HashSet::new();
        for target in targets.iter().rev() {
            if seen.insert(*target) {
                let own = self.check_label(*target, false)?;
                if *arity.get_or_insert(own) != own {
                    return self
                        .reader
                        .fail("type mismatch: the labels have different numbers of values");
                }
            }
        }
        if self.is_dead {
            self.stop();
            return Ok(());
        }
        let count = arity.unwrap_or(0);
        let slot = self.read(index);
        let last = targets.len() as u32 - 1;
        self.emit_wide(base::INNER + Op::JumpTable as usize, slot, last);
        let start = self.words.len() as u32;
        self.words.resize(self.words.len() + targets.len(), 0);
        let mut stubs: Vec<(usize, u32)> = Vec::new();
        for (at, target) in targets.iter().enumerate() {
            let patch = Patch::Entry(start + at as u32, start);
            if !self.needs_copies(*target, count) {
                self.connect(patch, *target);
                continue;
            }
            let known = stubs.iter().find(|(known, _)| known == target);
            let place = match known {
                Some((_, place)) => *place,
                None => {
                    let place = self.words.len() as u32;
                    self.jump_to(*target, count);
                    stubs.push((*target, place));
                    place
                }
            };
            self.fix(patch, place);
        }
        self.stop();
        Ok(())
    }

    /// Compiles a call.
    fn call(&mut self, own: TypeRef, how: Call, is_tail: bool) -> Result<()> {
        let ty = func(&own);
        if is_tail {
            let fits = ty.results.len() == self.results.len()
                && ty
                    .results
                    .iter()
                    .zip(self.results)
                    .all(|(own, wanted)| own.is(*wanted));
            if !fits {
                return self
                    .reader
                    .fail("type mismatch: a tail call must return what the function does");
            }
        }
        let callee = match how {
            Call::Element(_, address) => Some(self.pop(address)?),
            Call::Reference => Some(self.pop(Val::Ref(Ref::null(Heap::Type(own))))?),
            Call::Known(_) => None,
        };
        let callee = callee.map_or(0, |callee| self.read(callee));
        let first = self.pop_all(&ty.params)?;
        let (op, tail) = match how {
            Call::Known(index) if (index as usize) < self.module.imported_funcs => {
                (Op::CallImport, Op::TailCallImport)
            }
            Call::Known(_) => (Op::Call, Op::TailCall),
            Call::Element(..) => (Op::CallIndirect, Op::TailCallIndirect),
            Call::Reference => (Op::CallRef, Op::TailCallRef),
        };
        let op = base::INNER + if is_tail { tail } else { op } as usize;
        match how {
            Call::Known(index) => {
                let imported = self.module.imported_funcs as u32;
                let place = index.checked_sub(imported).unwrap_or(index);
                self.emit_wide(op, first, place);
            }
            Call::Element(table, _) => {
                self.emit(op, first, callee, table);
                self.emit_word(own.bits());
            }
            Call::Reference => self.emit(op, first, callee, 0),
        }
        if is_tail {
            self.emit_word(self.link.into());
            self.stop();
        } else {
            self.push_all(&ty.results);
        }
        Ok(())
    }

    /// Compiles the instructions of the function up to its end.
    fn run(&mut self) -> Result<()> {
        while !self.blocks.is_empty() {
            let code = self.reader.byte()?;
            if self.is_constant {
                self.check_constant(code)?;
            }
            self.instruction(code)?;
        }
        if !self.reader.is_done() && !self.is_constant {
            return self
                .reader
                .fail("operators remaining after end of function");
        }
        if self.most > MOST_SLOTS {
            return self.reader.fail("the function needs too many slots");
        }
        self.words[0] = u64::from(self.link) | u64::from(self.most) << 32;
        Ok(())
    }

    /// Fails unless an instruction is allowed in constant expressions.
    fn check_constant(&self, code: u8) -> Result<()> {
        let next = self.reader.peek();
        let is_allowed = match code {
            0x0b | 0x23 | 0x41..=0x44 | 0xd0 | 0xd2 => true,
            0x6a..=0x6c | 0x7c..=0x7e => true,
            0xfb => matches!(next, 0 | 1 | 6..=8 | 26..=28),
            0xfd => next == 0x0c,
            _ => false,
        };
        if !is_allowed {
            return self.reader.fail(format!(
                "opcode {code:#x} is not allowed in constant expressions"
            ));
        }
        Ok(())
    }

    /// Adds a constant operand.
    fn push_constant(&mut self, ty: Val, bits: u64) {
        self.push_at(ty, Place::Constant(bits));
        if self.is_constant {
            self.simple = Some(Constant::Bits([bits, 0]));
        }
    }

    /// Compiles an instruction.
    #[allow(clippy::cognitive_complexity)]
    fn instruction(&mut self, code: u8) -> Result<()> {
        if self.is_constant && code != 0x0b {
            self.simple = None;
        }
        match code {
            0x00 => {
                self.emit_inner(Op::Unreachable, 0, 0, 0);
                self.stop();
            }
            0x01 => {}
            0x02 | 0x03 | 0x06 => {
                let signature = self.signature()?;
                let kind = match code {
                    0x02 => Kind::Block,
                    0x03 => Kind::Loop,
                    _ => Kind::Try,
                };
                self.open(kind, signature)?;
            }
            0x04 => {
                let signature = self.signature()?;
                let operand = self.pop(Val::I32)?;
                let test = self.test_of(operand).opposite();
                self.open(Kind::If, signature)?;
                if !self.is_dead {
                    let patch = self.emit_test(test);
                    self.block().otherwise = Some(patch);
                }
            }
            0x05 => {
                if self.block().kind != Kind::If {
                    return self.reader.fail("else does not match an if");
                }
                self.next_part(Kind::Else)?;
                if let Some(patch) = self.block().otherwise.take() {
                    self.fix_here(patch);
                }
                let signature = self.block().signature;
                self.push_all(signature.params());
            }
            0x07 => {
                let tag = self.reader.u32()?;
                self.catch(Some(tag))?;
            }
            0x08 => {
                let tag = self.reader.u32()?;
                let types = self.tag(tag)?;
                let first = self.pop_all(types)?;
                self.emit_wide(base::INNER + Op::Throw as usize, first, tag);
                self.stop();
            }
            0x09 => {
                let depth = self.reader.u32()?;
                let target = self.target(depth)?;
                let block = &self.blocks[target];
                if !matches!(block.kind, Kind::Catch | Kind::CatchAll) {
                    return self.reader.fail("rethrow not targeting catch");
                }
                let slot = block.slot;
                self.emit_inner(Op::ThrowRef, slot, 0, 0);
                self.stop();
            }
            0x0a => {
                let (operand, _) = self.pop_ref()?;
                if !operand.ty.is(Val::Ref(Ref::null(Heap::Exn))) {
                    return self.mismatch(operand.ty, Val::Ref(Ref::null(Heap::Exn)));
                }
                let slot = self.read(operand);
                self.emit_inner(Op::ThrowRef, slot, 0, 0);
                self.stop();
            }
            0x0b => {
                if self.blocks.len() == 1 {
                    self.close()?;
                    self.blocks.pop();
                } else {
                    let block = self.block();
                    if matches!(block.kind, Kind::Try | Kind::Catch | Kind::CatchAll) {
                        block.catches.clear();
                    }
                    self.end()?;
                }
            }
            0x0c => {
                let depth = self.reader.u32()?;
                let target = self.target(depth)?;
                let count = self.check_label(target, false)?;
                if !self.is_dead {
                    self.jump_to(target, count);
                }
                self.stop();
            }
            0x0d => {
                let depth = self.reader.u32()?;
                let target = self.target(depth)?;
                let operand = self.pop(Val::I32)?;
                let test = self.test_of(operand);
                let count = self.check_label(target, true)?;
                self.jump_if(test, target, count);
            }
            0x0e => self.jump_table()?,
            0x0f => {
                self.check_types(self.results, false)?;
                self.emit_return();
                self.stop();
            }
            0x10 | 0x12 => {
                let index = self.reader.u32()?;
                let Some(own) = self.module.funcs.get(index as usize) else {
                    return self.reader.fail(format!("unknown function {index}"));
                };
                self.call(*own, Call::Known(index), code == 0x12)?;
            }
            0x11 | 0x13 => {
                let index = self.reader.u32()?;
                let own = self.func_type(index)?;
                let (table, address, element) = self.read_table()?;
                if !element.is(Ref::FUNC) {
                    return self
                        .reader
                        .fail("type mismatch: a call needs a table of functions");
                }
                self.call(own, Call::Element(table, address), code == 0x13)?;
            }
            0x14 | 0x15 => {
                let index = self.reader.u32()?;
                let own = self.func_type(index)?;
                self.call(own, Call::Reference, code == 0x15)?;
            }
            0x18 => {
                let depth = self.reader.u32()?;
                if self.block().kind != Kind::Try {
                    return self.reader.fail("delegate does not match a try");
                }
                if depth as usize + 1 >= self.blocks.len() {
                    return self.reader.fail(format!("unknown label {depth}"));
                }
                let target = self.blocks.len() - 2 - depth as usize;
                let number = self.blocks[target].number;
                let block = self.block();
                let (start, own, was_dead) = (block.start, block.number, block.was_dead);
                if !was_dead {
                    self.catchers.push(Catcher {
                        start,
                        end: self.words.len() as u32,
                        block: own,
                        how: Catch::Delegate(number),
                        target: 0,
                        slot: 0,
                    });
                }
                self.end()?;
            }
            0x19 => self.catch(None)?,
            0x1a => {
                self.pop_any()?;
                self.last = None;
            }
            0x1b => self.select(None)?,
            0x1c => {
                if self.reader.u32()? != 1 {
                    return self.reader.fail("invalid result arity");
                }
                let ty = self.reader.val(&self.module.types, 0)?;
                self.select(Some(ty))?;
            }
            0x1f => self.try_table()?,
            0x20 => {
                let (index, ty) = self.read_local()?;
                if !self.is_set[index] {
                    return self.reader.fail(format!("uninitialized local {index}"));
                }
                let slot = self.local_slots[index];
                self.push_at(ty, Place::Local(slot));
            }
            0x21 => {
                let (index, ty) = self.read_local()?;
                self.set_local(index, ty)?;
            }
            0x22 => {
                let (index, ty) = self.read_local()?;
                self.set_local(index, ty)?;
                self.push_at(ty, Place::Local(self.local_slots[index]));
            }
            0x23 => {
                let index = self.reader.u32()?;
                let Some(own) = self.module.globals.get(index as usize) else {
                    return self.reader.fail(format!("unknown global {index}"));
                };
                if self.is_constant {
                    if own.mutable {
                        return self
                            .reader
                            .fail("constant expression required: the global is mutable");
                    }
                    self.simple = Some(Constant::Global(index));
                }
                let op = if own.val == Val::V128 {
                    Op::GlobalGetPair
                } else {
                    Op::GlobalGet
                };
                self.compute_wide(own.val, base::INNER + op as usize, index);
            }
            0x24 => {
                let index = self.reader.u32()?;
                let Some(own) = self.module.globals.get(index as usize) else {
                    return self.reader.fail(format!("unknown global {index}"));
                };
                if !own.mutable {
                    return self.reader.fail(format!("global {index} is immutable"));
                }
                let value = self.pop(own.val)?;
                let slot = self.read(value);
                let op = if own.val == Val::V128 {
                    Op::GlobalSetPair
                } else {
                    Op::GlobalSet
                };
                self.emit_wide(base::INNER + op as usize, slot, index);
            }
            0x25 => {
                let (table, address, element) = self.read_table()?;
                let index = self.pop(address)?;
                let slot = self.read(index);
                let op = base::HEAP + HeapOp::TableGet as usize;
                self.compute(Val::Ref(element), op, slot, table);
            }
            0x26 => {
                let (table, address, element) = self.read_table()?;
                let value = self.pop(Val::Ref(element))?;
                let index = self.pop(address)?;
                let value = self.read(value);
                let index = self.read(index);
                self.emit_heap(HeapOp::TableSet, index, value, table);
            }
            0x28..=0x3e => {
                let (ty, size, is_store) = access(code);
                let target = self.read_target(size)?;
                let at = usize::from(code - 0x28);
                if is_store {
                    self.store(ty, at, target)?;
                } else {
                    self.load(ty, base::MEMORY + at, base::WIDE_MEMORY + at, target)?;
                }
            }
            0x3f => {
                let (memory, address) = self.read_memory()?;
                let op = base::INNER + Op::MemorySize as usize;
                self.compute(address, op, 0, memory);
            }
            0x40 => {
                let (memory, address) = self.read_memory()?;
                let delta = self.pop(address)?;
                let slot = self.read(delta);
                let op = base::INNER + Op::MemoryGrow as usize;
                self.compute(address, op, slot, memory);
            }
            0x41 => {
                let value = self.reader.i32()?;
                self.push_constant(Val::I32, u64::from(value as u32));
            }
            0x42 => {
                let value = self.reader.i64()?;
                self.push_constant(Val::I64, value as u64);
            }
            0x43 => {
                let bits = u32::from_le_bytes(self.reader.array()?);
                self.push_constant(Val::F32, bits.into());
            }
            0x44 => {
                let bits = u64::from_le_bytes(self.reader.array()?);
                self.push_constant(Val::F64, bits);
            }
            0x45..=0xc4 => self.numeric(code)?,
            0xd0 => {
                let heap = self.reader.heap(&self.module.types, 0)?;
                self.push_constant(Val::Ref(Ref::null(heap)), 0);
            }
            0xd1 => {
                let (operand, _) = self.pop_ref()?;
                let slot = self.read(operand);
                let op = base::HEAP + HeapOp::IsNull as usize;
                self.compute(Val::I32, op, slot, 0);
            }
            0xd2 => {
                let index = self.reader.u32()?;
                let Some(own) = self.module.funcs.get(index as usize) else {
                    return self.reader.fail(format!("unknown function {index}"));
                };
                if self.is_constant {
                    self.referred.push(index);
                    self.simple = Some(Constant::Func(index));
                } else if !self.module.declared.contains(&index) {
                    return self
                        .reader
                        .fail(format!("undeclared reference to function {index}"));
                }
                let op = base::HEAP + HeapOp::RefFunc as usize;
                self.compute_wide(Val::Ref(Ref::full(Heap::Type(*own))), op, index);
            }
            0xd3 => {
                let eq = Val::Ref(Ref::null(Heap::Eq));
                let (second, first) = (self.pop(eq)?, self.pop(eq)?);
                let (b, c) = (self.read(first), self.read(second));
                self.compute(Val::I32, base::NUMERIC + 0x51 - 0x45, b, c);
            }
            0xd4 => {
                let (operand, own) = self.pop_ref()?;
                let slot = self.read(operand);
                self.emit_heap(HeapOp::NotNull, slot, 0, 0);
                self.push_again(operand, slot, Ref::full(own.heap));
            }
            0xd5 => {
                let depth = self.reader.u32()?;
                let target = self.target(depth)?;
                let (operand, own) = self.pop_ref()?;
                let slot = self.read(operand);
                let count = self.check_label(target, true)?;
                self.jump_if(Test::Null(slot), target, count);
                self.push_again(operand, slot, Ref::full(own.heap));
            }
            0xd6 => {
                let depth = self.reader.u32()?;
                let target = self.target(depth)?;
                let (operand, own) = self.pop_ref()?;
                let slot = self.read(operand);
                self.push_again(operand, slot, Ref::full(own.heap));
                let count = self.check_label(target, true)?;
                self.jump_if(Test::Full(slot), target, count);
                self.pop_any()?;
            }
            0xfb => self.heap_instruction()?,
            0xfc => self.bulk_instruction()?,
            0xfd => self.vector_instruction()?,
            0xfe => self.atomic_instruction()?,
            _ => {
                self.reader.at -= 1;
                return self.reader.fail(format!("invalid opcode {code:#x}"));
            }
        }
        Ok(())
    }

    /// Adds a reference that was taken and whose value is in a slot again, with
    /// another type.
    fn push_again(&mut self, operand: Operand, slot: u32, ty: Ref) {
        let place = if slot == operand.slot {
            Place::Own
        } else {
            Place::Local(slot)
        };
        self.push_at(Val::Ref(ty), place);
    }

    /// Compiles an instruction for structures, arrays and references.
    #[allow(clippy::cognitive_complexity)]
    fn heap_instruction(&mut self) -> Result<()> {
        const I32: Val = Val::I32;
        let code = self.reader.u32()?;
        match code {
            0 | 1 => {
                let own = self.struct_type()?;
                let Shape::Struct(fields) = &own.shape else {
                    return Ok(());
                };
                let types: Vec<Val> = fields.iter().map(|own| own.storage.unpacked()).collect();
                let op = if code == 0 {
                    self.pop_all(&types)?;
                    HeapOp::StructNew
                } else {
                    if !types.iter().all(|ty| ty.has_default()) {
                        return self.reader.fail("a field has no default value");
                    }
                    HeapOp::StructDefault
                };
                let slot = self.push(Val::Ref(Ref::full(Heap::Type(own))));
                self.emit_heap(op, slot, 0, 0);
                self.emit_word(own.bits());
            }
            2..=5 => {
                let own = self.struct_type()?;
                let index = self.reader.u32()? as usize;
                let Shape::Struct(fields) = &own.shape else {
                    return Ok(());
                };
                let Some(field) = fields.get(index) else {
                    return self.reader.fail(format!("unknown field {index}"));
                };
                let place = own.places[index];
                let object = Val::Ref(Ref::null(Heap::Type(own)));
                if code == 5 {
                    if !field.mutable {
                        return self.reader.fail(format!("field {index} is immutable"));
                    }
                    let value = self.pop(field.storage.unpacked())?;
                    let object = self.pop(object)?;
                    let value = self.read(value);
                    let object = self.read(object);
                    self.emit_heap(setters(field.storage).0, object, value, place);
                    return Ok(());
                }
                self.check_packed(field.storage, code != 2)?;
                let object = self.pop(object)?;
                let slot = self.read(object);
                let (op, _) = getters(field.storage, code == 3);
                let op = base::HEAP + op as usize;
                self.compute(field.storage.unpacked(), op, slot, place);
            }
            6..=10 => self.new_array(code)?,
            11..=14 => {
                let (own, field) = self.array_type()?;
                let array = Val::Ref(Ref::null(Heap::Type(own)));
                if code == 14 {
                    self.check_mutable(field)?;
                    let value = self.pop(field.storage.unpacked())?;
                    let index = self.pop(I32)?;
                    let array = self.pop(array)?;
                    let value = self.read(value);
                    let index = self.read(index);
                    let array = self.read(array);
                    self.emit_heap(setters(field.storage).1, array, index, value);
                    return Ok(());
                }
                self.check_packed(field.storage, code != 11)?;
                let index = self.pop(I32)?;
                let array = self.pop(array)?;
                let index = self.read(index);
                let array = self.read(array);
                let (_, op) = getters(field.storage, code == 12);
                let op = base::HEAP + op as usize;
                self.compute(field.storage.unpacked(), op, array, index);
            }
            15 => {
                let array = self.pop(Val::Ref(Ref::null(Heap::Array)))?;
                let slot = self.read(array);
                let op = base::HEAP + HeapOp::ArrayLength as usize;
                self.compute(I32, op, slot, 0);
            }
            16 => {
                let (own, field) = self.array_type()?;
                self.check_mutable(field)?;
                let array = Val::Ref(Ref::null(Heap::Type(own)));
                let first = self.pop_all(&[array, I32, field.storage.unpacked(), I32])?;
                self.emit_heap(HeapOp::ArrayFill, first, 0, 0);
            }
            17 => {
                let (target, to) = self.array_type()?;
                let (source, from) = self.array_type()?;
                self.check_mutable(to)?;
                let fits = match (from.storage, to.storage) {
                    (Storage::Val(from), Storage::Val(to)) => from.is(to),
                    (from, to) => from == to,
                };
                if !fits {
                    return self.reader.fail("array types do not match");
                }
                let target = Val::Ref(Ref::null(Heap::Type(target)));
                let source = Val::Ref(Ref::null(Heap::Type(source)));
                let first = self.pop_all(&[target, I32, source, I32, I32])?;
                self.emit_heap(HeapOp::ArrayCopy, first, 0, 0);
            }
            18 | 19 => {
                let (own, field) = self.array_type()?;
                self.check_mutable(field)?;
                let (op, segment) = if code == 18 {
                    self.check_bytes(field)?;
                    (HeapOp::ArrayInitData, self.read_data()?)
                } else {
                    (HeapOp::ArrayInitElement, self.read_items(field)?)
                };
                let array = Val::Ref(Ref::null(Heap::Type(own)));
                let first = self.pop_all(&[array, I32, I32, I32])?;
                self.emit_heap(op, first, 0, 0);
                self.emit_word(segment.into());
            }
            20..=23 => {
                let wanted = Ref {
                    nullable: code & 1 == 1,
                    heap: self.reader.heap(&self.module.types, 0)?,
                };
                let operand = self.pop(Val::Ref(Ref::null(wanted.heap.top())))?;
                let slot = self.read(operand);
                if code < 22 {
                    let op = base::HEAP + HeapOp::RefTest as usize;
                    self.compute(I32, op, slot, 0);
                    self.emit_word(encode(wanted));
                } else {
                    self.emit_heap(HeapOp::RefCast, slot, 0, 0);
                    self.emit_word(encode(wanted));
                    let place = if slot == operand.slot {
                        Place::Own
                    } else {
                        Place::Local(slot)
                    };
                    self.push_at(Val::Ref(wanted), place);
                }
            }
            24 | 25 => self.jump_on_cast(code == 24)?,
            26 => {
                let own = self.pop(Val::Ref(Ref::EXTERN))?;
                let slot = self.read(own);
                let ty = Ref {
                    nullable: is_nullable(own.ty),
                    heap: Heap::Any,
                };
                let op = base::HEAP + HeapOp::Internal as usize;
                self.compute(Val::Ref(ty), op, slot, 0);
            }
            27 => {
                let own = self.pop(Val::Ref(Ref::null(Heap::Any)))?;
                let ty = Ref {
                    nullable: is_nullable(own.ty),
                    heap: Heap::Extern,
                };
                self.push_at(Val::Ref(ty), own.place);
            }
            28 => {
                let own = self.pop(I32)?;
                let slot = self.read(own);
                let op = base::HEAP + HeapOp::NewSmall as usize;
                self.compute(Val::Ref(Ref::full(Heap::I31)), op, slot, 0);
            }
            29 | 30 => {
                let own = self.pop(Val::Ref(Ref::null(Heap::I31)))?;
                let slot = self.read(own);
                let op = if code == 29 {
                    HeapOp::GetSmallSigned
                } else {
                    HeapOp::GetSmall
                };
                self.compute(I32, base::HEAP + op as usize, slot, 0);
            }
            _ => return self.reader.fail(format!("invalid opcode 0xfb {code:#x}")),
        }
        Ok(())
    }

    /// Fails unless reading a field tells what to do with its sign exactly if it
    /// is a small one.
    fn check_packed(&self, storage: Storage, tells_sign: bool) -> Result<()> {
        if matches!(storage, Storage::Val(_)) == tells_sign {
            return self.reader.fail(if tells_sign {
                "field is not packed"
            } else {
                "field is packed"
            });
        }
        Ok(())
    }

    /// Fails unless the elements of an array can be changed.
    fn check_mutable(&self, field: Field) -> Result<()> {
        if !field.mutable {
            return self.reader.fail("array is immutable");
        }
        Ok(())
    }

    /// Fails unless the elements of an array can be made of bytes.
    fn check_bytes(&self, field: Field) -> Result<()> {
        if field.storage.is_ref() {
            return self.reader.fail("array type is not numeric or vector");
        }
        Ok(())
    }

    /// Reads the number of an element segment that fits an array.
    fn read_items(&mut self, field: Field) -> Result<u32> {
        let (segment, element) = self.read_segment()?;
        if !Val::Ref(element).is(field.storage.unpacked()) {
            return self
                .reader
                .fail("type mismatch: the segment does not fit the array");
        }
        Ok(segment)
    }

    /// Compiles making an array.
    fn new_array(&mut self, code: u32) -> Result<()> {
        const I32: Val = Val::I32;
        let (own, field) = self.array_type()?;
        let element = field.storage.unpacked();
        let mut more = None;
        let op = match code {
            6 => {
                self.pop_all(&[element, I32])?;
                HeapOp::ArrayNew
            }
            7 => {
                if !element.has_default() {
                    return self.reader.fail("the element type has no default value");
                }
                self.pop_all(&[I32])?;
                HeapOp::ArrayDefault
            }
            8 => {
                let count = self.reader.count(MOST_FIXED, "elements")?;
                self.pop_all(&vec![element; count])?;
                more = Some(count as u32);
                HeapOp::ArrayFixed
            }
            9 => {
                self.check_bytes(field)?;
                more = Some(self.read_data()?);
                self.pop_all(&[I32, I32])?;
                HeapOp::ArrayData
            }
            _ => {
                more = Some(self.read_items(field)?);
                self.pop_all(&[I32, I32])?;
                HeapOp::ArrayElement
            }
        };
        let slot = self.push(Val::Ref(Ref::full(Heap::Type(own))));
        self.emit_heap(op, slot, 0, 0);
        self.emit_word(own.bits());
        if let Some(more) = more {
            self.emit_word(more.into());
        }
        Ok(())
    }

    /// Compiles a jump that depends on the type of a reference.
    fn jump_on_cast(&mut self, if_it_is: bool) -> Result<()> {
        let flags = self.reader.byte()?;
        if flags > 3 {
            return self.reader.fail("malformed br_on_cast flags");
        }
        let depth = self.reader.u32()?;
        let target = self.target(depth)?;
        let from = Ref {
            nullable: flags & 1 != 0,
            heap: self.reader.heap(&self.module.types, 0)?,
        };
        let to = Ref {
            nullable: flags & 2 != 0,
            heap: self.reader.heap(&self.module.types, 0)?,
        };
        if !to.is(from) {
            return self
                .reader
                .fail("type mismatch: the target type is no subtype of the source type");
        }
        let rest = Ref {
            nullable: from.nullable && !to.nullable,
            heap: from.heap,
        };
        let (taken, left) = if if_it_is { (to, rest) } else { (rest, to) };
        let operand = self.pop(Val::Ref(from))?;
        let slot = self.read(operand);
        let place = if slot == operand.slot {
            Place::Own
        } else {
            Place::Local(slot)
        };
        self.push_at(Val::Ref(taken), place);
        let count = self.check_label(target, true)?;
        let word = encode(to);
        let test = if if_it_is {
            Test::Is(slot, word)
        } else {
            Test::IsNot(slot, word)
        };
        self.jump_if(test, target, count);
        self.pop_any()?;
        self.push_at(Val::Ref(left), place);
        Ok(())
    }

    /// Compiles an instruction for many bytes or elements at once.
    fn bulk_instruction(&mut self) -> Result<()> {
        const I32: Val = Val::I32;
        let code = self.reader.u32()?;
        match code {
            0..=7 => {
                let from = if code & 2 == 0 { Val::F32 } else { Val::F64 };
                let to = if code < 4 { I32 } else { Val::I64 };
                let value = self.pop(from)?;
                let slot = self.read(value);
                self.compute(to, base::ROUNDING + code as usize, slot, 0);
            }
            8 => {
                let segment = self.read_data()?;
                let (memory, address) = self.read_memory()?;
                let first = self.pop_all(&[address, I32, I32])?;
                self.emit_inner(Op::MemoryInit, first, memory, 0);
                self.emit_word(segment.into());
            }
            9 => {
                let segment = self.read_data()?;
                self.emit_wide(base::INNER + Op::DataDrop as usize, 0, segment);
            }
            10 => {
                let (to, target) = self.read_memory()?;
                let (from, source) = self.read_memory()?;
                let count = if target == Val::I64 { source } else { I32 };
                let first = self.pop_all(&[target, source, count])?;
                self.emit_inner(Op::MemoryCopy, first, to, from);
            }
            11 => {
                let (memory, address) = self.read_memory()?;
                let first = self.pop_all(&[address, I32, address])?;
                self.emit_inner(Op::MemoryFill, first, 0, memory);
            }
            12 => {
                let (segment, own) = self.read_segment()?;
                let (table, address, element) = self.read_table()?;
                if !own.is(element) {
                    return self
                        .reader
                        .fail("type mismatch: the segment does not fit the table");
                }
                let first = self.pop_all(&[address, I32, I32])?;
                self.emit_heap(HeapOp::TableInit, first, table, 0);
                self.emit_word(segment.into());
            }
            13 => {
                let (segment, _) = self.read_segment()?;
                self.emit_wide(base::HEAP + HeapOp::ElementDrop as usize, 0, segment);
            }
            14 => {
                let (to, target, wanted) = self.read_table()?;
                let (from, source, own) = self.read_table()?;
                if !own.is(wanted) {
                    return self
                        .reader
                        .fail("type mismatch: the tables have different elements");
                }
                let count = if target == Val::I64 { source } else { I32 };
                let first = self.pop_all(&[target, source, count])?;
                self.emit_heap(HeapOp::TableCopy, first, to, from);
            }
            15 => {
                let (table, address, element) = self.read_table()?;
                let first = self.pop_all(&[Val::Ref(element), address])?;
                self.emit_heap(HeapOp::TableGrow, first, 0, table);
                self.push(address);
            }
            16 => {
                let (table, address, _) = self.read_table()?;
                let op = base::HEAP + HeapOp::TableSize as usize;
                self.compute(address, op, 0, table);
            }
            17 => {
                let (table, address, element) = self.read_table()?;
                let first = self.pop_all(&[address, Val::Ref(element), address])?;
                self.emit_heap(HeapOp::TableFill, first, 0, table);
            }
            _ => return self.reader.fail(format!("invalid opcode 0xfc {code:#x}")),
        }
        Ok(())
    }

    /// Reads the number of a lane.
    fn lane(&mut self, count: u8) -> Result<u32> {
        let lane = self.reader.byte()?;
        if lane >= count {
            return self.reader.fail("invalid lane index");
        }
        Ok(lane.into())
    }

    /// Compiles an instruction for vectors.
    fn vector_instruction(&mut self) -> Result<()> {
        const V128: Val = Val::V128;
        let code = self.reader.u32()? as usize;
        let form = SIMD.get(code).map_or(Form::Missing, |entry| entry.0);
        let op = base::SIMD + code;
        match form {
            Form::Missing => return self.reader.fail(format!("invalid opcode 0xfd {code:#x}")),
            Form::Load(size) => {
                let target = self.read_target(size)?;
                let short = if code == 0 { base::MEMORY + 23 } else { op };
                self.load(V128, short, op, target)?;
            }
            Form::Store => {
                let target = self.read_target(4)?;
                self.store(V128, 24, target)?;
            }
            Form::Const => {
                let bytes: [u8; 16] = self.reader.array()?;
                let bits = u128::from_le_bytes(bytes);
                let bits = [bits as u64, (bits >> 64) as u64];
                self.compute(V128, base::INNER + Op::ConstPair as usize, 0, 0);
                self.emit_word(bits[0]);
                self.emit_word(bits[1]);
                if self.is_constant {
                    self.simple = Some(Constant::Bits(bits));
                }
            }
            Form::Shuffle => {
                let bytes: [u8; 16] = self.reader.array()?;
                if bytes.iter().any(|lane| *lane >= 32) {
                    return self.reader.fail("invalid lane index");
                }
                let bits = u128::from_le_bytes(bytes);
                self.vectors(op, 2)?;
                self.emit_word(bits as u64);
                self.emit_word((bits >> 64) as u64);
            }
            Form::Splat(ty) => {
                let value = self.pop(ty)?;
                let slot = self.read(value);
                self.compute(V128, op, slot, 0);
            }
            Form::Extract(ty, count) => {
                let lane = self.lane(count)?;
                let vector = self.pop(V128)?;
                let slot = self.read(vector);
                self.compute(ty, op, slot, lane);
            }
            Form::Replace(ty, count) => {
                let lane = self.lane(count)?;
                let value = self.pop(ty)?;
                let vector = self.pop(V128)?;
                let value = self.read(value);
                let vector = self.read(vector);
                self.compute(V128, op, vector, value);
                self.emit_word(lane.into());
            }
            Form::Unary => self.vectors(op, 1)?,
            Form::Binary => self.vectors(op, 2)?,
            Form::Ternary => {
                let last = self.pop(V128)?;
                let last = self.read(last);
                self.vectors(op, 2)?;
                self.emit_word(last.into());
            }
            Form::Shift => {
                let by = self.pop(Val::I32)?;
                let vector = self.pop(V128)?;
                let by = self.read(by);
                let vector = self.read(vector);
                self.compute(V128, op, vector, by);
            }
            Form::Test => {
                let vector = self.pop(V128)?;
                let slot = self.read(vector);
                self.compute(Val::I32, op, slot, 0);
            }
            Form::LoadLane(size) | Form::StoreLane(size) => {
                let target = self.read_target(size)?;
                let lane = self.lane(16 >> size)?;
                let vector = self.pop(V128)?;
                let index = self.pop(target.address)?;
                let vector = self.read(vector);
                let index = self.read(index);
                if matches!(form, Form::LoadLane(_)) {
                    self.compute(V128, op, index, target.memory);
                } else {
                    self.emit(op, 0, index, target.memory);
                }
                self.emit_word(target.offset);
                self.emit_word(u64::from(vector) | u64::from(lane) << 16);
            }
        }
        Ok(())
    }

    /// Compiles an instruction with one or two vectors.
    fn vectors(&mut self, op: usize, count: usize) -> Result<()> {
        let second = if count == 2 {
            let second = self.pop(Val::V128)?;
            self.read(second)
        } else {
            0
        };
        let first = self.pop(Val::V128)?;
        let first = self.read(first);
        self.compute(Val::V128, op, first, second);
        Ok(())
    }

    /// Compiles an instruction for shared memory.
    fn atomic_instruction(&mut self) -> Result<()> {
        let code = self.reader.u32()? as usize;
        if code == 3 {
            if self.reader.byte()? != 0 {
                return self.reader.fail("zero byte expected");
            }
            return Ok(());
        }
        let Some((is_wide, size)) = ATOMICS
            .get(code)
            .filter(|own| own.1.is_some())
            .map(|own| own.0)
        else {
            return self.reader.fail(format!("invalid opcode 0xfe {code:#x}"));
        };
        let align = self.reader.peek() & 0x3f;
        let target = self.read_target(size)?;
        if align != size {
            return self.reader.fail("atomic alignment must be natural");
        }
        let ty = if is_wide { Val::I64 } else { Val::I32 };
        let types: &[Val] = match code {
            0 => &[Val::I32],
            1 => &[Val::I32, Val::I64],
            2 => &[Val::I64, Val::I64],
            0x10..=0x16 => &[],
            0x48.. => &[ty, ty],
            _ => &[ty],
        };
        let mut slots = [0; 2];
        for (at, ty) in types.iter().enumerate().rev() {
            let value = self.pop(*ty)?;
            slots[at] = self.read(value);
        }
        let index = self.pop(target.address)?;
        let index = self.read(index);
        let op = base::ATOMICS + code;
        if matches!(code, 0x17..=0x1d) {
            self.emit(op, self.top, index, target.memory);
        } else {
            let result = if code < 3 { Val::I32 } else { ty };
            self.compute(result, op, index, target.memory);
        }
        self.emit_word(target.offset);
        self.emit_word(u64::from(slots[0]) | u64::from(slots[1]) << 16);
        Ok(())
    }

    /// Returns the finished function.
    fn finish(self) -> Code {
        Code {
            words: self.words.into(),
            catchers: self.catchers.into(),
        }
    }
}

/// The comparisons that can become part of a jump.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Comparison {
    /// Of a number of 32 bits with 0.
    Zero,
    /// Of a number of 64 bits with 0.
    WideZero,
    /// Another one by its number.
    Other(usize),
}

/// What is called.
#[derive(Clone, Copy, Debug)]
enum Call {
    /// A function by its number.
    Known(u32),
    /// An element of a table with indexes of some type.
    Element(u32, Val),
    /// The function an operand refers to.
    Reference,
}

/// Reports whether a reference can be null.
fn is_nullable(ty: Val) -> bool {
    matches!(ty, Val::Ref(Ref { nullable: true, .. }))
}

/// Checks a function and, if wanted, compiles it.
///
/// # Errors
///
/// Fails when it is not valid.
pub(crate) fn function(module: &Module, index: usize, reader: Reader, emits: bool) -> Result<Code> {
    let ty = Some(module.funcs[index]);
    let signature = Signature { ty, one: None };
    let results = &func(&module.funcs[index]).results;
    let mut is_far = false;
    loop {
        let mut compiler = Compiler::new(module, reader, signature, results, emits);
        compiler.is_far = is_far;
        read_locals(&mut compiler)?;
        compiler.push_block(Kind::Func, signature, 0);
        compiler.run()?;
        if !compiler.is_near_broken {
            return Ok(compiler.finish());
        }
        is_far = true;
    }
}

/// Reads the variables of a function.
fn read_locals(compiler: &mut Compiler) -> Result<()> {
    let first = compiler.top;
    let groups = compiler.reader.u32()?;
    for _ in 0..groups {
        let count = compiler.reader.u32()? as usize;
        if compiler.locals.len() + count > MOST_LOCALS {
            return compiler.reader.fail("too many locals");
        }
        let ty = compiler.reader.val(&compiler.module.types, 0)?;
        for _ in 0..count {
            compiler.add_local(ty, false);
        }
    }
    compiler.grow(compiler.top);
    if compiler.top > first {
        let op = base::INNER + Op::Zero as usize;
        compiler.emit_wide(op, first, compiler.top - first);
    }
    Ok(())
}

/// Reads and checks a constant expression.
///
/// # Errors
///
/// Fails when it is not valid or has another type.
pub(crate) fn constant(module: &mut Module, reader: &mut Reader, ty: Val) -> Result<Constant> {
    let results = [ty];
    let signature = Signature {
        ty: None,
        one: Some(ty),
    };
    let mut compiler = Compiler::new(module, *reader, signature, &results, true);
    compiler.is_constant = true;
    compiler.push_block(Kind::Func, signature, 0);
    compiler.run()?;
    reader.at = compiler.reader.at;
    let referred = std::mem::take(&mut compiler.referred);
    let constant = match compiler.simple.take() {
        Some(simple) => simple,
        None => Constant::Code(Box::new(compiler.finish())),
    };
    module.declared.extend(referred);
    Ok(constant)
}
