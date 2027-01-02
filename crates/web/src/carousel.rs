//! Buttons that scroll, and markers of the places that can be scrolled to.

use crate::boxes::Scroller;
use crate::boxes::{Rect, SCROLL_MARGINS, SCROLL_PADDINGS, grow, limited, limits, sides_of};
use crate::document::{info, root_element};
use crate::scene::Scene;
use crate::web::Web;
use css::cascade::PseudoKey;
use css::{Flow, Property, State, Word};
use dom::{FastMap, Kind, NodeRef};
use layout::tree::{BoxId, flag};
use layout::view::pixels;
use layout::{Extra, View};
use std::cell::RefCell;
use std::cmp::Ordering;

/// How much of what is seen a button scrolls by.
const PAGE: f64 = 0.85;

/// How far places may be apart that count as the same.
const NEAR: f64 = 1.0;

/// How the scroll containers with buttons and markers are laid out and scrolled.
#[derive(Default)]
pub struct Carousel {
    /// How many columns elements have.
    pub columns: FastMap<NodeRef, u32>,
    /// Where markers are from the one of what is seen, by their elements and
    /// pseudo-elements.
    markers: FastMap<(NodeRef, PseudoKey), Ordering>,
    /// Where links are from the one to what is seen.
    links: FastMap<NodeRef, Ordering>,
    /// To which sides elements can be scrolled, clockwise from the top.
    open: FastMap<NodeRef, [bool; 4]>,
    /// The elements whose buttons were asked about.
    asked: RefCell<Vec<NodeRef>>,
}

impl Carousel {
    /// Forgets elements that are gone.
    pub fn forget_dead(&mut self, is_alive: impl Fn(&NodeRef) -> bool) {
        self.columns.retain(|node, _| is_alive(node));
        self.markers.retain(|(node, _), _| is_alive(node));
        self.links.retain(|node, _| is_alive(node));
        self.open.retain(|node, _| is_alive(node));
        self.asked.borrow_mut().retain(is_alive);
    }
}

impl PartialEq for Carousel {
    fn eq(&self, other: &Carousel) -> bool {
        self.columns == other.columns
            && self.markers == other.markers
            && self.links == other.links
            && self.open == other.open
    }
}

/// Something that can be scrolled to: its rectangle in the window.
type Target = Rect;

/// A link to a part of the document.
struct Link {
    /// The link.
    link: NodeRef,
    /// The part.
    target: NodeRef,
    /// The scroll containers around the part, the innermost first.
    around: Vec<u32>,
    /// The rectangle of the part.
    rect: Target,
}

/// Reports whether a state is that of a marker at a place from the one of what
/// is seen.
fn is_at(state: State, place: Option<&Ordering>) -> bool {
    let wanted = match state {
        State::TargetBefore => Ordering::Less,
        State::TargetAfter => Ordering::Greater,
        _ => Ordering::Equal,
    };
    place == Some(&wanted)
}

/// Moves places that are too near to the start or end to be scrolled to, so that
/// each has a part of the way that can be scrolled. `size` is that of what is
/// seen and `range` how far can be scrolled.
fn spread(places: &mut [f64], size: f64, range: f64) {
    if range <= 0.0 {
        return;
    }
    let part = (size / 8.0).min(range / 2.0);
    let least = places.iter().copied().fold(f64::MAX, f64::min);
    let most = places.iter().copied().fold(f64::MIN, f64::max);
    let end = range - part;
    for place in places {
        if *place < part && least < 0.0 {
            *place = (*place - least) / (part - least) * part;
        } else if *place > end && most > range {
            *place = (*place - end) / (most - end) * part + end;
        }
    }
}

/// Returns which of some places is nearest to how far is scrolled, the first if
/// several are.
fn chosen(places: &[f64], now: f64) -> f64 {
    let distance = |own: f64| (own - now).abs();
    let better = |best: f64, own: f64| {
        let is_first = distance(own) == distance(best) && own < best;
        if distance(own) < distance(best) || is_first {
            own
        } else {
            best
        }
    };
    places.iter().copied().reduce(better).unwrap_or(now)
}

/// Returns the flow of what is in a scroll container.
fn flow_of(scene: &Scene, view: &View, number: u32) -> Flow {
    let root = || root_element(scene.document).and_then(|root| view.first_spot(root));
    let styled = match number {
        0 => root().unwrap_or(0),
        _ => number,
    };
    view.style(styled).flow()
}

/// Returns the rectangle of what is seen of a scroll container, in the window.
fn port_of(scene: &Scene, view: &View, number: u32) -> Rect {
    let inner = pixels(&view.spot(number).fragment.padding_box());
    match number {
        0 => inner,
        _ => view.place(scene, number).bounds(inner),
    }
}

/// Returns which of some targets in a scroll container is what is seen once it
/// is scrolled to `ahead`, where it is or where a smooth scroll ends.
fn current(
    scene: &Scene,
    view: &View,
    number: u32,
    targets: &[Target],
    ahead: (f64, f64),
) -> usize {
    let flow = flow_of(scene, view, number);
    let whole = port_of(scene, view, number);
    let paddings = sides_of(view.style(number), &SCROLL_PADDINGS, (whole[2], whole[3]));
    let port = grow(whole, paddings.map(|side| -side));
    let scroll = view.scroll(scene, number);
    let scroll = [scroll.0, scroll.1];
    let ahead = [ahead.0, ahead.1];
    let limits = limits(view, number);
    let mut left: Vec<usize> = (0..targets.len()).collect();
    for part in [0, 2] {
        let side = flow.side(part);
        let axis = usize::from(side % 2 == 0);
        let is_reversed = matches!(side, 1 | 2);
        let (low, high) = limits[axis];
        let along = |scroll: [f64; 2]| match is_reversed {
            true => high - scroll[axis],
            false => scroll[axis] - low,
        };
        let now = along(scroll);
        let mut places: Vec<f64> = left
            .iter()
            .map(|own| {
                let own = targets[*own];
                if is_reversed {
                    now + port[axis] + port[axis + 2] - own[axis] - own[axis + 2]
                } else {
                    now + own[axis] - port[axis]
                }
            })
            .collect();
        spread(&mut places, whole[axis + 2], high - low);
        let best = chosen(&places, along(ahead));
        let mut place = places.iter();
        left.retain(|_| place.next().is_some_and(|own| (own - best).abs() < NEAR));
    }
    left.first().copied().unwrap_or(0)
}

/// Returns the box of what a scroll container was scrolled to because that was
/// asked for, if it was not scrolled since. `ahead` is where it is, or where a
/// smooth scroll ends.
fn aim_of(scene: &Scene, view: &View, number: u32, ahead: (f64, f64)) -> Option<BoxId> {
    let scroller = match number {
        0 => scene.document,
        _ => view.tree[view.spot(number).fragment.id].node?,
    };
    let aims = scene.info().aims.borrow();
    let aim = aims.iter().find(|aim| aim.scroller == scroller)?;
    if aim.scroll != ahead {
        return None;
    }
    view.box_of(aim.target)
}

/// Returns which marker of a scroll container is that of the box it was scrolled
/// to: the last one before or at it, but not one in an earlier column.
fn aimed_marker(
    scene: &Scene,
    view: &View,
    number: u32,
    members: &[(NodeRef, PseudoKey)],
    aim: BoxId,
) -> Option<usize> {
    let place = |id: BoxId| {
        let spot = view.spots_of(id).next()?;
        let size = view.spot(spot).fragment.size;
        let own = [0.0, 0.0, size.width.to_f64(), size.height.to_f64()];
        let own = view.place(scene, spot).bounds(own);
        Some((own[0] + own[2] / 2.0, own[1] + own[3] / 2.0))
    };
    let (x, y) = place(aim)?;
    let holds = |column: Target, (x, y): (f64, f64)| {
        let axis = usize::from(view.style(number).flow().is_vertical);
        let own = [x, y][axis];
        own >= column[axis] && own < column[axis] + column[axis + 2]
    };
    let column = members.iter().position(|(_, key)| match key {
        PseudoKey::ColumnMarker(own) => holds(column_of(scene, view, number, *own), (x, y)),
        _ => false,
    });
    let around = column.and_then(|column| match members[column].1 {
        PseudoKey::ColumnMarker(own) => Some(column_of(scene, view, number, own)),
        _ => None,
    });
    let element = members.iter().rposition(|(node, key)| {
        let is_column = matches!(key, PseudoKey::ColumnMarker(_));
        let own = view.box_of(*node).filter(|own| !is_column && *own <= aim);
        own.is_some_and(|own| match around {
            Some(around) => place(own).is_some_and(|at| holds(around, at)),
            None => true,
        })
    });
    element.or(column).or(Some(0))
}

/// Returns the rectangle of an element in the window with the margins it has for
/// scrolling.
fn target_of(scene: &Scene, view: &View, node: NodeRef) -> Option<(u32, Target)> {
    let number = view.first_spot(node)?;
    let size = view.spot(number).fragment.size;
    let own = [0.0, 0.0, size.width.to_f64(), size.height.to_f64()];
    let own = view.place(scene, number).bounds(own);
    let margins = sides_of(view.style(number), &SCROLL_MARGINS, (0.0, 0.0));
    Some((number, grow(own, margins)))
}

/// Returns the scroll containers around a spot, the innermost first.
fn scrollers(view: &View, number: u32) -> Vec<u32> {
    let mut found = Vec::new();
    let mut at = number;
    while at != 0 {
        at = crate::snap::scroller_around(view, at);
        found.push(at);
    }
    found
}

/// Returns the rectangle of a column of a scroll container, in the window.
fn column_of(scene: &Scene, view: &View, number: u32, column: u32) -> Target {
    let mut port = port_of(scene, view, number);
    let step = match view.spot(number).fragment.extra.as_deref() {
        Some(Extra::Columns(_, step)) => step.to_f64(),
        _ => port[2] / f64::from(columns_of(view, number)),
    };
    let flow = view.style(number).flow();
    let side = flow.side(2);
    let axis = usize::from(side % 2 == 0);
    let scroll = view.scroll(scene, number);
    port[0] -= scroll.0;
    port[1] -= scroll.1;
    let way = f64::from(column) * step;
    if matches!(side, 1 | 2) {
        port[axis] += port[axis + 2] - step - way;
    } else {
        port[axis] += way;
    }
    port[axis + 2] = step;
    port
}

/// Returns how many columns a spot has.
fn columns_of(view: &View, number: u32) -> u32 {
    match view.spot(number).fragment.extra.as_deref() {
        Some(Extra::Columns(count, _)) => (*count).max(1),
        Some(Extra::Gaps(gaps)) => gaps.columns.len() as u32 + 1,
        _ => 1,
    }
}

/// Returns where the members of a group are from the one with a number.
fn places<T>(members: Vec<T>, chosen: usize) -> impl Iterator<Item = (T, Ordering)> {
    let numbered = members.into_iter().enumerate();
    numbered.map(move |(number, own)| (own, number.cmp(&chosen)))
}

impl Web {
    /// Returns what was found out about buttons and markers of a document, and
    /// notes that its styles depend on that.
    fn with_carousel<R>(&self, node: NodeRef, read: impl FnOnce(&Carousel) -> R) -> Option<R> {
        let info = info(node.owner())?;
        let looks = info.looks.borrow().clone()?;
        looks.asks.set(true);
        let known = looks.carousel.borrow();
        Some(read(&known))
    }

    /// Reports whether a link is at a place from the one to what is seen.
    pub fn is_link_at(&self, node: NodeRef, state: State) -> bool {
        self.with_carousel(node, |known| is_at(state, known.links.get(&node)))
            .unwrap_or(false)
    }

    /// Reports whether a button or marker is in a state, or nothing if a
    /// pseudo-element is neither.
    pub fn scroll_part_state(&self, node: NodeRef, key: PseudoKey, state: State) -> Option<bool> {
        let is_marker = key.is_scroll_marker();
        if !is_marker && !key.is_beside() {
            return None;
        }
        let read = |known: &Carousel| match state {
            State::TargetCurrent | State::TargetBefore | State::TargetAfter => {
                is_at(state, known.markers.get(&(node, key)))
            }
            State::Enabled | State::Disabled if key.is_scroll_button() => {
                let mut asked = known.asked.borrow_mut();
                if !asked.contains(&node) {
                    asked.push(node);
                }
                let side = key.button_side(Flow::default());
                let open = known.open.get(&node).zip(side);
                let is_open = open.is_some_and(|(open, side)| open[side]);
                is_open == (state == State::Enabled)
            }
            _ => false,
        };
        self.with_carousel(node, read)
    }

    /// Returns how far a scroll container is scrolled, or will be once its smooth
    /// scroll ends.
    fn scroll_ahead(&self, scene: &Scene, view: &View, number: u32) -> (f64, f64) {
        let what = match view.tree[view.spot(number).fragment.id].node {
            Some(node) if number != 0 => Scroller::Element(node),
            _ => Scroller::Window(scene.document),
        };
        self.glide_end(what)
            .unwrap_or_else(|| view.scroll(scene, number))
    }

    /// Finds out how the scroll containers of a document with buttons and
    /// markers are laid out and scrolled.
    pub fn measure_carousel(&self, scene: &Scene, view: &View) -> Carousel {
        let mut found = Carousel::default();
        let asked = scene.looks.carousel.borrow().asked.borrow().clone();
        for node in &asked {
            found
                .open
                .insert(*node, self.open_sides(scene, view, *node));
        }
        found.asked = RefCell::new(asked);
        let mut groups: Vec<(BoxId, u32)> = Vec::new();
        let root = root_element(scene.document);
        for (number, own) in view.tree.boxes.iter().enumerate() {
            let Some(node) = own.node.filter(|node| node.kind() == Kind::Element) else {
                continue;
            };
            let port = || match root == Some(node) {
                true => Some(0),
                false => view.first_spot(node),
            };
            match own.pseudo {
                None if own.is(flag::COLUMNS)
                    && !own.style.get(Property::SCROLL_MARKER_GROUP).is(Word::NONE) =>
                {
                    if let Some(spot) = view.first_spot(node) {
                        found.columns.insert(node, columns_of(view, spot));
                    }
                }
                Some(key) if key == PseudoKey::scroll_marker_group() => {
                    if let Some(port) = port() {
                        groups.push((BoxId(number as u32), port));
                    }
                }
                _ => {}
            }
        }
        let mut members: Vec<Vec<(NodeRef, PseudoKey)>> = vec![Vec::new(); groups.len()];
        for own in &view.tree.boxes {
            let key = own.pseudo.filter(|key| key.is_scroll_marker());
            let (Some(node), Some(key)) = (own.node, key) else {
                continue;
            };
            let is_around = |group: &(BoxId, u32)| view.tree.is_inside(own.parent, group.0);
            if let Some(group) = groups.iter().rposition(is_around) {
                members[group].push((node, key));
            }
        }
        for ((_, port), mut members) in groups.into_iter().zip(members) {
            members.sort_by_key(|(_, key)| matches!(key, PseudoKey::ColumnMarker(_)));
            let target = |(node, key): &(NodeRef, PseudoKey)| match key {
                PseudoKey::ColumnMarker(column) => column_of(scene, view, port, *column),
                _ => target_of(scene, view, *node).map_or([0.0; 4], |own| own.1),
            };
            let targets: Vec<Target> = members.iter().map(target).collect();
            if !targets.is_empty() {
                let ahead = self.scroll_ahead(scene, view, port);
                let aimed = aim_of(scene, view, port, ahead)
                    .and_then(|aim| aimed_marker(scene, view, port, &members, aim));
                let chosen = aimed.unwrap_or_else(|| current(scene, view, port, &targets, ahead));
                found.markers.extend(places(members, chosen));
            }
        }
        self.measure_links(scene, view, &mut found.links);
        found
    }

    /// Returns to which sides an element can be scrolled by a button.
    fn open_sides(&self, scene: &Scene, view: &View, node: NodeRef) -> [bool; 4] {
        let number = match root_element(scene.document) == Some(node) {
            true => Some(0),
            false => view.first_spot(node).filter(|own| view.is_scroller(*own)),
        };
        let Some(number) = number else {
            return [false; 4];
        };
        let port = port_of(scene, view, number);
        let now = view.scroll(scene, number);
        let ways = [
            (0.0, -port[3]),
            (port[2], 0.0),
            (0.0, port[3]),
            (-port[2], 0.0),
        ];
        ways.map(|(x, y)| {
            let to = limited(view, number, (now.0 + x * PAGE, now.1 + y * PAGE));
            let to = limited(view, number, self.rest_at(scene, view, number, to));
            (to.0 - now.0) * x + (to.1 - now.1) * y > 0.0
                && (to.0 - now.0).abs().max((to.1 - now.1).abs()) >= NEAR
        })
    }

    /// Finds out which links in the elements with `scroll-target-group` lead to
    /// what is seen.
    fn measure_links(&self, scene: &Scene, view: &View, found: &mut FastMap<NodeRef, Ordering>) {
        for own in &view.tree.boxes {
            let Some(node) = own.node.filter(|node| node.kind() == Kind::Element) else {
                continue;
            };
            let is_group =
                own.pseudo.is_none() && own.style.get(Property::SCROLL_TARGET_GROUP).is(Word::AUTO);
            if !is_group {
                continue;
            }
            let mut links = Vec::new();
            self.links_in(scene, node, &mut links);
            let known = links.into_iter().filter_map(|(link, target)| {
                let (number, rect) = target_of(scene, view, target)?;
                Some(Link {
                    link,
                    target,
                    around: scrollers(view, number),
                    rect,
                })
            });
            let known: Vec<Link> = known.collect();
            let ahead = |port: u32| self.scroll_ahead(scene, view, port);
            if let Some(chosen) = current_link(scene, view, &known, &ahead) {
                let links = known.into_iter().map(|own| own.link).collect();
                found.extend(places(links, chosen));
            }
        }
    }

    /// Collects the links in an element that lead to a part of the document, with
    /// that part. Those in elements that have their own group are left out.
    fn links_in(&self, scene: &Scene, around: NodeRef, links: &mut Vec<(NodeRef, NodeRef)>) {
        use layout::tree::Page;
        let mut left = scene.children(around);
        left.reverse();
        while let Some(node) = left.pop() {
            if node.kind() != Kind::Element {
                continue;
            }
            let style = scene.style(node);
            if style.get(Property::SCROLL_TARGET_GROUP).is(Word::AUTO) {
                continue;
            }
            if let Some(target) = self.linked_part(node) {
                links.push((node, target));
            }
            left.extend(scene.children(node).into_iter().rev());
        }
    }

    /// Returns the part of its own document a link leads to.
    fn linked_part(&self, node: NodeRef) -> Option<NodeRef> {
        let address = crate::activation::address_of(node)?;
        let document = node.owner();
        let url = self.resolve_url(document, address.trim())?;
        let own = info(document)?.url.borrow().to_string();
        let whole = url.to_string();
        let bare = |text: &str| text.split('#').next().map(str::to_owned);
        if bare(&own) != bare(&whole) {
            return None;
        }
        self.part_named(document, url.fragment()?)
    }
}

/// Returns which of some links leads to what is seen, given the scroll
/// containers around their targets and the targets. `ahead` says how far a
/// scroll container is scrolled, or will be once its smooth scroll ends.
fn current_link(
    scene: &Scene,
    view: &View,
    links: &[Link],
    ahead: &dyn Fn(u32) -> (f64, f64),
) -> Option<usize> {
    let first = links.first()?;
    let is_common = |port: &&u32| links.iter().all(|own| own.around.contains(port));
    let mut port = *first.around.iter().find(is_common)?;
    let mut left: Vec<usize> = (0..links.len()).collect();
    loop {
        let inner = |own: usize| {
            let around = &links[own].around;
            let at = around.iter().position(|own| *own == port).unwrap_or(0);
            at.checked_sub(1).map(|at| around[at])
        };
        let targets: Vec<Target> = left
            .iter()
            .map(|own| match inner(*own) {
                Some(inner) => port_of(scene, view, inner),
                None => links[*own].rect,
            })
            .collect();
        let aimed = aim_of(scene, view, port, ahead(port)).and_then(|aim| {
            let mut nodes = left.iter().map(|own| match inner(*own) {
                Some(inner) => view.tree[view.spot(inner).fragment.id].node,
                None => Some(links[*own].target),
            });
            let last = nodes.rposition(|node| {
                let own = node.and_then(|node| view.box_of(node));
                own.is_some_and(|own| own <= aim)
            });
            last.or(Some(0))
        });
        let rest = || current(scene, view, port, &targets, ahead(port));
        let chosen = left[aimed.unwrap_or_else(rest)];
        let Some(next) = inner(chosen) else {
            return Some(chosen);
        };
        left.retain(|own| inner(*own) == Some(next));
        port = next;
    }
}
