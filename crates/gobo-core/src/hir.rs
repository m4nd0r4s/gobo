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
    /// Every `struct` and `data` type with its fields, defaults and Studio metadata.
    pub decls: Vec<DeclInfo>,
    /// The first `prelude_structs` structs and `prelude_fns` functions come from the prelude.
    pub prelude_structs: usize,
    pub prelude_fns: usize,
    pub fns: Vec<HirFn>,
    pub host: Vec<HostSig>,
    /// Behaviours, components, events, systems and queries (see [`crate::ecs`]).
    pub ecs: crate::ecs::EcsInfo,
    /// The `use asset` declarations the script was checked against (see [`crate::assets`]).
    pub asset_deps: Vec<crate::assets::AssetDep>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Hdr,
    Srgb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// The condition tree of `@visible_if(..)` and `@enabled_if(..)`: a pure expression over the
/// other exports of the same type that the editor evaluates **without a VM**.
#[derive(Clone, Debug, PartialEq)]
pub enum Cond {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    /// `none`
    None,
    /// Another field of the same type, by name.
    Field(String),
    /// `Enum::Variant`
    Variant {
        en: String,
        variant: String,
    },
    Not(Box<Cond>),
    And(Box<Cond>, Box<Cond>),
    Or(Box<Cond>, Box<Cond>),
    Cmp(CmpOp, Box<Cond>, Box<Cond>),
    /// `field.is_some()`
    IsSome(Box<Cond>),
}

/// The Studio-facing attributes of one field (`docs/language-proposal.md` §3.9).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldAttrs {
    pub range: Option<(f64, f64, Option<f64>)>,
    pub unit: Option<String>,
    pub tooltip: Option<String>,
    pub group: Option<String>,
    pub subgroup: Option<String>,
    pub header: Option<String>,
    pub spacer: bool,
    pub readonly: bool,
    pub hidden: bool,
    pub advanced: bool,
    pub asset_filter: Option<String>,
    pub color: Option<ColorSpace>,
    pub multiline: bool,
    pub file: Option<String>,
    pub sealed: bool,
    pub was: Option<String>,
    /// `@visible_if(cond)`: the field is shown only while the condition holds.
    pub visible_if: Option<Cond>,
    /// `@enabled_if(cond)`: the field is editable only while the condition holds.
    pub enabled_if: Option<Cond>,
    /// `@on_edit(f)`: a pure function `fn(T) -> T` the editor calls to normalize an edited value.
    pub on_edit: Option<String>,
    /// `@enum_names("Low", "Medium", "High")`: labels for an `int` (by value) or a `string`.
    pub enum_names: Option<Vec<String>>,
    /// `@node("play")` (G3): the field is the entity of the widget `play` of the UI document this
    /// behaviour controls. The host fills it each time the UI is spawned.
    pub node: Option<String>,
}

#[derive(Clone, Debug)]
pub struct FieldMeta {
    pub name: String,
    pub ty: Ty,
    pub export: bool,
    /// The default value, a constant expression.
    pub default: Option<HExpr>,
    pub attrs: FieldAttrs,
    pub doc: String,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct DeclInfo {
    /// Index into [`Hir::structs`].
    pub sid: u32,
    /// Declared with `data` (edited in Details, stored in `.data.ron` files).
    pub data: bool,
    pub name: String,
    pub doc: String,
    pub fields: Vec<FieldMeta>,
    /// Name of the `validate` function of this type, if any.
    pub validator: Option<String>,
    pub span: Span,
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

/// Attributes of a function: the first extension hooks (a command the editor can list and run).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FnAttrs {
    /// `@menu("Edit/Drop to ground")`: a command for the editor's menu and palette.
    pub menu: Option<String>,
    /// `@shortcut("cmd+shift+g")`
    pub shortcut: Option<String>,
    /// `@test`: run by `gobo test`.
    pub test: bool,
    /// The name of a `test "name" { .. }` block (the function is `test$name`).
    pub test_name: Option<String>,
}

#[derive(Debug)]
pub struct HirFn {
    pub name: String,
    pub params: Vec<HirParam>,
    pub ret: Ty,
    pub locals: Vec<Local>,
    pub body: HExpr,
    pub span: Span,
    /// The span of the declared name (where a quick fix puts `coro`: just before the `fn`).
    pub name_span: Span,
    /// Offset of the `fn` keyword in the source (0: synthesized).
    pub fn_kw: u32,
    pub doc: String,
    pub attrs: FnAttrs,
    /// `validate T(self)`: the struct id `T`.
    pub validate_of: Option<u32>,
    /// A closure body: the index of its closure type in the type table. Its first parameter is
    /// the closure object itself (the captured values).
    pub closure_sig: Option<u32>,
    /// Declared `coro`.
    pub coro: bool,
    /// The function can suspend: declared `coro`, or it waits or calls one that may (inferred,
    /// see [`crate::coro`]). Hooks, systems and ordinary closures must not.
    pub may_yield: bool,
    /// The body of one branch of a `race` or `all`: a closure that is a task of its own.
    pub branch: bool,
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

/// The string operations the VM implements (L4h). Indices are byte offsets of the UTF-8 text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StrFn {
    /// `(s, needle) -> int`: byte index of the first match, or -1.
    Find,
    /// `(s, lo, hi) -> string`: the bytes `lo..hi`, clamped and never splitting a character.
    Slice,
    /// `(s, i) -> int`: the byte at `i`, or -1.
    Byte,
    Trim,
    TrimStart,
    TrimEnd,
    Upper,
    Lower,
    /// `(s) -> bool` / `int` / `float`: whether `s` is a whole int (float) and its value.
    ParseOkInt,
    ParseInt,
    ParseOkFloat,
    ParseFloat,
    /// `(x: float, decimals: int) -> string`.
    Fixed,
    /// `(s, spec: int) -> string`: pad to a width (spec packs fill, alignment, zero flag and width).
    Pad,
    /// `(x: int) -> string` in base 16 (lower, upper), 2 or 8.
    Radix(u8),
}

impl StrFn {
    /// Does the operation leave a string (an rc value) rather than a number?
    pub fn gives_string(self) -> bool {
        !matches!(
            self,
            StrFn::Find
                | StrFn::Byte
                | StrFn::ParseOkInt
                | StrFn::ParseInt
                | StrFn::ParseOkFloat
                | StrFn::ParseFloat
        )
    }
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
    /// `wait(seconds)`: suspend the task for that long.
    Wait,
    /// `wait_frames(n)`: suspend the task for `n` frames.
    WaitFrames,
    /// `yield_frame()`: suspend until the next frame; the value is that frame's `dt`.
    YieldFrame,
}

impl Intrinsic {
    /// The intrinsics that suspend the task (`coro` functions only).
    pub fn suspends(self) -> bool {
        matches!(
            self,
            Intrinsic::Wait | Intrinsic::WaitFrames | Intrinsic::YieldFrame
        )
    }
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
    HField {
        base: Box<HExpr>,
        idx: u16,
        rc: bool,
    },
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
    IfLet {
        local: LocalId,
        scrut: Box<HExpr>,
        then: Box<HExpr>,
        els: Option<Box<HExpr>>,
    },
    /// Text of a number or bool (for string interpolation).
    ToStr(Box<HExpr>),
    /// Vec3 component 0..3.
    Comp(Box<HExpr>, u8),
    Unary(UnOp, Box<HExpr>),
    /// Operand types are `lhs.ty` / `rhs.ty`.
    Binary(BinOp, Box<HExpr>, Box<HExpr>),
    Call(Callee, Vec<HArg>),
    If(Box<HExpr>, Box<HExpr>, Option<Box<HExpr>>),
    /// `while cond { body }`; the optional third part runs after the body and is where
    /// `continue` jumps (the increment of a `for`).
    While(Box<HExpr>, Box<HExpr>, Option<Box<HExpr>>),
    /// `break` and `continue` (type `!`): they leave or restart the innermost loop.
    Break,
    Continue,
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
    /// `xs.truncate(n)` on a place: keep the first `n` elements (`pop`, `remove` and `clear` are built on it).
    ListTrunc(Place, Box<HExpr>),
    /// `s.len()` for a string (bytes).
    StrLen(Box<HExpr>),
    /// One of the VM's string operations (`str__find` and friends, which the prelude's `impl string` builds on).
    StrOp(StrFn, Vec<HExpr>),
    /// `match scrutinee { arms }`. The checker proved the arms exhaustive.
    Match {
        scrut: Box<HExpr>,
        arms: Vec<HArm>,
    },
    /// A payload variant of an enum (a heap object): `(field index, value)` for every field.
    EnumNew {
        en: u32,
        variant: u16,
        fields: Vec<(u16, HExpr)>,
    },
    /// Trap with a code (see [`Fail`]); the expression has type `!`.
    Fail(Fail),
    /// `fail("message")` and the failed branch of `assert`: trap with a message (type `!`).
    Panic(Box<HExpr>),
    /// A closure value: the closure object holds the function id and the captured values.
    Closure {
        fid: FnId,
        /// Words of the object: rc words and prim words (including the function id).
        nrc: u16,
        nprim: u16,
        /// `(rc, index in the rc or prim words, value)` of every capture.
        caps: Vec<(bool, u16, HExpr)>,
    },
    /// Call a closure value.
    CallClosure(Box<HExpr>, Vec<HExpr>),
    /// `race { .. }` / `all { .. }`: each branch is a closure that becomes a child task; the
    /// task suspends until the first (`race`, the others are cancelled) or every (`all`) branch
    /// has finished. Type `()`.
    Concurrent {
        race: bool,
        branches: Vec<HExpr>,
    },
    /// `{ k: v, .. }` (the expression's type is the map type; `{}` for an empty one).
    MapLit(Vec<(HExpr, HExpr)>),
    /// An empty `Set<T>`.
    SetNew,
    /// `m.get(k)`: `V?`.
    MapGet(Box<HExpr>, Box<HExpr>),
    /// `m.contains(k)` for a map or a set.
    MapHas(Box<HExpr>, Box<HExpr>),
    MapLen(Box<HExpr>),
    /// `m.keys()` (also `s.to_list()`): `[K]` in insertion order.
    MapKeys(Box<HExpr>),
    /// `m.values()`: `[V]` in insertion order.
    MapValues(Box<HExpr>),
    /// `m.insert(k, v)` (a map) or `s.insert(x)` (a set: no value) on a place.
    MapInsert(Place, Box<HExpr>, Option<Box<HExpr>>),
    /// `m.remove(k)` on a place: whether the key was there.
    MapRemove(Place, Box<HExpr>),
    /// Placeholder after a reported error.
    Error,
}

/// Why a [`HKind::Fail`] traps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    Unreachable,
    /// `unwrap()` of an `Err`.
    ErrUnwrap,
}

#[derive(Clone, Debug)]
pub struct HArm {
    pub pat: HPat,
    pub guard: Option<HExpr>,
    pub body: HExpr,
}

/// A checked pattern; `ty` is the type of the value it matches.
#[derive(Clone, Debug)]
pub struct HPat {
    pub ty: Ty,
    pub kind: HPatKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum HPatKind {
    Wild,
    /// Binds the matched value to a local.
    Bind(LocalId),
    Int(i64),
    Bool(bool),
    /// Index into [`Hir::strings`].
    Str(u32),
    /// `lo..=hi`
    Range(i64, i64),
    /// An enum variant; `subs` has one pattern per field (wildcards for unmentioned fields).
    Variant {
        en: u32,
        variant: u16,
        subs: Vec<HPat>,
    },
    Some(Box<HPat>),
    None,
    /// A struct or a tuple: one pattern per field.
    Fields {
        sid: u32,
        subs: Vec<HPat>,
    },
    /// Alternatives that bind nothing.
    Or(Vec<HPat>),
}
