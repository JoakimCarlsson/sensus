//! What containers of sound and video say about themselves. Nothing is
//! decoded: only the duration and the size of the picture are read.

/// What a file of sound or video says about itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    /// How long it is in seconds, or infinity if it does not say.
    pub duration: f64,
    /// How wide its picture is; 0 without one.
    pub width: u32,
    /// How high its picture is.
    pub height: u32,
}

impl Probe {
    /// Describes sound of a length.
    fn sound(duration: f64) -> Probe {
        Probe {
            duration,
            width: 0,
            height: 0,
        }
    }
}

/// Reads what a file says about itself. Returns nothing if it is of no known
/// kind or broken.
pub fn probe(bytes: &[u8]) -> Option<Probe> {
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return webm(bytes);
    }
    if bytes.get(4..8) == Some(b"ftyp") {
        return mp4(bytes);
    }
    if bytes.starts_with(b"OggS") {
        return ogg(bytes);
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return wav(bytes);
    }
    if bytes.starts_with(b"fLaC") {
        return flac(bytes);
    }
    mp3(bytes)
}

/// Reads a number whose highest byte comes first, of at most 8 bytes.
fn big(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

/// Reads a number whose lowest byte comes first, of at most 8 bytes.
fn little(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .rev()
        .fold(0, |sum, byte| sum << 8 | u64::from(*byte))
}

/// Reads a number of some bytes at a place, highest byte first.
fn big_at(bytes: &[u8], at: usize, size: usize) -> Option<u64> {
    bytes.get(at..at.checked_add(size)?).map(big)
}

/// Reads a number of some bytes at a place, lowest byte first.
fn little_at(bytes: &[u8], at: usize, size: usize) -> Option<u64> {
    bytes.get(at..at.checked_add(size)?).map(little)
}

/// Reads a WAVE file.
fn wav(bytes: &[u8]) -> Option<Probe> {
    let mut at = 12;
    let mut rate = 0;
    while let Some(kind) = bytes.get(at..at + 4) {
        let size = little_at(bytes, at + 4, 4)? as usize;
        if kind == b"fmt " {
            rate = little_at(bytes, at + 16, 4)?;
        }
        if kind == b"data" {
            let size = size.min(bytes.len() - (at + 8));
            return (rate > 0).then(|| Probe::sound(size as f64 / rate as f64));
        }
        at = at.checked_add(8 + size + (size & 1))?;
    }
    None
}

/// Reads a FLAC file.
fn flac(bytes: &[u8]) -> Option<Probe> {
    let packed = big_at(bytes, 18, 8)?;
    let rate = packed >> 44;
    let samples = packed & 0xf_ffff_ffff;
    (rate > 0).then(|| Probe::sound(samples as f64 / rate as f64))
}

/// Reads an Ogg file, of which only sound can be played.
fn ogg(bytes: &[u8]) -> Option<Probe> {
    let mut at = 0;
    let mut stream: Option<(u64, f64, u64)> = None;
    let mut last = 0;
    while bytes.get(at..at + 4) == Some(b"OggS") {
        let flags = *bytes.get(at + 5)?;
        let granule = little_at(bytes, at + 6, 8)?;
        let serial = little_at(bytes, at + 14, 4)?;
        let count = usize::from(*bytes.get(at + 26)?);
        let table = bytes.get(at + 27..at + 27 + count)?;
        let length: usize = table.iter().map(|size| usize::from(*size)).sum();
        let start = at + 27 + count;
        let payload = &bytes[start.min(bytes.len())..(start + length).min(bytes.len())];
        if flags & 2 != 0 && stream.is_none() {
            if payload.starts_with(b"\x01vorbis") {
                let rate = little_at(payload, 12, 4)?;
                stream = Some((serial, rate as f64, 0));
            } else if payload.starts_with(b"OpusHead") {
                let skip = little_at(payload, 10, 2)?;
                stream = Some((serial, 48000.0, skip));
            }
        }
        if stream.is_some_and(|own| own.0 == serial) && granule != u64::MAX {
            last = granule;
        }
        at = start + length;
    }
    let (_, rate, skip) = stream?;
    (rate > 0.0).then(|| Probe::sound(last.saturating_sub(skip) as f64 / rate))
}

/// A frame of an MPEG audio file.
struct Frame {
    /// How many bytes it has.
    length: usize,
    /// How long it is in seconds.
    duration: f64,
}

/// Reads the header of a frame of MPEG audio.
fn frame(bytes: &[u8], at: usize) -> Option<Frame> {
    let head = bytes.get(at..at + 4)?;
    if head[0] != 0xff || head[1] & 0xe0 != 0xe0 {
        return None;
    }
    let version = (head[1] >> 3) & 3;
    let layer = 4 - ((head[1] >> 1) & 3);
    let speed = usize::from(head[2] >> 4);
    let rate = usize::from((head[2] >> 2) & 3);
    let padding = usize::from((head[2] >> 1) & 1);
    if version == 1 || layer == 4 || speed == 0 || speed == 15 || rate == 3 {
        return None;
    }
    let is_first = version == 3;
    let speeds: [usize; 15] = match (is_first, layer) {
        (true, 1) => [
            0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
        ],
        (true, 2) => [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
        ],
        (true, _) => [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ],
        (false, 1) => [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
        ],
        (false, _) => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    };
    let shift = match version {
        3 => 1,
        2 => 2,
        _ => 4,
    };
    let hertz = [44100, 48000, 32000][rate] / shift;
    let bits = speeds[speed] * 1000;
    let samples = match layer {
        1 => 384,
        3 if !is_first => 576,
        _ => 1152,
    };
    let length = match layer {
        1 => (12 * bits / hertz + padding) * 4,
        _ => samples / 8 * bits / hertz + padding,
    };
    Some(Frame {
        length: length.max(4),
        duration: samples as f64 / hertz as f64,
    })
}

/// Reads an MPEG audio file by going over its frames.
fn mp3(bytes: &[u8]) -> Option<Probe> {
    let mut at = 0;
    if bytes.starts_with(b"ID3") {
        let size = bytes.get(6..10)?;
        let size = size
            .iter()
            .fold(0, |sum, byte| sum << 7 | usize::from(*byte & 0x7f));
        at = size + 10;
        while bytes.get(at) == Some(&0) {
            at += 1;
        }
    }
    frame(bytes, at)?;
    let mut duration = 0.0;
    while let Some(found) = frame(bytes, at) {
        duration += found.duration;
        at += found.length;
    }
    Some(Probe::sound(duration))
}

/// Returns the boxes of an MP4 file or of a box: their kind and content.
fn boxes(bytes: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut found = Vec::new();
    let mut at = 0;
    while let (Some(size), Some(kind)) = (big_at(bytes, at, 4), bytes.get(at + 4..at + 8)) {
        let (head, size) = match size {
            1 => (16, big_at(bytes, at + 8, 8).unwrap_or(0)),
            0 => (8, (bytes.len() - at) as u64),
            _ => (8, size),
        };
        if size < head as u64 || at + head > bytes.len() {
            break;
        }
        let end = at.saturating_add(size as usize).min(bytes.len());
        found.push((kind, &bytes[at + head..end]));
        at = end;
    }
    found
}

/// Returns the content of the first box of a kind.
fn inside<'a>(bytes: &'a [u8], wanted: &[u8]) -> Option<&'a [u8]> {
    let mut all = boxes(bytes).into_iter();
    all.find(|(kind, _)| *kind == wanted).map(|found| found.1)
}

/// Reads an MP4 file.
fn mp4(bytes: &[u8]) -> Option<Probe> {
    let movie = inside(bytes, b"moov")?;
    let header = inside(movie, b"mvhd")?;
    let is_long = header.first() == Some(&1);
    let (scale, length) = match is_long {
        true => (big_at(header, 20, 4)?, big_at(header, 24, 8)?),
        false => (big_at(header, 12, 4)?, big_at(header, 16, 4)?),
    };
    if scale == 0 {
        return None;
    }
    let fragments = inside(movie, b"mvex").and_then(|own| inside(own, b"mehd"));
    let length = match fragments {
        Some(own) if length == 0 => big_at(own, 4, if own.first() == Some(&1) { 8 } else { 4 })?,
        _ => length,
    };
    let mut made = Probe::sound(length as f64 / scale as f64);
    if length == 0 {
        made.duration = f64::INFINITY;
    }
    for (kind, track) in boxes(movie) {
        if kind != b"trak" {
            continue;
        }
        let handler = inside(track, b"mdia").and_then(|media| inside(media, b"hdlr"));
        if handler.and_then(|handler| handler.get(8..12)) != Some(b"vide") {
            continue;
        }
        let head = inside(track, b"tkhd")?;
        let at = if head.first() == Some(&1) { 88 } else { 76 };
        made.width = (big_at(head, at, 4)? >> 16) as u32;
        made.height = (big_at(head, at + 4, 4)? >> 16) as u32;
    }
    Some(made)
}

/// Reads a number of variable length of a WebM file. Returns it with its mark,
/// without it and how many bytes it takes.
fn variable(bytes: &[u8], at: usize) -> Option<(u64, u64, usize)> {
    let first = *bytes.get(at)?;
    let size = first.leading_zeros() as usize + 1;
    if size > 8 {
        return None;
    }
    let marked = big_at(bytes, at, size)?;
    let plain = marked & !(1 << (7 * size));
    Some((marked, plain, size))
}

/// Reads a WebM file. Elements that hold others are entered and the rest
/// skipped, so that lengths that are not known do no harm.
fn webm(bytes: &[u8]) -> Option<Probe> {
    const ENTERED: [u64; 8] = [
        0x1853_8067,
        0x1549_a966,
        0x1654_ae6b,
        0xae,
        0xe0,
        0x1f43_b675,
        0xa0,
        0x114d_9b74,
    ];
    let mut at = 0;
    let mut scale = 1_000_000.0;
    let mut length = None;
    let mut pixels = (0, 0);
    let mut shown = (0, 0);
    let mut has_tracks = false;
    while let Some((id, _, head)) = variable(bytes, at) {
        let Some((_, size, more)) = variable(bytes, at + head) else {
            break;
        };
        let start = at + head + more;
        if ENTERED.contains(&id) {
            at = start;
            continue;
        }
        let end = start.saturating_add(usize::try_from(size).unwrap_or(usize::MAX));
        let Some(content) = bytes.get(start..end) else {
            break;
        };
        let whole = || big(&content[..content.len().min(8)]);
        match id {
            0x2a_d7b1 => scale = whole() as f64,
            0x4489 => {
                length = match content.len() {
                    4 => Some(f64::from(f32::from_bits(whole() as u32))),
                    8 => Some(f64::from_bits(whole())),
                    _ => None,
                };
            }
            0x83 => has_tracks = true,
            0xb0 => pixels.0 = whole() as u32,
            0xba => pixels.1 = whole() as u32,
            0x54b0 => shown.0 = whole() as u32,
            0x54ba => shown.1 = whole() as u32,
            _ => {}
        }
        at = end;
    }
    let (width, height) = match shown {
        (0, _) | (_, 0) => pixels,
        _ => shown,
    };
    has_tracks.then(|| Probe {
        duration: length.map_or(f64::INFINITY, |length| length * scale / 1e9),
        width,
        height,
    })
}
