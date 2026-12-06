//! `fib(30)` and `n-body` against Lua 5.4 (mlua, vendored), and the two dispatch strategies.
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench vs_lua`
use gobo_bench::sources::*;
use gobo_bench::{measure, ms};
use gobo_core::compile_source;
use gobo_core::vm::{Dispatch, Limits, Vm};
use mlua::Lua;
use std::sync::Arc;

fn gobo_vm(src: &str, d: Dispatch) -> Vm {
    let prog = compile_source(src, &[])
        .unwrap_or_else(|e| panic!("{}", gobo_core::render_diagnostics("bench.gobo", src, &e)));
    let mut vm = Vm::new(
        Arc::new(prog),
        vec![],
        Limits {
            fuel: i64::MAX,
            ..Limits::default()
        },
    )
    .unwrap();
    vm.set_dispatch(d);
    vm
}

fn gobo_call(vm: &mut Vm, name: &str, arg: u64) -> u64 {
    let id = vm.program().func_index(name).unwrap();
    let mut ret = [0u64];
    unsafe { vm.call(std::ptr::null_mut(), id, &[arg], &mut ret).unwrap() };
    ret[0]
}

struct Row {
    name: String,
    gobo_match: f64,
    gobo_threaded: f64,
    lua: f64,
}

fn row(rows: &mut Vec<Row>, name: &str, gm: f64, gt: f64, lua: f64) {
    println!(
        "{name:<34} match {gm:>9.2} ms | threaded {gt:>9.2} ms | lua54 {lua:>9.2} ms | match/lua {:>5.2}x | threaded/lua {:>5.2}x",
        gm / lua,
        gt / lua
    );
    rows.push(Row {
        name: name.into(),
        gobo_match: gm,
        gobo_threaded: gt,
        lua,
    });
}

fn main() {
    let mut rows = Vec::new();
    println!("# gobo vs lua 5.4 (min of runs, ms)\n");

    // ---- fib ------------------------------------------------------------------------------
    for n in [30i64, 35] {
        let (warm, runs) = if n == 30 { (2, 15) } else { (1, 5) };
        let mut gm = gobo_vm(FIB_GOBO, Dispatch::Match);
        let mut gt = gobo_vm(FIB_GOBO, Dispatch::Threaded);
        let lua = Lua::new();
        lua.load(FIB_LUA).exec().unwrap();
        let fib: mlua::Function = lua.globals().get("fib").unwrap();
        assert_eq!(gobo_call(&mut gm, "fib", n as u64) as i64, fib_ref(n));
        assert_eq!(gobo_call(&mut gt, "fib", n as u64) as i64, fib_ref(n));
        assert_eq!(fib.call::<i64>(n).unwrap(), fib_ref(n));
        let a = measure(warm, runs, || {
            gobo_call(&mut gm, "fib", std::hint::black_box(n) as u64)
        })
        .min;
        let b = measure(warm, runs, || {
            gobo_call(&mut gt, "fib", std::hint::black_box(n) as u64)
        })
        .min;
        let c = measure(warm, runs, || {
            fib.call::<i64>(std::hint::black_box(n)).unwrap()
        })
        .min;
        row(&mut rows, &format!("fib({n})"), ms(a), ms(b), ms(c));
    }
    // the cost of one rust-native fib(30), for scale
    let native = measure(2, 9, || fib_ref(std::hint::black_box(30))).min;
    println!(
        "{:<34} {:>9.2} ms (native rust, for scale)\n",
        "fib(30) native",
        ms(native)
    );

    // ---- n-body ---------------------------------------------------------------------------
    let steps = 200_000i64;
    let reference = nbody_ref(steps);
    println!("reference energy after {steps} steps (rust f64): {reference:.9}");
    for (label, gsrc, lsrc) in [
        (
            "nbody unrolled (struct locals)",
            nbody_unrolled(Lang::Gobo),
            nbody_unrolled(Lang::Lua),
        ),
        (
            "nbody arrays (lists, loops)",
            nbody_arrays(Lang::Gobo),
            nbody_arrays(Lang::Lua),
        ),
    ] {
        let mut gm = gobo_vm(&gsrc, Dispatch::Match);
        let mut gt = gobo_vm(&gsrc, Dispatch::Threaded);
        let lua = Lua::new();
        lua.load(&lsrc).exec().unwrap();
        let run: mlua::Function = lua.globals().get("run").unwrap();
        let e1 = f64::from_bits(gobo_call(&mut gm, "run", steps as u64));
        let e2 = f64::from_bits(gobo_call(&mut gt, "run", steps as u64));
        let e3: f64 = run.call(steps).unwrap();
        for (who, e) in [("gobo match", e1), ("gobo threaded", e2), ("lua", e3)] {
            assert!(
                (e - reference).abs() < 1e-9,
                "{label}: {who} energy {e} != reference {reference}"
            );
        }
        let a = measure(1, 5, || gobo_call(&mut gm, "run", steps as u64)).min;
        let b = measure(1, 5, || gobo_call(&mut gt, "run", steps as u64)).min;
        let c = measure(1, 5, || run.call::<f64>(steps).unwrap()).min;
        row(&mut rows, &format!("{label} x{steps}"), ms(a), ms(b), ms(c));
    }
    let native = measure(1, 5, || nbody_ref(std::hint::black_box(steps))).min;
    println!(
        "{:<34} {:>9.2} ms (native rust, for scale)",
        "nbody native",
        ms(native)
    );

    println!("\n## markdown\n");
    println!(
        "| case | Gobo match (ms) | Gobo threaded (ms) | Lua 5.4 (ms) | match / Lua | threaded / Lua |"
    );
    println!("|---|---:|---:|---:|---:|---:|");
    for r in &rows {
        println!(
            "| {} | {:.2} | {:.2} | {:.2} | {:.2}x | {:.2}x |",
            r.name,
            r.gobo_match,
            r.gobo_threaded,
            r.lua,
            r.gobo_match / r.lua,
            r.gobo_threaded / r.lua
        );
    }
}
