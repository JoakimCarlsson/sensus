//! Encodes WAVE files of 16 bits with Opus: `encode IN.wav OUT.opus [name=value...]`
//! writes an Ogg file, `encode IN.wav OUT.bit ...` one that also has the state of
//! the entropy coder, which `sound` compares. Names are those of the settings.
//! `encode --random COUNT` encodes noise with random settings and decodes it.

use audio::opus::encode::{Encoder, Purpose, Settings, Signal};
use audio::{Decode, Sound, opus, resample};
use std::time::Instant;

/// Reads a WAVE file.
fn read(path: &str) -> Sound {
    let data = std::fs::read(path).expect("a file");
    let word = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
    let channels = usize::from(word(22));
    let rate = u32::from(word(24)) | u32::from(word(26)) << 16;
    let start = data
        .windows(4)
        .position(|own| own == b"data")
        .expect("samples")
        + 8;
    let samples: Vec<f32> = data[start..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|own| f32::from(i16::from_le_bytes([own[0], own[1]])) / 32768.0)
        .collect();
    let channel = |n: usize| samples.iter().skip(n).step_by(channels).copied().collect();
    Sound {
        rate,
        channels: (0..channels).map(channel).collect(),
    }
}

/// Adds a page of Ogg with one packet.
fn page(out: &mut Vec<u8>, packet: &[u8], kind: u8, time: u64, number: u32) {
    let start = out.len();
    out.extend(b"OggS\0");
    out.push(kind);
    out.extend(time.to_le_bytes());
    out.extend(7u32.to_le_bytes());
    out.extend(number.to_le_bytes());
    out.extend([0; 4]);
    out.push((packet.len() / 255 + 1) as u8);
    out.extend(std::iter::repeat_n(255, packet.len() / 255));
    out.push((packet.len() % 255) as u8);
    out.extend(packet);
    let sum = out[start..].iter().fold(0u32, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte) << 24, |sum, _| {
            sum << 1 ^ if sum >> 31 == 1 { 0x04c1_1db7 } else { 0 }
        })
    });
    out[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
}

/// Changes a setting that has a name.
fn set(settings: &mut Settings, name: &str, value: &str) {
    let number = value.parse().unwrap_or(0);
    match name {
        "bits" => settings.bits = Some(number),
        "varies" => settings.varies = number == 1,
        "samples" => settings.samples = number as usize,
        "complexity" => settings.complexity = number as u8,
        "lost" => settings.lost = number as u8,
        "copies" => settings.copies = number == 1,
        "pauses" => settings.pauses = number == 1,
        "purpose" => {
            settings.purpose = [Purpose::Sound, Purpose::Speech, Purpose::Quick][number as usize];
        }
        "signal" => {
            settings.signal = [Signal::Unknown, Signal::Voice, Signal::Music][number as usize];
        }
        _ => panic!("{name}"),
    }
}

/// Encodes noise, silence and tones that change at random.
fn random(count: u32) {
    let mut seed = 5u32;
    let mut next = move |most: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % most
    };
    for turn in 0..count {
        let rate = [8000, 12_000, 16_000, 24_000, 44_100, 48_000, 48_000][next(7) as usize];
        let mut settings = Settings::new(rate, 1 + next(2) as usize);
        let (is_set, size) = (next(8) > 0, 8 + next(12));
        settings.bits = is_set.then(|| 500 + next(1 << size));
        settings.varies = next(2) == 0;
        settings.samples = 120 * (1 + next(48) as usize);
        settings.complexity = next(11) as u8;
        settings.lost = next(101) as u8;
        settings.copies = next(2) == 0;
        settings.pauses = next(2) == 0;
        settings.purpose = [Purpose::Sound, Purpose::Speech, Purpose::Quick][next(3) as usize];
        settings.signal = [Signal::Unknown, Signal::Voice, Signal::Music][next(3) as usize];
        let mut encoder = Encoder::new(settings);
        let mut decoder = opus::Decoder::new(&settings.head()).expect("a header");
        let mut out = Sound::default();
        let (mut kind, mut loud, mut step) = (0, 0.0, 0.0f32);
        let mut angle = 0.0f32;
        for packet in 0..40 {
            if next(6) == 0 {
                kind = next(5);
                loud = [0.0, 1e-6, 0.01, 0.3, 1.0, 50.0][next(6) as usize];
                step = next(3000) as f32 / 1000.0;
            }
            let mut input = vec![Vec::new(); settings.channels];
            for _ in 0..settings.samples {
                angle = (angle + step) % std::f32::consts::TAU;
                for (n, input) in input.iter_mut().enumerate() {
                    let noise = next(1 << 16) as f32 / 32768.0 - 1.0;
                    let own = match kind {
                        0 => noise,
                        1 => angle.sin(),
                        2 => angle.sin().signum() * if n == 0 { 1.0 } else { -1.0 },
                        3 if next(4000) == 0 => noise,
                        3 => 0.0,
                        _ if noise > 0.999 => f32::NAN,
                        _ => noise * f32::INFINITY,
                    };
                    input.push(own * loud);
                }
            }
            if let Some(data) = encoder.encode(&input) {
                let before = out.len();
                decoder.decode(&data, &mut out).expect("a good packet");
                assert_eq!(
                    out.len() - before,
                    settings.samples,
                    "{turn} {packet} {settings:?}"
                );
                assert_eq!(
                    decoder.state(),
                    encoder.state(),
                    "{turn} {packet} {settings:?}"
                );
                if !settings.varies {
                    let bits = settings.bits.unwrap_or(0).max(6000) as usize;
                    let most = bits * settings.samples / 48000 / 8 + 2 * settings.samples / 120 + 8;
                    let auto = settings.bits.is_none();
                    assert!(
                        auto || data.len() <= most,
                        "{turn} {} {settings:?}",
                        data.len()
                    );
                }
            }
        }
    }
    println!("{count} settings are fine");
}

/// Runs the program.
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments[0] == "--random" {
        return random(arguments[1].parse().expect("a count"));
    }
    let sound = read(&arguments[0]);
    let mut settings = Settings::new(sound.rate, sound.channels.len());
    for argument in &arguments[2..] {
        let (name, value) = argument.split_once('=').expect("name=value");
        set(&mut settings, name, value);
    }
    let mut sound = resample::resample(&sound, 48000);
    let length = sound.len();
    let whole = (length + settings.skip()).next_multiple_of(settings.samples);
    for channel in &mut sound.channels {
        channel.resize(whole, 0.0);
    }
    let started = Instant::now();
    let mut encoder = Encoder::new(settings);
    let mut packets = Vec::new();
    for start in (0..whole).step_by(settings.samples) {
        let channels = sound.channels.iter();
        let input: Vec<&[f32]> = channels
            .map(|own| &own[start..start + settings.samples])
            .collect();
        packets.push((encoder.encode(&input), encoder.state()));
    }
    let taken = started.elapsed().as_secs_f64();
    let bytes: usize = packets.iter().flat_map(|own| &own.0).map(Vec::len).sum();
    let seconds = whole as f64 / 48000.0;
    eprintln!(
        "{:.1} kbit/s, {:.0} times real time",
        bytes as f64 * 8.0 / seconds / 1000.0,
        seconds / taken
    );
    let mut out = Vec::new();
    if arguments[1].ends_with(".bit") {
        for (packet, state) in packets {
            let packet = packet.unwrap_or_default();
            out.extend((packet.len() as u32).to_be_bytes());
            out.extend(state.to_be_bytes());
            out.extend(packet);
        }
    } else {
        page(&mut out, &settings.head(), 2, 0, 0);
        page(&mut out, b"OpusTags\x06\0\0\0sensus\0\0\0\0", 0, 0, 1);
        let count = packets.len();
        for (n, (packet, _)) in packets.into_iter().enumerate() {
            let is_last = n + 1 == count;
            let time = match is_last {
                true => length + settings.skip(),
                false => (n + 1) * settings.samples,
            };
            let packet = packet.unwrap_or_default();
            if !packet.is_empty() || is_last {
                page(
                    &mut out,
                    &packet,
                    if is_last { 4 } else { 0 },
                    time as u64,
                    n as u32 + 2,
                );
            }
        }
    }
    std::fs::write(&arguments[1], out).expect("a file");
}
