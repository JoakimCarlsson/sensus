//! Values as bytes. Whoever reads them does not trust who wrote them.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

/// Bytes that are read.
pub struct Input<'b> {
    /// What is left.
    rest: &'b [u8],
}

impl<'b> Input<'b> {
    /// Takes the next bytes, if there are so many.
    pub fn take(&mut self, count: usize) -> Option<&'b [u8]> {
        let (taken, rest) = self.rest.split_at_checked(count)?;
        self.rest = rest;
        Some(taken)
    }
}

/// A value that can go to another process.
pub trait Pack: Sized {
    /// Adds the value to bytes.
    fn pack(&self, out: &mut Vec<u8>);
    /// Reads a value, or nothing if the bytes make no sense.
    fn unpack(input: &mut Input) -> Option<Self>;

    /// Adds several values to bytes.
    fn pack_all(items: &[Self], out: &mut Vec<u8>) {
        items.iter().for_each(|item| item.pack(out));
    }

    /// Reads several values.
    fn unpack_all(input: &mut Input, count: usize) -> Option<Vec<Self>> {
        let most = input.rest.len();
        let mut items = Vec::with_capacity(count.min(most / size_of::<Self>().max(1)));
        for _ in 0..count.min(most + 1) {
            items.push(Self::unpack(input)?);
        }
        (items.len() == count).then_some(items)
    }
}

/// Returns the bytes of a value.
pub fn to_bytes(value: &impl Pack) -> Vec<u8> {
    let mut out = Vec::new();
    value.pack(&mut out);
    out
}

/// Reads a value that all of the bytes stand for.
pub fn from_bytes<T: Pack>(bytes: &[u8]) -> Option<T> {
    let mut input = Input { rest: bytes };
    let value = T::unpack(&mut input)?;
    input.rest.is_empty().then_some(value)
}

/// Implements [`Pack`] for numbers.
macro_rules! numbers {
    ($($kind:ty),*) => {
        $(impl Pack for $kind {
            fn pack(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }

            fn unpack(input: &mut Input) -> Option<Self> {
                let bytes = input.take(size_of::<$kind>())?;
                Some(<$kind>::from_le_bytes(bytes.try_into().ok()?))
            }
        })*
    };
}

numbers!(u16, u32, u64, i32, i64, f64);

impl Pack for u8 {
    fn pack(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(input.take(1)?[0])
    }

    fn pack_all(items: &[Self], out: &mut Vec<u8>) {
        out.extend_from_slice(items);
    }

    fn unpack_all(input: &mut Input, count: usize) -> Option<Vec<Self>> {
        Some(input.take(count)?.to_vec())
    }
}

impl Pack for usize {
    fn pack(&self, out: &mut Vec<u8>) {
        (*self as u64).pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        u64::unpack(input)?.try_into().ok()
    }
}

impl Pack for bool {
    fn pack(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(u8::unpack(input)? != 0)
    }
}

impl Pack for () {
    fn pack(&self, _: &mut Vec<u8>) {}

    fn unpack(_: &mut Input) -> Option<Self> {
        Some(())
    }
}

/// Bytes that go over as they are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl Pack for Bytes {
    fn pack(&self, out: &mut Vec<u8>) {
        self.0.len().pack(out);
        out.extend_from_slice(&self.0);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let count = usize::unpack(input)?;
        Some(Bytes(input.take(count)?.to_vec()))
    }
}

impl Pack for String {
    fn pack(&self, out: &mut Vec<u8>) {
        self.len().pack(out);
        out.extend_from_slice(self.as_bytes());
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let count = usize::unpack(input)?;
        Some(std::str::from_utf8(input.take(count)?).ok()?.to_owned())
    }
}

impl<T: Pack> Pack for Vec<T> {
    fn pack(&self, out: &mut Vec<u8>) {
        self.len().pack(out);
        T::pack_all(self, out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let count = usize::unpack(input)?;
        T::unpack_all(input, count)
    }
}

impl<T: Pack> Pack for VecDeque<T> {
    fn pack(&self, out: &mut Vec<u8>) {
        self.len().pack(out);
        self.iter().for_each(|item| item.pack(out));
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Vec::unpack(input).map(VecDeque::from)
    }
}

impl<T: Pack + Ord> Pack for BTreeSet<T> {
    fn pack(&self, out: &mut Vec<u8>) {
        self.len().pack(out);
        self.iter().for_each(|item| item.pack(out));
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(Vec::unpack(input)?.into_iter().collect())
    }
}

impl<K: Pack + Ord, V: Pack> Pack for BTreeMap<K, V> {
    fn pack(&self, out: &mut Vec<u8>) {
        self.len().pack(out);
        for (key, value) in self {
            key.pack(out);
            value.pack(out);
        }
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(Vec::unpack(input)?.into_iter().collect())
    }
}

impl<const N: usize> Pack for [u8; N] {
    fn pack(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        input.take(N)?.try_into().ok()
    }
}

impl<T: Pack> Pack for Option<T> {
    fn pack(&self, out: &mut Vec<u8>) {
        self.is_some().pack(out);
        if let Some(value) = self {
            value.pack(out);
        }
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        match bool::unpack(input)? {
            true => Some(Some(T::unpack(input)?)),
            false => Some(None),
        }
    }
}

impl<T: Pack, E: Pack> Pack for Result<T, E> {
    fn pack(&self, out: &mut Vec<u8>) {
        self.is_ok().pack(out);
        match self {
            Ok(value) => value.pack(out),
            Err(error) => error.pack(out),
        }
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        match bool::unpack(input)? {
            true => Some(Ok(T::unpack(input)?)),
            false => Some(Err(E::unpack(input)?)),
        }
    }
}

impl<T: Pack> Pack for Arc<T> {
    fn pack(&self, out: &mut Vec<u8>) {
        (**self).pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        Some(Arc::new(T::unpack(input)?))
    }
}

/// Implements [`Pack`] for groups of values.
macro_rules! groups {
    ($($($name:ident)*;)*) => {
        $(impl<$($name: Pack),*> Pack for ($($name,)*) {
            #[allow(non_snake_case)]
            fn pack(&self, out: &mut Vec<u8>) {
                let ($($name,)*) = self;
                $($name.pack(out);)*
            }

            fn unpack(input: &mut Input) -> Option<Self> {
                Some(($($name::unpack(input)?,)*))
            }
        })*
    };
}

groups! {
    A B;
    A B C;
    A B C D;
    A B C D E;
}

impl Pack for Duration {
    fn pack(&self, out: &mut Vec<u8>) {
        self.as_secs().pack(out);
        self.subsec_nanos().pack(out);
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let (seconds, rest) = <(u64, u32)>::unpack(input)?;
        (rest < 1_000_000_000).then(|| Duration::new(seconds, rest))
    }
}

impl Pack for IpAddr {
    fn pack(&self, out: &mut Vec<u8>) {
        self.is_ipv4().pack(out);
        let wide = match self {
            IpAddr::V4(own) => own.to_ipv6_mapped(),
            IpAddr::V6(own) => *own,
        };
        out.extend_from_slice(&wide.octets());
    }

    fn unpack(input: &mut Input) -> Option<Self> {
        let is_short = bool::unpack(input)?;
        let octets: [u8; 16] = input.take(16)?.try_into().ok()?;
        let wide = Ipv6Addr::from(octets);
        match is_short {
            true => wide.to_ipv4_mapped().map(IpAddr::V4),
            false => Some(IpAddr::V6(wide)),
        }
    }
}

/// Implements [`Pack`] for a structure by its fields.
#[macro_export]
macro_rules! pack_struct {
    ($name:ty { $($field:ident),* $(,)? }) => {
        impl $crate::Pack for $name {
            fn pack(&self, out: &mut Vec<u8>) {
                $($crate::Pack::pack(&self.$field, out);)*
            }

            fn unpack(input: &mut $crate::Input) -> Option<Self> {
                Some(Self { $($field: $crate::Pack::unpack(input)?),* })
            }
        }
    };
}

/// Implements [`Pack`] for an enumeration by its variants, each with a number
/// and names for what it holds.
#[macro_export]
macro_rules! pack_enum {
    ($name:ty { $($tag:literal => $variant:ident
        $(($($item:ident),*))? $({$($field:ident),*})?),* $(,)? }) => {
        impl $crate::Pack for $name {
            fn pack(&self, out: &mut Vec<u8>) {
                match self {
                    $(Self::$variant $(($($item),*))? $({$($field),*})? => {
                        out.push($tag);
                        $($($crate::Pack::pack($item, out);)*)?
                        $($($crate::Pack::pack($field, out);)*)?
                    })*
                }
            }

            fn unpack(input: &mut $crate::Input) -> Option<Self> {
                Some(match <u8 as $crate::Pack>::unpack(input)? {
                    $($tag => {
                        $($(let $item = $crate::Pack::unpack(input)?;)*)?
                        $($(let $field = $crate::Pack::unpack(input)?;)*)?
                        Self::$variant $(($($item),*))? $({$($field),*})?
                    })*
                    _ => return None,
                })
            }
        }
    };
}
