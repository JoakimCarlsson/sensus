//! Tests with a short interlaced stream of x264: 14 pictures of 62 by 44 with a
//! picture to start from in the middle, which others that are shown before it
//! refer to.

use std::sync::Arc;

use super::{Decoder, take_started};
use crate::{Decode, Frame, Samples};

/// The stream.
static SAMPLE: &[u8] = include_bytes!("sample.264");
/// The FNV-1a sum of all its samples, as FFmpeg decodes them.
const SUM: u64 = 0x573c_1378_3c50_7f61;
/// The packet of the picture in the middle, and how many are shown before it.
const MIDDLE: (usize, usize) = (5, 7);

/// Returns the NAL units of the stream.
fn units() -> Vec<&'static [u8]> {
    let mut units = Vec::new();
    let mut rest = SAMPLE;
    while let Some((unit, behind)) = take_started(rest) {
        units.push(unit.strip_suffix(&[0]).unwrap_or(unit));
        rest = behind;
    }
    units
}

/// Returns the packets of the stream, one for each picture, with `length` bytes
/// before each NAL unit that tell its length, or start codes if that is 0.
fn packets(length: usize) -> Vec<Vec<u8>> {
    let mut packets = vec![Vec::new()];
    for unit in units() {
        let packet = packets.last_mut().unwrap();
        match length {
            0 => packet.extend([0, 0, 1]),
            _ => packet.extend(&(unit.len() as u32).to_be_bytes()[4 - length..]),
        }
        packet.extend(unit);
        if matches!(unit[0] & 31, 1 | 5) {
            packets.push(Vec::new());
        }
    }
    packets.pop();
    packets
}

/// Decodes packets, and returns the pictures and how many there were after
/// each packet.
fn decode(decoder: &mut Decoder, packets: &[Vec<u8>]) -> (Vec<Arc<Frame>>, Vec<usize>) {
    let mut out = Vec::new();
    let mut counts = Vec::new();
    for (time, packet) in (0..).zip(packets) {
        let _ = decoder.decode(packet, time, &mut out);
        counts.push(out.len());
    }
    decoder.flush(&mut out);
    (out, counts)
}

/// Returns the samples of a picture that are shown.
fn shown(frame: &Frame) -> Vec<u8> {
    let mut all = Vec::new();
    for (plane, shift) in frame.planes.iter().zip([0, 1, 1]) {
        let Samples::Bytes(samples) = &plane.samples else {
            panic!("the samples have eight bits");
        };
        for row in samples
            .chunks(plane.stride)
            .take(frame.height as usize >> shift)
        {
            all.extend(&row[..frame.width as usize >> shift]);
        }
    }
    all
}

/// Returns the samples of pictures.
fn all_shown(frames: &[Arc<Frame>]) -> Vec<Vec<u8>> {
    frames.iter().map(|frame| shown(frame)).collect()
}

/// Returns a decoder for a stream with start codes.
fn decoder() -> Decoder {
    Decoder::new(&[]).unwrap()
}

#[test]
fn samples_are_those_of_ffmpeg() {
    let (frames, _) = decode(&mut decoder(), &packets(0));
    assert_eq!(frames.len(), 14);
    let sum = all_shown(&frames)
        .concat()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |sum: u64, &byte| {
            (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        });
    assert_eq!(sum, SUM);
}

#[test]
fn pictures_come_early_and_with_their_times() {
    let (frames, counts) = decode(&mut decoder(), &packets(0));
    let times: Vec<i64> = frames.iter().map(|frame| frame.time).collect();
    assert_eq!(times, [0, 3, 2, 4, 1, 6, 7, 5, 9, 8, 12, 11, 13, 10]);
    let wanted: Vec<usize> = (0..14usize)
        .map(|packet| packet.saturating_sub(1))
        .collect();
    assert_eq!(counts, wanted);
}

#[test]
fn lengths_and_a_setup_replace_start_codes() {
    let find = |kind: u8| *units().iter().find(|unit| unit[0] & 31 == kind).unwrap();
    let (sequence, set) = (find(7), find(8));
    let mut setup = vec![1, sequence[1], sequence[2], sequence[3], 0xff, 0xe1];
    setup.extend((sequence.len() as u16).to_be_bytes());
    setup.extend(sequence);
    setup.push(1);
    setup.extend((set.len() as u16).to_be_bytes());
    setup.extend(set);
    let (frames, _) = decode(&mut Decoder::new(&setup).unwrap(), &packets(4));
    assert_eq!(frames, decode(&mut decoder(), &packets(0)).0);
    assert!(Decoder::new(&setup[..setup.len() - 1]).is_err());
}

#[test]
fn decoding_starts_in_the_middle() {
    let (whole, _) = decode(&mut decoder(), &packets(0));
    let mut decoder = decoder();
    let packets = packets(0);
    decode(&mut decoder, &packets[..3]);
    decoder.reset();
    let (packet, before) = MIDDLE;
    let (frames, _) = decode(&mut decoder, &packets[packet..]);
    assert_eq!(all_shown(&frames), all_shown(&whole)[before..]);
}

#[test]
fn a_lost_packet_does_not_reach_the_next_start() {
    let (whole, _) = decode(&mut decoder(), &packets(0));
    let mut packets = packets(0);
    packets.remove(1);
    let (frames, _) = decode(&mut decoder(), &packets);
    let count = whole.len() - MIDDLE.1;
    let last = |frames: &[Arc<Frame>]| all_shown(&frames[frames.len() - count..]);
    assert_eq!(last(&frames), last(&whole));
}

#[test]
fn damage_does_no_harm() {
    let packets = packets(0);
    for seed in 0..300usize {
        let mut packets = packets.clone();
        for step in 1..4 {
            let packet = &mut packets[(seed * step) % 14];
            let at = seed * 31 * step % packet.len();
            packet[at] ^= 1 << (seed % 8);
        }
        decode(&mut decoder(), &packets);
    }
}
