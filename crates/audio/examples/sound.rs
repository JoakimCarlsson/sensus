//! Decodes files of the formats whose decoders are tested here, to compare them
//! with others: `sound FILE [OUT]` writes floats of all channels in turns,
//! `sound --time FILE...` tells how fast decoding is, `sound --damage COUNT
//! FILE...` decodes damaged versions.
//!
//! It reads Ogg with Opus or Vorbis, FLAC and the `.bit` files of the Opus test
//! vectors, of which it checks the state of the entropy decoder as well.

use audio::{Broken, Decode, Sound, flac, opus, vorbis};
use std::time::Instant;

/// The packets of a file with what decodes them.
struct Track {
    /// The decoder.
    decoder: Box<dyn Decode>,
    /// The packets.
    packets: Vec<Vec<u8>>,
}

/// Splits an Ogg file into the packets of its first stream.
fn ogg(data: &[u8]) -> Vec<Vec<u8>> {
    let (mut at, mut serial) = (0, None);
    let mut packets = vec![Vec::new()];
    while let Some(page) = data.get(at..).filter(|page| page.len() > 27) {
        if !page.starts_with(b"OggS") {
            at += 1;
            continue;
        }
        let count = usize::from(page[26]);
        let Some(sizes) = page.get(27..27 + count) else {
            break;
        };
        let mut from = 27 + count;
        let ours = *serial.get_or_insert(page[14..18].to_vec()) == page[14..18];
        for &size in sizes {
            let part = page.get(from..from + usize::from(size)).unwrap_or(&[]);
            from += usize::from(size);
            if ours {
                if let Some(last) = packets.last_mut() {
                    last.extend_from_slice(part);
                }
                if size < 255 {
                    packets.push(Vec::new());
                }
            }
        }
        at += from;
    }
    packets.pop();
    packets
}

/// Joins packets with their lengths in front, as Matroska does.
fn lace(packets: &[Vec<u8>]) -> Vec<u8> {
    let mut setup = vec![packets.len() as u8 - 1];
    for packet in &packets[..packets.len() - 1] {
        setup.extend(std::iter::repeat_n(255, packet.len() / 255));
        setup.push((packet.len() % 255) as u8);
    }
    setup.extend(packets.concat());
    setup
}

/// Finds the packets of a file and their decoder.
fn open(data: &[u8]) -> Result<Track, Broken> {
    if !data.starts_with(b"OggS") {
        let (setup, start) = flac_setup(data).unwrap_or((&[0; 34], 0));
        let info = flac::Info::new(setup)?;
        return Ok(Track {
            decoder: Box::new(flac::Decoder::new(setup)?),
            packets: flac::Frames::new(data.get(start..).unwrap_or(&[]), info)
                .map(|frame| frame.data.to_vec())
                .collect(),
        });
    }
    let mut packets = ogg(data);
    let head = packets.first().ok_or(Broken("empty file"))?;
    if head.starts_with(b"OpusHead") {
        let decoder = Box::new(opus::Decoder::new(head)?);
        packets.drain(..packets.len().min(2));
        Ok(Track { decoder, packets })
    } else {
        let setup = lace(packets.get(..3).ok_or(Broken("too few headers"))?);
        packets.drain(..3);
        Ok(Track {
            decoder: Box::new(vorbis::Decoder::new(&setup)?),
            packets,
        })
    }
}

/// Returns the STREAMINFO of a FLAC file and where its frames start.
fn flac_setup(data: &[u8]) -> Option<(&[u8], usize)> {
    let mut at = data.starts_with(b"fLaC").then_some(4)?;
    loop {
        let head = data.get(at..at + 4)?;
        at += 4 + u32::from_be_bytes([0, head[1], head[2], head[3]]) as usize;
        if head[0] & 0x80 != 0 {
            return Some((data.get(8..42)?, at));
        }
    }
}

/// Decodes a whole track and counts broken packets.
fn decode(track: &mut Track) -> (Sound, usize) {
    let (mut sound, mut broken) = (Sound::default(), 0);
    for packet in &track.packets {
        broken += usize::from(track.decoder.decode(packet, &mut sound).is_err());
    }
    (sound, broken)
}

/// Returns the samples of all channels in turns.
fn turns(sound: &Sound) -> Vec<f32> {
    (0..sound.len())
        .flat_map(|n| sound.channels.iter().map(move |channel| channel[n]))
        .collect()
}

/// Decodes a track whose rate and channels may change, to the samples of all
/// channels in turns.
fn whole(track: &mut Track) -> Vec<f32> {
    let (mut all, mut broken, mut kind) = (Vec::new(), 0, (0, 0));
    for packet in &track.packets {
        let mut sound = Sound::default();
        broken += usize::from(track.decoder.decode(packet, &mut sound).is_err());
        if !sound.is_empty() && kind != (sound.rate, sound.channels.len()) {
            kind = (sound.rate, sound.channels.len());
            eprintln!("{} Hz, {} channels", kind.0, kind.1);
        }
        all.extend(turns(&sound));
    }
    eprintln!("{} samples, {broken} broken packets", all.len());
    all
}

/// Decodes a test vector of Opus and checks the state after each packet.
fn vector(data: &[u8]) -> Sound {
    let head = b"OpusHead\x01\x02\0\0\x80\xbb\0\0\0\0\0";
    let mut decoder = opus::Decoder::new(head).unwrap();
    let (mut sound, mut wrong, mut at, mut count) = (Sound::default(), 0, 0, 0);
    while let Some(head) = data.get(at..at + 8) {
        let number = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|n| head[at + n]));
        let (length, state) = (number(0) as usize, number(4));
        let packet = &data[at + 8..at + 8 + length];
        at += 8 + length;
        count += 1;
        if packet.is_empty() {
            decoder.conceal(960, &mut sound).unwrap();
        } else if decoder.decode(packet, &mut sound).is_err() || decoder.state() != state {
            wrong += 1;
        }
    }
    eprintln!("{count} packets, {wrong} with a wrong state");
    sound
}

/// Decodes `count` damaged versions of a file.
fn damage(data: &[u8], count: usize) {
    let mut seed = 1u64;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % below.max(1)
    };
    let mut samples = 0;
    for round in 0..count {
        let Ok(mut track) = open(data) else {
            panic!("cannot open the file");
        };
        if round % 4 == 0 {
            let mut data = data.to_vec();
            for _ in 0..=random(8) {
                let at = random(data.len().min(6000));
                data[at] = random(256) as u8;
            }
            if let Ok(damaged) = open(&data) {
                track = damaged;
            }
        }
        let first = random(track.packets.len());
        track.packets.drain(..first);
        track.packets.truncate(40);
        for packet in &mut track.packets {
            match random(4) {
                0 => packet.truncate(random(packet.len() + 1)),
                1 => {
                    for _ in 0..=random(6) {
                        let at = random(packet.len());
                        if let Some(byte) = packet.get_mut(at) {
                            *byte ^= 1 << random(8);
                        }
                    }
                }
                2 => {
                    let at = random(packet.len());
                    for byte in &mut packet[at..] {
                        *byte = random(256) as u8;
                    }
                }
                _ => {}
            }
        }
        let (sound, _) = decode(&mut track);
        samples += sound.len();
        let lengths = sound.channels.iter().all(|c| c.len() == sound.len());
        let finite = sound.channels.iter().flatten().all(|x| x.is_finite());
        assert!(lengths && finite, "round {round}");
    }
    println!("{count} damaged versions, {samples} samples");
}

/// Runs what the command line asks for.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let read = |path: &String| std::fs::read(path).expect("cannot read the file");
    match arguments.as_slice() {
        [mode, files @ ..] if mode == "--time" => {
            for path in files {
                let mut track = open(&read(path)).expect("cannot open the file");
                let start = Instant::now();
                let (sound, broken) = decode(&mut track);
                let spent = start.elapsed().as_secs_f64();
                let length = sound.len() as f64 / f64::from(sound.rate.max(1));
                println!(
                    "{path}: {length:.1} s in {:.1} ms, {:.0} times real time, {broken} broken",
                    spent * 1e3,
                    length / spent
                );
            }
        }
        [mode, count, files @ ..] if mode == "--damage" => {
            for path in files {
                println!("{path}");
                damage(&read(path), count.parse().expect("not a number"));
            }
        }
        [path, out @ ..] => {
            let data = read(path);
            let samples = if path.ends_with(".bit") {
                turns(&vector(&data))
            } else {
                whole(&mut open(&data).expect("cannot open the file"))
            };
            if let [out, ..] = out {
                let bytes: Vec<u8> = samples.into_iter().flat_map(f32::to_le_bytes).collect();
                std::fs::write(out, bytes).expect("cannot write the samples");
            }
        }
        [] => eprintln!("sound FILE [OUT] | --time FILE... | --damage COUNT FILE..."),
    }
}
