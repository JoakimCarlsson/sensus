//! Selectors, Level 4: their parts and how they are parsed.

use crate::stage::{Part, PartTest};
use crate::token::{Token, Tokenizer, preprocess};
use dom::{Atom, Namespace};
use std::ops::{Add, AddAssign};
use std::rc::Rc;

/// How specific a selector is: ids, then classes, then names.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub struct Specificity(pub u32);

impl Specificity {
    /// One id.
    pub const ID: Specificity = Specificity(1 << 20);
    /// One class, attribute or pseudo-class.
    pub const CLASS: Specificity = Specificity(1 << 10);
    /// One element name or pseudo-element.
    pub const NAME: Specificity = Specificity(1);
}

impl Add for Specificity {
    type Output = Specificity;

    fn add(self, other: Specificity) -> Specificity {
        Specificity(self.0.saturating_add(other.0))
    }
}

impl AddAssign for Specificity {
    fn add_assign(&mut self, other: Specificity) {
        *self = *self + other;
    }
}

/// How two compounds of a selector relate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Combinator {
    /// A space.
    Descendant,
    /// `>`
    Child,
    /// `+`
    Next,
    /// `~`
    Later,
}

/// How an attribute is compared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Comparison {
    /// It only has to be there.
    Exists,
    /// `=`
    Equal,
    /// `~=`
    Word,
    /// `|=`
    Dash,
    /// `^=`
    Prefix,
    /// `$=`
    Suffix,
    /// `*=`
    Substring,
}

/// Whether letter case matters in an attribute value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaseRule {
    /// As the document language has it for the attribute.
    Usual,
    /// `i`: it does not matter.
    Ignore,
    /// `s`: it matters.
    Exact,
}

/// Which namespace a name is in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NamespaceRule {
    /// Any, because nothing was written.
    Any,
    /// Any, written as `*|` although there is a default.
    Every,
    /// The one with a prefix, which is empty for no namespace.
    Prefixed(Atom, Namespace),
    /// This one.
    Only(Namespace),
}

/// A name as written and in lower case, for elements and attributes of HTML.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Name {
    /// As written.
    pub exact: Atom,
    /// In lower case.
    pub lower: Atom,
}

/// A test for an attribute.
#[derive(Clone, PartialEq, Debug)]
pub struct AttributeTest {
    /// The namespace of the attribute.
    pub namespace: NamespaceRule,
    /// The name of the attribute.
    pub name: Name,
    /// How the value is compared.
    pub comparison: Comparison,
    /// What it is compared with.
    pub value: Box<str>,
    /// Whether letter case matters.
    pub case: CaseRule,
}

/// The arguments of `:nth-child()` and its relatives.
#[derive(Clone, PartialEq, Debug)]
pub struct Nth {
    /// The step.
    pub step: i32,
    /// The offset.
    pub offset: i32,
    /// Whether counting starts at the last sibling.
    pub from_end: bool,
    /// Whether only siblings with the same name count.
    pub of_type: bool,
    /// Which siblings count, if not all.
    pub of: Option<SelectorList>,
    /// Whether it was written with a name of its own, such as `:last-child`.
    pub is_named: bool,
}

/// Lists the states of elements with their names.
macro_rules! states {
    ($($(#[$doc:meta])* $variant:ident $name:literal)*) => {
        /// A state of an element that a pseudo-class tests.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum State { $($(#[$doc])* $variant),* }

        impl State {
            /// Returns the state with a name in lower case.
            pub fn from_name(name: &str) -> Option<State> {
                match name {
                    $($name => Some(State::$variant),)*
                    "-webkit-autofill" => Some(State::Autofill),
                    "-webkit-full-screen" => Some(State::Fullscreen),
                    _ => None,
                }
            }

            /// Returns the name of the state.
            pub fn name(self) -> &'static str {
                match self { $(State::$variant => $name),* }
            }
        }
    };
}

states! {
    /// The mouse button is pressed on it.
    Active "active"
    /// It has a view transition that is not over.
    ActiveViewTransition "active-view-transition"
    /// It is a link.
    AnyLink "any-link"
    /// It is the only group of a view transition.
    OnlyChild "only-child"
    /// The browser filled it in.
    Autofill "autofill"
    /// It is checked or selected.
    Checked "checked"
    /// It is the default of its group.
    Default "default"
    /// Its custom element is defined.
    Defined "defined"
    /// It cannot be used.
    Disabled "disabled"
    /// It can be used.
    Enabled "enabled"
    /// It has the focus.
    Focus "focus"
    /// It has the focus and should show it.
    FocusVisible "focus-visible"
    /// It or something in it has the focus.
    FocusWithin "focus-within"
    /// It fills the screen.
    Fullscreen "fullscreen"
    /// It is a part of a cue whose time has not come yet.
    Future "future"
    /// It is a slot that shows something.
    HasSlotted "has-slotted"
    /// The mouse is over it.
    Hover "hover"
    /// Its value is within its limits.
    InRange "in-range"
    /// It is neither checked nor unchecked.
    Indeterminate "indeterminate"
    /// Its value breaks a rule.
    Invalid "invalid"
    /// It is a link that was not visited.
    Link "link"
    /// It is a modal dialog.
    Modal "modal"
    /// It is open.
    Open "open"
    /// It can stay empty.
    Optional "optional"
    /// Its value is outside its limits.
    OutOfRange "out-of-range"
    /// It shows its placeholder.
    PlaceholderShown "placeholder-shown"
    /// It is a popover that is shown.
    PopoverOpen "popover-open"
    /// It is a part of a cue whose time is over.
    Past "past"
    /// It is media that would play but waits for data.
    Buffering "buffering"
    /// It is media that makes no sound.
    Muted "muted"
    /// It is media that does not play.
    Paused "paused"
    /// It is media that plays.
    Playing "playing"
    /// It is media whose position is being changed.
    Seeking "seeking"
    /// It is media that waits for data that stopped coming.
    Stalled "stalled"
    /// It is media whose volume cannot be changed.
    VolumeLocked "volume-locked"
    /// It cannot be edited.
    ReadOnly "read-only"
    /// It can be edited.
    ReadWrite "read-write"
    /// It must be filled in.
    Required "required"
    /// The address points at it.
    Target "target"
    /// It is a scroll marker after the one of what is seen now.
    TargetAfter "target-after"
    /// It is a scroll marker before the one of what is seen now.
    TargetBefore "target-before"
    /// It is the scroll marker of what is seen now.
    TargetCurrent "target-current"
    /// Its value breaks a rule and the user touched it.
    UserInvalid "user-invalid"
    /// Its value breaks no rule and the user touched it.
    UserValid "user-valid"
    /// Its value breaks no rule.
    Valid "valid"
    /// It is a link that was visited.
    Visited "visited"
}

/// One test of a compound.
#[derive(Clone, PartialEq, Debug)]
pub enum Simple {
    /// `*`, or a namespace alone.
    Any(NamespaceRule),
    /// An element name.
    Name(NamespaceRule, Name),
    /// `#id`
    Id(Atom),
    /// `.class`
    Class(Atom),
    /// `[attribute]`
    Attribute(Box<AttributeTest>),
    /// A state such as `:hover`.
    State(State),
    /// `:root`
    Root,
    /// `:empty`
    Empty,
    /// `:scope`, and `&` outside of nested rules.
    Scope,
    /// `:nth-child()` and its relatives.
    Nth(Box<Nth>),
    /// `:only-child`, or `:only-of-type` if set.
    Only(bool),
    /// `&` in a nested rule: the selectors of the rule around it.
    Parent(SelectorList),
    /// `&` where no rule is around: the scoping root, without weight.
    Nesting,
    /// The scoping root that a relative selector leaves out.
    Implied,
    /// `:is()`
    Is(SelectorList),
    /// `:where()`
    Where(SelectorList),
    /// `:not()`
    Not(SelectorList),
    /// `:has()`; every selector in the list starts at an [`Simple::Anchor`].
    Has(Rc<SelectorList>),
    /// The element that `:has()` is tested for.
    Anchor,
    /// `:lang()`
    Lang(Box<[Box<str>]>),
    /// `:dir()`, and whether it asks for right to left.
    Dir(bool),
    /// `:dir()` with another keyword, which matches nothing.
    DirOther(Box<str>),
    /// `:host`, `:host()`
    Host(Option<SelectorList>),
    /// `:host-context()`
    HostContext(SelectorList),
    /// `:heading`, and `:heading()` with the levels it asks for.
    Heading(Box<[i32]>),
    /// `:state()`
    Custom(Atom),
    /// `:active-view-transition-type()`
    TransitionType(Box<[Atom]>),
}

/// Tests that one element has to pass.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Compound(pub Box<[Simple]>);

/// The part of an element or its surroundings that a selector ends with.
#[derive(Clone, PartialEq, Debug)]
pub enum PseudoElement {
    /// `::before`
    Before,
    /// `::after`
    After,
    /// `::marker`
    Marker,
    /// `::placeholder`
    Placeholder,
    /// `::first-line`
    FirstLine,
    /// `::first-letter`
    FirstLetter,
    /// `::selection`
    Selection,
    /// `::backdrop`
    Backdrop,
    /// `::file-selector-button`
    FileSelectorButton,
    /// `::details-content`
    DetailsContent,
    /// `::slotted()`, and the pseudo-element of the slotted element after it.
    Slotted(Compound, Option<Box<PseudoElement>>),
    /// `::part()`
    Part(Box<PartSelector>),
    /// `::cue()`
    Cue(Box<[Compound]>),
    /// `::highlight()` with the name programs gave it, or for all names.
    Highlight(Option<Atom>),
    /// A part of a view transition, with the groups it is for unless it is
    /// that around all of them.
    Transition(Part, Option<Box<PartTest>>),
    /// One that is valid but never rendered here.
    Other(Atom),
}

impl PseudoElement {
    /// Returns nothing for pseudo-elements that are no part of a view
    /// transition, and else whether it takes an argument.
    fn transition_part(&self) -> Option<bool> {
        match self {
            PseudoElement::Transition(_, test) => Some(test.is_some()),
            _ => None,
        }
    }
}

/// What a selector says after `::part(`.
#[derive(Clone, PartialEq, Debug)]
pub struct PartSelector {
    /// The names the part has to have.
    pub names: Box<[Atom]>,
    /// The pseudo-classes the part has to match.
    pub tests: Vec<Simple>,
    /// The pseudo-element of the part.
    pub inner: Option<PseudoElement>,
}

/// Compounds joined by combinators.
#[derive(Clone, PartialEq, Debug)]
pub struct Selector {
    /// The compounds, the last one first, each with the combinator between it
    /// and the one before it in the source.
    pub parts: Box<[(Compound, Combinator)]>,
    /// The pseudo-element at the end.
    pub pseudo: Option<PseudoElement>,
    /// States tested on the pseudo-element.
    pub pseudo_states: Box<[State]>,
    /// How specific the selector is.
    pub specificity: Specificity,
}

/// Selectors separated by commas.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SelectorList(pub Box<[Selector]>);

impl SelectorList {
    /// Parses a list outside of a style sheet, as `querySelector` takes it.
    /// Returns nothing if any selector is invalid.
    pub fn parse(text: &str) -> Option<SelectorList> {
        let text = preprocess(text);
        let tokens: Vec<Token> = Tokenizer::new(&text).collect();
        SelectorList::from_tokens(&tokens, &Namespaces::default(), None)
    }

    /// Parses a list from the tokens in front of a style rule. `parent` holds
    /// the selectors of the rule around it, which `&` stands for.
    pub fn from_tokens(
        tokens: &[Token],
        namespaces: &Namespaces,
        parent: Option<&SelectorList>,
    ) -> Option<SelectorList> {
        let mut parser = Parser {
            tokens,
            at: 0,
            namespaces,
            parent,
            in_has: false,
            has_dropped: false,
        };
        let list = parser.list(parent.is_some())?;
        (parser.at == tokens.len()).then_some(list)
    }

    /// Reports whether `@supports selector()` holds: the text has to be one
    /// selector that nothing is left out of, and no pseudo-element that is
    /// only let through for old pages.
    pub fn is_supported_selector(tokens: &[Token], namespaces: &Namespaces) -> bool {
        let mut parser = Parser {
            tokens,
            at: 0,
            namespaces,
            parent: None,
            in_has: false,
            has_dropped: false,
        };
        let list = parser.list(false);
        !parser.has_dropped
            && parser.at == tokens.len()
            && list.is_some_and(|list| {
                let is_unknown = |pseudo: &PseudoElement| {
                    matches!(pseudo, PseudoElement::Other(name) if name.as_str().starts_with("-webkit-"))
                };
                list.0.len() == 1 && !list.0[0].pseudo.as_ref().is_some_and(is_unknown)
            })
    }

    /// Parses the selectors of a rule in `@scope`, which may start with a
    /// combinator that follows the scoping root.
    pub fn scoped(tokens: &[Token], namespaces: &Namespaces) -> Option<SelectorList> {
        let mut parser = Parser {
            tokens,
            at: 0,
            namespaces,
            parent: None,
            in_has: false,
            has_dropped: false,
        };
        let list = parser.list(true)?;
        (parser.at == tokens.len()).then_some(list)
    }

    /// Returns the highest specificity in the list.
    pub fn specificity(&self) -> Specificity {
        let all = self.0.iter().map(|selector| selector.specificity);
        all.max().unwrap_or_default()
    }
}

/// The namespaces a style sheet declares.
#[derive(Clone, Default, Debug)]
pub struct Namespaces {
    /// The one for names without a prefix.
    pub default: Option<Namespace>,
    /// The others by prefix.
    pub prefixes: Vec<(Atom, Namespace)>,
}

/// Returns the specificity of one test.
fn specificity_of(simple: &Simple) -> Specificity {
    match simple {
        Simple::Any(_) | Simple::Where(_) | Simple::Anchor | Simple::Nesting | Simple::Implied => {
            Specificity::default()
        }
        Simple::Name(..) => Specificity::NAME,
        Simple::Id(_) => Specificity::ID,
        Simple::Has(list) => list.specificity(),
        Simple::Is(list) | Simple::Not(list) | Simple::Parent(list) => list.specificity(),
        Simple::Host(Some(list)) | Simple::HostContext(list) => {
            Specificity::CLASS + list.specificity()
        }
        Simple::Nth(nth) => {
            let of = nth.of.as_ref().map(SelectorList::specificity);
            Specificity::CLASS + of.unwrap_or_default()
        }
        _ => Specificity::CLASS,
    }
}

/// Reads selectors from tokens.
struct Parser<'t, 'a> {
    /// The tokens.
    tokens: &'t [Token<'a>],
    /// Index of the next token.
    at: usize,
    /// Declared namespaces.
    namespaces: &'t Namespaces,
    /// The selectors that `&` stands for.
    parent: Option<&'t SelectorList>,
    /// Whether this is inside `:has()`, which cannot contain another.
    in_has: bool,
    /// Whether a forgiving list has left a selector out.
    has_dropped: bool,
}

/// Reports whether a pseudo-element can be written with one colon.
fn is_old_pseudo_element(name: &str) -> bool {
    matches!(name, "before" | "after" | "first-line" | "first-letter")
}

impl<'t, 'a> Parser<'t, 'a> {
    /// Returns the next token.
    fn peek(&self) -> Option<&'t Token<'a>> {
        self.tokens.get(self.at)
    }

    /// Takes the next token if it is the given one.
    fn eat(&mut self, token: &Token) -> bool {
        let found = self.peek() == Some(token);
        self.at += usize::from(found);
        found
    }

    /// Skips spaces. Returns whether there were any.
    fn skip_space(&mut self) -> bool {
        let start = self.at;
        while self.eat(&Token::Whitespace) {}
        self.at > start
    }

    /// Takes a name.
    fn ident(&mut self) -> Option<&'t str> {
        match self.peek() {
            Some(Token::Ident(name)) => {
                self.at += 1;
                Some(name)
            }
            _ => None,
        }
    }

    /// Reports whether a list ends here.
    fn at_end(&self) -> bool {
        matches!(self.peek(), None | Some(Token::ParenClose))
    }

    /// Reads selectors up to the end or a closing parenthesis. `relative`
    /// allows them to start with a combinator, as in nested rules.
    fn list(&mut self, relative: bool) -> Option<SelectorList> {
        let mut selectors = Vec::with_capacity(1);
        loop {
            selectors.push(self.selector(relative)?);
            if self.at_end() {
                return Some(SelectorList(selectors.into()));
            }
            if !self.eat(&Token::Comma) {
                return None;
            }
        }
    }

    /// Reads selectors up to a closing parenthesis and leaves out those that
    /// are invalid.
    fn forgiving_list(&mut self) -> SelectorList {
        let mut selectors = Vec::new();
        loop {
            let start = self.at;
            match self.selector(false) {
                Some(selector)
                    if selector.pseudo.is_none()
                        && (self.at_end() || self.peek() == Some(&Token::Comma)) =>
                {
                    selectors.push(selector);
                }
                _ => {
                    self.has_dropped = true;
                    self.at = start;
                    self.skip_argument();
                }
            }
            if !self.eat(&Token::Comma) {
                return SelectorList(selectors.into());
            }
        }
    }

    /// Skips to the next comma or closing parenthesis on this level.
    fn skip_argument(&mut self) {
        let mut depth = 0;
        while let Some(token) = self.peek() {
            match token {
                Token::ParenOpen | Token::Function(_) | Token::SquareOpen | Token::CurlyOpen => {
                    depth += 1;
                }
                Token::Comma | Token::ParenClose if depth == 0 => return,
                Token::ParenClose | Token::SquareClose | Token::CurlyClose => depth -= 1,
                _ => {}
            }
            self.at += 1;
        }
    }

    /// Takes a combinator with the spaces around it.
    fn combinator(&mut self) -> Option<Combinator> {
        let space = self.skip_space();
        let found = match self.peek() {
            Some(Token::Delim('>')) => Combinator::Child,
            Some(Token::Delim('+')) => Combinator::Next,
            Some(Token::Delim('~')) => Combinator::Later,
            None | Some(Token::Comma | Token::ParenClose) => return None,
            _ => return space.then_some(Combinator::Descendant),
        };
        self.at += 1;
        self.skip_space();
        Some(found)
    }

    /// Reads one selector.
    fn selector(&mut self, relative: bool) -> Option<Selector> {
        let mut parts: Vec<(Compound, Combinator)> = Vec::with_capacity(2);
        let mut specificity = Specificity::default();
        let mut pseudo = None;
        let mut states = Vec::new();
        let mut before = Combinator::Descendant;
        self.skip_space();
        let leading = match self.peek() {
            Some(Token::Delim('>' | '+' | '~')) if relative => self.combinator(),
            _ => None,
        };
        let start = self.at;
        loop {
            let compound = self.compound(&mut pseudo, &mut states)?;
            for simple in &compound {
                specificity += specificity_of(simple);
            }
            parts.push((Compound(compound.into()), before));
            match self.combinator() {
                Some(_) if pseudo.is_some() => return None,
                Some(combinator) => before = combinator,
                None => break,
            }
        }
        if relative {
            let nested = self.tokens[start..self.at].contains(&Token::Delim('&'));
            let is_implied = self.parent.is_none() && !self.in_has;
            if self.in_has || leading.is_some() || !is_implied && !nested {
                let anchor = if self.in_has {
                    Simple::Anchor
                } else if is_implied {
                    Simple::Implied
                } else {
                    self.parent_selector()
                };
                specificity += specificity_of(&anchor);
                parts[0].1 = leading.unwrap_or(Combinator::Descendant);
                let first = Compound(Box::from([anchor]));
                parts.insert(0, (first, Combinator::Descendant));
            }
        }
        specificity += match &pseudo {
            None => Specificity::default(),
            Some(PseudoElement::Slotted(compound, inner)) => {
                let own = compound.0.iter().map(specificity_of);
                let after = inner
                    .as_ref()
                    .map_or(Specificity::default(), |_| Specificity::NAME);
                own.fold(Specificity::NAME, Specificity::add) + after
            }
            Some(PseudoElement::Part(part)) => {
                let own = part.tests.iter().map(specificity_of);
                let after = part
                    .inner
                    .as_ref()
                    .map_or(Specificity::default(), |_| Specificity::NAME);
                own.fold(Specificity::NAME, Specificity::add) + after
            }
            Some(PseudoElement::Cue(all)) => {
                let inner = all.iter().map(|one| {
                    let inner = one.0.iter().map(specificity_of);
                    inner.fold(Specificity::NAME, Specificity::add)
                });
                inner.max().unwrap_or(Specificity::NAME)
            }
            Some(PseudoElement::Transition(_, Some(test))) if test.is_universal() => {
                Specificity::default()
            }
            Some(_) => Specificity::NAME,
        };
        specificity += Specificity(Specificity::CLASS.0 * states.len() as u32);
        parts.reverse();
        Some(Selector {
            parts: parts.into(),
            pseudo,
            pseudo_states: states.into(),
            specificity,
        })
    }

    /// Returns what `&` stands for.
    fn parent_selector(&self) -> Simple {
        match self.parent {
            Some(list) => Simple::Parent(list.clone()),
            None => Simple::Nesting,
        }
    }

    /// Reads the tests for one element, and the pseudo-element after them.
    fn compound(
        &mut self,
        pseudo: &mut Option<PseudoElement>,
        states: &mut Vec<State>,
    ) -> Option<Vec<Simple>> {
        let mut tests = Vec::with_capacity(2);
        let start = self.at;
        if let Some(name) = self.type_selector()? {
            tests.push(name);
        }
        loop {
            match self.peek() {
                Some(Token::Colon) => {
                    self.at += 1;
                    let double = self.eat(&Token::Colon);
                    self.pseudo(double, &mut tests, pseudo, states)?;
                    continue;
                }
                _ if pseudo.is_some() => break,
                Some(Token::Hash(name, true)) => tests.push(Simple::Id(Atom::new(name))),
                Some(Token::Delim('.')) => {
                    self.at += 1;
                    tests.push(Simple::Class(Atom::new(self.ident()?)));
                    continue;
                }
                Some(Token::SquareOpen) => {
                    self.at += 1;
                    tests.push(self.attribute()?);
                    continue;
                }
                Some(Token::Delim('&')) => tests.push(self.parent_selector()),
                _ => break,
            }
            self.at += 1;
        }
        if self.at == start {
            return None;
        }
        if tests.is_empty() {
            tests.push(Simple::Any(NamespaceRule::Any));
        }
        Some(tests)
    }

    /// Reads `prefix|` if there is one. The result is `None` for an undeclared
    /// prefix and `Some(None)` for no prefix.
    fn prefix(&mut self) -> Option<Option<NamespaceRule>> {
        let bar = Token::Delim('|');
        let is_name =
            |token: Option<&Token>| matches!(token, Some(Token::Ident(_) | Token::Delim('*')));
        let next = self.tokens.get(self.at + 1);
        if self.peek() == Some(&bar) && is_name(next) {
            self.at += 1;
            return Some(Some(NamespaceRule::Prefixed(Atom::EMPTY, Namespace::None)));
        }
        if !is_name(self.peek()) || next != Some(&bar) || !is_name(self.tokens.get(self.at + 2)) {
            return Some(None);
        }
        let rule = match self.peek() {
            Some(Token::Ident(prefix)) => {
                let prefix = Atom::new(prefix);
                let mut known = self.namespaces.prefixes.iter();
                let (_, namespace) = known.find(|(other, _)| *other == prefix)?;
                NamespaceRule::Prefixed(prefix, *namespace)
            }
            _ if self.namespaces.default.is_some() => NamespaceRule::Every,
            _ => NamespaceRule::Any,
        };
        self.at += 2;
        Some(Some(rule))
    }

    /// Reads an element name or `*`. The result is `Some(None)` if there is
    /// neither.
    fn type_selector(&mut self) -> Option<Option<Simple>> {
        let prefix = self.prefix()?;
        let usual = self
            .namespaces
            .default
            .map_or(NamespaceRule::Any, NamespaceRule::Only);
        let namespace = match prefix.unwrap_or(usual) {
            NamespaceRule::Prefixed(_, uri) if self.namespaces.default == Some(uri) => {
                NamespaceRule::Only(uri)
            }
            rule => rule,
        };
        if self.eat(&Token::Delim('*')) {
            return Some(Some(Simple::Any(namespace)));
        }
        Some(
            self.ident()
                .map(|name| Simple::Name(namespace, new_name(name))),
        )
    }

    /// Reads a test for an attribute after its opening bracket.
    fn attribute(&mut self) -> Option<Simple> {
        self.skip_space();
        let namespace = self.prefix()?.filter(
            |rule| !matches!(rule, NamespaceRule::Prefixed(prefix, _) if *prefix == Atom::EMPTY),
        );
        let name = new_name(self.ident()?);
        let mut test = AttributeTest {
            namespace: namespace.unwrap_or(NamespaceRule::Only(Namespace::None)),
            name,
            comparison: Comparison::Exists,
            value: "".into(),
            case: CaseRule::Usual,
        };
        self.skip_space();
        if self.eat(&Token::SquareClose) || self.peek().is_none() {
            return Some(Simple::Attribute(Box::new(test)));
        }
        let comparison = match self.peek()? {
            Token::Delim('=') => Comparison::Equal,
            Token::Delim('~') => Comparison::Word,
            Token::Delim('|') => Comparison::Dash,
            Token::Delim('^') => Comparison::Prefix,
            Token::Delim('$') => Comparison::Suffix,
            Token::Delim('*') => Comparison::Substring,
            _ => return None,
        };
        self.at += 1;
        if comparison != Comparison::Equal && !self.eat(&Token::Delim('=')) {
            return None;
        }
        test.comparison = comparison;
        self.skip_space();
        let (Token::Ident(value) | Token::String(value)) = self.peek()? else {
            return None;
        };
        test.value = value.as_ref().into();
        self.at += 1;
        self.skip_space();
        if let Some(flag) = self.ident() {
            test.case = match flag {
                "i" | "I" => CaseRule::Ignore,
                "s" | "S" => CaseRule::Exact,
                _ => return None,
            };
            self.skip_space();
        }
        (self.eat(&Token::SquareClose) || self.peek().is_none())
            .then(|| Simple::Attribute(Box::new(test)))
    }

    /// Reads what follows one or two colons.
    fn pseudo(
        &mut self,
        double: bool,
        tests: &mut Vec<Simple>,
        pseudo: &mut Option<PseudoElement>,
        states: &mut Vec<State>,
    ) -> Option<()> {
        let token = self.peek()?;
        self.at += 1;
        let (Token::Ident(name) | Token::Function(name)) = token else {
            return None;
        };
        let name = name.to_ascii_lowercase();
        let is_function = matches!(token, Token::Function(_));
        if double || (!is_function && is_old_pseudo_element(&name)) {
            let is_column =
                matches!(pseudo, Some(PseudoElement::Other(own)) if own.as_str() == "column");
            if is_column && states.is_empty() && !is_function && name == "scroll-marker" {
                *pseudo = Some(PseudoElement::Other(Atom::new("column::scroll-marker")));
                return Some(());
            }
            if let Some(outer) = pseudo {
                return self.inner_pseudo_element(outer, &name, is_function);
            }
            *pseudo = Some(if is_function {
                let element = self.pseudo_element_function(&name)?;
                self.close()?;
                element
            } else {
                pseudo_element(&name)?
            });
            return Some(());
        }
        if let Some(element) = pseudo {
            return self.state_after(element, &name, is_function, states);
        }
        let test = if is_function {
            let test = self.pseudo_class_function(&name)?;
            self.close()?;
            test
        } else {
            pseudo_class(&name)?
        };
        tests.push(test);
        Some(())
    }

    /// Reads a pseudo-element after `::part()` or `::slotted()`, the only ones
    /// that another one can follow.
    fn inner_pseudo_element(
        &mut self,
        outer: &mut PseudoElement,
        name: &str,
        is_function: bool,
    ) -> Option<()> {
        let element = if is_function {
            let element = self.pseudo_element_function(name)?;
            self.close()?;
            element
        } else {
            pseudo_element(name)?
        };
        match outer {
            PseudoElement::Part(part) if part.inner.is_none() => {
                let is_allowed = !matches!(
                    element,
                    PseudoElement::Part(_) | PseudoElement::Slotted(..) | PseudoElement::Cue(_)
                );
                is_allowed.then(|| part.inner = Some(element))
            }
            PseudoElement::Slotted(_, inner) if inner.is_none() => {
                let is_allowed = match &element {
                    PseudoElement::Before
                    | PseudoElement::After
                    | PseudoElement::Marker
                    | PseudoElement::Placeholder
                    | PseudoElement::FileSelectorButton
                    | PseudoElement::DetailsContent => true,
                    PseudoElement::Other(own) => {
                        matches!(own.as_str(), "checkmark" | "picker-icon")
                    }
                    _ => false,
                };
                is_allowed.then(|| *inner = Some(Box::new(element)))
            }
            _ => None,
        }
    }

    /// Reads a pseudo-class after a pseudo-element. Those of a part are tests
    /// of the element that is the part.
    fn state_after(
        &mut self,
        element: &mut PseudoElement,
        name: &str,
        is_function: bool,
        states: &mut Vec<State>,
    ) -> Option<()> {
        if let PseudoElement::Part(part) = element {
            if part.inner.is_some() {
                return None;
            }
            let test = if !is_function {
                let state = State::from_name(name).filter(|state| *state != State::OnlyChild)?;
                Simple::State(state)
            } else if matches!(
                name,
                "dir" | "lang" | "state" | "active-view-transition-type"
            ) {
                let test = self.pseudo_class_function(name)?;
                self.close()?;
                test
            } else {
                return None;
            };
            part.tests.push(test);
            return Some(());
        }
        let is_plain = match element {
            PseudoElement::Highlight(_) | PseudoElement::Slotted(..) => true,
            PseudoElement::Selection => name != "window-inactive",
            PseudoElement::Other(own) => {
                matches!(
                    own.as_str(),
                    "target-text" | "spelling-error" | "grammar-error" | "column"
                )
            }
            _ => false,
        };
        if is_function || is_plain {
            return None;
        }
        let state = State::from_name(name)?;
        let fits = match element.transition_part() {
            Some(has_argument) => has_argument && state == State::OnlyChild,
            None => state != State::OnlyChild,
        };
        fits.then(|| states.push(state))
    }

    /// Takes the closing parenthesis, which may be missing at the end.
    fn close(&mut self) -> Option<()> {
        self.skip_space();
        (self.eat(&Token::ParenClose) || self.peek().is_none()).then_some(())
    }
    /// Reads the arguments of a pseudo-element.
    fn pseudo_element_function(&mut self, name: &str) -> Option<PseudoElement> {
        self.skip_space();
        match name {
            "slotted" => {
                let (mut pseudo, mut states) = (None, Vec::new());
                let compound = Compound(self.compound(&mut pseudo, &mut states)?.into());
                match pseudo {
                    None => Some(PseudoElement::Slotted(compound, None)),
                    Some(_) => None,
                }
            }
            "cue" => {
                let mut all = Vec::new();
                loop {
                    let (mut pseudo, mut states) = (None, Vec::new());
                    let compound = Compound(self.compound(&mut pseudo, &mut states)?.into());
                    if pseudo.is_some() {
                        return None;
                    }
                    all.push(compound);
                    self.skip_space();
                    if !self.eat(&Token::Comma) {
                        return Some(PseudoElement::Cue(all.into()));
                    }
                    self.skip_space();
                }
            }
            "part" => {
                let mut names = Vec::new();
                while let Some(name) = self.ident() {
                    names.push(Atom::new(name));
                    self.skip_space();
                }
                (!names.is_empty()).then(|| {
                    PseudoElement::Part(Box::new(PartSelector {
                        names: names.into(),
                        tests: Vec::new(),
                        inner: None,
                    }))
                })
            }
            "highlight" if self.eat(&Token::Delim('*')) => Some(PseudoElement::Highlight(None)),
            "highlight" => Some(PseudoElement::Highlight(Some(Atom::new(self.ident()?)))),
            "scroll-button" => {
                let side = if self.eat(&Token::Delim('*')) {
                    "*".to_owned()
                } else {
                    self.ident()?.to_ascii_lowercase()
                };
                let is_known = side == "*" || BUTTON_SIDES.iter().flatten().any(|own| *own == side);
                let name = format!("scroll-button({side})");
                is_known.then(|| PseudoElement::Other(Atom::new(&name)))
            }
            _ => {
                let part = Part::with_argument(name)?;
                let test = self.transition_argument()?;
                Some(PseudoElement::Transition(part, Some(Box::new(test))))
            }
        }
    }

    /// Reads which parts of a view transition a pseudo-element is for: a name
    /// or `*`, classes after periods, or both.
    fn transition_argument(&mut self) -> Option<PartTest> {
        let reserved = [
            "default",
            "unset",
            "initial",
            "inherit",
            "revert",
            "revert-layer",
        ];
        let is_allowed = |name: &str| !reserved.iter().any(|own| own.eq_ignore_ascii_case(name));
        let mut test = PartTest {
            name: None,
            has_star: self.eat(&Token::Delim('*')),
            classes: Box::default(),
        };
        if !test.has_star
            && let Some(name) = self.ident()
        {
            is_allowed(name).then_some(())?;
            test.name = Some(Atom::new(name));
        }
        let mut classes = Vec::new();
        while self.eat(&Token::Delim('.')) {
            let class = self.ident()?;
            is_allowed(class).then_some(())?;
            classes.push(Atom::new(class));
        }
        test.classes = classes.into();
        let is_empty = !test.has_star && test.is_universal();
        (!is_empty).then_some(test)
    }

    /// Reads the arguments of a pseudo-class.
    fn pseudo_class_function(&mut self, name: &str) -> Option<Simple> {
        self.skip_space();
        Some(match name {
            "is" | "matches" | "-webkit-any" => Simple::Is(self.forgiving_list()),
            "where" => Simple::Where(self.forgiving_list()),
            "not" => Simple::Not(self.plain_list()?),
            "has" => {
                if self.in_has {
                    return None;
                }
                self.in_has = true;
                let list = self.list(true);
                self.in_has = false;
                let list = list?;
                if list.0.iter().any(|selector| selector.pseudo.is_some()) {
                    return None;
                }
                Simple::Has(Rc::new(list))
            }
            "host" => Simple::Host(Some(self.single_compound()?)),
            "host-context" => Simple::HostContext(self.single_compound()?),
            "nth-child" => self.nth(false, false)?,
            "nth-last-child" => self.nth(true, false)?,
            "nth-of-type" => self.nth(false, true)?,
            "nth-last-of-type" => self.nth(true, true)?,
            "state" => Simple::Custom(Atom::new(self.ident()?)),
            "active-view-transition-type" => {
                let mut types = Vec::new();
                loop {
                    self.skip_space();
                    types.push(Atom::new(self.ident()?));
                    self.skip_space();
                    if !self.eat(&Token::Comma) {
                        break Simple::TransitionType(types.into());
                    }
                }
            }
            "dir" => {
                let value = self.ident()?.to_ascii_lowercase();
                match value.as_str() {
                    "ltr" => Simple::Dir(false),
                    "rtl" => Simple::Dir(true),
                    _ => Simple::DirOther(value.into()),
                }
            }
            "heading" => {
                let mut levels: Vec<i32> = Vec::new();
                loop {
                    self.skip_space();
                    let Token::Number(value, true) = self.peek()? else {
                        return None;
                    };
                    levels.push(*value as i32);
                    self.at += 1;
                    self.skip_space();
                    if !self.eat(&Token::Comma) {
                        break Simple::Heading(levels.into());
                    }
                }
            }
            "lang" => {
                let mut ranges: Vec<Box<str>> = Vec::new();
                loop {
                    self.skip_space();
                    let (Token::Ident(range) | Token::String(range)) = self.peek()? else {
                        return None;
                    };
                    ranges.push(range.as_ref().into());
                    self.at += 1;
                    self.skip_space();
                    if !self.eat(&Token::Comma) {
                        break Simple::Lang(ranges.into());
                    }
                }
            }
            _ => return None,
        })
    }

    /// Reads a list without pseudo-elements.
    fn plain_list(&mut self) -> Option<SelectorList> {
        let list = self.list(false)?;
        let plain = list.0.iter().all(|selector| selector.pseudo.is_none());
        plain.then_some(list)
    }

    /// Reads a single compound as a list.
    fn single_compound(&mut self) -> Option<SelectorList> {
        let list = self.plain_list()?;
        matches!(&list.0[..], [only] if only.parts.len() == 1).then_some(list)
    }

    /// Reads the arguments of `:nth-child()` and its relatives.
    fn nth(&mut self, from_end: bool, of_type: bool) -> Option<Simple> {
        let (step, offset) = self.steps()?;
        self.skip_space();
        let mut of = None;
        if !of_type && let Some(word) = self.ident() {
            if !word.eq_ignore_ascii_case("of") {
                return None;
            }
            of = Some(self.plain_list()?);
        }
        Some(Simple::Nth(Box::new(Nth {
            step,
            offset,
            from_end,
            of_type,
            of,
            is_named: false,
        })))
    }

    /// Reads `an+b`.
    fn steps(&mut self) -> Option<(i32, i32)> {
        let plus = self.eat(&Token::Delim('+'));
        let token = self.peek()?;
        self.at += 1;
        let (step, rest) = match token {
            Token::Number(value, true) if !plus => return Some((0, *value as i32)),
            Token::Dimension(value, true, unit) if !plus => {
                (*value as i32, unit.to_ascii_lowercase())
            }
            Token::Ident(name) => {
                let name = name.to_ascii_lowercase();
                match name.as_str() {
                    "odd" if !plus => return Some((2, 1)),
                    "even" if !plus => return Some((2, 0)),
                    _ => match name.strip_prefix('-') {
                        Some(rest) if !plus => (-1, rest.to_owned()),
                        _ => (1, name),
                    },
                }
            }
            _ => return None,
        };
        let rest = rest.strip_prefix('n')?;
        if let Some(digits) = rest.strip_prefix('-') {
            if digits.is_empty() {
                self.skip_space();
                return Some((step, -self.unsigned()?));
            }
            let valid = digits.bytes().all(|byte| byte.is_ascii_digit());
            return valid.then(|| (step, -digits.parse().unwrap_or(i32::MAX)));
        }
        if !rest.is_empty() {
            return None;
        }
        self.skip_space();
        match self.peek() {
            Some(Token::Delim(sign @ ('+' | '-'))) => {
                self.at += 1;
                self.skip_space();
                let offset = self.unsigned()?;
                Some((step, if *sign == '-' { -offset } else { offset }))
            }
            Some(Token::Number(value, true)) => {
                self.at += 1;
                Some((step, *value as i32))
            }
            _ => Some((step, 0)),
        }
    }

    /// Takes a whole number that is not negative.
    fn unsigned(&mut self) -> Option<i32> {
        match self.peek() {
            Some(Token::Number(value, true)) if *value >= 0.0 => {
                self.at += 1;
                Some(*value as i32)
            }
            _ => None,
        }
    }
}

/// Creates a name with its form in lower case.
fn new_name(name: &str) -> Name {
    let exact = Atom::new(name);
    Name {
        exact,
        lower: exact.to_lowercase(),
    }
}

/// Returns the pseudo-class with a name and no arguments.
fn pseudo_class(name: &str) -> Option<Simple> {
    let nth = |step, offset, from_end, of_type| {
        Simple::Nth(Box::new(Nth {
            step,
            offset,
            from_end,
            of_type,
            of: None,
            is_named: true,
        }))
    };
    Some(match name {
        "root" => Simple::Root,
        "empty" => Simple::Empty,
        "scope" => Simple::Scope,
        "host" => Simple::Host(None),
        "first-child" => nth(0, 1, false, false),
        "last-child" => nth(0, 1, true, false),
        "heading" => Simple::Heading(Box::default()),
        "first-of-type" => nth(0, 1, false, true),
        "last-of-type" => nth(0, 1, true, true),
        "only-child" => Simple::Only(false),
        "only-of-type" => Simple::Only(true),
        _ => Simple::State(State::from_name(name)?),
    })
}

/// The names of the buttons that scroll: those of the sides clockwise from the
/// top, and those of block start, block end, inline start and inline end.
pub(crate) const BUTTON_SIDES: [[&str; 4]; 2] = [
    ["up", "right", "down", "left"],
    ["block-start", "block-end", "inline-start", "inline-end"],
];

/// Returns the pseudo-element with a name and no arguments.
fn pseudo_element(name: &str) -> Option<PseudoElement> {
    Some(match name {
        "before" => PseudoElement::Before,
        "after" => PseudoElement::After,
        "marker" => PseudoElement::Marker,
        "placeholder" | "-webkit-input-placeholder" => PseudoElement::Placeholder,
        "first-line" => PseudoElement::FirstLine,
        "first-letter" => PseudoElement::FirstLetter,
        "selection" => PseudoElement::Selection,
        "backdrop" => PseudoElement::Backdrop,
        "file-selector-button" | "-webkit-file-upload-button" => PseudoElement::FileSelectorButton,
        "details-content" => PseudoElement::DetailsContent,
        "view-transition" => PseudoElement::Transition(Part::Whole, None),
        "cue"
        | "grammar-error"
        | "spelling-error"
        | "target-text"
        | "search-text"
        | "checkmark"
        | "picker-icon"
        | "column"
        | "scroll-marker"
        | "scroll-marker-group" => PseudoElement::Other(Atom::new(name)),
        _ if name.starts_with("-webkit-") => PseudoElement::Other(Atom::new(name)),
        _ => return None,
    })
}
