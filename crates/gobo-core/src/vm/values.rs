//! Crossing the host boundary with whole values: [`Vm::call_values`] runs a function whose
//! parameters and result are `data`/`struct` values, strings, lists and options, using the
//! [`Value`] type of the type table as the currency. This is how the Studio runs a `validate`
//! function on an instance it read from a `.data.ron` file, and how the REPL prints a result.
//!
//! The VM's own layout (flat structs in prim slots, heap structs as objects) is internal: the
//! host sees [`Value`]s, and the layout follows from the program's struct table.
#![allow(unsafe_code)]
use super::obj::*;
use super::{ErrorKind, ScriptError, Vm};
use crate::schema::Value;
use crate::ty::{Shape, Ty, Types};

fn bad(m: impl Into<String>) -> ScriptError {
    ScriptError {
        kind: ErrorKind::BadCall(m.into()),
        frames: vec![],
    }
}

/// A stable non-zero id for an asset path (a placeholder for the host's asset registry).
fn asset_id(path: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in path.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h | 1
}

struct Cx<'a> {
    tys: Types<'a>,
}

impl Cx<'_> {
    fn field<'v>(v: &'v [(String, Value)], name: &str) -> Option<&'v Value> {
        v.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Encode a prim-shaped value into `out` (its slots).
    fn flat(&self, v: &Value, t: Ty, out: &mut Vec<u64>) -> Result<(), String> {
        match (t, v) {
            (Ty::Int, Value::Int(i)) => out.push(*i as u64),
            (Ty::Float, Value::Float(f)) => out.push(f.to_bits()),
            (Ty::Float, Value::Int(i)) => out.push((*i as f64).to_bits()),
            (Ty::Bool, Value::Bool(b)) => out.push(*b as u64),
            (Ty::Vec3, Value::Vec(c)) if c.len() == 3 => {
                let f = |i: usize| (c[i] as f32).to_bits() as u64;
                out.push(f(0) | f(1) << 32);
                out.push(f(2));
            }
            (Ty::Asset(_), Value::Str(s)) => out.push(asset_id(s)),
            (Ty::Asset(_), Value::None) => out.push(0),
            (Ty::Struct(sid), Value::Vec(c)) => {
                let info = &self.tys.structs[sid as usize];
                let named = info
                    .fields
                    .iter()
                    .zip(c)
                    .map(|(f, x)| (f.name.clone(), Value::Float(*x)))
                    .collect();
                self.flat(&Value::Struct(named), t, out)?;
            }
            (Ty::Struct(sid), Value::Color(c)) => {
                let info = &self.tys.structs[sid as usize];
                let named = info
                    .fields
                    .iter()
                    .zip(c)
                    .map(|(f, x)| (f.name.clone(), Value::Float(*x)))
                    .collect();
                self.flat(&Value::Struct(named), t, out)?;
            }
            (Ty::Struct(sid), v) => {
                let info = &self.tys.structs[sid as usize];
                let mut slots = vec![0u64; info.width as usize];
                for f in &info.fields {
                    let fv = match v {
                        Value::Struct(fs) => Self::field(fs, &f.name),
                        _ => None,
                    }
                    .ok_or_else(|| format!("missing field `{}.{}`", info.name, f.name))?;
                    let mut part = Vec::new();
                    self.flat(fv, f.ty, &mut part)?;
                    slots[f.offset as usize..f.offset as usize + part.len()].copy_from_slice(&part);
                }
                out.extend(slots);
            }
            (Ty::Opt(i), v) => {
                let inner = self.tys.tab.inner(i);
                let w = self.tys.width(inner) as usize;
                match v {
                    Value::None => out.extend(std::iter::repeat_n(0, w + 1)),
                    Value::Some(x) => {
                        out.push(1);
                        self.flat(x, inner, out)?;
                    }
                    other => {
                        out.push(1);
                        self.flat(other, inner, out)?;
                    }
                }
            }
            (t, v) => return Err(format!("cannot pass {v:?} as `{}`", self.tys.name(t))),
        }
        Ok(())
    }

    /// Encode an rc-shaped value as an owned object pointer (0 for `none`).
    fn obj(&self, v: &Value, t: Ty) -> Result<usize, String> {
        match (t, v) {
            (Ty::Str, Value::Str(s)) => {
                if s.len() > MAX_STR_LEN {
                    return Err("string too long".into());
                }
                Ok(new_str(s.as_str()) as usize)
            }
            (Ty::List(i), Value::List(xs)) => {
                let el = self.tys.tab.elem(i);
                if xs.len() > MAX_LIST_LEN {
                    return Err("list too long".into());
                }
                if self.tys.is_rc(el) {
                    let l = new_list(KIND_LIST_R, xs.len());
                    for x in xs {
                        match self.obj(x, el) {
                            Ok(p) => unsafe { (*(l as *mut ListObj)).data.push(p as u64) },
                            Err(e) => {
                                unsafe { release(l as usize) };
                                return Err(e);
                            }
                        }
                    }
                    Ok(l as usize)
                } else {
                    let stride = self.tys.width(el).max(1) as usize;
                    let l = new_list_stride(KIND_LIST_P, stride, xs.len() * stride);
                    for x in xs {
                        let mut w = Vec::new();
                        if let Err(e) = self.flat(x, el, &mut w) {
                            unsafe { release(l as usize) };
                            return Err(e);
                        }
                        unsafe { (*(l as *mut ListObj)).data.extend_from_slice(&w) };
                    }
                    Ok(l as usize)
                }
            }
            (Ty::Opt(i), v) => {
                let inner = self.tys.tab.inner(i);
                match v {
                    Value::None => Ok(0),
                    Value::Some(x) => self.obj(x, inner),
                    other => self.obj(other, inner),
                }
            }
            (Ty::Struct(sid), Value::Struct(fs)) => {
                let info = &self.tys.structs[sid as usize];
                let o = unsafe { new_struct(info.nrc as usize, info.nprim as usize) };
                for f in &info.fields {
                    let r = (|| -> Result<(), String> {
                        let fv = Self::field(fs, &f.name)
                            .ok_or_else(|| format!("missing field `{}.{}`", info.name, f.name))?;
                        if self.tys.is_rc(f.ty) {
                            let p = self.obj(fv, f.ty)?;
                            unsafe { *words(o).add(f.offset as usize) = p as u64 };
                        } else {
                            let mut w = Vec::new();
                            self.flat(fv, f.ty, &mut w)?;
                            let base = info.nrc as usize + f.offset as usize;
                            for (k, x) in w.iter().enumerate() {
                                unsafe { *words(o).add(base + k) = *x };
                            }
                        }
                        Ok(())
                    })();
                    if let Err(e) = r {
                        unsafe { release(o as usize) };
                        return Err(e);
                    }
                }
                Ok(o as usize)
            }
            (t, v) => Err(format!("cannot pass {v:?} as `{}`", self.tys.name(t))),
        }
    }

    fn decode_flat(&self, t: Ty, w: &[u64]) -> Value {
        match t {
            Ty::Int => Value::Int(w[0] as i64),
            Ty::Float => Value::Float(f64::from_bits(w[0])),
            Ty::Bool => Value::Bool(w[0] != 0),
            Ty::Vec3 => Value::Vec(vec![
                f32::from_bits(w[0] as u32) as f64,
                f32::from_bits((w[0] >> 32) as u32) as f64,
                f32::from_bits(w[1] as u32) as f64,
            ]),
            Ty::Asset(_) => {
                if w[0] == 0 {
                    Value::None
                } else {
                    Value::Int(w[0] as i64)
                }
            }
            Ty::Struct(sid) => {
                let info = &self.tys.structs[sid as usize];
                Value::Struct(
                    info.fields
                        .iter()
                        .map(|f| {
                            let n = self.tys.width(f.ty) as usize;
                            (
                                f.name.clone(),
                                self.decode_flat(
                                    f.ty,
                                    &w[f.offset as usize..f.offset as usize + n],
                                ),
                            )
                        })
                        .collect(),
                )
            }
            Ty::Opt(i) => {
                let inner = self.tys.tab.inner(i);
                if w[0] == 0 {
                    Value::None
                } else {
                    Value::Some(Box::new(self.decode_flat(inner, &w[1..])))
                }
            }
            _ => Value::None,
        }
    }

    unsafe fn decode_obj(&self, p: usize, t: Ty) -> Value {
        unsafe {
            if p == 0 {
                return Value::None;
            }
            let o = p as *mut ObjHeader;
            match (t, kind_of(o)) {
                (Ty::Str, KIND_STR) => Value::Str((*(o as *mut StrObj)).s.to_string()),
                (Ty::List(i), KIND_LIST_P | KIND_LIST_R) => {
                    let el = self.tys.tab.elem(i);
                    let data = &(*(o as *mut ListObj)).data;
                    if self.tys.is_rc(el) {
                        Value::List(
                            data.iter()
                                .map(|&x| self.decode_obj(x as usize, el))
                                .collect(),
                        )
                    } else {
                        let stride = stride_of((*o).meta);
                        Value::List(
                            data.chunks(stride)
                                .map(|c| self.decode_flat(el, c))
                                .collect(),
                        )
                    }
                }
                (Ty::Opt(i), _) => {
                    let inner = self.tys.tab.inner(i);
                    Value::Some(Box::new(self.decode_obj(p, inner)))
                }
                (Ty::Struct(sid), KIND_STRUCT) => {
                    let info = &self.tys.structs[sid as usize];
                    let w = words(o);
                    Value::Struct(
                        info.fields
                            .iter()
                            .map(|f| {
                                let v = if self.tys.is_rc(f.ty) {
                                    self.decode_obj(*w.add(f.offset as usize) as usize, f.ty)
                                } else {
                                    let n = self.tys.width(f.ty) as usize;
                                    let base = info.nrc as usize + f.offset as usize;
                                    let ws: Vec<u64> = (0..n).map(|k| *w.add(base + k)).collect();
                                    self.decode_flat(f.ty, &ws)
                                };
                                (f.name.clone(), v)
                            })
                            .collect(),
                    )
                }
                _ => Value::None,
            }
        }
    }
}

impl Vm {
    /// Safe form of [`Vm::call_values`] for programs that import no host function (no context
    /// pointer is needed): scripts run by the CLI, the REPL and validators.
    pub fn call_values_hostless(
        &mut self,
        func: u32,
        args: &[Value],
    ) -> Result<Value, ScriptError> {
        if !self.prog.host.is_empty() {
            return Err(bad(
                "the program imports host functions: use `call_values` with a context",
            ));
        }
        // SAFETY: no host function can be called, so the context pointer is never read.
        unsafe { self.call_values(std::ptr::null_mut(), func, args) }
    }

    /// Call `func` with `args` as values and return its result as a value.
    ///
    /// Parameters and the result may be any type except `var` parameters; lists of multi-slot
    /// elements cannot cross yet. Heap values are built for the call and released after it.
    ///
    /// # Safety
    /// As [`Vm::call`].
    pub unsafe fn call_values(
        &mut self,
        ctx: *mut (),
        func: u32,
        args: &[Value],
    ) -> Result<Value, ScriptError> {
        let prog = self.prog.clone();
        let Some(f) = prog.funcs.get(func as usize) else {
            return Err(bad(format!("no function #{func}")));
        };
        if args.len() != f.param_tys.len() {
            return Err(bad(format!(
                "`{}` takes {} arguments, got {}",
                f.name,
                f.param_tys.len(),
                args.len()
            )));
        }
        let cx = Cx {
            tys: Types {
                structs: &prog.structs,
                tab: &prog.tab,
            },
        };
        let mut prim: Vec<u64> = Vec::new();
        let mut rcs: Vec<usize> = Vec::new();
        let release_all = |rcs: &[usize]| {
            for &p in rcs {
                unsafe { release(p) };
            }
        };
        for (a, &t) in args.iter().zip(&f.param_tys) {
            let r = if cx.tys.is_rc(t) {
                cx.obj(a, t).map(|p| rcs.push(p))
            } else {
                cx.flat(a, t, &mut prim)
            };
            if let Err(e) = r {
                release_all(&rcs);
                return Err(bad(e));
            }
        }
        if prim.len() != f.param_slots as usize || rcs.len() != f.rc_params as usize {
            release_all(&rcs);
            return Err(bad("argument layout does not match the function"));
        }
        if let Err(e) = self.reserve_entry(func) {
            release_all(&rcs);
            return Err(e);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(prim.as_ptr(), self.p_ptr, prim.len());
            for (k, p) in rcs.iter().enumerate() {
                *self.r_ptr.add(k) = *p;
            }
            self.enter(ctx, func)?;
            let ret_ty = f.ret_ty;
            match cx.tys.shape(ret_ty) {
                Shape::Rc => {
                    let p = *self.r_ptr;
                    let v = cx.decode_obj(p, ret_ty);
                    *self.r_ptr = 0;
                    release(p);
                    Ok(v)
                }
                Shape::Prim(w) => {
                    let ws = std::slice::from_raw_parts(self.p_ptr, w as usize);
                    Ok(cx.decode_flat(ret_ty, ws))
                }
                Shape::Unit => Ok(Value::Struct(vec![])),
            }
        }
    }
}
