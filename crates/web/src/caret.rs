//! Where a caret can be, and where it goes from there.

use crate::node::{is_text, length_of, unit_count};
use crate::range::Point;
use crate::tree::byte_at;
use crate::web::Web;
use css::{Property, Word};
use dom::{NodeRef, Tree, name};

/// How far a caret goes in one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// To the next letter.
    Letter,
    /// To the edge of a word.
    Word,
    /// To the next line.
    Line,
    /// To the end of the line.
    Edge,
    /// To the end of the paragraph.
    Block,
    /// To the end of everything.
    All,
}

/// Returns where a letter or word ends that starts at a unit of a text, or
/// starts that ends there.
pub fn step_in(text: &str, from: u32, forward: bool, unit: Unit) -> u32 {
    let at = byte_at(text, from);
    let to = match unit {
        Unit::Letter => {
            let mut edges = vec![0];
            unicode::segment::graphemes(text, |edge| edges.push(edge));
            edges.push(text.len());
            if forward {
                edges.into_iter().find(|edge| *edge > at)
            } else {
                edges.into_iter().rfind(|edge| *edge < at)
            }
        }
        Unit::Word => Some(word_edge(text, at, forward)),
        Unit::Edge | Unit::Block | Unit::Line => {
            if forward {
                text[at..].find('\n').map(|end| at + end)
            } else {
                Some(text[..at].rfind('\n').map_or(0, |start| start + 1))
            }
        }
        Unit::All => None,
    };
    let to = to.unwrap_or(if forward { text.len() } else { 0 });
    unit_count(&text[..to])
}

/// Returns the end of the word after a byte, or the start of the one before it.
fn word_edge(text: &str, at: usize, forward: bool) -> usize {
    let mut edges = vec![0];
    unicode::segment::words(text, |edge| edges.push(edge));
    edges.push(text.len());
    let is_word = |from: usize, to: usize| text[from..to].chars().any(|c| c.is_alphanumeric());
    let mut parts = edges.windows(2).map(|pair| (pair[0], pair[1]));
    if forward {
        let next = parts.find(|(from, to)| *to > at && is_word(*from, *to));
        next.map_or(text.len(), |(_, to)| to)
    } else {
        let before = parts.rfind(|(from, to)| *from < at && is_word(*from, *to));
        before.map_or(0, |(from, _)| from)
    }
}

/// Returns the units where the word around a unit of a text starts and ends.
pub fn word_around(text: &str, at: u32) -> (u32, u32) {
    let at = byte_at(text, at);
    let mut edges = vec![0];
    unicode::segment::words(text, |edge| edges.push(edge));
    edges.push(text.len());
    let start = edges.iter().rfind(|edge| **edge <= at).copied();
    let start = start.filter(|start| *start < text.len());
    let start = start.unwrap_or_else(|| edges[edges.len().saturating_sub(2)]);
    let end = edges.iter().find(|edge| **edge > start).copied();
    let end = end.unwrap_or(text.len());
    (unit_count(&text[..start]), unit_count(&text[..end]))
}

/// Returns the element that can be edited around a node, the outermost one.
pub fn host_of(node: NodeRef) -> Option<NodeRef> {
    let document = node.owner();
    if crate::document::info(document).is_some_and(|info| info.is_editable.get()) {
        return crate::document::body_of(document);
    }
    let mut found = None;
    for around in std::iter::once(node).chain(node.ancestors()) {
        let Some(element) = around.as_element() else {
            continue;
        };
        match element.attribute(name::contenteditable) {
            Some(value) if value.eq_ignore_ascii_case("false") => break,
            Some(_) => found = Some(around),
            None => {}
        }
    }
    found
}

/// Returns the block around a node.
pub fn block_of(web: &Web, node: NodeRef) -> NodeRef {
    let mut around = std::iter::once(node).chain(node.ancestors());
    let found = around.find(|node| node.as_element().is_some() && is_block(web, *node));
    found.unwrap_or(node)
}

/// Reports whether an element starts a line of its own.
pub fn is_block(web: &Web, node: NodeRef) -> bool {
    if node.as_element().is_none() {
        return false;
    }
    let Some((scene, _)) = web.view_of(node.owner()) else {
        return false;
    };
    use layout::tree::Page;
    let display = scene.style(node).word(Property::DISPLAY);
    !matches!(
        display,
        Word::INLINE | Word::CONTENTS | Word::NONE | Word::INLINE_BLOCK | Word::INLINE_FLEX
    )
}

/// Returns the texts a caret can be in within a node, in order.
fn texts_in(web: &Web, top: NodeRef) -> Vec<NodeRef> {
    let Some((_, view)) = web.view_of(top.owner()) else {
        return Vec::new();
    };
    let is_shown =
        |node: &NodeRef| is_text(*node) && !view.text_rects(*node, 0, u32::MAX / 2).is_empty();
    let inside = std::iter::once(top).chain(top.descendants());
    inside.filter(is_shown).collect()
}

/// Returns the characters of a text.
fn data_of(node: NodeRef) -> String {
    node.as_text()
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// Returns the place in a text that stands for a place between nodes.
fn settle(texts: &[NodeRef], from: Point, forward: bool) -> Option<Point> {
    if is_text(from.0) {
        return Some(from);
    }
    let is_after =
        |node: &&NodeRef| crate::range::compare((**node, 0), from) == std::cmp::Ordering::Greater;
    if let Some(next) = texts.iter().find(is_after)
        && (forward || texts.first() == Some(next))
    {
        return Some((*next, 0));
    }
    let before = texts.iter().rfind(|node| !is_after(node))?;
    Some((*before, length_of(*before)))
}

/// Returns where a caret gets with one step.
pub fn step(web: &Web, from: Point, forward: bool, unit: Unit) -> Point {
    let document = from.0.owner();
    let top = host_of(from.0).or_else(|| crate::document::body_of(document));
    let Some(top) = top else { return from };
    let texts = texts_in(web, top);
    let last = |forward: bool| match (texts.first(), texts.last()) {
        (Some(_), Some(last)) if forward => (*last, length_of(*last)),
        (Some(first), _) => (*first, 0),
        _ => from,
    };
    let Some(own) = settle(&texts, from, forward) else {
        return from;
    };
    match unit {
        Unit::All => last(forward),
        Unit::Line => step_line(web, own, forward).unwrap_or_else(|| last(forward)),
        Unit::Edge => line_edge(web, &texts, own, forward),
        Unit::Block => {
            let block = block_of(web, own.0);
            let mut inside = texts.iter().filter(|node| block.contains(**node));
            let found = if forward {
                inside.next_back().map(|node| (*node, length_of(*node)))
            } else {
                inside.next().map(|node| (*node, 0))
            };
            found.unwrap_or(own)
        }
        Unit::Letter | Unit::Word => {
            let length = length_of(own.0);
            let is_over = if forward { own.1 >= length } else { own.1 == 0 };
            if !is_over {
                return (own.0, step_in(&data_of(own.0), own.1, forward, unit));
            }
            let at = texts.iter().position(|node| *node == own.0);
            let next = at.and_then(|at| {
                let at = if forward { at + 1 } else { at.checked_sub(1)? };
                texts.get(at).copied()
            });
            let Some(next) = next else { return own };
            let is_near = block_of(web, next) == block_of(web, own.0);
            let edge = if forward { 0 } else { length_of(next) };
            if is_near {
                (next, step_in(&data_of(next), edge, forward, unit))
            } else {
                (next, edge)
            }
        }
    }
}

/// Returns the rectangle of a caret in the window: its place and height.
pub fn caret_rect(web: &Web, at: Point) -> Option<[f64; 3]> {
    let (scene, view) = web.view_of(at.0.owner())?;
    let text = at.0.as_text()?;
    let byte = byte_at(&text, at.1) as u32;
    let (number, rect) = view.text_rects(at.0, byte, byte).into_iter().next()?;
    let [x, y, _, height] = view.place(&scene, number).bounds(rect);
    Some([x, y, height])
}

/// Returns the place on the next line right below or above another one.
fn step_line(web: &Web, from: Point, forward: bool) -> Option<Point> {
    let [x, y, height] = caret_rect(web, from)?;
    let top = host_of(from.0).or_else(|| crate::document::body_of(from.0.owner()))?;
    let (scene, view) = web.view_of(from.0.owner())?;
    let around = view.first_spot(top)?;
    for part in 1..8 {
        let away = height * (f64::from(part) * 0.5 + 0.25);
        let line = if forward {
            y + height * 0.5 + away
        } else {
            y + height * 0.5 - away
        };
        let Some((number, byte)) = view.caret_at(&scene, x, line, around) else {
            continue;
        };
        let Some((node, first)) = view.origin_at(number, byte) else {
            continue;
        };
        let unit = unit_count(&data_of(node)[..first as usize]);
        let Some([_, found, _]) = caret_rect(web, (node, unit)) else {
            continue;
        };
        if (forward && found > y + 1.0) || (!forward && found < y - 1.0) {
            return Some((node, unit));
        }
    }
    None
}

/// Returns the start or end of the line a caret is in.
fn line_edge(web: &Web, texts: &[NodeRef], from: Point, forward: bool) -> Point {
    let Some([_, line, height]) = caret_rect(web, from) else {
        return from;
    };
    let block = block_of(web, from.0);
    let mut found = from;
    let own: Vec<NodeRef> = texts
        .iter()
        .copied()
        .filter(|node| block.contains(*node))
        .collect();
    for node in own {
        for at in 0..=length_of(node) {
            let Some([_, y, _]) = caret_rect(web, (node, at)) else {
                continue;
            };
            if (y - line).abs() < height * 0.5 {
                let is_further = crate::range::compare((node, at), found);
                if (is_further == std::cmp::Ordering::Greater) == forward {
                    found = (node, at);
                }
            }
        }
    }
    found
}

/// Returns the place in a text nearest to a point in the window, within a node.
pub fn nearest(web: &Web, top: NodeRef, x: f64, y: f64) -> Option<Point> {
    let (scene, view) = web.view_of(top.owner())?;
    let around = view.first_spot(top)?;
    let (number, byte) = view.caret_at(&scene, x, y, around)?;
    let (node, first) = view.origin_at(number, byte)?;
    Some((node, unit_count(&data_of(node)[..first as usize])))
}

/// Returns the unit of the value of a control nearest to a point in the window.
pub fn nearest_in_control(web: &Web, node: NodeRef, x: f64, y: f64) -> Option<u32> {
    let (scene, view) = web.view_of(node.owner())?;
    let around = view.first_spot(node)?;
    let (number, byte) = view.caret_at(&scene, x, y, around)?;
    let count = view.letters_before(number, byte);
    let value = crate::form::value_of(node);
    let units = value
        .chars()
        .take(count)
        .map(char::len_utf16)
        .sum::<usize>();
    Some(units as u32)
}
