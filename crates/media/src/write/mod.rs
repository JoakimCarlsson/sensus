//! Writes WebM, Matroska and fragmented MP4 piece by piece, while the packets are
//! still being made.

mod mp4;
mod webm;

use std::collections::VecDeque;

use crate::{Content, Packet, Track};

/// How long packets of one track wait for those of the others, in microseconds.
const PATIENCE: i64 = 500_000;

/// The name that is written for who made the file.
const MAKER: &str = "Chrome";

/// A kind of file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    /// WebM.
    Webm,
    /// Matroska.
    Matroska,
    /// MP4 in fragments.
    Mp4,
}

/// What a file is made of.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The kind of the file.
    pub container: Container,
    /// The tracks, at most one of which has pictures.
    pub tracks: Vec<Track>,
    /// Whether pictures come with others that say how opaque they are.
    pub has_alpha: bool,
    /// Whether packets of H.264 have the parameter sets inside.
    pub has_sets: bool,
}

impl Plan {
    /// Reports whether there are pictures.
    fn has_pictures(&self) -> bool {
        self.tracks.iter().any(is_video)
    }
}

/// Reports whether a track has pictures.
fn is_video(track: &Track) -> bool {
    matches!(track.content, Content::Video { .. })
}

/// Returns how long the sound of a track is that is not heard at the start, in
/// microseconds.
fn delay(track: &Track) -> i64 {
    match track.content {
        Content::Audio { rate, .. } => i64::from(track.skip) * 1_000_000 / i64::from(rate.max(1)),
        Content::Video { .. } => 0,
    }
}

/// What writes the parts of a file.
trait Form: Send {
    /// Writes a packet. None of its track was later.
    fn write(&mut self, packet: &Packet);

    /// Returns what was written since the last time and is not changed anymore.
    fn take(&mut self) -> Vec<u8>;

    /// Ends the file at a time in microseconds and returns what was not taken
    /// yet.
    fn finish(&mut self, end: i64) -> Vec<u8>;
}

/// Writes a file. The packets of a track are in order, with times as
/// [`crate::Movie`] gives them; those of all tracks are brought in order here.
///
/// If nothing is taken before the end, the file also says how long it is and, as
/// far as the container has that, where its key frames are.
pub struct Writer {
    /// What writes the parts.
    form: Box<dyn Form>,
    /// The number of each track and its packets that wait for others.
    lanes: Vec<(u32, VecDeque<Packet>)>,
    /// Whether a packet was written.
    has_begun: bool,
    /// The latest time of a packet.
    newest: i64,
    /// When the last packet ends.
    end: i64,
}

impl Writer {
    /// Starts a file.
    pub fn new(plan: Plan) -> Writer {
        let lanes = plan.tracks.iter().map(|own| (own.id, VecDeque::new()));
        Writer {
            lanes: lanes.collect(),
            has_begun: false,
            newest: i64::MIN,
            end: 0,
            form: match plan.container {
                Container::Mp4 => Box::new(mp4::Mp4::new(plan)),
                _ => Box::new(webm::Webm::new(plan)),
            },
        }
    }

    /// Adds a packet. It is left out if there is no such track.
    pub fn push(&mut self, packet: Packet) {
        let lane = self.lanes.iter_mut().find(|own| own.0 == packet.track);
        let Some((_, lane)) = lane else { return };
        self.newest = self.newest.max(packet.time);
        self.end = self.end.max(packet.time + packet.duration);
        lane.push_back(packet);
        self.release(false);
    }

    /// Writes the packets before which no other can come.
    fn release(&mut self, is_end: bool) {
        loop {
            let is_full = self.lanes.iter().all(|own| !own.1.is_empty());
            let first = self.lanes.iter_mut().filter_map(|own| {
                let time = own.1.front()?.time;
                Some((time, &mut own.1))
            });
            let Some((time, lane)) = first.min_by_key(|own| own.0) else {
                return;
            };
            if !(is_full || is_end || self.newest - time >= PATIENCE) {
                return;
            }
            if let Some(packet) = lane.pop_front() {
                self.form.write(&packet);
                self.has_begun = true;
            }
        }
    }

    /// Reports whether a packet was written, and does not wait for others.
    pub fn has_begun(&self) -> bool {
        self.has_begun
    }

    /// Returns the bytes that follow those that were taken before. There may be
    /// none.
    pub fn take(&mut self) -> Vec<u8> {
        self.form.take()
    }

    /// Ends the file at a time in microseconds, up to which the last picture is
    /// shown, and returns the last bytes.
    pub fn finish(mut self, end: i64) -> Vec<u8> {
        self.release(true);
        self.form.finish(end.max(self.end))
    }
}
