//! Decodes small files made with libopus, libvorbis and flac. Each of their
//! channels has a tone of its own, 300 Hz times its number, but for the low one
//! of Opus, which has 60 Hz.
//!
//! In the files a length of two bytes, the highest first, stands before each
//! packet, and the first packet is what the decoder starts with.

use audio::{Decode, Sound, flac, opus, vorbis};
use std::f64::consts::TAU;

/// Splits a file into its packets.
fn packets(mut data: &[u8]) -> Vec<&[u8]> {
    let mut packets = Vec::new();
    while let Some((length, rest)) = data.split_first_chunk() {
        let (packet, rest) = rest.split_at(u16::from_be_bytes(*length).into());
        packets.push(packet);
        data = rest;
    }
    packets
}

/// Returns which part of the energy of some samples a tone has.
fn part(samples: &[f32], rate: u32, tone: f64) -> f64 {
    let (mut cos, mut sin, mut energy) = (0.0, 0.0, 0.0);
    for (n, &sample) in samples.iter().enumerate() {
        let (angle, sample) = (TAU * tone * n as f64 / f64::from(rate), f64::from(sample));
        cos += sample * angle.cos();
        sin += sample * angle.sin();
        energy += sample * sample;
    }
    2.0 * (cos * cos + sin * sin) / (energy * samples.len() as f64)
}

/// Checks that each channel has its tone of `tones`, in Hz, away from both ends.
fn assert_tones(sound: &Sound, tones: &[f64]) {
    assert_eq!(sound.channels.len(), tones.len());
    let edge = sound.len() / 5;
    for (channel, &tone) in sound.channels.iter().zip(tones) {
        assert_eq!(channel.len(), sound.len());
        let samples = &channel[edge..sound.len() - edge];
        let level = samples.iter().fold(0.0, |most, x| x.abs().max(most));
        let part = part(samples, sound.rate, tone);
        assert!(part > 0.9, "{tone} Hz has {part} of its channel");
        assert!((0.3..0.55).contains(&level), "{tone} Hz is {level} loud");
    }
}

/// Decodes packets one after the other.
fn decode(decoder: &mut dyn Decode, packets: &[&[u8]]) -> Sound {
    let mut sound = Sound::default();
    for packet in packets {
        decoder.decode(packet, &mut sound).unwrap();
    }
    sound
}

/// Six channels of Opus come in the order of WAVE files. The low one keeps its
/// place although it only has low tones.
#[test]
fn opus_surround() {
    let packets = packets(include_bytes!("data/surround-opus.packets"));
    let mut decoder = opus::Decoder::new(packets[0]).unwrap();
    let sound = decode(&mut decoder, &packets[1..]);
    assert_eq!((sound.rate, sound.len()), (48000, 7 * 960));
    assert_tones(&sound, &[300.0, 600.0, 900.0, 60.0, 1500.0, 1800.0]);
}

/// Six channels of Vorbis come in the order of WAVE files, and blocks tell how
/// many samples there are.
#[test]
fn vorbis_surround() {
    let packets = packets(include_bytes!("data/surround-ogg.packets"));
    let mut decoder = vorbis::Decoder::new(packets[0]).unwrap();
    let blocks: Vec<usize> = packets[1..]
        .iter()
        .map(|packet| decoder.block(packet).unwrap())
        .collect();
    let sound = decode(&mut decoder, &packets[1..]);
    let length: usize = blocks.windows(2).map(|two| (two[0] + two[1]) / 4).sum();
    assert_eq!((sound.rate, sound.len()), (24000, length));
    assert_tones(&sound, &[300.0, 600.0, 900.0, 1200.0, 1500.0, 1800.0]);
}

/// Every sample of FLAC is right, and frames are found between other bytes.
#[test]
fn flac_exact() {
    let packets = packets(include_bytes!("data/tones-flac.packets"));
    let info = flac::Info::new(packets[0]).unwrap();
    let frames: Vec<flac::Frame> = flac::Frames::new(packets[1], info).collect();
    let data: Vec<&[u8]> = frames.iter().map(|frame| frame.data).collect();
    let mut decoder = flac::Decoder::new(packets[0]).unwrap();
    let sound = decode(&mut decoder, &data);
    assert_tones(&sound, &[300.0, 600.0]);
    let sum = (0..sound.len())
        .flat_map(|n| sound.channels.iter().map(move |channel| channel[n]))
        .fold(0u32, |sum, sample| {
            let sample = (sample * 32768.0) as i32;
            sum.wrapping_mul(31).wrapping_add_signed(sample)
        });
    assert_eq!((sound.len(), sum), (1600, 1_004_234_698));
    assert_eq!((frames[1].start, frames[1].samples), (512, 512));

    let mut torn = b"\xff\xf8 no frame \xff".to_vec();
    torn.extend(data[0]);
    torn.extend(b"\xff\xf9\xc9\x18");
    torn.extend(data[1]);
    let found: Vec<&[u8]> = flac::Frames::new(&torn, info).map(|x| x.data).collect();
    assert_eq!(found, data[..2]);
}

/// Speech goes on where packets are lost, better with the copies that the next
/// one has.
#[test]
fn opus_losses() {
    let packets = packets(include_bytes!("data/speech-opus.packets"));
    let whole = decode(&mut opus::Decoder::new(packets[0]).unwrap(), &packets[1..]);
    assert_tones(&whole, &[300.0, 600.0]);
    let error = |copies: bool| {
        let mut decoder = opus::Decoder::new(packets[0]).unwrap();
        let mut sound = Sound::default();
        for (n, packet) in packets.iter().enumerate().skip(1) {
            if n % 5 != 4 {
                decoder.decode(packet, &mut sound).unwrap();
                continue;
            }
            let samples = opus::samples(packet).unwrap();
            match packets.get(n + 1) {
                Some(next) if copies => decoder.recover(next, samples, &mut sound),
                _ => decoder.conceal(samples, &mut sound),
            }
            .unwrap();
        }
        assert_eq!(sound.len(), whole.len());
        let pairs = sound.channels.iter().flatten();
        let pairs = pairs.zip(whole.channels.iter().flatten());
        let error: f32 = pairs.map(|(a, b)| (a - b) * (a - b)).sum();
        error / whole.channels.iter().flatten().map(|x| x * x).sum::<f32>()
    };
    let (concealed, recovered) = (error(false), error(true));
    assert!(concealed < 0.3, "{concealed}");
    assert!(recovered < concealed / 2.0, "{recovered} {concealed}");
}

/// The gain in the header of Opus is applied, and factors mix the streams where
/// the header has some.
#[test]
fn opus_header() {
    let packets = packets(include_bytes!("data/speech-opus.packets"));
    let decode = |head: &[u8]| {
        let mut decoder = opus::Decoder::new(head).unwrap();
        decode(&mut decoder, &packets[1..4]).channels
    };
    let plain = decode(packets[0]);
    let mut head = packets[0].to_vec();
    head[16..18].copy_from_slice(&(-1541i16).to_le_bytes());
    let quiet = decode(&head);
    head[16..18].fill(0);
    head[18] = 3;
    head.extend([1, 1, 0, 0x40, 0, 0, 0, 0, 0, 0xc0]);
    let mixed = decode(&head);
    for n in 0..plain[0].len() {
        assert!((quiet[1][n] - plain[1][n] / 2.0).abs() < 1e-4);
        assert_eq!(mixed[0][n], plain[0][n] / 2.0);
        assert_eq!(mixed[1][n], plain[1][n] / -2.0);
    }
    assert!(opus::Decoder::new(&head[..25]).is_err());
}

/// The next number of a simple generator, less than `below`.
fn random(seed: &mut u64, below: usize) -> usize {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    (*seed >> 33) as usize % below
}

/// Checks that there are only real numbers and as many in all channels.
fn assert_sane(sound: &Sound) {
    let mut channels = sound.channels.iter();
    assert!(channels.all(|x| x.len() == sound.len() && x.iter().all(|x| x.is_finite())));
}

/// Packets of all kinds of Opus full of random bytes, with losses in between,
/// give sound that is as long as they say.
#[test]
fn opus_random() {
    let mut seed = 1;
    for channels in 1..=2 {
        let mut head = *b"OpusHead\x01\x02\0\0\x80\xbb\0\0\0\0\0";
        head[9] = channels;
        let mut decoder = opus::Decoder::new(&head).unwrap();
        for _ in 0..1500 {
            let mut packet: Vec<u8> = (0..1 + random(&mut seed, 200))
                .map(|_| random(&mut seed, 256) as u8)
                .collect();
            if random(&mut seed, 2) == 0 {
                packet[0] &= !3;
            }
            let mut sound = Sound::default();
            let Ok(samples) = opus::samples(&packet) else {
                assert!(decoder.decode(&packet, &mut sound).is_err());
                continue;
            };
            let samples = match random(&mut seed, 4) {
                0 => {
                    let lost = 120 * (1 + random(&mut seed, 48));
                    decoder.conceal(lost, &mut sound).unwrap();
                    lost
                }
                1 => {
                    let lost = 120 * (1 + random(&mut seed, 48));
                    decoder.recover(&packet, lost, &mut sound).unwrap();
                    lost
                }
                _ => {
                    decoder.decode(&packet, &mut sound).unwrap();
                    samples
                }
            };
            assert_eq!(sound.len(), samples);
            assert_sane(&sound);
        }
    }
}

/// Damaged packets and headers are either refused or give real numbers.
#[test]
fn damage() {
    /// Makes a decoder from a header.
    type Open = fn(&[u8]) -> Option<Box<dyn Decode>>;
    let files: [(&[u8], Open); 3] = [
        (include_bytes!("data/surround-opus.packets"), |head| {
            Some(Box::new(opus::Decoder::new(head).ok()?))
        }),
        (include_bytes!("data/surround-ogg.packets"), |head| {
            Some(Box::new(vorbis::Decoder::new(head).ok()?))
        }),
        (include_bytes!("data/tones-flac.packets"), |head| {
            Some(Box::new(flac::Decoder::new(head).ok()?))
        }),
    ];
    let mut seed = 1;
    for (data, open) in files {
        let packets = packets(data);
        for round in 0..200 {
            let mut spoil = |packet: &[u8], times: usize| {
                let mut packet = packet.to_vec();
                for _ in 0..times {
                    let at = random(&mut seed, packet.len());
                    packet[at] ^= 1 << random(&mut seed, 8);
                }
                packet.truncate(packet.len() - random(&mut seed, packet.len()) * (times / 4));
                packet
            };
            let head = spoil(packets[0], round % 3);
            let Some(mut decoder) = open(&head) else {
                continue;
            };
            let mut sound = Sound::default();
            for (n, packet) in packets[1..].iter().enumerate() {
                let _ = decoder.decode(&spoil(packet, (n + round) % 5), &mut sound);
            }
            assert_sane(&sound);
        }
    }
}
