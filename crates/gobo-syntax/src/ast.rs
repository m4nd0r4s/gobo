//! The owned AST the checker consumes. It is lowered from the lossless tree.
use crate::Span;

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug)]
pub enum Item {
    Fn(FnDecl),
    Struct(StructDecl),
    Validate(ValidateDecl),
}

/// `@name` or `@name(args)`.
#[derive(Clone, Debug)]
pub struct Attr {
    pub name: Ident,
    pub args: Vec<Expr>,
    pub span: Span,
    /// The attribute as written, e.g. `@range(0, 180)`.
    pub text: String,
}

/// A `struct` (a value type) or a `data` type (edited in the Studio's Details).
#[derive(Clone, Debug)]
pub struct StructDecl {
    pub name: Ident,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
    /// Declared with `data` instead of `struct`.
    pub data: bool,
    pub attrs: Vec<Attr>,
    /// The `///` comment in front of it.
    pub doc: String,
}

#[derive(Clone, Debug)]
pub struct FieldDecl {
    pub name: Ident,
    pub ty: TypeExpr,
    /// `export`: serialized in scenes and shown in Details.
    pub export: bool,
    /// `= value`
    pub default: Option<Expr>,
    pub attrs: Vec<Attr>,
    pub doc: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
    pub span: Span,
    pub attrs: Vec<Attr>,
    pub doc: String,
}

/// `validate Type(self) -> [Problem] { .. }`
#[derive(Clone, Debug)]
pub struct ValidateDecl {
    pub target: Ident,
    pub param: Ident,
    pub ret: Option<TypeExpr>,
    pub body: Block,
    pub span: Span,
    pub doc: String,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub var: bool,
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Clone, Debug)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum TypeKind {
    Named(String),
    /// `Name<A, B>`
    Generic(String, Vec<TypeExpr>),
    List(Box<TypeExpr>),
    /// `T?`
    Option(Box<TypeExpr>),
    Unit,
    Error,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// The value of the block: its last expression statement when it has no trailing `;`.
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let(LetStmt),
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub struct LetStmt {
    pub mutable: bool,
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub init: Expr,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    /// `opt ?? default`
    Coalesce,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Clone, Debug)]
pub struct Arg {
    pub var: bool,
    pub expr: Expr,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    /// `"a {x} b"`: text and expression parts, in order.
    Interp(Vec<InterpPart>),
    Path(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// `lhs = rhs` (`op: None`) or `lhs += rhs` (`op: Some(Add)`).
    Assign {
        op: Option<BinOp>,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Arg>,
    },
    Field(Box<Expr>, Ident),
    Index(Box<Expr>, Box<Expr>),
    Cast(Box<Expr>, TypeExpr),
    If {
        cond: Box<Expr>,
        then: Block,
        els: Option<Box<Expr>>,
    },
    While {
        cond: Box<Expr>,
        body: Block,
    },
    /// `if let Some(name) = scrut { then } else { els }`
    IfLet {
        name: Ident,
        scrut: Box<Expr>,
        then: Block,
        els: Option<Box<Expr>>,
    },
    /// `for var in lo..hi { }` or `for var in list { }`
    For {
        var: Ident,
        iter: Box<Expr>,
        body: Block,
    },
    /// `lo..hi` (only as the iterable of a `for`)
    Range(Box<Expr>, Box<Expr>),
    Return(Option<Box<Expr>>),
    Block(Block),
    StructLit {
        name: Ident,
        fields: Vec<(Ident, Expr)>,
    },
    List(Vec<Expr>),
    /// A syntax error was already reported; the checker stays quiet about it.
    Error,
}

#[derive(Clone, Debug)]
pub enum InterpPart {
    Text(String),
    Expr(Expr),
}
