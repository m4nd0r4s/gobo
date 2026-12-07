//! `loop { match op }` dispatch. The machine state lives in locals (registers).
use super::obj::sweep;
use super::ops::*;
use super::rc_ops::*;
use super::{Frame, Trap, Vm};
use crate::bytecode::*;

pub(super) unsafe fn run(vm: &mut Vm, ctx: *mut (), func: usize) -> Result<(), Trap> {
    unsafe {
        let f = vm.rt.as_ptr().add(func);
        run_at::<false>(vm, ctx, f, (*f).code, 0, 0)
    }
}

/// Continue a suspended task: the machine state is the one `Suspend` saved in the `Vm`.
pub(super) unsafe fn resume(vm: &mut Vm, ctx: *mut ()) -> Result<(), Trap> {
    unsafe { run_at::<false>(vm, ctx, vm.cur, vm.resume_pc, vm.pbase, vm.rb) }
}

/// [`run`] with the debugger's hooks.
pub(super) unsafe fn run_debug(vm: &mut Vm, ctx: *mut (), func: usize) -> Result<(), Trap> {
    unsafe {
        let f = vm.rt.as_ptr().add(func);
        run_at::<true>(vm, ctx, f, (*f).code, 0, 0)
    }
}

/// [`resume`] with the debugger's hooks.
pub(super) unsafe fn resume_debug(vm: &mut Vm, ctx: *mut ()) -> Result<(), Trap> {
    unsafe { run_at::<true>(vm, ctx, vm.cur, vm.resume_pc, vm.pbase, vm.rb) }
}

/// The machine, with `DEBUG` choosing at compile time whether the debugger's hooks exist: the
/// plain instantiation is exactly the code of a VM that has no debugger.
unsafe fn run_at<const DEBUG: bool>(
    vm: &mut Vm,
    ctx: *mut (),
    start: *const super::FuncRt,
    start_pc: *const u32,
    start_pbase: usize,
    start_rb: usize,
) -> Result<(), Trap> {
    unsafe {
        let rt = vm.rt.as_ptr();
        let host = vm.host.as_ptr();
        let mut r_base = vm.r_ptr;
        let max_depth = vm.max_depth;
        let mut f = start;
        let mut pc = start_pc;
        let mut p = vm.p_ptr.add(start_pbase);
        let mut pbase = start_pbase;
        let mut rb = start_rb;
        let mut fuel = vm.fuel;

        let mut dmask = if DEBUG { vm.debug_mask() } else { 0 };
        macro_rules! trap {
            ($t:expr) => {{
                let t = $t;
                vm.fail_pc = pc;
                vm.fail_f = f;
                vm.fuel = fuel;
                if DEBUG {
                    // an exception breakpoint stops here, with the machine at the faulting op
                    vm.cur = f;
                    vm.pbase = pbase;
                    vm.rb = rb;
                    vm.resume_pc = pc;
                    vm.debug_trap(t, ctx);
                }
                return Err(t);
            }};
        }
        macro_rules! jump {
            ($off:expr) => {{
                let off: i32 = $off;
                pc = pc.offset(1 + off as isize);
                if off < 0 {
                    fuel -= 1;
                    if fuel < 0 {
                        trap!(Trap::OutOfFuel);
                    }
                }
            }};
        }
        macro_rules! pop_frame {
            () => {{
                let len = vm.frames.len();
                if len == 0 {
                    vm.fuel = fuel;
                    return Ok(());
                }
                let fr: Frame = *vm.frames.as_ptr().add(len - 1);
                vm.frames.set_len(len - 1);
                pc = fr.ret_pc;
                f = fr.func;
                pbase = fr.pbase as usize;
                rb = fr.rbase as usize;
                p = vm.p_ptr.add(pbase);
                r_base = vm.r_ptr; // a deeper call may have grown (moved) the stacks
            }};
        }

        macro_rules! enter_call {
            ($cf:expr, $ins:expr) => {{
                let cf = $cf;
                let a = a_of($ins);
                let npb = pbase + a;
                let nrb = rb + (*f).rc_locals as usize;
                let (need_p, need_r) =
                    (npb + (*cf).prim_regs as usize, nrb + (*cf).rc_regs as usize);
                if vm.frames.len() >= max_depth {
                    trap!(Trap::StackOverflow);
                }
                if need_p > vm.p_cap || need_r > vm.r_cap {
                    if !vm.grow(need_p, need_r) {
                        trap!(Trap::StackOverflow);
                    }
                    p = vm.p_ptr.add(pbase); // the caller's frame moved
                    r_base = vm.r_ptr;
                }
                vm.frames.push(Frame {
                    ret_pc: pc.add(1),
                    func: f,
                    pbase: pbase as u32,
                    rbase: rb as u32,
                });
                pbase = npb;
                p = p.add(a);
                rb = nrb;
                f = cf;
                pc = (*cf).code;
            }};
        }

        loop {
            if DEBUG {
                let fl = if (*f).flags.is_null() {
                    0
                } else {
                    *(*f).flags.add(pc.offset_from((*f).code) as usize)
                };
                if fl & dmask != 0
                    || vm.debug_interrupt()
                    || vm
                        .dbg
                        .as_ref()
                        .is_some_and(|d| d.pause.load(std::sync::atomic::Ordering::Relaxed))
                {
                    // save the machine in the `Vm` for the hook to read
                    vm.cur = f;
                    vm.pbase = pbase;
                    vm.rb = rb;
                    vm.resume_pc = pc;
                    vm.fuel = fuel;
                    vm.debug_stop(fl, ctx);
                    dmask = vm.debug_mask();
                    fuel = vm.fuel;
                    r_base = vm.r_ptr;
                    p = vm.p_ptr.add(pbase);
                }
            }
            let ins = *pc;
            let op: Op = std::mem::transmute::<u8, Op>(op_of(ins));
            match op {
                Op::LoadK => {
                    *p.add(a_of(ins)) = *(*f).consts.add(bx_of(ins));
                    pc = pc.add(1);
                }
                Op::Jmp => jump!(sbx_of(ins)),
                Op::JmpT => {
                    if *p.add(a_of(ins)) != 0 {
                        jump!(sbx_of(ins));
                    } else {
                        pc = pc.add(1);
                    }
                }
                Op::JmpF => {
                    if *p.add(a_of(ins)) == 0 {
                        jump!(sbx_of(ins));
                    } else {
                        pc = pc.add(1);
                    }
                }
                Op::JmpNull => {
                    if *r_base.add(rb + a_of(ins)) == 0 {
                        jump!(sbx_of(ins));
                    } else {
                        pc = pc.add(1);
                    }
                }
                Op::JmpNotNull => {
                    if *r_base.add(rb + a_of(ins)) != 0 {
                        jump!(sbx_of(ins));
                    } else {
                        pc = pc.add(1);
                    }
                }
                cond_pat!() => {
                    if exec_cond(op, p, ins) {
                        jump!(sc_of(ins));
                    } else {
                        pc = pc.add(1);
                    }
                }
                Op::Call => {
                    fuel -= 1;
                    if fuel < 0 {
                        trap!(Trap::OutOfFuel);
                    }
                    enter_call!(rt.add(bx_of(ins)), ins);
                }
                Op::CallClosure => {
                    fuel -= 1;
                    if fuel < 0 {
                        trap!(Trap::OutOfFuel);
                    }
                    // the closure object: a struct whose first prim word is its function id
                    let clo = *r_base.add(rb + b_of(ins)) as *mut super::obj::ObjHeader;
                    if clo.is_null() || super::obj::kind_of(clo) != super::obj::KIND_STRUCT {
                        trap!(Trap::BadObject);
                    }
                    let meta = (*clo).meta;
                    if super::obj::nprim_of(meta) == 0 {
                        trap!(Trap::BadObject);
                    }
                    let fid = *super::obj::words(clo).add(super::obj::nrc_of(meta)) as usize;
                    if fid >= vm.rt.len() || (*rt.add(fid)).sig != c_of(ins) as u32 {
                        trap!(Trap::BadObject);
                    }
                    enter_call!(rt.add(fid), ins);
                }
                Op::CallHost => {
                    let i = bx_of(ins);
                    let r = if (*vm.host_values.as_ptr().add(i)).is_some() {
                        let out = r_base.add(rb + (*f).rc_locals as usize);
                        vm.call_host_values(i, ctx, p.add(a_of(ins)), out)
                    } else {
                        (*host.add(i))(ctx, p.add(a_of(ins)))
                    };
                    if let Err(t) = r {
                        trap!(t);
                    }
                    pc = pc.add(1);
                }
                Op::Ret => {
                    let (a, n) = (a_of(ins), b_of(ins));
                    if n != 0 && a != 0 {
                        std::ptr::copy(p.add(a), p, n);
                    }
                    if (*f).rc_locals != 0 {
                        sweep(r_base.add(rb), (*f).rc_locals as usize);
                    }
                    pop_frame!();
                }
                Op::RetRc => {
                    let rcb = r_base.add(rb);
                    let v = *rcb.add(a_of(ins));
                    *rcb.add(a_of(ins)) = 0;
                    sweep(rcb, (*f).rc_locals as usize);
                    *rcb = v;
                    pop_frame!();
                }
                Op::Suspend => {
                    // save the machine in the `Vm`; the task pool copies the stacks out
                    vm.susp_kind = c_of(ins) as u8;
                    vm.susp_val = *p.add(b_of(ins));
                    vm.susp_dst = pbase + a_of(ins);
                    vm.resume_pc = pc.add(1);
                    vm.cur = f;
                    vm.pbase = pbase;
                    vm.rb = rb;
                    vm.fuel = fuel;
                    vm.suspended = true;
                    return Ok(());
                }
                Op::Spawn => {
                    let slot = r_base.add(rb + a_of(ins));
                    vm.spawned.push(*slot);
                    *slot = 0;
                    pc = pc.add(1);
                }
                Op::Unreachable => trap!(Trap::from_fail(a_of(ins))),
                Op::LogGate => {
                    if (a_of(ins) as u8) < vm.log.min {
                        jump!(sbx_of(ins));
                    } else {
                        pc = pc.add(1);
                    }
                }
                Op::Log => {
                    vm.emit_log(b_of(ins) as u8, *r_base.add(rb + a_of(ins)), f, pc);
                    pc = pc.add(1);
                }
                Op::RandF => {
                    *p.add(a_of(ins)) = vm.rng.float().to_bits();
                    pc = pc.add(1);
                }
                Op::RandI => {
                    let (lo, hi) = (*p.add(b_of(ins)) as i64, *p.add(c_of(ins)) as i64);
                    *p.add(a_of(ins)) = vm.rng.int(lo, hi) as u64;
                    pc = pc.add(1);
                }
                Op::RandSeed => {
                    vm.rng = crate::stdlib::Rng::new(*p.add(a_of(ins)));
                    pc = pc.add(1);
                }
                Op::Panic => {
                    let s = *r_base.add(rb + a_of(ins));
                    vm.host_error = super::obj::str_text(s);
                    trap!(Trap::Assert)
                }
                rc_pat!() => {
                    let rcb = r_base.add(rb);
                    if let Err(t) = exec_rc(op, p, rcb, rcb.add((*f).rc_locals as usize), ins, f) {
                        trap!(t);
                    }
                    pc = pc.add(1);
                }
                _ => {
                    if let Err(t) = exec_simple(op, p, ins) {
                        trap!(t);
                    }
                    pc = pc.add(1);
                }
            }
        }
    }
}
