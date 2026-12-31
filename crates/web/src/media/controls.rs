//! The controls of videos and sounds: a tree of elements of the browser in the
//! media element, of which programs learn nothing, and what the user does with
//! them. The tree follows the state of the element whenever that is looked at.

use super::stock::Side;
use super::{EMPTY, HAVE_FUTURE_DATA, HAVE_NOTHING, LOADING, Media, NO_SOURCE, has, is_ended};
use crate::event::{self, flag};
use crate::form::attribute;
use crate::input::{Act, Spot};
use crate::texttrack::{self, SHOWING, track};
use crate::web::Web;
use css::Property;
use css::easing::Easing;
use dom::{Atom, Namespace, Node, NodeRef, ShadowOptions, Tree, name};
use gc::{Gc, Marker, Trace};
use layout::View;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use time::clock;

/// How long the controls stay after the mouse moved while a video plays.
const STAY: Duration = Duration::from_millis(2500);
/// How long a second click is waited for that fills the screen.
const SECOND_CLICK: Duration = Duration::from_millis(300);
/// How often things that move are looked at.
const STEP: Duration = Duration::from_millis(16);
/// How often the position is shown anew during playback.
const FOLLOW: f64 = 0.25;
/// How wide the thumb of a slider is.
const THUMB: f64 = 12.0;
/// How wide the slider of the volume is.
const SLIDER: f64 = 52.0;
/// How far the arrow keys change the volume, in steps of a hundredth.
const LOUDER: u32 = 5;
/// The speeds that can be chosen and what they are called.
const SPEEDS: [(&str, f64); 8] = [
    ("0.25", 0.25),
    ("0.5", 0.5),
    ("0.75", 0.75),
    ("Normal", 1.0),
    ("1.25", 1.25),
    ("1.5", 1.5),
    ("1.75", 1.75),
    ("2", 2.0),
];

/// Returns the outline of the picture with a name, in a square of 24 units.
fn icon(name: &str) -> &'static str {
    match name {
        "play" => "M8 5v14l11-7z",
        "pause" => "M6 19h4V5H6v14zm8-14v14h4V5h-4z",
        "loud" => {
            "M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 \
             2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 \
             7-4.49 7-8.77s-2.99-7.86-7-8.77z"
        }
        "muted" => {
            "M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 \
             0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 \
             12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71zM4.27 3L3 4.27 7.73 \
             9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 \
             3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z"
        }
        "full" => {
            "M7 14H5v5h5v-2H7v-3zm-2-4h2V7h3V5H5v5zm12 7h-3v2h5v-5h-2v3zM14 \
             5v2h3v3h2V5h-5z"
        }
        "small" => "M5 16h3v3h2v-5H5v2zm3-8H5v2h5V5H8v3zm6 11h2v-3h3v-2h-5v5zm2-11V5h-2v5h5V8h-3z",
        "more" => {
            "M12 4a2 2 0 1 0 0 4a2 2 0 1 0 0-4zM12 10a2 2 0 1 0 0 4a2 2 0 1 0 0-4zM12 16a2 2 \
             0 1 0 0 4a2 2 0 1 0 0-4z"
        }
        "download" => "M19 9h-4V3H9v6H5l7 7 7-7zM5 18v2h14v-2H5z",
        "captions" => {
            "M20 4H4c-1.11 0-2 .9-2 2v12c0 1.1.89 2 2 2h16c1.1 0 2-.9 2-2V6c0-1.1-.9-2-2-2zM4 \
             12h4v2H4v-2zm10 6H4v-2h10v2zm6 0h-4v-2h4v2zm0-4H10v-2h10v2z"
        }
        "speed" => {
            "M10 7.5v9l6-4.5zM11 4.07V2.05c-2.01.2-3.84 1-5.32 2.21L7.1 5.69A7.941 7.941 0 0 1 \
             11 4.07zM5.69 7.1L4.26 5.68A9.949 9.949 0 0 0 2.05 11h2.02c.18-1.46.76-2.79 \
             1.62-3.9zM4.07 13H2.05c.2 2.01 1 3.84 2.21 5.32l1.43-1.43A7.868 7.868 0 0 1 4.07 \
             13zm1.61 6.74A9.981 9.981 0 0 0 11 21.95v-2.02a7.941 7.941 0 0 1-3.9-1.62l-1.42 \
             1.43zM22 12c0 5.16-3.92 9.42-8.95 9.95v-2.02C16.97 19.41 20 16.05 20 \
             12s-3.03-7.41-6.95-7.93V2.05C18.08 2.58 22 6.84 22 12z"
        }
        "inset" => {
            "M19 11h-8v6h8v-6zm4 8V4.98C23 3.88 22.1 3 21 3H3c-1.1 0-2 .88-2 1.98V19c0 1.1.9 2 \
             2 2h18c1.1 0 2-.9 2-2zm-2 .02H3V4.97h18v14.05z"
        }
        "back" => "M20 11H7.83l5.59-5.59L12 4l-8 8 8 8 1.41-1.41L7.83 13H20v-2z",
        _ => "M9 16.2L4.8 12l-1.4 1.4L9 19 21 7l-1.4-1.4L9 16.2z",
    }
}

/// Something that goes from one number to another in some time.
#[derive(Clone, Copy)]
struct Glide {
    /// Where it began.
    from: f64,
    /// Where it ends.
    to: f64,
    /// When it began, unless it is over.
    since: Option<Instant>,
}

impl Glide {
    /// Returns one that stays at a number.
    fn at(place: f64) -> Glide {
        Glide {
            from: place,
            to: place,
            since: None,
        }
    }

    /// Returns where it is if it takes a time.
    fn now(&self, length: f64) -> f64 {
        let Some(since) = self.since else {
            return self.to;
        };
        let share = (clock::since(since).as_secs_f64() / length).min(1.0);
        let ease = Easing::Curve([0.25, 0.1, 0.25, 1.0]);
        self.from + (self.to - self.from) * ease.at(share, false)
    }

    /// Reports whether it still moves if it takes a time.
    fn is_moving(&self, length: f64) -> bool {
        self.since
            .is_some_and(|since| clock::since(since).as_secs_f64() < length)
    }

    /// Returns it on its way to another number.
    fn toward(&self, to: f64, length: f64) -> Glide {
        if self.to == to {
            return *self;
        }
        Glide {
            from: self.now(length),
            to,
            since: Some(clock::now()),
        }
    }
}

/// How long the controls take to vanish, in seconds.
const VANISH: f64 = 1.0;
/// How long the buttons and the timeline take for that.
const VANISH_PARTS: f64 = 0.75;
/// How long the slider of the volume takes to open.
const OPEN: f64 = 0.3;

/// The controls of a media element.
pub struct Controls {
    /// The elements by their ids.
    parts: Vec<(&'static str, NodeRef)>,
    /// The size of the content of the media element when it was laid out last.
    size: Cell<Option<(f64, f64)>>,
    /// How long the timeline was then.
    track: Cell<f64>,
    /// How much is seen: 1 while they are shown.
    seen: Cell<Glide>,
    /// How far the slider of the volume is open.
    open: Cell<Glide>,
    /// Until when they stay because the mouse moved.
    until: Cell<Option<Instant>>,
    /// Whether the element was playing when it was looked at last.
    was_playing: Cell<bool>,
    /// Whether it had the focus then.
    was_focused: Cell<bool>,
    /// Whether the mouse was over the element then.
    was_over: Cell<bool>,
    /// Whether another position was looked for then.
    was_seeking: Cell<bool>,
    /// The position that is shown and when it was looked at.
    position: Cell<Option<(Instant, f64)>>,
    /// The part keys go to while the element has the focus.
    focus: Cell<Option<NodeRef>>,
    /// The timer of a click that may become a double one.
    click: Cell<u32>,
    /// Whether another look at what moves is planned.
    is_stirring: Cell<bool>,
    /// Whether playback was stopped to move the position.
    is_halted: Cell<bool>,
}

unsafe impl Trace for Controls {
    fn trace(&self, marker: &mut Marker) {
        for (_, node) in &self.parts {
            node.trace(marker);
        }
        self.focus.trace(marker);
    }
}

impl Controls {
    /// Returns the part with an id.
    ///
    /// # Panics
    ///
    /// Panics if there is none.
    fn part(&self, id: &str) -> NodeRef {
        let found = self.parts.iter().find(|own| own.0 == id);
        found.expect("the controls have the part").1
    }

    /// Reports whether they are there for the user now.
    pub fn is_seen(&self) -> bool {
        self.seen.get().to == 1.0
    }

    /// Returns the parts keys can go to, in their order.
    fn stops(&self) -> Vec<NodeRef> {
        let is_video = self.parts.iter().any(|part| part.0 == "row");
        let order: &[&str] = match is_video {
            true => &["play", "slider", "mute", "full", "more", "timeline"],
            false => &["play", "timeline", "mute", "more"],
        };
        let is_free = |node: &NodeRef| {
            let is_gone =
                attribute(*node, name::style).is_some_and(|style| style.contains("display: none"));
            !is_gone && !has(*node, name::disabled)
        };
        let all = order.iter().map(|id| self.part(id));
        all.filter(is_free).collect()
    }
}

/// What the user holds with the mouse in controls, and the menu that is open.
#[derive(Default)]
pub struct Hold {
    /// The media element and the slider that is moved.
    slider: Cell<Option<(NodeRef, NodeRef)>>,
    /// The media element and the button that is pressed.
    button: Cell<Option<(NodeRef, NodeRef)>>,
    /// The media element and the menu that is open.
    menu: Cell<Option<(NodeRef, NodeRef)>>,
}

unsafe impl Trace for Hold {
    fn trace(&self, marker: &mut Marker) {
        for cell in [&self.slider, &self.button, &self.menu] {
            if let Some((host, node)) = cell.get() {
                host.trace(marker);
                node.trace(marker);
            }
        }
    }
}

/// Gives an element of the browser an attribute, or takes it away. Returns
/// whether that changed anything.
pub(super) fn put(node: NodeRef, local: &str, value: Option<&str>) -> bool {
    let local = Atom::new(local);
    let element = node.as_element().expect("it is an element");
    if element.attribute(local).as_deref() == value {
        return false;
    }
    if local == name::style
        && let Some(info) = crate::info::info(node)
    {
        info.style.take();
    }
    match value {
        Some(value) => element.set_attribute(local, value),
        None => {
            element.remove_attribute(Namespace::None, local);
        }
    }
    true
}

/// Gives a text of the browser another content. Returns whether that changed
/// anything.
fn write(web: &Web, node: NodeRef, text: &str) -> bool {
    if let Some(own) = node.first() {
        if own.as_text().is_some_and(|own| *own == text) {
            return false;
        }
        if let Some(own) = own.as_character() {
            own.set_data(text);
            node.touch();
            return true;
        }
    }
    node.append(Node::text(&web.heap, node.owner(), text));
    true
}

/// Adds an element of the browser to another node.
pub(super) fn add(web: &Web, parent: NodeRef, local: Atom, attributes: &[(&str, &str)]) -> NodeRef {
    let made = Node::html(&web.heap, parent.owner(), local);
    for (local, value) in attributes {
        put(made, local, Some(value));
    }
    parent.append(made);
    made
}

/// Adds a picture to an element of the browser.
fn add_icon(web: &Web, parent: NodeRef, shown: &str) {
    let make = |local: &str| {
        let local = Atom::new(local);
        Node::element(
            &web.heap,
            parent.owner(),
            Namespace::Svg,
            Atom::EMPTY,
            local,
        )
    };
    let picture = make("svg");
    put(picture, "viewBox", Some("0 0 24 24"));
    put(picture, "aria-hidden", Some("true"));
    let path = make("path");
    put(path, "d", Some(icon(shown)));
    picture.append(path);
    parent.append(picture);
}

/// Changes the picture in a button.
fn set_icon(button: NodeRef, shown: &str) -> bool {
    let picture = button.children().find(|child| !child.is_html(name::div));
    let path = picture.and_then(|picture| picture.first());
    path.is_some_and(|path| put(path, "d", Some(icon(shown))))
}

/// Returns the shadow tree of the browser in a media element.
pub(super) fn tree_in(web: &Web, host: NodeRef) -> NodeRef {
    host.any_shadow().unwrap_or_else(|| {
        let options = ShadowOptions {
            is_browsers: true,
            ..ShadowOptions::default()
        };
        Node::attach_shadow(&web.heap, host, options)
    })
}

/// Adds the bar of a slider.
fn add_track(web: &Web, slider: NodeRef) {
    let track = add(
        web,
        slider,
        name::div,
        &[
            ("class", "track"),
            ("pseudo", "-internal-media-controls-segmented-track"),
        ],
    );
    add(
        web,
        track,
        name::div,
        &[("class", "thumb"), ("pseudo", "-webkit-slider-thumb")],
    );
    let fill = add(web, track, name::div, &[("class", "fill")]);
    add(web, fill, name::div, &[("class", "before")]);
    add(web, fill, name::div, &[("class", "after")]);
}

/// Shows how far a slider is and how much there is, on a bar of a length.
/// Returns whether that changed anything.
fn show_share(slider: NodeRef, share: f64, full: f64, length: f64) -> bool {
    let mut parts = slider
        .first()
        .into_iter()
        .flat_map(|track| track.children());
    let (Some(thumb), Some(fill)) = (parts.next(), parts.next()) else {
        return false;
    };
    let mut fills = fill.children();
    let (Some(before), Some(after)) = (fills.next(), fills.next()) else {
        return false;
    };
    let left = share * (length - THUMB).max(0.0);
    let mut changed = put(thumb, "style", Some(&format!("left: {left:.2}px;")));
    let is_timeline = id_of(slider) == "timeline";
    let done = match is_timeline && share > 0.0 {
        true => (left + THUMB / 2.0).floor(),
        false => (share * length).round(),
    };
    for (part, width) in [(before, done), (after, (full * length).round())] {
        changed |= put(part, "style", Some(&format!("width: {width}px;")));
    }
    changed
}

/// Writes a time as the controls show it.
fn write_time(time: f64) -> String {
    let all = if time.is_finite() {
        time.max(0.0) as u64
    } else {
        0
    };
    let (hours, minutes, seconds) = (all / 3600, all / 60 % 60, all % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

/// Returns how wide the time after the slash is.
fn time_width(text: &str) -> f64 {
    let wide = |letter: char| if letter.is_ascii_digit() { 7.786 } else { 3.89 };
    text.chars().map(wide).sum::<f64>().round()
}

/// Which parts have room.
#[derive(Clone, Copy, Default)]
struct Room {
    /// The button that plays.
    play: bool,
    /// The volume.
    volume: bool,
    /// The button that fills the screen.
    full: bool,
    /// The position.
    current: bool,
    /// The duration.
    total: bool,
    /// The timeline.
    timeline: bool,
}

/// Returns which parts of the controls of a video have room. `total` is the
/// width of the duration, `has_menu` tells whether there always is something in
/// the menu and `can_fill` whether it may fill the screen.
fn video_room(size: (f64, f64), total: Option<f64>, has_menu: bool, can_fill: bool) -> Room {
    let width = size.0;
    let less = if has_menu { 0.0 } else { 48.0 };
    let time = total.map_or(48.0, |total| total.min(48.0));
    Room {
        play: width >= 122.0,
        volume: width >= if has_menu || can_fill { 170.0 } else { 122.0 },
        full: width >= if has_menu { 197.0 } else { 170.0 },
        current: width >= (197.0 + time).min(245.0) - if has_menu { 0.0 } else { time },
        total: total.is_some_and(|total| width >= 246.0 - less + total),
        timeline: true,
    }
}

/// Returns which parts of the controls of a sound have room.
fn audio_room(width: f64, total: f64, has_menu: bool, is_known: bool) -> Room {
    let (volume, current, rest) = match (is_known, has_menu) {
        (false, _) => (143.0, 175.0, 176.0 + total),
        (true, true) => (127.0, 143.0, 144.0 + total),
        (true, false) => (100.0, 116.0, 112.0 + total),
    };
    Room {
        play: width >= 100.0,
        volume: width >= volume,
        full: true,
        current: width >= current,
        total: width >= rest,
        timeline: true,
    }
}

/// Returns the style that hides a part unless it is shown.
fn hidden_unless(is_shown: bool) -> Option<&'static str> {
    (!is_shown).then_some("display: none;")
}

/// Reports whether an attribute with words has one of them.
fn has_word(node: NodeRef, local: &str, word: &str) -> bool {
    let words = attribute(node, Atom::new(local)).unwrap_or_default();
    words
        .split_ascii_whitespace()
        .any(|own| own.eq_ignore_ascii_case(word))
}

/// Finds a part of controls in or around a node: a button, a slider or an item
/// of a menu.
fn control_around(node: NodeRef) -> Option<NodeRef> {
    let is_part = |node: &NodeRef| {
        let is_item = node
            .as_element()
            .is_some_and(|own| own.classes().contains(&Atom::new("item")));
        is_item || node.is_html(name::input) && !is_in_item(*node)
    };
    std::iter::once(node).chain(node.ancestors()).find(is_part)
}

/// Reports whether an element is in an item of a menu.
fn is_in_item(node: NodeRef) -> bool {
    node.parent()
        .is_some_and(|parent| parent.is_html(name::label))
}

/// Returns the id of an element.
fn id_of(node: NodeRef) -> String {
    attribute(node, name::id).unwrap_or_default()
}

impl Web {
    /// Reports whether a media element shows its controls.
    pub fn has_controls(&self, node: NodeRef) -> bool {
        has(node, name::controls)
            || node.is_html(name::video) && self.fullscreen_in(node.owner()) == Some(node)
    }

    /// Returns the controls of a media element that shows them.
    pub fn controls_of(&self, node: NodeRef) -> Option<Rc<Controls>> {
        let media = crate::info::info(node)?.media.get()?;
        media.controls.borrow().clone()
    }

    /// Makes the controls of a media element.
    fn build_controls(&self, host: NodeRef) -> Controls {
        let mut parts: Vec<(&'static str, NodeRef)> = Vec::new();
        let top = tree_in(self, host);
        let is_audio = host.is_html(name::audio);
        let mut make = |parent: NodeRef, id: &'static str, pseudo: &str| {
            let made = add(self, parent, name::div, &[("id", id), ("pseudo", pseudo)]);
            parts.push((id, made));
            made
        };
        let root = make(top, "controls", "-webkit-media-controls");
        make(root, "overlay", "-webkit-media-controls-overlay-enclosure");
        let around = make(root, "enclosure", "-webkit-media-controls-enclosure");
        let panel = make(around, "panel", "-webkit-media-controls-panel");
        let row = match is_audio {
            true => panel,
            false => make(panel, "row", "-internal-media-controls-button-panel"),
        };
        let what = if is_audio { "audio" } else { "video" };
        let scrubber = format!("{what} time scrubber");
        let input = |parent: NodeRef, id: &'static str, pseudo: &str, more: &[(&str, &str)]| {
            let is_slider = matches!(id, "slider" | "timeline");
            let kind = if is_slider { "range" } else { "button" };
            let mut all = vec![("type", kind), ("id", id), ("pseudo", pseudo)];
            all.extend(more);
            let made = add(self, parent, name::input, &all);
            if is_slider {
                add_track(self, made);
            }
            if matches!(id, "play" | "full" | "more") {
                let pseudo = "-internal-media-controls-button-hover-background";
                let halo = [("class", "halo"), ("pseudo", pseudo)];
                add(self, made, name::div, &halo);
            }
            made
        };
        let play = input(row, "play", "-webkit-media-controls-play-button", &[]);
        add_icon(self, play, "play");
        let current = add(
            self,
            row,
            name::div,
            &[
                ("id", "current"),
                ("aria-hidden", "true"),
                ("pseudo", "-webkit-media-controls-current-time-display"),
            ],
        );
        let total = add(
            self,
            row,
            name::div,
            &[
                ("id", "total"),
                ("aria-hidden", "true"),
                ("pseudo", "-webkit-media-controls-time-remaining-display"),
            ],
        );
        let timeline_pseudo = "-webkit-media-controls-timeline";
        let timeline_more = [("step", "any"), ("min", "0"), ("aria-label", &scrubber)];
        let early = is_audio.then(|| input(row, "timeline", timeline_pseudo, &timeline_more));
        let pseudo = "-internal-media-controls-button-spacer";
        add(
            self,
            row,
            name::div,
            &[("id", "spacer"), ("pseudo", pseudo)],
        );
        let pseudo = "-webkit-media-controls-volume-control-container";
        let volume = add(
            self,
            row,
            name::div,
            &[("id", "volume"), ("pseudo", pseudo)],
        );
        let pseudo = "-webkit-media-controls-volume-control-hover-background";
        let more = [("id", "volume-halo"), ("pseudo", pseudo)];
        let halo = add(self, volume, name::div, &more);
        let slider = input(
            volume,
            "slider",
            "-webkit-media-controls-volume-slider",
            &[
                ("step", "any"),
                ("max", "1"),
                ("aria-valuemax", "100"),
                ("aria-valuemin", "0"),
                ("aria-label", "volume"),
            ],
        );
        let mute = input(volume, "mute", "-webkit-media-controls-mute-button", &[]);
        add_icon(self, mute, "loud");
        let full = input(row, "full", "-webkit-media-controls-fullscreen-button", &[]);
        add_icon(self, full, "full");
        let more = input(
            row,
            "more",
            "-internal-media-controls-overflow-button",
            &[
                ("aria-label", "show more media controls"),
                ("title", "more options"),
                ("aria-haspopup", "menu"),
            ],
        );
        add_icon(self, more, "more");
        let timeline = match early {
            Some(early) => early,
            None => input(panel, "timeline", timeline_pseudo, &timeline_more),
        };
        parts.extend([
            ("play", play),
            ("current", current),
            ("total", total),
            ("volume", volume),
            ("volume-halo", halo),
            ("slider", slider),
            ("mute", mute),
            ("full", full),
            ("more", more),
            ("timeline", timeline),
        ]);
        Controls {
            parts,
            size: Cell::new(None),
            track: Cell::new(0.0),
            seen: Cell::new(Glide::at(1.0)),
            open: Cell::new(Glide::at(0.0)),
            until: Cell::new(None),
            was_playing: Cell::new(false),
            was_focused: Cell::new(false),
            was_over: Cell::new(false),
            was_seeking: Cell::new(false),
            position: Cell::new(None),
            focus: Cell::new(None),
            click: Cell::new(0),
            is_stirring: Cell::new(false),
            is_halted: Cell::new(false),
        }
    }

    /// Notes how large new controls will most likely be, so that the first
    /// layout is mostly right.
    fn guess_size(&self, node: NodeRef, own: &Controls) {
        let style = self.style_of(node);
        let side = |property: Property, usual: f64| match style.get(property).resolve(-1.0) {
            Some(size) if size > 0.0 => size,
            _ => usual,
        };
        let is_audio = node.is_html(name::audio);
        let width = side(Property::WIDTH, 300.0);
        let height = side(Property::HEIGHT, if is_audio { 54.0 } else { 150.0 });
        own.size.set(Some((width, height)));
        if !is_audio {
            let padding = if width > 1440.0 { 64.0 } else { 32.0 };
            own.track.set((width - padding).max(0.0));
        }
    }

    /// Makes the controls of a media element look as its state is now, and adds
    /// or removes them as it wants. Returns whether anything changed.
    pub fn refresh_controls(&self, node: NodeRef) -> bool {
        let media = self.media(node);
        let wants = self.has_controls(node) && crate::node::is_connected(node);
        let known = media.controls.borrow().clone();
        let controls = match (known, wants) {
            (None, false) => return false,
            (Some(own), false) => {
                self.close_menu_of(node);
                let root = own.part("controls");
                root.detach();
                node.touch();
                media.controls.take();
                return true;
            }
            (Some(own), true) => own,
            (None, true) => {
                let made = Rc::new(self.build_controls(node));
                self.guess_size(node, &made);
                *media.controls.borrow_mut() = Some(made.clone());
                made
            }
        };
        self.follow_sight(node, &media, &controls);
        self.show_state(node, &media, &controls)
    }

    /// Follows a change of the state of a media element.
    pub fn media_looks_changed(&self, node: NodeRef) {
        if self.media(node).controls.borrow().is_some() {
            self.refresh_controls(node);
        }
    }

    /// Decides whether the controls are shown.
    fn follow_sight(&self, node: NodeRef, media: &Media, own: &Controls) {
        let is_playing = !media.paused.get() && !is_ended(node, media);
        let is_running = is_playing && media.ready.get() >= HAVE_FUTURE_DATA;
        let focused = crate::document::info(node.owner()).and_then(|info| info.focused.get());
        let is_focused = focused == Some(node);
        let is_over = crate::input::is_hovered(self, node);
        let is_busy = self.is_over_bars(own)
            || self
                .players()
                .hold
                .slider
                .get()
                .is_some_and(|held| held.0 == node)
            || self
                .players()
                .hold
                .menu
                .get()
                .is_some_and(|held| held.0 == node);
        let is_audio = node.is_html(name::audio);
        let was_playing = own.was_playing.replace(is_running);
        let was_focused = own.was_focused.replace(is_focused);
        let was_over = own.was_over.replace(is_over);
        let is_seeking = media.seeking.get();
        let was_seeking = own.was_seeking.replace(is_seeking);
        let is_sought = is_seeking && !was_seeking;
        if was_over && !is_over {
            own.until.set(None);
        }
        let is_timed_out = own.until.get().is_some_and(|until| clock::now() >= until);
        if is_timed_out {
            own.until.set(None);
        }
        let is_left = !is_over && was_over
            || is_running && !was_playing
            || is_sought
            || was_focused && !is_focused
            || is_over && own.until.get().is_none() && !is_focused;
        if is_sought {
            own.seen.set(Glide::at(1.0));
        }
        let seen = own.seen.get();
        let is_kept = is_busy || own.until.get().is_some() || is_focused && !was_focused;
        let to = if is_audio || !is_playing || is_kept {
            1.0
        } else if is_timed_out || is_left && !is_focused {
            0.0
        } else {
            seen.to
        };
        own.seen.set(match to {
            1.0 => Glide::at(1.0),
            _ => seen.toward(to, VANISH),
        });
        let is_open = self.is_over_part(own.part("volume"))
            || own.focus.get() == Some(own.part("slider")) && is_focused
            || self
                .players()
                .hold
                .slider
                .get()
                .is_some_and(|held| held.1 == own.part("slider"));
        let is_open = is_open && !has(own.part("mute"), name::disabled);
        own.open
            .set(own.open.get().toward(f64::from(u8::from(is_open)), OPEN));
        if own.seen.get().is_moving(VANISH) || own.open.get().is_moving(OPEN) {
            self.stir(node, own);
        }
    }

    /// Looks at controls that move again soon.
    fn stir(&self, node: NodeRef, own: &Controls) {
        if own.is_stirring.replace(true) {
            return;
        }
        self.queue_timer(STEP, 0, vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if let Some(own) = web.controls_of(node) {
                own.is_stirring.set(false);
                web.refresh_controls(node);
            }
        });
    }

    /// Reports whether the mouse is over a part of controls.
    fn is_over_part(&self, part: NodeRef) -> bool {
        crate::input::is_hovered(self, part)
    }

    /// Reports whether the mouse is over buttons or the timeline.
    fn is_over_bars(&self, own: &Controls) -> bool {
        let row = own.parts.iter().find(|part| part.0 == "row");
        self.is_over_part(own.part("timeline")) || row.is_some_and(|row| self.is_over_part(row.1))
    }

    /// Writes the state of a media element into its controls. Returns whether
    /// anything changed.
    fn show_state(&self, node: NodeRef, media: &Media, own: &Controls) -> bool {
        let part = |id: &str| own.part(id);
        let is_audio = node.is_html(name::audio);
        let ready = media.ready.get();
        let network = media.network.get();
        let has_source = network != EMPTY && network != NO_SOURCE && media.code.get() == 0;
        let is_known = has_source && ready > HAVE_NOTHING;
        let is_playing = !media.paused.get();
        let length = media.length();
        let is_large = own.size.get().is_some_and(|size| size.0 > 1440.0);
        let state = match (has_source, is_known, is_playing) {
            (false, ..) => "state-no-source",
            (_, false, true) => "state-loading-metadata-playing",
            (_, false, false) if network == LOADING => "state-loading-metadata-paused",
            (_, false, false) => "state-no-metadata",
            (.., false) => "state-stopped",
            _ if ready < HAVE_FUTURE_DATA => "state-buffering",
            _ => "state-playing",
        };
        let mut classes = match (is_audio, is_large) {
            (true, _) => "audio".to_owned(),
            (false, true) => "video sizing-large".to_owned(),
            (false, false) => "video sizing-small".to_owned(),
        };
        let phase = if is_known {
            "phase-ready"
        } else {
            "phase-pre-ready"
        };
        let has_poster =
            attribute(node, Atom::new("poster")).is_some_and(|poster| !poster.is_empty());
        for word in [phase, state] {
            classes.push(' ');
            classes.push_str(word);
        }
        if !is_audio && !is_known && !has_poster {
            classes.push_str(" use-default-poster");
        }
        let mut changed = put(part("controls"), "class", Some(&classes));

        let has_sound = is_known
            && match media.reel() {
                Some(reel) => reel.open().has(Side::Sound),
                None => true,
            };
        let is_allowed = !has_word(node, "controlslist", "nofullscreen");
        let can_fill = is_known && is_allowed;
        let speeds = !has_word(node, "controlslist", "noplaybackrate");
        let has_menu = speeds
            || self.can_inset(node)
            || self.can_download(node, media)
            || !self.choices(node).is_empty();
        let total = format!("/ {}", write_time(length));
        let shows_total = is_audio || is_known && length.is_finite();
        let room = own.size.get().map_or(Room::default(), |size| {
            let wide = time_width(&total);
            match is_audio {
                true => audio_room(size.0, wide, has_menu, is_known),
                false => video_room(size, shows_total.then_some(wide), has_menu, is_allowed),
            }
        });
        let is_filling = self.fullscreen_in(node.owner()) == Some(node);
        let shows_menu =
            has_menu || !room.play || !room.volume || !is_audio && is_allowed && !room.full;
        for (id, is_shown) in [
            ("play", room.play),
            ("current", room.current),
            ("total", room.total && shows_total),
            ("mute", room.volume),
            ("full", room.full && !is_audio),
            ("more", shows_menu),
        ] {
            changed |= put(part(id), "style", hidden_unless(is_shown));
        }

        let (label, shown) = match is_playing {
            true => ("pause", "pause"),
            false => ("play", "play"),
        };
        changed |= put(part("play"), "aria-label", Some(label));
        changed |= set_icon(part("play"), shown);
        let loudness = f64::from(media.loudness());
        let is_quiet = loudness == 0.0;
        let label = if is_quiet { "un-mute" } else { "mute" };
        changed |= put(part("mute"), "aria-label", Some(label));
        changed |= put(part("mute"), "class", is_quiet.then_some("muted"));
        changed |= set_icon(part("mute"), if is_quiet { "muted" } else { "loud" });
        let (label, shown) = match is_filling {
            true => ("exit full screen", "small"),
            false => ("enter full screen", "full"),
        };
        changed |= put(part("full"), "aria-label", Some(label));
        changed |= set_icon(part("full"), shown);
        for (id, is_free) in [
            ("play", has_source),
            ("mute", has_sound),
            ("full", can_fill),
            ("more", has_source || is_audio),
            ("timeline", is_known),
        ] {
            changed |= put(part(id), "disabled", (!is_free).then_some(""));
        }

        let at = self.shown_position(node, media, own);
        let now = write_time(at);
        changed |= write(self, part("current"), &now);
        changed |= write(self, part("total"), &total);
        changed |= self.show_timeline(media, own, at);
        changed |= self.show_volume(own, loudness, room.volume && has_sound);
        changed |= self.show_sight(own, room.timeline);
        changed
    }

    /// Returns the position the controls show, which follows playback only from
    /// time to time.
    fn shown_position(&self, node: NodeRef, media: &Media, own: &Controls) -> f64 {
        let is_playing = media.since.get().is_some() && !is_ended(node, media);
        let is_fresh = |(when, _): &(Instant, f64)| {
            is_playing && clock::since(*when).as_secs_f64() < FOLLOW && !media.seeking.get()
        };
        if let Some((_, at)) = own.position.get().filter(is_fresh) {
            return at;
        }
        let at = match media.ready.get() {
            HAVE_NOTHING => 0.0,
            _ => media.now(),
        };
        own.position.set(Some((clock::now(), at)));
        at
    }

    /// Shows a position on the timeline and how far the file is there.
    fn show_timeline(&self, media: &Media, own: &Controls, at: f64) -> bool {
        let timeline = own.part("timeline");
        let length = media.length();
        let is_known = length.is_finite() && length > 0.0;
        let share = |time: f64| match is_known {
            true => (time / length).clamp(0.0, 1.0),
            false => 0.0,
        };
        let supply = media.supply.borrow();
        let bytes = supply.as_ref().and_then(|own| own.length.get());
        let there = media.reel().filter(|_| is_known);
        let there = there.map(|reel| reel.open().buffered(bytes).seconds());
        let around = |part: &&(f64, f64)| part.0 <= at + 0.05 && at <= part.1 + 0.05;
        let full = there
            .unwrap_or_default()
            .iter()
            .find(around)
            .map(|part| part.1);
        let max = match media.ready.get() {
            HAVE_NOTHING => "NaN".to_owned(),
            _ => format!("{length}"),
        };
        let what = [
            ("max", max),
            ("value", format!("{at}")),
            (
                "aria-valuetext",
                format!("elapsed time: {}", write_time(at)),
            ),
            (
                "aria-description",
                format!("total time: {}", write_time(length)),
            ),
        ];
        let mut changed = false;
        for (local, value) in what {
            changed |= put(timeline, local, Some(&value));
        }
        changed
            | show_share(
                timeline,
                share(at),
                full.map_or(0.0, share),
                own.track.get(),
            )
    }

    /// Shows how loud it is, and as much of the slider as is open.
    fn show_volume(&self, own: &Controls, loudness: f64, is_shown: bool) -> bool {
        let slider = own.part("slider");
        let open = own.open.get().now(OPEN);
        let base = match own.size.get() {
            _ if own.parts.iter().all(|part| part.0 != "row") => 32.0,
            Some((width, _)) if width > 1440.0 => 64.0,
            _ => 48.0,
        };
        let whole = if base == 32.0 { 100.0 } else { base + 68.0 };
        let halo_open = match base as u32 {
            32 => 100.0,
            64 => 124.0,
            _ => 112.0,
        };
        let (halo_base, halo_seen) = match base as u32 {
            32 => (36.0, 0.06),
            64 => (44.0, 0.71),
            _ => (36.0, 0.71),
        };
        let volume = own.part("volume");
        let is_there = attribute(own.part("mute"), name::style).is_none();
        let style = match is_there {
            true if open > 0.0 => {
                Some(format!("min-width: {:.2}px;", base + (whole - base) * open))
            }
            true => None,
            false => Some("display: none;".to_owned()),
        };
        let mut changed = put(volume, "style", style.as_deref());
        changed |= put(volume, "class", (open == 0.0).then_some("closed"));
        let halo = (open > 0.0).then(|| {
            format!(
                "width: {:.2}px; opacity: {:.3};",
                halo_base + (halo_open - halo_base) * open,
                halo_seen * open
            )
        });
        changed |= put(own.part("volume-halo"), "style", halo.as_deref());
        let style = match (is_shown, open > 0.0) {
            (false, _) => Some("display: none;".to_owned()),
            (true, true) => Some(format!("width: {:.2}px;", SLIDER * open)),
            (true, false) => None,
        };
        changed |= put(slider, "style", style.as_deref());
        changed |= put(slider, "class", (open == 0.0).then_some("closed"));
        changed |= put(slider, "value", Some(&format!("{loudness}")));
        let shown = format!("{}", (loudness * 100.0).round());
        changed |= put(slider, "aria-valuenow", Some(&shown));
        changed | show_share(slider, loudness, 1.0, SLIDER)
    }

    /// Shows as much of the controls as is seen now.
    fn show_sight(&self, own: &Controls, has_timeline: bool) -> bool {
        let seen = own.seen.get();
        let style = |length: f64| {
            let now = seen.now(length);
            (now < 1.0).then(|| format!("opacity: {now:.3};"))
        };
        let panel = style(VANISH).map(|mut own| {
            if seen.to == 0.0 {
                own.push_str(" pointer-events: none;");
            }
            own
        });
        let mut changed = put(own.part("panel"), "style", panel.as_deref());
        let inner = style(VANISH_PARTS);
        if let Some((_, row)) = own.parts.iter().find(|part| part.0 == "row") {
            changed |= put(*row, "style", inner.as_deref());
        }
        let timeline = match has_timeline {
            true => inner,
            false => Some("display: none;".to_owned()),
        };
        changed | put(own.part("timeline"), "style", timeline.as_deref())
    }

    /// Fits the controls into the room they were given. Returns whether
    /// anything changed.
    pub(super) fn fit_controls(&self, node: NodeRef, view: &View) -> bool {
        let Some(own) = self.controls_of(node) else {
            return self.refresh_controls(node);
        };
        if let Some(number) = view.first_spot(node) {
            let zoom = view.style(number).zoom;
            let size = view.spot(number).fragment.content_box().size;
            let size = (size.width.to_f64() / zoom, size.height.to_f64() / zoom);
            own.size.set(Some(size));
        }
        let track = own.part("timeline").first();
        if let Some(number) = track.and_then(|track| view.first_spot(track)) {
            let zoom = view.style(number).zoom;
            let width = view.spot(number).fragment.size.width.to_f64();
            own.track.set(width / zoom);
        }
        self.refresh_controls(node)
    }
}

impl Web {
    /// Shows controls that are hidden because the mouse comes to them. Returns
    /// whether there were some, so that other parts are at its place now.
    pub fn wake_controls(&self, spots: &[Spot]) -> bool {
        let Some(spot) = spots.last().filter(|spot| spot.inner.is_some()) else {
            return false;
        };
        let hidden = self.controls_of(spot.node).filter(|own| !own.is_seen());
        if let Some(own) = &hidden {
            self.keep_controls(spot.node, own);
        }
        hidden.is_some()
    }

    /// Returns the part of controls at a place, and their media element.
    fn control_at(&self, spot: &Spot) -> Option<(NodeRef, NodeRef)> {
        let inner = spot.inner?;
        Some((spot.node, control_around(inner)?))
    }

    /// Does what a mouse did to controls. Returns whether the page is told
    /// nothing about it.
    pub fn use_controls(&self, spot: &Spot, act: Act, button: i32) -> bool {
        let hold = &self.players().hold;
        match act {
            Act::Move => {
                if let Some((host, slider)) = hold.slider.get() {
                    self.slide_control(host, slider, spot);
                } else if spot.inner.is_some()
                    && let Some(own) = self.controls_of(spot.node)
                {
                    self.keep_controls(spot.node, &own);
                }
                false
            }
            Act::Press => self.press_control(spot, button),
            Act::Release => {
                if button != 0 {
                    return self.control_at(spot).is_some();
                }
                if let Some((host, _)) = hold.slider.take() {
                    self.end_slide(host);
                    return true;
                }
                let Some((host, part)) = hold.button.take() else {
                    return false;
                };
                crate::info::bump();
                if self.control_at(spot) == Some((host, part)) {
                    self.use_part(host, part);
                }
                true
            }
        }
    }

    /// Reports whether a slider of controls is being moved, and in which media
    /// element.
    pub fn slid_media(&self) -> Option<NodeRef> {
        self.players().hold.slider.get().map(|held| held.0)
    }

    /// Shows controls for some time because the mouse moved.
    fn keep_controls(&self, node: NodeRef, own: &Controls) {
        let is_first = own.until.replace(Some(clock::now() + STAY)).is_none();
        if is_first {
            self.watch_stay(node, STAY);
        }
        self.refresh_controls(node);
    }

    /// Looks at controls again once they may vanish.
    fn watch_stay(&self, node: NodeRef, wait: Duration) {
        self.queue_timer(wait, 0, vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            let Some(until) = web.controls_of(node).and_then(|own| own.until.get()) else {
                return;
            };
            let now = clock::now();
            if now < until {
                return web.watch_stay(node, until - now);
            }
            web.refresh_controls(node);
        });
    }

    /// Presses what is at a place in controls. Returns whether there is
    /// something.
    fn press_control(&self, spot: &Spot, button: i32) -> bool {
        let hold = &self.players().hold;
        let found = self.control_at(spot);
        if let Some((host, menu)) = hold.menu.get() {
            let is_in = spot
                .inner
                .is_some_and(|inner| crate::node::contains_with_shadows(menu, inner));
            let is_button = found.is_some_and(|(own, part)| own == host && id_of(part) == "more");
            if !is_in && !is_button {
                self.close_menu_of(host);
            }
        }
        let Some((host, part)) = found else {
            return false;
        };
        if button != 0 || has(part, name::disabled) {
            return true;
        }
        self.activate();
        self.roots.hand.by_mouse.set(true);
        self.focus(host);
        if let Some(own) = self.controls_of(host) {
            own.focus.set(Some(part));
        }
        crate::info::bump();
        if matches!(id_of(part).as_str(), "timeline" | "slider") {
            hold.slider.set(Some((host, part)));
            if id_of(part) == "timeline" {
                self.halt(host);
            }
            self.slide_control(host, part, spot);
        } else {
            hold.button.set(Some((host, part)));
        }
        true
    }

    /// Stops playback while the position is moved.
    fn halt(&self, node: NodeRef) {
        let media = self.media(node);
        if let Some(own) = self.controls_of(node)
            && !media.paused.get()
        {
            own.is_halted.set(true);
            self.pause_media(node);
        }
    }

    /// Goes on with playback that was stopped to move the position.
    fn end_slide(&self, node: NodeRef) {
        crate::info::bump();
        if self
            .controls_of(node)
            .is_some_and(|own| own.is_halted.replace(false))
        {
            self.play_quietly(node);
        }
        self.media_looks_changed(node);
    }

    /// Moves a slider of controls to where the mouse is.
    fn slide_control(&self, host: NodeRef, slider: NodeRef, spot: &Spot) {
        let Some(track) = slider.first() else { return };
        let Some((_, view)) = self.view_of(host.owner()) else {
            return;
        };
        let Some(number) = view.first_spot(track) else {
            return;
        };
        let zoom = view.style(number).zoom;
        let width = view.spot(number).fragment.size.width.to_f64();
        let (x, _) = crate::boxes::offset_in(self, track, spot.x, spot.y);
        let thumb = THUMB * zoom;
        let share = ((x - thumb / 2.0) / (width - thumb).max(1.0)).clamp(0.0, 1.0);
        if id_of(slider) == "slider" {
            self.turn_volume(host, share);
        } else {
            self.jump(host, share * self.media(host).length());
        }
    }

    /// Tells a page that the user moved a slider of controls.
    fn tell_slide(&self, host: NodeRef) {
        event::fire_at(self, host, "input", flag::BUBBLES | flag::COMPOSED);
    }

    /// Changes the volume for the user.
    fn turn_volume(&self, node: NodeRef, volume: f64) {
        let media = self.media(node);
        let volume = volume.clamp(0.0, 1.0);
        if (f64::from(media.loudness()) - volume).abs() < 1e-6 {
            return;
        }
        self.tell_slide(node);
        media.volume.set(volume);
        media.muted.set(volume == 0.0);
        media.is_muted_chosen.set(true);
        self.tune_media(node);
        self.media_event(node, "volumechange");
    }

    /// Moves the position for the user.
    fn jump(&self, node: NodeRef, to: f64) {
        let media = self.media(node);
        let length = media.length();
        if !length.is_finite() || media.ready.get() == HAVE_NOTHING {
            return;
        }
        let to = to.clamp(0.0, length);
        if (to - media.now()).abs() < 1e-6 {
            return;
        }
        self.tell_slide(node);
        self.seek_media(node, to);
    }

    /// Plays for the user; nobody hears of it if that fails.
    fn play_quietly(&self, node: NodeRef) {
        self.in_realm(self.realm_for(node), || {
            crate::streams::mark_handled(self.play_media(node));
        });
    }

    /// Plays or pauses for the user.
    fn toggle_media(&self, node: NodeRef) {
        let media = self.media(node);
        if media.paused.get() || is_ended(node, &media) {
            self.play_quietly(node);
        } else {
            self.pause_media(node);
        }
        self.media_looks_changed(node);
    }

    /// Fills the screen with a video, or stops that.
    fn toggle_fullscreen(&self, node: NodeRef) {
        if self.fullscreen_in(node.owner()) == Some(node) {
            self.leave_fullscreen(node.owner());
        } else {
            self.enter_fullscreen(node);
        }
    }

    /// Turns the sound on or off for the user.
    fn toggle_sound(&self, node: NodeRef) {
        let media = self.media(node);
        let was_quiet = media.loudness() == 0.0;
        media.muted.set(!was_quiet);
        media.is_muted_chosen.set(true);
        if was_quiet && media.volume.get() == 0.0 {
            media.volume.set(1.0);
        }
        self.tune_media(node);
        self.media_event(node, "volumechange");
    }

    /// Does what a click on a media element itself does, if the page did not
    /// stop it: plays or pauses a video, or fills the screen at the second one.
    pub fn click_media(&self, node: NodeRef) {
        let Some(own) = self.controls_of(node) else {
            return;
        };
        if node.is_html(name::audio) || has(own.part("play"), name::disabled) {
            return;
        }
        let waiting = own.click.take();
        if waiting != 0 {
            self.stop_timer(waiting);
            if !has(own.part("full"), name::disabled) {
                self.toggle_fullscreen(node);
            }
            return;
        }
        let number = self.queue_timer(SECOND_CLICK, 0, vec![node.erase()], |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if let Some(own) = web.controls_of(node) {
                own.click.set(0);
                web.toggle_media(node);
            }
        });
        own.click.set(number);
    }

    /// Does what a button or an item of a menu is for.
    fn use_part(&self, host: NodeRef, part: NodeRef) {
        let id = id_of(part);
        let is_item = !part.is_html(name::input);
        match id.as_str() {
            "more" => return self.toggle_menu(host),
            "item-speed" | "item-captions" => return self.open_choices(host, &id),
            "header" => {
                self.close_menu_of(host);
                return self.toggle_menu(host);
            }
            _ => {
                if is_item {
                    self.close_menu_of(host);
                }
            }
        }
        match id.as_str() {
            "play" | "item-play" => self.toggle_media(host),
            "mute" | "item-mute" => self.toggle_sound(host),
            "full" | "item-full" => self.toggle_fullscreen(host),
            "item-inset" => self.toggle_inset(host),
            "item-download" => self.save_media(host),
            other => {
                if let Some(at) = other.strip_prefix("speed-") {
                    let speed = at.parse::<usize>().ok().and_then(|at| SPEEDS.get(at));
                    if let Some((_, rate)) = speed {
                        self.set_speed(host, *rate);
                    }
                } else if let Some(at) = other.strip_prefix("track-") {
                    self.choose_captions(host, at.parse::<usize>().ok());
                }
            }
        }
        self.media_looks_changed(host);
    }

    /// Does what a key does to the media element that has the focus. Returns
    /// whether it did something, which pages cannot stop.
    pub fn key_controls(&self, node: NodeRef, key: &str) -> bool {
        let Some(own) = self.controls_of(node) else {
            return false;
        };
        if key == "Escape" && self.close_menu_of(node) {
            return true;
        }
        let media = self.media(node);
        let length = media.length();
        let step = length / 100.0;
        let on_slider = own.focus.get() == Some(own.part("slider"));
        let turn = |sign: f64| {
            for _ in 0..LOUDER {
                self.turn_volume(node, media.volume.get() + sign / 100.0);
            }
        };
        match key {
            "ArrowRight" if on_slider => turn(1.0),
            "ArrowLeft" if on_slider => turn(-1.0),
            "ArrowRight" => self.jump(node, media.now() + step),
            "ArrowLeft" => self.jump(node, media.now() - step),
            "ArrowUp" => turn(1.0),
            "ArrowDown" => turn(-1.0),
            "Home" => self.jump(node, 0.0),
            "End" => self.jump(node, length),
            _ => return false,
        }
        true
    }

    /// Does what the space bar and the key for new lines do to the media
    /// element that has the focus: they use the part keys go to, or play.
    /// Returns whether they did something.
    pub fn press_controls(&self, node: NodeRef) -> bool {
        let Some(own) = self.controls_of(node) else {
            return false;
        };
        let part = own.focus.get().filter(|part| {
            !matches!(id_of(*part).as_str(), "timeline" | "slider") && !has(*part, name::disabled)
        });
        match part {
            Some(part) => self.use_part(node, part),
            None if has(own.part("play"), name::disabled) => return false,
            None => self.toggle_media(node),
        }
        true
    }

    /// Moves the focus on in the controls of the media element that has it.
    /// Returns whether there was another part.
    pub fn step_controls(&self, node: NodeRef, forward: bool) -> bool {
        let Some(own) = self.controls_of(node) else {
            return false;
        };
        let stops = own.stops();
        let at = own
            .focus
            .get()
            .and_then(|part| stops.iter().position(|stop| *stop == part));
        let next = match (at, forward) {
            (None, true) => stops.first().copied(),
            (Some(at), true) => stops.get(at + 1).copied(),
            (Some(0), false) => {
                own.focus.set(None);
                crate::info::bump();
                return true;
            }
            (Some(at), false) => stops.get(at - 1).copied(),
            (None, false) => None,
        };
        if next.is_none() {
            return false;
        }
        own.focus.set(next);
        crate::info::bump();
        true
    }

    /// Forgets to which part of controls keys go, as the focus came or went.
    /// `is_last` is set if it came from behind.
    pub fn reset_controls_focus(&self, node: NodeRef, is_last: bool) {
        if let Some(own) = self.controls_of(node) {
            let last = own.stops().last().copied();
            own.focus.set(last.filter(|_| is_last));
        }
    }

    /// Reports whether keys go to a part of the controls of an element, so that
    /// pages hear nothing of them.
    pub fn keeps_keys(&self, node: NodeRef) -> bool {
        self.controls_of(node)
            .is_some_and(|own| own.focus.get().is_some())
    }

    /// Reports whether a part of controls has the focus with its element.
    pub fn is_focused_part(&self, part: NodeRef) -> bool {
        let Some(host) = part.browsers_host() else {
            return false;
        };
        let focused = crate::document::info(host.owner()).and_then(|info| info.focused.get());
        focused == Some(host)
            && self
                .controls_of(host)
                .is_some_and(|own| own.focus.get() == Some(part))
    }

    /// Reports whether a part of controls is pressed.
    pub fn is_pressed_part(&self, part: NodeRef) -> bool {
        let hold = &self.players().hold;
        let held = [hold.slider.get(), hold.button.get()];
        held.into_iter().flatten().any(|held| held.1 == part)
    }
}

impl Web {
    /// Returns the menu of controls that is open.
    pub fn open_menu(&self) -> Option<NodeRef> {
        self.players().hold.menu.get().map(|held| held.1)
    }

    /// Closes the menu of a media element. Returns whether one was open.
    fn close_menu_of(&self, host: NodeRef) -> bool {
        let hold = &self.players().hold;
        let Some((_, menu)) = hold.menu.get().filter(|held| held.0 == host) else {
            return false;
        };
        hold.menu.set(None);
        menu.detach();
        host.touch();
        if let Some(own) = self.controls_of(host) {
            own.focus.set(None);
        }
        true
    }

    /// Reports whether a video can be shown in a small window.
    fn can_inset(&self, node: NodeRef) -> bool {
        node.is_html(name::video) && !has(node, Atom::new("disablepictureinpicture"))
    }

    /// Reports whether what is played can be stored.
    fn can_download(&self, node: NodeRef, media: &Media) -> bool {
        let is_file = media.url.borrow().starts_with("http");
        is_file
            && media.link.borrow().is_none()
            && !media.is_show()
            && media.length().is_finite()
            && !has_word(node, "controlslist", "nodownload")
    }

    /// Stores what is played.
    fn save_media(&self, node: NodeRef) {
        let address = self.media(node).url.borrow().clone();
        let from = self.global_for(node.owner());
        if let (Some(from), Some(url)) = (from, self.resolve_url(node.owner(), &address)) {
            let request = self.request_for(from, url, false);
            self.save_link(from, request, String::new());
        }
    }

    /// Changes how fast is played for the user.
    fn set_speed(&self, node: NodeRef, rate: f64) {
        let media = self.media(node);
        media.default_rate.set(rate);
        if media.rate.get() != rate {
            media.stop_clock();
            media.rate.set(rate);
            self.restart_clock(node);
            self.media_event(node, "ratechange");
        }
    }

    /// Returns the tracks of captions a media element has.
    fn choices(&self, node: NodeRef) -> Vec<js::object::Obj> {
        if node.is_html(name::audio) {
            return Vec::new();
        }
        let all = self.tracks_of(node).into_iter();
        all.filter(|object| texttrack::is_caption(track(object)))
            .collect()
    }

    /// Shows one track of captions for the user, or none.
    fn choose_captions(&self, node: NodeRef, wanted: Option<usize>) {
        for (at, object) in self.choices(node).into_iter().enumerate() {
            let is_on = Some(at) == wanted;
            if is_on {
                self.set_track_mode(object, SHOWING);
            } else if track(&object).mode.get() == SHOWING {
                self.set_track_mode(object, 0);
            }
        }
    }

    /// Makes a menu beside the button of a media element that opens it.
    fn make_menu(&self, host: NodeRef, own: &Controls, pseudo: &str, label: &str) -> NodeRef {
        let button = own.part("more");
        let device = self.device_for(self.global_for(host.owner()));
        let rect = self.view_of(host.owner()).and_then(|(scene, view)| {
            let rects = crate::boxes::element_rects(&scene, &view, button);
            rects.first().copied()
        });
        let [x, y, width, height] = rect.unwrap_or_default();
        let style = format!(
            "bottom: {}px !important; right: {}px !important;",
            (device.height - y - height + 4.0).round(),
            (device.width - x - width + 4.0).round()
        );
        let mut all = vec![
            ("class", "menu"),
            ("tabindex", "0"),
            ("role", "menu"),
            ("pseudo", pseudo),
            ("style", &style),
        ];
        if !label.is_empty() {
            all.push(("aria-label", label));
        }
        let menu = add(self, own.part("controls"), name::div, &all);
        self.players().hold.menu.set(Some((host, menu)));
        menu
    }

    /// Opens the menu of a media element, or closes it.
    fn toggle_menu(&self, host: NodeRef) {
        if self.close_menu_of(host) {
            return self.media_looks_changed(host);
        }
        let Some(own) = self.controls_of(host) else {
            return;
        };
        let media = self.media(host);
        let is_gone = |id: &str| has(own.part(id), name::style);
        let is_playing = !media.paused.get();
        let is_quiet = media.loudness() == 0.0;
        let is_filling = self.fullscreen_in(host.owner()) == Some(host);
        let shown = |id: &str| if is_gone(id) { Some(()) } else { None };
        let tracks = self.choices(host);
        let chosen = tracks
            .iter()
            .find(|object| track(object).mode.get() == SHOWING);
        let chosen = chosen.map_or("Off".to_owned(), |object| {
            texttrack::label_of(track(object))
        });
        let speed = SPEEDS.iter().find(|own| own.1 == media.rate.get());
        let speed = speed
            .filter(|own| own.1 != 1.0)
            .map(|own| own.0.to_owned())
            .unwrap_or_default();
        let is_video = host.is_html(name::video);
        let fills = is_video && !has_word(host, "controlslist", "nofullscreen");
        let speeds = !has_word(host, "controlslist", "noplaybackrate");
        let is_inset = self.roots.inset.is_showing(host);
        let items = [
            (
                shown("play"),
                "item-play",
                if is_playing { "pause" } else { "play" },
                if is_playing { "Pause" } else { "Play" },
                String::new(),
            ),
            (
                shown("full").filter(|()| fills),
                "item-full",
                if is_filling { "small" } else { "full" },
                if is_filling {
                    "Exit full screen"
                } else {
                    "Full screen"
                },
                String::new(),
            ),
            (
                self.can_download(host, &media).then_some(()),
                "item-download",
                "download",
                "Download",
                String::new(),
            ),
            (
                shown("mute"),
                "item-mute",
                if is_quiet { "muted" } else { "loud" },
                if is_quiet { "Unmute" } else { "Mute" },
                String::new(),
            ),
            (
                (!tracks.is_empty()).then_some(()),
                "item-captions",
                "captions",
                "Captions",
                chosen,
            ),
            (
                speeds.then_some(()),
                "item-speed",
                "speed",
                "Playback speed",
                speed,
            ),
            (
                self.can_inset(host).then_some(()),
                "item-inset",
                "inset",
                if is_inset {
                    "Exit picture-in-picture"
                } else {
                    "Picture-in-picture"
                },
                String::new(),
            ),
        ];
        let pseudo = "-internal-media-controls-overflow-menu-list";
        let menu = self.make_menu(host, &own, pseudo, "");
        let mut first = None;
        for (_, id, shown, label, more) in items.into_iter().filter(|item| item.0.is_some()) {
            let item = self.add_item(menu, id, "-internal-media-controls-overflow-menu-list-item");
            put(item, "aria-label", Some(label));
            let hidden = [
                ("type", "button"),
                ("tabindex", "-1"),
                ("aria-hidden", "true"),
            ];
            let button = add(self, item, name::input, &hidden);
            add_icon(self, button, shown);
            let text = add(self, item, name::div, &[("aria-hidden", "true")]);
            write(self, add(self, text, name::span, &[]), label);
            if !more.is_empty() {
                put(text, "class", Some("with-subtitle"));
                let more_text = add(self, text, name::span, &[("class", "subtitle")]);
                write(self, more_text, &more);
            }
            first.get_or_insert(item);
        }
        own.focus.set(first);
        crate::info::bump();
    }

    /// Adds an item to a menu.
    fn add_item(&self, menu: NodeRef, id: &str, pseudo: &str) -> NodeRef {
        let all = [
            ("class", "item"),
            ("id", id),
            ("pseudo", pseudo),
            ("role", "menuitem"),
            ("tabindex", "0"),
        ];
        add(self, menu, name::label, &all)
    }

    /// Opens the menu with the speeds or the tracks of captions.
    fn open_choices(&self, host: NodeRef, id: &str) {
        self.close_menu_of(host);
        let Some(own) = self.controls_of(host) else {
            return;
        };
        let is_speed = id == "item-speed";
        let kind = if is_speed {
            "playback-speed"
        } else {
            "text-track"
        };
        let pseudo = format!("-internal-media-controls-{kind}-list");
        let menu = self.make_menu(host, &own, &pseudo, "Options");
        let header = self.add_item(menu, "header", &format!("{pseudo}-header"));
        put(header, "class", Some("item choice header"));
        add_icon(self, header, "back");
        write(self, add(self, header, name::span, &[]), "Options");
        let choices: Vec<(String, String, bool)> = match is_speed {
            true => {
                let rate = self.media(host).rate.get();
                let named = SPEEDS.iter().enumerate();
                named
                    .map(|(at, own)| (format!("speed-{at}"), own.0.to_owned(), own.1 == rate))
                    .collect()
            }
            false => {
                let tracks = self.choices(host);
                let is_on = |object: &js::object::Obj| track(object).mode.get() == SHOWING;
                let off = !tracks.iter().any(is_on);
                let named = tracks.iter().enumerate().map(|(at, object)| {
                    let label = texttrack::label_of(track(object));
                    (format!("track-{at}"), label, is_on(object))
                });
                std::iter::once(("track-off".to_owned(), "Off".to_owned(), off))
                    .chain(named)
                    .collect()
            }
        };
        let mut chosen = None;
        for (at, (id, label, is_on)) in choices.iter().enumerate() {
            let item = self.add_item(menu, id, &format!("{pseudo}-item"));
            put(item, "class", Some("item choice"));
            put(item, "role", Some("menuitemcheckbox"));
            put(
                item,
                "aria-checked",
                Some(if *is_on { "true" } else { "false" }),
            );
            write(self, add(self, item, name::span, &[]), label);
            let hidden = [
                ("type", "button"),
                ("tabindex", "-1"),
                ("aria-hidden", "true"),
            ];
            let mark = add(self, item, name::input, &hidden);
            if *is_on {
                add_icon(self, mark, "check");
                chosen = Some((at, item));
            }
        }
        if let Some((at, item)) = chosen {
            own.focus.set(Some(item));
            let scroll = 48.0 * (at as f64 + 1.0) - 101.0;
            self.info(menu).scroll.set((0.0, scroll.max(0.0)));
        }
        crate::info::bump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts of controls appear at the widths they do in Chrome.
    #[test]
    fn parts_need_room() {
        let shown = |width: f64, total: &str| audio_room(width, time_width(total), true, true);
        assert!(!shown(126.0, "/ 12:34").volume && shown(127.0, "/ 12:34").volume);
        assert!(!shown(142.0, "/ 12:34").current && shown(143.0, "/ 12:34").current);
        assert!(!shown(186.0, "/ 12:34").total && shown(187.0, "/ 12:34").total);
        assert!(!shown(197.0, "/ 2:01:40").total && shown(198.0, "/ 2:01:40").total);
        let video =
            |width: f64| video_room((width, 150.0), Some(time_width("/ 12:34")), true, true);
        assert!(!video(288.0).total && video(289.0).total);
        assert!(!video(121.0).play && video(122.0).play);
    }
}
