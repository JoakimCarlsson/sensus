//! States of elements that selectors ask for.

use crate::info::info;
use crate::sheets::Seen;
use crate::web::Web;
use css::block::LazyBlock;
use css::cascade::PseudoKey;
use css::style::Style;
use css::{Environment, Moved, State};
use dom::{Atom, NodeRef, name};
use std::rc::Rc;

/// Answers with what the page looks like now.
pub struct Live<'w> {
    /// The engine.
    pub web: &'w Web,
    /// The document whose fonts styles use.
    pub document: NodeRef,
    /// Whether animations are left out.
    pub is_calm: bool,
}

/// Reports whether a node is another, or holds it in its shadow tree or in
/// one below that.
fn hosts(node: NodeRef, inner: NodeRef) -> bool {
    let mut at = inner;
    loop {
        if at == node {
            return true;
        }
        let root = crate::node::root(at);
        let Some(shadow) = root.as_shadow() else {
            return false;
        };
        at = shadow.host;
    }
}

/// Reports whether an element is known to selectors as defined.
fn is_defined(node: NodeRef) -> bool {
    let Some(element) = node.as_element() else {
        return false;
    };
    let is = info(node).map_or(Atom::EMPTY, |info| info.is.get());
    let may_be_custom = !is.is_empty() || crate::custom::is_valid_name(element.local.as_str());
    let is_html = element.namespace == dom::Namespace::Html;
    !(is_html && may_be_custom)
        || info(node).is_some_and(|info| info.custom.get() == crate::custom::CustomState::Custom)
}

impl Environment for Live<'_> {
    fn source_sides(&self, node: NodeRef) -> Option<[Option<String>; 2]> {
        let source = crate::picture::with_picture(node, |shown| shown.source).flatten()?;
        let sides = [name::width, name::height].map(|own| crate::form::attribute(source, own));
        sides.iter().any(Option::is_some).then_some(sides)
    }

    fn has_custom_state(&self, node: NodeRef, name: Atom) -> bool {
        let vm: &js::vm::Vm = self.web;
        let store = info(node).and_then(|info| info.states.get());
        store
            .and_then(|store| vm.collection_entries(store))
            .is_some_and(|(_, entries)| {
                entries.iter().any(|(word, _)| {
                    word.as_string()
                        .is_some_and(|word| word.to_string() == name.as_str())
                })
            })
    }

    fn state(&self, node: NodeRef, state: State) -> Option<bool> {
        let is_of_part = matches!(
            state,
            State::Focus | State::FocusVisible | State::Active | State::Past | State::Future
        );
        if is_of_part && self.web.is_browsers_part(node) {
            match state {
                State::Focus => return Some(self.web.is_focused_part(node)),
                State::FocusVisible => {
                    let by_keys = !self.web.roots.hand.by_mouse.get();
                    return Some(by_keys && self.web.is_focused_part(node));
                }
                State::Active => return Some(self.web.is_pressed_part(node)),
                _ => return Some(crate::media::is_when(node, state.name())),
            }
        }
        match state {
            State::Defined => Some(is_defined(node)),
            State::Disabled if crate::form::is_face(node) => {
                Some(crate::form::is_face_disabled(node))
            }
            State::Enabled if crate::form::is_face(node) => {
                Some(!crate::form::is_face_disabled(node))
            }
            State::Checked => {
                let is_box = node.is_html(name::input) || node.is_html(name::option);
                (is_box && info(node).is_some()).then(|| crate::form::is_checked(node))
            }
            State::Indeterminate if node.is_html(name::input) => {
                Some(match crate::form::control_type(node).as_str() {
                    "checkbox" => info(node).is_some_and(|info| info.indeterminate.get()),
                    "radio" => {
                        !crate::form::is_checked(node)
                            && crate::form::checked_in_group(node).is_none()
                    }
                    _ => false,
                })
            }
            State::Default if node.is_html(name::button) || node.is_html(name::input) => {
                let kind = crate::form::control_type(node);
                matches!(kind.as_str(), "submit" | "image").then(|| {
                    let form = crate::form::owner_of(node);
                    form.and_then(crate::form::default_button) == Some(node)
                })
            }
            State::ReadWrite | State::ReadOnly => {
                let is_field = node.is_html(name::input) || node.is_html(name::textarea);
                let is_on = crate::document::info(node.owner())?.is_editable.get();
                (is_on && !is_field).then_some(state == State::ReadWrite)
            }
            State::InRange => Some(crate::control::is_in_range(node) == Some(true)),
            State::OutOfRange => Some(crate::control::is_in_range(node) == Some(false)),
            State::Focus => Some(
                self.focused(node)
                    .is_some_and(|focused| hosts(node, focused))
                    && !self.has_focus_inside(node),
            ),
            State::FocusVisible => {
                let is_seen = !self.web.roots.hand.by_mouse.get() || crate::editing::is_field(node);
                Some(is_seen && self.focused(node) == Some(node))
            }
            State::Hover => Some(crate::input::is_hovered(self.web, node)),
            State::Active => Some(crate::input::is_pressed(self.web, node)),
            State::FocusWithin => {
                let focused = self.focused(node);
                Some(
                    focused
                        .is_some_and(|focused| crate::node::contains_with_shadows(node, focused)),
                )
            }
            State::Valid => Some(crate::control::is_valid(node) == Some(true)),
            State::Invalid => Some(crate::control::is_valid(node) == Some(false)),
            State::Fullscreen => {
                let info = crate::document::info(node.owner())?;
                Some(info.fullscreen.get() == Some(node))
            }
            State::Modal => Some(info(node).is_some_and(|info| info.is_modal.get())),
            State::PopoverOpen => Some(info(node).is_some_and(|info| info.is_popover_open.get())),
            State::ActiveViewTransition => Some(self.web.has_transition(node, None)),
            State::TargetCurrent | State::TargetBefore | State::TargetAfter => {
                Some(self.web.is_link_at(node, state))
            }
            State::Target => {
                let document = crate::document::info(node.owner())?;
                Some(document.target.get() == Some(node))
            }
            State::Playing
            | State::Paused
            | State::Seeking
            | State::Buffering
            | State::Stalled
            | State::Muted
                if node.is_html(name::audio) || node.is_html(name::video) =>
            {
                Some(self.web.media_is(node, state))
            }
            _ => None,
        }
    }

    fn part_state(&self, node: NodeRef, key: PseudoKey, state: State) -> Option<bool> {
        self.web.scroll_part_state(node, key, state)
    }

    fn directed_value(&self, node: NodeRef) -> Option<String> {
        crate::control::directed_value(node)
    }

    fn address(&self, node: NodeRef, text: &str) -> String {
        let url = self.web.resolve_url(node.owner(), text.trim());
        url.map_or_else(|| text.trim().to_owned(), |url| url.to_string())
    }

    fn has_transition_type(&self, node: NodeRef, types: &[dom::Atom]) -> bool {
        self.web.has_transition(node, Some(types))
    }

    fn is_scope(&self, node: NodeRef) -> bool {
        self.web.is_scope(node)
    }

    fn parts(&self, node: NodeRef) -> Option<Rc<css::stage::Parts>> {
        self.web.parts_of(node)
    }

    fn slot(&self, node: NodeRef) -> Option<NodeRef> {
        if self.web.has_shadows.get() {
            crate::shadow::assigned_slot(node)
        } else {
            None
        }
    }

    fn inline(&self, node: NodeRef) -> Option<Rc<LazyBlock>> {
        self.web.inline_block(node)
    }

    fn fonts(&self, style: &Style) -> css::style::FontSizes {
        let book = crate::document::info(self.document).and_then(|info| {
            let scope = self.web.scope_of(info.global.get()?)?;
            Some(scope.book.clone())
        });
        match book {
            Some(book) => book.set(&Rc::new(style.clone())).sizes(),
            None => css::style::FontSizes::guess(style.font_size()),
        }
    }

    fn container_size(&self, node: NodeRef) -> Option<(f64, f64)> {
        self.seen(node).map(|seen| seen.size)
    }

    fn scroll_state(&self, node: NodeRef) -> Option<css::container::ScrollState> {
        self.seen(node).map(|seen| seen.scroll)
    }

    fn anchored(&self, node: NodeRef) -> Option<css::container::Anchored> {
        self.seen(node).and_then(|seen| seen.anchored)
    }

    fn is_moving(&self, node: NodeRef, pseudo: Option<PseudoKey>) -> bool {
        !self.is_calm && self.web.is_moving(node, pseudo)
    }

    fn is_still(&self, node: NodeRef, pseudo: Option<PseudoKey>) -> bool {
        !self.web.is_moving(node, pseudo)
    }

    fn moved(
        &self,
        node: NodeRef,
        pseudo: Option<PseudoKey>,
        base: &Rc<Style>,
        work: &dyn Fn(&Rc<LazyBlock>) -> Rc<Style>,
    ) -> Moved {
        self.web.moved(node, pseudo, base, work)
    }
}

impl<'w> Live<'w> {
    /// Answers for pages as they are shown.
    pub fn new(web: &'w Web, node: NodeRef) -> Live<'w> {
        Live {
            web,
            document: node.owner(),
            is_calm: false,
        }
    }

    /// Answers for pages as they are shown, and as they are without animations.
    pub fn both(web: &'w Web, document: NodeRef) -> (Live<'w>, Live<'w>) {
        let calm = Live {
            web,
            document,
            is_calm: true,
        };
        (Live::new(web, document), calm)
    }

    /// Returns how a container was laid out.
    fn seen(&self, node: NodeRef) -> Option<Seen> {
        let info = crate::document::info(node.owner())?;
        let looks = info.looks.borrow().clone()?;
        looks.asks.set(true);
        let seen = looks.seen.borrow().get(&node).copied();
        seen
    }

    /// Reports whether something in the page of a frame has the focus.
    fn has_focus_inside(&self, frame: NodeRef) -> bool {
        let inner = info(frame).and_then(|info| info.window.get());
        let scope = inner.and_then(|inner| self.web.scope_of(inner));
        scope
            .and_then(|scope| crate::document::info(scope.document()))
            .is_some_and(|inner| inner.focused.get().is_some())
    }

    /// Returns the focused element of a node's document.
    fn focused(&self, node: NodeRef) -> Option<NodeRef> {
        let _ = self.web;
        crate::document::info(node.owner())?.focused.get()
    }
}
