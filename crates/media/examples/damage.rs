//! Checks that files give the same however their bytes come, and that broken ones
//! do no harm: `damage rounds file...`. Each file is read in one go, in pieces
//! from the front, and by loading only what is asked for, also after jumps. Then
//! it is damaged in as many ways as `rounds` says. Reports what is different,
//! takes longer than a second or needs far more memory than the file has.

use std::alloc::{GlobalAlloc, Layout, System};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

use media::playlist::{self, Playlist};
use media::{Kind, Movie, Next, Packet, Parser, decrypt};

/// How many bytes are in use.
static USED: AtomicUsize = AtomicUsize::new(0);

/// How many bytes were in use at most.
static MOST: AtomicUsize = AtomicUsize::new(0);

/// Counts the memory in use.
struct Counter;

unsafe impl GlobalAlloc for Counter {
    /// Allocates and counts.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MOST.fetch_max(
            USED.fetch_add(layout.size(), Relaxed) + layout.size(),
            Relaxed,
        );
        unsafe { System.alloc(layout) }
    }

    /// Frees and counts.
    unsafe fn dealloc(&self, place: *mut u8, layout: Layout) {
        USED.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(place, layout) }
    }
}

#[global_allocator]
static COUNTER: Counter = Counter;

/// Numbers that look random.
struct Dice(u64);

impl Dice {
    /// Returns a number below `end`.
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) as usize % end.max(1)
    }
}

/// What tells packets apart.
type Mark = (u32, i64, i64, i64, usize, bool, bool, (u32, u32), u64);

/// Returns what tells a packet from others.
fn mark(packet: &Packet) -> Mark {
    let sum = packet.bytes().iter().fold(0u64, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    });
    (
        packet.track,
        packet.time,
        packet.order,
        packet.duration,
        packet.bytes().len(),
        packet.is_key,
        packet.is_hidden,
        packet.cut,
        sum,
    )
}

/// Reads all packets of a file that is there.
fn all(movie: &Movie) -> Vec<Vec<Mark>> {
    let read = |id| {
        let mut place = movie.first();
        let mut marks = Vec::new();
        while let Next::Packet(packet) = movie.next(id, &mut place) {
            marks.push(mark(&packet));
        }
        marks
    };
    movie.tracks().iter().map(|track| read(track.id)).collect()
}

/// Adds the bytes that are asked for, and some more. Says that all is there if
/// they lie behind the end.
fn load(movie: &mut Movie, bytes: &[u8], range: Range<u64>, more: usize) -> bool {
    let start = (range.start as usize).min(bytes.len());
    let end = (range.end as usize).saturating_add(more).min(bytes.len());
    if start >= end {
        return movie.finish().is_ok();
    }
    movie
        .add(start as u64, Arc::from(&bytes[start..end]))
        .is_ok()
}

/// Reads a file from the front in pieces.
fn grown(bytes: &[u8], dice: &mut Dice, most: usize) -> Vec<Vec<Mark>> {
    let mut movie = Movie::new((dice.below(2) == 0).then_some(bytes.len() as u64));
    let mut at = 0;
    while at < bytes.len() {
        let end = (at + 1 + dice.below(most)).min(bytes.len());
        if movie.add(at as u64, Arc::from(&bytes[at..end])).is_err() {
            return Vec::new();
        }
        at = end;
    }
    match movie.finish() {
        Ok(()) => all(&movie),
        Err(_) => Vec::new(),
    }
}

/// Loads only what is asked for, jumps around and compares with what the whole
/// file gives.
fn asked(name: &str, bytes: &[u8], whole: &[Vec<Mark>], dice: &mut Dice, is_sound: bool) {
    let mut movie = Movie::new(Some(bytes.len() as u64));
    let mut count = 0;
    while !movie.is_ready() {
        let Some(range) = movie.needs() else {
            break;
        };
        count += 1;
        if !load(&mut movie, bytes, range, 200) || count > 100_000 {
            break;
        }
    }
    let ids: Vec<u32> = movie.tracks().iter().map(|track| track.id).collect();
    let end = whole
        .iter()
        .flatten()
        .map(|mark| mark.1)
        .max()
        .unwrap_or(0)
        .max(1);
    for _ in 0..8 {
        for (id, marks) in ids.iter().zip(whole) {
            let time = dice.below(end as usize) as i64;
            let mut place = loop {
                match movie.seek(*id, time) {
                    Ok(place) => break place,
                    Err(range) => {
                        count += 1;
                        if count > 200_000 || !load(&mut movie, bytes, range, 2000) {
                            return if is_sound {
                                println!("{name}: cannot jump")
                            };
                        }
                    }
                }
            };
            let mut found: Option<usize> = None;
            for step in 0..20 {
                match movie.next(*id, &mut place) {
                    Next::Packet(packet) => {
                        let own = mark(&packet);
                        let index = match found {
                            Some(index) => index + 1,
                            None => {
                                let same = |mark: &Mark| (mark.1, mark.8) == (own.1, own.8);
                                marks.iter().position(same).unwrap_or(marks.len())
                            }
                        };
                        found = Some(index);
                        if is_sound
                            && marks.get(index).map(|mark| (mark.1, mark.8)) != Some((own.1, own.8))
                        {
                            return println!(
                                "{name}: other packet {step} after jump to {time}: {own:?}"
                            );
                        }
                        let is_far = step == 0 && own.1 > time && index > 0;
                        if is_sound && is_far {
                            println!("{name}: jump to {time} leads to {}", own.1);
                        }
                    }
                    Next::Needs(range) => {
                        count += 1;
                        if count > 200_000 || !load(&mut movie, bytes, range, 2000) {
                            break;
                        }
                    }
                    Next::End => break,
                }
            }
        }
    }
}

/// Reads bytes as streams of Media Source of all kinds.
fn streams(bytes: &[u8], dice: &mut Dice) {
    let names = [
        "video/mp4",
        "video/webm",
        "audio/mpeg",
        "audio/aac",
        "video/mp2t",
    ];
    let all = names.into_iter().map(Kind::new).chain(Kind::of_part(bytes));
    for kind in all {
        let Some(mut parser) = Parser::new(&kind) else {
            continue;
        };
        let mut out = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let (piece, more) = rest.split_at((1 + dice.below(100_000)).min(rest.len()));
            rest = more;
            if parser.append(piece, &mut out).is_err() || dice.below(20) == 0 {
                parser.flush(&mut out);
                parser.reset();
            }
            out.clear();
        }
    }
}

/// Reads bytes as a playlist and chooses from it, and as something encrypted.
fn lists(bytes: &[u8]) {
    match playlist::read(&String::from_utf8_lossy(bytes), None) {
        Ok(Playlist::Choice(choice)) => {
            for own in choice.playable() {
                let _ = choice.sound(own, Some("x"));
            }
        }
        Ok(Playlist::Parts(parts)) => {
            let _ = parts.duration();
        }
        Err(_) => {}
    }
    if let Some((key, data)) = bytes.split_at_checked(16) {
        let _ = decrypt(key, [0; 16], &data[..data.len().min(4096) & !15]);
    }
}

/// Damages bytes in some way.
fn damage(bytes: &[u8], dice: &mut Dice) -> Vec<u8> {
    let mut made = bytes.to_vec();
    let near = if dice.below(2) == 0 { 2000 } else { usize::MAX };
    let near = near.min(made.len());
    for _ in 0..1 + dice.below(12) {
        let at = dice.below(near.min(made.len()));
        if made.is_empty() {
            break;
        }
        match dice.below(8) {
            0..=2 => made[at] ^= 1 << dice.below(8),
            3 => made[at] = [0, 0xff, 0x7f, 0x80][dice.below(4)],
            4 => {
                let end = (at + 4).min(made.len());
                made[at..end].fill([0, 0xff][dice.below(2)]);
            }
            5 => {
                let end = (at + 1 + dice.below(40)).min(made.len());
                made.drain(at..end);
            }
            6 => {
                let end = (at + 1 + dice.below(400)).min(made.len());
                let copy = made[at..end].to_vec();
                made.splice(at..at, copy);
            }
            _ if dice.below(4) == 0 => made.truncate(dice.below(made.len())),
            _ => made[at] = dice.below(256) as u8,
        }
    }
    made
}

/// Goes over the files.
fn main() {
    let mut arguments = std::env::args().skip(1);
    let rounds: usize = arguments
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let mut slowest = 0;
    let mut count = 0;
    for name in arguments {
        let Ok(bytes) = std::fs::read(&name) else {
            continue;
        };
        let whole = Movie::open(bytes.clone()).map_or(Vec::new(), |movie| all(&movie));
        for most in [1, 7, 100, 5000, 100_000] {
            if bytes.len() / most < 300_000 && grown(&bytes, &mut dice, most) != whole {
                println!("{name}: other packets in pieces of {most}");
            }
        }
        if !whole.is_empty() {
            asked(&name, &bytes, &whole, &mut dice, true);
        }
        for round in 0..rounds {
            let broken = damage(&bytes, &mut dice);
            let start = Instant::now();
            let before = USED.load(Relaxed);
            MOST.store(before, Relaxed);
            let marks = Movie::open(broken.clone()).map_or(Vec::new(), |movie| all(&movie));
            let _ = grown(&broken, &mut dice, 50_000);
            asked(&name, &broken, &marks, &mut dice, false);
            streams(&broken, &mut dice);
            lists(&broken);
            let used = MOST.load(Relaxed) - before;
            let time = start.elapsed().as_millis();
            slowest = slowest.max(time);
            count += 1;
            if time > 1000 || used > 20 * broken.len() + (200 << 20) {
                println!("{name} round {round}: {time} ms, {} MiB", used >> 20);
            }
        }
    }
    println!("{count} damaged files, the slowest took {slowest} ms");
}
