//! Decodes VP8 and VP9 out of IVF files.
//!
//! Usage: `vpx <sums|raw|time|damage> <file.ivf> [rounds]`
//!
//! `sums` writes the MD5 sum of every frame, as `vpxdec --md5 --i420` does, `raw` the samples,
//! `time` decodes the file so many times and writes how long that took, and
//! `damage` decodes so many damaged versions of it.

use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;
use video::{Broken, Decode, Frame, Samples};

/// How often the bits of a word are turned in each step of MD5.
const TURNS: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];

/// Returns the MD5 sum of some bytes.
fn md5(mut data: Vec<u8>) -> String {
    let count = data.len() as u64 * 8;
    data.push(0x80);
    data.resize(data.len().next_multiple_of(64) + 56, 0);
    if data.len() - 56 >= (count / 8 + 9).next_multiple_of(64) as usize {
        data.truncate(data.len() - 64);
    }
    data.extend_from_slice(&count.to_le_bytes());
    let sines: [u32; 64] =
        std::array::from_fn(|at| ((at as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32);
    let mut state = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    for block in data.as_chunks::<64>().0 {
        let words: [u32; 16] = std::array::from_fn(|at| {
            u32::from_le_bytes(std::array::from_fn(|byte| block[at * 4 + byte]))
        });
        let [mut a, mut b, mut c, mut d] = state;
        for at in 0..64 {
            let (mix, word) = match at / 16 {
                0 => (b & c | !b & d, at),
                1 => (d & b | !d & c, at * 5 + 1),
                2 => (b ^ c ^ d, at * 3 + 5),
                _ => (c ^ (b | !d), at * 7),
            };
            let sum = a
                .wrapping_add(mix)
                .wrapping_add(sines[at])
                .wrapping_add(words[word % 16]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(TURNS[at / 16][at % 4]));
        }
        for (own, new) in state.iter_mut().zip([a, b, c, d]) {
            *own = own.wrapping_add(new);
        }
    }
    let bytes = state.iter().flat_map(|own| own.to_le_bytes());
    bytes.map(|byte| format!("{byte:02x}")).collect()
}

/// Returns the shown samples of all planes one after the other. `is_high` says
/// that the rows of colour were repeated.
fn bytes(frame: &Frame, is_high: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (at, plane) in frame.planes.iter().enumerate() {
        let (right, below) = if at == 0 {
            (0, 0)
        } else {
            frame.layout.shifts()
        };
        let width = frame.width.div_ceil(1 << right) as usize;
        let height = frame.height.div_ceil(1 << below) as usize;
        let step = if is_high && at > 0 { 2 } else { 1 };
        for y in (0..height).step_by(step) {
            let from = y * plane.stride;
            match &plane.samples {
                Samples::Bytes(samples) => out.extend_from_slice(&samples[from..from + width]),
                Samples::Words(samples) => {
                    out.extend(
                        samples[from..from + width]
                            .iter()
                            .flat_map(|it| it.to_le_bytes()),
                    );
                }
            }
        }
    }
    out
}

/// Makes a decoder for the codec that a file names.
fn decoder(file: &[u8]) -> Result<Box<dyn Decode>, Broken> {
    match file.get(8..12) {
        Some(b"VP90") => Ok(Box::new(video::vp9::Decoder::new(&[])?)),
        _ => Ok(Box::new(video::vp8::Decoder::new(&[])?)),
    }
}

/// Returns the packets of a file.
fn packets(file: &[u8]) -> Vec<&[u8]> {
    let mut rest = file.get(32..).unwrap_or_default();
    let mut out = Vec::new();
    while let Some((head, body)) = rest.split_at_checked(12) {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let (own, after) = body.split_at(size.min(body.len()));
        out.push(own);
        rest = after;
    }
    out
}

/// Decodes all packets and gives each picture to a function. Broken packets
/// are passed over and counted.
fn decode(
    file: &[u8],
    packets: &[impl AsRef<[u8]>],
    mut each: impl FnMut(&Arc<Frame>),
) -> Result<usize, Broken> {
    let mut decoder = decoder(file)?;
    let mut frames = Vec::new();
    let mut broken = 0;
    for (time, packet) in packets.iter().enumerate() {
        if decoder
            .decode(packet.as_ref(), time as i64, &mut frames)
            .is_err()
        {
            broken += 1;
        }
        frames.drain(..).for_each(|frame| each(&frame));
    }
    decoder.flush(&mut frames);
    frames.iter().for_each(each);
    Ok(broken)
}

/// Returns the next number of a row that looks like chance.
fn chance(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 16) as usize
}

/// Decodes damaged versions of a file.
fn damage(file: &[u8], own: &[&[u8]], rounds: usize) -> Result<(), Broken> {
    let mut state = 0x9e37_79b9_7f4a_7c15;
    let mut broken = 0;
    for _ in 0..rounds {
        let mut packets: Vec<Vec<u8>> = own.iter().take(12).map(|own| own.to_vec()).collect();
        for _ in 0..1 + chance(&mut state) % 6 {
            let at = chance(&mut state) % packets.len();
            let packet = &mut packets[at];
            if packet.is_empty() {
                continue;
            }
            let near = if chance(&mut state).is_multiple_of(2) {
                24
            } else {
                packet.len()
            };
            let place = chance(&mut state) % near.min(packet.len());
            match chance(&mut state) % 5 {
                0 => packet.truncate(place),
                1 => packet[place] = chance(&mut state) as u8,
                2 => {
                    packet.remove(place);
                }
                _ => packet[place] ^= 1 << (chance(&mut state) % 8),
            }
        }
        broken += decode(file, &packets, |_| {})?;
    }
    println!("{rounds} damaged files, {broken} broken packets");
    Ok(())
}

/// Does what the first argument says.
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, what, path, rest @ ..] = &arguments[..] else {
        eprintln!("usage: vpx <sums|raw|time|damage> <file.ivf> [rounds]");
        return ExitCode::FAILURE;
    };
    let file = std::fs::read(path).unwrap_or_default();
    let packets = packets(&file);
    let rounds = rest.first().and_then(|it| it.parse().ok()).unwrap_or(1);
    let start = Instant::now();
    let done = match what.as_str() {
        "damage" => damage(&file, &packets, rounds),
        "time" => (0..rounds).try_for_each(|_| {
            let mut count = 0;
            let broken = decode(&file, &packets, |_| count += 1)?;
            let seconds = start.elapsed().as_secs_f64();
            println!("{count} frames, {broken} broken, {seconds:.3} s so far");
            Ok(())
        }),
        "raw" => {
            let mut all = Vec::new();
            let done = decode(&file, &packets, |frame| all.extend(bytes(frame, false)));
            done.map(|_| drop(std::io::stdout().write_all(&all)))
        }
        _ => {
            let is_high = path.contains("yuv440");
            let sums = decode(&file, &packets, |frame| {
                println!(
                    "{}  {}x{}",
                    md5(bytes(frame, is_high)),
                    frame.width,
                    frame.height
                );
            });
            sums.map(|broken| eprintln!("{broken} broken packets"))
        }
    };
    if let Err(Broken(why)) = done {
        eprintln!("{why}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
