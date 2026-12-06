//! The typed, resolved tree the compiler consumes (output of the checker).
use crate::ty::{HostSig, StructInfo, Ty, TyTable};
use gobo_syntax::Span;
use gobo_syntax::ast::{BinOp, UnOp};

pub type LocalId = u32;
pub type FnId = u32;
pub type HostId = u32;

#[derive(Debug)]
pub struct Hir {
    pub structs: Vec<StructInfo>,
    /// Interned `[T]` and `T?` types.
    pub tab: TyTable,
    /// String literals (indices into the VM's constant string pool).
    pub strings: Vec<String>,
    pub fns: Vec<HirFn>,
    pub host: Vec<HostSig>,
}

#[derive(Debug)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

#[derive(Debug)]
pub struct HirParam {
    pub local: LocalId,
    pub var: bool,
}

#[derive(Debug)]
pub struct HirFn {
    pub name: String,
    pub params: Vec<HirParam>,
    pub ret: Ty,
    pub locals: Vec<Local>,
    pub body: HExpr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct HExpr {
    pub ty: Ty,
    pub kind: HKind,
    pub span: Span,
}

/// One step of an assignable location, outermost first.
#[derive(Clone, Debug)]
pub enum Step {
    /// A slot offset inside a flat prim aggregate (a flat struct field).
    Off(u16, Ty),
    /// A `Vec3` component.
    Comp(u8),
    /// A field of a heap struct: `idx` is the index into the object's rc words (`rc`) or prim
    /// words (`!rc`); `w` is the width in prim words (0 for rc fields).
    Field { idx: u16, rc: bool, w: u16, ty: Ty },
    /// A list element (any element type).
    Index(Box<HExpr>, Ty),
}

/// An assignable location: a local and a path of steps into it.
#[derive(Clone, Debug)]
pub struct Place {
    pub root: LocalId,
    pub steps: Vec<Step>,
    /// Type of the whole place (the field, component or element).
    pub ty: Ty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Intrinsic {
    Sqrt,
    Abs,
    Min,
    Max,
    Dot,
    Length,
    Vec3New,
}

#[derive(Clone, Copy, Debug)]
pub enum Callee {
    Fn(FnId),
    Host(HostId),
    Intrinsic(Intrinsic),
}

#[derive(Clone, Debug)]
pub struct HArg {
    pub expr: HExpr,
    /// `var` argument: the value is copied back into this place after the call.
    pub writeback: Option<Place>,
}

#[derive(Clone, Debug)]
pub enum HStmt {
    Let(LocalId, HExpr),
    Expr(HExpr),
}

#[derive(Clone, Debug)]
pub enum HKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Unit,
    Local(LocalId),
    /// Field of a flat struct at a slot offset.
    Field(Box<HExpr>, u16),
    /// Field of a heap struct object (`idx` as in [`Step::Field`]).
    HField { base: Box<HExpr>, idx: u16, rc: bool },
    /// A string literal: index into [`Hir::strings`].
    Str(u32),
    /// `none` (the expression's type is the option type).
    None,
    /// `Some(x)`: the expression's type is `T?`.
    Some(Box<HExpr>),
    /// `opt.is_some()`.
    IsSome(Box<HExpr>),
    /// `opt.unwrap()`: traps on `none`.
    Unwrap(Box<HExpr>),
    /// `opt ?? default`.
    Coalesce(Box<HExpr>, Box<HExpr>),
    /// `if let Some(local) = scrutinee { then } else { els }`.
    IfLet { local: LocalId, scrut: Box<HExpr>, then: Box<HExpr>, els: Option<Box<HExpr>> },
    /// Text of a number or bool (for string interpolation).
    ToStr(Box<HExpr>),
    /// Vec3 component 0..3.
    Comp(Box<HExpr>, u8),
    Unary(UnOp, Box<HExpr>),
    /// Operand types are `lhs.ty` / `rhs.ty`.
    Binary(BinOp, Box<HExpr>, Box<HExpr>),
    Call(Callee, Vec<HArg>),
    If(Box<HExpr>, Box<HExpr>, Option<Box<HExpr>>),
    While(Box<HExpr>, Box<HExpr>),
    Block(Vec<HStmt>, Option<Box<HExpr>>),
    Return(Option<Box<HExpr>>),
    /// Compound assignments are desugared by the checker.
    Assign(Place, Box<HExpr>),
    /// Numeric cast to `ty`.
    Cast(Box<HExpr>),
    /// A struct literal: the struct id and `(field index, value)` for every field.
    StructLit(u32, Vec<(u16, HExpr)>),
    List(Vec<HExpr>),
    Index(Box<HExpr>, Box<HExpr>),
    ListLen(Box<HExpr>),
    /// `xs.push(v)` where `xs` is a place (a local, or a field path).
    ListPush(Place, Box<HExpr>),
    /// `s.len()` for a string (bytes).
    StrLen(Box<HExpr>),
    /// Placeholder after a reported error.
    Error,
}
