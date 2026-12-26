//! Tests of the readers on small documents.

use crate::{Defaults, Options, links, markdown, metadata, tables_csv, tables_json, text};
use dom::NodeRef;
use gc::Heap;
use url::Url;

/// Parses a document at `https://example.test/d/` and reads it.
fn read<R>(markup: &str, reader: impl FnOnce(NodeRef, &Options) -> R) -> R {
    let heap = Heap::new();
    let options = Options {
        url: Url::parse("https://example.test/d/", None),
        ..Options::default()
    };
    heap.pause(|| {
        reader(
            html::parse(&heap, markup, html::Options::default()),
            &options,
        )
    })
}

/// Checks the Markdown of a document.
#[track_caller]
fn check(markup: &str, wanted: &str) {
    let got = read(markup, |document, options| {
        markdown(document, &Defaults, options)
    });
    assert_eq!(got.trim_end_matches('\n'), wanted);
}

#[test]
fn blocks() {
    check(
        "<h1>Head <em>x</em></h1><p>One <b>two</b> <a href='/a?b=1'>link *s*</a> <code>a`b</code><br>next</p><hr>end",
        "# Head *x*\n\nOne **two** [link \\*s\\*](https://example.test/a?b=1) ``a`b``  \nnext\n\n---\n\nend",
    );
    check(
        "<div>a<div>b</div>c</div>d<blockquote><p>q</p><p>r</p></blockquote>",
        "a\n\nb\n\nc\n\nd\n\n> q\n>\n> r",
    );
    check(
        "<pre>a\n b</pre><pre><code class='x lang-js'>``` x\n</code></pre>",
        "```\na\n b\n```\n\n````js\n``` x\n````",
    );
}

#[test]
fn lists() {
    check(
        "<ul><li>a<ul><li>b</li></ul></li><li><p>c</p><p>d</p></li></ul><ol start=3><li>x<li>y</ol>",
        "- a\n  - b\n- c\n\n  d\n\n3. x\n4. y",
    );
    check(
        "<ol><li>a<ol><li>b<ul><li>c</ul></ol><p>z</ol>",
        "1. a\n   1. b\n      - c\n\n   z",
    );
    check(
        "<ul><li><input type=checkbox checked> done<li><input type=checkbox> no</ul>",
        "- [x] done\n- [ ] no",
    );
    check(
        "<blockquote><ul><li>a</ul><pre>c</pre></blockquote>",
        "> - a\n>\n> ```\n> c\n> ```",
    );
}

#[test]
fn inline_marks() {
    check(
        "<b> x </b>y<i>z</i><b></b> <span hidden>h</span>",
        "**x** y*z*",
    );
    check(
        "<a href=x><h2>T</h2><p>para</p></a><a href='x y(z)' title=tt>t</a><a>n</a><a href='javascript:x()'>j</a>",
        "## [T](https://example.test/d/x)\n\npara\n\n[t](https://example.test/d/x%20y(z) \"tt\")nj",
    );
    check(
        "<img src=x alt='a]b'><img src='data:,'>",
        "![a\\]b](https://example.test/d/x)",
    );
}

#[test]
fn text_is_escaped() {
    check("a_b *x* [y] # z", "a_b \\*x\\* [y] # z");
    check(
        "<p># h<p>1. x<p>+ a<p>- b<p>-c",
        "\\# h\n\n1\\. x\n\n\\+ a\n\n\\- b\n\n-c",
    );
    check(
        "&lt;b> &amp;amp; a\\b a &amp; b",
        "\\<b> \\&amp; a\\b a & b",
    );
}

#[test]
fn tables() {
    let markup = "<table><tr><th>A<th>B<tr><td rowspan=2>1|2<td>x<br>y<tr><td colspan=2>\"3\", z</table>\
                  <table role=presentation><tr><td>l<td>m</table>";
    check(
        markup,
        "| A | B | |\n| --- | --- | --- |\n| 1\\|2 | x<br>y | |\n| 1\\|2 | \"3\", z | |\n\nl m",
    );
    let json = read(markup, |document, _| {
        tables_json(document, &Defaults).to_string()
    });
    assert_eq!(
        json,
        r#"[[["A","B",""],["1|2","x y",""],["1|2","\"3\", z",""]]]"#
    );
    let csv = read(markup, |document, _| tables_csv(document, &Defaults));
    assert_eq!(csv, "A,B,\r\n1|2,x y,\r\n1|2,\"\"\"3\"\", z\",\r\n");
}

#[test]
fn plain_text() {
    let markup = "<title>t</title><nav>nav</nav><h1>Head <em>x</em></h1><p>One  two\n<br>next</p><ul><li>a<li>b</ul>\
                  <pre>a\n b</pre><table><tr><td>1<td>2<tr><td>3</table>";
    let got = read(markup, |document, _| text(document, &Defaults));
    assert_eq!(got, "nav\nHead x\n\nOne two\nnext\n\na\nb\na\n b\n1\t2\n3");
}

#[test]
fn links_and_metadata() {
    let markup = "<html lang=en><title> A  b </title><base href=/base/><meta name=Description content=d>\
                  <meta property=og:image content=1><meta property=og:image content=2>\
                  <link rel=canonical href=c><link rel=alternate type=application/rss+xml href=f>\
                  <script type=application/ld+json>{\"a\":1}</script>\
                  <a href=x rel=next> X  y</a><a href=x>again</a><a href=https://other.test/>o</a>\
                  <div itemscope itemtype=T><b itemprop=n>v</b><i itemprop=s itemscope></i></div>";
    let found = read(markup, |document, options| {
        links(document, &Defaults, options)
    });
    assert_eq!(
        found.to_string(),
        r#"[{"url":"https://example.test/base/x","text":"X y","rel":"next","internal":true},{"url":"https://other.test/","text":"o","rel":"","internal":false}]"#
    );
    let data = read(markup, metadata);
    assert_eq!(data.get("title").as_str(), Some("A b"));
    assert_eq!(data.get("description").as_str(), Some("d"));
    assert_eq!(data.get("language").as_str(), Some("en"));
    assert_eq!(
        data.get("canonical").as_str(),
        Some("https://example.test/base/c")
    );
    assert_eq!(data.get("open_graph").to_string(), r#"{"image":["1","2"]}"#);
    assert_eq!(data.get("feeds").items().len(), 1);
    assert_eq!(data.get("json_ld").to_string(), r#"[{"a":1}]"#);
    assert_eq!(
        data.get("microdata").to_string(),
        r#"[{"types":["T"],"id":"","properties":{"n":["v"],"s":[{"types":[],"id":"","properties":{}}]}}]"#
    );
}

#[test]
fn main_content_leaves_out_the_rest() {
    let prose = "Some words that make up a paragraph of the article itself. ".repeat(5);
    for (open, close) in [("<article>", "</article>"), ("<div><div>", "</div></div>")] {
        let markup = format!(
            "<nav><a href=/>Home</a></nav><div class=sidebar><p>{prose}</p></div>{open}<h1>T</h1><p>{prose}</p><p>{prose}</p>{close}<footer>f</footer>"
        );
        let got = read(&markup, |document, options| {
            let options = Options {
                main_only: true,
                ..options.clone()
            };
            markdown(document, &Defaults, &options)
        });
        assert!(got.starts_with("# T\n\nSome words"), "{got}");
        assert!(
            !got.contains("Home") && got.trim_end().ends_with("itself."),
            "{got}"
        );
    }
}
