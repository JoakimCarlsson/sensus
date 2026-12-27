//! `WebAssembly.Module` and the functions that compile.

use super::instance::{instantiate, new_instance};
use crate::bind::{Class, NEW, call};
use crate::object::data;
use crate::streams;
use crate::web::Web;
use ::wasm::module::{External, Kind, Module, Options};
use gc::{Gc, Marker, Trace};
use js::object::{Obj, Object};
use js::shape::Attributes;
use js::value::{Result, Value};
use js::vm::{ErrorKind, Realm};
use std::cell::Cell;
use std::sync::Arc;

/// The data of a `WebAssembly.Module`.
struct ModuleData(Arc<Module>);

unsafe impl Trace for ModuleData {
    fn trace(&self, _: &mut Marker) {}
}

/// Returns the module an object stands for.
pub fn module_of(object: &Obj) -> Option<&Arc<Module>> {
    data::<ModuleData>(object).map(|data| &data.0)
}

/// Makes the object for a module.
pub fn new_module(web: &Web, module: Arc<Module>) -> Obj {
    web.new_platform(super::MODULE, ModuleData(module))
}

/// Reads what a program wants the engine to provide. Names it does not know
/// are ignored.
fn read_options(web: &Web, options: Value) -> Options {
    let names = web.field(options, "builtins").as_object();
    let is_strings = |name: &Value| name.as_string().is_some_and(|name| name.is("js-string"));
    Options {
        strings: names.is_some_and(|names| names.dense().iter().any(is_strings)),
        constants: web.string_field(options, "importedStringConstants"),
    }
}

/// Compiles bytes for a function of a program.
fn compile(web: &Web, bytes: Value, options: Value, name: &str) -> Result<Arc<Module>> {
    let bytes = web.copy_bytes(bytes).unwrap_or_default();
    match Module::new(bytes, read_options(web, options)) {
        Ok(module) => Ok(Arc::new(module)),
        Err(error) => {
            let message = format!("WebAssembly.{name}(): {error}");
            Err(web.fail(ErrorKind::Compile, &message))
        }
    }
}

/// Returns the word for what is imported or exported.
fn word(kind: Kind) -> &'static str {
    match kind {
        Kind::Func => "function",
        Kind::Table => "table",
        Kind::Memory => "memory",
        Kind::Global => "global",
        Kind::Tag => "tag",
    }
}

/// Returns what kind of thing an import is.
fn kind_of(wanted: &External) -> Kind {
    match wanted {
        External::Func(_) => Kind::Func,
        External::Table(_) => Kind::Table,
        External::Memory(_) => Kind::Memory,
        External::Global(_) => Kind::Global,
        External::Tag(_) => Kind::Tag,
    }
}

/// Makes an object with texts as properties.
fn describe(web: &Web, fields: &[(&str, &str)]) -> Obj {
    let object = web.new_object();
    for (name, text) in fields {
        web.put(object, web.key(name), web.text(text), Attributes::ALL);
    }
    object
}

/// Returns the module given to a static method.
fn given(args: &[Value]) -> Arc<Module> {
    let object = args[0].as_object();
    let module = object.as_ref().and_then(module_of);
    module.expect("the interface was checked").clone()
}

/// What to do with the value of a promise.
type Step = fn(&Web, &Load, Value) -> Result<()>;

/// What is done once a response or the bytes of a module are there.
struct Load {
    /// The realm of the program.
    realm: Gc<Realm>,
    /// The promise it got.
    promise: Obj,
    /// What it wants the engine to provide.
    options: Value,
    /// What the instance is given, unless only a module is wanted.
    imports: Option<Value>,
    /// The name of the function it called.
    name: &'static str,
    /// What is done next.
    step: Cell<Step>,
}

unsafe impl Trace for Load {
    fn trace(&self, marker: &mut Marker) {
        self.realm.trace(marker);
        self.promise.trace(marker);
        self.options.trace(marker);
        self.imports.trace(marker);
    }
}

/// Goes on in the realm of the program once a promise is settled. Rejects the
/// promise of the program if anything fails.
fn go_on(web: &Web, promise: Obj, load: Obj) {
    web.when_settled(promise, streams::held([load.into()]), |vm, result, held| {
        let web = Web::of(vm);
        let object = streams::object(held[0]);
        let load = object.data::<Load>().expect("it was kept");
        web.in_realm(load.realm, || {
            let done = match result {
                Ok(value) => load.step.get()(web, load, value),
                Err(error) => Err(web.throw(error)),
            };
            if done.is_err() {
                web.reject_promise(load.promise, web.take_exception());
            }
        });
    });
}

/// Starts to load a module. Returns the promise for the program.
fn start(web: &Web, from: Obj, load: Load) -> Result {
    let promise = load.promise;
    let object = Object::with(web, js::value::Kind::Object, web.bare_shape, load);
    go_on(web, from, object);
    Ok(promise.into())
}

/// Reads the body of a response and compiles it once it is there.
fn read_response(web: &Web, load: &Load, response: Value) -> Result<()> {
    let bytes = crate::http::read_module(web, response)?;
    let next = Load {
        step: Cell::new(build),
        ..*load
    };
    start(web, bytes, next).map(|_| ())
}

/// Compiles bytes.
fn build(web: &Web, load: &Load, bytes: Value) -> Result<()> {
    let module = new_module(web, compile(web, bytes, load.options, load.name)?);
    link(web, load, module.into())
}

/// Makes the instance of a module if one is wanted.
fn link(web: &Web, load: &Load, object: Value) -> Result<()> {
    let Some(imports) = load.imports else {
        web.resolve_promise(load.promise, object);
        return Ok(());
    };
    let module = object.as_object();
    let module = module.as_ref().and_then(module_of);
    let module = module.expect("it is a module");
    let instance = new_instance(web, instantiate(web, module, imports, load.name)?);
    let made = web.new_object();
    web.put(made, web.key("module"), object, Attributes::ALL);
    web.put(made, web.key("instance"), instance.into(), Attributes::ALL);
    web.resolve_promise(load.promise, made.into());
    Ok(())
}

/// Describes a load for a program.
fn new_load(
    web: &Web,
    name: &'static str,
    options: Value,
    imports: Option<Value>,
    step: Step,
) -> Load {
    Load {
        realm: web.realm(),
        promise: web.new_promise(),
        options,
        imports,
        name,
        step: Cell::new(step),
    }
}

/// The functions of the namespace.
pub const NAMESPACE_CLASS: Class = (
    "WebAssembly",
    &[
        call("validate", |web, _, args| {
            let bytes = web.copy_bytes(args[0]).unwrap_or_default();
            Ok(Module::new(bytes, read_options(web, args[1]))
                .is_ok()
                .into())
        }),
        call("compile", |web, _, args| {
            let module = compile(web, args[0], args[1], "compile")?;
            Ok(new_module(web, module).into())
        }),
        call("instantiate", |web, _, args| {
            let object = args[0].as_object();
            if let Some(module) = object.as_ref().and_then(module_of) {
                let instance = instantiate(web, module, args[1], "instantiate")?;
                return Ok(new_instance(web, instance).into());
            }
            let module = compile(web, args[0], args[2], "instantiate")?;
            let module = web.resolved(new_module(web, module).into());
            let load = new_load(web, "instantiate", args[2], Some(args[1]), link);
            start(web, module, load)
        }),
        call("compileStreaming", |web, _, args| {
            let load = new_load(web, "compileStreaming", args[1], None, read_response);
            start(web, streams::object(args[0]), load)
        }),
        call("instantiateStreaming", |web, _, args| {
            let imports = Some(args[1]);
            let load = new_load(web, "instantiateStreaming", args[2], imports, read_response);
            start(web, streams::object(args[0]), load)
        }),
    ],
);

/// The members of `WebAssembly.Module`.
pub const MODULE_CLASS: Class = (
    "Module",
    &[
        call(NEW, |web, proto, args| {
            let module = compile(web, args[0], args[1], "Module")?;
            let made = web.new_platform_with(proto, super::MODULE, ModuleData(module));
            Ok(made.into())
        }),
        call("static exports", |web, _, args| {
            let list = web.new_array(&[]);
            for export in &given(args).exports {
                let fields = [("name", &*export.name), ("kind", word(export.kind))];
                web.push(list, describe(web, &fields).into());
            }
            Ok(list.into())
        }),
        call("static imports", |web, _, args| {
            let list = web.new_array(&[]);
            for import in given(args).imports.iter().filter(|own| own.own.is_none()) {
                let fields = [
                    ("module", &*import.module),
                    ("name", &*import.name),
                    ("kind", word(kind_of(&import.kind))),
                ];
                web.push(list, describe(web, &fields).into());
            }
            Ok(list.into())
        }),
        call("static customSections", |web, _, args| {
            let module = given(args);
            let wanted = args[1].as_string().map(|name| name.to_wtf8());
            let is_wanted = |name: &str| wanted.as_deref() == Some(name.as_bytes());
            let list = web.new_array(&[]);
            for (_, range) in module.customs.iter().filter(|(name, _)| is_wanted(name)) {
                web.push(list, web.new_bytes(&module.bytes[range.clone()])?);
            }
            Ok(list.into())
        }),
    ],
);
