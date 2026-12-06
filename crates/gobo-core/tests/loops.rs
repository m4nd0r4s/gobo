//! L2 (`gobo-i2v.35`): `break`, `continue`, `loop`, `while let`, `let .. else` and destructuring
//! `let`. Every program runs under both dispatchers with leak accounting.
use gobo_core::compile_source;
use gobo_core::vm::{Dispatch, Limits, Vm, live_objects};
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

#[test]
fn break_and_continue_in_while_for_and_loop() {
    let src = "
fn a(n: int) -> int {
    var s = 0
    var i = 0
    while i < n {
        i += 1
        if i % 2 == 0 { continue }
        if i > 15 { break }
        s += i
    }
    s
}
fn b(n: int) -> int {
    var s = 0
    for i in 0..n {
        if i % 3 == 0 { continue }   // the increment still runs
        if i == 20 { break }
        s += i
    }
    s
}
fn c() -> int {
    var i = 0
    loop {
        i += 1
        if i == 7 { break }
    }
    i
}
fn d() -> int {
    var s = 0
    for i in 0..4 {
        for j in 0..4 {
            if j == 2 { break }      // leaves only the inner loop
            if i == 1 { continue }
            s += 10 * i + j
        }
    }
    s
}
";
    assert_eq!(run(src, "a", &[100]), 1 + 3 + 5 + 7 + 9 + 11 + 13 + 15);
    assert_eq!(
        run(src, "b", &[100]),
        (1..20).filter(|i| i % 3 != 0).sum::<i64>()
    );
    assert_eq!(run(src, "c", &[]), 7);
    assert_eq!(run(src, "d", &[]), 1 + (20 + 21) + (30 + 31));
}

#[test]
fn a_loop_without_break_has_type_never() {
    let src = "
fn first_square_over(n: int) -> int {
    var i = 0
    loop {
        if i * i > n { return i }
        i += 1
    }
}
";
    assert_eq!(run(src, "first_square_over", &[50]), 8);
}

#[test]
fn continue_and_break_with_heap_values_do_not_leak() {
    let src = "
fn f() -> int {
    var total = 0
    for i in 0..10 {
        let s = \"item {i}\"
        let xs = [i, i + 1]
        if i % 2 == 0 { continue }
        if i == 7 { break }
        total += s.len() + xs.len()
    }
    total
}
";
    assert!(run(src, "f", &[]) > 0);
}

#[test]
fn while_let_over_an_option_and_a_pattern() {
    let src = "
fn next(i: int) -> int? { if i < 5 { Some(i * 10) } else { none } }
fn f() -> int {
    var i = 0
    var sum = 0
    while let Some(v) = next(i) {
        sum += v
        i += 1
    }
    sum
}
fn g() -> int {
    var n = 0
    var sum = 0
    while let Some(v) = next(n) {
        n += 1
        if v == 10 { continue }
        if v == 30 { break }
        sum += v
    }
    sum
}
";
    assert_eq!(run(src, "f", &[]), 10 + 20 + 30 + 40);
    assert_eq!(run(src, "g", &[]), 20);
}

#[test]
fn let_else_and_destructuring_let() {
    let src = "
struct P { a: int, b: int }
fn lookup(i: int) -> int? { if i >= 0 { Some(i + 100) } else { none } }
fn f(i: int) -> int {
    let Some(v) = lookup(i) else { return -1 }
    v + 1
}
fn g() -> int {
    let (a, b) = (3, 4)
    let (x, (y, z)) = (1, (2, 5))
    a * b + x + y * z
}
fn h() -> int {
    let P { a, b } = P { a: 6, b: 7 }
    a * b
}
fn k() -> int {
    var s = 0
    for i in 0..5 {
        let Some(v) = lookup(i - 2) else { continue }
        s += v
    }
    s
}
";
    assert_eq!(run(src, "f", &[5]), 106);
    assert_eq!(run(src, "f", &[(-3i64) as u64]), -1);
    assert_eq!(run(src, "g", &[]), 12 + 1 + 10);
    assert_eq!(run(src, "h", &[]), 42);
    assert_eq!(run(src, "k", &[]), 100 + 101 + 102);
}

fn has_error(src: &str, code: &str, needle: &str) {
    let es = match compile_source(src, &[]) {
        Ok(_) => panic!("expected errors"),
        Err(d) => d
            .into_iter()
            .map(|d| (d.code.to_string(), d.message))
            .collect::<Vec<_>>(),
    };
    assert!(
        es.iter().any(|(c, m)| c == code && m.contains(needle)),
        "wanted {code} containing `{needle}`, got {es:?}"
    );
}

#[test]
fn diagnostics() {
    has_error("fn f() { break }", "E0212", "outside of a loop");
    has_error("fn f() { continue }", "E0212", "outside of a loop");
    // a closure body is not part of the loop around it
    has_error(
        "fn f() { while true { let g = || { break }\n g() } }",
        "E0212",
        "outside of a loop",
    );
    // `else` must not fall through
    has_error(
        "fn lookup(i: int) -> int? { Some(i) }\nfn f() -> int { let Some(v) = lookup(1) else { 0 }\n v }",
        "E0213",
        "must not fall through",
    );
    // a refutable pattern without `else` is not exhaustive
    has_error(
        "fn lookup(i: int) -> int? { Some(i) }\nfn f() -> int { let Some(v) = lookup(1)\n v }",
        "E0180",
        "",
    );
}
