//! Reads files that are written here.

use audio::Sound;
use audio::opus::encode::Settings;
use audio::opus::pieces::Pieces;
use media::write::{Container, Plan, Writer};
use media::{Codec, Content, Event, Kind, Movie, Next, Packet, Parser, Piece, Sample, Track};
use video::Meaning;

/// Returns bytes as a piece.
fn piece(bytes: Vec<u8>) -> Piece {
    let size = bytes.len();
    (bytes.into(), 0..size)
}

/// Returns a tone of some seconds in two channels.
fn tone(seconds: f32) -> Vec<Vec<f32>> {
    let count = (seconds * 48000.0) as usize;
    let own: Vec<f32> = (0..count).map(|n| (n as f32 * 0.05).sin() * 0.4).collect();
    vec![own.clone(), own]
}

/// Makes a track of Opus with its packets, of which the first starts so early
/// that the sound begins at 0.
fn sound(id: u32, seconds: f32) -> (Track, Vec<Packet>) {
    let settings = Settings::new(48000, 2);
    let mut pieces = Pieces::new(settings);
    let mut made = Vec::new();
    pieces.push(&tone(seconds), &mut made);
    pieces.finish(&mut made);
    let track = Track {
        id,
        codec: Codec::Opus,
        setup: settings.head(),
        content: Content::Audio {
            rate: 48000,
            channels: 2,
        },
        language: "eng".to_owned(),
        label: String::new(),
        is_default: true,
        skip: settings.skip() as u32,
        warmup: 80_000,
    };
    let packets = made.into_iter().map(|own| Packet {
        track: id,
        time: own.start as i64 * 125 / 6 - 6500,
        order: 0,
        duration: 20_000 - i64::from(own.excess) * 125 / 6,
        is_key: true,
        is_hidden: false,
        cut: (0, own.excess),
        alpha: None,
        setup: None,
        data: piece(own.data),
    });
    (track, packets.collect())
}

/// Makes a track of pictures that are no pictures.
fn pictures(id: u32, codec: Codec, count: i64, has_alpha: bool) -> (Track, Vec<Packet>) {
    let track = Track {
        id,
        codec,
        setup: Vec::new(),
        content: Content::Video {
            width: 320,
            height: 240,
            turns: 0,
            meaning: Meaning::UNKNOWN,
        },
        language: "eng".to_owned(),
        label: String::new(),
        is_default: true,
        skip: 0,
        warmup: 0,
    };
    let packets = (0..count).map(|n| Packet {
        track: id,
        time: n * 40_000,
        order: 0,
        duration: 0,
        is_key: n % 10 == 0,
        is_hidden: false,
        cut: (0, 0),
        alpha: has_alpha.then(|| piece(vec![n as u8; 9])),
        setup: None,
        data: piece(vec![n as u8; 30 + n as usize * 7]),
    });
    (track, packets.collect())
}

/// Writes tracks to a file that ends at a time, in one go or as it grows.
fn write(container: Container, given: &[(Track, Vec<Packet>)], end: i64, is_live: bool) -> Vec<u8> {
    let mut writer = Writer::new(Plan {
        container,
        tracks: given.iter().map(|own| own.0.clone()).collect(),
        has_alpha: given
            .iter()
            .flat_map(|own| &own.1)
            .any(|own| own.alpha.is_some()),
        has_sets: false,
    });
    let mut all: Vec<&Packet> = given.iter().flat_map(|own| &own.1).collect();
    all.sort_by_key(|own| own.time + if own.track == 1 { 60_000 } else { 0 });
    let mut made = Vec::new();
    for packet in all {
        writer.push(packet.clone());
        if is_live {
            made.extend(writer.take());
        }
    }
    made.extend(writer.finish(end));
    made
}

/// Checks that reading a file gives what was written, and returns it.
fn check(bytes: Vec<u8>, given: &[(Track, Vec<Packet>)], end: Option<i64>, slack: i64) -> Movie {
    let movie = Movie::open(bytes).expect("a file");
    assert_eq!(movie.tracks().len(), given.len());
    if let Some(end) = end {
        let away = movie.duration() * 1e6 - end as f64;
        assert!(away.abs() <= slack as f64, "{}", movie.duration());
    }
    for (track, packets) in given {
        let own = movie.tracks().iter().find(|own| own.id == track.id);
        let own = own.expect("the track");
        assert_eq!((own.codec, own.content), (track.codec, track.content));
        assert_eq!(own.skip, track.skip);
        assert_eq!(own.setup, track.setup);
        let mut place = movie.first();
        for packet in packets {
            let Next::Packet(read) = movie.next(track.id, &mut place) else {
                panic!("no packet at {}", packet.time);
            };
            assert_eq!(read.bytes(), packet.bytes());
            assert!(
                (read.time - packet.time).abs() <= slack,
                "{} {}",
                read.time,
                packet.time
            );
            assert_eq!(read.is_key, packet.is_key);
            let alpha = |own: &Packet| own.alpha.as_ref().map(|own| own.0[own.1.clone()].to_vec());
            assert_eq!(alpha(&read), alpha(packet));
        }
        assert!(!matches!(movie.next(track.id, &mut place), Next::Packet(_)));
    }
    movie
}

/// Checks that Media Source reads as many packets.
fn check_source(kind: &str, bytes: &[u8], given: &[(Track, Vec<Packet>)]) {
    let mut parser = Parser::new(&Kind::new(kind)).expect("a known kind");
    let mut events = Vec::new();
    for part in bytes.chunks(777) {
        parser.append(part, &mut events).expect("good data");
    }
    parser.flush(&mut events);
    let count = events
        .iter()
        .filter(|own| matches!(own, Event::Packet(_)))
        .count();
    assert_eq!(count, given.iter().map(|own| own.1.len()).sum::<usize>());
}

/// Checks that the sound of a file is as long as it was.
fn check_length(movie: &Movie, id: u32, seconds: f32) {
    let track = movie.tracks().iter().find(|own| own.id == id).expect("it");
    let mut decoder = media::open_audio(track).expect("a decoder");
    let (mut place, mut length) = (movie.first(), 0);
    while let Next::Packet(packet) = movie.next(id, &mut place) {
        let mut sound = Sound::default();
        decoder.decode(packet.bytes(), &mut sound).expect("sound");
        media::trim(&packet, track, 0, &mut sound);
        length += sound.len();
    }
    assert_eq!(length, (seconds * 48000.0) as usize);
}

/// Pictures and sound come back from WebM as they were.
#[test]
fn webm() {
    for has_alpha in [false, true] {
        let given = [pictures(1, Codec::Vp8, 57, has_alpha), sound(2, 2.21)];
        for is_live in [false, true] {
            for container in [Container::Webm, Container::Matroska] {
                let made = write(container, &given, 2_300_000, is_live);
                let end = (!is_live).then_some(2_300_000);
                check_source("video/webm", &made, &given);
                let movie = check(made, &given, end, 500);
                check_length(&movie, 2, 2.21);
            }
        }
    }
}

/// Sound alone comes back from WebM in clusters.
#[test]
fn webm_sound() {
    let given = [sound(1, 11.0)];
    for is_live in [false, true] {
        let made = write(Container::Webm, &given, 0, is_live);
        let clusters = made
            .windows(4)
            .filter(|own| *own == [0x1f, 0x43, 0xb6, 0x75]);
        assert_eq!(clusters.count(), 3);
        check(made, &given, (!is_live).then_some(11_000_000), 25_000);
    }
}

/// Samples that are not compressed come back from WebM.
#[test]
fn webm_plain() {
    let (mut track, _) = sound(1, 0.1);
    (track.codec, track.skip) = (Codec::Pcm(Sample::F32), 0);
    track.setup.clear();
    let packets = (0..20).map(|n| Packet {
        track: 1,
        time: n * 10_000,
        order: 0,
        duration: 10_000,
        is_key: true,
        is_hidden: false,
        cut: (0, 0),
        alpha: None,
        setup: None,
        data: piece(vec![n as u8; 480 * 8]),
    });
    let given = [(track, packets.collect())];
    let made = write(Container::Webm, &given, 200_000, false);
    check(made, &given, Some(200_000), 500);
}

/// Pictures and sound come back from MP4 as they were.
#[test]
fn mp4() {
    let given = [pictures(1, Codec::Vp9, 57, false), sound(2, 2.21)];
    for is_live in [false, true] {
        let made = write(Container::Mp4, &given, 2_300_000, is_live);
        let fragments = made.windows(4).filter(|own| *own == b"moof").count();
        assert_eq!(fragments, 6);
        check_source("video/mp4; codecs=\"vp09.00.10.08,opus\"", &made, &given);
        let end = (!is_live).then_some(2_300_000);
        let mut wanted = given.clone();
        wanted[0].0.setup = [&[1, 0, 0, 0, 0, 10, 0x82, 2, 2, 2, 0, 0][..]].concat();
        let movie = check(made, &wanted, end, 1000);
        check_length(&movie, 2, 2.21);
    }
}

/// A file without packets has its tracks.
#[test]
fn empty() {
    let (track, _) = sound(1, 0.1);
    for container in [Container::Webm, Container::Mp4] {
        let given = [(track.clone(), Vec::new())];
        let made = write(container, &given, 0, false);
        assert_eq!(Movie::open(made).expect("a file").tracks().len(), 1);
    }
}
