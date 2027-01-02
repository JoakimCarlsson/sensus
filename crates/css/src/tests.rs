//! Tests of selectors on small documents.

use crate::block::Source;
use crate::cascade::PseudoKey;
use crate::cascade::Styles;
use crate::matching::Matcher;
use crate::selector::{Combinator, Compound};
use crate::sheet::Sheet;
use crate::{Plain, Property, SelectorList, Specificity, query_all};
use dom::{Atom, NodeRef};
use gc::Heap;

/// Returns the ids of the elements that match, separated by spaces.
fn ids(document: NodeRef, selector: &str) -> String {
    let list = SelectorList::parse(selector).unwrap_or_else(|| panic!("{selector} is invalid"));
    let found = query_all(document, &list);
    let ids = found
        .iter()
        .filter_map(|node| node.as_element())
        .map(|element| element.id().as_str());
    ids.collect::<Vec<_>>().join(" ")
}

/// Checks pairs of selectors and the ids they find.
fn check(markup: &str, cases: &[(&str, &str)]) {
    let heap = Heap::new();
    heap.pause(|| {
        let document = html::parse(&heap, markup, html::Options::default());
        for (selector, wanted) in cases {
            assert_eq!(ids(document, selector), *wanted, "{selector}");
        }
    });
}

#[test]
fn combinators_and_simple_tests() {
    check(
        "<!DOCTYPE html><div id=a class='x y'><p id=b></p><p id=c class=x><b id=d lang=en-GB></b></p></div>\
         <p id=e title='one two-three'></p><p id=f><!-- --></p><p id=g> </p>",
        &[
            ("p", "b c e f g"),
            ("P.x", "c"),
            ("div p", "b c"),
            ("div > b", ""),
            ("div b, #e", "d e"),
            ("#b + p", "c"),
            ("#a ~ p", "e f g"),
            (".X", ""),
            ("[title~=one]", "e"),
            ("[title|='one two']", "e"),
            ("[title^=ONE i]", "e"),
            ("[title$=three][title*='wo-']", "e"),
            ("[title='']", ""),
            ("p:empty", "b e f"),
            (":root > body > :first-child", "a"),
            ("p:not(.x, :empty)", "g"),
            (":is(.x, ::before, :unknown) b", "d"),
            ("div:has(> .x)", "a"),
            ("p:has(+ p + p)", "e"),
            ("p:has(b)", "c"),
            (":lang(en)", "d"),
            (":lang('*-gb')", "d"),
            ("*|b", "d"),
        ],
    );
}

/// Looks up ids and classes, whose case matters only in documents that are not
/// in quirks mode.
/// Reports whether an element matches the parts of a selector by trying every
/// way.
fn matches_slowly(matcher: &Matcher, parts: &[(Compound, Combinator)], node: NodeRef) -> bool {
    let Some(((compound, combinator), rest)) = parts.split_first() else {
        return true;
    };
    if !matcher.matches_compound(compound, node) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let is_element = |node: &NodeRef| node.as_element().is_some();
    let parent = |node: &NodeRef| node.parent().filter(is_element);
    let before = |node: &NodeRef| {
        std::iter::successors(node.previous(), |node| node.previous()).find(is_element)
    };
    let all: Vec<NodeRef> = match combinator {
        Combinator::Descendant => std::iter::successors(parent(&node), parent).collect(),
        Combinator::Child => parent(&node).into_iter().collect(),
        Combinator::Later => std::iter::successors(before(&node), before).collect(),
        Combinator::Next => before(&node).into_iter().collect(),
    };
    all.into_iter()
        .any(|node| matches_slowly(matcher, rest, node))
}

/// Compares matches of many selectors with those of trying every way.
#[test]
fn ways_that_cannot_match_are_left_out() {
    let mut state = 7u64;
    let mut pick = |most: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % most
    };
    let names = ["a", "b", "i", "u"];
    for _ in 0..40 {
        let (mut markup, mut depth) = ("<!DOCTYPE html>".to_owned(), 0);
        for _ in 0..60 {
            if depth > 0 && pick(5) < 2 {
                markup.push_str("</x-y>");
                depth -= 1;
            } else {
                let name = names[pick(4) as usize];
                markup.push_str(&format!("<x-y class={name}>"));
                depth += 1;
            }
        }
        let heap = Heap::new();
        heap.pause(|| {
            let document = html::parse(&heap, &markup, html::Options::default());
            let all = query_all(document, &SelectorList::parse("x-y").unwrap());
            for _ in 0..60 {
                let mut text = format!(".{}", names[pick(4) as usize]);
                for _ in 0..1 + pick(5) {
                    let combinator = [" ", " ", ">", "+", "~"][pick(5) as usize];
                    text.push_str(&format!("{combinator}.{}", names[pick(4) as usize]));
                }
                let list = SelectorList::parse(&text).unwrap();
                let matcher = Matcher::new(&Plain);
                for node in &all {
                    let wanted = matches_slowly(&matcher, &list.0[0].parts, *node);
                    let found = matcher.matches_one(&list.0[0], *node);
                    assert_eq!(found, wanted, "{text} in {markup}");
                }
            }
        });
    }
}

/// Matches a selector that could be tried in more ways than there is time for.
#[test]
fn long_selectors_take_little_time() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = format!("<!DOCTYPE html>{}", "<div>".repeat(200));
        let document = html::parse(&heap, &markup, html::Options::default());
        let text = format!("p {}", "div ".repeat(40));
        let list = SelectorList::parse(&text).unwrap();
        assert!(query_all(document, &list).is_empty());
    });
}

#[test]
fn case_matters_outside_of_quirks_mode() {
    let heap = Heap::new();
    heap.pause(|| {
        let body =
            "<div class=Box id=Top><p class='one Two Three four Five'></p><p id=Low></p></div>";
        for (start, is_quirky) in [("", true), ("<!DOCTYPE html>", false)] {
            let markup = format!("{start}{body}");
            let document = html::parse(&heap, &markup, html::Options::default());
            let all = query_all(document, &SelectorList::parse("p").unwrap());
            let width = |node: NodeRef, selector: &str| {
                let source = Source {
                    text: format!("{selector} {{ width: 7px }}"),
                    base: String::new(),
                    is_quirky,
                };
                let styles = Styles::default();
                styles.set_sheets(document, &[Sheet::parse(source)]);
                let style = styles.style(node, &Plain);
                style.get(Property::WIDTH).to_string() == "7px"
            };
            for selector in [
                ".two",
                "p.TWO",
                ".BOX > .Three",
                "#top .four",
                ":is(.ONE, b)",
            ] {
                assert_eq!(width(all[0], selector), is_quirky, "{selector}");
            }
            for selector in ["#low", "p#LOW", ".box #Low", "#TOP #Low"] {
                assert_eq!(width(all[1], selector), is_quirky, "{selector}");
            }
            for selector in [".Two", ".Box > .Three.Five", "#Top .four"] {
                assert!(width(all[0], selector), "{selector}");
            }
            assert!(!width(all[0], ".three .four") && !width(all[1], ".two"));
        }
    });
}

#[test]
fn places_among_siblings() {
    check(
        "<!DOCTYPE html><ul><li id=a><li id=b class=k><li id=c><li id=d class=k><li id=e class=k></ul><i id=f></i>",
        &[
            ("li:nth-child(odd)", "a c e"),
            ("li:nth-child(2n)", "b d"),
            ("li:nth-child(-n+2)", "a b"),
            ("li:nth-child( n + 4 )", "d e"),
            ("li:nth-child(3)", "c"),
            ("li:nth-last-child(-n + 2)", "d e"),
            ("li:nth-child(2 of .k)", "d"),
            ("li:last-of-type", "e"),
            ("i:only-of-type", "f"),
            ("i:only-child", ""),
            ("li:nth-child(+3n - 2)", "a d"),
        ],
    );
}

#[test]
fn states_follow_attributes() {
    check(
        "<!DOCTYPE html><a id=a href=x></a><a id=b></a><input id=c checked type=checkbox><input id=d disabled>\
         <fieldset id=e disabled><legend><input id=f></legend><input id=g required></fieldset>\
         <p id=h dir=rtl><x-y id=i></x-y></p>",
        &[
            (":any-link", "a"),
            (":checked", "c"),
            (":disabled", "d e g"),
            ("input:enabled", "c f"),
            (":required", "g"),
            (":read-write", "f"),
            (":dir(rtl)", "h i"),
            (":not(:defined)", "i"),
        ],
    );
}

#[test]
fn invalid_selectors_are_refused() {
    for selector in [
        "",
        " ",
        ",",
        "a,",
        "a >",
        "> a",
        "a > > b",
        "..a",
        "#1a",
        ".1",
        "[a",
        "[a=]",
        "[a=b c]",
        ":unknown",
        "::unknown",
        ":not()",
        ":nth-child(2 n)",
        ":nth-child(+ 2)",
        "a::before b",
        "x|a",
        ":has(:has(a))",
        ":not(::before)",
        "a)",
        "{}",
        ":nth-of-type(1 of a)",
    ] {
        let valid = SelectorList::parse(selector).is_some();
        assert_eq!(valid, selector == "[a", "{selector}");
    }
}

#[test]
fn specificity_counts_the_right_parts() {
    let of = |text: &str| SelectorList::parse(text).unwrap().0[0].specificity;
    let sum = |ids, classes, names| {
        Specificity(ids * Specificity::ID.0 + classes * Specificity::CLASS.0 + names)
    };
    assert_eq!(of("#a .b c"), sum(1, 1, 1));
    assert_eq!(of("*:where(#a) > :is(.b, #c)"), sum(1, 0, 0));
    assert_eq!(of("a:hover::before"), sum(0, 1, 2));
    assert_eq!(of(":nth-child(2 of #a)"), sum(1, 1, 0));
    assert_eq!(of("a:not(b c)"), sum(0, 0, 3));
}

#[test]
fn nested_selectors_stand_below_their_parent() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><div class=a id=x><p id=y></p></div><p id=z></p>";
        let document = html::parse(&heap, markup, html::Options::default());
        let parent = SelectorList::parse(".a").unwrap();
        for (nested, wanted) in [("p", "y"), ("& > p", "y"), ("+ p", "z"), ("&#x", "x")] {
            let tokens: Vec<_> = crate::Tokenizer::new(nested).collect();
            let list = SelectorList::from_tokens(&tokens, &Default::default(), Some(&parent));
            let found = query_all(document, &list.unwrap());
            assert_eq!(found.len(), 1, "{nested}");
            let id = found[0].as_element().unwrap().id();
            assert_eq!(id, Atom::new(wanted), "{nested}");
        }
    });
}

/// Checks that a rule with each of some selectors styles the elements that
/// selector finds, alone and together with the others.
fn check_rules(markup: &str, selectors: &[&str]) {
    let heap = Heap::new();
    heap.pause(|| {
        let document = html::parse(&heap, markup, html::Options::default());
        let quirks = document.as_document().unwrap().quirks.get();
        let rules = selectors.iter().enumerate();
        let rules = rules.map(|(at, selector)| format!("{selector} {{ --own-{at}: yes }}"));
        let source = Source {
            text: rules.collect::<Vec<_>>().join("\n"),
            base: String::new(),
            is_quirky: quirks == dom::Quirks::Yes,
        };
        let styles = Styles::default();
        styles.set_sheets(document, &[Sheet::parse(source)]);
        for (at, selector) in selectors.iter().enumerate() {
            let list = SelectorList::parse(selector).unwrap();
            let wanted = query_all(document, &list);
            let name = Atom::new(&format!("--own-{at}"));
            for node in query_all(document, &SelectorList::parse("*").unwrap()) {
                let parent = node.parent().filter(|parent| parent.as_element().is_some());
                let around = parent.map(|parent| styles.style(parent, &Plain));
                let value = styles.style(node, &Plain).custom.get(name);
                let is_inherited = around.is_some_and(|around| around.custom.get(name).is_some());
                let is_found = wanted.contains(&node);
                assert_eq!(value.is_some(), is_found || is_inherited, "{selector}");
            }
        }
    });
}

#[test]
fn logical_shorthands_take_variables() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><p id=x></p><p id=y dir=rtl></p>";
        let document = html::parse(&heap, markup, html::Options::default());
        let text = "p { --a: 4px; padding-inline: var(--a) 9px; margin-block: calc(var(--a) * 2) }
            #y { direction: rtl }";
        let source = Source {
            text: text.to_owned(),
            base: String::new(),
            is_quirky: false,
        };
        let styles = Styles::default();
        styles.set_sheets(document, &[Sheet::parse(source)]);
        for (selector, left, right) in [("#x", "4px", "9px"), ("#y", "9px", "4px")] {
            let node = query_all(document, &SelectorList::parse(selector).unwrap())[0];
            let style = styles.style(node, &Plain);
            let of = |property| style.get(property).to_string();
            assert_eq!(of(Property::PADDING_LEFT), left, "{selector}");
            assert_eq!(of(Property::PADDING_RIGHT), right, "{selector}");
            assert_eq!(of(Property::MARGIN_TOP), "8px", "{selector}");
        }
    });
}

#[test]
fn a_shadow_tree_styles_its_own_parts() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><x-a id=x><template shadowrootmode=open>\
            <p part=p></p></template></x-a>";
        let options = html::Options {
            shadow_roots: true,
            ..html::Options::default()
        };
        let document = html::parse(&heap, markup, options);
        let host = query_all(document, &SelectorList::parse("#x").unwrap())[0];
        let root = host.shadow().unwrap();
        let part = query_all(root, &SelectorList::parse("p").unwrap())[0];
        for (text, wanted) in [
            (":host::part(p) { width: 7px }", "7px"),
            (":host(#x)::part(p) { width: 7px }", "7px"),
            (":host(#y)::part(p) { width: 7px }", "auto"),
            (":host::part(q) { width: 7px }", "auto"),
            ("::part(p) { width: 7px }", "auto"),
        ] {
            let source = Source {
                text: text.to_owned(),
                base: String::new(),
                is_quirky: false,
            };
            let styles = Styles::default();
            styles.set_sheets(root, &[Sheet::parse(source)]);
            let style = styles.style(part, &Plain);
            assert_eq!(style.get(Property::WIDTH).to_string(), wanted, "{text}");
        }
    });
}

/// Adds and removes rules one after the other, and compares the styles that are
/// kept with those that are worked out from nothing.
#[test]
fn rules_that_come_and_leave_matter_for_what_they_match() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><div class=a><p>1</p><p class=b>2</p><i id=c></i></div>\
                      <div><p>3</p><b></b></div>";
        let document = html::parse(&heap, markup, html::Options::default());
        let all = query_all(document, &SelectorList::parse("*").unwrap());
        let sheet = |text: &str| {
            Sheet::parse(Source {
                text: text.to_owned(),
                base: String::new(),
                is_quirky: false,
            })
        };
        let base = sheet("p { width: 1px; color: red } .a { --x: 2px } i { height: var(--x) }");
        let kept = Styles::default();
        kept.set_sheets(document, &[base.clone()]);
        for node in &all {
            kept.style(*node, &Plain);
        }
        let changes = || document.as_document().unwrap().changes.borrow_mut().take();
        let _ = changes();
        for text in [
            "p { width: 3px }",
            ".a { --x: 5px; color: blue }",
            ".a > p:first-child, b { height: 9px }",
            "div:has(.b) p { width: 8px }",
            "p::before { content: 'x' }",
            "p::marker { color: green }",
            "div:not(.a) { font-size: 30px } b { width: 2em }",
            "html { font-size: 10px } b { width: 3rem }",
            "@media all { @supports (width: 1px) { p:nth-child(2) { width: 6px } } }",
            ":where(.b, #c) { display: none }",
            "p { &.b { width: 77px } }",
        ] {
            for sheets in [vec![base.clone(), sheet(text)], vec![base.clone()]] {
                let more = sheet(text);
                let rules = more.rules.borrow();
                let moved = sheets
                    .get(1)
                    .map_or(rules.clone(), |own| own.rules.borrow().clone());
                assert!(moved.iter().all(|rule| rule.is_plain()), "{text}");
                let before = kept.turn();
                kept.set_sheets(document, &sheets);
                kept.revise_for(document, &moved, &changes(), &Plain, &Plain);
                let fresh = Styles::default();
                fresh.set_sheets(document, &sheets);
                assert_ne!(kept.turn(), before, "{text}");
                for node in &all {
                    let own = |styles: &Styles| styles.style(*node, &Plain);
                    assert!(own(&kept).is_same(&own(&fresh)), "{text}");
                    for key in [PseudoKey::Before, PseudoKey::Marker] {
                        let own = |styles: &Styles| {
                            let style = styles.pseudo(*node, key, &Plain)?;
                            Some(style.get(Property::CONTENT).to_string())
                        };
                        assert_eq!(own(&kept), own(&fresh), "{text}");
                    }
                }
            }
        }
    });
}

/// Looks at pseudo-elements with and without content, and at one that gets some.
#[test]
fn pseudo_elements_without_content_have_styles_for_programs_only() {
    let heap = Heap::new();
    heap.pause(|| {
        let document = html::parse(&heap, "<!DOCTYPE html><p></p>", html::Options::default());
        let node = query_all(document, &SelectorList::parse("p").unwrap())[0];
        let source = Source {
            text: "p::before { width: 7px } .a::before { content: 'x' }".to_owned(),
            base: String::new(),
            is_quirky: false,
        };
        let styles = Styles::default();
        styles.set_sheets(document, &[Sheet::parse(source)]);
        let changes = || document.as_document().unwrap().changes.borrow_mut().take();
        let _ = changes();
        let key = PseudoKey::Before;
        let text = |style: Option<std::rc::Rc<crate::style::Style>>, property| {
            style.unwrap().get(property).to_string()
        };
        let shown = || styles.pseudo(node, key, &Plain);
        assert_eq!(text(shown(), Property::CONTENT), "normal");
        let full = styles.pseudo_in_full(node, key, &Plain);
        assert_eq!(text(full, Property::WIDTH), "7px");
        node.as_element()
            .unwrap()
            .set_attribute(Atom::new("class"), "a");
        styles.revise(&changes(), &Plain, &Plain);
        assert_eq!(text(shown(), Property::CONTENT), "\"x\"");
        assert_eq!(text(shown(), Property::WIDTH), "7px");
    });
}

/// Has styles forget an element as if the heap had been collected without it.
#[test]
fn styles_forget_elements_that_are_gone() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><p></p><b></b>";
        let document = html::parse(&heap, markup, html::Options::default());
        let find = |name| query_all(document, &SelectorList::parse(name).unwrap())[0];
        let nodes = [find("p"), find("b")];
        let styles = Styles::default();
        let width = |node| styles.style(node, &Plain).get(Property::WIDTH).to_string();
        assert_eq!(nodes.map(width), ["auto", "auto"]);
        for node in nodes {
            let element = node.as_element().unwrap();
            element.set_attribute(Atom::new("style"), "width: 7px");
        }
        styles.forget_dead(|node| *node != nodes[0]);
        assert_eq!(nodes.map(width), ["7px", "auto"]);
    });
}

/// Puts values in place of `var()` in sources of several shapes.
#[test]
fn sources_are_filled_like_any_text() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><p style='--a: 1px; --b: red; --c: 2'></p>";
        let document = html::parse(&heap, markup, html::Options::default());
        let node = query_all(document, &SelectorList::parse("p").unwrap())[0];
        for (text, wanted) in [
            ("width: var(--a)", "1px"),
            ("width: VAR( --a )", "1px"),
            ("width: var(--none, 3px)", "3px"),
            ("width: var(--none, var(--a))", "1px"),
            ("width: var(--none)", "auto"),
            ("width: var(--c)px", "auto"),
            ("width: calc(var(--a) + var(--none, 2px))", "3px"),
        ] {
            let source = Source {
                text: format!("p {{ --a: 1px; --b: red; --c: 2; {text} }}"),
                base: String::new(),
                is_quirky: false,
            };
            let styles = Styles::default();
            styles.set_sheets(document, &[Sheet::parse(source)]);
            let style = styles.style(node, &Plain);
            assert_eq!(style.get(Property::WIDTH).to_string(), wanted, "{text}");
        }
    });
}

/// Changes an attribute that decides which child is the first of some kind, and
/// looks at which styles were worked out again.
#[test]
fn a_place_among_some_children_matters_around_an_element() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><div><p id=x></p><p id=y><b></b></p></div><p id=z></p>";
        let document = html::parse(&heap, markup, html::Options::default());
        let find = |text: &str| query_all(document, &SelectorList::parse(text).unwrap())[0];
        let (first, second, inner, other) = (find("#x"), find("#y"), find("b"), find("#z"));
        let source = Source {
            text: ":nth-child(1 of p:not([title])) { width: 7px }\
                :nth-child(1 of p:not([title])) b { width: 8px }"
                .to_owned(),
            base: String::new(),
            is_quirky: false,
        };
        let styles = Styles::default();
        styles.set_sheets(document, &[Sheet::parse(source)]);
        let changes = || document.as_document().unwrap().changes.borrow_mut().take();
        let width = |node| styles.style(node, &Plain).get(Property::WIDTH).to_string();
        let _ = changes();
        assert_eq!([first, second, inner].map(width), ["7px", "auto", "auto"]);
        let before = styles.style(other, &Plain);
        first
            .as_element()
            .unwrap()
            .set_attribute(Atom::new("title"), "");
        styles.revise(&changes(), &Plain, &Plain);
        assert_eq!([first, second, inner].map(width), ["auto", "7px", "8px"]);
        let now = styles.style(other, &Plain);
        assert!(std::rc::Rc::ptr_eq(&before, &now));
    });
}

/// Changes a text that decides a direction, and looks at which styles were worked
/// out again.
#[test]
fn a_text_matters_if_it_turns_the_direction() {
    let heap = Heap::new();
    heap.pause(|| {
        let markup = "<!DOCTYPE html><p id=x dir=auto>one</p><p id=y>two</p>";
        let document = html::parse(&heap, markup, html::Options::default());
        let find = |text: &str| query_all(document, &SelectorList::parse(text).unwrap())[0];
        let (own, other) = (find("#x"), find("#y"));
        let source = Source {
            text: "p:dir(rtl) { width: 7px }".to_owned(),
            base: String::new(),
            is_quirky: false,
        };
        let styles = Styles::default();
        styles.set_sheets(document, &[Sheet::parse(source)]);
        let changes = || document.as_document().unwrap().changes.borrow_mut().take();
        let width = || styles.style(own, &Plain).get(Property::WIDTH).to_string();
        let _ = changes();
        assert_eq!(width(), "auto");
        for (text, wanted, is_kept) in [
            ("three", "auto", true),
            ("\u{5d0}", "7px", false),
            ("\u{5d1}", "7px", true),
            ("four", "auto", false),
        ] {
            let before = styles.style(other, &Plain);
            let text_node = own.first().unwrap();
            text_node.as_character().unwrap().set_data(text);
            styles.revise(&changes(), &Plain, &Plain);
            assert_eq!(width(), wanted, "{text}");
            let now = styles.style(other, &Plain);
            assert_eq!(std::rc::Rc::ptr_eq(&before, &now), is_kept, "{text}");
        }
    });
}

#[test]
fn rules_style_what_their_selectors_find() {
    let body = "<div class='a b'><p id=x class=a>1<p id=y class=a>2<p id=X class=A>3\
        <p class=a>4<a href=q class=a>5</a><a class=a>6</a></div>\
        <section><p class='a b c d e f' id=z>7<p lang=en>8</section>";
    let selectors = [
        "p#x",
        ":is(#x, .b)",
        ":is(#y)",
        "section > p.f",
        "div.a > p.a:not(#y)",
        "p:where(.b, #X)",
        ":link",
        ":not(:link).a",
        ":visited",
        "a:not(:visited)",
        ":root > body p:first-child",
        "p[lang]",
        "P.a",
    ];
    check_rules(&format!("<!DOCTYPE html>{body}"), &selectors);
    check_rules(body, &selectors);
}
