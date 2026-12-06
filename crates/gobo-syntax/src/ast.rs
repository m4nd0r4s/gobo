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
    Enum(EnumDecl),
    Trait(TraitDecl),
    Impl(ImplDecl),
    Use(UseDecl),
    Test(TestDecl),
    /// `module game` (an interface file): the host functions that follow live in `game`.
    Module(Ident),
}

/// `enum Mood { Idle, Chasing(target: Entity), Searching { last_seen: Vec3 } }`
#[derive(Clone, Debug)]
pub struct EnumDecl {
    pub name: Ident,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
    pub attrs: Vec<Attr>,
    pub doc: String,
}

#[derive(Clone, Debug)]
pub struct VariantDecl {
    pub name: Ident,
    /// `(name, type)` per payload field; positional fields are named `0`, `1`, ...
    pub fields: Vec<(Ident, TypeExpr)>,
    /// Declared as `Variant { a: T }` (named) rather than `Variant(T)` (positional).
    pub named: bool,
    pub attrs: Vec<Attr>,
    pub doc: String,
    pub span: Span,
}

/// `trait Name { fn m(self) -> int }`: method signatures (bodies are default methods).
#[derive(Clone, Debug)]
pub struct TraitDecl {
    pub name: Ident,
    pub methods: Vec<FnDecl>,
    pub span: Span,
    pub doc: String,
}

/// `impl Type { .. }` or `impl Trait for Type { .. }`.
#[derive(Clone, Debug)]
pub struct ImplDecl {
    pub trait_name: Option<Ident>,
    pub ty: TypeExpr,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

/// `use game::play_sound`, `use game::{a, b}`.
#[derive(Clone, Debug)]
pub struct UseDecl {
    /// The module path (`game`, or `a::b`).
    pub path: Vec<Ident>,
    /// The imported names; empty for `use a::b` (the last segment is then the imported name).
    pub names: Vec<Ident>,
    pub span: Span,
}

/// `test "adds" { assert_eq(1 + 1, 2) }`
#[derive(Clone, Debug)]
pub struct TestDecl {
    pub name: String,
    pub body: Block,
    pub span: Span,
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

/// `<T, U: Ord>`
#[derive(Clone, Debug)]
pub struct TypeParam {
    pub name: Ident,
    pub bounds: Vec<Ident>,
}

#[derive(Clone, Debug)]
pub struct FnDecl {
    pub name: Ident,
    pub generics: Vec<TypeParam>,
    /// A trait method may have no body.
    pub has_body: bool,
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
    /// `self` has no written type (`TypeKind::Infer`).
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
    /// `(A, B)`
    Tuple(Vec<TypeExpr>),
    /// `fn(A, B) -> R`
    Fn(Vec<TypeExpr>, Box<TypeExpr>),
    /// The type of `self`: filled in from the `impl`.
    Infer,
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
    /// `if let pat = scrut { then } else { els }`
    IfLet {
        pat: Pat,
        scrut: Box<Expr>,
        then: Block,
        els: Option<Box<Expr>>,
    },
    /// `for var in lo..hi { }`, `for var in list { }` or `for (k, v) in map { }`
    For {
        var: Ident,
        /// The second name of `for (a, b) in ..`.
        var2: Option<Ident>,
        iter: Box<Expr>,
        body: Block,
    },
    /// `loop { .. }`
    Loop(Block),
    /// The `else` block of `let .. else`: it must not fall through (type `!`).
    MustDiverge(Box<Expr>),
    /// `break` and `continue` (they leave or restart the innermost loop).
    Break,
    Continue,
    /// `lo..hi` or `lo..=hi` (only as the iterable of a `for`); the flag is "inclusive".
    Range(Box<Expr>, Box<Expr>, bool),
    Return(Option<Box<Expr>>),
    Block(Block),
    StructLit {
        name: Ident,
        fields: Vec<(Ident, Expr)>,
    },
    List(Vec<Expr>),
    /// `()`
    Unit,
    /// `(a, b)`
    Tuple(Vec<Expr>),
    /// `{ k: v, .. }`
    MapLit(Vec<(Expr, Expr)>),
    /// `match scrut { pat => body, .. }`
    Match {
        scrut: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// `expr?` on a `Result` or an option.
    Try(Box<Expr>),
    /// `|x, y: int| -> int { .. }`
    Closure {
        params: Vec<ClosureParam>,
        ret: Option<TypeExpr>,
        body: Box<Expr>,
    },
    /// A syntax error was already reported; the checker stays quiet about it.
    Error,
}

#[derive(Clone, Debug)]
pub struct ClosureParam {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
}

#[derive(Clone, Debug)]
pub struct MatchArm {
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Pat {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatKind {
    /// `_`
    Wild,
    /// `name`
    Bind(String),
    Int(i64),
    Bool(bool),
    Str(String),
    /// `lo..=hi` (both inclusive)
    Range(i64, i64),
    /// `Mood::Idle`, `None`
    Path(String),
    /// `Some(p)`, `Mood::Chasing(p, q)`
    Variant(String, Vec<Pat>),
    /// `Mood::Searching { last_seen: p, other }`; `rest` is a trailing `..`
    Struct {
        path: String,
        fields: Vec<(Ident, Option<Pat>)>,
        rest: bool,
    },
    Tuple(Vec<Pat>),
    Or(Vec<Pat>),
    Error,
}

#[derive(Clone, Debug)]
pub enum InterpPart {
    Text(String),
    Expr(Expr),
}
