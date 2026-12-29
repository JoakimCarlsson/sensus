//! Changes the pixels of a `VideoFrame` to the size, layout and depth an
//! encoder wants.

use super::color::ColorSpace;
use super::frame::Shot;
use super::layout::{Kind, Rect};
use super::store::Store;
use video::{Frame, Layout, Meaning, Plane, Samples};

/// The pictures an encoder wants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Pixels in a row.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// How many colour samples there are: [`Layout::Half`] or [`Layout::Full`].
    pub layout: Layout,
    /// The bits of a sample.
    pub depth: u8,
}

/// A plane of samples without space between rows.
struct Flat {
    /// The samples.
    samples: Vec<u16>,
    /// Samples in a row.
    width: usize,
    /// Rows.
    height: usize,
}

/// What red, green and blue become: limited range with the matrix of BT.601,
/// as Chrome makes it.
const SCREEN_TO_VIDEO: Meaning = Meaning {
    primaries: 6,
    transfer: 6,
    matrix: 6,
    is_full: false,
};

/// Makes the picture for an encoder of the part of a picture that is shown, and
/// returns what its numbers mean as programs are told.
pub fn convert(shot: &Shot, target: Target) -> (Frame, ColorSpace) {
    let (store, part, color) = shot.content();
    let (mut planes, color, depth) = match store.format.kind {
        Kind::Packed { .. } => {
            let color = ColorSpace::of(SCREEN_TO_VIDEO);
            (
                of_screen(store, part, &color, target.depth),
                color,
                target.depth,
            )
        }
        _ => (of_video(store, part), color, store.format.depth),
    };
    let (across, down) = target.layout.shifts();
    let (width, height) = (target.width, target.height);
    let planes = planes.drain(..).enumerate().map(|(at, plane)| {
        let (width, height) = match at {
            0 => (width, height),
            _ => (width.div_ceil(1 << across), height.div_ceil(1 << down)),
        };
        let plane = resampled(plane, width as usize, height as usize);
        finished(plane, depth, target.depth)
    });
    let frame = Frame {
        width,
        height,
        depth: target.depth,
        layout: target.layout,
        meaning: color.meaning(),
        planes: planes.collect(),
        time: shot.times().0,
    };
    (frame, color)
}

/// Returns brightness and colour of pixels of red, green and blue, each with a
/// sample for every pixel.
fn of_screen(store: &Store, part: Rect, color: &ColorSpace, depth: u8) -> Vec<Flat> {
    let pixels = store.pixels(part, color, false).list;
    let factor = f32::from(1u16 << (depth - 8));
    let rows: [[f32; 4]; 3] = [
        [16.0, 0.256_788, 0.504_129, 0.097_906],
        [128.0, -0.148_223, -0.290_993, 0.439_216],
        [128.0, 0.439_216, -0.367_788, -0.071_427],
    ];
    let planes = rows.map(|[base, red, green, blue]| {
        let samples = pixels.iter().map(|own| {
            let made = base
                + red * f32::from(own[0])
                + green * f32::from(own[1])
                + blue * f32::from(own[2]);
            (made * factor + 0.5) as u16
        });
        Flat {
            samples: samples.collect(),
            width: part[2] as usize,
            height: part[3] as usize,
        }
    });
    planes.into()
}

/// Returns brightness and colour of a part of a picture that has them.
fn of_video(store: &Store, part: Rect) -> Vec<Flat> {
    let format = store.format;
    let shapes = format.shapes();
    let is_deep = format.depth > 8;
    let most = (1u16 << format.depth.min(15)) - 1;
    let read = |at: usize| {
        let shape = shapes[at];
        let width = part[2].div_ceil(shape.across) as usize * shape.size;
        let height = part[3].div_ceil(shape.down) as usize;
        let left = (part[0] / shape.across) as usize * shape.size;
        let top = (part[1] / shape.down) as usize;
        let mut samples = Vec::new();
        for row in top..top + height {
            let row = store.part(at, row, left, width);
            if is_deep {
                let words = row.as_chunks::<2>().0.iter();
                samples.extend(words.map(|own| u16::from_le_bytes(*own).min(most)));
            } else {
                samples.extend(row.into_iter().map(u16::from));
            }
        }
        Flat {
            width: samples.len() / height.max(1),
            height,
            samples,
        }
    };
    match format.kind {
        Kind::Paired => {
            let pairs = read(1);
            let every = |from: usize| Flat {
                samples: pairs
                    .samples
                    .iter()
                    .skip(from)
                    .step_by(2)
                    .copied()
                    .collect(),
                width: pairs.width / 2,
                height: pairs.height,
            };
            vec![read(0), every(0), every(1)]
        }
        _ => (0..3).map(read).collect(),
    }
}

/// Returns for each new sample of a row the old ones it is made of, as the
/// first and the shares of it and those that follow. Shrinking takes the mean of
/// what a new sample covers, enlarging mixes the two closest.
fn shares(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let step = from as f64 / to as f64;
    let all = (0..to).map(|at| {
        if from > to {
            let (start, end) = (at as f64 * step, (at + 1) as f64 * step);
            let first = start as usize;
            let last = (end.ceil() as usize).min(from);
            let covered = |own: usize| (end.min((own + 1) as f64) - start.max(own as f64)) / step;
            return (
                first,
                (first..last).map(|own| covered(own) as f32).collect(),
            );
        }
        let middle = ((at as f64 + 0.5) * step - 0.5).clamp(0.0, (from - 1) as f64);
        let first = middle as usize;
        let rest = (middle - first as f64) as f32;
        match first + 1 < from {
            true => (first, vec![1.0 - rest, rest]),
            false => (first, vec![1.0]),
        }
    });
    all.collect()
}

/// Returns a plane in another size.
fn resampled(plane: Flat, width: usize, height: usize) -> Flat {
    if (plane.width, plane.height) == (width, height) || plane.samples.is_empty() {
        return plane;
    }
    let across = shares(plane.width, width);
    let mut wide = Vec::with_capacity(width * plane.height);
    for row in plane.samples.chunks_exact(plane.width) {
        wide.extend(across.iter().map(|(first, weights)| {
            let own = weights.iter().zip(&row[*first..]);
            own.map(|(weight, sample)| weight * f32::from(*sample))
                .sum::<f32>()
        }));
    }
    let mut samples = Vec::with_capacity(width * height);
    let mut sum = vec![0.0f32; width];
    for (first, weights) in shares(plane.height, height) {
        sum.fill(0.0);
        let rows = wide[first * width..].chunks_exact(width);
        for (weight, row) in weights.iter().zip(rows) {
            sum.iter_mut()
                .zip(row)
                .for_each(|(sum, own)| *sum += weight * own);
        }
        samples.extend(sum.iter().map(|own| (own + 0.5) as u16));
    }
    Flat {
        samples,
        width,
        height,
    }
}

/// Makes the plane of an encoder, with samples of another depth.
fn finished(mut plane: Flat, from: u8, to: u8) -> Plane {
    let most = (1u32 << to) - 1;
    if to > from {
        let up = to - from;
        plane.samples.iter_mut().for_each(|own| *own <<= up);
    } else if from > to {
        let down = from - to;
        let half = 1u32 << (down - 1);
        plane
            .samples
            .iter_mut()
            .for_each(|own| *own = ((u32::from(*own) + half) >> down).min(most) as u16);
    }
    Plane {
        stride: plane.width,
        samples: match to > 8 {
            true => Samples::Words(plane.samples),
            false => Samples::Bytes(plane.samples.into_iter().map(|own| own as u8).collect()),
        },
    }
}
