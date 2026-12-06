//! Op semantics of the rc half of the VM: lists, heap structs, strings and options of rc values.
//! Shared by both dispatchers. Every op validates the object it is given (kind, null, index),
//! so a bytecode bug is a trap and never undefined behaviour; the verifier only has to prove
//! that register operands are in the right file and inside the frame.
// Objects are only reachable through the VM, which is single-threaded per `Vm`: the `&mut`
// borrows of the `Vec` inside a list object never overlap with another access.
#![allow(dangerous_implicit_autorefs)]
use super::obj::*;
use super::{FuncRt, Trap};
use crate::bytecode::*;

type RcR = Result<(), Trap>;

/// `rcb`: base of this frame's rc registers; `out`: base of the outgoing area (`rcb + rc_locals`);
/// `f`: the running function (string pool).
macro_rules! rc_ops {
    ($($name:ident => |$p:ident, $rcb:ident, $out:ident, $ins:ident, $f:ident| $body:expr;)*) => {
        $(
            #[inline(always)]
            #[allow(unused_variables)]
            pub(super) unsafe fn $name($p: *mut u64, $rcb: *mut usize, $out: *mut usize, $ins: u32, $f: *const FuncRt) -> RcR {
                unsafe { $body }
            }
        )*
    };
}

/// Store the pointer `v` (already owned) in rc slot `d`, releasing the old value.
#[inline(always)]
unsafe fn put(d: *mut usize, v: usize) {
    unsafe {
        let old = *d;
        *d = v;
        release(old);
    }
}

#[inline(always)]
unsafe fn list_of(slot: usize, kind: u8) -> Result<*mut ListObj, Trap> {
    unsafe { Ok(expect(slot, kind)? as *mut ListObj) }
}

rc_ops! {
    rc_list_new_p => |p, rcb, out, ins, f| { put(rcb.add(a_of(ins)), new_list_stride(KIND_LIST_P, c_of(ins), b_of(ins)) as usize); Ok(()) };
    rc_list_new_r => |p, rcb, out, ins, f| { put(rcb.add(a_of(ins)), new_list(KIND_LIST_R, b_of(ins)) as usize); Ok(()) };
    rc_list_push_p => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_LIST_P)? as *mut ListObj;
        let data = &mut (*o).data;
        if data.len() >= max_words(stride_of((*o).hdr.meta)) { return Err(Trap::OutOfMemory); }
        data.push(*p.add(b_of(ins)));
        Ok(())
    };
    rc_list_push_r => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_LIST_R)? as *mut ListObj;
        let data = &mut (*o).data;
        if data.len() >= MAX_LIST_LEN { return Err(Trap::OutOfMemory); }
        let src = rcb.add(b_of(ins));
        data.push(*src as u64);
        *src = 0;
        Ok(())
    };
    rc_list_get_p => |p, rcb, out, ins, f| {
        let o = list_of(*rcb.add(b_of(ins)), KIND_LIST_P)?;
        match (*o).data.get(*p.add(c_of(ins)) as usize) {
            Some(v) => { *p.add(a_of(ins)) = *v; Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_get_r => |p, rcb, out, ins, f| {
        let o = list_of(*rcb.add(b_of(ins)), KIND_LIST_R)?;
        match (*o).data.get(*p.add(c_of(ins)) as usize) {
            Some(&v) => { retain(v as usize); put(rcb.add(a_of(ins)), v as usize); Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_set_p => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_LIST_P)? as *mut ListObj;
        match (*o).data.get_mut(*p.add(b_of(ins)) as usize) {
            Some(v) => { *v = *p.add(c_of(ins)); Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_set_r => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_LIST_R)? as *mut ListObj;
        let src = rcb.add(c_of(ins));
        match (*o).data.get_mut(*p.add(b_of(ins)) as usize) {
            Some(v) => {
                let old = *v;
                *v = *src as u64;
                *src = 0;
                release(old as usize);
                Ok(())
            }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_len => |p, rcb, out, ins, f| {
        let o = *rcb.add(b_of(ins)) as *mut ObjHeader;
        if o.is_null() { return Err(Trap::BadObject); }
        let k = kind_of(o);
        if k != KIND_LIST_P && k != KIND_LIST_R { return Err(Trap::BadObject); }
        *p.add(a_of(ins)) = ((*(o as *mut ListObj)).data.len() / stride_of((*o).meta)) as u64;
        Ok(())
    };
    rc_list_take => |p, rcb, out, ins, f| {
        let o = list_of(*rcb.add(b_of(ins)), KIND_LIST_R)?;
        if (*o).hdr.rc != 1 { return Err(Trap::BadObject); }
        match (*o).data.get_mut(*p.add(c_of(ins)) as usize) {
            Some(v) => { let x = *v; *v = 0; put(rcb.add(a_of(ins)), x as usize); Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_list_put_r => |p, rcb, out, ins, f| {
        let o = list_of(*rcb.add(a_of(ins)), KIND_LIST_R)?;
        if (*o).hdr.rc != 1 { return Err(Trap::BadObject); }
        let src = rcb.add(c_of(ins));
        match (*o).data.get_mut(*p.add(b_of(ins)) as usize) {
            Some(v) => { let old = *v; *v = *src as u64; *src = 0; release(old as usize); Ok(()) }
            None => Err(Trap::IndexOutOfBounds),
        }
    };
    rc_copy => |p, rcb, out, ins, f| {
        let (src, dst) = (*rcb.add(b_of(ins)), rcb.add(a_of(ins)));
        retain(src);
        put(dst, src);
        Ok(())
    };
    rc_clear => |p, rcb, out, ins, f| {
        let slot = rcb.add(a_of(ins));
        let v = *slot;
        *slot = 0;
        release(v);
        Ok(())
    };
    rc_move => |p, rcb, out, ins, f| {
        let (src, dst) = (rcb.add(b_of(ins)), rcb.add(a_of(ins)));
        if src != dst {
            let v = *src;
            *src = 0;
            put(dst, v);
        }
        Ok(())
    };
    rc_arg => |p, rcb, out, ins, f| {
        let src = *rcb.add(b_of(ins));
        retain(src);
        put(out.add(a_of(ins)), src);
        Ok(())
    };
    rc_ret => |p, rcb, out, ins, f| {
        let v = *out;
        *out = 0;
        put(rcb.add(a_of(ins)), v);
        Ok(())
    };
    rc_unique => |p, rcb, out, ins, f| {
        let slot = rcb.add(a_of(ins));
        let o = *slot as *mut ObjHeader;
        if o.is_null() { return Err(Trap::BadObject); }
        unique(slot, kind_of(o))?;
        Ok(())
    };
    // ---- heap structs
    obj_new => |p, rcb, out, ins, f| {
        put(rcb.add(a_of(ins)), new_struct(b_of(ins), c_of(ins)) as usize);
        Ok(())
    };
    obj_init_r => |p, rcb, out, ins, f| {
        let o = expect(*rcb.add(a_of(ins)), KIND_STRUCT)?;
        let idx = b_of(ins);
        if idx >= nrc_of((*o).meta) { return Err(Trap::BadObject); }
        let src = rcb.add(c_of(ins));
        let w = words(o).add(idx);
        let old = *w;
        *w = *src as u64;
        *src = 0;
        release(old as usize);
        Ok(())
    };
    obj_init_p => |p, rcb, out, ins, f| {
        let o = expect(*rcb.add(a_of(ins)), KIND_STRUCT)?;
        let idx = b_of(ins);
        let meta = (*o).meta;
        if idx >= nprim_of(meta) { return Err(Trap::BadObject); }
        *words(o).add(nrc_of(meta) + idx) = *p.add(c_of(ins));
        Ok(())
    };
    obj_get_r => |p, rcb, out, ins, f| {
        let o = expect(*rcb.add(b_of(ins)), KIND_STRUCT)?;
        let idx = c_of(ins);
        if idx >= nrc_of((*o).meta) { return Err(Trap::BadObject); }
        let v = *words(o).add(idx) as usize;
        retain(v);
        put(rcb.add(a_of(ins)), v);
        Ok(())
    };
    obj_get_p => |p, rcb, out, ins, f| {
        let o = expect(*rcb.add(b_of(ins)), KIND_STRUCT)?;
        let idx = c_of(ins);
        let meta = (*o).meta;
        if idx >= nprim_of(meta) { return Err(Trap::BadObject); }
        *p.add(a_of(ins)) = *words(o).add(nrc_of(meta) + idx);
        Ok(())
    };
    obj_set_r => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_STRUCT)?;
        let idx = b_of(ins);
        if idx >= nrc_of((*o).meta) { return Err(Trap::BadObject); }
        let src = rcb.add(c_of(ins));
        let w = words(o).add(idx);
        let old = *w;
        *w = *src as u64;
        *src = 0;
        release(old as usize);
        Ok(())
    };
    obj_set_p => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_STRUCT)?;
        let idx = b_of(ins);
        let meta = (*o).meta;
        if idx >= nprim_of(meta) { return Err(Trap::BadObject); }
        *words(o).add(nrc_of(meta) + idx) = *p.add(c_of(ins));
        Ok(())
    };
    obj_take => |p, rcb, out, ins, f| {
        let o = expect(*rcb.add(b_of(ins)), KIND_STRUCT)?;
        let idx = c_of(ins);
        if idx >= nrc_of((*o).meta) || (*o).rc != 1 { return Err(Trap::BadObject); }
        let w = words(o).add(idx);
        let v = *w;
        *w = 0;
        put(rcb.add(a_of(ins)), v as usize);
        Ok(())
    };
    obj_put => |p, rcb, out, ins, f| {
        let o = expect(*rcb.add(a_of(ins)), KIND_STRUCT)?;
        let idx = b_of(ins);
        if idx >= nrc_of((*o).meta) || (*o).rc != 1 { return Err(Trap::BadObject); }
        let src = rcb.add(c_of(ins));
        let w = words(o).add(idx);
        let old = *w;
        *w = *src as u64;
        *src = 0;
        release(old as usize);
        Ok(())
    };
    // ---- strings
    str_k => |p, rcb, out, ins, f| {
        let s = *(*f).strs.add(bx_of(ins));
        retain(s);
        put(rcb.add(a_of(ins)), s);
        Ok(())
    };
    str_cat => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let y = expect(*rcb.add(c_of(ins)), KIND_STR)? as *mut StrObj;
        let (xs, ys) = (&*(*x).s, &*(*y).s);
        if xs.len() + ys.len() > MAX_STR_LEN { return Err(Trap::OutOfMemory); }
        let mut s = String::with_capacity(xs.len() + ys.len());
        s.push_str(xs);
        s.push_str(ys);
        put(rcb.add(a_of(ins)), new_str(s) as usize);
        Ok(())
    };
    str_eq => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let y = expect(*rcb.add(c_of(ins)), KIND_STR)? as *mut StrObj;
        *p.add(a_of(ins)) = (x == y || *(*x).s == *(*y).s) as u64;
        Ok(())
    };
    str_len => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        *p.add(a_of(ins)) = (*x).s.len() as u64;
        Ok(())
    };
    str_from_i => |p, rcb, out, ins, f| {
        put(rcb.add(a_of(ins)), new_str((*p.add(b_of(ins)) as i64).to_string()) as usize);
        Ok(())
    };
    str_from_f => |p, rcb, out, ins, f| {
        put(rcb.add(a_of(ins)), new_str(format!("{:?}", f64::from_bits(*p.add(b_of(ins))))) as usize);
        Ok(())
    };
    str_from_b => |p, rcb, out, ins, f| {
        let t = if *p.add(b_of(ins)) != 0 { "true" } else { "false" };
        put(rcb.add(a_of(ins)), new_str(t) as usize);
        Ok(())
    };
    // ---- options of rc values
    is_null => |p, rcb, out, ins, f| {
        *p.add(a_of(ins)) = (*rcb.add(b_of(ins)) == 0) as u64;
        Ok(())
    };
    unwrap_r => |p, rcb, out, ins, f| {
        let src = *rcb.add(b_of(ins));
        if src == 0 { return Err(Trap::NoneUnwrap); }
        retain(src);
        put(rcb.add(a_of(ins)), src);
        Ok(())
    };
}

macro_rules! rc_op_list {
    ($cb:ident) => {
        $cb! {
            ListNewP rc_list_new_p h_list_new_p;
            ListNewR rc_list_new_r h_list_new_r;
            ListPushP rc_list_push_p h_list_push_p;
            ListPushR rc_list_push_r h_list_push_r;
            ListGetP rc_list_get_p h_list_get_p;
            ListGetR rc_list_get_r h_list_get_r;
            ListSetP rc_list_set_p h_list_set_p;
            ListSetR rc_list_set_r h_list_set_r;
            ListLen rc_list_len h_list_len;
            ListTake rc_list_take h_list_take;
            ListPutR rc_list_put_r h_list_put_r;
            RcCopy rc_copy h_rc_copy;
            RcClear rc_clear h_rc_clear;
            RcMove rc_move h_rc_move;
            RcArg rc_arg h_rc_arg;
            RcRet rc_ret h_rc_ret;
            RcUnique rc_unique h_rc_unique;
            ObjNew obj_new h_obj_new;
            ObjInitR obj_init_r h_obj_init_r;
            ObjInitP obj_init_p h_obj_init_p;
            ObjGetR obj_get_r h_obj_get_r;
            ObjGetP obj_get_p h_obj_get_p;
            ObjSetR obj_set_r h_obj_set_r;
            ObjSetP obj_set_p h_obj_set_p;
            ObjTake obj_take h_obj_take;
            ObjPut obj_put h_obj_put;
            StrK str_k h_str_k;
            StrCat str_cat h_str_cat;
            StrEq str_eq h_str_eq;
            StrLen str_len h_str_len;
            StrFromI str_from_i h_str_from_i;
            StrFromF str_from_f h_str_from_f;
            StrFromB str_from_b h_str_from_b;
            IsNull is_null h_is_null;
            UnwrapR unwrap_r h_unwrap_r;
        }
    };
}
pub(super) use rc_op_list;

macro_rules! gen_exec_rc {
    ($($op:ident $s:ident $h:ident;)*) => {
        #[inline(always)]
        pub(super) unsafe fn exec_rc(op: Op, p: *mut u64, rcb: *mut usize, out: *mut usize, ins: u32, f: *const FuncRt) -> RcR {
            unsafe {
                match op {
                    $(Op::$op => $s(p, rcb, out, ins, f),)*
                    _ => std::hint::unreachable_unchecked(),
                }
            }
        }
    };
}
rc_op_list!(gen_exec_rc);

macro_rules! rc_pat {
    () => {
        Op::ListNewP
            | Op::ListNewR
            | Op::ListPushP
            | Op::ListPushR
            | Op::ListGetP
            | Op::ListGetR
            | Op::ListSetP
            | Op::ListSetR
            | Op::ListLen
            | Op::ListTake
            | Op::ListPutR
            | Op::RcCopy
            | Op::RcClear
            | Op::RcMove
            | Op::RcArg
            | Op::RcRet
            | Op::RcUnique
            | Op::ObjNew
            | Op::ObjInitR
            | Op::ObjInitP
            | Op::ObjGetR
            | Op::ObjGetP
            | Op::ObjSetR
            | Op::ObjSetP
            | Op::ObjTake
            | Op::ObjPut
            | Op::StrK
            | Op::StrCat
            | Op::StrEq
            | Op::StrLen
            | Op::StrFromI
            | Op::StrFromF
            | Op::StrFromB
            | Op::IsNull
            | Op::UnwrapR
    };
}
pub(super) use rc_pat;
