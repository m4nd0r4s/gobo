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
    /// `use asset "path" as name`: the schema of a project asset as types (`name::Instance`).
    UseAsset(UseAssetDecl),
    Test(TestDecl),
    /// `behaviour Door requires Transform { .. }` (desugared by `gobo_core::ecs`).
    Behaviour(BehaviourDecl),
    /// `component`, `event`, `message` and `resource` declarations.
    Ecs(EcsDecl),
    /// `system name(dt: float) { .. }`: a function the script stage runs every frame.
    System(FnDecl),
    /// `module game` (an interface file): the host functions that follow live in `game`.
    Module(Ident),
}

/// `behaviour Name requires A, B { export x: T = v, var y: T, on update(dt: float) { .. } }`
#[derive(Clone, Debug)]
pub struct BehaviourDecl {
    pub name: Ident,
    /// The components the behaviour needs on its entity (`requires A, B`).
    pub requires: Vec<Ident>,
    /// `export` and `var` fields, in declaration order.
    pub fields: Vec<FieldDecl>,
    pub hooks: Vec<HookDecl>,
    /// Helper functions; one with a `self` parameter sees the fields by their bare names.
    pub fns: Vec<FnDecl>,
    pub attrs: Vec<Attr>,
    pub doc: String,
    pub span: Span,
}

/// `on update(dt: float) { .. }`; `@editor` and the like are attributes.
#[derive(Clone, Debug)]
pub struct HookDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    pub body: Block,
    pub attrs: Vec<Attr>,
    pub doc: String,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EcsKind {
    Component,
    Event,
    Message,
    Resource,
}

/// `component Health { max: float = 100.0 }` and its siblings: plain data with a role.
#[derive(Clone, Debug)]
pub struct EcsDecl {
    pub kind: EcsKind,
    pub decl: StructDecl,
}

/// `query<mut Health, Regen, Entity, Option<C>>(without: Dead, changed: Health)`.
#[derive(Clone, Debug)]
pub struct QueryExpr {
    pub items: Vec<QueryItem>,
    pub filters: Vec<QueryFilter>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct QueryItem {
    pub mutable: bool,
    /// `Entity`, a component type, or `Option<C>` (a `TypeKind::Generic("Option", ..)`).
    pub ty: TypeExpr,
}

/// `with: A`, `without: (A, B)`, `changed: A`, `added: A`, `any_of: (A, B)`.
#[derive(Clone, Debug)]
pub struct QueryFilter {
    pub kind: Ident,
    pub types: Vec<TypeExpr>,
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
    /// `impl<T> [T] { .. }`: the type parameters every method shares.
    pub generics: Vec<TypeParam>,
    pub trait_name: Option<Ident>,
    pub ty: TypeExpr,
    pub methods: Vec<FnDecl>,
    pub span: Span,
}

/// `use game::play_sound`, `use game::{a, b}`, `use bullets::*` (host functions, or the items of
/// another script file: see `gobo_core::project`).
#[derive(Clone, Debug)]
pub struct UseDecl {
    /// The module path (`game`, or `a::b`).
    pub path: Vec<Ident>,
    /// The imported names; empty for `use a::b` (the last segment is then the imported name).
    pub names: Vec<Ident>,
    /// `use a::b as c`, `use a::{b as c, d}`: the local name of each of `names` (same length;
    /// `None` keeps the name).
    pub renames: Vec<Option<Ident>>,
    /// `use a::b::*`: every item of the module `a::b` (then `path` is the whole module path).
    pub glob: bool,
    pub span: Span,
}

/// `use asset "materials/crystal.mat.ron" as crystal`. The host's asset provider supplies the
/// schema; `gobo_core::assets` turns it into the structs `crystal::Instance`, `crystal::Params`
/// and one per typed event.
#[derive(Clone, Debug)]
pub struct UseAssetDecl {
    /// The asset path, as written (forward slashes, relative to the project).
    pub path: String,
    /// The span of the path literal (quotes included).
    pub path_span: Span,
    pub alias: Ident,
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
    /// `label:` of each argument (`@behaviour(requires: Transform, Pad)`), if written.
    pub labels: Vec<Option<String>>,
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
    /// `var` (a behaviour's runtime state: kept across hot reloads, not saved in scenes).
    pub state: bool,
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
    /// Declared `coro`: the function may suspend (`wait`, `yield_frame`, `race`, `all`).
    pub coro: bool,
    /// Offset of the `fn` keyword (where a quick fix writes `coro `).
    pub fn_kw: u32,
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
pub enum AccessOp {
    Get,
    Has,
    Res,
    /// `e.remove<C>()`
    Remove,
    /// `despawn_all<C>()`: despawn every entity that has `C` (a `@system` fn).
    DespawnAll,
    /// `has_res<R>()`: is the resource there (it is, until `remove_res<R>()`).
    HasRes,
    /// `remove_res<R>()`: take the resource away (at once); `insert_res(R { .. })` puts it back.
    RemoveRes,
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
        /// Every name of `for (a, var b, c) in query<..>` with its `var` flag.
        vars: Vec<(Ident, bool)>,
        iter: Box<Expr>,
        body: Block,
    },
    /// `loop { .. }`
    Loop(Block),
    /// `e.get<C>()`, `e.has<C>()` and `res<R>()`: read a component of another entity, test for one,
    /// or read a script `resource` (`base` is the entity; `res` has none).
    Access {
        base: Option<Box<Expr>>,
        op: AccessOp,
        ty: TypeExpr,
        /// `res<mut R>()`, `e.get<mut C>()`: the binding writes back.
        mutable: bool,
    },
    /// `race { a  b }` and `all { a  b }`: every statement of the block is a branch task; `race`
    /// finishes with the first branch and cancels the others, `all` waits for every branch.
    Concurrent {
        race: bool,
        body: Block,
    },
    /// `query<..>(..)`: only valid as the iterable of a `for` inside a `system` or behaviour hook.
    Query(QueryExpr),
    /// `removed<C>()`: the entities that lost `C` since this system last ran.
    Removed(TypeExpr),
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
    /// The format spec after a `:` that follows the previous `Expr` (`{hp:0.0}` is `Expr(hp)`, `Spec("0.0")`).
    Spec(String, Span),
}
