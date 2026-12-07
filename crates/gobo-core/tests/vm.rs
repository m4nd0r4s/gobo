use gobo_core::bytecode::*;
use gobo_core::compile_source;
use gobo_core::ty::{HostSig, Ty};
use gobo_core::verify::verify;
use gobo_core::vm::{Dispatch, HostFn, Limits, Trap, Vm};
use std::sync::Arc;

/// Threaded dispatch needs tail-call optimization: only exercise it in optimized builds.
fn dispatchers() -> Vec<Dispatch> {
    if cfg!(debug_assertions) {
        vec![Dispatch::Match]
    } else {
        vec![Dispatch::Match, Dispatch::Threaded]
    }
}

fn vm_for(src: &str, host: &[(HostSig, HostFn)], limits: Limits) -> Vm {
    let sigs: Vec<HostSig> = host.iter().map(|(s, _)| s.clone()).collect();
    let prog = match compile_source(src, &sigs) {
        Ok(p) => p,
        Err(d) => panic!("{}", gobo_core::render_diagnostics("t.gobo", src, &d)),
    };
    Vm::new(
        Arc::new(prog),
        host.iter().map(|(_, f)| *f).collect(),
        limits,
    )
    .unwrap()
}

fn f(x: f64) -> u64 {
    x.to_bits()
}

/// Run `name(args)` under every dispatcher and assert they agree; returns the slots.
fn run(src: &str, name: &str, args: &[u64], nret: usize) -> Vec<u64> {
    let mut results: Vec<Vec<u64>> = Vec::new();
    for d in dispatchers() {
        let mut vm = vm_for(src, &[], Limits::default());
        vm.set_dispatch(d);
        let id = vm.program().func_index(name).unwrap();
        let mut ret = vec![0u64; nret];
        unsafe { vm.call(std::ptr::null_mut(), id, args, &mut ret).unwrap() };
        results.push(ret);
    }
    for r in &results[1..] {
        assert_eq!(r, &results[0], "dispatchers disagree");
    }
    results.remove(0)
}

fn run_err(src: &str, name: &str, args: &[u64]) -> Trap {
    let mut traps = Vec::new();
    for d in dispatchers() {
        let mut vm = vm_for(
            src,
            &[],
            Limits {
                fuel: 100_000,
                ..Limits::default()
            },
        );
        vm.set_dispatch(d);
        let id = vm.program().func_index(name).unwrap();
        let n = vm.program().funcs[id as usize].ret_slots as usize;
        let mut ret = vec![0u64; n];
        let e = unsafe {
            vm.call(std::ptr::null_mut(), id, args, &mut ret)
                .unwrap_err()
        };
        traps.push(e.trap().expect("a trap"));
    }
    assert!(traps.iter().all(|t| *t == traps[0]));
    traps[0]
}

const FIB: &str = "fn fib(n: int) -> int {\n if n < 2 { n } else { fib(n - 1) + fib(n - 2) }\n}\n";

#[test]
fn fib_values() {
    assert_eq!(run(FIB, "fib", &[10], 1), vec![55]);
    assert_eq!(run(FIB, "fib", &[20], 1), vec![6765]);
}

#[test]
fn while_loop_and_assign() {
    let src = "fn sum(n: int) -> int {\n var i = 0\n var s = 0\n while i < n {\n s += i\n i = i + 1\n }\n s\n}";
    assert_eq!(run(src, "sum", &[100], 1), vec![4950]);
}

#[test]
fn float_math_and_casts() {
    let src = "fn f(n: int) -> float {\n let x = n as float * 1.5\n math::sqrt(x * x) + 2\n}\nfn g(x: float) -> int { x as int }\nuse math\n";
    assert_eq!(run(src, "f", &[4], 1), vec![f(8.0)]);
    assert_eq!(run(src, "g", &[f(-3.9)], 1), vec![(-3i64) as u64]);
}

#[test]
fn comparisons_incl_nan() {
    let src = "fn lt(a: float, b: float) -> bool { a < b }\nfn nlt(a: float, b: float) -> int { if a < b { 1 } else { 0 } }\nfn ge(a: float, b: float) -> int { if a >= b { 1 } else { 0 } }";
    let nan = f64::NAN;
    assert_eq!(run(src, "lt", &[f(1.0), f(2.0)], 1), vec![1]);
    assert_eq!(run(src, "nlt", &[f(nan), f(2.0)], 1), vec![0]);
    // NaN >= x is false: the fused "jump if not less" must not be "jump if greater or equal"
    assert_eq!(run(src, "ge", &[f(nan), f(2.0)], 1), vec![0]);
    assert_eq!(run(src, "ge", &[f(3.0), f(2.0)], 1), vec![1]);
}

#[test]
fn logic_short_circuit() {
    let src = "fn f(a: int) -> int {\n if a > 0 and 10 / a > 2 or a == -1 { 1 } else { 0 }\n}";
    assert_eq!(run(src, "f", &[0], 1), vec![0]); // no division by zero: `and` short-circuits
    assert_eq!(run(src, "f", &[3], 1), vec![1]);
    assert_eq!(run(src, "f", &[100], 1), vec![0]);
    assert_eq!(run(src, "f", &[(-1i64) as u64], 1), vec![1]);
}

#[test]
fn structs_and_nested_structs() {
    let src = "struct V { x: float, y: float }\nstruct B { p: V, m: float, n: int }\n\
               fn mk(a: float) -> B { B { p: V { x: a, y: a * 2 }, m: 3, n: 7 } }\n\
               fn f(a: float) -> float { let b = mk(a)\n b.p.y + b.m + b.n as float }";
    assert_eq!(run(src, "f", &[f(1.5)], 1), vec![f(13.0)]);
}

#[test]
fn struct_returns_multiple_slots() {
    let src = "struct P { a: int, b: int, c: int }\nfn mk(x: int) -> P { P { a: x, b: x + 1, c: x + 2 } }";
    assert_eq!(run(src, "mk", &[10], 3), vec![10, 11, 12]);
}

#[test]
fn var_params_write_back() {
    let src = "struct S { n: int, f: float }\n\
               fn bump(var s: S, by: int) { s.n += by\n s.f = s.f * 2 }\n\
               fn f() -> int { var s = S { n: 1, f: 1.5 }\n bump(var s, 4)\n bump(var s, 5)\n s.n + s.f as int }";
    assert_eq!(run(src, "f", &[], 1), vec![10 + 6]);
}

#[test]
fn vec3_ops() {
    let src = "use math::Vec3\nfn f() -> float {\n let a = Vec3::new(1, 2, 3)\n let b = Vec3::new(0.5, 0.5, 0.5)\n let c = (a + b) * 2 - a / 2\n c.x + c.y + c.z + a.dot(b) + Vec3::new(0, 3, 4).length()\n}\n\
               fn g() -> float { var v = Vec3::new(1, 1, 1)\n v.y = 5\n v.z += 2.5\n v.x + v.y + v.z }";
    // c = (1.5,2.5,3.5)*2 - (0.5,1,1.5) = (2.5, 4, 5.5); sum 12; dot = 3; length = 5
    assert_eq!(run(src, "f", &[], 1), vec![f(20.0)]);
    assert_eq!(run(src, "g", &[], 1), vec![f(1.0 + 5.0 + 3.5)]);
}

#[test]
fn vec3_in_struct_field_updates() {
    let src = "use math::Vec3\nstruct M { pos: Vec3, vel: Vec3, t: float }\n\
               fn step(var m: M, dt: float) { m.pos = m.pos + m.vel * dt\n m.t += dt }\n\
               fn f() -> float { var m = M { pos: Vec3::new(0, 0, 0), vel: Vec3::new(1, 2, 3), t: 0 }\n step(var m, 0.5)\n step(var m, 0.5)\n m.pos.x + m.pos.y + m.pos.z + m.t }";
    assert_eq!(run(src, "f", &[], 1), vec![f(6.0 + 1.0)]);
}

#[test]
fn tail_value_vs_return() {
    let src = "fn f(a: int) -> int {\n if a > 5 { return 100 }\n a * 2\n}";
    assert_eq!(run(src, "f", &[3], 1), vec![6]);
    assert_eq!(run(src, "f", &[9], 1), vec![100]);
}

#[test]
fn deep_recursion_ok_and_overflow_traps() {
    let src = "fn d(n: int) -> int { if n == 0 { 0 } else { 1 + d(n - 1) } }";
    assert_eq!(run(src, "d", &[1000], 1), vec![1000]);
    assert_eq!(run_err(src, "d", &[1_000_000]), Trap::StackOverflow);
}

#[test]
fn traps_do_not_panic() {
    assert_eq!(
        run_err("fn f(a: int) -> int { a + 9223372036854775807 }", "f", &[5]),
        Trap::IntOverflow
    );
    assert_eq!(
        run_err("fn f(a: int) -> int { 10 / a }", "f", &[0]),
        Trap::DivByZero
    );
    assert_eq!(
        run_err("fn f(a: int) -> int { 10 % a }", "f", &[0]),
        Trap::DivByZero
    );
    assert_eq!(
        run_err("fn f(a: int) -> int { a / -1 }", "f", &[i64::MIN as u64]),
        Trap::IntOverflow
    );
    assert_eq!(
        run_err("fn f(a: float) -> int { a as int }", "f", &[f(f64::NAN)]),
        Trap::FloatToIntRange
    );
    assert_eq!(
        run_err(
            "fn f() -> int { var i = 0\n while true { i += 1 }\n i }",
            "f",
            &[]
        ),
        Trap::OutOfFuel
    );
}

#[test]
fn lists_get_set_len_push() {
    let src = "fn f() -> int {\n var xs = [1, 2, 3]\n xs.push(10)\n xs[0] = xs[3] + xs.len()\n xs[0] + xs[1] + xs[2]\n}";
    assert_eq!(run(src, "f", &[], 1), vec![14 + 2 + 3]);
}

#[test]
fn lists_are_values_copy_on_write() {
    let src = "fn f() -> int {\n var a = [1, 2, 3]\n var b = a\n b[0] = 99\n b.push(4)\n a[0] * 1000 + b[0] + a.len() * 10 + b.len()\n}";
    assert_eq!(run(src, "f", &[], 1), vec![1000 + 99 + 30 + 4]);
}

#[test]
fn lists_across_calls() {
    let src = "fn sum(xs: [int]) -> int {\n var i = 0\n var s = 0\n while i < xs.len() { s += xs[i]\n i += 1 }\n s\n}\n\
               fn make(n: int) -> [int] {\n var out: [int] = []\n var i = 0\n while i < n { out.push(i * i)\n i += 1 }\n out\n}\n\
               fn f() -> int { let a = make(5)\n sum(a) + sum(make(3)) + a.len() }";
    assert_eq!(run(src, "f", &[], 1), vec![30 + 5 + 5]);
}

#[test]
fn list_index_out_of_bounds_traps_and_releases() {
    let src = "fn f(i: int) -> int { let xs = [1, 2]\n xs[i] }";
    assert_eq!(run_err(src, "f", &[5]), Trap::IndexOutOfBounds);
    assert_eq!(run_err(src, "f", &[(-1i64) as u64]), Trap::IndexOutOfBounds);
}

#[test]
fn many_lists_do_not_leak_stack_slots() {
    // each iteration reuses the same rc slot; the old list must be released, not leaked
    let src = "fn f(n: int) -> int { var i = 0\n var t = 0\n while i < n { let xs = [i, i, i]\n t += xs.len()\n i += 1 }\n t }";
    assert_eq!(run(src, "f", &[100_000], 1), vec![300_000]);
}

#[test]
fn host_function_call_and_context() {
    struct Ctx {
        calls: u32,
        gravity: f64,
    }
    unsafe fn add_scaled(ctx: *mut (), a: *mut u64) -> Result<(), Trap> {
        unsafe {
            let c = &mut *(ctx as *mut Ctx);
            c.calls += 1;
            let (x, y) = (f64::from_bits(*a), f64::from_bits(*a.add(1)));
            *a = (x + y * c.gravity).to_bits();
        }
        Ok(())
    }
    let sig = HostSig {
        name: "add_scaled".into(),
        params: vec![Ty::Float, Ty::Float],
        ret: Ty::Float,
    };
    let src = "fn f(n: int) -> float { var i = 0\n var acc = 0.0\n while i < n { acc = add_scaled(acc, 2.0)\n i += 1 }\n acc }";
    for d in dispatchers() {
        let mut vm = vm_for(
            src,
            &[(sig.clone(), add_scaled as HostFn)],
            Limits::default(),
        );
        vm.set_dispatch(d);
        let mut ctx = Ctx {
            calls: 0,
            gravity: 10.0,
        };
        let mut ret = [0u64];
        unsafe {
            let id = vm.program().func_index("f").unwrap();
            vm.call(&mut ctx as *mut Ctx as *mut (), id, &[7], &mut ret)
                .unwrap();
        }
        assert_eq!(f64::from_bits(ret[0]), 140.0);
        assert_eq!(ctx.calls, 7);
    }
}

#[test]
fn batch_call_updates_instances_in_place() {
    let src = "use math::Vec3\nstruct M { pos: Vec3, vel: Vec3, t: float }\nfn on_update(var m: M, dt: float) { m.pos = m.pos + m.vel * dt\n m.t += dt }";
    for d in dispatchers() {
        let mut vm = vm_for(src, &[], Limits::default());
        vm.set_dispatch(d);
        let stride = 5usize;
        let mut data = vec![0u64; stride * 3];
        // pos (2 slots) | vel (2 slots) | t
        for i in 0..3 {
            let vel = [1.0f32 + i as f32, 0.0, 2.0];
            data[i * stride + 2] = vel[0].to_bits() as u64 | (vel[1].to_bits() as u64) << 32;
            data[i * stride + 3] = vel[2].to_bits() as u64;
        }
        unsafe {
            let id = vm.program().func_index("on_update").unwrap();
            vm.call_batch(std::ptr::null_mut(), id, &mut data, stride, &[f(0.5)])
                .unwrap()
        };
        for i in 0..3 {
            let x = f32::from_bits(data[i * stride] as u32);
            let z = f32::from_bits(data[i * stride + 1] as u32);
            assert_eq!(x, 0.5 * (1.0 + i as f32));
            assert_eq!(z, 1.0);
            assert_eq!(f64::from_bits(data[i * stride + 4]), 0.5);
        }
    }
}

#[test]
fn big_jumps_fall_back_to_unfused_compares() {
    // a loop body longer than 127 instructions: the fused compare cannot reach, the compiler
    // must fall back to compare + JmpT
    let mut body = String::new();
    for _ in 0..80 {
        body.push_str(" s = s + i * 3 - i / 2\n");
    }
    let src = format!(
        "fn f(n: int) -> int {{\n var i = 0\n var s = 0\n while i < n {{\n{body} i += 1\n }}\n s\n}}"
    );
    let expect = |n: i64| {
        let mut s = 0i64;
        for i in 0..n {
            for _ in 0..80 {
                s = s + i * 3 - i / 2;
            }
        }
        s
    };
    assert_eq!(run(&src, "f", &[50], 1), vec![expect(50) as u64]);
}

// ---- verifier ----------------------------------------------------------------------------

fn tiny(code: Vec<u32>, prim: u16) -> Program {
    let n = code.len();
    Program {
        funcs: vec![Function {
            name: "t".into(),
            code,
            consts: vec![1],
            spans: vec![0; n],
            param_tys: vec![],
            ret_ty: Ty::Unit,
            ret_rc: false,
            param_slots: 0,
            ret_slots: 0,
            prim_regs: prim,
            rc_params: 0,
            rc_locals: 0,
            rc_regs: 4,
            closure_sig: None,
            may_yield: false,
            self_stride: 0,
            locals: vec![],
        }],
        host: vec![],
        structs: vec![],
        tab: Default::default(),
        strings: vec![],
        ecs: Default::default(),
        asset_deps: vec![],
        prelude_fns: 0,
    }
}

#[test]
fn verifier_accepts_valid_and_rejects_bad_bytecode() {
    let ok = tiny(vec![abx(Op::LoadI, 0, 1), abc(Op::Ret, 0, 0, 0)], 4);
    assert!(verify(&ok).is_ok());
    let cases: Vec<(&str, Program)> = vec![
        (
            "register outside the frame",
            tiny(vec![abc(Op::AddI, 0, 1, 9), abc(Op::Ret, 0, 0, 0)], 4),
        ),
        ("unknown opcode", tiny(vec![250, abc(Op::Ret, 0, 0, 0)], 4)),
        (
            "jump out of range",
            tiny(vec![abx(Op::Jmp, 0, 100), abc(Op::Ret, 0, 0, 0)], 4),
        ),
        ("falls off the end", tiny(vec![abx(Op::LoadI, 0, 1)], 4)),
        (
            "constant out of range",
            tiny(vec![abx(Op::LoadK, 0, 5), abc(Op::Ret, 0, 0, 0)], 4),
        ),
        (
            "prim register used as rc",
            tiny(vec![abc(Op::RcClear, 0, 0, 0), abc(Op::Ret, 0, 0, 0)], 4),
        ),
        (
            "Vec3 straddles the frame end",
            tiny(vec![abc(Op::V3Add, 3, 0, 0), abc(Op::Ret, 0, 0, 0)], 4),
        ),
        (
            "callee does not exist",
            tiny(vec![abx(Op::Call, 0, 7), abc(Op::Ret, 0, 0, 0)], 4),
        ),
        ("empty function", tiny(vec![], 4)),
    ];
    for (what, p) in cases {
        assert!(verify(&p).is_err(), "should reject: {what}");
        assert!(
            Vm::new(Arc::new(p), vec![], Limits::default()).is_err(),
            "Vm::new should reject: {what}"
        );
    }
}

#[test]
fn compiler_output_always_verifies() {
    for src in [
        FIB,
        "use math::Vec3\nstruct S { a: Vec3, b: int }\nfn f(var s: S, x: float) { s.a = s.a * x\n s.b += 1 }",
    ] {
        let p = compile_source(src, &[]).unwrap();
        verify(&p).unwrap();
    }
}

#[test]
fn script_error_has_backtrace_and_source_locations() {
    let src = "fn inner(a: int) -> int {\n 10 / a\n}\nfn outer(a: int) -> int {\n inner(a) + 1\n}";
    let mut vm = vm_for(src, &[], Limits::default());
    let id = vm.program().func_index("outer").unwrap();
    let mut ret = [0u64];
    let e = unsafe {
        vm.call(std::ptr::null_mut(), id, &[0], &mut ret)
            .unwrap_err()
    };
    assert_eq!(e.frames.len(), 2);
    assert_eq!(e.frames[0].func, "inner");
    assert_eq!(e.frames[1].func, "outer");
    let text = e.render("t.gobo", src);
    assert!(text.contains("division by zero"), "{text}");
    assert!(text.contains("t.gobo:2:"), "{text}");
    assert!(text.contains("t.gobo:5:"), "{text}");
    // the VM is reusable after a trap
    unsafe { vm.call(std::ptr::null_mut(), id, &[5], &mut ret).unwrap() };
    assert_eq!(ret[0], 3);
}

#[test]
fn bad_calls_are_errors_not_panics() {
    let mut vm = vm_for(FIB, &[], Limits::default());
    let mut ret = [0u64];
    assert!(unsafe { vm.call(std::ptr::null_mut(), 99_999, &[1], &mut ret) }.is_err());
    assert!(unsafe { vm.call(std::ptr::null_mut(), 0, &[], &mut ret) }.is_err());
}

#[test]
fn lists_are_released_on_return_trap_and_drop() {
    use gobo_core::vm::live_lists;
    let before = live_lists();
    let src = "fn mk(n: int) -> [int] { var o: [int] = []\n var i = 0\n while i < n { o.push(i)\n i += 1 }\n o }\n\
               fn ok(n: int) -> int { let a = mk(n)\n let b = a\n let c = mk(3)\n a.len() + b.len() + c.len() }\n\
               fn bad(n: int) -> int { let a = mk(n)\n let b = [1, 2]\n a[n] + b[0] }";
    for d in dispatchers() {
        let mut vm = vm_for(src, &[], Limits::default());
        vm.set_dispatch(d);
        let (ok, bad) = (
            vm.program().func_index("ok").unwrap(),
            vm.program().func_index("bad").unwrap(),
        );
        let mut ret = [0u64];
        for _ in 0..100 {
            unsafe { vm.call(std::ptr::null_mut(), ok, &[10], &mut ret).unwrap() };
            assert_eq!(ret[0], 23);
            assert_eq!(live_lists(), before, "leak after a normal return");
            assert!(unsafe { vm.call(std::ptr::null_mut(), bad, &[4], &mut ret) }.is_err());
            assert_eq!(live_lists(), before, "leak after a trap");
        }
        drop(vm);
        assert_eq!(live_lists(), before);
    }
}

/// Threaded dispatch is a chain of tail calls. If LLVM stopped turning them into jumps, a long
/// loop would overflow the native stack; this runs 50 million iterations (~200 million ops).
#[cfg(not(debug_assertions))]
#[test]
fn threaded_dispatch_does_not_grow_the_native_stack() {
    let src = "fn spin(n: int) -> int { var i = 0\n while i < n { i += 1 }\n i }\nfn deep(n: int) -> int { if n == 0 { 0 } else { 1 + deep(n - 1) } }";
    let mut vm = vm_for(
        src,
        &[],
        Limits {
            fuel: i64::MAX,
            ..Limits::default()
        },
    );
    vm.set_dispatch(Dispatch::Threaded);
    let (spin, deep) = (
        vm.program().func_index("spin").unwrap(),
        vm.program().func_index("deep").unwrap(),
    );
    let mut ret = [0u64];
    unsafe {
        vm.call(std::ptr::null_mut(), spin, &[50_000_000], &mut ret)
            .unwrap();
        assert_eq!(ret[0], 50_000_000);
        vm.call(std::ptr::null_mut(), deep, &[3000], &mut ret)
            .unwrap();
        assert_eq!(ret[0], 3000);
    }
}

#[test]
fn stacks_grow_on_demand_while_frames_hold_lists() {
    use gobo_core::vm::live_lists;
    let before = live_lists();
    // 300 nested frames, each with a live list local and a list argument: both stacks must grow
    // well past their initial sizes while earlier frames keep (moved) pointers into them
    let src = "fn rec(xs: [int], n: int) -> int {\n if n == 0 { xs.len() } else {\n let ys = [n, n]\n let r = rec(xs, n - 1)\n r + ys.len() - 2\n }\n}\n\
               fn f(n: int) -> int { let a = [1, 2, 3]\n rec(a, n) }";
    for d in dispatchers() {
        let mut vm = vm_for(src, &[], Limits::default());
        vm.set_dispatch(d);
        let id = vm.program().func_index("f").unwrap();
        let mut ret = [0u64];
        unsafe { vm.call(std::ptr::null_mut(), id, &[300], &mut ret).unwrap() };
        assert_eq!(ret[0], 3);
        assert!(
            vm.stack_bytes() > 4096 + 512,
            "the stacks should have grown"
        );
        assert_eq!(live_lists(), before);
        // and a limit is a trap, not a crash
        let mut small = vm_for(
            src,
            &[],
            Limits {
                prim_slots: 256,
                rc_slots: 64,
                ..Limits::default()
            },
        );
        small.set_dispatch(d);
        let e = unsafe {
            small
                .call(std::ptr::null_mut(), id, &[300], &mut ret)
                .unwrap_err()
        };
        assert_eq!(e.trap(), Some(Trap::StackOverflow));
        assert_eq!(live_lists(), before, "the trap released every list");
    }
}
