//! Types of values, functions and heap objects.
//!
//! Types of different modules are the same if they are defined the same way.
//! They are therefore kept once for the whole process and compared by address.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::{Mutex, PoisonError};

/// What a reference can point to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Heap {
    /// Any function.
    Func,
    /// No function.
    NoFunc,
    /// Any value of the host.
    Extern,
    /// No value of the host.
    NoExtern,
    /// Any value inside.
    Any,
    /// Any value that can be compared.
    Eq,
    /// A number of 31 bits.
    I31,
    /// Any structure.
    Struct,
    /// Any array.
    Array,
    /// Nothing inside.
    None,
    /// Any exception.
    Exn,
    /// No exception.
    NoExn,
    /// Nothing at all, which fits everything: what a reference in code that never
    /// runs points to.
    Never,
    /// A defined type.
    Type(TypeRef),
    /// A type of the group that is just being defined, by its place there.
    Rec(u32),
}

/// The type of a reference.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Ref {
    /// Whether it can be null.
    pub nullable: bool,
    /// What it can point to.
    pub heap: Heap,
}

impl Ref {
    /// `funcref`
    pub const FUNC: Ref = Ref::null(Heap::Func);
    /// `externref`
    pub const EXTERN: Ref = Ref::null(Heap::Extern);

    /// Returns the type of a reference that can be null.
    pub const fn null(heap: Heap) -> Ref {
        Ref {
            nullable: true,
            heap,
        }
    }

    /// Returns the type of a reference that is never null.
    pub const fn full(heap: Heap) -> Ref {
        Ref {
            nullable: false,
            heap,
        }
    }

    /// Reports whether every reference of this type also has another one.
    pub fn is(self, other: Ref) -> bool {
        (!self.nullable || other.nullable) && self.heap.is(other.heap)
    }
}

/// The type of a value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Val {
    /// `i32`
    I32,
    /// `i64`
    I64,
    /// `f32`
    F32,
    /// `f64`
    F64,
    /// `v128`
    V128,
    /// A reference.
    Ref(Ref),
    /// Any type: that of a value in code that never runs.
    Bottom,
}

impl Val {
    /// Returns the number of slots a value takes.
    #[inline]
    pub fn width(self) -> u32 {
        1 + u32::from(self == Val::V128)
    }

    /// Reports whether every value of this type also has another one.
    pub fn is(self, other: Val) -> bool {
        match (self, other) {
            (Val::Ref(own), Val::Ref(other)) => own.is(other),
            (Val::Bottom, _) => true,
            _ => self == other,
        }
    }

    /// Reports whether variables of the type have a value at the start.
    pub fn has_default(self) -> bool {
        !matches!(
            self,
            Val::Ref(Ref {
                nullable: false,
                ..
            })
        )
    }
}

impl fmt::Display for Val {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Val::I32 => "i32",
            Val::I64 => "i64",
            Val::F32 => "f32",
            Val::F64 => "f64",
            Val::V128 => "v128",
            Val::Bottom => "<bot>",
            Val::Ref(own) => {
                let nullable = own.nullable;
                let name = match own.heap {
                    Heap::Func => "func",
                    Heap::NoFunc => "nofunc",
                    Heap::Extern => "extern",
                    Heap::NoExtern => "noextern",
                    Heap::Any => "any",
                    Heap::Eq => "eq",
                    Heap::I31 => "i31",
                    Heap::Struct => "struct",
                    Heap::Array => "array",
                    Heap::None => "none",
                    Heap::Exn => "exn",
                    Heap::NoExn => "noexn",
                    Heap::Never => "<bot>",
                    Heap::Type(own) => {
                        let null = if nullable { "null " } else { "" };
                        return write!(f, "(ref {null}{})", own.id);
                    }
                    Heap::Rec(at) => return write!(f, "(rec {at})"),
                };
                return if nullable {
                    write!(f, "{name}ref")
                } else {
                    write!(f, "(ref {name})")
                };
            }
        };
        f.write_str(name)
    }
}

impl Heap {
    /// Returns the type all of the same family have.
    pub fn top(self) -> Heap {
        match self {
            Heap::Func | Heap::NoFunc => Heap::Func,
            Heap::Extern | Heap::NoExtern => Heap::Extern,
            Heap::Exn | Heap::NoExn => Heap::Exn,
            Heap::Type(own) if matches!(own.shape, Shape::Func(_)) => Heap::Func,
            _ => Heap::Any,
        }
    }

    /// Returns the type nothing of the same family has.
    pub fn bottom(self) -> Heap {
        match self.top() {
            Heap::Func => Heap::NoFunc,
            Heap::Extern => Heap::NoExtern,
            Heap::Exn => Heap::NoExn,
            _ => Heap::None,
        }
    }

    /// Reports whether everything of this type also has another one.
    pub fn is(self, other: Heap) -> bool {
        if self == other {
            return true;
        }
        match (self, other) {
            (Heap::Never, _) => true,
            (Heap::Type(own), Heap::Type(other)) => own.is(other),
            (Heap::NoFunc | Heap::NoExtern | Heap::NoExn | Heap::None, _) => {
                self.top() == other.top()
            }
            (Heap::I31 | Heap::Struct | Heap::Array, Heap::Eq) => true,
            (Heap::Eq | Heap::I31 | Heap::Struct | Heap::Array, Heap::Any) => true,
            (Heap::Type(own), _) => match &own.shape {
                Shape::Func(_) => other == Heap::Func,
                Shape::Struct(_) => matches!(other, Heap::Struct | Heap::Eq | Heap::Any),
                Shape::Array(_) => matches!(other, Heap::Array | Heap::Eq | Heap::Any),
            },
            _ => false,
        }
    }
}

/// How a field is stored.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Storage {
    /// As it is.
    Val(Val),
    /// As a byte.
    I8,
    /// As two bytes.
    I16,
}

impl Storage {
    /// Returns the type of the field once it is read.
    pub fn unpacked(self) -> Val {
        match self {
            Storage::Val(own) => own,
            _ => Val::I32,
        }
    }

    /// Returns the number of bytes in an array.
    pub fn size(self) -> usize {
        match self {
            Storage::I8 => 1,
            Storage::I16 => 2,
            Storage::Val(Val::I32 | Val::F32) => 4,
            Storage::Val(Val::V128) => 16,
            Storage::Val(_) => 8,
        }
    }

    /// Reports whether it holds a reference.
    pub fn is_ref(self) -> bool {
        matches!(self, Storage::Val(Val::Ref(_)))
    }

    /// Reports whether every field stored like this fits another one.
    fn is(self, other: Storage) -> bool {
        match (self, other) {
            (Storage::Val(own), Storage::Val(other)) => own.is(other),
            _ => self == other,
        }
    }
}

/// A field of a structure or the elements of an array.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Field {
    /// How it is stored.
    pub storage: Storage,
    /// Whether it can be changed.
    pub mutable: bool,
}

impl Field {
    /// Reports whether a field can stand for another one.
    fn is(self, other: Field) -> bool {
        self.mutable == other.mutable
            && if self.mutable {
                self.storage == other.storage
            } else {
                self.storage.is(other.storage)
            }
    }
}

/// The type of a function.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Func {
    /// The types of the parameters.
    pub params: Box<[Val]>,
    /// The types of the results.
    pub results: Box<[Val]>,
}

impl Func {
    /// Returns the number of slots values take.
    pub fn slots(list: &[Val]) -> u32 {
        list.iter().map(|own| own.width()).sum()
    }
}

/// What a type defines.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Shape {
    /// A function.
    Func(Func),
    /// A structure.
    Struct(Box<[Field]>),
    /// An array.
    Array(Field),
}

/// A type as a module defines it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Definition {
    /// Whether no type can extend it.
    pub is_final: bool,
    /// The type it extends.
    pub parent: Option<Heap>,
    /// What it defines.
    pub shape: Shape,
}

/// A defined type.
#[derive(Debug)]
pub struct Type {
    /// A number of its own.
    pub id: u32,
    /// Whether no type can extend it.
    pub is_final: bool,
    /// The types it extends, the most general one first.
    pub parents: Box<[TypeRef]>,
    /// What it defines.
    pub shape: Shape,
    /// Where the fields of a structure are, in units of 4 bytes.
    pub places: Box<[u32]>,
    /// Where those are that hold references.
    pub refs: Box<[u32]>,
    /// The number of bytes the fields of a structure take.
    pub size: usize,
}

/// The address of a type, which is never freed.
#[derive(Clone, Copy)]
pub struct TypeRef(NonNull<Type>);

unsafe impl Send for TypeRef {}
unsafe impl Sync for TypeRef {}

impl Deref for TypeRef {
    type Target = Type;

    #[inline(always)]
    fn deref(&self) -> &Type {
        unsafe { self.0.as_ref() }
    }
}

impl PartialEq for TypeRef {
    #[inline(always)]
    fn eq(&self, other: &TypeRef) -> bool {
        self.0 == other.0
    }
}

impl Eq for TypeRef {}

impl Hash for TypeRef {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl fmt::Debug for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "type {}", self.id)
    }
}

impl TypeRef {
    /// Returns the address as a number.
    #[inline(always)]
    pub fn bits(self) -> u64 {
        self.0.as_ptr() as u64
    }

    /// Undoes [`TypeRef::bits`].
    ///
    /// # Safety
    ///
    /// The number must come from there.
    #[inline(always)]
    pub unsafe fn from_bits(bits: u64) -> TypeRef {
        TypeRef(unsafe { NonNull::new_unchecked(bits as *mut Type) })
    }

    /// Reports whether a type is another one or extends it.
    #[inline]
    pub fn is(self, other: TypeRef) -> bool {
        self == other || self.parents.get(other.parents.len()) == Some(&other)
    }

    /// Returns the type of a function.
    #[inline]
    pub fn as_func(&self) -> Option<&Func> {
        match &self.shape {
            Shape::Func(own) => Some(own),
            _ => None,
        }
    }
}

/// All types that were defined, by their groups.
static KNOWN: Mutex<Option<HashMap<Vec<Definition>, Vec<TypeRef>>>> = Mutex::new(None);

/// Puts the types of a group into a heap type.
fn close_heap(heap: Heap, group: &[TypeRef]) -> Heap {
    match heap {
        Heap::Rec(at) => Heap::Type(group[at as usize]),
        _ => heap,
    }
}

/// Puts the types of a group into the type of a value.
fn close(own: Val, group: &[TypeRef]) -> Val {
    match own {
        Val::Ref(own) => Val::Ref(Ref {
            nullable: own.nullable,
            heap: close_heap(own.heap, group),
        }),
        _ => own,
    }
}

/// Puts the types of a group into a field.
fn close_field(field: Field, group: &[TypeRef]) -> Field {
    match field.storage {
        Storage::Val(own) => Field {
            storage: Storage::Val(close(own, group)),
            ..field
        },
        _ => field,
    }
}

/// Reports whether a type may extend another one.
fn may_extend(own: &Shape, parent: &Shape) -> bool {
    match (own, parent) {
        (Shape::Func(own), Shape::Func(parent)) => {
            let fits = |own: &[Val], other: &[Val]| {
                own.len() == other.len() && own.iter().zip(other).all(|(own, other)| own.is(*other))
            };
            fits(&parent.params, &own.params) && fits(&own.results, &parent.results)
        }
        (Shape::Struct(own), Shape::Struct(parent)) => {
            own.len() >= parent.len() && own.iter().zip(parent).all(|(own, other)| own.is(*other))
        }
        (Shape::Array(own), Shape::Array(parent)) => own.is(*parent),
        _ => false,
    }
}

/// Returns the types a group defines. Groups defined the same way give the
/// same types.
///
/// # Errors
///
/// Fails with the place of a type that cannot extend its parent.
pub fn define(group: Vec<Definition>) -> Result<Vec<TypeRef>, usize> {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let known = known.get_or_insert_default();
    if let Some(types) = known.get(&group) {
        return Ok(types.clone());
    }
    let first: u32 = known.len() as u32;
    let places = Box::leak(Box::<[Type]>::new_uninit_slice(group.len()));
    let types: Vec<TypeRef> = places
        .iter_mut()
        .map(|place| TypeRef(NonNull::from(place).cast()))
        .collect();
    for (at, own) in group.iter().enumerate() {
        let shape = match &own.shape {
            Shape::Func(own) => Shape::Func(Func {
                params: own.params.iter().map(|own| close(*own, &types)).collect(),
                results: own.results.iter().map(|own| close(*own, &types)).collect(),
            }),
            Shape::Struct(fields) => {
                Shape::Struct(fields.iter().map(|own| close_field(*own, &types)).collect())
            }
            Shape::Array(field) => Shape::Array(close_field(*field, &types)),
        };
        let parents = match own.parent.map(|parent| close_heap(parent, &types)) {
            Some(Heap::Type(parent)) => {
                let mut parents = parent.parents.to_vec();
                parents.push(parent);
                parents.into()
            }
            _ => Box::default(),
        };
        let mut size = 0usize;
        let fields: &[Field] = match &shape {
            Shape::Struct(fields) => fields,
            _ => &[],
        };
        let places = fields.iter().map(|field| {
            let own = field.storage.size().max(4);
            size = size.next_multiple_of(own.min(8));
            size += own;
            ((size - own) / 4) as u32
        });
        let places: Box<[u32]> = places.collect();
        let refs = fields.iter().zip(&places);
        let refs = refs.filter(|(field, _)| field.storage.is_ref());
        let refs = refs.map(|(_, place)| *place).collect();
        let own = Type {
            id: first << 8 | at as u32 & 255,
            is_final: own.is_final,
            parents,
            shape,
            places,
            refs,
            size,
        };
        unsafe { types[at].0.write(own) };
    }
    for (at, own) in types.iter().enumerate() {
        if let Some(parent) = own.parents.last()
            && (parent.is_final || !may_extend(&own.shape, &parent.shape))
        {
            return Err(at);
        }
    }
    known.insert(group, types.clone());
    Ok(types)
}

/// Returns the type of a function that is defined on its own.
pub fn define_func(params: &[Val], results: &[Val]) -> TypeRef {
    let own = Definition {
        is_final: true,
        parent: None,
        shape: Shape::Func(Func {
            params: params.into(),
            results: results.into(),
        }),
    };
    define(vec![own]).expect("a type without parent fits")[0]
}
