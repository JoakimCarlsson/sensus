//! Runs the public parser suites, which `tools/suites.sh` puts in
//! `build/suites`. Without them these tests do nothing.

use dom::{Atom, Kind, Mode, Namespace, Node, NodeRef, Quirks, name};
use gc::Heap;
use html::{Options, State, Token, Tokenizer};
use json::Json;
use std::fs;
use std::path::PathBuf;

/// Returns the files with an extension in a folder of the suites.
fn files(folder: &str, extension: &str) -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build/suites");
    let Ok(entries) = fs::read_dir(root.join(folder)) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .collect();
    files.sort();
    files
}

/// Writes a tree the way the suite does.
fn dump(node: NodeRef, depth: usize, out: &mut String) {
    let line = |out: &mut String, depth: usize, text: &str| {
        out.push_str("| ");
        out.push_str(&"  ".repeat(depth));
        out.push_str(text);
        out.push('\n');
    };
    if let Some(element) = node.as_element() {
        let space = match element.namespace {
            Namespace::Svg => "svg ",
            Namespace::MathMl => "math ",
            _ => "",
        };
        line(out, depth, &format!("<{space}{}>", element.local));
        let mut attributes: Vec<_> = element
            .attributes()
            .iter()
            .map(|item| {
                let space = match item.namespace {
                    Namespace::XLink => "xlink ",
                    Namespace::Xml => "xml ",
                    Namespace::Xmlns => "xmlns ",
                    _ => "",
                };
                format!("{space}{}=\"{}\"", item.local, item.value)
            })
            .collect();
        attributes.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        for attribute in attributes {
            line(out, depth + 1, &attribute);
        }
        if node.is_html(name::template) {
            line(out, depth + 1, "content");
            for child in element.inner.get().unwrap().children() {
                dump(child, depth + 2, out);
            }
        }
    } else if let Some(text) = node.as_character() {
        let data = text.data();
        let shown = match node.kind() {
            Kind::Comment => format!("<!-- {data} -->"),
            Kind::Instruction => format!("<?{} {data}?>", text.name),
            Kind::Doctype => match text.identifiers.as_deref() {
                Some((public, system)) if !public.is_empty() || !system.is_empty() => {
                    format!("<!DOCTYPE {} \"{public}\" \"{system}\">", text.name)
                }
                _ => format!("<!DOCTYPE {}>", text.name),
            },
            _ => format!("\"{data}\""),
        };
        line(out, depth, &shown);
    }
    for child in node.children() {
        dump(child, depth + 1, out);
    }
}

/// One tree construction test.
#[derive(Default)]
struct Case {
    data: String,
    fragment: Option<String>,
    document: String,
    scripting: Option<bool>,
}

/// Reads the tests of a file.
fn cases(text: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut section = "";
    for line in text.split('\n') {
        if line == "#data" {
            cases.push(Case::default());
        }
        if line.starts_with('#') && !(section == "#data" && !line.starts_with("#errors")) {
            let known = [
                "#data",
                "#errors",
                "#new-errors",
                "#document",
                "#document-fragment",
                "#script-on",
                "#script-off",
                "#description",
            ];
            if let Some(found) = known.iter().find(|name| **name == line) {
                section = found;
                let Some(case) = cases.last_mut() else {
                    continue;
                };
                match section {
                    "#script-on" => case.scripting = Some(true),
                    "#script-off" => case.scripting = Some(false),
                    _ => {}
                }
                continue;
            }
        }
        let Some(case) = cases.last_mut() else {
            continue;
        };
        match section {
            "#data" => {
                case.data.push_str(line);
                case.data.push('\n');
            }
            "#document-fragment" => case.fragment = Some(line.into()),
            "#document" => {
                case.document.push_str(line);
                case.document.push('\n');
            }
            _ => {}
        }
    }
    for case in &mut cases {
        case.data.pop();
        let end = case.document.trim_end_matches('\n').len();
        case.document.truncate(end);
        case.document.push('\n');
    }
    cases
}

/// Parses the input of a test and writes the result.
fn build(heap: &Heap, case: &Case, scripting: bool, pieces: usize) -> String {
    let options = Options {
        scripting,
        ..Options::default()
    };
    let mut out = String::new();
    let root = match &case.fragment {
        Some(context) => {
            let (namespace, local) = match context.split_once(' ') {
                Some(("svg", local)) => (Namespace::Svg, local),
                Some(("math", local)) => (Namespace::MathMl, local),
                _ => (Namespace::Html, context.as_str()),
            };
            let document = Node::document(heap, Mode::Html);
            let local = Atom::new(local);
            let context = Node::element(heap, document, namespace, Atom::EMPTY, local);
            html::parse_fragment(heap, context, &case.data, options, None).0
        }
        None if pieces == 1 => html::parse(heap, &case.data, options),
        None => heap.pause(|| {
            let document = Node::document(heap, Mode::Html);
            let mut parser = html::Parser::new(document, options);
            for c in case.data.chars() {
                parser.feed(c.encode_utf8(&mut [0; 4]));
                while matches!(parser.run(heap), html::Step::Script(_)) {}
            }
            parser.finish();
            while !matches!(parser.run(heap), html::Step::Done) {}
            document
        }),
    };
    for child in root.children() {
        dump(child, 0, &mut out);
    }
    out
}

/// Reports whether a case expects a copy of the chosen option in
/// `selectedcontent`. The select element makes that copy in a microtask, so the
/// parser alone cannot.
fn needs_microtask(case: &Case) -> bool {
    case.document.contains("<selectedcontent>\n|           \"")
}

#[test]
fn tree_construction() {
    let heap = Heap::new();
    let mut total = 0;
    let mut failures = Vec::new();
    for path in files("wpt/html/syntax/parsing/resources", "dat") {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if file.starts_with("scripted") {
            continue;
        }
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        for (index, case) in cases(&text).iter().enumerate() {
            for scripting in [false, true] {
                if case.scripting.is_some_and(|wanted| wanted != scripting) || needs_microtask(case)
                {
                    continue;
                }
                for pieces in [1, 0] {
                    total += 1;
                    let got = build(&heap, case, scripting, pieces);
                    if got != case.document {
                        failures.push(format!(
                            "{file} #{index} scripting={scripting} whole={pieces}\n{}\n--- wanted\n{}--- got\n{got}",
                            case.data, case.document
                        ));
                    }
                }
            }
        }
    }
    println!("{} of {total} passed", total - failures.len());
    for failure in failures.iter().take(12) {
        println!("{failure}");
    }
    assert!(failures.is_empty(), "{} failures", failures.len());
}

/// Undoes the second layer of escapes some tests have.
fn unescape(text: &str) -> String {
    Json::parse(&format!("\"{}\"", text.replace('"', "\\\"")))
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| text.into())
}

/// Turns tokens into the form the suite uses.
fn tokens(input: &str, state: State, last: Option<&str>) -> Vec<Json> {
    let mut tokenizer = Tokenizer::new();
    tokenizer.set_state(state);
    if let Some(last) = last {
        tokenizer.set_last_start(Atom::new(last));
    }
    tokenizer.feed(input);
    tokenizer.finish();
    let mut out: Vec<Json> = Vec::new();
    let mut text = String::new();
    loop {
        let token = tokenizer.next(false).unwrap();
        match &token {
            Token::Text(more) => {
                text.push_str(more);
                continue;
            }
            Token::Null => {
                text.push(if state == State::Data || state == State::Cdata {
                    '\0'
                } else {
                    '\u{fffd}'
                });
                continue;
            }
            _ => {}
        }
        if !text.is_empty() {
            out.push(vec![Json::from("Character"), std::mem::take(&mut text).into()].into());
        }
        out.push(match token {
            Token::End0fInput => return out,
            Token::Doctype(doctype) => Json::Array(vec![
                "DOCTYPE".into(),
                doctype.name.into(),
                doctype.public.into(),
                doctype.system.into(),
                (!doctype.force_quirks).into(),
            ]),
            Token::Start(tag) => {
                let mut attributes = json::object! {};
                for item in &tag.attributes {
                    attributes.set(item.local.as_str(), &*item.value);
                }
                let mut token = vec!["StartTag".into(), tag.name.as_str().into(), attributes];
                if tag.self_closing {
                    token.push(true.into());
                }
                Json::Array(token)
            }
            Token::End(tag) => Json::Array(vec!["EndTag".into(), tag.name.as_str().into()]),
            Token::Comment(text) => Json::Array(vec!["Comment".into(), (*text).into()]),
            Token::Instruction(target, data) => Json::Array(vec![
                "ProcessingInstruction".into(),
                target.into(),
                (*data).into(),
            ]),
            Token::Text(_) | Token::Null => unreachable!(),
        });
    }
}

#[test]
fn tokenizer() {
    let mut total = 0;
    let mut failures = Vec::new();
    for path in files("html5lib-tests/tokenizer", "test") {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if file == "xmlViolation.test" {
            continue;
        }
        let suite = Json::parse(&fs::read_to_string(&path).unwrap()).unwrap();
        for test in suite.get("tests").items() {
            let twice = test.get("doubleEscaped").as_bool() == Some(true);
            let input = test.get("input").as_str().unwrap();
            let mut wanted = test.get("output").clone();
            let input = if twice { unescape(input) } else { input.into() };
            if twice {
                wanted = Json::parse(&unescape_tokens(&wanted)).unwrap();
            }
            let states = test.get("initialStates");
            let names: Vec<&str> = match states.items() {
                [] => vec!["Data state"],
                items => items.iter().filter_map(Json::as_str).collect(),
            };
            for name in names {
                let state = match name {
                    "Data state" => State::Data,
                    "PLAINTEXT state" => State::Plaintext,
                    "RCDATA state" => State::Rcdata,
                    "RAWTEXT state" => State::Rawtext,
                    "Script data state" => State::Script,
                    _ => State::Cdata,
                };
                total += 1;
                let got = tokens(&input, state, test.get("lastStartTag").as_str());
                let mut wanted = wanted.clone();
                if let Json::Array(items) = &mut wanted {
                    for item in items {
                        sort_attributes(item);
                    }
                }
                let mut got = Json::Array(got);
                if let Json::Array(items) = &mut got {
                    items.iter_mut().for_each(sort_attributes);
                }
                if got != wanted {
                    failures.push(format!(
                        "{file} {name} {input:?}\n want {wanted}\n got  {got}"
                    ));
                }
            }
        }
    }
    println!("{} of {total} passed", total - failures.len());
    for failure in failures.iter().take(25) {
        println!("{failure}");
    }
    assert!(failures.is_empty(), "{} failures", failures.len());
}

/// Puts attributes in order, since the suite does not define one.
fn sort_attributes(token: &mut Json) {
    if let Json::Array(parts) = token {
        for part in parts {
            if let Json::Object(members) = part {
                members.sort_by(|a, b| a.0.cmp(&b.0));
            }
        }
    }
}

/// Undoes the second layer of escapes in expected tokens.
fn unescape_tokens(tokens: &Json) -> String {
    tokens.to_string().replace("\\\\u", "\\u")
}

#[test]
fn quirks_follow_the_doctype() {
    let heap = Heap::new();
    for (text, wanted) in [
        ("<!DOCTYPE html>", Quirks::No),
        ("<p>", Quirks::Yes),
        (
            "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"x\">",
            Quirks::Limited,
        ),
    ] {
        let document = html::parse(&heap, text, Options::default());
        assert_eq!(
            document.as_document().unwrap().quirks.get(),
            wanted,
            "{text}"
        );
    }
}

#[test]
fn markup_survives_a_round_trip() {
    let heap = Heap::new();
    let text = "<!DOCTYPE html><html><head><title>a &amp; b</title></head><body class=\"x &quot;y&quot;\"><p>1&nbsp;&lt; 2<br><template><td>in</td></template><!-- note --></p><script>a < b && c</script></body></html>";
    let document = html::parse(&heap, text, Options::default());
    assert_eq!(html::inner_html(document, true), text);
}

#[test]
fn written_text_goes_before_the_rest() {
    let heap = Heap::new();
    let document = Node::document(&heap, Mode::Html);
    let mut parser = html::Parser::new(document, Options::default());
    parser.feed("<body>a<script></script>d");
    let step = parser.run(&heap);
    assert!(matches!(step, html::Step::Script(_)), "{step:?}");
    let old = parser.tokenizer().open_insertion();
    parser.tokenizer().write("<b>b");
    assert!(matches!(parser.run(&heap), html::Step::NeedInput));
    parser.tokenizer().write("</b>c");
    parser.tokenizer().close_insertion(old);
    parser.finish();
    while !matches!(parser.run(&heap), html::Step::Done) {}
    let body = document.first().unwrap().last().unwrap();
    assert_eq!(html::inner_html(body, true), "a<script></script><b>b</b>cd");
}
