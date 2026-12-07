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
    rc_list_new_p => |p, rcb, out, ins, f| { put(rcb.add(a_of(ins)), new_list_stride(KIND_LIST_P, c_of(ins), b_of(ins)) as usize); if over_budget() { return Err(Trap::OutOfMemory); } Ok(()) };
    rc_list_new_r => |p, rcb, out, ins, f| { put(rcb.add(a_of(ins)), new_list(KIND_LIST_R, b_of(ins)) as usize); if over_budget() { return Err(Trap::OutOfMemory); } Ok(()) };
    rc_list_push_p => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_LIST_P)? as *mut ListObj;
        let data = &mut (*o).data;
        if data.len() >= max_words(stride_of((*o).hdr.meta)) { return Err(Trap::OutOfMemory); }
        data.push(*p.add(b_of(ins)));
        charge(8);
        if over_budget() { return Err(Trap::OutOfMemory); }
        Ok(())
    };
    rc_list_push_r => |p, rcb, out, ins, f| {
        let o = unique(rcb.add(a_of(ins)), KIND_LIST_R)? as *mut ListObj;
        let data = &mut (*o).data;
        if data.len() >= MAX_LIST_LEN { return Err(Trap::OutOfMemory); }
        let src = rcb.add(b_of(ins));
        data.push(*src as u64);
        *src = 0;
        charge(8);
        if over_budget() { return Err(Trap::OutOfMemory); }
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
    rc_list_trunc => |p, rcb, out, ins, f| {
        // keep the first `n` elements (`xs.truncate(n)`; `pop` and `clear` are built on it)
        let h = *rcb.add(a_of(ins)) as *mut ObjHeader;
        if h.is_null() { return Err(Trap::BadObject); }
        let k = kind_of(h);
        if k != KIND_LIST_P && k != KIND_LIST_R { return Err(Trap::BadObject); }
        let o = unique(rcb.add(a_of(ins)), k)? as *mut ListObj;
        let stride = stride_of((*o).hdr.meta);
        let n = *p.add(b_of(ins)) as i64;
        if n < 0 { return Err(Trap::IndexOutOfBounds); }
        let keep = (n as usize).saturating_mul(stride);
        let data = &mut (*o).data;
        if keep < data.len() {
            if k == KIND_LIST_R {
                for &v in &data[keep..] { release(v as usize); }
            }
            data.truncate(keep);
        }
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
        if over_budget() { return Err(Trap::OutOfMemory); }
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
        if over_budget() { return Err(Trap::OutOfMemory); }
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
    // ---- the string library (L4h). Indices are byte offsets into the UTF-8 text.
    str_find => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let y = expect(*rcb.add(c_of(ins)), KIND_STR)? as *mut StrObj;
        *p.add(a_of(ins)) = match (*x).s.find(&*(*y).s) { Some(i) => i as u64, None => -1i64 as u64 };
        Ok(())
    };
    str_slice => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let s: &str = &(*x).s;
        let n = s.len() as i64;
        let mut lo = (*p.add(c_of(ins)) as i64).clamp(0, n) as usize;
        let mut hi = (*p.add(c_of(ins) + 1) as i64).clamp(0, n) as usize;
        // never split a character: the start moves up, the end moves down
        while lo < s.len() && !s.is_char_boundary(lo) { lo += 1; }
        while hi > lo && !s.is_char_boundary(hi) { hi -= 1; }
        let piece: &str = if hi > lo { &s[lo..hi] } else { "" };
        put(rcb.add(a_of(ins)), new_str(piece) as usize);
        if over_budget() { return Err(Trap::OutOfMemory); }
        Ok(())
    };
    str_byte => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let i = *p.add(c_of(ins)) as usize;
        *p.add(a_of(ins)) = match (*x).s.as_bytes().get(i) { Some(&b) => b as u64, None => -1i64 as u64 };
        Ok(())
    };
    str_map => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let s: &str = &(*x).s;
        let r: String = match c_of(ins) {
            0 => s.trim().to_string(),
            1 => s.trim_start().to_string(),
            2 => s.trim_end().to_string(),
            3 => s.to_uppercase(),
            _ => s.to_lowercase(),
        };
        if r.len() > MAX_STR_LEN { return Err(Trap::OutOfMemory); }
        put(rcb.add(a_of(ins)), new_str(r) as usize);
        if over_budget() { return Err(Trap::OutOfMemory); }
        Ok(())
    };
    str_parse => |p, rcb, out, ins, f| {
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let s: &str = &(*x).s;
        let (ok, bits): (bool, u64) = match c_of(ins) {
            0 | 1 => match s.parse::<i64>() { Ok(v) => (true, v as u64), Err(_) => (false, 0) },
            _ => match s.parse::<f64>() {
                Ok(v) if v.is_finite() => (true, v.to_bits()),
                _ => (false, 0),
            },
        };
        *p.add(a_of(ins)) = if c_of(ins) & 1 == 0 { ok as u64 } else { bits };
        Ok(())
    };
    str_fixed => |p, rcb, out, ins, f| {
        let x = f64::from_bits(*p.add(b_of(ins)));
        let prec = *p.add(c_of(ins)) as i64;
        // a negative count is "as the shortest f32 text" (the components of a `Vec3` are f32)
        let t = if prec < 0 { format!("{:?}", x as f32) } else { format!("{x:.p$}", p = prec.min(30) as usize) };
        put(rcb.add(a_of(ins)), new_str(t) as usize);
        Ok(())
    };
    str_pad => |p, rcb, out, ins, f| {
        // spec: bits 0..21 fill char, 21..23 align (1 left, 2 right, 3 centre), bit 23 zero-pad, bits 24..40 width
        let x = expect(*rcb.add(b_of(ins)), KIND_STR)? as *mut StrObj;
        let s: &str = &(*x).s;
        let spec = *p.add(c_of(ins));
        let fill = char::from_u32((spec & 0x1f_ffff) as u32).unwrap_or(' ');
        let align = (spec >> 21) & 3;
        let zero = (spec >> 23) & 1 == 1;
        let width = ((spec >> 24) & 0xffff) as usize;
        let len = s.chars().count();
        if len >= width {
            let o = *rcb.add(b_of(ins));
            retain(o);
            put(rcb.add(a_of(ins)), o);
            return Ok(());
        }
        let pad = width - len;
        let mut r = String::with_capacity(s.len() + pad * fill.len_utf8());
        if zero {
            // zeros go between the sign and the digits
            let (sign, digits) = match s.strip_prefix(['-', '+']) { Some(d) => (&s[..1], d), None => ("", s) };
            r.push_str(sign);
            for _ in 0..pad { r.push('0'); }
            r.push_str(digits);
        } else {
            let (l, rt) = match align { 1 => (0, pad), 3 => (pad / 2, pad - pad / 2), _ => (pad, 0) };
            for _ in 0..l { r.push(fill); }
            r.push_str(s);
            for _ in 0..rt { r.push(fill); }
        }
        if r.len() > MAX_STR_LEN { return Err(Trap::OutOfMemory); }
        put(rcb.add(a_of(ins)), new_str(r) as usize);
        if over_budget() { return Err(Trap::OutOfMemory); }
        Ok(())
    };
    str_radix => |p, rcb, out, ins, f| {
        let v = *p.add(b_of(ins)) as i64;
        let (sign, m) = (if v < 0 { "-" } else { "" }, v.unsigned_abs());
        let t = match c_of(ins) {
            0 => format!("{sign}{m:x}"),
            1 => format!("{sign}{m:X}"),
            2 => format!("{sign}{m:b}"),
            _ => format!("{sign}{m:o}"),
        };
        put(rcb.add(a_of(ins)), new_str(t) as usize);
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

// ---- maps and sets -----------------------------------------------------------------------

#[inline(always)]
unsafe fn map_of(slot: usize) -> Result<*mut MapObj, Trap> {
    unsafe { Ok(expect(slot, KIND_MAP)? as *mut MapObj) }
}

/// The index key of a word operand or a string operand.
#[inline(always)]
unsafe fn key_w(p: *mut u64, r: usize) -> HKey {
    unsafe { HKey::W(*p.add(r)) }
}
#[inline(always)]
unsafe fn key_s(rcb: *mut usize, r: usize) -> Result<HKey, Trap> {
    unsafe {
        let s = expect(*rcb.add(r), KIND_STR)?;
        Ok(str_key(s as usize))
    }
}

#[inline(always)]
fn uncharge_entry() {
    // the entry's bytes (kept in step with `charge(MAP_ENTRY_BYTES)` on insert)
    obj_uncharge(MAP_ENTRY_BYTES);
}

/// Insert or update. `kw`: word key (else the string in rc register `kreg`), `val`: where the
/// value comes from. The key and an rc value are **moved** out of their registers.
unsafe fn map_set(
    p: *mut u64,
    rcb: *mut usize,
    ins: u32,
    key_is_str: bool,
    val_is_rc: bool,
) -> RcR {
    unsafe {
        let slot = rcb.add(a_of(ins));
        let m = unique(slot, KIND_MAP)? as *mut MapObj;
        let fl = (*m).flags();
        if (fl & MAP_KEY_STR != 0) != key_is_str
            || (fl & MAP_VAL_RC != 0) != val_is_rc
            || fl & MAP_SET != 0
        {
            return Err(Trap::BadObject);
        }
        let hk = if key_is_str {
            key_s(rcb, b_of(ins))?
        } else {
            key_w(p, b_of(ins))
        };
        let new_val: u64 = if val_is_rc {
            *rcb.add(c_of(ins)) as u64
        } else {
            *p.add(c_of(ins))
        };
        match (*m).find(&hk) {
            Some(i) => {
                let old = std::mem::replace(&mut (*m).vals[i], new_val);
                if val_is_rc {
                    *rcb.add(c_of(ins)) = 0;
                    release(old as usize);
                }
                if key_is_str {
                    // the key stays; the new key pointer is not needed
                    let kp = rcb.add(b_of(ins));
                    let old_k = *kp;
                    *kp = 0;
                    release(old_k);
                }
            }
            None => {
                if (*m).keys.len() >= MAX_LIST_LEN {
                    return Err(Trap::OutOfMemory);
                }
                let pos = (*m).keys.len() as u32;
                (*m).index.insert(hk, pos);
                if key_is_str {
                    let kp = rcb.add(b_of(ins));
                    (*m).keys.push(*kp as u64);
                    *kp = 0;
                } else {
                    (*m).keys.push(*p.add(b_of(ins)));
                }
                (*m).vals.push(new_val);
                if val_is_rc {
                    *rcb.add(c_of(ins)) = 0;
                }
                charge(MAP_ENTRY_BYTES);
                if over_budget() {
                    return Err(Trap::OutOfMemory);
                }
            }
        }
        Ok(())
    }
}

unsafe fn set_add(p: *mut u64, rcb: *mut usize, ins: u32, key_is_str: bool) -> RcR {
    unsafe {
        let slot = rcb.add(a_of(ins));
        let m = unique(slot, KIND_MAP)? as *mut MapObj;
        let fl = (*m).flags();
        if (fl & MAP_KEY_STR != 0) != key_is_str || fl & MAP_SET == 0 {
            return Err(Trap::BadObject);
        }
        let hk = if key_is_str {
            key_s(rcb, b_of(ins))?
        } else {
            key_w(p, b_of(ins))
        };
        if (*m).find(&hk).is_none() {
            if (*m).keys.len() >= MAX_LIST_LEN {
                return Err(Trap::OutOfMemory);
            }
            let pos = (*m).keys.len() as u32;
            (*m).index.insert(hk, pos);
            if key_is_str {
                let kp = rcb.add(b_of(ins));
                (*m).keys.push(*kp as u64);
                *kp = 0;
            } else {
                (*m).keys.push(*p.add(b_of(ins)));
            }
            charge(MAP_ENTRY_BYTES);
            if over_budget() {
                return Err(Trap::OutOfMemory);
            }
        } else if key_is_str {
            let kp = rcb.add(b_of(ins));
            let old = *kp;
            *kp = 0;
            release(old);
        }
        Ok(())
    }
}

/// `a`: the destination, `b`: the map, `c`: the key.
unsafe fn map_get(
    p: *mut u64,
    rcb: *mut usize,
    ins: u32,
    key_is_str: bool,
    val_is_rc: bool,
) -> RcR {
    unsafe {
        let m = map_of(*rcb.add(b_of(ins)))?;
        let fl = (*m).flags();
        if (fl & MAP_KEY_STR != 0) != key_is_str
            || (fl & MAP_VAL_RC != 0) != val_is_rc
            || fl & MAP_SET != 0
        {
            return Err(Trap::BadObject);
        }
        let hk = if key_is_str {
            key_s(rcb, c_of(ins))?
        } else {
            key_w(p, c_of(ins))
        };
        let found = (*m).find(&hk).map(|i| (*m).vals[i]);
        if val_is_rc {
            let v = found.unwrap_or(0) as usize;
            retain(v);
            put(rcb.add(a_of(ins)), v);
        } else {
            match found {
                Some(v) => {
                    *p.add(a_of(ins)) = 1;
                    *p.add(a_of(ins) + 1) = v;
                }
                None => *p.add(a_of(ins)) = 0,
            }
        }
        Ok(())
    }
}

unsafe fn map_has(p: *mut u64, rcb: *mut usize, ins: u32, key_is_str: bool) -> RcR {
    unsafe {
        let m = map_of(*rcb.add(b_of(ins)))?;
        if ((*m).flags() & MAP_KEY_STR != 0) != key_is_str {
            return Err(Trap::BadObject);
        }
        let hk = if key_is_str {
            key_s(rcb, c_of(ins))?
        } else {
            key_w(p, c_of(ins))
        };
        *p.add(a_of(ins)) = (*m).find(&hk).is_some() as u64;
        Ok(())
    }
}

/// Remove a key; `a` receives whether it was present.
unsafe fn map_remove(p: *mut u64, rcb: *mut usize, ins: u32, key_is_str: bool) -> RcR {
    unsafe {
        let slot = rcb.add(b_of(ins));
        let m = unique(slot, KIND_MAP)? as *mut MapObj;
        let fl = (*m).flags();
        if (fl & MAP_KEY_STR != 0) != key_is_str {
            return Err(Trap::BadObject);
        }
        let hk = if key_is_str {
            key_s(rcb, c_of(ins))?
        } else {
            key_w(p, c_of(ins))
        };
        match (*m).find(&hk) {
            Some(i) => {
                let (k, v) = (*m).remove_at(i, &hk);
                uncharge_entry();
                if fl & MAP_KEY_STR != 0 {
                    release(k as usize);
                }
                if let Some(v) = v
                    && fl & MAP_VAL_RC != 0
                {
                    release(v as usize);
                }
                *p.add(a_of(ins)) = 1;
            }
            None => *p.add(a_of(ins)) = 0,
        }
        Ok(())
    }
}

rc_ops! {
    rc_map_new => |p, rcb, out, ins, f| {
        put(rcb.add(a_of(ins)), new_map(b_of(ins) as u32) as usize);
        Ok(())
    };
    rc_map_set_pp => |p, rcb, out, ins, f| map_set(p, rcb, ins, false, false);
    rc_map_set_pr => |p, rcb, out, ins, f| map_set(p, rcb, ins, false, true);
    rc_map_set_rp => |p, rcb, out, ins, f| map_set(p, rcb, ins, true, false);
    rc_map_set_rr => |p, rcb, out, ins, f| map_set(p, rcb, ins, true, true);
    rc_set_add_p => |p, rcb, out, ins, f| set_add(p, rcb, ins, false);
    rc_set_add_r => |p, rcb, out, ins, f| set_add(p, rcb, ins, true);
    rc_map_get_pp => |p, rcb, out, ins, f| map_get(p, rcb, ins, false, false);
    rc_map_get_pr => |p, rcb, out, ins, f| map_get(p, rcb, ins, false, true);
    rc_map_get_rp => |p, rcb, out, ins, f| map_get(p, rcb, ins, true, false);
    rc_map_get_rr => |p, rcb, out, ins, f| map_get(p, rcb, ins, true, true);
    rc_map_has_p => |p, rcb, out, ins, f| map_has(p, rcb, ins, false);
    rc_map_has_r => |p, rcb, out, ins, f| map_has(p, rcb, ins, true);
    rc_map_remove_p => |p, rcb, out, ins, f| map_remove(p, rcb, ins, false);
    rc_map_remove_r => |p, rcb, out, ins, f| map_remove(p, rcb, ins, true);
    rc_map_len => |p, rcb, out, ins, f| {
        let m = map_of(*rcb.add(b_of(ins)))?;
        *p.add(a_of(ins)) = (*m).keys.len() as u64;
        Ok(())
    };
    rc_map_keys => |p, rcb, out, ins, f| {
        let m = map_of(*rcb.add(b_of(ins)))?;
        let str_keys = (*m).flags() & MAP_KEY_STR != 0;
        let l = new_list(if str_keys { KIND_LIST_R } else { KIND_LIST_P }, (*m).keys.len());
        if str_keys {
            for &k in (*m).keys.iter() { retain(k as usize); }
        }
        (*(l as *mut ListObj)).data.extend_from_slice(&(*m).keys);
        charge((*m).keys.len() * 8);
        if over_budget() { return Err(Trap::OutOfMemory); }
        put(rcb.add(a_of(ins)), l as usize);
        Ok(())
    };
    rc_map_values => |p, rcb, out, ins, f| {
        let m = map_of(*rcb.add(b_of(ins)))?;
        let fl = (*m).flags();
        if fl & MAP_SET != 0 { return Err(Trap::BadObject); }
        let vrc = fl & MAP_VAL_RC != 0;
        let l = new_list(if vrc { KIND_LIST_R } else { KIND_LIST_P }, (*m).vals.len());
        if vrc {
            for &v in (*m).vals.iter() { retain(v as usize); }
        }
        (*(l as *mut ListObj)).data.extend_from_slice(&(*m).vals);
        charge((*m).vals.len() * 8);
        if over_budget() { return Err(Trap::OutOfMemory); }
        put(rcb.add(a_of(ins)), l as usize);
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
            ListTrunc rc_list_trunc h_list_trunc;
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
            StrFind str_find h_str_find;
            StrSlice str_slice h_str_slice;
            StrByte str_byte h_str_byte;
            StrMap str_map h_str_map;
            StrParse str_parse h_str_parse;
            StrFixed str_fixed h_str_fixed;
            StrPad str_pad h_str_pad;
            StrRadix str_radix h_str_radix;
            StrFromI str_from_i h_str_from_i;
            StrFromF str_from_f h_str_from_f;
            StrFromB str_from_b h_str_from_b;
            IsNull is_null h_is_null;
            UnwrapR unwrap_r h_unwrap_r;
            MapNew rc_map_new h_map_new;
            MapSetPP rc_map_set_pp h_map_set_pp;
            MapSetPR rc_map_set_pr h_map_set_pr;
            MapSetRP rc_map_set_rp h_map_set_rp;
            MapSetRR rc_map_set_rr h_map_set_rr;
            SetAddP rc_set_add_p h_set_add_p;
            SetAddR rc_set_add_r h_set_add_r;
            MapGetPP rc_map_get_pp h_map_get_pp;
            MapGetPR rc_map_get_pr h_map_get_pr;
            MapGetRP rc_map_get_rp h_map_get_rp;
            MapGetRR rc_map_get_rr h_map_get_rr;
            MapHasP rc_map_has_p h_map_has_p;
            MapHasR rc_map_has_r h_map_has_r;
            MapRemoveP rc_map_remove_p h_map_remove_p;
            MapRemoveR rc_map_remove_r h_map_remove_r;
            MapLen rc_map_len h_map_len;
            MapKeys rc_map_keys h_map_keys;
            MapValues rc_map_values h_map_values;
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
            | Op::ListTrunc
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
            | Op::StrFind
            | Op::StrSlice
            | Op::StrByte
            | Op::StrMap
            | Op::StrParse
            | Op::StrFixed
            | Op::StrPad
            | Op::StrRadix
            | Op::StrFromI
            | Op::StrFromF
            | Op::StrFromB
            | Op::IsNull
            | Op::UnwrapR
            | Op::MapNew
            | Op::MapSetPP
            | Op::MapSetPR
            | Op::MapSetRP
            | Op::MapSetRR
            | Op::SetAddP
            | Op::SetAddR
            | Op::MapGetPP
            | Op::MapGetPR
            | Op::MapGetRP
            | Op::MapGetRR
            | Op::MapHasP
            | Op::MapHasR
            | Op::MapRemoveP
            | Op::MapRemoveR
            | Op::MapLen
            | Op::MapKeys
            | Op::MapValues
    };
}
pub(super) use rc_pat;
