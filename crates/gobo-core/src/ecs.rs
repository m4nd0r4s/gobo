//! The ECS vocabulary (L2): `behaviour`, `component`, `event`, `message`, `resource`, `system`
//! and `query<..>`, desugared **before** type checking into the language the checker already
//! has (structs, `impl` methods, functions, host-function declarations), plus an [`EcsInfo`]
//! table the host reads by name.
//!
//! * `behaviour Door requires Transform { export a: T, var b: U, on update(dt: float) { .. } }`
//!   becomes `struct Door { entity: Entity, transform: Transform, a: T, b: U }` and an
//!   `impl Door` whose hooks are methods `on_update(var self, dt: float)`. Inside a hook a bare
//!   `a` means `self.a`; `self.entity.pos` means `self.transform.translation` and needs
//!   `requires Transform`. The host copies the instance (a flat run of slots) in, runs the hook
//!   and copies it back, so a hook costs no host call for its own state or its required
//!   components.
//! * `for (var h, r) in query<mut Health, Regen>(without: Dead) { .. }` becomes one host call
//!   that fills a list of rows (`[$RowN]`, a flat struct per entity), a loop over the list in
//!   which the loop names stand for the row's cells, and one host call that writes the changed
//!   cells back. The whole query costs two host calls, not two per entity.
//! * Everything else (`event`, `message`, `resource`, `component`) is a plain struct with a role.
use crate::ecs_wb as wb;
use crate::hir::Hir;
use gobo_syntax::ast::*;
use gobo_syntax::{Diagnostic, Span};
use std::collections::{HashMap, HashSet};

/// The module of the host functions queries call (`ecs$q::fetch_3`): not a name a script can
/// write, so it cannot clash with user code.
pub const QUERY_MODULE: &str = "ecs$q";

/// The operations of `cmd_*` host functions, in the high bits of their first argument; the low
/// bits are the index of the type in the program's `EcsInfo` (events, messages, components).
pub const OP_TRIGGER: i64 = 1;
pub const OP_SEND: i64 = 2;
pub const OP_INSERT: i64 = 3;
pub const OP_REMOVE: i64 = 4;
/// `set_res(R { .. })`
pub const OP_SET_RES: i64 = 5;
/// `spawn(.., Ship)` / `insert(e, Ship)`: attach a behaviour with its default exports (after the stage).
/// `spawn(Ship { speed: 12.0 })` carries the literal as the payload: the words of the hidden struct
/// [`init_struct_name`] (the plain `export` fields of the behaviour, in order), which the host lays
/// over the defaults.
pub const OP_ATTACH: i64 = 6;
/// `remove_res<R>()`: the resource is gone until `insert_res` puts it back.
pub const OP_REMOVE_RES: i64 = 7;
pub const OP_SHIFT: u32 = 20;

/// `removed<C>()` calls the fetch function with `REMOVED_BASE + id`, to tell it from a query.
pub const REMOVED_BASE: i64 = 1 << 20;
/// `e.get<C>()`, `e.has<C>()` and `res<R>()` call the fetch function with one of these bases plus
/// the index of the component (or resource) in the program's `EcsInfo`.
pub const GET_BASE: i64 = 2 << 20;
pub const HAS_BASE: i64 = 3 << 20;
pub const RES_BASE: i64 = 4 << 20;
/// `spawn(..)` calls the fetch function with this: it returns the new entity.
pub const SPAWN_BASE: i64 = 5 << 20;

/// Attributes the pass consumes (the checker never sees them).
const ROLE_ATTRS: [&str; 5] = ["component", "event", "message", "resource", "module"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HookKind {
    Start,
    Update,
    FixedUpdate,
    LateUpdate,
    Enable,
    Disable,
    Destroy,
    Event,
    Message,
    Change,
    Reload,
    Edit,
}

impl HookKind {
    pub fn name(self) -> &'static str {
        match self {
            HookKind::Start => "start",
            HookKind::Update => "update",
            HookKind::FixedUpdate => "fixed_update",
            HookKind::LateUpdate => "late_update",
            HookKind::Enable => "enable",
            HookKind::Disable => "disable",
            HookKind::Destroy => "destroy",
            HookKind::Event => "event",
            HookKind::Message => "message",
            HookKind::Change => "change",
            HookKind::Reload => "reload",
            HookKind::Edit => "edit",
        }
    }
    fn from_name(n: &str) -> Option<HookKind> {
        Some(match n {
            "start" => HookKind::Start,
            "update" => HookKind::Update,
            "fixed_update" => HookKind::FixedUpdate,
            "late_update" => HookKind::LateUpdate,
            "enable" => HookKind::Enable,
            "disable" => HookKind::Disable,
            "destroy" | "despawn" => HookKind::Destroy,
            "event" => HookKind::Event,
            "message" => HookKind::Message,
            "change" => HookKind::Change,
            "reload" => HookKind::Reload,
            "edit" => HookKind::Edit,
            _ => return None,
        })
    }
}

/// One hook of a behaviour: which one, the compiled function that implements it, and the type
/// it is about (the event, message or component) where it has one.
#[derive(Clone, Debug, PartialEq)]
pub struct HookInfo {
    pub kind: HookKind,
    /// The function in the program (`Door::on_update`).
    pub func: String,
    /// `@editor on update(..)`: also runs in the Edit World.
    pub editor: bool,
    /// The event, message or component type of `on event(e: E)`, `on message(m: M)` and
    /// `on change(c: C, of: field)`.
    pub ty: Option<String>,
    /// `of: field` of `on change`: the `Entity` field whose component is watched.
    pub of: Option<String>,
}

/// What a reload does with a live task of a coroutine (`@reload(restart | finish | abort)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReloadPolicy {
    /// At the next safe point discard the frames and start the new function again (the
    /// behaviour's fields are kept, locals are lost). The default of `coro run()`.
    Restart,
    /// Run to completion on the code the task started with. The default of every other coroutine.
    Finish,
    /// Cancel the task.
    Abort,
}

impl ReloadPolicy {
    pub fn name(self) -> &'static str {
        match self {
            ReloadPolicy::Restart => "restart",
            ReloadPolicy::Finish => "finish",
            ReloadPolicy::Abort => "abort",
        }
    }
}

/// A `coro` method of a behaviour.
#[derive(Clone, Debug, PartialEq)]
pub struct CoroInfo {
    pub name: String,
    /// The function in the program (`Guard::run`).
    pub func: String,
    /// `coro run()`: started by the runtime after `on start` and owned by the behaviour.
    pub auto_start: bool,
    pub reload: ReloadPolicy,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BehaviourInfo {
    pub name: String,
    /// `requires A, B`, in order; each is a typed field of the instance, named by
    /// [`snake_case`].
    pub requires: Vec<String>,
    pub hooks: Vec<HookInfo>,
    /// The `coro` methods.
    pub coros: Vec<CoroInfo>,
    /// `@before(Other)` / `@after(Other)`: the order of this type's hooks among the others.
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub doc: String,
    pub span: Span,
}

/// A `component`, `event`, `message` or `resource` (or one a host declared in its interface).
#[derive(Clone, Debug, PartialEq)]
pub struct TypeInfo {
    pub name: String,
    /// Declared by the host's interface (`@component struct Health { .. }`), not by a script.
    pub host: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SystemInfo {
    pub name: String,
    pub schedule: String,
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// The system takes `dt: float`.
    pub dt: bool,
    pub queries: Vec<usize>,
    pub removed: Vec<usize>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QItemKind {
    Entity,
    Component(String),
    /// `Option<C>`: the row holds `C?`.
    Optional(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct QItem {
    pub kind: QItemKind,
    pub mutable: bool,
}

/// A query of a script system. The row is the flat struct `row` with one field `f0`, `f1`, ..
/// per item, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct QueryInfo {
    pub id: usize,
    pub system: String,
    pub items: Vec<QItem>,
    /// `(filter, component names)`: `with`, `without`, `changed`, `added`, `any_of`.
    pub filters: Vec<(String, Vec<String>)>,
    pub row: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemovedInfo {
    pub id: usize,
    pub system: String,
    pub component: String,
    pub span: Span,
}

/// Everything the host needs to know about the ECS side of a program, by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EcsInfo {
    pub behaviours: Vec<BehaviourInfo>,
    pub components: Vec<TypeInfo>,
    pub events: Vec<TypeInfo>,
    pub messages: Vec<TypeInfo>,
    pub resources: Vec<TypeInfo>,
    pub systems: Vec<SystemInfo>,
    pub queries: Vec<QueryInfo>,
    pub removed: Vec<RemovedInfo>,
    /// The fields of behaviours whose type is reference counted (`string`, lists, maps,
    /// options of those, `Curve`, `Gradient`): they are not part of the flat instance, the host
    /// keeps a value per instance and scripts reach it through `ecs$q::rc_get_*`/`rc_set_*`,
    /// whose first argument is the index in this list.
    pub rc_slots: Vec<RcSlot>,
    /// The `@state enum`s (slot = index): see [`crate::state`].
    pub states: Vec<crate::state::StateInfo>,
}

/// One reference-counted field of a behaviour.
#[derive(Clone, Debug, PartialEq)]
pub struct RcSlot {
    pub behaviour: String,
    pub field: String,
}

/// The hidden struct that declares a behaviour's reference-counted fields (for defaults,
/// attributes and the type table): `Guard$rc`.
pub fn rc_struct_name(behaviour: &str) -> String {
    format!("{behaviour}$rc")
}

/// The hidden struct of a behaviour's plain (flat) `export` fields, in declaration order, with
/// their defaults: the type of the literal `Ship { speed: 12.0 }` carried by `spawn`/`insert`.
pub fn init_struct_name(behaviour: &str) -> String {
    format!("{behaviour}$init")
}

/// Does this written type need a heap object (so it cannot live in the flat instance)?
fn is_rc_type(t: &TypeExpr) -> bool {
    match &t.kind {
        TypeKind::Named(n) => matches!(n.as_str(), "string" | "Curve" | "Gradient"),
        TypeKind::List(_) => true,
        TypeKind::Generic(n, _) => matches!(n.as_str(), "Map" | "Set"),
        TypeKind::Option(inner) => is_rc_type(inner),
        _ => false,
    }
}

impl crate::lowering::HostInfo for EcsInfo {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn run_to_completion(&self, func: &str) -> Option<String> {
        // the hooks of the behaviours run to completion in one VM entry, and so do the systems
        if self
            .behaviours
            .iter()
            .any(|b| b.hooks.iter().any(|h| h.func == func))
        {
            let hook = func.rsplit("::").next().unwrap_or(func);
            let hook = hook.split('$').next().unwrap_or(hook);
            return Some(format!("`{}`", hook.replacen("on_", "on ", 1)));
        }
        self.systems
            .iter()
            .any(|s| s.name == func)
            .then(|| format!("the system `{func}`"))
    }
    fn type_role(&self, name: &str) -> &'static str {
        if self.behaviour(name).is_some() {
            "behaviour"
        } else if self.components.iter().any(|t| t.name == name) {
            "component"
        } else if self.events.iter().any(|t| t.name == name) {
            "event"
        } else if self.messages.iter().any(|t| t.name == name) {
            "message"
        } else if self.resources.iter().any(|t| t.name == name) {
            "resource"
        } else {
            ""
        }
    }
    fn hidden_struct(&self, name: &str) -> bool {
        name.ends_with("$rc") || name.ends_with("$init")
    }
}

/// The ECS vocabulary as the core's [`crate::lowering::Lowering`].
/// What registering a query gives the code that uses it.
struct QuerySetup {
    id: usize,
    items: Vec<QItem>,
    any_mut: bool,
}

pub struct EcsLowering;

impl crate::lowering::Lowering for EcsLowering {
    fn lower(&self, module: Module, skip: usize) -> crate::lowering::Lowered {
        let d = desugar(module, skip);
        crate::lowering::Lowered {
            module: d.module,
            info: Box::new(d.info),
            diags: d.diags,
            host_items: d.host_items,
        }
    }
    fn validate(&self, hir: &Hir, info: &dyn crate::lowering::HostInfo) -> Vec<Diagnostic> {
        match info.as_any().downcast_ref::<EcsInfo>() {
            Some(e) => validate(hir, e),
            None => Vec::new(),
        }
    }
}

impl EcsInfo {
    /// The typed table of a lowering's [`crate::lowering::HostInfo`] (empty for another provider):
    /// what `Hir::ecs` and `Program::ecs` hold for `bevy_gobo` and the language server.
    pub fn from_host(info: &dyn crate::lowering::HostInfo) -> EcsInfo {
        info.as_any()
            .downcast_ref::<EcsInfo>()
            .cloned()
            .unwrap_or_default()
    }
    pub fn behaviour(&self, name: &str) -> Option<&BehaviourInfo> {
        self.behaviours.iter().find(|b| b.name == name)
    }
    pub fn is_empty(&self) -> bool {
        self.behaviours.is_empty()
            && self.components.is_empty()
            && self.events.is_empty()
            && self.messages.is_empty()
            && self.resources.is_empty()
            && self.systems.is_empty()
    }
}

/// `PlayerInput` -> `player_input`: the name of the field a required component gets. One of another file
/// (`body::Pose`, as the linker names it) gets its own name too: `pose`.
pub fn snake_case(s: &str) -> String {
    let s = s.rsplit("::").next().unwrap_or(s);
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

// ---- small AST constructors ---------------------------------------------------------------

fn ident(name: &str, span: Span) -> Ident {
    Ident {
        name: name.to_string(),
        span,
    }
}
fn path(name: &str, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Path(name.to_string()),
        span,
    }
}
fn int(v: i64, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Int(v),
        span,
    }
}
fn field(base: Expr, name: &str, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Field(Box::new(base), ident(name, span)),
        span,
    }
}
fn named(name: &str, span: Span) -> TypeExpr {
    TypeExpr {
        kind: TypeKind::Named(name.to_string()),
        span,
    }
}
fn list_of(t: TypeExpr) -> TypeExpr {
    let span = t.span;
    TypeExpr {
        kind: TypeKind::List(Box::new(t)),
        span,
    }
}
fn param(name: &str, ty: TypeExpr, span: Span) -> Param {
    Param {
        var: false,
        name: ident(name, span),
        ty,
    }
}
fn empty_block(span: Span) -> Block {
    Block {
        stmts: vec![],
        tail: None,
        span,
    }
}
fn host_fn(name: &str, params: Vec<Param>, ret: Option<TypeExpr>, span: Span) -> Item {
    Item::Fn(FnDecl {
        name: ident(name, span),
        generics: vec![],
        has_body: false,
        params,
        ret,
        body: empty_block(span),
        span,
        attrs: vec![],
        doc: String::new(),
        coro: false,
        fn_kw: 0,
    })
}

fn type_name(t: &TypeExpr) -> Option<&str> {
    match &t.kind {
        TypeKind::Named(n) => Some(n),
        _ => None,
    }
}

fn attr_path_args(a: &Attr) -> Vec<String> {
    a.args
        .iter()
        .filter_map(|e| match &e.kind {
            ExprKind::Path(p) => Some(p.clone()),
            _ => None,
        })
        .collect()
}

// ---- name substitution with scopes ----------------------------------------------------------

/// Replaces free occurrences of names by expressions, honouring the scopes the language has
/// (parameters, `let`, loop variables, pattern bindings, closure parameters).
struct Subst {
    map: HashMap<String, Expr>,
    scopes: Vec<HashSet<String>>,
    /// `Some(requires_transform)` inside a behaviour: `self.entity.pos` is rewritten.
    entity_props: Option<bool>,
    /// Where and what to insert to add `requires Transform` to the behaviour (the fix-it).
    requires_fix: Option<(Span, String)>,
    errors: Vec<Diagnostic>,
    /// The behaviour's methods (those with a `self`, and every `coro`): a bare call `chase(p)`
    /// inside the behaviour means `self.chase(p)`.
    methods: HashSet<String>,
    /// The reference-counted fields of the behaviour and their slot ids: a read is a host call, a
    /// write is a read-modify-write of the host's value.
    rc: HashMap<String, usize>,
    /// The behaviour's name (for the host functions' names).
    owner: String,
    n_tmp: u32,
}

/// Is this a chain of adapters (`.filter(..).skip(n)`) on a `mut` query?
fn mut_query_chain(e: &Expr) -> bool {
    let mut cur = e;
    let mut adapters = 0;
    loop {
        match &cur.kind {
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Field(b, _) => {
                    adapters += 1;
                    cur = b;
                }
                _ => return false,
            },
            ExprKind::Query(q) => return adapters > 0 && q.items.iter().any(|i| i.mutable),
            _ => return false,
        }
    }
}

fn pat_names(p: &Pat, out: &mut HashSet<String>) {
    match &p.kind {
        PatKind::Bind(n) => {
            out.insert(n.clone());
        }
        PatKind::Variant(_, ps) | PatKind::Tuple(ps) | PatKind::Or(ps) => {
            for q in ps {
                pat_names(q, out);
            }
        }
        PatKind::Struct { fields, .. } => {
            for (n, q) in fields {
                match q {
                    Some(q) => pat_names(q, out),
                    None => {
                        out.insert(n.name.clone());
                    }
                }
            }
        }
        _ => {}
    }
}

impl Subst {
    /// The slot of the reference-counted field at the root of a place (`names`, `self.names`,
    /// `names[i]`, `self.pose.x`): `(field name, slot id)`.
    fn rc_root_of(&self, e: &Expr) -> Option<(String, usize)> {
        match &e.kind {
            ExprKind::Path(n) if !n.contains("::") && !self.bound(n) => {
                self.rc.get(n).map(|id| (n.clone(), *id))
            }
            ExprKind::Field(b, n) if matches!(&b.kind, ExprKind::Path(p) if p == "self") => {
                self.rc.get(&n.name).map(|id| (n.name.clone(), *id))
            }
            ExprKind::Field(b, _) | ExprKind::Index(b, _) => self.rc_root_of(b),
            _ => None,
        }
    }

    /// Is `e` exactly the field (`names` or `self.names`), nothing selected from it?
    fn is_rc_root(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Path(n) => !n.contains("::") && !self.bound(n) && self.rc.contains_key(n),
            ExprKind::Field(b, n) => {
                matches!(&b.kind, ExprKind::Path(p) if p == "self") && self.rc.contains_key(&n.name)
            }
            _ => false,
        }
    }

    /// `ecs$q::rc_get_B_f(id, self.entity)` or `rc_set_B_f(id, self.entity, v)`.
    fn rc_call(
        &self,
        op: &str,
        field_name: &str,
        id: usize,
        value: Option<Expr>,
        span: Span,
    ) -> Expr {
        let mut args = vec![
            Arg {
                var: false,
                expr: int(id as i64, span),
            },
            Arg {
                var: false,
                expr: field(path("self", span), "entity", span),
            },
        ];
        if let Some(v) = value {
            args.push(Arg {
                var: false,
                expr: v,
            });
        }
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(path(
                    &format!("{QUERY_MODULE}::rc_{op}_{}_{field_name}", self.owner),
                    span,
                )),
                args,
            },
            span,
        }
    }

    /// Writes to a reference-counted field: `names = x` is a host call; anything that changes
    /// part of the value (`names[i] = x`, `names.push(x)`, `label += "!"`) reads the value into a
    /// temporary, changes that and stores it back. Returns whether `e` was one of these.
    fn rc_write(&mut self, e: &mut Expr) -> bool {
        let span = e.span;
        fn replace_root(e: &mut Expr, tmp: &str) {
            let span = e.span;
            match &mut e.kind {
                ExprKind::Path(_) => *e = path(tmp, span),
                ExprKind::Field(b, _) if matches!(&b.kind, ExprKind::Path(p) if p == "self") => {
                    *e = path(tmp, span)
                }
                ExprKind::Field(b, _) | ExprKind::Index(b, _) => replace_root(b, tmp),
                _ => {}
            }
        }
        let (field_name, id, mutator) = match &e.kind {
            ExprKind::Assign { lhs, .. } => match self.rc_root_of(lhs) {
                Some((f, id)) => (f, id, false),
                None => return false,
            },
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Field(recv, m)
                    if matches!(m.name.as_str(), "push" | "insert" | "remove") =>
                {
                    match self.rc_root_of(recv) {
                        Some((f, id)) => (f, id, true),
                        None => return false,
                    }
                }
                _ => return false,
            },
            _ => return false,
        };
        // `names = x`: one host call
        if let ExprKind::Assign { op: None, lhs, rhs } = &e.kind
            && self.is_rc_root(lhs)
        {
            let rhs = (**rhs).clone();
            *e = self.rc_call("set", &field_name, id, Some(rhs), span);
            self.expr(e);
            return true;
        }
        self.n_tmp += 1;
        let (t, r) = (format!("$rc{}", self.n_tmp), format!("$rr{}", self.n_tmp));
        let get = self.rc_call("get", &field_name, id, None, span);
        let set = |this: &Self| this.rc_call("set", &field_name, id, Some(path(&t, span)), span);
        let mut stmts = vec![Stmt::Let(LetStmt {
            mutable: true,
            name: ident(&t, span),
            ty: None,
            init: get,
            span,
        })];
        let mut tail = None;
        let mut change = std::mem::replace(&mut e.kind, ExprKind::Error);
        match &mut change {
            ExprKind::Assign { lhs, .. } => replace_root(lhs, &t),
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Field(recv, _) = &mut callee.kind {
                    replace_root(recv, &t)
                }
            }
            _ => {}
        }
        let change = Expr { kind: change, span };
        let yields = mutator
            && matches!(&change.kind, ExprKind::Call { callee, .. }
                if matches!(&callee.kind, ExprKind::Field(_, m) if m.name != "push"));
        if yields {
            stmts.push(Stmt::Let(LetStmt {
                mutable: false,
                name: ident(&r, span),
                ty: None,
                init: change,
                span,
            }));
            tail = Some(Box::new(path(&r, span)));
        } else {
            stmts.push(Stmt::Expr(change));
        }
        stmts.push(Stmt::Expr(set(self)));
        let mut blk = Block { stmts, tail, span };
        self.block(&mut blk);
        *e = Expr {
            kind: ExprKind::Block(blk),
            span,
        };
        true
    }

    fn bound(&self, n: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(n))
    }
    fn push(&mut self, names: impl IntoIterator<Item = String>) {
        self.scopes.push(names.into_iter().collect());
    }
    fn block(&mut self, b: &mut Block) {
        self.scopes.push(HashSet::new());
        for s in &mut b.stmts {
            match s {
                Stmt::Let(l) => {
                    self.expr(&mut l.init);
                    if let Some(top) = self.scopes.last_mut() {
                        top.insert(l.name.name.clone());
                    }
                }
                Stmt::Expr(e) => self.expr(e),
            }
        }
        if let Some(t) = &mut b.tail {
            self.expr(t);
        }
        self.scopes.pop();
    }

    fn expr(&mut self, e: &mut Expr) {
        let span = e.span;
        if !self.rc.is_empty() {
            if self.rc_write(e) {
                return;
            }
            // a read of a reference-counted field is a host call
            let read = match &e.kind {
                ExprKind::Path(n) if self.is_rc_root(e) => Some(n.clone()),
                ExprKind::Field(_, n) if self.is_rc_root(e) => Some(n.name.clone()),
                _ => None,
            };
            if let Some(name) = read {
                let id = self.rc[&name];
                *e = self.rc_call("get", &name, id, None, span);
                return;
            }
        }
        match &mut e.kind {
            ExprKind::Path(n) => {
                if !n.contains("::")
                    && !self.bound(n)
                    && let Some(r) = self.map.get(n.as_str())
                {
                    let mut r = r.clone();
                    set_span(&mut r, span);
                    *e = r;
                }
            }
            ExprKind::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Unary(_, a) | ExprKind::Cast(a, _) | ExprKind::Try(a) => self.expr(a),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Assign { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                // a function name is never a field; a method of the behaviour is called on `self`
                match &callee.kind {
                    ExprKind::Path(n)
                        if !n.contains("::") && !self.bound(n) && self.methods.contains(n) =>
                    {
                        let (n, cspan) = (n.clone(), callee.span);
                        **callee = field(path("self", cspan), &n, cspan);
                    }
                    ExprKind::Path(_) => {}
                    _ => self.expr(callee),
                }
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            ExprKind::Field(b, _) => {
                self.expr(b);
                self.entity_prop(e);
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::IfLet {
                pat,
                scrut,
                then,
                els,
            } => {
                self.expr(scrut);
                let mut names = HashSet::new();
                pat_names(pat, &mut names);
                self.scopes.push(names);
                self.block(then);
                self.scopes.pop();
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::For {
                var,
                var2,
                vars,
                iter,
                body,
            } => {
                self.expr(iter);
                let mut names: Vec<String> = vec![var.name.clone()];
                names.extend(var2.iter().map(|v| v.name.clone()));
                names.extend(vars.iter().map(|(v, _)| v.name.clone()));
                self.push(names);
                self.block(body);
                self.scopes.pop();
            }
            ExprKind::Loop(b) => self.block(b),
            ExprKind::Return(Some(x)) => self.expr(x),
            ExprKind::Block(b) => self.block(b),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.expr(v);
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => {
                for x in xs {
                    self.expr(x);
                }
            }
            ExprKind::MapLit(kv) => {
                for (k, v) in kv {
                    self.expr(k);
                    self.expr(v);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for arm in arms {
                    let mut names = HashSet::new();
                    pat_names(&arm.pat, &mut names);
                    self.scopes.push(names);
                    if let Some(g) = &mut arm.guard {
                        self.expr(g);
                    }
                    self.expr(&mut arm.body);
                    self.scopes.pop();
                }
            }
            ExprKind::Closure { params, body, .. } => {
                self.push(params.iter().map(|p| p.name.name.clone()));
                self.expr(body);
                self.scopes.pop();
            }
            ExprKind::MustDiverge(x) => self.expr(x),
            ExprKind::Concurrent { body, .. } => self.block(body),
            ExprKind::Access { base, .. } => {
                if let Some(b) = base {
                    self.expr(b);
                }
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Unit
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Return(None)
            | ExprKind::Query(_)
            | ExprKind::Removed(_)
            | ExprKind::Error => {}
        }
    }

    /// `self.entity.pos` -> `self.transform.translation` (needs `requires Transform`).
    fn entity_prop(&mut self, e: &mut Expr) {
        let Some(has_transform) = self.entity_props else {
            return;
        };
        let span = e.span;
        let ExprKind::Field(base, prop) = &e.kind else {
            return;
        };
        let ExprKind::Field(inner, mid) = &base.kind else {
            return;
        };
        if mid.name != "entity" || !matches!(&inner.kind, ExprKind::Path(p) if p == "self") {
            return;
        }
        let target = match prop.name.as_str() {
            "pos" => "translation",
            "rotation" => "rotation",
            "scale" => "scale",
            _ => return,
        };
        if !has_transform {
            self.errors.push(
                Diagnostic::error(
                    "E0221",
                    format!(
                        "`self.entity.{}` needs the entity's `Transform`: this behaviour does not require it",
                        prop.name
                    ),
                    span,
                )
                .with_help("add `requires: [Transform]` to the `@behaviour` attribute, then use `self.transform` or `self.entity.pos`"),
            );
            if let Some((at, text)) = self.requires_fix.clone()
                && let Some(d) = self.errors.last_mut()
            {
                d.fixes.push(crate::Fix {
                    title: "Add `Transform` to `requires`".to_string(),
                    edits: vec![(Span::new(at.end, at.end), text)],
                });
            }
            return;
        }
        let tr = field(path("self", span), "transform", span);
        *e = field(tr, target, span);
    }
}

fn set_span(e: &mut Expr, span: Span) {
    e.span = span;
    match &mut e.kind {
        ExprKind::Field(b, f) => {
            f.span = span;
            set_span(b, span);
        }
        ExprKind::Index(a, b) => {
            set_span(a, span);
            set_span(b, span);
        }
        _ => {}
    }
}

// ---- the pass ---------------------------------------------------------------------------------

struct Pass {
    info: EcsInfo,
    diags: Vec<Diagnostic>,
    /// Names of components, events and messages (script-declared and host-declared).
    components: HashSet<String>,
    events: HashSet<String>,
    messages: HashSet<String>,
    /// Every type the program declares (structs, enums, components, ..), prelude and host included.
    types: HashSet<String>,
    /// Items synthesized for the host interface (module marker, fetch/commit/removed).
    host_items: Vec<Item>,
    extra_structs: Vec<Item>,
    cur_system: String,
    cur_queries: Vec<usize>,
    cur_removed: Vec<usize>,
    /// Queries and `removed<..>()` are only valid inside a `system`.
    in_system: bool,
    /// The `cmd_*` host functions already declared.
    cmds: HashSet<String>,
    n_access: u32,
    /// Names of the script's behaviours in declaration order (the index `OP_ATTACH` carries).
    behaviours: Vec<String>,
    /// Names of the program's own functions: `spawn`, `send`, ... are commands unless one shadows them.
    user_fns: HashSet<String>,
    /// The operations used with a value that is not a literal (`set_res(g)`): each gets a method
    /// `$set_res`, `$send`, `$insert` or `$trigger` on every type that can take it.
    dyn_ops: Vec<i64>,
    n_spawn: u32,
    /// Components with no fields (markers): `get<C>()` cannot carry a row of zero words, so it tests `has`.
    markers: HashSet<String>,
    /// Functions that may suspend (`coro`s of the program), for the write-back rule.
    coro_fns: HashSet<String>,
    n_wb: u32,
    /// Behaviours that have an init struct (a literal can set exports), with the field names.
    inits: HashMap<String, Vec<String>>,
}

/// The result of [`desugar`].
pub struct Desugared {
    pub module: Module,
    pub info: EcsInfo,
    pub diags: Vec<Diagnostic>,
    /// Host-function declarations the pass added at the end of the module: they belong with
    /// the interface items.
    pub host_items: usize,
}

/// Rewrite the ECS items of `module` (every item after `skip`, the prelude) into plain ones.
pub fn desugar(module: Module, skip: usize) -> Desugared {
    let mut p = Pass {
        info: EcsInfo::default(),
        diags: Vec::new(),
        components: HashSet::new(),
        events: HashSet::new(),
        messages: HashSet::new(),
        types: HashSet::new(),
        host_items: Vec::new(),
        extra_structs: Vec::new(),
        cur_system: String::new(),
        cur_queries: Vec::new(),
        cur_removed: Vec::new(),
        in_system: false,
        cmds: HashSet::new(),
        n_access: 0,
        behaviours: Vec::new(),
        user_fns: HashSet::new(),
        dyn_ops: Vec::new(),
        n_spawn: 0,
        markers: HashSet::new(),
        coro_fns: HashSet::new(),
        n_wb: 0,
        inits: HashMap::new(),
    };
    p.diags.extend(crate::ecs_bare::diagnostics(&module, skip));
    p.info.states = crate::state::collect(&module, skip);
    for it in &module.items {
        match it {
            Item::Struct(d) => {
                p.types.insert(d.name.name.clone());
            }
            Item::Ecs(d) => {
                p.types.insert(d.decl.name.name.clone());
            }
            Item::Enum(d) => {
                p.types.insert(d.name.name.clone());
            }
            Item::Behaviour(d) => {
                p.types.insert(d.name.name.clone());
            }
            _ => {}
        }
    }
    for it in module.items.iter().skip(skip) {
        match it {
            Item::Behaviour(d) => {
                p.behaviours.push(d.name.name.clone());
                let flat: Vec<String> = d
                    .fields
                    .iter()
                    .filter(|f| f.export && !is_rc_type(&f.ty))
                    .map(|f| f.name.name.clone())
                    .collect();
                if !flat.is_empty() {
                    p.inits.insert(d.name.name.clone(), flat);
                }
            }
            Item::Fn(f) => {
                p.user_fns.insert(f.name.name.clone());
                if f.coro {
                    p.coro_fns.insert(f.name.name.clone());
                }
            }
            Item::System(f) => {
                p.user_fns.insert(f.name.name.clone());
            }
            _ => {}
        }
    }
    // 1. the names of the ECS types
    for it in module.items.iter().skip(skip) {
        match it {
            Item::Ecs(d) => {
                let ti = TypeInfo {
                    name: d.decl.name.name.clone(),
                    host: false,
                    span: d.decl.name.span,
                };
                match d.kind {
                    EcsKind::Component => {
                        if d.decl.fields.is_empty() {
                            p.markers.insert(ti.name.clone());
                        }
                        p.components.insert(ti.name.clone());
                        p.info.components.push(ti);
                    }
                    EcsKind::Event => {
                        p.events.insert(ti.name.clone());
                        p.info.events.push(ti);
                    }
                    EcsKind::Message => {
                        p.messages.insert(ti.name.clone());
                        p.info.messages.push(ti);
                    }
                    EcsKind::Resource => p.info.resources.push(ti),
                }
            }
            Item::Struct(s) => {
                // host types: `@component struct Transform { .. }` in the interface
                for a in &s.attrs {
                    let ti = TypeInfo {
                        name: s.name.name.clone(),
                        host: true,
                        span: s.name.span,
                    };
                    match a.name.name.as_str() {
                        "component" => {
                            if s.fields.is_empty() {
                                p.markers.insert(ti.name.clone());
                            }
                            p.components.insert(ti.name.clone());
                            p.info.components.push(ti);
                        }
                        "event" => {
                            p.events.insert(ti.name.clone());
                            p.info.events.push(ti);
                        }
                        "message" => {
                            p.messages.insert(ti.name.clone());
                            p.info.messages.push(ti);
                        }
                        "resource" => p.info.resources.push(ti),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // 2. the items
    let mut out: Vec<Item> = Vec::with_capacity(module.items.len());
    for (i, it) in module.items.into_iter().enumerate() {
        if i < skip {
            out.push(it);
            continue;
        }
        match it {
            Item::Ecs(d) => {
                let mut decl = d.decl;
                decl.attrs.retain(|a| a.name.name != "module");
                // components and resources are stored in scenes: their fields are exports
                if matches!(d.kind, EcsKind::Component | EcsKind::Resource) {
                    decl.data = true;
                    for f in &mut decl.fields {
                        f.export = true;
                    }
                }
                out.push(Item::Struct(decl));
            }
            Item::Struct(mut st) => {
                st.attrs
                    .retain(|a| !ROLE_ATTRS.contains(&a.name.name.as_str()));
                out.push(Item::Struct(st));
            }
            Item::Behaviour(b) => p.behaviour(b, &mut out),
            Item::System(f) => out.push(Item::Fn(p.system(f))),
            // a plain function may read the world too (`e.get<C>()`, `res<R>()`): these are host
            // calls like a behaviour's, and the debugger's watch and REPL are such functions
            Item::Fn(mut f) if f.has_body => {
                p.in_system = false;
                p.cur_system.clear();
                let mut body = std::mem::replace(&mut f.body, empty_block(f.span));
                if f.ret.is_none() {
                    p.discard_spawn_tail(&mut body);
                }
                p.rewrite_block(&mut body);
                f.body = body;
                out.push(Item::Fn(f));
            }
            other => out.push(other),
        }
    }
    p.dynamic_impls(&mut out);
    let n_host = p.host_items.len();
    out.append(&mut p.extra_structs);
    let mut module = Module { items: out };
    module.items.append(&mut p.host_items);
    Desugared {
        module,
        info: p.info,
        diags: p.diags,
        host_items: n_host,
    }
}

impl Pass {
    /// `name` is not a component (or resource) where one is needed. When no type of that name is
    /// declared anywhere, say so (with a spelling suggestion; the project linker adds "declared in
    /// `bullets`: add `use bullets::Bullet`"); otherwise `fallback` explains the role.
    fn not_a_component(&mut self, name: &str, span: Span, fallback: &str, help: &str) {
        const BUILTIN: &[&str] = &[
            "int", "float", "bool", "string", "Vec3", "Entity", "Option", "Set", "Map",
        ];
        if !name.is_empty() && !self.types.contains(name) && !BUILTIN.contains(&name) {
            let mut d = Diagnostic::error(
                "E0122",
                format!("cannot find type `{name}` in this scope"),
                span,
            );
            let cands = self.components.iter().map(String::as_str);
            if let Some(s) = crate::check::suggest_name(name, cands) {
                d = d.with_help(format!("a component with a similar name exists: `{s}`"));
                d = d.with_rename_fix(&s);
            } else if !help.is_empty() {
                d = d.with_help(help.to_string());
            }
            self.diags.push(d);
        } else {
            self.err("E0222", fallback, span, help);
        }
    }

    fn err(&mut self, code: &'static str, msg: impl Into<String>, span: Span, help: &str) {
        let d = Diagnostic::error(code, msg, span);
        self.diags.push(if help.is_empty() {
            d
        } else {
            d.with_help(help)
        });
    }

    /// A `spawn(..)` that ends a block whose value is not used (a function without a return type,
    /// a loop body, an `if` without `else`) is a statement: its `Entity` is discarded without `;`.
    fn discard_spawn_tail(&self, b: &mut Block) {
        let is_spawn = matches!(
            b.tail.as_deref(),
            Some(Expr { kind: ExprKind::Call { callee, .. }, .. })
                if matches!(&callee.kind, ExprKind::Path(f) if f == "spawn" || f == "ecs::spawn")
                    && !self.user_fns.contains("spawn")
        );
        if is_spawn && let Some(t) = b.tail.take() {
            b.stmts.push(Stmt::Expr(*t));
        }
    }

    /// `var g = res<mut G>()`: the copy is written back after each statement that changes it.
    fn writebacks(&mut self, b: &mut Block) {
        let mut i = 0;
        while i < b.stmts.len() {
            let found = match &b.stmts[i] {
                Stmt::Let(l) => match &l.init.kind {
                    ExprKind::Access {
                        op: AccessOp::Res,
                        ty,
                        mutable,
                        ..
                    } => Some((
                        l.name.name.clone(),
                        l.mutable,
                        *mutable,
                        type_name(ty).unwrap_or("").to_string(),
                        l.span,
                    )),
                    _ => None,
                },
                _ => None,
            };
            i += 1;
            let Some((name, is_var, is_mut, ty, span)) = found else {
                continue;
            };
            if !is_mut {
                if is_var {
                    self.err(
                        "E0264",
                        format!("`{name}` is a read-only copy of `{ty}`: changing it changes nothing"),
                        span,
                        &format!("write `var {name} = res<mut {ty}>()` to change the resource, or `let {name} = res<{ty}>()` to read it"),
                    );
                }
                continue;
            }
            if !is_var {
                self.err(
                    "E0264",
                    format!("`res<mut {ty}>()` is bound with `var`"),
                    span,
                    &format!("write `var {name} = res<mut {ty}>()`"),
                );
                continue;
            }
            let rest = b.stmts.split_off(i);
            let mut tmp = Block {
                stmts: rest,
                tail: b.tail.take(),
                span: b.span,
            };
            let coros = &self.coro_fns;
            let waits = |n: &str| {
                coros.contains(n)
                    || crate::hostmod::module("time").is_some_and(|m| m.function(n).is_some())
            };
            if let Some(sp) = wb::first_suspension(&tmp.stmts, &tmp.tail, &waits) {
                self.err(
                    "E0263",
                    format!("`{name}` (`res<mut {ty}>()`) is held across a suspension"),
                    sp,
                    "the copy would be stale when the coroutine resumes: end its scope before the wait, or read the resource again after it",
                );
            }
            let nm = name.clone();
            wb::instrument_block(&mut tmp, &name, &move |sp| Expr {
                kind: ExprKind::Call {
                    callee: Box::new(path("insert_res", sp)),
                    args: vec![Arg {
                        var: false,
                        expr: path(&nm, sp),
                    }],
                },
                span: sp,
            });
            b.stmts.extend(tmp.stmts);
            b.tail = tmp.tail;
        }
    }

    /// `if let Some(t) = e.get<mut C>() { .. }` (and the `match` of a `let .. else`): `t` is a copy
    /// that is written back to `e` after each statement that changes it.
    fn get_mut_binding(&mut self, e: &mut Expr) {
        let is_get_mut = |s: &Expr| {
            matches!(
                &s.kind,
                ExprKind::Access {
                    op: AccessOp::Get,
                    mutable: true,
                    ..
                }
            )
        };
        let span = e.span;
        let hit = match &e.kind {
            ExprKind::IfLet { scrut, .. } | ExprKind::Match { scrut, .. } => is_get_mut(scrut),
            _ => false,
        };
        if !hit {
            return;
        }
        self.n_wb += 1;
        let (ent, tmp) = (format!("$e{}", self.n_wb), format!("$t{}", self.n_wb));
        let mut target = None;
        {
            let scrut = match &mut e.kind {
                ExprKind::IfLet { scrut, .. } | ExprKind::Match { scrut, .. } => scrut,
                _ => return,
            };
            if let ExprKind::Access { base, mutable, .. } = &mut scrut.kind {
                target = Some(base.take().map_or_else(|| path("self", span), |b| *b));
                *base = Some(Box::new(path(&ent, span)));
                *mutable = false;
            }
        }
        let target = target.unwrap_or_else(|| path("self", span));
        let (ent2, tmp2) = (ent.clone(), tmp.clone());
        let bind = |pat: &mut Pat, body: &mut dyn FnMut(&str, &str), this: &mut Pass| {
            if let PatKind::Variant(v, ps) = &mut pat.kind
                && v == "Some"
                && ps.len() == 1
                && let PatKind::Bind(n) = &mut ps[0].kind
            {
                let user = std::mem::replace(n, tmp2.clone());
                body(&user, &ent2);
                return;
            }
            this.err(
                "E0264",
                "bind a `get<mut C>()` result with `Some(name)`",
                pat.span,
                "`e.get<mut C>()` is an option: `if let Some(c) = e.get<mut C>() { c.x = 1 }`",
            );
        };
        let tmpname = tmp.clone();
        let mk_wb = |user: &str, ent: &str| {
            let (u, en) = (user.to_string(), ent.to_string());
            move |sp: Span| Expr {
                kind: ExprKind::Call {
                    callee: Box::new(path("insert", sp)),
                    args: vec![
                        Arg {
                            var: false,
                            expr: path(&en, sp),
                        },
                        Arg {
                            var: false,
                            expr: path(&u, sp),
                        },
                    ],
                },
                span: sp,
            }
        };
        let var_let = |user: &str, sp: Span| {
            Stmt::Let(LetStmt {
                mutable: true,
                name: ident(user, sp),
                ty: None,
                init: path(&tmpname, sp),
                span: sp,
            })
        };
        let mut inner = std::mem::replace(&mut e.kind, ExprKind::Error);
        match &mut inner {
            ExprKind::IfLet { pat, then, .. } => {
                let mut user = String::new();
                bind(pat, &mut |u, _| user = u.to_string(), self);
                if !user.is_empty() {
                    let f = mk_wb(&user, &ent);
                    wb::instrument_block(then, &user, &f);
                    then.stmts.insert(0, var_let(&user, span));
                }
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    let mut user = String::new();
                    bind(&mut arm.pat, &mut |u, _| user = u.to_string(), self);
                    if user.is_empty() {
                        continue;
                    }
                    let f = mk_wb(&user, &ent);
                    let sp = arm.body.span;
                    let body = std::mem::replace(
                        &mut arm.body,
                        Expr {
                            kind: ExprKind::Unit,
                            span: sp,
                        },
                    );
                    let mut blk = match body.kind {
                        ExprKind::Block(b) => b,
                        _ => Block {
                            stmts: vec![],
                            tail: Some(Box::new(body)),
                            span: sp,
                        },
                    };
                    wb::instrument_block(&mut blk, &user, &f);
                    blk.stmts.insert(0, var_let(&user, sp));
                    arm.body = Expr {
                        kind: ExprKind::Block(blk),
                        span: sp,
                    };
                }
            }
            _ => {}
        }
        e.kind = ExprKind::Block(Block {
            stmts: vec![
                Stmt::Let(LetStmt {
                    mutable: false,
                    name: ident(&ent, span),
                    ty: None,
                    init: target,
                    span,
                }),
                Stmt::Expr(Expr { kind: inner, span }),
            ],
            tail: None,
            span,
        });
    }

    /// `on change` hooks name a component in their first parameter on purpose.
    fn hook_param_is_change(&self, hook: &str) -> bool {
        hook == "change"
    }

    fn behaviour(&mut self, mut b: BehaviourDecl, out: &mut Vec<Item>) {
        let span = b.span;
        let name = b.name.name.clone();
        // the struct: entity, the required components, then the declared fields
        let mut fields = vec![FieldDecl {
            name: ident("entity", b.name.span),
            ty: named("Entity", b.name.span),
            export: false,
            state: true,
            default: None,
            attrs: vec![],
            doc: "The entity this behaviour is attached to.".to_string(),
            span: b.name.span,
        }];
        let mut requires = Vec::new();
        for r in &b.requires {
            if !self.components.contains(&r.name) {
                let known: Vec<&str> = self.components.iter().map(String::as_str).collect();
                let help = match crate::check::suggest_name(&r.name, known.iter().copied()) {
                    Some(s) => format!("did you mean `{s}`?"),
                    None => "declare it with `component`, or have the host declare it with `@component` in its interface".to_string(),
                };
                self.err(
                    "E0220",
                    format!("`{}` is not a component", r.name),
                    r.span,
                    &help,
                );
                continue;
            }
            if requires.contains(&r.name) {
                self.err(
                    "E0220",
                    format!("`{}` is required twice", r.name),
                    r.span,
                    "",
                );
                continue;
            }
            requires.push(r.name.clone());
            fields.push(FieldDecl {
                name: ident(&snake_case(&r.name), r.span),
                ty: named(&r.name, r.span),
                export: false,
                state: true,
                default: None,
                attrs: vec![],
                doc: format!(
                    "The required component `{}` (copied in for each hook).",
                    r.name
                ),
                span: r.span,
            });
        }
        let mut field_names: HashSet<String> = fields.iter().map(|f| f.name.name.clone()).collect();
        // reference-counted fields live outside the flat instance (see `EcsInfo::rc_slots`)
        let mut rc_decls: Vec<FieldDecl> = Vec::new();
        let mut rc_ids: HashMap<String, usize> = HashMap::new();
        for f in &b.fields {
            if !field_names.insert(f.name.name.clone()) {
                self.err(
                    "E0120",
                    format!("field `{}` is declared twice in `{name}`", f.name.name),
                    f.name.span,
                    "`entity` and the names of required components are taken",
                );
                continue;
            }
            if is_rc_type(&f.ty) {
                let id = self.info.rc_slots.len();
                self.info.rc_slots.push(RcSlot {
                    behaviour: name.clone(),
                    field: f.name.name.clone(),
                });
                rc_ids.insert(f.name.name.clone(), id);
                let fsp = f.name.span;
                self.declare_host(vec![
                    host_fn(
                        &format!("rc_get_{name}_{}", f.name.name),
                        vec![
                            param("id", named("int", fsp), fsp),
                            param("target", named("Entity", fsp), fsp),
                        ],
                        Some(f.ty.clone()),
                        fsp,
                    ),
                    host_fn(
                        &format!("rc_set_{name}_{}", f.name.name),
                        vec![
                            param("id", named("int", fsp), fsp),
                            param("target", named("Entity", fsp), fsp),
                            param("value", f.ty.clone(), fsp),
                        ],
                        None,
                        fsp,
                    ),
                ]);
                rc_decls.push(f.clone());
                continue;
            }
            fields.push(f.clone());
        }
        let has_transform = requires.iter().any(|r| r == "Transform");
        out.push(Item::Struct(StructDecl {
            name: b.name.clone(),
            fields: fields.clone(),
            span,
            data: true,
            attrs: vec![],
            doc: b.doc.clone(),
        }));
        // the literal `Ship { speed: 12.0 }`: only exports of flat types can be set at spawn
        let init_fields: Vec<FieldDecl> = fields
            .iter()
            .filter(|f| f.export)
            .map(|f| FieldDecl {
                export: false,
                state: false,
                attrs: vec![],
                doc: String::new(),
                ..f.clone()
            })
            .collect();
        if !init_fields.is_empty() {
            out.push(Item::Struct(StructDecl {
                name: ident(&init_struct_name(&name), span),
                fields: init_fields,
                span,
                data: true,
                attrs: vec![],
                doc: String::new(),
            }));
        }
        if !rc_decls.is_empty() {
            out.push(Item::Struct(StructDecl {
                name: ident(&rc_struct_name(&name), span),
                fields: rc_decls,
                span,
                data: true,
                attrs: vec![],
                doc: String::new(),
            }));
        }
        // bare field names inside hooks and helper methods
        let mut map = HashMap::new();
        for f in &fields {
            map.insert(
                f.name.name.clone(),
                field(path("self", f.name.span), &f.name.name, f.name.span),
            );
        }
        // the methods a bare call may name: functions taking `self`, and every `coro`
        let method_names: HashSet<String> = b
            .fns
            .iter()
            .filter(|f| f.coro || f.params.iter().any(|p| p.name.name == "self"))
            .map(|f| f.name.name.clone())
            .collect();
        // `requires Transform` goes after the name, or joins the list
        let requires_fix = match b.requires.last() {
            Some(r) => (r.span, ", Transform".to_string()),
            None => match b.attrs.iter().find(|a| a.name.name == "behaviour") {
                Some(a) if a.args.is_empty() && !a.text.contains('(') => {
                    // replace the bare `@behaviour` (the edit swaps the span's text)
                    (a.span, "(requires: [Transform])".to_string())
                }
                _ => (b.name.span, "".to_string()),
            },
        };
        let new_subst = |map: &HashMap<String, Expr>| Subst {
            requires_fix: Some(requires_fix.clone()),
            map: map.clone(),
            scopes: Vec::new(),
            entity_props: Some(has_transform),
            errors: Vec::new(),
            methods: method_names.clone(),
            rc: rc_ids.clone(),
            owner: name.clone(),
            n_tmp: 0,
        };
        let mut methods: Vec<FnDecl> = Vec::new();
        let mut hooks: Vec<HookInfo> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for h in &mut b.hooks {
            // the body moves into the method (cloning every hook body was a visible part of a
            // language-server keystroke)
            let mut hook_body = Some(std::mem::replace(&mut h.body, empty_block(h.span)));
            // L4f: `self` and the parameters the host injects (`e: Entity`, `var t: Transform` of
            // a required component) are not hook arguments; the names stand for `self.entity`
            // and `self.<component>`
            let mut h2 = h.clone();
            let mut hmap = map.clone();
            let mut bad_inject = false;
            h2.params.retain(|p| {
                if p.name.name == "self" {
                    return false;
                }
                let Some(t) = type_name(&p.ty) else {
                    return true;
                };
                let target = if t == "Entity" {
                    Some("entity".to_string())
                } else if requires.iter().any(|r| r == t) {
                    Some(snake_case(t))
                } else if self.components.contains(t) && !self.hook_param_is_change(&h.name.name) {
                    bad_inject = true;
                    None
                } else {
                    None
                };
                match target {
                    Some(f) => {
                        hmap.insert(
                            p.name.name.clone(),
                            field(path("self", p.name.span), &f, p.name.span),
                        );
                        false
                    }
                    None => true,
                }
            });
            if bad_inject {
                self.err(
                    "E0225",
                    format!("a component parameter of `{}` is not required by `{name}`", h.name.name),
                    h.name.span,
                    "hooks get the components of their own entity that the behaviour lists in `requires: [..]`",
                );
                continue;
            }
            let h = &h2;
            let Some(kind) = HookKind::from_name(&h.name.name) else {
                self.err(
                    "E0225",
                    format!("`{}` is not a behaviour hook", h.name.name),
                    h.name.span,
                    "the hooks are start, update, fixed_update, late_update, enable, disable, despawn, event, message, change, reload and edit",
                );
                continue;
            };
            let editor = h.attrs.iter().any(|a| a.name.name == "editor");
            let mut ps: Vec<Param> = Vec::new();
            let mut ty_name: Option<String> = None;
            let mut of: Option<String> = None;
            let bad = |this: &mut Pass, sig: &str| {
                this.err(
                    "E0225",
                    format!(
                        "`on {}` has the signature `on {}({sig})`",
                        kind.name(),
                        kind.name()
                    ),
                    h.name.span,
                    "",
                );
            };
            match kind {
                HookKind::Start | HookKind::Destroy | HookKind::Enable | HookKind::Disable => {
                    if !h.params.is_empty() {
                        bad(self, "");
                        continue;
                    }
                }
                HookKind::Update | HookKind::FixedUpdate | HookKind::LateUpdate => {
                    if h.params.len() != 1 || type_name(&h.params[0].ty) != Some("float") {
                        bad(self, "dt: float");
                        continue;
                    }
                    ps.push(h.params[0].clone());
                }
                HookKind::Edit => {
                    if h.params.len() != 1 || type_name(&h.params[0].ty) != Some("int") {
                        bad(self, "field: int");
                        continue;
                    }
                    ps.push(h.params[0].clone());
                }
                HookKind::Reload => {
                    if h.params.len() > 1 {
                        bad(self, "report: ReloadReport");
                        continue;
                    }
                    ps.extend(h.params.iter().cloned());
                    ty_name = h
                        .params
                        .first()
                        .and_then(|p| type_name(&p.ty).map(String::from));
                }
                HookKind::Event | HookKind::Message => {
                    let set = if kind == HookKind::Event {
                        &self.events
                    } else {
                        &self.messages
                    };
                    let ok = h.params.len() == 1
                        && type_name(&h.params[0].ty).is_some_and(|n| set.contains(n));
                    if !ok {
                        let (what, noun) = if kind == HookKind::Event {
                            ("e: SomeEvent", "event")
                        } else {
                            ("m: SomeMessage", "message")
                        };
                        self.err(
                            "E0225",
                            format!(
                                "`on {}` takes one {noun} value: `on {}({what})`",
                                kind.name(),
                                kind.name()
                            ),
                            h.name.span,
                            &format!("declare it with `{noun} Name {{ .. }}`"),
                        );
                        continue;
                    }
                    ty_name = type_name(&h.params[0].ty).map(String::from);
                    ps.push(h.params[0].clone());
                }
                HookKind::Change => {
                    let ok = !h.params.is_empty()
                        && h.params.len() <= 2
                        && type_name(&h.params[0].ty).is_some_and(|n| self.components.contains(n))
                        && (h.params.len() == 1 || h.params[1].name.name == "of");
                    if !ok {
                        bad(self, "c: Component, of: entity_field");
                        continue;
                    }
                    ty_name = type_name(&h.params[0].ty).map(String::from);
                    ps.push(h.params[0].clone());
                    if let Some(o) = h.params.get(1) {
                        let f = type_name(&o.ty).unwrap_or("").to_string();
                        let is_entity = fields
                            .iter()
                            .any(|x| x.name.name == f && type_name(&x.ty) == Some("Entity"));
                        if !is_entity {
                            self.err(
                                "E0225",
                                format!("`of: {f}` must name an `Entity` field of `{name}`"),
                                o.name.span,
                                "",
                            );
                            continue;
                        }
                        of = Some(f);
                    }
                }
            }
            let fn_name = match kind {
                HookKind::Event | HookKind::Message => {
                    format!("on_{}${}", kind.name(), ty_name.clone().unwrap_or_default())
                }
                HookKind::Change => format!(
                    "on_change${}${}",
                    ty_name.clone().unwrap_or_default(),
                    of.clone().unwrap_or_default()
                ),
                _ => format!("on_{}{}", kind.name(), if editor { "$editor" } else { "" }),
            };
            if !seen.insert(fn_name.clone()) {
                self.err(
                    "E0225",
                    format!("`on {}` is declared twice in `{name}`", kind.name()),
                    h.name.span,
                    "a behaviour has one handler per hook (and one per event, message or watched component)",
                );
                continue;
            }
            let mut body = hook_body.take().unwrap_or_else(|| empty_block(h.span));
            let mut sub = new_subst(&hmap);
            sub.push(
                ps.iter()
                    .map(|p| p.name.name.clone())
                    .chain(["self".to_string()]),
            );
            sub.block(&mut body);
            self.diags.append(&mut sub.errors);
            self.in_system = false;
            self.cur_system.clear();
            self.discard_spawn_tail(&mut body);
            self.rewrite_block(&mut body);
            let mut params = vec![Param {
                var: true,
                name: ident("self", h.name.span),
                ty: TypeExpr {
                    kind: TypeKind::Infer,
                    span: h.name.span,
                },
            }];
            params.extend(ps);
            methods.push(FnDecl {
                name: ident(&fn_name, h.name.span),
                generics: vec![],
                has_body: true,
                params,
                ret: None,
                body,
                span: h.span,
                attrs: vec![],
                doc: h.doc.clone(),
                coro: false,
                fn_kw: 0,
            });
            hooks.push(HookInfo {
                kind,
                func: format!("{name}::{fn_name}"),
                editor,
                ty: ty_name,
                of,
            });
        }
        let mut coros: Vec<CoroInfo> = Vec::new();
        for f in &mut b.fns {
            let body = std::mem::replace(&mut f.body, empty_block(f.span));
            let mut f = f.clone();
            f.body = body;
            if f.coro && !f.params.iter().any(|p| p.name.name == "self") {
                // a coroutine of a behaviour is a method: `self` is implicit
                f.params.insert(
                    0,
                    Param {
                        var: true,
                        name: ident("self", f.name.span),
                        ty: TypeExpr {
                            kind: TypeKind::Infer,
                            span: f.name.span,
                        },
                    },
                );
            }
            if f.params.iter().any(|p| p.name.name == "self") {
                let mut sub = new_subst(&map);
                sub.push(f.params.iter().map(|p| p.name.name.clone()));
                sub.block(&mut f.body);
                self.diags.append(&mut sub.errors);
            }
            self.in_system = false;
            self.cur_system.clear();
            if f.ret.is_none() {
                let mut b = std::mem::replace(&mut f.body, empty_block(f.span));
                self.discard_spawn_tail(&mut b);
                f.body = b;
            }
            self.rewrite_block(&mut f.body);
            if f.coro {
                let auto = f.name.name == "run";
                if auto && (f.params.len() != 1 || f.ret.is_some()) {
                    self.err(
                        "E0227",
                        "`coro run()` takes no parameters and returns nothing",
                        f.name.span,
                        "it is started by the runtime after `on start`; give other coroutines their arguments by calling them",
                    );
                }
                let mut reload = if auto {
                    ReloadPolicy::Restart
                } else {
                    ReloadPolicy::Finish
                };
                for a in &f.attrs {
                    if a.name.name == "reload" {
                        match attr_path_args(a).first().map(String::as_str) {
                            Some("restart") => reload = ReloadPolicy::Restart,
                            Some("finish") => reload = ReloadPolicy::Finish,
                            Some("abort") => reload = ReloadPolicy::Abort,
                            _ => self.err(
                                "E0227",
                                "`@reload` takes `restart`, `finish` or `abort`",
                                a.span,
                                "restart: begin again from the top with the new code; finish: run to the end on the old code; abort: cancel it",
                            ),
                        }
                    }
                }
                coros.push(CoroInfo {
                    name: f.name.name.clone(),
                    func: format!("{name}::{}", f.name.name),
                    auto_start: auto,
                    reload,
                });
                f.attrs.retain(|a| a.name.name != "reload");
            }
            methods.push(f);
        }
        out.push(Item::Impl(ImplDecl {
            generics: Vec::new(),
            trait_name: None,
            ty: named(&name, b.name.span),
            methods,
            span,
        }));
        let mut before = Vec::new();
        let mut after = Vec::new();
        for a in &b.attrs {
            match a.name.name.as_str() {
                "before" => before.extend(attr_path_args(a)),
                "after" => after.extend(attr_path_args(a)),
                _ => {}
            }
        }
        self.info.behaviours.push(BehaviourInfo {
            name,
            requires,
            hooks,
            coros,
            before,
            after,
            doc: b.doc.clone(),
            span,
        });
    }

    fn system(&mut self, mut f: FnDecl) -> FnDecl {
        let name = f.name.name.clone();
        let dt = match f.params.as_slice() {
            [] => false,
            [p] if type_name(&p.ty) == Some("float") => true,
            _ => {
                self.err(
                    "E0225",
                    format!(
                        "a `system` takes no parameter or `dt: float`: `system {name}(dt: float)`"
                    ),
                    f.name.span,
                    "a system reads the world through `query<..>`, not through parameters",
                );
                false
            }
        };
        let (mut schedule, mut before, mut after) = ("Update".to_string(), vec![], vec![]);
        for a in &f.attrs {
            match a.name.name.as_str() {
                "schedule" => {
                    if let Some(s) = attr_path_args(a).into_iter().next() {
                        if [
                            "First",
                            "PreUpdate",
                            "Update",
                            "PostUpdate",
                            "FixedUpdate",
                            "Last",
                        ]
                        .contains(&s.as_str())
                        {
                            schedule = s;
                        } else {
                            self.err(
                                "E0225",
                                format!("`{s}` is not a script schedule"),
                                a.span,
                                "use First, PreUpdate, Update, PostUpdate, FixedUpdate or Last",
                            );
                        }
                    }
                }
                "before" => before.extend(attr_path_args(a)),
                "after" => after.extend(attr_path_args(a)),
                _ => {}
            }
        }
        self.cur_system = name.clone();
        self.cur_queries.clear();
        self.cur_removed.clear();
        self.in_system = true;
        let mut body = std::mem::replace(&mut f.body, empty_block(f.span));
        self.discard_spawn_tail(&mut body);
        self.rewrite_block(&mut body);
        f.body = body;
        f.attrs.clear();
        self.info.systems.push(SystemInfo {
            name,
            schedule,
            before,
            after,
            dt,
            queries: std::mem::take(&mut self.cur_queries),
            removed: std::mem::take(&mut self.cur_removed),
            span: f.span,
        });
        f
    }

    // ---- queries: find `for .. in query<..>` and `removed<C>()` -------------------------------

    fn rewrite_block(&mut self, b: &mut Block) {
        self.writebacks(b);
        // (the callers of unit blocks discard a trailing `spawn(..)`)
        for s in &mut b.stmts {
            match s {
                Stmt::Let(l) => self.rewrite(&mut l.init),
                Stmt::Expr(e) => self.rewrite(e),
            }
        }
        if let Some(t) = &mut b.tail {
            self.rewrite(t);
        }
    }

    fn rewrite(&mut self, e: &mut Expr) {
        let span = e.span;
        self.get_mut_binding(e);
        // `time::wait(1.0)` and `ecs::spawn(..)`: a qualified call of a host module's function is the
        // call of the function (the gate already checked that the module is imported)
        if let ExprKind::Call { callee, .. } = &mut e.kind
            && let ExprKind::Path(p) = &callee.kind
            && let Some((m, n)) = p.split_once("::")
            && let Some(hm) = crate::hostmod::module(m)
            && hm.function(n).is_some_and(|f| !f.generic)
            && !self.user_fns.contains(n)
        {
            let n = n.to_string();
            callee.kind = ExprKind::Path(n);
        }
        // `e.insert(x)` / `e.trigger(x)` with a value that is not a literal: the checker turns
        // it into the method `x.$insert(e)`, which every component (event) gets
        if let ExprKind::Call { callee, args } = &e.kind
            && args.len() == 1
            && let ExprKind::Field(_, m) = &callee.kind
        {
            let op = match m.name.as_str() {
                "insert" => Some(OP_INSERT),
                "trigger" => Some(OP_TRIGGER),
                _ => None,
            };
            if let Some(op) = op
                && !self.dyn_ops.contains(&op)
            {
                self.dyn_ops.push(op);
            }
        }
        // children first, so nested queries get their own ids in source order
        match &mut e.kind {
            ExprKind::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.rewrite(x);
                    }
                }
            }
            ExprKind::Unary(_, a) | ExprKind::Cast(a, _) | ExprKind::Try(a) => self.rewrite(a),
            ExprKind::MustDiverge(a) => self.rewrite(a),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
                self.rewrite(a);
                self.rewrite(b);
            }
            ExprKind::Assign { lhs, rhs, .. } => {
                self.rewrite(lhs);
                self.rewrite(rhs);
            }
            ExprKind::Call { callee, args } => {
                self.rewrite(callee);
                for a in args {
                    self.rewrite(&mut a.expr);
                }
            }
            ExprKind::Field(b, _) => self.rewrite(b),
            ExprKind::Access { base: Some(b), .. } => self.rewrite(b),
            ExprKind::If { cond, then, els } => {
                self.rewrite(cond);
                if els.is_none() {
                    self.discard_spawn_tail(then);
                }
                self.rewrite_block(then);
                if let Some(x) = els {
                    self.rewrite(x);
                }
            }
            ExprKind::While { cond, body } => {
                self.rewrite(cond);
                self.discard_spawn_tail(body);
                self.rewrite_block(body);
            }
            ExprKind::IfLet {
                scrut, then, els, ..
            } => {
                self.rewrite(scrut);
                self.rewrite_block(then);
                if let Some(x) = els {
                    self.rewrite(x);
                }
            }
            ExprKind::Loop(b) => {
                self.discard_spawn_tail(b);
                self.rewrite_block(b)
            }
            ExprKind::Block(b) => self.rewrite_block(b),
            ExprKind::Return(Some(x)) => self.rewrite(x),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.rewrite(v);
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => {
                for x in xs {
                    self.rewrite(x);
                }
            }
            ExprKind::MapLit(kv) => {
                for (k, v) in kv {
                    self.rewrite(k);
                    self.rewrite(v);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.rewrite(scrut);
                for arm in arms {
                    if let Some(g) = &mut arm.guard {
                        self.rewrite(g);
                    }
                    self.rewrite(&mut arm.body);
                }
            }
            ExprKind::Closure { body, .. } => self.rewrite(body),
            ExprKind::For { body, iter, .. } => {
                if !matches!(iter.kind, ExprKind::Query(_)) && !mut_query_chain(iter) {
                    self.rewrite(iter);
                }
                self.discard_spawn_tail(body);
                self.rewrite_block(body);
            }
            _ => {}
        }
        match &mut e.kind {
            ExprKind::For { .. } => {
                let ExprKind::For {
                    var,
                    var2,
                    vars,
                    iter,
                    body,
                } = std::mem::replace(&mut e.kind, ExprKind::Error)
                else {
                    unreachable!()
                };
                if matches!(iter.kind, ExprKind::Query(_)) {
                    let ExprKind::Query(q) = iter.kind else {
                        unreachable!()
                    };
                    *e = self.query_loop(q, vars, body, span, Vec::new());
                } else if mut_query_chain(&iter) {
                    // `for (var t, en) in query<mut T, E>().filter(..).take(n)`: the adapters become guards
                    let mut adapters = Vec::new();
                    let mut cur = *iter;
                    let q = loop {
                        match cur.kind {
                            ExprKind::Call { callee, args } => {
                                let ExprKind::Field(b, m) = callee.kind else {
                                    unreachable!()
                                };
                                adapters.push((m.name, m.span, args));
                                cur = *b;
                            }
                            ExprKind::Query(q) => break q,
                            _ => unreachable!(),
                        }
                    };
                    adapters.reverse();
                    for (_, _, args) in adapters.iter_mut() {
                        for a in args.iter_mut() {
                            self.rewrite(&mut a.expr);
                        }
                    }
                    *e = self.query_loop(q, vars, body, span, adapters);
                } else {
                    e.kind = ExprKind::For {
                        var,
                        var2,
                        vars,
                        iter,
                        body,
                    };
                }
            }
            ExprKind::Query(_) => {
                let ExprKind::Query(q) = std::mem::replace(&mut e.kind, ExprKind::Error) else {
                    unreachable!()
                };
                *e = self.query_source(q, span);
            }
            ExprKind::Removed(t) if self.in_system => {
                let comp = type_name(t).unwrap_or("").to_string();
                if !self.components.contains(&comp) {
                    self.not_a_component(
                        &comp,
                        t.span,
                        &format!("`{comp}` is not a component"),
                        "`removed<C>()` takes a component type",
                    );
                    e.kind = ExprKind::Error;
                    return;
                }
                let id = self.info.removed.len();
                self.info.removed.push(RemovedInfo {
                    id,
                    system: self.cur_system.clone(),
                    component: comp,
                    span,
                });
                self.cur_removed.push(id);
                self.declare_host(vec![host_fn(
                    &format!("removed_{id}"),
                    vec![param("id", named("int", span), span)],
                    Some(list_of(named("Entity", span))),
                    span,
                )]);
                e.kind = ExprKind::Call {
                    callee: Box::new(path(&format!("{QUERY_MODULE}::removed_{id}"), span)),
                    args: vec![Arg {
                        var: false,
                        expr: int(REMOVED_BASE + id as i64, span),
                    }],
                };
            }
            ExprKind::Call { .. } => self.command(e),
            ExprKind::Access { .. } => self.access(e),
            _ => {}
        }
    }

    /// `e.get<C>()`, `e.has<C>()`, `res<R>()` become calls of typed row functions.
    fn access(&mut self, e: &mut Expr) {
        let span = e.span;
        let ExprKind::Access { base, op, ty, .. } = std::mem::replace(&mut e.kind, ExprKind::Error)
        else {
            return;
        };
        let tname = type_name(&ty).unwrap_or("").to_string();
        if op == AccessOp::DespawnAll {
            if !self.in_system {
                self.err(
                    "E0222",
                    "`despawn_all<C>()` is a command of a `@system` fn",
                    span,
                    "a hook or a coroutine despawns one entity at a time: `e.despawn()`",
                );
                return;
            }
            // `for e in query<Entity>(with: C) { e.despawn() }`
            let q = QueryExpr {
                items: vec![QueryItem {
                    mutable: false,
                    ty: named("Entity", ty.span),
                }],
                filters: vec![QueryFilter {
                    kind: ident("with", ty.span),
                    types: vec![ty.clone()],
                }],
                span,
            };
            let body = Block {
                stmts: vec![Stmt::Expr(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(field(path("$gone", span), "despawn", span)),
                        args: vec![],
                    },
                    span,
                })],
                tail: None,
                span,
            };
            *e = self.query_loop(
                q,
                vec![(ident("$gone", span), false)],
                body,
                span,
                Vec::new(),
            );
            return;
        }
        let (table, base_id, what) = match op {
            AccessOp::Get => (&self.info.components, GET_BASE, "component"),
            AccessOp::Has => (&self.info.components, HAS_BASE, "component"),
            AccessOp::Res | AccessOp::HasRes | AccessOp::RemoveRes => {
                (&self.info.resources, RES_BASE, "resource")
            }
            AccessOp::Remove => (&self.info.components, 0, "component"),
            AccessOp::DespawnAll => unreachable!(),
        };
        let Some(idx) = table.iter().position(|t| t.name == tname) else {
            let help = match op {
                AccessOp::Res => "declare it with `resource Name { .. }`",
                _ => "declare it with `component`, or have the host declare it in its interface",
            };
            self.not_a_component(&tname, ty.span, &format!("`{tname}` is not a {what}"), help);
            return;
        };
        if op == AccessOp::RemoveRes {
            *e = self.cmd_call(OP_REMOVE_RES, None, None, &tname, span);
            return;
        }
        if op == AccessOp::Remove {
            // `e.remove<C>()` is `remove(e, C)`
            let target = base.map_or_else(|| path("self", span), |b| *b);
            e.kind = ExprKind::Call {
                callee: Box::new(path("remove", span)),
                args: vec![
                    Arg {
                        var: false,
                        expr: target,
                    },
                    Arg {
                        var: false,
                        expr: path(&tname, span),
                    },
                ],
            };
            self.command(e);
            return;
        }
        // a marker has no words to carry: `get` of one asks `has` and builds the empty value
        let marker_get = op == AccessOp::Get && self.markers.contains(&tname);
        let base_id = if marker_get { HAS_BASE } else { base_id };
        let id = int(base_id + idx as i64, span);
        let (fname, ret) = match op {
            AccessOp::Get if marker_get => (format!("has_{tname}"), list_of(named("Entity", span))),
            AccessOp::Get => (format!("get_{tname}"), list_of(named(&tname, span))),
            AccessOp::Has => (format!("has_{tname}"), list_of(named("Entity", span))),
            AccessOp::Res | AccessOp::HasRes => {
                (format!("res_{tname}"), list_of(named(&tname, span)))
            }
            AccessOp::Remove | AccessOp::DespawnAll | AccessOp::RemoveRes => unreachable!(),
        };
        if self.cmds.insert(fname.clone()) {
            let mut params = vec![param("id", named("int", span), span)];
            if !matches!(op, AccessOp::Res | AccessOp::HasRes) {
                params.push(param("target", named("Entity", span), span));
            }
            self.declare_host(vec![host_fn(&fname, params, Some(ret), span)]);
        }
        let mut args = vec![Arg {
            var: false,
            expr: id,
        }];
        if let Some(b) = base {
            args.push(Arg {
                var: false,
                expr: *b,
            });
        }
        let call = Expr {
            kind: ExprKind::Call {
                callee: Box::new(path(&format!("{QUERY_MODULE}::{fname}"), span)),
                args,
            },
            span,
        };
        let len = |recv: Expr| Expr {
            kind: ExprKind::Call {
                callee: Box::new(field(recv, "len", span)),
                args: vec![],
            },
            span,
        };
        let index0 = |recv: Expr| Expr {
            kind: ExprKind::Index(Box::new(recv), Box::new(int(0, span))),
            span,
        };
        *e = match op {
            AccessOp::Res => index0(call),
            AccessOp::Remove | AccessOp::DespawnAll | AccessOp::RemoveRes => unreachable!(),
            AccessOp::Has | AccessOp::HasRes => Expr {
                kind: ExprKind::Binary(BinOp::Gt, Box::new(len(call)), Box::new(int(0, span))),
                span,
            },
            AccessOp::Get => {
                // `{ let $g = get(..); var $r: C? = none; if $g.len() > 0 { $r = Some($g[0]) }; $r }`
                self.n_access += 1;
                let (g, r) = (
                    format!("$g{}", self.n_access),
                    format!("$r{}", self.n_access),
                );
                let some = Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(path("Some", span)),
                        args: vec![Arg {
                            var: false,
                            expr: if marker_get {
                                Expr {
                                    kind: ExprKind::StructLit {
                                        name: ident(&tname, span),
                                        fields: vec![],
                                    },
                                    span,
                                }
                            } else {
                                index0(path(&g, span))
                            },
                        }],
                    },
                    span,
                };
                let cond = Expr {
                    kind: ExprKind::Binary(
                        BinOp::Gt,
                        Box::new(len(path(&g, span))),
                        Box::new(int(0, span)),
                    ),
                    span,
                };
                let fill = Expr {
                    kind: ExprKind::If {
                        cond: Box::new(cond),
                        then: Block {
                            stmts: vec![Stmt::Expr(Expr {
                                kind: ExprKind::Assign {
                                    op: None,
                                    lhs: Box::new(path(&r, span)),
                                    rhs: Box::new(some),
                                },
                                span,
                            })],
                            tail: None,
                            span,
                        },
                        els: None,
                    },
                    span,
                };
                let opt_ty = TypeExpr {
                    kind: TypeKind::Option(Box::new(named(&tname, span))),
                    span,
                };
                Expr {
                    kind: ExprKind::Block(Block {
                        stmts: vec![
                            Stmt::Let(LetStmt {
                                mutable: false,
                                name: ident(&g, span),
                                ty: None,
                                init: call,
                                span,
                            }),
                            Stmt::Let(LetStmt {
                                mutable: true,
                                name: ident(&r, span),
                                ty: Some(opt_ty),
                                init: path("none", span),
                                span,
                            }),
                            Stmt::Expr(fill),
                        ],
                        tail: Some(Box::new(path(&r, span))),
                        span,
                    }),
                    span,
                }
            }
        };
    }

    /// `trigger(e, Ev { .. })`, `e.trigger(Ev { .. })`, `send(Msg { .. })`, `insert(e, C { .. })`
    /// (also `e.insert(C { .. })`), `remove(e, C)`, `set_res(R { .. })` and `spawn(C { .. }, ..)`:
    /// calls on a typed literal become one host call per type (`cmd_*`), carrying the operation
    /// and the type's index in its first argument. The same calls with a value that is not a
    /// literal (`set_res(r)`, `send(m)`, `insert(e, c)`) become a method call on the value
    /// (`r.$set_res()`), which the checker resolves by the value's type.
    fn command(&mut self, e: &mut Expr) {
        if self.spawn_call(e) || self.dynamic_command(e) {
            return;
        }
        let span = e.span;
        let ExprKind::Call { callee, args } = &mut e.kind else {
            return;
        };
        // (operation, target entity, the typed payload)
        let lit_name = |x: &Expr| match &x.kind {
            ExprKind::StructLit { name, .. } => Some(name.name.clone()),
            ExprKind::Path(p) => Some(p.clone()),
            _ => None,
        };
        let shadowed = |n: &str, this: &Pass| this.user_fns.contains(n);
        let (op, target, payload, ty): (i64, Option<Expr>, Option<Expr>, String) =
            match (&callee.kind, args.len()) {
                (ExprKind::Path(f), 2) if f == "trigger" => {
                    match args.get(1).and_then(|a| lit_name(&a.expr)) {
                        Some(n) if self.events.contains(&n) => (
                            OP_TRIGGER,
                            Some(args[0].expr.clone()),
                            Some(args[1].expr.clone()),
                            n,
                        ),
                        _ => return,
                    }
                }
                (ExprKind::Field(recv, m), 1) if m.name == "trigger" => {
                    match lit_name(&args[0].expr) {
                        Some(n) if self.events.contains(&n) => (
                            OP_TRIGGER,
                            Some((**recv).clone()),
                            Some(args[0].expr.clone()),
                            n,
                        ),
                        _ => return,
                    }
                }
                (ExprKind::Path(f), 1) if f == "send" => match lit_name(&args[0].expr) {
                    Some(n) if self.messages.contains(&n) => {
                        (OP_SEND, None, Some(args[0].expr.clone()), n)
                    }
                    _ => return,
                },
                (ExprKind::Path(f), 2) if f == "insert" && !shadowed("insert", self) => {
                    // `insert(e, Ship { speed: 12.0 })`: a behaviour with export values
                    if let Some(ExprKind::StructLit { name, fields, .. }) =
                        args.get(1).map(|a| &a.expr.kind)
                        && self.behaviours.contains(&name.name)
                    {
                        let (bn, fs, target) =
                            (name.name.clone(), fields.clone(), args[0].expr.clone());
                        *e = self.attach_with(target, &bn, fs, span);
                        return;
                    }
                    match args.get(1).and_then(|a| lit_name(&a.expr)) {
                        Some(n) if self.components.contains(&n) => (
                            OP_INSERT,
                            Some(args[0].expr.clone()),
                            Some(args[1].expr.clone()),
                            n,
                        ),
                        Some(n)
                            if self.behaviours.contains(&n)
                                && matches!(args[1].expr.kind, ExprKind::Path(_)) =>
                        {
                            (OP_ATTACH, Some(args[0].expr.clone()), None, n)
                        }
                        _ => return,
                    }
                }
                // `e.insert(C { .. })`: only a literal of a component (a list's `insert` is not ours)
                (ExprKind::Field(recv, m), 1) if m.name == "insert" => match &args[0].expr.kind {
                    ExprKind::StructLit { name, .. } if self.components.contains(&name.name) => (
                        OP_INSERT,
                        Some((**recv).clone()),
                        Some(args[0].expr.clone()),
                        name.name.clone(),
                    ),
                    _ => return,
                },
                (ExprKind::Path(f), 1) if f == "insert_res" => match lit_name(&args[0].expr) {
                    Some(n) if self.info.resources.iter().any(|r| r.name == n) => {
                        (OP_SET_RES, None, Some(args[0].expr.clone()), n)
                    }
                    _ => return,
                },
                (ExprKind::Path(f), 2) if f == "remove" && !shadowed("remove", self) => {
                    match args.get(1).and_then(|a| lit_name(&a.expr)) {
                        Some(n) if self.components.contains(&n) => {
                            (OP_REMOVE, Some(args[0].expr.clone()), None, n)
                        }
                        _ => return,
                    }
                }
                _ => return,
            };
        *e = self.cmd_call(op, target, payload, &ty, span);
    }

    /// `insert(e, Ship { speed: 12.0 })`: attach the behaviour with its exports set. The literal
    /// becomes one of the hidden init struct, which travels as the command's payload.
    fn attach_with(
        &mut self,
        target: Expr,
        behaviour: &str,
        fields: Vec<(Ident, Expr)>,
        span: Span,
    ) -> Expr {
        let Some(known) = self.inits.get(behaviour).cloned() else {
            // no plain export to set: `Ship {}` is `Ship`
            if let Some((bad, _)) = fields.first() {
                self.err(
                    "E0270",
                    format!("`{}` is not an `export` field of `{behaviour}` that a spawn can set", bad.name),
                    bad.span,
                    "only `export` fields of plain types (numbers, `bool`, `Vec3`, enums, structs) are set in a literal; set the others in `on start`",
                );
            }
            return self.cmd_call(OP_ATTACH, Some(target), None, behaviour, span);
        };
        for (n, _) in &fields {
            if !known.contains(&n.name) {
                self.err(
                    "E0270",
                    format!("`{}` is not an `export` field of `{behaviour}` that a spawn can set", n.name),
                    n.span,
                    "only `export` fields of plain types (numbers, `bool`, `Vec3`, enums, structs) are set in a literal; set the others in `on start`",
                );
            }
        }
        let init = init_struct_name(behaviour);
        let lit = Expr {
            kind: ExprKind::StructLit {
                name: ident(&init, span),
                fields,
            },
            span,
        };
        let idx = self
            .behaviours
            .iter()
            .position(|n| n == behaviour)
            .unwrap_or(0);
        let code = (OP_ATTACH << OP_SHIFT) | idx as i64;
        let fname = format!("cmd_{OP_ATTACH}_{init}");
        if self.cmds.insert(fname.clone()) {
            self.declare_host(vec![host_fn(
                &fname,
                vec![
                    param("code", named("int", span), span),
                    param("target", named("Entity", span), span),
                    param("payload", list_of(named(&init, span)), span),
                ],
                None,
                span,
            )]);
        }
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(path(&format!("{QUERY_MODULE}::{fname}"), span)),
                args: vec![
                    Arg {
                        var: false,
                        expr: int(code, span),
                    },
                    Arg {
                        var: false,
                        expr: target,
                    },
                    Arg {
                        var: false,
                        expr: Expr {
                            kind: ExprKind::List(vec![lit]),
                            span,
                        },
                    },
                ],
            },
            span,
        }
    }

    /// The call of the `cmd_*` host function for operation `op` on type `ty` (declared on first use).
    fn cmd_call(
        &mut self,
        op: i64,
        target: Option<Expr>,
        payload: Option<Expr>,
        ty: &str,
        span: Span,
    ) -> Expr {
        let idx = match op {
            OP_TRIGGER => self.info.events.iter().position(|t| t.name == ty),
            OP_SEND => self.info.messages.iter().position(|t| t.name == ty),
            OP_SET_RES | OP_REMOVE_RES => self.info.resources.iter().position(|t| t.name == ty),
            OP_ATTACH => self.behaviours.iter().position(|n| n == ty),
            _ => self.info.components.iter().position(|t| t.name == ty),
        }
        .unwrap_or(0);
        let code = (op << OP_SHIFT) | idx as i64;
        let fname = format!("cmd_{op}_{ty}");
        if self.cmds.insert(fname.clone()) {
            let mut params = vec![param("code", named("int", span), span)];
            if target.is_some() {
                params.push(param("target", named("Entity", span), span));
            }
            params.push(param("payload", list_of(named(ty, span)), span));
            self.declare_host(vec![host_fn(&fname, params, None, span)]);
        }
        let mut new_args = vec![Arg {
            var: false,
            expr: int(code, span),
        }];
        if let Some(t) = target {
            new_args.push(Arg {
                var: false,
                expr: t,
            });
        }
        new_args.push(Arg {
            var: false,
            expr: Expr {
                kind: ExprKind::List(payload.into_iter().collect()),
                span,
            },
        });
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(path(&format!("{QUERY_MODULE}::{fname}"), span)),
                args: new_args,
            },
            span,
        }
    }

    /// `set_res(x)`, `send(x)`, `insert(e, x)` and `trigger(e, x)` where `x` is not a literal of a
    /// type of that role: `x.$set_res()` (and `$send`, `$insert(e)`, `$trigger(e)`), a method every
    /// type of the role gets ([`Pass::dynamic_impls`]).
    fn dynamic_command(&mut self, e: &mut Expr) -> bool {
        let span = e.span;
        let ExprKind::Call { callee, args } = &e.kind else {
            return false;
        };
        let ExprKind::Path(f) = &callee.kind else {
            return false;
        };
        if self.user_fns.contains(f) {
            return false;
        }
        let (op, method, value, target) = match (f.as_str(), args.len()) {
            ("insert_res", 1) => (OP_SET_RES, "$insert_res", &args[0].expr, None),
            ("send", 1) => (OP_SEND, "$send", &args[0].expr, None),
            ("insert", 2) => (OP_INSERT, "$insert", &args[1].expr, Some(&args[0].expr)),
            ("trigger", 2) => (OP_TRIGGER, "$trigger", &args[1].expr, Some(&args[0].expr)),
            _ => return false,
        };
        // a Path naming a type of the role is a literal-like use the static path handles; a
        // struct literal of an unknown type falls through to the method, which says why
        let role_has = |n: &str, this: &Pass| match op {
            OP_SET_RES => this.info.resources.iter().any(|r| r.name == n),
            OP_SEND => this.messages.contains(n),
            OP_INSERT => this.components.contains(n) || this.behaviours.iter().any(|b| b == n),
            _ => this.events.contains(n),
        };
        match &value.kind {
            ExprKind::StructLit { name, .. } if role_has(&name.name, self) => return false,
            ExprKind::Path(n) if role_has(n, self) => return false,
            _ => {}
        }
        // the collection forms (`insert(list, ..)` is not a thing, but `trigger`/`send`/`set_res`
        // user-visible names are only commands when the value is a script value)
        if !self.dyn_ops.contains(&op) {
            self.dyn_ops.push(op);
        }
        let mut margs = Vec::new();
        if let Some(t) = target {
            margs.push(Arg {
                var: false,
                expr: t.clone(),
            });
        }
        let recv = value.clone();
        e.kind = ExprKind::Call {
            callee: Box::new(field(recv, method, span)),
            args: margs,
        };
        true
    }

    /// The methods [`Pass::dynamic_command`] calls: `impl R { fn $set_res(self) { cmd(.., [self]) } }`
    /// for every type of the role.
    fn dynamic_impls(&mut self, out: &mut Vec<Item>) {
        let span = Span::new(0, 0);
        for op in std::mem::take(&mut self.dyn_ops) {
            let (names, method): (Vec<String>, &str) = match op {
                OP_SET_RES => (
                    self.info.resources.iter().map(|t| t.name.clone()).collect(),
                    "$insert_res",
                ),
                OP_SEND => (
                    self.info.messages.iter().map(|t| t.name.clone()).collect(),
                    "$send",
                ),
                OP_INSERT => (
                    self.info
                        .components
                        .iter()
                        .map(|t| t.name.clone())
                        .collect(),
                    "$insert",
                ),
                _ => (
                    self.info.events.iter().map(|t| t.name.clone()).collect(),
                    "$trigger",
                ),
            };
            let with_target = matches!(op, OP_INSERT | OP_TRIGGER);
            for name in names {
                let mut params = vec![Param {
                    var: false,
                    name: ident("self", span),
                    ty: TypeExpr {
                        kind: TypeKind::Infer,
                        span,
                    },
                }];
                if with_target {
                    params.push(param("target", named("Entity", span), span));
                }
                let call = self.cmd_call(
                    op,
                    with_target.then(|| path("target", span)),
                    Some(path("self", span)),
                    &name,
                    span,
                );
                out.push(Item::Impl(ImplDecl {
                    generics: Vec::new(),
                    trait_name: None,
                    ty: named(&name, span),
                    methods: vec![FnDecl {
                        name: ident(method, span),
                        generics: vec![],
                        has_body: true,
                        params,
                        ret: None,
                        body: Block {
                            stmts: vec![Stmt::Expr(call)],
                            tail: None,
                            span,
                        },
                        span,
                        attrs: vec![],
                        doc: String::new(),
                        coro: false,
                        fn_kw: 0,
                    }],
                    span,
                }));
            }
        }
    }

    /// `spawn(A { .. }, B { .. }, Ship)` is `{ let $sp = <a new entity>; insert($sp, A { .. }); ..; $sp }`.
    fn spawn_call(&mut self, e: &mut Expr) -> bool {
        let span = e.span;
        let ExprKind::Call { callee, args } = &e.kind else {
            return false;
        };
        if !matches!(&callee.kind, ExprKind::Path(f) if f == "spawn")
            || self.user_fns.contains("spawn")
        {
            return false;
        }
        let args: Vec<Expr> = args.iter().map(|a| a.expr.clone()).collect();
        self.n_spawn += 1;
        let var = format!("$sp{}", self.n_spawn);
        if self.cmds.insert("spawn_new".to_string()) {
            self.declare_host(vec![host_fn(
                "spawn_new",
                vec![param("id", named("int", span), span)],
                Some(list_of(named("Entity", span))),
                span,
            )]);
        }
        let new = Expr {
            kind: ExprKind::Index(
                Box::new(Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(path(&format!("{QUERY_MODULE}::spawn_new"), span)),
                        args: vec![Arg {
                            var: false,
                            expr: int(SPAWN_BASE, span),
                        }],
                    },
                    span,
                }),
                Box::new(int(0, span)),
            ),
            span,
        };
        let mut stmts = vec![Stmt::Let(LetStmt {
            mutable: false,
            name: ident(&var, span),
            ty: None,
            init: new,
            span,
        })];
        for a in args {
            let aspan = a.span;
            let mut call = Expr {
                kind: ExprKind::Call {
                    callee: Box::new(path("insert", aspan)),
                    args: vec![
                        Arg {
                            var: false,
                            expr: path(&var, aspan),
                        },
                        Arg {
                            var: false,
                            expr: a,
                        },
                    ],
                },
                span: aspan,
            };
            self.command(&mut call);
            stmts.push(Stmt::Expr(call));
        }
        e.kind = ExprKind::Block(Block {
            stmts,
            tail: Some(Box::new(path(&var, span))),
            span,
        });
        true
    }

    fn declare_host(&mut self, items: Vec<Item>) {
        if self.host_items.is_empty() {
            self.host_items
                .push(Item::Module(ident(QUERY_MODULE, Span::new(0, 0))));
        }
        self.host_items.extend(items);
    }

    /// Parse the items and filters of a query, declare its row struct and its host functions and
    /// register it: the part that a `for` over it and a query used as an iterator share.
    fn query_setup(&mut self, q: &QueryExpr, span: Span) -> Option<QuerySetup> {
        let id = self.info.queries.len();
        let mut items = Vec::new();
        let mut row_fields = Vec::new();
        let mut ok = true;
        for (k, it) in q.items.iter().enumerate() {
            let (kind, ty) = match &it.ty.kind {
                TypeKind::Named(n) if n == "Entity" => {
                    (QItemKind::Entity, named("Entity", it.ty.span))
                }
                TypeKind::Named(n) if self.components.contains(n) => {
                    (QItemKind::Component(n.clone()), named(n, it.ty.span))
                }
                TypeKind::Generic(g, args)
                    if g == "Option"
                        && args.len() == 1
                        && type_name(&args[0]).is_some_and(|n| self.components.contains(n)) =>
                {
                    let n = type_name(&args[0]).unwrap_or("").to_string();
                    (
                        QItemKind::Optional(n.clone()),
                        TypeExpr {
                            kind: TypeKind::Option(Box::new(named(&n, it.ty.span))),
                            span: it.ty.span,
                        },
                    )
                }
                _ => {
                    // `Option<X>` points at `X`
                    let (n, at) = match &it.ty.kind {
                        TypeKind::Generic(g, args) if g == "Option" && args.len() == 1 => {
                            (type_name(&args[0]).unwrap_or(""), args[0].span)
                        }
                        _ => (type_name(&it.ty).unwrap_or(""), it.ty.span),
                    };
                    self.not_a_component(
                        n,
                        at,
                        "a query item is `Entity`, a component, or `Option<Component>`",
                        "write `query<mut Health, Entity, Option<Regen>>`",
                    );
                    ok = false;
                    continue;
                }
            };
            if it.mutable && !matches!(kind, QItemKind::Component(_) | QItemKind::Optional(_)) {
                self.err("E0222", "`mut` applies to components", it.ty.span, "");
                ok = false;
            }
            row_fields.push(FieldDecl {
                name: ident(&format!("f{k}"), it.ty.span),
                ty,
                export: false,
                state: false,
                default: None,
                attrs: vec![],
                doc: String::new(),
                span: it.ty.span,
            });
            items.push(QItem {
                kind,
                mutable: it.mutable,
            });
        }
        let mut filters = Vec::new();
        for f in &q.filters {
            let kind = f.kind.name.as_str();
            if !["with", "without", "changed", "added", "any_of"].contains(&kind) {
                self.err(
                    "E0222",
                    format!("`{kind}` is not a query filter"),
                    f.kind.span,
                    "the filters are with, without, changed, added and any_of",
                );
                ok = false;
                continue;
            }
            let mut names = Vec::new();
            for t in &f.types {
                match type_name(t) {
                    Some(n) if self.components.contains(n) => names.push(n.to_string()),
                    n => {
                        self.not_a_component(
                            n.unwrap_or(""),
                            t.span,
                            "a filter takes component types",
                            "",
                        );
                        ok = false;
                    }
                }
            }
            filters.push((kind.to_string(), names));
        }
        if !ok {
            return None;
        }
        let row = format!("$Row{id}");
        self.extra_structs.push(Item::Struct(StructDecl {
            name: ident(&row, span),
            fields: row_fields,
            span,
            data: false,
            attrs: vec![],
            doc: String::new(),
        }));
        let any_mut = items.iter().any(|i| i.mutable);
        let mut fetch_params = vec![param("id", named("int", span), span)];
        let rows_ty = list_of(named(&row, span));
        self.declare_host(vec![host_fn(
            &format!("fetch_{id}"),
            fetch_params.clone(),
            Some(rows_ty.clone()),
            span,
        )]);
        if any_mut {
            fetch_params.push(param("rows", rows_ty, span));
            self.declare_host(vec![host_fn(
                &format!("commit_{id}"),
                fetch_params,
                None,
                span,
            )]);
        }
        self.info.queries.push(QueryInfo {
            id,
            system: self.cur_system.clone(),
            items: items.clone(),
            filters,
            row,
            span,
        });
        self.cur_queries.push(id);
        Some(QuerySetup { id, items, any_mut })
    }

    /// The body of the closure of a `filter`/`take_while` over a `mut` query, with the names of its
    /// parameter (`|t|`, or `|(e, t)|` for several items) standing for the cells of the row.
    fn cells_closure(
        &mut self,
        f: Expr,
        n: usize,
        cell: &dyn Fn(usize) -> Expr,
        at: Span,
    ) -> Option<Expr> {
        let bad = |this: &mut Self| {
            this.err(
                "E0271",
                "this closure does not take the items of the query",
                at,
                "it takes the row: `|t| ..` for one item, `|(e, t)| ..` for several",
            );
            None
        };
        let ExprKind::Closure { params, body, .. } = f.kind else {
            return bad(self);
        };
        if params.len() != 1 {
            return bad(self);
        }
        let mut body = *body;
        let names: Vec<Option<String>> = if n == 1 {
            vec![Some(params[0].name.name.clone())]
        } else {
            let ExprKind::Match { scrut, mut arms } = body.kind else {
                return bad(self);
            };
            let is_param = matches!(&scrut.kind, ExprKind::Path(p) if *p == params[0].name.name);
            if !is_param || arms.len() != 1 {
                return bad(self);
            }
            let arm = arms.remove(0);
            let PatKind::Tuple(ps) = arm.pat.kind else {
                return bad(self);
            };
            if ps.len() != n {
                return bad(self);
            }
            body = arm.body;
            ps.iter()
                .map(|p| match &p.kind {
                    PatKind::Bind(b) => Some(b.clone()),
                    _ => None,
                })
                .collect()
        };
        let map: HashMap<String, Expr> = names
            .iter()
            .enumerate()
            .filter_map(|(k, nm)| nm.as_ref().map(|nm| (nm.clone(), cell(k))))
            .collect();
        let mut sub = Subst {
            map,
            scopes: Vec::new(),
            requires_fix: None,
            entity_props: None,
            errors: Vec::new(),
            methods: HashSet::new(),
            rc: HashMap::new(),
            owner: String::new(),
            n_tmp: 0,
        };
        sub.expr(&mut body);
        self.diags.append(&mut sub.errors);
        Some(body)
    }

    /// A query that is not the iterable of a `for` (a read-only one): its rows as an iterator,
    /// `fetch(id).iter().map(|row| (row.f0, row.f1))`, so `.filter(..)`, `.count()`, `.collect()`
    /// and the rest of the adapters follow.
    fn query_source(&mut self, q: QueryExpr, span: Span) -> Expr {
        let Some(QuerySetup { id, items, any_mut }) = self.query_setup(&q, span) else {
            return Expr {
                kind: ExprKind::Error,
                span,
            };
        };
        if any_mut {
            self.err(
                "E0271",
                "a `mut` query is written back by a `for` loop",
                span,
                "write `for (var t, en) in query<mut T, E>() { .. }` (it takes `.filter(..)`, `.take_while(..)`, `.skip(n)` and `.take(n)`), or query without `mut` to read copies",
            );
            return Expr {
                kind: ExprKind::Error,
                span,
            };
        }
        let fetch = Expr {
            kind: ExprKind::Call {
                callee: Box::new(path(&format!("{QUERY_MODULE}::fetch_{id}"), span)),
                args: vec![Arg {
                    var: false,
                    expr: int(id as i64, span),
                }],
            },
            span,
        };
        let row = path("$row", span);
        let cells: Vec<Expr> = (0..items.len())
            .map(|k| field(row.clone(), &format!("f{k}"), span))
            .collect();
        let item = if cells.len() == 1 {
            cells.into_iter().next().unwrap_or(row)
        } else {
            Expr {
                kind: ExprKind::Tuple(cells),
                span,
            }
        };
        let map_fn = Expr {
            kind: ExprKind::Closure {
                params: vec![ClosureParam {
                    name: ident("$row", span),
                    ty: None,
                }],
                ret: None,
                body: Box::new(item),
            },
            span,
        };
        let iter = Expr {
            kind: ExprKind::Call {
                callee: Box::new(field(fetch, "iter", span)),
                args: vec![],
            },
            span,
        };
        Expr {
            kind: ExprKind::Call {
                callee: Box::new(field(iter, "map", span)),
                args: vec![Arg {
                    var: false,
                    expr: map_fn,
                }],
            },
            span,
        }
    }

    fn query_loop(
        &mut self,
        q: QueryExpr,
        vars: Vec<(Ident, bool)>,
        body: Block,
        span: Span,
        adapters: Vec<(String, Span, Vec<Arg>)>,
    ) -> Expr {
        let Some(QuerySetup { id, items, any_mut }) = self.query_setup(&q, span) else {
            return Expr {
                kind: ExprKind::Error,
                span,
            };
        };
        if vars.len() != items.len() {
            self.err(
                "E0224",
                format!(
                    "the query has {} items but the loop names {} variables",
                    items.len(),
                    vars.len()
                ),
                span,
                "write one name per query item: `for (e, var health, regen) in query<Entity, mut Health, Regen>()`",
            );
            return Expr {
                kind: ExprKind::Error,
                span,
            };
        }
        for ((v, var_flag), it) in vars.iter().zip(&items) {
            if !it.mutable && *var_flag {
                self.err(
                    "E0224",
                    format!("`{}` is not `mut` in the query", v.name),
                    v.span,
                    "write `mut` before the component in `query<..>` to write it",
                );
            }
            if !it.mutable
                && matches!(it.kind, QItemKind::Component(_))
                && let Some(sp) = wb::first_mutation(&body, &v.name)
            {
                self.err(
                    "E0265",
                    format!("`{}` is read-only: its query item is not `mut`", v.name),
                    sp,
                    "write `mut` before the component in `query<..>` to change it; a change to a read-only copy would be lost",
                );
            }
        }
        // the loop: `for $i in 0..$q.len() { body }` with the loop names standing for the cells
        let (qn, iname) = (format!("$q{id}"), format!("$i{id}"));
        let cell = |k: usize| {
            field(
                Expr {
                    kind: ExprKind::Index(Box::new(path(&qn, span)), Box::new(path(&iname, span))),
                    span,
                },
                &format!("f{k}"),
                span,
            )
        };
        let mut sub = Subst {
            map: vars
                .iter()
                .enumerate()
                .map(|(k, (v, _))| (v.name.clone(), cell(k)))
                .collect(),
            scopes: Vec::new(),
            requires_fix: None,
            entity_props: None,
            errors: Vec::new(),
            methods: HashSet::new(),
            rc: HashMap::new(),
            owner: String::new(),
            n_tmp: 0,
        };
        let mut body = body;
        if any_mut {
            // the rows are a snapshot that is written back after the loop: a wait inside would
            // write back what the world has since changed
            let coros = &self.coro_fns;
            let waits = |n: &str| {
                coros.contains(n)
                    || crate::hostmod::module("time").is_some_and(|m| m.function(n).is_some())
            };
            if let Some(sp) = wb::first_suspension(&body.stmts, &body.tail, &waits) {
                self.err(
                    "E0269",
                    "a `mut` query is held across a suspension",
                    sp,
                    "the rows are written back after the loop and would be stale: do the waiting outside the loop, or query again after it",
                );
            }
        }
        sub.block(&mut body);
        // the adapters of a chain over a `mut` query run on the cells before the body
        let mut outer: Vec<Stmt> = Vec::new();
        if !adapters.is_empty() {
            let mut guards: Vec<Stmt> = Vec::new();
            for (k, (name, at, mut args)) in adapters.into_iter().enumerate() {
                let tmp = |what: &str| format!("${what}{id}_{k}");
                let not_cond = |c: Expr| Expr {
                    kind: ExprKind::Unary(UnOp::Not, Box::new(c)),
                    span,
                };
                let when = |c: Expr, then: Vec<Stmt>| {
                    Stmt::Expr(Expr {
                        kind: ExprKind::If {
                            cond: Box::new(c),
                            then: Block {
                                stmts: then,
                                tail: None,
                                span,
                            },
                            els: None,
                        },
                        span,
                    })
                };
                let add = |name: &str, by: i64| {
                    Stmt::Expr(Expr {
                        kind: ExprKind::Assign {
                            op: Some(BinOp::Add),
                            lhs: Box::new(path(name, span)),
                            rhs: Box::new(int(by, span)),
                        },
                        span,
                    })
                };
                match name.as_str() {
                    "filter" | "take_while" if args.len() == 1 => {
                        let Some(cond) =
                            self.cells_closure(args.remove(0).expr, items.len(), &cell, at)
                        else {
                            continue;
                        };
                        let exit = if name == "filter" {
                            ExprKind::Continue
                        } else {
                            ExprKind::Break
                        };
                        guards.push(when(
                            not_cond(cond),
                            vec![Stmt::Expr(Expr { kind: exit, span })],
                        ));
                    }
                    "skip" | "take" if args.len() == 1 => {
                        let (limit, count) = (tmp("lim"), tmp("n"));
                        outer.push(Stmt::Let(LetStmt {
                            mutable: false,
                            name: ident(&limit, span),
                            ty: None,
                            init: args.remove(0).expr,
                            span,
                        }));
                        outer.push(Stmt::Let(LetStmt {
                            mutable: true,
                            name: ident(&count, span),
                            ty: None,
                            init: int(0, span),
                            span,
                        }));
                        let below = Expr {
                            kind: ExprKind::Binary(
                                if name == "skip" { BinOp::Lt } else { BinOp::Ge },
                                Box::new(path(&count, span)),
                                Box::new(path(&limit, span)),
                            ),
                            span,
                        };
                        if name == "skip" {
                            guards.push(when(
                                below,
                                vec![
                                    add(&count, 1),
                                    Stmt::Expr(Expr {
                                        kind: ExprKind::Continue,
                                        span,
                                    }),
                                ],
                            ));
                        } else {
                            guards.push(when(
                                below,
                                vec![Stmt::Expr(Expr {
                                    kind: ExprKind::Break,
                                    span,
                                })],
                            ));
                            guards.push(add(&count, 1));
                        }
                    }
                    other => {
                        self.err(
                            "E0271",
                            format!("`{other}` cannot follow a `mut` query"),
                            at,
                            "a `for` over a `mut` query takes `filter`, `take_while`, `skip` and `take`; after `map` or `collect` the items are copies, so query without `mut`",
                        );
                    }
                }
            }
            guards.append(&mut body.stmts);
            body.stmts = guards;
        }
        let len = Expr {
            kind: ExprKind::Call {
                callee: Box::new(field(path(&qn, span), "len", span)),
                args: vec![],
            },
            span,
        };
        let for_loop = Expr {
            kind: ExprKind::For {
                var: ident(&iname, span),
                var2: None,
                vars: vec![],
                iter: Box::new(Expr {
                    kind: ExprKind::Range(Box::new(int(0, span)), Box::new(len), false),
                    span,
                }),
                body,
            },
            span,
        };
        let fetch = Expr {
            kind: ExprKind::Call {
                callee: Box::new(path(&format!("{QUERY_MODULE}::fetch_{id}"), span)),
                args: vec![Arg {
                    var: false,
                    expr: int(id as i64, span),
                }],
            },
            span,
        };
        let mut stmts = vec![Stmt::Let(LetStmt {
            mutable: any_mut,
            name: ident(&qn, span),
            ty: None,
            init: fetch,
            span,
        })];
        stmts.append(&mut outer);
        stmts.push(Stmt::Expr(for_loop));
        if any_mut {
            stmts.push(Stmt::Expr(Expr {
                kind: ExprKind::Call {
                    callee: Box::new(path(&format!("{QUERY_MODULE}::commit_{id}"), span)),
                    args: vec![
                        Arg {
                            var: false,
                            expr: int(id as i64, span),
                        },
                        Arg {
                            var: false,
                            expr: path(&qn, span),
                        },
                    ],
                },
                span,
            }));
        }
        Expr {
            kind: ExprKind::Block(Block {
                stmts,
                tail: None,
                span,
            }),
            span,
        }
    }
}

// ---- after the checker --------------------------------------------------------------------

/// Checks that need types: behaviour state, components, events and messages are **plain data**
/// (every field prim-shaped), because the host copies them as runs of slots.
pub fn validate(hir: &Hir, info: &EcsInfo) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let tys = crate::ty::Types {
        structs: &hir.structs,
        tab: &hir.tab,
    };
    let mut check = |name: &str, what: &str, span: Span| {
        let Some(sid) = hir.structs.iter().position(|s| s.name == name) else {
            return;
        };
        if hir.structs[sid].heap {
            let bad = hir.structs[sid]
                .fields
                .iter()
                .find(|f| tys.is_rc(f.ty))
                .map(|f| (f.name.clone(), tys.name(f.ty)));
            let detail = match bad {
                Some((f, t)) => format!("field `{f}` has the heap type `{t}`"),
                None => "it has a heap-shaped field".to_string(),
            };
            out.push(
                Diagnostic::error(
                    "E0226",
                    format!("{what} `{name}` must be plain data: {detail}"),
                    span,
                )
                .with_help("a behaviour may hold strings, lists, maps, sets, `Curve` and `Gradient` (the host keeps them outside the flat instance); a payload enum, a struct with such a field, and anything in a component, event or message must be plain data"),
            );
        }
    };
    for b in &info.behaviours {
        check(&b.name, "behaviour", b.span);
    }
    for c in info.components.iter().filter(|c| !c.host) {
        check(&c.name, "component", c.span);
    }
    for e in info.events.iter().filter(|c| !c.host) {
        check(&e.name, "event", e.span);
    }
    for m in info.messages.iter().filter(|c| !c.host) {
        check(&m.name, "message", m.span);
    }
    // a script resource is copied in and out as a run of slots too: a `string` field used to
    // crash the VM (bead .101); it is now an error (`Fire.name` as a string belongs in a component of
    // the host, or in a behaviour, which may hold strings)
    for r in info.resources.iter().filter(|c| !c.host) {
        check(&r.name, "resource", r.span);
    }
    // `after: [x]` / `before: [x]` that name nothing order nothing (the runtime ignores them): a typo is an error
    let sys: Vec<&str> = info.systems.iter().map(|s| s.name.as_str()).collect();
    let beh: Vec<&str> = info.behaviours.iter().map(|b| b.name.as_str()).collect();
    let order_check = |out: &mut Vec<Diagnostic>,
                       owner: &str,
                       what: &str,
                       kw: &str,
                       names: &[String],
                       known: &[&str],
                       span: Span| {
        for n in names {
            if known.contains(&n.as_str()) {
                continue;
            }
            let mut d = Diagnostic::error(
                "E0268",
                format!(
                    "{what} `{owner}` is ordered `{kw}: [{n}]`, but the program has no {what} `{n}`"
                ),
                span,
            );
            if let Some(s) = crate::check::suggest_name(n, known.iter().copied()) {
                d = d.with_help(format!("a {what} with a similar name exists: `{s}`"));
            } else {
                d = d.with_help(format!(
                    "{what}s in other files are written with their module: `{kw}: [module::name]`"
                ));
            }
            out.push(d);
        }
    };
    for s in &info.systems {
        order_check(&mut out, &s.name, "system", "after", &s.after, &sys, s.span);
        order_check(
            &mut out, &s.name, "system", "before", &s.before, &sys, s.span,
        );
    }
    for b in &info.behaviours {
        order_check(
            &mut out,
            &b.name,
            "behaviour",
            "after",
            &b.after,
            &beh,
            b.span,
        );
        order_check(
            &mut out,
            &b.name,
            "behaviour",
            "before",
            &b.before,
            &beh,
            b.span,
        );
    }
    out
}

pub use crate::ecs_wb::{UnusedQueryItem, unused_query_items};
