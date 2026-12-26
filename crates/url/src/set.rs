//! Changing parts of an address, as scripts do through `URL` and `location`.

use crate::parse::{self, State};
use crate::percent::{self, Set};
use crate::{Host, Path, Url};
use encoding::Encoding;

/// A part of an address that can be set.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// The scheme.
    Protocol,
    /// The user name.
    Username,
    /// The password.
    Password,
    /// The host with its port.
    Host,
    /// The host without its port.
    Hostname,
    /// The port.
    Port,
    /// The path.
    Pathname,
    /// The query.
    Search,
    /// The fragment.
    Hash,
}

impl Url {
    /// Sets a part. Values that are not valid change nothing.
    pub fn set(&mut self, part: Part, value: &str) {
        match part {
            Part::Protocol => self.run(&format!("{value}:"), State::SchemeStart),
            Part::Username | Part::Password => {
                if !self.takes_authority() {
                    return;
                }
                let mut text = String::new();
                percent::encode(&mut text, value, Set::Userinfo);
                if part == Part::Username {
                    self.username = text;
                } else {
                    self.password = text;
                }
            }
            Part::Host if !self.has_opaque_path() => self.run(value, State::Host),
            Part::Hostname if !self.has_opaque_path() => self.run(value, State::Hostname),
            Part::Port if self.takes_authority() => {
                if value.is_empty() {
                    self.port = None;
                } else {
                    self.run(value, State::Port);
                }
            }
            Part::Pathname if !self.has_opaque_path() => {
                let old = std::mem::replace(&mut self.path, Path::List(Vec::new()));
                self.run(value, State::PathStart);
                if self.host.is_none() && self.path == Path::List(Vec::new()) {
                    self.path = old;
                }
            }
            Part::Search => {
                self.query = None;
                if !value.is_empty() {
                    self.query = Some(String::new());
                    self.run(value.strip_prefix('?').unwrap_or(value), State::Query);
                }
            }
            Part::Hash => {
                self.fragment = None;
                if !value.is_empty() {
                    self.fragment = Some(String::new());
                    self.run(value.strip_prefix('#').unwrap_or(value), State::Fragment);
                }
            }
            _ => {}
        }
    }

    /// Reports whether the address can have a user, password and port.
    fn takes_authority(&self) -> bool {
        self.scheme != "file" && !self.host.as_ref().is_none_or(Host::is_empty)
    }

    /// Runs the parser on a copy and keeps the result unless it failed.
    fn run(&mut self, value: &str, state: State) {
        let mut changed = self.clone();
        let result = parse::run(&mut changed, value, None, Encoding::UTF_8, Some(state));
        if !matches!(result, Err(parse::Stop::Failure)) || state == State::Host {
            *self = changed;
        }
    }
}
