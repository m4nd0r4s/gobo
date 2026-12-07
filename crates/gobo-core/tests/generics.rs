//! L1b: closures (capture by value), generic functions (monomorphized), `impl` blocks and traits,
//! and the list helpers of the prelude that are written with them.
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
fn closures_capture_by_value_and_are_called_like_functions() {
    let src = r#"
fn apply(f: fn(int) -> int, x: int) -> int { f(x) }
fn adder(n: int) -> fn(int) -> int { |x| x + n }
fn go() -> int {
    let base = 100
    let f = |x: int| x * 2 + base
    var counter = 5
    let g = |x: int| x + counter
    counter = 1000          // the closure kept its own copy
    apply(f, 3) + g(1) + adder(7)(8)
}
"#;
    // f(3) = 106, g(1) = 6, adder(7)(8) = 15
    assert_eq!(run(src, "go", &[]), 127);
}

#[test]
fn closures_capture_strings_lists_and_structs_and_nest() {
    let src = r#"
struct P { x: int, label: string }
fn go() -> int {
    let p = P { x: 4, label: "abc" }
    let xs = [1, 2, 3]
    let total = |k: int| p.x * k + p.label.len() + xs.len()
    let outer = |k: int| {
        let inner = |j: int| total(j) + k
        inner(2)
    }
    outer(10)
}
"#;
    // total(2) = 8 + 3 + 3 = 14, + 10
    assert_eq!(run(src, "go", &[]), 24);
}

#[test]
fn closures_in_lists_and_fields() {
    let src = r#"
struct Op { name: string, f: fn(int, int) -> int }
fn go() -> int {
    let ops = [Op { name: "add", f: |a, b| a + b }, Op { name: "mul", f: |a, b| a * b }]
    var t = 0
    for o in ops { t += o.f(3, 4) + o.name.len() }
    let fs: [fn(int) -> int] = [|x| x + 1, |x| x * x]
    t + fs[0](5) + fs[1](5)
}
"#;
    // add: 7 + 3, mul: 12 + 3, then 6 + 25
    assert_eq!(run(src, "go", &[]), 10 + 15 + 6 + 25);
}

#[test]
fn assigning_a_captured_variable_is_an_error() {
    has_error(
        "fn go() -> int { var n = 1; let f = |x: int| { n = x; n }; f(2) }",
        "E0199",
        "captures it by value",
    );
    has_error(
        "fn go() -> int { let f = |x| x; 0 }",
        "E0191",
        "cannot infer the type of the closure parameter",
    );
}

#[test]
fn the_list_helpers_use_generics_and_closures() {
    let src = r#"
fn go() -> int {
    let xs = [5, 3, 8, 1]
    let doubled = xs.map(|x| x * 2)
    let big = doubled.filter(|x| x > 6)
    let total = xs.fold(0, |a, x| a + x)
    let words = xs.map(|x| "n{x}")
    var n = 0
    if xs.any(|x| x == 8) { n += 1 }
    if xs.all(|x| x > 0) { n += 10 }
    if xs.contains(3) { n += 100 }
    n + big.len() * 1000 + total * 10000 + words.len() * 100000 + xs.index_of(8) * 1000000 + xs.sum() * 10000000
}
"#;
    // n = 111, big = [10, 16] -> 2, total = 17, words = 4, index_of(8) = 2, sum = 17
    assert_eq!(
        run(src, "go", &[]),
        111 + 2 * 1000 + 17 * 10000 + 4 * 100000 + 2 * 1000000 + 17 * 10000000
    );
}

#[test]
fn sorting_reversing_and_ranges() {
    let src = r#"
use math
struct Item { name: string, cost: int }
fn go() -> int {
    let items = [Item { name: "c", cost: 30 }, Item { name: "a", cost: 10 }, Item { name: "b", cost: 20 }]
    let sorted = items.sorted_by(|i| i.cost)
    let rev = math::range(4).reversed()
    sorted[0].cost + sorted[2].cost * 100 + rev[0] * 10000 + rev[3] * 100000
}
fn first() -> int {
    let xs = [4, 5, 6]
    let f = xs.first_where(|x| x > 4)
    f ?? -1
}
"#;
    assert_eq!(run(src, "go", &[]), 10 + 3000 + 30000);
    assert_eq!(run(src, "first", &[]), 5);
}

#[test]
fn generic_functions_are_monomorphized_per_type() {
    let src = r#"
fn pair<A, B>(a: A, b: B) -> (A, B) { (a, b) }
fn first_of<A, B>(p: (A, B)) -> A { p.0 }
fn largest<T: Ord>(a: T, b: T) -> T { if a > b { a } else { b } }
fn identity<T>(x: T) -> T { x }
fn go() -> int {
    let p = pair(3, "xyz")
    let q = pair(2.5, true)
    let n = first_of(p) + identity(4)
    let f = largest(1.5, 0.5)
    let m = largest(3, 9)
    n + m + (f * 2.0) as int + identity("four").len() + first_of(q) as int
}
"#;
    // 3 + 4 + 9 + 3 + 4 + 2 = 25
    assert_eq!(run(src, "go", &[]), 25);
}

#[test]
fn generic_instances_are_shared_and_recursion_works() {
    let src = r#"
fn repeat<T>(x: T, n: int) -> [T] {
    if n == 0 { [] } else {
        var rest = repeat(x, n - 1)
        rest.push(x)
        rest
    }
}
fn go() -> int { repeat(7, 5).len() + repeat("a", 3).len() * 10 }
"#;
    assert_eq!(run(src, "go", &[]), 35);
}

#[test]
fn inference_errors_and_bounds_are_explained() {
    has_error(
        "fn none_of<T>() -> [T] { [] } fn go() -> int { let x = none_of(); 0 }",
        "E0196",
        "cannot infer the type parameter `T`",
    );
    has_error(
        "struct P { x: int } fn go() -> bool { [P { x: 1 }].contains(P { x: 1 }) }",
        "E0197",
        "does not implement `Eq`",
    );
    has_error(
        "trait Show { fn show(self) -> string } fn p<T: Show>(x: T) -> string { x.show() } fn go() -> string { p(3) }",
        "E0197",
        "does not implement `Show`",
    );
}

const SHAPES: &str = r#"
struct Rect { w: int, h: int }
impl Rect {
    fn area(self) -> int { self.w * self.h }
    fn square(n: int) -> Rect { Rect { w: n, h: n } }
    fn scaled(self, k: int) -> Rect { Rect { w: self.w * k, h: self.h * k } }
}
enum Light { Red, Green }
impl Light {
    fn next(self) -> Light { match self { Light::Red => Light::Green, Light::Green => Light::Red } }
    fn is_go(self) -> bool { self == Light::Green }
}
trait Describe {
    fn describe(self) -> string
    fn twice(self) -> string { "{self.describe()}{self.describe()}" }
}
impl Describe for Rect {
    fn describe(self) -> string { "r{self.area()}" }
}
impl Describe for Light {
    fn describe(self) -> string { if self.is_go() { "go" } else { "stop" } }
    fn twice(self) -> string { "L" }
}
fn show<T: Describe>(x: T) -> string { x.twice() }
fn methods() -> int {
    let r = Rect::square(3).scaled(2)
    r.area() + (if Light::Red.next().is_go() { 1000 } else { 0 })
}
fn traits() -> int {
    show(Rect { w: 2, h: 5 }).len() * 100 + show(Light::Green).len() * 10 + Rect { w: 1, h: 1 }.describe().len()
}
"#;

#[test]
fn impl_blocks_give_methods_and_static_functions() {
    assert_eq!(run(SHAPES, "methods", &[]), 36 + 1000);
}

#[test]
fn traits_are_checked_statically_with_default_methods() {
    // show(Rect 2x5) = "r10r10" (6), show(Green) = "L" (1), describe 1x1 = "r1" (2)
    assert_eq!(run(SHAPES, "traits", &[]), 600 + 10 + 2);
}

#[test]
fn trait_impl_errors() {
    has_error(
        "trait T { fn f(self) -> int } struct S { } impl T for S { }",
        "E0194",
        "is missing the method `f`",
    );
    has_error(
        "struct S { } impl Nope for S { }",
        "E0193",
        "cannot find trait",
    );
    has_error(
        "impl (int, int) { fn f(self) -> int { 1 } }",
        "E0192",
        "structs, enums",
    );
}

#[test]
fn closures_dispatch_through_their_type() {
    let src = r#"
fn go() -> int {
    let fs = [|x: int| x + 1, |x: int| x * 3]
    var t = 0
    var i = 0
    while i < fs.len() {
        t += fs[i](10)
        i += 1
    }
    t
}
fn deep(n: int, f: fn(int) -> int) -> int {
    if n == 0 { f(0) } else { deep(n - 1, |x| f(x) + 1) }
}
fn nested() -> int { deep(50, |x| x) }
"#;
    assert_eq!(run(src, "go", &[]), 11 + 30);
    assert_eq!(run(src, "nested", &[]), 50);
}
