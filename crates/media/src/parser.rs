//! Reads the byte streams of Media Source.

use std::sync::Arc;

use crate::file::{File, Stop};
use crate::mp4::Mp4;
use crate::mpeg::Frames;
use crate::scan::{Entry, Found, Scan};
use crate::transport::Transport;
use crate::types::{Container, Kind};
use crate::webm::Webm;
use crate::{Broken, Codec, Packet, Track};

/// What a stream of Media Source gives.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// An initialization segment. The packets that follow belong to its tracks.
    Start {
        /// The tracks.
        tracks: Vec<Track>,
        /// How long it says that all lasts, in microseconds, if it says it.
        duration: Option<i64>,
    },
    /// A packet. Its times are those of the stream: nothing is cut at the start
    /// and [`Track::skip`] was not taken off.
    Packet(Packet),
}

/// Reads a stream of Media Source that comes in pieces, which may be cut
/// anywhere.
pub struct Parser {
    /// The bytes that are still needed.
    file: File,
    /// Where the next bytes belong.
    end: u64,
    /// Reads the format.
    scan: Box<dyn Scan>,
    /// The packets that were announced.
    found: Found,
    /// How many of them were given out, by track.
    given: Vec<usize>,
    /// The numbers of the tracks.
    tracks: Vec<u32>,
    /// Why nothing more can be read.
    broken: Option<Broken>,
}

impl Parser {
    /// Starts to read a stream of a type, if [`Kind::is_source`].
    pub fn new(kind: &Kind) -> Option<Parser> {
        let scan: Box<dyn Scan> = match kind.container? {
            Container::Webm => Box::new(Webm::new(true)),
            Container::Mp4 if kind.is_part => Box::new(Mp4::part()),
            Container::Mp4 => Box::new(Mp4::new(true)),
            Container::Mpeg => Box::new(Frames::source(Codec::Mp3)),
            Container::Adts => Box::new(Frames::source(Codec::Aac)),
            Container::Transport => Box::new(Transport::new(kind.codecs().collect())),
            _ => return None,
        };
        Some(Parser {
            file: File::default(),
            end: 0,
            scan,
            found: Found::default(),
            given: Vec::new(),
            tracks: Vec::new(),
            broken: None,
        })
    }

    /// Reads the next bytes and adds what they give to `out`.
    ///
    /// # Errors
    ///
    /// Fails when the stream is broken. What came before is in `out`. Nothing
    /// more can be read then.
    pub fn append(&mut self, bytes: &[u8], out: &mut Vec<Event>) -> Result<(), Broken> {
        if let Some(broken) = self.broken {
            return Err(broken);
        }
        if !bytes.is_empty() {
            self.file.add(self.end, Arc::from(bytes));
            self.end += bytes.len() as u64;
        }
        let result = self.read(out);
        self.broken = result.err();
        self.forget();
        result
    }

    /// Gives out what was held back until more is known, as nothing more comes
    /// that belongs to it.
    pub fn flush(&mut self, out: &mut Vec<Event>) {
        if self.broken.is_none() {
            self.scan.finish(&self.file, &mut self.found);
            self.broken = self.read(out).err();
        }
    }

    /// Reads as much as there is.
    ///
    /// # Errors
    ///
    /// Fails when the stream is broken.
    fn read(&mut self, out: &mut Vec<Event>) -> Result<(), Broken> {
        let result = loop {
            self.announce(out);
            if let Err(broken) = self.give(out) {
                break Err(broken);
            }
            match self.scan.step(&self.file, &mut self.found) {
                Ok(()) => {}
                Err(Stop::Broken(broken)) => break Err(broken),
                Err(_) => break Ok(()),
            }
        };
        self.announce(out);
        result.and_then(|()| self.give(out))
    }

    /// Follows tracks that were found, to which the packets that follow belong.
    fn announce(&mut self, out: &mut Vec<Event>) {
        if let Some(header) = self.found.header.take() {
            self.tracks = header.tracks.iter().map(|track| track.id).collect();
            self.given = vec![0; header.tracks.len()];
            out.push(Event::Start {
                tracks: header.tracks,
                duration: header.duration,
            });
        }
    }

    /// Forgets a segment that is half read, as `abort` does. The next bytes
    /// have to start a new one, for the same tracks or for new ones.
    pub fn reset(&mut self) {
        self.file = File::default();
        self.scan.reset(self.end);
        for list in &mut self.found.lists {
            list.entries.clear();
            list.extras.clear();
        }
        self.given.fill(0);
        self.broken = None;
    }

    /// Reports whether a media segment was started and is not whole yet, which
    /// is when some attributes of a source buffer cannot be changed.
    pub fn is_inside(&self) -> bool {
        let is_waiting = self.found.lists.iter().any(|list| !list.entries.is_empty());
        is_waiting || self.scan.is_inside(self.end)
    }

    /// Returns the first packet of a track that was not given out.
    fn next(&self, track: usize) -> Option<&Entry> {
        self.found.lists[track].entries.get(self.given[track])
    }

    /// Gives out the packets that are there, in the order in which they lie in
    /// the stream.
    ///
    /// # Errors
    ///
    /// Fails when one lies in what was already forgotten.
    fn give(&mut self, out: &mut Vec<Event>) -> Result<(), Broken> {
        loop {
            let tracks = 0..self.given.len();
            let next = tracks
                .filter_map(|track| Some((self.next(track)?.at, track)))
                .min();
            let Some((at, track)) = next else {
                self.drain();
                return Ok(());
            };
            if self.file.start().is_some_and(|start| at < start) {
                return Err(Broken("A packet lies before its segment"));
            }
            let index = self.given[track];
            let packet = self.found.lists[track].packet(&self.file, index, self.tracks[track]);
            match packet {
                Ok(packet) => out.push(Event::Packet(packet)),
                Err(_) => {
                    self.drain();
                    return Ok(());
                }
            }
            self.given[track] += 1;
        }
    }

    /// Forgets the packets that were given out.
    fn drain(&mut self) {
        for (list, given) in self.found.lists.iter_mut().zip(&mut self.given) {
            list.entries.drain(..std::mem::take(given));
        }
    }

    /// Forgets the bytes nobody needs.
    fn forget(&mut self) {
        let lists = self.found.lists.iter();
        let waiting = lists
            .filter_map(|list| list.entries.first())
            .map(|entry| entry.at);
        let needed = waiting.fold(self.scan.oldest(), u64::min);
        for list in &mut self.found.lists {
            list.extras.retain(|extra| extra.0 >= needed);
        }
        self.file.drop_before(needed);
    }
}
