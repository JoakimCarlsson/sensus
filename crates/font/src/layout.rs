//! The tables that replace glyphs by others and move them.

use crate::read::{from, index_at, linked, offset_at, u16_at, u32_at};
use crate::variation::Store;

/// Returns the place of a glyph in a table of glyphs that are covered.
pub fn covered(table: &[u8], glyph: u16) -> Option<usize> {
    let (mut low, mut high) = (0, index_at(table, 2));
    if u16_at(table, 0) == 1 {
        while low < high {
            let middle = usize::midpoint(low, high);
            let found = u16_at(table, 4 + middle * 2);
            if found == glyph {
                return Some(middle);
            }
            if found < glyph {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        return None;
    }
    let count = high;
    while low < high {
        let middle = usize::midpoint(low, high);
        if u16_at(table, 6 + middle * 6) < glyph {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let start = u16_at(table, 4 + low * 6);
    if low >= count || glyph < start {
        return None;
    }
    Some(index_at(table, 8 + low * 6) + usize::from(glyph - start))
}

/// Calls `found` with every range of glyphs of a table of those covered.
pub fn covered_ranges(table: &[u8], mut found: impl FnMut(u16, u16)) {
    let count = index_at(table, 2);
    if u16_at(table, 0) == 1 {
        for at in 0..count {
            let glyph = u16_at(table, 4 + at * 2);
            found(glyph, glyph);
        }
        return;
    }
    for at in 0..count {
        found(u16_at(table, 4 + at * 6), u16_at(table, 6 + at * 6));
    }
}

/// Returns the class of a glyph.
pub fn class_of(table: &[u8], glyph: u16) -> u16 {
    match u16_at(table, 0) {
        1 => {
            let start = u16_at(table, 2);
            match glyph.checked_sub(start) {
                Some(at) if at < u16_at(table, 4) => u16_at(table, 6 + usize::from(at) * 2),
                _ => 0,
            }
        }
        2 => {
            let count = index_at(table, 2);
            let (mut low, mut high) = (0, count);
            while low < high {
                let middle = usize::midpoint(low, high);
                if u16_at(table, 6 + middle * 6) < glyph {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            if low < count && u16_at(table, 4 + low * 6) <= glyph {
                u16_at(table, 8 + low * 6)
            } else {
                0
            }
        }
        _ => 0,
    }
}

/// A set of glyphs that is quick to ask but can say yes for others.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Digest([u64; 3]);

impl Digest {
    /// How many bits of a glyph each part ignores.
    const SHIFTS: [u16; 3] = [4, 0, 9];

    /// Adds a range of glyphs.
    pub fn add(&mut self, first: u16, last: u16) {
        for (part, shift) in self.0.iter_mut().zip(Digest::SHIFTS) {
            let (first, last) = (first >> shift, last >> shift);
            if last.saturating_sub(first) >= 63 {
                *part = u64::MAX;
                continue;
            }
            for value in first..=last {
                *part |= 1 << (value & 63);
            }
        }
    }

    /// Adds a glyph.
    #[inline]
    pub fn insert(&mut self, glyph: u16) {
        for (part, shift) in self.0.iter_mut().zip(Digest::SHIFTS) {
            *part |= 1 << (glyph >> shift & 63);
        }
    }

    /// Reports whether some glyph may be in both.
    #[inline]
    pub fn may_meet(&self, other: &Digest) -> bool {
        self.0.iter().zip(&other.0).all(|(one, two)| one & two != 0)
    }

    /// Reports whether a glyph may be in it.
    #[inline]
    pub fn may_have(&self, glyph: u16) -> bool {
        self.0[0] >> (glyph >> 4 & 63) & 1 != 0
            && self.0[1] >> (glyph & 63) & 1 != 0
            && self.0[2] >> (glyph >> 9 & 63) & 1 != 0
    }
}

/// Classes of glyphs.
#[derive(Clone, Copy, Debug)]
pub struct Classes<'a>(pub &'a [u8]);

impl Classes<'_> {
    /// Returns 1 for letters, 2 for several in one, 3 for marks and 4 for
    /// parts.
    pub fn kind(&self, glyph: u16) -> u16 {
        linked(self.0, 4).map_or(0, |table| class_of(table, glyph))
    }

    /// Reports whether kinds are told.
    pub fn has_kinds(&self) -> bool {
        index_at(self.0, 4) != 0
    }

    /// Returns the class of a mark.
    pub fn mark_class(&self, glyph: u16) -> u16 {
        linked(self.0, 10).map_or(0, |table| class_of(table, glyph))
    }

    /// Reports whether a mark is in a set.
    pub fn is_in_set(&self, set: u16, glyph: u16) -> bool {
        if u32_at(self.0, 0) < 0x0001_0002 {
            return false;
        }
        let Some(sets) = linked(self.0, 12) else {
            return false;
        };
        if set >= u16_at(sets, 2) {
            return false;
        }
        let table = from(sets, offset_at(sets, 4 + usize::from(set) * 4));
        covered(table, glyph).is_some()
    }

    /// Returns the changes of numbers.
    pub fn store(&self) -> Option<Store<'_>> {
        if u32_at(self.0, 0) < 0x0001_0003 {
            return None;
        }
        let offset = offset_at(self.0, 14);
        (offset != 0).then(|| Store(from(self.0, offset)))
    }
}

/// A lookup: what it does and where.
#[derive(Clone, Copy, Debug)]
pub struct Lookup<'a> {
    /// What it does.
    pub kind: u16,
    /// Which glyphs it ignores.
    pub flags: u16,
    /// The set of marks it does not ignore.
    pub set: u16,
    /// Its data.
    data: &'a [u8],
    /// The number that stands for a table with a far offset.
    far: u16,
}

impl<'a> Lookup<'a> {
    /// Returns a lookup of a table by its number.
    pub fn new(table: &'a [u8], number: u16, is_position: bool) -> Option<Lookup<'a>> {
        let list = linked(table, 8)?;
        if number >= u16_at(list, 0) {
            return None;
        }
        let data = linked(list, 2 + usize::from(number) * 2)?;
        let far = if is_position { 9 } else { 7 };
        let mut lookup = Lookup {
            kind: u16_at(data, 0),
            flags: u16_at(data, 2),
            set: 0,
            data,
            far,
        };
        let count = index_at(data, 4);
        if lookup.flags & 0x10 != 0 {
            lookup.set = u16_at(data, 6 + count * 2);
        }
        if lookup.kind == far {
            let first = linked(data, 6)?;
            lookup.kind = u16_at(first, 2);
        }
        Some(lookup)
    }

    /// Returns its tables.
    pub fn tables(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
        let data = self.data;
        let is_far = u16_at(data, 0) == self.far;
        (0..index_at(data, 4)).filter_map(move |at| {
            let table = linked(data, 6 + at * 2)?;
            if is_far {
                linked_table(table)
            } else {
                Some(table)
            }
        })
    }

    /// Returns the glyphs it can start with.
    pub fn digest(&self, is_position: bool) -> Digest {
        let mut digest = Digest::default();
        for table in self.tables() {
            let format = u16_at(table, 0);
            let context = if is_position { 7 } else { 5 };
            let at = match (self.kind, format) {
                (kind, 3) if kind == context => index_at(table, 6),
                (kind, 3) if kind == context + 1 => {
                    let before = index_at(table, 2);
                    index_at(table, 6 + before * 2)
                }
                _ => index_at(table, 2),
            };
            covered_ranges(from(table, at), |first, last| digest.add(first, last));
        }
        digest
    }
}

/// Returns the table a far offset leads to.
fn linked_table(table: &[u8]) -> Option<&[u8]> {
    let offset = offset_at(table, 4);
    (offset != 0).then(|| from(table, offset))
}

/// The features of a script and language.
#[derive(Clone, Debug, Default)]
pub struct Features {
    /// The feature that is always on.
    pub required: Option<u16>,
    /// The numbers of the others.
    pub list: Vec<u16>,
}

/// Finds the features for a script and language. The tags are tried in order.
/// The tag of the script that was found is returned too.
pub fn features(table: &[u8], scripts: &[[u8; 4]], languages: &[[u8; 4]]) -> (Features, [u8; 4]) {
    let mut found = Features::default();
    let Some(list) = linked(table, 4) else {
        return (found, *b"DFLT");
    };
    let count = index_at(list, 0);
    let find = |tag: &[u8; 4]| {
        (0..count)
            .find(|at| u32_at(list, 2 + at * 6).to_be_bytes() == *tag)
            .and_then(|at| linked(list, 6 + at * 6))
    };
    let usual = [*b"DFLT", *b"dflt", *b"latn"];
    let script = scripts
        .iter()
        .chain(&usual)
        .find_map(|tag| Some((find(tag)?, *tag)));
    let Some((script, tag)) = script else {
        return (found, *b"DFLT");
    };
    let count = index_at(script, 2);
    let language = languages.iter().find_map(|tag| {
        let place = (0..count).find(|at| u32_at(script, 4 + at * 6).to_be_bytes() == *tag)?;
        linked(script, 8 + place * 6)
    });
    let Some(system) = language.or_else(|| linked(script, 0)) else {
        return (found, tag);
    };
    let required = u16_at(system, 2);
    found.required = (required != 0xffff).then_some(required);
    found.list = (0..index_at(system, 4))
        .map(|at| u16_at(system, 6 + at * 2))
        .collect();
    (found, tag)
}

/// Returns the tag of a feature.
pub fn feature_tag(table: &[u8], number: u16) -> [u8; 4] {
    let list = linked(table, 6).unwrap_or(&[]);
    u32_at(list, 2 + usize::from(number) * 6).to_be_bytes()
}

/// Returns the lookups of a feature, which can depend on the places of axes.
pub fn feature_lookups(table: &[u8], number: u16, places: &[f32]) -> Vec<u16> {
    let list = linked(table, 6).unwrap_or(&[]);
    let own = linked(list, 6 + usize::from(number) * 6);
    let feature = varied(table, number, places).or(own).unwrap_or(&[]);
    (0..index_at(feature, 2))
        .map(|at| u16_at(feature, 4 + at * 2))
        .collect()
}

/// Returns the feature that takes the place of another one.
fn varied<'a>(table: &'a [u8], number: u16, places: &[f32]) -> Option<&'a [u8]> {
    if places.is_empty() || u32_at(table, 0) < 0x0001_0001 {
        return None;
    }
    let offset = offset_at(table, 10);
    if offset == 0 {
        return None;
    }
    let variations = from(table, offset);
    let is_met = |set: &[u8]| {
        (0..index_at(set, 0)).all(|at| {
            let condition = from(set, offset_at(set, 2 + at * 4));
            let place = places.get(index_at(condition, 2)).copied().unwrap_or(0.0);
            let bound = |at: usize| crate::read::f2dot14_at(condition, at);
            u16_at(condition, 0) == 1 && place >= bound(4) && place <= bound(6)
        })
    };
    let record = (0..offset_at(variations, 4))
        .map(|at| from(variations, 8 + at * 8))
        .find(|record| {
            let offset = offset_at(record, 0);
            offset == 0 || is_met(from(variations, offset))
        })?;
    let offset = offset_at(record, 4);
    if offset == 0 {
        return None;
    }
    let changes = from(variations, offset);
    let place = (0..index_at(changes, 4)).find(|at| u16_at(changes, 6 + at * 6) == number)?;
    Some(from(changes, offset_at(changes, 8 + place * 6)))
}
