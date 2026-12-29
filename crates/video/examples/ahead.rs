//! Decodes videos with several packets at once: `ahead time 6 file...` measures
//! that, `ahead sum 6 file...` prints a sum of all that comes out and
//! `ahead damage 6 count file...` checks that damaged versions of files come out
//! as they do one packet after the other. Files are IVF, or H.264 with start
//! codes.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;
use video::{Broken, Decode, Frame, Samples};

/// Splits H.264 into packets, each of which starts with a picture or what
/// stands before it.
fn pictures(data: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut from = 0;
    let mut has_slice = false;
    for at in 0..data.len().saturating_sub(4) {
        if data[at..at + 3] != [0, 0, 1] {
            continue;
        }
        let kind = data[at + 3] & 31;
        let is_slice = matches!(kind, 1 | 2 | 5);
        let is_first = is_slice && data[at + 4] & 128 != 0 || matches!(kind, 6..=9);
        if has_slice && is_first {
            packets.push(data[from..at].to_vec());
            from = at;
            has_slice = false;
        }
        has_slice |= is_slice;
    }
    packets.push(data[from..].to_vec());
    packets
}

/// Returns the packets of a file.
fn packets(file: &[u8]) -> Vec<Vec<u8>> {
    if !file.starts_with(b"DKIF") {
        return pictures(file);
    }
    let mut packets = Vec::new();
    let mut rest = file.get(32..).unwrap_or_default();
    while let Some((head, behind)) = rest.split_first_chunk::<12>() {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let (packet, behind) = behind.split_at(size.min(behind.len()));
        packets.push(packet.to_vec());
        rest = behind;
    }
    packets
}

/// Makes a decoder for a file.
fn decoder(file: &[u8]) -> Result<Box<dyn Decode>, Broken> {
    Ok(match file.get(8..12) {
        _ if !file.starts_with(b"DKIF") => Box::new(video::h264::Decoder::new(&[])?),
        Some(b"VP90") => Box::new(video::vp9::Decoder::new(&[])?),
        Some(b"VP80") => Box::new(video::vp8::Decoder::new(&[])?),
        _ => Box::new(video::av1::Decoder::new(&[])?),
    })
}

/// Adds bytes to an FNV-1a sum, eight at a time.
fn add(sum: &mut u64, bytes: &[u8]) {
    for part in bytes.chunks(8) {
        let mut own = [0; 8];
        own[..part.len()].copy_from_slice(part);
        *sum = (*sum ^ u64::from_le_bytes(own)).wrapping_mul(0x100_0000_01b3);
        *sum ^= *sum >> 29;
    }
}

/// Returns a sum of all that is shown of a picture, and when.
fn sum(frame: &Frame) -> u64 {
    let mut sum = 0xcbf2_9ce4_8422_2325;
    add(&mut sum, &frame.time.to_le_bytes());
    add(&mut sum, &frame.width.to_le_bytes());
    add(&mut sum, &frame.height.to_le_bytes());
    for (at, plane) in frame.planes.iter().enumerate() {
        let (right, down) = if at == 0 {
            (0, 0)
        } else {
            frame.layout.shifts()
        };
        let width = frame.width.div_ceil(1 << right) as usize;
        for y in 0..frame.height.div_ceil(1 << down) as usize {
            let row = y * plane.stride..y * plane.stride + width;
            match &plane.samples {
                Samples::Bytes(samples) => add(&mut sum, &samples[row]),
                Samples::Words(samples) => {
                    let bytes: Vec<u8> = samples[row]
                        .iter()
                        .flat_map(|own| own.to_le_bytes())
                        .collect();
                    add(&mut sum, &bytes);
                }
            }
        }
    }
    sum
}

/// Decodes packets, some of them at once, and hands out the pictures. Returns
/// which packets are broken.
fn decode(
    file: &[u8],
    packets: &[Vec<u8>],
    ahead: usize,
    mut take: impl FnMut(Arc<Frame>),
) -> Result<Vec<usize>, Broken> {
    let mut decoder = decoder(file)?;
    decoder.work_ahead(ahead);
    let mut broken = Vec::new();
    let mut out = Vec::new();
    for (at, packet) in packets.iter().enumerate() {
        if decoder.decode(packet, at as i64, &mut out).is_err() {
            broken.push(at - decoder.behind());
        }
        out.drain(..).for_each(&mut take);
    }
    decoder.flush(&mut out);
    out.drain(..).for_each(&mut take);
    Ok(broken)
}

/// Returns the next of numbers that look like chance.
fn chance(state: &mut u64) -> usize {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 11) as usize
}

/// Returns a damaged version of packets.
fn damaged(packets: &[Vec<u8>], seed: u64) -> Vec<Vec<u8>> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut packets = packets.to_vec();
    for _ in 0..1 + chance(&mut state) % 6 {
        let at = chance(&mut state) % packets.len();
        if chance(&mut state).is_multiple_of(12) {
            packets.remove(at);
            if packets.is_empty() {
                break;
            }
            continue;
        }
        let packet = &mut packets[at];
        if packet.is_empty() {
            continue;
        }
        let is_near = chance(&mut state).is_multiple_of(2);
        let count = if is_near { 40 } else { packet.len() };
        let place = chance(&mut state) % count.min(packet.len());
        match chance(&mut state) % 6 {
            0 => packet.truncate(place),
            1 => packet[place] = chance(&mut state) as u8,
            2 => drop(packet.remove(place)),
            _ => packet[place] ^= 1 << (chance(&mut state) % 8),
        }
    }
    packets
}

/// Decodes `count` damaged versions of a file with and without packets at once
/// and reports whether all of them came out the same.
fn damage(file: &[u8], ahead: usize, first: u64, count: u64) -> Result<bool, Broken> {
    let own = packets(file);
    let mut failed = 0;
    for seed in first..first + count {
        let packets = damaged(&own, seed);
        let mut sums = Vec::new();
        let broken = decode(file, &packets, 0, |frame| sums.push(sum(&frame)))?;
        let mut others = Vec::new();
        let other = decode(file, &packets, ahead, |frame| others.push(sum(&frame)))?;
        let last = packets.len().saturating_sub(ahead + 1);
        let sure = |all: &[usize]| all.iter().filter(|at| **at < last).count();
        if sums != others || sure(&broken) != sure(&other) {
            println!(
                "seed {seed}: {} and {} pictures, broken: {broken:?} and {other:?}",
                sums.len(),
                others.len()
            );
            return Ok(false);
        }
        failed += broken.len();
    }
    println!("{count} damaged files, {failed} broken packets, all the same");
    Ok(true)
}

/// Does what the first argument says.
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    let words: Vec<&str> = arguments.iter().skip(1).map(String::as_str).collect();
    let [what, ahead, rest @ ..] = &words[..] else {
        eprintln!("usage: ahead <time|sum|damage count> <packets at once> <file>...");
        return ExitCode::FAILURE;
    };
    let ahead = ahead.parse().unwrap_or(0);
    let (count, files) = match (*what, rest) {
        ("damage", [count, files @ ..]) => (count.parse().unwrap_or(1), files),
        _ => (0, rest),
    };
    let first = std::env::var("SEED").ok().and_then(|own| own.parse().ok());
    let mut is_fine = true;
    for path in files {
        let file = std::fs::read(path).unwrap_or_default();
        let start = Instant::now();
        let mut shown = 0;
        let mut all = 0;
        let done = match *what {
            "damage" => damage(&file, ahead, first.unwrap_or(1), count).map(|is| is_fine &= is),
            "time" => decode(&file, &packets(&file), ahead, |_| shown += 1).map(drop),
            _ => decode(&file, &packets(&file), ahead, |frame| {
                shown += 1;
                add(&mut all, &sum(&frame).to_le_bytes());
            })
            .map(|broken| println!("{all:016x} {shown} {} {path}", broken.len())),
        };
        if let Err(Broken(why)) = done {
            println!("{path}: {why}");
        }
        if *what == "time" {
            let time = start.elapsed().as_secs_f64();
            let rate = f64::from(shown) / time;
            println!("{path}: {shown} pictures, {time:.3} s, {rate:.1} a second");
        }
    }
    if is_fine {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
