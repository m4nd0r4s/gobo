use gobo_core::{compile_source, render_diagnostics};

fn errors(src: &str) -> String {
    match compile_source(src, &[]) {
        Ok(_) => panic!("expected a compile error"),
        Err(d) => render_diagnostics("t.gobo", src, &d),
    }
}

#[test]
fn type_mismatch_points_at_the_expression_and_helps() {
    let e = errors("fn f(n: int) -> float {\n let x: float = n\n x\n}");
    assert!(
        e.contains("error[E0100]: mismatched types: expected `float`, found `int`"),
        "{e}"
    );
    assert!(e.contains("t.gobo:2:"), "{e}");
    assert!(e.contains("as float"), "{e}");
}

#[test]
fn unknown_name_suggests_a_neighbour() {
    let e = errors("fn f(velocity: float) -> float {\n velocty * 2\n}");
    assert!(e.contains("E0101"), "{e}");
    assert!(e.contains("`velocity`"), "{e}");
    let e = errors("fn f(a: float) -> float { sqr(a) }");
    assert!(e.contains("E0113") && e.contains("`sqrt`"), "{e}");
}

#[test]
fn assigning_to_let_points_at_the_declaration() {
    let e = errors("fn f() -> int {\n let x = 1\n x = 2\n x\n}");
    assert!(e.contains("E0110"), "{e}");
    assert!(e.contains("declared here without `var`"), "{e}");
    assert!(e.contains("var x"), "{e}");
}

#[test]
fn missing_return_value() {
    let e = errors("fn f(a: int) -> int {\n let b = a + 1\n}");
    assert!(
        e.contains("E0105") && e.contains("must return `int`"),
        "{e}"
    );
}

#[test]
fn unknown_field_and_struct_errors() {
    let e = errors("struct P { x: float, mass: float }\nfn f(p: P) -> float { p.mas }");
    assert!(e.contains("E0103") && e.contains("`mass`"), "{e}");
    let e = errors("struct P { x: float, y: float }\nfn f() -> P { P { x: 1.0 } }");
    assert!(
        e.contains("E0129") && e.contains("missing field in `P`: y"),
        "{e}"
    );
    let e = errors("struct A { b: B }\nstruct B { a: A }\nfn f() {}");
    assert!(e.contains("E0123"), "{e}");
}

#[test]
fn operator_type_errors_show_both_sides() {
    let e = errors("fn f(a: int, b: float) -> float { a + b }");
    assert!(
        e.contains("E0106") && e.contains("cannot apply `+` to `int` and `float`"),
        "{e}"
    );
    assert!(e.contains("no implicit conversion"), "{e}");
}

#[test]
fn arity_and_var_call_site_errors() {
    let e = errors("fn g(a: int, b: int) -> int { a + b }\nfn f() -> int { g(1) }");
    assert!(
        e.contains("E0130") && e.contains("takes 2 arguments but 1 was supplied"),
        "{e}"
    );
    assert!(e.contains("defined here"), "{e}");
    let e = errors("fn g(var a: int) {}\nfn f() { var x = 1\n g(x) }");
    assert!(e.contains("E0131"), "{e}");
}

#[test]
fn parse_errors_go_through_the_same_path() {
    let e = errors("fn f() -> int {\n let x = (1 + 2\n x\n}");
    assert!(e.contains("E0002") && e.contains("expected `)`"), "{e}");
}

#[test]
fn many_errors_are_reported_together() {
    let src = "fn f(a: int) -> int {\n let x: float = a\n let y: bool = 1\n zz\n}";
    match compile_source(src, &[]) {
        Err(d) => assert!(d.len() >= 3, "{d:?}"),
        Ok(_) => panic!(),
    }
}
