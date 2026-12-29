//! Residues, the fine shape of spectrums, section 8 of the Vorbis I
//! specification.

use super::bits::Bits;
use super::book::Book;

/// How vectors are spread over a spectrum.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    /// The values of a vector are far apart.
    Spread,
    /// Vectors follow each other.
    Row,
    /// Vectors follow each other and go over all channels in turns.
    Turns,
}

/// A residue.
pub struct Residue {
    /// How vectors are spread.
    order: Order,
    /// The first value that is stored.
    begin: usize,
    /// The end of the values that are stored.
    end: usize,
    /// How many values a part has.
    part: usize,
    /// The codebook for the classes of parts.
    classbook: usize,
    /// For each class the codebooks of the passes.
    classes: Vec<[Option<usize>; 8]>,
}

/// Where a residue works, kept to save time.
#[derive(Default)]
pub struct Scratch {
    /// The classes of the parts of all channels.
    classes: Vec<usize>,
    /// The values of all channels in turns.
    turns: Vec<f32>,
}

impl Residue {
    /// Reads the setup of a residue. Gives nothing if it is broken.
    pub fn new(bits: &mut Bits, books: &[Book]) -> Option<Self> {
        let order = match bits.read(16)? {
            0 => Order::Spread,
            1 => Order::Row,
            2 => Order::Turns,
            _ => return None,
        };
        let begin = bits.index(24)?;
        let end = bits.index(24)?;
        let part = bits.index(24)? + 1;
        let count = bits.read(6)? + 1;
        let classbook = bits.index(8)?;
        books.get(classbook)?;
        let mut passes = Vec::new();
        for _ in 0..count {
            let low = bits.read(3)?;
            let high = if bits.flag()? { bits.read(5)? } else { 0 };
            passes.push(high << 3 | low);
        }
        let mut classes = Vec::new();
        for passes in passes {
            let mut class = [None; 8];
            for (pass, book) in class.iter_mut().enumerate() {
                if passes >> pass & 1 == 1 {
                    let number = bits.index(8)?;
                    if !books.get(number)?.has_vectors() {
                        return None;
                    }
                    *book = Some(number);
                }
            }
            classes.push(class);
        }
        Some(Residue {
            order,
            begin,
            end,
            part,
            classbook,
            classes,
        })
    }

    /// Reads the residues of a packet for spectrums that are zero. Those without
    /// their flag are left out.
    pub fn read(
        &self,
        bits: &mut Bits,
        books: &[Book],
        spectrums: &mut [(&mut [f32], bool)],
        scratch: &mut Scratch,
    ) {
        let Scratch { classes, turns } = scratch;
        if self.order != Order::Turns {
            let mut used: Vec<&mut [f32]> = spectrums
                .iter_mut()
                .filter(|(_, used)| *used)
                .map(|(spectrum, _)| &mut **spectrum)
                .collect();
            self.passes(bits, books, &mut used, classes);
            return;
        }
        if !spectrums.iter().any(|(_, used)| *used) {
            return;
        }
        let count = spectrums.len();
        turns.clear();
        turns.resize(count * spectrums[0].0.len(), 0.0);
        self.passes(bits, books, &mut [turns], classes);
        for (n, (spectrum, _)) in spectrums.iter_mut().enumerate() {
            for (value, turns) in spectrum.iter_mut().zip(turns.chunks_exact(count)) {
                *value = turns[n];
            }
        }
    }

    /// Reads all passes, up to the end of the packet if that comes first.
    fn passes(
        &self,
        bits: &mut Bits,
        books: &[Book],
        spectrums: &mut [&mut [f32]],
        classes: &mut Vec<usize>,
    ) -> Option<()> {
        let end = self.end.min(spectrums.first()?.len());
        let parts = end.checked_sub(self.begin)? / self.part;
        let classbook = &books[self.classbook];
        let together = classbook.dimensions;
        classes.clear();
        classes.resize(spectrums.len() * parts, 0);
        for pass in 0..8 {
            for first in (0..parts).step_by(together) {
                let some = first..parts.min(first + together);
                if pass == 0 {
                    for classes in classes.chunks_exact_mut(parts) {
                        let mut entry = classbook.entry(bits)?;
                        for _ in some.len()..together {
                            entry /= self.classes.len();
                        }
                        for class in classes[some.clone()].iter_mut().rev() {
                            *class = entry % self.classes.len();
                            entry /= self.classes.len();
                        }
                    }
                }
                for part in some {
                    let start = self.begin + part * self.part;
                    for (n, spectrum) in spectrums.iter_mut().enumerate() {
                        let class = classes[n * parts + part];
                        if let Some(book) = self.classes[class][pass] {
                            let values = &mut spectrum[start..start + self.part];
                            self.vectors(bits, &books[book], values)?;
                        }
                    }
                }
            }
        }
        Some(())
    }

    /// Adds the vectors of a part to its values.
    #[inline(always)]
    fn vectors(&self, bits: &mut Bits, book: &Book, values: &mut [f32]) -> Option<()> {
        if self.order == Order::Spread {
            let step = values.len() / book.dimensions;
            for n in 0..step {
                let vector = book.vector(bits)?;
                for (value, more) in values[n..].iter_mut().step_by(step).zip(vector) {
                    *value += more;
                }
            }
        } else {
            for values in values.chunks_mut(book.dimensions) {
                let vector = book.vector(bits)?;
                for (value, more) in values.iter_mut().zip(vector) {
                    *value += more;
                }
            }
        }
        Some(())
    }
}
