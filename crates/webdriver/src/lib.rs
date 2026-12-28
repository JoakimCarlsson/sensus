//! WebDriver: the classic protocol over HTTP and WebDriver BiDi over web
//! sockets, both for the browser in the same process.

mod authenticators;
mod bidi;
mod capabilities;
mod classic;
mod config;
mod failure;
mod input;
mod keys;
mod log;
mod network;
mod schema;
pub mod server;
mod session;
mod state;
mod values;
mod wire;
