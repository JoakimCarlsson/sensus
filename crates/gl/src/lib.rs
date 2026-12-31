//! Draws what WebGL asks for without a graphics card: shaders are translated
//! into steps that many vertices or pixels take at once.

mod blend;
mod buffer;
pub mod context;
mod crew;
mod draw;
pub mod extension;
pub mod format;
mod frame;
mod geometry;
pub mod image;
pub mod names;
pub mod object;
pub mod packed;
mod pass;
mod program;
mod quick;
mod raster;
mod sample;
pub mod shader;
#[cfg(test)]
mod tests;
mod texture;

pub use context::{Answer, Context, Handle, Settings};
pub use crew::processors;
pub use draw::Call;
pub use format::Layout;
pub use frame::{Sink, Values};
pub use object::Location;
pub use program::{Active, Given};
pub use texture::{Colors, Picture, Source};

/// Keeps a number between two others. What is not a number becomes the lower.
#[inline(always)]
fn limit(value: f32, low: f32, high: f32) -> f32 {
    if value >= high {
        high
    } else if value > low {
        value
    } else {
        low
    }
}
