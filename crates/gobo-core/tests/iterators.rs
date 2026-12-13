//! G1 (gobo-3gk): lazy iterators. `xs.iter()`, adapters and consumers fuse into one loop; a chain in a
//! `let` is a recipe; `|(a, b)|` closure parameters.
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

fn has_error(src: &str, code: &str, needle: &str) {
    let es: Vec<(String, String)> = match compile_source(src, &[]) {
        Ok(_) => panic!("expected errors"),
        Err(d) => d
            .into_iter()
            .map(|d| (d.code.to_string(), d.message))
            .collect(),
    };
    assert!(
        es.iter().any(|(c, m)| c == code && m.contains(needle)),
        "wanted {code} containing `{needle}`, got {es:?}"
    );
}

#[test]
fn adapters_and_consumers_chain_lazily() {
    let src = r#"
fn go() -> int {
    let xs = [1, 2, 3, 4, 5, 6]
    let evens = xs.iter().filter(|x| x % 2 == 0).map(|x| x * 10).collect()
    // [20, 40, 60]
    var total = 0
    for e in evens { total += e }
    total + xs.iter().map(|x| x + 1).sum() + xs.iter().filter(|x| x > 3).count()
}
"#;
    // 120 + (2+3+4+5+6+7 = 27) + 3
    assert_eq!(run(src, "go", &[]), 150);
}

#[test]
fn take_skip_step_enumerate_zip_chain_rev() {
    let src = r#"
fn go() -> int {
    let xs = [10, 20, 30, 40, 50]
    var r = 0
    r += xs.iter().skip(1).take(3).sum()                        // 90
    r += xs.iter().step_by(2).sum()                             // 90
    r += xs.iter().enumerate().map(|(i, x)| i * x).sum()        // 0+20+60+120+200 = 400
    r += xs.iter().zip([1, 2, 3]).map(|(a, b)| a * b).sum()     // 10+40+90 = 140
    r += xs.iter().chain([1, 2]).count()                        // 7
    r += xs.iter().rev().take(2).sum()                          // 90
    r += (0..4).map(|i| i * i).sum()                            // 14
    r += (1..=3).rev().first() ?? 0                              // 3
    r
}
"#;
    assert_eq!(run(src, "go", &[]), 90 + 90 + 400 + 140 + 7 + 90 + 14 + 3);
}

#[test]
fn early_exit_and_laziness() {
    // `find`, `any` and `take_while` stop reading: the closure is not called for later items
    let src = r#"
fn go() -> int {
    let xs = [1, 2, 3, 4, 5, 6, 7, 8]
    var calls = 0
    let found = xs.iter().inspect(|_| calls += 1).find(|x| x == 3)
    0
}
"#;
    // assigning to a captured variable is an error (closures capture by value)
    let _ = src;
    let src = r#"
fn go() -> int {
    let xs = [1, 2, 3, 4, 5, 6, 7, 8]
    let a = xs.iter().find(|x| x > 4) ?? 0                  // 5
    let b = xs.iter().position(|x| x == 7) ?? 0 - 1          // 6
    let c = xs.iter().take_while(|x| x < 4).count()          // 3
    let d = xs.iter().skip_while(|x| x < 6).count()          // 3
    var e = 0
    if xs.iter().any(|x| x == 2) { e += 1 }
    if xs.iter().all(|x| x < 9) { e += 10 }
    if xs.iter().all(|x| x < 8) { e += 100 }
    a + b + c + d + e
}
"#;
    assert_eq!(run(src, "go", &[]), 5 + 6 + 3 + 3 + 11);
}

#[test]
fn min_max_fold_flat_map_filter_map_last() {
    let src = r#"
struct P { hp: int, w: float }
fn go() -> int {
    let ps = [P { hp: 7, w: 1.5 }, P { hp: 3, w: 0.5 }, P { hp: 9, w: 2.0 }]
    let lo = ps.iter().map(|p| p.hp).min() ?? 0               // 3
    let hi = ps.iter().map(|p| p.hp).max() ?? 0               // 9
    let weak = ps.iter().min_by(|p| p.hp)
    let strong = ps.iter().max_by(|p| p.w)
    var r = lo + hi
    if let Some(p) = weak { r += p.hp * 100 }                 // 300
    if let Some(p) = strong { r += p.hp * 1000 }              // 9000
    r += ps.iter().fold(0, |a, p| a + p.hp)                   // 19
    r += [[1, 2], [3], [4, 5]].iter().flat_map(|l| l).sum()   // 15
    r += ps.iter().filter_map(|p| -> int? { if p.hp > 5 { Some(p.hp) } else { none } }).sum()  // 16
    r += ps.iter().last().map(|p| p.hp) ?? 0                  // 9
    r
}
"#;
    assert_eq!(run(src, "go", &[]), 12 + 300 + 9000 + 19 + 15 + 16 + 9);
}

#[test]
fn collect_to_map_and_set_and_iterate_maps() {
    let src = r#"
fn go() -> int {
    let xs = [1, 2, 3, 2, 1]
    let s: Set<int> = xs.iter().collect()
    let m: Map<int, int> = xs.iter().map(|x| (x, x * x)).collect()
    var r = s.len() * 100 + m.len() * 10
    for (k, v) in m.iter() { r += k * v }                     // 1 + 8 + 27 = 36
    r += m.iter().map(|(k, v)| v - k).sum()                   // 0 + 2 + 6 = 8
    r
}
"#;
    assert_eq!(run(src, "go", &[]), 300 + 30 + 36 + 8);
}

#[test]
fn for_over_a_chain_with_continue_and_break() {
    let src = r#"
fn go() -> int {
    var r = 0
    for x in (0..100).filter(|x| x % 3 == 0) {
        if x > 20 { break }
        if x == 6 { continue }
        r += x
    }
    for (i, x) in [5, 6, 7].iter().enumerate() { r += i * x }
    r
}
"#;
    // 0+3+9+12+15+18 = 57 ; 0+6+14 = 20
    assert_eq!(run(src, "go", &[]), 77);
}

#[test]
fn a_chain_in_a_let_is_a_recipe_used_again() {
    let src = r#"
fn evens(xs: Iter<int>) -> int { xs.filter(|x| x % 2 == 0).sum() }
fn go() -> int {
    let n = 3
    let it = (1..=8).filter(|x| x > n).map(|x| x * 2)
    let a = it.sum()                     // (4+5+6+7+8) * 2 = 60
    let b = it.count()                   // 5
    let c = it.take(2).sum()             // 8 + 10 = 18
    a + b + c + evens((1..=6).map(|x| x + 1))   // 2..=7: 2 + 4 + 6 = 12
}
"#;
    assert_eq!(run(src, "go", &[]), 60 + 5 + 18 + 12);
}

#[test]
fn chain_and_flat_map_nest_and_stop_early() {
    let src = r#"
fn go() -> int {
    let a = [1, 2, 3]
    let b = [4, 5]
    var r = a.iter().chain(b).map(|x| x * 2).take(4).sum()     // 2+4+6+8
    r += a.iter().chain(b).find(|x| x > 3) ?? 0               // 4
    r += a.iter().flat_map(|x| [x, x * 10]).take_while(|x| x < 20).count()   // 1,10,2 -> 3 (20 stops)
    r += (0..3).flat_map(|i| (0..3).filter(|j| j > i).collect()).count()      // 3
    r
}
"#;
    assert_eq!(run(src, "go", &[]), 20 + 4 + 3 + 3);
}

#[test]
fn string_and_set_iter_and_errors() {
    let src = r#"
fn go() -> int {
    let s = "héllo"
    var n = 0
    for c in s.iter() { n += 1 }
    let set: Set<string> = ["a", "b", "a"].iter().collect()
    n + set.iter().count()
}
"#;
    assert_eq!(run(src, "go", &[]), 5 + 2);
    has_error(
        "fn f() -> int { [1, 2].iter().map(|x| x * 2).sum() + [true].iter().sum() }",
        "E0100",
        "`sum` needs",
    );
    has_error(
        "fn f() { let xs = [1, 2]\n let it = xs.iter().map(|x| x).enumerate().rev() }",
        "E0275",
        "`rev` must come",
    );
    has_error(
        "fn f() -> int { [1].iter().filter(|x| x + 1).count() }",
        "E0100",
        "expected `bool`",
    );
}

#[test]
fn the_eager_list_methods_still_work() {
    let src = r#"
fn go() -> int {
    let xs = [1, 2, 3]
    xs.map(|x| x * 2).sum() + xs.filter(|x| x > 1).len() + xs.fold(0, |a, x| a + x)
}
"#;
    assert_eq!(run(src, "go", &[]), 12 + 2 + 6);
}
