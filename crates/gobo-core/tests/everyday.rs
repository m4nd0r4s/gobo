//! Everyday features (L4h): list and string methods, `Option` methods, `sum([])`, interpolation with
//! format specs and a Display for every type, the math types as structs. Both dispatchers, no host.
use gobo_core::schema::Value;
use gobo_core::vm::{Dispatch, Limits, Vm};
use std::sync::Arc;

fn modes() -> Vec<Dispatch> {
    if cfg!(debug_assertions) {
        vec![Dispatch::Match]
    } else {
        vec![Dispatch::Match, Dispatch::Threaded]
    }
}

fn vm(src: &str, d: Dispatch) -> Vm {
    let prog = gobo_core::compile_source(src, &[])
        .unwrap_or_else(|e| panic!("{}", gobo_core::render_diagnostics("t.gobo", src, &e)));
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    vm.set_dispatch(d);
    vm
}

/// Run `name()` in every dispatcher; they must agree.
fn run(src: &str, name: &str) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for d in modes() {
        let mut vm = vm(src, d);
        let id = vm.program().func_index(name).unwrap();
        out.push(vm.call_values_hostless(id, &[]).unwrap());
    }
    assert!(
        out.windows(2).all(|w| w[0] == w[1]),
        "dispatchers disagree: {out:?}"
    );
    out.remove(0)
}

fn text(src: &str, name: &str) -> String {
    match run(src, name) {
        Value::Str(s) => s.to_string(),
        v => panic!("{v:?}"),
    }
}

fn int(src: &str, name: &str) -> i64 {
    match run(src, name) {
        Value::Int(i) => i,
        v => panic!("{v:?}"),
    }
}

fn errors(src: &str) -> Vec<(String, String)> {
    match gobo_core::compile_source(src, &[]) {
        Ok(_) => panic!("expected errors"),
        Err(d) => d
            .into_iter()
            .map(|d| (d.code.to_string(), d.message))
            .collect(),
    }
}

#[test]
fn lists_change_in_place_with_pop_insert_remove_clear() {
    let src = r#"
fn go() -> string {
    var xs = [5, 3, 9, 1]
    let last = xs.pop() ?? -1
    xs.insert(1, 7)
    let first = xs.remove(0)
    var s = "{last} {first} {xs.len()} {xs[0]} {xs[1]} {xs[2]}"
    xs.sort()
    s = s + " {xs[0]}{xs[1]}{xs[2]}"
    xs.reverse()
    s = s + " {xs[0]}{xs[1]}{xs[2]}"
    xs.clear()
    s + " {xs.is_empty()} {xs.pop() ?? -9}"
}"#;
    assert_eq!(text(src, "go"), "1 5 3 7 3 9 379 973 true -9");
}

#[test]
fn list_methods_work_on_every_element_kind() {
    let src = r#"
struct P { x: int, name: string }
fn go() -> string {
    var ps: [P] = []
    ps.push(P { x: 3, name: "c" })
    ps.push(P { x: 1, name: "a" })
    ps.push(P { x: 2, name: "b" })
    let r = ps.remove(1)
    ps.insert(0, P { x: 9, name: "z" })
    let top = ps.sorted_by(|p| p.x)
    var names: [string] = []
    for p in top { names.push(p.name) }
    ps.sort_by(|p| p.x)
    "{r.name} {names.join(",")} {ps.first().map(|p| p.name) ?? "-"} {ps.last().map(|p| p.x) ?? 0}"
}"#;
    assert_eq!(text(src, "go"), "a b,c,z b 9");
}

#[test]
fn sum_of_an_empty_list_is_zero_and_the_rest_of_the_list_helpers() {
    let src = r#"
fn go() -> string {
    let e: [int] = []
    let f: [float] = []
    let xs = [4, 1, 3]
    "{e.sum()} {f.sum()} {xs.sum()} {xs.min() ?? 0} {xs.max() ?? 0} {xs.sorted().first() ?? 0} {xs.slice(1, 9).len()} {xs.contains(3)} {xs.index_of(3)} {xs.clone().len()} {xs.reversed()[0]}"
}"#;
    assert_eq!(text(src, "go"), "0 0.0 8 1 4 1 2 true 2 3 3");
}

#[test]
fn string_methods() {
    let src = r#"
fn go() -> string {
    let s = "  Hello, World  "
    let t = s.trim()
    var out = "{t.upper()}|{t.lower()}|{t.contains("World")}|{t.starts_with("Hello")}|{t.ends_with("d")}|{t.ends_with("x")}"
    out = out + "|" + "a,b,,c".split(",").join("/") + "|" + "aXbXc".replace("X", "--")
    out = out + "|{"42".parse_int() ?? -1}|{"4x".parse_int() ?? -1}|{"2.5".parse_float() ?? 0.0}|{"añb".chars().len()}|{"añb".len()}"
    out + "|" + "ab".repeat(2) + "|" + t.slice(0, 5) + "|{t.index_of("o")}|{"".is_empty()}"
}"#;
    assert_eq!(
        text(src, "go"),
        "HELLO, WORLD|hello, world|true|true|true|false|a/b//c|a--b--c|42|-1|2.5|3|4|abab|Hello|4|true"
    );
}

#[test]
fn a_string_method_is_not_the_list_one() {
    let src = "fn go() -> bool { \"abc\".contains(\"b\") and [1, 2].contains(2) }";
    assert_eq!(run(src, "go"), Value::Bool(true));
}

#[test]
fn option_methods() {
    let src = r#"
fn half(x: int) -> int? { if x % 2 == 0 { Some(x / 2) } else { none } }
fn go() -> string {
    let a: int? = Some(4)
    let b: int? = none
    let r = a.ok_or("missing")
    let q = b.ok_or("missing")
    "{a.unwrap_or(0)} {b.unwrap_or(7)} {a.map(|x| x + 1) ?? 0} {b.map(|x| x + 1) ?? 0} {a.and_then(|x| half(x)) ?? 0} {Some(3).and_then(|x| half(x)) ?? -1} {r.is_ok()} {q.is_err()}"
}"#;
    assert_eq!(text(src, "go"), "4 7 5 0 2 -1 true true");
}

#[test]
fn old_forms_are_errors() {
    // `sort_by` sorts in place now (a `var` receiver); an expression use is the old, returning form
    let e = errors("fn f(xs: [int]) -> [int] { xs.sort_by(|x| x) }");
    assert!(e.iter().any(|(c, _)| c == "E0110"), "{e:?}");
    let e = errors("fn f() { let xs = [1]\n xs.pop() }");
    assert!(
        e.iter().any(|(c, m)| c == "E0110" && m.contains("pop")),
        "{e:?}"
    );
}

#[test]
fn lists_are_still_values_after_the_in_place_methods() {
    let src = r#"
fn go() -> int {
    var a = [1, 2, 3]
    let b = a
    a.push(4)
    a.remove(0)
    a.insert(0, 10)
    a.sort()
    a.len() * 100 + b.len() * 10 + b[0]
}"#;
    assert_eq!(int(src, "go"), 4 * 100 + 30 + 1);
}

#[test]
fn format_specs() {
    let src = r#"
fn go() -> string {
    let hp = 3.14159
    let n = 7
    "{hp:0.0}|{hp:.2}|{hp:8.1}|{hp:<8.1}|{hp:^9.1}|{hp:+.1}|{n:000}|{n:4}|{n:<4}|{n:*^5}|{255:x}|{255:X}|{5:b}|{8:o}|{n:+}|{"ab":>5}|{"ab":-<5}|{n:04}|{-5:04}|{true:>6}"
}"#;
    assert_eq!(
        text(src, "go"),
        "3.1|3.14|     3.1|3.1     |   3.1   |+3.1|007|   7|7   |**7**|ff|FF|101|10|+7|   ab|ab---|0007|-005|  true"
    );
}

#[test]
fn bad_specs_are_one_diagnostic_each() {
    for bad in [
        "{n:q}",
        "{n:.}",
        "{n:.2}",
        "{\"s\":.2}",
        "{\"s\":04}",
        "{1.5:x}",
        "{n:0.}",
    ] {
        let e = errors(&format!("fn f() -> string {{ let n = 1\n \"{bad}\" }}"));
        let n = e.iter().filter(|(c, _)| c == "E0156").count();
        // `{n:.2}` on an int is the only int one that is wrong; `{n:q}`, `{n:.}` and `{n:0.}` are syntax of the spec
        assert_eq!(e.len(), n, "{bad}: {e:?}");
        assert_eq!(n, 1, "{bad}: {e:?}");
    }
}

#[test]
fn display_of_the_compound_types() {
    let src = r#"
use math::Vec3
enum Mode { Idle, Run(int, float), Named { n: string } }
struct P { x: int }
impl P { fn to_string(self) -> string { "P<{self.x}>" } }
fn go() -> string {
    let o: int? = none
    let m = { "a": 1 }
    let s = [3, 3, 4].set()
    "{Vec3::new(1.0, 2.0, 3.0)} {[1, 2, 3]} {[1.5]} {Some(2)} {o} {m} {s} {Mode::Idle} {Mode::Run(1, 2.5)} {Mode::Named { n: "x" }} {[Mode::Idle]} {P { x: 5 }} {[P { x: 1 }]} {[["a"], []]}"
}"#;
    assert_eq!(
        text(src, "go"),
        "Vec3(1.0, 2.0, 3.0) [1, 2, 3] [1.5] Some(2) none {a: 1} {3, 4} Mode::Idle Mode::Run(1, 2.5) Mode::Named { n: x } [Mode::Idle] P<5> [P<1>] [[a], []]"
    );
}

#[test]
fn an_unprintable_struct_says_how_to_fix_it() {
    let e = errors("struct P { x: int }\nfn f() -> string { \"{P { x: 1 }}\" }");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].0 == "E0152" && e[0].1.contains("`P`"), "{e:?}");
}

#[test]
fn vec3_has_literals_methods_and_swizzles() {
    let src = r#"
use math::Vec3
use math
fn go() -> string {
    let a = Vec3 { x: 3.0, y: 0.0, z: 4.0 }
    let b = Vec3::new(0.0, 1.0, 0.0)
    let n = a.normalize()
    "{a.length()} {math::round(n.x * 10.0)} {math::round(n.z * 10.0)} {a.cross(b)} {a.distance(Vec3::zero())} {a.lerp(Vec3::one(), 0.5)} {a.xz} {a.length_squared()} {Vec3 { z: 1.0, x: 2.0, y: 3.0 }}"
}"#;
    assert_eq!(
        text(src, "go"),
        "5.0 6.0 8.0 Vec3(-4.0, 0.0, 3.0) 5.0 Vec3(2.0, 0.5, 2.5) Vec2(3.0, 4.0) 25.0 Vec3(2.0, 3.0, 1.0)"
    );
    let e = errors("use math::Vec3\nfn f() -> Vec3 { Vec3(1.0, 2.0, 3.0) }");
    assert!(e.iter().any(|(_, m)| m.contains("Vec3::new")), "{e:?}");
}

#[test]
fn quaternions_and_colours() {
    let src = r#"
use math::{Quat, Vec3, Color}
fn go() -> string {
    let q = Quat::from_rotation_y(1.5707963267948966)
    let v = q.rotate(Vec3::new(1.0, 0.0, 0.0))
    let i = Quat::identity().mul(q)
    let c = Color::srgb(1.0, 1.0, 1.0)
    let h = Color::hex(0xFF0000)
    "{math::round(v.z)} {math::round(v.x)} {i.w == q.w} {c.r} {h.r} {h.g} {Color::linear(1.0, 0.5, 0.0, 1.0).with_alpha(0.5).a}"
}"#;
    // v.z is -1 (a quarter turn about y takes +x to -z)
    assert_eq!(text(src, "go"), "-1.0 0.0 true 1.0 1.0 0.0 0.5");
}

#[test]
fn a_missing_map_key_names_the_key() {
    let mut out = Vec::new();
    for src in [
        "fn go() -> int { let m = { \"a\": 1 }\n m[\"zz\"] }",
        "fn go() -> int { let m = { 1: 1 }\n m[7] }",
        "fn go() -> int { let m = { \"a\": 1 }\n m[\"a\"] }",
    ] {
        let prog = gobo_core::compile_source(src, &[]).unwrap();
        let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
        let id = vm.program().func_index("go").unwrap();
        out.push(match vm.call_values_hostless(id, &[]) {
            Ok(v) => format!("{v:?}"),
            Err(e) => format!("{e}"),
        });
    }
    assert!(out[0].contains("key \"zz\" not found"), "{out:?}");
    assert!(out[1].contains("key 7 not found"), "{out:?}");
    assert_eq!(out[2], "Int(1)");
}

#[test]
fn an_unknown_order_name_is_an_error_with_a_did_you_mean() {
    let ok = "use ecs::@system\n@system(Update) fn march() { }\n@system(Update, after: [march]) fn place() { }";
    gobo_core::compile_source(ok, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    let bad = "use ecs::@system\n@system(Update) fn march() { }\n@system(Update, after: [marsh]) fn place() { }";
    let d = gobo_core::compile_source(bad, &[]).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code, "E0268");
    assert!(d[0].message.contains("marsh"), "{d:?}");
    assert!(
        d[0].help.as_deref().is_some_and(|h| h.contains("`march`")),
        "{d:?}"
    );
}
