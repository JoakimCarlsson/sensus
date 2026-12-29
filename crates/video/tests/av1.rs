//! Decodes small streams of AV1. The sums are those of the frames other
//! decoders make of them.

use video::{Decode, Samples, av1};

/// Eight frames of 98 by 66 pixels with film grain and quantizer matrices.
const GRAIN: &[u8] = include_bytes!("grain.ivf");
/// Five frames of 10 bits with all colours and tools for screens.
const SCREEN: &[u8] = include_bytes!("screen.ivf");
/// Five frames of 12 bits that are stretched after decoding.
const STRETCHED: &[u8] = include_bytes!("stretched.ivf");

/// Returns the packets of an IVF file.
fn packets(file: &[u8]) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    let mut rest = &file[32..];
    while let Some((head, behind)) = rest.split_first_chunk::<12>() {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let (packet, behind) = behind.split_at(size as usize);
        packets.push(packet.to_vec());
        rest = behind;
    }
    packets
}

/// Decodes a file and returns how many bytes of samples there are and their
/// FNV-1a sum.
fn sum(file: &[u8]) -> (usize, u64) {
    let mut decoder = av1::Decoder::new(&[]).unwrap();
    let mut frames = Vec::new();
    for packet in packets(file) {
        decoder.decode(&packet, 0, &mut frames).unwrap();
    }
    let planes = frames.iter().flat_map(|frame| &frame.planes);
    let bytes: Vec<u8> = planes
        .flat_map(|plane| match &plane.samples {
            Samples::Bytes(bytes) => bytes.clone(),
            Samples::Words(words) => words.iter().flat_map(|word| word.to_le_bytes()).collect(),
        })
        .collect();
    let sum = bytes.iter().fold(0xcbf2_9ce4_8422_2325, |sum: u64, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    });
    (bytes.len(), sum)
}

/// All samples are those of other decoders.
#[test]
fn decodes_exactly() {
    assert_eq!(sum(GRAIN), (77616, 0x63ff_007d_168e_1525));
    assert_eq!(sum(SCREEN), (194_040, 0x97cf_c436_2290_252a));
    assert_eq!(sum(STRETCHED), (172_800, 0xf5e1_ae97_9304_d9ab));
}

/// The header of a sequence is enough to know the size.
#[test]
fn describes_without_decoding() {
    let own = av1::describe(&packets(SCREEN)[0]).unwrap();
    assert_eq!((own.width, own.height, own.depth), (66, 98, 10));
    assert_eq!(own.layout, video::Layout::Full);
    assert_eq!(av1::describe(&[]), None);
}

/// Damaged streams may fail, but nothing else.
#[test]
fn survives_damage() {
    for file in [GRAIN, SCREEN, STRETCHED] {
        let whole = packets(file);
        for seed in 0..60 {
            let mut decoder = av1::Decoder::new(&[]).unwrap();
            let mut frames = Vec::new();
            for (at, packet) in whole.iter().enumerate() {
                let mut packet = packet.clone();
                let place = (seed * 7919 + at * 31) % packet.len().min(200);
                packet[place] ^= 1 << (seed % 8);
                let _ = decoder.decode(&packet, 0, &mut frames);
            }
        }
    }
}
