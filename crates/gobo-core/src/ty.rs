//! Types and their slot layout.
//!
//! Every value is a run of 64-bit slots. `prim` slots live in the primitive stack, `rc` slots (a
//! refcounted pointer each) live in the rc stack. A type has one **shape**: [`Shape::Prim`]`(n)`
//! (n prim slots, no pointers), [`Shape::Rc`] (one rc slot) or [`Shape::Unit`] (nothing). A value
//! is never both, so a register is either a prim register or an rc register, and the verifier can
//! keep the two files apart by operand kind. This is the "layout-shape monomorphization" of the
//! proposal: every rc-shaped value is one pointer to an object whose header says how to drop it,
//! so generic code is compiled once per shape.
//!
//! * a **flat** struct (only prim-shaped fields, not recursive) is its fields side by side in
//!   prim slots, exactly as in L0;
//! * a **heap** struct (any field of rc shape, or a cycle through `T?` / `[T]`) is one rc slot
//!   pointing at an object: header, then its rc fields, then its prim words;
//! * `T?` of an rc type is the pointer itself (`0` is `none`, no allocation); `T?` of a prim type
//!   is a tag slot followed by the payload slots.

use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Ty {
    Int,
    Float,
    Bool,
    /// Three `f32`s packed in two slots: `x | y << 32`, then `z`.
    Vec3,
    Unit,
    /// The type of `return`: coerces to anything.
    Never,
    /// An immutable, refcounted UTF-8 string (one rc slot).
    Str,
    Struct(u32),
    /// `[T]`: the index is into [`TyTable::elem`].
    List(u32),
    /// `T?`: the index is into [`TyTable::inner`].
    Opt(u32),
    /// `Asset<Kind>`: a handle to a project asset (one prim slot); the value comes from the host.
    Asset(u32),
    /// The type of the `none` literal before it meets an expected type.
    NoneLit,
    /// A type error was already reported.
    Error,
}

/// The shape of a type: how many slots of which kind it occupies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    Unit,
    Prim(u16),
    Rc,
}

/// Interned compound types (`[T]`, `T?`), so that [`Ty`] stays `Copy`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TyTable {
    elems: Vec<Ty>,
    inners: Vec<Ty>,
    assets: Vec<String>,
    list_ix: HashMap<Ty, u32>,
    opt_ix: HashMap<Ty, u32>,
}

impl TyTable {
    pub fn list(&mut self, elem: Ty) -> Ty {
        if let Some(&i) = self.list_ix.get(&elem) {
            return Ty::List(i);
        }
        let i = self.elems.len() as u32;
        self.elems.push(elem);
        self.list_ix.insert(elem, i);
        Ty::List(i)
    }
    pub fn opt(&mut self, inner: Ty) -> Ty {
        if let Some(&i) = self.opt_ix.get(&inner) {
            return Ty::Opt(i);
        }
        let i = self.inners.len() as u32;
        self.inners.push(inner);
        self.opt_ix.insert(inner, i);
        Ty::Opt(i)
    }
    /// Intern an asset kind (`Asset<Audio>` has the kind `Audio`).
    pub fn asset(&mut self, kind: &str) -> Ty {
        if let Some(i) = self.assets.iter().position(|k| k == kind) {
            return Ty::Asset(i as u32);
        }
        self.assets.push(kind.to_string());
        Ty::Asset(self.assets.len() as u32 - 1)
    }
    pub fn asset_kind(&self, i: u32) -> &str {
        self.assets.get(i as usize).map_or("?", String::as_str)
    }
    /// The element type of `[T]`.
    pub fn elem(&self, i: u32) -> Ty {
        self.elems.get(i as usize).copied().unwrap_or(Ty::Error)
    }
    /// The payload type of `T?`.
    pub fn inner(&self, i: u32) -> Ty {
        self.inners.get(i as usize).copied().unwrap_or(Ty::Error)
    }
    pub fn n_lists(&self) -> usize {
        self.elems.len()
    }
    pub fn n_opts(&self) -> usize {
        self.inners.len()
    }
}

impl Ty {
    pub fn is_numeric(self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    /// Flat struct: slot offset inside the struct. Heap struct: index into the object's rc words
    /// (if the field is rc-shaped) or into its prim words (otherwise).
    pub offset: u16,
}

#[derive(Clone, Debug)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<FieldInfo>,
    /// Flat struct: width in prim slots (0 for a heap struct, which is one rc slot).
    pub width: u16,
    /// A heap struct lives in an object (see the module docs).
    pub heap: bool,
    /// Heap struct: number of rc words and of prim words in the object.
    pub nrc: u16,
    pub nprim: u16,
}

/// The signature of a host function, as the checker sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct HostSig {
    pub name: String,
    pub params: Vec<Ty>,
    pub ret: Ty,
}

/// Read-only view used wherever a type must be inspected.
#[derive(Clone, Copy)]
pub struct Types<'a> {
    pub structs: &'a [StructInfo],
    pub tab: &'a TyTable,
}

impl Types<'_> {
    pub fn shape(&self, t: Ty) -> Shape {
        match t {
            Ty::Int | Ty::Float | Ty::Bool | Ty::Asset(_) => Shape::Prim(1),
            Ty::Vec3 => Shape::Prim(2),
            Ty::Unit | Ty::Never | Ty::Error | Ty::NoneLit => Shape::Unit,
            Ty::Str | Ty::List(_) => Shape::Rc,
            Ty::Struct(i) => match self.structs.get(i as usize) {
                Some(s) if s.heap => Shape::Rc,
                Some(s) => Shape::Prim(s.width),
                None => Shape::Unit,
            },
            Ty::Opt(i) => match self.shape(self.tab.inner(i)) {
                Shape::Rc => Shape::Rc,
                Shape::Prim(w) => Shape::Prim(w + 1),
                Shape::Unit => Shape::Prim(1),
            },
        }
    }
    pub fn is_rc(&self, t: Ty) -> bool {
        self.shape(t) == Shape::Rc
    }
    /// Width in prim slots (0 for unit and for rc types).
    pub fn width(&self, t: Ty) -> u16 {
        match self.shape(t) {
            Shape::Prim(w) => w,
            _ => 0,
        }
    }
    pub fn name(&self, t: Ty) -> String {
        match t {
            Ty::Int => "int".into(),
            Ty::Float => "float".into(),
            Ty::Bool => "bool".into(),
            Ty::Vec3 => "Vec3".into(),
            Ty::Unit => "()".into(),
            Ty::Never => "!".into(),
            Ty::Error => "{error}".into(),
            Ty::NoneLit => "none".into(),
            Ty::Str => "string".into(),
            Ty::Asset(i) => format!("Asset<{}>", self.tab.asset_kind(i)),
            Ty::Struct(i) => self
                .structs
                .get(i as usize)
                .map_or_else(|| "{struct}".into(), |s| s.name.clone()),
            Ty::List(i) => format!("[{}]", self.name(self.tab.elem(i))),
            Ty::Opt(i) => format!("{}?", self.name(self.tab.inner(i))),
        }
    }
    /// The element type of a list type.
    pub fn list_elem(&self, t: Ty) -> Option<Ty> {
        match t {
            Ty::List(i) => Some(self.tab.elem(i)),
            _ => None,
        }
    }
    /// The payload type of an option type.
    pub fn opt_inner(&self, t: Ty) -> Option<Ty> {
        match t {
            Ty::Opt(i) => Some(self.tab.inner(i)),
            _ => None,
        }
    }
}
