//! Reads files for media elements, also while they still grow.

use std::ops::Range;
use std::sync::Arc;

use crate::file::{File, Stop};
use crate::flac::Flac;
use crate::mp4::{self, Mp4};
use crate::mpeg::Frames;
use crate::ogg::Ogg;
use crate::scan::{Entry, Found, Header, Scan};
use crate::wave::{self, Wave};
use crate::webm::Webm;
use crate::{Broken, Packet, Track, size, transport};

/// A part of the file that is read from its front to its back.
struct Run {
    /// Where it starts.
    start: u64,
    /// Reads it.
    scan: Box<dyn Scan>,
    /// What was found.
    found: Found,
    /// The bytes that are needed to go on, or nothing at the end.
    needs: Option<Range<u64>>,
}

impl Run {
    /// Reads as much as there is, up to where the next part starts.
    ///
    /// # Errors
    ///
    /// Fails when the file is broken before its tracks are known.
    fn read(&mut self, file: &File, until: Option<u64>) -> Result<(), Broken> {
        while self.needs.is_some() && until.is_none_or(|until| self.scan.at() < until) {
            match self.scan.step(file, &mut self.found) {
                Ok(()) => {}
                Err(Stop::Needs(range)) => {
                    self.needs = Some(range);
                    break;
                }
                Err(stop) => {
                    self.needs = None;
                    self.scan.finish(file, &mut self.found);
                    if self.found.header.is_none() && self.start == 0 {
                        return Err(match stop {
                            Stop::Broken(broken) => broken,
                            _ => Broken("The file ends before its tracks are known"),
                        });
                    }
                }
            }
        }
        Ok(())
    }
}

/// A place in a track from which packets are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Where the part of the file starts in which it lies.
    run: u64,
    /// The number of the packet in it.
    index: usize,
    /// From which packet on the setup counts that the reader has, or nothing if
    /// it is not known to have any.
    setup: Option<usize>,
}

/// What comes next in a track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// A packet.
    Packet(Packet),
    /// These bytes of the file have to be added first, at least.
    Needs(Range<u64>),
    /// Nothing.
    End,
}

/// How far the packets of a track are there.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reach {
    /// When the last packet that is there ends, in microseconds.
    pub until: i64,
    /// The bytes that are missing after it.
    pub needs: Option<Range<u64>>,
    /// Whether the track ends there.
    pub is_end: bool,
    /// From when on pictures have another width and height.
    pub sizes: Vec<(i64, (u32, u32))>,
}

/// A file with sound or moving pictures. Its bytes are added in any order and
/// are never copied, unless a packet was cut by the parts in which they came.
pub struct Movie {
    /// The bytes that are there.
    file: File,
    /// Whether all bytes are there that ever come.
    is_whole: bool,
    /// The parts that are read, in the order in which they lie in the file.
    /// None before the format is known.
    runs: Vec<Run>,
}

impl Movie {
    /// Starts with a file of which nothing is there. `length` is how many bytes
    /// it has, if that is known.
    pub fn new(length: Option<u64>) -> Movie {
        Movie {
            file: File::new(length),
            is_whole: false,
            runs: Vec::new(),
        }
    }

    /// Reads a file that is there as a whole.
    ///
    /// # Errors
    ///
    /// Fails when it holds nothing that can be played.
    pub fn open(bytes: impl Into<Arc<[u8]>>) -> Result<Movie, Broken> {
        let bytes = bytes.into();
        let mut movie = Movie::new(Some(bytes.len() as u64));
        movie.add(0, bytes)?;
        movie.finish()?;
        Ok(movie)
    }

    /// Adds bytes that lie at a place of the file and reads what they give.
    ///
    /// # Errors
    ///
    /// Fails when the file holds nothing that can be played.
    pub fn add(&mut self, at: u64, bytes: Arc<[u8]>) -> Result<(), Broken> {
        self.file.add(at, bytes);
        self.read()
    }

    /// Says that no more bytes come. What is missing at the end counts as cut
    /// off.
    ///
    /// # Errors
    ///
    /// Fails when the file holds nothing that can be played.
    pub fn finish(&mut self) -> Result<(), Broken> {
        self.is_whole = true;
        self.file.length = Some(self.file.end_from(0));
        self.read()
    }

    /// Returns the bytes that have to be added before more is known, at least.
    /// Before [`Movie::is_ready`] these are needed to play at all: they may lie
    /// at the end of the file.
    pub fn needs(&self) -> Option<Range<u64>> {
        if let Some(run) = self.runs.first() {
            return run.needs.clone();
        }
        let end = self.file.end_from(0);
        let is_whole = self.is_whole || self.file.length.is_some_and(|length| length <= end);
        (!is_whole).then_some(end..end + 16)
    }

    /// Reports whether the tracks are known.
    pub fn is_ready(&self) -> bool {
        self.header().is_some()
    }

    /// Returns the tracks that can be played, none before [`Movie::is_ready`].
    pub fn tracks(&self) -> &[Track] {
        self.header().map_or(&[], |header| &header.tracks)
    }

    /// Returns how long all lasts, in seconds. It is infinite if nobody knows,
    /// or not yet.
    pub fn duration(&self) -> f64 {
        let Some(run) = self.runs.first() else {
            return f64::INFINITY;
        };
        let said = self.header().and_then(|header| header.duration);
        let read = || {
            let is_over = run.needs.is_none() && run.scan.is_measured();
            let entries = run.found.lists.iter().flat_map(|list| &list.entries);
            is_over.then(|| entries.map(Entry::end).max().unwrap_or(0))
        };
        said.or_else(read)
            .map_or(f64::INFINITY, |length| length.max(0) as f64 / 1e6)
    }

    /// Takes the time of the last packet for the duration, as Chrome does, if the
    /// file does not say it, once all of them were read. Returns whether that changed something.
    pub fn settle(&mut self) -> bool {
        if self.duration().is_finite() || self.runs.iter().any(|run| run.needs.is_some()) {
            return false;
        }
        let lists = self.runs.iter().flat_map(|run| &run.found.lists);
        let entries = lists.flat_map(|list| &list.entries);
        let end = entries.map(|entry| entry.time).max();
        let run = self.runs.first_mut();
        let header = run.and_then(|run| run.found.header.as_mut());
        header.is_some_and(|header| {
            header.duration = end;
            end.is_some()
        })
    }

    /// Returns the place of the first packet of a track.
    pub fn first(&self) -> Place {
        Place {
            run: 0,
            index: 0,
            setup: Some(0),
        }
    }

    /// Returns the place of the last packet at or before a time from which a
    /// track can be decoded, or of the first packet if there is none. For sound
    /// the time should lie [`Track::warmup`] before what is wanted.
    ///
    /// # Errors
    ///
    /// Fails when bytes have to be added first, and returns at least which.
    pub fn seek(&mut self, track: u32, time: i64) -> Result<Place, Range<u64>> {
        let Some(list) = self.list(track) else {
            return Ok(self.first());
        };
        let index = self.jump(time)?;
        let mut place = Place {
            run: self.runs[index].start,
            index: 0,
            setup: None,
        };
        for run in self.runs[..=index].iter().rev() {
            let entries = &run.found.lists[list].entries;
            let end = entries.partition_point(|entry| entry.order <= time);
            let key = entries[..end]
                .iter()
                .rposition(|entry| entry.is_key && entry.time <= time);
            place.run = run.start;
            if let Some(key) = key {
                place.index = key;
                break;
            }
        }
        Ok(place)
    }

    /// Returns the packet at a place of a track and moves the place behind it.
    pub fn next(&self, track: u32, place: &mut Place) -> Next {
        let Some(list) = self.list(track) else {
            return match self.needs() {
                Some(range) => Next::Needs(range),
                None => Next::End,
            };
        };
        loop {
            let after = self.runs.partition_point(|run| run.start <= place.run);
            let Some(run) = after.checked_sub(1).map(|index| &self.runs[index]) else {
                return Next::End;
            };
            let own = &run.found.lists[list];
            if place.index < own.entries.len() {
                let mut packet = match own.packet(&self.file, place.index, track) {
                    Ok(packet) => packet,
                    Err(Stop::Needs(range)) => return Next::Needs(range),
                    Err(_) => return Next::End,
                };
                if let Some((from, setup)) = own.setup(place.index)
                    && place.setup != Some(*from)
                {
                    packet.setup = Some(setup.clone());
                    place.setup = Some(*from);
                }
                let near = own.entries[place.index..].iter().take(17);
                let order = near.map(|entry| entry.time).min().unwrap_or(packet.order);
                packet.order = packet.order.min(order);
                place.index += 1;
                return Next::Packet(packet);
            }
            let next = self.runs.get(after).map(|run| run.start);
            if next.is_some_and(|next| run.scan.at() >= next) {
                place.run = next.unwrap_or(0);
                place.index = 0;
                continue;
            }
            return match &run.needs {
                Some(range) => Next::Needs(range.clone()),
                None => Next::End,
            };
        }
    }

    /// Moves a place over the packets of a track that are there, but not over
    /// those that start after `most`, and notes in `reach` how far they go.
    pub fn pass(&self, track: u32, place: &mut Place, most: i64, reach: &mut Reach) {
        (reach.needs, reach.is_end) = (None, false);
        let Some(list) = self.list(track) else {
            reach.needs = self.needs();
            reach.is_end = reach.needs.is_none();
            return;
        };
        let codec = self.tracks()[list].codec;
        loop {
            let after = self.runs.partition_point(|run| run.start <= place.run);
            let Some(run) = after.checked_sub(1).map(|index| &self.runs[index]) else {
                reach.is_end = true;
                return;
            };
            let own = &run.found.lists[list];
            while let Some(entry) = own.entries.get(place.index) {
                if entry.order.max(reach.until) > most {
                    return;
                }
                match self.file.check(entry.at..entry.at + u64::from(entry.size)) {
                    Ok(()) => {}
                    Err(Stop::Needs(range)) => {
                        reach.needs = Some(range);
                        return;
                    }
                    Err(_) => {
                        reach.is_end = true;
                        return;
                    }
                }
                if entry.is_key {
                    let head = u64::from(entry.size).min(size::HEAD as u64);
                    let head = self.file.read(entry.at, head).ok();
                    let setup = own.setup(place.index);
                    let setup = setup.filter(|setup| setup.0 == place.index);
                    let found = match setup {
                        Some((_, setup)) => size::of_setup(codec, setup),
                        None => head.and_then(|head| size::of_key(codec, &head)),
                    };
                    let last = reach.sizes.last().map(|last| last.1);
                    if let Some(found) = found.filter(|found| Some(*found) != last) {
                        reach.sizes.push((entry.time, found));
                    }
                }
                if !entry.is_hidden {
                    reach.until = reach.until.max(entry.end());
                }
                place.index += 1;
            }
            let next = self.runs.get(after).map(|run| run.start);
            if next.is_some_and(|next| run.scan.at() >= next) {
                place.run = next.unwrap_or(0);
                place.index = 0;
                continue;
            }
            reach.needs = run.needs.clone();
            reach.is_end = run.needs.is_none();
            return;
        }
    }

    /// Counts the pictures or packets of a track that are shown from one time to
    /// before another, as far as they are known.
    pub fn count(&self, track: u32, times: Range<i64>) -> usize {
        let Some(list) = self.list(track) else {
            return 0;
        };
        let lists = self.runs.iter().map(|run| &run.found.lists[list]);
        lists
            .flat_map(|list| &list.entries)
            .filter(|entry| !entry.is_hidden && times.contains(&entry.time))
            .count()
    }

    /// Returns up to which byte all bytes from a place on are there.
    pub fn end_from(&self, at: u64) -> u64 {
        self.file.end_from(at)
    }

    /// Returns the parts of the file that are there.
    pub fn parts(&self) -> Vec<Range<u64>> {
        self.file.parts()
    }

    /// Forgets the bytes before the packets at places of tracks, as far as they
    /// were read. They have to be added again before they are played again.
    pub fn forget_before(&mut self, places: &[(u32, Place)]) {
        let first = |(track, place): &(u32, Place)| {
            let list = self.list(*track)?;
            let after = self.runs.partition_point(|run| run.start <= place.run);
            let run = &self.runs[after.checked_sub(1)?];
            let entry = run.found.lists[list].entries.get(place.index)?;
            Some(entry.at.min(run.scan.oldest()))
        };
        let first: Option<Vec<u64>> = places.iter().map(first).collect();
        if let Some(first) = first.and_then(|all| all.into_iter().min()) {
            self.file.drop_before(first);
        }
    }

    /// Returns what the file says before its packets.
    fn header(&self) -> Option<&Header> {
        self.runs.first()?.found.header.as_ref()
    }

    /// Returns the index of a track.
    fn list(&self, track: u32) -> Option<usize> {
        self.tracks().iter().position(|own| own.id == track)
    }

    /// Finds the part of the file in which a time lies.
    ///
    /// # Errors
    ///
    /// Fails when it is not read yet, and returns which bytes are needed.
    fn jump(&mut self, time: i64) -> Result<usize, Range<u64>> {
        let last = |run: &Run| {
            let entries = run.found.lists.iter().flat_map(|list| list.entries.last());
            entries.map(|entry| entry.order).max().unwrap_or(i64::MIN)
        };
        let is_in = |run: &Run| {
            let first = run.found.lists.iter().flat_map(|list| list.entries.first());
            first
                .map(|entry| entry.order)
                .min()
                .is_some_and(|first| first <= time)
        };
        let index = self.runs.iter().rposition(is_in).unwrap_or(0);
        let run = &self.runs[index];
        let Some(needs) = run.needs.clone().filter(|_| last(run) < time) else {
            return Ok(index);
        };
        let at = run.scan.at();
        if let Some(next) = self.runs.get(index + 1)
            && at >= next.start
        {
            return Ok(index);
        }
        let scan = &mut self.runs[0].scan;
        if let Err(Stop::Needs(range)) = scan.learn(&self.file) {
            return Err(range);
        }
        let jumps = scan.jumps();
        let end = jumps.partition_point(|jump| jump.0 <= time);
        let place = jumps[..end].last().map(|jump| jump.1);
        let Some(place) = place.filter(|place| *place > at) else {
            return Err(needs);
        };
        if self.runs.iter().all(|run| run.start != place) {
            let Some(scan) = self.runs[0].scan.fork(place) else {
                return Err(needs);
            };
            let lists = self.runs[0].found.lists.iter();
            let lists = lists.map(|list| crate::scan::List {
                prefix: list.prefix.clone(),
                ..Default::default()
            });
            let found = Found {
                header: None,
                lists: lists.collect(),
            };
            let after = self.runs.partition_point(|run| run.start < place);
            self.runs.insert(
                after,
                Run {
                    start: place,
                    scan,
                    found,
                    needs: Some(place..place + 1),
                },
            );
            let until = self.runs.get(after + 1).map(|run| run.start);
            let _ = self.runs[after].read(&self.file, until);
        }
        let after = self.runs.partition_point(|run| run.start < place);
        let run = &self.runs[after];
        match &run.needs {
            Some(range) if last(run) < time => Err(range.clone()),
            _ => Ok(after),
        }
    }

    /// Reads as much as there is.
    ///
    /// # Errors
    ///
    /// Fails when the file is broken before its tracks are known.
    fn read(&mut self) -> Result<(), Broken> {
        if self.runs.is_empty() {
            let Some(scan) = self.format()? else {
                return Ok(());
            };
            self.runs.push(Run {
                start: 0,
                scan,
                found: Found::default(),
                needs: Some(0..1),
            });
        }
        for index in 0..self.runs.len() {
            let until = self.runs.get(index + 1).map(|run| run.start);
            self.runs[index].read(&self.file, until)?;
        }
        Ok(())
    }

    /// Finds out the format from the first bytes. Returns nothing if there are
    /// too few of them.
    ///
    /// # Errors
    ///
    /// Fails when the file is empty.
    fn format(&self) -> Result<Option<Box<dyn Scan>>, Broken> {
        let mut at = 0;
        let bytes = loop {
            match self.file.read_most(at, 16) {
                Ok(bytes) if bytes.is_empty() => return Err(Broken("The file is empty")),
                Ok(bytes) if bytes.starts_with(b"ID3") && bytes.len() >= 10 => {
                    let size = bytes[6..10].iter();
                    let size = size.fold(0, |sum, byte| sum << 7 | u64::from(byte & 0x7f));
                    at += 10 + size;
                }
                Ok(bytes) if bytes.first() == Some(&0x47) || bytes.get(4) == Some(&0x47) => {
                    break match self.file.read_most(at, transport::START) {
                        Ok(bytes) if transport::is_start(&bytes) => {
                            return Err(Broken("Transport streams are not files"));
                        }
                        Err(Stop::Needs(_)) => return Ok(None),
                        _ => bytes,
                    };
                }
                Ok(bytes) => break bytes,
                Err(Stop::Needs(_)) => return Ok(None),
                Err(_) => return Err(Broken("The file is cut")),
            }
        };
        Ok(Some(match &bytes[..] {
            bytes if bytes.starts_with(b"fLaC") => Box::new(Flac::new(at)),
            _ if at > 0 => Box::new(Frames::new()),
            [0x1a, 0x45, 0xdf, 0xa3, ..] => Box::new(Webm::new(false)),
            bytes if bytes.starts_with(b"OggS") => Box::new(Ogg::default()),
            bytes if wave::is_start(bytes) => Box::new(Wave::default()),
            bytes if mp4::is_start(bytes) => Box::new(Mp4::new(false)),
            _ => Box::new(Frames::new()),
        }))
    }
}
