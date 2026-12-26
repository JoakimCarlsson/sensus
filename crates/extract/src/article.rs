//! Finding the main content of a page.

use crate::look::{Styles, attribute, for_children};
use dom::{FastMap, NodeRef, name};

/// The least letters of prose that make a main part.
const LEAST: f64 = 140.0;

/// What is below an element.
#[derive(Clone, Copy, Default)]
struct Weight {
    /// Letters of prose outside of links, in paragraphs and the like.
    prose: f64,
    /// All letters.
    letters: f64,
    /// Letters in links.
    linked: f64,
}

/// Weighs all elements of a page.
struct Scale<'s> {
    /// Knows what is visible.
    styles: &'s dyn Styles,
    /// The weights found.
    weights: FastMap<usize, Weight>,
}

/// Reports whether names in the class or id say that an element is not content.
fn is_aside(node: NodeRef) -> bool {
    let asides = [name::nav, name::aside, name::footer, name::form, name::menu];
    if asides.iter().any(|local| node.is_html(*local)) {
        return true;
    }
    if matches!(
        attribute(node, name::role).as_str(),
        "navigation" | "complementary" | "contentinfo" | "banner" | "search" | "menu" | "dialog"
    ) {
        return true;
    }
    let names = format!(
        "{} {}",
        attribute(node, name::class),
        attribute(node, name::id)
    );
    names
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "nav"
                    | "navbar"
                    | "menu"
                    | "sidebar"
                    | "footer"
                    | "breadcrumb"
                    | "breadcrumbs"
                    | "comments"
                    | "cookie"
                    | "consent"
                    | "advert"
                    | "ads"
                    | "promo"
                    | "related"
                    | "share"
                    | "social"
                    | "newsletter"
                    | "popup"
                    | "banner"
                    | "masthead"
            )
        })
}

/// Reports whether an element is meant to hold the main content.
fn is_main(node: NodeRef) -> bool {
    node.is_html(name::main) || node.is_html(name::article) || attribute(node, name::role) == "main"
}

impl Scale<'_> {
    /// Weighs a node and everything below it.
    fn weigh(&mut self, node: NodeRef, in_prose: bool, in_link: bool) -> Weight {
        if let Some(text) = node.as_text() {
            let letters = text.chars().filter(|c| c.is_alphanumeric()).count() as f64;
            return Weight {
                prose: if in_prose && !in_link { letters } else { 0.0 },
                letters,
                linked: if in_link { letters } else { 0.0 },
            };
        }
        if node.as_element().is_some() && (!self.styles.look(node).is_shown() || is_aside(node)) {
            return Weight::default();
        }
        let prose = [
            name::p,
            name::pre,
            name::blockquote,
            name::li,
            name::td,
            name::dd,
            name::figcaption,
        ];
        let in_prose = in_prose || prose.iter().any(|local| node.is_html(*local));
        let in_link = in_link || node.is_html(name::a);
        let mut weight = Weight::default();
        for_children(node, &mut |child| {
            let part = self.weigh(child, in_prose, in_link);
            weight.prose += part.prose;
            weight.letters += part.letters;
            weight.linked += part.linked;
        });
        self.weights.insert(node.as_ptr() as usize, weight);
        weight
    }

    /// Returns the weight of a node.
    fn of(&self, node: NodeRef) -> Weight {
        let key = node.as_ptr() as usize;
        self.weights.get(&key).copied().unwrap_or_default()
    }
}

/// Returns the element that holds the main content below `root`, or nothing if
/// none stands out.
pub fn main_content(root: NodeRef, styles: &dyn Styles) -> Option<NodeRef> {
    let mut scale = Scale {
        styles,
        weights: FastMap::default(),
    };
    let total = scale.weigh(root, false, false);
    if total.prose < LEAST {
        return marked(root, &scale, total);
    }
    if let Some(found) = marked(root, &scale, total) {
        return Some(found);
    }
    let mut at = root;
    loop {
        let mut best: Option<(NodeRef, f64)> = None;
        for_children(at, &mut |child| {
            let prose = scale.of(child).prose;
            if child.as_element().is_some() && best.is_none_or(|(_, most)| prose > most) {
                best = Some((child, prose));
            }
        });
        let leaf = [
            name::p,
            name::pre,
            name::blockquote,
            name::ul,
            name::ol,
            name::table,
        ];
        match best {
            Some((child, prose))
                if prose >= 0.7 * total.prose
                    && !leaf.iter().any(|local| child.is_html(*local)) =>
            {
                at = child;
            }
            _ => break,
        }
    }
    let weight = scale.of(at);
    let good = at != root && weight.linked < 0.5 * weight.letters;
    good.then_some(at)
}

/// Returns the element that is marked as main and holds most of the text.
fn marked(root: NodeRef, scale: &Scale, total: Weight) -> Option<NodeRef> {
    let mut best: Option<(NodeRef, f64)> = None;
    crate::look::visit(root, &mut |node| {
        if node.as_element().is_none() {
            return true;
        }
        let weight = scale.of(node);
        if is_main(node) && best.is_none_or(|(_, most)| weight.letters > most) {
            best = Some((node, weight.letters));
        }
        weight.letters > 0.0
    });
    best.filter(|(_, letters)| *letters > 0.0 && *letters >= 0.4 * total.letters)
        .map(|(node, _)| node)
}
