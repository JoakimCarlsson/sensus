//! `Function` and functions made from text.

use super::object::apply;
use crate::object::{Obj, Object};
use crate::shape::Attributes;
use crate::string::{Builder, JsStr};
use crate::syntax::ast::FunctionKind;
use crate::value::{Kind, Result, Value};
use crate::vm::{Args, BoundData, Descriptor, ErrorKind, FunctionData, Proto, Vm};

/// `Function.prototype.bind`
fn bind(vm: &Vm, args: &Args) -> Result {
    let Some(target) = args.this.as_object().filter(|target| target.is_callable()) else {
        let message = "Bind must be called on a function";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    let list = args.list.get(1..).unwrap_or_default();
    let proto = vm.proto_of(target)?;
    let data = BoundData {
        target,
        this: args.get(0),
        list: list.to_vec(),
    };
    let bound = Object::with(vm, Kind::Bound, vm.root_shape(proto), data);
    bound.set_callable(target.is_constructor());
    let keys = &vm.state.keys;
    let mut length = 0.0;
    if vm.own_property(target, keys.length)?.is_some() {
        let own = vm.get(target, keys.length)?;
        if own.is_number() {
            let left = vm.to_integer(own)? - list.len() as f64;
            length = left.max(0.0);
        }
    }
    let fixed = Attributes::CONFIGURABLE;
    vm.put(bound, keys.length, length.into(), fixed);
    let name = vm.get(target, keys.name)?;
    let name = if name.is_string() { name } else { vm.text("") };
    let name = vm.concat(vm.to_str(vm.text("bound "))?, vm.to_str(name)?)?;
    vm.put(bound, keys.name, name.into(), fixed);
    Ok(bound.into())
}

/// `Function.prototype.call`
fn call(vm: &Vm, args: &Args) -> Result {
    let function = vm.to_function(args.this)?;
    let list = args.list.get(1..).unwrap_or_default();
    vm.call(function, args.get(0), list)
}

/// `Function.prototype[Symbol.hasInstance]`
fn has_instance(vm: &Vm, args: &Args) -> Result {
    let Some(class) = args.this.as_object().filter(|class| class.is_callable()) else {
        return Ok(Value::FALSE);
    };
    vm.has_instance(class, args.get(0)).map(Value::from)
}

/// `Function.prototype.toString`
fn to_string(vm: &Vm, args: &Args) -> Result {
    let Some(function) = args.this.as_object().filter(|this| this.is_callable()) else {
        let message = "Function.prototype.toString requires that 'this' be a Function";
        return Err(vm.fail(ErrorKind::Type, message));
    };
    if let Some(data) = function.data::<FunctionData>() {
        let template = data.template;
        let source = &template.script.source;
        let text = &source[template.start as usize..template.end as usize];
        return Ok(crate::string::Str::from_wtf8(&vm.heap, text).into());
    }
    let mut name = String::new();
    if function.kind() == Kind::Native
        && let Some(own) = vm.own_ordinary(function, vm.state.keys.name)
        && let Some(text) = own.value.as_string()
    {
        name = text.to_string();
        if name.starts_with("[Symbol.") {
            name = name.replace(['[', ']'], "");
            name = format!("[{name}]");
        }
    }
    let is_name = |c: char| c.is_alphanumeric() || " _$[].".contains(c);
    if !name.chars().all(is_name) {
        name.clear();
    }
    Ok(vm.text(&format!("function {name}() {{ [native code] }}")))
}

/// Returns the text of one part given to a constructor of functions, and notes
/// in `is_trusted` if the host does not vouch for it.
fn code_part(vm: &Vm, value: Value, is_trusted: &mut bool) -> Result<JsStr> {
    match vm.vouched_code(value) {
        Some(code) => vm.to_str(code),
        None => {
            *is_trusted = false;
            vm.to_str(value)
        }
    }
}

/// Makes a function of the text of its parameters and body.
fn from_text(vm: &Vm, args: &Args, prefix: &str, proto: Proto) -> Result {
    let mut params = Builder::with_capacity(64);
    let mut is_trusted = true;
    let (body, before) = match args.list.split_last() {
        Some((body, before)) => (Some(*body), before),
        None => (None, &[][..]),
    };
    for (at, param) in before.iter().enumerate() {
        if at > 0 {
            params.push_text(",");
        }
        params.push_chars(code_part(vm, *param, &mut is_trusted)?.chars());
    }
    let body = match body {
        Some(body) => code_part(vm, body, &mut is_trusted)?,
        None => vm.to_str(vm.text(""))?,
    };
    vm.check_evaluation()?;
    let mut text = Builder::with_capacity(params.len() + body.len() + 40);
    text.push_text(prefix);
    text.push_text(" anonymous(");
    text.push_chars(params.chars());
    text.push_text("\n) {\n");
    text.push_chars(body.chars());
    text.push_text("\n}");
    let source = text.build(&vm.heap);
    vm.check_compile(source.into(), is_trusted, "Function")?;
    vm.check_code(prefix, params.chars(), body.chars())?;
    let new_target = if args.new_target.is_undefined() {
        args.callee.into()
    } else {
        args.new_target
    };
    let proto = vm.proto_for(new_target, proto)?;
    let function = vm.new_function_from(&source.to_wtf8(), &vm.text_mark())?;
    if let Some(function) = function.as_object()
        && function.proto() != Some(proto)
    {
        vm.change_proto(function, Some(proto))?;
    }
    Ok(function)
}

/// `new Function()`
fn construct(vm: &Vm, args: &Args) -> Result {
    from_text(vm, args, "function", Proto::Function)
}

/// The constructor of async functions.
fn construct_async(vm: &Vm, args: &Args) -> Result {
    from_text(vm, args, "async function", Proto::AsyncFunction)
}

/// The constructor of generators.
fn construct_generator(vm: &Vm, args: &Args) -> Result {
    from_text(vm, args, "function*", Proto::GeneratorFunction)
}

/// The constructor of async generators.
fn construct_async_generator(vm: &Vm, args: &Args) -> Result {
    from_text(vm, args, "async function*", Proto::AsyncGeneratorFunction)
}

/// Fails, for `callee` and the like in strict mode. For `caller` of functions
/// that are not strict it returns the function that called them, and for
/// `arguments` what they were called with.
fn throw_type_error(vm: &Vm, args: &Args) -> Result {
    if let Some(function) = args.this.as_object()
        && let Some(data) = function.data::<FunctionData>()
        && !data.template.strict
        && data.template.kind == FunctionKind::Normal
        && !data.template.is_async
        && !data.template.is_generator
    {
        let is_arguments = vm.asked_key() == Some(vm.key("arguments"));
        return Ok(match is_arguments {
            true => vm.arguments_of(function),
            false => vm.caller_of(function),
        });
    }
    let message = "'caller', 'callee', and 'arguments' properties may not be accessed on strict \
                   mode functions or the arguments objects for calls to them";
    Err(vm.fail(ErrorKind::Type, message))
}

/// Adds the constructor of a kind of function that has no global name.
fn add_hidden(
    vm: &Vm,
    name: &str,
    function: crate::vm::NativeFn,
    proto: Proto,
    instances: Option<Proto>,
    parent: Obj,
) {
    let keys = &vm.state.keys;
    let constructor = vm.new_native(vm.key(name), 1, function, Vec::new());
    constructor.set_callable(true);
    constructor.set_proto(vm, Some(parent));
    let proto = vm.proto(proto);
    vm.put(constructor, keys.prototype, proto.into(), Attributes::NONE);
    let fixed = Attributes::CONFIGURABLE;
    vm.put(proto, keys.constructor, constructor.into(), fixed);
    vm.add_tag(proto, name);
    if let Some(instances) = instances {
        let instances = vm.proto(instances);
        vm.put(proto, keys.prototype, instances.into(), fixed);
        vm.put(instances, keys.constructor, proto.into(), fixed);
    }
}

/// Adds the constructors and methods.
pub(super) fn install(vm: &Vm) {
    let keys = &vm.state.keys;
    let proto = vm.proto(Proto::Function);
    let fixed = Attributes::CONFIGURABLE;
    vm.put(proto, keys.length, Value::ZERO, fixed);
    vm.put(proto, keys.name, vm.text(""), fixed);
    let function = vm.add_constructor("Function", 1, construct, proto);
    vm.add_methods(
        proto,
        &[
            ("apply", 2, apply),
            ("bind", 1, bind),
            ("call", 1, call),
            ("toString", 0, to_string),
        ],
    );
    let name = "[Symbol.hasInstance]";
    let method = vm.new_native(vm.key(name), 1, has_instance, Vec::new());
    vm.put(proto, keys.has_instance, method.into(), Attributes::NONE);

    let thrower = vm.new_native(vm.key(""), 0, throw_type_error, Vec::new());
    vm.freeze(thrower);
    vm.realm().thrower.set(thrower.into());
    let descriptor = Descriptor {
        getter: Some(thrower.into()),
        setter: Some(thrower.into()),
        configurable: Some(true),
        enumerable: Some(false),
        ..Descriptor::default()
    };
    for name in ["caller", "arguments"] {
        let done = vm.define(proto, vm.key(name), descriptor);
        debug_assert_eq!(done, Ok(true));
    }

    add_hidden(
        vm,
        "AsyncFunction",
        construct_async,
        Proto::AsyncFunction,
        None,
        function,
    );
    add_hidden(
        vm,
        "GeneratorFunction",
        construct_generator,
        Proto::GeneratorFunction,
        Some(Proto::Generator),
        function,
    );
    add_hidden(
        vm,
        "AsyncGeneratorFunction",
        construct_async_generator,
        Proto::AsyncGeneratorFunction,
        Some(Proto::AsyncGenerator),
        function,
    );
}
