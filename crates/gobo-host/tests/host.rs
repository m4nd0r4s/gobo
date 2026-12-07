extern crate gobo_host as gobo;
use gobo_host::{Engine, SigError, Trap, Vec3};

struct Game {
    calls: u32,
    gravity: Vec3,
    log: Vec<f64>,
}

struct GameApi;

#[gobo_host::module(name = "game", ctx = Game)]
impl GameApi {
    pub fn add_scaled(ctx: &mut Game, a: f64, b: f64) -> f64 {
        ctx.calls += 1;
        a + b * 2.0
    }
    pub fn gravity(ctx: &Game) -> Vec3 {
        ctx.gravity
    }
    pub fn record(ctx: &mut Game, v: f64) {
        ctx.log.push(v);
    }
    pub fn checked_sqrt(_ctx: &mut Game, x: f64) -> Result<f64, String> {
        if x < 0.0 {
            Err("negative".into())
        } else {
            Ok(x.sqrt())
        }
    }
    pub fn is_even(_ctx: &Game, n: i64) -> bool {
        n % 2 == 0
    }
}

fn game() -> Game {
    Game {
        calls: 0,
        gravity: Vec3::new(0.0, -9.8, 0.0),
        log: vec![],
    }
}

#[test]
fn script_calls_rust_with_borrowed_context() {
    let engine = Engine::<Game>::new().module(GameApi::module());
    let mut rt = engine
        .load("use math::Vec3\nfn f(n: int) -> float { var i = 0\n var acc = 0.0\n while i < n { acc = add_scaled(acc, 1.5)\n record(acc)\n i += 1 }\n acc }\n\
               fn g() -> Vec3 { gravity() * 2 }\n\
               fn h(x: int) -> bool { is_even(x) }")
        .unwrap();
    let mut g = game();
    let f = rt.func::<(i64,), f64>("f").unwrap();
    assert_eq!(rt.call(&mut g, f, (4,)).unwrap(), 12.0);
    assert_eq!(g.calls, 4);
    assert_eq!(g.log, vec![3.0, 6.0, 9.0, 12.0]);
    let gf = rt.func::<(), Vec3>("g").unwrap();
    assert_eq!(rt.call(&mut g, gf, ()).unwrap(), Vec3::new(0.0, -19.6, 0.0));
    let h = rt.func::<(i64,), bool>("h").unwrap();
    assert!(rt.call(&mut g, h, (10,)).unwrap());
    assert!(!rt.call(&mut g, h, (7,)).unwrap());
}

#[test]
fn rust_calls_script_with_typed_signature_check() {
    let engine = Engine::<Game>::new().module(GameApi::module());
    let mut rt = engine.load("use math::Vec3\n\nfn add(a: float, b: float) -> float { a + b }\nfn v(a: Vec3, k: float) -> Vec3 { a * k }").unwrap();
    let mut g = game();
    let add = rt.func::<(f64, f64), f64>("add").unwrap();
    assert_eq!(rt.call(&mut g, add, (1.5, 2.0)).unwrap(), 3.5);
    let v = rt.func::<(Vec3, f64), Vec3>("v").unwrap();
    assert_eq!(
        rt.call(&mut g, v, (Vec3::new(1.0, 2.0, 3.0), 2.0)).unwrap(),
        Vec3::new(2.0, 4.0, 6.0)
    );
    // wrong Rust-side signatures are rejected when the handle is made, not at the call
    assert!(matches!(
        rt.func::<(i64, i64), i64>("add"),
        Err(SigError(_))
    ));
    assert!(rt.func::<(f64,), f64>("add").is_err());
    assert!(rt.func::<(f64, f64), f64>("missing").is_err());
}

#[test]
fn host_errors_become_traps_not_panics() {
    let engine = Engine::<Game>::new().module(GameApi::module());
    let mut rt = engine
        .load("fn f(x: float) -> float { checked_sqrt(x) }")
        .unwrap();
    let mut g = game();
    let f = rt.func::<(f64,), f64>("f").unwrap();
    assert_eq!(rt.call(&mut g, f, (9.0,)).unwrap(), 3.0);
    let e = rt.call(&mut g, f, (-1.0,)).unwrap_err();
    assert_eq!(e.trap(), Some(Trap::Host));
    assert_eq!(rt.call(&mut g, f, (16.0,)).unwrap(), 4.0);
}

#[test]
fn host_signatures_are_type_checked_in_scripts() {
    let engine = Engine::<Game>::new().module(GameApi::module());
    let err = engine
        .load("fn f() -> float { add_scaled(1, true) }")
        .err()
        .unwrap();
    let text = err.render("t.gobo", "fn f() -> float { add_scaled(1, true) }");
    assert!(text.contains("expected `float`, found `bool`"), "{text}");
    let err = engine
        .load("fn f() -> float { add_scald(1.0, 2.0) }")
        .err()
        .unwrap();
    assert!(
        err.render("t.gobo", "fn f() -> float { add_scald(1.0, 2.0) }")
            .contains("`add_scaled`")
    );
}

#[test]
fn batch_through_the_runtime() {
    let engine = Engine::<Game>::new().module(GameApi::module());
    let mut rt = engine
        .load(
            "struct C { n: int, t: float }\nfn tick(var c: C, dt: float) { c.n += 1\n c.t += dt }",
        )
        .unwrap();
    let mut g = game();
    let id = rt.vm().program().func_index("tick").unwrap();
    let mut data = vec![0u64; 2 * 100];
    rt.call_batch(&mut g, id, &mut data, 2, &[0.25f64.to_bits()])
        .unwrap();
    rt.call_batch(&mut g, id, &mut data, 2, &[0.25f64.to_bits()])
        .unwrap();
    assert!(
        data.chunks(2)
            .all(|c| c[0] == 2 && f64::from_bits(c[1]) == 0.5)
    );
}
