//! The standard library's native part (L4e): `math::*`, `rand::*`, struct update syntax, in both
//! dispatchers and with no host.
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
    let prog = gobo_core::compile_source(src, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    vm.set_dispatch(d);
    vm
}

fn run(vm: &mut Vm, name: &str, args: &[Value]) -> Value {
    let id = vm.program().func_index(name).unwrap();
    vm.call_values_hostless(id, args).unwrap()
}

fn f(v: Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("{v:?}"))
}

const MATH: &str = r#"use math
fn trig(x: float) -> float { math::sin(x) * math::sin(x) + math::cos(x) * math::cos(x) }
fn all(x: float) -> [float] {
    [math::sin(x), math::cos(x), math::tan(x), math::asin(0.5), math::acos(0.5), math::atan(1.0),
     math::atan2(1.0, 2.0), math::exp(1.0), math::ln(math::E), math::pow(2.0, 10.0), math::sqrt(x),
     math::floor(-1.5), math::ceil(-1.5), math::round(2.5), math::round(-2.5), math::trunc(-1.7),
     math::fract(1.25), math::abs(-x), math::min(x, 1.0), math::max(x, 1.0), math::clamp(x, 0.0, 1.0),
     math::lerp(10.0, 20.0, 0.25), math::PI, math::TAU]
}
fn into_a_variable(x: float) -> float {
    var y = x
    y = math::lerp(y, 100.0, 0.5)
    y = math::clamp(y, 0.0, 60.0)
    y
}
"#;

#[test]
fn math_functions_match_the_float_ones() {
    for d in modes() {
        let mut vm = vm(MATH, d);
        assert!((f(run(&mut vm, "trig", &[Value::Float(0.7)])) - 1.0).abs() < 1e-12);
        let Value::List(xs) = run(&mut vm, "all", &[Value::Float(4.0)]) else {
            panic!()
        };
        let xs: Vec<f64> = xs.into_iter().map(f).collect();
        let x = 4.0f64;
        let want = [
            x.sin(),
            x.cos(),
            x.tan(),
            0.5f64.asin(),
            0.5f64.acos(),
            1.0f64.atan(),
            1.0f64.atan2(2.0),
            1.0f64.exp(),
            1.0,
            1024.0,
            2.0,
            -2.0,
            -1.0,
            3.0,
            -3.0,
            -1.0,
            0.25,
            4.0,
            1.0,
            4.0,
            1.0,
            12.5,
            std::f64::consts::PI,
            std::f64::consts::TAU,
        ];
        assert_eq!(xs.len(), want.len());
        for (i, (a, b)) in xs.iter().zip(want).enumerate() {
            assert!((a - b).abs() < 1e-12, "{d:?} #{i}: {a} vs {b}");
        }
        assert_eq!(
            f(run(&mut vm, "into_a_variable", &[Value::Float(10.0)])),
            55.0
        );
    }
}

const RAND: &str = r#"use rand
fn rolls(seed: int) -> [int] {
    rand::seed(seed)
    var out: [int] = []
    for i in 0..8 { out.push(rand::int(1, 6)) }
    out
}
fn floats(seed: int) -> [float] {
    rand::seed(seed)
    [rand::float(), rand::float(), rand::range(5.0, 6.0)]
}
fn next() -> float { rand::float() }
"#;

#[test]
fn rand_is_seedable_and_deterministic_per_vm() {
    for d in modes() {
        let mut a = vm(RAND, d);
        let mut b = vm(RAND, d);
        let ra = run(&mut a, "rolls", &[Value::Int(42)]);
        assert_eq!(ra, run(&mut b, "rolls", &[Value::Int(42)]), "{d:?}");
        assert_ne!(ra, run(&mut b, "rolls", &[Value::Int(43)]));
        let Value::List(r) = ra else { panic!() };
        assert!(r.iter().all(|v| (1..=6).contains(&v.as_i64().unwrap())));
        let Value::List(fl) = run(&mut a, "floats", &[Value::Int(1)]) else {
            panic!()
        };
        let fl: Vec<f64> = fl.into_iter().map(f).collect();
        assert!((0.0..1.0).contains(&fl[0]) && (0.0..1.0).contains(&fl[1]));
        assert!((5.0..6.0).contains(&fl[2]));
        // two VMs never share a stream, and an unseeded VM always starts the same
        let (mut c, mut d2) = (vm(RAND, d), vm(RAND, d));
        let s1: Vec<f64> = (0..4).map(|_| f(run(&mut c, "next", &[]))).collect();
        let s2: Vec<f64> = (0..4).map(|_| f(run(&mut d2, "next", &[]))).collect();
        assert_eq!(s1, s2, "the default seed is fixed");
        // the host can seed too
        let mut e = vm(RAND, d);
        e.seed_rng(9);
        let h1 = f(run(&mut e, "next", &[]));
        e.seed_rng(9);
        assert_eq!(h1, f(run(&mut e, "next", &[])));
    }
}

#[test]
fn rand_looks_uniform() {
    let mut v = vm(RAND, modes()[0]);
    v.seed_rng(2024);
    let n = 20000;
    let mean = (0..n).map(|_| f(run(&mut v, "next", &[]))).sum::<f64>() / n as f64;
    assert!((mean - 0.5).abs() < 0.01, "mean {mean}");
}

const UPDATE: &str = r#"
struct P { x: float, y: float = 2.0, n: int = 3 }
fn pick(a: P) -> P { P { x: 9.0, ..a } }
fn main() -> float {
    let a = P { x: 1.0, y: 7.0, n: 5 }
    let b = pick(a)
    let c = P { n: 1, ..b }
    a.x + b.x * 10.0 + b.y * 100.0 + c.n as float * 1000.0 + c.y * 10000.0
}
"#;

#[test]
fn struct_update_syntax_copies_the_rest_from_the_base() {
    for d in modes() {
        let mut v = vm(UPDATE, d);
        // a.x=1, b=(9,7,5), c=(9,7,1)
        assert_eq!(
            f(run(&mut v, "main", &[])),
            1.0 + 90.0 + 700.0 + 1000.0 + 70000.0
        );
    }
}

#[test]
fn update_syntax_errors_name_the_problem() {
    let e = gobo_core::compile_source(
        "struct P { x: float, y: float }\nstruct Q { x: float }\nfn f(q: Q) -> P { P { x: 1.0, ..q } }\n",
        &[],
    )
    .unwrap_err();
    assert!(format!("{e:?}").contains("no field `y`"), "{e:?}");
}

fn errors(src: &str) -> String {
    format!(
        "{:?}",
        gobo_core::compile_source(src, &[])
            .err()
            .unwrap_or_default()
    )
}

#[test]
fn std_modules_need_a_use() {
    let e = errors("fn f() -> float { math::sin(1.0) }");
    assert!(e.contains("E0256") && e.contains("add `use math`"), "{e}");
    let e = errors("fn f() { rand::seed(1) }\nfn g() { log::info(\"x\") }");
    assert!(e.contains("`rand`") && e.contains("`log`"), "{e}");
    // the quick fix is an edit that inserts the line
    let ds = gobo_core::compile_source("fn f() -> float { math::sin(1.0) }", &[]).unwrap_err();
    assert_eq!(ds[0].fixes[0].edits[0].1, "use math\n");
    // every form of `use` satisfies it
    for head in [
        "use math",
        "use math::sin",
        "use math::{sin, cos}",
        "use math::*",
    ] {
        let src = format!("{head}\nfn f() -> float {{ math::sin(1.0) }}");
        assert!(gobo_core::compile_source(&src, &[]).is_ok(), "{head}");
    }
    // a bare name needs the import too, and a moved global says where it went
    assert!(gobo_core::compile_source("use math::sin\nfn f() -> float { sin(0.0) }", &[]).is_ok());
    let e = errors("fn f() -> float { sin(0.0) }");
    assert!(e.contains("E0113"), "{e}");
    let e = errors("fn f() -> float { min(1.0, 2.0) }");
    assert!(e.contains("moved to the `math` module"), "{e}");
    let e = errors("fn f() -> int { imax(1, 2) }");
    assert!(e.contains("math::imax"), "{e}");
}

#[test]
fn in_a_project_each_file_asks_for_what_it_uses() {
    use gobo_core::project::ProjectSource;
    let files = vec![
        ProjectSource {
            path: "a.gobo".into(),
            module: "a".into(),
            text: "use math\nfn f() -> float { math::sin(0.0) }\n".into(),
        },
        ProjectSource {
            path: "b.gobo".into(),
            module: "b".into(),
            text: "fn g() -> float { math::cos(0.0) }\n".into(),
        },
    ];
    let e = gobo_core::compile_project(&files, None, &[], None)
        .err()
        .expect("b has no use");
    let text = format!("{:?}", e.diagnostics);
    assert!(text.contains("E0256"), "{text}");
    let d = e.diagnostics.iter().find(|d| d.code == "E0256").unwrap();
    assert!(e.render().contains("b.gobo"), "{}", e.render());
    assert_eq!(
        e.diagnostics.iter().filter(|d| d.code == "E0256").count(),
        1,
        "{d:?}"
    );
}
