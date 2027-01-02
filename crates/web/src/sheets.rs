//! Style sheets of documents: where they come from, loading them, and the
//! styles of elements.

use crate::document::info;
use crate::event;
use crate::fetching::{Outcome, Tainting};
use crate::form::attribute;
use crate::node::{is_connected, root};
use crate::state::Live;
use crate::web::Web;
use css::asks::Asks;
use css::block::{Block, LazyBlock, Source};
use css::cascade::{PseudoKey, Reach, Styles};
use css::media::{Device, MediaList};
use css::sheet::{Rule, RuleKind, Sheet};
use css::style::Style;
use css::{Property, Word};
use dom::{Change, Changes, FastMap, FastSet, NodeRef, Quirks, Tree, name};
use encoding::Encoding;
use gc::{AnyGc, Gc, Marker, Trace, Weak};
use js::object::Obj;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// Reads the text of a `color-scheme` property: 1 for light and 2 for dark in
/// the schemes it names, or nothing if the text is not valid.
fn read_scheme(text: &str) -> Option<u8> {
    let mut words = text.split_ascii_whitespace().map(str::to_ascii_lowercase);
    let mut scheme = 0;
    let mut count = 0;
    let mut has_only = false;
    let mut has_normal = false;
    for word in &mut words {
        count += 1;
        match word.as_str() {
            "normal" => has_normal = true,
            "only" if !has_only => has_only = true,
            "light" => scheme |= 1,
            "dark" => scheme |= 2,
            "only" | "none" | "initial" | "inherit" | "unset" | "revert" | "revert-layer"
            | "default" => return None,
            other
                if other.chars().all(|letter| {
                    letter.is_ascii_alphanumeric() || letter == '-' || letter == '_'
                }) => {}
            _ => return None,
        }
    }
    if count == 0 || (has_normal && count > 1) {
        return None;
    }
    Some(scheme)
}

/// The width pages that do not say how wide they are get on mobile devices.
const WIDE_VIEWPORT: f64 = 980.0;

/// Returns how wide the layout of a document is on a mobile device with a
/// screen of `screen` pixels, going by its `viewport` meta element.
fn mobile_width(document: NodeRef, screen: f64) -> f64 {
    let meta = crate::document::head_of(document).and_then(|head| {
        head.children().find(|node| {
            let is_viewport = |value: String| value.eq_ignore_ascii_case("viewport");
            node.is_html(name::meta) && attribute(*node, name::name).is_some_and(is_viewport)
        })
    });
    let Some(meta) = meta else {
        return WIDE_VIEWPORT.max(screen);
    };
    let content = attribute(meta, name::content).unwrap_or_default();
    let mut settings = content.split([',', ';']);
    let width = settings.find_map(|setting| {
        let (key, value) = setting.split_once('=')?;
        let is_width = key.trim().eq_ignore_ascii_case("width");
        is_width.then(|| value.trim().parse::<f64>().ok()).flatten()
    });
    width.map_or(screen, |width| width.clamp(1.0, 10_000.0))
}

/// The style sheet of an element.
pub struct Owned {
    /// The sheet.
    pub sheet: Rc<Sheet>,
    /// The address it was loaded from.
    pub href: Option<String>,
    /// The title.
    pub title: String,
    /// Whether programs may read its rules.
    pub is_clean: bool,
}

/// The styles of a document and when they were worked out.
pub struct Looks {
    /// The styles.
    pub styles: Styles,
    /// The elements that animations changed when that was looked at last.
    moving: RefCell<Vec<NodeRef>>,
    /// The texts that came or are other ones since the document was laid out
    /// last, unless anything can have changed.
    pub edited: RefCell<Option<FastSet<NodeRef>>>,
    /// The version of states that are not in the document.
    states: Cell<u64>,
    /// The version of what animations change.
    motion: Cell<u64>,
    /// Whether the rules have to be collected again.
    is_stale: Cell<bool>,
    /// The shadow trees whose rules have to be.
    stale_trees: RefCell<Vec<NodeRef>>,
    /// The rules of the document that came or left since they were collected.
    moved: RefCell<Vec<Rc<Rule>>>,
    /// The addresses of the sheets whose rules were.
    collected: RefCell<FastSet<*const Sheet>>,
    /// The ways to write counters.
    pub counters: RefCell<Rc<layout::counters::CounterStyles>>,
    /// Whether styles depend on how containers are laid out.
    pub asks: Cell<bool>,
    /// Whether they depend on boxes that are not around an element as well.
    asks_boxes: Cell<bool>,
    /// What was found out about the containers.
    pub seen: RefCell<FastMap<NodeRef, Seen>>,
    /// What was found out about scroll buttons and scroll markers.
    pub carousel: RefCell<crate::carousel::Carousel>,
    /// The boxes that was found out from.
    pub fitted: Cell<*const layout::View>,
    /// The fallbacks boxes placed by anchors had when the page was last
    /// shown.
    pub options: RefCell<Options>,
    /// Whether such a fallback was ever asked for.
    pub has_options: Cell<bool>,
}

unsafe impl Trace for Looks {
    fn trace(&self, marker: &mut Marker) {
        self.stale_trees.borrow().trace(marker);
        marker.defer_weak(self);
    }
}

impl Weak for Looks {
    fn propagate(&self, _: &mut Marker) -> bool {
        false
    }

    fn clear(&self, marker: &Marker) {
        let is_alive = |node: &NodeRef| marker.is_marked(*node);
        self.styles.forget_dead(is_alive);
        self.moving.borrow_mut().retain(is_alive);
        if let Some(edited) = &mut *self.edited.borrow_mut() {
            edited.retain(is_alive);
        }
        self.seen.borrow_mut().retain(|node, _| is_alive(node));
        let mut options = self.options.borrow_mut();
        options.retain(|(node, _), _| is_alive(node));
        self.carousel.borrow_mut().forget_dead(is_alive);
    }
}

impl Default for Looks {
    fn default() -> Looks {
        Looks {
            edited: RefCell::default(),
            styles: Styles::default(),
            moving: RefCell::default(),
            states: Cell::default(),
            motion: Cell::default(),
            is_stale: Cell::default(),
            stale_trees: RefCell::default(),
            moved: RefCell::default(),
            collected: RefCell::default(),
            counters: RefCell::default(),
            asks: Cell::default(),
            asks_boxes: Cell::default(),
            seen: RefCell::default(),
            carousel: RefCell::default(),
            options: RefCell::default(),
            has_options: Cell::default(),
            fitted: Cell::new(std::ptr::null()),
        }
    }
}

/// The fallbacks of anchor positioning, by element and pseudo-element.
pub type Options = dom::FastMap<(NodeRef, Option<css::cascade::PseudoKey>), layout::Choice>;

/// How a container was laid out.
#[derive(Clone, Copy, PartialEq)]
pub struct Seen {
    /// The size of its content.
    pub size: (f64, f64),
    /// How it is scrolled.
    pub scroll: css::container::ScrollState,
    /// Which fallback of anchor positioning it has, if it can be asked for
    /// that.
    pub anchored: Option<css::container::Anchored>,
}

/// Reports whether the rules of a sheet depend on what is only known of boxes,
/// wherever they are.
fn asks_carousel(sheet: &Sheet) -> bool {
    let source = sheet.source.borrow();
    [":target-", "::scroll-button", "::column"]
        .iter()
        .any(|name| source.text.contains(name))
}

/// Reports whether the rules of a sheet depend on how containers are laid out.
fn asks_containers(sheet: &Sheet) -> bool {
    if asks_carousel(sheet) {
        return true;
    }
    let source = sheet.source.borrow();
    let bytes = source.text.as_bytes();
    let mut places = source.text.match_indices(['@', 'c', 'C']);
    places.any(|(at, _)| {
        let starts = |word: &[u8]| {
            let own = bytes.get(at..at + word.len());
            own.is_some_and(|own| own.eq_ignore_ascii_case(word))
        };
        let is_unit = at > 0 && bytes[at - 1].is_ascii_digit();
        starts(b"@container") || is_unit && starts(b"cq")
    })
}

/// Reports whether an element is a style sheet in its own text.
fn is_style(node: NodeRef) -> bool {
    node.as_element().is_some_and(|element| {
        element.local == name::style
            && matches!(
                element.namespace,
                dom::Namespace::Html | dom::Namespace::Svg
            )
    })
}

/// Returns where a scope without a start begins in the sheet of an element of
/// the tree under `top`: at its parent, or at the host if that is the shadow
/// root.
fn scope_root_of(owner: NodeRef, top: NodeRef) -> NodeRef {
    match owner.parent() {
        Some(parent) if parent.as_element().is_some() => parent,
        Some(parent) => parent.as_shadow().map_or(top, |shadow| shadow.host),
        None => top,
    }
}

/// Returns the words of the `rel` attribute that matter: whether there is a
/// style sheet and whether it is only offered.
fn sheet_words(node: NodeRef) -> (bool, bool) {
    let words = attribute(node, name::rel)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut words = words.split_ascii_whitespace();
    let has = |wanted: &str| words.clone().any(|word| word == wanted);
    let found = (has("stylesheet"), has("alternate"));
    words.next();
    found
}

/// Returns the encoding a sheet declares at its start.
fn declared_encoding(bytes: &[u8]) -> Option<Encoding> {
    let rest = bytes.strip_prefix(b"@charset \"")?;
    let end = rest.iter().take(100).position(|byte| *byte == b'"')?;
    if rest.get(end + 1) != Some(&b';') {
        return None;
    }
    let found = Encoding::for_label(std::str::from_utf8(&rest[..end]).ok()?)?;
    let is_wide = found == Encoding::UTF_16LE || found == Encoding::UTF_16BE;
    Some(if is_wide { Encoding::UTF_8 } else { found })
}

/// Returns the elements and processing instructions of a tree that have a
/// style sheet.
pub fn owners_in(top: NodeRef) -> Vec<NodeRef> {
    top.descendants()
        .filter(|node| owned(*node).is_some())
        .collect()
}

/// Returns the style sheet of an element.
pub fn owned(node: NodeRef) -> Option<Rc<Owned>> {
    let info = crate::info::info(node)?;
    let owned = info.sheet.borrow().clone();
    owned
}

/// Adds the texts that changes brought to others. Nothing is known about those
/// anymore if something else changed that boxes do not tell.
fn note_texts(changes: &Changes, edited: &mut Option<FastSet<NodeRef>>) {
    const TOLD_BY_NODES: [&str; 6] = [
        "lang",
        "rowspan",
        "colspan",
        "span",
        "content",
        "http-equiv",
    ];
    let is_hidden = |change: &Change| match change {
        Change::Attribute(_, name, _) => TOLD_BY_NODES.contains(&name.as_str()),
        Change::Child { child, .. } => child.is_html(name::meta),
        _ => false,
    };
    if changes.is_whole || changes.list.iter().any(is_hidden) {
        *edited = None;
    }
    let Some(edited) = edited else { return };
    for change in &changes.list {
        match change {
            Change::Text(node) => {
                edited.insert(*node);
            }
            Change::Child { child, .. } => {
                let mut open = vec![*child];
                while let Some(node) = open.pop() {
                    edited.insert(node);
                    open.extend(node.any_shadow());
                    open.extend(node.children());
                }
            }
            _ => {}
        }
    }
}

impl Web {
    /// Says that the rules of a document changed.
    pub fn sheets_changed(&self, document: NodeRef) {
        let Some(info) = info(document) else { return };
        if let Some(looks) = &*info.looks.borrow() {
            looks.is_stale.set(true);
        }
        info.motion.look_again();
        document.touch_shown();
    }

    /// Says that rules came to the sheets of a document or one of its shadow
    /// trees, or left them.
    pub fn rules_moved(&self, top: NodeRef, rules: &[Rc<Rule>]) {
        let info = info(top);
        let looks = info.and_then(|info| info.looks.borrow().clone());
        let (Some(info), Some(looks)) = (info, looks) else {
            self.tree_sheets_changed(top);
            return;
        };
        if looks.is_stale.get() || !rules.iter().all(|rule| rule.is_plain()) {
            self.tree_sheets_changed(top);
            return;
        }
        looks.moved.borrow_mut().extend_from_slice(rules);
        info.motion.look_again();
        top.touch_shown();
    }

    /// Says that the rules of a document or of one of its shadow trees changed.
    pub fn tree_sheets_changed(&self, top: NodeRef) {
        let document = top.owner();
        let looks = info(document).and_then(|info| info.looks.borrow().clone());
        let (Some(looks), Some(shadow)) = (looks, top.as_shadow()) else {
            self.sheets_changed(document);
            return;
        };
        let mut trees = looks.stale_trees.borrow_mut();
        trees.retain(|own| *own != top);
        if !is_connected(top) {
            looks.styles.drop_rules(top);
            return;
        }
        trees.push(top);
        shadow.host.touch_shown();
        if let Some(info) = info(document) {
            info.motion.look_again();
        }
    }

    /// Follows the shadow tree of an element that came into a document or left
    /// it, for the sheets that no element of it has.
    pub fn follow_tree(&self, host: NodeRef) {
        if let Some(shadow) = host.any_shadow()
            && (!is_connected(shadow) || !self.adopted_sheets(shadow).is_empty())
        {
            self.tree_sheets_changed(shadow);
        }
    }

    /// Reports whether the rules of a sheet were collected for a document.
    pub fn is_collected(&self, document: NodeRef, sheet: &Rc<Sheet>) -> bool {
        let looks = info(document).and_then(|info| info.looks.borrow().clone());
        looks.is_some_and(|looks| looks.collected.borrow().contains(&Rc::as_ptr(sheet)))
    }

    /// Notes whether a sheet of a document speaks of animations.
    fn read_motion(&self, document: NodeRef, sheet: &Sheet) {
        if let Some(info) = info(document) {
            info.motion.read(&sheet.source.borrow().text);
        }
    }

    /// Returns what the page is shown on.
    pub fn device_for(&self, global: Option<Obj>) -> Device {
        let mut device = self.device.get();
        if let Some(size) = global.and_then(|global| self.frame_size(global)) {
            (device.width, device.height) = size;
            return device;
        }
        let [width, height, ..] =
            global.map_or_else(Default::default, |global| self.bounds_of(global));
        if width > 0 {
            device.width = f64::from(width);
        }
        if height > 0 {
            device.height = f64::from(height);
        }
        if device.is_mobile
            && let Some(scope) = global.and_then(|global| self.scope_of(global))
        {
            let width = mobile_width(scope.document(), device.width);
            device.height = device.height * width / device.width;
            device.width = width;
        }
        device
    }

    /// Returns the colour schemes the first valid `meta` element named
    /// `color-scheme` of a document asks for: 1 for light and 2 for dark.
    fn page_scheme(&self, document: NodeRef) -> u8 {
        let info = info(document).expect("the document has data");
        let version = crate::document::document_of(document).version.get();
        if let Some((known, scheme)) = info.scheme.get()
            && known == version
        {
            return scheme;
        }
        let scheme = document
            .descendants()
            .filter(|node| node.is_html(name::meta))
            .filter(|node| {
                attribute(*node, name::name)
                    .is_some_and(|own| own.eq_ignore_ascii_case("color-scheme"))
            })
            .find_map(|node| read_scheme(&attribute(node, name::content)?))
            .unwrap_or(0);
        info.scheme.set(Some((version, scheme)));
        scheme
    }

    /// Reads the `style` elements of a document that no window shows. Nothing is
    /// loaded for them.
    pub fn style_quietly(&self, document: NodeRef) {
        for node in document.descendants().filter(|node| is_style(*node)) {
            let sheet = Sheet::parse(Source {
                text: css::preprocess(&crate::form::own_text(node)).into_owned(),
                base: self.base_url(document).to_string(),
                is_quirky: false,
            });
            let media = attribute(node, name::media).unwrap_or_default();
            *sheet.media.borrow_mut() = MediaList::parse(&media);
            *self.info(node).sheet.borrow_mut() = Some(Rc::new(Owned {
                sheet,
                href: None,
                title: String::new(),
                is_clean: true,
            }));
        }
    }

    /// Returns the styles of a document, with its rules as they are now. The heap
    /// is not collected meanwhile, as nothing else keeps nodes that left.
    pub fn looks(&self, document: NodeRef) -> Rc<Looks> {
        self.heap.pause(|| self.renewed_looks(document))
    }

    /// Brings the styles of a document up to date.
    fn renewed_looks(&self, document: NodeRef) -> Rc<Looks> {
        let info = info(document).expect("the document has data");
        let known = info.looks.borrow().clone();
        let looks = known.unwrap_or_else(|| {
            let made = Rc::new(Looks::default());
            made.is_stale.set(true);
            *info.looks.borrow_mut() = Some(made.clone());
            made
        });
        let _ = self.clock(document);
        let motion = crate::motion::wide_version();
        let own = crate::document::document_of(document);
        let changes = own.changes.borrow_mut().take();
        note_texts(&changes, &mut looks.edited.borrow_mut());
        let states = crate::info::version();
        let mut device = self.device_for(info.global.get());
        device.scheme = self.page_scheme(document);
        device.is_dark = info.is_dark.get().unwrap_or(device.is_dark);
        let has_new_device = looks.styles.device.get() != device;
        if has_new_device {
            looks.styles.device.set(device);
            if looks.styles.depends_on_device() {
                looks.is_stale.set(true);
            }
        }
        if looks.motion.replace(motion) != motion {
            let moving = crate::motion::moving(document);
            let before = looks.moving.replace(moving.clone());
            for node in before.into_iter().chain(moving) {
                looks.styles.spoil(node, Reach::OWN);
            }
        }
        for node in info.motion.take_shaken() {
            looks.styles.spoil(node, Reach::OWN);
        }
        let has_new_states = looks.states.replace(states) != states;
        let trees = looks.stale_trees.take();
        if !looks.is_stale.get() && !self.collect_trees(document, &trees, &looks) {
            looks.is_stale.set(true);
        }
        let moved = looks.moved.take();
        if !looks.is_stale.get() && !moved.is_empty() {
            looks.styles.drop_rules(document);
            self.collect_tree(document, document, &looks);
        }
        if looks.is_stale.replace(false) {
            looks.styles.clear_rules();
            self.collect_rules(document, &looks);
            self.take_fonts(document, &looks);
        } else if has_new_device || has_new_states {
            looks.styles.clear();
        } else {
            let (live, calm) = Live::both(self, document);
            if moved.is_empty() {
                looks.styles.revise(&changes, &live, &calm);
            } else {
                let styles = &looks.styles;
                styles.revise_for(document, &moved, &changes, &live, &calm);
            }
        }
        looks
    }

    /// Collects the rules of a document and its shadow trees.
    fn collect_rules(&self, document: NodeRef, looks: &Looks) {
        let mut tops = vec![document];
        let mut all = Vec::new();
        if self.has_shadows.get() {
            let nodes = crate::node::with_shadows(document);
            tops.extend(nodes.filter(|node| node.as_shadow().is_some()));
        }
        looks.collected.borrow_mut().clear();
        for top in tops {
            all.extend(self.collect_tree(document, top, looks));
        }
        for (tree, sheets) in self.caption_sheets(document) {
            looks.styles.set_sheets(tree, &sheets);
        }
        let counters = crate::scene::counter_styles(&all);
        *looks.counters.borrow_mut() = Rc::new(counters);
    }

    /// Collects the rules of a document without its shadow trees, or of one of
    /// those. Returns its sheets.
    fn collect_tree(&self, document: NodeRef, top: NodeRef, looks: &Looks) -> Vec<Rc<Sheet>> {
        let owned = owners_in(top)
            .into_iter()
            .filter_map(|node| Some((scope_root_of(node, top), owned(node)?)));
        let (mut roots, mut sheets): (Vec<NodeRef>, Vec<Rc<Sheet>>) = owned
            .map(|(root, owned)| (root, owned.sheet.clone()))
            .unzip();
        let adopted = self.adopted_sheets(top);
        for sheet in &adopted {
            self.read_motion(document, sheet);
        }
        for sheet in sheets.iter().chain(&adopted) {
            looks.asks.set(looks.asks.get() || asks_containers(sheet));
            looks
                .asks_boxes
                .set(looks.asks_boxes.get() || asks_carousel(sheet));
        }
        roots.resize(roots.len() + adopted.len(), top);
        sheets.extend(adopted);
        let addresses = sheets.iter().map(Rc::as_ptr);
        looks.collected.borrow_mut().extend(addresses);
        if !sheets.is_empty() {
            looks.styles.set_owned_sheets(top, &sheets, &roots);
        }
        sheets
    }

    /// Collects the rules of shadow trees whose sheets changed. Reports whether
    /// that is enough, because those matter for nothing else.
    fn collect_trees(&self, document: NodeRef, tops: &[NodeRef], looks: &Looks) -> bool {
        tops.iter().all(|top| {
            let Some(host) = top.as_shadow().map(|shadow| shadow.host) else {
                return false;
            };
            if !looks.styles.is_closed(*top) {
                return false;
            }
            looks.styles.drop_rules(*top);
            self.collect_tree(document, *top, looks);
            looks.styles.spoil(host, Reach::OWN.and(Reach::INNER));
            looks.styles.is_closed(*top)
        })
    }

    /// Reports whether the styles of an element can depend on how the page is laid
    /// out: a container is around it, or something else asks for that.
    fn is_contained(&self, node: NodeRef, looks: &Looks) -> bool {
        if looks.asks_boxes.get() {
            return true;
        }
        let live = Live::new(self, node);
        std::iter::successors(Some(node), |node| css::cascade::shown_parent(*node, &live)).any(
            |node| {
                let style = looks.styles.style(node, &live);
                !style.get(Property::CONTAINER_TYPE).is(Word::NORMAL)
            },
        )
    }

    /// Finds out what the styles of an element depend on, before they are read.
    fn settle_styles(&self, node: NodeRef) {
        let document = node.owner();
        if info(document).is_none() {
            return;
        }
        let looks = self.looks(document);
        if looks.asks.get() && self.is_contained(node, &looks) {
            let _ = self.view_of(document);
        } else {
            self.flush_motion(document);
        }
    }

    /// Lays a document out if its styles depend on that, so that states that do
    /// are known.
    pub fn settle_looks(&self, document: NodeRef) {
        let looks = info(document).and_then(|info| info.looks.borrow().clone());
        if looks.is_some_and(|looks| looks.asks_boxes.get()) {
            let _ = self.view_of(document);
        }
    }

    /// Reads a style, again if it turns out to depend on containers.
    fn read_style<R>(&self, node: NodeRef, read: impl Fn(&Styles) -> R) -> R {
        let document = node.owner();
        self.settle_styles(node);
        let looks = self.looks(document);
        let had_asked = looks.asks.get();
        let found = read(&looks.styles);
        if had_asked || !looks.asks.get() {
            return found;
        }
        self.settle_styles(node);
        read(&self.looks(document).styles)
    }

    /// Returns the style of an element that is shown.
    pub fn style_of(&self, node: NodeRef) -> Rc<Style> {
        self.read_style(node, |styles| styles.style(node, &Live::new(self, node)))
    }

    /// Returns the style of a pseudo-element, if rules are for it.
    pub fn pseudo_style(&self, node: NodeRef, key: PseudoKey) -> Option<Rc<Style>> {
        self.read_style(node, |styles| {
            let live = Live::new(self, node);
            if key.is_highlight() {
                return styles.highlight(node, key, &live).map(|own| own.style);
            }
            let key = key.settled(styles.style(node, &live).flow());
            styles.pseudo_in_full(node, key, &live)
        })
    }

    /// Returns the declarations in the `style` attribute.
    pub fn inline_block(&self, node: NodeRef) -> Option<Rc<LazyBlock>> {
        let text = attribute(node, name::style)?;
        let own = self.info(node);
        if let Some(block) = &*own.style.borrow() {
            return Some(block.clone());
        }
        let base = self.base_url(node.owner()).to_string();
        let context = css::parse::Context {
            base: &base,
            is_quirky: is_quirky(node.owner()),
        };
        let wanted = crate::csp::Use::Inline {
            kind: crate::csp::Inline::StyleAttribute,
            nonce: "",
            text: &text,
        };
        let is_ours = node.browsers_host().is_some();
        let text: &str = match is_ours || self.permits_quietly(node.owner(), wanted) {
            true => &text,
            false => "",
        };
        let block: Rc<LazyBlock> = Rc::new(Block::parse(&css::preprocess(text), context).into());
        *own.style.borrow_mut() = Some(block.clone());
        Some(block)
    }

    /// Returns the style sheet that names a picture.
    pub fn sheet_naming(&self, document: NodeRef, address: &str) -> Option<Rc<Sheet>> {
        let name = address.rsplit('/').next().unwrap_or(address);
        self.find_sheet(document, &|sheet| sheet.source.borrow().text.contains(name))
    }

    /// Names the style sheet that asks for something as what refers to it, if
    /// that is a file of its own.
    pub fn refer_to_sheet(&self, request: &mut crate::fetching::Request, document: NodeRef) {
        let own = request.sheet.as_deref();
        let own = own.and_then(|own| Url::parse(own, None));
        let is_file = |url: &Url| matches!(url.scheme(), "http" | "https");
        if let Some(url) = own.filter(is_file)
            && url.to_string() != self.base_url(document).to_string()
        {
            request.referrer = Some(url);
        }
    }

    /// Returns the first style sheet of a document that fits.
    pub fn find_sheet(
        &self,
        document: NodeRef,
        fits: &dyn Fn(&Sheet) -> bool,
    ) -> Option<Rc<Sheet>> {
        let mut owned = owners_in(document).into_iter().filter_map(owned);
        owned.find_map(|owned| owned.sheet.find(fits))
    }

    /// Reports whether a document is not drawn before what an element asks for
    /// is there: it says so in the head or while there is no body yet, or it is
    /// of a kind for which that is so and comes before the body.
    pub fn holds_picture(&self, node: NodeRef, is_usual: bool) -> bool {
        let wishes = || crate::holding::wishes_to_hold(node);
        let body = crate::document::body_of(node.owner());
        let is_in_head = || {
            node.parent()
                .is_some_and(|parent| parent.is_html(name::head))
        };
        let is_early = || !node.ancestors().any(|around| Some(around) == body);
        is_usual && is_early() || (body.is_none() || is_in_head()) && wishes()
    }

    /// Follows an element that may have a style sheet: when it came, left or
    /// changed.
    pub fn update_sheet(&self, node: NodeRef) {
        let is_link = node.is_html(name::link);
        if !is_link && !is_style(node) {
            return;
        }
        if is_link {
            self.follow_expectation(node);
        }
        let document = node.owner();
        let had_sheet = crate::info::info(node)
            .is_some_and(|own| own.sheet.borrow().is_some() || own.sheet_wait.get() > 0);
        if !is_connected(node) && !had_sheet {
            return;
        }
        let own = self.info(node);
        own.ticket.set(own.ticket.get() + 1);
        if own.sheet_wait.replace(0) > 0 {
            self.release_sheet(node);
        }
        if let Some(owned) = own.sheet.take() {
            own.sheet_object.set(None);
            self.rules_moved(root(node), &owned.sheet.rules.borrow());
        }
        if !is_connected(node) || info(document).is_none_or(|info| info.global.get().is_none()) {
            return;
        }
        if is_link {
            self.load_link(node);
            return;
        }
        let kind = attribute(node, name::type_).unwrap_or_default();
        if !kind.is_empty() && !kind.eq_ignore_ascii_case("text/css") {
            return;
        }
        let text = crate::form::own_text(node);
        let nonce = crate::csp::nonce_of(node);
        let wanted = crate::csp::Use::Inline {
            kind: crate::csp::Inline::Style,
            nonce: &nonce,
            text: &text,
        };
        if !self.allows(document, Some(node), wanted) {
            return;
        }
        let source = Source {
            text: css::preprocess(&text).into_owned(),
            base: self.base_url(document).to_string(),
            is_quirky: is_quirky(document),
        };
        let sheet = Sheet::parse(source);
        let is_followed = info(document).is_some_and(|info| info.is_following.get());
        let is_usual = is_followed || own.is_blocking.get();
        own.is_blocking.set(self.holds_picture(node, is_usual));
        self.hold_sheet(node, false);
        self.own_sheet(node, sheet, None, true);
        let ticket = own.ticket.get();
        self.queue_task(vec![node.erase()], move |web, held| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            web.sheet_part_done(node, ticket, true);
        });
    }

    /// Loads the style sheet of a `link`.
    fn load_link(&self, node: NodeRef) {
        let document = node.owner();
        let (is_sheet, is_alternate) = sheet_words(node);
        let href = attribute(node, name::href).unwrap_or_default();
        let kind = attribute(node, name::type_).unwrap_or_default();
        let is_css = kind.is_empty() || kind.trim().eq_ignore_ascii_case("text/css");
        let is_off = attribute(node, name::disabled).is_some();
        if !is_sheet || href.is_empty() || !is_css || is_off {
            return;
        }
        let own = self.info(node);
        let ticket = own.ticket.get();
        let Some(url) = self.resolve_url(document, &href) else {
            self.queue_task(vec![node.erase()], |web, held| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                event::fire_at(web, node, "error", 0);
            });
            return;
        };
        let media = MediaList::parse(&attribute(node, name::media).unwrap_or_default());
        let is_used = media.matches(&self.device_for(self.global_for(document)));
        self.hold_sheet(node, is_used && !is_alternate);
        let shared = attribute(node, name::crossorigin);
        let is_followed = info(document).is_some_and(|info| info.is_following.get());
        let is_blocking = is_used && !is_alternate && self.holds_picture(node, is_followed);
        own.is_blocking.set(is_blocking);
        if is_blocking {
            self.hold_frames(node);
        }
        let mut request = self
            .request(document, url, "style")
            .made_by("link")
            .shared_with(shared.as_deref());
        request.is_blocking = is_blocking;
        let policy = attribute(node, name::referrerpolicy)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if crate::fetching::is_policy(&policy) {
            request.policy = policy;
        }
        let integrity = attribute(node, name::integrity).unwrap_or_default();
        let fallback = attribute(node, name::charset).and_then(|label| Encoding::for_label(&label));
        self.guard(&mut request, document, Some(node));
        let work = move |web: &Web, held: &[AnyGc], outcome: Outcome| {
            let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
            if web.info(node).ticket.get() != ticket {
                return;
            }
            let outcome = outcome.and_then(|response| {
                if crate::integrity::is_intact(&integrity, &response.body) {
                    Ok(response)
                } else {
                    Err("the content is not what was expected".to_owned())
                }
            });
            let found = web.read_sheet(node.owner(), outcome, fallback);
            let is_there = found.is_some();
            if let Some((sheet, url, is_clean)) = found {
                web.own_sheet(node, sheet, Some(url), is_clean);
            }
            web.sheet_part_done(node, ticket, is_there);
        };
        let held = vec![node.erase()];
        if let Some((held, work)) = self.take_ahead(document, &request, held, Box::new(work)) {
            self.fetch_shared(request, held, work);
        }
    }

    /// Reads a style sheet that was loaded. Returns it with its address and
    /// whether programs may read it.
    fn read_sheet(
        &self,
        document: NodeRef,
        outcome: Outcome,
        fallback: Option<Encoding>,
    ) -> Option<(Rc<Sheet>, String, bool)> {
        let response = outcome.ok()?;
        let is_quirky = is_quirky(document);
        let is_css = response
            .mime()
            .is_some_and(|mime| mime.essence == "text/css");
        let is_local = response.url.scheme() == "file" || response.url.scheme() == "data";
        let is_basic = response.tainting == Tainting::Basic;
        let may_guess = !crate::script::forbids_sniffing(&response);
        let is_guessed = may_guess && (response.mime().is_none() || is_quirky && is_basic);
        if !(is_css || is_guessed) || !(response.is_ok() || is_local) {
            return None;
        }
        let kind = response.header("content-type").unwrap_or("").to_owned();
        let own = info(document).and_then(|info| Encoding::for_label(info.encoding.get()));
        let encoding = declared_encoding(&response.body)
            .or(fallback)
            .or(own)
            .unwrap_or(Encoding::UTF_8);
        let text = crate::script::decode(&response.body, &kind, encoding);
        let source = Source {
            text: css::preprocess(&text).into_owned(),
            base: response.url.to_string(),
            is_quirky,
        };
        let is_clean = response.tainting != Tainting::Opaque;
        let sheet = Sheet::parse(source);
        sheet.is_opaque.set(!is_clean);
        Some((sheet, response.url.to_string(), is_clean))
    }

    /// Gives the `style` elements of a document that no window shows their
    /// sheets.
    pub fn take_styles(&self, document: NodeRef) {
        let styles: Vec<NodeRef> = dom::Tree::descendants(document)
            .filter(|node| is_style(*node))
            .collect();
        for node in styles {
            let source = Source {
                text: css::preprocess(&crate::form::own_text(node)).into_owned(),
                base: self.base_url(document).to_string(),
                is_quirky: false,
            };
            self.own_sheet(node, Sheet::parse(source), None, true);
        }
    }

    /// Gives an element its style sheet and loads those it brings in.
    fn own_sheet(&self, node: NodeRef, sheet: Rc<Sheet>, href: Option<String>, is_clean: bool) {
        let own = self.info(node);
        let document = node.owner();
        let is_shown = root(node) == document;
        let title = attribute(node, name::title)
            .filter(|_| is_shown)
            .unwrap_or_default();
        *sheet.media.borrow_mut() =
            MediaList::parse(&attribute(node, name::media).unwrap_or_default());
        if !title.is_empty() {
            let (_, is_alternate) = sheet_words(node);
            let mut others = owners_in(document).into_iter().filter_map(owned);
            let is_other = others.any(|other| {
                !other.title.is_empty() && other.title != title && !other.sheet.is_disabled.get()
            });
            let is_chosen = own.is_chosen.get();
            sheet
                .is_disabled
                .set(!is_chosen && (is_other || node.is_html(name::link) && is_alternate));
        }
        *own.sheet.borrow_mut() = Some(Rc::new(Owned {
            sheet: sheet.clone(),
            href,
            title,
            is_clean,
        }));
        self.read_motion(document, &sheet);
        self.rules_moved(root(node), &sheet.rules.borrow());
        self.load_imports(node, &sheet, 0);
    }

    /// Loads the sheets that rules of a sheet bring in.
    pub fn load_imports(&self, node: NodeRef, sheet: &Rc<Sheet>, depth: u32) {
        let own = self.info(node);
        let ticket = own.ticket.get();
        let document = node.owner();
        let has_any = |rule: &Rc<css::sheet::Rule>| matches!(rule.kind, RuleKind::Import(_));
        if !sheet.rules.borrow().iter().any(has_any) {
            return;
        }
        let device = self.device_for(self.global_for(document));
        let is_used = sheet.media.borrow().matches(&device);
        let rules = sheet.rules.borrow().clone();
        for rule in rules {
            let RuleKind::Import(import) = &rule.kind else {
                continue;
            };
            let is_there = import.sheet.borrow().is_some();
            let is_unsupported = import.supports.as_ref().is_some_and(|(_, holds)| !holds);
            let (address, asks) = Asks::of(&import.address);
            let url = Url::parse(address, None);
            let (Some(url), false, false, true) = (url, is_there, is_unsupported, depth < 16)
            else {
                continue;
            };
            if own.sheet_wait.get() == 0 {
                self.hold_sheet(node, is_used);
            } else {
                own.sheet_wait.set(own.sheet_wait.get() + 1);
                if is_used {
                    self.hold_scripts(node);
                }
            }
            let mut request = self.request(document, url, "style").asking(&asks);
            if let Some(base) = Url::parse(&sheet.source.borrow().base, None) {
                request.referrer = Some(base);
            }
            request.initiator = sheet.maker();
            request.is_blocking = own.is_blocking.get() && is_used;
            self.guard(&mut request, document, Some(node));
            self.fetch_shared(request, vec![node.erase()], move |web, held, outcome| {
                let node: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                if web.info(node).ticket.get() != ticket {
                    return;
                }
                let is_intact = outcome
                    .as_ref()
                    .is_ok_and(|response| crate::integrity::fits(&asks, response));
                let found = if is_intact {
                    web.read_sheet(node.owner(), outcome, None)
                } else {
                    None
                };
                let is_there = found.is_some();
                if let Some((sheet, _, _)) = found
                    && let RuleKind::Import(import) = &rule.kind
                {
                    *import.sheet.borrow_mut() = Some(sheet.clone());
                    web.read_motion(node.owner(), &sheet);
                    web.tree_sheets_changed(root(node));
                    web.load_imports(node, &sheet, depth + 1);
                }
                web.sheet_part_done(node, ticket, is_there);
            });
        }
    }

    /// Notes that a sheet is being loaded, which scripts may have to wait for.
    fn hold_sheet(&self, node: NodeRef, holds_scripts: bool) {
        let own = self.info(node);
        own.sheet_wait.set(own.sheet_wait.get() + 1);
        own.has_failed.set(false);
        self.hold_load(node.owner());
        if holds_scripts {
            self.hold_scripts(node);
        }
    }

    /// Makes scripts of the parser wait for the sheet of an element that the
    /// parser inserted.
    fn hold_scripts(&self, node: NodeRef) {
        let own = self.info(node);
        let Some(info) = info(node.owner()) else {
            return;
        };
        if info.is_following.get() && !own.holds_scripts.replace(true) {
            info.sheets_waiting.set(info.sheets_waiting.get() + 1);
        }
    }

    /// Follows a part of a sheet that was loaded or could not be.
    fn sheet_part_done(&self, node: NodeRef, ticket: u32, is_there: bool) {
        let own = self.info(node);
        if own.ticket.get() != ticket || own.sheet_wait.get() == 0 {
            return;
        }
        if !is_there {
            own.has_failed.set(true);
        }
        own.sheet_wait.set(own.sheet_wait.get() - 1);
        if own.sheet_wait.get() > 0 {
            return;
        }
        let name = if own.has_failed.get() {
            "error"
        } else {
            "load"
        };
        event::fire_at(self, node, name, 0);
        self.release_sheet(node);
    }

    /// Lets what waited for the sheet of an element go on.
    fn release_sheet(&self, node: NodeRef) {
        let document = node.owner();
        let own = self.info(node);
        self.release_frames(document, node);
        if own.holds_scripts.replace(false)
            && let Some(info) = info(document)
        {
            let left = info.sheets_waiting.get().saturating_sub(1);
            info.sheets_waiting.set(left);
            if left == 0 {
                self.queue_task(vec![document.erase()], |web, held| {
                    let document: NodeRef = unsafe { Gc::from_ptr(held[0].as_ptr().cast()) };
                    web.sheets_arrived(document);
                });
            }
        }
        self.release_load(document);
    }

    /// Shows or hides the sheet of an element.
    pub fn choose_sheet(&self, node: NodeRef, is_disabled: bool) {
        if let Some(owned) = owned(node) {
            owned.sheet.is_disabled.set(is_disabled);
            self.tree_sheets_changed(root(node));
        }
    }
}

/// Reports whether a document is as old browsers showed it.
pub fn is_quirky(document: NodeRef) -> bool {
    document
        .as_document()
        .is_some_and(|document| document.quirks.get() == Quirks::Yes)
}

/// Calls a function with a rule and all those inside of it.
pub fn each_rule(rule: &Rc<Rule>, visit: &mut dyn FnMut(&Rc<Rule>)) {
    visit(rule);
    for inner in rule.rules.borrow().iter() {
        each_rule(inner, visit);
    }
}
