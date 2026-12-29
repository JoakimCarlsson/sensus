//! Measures how long transforms of common sizes take.

use audio::fourier::{Fourier, Mdct};
use std::hint::black_box;
use std::time::Instant;

/// Runs something again and again for a tenth of a second and returns how many
/// nanoseconds it takes.
fn time(mut run: impl FnMut()) -> f64 {
    let start = Instant::now();
    let mut count = 0;
    while start.elapsed().as_millis() < 100 {
        (0..100).for_each(|_| run());
        count += 100;
    }
    start.elapsed().as_nanos() as f64 / f64::from(count)
}

/// Prints a line for each size.
fn main() {
    for size in [16, 60, 64, 128, 240, 480, 512, 1024, 2048, 4096] {
        let mut plan = Fourier::new(size);
        let (mut re, mut im) = (vec![0.0; size], vec![0.0; size]);
        let complex = time(|| plan.run(black_box(&mut re), black_box(&mut im)));
        let mut plan = Mdct::new(size);
        let mut data = vec![0.0; size];
        let cosine = time(|| plan.fold(black_box(&mut data)));
        println!("{size:5}: complex {complex:8.1} ns, cosine {cosine:8.1} ns");
    }
}
