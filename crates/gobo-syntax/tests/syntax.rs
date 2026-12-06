use gobo_syntax::{ast::*, parse_module};

const SAMPLE: &str = r#"// a comment
struct Body { x: float, y: float, mass: float }

fn fib(n: int) -> int {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}

fn run(var b: Body, dt: float) {
    let g = Vec3(0.0, -9.8, 0.0)  // trailing comment
    var i = 0
    while i < 10 {
        b.x += dt * 2.0
        i = i + 1
    }
    return
}
"#;

#[test]
fn lossless_roundtrip() {
    let p = parse_module(SAMPLE);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    assert_eq!(p.tree.text_from_tokens(), SAMPLE);
}

#[test]
fn lossless_with_errors() {
    let src = "fn f( { let = 3 ) \n struct\n fn g() -> { 1 + }\n @@ 12";
    let p = parse_module(src);
    assert!(!p.diagnostics.is_empty());
    assert_eq!(p.tree.text_from_tokens(), src);
}

#[test]
fn ast_shape() {
    let p = parse_module(SAMPLE);
    assert_eq!(p.module.items.len(), 3);
    let Item::Fn(fib) = &p.module.items[1] else {
        panic!()
    };
    assert_eq!(fib.name.name, "fib");
    assert!(fib.body.tail.is_some() && fib.body.stmts.is_empty());
    let Item::Fn(run) = &p.module.items[2] else {
        panic!()
    };
    assert!(run.params[0].var && !run.params[1].var);
    assert_eq!(run.body.stmts.len(), 3);
    assert!(matches!(
        run.body.tail.as_ref().unwrap().kind,
        ExprKind::Return(None)
    ));
}

#[test]
fn newline_ends_statements() {
    let p = parse_module("fn f() -> int {\n let a = 1\n -a\n}\n");
    assert!(p.diagnostics.is_empty());
    let Item::Fn(f) = &p.module.items[0] else {
        panic!()
    };
    // `-a` is a new statement (the tail), not `1 - a`
    assert_eq!(f.body.stmts.len(), 1);
    assert!(f.body.tail.is_some());
}

#[test]
fn operator_at_line_end_continues() {
    let p = parse_module("fn f() -> int {\n 1 +\n 2\n}\n");
    assert!(p.diagnostics.is_empty());
    let Item::Fn(f) = &p.module.items[0] else {
        panic!()
    };
    assert!(matches!(
        f.body.tail.as_ref().unwrap().kind,
        ExprKind::Binary(BinOp::Add, ..)
    ));
}

#[test]
fn precedence() {
    let p = parse_module("fn f() -> bool { 1 + 2 * 3 < 4 and not true or false }");
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    let Item::Fn(f) = &p.module.items[0] else {
        panic!()
    };
    let e = f.body.tail.as_ref().unwrap();
    // or( and( <(1 + 2*3, 4), not true ), false )
    let ExprKind::Binary(BinOp::Or, l, _) = &e.kind else {
        panic!("{:?}", e.kind)
    };
    let ExprKind::Binary(BinOp::And, ll, _) = &l.kind else {
        panic!()
    };
    let ExprKind::Binary(BinOp::Lt, a, _) = &ll.kind else {
        panic!()
    };
    let ExprKind::Binary(BinOp::Add, _, m) = &a.kind else {
        panic!()
    };
    assert!(matches!(m.kind, ExprKind::Binary(BinOp::Mul, ..)));
}

#[test]
fn struct_literal_vs_block_after_condition() {
    let src =
        "struct P { x: int }\nfn f(a: int) -> P {\n if a < 3 { P { x: 1 } } else { P { x: 2 } }\n}";
    let p = parse_module(src);
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
}

#[test]
fn errors_have_spans_and_render() {
    let src = "fn f() -> int {\n let x = (1 + 2\n x\n}\n";
    let p = parse_module(src);
    let d = &p.diagnostics[0];
    assert_eq!(d.code, "E0002");
    // the missing `)` is blamed right after `2`, on line 2
    let r = d.render("t.gobo", src);
    assert!(r.contains("t.gobo:2:"), "{r}");
    assert!(r.contains("expected `)`"), "{r}");
}

#[test]
fn recovery_keeps_later_items() {
    let src = "fn broken( {\nfn ok() -> int { 7 }\n";
    let p = parse_module(src);
    assert!(!p.diagnostics.is_empty());
    assert!(
        p.module
            .items
            .iter()
            .any(|i| matches!(i, Item::Fn(f) if f.name.name == "ok"))
    );
}

#[test]
fn deep_nesting_is_rejected_not_crashed() {
    let src = format!(
        "fn f() -> int {{ {}1{} }}",
        "(".repeat(5000),
        ")".repeat(5000)
    );
    let p = parse_module(&src);
    assert!(p.diagnostics.iter().any(|d| d.code == "E0010"));
    assert_eq!(p.tree.text_from_tokens(), src);
}

#[test]
fn int_literal_overflow() {
    let p = parse_module("fn f() -> int { 99999999999999999999 }");
    assert!(p.diagnostics.iter().any(|d| d.code == "E0011"));
}

#[test]
fn token_at_offset() {
    let p = parse_module("fn f() {}");
    let t = p.tree.token_at(3).unwrap();
    assert_eq!(t.text(), "f");
    assert_eq!(t.parent().unwrap().kind(), gobo_syntax::SyntaxKind::FnDef);
}

#[test]
fn long_chain_is_rejected_not_crashed() {
    let body = vec!["1"; 5000].join(" + ");
    let src = format!("fn f() -> int {{ {body} }}");
    let p = parse_module(&src);
    assert!(p.diagnostics.iter().any(|d| d.code == "E0010"));
    assert_eq!(p.tree.text_from_tokens(), src);
}

#[test]
fn root_covers_every_byte_including_trailing_trivia() {
    let src = "// leading\nfn f() {}\n\n  // trailing comment\n\n";
    let p = parse_module(src);
    let root = p.tree.root();
    assert_eq!(root.span().start, 0);
    assert_eq!(root.span().end as usize, src.len());
    assert!(p.tree.root().parent().is_none());
    // every token has a parent (there are no loose top-level tokens)
    for c in root.children() {
        assert!(c.parent().is_some());
    }
}
