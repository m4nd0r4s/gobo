//! B5: what an idle VM costs. The stacks are `calloc`ed (virtual) and committed lazily, so the
//! resident cost is what counts; we read it from `ps`. Run:
//! `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench memory`
use gobo_bench::sources::FIB_GOBO;
use gobo_core::compile_source;
use gobo_core::vm::{Limits, Vm};
use std::sync::Arc;

fn rss_kib() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn main() {
    let prog = Arc::new(compile_source(FIB_GOBO, &[]).unwrap());
    let limits = Limits::default();
    let n = 500usize;
    let base = rss_kib();
    let vms: Vec<Vm> = (0..n)
        .map(|_| Vm::new(prog.clone(), vec![], limits).unwrap())
        .collect();
    let idle = rss_kib();
    println!(
        "idle VMs: {n} VMs, resident +{} KiB => {:.1} KiB per VM (initial stacks: {} KiB; limits: prim {} slots, rc {} slots)",
        idle - base,
        (idle - base) as f64 / n as f64,
        vms[0].stack_bytes() / 1024,
        limits.prim_slots,
        limits.rc_slots
    );
    println!(
        "fixed structs per VM: {} B (function table + frame stack)",
        vms[0].fixed_bytes()
    );
    // touch the stack: fib(25) recurses 25 deep; a 4096-deep recursion touches ~100 KiB
    let mut vms = vms;
    let id = vms[0].program().func_index("fib").unwrap();
    let mut ret = [0u64];
    for vm in vms.iter_mut() {
        unsafe { vm.call(std::ptr::null_mut(), id, &[20], &mut ret).unwrap() };
    }
    let used = rss_kib();
    println!(
        "after running fib(20) once in each: resident +{} KiB more => {:.1} KiB per VM",
        used - idle,
        (used - idle) as f64 / n as f64
    );
    println!("program: {} bytes of bytecode+constants", prog.code_bytes());
    // an instance in the dense arena: the Mover of the B1 benchmark
    println!(
        "behaviour instance (Mover: Vec3 pos, Vec3 vel, float timer, int hits): {} B in the arena",
        6 * 8
    );
}
