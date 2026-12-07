//! The bytecode verifier is the safety boundary of the unsafe interpreter: random code words go
//! through it, and whatever it accepts is run (with little fuel) under both dispatchers.
#![no_main]
use gobo_core::bytecode::*;
use gobo_core::ty::Ty;
use gobo_core::vm::{Dispatch, Limits, Vm};
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 {
        return;
    }
    let (consts, code) = data.split_at(8);
    let mut words: Vec<u32> = code
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    words.push(abc(Op::Ret, 0, 0, 0));
    let n = words.len();
    let prog = Program {
        funcs: vec![Function {
            name: "f".into(),
            code: words,
            consts: vec![u64::from_le_bytes(consts.try_into().unwrap()), 3],
            spans: vec![0; n],
            param_tys: vec![],
            ret_ty: Ty::Unit,
            ret_rc: false,
            param_slots: 0,
            ret_slots: 0,
            prim_regs: 16,
            rc_params: 0,
            rc_locals: 4,
            rc_regs: 8,
 closure_sig: None,
            // half the inputs may yield, so `Suspend` and `Spawn` are verified both ways
            may_yield: n % 2 == 0,
            self_stride: 0,
            locals: vec![],
        }],
        host: vec![],
        structs: vec![],
        tab: Default::default(),
        strings: vec!["a".into(), "bc".into()], ecs: Default::default(), asset_deps: vec![],
        prelude_fns: 0,
    };
    if gobo_core::verify::verify(&prog).is_ok() {
        for d in [Dispatch::Match, Dispatch::Threaded] {
            let limits = Limits { fuel: 2_000, max_depth: 32, prim_slots: 2048, rc_slots: 128, heap_bytes: 16 << 20 };
            let mut vm = Vm::new(Arc::new(prog.clone()), vec![], limits).unwrap();
            vm.set_dispatch(d);
            let _ = unsafe { vm.call(std::ptr::null_mut(), 0, &[], &mut []) };
        }
    }
});
