//! What frames with a `sandbox` attribute and servers with a `sandbox` policy
//! keep documents from.

use crate::csp::Policy;
use crate::navigation::Source;
use crate::web::Web;
use dom::{NodeRef, name};
use js::object::Obj;
use std::rc::Rc;
use url::Url;

/// What a document is kept from, a bit each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Confines(u16);

impl Confines {
    /// Nothing.
    pub const NONE: Confines = Confines(0);
    /// Taking windows elsewhere that are neither its own nor in it.
    pub const NAVIGATION: Confines = Confines(1);
    /// Taking the window around all of it elsewhere without the user.
    pub const TOP: Confines = Confines(1 << 1);
    /// Taking the window around all of it elsewhere after the user did
    /// something.
    pub const TOP_BY_USER: Confines = Confines(1 << 2);
    /// Opening windows.
    pub const POPUPS: Confines = Confines(1 << 3);
    /// Belonging to its origin.
    pub const ORIGIN: Confines = Confines(1 << 4);
    /// Running programs.
    pub const SCRIPTS: Confines = Confines(1 << 5);
    /// Sending forms.
    pub const FORMS: Confines = Confines(1 << 6);
    /// Asking the user something.
    pub const MODALS: Confines = Confines(1 << 7);
    /// Storing files.
    pub const DOWNLOADS: Confines = Confines(1 << 8);
    /// Opening windows that are free of all this.
    pub const ESCAPE: Confines = Confines(1 << 9);
    /// Taking on the domain of its site.
    pub const DOMAIN: Confines = Confines(1 << 10);

    /// Reads the words that allow something. All else is forbidden.
    pub fn parse(words: &str) -> Confines {
        let allowed = words.split_ascii_whitespace().fold(0, |allowed, word| {
            let given = match word.to_ascii_lowercase().as_str() {
                "allow-top-navigation" => Self::TOP.0 | Self::TOP_BY_USER.0,
                "allow-top-navigation-by-user-activation" => Self::TOP_BY_USER.0,
                "allow-popups" => Self::POPUPS.0,
                "allow-same-origin" => Self::ORIGIN.0,
                "allow-scripts" => Self::SCRIPTS.0,
                "allow-forms" => Self::FORMS.0,
                "allow-modals" => Self::MODALS.0,
                "allow-downloads" => Self::DOWNLOADS.0,
                "allow-popups-to-escape-sandbox" => Self::ESCAPE.0,
                _ => 0,
            };
            allowed | given
        });
        Confines(((1 << 11) - 1) & !allowed)
    }

    /// Returns what the policies of a server keep its document from.
    pub fn declared<'p>(policies: impl IntoIterator<Item = &'p Rc<Policy>>) -> Confines {
        let enforced = policies.into_iter().filter(|policy| !policy.reports_only);
        enforced
            .filter_map(|policy| policy.get("sandbox"))
            .fold(Self::NONE, |all, words| {
                all.and(Self::parse(&words.join(" ")))
            })
    }

    /// Returns what either of two keeps a document from.
    pub fn and(self, other: Confines) -> Confines {
        Confines(self.0 | other.0)
    }

    /// Reports whether something is forbidden.
    pub fn has(self, wanted: Confines) -> bool {
        self.0 & wanted.0 != 0
    }
}

impl Web {
    /// Returns what the document a window shows is kept from.
    pub fn confines_of(&self, global: Obj) -> Confines {
        let window = self
            .scope_of(global)
            .and_then(|scope| scope.window.as_ref());
        window.map_or(Confines::NONE, |window| window.confines.get())
    }

    /// Returns what the next document of a window is kept from by the frame it
    /// is in, the documents around it and whoever opened the window.
    pub fn confines_around(&self, global: Obj) -> Confines {
        let window = self
            .scope_of(global)
            .and_then(|scope| scope.window.as_ref());
        let Some(window) = window else {
            return Confines::NONE;
        };
        let words = window
            .frame
            .get()
            .filter(|frame| frame.is_html(name::iframe))
            .and_then(|frame| crate::form::attribute(frame, name::sandbox));
        let own = words.map_or(Confines::NONE, |words| Confines::parse(&words));
        let around = window.parent.get().map(|parent| self.confines_of(parent));
        own.and(around.unwrap_or_default())
            .and(window.place.inherited.get())
    }

    /// Returns what the server keeps the next document of a window from. An
    /// empty one is kept from the same as the one that asked for it.
    pub fn confines_declared(&self, global: Obj, url: &Url, source: Option<&Source>) -> Confines {
        if self.bypasses_csp.get() {
            return Confines::NONE;
        }
        let own = self.place(global).declared.get();
        let from = source.filter(|_| url.scheme() == "about");
        own.and(from.map_or(Confines::NONE, |source| source.declared))
    }

    /// Reports whether a document may do something its frame can forbid. If
    /// not, the console is told, with `what` was tried.
    pub fn is_free(&self, document: NodeRef, wanted: Confines, what: &str) -> bool {
        let global = self.global_for(document);
        let is_free = global.is_none_or(|global| !self.confines_of(global).has(wanted));
        if !is_free {
            let message = format!("Blocked {what} because the document's frame is sandboxed.");
            self.report_to_console(document, "security", &message);
        }
        is_free
    }

    /// Reports whether the document of a window may take another window
    /// elsewhere.
    pub fn may_steer(&self, from: Obj, to: Obj) -> bool {
        let confines = self.confines_of(from);
        if from == to || !confines.has(Confines::NAVIGATION) {
            return true;
        }
        let up = |at: &Obj| self.parent_of(*at);
        if std::iter::successors(Some(to), up).any(|at| at == from) {
            return true;
        }
        if self.parent_of(to).is_some() {
            return false;
        }
        if std::iter::successors(Some(from), up).any(|at| at == to) {
            let wanted = match self.is_activated() {
                true => Confines::TOP_BY_USER,
                false => Confines::TOP,
            };
            return !confines.has(wanted);
        }
        self.place(to).opened_by.get() == self.place(from).id
    }
}
