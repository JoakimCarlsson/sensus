//! The cues of text tracks over a video: elements of the browser in the video,
//! placed the way Chrome does it. A cue without a line goes to the lowest free
//! one, and all lines are above the controls while those are seen.

use super::controls::{add, put, tree_in};
use super::{HAVE_NOTHING, Media};
use crate::texttrack::{self, SHOWING, cue, track};
use crate::vtt::{self, Cue};
use crate::web::Web;
use css::sheet::Sheet;
use dom::{Atom, NodeRef, Tree, name};
use gc::{Marker, Trace};
use js::object::Obj;
use layout::View;
use layout::fragment::Shape;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The room the controls take at the bottom of a video, and that of large ones.
const BARS: (f64, f64) = (72.0, 88.0);
/// How often a cue is moved by a line before it stays where it is.
const MOST_MOVES: usize = 1000;

/// A cue that is drawn.
struct Drawn {
    /// The `VTTCue`.
    object: Obj,
    /// What it said when it was drawn.
    own: Cue,
    /// The element that is placed.
    display: NodeRef,
    /// The element with the text, which has the dark box behind it.
    text: NodeRef,
    /// Whether it has times in it.
    is_timed: bool,
}

/// The cues that are drawn over a video.
pub struct Captions {
    /// The element that holds them.
    root: NodeRef,
    /// The cues in the order they are placed.
    drawn: RefCell<Vec<Drawn>>,
    /// The size of the video when it was laid out last.
    size: Cell<(f64, f64)>,
}

unsafe impl Trace for Captions {
    fn trace(&self, marker: &mut Marker) {
        self.root.trace(marker);
        for own in &*self.drawn.borrow() {
            own.object.trace(marker);
            own.display.trace(marker);
            own.text.trace(marker);
        }
    }
}

/// Where a cue goes along its lines, in percent, and how wide it is.
struct Span {
    /// Where it starts.
    at: f64,
    /// Its size.
    size: f64,
}

/// Returns where a cue goes along its lines.
fn span_of(own: &Cue) -> Span {
    let position = own.position.filter(|_| !own.is_position_odd);
    let position = position.unwrap_or(match own.align.as_str() {
        "start" | "left" => 0.0,
        "end" | "right" => 100.0,
        _ => 50.0,
    });
    let most = match own.align.as_str() {
        "start" | "left" => 100.0 - position,
        "end" | "right" => position,
        _ => 2.0 * position.min(100.0 - position),
    };
    let size = own.size.min(most);
    let at = match own.align.as_str() {
        "start" | "left" => position,
        "end" | "right" => position - size,
        _ => position - size / 2.0,
    };
    Span { at, size }
}

/// Returns the line of a cue: a number of lines, or a percentage if the second
/// value is not set.
fn line_of(own: &Cue) -> (f64, bool) {
    match own.line {
        Some(line) if !own.is_line_odd => (line, own.snap_to_lines),
        _ if own.snap_to_lines || own.is_line_odd => (-1.0, true),
        _ => (100.0, false),
    }
}

/// Returns the style of a cue whose place on a line is not known yet.
fn style_of(own: &Cue) -> String {
    let Span { at, size } = span_of(own);
    let (line, snaps) = line_of(own);
    let line = if snaps { 0.0 } else { line };
    let align = match own.align.as_str() {
        "start" | "left" => "left",
        "end" | "right" => "right",
        _ => "center",
    };
    let is_vertical = !own.vertical.is_empty();
    let (left, top) = if is_vertical { (line, at) } else { (at, line) };
    let mut style = match own.vertical.as_str() {
        "" => format!("width: {size}%; "),
        "rl" => format!("writing-mode: vertical-rl; height: {size}%; "),
        _ => format!("writing-mode: vertical-lr; height: {size}%; "),
    };
    style.push_str(&format!("text-align: {align}; "));
    if snaps {
        let place = if is_vertical { "top" } else { "left" };
        style.push_str(&format!("{place}: {at}%; "));
    } else {
        style.push_str(&format!(
            "left: {left}%; top: {top}%; transform: translate(-{left}%, -{top}%); \
             white-space: pre; "
        ));
    }
    style
}

/// A part of the video across the lines, where cues are.
#[derive(Clone, Copy)]
struct Taken {
    /// Left, top, right and bottom.
    sides: [f64; 4],
}

impl Taken {
    /// Reports whether two parts share something.
    fn meets(&self, other: &Taken) -> bool {
        let (one, other) = (self.sides, other.sides);
        one[0] < other[2] && other[0] < one[2] && one[1] < other[3] && other[1] < one[3]
    }
}

/// Finds the first place across the lines for a cue that is on a line. `step`
/// is the size of a line, `size` that of the cue and `room` that of the video,
/// all across the lines. Whether a place is free tells `is_free`. Lines are
/// counted from the other side for `is_flipped`. Returns nothing if there is no
/// room left.
fn place_on_line(
    line: f64,
    step: f64,
    size: f64,
    room: f64,
    is_flipped: bool,
    is_free: impl Fn(f64) -> bool,
) -> Option<f64> {
    let step = step.max(1.0);
    let from_end = |line: f64| room + line * step;
    let start = |line: f64| match (line < 0.0, is_flipped) {
        (false, false) => line * step,
        (true, false) => from_end(line),
        (false, true) => room - line * step - size,
        (true, true) => -line * step - size,
    };
    let first = start(line);
    let fits = |at: f64| at >= -0.5 && at + size <= room + 0.5;
    let toward_start = (line < 0.0) != is_flipped;
    for toward_start in [toward_start, !toward_start] {
        let by = if toward_start { -step } else { step };
        let mut at = first;
        for _ in 0..MOST_MOVES {
            if fits(at) && is_free(at) {
                return Some(at);
            }
            let is_over = if toward_start {
                at < 0.0
            } else {
                at + size > room
            };
            if is_over {
                break;
            }
            at += by;
        }
    }
    None
}

/// Returns a place across the lines as Chrome writes it: in percent of the
/// video, in steps of the smallest length.
fn share_of(across: f64, full: f64) -> f64 {
    (across / full.max(1.0) * 100.0 * 64.0).floor() / 64.0
}

impl Web {
    /// Returns the cues of a video that are to be drawn now, in the order they
    /// are placed.
    fn wanted_cues(&self, node: NodeRef, media: &Media) -> Vec<Obj> {
        if !node.is_html(name::video) || media.ready.get() == HAVE_NOTHING {
            return Vec::new();
        }
        let has_any = !media.element_tracks.borrow().is_empty();
        if !has_any && media.own_tracks.borrow().is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        for object in self.tracks_of(node) {
            let own = track(&object);
            if own.mode.get() == SHOWING && texttrack::is_caption(own) {
                found.extend(own.active.borrow().iter().copied());
            }
        }
        found
    }

    /// Draws the cues a video shows now, or takes them away. Returns whether
    /// anything changed.
    pub(super) fn refresh_captions(&self, node: NodeRef) -> bool {
        let media = self.media(node);
        let wanted = self.wanted_cues(node, &media);
        let known = media.captions.borrow().clone();
        let Some(captions) = known else {
            if wanted.is_empty() {
                return false;
            }
            let tree = tree_in(self, node);
            let pseudo = ("pseudo", "-webkit-media-text-track-container");
            let root = add(self, tree, name::div, &[("id", "cues"), pseudo]);
            root.detach();
            tree.insert(root, tree.first());
            let made = Captions {
                root,
                drawn: RefCell::default(),
                size: Cell::new((0.0, 0.0)),
            };
            *media.captions.borrow_mut() = Some(Rc::new(made));
            node.touch();
            self.refresh_captions(node);
            return true;
        };
        if wanted.is_empty() {
            captions.root.detach();
            media.captions.take();
            node.touch();
            return true;
        }
        let is_same = {
            let drawn = captions.drawn.borrow();
            drawn.len() == wanted.len()
                && drawn.iter().zip(&wanted).all(|(own, object)| {
                    own.object == *object && own.own == *cue(object).own.borrow()
                })
        };
        if !is_same {
            for old in captions.drawn.take() {
                old.display.detach();
            }
            let made = wanted
                .iter()
                .map(|object| self.draw_cue(&captions, *object));
            let made = made.collect();
            *captions.drawn.borrow_mut() = made;
            let has_sheets = |object: &Obj| !sheets_for(object).is_empty();
            if wanted.iter().any(has_sheets) {
                self.sheets_changed(node.owner());
            }
        }
        let mut changed = !is_same;
        for own in captions.drawn.borrow().iter().filter(|own| own.is_timed) {
            changed |= mark_times(own.text, media.now());
        }
        changed
    }

    /// Makes the elements of a cue.
    fn draw_cue(&self, captions: &Captions, object: Obj) -> Drawn {
        let own = cue(&object).own.borrow().clone();
        let style = style_of(&own);
        let display = add(
            self,
            captions.root,
            name::div,
            &[
                ("class", "cue"),
                ("pseudo", "-webkit-media-text-track-display"),
                ("style", &style),
            ],
        );
        let text = add(
            self,
            display,
            name::div,
            &[("class", "box"), ("pseudo", "cue")],
        );
        self.fill_cue(text, &own.text);
        Drawn {
            object,
            display,
            text,
            is_timed: !vtt::times_in(&own.text).is_empty(),
            own,
        }
    }

    /// Places the cues of a video by their sizes. Returns whether anything
    /// changed.
    pub(super) fn fit_captions(&self, node: NodeRef, view: &View) -> bool {
        let mut changed = self.refresh_captions(node);
        let Some(captions) = self.media(node).captions.borrow().clone() else {
            return changed;
        };
        let Some(number) = view.first_spot(node) else {
            return changed;
        };
        let zoom = view.style(number).zoom;
        let size = view.spot(number).fragment.content_box().size;
        let (width, height) = (size.width.to_f64() / zoom, size.height.to_f64() / zoom);
        captions.size.set((width, height));
        let font = format!("font-size: {}px;", width.min(height) * 0.05);
        changed |= put(captions.root, "style", Some(&font));
        let bars = match self.controls_of(node) {
            Some(own) if own.is_seen() && width > 1440.0 => BARS.1,
            Some(own) if own.is_seen() => BARS.0,
            _ => 0.0,
        };
        let mut taken: Vec<Taken> = Vec::new();
        for own in &*captions.drawn.borrow() {
            let (Some(number), Some(step)) = (
                view.first_spot(own.display),
                line_step(view, own.text, !own.own.vertical.is_empty()),
            ) else {
                continue;
            };
            let fragment = &view.spot(number).fragment;
            let wide = fragment.size.width.to_f64() / zoom;
            let high = fragment.size.height.to_f64() / zoom;
            let is_vertical = !own.own.vertical.is_empty();
            let (line, snaps) = line_of(&own.own);
            let Span { at, .. } = span_of(&own.own);
            let mut style = style_of(&own.own);
            let place = if snaps {
                let room = if is_vertical { width } else { height - bars };
                let along = at / 100.0 * if is_vertical { height } else { width };
                let part = |across: f64| {
                    let (left, top) = match is_vertical {
                        true => (across, along),
                        false => (along, across),
                    };
                    Taken {
                        sides: [left, top, left + wide, top + high],
                    }
                };
                let below = Taken {
                    sides: [0.0, height - bars, width, height],
                };
                let is_free = |across: f64| {
                    let part = part(across);
                    let mut all = taken.iter().chain((bars > 0.0).then_some(&below));
                    all.all(|other| !other.meets(&part))
                };
                let size = if is_vertical { wide } else { high };
                let is_flipped = own.own.vertical == "rl";
                let full = if is_vertical { width } else { height };
                let across = place_on_line(line, step / zoom, size, room, is_flipped, is_free);
                let across = across.unwrap_or(full + 1.0);
                let side = if is_vertical { "left" } else { "top" };
                style.push_str(&format!("{side}: {}%; ", share_of(across, full)));
                part(across)
            } else {
                let (left, top) = if is_vertical { (line, at) } else { (at, line) };
                let left = left / 100.0 * (width - wide);
                let top = top / 100.0 * (height - high);
                Taken {
                    sides: [left, top, left + wide, top + high],
                }
            };
            taken.push(place);
            changed |= put(own.display, "style", Some(&style));
        }
        changed
    }

    /// Returns the style sheets in the files of cues that videos of a document
    /// draw, each with the element of the cue it is for.
    pub fn caption_sheets(&self, document: NodeRef) -> Vec<(NodeRef, Vec<Rc<Sheet>>)> {
        let mut found = Vec::new();
        for node in self.players_in(document) {
            let captions = self.media(node).captions.borrow().clone();
            let Some(captions) = captions else { continue };
            for own in &*captions.drawn.borrow() {
                let sheets = sheets_for(&own.object);
                if !sheets.is_empty() {
                    found.push((own.display, sheets));
                }
            }
        }
        found
    }
}

/// Returns the style sheets in the file a cue is from.
fn sheets_for(object: &Obj) -> Vec<Rc<Sheet>> {
    let source = cue(object).track.get();
    source.map_or_else(Vec::new, |own| track(&own).sheets.borrow().clone())
}

/// Returns how large the first line of a cue is across lines, with its box.
fn line_step(view: &View, text: NodeRef, is_vertical: bool) -> Option<f64> {
    let id = view.box_of(text)?;
    let mut parts = view.spots_of(id).map(|number| &view.spot(number).fragment);
    let first = parts.find(|part| matches!(part.shape, Shape::Inline(..)))?;
    let size = if is_vertical {
        first.size.width
    } else {
        first.size.height
    };
    Some(size.to_f64())
}

/// Marks the parts of a cue whose time is over or not there yet. Returns
/// whether anything changed.
fn mark_times(text: NodeRef, now: f64) -> bool {
    let mut changed = false;
    let mut when = "past";
    for node in text.descendants() {
        if node.as_element().is_some() {
            changed |= put(node, "when", Some(when));
        } else if node.as_text().is_none()
            && let Some(own) = node.as_character()
            && let Some(time) = vtt::read_time(&own.data())
        {
            when = if time > now { "future" } else { "past" };
        }
    }
    changed
}

/// Reports whether a part of a cue is before or after the time of playback.
pub fn is_when(node: NodeRef, wanted: &str) -> bool {
    let own = node.as_element().and_then(|own| {
        let when = own.attribute(Atom::new("when"))?;
        Some(*when == *wanted)
    });
    own.unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cues go to the lowest free line, up from there, and nowhere if there is
    /// no room.
    #[test]
    fn cues_find_a_line() {
        let place =
            |taken: f64| place_on_line(-1.0, 24.0, 21.0, 360.0, false, |at| at + 21.0 <= taken);
        assert_eq!(place(360.0), Some(336.0));
        assert_eq!(place(336.0), Some(312.0));
        assert_eq!(place(0.0), None);
        assert_eq!(
            place_on_line(0.0, 24.0, 21.0, 360.0, true, |_| true),
            Some(339.0)
        );
    }
}
