//! Reads pictures and writes them as raw pixels or in another format.
//!
//! Usage: `decode <raw|png|jpeg|webp> <picture> <out>`

use std::process::ExitCode;

/// Converts a picture.
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, format, from, to] = &arguments[..] else {
        eprintln!("usage: decode <raw|png|jpeg|webp> <picture> <out>");
        return ExitCode::FAILURE;
    };
    let data = std::fs::read(from).unwrap_or_default();
    let start = std::time::Instant::now();
    let picture = match image::read(&data) {
        Ok(picture) => picture,
        Err(broken) => {
            println!("broken: {}", broken.0);
            return ExitCode::FAILURE;
        }
    };
    let read = start.elapsed();
    let start = std::time::Instant::now();
    let first = picture.first();
    let out = match format.as_str() {
        "png" => image::write_png(first),
        "jpeg" => image::write_jpeg(first, 92),
        "webp" => image::write_webp(first, None),
        _ => {
            let frames = picture.frames.iter();
            frames
                .flat_map(|frame| frame.bitmap.pixels.as_flattened().to_vec())
                .collect()
        }
    };
    println!(
        "{} {} {} {} {} {read:?} {:?}",
        first.width,
        first.height,
        picture.frames.len(),
        picture.loops,
        picture.orientation,
        start.elapsed()
    );
    if std::fs::write(to, out).is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
