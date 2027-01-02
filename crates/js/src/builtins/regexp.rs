//! `RegExp`.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::{Builder, Chars, JsStr, Str};
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, Realm, Vm};
use gc::{Gc, Marker, Trace};
use regex::{Captures, Flags, Regex, Text};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The data of a regular expression.
pub struct RegExpData {
    /// The compiled pattern.
    regex: RefCell<Rc<Regex>>,
    /// The pattern as text.
    source: Cell<JsStr>,
    /// The flags as text.
    flags: Cell<JsStr>,
    /// The realm it was made in.
    realm: Gc<Realm>,
    /// Whether `compile` may change it, as for those not made by a subclass.
    is_plain: bool,
}

unsafe impl Trace for RegExpData {
    fn trace(&self, marker: &mut Marker) {
        self.source.trace(marker);
        self.flags.trace(marker);
        self.realm.trace(marker);
    }
}

/// The last match, for `RegExp.$1` and the like.
#[derive(Clone)]
pub struct LastMatch {
    /// The searched text.
    pub text: JsStr,
    /// Positions of the groups.
    pub captures: Captures,
}

unsafe impl Trace for LastMatch {
    fn trace(&self, marker: &mut Marker) {
        self.text.trace(marker);
    }
}

/// Returns text for the search.
fn searched(chars: Chars<'_>) -> Text<'_> {
    match chars {
        Chars::Latin1(bytes) => Text::Latin1(bytes),
        Chars::Wide(units) => Text::Wide(units),
    }
}

impl Vm {
    /// Returns a compiled pattern, which is kept for the next time.
    fn compile_regex(&self, source: JsStr, flags: JsStr) -> Result<Rc<Regex>> {
        let place = (source.as_ptr() as usize, flags.as_ptr() as usize);
        let patterns = &self.state.quick.patterns;
        if let Some(regex) = patterns.borrow().get(&place) {
            return Ok(regex.clone());
        }
        let regex = self.find_regex(source, flags)?;
        let mut known = patterns.borrow_mut();
        if known.len() >= 512 {
            known.clear();
        }
        known.insert(place, regex.clone());
        Ok(regex)
    }

    /// Returns a compiled pattern by its text, or compiles it.
    fn find_regex(&self, source: JsStr, flags: JsStr) -> Result<Rc<Regex>> {
        let cache_key = {
            let mut key = Builder::with_capacity(source.len() + flags.len() + 1);
            key.push_chars(flags.chars());
            key.push_text("/");
            key.push_chars(source.chars());
            key.chars().to_units()
        };
        if let Some(regex) = self.regexes.borrow().get(&cache_key) {
            return Ok(regex.clone());
        }
        let text = flags.to_string();
        let Some(parsed) = Flags::parse(&text) else {
            let message = format!("Invalid flags supplied to RegExp constructor '{text}'");
            return Err(self.fail(ErrorKind::Syntax, &message));
        };
        let regex = Regex::new(&source.chars().to_units(), parsed).map_err(|error| {
            let message = format!("Invalid regular expression: /{}/{text}: {error}", *source);
            self.fail(ErrorKind::Syntax, &message)
        })?;
        let regex = Rc::new(regex);
        let mut known = self.regexes.borrow_mut();
        if known.len() >= 512 {
            known.clear();
        }
        known.insert(cache_key, regex.clone());
        Ok(regex)
    }

    /// Makes a regular expression with a prototype.
    fn new_regexp_with(
        &self,
        source: JsStr,
        flags: JsStr,
        proto: Obj,
        is_plain: bool,
    ) -> Result<Obj> {
        let data = RegExpData {
            regex: RefCell::new(self.compile_regex(source, flags)?),
            source: Cell::new(source),
            flags: Cell::new(flags),
            realm: self.realm(),
            is_plain,
        };
        let object = Object::with(self, Kind::Object, self.root_shape(Some(proto)), data);
        let key = self.state.keys.last_index;
        object.add(self, key, Value::ZERO, Attributes::WRITABLE);
        Ok(object)
    }

    /// Makes a regular expression.
    ///
    /// # Errors
    ///
    /// Fails when the pattern or flags are not valid.
    pub fn new_regexp(&self, source: JsStr, flags: JsStr) -> Result<Obj> {
        self.new_regexp_with(source, flags, self.proto(Proto::RegExp), true)
    }

    /// Returns the pattern and flags of a regular expression.
    pub fn regexp_parts(object: Obj) -> Option<(JsStr, JsStr)> {
        let data = object.data::<RegExpData>()?;
        Some((data.source.get(), data.flags.get()))
    }

    /// Runs a search.
    fn find_match(
        &self,
        regex: &Regex,
        text: JsStr,
        start: usize,
        sticky: bool,
    ) -> Result<Option<Captures>> {
        let interrupt = || self.is_interrupted();
        let found = regex.find(searched(text.chars()), start, sticky, &interrupt);
        found.map_err(|_| self.fail(ErrorKind::Plain, "The script was stopped"))
    }

    /// Reports whether a value counts as a regular expression.
    ///
    /// # Errors
    ///
    /// Fails when reading `Symbol.match` does.
    pub(super) fn is_regexp(&self, value: Value) -> Result<bool> {
        let Some(object) = value.as_object() else {
            return Ok(false);
        };
        let wish = self.get(object, self.state.keys.match_)?;
        if !wish.is_undefined() {
            return Ok(Self::to_bool(wish));
        }
        Ok(object.data::<RegExpData>().is_some())
    }

    /// Returns a string for a range of another one, or `undefined`.
    fn part(&self, text: JsStr, range: Option<(usize, usize)>) -> Value {
        range.map_or(Value::UNDEFINED, |(start, end)| {
            self.part_of(text, start, end).into()
        })
    }

    /// Remembers a match for `RegExp.$1` and the like.
    fn note_match(&self, text: JsStr, captures: Captures) {
        *self.state.last_match.borrow_mut() = Some(LastMatch { text, captures });
    }
}

/// Returns the data of a regular expression.
fn data(object: &Obj) -> &RegExpData {
    unsafe { object.data_unchecked::<RegExpData>() }
}

/// Returns the regular expression a method was called on.
fn this_regexp(vm: &Vm, args: &Args, method: &str) -> Result<Obj> {
    args.this
        .as_object()
        .filter(|object| object.data::<RegExpData>().is_some())
        .ok_or_else(|| vm.fail_receiver("RegExp", method))
}

/// Returns the object a method was called on.
fn this_object(vm: &Vm, args: &Args, method: &str) -> Result<Obj> {
    args.this
        .as_object()
        .ok_or_else(|| vm.fail_receiver("RegExp", method))
}

/// `new RegExp()`
fn construct(vm: &Vm, args: &Args) -> Result {
    let (pattern, flags) = (args.get(0), args.get(1));
    let is_regexp = vm.is_regexp(pattern)?;
    let mut target = args.new_target;
    if target.is_undefined() {
        target = args.callee.into();
        if is_regexp
            && flags.is_undefined()
            && vm.get_value(pattern, vm.state.keys.constructor)? == target
        {
            return Ok(pattern);
        }
    }
    let object = pattern.as_object();
    let inner = object
        .as_ref()
        .and_then(|object| object.data::<RegExpData>());
    let (source, given) = match (inner, object) {
        (Some(inner), _) => (inner.source.get().into(), inner.flags.get().into()),
        (None, Some(object)) if is_regexp => {
            let source = vm.get(object, vm.key("source"))?;
            let given = if flags.is_undefined() {
                vm.get(object, vm.key("flags"))?
            } else {
                flags
            };
            (source, given)
        }
        _ => (pattern, flags),
    };
    let flags = if flags.is_undefined() { given } else { flags };
    let proto = vm.proto_for(target, Proto::RegExp)?;
    let show = |value: Value| {
        if value.is_undefined() {
            return vm.to_str(vm.text(""));
        }
        vm.to_str(value)
    };
    let source = show(source)?;
    let flags = show(flags)?;
    let is_plain = target == args.callee.into();
    vm.new_regexp_with(source, flags, proto, is_plain)
        .map(Value::from)
}

/// `RegExp.prototype.compile`
fn compile(vm: &Vm, args: &Args) -> Result {
    let object = this_regexp(vm, args, "compile")?;
    let data = data(&object);
    if data.realm != vm.realm() || !data.is_plain {
        let message = "RegExp.prototype.compile cannot be used here";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    let pattern = args.get(0).as_object();
    let other = pattern
        .as_ref()
        .and_then(|pattern| pattern.data::<RegExpData>());
    let (source, flags) = match other {
        Some(other) => {
            if !args.get(1).is_undefined() {
                let message = "Flags must be undefined for a regular expression";
                return Err(vm.fail(ErrorKind::Type, message));
            }
            (other.source.get(), other.flags.get())
        }
        None => {
            let show = |value: Value| {
                if value.is_undefined() {
                    return vm.to_str(vm.text(""));
                }
                vm.to_str(value)
            };
            (show(args.get(0))?, show(args.get(1))?)
        }
    };
    *data.regex.borrow_mut() = vm.compile_regex(source, flags)?;
    data.source.set(source);
    data.flags.set(flags);
    vm.set_value(args.this, vm.state.keys.last_index, Value::ZERO, true)?;
    Ok(args.this)
}

/// Runs a regular expression of the engine's own from its last position on.
fn run_own(vm: &Vm, object: Obj, text: JsStr) -> Result<Option<Captures>> {
    let key = vm.state.keys.last_index;
    let last = vm.to_length(vm.get(object, key)?)?;
    let regex = data(&object).regex.borrow().clone();
    let flags = regex.flags();
    let moves = flags.global || flags.sticky;
    let start = if moves { last } else { 0.0 };
    let mut found = None;
    if start <= text.len() as f64 {
        found = vm.find_match(&regex, text, start as usize, flags.sticky)?;
    }
    match &found {
        None if moves => vm.set_value(object.into(), key, Value::ZERO, true)?,
        Some(captures) => {
            if moves {
                let end = captures[0].map_or(0, |(_, end)| end);
                vm.set_value(object.into(), key, end.into(), true)?;
            }
            vm.note_match(text, captures.clone());
        }
        None => {}
    }
    Ok(found)
}

/// Makes the array that describes a match.
fn result(vm: &Vm, regex: &Regex, text: JsStr, captures: &Captures) -> Obj {
    let keys = &vm.state.keys;
    let array = vm.new_array(&[]);
    for range in captures {
        vm.push(array, vm.part(text, *range));
    }
    let start = captures[0].map_or(0, |(start, _)| start);
    array.add(vm, keys.index, start.into(), Attributes::ALL);
    array.add(vm, keys.input, text.into(), Attributes::ALL);
    let positions = regex.flags().indices.then(|| {
        let list = vm.new_array(&[]);
        for range in captures {
            let pair = range.map_or(Value::UNDEFINED, |(start, end)| {
                vm.new_array(&[start.into(), end.into()]).into()
            });
            vm.push(list, pair);
        }
        list
    });
    let named = |list: Obj| -> Value {
        if regex.names().is_empty() {
            return Value::UNDEFINED;
        }
        let groups = Object::plain(vm, vm.bare_shape, 4);
        for (name, number) in regex.names() {
            let value = list.dense()[*number as usize];
            let key = vm.atoms.key(&vm.heap, Str::from_text(&vm.heap, name));
            let is_known = vm.own_ordinary(groups, key);
            if is_known.is_none_or(|own| own.value.is_undefined()) {
                vm.put(groups, key, value, Attributes::ALL);
            }
        }
        groups.into()
    };
    array.add(vm, keys.groups, named(array), Attributes::ALL);
    if let Some(positions) = positions {
        positions.add(vm, keys.groups, named(positions), Attributes::ALL);
        array.add(vm, vm.key("indices"), positions.into(), Attributes::ALL);
    }
    array
}

/// `RegExp.prototype.exec`
fn exec(vm: &Vm, args: &Args) -> Result {
    let object = this_regexp(vm, args, "exec")?;
    let text = vm.to_str(args.get(0))?;
    let found = run_own(vm, object, text)?;
    let regex = data(&object).regex.borrow().clone();
    Ok(found.map_or(Value::NULL, |captures| {
        result(vm, &regex, text, &captures).into()
    }))
}

impl Vm {
    /// Reports whether `exec` of a regular expression is the engine's own, so
    /// that nobody notices when it is not called.
    fn is_untouched(&self, object: Obj) -> Result<bool> {
        if object.data::<RegExpData>().is_none() {
            return Ok(false);
        }
        let exec = self.get(object, self.state.keys.exec)?;
        Ok(exec.is_object() && exec == self.realm().exec.get())
    }

    /// Calls the method `exec` of a regular expression.
    fn exec_regexp(&self, object: Obj, text: JsStr) -> Result<Option<Obj>> {
        let method = self.get(object, self.state.keys.exec)?;
        if method
            .as_object()
            .is_some_and(|method| method.is_callable())
        {
            let found = self.call(method, object.into(), &[text.into()])?;
            if !found.is_object() && !found.is_null() {
                let message = "The result of 'exec' is neither an object nor null";
                return Err(self.fail(ErrorKind::Type, message));
            }
            return Ok(found.as_object());
        }
        if object.data::<RegExpData>().is_none() {
            return Err(self.fail_receiver("RegExp", "exec"));
        }
        let found = run_own(self, object, text)?;
        let regex = data(&object).regex.borrow().clone();
        Ok(found.map(|captures| result(self, &regex, text, &captures)))
    }

    /// Returns the position after another one, by code points if wanted.
    fn advance(text: JsStr, at: f64, unicode: bool) -> f64 {
        if !unicode || at + 1.0 >= text.len() as f64 {
            return at + 1.0;
        }
        at + text.chars().code_point(at as usize).1 as f64
    }

    /// Moves a regular expression on after an empty match.
    fn skip_empty(&self, object: Obj, text: JsStr, unicode: bool) -> Result<()> {
        let key = self.state.keys.last_index;
        let at = self.to_length(self.get(object, key)?)?;
        let next = Self::advance(text, at, unicode);
        self.set_value(object.into(), key, next.into(), true)
    }
}

/// `RegExp.prototype.test`
fn test(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "test")?;
    let text = vm.to_str(args.get(0))?;
    if vm.is_untouched(object)? {
        return Ok(run_own(vm, object, text)?.is_some().into());
    }
    Ok(vm.exec_regexp(object, text)?.is_some().into())
}

/// `RegExp.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "toString")?;
    let mut text = Builder::with_capacity(32);
    text.push_text("/");
    let source = vm.get(object, vm.key("source"))?;
    text.push_chars(vm.to_str(source)?.chars());
    text.push_text("/");
    let flags = vm.get(object, vm.key("flags"))?;
    text.push_chars(vm.to_str(flags)?.chars());
    Ok(text.build(&vm.heap).into())
}

/// `RegExp.prototype.source`
fn source(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.this.as_object() else {
        return Err(vm.fail_receiver("RegExp", "source"));
    };
    let Some(data) = object.data::<RegExpData>() else {
        if object == vm.proto(Proto::RegExp) {
            return Ok(vm.text("(?:)"));
        }
        return Err(vm.fail_receiver("RegExp", "source"));
    };
    let source = data.source.get();
    if source.is_empty() {
        return Ok(vm.text("(?:)"));
    }
    let mut text = Builder::with_capacity(source.len());
    let (mut in_class, mut is_escaped) = (false, false);
    for unit in source.chars().units() {
        let replaced = match unit {
            0x2f if !in_class && !is_escaped => Some("\\/"),
            0x0a => Some(if is_escaped { "n" } else { "\\n" }),
            0x0d => Some(if is_escaped { "r" } else { "\\r" }),
            0x2028 => Some(if is_escaped { "u2028" } else { "\\u2028" }),
            0x2029 => Some(if is_escaped { "u2029" } else { "\\u2029" }),
            _ => None,
        };
        match replaced {
            Some(replaced) => text.push_text(replaced),
            None => text.push(unit),
        }
        if is_escaped {
            is_escaped = false;
        } else {
            match unit {
                0x5c => is_escaped = true,
                0x5b => in_class = true,
                0x5d => in_class = false,
                _ => {}
            }
        }
    }
    Ok(text.build(&vm.heap).into())
}

/// The flags with the name of their property and letter.
const FLAGS: [(&str, char); 8] = [
    ("hasIndices", 'd'),
    ("global", 'g'),
    ("ignoreCase", 'i'),
    ("multiline", 'm'),
    ("dotAll", 's'),
    ("unicode", 'u'),
    ("unicodeSets", 'v'),
    ("sticky", 'y'),
];

/// `RegExp.prototype.flags`
fn flags(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "flags")?;
    let mut text = String::new();
    for (name, letter) in FLAGS {
        if Vm::to_bool(vm.get(object, vm.key(name))?) {
            text.push(letter);
        }
    }
    Ok(vm.text(&text))
}

/// Returns whether a regular expression has a flag.
fn has_flag(vm: &Vm, args: &Args, read: fn(Flags) -> bool) -> Result {
    let object = this_object(vm, args, "flag")?;
    let Some(data) = object.data::<RegExpData>() else {
        if object == vm.proto(Proto::RegExp) {
            return Ok(Value::UNDEFINED);
        }
        return Err(vm.fail_receiver("RegExp", "flag"));
    };
    let flags = data.regex.borrow().flags();
    Ok(read(flags).into())
}

/// The getters of the flags.
const FLAG_GETTERS: [NativeFn; 8] = [
    |vm, args| has_flag(vm, args, |flags| flags.indices),
    |vm, args| has_flag(vm, args, |flags| flags.global),
    |vm, args| has_flag(vm, args, |flags| flags.ignore_case),
    |vm, args| has_flag(vm, args, |flags| flags.multiline),
    |vm, args| has_flag(vm, args, |flags| flags.dot_all),
    |vm, args| has_flag(vm, args, |flags| flags.unicode),
    |vm, args| has_flag(vm, args, |flags| flags.sets),
    |vm, args| has_flag(vm, args, |flags| flags.sticky),
];

/// Returns the flags of a regular expression as text.
fn flags_text(vm: &Vm, object: Obj) -> Result<String> {
    if let Some(data) = object.data::<RegExpData>()
        && vm.has_first_flags(object)
    {
        let given = data.flags.get();
        let has = |letter: char| {
            given
                .chars()
                .units()
                .any(|unit| u32::from(unit) == letter.into())
        };
        let letters = FLAGS.iter().map(|(_, letter)| *letter);
        return Ok(letters.filter(|letter| has(*letter)).collect());
    }
    let flags = vm.get(object, vm.key("flags"))?;
    Ok(vm.to_str(flags)?.to_string())
}

/// `RegExp.prototype[Symbol.match]`
fn match_(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "[Symbol.match]")?;
    let text = vm.to_str(args.get(0))?;
    let flags = flags_text(vm, object)?;
    if !flags.contains('g') {
        let found = vm.exec_regexp(object, text)?;
        return Ok(found.map_or(Value::NULL, Value::from));
    }
    let is_unicode = flags.contains(['u', 'v']);
    let key = vm.state.keys.last_index;
    vm.set_value(object.into(), key, Value::ZERO, true)?;
    let list = vm.new_array(&[]);
    if vm.is_untouched(object)? {
        while let Some(captures) = run_own(vm, object, text)? {
            let range = captures[0];
            vm.push(list, vm.part(text, range));
            if range.is_some_and(|(start, end)| start == end) {
                vm.skip_empty(object, text, is_unicode)?;
            }
        }
    } else {
        while let Some(found) = vm.exec_regexp(object, text)? {
            let part = vm.to_str(vm.get(found, Key::index(0))?)?;
            vm.push(list, part.into());
            if part.is_empty() {
                vm.skip_empty(object, text, is_unicode)?;
            }
        }
    }
    if list.dense().is_empty() {
        return Ok(Value::NULL);
    }
    Ok(list.into())
}

/// The data of the iterator `matchAll` returns.
struct MatchIterator {
    /// The regular expression.
    regexp: Obj,
    /// The text.
    text: JsStr,
    /// Whether it finds all matches.
    global: bool,
    /// Whether it moves by code points.
    unicode: bool,
    /// Whether it is finished.
    is_done: Cell<bool>,
}

unsafe impl Trace for MatchIterator {
    fn trace(&self, marker: &mut Marker) {
        self.regexp.trace(marker);
        self.text.trace(marker);
    }
}

/// `RegExp.prototype[Symbol.matchAll]`
fn match_all(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "[Symbol.matchAll]")?;
    let text = vm.to_str(args.get(0))?;
    let class = vm.species(object, vm.class_of(Proto::RegExp))?;
    let flags = vm.to_str(vm.get(object, vm.key("flags"))?)?;
    let copy = vm.construct(class, &[object.into(), flags.into()], class)?;
    let copy = vm.to_object(copy)?;
    let key = vm.state.keys.last_index;
    let last = vm.to_length(vm.get(object, key)?)?;
    vm.set_value(copy.into(), key, last.into(), true)?;
    let flags = flags.to_string();
    let data = MatchIterator {
        regexp: copy,
        text,
        global: flags.contains('g'),
        unicode: flags.contains(['u', 'v']),
        is_done: Cell::new(false),
    };
    let shape = vm.shape_for(Proto::RegExpStringIterator);
    Ok(Object::with(vm, Kind::Object, shape, data).into())
}

/// `next` of the iterator `matchAll` returns.
fn match_next(vm: &Vm, args: &Args) -> Result {
    let this = args.this.as_object();
    let data = this.as_ref().and_then(|this| this.data::<MatchIterator>());
    let Some(data) = data else {
        return Err(vm.fail_receiver("RegExp String Iterator", "next"));
    };
    if data.is_done.get() {
        return Ok(vm.new_iterator_result(Value::UNDEFINED, true).into());
    }
    let found = vm.exec_regexp(data.regexp, data.text)?;
    data.is_done.set(found.is_none() || !data.global);
    let Some(found) = found else {
        return Ok(vm.new_iterator_result(Value::UNDEFINED, true).into());
    };
    if data.global && vm.to_str(vm.get(found, Key::index(0))?)?.is_empty() {
        vm.skip_empty(data.regexp, data.text, data.unicode)?;
    }
    Ok(vm.new_iterator_result(found.into(), false).into())
}

/// `RegExp.prototype[Symbol.search]`
fn search(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "[Symbol.search]")?;
    let text = vm.to_str(args.get(0))?;
    let key = vm.state.keys.last_index;
    let before = vm.get(object, key)?;
    if !Vm::same_value(before, Value::ZERO) {
        vm.set_value(object.into(), key, Value::ZERO, true)?;
    }
    let found = vm.exec_regexp(object, text)?;
    if !Vm::same_value(vm.get(object, key)?, before) {
        vm.set_value(object.into(), key, before, true)?;
    }
    found.map_or(Ok(Value::int(-1)), |found| {
        vm.get(found, vm.state.keys.index)
    })
}

/// What a match offers to the text that replaces it.
pub(super) struct Matched<'m> {
    /// The whole text.
    pub text: JsStr,
    /// Where the match starts.
    pub start: usize,
    /// Where it ends.
    pub end: usize,
    /// The groups, each a string or `undefined`.
    pub groups: &'m [Value],
    /// The object with named groups, or `undefined`.
    pub named: Value,
}

/// The largest number of units in a string.
const LONGEST_TEXT: usize = 1 << 29;

/// Adds the text that replaces a match, with `$1` and the like filled in.
pub(super) fn expand(
    vm: &Vm,
    result: &mut Builder,
    template: Chars,
    matched: &Matched,
) -> Result<()> {
    let text = matched.text.chars();
    let mut at = 0;
    while at < template.len() {
        if result.len() > LONGEST_TEXT {
            return Err(vm.fail(ErrorKind::Range, "Invalid string length"));
        }
        let unit = template.at(at);
        let next = template.get(at + 1);
        if unit != u16::from(b'$') || next.is_none() {
            result.push(unit);
            at += 1;
            continue;
        }
        let digit = |unit: Option<u16>| {
            let digit = u32::from(unit?).wrapping_sub(u32::from(b'0'));
            (digit < 10).then_some(digit as usize)
        };
        match next.and_then(|next| u8::try_from(next).ok()) {
            Some(b'$') => {
                result.push(unit);
                at += 2;
            }
            Some(b'&') => {
                result.push_chars(text.slice(matched.start, matched.end));
                at += 2;
            }
            Some(b'`') => {
                result.push_chars(text.slice(0, matched.start));
                at += 2;
            }
            Some(b'\'') => {
                let end = matched.end.min(text.len());
                result.push_chars(text.slice(end, text.len()));
                at += 2;
            }
            Some(b'0'..=b'9') => {
                let first = digit(next).unwrap_or(0);
                let second = digit(template.get(at + 2)).map(|second| first * 10 + second);
                let is_group = |number: usize| number >= 1 && number <= matched.groups.len();
                let (number, length) = match second {
                    Some(both) if is_group(both) => (both, 3),
                    _ => (first, 2),
                };
                if is_group(number) {
                    if let Some(group) = matched.groups[number - 1].as_string() {
                        result.push_chars(group.chars());
                    }
                } else {
                    result.push_chars(template.slice(at, at + length));
                }
                at += length;
            }
            Some(b'<') if !matched.named.is_undefined() => {
                let rest = template.slice(at + 2, template.len());
                let Some(end) = rest.find(Chars::Latin1(b">"), 0) else {
                    result.push(unit);
                    at += 1;
                    continue;
                };
                let name = Str::from_chars(&vm.heap, rest.slice(0, end));
                let key = vm.atoms.key(&vm.heap, name);
                let value = vm.get_value(matched.named, key)?;
                if !value.is_undefined() {
                    result.push_chars(vm.to_str(value)?.chars());
                }
                at += end + 3;
            }
            _ => {
                result.push(unit);
                at += 1;
            }
        }
    }
    Ok(())
}

/// Replaces matches of a regular expression nobody changed.
fn replace_own(vm: &Vm, object: Obj, text: JsStr, replacement: Value, is_function: bool) -> Result {
    let mut regex = data(&object).regex.borrow().clone();
    let mut flags = regex.flags();
    let is_global = flags.global;
    let key = vm.state.keys.last_index;
    let mut output = Builder::with_capacity(text.len());
    let template = if is_function {
        None
    } else {
        Some(vm.to_str(replacement)?)
    };
    let is_simple =
        template.is_some_and(|template| template.chars().find(Chars::Latin1(b"$"), 0).is_none());
    let mut done = 0;
    let mut start = 0;
    if is_global {
        vm.set_value(object.into(), key, Value::ZERO, true)?;
    } else {
        let last = vm.to_length(vm.get(object, key)?)?;
        regex = data(&object).regex.borrow().clone();
        flags = regex.flags();
        if flags.global || flags.sticky {
            if last > text.len() as f64 {
                vm.set_value(object.into(), key, Value::ZERO, true)?;
                return Ok(text.into());
            }
            start = last as usize;
        }
    }
    let keeps_place = !is_global && (flags.global || flags.sticky);
    let mut last = None;
    while start <= text.len() {
        let Some(captures) = vm.find_match(&regex, text, start, flags.sticky)? else {
            if keeps_place {
                vm.set_value(object.into(), key, Value::ZERO, true)?;
            }
            break;
        };
        let (from, to) = captures[0].unwrap_or((start, start));
        output.push_chars(text.chars().slice(done, from));
        if let Some(template) = template.filter(|_| is_simple) {
            output.push_chars(template.chars());
        } else {
            let array = result(vm, &regex, text, &captures);
            let named = vm.get(array, vm.state.keys.groups)?;
            if let Some(template) = template {
                let matched = Matched {
                    text,
                    start: from,
                    end: to,
                    groups: &array.dense()[1..],
                    named,
                };
                expand(vm, &mut output, template.chars(), &matched)?;
            } else {
                vm.push(array, from.into());
                vm.push(array, text.into());
                if !named.is_undefined() {
                    vm.push(array, named);
                }
                vm.note_match(text, captures.clone());
                let list = array.dense().to_vec();
                let value = vm.call(replacement, Value::UNDEFINED, &list)?;
                std::hint::black_box(array);
                output.push_chars(vm.to_str(value)?.chars());
            }
        }
        done = to;
        last = Some(captures);
        if !is_global {
            if keeps_place {
                vm.set_value(object.into(), key, to.into(), true)?;
            }
            break;
        }
        start = if from == to {
            Vm::advance(text, to as f64, flags.is_unicode()) as usize
        } else {
            to
        };
    }
    let Some(last) = last else {
        return Ok(text.into());
    };
    vm.note_match(text, last);
    output.push_chars(text.chars().slice(done, text.len()));
    Ok(output.build(&vm.heap).into())
}

/// `RegExp.prototype[Symbol.replace]`
fn replace(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "[Symbol.replace]")?;
    let text = vm.to_str(args.get(0))?;
    let mut replacement = args.get(1);
    let is_function = replacement
        .as_object()
        .is_some_and(|replacement| replacement.is_callable());
    if !is_function {
        replacement = vm.to_str(replacement)?.into();
    }
    let flags = flags_text(vm, object)?;
    let is_own = vm.is_untouched(object)?
        && object.data::<RegExpData>().is_some_and(|data| {
            data.flags.get().is(&flags) || flags.len() == data.flags.get().len()
        });
    if is_own {
        return replace_own(vm, object, text, replacement, is_function);
    }
    let is_global = flags.contains('g');
    let is_unicode = flags.contains(['u', 'v']);
    if is_global {
        let key = vm.state.keys.last_index;
        vm.set_value(object.into(), key, Value::ZERO, true)?;
    }
    let results = vm.new_array(&[]);
    while let Some(found) = vm.exec_regexp(object, text)? {
        vm.push(results, found.into());
        if !is_global {
            break;
        }
        if vm.to_str(vm.get(found, Key::index(0))?)?.is_empty() {
            vm.skip_empty(object, text, is_unicode)?;
        }
    }
    let mut output = Builder::with_capacity(text.len());
    let mut done = 0;
    for found in results.dense() {
        let Some(found) = found.as_object() else {
            continue;
        };
        let count = (vm.length_of(found)? - 1.0).max(0.0);
        let matched = vm.to_str(vm.get(found, Key::index(0))?)?;
        let position = vm.to_integer(vm.get(found, vm.state.keys.index)?)?;
        let position = position.clamp(0.0, text.len() as f64) as usize;
        let list = vm.new_array(&[matched.into()]);
        for number in 1..=count as u32 {
            let mut group = vm.get(found, Key::index(number))?;
            if !group.is_undefined() {
                group = vm.to_str(group)?.into();
            }
            vm.push(list, group);
        }
        let mut named = vm.get(found, vm.state.keys.groups)?;
        let mut part = Builder::with_capacity(16);
        if is_function {
            vm.push(list, position.into());
            vm.push(list, text.into());
            if !named.is_undefined() {
                vm.push(list, named);
            }
            let all = list.dense().to_vec();
            let value = vm.call(replacement, Value::UNDEFINED, &all)?;
            std::hint::black_box(list);
            part.push_chars(vm.to_str(value)?.chars());
        } else {
            if !named.is_undefined() {
                named = vm.to_object(named)?.into();
            }
            let info = Matched {
                text,
                start: position,
                end: position + matched.len(),
                groups: &list.dense()[1..],
                named,
            };
            if let Some(template) = replacement.as_string() {
                expand_with(vm, &mut part, template.chars(), &info, matched)?;
            }
        }
        if position >= done {
            output.push_chars(text.chars().slice(done, position));
            output.push_chars(part.chars());
            done = position + matched.len();
        }
    }
    if done < text.len() {
        output.push_chars(text.chars().slice(done, text.len()));
    }
    Ok(output.build(&vm.heap).into())
}

/// Like [`expand`] for a match whose text may differ from what is at its
/// position.
fn expand_with(
    vm: &Vm,
    result: &mut Builder,
    template: Chars,
    matched: &Matched,
    own: JsStr,
) -> Result<()> {
    let text = matched.text.chars();
    let is_same =
        matched.end <= text.len() && text.slice(matched.start, matched.end).equals(own.chars());
    if is_same {
        return expand(vm, result, template, matched);
    }
    let mut from = 0;
    let marks = Chars::Latin1(b"$&");
    while let Some(at) = template.find(marks, from) {
        let info = Matched {
            groups: matched.groups,
            ..*matched
        };
        expand(vm, result, template.slice(from, at), &info)?;
        result.push_chars(own.chars());
        from = at + 2;
    }
    expand(vm, result, template.slice(from, template.len()), matched)
}

/// `RegExp.prototype[Symbol.split]`
fn split(vm: &Vm, args: &Args) -> Result {
    let object = this_object(vm, args, "[Symbol.split]")?;
    let text = vm.to_str(args.get(0))?;
    let own = vm.class_of(Proto::RegExp);
    let class = vm.species(object, own)?;
    let flags = flags_text(vm, object)?;
    let is_unicode = flags.contains(['u', 'v']);
    let sticky = if flags.contains('y') {
        flags.clone()
    } else {
        format!("{flags}y")
    };
    let splitter = vm.construct(class, &[object.into(), vm.text(&sticky)], class)?;
    let splitter = vm.to_object(splitter)?;
    let limit = args.get(1);
    let limit = if limit.is_undefined() {
        u32::MAX
    } else {
        crate::number::to_int32(vm.to_number(limit)?) as u32
    };
    let list = vm.new_array(&[]);
    if limit == 0 {
        return Ok(list.into());
    }
    let is_own = vm.is_untouched(splitter)?;
    let regex = splitter
        .data::<RegExpData>()
        .filter(|_| is_own)
        .map(|data| data.regex.borrow().clone());
    if text.is_empty() {
        let found = match &regex {
            Some(regex) => vm.find_match(regex, text, 0, true)?.is_some(),
            None => vm.exec_regexp(splitter, text)?.is_some(),
        };
        if !found {
            vm.push(list, text.into());
        }
        return Ok(list.into());
    }
    let key = vm.state.keys.last_index;
    let size = text.len();
    let (mut done, mut at) = (0, 0);
    while at < size {
        let mut groups = gc::List::new(&vm.heap);
        let end;
        if let Some(regex) = &regex {
            let Some(captures) = vm.find_match(regex, text, at, false)? else {
                break;
            };
            let (from, to) = captures[0].unwrap_or((at, at));
            if from >= size {
                break;
            }
            at = from;
            end = to.min(size);
            if end != done {
                vm.note_match(text, captures.clone());
            }
            groups.extend(captures[1..].iter().map(|range| vm.part(text, *range)));
        } else {
            vm.set_value(splitter.into(), key, at.into(), true)?;
            let Some(found) = vm.exec_regexp(splitter, text)? else {
                at = Vm::advance(text, at as f64, is_unicode) as usize;
                continue;
            };
            end = vm.to_length(vm.get(splitter, key)?)?.min(size as f64) as usize;
            if end != done {
                let count = (vm.length_of(found)? - 1.0).max(0.0);
                for number in 1..=count as u32 {
                    groups.push(vm.get(found, Key::index(number))?);
                }
            }
        }
        if end == done {
            at = Vm::advance(text, at as f64, is_unicode) as usize;
            continue;
        }
        vm.push(list, vm.part(text, Some((done, at))));
        if list.dense().len() == limit as usize {
            return Ok(list.into());
        }
        done = end;
        for group in groups.iter() {
            vm.push(list, *group);
            if list.dense().len() == limit as usize {
                return Ok(list.into());
            }
        }
        at = done;
    }
    vm.push(list, vm.part(text, Some((done, size))));
    Ok(list.into())
}

/// `RegExp.escape`
fn escape(vm: &Vm, args: &Args) -> Result {
    let Some(text) = args.get(0).as_string() else {
        return Err(vm.fail(ErrorKind::Type, "The argument must be a string"));
    };
    let mut result = Builder::with_capacity(text.len());
    for (at, c) in text.chars().code_points().enumerate() {
        let known = char::from_u32(c);
        match known {
            Some(c) if at == 0 && c.is_ascii_alphanumeric() => {
                result.push_text(&format!("\\x{:02x}", u32::from(c)));
            }
            Some(c) if "^$\\.*+?()[]{}|/".contains(c) => {
                result.push_text("\\");
                result.push_code_point(c.into());
            }
            Some('\t') => result.push_text("\\t"),
            Some('\n') => result.push_text("\\n"),
            Some('\u{b}') => result.push_text("\\v"),
            Some('\u{c}') => result.push_text("\\f"),
            Some('\r') => result.push_text("\\r"),
            Some(c) if ",-=<>#&!%:;@~'`\"".contains(c) => {
                result.push_text(&format!("\\x{:02x}", u32::from(c)));
            }
            _ => {
                let is_space = u16::try_from(c).is_ok_and(crate::number::is_space);
                let is_lone = (0xd800..0xe000).contains(&c);
                if (is_space && c < 0x100) || c == 0xa0 {
                    result.push_text(&format!("\\x{c:02x}"));
                } else if is_space || is_lone {
                    result.push_text(&format!("\\u{c:04x}"));
                } else {
                    result.push_code_point(c);
                }
            }
        }
    }
    Ok(result.build(&vm.heap).into())
}

/// Returns a part of the last match for an old static property.
fn from_last(vm: &Vm, args: &Args, pick: impl Fn(&LastMatch) -> Option<(usize, usize)>) -> Result {
    if args.this != vm.class_of(Proto::RegExp) {
        return Err(vm.fail(ErrorKind::Type, "The receiver is not RegExp"));
    }
    let last = vm.state.last_match.borrow().clone();
    let Some(last) = last else {
        return Ok(vm.text(""));
    };
    let range = pick(&last).unwrap_or((0, 0));
    Ok(vm.part(last.text, Some(range)))
}

/// Declares the getters of `$1` to `$9`.
macro_rules! groups {
    ($($number:literal),*) => {
        [$(|vm, args| from_last(vm, args, |last| {
            last.captures.get($number).copied().flatten()
        })),*]
    };
}

/// The getters of `$1` to `$9`.
const GROUPS: [NativeFn; 9] = groups!(1, 2, 3, 4, 5, 6, 7, 8, 9);

/// `RegExp.input`
fn last_input(vm: &Vm, args: &Args) -> Result {
    if let Some(input) = vm.state.last_input.get().as_string() {
        from_last(vm, args, |_| None)?;
        return Ok(input.into());
    }
    from_last(vm, args, |last| Some((0, last.text.len())))
}

/// Sets `RegExp.input`.
fn set_last_input(vm: &Vm, args: &Args) -> Result {
    from_last(vm, args, |_| None)?;
    let text = vm.to_str(args.get(0))?;
    vm.state.last_input.set(text.into());
    Ok(Value::UNDEFINED)
}

/// `RegExp.lastMatch`
fn last_match(vm: &Vm, args: &Args) -> Result {
    from_last(vm, args, |last| last.captures[0])
}

/// `RegExp.lastParen`
fn last_paren(vm: &Vm, args: &Args) -> Result {
    from_last(vm, args, |last| match last.captures.len() {
        1 => None,
        count => last.captures[count - 1],
    })
}

/// `RegExp.leftContext`
fn left_context(vm: &Vm, args: &Args) -> Result {
    from_last(vm, args, |last| {
        last.captures[0].map(|(start, _)| (0, start))
    })
}

/// `RegExp.rightContext`
fn right_context(vm: &Vm, args: &Args) -> Result {
    from_last(vm, args, |last| {
        last.captures[0].map(|(_, end)| (end, last.text.len()))
    })
}

/// Adds the constructor and its methods.
pub(super) fn install(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::RegExp);
    let class = vm.add_constructor("RegExp", 2, construct, proto);
    vm.add_methods(class, &[("escape", 1, escape)]);
    vm.add_getter(class, keys.species, "[Symbol.species]", super::itself);
    let old: [(&str, &str, NativeFn); 5] = [
        ("lastMatch", "$&", last_match),
        ("lastParen", "$+", last_paren),
        ("leftContext", "$`", left_context),
        ("rightContext", "$'", right_context),
        ("input", "$_", last_input),
    ];
    for (name, short, getter) in old {
        for key in [name, short] {
            if name == "input" {
                vm.add_accessor(class, key, getter, set_last_input);
            } else {
                vm.add_getter(class, vm.key(key), key, getter);
            }
        }
    }
    for (number, getter) in (1..).zip(GROUPS) {
        let name = format!("${number}");
        vm.add_getter(class, vm.key(&name), &name, getter);
    }
    let method = vm.add_method(proto, keys.exec, "exec", 1, exec);
    vm.realm().exec.set(method.into());
    vm.add_methods(
        proto,
        &[
            ("compile", 2, compile),
            ("test", 1, test),
            ("toString", 0, to_string),
        ],
    );
    let symbols: [(Key, &str, u32, NativeFn); 5] = [
        (keys.match_, "[Symbol.match]", 1, match_),
        (keys.match_all, "[Symbol.matchAll]", 1, match_all),
        (keys.replace, "[Symbol.replace]", 2, replace),
        (keys.search, "[Symbol.search]", 1, search),
        (keys.split, "[Symbol.split]", 2, split),
    ];
    for (key, name, length, function) in symbols {
        vm.add_method(proto, key, name, length, function);
    }
    vm.add_getter(proto, vm.key("source"), "source", source);
    vm.add_getter(proto, vm.key("flags"), "flags", flags);
    for ((name, _), getter) in FLAGS.into_iter().zip(FLAG_GETTERS) {
        vm.add_getter(proto, vm.key(name), name, getter);
    }
    let names = FLAGS.iter().map(|(name, _)| *name).chain(["flags"]);
    let first = |key: Key| vm.own_ordinary(proto, key).map(|own| (key, own.value));
    let getters = names.filter_map(|name| first(vm.key(name))).collect();
    *vm.realm().flag_getters.borrow_mut() = getters;
    let iterator = vm.proto(Proto::RegExpStringIterator);
    vm.add_methods(iterator, &[("next", 0, match_next)]);
    vm.add_tag(iterator, "RegExp String Iterator");
}
