//! Where the program gets its memory from.

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
pub use linux::Heap;

#[cfg(not(target_os = "linux"))]
pub use std::alloc::System as Heap;
