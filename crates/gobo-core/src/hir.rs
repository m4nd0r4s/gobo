//! The typed, resolved tree the compiler consumes (output of the checker).
use crate::ty::{HostSig, StructInfo, Ty};
use gobo_syntax::Span;
use gobo_syntax::ast::{BinOp, UnOp};

pub type LocalId = u32;
pub type FnId = u32;
pub type HostId = u32;

#[derive(Debug)]
pub struct Hir {
    pub structs: Vec<StructInfo>,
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

/// An assignable location: a local, a static slot offset into it, and optionally a Vec3
/// component or (for lists) an element index.
#[derive(Clone, Debug)]
pub struct Place {
    pub root: LocalId,
    pub off: u16,
    pub comp: Option<u8>,
    pub index: Option<Box<HExpr>>,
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
    /// Struct field at a slot offset.
    Field(Box<HExpr>, u16),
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
    /// All fields, ordered by slot offset: `(offset, value)`.
    StructLit(Vec<(u16, HExpr)>),
    List(Vec<HExpr>),
    Index(Box<HExpr>, Box<HExpr>),
    ListLen(Box<HExpr>),
    ListPush(LocalId, Box<HExpr>),
    /// Placeholder after a reported error.
    Error,
}
