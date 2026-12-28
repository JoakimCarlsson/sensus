//! Playlists and the transport streams they name.

use media::playlist::{self, Playlist};
use media::{Codec, Event, Kind, Parser};

/// Makes a packet of a transport stream. What is missing is filled in front.
fn packet(id: u16, number: u8, is_start: bool, content: &[u8]) -> Vec<u8> {
    let first = (id >> 8) as u8 | u8::from(is_start) << 6;
    let mut made = vec![0x47, first, id as u8, 0x30 | number & 15];
    let filled = 183 - content.len();
    made.push(filled as u8);
    if filled > 0 {
        made.push(0);
        made.resize(4 + 1 + filled, 0xff);
    }
    made.extend_from_slice(content);
    made
}

/// Makes the tables of a program whose sound is in the packets with number 257.
fn tables() -> Vec<u8> {
    let programs = [0, 0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe1, 0, 0, 0, 0, 0];
    let program = [
        0, 2, 0xb0, 18, 0, 1, 0xc1, 0, 0, 0xe1, 1, 0xf0, 0, 0x0f, 0xe1, 1, 0xf0, 0, 0, 0, 0, 0,
    ];
    [
        packet(0, 0, true, &programs),
        packet(256, 0, true, &program),
    ]
    .concat()
}

/// Makes a packet with a frame of AAC, 48000 samples a second, for a time in ticks.
fn sound(number: u8, time: u64) -> Vec<u8> {
    let time = time & 0x1_ffff_ffff;
    let frame = [0xff, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, 1, 2, 3, 4];
    let mut piece = vec![0, 0, 1, 0xc0, 0, 8 + frame.len() as u8, 0x80, 0x80, 5];
    piece.extend([
        0x21 | (time >> 29) as u8 & 14,
        (time >> 22) as u8,
        1 | (time >> 14) as u8,
        (time >> 7) as u8,
        1 | (time << 1) as u8,
    ]);
    piece.extend(frame);
    packet(257, number, true, &piece)
}

/// Reads a stream in pieces and returns the codecs and the times of its packets.
fn read(stream: &[u8], size: usize) -> (Vec<Codec>, Vec<i64>) {
    let mut parser = Parser::new(&Kind::new("video/mp2t; codecs=\"mp4a.40.2\"")).unwrap();
    let mut events = Vec::new();
    for piece in stream.chunks(size) {
        parser.append(piece, &mut events).unwrap();
    }
    parser.flush(&mut events);
    let (mut codecs, mut times) = (Vec::new(), Vec::new());
    for event in events {
        match event {
            Event::Start { tracks, .. } => codecs.extend(tracks.iter().map(|own| own.codec)),
            Event::Packet(packet) => times.push(packet.time),
        }
    }
    (codecs, times)
}

/// Times go on where their 33 bits start again, however the bytes are cut and
/// though some stand between packets.
#[test]
fn transport_streams_wrap() {
    let mut stream = tables();
    for number in 0..4 {
        if number == 2 {
            stream.extend([1, 2, 3]);
        }
        let ticks = (1 << 33) - 1920 + 1920 * u64::from(number);
        stream.extend(sound(number, ticks));
    }
    let (codecs, times) = read(&stream, stream.len());
    assert_eq!(codecs, [Codec::Aac]);
    assert_eq!(times.len(), 4);
    let steps: Vec<i64> = times.windows(2).map(|own| own[1] - own[0]).collect();
    assert!(steps.iter().all(|step| (21_332..=21_335).contains(step)));
    assert_eq!(read(&stream, 7), (codecs, times));
}

/// Parts know their bytes, keys, breaks and names.
#[test]
fn playlists_list_parts() {
    let text = "#EXTM3U\n#EXT-X-VERSION:8\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:7\n\
                #EXT-X-DEFINE:NAME=\"n\",VALUE=\"x\"\n#EXT-X-MAP:URI=\"i\",BYTERANGE=\"9@1\"\n\
                #EXTINF:4,\r\n#EXT-X-BYTERANGE:10@5\n{$n}.ts\n#EXTINF:3.5,a\n\
                #EXT-X-BYTERANGE:20\nx.ts\n#EXT-X-DISCONTINUITY\n\
                #EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXT-X-GAP\n#EXTINF:1\nz,1.ts\n\
                #EXT-X-ENDLIST\n";
    let Ok(Playlist::Parts(parts)) = playlist::read(text, None) else {
        panic!("the parts are not read");
    };
    assert_eq!(parts.duration(), Some(8_500_000));
    let [first, second, third] = &parts.list[..] else {
        panic!("there are three parts");
    };
    assert_eq!((&*first.address, first.number), ("x.ts", 7));
    assert_eq!((&first.range, &second.range), (&Some(5..15), &Some(15..35)));
    assert_eq!(first.start.as_ref().unwrap().range, Some(1..10));
    assert_eq!((second.era, third.era, third.is_gap), (0, 1, true));
    let key = third.key.as_ref().unwrap();
    assert_eq!(key.first(third)[15], 9);
}

/// What Chrome does not play is refused.
#[test]
fn broken_playlists_are_refused() {
    let head = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n";
    for text in [
        "",
        "#EXTM3U\n",
        "#EXTM3U\n#EXTINF:2,\na.ts\n",
        &format!("{head}a.ts\n"),
        &format!("{head}#EXTINF:9,\na.ts\n"),
        &format!("{head}#EXTINF:2,\n#EXT-X-BYTERANGE:5\na.ts\n"),
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,AUDIO=\"a\"\na.m3u8\n",
    ] {
        assert!(playlist::read(text, None).is_err(), "{text}");
    }
}

/// Variants are ordered by speed, without those nothing can play, and lead to
/// their sound.
#[test]
fn variants_are_chosen() {
    let text = "#EXTM3U\n\
                #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"b\",URI=\"b.m3u8\"\n\
                #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"a\",DEFAULT=YES,URI=\"a.m3u8\"\n\
                #EXT-X-STREAM-INF:BANDWIDTH=9,CODECS=\"avc1.42E01E,mp4a.40.2\",AUDIO=\"g\"\n9\n\
                #EXT-X-STREAM-INF:BANDWIDTH=3,CODECS=\"hvc1.1.6.L93.B0\"\n3\n\
                #EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"mp4a.40.2\"\n1\n\
                #EXT-X-STREAM-INF:BANDWIDTH=5\n5\n";
    let Ok(Playlist::Choice(choice)) = playlist::read(text, None) else {
        panic!("the variants are not read");
    };
    let all = choice.playable();
    let names: Vec<&str> = all.iter().map(|own| own.address.as_str()).collect();
    assert_eq!(names, ["5", "9"]);
    let sound = |name| choice.sound(all[1], name).unwrap().name.as_str();
    assert_eq!((sound(None), sound(Some("b"))), ("a", "b"));
    assert!(choice.sound(all[0], None).is_none());
}
