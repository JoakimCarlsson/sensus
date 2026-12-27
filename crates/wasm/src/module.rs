//! Modules: decoding their binary form.

use crate::compile::{self, Code};
use crate::read::{Error, Reader, Result};
use crate::strings::{self, Builtin};
use crate::types::{self, Definition, Field, Func, Heap, Ref, Shape, Type, TypeRef, Val};
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, PoisonError};

/// The largest module in bytes.
const LARGEST: usize = 1 << 30;
/// The most types, functions, imports, exports, variables and tags.
const MOST: usize = 1_000_000;
/// The most tables and data segments.
const MOST_SEGMENTS: usize = 100_000;
/// The most element segments and elements of one.
const MOST_ELEMENTS: usize = 10_000_000;
/// The most memories.
const MOST_MEMORIES: usize = 100;
/// The most parameters, and the most results.
const MOST_PARAMS: usize = 1000;
/// The most fields of a structure.
const MOST_FIELDS: usize = 10_000;
/// The largest function in bytes.
const LARGEST_BODY: usize = 7_654_321;
/// The most types a type extends in a row.
const DEEPEST: usize = 63;

/// The limits of a memory or table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// The size at the start.
    pub min: u64,
    /// The largest size.
    pub max: Option<u64>,
    /// Whether addresses have 64 bits.
    pub is_wide: bool,
}

impl Limits {
    /// Returns the type of an address.
    pub fn address(self) -> Val {
        if self.is_wide { Val::I64 } else { Val::I32 }
    }
}

/// The type of a memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemoryType {
    /// The number of pages.
    pub limits: Limits,
    /// Whether several threads may use it.
    pub is_shared: bool,
}

/// The type of a table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TableType {
    /// The number of elements.
    pub limits: Limits,
    /// The type of the elements.
    pub element: Ref,
}

/// The type of a global variable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GlobalType {
    /// The type of the value.
    pub val: Val,
    /// Whether it can be changed.
    pub mutable: bool,
}

/// What an import has to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum External {
    /// A function.
    Func(TypeRef),
    /// A table.
    Table(TableType),
    /// A memory.
    Memory(MemoryType),
    /// A global variable.
    Global(GlobalType),
    /// A tag.
    Tag(TypeRef),
}

/// Something a module needs.
#[derive(Clone, Debug)]
pub struct Import {
    /// The name of the module it comes from.
    pub module: Box<str>,
    /// Its name there.
    pub name: Box<str>,
    /// What it has to be.
    pub kind: External,
    /// What stands for it if the engine provides it.
    pub own: Option<Builtin>,
}

/// The kinds of things a module exports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(missing_docs)]
pub enum Kind {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}

/// Something a module gives to others.
#[derive(Clone, Debug)]
pub struct Export {
    /// Its name.
    pub name: Box<str>,
    /// What it is.
    pub kind: Kind,
    /// Its number.
    pub index: u32,
}

/// An expression whose value is known once the imports are.
#[derive(Debug)]
pub enum Constant {
    /// A value.
    Bits([u64; 2]),
    /// A reference to a function.
    Func(u32),
    /// The value of a global variable.
    Global(u32),
    /// Anything else, as a function without parameters.
    Code(Box<Code>),
}

/// Where an element segment goes.
#[derive(Debug)]
pub enum Mode {
    /// It is used by instructions.
    Passive,
    /// It only tells which functions are referred to.
    Declared,
    /// It goes to a table from a place on.
    Active(u32, Constant),
}

/// The content of an element segment.
#[derive(Debug)]
pub enum Items {
    /// References to functions.
    Funcs(Vec<u32>),
    /// Any references.
    Constants(Vec<Constant>),
}

impl Items {
    /// Returns the number of elements.
    pub fn len(&self) -> usize {
        match self {
            Items::Funcs(list) => list.len(),
            Items::Constants(list) => list.len(),
        }
    }

    /// Reports whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// An element segment.
#[derive(Debug)]
pub struct Element {
    /// Where it goes.
    pub mode: Mode,
    /// The type of the elements.
    pub val: Ref,
    /// The elements.
    pub items: Items,
}

/// A data segment.
#[derive(Debug)]
pub struct Data {
    /// The memory it goes to and from which place on, if it does.
    pub target: Option<(u32, Constant)>,
    /// Its bytes.
    pub range: Range<usize>,
}

/// What the program that compiles a module wants the engine to provide.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Whether there are functions for strings.
    pub strings: bool,
    /// The name of the module whose variables are strings with their names.
    pub constants: Option<String>,
}

/// A valid module.
#[derive(Default)]
pub struct Module {
    /// Its binary form.
    pub bytes: Box<[u8]>,
    /// What the engine provides.
    pub options: Options,
    /// The types.
    pub types: Vec<TypeRef>,
    /// What it needs.
    pub imports: Vec<Import>,
    /// The types of all functions, those imported first.
    pub funcs: Vec<TypeRef>,
    /// The number of functions that are imported.
    pub imported_funcs: usize,
    /// All tables, those imported first.
    pub tables: Vec<TableType>,
    /// The first elements of the tables it makes, unless they are null.
    pub table_values: Vec<Option<Constant>>,
    /// All memories, those imported first.
    pub memories: Vec<MemoryType>,
    /// All global variables, those imported first.
    pub globals: Vec<GlobalType>,
    /// The first values of the variables it makes.
    pub global_values: Vec<Constant>,
    /// The types of all tags, those imported first.
    pub tags: Vec<TypeRef>,
    /// What it gives to others.
    pub exports: Vec<Export>,
    /// The function that runs first.
    pub start: Option<u32>,
    /// The element segments.
    pub elements: Vec<Element>,
    /// The data segments.
    pub datas: Vec<Data>,
    /// The number of data segments as told before the code.
    pub data_count: Option<u32>,
    /// The functions it makes, as bytes.
    pub bodies: Vec<Range<usize>>,
    /// The names and bytes of sections with other content.
    pub customs: Vec<(Box<str>, Range<usize>)>,
    /// The functions that code may refer to.
    pub declared: HashSet<u32>,
    /// The compiled functions. Those that never ran are null.
    pub codes: Box<[AtomicPtr<u64>]>,
    /// The compiled functions by address.
    compiled: Mutex<BTreeMap<usize, Box<Code>>>,
}

impl std::fmt::Debug for Module {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Module of {} bytes", self.bytes.len())
    }
}

impl Module {
    /// Decodes and checks a module.
    ///
    /// # Errors
    ///
    /// Fails when it is not valid.
    pub fn new(bytes: Vec<u8>, options: Options) -> Result<Module> {
        let bytes = bytes.into_boxed_slice();
        let mut module = Module {
            options,
            ..Module::default()
        };
        let mut reader = Reader::new(&bytes, 0, bytes.len());
        module.read(&mut reader)?;
        let count = module.bodies.len();
        module.codes = (0..count).map(|_| AtomicPtr::default()).collect();
        module.bytes = bytes;
        Ok(module)
    }

    /// Returns the type of a function of the module.
    pub fn func_type(&self, index: u32) -> &Func {
        func(&self.funcs[index as usize])
    }

    /// Compiles a function the module makes, by its place among those.
    ///
    /// # Errors
    ///
    /// Fails when it is larger than the engine supports.
    pub fn compile(&self, index: usize) -> Result<*const u64> {
        let known = self.codes[index].load(Ordering::Acquire);
        if !known.is_null() {
            return Ok(known);
        }
        let range = self.bodies[index].clone();
        let reader = Reader::new(&self.bytes, range.start, range.end);
        let code = compile::function(self, self.imported_funcs + index, reader, true)?;
        let mut compiled = self.compiled.lock().unwrap_or_else(PoisonError::into_inner);
        let known = self.codes[index].load(Ordering::Acquire);
        if !known.is_null() {
            return Ok(known);
        }
        let start = code.words.as_ptr();
        self.codes[index].store(start.cast_mut(), Ordering::Release);
        compiled.insert(start as usize, Box::new(code));
        Ok(start)
    }

    /// Finds the compiled function an instruction belongs to and calls a
    /// function with it.
    pub fn with_code<R>(&self, place: usize, body: impl FnOnce(&Code) -> R) -> Option<R> {
        let compiled = self.compiled.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, code) = compiled.range(..=place).next_back()?;
        let end = code.words.as_ptr_range().end as usize;
        (place < end).then(|| body(code))
    }

    /// Reads all sections.
    fn read(&mut self, reader: &mut Reader) -> Result<()> {
        if reader.bytes.len() > LARGEST {
            return reader.fail("the module is too large");
        }
        if reader.bytes.is_empty() {
            return reader.fail("BufferSource argument is empty");
        }
        if reader.bytes.get(..4) != Some(b"\0asm") {
            return reader.fail("expected magic word 00 61 73 6d");
        }
        reader.at = 4;
        if reader.bytes.get(4..8) != Some(&[1, 0, 0, 0]) {
            return reader.fail("expected version 01 00 00 00");
        }
        reader.at = 8;
        let mut last = 0;
        let mut func_types = Vec::new();
        while !reader.is_done() {
            let id = reader.byte()?;
            let size = reader.u32()? as usize;
            if size > reader.end - reader.at {
                return reader.fail("section out of bounds");
            }
            let mut inner = Reader::new(reader.bytes, reader.at, reader.at + size);
            reader.at += size;
            if id == 0 {
                let name = inner.text()?;
                self.customs.push((name.into(), inner.at..inner.end));
                continue;
            }
            const ORDER: [u8; 13] = [1, 2, 3, 4, 5, 13, 6, 7, 8, 9, 12, 10, 11];
            let Some(place) = ORDER.iter().position(|other| *other == id) else {
                return inner.fail(format!("malformed section id {id}"));
            };
            if place < last {
                return inner.fail("unexpected section");
            }
            last = place + 1;
            let from = &mut inner;
            match id {
                1 => self.read_types(from)?,
                2 => self.read_imports(from)?,
                3 => {
                    for _ in 0..from.count(MOST, "functions")? {
                        let own = self.func_type_at(from)?;
                        func_types.push(own);
                    }
                    self.imported_funcs = self.funcs.len();
                    self.funcs.extend(&func_types);
                }
                4 => self.read_tables(from)?,
                5 => {
                    for _ in 0..from.count(MOST_MEMORIES, "memories")? {
                        let memory = read_memory(from)?;
                        self.memories.push(memory);
                    }
                }
                6 => self.read_globals(from)?,
                7 => self.read_exports(from)?,
                8 => {
                    let index = self.func_index(from)?;
                    let own = self.func_type(index);
                    if !own.params.is_empty() || !own.results.is_empty() {
                        return from.fail("the start function must have no parameters or results");
                    }
                    self.start = Some(index);
                }
                9 => {
                    for _ in 0..from.count(MOST_ELEMENTS, "element segments")? {
                        let element = self.read_element(from)?;
                        self.elements.push(element);
                    }
                }
                10 => self.read_bodies(from, func_types.len())?,
                11 => self.read_datas(from)?,
                12 => self.data_count = Some(from.u32()?),
                _ => {
                    for _ in 0..from.count(MOST, "tags")? {
                        let own = self.read_tag(from)?;
                        self.tags.push(own);
                    }
                }
            }
            if !inner.is_done() {
                return inner.fail("section size mismatch");
            }
        }
        if self.memories.len() > MOST_MEMORIES {
            return reader.fail("too many memories");
        }
        if func_types.is_empty() {
            self.imported_funcs = self.funcs.len();
        }
        if self.bodies.len() != func_types.len() {
            return reader.fail("function and code section have inconsistent lengths");
        }
        if self
            .data_count
            .is_some_and(|count| count as usize != self.datas.len())
        {
            return reader.fail("data count and data section have inconsistent lengths");
        }
        Ok(())
    }

    /// Reads the types.
    fn read_types(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(MOST, "types")? {
            let count = if reader.peek() == 0x4e {
                reader.at += 1;
                reader.count(MOST, "types")?
            } else {
                1
            };
            if self.types.len() + count > MOST {
                return reader.fail("too many types");
            }
            let mut group = Vec::with_capacity(count.min(1024));
            for at in 0..count {
                let own = self.read_type(reader, at as u32, count as u32)?;
                group.push(own);
            }
            match types::define(group) {
                Ok(types) => self.types.extend(types),
                Err(at) => {
                    let at = self.types.len() + at;
                    return reader.fail(format!("sub type {at} does not match super type"));
                }
            }
            let is_deep = |own: &TypeRef| own.parents.len() > DEEPEST;
            if self.types[self.types.len() - count..].iter().any(is_deep) {
                return reader.fail("subtyping depth is greater than allowed");
            }
        }
        Ok(())
    }

    /// Reads a type, which is one of a group.
    fn read_type(&self, reader: &mut Reader, at: u32, count: u32) -> Result<Definition> {
        let types = &self.types;
        let mut is_final = true;
        let mut parent = None;
        if matches!(reader.peek(), 0x50 | 0x4f) {
            is_final = reader.byte()? == 0x4f;
            if reader.count(1, "super types")? == 1 {
                let index = reader.u32()? as usize;
                parent = match types.get(index) {
                    Some(own) => Some(Heap::Type(*own)),
                    None if index - types.len() < at as usize => {
                        Some(Heap::Rec((index - types.len()) as u32))
                    }
                    None => return reader.fail(format!("unknown type {index}")),
                };
            }
        }
        let shape = match reader.byte()? {
            0x60 => {
                let mut lists = [Box::default(), Box::default()];
                for list in &mut lists {
                    let length = reader.count(MOST_PARAMS, "values")?;
                    *list = (0..length)
                        .map(|_| reader.val(types, count))
                        .collect::<Result<_>>()?;
                }
                let [params, results] = lists;
                Shape::Func(Func { params, results })
            }
            0x5f => {
                let length = reader.count(MOST_FIELDS, "fields")?;
                let fields = (0..length).map(|_| read_field(reader, types, count));
                Shape::Struct(fields.collect::<Result<_>>()?)
            }
            0x5e => Shape::Array(read_field(reader, types, count)?),
            code => {
                reader.at -= 1;
                return reader.fail(format!("malformed type {code:#x}"));
            }
        };
        Ok(Definition {
            is_final,
            parent,
            shape,
        })
    }

    /// Reads the number of a function type.
    fn func_type_at(&self, reader: &mut Reader) -> Result<TypeRef> {
        let index = reader.u32()? as usize;
        match self.types.get(index) {
            Some(own) if own.as_func().is_some() => Ok(*own),
            Some(_) => reader.fail(format!("type {index} is not a function type")),
            None => reader.fail(format!("unknown type {index}")),
        }
    }

    /// Reads the number of a function.
    fn func_index(&self, reader: &mut Reader) -> Result<u32> {
        let index = reader.u32()?;
        if index as usize >= self.funcs.len() {
            return reader.fail(format!("unknown function {index}"));
        }
        Ok(index)
    }

    /// Reads a tag.
    fn read_tag(&self, reader: &mut Reader) -> Result<TypeRef> {
        if reader.byte()? != 0 {
            return reader.fail("malformed tag attribute");
        }
        let own = self.func_type_at(reader)?;
        if !func(&own).results.is_empty() {
            return reader.fail("non-empty tag result type");
        }
        Ok(own)
    }

    /// Reads the type of a table.
    fn read_table(&self, reader: &mut Reader) -> Result<TableType> {
        let element = reader.reference(&self.types)?;
        let flags = reader.byte()?;
        if flags & !5 != 0 {
            return reader.fail("malformed limits flags");
        }
        let limits = read_limits(reader, flags)?;
        if limits.max.is_some_and(|max| max < limits.min) {
            return reader.fail("size minimum must not be greater than maximum");
        }
        if limits.min > MOST_ELEMENTS as u64 {
            return reader.fail("initial table size is larger than allowed");
        }
        Ok(TableType { limits, element })
    }

    /// Reads the imports.
    fn read_imports(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(MOST, "imports")? {
            let module = reader.text()?;
            let name = reader.text()?;
            let kind = match reader.byte()? {
                0 => External::Func(self.func_type_at(reader)?),
                1 => External::Table(self.read_table(reader)?),
                2 => External::Memory(read_memory(reader)?),
                3 => External::Global(self.read_global(reader)?),
                4 => External::Tag(self.read_tag(reader)?),
                _ => return reader.fail("malformed import kind"),
            };
            let own = strings::find(&self.options, module, name, &kind).or_else(|message| {
                reader.fail(format!("import \"{module}\" \"{name}\" {message}"))
            })?;
            match kind {
                External::Func(own) => self.funcs.push(own),
                External::Table(own) => self.tables.push(own),
                External::Memory(own) => self.memories.push(own),
                External::Global(own) => self.globals.push(own),
                External::Tag(own) => self.tags.push(own),
            }
            self.imports.push(Import {
                module: module.into(),
                name: name.into(),
                kind,
                own,
            });
        }
        Ok(())
    }

    /// Reads the tables.
    fn read_tables(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(MOST_SEGMENTS, "tables")? {
            let has_value = reader.peek() == 0x40;
            if has_value {
                reader.at += 1;
                if reader.byte()? != 0 {
                    return reader.fail("malformed table");
                }
            }
            let table = self.read_table(reader)?;
            if !has_value && !table.element.nullable {
                return reader.fail("type mismatch: a table of non-null references needs a value");
            }
            let value = has_value
                .then(|| compile::constant(self, reader, Val::Ref(table.element)))
                .transpose()?;
            self.tables.push(table);
            self.table_values.push(value);
        }
        Ok(())
    }

    /// Reads the type of a global variable.
    fn read_global(&self, reader: &mut Reader) -> Result<GlobalType> {
        Ok(GlobalType {
            val: reader.val(&self.types, 0)?,
            mutable: reader.mutable()?,
        })
    }

    /// Reads the global variables.
    fn read_globals(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(MOST, "globals")? {
            let global = self.read_global(reader)?;
            let value = compile::constant(self, reader, global.val)?;
            self.globals.push(global);
            self.global_values.push(value);
        }
        Ok(())
    }

    /// Reads the exports.
    fn read_exports(&mut self, reader: &mut Reader) -> Result<()> {
        let mut names = HashSet::new();
        for _ in 0..reader.count(MOST, "exports")? {
            let name = reader.text()?;
            let code = reader.byte()?;
            let index = reader.u32()?;
            let (kind, count, what) = match code {
                0 => (Kind::Func, self.funcs.len(), "function"),
                1 => (Kind::Table, self.tables.len(), "table"),
                2 => (Kind::Memory, self.memories.len(), "memory"),
                3 => (Kind::Global, self.globals.len(), "global"),
                4 => (Kind::Tag, self.tags.len(), "tag"),
                _ => return reader.fail("malformed export kind"),
            };
            if index as usize >= count {
                return reader.fail(format!("unknown {what} {index}"));
            }
            if kind == Kind::Func {
                self.declared.insert(index);
            }
            if !names.insert(name) {
                return reader.fail(format!("Duplicate export name '{name}'"));
            }
            self.exports.push(Export {
                name: name.into(),
                kind,
                index,
            });
        }
        Ok(())
    }

    /// Reads an element segment.
    fn read_element(&mut self, reader: &mut Reader) -> Result<Element> {
        let flags = reader.u32()?;
        if flags > 7 {
            return reader.fail("malformed elements segment kind");
        }
        let has_place = flags & 1 == 0;
        let table = if has_place && flags & 2 != 0 {
            reader.u32()?
        } else {
            0
        };
        let mode = if has_place {
            let Some(own) = self.tables.get(table as usize) else {
                return reader.fail(format!("unknown table {table}"));
            };
            let place = own.limits.address();
            Mode::Active(table, compile::constant(self, reader, place)?)
        } else if flags & 2 != 0 {
            Mode::Declared
        } else {
            Mode::Passive
        };
        let mut val = if flags & 4 == 0 {
            Ref::full(Heap::Func)
        } else {
            Ref::FUNC
        };
        if flags & 3 != 0 {
            if flags & 4 != 0 {
                val = reader.reference(&self.types)?;
            } else if reader.byte()? != 0 {
                return reader.fail("malformed element kind");
            }
        }
        let count = reader.count(MOST_ELEMENTS, "elements")?;
        let items = if flags & 4 == 0 {
            let mut list = Vec::with_capacity(count.min(reader.end - reader.at));
            for _ in 0..count {
                let index = self.func_index(reader)?;
                self.declared.insert(index);
                list.push(index);
            }
            Items::Funcs(list)
        } else {
            let mut list = Vec::with_capacity(count.min(reader.end - reader.at));
            for _ in 0..count {
                list.push(compile::constant(self, reader, Val::Ref(val))?);
            }
            Items::Constants(list)
        };
        if let Mode::Active(table, _) = mode
            && !val.is(self.tables[table as usize].element)
        {
            return reader.fail("type mismatch: the elements do not fit the table");
        }
        Ok(Element { mode, val, items })
    }

    /// Reads and checks the functions.
    fn read_bodies(&mut self, reader: &mut Reader, wanted: usize) -> Result<()> {
        let count = reader.count(MOST, "functions")?;
        if count != wanted {
            return reader.fail("function and code section have inconsistent lengths");
        }
        for at in 0..count {
            let size = reader.count(LARGEST_BODY, "bytes of a function")?;
            if size > reader.end - reader.at {
                return reader.fail("unexpected end of a function");
            }
            let range = reader.at..reader.at + size;
            let body = Reader::new(reader.bytes, range.start, range.end);
            compile::function(self, self.imported_funcs + at, body, false)?;
            self.bodies.push(range);
            reader.at += size;
        }
        Ok(())
    }

    /// Reads the data segments.
    fn read_datas(&mut self, reader: &mut Reader) -> Result<()> {
        for _ in 0..reader.count(MOST_SEGMENTS, "data segments")? {
            let flags = reader.u32()?;
            let target = match flags {
                0 | 2 => {
                    let memory = if flags == 2 { reader.u32()? } else { 0 };
                    let Some(own) = self.memories.get(memory as usize) else {
                        return reader.fail(format!("unknown memory {memory}"));
                    };
                    let place = own.limits.address();
                    Some((memory, compile::constant(self, reader, place)?))
                }
                1 => None,
                _ => return reader.fail("malformed data segment kind"),
            };
            let size = reader.u32()? as usize;
            let start = reader.at;
            reader.take(size)?;
            self.datas.push(Data {
                target,
                range: start..start + size,
            });
        }
        Ok(())
    }
}

/// Returns what a type known to be that of a function defines.
pub fn func(own: &Type) -> &Func {
    match &own.shape {
        Shape::Func(own) => own,
        _ => unreachable!("was checked to be a function"),
    }
}

/// Reads a field.
fn read_field(reader: &mut Reader, types: &[TypeRef], open: u32) -> Result<Field> {
    Ok(Field {
        storage: reader.storage(types, open)?,
        mutable: reader.mutable()?,
    })
}

/// Reads the limits behind their flags.
fn read_limits(reader: &mut Reader, flags: u8) -> Result<Limits> {
    let is_wide = flags & 4 != 0;
    let mut number = || {
        if is_wide {
            reader.u64()
        } else {
            reader.u32().map(u64::from)
        }
    };
    let min = number()?;
    let max = if flags & 1 != 0 {
        Some(number()?)
    } else {
        None
    };
    Ok(Limits { min, max, is_wide })
}

/// Reads the type of a memory.
fn read_memory(reader: &mut Reader) -> Result<MemoryType> {
    let flags = reader.byte()?;
    if flags > 7 {
        return reader.fail("malformed limits flags");
    }
    let limits = read_limits(reader, flags)?;
    let most = if limits.is_wide { 1 << 48 } else { 1 << 16 };
    if limits.min > most || limits.max.is_some_and(|max| max > most) {
        return reader.fail("memory size must be at most the address space");
    }
    if limits.max.is_some_and(|max| max < limits.min) {
        return reader.fail("size minimum must not be greater than maximum");
    }
    let is_shared = flags & 2 != 0;
    if is_shared && limits.max.is_none() {
        return reader.fail("shared memory must have maximum");
    }
    Ok(MemoryType { limits, is_shared })
}

/// Reports an error as the message of an exception.
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} @+{}", self.message, self.place)
    }
}
