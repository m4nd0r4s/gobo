//! Crossing the host boundary with whole values: [`Vm::call_values`] runs a function whose
//! parameters and result are `data`/`struct` values, strings, lists and options, using the
//! [`Value`] type of the type table as the currency. This is how the Studio runs a `validate`
//! function on an instance it read from a `.data.ron` file, and how the REPL prints a result.
//!
//! The VM's own layout (flat structs in prim slots, heap structs as objects) is internal: the
//! host sees [`Value`]s, and the layout follows from the program's struct table.
#![allow(unsafe_code)]
// Objects are only reachable through the VM (see `obj.rs`).
#![allow(dangerous_implicit_autorefs)]
use super::obj::*;
use super::{ErrorKind, ScriptError, Vm};
use crate::schema::Value;

/// What a function the host does not implement gives for an entity: nobody (the bits of Bevy's `Entity::PLACEHOLDER`: no world makes it alive, and a host reads it without panicking, which all zeros makes it do).
pub const NO_ENTITY: u64 = 1;
use crate::ty::{Shape, Ty, Types};

fn bad(m: impl Into<String>) -> ScriptError {
    ScriptError {
        kind: ErrorKind::BadCall(m.into()),
        frames: vec![],
        message: None,
    }
}

fn asset_id(path: &str) -> u64 {
    crate::assets::asset_id(path)
}

struct Cx<'a> {
    tys: Types<'a>,
}

impl Cx<'_> {
    /// A tuple, curve or gradient value as the plain struct value the layout code expects.
    fn as_struct(&self, sid: u32, v: &Value) -> Option<Value> {
        let info = &self.tys.structs[sid as usize];
        let named = |vals: Vec<Value>| {
            Value::Struct(
                info.fields
                    .iter()
                    .zip(vals)
                    .map(|(f, x)| (f.name.clone(), x))
                    .collect(),
            )
        };
        match v {
            Value::Tuple(xs) if info.tuple && xs.len() == info.fields.len() => {
                Some(named(xs.clone()))
            }
            Value::Curve(ks) if info.name == "Curve" => Some(named(vec![Value::List(
                ks.iter()
                    .map(|(t, v)| {
                        Value::Struct(vec![
                            ("t".into(), Value::Float(*t)),
                            ("value".into(), Value::Float(*v)),
                        ])
                    })
                    .collect(),
            )])),
            Value::Gradient(ss) if info.name == "Gradient" => Some(named(vec![Value::List(
                ss.iter()
                    .map(|(t, c)| {
                        Value::Struct(vec![
                            ("t".into(), Value::Float(*t)),
                            ("color".into(), Value::Color(*c)),
                        ])
                    })
                    .collect(),
            )])),
            _ => None,
        }
    }

    /// A map key as the word stored in the object (an owned string pointer) and its index key.
    fn map_key(&self, k: &Value, t: Ty) -> Result<(u64, HKey), String> {
        if t == Ty::Str {
            let p = self.obj(k, t)?;
            Ok((p as u64, unsafe { str_key(p) }))
        } else {
            let mut w = Vec::new();
            self.flat(k, t, &mut w)?;
            Ok((w[0], HKey::W(w[0])))
        }
    }

    /// The variant number of an enum value.
    fn variant_of(&self, en: u32, v: &Value) -> Result<usize, String> {
        let info = &self.tys.tab.enums[en as usize];
        match v {
            Value::Enum { variant, .. } => info
                .variants
                .iter()
                .position(|x| x.name == *variant)
                .ok_or_else(|| format!("`{}` has no variant `{variant}`", info.name)),
            Value::Int(i) if (0..info.variants.len() as i64).contains(i) => Ok(*i as usize),
            other => Err(format!("cannot pass {other:?} as `{}`", info.name)),
        }
    }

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
            (Ty::Entity, Value::Str(s)) => out.push(asset_id(s)),
            (Ty::Entity, Value::Int(i)) => out.push(*i as u64),
            (Ty::Enum(en), v) => out.push(self.variant_of(en, v)? as u64),
            (Ty::Struct(sid), v @ (Value::Tuple(_) | Value::Curve(_) | Value::Gradient(_))) => {
                let sv = self
                    .as_struct(sid, v)
                    .ok_or_else(|| format!("cannot pass {v:?} as `{}`", self.tys.name(t)))?;
                self.flat(&sv, t, out)?;
            }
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
                            Ok(p) => unsafe {
                                (*(l as *mut ListObj)).data.push(p as u64);
                                charge(8);
                            },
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
                        charge(w.len() * 8);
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
            (Ty::Struct(sid), v @ (Value::Tuple(_) | Value::Curve(_) | Value::Gradient(_))) => {
                let sv = self
                    .as_struct(sid, v)
                    .ok_or_else(|| format!("cannot pass {v:?} as `{}`", self.tys.name(t)))?;
                self.obj(&sv, t)
            }
            (Ty::Map(i), Value::Map(kv)) => {
                let (kt, vt) = self.tys.tab.map_kv(i);
                let boxed = !self.tys.is_rc(vt) && self.tys.width(vt) > 1;
                let val_rc = self.tys.is_rc(vt) || boxed;
                let key_str = kt == Ty::Str;
                let m = new_map((key_str as u32) | (val_rc as u32) << 1);
                for (k, x) in kv {
                    let r = (|| -> Result<(), String> {
                        let (kw, hk) = self.map_key(k, kt)?;
                        let vw = if boxed {
                            let mut w = Vec::new();
                            self.flat(x, vt, &mut w)?;
                            let b = unsafe { new_struct(0, w.len()) };
                            for (j, s) in w.iter().enumerate() {
                                unsafe { *words(b).add(j) = *s };
                            }
                            b as usize as u64
                        } else if val_rc {
                            self.obj(x, vt)? as u64
                        } else {
                            let mut w = Vec::new();
                            self.flat(x, vt, &mut w)?;
                            w[0]
                        };
                        unsafe {
                            let mo = m as *mut MapObj;
                            if let Some(i) = (*mo).find(&hk) {
                                // a later duplicate wins
                                let old = std::mem::replace(&mut (*mo).vals[i], vw);
                                if val_rc {
                                    release(old as usize);
                                }
                                if key_str {
                                    release(kw as usize);
                                }
                            } else {
                                let pos = (*mo).keys.len() as u32;
                                (*mo).index.insert(hk, pos);
                                (*mo).keys.push(kw);
                                (*mo).vals.push(vw);
                                charge(MAP_ENTRY_BYTES);
                            }
                        }
                        Ok(())
                    })();
                    if let Err(e) = r {
                        unsafe { release(m as usize) };
                        return Err(e);
                    }
                }
                Ok(m as usize)
            }
            (Ty::Set(i), Value::Set(xs)) => {
                let et = self.tys.tab.set_elem(i);
                let key_str = et == Ty::Str;
                let m = new_map((key_str as u32) | 4);
                for k in xs {
                    match self.map_key(k, et) {
                        Ok((kw, hk)) => unsafe {
                            let mo = m as *mut MapObj;
                            if (*mo).find(&hk).is_some() {
                                if key_str {
                                    release(kw as usize);
                                }
                            } else {
                                let pos = (*mo).keys.len() as u32;
                                (*mo).index.insert(hk, pos);
                                (*mo).keys.push(kw);
                                charge(MAP_ENTRY_BYTES);
                            }
                        },
                        Err(e) => {
                            unsafe { release(m as usize) };
                            return Err(e);
                        }
                    }
                }
                Ok(m as usize)
            }
            (Ty::Enum(en), v) => {
                let vi = self.variant_of(en, v)?;
                let info = &self.tys.tab.enums[en as usize];
                let var = &info.variants[vi];
                let o = unsafe { new_struct(var.nrc as usize, var.nprim as usize) };
                unsafe { *words(o).add(var.nrc as usize) = vi as u64 };
                let given: &[(String, Value)] = match v {
                    Value::Enum { fields, .. } => fields,
                    _ => &[],
                };
                for (k, f) in var.fields.iter().enumerate() {
                    let r = (|| -> Result<(), String> {
                        let fv = Self::field(given, &f.name)
                            .or_else(|| given.get(k).map(|(_, x)| x))
                            .ok_or_else(|| format!("missing field `{}::{}`", var.name, f.name))?;
                        if self.tys.is_rc(f.ty) {
                            let p = self.obj(fv, f.ty)?;
                            unsafe { *words(o).add(f.offset as usize) = p as u64 };
                        } else {
                            let mut w = Vec::new();
                            self.flat(fv, f.ty, &mut w)?;
                            let base = var.nrc as usize + f.offset as usize;
                            for (j, x) in w.iter().enumerate() {
                                unsafe { *words(o).add(base + j) = *x };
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
            Ty::Entity => Value::Int(w[0] as i64),
            Ty::Enum(en) => {
                let info = &self.tys.tab.enums[en as usize];
                match info.variants.get(w[0] as usize) {
                    Some(v) => Value::Enum {
                        variant: v.name.clone(),
                        fields: vec![],
                        named: false,
                    },
                    None => Value::None,
                }
            }
            Ty::Struct(sid) => {
                let info = &self.tys.structs[sid as usize];
                let fields: Vec<(String, Value)> = info
                    .fields
                    .iter()
                    .map(|f| {
                        let n = self.tys.width(f.ty) as usize;
                        (
                            f.name.clone(),
                            self.decode_flat(f.ty, &w[f.offset as usize..f.offset as usize + n]),
                        )
                    })
                    .collect();
                self.shape_struct(sid, fields)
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

    /// A one-word key or value: an object pointer or a prim word.
    unsafe fn decode_word(&self, w: u64, t: Ty) -> Value {
        unsafe {
            if self.tys.is_rc(t) {
                self.decode_obj(w as usize, t)
            } else {
                self.decode_flat(t, &[w, 0])
            }
        }
    }

    /// The zero value of a type: what a function the host does not implement gives back (`None`: a closure has none).
    fn zero(&self, t: Ty) -> Option<Value> {
        // an entity that is nobody: the bits of `Entity::PLACEHOLDER`, which no world makes alive and every host reads without panicking (all zeros is not an entity)
        if t == Ty::Entity {
            return Some(Value::Int(NO_ENTITY as i64));
        }
        if !self.tys.is_rc(t) && !matches!(t, Ty::Struct(_)) {
            let width = self.tys.width(t) as usize;
            return Some(self.decode_flat(t, &vec![0u64; width.max(2)]));
        }
        Some(match t {
            Ty::Str => Value::Str(String::new()),
            Ty::List(_) => Value::List(vec![]),
            Ty::Opt(_) => Value::None,
            Ty::Map(_) => Value::Map(vec![]),
            Ty::Set(_) => Value::Set(vec![]),
            Ty::Struct(sid) => {
                let info = &self.tys.structs[sid as usize];
                let fields = info
                    .fields
                    .iter()
                    .map(|f| Some((f.name.clone(), self.zero(f.ty)?)))
                    .collect::<Option<Vec<_>>>()?;
                self.shape_struct(sid, fields)
            }
            Ty::Enum(en) => {
                let info = &self.tys.tab.enums[en as usize];
                let first = info.variants.first()?;
                let fields = first
                    .fields
                    .iter()
                    .map(|f| Some((f.name.clone(), self.zero(f.ty)?)))
                    .collect::<Option<Vec<_>>>()?;
                Value::Enum {
                    variant: first.name.clone(),
                    fields,
                    named: first.named,
                }
            }
            _ => return None,
        })
    }

    /// A decoded struct as the value the host expects: tuples, curves and gradients get their
    /// own shapes, everything else stays a struct.
    fn shape_struct(&self, sid: u32, fields: Vec<(String, Value)>) -> Value {
        let info = &self.tys.structs[sid as usize];
        if info.tuple {
            return Value::Tuple(fields.into_iter().map(|(_, v)| v).collect());
        }
        let num = |v: &Value| match v {
            Value::Float(f) => Some(*f),
            Value::Int(i) => Some(*i as f64),
            _ => None,
        };
        let by = |f: &[(String, Value)], n: &str| -> Option<Value> {
            f.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone())
        };
        if info.name == "Curve"
            && let Some(Value::List(keys)) = by(&fields, "keys")
        {
            let ks: Option<Vec<(f64, f64)>> = keys
                .iter()
                .map(|k| match k {
                    Value::Struct(f) => Some((num(&by(f, "t")?)?, num(&by(f, "value")?)?)),
                    _ => None,
                })
                .collect();
            if let Some(ks) = ks {
                return Value::Curve(ks);
            }
        }
        if info.name == "Gradient"
            && let Some(Value::List(stops)) = by(&fields, "stops")
        {
            let ss: Option<Vec<(f64, [f64; 4])>> = stops
                .iter()
                .map(|k| match k {
                    Value::Struct(f) => match by(f, "color")? {
                        Value::Struct(c) => Some((
                            num(&by(f, "t")?)?,
                            [
                                num(&by(&c, "r")?)?,
                                num(&by(&c, "g")?)?,
                                num(&by(&c, "b")?)?,
                                num(&by(&c, "a")?)?,
                            ],
                        )),
                        Value::Color(c) => Some((num(&by(f, "t")?)?, c)),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            if let Some(ss) = ss {
                return Value::Gradient(ss);
            }
        }
        Value::Struct(fields)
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
                    let fields = info
                        .fields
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
                        .collect();
                    self.shape_struct(sid, fields)
                }
                (Ty::Map(i), KIND_MAP) => {
                    let (kt, vt) = self.tys.tab.map_kv(i);
                    let m = o as *mut MapObj;
                    let boxed = !self.tys.is_rc(vt) && self.tys.width(vt) > 1;
                    let kv = (*m)
                        .keys
                        .iter()
                        .zip((*m).vals.iter())
                        .map(|(&k, &x)| {
                            let key = self.decode_word(k, kt);
                            let val = if boxed {
                                let b = x as usize as *mut ObjHeader;
                                let w = self.tys.width(vt) as usize;
                                let ws: Vec<u64> = (0..w).map(|j| *words(b).add(j)).collect();
                                self.decode_flat(vt, &ws)
                            } else {
                                self.decode_word(x, vt)
                            };
                            (key, val)
                        })
                        .collect();
                    Value::Map(kv)
                }
                (Ty::Set(i), KIND_MAP) => {
                    let et = self.tys.tab.set_elem(i);
                    let m = o as *mut MapObj;
                    Value::Set((*m).keys.iter().map(|&k| self.decode_word(k, et)).collect())
                }
                (Ty::Enum(en), KIND_STRUCT) => {
                    let info = &self.tys.tab.enums[en as usize];
                    let meta = (*o).meta;
                    let w = words(o);
                    let tag = *w.add(nrc_of(meta)) as usize;
                    let Some(var) = info.variants.get(tag) else {
                        return Value::None;
                    };
                    let fields = var
                        .fields
                        .iter()
                        .map(|f| {
                            let v = if self.tys.is_rc(f.ty) {
                                self.decode_obj(*w.add(f.offset as usize) as usize, f.ty)
                            } else {
                                let n = self.tys.width(f.ty) as usize;
                                let base = nrc_of(meta) + f.offset as usize;
                                let ws: Vec<u64> = (0..n).map(|k| *w.add(base + k)).collect();
                                self.decode_flat(f.ty, &ws)
                            };
                            (f.name.clone(), v)
                        })
                        .collect();
                    Value::Enum {
                        variant: var.name.clone(),
                        fields,
                        named: var.named,
                    }
                }
                _ => Value::None,
            }
        }
    }
}

/// The value of a local of a stopped (or suspended) machine: from its prim registers or the heap
/// object an rc register points at. A register that holds no object any more (a scope that
/// ended) reads as `none`.
pub(crate) fn read_local(
    prog: &crate::bytecode::Program,
    v: &crate::bytecode::LocalVar,
    f: &super::debug::DbgFrame,
    prim: &[u64],
    rc: &[usize],
) -> Value {
    let cx = Cx {
        tys: Types {
            structs: &prog.structs,
            tab: &prog.tab,
        },
    };
    if v.rc {
        let at = f.rbase as usize + v.reg as usize;
        match rc.get(at) {
            // SAFETY: a non-null rc register of a live frame holds a retained object
            Some(&p) if p != 0 => unsafe { cx.decode_obj(p, v.ty) },
            _ => Value::None,
        }
    } else {
        let w = cx.tys.width(v.ty) as usize;
        let at = f.pbase as usize + v.reg as usize;
        match prim.get(at..at + w.max(1)) {
            Some(ws) if w > 0 => cx.decode_flat(v.ty, ws),
            _ => Value::None,
        }
    }
}

impl crate::bytecode::Program {
    /// The VM words of a **flat** value of type `ty` (every field prim-shaped): what a host writes
    /// into an instance arena. `Entity` values are the integer `Value::Int(bits)`.
    pub fn encode_flat(&self, ty: Ty, v: &Value) -> Result<Vec<u64>, String> {
        let cx = Cx {
            tys: Types {
                structs: &self.structs,
                tab: &self.tab,
            },
        };
        let mut out = Vec::new();
        cx.flat(v, ty, &mut out)?;
        Ok(out)
    }

    /// The [`Value`] of the VM words of a flat value of type `ty`.
    pub fn decode_flat(&self, ty: Ty, words: &[u64]) -> Value {
        let cx = Cx {
            tys: Types {
                structs: &self.structs,
                tab: &self.tab,
            },
        };
        cx.decode_flat(ty, words)
    }

    /// The type of the struct `name` (a behaviour, component, event, ..), if it exists.
    pub fn struct_ty(&self, name: &str) -> Option<Ty> {
        self.structs
            .iter()
            .position(|s| s.name == name)
            .map(|i| Ty::Struct(i as u32))
    }
}

impl Vm {
    /// Run the value-mode host function `idx`: decode its arguments (prim slots at `args`, rc
    /// arguments in the outgoing area `out`), call it, and encode the result (prim slots at
    /// `args`, an rc result in `out[0]`).
    ///
    /// # Safety
    /// `args` and `out` are the call's argument areas, as laid out by the compiler.
    pub(crate) unsafe fn call_host_values(
        &mut self,
        idx: usize,
        ctx: *mut (),
        args: *mut u64,
        out: *mut usize,
    ) -> Result<(), super::Trap> {
        use super::Trap;
        unsafe {
            if let Some(k) = self.host_rows.get(idx).copied().flatten() {
                return self.call_host_rows(idx, k, ctx, args, out);
            }
            if self.host_zero.get(idx).copied().unwrap_or(false) {
                return self.call_host_zero(idx, args, out);
            }
            let Some(f) = self.host_values.get(idx).copied().flatten() else {
                return Err(Trap::BadObject);
            };
            let prog = self.prog.clone();
            let sig = &prog.host[idx];
            let cx = Cx {
                tys: Types {
                    structs: &prog.structs,
                    tab: &prog.tab,
                },
            };
            let mut vals: Vec<Value> = Vec::with_capacity(sig.params.len());
            let (mut pslot, mut rslot) = (0usize, 0usize);
            for &t in &sig.params {
                if cx.tys.is_rc(t) {
                    vals.push(cx.decode_obj(*out.add(rslot), t));
                    rslot += 1;
                } else {
                    let w = cx.tys.width(t) as usize;
                    let ws: Vec<u64> = (0..w).map(|k| *args.add(pslot + k)).collect();
                    vals.push(cx.decode_flat(t, &ws));
                    pslot += w;
                }
            }
            // the callee owns the rc arguments: release them
            for k in 0..rslot {
                let p = *out.add(k);
                *out.add(k) = 0;
                release(p);
            }
            match f(ctx, &vals) {
                Ok(v) => {
                    if cx.tys.is_rc(sig.ret) {
                        match cx.obj(&v, sig.ret) {
                            Ok(p) => {
                                let old = *out;
                                *out = p;
                                release(old);
                                Ok(())
                            }
                            Err(e) => {
                                self.host_error = Some(format!("bad host result: {e}"));
                                Err(Trap::Host)
                            }
                        }
                    } else if cx.tys.width(sig.ret) > 0 {
                        let mut w = Vec::new();
                        match cx.flat(&v, sig.ret, &mut w) {
                            Ok(()) => {
                                for (k, x) in w.iter().enumerate() {
                                    *args.add(k) = *x;
                                }
                                Ok(())
                            }
                            Err(e) => {
                                self.host_error = Some(format!("bad host result: {e}"));
                                Err(Trap::Host)
                            }
                        }
                    } else {
                        Ok(())
                    }
                }
                Err(msg) => {
                    self.host_error = Some(msg);
                    Err(Trap::Host)
                }
            }
        }
    }

    /// Run a function bound with `HostEntry::Zero`: release the rc arguments and give the zero value of the result type.
    unsafe fn call_host_zero(
        &mut self,
        idx: usize,
        args: *mut u64,
        out: *mut usize,
    ) -> Result<(), super::Trap> {
        use super::Trap;
        unsafe {
            let prog = self.prog.clone();
            let sig = &prog.host[idx];
            let cx = Cx {
                tys: Types {
                    structs: &prog.structs,
                    tab: &prog.tab,
                },
            };
            let mut rslot = 0usize;
            for &t in &sig.params {
                if cx.tys.is_rc(t) {
                    let p = *out.add(rslot);
                    *out.add(rslot) = 0;
                    release(p);
                    rslot += 1;
                }
            }
            let Some(zero) = cx.zero(sig.ret) else {
                self.host_error = Some(format!(
                    "`{}` is not implemented here and its result has no zero value",
                    sig.name
                ));
                return Err(Trap::Host);
            };
            if cx.tys.is_rc(sig.ret) {
                match cx.obj(&zero, sig.ret) {
                    Ok(p) => {
                        let old = *out;
                        *out = p;
                        release(old);
                    }
                    Err(e) => {
                        self.host_error = Some(format!("bad zero result: {e}"));
                        return Err(Trap::Host);
                    }
                }
            } else {
                let width = cx.tys.width(sig.ret) as usize;
                let mut words = Vec::with_capacity(width);
                if cx.flat(&zero, sig.ret, &mut words).is_err() {
                    words.clear();
                }
                for k in 0..width {
                    *args.add(k) = words.get(k).copied().unwrap_or(0);
                }
            }
            Ok(())
        }
    }

    /// Run a row-mode host function: a list of flat rows is filled by the host (`Out`) or read
    /// by it (`In`).
    unsafe fn call_host_rows(
        &mut self,
        idx: usize,
        kind: super::RowsKind,
        ctx: *mut (),
        args: *mut u64,
        out: *mut usize,
    ) -> Result<(), super::Trap> {
        use super::{RowsKind, Trap};
        unsafe {
            let prog = self.prog.clone();
            let sig = &prog.host[idx];
            let tys = Types {
                structs: &prog.structs,
                tab: &prog.tab,
            };
            match kind {
                RowsKind::Out(f) => {
                    let Ty::List(li) = sig.ret else {
                        return Err(Trap::BadObject);
                    };
                    let stride = (tys.width(prog.tab.elem(li)) as usize).clamp(1, 255);
                    let l = new_list_stride(KIND_LIST_P, stride, 0);
                    let list = &mut *(l as *mut ListObj);
                    if let Err(t) = f(ctx, args, &mut list.data) {
                        release(l as usize);
                        return Err(t);
                    }
                    if !list.data.len().is_multiple_of(stride)
                        || list.data.len() > max_words(stride)
                    {
                        release(l as usize);
                        self.host_error = Some("the host built a malformed list of rows".into());
                        return Err(Trap::Host);
                    }
                    charge(list.data.len() * 8);
                    if over_budget() {
                        release(l as usize);
                        return Err(Trap::OutOfMemory);
                    }
                    let old = *out;
                    *out = l as usize;
                    release(old);
                    Ok(())
                }
                RowsKind::In(f) => {
                    let p = *out;
                    let r = match expect(p, KIND_LIST_P) {
                        Ok(o) => f(ctx, args, &(*(o as *mut ListObj)).data),
                        Err(t) => Err(t),
                    };
                    // the callee owns the rc argument: release it
                    *out = 0;
                    release(p);
                    r
                }
            }
        }
    }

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
        self.guarded(|vm| unsafe { vm.call_values_inner(ctx, func, args) })
    }

    unsafe fn call_values_inner(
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
