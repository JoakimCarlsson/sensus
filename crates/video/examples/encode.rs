//! Encodes raw pictures and checks what a decoder makes of them.
//!
//! Usage: `encode <av1|h264|vp8|vp9> <in.yuv> <width>x<height> <out> <kbit/s>
//! [name=value...]` or `encode <av1|h264|vp8|vp9> chance <rounds> [seed]`
//!
//! Names are `profile`, `depth`, `layers`, `frames` (a second), `count`,
//! `quantizer`, `live` and `key` (every how many pictures). The output is an IVF
//! file, or one of Annex B for H.264; with `-` nothing is written. Files of
//! more than 8 bits have samples of 16 bits, and profiles with full colour have
//! files with full colour. `chance` encodes noise and shapes with settings by
//! chance.

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;
use video::encode::{Kind, Order, Packet, Rate, Settings, encoder};
use video::{Decode, Frame, Layout, Meaning, Plane, Samples};

/// Returns the format of a name.
fn kind(name: &str) -> Option<Kind> {
    match name {
        "av1" => Some(Kind::Av1),
        "h264" => Some(Kind::H264),
        "vp8" => Some(Kind::Vp8),
        "vp9" => Some(Kind::Vp9),
        _ => None,
    }
}

/// Reports whether pictures of a profile have a colour sample for each pixel.
fn is_full(kind: Kind, profile: u8) -> bool {
    matches!((kind, profile), (Kind::Vp9, 1 | 3) | (Kind::Av1, 1))
}

/// Makes a decoder.
fn decoder(kind: Kind, setup: &[u8]) -> Option<Box<dyn Decode>> {
    Some(match kind {
        Kind::Av1 => Box::new(video::av1::Decoder::new(&[]).ok()?),
        Kind::H264 => Box::new(video::h264::Decoder::new(setup).ok()?),
        Kind::Vp8 => Box::new(video::vp8::Decoder::new(&[]).ok()?),
        Kind::Vp9 => Box::new(video::vp9::Decoder::new(&[]).ok()?),
    })
}

/// Returns how many samples a plane has in a row and how many rows.
fn size(frame: &Frame, plane: usize) -> (usize, usize) {
    let (right, below) = if plane == 0 {
        (0, 0)
    } else {
        frame.layout.shifts()
    };
    let width = frame.width.div_ceil(1 << right) as usize;
    (width, frame.height.div_ceil(1 << below) as usize)
}

/// Returns a sample.
fn sample(plane: &Plane, at: usize) -> i32 {
    match &plane.samples {
        Samples::Bytes(own) => own[at].into(),
        Samples::Words(own) => own[at].into(),
    }
}

/// Returns the sum of the squares of the differences of each plane.
fn squares(a: &Frame, b: &Frame) -> [u64; 3] {
    std::array::from_fn(|at| {
        let (width, height) = size(a, at);
        let (first, second) = (&a.planes[at], &b.planes[at]);
        let mut sum = 0;
        for y in 0..height {
            for x in 0..width {
                let own = sample(first, y * first.stride + x);
                let other = sample(second, y * second.stride + x);
                sum += i64::from(own - other).pow(2) as u64;
            }
        }
        sum
    })
}

/// Makes a picture of samples that lie one after the other.
fn picture(settings: &Settings, layout: Layout, bytes: &[u8], time: i64) -> Frame {
    let mut frame = Frame {
        width: settings.width,
        height: settings.height,
        depth: settings.depth,
        layout,
        meaning: Meaning {
            primaries: 1,
            transfer: 1,
            matrix: 1,
            is_full: false,
        },
        planes: Vec::new(),
        time,
    };
    let each = if settings.depth > 8 { 2 } else { 1 };
    let mut rest = bytes;
    for at in 0..3 {
        let (width, height) = size(&frame, at);
        let (own, more) = rest.split_at(width * height * each);
        rest = more;
        let samples = if each == 1 {
            Samples::Bytes(own.to_vec())
        } else {
            let words = own.as_chunks::<2>().0.iter();
            Samples::Words(words.map(|own| u16::from_le_bytes(*own)).collect())
        };
        frame.planes.push(Plane {
            samples,
            stride: width,
        });
    }
    frame
}

/// Returns how many bytes a picture has.
fn count(settings: &Settings, layout: Layout) -> usize {
    let (right, below) = layout.shifts();
    let color = settings.width.div_ceil(1 << right) * settings.height.div_ceil(1 << below);
    let all = settings.width * settings.height + 2 * color;
    all as usize * if settings.depth > 8 { 2 } else { 1 }
}

/// Puts units with their length in front as ones with start codes.
fn start_codes(mut data: &[u8], out: &mut Vec<u8>) {
    while let Some((head, rest)) = data.split_first_chunk::<4>() {
        let (own, more) = rest.split_at(u32::from_be_bytes(*head) as usize);
        out.extend([0, 0, 0, 1]);
        out.extend(own);
        data = more;
    }
}

/// Puts the sets of an `avcC` with start codes.
fn sets(setup: &[u8], out: &mut Vec<u8>) {
    let mut at = 5;
    for mask in [31, 255] {
        let count = setup[at] & mask;
        at += 1;
        for _ in 0..count {
            let size = usize::from(setup[at]) << 8 | usize::from(setup[at + 1]);
            out.extend([0, 0, 0, 1]);
            out.extend(&setup[at + 2..at + 2 + size]);
            at += 2 + size;
        }
    }
}

/// Makes a file of packets.
fn file(kind: Kind, settings: &Settings, setup: &[u8], packets: &[Packet]) -> Vec<u8> {
    let mut out = Vec::new();
    if kind == Kind::H264 {
        for own in packets {
            if own.is_key {
                sets(setup, &mut out);
            }
            start_codes(&own.data, &mut out);
        }
        return out;
    }
    out.extend(b"DKIF\0\0\x20\0");
    out.extend(match kind {
        Kind::Av1 => b"AV01",
        Kind::Vp9 => b"VP90",
        _ => b"VP80",
    });
    out.extend((settings.width as u16).to_le_bytes());
    out.extend((settings.height as u16).to_le_bytes());
    out.extend(30u32.to_le_bytes());
    out.extend(1u32.to_le_bytes());
    out.extend((packets.len() as u64).to_le_bytes());
    for (at, own) in packets.iter().enumerate() {
        let first: &[u8] = if kind == Kind::Av1 { &[0x12, 0] } else { &[] };
        out.extend(((own.data.len() + first.len()) as u32).to_le_bytes());
        out.extend((at as u64).to_le_bytes());
        out.extend(first);
        out.extend(&own.data);
    }
    out
}

/// Checks that a decoder shows what the encoder says.
fn check(decoder: &mut dyn Decode, packets: &[Packet], made: &Frame) -> Result<(), String> {
    let mut shown: Vec<Arc<Frame>> = Vec::new();
    for own in packets {
        let done = decoder.decode(&own.data, own.time, &mut shown);
        done.map_err(|broken| format!("broken: {}", broken.0))?;
        if decoder.was_damaged() {
            return Err("damaged".to_owned());
        }
    }
    decoder.flush(&mut shown);
    let own = shown.last().ok_or("nothing is shown")?;
    if (own.width, own.height, own.depth) != (made.width, made.height, made.depth) {
        return Err(format!("another size: {}x{}", own.width, own.height));
    }
    match squares(own, made) {
        [0, 0, 0] => Ok(()),
        far => Err(format!("differs: {far:?}")),
    }
}

/// Encodes a file.
fn encode(kind: Kind, args: &[String]) -> Result<(), String> {
    let [input, size, output, speed, more @ ..] = args else {
        return Err("too few arguments".to_owned());
    };
    let more: HashMap<&str, f64> = more
        .iter()
        .filter_map(|own| own.split_once('='))
        .filter_map(|(name, value)| Some((name, value.parse().ok()?)))
        .collect();
    let get = |name: &str, or: f64| more.get(name).copied().unwrap_or(or);
    let (width, height) = size.split_once('x').ok_or("no size")?;
    let speed: u64 = speed.parse().map_err(|_| "no bitrate")?;
    let quantizer = more.get("quantizer").map(|own| *own as u8);
    let settings = Settings {
        width: width.parse().map_err(|_| "no width")?,
        height: height.parse().map_err(|_| "no height")?,
        frames: get("frames", 30.0),
        rate: match quantizer {
            Some(_) => Rate::Quantizer,
            None => Rate::Even(speed * 1000),
        },
        profile: get("profile", 0.0) as u8,
        level: 0,
        depth: get("depth", 8.0) as u8,
        layers: get("layers", 1.0) as u8,
        is_live: get("live", 1.0) > 0.0,
    };
    let layout = if is_full(kind, settings.profile) {
        Layout::Full
    } else {
        Layout::Half
    };
    let bytes = std::fs::read(input).map_err(|error| error.to_string())?;
    let mut encoder = encoder(kind, &settings).ok_or("no such encoder")?;
    let mut checker = None;
    let (mut packets, mut taken, mut far) = (Vec::new(), 0.0, [0; 3]);
    let every = get("key", 0.0) as usize;
    let frames = bytes.chunks_exact(count(&settings, layout));
    for (at, own) in frames.take(get("count", 1e9) as usize).enumerate() {
        let frame = picture(&settings, layout, own, at as i64 * 33_333);
        let before = packets.len();
        let start = Instant::now();
        let order = Order {
            is_key: every > 0 && at % every == 0,
            quantizer,
        };
        let done = encoder.encode(&frame, order, &mut packets);
        taken += start.elapsed().as_secs_f64();
        done.map_err(|broken| broken.0.to_owned())?;
        let made = encoder.made().ok_or("nothing was made")?;
        if checker.is_none() {
            checker = decoder(kind, &encoder.setup());
        }
        let checker = checker.as_mut().ok_or("no decoder")?;
        check(&mut **checker, &packets[before..], &made).map_err(|own| format!("{at}: {own}"))?;
        let own = squares(&frame, &made);
        if std::env::var_os("EACH").is_some() {
            let size: usize = packets[before..].iter().map(|own| own.data.len()).sum();
            let one = own[0].max(1) as f64 / f64::from(settings.width * settings.height);
            let most = f64::from((1u32 << settings.depth) - 1);
            println!("{at} {size} {:.2}", 10.0 * (most * most / one).log10());
        }
        far = std::array::from_fn(|at| far[at] + own[at]);
    }
    let bits = packets.iter().map(|own| own.data.len()).sum::<usize>() as f64 * 8.0;
    let seconds = packets.len() as f64 / 30.0;
    let most = f64::from((1u32 << settings.depth) - 1);
    let whole = f64::from(settings.width * settings.height) * packets.len() as f64;
    let (right, below) = layout.shifts();
    let sizes = [whole, whole / f64::from(1 << (right + below))];
    let quality = |far: u64, count: f64| 10.0 * (most * most * count / far.max(1) as f64).log10();
    println!(
        "{:.0} kbit/s  Y {:.2} U {:.2} V {:.2} dB  {:.1} pictures/s",
        bits / seconds / 1000.0,
        quality(far[0], sizes[0]),
        quality(far[1], sizes[1]),
        quality(far[2], sizes[1]),
        packets.len() as f64 / taken,
    );
    if output != "-" {
        let own = file(kind, &settings, &encoder.setup(), &packets);
        std::fs::write(output, own).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Returns the next number of a row that looks like chance.
fn next(state: &mut u64) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    (*state >> 16) as u32
}

/// Encodes pictures and settings by chance.
fn chance(kind: Kind, rounds: usize, seed: u64) -> Result<(), String> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let (mut made_any, mut refused) = (0, 0);
    for round in 0..rounds {
        let state = &mut state;
        let side = |state: &mut u64| match next(state) % 8 {
            0 => 1,
            1 => 2 + next(state) % 15,
            7 => 1 + next(state) % 700,
            _ => 1 + next(state) % 200,
        };
        let even = if kind == Kind::H264 { 2 } else { 1 };
        let profile = match kind {
            Kind::H264 => [66, 77, 100][next(state) as usize % 3],
            Kind::Vp8 => 0,
            Kind::Vp9 => next(state) as u8 % 4,
            Kind::Av1 => next(state) as u8 % 2,
        };
        let depth = match kind {
            Kind::Vp9 if profile > 1 => 10 + 2 * (next(state) as u8 % 2),
            Kind::Av1 => 8 + 2 * (next(state) as u8 % 2),
            _ => 8,
        };
        let is_wide = next(state).is_multiple_of(16);
        let settings = Settings {
            width: if is_wide {
                2000 + next(state) % 1500 * 2
            } else {
                side(state) * even
            },
            height: if is_wide { 64 } else { side(state) * even },
            frames: f64::from(next(state) % 61),
            rate: match next(state) % 4 {
                0 => Rate::Quantizer,
                1 => Rate::Varied(1 << (next(state) % 27)),
                _ => Rate::Even(1 << (next(state) % 27)),
            },
            profile,
            level: 0,
            depth,
            layers: 1 + next(state) as u8 % 3,
            is_live: next(state).is_multiple_of(2),
        };
        let layout = if is_full(kind, profile) {
            Layout::Full
        } else {
            Layout::Half
        };
        let Some(mut encoder) = encoder(kind, &settings) else {
            refused += 1;
            continue;
        };
        let (mut packets, mut checker) = (Vec::new(), None);
        let bytes = count(&settings, layout);
        let mut own: Vec<u8> = Vec::new();
        for at in 0..1 + next(state) % 12 {
            let how = next(state) % 6;
            if own.is_empty() || how == 0 {
                let (a, b) = (next(state), next(state) % 255 + 1);
                own = (0..bytes)
                    .map(|place| match a % 4 {
                        0 => next(state) as u8,
                        1 => (place as u32 / b) as u8,
                        2 => [0, 255][place / b as usize % 2],
                        _ => (next(state) % b) as u8,
                    })
                    .collect();
            } else if how < 4 {
                own.rotate_right(next(state) as usize % bytes.min(40));
            }
            let mut shown = own.clone();
            if depth > 8 {
                let high = shown.iter_mut().skip(1).step_by(2);
                high.for_each(|byte| *byte &= (1 << (depth - 8)) - 1);
            }
            let frame = picture(&settings, layout, &shown, i64::from(at) * 20_000);
            let order = Order {
                is_key: next(state).is_multiple_of(6),
                quantizer: (!next(state).is_multiple_of(4)).then(|| next(state) as u8),
            };
            let before = packets.len();
            let done = encoder.encode(&frame, order, &mut packets);
            done.map_err(|broken| format!("{round}: {settings:?}: {}", broken.0))?;
            let made = encoder.made().ok_or("nothing was made")?;
            if checker.is_none() {
                checker = decoder(kind, &encoder.setup());
            }
            let checker = checker.as_mut().ok_or("no decoder")?;
            check(&mut **checker, &packets[before..], &made)
                .map_err(|own| format!("{round} picture {at}: {settings:?}: {own}"))?;
            made_any += 1;
        }
    }
    println!("{made_any} pictures are right, {refused} settings were refused");
    Ok(())
}

/// Does what the arguments ask for.
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match &args[..] {
        [name, what, more @ ..] => match (kind(name), &what[..]) {
            (None, _) => Err("no such format".to_owned()),
            (Some(kind), "chance") => {
                let get = |at: usize| more.get(at).and_then(|own| own.parse().ok());
                chance(kind, get(0).unwrap_or(100) as usize, get(1).unwrap_or(1))
            }
            (Some(kind), _) => encode(kind, &args[1..]),
        },
        _ => Err("usage: encode <format> <in.yuv> <width>x<height> <out> <kbit/s>".to_owned()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
