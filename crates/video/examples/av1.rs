//! Decodes an IVF file of AV1 and writes its samples, or measures how long
//! that takes: `av1 file.ivf [out.yuv | -]`.

use std::io::{BufWriter, Write};
use std::time::Instant;
use video::{Decode, Frame, Samples, av1};

/// Writes the samples of a frame, those of more than 8 bits as two bytes.
fn write(frame: &Frame, out: &mut dyn Write) -> std::io::Result<()> {
    for plane in &frame.planes {
        match &plane.samples {
            Samples::Bytes(bytes) => out.write_all(bytes)?,
            Samples::Words(words) => {
                let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
                out.write_all(&bytes)?;
            }
        }
    }
    Ok(())
}

/// Returns the packets of an IVF file.
fn packets(file: &[u8]) -> Vec<&[u8]> {
    let mut packets = Vec::new();
    let mut rest = file.get(32..).unwrap_or_default();
    while let Some((head, behind)) = rest.split_first_chunk::<12>() {
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let (packet, behind) = behind.split_at(size.min(behind.len()));
        packets.push(packet);
        rest = behind;
    }
    packets
}

/// Decodes the file named first.
fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let file = std::fs::read(args.next().expect("a file is needed"))?;
    let mut out: Option<Box<dyn Write>> = match args.next().as_deref() {
        None => None,
        Some("-") => Some(Box::new(BufWriter::new(std::io::stdout()))),
        Some(path) => Some(Box::new(BufWriter::new(std::fs::File::create(path)?))),
    };
    let mut decoder = av1::Decoder::new(&[]).expect("nothing can be broken");
    let mut frames = Vec::new();
    let mut count = 0;
    let start = Instant::now();
    for (at, packet) in packets(&file).into_iter().enumerate() {
        if let Err(error) = decoder.decode(packet, at as i64, &mut frames) {
            eprintln!("packet {at}: {}", error.0);
        }
        count += frames.len();
        for frame in frames.drain(..) {
            if let Some(out) = &mut out {
                write(&frame, out)?;
            }
        }
    }
    let time = start.elapsed().as_secs_f64();
    eprintln!("{count} frames, {:.1} per second", count as f64 / time);
    Ok(())
}
