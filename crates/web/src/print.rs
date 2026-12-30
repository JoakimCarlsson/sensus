//! Documents as they are printed: cut into pages of a paper, with headers and
//! footers, links and an outline, written as a PDF file.

use crate::document::info;
use crate::web::Web;
use css::block::{Block, Target};
use css::sheet::RuleKind;
use css::{Property, Word};
use dom::{NodeRef, Tree};
use layout::Len;
use layout::view::View;
use render::Shot;
use std::time::{SystemTime, UNIX_EPOCH};

/// How many CSS pixels an inch has.
const PIXELS_PER_INCH: f64 = 96.0;
/// How many points a CSS pixel has.
const POINTS_PER_PIXEL: f64 = 0.75;
/// The most pages that are written.
const MOST_PAGES: usize = 2000;
/// The header that is used if none is given.
const HEADER: &str = "<div style='display:flex;width:100%;padding:0 24px'>\
    <span class='date'></span><span class='title' style='flex:1;text-align:center'></span></div>";
/// The footer that is used if none is given.
const FOOTER: &str = "<div style='display:flex;width:100%;padding:0 24px'>\
    <span class='url' style='flex:1'></span>\
    <span><span class='pageNumber'></span>/<span class='totalPages'></span></span></div>";

/// How a document is printed. Lengths are in inches.
#[derive(Clone, Debug)]
pub struct Printing {
    /// The width of the paper.
    pub paper_width: f64,
    /// Its height.
    pub paper_height: f64,
    /// Whether the paper is turned on its side.
    pub landscape: bool,
    /// The top, right, bottom and left margins.
    pub margins: [f64; 4],
    /// How much the content is scaled.
    pub scale: f64,
    /// Whether backgrounds are printed.
    pub backgrounds: bool,
    /// Whether every page has a header and a footer.
    pub header_footer: bool,
    /// The markup of the header, or nothing for the usual one.
    pub header: Option<String>,
    /// The markup of the footer, or nothing for the usual one.
    pub footer: Option<String>,
    /// The pages that are wanted, such as `1-3, 5`. Empty for all of them.
    pub page_ranges: String,
    /// Whether the size that `@page` asks for goes before the paper.
    pub prefer_css_size: bool,
    /// Whether the file has an outline of the headings.
    pub outline: bool,
    /// Whether the file says what assistive technology needs of it.
    pub tagged: bool,
}

impl Default for Printing {
    /// Returns how a browser prints if nothing is asked: on letter paper with
    /// margins of a centimetre.
    fn default() -> Printing {
        Printing {
            paper_width: 8.5,
            paper_height: 11.0,
            landscape: false,
            margins: [0.4; 4],
            scale: 1.0,
            backgrounds: false,
            header_footer: false,
            header: None,
            footer: None,
            page_ranges: String::new(),
            prefer_css_size: false,
            outline: false,
            tagged: false,
        }
    }
}

/// Returns the width and height of a named paper in inches, upright.
pub fn paper(name: &str) -> Option<(f64, f64)> {
    let size = match name.to_ascii_lowercase().as_str() {
        "letter" => (8.5, 11.0),
        "legal" => (8.5, 14.0),
        "tabloid" => (11.0, 17.0),
        "ledger" => (17.0, 11.0),
        "a0" => (33.1, 46.8),
        "a1" => (23.4, 33.1),
        "a2" => (16.54, 23.4),
        "a3" => (11.7, 16.54),
        "a4" => (8.27, 11.7),
        "a5" => (5.83, 8.27),
        "a6" => (4.13, 5.83),
        "b4" => (9.84, 13.9),
        "b5" => (6.93, 9.84),
        _ => return None,
    };
    Some(size)
}

/// Returns a length such as `1cm`, `0.5in` or `20px` in inches. A number
/// without a unit is in pixels.
pub fn inches(text: &str) -> Option<f64> {
    let text = text.trim().to_ascii_lowercase();
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != '+')
        .unwrap_or(text.len());
    let value: f64 = text[..end].parse().ok()?;
    let per_inch = match text[end..].trim() {
        "" | "px" => PIXELS_PER_INCH,
        "in" => 1.0,
        "cm" => 2.54,
        "mm" => 25.4,
        "q" => 101.6,
        "pt" => 72.0,
        "pc" => 6.0,
        "em" | "rem" => 6.0,
        _ => return None,
    };
    Some(value / per_inch)
}

/// Returns the numbers, from 0, of the pages that a text such as `1-3, 5` asks
/// for.
///
/// # Errors
///
/// Fails with what a browser says if the text is not a list of pages or starts
/// after the last one.
fn ranges(text: &str, count: usize) -> Result<Vec<usize>, &'static str> {
    if text.trim().is_empty() {
        return Ok((0..count).collect());
    }
    let mut wanted = vec![false; count];
    for part in text
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let number = |own: &str, missing: usize| match own.trim() {
            "" => Ok(missing),
            own => own.parse::<usize>().map_err(|_| "Page range syntax error"),
        };
        let (first, last) = match part.split_once('-') {
            Some((first, last)) => (number(first, 1)?, number(last, count)?),
            None => (number(part, 0)?, number(part, 0)?),
        };
        if first == 0 || last < first {
            return Err("Page range syntax error");
        }
        if first > count {
            return Err("Page range exceeds page count");
        }
        wanted[first - 1..last.min(count)].fill(true);
    }
    Ok((0..count).filter(|number| wanted[*number]).collect())
}

/// Returns today's date and time as headers show them, in universal time.
fn now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = days / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let (hour, minute) = (seconds / 3600 % 24, seconds / 60 % 60);
    let half = if hour < 12 { "AM" } else { "PM" };
    format!(
        "{month}/{day}/{:02}, {}:{minute:02} {half}",
        year % 100,
        (hour + 11) % 12 + 1
    )
}

impl Web {
    /// Prints a document that a window shows as a PDF file.
    ///
    /// # Errors
    ///
    /// Fails with what a browser says if the settings leave no room, the pages
    /// that are asked for do not exist or nothing shows the document.
    pub fn print(&self, document: NodeRef, wanted: &Printing) -> Result<Vec<u8>, &'static str> {
        if !(0.1..=2.0).contains(&wanted.scale) {
            return Err("Scale is outside [0.1 - 2.0] range");
        }
        let _ = self.view_of(document);
        let before = self.device.get();
        let own = info(document).ok_or("Printing failed")?;
        let scroll = own.scroll.replace((0.0, 0.0));
        let made = self.print_pages(document, wanted);
        own.scroll.set(scroll);
        self.device.set(before);
        crate::info::bump();
        made
    }

    /// Returns the paper and margins of the pages in inches, as the settings
    /// and the `@page` rules of a document give them.
    fn page_setup(&self, document: NodeRef, wanted: &Printing) -> ((f64, f64), [f64; 4]) {
        let (mut width, mut height) = (wanted.paper_width, wanted.paper_height);
        if wanted.landscape {
            std::mem::swap(&mut width, &mut height);
        }
        let mut margins = wanted.margins;
        let looks = self.looks(document);
        let rules = looks.styles.page_rules(document);
        for rule in &rules {
            let RuleKind::Page(selector, block) = &rule.kind else {
                continue;
            };
            if !selector.borrow().is_empty() {
                continue;
            }
            let block = block.get();
            let value = |property: Property| Block::get(&block, Target::Known(property));
            let sides = [
                Property::MARGIN_TOP,
                Property::MARGIN_RIGHT,
                Property::MARGIN_BOTTOM,
                Property::MARGIN_LEFT,
            ];
            for (margin, side) in margins.iter_mut().zip(sides) {
                if let Some(length) = inches(&value(side)) {
                    *margin = length;
                }
            }
            if !wanted.prefer_css_size {
                continue;
            }
            let size = value(Property::SIZE).to_ascii_lowercase();
            let lengths: Vec<f64> = size.split_whitespace().filter_map(inches).collect();
            match lengths[..] {
                [side] => (width, height) = (side, side),
                [across, down] => (width, height) = (across, down),
                _ => {
                    if let Some(named) = size.split_whitespace().find_map(paper) {
                        (width, height) = named;
                    }
                    let is_wide = size.contains("landscape");
                    if is_wide && width < height || size.contains("portrait") && width > height {
                        std::mem::swap(&mut width, &mut height);
                    }
                }
            }
        }
        ((width, height), margins)
    }

    /// Prints a document whose scroll and device are put back afterwards.
    ///
    /// # Errors
    ///
    /// Fails as [`Web::print`] does.
    fn print_pages(&self, document: NodeRef, wanted: &Printing) -> Result<Vec<u8>, &'static str> {
        let mut device = self.device.get();
        device.is_print = true;
        self.device.set(device);
        crate::info::bump();
        let ((width, height), margins) = self.page_setup(document, wanted);
        let across = (width - margins[1] - margins[3]) * PIXELS_PER_INCH;
        let down = (height - margins[0] - margins[2]) * PIXELS_PER_INCH;
        if across < 1.0 || down < 1.0 {
            return Err("invalid print parameters: content area is empty");
        }
        let mut scale = wanted.scale;
        let root = crate::document::root_element(document);
        let lay = |scale: f64| {
            let mut own = device;
            own.width = (across / scale).floor();
            own.height = (down / scale).floor();
            self.device.set(own);
            crate::info::bump();
            let scene = self.scene(document).ok_or("Printing failed")?;
            let view = View::paged(&scene, root, Some(Len::px(own.height)));
            let fragment = &view.spot(0).fragment;
            let all = fragment.padding_box().joined(&fragment.spill);
            let size = (all.size.width.to_f64(), all.size.height.to_f64());
            Ok::<_, &'static str>((scene, view, (own.width, own.height), size))
        };
        let (mut scene, mut view, mut page, mut size) = lay(scale)?;
        if size.0 > page.0 + 1.0 {
            scale /= (size.0 / page.0).min(2.0);
            (scene, view, page, size) = lay(scale)?;
        }
        let count = ((size.1 - 0.5) / page.1).ceil().max(1.0) as usize;
        let chosen = ranges(&wanted.page_ranges, count.min(MOST_PAGES))?;
        let points = |inches: f64| (inches * 72.0) as f32;
        let factor = (scale * POINTS_PER_PIXEL) as f32;
        let mut out = pdf::Document {
            title: crate::document::title_of(document),
            language: wanted.tagged.then(|| {
                let root = Tree::descendants(document).find(|node| node.as_element().is_some());
                let element = root.as_ref().and_then(|root| root.as_element());
                let language =
                    element.and_then(|element| element.attribute(dom::Atom::new("lang")));
                language.map_or_else(|| "en".to_owned(), |language| language.to_string())
            }),
            ..pdf::Document::default()
        };
        for number in &chosen {
            let shot = Shot {
                area: [0.0, *number as f64 * page.1, page.0, page.1],
                scale: 1.0,
                base: [0; 4],
            };
            let surface = render::record(&view, &scene, &shot, wanted.backgrounds);
            out.pages.push(pdf::Page {
                width: points(width),
                height: points(height),
                parts: vec![pdf::Part {
                    surface,
                    at: (points(margins[3]), points(margins[0])),
                    scale: factor,
                }],
                links: Vec::new(),
            });
        }
        let place = |x: f64, y: f64| {
            let number = (y / page.1).floor().max(0.0) as usize;
            let at = chosen.iter().position(|own| *own == number)?;
            let left = points(margins[3]) + x as f32 * factor;
            let top = points(margins[0]) + (y - number as f64 * page.1) as f32 * factor;
            Some((at, left, top))
        };
        let top_of = |node: NodeRef| {
            let rects = crate::boxes::element_rects(&scene, &view, node);
            rects.first().and_then(|rect| place(rect[0], rect[1]))
        };
        let here = self.base_url(document).to_string();
        let without = |address: &str| address.split('#').next().unwrap_or_default().to_owned();
        for node in Tree::descendants(document) {
            let Some(element) = node.as_element() else {
                continue;
            };
            if element.namespace != dom::Namespace::Html {
                continue;
            }
            let name = element.local.as_str();
            if wanted.outline
                && let [b'h', level @ b'1'..=b'6'] = name.as_bytes()
                && let Some((page, _, top)) = top_of(node)
            {
                let text: String = Tree::descendants(node)
                    .filter_map(|own| own.as_text().map(|text| text.to_string()))
                    .collect();
                out.marks.push(pdf::Mark {
                    level: level - b'0',
                    title: text.split_whitespace().collect::<Vec<_>>().join(" "),
                    page,
                    top,
                });
            }
            if name != "a" || self.scene_style_is_hidden(&view, node) {
                continue;
            }
            let Some(href) = element.attribute(dom::name::href) else {
                continue;
            };
            let base = self.base_url(document);
            let Some(address) = url::Url::parse(&href, Some(&base)).map(|url| url.to_string())
            else {
                continue;
            };
            let inside = address
                .split_once('#')
                .filter(|_| without(&address) == without(&here))
                .and_then(|_| render::Stage::target(&scene, Some(node), &address))
                .and_then(top_of);
            let target = match inside {
                Some((page, _, top)) => pdf::Target::Place(page, top),
                None => pdf::Target::Address(address),
            };
            for [x, y, w, h] in crate::boxes::element_rects(&scene, &view, node) {
                let Some((at, left, top)) = place(x, y) else {
                    continue;
                };
                out.pages[at].links.push(pdf::Link {
                    area: [left, top, left + w as f32 * factor, top + h as f32 * factor],
                    target: target.clone(),
                });
            }
        }
        if wanted.header_footer {
            self.add_headers(document, wanted, &chosen, count, &mut out, (width, height));
        }
        Ok(pdf::write(&out))
    }

    /// Reports whether an element is not seen.
    fn scene_style_is_hidden(&self, view: &View, node: NodeRef) -> bool {
        view.first_spot(node)
            .is_some_and(|spot| view.style(spot).word(Property::VISIBILITY) != Word::VISIBLE)
    }

    /// Puts the header and footer on every page.
    fn add_headers(
        &self,
        document: NodeRef,
        wanted: &Printing,
        chosen: &[usize],
        count: usize,
        out: &mut pdf::Document,
        paper: (f64, f64),
    ) {
        let mut device = self.device.get();
        device.width = paper.0 * PIXELS_PER_INCH;
        device.height = paper.1 * PIXELS_PER_INCH;
        self.device.set(device);
        crate::info::bump();
        let global = info(document).and_then(|own| own.global.get());
        let Some(book) = global.and_then(|global| Some(self.scope_of(global)?.book.clone())) else {
            return;
        };
        let url = self.base_url(document);
        let title = out.title.clone();
        let date = now();
        let markup = format!(
            "<!DOCTYPE html><style>html,body{{margin:0;padding:0;font-size:8px}}\
             .sensus-edge{{position:absolute;left:0;right:0}}</style><body>\
             <div class='sensus-edge' style='top:16px'>{}</div>\
             <div class='sensus-edge' style='bottom:16px'>{}</div>",
            wanted.header.as_deref().unwrap_or(HEADER),
            wanted.footer.as_deref().unwrap_or(FOOTER)
        );
        for (page, number) in out.pages.iter_mut().zip(chosen) {
            let surface = self.heap.pause(|| {
                let made = crate::markup::parse_document(self, &markup, url.clone(), false, None);
                let nodes: Vec<NodeRef> = Tree::descendants(made).collect();
                for node in nodes {
                    let element = node.as_element();
                    let class = element.and_then(|own| own.attribute(dom::name::class));
                    let Some(class) = class else {
                        continue;
                    };
                    let text = class.split_whitespace().find_map(|class| match class {
                        "date" => Some(date.clone()),
                        "title" => Some(title.clone()),
                        "url" => Some(url.to_string()),
                        "pageNumber" => Some((number + 1).to_string()),
                        "totalPages" => Some(count.to_string()),
                        _ => None,
                    });
                    if let Some(text) = text {
                        crate::node::set_text(self, node, &text);
                    }
                }
                self.take_styles(made);
                let scene = self.bare_scene(made, book.clone());
                let view = View::new(&scene, crate::document::root_element(made));
                let shot = Shot {
                    area: [0.0, 0.0, device.width, device.height],
                    scale: 1.0,
                    base: [0; 4],
                };
                render::record(&view, &scene, &shot, true)
            });
            page.parts.push(pdf::Part {
                surface,
                at: (0.0, 0.0),
                scale: POINTS_PER_PIXEL as f32,
            });
        }
    }
}
