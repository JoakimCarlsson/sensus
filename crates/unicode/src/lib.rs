//! Properties of characters and the algorithms built on them.

pub mod bidi;
mod hyphen;
mod idna;
mod line;
mod normalize;
mod phrase;
mod property;
pub mod segment;
mod sets;
mod unspaced;

pub use hyphen::Hyphens;
pub use idna::{domain_to_ascii, domain_to_unicode};
pub use line::{LineRules, Strictness, WordBreak, line_breaks};
pub use normalize::{Form, normalize};
pub use phrase::phrases;
pub use property::{
    BidiClass, Category, Conjunct, GraphemeClass, JoiningType, LineClass, Orientation, Script,
    SentenceClass, WordClass, bidi_class, bracket, category, combining_class, conjunct,
    grapheme_class, is_east_asian, is_emoji_presentation, is_pictographic, joining_type,
    line_class, mirrored, orientation, script, sentence_class, word_class,
};
pub use sets::{code_points, emoji_sequences, fold, folds, is_id_continue, is_id_start};

#[cfg(test)]
mod tests;
