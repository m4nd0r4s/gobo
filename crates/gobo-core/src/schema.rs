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
use crate::hir::{ColorSpace, FieldAttrs, HExpr, HKind, Hir, Intrinsic};
use crate::ty::{HostSig, Ty, Types};
use gobo_syntax::Diagnostic;
use gobo_syntax::ast::UnOp;
use std::fmt::Write;

/// Version of the table format (the `version` field of the text forms).
pub const FORMAT_VERSION: u32 = 1;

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
    pub fns: Vec<FnDesc>,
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
            .map(|d| TypeDesc {
                name: d.name.clone(),
                data: d.data,
                doc: d.doc.clone(),
                fields: d
                    .fields
                    .iter()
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
            })
            .collect();
        let fns = hir
            .fns
            .iter()
            .skip(hir.prelude_fns)
            .filter(|f| f.validate_of.is_none())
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
        TypeTable {
            version: FORMAT_VERSION,
            module: module.to_string(),
            types,
            fns,
        }
    }

    pub fn find(&self, name: &str) -> Option<&TypeDesc> {
        self.types.iter().find(|t| t.name == name)
    }
}

fn type_ref(hir: &Hir, t: Ty) -> TypeRef {
    match t {
        Ty::Int => TypeRef::Int,
        Ty::Float => TypeRef::Float,
        Ty::Bool => TypeRef::Bool,
        Ty::Vec3 => TypeRef::Vec3,
        Ty::Str => TypeRef::String,
        Ty::Unit | Ty::Never | Ty::NoneLit | Ty::Error => TypeRef::Unit,
        Ty::Asset(i) => TypeRef::Asset(hir.tab.asset_kind(i).to_string()),
        Ty::List(i) => TypeRef::List(Box::new(type_ref(hir, hir.tab.elem(i)))),
        Ty::Opt(i) => TypeRef::Option(Box::new(type_ref(hir, hir.tab.inner(i)))),
        Ty::Struct(s) => {
            let info = &hir.structs[s as usize];
            // the prelude's math and colour structs are builtin types for the editor
            if (s as usize) < hir.prelude_structs {
                match info.name.as_str() {
                    "Vec2" => return TypeRef::Vec2,
                    "Vec4" => return TypeRef::Vec4,
                    "Quat" => return TypeRef::Quat,
                    "Color" => return TypeRef::Color,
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
    if !a.raw.is_empty() {
        let raw: Vec<String> = a
            .raw
            .iter()
            .map(|(n, t)| format!("({}, {})", q(n), q(t)))
            .collect();
        p.push(format!("raw: [{}]", raw.join(", ")));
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
    if !a.raw.is_empty() {
        let raw: Vec<String> = a
            .raw
            .iter()
            .map(|(n, t)| format!("[{},{}]", q(n), q(t)))
            .collect();
        p.push(format!("\"raw\":[{}]", raw.join(",")));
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
            let _ = writeln!(
                o,
                "        {}(\n            name: {},\n            doc: {},\n            validator: {},\n            fields: [",
                if t.data { "Data" } else { "Struct" },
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
                format!(
                    "{{\"name\":{},\"kind\":{},\"doc\":{},\"validator\":{},\"fields\":[{}]}}",
                    q(&t.name),
                    q(if t.data { "data" } else { "struct" }),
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
        format!(
            "{{\"version\":{},\"module\":{},\"types\":[{}],\"fns\":[{}]}}",
            self.version,
            q(&self.module),
            types.join(","),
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
        })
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
