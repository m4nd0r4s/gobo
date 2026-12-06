//! What do the fused compare-and-jump instructions buy, per dispatcher? (L1 input.)
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench ablation`
use gobo_bench::sources::*;
use gobo_bench::{measure, ms};
use gobo_core::compile::Options;
use gobo_core::vm::{Dispatch, Limits, Vm};
use std::sync::Arc;

fn vm(src: &str, fuse: bool, d: Dispatch) -> Vm {
    let prog = gobo_core::compile_source_with(
        src,
        &[],
        Options {
            fuse_compare_jumps: fuse,
        },
    )
    .unwrap();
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

fn run(vm: &mut Vm, arg: u64) -> u64 {
    let mut ret = [0u64];
    unsafe { vm.call(std::ptr::null_mut(), 0, &[arg], &mut ret).unwrap() };
    ret[0]
}

fn main() {
    println!("# ablation: fused compare-and-jump on/off (min of runs, ms)\n");
    println!(
        "| case | dispatch | fused | unfused | unfused / fused | instructions (fused / unfused) |"
    );
    println!("|---|---|---:|---:|---:|---|");
    let nb = nbody_arrays(Lang::Gobo);
    let cases: [(&str, &str, u64); 2] = [
        ("fib(30)", FIB_GOBO, 30),
        ("nbody arrays x200000", nb.as_str(), 200_000),
    ];
    for (name, src, arg) in cases {
        for d in [Dispatch::Match, Dispatch::Threaded] {
            let (mut a, mut b) = (vm(src, true, d), vm(src, false, d));
            assert_eq!(run(&mut a, arg), run(&mut b, arg));
            let ta = ms(measure(1, 7, || run(&mut a, arg)).min);
            let tb = ms(measure(1, 7, || run(&mut b, arg)).min);
            let ins = |v: &Vm| {
                v.program()
                    .funcs
                    .iter()
                    .map(|f| f.code.len())
                    .sum::<usize>()
            };
            println!(
                "| {name} | {d:?} | {ta:.2} | {tb:.2} | {:.2}x | {} / {} |",
                tb / ta,
                ins(&a),
                ins(&b)
            );
        }
    }
}
