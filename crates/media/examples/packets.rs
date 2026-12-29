//! Shows what is in files: `packets [-p] [-s] file...`. Prints a line for each
//! file and track, and with `-p` one for each packet: track, time, order,
//! duration, size, `K` for a key frame, `D` for one that is hidden, and how many
//! samples are cut. With `-s` files are read as streams of Media Source, first
//! in one go and then in pieces, which has to give the same.
//! `packets -t` reads MIME types from the input, one in a line, and prints what
//! elements and Media Source answer.

use std::io::BufRead;

use media::{Event, Kind, Movie, Next, Packet, Parser, Track};

/// Prints a packet.
fn show(packet: &Packet) {
    println!(
        "{} {} {} {} {} {}{} {} {}{}{}",
        packet.track,
        packet.time,
        packet.order,
        packet.duration,
        packet.bytes().len(),
        if packet.is_key { 'K' } else { '_' },
        if packet.is_hidden { 'D' } else { '_' },
        packet.cut.0,
        packet.cut.1,
        if packet.alpha.is_some() { " alpha" } else { "" },
        if packet.setup.is_some() { " setup" } else { "" },
    );
}

/// Prints a track.
fn describe(track: &Track) {
    println!(
        "track {} {:?} {:?} setup {} skip {} warmup {} language {:?} label {:?} default {}",
        track.id,
        track.codec,
        track.content,
        track.setup.len(),
        track.skip,
        track.warmup,
        track.language,
        track.label,
        track.is_default,
    );
}

/// Shows a file as a media element sees it.
fn whole(name: &str, bytes: Vec<u8>, is_long: bool) {
    let movie = match Movie::open(bytes) {
        Ok(movie) => movie,
        Err(broken) => return println!("file {name} {broken:?}"),
    };
    println!("file {name} {}", movie.duration());
    for track in movie.tracks() {
        describe(track);
        let mut place = movie.first();
        while let Next::Packet(packet) = movie.next(track.id, &mut place) {
            if is_long {
                show(&packet);
            }
        }
    }
}

/// Reads a stream in pieces whose sizes `next` gives.
fn pieces(kind: &Kind, bytes: &[u8], mut next: impl FnMut() -> usize) -> (Vec<Event>, String) {
    let mut out = Vec::new();
    let Some(mut parser) = Parser::new(kind) else {
        return (out, String::from("no parser"));
    };
    let mut rest = bytes;
    while !rest.is_empty() {
        let (piece, more) = rest.split_at(next().clamp(1, rest.len()));
        rest = more;
        if let Err(broken) = parser.append(piece, &mut out) {
            return (out, format!("{broken:?}"));
        }
    }
    let is_inside = parser.is_inside();
    parser.flush(&mut out);
    (out, format!("inside {is_inside}"))
}

/// Shows a file as Media Source sees it.
fn source(name: &str, bytes: &[u8], is_long: bool) {
    let kind = Kind::new(match name.rsplit('.').next() {
        Some("mp3") => "audio/mpeg",
        Some("aac" | "adts") => "audio/aac",
        Some("webm" | "mkv") => "video/webm",
        Some("ts") => "video/mp2t",
        _ => "video/mp4",
    });
    let (events, result) = pieces(&kind, bytes, || bytes.len());
    println!("file {name} {result}");
    for event in &events {
        match event {
            Event::Start { tracks, duration } => {
                println!("start {duration:?}");
                tracks.iter().for_each(describe);
            }
            Event::Packet(packet) if is_long => show(packet),
            Event::Packet(_) => {}
        }
    }
    let flat = |events: Vec<Event>| -> Vec<Event> {
        let own = events.into_iter().map(|event| match event {
            Event::Packet(mut packet) => {
                packet.data = (packet.bytes().into(), 0..packet.bytes().len());
                packet.alpha = packet
                    .alpha
                    .map(|own| (own.0[own.1.clone()].into(), 0..own.1.len()));
                Event::Packet(packet)
            }
            event => event,
        });
        own.collect()
    };
    let events = flat(events);
    let mut state = bytes.len() as u64 | 1;
    for round in 0..12 {
        let next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            match round {
                0 => 1,
                _ => (state % (1 << round)) as usize * 3,
            }
        };
        let (other, end) = pieces(&kind, bytes, next);
        if flat(other) != events || end != result {
            println!("different in pieces: {name} {round}");
        }
    }
}

/// Goes over the arguments.
fn main() {
    let mut is_long = false;
    let mut is_source = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "-p" => is_long = true,
            "-s" => is_source = true,
            "-t" => {
                for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                    let kind = Kind::new(&line);
                    let answer = Some(kind.answer().text()).filter(|text| !text.is_empty());
                    let source = u8::from(kind.is_source());
                    println!("{}\t{source}\t{line}", answer.unwrap_or("-"));
                }
            }
            name => match std::fs::read(name) {
                Ok(bytes) if is_source => source(name, &bytes, is_long),
                Ok(bytes) => whole(name, bytes, is_long),
                Err(error) => println!("file {name} {error}"),
            },
        }
    }
}
