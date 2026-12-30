//! Reads pictures and writes them as raw pixels, those that move with all
//! their frames, or the first frame in another format.
//!
//! Usage: `decode <raw|png|jpeg|webp|webp=quality> <picture> <out>`

use std::process::ExitCode;

/// Converts a picture.
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, format, from, to] = &arguments[..] else {
        eprintln!("usage: decode <raw|png|jpeg|webp|webp=quality> <picture> <out>");
        return ExitCode::FAILURE;
    };
    let data = std::fs::read(from).unwrap_or_default();
    let start = std::time::Instant::now();
    let first = match image::read(&data) {
        Ok(picture) => picture,
        Err(broken) => {
            println!("broken: {}", broken.0);
            return ExitCode::FAILURE;
        }
    };
    let read = start.elapsed();
    let start = std::time::Instant::now();
    let mut reel = image::Reel::read(&data);
    let count = reel.as_ref().map_or(1, image::Reel::count);
    let own = &first.bitmap;
    let out = match format.as_str() {
        "png" => image::write_png(own),
        "jpeg" => image::write_jpeg(own, 92, false),
        kind if kind.starts_with("webp") => {
            let quality = kind.strip_prefix("webp=").and_then(|own| own.parse().ok());
            image::write_webp(own, quality)
        }
        _ => {
            let mut out = own.pixels.as_flattened().to_vec();
            for at in 1..count {
                let next = reel.as_mut().and_then(|reel| reel.frame(&data, at).ok());
                let pixels = next.map(|next| next.bitmap.pixels).unwrap_or_default();
                out.extend_from_slice(pixels.as_flattened());
            }
            out
        }
    };
    println!(
        "{} {} {count} {} {} {read:?} {:?}",
        own.width,
        own.height,
        reel.as_ref().map_or(1, image::Reel::loops),
        first.orientation,
        start.elapsed()
    );
    if std::fs::write(to, out).is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
