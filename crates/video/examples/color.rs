//! Turns raw planes into red, green, blue and alpha and says how long it took.
//!
//! Usage: `color <raw> <width> <height> <depth> <gray|420|422|444>
//! <primaries> <transfer> <matrix> <full|limited> <video|still> <out>`

use std::process::ExitCode;
use video::{Frame, Layout, Meaning, Plane, Samples, Shades};

/// Takes a plane off the front of raw data.
fn take(data: &mut &[u8], width: usize, height: usize, depth: u8) -> Plane {
    let count = width * height;
    let samples = if depth == 8 {
        let (own, rest) = data.split_at(count);
        *data = rest;
        Samples::Bytes(own.to_vec())
    } else {
        let (own, rest) = data.split_at(count * 2);
        *data = rest;
        let pairs = own.as_chunks::<2>().0.iter();
        Samples::Words(pairs.map(|two| u16::from_le_bytes(*two)).collect())
    };
    Plane {
        samples,
        stride: width,
    }
}

/// Converts a picture.
fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().collect();
    let [_, from, rest @ .., to] = &arguments[..] else {
        return ExitCode::FAILURE;
    };
    let [
        width,
        height,
        depth,
        layout,
        primaries,
        transfer,
        matrix,
        range,
        how,
    ] = rest
    else {
        eprintln!("too few or too many arguments");
        return ExitCode::FAILURE;
    };
    let number = |text: &String| text.parse::<u32>().unwrap_or_default();
    let (width, height, depth) = (number(width), number(height), number(depth) as u8);
    let layout = match layout.as_str() {
        "420" => Layout::Half,
        "422" => Layout::HalfWide,
        "444" => Layout::Full,
        _ => Layout::Gray,
    };
    let data = std::fs::read(from).unwrap_or_default();
    let mut left = &data[..];
    let (right, down) = layout.shifts();
    let count = if layout == Layout::Gray { 1 } else { 3 };
    let planes = (0..count).map(|plane| {
        let (right, down) = if plane == 0 { (0, 0) } else { (right, down) };
        let own = (width.div_ceil(1 << right), height.div_ceil(1 << down));
        take(&mut left, own.0 as usize, own.1 as usize, depth)
    });
    let frame = Frame {
        width,
        height,
        depth,
        layout,
        meaning: Meaning {
            primaries: number(primaries) as u8,
            transfer: number(transfer) as u8,
            matrix: number(matrix) as u8,
            is_full: range == "full",
        },
        planes: planes.collect(),
        time: 0,
    };
    let start = std::time::Instant::now();
    let pixels = if how == "video" {
        frame.to_rgba()
    } else {
        frame.to_rgba_still(Shades::of(frame.meaning, None).as_ref())
    };
    println!("{:?}", start.elapsed());
    match std::fs::write(to, pixels.as_flattened()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
