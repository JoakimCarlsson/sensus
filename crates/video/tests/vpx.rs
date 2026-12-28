//! Decodes small streams of VP8 and VP9, whole and damaged.

use std::sync::Arc;
use video::{Broken, Decode, Frame, Samples, vp8, vp9};

/// A stream of VP8.
const VP8: &[u8] = include_bytes!("data/vp8.ivf");
/// A stream of VP9.
const VP9: &[u8] = include_bytes!("data/vp9.ivf");
/// One with samples of 10 bits and as many of colour as of brightness.
const DEEP: &[u8] = include_bytes!("data/vp9-deep.ivf");

/// Makes a decoder for a file.
fn decoder(file: &[u8]) -> Box<dyn Decode> {
    if &file[8..12] == b"VP80" {
        Box::new(vp8::Decoder::new(&[]).unwrap())
    } else {
        Box::new(vp9::Decoder::new(&[]).unwrap())
    }
}

/// Returns the packets of an IVF file.
fn packets(file: &[u8]) -> Vec<Vec<u8>> {
    let mut rest = &file[32..];
    let mut out = Vec::new();
    while let Some((head, body)) = rest.split_first_chunk::<12>() {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let (own, after) = body.split_at(size as usize);
        out.push(own.to_vec());
        rest = after;
    }
    out
}

/// Decodes packets one after the other and returns the pictures.
fn decode(file: &[u8], packets: &[Vec<u8>]) -> (Vec<Arc<Frame>>, Vec<Result<(), Broken>>) {
    let mut decoder = decoder(file);
    let mut frames = Vec::new();
    let done = packets
        .iter()
        .enumerate()
        .map(|(time, packet)| decoder.decode(packet, time as i64, &mut frames))
        .collect();
    decoder.flush(&mut frames);
    (frames, done)
}

/// Returns the sum (FNV-1a) of the shown samples of pictures as bytes.
fn sum(frames: &[Arc<Frame>]) -> u64 {
    let mut sum = 0xcbf2_9ce4_8422_2325u64;
    let mut add = |byte: u8| sum = (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    for frame in frames {
        for (at, plane) in frame.planes.iter().enumerate() {
            let (right, below) = if at == 0 {
                (0, 0)
            } else {
                frame.layout.shifts()
            };
            let width = frame.width.div_ceil(1 << right) as usize;
            for y in 0..frame.height.div_ceil(1 << below) as usize {
                let row = y * plane.stride..y * plane.stride + width;
                match &plane.samples {
                    Samples::Bytes(own) => own[row].iter().copied().for_each(&mut add),
                    Samples::Words(own) => {
                        own[row]
                            .iter()
                            .flat_map(|own| own.to_le_bytes())
                            .for_each(&mut add);
                    }
                }
            }
        }
    }
    sum
}

/// The sums are those of what vpxdec makes of the files.
#[test]
fn decodes_exactly() {
    for (file, count, want) in [
        (VP8, 12, 0x2d1e_9642_6a58_d5e6),
        (VP9, 12, 0xce1f_c592_2455_721f),
        (DEEP, 12, 0x8330_bee8_15ae_48ea),
    ] {
        let (frames, done) = decode(file, &packets(file));
        assert!(done.iter().all(Result::is_ok));
        assert_eq!(frames.len(), count);
        assert_eq!(sum(&frames), want);
    }
}

/// An empty packet of VP8 shows the last picture again.
#[test]
fn repeats_for_empty_packets() {
    let mut packets = packets(VP8);
    packets.truncate(3);
    packets.push(Vec::new());
    let (frames, done) = decode(VP8, &packets);
    assert!(done.iter().all(Result::is_ok));
    let [.., last, again] = &frames[..] else {
        panic!("there are too few pictures");
    };
    assert_eq!(last.planes, again.planes);
    assert_eq!(again.time, 3);
}

/// Whatever bytes are wrong or missing, decoding ends without a panic.
#[test]
fn survives_damage() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut chance = |most: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as usize % most
    };
    for file in [VP8, VP9, DEEP] {
        let own = packets(file);
        for _ in 0..200 {
            let mut packets = own.clone();
            for _ in 0..3 {
                let packet = &mut packets[chance(own.len())];
                if packet.is_empty() {
                    continue;
                }
                let place = chance(packet.len());
                if chance(4) == 0 {
                    packet.truncate(place);
                } else {
                    packet[place] ^= 1 << chance(8);
                }
            }
            decode(file, &packets);
        }
    }
}
