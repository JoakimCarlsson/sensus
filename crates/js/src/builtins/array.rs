//! `Array`.

use crate::number::digits;
use crate::object::{ArrayData, Obj, Object};
use crate::shape::Attributes;
use crate::string::{Builder, Chars};
use crate::symbol::Key;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, Descriptor, ErrorKind, Proto, Vm};
use gc::List;
use std::cmp::Ordering;

/// The largest whole number that is exact, which lengths cannot exceed.
const LONGEST: f64 = 9_007_199_254_740_991.0;

impl Vm {
    /// Returns the key for an index that may be larger than those of elements.
    pub fn index_key(&self, index: f64) -> Key {
        if index < f64::from(u32::MAX) {
            return Key::index(index as u32);
        }
        self.key(&crate::number::to_string(index))
    }

    /// Reports whether a value is an array or a proxy for one.
    ///
    /// # Errors
    ///
    /// Fails for a revoked proxy.
    pub fn is_array(&self, value: Value) -> Result<bool> {
        let Some(object) = value.as_object() else {
            return Ok(false);
        };
        if object.kind() != Kind::Proxy {
            return Ok(object.kind() == Kind::Array);
        }
        let parts = object
            .data::<crate::vm::ProxyData>()
            .and_then(|data| data.parts.get());
        let Some((target, _)) = parts else {
            let message = "Cannot perform 'IsArray' on a proxy that has been revoked";
            return Err(self.fail(ErrorKind::Type, message));
        };
        self.check_stack()?;
        self.is_array(target.into())
    }

    /// Reports whether all elements of an array are dense, none is missing and
    /// nothing about them is special.
    fn is_simple(&self, object: Obj) -> bool {
        if object.kind() != Kind::Array {
            return false;
        }
        let data = unsafe { object.data_unchecked::<ArrayData>() };
        object.dense().len() == data.length.get() as usize
            && data.is_writable.get()
            && object.is_extensible()
            && !object.is_prototype()
            && object.dense_attributes() == Attributes::ALL
            && object.dense().iter().all(|value| !value.is_empty())
    }

    /// Makes an array with a length and no elements.
    ///
    /// # Errors
    ///
    /// Fails when the length is too large.
    pub fn new_array_of(&self, length: f64) -> Result<Obj> {
        if length > f64::from(u32::MAX) {
            return Err(self.fail(ErrorKind::Range, "Invalid array length"));
        }
        let array = self.new_array(&[]);
        let data = unsafe { array.data_unchecked::<ArrayData>() };
        data.length.set(length as u32);
        Ok(array)
    }

    /// Makes an array for the result of a method called on another one.
    fn species_array(&self, original: Obj, length: f64) -> Result<Obj> {
        if !self.is_array(original.into())? {
            return self.new_array_of(length);
        }
        let keys = &self.state.keys;
        let mut constructor = self.get(original, keys.constructor)?;
        if let Some(object) = constructor.as_object() {
            if object.is_constructor() {
                let realm = self.realm_of(object)?;
                if realm != self.realm() {
                    let own = self.get(realm.proto(Proto::Array), keys.constructor)?;
                    if own == constructor {
                        constructor = Value::UNDEFINED;
                    }
                }
            }
            if !constructor.is_undefined() {
                constructor = self.get(object, keys.species)?;
                if constructor.is_null() {
                    constructor = Value::UNDEFINED;
                }
            }
        }
        if constructor.is_undefined() || constructor == self.array_class()? {
            return self.new_array_of(length);
        }
        let made = self.construct(constructor, &[length.into()], constructor)?;
        self.to_object(made)
    }

    /// Returns the constructor of arrays.
    fn array_class(&self) -> Result {
        let proto = self.proto(Proto::Array);
        let own = self.own_property(proto, self.state.keys.constructor)?;
        Ok(own.map_or(Value::EMPTY, |own| own.value))
    }

    /// Defines an element of a result.
    fn define_element(&self, object: Obj, index: f64, value: Value) -> Result<()> {
        if index < f64::from(u32::MAX) && self.append(object, index as u32, value) {
            return Ok(());
        }
        let wanted = Descriptor::data(value, Attributes::ALL);
        self.define_or_fail(object, self.index_key(index), wanted)
    }

    /// Changes the length of an array-like object.
    fn set_length(&self, object: Obj, length: f64) -> Result<()> {
        let key = self.state.keys.length;
        self.set_value(object.into(), key, length.into(), true)
    }

    /// Deletes a property or fails.
    fn delete_or_fail(&self, object: Obj, key: Key) -> Result<()> {
        if self.delete(object, key)? {
            return Ok(());
        }
        let message = format!("Cannot delete property '{}'", key.display());
        Err(self.fail(ErrorKind::Type, &message))
    }

    /// Returns a position among `length` elements; negative ones count from the
    /// end.
    ///
    /// # Errors
    ///
    /// Fails when the value cannot be turned into a number.
    pub fn relative(&self, value: Value, length: f64, missing: f64) -> Result<f64> {
        if value.is_undefined() {
            return Ok(missing);
        }
        let at = self.to_integer(value)?;
        Ok(if at < 0.0 {
            (length + at).max(0.0)
        } else {
            at.min(length)
        })
    }

    /// Returns the object a method was called on with its length.
    fn this_list(&self, args: &Args) -> Result<(Obj, f64)> {
        let object = self.to_object(args.this)?;
        Ok((object, self.length_of(object)?))
    }

    /// Returns an element if it exists.
    fn existing(&self, object: Obj, index: f64) -> Result<Option<Value>> {
        if index < f64::from(u32::MAX)
            && object.kind() < Kind::Arguments
            && let Some((value, attributes)) = object.element(index as u32)
            && !attributes.is_accessor()
        {
            return Ok(Some(value));
        }
        let key = self.index_key(index);
        if !self.has_property(object, key)? {
            return Ok(None);
        }
        self.get(object, key).map(Some)
    }

    /// Returns an element or `undefined`.
    fn at(&self, object: Obj, index: f64) -> Result {
        if index < f64::from(u32::MAX)
            && object.kind() < Kind::Arguments
            && let Some((value, attributes)) = object.element(index as u32)
            && !attributes.is_accessor()
        {
            return Ok(value);
        }
        self.get(object, self.index_key(index))
    }
}

/// `new Array()`
fn construct(vm: &Vm, args: &Args) -> Result {
    let target = if args.new_target.is_undefined() {
        args.callee.into()
    } else {
        args.new_target
    };
    let proto = vm.proto_for(target, Proto::Array)?;
    let array = match args.list {
        [length] if length.is_number() => {
            let number = vm.to_number(*length)?;
            if number < 0.0 || number.fract() != 0.0 || number > f64::from(u32::MAX) {
                return Err(vm.fail(ErrorKind::Range, "Invalid array length"));
            }
            vm.new_array_of(number)?
        }
        list => vm.new_array(list),
    };
    array.set_proto(vm, Some(proto));
    Ok(array.into())
}

/// `Array.isArray`
fn is_array(vm: &Vm, args: &Args) -> Result {
    vm.is_array(args.get(0)).map(Value::from)
}

/// Makes the result of a static method with the constructor it was called on.
pub(super) fn result_of(vm: &Vm, class: Value, length: Option<f64>) -> Result<Obj> {
    let is_constructor = class
        .as_object()
        .is_some_and(|class| class.is_constructor());
    if !is_constructor {
        return vm.new_array_of(length.unwrap_or(0.0));
    }
    let list = length.map(Value::from);
    let made = vm.construct(class, list.as_slice(), class)?;
    vm.to_object(made)
}

/// `Array.of`
fn of(vm: &Vm, args: &Args) -> Result {
    let result = result_of(vm, args.this, Some(args.list.len() as f64))?;
    for (at, value) in args.list.iter().enumerate() {
        vm.define_element(result, at as f64, *value)?;
    }
    vm.set_length(result, args.list.len() as f64)?;
    Ok(result.into())
}

/// `Array.from`
fn from(vm: &Vm, args: &Args) -> Result {
    let items = args.get(0);
    let map = args.get(1);
    if !map.is_undefined() {
        vm.to_function(map)?;
    }
    let convert = |value: Value, at: f64| {
        if map.is_undefined() {
            return Ok(value);
        }
        vm.call(map, args.get(2), &[value, at.into()])
    };
    let mut at = 0.0;
    if let Some(method) = vm.get_method(items, vm.state.keys.iterator)? {
        let result = result_of(vm, args.this, None)?;
        let iterator = vm.call(method, items, &[])?;
        let Some(object) = iterator.as_object() else {
            return Err(vm.fail(ErrorKind::Type, "The iterator is not an object"));
        };
        let next = vm.get(object, vm.state.keys.next)?;
        while let Some(value) = vm.next_value(iterator, next)? {
            let added = convert(value, at).and_then(|value| vm.define_element(result, at, value));
            if let Err(thrown) = added {
                vm.close_iterator(iterator, true)?;
                return Err(thrown);
            }
            at += 1.0;
        }
        vm.set_length(result, at)?;
        return Ok(result.into());
    }
    let source = vm.to_object(items)?;
    let length = vm.length_of(source)?;
    let result = result_of(vm, args.this, Some(length))?;
    while at < length {
        let value = convert(vm.at(source, at)?, at)?;
        vm.define_element(result, at, value)?;
        at += 1.0;
    }
    vm.set_length(result, length)?;
    Ok(result.into())
}

/// `Array.prototype.at`
fn at(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let mut at = vm.to_integer(args.get(0))?;
    if at < 0.0 {
        at += length;
    }
    if at < 0.0 || at >= length {
        return Ok(Value::UNDEFINED);
    }
    vm.at(object, at)
}

/// Reports whether `concat` adds the elements of a value instead of itself.
fn is_spreadable(vm: &Vm, value: Value) -> Result<bool> {
    let Some(object) = value.as_object() else {
        return Ok(false);
    };
    let wish = vm.get(object, vm.state.keys.is_concat_spreadable)?;
    if !wish.is_undefined() {
        return Ok(Vm::to_bool(wish));
    }
    vm.is_array(value)
}

/// `Array.prototype.concat`
fn concat(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    let result = vm.species_array(object, 0.0)?;
    let mut count = 0.0;
    for item in std::iter::once(&Value::from(object)).chain(args.list) {
        let spread = is_spreadable(vm, *item)?;
        let Some(source) = item.as_object().filter(|_| spread) else {
            if count >= LONGEST {
                return Err(vm.fail(ErrorKind::Type, "The array is too long"));
            }
            vm.define_element(result, count, *item)?;
            count += 1.0;
            continue;
        };
        let length = vm.length_of(source)?;
        if count + length > LONGEST {
            return Err(vm.fail(ErrorKind::Type, "The array is too long"));
        }
        if vm.is_simple(source) && vm.is_simple(result) && result.dense().len() as f64 == count {
            for value in source.dense().to_vec() {
                vm.push(result, value);
            }
            count += length;
            continue;
        }
        let mut at = 0.0;
        while at < length {
            if let Some(value) = vm.existing(source, at)? {
                vm.define_element(result, count + at, value)?;
            }
            at += 1.0;
        }
        count += length;
    }
    vm.set_length(result, count)?;
    Ok(result.into())
}

/// Moves an element, or deletes the target if there is none.
fn move_element(vm: &Vm, object: Obj, from: f64, to: f64) -> Result<()> {
    match vm.existing(object, from)? {
        Some(value) => vm.set_value(object.into(), vm.index_key(to), value, true),
        None => vm.delete_or_fail(object, vm.index_key(to)),
    }
}

/// `Array.prototype.copyWithin`
fn copy_within(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let to = vm.relative(args.get(0), length, 0.0)?;
    let from = vm.relative(args.get(1), length, 0.0)?;
    let end = vm.relative(args.get(2), length, length)?;
    let count = (end - from).min(length - to);
    let backwards = from < to && to < from + count;
    let mut done = 0.0;
    while done < count {
        let at = if backwards { count - 1.0 - done } else { done };
        move_element(vm, object, from + at, to + at)?;
        done += 1.0;
    }
    Ok(object.into())
}

/// Calls a function with each existing element until it returns `true`.
fn each(
    vm: &Vm,
    args: &Args,
    mut visit: impl FnMut(f64, Value, Value) -> Result<bool>,
) -> Result<Obj> {
    let (object, length) = vm.this_list(args)?;
    let function = vm.to_function(args.get(0))?;
    let mut at = 0.0;
    while at < length {
        if let Some(value) = vm.existing(object, at)? {
            let list = [value, at.into(), object.into()];
            let result = vm.call(function, args.get(1), &list)?;
            if visit(at, value, result)? {
                break;
            }
        }
        at += 1.0;
    }
    Ok(object)
}

/// `Array.prototype.every`
fn every(vm: &Vm, args: &Args) -> Result {
    let mut all = true;
    each(vm, args, |_, _, result| {
        all = Vm::to_bool(result);
        Ok(!all)
    })?;
    Ok(all.into())
}

/// `Array.prototype.some`
fn some(vm: &Vm, args: &Args) -> Result {
    let mut any = false;
    each(vm, args, |_, _, result| {
        any = Vm::to_bool(result);
        Ok(any)
    })?;
    Ok(any.into())
}

/// `Array.prototype.forEach`
fn for_each(vm: &Vm, args: &Args) -> Result {
    each(vm, args, |_, _, _| Ok(false))?;
    Ok(Value::UNDEFINED)
}

/// `Array.prototype.filter`
fn filter(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    let length = vm.length_of(object)?;
    let function = vm.to_function(args.get(0))?;
    let result = vm.species_array(object, 0.0)?;
    let (mut at, mut count) = (0.0, 0.0);
    while at < length {
        if let Some(value) = vm.existing(object, at)? {
            let list = [value, at.into(), object.into()];
            if Vm::to_bool(vm.call(function, args.get(1), &list)?) {
                vm.define_element(result, count, value)?;
                count += 1.0;
            }
        }
        at += 1.0;
    }
    Ok(result.into())
}

/// `Array.prototype.map`
fn map(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let function = vm.to_function(args.get(0))?;
    let result = vm.species_array(object, length)?;
    if result.kind() == Kind::Array {
        result.reserve_dense(vm, object.dense().len());
    }
    let mut at = 0.0;
    while at < length {
        if let Some(value) = vm.existing(object, at)? {
            let list = [value, at.into(), object.into()];
            let value = vm.call(function, args.get(1), &list)?;
            vm.define_element(result, at, value)?;
        }
        at += 1.0;
    }
    Ok(result.into())
}

/// `Array.prototype.fill`
fn fill(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let mut at = vm.relative(args.get(1), length, 0.0)?;
    let end = vm.relative(args.get(2), length, length)?;
    while at < end {
        vm.set_value(object.into(), vm.index_key(at), args.get(0), true)?;
        at += 1.0;
    }
    Ok(object.into())
}

/// Finds an element from the start or the end.
fn search(vm: &Vm, args: &Args, backwards: bool) -> Result<(Value, Value)> {
    let (object, length) = vm.this_list(args)?;
    let function = vm.to_function(args.get(0))?;
    let mut done = 0.0;
    while done < length {
        let at = if backwards { length - 1.0 - done } else { done };
        let value = vm.at(object, at)?;
        let list = [value, at.into(), object.into()];
        if Vm::to_bool(vm.call(function, args.get(1), &list)?) {
            return Ok((at.into(), value));
        }
        done += 1.0;
    }
    Ok((Value::int(-1), Value::UNDEFINED))
}

/// `Array.prototype.find`
fn find(vm: &Vm, args: &Args) -> Result {
    search(vm, args, false).map(|(_, value)| value)
}

/// `Array.prototype.findIndex`
fn find_index(vm: &Vm, args: &Args) -> Result {
    search(vm, args, false).map(|(at, _)| at)
}

/// `Array.prototype.findLast`
fn find_last(vm: &Vm, args: &Args) -> Result {
    search(vm, args, true).map(|(_, value)| value)
}

/// `Array.prototype.findLastIndex`
fn find_last_index(vm: &Vm, args: &Args) -> Result {
    search(vm, args, true).map(|(at, _)| at)
}

/// Adds the elements of an array to a result, and those of arrays in it up to
/// some depth. Returns how many the result has.
fn flatten(
    vm: &Vm,
    target: Obj,
    (source, length): (Obj, f64),
    mut count: f64,
    depth: f64,
    map: Option<(Value, Value)>,
) -> Result<f64> {
    vm.check_stack()?;
    let mut at = 0.0;
    while at < length {
        if let Some(mut value) = vm.existing(source, at)? {
            if let Some((function, this)) = map {
                value = vm.call(function, this, &[value, at.into(), source.into()])?;
            }
            let inner = value.as_object().filter(|_| depth > 0.0);
            match inner {
                Some(inner) if vm.is_array(value)? => {
                    let inner = (inner, vm.length_of(inner)?);
                    count = flatten(vm, target, inner, count, depth - 1.0, None)?;
                }
                _ => {
                    if count >= LONGEST {
                        return Err(vm.fail(ErrorKind::Type, "The array is too long"));
                    }
                    vm.define_element(target, count, value)?;
                    count += 1.0;
                }
            }
        }
        at += 1.0;
    }
    Ok(count)
}

/// `Array.prototype.flat`
fn flat(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let depth = if args.get(0).is_undefined() {
        1.0
    } else {
        vm.to_integer(args.get(0))?
    };
    let result = vm.species_array(object, 0.0)?;
    flatten(vm, result, (object, length), 0.0, depth, None)?;
    Ok(result.into())
}

/// `Array.prototype.flatMap`
fn flat_map(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let function = vm.to_function(args.get(0))?;
    let result = vm.species_array(object, 0.0)?;
    let map = Some((function, args.get(1)));
    flatten(vm, result, (object, length), 0.0, 1.0, map)?;
    Ok(result.into())
}

/// `Array.prototype.includes`
fn includes(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if length == 0.0 {
        return Ok(Value::FALSE);
    }
    let mut at = vm.relative(args.get(1), length, 0.0)?;
    let wanted = args.get(0);
    while at < length {
        let value = vm.at(object, at)?;
        if Vm::same_value_zero(value, wanted) {
            return Ok(Value::TRUE);
        }
        at += 1.0;
    }
    Ok(Value::FALSE)
}

/// `Array.prototype.indexOf`
fn index_of(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if length == 0.0 {
        return Ok(Value::int(-1));
    }
    let mut at = vm.relative(args.get(1), length, 0.0)?;
    while at < length {
        if let Some(value) = vm.existing(object, at)?
            && Vm::strict_equals(value, args.get(0))
        {
            return Ok(at.into());
        }
        at += 1.0;
    }
    Ok(Value::int(-1))
}

/// `Array.prototype.lastIndexOf`
fn last_index_of(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if length == 0.0 {
        return Ok(Value::int(-1));
    }
    let mut at = length - 1.0;
    if args.list.len() > 1 {
        let from = vm.to_integer(args.get(1))?;
        at = if from < 0.0 {
            length + from
        } else {
            from.min(at)
        };
    }
    while at >= 0.0 {
        if let Some(value) = vm.existing(object, at)?
            && Vm::strict_equals(value, args.get(0))
        {
            return Ok(at.into());
        }
        at -= 1.0;
    }
    Ok(Value::int(-1))
}

/// Joins the elements of an array. An array that is being joined already is
/// left out.
fn join_with(
    vm: &Vm,
    object: Obj,
    separator: Value,
    show: impl Fn(Value, &mut Builder) -> Result<()>,
) -> Result {
    if vm.state.joining.borrow().contains(&object) {
        return Ok(vm.text(""));
    }
    vm.check_stack()?;
    let length = vm.length_of(object)?;
    let separator = if separator.is_undefined() {
        Some(vm.letter(u16::from(b',')))
    } else {
        Some(vm.to_str(separator)?)
    };
    vm.state.joining.borrow_mut().push(object);
    let join = || -> Result {
        let mut text = Builder::with_capacity(16);
        let mut at = 0.0;
        while at < length {
            if at > 0.0
                && let Some(separator) = separator
            {
                text.push_chars(separator.chars());
            }
            let value = vm.at(object, at)?;
            if !value.is_nullish() {
                show(value, &mut text)?;
            }
            if text.len() > (1 << 29) {
                return Err(vm.fail(ErrorKind::Range, "Invalid string length"));
            }
            at += 1.0;
        }
        Ok(text.build(&vm.heap).into())
    };
    let result = join();
    vm.state.joining.borrow_mut().pop();
    result
}

/// `Array.prototype.join`
fn join(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    join_with(vm, object, args.get(0), |value, text| {
        match value.as_int() {
            Some(int) => text.push_chars(Chars::Latin1(digits(int, &mut [0; 11]))),
            None => text.push_chars(vm.to_str(value)?.chars()),
        }
        Ok(())
    })
}

/// `Array.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    let method = vm.get(object, vm.key("join"))?;
    if method
        .as_object()
        .is_some_and(|method| method.is_callable())
    {
        return vm.call(method, object.into(), &[]);
    }
    super::object::to_string(vm, args)
}

/// `Array.prototype.toLocaleString`
fn to_locale_string(vm: &Vm, args: &Args) -> Result {
    let object = vm.to_object(args.this)?;
    let key = vm.key("toLocaleString");
    let list = [args.get(0), args.get(1)];
    join_with(vm, object, Value::UNDEFINED, |value, text| {
        let method = vm.get_value(value, key)?;
        let shown = vm.to_str(vm.call(method, value, &list)?)?;
        text.push_chars(shown.chars());
        Ok(())
    })
}

/// `Array.prototype.pop`
fn pop(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if vm.is_simple_end(object, length)
        && let Some(value) = object.dense().last().copied()
    {
        object.truncate_dense(length as usize - 1);
        let data = unsafe { object.data_unchecked::<ArrayData>() };
        data.length.set(length as u32 - 1);
        return Ok(value);
    }
    if length == 0.0 {
        vm.set_length(object, 0.0)?;
        return Ok(Value::UNDEFINED);
    }
    let key = vm.index_key(length - 1.0);
    let value = vm.get(object, key)?;
    vm.delete_or_fail(object, key)?;
    vm.set_length(object, length - 1.0)?;
    Ok(value)
}

impl Vm {
    /// Reports whether elements can be added to and taken from the end of an
    /// array without looking further.
    fn is_simple_end(&self, object: Obj, length: f64) -> bool {
        object.kind() == Kind::Array
            && object.dense().len() as f64 == length
            && !object.is_sparse()
            && unsafe { object.data_unchecked::<ArrayData>() }
                .is_writable
                .get()
            && object.is_extensible()
            && !object.is_prototype()
            && object.dense_attributes() == Attributes::ALL
            && object.dense().last().is_none_or(|last| !last.is_empty())
    }

    /// Reports whether the prototypes of arrays have elements, so that adding
    /// one could call a setter.
    fn protos_have_elements(&self, object: Obj) -> bool {
        let mut next = object.proto();
        while let Some(proto) = next {
            if proto.has_elements() || proto.kind() >= Kind::Arguments {
                return true;
            }
            next = proto.proto();
        }
        false
    }
}

/// `Array.prototype.push`
fn push(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let after = length + args.list.len() as f64;
    if after < f64::from(1 << 30)
        && vm.is_simple_end(object, length)
        && !vm.protos_have_elements(object)
    {
        for value in args.list {
            vm.push(object, *value);
        }
        return Ok(after.into());
    }
    if after > LONGEST {
        let message = "Pushing elements past the maximum length of an array";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    for (at, value) in args.list.iter().enumerate() {
        let key = vm.index_key(length + at as f64);
        vm.set_value(object.into(), key, *value, true)?;
    }
    vm.set_length(object, after)?;
    Ok(after.into())
}

/// Combines all elements from the start or the end.
fn fold(vm: &Vm, args: &Args, backwards: bool) -> Result {
    let (object, length) = vm.this_list(args)?;
    let function = vm.to_function(args.get(0))?;
    let mut total = args.list.get(1).copied();
    let mut done = 0.0;
    while done < length {
        let at = if backwards { length - 1.0 - done } else { done };
        done += 1.0;
        let Some(value) = vm.existing(object, at)? else {
            continue;
        };
        total = Some(match total {
            None => value,
            Some(total) => {
                let list = [total, value, at.into(), object.into()];
                vm.call(function, Value::UNDEFINED, &list)?
            }
        });
    }
    total.ok_or_else(|| {
        let message = "Reduce of empty array with no initial value";
        vm.fail(ErrorKind::Type, message)
    })
}

/// `Array.prototype.reduce`
fn reduce(vm: &Vm, args: &Args) -> Result {
    fold(vm, args, false)
}

/// `Array.prototype.reduceRight`
fn reduce_right(vm: &Vm, args: &Args) -> Result {
    fold(vm, args, true)
}

/// `Array.prototype.reverse`
fn reverse(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if vm.is_simple(object) {
        unsafe { object.dense_mut() }.reverse();
        return Ok(object.into());
    }
    let mut low = 0.0;
    while low < (length / 2.0).floor() {
        let high = length - 1.0 - low;
        let (low_key, high_key) = (vm.index_key(low), vm.index_key(high));
        let first = vm.existing(object, low)?;
        let last = vm.existing(object, high)?;
        match last {
            Some(last) => vm.set_value(object.into(), low_key, last, true)?,
            None if first.is_some() => vm.delete_or_fail(object, low_key)?,
            None => {}
        }
        match first {
            Some(first) => vm.set_value(object.into(), high_key, first, true)?,
            None if last.is_some() => vm.delete_or_fail(object, high_key)?,
            None => {}
        }
        low += 1.0;
    }
    Ok(object.into())
}

/// `Array.prototype.shift`
fn shift(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if length == 0.0 {
        vm.set_length(object, 0.0)?;
        return Ok(Value::UNDEFINED);
    }
    if vm.is_simple(object) {
        let first = object.dense()[0];
        object.splice_dense(vm, 0, 1, &[]);
        let data = unsafe { object.data_unchecked::<ArrayData>() };
        data.length.set(length as u32 - 1);
        return Ok(first);
    }
    let first = vm.at(object, 0.0)?;
    let mut at = 1.0;
    while at < length {
        move_element(vm, object, at, at - 1.0)?;
        at += 1.0;
    }
    vm.delete_or_fail(object, vm.index_key(length - 1.0))?;
    vm.set_length(object, length - 1.0)?;
    Ok(first)
}

/// `Array.prototype.unshift`
fn unshift(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let count = args.list.len() as f64;
    if vm.is_simple(object) && !vm.protos_have_elements(object) {
        object.splice_dense(vm, 0, 0, args.list);
        let data = unsafe { object.data_unchecked::<ArrayData>() };
        data.length.set((length + count) as u32);
        return Ok((length + count).into());
    }
    if count > 0.0 {
        if length + count > LONGEST {
            return Err(vm.fail(ErrorKind::Type, "The array is too long"));
        }
        let mut at = length;
        while at > 0.0 {
            at -= 1.0;
            move_element(vm, object, at, at + count)?;
        }
        for (at, value) in args.list.iter().enumerate() {
            vm.set_value(object.into(), Key::index(at as u32), *value, true)?;
        }
    }
    vm.set_length(object, length + count)?;
    Ok((length + count).into())
}

/// `Array.prototype.slice`
fn slice(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let start = vm.relative(args.get(0), length, 0.0)?;
    let end = vm.relative(args.get(1), length, length)?;
    let count = (end - start).max(0.0);
    let result = vm.species_array(object, count)?;
    if vm.is_simple(object)
        && result.kind() == Kind::Array
        && !result.has_elements()
        && end as usize <= object.dense().len()
        && count > 0.0
    {
        let part = object.dense()[start as usize..end as usize].to_vec();
        result.splice_dense(vm, 0, 0, &part);
        return Ok(result.into());
    }
    let mut at = 0.0;
    while at < count {
        if let Some(value) = vm.existing(object, start + at)? {
            vm.define_element(result, at, value)?;
        }
        at += 1.0;
    }
    vm.set_length(result, at)?;
    Ok(result.into())
}

/// Reads the range that `splice` replaces.
fn splice_range(vm: &Vm, args: &Args, length: f64) -> Result<(f64, f64)> {
    let start = vm.relative(args.get(0), length, 0.0)?;
    let removed = match args.list.len() {
        0 => 0.0,
        1 => length - start,
        _ => vm.to_integer(args.get(1))?.clamp(0.0, length - start),
    };
    Ok((start, removed))
}

/// `Array.prototype.splice`
fn splice(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let (start, removed) = splice_range(vm, args, length)?;
    let added = args.list.get(2..).unwrap_or_default();
    let after = length + added.len() as f64 - removed;
    if after > LONGEST {
        return Err(vm.fail(ErrorKind::Type, "The array is too long"));
    }
    let result = vm.species_array(object, removed)?;
    if vm.is_simple(object)
        && object.dense().len() as f64 == length
        && result.kind() == Kind::Array
        && !result.has_elements()
        && !vm.protos_have_elements(object)
    {
        let (from, count) = (start as usize, removed as usize);
        let part = object.dense()[from..from + count].to_vec();
        result.splice_dense(vm, 0, 0, &part);
        object.splice_dense(vm, from, count, added);
        let data = unsafe { object.data_unchecked::<ArrayData>() };
        data.length.set(after as u32);
        return Ok(result.into());
    }
    let mut at = 0.0;
    while at < removed {
        if let Some(value) = vm.existing(object, start + at)? {
            vm.define_element(result, at, value)?;
        }
        at += 1.0;
    }
    vm.set_length(result, removed)?;
    let count = added.len() as f64;
    if count < removed {
        let mut at = start;
        while at < length - removed {
            move_element(vm, object, at + removed, at + count)?;
            at += 1.0;
        }
        let mut at = length;
        while at > after {
            at -= 1.0;
            vm.delete_or_fail(object, vm.index_key(at))?;
        }
    } else if count > removed {
        let mut at = length - removed;
        while at > start {
            at -= 1.0;
            move_element(vm, object, at + removed, at + count)?;
        }
    }
    for (at, value) in added.iter().enumerate() {
        let key = vm.index_key(start + at as f64);
        vm.set_value(object.into(), key, *value, true)?;
    }
    vm.set_length(object, after)?;
    Ok(result.into())
}

/// Sorts values with a function that may fail. Equal ones keep their order.
pub(super) fn merge_sort(
    list: &mut List<'_, Value>,
    spare: &mut List<'_, Value>,
    compare: &mut impl FnMut(Value, Value) -> Result<Ordering>,
) -> Result<()> {
    const RUN: usize = 8;
    let count = list.len();
    for start in (0..count).step_by(RUN) {
        for at in start + 1..(start + RUN).min(count) {
            let value = list[at];
            let mut to = at;
            while to > start && compare(list[to - 1], value)? == Ordering::Greater {
                list[to] = list[to - 1];
                to -= 1;
            }
            list[to] = value;
        }
    }
    let mut width = RUN;
    while width < count {
        spare.clear();
        for start in (0..count).step_by(width * 2) {
            let middle = (start + width).min(count);
            let end = (start + width * 2).min(count);
            let (mut left, mut right) = (start, middle);
            if middle < end && compare(list[middle - 1], list[middle])? != Ordering::Greater {
                spare.extend_from_slice(&list[start..end]);
                continue;
            }
            while left < middle && right < end {
                if compare(list[left], list[right])? == Ordering::Greater {
                    spare.push(list[right]);
                    right += 1;
                } else {
                    spare.push(list[left]);
                    left += 1;
                }
            }
            spare.extend_from_slice(&list[left..middle]);
            spare.extend_from_slice(&list[right..end]);
        }
        std::mem::swap(&mut **list, &mut **spare);
        width *= 2;
    }
    Ok(())
}

/// Sorts values as `Array.prototype.sort` does.
fn sort_values(vm: &Vm, list: &mut List<'_, Value>, function: Value) -> Result<()> {
    let defined = list.iter().filter(|value| !value.is_undefined()).count();
    let missing = list.len() - defined;
    list.retain(|value| !value.is_undefined());
    if function.is_undefined() {
        if list.iter().all(|value| value.is_string()) {
            list.sort_by(|a, b| match (a.as_string(), b.as_string()) {
                (Some(a), Some(b)) => a.chars().compare(b.chars()),
                _ => Ordering::Equal,
            });
        } else {
            let mut pairs = List::new(&vm.heap);
            for value in list.iter() {
                pairs.push((Value::from(vm.to_str(*value)?), *value));
            }
            pairs.sort_by(|a, b| match (a.0.as_string(), b.0.as_string()) {
                (Some(a), Some(b)) => a.chars().compare(b.chars()),
                _ => Ordering::Equal,
            });
            list.clear();
            list.extend(pairs.iter().map(|(_, value)| *value));
        }
    } else {
        let mut spare = List::new(&vm.heap);
        merge_sort(list, &mut spare, &mut |a, b| {
            let order = vm.call(function, Value::UNDEFINED, &[a, b])?;
            let order = vm.to_number(order)?;
            Ok(order.partial_cmp(&0.0).unwrap_or(Ordering::Equal))
        })?;
    }
    list.extend(std::iter::repeat_n(Value::UNDEFINED, missing));
    Ok(())
}

/// Returns the function to sort with, which may be missing.
pub(super) fn order_function(vm: &Vm, value: Value) -> Result {
    if value.is_undefined() {
        return Ok(value);
    }
    if value.as_object().is_some_and(|value| value.is_callable()) {
        return Ok(value);
    }
    let message = "The comparison function must be either a function or undefined";
    Err(vm.fail(ErrorKind::Type, message))
}

/// `Array.prototype.sort`
fn sort(vm: &Vm, args: &Args) -> Result {
    let function = order_function(vm, args.get(0))?;
    let (object, length) = vm.this_list(args)?;
    if length < 2.0 && object.kind() != Kind::Array {
        return Ok(object.into());
    }
    let mut list = List::new(&vm.heap);
    let mut at = 0.0;
    while at < length {
        if let Some(value) = vm.existing(object, at)? {
            list.push(value);
        }
        at += 1.0;
    }
    sort_values(vm, &mut list, function)?;
    for (at, value) in list.iter().enumerate() {
        if !(object.kind() == Kind::Array && object.replace_dense(at as u32, *value)) {
            vm.set_value(object.into(), vm.index_key(at as f64), *value, true)?;
        }
    }
    let mut at = list.len() as f64;
    while at < length {
        vm.delete_or_fail(object, vm.index_key(at))?;
        at += 1.0;
    }
    Ok(object.into())
}

/// Returns all elements for a method that makes a changed copy.
fn copied<'v>(vm: &'v Vm, object: Obj, length: f64) -> Result<List<'v, Value>> {
    if length > f64::from(u32::MAX) {
        return Err(vm.fail(ErrorKind::Range, "Invalid array length"));
    }
    let mut list = List::new(&vm.heap);
    let mut at = 0.0;
    while at < length {
        list.push(vm.at(object, at)?);
        at += 1.0;
    }
    Ok(list)
}

/// `Array.prototype.toReversed`
fn to_reversed(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    if length > f64::from(u32::MAX) {
        return Err(vm.fail(ErrorKind::Range, "Invalid array length"));
    }
    let result = vm.new_array(&[]);
    let mut at = length;
    while at > 0.0 {
        at -= 1.0;
        vm.push(result, vm.at(object, at)?);
    }
    Ok(result.into())
}

/// `Array.prototype.toSorted`
fn to_sorted(vm: &Vm, args: &Args) -> Result {
    let function = order_function(vm, args.get(0))?;
    let (object, length) = vm.this_list(args)?;
    let mut list = copied(vm, object, length)?;
    sort_values(vm, &mut list, function)?;
    Ok(vm.new_array(&list).into())
}

/// `Array.prototype.toSpliced`
fn to_spliced(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let (start, removed) = splice_range(vm, args, length)?;
    let added = args.list.get(2..).unwrap_or_default();
    let after = length + added.len() as f64 - removed;
    if after > LONGEST {
        return Err(vm.fail(ErrorKind::Type, "The array is too long"));
    }
    if after > f64::from(u32::MAX) {
        return Err(vm.fail(ErrorKind::Range, "Invalid array length"));
    }
    let result = vm.new_array(&[]);
    let mut at = 0.0;
    while at < start {
        vm.push(result, vm.at(object, at)?);
        at += 1.0;
    }
    for value in added {
        vm.push(result, *value);
    }
    at += removed;
    while at < length {
        vm.push(result, vm.at(object, at)?);
        at += 1.0;
    }
    Ok(result.into())
}

/// `Array.prototype.with`
fn with(vm: &Vm, args: &Args) -> Result {
    let (object, length) = vm.this_list(args)?;
    let mut at = vm.to_integer(args.get(0))?;
    if at < 0.0 {
        at += length;
    }
    if at < 0.0 || at >= length {
        return Err(vm.fail(ErrorKind::Range, "Invalid index"));
    }
    let mut result = vm.new_array(&[]);
    if length > f64::from(u32::MAX) {
        result = vm.new_array_of(length)?;
    }
    let mut from = 0.0;
    while from < length {
        let value = if from == at {
            args.get(1)
        } else {
            vm.at(object, from)?
        };
        vm.push(result, value);
        from += 1.0;
    }
    Ok(result.into())
}

/// `[Symbol.unscopables]` names methods that `with` does not see.
fn unscopables(vm: &Vm) -> Obj {
    let object = Object::plain(vm, vm.bare_shape, 0);
    let names = [
        "at",
        "copyWithin",
        "entries",
        "fill",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "flat",
        "flatMap",
        "includes",
        "keys",
        "toReversed",
        "toSorted",
        "toSpliced",
        "values",
    ];
    for name in names {
        vm.put(object, vm.key(name), Value::TRUE, Attributes::ALL);
    }
    object
}

/// Adds the constructor and its methods.
pub(super) fn install(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::Array);
    let array = vm.add_constructor("Array", 1, construct, proto);
    vm.add_methods(
        array,
        &[("from", 1, from), ("isArray", 1, is_array), ("of", 0, of)],
    );
    vm.add_getter(array, keys.species, "[Symbol.species]", super::itself);
    vm.add_methods(
        proto,
        &[
            ("at", 1, at),
            ("concat", 1, concat),
            ("copyWithin", 2, copy_within),
            ("every", 1, every),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, find),
            ("findIndex", 1, find_index),
            ("findLast", 1, find_last),
            ("findLastIndex", 1, find_last_index),
            ("flat", 0, flat),
            ("flatMap", 1, flat_map),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("join", 1, join),
            ("lastIndexOf", 1, last_index_of),
            ("map", 1, map),
            ("pop", 0, pop),
            ("push", 1, push),
            ("reduce", 1, reduce),
            ("reduceRight", 1, reduce_right),
            ("reverse", 0, reverse),
            ("shift", 0, shift),
            ("slice", 2, slice),
            ("some", 1, some),
            ("sort", 1, sort),
            ("splice", 2, splice),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("toSpliced", 2, to_spliced),
            ("toString", 0, to_string),
            ("unshift", 1, unshift),
            ("with", 2, with),
        ],
    );
    let hidden = unscopables(vm);
    let fixed = Attributes::CONFIGURABLE;
    vm.put(proto, keys.unscopables, hidden.into(), fixed);
}
