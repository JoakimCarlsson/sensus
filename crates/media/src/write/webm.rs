//! Writes WebM and Matroska.

use super::{Container, Form, MAKER, Plan, delay, is_video};
use crate::webm::id;
use crate::{Codec, Content, Packet, Sample, Track};

/// How long a cluster gets at most if there are pictures, in milliseconds. The
/// times in it have 16 bits.
const LONGEST: i64 = 30_000;
/// How long it gets if there is only sound.
const LONGEST_SOUND: i64 = 5000;
/// How long decoders of Opus need before a jump, in nanoseconds.
const PREROLL: u64 = 80_000_000;
/// A size that is not known, in eight bytes.
const UNKNOWN: [u8; 8] = [1, 255, 255, 255, 255, 255, 255, 255];

/// Adds the number of an element.
fn put_id(out: &mut Vec<u8>, id: u32) {
    let bytes = id.to_be_bytes();
    out.extend(&bytes[id.leading_zeros() as usize / 8..]);
}

/// Returns a size in eight bytes.
fn long_size(size: usize) -> [u8; 8] {
    (size as u64 | 1 << 56).to_be_bytes()
}

/// Adds an element with its content.
fn put(out: &mut Vec<u8>, id: u32, parts: &[&[u8]]) {
    put_id(out, id);
    let size: usize = parts.iter().map(|own| own.len()).sum();
    match size {
        0..=0x7e => out.push(0x80 | size as u8),
        0x7f..=0x3ffe => out.extend((size as u16 | 0x4000).to_be_bytes()),
        _ => out.extend(long_size(size)),
    }
    parts.iter().for_each(|own| out.extend_from_slice(own));
}

/// Adds an element with a whole number.
fn put_number(out: &mut Vec<u8>, id: u32, number: u64) {
    let bytes = number.to_be_bytes();
    let start = (number.leading_zeros() as usize / 8).min(7);
    put(out, id, &[&bytes[start..]]);
}

/// Adds an element with a fraction.
fn put_real(out: &mut Vec<u8>, id: u32, number: f64) {
    put(out, id, &[&number.to_be_bytes()]);
}

/// Turns microseconds into milliseconds, to the nearest.
fn millis(micros: i64) -> i64 {
    (micros + 500).div_euclid(1000)
}

/// Returns the name of a codec.
fn name(codec: Codec) -> &'static str {
    match codec {
        Codec::Av1 => "V_AV1",
        Codec::Vp9 => "V_VP9",
        Codec::Vp8 => "V_VP8",
        Codec::H264 => "V_MPEG4/ISO/AVC",
        Codec::Aac => "A_AAC",
        Codec::Mp3 => "A_MPEG/L3",
        Codec::Opus => "A_OPUS",
        Codec::Vorbis => "A_VORBIS",
        Codec::Flac => "A_FLAC",
        Codec::Pcm(Sample::F32 | Sample::F64) => "A_PCM/FLOAT/IEEE",
        Codec::Pcm(_) => "A_PCM/INT/LIT",
    }
}

/// Describes a track.
fn describe(track: &Track, has_alpha: bool) -> Vec<u8> {
    let mut made = Vec::new();
    put_number(&mut made, 0xd7, track.id.into());
    put_number(&mut made, 0x73c5, track.id.into());
    put_number(&mut made, 0x83, if is_video(track) { 1 } else { 2 });
    put_number(&mut made, 0x9c, 0);
    let language = match track.language.as_str() {
        "" => "und",
        own => own,
    };
    put(&mut made, 0x22_b59c, &[language.as_bytes()]);
    put(&mut made, 0x86, &[name(track.codec).as_bytes()]);
    if !track.setup.is_empty() && track.codec != Codec::Vp9 {
        put(&mut made, 0x63a2, &[&track.setup]);
    }
    if track.codec == Codec::Opus {
        put_number(&mut made, 0x56aa, delay(track) as u64 * 1000);
        put_number(&mut made, 0x56bb, PREROLL);
    }
    let mut more = Vec::new();
    match track.content {
        Content::Video { width, height, .. } => {
            if has_alpha {
                put_number(&mut made, 0x55ee, 1);
                put_number(&mut more, 0x53c0, 1);
            }
            put_number(&mut more, 0xb0, width.into());
            put_number(&mut more, 0xba, height.into());
            put(&mut made, 0xe0, &[&more]);
        }
        Content::Audio { rate, channels } => {
            put_real(&mut more, 0xb5, rate.into());
            put_number(&mut more, 0x9f, channels.into());
            let bits = match track.codec {
                Codec::Pcm(Sample::U8 | Sample::ALaw | Sample::MuLaw) => 8,
                Codec::Pcm(Sample::I16) => 16,
                Codec::Pcm(Sample::I24) => 24,
                Codec::Pcm(Sample::I32 | Sample::F32) => 32,
                Codec::Pcm(Sample::F64) => 64,
                _ => 0,
            };
            if bits > 0 {
                put_number(&mut more, 0x6264, bits);
            }
            put(&mut made, 0xe1, &[&more]);
        }
    }
    made
}

/// A cluster that is being written.
struct Cluster {
    /// Where its size is, unless that was taken.
    size: Option<usize>,
    /// Its time in milliseconds.
    time: i64,
}

/// Writes a file.
pub struct Webm {
    /// What it is made of.
    plan: Plan,
    /// The clusters that were not taken.
    out: Vec<u8>,
    /// Whether something was taken.
    is_live: bool,
    /// The last cluster.
    cluster: Option<Cluster>,
    /// The times of clusters and where they are behind the first.
    cues: Vec<(i64, usize)>,
    /// The time of the last picture in milliseconds.
    last: i64,
}

impl Webm {
    /// Starts one.
    pub fn new(plan: Plan) -> Webm {
        Webm {
            plan,
            out: Vec::new(),
            is_live: false,
            cluster: None,
            cues: Vec::new(),
            last: 0,
        }
    }

    /// Returns all that is before the clusters: for a file that goes on, or for
    /// one with a duration in milliseconds and known sizes of the clusters and of
    /// the cues behind them.
    fn head(&self, whole: Option<(f64, usize, usize)>) -> Vec<u8> {
        let mut made = Vec::new();
        for (id, number) in [(0x4286, 1), (0x42f7, 1), (0x42f2, 4), (0x42f3, 8)] {
            put_number(&mut made, id, number);
        }
        let kind: &[u8] = match self.plan.container {
            Container::Matroska => b"matroska",
            _ => b"webm",
        };
        put(&mut made, id::DOC_TYPE, &[kind]);
        put_number(&mut made, 0x4287, 4);
        put_number(&mut made, 0x4285, 2);
        let mut head = Vec::new();
        put(&mut head, id::EBML, &[&made]);

        let mut info = Vec::new();
        put_number(&mut info, id::TIMECODE_SCALE, 1_000_000);
        if let Some((duration, ..)) = whole {
            put_real(&mut info, id::DURATION, duration);
        }
        put(&mut info, 0x4d80, &[MAKER.as_bytes()]);
        put(&mut info, 0x5741, &[MAKER.as_bytes()]);
        let mut parts = Vec::new();
        put(&mut parts, id::INFO, &[&info]);
        let tracks_at = parts.len();
        let mut tracks = Vec::new();
        for track in &self.plan.tracks {
            put(&mut tracks, 0xae, &[&describe(track, self.plan.has_alpha)]);
        }
        put(&mut parts, id::TRACKS, &[&tracks]);

        let mut places = vec![(id::INFO, 0), (id::TRACKS, tracks_at)];
        if let Some((_, clusters, _)) = whole {
            places.push((id::CUES, parts.len() + clusters));
        }
        let seeks = |before: usize| {
            let mut made = Vec::new();
            for (id, place) in &places {
                let mut own = Vec::new();
                put(&mut own, id::SEEK_ID, &[&id.to_be_bytes()]);
                let place = ((before + place) as u64).to_be_bytes();
                put(&mut own, id::SEEK_POSITION, &[&place]);
                put(&mut made, id::SEEK, &[&own]);
            }
            let mut whole = Vec::new();
            put(&mut whole, id::SEEK_HEAD, &[&made]);
            whole
        };
        let seeks = seeks(seeks(0).len());

        put_id(&mut head, id::SEGMENT);
        let before = seeks.len() + parts.len();
        head.extend(whole.map_or(UNKNOWN, |own| long_size(before + own.1 + own.2)));
        head.extend(seeks);
        head.extend(parts);
        head
    }

    /// Notes the size of the last cluster if it can still be written.
    fn close(&mut self) {
        if let Some(at) = self.cluster.take().and_then(|own| own.size) {
            let size = long_size(self.out.len() - at - 8);
            self.out[at..at + 8].copy_from_slice(&size);
        }
    }

    /// Starts a cluster at a time.
    fn open(&mut self, time: i64) {
        self.close();
        self.cues.push((time, self.out.len()));
        put_id(&mut self.out, id::CLUSTER);
        self.cluster = Some(Cluster {
            size: Some(self.out.len()),
            time,
        });
        self.out.extend(UNKNOWN);
        put_number(&mut self.out, id::TIMECODE, time as u64);
    }

    /// Writes where the clusters are, given how much is before the first.
    fn cues(&self, before: usize) -> Vec<u8> {
        let first = self.plan.tracks.iter().find(|own| is_video(own));
        let track = first.or(self.plan.tracks.first()).map_or(1, |own| own.id);
        let mut made = Vec::new();
        for (time, place) in &self.cues {
            let mut at = Vec::new();
            put_number(&mut at, 0xf7, track.into());
            let place = ((before + place) as u64).to_be_bytes();
            put(&mut at, id::CUE_CLUSTER, &[&place]);
            let mut point = Vec::new();
            put_number(&mut point, id::CUE_TIME, *time as u64);
            put(&mut point, id::CUE_PLACE, &[&at]);
            put(&mut made, id::CUE_POINT, &[&point]);
        }
        let mut whole = Vec::new();
        put(&mut whole, id::CUES, &[&made]);
        whole
    }
}

impl Form for Webm {
    fn write(&mut self, packet: &Packet) {
        let tracks = &self.plan.tracks;
        let Some(track) = tracks.iter().find(|own| own.id == packet.track) else {
            return;
        };
        let has_pictures = self.plan.has_pictures();
        let is_picture = is_video(track);
        let time = millis(packet.time + delay(track)).max(0);
        let rate = match track.content {
            Content::Audio { rate, .. } => u64::from(rate.max(1)),
            Content::Video { .. } => 1,
        };
        let longest = if has_pictures { LONGEST } else { LONGEST_SOUND };
        let is_new = self.cluster.as_ref().is_none_or(|own| {
            (is_picture && packet.is_key && time > own.time) || time - own.time >= longest
        });
        if is_new {
            self.open(time);
        }
        let start = self.cluster.as_ref().map_or(0, |own| own.time);
        let away = (time - start).clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        let [high, low] = away.to_be_bytes();
        let number = 0x80 | packet.track as u8;
        let is_simple = packet.alpha.is_none() && packet.cut.1 == 0;
        if is_simple {
            let flags = if packet.is_key { 0x80 } else { 0 };
            let head = [number, high, low, flags];
            put(&mut self.out, id::SIMPLE_BLOCK, &[&head, packet.bytes()]);
        } else {
            let mut group = Vec::new();
            put(
                &mut group,
                id::BLOCK,
                &[&[number, high, low, 0], packet.bytes()],
            );
            if let Some((bytes, range)) = &packet.alpha {
                let mut more = Vec::new();
                put_number(&mut more, id::ADD_ID, 1);
                put(&mut more, id::ADDITIONAL, &[&bytes[range.clone()]]);
                let mut all = Vec::new();
                put(&mut all, id::MORE, &[&more]);
                put(&mut group, id::ADDITIONS, &[&all]);
            }
            if !packet.is_key {
                let away = (self.last - time).clamp(i16::MIN.into(), -1) as i16;
                put(&mut group, id::REFERENCE, &[&away.to_be_bytes()]);
            }
            if packet.cut.1 > 0 {
                let nanos = u64::from(packet.cut.1) * 1_000_000_000 / rate;
                put(&mut group, id::DISCARD, &[&nanos.to_be_bytes()]);
            }
            put(&mut self.out, id::BLOCK_GROUP, &[&group]);
        }
        if is_picture {
            self.last = time;
        }
    }

    fn take(&mut self) -> Vec<u8> {
        if self.out.is_empty() {
            return Vec::new();
        }
        let made = std::mem::take(&mut self.out);
        if let Some(cluster) = &mut self.cluster {
            cluster.size = None;
        }
        if std::mem::replace(&mut self.is_live, true) {
            return made;
        }
        [self.head(None), made].concat()
    }

    fn finish(&mut self, end: i64) -> Vec<u8> {
        self.close();
        let clusters = std::mem::take(&mut self.out);
        if self.is_live {
            return clusters;
        }
        let duration = end as f64 / 1000.0;
        let size = self.cues(0).len();
        let before = self.head(Some((duration, clusters.len(), size)));
        let front = before
            .windows(4)
            .position(|own| own == id::SEGMENT.to_be_bytes());
        let cues = self.cues(before.len() - front.unwrap_or(0) - 12);
        [before, clusters, cues].concat()
    }
}
