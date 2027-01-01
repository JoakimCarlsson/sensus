//! Writing selectors.

use crate::selector::{
    AttributeTest, CaseRule, Combinator, Comparison, Compound, Name, NamespaceRule, Nth,
    PseudoElement, Selector, SelectorList, Simple,
};
use crate::stage::PartTest;
use crate::value::{write_name, write_text};
use dom::Namespace;
use std::fmt::{self, Display, Formatter, Write};

/// Writes the prefix of a name, if one was written.
fn write_prefix(out: &mut String, rule: NamespaceRule) {
    match rule {
        NamespaceRule::Any | NamespaceRule::Only(_) => {}
        NamespaceRule::Every => out.push_str("*|"),
        NamespaceRule::Prefixed(prefix, _) => {
            if !prefix.is_empty() {
                write_name(out, prefix.as_str());
            }
            out.push('|');
        }
    }
}

/// Writes a name.
fn write_tag(out: &mut String, name: &Name) {
    write_name(out, name.exact.as_str());
}

/// Writes a test for an attribute.
fn write_attribute(out: &mut String, test: &AttributeTest) {
    out.push('[');
    match test.namespace {
        NamespaceRule::Any => out.push_str("*|"),
        NamespaceRule::Only(Namespace::None) => {}
        other => write_prefix(out, other),
    }
    write_tag(out, &test.name);
    let sign = match test.comparison {
        Comparison::Exists => {
            out.push(']');
            return;
        }
        Comparison::Equal => "=",
        Comparison::Word => "~=",
        Comparison::Dash => "|=",
        Comparison::Prefix => "^=",
        Comparison::Suffix => "$=",
        Comparison::Substring => "*=",
    };
    out.push_str(sign);
    write_text(out, &test.value);
    match test.case {
        CaseRule::Usual => {}
        CaseRule::Ignore => out.push_str(" i"),
        CaseRule::Exact => out.push_str(" s"),
    }
    out.push(']');
}

/// Writes `an+b`.
fn write_steps(out: &mut String, step: i32, offset: i32) {
    if step == 0 {
        let _ = write!(out, "{offset}");
        return;
    }
    match step {
        1 => out.push('n'),
        -1 => out.push_str("-n"),
        _ => {
            let _ = write!(out, "{step}n");
        }
    }
    if offset != 0 {
        let _ = write!(out, "{offset:+}");
    }
}

/// Writes `:nth-child()` or one of its relatives.
fn write_nth(out: &mut String, nth: &Nth) {
    let name = match (nth.is_named, nth.from_end, nth.of_type) {
        (true, false, false) => ":first-child",
        (true, true, false) => ":last-child",
        (true, false, true) => ":first-of-type",
        (true, true, true) => ":last-of-type",
        (false, false, false) => ":nth-child(",
        (false, true, false) => ":nth-last-child(",
        (false, false, true) => ":nth-of-type(",
        (false, true, true) => ":nth-last-of-type(",
    };
    out.push_str(name);
    if nth.is_named {
        return;
    }
    write_steps(out, nth.step, nth.offset);
    if let Some(of) = &nth.of {
        let _ = write!(out, " of {of}");
    }
    out.push(')');
}

/// Writes one test.
fn write_simple(out: &mut String, simple: &Simple) {
    let _ = match simple {
        Simple::Any(rule) => {
            write_prefix(out, *rule);
            out.push('*');
            Ok(())
        }
        Simple::Name(rule, name) => {
            write_prefix(out, *rule);
            write_tag(out, name);
            Ok(())
        }
        Simple::Id(id) => {
            out.push('#');
            write_name(out, id.as_str());
            Ok(())
        }
        Simple::Class(class) => {
            out.push('.');
            write_name(out, class.as_str());
            Ok(())
        }
        Simple::Attribute(test) => {
            write_attribute(out, test);
            Ok(())
        }
        Simple::State(state) => write!(out, ":{}", state.name()),
        Simple::Root => out.write_str(":root"),
        Simple::Empty => out.write_str(":empty"),
        Simple::Scope => out.write_str(":scope"),
        Simple::Nth(nth) => {
            write_nth(out, nth);
            Ok(())
        }
        Simple::Only(false) => out.write_str(":only-child"),
        Simple::Only(true) => out.write_str(":only-of-type"),
        Simple::Parent(_) | Simple::Nesting => out.write_str("&"),
        Simple::Implied => Ok(()),
        Simple::Is(list) => write!(out, ":is({list})"),
        Simple::Where(list) => write!(out, ":where({list})"),
        Simple::Not(list) => write!(out, ":not({list})"),
        Simple::Has(list) => write!(out, ":has({list})"),
        Simple::Anchor => Ok(()),
        Simple::Lang(ranges) => {
            out.push_str(":lang(");
            for (at, range) in ranges.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                if range.starts_with('*') || range.is_empty() {
                    write_text(out, range);
                } else {
                    write_name(out, range);
                }
            }
            out.push(')');
            Ok(())
        }
        Simple::Heading(levels) => {
            out.push_str(":heading");
            for (at, level) in levels.iter().enumerate() {
                out.push_str(if at == 0 { "(" } else { ", " });
                let _ = write!(out, "{level}");
            }
            if !levels.is_empty() {
                out.push(')');
            }
            Ok(())
        }
        Simple::TransitionType(types) => {
            out.push_str(":active-view-transition-type(");
            for (at, name) in types.iter().enumerate() {
                if at > 0 {
                    out.push_str(", ");
                }
                write_name(out, name.as_str());
            }
            out.push(')');
            Ok(())
        }
        Simple::Dir(is_reversed) => {
            write!(out, ":dir({})", if *is_reversed { "rtl" } else { "ltr" })
        }
        Simple::DirOther(value) => write!(out, ":dir({value})"),
        Simple::Host(None) => out.write_str(":host"),
        Simple::Host(Some(list)) => write!(out, ":host({list})"),
        Simple::HostContext(list) => write!(out, ":host-context({list})"),
        Simple::Custom(name) => {
            out.push_str(":state(");
            write_name(out, name.as_str());
            out.push(')');
            Ok(())
        }
    };
}

/// Writes which groups of a view transition a pseudo-element is for.
fn write_part_test(out: &mut String, test: &PartTest) {
    out.push('(');
    match test.name {
        Some(name) => write_name(out, name.as_str()),
        None if test.has_star => out.push('*'),
        None => {}
    }
    for class in &test.classes {
        out.push('.');
        write_name(out, class.as_str());
    }
    out.push(')');
}

impl PseudoElement {
    /// Writes the pseudo-element with its colons.
    pub fn write(&self, out: &mut String) {
        let name = match self {
            PseudoElement::Before => "before",
            PseudoElement::After => "after",
            PseudoElement::Marker => "marker",
            PseudoElement::Placeholder => "placeholder",
            PseudoElement::FirstLine => "first-line",
            PseudoElement::FirstLetter => "first-letter",
            PseudoElement::Selection => "selection",
            PseudoElement::Backdrop => "backdrop",
            PseudoElement::FileSelectorButton => "file-selector-button",
            PseudoElement::DetailsContent => "details-content",
            PseudoElement::Slotted(compound, inner) => {
                let _ = write!(out, "::slotted({compound})");
                if let Some(inner) = inner {
                    inner.write(out);
                }
                return;
            }
            PseudoElement::Cue(all) => {
                let all: Vec<String> = all.iter().map(Compound::to_string).collect();
                let _ = write!(out, "::cue({})", all.join(", "));
                return;
            }
            PseudoElement::Part(part) => {
                out.push_str("::part(");
                for (at, name) in part.names.iter().enumerate() {
                    if at > 0 {
                        out.push(' ');
                    }
                    write_name(out, name.as_str());
                }
                out.push(')');
                for test in &part.tests {
                    write_simple(out, test);
                }
                if let Some(inner) = &part.inner {
                    inner.write(out);
                }
                return;
            }
            PseudoElement::Highlight(name) => {
                out.push_str("::highlight(");
                match name {
                    Some(name) => write_name(out, name.as_str()),
                    None => out.push('*'),
                }
                out.push(')');
                return;
            }
            PseudoElement::Transition(part, test) => {
                let _ = write!(out, "::{}", part.name());
                if let Some(test) = test {
                    write_part_test(out, test);
                }
                return;
            }
            PseudoElement::Other(name) => name.as_str(),
        };
        out.push_str("::");
        out.push_str(name);
    }
}

impl Display for Compound {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        self.0
            .iter()
            .for_each(|simple| write_simple(&mut out, simple));
        f.write_str(&out)
    }
}

impl Display for Selector {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let mut out = String::new();
        let count = self.parts.len();
        for (at, (compound, _)) in self.parts.iter().enumerate().rev() {
            let is_left_out = |compound: &Compound| {
                matches!(compound.0[..], [Simple::Anchor] | [Simple::Implied])
            };
            let is_anchor = is_left_out(compound);
            if at + 1 < count {
                let is_after_anchor = is_left_out(&self.parts[at + 1].0);
                out.push_str(match (self.parts[at].1, is_after_anchor) {
                    (Combinator::Descendant, true) => "",
                    (Combinator::Child, true) => "> ",
                    (Combinator::Next, true) => "+ ",
                    (Combinator::Later, true) => "~ ",
                    (Combinator::Descendant, false) => " ",
                    (Combinator::Child, false) => " > ",
                    (Combinator::Next, false) => " + ",
                    (Combinator::Later, false) => " ~ ",
                });
            }
            if is_anchor {
                continue;
            }
            let is_hidden = at == 0
                && self.pseudo.is_some()
                && compound.0.len() == 1
                && matches!(
                    compound.0[0],
                    Simple::Any(NamespaceRule::Any | NamespaceRule::Only(_))
                );
            if is_hidden {
                continue;
            }
            for (number, simple) in compound.0.iter().enumerate() {
                let is_needless = number == 0
                    && compound.0.len() > 1
                    && matches!(
                        simple,
                        Simple::Any(NamespaceRule::Any | NamespaceRule::Only(_))
                    );
                if !is_needless {
                    write_simple(&mut out, simple);
                }
            }
        }
        if let Some(pseudo) = &self.pseudo {
            pseudo.write(&mut out);
        }
        for state in &self.pseudo_states {
            let _ = write!(out, ":{}", state.name());
        }
        f.write_str(&out)
    }
}

impl Display for SelectorList {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for (at, selector) in self.0.iter().enumerate() {
            if at > 0 {
                f.write_str(", ")?;
            }
            Display::fmt(selector, f)?;
        }
        Ok(())
    }
}
