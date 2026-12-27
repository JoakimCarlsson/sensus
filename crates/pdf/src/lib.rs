//! Writes documents as PDF files, with shapes, selectable text in subsets of
//! fonts, gradients, pictures, links and an outline.

mod content;
mod file;
mod font;

use content::{Content, RESOURCES, Shared};
use file::{address, number, text};
use paint::Surface;
use std::fmt::Write as _;

/// Where a link leads.
#[derive(Clone, PartialEq, Debug)]
pub enum Target {
    /// An address.
    Address(String),
    /// A page by its number from 0, and how far down on it in points.
    Place(usize, f32),
}

/// A place of a page that leads elsewhere.
#[derive(Clone, PartialEq, Debug)]
pub struct Link {
    /// Its left, top, right and bottom in points from the top left corner.
    pub area: [f32; 4],
    /// Where it leads.
    pub target: Target,
}

/// A surface that was noted, put onto a page.
#[derive(Debug)]
pub struct Part {
    /// What was drawn.
    pub surface: Surface,
    /// Where its top left corner is, in points from that of the page.
    pub at: (f32, f32),
    /// How many points a pixel of it has.
    pub scale: f32,
}

/// A page.
#[derive(Debug, Default)]
pub struct Page {
    /// Its width in points.
    pub width: f32,
    /// Its height in points.
    pub height: f32,
    /// What is on it, the lowest first.
    pub parts: Vec<Part>,
    /// Its links.
    pub links: Vec<Link>,
}

/// An entry of the outline.
#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    /// How deep it is, from 1.
    pub level: u8,
    /// What it says.
    pub title: String,
    /// The page it leads to, from 0.
    pub page: usize,
    /// How far down on it in points.
    pub top: f32,
}

/// A document.
#[derive(Debug, Default)]
pub struct Document {
    /// Its title.
    pub title: String,
    /// Its pages.
    pub pages: Vec<Page>,
    /// Its outline, in the order of the pages.
    pub marks: Vec<Mark>,
    /// The language it is in, which a file made to be accessible says.
    pub language: Option<String>,
}

/// Returns the bytes of a document as a PDF file.
pub fn write(document: &Document) -> Vec<u8> {
    let mut shared = Shared::default();
    let resources = shared.file.reserve();
    debug_assert_eq!(resources, RESOURCES);
    let tree = shared.file.reserve();
    let ids: Vec<usize> = document
        .pages
        .iter()
        .map(|_| shared.file.reserve())
        .collect();
    for (page, id) in document.pages.iter().zip(&ids) {
        let mut content = String::new();
        for part in &page.parts {
            let own = Content::of(&mut shared, &part.surface);
            content.push_str("q ");
            for value in [
                part.scale,
                0.0,
                0.0,
                -part.scale,
                part.at.0,
                page.height - part.at.1,
            ] {
                let _ = write!(content, "{value:.5} ");
            }
            content.push_str("cm ");
            number(&mut content, 0.0);
            let _ = write!(
                content,
                "0 {} {} re W n\n{own}Q\n",
                part.surface.width, part.surface.height
            );
        }
        let stream = shared.file.add_packed("", content.as_bytes());
        let mut annotations = String::new();
        for link in &page.links {
            let [left, top, right, bottom] = link.area;
            let target = match &link.target {
                Target::Address(to) => format!("/A << /S /URI /URI {} >>", address(to)),
                Target::Place(number, down) => {
                    match (ids.get(*number), document.pages.get(*number)) {
                        (Some(id), Some(own)) => {
                            format!("/Dest [{id} 0 R /XYZ 0 {} 0]", own.height - down)
                        }
                        _ => continue,
                    }
                }
            };
            let annotation = shared.file.add(format!(
                "<< /Type /Annot /Subtype /Link /Border [0 0 0] /Rect [{left} {} {right} {}] {target} >>",
                page.height - bottom,
                page.height - top
            ));
            let _ = write!(annotations, "{annotation} 0 R ");
        }
        shared.file.set(
            *id,
            format!(
                "<< /Type /Page /Parent {tree} 0 R /MediaBox [0 0 {} {}] \
                 /Group << /S /Transparency /CS /DeviceRGB >> /Resources {RESOURCES} 0 R \
                 /Contents {stream} 0 R /Annots [{annotations}] >>",
                page.width, page.height
            ),
        );
    }
    let kids: String = ids.iter().map(|id| format!("{id} 0 R ")).collect();
    shared.file.set(
        tree,
        format!("<< /Type /Pages /Count {} /Kids [{kids}] >>", ids.len()),
    );
    let outline = outline(&mut shared, document, &ids);
    let subsets = std::mem::take(&mut shared.fonts.subsets);
    for (tag, subset) in subsets.iter().enumerate() {
        subset.write(&mut shared.file, tag);
    }
    shared.fonts.subsets = subsets;
    let all = shared.resources();
    shared.file.set(RESOURCES, all);
    let outline = outline.map_or_else(String::new, |id| {
        format!(" /Outlines {id} 0 R /PageMode /UseOutlines")
    });
    let language = document
        .language
        .as_deref()
        .map_or_else(String::new, |language| {
            format!(
                " /Lang {} /ViewerPreferences << /DisplayDocTitle true >>",
                text(language)
            )
        });
    let root = shared.file.add(format!(
        "<< /Type /Catalog /Pages {tree} 0 R{outline}{language} >>"
    ));
    let info = shared.file.add(format!(
        "<< /Title {} /Producer (sensus) >>",
        text(&document.title)
    ));
    shared.file.finish(root, info)
}

/// Writes the outline and returns its number, if there is one.
fn outline(shared: &mut Shared, document: &Document, pages: &[usize]) -> Option<usize> {
    let marks = &document.marks;
    if marks.is_empty() {
        return None;
    }
    let root = shared.file.reserve();
    let ids: Vec<usize> = marks.iter().map(|_| shared.file.reserve()).collect();
    let mut parents = vec![None; marks.len()];
    let mut open: Vec<usize> = Vec::new();
    for (at, mark) in marks.iter().enumerate() {
        while open
            .last()
            .is_some_and(|last| marks[*last].level >= mark.level)
        {
            open.pop();
        }
        parents[at] = open.last().copied();
        open.push(at);
    }
    let children = |parent: Option<usize>| {
        let own = parents.iter().enumerate();
        own.filter(move |(_, own)| **own == parent)
            .map(|(at, _)| at)
            .collect::<Vec<usize>>()
    };
    let links = |own: &[usize]| match (own.first(), own.last()) {
        (Some(first), Some(last)) => format!(
            " /First {} 0 R /Last {} 0 R /Count {}",
            ids[*first],
            ids[*last],
            own.len()
        ),
        _ => String::new(),
    };
    for (at, mark) in marks.iter().enumerate() {
        let beside = children(parents[at]);
        let place = beside.iter().position(|own| *own == at).unwrap_or(0);
        let parent = parents[at].map_or(root, |own| ids[own]);
        let mut entry = format!("<< /Title {} /Parent {parent} 0 R", text(&mark.title));
        if let Some(before) = place.checked_sub(1) {
            let _ = write!(entry, " /Prev {} 0 R", ids[beside[before]]);
        }
        if let Some(after) = beside.get(place + 1) {
            let _ = write!(entry, " /Next {} 0 R", ids[*after]);
        }
        entry.push_str(&links(&children(Some(at))));
        if let (Some(page), Some(own)) = (pages.get(mark.page), document.pages.get(mark.page)) {
            let _ = write!(
                entry,
                " /Dest [{page} 0 R /XYZ 0 {} 0]",
                own.height - mark.top
            );
        }
        entry.push_str(" >>");
        shared.file.set(ids[at], entry);
    }
    shared.file.set(
        root,
        format!("<< /Type /Outlines{} >>", links(&children(None))),
    );
    Some(root)
}

#[cfg(test)]
mod tests;
