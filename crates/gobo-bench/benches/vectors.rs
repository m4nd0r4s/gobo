//! A vector-heavy micro bench (L4h): `Vec3` arithmetic, `dot`, `length` and construction in a loop, to show
//! the VM's fast paths are untouched by the literal / `Vec3::new` / method spellings of L4h.
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench vectors`
use gobo_bench::{measure, ms};
use gobo_core::compile_source;
use gobo_core::vm::{Dispatch, Limits, Vm};
use std::sync::Arc;

/// The same program in the spelling of the language at hand (`NEW`: L4h, else L4g).
const NEW: bool = cfg!(not(feature = "l4g"));

fn src() -> String {
    let (mk, dot, len) = if NEW {
        ("Vec3::new", "a.dot(b)", "p.length()")
    } else {
        ("Vec3", "dot(a, b)", "length(p)")
    };
    format!(
        "use math::Vec3\n\
fn run(n: int) -> float {{\n\
    var p = {mk}(0.0, 0.0, 0.0)\n\
    var v = {mk}(1.0, 0.5, -0.25)\n\
    let a = {mk}(0.3, 0.2, 0.1)\n\
    var acc = 0.0\n\
    var i = 0\n\
    while i < n {{\n\
        let b = {mk}(0.01, 0.02, 0.03) * 0.5\n\
        p = p + v * 0.016\n\
        v = v - p * 0.001 + b\n\
        acc += {dot} + {len}\n\
        i += 1\n\
    }}\n\
    acc\n\
}}\n"
    )
}

fn main() {
    let src = src();
    println!(
        "# vector micro bench ({} spelling), 2,000,000 iterations\n",
        if NEW { "L4h" } else { "L4g" }
    );
    for d in [Dispatch::Match, Dispatch::Threaded] {
        let prog = compile_source(&src, &[]).unwrap_or_else(|e| {
            panic!("{}", gobo_core::render_diagnostics("bench.gobo", &src, &e))
        });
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
        let id = vm.program().func_index("run").unwrap();
        let s = measure(2, 9, || {
            let mut ret = [0u64];
            unsafe {
                vm.call(std::ptr::null_mut(), id, &[2_000_000], &mut ret)
                    .unwrap()
            };
            ret[0]
        });
        println!(
            "{d:?}: min {:.2} ms, median {:.2} ms",
            ms(s.min),
            ms(s.median)
        );
    }
}
