//! Writes the colors of bitmaps as key frames of VP8.

use crate::Bitmap;
use video::encode::{Rate, Settings};
use video::{Frame, Layout, Meaning, Plane, Samples, vp8};

/// Splits a bitmap into its brightness and two differences of color, which have
/// half the size.
fn split(bitmap: &Bitmap) -> [Plane; 3] {
    let (width, height) = (bitmap.width as usize, bitmap.height as usize);
    let (across, down) = (width.div_ceil(2), height.div_ceil(2));
    let mut bright = vec![0; across * down * 4];
    let [mut blue, mut red] = [vec![0; across * down], vec![0; across * down]];
    let mut sums = vec![[0i32; 3]; across];
    for y in 0..down * 2 {
        let row = &bitmap.pixels[y.min(height - 1) * width..][..width];
        let place = &mut bright[y * across * 2..][..across * 2];
        for (x, place) in place.iter_mut().enumerate() {
            let [r, g, b, _] = row[x.min(width - 1)].map(i32::from);
            *place = ((16839 * r + 33059 * g + 6420 * b + (16 << 16) + (1 << 15)) >> 16) as u8;
            let sum = &mut sums[x / 2];
            *sum = [sum[0] + r, sum[1] + g, sum[2] + b];
        }
        if y % 2 == 0 {
            continue;
        }
        let from = y / 2 * across;
        for (x, sum) in sums.iter_mut().enumerate() {
            let [r, g, b] = std::mem::take(sum);
            let cut = |value: i32| ((value + (128 << 18) + (1 << 17)) >> 18).clamp(0, 255) as u8;
            blue[from + x] = cut(-9719 * r - 19081 * g + 28800 * b);
            red[from + x] = cut(28800 * r - 24116 * g - 4684 * b);
        }
    }
    [(bright, across * 2), (blue, across), (red, across)].map(|(samples, stride)| Plane {
        samples: Samples::Bytes(samples),
        stride,
    })
}

/// Writes the colors of a bitmap with a quality from 0 to 100, or nothing if it
/// is too large for the format.
pub fn write(bitmap: &Bitmap, quality: u8) -> Option<Vec<u8>> {
    let share = f64::from(quality.min(100)) / 100.0;
    let share = if share < 0.75 {
        share * 2.0 / 3.0
    } else {
        share * 2.0 - 1.0
    };
    let quantizer = (127.0 * (1.0 - share.cbrt())) as u8;
    let mut encoder = vp8::Encoder::new(&Settings {
        width: bitmap.width,
        height: bitmap.height,
        frames: 0.0,
        rate: Rate::Quantizer,
        profile: 0,
        level: 0,
        depth: 8,
        layers: 1,
        is_live: false,
    })?;
    let frame = Frame {
        width: bitmap.width,
        height: bitmap.height,
        depth: 8,
        layout: Layout::Half,
        meaning: Meaning {
            primaries: 1,
            transfer: 13,
            matrix: 6,
            is_full: false,
        },
        planes: split(bitmap).into(),
        time: 0,
    };
    encoder.still(&frame, quantizer).ok()
}
