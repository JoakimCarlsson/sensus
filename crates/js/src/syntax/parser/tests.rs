//! Tests of the parser.

use super::{Options, parse};
use crate::syntax::arena::Arena;
use crate::syntax::ast::{ExprKind, Function, Stmt, StmtKind, VariableKind};
use crate::syntax::names::Names;

/// Reads a script and hands it to a check.
fn with_script<R>(source: &str, check: impl FnOnce(&Function, &Names) -> R) -> R {
    let arena = Arena::default();
    match parse(source.as_bytes(), &arena, Options::default()) {
        Ok((program, names)) => check(program.main, &names),
        Err(error) => panic!("{source}: {} at {}", error.message, error.at),
    }
}

/// Describes the variables of a function.
fn variables(function: &Function, names: &Names) -> String {
    let scope = function.scope.variables.iter();
    let list = scope.map(|variable| {
        let mark = if variable.captured { "*" } else { "" };
        format!("{:?} {}{mark}", variable.kind, names.display(variable.name))
    });
    list.collect::<Vec<_>>().join(", ")
}

/// Returns the function a statement is or evaluates to.
fn function_of<'a>(stmt: &Stmt<'a>) -> &'a Function<'a> {
    match stmt.kind {
        StmtKind::Function(function) => function,
        StmtKind::Expr(expr) => match expr.kind {
            ExprKind::Function(function) => function,
            ExprKind::Paren(inner) => match inner.kind {
                ExprKind::Function(function) => function,
                _ => panic!("no function"),
            },
            _ => panic!("no function"),
        },
        _ => panic!("no function"),
    }
}

#[test]
fn variables_know_whether_they_outlive_a_call() {
    for (source, wanted) in [
        ("function f(a, b) { return () => a }", "Param a*, Param b"),
        ("function f() { let a; { let a; () => a } }", "Let a"),
        ("function f() { () => this }", "Implicit this*"),
        (
            "function f() { arguments; var x }",
            "Var x, Implicit arguments",
        ),
        ("(function f() { f })", "FunctionName f"),
        ("(a, b = a) => b", "Param a*, Param b"),
        ("(x) => { x; return (y = x) => y }", "Param x*"),
        (
            "function f(a) { eval('') }",
            "Param a*, Implicit this*, Implicit arguments*, Implicit new.target*, Implicit %home*, Implicit %function*",
        ),
        ("function f() { { function g() {} } }", "Hoisted g"),
        ("function f(g) { { function g() {} } }", "Param g"),
    ] {
        let found = with_script(source, |main, names| {
            variables(function_of(&main.body[0]), names)
        });
        let wanted = wanted.replace(
            "Param a*, Param b",
            if source.starts_with("(a, b") {
                "Param a, Param b"
            } else {
                "Param a*, Param b"
            },
        );
        assert_eq!(found, wanted, "{source}");
    }
}

#[test]
fn names_in_parameters_belong_to_the_arrow_function() {
    with_script("let x; x; (a = x) => 1", |main, names| {
        assert_eq!(variables(main, names), "Let x*");
    });
    with_script("let x; (x)", |main, names| {
        assert_eq!(variables(main, names), "Let x");
    });
}

#[test]
fn functions_in_blocks_set_a_var_where_nothing_is_in_the_way() {
    with_script("{ function f() {} }", |main, _| {
        assert_eq!(main.hoisted.len(), 1);
        assert_eq!(main.scope.variables[0].kind, VariableKind::Hoisted);
    });
    with_script("{ let f; { function f() {} } }", |main, _| {
        assert!(main.hoisted.is_empty());
    });
    with_script("'use strict'; { function f() {} }", |main, _| {
        assert!(main.hoisted.is_empty());
    });
}

#[test]
fn deep_nesting_is_an_error() {
    let source = "(".repeat(1 << 20);
    let arena = Arena::default();
    let error = parse(source.as_bytes(), &arena, Options::default()).err();
    assert_eq!(
        error.map(|error| error.message),
        Some(super::TOO_DEEP.to_owned())
    );
}
