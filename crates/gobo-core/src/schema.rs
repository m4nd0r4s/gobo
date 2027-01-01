//! The **type table**: what the Studio's Details panel, the scene serializer and the editor read
//! to know a script's types, **produced by the compiler from declarations, never by running
//! script code** (proposal §3.9).
//!
//! * [`type_table`] parses and checks the declarations of a source (function bodies are not
//!   checked, so the table survives a half-written script) and returns a [`TypeTable`];
//! * a host reads the plain Rust structs directly, or the text forms [`TypeTable::to_ron`] and
//!   [`TypeTable::to_json`] (`gobo schema file.gobo` prints one of them);
//! * [`Value`] and its RON text form are the **exported value grammar** (§3.10): sparse on write
//!   (a field equal to its default is omitted) and schema-directed on read.
//!
//! The table format is versioned: [`FORMAT_VERSION`] is bumped on every incompatible change.
use crate::hir::{CmpOp, ColorSpace, Cond, FieldAttrs, HExpr, HKind, Hir, Intrinsic};
use crate::lowering::HostInfo;
use crate::ty::{HostSig, Ty, Types};
use gobo_syntax::Diagnostic;
use gobo_syntax::ast::UnOp;
use std::fmt::Write;

/// Version of the table format (the `version` field of the text forms).
pub const FORMAT_VERSION: u32 = 2;

/// The type of a field, as the Studio sees it (a closed, serializable vocabulary).
#[derive(Clone, Debug, PartialEq)]
pub enum TypeRef {
    Bool,
    Int,
    Float,
    String,
    Vec2,
    Vec3,
    Vec4,
    Quat,
    /// Linear RGBA, HDR allowed.
    Color,
    /// A `struct` declared in the module (by name).
    Struct(String),
    /// A `data` type declared in the module.
    Data(String),
    List(Box<TypeRef>),
    Option(Box<TypeRef>),
    /// `Asset<Kind>`
    Asset(String),
    /// An enum declared in the module (by name); its variants are in [`TypeDesc::Enum`].
    Enum(String),
    /// `(A, B)`
    Tuple(Vec<TypeRef>),
    /// `Map<K, V>`
    Map(Box<TypeRef>, Box<TypeRef>),
    /// `Set<T>`
    Set(Box<TypeRef>),
    /// A reference to an entity of the scene (`Ref("door.hinge")`).
    Entity,
    /// A curve of `(t, value)` keys; opens the curve editor.
    Curve,
    /// A colour gradient of `(t, color)` stops.
    Gradient,
    Unit,
}

/// A constant value: a field default, or an exported value read from a scene.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    None,
    Some(Box<Value>),
    List(Vec<Value>),
    /// `Vec2`, `Vec3`, `Vec4` and `Quat` components, in order.
    Vec(Vec<f64>),
    /// Linear RGBA.
    Color([f64; 4]),
    /// A struct or data value: `(field, value)` in declaration order.
    Struct(Vec<(String, Value)>),
    /// An enum value: the variant and its fields (`0`, `1`, .. for positional ones).
    Enum {
        variant: String,
        fields: Vec<(String, Value)>,
        /// Written `Variant(field: value)` instead of `Variant(value)`.
        named: bool,
    },
    Tuple(Vec<Value>),
    /// `(key, value)` pairs in insertion order.
    Map(Vec<(Value, Value)>),
    Set(Vec<Value>),
    /// An entity reference by id path.
    Ref(String),
    /// `(t, value)` keys.
    Curve(Vec<(f64, f64)>),
    /// `(t, linear RGBA)` stops.
    Gradient(Vec<(f64, [f64; 4])>),
}

impl Value {
    /// The field `name` of a struct, `data` or named enum-variant value.
    pub fn field(&self, name: &str) -> Option<&Value> {
        match self {
            Value::Struct(fs) | Value::Enum { fields: fs, .. } => {
                fs.iter().find(|(n, _)| n == name).map(|(_, v)| v)
            }
            _ => None,
        }
    }
    /// The variant name of an enum value.
    pub fn variant(&self) -> Option<&str> {
        match self {
            Value::Enum { variant, .. } => Some(variant),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(i) => Some(*i),
            _ => None,
        }
    }
    /// An `int` or a `float` as a float.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(f) => Some(*f),
            Value::Int(i) => Some(*i as f64),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Ref(s) => Some(s),
            _ => None,
        }
    }
    /// A struct value from `(field, value)` pairs.
    pub fn strukt(fields: &[(&str, Value)]) -> Value {
        Value::Struct(
            fields
                .iter()
                .map(|(n, v)| (n.to_string(), v.clone()))
                .collect(),
        )
    }
    /// A payload-free enum value.
    pub fn unit_variant(name: &str) -> Value {
        Value::Enum {
            variant: name.into(),
            fields: vec![],
            named: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldDesc {
    pub name: String,
    pub ty: TypeRef,
    /// Serialized in scenes and shown in Details.
    pub export: bool,
    /// The default; `None` means the field is required (no default declared).
    pub default: Option<Value>,
    pub attrs: FieldAttrs,
    pub doc: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeDesc {
    pub name: String,
    /// `data` types are the ones the Studio edits as assets.
    pub data: bool,
    pub doc: String,
    pub fields: Vec<FieldDesc>,
    /// The name of the compiled `validate` function, if the type has one.
    pub validator: Option<String>,
    /// `"behaviour"`, `"component"`, `"event"`, `"message"` or `"resource"` for the ECS items,
    /// empty for a `struct` or `data`. A behaviour's fields are its `export`s and `var`s (plus
    /// `entity` and its required components, which are not exported).
    pub role: String,
    /// `requires A, B` of a behaviour.
    pub requires: Vec<String>,
    /// The hooks of a behaviour: `update`, `event(Interacted)`, `change(Health)`, ...
    pub hooks: Vec<String>,
    /// The coroutines of a behaviour with their reload policy: `run(restart)`,
    /// `patrol(finish)`.
    pub coros: Vec<String>,
}

/// One variant of an enum, as the Details dropdown and the scene serializer see it.
#[derive(Clone, Debug, PartialEq)]
pub struct VariantDesc {
    pub name: String,
    pub doc: String,
    /// `@was("OldName")` for the migration engine.
    pub was: Option<String>,
    /// Declared `Variant { a: T }`.
    pub named: bool,
    pub fields: Vec<(String, TypeRef)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnumDesc {
    pub name: String,
    pub doc: String,
    pub variants: Vec<VariantDesc>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnDesc {
    pub name: String,
    pub doc: String,
    /// Editor command metadata (`@menu`, `@shortcut`) and `@test`.
    pub attrs: crate::hir::FnAttrs,
    pub params: Vec<(String, TypeRef)>,
    pub ret: TypeRef,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeTable {
    pub version: u32,
    pub module: String,
    pub types: Vec<TypeDesc>,
    pub enums: Vec<EnumDesc>,
    pub fns: Vec<FnDesc>,
}

/// The unit quaternion `[x, y, z, w]` for Euler angles in **degrees** about X (pitch), Y (yaw)
/// and Z (roll), applied in Bevy's default `EulerRot::YXZ` order (yaw, then pitch, then roll):
/// the three degree fields of the Details panel.
pub fn quat_from_euler_deg(x: f64, y: f64, z: f64) -> [f64; 4] {
    let (sx, cx) = (x.to_radians() * 0.5).sin_cos();
    let (sy, cy) = (y.to_radians() * 0.5).sin_cos();
    let (sz, cz) = (z.to_radians() * 0.5).sin_cos();
    let mul = |a: [f64; 4], b: [f64; 4]| {
        [
            a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
            a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
            a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
            a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
        ]
    };
    mul(
        mul([0.0, sy, 0.0, cy], [sx, 0.0, 0.0, cx]),
        [0.0, 0.0, sz, cz],
    )
}

/// The Euler angles in degrees `[x, y, z]` (pitch, yaw, roll) of a quaternion `[x, y, z, w]`,
/// the inverse of [`quat_from_euler_deg`] (the quaternion is normalised first; at the poles,
/// pitch of +-90 degrees, roll is reported as 0).
pub fn quat_to_euler_deg(q: [f64; 4]) -> [f64; 3] {
    let n = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    let [x, y, z, w] = if n > 0.0 {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    let r02 = 2.0 * (x * z + y * w);
    let r10 = 2.0 * (x * y + z * w);
    let r11 = 1.0 - 2.0 * (x * x + z * z);
    let r12 = 2.0 * (y * z - x * w);
    let r20 = 2.0 * (x * z - y * w);
    let r22 = 1.0 - 2.0 * (x * x + y * y);
    let pitch = (-r12).clamp(-1.0, 1.0).asin();
    let (yaw, roll) = if r12.abs() < 0.999_999_9 {
        (r02.atan2(r22), r10.atan2(r11))
    } else {
        ((-r20).atan2(1.0 - 2.0 * (y * y + z * z)), 0.0)
    };
    [pitch.to_degrees(), yaw.to_degrees(), roll.to_degrees()]
}

impl Value {
    /// A `Quat` as the Euler angles the Details panel shows, in degrees `[x, y, z]`.
    pub fn quat_euler_deg(&self) -> Option<[f64; 3]> {
        match self {
            Value::Vec(v) if v.len() == 4 => Some(quat_to_euler_deg([v[0], v[1], v[2], v[3]])),
            _ => None,
        }
    }
    /// The `Quat` value for Euler angles in degrees (a field edited as three numbers).
    pub fn quat_from_euler_deg(x: f64, y: f64, z: f64) -> Value {
        Value::Vec(quat_from_euler_deg(x, y, z).to_vec())
    }
}

/// Build the type table of `src` without compiling or running anything.
pub fn type_table(module: &str, src: &str, host: &[HostSig]) -> Result<TypeTable, Vec<Diagnostic>> {
    let hir = crate::check_decls(src, host)?;
    Ok(TypeTable::from_hir(module, &hir))
}

impl TypeTable {
    pub fn from_hir(module: &str, hir: &Hir) -> TypeTable {
        let tys = Types {
            structs: &hir.structs,
            tab: &hir.tab,
        };
        let types = hir
            .decls
            .iter()
            .filter(|d| (d.sid as usize) >= hir.prelude_structs)
            // the hidden struct of a behaviour's reference-counted fields is listed with it
            .filter(|d| !HostInfo::hidden_struct(&hir.ecs, &d.name))
            .map(|d| TypeDesc {
                name: d.name.clone(),
                data: d.data,
                doc: d.doc.clone(),
                fields: d
                    .fields
                    .iter()
                    .chain(
                        hir.decls
                            .iter()
                            .filter(|x| x.name == crate::ecs::rc_struct_name(&d.name))
                            .flat_map(|x| x.fields.iter()),
                    )
                    .map(|f| FieldDesc {
                        name: f.name.clone(),
                        ty: type_ref(hir, f.ty),
                        export: f.export,
                        default: f
                            .default
                            .as_ref()
                            .and_then(|e| const_value(&tys, hir, e, f.ty)),
                        attrs: f.attrs.clone(),
                        doc: f.doc.clone(),
                    })
                    .collect(),
                validator: d.validator.clone(),
                role: HostInfo::type_role(&hir.ecs, &d.name).to_string(),
                requires: hir
                    .ecs
                    .behaviour(&d.name)
                    .map(|b| b.requires.clone())
                    .unwrap_or_default(),
                hooks: hir
                    .ecs
                    .behaviour(&d.name)
                    .map(|b| {
                        b.hooks
                            .iter()
                            .map(|h| match &h.ty {
                                Some(t) => format!("{}({t})", h.kind.name()),
                                None => h.kind.name().to_string(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                coros: hir
                    .ecs
                    .behaviour(&d.name)
                    .map(|b| {
                        b.coros
                            .iter()
                            .map(|c| format!("{}({})", c.name, c.reload.name()))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .collect();
        let fns = hir
            .fns
            .iter()
            .skip(hir.prelude_fns)
            .filter(|f| f.validate_of.is_none() && f.closure_sig.is_none() && !f.name.contains('<'))
            // methods of prelude types (`Timer::tick`) belong to the std, not to the module
            .filter(|f| {
                f.name.split_once("::").is_none_or(|(ty, _)| {
                    hir.structs
                        .iter()
                        .position(|s| s.name == ty)
                        .is_none_or(|sid| sid >= hir.prelude_structs)
                })
            })
            .map(|f| FnDesc {
                name: f.name.clone(),
                doc: f.doc.clone(),
                attrs: f.attrs.clone(),
                params: f
                    .params
                    .iter()
                    .map(|p| {
                        let l = &f.locals[p.local as usize];
                        (l.name.clone(), type_ref(hir, l.ty))
                    })
                    .collect(),
                ret: type_ref(hir, f.ret),
            })
            .collect();
        let enums = hir
            .tab
            .enums
            .iter()
            .filter(|e| e.result.is_none())
            .map(|e| EnumDesc {
                name: e.name.clone(),
                doc: e.doc.clone(),
                variants: e
                    .variants
                    .iter()
                    .map(|v| VariantDesc {
                        name: v.name.clone(),
                        doc: v.doc.clone(),
                        was: v.was.clone(),
                        named: v.named,
                        fields: v
                            .fields
                            .iter()
                            .map(|f| (f.name.clone(), type_ref(hir, f.ty)))
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        TypeTable {
            version: FORMAT_VERSION,
            module: module.to_string(),
            types,
            enums,
            fns,
        }
    }

    pub fn find(&self, name: &str) -> Option<&TypeDesc> {
        self.types.iter().find(|t| t.name == name)
    }

    pub fn find_enum(&self, name: &str) -> Option<&EnumDesc> {
        self.enums.iter().find(|t| t.name == name)
    }

    /// Evaluate a `@visible_if` / `@enabled_if` condition against an instance, **without a VM**.
    /// A field the instance does not hold counts as absent (comparisons with it are false).
    pub fn eval_cond(&self, cond: &Cond, instance: &Value) -> bool {
        matches!(self.cond_value(cond, instance), Some(Value::Bool(true)))
    }

    fn cond_value(&self, c: &Cond, inst: &Value) -> Option<Value> {
        let num = |v: &Value| match v {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        };
        Some(match c {
            Cond::Bool(b) => Value::Bool(*b),
            Cond::Int(i) => Value::Int(*i),
            Cond::Float(f) => Value::Float(*f),
            Cond::Str(s) => Value::Str(s.clone()),
            Cond::None => Value::None,
            Cond::Field(n) => match inst {
                Value::Struct(fs) => fs.iter().find(|(k, _)| k == n)?.1.clone(),
                _ => return None,
            },
            Cond::Variant { variant, .. } => Value::Enum {
                variant: variant.clone(),
                fields: vec![],
                named: false,
            },
            Cond::Not(x) => Value::Bool(!matches!(self.cond_value(x, inst)?, Value::Bool(true))),
            Cond::And(a, b) => Value::Bool(self.eval_cond(a, inst) && self.eval_cond(b, inst)),
            Cond::Or(a, b) => Value::Bool(self.eval_cond(a, inst) || self.eval_cond(b, inst)),
            Cond::IsSome(x) => Value::Bool(matches!(self.cond_value(x, inst)?, Value::Some(_))),
            Cond::Cmp(op, a, b) => {
                let (x, y) = (self.cond_value(a, inst)?, self.cond_value(b, inst)?);
                let ord = match (num(&x), num(&y)) {
                    (Some(p), Some(q)) => p.partial_cmp(&q),
                    _ => {
                        // enum variants compare by name, `none` by being none
                        let eq = match (&x, &y) {
                            (Value::Enum { variant: a, .. }, Value::Enum { variant: b, .. }) => {
                                a == b
                            }
                            (Value::None, Value::None) => true,
                            (Value::Some(_), Value::None) | (Value::None, Value::Some(_)) => false,
                            (p, q) => p == q,
                        };
                        return Some(Value::Bool(match op {
                            CmpOp::Eq => eq,
                            CmpOp::Ne => !eq,
                            _ => false,
                        }));
                    }
                };
                let Some(o) = ord else {
                    return Some(Value::Bool(matches!(op, CmpOp::Ne)));
                };
                use std::cmp::Ordering::*;
                Value::Bool(match op {
                    CmpOp::Eq => o == Equal,
                    CmpOp::Ne => o != Equal,
                    CmpOp::Lt => o == Less,
                    CmpOp::Le => o != Greater,
                    CmpOp::Gt => o == Greater,
                    CmpOp::Ge => o != Less,
                })
            }
        })
    }
}

fn type_ref(hir: &Hir, t: Ty) -> TypeRef {
    match t {
        Ty::Int => TypeRef::Int,
        Ty::Float => TypeRef::Float,
        Ty::Bool => TypeRef::Bool,
        Ty::Vec3 => TypeRef::Vec3,
        Ty::Str => TypeRef::String,
        Ty::Unit | Ty::Never | Ty::NoneLit | Ty::Error | Ty::Iter(_) => TypeRef::Unit,
        Ty::Asset(i) => TypeRef::Asset(hir.tab.asset_kind(i).to_string()),
        Ty::Entity => TypeRef::Entity,
        Ty::List(i) => TypeRef::List(Box::new(type_ref(hir, hir.tab.elem(i)))),
        Ty::Opt(i) => TypeRef::Option(Box::new(type_ref(hir, hir.tab.inner(i)))),
        Ty::Enum(e) => TypeRef::Enum(hir.tab.enums[e as usize].name.clone()),
        Ty::Map(i) => {
            let (k, v) = hir.tab.map_kv(i);
            TypeRef::Map(Box::new(type_ref(hir, k)), Box::new(type_ref(hir, v)))
        }
        Ty::Set(i) => TypeRef::Set(Box::new(type_ref(hir, hir.tab.set_elem(i)))),
        Ty::Fn(_) => TypeRef::Unit,
        Ty::Struct(s) if hir.structs[s as usize].tuple => TypeRef::Tuple(
            hir.structs[s as usize]
                .fields
                .iter()
                .map(|f| type_ref(hir, f.ty))
                .collect(),
        ),
        Ty::Struct(s) => {
            let info = &hir.structs[s as usize];
            // the prelude's math and colour structs are builtin types for the editor
            if (s as usize) < hir.prelude_structs {
                match info.name.as_str() {
                    "Vec2" => return TypeRef::Vec2,
                    "Vec4" => return TypeRef::Vec4,
                    "Quat" => return TypeRef::Quat,
                    "Color" => return TypeRef::Color,
                    "Curve" => return TypeRef::Curve,
                    "Gradient" => return TypeRef::Gradient,
                    _ => {}
                }
            }
            match hir.decls.iter().find(|d| d.sid == s) {
                Some(d) if d.data => TypeRef::Data(info.name.clone()),
                _ => TypeRef::Struct(info.name.clone()),
            }
        }
    }
}

/// Fold a constant expression (checked by `E0161`) to a [`Value`].
fn const_value(tys: &Types<'_>, hir: &Hir, e: &HExpr, want: Ty) -> Option<Value> {
    Some(match &e.kind {
        HKind::Int(v) if matches!(e.ty, Ty::Enum(_)) => {
            let Ty::Enum(en) = e.ty else { unreachable!() };
            Value::Enum {
                variant: hir.tab.enums[en as usize].variants[*v as usize]
                    .name
                    .clone(),
                fields: vec![],
                named: false,
            }
        }
        HKind::EnumNew {
            en,
            variant,
            fields,
        } => {
            let v = &hir.tab.enums[*en as usize].variants[*variant as usize];
            let mut out = Vec::new();
            for (fi, x) in fields {
                let f = &v.fields[*fi as usize];
                out.push((f.name.clone(), const_value(tys, hir, x, f.ty)?));
            }
            Value::Enum {
                variant: v.name.clone(),
                fields: out,
                named: v.named,
            }
        }
        HKind::Unit => Value::Tuple(vec![]),
        HKind::SetNew => Value::Set(vec![]),
        HKind::MapLit(es) => {
            let (kt, vt) = match e.ty {
                Ty::Map(i) => hir.tab.map_kv(i),
                _ => (Ty::Error, Ty::Error),
            };
            let mut out = Vec::new();
            for (k, v) in es {
                out.push((const_value(tys, hir, k, kt)?, const_value(tys, hir, v, vt)?));
            }
            Value::Map(out)
        }
        HKind::Int(v) => Value::Int(*v),
        HKind::Float(v) => Value::Float(*v),
        HKind::Bool(v) => Value::Bool(*v),
        HKind::Str(i) => Value::Str(hir.strings[*i as usize].clone()),
        HKind::None => Value::None,
        HKind::Some(x) => Value::Some(Box::new(const_value(tys, hir, x, e.ty)?)),
        HKind::Unary(UnOp::Neg, x) => match const_value(tys, hir, x, e.ty)? {
            Value::Int(v) => Value::Int(v.wrapping_neg()),
            Value::Float(v) => Value::Float(-v),
            _ => return None,
        },
        HKind::Cast(x) => match (const_value(tys, hir, x, x.ty)?, e.ty) {
            (Value::Int(v), Ty::Float) => Value::Float(v as f64),
            (Value::Float(v), Ty::Int) => Value::Int(v as i64),
            (v, _) => v,
        },
        HKind::List(xs) => {
            let el = tys
                .list_elem(e.ty)
                .or(tys.list_elem(want))
                .unwrap_or(Ty::Error);
            Value::List(
                xs.iter()
                    .map(|x| const_value(tys, hir, x, el))
                    .collect::<Option<_>>()?,
            )
        }
        HKind::Call(crate::hir::Callee::Intrinsic(Intrinsic::Vec3New), args) => Value::Vec(
            args.iter()
                .map(|a| match const_value(tys, hir, &a.expr, Ty::Float) {
                    Some(Value::Float(v)) => Some(v),
                    Some(Value::Int(v)) => Some(v as f64),
                    _ => None,
                })
                .collect::<Option<_>>()?,
        ),
        HKind::StructLit(sid, fields) => {
            let info = &hir.structs[*sid as usize];
            let mut out: Vec<(String, Value)> = Vec::new();
            for (fi, v) in fields {
                let f = &info.fields[*fi as usize];
                out.push((f.name.clone(), const_value(tys, hir, v, f.ty)?));
            }
            if info.tuple {
                return Some(Value::Tuple(out.into_iter().map(|(_, v)| v).collect()));
            }
            if (*sid as usize) < hir.prelude_structs && info.name == "Curve" {
                let Some((_, Value::List(keys))) = out.first() else {
                    return None;
                };
                let mut ks = Vec::new();
                for k in keys {
                    let Value::Struct(f) = k else { return None };
                    let n = |i: usize| match f.get(i) {
                        Some((_, Value::Float(x))) => Some(*x),
                        Some((_, Value::Int(x))) => Some(*x as f64),
                        _ => None,
                    };
                    ks.push((n(0)?, n(1)?));
                }
                return Some(Value::Curve(ks));
            }
            if (*sid as usize) < hir.prelude_structs && info.name == "Gradient" {
                let Some((_, Value::List(stops))) = out.first() else {
                    return None;
                };
                let mut ss = Vec::new();
                for k in stops {
                    let Value::Struct(f) = k else { return None };
                    let t = match f.first() {
                        Some((_, Value::Float(x))) => *x,
                        Some((_, Value::Int(x))) => *x as f64,
                        _ => return None,
                    };
                    let Some((_, Value::Color(c))) = f.get(1) else {
                        return None;
                    };
                    ss.push((t, *c));
                }
                return Some(Value::Gradient(ss));
            }
            if (*sid as usize) < hir.prelude_structs {
                let nums: Vec<f64> = out
                    .iter()
                    .map(|(_, v)| match v {
                        Value::Float(f) => *f,
                        Value::Int(i) => *i as f64,
                        _ => 0.0,
                    })
                    .collect();
                match info.name.as_str() {
                    "Vec2" | "Vec4" | "Quat" => return Some(Value::Vec(nums)),
                    "Color" if nums.len() == 4 => {
                        return Some(Value::Color([nums[0], nums[1], nums[2], nums[3]]));
                    }
                    _ => {}
                }
            }
            Value::Struct(out)
        }
        _ => return None,
    })
}

// ---- the text forms of the table ---------------------------------------------------------

fn q(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            '\r' => o.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{{{:x}}}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn float(v: f64) -> String {
    if v.is_finite() && v == v.trunc() && v.abs() < 1e15 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

impl TypeRef {
    fn ron(&self) -> String {
        match self {
            TypeRef::Bool => "Bool".into(),
            TypeRef::Int => "Int".into(),
            TypeRef::Float => "Float".into(),
            TypeRef::String => "String".into(),
            TypeRef::Vec2 => "Vec2".into(),
            TypeRef::Vec3 => "Vec3".into(),
            TypeRef::Vec4 => "Vec4".into(),
            TypeRef::Quat => "Quat".into(),
            TypeRef::Color => "Color".into(),
            TypeRef::Unit => "Unit".into(),
            TypeRef::Entity => "Entity".into(),
            TypeRef::Curve => "Curve".into(),
            TypeRef::Gradient => "Gradient".into(),
            TypeRef::Enum(n) => format!("Enum({})", q(n)),
            TypeRef::Tuple(ts) => format!(
                "Tuple([{}])",
                ts.iter().map(TypeRef::ron).collect::<Vec<_>>().join(", ")
            ),
            TypeRef::Map(k, v) => format!("Map({}, {})", k.ron(), v.ron()),
            TypeRef::Set(t) => format!("Set({})", t.ron()),
            TypeRef::Struct(n) => format!("Struct({})", q(n)),
            TypeRef::Data(n) => format!("Data({})", q(n)),
            TypeRef::Asset(n) => format!("Asset({})", q(n)),
            TypeRef::List(t) => format!("List({})", t.ron()),
            TypeRef::Option(t) => format!("Option({})", t.ron()),
        }
    }
}

impl Value {
    /// The exported value grammar (proposal §3.10): the RON of a value, without type tags that the
    /// schema supplies (a struct is `(field: value, ..)`, `none` is `None`, a colour `Rgba(..)`).
    pub fn to_ron(&self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) => float(*f),
            Value::Str(s) => q(s),
            Value::None => "None".into(),
            Value::Some(v) => format!("Some({})", v.to_ron()),
            Value::List(xs) => {
                format!(
                    "[{}]",
                    xs.iter().map(Value::to_ron).collect::<Vec<_>>().join(", ")
                )
            }
            Value::Vec(xs) => {
                format!(
                    "({})",
                    xs.iter().map(|x| float(*x)).collect::<Vec<_>>().join(", ")
                )
            }
            Value::Color(c) => format!(
                "Rgba({}, {}, {}, {})",
                float(c[0]),
                float(c[1]),
                float(c[2]),
                float(c[3])
            ),
            Value::Struct(fs) => format!(
                "({})",
                fs.iter()
                    .map(|(n, v)| format!("{n}: {}", v.to_ron()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Enum {
                variant,
                fields,
                named,
            } => {
                if fields.is_empty() {
                    variant.clone()
                } else if *named {
                    format!(
                        "{variant}({})",
                        fields
                            .iter()
                            .map(|(n, v)| format!("{n}: {}", v.to_ron()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    format!(
                        "{variant}({})",
                        fields
                            .iter()
                            .map(|(_, v)| v.to_ron())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
            Value::Tuple(xs) => format!(
                "({})",
                xs.iter().map(Value::to_ron).collect::<Vec<_>>().join(", ")
            ),
            Value::Map(kv) => format!(
                "{{{}}}",
                kv.iter()
                    .map(|(k, v)| format!("{}: {}", k.to_ron(), v.to_ron()))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Set(xs) => format!(
                "[{}]",
                xs.iter().map(Value::to_ron).collect::<Vec<_>>().join(", ")
            ),
            Value::Ref(p) => format!("Ref({})", q(p)),
            Value::Curve(ks) => format!(
                "Curve(keys: [{}])",
                ks.iter()
                    .map(|(t, v)| format!("({}, {})", float(*t), float(*v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Gradient(ss) => format!(
                "Gradient(stops: [{}])",
                ss.iter()
                    .map(|(t, c)| format!(
                        "({}, Rgba({}, {}, {}, {}))",
                        float(*t),
                        float(c[0]),
                        float(c[1]),
                        float(c[2]),
                        float(c[3])
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
    fn json(&self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Int(i) => i.to_string(),
            Value::Float(f) if f.is_finite() => float(*f),
            Value::Float(_) => "null".into(),
            Value::Str(s) => q(s),
            Value::None => "null".into(),
            Value::Some(v) => v.json(),
            Value::List(xs) => {
                format!(
                    "[{}]",
                    xs.iter().map(Value::json).collect::<Vec<_>>().join(",")
                )
            }
            Value::Vec(xs) => {
                format!(
                    "[{}]",
                    xs.iter().map(|x| float(*x)).collect::<Vec<_>>().join(",")
                )
            }
            Value::Color(c) => format!(
                "[{},{},{},{}]",
                float(c[0]),
                float(c[1]),
                float(c[2]),
                float(c[3])
            ),
            Value::Struct(fs) => format!(
                "{{{}}}",
                fs.iter()
                    .map(|(n, v)| format!("{}:{}", q(n), v.json()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Value::Enum {
                variant, fields, ..
            } => format!(
                "{{\"variant\":{},\"fields\":{{{}}}}}",
                q(variant),
                fields
                    .iter()
                    .map(|(n, v)| format!("{}:{}", q(n), v.json()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Value::Tuple(xs) | Value::Set(xs) => format!(
                "[{}]",
                xs.iter().map(Value::json).collect::<Vec<_>>().join(",")
            ),
            Value::Map(kv) => format!(
                "[{}]",
                kv.iter()
                    .map(|(k, v)| format!("[{},{}]", k.json(), v.json()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Value::Ref(p) => format!("{{\"ref\":{}}}", q(p)),
            Value::Curve(ks) => format!(
                "{{\"keys\":[{}]}}",
                ks.iter()
                    .map(|(t, v)| format!("[{},{}]", float(*t), float(*v)))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            Value::Gradient(ss) => format!(
                "{{\"stops\":[{}]}}",
                ss.iter()
                    .map(|(t, c)| format!(
                        "[{},[{},{},{},{}]]",
                        float(*t),
                        float(c[0]),
                        float(c[1]),
                        float(c[2]),
                        float(c[3])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

impl Cond {
    /// The condition tree as RON (`And(Field("a"), Cmp(Eq, Field("b"), Int(3)))`).
    pub fn ron(&self) -> String {
        match self {
            Cond::Bool(b) => format!("Bool({b})"),
            Cond::Int(i) => format!("Int({i})"),
            Cond::Float(f) => format!("Float({})", float(*f)),
            Cond::Str(s) => format!("Str({})", q(s)),
            Cond::None => "None".into(),
            Cond::Field(n) => format!("Field({})", q(n)),
            Cond::Variant { en, variant } => format!("Variant({}, {})", q(en), q(variant)),
            Cond::Not(x) => format!("Not({})", x.ron()),
            Cond::And(a, b) => format!("And({}, {})", a.ron(), b.ron()),
            Cond::Or(a, b) => format!("Or({}, {})", a.ron(), b.ron()),
            Cond::Cmp(op, a, b) => format!("Cmp({op:?}, {}, {})", a.ron(), b.ron()),
            Cond::IsSome(x) => format!("IsSome({})", x.ron()),
        }
    }
    fn json(&self) -> String {
        match self {
            Cond::Bool(b) => format!("{{\"bool\":{b}}}"),
            Cond::Int(i) => format!("{{\"int\":{i}}}"),
            Cond::Float(f) => format!("{{\"float\":{}}}", float(*f)),
            Cond::Str(s) => format!("{{\"str\":{}}}", q(s)),
            Cond::None => "{\"none\":true}".into(),
            Cond::Field(n) => format!("{{\"field\":{}}}", q(n)),
            Cond::Variant { en, variant } => {
                format!("{{\"variant\":[{},{}]}}", q(en), q(variant))
            }
            Cond::Not(x) => format!("{{\"not\":{}}}", x.json()),
            Cond::And(a, b) => format!("{{\"and\":[{},{}]}}", a.json(), b.json()),
            Cond::Or(a, b) => format!("{{\"or\":[{},{}]}}", a.json(), b.json()),
            Cond::Cmp(op, a, b) => format!(
                "{{\"cmp\":[{},{},{}]}}",
                q(&format!("{op:?}").to_lowercase()),
                a.json(),
                b.json()
            ),
            Cond::IsSome(x) => format!("{{\"is_some\":{}}}", x.json()),
        }
    }
}

fn attrs_ron(a: &FieldAttrs) -> String {
    let mut p: Vec<String> = Vec::new();
    if let Some(v) = &a.group {
        p.push(format!("group: {}", q(v)));
    }
    if let Some(v) = &a.subgroup {
        p.push(format!("subgroup: {}", q(v)));
    }
    if let Some(v) = &a.header {
        p.push(format!("header: {}", q(v)));
    }
    if let Some((lo, hi, step)) = a.range {
        match step {
            Some(s) => p.push(format!(
                "range: ({}, {}, {})",
                float(lo),
                float(hi),
                float(s)
            )),
            None => p.push(format!("range: ({}, {})", float(lo), float(hi))),
        }
    }
    if let Some(v) = &a.unit {
        p.push(format!("unit: {}", q(v)));
    }
    if let Some(v) = &a.tooltip {
        p.push(format!("tooltip: {}", q(v)));
    }
    if let Some(v) = &a.asset_filter {
        p.push(format!("asset_filter: {}", q(v)));
    }
    if let Some(c) = a.color {
        p.push(format!(
            "color: {}",
            if c == ColorSpace::Hdr { "Hdr" } else { "Srgb" }
        ));
    }
    if let Some(v) = &a.file {
        p.push(format!("file: {}", q(v)));
    }
    if let Some(v) = &a.was {
        p.push(format!("was: {}", q(v)));
    }
    if let Some(v) = &a.node {
        p.push(format!("node: {}", q(v)));
    }
    for (flag, name) in [
        (a.spacer, "spacer"),
        (a.readonly, "readonly"),
        (a.hidden, "hidden"),
        (a.advanced, "advanced"),
        (a.multiline, "multiline"),
        (a.sealed, "sealed"),
    ] {
        if flag {
            p.push(format!("{name}: true"));
        }
    }
    if let Some(c) = &a.visible_if {
        p.push(format!("visible_if: {}", c.ron()));
    }
    if let Some(c) = &a.enabled_if {
        p.push(format!("enabled_if: {}", c.ron()));
    }
    if let Some(f) = &a.on_edit {
        p.push(format!("on_edit: {}", q(f)));
    }
    if let Some(n) = &a.enum_names {
        let names: Vec<String> = n.iter().map(|s| q(s)).collect();
        p.push(format!("enum_names: [{}]", names.join(", ")));
    }
    format!("({})", p.join(", "))
}

fn attrs_json(a: &FieldAttrs) -> String {
    let mut p: Vec<String> = Vec::new();
    for (k, v) in [
        ("group", &a.group),
        ("subgroup", &a.subgroup),
        ("header", &a.header),
        ("unit", &a.unit),
        ("tooltip", &a.tooltip),
        ("asset_filter", &a.asset_filter),
        ("file", &a.file),
        ("was", &a.was),
        ("node", &a.node),
    ] {
        if let Some(v) = v {
            p.push(format!("{}:{}", q(k), q(v)));
        }
    }
    if let Some((lo, hi, step)) = a.range {
        let st = step.map_or("null".to_string(), float);
        p.push(format!("\"range\":[{},{},{st}]", float(lo), float(hi)));
    }
    if let Some(c) = a.color {
        p.push(format!(
            "\"color\":{}",
            q(if c == ColorSpace::Hdr { "hdr" } else { "srgb" })
        ));
    }
    for (flag, name) in [
        (a.spacer, "spacer"),
        (a.readonly, "readonly"),
        (a.hidden, "hidden"),
        (a.advanced, "advanced"),
        (a.multiline, "multiline"),
        (a.sealed, "sealed"),
    ] {
        if flag {
            p.push(format!("\"{name}\":true"));
        }
    }
    if let Some(c) = &a.visible_if {
        p.push(format!("\"visible_if\":{}", c.json()));
    }
    if let Some(c) = &a.enabled_if {
        p.push(format!("\"enabled_if\":{}", c.json()));
    }
    if let Some(f) = &a.on_edit {
        p.push(format!("\"on_edit\":{}", q(f)));
    }
    if let Some(n) = &a.enum_names {
        let names: Vec<String> = n.iter().map(|s| q(s)).collect();
        p.push(format!("\"enum_names\":[{}]", names.join(",")));
    }
    format!("{{{}}}", p.join(","))
}

fn ty_json(t: &TypeRef) -> String {
    match t {
        TypeRef::Struct(n) => format!("{{\"struct\":{}}}", q(n)),
        TypeRef::Data(n) => format!("{{\"data\":{}}}", q(n)),
        TypeRef::Asset(n) => format!("{{\"asset\":{}}}", q(n)),
        TypeRef::List(t) => format!("{{\"list\":{}}}", ty_json(t)),
        TypeRef::Option(t) => format!("{{\"option\":{}}}", ty_json(t)),
        TypeRef::Enum(n) => format!("{{\"enum\":{}}}", q(n)),
        TypeRef::Tuple(ts) => format!(
            "{{\"tuple\":[{}]}}",
            ts.iter().map(ty_json).collect::<Vec<_>>().join(",")
        ),
        TypeRef::Map(k, v) => format!("{{\"map\":[{},{}]}}", ty_json(k), ty_json(v)),
        TypeRef::Set(t) => format!("{{\"set\":{}}}", ty_json(t)),
        other => q(&other.ron().to_lowercase()),
    }
}

impl TypeTable {
    /// The table as RON, in the shape of proposal §3.9 (this is what `gobo schema` prints).
    pub fn to_ron(&self) -> String {
        let mut o = String::new();
        let _ = writeln!(
            o,
            "(\n    version: {},\n    module: {},\n    types: [",
            self.version,
            q(&self.module)
        );
        for t in &self.types {
            let variant = match t.role.as_str() {
                "behaviour" => "Behaviour",
                "component" => "Component",
                "event" => "Event",
                "message" => "Message",
                "resource" => "Resource",
                _ if t.data => "Data",
                _ => "Struct",
            };
            let names = |v: &[String]| v.iter().map(|x| q(x)).collect::<Vec<_>>().join(", ");
            let extra = if t.role == "behaviour" {
                format!(
                    "            requires: [{}],\n            hooks: [{}],\n            coros: [{}],\n",
                    names(&t.requires),
                    names(&t.hooks),
                    names(&t.coros)
                )
            } else {
                String::new()
            };
            let _ = writeln!(
                o,
                "        {variant}(\n            name: {},\n            doc: {},\n            validator: {},\n{extra}            fields: [",
                q(&t.name),
                q(&t.doc),
                t.validator
                    .as_deref()
                    .map_or("None".to_string(), |v| format!("Some({})", q(v))),
            );
            for f in &t.fields {
                let default = f
                    .default
                    .as_ref()
                    .map_or(String::new(), |d| format!(", default: {}", d.to_ron()));
                let _ = writeln!(
                    o,
                    "                ( name: {}, ty: {}{default}, export: {}, attrs: {}, doc: {} ),",
                    q(&f.name),
                    f.ty.ron(),
                    f.export,
                    attrs_ron(&f.attrs),
                    q(&f.doc)
                );
            }
            let _ = writeln!(o, "            ],\n        ),");
        }
        let _ = writeln!(o, "    ],\n    enums: [");
        for e in &self.enums {
            let _ = writeln!(
                o,
                "        (\n            name: {},\n            doc: {},\n            variants: [",
                q(&e.name),
                q(&e.doc)
            );
            for v in &e.variants {
                let fs: Vec<String> = v
                    .fields
                    .iter()
                    .map(|(n, t)| format!("({}, {})", q(n), t.ron()))
                    .collect();
                let was = v
                    .was
                    .as_deref()
                    .map_or("None".to_string(), |w| format!("Some({})", q(w)));
                let _ = writeln!(
                    o,
                    "                ( name: {}, doc: {}, was: {was}, named: {}, fields: [{}] ),",
                    q(&v.name),
                    q(&v.doc),
                    v.named,
                    fs.join(", ")
                );
            }
            let _ = writeln!(o, "            ],\n        ),");
        }
        let _ = writeln!(o, "    ],\n    fns: [");
        for f in &self.fns {
            let ps: Vec<String> = f
                .params
                .iter()
                .map(|(n, t)| format!("({}, {})", q(n), t.ron()))
                .collect();
            let _ = writeln!(
                o,
                "        ( name: {}, doc: {}, menu: {}, shortcut: {}, test: {}, params: [{}], ret: {} ),",
                q(&f.name),
                q(&f.doc),
                f.attrs
                    .menu
                    .as_deref()
                    .map_or("None".to_string(), |m| format!("Some({})", q(m))),
                f.attrs
                    .shortcut
                    .as_deref()
                    .map_or("None".to_string(), |m| format!("Some({})", q(m))),
                f.attrs.test,
                ps.join(", "),
                f.ret.ron()
            );
        }
        o.push_str("    ],\n)\n");
        o
    }

    /// The same table as JSON (for tools that do not read RON).
    pub fn to_json(&self) -> String {
        let types: Vec<String> = self
            .types
            .iter()
            .map(|t| {
                let fields: Vec<String> = t
                    .fields
                    .iter()
                    .map(|f| {
                        let d = f
                            .default
                            .as_ref()
                            .map_or(String::new(), |d| format!(",\"default\":{}", d.json()));
                        format!(
                            "{{\"name\":{},\"ty\":{}{d},\"export\":{},\"attrs\":{},\"doc\":{}}}",
                            q(&f.name),
                            ty_json(&f.ty),
                            f.export,
                            attrs_json(&f.attrs),
                            q(&f.doc)
                        )
                    })
                    .collect();
                let kind = match t.role.as_str() {
                    "" if t.data => "data",
                    "" => "struct",
                    r => r,
                };
                let list = |v: &[String]| v.iter().map(|x| q(x)).collect::<Vec<_>>().join(",");
                let extra = if t.role == "behaviour" {
                    format!(
                        "\"requires\":[{}],\"hooks\":[{}],\"coros\":[{}],",
                        list(&t.requires),
                        list(&t.hooks),
                        list(&t.coros)
                    )
                } else {
                    String::new()
                };
                format!(
                    "{{\"name\":{},\"kind\":{},\"doc\":{},\"validator\":{},{extra}\"fields\":[{}]}}",
                    q(&t.name),
                    q(kind),
                    q(&t.doc),
                    t.validator.as_deref().map_or("null".to_string(), q),
                    fields.join(",")
                )
            })
            .collect();
        let fns: Vec<String> = self
            .fns
            .iter()
            .map(|f| {
                let ps: Vec<String> = f
                    .params
                    .iter()
                    .map(|(n, t)| format!("{{\"name\":{},\"ty\":{}}}", q(n), ty_json(t)))
                    .collect();
                format!(
                    "{{\"name\":{},\"doc\":{},\"menu\":{},\"shortcut\":{},\"test\":{},\"params\":[{}],\"ret\":{}}}",
                    q(&f.name),
                    q(&f.doc),
                    f.attrs.menu.as_deref().map_or("null".to_string(), q),
                    f.attrs.shortcut.as_deref().map_or("null".to_string(), q),
                    f.attrs.test,
                    ps.join(","),
                    ty_json(&f.ret)
                )
            })
            .collect();
        let enums: Vec<String> = self
            .enums
            .iter()
            .map(|e| {
                let vs: Vec<String> = e
                    .variants
                    .iter()
                    .map(|v| {
                        let fs: Vec<String> = v
                            .fields
                            .iter()
                            .map(|(n, t)| format!("{{\"name\":{},\"ty\":{}}}", q(n), ty_json(t)))
                            .collect();
                        format!(
                            "{{\"name\":{},\"doc\":{},\"was\":{},\"named\":{},\"fields\":[{}]}}",
                            q(&v.name),
                            q(&v.doc),
                            v.was.as_deref().map_or("null".to_string(), q),
                            v.named,
                            fs.join(",")
                        )
                    })
                    .collect();
                format!(
                    "{{\"name\":{},\"doc\":{},\"variants\":[{}]}}",
                    q(&e.name),
                    q(&e.doc),
                    vs.join(",")
                )
            })
            .collect();
        format!(
            "{{\"version\":{},\"module\":{},\"types\":[{}],\"enums\":[{}],\"fns\":[{}]}}",
            self.version,
            q(&self.module),
            types.join(","),
            enums.join(","),
            fns.join(",")
        )
    }

    // ---- the exported value grammar, schema-directed ---------------------------------------

    /// Write an instance of `ty` as RON, **sparse**: fields equal to their default are omitted
    /// (a scene stores only overrides, so changing a default changes every instance that did not
    /// override it). Non-exported fields are never written.
    pub fn write_instance(&self, ty: &str, v: &Value) -> Option<String> {
        let t = self.find(ty)?;
        let Value::Struct(fields) = v else {
            return None;
        };
        let mut parts = Vec::new();
        for f in t.fields.iter().filter(|f| f.export) {
            let Some((_, val)) = fields.iter().find(|(n, _)| *n == f.name) else {
                continue;
            };
            if f.default.as_ref() == Some(val) {
                continue;
            }
            parts.push(format!("{}: {}", f.name, self.write_value(&f.ty, val)));
        }
        Some(format!("({})", parts.join(", ")))
    }

    fn write_value(&self, ty: &TypeRef, v: &Value) -> String {
        match (ty, v) {
            (TypeRef::Data(n) | TypeRef::Struct(n), Value::Struct(_)) => {
                self.write_instance(n, v).unwrap_or_else(|| v.to_ron())
            }
            (TypeRef::List(t), Value::List(xs)) => {
                format!(
                    "[{}]",
                    xs.iter()
                        .map(|x| self.write_value(t, x))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            (TypeRef::Option(t), Value::Some(x)) => format!("Some({})", self.write_value(t, x)),
            (TypeRef::Entity, Value::Str(p)) => format!("Ref({})", q(p)),
            (TypeRef::Tuple(ts), Value::Tuple(xs)) => format!(
                "({})",
                ts.iter()
                    .zip(xs)
                    .map(|(t, x)| self.write_value(t, x))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            (TypeRef::Set(t), Value::Set(xs)) => {
                let mut items: Vec<String> = xs.iter().map(|x| self.write_value(t, x)).collect();
                items.sort();
                format!("[{}]", items.join(", "))
            }
            (TypeRef::Map(kt, vt), Value::Map(kv)) => {
                // sorted by key on write, so a scene diff is stable
                let mut items: Vec<(String, String)> = kv
                    .iter()
                    .map(|(k, x)| (self.write_value(kt, k), self.write_value(vt, x)))
                    .collect();
                items.sort();
                format!(
                    "{{{}}}",
                    items
                        .iter()
                        .map(|(k, x)| format!("{k}: {x}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            (
                TypeRef::Enum(n),
                Value::Enum {
                    variant,
                    fields,
                    named,
                },
            ) => {
                let Some(vd) = self
                    .find_enum(n)
                    .and_then(|e| e.variants.iter().find(|x| x.name == *variant))
                else {
                    return v.to_ron();
                };
                if fields.is_empty() {
                    return variant.clone();
                }
                let parts: Vec<String> = vd
                    .fields
                    .iter()
                    .zip(fields)
                    .map(|((fname, ft), (_, fv))| {
                        let body = self.write_value(ft, fv);
                        if *named {
                            format!("{fname}: {body}")
                        } else {
                            body
                        }
                    })
                    .collect();
                format!("{variant}({})", parts.join(", "))
            }
            _ => v.to_ron(),
        }
    }

    /// Read an instance of `ty` written by [`TypeTable::write_instance`] (or by hand): missing
    /// fields take their default, unknown fields are an error, and every value is checked against
    /// the schema (`@range` clamps on load, §3.9).
    pub fn read_instance(&self, ty: &str, text: &str) -> Result<Value, String> {
        let toks = ron_tokens(text)?;
        let mut p = RonParser {
            toks: &toks,
            at: 0,
            table: self,
            depth: 0,
        };
        let v = p.value(&TypeRef::Data(ty.to_string()), None)?;
        if p.at != toks.len() {
            return Err("unexpected text after the value".into());
        }
        Ok(v)
    }

    /// The default instance of a type (every field at its default; a required field makes it
    /// `None`).
    pub fn default_instance(&self, ty: &str) -> Option<Value> {
        let t = self.find(ty)?;
        let mut out = Vec::new();
        for f in &t.fields {
            out.push((f.name.clone(), f.default.clone()?));
        }
        Some(Value::Struct(out))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Open,
    Close,
    LBr,
    RBr,
    LBrace,
    RBrace,
    Colon,
    Comma,
    Str(String),
    Num(String),
    Ident(String),
}

fn ron_tokens(s: &str) -> Result<Vec<Tok>, String> {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '/' if b.get(i + 1) == Some(&'/') => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
            }
            '(' => {
                out.push(Tok::Open);
                i += 1;
            }
            ')' => {
                out.push(Tok::Close);
                i += 1;
            }
            '[' => {
                out.push(Tok::LBr);
                i += 1;
            }
            ']' => {
                out.push(Tok::RBr);
                i += 1;
            }
            '{' => {
                out.push(Tok::LBrace);
                i += 1;
            }
            '}' => {
                out.push(Tok::RBrace);
                i += 1;
            }
            ':' => {
                out.push(Tok::Colon);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                loop {
                    match b.get(i) {
                        None => return Err("unterminated string".into()),
                        Some('"') => {
                            i += 1;
                            break;
                        }
                        Some('\\') => {
                            match b.get(i + 1) {
                                Some('n') => s.push('\n'),
                                Some('t') => s.push('\t'),
                                Some('r') => s.push('\r'),
                                Some('"') => s.push('"'),
                                Some('\\') => s.push('\\'),
                                // `\u{1f}`: how a control character is written
                                Some('u') if b.get(i + 2) == Some(&'{') => {
                                    let hex: String =
                                        b[i + 3..].iter().take_while(|c| **c != '}').collect();
                                    let c = u32::from_str_radix(&hex, 16)
                                        .ok()
                                        .and_then(char::from_u32)
                                        .filter(|_| {
                                            b.get(i + 3 + hex.chars().count()) == Some(&'}')
                                        })
                                        .ok_or("a bad `\\u{..}` in a string")?;
                                    s.push(c);
                                    i += hex.chars().count() + 4;
                                    continue;
                                }
                                _ => return Err("unknown escape in a string".into()),
                            }
                            i += 2;
                        }
                        Some(c) => {
                            s.push(*c);
                            i += 1;
                        }
                    }
                }
                out.push(Tok::Str(s));
            }
            c if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' => {
                let st = i;
                i += 1;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric() || matches!(b[i], '.' | '-' | '+' | '_'))
                {
                    i += 1;
                }
                out.push(Tok::Num(b[st..i].iter().collect()));
            }
            c if c.is_alphabetic() || c == '_' => {
                let st = i;
                while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                    i += 1;
                }
                out.push(Tok::Ident(b[st..i].iter().collect()));
            }
            other => return Err(format!("unexpected character `{other}`")),
        }
    }
    Ok(out)
}

struct RonParser<'a> {
    toks: &'a [Tok],
    at: usize,
    table: &'a TypeTable,
    depth: u32,
}

impl RonParser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, t: &Tok, what: &str) -> Result<(), String> {
        if self.eat(t) {
            Ok(())
        } else {
            Err(format!("expected {what}"))
        }
    }
    fn number(&mut self) -> Result<f64, String> {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.at += 1;
                n.replace('_', "")
                    .parse()
                    .map_err(|_| format!("bad number `{n}`"))
            }
            _ => Err("expected a number".into()),
        }
    }
    fn numbers(&mut self, n: usize) -> Result<Vec<f64>, String> {
        self.expect(&Tok::Open, "`(`")?;
        let mut v = Vec::new();
        while !self.eat(&Tok::Close) {
            if self.at >= self.toks.len() {
                return Err("unclosed `(`".into());
            }
            v.push(self.number()?);
            self.eat(&Tok::Comma);
        }
        if v.len() != n {
            return Err(format!("expected {n} numbers, found {}", v.len()));
        }
        Ok(v)
    }

    fn value(&mut self, ty: &TypeRef, attrs: Option<&FieldAttrs>) -> Result<Value, String> {
        self.depth += 1;
        if self.depth > 64 {
            return Err("the value is nested too deeply".into());
        }
        let r = self.value_inner(ty, attrs);
        self.depth -= 1;
        r
    }

    fn value_inner(&mut self, ty: &TypeRef, attrs: Option<&FieldAttrs>) -> Result<Value, String> {
        Ok(match ty {
            TypeRef::Bool => match self.peek().cloned() {
                Some(Tok::Ident(i)) if i == "true" || i == "false" => {
                    self.at += 1;
                    Value::Bool(i == "true")
                }
                _ => return Err("expected `true` or `false`".into()),
            },
            TypeRef::Int => {
                let n = self.number()?;
                if n.fract() != 0.0 || !(-9.2e18..9.2e18).contains(&n) {
                    return Err("expected an integer".into());
                }
                Value::Int(clamp_i(n as i64, attrs))
            }
            TypeRef::Float => Value::Float(clamp_f(self.number()?, attrs)),
            TypeRef::String | TypeRef::Asset(_) => match self.peek().cloned() {
                Some(Tok::Str(s)) => {
                    self.at += 1;
                    Value::Str(s)
                }
                _ => return Err("expected a string".into()),
            },
            TypeRef::Vec2 => Value::Vec(self.numbers(2)?),
            TypeRef::Vec3 => Value::Vec(self.numbers(3)?),
            // a rotation may be written as Euler angles in degrees: `Euler(0, 90, 0)`
            TypeRef::Quat if matches!(self.peek(), Some(Tok::Ident(i)) if i == "Euler") => {
                self.at += 1;
                let e = self.numbers(3)?;
                Value::quat_from_euler_deg(e[0], e[1], e[2])
            }
            TypeRef::Vec4 | TypeRef::Quat => Value::Vec(self.numbers(4)?),
            TypeRef::Color => match self.peek().cloned() {
                Some(Tok::Ident(i)) if i == "Rgba" || i == "Srgb" => {
                    self.at += 1;
                    let c = self.numbers(4)?;
                    if i == "Srgb" {
                        let lin = |x: f64| {
                            if x <= 0.04045 {
                                x / 12.92
                            } else {
                                ((x + 0.055) / 1.055).powf(2.4)
                            }
                        };
                        Value::Color([lin(c[0]), lin(c[1]), lin(c[2]), c[3]])
                    } else {
                        Value::Color([c[0], c[1], c[2], c[3]])
                    }
                }
                _ => return Err("expected `Rgba(r, g, b, a)` or `Srgb(r, g, b, a)`".into()),
            },
            TypeRef::List(t) => {
                self.expect(&Tok::LBr, "`[`")?;
                let mut xs = Vec::new();
                while !self.eat(&Tok::RBr) {
                    if self.at >= self.toks.len() {
                        return Err("unclosed `[`".into());
                    }
                    xs.push(self.value(t, None)?);
                    self.eat(&Tok::Comma);
                }
                Value::List(xs)
            }
            TypeRef::Option(t) => match self.peek().cloned() {
                Some(Tok::Ident(i)) if i == "None" => {
                    self.at += 1;
                    Value::None
                }
                Some(Tok::Ident(i)) if i == "Some" => {
                    self.at += 1;
                    self.expect(&Tok::Open, "`(`")?;
                    let v = self.value(t, attrs)?;
                    self.expect(&Tok::Close, "`)`")?;
                    Value::Some(Box::new(v))
                }
                // a bare value stands for `Some(value)` in a sparse field
                _ => Value::Some(Box::new(self.value(t, attrs)?)),
            },
            TypeRef::Struct(n) | TypeRef::Data(n) => {
                let desc = self
                    .table
                    .find(n)
                    .ok_or_else(|| format!("unknown type `{n}`"))?;
                self.expect(&Tok::Open, "`(`")?;
                let mut set: Vec<(String, Value)> = Vec::new();
                while !self.eat(&Tok::Close) {
                    let Some(Tok::Ident(name)) = self.peek().cloned() else {
                        return Err("expected a field name".into());
                    };
                    self.at += 1;
                    let f = desc
                        .fields
                        .iter()
                        .find(|f| f.name == name && f.export)
                        .ok_or_else(|| format!("`{n}` has no exported field `{name}`"))?;
                    self.expect(&Tok::Colon, "`:`")?;
                    let v = self.value(&f.ty, Some(&f.attrs))?;
                    set.retain(|(k, _)| *k != name);
                    set.push((name, v));
                    self.eat(&Tok::Comma);
                }
                // every field in declaration order; missing ones take their default
                let mut out = Vec::new();
                for f in &desc.fields {
                    match set.iter().position(|(k, _)| *k == f.name) {
                        Some(i) => out.push(set.remove(i)),
                        None => match &f.default {
                            Some(d) => out.push((f.name.clone(), d.clone())),
                            // an entity field left out points at no entity (`Entity::PLACEHOLDER`)
                            None if f.export && matches!(f.ty, TypeRef::Entity) => {
                                out.push((f.name.clone(), Value::Str(String::new())));
                            }
                            None if f.export => {
                                return Err(format!(
                                    "`{n}.{}` has no default and was not given",
                                    f.name
                                ));
                            }
                            None => {}
                        },
                    }
                }
                Value::Struct(out)
            }
            TypeRef::Unit => return Err("`()` has no value".into()),
            TypeRef::Entity => match self.peek().cloned() {
                Some(Tok::Ident(i)) if i == "Ref" => {
                    self.at += 1;
                    self.expect(&Tok::Open, "`(`")?;
                    let Some(Tok::Str(p)) = self.peek().cloned() else {
                        return Err("expected the id path of the entity".into());
                    };
                    self.at += 1;
                    self.expect(&Tok::Close, "`)`")?;
                    Value::Str(p)
                }
                _ => return Err("expected `Ref(\"path\")`".into()),
            },
            TypeRef::Tuple(ts) => {
                self.expect(&Tok::Open, "`(`")?;
                let mut xs = Vec::new();
                for (i, t) in ts.iter().enumerate() {
                    if i > 0 {
                        self.expect(&Tok::Comma, "`,`")?;
                    }
                    xs.push(self.value(t, None)?);
                }
                self.eat(&Tok::Comma);
                self.expect(&Tok::Close, "`)` to close the tuple")?;
                Value::Tuple(xs)
            }
            TypeRef::Set(t) => {
                self.expect(&Tok::LBr, "`[`")?;
                let mut xs: Vec<Value> = Vec::new();
                while !self.eat(&Tok::RBr) {
                    if self.at >= self.toks.len() {
                        return Err("unclosed `[`".into());
                    }
                    let v = self.value(t, None)?;
                    if !xs.contains(&v) {
                        xs.push(v);
                    }
                    self.eat(&Tok::Comma);
                }
                Value::Set(xs)
            }
            TypeRef::Map(kt, vt) => {
                self.expect(&Tok::LBrace, "`{`")?;
                let mut kv: Vec<(Value, Value)> = Vec::new();
                while !self.eat(&Tok::RBrace) {
                    if self.at >= self.toks.len() {
                        return Err("unclosed `{`".into());
                    }
                    let k = self.value(kt, None)?;
                    self.expect(&Tok::Colon, "`:`")?;
                    let v = self.value(vt, None)?;
                    match kv.iter().position(|(x, _)| *x == k) {
                        Some(i) => kv[i].1 = v,
                        None => kv.push((k, v)),
                    }
                    self.eat(&Tok::Comma);
                }
                Value::Map(kv)
            }
            TypeRef::Enum(n) => {
                let desc = self
                    .table
                    .find_enum(n)
                    .ok_or_else(|| format!("unknown enum `{n}`"))?
                    .clone();
                let Some(Tok::Ident(vname)) = self.peek().cloned() else {
                    return Err(format!("expected a variant of `{n}`"));
                };
                self.at += 1;
                let vd = desc
                    .variants
                    .iter()
                    .find(|v| v.name == vname)
                    .or_else(|| {
                        // a renamed variant still loads through its `@was` name
                        desc.variants
                            .iter()
                            .find(|v| v.was.as_deref() == Some(vname.as_str()))
                    })
                    .ok_or_else(|| {
                        let names: Vec<&str> =
                            desc.variants.iter().map(|v| v.name.as_str()).collect();
                        format!(
                            "`{n}` has no variant `{vname}` (the variants are: {})",
                            names.join(", ")
                        )
                    })?;
                let mut fields: Vec<(String, Value)> = Vec::new();
                if self.eat(&Tok::Open) {
                    let mut idx = 0usize;
                    while !self.eat(&Tok::Close) {
                        if self.at >= self.toks.len() {
                            return Err("unclosed `(`".into());
                        }
                        // `name: value` for a named field, `value` for a positional one
                        let named = matches!(
                            (self.toks.get(self.at), self.toks.get(self.at + 1)),
                            (Some(Tok::Ident(_)), Some(Tok::Colon))
                        );
                        let (fname, fty) = if named {
                            let Some(Tok::Ident(fname)) = self.peek().cloned() else {
                                unreachable!()
                            };
                            self.at += 2;
                            let (_, t) = vd
                                .fields
                                .iter()
                                .find(|(x, _)| *x == fname)
                                .ok_or_else(|| format!("`{vname}` has no field `{fname}`"))?;
                            (fname, t.clone())
                        } else {
                            let (fname, t) = vd.fields.get(idx).ok_or_else(|| {
                                format!("`{vname}` has only {} field(s)", vd.fields.len())
                            })?;
                            (fname.clone(), t.clone())
                        };
                        idx += 1;
                        let v = self.value(&fty, None)?;
                        fields.retain(|(k, _)| *k != fname);
                        fields.push((fname, v));
                        self.eat(&Tok::Comma);
                    }
                }
                // every field of the variant, in declaration order
                let mut ordered = Vec::new();
                for (fname, _) in &vd.fields {
                    match fields.iter().position(|(k, _)| k == fname) {
                        Some(i) => ordered.push(fields.remove(i)),
                        None => {
                            return Err(format!("`{}::{}` needs the field `{fname}`", n, vd.name));
                        }
                    }
                }
                Value::Enum {
                    variant: vd.name.clone(),
                    fields: ordered,
                    named: vd.named,
                }
            }
            TypeRef::Curve => {
                self.expect_ident("Curve")?;
                self.expect(&Tok::Open, "`(`")?;
                self.expect_ident("keys")?;
                self.expect(&Tok::Colon, "`:`")?;
                self.expect(&Tok::LBr, "`[`")?;
                let mut ks = Vec::new();
                while !self.eat(&Tok::RBr) {
                    if self.at >= self.toks.len() {
                        return Err("unclosed `[`".into());
                    }
                    let kv = self.numbers(2)?;
                    ks.push((kv[0], kv[1]));
                    self.eat(&Tok::Comma);
                }
                self.eat(&Tok::Comma);
                self.expect(&Tok::Close, "`)`")?;
                Value::Curve(ks)
            }
            TypeRef::Gradient => {
                self.expect_ident("Gradient")?;
                self.expect(&Tok::Open, "`(`")?;
                self.expect_ident("stops")?;
                self.expect(&Tok::Colon, "`:`")?;
                self.expect(&Tok::LBr, "`[`")?;
                let mut ss = Vec::new();
                while !self.eat(&Tok::RBr) {
                    if self.at >= self.toks.len() {
                        return Err("unclosed `[`".into());
                    }
                    self.expect(&Tok::Open, "`(`")?;
                    let t = self.number()?;
                    self.expect(&Tok::Comma, "`,`")?;
                    let Value::Color(c) = self.value(&TypeRef::Color, None)? else {
                        return Err("expected a colour".into());
                    };
                    self.eat(&Tok::Comma);
                    self.expect(&Tok::Close, "`)`")?;
                    ss.push((t, c));
                    self.eat(&Tok::Comma);
                }
                self.eat(&Tok::Comma);
                self.expect(&Tok::Close, "`)`")?;
                Value::Gradient(ss)
            }
        })
    }

    fn expect_ident(&mut self, name: &str) -> Result<(), String> {
        match self.peek() {
            Some(Tok::Ident(i)) if i == name => {
                self.at += 1;
                Ok(())
            }
            _ => Err(format!("expected `{name}`")),
        }
    }
}

fn clamp_f(v: f64, a: Option<&FieldAttrs>) -> f64 {
    match a.and_then(|a| a.range) {
        Some((lo, hi, _)) => v.clamp(lo, hi),
        None => v,
    }
}
fn clamp_i(v: i64, a: Option<&FieldAttrs>) -> i64 {
    match a.and_then(|a| a.range) {
        Some((lo, hi, _)) => v.clamp(lo.ceil() as i64, hi.floor() as i64),
        None => v,
    }
}
