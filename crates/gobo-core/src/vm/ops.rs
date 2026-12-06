//! Op semantics shared by both dispatchers. Every function is `#[inline(always)]` and takes raw
//! register pointers: the verifier has proved that all operand registers are inside the frame.
// `!(a < b)` is deliberately not `a >= b`: with a NaN operand the first is true.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use super::Trap;
use crate::bytecode::*;

type R = Result<(), Trap>;

#[inline(always)]
unsafe fn ri(p: *mut u64, i: usize) -> i64 {
    unsafe { *p.add(i) as i64 }
}
#[inline(always)]
unsafe fn rf(p: *mut u64, i: usize) -> f64 {
    unsafe { f64::from_bits(*p.add(i)) }
}
#[inline(always)]
unsafe fn wi(p: *mut u64, i: usize, v: i64) {
    unsafe { *p.add(i) = v as u64 }
}
#[inline(always)]
unsafe fn wf(p: *mut u64, i: usize, v: f64) {
    unsafe { *p.add(i) = v.to_bits() }
}
#[inline(always)]
unsafe fn wb(p: *mut u64, i: usize, v: bool) {
    unsafe { *p.add(i) = v as u64 }
}
#[inline(always)]
unsafe fn v3(p: *mut u64, i: usize) -> [f32; 3] {
    unsafe {
        let (s0, s1) = (*p.add(i), *p.add(i + 1));
        [
            f32::from_bits(s0 as u32),
            f32::from_bits((s0 >> 32) as u32),
            f32::from_bits(s1 as u32),
        ]
    }
}
#[inline(always)]
unsafe fn set_v3(p: *mut u64, i: usize, v: [f32; 3]) {
    unsafe {
        *p.add(i) = v[0].to_bits() as u64 | (v[1].to_bits() as u64) << 32;
        *p.add(i + 1) = v[2].to_bits() as u64;
    }
}

// ---- simple ops (prim registers only) -----------------------------------------------------

macro_rules! simple {
    ($($name:ident => |$p:ident, $ins:ident| $body:expr;)*) => {
        $(
            #[inline(always)]
            #[allow(unused_variables, unused_unsafe)]
            pub(super) unsafe fn $name($p: *mut u64, $ins: u32) -> R { unsafe { $body } }
        )*
    };
}

simple! {
    s_nop => |p, ins| Ok(());
    s_loadi => |p, ins| { wi(p, a_of(ins), sbx_of(ins) as i64); Ok(()) };
    s_move => |p, ins| { *p.add(a_of(ins)) = *p.add(b_of(ins)); Ok(()) };
    s_move2 => |p, ins| {
        let (a, b) = (a_of(ins), b_of(ins));
        let (x, y) = (*p.add(b), *p.add(b + 1));
        *p.add(a) = x;
        *p.add(a + 1) = y;
        Ok(())
    };
    s_moven => |p, ins| { std::ptr::copy(p.add(b_of(ins)), p.add(a_of(ins)), c_of(ins)); Ok(()) };
    s_add_i => |p, ins| match ri(p, b_of(ins)).checked_add(ri(p, c_of(ins))) {
        Some(v) => { wi(p, a_of(ins), v); Ok(()) }
        None => Err(Trap::IntOverflow),
    };
    s_sub_i => |p, ins| match ri(p, b_of(ins)).checked_sub(ri(p, c_of(ins))) {
        Some(v) => { wi(p, a_of(ins), v); Ok(()) }
        None => Err(Trap::IntOverflow),
    };
    s_mul_i => |p, ins| match ri(p, b_of(ins)).checked_mul(ri(p, c_of(ins))) {
        Some(v) => { wi(p, a_of(ins), v); Ok(()) }
        None => Err(Trap::IntOverflow),
    };
    s_div_i => |p, ins| {
        let (x, y) = (ri(p, b_of(ins)), ri(p, c_of(ins)));
        if y == 0 { return Err(Trap::DivByZero); }
        match x.checked_div(y) {
            Some(v) => { wi(p, a_of(ins), v); Ok(()) }
            None => Err(Trap::IntOverflow),
        }
    };
    s_rem_i => |p, ins| {
        let (x, y) = (ri(p, b_of(ins)), ri(p, c_of(ins)));
        if y == 0 { return Err(Trap::DivByZero); }
        match x.checked_rem(y) {
            Some(v) => { wi(p, a_of(ins), v); Ok(()) }
            None => Err(Trap::IntOverflow),
        }
    };
    s_neg_i => |p, ins| match ri(p, b_of(ins)).checked_neg() {
        Some(v) => { wi(p, a_of(ins), v); Ok(()) }
        None => Err(Trap::IntOverflow),
    };
    s_add_imm => |p, ins| match ri(p, b_of(ins)).checked_add(sc_of(ins) as i64) {
        Some(v) => { wi(p, a_of(ins), v); Ok(()) }
        None => Err(Trap::IntOverflow),
    };
    s_add_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)) + rf(p, c_of(ins))); Ok(()) };
    s_sub_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)) - rf(p, c_of(ins))); Ok(()) };
    s_mul_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)) * rf(p, c_of(ins))); Ok(()) };
    s_div_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)) / rf(p, c_of(ins))); Ok(()) };
    s_neg_f => |p, ins| { wf(p, a_of(ins), -rf(p, b_of(ins))); Ok(()) };
    s_sqrt_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)).sqrt()); Ok(()) };
    s_abs_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)).abs()); Ok(()) };
    s_min_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)).min(rf(p, c_of(ins)))); Ok(()) };
    s_max_f => |p, ins| { wf(p, a_of(ins), rf(p, b_of(ins)).max(rf(p, c_of(ins)))); Ok(()) };
    s_i2f => |p, ins| { wf(p, a_of(ins), ri(p, b_of(ins)) as f64); Ok(()) };
    s_f2i => |p, ins| {
        let x = rf(p, b_of(ins));
        if x.is_nan() || x >= 9.223_372_036_854_776e18 || x < -9.223_372_036_854_776e18 {
            return Err(Trap::FloatToIntRange);
        }
        wi(p, a_of(ins), x as i64);
        Ok(())
    };
    s_eq_i => |p, ins| { wb(p, a_of(ins), ri(p, b_of(ins)) == ri(p, c_of(ins))); Ok(()) };
    s_ne_i => |p, ins| { wb(p, a_of(ins), ri(p, b_of(ins)) != ri(p, c_of(ins))); Ok(()) };
    s_lt_i => |p, ins| { wb(p, a_of(ins), ri(p, b_of(ins)) < ri(p, c_of(ins))); Ok(()) };
    s_le_i => |p, ins| { wb(p, a_of(ins), ri(p, b_of(ins)) <= ri(p, c_of(ins))); Ok(()) };
    s_eq_f => |p, ins| { wb(p, a_of(ins), rf(p, b_of(ins)) == rf(p, c_of(ins))); Ok(()) };
    s_ne_f => |p, ins| { wb(p, a_of(ins), rf(p, b_of(ins)) != rf(p, c_of(ins))); Ok(()) };
    s_lt_f => |p, ins| { wb(p, a_of(ins), rf(p, b_of(ins)) < rf(p, c_of(ins))); Ok(()) };
    s_le_f => |p, ins| { wb(p, a_of(ins), rf(p, b_of(ins)) <= rf(p, c_of(ins))); Ok(()) };
    s_not => |p, ins| { wb(p, a_of(ins), *p.add(b_of(ins)) == 0); Ok(()) };
    s_v3_new => |p, ins| {
        let b = b_of(ins);
        set_v3(p, a_of(ins), [rf(p, b) as f32, rf(p, b + 1) as f32, rf(p, b + 2) as f32]);
        Ok(())
    };
    s_v3_add => |p, ins| {
        let (x, y) = (v3(p, b_of(ins)), v3(p, c_of(ins)));
        set_v3(p, a_of(ins), [x[0] + y[0], x[1] + y[1], x[2] + y[2]]);
        Ok(())
    };
    s_v3_sub => |p, ins| {
        let (x, y) = (v3(p, b_of(ins)), v3(p, c_of(ins)));
        set_v3(p, a_of(ins), [x[0] - y[0], x[1] - y[1], x[2] - y[2]]);
        Ok(())
    };
    s_v3_muls => |p, ins| {
        let (x, k) = (v3(p, b_of(ins)), rf(p, c_of(ins)) as f32);
        set_v3(p, a_of(ins), [x[0] * k, x[1] * k, x[2] * k]);
        Ok(())
    };
    s_v3_divs => |p, ins| {
        let (x, k) = (v3(p, b_of(ins)), rf(p, c_of(ins)) as f32);
        set_v3(p, a_of(ins), [x[0] / k, x[1] / k, x[2] / k]);
        Ok(())
    };
    s_v3_neg => |p, ins| {
        let x = v3(p, b_of(ins));
        set_v3(p, a_of(ins), [-x[0], -x[1], -x[2]]);
        Ok(())
    };
    s_v3_dot => |p, ins| {
        let (x, y) = (v3(p, b_of(ins)), v3(p, c_of(ins)));
        wf(p, a_of(ins), (x[0] * y[0] + x[1] * y[1] + x[2] * y[2]) as f64);
        Ok(())
    };
    s_v3_len => |p, ins| {
        let x = v3(p, b_of(ins));
        wf(p, a_of(ins), (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt() as f64);
        Ok(())
    };
    s_v3_get => |p, ins| { wf(p, a_of(ins), v3(p, b_of(ins))[c_of(ins)] as f64); Ok(()) };
    s_v3_set => |p, ins| {
        let a = a_of(ins);
        let mut x = v3(p, a);
        x[c_of(ins)] = rf(p, b_of(ins)) as f32;
        set_v3(p, a, x);
        Ok(())
    };
}

/// One line per simple op: the single list both dispatchers are generated from.
macro_rules! simple_op_list {
    ($cb:ident) => {
        $cb! {
            Nop s_nop h_nop;
            LoadI s_loadi h_loadi;
            Move s_move h_move;
            Move2 s_move2 h_move2;
            MoveN s_moven h_moven;
            AddI s_add_i h_add_i;
            SubI s_sub_i h_sub_i;
            MulI s_mul_i h_mul_i;
            DivI s_div_i h_div_i;
            RemI s_rem_i h_rem_i;
            NegI s_neg_i h_neg_i;
            AddImm s_add_imm h_add_imm;
            AddF s_add_f h_add_f;
            SubF s_sub_f h_sub_f;
            MulF s_mul_f h_mul_f;
            DivF s_div_f h_div_f;
            NegF s_neg_f h_neg_f;
            SqrtF s_sqrt_f h_sqrt_f;
            AbsF s_abs_f h_abs_f;
            MinF s_min_f h_min_f;
            MaxF s_max_f h_max_f;
            I2F s_i2f h_i2f;
            F2I s_f2i h_f2i;
            EqI s_eq_i h_eq_i;
            NeI s_ne_i h_ne_i;
            LtI s_lt_i h_lt_i;
            LeI s_le_i h_le_i;
            EqF s_eq_f h_eq_f;
            NeF s_ne_f h_ne_f;
            LtF s_lt_f h_lt_f;
            LeF s_le_f h_le_f;
            Not s_not h_not;
            V3New s_v3_new h_v3_new;
            V3Add s_v3_add h_v3_add;
            V3Sub s_v3_sub h_v3_sub;
            V3MulS s_v3_muls h_v3_muls;
            V3DivS s_v3_divs h_v3_divs;
            V3Neg s_v3_neg h_v3_neg;
            V3Dot s_v3_dot h_v3_dot;
            V3Len s_v3_len h_v3_len;
            V3Get s_v3_get h_v3_get;
            V3Set s_v3_set h_v3_set;
        }
    };
}
pub(super) use simple_op_list;

macro_rules! gen_exec_simple {
    ($($op:ident $s:ident $h:ident;)*) => {
        /// The match-loop form: one nested match that LLVM merges into the main jump table.
        #[inline(always)]
        pub(super) unsafe fn exec_simple(op: Op, p: *mut u64, ins: u32) -> R {
            unsafe {
                match op {
                    $(Op::$op => $s(p, ins),)*
                    _ => std::hint::unreachable_unchecked(),
                }
            }
        }
    };
}
simple_op_list!(gen_exec_simple);

// ---- fused compare-and-jump conditions ----------------------------------------------------

macro_rules! conds {
    ($($name:ident => |$p:ident, $ins:ident| $body:expr;)*) => {
        $(
            #[inline(always)]
            pub(super) unsafe fn $name($p: *mut u64, $ins: u32) -> bool { unsafe { $body } }
        )*
    };
}

conds! {
    c_jlt_i => |p, ins| ri(p, a_of(ins)) < ri(p, b_of(ins));
    c_jle_i => |p, ins| ri(p, a_of(ins)) <= ri(p, b_of(ins));
    c_jeq_i => |p, ins| ri(p, a_of(ins)) == ri(p, b_of(ins));
    c_jne_i => |p, ins| ri(p, a_of(ins)) != ri(p, b_of(ins));
    c_jlt_f => |p, ins| rf(p, a_of(ins)) < rf(p, b_of(ins));
    c_jle_f => |p, ins| rf(p, a_of(ins)) <= rf(p, b_of(ins));
    c_jnlt_f => |p, ins| !(rf(p, a_of(ins)) < rf(p, b_of(ins)));
    c_jnle_f => |p, ins| !(rf(p, a_of(ins)) <= rf(p, b_of(ins)));
    c_jeq_f => |p, ins| rf(p, a_of(ins)) == rf(p, b_of(ins));
    c_jne_f => |p, ins| rf(p, a_of(ins)) != rf(p, b_of(ins));
    c_jlt_imm => |p, ins| ri(p, a_of(ins)) < sb_of(ins);
    c_jle_imm => |p, ins| ri(p, a_of(ins)) <= sb_of(ins);
    c_jgt_imm => |p, ins| ri(p, a_of(ins)) > sb_of(ins);
    c_jge_imm => |p, ins| ri(p, a_of(ins)) >= sb_of(ins);
    c_jeq_imm => |p, ins| ri(p, a_of(ins)) == sb_of(ins);
    c_jne_imm => |p, ins| ri(p, a_of(ins)) != sb_of(ins);
}

macro_rules! cond_op_list {
    ($cb:ident) => {
        $cb! {
            JltI c_jlt_i h_jlt_i;
            JleI c_jle_i h_jle_i;
            JeqI c_jeq_i h_jeq_i;
            JneI c_jne_i h_jne_i;
            JltF c_jlt_f h_jlt_f;
            JleF c_jle_f h_jle_f;
            JnltF c_jnlt_f h_jnlt_f;
            JnleF c_jnle_f h_jnle_f;
            JeqF c_jeq_f h_jeq_f;
            JneF c_jne_f h_jne_f;
            JltImm c_jlt_imm h_jlt_imm;
            JleImm c_jle_imm h_jle_imm;
            JgtImm c_jgt_imm h_jgt_imm;
            JgeImm c_jge_imm h_jge_imm;
            JeqImm c_jeq_imm h_jeq_imm;
            JneImm c_jne_imm h_jne_imm;
        }
    };
}
pub(super) use cond_op_list;

macro_rules! gen_exec_cond {
    ($($op:ident $s:ident $h:ident;)*) => {
        #[inline(always)]
        pub(super) unsafe fn exec_cond(op: Op, p: *mut u64, ins: u32) -> bool {
            unsafe {
                match op {
                    $(Op::$op => $s(p, ins),)*
                    _ => std::hint::unreachable_unchecked(),
                }
            }
        }
    };
}
cond_op_list!(gen_exec_cond);

macro_rules! cond_pat {
    () => {
        Op::JltI
            | Op::JleI
            | Op::JeqI
            | Op::JneI
            | Op::JltF
            | Op::JleF
            | Op::JnltF
            | Op::JnleF
            | Op::JeqF
            | Op::JneF
            | Op::JltImm
            | Op::JleImm
            | Op::JgtImm
            | Op::JgeImm
            | Op::JeqImm
            | Op::JneImm
    };
}
pub(super) use cond_pat;

// ---- rc ops (lists) -----------------------------------------------------------------------

/// A refcounted, copy-on-write list of 64-bit elements (`int`, `float` or `bool` bits).
pub struct ListObj {
    pub rc: u32,
    pub data: Vec<u64>,
}

thread_local! {
    static LIVE_LISTS: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}
/// Number of list objects currently alive on this thread (a leak check for tests).
pub fn live_lists() -> isize {
    LIVE_LISTS.with(|c| c.get())
}
fn track(delta: isize) {
    LIVE_LISTS.with(|c| c.set(c.get() + delta));
}

#[inline(always)]
pub(super) unsafe fn retain(ptr: usize) {
    if ptr != 0 {
        unsafe { (*(ptr as *mut ListObj)).rc += 1 };
    }
}
#[inline(always)]
pub(super) unsafe fn release(ptr: usize) {
    if ptr != 0 {
        unsafe {
            let o = ptr as *mut ListObj;
            (*o).rc -= 1;
            if (*o).rc == 0 {
                track(-1);
                drop(Box::from_raw(o));
            }
        }
    }
}
/// Release every slot in `[base, base + n)` and zero it.
pub(super) unsafe fn sweep(base: *mut usize, n: usize) {
    for i in 0..n {
        unsafe {
            let slot = base.add(i);
            let v = *slot;
            if v != 0 {
                *slot = 0;
                release(v);
            }
        }
    }
}

/// Make the list in `slot` uniquely owned (copy-on-write) and return it.
#[inline(always)]
unsafe fn unique(slot: *mut usize) -> *mut ListObj {
    unsafe {
        let o = *slot as *mut ListObj;
        if (*o).rc == 1 {
            return o;
        }
        track(1);
        let copy = Box::into_raw(Box::new(ListObj {
            rc: 1,
            data: {
                let d = &(*o).data;
                d.clone()
            },
        }));
        (*o).rc -= 1;
        *slot = copy as usize;
        copy
    }
}

pub const MAX_LIST_LEN: usize = 1 << 24;

type RcR = Result<(), Trap>;

/// `rcb`: base of this frame's rc registers; `out`: base of the outgoing area (`rcb + rc_locals`).
macro_rules! rc_ops {
    ($($name:ident => |$p:ident, $rcb:ident, $out:ident, $ins:ident| $body:expr;)*) => {
        $(
            #[inline(always)]
            #[allow(unused_variables)]
            pub(super) unsafe fn $name($p: *mut u64, $rcb: *mut usize, $out: *mut usize, $ins: u32) -> RcR {
                unsafe { $body }
            }
        )*
    };
}

rc_ops! {
    rc_list_new => |p, rcb, out, ins| {
        let slot = rcb.add(a_of(ins));
        release(*slot);
        track(1);
        *slot = Box::into_raw(Box::new(ListObj { rc: 1, data: Vec::with_capacity(b_of(ins)) })) as usize;
        Ok(())
    };
    rc_list_push => |p, rcb, out, ins| {
        let o = unique(rcb.add(a_of(ins)));
        let data = &mut (*o).data;
        if data.len() >= MAX_LIST_LEN { return Err(Trap::OutOfMemory); }
        data.push(*p.add(b_of(ins)));
        Ok(())
    };
    rc_list_get => |p, rcb, out, ins| {
        let o = *rcb.add(b_of(ins)) as *mut ListObj;
        let i = *p.add(c_of(ins));
        let data = &(*o).data;
        match data.get(i as usize) {
            Some(v) => { *p.add(a_of(ins)) = *v; Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_set => |p, rcb, out, ins| {
        let o = unique(rcb.add(a_of(ins)));
        let i = *p.add(b_of(ins));
        let data = &mut (*o).data;
        match data.get_mut(i as usize) {
            Some(v) => { *v = *p.add(c_of(ins)); Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_len => |p, rcb, out, ins| {
        let o = *rcb.add(b_of(ins)) as *mut ListObj;
        let data = &(*o).data;
        *p.add(a_of(ins)) = data.len() as u64;
        Ok(())
    };
    rc_copy => |p, rcb, out, ins| {
        let (src, dst) = (*rcb.add(b_of(ins)), rcb.add(a_of(ins)));
        retain(src);
        release(*dst);
        *dst = src;
        Ok(())
    };
    rc_clear => |p, rcb, out, ins| {
        let slot = rcb.add(a_of(ins));
        let v = *slot;
        *slot = 0;
        release(v);
        Ok(())
    };
    rc_arg => |p, rcb, out, ins| {
        let src = *rcb.add(b_of(ins));
        retain(src);
        let slot = out.add(a_of(ins));
        release(*slot);
        *slot = src;
        Ok(())
    };
    rc_ret => |p, rcb, out, ins| {
        let v = *out;
        *out = 0;
        let slot = rcb.add(a_of(ins));
        release(*slot);
        *slot = v;
        Ok(())
    };
}

macro_rules! rc_op_list {
    ($cb:ident) => {
        $cb! {
            ListNew rc_list_new h_list_new;
            ListPush rc_list_push h_list_push;
            ListGet rc_list_get h_list_get;
            ListSet rc_list_set h_list_set;
            ListLen rc_list_len h_list_len;
            RcCopy rc_copy h_rc_copy;
            RcClear rc_clear h_rc_clear;
            RcArg rc_arg h_rc_arg;
            RcRet rc_ret h_rc_ret;
        }
    };
}
pub(super) use rc_op_list;

macro_rules! gen_exec_rc {
    ($($op:ident $s:ident $h:ident;)*) => {
        #[inline(always)]
        pub(super) unsafe fn exec_rc(op: Op, p: *mut u64, rcb: *mut usize, out: *mut usize, ins: u32) -> RcR {
            unsafe {
                match op {
                    $(Op::$op => $s(p, rcb, out, ins),)*
                    _ => std::hint::unreachable_unchecked(),
                }
            }
        }
    };
}
rc_op_list!(gen_exec_rc);

macro_rules! rc_pat {
    () => {
        Op::ListNew
            | Op::ListPush
            | Op::ListGet
            | Op::ListSet
            | Op::ListLen
            | Op::RcCopy
            | Op::RcClear
            | Op::RcArg
            | Op::RcRet
    };
}
pub(super) use rc_pat;
