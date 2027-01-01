//! Using what was found out about boxes when a page is laid out again.

use crate::engine::{Engine, Known};
use crate::tree::{BoxId, Kind, LayoutBox, Source, Tree};
use css::media::Device;
use css::{Property, Word};
use dom::{FastSet, NodeRef};

/// What the boxes of a page depend on apart from themselves.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Basis {
    /// What the page is shown on.
    device: Device,
    /// How often the fonts changed.
    fonts: u64,
    /// Whether any box asks for its first or last lines to be trimmed.
    trims_text: bool,
    /// Whether the page is shown as old browsers did.
    is_quirky: bool,
}

/// What a layout found out about boxes, for the next one.
pub struct Findings {
    /// What it depends on.
    basis: Basis,
    /// What is known, by box.
    known: Vec<Known>,
}

/// Reports whether two boxes show the same text. Nodes that are `edited` do not.
fn has_same_text(own: &Source, other: &Source, edited: &FastSet<NodeRef>) -> bool {
    match (own, other) {
        (Source::Node(own), Source::Node(other)) => own == other && !edited.contains(own),
        (Source::Own(own), Source::Own(other)) => own == other,
        (Source::Part(own, start, end), Source::Part(other, from, to)) => {
            own == other && start == from && end == to && !edited.contains(own)
        }
        _ => false,
    }
}

/// Reports whether two boxes are of the same kind.
fn has_same_kind(own: &Kind, other: &Kind, edited: &FastSet<NodeRef>) -> bool {
    match (own, other) {
        (Kind::Text(own), Kind::Text(other)) => has_same_text(own, other, edited),
        (Kind::Rows(own), Kind::Rows(other)) => own == other,
        (Kind::Replaced(own), Kind::Replaced(other)) | (Kind::Shapes(own), Kind::Shapes(other)) => {
            own == other
        }
        _ => std::mem::discriminant(own) == std::mem::discriminant(other),
    }
}

/// Reports whether two boxes are laid out the same way as far as they decide
/// about that themselves.
fn is_same(own: &LayoutBox, other: &LayoutBox, edited: &FastSet<NodeRef>) -> bool {
    let has_same_line = match (&own.first_line, &other.first_line) {
        (Some(own), Some(other)) => own.is_same(other),
        (None, None) => true,
        _ => false,
    };
    let shares_lines = own.is_table_part() || matches!(own.kind, Kind::Table | Kind::Cell);
    own.flags == other.flags
        && own.parent == other.parent
        && own.node == other.node
        && own.pseudo == other.pseudo
        && own.marker == other.marker
        && own.control == other.control
        && has_same_line
        && has_same_kind(&own.kind, &other.kind, edited)
        && match shares_lines {
            true => own.style.is_same(&other.style),
            false => own.style.is_laid_out_like(&other.style),
        }
}

/// Returns for each box whether all that was found out about it still holds: it
/// has the same number, and it, all that is in it and the boxes around it are
/// as they were.
fn unchanged(before: &Tree, now: &Tree, edited: &FastSet<NodeRef>) -> Vec<bool> {
    let count = now.boxes.len();
    let same: Vec<bool> = now
        .boxes
        .iter()
        .zip(&before.boxes)
        .map(|(own, other)| is_same(own, other, edited))
        .chain(std::iter::repeat(false))
        .take(count)
        .collect();
    let inner = |id: BoxId| now[id].children.iter().copied().chain(now[id].marker);
    let mut order = vec![BoxId::VIEW];
    let mut is_seen = vec![false; count];
    is_seen[0] = true;
    let mut at = 0;
    while let Some(id) = order.get(at).copied() {
        at += 1;
        for child in inner(id) {
            if !std::mem::replace(&mut is_seen[child.0 as usize], true) {
                order.push(child);
            }
        }
    }
    let mut is_whole = same.clone();
    for id in order.iter().rev() {
        let place = id.0 as usize;
        is_whole[place] = same[place]
            && now[*id].children == before[*id].children
            && inner(*id).all(|child| is_whole[child.0 as usize]);
    }
    let mut is_around = vec![false; count];
    for id in &order {
        let place = id.0 as usize;
        let own = &now[*id];
        let is_shared = matches!(own.kind, Kind::Table)
            && own.style.word(Property::BORDER_COLLAPSE) == Word::COLLAPSE;
        is_around[place] = same[place]
            && (*id == BoxId::VIEW || is_around[own.parent.0 as usize])
            && (!is_shared || is_whole[place]);
    }
    let whole = is_whole.iter().zip(&is_around).zip(&is_seen);
    whole
        .map(|((whole, around), seen)| *whole && *around && *seen)
        .collect()
}

impl Engine<'_> {
    /// Returns what the boxes depend on apart from themselves.
    fn basis(&self) -> Basis {
        Basis {
            device: self.device,
            fonts: self.book.version(),
            trims_text: self.trims_text,
            is_quirky: self.tree.is_quirky,
        }
    }

    /// Takes over what an earlier layout of the page with other boxes found out,
    /// for those that did not change. `edited` has the texts that did.
    pub fn take_over(&self, before: &Tree, findings: Findings, edited: &FastSet<NodeRef>) {
        if findings.basis != self.basis() {
            return;
        }
        let holds = unchanged(before, self.tree, edited);
        let mut known = self.known.borrow_mut();
        let all = known.iter_mut().zip(findings.known).zip(holds);
        for ((own, other), _) in all.filter(|(_, holds)| *holds) {
            *own = other;
        }
    }

    /// Returns what was found out about the boxes, unless that depends on more
    /// than what is compared when it is taken over.
    pub fn findings(self) -> Option<Findings> {
        let is_plain = !self.is_fleeting.get()
            && self.lent.borrow().is_empty()
            && self.areas.borrow().is_empty()
            && self.chosen.borrow().is_empty();
        let basis = self.basis();
        is_plain.then(|| Findings {
            basis,
            known: self.known.into_inner(),
        })
    }
}
