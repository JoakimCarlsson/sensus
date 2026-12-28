//! VP9, as the VP9 Bitstream & Decoding Process Specification describes it.

mod chances;
mod choose;
mod edges;
mod encoder;
mod finish;
mod forward;
mod frame;
mod header;
mod intra;
mod pixel;
mod put;
mod tables;
mod tile;
mod tokens;
mod transform;

pub(crate) use encoder::encoder;
pub(crate) use transform::{SINE_COLUMNS, SINE_ROWS};

use crate::vp8::pool::Pool;
use crate::{Broken, Decode, Frame, Plane};
use chances::Chances;
use frame::{Last, Slot};
use header::{Header, Kept, Start};
use std::sync::Arc;

/// The most threads that are used.
const MOST_THREADS: usize = 8;

/// Decodes VP9.
#[derive(Default)]
pub struct Decoder {
    /// What stays until it is written again.
    kept: Kept,
    /// Chances that frames may start with.
    saved: [Chances; 4],
    /// The pictures that frames may refer to.
    slots: [Option<Slot>; 8],
    /// Pictures whose room can be used again.
    pool: Pool,
    /// What is known about the last frame.
    last: Option<Last>,
    /// The segment of every 8 by 8 pixels.
    segments: Vec<u8>,
    /// Room for the samples of columns of tiles.
    strips: Vec<Vec<Plane>>,
    /// How many threads there may be.
    threads: usize,
}

impl Decoder {
    /// Makes a decoder. The packets have all that it must know, so nothing is
    /// taken from what a container says about the track.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn new(_setup: &[u8]) -> Result<Decoder, Broken> {
        Ok(Decoder {
            threads: std::thread::available_parallelism()
                .map_or(1, |own| own.get().min(MOST_THREADS)),
            ..Decoder::default()
        })
    }

    /// Decodes a frame and returns it if it is shown.
    fn frame(&mut self, data: &[u8], time: i64) -> Result<Option<Slot>, Broken> {
        let sizes = std::array::from_fn(|at| {
            let slot = self.slots[at].as_ref();
            slot.map(|slot| (slot.frame.width, slot.frame.height))
        });
        match Header::read(data, &mut self.kept, &sizes)? {
            Start::Old(slot) => {
                let slot = self.slots[slot].clone();
                slot.map(Some).ok_or(Broken("the shown frame is missing"))
            }
            Start::New(header) => {
                let slot = if self.kept.format.depth == 8 {
                    self.new_frame::<u8>(&header, data, time)?
                } else {
                    self.new_frame::<u16>(&header, data, time)?
                };
                Ok(header.is_shown.then_some(slot))
            }
        }
    }
}

impl Decode for Decoder {
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let mut shown = None;
        let mut rest = data;
        for size in sizes(data) {
            let (own, more) = rest
                .split_at_checked(size)
                .ok_or(Broken("a frame is cut off"))?;
            rest = more;
            if !own.is_empty() {
                shown = self.frame(own, time)?.or(shown);
            }
        }
        out.extend(shown.map(|slot| slot.show(time)));
        Ok(())
    }

    fn flush(&mut self, _out: &mut Vec<Arc<Frame>>) {}

    fn reset(&mut self) {
        *self = Decoder {
            threads: self.threads,
            ..Decoder::default()
        };
    }
}

/// Returns the sizes of the frames in a packet.
fn sizes(data: &[u8]) -> Vec<usize> {
    let all = vec![data.len()];
    let Some(mark) = data.last().filter(|mark| **mark >> 5 == 0b110) else {
        return all;
    };
    let count = usize::from(mark & 7) + 1;
    let size = usize::from(mark >> 3 & 3) + 1;
    let Some(from) = data.len().checked_sub(2 + count * size) else {
        return all;
    };
    if data[from] != *mark {
        return all;
    }
    let sizes = data[from + 1..data.len() - 1].chunks_exact(size);
    let number = |own: &[u8]| {
        own.iter()
            .rev()
            .fold(0, |number, byte| number << 8 | usize::from(*byte))
    };
    sizes.map(number).collect()
}
