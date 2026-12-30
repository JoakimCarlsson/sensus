//! Texts that were turned into glyphs, kept from one layout to the next.

use std::cell::RefCell;
use std::hash::{BuildHasher, RandomState};
use std::rc::Rc;

use dom::FastMap;

use crate::fonts::FontSet;
use crate::inline::Run;
use crate::shaping::{Direction, Spacing};

/// What glyphs depend on.
#[derive(Clone, Copy)]
pub struct Wanted<'a> {
    /// The text.
    pub text: &'a str,
    /// Its fonts.
    pub set: &'a Rc<FontSet>,
    /// Its language.
    pub language: &'a Rc<str>,
    /// How it runs.
    pub direction: Direction,
    /// The space that is added.
    pub spacing: Spacing,
}

/// Glyphs with what they were made for.
struct Kept {
    /// The text.
    text: Box<str>,
    /// Its fonts.
    set: Rc<FontSet>,
    /// Its language.
    language: Rc<str>,
    /// How it runs.
    direction: Direction,
    /// The space that is added.
    spacing: Spacing,
    /// The glyphs.
    run: Rc<Run>,
}

impl Kept {
    /// Reports whether the glyphs are those that are wanted.
    fn is_for(&self, wanted: &Wanted) -> bool {
        *self.text == *wanted.text
            && Rc::ptr_eq(&self.set, wanted.set)
            && self.language == *wanted.language
            && self.direction == wanted.direction
            && self.spacing == wanted.spacing
    }
}

/// The texts of the layout that is made and of the one before.
#[derive(Default)]
pub struct Runs {
    /// Makes numbers no page can foresee.
    seed: RandomState,
    /// Those that were used in this layout, by their number.
    now: RefCell<FastMap<u64, Kept>>,
    /// Those that were used only in the one before.
    before: RefCell<FastMap<u64, Kept>>,
}

impl Runs {
    /// Notes that another layout starts. What the last one did not use is
    /// dropped.
    pub fn turn(&self) {
        *self.before.borrow_mut() = self.now.take();
    }

    /// Drops all texts, because fonts changed.
    pub fn clear(&self) {
        self.now.take();
        self.before.take();
    }

    /// Returns the glyphs of a text, which are made if they are not known.
    pub fn find(&self, wanted: Wanted, make: impl FnOnce() -> Run) -> Rc<Run> {
        let address = Rc::as_ptr(wanted.set) as usize;
        let number = self.seed.hash_one((address, wanted.text));
        if let Some(kept) = self.now.borrow().get(&number)
            && kept.is_for(&wanted)
        {
            return kept.run.clone();
        }
        let old = self.before.borrow_mut().remove(&number);
        let kept = old.filter(|kept| kept.is_for(&wanted));
        let kept = kept.unwrap_or_else(|| Kept {
            text: wanted.text.into(),
            set: wanted.set.clone(),
            language: wanted.language.clone(),
            direction: wanted.direction,
            spacing: wanted.spacing,
            run: Rc::new(make()),
        });
        let run = kept.run.clone();
        self.now.borrow_mut().insert(number, kept);
        run
    }
}
