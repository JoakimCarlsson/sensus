//! `String`.

use super::iterator::show_step;
use super::regexp::{Matched, expand};
use crate::number;
use crate::object::Object;
use crate::shape::Attributes;
use crate::string::{Builder, Chars, JsStr, Str};
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, Vm, add_step};
use gc::{Marker, Trace};
use std::cell::Cell;
use unicode::Form;

/// The longest string.
const LONGEST: usize = (1 << 29) - 24;
/// Shorter texts are copied when a part is replaced.
const LONG_TEXT: usize = 256;

/// Returns the value a method was called on as a string.
fn this_string(vm: &Vm, args: &Args, method: &str) -> Result<JsStr> {
    if let Some(string) = args.this.as_string() {
        return Ok(string);
    }
    if args.this.is_nullish() {
        let message = format!("String.prototype.{method} called on null or undefined");
        return Err(vm.fail(ErrorKind::Type, &message));
    }
    vm.to_str(args.this)
}

/// `String()`
fn construct(vm: &Vm, args: &Args) -> Result {
    let value = match args.list.first() {
        None => vm.text(""),
        Some(first) if first.is_symbol() && args.new_target.is_undefined() => {
            return Ok(vm.text(&vm.show(*first)));
        }
        Some(first) => vm.to_str(*first)?.into(),
    };
    if args.new_target.is_undefined() {
        return Ok(value);
    }
    vm.wrap(value, args.new_target, Proto::String)
}

/// `String.fromCharCode`
fn from_char_code(vm: &Vm, args: &Args) -> Result {
    if let [value] = args.list {
        let unit = number::to_int32(vm.to_number(*value)?) as u16;
        return Ok(vm.letter(unit).into());
    }
    let mut text = Builder::with_capacity(args.list.len());
    for value in args.list {
        text.push(number::to_int32(vm.to_number(*value)?) as u16);
    }
    Ok(text.build(&vm.heap).into())
}

/// `String.fromCodePoint`
fn from_code_point(vm: &Vm, args: &Args) -> Result {
    let mut text = Builder::with_capacity(args.list.len());
    for value in args.list {
        let number = vm.to_number(*value)?;
        if number.fract() != 0.0 || !(0.0..=1_114_111.0).contains(&number) {
            let message = format!("Invalid code point {}", number::to_string(number));
            return Err(vm.fail(ErrorKind::Range, &message));
        }
        text.push_code_point(number as u32);
    }
    Ok(text.build(&vm.heap).into())
}

/// `String.raw`
fn raw(vm: &Vm, args: &Args) -> Result {
    let cooked = vm.to_object(args.get(0))?;
    let raw = vm.to_object(vm.get(cooked, vm.state.keys.raw)?)?;
    let count = vm.length_of(raw)?;
    let mut text = Builder::with_capacity(16);
    let mut at = 0.0;
    while at < count {
        let part = vm.get(raw, vm.index_key(at))?;
        text.push_chars(vm.to_str(part)?.chars());
        at += 1.0;
        if at < count
            && let Some(value) = args.list.get(at as usize)
        {
            text.push_chars(vm.to_str(*value)?.chars());
        }
    }
    Ok(text.build(&vm.heap).into())
}

/// `String.prototype.at`
fn at(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "at")?;
    let mut at = vm.to_integer(args.get(0))?;
    if at < 0.0 {
        at += text.len() as f64;
    }
    if at < 0.0 || at >= text.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    Ok(vm.letter(text.chars().at(at as usize)).into())
}

/// `String.prototype.charAt`
fn char_at(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "charAt")?;
    let at = vm.to_integer(args.get(0))?;
    if at < 0.0 || at >= text.len() as f64 {
        return Ok(vm.text(""));
    }
    Ok(vm.letter(text.chars().at(at as usize)).into())
}

/// `String.prototype.charCodeAt`
fn char_code_at(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "charCodeAt")?;
    let at = vm.to_integer(args.get(0))?;
    if at < 0.0 || at >= text.len() as f64 {
        return Ok(Value::NAN);
    }
    Ok(Value::int(text.chars().at(at as usize).into()))
}

/// `String.prototype.codePointAt`
fn code_point_at(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "codePointAt")?;
    let at = vm.to_integer(args.get(0))?;
    if at < 0.0 || at >= text.len() as f64 {
        return Ok(Value::UNDEFINED);
    }
    Ok(text.chars().code_point(at as usize).0.into())
}

/// `String.prototype.concat`
fn concat(vm: &Vm, args: &Args) -> Result {
    let mut text = this_string(vm, args, "concat")?;
    for value in args.list {
        text = vm.concat(text, vm.to_str(*value)?)?;
    }
    Ok(text.into())
}

/// Returns an argument that must not be a regular expression.
fn plain_text(vm: &Vm, value: Value, method: &str) -> Result<JsStr> {
    if vm.is_regexp(value)? {
        let message =
            format!("First argument to String.prototype.{method} must not be a regular expression");
        return Err(vm.fail(ErrorKind::Type, &message));
    }
    vm.to_str(value)
}

/// `String.prototype.endsWith`
fn ends_with(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "endsWith")?;
    let wanted = plain_text(vm, args.get(0), "endsWith")?;
    let mut end = text.len();
    if !args.get(1).is_undefined() {
        end = vm.to_integer(args.get(1))?.clamp(0.0, end as f64) as usize;
    }
    let Some(start) = end.checked_sub(wanted.len()) else {
        return Ok(Value::FALSE);
    };
    let part = text.chars().slice(start, end);
    Ok(part.equals(wanted.chars()).into())
}

/// `String.prototype.startsWith`
fn starts_with(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "startsWith")?;
    let wanted = plain_text(vm, args.get(0), "startsWith")?;
    let start = vm.to_integer(args.get(1))?.clamp(0.0, text.len() as f64) as usize;
    let end = start + wanted.len();
    if end > text.len() {
        return Ok(Value::FALSE);
    }
    let part = text.chars().slice(start, end);
    Ok(part.equals(wanted.chars()).into())
}

/// `String.prototype.includes`
fn includes(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "includes")?;
    let wanted = plain_text(vm, args.get(0), "includes")?;
    let start = vm.to_integer(args.get(1))?.clamp(0.0, text.len() as f64) as usize;
    Ok(text.chars().find(wanted.chars(), start).is_some().into())
}

/// `String.prototype.indexOf`
fn index_of(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "indexOf")?;
    let wanted = vm.to_str(args.get(0))?;
    let start = vm.to_integer(args.get(1))?.clamp(0.0, text.len() as f64) as usize;
    let found = text.chars().find(wanted.chars(), start);
    Ok(found.map_or(Value::int(-1), Value::from))
}

/// `String.prototype.lastIndexOf`
fn last_index_of(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "lastIndexOf")?;
    let wanted = vm.to_str(args.get(0))?;
    let from = vm.to_number(args.get(1))?;
    let start = if from.is_nan() {
        text.len()
    } else {
        from.trunc().clamp(0.0, text.len() as f64) as usize
    };
    let found = text.chars().rfind(wanted.chars(), start);
    Ok(found.map_or(Value::int(-1), Value::from))
}

/// `String.prototype.isWellFormed`
fn is_well_formed(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "isWellFormed")?;
    let mut points = text.chars().code_points();
    Ok((!points.any(|c| (0xd800..0xe000).contains(&c))).into())
}

/// `String.prototype.toWellFormed`
fn to_well_formed(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "toWellFormed")?;
    let mut result = Builder::with_capacity(text.len());
    for c in text.chars().code_points() {
        let is_lone = (0xd800..0xe000).contains(&c);
        result.push_code_point(if is_lone { 0xfffd } else { c });
    }
    Ok(result.build(&vm.heap).into())
}

/// `String.prototype.localeCompare`
fn locale_compare(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "localeCompare")?;
    let other = vm.to_str(args.get(0))?;
    let (one, two) = (text.to_string(), other.to_string());
    let order = vm.compare_in_locale((&one, &two), args.get(1), args.get(2))?;
    Ok(Value::int(order as i32))
}

/// Calls the method an argument has under a symbol, if it has one.
fn delegate(vm: &Vm, args: &Args, key: Key, list: &[Value]) -> Result<Option<Value>> {
    let pattern = args.get(0);
    if !pattern.is_object() {
        return Ok(None);
    }
    let Some(method) = vm.get_method(pattern, key)? else {
        return Ok(None);
    };
    vm.call(method, pattern, list).map(Some)
}

/// Fails for methods called on `undefined` or `null`.
fn check_this(vm: &Vm, args: &Args, method: &str) -> Result<()> {
    if args.this.is_nullish() {
        let message = format!("String.prototype.{method} called on null or undefined");
        return Err(vm.fail(ErrorKind::Type, &message));
    }
    Ok(())
}

/// Calls a method of a regular expression made of an argument.
fn with_regexp(vm: &Vm, args: &Args, key: Key, flags: &str) -> Result {
    let text = vm.to_str(args.this)?;
    let source = if args.get(0).is_undefined() {
        vm.to_str(vm.text(""))?
    } else {
        vm.to_str(args.get(0))?
    };
    let regexp = vm.new_regexp(source, vm.to_str(vm.text(flags))?)?;
    let method = vm.get(regexp, key)?;
    vm.call(method, regexp.into(), &[text.into()])
}

/// `String.prototype.match`
fn match_(vm: &Vm, args: &Args) -> Result {
    check_this(vm, args, "match")?;
    let key = vm.state.keys.match_;
    match delegate(vm, args, key, &[args.this])? {
        Some(result) => Ok(result),
        None => with_regexp(vm, args, key, ""),
    }
}

/// Fails for a regular expression without the flag `g`.
fn check_global(vm: &Vm, value: Value, method: &str) -> Result<()> {
    if !vm.is_regexp(value)? {
        return Ok(());
    }
    let flags = vm.get_value(value, vm.key("flags"))?;
    if flags.is_nullish() || !vm.to_str(flags)?.to_string().contains('g') {
        let message = format!("String.prototype.{method} called with a non-global RegExp argument");
        return Err(vm.fail(ErrorKind::Type, &message));
    }
    Ok(())
}

/// `String.prototype.matchAll`
fn match_all(vm: &Vm, args: &Args) -> Result {
    check_this(vm, args, "matchAll")?;
    if args.get(0).is_object() {
        check_global(vm, args.get(0), "matchAll")?;
    }
    let key = vm.state.keys.match_all;
    match delegate(vm, args, key, &[args.this])? {
        Some(result) => Ok(result),
        None => with_regexp(vm, args, key, "g"),
    }
}

/// `String.prototype.search`
fn search(vm: &Vm, args: &Args) -> Result {
    check_this(vm, args, "search")?;
    let key = vm.state.keys.search;
    match delegate(vm, args, key, &[args.this])? {
        Some(result) => Ok(result),
        None => with_regexp(vm, args, key, ""),
    }
}

/// Adds what comes instead of a match: the result of a function, or what a
/// template says.
fn add_replacement(
    vm: &Vm,
    result: &mut Builder,
    replacement: Value,
    wanted: JsStr,
    (text, start): (JsStr, usize),
) -> Result<()> {
    let Some(template) = replacement.as_string() else {
        let list = [wanted.into(), start.into(), text.into()];
        let value = vm.call(replacement, Value::UNDEFINED, &list)?;
        result.push_chars(vm.to_str(value)?.chars());
        return Ok(());
    };
    let matched = Matched {
        text,
        start,
        end: start + wanted.len(),
        groups: &[],
        named: Value::UNDEFINED,
    };
    expand(vm, result, template.chars(), &matched)
}

/// Replaces the first or all places where a text occurs. What stays of a long
/// text is not copied if there is just one.
fn replace_text(vm: &Vm, args: &Args, all: bool) -> Result {
    let text = vm.to_str(args.this)?;
    let wanted = vm.to_str(args.get(0))?;
    let mut replacement = args.get(1);
    let is_function = replacement
        .as_object()
        .is_some_and(|replacement| replacement.is_callable());
    if !is_function {
        replacement = vm.to_str(replacement)?.into();
    }
    let step = wanted.len().max(1);
    let Some(first) = text.chars().find(wanted.chars(), 0) else {
        return Ok(text.into());
    };
    let end = first + wanted.len();
    let is_gone = replacement.as_string().is_some_and(|own| own.is_empty());
    if !all && is_gone && (first == 0 || end == text.len()) {
        let (start, end) = if first == 0 {
            (end, text.len())
        } else {
            (0, first)
        };
        return Ok(vm.part_of(text, start, end).into());
    }
    if !all && text.len() >= LONG_TEXT {
        let mut middle = Builder::default();
        add_replacement(vm, &mut middle, replacement, wanted, (text, first))?;
        if middle.len() > LONGEST {
            return Err(vm.fail(ErrorKind::Range, "Invalid string length"));
        }
        let before = Str::substring(&vm.heap, text, 0, first);
        let after = Str::substring(&vm.heap, text, first + wanted.len(), text.len());
        let start = vm.concat(before, middle.build(&vm.heap))?;
        return Ok(vm.concat(start, after)?.into());
    }
    let mut result = Builder::with_capacity(text.len());
    let mut done = 0;
    let mut next = Some(first);
    while let Some(start) = next {
        result.push_chars(text.chars().slice(done, start));
        add_replacement(vm, &mut result, replacement, wanted, (text, start))?;
        if result.len() > LONGEST {
            return Err(vm.fail(ErrorKind::Range, "Invalid string length"));
        }
        done = start + wanted.len();
        let from = start + step;
        next = None;
        if all && from <= text.len() {
            next = text.chars().find(wanted.chars(), from);
        }
    }
    result.push_chars(text.chars().slice(done, text.len()));
    Ok(result.build(&vm.heap).into())
}

/// `String.prototype.replace`
fn replace(vm: &Vm, args: &Args) -> Result {
    check_this(vm, args, "replace")?;
    let list = [args.this, args.get(1)];
    match delegate(vm, args, vm.state.keys.replace, &list)? {
        Some(result) => Ok(result),
        None => replace_text(vm, args, false),
    }
}

/// `String.prototype.replaceAll`
fn replace_all(vm: &Vm, args: &Args) -> Result {
    check_this(vm, args, "replaceAll")?;
    if args.get(0).is_object() {
        check_global(vm, args.get(0), "replaceAll")?;
    }
    let list = [args.this, args.get(1)];
    match delegate(vm, args, vm.state.keys.replace, &list)? {
        Some(result) => Ok(result),
        None => replace_text(vm, args, true),
    }
}

/// `String.prototype.split`
fn split(vm: &Vm, args: &Args) -> Result {
    check_this(vm, args, "split")?;
    let list = [args.this, args.get(1)];
    if let Some(result) = delegate(vm, args, vm.state.keys.split, &list)? {
        return Ok(result);
    }
    let text = vm.to_str(args.this)?;
    let limit = if args.get(1).is_undefined() {
        u32::MAX
    } else {
        number::to_int32(vm.to_number(args.get(1))?) as u32
    };
    let separator = vm.to_str(args.get(0))?;
    let result = vm.new_array(&[]);
    if limit == 0 {
        return Ok(result.into());
    }
    if args.get(0).is_undefined() {
        vm.push(result, text.into());
        return Ok(result.into());
    }
    let limit = limit as usize;
    if separator.is_empty() {
        result.reserve_dense(vm, text.len().min(limit));
        for at in 0..text.len().min(limit) {
            vm.push(result, vm.letter(text.chars().at(at)).into());
        }
        return Ok(result.into());
    }
    let mut done = 0;
    while let Some(at) = text.chars().find(separator.chars(), done) {
        vm.push(result, vm.part_of(text, done, at).into());
        if result.dense().len() == limit {
            return Ok(result.into());
        }
        done = at + separator.len();
    }
    let rest = vm.part_of(text, done, text.len());
    vm.push(result, rest.into());
    Ok(result.into())
}

/// `String.prototype.normalize`
fn normalize(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "normalize")?;
    let form = if args.get(0).is_undefined() {
        "NFC".to_owned()
    } else {
        vm.to_str(args.get(0))?.to_string()
    };
    let form = match form.as_str() {
        "NFC" => Form::Nfc,
        "NFD" => Form::Nfd,
        "NFKC" => Form::Nfkc,
        "NFKD" => Form::Nfkd,
        _ => {
            let message = "The normalization form should be one of NFC, NFD, NFKC, NFKD.";
            return Err(vm.fail(ErrorKind::Range, message));
        }
    };
    let mut result = Builder::with_capacity(text.len());
    each_part(text.chars(), |part| match part {
        Ok(part) => result.push_text(&unicode::normalize(part, form)),
        Err(lone) => result.push(lone),
    });
    Ok(result.build(&vm.heap).into())
}

/// Splits text at lone surrogates.
fn each_part(chars: Chars, mut visit: impl FnMut(std::result::Result<&str, u16>)) {
    let mut part = String::new();
    for c in chars.code_points() {
        match char::from_u32(c) {
            Some(c) => part.push(c),
            None => {
                visit(Ok(&part));
                part.clear();
                visit(Err(c as u16));
            }
        }
    }
    visit(Ok(&part));
}

/// Adds text before or after another one up to a length.
fn pad(vm: &Vm, args: &Args, at_start: bool) -> Result {
    let text = this_string(vm, args, "pad")?;
    let wanted = vm.to_length(args.get(0))?;
    if wanted <= text.len() as f64 {
        return Ok(text.into());
    }
    let filler = if args.get(1).is_undefined() {
        vm.to_str(vm.text(" "))?
    } else {
        vm.to_str(args.get(1))?
    };
    if filler.is_empty() {
        return Ok(text.into());
    }
    if wanted > LONGEST as f64 {
        return Err(vm.fail(ErrorKind::Range, "Invalid string length"));
    }
    let count = wanted as usize - text.len();
    let mut result = Builder::with_capacity(wanted as usize);
    if !at_start {
        result.push_chars(text.chars());
    }
    for _ in 0..count / filler.len() {
        result.push_chars(filler.chars());
    }
    result.push_chars(filler.chars().slice(0, count % filler.len()));
    if at_start {
        result.push_chars(text.chars());
    }
    Ok(result.build(&vm.heap).into())
}

/// `String.prototype.padEnd`
fn pad_end(vm: &Vm, args: &Args) -> Result {
    pad(vm, args, false)
}

/// `String.prototype.padStart`
fn pad_start(vm: &Vm, args: &Args) -> Result {
    pad(vm, args, true)
}

/// `String.prototype.repeat`
fn repeat(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "repeat")?;
    let count = vm.to_integer(args.get(0))?;
    if !(0.0..f64::INFINITY).contains(&count) {
        let message = format!("Invalid count value: {}", vm.show(args.get(0)));
        return Err(vm.fail(ErrorKind::Range, &message));
    }
    if text.is_empty() || count == 0.0 {
        return Ok(vm.text(""));
    }
    if text.len() as f64 * count > LONGEST as f64 {
        return Err(vm.fail(ErrorKind::Range, "Invalid string length"));
    }
    let mut result = Builder::with_capacity(text.len() * count as usize);
    for _ in 0..count as usize {
        result.push_chars(text.chars());
    }
    Ok(result.build(&vm.heap).into())
}

/// `String.prototype.slice`
fn slice(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "slice")?;
    let length = text.len() as f64;
    let start = vm.relative(args.get(0), length, 0.0)?;
    let end = vm.relative(args.get(1), length, length)?;
    if start >= end {
        return Ok(vm.text(""));
    }
    Ok(Str::substring(&vm.heap, text, start as usize, end as usize).into())
}

/// `String.prototype.substring`
fn substring(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "substring")?;
    let length = text.len() as f64;
    let start = vm.to_integer(args.get(0))?.clamp(0.0, length);
    let end = if args.get(1).is_undefined() {
        length
    } else {
        vm.to_integer(args.get(1))?.clamp(0.0, length)
    };
    let (start, end) = (start.min(end), start.max(end));
    Ok(Str::substring(&vm.heap, text, start as usize, end as usize).into())
}

/// `String.prototype.substr`
fn substr(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "substr")?;
    let length = text.len() as f64;
    let start = vm.relative(args.get(0), length, 0.0)?;
    let count = if args.get(1).is_undefined() {
        length - start
    } else {
        vm.to_integer(args.get(1))?.clamp(0.0, length - start)
    };
    let end = start + count;
    Ok(Str::substring(&vm.heap, text, start as usize, end as usize).into())
}

/// Reports whether the character at the end of `before` ends a word, so that a
/// sigma there gets its final form.
fn is_final_sigma(before: &[char], after: &[char]) -> bool {
    let is_ignored = |c: &char| {
        unicode::category(*c).is_mark()
            || matches!(
                *c,
                '\'' | '.' | ':' | '^' | '`' | '\u{ad}' | '\u{b7}' | '\u{2019}'
            )
            || matches!(unicode::category(*c).short_name(), "Cf" | "Lm" | "Sk")
    };
    let is_letter = |c: Option<&char>| c.is_some_and(|c| c.is_lowercase() || c.is_uppercase());
    is_letter(before.iter().rev().find(|c| !is_ignored(c)))
        && !is_letter(after.iter().find(|c| !is_ignored(c)))
}

/// Returns what a character changes to, or the character itself where that is
/// newer than the rest of what is known about characters.
fn assigned(c: char, changed: impl Iterator<Item = char> + Clone) -> impl Iterator<Item = char> {
    let is_new = |c: char| unicode::category(c) == unicode::Category::Unassigned;
    let own = (is_new(c) || changed.clone().any(is_new)).then_some(c);
    let changed = own.is_none().then_some(changed);
    own.into_iter().chain(changed.into_iter().flatten())
}

/// Returns text in lower or upper case.
fn change_case(vm: &Vm, text: JsStr, upper: bool) -> Value {
    if let Chars::Latin1(bytes) = text.chars()
        && bytes.is_ascii()
    {
        let is_changed = |byte: &u8| {
            if upper {
                byte.is_ascii_lowercase()
            } else {
                byte.is_ascii_uppercase()
            }
        };
        if !bytes.iter().any(is_changed) {
            return text.into();
        }
        let changed = if upper {
            bytes.to_ascii_uppercase()
        } else {
            bytes.to_ascii_lowercase()
        };
        return Str::latin1(&vm.heap, &changed).into();
    }
    let mut result = Builder::with_capacity(text.len());
    each_part(text.chars(), |part| match part {
        Ok(part) if upper => part
            .chars()
            .flat_map(|c| assigned(c, c.to_uppercase()))
            .for_each(|c| result.push_code_point(c.into())),
        Ok(part) => {
            let chars: Vec<char> = part.chars().collect();
            for (at, c) in chars.iter().enumerate() {
                if *c == '\u{3a3}' {
                    let is_final = is_final_sigma(&chars[..at], &chars[at + 1..]);
                    result.push(if is_final { 0x3c2 } else { 0x3c3 });
                    continue;
                }
                assigned(*c, c.to_lowercase()).for_each(|c| result.push_code_point(c.into()));
            }
        }
        Err(lone) => result.push(lone),
    });
    result.build(&vm.heap).into()
}

/// `String.prototype.toLowerCase`
fn to_lower_case(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "toLowerCase")?;
    Ok(change_case(vm, text, false))
}

/// Changes the case of text as a language does it.
fn change_locale_case(vm: &Vm, args: &Args, name: &str, upper: bool) -> Result {
    let text = this_string(vm, args, name)?;
    let prepared = vm.prepare_case(&text.to_string(), args, upper)?;
    let text = prepared.map_or(text, |text| Str::from_text(&vm.heap, &text));
    Ok(change_case(vm, text, upper))
}

/// `String.prototype.toLocaleLowerCase`
fn to_locale_lower_case(vm: &Vm, args: &Args) -> Result {
    change_locale_case(vm, args, "toLocaleLowerCase", false)
}

/// `String.prototype.toLocaleUpperCase`
fn to_locale_upper_case(vm: &Vm, args: &Args) -> Result {
    change_locale_case(vm, args, "toLocaleUpperCase", true)
}

/// `String.prototype.toUpperCase`
fn to_upper_case(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "toUpperCase")?;
    Ok(change_case(vm, text, true))
}

/// `String.prototype.toString` and `valueOf`
fn to_string(vm: &Vm, args: &Args) -> Result {
    if args.this.is_string() {
        return Ok(args.this);
    }
    let object = args
        .this
        .as_object()
        .filter(|object| object.kind() == Kind::StringObject);
    let value = object
        .as_ref()
        .and_then(|object| object.data::<Value>())
        .copied();
    value.ok_or_else(|| vm.fail_receiver("String", "toString"))
}

/// Removes white space from the start, the end or both.
fn trimmed(vm: &Vm, args: &Args, at_start: bool, at_end: bool) -> Result {
    let text = this_string(vm, args, "trim")?;
    let (mut start, mut end) = number::trim(text.chars());
    if !at_start {
        start = 0;
    }
    if !at_end {
        end = text.len();
    }
    Ok(Str::substring(&vm.heap, text, start.min(end), end).into())
}

/// `String.prototype.trim`
fn trim(vm: &Vm, args: &Args) -> Result {
    trimmed(vm, args, true, true)
}

/// `String.prototype.trimEnd`
fn trim_end(vm: &Vm, args: &Args) -> Result {
    trimmed(vm, args, false, true)
}

/// `String.prototype.trimStart`
fn trim_start(vm: &Vm, args: &Args) -> Result {
    trimmed(vm, args, true, false)
}

/// The data of an iterator of a string.
struct StringIterator {
    /// The string.
    text: JsStr,
    /// The next position.
    at: Cell<usize>,
}

unsafe impl Trace for StringIterator {
    fn trace(&self, marker: &mut Marker) {
        self.text.trace(marker);
    }
}

/// `String.prototype[Symbol.iterator]`
fn iterate(vm: &Vm, args: &Args) -> Result {
    let text = this_string(vm, args, "[Symbol.iterator]")?;
    let shape = vm.shape_for(Proto::StringIterator);
    let data = StringIterator {
        text,
        at: Cell::new(0),
    };
    Ok(Object::with(vm, Kind::Object, shape, data).into())
}

/// Returns the next character of an iterator of a string, or nothing at the end.
fn iterator_step(vm: &Vm, this: Value) -> Result<Option<Value>> {
    let this = this.as_object();
    let data = this.as_ref().and_then(|this| this.data::<StringIterator>());
    let Some(data) = data else {
        return Err(vm.fail_receiver("String Iterator", "next"));
    };
    let at = data.at.get();
    if at >= data.text.len() {
        return Ok(None);
    }
    let end = at + data.text.chars().code_point(at).1;
    data.at.set(end);
    Ok(Some(vm.part_of(data.text, at, end).into()))
}

/// `next` of iterators of strings.
fn iterator_next(vm: &Vm, args: &Args) -> Result {
    iterator_step(vm, args.this).map(|stepped| show_step(vm, stepped))
}

/// Puts text into an HTML element, for the oldest methods of strings.
fn element(vm: &Vm, args: &Args, tag: &str, attribute: &str) -> Result {
    let text = this_string(vm, args, tag)?;
    let mut result = Builder::with_capacity(text.len() + 16);
    result.push_text("<");
    result.push_text(tag);
    if !attribute.is_empty() {
        result.push_text(" ");
        result.push_text(attribute);
        result.push_text("=\"");
        for unit in vm.to_str(args.get(0))?.chars().units() {
            if unit == u16::from(b'"') {
                result.push_text("&quot;");
            } else {
                result.push(unit);
            }
        }
        result.push_text("\"");
    }
    result.push_text(">");
    result.push_chars(text.chars());
    result.push_text("</");
    result.push_text(tag);
    result.push_text(">");
    Ok(result.build(&vm.heap).into())
}

/// The oldest methods: their name, number of parameters and what they do.
const OLD: [(&str, u32, NativeFn); 13] = [
    ("anchor", 1, |vm, args| element(vm, args, "a", "name")),
    ("big", 0, |vm, args| element(vm, args, "big", "")),
    ("blink", 0, |vm, args| element(vm, args, "blink", "")),
    ("bold", 0, |vm, args| element(vm, args, "b", "")),
    ("fixed", 0, |vm, args| element(vm, args, "tt", "")),
    ("fontcolor", 1, |vm, args| {
        element(vm, args, "font", "color")
    }),
    ("fontsize", 1, |vm, args| element(vm, args, "font", "size")),
    ("italics", 0, |vm, args| element(vm, args, "i", "")),
    ("link", 1, |vm, args| element(vm, args, "a", "href")),
    ("small", 0, |vm, args| element(vm, args, "small", "")),
    ("strike", 0, |vm, args| element(vm, args, "strike", "")),
    ("sub", 0, |vm, args| element(vm, args, "sub", "")),
    ("sup", 0, |vm, args| element(vm, args, "sup", "")),
];

/// Adds the constructor and its methods.
pub(super) fn install(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::String);
    let class = vm.add_constructor("String", 1, construct, proto);
    vm.add_methods(
        class,
        &[
            ("fromCharCode", 1, from_char_code),
            ("fromCodePoint", 1, from_code_point),
            ("raw", 1, raw),
        ],
    );
    vm.add_methods(
        proto,
        &[
            ("at", 1, at),
            ("charAt", 1, char_at),
            ("charCodeAt", 1, char_code_at),
            ("codePointAt", 1, code_point_at),
            ("concat", 1, concat),
            ("endsWith", 1, ends_with),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("isWellFormed", 0, is_well_formed),
            ("lastIndexOf", 1, last_index_of),
            ("localeCompare", 1, locale_compare),
            ("match", 1, match_),
            ("matchAll", 1, match_all),
            ("normalize", 0, normalize),
            ("padEnd", 1, pad_end),
            ("padStart", 1, pad_start),
            ("repeat", 1, repeat),
            ("replace", 2, replace),
            ("replaceAll", 2, replace_all),
            ("search", 1, search),
            ("slice", 2, slice),
            ("split", 2, split),
            ("startsWith", 1, starts_with),
            ("substr", 2, substr),
            ("substring", 2, substring),
            ("toLocaleLowerCase", 0, to_locale_lower_case),
            ("toLocaleUpperCase", 0, to_locale_upper_case),
            ("toLowerCase", 0, to_lower_case),
            ("toString", 0, to_string),
            ("toUpperCase", 0, to_upper_case),
            ("toWellFormed", 0, to_well_formed),
            ("trim", 0, trim),
            ("valueOf", 0, to_string),
        ],
    );
    let trims: [(&str, &str, NativeFn); 2] = [
        ("trimStart", "trimLeft", trim_start),
        ("trimEnd", "trimRight", trim_end),
    ];
    for (name, old, function) in trims {
        let method = vm.add_method(proto, vm.key(name), name, 0, function);
        vm.put(proto, vm.key(old), method.into(), Attributes::HIDDEN);
    }
    vm.add_methods(proto, &OLD);
    vm.add_method(proto, keys.iterator, "[Symbol.iterator]", 0, iterate);
    let iterator = vm.proto(Proto::StringIterator);
    let next = vm.add_method(iterator, keys.next, "next", 0, iterator_next);
    add_step(next, iterator_step);
    vm.add_tag(iterator, "String Iterator");
}
