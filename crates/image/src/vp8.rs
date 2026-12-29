//! Key frames of VP8, which are the pictures of WebP that lose detail.

use crate::{Bitmap, Broken};
use video::{Decode, Frame, Samples};

/// Why a frame cannot be read.
const DAMAGED: Broken = Broken("the frame is damaged");

/// Returns the samples of a frame.
pub fn samples(data: &[u8]) -> Option<Frame> {
    let mut frames = Vec::new();
    let mut decoder = video::vp8::Decoder::new(&[]).ok()?;
    decoder.decode(data, 0, &mut frames).ok()?;
    let mut frame = Frame::clone(frames.first()?);
    frame.meaning = video::Meaning {
        primaries: 1,
        transfer: 13,
        matrix: 6,
        is_full: false,
    };
    Some(frame)
}

/// Reads a frame and returns its size and the brightness and color planes as
/// pixels without transparency.
pub fn read(data: &[u8]) -> Result<Bitmap, Broken> {
    let &[a, _, _, _, _, _, w1, w2, h1, h2, ..] = data else {
        return Err(DAMAGED);
    };
    if a & 1 != 0 {
        return Err(DAMAGED);
    }
    let width = u32::from(w1) | u32::from(w2 & 63) << 8;
    let height = u32::from(h1) | u32::from(h2 & 63) << 8;
    let mut out = Bitmap::new(width, height, [0, 0, 0, 255])?;
    let mut frames = Vec::new();
    let decoder = video::vp8::Decoder::new(&[]);
    let done = decoder.and_then(|mut decoder| decoder.decode(data, 0, &mut frames));
    done.map_err(|broken| Broken(broken.0))?;
    color(frames.first().ok_or(DAMAGED)?, &mut out);
    Ok(out)
}

/// Returns the first samples of a row of a plane.
fn row(frame: &Frame, plane: usize, y: usize, count: usize) -> &[u8] {
    let plane = &frame.planes[plane];
    match &plane.samples {
        Samples::Bytes(samples) => &samples[y * plane.stride..][..count],
        Samples::Words(_) => &[],
    }
}

/// Mixes the planes to colors. Color differences are mixed with those of the
/// neighbors.
fn color(frame: &Frame, out: &mut Bitmap) {
    let (width, height) = (out.width as usize, out.height as usize);
    let (across, down) = (width.div_ceil(2), height.div_ceil(2));
    let mut sums = vec![0i32; across + 2];
    let mut tints = [vec![0i32; across * 2], vec![0i32; across * 2]];
    for (y, place) in out.pixels.chunks_exact_mut(width).enumerate() {
        let near = y / 2;
        let far = if y % 2 == 0 {
            near.saturating_sub(1)
        } else {
            (near + 1).min(down - 1)
        };
        for (plane, tint) in tints.iter_mut().enumerate() {
            let near = row(frame, plane + 1, near, across);
            let far = row(frame, plane + 1, far, across);
            for ((sum, near), far) in sums[1..].iter_mut().zip(near).zip(far) {
                *sum = i32::from(*near) * 3 + i32::from(*far);
            }
            sums[0] = sums[1];
            sums[across + 1] = sums[across];
            for (pair, sums) in tint.as_chunks_mut::<2>().0.iter_mut().zip(sums.windows(3)) {
                let own = sums[1] * 3 + 8;
                *pair = [(own + sums[0]) >> 4, (own + sums[2]) >> 4];
            }
        }
        let bright = row(frame, 0, y, width);
        let cut = |value: i32| (value >> 6).clamp(0, 255) as u8;
        let tints = tints[0].iter().zip(&tints[1]);
        for ((place, bright), (blue, red)) in place.iter_mut().zip(bright).zip(tints) {
            let own = i32::from(*bright) * 19077 >> 8;
            *place = [
                cut(own + (red * 26149 >> 8) - 14234),
                cut(own - (blue * 6419 >> 8) - (red * 13320 >> 8) + 8708),
                cut(own + (blue * 33050 >> 8) - 17685),
                255,
            ];
        }
    }
}
