//! Damages pictures in thousands of ways and reads them.
//!
//! Usage: `harm <times> <picture>...`

use std::time::{Duration, Instant};

/// Returns the next made-up number.
fn next(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1);
    *state >> 33
}

/// Returns the most memory this process ever had, in KB.
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
    let number = line.and_then(|line| line.split_whitespace().next()?.parse().ok());
    number.unwrap_or(0)
}

/// Reads everything a file has.
fn read(data: &[u8], state: &mut u64) {
    let _ = image::measure(data);
    let _ = image::read(data);
    let _ = image::samples(data);
    let _ = image::has_item(data);
    let _ = image::is_whole(data);
    if let Some(mut reel) = image::Reel::read(data) {
        let count = reel.count();
        for at in 0..count.min(12) {
            let _ = reel.frame(data, at);
        }
        for _ in 0..4 {
            let _ = reel.frame(data, next(state) as usize % count.max(1));
        }
    }
}

/// Damages each file.
fn main() {
    let arguments: Vec<String> = std::env::args().collect();
    let times: u64 = arguments[1].parse().unwrap_or(100);
    let mut state = 7;
    let mut slowest = (Duration::ZERO, String::new());
    for path in &arguments[2..] {
        let whole = std::fs::read(path).unwrap_or_default();
        let start = Instant::now();
        read(&whole, &mut state);
        let usual = start.elapsed();
        for time in 0..times {
            let mut data = whole.clone();
            let size = data.len().max(1) as u64;
            for _ in 0..1 + next(&mut state) % 8 {
                let near = if time % 2 == 0 { size.min(200) } else { size };
                let at = (next(&mut state) % near) as usize;
                match next(&mut state) % 5 {
                    0 => data.truncate(at.max(8)),
                    1 => {
                        let end = (at + 1 + next(&mut state) as usize % 9).min(data.len());
                        if at < end {
                            data.drain(at..end);
                        }
                    }
                    2 if at < data.len() => data[at] = [0, 255, 127, 128][at % 4],
                    _ if at < data.len() => data[at] ^= 1 << (next(&mut state) % 8),
                    _ => {}
                }
            }
            let before = peak();
            let start = Instant::now();
            read(&data, &mut state);
            let took = start.elapsed();
            let more = peak() - before;
            if took > usual * 8 + Duration::from_millis(1500) || more > 150_000 {
                println!(
                    "{path} {time}: {took:?} (whole {usual:?}), {more} KB more, {} bytes",
                    data.len()
                );
            }
            if took > slowest.0 {
                slowest = (took, format!("{path} {time}"));
            }
        }
    }
    println!("slowest {slowest:?}, peak {} KB", peak());
}
