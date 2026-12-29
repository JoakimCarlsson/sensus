//! Turns trees back into markup.

use dom::{Atom, Kind, Namespace, NodeRef, name};

/// Elements that have no end tag.
fn is_void(local: Atom) -> bool {
    [
        name::area,
        name::base,
        name::basefont,
        name::bgsound,
        name::br,
        name::col,
        name::embed,
        name::frame,
        name::hr,
        name::img,
        name::input,
        name::keygen,
        name::link,
        name::meta,
        name::param,
        name::source,
        name::track,
        name::wbr,
    ]
    .contains(&local)
}

/// Elements whose text is written without escapes.
fn is_raw(local: Atom) -> bool {
    [
        name::style,
        name::script,
        name::xmp,
        name::iframe,
        name::noembed,
        name::noframes,
        name::plaintext,
    ]
    .contains(&local)
}

/// Appends `text` to `out` with the characters in `special` replaced.
fn escape(out: &mut String, text: &str, attribute: bool) {
    let mut done = 0;
    let bytes = text.as_bytes();
    for (at, byte) in bytes.iter().enumerate() {
        let (length, replacement) = match byte {
            b'&' => (1, "&amp;"),
            b'<' => (1, "&lt;"),
            b'>' => (1, "&gt;"),
            b'"' if attribute => (1, "&quot;"),
            0xc2 if bytes.get(at + 1) == Some(&0xa0) => (2, "&nbsp;"),
            _ => continue,
        };
        out.push_str(&text[done..at]);
        out.push_str(replacement);
        done = at + length;
    }
    out.push_str(&text[done..]);
}

/// Appends `text` to `out`, escaped for use between tags.
pub fn escape_text(out: &mut String, text: &str) {
    escape(out, text, false);
}

/// Appends `value` to `out`, escaped for use in a double-quoted attribute.
pub fn escape_attribute(out: &mut String, value: &str) {
    escape(out, value, true);
}

/// Returns the markup of what is inside a node.
///
/// `scripting` says whether scripts run, in which case the text of `noscript`
/// elements is not escaped.
pub fn inner_html(node: NodeRef, scripting: bool) -> String {
    inner_html_with(node, scripting, &|_| false, &|_| false, &|_| false)
}

/// Returns the markup of what is inside a node together with the shadow roots
/// for which `shows` is true, as templates that declare them. `lacks` tells
/// which of their hosts have no registry of custom elements.
pub fn inner_html_with(
    node: NodeRef,
    scripting: bool,
    shows: &dyn Fn(NodeRef) -> bool,
    lacks: &dyn Fn(NodeRef) -> bool,
    marks: &dyn Fn(NodeRef) -> bool,
) -> String {
    let style = Style {
        scripting,
        shows,
        lacks,
        marks,
    };
    let mut out = String::new();
    if !node.is_html(name::template)
        && let Some(element) = node.as_element()
        && element.namespace == Namespace::Html
        && is_void(element.local)
    {
        return out;
    }
    let mut open = vec![Frame {
        next: contents(node).first(),
        end: None,
    }];
    write_shadow(&mut out, node, &style, &mut open);
    write_from(&mut out, &style, &mut open);
    out
}

/// Returns the markup of a node with everything inside it.
pub fn outer_html(node: NodeRef, scripting: bool) -> String {
    outer_html_with(node, scripting, &|_| false)
}

/// Returns the markup of a node with everything inside it, where `marks` tells
/// which HTML elements are written with an empty `customelementregistry`
/// attribute they do not have.
pub fn outer_html_with(node: NodeRef, scripting: bool, marks: &dyn Fn(NodeRef) -> bool) -> String {
    let mut out = String::new();
    let mut open = Vec::new();
    let style = Style {
        scripting,
        shows: &|_| false,
        lacks: &|_| false,
        marks,
    };
    write_open(&mut out, node, &style, &mut open);
    write_from(&mut out, &style, &mut open);
    out
}

/// How markup is written.
struct Style<'a> {
    /// Whether scripts run.
    scripting: bool,
    /// Tells which shadow roots are written.
    shows: &'a dyn Fn(NodeRef) -> bool,
    /// Tells which hosts have no registry of custom elements.
    lacks: &'a dyn Fn(NodeRef) -> bool,
    /// Tells which elements say that their registry is not the expected one.
    marks: &'a dyn Fn(NodeRef) -> bool,
}

/// Opens the template that declares the shadow root of an element, if it is
/// written.
fn write_shadow(out: &mut String, node: NodeRef, style: &Style<'_>, open: &mut Vec<Frame>) {
    let Some(root) = node.shadow().filter(|root| (style.shows)(*root)) else {
        return;
    };
    let shadow = root.as_shadow().expect("it is a shadow root");
    let options = shadow.options.get();
    out.push_str("<template shadowrootmode=\"");
    out.push_str(if options.open { "open" } else { "closed" });
    out.push('"');
    for (is_on, name) in [
        (options.delegates_focus, "delegatesfocus"),
        (options.serializable, "serializable"),
        (options.clonable, "clonable"),
    ] {
        if is_on {
            out.push_str(" shadowroot");
            out.push_str(name);
            out.push_str("=\"\"");
        }
    }
    if shadow.registry.get().is_some() || options.null_registry && !(style.lacks)(node) {
        out.push_str(" shadowrootcustomelementregistry=\"\"");
    }
    out.push('>');
    open.push(Frame {
        next: root.first(),
        end: Some(name::template),
    });
}

/// A node whose children are being written.
struct Frame {
    /// The child to write next.
    next: Option<NodeRef>,
    /// The name of the end tag to write afterwards.
    end: Option<Atom>,
}

/// Returns the node that holds the children to write.
fn contents(node: NodeRef) -> NodeRef {
    match node.as_element() {
        Some(element) if node.is_html(name::template) => element.inner.get().unwrap_or(node),
        _ => node,
    }
}

/// Writes nodes until every open one is closed.
fn write_from(out: &mut String, style: &Style<'_>, open: &mut Vec<Frame>) {
    while let Some(frame) = open.last_mut() {
        if let Some(node) = frame.next {
            frame.next = node.next();
            write_open(out, node, style, open);
            continue;
        }
        if let Some(end) = frame.end {
            out.push_str("</");
            out.push_str(end.as_str());
            out.push('>');
        }
        open.pop();
    }
}

/// Writes a node up to its children, which are left to `open`.
fn write_open(out: &mut String, node: NodeRef, style: &Style<'_>, open: &mut Vec<Frame>) {
    if let Some(element) = node.as_element() {
        let known = matches!(
            element.namespace,
            Namespace::Html | Namespace::Svg | Namespace::MathMl
        );
        let tag = if known {
            element.local
        } else {
            element.qualified()
        };
        out.push('<');
        out.push_str(tag.as_str());
        if element.namespace == Namespace::Html
            && (style.marks)(node)
            && element
                .attribute(Atom::new("customelementregistry"))
                .is_none()
        {
            out.push_str(" customelementregistry=\"\"");
        }
        for attribute in element.attributes().iter() {
            out.push(' ');
            match attribute.namespace {
                Namespace::None => {}
                Namespace::Xml => out.push_str("xml:"),
                Namespace::Xmlns if attribute.local != name::xmlns => out.push_str("xmlns:"),
                Namespace::Xmlns => {}
                Namespace::XLink => out.push_str("xlink:"),
                _ if !attribute.prefix.is_empty() => {
                    out.push_str(attribute.prefix.as_str());
                    out.push(':');
                }
                _ => {}
            }
            out.push_str(attribute.local.as_str());
            out.push_str("=\"");
            escape_attribute(out, &attribute.value);
            out.push('"');
        }
        out.push('>');
        if element.namespace == Namespace::Html && is_void(element.local) {
            return;
        }
        open.push(Frame {
            next: contents(node).first(),
            end: Some(tag),
        });
        write_shadow(out, node, style, open);
        return;
    }
    let Some(text) = node.as_character() else {
        open.push(Frame {
            next: node.first(),
            end: None,
        });
        return;
    };
    let data = text.data();
    match node.kind() {
        Kind::Text | Kind::CData => {
            let raw = node.parent().is_some_and(|parent| {
                parent.as_element().is_some_and(|parent| {
                    parent.namespace == Namespace::Html
                        && (is_raw(parent.local)
                            || (style.scripting && parent.local == name::noscript))
                })
            });
            if raw {
                out.push_str(&data);
            } else {
                escape_text(out, &data);
            }
        }
        Kind::Comment => {
            out.push_str("<!--");
            out.push_str(&data);
            out.push_str("-->");
        }
        Kind::Instruction => {
            out.push_str("<?");
            out.push_str(text.name.as_str());
            out.push(' ');
            out.push_str(&data);
            out.push_str("?>");
        }
        _ => {
            out.push_str("<!DOCTYPE ");
            out.push_str(text.name.as_str());
            out.push('>');
        }
    }
}
