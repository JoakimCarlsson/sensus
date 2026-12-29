//! Reads small files that are made here.

use std::sync::Arc;

use media::{Answer, Codec, Event, Kind, Movie, Next, Packet, Parser};

/// Makes a box of MP4.
fn boxed(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let content = parts.concat();
    let size = content.len() as u32 + 8;
    [&size.to_be_bytes()[..], name, &content].concat()
}

/// Writes numbers of 32 bits, highest byte first.
fn longs(numbers: &[u32]) -> Vec<u8> {
    numbers
        .iter()
        .flat_map(|number| number.to_be_bytes())
        .collect()
}

/// Makes the `trak` box of a track of AAC with 44100 samples in a second.
fn trak(edits: &[u8], tables: &[&[u8]]) -> Vec<u8> {
    let config = [0u8, 0, 0, 0, 3, 22, 0, 1, 0, 4, 17, 0x40, 0x15];
    let config = [&config[..], &[0; 11], &[5, 2, 0x12, 0x10]].concat();
    let sound = [&[0; 6][..], &[0, 1], &[0; 8], &[0, 2, 0, 16], &[0; 4]].concat();
    let rate = longs(&[44100 << 16]);
    let entry = boxed(b"mp4a", &[&sound, &rate, &boxed(b"esds", &[&config])]);
    let described = boxed(b"stsd", &[&longs(&[0, 1]), &entry]);
    let tables = boxed(b"stbl", &[&described, &tables.concat()]);
    let media = boxed(
        b"mdia",
        &[
            &boxed(b"mdhd", &[&longs(&[0, 0, 0, 44100, 3000, 0x55c4_0000])]),
            &boxed(b"hdlr", &[&longs(&[0, 0]), b"soun", &[0; 13]]),
            &boxed(b"minf", &[&tables]),
        ],
    );
    let place = longs(&[1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30, 0, 0]);
    let head = [longs(&[1, 0, 0, 7, 0, 0, 0, 0, 0, 0]), place].concat();
    boxed(b"trak", &[&boxed(b"tkhd", &[&head]), edits, &media])
}

/// Makes the `mvhd` box of a movie with 1000 units in a second.
fn mvhd() -> Vec<u8> {
    let place = longs(&[1 << 16, 0, 0, 0, 1 << 16, 0, 0, 0, 1 << 30]);
    let more = [0; 28];
    boxed(
        b"mvhd",
        &[&longs(&[0, 0, 0, 1000, 45, 0, 0, 0, 0]), &place, &more],
    )
}

/// Makes an MP4 file with three packets of AAC, of which the first is there for
/// the decoder only. The `moov` box is at the end.
fn mp4() -> Vec<u8> {
    let head = boxed(b"ftyp", &[b"isom\0\0\0\0"]);
    let data = boxed(b"mdat", &[&[1; 10], &[2; 20], &[3; 30]]);
    let edits = boxed(
        b"edts",
        &[&boxed(b"elst", &[&longs(&[0, 1, 45, 1024, 1 << 16])])],
    );
    let tables = [
        boxed(b"stts", &[&longs(&[0, 2, 2, 1024, 1, 952])]),
        boxed(b"stsc", &[&longs(&[0, 1, 1, 3, 1])]),
        boxed(b"stsz", &[&longs(&[0, 0, 3, 10, 20, 30])]),
        boxed(b"stco", &[&longs(&[0, 1, head.len() as u32 + 8])]),
    ];
    let tables: Vec<&[u8]> = tables.iter().map(Vec::as_slice).collect();
    let moov = boxed(b"moov", &[&mvhd(), &trak(&edits, &tables)]);
    [head, data, moov].concat()
}

/// Makes a stream of MP4 fragments for Media Source with two packets in each.
fn fragments() -> Vec<u8> {
    let empty = [b"stts", b"stsc", b"stco"].map(|name| boxed(name, &[&longs(&[0, 0])]));
    let sizes = boxed(b"stsz", &[&longs(&[0, 0, 0])]);
    let tables = [&empty[0][..], &empty[1], &empty[2], &sizes];
    let more = boxed(
        b"mvex",
        &[&boxed(b"trex", &[&longs(&[0, 7, 1, 1024, 0, 0])])],
    );
    let mut made = boxed(b"ftyp", &[b"iso5\0\0\0\0"]);
    made.extend(boxed(b"moov", &[&mvhd(), &trak(&[], &tables), &more]));
    for index in 0..3u32 {
        let run = |offset| boxed(b"trun", &[&longs(&[0x201, 2, offset, 5, 6])]);
        let whole = |offset| {
            let head = boxed(b"tfhd", &[&longs(&[0x2_0000, 7])]);
            let time = boxed(b"tfdt", &[&longs(&[0, index * 2048])]);
            boxed(b"moof", &[&boxed(b"traf", &[&head, &time, &run(offset)])])
        };
        let offset = whole(0).len() as u32 + 8;
        made.extend(whole(offset));
        made.extend(boxed(b"mdat", &[&[index as u8; 11]]));
    }
    made
}

/// Makes an element of WebM.
fn element(id: u32, content: &[u8]) -> Vec<u8> {
    let id = id.to_be_bytes();
    let start = id.iter().position(|byte| *byte != 0).unwrap_or(3);
    let size = (content.len() as u32 | 1 << 28).to_be_bytes();
    [&id[start..], &size, content].concat()
}

/// Makes a WebM file with pictures of VP8 and a key frame at the start of each
/// of its four clusters.
fn webm() -> Vec<u8> {
    let picture = [element(0xb0, &[1, 64]), element(0xba, &[240])].concat();
    let track = [
        element(0xd7, &[1]),
        element(0x83, &[1]),
        element(0x86, b"V_VP8"),
        element(0xe0, &picture),
    ];
    let mut segment = element(0x1549_a966, &element(0x4489, &400f32.to_be_bytes()));
    segment.extend(element(0x1654_ae6b, &element(0xae, &track.concat())));
    for index in 0..4u8 {
        let mut cluster = element(0xe7, &(u16::from(index) * 100).to_be_bytes());
        cluster.extend(element(0xa3, &[0x81, 0, 0, 0x80, index, 1, 2]));
        cluster.extend(element(0xa3, &[0x81, 0, 40, 0, index, 3]));
        segment.extend(element(0x1f43_b675, &cluster));
    }
    let head = element(0x1a45_dfa3, &element(0x4282, b"webm"));
    [head, element(0x1853_8067, &segment)].concat()
}

/// Makes a frame of ADTS with some bytes.
fn adts(content: &[u8]) -> Vec<u8> {
    let size = content.len() + 7;
    let head = [
        0xff,
        0xf1,
        0x50,
        0x80 | (size >> 11) as u8,
        (size >> 3) as u8,
        (size << 5) as u8 | 0x1f,
        0xfc,
    ];
    [&head, content].concat()
}

/// Makes a WAVE file with 16 bits in a sample.
fn wave(frames: u32) -> Vec<u8> {
    let size = frames * 4;
    let mut made = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0".to_vec();
    made.extend(8000u32.to_le_bytes());
    made.extend(32000u32.to_le_bytes());
    made.extend(b"\x04\0\x10\0data");
    made.extend(size.to_le_bytes());
    made.extend((0..size).map(|index| index as u8));
    made
}

/// Returns all packets of the first track.
fn packets(movie: &Movie) -> Vec<Packet> {
    let mut place = movie.first();
    let mut found = Vec::new();
    while let Next::Packet(packet) = movie.next(movie.tracks()[0].id, &mut place) {
        found.push(packet);
    }
    found
}

/// Reads a stream in pieces of a size. Packets own only their bytes then, so
/// that they can be compared.
fn events(kind: &str, bytes: &[u8], size: usize) -> Vec<Event> {
    let mut parser = Parser::new(&Kind::new(kind)).expect("a kind for Media Source");
    let mut found = Vec::new();
    for piece in bytes.chunks(size) {
        parser.append(piece, &mut found).expect("a good stream");
    }
    for event in &mut found {
        if let Event::Packet(packet) = event {
            packet.data = (packet.bytes().into(), 0..packet.bytes().len());
        }
    }
    found
}

/// Edit lists cut the first packets, and a short last packet cuts its end.
#[test]
fn edits_are_applied() {
    let movie = Movie::open(mp4()).unwrap();
    let track = &movie.tracks()[0];
    assert_eq!((track.id, track.codec, track.skip), (7, Codec::Aac, 1024));
    assert_eq!(track.setup, [0x12, 0x10]);
    let found = packets(&movie);
    let sizes: Vec<usize> = found.iter().map(|packet| packet.bytes().len()).collect();
    assert_eq!(sizes, [10, 20, 30]);
    let times: Vec<i64> = found.iter().map(|packet| packet.time).collect();
    assert_eq!(times, [-23220, 0, 23220]);
    assert!(found[0].is_hidden && !found[1].is_hidden);
    assert_eq!(found[2].cut, (0, 72));
}

/// A file whose `moov` box is at the end asks for it before all else.
#[test]
fn only_what_is_needed_is_loaded() {
    let bytes = mp4();
    let mut movie = Movie::new(Some(bytes.len() as u64));
    let mut loaded = 0;
    while !movie.is_ready() {
        let range = movie.needs().unwrap();
        loaded += range.end - range.start;
        let part = Arc::from(&bytes[range.start as usize..range.end as usize]);
        movie.add(range.start, part).unwrap();
    }
    assert!(loaded < bytes.len() as u64 - 40);
    let mut place = movie.first();
    assert!(matches!(movie.next(7, &mut place), Next::Needs(_)));
}

/// Streams of Media Source give the same wherever they are cut.
#[test]
fn cuts_do_not_matter() {
    let frames = [adts(&[1; 9]), adts(&[2; 30]), adts(&[3; 5])].concat();
    for (kind, bytes, count) in [
        ("video/mp4", fragments(), 6),
        ("video/webm", webm(), 8),
        ("audio/aac", frames, 3),
    ] {
        let whole = events(kind, &bytes, bytes.len());
        assert!(matches!(whole[0], Event::Start { .. }));
        assert_eq!(whole.len(), count + 1, "{kind}");
        for size in 1..60 {
            assert_eq!(events(kind, &bytes, size), whole, "{kind} {size}");
        }
    }
}

/// A parser refuses broken streams and what is no fragment, until it is reset.
#[test]
fn broken_streams_are_refused() {
    let mut found = Vec::new();
    let mut parser = Parser::new(&Kind::new("video/mp4")).unwrap();
    assert!(parser.append(&mp4(), &mut found).is_err());
    assert!(parser.append(&fragments(), &mut found).is_err());
    parser.reset();
    assert!(parser.append(&fragments(), &mut found).is_ok());
    assert_eq!(found.len(), 7);
}

/// Jumps lead to the key frame before a time.
#[test]
fn jumps_find_key_frames() {
    let mut movie = Movie::open(webm()).unwrap();
    assert_eq!(movie.duration(), 0.4);
    for (time, key) in [(0, 0), (99_000, 0), (100_000, 100_000), (399_000, 300_000)] {
        let mut place = movie.seek(1, time).unwrap();
        let Next::Packet(packet) = movie.next(1, &mut place) else {
            panic!("there is no packet at {time}");
        };
        assert_eq!((packet.time, packet.is_key), (key, true));
    }
}

/// Plain samples are split into packets, and a cut file is as long as what is
/// left of it.
#[test]
fn samples_are_split() {
    let mut bytes = wave(4000);
    let movie = Movie::open(bytes.clone()).unwrap();
    assert_eq!(movie.duration(), 0.5);
    let sum: usize = packets(&movie)
        .iter()
        .map(|packet| packet.bytes().len())
        .sum();
    assert_eq!(sum, 16000);
    bytes.truncate(44 + 8000);
    assert_eq!(Movie::open(bytes).unwrap().duration(), 0.25);
}

/// Files without packets that can be played are errors.
#[test]
fn other_files_are_refused() {
    assert!(Movie::open(&b""[..]).is_err());
    assert!(Movie::open(&b"<!doctype html><p>This is no movie"[..]).is_err());
    assert!(Movie::open(boxed(b"ftyp", &[b"isom"])).is_err());
}

/// Damaged files never panic.
#[test]
fn damage_does_no_harm() {
    for bytes in [mp4(), fragments(), webm(), wave(9)] {
        for at in 0..bytes.len() {
            for value in [0, 0x7f, 0xff, bytes[at] ^ 1] {
                let mut broken = bytes.clone();
                broken[at] = value;
                for kind in ["video/mp4", "video/webm"] {
                    let mut parser = Parser::new(&Kind::new(kind)).unwrap();
                    let _ = parser.append(&broken, &mut Vec::new());
                }
                if let Ok(movie) = Movie::open(broken) {
                    packets(&movie);
                }
            }
        }
    }
}

/// Types are answered as Chrome does.
#[test]
fn types_are_answered() {
    for (kind, answer, is_source) in [
        ("video/mp4", Answer::Maybe, false),
        (
            "video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"",
            Answer::Probably,
            true,
        ),
        ("video/mp4; codecs=\"avc1.58001E\"", Answer::Maybe, true),
        ("video/webm; codecs=\"vp9, opus\"", Answer::Probably, true),
        ("video/webm; codecs=\"mp4a.40.2\"", Answer::No, false),
        ("audio/mpeg", Answer::Probably, true),
        ("video/nonsense", Answer::No, false),
    ] {
        let read = Kind::new(kind);
        assert_eq!(
            (read.answer(), read.is_source()),
            (answer, is_source),
            "{kind}"
        );
    }
}
