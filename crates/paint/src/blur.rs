//! Blurring.

use crate::Pixel;
use crate::surface::Surface;

/// Blurs a surface by standard deviations across and down. What is outside
/// counts as transparent.
pub(crate) fn blur(surface: &mut Surface, across: f32, down: f32) {
    let (width, height) = (surface.width as usize, surface.height as usize);
    if width == 0 || height == 0 {
        return;
    }
    if across > 0.0 {
        let kernel = Kernel::new(across);
        let mut line = vec![[0; 4]; width];
        for row in surface.pixels.chunks_exact_mut(width) {
            if row.iter().any(|pixel| pixel[3] > 0) {
                kernel.apply(row, &mut line);
            }
        }
    }
    if down > 0.0 {
        let kernel = Kernel::new(down);
        let (mut column, mut line) = (vec![[0; 4]; height], vec![[0; 4]; height]);
        for x in 0..width {
            for (place, pixel) in column
                .iter_mut()
                .zip(surface.pixels[x..].iter().step_by(width))
            {
                *place = *pixel;
            }
            if column.iter().all(|pixel| pixel[3] == 0) {
                continue;
            }
            kernel.apply(&mut column, &mut line);
            for (pixel, own) in surface.pixels[x..].iter_mut().step_by(width).zip(&column) {
                *pixel = *own;
            }
        }
    }
}

/// How the neighbors of a pixel are mixed.
enum Kernel {
    /// By weights from the middle on.
    Weights(Vec<f32>),
    /// By the mean of neighbors, three times. Has how many are taken to the
    /// left and to the right each time.
    Means([(usize, usize); 3]),
}

impl Kernel {
    /// Makes the kernel for a standard deviation.
    fn new(deviation: f32) -> Kernel {
        if deviation < 2.0 {
            let reach = (deviation * 3.0).ceil() as usize;
            let weight = |at: usize| (-((at * at) as f32) / (2.0 * deviation * deviation)).exp();
            let mut weights: Vec<f32> = (0..=reach).map(weight).collect();
            let sum = weights[0] + 2.0 * weights[1..].iter().sum::<f32>();
            weights.iter_mut().for_each(|weight| *weight /= sum);
            return Kernel::Weights(weights);
        }
        let size = deviation * 3.0 * std::f32::consts::TAU.sqrt() / 4.0 + 0.5;
        let size = size.min(1e6) as usize;
        let half = size / 2;
        Kernel::Means(if size % 2 == 1 {
            [(half, half); 3]
        } else {
            [(half, half - 1), (half - 1, half), (half, half)]
        })
    }

    /// Mixes the pixels of a line. `line` is room for as many.
    fn apply(&self, own: &mut [Pixel], line: &mut [Pixel]) {
        match self {
            Kernel::Weights(weights) => {
                for (at, place) in line.iter_mut().enumerate() {
                    let mut sum = own[at].map(|part| f32::from(part) * weights[0]);
                    for (far, weight) in weights.iter().enumerate().skip(1) {
                        let near = [at.checked_sub(far), Some(at + far)];
                        for pixel in near.into_iter().flatten().filter_map(|at| own.get(at)) {
                            for (sum, part) in sum.iter_mut().zip(pixel) {
                                *sum += f32::from(*part) * weight;
                            }
                        }
                    }
                    *place = sum.map(|part| (part + 0.5) as u8);
                }
                own.copy_from_slice(line);
            }
            Kernel::Means(steps) => {
                for (left, right) in steps {
                    mean(own, line, *left, *right);
                    own.copy_from_slice(line);
                }
            }
        }
    }
}

/// Writes the mean of the neighbors of each pixel.
fn mean(own: &[Pixel], out: &mut [Pixel], left: usize, right: usize) {
    let size = (left + right + 1) as u64;
    let scale = (1u64 << 32) / size;
    let mut sum = [0u32; 4];
    for pixel in own.iter().take(right) {
        for (sum, part) in sum.iter_mut().zip(pixel) {
            *sum += u32::from(*part);
        }
    }
    for (at, place) in out.iter_mut().enumerate() {
        if let Some(pixel) = own.get(at + right) {
            for (sum, part) in sum.iter_mut().zip(pixel) {
                *sum += u32::from(*part);
            }
        }
        *place = sum.map(|sum| ((u64::from(sum) * scale + (1 << 31)) >> 32) as u8);
        if let Some(pixel) = at.checked_sub(left).map(|at| own[at]) {
            for (sum, part) in sum.iter_mut().zip(pixel) {
                *sum -= u32::from(part);
            }
        }
    }
}
