//! What an element plays: a file that is loaded or what a `MediaSource` keeps.
//! The threads that decode it share it with the page.

use super::spans::Spans;
use super::stock::{Side, Spot as Kept, Step, Stock};
use crate::shared::lock;
use media::{Movie, Next, Place, Reach, Track};
use std::ops::Range;
use std::sync::{Arc, Mutex, MutexGuard};

/// The content of a reel.
pub enum Content {
    /// A file.
    File(Movie),
    /// What programs append.
    Stock(Stock),
}

/// What is played, for several threads.
pub struct Reel(Mutex<Content>);

/// A place from which packets are read.
#[derive(Clone)]
pub enum Spot {
    /// In a file, with what the decoder of the next packet has to know.
    File(Place, Arc<Track>),
    /// In what programs append.
    Stock(Kept),
}

/// How far a side of a file was looked at.
#[derive(Default)]
pub struct Scout {
    /// The place, unless it has to be found.
    pub place: Option<Place>,
    /// How far packets are there from the place on where it began.
    pub reach: Reach,
    /// The size of the pictures that were found first.
    first: Option<(u32, u32)>,
}

impl Scout {
    /// Lets the place be found anew.
    pub fn forget(&mut self) {
        (self.place, self.reach) = (None, Reach::default());
    }
}

impl Reel {
    /// Makes one.
    pub fn new(content: Content) -> Arc<Reel> {
        Arc::new(Reel(Mutex::new(content)))
    }

    /// Returns the content.
    pub fn open(&self) -> MutexGuard<'_, Content> {
        lock(&self.0)
    }

    /// Does something with what programs append, if it is that.
    pub fn with_stock<R>(&self, work: impl FnOnce(&mut Stock) -> R) -> Option<R> {
        match &mut *self.open() {
            Content::Stock(stock) => Some(work(stock)),
            Content::File(_) => None,
        }
    }
}

/// Returns the track of a file that is played on a side: the first one of those
/// to choose when nobody does, or the first.
fn chosen(movie: &Movie, side: Side) -> Option<&Track> {
    let of_side = || movie.tracks().iter().filter(|own| Side::of(own) == side);
    of_side().find(|own| own.is_default).or(of_side().next())
}

impl Content {
    /// Returns the track that is played on a side.
    pub fn track(&self, side: Side) -> Option<Arc<Track>> {
        match self {
            Content::File(movie) => chosen(movie, side).map(|track| Arc::new(track.clone())),
            Content::Stock(stock) => stock.track(side),
        }
    }

    /// Reports whether there is a track on a side.
    pub fn has(&self, side: Side) -> bool {
        match self {
            Content::File(movie) => chosen(movie, side).is_some(),
            Content::Stock(stock) => stock.track(side).is_some(),
        }
    }

    /// Reports whether the tracks are known.
    pub fn is_ready(&self) -> bool {
        match self {
            Content::File(movie) => movie.is_ready(),
            Content::Stock(stock) => stock.is_ready(),
        }
    }

    /// Returns the first byte of a file that is missing before its tracks are
    /// known.
    pub fn needs(&self) -> Option<u64> {
        match self {
            Content::File(movie) => movie.needs().map(|needs| needs.start),
            Content::Stock(_) => None,
        }
    }

    /// Returns the width and height at which pictures are shown at a time, as
    /// far as a scout looked.
    pub fn size(&self, time: i64, scout: &Scout) -> Option<(u32, u32)> {
        let (now, first, track) = match self {
            Content::Stock(stock) => stock.size(time)?,
            Content::File(movie) => {
                let sizes = &scout.reach.sizes;
                let next = sizes.partition_point(|own| own.0 <= time);
                let now = sizes.get(next.saturating_sub(1)).map(|own| own.1);
                (
                    now,
                    scout.first,
                    Arc::new(chosen(movie, Side::Pictures)?.clone()),
                )
            }
        };
        let media::Content::Video {
            width,
            height,
            turns,
            ..
        } = track.content
        else {
            return None;
        };
        let (Some(now), Some(first)) = (now, track.coded_size().or(first)) else {
            return Some((width, height));
        };
        let turned = |(width, height)| match turns % 2 {
            1 => (height, width),
            _ => (width, height),
        };
        let (now, first): ((u32, u32), (u32, u32)) = (turned(now), turned(first));
        let scaled = |shown: u32, now: u32, first: u32| match now == first {
            true => shown,
            false => (f64::from(shown) * f64::from(now) / f64::from(first.max(1))).round() as u32,
        };
        Some((
            scaled(width, now.0, first.0),
            scaled(height, now.1, first.1),
        ))
    }

    /// Returns how long all lasts, in seconds.
    pub fn duration(&self) -> f64 {
        match self {
            Content::File(movie) => movie.duration(),
            Content::Stock(stock) => stock.duration,
        }
    }

    /// Returns a number that changes when what was read may not be right anymore.
    pub fn edition(&self) -> u64 {
        match self {
            Content::File(_) => 0,
            Content::Stock(stock) => stock.edition,
        }
    }

    /// Returns the place from which a side can be decoded for a time.
    pub fn seek(&mut self, side: Side, time: i64) -> Option<Spot> {
        match self {
            Content::File(movie) => {
                let track = Arc::new(chosen(movie, side)?.clone());
                let place = movie.seek(track.id, time).ok()?;
                Some(Spot::File(place, track))
            }
            Content::Stock(stock) => stock.seek(side, time.max(0)).map(Spot::Stock),
        }
    }

    /// Returns the next packet of a side and moves the place behind it.
    pub fn next(&self, side: Side, spot: &mut Spot) -> Step {
        match (self, spot) {
            (Content::File(movie), Spot::File(place, track)) => match movie.next(track.id, place) {
                Next::Packet(packet) => {
                    if let Some(setup) = &packet.setup
                        && track.setup[..] != setup[..]
                    {
                        Arc::make_mut(track).setup = setup.to_vec();
                    }
                    Step::Packet(packet, Arc::clone(track))
                }
                Next::Needs(_) => Step::Missing,
                Next::End => Step::End,
            },
            (Content::Stock(stock), Spot::Stock(spot)) => stock.next(side, spot),
            _ => Step::End,
        }
    }

    /// Looks how far a side goes from a time on, but no farther than `most`.
    /// Returns when what follows without a gap ends, which is never at the end
    /// of the track, or nothing if there is nothing for the time.
    pub fn look(&mut self, side: Side, time: i64, most: i64, scout: &mut Scout) -> Option<i64> {
        let movie = match self {
            Content::Stock(stock) => {
                let until = stock.reach(side, time)?;
                let is_end = stock.is_ended() && until >= super::spans::micros(stock.last().1);
                return Some(if is_end { i64::MAX } else { until });
            }
            Content::File(movie) => movie,
        };
        let track = chosen(movie, side)?.id;
        if scout.place.is_none() {
            match movie.seek(track, time) {
                Ok(place) => {
                    scout.place = Some(place);
                    scout.reach = Reach {
                        until: i64::MIN,
                        ..Reach::default()
                    };
                }
                Err(needs) => {
                    scout.reach.needs = Some(needs);
                    return None;
                }
            }
        }
        let place = scout.place.as_mut()?;
        movie.pass(track, place, most, &mut scout.reach);
        scout.first = scout.first.or(scout.reach.sizes.first().map(|own| own.1));
        if scout.reach.is_end {
            return Some(i64::MAX);
        }
        (scout.reach.until > time).then_some(scout.reach.until)
    }

    /// Counts the pictures that are shown from one time to before another.
    pub fn count(&self, times: Range<i64>) -> usize {
        match self {
            Content::File(movie) => match chosen(movie, Side::Pictures) {
                Some(track) => movie.count(track.id, times),
                None => 0,
            },
            Content::Stock(stock) => stock.count(times),
        }
    }

    /// Returns the times that can be played, of a file of `length` bytes. As
    /// Chrome does, it takes all seconds of a file for equally long.
    pub fn buffered(&self, length: Option<u64>) -> Spans {
        let movie = match self {
            Content::Stock(stock) => return stock.buffered(),
            Content::File(movie) => movie,
        };
        let duration = movie.duration();
        let (Some(length), true) = (length, duration.is_finite()) else {
            return Spans::default();
        };
        let time = |at: u64| match at as f64 / length.max(1) as f64 {
            share if share < 0.01 => 0,
            share if share > 0.99 => super::spans::micros(duration),
            share => (share * (duration * 1e3).floor()) as i64 * 1000,
        };
        let mut made = Spans::default();
        for part in movie.parts() {
            let (start, end) = (time(part.start), time(part.end));
            if start < end {
                made.add(start, end, 0);
            }
        }
        made
    }
}
