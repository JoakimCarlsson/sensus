//! Decodes small files that ffmpeg and lame made of a tone of 1000 Hz, which is
//! half as loud on the right as on the left.

use audio::{Decode, Sound, aac, mp3};
use std::f64::consts::PI;

/// Decodes AAC with ADTS headers, each packet changed first.
fn read_aac(data: &[u8], change: impl Fn(&[u8]) -> Vec<u8>) -> Sound {
    let mut rest = data;
    let first = aac::Header::read(data).expect("a header");
    let mut decoder = aac::Decoder::new(&first.setup).expect("a set up");
    let mut out = Sound::default();
    while let Some(header) = aac::Header::read(rest) {
        let packet = change(&rest[header.start..header.length]);
        decoder.decode(&packet, &mut out).expect("a packet");
        rest = &rest[header.length..];
    }
    assert!(rest.is_empty());
    out
}

/// Decodes MP2 or MP3.
fn read_mpeg(data: &[u8]) -> Sound {
    let mut rest = data;
    let mut decoder = mp3::Decoder::new();
    let mut out = Sound::default();
    while let Some(header) = mp3::Header::read(rest) {
        let (packet, more) = rest.split_at(header.length);
        decoder.decode(packet, &mut out).expect("a packet");
        rest = more;
    }
    assert!(rest.is_empty());
    out
}

/// Returns how strong the waves from one frequency to another are in the middle
/// of a channel, as the amplitude of a single wave that is as strong.
fn strength(sound: &Sound, channel: usize, from: f64, to: f64) -> f64 {
    let samples = &sound.channels[channel][sound.len() / 2 - 1024..][..2048];
    let step = f64::from(sound.rate) / 2048.0;
    let power = |bin: usize| {
        let (mut re, mut im) = (0.0, 0.0);
        for (at, &sample) in samples.iter().enumerate() {
            let turn = 2.0 * PI * at as f64 / 2048.0;
            let sample = f64::from(sample) * (1.0 - turn.cos());
            re += sample * (turn * bin as f64).cos();
            im += sample * (turn * bin as f64).sin();
        }
        (re * re + im * im) / (1024.0 * 1024.0) / 1.5
    };
    let bins = (from / step) as usize..(to / step) as usize;
    bins.map(power).sum::<f64>().sqrt()
}

/// Checks that a channel holds the tone and little else.
fn check(sound: &Sound, channel: usize, level: f64) {
    let tone = strength(sound, channel, 900.0, 1100.0);
    assert!((tone / level - 1.0).abs() < 0.1, "{tone} is not {level}");
    let rest = strength(sound, channel, 1200.0, f64::from(sound.rate) / 2.0);
    assert!(rest < level / 20.0, "{rest} beside {level}");
}

/// Files of AAC hold the tone.
#[test]
fn plain_aac() {
    let sound = read_aac(include_bytes!("data/stereo-44.aac"), <[u8]>::to_vec);
    assert_eq!(
        (sound.rate, sound.channels.len(), sound.len()),
        (44100, 2, 17408)
    );
    check(&sound, 0, 0.4);
    check(&sound, 1, 0.2);
}

/// Files of layers II and III hold the tone.
#[test]
fn layers() {
    let sound = read_mpeg(include_bytes!("data/stereo-44.mp2"));
    assert_eq!(
        (sound.rate, sound.channels.len(), sound.len()),
        (44100, 2, 16128)
    );
    check(&sound, 0, 0.4);
    check(&sound, 1, 0.2);
    let sound = read_mpeg(include_bytes!("data/stereo-24.mp3"));
    assert_eq!(
        (sound.rate, sound.channels.len(), sound.len()),
        (24000, 2, 9792)
    );
    check(&sound, 0, 0.4);
    check(&sound, 1, 0.2);
    let sound = read_mpeg(include_bytes!("data/mono-16.mp3"));
    assert_eq!(
        (sound.rate, sound.channels.len(), sound.len()),
        (16000, 1, 6912)
    );
    check(&sound, 0, 0.3);
}

/// Adds spectral band replication to a packet that ends right behind its last
/// element: noise from 9.6 to 19.3 kHz. Bits of parametric stereo may follow.
fn replicate(packet: &[u8], stereo: &str) -> Vec<u8> {
    let mut bits: String = packet.iter().map(|byte| format!("{byte:08b}")).collect();
    bits.truncate(bits.rfind("111").expect("an end"));
    let header = "1 0 1111 1110 000 00 0 0";
    let grid = "0 00 00 1 0 0 0000";
    let levels = "0101000 000000000000000000 00000 0 0";
    let content = format!("1101 {header} {grid} {levels} {stereo}").replace(' ', "");
    let size = content.len().div_ceil(8).max(16);
    let (count, width) = (size - 14, size * 8);
    bits += &format!("1101111{count:08b}{content:0<width$}111");
    while !bits.len().is_multiple_of(8) {
        bits.push('0');
    }
    let byte = |at| u8::from_str_radix(&bits[at..at + 8], 2).expect("bits");
    (0..bits.len()).step_by(8).map(byte).collect()
}

/// High sounds are made up, and one channel is made into two.
#[test]
fn replicated_aac() {
    let data = include_bytes!("data/mono-22.aac");
    let plain = read_aac(data, <[u8]>::to_vec);
    assert_eq!(
        (plain.rate, plain.channels.len(), plain.len()),
        (22050, 1, 9216)
    );
    check(&plain, 0, 0.125);
    let sound = read_aac(data, |packet| replicate(packet, "0"));
    assert_eq!(
        (sound.rate, sound.channels.len(), sound.len()),
        (44100, 2, 18432)
    );
    assert_eq!(sound.channels[0], sound.channels[1]);
    let levels = "1 0100 10 1 1 000 0 0 0 01 0 100 100 100 100 000000";
    let wide = read_aac(data, |packet| replicate(packet, levels));
    assert!(strength(&sound, 0, 1200.0, 9000.0) < 0.001);
    let high = strength(&sound, 0, 9600.0, 19300.0);
    assert!((high / 0.02 - 1.0).abs() < 0.2, "{high}");
    let [left, right] = [0, 1].map(|channel| strength(&wide, channel, 900.0, 1100.0));
    assert!((left / right - 10f64.sqrt()).abs() < 0.01, "{left} {right}");
}
