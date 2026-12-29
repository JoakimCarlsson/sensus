//! Decodes AAC and MP3 from ADTS, MP4 and plain files.
//!
//! `mpeg FILE [OUT]` writes interleaved 32-bit floats, `mpeg --time FILE`
//! measures how fast it goes, and `mpeg --damage COUNT FILE...` decodes that
//! many damaged versions of each file. `mpeg --rate RATE FILE` measures how fast
//! the rate is changed.

use audio::{Broken, Decode, Sound, aac, mp3, resample};
use std::time::Instant;

/// The packets of a file and what describes them.
struct Track {
    /// The set up of AAC, or nothing for MP3.
    setup: Option<Vec<u8>>,
    /// The packets.
    packets: Vec<Vec<u8>>,
}

impl Track {
    /// Makes a decoder.
    fn decoder(&self) -> Result<Box<dyn Decode>, Broken> {
        Ok(match &self.setup {
            Some(setup) => Box::new(aac::Decoder::new(setup)?),
            None => Box::new(mp3::Decoder::new()),
        })
    }
}

/// Reads a number of four bytes.
fn number(data: &[u8], at: usize) -> usize {
    let bytes = data.get(at..at + 4).unwrap_or(&[0; 4]);
    bytes
        .iter()
        .fold(0, |sum, &byte| sum << 8 | usize::from(byte))
}

/// Finds a box by its path.
fn find<'a>(mut data: &'a [u8], path: &[&str]) -> Option<&'a [u8]> {
    for name in path {
        loop {
            let size = number(data, 0);
            if data.len() < 8 || size < 8 || size > data.len() {
                return None;
            }
            if &data[4..8] == name.as_bytes() {
                data = &data[8..size];
                break;
            }
            data = &data[size..];
        }
    }
    Some(data)
}

/// Reads a descriptor of an elementary stream and returns its content.
fn descriptor(data: &[u8], tag: u8) -> Option<&[u8]> {
    let (&first, mut rest) = data.split_first()?;
    let mut size = 0;
    loop {
        let (&byte, more) = rest.split_first()?;
        rest = more;
        size = size << 7 | usize::from(byte & 127);
        if byte < 128 {
            break;
        }
    }
    if first == tag { rest.get(..size) } else { None }
}

/// Reads the first track of an MP4 file.
fn mp4(data: &[u8]) -> Option<Track> {
    let table = find(data, &["moov", "trak", "mdia", "minf", "stbl"])?;
    let entry = find(table, &["stsd"])?.get(8..)?;
    let entry = find(entry.get(36..)?, &["esds"])?.get(4..)?;
    let stream = descriptor(entry, 3)?.get(3..)?;
    let config = descriptor(stream, 4)?;
    let setup = descriptor(config.get(13..)?, 5).map(<[u8]>::to_vec);
    let kind = config[0];
    let sizes = find(table, &["stsz"])?;
    let count = number(sizes, 8);
    let size = |at| match number(sizes, 4) {
        0 => number(sizes, 12 + 4 * at),
        size => size,
    };
    let runs = find(table, &["stsc"])?;
    let places = find(table, &["stco"])?;
    let mut packets = Vec::new();
    let mut run = 0;
    for chunk in 0..number(places, 4) {
        if run + 1 < number(runs, 4) && number(runs, 8 + 12 * (run + 1)) == chunk + 1 {
            run += 1;
        }
        let mut at = number(places, 8 + 4 * chunk);
        for _ in 0..number(runs, 12 + 12 * run) {
            if packets.len() < count {
                let end = at + size(packets.len());
                packets.push(data.get(at..end)?.to_vec());
                at = end;
            }
        }
    }
    let wrapped = setup.as_ref().is_some_and(|setup| setup[0] >> 3 == 31);
    if wrapped {
        for packet in packets.iter_mut().filter(|packet| packet.len() > 4) {
            packet[0] = 0xff;
            packet[1] |= 0xf0;
        }
    }
    let setup = if wrapped || matches!(kind, 0x69 | 0x6b) {
        None
    } else {
        setup
    };
    Some(Track { setup, packets })
}

/// Splits a file into packets.
fn open(data: &[u8]) -> Option<Track> {
    if data.get(4..8) == Some(b"ftyp") {
        return mp4(data);
    }
    let mut at = 0;
    if data.starts_with(b"ID3") {
        let size = data
            .get(6..10)?
            .iter()
            .fold(0, |sum, &byte| sum << 7 | usize::from(byte));
        at = size + 10;
    }
    let mut packets = Vec::new();
    let mut setup = None;
    while let Some(rest) = data.get(at..).filter(|rest| rest.len() > 4) {
        if let Some(header) = aac::Header::read(rest) {
            setup.get_or_insert(header.setup.to_vec());
            packets.push(
                rest.get(header.start..header.length)
                    .unwrap_or(&rest[header.start..])
                    .to_vec(),
            );
            at += header.length;
        } else if let Some(header) = mp3::Header::read(rest) {
            let length = match header.length {
                0 => mp3::free_length(rest).unwrap_or(rest.len()),
                length => length,
            };
            let packet = &rest[..length.min(rest.len())];
            let info = |name: &[u8; 4]| {
                packet[..packet.len().min(64)]
                    .windows(4)
                    .any(|part| part == name)
            };
            if !info(b"Xing") && !info(b"Info") {
                packets.push(packet.to_vec());
            }
            at += length;
        } else {
            at += 1;
        }
    }
    Some(Track { setup, packets })
}

/// Decodes all packets and returns the sound and how many were broken.
fn decode(track: &Track) -> Result<(Sound, usize), Broken> {
    let mut decoder = track.decoder()?;
    let mut sound = Sound::default();
    let mut broken = 0;
    for (at, packet) in track.packets.iter().enumerate() {
        if let Err(error) = decoder.decode(packet, &mut sound) {
            if std::env::var_os("SHOW").is_some() {
                eprintln!("packet {at}: {}", error.0);
            }
            broken += 1;
        }
    }
    Ok((sound, broken))
}

/// Decodes damaged versions of a file and returns how many could be started.
fn damage(track: &Track, count: usize) -> usize {
    let mut state = 1u32;
    let mut random = |below: usize| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as usize % below.max(1)
    };
    let mut started = 0;
    for round in 0..count {
        let first = random(track.packets.len().saturating_sub(40));
        let mut part = Track {
            setup: track.setup.clone(),
            packets: track.packets[first..track.packets.len().min(first + 40)].to_vec(),
        };
        if let Some(setup) = part.setup.as_mut().filter(|_| round % 4 == 0) {
            let at = random(setup.len());
            setup[at] ^= 1 << random(8);
        }
        for packet in &mut part.packets {
            match random(4) {
                0 => packet.truncate(random(packet.len())),
                1 | 2 => {
                    for _ in 0..1 + random(4) {
                        let at = random(packet.len());
                        if let Some(byte) = packet.get_mut(at) {
                            *byte ^= 1 << random(8);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Ok((sound, _)) = decode(&part) {
            started += 1;
            let finite = |sample: &f32| sample.is_finite();
            assert!(sound.channels.iter().flatten().all(finite), "round {round}");
            assert!(
                sound
                    .channels
                    .iter()
                    .all(|channel| channel.len() == sound.len())
            );
        }
    }
    started
}

/// Does what the arguments say.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let load = |path: &str| open(&std::fs::read(path).expect("a file")).expect("a track");
    match args[..] {
        ["--time", path] => {
            let track = load(path);
            let start = Instant::now();
            let (sound, _) = decode(&track).expect("a decoder");
            let seconds = sound.len() as f64 / f64::from(sound.rate);
            let speed = seconds / start.elapsed().as_secs_f64();
            println!("{seconds:.1} s, {speed:.0} times as fast as played");
        }
        ["--rate", rate, path] => {
            let (sound, _) = decode(&load(path)).expect("a decoder");
            let start = Instant::now();
            let out = resample::resample(&sound, rate.parse().expect("a rate"));
            let spent = start.elapsed().as_secs_f64();
            let seconds = sound.len() as f64 / f64::from(sound.rate);
            println!(
                "{} samples, {:.0} times as fast as played",
                out.len(),
                seconds / spent
            );
        }
        ["--damage", count, ..] => {
            for path in &args[2..] {
                let started = damage(&load(path), count.parse().expect("a number"));
                println!("{started} {path}");
            }
        }
        [path, ref out @ ..] => {
            let track = load(path);
            match decode(&track) {
                Ok((sound, broken)) => {
                    println!(
                        "{} Hz, {} channels, {} samples, {} packets, {broken} broken",
                        sound.rate,
                        sound.channels.len(),
                        sound.len(),
                        track.packets.len()
                    );
                    if let [out] = out {
                        let sample = |at| sound.channels.iter().map(move |list| list[at]);
                        let samples = (0..sound.len()).flat_map(sample);
                        let bytes: Vec<u8> = samples.flat_map(f32::to_le_bytes).collect();
                        std::fs::write(out, bytes).expect("written");
                    }
                }
                Err(error) => println!("not decoded: {}", error.0),
            }
        }
        [] => println!("mpeg [--time | --damage COUNT] FILE [OUT]"),
    }
}
