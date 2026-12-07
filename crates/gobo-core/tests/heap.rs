//! L1 heap objects: structs with rc fields, `T?`, strings, lists of anything, copy-on-write,
//! leak accounting and the iterative drop of very long chains.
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

fn vm_for(src: &str, limits: Limits) -> Vm {
    let prog = match compile_source(src, &[]) {
        Ok(p) => p,
        Err(d) => panic!("{}", gobo_core::render_diagnostics("t.gobo", src, &d)),
    };
    Vm::new(Arc::new(prog), vec![], limits).unwrap()
}

/// Run `name(args)` under every dispatcher, assert that no object leaks, return the slots.
fn run(src: &str, name: &str, args: &[u64], nret: usize) -> Vec<u64> {
    let mut all = Vec::new();
    for d in dispatchers() {
        let before = live_objects();
        {
            let mut vm = vm_for(src, Limits::default());
            vm.set_dispatch(d);
            let id = vm.program().func_index(name).unwrap();
            let mut ret = vec![0u64; nret];
            unsafe { vm.call(std::ptr::null_mut(), id, args, &mut ret).unwrap() };
            all.push(ret);
        }
        assert_eq!(live_objects(), before, "objects leaked under {d:?}");
    }
    for r in &all[1..] {
        assert_eq!(r, &all[0], "dispatchers disagree");
    }
    all.remove(0)
}

fn trap(src: &str, name: &str, args: &[u64]) -> Trap {
    let mut traps = Vec::new();
    for d in dispatchers() {
        let before = live_objects();
        {
            let mut vm = vm_for(src, Limits::default());
            vm.set_dispatch(d);
            let id = vm.program().func_index(name).unwrap();
            let e = unsafe { vm.call(std::ptr::null_mut(), id, args, &mut [0u64; 1]) }
                .expect_err("expected a trap");
            traps.push(e.trap().unwrap());
        }
        assert_eq!(
            live_objects(),
            before,
            "objects leaked after a trap under {d:?}"
        );
    }
    assert!(traps.windows(2).all(|w| w[0] == w[1]));
    traps[0]
}

const TREES: &str = r#"
struct Node { left: Node?, right: Node? }

fn bottom_up(depth: int) -> Node {
    if depth > 0 {
        Node { left: Some(bottom_up(depth - 1)), right: Some(bottom_up(depth - 1)) }
    } else {
        Node { left: none, right: none }
    }
}

fn check(t: Node) -> int {
    if let Some(l) = t.left {
        1 + check(l) + check(t.right.unwrap())
    } else {
        1
    }
}

fn count(depth: int) -> int { check(bottom_up(depth)) }
"#;

#[test]
fn binary_tree_builds_checks_and_frees() {
    // a complete tree of depth d has 2^(d+1) - 1 nodes
    assert_eq!(run(TREES, "count", &[0], 1), vec![1]);
    assert_eq!(run(TREES, "count", &[4], 1), vec![31]);
    assert_eq!(run(TREES, "count", &[12], 1), vec![8191]);
}

#[test]
fn a_million_node_chain_is_dropped_without_recursion() {
    // a linked list of 1,000,000 nodes: dropping it recursively would overflow the native stack
    let src = r#"
struct Link { next: Link?, v: int }

fn build(n: int) -> Link? {
    var head: Link? = none
    var i = 0
    while i < n {
        head = Some(Link { next: head, v: i })
        i += 1
    }
    head
}

fn len(h: Link?) -> int {
    var n = 0
    var cur = h
    while cur.is_some() { n += 1; cur = cur.unwrap().next }
    n
}

fn main(n: int) -> int {
    let chain = build(n)
    len(chain)
}
"#;
    let big = std::thread::Builder::new()
        // a small native stack on purpose: a recursive drop of 1M nodes needs ~100 MB
        .stack_size(512 * 1024)
        .spawn(move || run(src, "main", &[1_000_000], 1))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(big, vec![1_000_000]);
}

#[test]
fn heap_struct_fields_strings_and_copy_on_write() {
    let src = r#"
struct Player { name: string, hp: int, tags: [string] }

fn make() -> Player { Player { name: "ada", hp: 10, tags: ["a", "b"] } }

fn cow() -> int {
    let a = make()
    var b = a                  // shares the object
    b.hp = 99                  // copy-on-write: a keeps its value
    b.name = b.name + "!"
    b.tags.push("c")
    if a.hp == 10 and b.hp == 99 and a.tags.len() == 2 and b.tags.len() == 3 and a.name != b.name {
        a.name.len() * 100 + b.name.len()
    } else {
        -1
    }
}
"#;
    assert_eq!(run(src, "cow", &[], 1), vec![(3 * 100 + 4) as u64]);
}

#[test]
fn strings_interpolation_and_equality() {
    let src = r#"
fn f(n: int) -> int {
    let s = "hp: {n}, ok: {n > 3}, half: {n as float / 2.0}"
    if s == "hp: 7, ok: true, half: 3.5" { s.len() } else { -1 }
}
"#;
    assert_eq!(run(src, "f", &[7], 1), vec![26]);
}

#[test]
fn lists_of_strings_structs_and_lists_with_nested_assignment() {
    let src = r#"
struct Cell { n: int, label: string }
struct Grid { cells: [Cell], names: [string] }

fn f() -> int {
    var g = Grid { cells: [Cell { n: 1, label: "a" }, Cell { n: 2, label: "b" }], names: ["x"] }
    let snapshot = g
    g.cells[1].n = 40
    g.cells[0].label = "zz"
    g.names.push("y")
    var total = 0
    for c in g.cells { total += c.n }
    for c in snapshot.cells { total += c.n * 1000 }
    total + g.names.len() * 100000 + g.cells[0].label.len() * 10000000
}
"#;
    // g.cells: 1 + 40 = 41; snapshot untouched: (1 + 2) * 1000 = 3000; names 2 * 100000; "zz" 2 * 1e7
    assert_eq!(
        run(src, "f", &[], 1),
        vec![41 + 3000 + 200_000 + 20_000_000]
    );
}

#[test]
fn nested_lists_and_list_of_options() {
    let src = r#"
fn f() -> int {
    var rows: [[int]] = []
    var i = 0
    while i < 3 {
        var row: [int] = []
        var j = 0
        while j <= i { row.push(i * 10 + j); j += 1 }
        rows.push(row)
        i += 1
    }
    rows[2].push(99)
    rows[0][0] = 5
    var sum = 0
    for r in rows { for x in r { sum += x } }
    sum
}
"#;
    // rows: [5], [10, 11], [20, 21, 22, 99] -> 5 + 21 + 162 = 188
    assert_eq!(run(src, "f", &[], 1), vec![188]);
}

#[test]
fn option_forms() {
    let src = r#"
struct Box { v: int }
fn pick(flag: bool) -> Box? { if flag { Some(Box { v: 7 }) } else { none } }
fn f() -> int {
    let a = pick(true)
    let b = pick(false)
    let p: int? = Some(5)
    let q: int? = none
    var r = 0
    if a != none { r += 1 }
    if b == none { r += 10 }
    if let Some(x) = a { r += x.v * 100 }
    r += (p ?? 0) * 1000 + (q ?? 0 - 1) * 10000
    if q.is_none() and p.is_some() { r += 100000 }
    r
}
fn unwrap_none() -> int { let b = pick(false); b.unwrap().v }
"#;
    assert_eq!(
        run(src, "f", &[], 1),
        vec![(1 + 10 + 700 + 5000 - 10000 + 100000) as i64 as u64]
    );
    assert_eq!(trap(src, "unwrap_none", &[]), Trap::NoneUnwrap);
}

#[test]
fn shared_structure_survives_mutation_of_one_owner() {
    let src = r#"
struct Inner { xs: [int] }
struct Outer { inner: Inner, tag: int }
fn f() -> int {
    var a = Outer { inner: Inner { xs: [1, 2, 3] }, tag: 0 }
    var b = a
    a.inner.xs[0] = 100
    b.inner.xs.push(4)
    b.tag = 7
    a.inner.xs[0] + a.inner.xs.len() * 10 + b.inner.xs[0] * 1000 + b.inner.xs.len() * 100000 + b.tag * 10000000 + a.tag
}
"#;
    // a.xs = [100, 2, 3]; b.xs = [1, 2, 3, 4]
    assert_eq!(
        run(src, "f", &[], 1),
        vec![100 + 30 + 1000 + 400_000 + 70_000_000]
    );
}

#[test]
fn traps_release_heap_values() {
    let src = r#"
struct Holder { items: [string] }
fn boom(n: int) -> int {
    var h = Holder { items: ["a", "b"] }
    h.items.push("c")
    h.items[n].len()
}
"#;
    assert_eq!(trap(src, "boom", &[7]), Trap::IndexOutOfBounds);
}

#[test]
fn recursive_structs_without_an_option_are_infinite() {
    let src = "struct A { a: A }\nfn f() -> int { 0 }";
    let d = compile_source(src, &[]).unwrap_err();
    assert!(d.iter().any(|d| d.code == "E0123"), "{d:?}");
}

#[test]
fn lists_of_multi_slot_values_use_a_stride() {
    let src = r#"
use math::Vec3
struct P { pos: Vec3, w: float }
struct Path { pts: [Vec3], ps: [P] }

fn f() -> float {
    var pts = [Vec3::new(1, 2, 3), Vec3::new(4, 5, 6)]
    pts.push(Vec3::new(7, 8, 9))
    pts[1] = Vec3::new(40, 50, 60)
    pts[0].y = 20.0
    var ps = [P { pos: Vec3::new(0, 0, 0), w: 1.0 }]
    ps.push(P { pos: Vec3::new(1, 1, 1), w: 2.0 })
    ps[0].w = 10.0
    ps[1].pos.z = 9.0
    var holder = Path { pts: pts, ps: ps }
    holder.pts.push(Vec3::new(100, 100, 100))
    holder.ps[0].pos = Vec3::new(5, 5, 5)
    var sum = 0.0
    for p in holder.pts { sum += p.x + p.y + p.z }
    for q in holder.ps { sum += q.w + q.pos.x + q.pos.y + q.pos.z }
    sum + holder.pts.len() as float * 1000.0 + holder.ps.len() as float * 10000.0
}
"#;
    // pts: (1,20,3)=24, (40,50,60)=150, (7,8,9)=24, (100,100,100)=300 -> 498
    // ps: (5,5,5) w 10 -> 25, (1,1,9) w 2 -> 13 -> 38 ; lens 4 and 2
    let got = f64::from_bits(run(src, "f", &[], 1)[0]);
    assert_eq!(got, 498.0 + 38.0 + 4000.0 + 20000.0);
}

#[test]
fn operands_are_evaluated_left_to_right_even_when_the_right_side_changes_a_local() {
    let src = r#"
fn f() -> int {
    var x = 1
    let a = x + { x = 5; x }       // 1 + 5
    var y = 10
    let b = if y < { y = 100; 50 } { y } else { -1 }   // 10 < 50, then y is 100
    a * 1000 + b
}
"#;
    assert_eq!(run(src, "f", &[], 1), vec![6 * 1000 + 100]);
}

// ---- the heap budget (L1b, bead .30) ------------------------------------------------------

fn budget_limits(bytes: usize) -> Limits {
    Limits {
        heap_bytes: bytes,
        ..Limits::default()
    }
}

#[test]
fn a_call_that_builds_too_much_traps_and_frees_what_it_built() {
    let src = r#"
fn lists() -> int {
    var xs: [int] = []
    var i = 0
    while i < 10000000 { xs.push(i); i += 1 }
    xs.len()
}
fn strings() -> int {
    var s = "xxxxxxxx"
    while true { s = s + s }
    0
}
fn nodes() -> int {
    var xs: [[int]] = []
    var i = 0
    while i < 1000000 { xs.push([i, i, i]); i += 1 }
    xs.len()
}
"#;
    for name in ["lists", "strings", "nodes"] {
        let before = live_objects();
        {
            let mut vm = vm_for(src, budget_limits(1 << 20));
            let id = vm.program().func_index(name).unwrap();
            let e = unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut [0u64; 1]) }.unwrap_err();
            assert_eq!(e.trap(), Some(Trap::OutOfMemory), "{name}");
            assert_eq!(vm.leaked_bytes(), 0, "{name}: a trap unwinds everything");
        }
        assert_eq!(live_objects(), before, "{name} leaked");
    }
}

#[test]
fn a_modest_call_fits_a_modest_budget_again_and_again() {
    let src = r#"
fn go() -> int {
    var xs: [int] = []
    for i in 0..1000 { xs.push(i) }
    xs.len()
}
"#;
    let mut vm = vm_for(src, budget_limits(256 << 10));
    let id = vm.program().func_index("go").unwrap();
    for _ in 0..200 {
        let mut ret = [0u64; 1];
        unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut ret).unwrap() };
        assert_eq!(ret[0], 1000);
    }
    assert_eq!(vm.leaked_bytes(), 0, "freed lists are not charged again");
}

/// A reference cycle needs hand-written bytecode (the compiler's values are acyclic): the VM
/// charges what a call leaves behind against its later calls, so a leaking program runs out of
/// budget instead of exhausting the process.
#[test]
fn leaked_cycles_are_bounded_by_the_budget() {
    use gobo_core::bytecode::{Function, Op, Program, abc};
    use gobo_core::ty::Ty;
    let code = vec![
        abc(Op::ObjNew, 0, 1, 0),   // r0 = a one-field object
        abc(Op::RcCopy, 1, 0, 0),   // r1 = r0 (count 2)
        abc(Op::ObjInitR, 0, 0, 1), // r0.field = r1: the object holds itself
        abc(Op::Ret, 0, 0, 0),      // the frame releases r0: the count falls to 1, never to 0
    ];
    let n = code.len();
    let prog = Program {
        funcs: vec![Function {
            name: "leak".into(),
            code,
            consts: vec![],
            spans: vec![0; n],
            param_tys: vec![],
            ret_ty: Ty::Unit,
            ret_rc: false,
            param_slots: 0,
            ret_slots: 0,
            prim_regs: 4,
            rc_params: 0,
            rc_locals: 2,
            rc_regs: 6,
            closure_sig: None,
            may_yield: false,
            self_stride: 0,
            locals: vec![],
        }],
        host: vec![],
        structs: vec![],
        tab: Default::default(),
        strings: vec![],
        ecs: Default::default(),
        asset_deps: vec![],
        prelude_fns: 0,
    };
    let before = live_objects();
    let mut vm = Vm::new(Arc::new(prog), vec![], budget_limits(200)).unwrap();
    let mut outcomes = Vec::new();
    for _ in 0..20 {
        outcomes.push(unsafe { vm.call(std::ptr::null_mut(), 0, &[], &mut []) });
    }
    let ok = outcomes.iter().filter(|r| r.is_ok()).count();
    assert!((1..20).contains(&ok), "some calls fit the budget: {ok}");
    let last = outcomes.last().unwrap().as_ref().unwrap_err();
    assert_eq!(last.trap(), Some(Trap::OutOfMemory));
    let leaked = vm.leaked_bytes();
    assert!(
        leaked > 0 && leaked <= 200,
        "the leak stays within the budget: {leaked}"
    );
    // the deliberate leak is not a leak of the test suite
    gobo_core::vm::reset_live_objects(before);
}
