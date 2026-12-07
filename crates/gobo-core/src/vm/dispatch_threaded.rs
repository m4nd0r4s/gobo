//! Threaded dispatch on stable Rust: every op is a function; each ends by calling the next
//! op's function through a table, as a `return` of a call so LLVM emits a sibling call (a `jmp`).
//! This relies on tail-call optimization, which release builds do and debug builds do not: do not
//! select `Dispatch::Threaded` in an unoptimized build (the stack would grow with every op).
//!
//! Machine state that does not fit the argument registers (`cur` function, `pbase`, `rb`) lives
//! in the `Vm` struct; `pc`, `p`, `fuel` and `ctx` are passed in registers.
use super::obj::sweep;
use super::ops::*;
use super::rc_ops::*;
use super::{Frame, FuncRt, Trap, Vm};
use crate::bytecode::*;

type Res = Result<(), Trap>;
type H = unsafe fn(&mut Vm, *const u32, *mut u64, i64, *mut ()) -> Res;

macro_rules! dispatch {
    ($vm:ident, $pc:expr, $p:expr, $fuel:expr, $ctx:expr) => {{
        let npc: *const u32 = $pc;
        let h: H = *HANDLERS.get_unchecked((*npc & 0xff) as usize);
        return h($vm, npc, $p, $fuel, $ctx);
    }};
}
macro_rules! fail {
    ($vm:ident, $pc:expr, $fuel:expr, $t:expr) => {{
        $vm.fail_pc = $pc;
        $vm.fail_f = $vm.cur;
        $vm.fuel = $fuel;
        return Err($t);
    }};
}
macro_rules! jump_to {
    ($vm:ident, $pc:ident, $p:ident, $fuel:ident, $ctx:ident, $off:expr) => {{
        let off: i32 = $off;
        if off < 0 {
            $fuel -= 1;
            if $fuel < 0 {
                fail!($vm, $pc, $fuel, Trap::OutOfFuel);
            }
        }
        dispatch!($vm, $pc.offset(1 + off as isize), $p, $fuel, $ctx)
    }};
}

macro_rules! gen_simple {
    ($($op:ident $s:ident $h:ident;)*) => {
        $(
            unsafe fn $h(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
                unsafe {
                    if let Err(t) = $s(p, *pc) {
                        fail!(vm, pc, fuel, t);
                    }
                    dispatch!(vm, pc.add(1), p, fuel, ctx)
                }
            }
        )*
        const SIMPLE: &[(Op, H)] = &[$((Op::$op, $h as H)),*];
    };
}
simple_op_list!(gen_simple);

macro_rules! gen_cond {
    ($($op:ident $s:ident $h:ident;)*) => {
        $(
            unsafe fn $h(vm: &mut Vm, pc: *const u32, p: *mut u64, mut fuel: i64, ctx: *mut ()) -> Res {
                unsafe {
                    let ins = *pc;
                    if $s(p, ins) {
                        jump_to!(vm, pc, p, fuel, ctx, sc_of(ins))
                    }
                    dispatch!(vm, pc.add(1), p, fuel, ctx)
                }
            }
        )*
        const COND: &[(Op, H)] = &[$((Op::$op, $h as H)),*];
    };
}
cond_op_list!(gen_cond);

macro_rules! gen_rc {
    ($($op:ident $s:ident $h:ident;)*) => {
        $(
            unsafe fn $h(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
                unsafe {
                    let rcb = vm.r_ptr.add(vm.rb);
                    let out = rcb.add((*vm.cur).rc_locals as usize);
                    if let Err(t) = $s(p, rcb, out, *pc, vm.cur) {
                        fail!(vm, pc, fuel, t);
                    }
                    dispatch!(vm, pc.add(1), p, fuel, ctx)
                }
            }
        )*
        const RC: &[(Op, H)] = &[$((Op::$op, $h as H)),*];
    };
}
rc_op_list!(gen_rc);

unsafe fn h_bad(vm: &mut Vm, pc: *const u32, _p: *mut u64, fuel: i64, _ctx: *mut ()) -> Res {
    fail!(vm, pc, fuel, Trap::Unreachable)
}

unsafe fn h_loadk(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        *p.add(a_of(ins)) = *(*vm.cur).consts.add(bx_of(ins));
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_jmp(vm: &mut Vm, pc: *const u32, p: *mut u64, mut fuel: i64, ctx: *mut ()) -> Res {
    unsafe { jump_to!(vm, pc, p, fuel, ctx, sbx_of(*pc)) }
}
unsafe fn h_jmpt(vm: &mut Vm, pc: *const u32, p: *mut u64, mut fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        if *p.add(a_of(ins)) != 0 {
            jump_to!(vm, pc, p, fuel, ctx, sbx_of(ins))
        }
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}
unsafe fn h_jmpf(vm: &mut Vm, pc: *const u32, p: *mut u64, mut fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        if *p.add(a_of(ins)) == 0 {
            jump_to!(vm, pc, p, fuel, ctx, sbx_of(ins))
        }
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_jmpnull(vm: &mut Vm, pc: *const u32, p: *mut u64, mut fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        if *vm.r_ptr.add(vm.rb + a_of(ins)) == 0 {
            jump_to!(vm, pc, p, fuel, ctx, sbx_of(ins))
        }
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}
unsafe fn h_jmpnotnull(
    vm: &mut Vm,
    pc: *const u32,
    p: *mut u64,
    mut fuel: i64,
    ctx: *mut (),
) -> Res {
    unsafe {
        let ins = *pc;
        if *vm.r_ptr.add(vm.rb + a_of(ins)) != 0 {
            jump_to!(vm, pc, p, fuel, ctx, sbx_of(ins))
        }
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

/// Enter `cf` with its arguments built at the caller's register `a` (shared by `Call` and
/// `CallClosure`; inlined so the dispatch stays a tail call).
#[inline(always)]
unsafe fn enter_call(
    vm: &mut Vm,
    pc: *const u32,
    p: *mut u64,
    fuel: i64,
    ctx: *mut (),
    cf: *const FuncRt,
) -> Res {
    unsafe {
        let ins = *pc;
        let f = vm.cur;
        let a = a_of(ins);
        let npb = vm.pbase + a;
        let nrb = vm.rb + (*f).rc_locals as usize;
        let (need_p, need_r) = (npb + (*cf).prim_regs as usize, nrb + (*cf).rc_regs as usize);
        if vm.frames.len() >= vm.max_depth {
            fail!(vm, pc, fuel, Trap::StackOverflow);
        }
        let mut p = p;
        if need_p > vm.p_cap || need_r > vm.r_cap {
            if !vm.grow(need_p, need_r) {
                fail!(vm, pc, fuel, Trap::StackOverflow);
            }
            p = vm.p_ptr.add(vm.pbase); // the caller's frame moved
        }
        vm.frames.push(Frame {
            ret_pc: pc.add(1),
            func: f,
            pbase: vm.pbase as u32,
            rbase: vm.rb as u32,
        });
        vm.pbase = npb;
        vm.rb = nrb;
        vm.cur = cf;
        dispatch!(vm, (*cf).code, p.add(a), fuel, ctx)
    }
}

unsafe fn h_call(vm: &mut Vm, pc: *const u32, p: *mut u64, mut fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        fuel -= 1;
        if fuel < 0 {
            fail!(vm, pc, fuel, Trap::OutOfFuel);
        }
        let cf = vm.rt.as_ptr().add(bx_of(ins));
        enter_call(vm, pc, p, fuel, ctx, cf)
    }
}

unsafe fn h_callclosure(
    vm: &mut Vm,
    pc: *const u32,
    p: *mut u64,
    mut fuel: i64,
    ctx: *mut (),
) -> Res {
    unsafe {
        use super::obj::{KIND_STRUCT, ObjHeader, kind_of, nprim_of, nrc_of, words};
        let ins = *pc;
        fuel -= 1;
        if fuel < 0 {
            fail!(vm, pc, fuel, Trap::OutOfFuel);
        }
        let clo = *vm.r_ptr.add(vm.rb + b_of(ins)) as *mut ObjHeader;
        if clo.is_null() || kind_of(clo) != KIND_STRUCT {
            fail!(vm, pc, fuel, Trap::BadObject);
        }
        let meta = (*clo).meta;
        if nprim_of(meta) == 0 {
            fail!(vm, pc, fuel, Trap::BadObject);
        }
        let fid = *words(clo).add(nrc_of(meta)) as usize;
        if fid >= vm.rt.len() {
            fail!(vm, pc, fuel, Trap::BadObject);
        }
        let cf = vm.rt.as_ptr().add(fid);
        if (*cf).sig != c_of(ins) as u32 {
            fail!(vm, pc, fuel, Trap::BadObject);
        }
        enter_call(vm, pc, p, fuel, ctx, cf)
    }
}

unsafe fn h_callhost(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        let i = bx_of(ins);
        let r = if (*vm.host_values.as_ptr().add(i)).is_some() {
            let f = vm.cur;
            let out = vm.r_ptr.add(vm.rb + (*f).rc_locals as usize);
            vm.call_host_values(i, ctx, p.add(a_of(ins)), out)
        } else {
            (*vm.host.as_ptr().add(i))(ctx, p.add(a_of(ins)))
        };
        if let Err(t) = r {
            fail!(vm, pc, fuel, t);
        }
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

macro_rules! ret_tail {
    ($vm:ident, $fuel:ident, $ctx:ident) => {{
        let len = $vm.frames.len();
        if len == 0 {
            $vm.fuel = $fuel;
            return Ok(());
        }
        let fr: Frame = *$vm.frames.as_ptr().add(len - 1);
        $vm.frames.set_len(len - 1);
        $vm.cur = fr.func;
        $vm.pbase = fr.pbase as usize;
        $vm.rb = fr.rbase as usize;
        dispatch!($vm, fr.ret_pc, $vm.p_ptr.add($vm.pbase), $fuel, $ctx)
    }};
}

unsafe fn h_ret(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        let (a, n) = (a_of(ins), b_of(ins));
        if n != 0 && a != 0 {
            std::ptr::copy(p.add(a), p, n);
        }
        let locals = (*vm.cur).rc_locals as usize;
        if locals != 0 {
            sweep(vm.r_ptr.add(vm.rb), locals);
        }
        ret_tail!(vm, fuel, ctx)
    }
}

unsafe fn h_retrc(vm: &mut Vm, pc: *const u32, _p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        let rcb = vm.r_ptr.add(vm.rb);
        let v = *rcb.add(a_of(ins));
        *rcb.add(a_of(ins)) = 0;
        sweep(rcb, (*vm.cur).rc_locals as usize);
        *rcb = v;
        ret_tail!(vm, fuel, ctx)
    }
}

unsafe fn h_unreachable(
    vm: &mut Vm,
    pc: *const u32,
    _p: *mut u64,
    fuel: i64,
    _ctx: *mut (),
) -> Res {
    fail!(vm, pc, fuel, Trap::from_fail(unsafe { a_of(*pc) }))
}

unsafe fn h_panic(vm: &mut Vm, pc: *const u32, _p: *mut u64, fuel: i64, _ctx: *mut ()) -> Res {
    unsafe {
        let s = *vm.r_ptr.add(vm.rb + a_of(*pc));
        vm.host_error = super::obj::str_text(s);
        fail!(vm, pc, fuel, Trap::Assert)
    }
}

unsafe fn h_loggate(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        if (a_of(ins) as u8) < vm.log.min {
            // always a forward jump: no fuel is charged
            dispatch!(vm, pc.offset(1 + sbx_of(ins) as isize), p, fuel, ctx)
        }
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_log(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        let msg = *vm.r_ptr.add(vm.rb + a_of(ins));
        vm.emit_log(b_of(ins) as u8, msg, vm.cur, pc);
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_randf(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        *p.add(a_of(*pc)) = vm.rng.float().to_bits();
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_randi(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        let (lo, hi) = (*p.add(b_of(ins)) as i64, *p.add(c_of(ins)) as i64);
        *p.add(a_of(ins)) = vm.rng.int(lo, hi) as u64;
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_randseed(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        vm.rng = crate::stdlib::Rng::new(*p.add(a_of(*pc)));
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

unsafe fn h_suspend(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, _ctx: *mut ()) -> Res {
    unsafe {
        let ins = *pc;
        vm.susp_kind = c_of(ins) as u8;
        vm.susp_val = *p.add(b_of(ins));
        vm.susp_dst = vm.pbase + a_of(ins);
        vm.resume_pc = pc.add(1);
        vm.fuel = fuel;
        vm.suspended = true;
        Ok(())
    }
}

unsafe fn h_spawn(vm: &mut Vm, pc: *const u32, p: *mut u64, fuel: i64, ctx: *mut ()) -> Res {
    unsafe {
        let slot = vm.r_ptr.add(vm.rb + a_of(*pc));
        vm.spawned.push(*slot);
        *slot = 0;
        dispatch!(vm, pc.add(1), p, fuel, ctx)
    }
}

static HANDLERS: [H; 256] = {
    let mut t = [h_bad as H; 256];
    let mut i = 0;
    while i < SIMPLE.len() {
        t[SIMPLE[i].0 as usize] = SIMPLE[i].1;
        i += 1;
    }
    i = 0;
    while i < COND.len() {
        t[COND[i].0 as usize] = COND[i].1;
        i += 1;
    }
    i = 0;
    while i < RC.len() {
        t[RC[i].0 as usize] = RC[i].1;
        i += 1;
    }
    t[Op::LoadK as usize] = h_loadk;
    t[Op::Jmp as usize] = h_jmp;
    t[Op::JmpT as usize] = h_jmpt;
    t[Op::JmpF as usize] = h_jmpf;
    t[Op::JmpNull as usize] = h_jmpnull;
    t[Op::JmpNotNull as usize] = h_jmpnotnull;
    t[Op::Call as usize] = h_call;
    t[Op::CallHost as usize] = h_callhost;
    t[Op::CallClosure as usize] = h_callclosure;
    t[Op::Ret as usize] = h_ret;
    t[Op::RetRc as usize] = h_retrc;
    t[Op::Unreachable as usize] = h_unreachable;
    t[Op::Panic as usize] = h_panic;
    t[Op::Suspend as usize] = h_suspend;
    t[Op::Spawn as usize] = h_spawn;
    t[Op::LogGate as usize] = h_loggate;
    t[Op::Log as usize] = h_log;
    t[Op::RandF as usize] = h_randf;
    t[Op::RandI as usize] = h_randi;
    t[Op::RandSeed as usize] = h_randseed;
    t
};

pub(super) unsafe fn run(vm: &mut Vm, ctx: *mut (), func: usize) -> Result<(), Trap> {
    unsafe {
        let f = vm.rt.as_ptr().add(func);
        vm.cur = f;
        let pc = (*f).code;
        let (p, fuel) = (vm.p_ptr, vm.fuel);
        let h: H = *HANDLERS.get_unchecked((*pc & 0xff) as usize);
        h(vm, pc, p, fuel, ctx)
    }
}

/// Continue a suspended task (see [`Vm::resume_task`]).
pub(super) unsafe fn resume(vm: &mut Vm, ctx: *mut ()) -> Result<(), Trap> {
    unsafe {
        let pc = vm.resume_pc;
        let (p, fuel) = (vm.p_ptr.add(vm.pbase), vm.fuel);
        let h: H = *HANDLERS.get_unchecked((*pc & 0xff) as usize);
        h(vm, pc, p, fuel, ctx)
    }
}
