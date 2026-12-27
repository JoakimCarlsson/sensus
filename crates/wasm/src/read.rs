//! Reads the numbers and types of a binary module.

use crate::types::{Heap, Ref, Storage, TypeRef, Val};

/// Why a module is not valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// What is wrong.
    pub message: String,
    /// The byte where that was noticed.
    pub place: usize,
}

/// The result of reading something.
pub type Result<T> = std::result::Result<T, Error>;

/// Reads bytes in order.
#[derive(Clone, Copy)]
pub struct Reader<'m> {
    /// All bytes of the module.
    pub bytes: &'m [u8],
    /// The next one.
    pub at: usize,
    /// Where to stop.
    pub end: usize,
}

impl<'m> Reader<'m> {
    /// Starts to read a range of bytes.
    pub fn new(bytes: &'m [u8], at: usize, end: usize) -> Reader<'m> {
        Reader { bytes, at, end }
    }

    /// Reports whether there is nothing left.
    #[inline]
    pub fn is_done(&self) -> bool {
        self.at >= self.end
    }

    /// Fails at the current place.
    #[cold]
    pub fn fail<T>(&self, message: impl Into<String>) -> Result<T> {
        Err(Error {
            message: message.into(),
            place: self.at,
        })
    }

    /// Reads a byte.
    #[inline]
    pub fn byte(&mut self) -> Result<u8> {
        if self.at >= self.end {
            return self.fail("unexpected end");
        }
        let byte = self.bytes[self.at];
        self.at += 1;
        Ok(byte)
    }

    /// Returns the next byte without reading it, or 0 at the end.
    #[inline]
    pub fn peek(&self) -> u8 {
        if self.at < self.end {
            self.bytes[self.at]
        } else {
            0
        }
    }

    /// Reads some bytes.
    pub fn take(&mut self, count: usize) -> Result<&'m [u8]> {
        if count > self.end - self.at {
            return self.fail("unexpected end");
        }
        let bytes = &self.bytes[self.at..self.at + count];
        self.at += count;
        Ok(bytes)
    }

    /// Reads bytes of a fixed number.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut out = [0; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    /// Reads a number without sign of at most some bits.
    #[inline]
    fn unsigned(&mut self, bits: u32) -> Result<u64> {
        let first = self.byte()?;
        if first < 0x80 {
            return Ok(first.into());
        }
        let mut value = u64::from(first & 0x7f);
        let mut shift = 7;
        loop {
            let byte = self.byte()?;
            let left = bits - shift;
            if left < 7 && byte >> left != 0 {
                return self.fail(if byte & 0x80 != 0 {
                    "integer representation too long"
                } else {
                    "integer too large"
                });
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte < 0x80 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    /// Reads a number with sign of at most some bits.
    #[inline]
    fn signed(&mut self, bits: u32) -> Result<i64> {
        let mut value = 0i64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            let left = bits - shift;
            if left < 7 {
                if byte & 0x80 != 0 {
                    return self.fail("integer representation too long");
                }
                let rest = (byte as i8) << 1 >> (left);
                if rest != 0 && rest != -1 {
                    return self.fail("integer too large");
                }
            }
            value |= i64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte < 0x80 {
                if shift < 64 && byte & 0x40 != 0 {
                    value |= -1 << shift;
                }
                return Ok(value);
            }
            if shift >= bits {
                return self.fail("integer representation too long");
            }
        }
    }

    /// Reads a number without sign of 32 bits.
    #[inline]
    pub fn u32(&mut self) -> Result<u32> {
        self.unsigned(32).map(|value| value as u32)
    }

    /// Reads a number without sign of 64 bits.
    pub fn u64(&mut self) -> Result<u64> {
        self.unsigned(64)
    }

    /// Reads a number with sign of 32 bits.
    pub fn i32(&mut self) -> Result<i32> {
        self.signed(32).map(|value| value as i32)
    }

    /// Reads a number with sign of 64 bits.
    pub fn i64(&mut self) -> Result<i64> {
        self.signed(64)
    }

    /// Reads a number with sign of 33 bits.
    pub fn i33(&mut self) -> Result<i64> {
        self.signed(33)
    }

    /// Reads how many things follow, of which there may be at most `most`.
    pub fn count(&mut self, most: usize, what: &str) -> Result<usize> {
        let count = self.u32()? as usize;
        if count > most {
            return self.fail(format!("{count} {what} are more than the allowed {most}"));
        }
        Ok(count)
    }

    /// Reads a text.
    pub fn text(&mut self) -> Result<&'m str> {
        let length = self.u32()? as usize;
        let bytes = self.take(length)?;
        match std::str::from_utf8(bytes) {
            Ok(text) => Ok(text),
            Err(_) => self.fail("malformed UTF-8 encoding"),
        }
    }

    /// Returns a type of the module by its number. Those after the known ones
    /// belong to the group being defined, of which there are `open`.
    fn type_at(&self, index: i64, types: &[TypeRef], open: u32) -> Result<Heap> {
        let index = index as usize;
        if let Some(own) = types.get(index) {
            return Ok(Heap::Type(*own));
        }
        let place = index - types.len();
        if place < open as usize {
            return Ok(Heap::Rec(place as u32));
        }
        self.fail(format!("unknown type {index}"))
    }

    /// Reads what a reference points to.
    pub fn heap(&mut self, types: &[TypeRef], open: u32) -> Result<Heap> {
        let code = self.i33()?;
        if code >= 0 {
            return self.type_at(code, types, open);
        }
        match abstract_heap((code & 0x7f) as u8).filter(|_| code >= -64) {
            Some(heap) => Ok(heap),
            None => self.fail("malformed heap type"),
        }
    }

    /// Reads the type of a value.
    pub fn val(&mut self, types: &[TypeRef], open: u32) -> Result<Val> {
        Ok(match self.byte()? {
            0x7f => Val::I32,
            0x7e => Val::I64,
            0x7d => Val::F32,
            0x7c => Val::F64,
            0x7b => Val::V128,
            0x64 => Val::Ref(Ref::full(self.heap(types, open)?)),
            0x63 => Val::Ref(Ref::null(self.heap(types, open)?)),
            code => match abstract_heap(code) {
                Some(heap) => Val::Ref(Ref::null(heap)),
                None => {
                    self.at -= 1;
                    return self.fail(format!("malformed value type {code:#x}"));
                }
            },
        })
    }

    /// Reads the type of a reference.
    pub fn reference(&mut self, types: &[TypeRef]) -> Result<Ref> {
        match self.val(types, 0)? {
            Val::Ref(own) => Ok(own),
            _ => self.fail("malformed reference type"),
        }
    }

    /// Reads how a field is stored.
    pub fn storage(&mut self, types: &[TypeRef], open: u32) -> Result<Storage> {
        let storage = match self.peek() {
            0x78 => Storage::I8,
            0x77 => Storage::I16,
            _ => return self.val(types, open).map(Storage::Val),
        };
        self.at += 1;
        Ok(storage)
    }

    /// Reads whether something can be changed.
    pub fn mutable(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => self.fail("malformed mutability"),
        }
    }
}

/// Returns the type a code stands for that is not defined by the module.
fn abstract_heap(code: u8) -> Option<Heap> {
    Some(match code {
        0x74 => Heap::NoExn,
        0x73 => Heap::NoFunc,
        0x72 => Heap::NoExtern,
        0x71 => Heap::None,
        0x70 => Heap::Func,
        0x6f => Heap::Extern,
        0x6e => Heap::Any,
        0x6d => Heap::Eq,
        0x6c => Heap::I31,
        0x6b => Heap::Struct,
        0x6a => Heap::Array,
        0x69 => Heap::Exn,
        _ => return None,
    })
}
