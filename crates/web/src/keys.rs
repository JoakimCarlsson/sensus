//! What the user does with a keyboard.

use crate::activation;
use crate::caret::Unit;
use crate::editing::{self, Place, is_field};
use crate::event::{self, Target, flag};
use crate::form::{self, attribute, control_type};
use crate::html::{is_focusable, tab_index};
use crate::idl::Interface;
use crate::info::info;
use crate::input::{held, held_fields};
use crate::web::Web;
use dom::{NodeRef, Tree, name};
use js::object::Obj;

/// How far an arrow key scrolls.
const LINE: f64 = 40.0;
/// Which part of the window is scrolled by the keys for pages.
const PAGE_SHARE: f64 = 0.875;

/// A key.
#[derive(Clone, Debug, Default)]
pub struct Stroke {
    /// What it stands for, such as `a` or `Enter`.
    pub key: String,
    /// Where it is, such as `KeyA`.
    pub code: String,
    /// The number old programs know it by.
    pub number: u32,
    /// 1 on the left, 2 on the right, 3 on the number pad.
    pub location: u32,
    /// The text it types.
    pub text: String,
    /// The keys that are held.
    pub held: u8,
    /// Whether it is held down.
    pub repeats: bool,
}

/// Returns the elements the key for tabs goes through, in order.
fn stops(web: &Web, document: NodeRef) -> Vec<NodeRef> {
    let is_seen = |node: NodeRef| {
        let view = web.view_of(document);
        view.is_some_and(|(_, view)| view.box_of(node).is_some())
    };
    let nodes = crate::node::with_shadows(document);
    let is_stop = |node: &NodeRef| {
        node.as_element().is_some()
            && tab_index(*node) >= 0
            && is_focusable(*node)
            && is_seen(*node)
            && !is_other_radio(*node)
    };
    let mut found: Vec<NodeRef> = nodes.filter(is_stop).collect();
    found.sort_by_key(|node| match tab_index(*node) {
        0 => i32::MAX,
        index => index,
    });
    found
}

/// Reports whether another button of the group of a radio button is checked.
fn is_other_radio(node: NodeRef) -> bool {
    node.is_html(name::input)
        && control_type(node) == "radio"
        && form::checked_in_group(node).is_some_and(|checked| checked != node)
}

impl Web {
    /// Returns the document that has the focus in a window and the element keys
    /// go to.
    pub fn focus_in(&self, global: Obj) -> Option<(NodeRef, NodeRef)> {
        let mut global = global;
        loop {
            let document = self.scope_of(global)?.document();
            let focused = crate::document::info(document)?.focused.get();
            let inner = focused.and_then(|node| info(node)?.window.get());
            if let Some(inner) = inner {
                global = inner;
                continue;
            }
            let target = focused
                .or_else(|| crate::document::body_of(document))
                .or_else(|| crate::document::root_element(document));
            return target.map(|target| (document, target));
        }
    }

    /// Tells an element about a key. Returns whether nobody stopped what would
    /// happen.
    fn tell_key(&self, node: NodeRef, kind: &str, stroke: &Stroke) -> bool {
        if self.keeps_keys(node) {
            return true;
        }
        self.in_realm(self.realm_for(node), || {
            let is_press = kind == "keypress";
            let letter = match stroke.text.chars().next() {
                Some('\n') => 13,
                Some(letter) => letter as u32,
                None => 0,
            };
            let number = if is_press { letter } else { stroke.number };
            let mut fields = vec![
                ("view", self.realm().this()),
                ("key", self.text(&stroke.key)),
                ("code", self.text(&stroke.code)),
                ("location", stroke.location.into()),
                ("repeat", stroke.repeats.into()),
                ("charCode", if is_press { letter } else { 0 }.into()),
                ("keyCode", number.into()),
                ("which", number.into()),
            ];
            fields.extend(held_fields(stroke.held));
            let interface = Interface::named("KeyboardEvent");
            let flags = flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED;
            let made = event::new_event(self, interface, kind, flags, &fields);
            event::dispatch_to(self, Target::Node(node), made, None)
        })
    }

    /// Presses a key. Returns whether the page did not stop it.
    pub fn key_down(&self, global: Obj, stroke: &Stroke) -> bool {
        self.roots.hand.by_mouse.set(false);
        self.activate();
        let Some((_, target)) = self.focus_in(global) else {
            return false;
        };
        let is_plain = stroke.held & (held::CONTROL | held::META | held::ALT) == 0;
        let is_used = is_plain && self.key_controls(target, &stroke.key);
        if !self.tell_key(target, "keydown", stroke) {
            return false;
        }
        let Some((document, target)) = self.focus_in(global) else {
            return false;
        };
        if !is_used {
            self.do_key(document, target, stroke);
        }
        true
    }

    /// Types what a key stands for.
    pub fn key_text(&self, global: Obj, stroke: &Stroke) {
        let is_command = stroke.held & (held::CONTROL | held::META) != 0;
        let Some((_, target)) = self.focus_in(global) else {
            return;
        };
        if !self.tell_key(target, "keypress", stroke) {
            return;
        }
        let Some((document, target)) = self.focus_in(global) else {
            return;
        };
        if matches!(stroke.text.as_str(), "\r" | "\n" | " ") && self.press_controls(target) {
            return;
        }
        if matches!(stroke.text.as_str(), "\r" | "\n") {
            return self.press_enter(document, target, stroke.held);
        }
        let is_letter = stroke.text.chars().all(|letter| !letter.is_control());
        if is_command || !is_letter {
            return;
        }
        if self.editing_place(document).is_some() {
            let is_free = self.in_realm(self.realm_for(target), || {
                let fields = [
                    ("view", self.realm().this()),
                    ("data", self.text(&stroke.text)),
                ];
                let interface = Interface::named("TextEvent");
                let flags = flag::BUBBLES | flag::CANCELABLE | flag::COMPOSED;
                let made = event::new_event(self, interface, "textInput", flags, &fields);
                event::dispatch_to(self, Target::Node(target), made, None)
            });
            if !is_free {
                return;
            }
        }
        if !self.type_text(document, &stroke.text, "insertText") {
            if target.is_html(name::select) {
                self.choose_by_letter(target, &stroke.text);
            } else if stroke.text == " " && !Self::is_pressable(target) {
                self.scroll_page(document, target, stroke.held & held::SHIFT == 0);
            }
        }
    }

    /// Releases a key.
    pub fn key_up(&self, global: Obj, stroke: &Stroke) {
        let Some((_, target)) = self.focus_in(global) else {
            return;
        };
        let is_free = self.tell_key(target, "keyup", stroke);
        let was_pressed = self.roots.hand.pressed.take() == Some(target);
        crate::info::bump();
        if is_free && stroke.key == " " && was_pressed && Self::is_pressable(target) {
            activation::press(self, target);
        }
    }

    /// Reports whether the space bar clicks an element.
    fn is_pressable(node: NodeRef) -> bool {
        node.is_html(name::button)
            || node.is_html(name::summary)
            || node.is_html(name::input) && !is_field(node)
    }

    /// Does what the key for new lines is for.
    fn press_enter(&self, document: NodeRef, target: NodeRef, keys: u8) {
        if self.type_line(document, keys & held::SHIFT != 0) {
            return;
        }
        let is_link = target.is_html(name::a) && attribute(target, name::href).is_some();
        let kind = control_type(target);
        let is_button = target.is_html(name::button)
            || target.is_html(name::summary)
            || target.is_html(name::input)
                && matches!(
                    kind.as_str(),
                    "submit" | "button" | "reset" | "image" | "file" | "color"
                );
        if is_link || is_button {
            return activation::press(self, target);
        }
        if !target.is_html(name::input) {
            return;
        }
        crate::control::commit(self, target);
        crate::control::note_value(self, target);
        let Some(form) = form::owner_of(target) else {
            return;
        };
        let controls = form::controls(form);
        let mut buttons = controls.iter().copied().filter(|node| {
            matches!(control_type(*node).as_str(), "submit" | "image")
                && (node.is_html(name::button) || node.is_html(name::input))
        });
        if let Some(button) = buttons.next() {
            if !css::is_disabled(button) {
                activation::press(self, button);
            }
            return;
        }
        let fields = controls.iter().filter(|node| is_field(**node)).count();
        if fields <= 1 {
            form::submit(self, form, None);
        }
    }

    /// Does what a key is for besides typing.
    fn do_key(&self, document: NodeRef, target: NodeRef, stroke: &Stroke) {
        let is_command = stroke.held & (held::CONTROL | held::META) != 0;
        let extends = stroke.held & held::SHIFT != 0;
        let unit = if is_command { Unit::Word } else { Unit::Letter };
        match stroke.key.as_str() {
            "Tab" if !is_command => self.move_on(document, !extends),
            "Backspace" => {
                self.erase(document, false, unit);
            }
            "Delete" => {
                self.erase(document, true, unit);
            }
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" => {
                let is_side = matches!(stroke.key.as_str(), "ArrowLeft" | "ArrowRight");
                let forward = matches!(stroke.key.as_str(), "ArrowRight" | "ArrowDown");
                if self.step_control(target, forward, is_side) {
                    return;
                }
                let unit = if is_side { unit } else { Unit::Line };
                if !self.move_caret(document, forward, unit, extends) {
                    let by = if forward { LINE } else { -LINE };
                    let by = if is_side { (by, 0.0) } else { (0.0, by) };
                    self.scroll_from(target, by);
                }
            }
            "Home" | "End" => {
                let forward = stroke.key == "End";
                let unit = if is_command { Unit::All } else { Unit::Edge };
                if !self.move_caret(document, forward, unit, extends) {
                    let by = if forward { 1e9 } else { -1e9 };
                    self.scroll_from(target, (0.0, by));
                }
            }
            "PageUp" | "PageDown" => {
                let forward = stroke.key == "PageDown";
                if !matches!(self.editing_place(document), Some(Place::Control(_))) {
                    self.scroll_page(document, target, forward);
                } else {
                    self.move_caret(document, forward, Unit::All, extends);
                }
            }
            " " if Self::is_pressable(target) => {
                self.roots.hand.pressed.set(Some(target));
                crate::info::bump();
            }
            "Escape" => self.escape(document),
            key if is_command => match key.to_ascii_lowercase().as_str() {
                "a" => self.select_all(document),
                "c" => {
                    self.copy(document, false);
                }
                "x" => {
                    self.copy(document, true);
                }
                "v" => {
                    self.paste(document);
                }
                "z" => {
                    editing::undo(self, document, extends);
                }
                "y" => {
                    editing::undo(self, document, true);
                }
                _ => {}
            },
            _ => {}
        }
    }

    /// Scrolls by most of what is seen.
    fn scroll_page(&self, document: NodeRef, target: NodeRef, forward: bool) {
        let global = self.global_for(document);
        let by = self.device_for(global).height * PAGE_SHARE;
        self.scroll_from(target, (0.0, if forward { by } else { -by }));
    }

    /// Closes what the escape key closes: a popover or dialog.
    fn escape(&self, document: NodeRef) {
        if self.roots.hand.drag.get().is_some() {
            return self.cancel_drag();
        }
        if self.leave_fullscreen(document) {
            return;
        }
        let open = crate::node::with_shadows(document).filter(|node| {
            let own = info(*node);
            own.is_some_and(|info| info.is_popover_open.get() || info.is_modal.get())
                && crate::html::popover_kind(*node) != Some("manual")
        });
        let Some(last) = open.last() else { return };
        if info(last).is_some_and(|info| info.is_popover_open.get()) {
            if crate::html::hide_popover(self, last, true).is_err() {
                self.take_exception();
            }
        } else if event::fire_at(self, last, "cancel", flag::CANCELABLE) {
            crate::html::close_dialog(self, last, None);
        }
    }

    /// Moves the focus to the next element, or the one before.
    fn move_on(&self, document: NodeRef, forward: bool) {
        let mut document = document;
        let focused = crate::document::info(document).and_then(|info| info.focused.get());
        if focused.is_some_and(|node| self.step_controls(node, forward)) {
            return;
        }
        loop {
            let focused = crate::document::info(document).and_then(|info| info.focused.get());
            let stops = self.hold(stops(self, document));
            let at = focused.and_then(|own| stops.iter().position(|node| *node == own));
            let next = match (at, forward) {
                (Some(at), true) => stops.get(at + 1),
                (Some(at), false) => at.checked_sub(1).and_then(|at| stops.get(at)),
                (None, true) => self.stop_after(document, focused, &stops),
                (None, false) => stops.last(),
            };
            if let Some(next) = next.copied() {
                return self.arrive(next, forward);
            }
            let global = self.global_for(document);
            let scope = global.and_then(|global| self.scope_of(global));
            let frame = scope.and_then(|scope| scope.window.as_ref()?.frame.get());
            self.move_focus(document, None);
            let Some(frame) = frame else {
                return;
            };
            document = frame.owner();
        }
    }

    /// Returns the stop after an element that is none, or after the caret.
    fn stop_after<'s>(
        &self,
        document: NodeRef,
        focused: Option<NodeRef>,
        stops: &'s [NodeRef],
    ) -> Option<&'s NodeRef> {
        let from = focused.or_else(|| self.selected(document).map(|(_, focus)| focus.0));
        let after = from.and_then(|from| {
            let mut stops = stops.iter();
            stops.find(|node| crate::node::is_before(from, **node))
        });
        after.or(stops.first())
    }

    /// Gives an element the focus because of the tab key, or something in it if
    /// it is a frame.
    fn arrive(&self, node: NodeRef, forward: bool) {
        if let Some(window) = info(node).and_then(|info| info.window.get())
            && let Some(scope) = self.scope_of(window)
        {
            self.move_focus(node.owner(), Some(node));
            let stops = self.hold(stops(self, scope.document()));
            let inner = if forward { stops.first() } else { stops.last() };
            if let Some(inner) = inner {
                self.arrive(*inner, forward);
            }
            return;
        }
        self.focus(node);
        self.reset_controls_focus(node, !forward);
        if is_field(node) && node.is_html(name::input) {
            self.select_all(node.owner());
        }
        let (across, down) = (
            crate::boxes::Position::Nearest,
            crate::boxes::Position::Nearest,
        );
        self.show_element(node, across, down);
    }

    /// Changes a control as arrow keys do. Returns whether it is one they
    /// change.
    fn step_control(&self, node: NodeRef, forward: bool, is_side: bool) -> bool {
        if css::is_disabled(node) {
            return false;
        }
        if node.is_html(name::select) {
            self.choose_next(node, forward);
            return true;
        }
        if !node.is_html(name::input) {
            return false;
        }
        match control_type(node).as_str() {
            "radio" => {
                self.check_next(node, forward);
                true
            }
            "range" | "number" if !(is_side && control_type(node) == "number") => {
                let up = forward == is_side;
                crate::control::step_for_user(self, node, if up { 1.0 } else { -1.0 });
                true
            }
            _ => false,
        }
    }

    /// Checks the next button of a group.
    fn check_next(&self, node: NodeRef, forward: bool) {
        let group = attribute(node, name::name).unwrap_or_default();
        let owner = form::owner_of(node);
        let mut all: Vec<NodeRef> = crate::node::root(node)
            .descendants()
            .filter(|other| {
                other.is_html(name::input)
                    && control_type(*other) == "radio"
                    && attribute(*other, name::name).unwrap_or_default() == group
                    && form::owner_of(*other) == owner
                    && !css::is_disabled(*other)
            })
            .collect();
        if !forward {
            all.reverse();
        }
        let at = all.iter().position(|other| *other == node).unwrap_or(0);
        let next = all[(at + 1) % all.len()];
        self.focus(next);
        activation::press(self, next);
    }

    /// Chooses the next option of a list.
    fn choose_next(&self, select: NodeRef, forward: bool) {
        let options = crate::select::options_of(select);
        let at = options.iter().position(|option| form::is_selected(*option));
        let open = |option: &&NodeRef| !css::is_disabled(**option);
        let next = match (at, forward) {
            (Some(at), true) => options[at + 1..].iter().find(open),
            (Some(at), false) => options[..at].iter().rfind(open),
            (None, _) => options.iter().find(open),
        };
        if let Some(next) = next {
            self.choose_for_user(select, *next);
        }
    }

    /// Chooses the next option whose text begins with a letter.
    fn choose_by_letter(&self, select: NodeRef, letter: &str) {
        let options = crate::select::options_of(select);
        let at = options.iter().position(|option| form::is_selected(*option));
        let start = at.map_or(0, |at| at + 1);
        let wanted = letter.to_lowercase();
        let mut order = options[start..].iter().chain(&options[..start]);
        let found = order.find(|option| {
            !css::is_disabled(**option)
                && crate::select::option_text(**option)
                    .to_lowercase()
                    .starts_with(&wanted)
        });
        if let Some(found) = found {
            self.choose_for_user(select, *found);
        }
    }

    /// Selects an option and tells the page.
    fn choose_for_user(&self, select: NodeRef, option: NodeRef) {
        crate::select::set_selected(self, option, true);
        event::fire_at(self, select, "input", flag::BUBBLES | flag::COMPOSED);
        event::fire_at(self, select, "change", flag::BUBBLES);
    }

    /// Types text at once, as an input method does.
    pub fn insert_text(&self, global: Obj, text: &str) {
        if let Some((document, _)) = self.focus_in(global) {
            self.type_text(document, text, "insertText");
        }
    }
}
