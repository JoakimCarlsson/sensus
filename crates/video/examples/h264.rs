//! Decodes H.264: `h264 file [output]` writes the samples of all pictures,
//! `h264 --time file` tells how fast they are decoded, and
//! `h264 --damage count file...` decodes damaged versions of files. Streams with
//! colours that are pictures of their own need `WHOLE=1` in the environment,
//! and the samples of an mp4 the path of its `avcC` as `SETUP`.

use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

use video::h264::Decoder;
use video::{Broken, Decode, Frame, Layout, Samples};

/// Files up to this size are decoded as one packet.
const WHOLE: usize = 1 << 20;

/// Splits a stream into packets, each of which starts with a picture or what
/// stands before it.
fn packets(data: &[u8]) -> Vec<&[u8]> {
    if data.len() < WHOLE
        || ["WHOLE", "SETUP"]
            .iter()
            .any(|name| std::env::var_os(name).is_some())
    {
        return vec![data];
    }
    let mut packets = Vec::new();
    let mut from = 0;
    let mut has_slice = false;
    for at in 0..data.len() - 4 {
        if data[at..at + 3] != [0, 0, 1] {
            continue;
        }
        let kind = data[at + 3] & 31;
        let is_slice = matches!(kind, 1 | 2 | 5);
        let is_first = is_slice && data[at + 4] & 128 != 0 || matches!(kind, 6..=9);
        if has_slice && is_first {
            packets.push(&data[from..at]);
            from = at;
            has_slice = false;
        }
        has_slice |= is_slice;
    }
    packets.push(&data[from..]);
    packets
}

/// Decodes a stream and hands out its pictures. Returns how many packets are
/// broken.
fn decode(data: &[u8], mut take: impl FnMut(Arc<Frame>)) -> Result<usize, Broken> {
    let setup = std::env::var_os("SETUP").and_then(|path| std::fs::read(path).ok());
    let mut decoder = Decoder::new(&setup.unwrap_or_default())?;
    let mut out = Vec::new();
    let mut broken = 0;
    for (time, packet) in (0..).zip(packets(data)) {
        broken += usize::from(decoder.decode(packet, time, &mut out).is_err());
        out.drain(..).for_each(&mut take);
    }
    decoder.flush(&mut out);
    out.drain(..).for_each(&mut take);
    Ok(broken)
}

/// Writes the samples of a picture that are shown.
fn write(frame: &Frame, out: &mut impl Write) -> std::io::Result<()> {
    let (right, down) = frame.layout.shifts();
    for (at, plane) in frame.planes.iter().enumerate() {
        let (width, height) = match at {
            0 => (frame.width, frame.height),
            _ => (
                frame.width.div_ceil(1 << right),
                frame.height.div_ceil(1 << down),
            ),
        };
        for y in 0..height as usize {
            let row = y * plane.stride..y * plane.stride + width as usize;
            match &plane.samples {
                Samples::Bytes(samples) => out.write_all(&samples[row])?,
                Samples::Words(samples) => {
                    let bytes: Vec<u8> = samples[row]
                        .iter()
                        .flat_map(|it| it.to_le_bytes())
                        .collect();
                    out.write_all(&bytes)?;
                }
            }
        }
    }
    Ok(())
}

/// Returns the next of numbers that look like chance.
fn random(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 11) as usize
}

/// Decodes `count` damaged versions of a stream.
fn damage(data: &[u8], count: u64) -> Result<(), Broken> {
    for seed in 1..=count {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut data = data[..data.len().min(300_000)].to_vec();
        for _ in 0..1 + random(&mut state) % 30 {
            let at = random(&mut state) % data.len();
            match random(&mut state) % 8 {
                0 => data[at] = random(&mut state) as u8,
                1 => drop(data.drain(at..(at + random(&mut state) % 50).min(data.len() - 1))),
                2 if seed % 4 == 0 => data.truncate(at.max(data.len() / 2)),
                _ => data[at] ^= 1 << (random(&mut state) % 8),
            }
            if data.len() < 16 {
                break;
            }
        }
        decode(&data, drop)?;
    }
    Ok(())
}

/// Runs what the arguments ask for.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        ["--damage", count, ref files @ ..] => {
            for file in files {
                damage(&std::fs::read(file)?, count.parse()?).map_err(|broken| broken.0)?;
            }
        }
        ["--time", file] => {
            let data = std::fs::read(file)?;
            let start = Instant::now();
            let mut count = 0;
            decode(&data, |_| count += 1).map_err(|broken| broken.0)?;
            let time = start.elapsed().as_secs_f64();
            println!(
                "{count} pictures, {time:.3} s, {:.1} a second",
                f64::from(count) / time
            );
        }
        [file, ref output @ ..] => {
            let data = std::fs::read(file)?;
            let mut out: Box<dyn Write> = match output {
                [] => Box::new(std::io::sink()),
                ["-", ..] => Box::new(std::io::BufWriter::new(std::io::stdout().lock())),
                [output, ..] => Box::new(std::io::BufWriter::new(std::fs::File::create(output)?)),
            };
            let mut count = 0;
            let mut kind = (0, 0, 0, Layout::Gray);
            let broken = decode(&data, |frame| {
                count += 1;
                kind = (frame.width, frame.height, frame.depth, frame.layout);
                write(&frame, &mut out).expect("the output can be written");
            });
            let broken = broken.map_err(|broken| broken.0)?;
            eprintln!("{count} pictures, {broken} broken packets, {kind:?}");
        }
        [] => eprintln!("h264 [--time | --damage count] file [output]"),
    }
    Ok(())
}
