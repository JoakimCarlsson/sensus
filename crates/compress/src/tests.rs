//! Tests against the reference tools and round trips.

use crate::{
    Error, Packer, Unpacker, Wrapper, brotli, crc32, deflate, gunzip, gzip, inflate, unzlib, zlib,
    zstd,
};
use std::io::Write;
use std::process::{Command, Stdio};

/// Returns inputs that exercise different block types.
fn samples() -> Vec<Vec<u8>> {
    let mut state = 1u32;
    let mut noise = || {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (state >> 16) as u8
    };
    let text = include_str!("brotli.rs").as_bytes();
    vec![
        Vec::new(),
        b"a".to_vec(),
        vec![7; 100_000],
        text.to_vec(),
        text.repeat(20),
        (0..200_000).map(|_| noise()).collect(),
        (0..300_000)
            .map(|at| (at / 7 % 251) as u8 ^ (noise() & 3))
            .collect(),
        "The quick brown fox Größe 漢字 ".repeat(3000).into_bytes(),
        include_bytes!("brotli.bin").to_vec(),
    ]
}

/// Runs a program on `input` and returns its output, if it is installed.
fn run(program: &str, arguments: &[&str], input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let input = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output().ok()?;
    writer.join().ok()?.ok()?;
    output.status.success().then_some(output.stdout)
}

#[test]
fn compressed_data_survives_a_round_trip() {
    for sample in samples() {
        let packed = deflate(&sample);
        let (out, used) = inflate(&packed, usize::MAX).unwrap();
        assert!(out == sample, "{} bytes", sample.len());
        assert_eq!(used, packed.len());
        assert!(gunzip(&gzip(&sample), usize::MAX).unwrap() == sample);
        assert!(unzlib(&zlib(&sample), usize::MAX).unwrap() == sample);
        if let Some(out) = run("gzip", &["-dc"], &gzip(&sample)) {
            assert!(out == sample, "gzip disagrees");
        }
    }
}

/// Decompresses data that comes in parts of a size.
///
/// # Errors
///
/// Fails when it is broken or not complete.
fn unpack(wrapper: Wrapper, data: &[u8], size: usize) -> Result<Vec<u8>, Error> {
    let (mut unpacker, mut out) = (Unpacker::new(wrapper), Vec::new());
    for part in data.chunks(size) {
        unpacker.feed(part);
        while let Some(piece) = unpacker.next_piece()? {
            out.extend(piece);
        }
    }
    unpacker.finish().map(|()| out)
}

#[test]
fn data_in_parts_survives_a_round_trip() {
    for sample in samples() {
        for wrapper in [Wrapper::Gzip, Wrapper::Zlib, Wrapper::Raw] {
            let (mut packer, mut packed) = (Packer::new(wrapper), Vec::new());
            for part in sample.chunks(30_011) {
                packer.write(part);
                packed.extend(packer.take());
            }
            packed.extend(packer.finish());
            let whole = match wrapper {
                Wrapper::Gzip => gunzip(&packed, usize::MAX),
                Wrapper::Zlib => unzlib(&packed, usize::MAX),
                Wrapper::Raw => inflate(&packed, usize::MAX).map(|(out, _)| out),
            };
            assert!(whole.unwrap() == sample);
            for size in [7, 4096, usize::MAX] {
                assert!(unpack(wrapper, &packed, size).unwrap() == sample);
            }
            let short = &packed[..packed.len() - 1];
            assert_eq!(unpack(wrapper, short, 4096), Err(Error::Truncated));
            packed.push(0);
            assert_eq!(unpack(wrapper, &packed, 4096), Err(Error::Invalid));
        }
    }
}

#[test]
fn parts_of_a_gzip_header_are_skipped() {
    let plain = gzip(b"text");
    let mut packed = plain[..10].to_vec();
    packed[3] = 2 | 4 | 8 | 16;
    packed.extend(b"\x03\0abcname\0comment\0\x01\x02");
    packed.extend(&plain[10..]);
    for size in [1, 5, 100] {
        assert_eq!(unpack(Wrapper::Gzip, &packed, size).unwrap(), b"text");
    }
}

#[test]
fn reference_tools_are_understood() {
    for sample in samples() {
        for level in ["-1", "-6", "-9"] {
            if let Some(packed) = run("gzip", &[level, "-c"], &sample) {
                assert!(
                    gunzip(&packed, usize::MAX).unwrap() == sample,
                    "gzip {level}"
                );
            }
        }
        for level in ["-1", "-5", "-9", "--best"] {
            if let Some(packed) = run("brotli", &[level, "-c"], &sample) {
                let out = brotli(&packed, usize::MAX);
                assert!(
                    out.as_ref() == Ok(&sample),
                    "brotli {level} {:?}",
                    out.err()
                );
            }
        }
        for level in ["-1", "-3", "-12", "-19"] {
            if let Some(packed) = run("zstd", &[level, "-c"], &sample) {
                let out = zstd(&packed, usize::MAX);
                assert!(out.as_ref() == Ok(&sample), "zstd {level} {:?}", out.err());
            }
        }
    }
}

#[test]
fn limits_and_damage_are_noticed() {
    let packed = deflate(&vec![0; 1_000_000]);
    assert_eq!(inflate(&packed, 1000).err(), Some(Error::TooLarge));
    assert_eq!(
        inflate(&packed[..20], usize::MAX).err(),
        Some(Error::Truncated)
    );
    for seed in 0..2000u32 {
        let mut bytes = gzip(include_bytes!("bits.rs"));
        let at = (seed.wrapping_mul(2_654_435_761) as usize) % bytes.len();
        bytes[at] ^= 1 << (seed % 8);
        let _ = gunzip(&bytes, 1 << 20);
        let _ = brotli(&bytes[at..], 1 << 20);
        let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd];
        frame.extend_from_slice(&bytes[at..]);
        let _ = zstd(&frame, 1 << 20);
    }
}

#[test]
fn checksums_match_known_values() {
    assert_eq!(crc32(0, b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xcbf4_3926);
    assert_eq!(crate::adler32(b"Wikipedia"), 0x11e6_0398);
}
