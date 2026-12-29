//! VP8, as RFC 6386 describes it.

pub(crate) mod bits;
pub mod blocks;
mod choose;
mod encoder;
mod forward;
mod frame;
mod header;
mod modes;
pub(crate) mod motion;
pub(crate) mod pool;
mod put;
pub(crate) mod reference;
pub(crate) mod row;
pub(crate) mod sample;
mod smooth;
pub mod tables;
mod tokens;
pub(crate) mod writer;

pub use encoder::Encoder;

use crate::{Broken, Decode, Frame, Layout, Meaning};
use bits::Bits;
use frame::Blocks;
use header::{DAMAGED, Header, Kept, Start, Update};
use pool::Pool;
use reference::{Layer, Reference};
use sample::Sample;
use smooth::{Field, smooth};
use std::sync::Arc;

/// Decodes VP8.
#[derive(Default)]
pub struct Decoder {
    /// What stays until it is written again.
    kept: Kept,
    /// The last, the golden and the other picture.
    slots: [Option<Arc<Frame>>; 3],
    /// Pictures whose room can be used again.
    pool: Pool,
    /// The segments of all blocks.
    segments: Vec<u8>,
    /// Whether the last packet was broken.
    is_damaged: bool,
}

impl Decoder {
    /// Makes a decoder. The packets have all that it must know, so nothing is
    /// taken from what a container says about the track.
    ///
    /// # Errors
    ///
    /// Never fails.
    pub fn new(_setup: &[u8]) -> Result<Decoder, Broken> {
        Ok(Decoder::default())
    }

    /// Decodes a frame and returns it if it is shown.
    fn frame(&mut self, data: &[u8], time: i64) -> Result<Option<Arc<Frame>>, Broken> {
        let start = Start::read(data)?;
        if !start.is_key && self.slots[0].is_none() {
            return Err(Broken("the first frame needs others"));
        }
        let size = start.size.unwrap_or(self.kept.size);
        let extent = (size.0.div_ceil(16), size.1.div_ceil(16));
        if self.kept.size != size {
            self.segments.clear();
            self.segments.resize(extent.0 * extent.1, 0);
            self.kept.size = size;
        }
        let mut bits = Bits::new(start.head);
        let mut header = Header::read(&mut bits, &mut self.kept, start.is_key, start.version);
        let like = Frame {
            width: size.0 as u32,
            height: size.1 as u32,
            depth: 8,
            layout: Layout::Half,
            meaning: Meaning {
                primaries: 6,
                transfer: 6,
                matrix: 6,
                is_full: false,
            },
            planes: Vec::new(),
            time,
        };
        let mut frame = self.pool.take::<u8>(like, (true, true));
        let done = self.blocks(&header, bits, start.body, &mut frame, extent);
        if let Some(saved) = header.saved.take() {
            self.kept.chances = *saved;
        }
        done?;
        let frame = self.pool.share(frame);
        self.keep(&header, &frame);
        Ok(start.is_shown.then_some(frame))
    }

    /// Decodes the blocks of a frame and smooths their edges. A key frame that is
    /// cut off is decoded as far as it goes, as for pictures of WebP that are
    /// still being loaded.
    ///
    /// # Errors
    ///
    /// Fails when the parts are cut off or a picture is missing.
    fn blocks(
        &mut self,
        header: &Header,
        bits: Bits<'_>,
        body: &[u8],
        frame: &mut Frame,
        extent: (usize, usize),
    ) -> Result<(), Broken> {
        let sizes = body.split_at_checked((header.parts - 1) * 3);
        let (sizes, mut body) = sizes.ok_or(DAMAGED)?;
        let mut streams = Vec::with_capacity(header.parts);
        for &[a, b, c] in sizes.as_chunks::<3>().0 {
            let size = usize::from(a) | usize::from(b) << 8 | usize::from(c) << 16;
            if size > body.len() && header.likely.is_some() {
                return Err(DAMAGED);
            }
            let (own, rest) = body.split_at(size.min(body.len()));
            streams.push(Bits::new(own));
            body = rest;
        }
        streams.push(Bits::new(body));
        let references = self.slots.each_ref().map(|slot| {
            let slot = slot.as_ref()?;
            let layers = std::array::from_fn(|at| {
                let plane = &slot.planes[at];
                let side = if at == 0 { 16 } else { 8 };
                Layer {
                    samples: u8::of(&plane.samples),
                    stride: plane.stride,
                    width: extent.0 * side,
                    height: extent.1 * side,
                }
            });
            Some(Reference {
                layers,
                scale: None,
                most: 255,
            })
        });
        let mut blocks = Blocks {
            header,
            kept: &self.kept,
            bits,
            streams,
            references,
            extent,
        };
        let mut fields = fields(frame).ok_or(DAMAGED)?;
        let mut smooths = Vec::with_capacity(extent.0 * extent.1);
        blocks
            .decode(&mut fields, &mut self.segments, &mut smooths)
            .ok_or(DAMAGED)?;
        if smooths.iter().any(|(own, _)| own.edge > 0) {
            smooth(fields, &smooths, extent.0, header.is_simple);
        }
        Ok(())
    }

    /// Keeps a picture where its header says.
    fn keep(&mut self, header: &Header, frame: &Arc<Frame>) {
        let new =
            |update: Update, last: &Option<Arc<Frame>>, other: &Option<Arc<Frame>>| match update {
                Update::Last => last.clone(),
                Update::Other => other.clone(),
                Update::New | Update::Stay => Some(frame.clone()),
            };
        let [last, golden, other] = &mut self.slots;
        if header.updates[1] != Update::Stay {
            *other = new(header.updates[1], last, golden);
        }
        if header.updates[0] != Update::Stay {
            *golden = new(header.updates[0], last, other);
        }
        if header.is_last {
            *last = Some(frame.clone());
        }
    }
}

/// Returns the planes of a picture to write them.
fn fields(frame: &mut Frame) -> Option<[Field<'_>; 3]> {
    let mut planes = frame.planes.iter_mut().map(|plane| Field {
        samples: u8::of_mut(&mut plane.samples),
        stride: plane.stride,
    });
    Some([planes.next()?, planes.next()?, planes.next()?])
}

impl Decode for Decoder {
    /// Decodes a packet. If it is empty or damaged, the last picture is shown
    /// again.
    fn decode(&mut self, data: &[u8], time: i64, out: &mut Vec<Arc<Frame>>) -> Result<(), Broken> {
        let result = self.frame(data, time);
        self.is_damaged = result.is_err();
        match result {
            Ok(shown) => out.extend(shown),
            Err(broken) => {
                let last = self.slots[0].as_ref().ok_or(broken)?;
                out.push(Arc::new(Frame {
                    time,
                    ..Frame::clone(last)
                }));
            }
        }
        Ok(())
    }

    fn was_damaged(&self) -> bool {
        self.is_damaged
    }

    fn flush(&mut self, _out: &mut Vec<Arc<Frame>>) {}

    fn reset(&mut self) {
        *self = Decoder::default();
    }
}
