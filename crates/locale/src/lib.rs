//! How people of different languages and regions write numbers, dates, lists
//! and names, and how they sort.

pub mod data;
pub mod decimal;
pub mod negotiate;
pub mod number;
pub mod part;
pub mod plural;
pub mod tag;

pub use decimal::Decimal;
pub use plural::Plural;
pub use tag::Tag;

#[cfg(test)]
mod tests;
