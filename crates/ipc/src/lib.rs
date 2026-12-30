//! What processes of the browser say to each other: values as bytes, the wire
//! they go over, and stores several processes use in turns.

mod pack;
mod store;
mod wire;

pub use pack::{Bytes, Input, Pack, from_bytes, to_bytes};
pub use store::{Guard, Ledger, Lender, Lending, Store};
pub use wire::{Wire, read};

#[cfg(test)]
mod tests;
