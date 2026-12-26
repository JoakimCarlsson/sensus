//! Properties of characters and the algorithms built on them.

mod idna;
mod normalize;
mod property;

pub use idna::{domain_to_ascii, domain_to_unicode};
pub use normalize::{Form, normalize};
pub use property::{
    BidiClass, Category, JoiningType, bidi_class, category, combining_class, joining_type,
};

#[cfg(test)]
mod tests;
