//! Style sheets, rules and declarations as programs see them.

use crate::bind::{Class, NEW, both, call};
use crate::exotic::Rules;
use crate::idl::Interface;
use crate::object::data;
use crate::sheets::{Owned, is_quirky, owned, owners_in};
use crate::web::Web;
use css::block::{Block, LazyBlock, Source, Target};
use css::cascade::PseudoKey;
use css::container::ContainerQuery;
use css::media::{Device, MediaList};
use css::register::{Registration, is_syntax};
use css::sheet::{Descriptors, Rule, RuleError, RuleKind, Sheet};
use css::{Property, SelectorList};
use dom::{Atom, FastMap, Namespace, NodeRef, name};
use gc::{Marker, Trace};
use js::object::{Accessor, Obj};
use js::shape::Attributes;
use js::symbol::Key;
use js::value::{Result, Value};
use js::vm::{Args, Descriptor, ErrorKind, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;

/// The data of a style sheet.
struct SheetData {
    /// The sheet.
    sheet: Rc<Sheet>,
    /// The element it belongs to.
    owner: Option<NodeRef>,
    /// What is known about the sheet of the element.
    owned: Option<Rc<Owned>>,
    /// The rule that brought it in.
    rule: Option<Obj>,
    /// The document it was made for.
    document: NodeRef,
    /// Whether a program made it.
    is_made: bool,
    /// Whether it is being replaced.
    is_busy: Cell<bool>,
    /// The objects for its rules.
    rules: RefCell<FastMap<usize, Obj>>,
}

unsafe impl Trace for SheetData {
    fn trace(&self, marker: &mut Marker) {
        self.owner.trace(marker);
        self.rule.trace(marker);
        self.document.trace(marker);
        self.rules
            .borrow()
            .values()
            .for_each(|rule| rule.trace(marker));
    }
}

/// The data of a rule.
struct RuleData {
    /// The rule.
    rule: Rc<Rule>,
    /// The object for its sheet.
    sheet: Obj,
    /// The rule around it.
    parent: Option<Obj>,
    /// Whether it was removed.
    is_loose: Cell<bool>,
}

unsafe impl Trace for RuleData {
    fn trace(&self, marker: &mut Marker) {
        self.sheet.trace(marker);
        self.parent.trace(marker);
    }
}

/// The data of a list of rules: the sheet or rule they are in.
struct RuleListData(Obj);

unsafe impl Trace for RuleListData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of a list of media queries: the sheet or rule they belong to.
struct MediaData(Obj);

unsafe impl Trace for MediaData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// The data of a list of style sheets: the document or shadow tree.
struct SheetsData(NodeRef);

unsafe impl Trace for SheetsData {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// Where declarations are.
enum StyleData {
    /// In the `style` attribute of an element.
    Inline(NodeRef),
    /// In a rule.
    Rule(Obj),
    /// They are the values an element or pseudo-element has.
    Computed(NodeRef, Option<PseudoKey>),
    /// Nowhere.
    None,
}

unsafe impl Trace for StyleData {
    fn trace(&self, marker: &mut Marker) {
        match self {
            StyleData::Inline(node) | StyleData::Computed(node, _) => node.trace(marker),
            StyleData::Rule(rule) => rule.trace(marker),
            StyleData::None => {}
        }
    }
}

/// The data of a `MediaQueryList`.
struct QueryData {
    /// The queries.
    list: MediaList,
    /// The window.
    global: Obj,
    /// Whether they held when programs were told last.
    did_match: Cell<bool>,
}

unsafe impl Trace for QueryData {
    fn trace(&self, marker: &mut Marker) {
        self.global.trace(marker);
    }
}

/// Returns the data of a sheet.
fn sheet(object: &Obj) -> &SheetData {
    data::<SheetData>(object).expect("the interface was checked")
}

/// Returns the data of a rule.
fn rule(object: &Obj) -> &RuleData {
    data::<RuleData>(object).expect("the interface was checked")
}

/// Returns the document whose styles depend on a sheet or rule.
fn document_for(object: Obj) -> NodeRef {
    match data::<RuleData>(&object) {
        Some(rule) => document_for(rule.sheet),
        None => {
            let sheet = sheet(&object);
            match sheet.rule {
                Some(rule) => document_for(rule),
                None => sheet.owner.map_or(sheet.document, |owner| owner.owner()),
            }
        }
    }
}

/// Says that a sheet or rule changed.
fn changed(web: &Web, object: Obj) {
    let document = document_for(object);
    if let Some(info) = crate::document::info(document) {
        info.motion.is_used.set(true);
    }
    let mut holder = object;
    while let Some(own) = data::<RuleData>(&holder) {
        holder = own.sheet;
    }
    let own = sheet(&holder);
    if let Some(owner) = own.owner {
        web.tree_sheets_changed(crate::node::root(owner));
    } else if !own.is_made || web.is_collected(document, &own.sheet) {
        web.sheets_changed(document);
    }
}

/// Says that a rule came to a sheet or another rule, or left it.
fn moved(web: &Web, object: Obj, rule: &Rc<Rule>) {
    let owner = match data::<SheetData>(&object) {
        Some(own) if own.rule.is_none() => own.owner,
        _ => None,
    };
    let Some(owner) = owner else {
        return changed(web, object);
    };
    if let Some(info) = crate::document::info(owner.owner()) {
        info.motion.is_used.set(true);
    }
    web.rules_moved(crate::node::root(owner), std::slice::from_ref(rule));
}

/// Returns the interface of a rule.
fn interface_of(rule: &Rule) -> Interface {
    Interface::named(match &rule.kind {
        RuleKind::Style(..) => "CSSStyleRule",
        RuleKind::Nested(_) => "CSSNestedDeclarations",
        RuleKind::Import(_) => "CSSImportRule",
        RuleKind::Namespace(..) => "CSSNamespaceRule",
        RuleKind::Media(_) => "CSSMediaRule",
        RuleKind::Supports(..) => "CSSSupportsRule",
        RuleKind::Container(_) => "CSSContainerRule",
        RuleKind::Layer(_) => "CSSLayerBlockRule",
        RuleKind::LayerNames(_) => "CSSLayerStatementRule",
        RuleKind::Scope(..) => "CSSScopeRule",
        RuleKind::Starting => "CSSStartingStyleRule",
        RuleKind::FontFace(..) => "CSSFontFaceRule",
        RuleKind::Keyframes(_) => "CSSKeyframesRule",
        RuleKind::Keyframe(..) => "CSSKeyframeRule",
        RuleKind::Page(..) => "CSSPageRule",
        RuleKind::Margin(..) => "CSSMarginRule",
        RuleKind::CounterStyle(..) => "CSSCounterStyleRule",
        RuleKind::Property(..) => "CSSPropertyRule",
        RuleKind::FontFeatures(..) => "CSSFontFeatureValuesRule",
        RuleKind::FontPalette(..) => "CSSFontPaletteValuesRule",
        RuleKind::PositionTry(..) => "CSSPositionTryRule",
        RuleKind::ViewTransition(_) => "CSSViewTransitionRule",
        RuleKind::Function(_) => "CSSRule",
    })
}

/// Returns the number rules of a kind have.
fn number_of(rule: &Rule) -> u32 {
    match &rule.kind {
        RuleKind::Style(..) => 1,
        RuleKind::Import(_) => 3,
        RuleKind::Media(_) => 4,
        RuleKind::FontFace(..) => 5,
        RuleKind::Page(..) => 6,
        RuleKind::Keyframes(_) => 7,
        RuleKind::Keyframe(..) => 8,
        RuleKind::Margin(..) => 9,
        RuleKind::Namespace(..) => 10,
        RuleKind::CounterStyle(..) => 11,
        RuleKind::Supports(..) => 12,
        RuleKind::FontFeatures(..) => 14,
        _ => 0,
    }
}

/// Returns the object for a rule in a sheet or another rule.
fn rule_object(web: &Web, holder: Obj, found: &Rc<Rule>) -> Obj {
    let (sheet_object, parent) = match data::<RuleData>(&holder) {
        Some(outer) => (outer.sheet, Some(holder)),
        None => (holder, None),
    };
    let key = Rc::as_ptr(found) as usize;
    let known = sheet(&sheet_object).rules.borrow().get(&key).copied();
    if let Some(known) = known {
        return known;
    }
    let made = RuleData {
        rule: found.clone(),
        sheet: sheet_object,
        parent,
        is_loose: Cell::new(false),
    };
    let realm = web.realm_for(document_for(sheet_object));
    let object = web.in_realm(realm, || match &found.kind {
        RuleKind::Keyframes(_) => web.new_exotic(interface_of(found), &KEYFRAMES, made),
        _ => web.new_platform(interface_of(found), made),
    });
    sheet(&sheet_object).rules.borrow_mut().insert(key, object);
    object
}

/// Returns the rules of a sheet or rule.
fn rules_in(holder: Obj) -> Vec<Rc<Rule>> {
    match data::<RuleData>(&holder) {
        Some(outer) => outer.rule.rules.borrow().clone(),
        None => sheet(&holder).sheet.rules.borrow().clone(),
    }
}

/// The properties of a list of rules.
static RULE_LIST: Rules = Rules {
    item: Some(|web, object, index| rule_at(web, data::<RuleListData>(&object)?.0, index)),
    count: Some(|_, object| {
        data::<RuleListData>(&object).map_or(0, |list| rules_in(list.0).len() as u32)
    }),
    ..Rules::NONE
};

/// The properties of keyframes.
static KEYFRAMES: Rules = Rules {
    item: Some(rule_at),
    count: Some(|_, object| rules_in(object).len() as u32),
    ..Rules::NONE
};

/// Returns the object for a rule by its place.
fn rule_at(web: &Web, holder: Obj, index: u32) -> Option<Value> {
    let rules = rules_in(holder);
    let found = rules.get(index as usize)?;
    Some(rule_object(web, holder, found).into())
}

/// Returns the list of rules of a sheet or rule.
fn rule_list(web: &Web, this: Obj) -> Result {
    if let Some(sheet) = data::<SheetData>(&this) {
        check_clean(web, sheet)?;
    }
    web.kept(this, "cssRules", || {
        let interface = Interface::named("CSSRuleList");
        Ok(web.new_exotic(interface, &RULE_LIST, RuleListData(this)))
    })
}

/// Fails if programs must not see the rules of a sheet.
fn check_clean(web: &Web, sheet: &SheetData) -> Result<()> {
    if sheet.owned.as_ref().is_some_and(|owned| !owned.is_clean) {
        let message = "Cannot access rules";
        return Err(web.fail_dom("SecurityError", message));
    }
    Ok(())
}

/// Fails for a rule that cannot be added or removed.
fn fail_rule(web: &Web, error: RuleError) -> js::value::Thrown {
    let (name, message) = match error {
        RuleError::Index => ("IndexSizeError", "The index is beyond the last rule."),
        RuleError::Syntax => ("SyntaxError", "Failed to parse the rule."),
        RuleError::Hierarchy => ("HierarchyRequestError", "The rule cannot be at this place."),
        RuleError::State => ("InvalidStateError", "Namespaces cannot be changed now."),
    };
    web.fail_dom(name, message)
}

/// Adds a rule to a sheet or another rule.
fn insert_rule(web: &Web, this: Obj, text: &str, index: usize) -> Result {
    let (sheet_object, around) = match data::<RuleData>(&this) {
        Some(outer) => (outer.sheet, Some(outer.rule.clone())),
        None => (this, None),
    };
    let own = sheet(&sheet_object);
    if around.is_none() {
        check_clean(web, own)?;
        check_idle(web, own)?;
    }
    let is_import = text
        .trim_start()
        .get(..7)
        .is_some_and(|start| start.eq_ignore_ascii_case("@import"));
    if own.is_made && is_import {
        return Err(fail_rule(web, RuleError::Syntax));
    }
    let text = css::preprocess(text);
    let made = own.sheet.insert(&text, index, around.as_ref());
    let made = made.map_err(|error| fail_rule(web, error))?;
    moved(web, this, &made);
    if let (RuleKind::Import(_), Some(owner)) = (&made.kind, own.owner) {
        web.load_imports(owner, &own.sheet, 0);
    }
    Ok((index as u32).into())
}

/// Fails if a sheet is being replaced.
fn check_idle(web: &Web, sheet: &SheetData) -> Result<()> {
    if sheet.is_busy.get() {
        let message = "The style sheet is being replaced.";
        return Err(web.fail_dom("NotAllowedError", message));
    }
    Ok(())
}

/// Removes a rule from a sheet or another rule.
fn delete_rule(web: &Web, this: Obj, index: usize) -> Result {
    let (sheet_object, around) = match data::<RuleData>(&this) {
        Some(outer) => (outer.sheet, Some(outer.rule.clone())),
        None => (this, None),
    };
    let own = sheet(&sheet_object);
    if around.is_none() {
        check_clean(web, own)?;
        check_idle(web, own)?;
    }
    let removed = rules_in(this).get(index).cloned();
    let result = own.sheet.remove(index, around.as_deref());
    result.map_err(|error| fail_rule(web, error))?;
    match removed {
        Some(removed) => {
            forget(own, &removed);
            moved(web, this, &removed);
        }
        None => changed(web, this),
    }
    Ok(Value::UNDEFINED)
}

/// Notes that a rule is not in its sheet any more.
fn forget(sheet: &SheetData, removed: &Rc<Rule>) {
    let key = Rc::as_ptr(removed) as usize;
    if let Some(object) = sheet.rules.borrow_mut().remove(&key) {
        rule(&object).is_loose.set(true);
    }
}

/// Reads the selectors of rules inside of another one again, which changed.
fn follow_selectors(sheet: &Sheet, outer: &Rule) {
    for inner in outer.rules.borrow().iter() {
        if let RuleKind::Style(selectors, _) = &inner.kind {
            let text = selectors.borrow().to_string();
            if let Some(read) = css::sheet::read_selectors(Some(sheet), inner, &text) {
                *selectors.borrow_mut() = Rc::new(read);
            }
        }
        follow_selectors(sheet, inner);
    }
}

/// Returns the media queries of a sheet or rule.
fn with_media<R>(holder: Obj, visit: impl FnOnce(&RefCell<MediaList>) -> R) -> R {
    match data::<RuleData>(&holder) {
        Some(own) => match &own.rule.kind {
            RuleKind::Media(media) => visit(media),
            RuleKind::Import(import) => visit(&import.media),
            _ => visit(&RefCell::default()),
        },
        None => visit(&sheet(&holder).sheet.media),
    }
}

/// The properties of a list of media queries.
static MEDIA: Rules = Rules {
    item: Some(|web, object, index| {
        let holder = data::<MediaData>(&object)?.0;
        with_media(holder, |media| {
            let media = media.borrow();
            let query = media.0.get(index as usize)?;
            Some(web.text(&query.to_string()))
        })
    }),
    count: Some(|_, object| {
        data::<MediaData>(&object).map_or(0, |data| {
            with_media(data.0, |media| media.borrow().0.len() as u32)
        })
    }),
    ..Rules::NONE
};

/// Returns the list of media queries of a sheet or rule.
fn media_list(web: &Web, this: Obj) -> Result {
    web.kept(this, "media", || {
        Ok(web.new_exotic(Interface::named("MediaList"), &MEDIA, MediaData(this)))
    })
}

/// Changes the media queries of a list.
fn change_media(web: &Web, this: Obj, change: impl FnOnce(&mut MediaList)) {
    let holder = data::<MediaData>(&this)
        .expect("the interface was checked")
        .0;
    with_media(holder, |media| change(&mut media.borrow_mut()));
    changed(web, holder);
}

/// The properties of a list of style sheets.
static SHEETS: Rules = Rules {
    item: Some(|web, object, index| {
        let top = data::<SheetsData>(&object)?.0;
        let node = *owners_in(top).get(index as usize)?;
        Some(web.sheet_object(node)?.into())
    }),
    count: Some(|_, object| {
        data::<SheetsData>(&object).map_or(0, |data| owners_in(data.0).len() as u32)
    }),
    ..Rules::NONE
};

/// The properties of declarations.
static STYLE: Rules = Rules {
    item: Some(|web, object, index| {
        let name = item(web, object, index as usize)?;
        Some(web.text(&name))
    }),
    count: Some(count),
    ..Rules::NONE
};

/// Returns the data of declarations.
fn style(object: &Obj) -> &StyleData {
    data::<StyleData>(object).expect("the interface was checked")
}

/// Returns the names and values of a rule that is no list of properties.
fn descriptors_of(rule: &Rule) -> Option<&Descriptors> {
    match &rule.kind {
        RuleKind::FontFace(list, _)
        | RuleKind::CounterStyle(_, list)
        | RuleKind::Property(_, list)
        | RuleKind::FontPalette(_, list)
        | RuleKind::ViewTransition(list) => Some(list),
        _ => None,
    }
}

/// Returns how a value given to a descriptor of a rule is kept, or nothing if
/// it is not valid. An empty value removes the descriptor.
fn checked_descriptor(rule: &Rule, name: &str, value: &str) -> Option<String> {
    match &rule.kind {
        RuleKind::FontFace(..) if !value.is_empty() => css::descriptor::font_face(name, value),
        _ => Some(value.to_owned()),
    }
}

/// Returns the declarations behind an object.
fn block_of(web: &Web, data: &StyleData) -> Option<Rc<LazyBlock>> {
    match data {
        StyleData::Inline(node) => web.inline_block(*node),
        StyleData::Rule(object) => rule(object).rule.block().cloned(),
        _ => None,
    }
}

/// Returns the number of declarations.
fn count(web: &Web, this: Obj) -> u32 {
    let own = style(&this);
    match own {
        StyleData::Computed(node, pseudo) if is_styled(web, *node) => {
            (computed_properties().len() + custom_names(web, *node, *pseudo).len()) as u32
        }
        StyleData::Rule(object) if descriptors_of(&rule(object).rule).is_some() => {
            let rule = rule(object);
            descriptors_of(&rule.rule).map_or(0, |list| list.borrow().len() as u32)
        }
        _ => block_of(web, own).map_or(0, |block| block.get().list.len() as u32),
    }
}

/// Returns the name of a declaration by its place.
fn item(web: &Web, this: Obj, index: usize) -> Option<String> {
    let own = style(&this);
    match own {
        StyleData::Computed(node, pseudo) if is_styled(web, *node) => {
            let known = computed_properties();
            match index.checked_sub(known.len()) {
                None => known.get(index).map(|property| property.name().to_owned()),
                Some(at) => custom_names(web, *node, *pseudo)
                    .get(at)
                    .map(|name| name.as_str().to_owned()),
            }
        }
        StyleData::Rule(object) if descriptors_of(&rule(object).rule).is_some() => {
            let rule = rule(object);
            let list = descriptors_of(&rule.rule)?.borrow();
            list.get(index).map(|(name, _)| name.to_string())
        }
        _ => {
            let block = block_of(web, own)?;
            let block = block.get();
            block
                .list
                .get(index)
                .map(|each| each.target.name().to_owned())
        }
    }
}

/// Returns the longhands a computed style lists: by name, those with a vendor
/// prefix last.
fn computed_properties() -> &'static [Property] {
    static SORTED: OnceLock<Vec<Property>> = OnceLock::new();
    SORTED.get_or_init(|| {
        let mut all: Vec<Property> = Property::longs().collect();
        all.sort_by_key(|property| (property.name().starts_with('-'), property.name()));
        all
    })
}

/// Returns the names of the custom properties that have a value on an element
/// or one of its pseudo-elements.
fn custom_names(web: &Web, node: NodeRef, pseudo: Option<PseudoKey>) -> Vec<dom::Atom> {
    let style = match pseudo.and_then(|key| web.pseudo_style(node, key)) {
        Some(style) => style,
        None => web.style_of(node),
    };
    style.custom.names()
}

/// Reports whether an element has styles: it is in a document that is shown.
pub(crate) fn is_styled(web: &Web, node: NodeRef) -> bool {
    let document = node.owner();
    crate::node::is_connected(node)
        && web
            .global_for(document)
            .and_then(|global| web.scope_of(global))
            .is_some_and(|scope| scope.document() == document)
}

/// Returns the value of a declaration.
fn value_of(web: &Web, this: Obj, name: &str) -> String {
    let own = style(&this);
    match own {
        StyleData::Computed(node, pseudo) => {
            if !is_styled(web, *node) {
                return String::new();
            }
            let Some(target) = Target::find(name) else {
                return String::new();
            };
            web.shown_value(*node, *pseudo, target)
        }
        StyleData::Rule(object) if descriptors_of(&rule(object).rule).is_some() => {
            let rule = rule(object);
            let list = descriptors_of(&rule.rule).map(RefCell::borrow);
            let lower = name.to_ascii_lowercase();
            let found = list.and_then(|list| {
                let found = list.iter().find(|(known, _)| **known == *lower);
                found.map(|(_, value)| value.to_string())
            });
            found.unwrap_or_default()
        }
        _ => {
            let block = block_of(web, own);
            let target = Target::find(name);
            match (block, target) {
                (Some(block), Some(target)) => block.get().get(target),
                _ => String::new(),
            }
        }
    }
}

/// Fails if declarations cannot be changed.
fn check_writable(web: &Web, own: &StyleData) -> Result<()> {
    if matches!(own, StyleData::Computed(..) | StyleData::None) {
        let message = "These styles are computed, and therefore read-only.";
        return Err(web.fail_dom("NoModificationAllowedError", message));
    }
    Ok(())
}

/// Changes declarations and what depends on them. The function reports whether
/// it changed something.
fn edit(web: &Web, own: &StyleData, change: impl FnOnce(&mut Block) -> bool) {
    match own {
        StyleData::Inline(node) => {
            let block = web.inline_block(*node).unwrap_or_default();
            let document = crate::document::info(node.owner());
            let motion = document.as_ref().map(|info| &info.motion);
            let old = motion
                .is_some_and(|motion| !motion.is_used.get())
                .then(|| block.get().clone());
            if !change(&mut block.get_mut()) {
                return;
            }
            let text = block.get().write();
            if let (Some(old), Some(motion)) = (old, motion)
                && (text.contains("animation") || text.contains("transition"))
            {
                let new = std::mem::replace(&mut *block.get_mut(), old);
                motion.is_used.set(true);
                web.flush_motion(node.owner());
                *block.get_mut() = new;
            }
            let is_written = crate::form::attribute(*node, name::style).as_deref() == Some(&*text);
            if is_written && text.contains("url(") {
                node.touch();
            }
            web.is_writing_style.set(true);
            web.set_attribute(*node, name::style, &text);
            web.is_writing_style.set(false);
            *web.info(*node).style.borrow_mut() = Some(block);
        }
        StyleData::Rule(object) => {
            let own = rule(object);
            if let Some(block) = own.rule.block()
                && change(&mut block.get_mut())
            {
                block.keep_allowed();
                changed(web, *object);
            }
        }
        _ => {}
    }
}

/// Changes the declarations in the `style` attribute of an element. The
/// function reports whether it changed something.
pub fn edit_inline(web: &Web, node: NodeRef, change: impl FnOnce(&mut Block) -> bool) {
    edit(web, &StyleData::Inline(node), change);
}

/// Returns the declarations of a style rule.
pub(crate) fn rule_block(object: Obj) -> Option<Rc<LazyBlock>> {
    rule(&object).rule.block().cloned()
}

/// Changes the declarations of a style rule. The function reports whether it
/// changed something.
pub(crate) fn edit_rule(web: &Web, object: Obj, change: impl FnOnce(&mut Block) -> bool) {
    edit(web, &StyleData::Rule(object), change);
}

/// Reports whether an element can have a `style` attribute that matters.
pub fn has_style(node: NodeRef) -> bool {
    node.as_element().is_some_and(|element| {
        matches!(
            element.namespace,
            Namespace::Html | Namespace::Svg | Namespace::MathMl
        )
    })
}

/// Returns what values of an object are read with: what addresses are relative
/// to.
fn base_of(web: &Web, own: &StyleData) -> String {
    match own {
        StyleData::Inline(node) => web.base_url(node.owner()).to_string(),
        StyleData::Rule(object) => {
            let own = sheet(&rule(object).sheet);
            let source = own.sheet.source.borrow();
            source.base.clone()
        }
        _ => String::new(),
    }
}

/// Sets a declaration.
fn set_value(web: &Web, this: Obj, name: &str, value: &str, is_important: bool) -> Result<()> {
    let own = style(&this);
    check_writable(web, own)?;
    if let StyleData::Rule(object) = own
        && let Some(list) = descriptors_of(&rule(object).rule)
    {
        let lower = name.to_ascii_lowercase();
        let Some(value) = checked_descriptor(&rule(object).rule, &lower, value.trim()) else {
            return Ok(());
        };
        let mut list = list.borrow_mut();
        list.retain(|(known, _)| **known != *lower);
        if !value.is_empty() {
            list.push((lower.into(), value.into()));
        }
        drop(list);
        changed(web, *object);
        return Ok(());
    }
    let Some(target) = Target::find(name) else {
        return Ok(());
    };
    if value.is_empty() {
        edit(web, own, |block| block.remove(target));
        return Ok(());
    }
    let base = base_of(web, own);
    let context = css::parse::Context {
        base: &base,
        is_quirky: false,
    };
    let value = css::preprocess(value);
    edit(web, own, |block| {
        block.set(target, &value, is_important, context)
    });
    Ok(())
}

/// Returns the property a name of a program stands for, as in
/// `backgroundColor`.
pub fn property_for(name: &str) -> Option<Property> {
    if name.contains('-') {
        return Property::find(name);
    }
    let mut dashed = String::with_capacity(name.len() + 4);
    if name.starts_with("webkit") {
        dashed.push('-');
    }
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            dashed.push('-');
        }
        dashed.push(c.to_ascii_lowercase());
    }
    Property::find(&dashed)
}

/// Returns the names programs can use for all properties.
fn all_names() -> &'static [String] {
    static NAMES: OnceLock<Vec<String>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names = Vec::new();
        for property in Property::all() {
            let name = property.name();
            let mut camel = String::with_capacity(name.len());
            let mut is_start = false;
            for c in name.chars() {
                if c == '-' {
                    is_start = true;
                } else if std::mem::take(&mut is_start) {
                    camel.push(c.to_ascii_uppercase());
                } else {
                    camel.push(c);
                }
            }
            if name.starts_with('-') {
                let mut lower = camel.clone();
                lower[..1].make_ascii_lowercase();
                names.push(lower);
            }
            if camel != name {
                names.push(camel);
            }
            names.push(name.to_owned());
        }
        names
    })
}

/// Returns the names of properties an interface has that are not described.
pub fn names(interface: Interface) -> impl Iterator<Item = &'static str> {
    let names = if interface.name() == "CSSStyleProperties" {
        all_names()
    } else {
        &[]
    };
    names.iter().map(String::as_str)
}

/// Stores the accessor for a property. Reports whether there is one.
pub fn resolve(web: &Web, target: Obj, interface: Interface, name: &[u8], key: Key) -> bool {
    let is_own = |member: &str| member.as_bytes() == name;
    let is_known = match interface.name() {
        "CSSStyleProperties" => true,
        "CSSPageDescriptors" | "CSSPositionTryDescriptors" | "CSSFontFaceDescriptors" => {
            interface.members().any(|member| is_own(member.name()))
        }
        _ => return false,
    };
    let Ok(name) = std::str::from_utf8(name) else {
        return false;
    };
    let css_name = match (interface.name(), property_for(name)) {
        (_, _) if name == "cssFloat" => "float".to_owned(),
        ("CSSStyleProperties", Some(property)) => property.name().to_owned(),
        ("CSSStyleProperties", None) => return false,
        _ => {
            let mut dashed = String::new();
            for c in name.chars() {
                if c.is_ascii_uppercase() {
                    dashed.push('-');
                }
                dashed.push(c.to_ascii_lowercase());
            }
            dashed
        }
    };
    if !is_known {
        return false;
    }
    let captures = vec![web.text(&css_name)];
    let getter = web.new_native(
        web.key(&format!("get {name}")),
        0,
        get_native,
        captures.clone(),
    );
    let setter = web.new_native(web.key(&format!("set {name}")), 1, set_native, captures);
    let pair = Accessor::new(web, getter.into(), setter.into());
    let attributes = Attributes::ACCESSOR
        .with(Attributes::ENUMERABLE)
        .with(Attributes::CONFIGURABLE);
    target.add(web, key, Value::cell(pair), attributes);
    true
}

/// Returns the declarations a native function is called on.
fn receiver(web: &Web, args: &Args) -> Result<Obj> {
    let object = args.this.as_object();
    object
        .filter(|object| data::<StyleData>(object).is_some())
        .ok_or_else(|| web.fail(ErrorKind::Type, "Illegal invocation"))
}

/// Returns the value of a property.
fn get_native(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let this = receiver(web, args)?;
    Ok(web.text(&value_of(web, this, &web.string(args.capture(0)))))
}

/// Sets the value of a property.
fn set_native(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let this = receiver(web, args)?;
    let value = args.get(0);
    let text = if value.is_null() {
        String::new()
    } else {
        web.to_str(value)?.to_string()
    };
    let name = web.string(args.capture(0));
    web.with_reactions(|| set_value(web, this, &name, &text, false))?;
    Ok(Value::UNDEFINED)
}

/// Returns the object for the declarations of a rule.
fn rule_style(web: &Web, this: Obj) -> Result {
    let interface = match &rule(&this).rule.kind {
        RuleKind::Style(..) | RuleKind::Nested(_) | RuleKind::Keyframe(..) => "CSSStyleProperties",
        RuleKind::Page(..) => "CSSPageDescriptors",
        RuleKind::FontFace(..) => "CSSFontFaceDescriptors",
        RuleKind::PositionTry(..) => "CSSPositionTryDescriptors",
        _ => "CSSStyleDeclaration",
    };
    web.kept(this, "style", || {
        Ok(web.new_exotic(Interface::named(interface), &STYLE, StyleData::Rule(this)))
    })
}

/// Returns the condition of a rule as text.
fn condition_text(rule: &Rule) -> String {
    match &rule.kind {
        RuleKind::Media(media) => media.borrow().to_string(),
        RuleKind::Supports(condition, _) => condition.to_string(),
        RuleKind::Container(queries) => {
            let texts: Vec<String> = queries.iter().map(ContainerQuery::text).collect();
            texts.join(", ")
        }
        _ => String::new(),
    }
}

/// Returns a descriptor of the rule of an object.
fn descriptor(web: &Web, this: Obj, name: &str) -> Result {
    let found = descriptors_of(&rule(&this).rule).and_then(|list| {
        let list = list.borrow();
        let found = list.iter().find(|(known, _)| **known == *name);
        found.map(|(_, value)| value.to_string())
    });
    Ok(web.text(&found.unwrap_or_default()))
}

/// Changes a descriptor of the rule of an object.
fn set_descriptor(web: &Web, this: Obj, name: &str, value: Value) -> Result {
    let text = web.string(value).trim().to_owned();
    let own = rule(&this);
    if let Some(list) = descriptors_of(&own.rule)
        && let Some(text) = checked_descriptor(&own.rule, name, &text)
        && !text.is_empty()
        && (!matches!(own.rule.kind, RuleKind::CounterStyle(..))
            || css::counter::may_set(&list.borrow(), name, &text))
    {
        let mut list = list.borrow_mut();
        match list.iter_mut().find(|(known, _)| **known == *name) {
            Some((_, value)) => *value = text.into(),
            None => list.push((name.into(), text.into())),
        }
    }
    changed(web, this);
    Ok(Value::UNDEFINED)
}

/// Finds the last keyframe with the places a text names.
fn find_keyframe(this: Obj, text: &str) -> Option<usize> {
    let wanted = css::sheet::keyframe_places(text)?;
    rules_in(this).iter().rposition(
        |rule| matches!(&rule.kind, RuleKind::Keyframe(places, _) if *places.borrow() == wanted),
    )
}

/// Makes a style sheet for a program.
fn new_sheet(web: &Web, proto: Obj, args: &[Value]) -> Result {
    let document = web.document();
    let base = web.field(args[0], "baseURL");
    let base = match base.as_string() {
        Some(text) => match web.resolve_url(document, &text.to_string()) {
            Some(url) => url.to_string(),
            None => {
                return Err(web.fail_dom("NotAllowedError", "The base address is not valid."));
            }
        },
        None => web.base_url(document).to_string(),
    };
    let made = Rc::new(Sheet::default());
    *made.source.borrow_mut() = Rc::new(Source {
        text: String::new(),
        base,
        is_quirky: false,
    });
    let media = web.field(args[0], "media");
    let media = match media.as_object() {
        Some(list) if data::<MediaData>(&list).is_some() => {
            let holder = data::<MediaData>(&list).expect("just checked").0;
            with_media(holder, |media| media.borrow().clone())
        }
        _ => MediaList::parse(&web.string(media)),
    };
    *made.media.borrow_mut() = media;
    made.is_disabled
        .set(web.field(args[0], "disabled") == Value::TRUE);
    let data = SheetData {
        sheet: made,
        owner: None,
        owned: None,
        rule: None,
        document,
        is_made: true,
        is_busy: Cell::new(false),
        rules: RefCell::default(),
    };
    let interface = Interface::named("CSSStyleSheet");
    Ok(web.new_platform_with(proto, interface, data).into())
}

/// Replaces the rules of a sheet a program made.
fn replace_now(web: &Web, this: Obj, text: &str) {
    let own = sheet(&this);
    let before = own.sheet.rules.borrow().clone();
    before.iter().for_each(|rule| forget(own, rule));
    let source = Source {
        text: css::preprocess(text).into_owned(),
        base: own.sheet.source.borrow().base.clone(),
        is_quirky: false,
    };
    own.sheet.replace(source);
    own.sheet
        .rules
        .borrow_mut()
        .retain(|rule| !matches!(rule.kind, RuleKind::Import(_)));
    changed(web, this);
}

/// Fails if a sheet cannot be replaced.
fn check_made(web: &Web, own: &SheetData) -> Result<()> {
    if !own.is_made {
        let message = "Can't call replace on non-constructed CSSStyleSheets.";
        return Err(web.fail_dom("NotAllowedError", message));
    }
    check_idle(web, own)
}

/// Returns the array of sheets a program gave a document or shadow tree.
fn adopted_array(web: &Web, top: NodeRef) -> Result<Obj> {
    let this = web.wrapper(top);
    let made = web.kept(this, "adopted", || Ok(web.new_array(&[])))?;
    Ok(made.as_object().expect("it is an array"))
}

/// Checks a value for the array of sheets.
fn check_adopted(web: &Web, top: NodeRef, value: Value) -> Result<()> {
    let object = value.as_object();
    let Some(own) = object.as_ref().and_then(data::<SheetData>) else {
        let message = "Failed to convert value to 'CSSStyleSheet'.";
        return Err(web.fail(ErrorKind::Type, message));
    };
    if !own.is_made {
        let message = "Can't adopt non-constructed stylesheets.";
        return Err(web.fail_dom("NotAllowedError", message));
    }
    if own.document != top.owner() {
        let message = "Sharing constructed stylesheets in multiple documents is not allowed";
        return Err(web.fail_dom("NotAllowedError", message));
    }
    Ok(())
}

/// Returns the array of sheets as programs see it, which checks what they put
/// into it.
fn adopted_view(web: &Web, this: Obj) -> Result {
    let top = web.node(this);
    web.kept(this, "adoptedStyleSheets", || {
        let array = adopted_array(web, top)?;
        let handler = web.new_object();
        let captures = vec![this.into()];
        let define = web.new_native(
            web.key("defineProperty"),
            3,
            define_adopted,
            captures.clone(),
        );
        let delete = web.new_native(web.key("deleteProperty"), 2, delete_adopted, captures);
        web.put(
            handler,
            web.key("defineProperty"),
            define.into(),
            Attributes::ALL,
        );
        web.put(
            handler,
            web.key("deleteProperty"),
            delete.into(),
            Attributes::ALL,
        );
        Ok(web.new_proxy(array, handler))
    })
}

/// Defines a property of the array of sheets.
fn define_adopted(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let top = web.node(args.capture(0).as_object().expect("it is a node"));
    let array = args.get(0).as_object().expect("it is the array");
    let key = web.to_key(args.get(1))?;
    let given = args.get(2).as_object().expect("it is a description");
    let wanted: Descriptor = web.to_descriptor(given)?;
    if key.as_index().is_some() {
        let value = web.get(given, web.key("value"))?;
        check_adopted(web, top, value)?;
    }
    let result = web.define(array, key, wanted)?;
    web.tree_sheets_changed(top);
    Ok(result.into())
}

/// Deletes a property of the array of sheets.
fn delete_adopted(vm: &Vm, args: &Args) -> Result {
    let web = Web::of(vm);
    let top = web.node(args.capture(0).as_object().expect("it is a node"));
    let array = args.get(0).as_object().expect("it is the array");
    let key = web.to_key(args.get(1))?;
    let result = web.delete(array, key)?;
    web.tree_sheets_changed(top);
    Ok(result.into())
}

/// Replaces the sheets a program gave a document or shadow tree.
fn set_adopted(web: &Web, this: Obj, args: &[Value]) -> Result {
    let top = web.node(this);
    let given = args[0].as_object().expect("it was converted to an array");
    let values: Vec<Value> = web.list_of(given)?.iter().copied().collect();
    for value in &values {
        check_adopted(web, top, *value)?;
    }
    let array = adopted_array(web, top)?;
    web.set(array, web.key("length"), Value::int(0), array.into())?;
    for (index, value) in values.into_iter().enumerate() {
        web.set(array, Key::index(index as u32), value, array.into())?;
    }
    web.tree_sheets_changed(top);
    Ok(Value::UNDEFINED)
}

/// Returns the list of sheets of a document or shadow tree.
fn sheet_list(web: &Web, this: Obj) -> Result {
    web.kept(this, "styleSheets", || {
        let interface = Interface::named("StyleSheetList");
        Ok(web.new_exotic(interface, &SHEETS, SheetsData(web.node(this))))
    })
}

impl Web {
    /// Returns the sheets a program gave a document or shadow tree.
    pub fn adopted_sheets(&self, top: NodeRef) -> Vec<Rc<Sheet>> {
        let Some(wrapper) = top.wrapper.get() else {
            return Vec::new();
        };
        let wrapper: Obj = unsafe { gc::Gc::from_ptr(wrapper.as_ptr().cast()) };
        let array = crate::object::head(&wrapper).and_then(|head| head.kept("adopted"));
        let Some(array) = array.and_then(|array| array.as_object()) else {
            return Vec::new();
        };
        let values: Vec<Value> = match self.list_of(array) {
            Ok(list) => list.iter().copied().collect(),
            Err(_) => return Vec::new(),
        };
        let objects = values.into_iter().filter_map(|value| value.as_object());
        objects
            .filter_map(|object| data::<SheetData>(&object).map(|own| own.sheet.clone()))
            .collect()
    }

    /// Returns the object for the sheet of an element.
    pub fn sheet_object(&self, node: NodeRef) -> Option<Obj> {
        let found = owned(node)?;
        let own = self.info(node);
        if let Some(object) = own.sheet_object.get() {
            return Some(object);
        }
        let made = SheetData {
            sheet: found.sheet.clone(),
            owner: Some(node),
            owned: Some(found),
            rule: None,
            document: node.owner(),
            is_made: false,
            is_busy: Cell::new(false),
            rules: RefCell::default(),
        };
        let realm = self.realm_for(node);
        let interface = Interface::named("CSSStyleSheet");
        let object = self.in_realm(realm, || self.new_platform(interface, made));
        own.sheet_object.set(Some(object));
        Some(object)
    }

    /// Returns the value of a property as `getComputedStyle` shows it.
    pub fn shown_value(&self, node: NodeRef, pseudo: Option<PseudoKey>, target: Target) -> String {
        let style = match pseudo {
            None => self.style_of(node),
            Some(key) => match self.pseudo_style(node, key) {
                Some(style) => style,
                None => {
                    let parent = self.style_of(node);
                    Rc::new(css::style::Style::child_of(&parent))
                }
            },
        };
        let property = match target {
            Target::Custom(name) => {
                let value = style.custom.get(name);
                return value.map(|value| value.to_string()).unwrap_or_default();
            }
            Target::Known(property) => property,
        };
        if !property.is_shorthand() {
            return self.used_value(node, pseudo, &style, property).to_string();
        }
        let get = |part: Property| {
            if part == Property::ANIMATION_DURATION && property == Property::ANIMATION {
                return Some(style.get(part).clone());
            }
            Some(self.used_value(node, pseudo, &style, part))
        };
        css::shorthand::contract(property, &get).unwrap_or_default()
    }

    /// Returns the value of a property that is no shorthand as it is used.
    /// `zoom` makes boxes larger but is not seen in the lengths.
    pub(crate) fn used_value(
        &self,
        node: NodeRef,
        pseudo: Option<PseudoKey>,
        style: &css::style::Style,
        property: Property,
    ) -> css::Value {
        let value = self.zoomed_value(node, pseudo, style, property);
        match style.zoom {
            1.0 => value,
            zoom => unzoomed(&value, zoom),
        }
    }

    /// Returns the used value of a property with its lengths as large as they
    /// are drawn.
    fn zoomed_value(
        &self,
        node: NodeRef,
        pseudo: Option<PseudoKey>,
        style: &css::style::Style,
        property: Property,
    ) -> css::Value {
        let property = property.physical(style.flow());
        if property == Property::LINE_HEIGHT {
            return match style.line_height() {
                Some(height) => css::Value::px(height),
                None => style.get(property).clone(),
            };
        }
        if let Some(value) = self.laid_value(node, pseudo, style, property) {
            return value;
        }
        let value = style.get(property);
        let is_drawn_alone = property == Property::OUTLINE_COLOR
            && style.word(Property::OUTLINE_STYLE) == css::Word::AUTO;
        if matches!(property, Property::CARET_COLOR | Property::OUTLINE_COLOR)
            && value.is(css::Word::AUTO)
            && !is_drawn_alone
        {
            return settle_value(style.get(Property::COLOR), style);
        }
        if property == Property::ANIMATION_DURATION {
            let items = value.items().iter().map(|item| match item.word() {
                Some(css::Word::AUTO) => css::Value::Size(0.0, css::Unit::S),
                _ => item.clone(),
            });
            return css::Value::list(items.collect());
        }
        if matches!(
            property,
            Property::ALIGN_CONTENT
                | Property::ALIGN_ITEMS
                | Property::ALIGN_SELF
                | Property::JUSTIFY_CONTENT
                | Property::JUSTIFY_ITEMS
                | Property::JUSTIFY_SELF
        ) {
            let items = value.items().iter().map(|item| match item.word() {
                Some(css::Word::FLEX_START) => css::Word::FLOW_START.into(),
                Some(css::Word::FLEX_END) => css::Word::FLOW_END.into(),
                _ => item.clone(),
            });
            return css::Value::list(items.collect());
        }
        if property == Property::BORDER_SPACING
            && let [across, down] = value.items()
            && across == down
        {
            return across.clone();
        }
        settle_value(value, style)
    }
}

/// Returns a value with its lengths made smaller by a `zoom`.
fn unzoomed(value: &css::Value, zoom: f64) -> css::Value {
    let each = |items: &[css::Value]| items.iter().map(|item| unzoomed(item, zoom)).collect();
    match value {
        css::Value::Size(length, css::Unit::Px) => {
            css::Value::px((length / zoom * 10000.0).round() / 10000.0)
        }
        css::Value::Calc(calc) => css::Value::Calc(Rc::new(calc.map(&|leaf| unzoomed(leaf, zoom)))),
        css::Value::Function(function) => {
            css::Value::function(function.name, each(&function.items))
        }
        css::Value::List(items) => css::Value::List(Rc::new(each(items))),
        _ => value.clone(),
    }
}

/// Puts the colour of the text where a value asks for it and whole addresses
/// where they were written in part.
pub fn settle_value(value: &css::Value, style: &css::style::Style) -> css::Value {
    use css::color::{Surroundings, resolve};
    match value {
        css::Value::Word(css::Word::CURRENTCOLOR) => style.get(Property::COLOR).clone(),
        css::Value::Color(_) => {
            let around = Surroundings {
                basis: None,
                current: style.color(),
                is_dark: false,
            };
            match resolve(value, &around) {
                Some(exact) => css::style::shown_color(value, exact),
                None => value.clone(),
            }
        }
        css::Value::Url(address) if address.text != css::asks::Asks::of(&address.full).0 => {
            css::Value::Url(Rc::new(css::value::Address {
                text: css::asks::Asks::of(&address.full).0.to_owned(),
                full: address.full.clone(),
            }))
        }
        css::Value::Function(function) => {
            let items = function.items.iter();
            css::Value::function(
                function.name,
                items.map(|item| settle_value(item, style)).collect(),
            )
        }
        css::Value::List(items) => css::Value::List(Rc::new(
            items.iter().map(|item| settle_value(item, style)).collect(),
        )),
        _ => value.clone(),
    }
}

/// Returns the values an element has.
fn computed_style(web: &Web, args: &[Value]) -> Result {
    let node = web.as_node(args[0]).expect("the interface was checked");
    let name = web.string(args[1]);
    let made = if name.starts_with(':') {
        let is_one = |key: &PseudoKey| match key {
            PseudoKey::Highlight(name) => name.is_some(),
            _ => true,
        };
        match PseudoKey::find(&name).filter(is_one) {
            Some(key) => StyleData::Computed(node, Some(key)),
            None => StyleData::None,
        }
    } else {
        StyleData::Computed(node, None)
    };
    let interface = Interface::named("CSSStyleProperties");
    Ok(web.new_exotic(interface, &STYLE, made).into())
}

/// Returns the data of a `MediaQueryList`.
fn query(object: &Obj) -> &QueryData {
    data::<QueryData>(object).expect("the interface was checked")
}

/// Reports whether media queries hold for the window of an object.
fn does_match(web: &Web, own: &QueryData) -> bool {
    let device: Device = web.device_for(Some(own.global));
    own.list.matches(&device)
}

impl Web {
    /// Tells programs whose media queries hold now or do not any more.
    pub fn tell_queries(&self, global: Obj) {
        let Some(scope) = self.scope_of(global) else {
            return;
        };
        let lists = scope.queries.borrow().clone();
        for list in lists {
            let own = query(&list);
            let now = does_match(self, own);
            if own.did_match.replace(now) != now {
                self.in_realm(scope.realm(), || {
                    let text = self.text(&own.list.to_string());
                    let fields = [("media", text), ("matches", now.into())];
                    let interface = Interface::named("MediaQueryListEvent");
                    let made = crate::event::new_event(self, interface, "change", 0, &fields);
                    crate::event::dispatch(self, list, made);
                });
            }
        }
    }
}

/// Writes a text as a name of CSS.
fn escape(text: &str) -> String {
    let mut out = String::new();
    css::value::write_name(&mut out, text);
    out
}

/// Registers a property for all documents of the window.
fn register(web: &Web, args: &[Value]) -> Result {
    let name = web.string(web.field(args[0], "name"));
    let syntax = web.string(web.field(args[0], "syntax"));
    let syntax = if syntax.is_empty() {
        "*".to_owned()
    } else {
        syntax
    };
    let is_inherited = web.field(args[0], "inherits") == Value::TRUE;
    let initial = web.field(args[0], "initialValue");
    let initial = initial.as_string().map(|text| text.to_string());
    if !name.starts_with("--") || name.len() < 3 {
        let message = "Custom property names must start with '--'.";
        return Err(web.fail_dom("SyntaxError", message));
    }
    let looks = web.looks(web.document());
    let atom = Atom::new(&name);
    if looks.styles.registry.borrow().contains_key(&atom) {
        let message = "The name provided has already been registered.";
        return Err(web.fail_dom("InvalidModificationError", message));
    }
    if !is_syntax(&syntax) {
        let message = "The syntax provided is not a valid custom property syntax.";
        return Err(web.fail_dom("SyntaxError", message));
    }
    let is_free = syntax.trim() == "*";
    let is_fine = match &initial {
        Some(text) => {
            let pieces = css::parse::split(text);
            let is_keyword = [
                "initial",
                "inherit",
                "unset",
                "revert",
                "revert-layer",
                "revert-rule",
            ]
            .iter()
            .any(|word| text.trim().eq_ignore_ascii_case(word));
            !is_keyword
                && css::parse::needs_element(&pieces) == Some(false)
                && css::register::matches(syntax.trim(), text)
                && css::register::is_independent(text)
        }
        None => is_free,
    };
    if !is_fine {
        let message = "The initial value provided is not valid for the syntax.";
        return Err(web.fail_dom("SyntaxError", message));
    }
    let device = looks.styles.device.get();
    let initial =
        initial.map(|text| css::register::compute_initial(syntax.trim(), text.trim(), &device));
    looks.styles.registry.borrow_mut().insert(
        atom,
        Registration {
            syntax: syntax.trim().to_owned(),
            is_inherited,
            initial,
        },
    );
    web.sheets_changed(web.document());
    Ok(Value::UNDEFINED)
}

/// Returns the text of a scope selector, or `null`.
fn scope_text(web: &Web, list: Option<String>) -> Result {
    Ok(web.optional(list.as_deref()))
}

/// The members.
pub const CLASSES: &[Class] = &[
    (
        "Window",
        &[
            call("getComputedStyle", |web, _, args| computed_style(web, args)),
            call("matchMedia", |web, this, args| {
                let made = QueryData {
                    list: MediaList::parse(&web.string(args[0])),
                    global: this,
                    did_match: Cell::new(false),
                };
                made.did_match.set(does_match(web, &made));
                let object = web.new_platform(Interface::named("MediaQueryList"), made);
                if let Some(scope) = web.scope_of(this) {
                    scope.queries.borrow_mut().push(object);
                }
                Ok(object.into())
            }),
        ],
    ),
    (
        "MediaQueryList",
        &[
            call("media", |web, this, _| {
                Ok(web.text(&query(&this).list.to_string()))
            }),
            call("matches", |web, this, _| {
                Ok(does_match(web, query(&this)).into())
            }),
            call("addListener", |web, this, args| {
                let add = web.get(this, web.key("addEventListener"))?;
                web.call(add, this.into(), &[web.text("change"), args[0]])
            }),
            call("removeListener", |web, this, args| {
                let remove = web.get(this, web.key("removeEventListener"))?;
                web.call(remove, this.into(), &[web.text("change"), args[0]])
            }),
        ],
    ),
    (
        "HTMLElement SVGElement MathMLElement",
        &[call("style", |web, this, _| {
            web.kept(this, "style", || {
                let interface = Interface::named("CSSStyleProperties");
                let made = StyleData::Inline(web.node(this));
                Ok(web.new_exotic(interface, &STYLE, made))
            })
        })],
    ),
    (
        "HTMLStyleElement HTMLLinkElement SVGStyleElement",
        &[call("sheet", |web, this, _| {
            Ok(web
                .sheet_object(web.node(this))
                .map_or(Value::NULL, Value::from))
        })],
    ),
    (
        "HTMLStyleElement SVGStyleElement",
        &[both(
            "disabled",
            |web, this, _| {
                let found = owned(web.node(this));
                Ok(found
                    .is_some_and(|owned| owned.sheet.is_disabled.get())
                    .into())
            },
            |web, this, args| {
                web.choose_sheet(web.node(this), args[0] == Value::TRUE);
                Ok(Value::UNDEFINED)
            },
        )],
    ),
    (
        "Document ShadowRoot",
        &[
            call("styleSheets", |web, this, _| sheet_list(web, this)),
            both(
                "adoptedStyleSheets",
                |web, this, _| adopted_view(web, this),
                set_adopted,
            ),
        ],
    ),
    (
        "StyleSheetList",
        &[
            call("length", |web, this, _| {
                Ok((SHEETS.count.expect("it is there"))(web, this).into())
            }),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as u32;
                let found = (SHEETS.item.expect("it is there"))(web, this, index);
                Ok(found.unwrap_or(Value::NULL))
            }),
        ],
    ),
    (
        "StyleSheet",
        &[
            call("type", |web, _, _| Ok(web.text("text/css"))),
            call("href", |web, this, _| {
                let own = sheet(&this);
                if let Some(outer) = own.rule
                    && let RuleKind::Import(_) = &rule(&outer).rule.kind
                {
                    let source = own.sheet.source.borrow();
                    return Ok(web.text(&source.base));
                }
                let href = own.owned.as_ref().and_then(|owned| owned.href.as_deref());
                Ok(web.optional(href))
            }),
            call("ownerNode", |web, this, _| {
                let own = sheet(&this);
                let owner = own.owner.filter(|node| {
                    owned(*node).is_some_and(|owned| Rc::ptr_eq(&owned.sheet, &own.sheet))
                });
                Ok(web.wrap_or_null(owner))
            }),
            call("parentStyleSheet", |_, this, _| {
                let parent = sheet(&this).rule.map(|outer| rule(&outer).sheet);
                Ok(parent.map_or(Value::NULL, Value::from))
            }),
            call("title", |web, this, _| {
                let title = sheet(&this)
                    .owned
                    .as_ref()
                    .map(|owned| owned.title.as_str());
                Ok(web.optional(title.filter(|title| !title.is_empty())))
            }),
            call("media", |web, this, _| media_list(web, this)),
            both(
                "disabled",
                |_, this, _| Ok(sheet(&this).sheet.is_disabled.get().into()),
                |web, this, args| {
                    sheet(&this).sheet.is_disabled.set(args[0] == Value::TRUE);
                    changed(web, this);
                    Ok(Value::UNDEFINED)
                },
            ),
        ],
    ),
    (
        "CSSStyleSheet",
        &[
            call(NEW, new_sheet),
            call("ownerRule", |_, this, _| {
                Ok(sheet(&this).rule.map_or(Value::NULL, Value::from))
            }),
            call("cssRules", |web, this, _| rule_list(web, this)),
            call("rules", |web, this, _| rule_list(web, this)),
            call("insertRule", |web, this, args| {
                let index = args[1].as_number().unwrap_or(0.0) as usize;
                insert_rule(web, this, &web.string(args[0]), index)
            }),
            call("deleteRule", |web, this, args| {
                delete_rule(web, this, args[0].as_number().unwrap_or(0.0) as usize)
            }),
            call("addRule", |web, this, args| {
                let text = |value: Value| {
                    if value.is_undefined() {
                        "undefined".to_owned()
                    } else {
                        web.string(value)
                    }
                };
                let rule = format!("{} {{ {} }}", text(args[0]), text(args[1]));
                let count = rules_in(this).len();
                let index = args[2].as_number().map_or(count, |index| index as usize);
                insert_rule(web, this, &rule, index)?;
                Ok(Value::int(-1))
            }),
            call("removeRule", |web, this, args| {
                delete_rule(web, this, args[0].as_number().unwrap_or(0.0) as usize)
            }),
            call("replaceSync", |web, this, args| {
                check_made(web, sheet(&this))?;
                replace_now(web, this, &web.string(args[0]));
                Ok(Value::UNDEFINED)
            }),
            call("replace", |web, this, args| {
                let own = sheet(&this);
                check_made(web, own)?;
                own.is_busy.set(true);
                let promise = web.new_promise();
                let text = web.string(args[0]);
                web.queue_task(vec![this.erase(), promise.erase()], move |web, held| {
                    let this: Obj = unsafe { gc::Gc::from_ptr(held[0].as_ptr().cast()) };
                    let promise: Obj = unsafe { gc::Gc::from_ptr(held[1].as_ptr().cast()) };
                    sheet(&this).is_busy.set(false);
                    replace_now(web, this, &text);
                    web.resolve_promise(promise, this.into());
                });
                Ok(promise.into())
            }),
        ],
    ),
    (
        "CSSRuleList",
        &[
            call("length", |web, this, _| {
                Ok((RULE_LIST.count.expect("it is there"))(web, this).into())
            }),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as u32;
                let found = (RULE_LIST.item.expect("it is there"))(web, this, index);
                Ok(found.unwrap_or(Value::NULL))
            }),
        ],
    ),
    (
        "MediaList",
        &[
            both(
                "mediaText",
                |web, this, _| {
                    let holder = data::<MediaData>(&this)
                        .expect("the interface was checked")
                        .0;
                    Ok(web.text(&with_media(holder, |media| media.borrow().to_string())))
                },
                |web, this, args| {
                    let read = MediaList::parse(&web.string(args[0]));
                    change_media(web, this, |media| *media = read);
                    Ok(Value::UNDEFINED)
                },
            ),
            call("length", |web, this, _| {
                Ok((MEDIA.count.expect("it is there"))(web, this).into())
            }),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as u32;
                let found = (MEDIA.item.expect("it is there"))(web, this, index);
                Ok(found.unwrap_or(Value::NULL))
            }),
            call("appendMedium", |web, this, args| {
                let read = MediaList::parse(&web.string(args[0]));
                if let [query] = &read.0[..] {
                    let text = query.to_string();
                    change_media(web, this, |media| {
                        if !media.0.iter().any(|known| known.to_string() == text) {
                            media.0.push(query.clone());
                        }
                    });
                }
                Ok(Value::UNDEFINED)
            }),
            call("deleteMedium", |web, this, args| {
                let text = MediaList::parse(&web.string(args[0])).to_string();
                let mut has_found = false;
                change_media(web, this, |media| {
                    let before = media.0.len();
                    media.0.retain(|known| known.to_string() != text);
                    has_found = media.0.len() < before;
                });
                if !has_found {
                    let message = "Failed to delete the medium.";
                    return Err(web.fail_dom("NotFoundError", message));
                }
                Ok(Value::UNDEFINED)
            }),
        ],
    ),
    (
        "CSSRule",
        &[
            both(
                "cssText",
                |web, this, _| Ok(web.text(&rule(&this).rule.text())),
                |_, _, _| Ok(Value::UNDEFINED),
            ),
            call("type", |_, this, _| Ok(number_of(&rule(&this).rule).into())),
            call("parentRule", |_, this, _| {
                let own = rule(&this);
                let parent = own.parent.filter(|_| !own.is_loose.get());
                Ok(parent.map_or(Value::NULL, Value::from))
            }),
            call("parentStyleSheet", |_, this, _| {
                let mut at = Some(this);
                while let Some(object) = at {
                    if rule(&object).is_loose.get() {
                        return Ok(Value::NULL);
                    }
                    at = rule(&object).parent;
                }
                Ok(rule(&this).sheet.into())
            }),
        ],
    ),
    (
        "CSSStyleRule CSSPageRule",
        &[both(
            "selectorText",
            |web, this, _| {
                let own = rule(&this);
                Ok(web.text(&match &own.rule.kind {
                    RuleKind::Style(selectors, _) => selectors.borrow().to_string(),
                    RuleKind::Page(selector, _) => selector.borrow().clone(),
                    _ => String::new(),
                }))
            },
            |web, this, args| {
                let own = rule(&this);
                let text = web.string(args[0]);
                match &own.rule.kind {
                    RuleKind::Style(selectors, _) => {
                        let sheet = sheet(&own.sheet).sheet.clone();
                        let read: Option<SelectorList> =
                            css::sheet::read_selectors(Some(&sheet), &own.rule, &text);
                        if let Some(read) = read {
                            *selectors.borrow_mut() = Rc::new(read);
                            follow_selectors(&sheet, &own.rule);
                            changed(web, this);
                        }
                    }
                    RuleKind::Page(selector, _) => {
                        if let Some(read) = css::sheet::page_selector(&text) {
                            *selector.borrow_mut() = read;
                        }
                    }
                    _ => {}
                }
                Ok(Value::UNDEFINED)
            },
        )],
    ),
    (
        "CSSStyleRule CSSPageRule CSSNestedDeclarations CSSFontFaceRule CSSKeyframeRule CSSMarginRule CSSPositionTryRule",
        &[call("style", |web, this, _| rule_style(web, this))],
    ),
    (
        "CSSStyleRule CSSGroupingRule CSSKeyframesRule",
        &[call("cssRules", |web, this, _| rule_list(web, this))],
    ),
    (
        "CSSStyleRule CSSGroupingRule",
        &[
            call("insertRule", |web, this, args| {
                let index = args[1].as_number().unwrap_or(0.0) as usize;
                insert_rule(web, this, &web.string(args[0]), index)
            }),
            call("deleteRule", |web, this, args| {
                delete_rule(web, this, args[0].as_number().unwrap_or(0.0) as usize)
            }),
        ],
    ),
    (
        "CSSConditionRule CSSMediaRule CSSSupportsRule CSSContainerRule",
        &[
            call("conditionText", |web, this, _| {
                Ok(web.text(&condition_text(&rule(&this).rule)))
            }),
            call("matches", |web, this, _| {
                let own = rule(&this);
                let device = web.device_for(web.global_for(document_for(this)));
                Ok(match &own.rule.kind {
                    RuleKind::Supports(_, holds) => (*holds).into(),
                    RuleKind::Media(media) => media.borrow().matches(&device).into(),
                    _ => Value::FALSE,
                })
            }),
        ],
    ),
    (
        "CSSMediaRule CSSImportRule",
        &[call("media", |web, this, _| media_list(web, this))],
    ),
    (
        "CSSContainerRule",
        &[
            call("containerName", |web, this, _| {
                let own = rule(&this);
                Ok(web.text(match &own.rule.kind {
                    RuleKind::Container(queries) if queries.len() == 1 => {
                        queries[0].name.map_or("", |name| name.as_str())
                    }
                    _ => "",
                }))
            }),
            call("containerQuery", |web, this, _| {
                let own = rule(&this);
                Ok(web.text(&match &own.rule.kind {
                    RuleKind::Container(queries) if queries.len() == 1 => queries[0]
                        .condition
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                    _ => String::new(),
                }))
            }),
            call("conditions", |web, this, _| {
                web.kept(this, "conditions", || {
                    let own = rule(&this);
                    let RuleKind::Container(queries) = &own.rule.kind else {
                        return Ok(web.new_array(&[]));
                    };
                    let list = web.new_array(&[]);
                    for (index, query) in queries.iter().enumerate() {
                        let made = web.new_object();
                        let name = query.name.map_or("", |name| name.as_str());
                        let condition = query.condition.as_ref().map(ToString::to_string);
                        web.put(made, web.key("name"), web.text(name), Attributes::ALL);
                        let text = web.text(&condition.unwrap_or_default());
                        web.put(made, web.key("query"), text, Attributes::ALL);
                        web.set(list, Key::index(index as u32), made.into(), list.into())?;
                    }
                    Ok(list)
                })
            }),
        ],
    ),
    (
        "CSSImportRule",
        &[
            call("href", |web, this, _| {
                let own = rule(&this);
                Ok(match &own.rule.kind {
                    RuleKind::Import(import) => web.text(&import.text),
                    _ => Value::NULL,
                })
            }),
            call("styleSheet", |web, this, _| {
                let own = rule(&this);
                let RuleKind::Import(import) = &own.rule.kind else {
                    return Ok(Value::NULL);
                };
                let Some(found) = import.sheet.borrow().clone() else {
                    return Ok(Value::NULL);
                };
                web.kept(this, "styleSheet", || {
                    let made = SheetData {
                        sheet: found,
                        owner: None,
                        owned: None,
                        rule: Some(this),
                        document: document_for(this),
                        is_made: false,
                        is_busy: Cell::new(false),
                        rules: RefCell::default(),
                    };
                    Ok(web.new_platform(Interface::named("CSSStyleSheet"), made))
                })
            }),
            call("layerName", |web, this, _| {
                let own = rule(&this);
                Ok(match &own.rule.kind {
                    RuleKind::Import(import) => web.optional(import.layer.as_deref()),
                    _ => Value::NULL,
                })
            }),
            call("supportsText", |web, this, _| {
                let own = rule(&this);
                let text = match &own.rule.kind {
                    RuleKind::Import(import) => import.supports.as_ref().map(|(condition, _)| {
                        let text = condition.to_string();
                        let is_group = matches!(
                            condition,
                            css::condition::Condition::And(_) | css::condition::Condition::Or(_)
                        );
                        let inner = text
                            .strip_prefix('(')
                            .and_then(|text| text.strip_suffix(')'));
                        match inner {
                            Some(inner) if !is_group => inner.to_owned(),
                            _ => text,
                        }
                    }),
                    _ => None,
                };
                Ok(web.optional(text.as_deref()))
            }),
        ],
    ),
    (
        "CSSNamespaceRule",
        &[
            call("namespaceURI", |web, this, _| {
                let own = rule(&this);
                Ok(web.text(match &own.rule.kind {
                    RuleKind::Namespace(_, address) => address,
                    _ => "",
                }))
            }),
            call("prefix", |web, this, _| {
                let own = rule(&this);
                Ok(web.text(match &own.rule.kind {
                    RuleKind::Namespace(Some(prefix), _) => prefix.as_str(),
                    _ => "",
                }))
            }),
        ],
    ),
    (
        "CSSLayerBlockRule",
        &[call("name", |web, this, _| {
            let own = rule(&this);
            Ok(web.text(match &own.rule.kind {
                RuleKind::Layer(Some(name)) => name,
                _ => "",
            }))
        })],
    ),
    (
        "CSSLayerStatementRule",
        &[call("nameList", |web, this, _| {
            web.kept(this, "nameList", || {
                let own = rule(&this);
                let names: Vec<Value> = match &own.rule.kind {
                    RuleKind::LayerNames(names) => {
                        names.iter().map(|name| web.text(name)).collect()
                    }
                    _ => Vec::new(),
                };
                Ok(web.new_array(&names))
            })
        })],
    ),
    (
        "CSSScopeRule",
        &[
            call("start", |web, this, _| {
                let own = rule(&this);
                let RuleKind::Scope(start, _) = &own.rule.kind else {
                    return Ok(Value::NULL);
                };
                scope_text(web, start.as_ref().map(ToString::to_string))
            }),
            call("end", |web, this, _| {
                let own = rule(&this);
                let RuleKind::Scope(_, end) = &own.rule.kind else {
                    return Ok(Value::NULL);
                };
                scope_text(web, end.as_ref().map(ToString::to_string))
            }),
        ],
    ),
    (
        "CSSKeyframesRule",
        &[
            both(
                "name",
                |web, this, _| {
                    let own = rule(&this);
                    Ok(web.text(match &own.rule.kind {
                        RuleKind::Keyframes(name) => name.borrow().as_str(),
                        _ => "",
                    }))
                },
                |web, this, args| {
                    if let RuleKind::Keyframes(name) = &rule(&this).rule.kind {
                        *name.borrow_mut() = Atom::new(&web.string(args[0]));
                        changed(web, this);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            call("length", |_, this, _| {
                Ok((rules_in(this).len() as u32).into())
            }),
            call("appendRule", |web, this, args| {
                let text = format!("@keyframes a {{ {} }}", web.string(args[0]));
                let read = Sheet::parse(Source {
                    text,
                    ..Source::default()
                });
                let outer = read.rules.borrow().first().cloned();
                let own = rule(&this);
                if let Some(outer) = outer
                    && let [made] = &outer.rules.borrow()[..]
                {
                    *made.parent.borrow_mut() = Rc::downgrade(&own.rule);
                    own.rule.rules.borrow_mut().push(made.clone());
                    changed(web, this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("deleteRule", |web, this, args| {
                if let Some(at) = find_keyframe(this, &web.string(args[0])) {
                    let own = rule(&this);
                    let removed = own.rule.rules.borrow_mut().remove(at);
                    forget(sheet(&own.sheet), &removed);
                    changed(web, this);
                }
                Ok(Value::UNDEFINED)
            }),
            call("findRule", |web, this, args| {
                let found = find_keyframe(this, &web.string(args[0]));
                let object = found.and_then(|at| rule_at(web, this, at as u32));
                Ok(object.unwrap_or(Value::NULL))
            }),
        ],
    ),
    (
        "CSSKeyframeRule",
        &[both(
            "keyText",
            |web, this, _| {
                let own = rule(&this);
                Ok(web.text(&match &own.rule.kind {
                    RuleKind::Keyframe(places, _) => css::sheet::keyframe_text(&places.borrow()),
                    _ => String::new(),
                }))
            },
            |web, this, args| {
                let Some(read) = css::sheet::keyframe_places(&web.string(args[0])) else {
                    return Err(web.fail_dom("SyntaxError", "The key is not valid."));
                };
                if let RuleKind::Keyframe(places, _) = &rule(&this).rule.kind {
                    *places.borrow_mut() = read;
                    changed(web, this);
                }
                Ok(Value::UNDEFINED)
            },
        )],
    ),
    (
        "CSSMarginRule",
        &[call("name", |web, this, _| {
            let own = rule(&this);
            Ok(web.text(match &own.rule.kind {
                RuleKind::Margin(name, _) => name,
                _ => "",
            }))
        })],
    ),
    (
        "CSSPropertyRule",
        &[
            call("name", |web, this, _| {
                let own = rule(&this);
                Ok(web.text(match &own.rule.kind {
                    RuleKind::Property(name, _) => name.as_str(),
                    _ => "",
                }))
            }),
            call("syntax", |web, this, _| {
                let own = rule(&this);
                let found = descriptors_of(&own.rule).and_then(|list| {
                    let list = list.borrow();
                    let found = list.iter().find(|(name, _)| &**name == "syntax");
                    css::cascade::unquote(&found?.1)
                });
                let found = found.filter(|syntax| css::register::is_syntax(syntax));
                Ok(web.text(found.as_deref().unwrap_or("*")))
            }),
            call("inherits", |web, this, _| {
                let value = descriptor(web, this, "inherits")?;
                Ok((!web.string(value).eq_ignore_ascii_case("false")).into())
            }),
            call("initialValue", |web, this, _| {
                let value = descriptor(web, this, "initial-value")?;
                let text = web.string(value);
                Ok(if text.is_empty() { Value::NULL } else { value })
            }),
        ],
    ),
    (
        "CSSCounterStyleRule",
        &[
            both(
                "name",
                |web, this, _| {
                    let own = rule(&this);
                    Ok(web.text(match &own.rule.kind {
                        RuleKind::CounterStyle(name, _) => name.borrow().as_str(),
                        _ => "",
                    }))
                },
                |web, this, args| {
                    let text = web.string(args[0]);
                    let is_name = css::sheet::keyframes_name(&text).is_some();
                    if let RuleKind::CounterStyle(name, _) = &rule(&this).rule.kind
                        && is_name
                    {
                        *name.borrow_mut() = Atom::new(&text);
                        changed(web, this);
                    }
                    Ok(Value::UNDEFINED)
                },
            ),
            both(
                "system",
                |web, this, _| descriptor(web, this, "system"),
                |web, this, args| set_descriptor(web, this, "system", args[0]),
            ),
            both(
                "symbols",
                |web, this, _| descriptor(web, this, "symbols"),
                |web, this, args| set_descriptor(web, this, "symbols", args[0]),
            ),
            both(
                "additiveSymbols",
                |web, this, _| descriptor(web, this, "additive-symbols"),
                |web, this, args| set_descriptor(web, this, "additive-symbols", args[0]),
            ),
            both(
                "negative",
                |web, this, _| descriptor(web, this, "negative"),
                |web, this, args| set_descriptor(web, this, "negative", args[0]),
            ),
            both(
                "prefix",
                |web, this, _| descriptor(web, this, "prefix"),
                |web, this, args| set_descriptor(web, this, "prefix", args[0]),
            ),
            both(
                "suffix",
                |web, this, _| descriptor(web, this, "suffix"),
                |web, this, args| set_descriptor(web, this, "suffix", args[0]),
            ),
            both(
                "range",
                |web, this, _| descriptor(web, this, "range"),
                |web, this, args| set_descriptor(web, this, "range", args[0]),
            ),
            both(
                "pad",
                |web, this, _| descriptor(web, this, "pad"),
                |web, this, args| set_descriptor(web, this, "pad", args[0]),
            ),
            both(
                "speakAs",
                |web, this, _| descriptor(web, this, "speak-as"),
                |web, this, args| set_descriptor(web, this, "speak-as", args[0]),
            ),
            both(
                "fallback",
                |web, this, _| descriptor(web, this, "fallback"),
                |web, this, args| set_descriptor(web, this, "fallback", args[0]),
            ),
        ],
    ),
    (
        "CSSFontPaletteValuesRule CSSPositionTryRule",
        &[
            call("name", |web, this, _| {
                let own = rule(&this);
                Ok(web.text(match &own.rule.kind {
                    RuleKind::FontPalette(name, _) | RuleKind::PositionTry(name, _) => {
                        name.as_str()
                    }
                    _ => "",
                }))
            }),
            call("fontFamily", |web, this, _| {
                descriptor(web, this, "font-family")
            }),
            call("basePalette", |web, this, _| {
                descriptor(web, this, "base-palette")
            }),
            call("overrideColors", |web, this, _| {
                descriptor(web, this, "override-colors")
            }),
        ],
    ),
    (
        "CSSFontFeatureValuesRule",
        &[call("fontFamily", |web, this, _| {
            let own = rule(&this);
            Ok(web.text(match &own.rule.kind {
                RuleKind::FontFeatures(name, _) => name,
                _ => "",
            }))
        })],
    ),
    (
        "CSSViewTransitionRule",
        &[
            call("navigation", |web, this, _| {
                descriptor(web, this, "navigation")
            }),
            call("types", |web, this, _| {
                web.kept(this, "types", || {
                    let value = descriptor(web, this, "types")?;
                    let text = web.string(value);
                    let words = css::descriptor::transition_types(&text).unwrap_or_default();
                    let words: Vec<Value> = words.iter().map(|word| web.text(word)).collect();
                    let list = web.new_array(&words);
                    web.freeze(list);
                    Ok(list)
                })
            }),
        ],
    ),
    (
        "CSSStyleDeclaration",
        &[
            both(
                "cssText",
                |web, this, _| {
                    let own = style(&this);
                    if let StyleData::Rule(object) = own
                        && let Some(list) = descriptors_of(&rule(object).rule)
                    {
                        let list = list.borrow();
                        let texts: Vec<String> = list
                            .iter()
                            .map(|(name, value)| format!("{name}: {value};"))
                            .collect();
                        return Ok(web.text(&texts.join(" ")));
                    }
                    let block = block_of(web, own);
                    Ok(web.text(&block.map(|block| block.get().write()).unwrap_or_default()))
                },
                |web, this, args| {
                    let own = style(&this);
                    check_writable(web, own)?;
                    let base = base_of(web, own);
                    let context = css::parse::Context {
                        base: &base,
                        is_quirky: matches!(own, StyleData::Inline(node) if is_quirky(node.owner())),
                    };
                    let text = web.string(args[0]);
                    let read = Block::parse(&css::preprocess(&text), context);
                    edit(web, own, |block| {
                        *block = read;
                        true
                    });
                    Ok(Value::UNDEFINED)
                },
            ),
            call("length", |web, this, _| Ok(count(web, this).into())),
            call("item", |web, this, args| {
                let index = args[0].as_number().unwrap_or(0.0) as usize;
                Ok(web.text(&item(web, this, index).unwrap_or_default()))
            }),
            call("getPropertyValue", |web, this, args| {
                Ok(web.text(&value_of(web, this, &web.string(args[0]))))
            }),
            call("getPropertyPriority", |web, this, args| {
                let block = block_of(web, style(&this));
                let target = Target::find(&web.string(args[0]));
                let is_important = match (block, target) {
                    (Some(block), Some(target)) => block.get().is_important(target),
                    _ => false,
                };
                Ok(web.text(if is_important { "important" } else { "" }))
            }),
            call("setProperty", |web, this, args| {
                let priority = web.string(args[2]);
                let is_important = priority.eq_ignore_ascii_case("important");
                check_writable(web, style(&this))?;
                let value = web.string(args[1]);
                if !priority.is_empty() && !is_important && !value.is_empty() {
                    return Ok(Value::UNDEFINED);
                }
                set_value(web, this, &web.string(args[0]), &value, is_important)?;
                Ok(Value::UNDEFINED)
            }),
            call("removeProperty", |web, this, args| {
                check_writable(web, style(&this))?;
                let name = web.string(args[0]);
                let before = value_of(web, this, &name);
                set_value(web, this, &name, "", false)?;
                Ok(web.text(&before))
            }),
            call("parentRule", |_, this, _| {
                Ok(match style(&this) {
                    StyleData::Rule(rule) => (*rule).into(),
                    _ => Value::NULL,
                })
            }),
        ],
    ),
    (
        "CSS",
        &[
            call("supports", |web, _, args| {
                let first = web.string(args[0]);
                Ok(if args.len() < 2 || args[1].is_undefined() {
                    css::condition::supports(&first).into()
                } else {
                    let value = web.string(args[1]);
                    css::condition::supports_declaration(&first, &value).into()
                })
            }),
            call("escape", |web, _, args| {
                Ok(web.text(&escape(&web.string(args[0]))))
            }),
            call("registerProperty", |web, _, args| register(web, args)),
        ],
    ),
];
