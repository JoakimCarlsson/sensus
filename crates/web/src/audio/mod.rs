//! Web Audio: programs that make and change sound.

pub mod buffer;
pub mod context;
pub mod node;
pub mod nodes;
pub mod param;
pub mod stream;
pub mod worklet;

use crate::web::Web;
use audio::Sound;
use audio::graph::News;
use audio::sink::{Silent, Sink};
use js::value::Value;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether sound may start though the user never did anything.
pub static IS_FREE: AtomicBool = AtomicBool::new(false);
/// Whether the user hears the sound of pages.
pub static IS_HEARD: AtomicBool = AtomicBool::new(false);

/// Lets the user hear the sound of pages. Returns whether there is something to
/// play it.
pub fn let_hear() -> bool {
    IS_HEARD.store(true, Ordering::Relaxed);
    audio::output::is_there()
}

/// Makes what plays sound: a clock that plays nothing unless the user is to hear
/// it.
pub fn sink(rate: u32, channels: usize) -> Box<dyn Sink> {
    match has_ears() {
        true => audio::output::open(rate, channels),
        false => Box::new(Silent::new(rate, channels)),
    }
}

/// Reports whether somebody can hear anything.
pub fn has_ears() -> bool {
    IS_HEARD.load(Ordering::Relaxed)
}

/// Reports whether sound may start though the user never did anything.
pub fn is_free() -> bool {
    IS_FREE.load(Ordering::Relaxed)
}

/// What other threads tell about sound.
pub enum Note {
    /// The graph of a context has news.
    Graph(u32, News),
    /// A module of a context was loaded, or why it was not, as the name and
    /// message of an error.
    Loaded(u32, u32, Result<(), (String, String)>),
    /// The processor of a node of a context was made, or why it was not.
    Made(u32, u32, Option<crate::worker::Failure>),
    /// The processor of a node of a context failed.
    Broken(u32, u32, crate::worker::Failure),
    /// A worklet is to load a module.
    Load(worklet::Order),
    /// A worklet is to make a processor.
    Make(Box<worklet::Plan>),
    /// A worklet is to look whether there is something to compute.
    Compute,
    /// A file for a context was decoded: the sound, if it holds any.
    Decoded(u32, u32, Option<Sound>),
}

/// Follows what another thread told.
pub fn follow(web: &Web, note: Note) {
    match note {
        Note::Graph(number, news) => context::notify(web, number, news),
        Note::Loaded(number, ticket, result) => context::loaded(web, number, ticket, result),
        Note::Made(number, node, failure) => context::made(web, number, node, failure),
        Note::Broken(number, node, failure) => context::broken(web, number, node, failure),
        Note::Load(order) => worklet::load(web, order),
        Note::Make(plan) => worklet::make(web, *plan),
        Note::Compute => worklet::compute(web),
        Note::Decoded(number, ticket, sound) => context::decoded(web, number, ticket, sound),
    }
}

/// Returns a number of a dictionary.
fn number(web: &Web, options: Value, name: &str, usual: f64) -> f64 {
    web.field(options, name).as_number().unwrap_or(usual)
}

/// Returns the numbers of a list that was converted.
fn numbers(value: Value) -> Vec<f64> {
    let Some(list) = value.as_object() else {
        return Vec::new();
    };
    let numbers = list.dense().iter().map(|own| own.as_number());
    numbers.map(Option::unwrap_or_default).collect()
}

/// Returns the thing a name stands for in a list of names.
fn named<T: Copy>(names: &[(&str, T)], name: &str) -> Option<T> {
    names
        .iter()
        .find(|(known, _)| *known == name)
        .map(|own| own.1)
}

/// Returns the name of a thing in a list of names.
fn name_of<T: PartialEq>(names: &[(&'static str, T)], own: &T) -> &'static str {
    let found = names.iter().find(|(_, known)| known == own);
    found.map_or("", |(name, _)| name)
}
