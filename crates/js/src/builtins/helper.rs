//! `Iterator` with its helpers, and `Proxy`.

use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::Builder;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, ErrorKind, NativeFn, Proto, ProxyData, Vm};
use gc::{Marker, Trace};
use std::cell::{Cell, RefCell};

/// An iterator with its method `next`.
type Pair = (Value, Value);

/// What a helper does with the values of an iterator.
enum Work {
    /// `map` with the function.
    Map(Value),
    /// `filter` with the function.
    Filter(Value),
    /// `take` with the number still to take.
    Take(Cell<f64>),
    /// `drop` with the number still to drop.
    Drop(Cell<f64>),
    /// `flatMap` with the function and the current inner iterator.
    FlatMap(Value, Cell<Option<Pair>>),
    /// `chunks` and `windows`.
    Group(Group),
    /// `Iterator.concat` with the iterables, their methods and the position.
    Concat(Vec<Pair>, Cell<usize>, Cell<Option<Pair>>),
    /// `Iterator.zip` with the iterators, how it ends and the keys of results.
    Zip(Box<Zip>),
}

/// The data of `chunks` and `windows`.
struct Group {
    /// Number of values in an array.
    size: usize,
    /// Whether arrays overlap by all values but one.
    slides: bool,
    /// Whether the last array may have fewer values.
    allows_partial: bool,
    /// The values of the last window.
    values: RefCell<Vec<Value>>,
    /// Whether the iterator has ended.
    ended: Cell<bool>,
}

/// The data of `Iterator.zip` and `Iterator.zipKeyed`.
struct Zip {
    /// The iterators, or nothing for those that are finished.
    iterators: RefCell<Vec<Option<Pair>>>,
    /// What takes the place of missing values.
    padding: Vec<Value>,
    /// How it ends.
    mode: ZipMode,
    /// The names of the properties of results, or nothing for arrays.
    keys: Option<Vec<crate::symbol::Key>>,
}

/// When several iterators together end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ZipMode {
    /// With the first one.
    Shortest,
    /// With the last one.
    Longest,
    /// All must end at once.
    Strict,
}

/// How a helper stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// `next` was not called yet.
    Fresh,
    /// It waits.
    Paused,
    /// It runs.
    Running,
    /// It is finished.
    Done,
}

/// The data of a helper.
struct Helper {
    /// The iterator behind it.
    inner: Pair,
    /// What it does.
    work: Work,
    /// Number of values so far.
    count: Cell<f64>,
    /// How it stands.
    phase: Cell<Phase>,
}

unsafe impl Trace for Helper {
    fn trace(&self, marker: &mut Marker) {
        self.inner.trace(marker);
        match &self.work {
            Work::Map(function) | Work::Filter(function) => function.trace(marker),
            Work::Take(_) | Work::Drop(_) => {}
            Work::Group(group) => group.values.borrow().trace(marker),
            Work::FlatMap(function, current) => {
                function.trace(marker);
                current.trace(marker);
            }
            Work::Concat(list, _, current) => {
                list.trace(marker);
                current.trace(marker);
            }
            Work::Zip(zip) => {
                zip.iterators.borrow().trace(marker);
                zip.padding.trace(marker);
                zip.keys.trace(marker);
            }
        }
    }
}

impl Vm {
    /// Closes an iterator because something was thrown, which stays thrown.
    fn close_for<T>(&self, iterator: Value, result: Result<T>) -> Result<T> {
        if result.is_err() {
            self.close_iterator(iterator, true)?;
        }
        result
    }

    /// Returns an object and its method `next`.
    fn direct_iterator(&self, value: Value) -> Result<Pair> {
        let Some(object) = value.as_object() else {
            return Err(self.fail(ErrorKind::Type, "The iterator is not an object"));
        };
        Ok((value, self.get(object, self.state.keys.next)?))
    }

    /// Returns the iterator of a value, which may be one itself. Strings are
    /// refused unless allowed.
    fn flattenable(&self, value: Value, allows_strings: bool) -> Result<Pair> {
        if !value.is_object() && !(allows_strings && value.is_string()) {
            let message = format!("{} is not an object", self.show(value));
            return Err(self.fail(ErrorKind::Type, &message));
        }
        let iterator = match self.get_method(value, self.state.keys.iterator)? {
            Some(method) => self.call(method, value, &[])?,
            None => value,
        };
        self.direct_iterator(iterator)
    }

    /// Makes a helper.
    fn new_helper(&self, inner: Pair, work: Work) -> Value {
        let data = Helper {
            inner,
            work,
            count: Cell::new(0.0),
            phase: Cell::new(Phase::Fresh),
        };
        let shape = self.root_shape(Some(self.proto(Proto::IteratorHelper)));
        Object::with(self, Kind::Object, shape, data).into()
    }

    /// Returns the next value of a helper.
    fn advance_helper(&self, helper: &Helper) -> Result<Option<Value>> {
        let (iterator, next) = helper.inner;
        let call = |function: Value, value: Value| {
            let at = helper.count.get();
            helper.count.set(at + 1.0);
            let result = self.call(function, Value::UNDEFINED, &[value, at.into()]);
            self.close_for(iterator, result)
        };
        match &helper.work {
            Work::Map(function) => {
                let Some(value) = self.next_value(iterator, next)? else {
                    return Ok(None);
                };
                call(*function, value).map(Some)
            }
            Work::Filter(function) => {
                while let Some(value) = self.next_value(iterator, next)? {
                    if Self::to_bool(call(*function, value)?) {
                        return Ok(Some(value));
                    }
                }
                Ok(None)
            }
            Work::Take(left) => {
                if left.get() <= 0.0 {
                    self.close_iterator(iterator, false)?;
                    return Ok(None);
                }
                left.set(left.get() - 1.0);
                self.next_value(iterator, next)
            }
            Work::Drop(left) => {
                while left.get() > 0.0 {
                    left.set(left.get() - 1.0);
                    if !self.skip_value(iterator, next)? {
                        return Ok(None);
                    }
                }
                self.next_value(iterator, next)
            }
            Work::FlatMap(function, current) => loop {
                if let Some((inner, inner_next)) = current.get() {
                    let value = self.close_for(iterator, self.next_value(inner, inner_next))?;
                    if value.is_some() {
                        return Ok(value);
                    }
                    current.set(None);
                }
                let Some(value) = self.next_value(iterator, next)? else {
                    return Ok(None);
                };
                let mapped = call(*function, value)?;
                let inner = self.close_for(iterator, self.flattenable(mapped, false))?;
                current.set(Some(inner));
            },
            Work::Concat(list, at, current) => loop {
                if let Some((inner, inner_next)) = current.get() {
                    let value = self.next_value(inner, inner_next)?;
                    if value.is_some() {
                        return Ok(value);
                    }
                    current.set(None);
                }
                let Some((iterable, method)) = list.get(at.get()).copied() else {
                    return Ok(None);
                };
                at.set(at.get() + 1);
                let inner = self.call(method, iterable, &[])?;
                current.set(Some(self.direct_iterator(inner)?));
            },
            Work::Group(group) => self.advance_group(group, helper.inner),
            Work::Zip(zip) => self.advance_zip(zip),
        }
    }

    /// Steps an iterator without reading the value. Returns whether there was
    /// one.
    fn skip_value(&self, iterator: Value, next: Value) -> Result<bool> {
        let result = self.call(next, iterator, &[])?;
        let result = self.iterator_result(result)?;
        Ok(!Self::to_bool(self.get(result, self.state.keys.done)?))
    }

    /// Returns the next array of `chunks` or `windows`.
    fn advance_group(&self, group: &Group, (iterator, next): Pair) -> Result<Option<Value>> {
        if group.ended.get() {
            return Ok(None);
        }
        let is_first = group.values.borrow().is_empty();
        if group.slides && !is_first {
            group.values.borrow_mut().remove(0);
        } else {
            group.values.borrow_mut().clear();
        }
        while group.values.borrow().len() < group.size {
            if let Some(value) = self.next_value(iterator, next)? {
                group.values.borrow_mut().push(value);
                continue;
            }
            group.ended.set(true);
            let has_some = is_first || !group.slides;
            if !group.allows_partial || !has_some || group.values.borrow().is_empty() {
                return Ok(None);
            }
            break;
        }
        Ok(Some(self.new_array(&group.values.borrow()).into()))
    }

    /// Closes the iterators of a zip that are not finished, the last one first.
    /// Returns the first error unless something was thrown already.
    fn close_zip(&self, zip: &Zip, thrown: Result<()>) -> Result<()> {
        let open: Vec<Pair> = zip.iterators.borrow().iter().flatten().copied().collect();
        zip.iterators
            .borrow_mut()
            .iter_mut()
            .for_each(|one| *one = None);
        let kept = self.new_array(&[]);
        for (iterator, _) in &open {
            self.push(kept, *iterator);
        }
        let mut result = thrown;
        for (iterator, _) in open.iter().rev() {
            let quiet = result.is_err();
            let closed = self.close_iterator(*iterator, quiet);
            if !quiet {
                result = closed;
            }
        }
        std::hint::black_box(kept);
        result
    }

    /// Returns the next result of a zip.
    fn advance_zip(&self, zip: &Zip) -> Result<Option<Value>> {
        let count = zip.iterators.borrow().len();
        if count == 0 {
            return Ok(None);
        }
        let values = self.new_array(&[]);
        for at in 0..count {
            let current = zip.iterators.borrow()[at];
            let Some((iterator, next)) = current else {
                self.push(values, zip.padding[at]);
                continue;
            };
            let value = match self.next_value(iterator, next) {
                Ok(value) => value,
                Err(thrown) => {
                    zip.iterators.borrow_mut()[at] = None;
                    self.close_zip(zip, Err(thrown))?;
                    return Err(thrown);
                }
            };
            if let Some(value) = value {
                self.push(values, value);
                continue;
            }
            zip.iterators.borrow_mut()[at] = None;
            match zip.mode {
                ZipMode::Shortest => {
                    self.close_zip(zip, Ok(()))?;
                    return Ok(None);
                }
                ZipMode::Strict => {
                    if at > 0 {
                        return self.fail_zip(zip);
                    }
                    return self.finish_strict(zip, count);
                }
                ZipMode::Longest => {
                    if zip.iterators.borrow().iter().all(Option::is_none) {
                        return Ok(None);
                    }
                    self.push(values, zip.padding[at]);
                }
            }
        }
        let Some(keys) = &zip.keys else {
            return Ok(Some(values.into()));
        };
        let object = Object::plain(self, self.bare_shape, 4);
        for (key, value) in keys.iter().zip(values.dense()) {
            self.put(object, *key, *value, Attributes::ALL);
        }
        Ok(Some(object.into()))
    }

    /// Fails because iterators that must end together did not.
    fn fail_zip(&self, zip: &Zip) -> Result<Option<Value>> {
        let message = "The iterators have different lengths";
        let thrown = self.fail(ErrorKind::Type, message);
        self.close_zip(zip, Err(thrown))?;
        Err(thrown)
    }

    /// Checks that all other iterators end like the first one did.
    fn finish_strict(&self, zip: &Zip, count: usize) -> Result<Option<Value>> {
        for at in 1..count {
            let current = zip.iterators.borrow()[at];
            let Some((iterator, next)) = current else {
                continue;
            };
            let step = || -> Result<bool> {
                let result = self.call(next, iterator, &[])?;
                let result = self.iterator_result(result)?;
                Ok(Self::to_bool(self.get(result, self.state.keys.done)?))
            };
            match step() {
                Err(thrown) => {
                    zip.iterators.borrow_mut()[at] = None;
                    self.close_zip(zip, Err(thrown))?;
                    return Err(thrown);
                }
                Ok(true) => zip.iterators.borrow_mut()[at] = None,
                Ok(false) => return self.fail_zip(zip),
            }
        }
        Ok(None)
    }
}

/// Returns the helper a method was called on.
fn this_helper(vm: &Vm, args: &Args, method: &str) -> Result<Obj> {
    args.this
        .as_object()
        .filter(|object| object.data::<Helper>().is_some())
        .ok_or_else(|| vm.fail_receiver("Iterator Helper", method))
}

/// `next` of helpers.
fn helper_next(vm: &Vm, args: &Args) -> Result {
    let object = this_helper(vm, args, "next")?;
    let helper = unsafe { object.data_unchecked::<Helper>() };
    match helper.phase.get() {
        Phase::Running => {
            return Err(vm.fail(ErrorKind::Type, "Generator is already running"));
        }
        Phase::Done => return Ok(vm.new_iterator_result(Value::UNDEFINED, true).into()),
        _ => {}
    }
    helper.phase.set(Phase::Running);
    let value = vm.advance_helper(helper);
    helper.phase.set(match value {
        Ok(Some(_)) => Phase::Paused,
        _ => Phase::Done,
    });
    let value = value?;
    let is_done = value.is_none();
    Ok(vm
        .new_iterator_result(value.unwrap_or(Value::UNDEFINED), is_done)
        .into())
}

/// `return` of helpers.
fn helper_return(vm: &Vm, args: &Args) -> Result {
    let object = this_helper(vm, args, "return")?;
    let helper = unsafe { object.data_unchecked::<Helper>() };
    let phase = helper.phase.get();
    if phase == Phase::Running {
        return Err(vm.fail(ErrorKind::Type, "Generator is already running"));
    }
    if phase != Phase::Done {
        helper.phase.set(if phase == Phase::Fresh {
            Phase::Done
        } else {
            Phase::Running
        });
        let mut result = Ok(());
        match &helper.work {
            Work::Concat(_, _, current) => {
                if let Some((inner, _)) = current.get() {
                    result = vm.close_iterator(inner, false);
                }
            }
            Work::Zip(zip) => result = vm.close_zip(zip, Ok(())),
            Work::FlatMap(_, current) if current.get().is_some() => {
                if let Some((inner, _)) = current.get() {
                    result = vm.close_iterator(inner, false);
                }
                let quiet = result.is_err();
                let closed = vm.close_iterator(helper.inner.0, quiet);
                if !quiet {
                    result = closed;
                }
            }
            _ => result = vm.close_iterator(helper.inner.0, false),
        }
        helper.phase.set(Phase::Done);
        result?;
    }
    Ok(vm.new_iterator_result(Value::UNDEFINED, true).into())
}

/// Returns the iterator a method was called on, which must be an object.
fn this_iterator(vm: &Vm, args: &Args, method: &str) -> Result {
    if args.this.is_object() {
        return Ok(args.this);
    }
    Err(vm.fail_receiver("Iterator", method))
}

/// Makes a helper that calls a function.
fn with_function(vm: &Vm, args: &Args, work: fn(Value) -> Work) -> Result {
    let iterator = this_iterator(vm, args, "helper")?;
    let function = vm.close_for(iterator, vm.to_function(args.get(0)))?;
    let inner = vm.direct_iterator(iterator)?;
    Ok(vm.new_helper(inner, work(function)))
}

/// `Iterator.prototype.map`
fn map(vm: &Vm, args: &Args) -> Result {
    with_function(vm, args, Work::Map)
}

/// `Iterator.prototype.filter`
fn filter(vm: &Vm, args: &Args) -> Result {
    with_function(vm, args, Work::Filter)
}

/// `Iterator.prototype.flatMap`
fn flat_map(vm: &Vm, args: &Args) -> Result {
    with_function(vm, args, |function| {
        Work::FlatMap(function, Cell::new(None))
    })
}

/// Makes a helper that takes a number.
fn with_limit(vm: &Vm, args: &Args, work: fn(Cell<f64>) -> Work) -> Result {
    let iterator = this_iterator(vm, args, "helper")?;
    let limit = || -> Result<f64> {
        let number = vm.to_number(args.get(0))?;
        let limit = number.trunc();
        let is_large = limit.is_finite() && limit > MAX_SAFE;
        if limit.is_nan() || limit < 0.0 || is_large {
            let message = format!("{} is not a valid limit", vm.show(args.get(0)));
            return Err(vm.fail(ErrorKind::Range, &message));
        }
        Ok(limit)
    };
    let limit = vm.close_for(iterator, limit())?;
    let inner = vm.direct_iterator(iterator)?;
    Ok(vm.new_helper(inner, work(Cell::new(limit))))
}

/// `Iterator.prototype.take`
fn take(vm: &Vm, args: &Args) -> Result {
    with_limit(vm, args, Work::Take)
}

/// `Iterator.prototype.drop`
fn drop_(vm: &Vm, args: &Args) -> Result {
    with_limit(vm, args, Work::Drop)
}

/// The largest integer that no other integer is rounded to.
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

/// Makes the helper of `chunks` or `windows`.
fn grouped(vm: &Vm, args: &Args, slides: bool) -> Result {
    let iterator = this_iterator(vm, args, "helper")?;
    let read = || -> Result<(usize, bool)> {
        let size = args.get(0).as_number().unwrap_or(f64::NAN);
        if size.fract() != 0.0 {
            return Err(vm.fail(ErrorKind::Type, "The size is not an integer"));
        }
        if !(1.0..=f64::from(u32::MAX)).contains(&size) {
            return Err(vm.fail(ErrorKind::Range, "The size is out of range"));
        }
        let undersized = args.get(1);
        let is = |text| undersized.as_string().is_some_and(|name| name.is(text));
        if !slides || is("allow-partial") {
            return Ok((size as usize, true));
        }
        if undersized.is_undefined() || is("only-full") {
            return Ok((size as usize, false));
        }
        let message = format!("{} is not a way to end", vm.show(undersized));
        Err(vm.fail(ErrorKind::Type, &message))
    };
    let (size, allows_partial) = vm.close_for(iterator, read())?;
    let group = Group {
        size,
        slides,
        allows_partial,
        values: RefCell::default(),
        ended: Cell::new(false),
    };
    let inner = vm.direct_iterator(iterator)?;
    Ok(vm.new_helper(inner, Work::Group(group)))
}

/// `Iterator.prototype.chunks`
fn chunks(vm: &Vm, args: &Args) -> Result {
    grouped(vm, args, false)
}

/// `Iterator.prototype.windows`
fn windows(vm: &Vm, args: &Args) -> Result {
    grouped(vm, args, true)
}

/// `Iterator.prototype.includes`
fn includes(vm: &Vm, args: &Args) -> Result {
    let iterator = this_iterator(vm, args, "includes")?;
    let read = || -> Result<f64> {
        let skip = args.get(1);
        if skip.is_undefined() {
            return Ok(0.0);
        }
        let skip = skip.as_number().unwrap_or(f64::NAN);
        if skip.is_nan() || skip.is_finite() && skip.fract() != 0.0 {
            let message = "The number of skipped elements is not an integer";
            return Err(vm.fail(ErrorKind::Type, message));
        }
        if skip < 0.0 || skip.is_finite() && skip > MAX_SAFE {
            let message = "The number of skipped elements is out of range";
            return Err(vm.fail(ErrorKind::Range, message));
        }
        Ok(skip)
    };
    let mut skip = vm.close_for(iterator, read())?;
    let (iterator, next) = vm.direct_iterator(iterator)?;
    while let Some(value) = vm.next_value(iterator, next)? {
        if skip > 0.0 {
            skip -= 1.0;
        } else if Vm::same_value_zero(value, args.get(0)) {
            vm.close_iterator(iterator, false)?;
            return Ok(true.into());
        }
    }
    Ok(false.into())
}

/// `Iterator.prototype.join`
fn join(vm: &Vm, args: &Args) -> Result {
    let iterator = this_iterator(vm, args, "join")?;
    let separator = if args.get(0).is_undefined() {
        vm.to_str(vm.text(","))?
    } else {
        vm.close_for(iterator, vm.to_str(args.get(0)))?
    };
    let (iterator, next) = vm.direct_iterator(iterator)?;
    let mut text = Builder::with_capacity(16);
    let mut is_first = true;
    while let Some(value) = vm.next_value(iterator, next)? {
        if !std::mem::take(&mut is_first) {
            text.push_chars(separator.chars());
        }
        if !value.is_nullish() {
            text.push_chars(vm.close_for(iterator, vm.to_str(value))?.chars());
        }
    }
    Ok(text.build(&vm.heap).into())
}

/// Calls a function with each value until `visit` returns `true`.
fn each(
    vm: &Vm,
    args: &Args,
    method: &str,
    mut visit: impl FnMut(Value, Value) -> bool,
) -> Result<()> {
    let iterator = this_iterator(vm, args, method)?;
    let function = vm.close_for(iterator, vm.to_function(args.get(0)))?;
    let (iterator, next) = vm.direct_iterator(iterator)?;
    let mut at = 0.0;
    while let Some(value) = vm.next_value(iterator, next)? {
        let result = vm.call(function, Value::UNDEFINED, &[value, Value::number(at)]);
        if visit(value, vm.close_for(iterator, result)?) {
            return vm.close_iterator(iterator, false);
        }
        at += 1.0;
    }
    Ok(())
}

/// `Iterator.prototype.every`
fn every(vm: &Vm, args: &Args) -> Result {
    let mut all = true;
    each(vm, args, "every", |_, result| {
        all = Vm::to_bool(result);
        !all
    })?;
    Ok(all.into())
}

/// `Iterator.prototype.some`
fn some(vm: &Vm, args: &Args) -> Result {
    let mut any = false;
    each(vm, args, "some", |_, result| {
        any = Vm::to_bool(result);
        any
    })?;
    Ok(any.into())
}

/// `Iterator.prototype.find`
fn find(vm: &Vm, args: &Args) -> Result {
    let mut found = Value::UNDEFINED;
    each(vm, args, "find", |value, result| {
        let is_found = Vm::to_bool(result);
        if is_found {
            found = value;
        }
        is_found
    })?;
    Ok(found)
}

/// `Iterator.prototype.forEach`
fn for_each(vm: &Vm, args: &Args) -> Result {
    each(vm, args, "forEach", |_, _| false)?;
    Ok(Value::UNDEFINED)
}

/// `Iterator.prototype.reduce`
fn reduce(vm: &Vm, args: &Args) -> Result {
    let iterator = this_iterator(vm, args, "reduce")?;
    let function = vm.close_for(iterator, vm.to_function(args.get(0)))?;
    let (iterator, next) = vm.direct_iterator(iterator)?;
    let mut total = args.list.get(1).copied();
    let mut at = 0.0;
    while let Some(value) = vm.next_value(iterator, next)? {
        total = Some(match total {
            None => value,
            Some(total) => {
                let list = [total, value, Value::number(at)];
                let result = vm.call(function, Value::UNDEFINED, &list);
                vm.close_for(iterator, result)?
            }
        });
        at += 1.0;
    }
    total.ok_or_else(|| {
        let message = "Reduce of a done iterator with no initial value";
        vm.fail(ErrorKind::Type, message)
    })
}

/// `Iterator.prototype.toArray`
fn to_array(vm: &Vm, args: &Args) -> Result {
    let iterator = this_iterator(vm, args, "toArray")?;
    let (iterator, next) = vm.direct_iterator(iterator)?;
    let array = vm.new_array(&[]);
    while let Some(value) = vm.next_value(iterator, next)? {
        vm.push(array, value);
    }
    Ok(array.into())
}

/// `Iterator.prototype[Symbol.dispose]`
fn dispose(vm: &Vm, args: &Args) -> Result {
    let method = vm.get_method(args.this, vm.state.keys.return_)?;
    if let Some(method) = method {
        vm.call(method, args.this, &[])?;
    }
    Ok(Value::UNDEFINED)
}

/// `AsyncIterator.prototype[Symbol.asyncDispose]`
fn dispose_async(vm: &Vm, args: &Args) -> Result {
    let promise = vm.new_promise();
    let close = || -> Result<Option<Value>> {
        let Some(method) = vm.get_method(args.this, vm.state.keys.return_)? else {
            return Ok(None);
        };
        vm.call(method, args.this, &[]).map(Some)
    };
    match close() {
        Err(_) => {
            let error = vm.take_exception();
            vm.reject_promise(promise, error);
        }
        Ok(None) => vm.resolve_promise(promise, Value::UNDEFINED),
        Ok(Some(result)) => match vm.promise_of(result) {
            Err(_) => {
                let error = vm.take_exception();
                vm.reject_promise(promise, error);
            }
            Ok(inner) => {
                let forget = |_: &Vm, _: &Args| Ok(Value::UNDEFINED);
                let forget = vm.new_native(vm.key(""), 1, forget, Vec::new());
                let next = vm.own_capability();
                vm.add_reaction(
                    inner,
                    super::promise::Reaction::Call {
                        fulfilled: forget.into(),
                        rejected: Value::UNDEFINED,
                        next: Some(next),
                    },
                );
                return Ok(next.promise);
            }
        },
    }
    Ok(promise.into())
}

/// `new Iterator()`, which only classes that extend it can call.
fn construct(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() || args.new_target == args.callee.into() {
        let message = "Abstract class Iterator not directly constructable";
        return Err(vm.fail(ErrorKind::Type, message));
    }
    vm.new_instance(args.new_target, Proto::Iterator)
        .map(Value::from)
}

/// The data of what `Iterator.from` makes of other iterators.
struct Wrapped(Pair);

unsafe impl Trace for Wrapped {
    fn trace(&self, marker: &mut Marker) {
        self.0.trace(marker);
    }
}

/// `Iterator.from`
fn from(vm: &Vm, args: &Args) -> Result {
    let inner = vm.flattenable(args.get(0), true)?;
    let class = vm.realm().iterator_class.get();
    if vm.instance_of(inner.0, class)? {
        return Ok(inner.0);
    }
    let shape = vm.root_shape(Some(vm.proto(Proto::WrapForValidIterator)));
    Ok(Object::with(vm, Kind::Object, shape, Wrapped(inner)).into())
}

/// Returns the iterator behind a wrapped one.
fn unwrapped(vm: &Vm, args: &Args) -> Result<Pair> {
    let object = args.this.as_object();
    let pair = object
        .as_ref()
        .and_then(|object| object.data::<Wrapped>())
        .map(|wrapped| wrapped.0);
    pair.ok_or_else(|| vm.fail_receiver("%WrapForValidIteratorPrototype%", "next"))
}

/// `next` of what `Iterator.from` returns.
fn wrapped_next(vm: &Vm, args: &Args) -> Result {
    let (iterator, next) = unwrapped(vm, args)?;
    vm.call(next, iterator, &[])
}

/// `return` of what `Iterator.from` returns.
fn wrapped_return(vm: &Vm, args: &Args) -> Result {
    let (iterator, _) = unwrapped(vm, args)?;
    match vm.get_method(iterator, vm.state.keys.return_)? {
        Some(method) => vm.call(method, iterator, &[]),
        None => Ok(vm.new_iterator_result(Value::UNDEFINED, true).into()),
    }
}

/// `Iterator.concat`
fn concat(vm: &Vm, args: &Args) -> Result {
    let holder = vm.new_array(&[]);
    let mut list = Vec::with_capacity(args.list.len());
    for item in args.list {
        if !item.is_object() {
            let message = format!("{} is not an object", vm.show(*item));
            return Err(vm.fail(ErrorKind::Type, &message));
        }
        let Some(method) = vm.get_method(*item, vm.state.keys.iterator)? else {
            let message = format!("{} is not iterable", vm.show(*item));
            return Err(vm.fail(ErrorKind::Type, &message));
        };
        vm.push(holder, method);
        list.push((*item, method));
    }
    let work = Work::Concat(list, Cell::new(0), Cell::new(None));
    let helper = vm.new_helper((Value::UNDEFINED, Value::UNDEFINED), work);
    std::hint::black_box(holder);
    Ok(helper)
}

/// Reads the options of `zip`: how it ends and the padding.
fn zip_options(vm: &Vm, options: Value) -> Result<(ZipMode, Value)> {
    let Some(object) = options.as_object() else {
        if options.is_undefined() {
            return Ok((ZipMode::Shortest, Value::UNDEFINED));
        }
        return Err(vm.fail(ErrorKind::Type, "The options are not an object"));
    };
    let mode = vm.get(object, vm.key("mode"))?;
    let is = |text: &str| mode.as_string().is_some_and(|mode| mode.is(text));
    let mode = if mode.is_undefined() || is("shortest") {
        ZipMode::Shortest
    } else if is("longest") {
        ZipMode::Longest
    } else if is("strict") {
        ZipMode::Strict
    } else {
        return Err(vm.fail(ErrorKind::Type, "The mode is not valid"));
    };
    let mut padding = Value::UNDEFINED;
    if mode == ZipMode::Longest {
        padding = vm.get(object, vm.key("padding"))?;
        if !padding.is_undefined() && !padding.is_object() {
            return Err(vm.fail(ErrorKind::Type, "The padding is not an object"));
        }
    }
    Ok((mode, padding))
}

/// Closes iterators because something was thrown, the last one first.
fn close_all(vm: &Vm, iterators: &[Value]) -> Result<()> {
    for iterator in iterators.iter().rev() {
        vm.close_iterator(*iterator, true)?;
    }
    Ok(())
}

/// Makes the helper of a zip out of iterators, given as pairs in a list.
fn new_zip(
    vm: &Vm,
    pairs: &gc::List<'_, Value>,
    padding: Vec<Value>,
    mode: ZipMode,
    keys: Option<Vec<crate::symbol::Key>>,
) -> Value {
    let iterators = pairs
        .chunks(2)
        .map(|pair| Some((pair[0], pair[1])))
        .collect();
    let zip = Zip {
        iterators: RefCell::new(iterators),
        padding,
        mode,
        keys,
    };
    let inner = (Value::UNDEFINED, Value::UNDEFINED);
    vm.new_helper(inner, Work::Zip(Box::new(zip)))
}

/// `Iterator.zip`
fn zip(vm: &Vm, args: &Args) -> Result {
    if !args.get(0).is_object() {
        return Err(vm.fail(ErrorKind::Type, "The iterables are not an object"));
    }
    let (mode, padding) = zip_options(vm, args.get(1))?;
    let mut pairs = gc::List::new(&vm.heap);
    let (outer, outer_next) = vm.get_iterator(args.get(0))?;
    let opened =
        |pairs: &gc::List<'_, Value>| -> Vec<Value> { pairs.iter().step_by(2).copied().collect() };
    loop {
        let item = match vm.next_value(outer, outer_next) {
            Ok(Some(item)) => item,
            Ok(None) => break,
            Err(thrown) => {
                close_all(vm, &opened(&pairs))?;
                return Err(thrown);
            }
        };
        match vm.flattenable(item, false) {
            Ok((iterator, next)) => pairs.extend([iterator, next]),
            Err(thrown) => {
                let mut all = vec![outer];
                all.extend(opened(&pairs));
                close_all(vm, &all)?;
                return Err(thrown);
            }
        }
    }
    let count = pairs.len() / 2;
    let mut fill = gc::List::new(&vm.heap);
    if !padding.is_undefined() {
        let mut read = || -> Result<()> {
            let (iterator, next) = vm.get_iterator(padding)?;
            let mut is_open = true;
            for _ in 0..count {
                let mut value = Value::UNDEFINED;
                if is_open {
                    match vm.next_value(iterator, next)? {
                        Some(next) => value = next,
                        None => is_open = false,
                    }
                }
                fill.push(value);
            }
            if is_open {
                vm.close_iterator(iterator, false)?;
            }
            Ok(())
        };
        if let Err(thrown) = read() {
            close_all(vm, &opened(&pairs))?;
            return Err(thrown);
        }
    }
    let mut padding = fill.to_vec();
    padding.resize(count, Value::UNDEFINED);
    Ok(new_zip(vm, &pairs, padding, mode, None))
}

/// `Iterator.zipKeyed`
fn zip_keyed(vm: &Vm, args: &Args) -> Result {
    let Some(object) = args.get(0).as_object() else {
        return Err(vm.fail(ErrorKind::Type, "The iterables are not an object"));
    };
    let (mode, padding) = zip_options(vm, args.get(1))?;
    let mut pairs = gc::List::new(&vm.heap);
    let mut keys = Vec::new();
    let mut read = || -> Result<()> {
        for key in vm.own_keys(object)?.iter() {
            let own = vm.own_property(object, *key)?;
            if !own.is_some_and(|own| own.attributes.is_enumerable()) {
                continue;
            }
            let value = vm.get(object, *key)?;
            if value.is_undefined() {
                continue;
            }
            let (iterator, next) = vm.flattenable(value, false)?;
            keys.push(*key);
            pairs.extend([iterator, next]);
        }
        Ok(())
    };
    let result = read();
    let opened: Vec<Value> = pairs.iter().step_by(2).copied().collect();
    if let Err(thrown) = result {
        close_all(vm, &opened)?;
        return Err(thrown);
    }
    let mut fill = gc::List::new(&vm.heap);
    for key in &keys {
        let value = match padding.as_object() {
            None => Ok(Value::UNDEFINED),
            Some(padding) => vm.get(padding, *key),
        };
        match value {
            Ok(value) => fill.push(value),
            Err(thrown) => {
                close_all(vm, &opened)?;
                return Err(thrown);
            }
        }
    }
    Ok(new_zip(vm, &pairs, fill.to_vec(), mode, Some(keys)))
}

/// Reads a property of `Iterator.prototype` that behaves as if it were a
/// value.
fn read_tag(vm: &Vm, _: &Args) -> Result {
    Ok(vm.text("Iterator"))
}

/// Reads `Iterator.prototype.constructor`.
fn read_constructor(vm: &Vm, _: &Args) -> Result {
    Ok(vm.realm().iterator_class.get())
}

/// Sets a property that `Iterator.prototype` protects from being overwritten by
/// accident.
fn write_protected(vm: &Vm, args: &Args, key: crate::symbol::Key) -> Result {
    let Some(this) = args.this.as_object() else {
        return Err(vm.fail(ErrorKind::Type, "The receiver is not an object"));
    };
    vm.set_beside_proto(this, Proto::Iterator, key, args.get(0))
}

/// Sets `Iterator.prototype[Symbol.toStringTag]`.
fn write_tag(vm: &Vm, args: &Args) -> Result {
    write_protected(vm, args, vm.state.keys.to_string_tag)
}

/// Sets `Iterator.prototype.constructor`.
fn write_constructor(vm: &Vm, args: &Args) -> Result {
    write_protected(vm, args, vm.state.keys.constructor)
}

/// `new Proxy()`
fn proxy(vm: &Vm, args: &Args) -> Result {
    if args.new_target.is_undefined() {
        return Err(vm.fail_new("Proxy"));
    }
    make_proxy(vm, args).map(Value::from)
}

/// Makes a proxy of arguments.
fn make_proxy(vm: &Vm, args: &Args) -> Result<Obj> {
    let (Some(target), Some(handler)) = (args.get(0).as_object(), args.get(1).as_object()) else {
        let message = "Cannot create proxy with a non-object as target or handler";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    Ok(vm.new_proxy(target, handler))
}

/// Makes a proxy useless.
fn revoke(_: &Vm, args: &Args) -> Result {
    if let Some(proxy) = args.capture(0).as_object()
        && let Some(data) = proxy.data::<ProxyData>()
    {
        data.parts.set(None);
    }
    Ok(Value::UNDEFINED)
}

/// `Proxy.revocable`
fn revocable(vm: &Vm, args: &Args) -> Result {
    let proxy = make_proxy(vm, args)?;
    let function = vm.new_native(vm.key(""), 0, revoke, vec![proxy.into()]);
    let entries = [("proxy", proxy.into()), ("revoke", function.into())];
    Ok(vm.object_with(&entries).into())
}

/// Adds everything here.
pub(super) fn install(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::Iterator);
    let class = vm.add_constructor("Iterator", 0, construct, proto);
    vm.realm().iterator_class.set(class.into());
    vm.add_methods(
        class,
        &[
            ("concat", 0, concat),
            ("from", 1, from),
            ("zip", 1, zip),
            ("zipKeyed", 1, zip_keyed),
        ],
    );
    vm.add_methods(
        proto,
        &[
            ("chunks", 1, chunks),
            ("drop", 1, drop_),
            ("every", 1, every),
            ("filter", 1, filter),
            ("find", 1, find),
            ("flatMap", 1, flat_map),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("join", 1, join),
            ("map", 1, map),
            ("reduce", 1, reduce),
            ("some", 1, some),
            ("take", 1, take),
            ("toArray", 0, to_array),
            ("windows", 1, windows),
        ],
    );
    vm.add_method(proto, keys.dispose, "[Symbol.dispose]", 0, dispose);
    let protected: [(crate::symbol::Key, &str, NativeFn, NativeFn); 2] = [
        (
            keys.to_string_tag,
            "[Symbol.toStringTag]",
            read_tag,
            write_tag,
        ),
        (
            keys.constructor,
            "constructor",
            read_constructor,
            write_constructor,
        ),
    ];
    for (key, name, getter, setter) in protected {
        let done = vm.delete(proto, key);
        debug_assert_eq!(done, Ok(true));
        vm.add_accessor_at(proto, key, name, getter, setter);
    }
    let asynchronous = vm.proto(Proto::AsyncIterator);
    let name = "[Symbol.asyncDispose]";
    vm.add_method(asynchronous, keys.async_dispose, name, 0, dispose_async);
    let helper = vm.proto(Proto::IteratorHelper);
    vm.add_methods(
        helper,
        &[("next", 0, helper_next), ("return", 0, helper_return)],
    );
    vm.add_tag(helper, "Iterator Helper");
    vm.add_methods(
        vm.proto(Proto::WrapForValidIterator),
        &[("next", 0, wrapped_next), ("return", 0, wrapped_return)],
    );
    let global = vm.realm().global;
    let class = vm.add_method(global, vm.key("Proxy"), "Proxy", 2, proxy);
    class.set_callable(true);
    vm.add_methods(class, &[("revocable", 2, revocable)]);
}
