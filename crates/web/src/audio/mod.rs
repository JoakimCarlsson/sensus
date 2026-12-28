//! Web Audio: programs that make and change sound.

pub mod buffer;
pub mod context;
pub mod node;
pub mod nodes;
pub mod param;
pub mod stream;
pub mod worklet;

use crate::shared::lock;
use crate::web::Web;
use audio::Sound;
use audio::graph::News;
use audio::sink::{MakeSink, Silent, Sink};
use js::value::Value;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// How the sound of pages is played.
#[derive(Default)]
pub struct Settings {
    /// Makes what plays it, if not a clock that plays nothing.
    make: Mutex<Option<MakeSink>>,
    /// Whether it may start though the user never did anything.
    is_free: AtomicBool,
}

impl Settings {
    /// Sets what makes the sinks of contexts that are made from now on.
    pub fn set_sink(&self, make: MakeSink) {
        *lock(&self.make) = Some(make);
    }

    /// Makes a sink.
    pub fn sink(&self, rate: u32, channels: usize) -> Box<dyn Sink> {
        let make = lock(&self.make).clone();
        match make {
            Some(make) => make(rate, channels),
            None => Box::new(Silent::new(rate, channels)),
        }
    }

    /// Reports whether somebody can hear anything.
    pub fn has_sink(&self) -> bool {
        lock(&self.make).is_some()
    }

    /// Sets whether sound may start though the user never did anything.
    pub fn set_free(&self, is_free: bool) {
        self.is_free.store(is_free, Ordering::Relaxed);
    }

    /// Reports whether sound may start though the user never did anything.
    pub fn is_free(&self) -> bool {
        self.is_free.load(Ordering::Relaxed)
    }
}

/// What other threads tell about sound.
pub enum Note {
    /// The graph of a context has news.
    Graph(u32, News),
    /// A module of a context was loaded, or why it was not, as the name and
    /// message of an error.
    Loaded(u32, u32, Result<(), (String, String)>),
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
