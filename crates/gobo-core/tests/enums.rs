//! L1b: enums (with and without payloads), `match` and its exhaustiveness check, tuples,
//! `Result` and `?`. Every program runs under both dispatchers with leak accounting.
use gobo_core::compile_source;
use gobo_core::vm::{Dispatch, Limits, Trap, Vm, live_objects};
use std::sync::Arc;

fn dispatchers() -> Vec<Dispatch> {
    if cfg!(debug_assertions) {
        vec![Dispatch::Match]
    } else {
        vec![Dispatch::Match, Dispatch::Threaded]
    }
}

fn vm_for(src: &str) -> Vm {
    let prog = match compile_source(src, &[]) {
        Ok(p) => p,
        Err(d) => panic!("{}", gobo_core::render_diagnostics("t.gobo", src, &d)),
    };
    Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap()
}

fn run(src: &str, name: &str, args: &[u64]) -> i64 {
    let mut all = Vec::new();
    for d in dispatchers() {
        let before = live_objects();
        {
            let mut vm = vm_for(src);
            vm.set_dispatch(d);
            let id = vm.program().func_index(name).unwrap();
            let mut ret = [0u64; 1];
            unsafe { vm.call(std::ptr::null_mut(), id, args, &mut ret).unwrap() };
            all.push(ret[0] as i64);
        }
        assert_eq!(live_objects(), before, "objects leaked under {d:?}");
    }
    assert!(all.iter().all(|r| *r == all[0]), "dispatchers disagree");
    all[0]
}

fn float(bits: i64) -> f64 {
    f64::from_bits(bits as u64)
}

fn trap(src: &str, name: &str, args: &[u64]) -> Trap {
    let before = live_objects();
    let t = {
        let mut vm = vm_for(src);
        let id = vm.program().func_index(name).unwrap();
        let e = unsafe { vm.call(std::ptr::null_mut(), id, args, &mut [0u64; 1]) }
            .expect_err("expected a trap");
        e.trap().unwrap()
    };
    assert_eq!(live_objects(), before, "objects leaked after a trap");
    t
}

fn errors(src: &str) -> Vec<(String, String)> {
    match compile_source(src, &[]) {
        Ok(_) => panic!("expected errors"),
        Err(d) => d
            .into_iter()
            .map(|d| (d.code.to_string(), d.message))
            .collect(),
    }
}

fn has_error(src: &str, code: &str, needle: &str) {
    let es = errors(src);
    assert!(
        es.iter().any(|(c, m)| c == code && m.contains(needle)),
        "wanted {code} containing `{needle}`, got {es:?}"
    );
}

const MOOD: &str = r#"
enum Mood { Idle, Chasing, Searching }
fn score(m: Mood) -> int {
    match m {
        Mood::Idle => 1,
        Mood::Chasing => 20,
        Mood::Searching => 300,
    }
}
fn cycle(m: Mood) -> Mood {
    match m {
        Mood::Idle => Mood::Chasing,
        Mood::Chasing => Mood::Searching,
        Mood::Searching => Mood::Idle,
    }
}
fn walk() -> int {
    var m = Mood::Idle
    var total = 0
    for i in 0..7 {
        total += score(m)
        m = cycle(m)
    }
    total
}
fn is_idle(m: Mood) -> bool { m == Mood::Idle }
fn as_number() -> int { Mood::Searching as int }
"#;

#[test]
fn payload_free_enums_are_one_slot() {
    // 7 steps from Idle: I C S I C S I = 1+20+300+1+20+300+1
    assert_eq!(run(MOOD, "walk", &[]), 643);
    assert_eq!(run(MOOD, "as_number", &[]), 2);
    assert_eq!(run(MOOD, "is_idle", &[0]), 1);
    assert_eq!(run(MOOD, "is_idle", &[1]), 0);
}

const SHAPES: &str = r#"
enum Shape {
    Dot,
    Circle(float),
    Rect(float, float),
    Named { label: string, size: int },
}
fn area(s: Shape) -> float {
    match s {
        Shape::Dot => 0.0,
        Shape::Circle(r) => 3.0 * r * r,
        Shape::Rect(w, h) => w * h,
        Shape::Named { size, .. } => size as float,
    }
}
fn label_len(s: Shape) -> int {
    match s {
        Shape::Named { label, .. } => label.len(),
        _ => -1,
    }
}
fn total() -> float {
    let shapes = [Shape::Dot, Shape::Circle(2.0), Shape::Rect(3.0, 4.0), Shape::Named { label: "abc", size: 5 }]
    var t = 0.0
    for s in shapes { t += area(s) }
    t
}
fn labels() -> int {
    let a = Shape::Named { label: "hello", size: 1 }
    let b = Shape::Rect(1.0, 1.0)
    label_len(a) * 100 + label_len(b) + 1
}
fn if_let_variant() -> int {
    let s = Shape::Circle(2.5)
    if let Shape::Circle(r) = s { (r * 2.0) as int } else { 0 }
}
"#;

#[test]
fn payload_enums_are_heap_objects() {
    assert_eq!(float(run(SHAPES, "total", &[])), 0.0 + 12.0 + 12.0 + 5.0);
    assert_eq!(run(SHAPES, "labels", &[]), 500);
    assert_eq!(run(SHAPES, "if_let_variant", &[]), 5);
}

#[test]
fn match_on_ints_strings_bools_and_ranges() {
    let src = r#"
fn bucket(n: int) -> int {
    match n {
        0 => 100,
        1 | 2 | 3 => 200,
        4..=9 => 300,
        -5..=-1 => 400,
        x if x > 1000 => 500,
        _ => 600,
    }
}
fn word(s: string) -> int {
    match s {
        "one" => 1,
        "two" => 2,
        _ => 0,
    }
}
fn flag(a: bool, b: bool) -> int {
    match (a, b) {
        (true, true) => 3,
        (true, false) => 2,
        (false, true) => 1,
        (false, false) => 0,
    }
}
fn strings() -> int { word("one") * 100 + word("two") * 10 + word("x") }
"#;
    for (n, want) in [
        (0, 100),
        (2, 200),
        (7, 300),
        (-3, 400),
        (5000, 500),
        (50, 600),
    ] {
        assert_eq!(run(src, "bucket", &[n as u64]), want, "bucket({n})");
    }
    assert_eq!(run(src, "strings", &[]), 120);
    assert_eq!(run(src, "flag", &[1, 0]), 2);
    assert_eq!(run(src, "flag", &[0, 1]), 1);
}

#[test]
fn match_on_options_binds_and_nests() {
    let src = r#"
struct Node { value: int, next: Node? }
fn sum(n: Node?) -> int {
    match n {
        Some(node) => node.value + sum(node.next),
        None => 0,
    }
}
fn make() -> int {
    let c = Node { value: 3, next: none }
    let b = Node { value: 2, next: Some(c) }
    let a = Node { value: 1, next: Some(b) }
    sum(Some(a))
}
fn prim(x: int?) -> int {
    match x {
        Some(0) => 100,
        Some(v) => v,
        None => -1,
    }
}
fn prims() -> int { prim(Some(0)) + prim(Some(7)) + prim(none) }
"#;
    assert_eq!(run(src, "make", &[]), 6);
    assert_eq!(run(src, "prims", &[]), 106);
}

#[test]
fn recursive_enums_build_and_fold_trees() {
    let src = r#"
enum Expr { Num(int), Add(Expr, Expr), Mul(Expr, Expr), Neg(Expr) }
fn eval(e: Expr) -> int {
    match e {
        Expr::Num(n) => n,
        Expr::Add(a, b) => eval(a) + eval(b),
        Expr::Mul(a, b) => eval(a) * eval(b),
        Expr::Neg(a) => -eval(a),
    }
}
fn go() -> int {
    let e = Expr::Add(Expr::Mul(Expr::Num(6), Expr::Num(7)), Expr::Neg(Expr::Num(2)))
    eval(e)
}
"#;
    assert_eq!(run(src, "go", &[]), 40);
}

#[test]
fn tuples_build_read_and_destructure() {
    let src = r#"
fn pair() -> (int, string) { (7, "seven") }
fn first() -> int { let p = pair(); p.0 }
fn second() -> int { let p = pair(); p.1.len() }
fn swap(p: (int, float)) -> (float, int) { (p.1, p.0) }
fn nested() -> int {
    let t = ((1, 2), (3, 4))
    t.0.0 + t.0.1 * 10 + t.1.0 * 100 + t.1.1 * 1000
}
fn matched() -> int {
    match (3, "x") {
        (3, "y") => 1,
        (3, s) => s.len() + 10,
        _ => 0,
    }
}
fn mutate() -> int {
    var t = (1, 2)
    t.0 = 40
    t.1 += 2
    t.0 + t.1
}
fn swapped() -> float { let s = swap((1, 2.5)); s.0 + s.1 as float }
"#;
    assert_eq!(run(src, "first", &[]), 7);
    assert_eq!(run(src, "second", &[]), 5);
    assert_eq!(run(src, "nested", &[]), 4321);
    assert_eq!(run(src, "matched", &[]), 11);
    assert_eq!(run(src, "mutate", &[]), 44);
    assert_eq!(float(run(src, "swapped", &[])), 3.5);
}

const RESULTS: &str = r#"
fn parse(n: int) -> Result<int, string> {
    if n < 0 { return Err("negative") }
    Ok(n * 2)
}
fn twice(n: int) -> Result<int, string> {
    let a = parse(n)?
    let b = parse(a)?
    Ok(a + b)
}
fn unit_ok(n: int) -> Result<(), string> {
    if n == 0 { Err("zero") } else { Ok(()) }
}
fn chain(n: int) -> Result<int, string> {
    unit_ok(n)?
    Ok(n)
}
fn run_twice(n: int) -> int {
    match twice(n) {
        Ok(v) => v,
        Err(e) => -e.len(),
    }
}
fn run_chain(n: int) -> int {
    match chain(n) { Ok(v) => v, Err(_) => -1 }
}
fn first_even(a: int?, b: int?) -> int? {
    let x = a?
    let y = b?
    if (x + y) % 2 == 0 { Some(x + y) } else { none }
}
fn opt(a: int?, b: int?) -> int { first_even(a, b) ?? -1 }
fn opt_some(a: int, b: int) -> int { first_even(Some(a), Some(b)) ?? -1 }
fn opt_none(a: int) -> int { first_even(Some(a), none) ?? -1 }
"#;

#[test]
fn result_and_the_question_mark() {
    assert_eq!(run(RESULTS, "run_twice", &[5]), 30);
    // `negative` has 8 letters
    assert_eq!(run(RESULTS, "run_twice", &[-4i64 as u64]), -8);
    assert_eq!(run(RESULTS, "run_chain", &[9]), 9);
    assert_eq!(run(RESULTS, "run_chain", &[0]), -1);
}

#[test]
fn question_mark_on_options() {
    assert_eq!(run(RESULTS, "opt_some", &[1, 3]), 4);
    assert_eq!(run(RESULTS, "opt_some", &[1, 2]), -1);
    assert_eq!(run(RESULTS, "opt_none", &[1]), -1);
}

#[test]
fn result_methods() {
    let src = r#"
fn mk(n: int) -> Result<int, string> { if n > 0 { Ok(n) } else { Err("no") } }
fn a() -> int { if mk(3).is_ok() { 1 } else { 0 } }
fn b() -> int { if mk(0).is_err() { 1 } else { 0 } }
fn c() -> int { mk(0).unwrap_or(42) + mk(5).unwrap_or(0) }
fn d() -> int { mk(7).unwrap() }
fn bad() -> int { mk(0).unwrap() }
"#;
    assert_eq!(run(src, "a", &[]), 1);
    assert_eq!(run(src, "b", &[]), 1);
    assert_eq!(run(src, "c", &[]), 47);
    assert_eq!(run(src, "d", &[]), 7);
    assert_eq!(trap(src, "bad", &[]), Trap::ErrUnwrap);
}

// ---- diagnostics ------------------------------------------------------------------------

#[test]
fn non_exhaustive_matches_name_the_missing_case() {
    let src = r#"
enum Mood { Idle, Chasing, Searching }
fn f(m: Mood) -> int { match m { Mood::Idle => 1, Mood::Chasing => 2 } }
"#;
    has_error(src, "E0180", "Mood::Searching");
    has_error(
        "fn f(x: int?) -> int { match x { Some(_) => 1 } }",
        "E0180",
        "none",
    );
    has_error(
        "fn f(a: bool, b: bool) -> int { match (a, b) { (true, _) => 1, (false, true) => 2 } }",
        "E0180",
        "(false, false)",
    );
    has_error(
        "fn f(n: int) -> int { match n { 0 => 1, 1..=5 => 2 } }",
        "E0180",
        "_",
    );
    has_error(
        r#"enum S { A(int), B(bool) }
fn f(s: S) -> int { match s { S::A(_) => 1, S::B(true) => 2 } }"#,
        "E0180",
        "S::B(false)",
    );
}

#[test]
fn unreachable_arms_and_bad_patterns_are_errors() {
    let src = r#"
enum Mood { Idle, Chasing }
fn f(m: Mood) -> int { match m { _ => 0, Mood::Idle => 1 } }
"#;
    has_error(src, "E0181", "unreachable");
    has_error(
        "enum Mood { Idle } fn f(m: Mood) -> int { match m { Mood::Idel => 1 } }",
        "E0185",
        "no variant `Idel`",
    );
    has_error(
        "enum S { A(int, int) } fn f(s: S) -> int { match s { S::A(x) => x } }",
        "E0187",
        "2 field(s)",
    );
    has_error(
        "fn f(n: int) -> int { match n { true => 1, _ => 0 } }",
        "E0187",
        "bool",
    );
    has_error(
        "enum Mood { Idle } fn f() -> Mood { Mood::Idle(1) }",
        "E0130",
        "takes 0 arguments",
    );
}

#[test]
fn question_mark_misuse_is_explained() {
    has_error(
        "fn p() -> Result<int, string> { Ok(1) } fn f() -> int { p()? }",
        "E0182",
        "returns a `Result`",
    );
    has_error(
        "fn p() -> Result<int, string> { Ok(1) } fn f() -> Result<int, int> { let a = p()?; Ok(a) }",
        "E0182",
        "cannot convert",
    );
    has_error(
        "fn f() -> int { let a = Ok(1); 0 }",
        "E0155",
        "cannot infer",
    );
}

#[test]
fn payload_enums_do_not_compare_with_equals() {
    has_error(
        "enum S { A(int) } fn f(a: S, b: S) -> bool { a == b }",
        "E0106",
        "carries data",
    );
}
