//! Extraction by a specification that names fields and their selectors.

use crate::look::{Styles, attribute};
use crate::{Options, Resolver, line_of, markdown};
use css::{Matcher, Plain, SelectorList};
use dom::{Atom, Kind, NodeRef};
use json::Json;
use regex::{Captures, Regex, Text};

/// How deep fields may be nested.
const MOST_DEPTH: usize = 24;
/// How many fields and matches are looked at in all.
const MOST_VISITS: usize = 100_000;

/// Reads fields.
struct Reader<'s> {
    /// Knows what is visible.
    styles: &'s dyn Styles,
    /// Settings for Markdown.
    options: &'s Options,
    /// Resolves addresses.
    resolver: Resolver,
    /// Fields and matches looked at so far.
    visits: usize,
}

/// Reads the fields a specification asks for from what is below `root`. Fields
/// that cannot be read are null.
pub fn select(root: NodeRef, spec: &Json, styles: &dyn Styles, options: &Options) -> Json {
    let mut reader = Reader {
        styles,
        options,
        resolver: Resolver::new(root, options.url.as_ref()),
        visits: 0,
    };
    reader.fields(root, spec, 0)
}

/// Runs the regular expression of a field on its text.
fn rewrite(text: &str, field: &Json) -> Option<String> {
    let Some(pattern) = field.get("regex").as_str() else {
        return Some(text.to_owned());
    };
    let flags = field.get("flags").as_str().unwrap_or("u");
    let regex = Regex::from_text(pattern, flags).ok()?;
    let units: Vec<u16> = text.encode_utf16().collect();
    let give_up = || false;
    let find = |start: usize| {
        let found = regex.find(Text::Wide(&units), start, false, &give_up);
        found.ok().flatten()
    };
    let part = |captures: &Captures, group: usize| {
        let (start, end) = captures.get(group).copied().flatten()?;
        Some(String::from_utf16_lossy(&units[start..end]))
    };
    let Some(replacement) = field.get("replace").as_str() else {
        let group = field.get("group").as_i64().unwrap_or(0);
        return part(&find(0)?, usize::try_from(group).ok()?);
    };
    let mut out = String::new();
    let mut at = 0;
    while let Some(captures) = find(at) {
        let Some((start, end)) = captures[0] else {
            break;
        };
        out.push_str(&String::from_utf16_lossy(&units[at..start]));
        let mut rest = replacement;
        while let Some(dollar) = rest.find('$') {
            out.push_str(&rest[..dollar]);
            rest = &rest[dollar + 1..];
            match rest.bytes().next() {
                Some(digit @ b'0'..=b'9') => {
                    out.push_str(&part(&captures, usize::from(digit - b'0')).unwrap_or_default());
                    rest = &rest[1..];
                }
                Some(b'$') => {
                    out.push('$');
                    rest = &rest[1..];
                }
                _ => out.push('$'),
            }
        }
        out.push_str(rest);
        at = end;
        if start == end {
            if at >= units.len() {
                return Some(out);
            }
            let width = char::decode_utf16(units[at..].iter().copied())
                .next()
                .and_then(Result::ok)
                .map_or(1, char::len_utf16);
            out.push_str(&String::from_utf16_lossy(&units[at..at + width]));
            at += width;
        }
    }
    out.push_str(&String::from_utf16_lossy(&units[at..]));
    Some(out)
}

impl Reader<'_> {
    /// Reads all fields of an object.
    fn fields(&mut self, scope: NodeRef, spec: &Json, depth: usize) -> Json {
        if depth > MOST_DEPTH || !matches!(spec, Json::Object(_)) {
            return Json::Null;
        }
        let mut out = json::object! {};
        for (name, field) in spec.members() {
            let value = self.field(scope, field, depth);
            out.set(name, value);
        }
        out
    }

    /// Reads one field.
    fn field(&mut self, scope: NodeRef, field: &Json, depth: usize) -> Json {
        self.visits += 1;
        if self.visits > MOST_VISITS {
            return Json::Null;
        }
        let selector = field.as_str().or_else(|| field.get("selector").as_str());
        let all = field.get("all").as_bool().or(field.get("list").as_bool());
        let all = all.unwrap_or(false);
        if selector.is_none() && !matches!(field, Json::Object(_)) {
            return Json::Null;
        }
        let nodes = match selector.map(str::trim) {
            None | Some(":scope") => vec![scope],
            Some(selector) => {
                let Some(list) = SelectorList::parse(selector) else {
                    return Json::Null;
                };
                let matcher = Matcher::new(&Plain).with_scope(scope);
                let most = if all { MOST_VISITS } else { 1 };
                matcher.find(scope, &list).take(most).collect()
            }
        };
        if !all {
            let first = nodes.first();
            return first.map_or(Json::Null, |node| self.value(*node, field, depth));
        }
        let values = nodes.into_iter().map_while(|node| {
            self.visits += 1;
            (self.visits <= MOST_VISITS).then(|| self.value(node, field, depth))
        });
        Json::from(values.collect::<Vec<_>>())
    }

    /// Reads the value of a field from its element.
    fn value(&mut self, node: NodeRef, field: &Json, depth: usize) -> Json {
        let nested = field.get("fields");
        if !nested.is_null() {
            return self.fields(node, nested, depth + 1);
        }
        let kind = field.get("type").as_str().unwrap_or("text");
        let text = if let Some(name) = field.get("attr").as_str() {
            let name = Atom::new(&name.to_ascii_lowercase());
            let has = node
                .as_element()
                .is_some_and(|element| element.has_attribute(name));
            if !has {
                return Json::Null;
            }
            let value = attribute(node, name);
            if field.get("absolute").as_bool() == Some(true) {
                self.resolver.resolve(&value)
            } else {
                value
            }
        } else {
            match kind {
                "html" => html::inner_html(node, false),
                "outer_html" if node.kind() == Kind::Element => html::outer_html(node, false),
                "outer_html" => html::inner_html(node, false),
                "markdown" => markdown(node, self.styles, self.options).trim_end().into(),
                _ => line_of(node, self.styles),
            }
        };
        let Some(text) = rewrite(&text, field) else {
            return Json::Null;
        };
        if kind != "number" {
            return text.into();
        }
        let number = text.trim().parse::<f64>().ok();
        number.filter(|number| number.is_finite()).into()
    }
}

#[cfg(test)]
mod tests {
    use super::select;
    use crate::{Defaults, Options};
    use gc::Heap;
    use json::Json;
    use url::Url;

    #[test]
    fn fields_are_read() {
        let markup = "<h1>Shop</h1><main><div class=p data-id=7><h2>Tea</h2><a href=/t>x</a>\
                      <b class=price>€ 1,234.50 per kg</b><i><u>m</u></i></div>\
                      <div class=p><h2>Milk</h2></div></main>";
        let spec = r#"{"title":"h1","none":"h6","bad":"[","products":{"selector":".p","all":true,"fields":{
            "id":{"attr":"data-id","type":"number"},"name":"h2",
            "url":{"selector":"a","attr":"href","absolute":true},
            "price":{"selector":".price","regex":"[^0-9.]+","replace":"","type":"number"},
            "unit":{"selector":".price","regex":"per (.+)","group":1},
            "markup":{"selector":"i","type":"html"}}}}"#;
        let heap = Heap::new();
        let options = Options {
            url: Url::parse("https://example.test/", None),
            ..Options::default()
        };
        let got = heap.pause(|| {
            let document = html::parse(&heap, markup, html::Options::default());
            select(document, &Json::parse(spec).unwrap(), &Defaults, &options).to_string()
        });
        assert_eq!(
            got,
            r#"{"title":"Shop","none":null,"bad":null,"products":[{"id":7,"name":"Tea","url":"https://example.test/t","price":1234.5,"unit":"kg","markup":"<u>m</u>"},{"id":null,"name":"Milk","url":null,"price":null,"unit":null,"markup":null}]}"#
        );
    }

    #[test]
    fn replacements_name_groups() {
        let field = Json::parse(r#"{"regex":"(\\w)(\\w)?","replace":"$2$1$$"}"#).unwrap();
        assert_eq!(super::rewrite("ab c", &field).as_deref(), Some("ba$ c$"));
        let field = Json::parse(r#"{"regex":"x*","replace":"-"}"#).unwrap();
        assert_eq!(super::rewrite("a😀", &field).as_deref(), Some("-a-😀-"));
    }
}
