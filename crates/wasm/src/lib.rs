//! WebAssembly: decoding and checking modules, and running them.
//!
//! A module is checked as a whole when it is made. Its functions are turned into
//! compact instructions when they are called first, which an interpreter runs.
//! References are kept like values of the language and live on the same heap.

mod compile;
pub mod convert;
mod heap;
pub mod instance;
pub mod module;
mod read;
mod run;
mod simd;
pub mod store;
mod strings;
#[cfg(test)]
mod tests;
mod threads;
pub mod types;

pub use read::Error;
pub use run::{Failure, Trap, call_func};
