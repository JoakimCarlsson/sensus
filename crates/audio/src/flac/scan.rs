//! Finds the frames in a stream that does not say where they are.

use super::bits::crc16;
use super::{Decoder, Header, Info};

/// How many times the length of the stream may be looked at.
const EFFORT: usize = 16;

/// A frame of a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// The whole frame, which is a packet for the decoder.
    pub data: &'a [u8],
    /// Where in the stream it starts, in bytes.
    pub offset: usize,
    /// The number of its first sample.
    pub start: u64,
    /// How many samples each channel has.
    pub samples: usize,
    /// How many samples there are in a second.
    pub rate: u32,
}

/// Goes over the frames of a stream. Anything else in it is skipped, as are
/// frames whose check sum is wrong.
#[derive(Clone, Debug)]
pub struct Frames<'a> {
    /// The stream.
    data: &'a [u8],
    /// Where to look for the next frame.
    at: usize,
    /// What the file says of all frames.
    info: Info,
    /// How many samples frames have if all but the last have the same number.
    block: u64,
    /// How many bytes may still be looked at.
    effort: usize,
}

impl<'a> Frames<'a> {
    /// Starts at the front of `data`, which has the frames after the metadata of
    /// a file. What frames leave out is taken from `info`.
    pub fn new(data: &'a [u8], info: Info) -> Self {
        Frames {
            data,
            at: 0,
            info,
            block: if info.blocks.0 == info.blocks.1 {
                info.blocks.1.into()
            } else {
                0
            },
            effort: EFFORT * (data.len() + 1),
        }
    }

    /// Returns the place of the next header from `from` before `end`.
    fn header(&mut self, from: usize, end: usize) -> Option<(usize, Header)> {
        let mut at = from;
        while at < end {
            let next = self.data[at..end].iter().position(|&byte| byte == 0xff)?;
            at += next;
            if let Ok(header) = Header::read(&self.data[at..], Some(&self.info)) {
                return Some((at, header));
            }
            at += 1;
        }
        None
    }

    /// Returns the end of the frame at `start`: where another one starts or the
    /// stream ends, if the check sum is right, or else where decoding it ends.
    fn end(&mut self, start: usize, header: &Header) -> Option<usize> {
        let limit = self.data.len().min(start + header.most_bytes());
        let (mut sum, mut at) = (0, start);
        while self.effort > 0 {
            let next = self.header(at.max(start + header.size), limit);
            let next = next.map_or(limit, |(place, _)| place);
            sum = crc16(sum, &self.data[at..next]);
            self.effort = self.effort.saturating_sub(next - at + 1);
            if sum == 0 && next > start + header.size {
                return Some(next);
            }
            if next == limit {
                break;
            }
            sum = crc16(sum, &self.data[next..=next]);
            at = next + 1;
        }
        self.effort = self.effort.saturating_sub(limit - start);
        let length = Decoder::with(self.info).measure(&self.data[start..limit]);
        length.ok().map(|length| start + length)
    }
}

impl<'a> Iterator for Frames<'a> {
    type Item = Frame<'a>;

    fn next(&mut self) -> Option<Frame<'a>> {
        while self.effort > 0 {
            let (offset, header) = self.header(self.at, self.data.len())?;
            let Some(end) = self.end(offset, &header) else {
                self.at = offset + 1;
                continue;
            };
            self.at = end;
            if self.block == 0 {
                self.block = header.samples as u64;
            }
            return Some(Frame {
                data: &self.data[offset..end],
                offset,
                start: if header.varies {
                    header.number
                } else {
                    header.number * self.block
                },
                samples: header.samples,
                rate: header.rate,
            });
        }
        None
    }
}
