//! `Intl.Segmenter`.

use super::resolve;
use crate::object::{Obj, Object};
use crate::string::{JsStr, Str};
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, Proto, Vm};
use ::locale::negotiate::Service;
use std::cell::Cell;

/// What text is divided into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Granularity {
    /// Characters as readers see them.
    Grapheme,
    /// Words and what is between them.
    Word,
    /// Sentences.
    Sentence,
}

/// The names of what text is divided into.
const GRANULARITIES: [(&str, Granularity); 3] = [
    ("grapheme", Granularity::Grapheme),
    ("word", Granularity::Word),
    ("sentence", Granularity::Sentence),
];

/// The data of an `Intl.Segmenter`.
struct Segmenter {
    /// The tag of the language.
    tag: String,
    /// What text is divided into.
    granularity: Granularity,
}

/// The segments of a text.
struct Segments {
    /// The text.
    text: JsStr,
    /// Where each segment ends, and whether it is a word.
    ends: Vec<(u32, bool)>,
    /// Whether the text is divided into words.
    has_words: bool,
}

unsafe impl gc::Trace for Segments {
    fn trace(&self, marker: &mut gc::Marker) {
        self.text.trace(marker);
    }
}

/// An iterator over segments.
struct Walk {
    /// The segments.
    segments: Obj,
    /// The number of the next one.
    next: Cell<usize>,
}

unsafe impl gc::Trace for Walk {
    fn trace(&self, marker: &mut gc::Marker) {
        self.segments.trace(marker);
    }
}

impl Segments {
    /// Divides a text.
    fn new(source: JsStr, granularity: Granularity) -> Segments {
        let text = source.to_string();
        let mut cuts = Vec::new();
        match granularity {
            Granularity::Grapheme => unicode::segment::graphemes(&text, |at| cuts.push(at)),
            Granularity::Word => unicode::segment::words(&text, |at| cuts.push(at)),
            Granularity::Sentence => unicode::segment::sentences(&text, |at| cuts.push(at)),
        }
        if !text.is_empty() {
            cuts.push(text.len());
        }
        let has_words = granularity == Granularity::Word;
        let (mut start, mut end) = (0, 0);
        let mut ends = Vec::with_capacity(cuts.len());
        for cut in cuts.into_iter().filter(|cut| *cut > 0) {
            let part = &text[start..cut];
            if part.is_empty() {
                continue;
            }
            end += part.chars().map(char::len_utf16).sum::<usize>() as u32;
            ends.push((end, has_words && part.chars().any(char::is_alphanumeric)));
            start = cut;
        }
        Segments {
            text: source,
            ends,
            has_words,
        }
    }

    /// Makes the object that tells of a segment.
    fn describe(&self, vm: &Vm, at: usize) -> Obj {
        let start = at.checked_sub(1).map_or(0, |last| self.ends[last].0);
        let (end, is_word) = self.ends[at];
        let part = Str::substring(&vm.heap, self.text, start as usize, end as usize);
        let object = vm.object_with(&[
            ("segment", part.into()),
            ("index", Value::number(start.into())),
            ("input", self.text.into()),
        ]);
        vm.put_some(object, "isWordLike", self.has_words.then(|| is_word.into()));
        object
    }
}

/// `new Intl.Segmenter()`
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Intl.Segmenter"));
    }
    let requested = vm.read_tags(args.get(0))?;
    let options = vm.to_options(args.get(1))?;
    vm.matcher_option(options)?;
    let usual = Some(Granularity::Grapheme);
    let granularity = vm.choice(options, "granularity", &GRANULARITIES, usual)?;
    let data = Segmenter {
        tag: resolve(vm, Service::Segments, &requested, &[])
            .tag
            .to_string(),
        granularity,
    };
    vm.new_intl(args, Proto::Segmenter, data).map(Into::into)
}

/// `Intl.Segmenter.prototype.segment`
fn segment(vm: &Vm, args: &Args) -> Result {
    vm.with_intl(args, Proto::Segmenter, "segment", |data: &Segmenter| {
        let text = vm.to_str(args.get(0))?;
        let segments = Segments::new(text, data.granularity);
        let shape = vm.root_shape(Some(vm.proto(Proto::Segments)));
        Ok(Object::with(vm, Kind::Object, shape, segments).into())
    })
}

/// `Intl.Segmenter.prototype.resolvedOptions`
fn resolved_options(vm: &Vm, args: &Args) -> Result {
    let name = "resolvedOptions";
    vm.with_intl(args, Proto::Segmenter, name, |data: &Segmenter| {
        let object = vm.new_object();
        vm.put_text(object, "locale", &data.tag);
        let granularity = super::number::name_of(&GRANULARITIES, &data.granularity);
        vm.put_text(object, "granularity", granularity);
        Ok(object.into())
    })
}

/// `containing` of segments
fn containing(vm: &Vm, args: &Args) -> Result {
    let object = args.this.as_object();
    let Some(segments) = object.as_ref().and_then(|object| object.data::<Segments>()) else {
        return Err(vm.fail_receiver("%SegmentsPrototype%", "containing"));
    };
    let index = vm.to_integer(args.get(0))?;
    if index < 0.0 || index >= segments.text.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    let at = segments
        .ends
        .partition_point(|(end, _)| f64::from(*end) <= index);
    Ok(segments.describe(vm, at).into())
}

/// `[Symbol.iterator]` of segments
fn iterate(vm: &Vm, args: &Args) -> Result {
    let object = args.this.as_object();
    let Some(segments) = object.filter(|object| object.data::<Segments>().is_some()) else {
        return Err(vm.fail_receiver("%SegmentsPrototype%", "[Symbol.iterator]"));
    };
    let walk = Walk {
        segments,
        next: Cell::new(0),
    };
    let shape = vm.root_shape(Some(vm.proto(Proto::SegmentIterator)));
    Ok(Object::with(vm, Kind::Object, shape, walk).into())
}

/// `next` of an iterator over segments
fn next(vm: &Vm, args: &Args) -> Result {
    let object = args.this.as_object();
    let Some(walk) = object.as_ref().and_then(|object| object.data::<Walk>()) else {
        return Err(vm.fail_receiver("%SegmentIteratorPrototype%", "next"));
    };
    let at = walk.next.get();
    let segments = walk.segments.data::<Segments>();
    let Some(segments) = segments.filter(|segments| at < segments.ends.len()) else {
        return Ok(vm.new_iterator_result(Value::UNDEFINED, true).into());
    };
    walk.next.set(at + 1);
    let found = segments.describe(vm, at);
    Ok(vm.new_iterator_result(found.into(), false).into())
}

/// Adds the class.
pub(super) fn install(vm: &Vm, space: Obj) {
    let (_, proto) = vm.add_intl_class(space, Proto::Segmenter, construct);
    let methods: &[(&str, u32, crate::vm::NativeFn)] = &[
        ("resolvedOptions", 0, resolved_options),
        ("segment", 1, segment),
    ];
    vm.add_methods(proto, methods);
    let segments = vm.proto(Proto::Segments);
    vm.add_methods(segments, &[("containing", 1, containing)]);
    let key = vm.state.keys.iterator;
    vm.add_method(segments, key, "[Symbol.iterator]", 0, iterate);
    let iterator = vm.proto(Proto::SegmentIterator);
    vm.add_methods(iterator, &[("next", 0, next)]);
    vm.add_tag(iterator, "Segmenter String Iterator");
}
