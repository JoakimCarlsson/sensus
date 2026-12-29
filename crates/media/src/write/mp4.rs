//! Writes MP4 in fragments, each of which starts with a key frame.

use super::{Form, Plan, delay, is_video};
use crate::{Codec, Content, Packet, Sample, Track};
use video::Meaning;

/// Units of a second for times of pictures.
const TICKS: u32 = 90_000;
/// Units of a second for the whole.
const WHOLE_TICKS: u32 = 1000;
/// How long fragments with sound only are, in microseconds.
const PART: i64 = 1_000_000;
/// The flags of a picture that needs others.
const NEEDS_OTHERS: u32 = 0x0101_0000;
/// The flags of a sample that needs no others.
const NEEDS_NONE: u32 = 0x0200_0000;

/// Makes a box.
fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let size: usize = parts.iter().map(|own| own.len()).sum();
    let mut made = Vec::with_capacity(size + 8);
    made.extend((size as u32 + 8).to_be_bytes());
    made.extend(name);
    parts.iter().for_each(|own| made.extend_from_slice(own));
    made
}

/// Writes numbers of 32 bits.
fn longs(numbers: &[u32]) -> Vec<u8> {
    let bytes = numbers.iter().flat_map(|own| own.to_be_bytes());
    bytes.collect()
}

/// Writes numbers of 16 bits.
fn shorts(numbers: &[u16]) -> Vec<u8> {
    let bytes = numbers.iter().flat_map(|own| own.to_be_bytes());
    bytes.collect()
}

/// Turns microseconds into units of a second, to the nearest.
fn ticks(micros: i64, rate: u32) -> i64 {
    let whole = i128::from(micros) * i128::from(rate);
    ((whole + 500_000).div_euclid(1_000_000)) as i64
}

/// Returns the units of a second in which the times of a track are.
fn rate_of(track: &Track) -> u32 {
    match track.content {
        Content::Audio { rate, .. } => rate.max(1),
        Content::Video { .. } => TICKS,
    }
}

/// Makes the box about how VP9 is compressed, from what the encoder says as far
/// as it says something.
fn vp9_setup(setup: &[u8], meaning: Meaning) -> Vec<u8> {
    match setup.len() {
        12.. => setup.to_vec(),
        8 => [&[1, 0, 0, 0], setup].concat(),
        _ => vec![
            1,
            0,
            0,
            0,
            0,
            10,
            0x82 | u8::from(meaning.is_full),
            meaning.primaries,
            meaning.transfer,
            meaning.matrix,
            0,
            0,
        ],
    }
}

/// Makes the box about how Opus is compressed from the header of a stream, which
/// has the lowest byte of numbers first.
fn opus_setup(head: &[u8]) -> Vec<u8> {
    let mut made = vec![0; 11];
    if let Some(head) = head.get(9..19) {
        made[1] = head[0];
        made[2..4].copy_from_slice(&[head[2], head[1]]);
        made[4..8].copy_from_slice(&[head[6], head[5], head[4], head[3]]);
        made[8..10].copy_from_slice(&[head[8], head[7]]);
        made[10] = head[9];
    }
    made
}

/// Describes how the samples of a track are compressed. Returns nothing for
/// codecs that are not written.
fn entry(track: &Track, has_sets: bool) -> Option<Vec<u8>> {
    let first = [0, 0, 0, 0, 0, 0, 0, 1];
    match track.content {
        Content::Video {
            width,
            height,
            meaning,
            ..
        } => {
            let (name, setup) = match track.codec {
                Codec::H264 if has_sets => (b"avc3", boxed(b"avcC", &[&track.setup])),
                Codec::H264 => (b"avc1", boxed(b"avcC", &[&track.setup])),
                Codec::Av1 => (b"av01", boxed(b"av1C", &[&track.setup])),
                Codec::Vp9 => (
                    b"vp09",
                    boxed(b"vpcC", &[&vp9_setup(&track.setup, meaning)]),
                ),
                _ => return None,
            };
            let size = shorts(&[width as u16, height as u16]);
            let place = longs(&[0x48_0000, 0x48_0000, 0]);
            let square = boxed(b"pasp", &[&longs(&[1, 1])]);
            let codes = [meaning.primaries, meaning.transfer, meaning.matrix].map(u16::from);
            let range = [u8::from(meaning.is_full) << 7];
            let color = boxed(b"colr", &[b"nclx", &shorts(&codes), &range]);
            Some(boxed(
                name,
                &[
                    &first,
                    &[0; 16],
                    &size,
                    &place,
                    &[0, 1],
                    &[0; 32],
                    &[0, 0x18, 0xff, 0xff],
                    &setup,
                    &square,
                    if meaning == Meaning::UNKNOWN {
                        &[]
                    } else {
                        &color
                    },
                ],
            ))
        }
        Content::Audio { rate, channels } => {
            let (name, setup) = match track.codec {
                Codec::Opus => (b"Opus", boxed(b"dOps", &[&opus_setup(&track.setup)])),
                Codec::Pcm(Sample::F32) => (b"fpcm", boxed(b"pcmC", &[&[0, 0, 0, 0, 1, 32]])),
                _ => return None,
            };
            let size = if track.codec == Codec::Opus { 16 } else { 32 };
            let shape = shorts(&[channels, size, 0, 0]);
            let rate = longs(&[u32::from(u16::try_from(rate).unwrap_or(0)) << 16]);
            Some(boxed(name, &[&first, &[0; 8], &shape, &rate, &setup]))
        }
    }
}

/// Packs the code of a language of three letters.
fn language(name: &str) -> u16 {
    let name = match name.as_bytes() {
        own if own.len() == 3 && own.iter().all(u8::is_ascii_lowercase) => own,
        _ => b"und",
    };
    name.iter()
        .fold(0, |sum, own| sum << 5 | u16::from(own - 0x60))
}

/// A packet of the fragment at hand.
struct Entry {
    /// When it starts, in units of its track.
    start: i64,
    /// How long it is by itself, in the same units.
    duration: i64,
    /// How many bytes it has.
    size: u32,
    /// Whether it needs no others.
    is_key: bool,
}

/// What one track has in the fragment at hand.
#[derive(Default)]
struct Lane {
    /// Its packets.
    entries: Vec<Entry>,
    /// Their bytes.
    data: Vec<u8>,
}

/// Writes a file.
pub struct Mp4 {
    /// What it is made of.
    plan: Plan,
    /// The fragments that were not taken.
    out: Vec<u8>,
    /// Whether something was taken.
    is_live: bool,
    /// What each track has in the fragment at hand.
    lanes: Vec<Lane>,
    /// When that starts, in microseconds.
    start: i64,
    /// How many fragments there are.
    count: u32,
}

impl Mp4 {
    /// Starts one.
    pub fn new(plan: Plan) -> Mp4 {
        Mp4 {
            lanes: plan.tracks.iter().map(|_| Lane::default()).collect(),
            plan,
            out: Vec::new(),
            is_live: false,
            start: 0,
            count: 0,
        }
    }

    /// Describes a track, whose end is at a time in microseconds or 0 if that is
    /// not known.
    fn track(&self, track: &Track, end: i64) -> Vec<u8> {
        let rate = rate_of(track);
        let long = |time: i64, rate: u32| ticks(time, rate).to_be_bytes();
        let square = longs(&[1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30]);
        let (handler, name, media_head, volume, size) = match track.content {
            Content::Video { width, height, .. } => (
                b"vide",
                &b"VideoHandler\0"[..],
                boxed(b"vmhd", &[&longs(&[1, 0, 0])]),
                0,
                longs(&[width << 16, height << 16]),
            ),
            Content::Audio { .. } => (
                b"soun",
                &b"SoundHandler\0"[..],
                boxed(b"smhd", &[&longs(&[0, 0])]),
                0x100,
                longs(&[0, 0]),
            ),
        };
        let head = boxed(
            b"tkhd",
            &[
                &[1, 0, 0, 3],
                &[0; 16],
                &longs(&[track.id, 0]),
                &long(end, WHOLE_TICKS),
                &[0; 8],
                &shorts(&[0, 0, volume, 0]),
                &square,
                &size,
            ],
        );
        let edits = boxed(b"elst", &[&longs(&[0, 1, 0, track.skip, 1 << 16])]);
        let edits = boxed(b"edts", &[&edits]);
        let length = if end > 0 { end + delay(track) } else { 0 };
        let media = boxed(
            b"mdhd",
            &[
                &[1, 0, 0, 0],
                &[0; 16],
                &longs(&[rate]),
                &long(length, rate),
                &shorts(&[language(&track.language), 0]),
            ],
        );
        let handler = boxed(b"hdlr", &[&[0; 8], handler, &[0; 12], name]);
        let here = boxed(b"url ", &[&longs(&[1])]);
        let data = boxed(b"dinf", &[&boxed(b"dref", &[&longs(&[0, 1]), &here])]);
        let entry = entry(track, self.plan.has_sets).unwrap_or_default();
        let entries = u32::from(!entry.is_empty());
        let mut table = boxed(b"stsd", &[&longs(&[0, entries]), &entry]);
        for (name, count) in [(b"stts", 2), (b"stsc", 2), (b"stsz", 3), (b"stco", 2)] {
            table.extend(boxed(name, &[&vec![0; 4 * count]]));
        }
        let inside = boxed(b"minf", &[&media_head, &data, &boxed(b"stbl", &[&table])]);
        let media = boxed(b"mdia", &[&media, &handler, &inside]);
        let edits = if track.skip > 0 { &edits[..] } else { &[] };
        boxed(b"trak", &[&head, edits, &media])
    }

    /// Returns all that is before the fragments, given when the file ends in
    /// microseconds or 0 if that is not known.
    fn head(&self, end: i64) -> Vec<u8> {
        let picture = self.plan.tracks.iter().find(|own| is_video(own));
        let brand: &[u8] = match picture.map(|own| own.codec) {
            Some(Codec::H264) if self.plan.has_sets => b"avc3",
            Some(Codec::H264) => b"avc1",
            Some(Codec::Av1) => b"av01",
            Some(Codec::Vp9) => b"vp09",
            _ => b"iso5",
        };
        let kind = boxed(
            b"ftyp",
            &[b"isom", &longs(&[512]), b"isomiso6iso2", brand, b"mp41"],
        );
        let duration = ticks(end, WHOLE_TICKS).to_be_bytes();
        let tracks = &self.plan.tracks;
        let next = tracks.iter().map(|own| own.id).max().unwrap_or(0) + 1;
        let square = longs(&[1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30]);
        let whole = boxed(
            b"mvhd",
            &[
                &[1, 0, 0, 0],
                &[0; 16],
                &longs(&[WHOLE_TICKS]),
                &duration,
                &longs(&[1 << 16, 1 << 24, 0, 0]),
                &square,
                &[0; 24],
                &longs(&[next]),
            ],
        );
        let own: Vec<u8> = tracks.iter().flat_map(|own| self.track(own, end)).collect();
        let mut more = Vec::new();
        if end > 0 {
            more = boxed(b"mehd", &[&[1, 0, 0, 0], &duration]);
        }
        for track in tracks {
            more.extend(boxed(b"trex", &[&longs(&[0, track.id, 1, 0, 0, 0])]));
        }
        [
            kind,
            boxed(b"moov", &[&whole, &own, &boxed(b"mvex", &[&more])]),
        ]
        .concat()
    }

    /// Writes the fragment at hand, up to a time in microseconds at which the last
    /// picture ends.
    fn close(&mut self, end: i64) {
        if self.lanes.iter().all(|own| own.entries.is_empty()) {
            return;
        }
        self.count += 1;
        let make = |mut place: u32| {
            let mut made = boxed(b"mfhd", &[&longs(&[0, self.count])]);
            for (lane, track) in self.lanes.iter().zip(&self.plan.tracks) {
                let Some(first) = lane.entries.first() else {
                    continue;
                };
                let is_video = is_video(track);
                let usual = if is_video { NEEDS_OTHERS } else { NEEDS_NONE };
                let head = boxed(b"tfhd", &[&longs(&[0x02_0020, track.id, usual])]);
                let start = (first.start as u64).to_be_bytes();
                let start = boxed(b"tfdt", &[&[1, 0, 0, 0], &start]);
                let is_marked = is_video && first.is_key;
                let mut run = longs(&[
                    0x301 | u32::from(is_marked) << 2,
                    lane.entries.len() as u32,
                    place,
                ]);
                if is_marked {
                    run.extend(NEEDS_NONE.to_be_bytes());
                }
                let ends = lane.entries[1..].iter().map(|own| Some(own.start));
                let ends = ends.chain([is_video.then(|| ticks(end, TICKS))]);
                for (own, end) in lane.entries.iter().zip(ends) {
                    let length = end.map_or(own.duration, |end| end - own.start);
                    run.extend(longs(&[length.max(0) as u32, own.size]));
                }
                place += lane.data.len() as u32;
                let run = boxed(b"trun", &[&run]);
                made.extend(boxed(b"traf", &[&head, &start, &run]));
            }
            boxed(b"moof", &[&made])
        };
        let size = make(0).len() as u32;
        self.out.extend(make(size + 8));
        let data: Vec<&[u8]> = self.lanes.iter().map(|own| own.data.as_slice()).collect();
        self.out.extend(boxed(b"mdat", &data));
        for lane in &mut self.lanes {
            lane.entries.clear();
            lane.data.clear();
        }
    }
}

impl Form for Mp4 {
    fn write(&mut self, packet: &Packet) {
        let tracks = &self.plan.tracks;
        let Some(at) = tracks.iter().position(|own| own.id == packet.track) else {
            return;
        };
        let track = &tracks[at];
        let is_due = match self.plan.has_pictures() {
            true => is_video(track) && packet.is_key,
            false => packet.time - self.start >= PART,
        };
        let rate = rate_of(track);
        let start = ticks(packet.time + delay(track), rate).max(0);
        let duration = ticks(packet.duration, rate);
        if is_due {
            let has_own = !self.lanes[at].entries.is_empty();
            if has_own {
                self.close(packet.time);
            }
            self.start = packet.time;
        }
        let lane = &mut self.lanes[at];
        let bytes = packet.bytes();
        lane.entries.push(Entry {
            start: lane
                .entries
                .last()
                .map_or(start, |own| start.max(own.start)),
            duration,
            size: bytes.len() as u32,
            is_key: packet.is_key,
        });
        lane.data.extend_from_slice(bytes);
    }

    fn take(&mut self) -> Vec<u8> {
        if self.out.is_empty() {
            return Vec::new();
        }
        let made = std::mem::take(&mut self.out);
        if std::mem::replace(&mut self.is_live, true) {
            return made;
        }
        [self.head(0), made].concat()
    }

    fn finish(&mut self, end: i64) -> Vec<u8> {
        self.close(end);
        let made = std::mem::take(&mut self.out);
        if self.is_live {
            return made;
        }
        [self.head(end), made].concat()
    }
}
