//! The web platform: documents, events, windows and all that programs of pages
//! can use.

pub mod abort;
pub mod activation;
pub mod address;
pub mod ahead;
pub mod anchor;
pub mod animation;
pub mod areas;
pub mod attributes;
pub mod audio;
pub mod beacon;
pub mod bind;
pub mod boxes;
pub mod canvas;
mod capture;
pub mod caret;
pub mod carousel;
pub mod changes;
pub mod clone;
mod codecs;
pub mod coding;
pub mod collection;
mod confines;
pub mod console;
pub mod control;
pub mod convert;
pub mod cookie_store;
pub mod crossing;
pub mod csp;
pub mod cssom;
pub mod custom;
pub mod database;
pub mod details;
pub mod device;
pub mod devices;
pub mod dialog;
mod directive;
pub mod document;
pub mod drawing;
pub mod editing;
pub mod effect;
pub mod element;
pub mod error;
pub mod event;
pub mod eventsource;
pub mod exotic;
pub mod fetch_later;
pub mod fetching;
pub mod files;
pub mod flowing;
pub mod fonts;
pub mod form;
pub mod formdata;
pub mod frame;
pub mod front;
pub mod geometry;
pub mod glide;
pub mod grants;
pub mod highlight;
pub mod hints;
pub mod holding;
pub mod html;
pub mod http;
pub mod identity;
pub mod idl;
pub mod info;
pub mod input;
pub mod integrity;
pub mod invoker;
pub mod isolation;
pub mod iterate;
pub mod keyboard;
pub mod keys;
pub mod lifecycle;
pub mod markup;
pub mod media;
pub mod mime;
pub mod model_context;
pub mod motion;
pub mod navigation;
pub mod node;
pub mod object;
pub mod observable;
pub mod observer;
pub mod opaque;
pub mod origin;
pub mod passkeys;
pub mod pen;
pub mod picture;
pub mod pixels;
pub mod play;
pub mod plugin;
pub mod port;
pub mod print;
pub mod random;
pub mod range;
pub mod reflect;
pub mod refresh;
pub mod resource;
pub mod sanitizer;
pub mod scene;
pub mod script;
pub mod select;
pub mod selection;
pub mod service;
pub mod shadow;
pub mod shapes;
pub mod shared;
pub mod sheets;
pub mod shot;
pub mod sight;
pub mod skipping;
pub mod snap;
pub mod state;
pub mod storage;
pub mod storage_manager;
pub mod streams;
pub mod svg_length;
pub mod table;
pub mod task;
pub mod text;
pub mod texttrack;
pub mod timing;
pub mod tokens;
pub mod touch;
pub mod transfer;
pub mod transition;
pub mod tree;
pub mod trusted;
pub mod typed;
pub mod voyage;
pub mod vtt;
pub mod wasm;
pub mod watch;
pub mod web;
pub mod webgl;
pub mod websocket;
pub mod window;
pub mod worker;
pub mod xhr;
pub mod xml;
pub mod xpath;

pub use web::{Client, Web};

/// The members of all interfaces.
pub(crate) static CLASSES: &[&[bind::Class]] = &[
    node::CLASSES,
    element::CLASSES,
    document::CLASSES,
    event::CLASSES,
    window::CLASSES,
    console::CLASSES,
    boxes::CLASSES,
    navigation::CLASSES,
    storage::CLASSES,
    storage_manager::CLASSES,
    cookie_store::CLASSES,
    database::factory::CLASSES,
    fetch_later::CLASSES,
    database::key::CLASSES,
    database::store::CLASSES,
    database::transaction::CLASSES,
    service::cache::CLASSES,
    service::container::CLASSES,
    service::scope::CLASSES,
    frame::CLASSES,
    animation::CLASSES,
    effect::CLASSES,
    timing::CLASSES,
    resource::CLASSES,
    beacon::CLASSES,
    attributes::CLASSES,
    dialog::CLASSES,
    highlight::CLASSES,
    grants::CLASSES,
    identity::CLASSES,
    passkeys::CLASSES,
    devices::CLASSES,
    plugin::CLASSES,
    model_context::CLASSES,
    origin::CLASSES,
    text::CLASSES,
    collection::CLASSES,
    tokens::CLASSES,
    control::CLASSES,
    form::CLASSES,
    invoker::CLASSES,
    html::CLASSES,
    select::CLASSES,
    table::CLASSES,
    address::CLASSES,
    coding::CLASSES,
    files::CLASSES,
    fonts::CLASSES,
    formdata::CLASSES,
    hints::CLASSES,
    http::CLASSES,
    xhr::CLASSES,
    wasm::CLASSES,
    websocket::CLASSES,
    eventsource::CLASSES,
    shadow::CLASSES,
    markup::CLASSES,
    sanitizer::CLASSES,
    cssom::CLASSES,
    custom::CLASSES,
    observer::CLASSES,
    shapes::CLASSES,
    svg_length::CLASSES,
    sight::CLASSES,
    xpath::CLASSES,
    range::CLASSES,
    selection::CLASSES,
    input::CLASSES,
    touch::CLASSES,
    transfer::CLASSES,
    transition::CLASSES,
    voyage::CLASSES,
    geometry::CLASSES,
    picture::CLASSES,
    media::CLASSES,
    media::source::CLASSES,
    media::stream::CLASSES,
    media::recorder::CLASSES,
    media::remote::CLASSES,
    media::inset::CLASSES,
    media::capabilities::CLASSES,
    media::devices::CLASSES,
    media::session::CLASSES,
    media::written::CLASSES,
    audio::context::CLASSES,
    audio::node::CLASSES,
    audio::nodes::CLASSES,
    audio::param::CLASSES,
    audio::buffer::CLASSES,
    audio::stream::CLASSES,
    audio::worklet::CLASSES,
    texttrack::CLASSES,
    pixels::CLASSES,
    codecs::audio_encoder::CLASSES,
    codecs::chunk::CLASSES,
    codecs::color::CLASSES,
    codecs::decoder::CLASSES,
    codecs::frame::CLASSES,
    codecs::picture::CLASSES,
    codecs::sound::CLASSES,
    codecs::video_encoder::CLASSES,
    canvas::CLASSES,
    drawing::CLASSES,
    webgl::CLASSES,
    pen::CLASSES,
    abort::CLASSES,
    worker::CLASSES,
    port::CLASSES,
    streams::CLASSES,
    streams::readable::CLASSES,
    streams::bytes::CLASSES,
    streams::writable::CLASSES,
    streams::transform::CLASSES,
    streams::compression::CLASSES,
    error::CLASSES,
    typed::CLASSES,
    typed::color::CLASSES,
    typed::components::CLASSES,
    typed::map::CLASSES,
    trusted::CLASSES,
];
