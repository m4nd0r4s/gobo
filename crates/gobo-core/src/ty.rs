//! Types and their slot layout.
//!
//! Every value is a run of 64-bit slots. `prim` slots live in the primitive stack, `rc` slots
//! (a refcounted pointer each) live in the rc stack; a type is one or the other, never both
//! (L0 has no struct with an rc field: that is the layout-shape work of L1).

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Elem {
    Int,
    Float,
    Bool,
}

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
    Struct(u32),
    /// `[int]`, `[float]`, `[bool]`: one refcounted copy-on-write object in an rc slot.
    List(Elem),
    /// A type error was already reported.
    Error,
}

impl Ty {
    pub fn is_rc(self) -> bool {
        matches!(self, Ty::List(_))
    }
    pub fn is_numeric(self) -> bool {
        matches!(self, Ty::Int | Ty::Float)
    }
}

impl Elem {
    pub fn ty(self) -> Ty {
        match self {
            Elem::Int => Ty::Int,
            Elem::Float => Ty::Float,
            Elem::Bool => Ty::Bool,
        }
    }
    pub fn of(t: Ty) -> Option<Elem> {
        match t {
            Ty::Int => Some(Elem::Int),
            Ty::Float => Some(Elem::Float),
            Ty::Bool => Some(Elem::Bool),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    /// Slot offset inside the struct.
    pub offset: u16,
}

#[derive(Clone, Debug)]
pub struct StructInfo {
    pub name: String,
    pub fields: Vec<FieldInfo>,
    /// Width in prim slots.
    pub width: u16,
}

/// The signature of a host function, as the checker sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct HostSig {
    pub name: String,
    pub params: Vec<Ty>,
    pub ret: Ty,
}

pub struct Types<'a> {
    pub structs: &'a [StructInfo],
}

impl Types<'_> {
    /// Width in prim slots (0 for unit and for rc types).
    pub fn width(&self, t: Ty) -> u16 {
        match t {
            Ty::Int | Ty::Float | Ty::Bool => 1,
            Ty::Vec3 => 2,
            Ty::Unit | Ty::Never | Ty::Error | Ty::List(_) => 0,
            Ty::Struct(i) => self.structs[i as usize].width,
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
            Ty::Struct(i) => self.structs[i as usize].name.clone(),
            Ty::List(e) => format!("[{}]", self.name(e.ty())),
        }
    }
}
