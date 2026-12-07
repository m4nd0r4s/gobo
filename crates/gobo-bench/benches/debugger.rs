//! The cost of the debugger hooks (L4b). The hooks are compiled in always; with no debugger
//! attached the VM runs the dispatchers it ran before (`Match` and `Threaded`), so the rows
//! *detached* must equal the numbers of L3 (`fib(30)` and B1) within noise. *attached* is the
//! debug dispatcher with no breakpoint set (the price of having a session open).
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench debugger`
use gobo_bench::sources::FIB_GOBO;
use gobo_bench::{measure, ms};
use gobo_core::vm::debug::{DebugHook, Resume, StopReason};
use gobo_core::vm::{Dispatch, Limits, Vm};
use std::sync::Arc;

fn vm(src: &str, d: Dispatch) -> Vm {
    let prog = gobo_core::compile_source(src, &[]).unwrap();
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

struct Never;
impl DebugHook for Never {
    fn stopped(&mut self, _: &mut Vm, _: StopReason) -> Resume {
        Resume::Continue
    }
}

fn fib(vm: &mut Vm, id: u32, n: u64) -> u64 {
    let mut ret = [0u64];
    unsafe { vm.call(std::ptr::null_mut(), id, &[n], &mut ret).unwrap() };
    ret[0]
}

const MOVER: &str = "use math::Vec3\nstruct Mover { pos: Vec3, vel: Vec3, timer: float, hits: int }\n\
fn pure_update(var m: Mover, dt: float) {\n\
    m.pos = m.pos + m.vel * dt\n\
    m.timer += dt\n\
    if m.timer > 1.0 {\n\
        m.timer -= 1.0\n\
        m.hits += 1\n\
    }\n\
}\n";
const STRIDE: usize = 6;

fn main() {
    println!("# debugger hooks: cost with no debugger attached (min of runs, ms)\n");
    println!("| case | dispatch | min (ms) | median (ms) |");
    println!("|---|---|---:|---:|");
    for d in [Dispatch::Match, Dispatch::Threaded] {
        let mut v = vm(FIB_GOBO, d);
        let id = v.program().func_index("fib").unwrap();
        assert_eq!(fib(&mut v, id, 20), 6765);
        let s = measure(3, 15, || fib(&mut v, id, 30));
        println!(
            "| fib(30), detached | {d:?} | {:.2} | {:.2} |",
            ms(s.min),
            ms(s.median)
        );
        let mut v = vm(MOVER, d);
        let id = v.program().func_index("pure_update").unwrap();
        let n = 10_000usize;
        let mut data = vec![0u64; n * STRIDE];
        for i in 0..n {
            data[i * STRIDE + 2] = 1.0f32.to_bits() as u64;
        }
        let dt = [(1.0f64 / 60.0).to_bits()];
        let s = measure(20, 200, || unsafe {
            v.call_batch(std::ptr::null_mut(), id, &mut data, STRIDE, &dt)
                .unwrap()
        });
        println!(
            "| B1 pure_update x10,000, detached | {d:?} | {:.3} | {:.3} |",
            ms(s.min),
            ms(s.median)
        );
    }
    // attached: the debug dispatcher with no breakpoint set (an open session, game running)
    {
        let mut v = vm(FIB_GOBO, Dispatch::Match);
        v.attach_debugger(Box::new(Never), FIB_GOBO);
        let id = v.program().func_index("fib").unwrap();
        let s = measure(1, 7, || fib(&mut v, id, 30));
        println!(
            "| fib(30), attached, no breakpoints | Debug | {:.2} | {:.2} |",
            ms(s.min),
            ms(s.median)
        );
        v.set_breakpoints(&[2]); // a breakpoint on the `if`, continued by the hook each time
        let s = measure(0, 1, || fib(&mut v, id, 20));
        println!(
            "| fib(20), attached, a breakpoint hit 21,891 times | Debug | {:.2} | {:.2} |",
            ms(s.min),
            ms(s.median)
        );
        let mut v = vm(MOVER, Dispatch::Match);
        v.attach_debugger(Box::new(Never), MOVER);
        let id = v.program().func_index("pure_update").unwrap();
        let n = 10_000usize;
        let mut data = vec![0u64; n * STRIDE];
        for i in 0..n {
            data[i * STRIDE + 2] = 1.0f32.to_bits() as u64;
        }
        let dt = [(1.0f64 / 60.0).to_bits()];
        let s = measure(20, 200, || unsafe {
            v.call_batch(std::ptr::null_mut(), id, &mut data, STRIDE, &dt)
                .unwrap()
        });
        println!(
            "| B1 pure_update x10,000, attached, no breakpoints | Debug | {:.3} | {:.3} |",
            ms(s.min),
            ms(s.median)
        );
    }
}
