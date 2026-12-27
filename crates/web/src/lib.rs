//! The web platform: documents, events, windows and all that programs of pages
//! can use.

pub mod abort;
pub mod activation;
pub mod address;
pub mod bind;
pub mod collection;
pub mod control;
pub mod convert;
pub mod custom;
pub mod document;
pub mod element;
pub mod error;
pub mod event;
pub mod exotic;
pub mod fetching;
pub mod form;
pub mod html;
pub mod idl;
pub mod info;
pub mod iterate;
pub mod lifecycle;
pub mod node;
pub mod object;
pub mod observer;
pub mod range;
pub mod reflect;
pub mod script;
pub mod select;
pub mod shadow;
pub mod state;
pub mod table;
pub mod task;
pub mod text;
pub mod tokens;
pub mod tree;
pub mod web;
pub mod window;
pub mod xml;

pub use web::{Client, Web};

/// The members of all interfaces.
pub(crate) static CLASSES: &[&[bind::Class]] = &[
    node::CLASSES,
    element::CLASSES,
    document::CLASSES,
    event::CLASSES,
    window::CLASSES,
    text::CLASSES,
    collection::CLASSES,
    tokens::CLASSES,
    control::CLASSES,
    form::CLASSES,
    html::CLASSES,
    select::CLASSES,
    table::CLASSES,
    address::CLASSES,
    shadow::CLASSES,
    custom::CLASSES,
    observer::CLASSES,
    range::CLASSES,
    abort::CLASSES,
    error::CLASSES,
];
