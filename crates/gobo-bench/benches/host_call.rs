//! Host call cost, both directions. Target (proposal §13 B4): Rust -> Gobo <= 40 ns, Gobo -> Rust
//! <= 20 ns plus the function; the L0 go/no-go is < 80 ns.
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench host_call`
extern crate gobo_host as gobo;
use gobo_bench::{measure, ns_per};
use gobo_core::vm::{Dispatch, Limits};
use gobo_host::{Engine, Vec3};

struct Game {
    counter: u64,
    wind: Vec3,
}
struct Api;

#[gobo_host::module(name = "game", ctx = Game)]
impl Api {
    /// A host function that touches the context: the realistic case.
    pub fn add_scaled(ctx: &mut Game, a: f64, b: f64) -> f64 {
        ctx.counter += 1;
        a + b * 2.0
    }
    /// A component-style read returning a Vec3.
    pub fn wind(ctx: &Game) -> Vec3 {
        ctx.wind
    }
    /// The floor: nothing but the call.
    pub fn nop(_ctx: &mut Game) {}
}

fn main() {
    println!("# host call cost (min of 7 runs)\n");
    let n: u64 = 10_000_000;
    let mut table = Vec::new();
    for d in [Dispatch::Match, Dispatch::Threaded] {
        let engine = Engine::<Game>::new()
            .module(Api::module())
            .limits(Limits {
                fuel: i64::MAX,
                ..Limits::default()
            })
            .dispatch(d);
        let mut rt = engine
            .load(
                "use math::Vec3\nfn id(x: int) -> int { x }\n\
                 fn add(a: float, b: float) -> float { a + b }\n\
                 fn vadd(a: Vec3, b: Vec3) -> Vec3 { a + b }\n\
                 fn empty(n: int) -> int { var i = 0\n var acc = 0.0\n while i < n { acc = acc + 2.0\n i += 1 }\n i }\n\
                 fn host_loop(n: int) -> float { var i = 0\n var acc = 0.0\n while i < n { acc = add_scaled(acc, 2.0)\n i += 1 }\n acc }\n\
                 fn nop_loop(n: int) -> int { var i = 0\n while i < n { nop()\n i += 1 }\n i }\n\
                 fn wind_loop(n: int) -> float { var i = 0\n var acc = Vec3::new(0, 0, 0)\n while i < n { acc = acc + wind()\n i += 1 }\n acc.x }\n\
                 fn nop_base(n: int) -> int { var i = 0\n while i < n { i += 1 }\n i }",
            )
            .unwrap();
        let mut g = Game {
            counter: 0,
            wind: Vec3::new(1.0, 0.0, 0.0),
        };

        // ---- Rust -> Gobo ----------------------------------------------------------------
        let id = rt.func::<(i64,), i64>("id").unwrap();
        let add = rt.func::<(f64, f64), f64>("add").unwrap();
        let vadd = rt.func::<(Vec3, Vec3), Vec3>("vadd").unwrap();
        let t_id = measure(1, 7, || {
            let mut s = 0i64;
            for i in 0..n as i64 {
                s += rt.call(&mut g, id, (std::hint::black_box(i),)).unwrap();
            }
            s
        })
        .min;
        let t_add = measure(1, 7, || {
            let mut s = 0.0;
            for i in 0..n {
                s += rt
                    .call(&mut g, add, (std::hint::black_box(i as f64), 2.0))
                    .unwrap();
            }
            s
        })
        .min;
        let t_vadd = measure(1, 7, || {
            let mut s = 0.0f32;
            let v = Vec3::new(1.0, 2.0, 3.0);
            for _ in 0..n {
                s += rt
                    .call(&mut g, vadd, (std::hint::black_box(v), v))
                    .unwrap()
                    .x;
            }
            s
        })
        .min;
        // raw path: no typed wrapper, no argument tuples
        let id_raw = rt.vm().program().func_index("id").unwrap();
        let vm = rt.vm_mut();
        let t_raw = measure(1, 7, || {
            let mut ret = [0u64];
            let mut s = 0u64;
            for i in 0..n {
                unsafe {
                    vm.call(
                        std::ptr::null_mut(),
                        id_raw,
                        &[std::hint::black_box(i)],
                        &mut ret,
                    )
                    .unwrap()
                };
                s += ret[0];
            }
            s
        })
        .min;

        // ---- Gobo -> Rust ----------------------------------------------------------------
        let run1 = |rt: &mut gobo_host::Runtime<Game>, g: &mut Game, name: &str| {
            let f = rt.func::<(i64,), f64>(name).ok();
            let fi = rt.func::<(i64,), i64>(name).ok();
            measure(1, 7, || {
                if let Some(f) = f {
                    rt.call(g, f, (n as i64,)).unwrap() as u64
                } else {
                    rt.call(g, fi.unwrap(), (n as i64,)).unwrap() as u64
                }
            })
            .min
        };
        let t_base = run1(&mut rt, &mut g, "nop_base");
        let t_empty = run1(&mut rt, &mut g, "empty");
        let t_host = run1(&mut rt, &mut g, "host_loop");
        let t_nop = run1(&mut rt, &mut g, "nop_loop");
        let t_wind = run1(&mut rt, &mut g, "wind_loop");

        let per = |t, base| ns_per(t, n) - ns_per(base, n);
        let row = (
            format!("{d:?}"),
            ns_per(t_id, n),
            ns_per(t_add, n),
            ns_per(t_vadd, n),
            ns_per(t_raw, n),
            per(t_nop, t_base),
            per(t_host, t_empty),
            per(t_wind, t_base),
        );
        println!(
            "{:<9} absolute per loop iteration: empty loop {:.2} ns | nop() {:.2} ns | add_scaled {:.2} ns | wind() {:.2} ns | float-add loop {:.2} ns",
            format!("{d:?}"),
            ns_per(t_base, n),
            ns_per(t_nop, n),
            ns_per(t_host, n),
            ns_per(t_wind, n),
            ns_per(t_empty, n)
        );
        println!(
            "{:<9} rust->gobo: id {:6.1} ns | add(f64,f64) {:6.1} ns | vadd(Vec3,Vec3) {:6.1} ns | raw id {:6.1} ns\n          gobo->rust: nop() {:5.1} ns | add_scaled(ctx,a,b) {:5.1} ns | wind()->Vec3 {:5.1} ns  (loop baseline subtracted)\n",
            row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7
        );
        table.push(row);
    }
    println!("## markdown\n");
    println!(
        "| dispatch | Rust->Gobo id | add(f64,f64) | vadd(Vec3,Vec3) | raw `vm.call` | Gobo->Rust nop() | add_scaled | wind()->Vec3 |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    for r in &table {
        println!(
            "| {} | {:.1} ns | {:.1} ns | {:.1} ns | {:.1} ns | {:.1} ns | {:.1} ns | {:.1} ns |",
            r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7
        );
    }
}
