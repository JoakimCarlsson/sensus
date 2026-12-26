//! Properties of characters and the algorithms built on them.

mod idna;
mod normalize;
mod property;
mod sets;

pub use idna::{domain_to_ascii, domain_to_unicode};
pub use normalize::{Form, normalize};
pub use property::{
    BidiClass, Category, JoiningType, bidi_class, category, combining_class, joining_type,
};
pub use sets::{code_points, emoji_sequences, fold, folds, is_id_continue, is_id_start};

#[cfg(test)]
mod tests;
