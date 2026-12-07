//! L1b: `Map<K, V>` and `Set<T>`: literals, methods, indexing, deterministic insertion order,
//! copy-on-write, iteration, boxed wide values, and crossing the host boundary.
use gobo_core::compile_source;
use gobo_core::schema::Value;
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

fn run(src: &str, name: &str) -> i64 {
    let mut all = Vec::new();
    for d in dispatchers() {
        let before = live_objects();
        {
            let mut vm = vm_for(src);
            vm.set_dispatch(d);
            let id = vm.program().func_index(name).unwrap();
            let mut ret = [0u64; 1];
            unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut ret).unwrap() };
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
fn maps_store_look_up_update_and_remove() {
    let src = r#"
fn go() -> int {
    var m: Map<string, int> = {}
    m.insert("a", 1)
    m.insert("b", 2)
    m["c"] = 3
    m["a"] = 10
    m["b"] += 5
    let has = if m.contains("c") { 1 } else { 0 }
    let miss = m.get("zzz") ?? -1
    let got = m.get("b") ?? 0
    let removed = if m.remove("c") { 1 } else { 0 }
    let again = if m.remove("c") { 1 } else { 0 }
    m["a"] + m["b"] * 100 + m.len() * 10000 + has * 100000 + got * 1000000 + removed * 10000000 + again * 100000000 + miss
}
"#;
    // a = 10, b = 7, len after remove = 2, has = 1, got = 7, removed = 1, again = 0, miss = -1
    assert_eq!(
        run(src, "go"),
        10 + 700 + 2 * 10000 + 100000 + 7 * 1000000 + 10000000 - 1
    );
}

#[test]
fn map_literals_and_iteration_follow_insertion_order() {
    let src = r#"
fn go() -> int {
    let m = { "zebra": 1, "apple": 2, "mango": 3 }
    var order = ""
    var total = 0
    for (k, v) in m {
        order = order + k
        total = total * 10 + v
    }
    let ks = m.keys()
    let vs = m.values()
    order.len() * 100000 + total + ks.len() * 1000000 + vs[2] * 10000000
}
fn first_key_len() -> int {
    var m: Map<string, bool> = {}
    m.insert("last", true)
    m.insert("a", false)
    m.insert("middle", true)
    m.remove("a")
    let ks = m.keys()
    ks[0].len() * 10 + ks[1].len()
}
"#;
    // order = "zebraapplemango" (15), total = 123, keys 3, values[2] = 3
    assert_eq!(
        run(src, "go"),
        15 * 100000 + 123 + 3 * 1000000 + 3 * 10000000
    );
    // insertion order survives a removal in the middle: "last", "middle"
    assert_eq!(run(src, "first_key_len"), 4 * 10 + 6);
}

#[test]
fn maps_are_copy_on_write_values() {
    let src = r#"
struct Bag { items: Map<string, int> }
fn bump(m: Map<string, int>) -> Map<string, int> {
    var c = m
    c["x"] = 99
    c
}
fn go() -> int {
    var a: Map<string, int> = { "x": 1 }
    let b = a
    a["x"] = 2
    let c = bump(b)
    var bag = Bag { items: a }
    bag.items["y"] = 7
    bag.items["x"] += 1
    a["x"] + b["x"] * 10 + c["x"] * 100 + bag.items["y"] * 1000 + bag.items["x"] * 10000 + a.len() * 100000
}
"#;
    // a.x = 2, b.x = 1, c.x = 99, bag.y = 7, bag.x = 3, a.len = 1 (the bag has its own copy)
    assert_eq!(run(src, "go"), 2 + 10 + 9900 + 7000 + 30000 + 100000);
}

#[test]
fn int_bool_and_enum_keys_and_boxed_values() {
    let src = r#"
use math::Vec3
enum Slot { Head, Body }
fn go() -> int {
    var by_id: Map<int, string> = {}
    by_id.insert(10, "ten")
    by_id.insert(20, "twenty")
    var by_slot: Map<Slot, int> = { Slot::Head: 5, Slot::Body: 6 }
    by_slot[Slot::Body] *= 2
    var pos: Map<string, Vec3> = {}
    pos.insert("a", Vec3::new(1, 2, 3))
    pos["b"] = Vec3::new(4, 5, 6)
    var opt: Map<int, int?> = {}
    opt.insert(1, Some(5))
    opt.insert(2, none)
    let p = pos["b"]
    let o1 = opt[1] ?? -1
    let o2 = opt[2] ?? -1
    by_id[20].len() + by_slot[Slot::Body] * 100 + p.y as int * 10000 + o1 * 100000 + o2 * 1000000
}
"#;
    // "twenty" = 6, 12 * 100, y = 5 * 10000, 5 * 100000, -1 * 1000000
    assert_eq!(run(src, "go"), 6 + 1200 + 50000 + 500000 - 1000000);
}

#[test]
fn sets_keep_distinct_elements_in_order() {
    let src = r#"
fn go() -> int {
    var s: Set<int> = {}
    s.insert(3)
    s.insert(1)
    s.insert(3)
    s.insert(2)
    s.remove(1)
    let l = s.to_list()
    let dedup = [5, 5, 6, 5, 7].set()
    var seen = 0
    for x in dedup { seen = seen * 10 + x }
    var words: Set<string> = {}
    words.insert("hi")
    words.insert("hi")
    words.insert("yo")
    (if s.contains(3) { 1 } else { 0 }) + (if s.contains(1) { 10 } else { 0 }) + s.len() * 100 + l[0] * 1000 + l[1] * 10000 + seen * 100000 + words.len() * 100000000
}
"#;
    // contains(3) = 1, contains(1) = 0, len 2, l = [3, 2], seen = 567, words = 2
    assert_eq!(
        run(src, "go"),
        1 + 200 + 3000 + 20000 + 567 * 100000 + 2 * 100000000
    );
}

#[test]
fn a_missing_key_traps_and_get_does_not() {
    let src = r#"
fn bad() -> int {
    let m = { 1: 10 }
    m[2]
}
"#;
    let before = live_objects();
    let t = {
        let mut vm = vm_for(src);
        let id = vm.program().func_index("bad").unwrap();
        let e = unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut [0u64; 1]) }.unwrap_err();
        e.trap().unwrap()
    };
    assert_eq!(t, Trap::Assert); // `key 2 not found` (L4h)
    assert_eq!(live_objects(), before);
}

#[test]
fn collection_errors_are_explained() {
    has_error(
        "fn f() -> int { let m: Map<float, int> = {}; 0 }",
        "E0200",
        "cannot be a map key",
    );
    has_error(
        "struct P { x: int } fn f() -> int { let s: Set<P> = {}; 0 }",
        "E0200",
        "cannot be a map key",
    );
    has_error(
        "fn f() -> int { let m = { 1: 2 }; for k in m { }; 0 }",
        "E0153",
        "two names",
    );
    has_error(
        "use math::Vec3\n\nfn f() -> int { var m = { 1: Vec3::new(0, 0, 0) }; let v = m.values(); 0 }",
        "E0201",
        "values()",
    );
}

#[test]
fn maps_and_sets_cross_the_host_boundary() {
    let src = r#"
fn tally(words: [string]) -> Map<string, int> {
    var m: Map<string, int> = {}
    for w in words {
        m[w] = (m.get(w) ?? 0) + 1
    }
    m
}
fn echo(m: Map<int, string>) -> Map<int, string> { m }
fn uniq(xs: [int]) -> Set<int> { xs.set() }
"#;
    let before = live_objects();
    {
        let mut vm = vm_for(src);
        let tally = vm.program().func_index("tally").unwrap();
        let words = Value::List(
            ["a", "b", "a", "c", "a", "b"]
                .iter()
                .map(|s| Value::Str(s.to_string()))
                .collect(),
        );
        let out = vm.call_values_hostless(tally, &[words]).unwrap();
        assert_eq!(
            out,
            Value::Map(vec![
                (Value::Str("a".into()), Value::Int(3)),
                (Value::Str("b".into()), Value::Int(2)),
                (Value::Str("c".into()), Value::Int(1)),
            ])
        );
        let echo = vm.program().func_index("echo").unwrap();
        let m = Value::Map(vec![
            (Value::Int(2), Value::Str("two".into())),
            (Value::Int(1), Value::Str("one".into())),
        ]);
        assert_eq!(
            vm.call_values_hostless(echo, std::slice::from_ref(&m))
                .unwrap(),
            m
        );
        let uniq = vm.program().func_index("uniq").unwrap();
        let xs = Value::List(vec![Value::Int(4), Value::Int(4), Value::Int(9)]);
        assert_eq!(
            vm.call_values_hostless(uniq, &[xs]).unwrap(),
            Value::Set(vec![Value::Int(4), Value::Int(9)])
        );
    }
    assert_eq!(live_objects(), before);
}
