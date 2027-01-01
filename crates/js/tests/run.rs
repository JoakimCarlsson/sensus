//! Programs and the value of their last statement.

use js::vm::Vm;

/// Runs a script and returns its value, or the error, as text.
fn run(vm: &Vm, source: &str) -> String {
    let show = |value| match vm.to_str(value) {
        Ok(text) => text.to_string(),
        Err(_) => "cannot be shown".to_owned(),
    };
    match vm.run_script(source.as_bytes(), "test.js") {
        Ok(value) => show(value),
        Err(_) => {
            let error = vm.state.exception.get();
            let message = error
                .as_object()
                .and_then(|error| vm.get(error, vm.state.keys.message).ok());
            format!("throws {}", show(message.unwrap_or(error)))
        }
    }
}

/// Runs scripts, each in an engine of its own, and compares their values.
fn check(cases: &[(&str, &str)]) {
    for (source, wanted) in cases {
        assert_eq!(run(&Vm::new(), source), *wanted, "{source}");
    }
}

/// Asks for the places of errors far into long lines, where some characters take
/// more than one byte or unit.
#[test]
fn places_far_into_lines() {
    for (filler, units) in [("x", 1), ("é", 1), ("ക", 1), ("😀", 2)] {
        for count in [0, 255, 256, 1023, 1024, 1025, 5000] {
            let text = filler.repeat(count);
            let source = format!("'{text}'\n;'{text}'; new Error().stack");
            let column = count * units + 6;
            let stack = run(&Vm::new(), &source);
            let wanted = format!("test.js:2:{column}");
            assert!(stack.contains(&wanted), "{wanted} is not in {stack}");
        }
    }
}

/// Runs a function with more properties, functions and texts than short
/// operands can count.
#[test]
fn large_functions() {
    let mut source = String::from("(function () { const a = {}; let n = 0;");
    for number in 0..70_000 {
        source.push_str(&format!("a.p{number} = () => 't{number}';"));
    }
    source.push_str("a.p69999.q = {r: /x(y)/g, 5: 'z'}; n = a.p69999.q;");
    source.push_str(
        "return [a.p1(), a.p69999(), n.r.source, n.r.flags, n[5], [1, 2].length] + ''; })()",
    );
    check(&[(&source, "t1,t69999,x(y),g,z,2")]);
}

/// Declares so many variables that the script is collected around before they are
/// all known.
#[test]
fn many_global_variables() {
    let mut source = String::new();
    for number in 0..250_000 {
        source.push_str(&format!(
            "var a_variable_with_a_very_long_name_to_fill_memory_{number};"
        ));
    }
    source.push_str("Object.keys(globalThis).filter((name) => /^a_var.*\\d$/.test(name)).length");
    check(&[(&source, "250000")]);
}

/// Collects while a function with few registers runs, after one with many left
/// objects where only the function that called both has registers.
#[test]
fn collections_during_short_calls() {
    let source = "
        function leave() {
            return [[/a/, [/b/, [/c/, [/d/, [/e/, [/f/, [/g/, [/h/]]]]]]]]].length;
        }
        function fill() { for (let i = 0; i < 400000; i++) ({a: 1, b: 2}); }
        function around() {
            let sum = 0;
            for (let turn = 0; turn < 4; turn++) {
                sum += leave();
                fill();
                for (let i = 0; i < 400000; i++) ({a: 1, b: 2});
            }
            return sum + [1, [2, [3, [4, [5, [6, [7, [8, [9, [10, [11, [12]]]]]]]]]]]].length;
        }
        around()";
    check(&[(source, "6")]);
}

#[test]
fn operators() {
    check(&[
        ("1 + 2 * 3", "7"),
        ("'a' + 1 + 2", "a12"),
        ("2147483647 + 1", "2147483648"),
        ("-7 % 3", "-1"),
        ("7 % -0", "NaN"),
        ("1 / (0 * -1)", "-Infinity"),
        ("2 ** 10", "1024"),
        ("-1 >>> 0", "4294967295"),
        ("1 << 33", "2"),
        ("5n ** 3n - 1n", "124"),
        (
            "1n + 1",
            "throws Cannot mix BigInt and other types, use explicit conversions",
        ),
        ("'10' > 9", "true"),
        ("'10' > '9'", "false"),
        ("null == undefined", "true"),
        ("null >= 0", "true"),
        ("NaN != NaN", "true"),
        ("1n == '1'", "true"),
        (
            "typeof null + typeof x + typeof (() => 1)",
            "objectundefinedfunction",
        ),
        ("var a = 1; a++ + ++a", "4"),
        ("var a = '5'; a++; a", "6"),
        ("var a = null; a ??= 4; a ||= 5; a &&= 6", "6"),
        ("`a${1 + 1}b${'c'}`", "a2bc"),
        (
            "var o = { a: { b: 1 } }; o?.a?.b + '' + o.x?.y.z",
            "1undefined",
        ),
        ("var x = 1; x += x = 5; x", "6"),
    ]);
}

#[test]
fn control_flow() {
    check(&[
        (
            "var s = 0; for (var i = 0; i < 10; i++) { if (i == 5) continue; s += i } s",
            "40",
        ),
        (
            "var s = ''; for (var k in { a: 1, b: 2, 1: 3 }) s += k; s",
            "1ab",
        ),
        ("var s = 0; for (var v of [1, 2, 3]) s += v; s", "6"),
        ("a: for (;;) { for (;;) break a } 1", "1"),
        (
            "switch (3) { case 1: 'x'; case 3: 'y'; case 4: 'z'; break; default: 'd' }",
            "z",
        ),
        ("switch (9) { default: 'd'; case 1: 'e' }", "e"),
        ("(function () { try { return 1 } finally { 2 } })()", "1"),
        (
            "(function () { try { return 1 } finally { return 2 } })()",
            "2",
        ),
        (
            "(function () { try { throw 1 } catch (e) { return e + 1 } finally { } })()",
            "2",
        ),
        (
            "var s = ''; l: for (var i of [1, 2]) { try { continue l } finally { s += i } } s",
            "12",
        ),
        (
            "try { null.x } catch ({ message }) { message }",
            "Cannot read properties of null (reading 'x')",
        ),
        (
            "var f = []; for (let i = 0; i < 3; i++) f[i] = () => i; f[0]() + f[1]() + f[2]()",
            "3",
        ),
        (
            "{ x; let x }",
            "throws Cannot access 'x' before initialization",
        ),
        (
            "const c = 1; c = 2",
            "throws Assignment to constant variable.",
        ),
        ("var o = { f() {} }; o.g()", "throws o.g is not a function"),
        ("do { 7 } while (false)", "7"),
        ("with ({ a: 5 }) a", "5"),
    ]);
}

#[test]
fn functions() {
    check(&[
        (
            "function f(n) { return n < 2 ? n : f(n - 1) + f(n - 2) } f(20)",
            "6765",
        ),
        (
            "(function () { return arguments.length + arguments[1] })(1, 2, 3)",
            "5",
        ),
        (
            "((a, b = a + 1, ...c) => a + b + c.length)(1, undefined, 3, 4)",
            "5",
        ),
        (
            "(({ a, b: { c = 3 } = {}, ...r }, [d, , e]) => a + c + r.z + d + e)({ a: 1, z: 2 }, [4, 5, 6])",
            "16",
        ),
        ("var a = 1, b = 2; [a, b] = [b, a]; a + '' + b", "21"),
        (
            "(function (e) { var { a: e, b: x } = e, y; ({ b: x, ...y } = x = { a: 5, b: x }); return [e, x, y.a] + '' })({ a: 1, b: 2 })",
            "1,2,5",
        ),
        (
            "function f() { return this.x } f.x = 1; var o = { x: 7, f }; o.f()",
            "7",
        ),
        (
            "function f(a, b) {} f.name + f.length + f.prototype.constructor.name",
            "f2f",
        ),
        ("var g = () => 1; g.name", "g"),
        ("(function f() { return typeof f })()", "function"),
        (
            "function f() { f() } try { f() } catch (e) { e.message }",
            "Maximum call stack size exceeded",
        ),
        (
            "function A(x) { this.x = x } A.prototype.get = function () { return this.x }; new A(3).get()",
            "3",
        ),
        ("function A() {} new A() instanceof A", "true"),
        (
            "var f = function () { return [...arguments, ...[8, 9]].length }; f(...[1, 2])",
            "4",
        ),
        (
            "function t(s, v) { return s[0] + v + s.raw[1] } t`a${1}\\n`",
            "a1\\n",
        ),
    ]);
}

#[test]
fn classes() {
    check(&[
        (
            "class A { constructor(x) { this.x = x } get y() { return this.x + 1 } static z = 5 } new A(1).y + A.z",
            "7",
        ),
        (
            "class A { f() { return 1 } } class B extends A { f() { return super.f() + 1 } } new B().f()",
            "2",
        ),
        (
            "class A { constructor() { this.a = 1 } } class B extends A { b = this.a + 1 } new B().b",
            "2",
        ),
        (
            "class A { #x = 3; get() { return this.#x } static has(o) { return #x in o } } new A().get() + '' + A.has({})",
            "3false",
        ),
        (
            "class A { #m() { return 4 } get #g() { return 5 } sum() { return this.#m() + this.#g } } new A().sum()",
            "9",
        ),
        (
            "class A {} A()",
            "throws Class constructor A cannot be invoked without 'new'",
        ),
        (
            "class A {} class B extends A { constructor() { } } new B()",
            "throws Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
        ),
        ("class A { static { this.q = 8 } } A.q", "8"),
        ("var C = class { }; C.name", "C"),
        (
            "class A { constructor(x) { this.x = x } } class B extends A { constructor() { super(6) } } new B().x",
            "6",
        ),
    ]);
}

#[test]
fn variables_outlive_their_scope() {
    check(&[
        (
            "function f() { class Q { g() { return Q } } return typeof new Q().g() } f()",
            "function",
        ),
        ("function f() { const c = 4; return () => c } f()()", "4"),
        (
            "function f() { let c = 4; var g = () => ++c; g(); return g() + c } f()",
            "12",
        ),
        (
            "var s = ''; for (var i = 0; i < 300000; i++) s += 'ab'; s.length",
            "600000",
        ),
    ]);
}

#[test]
fn generators() {
    check(&[
        (
            "function* g() { yield 1; yield 2; return 3 } var s = 0; for (var v of g()) s += v; s",
            "3",
        ),
        (
            "function* g() { var x = yield 1; return x * 2 } var i = g(); i.next(); i.next(21).value",
            "42",
        ),
        (
            "function* g() { yield* [1, 2]; yield 3 } var s = ''; for (var v of g()) s += v; s",
            "123",
        ),
        (
            "var l = ''; function* g() { try { yield 1 } finally { l += 'f' } } for (var v of g()) break; l",
            "f",
        ),
        (
            "function* g() { try { yield 1 } catch (e) { yield e + 1 } } var i = g(); i.next(); i.throw(5).value",
            "6",
        ),
        (
            "function* g() { yield 1 } var i = g(); i.next(); i.return(9).value + '' + i.next().done",
            "9true",
        ),
        (
            "function* g(n) { if (n) { yield n; yield* g(n - 1) } } [...g(4)].length",
            "4",
        ),
        (
            "var [a, b] = (function* () { yield 1; yield 2; yield 3 })(); a + b",
            "3",
        ),
    ]);
}

#[test]
fn garbage_is_collected_while_programs_run() {
    let vm = Vm::new();
    let source = "var keep = []; for (var i = 0; i < 400000; i++) { var o = { i, s: 'x' + i, \
                  f() { return this.i } }; if (i % 1000 == 0) keep[keep.length] = o } \
                  var n = 0; for (var o of keep) { if (o.s == 'x' + o.f()) n++ } n";
    assert_eq!(run(&vm, source), "400");
    assert!(vm.heap.stats().collections > 1);
}
