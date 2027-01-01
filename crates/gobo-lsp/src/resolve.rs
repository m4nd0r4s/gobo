//! Names: what every identifier of a file refers to. A scope walk over the AST the parser
//! produced (before the ECS and coroutine desugaring, so the spans are the author's), using the
//! checker's type trace for the one thing a scope walk cannot know: the type of the receiver in
//! `x.field` and `x.method()`. The result drives go to definition, find references, rename,
//! document highlights, semantic tokens, hover and the scope part of completion.
use gobo_core::analysis::Analysis;
use gobo_syntax::Span;
use gobo_syntax::ast::*;
use std::collections::HashMap;

pub type DefId = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefKind {
    Function,
    Coro,
    Method,
    CoroMethod,
    HostFn,
    Struct,
    Data,
    Enum,
    Variant,
    Trait,
    Behaviour,
    Component,
    Event,
    Message,
    Resource,
    System,
    Hook,
    Export,
    State,
    Field,
    Param,
    SelfParam,
    Local,
    TypeParam,
    Test,
    Module,
}

impl DefKind {
    /// The short tag the outline shows (`export`, `var`, `coro`, `behav`, ...).
    pub fn tag(self) -> &'static str {
        match self {
            DefKind::Function | DefKind::HostFn => "fn",
            DefKind::Coro | DefKind::CoroMethod => "coro",
            DefKind::Method => "method",
            DefKind::Struct => "struct",
            DefKind::Data => "data",
            DefKind::Enum => "enum",
            DefKind::Variant => "variant",
            DefKind::Trait => "trait",
            DefKind::Behaviour => "behaviour",
            DefKind::Component => "component",
            DefKind::Event => "event",
            DefKind::Message => "message",
            DefKind::Resource => "resource",
            DefKind::System => "system",
            DefKind::Hook => "on",
            DefKind::Export => "export",
            DefKind::State => "var",
            DefKind::Field => "field",
            DefKind::Param | DefKind::SelfParam => "param",
            DefKind::Local => "let",
            DefKind::TypeParam => "type",
            DefKind::Test => "test",
            DefKind::Module => "module",
        }
    }
    pub fn is_type(self) -> bool {
        matches!(
            self,
            DefKind::Struct
                | DefKind::Data
                | DefKind::Enum
                | DefKind::Trait
                | DefKind::Behaviour
                | DefKind::Component
                | DefKind::Event
                | DefKind::Message
                | DefKind::Resource
                | DefKind::TypeParam
        )
    }
    pub fn is_local(self) -> bool {
        matches!(
            self,
            DefKind::Param | DefKind::SelfParam | DefKind::Local | DefKind::TypeParam
        )
    }
    pub fn is_callable(self) -> bool {
        matches!(
            self,
            DefKind::Function
                | DefKind::Coro
                | DefKind::Method
                | DefKind::CoroMethod
                | DefKind::HostFn
                | DefKind::System
        )
    }
}

/// Where a definition lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The file being analysed.
    User,
    /// The standard prelude (no location to show).
    Prelude,
    /// The i-th interface file of the workspace.
    Interface(usize),
    /// A function the compiler provides (`print`, `log::*`; no place to go to).
    Builtin,
    /// A type a `use asset` made from an asset's schema (no place to go to).
    Asset,
    /// Another file of the same project (L4d): the i-th file of the project, in path order.
    Project(usize),
}

#[derive(Clone, Debug)]
pub struct Def {
    pub name: String,
    /// The module of the file the definition is in (`bullets`; empty for a lone script, the
    /// prelude and the host): `module::name` is the name the program gives it.
    pub module: String,
    pub kind: DefKind,
    pub origin: Origin,
    /// The span of the name at the definition.
    pub span: Span,
    /// The whole declaration (for the outline and the "go to" range).
    pub full: Span,
    pub parent: Option<DefId>,
    pub doc: String,
    /// A one-line summary: the signature of a function, `name: type` of a field.
    pub detail: String,
    /// The attributes as written (`@range(0, 180)`), for the Details line of a hover.
    pub attrs: Vec<String>,
    /// For a local or parameter: where it can be used.
    pub scope: Option<Span>,
    /// A function that takes `var self` (calling it changes the receiver).
    pub mutating: bool,
    /// A `coro` function.
    pub coro: bool,
    /// For a function: its parameters as `(name, written type, var)`, without `self`.
    pub params: Vec<(String, String, bool)>,
}

impl Def {
    /// Is `name` the name the program gives it (without building that name)?
    pub fn is_named(&self, name: &str) -> bool {
        match (self.module.is_empty(), self.origin) {
            (false, Origin::User | Origin::Project(_)) => {
                name.len() == self.module.len() + 2 + self.name.len()
                    && name.starts_with(self.module.as_str())
                    && name[self.module.len()..].starts_with("::")
                    && name.ends_with(self.name.as_str())
            }
            _ => self.name == name,
        }
    }

    /// The name the program gives it: `bullets::Bullet` for an item of the module `bullets`.
    pub fn qualified(&self) -> String {
        match (self.module.is_empty(), self.origin) {
            (false, Origin::User | Origin::Project(_)) => format!("{}::{}", self.module, self.name),
            _ => self.name.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ref {
    pub span: Span,
    pub def: DefId,
    /// The reference is assigned to (`x = 1`, `x += 1`).
    pub write: bool,
}

pub struct SymbolIndex {
    pub defs: Vec<Def>,
    /// Sorted by `span.start`.
    pub refs: Vec<Ref>,
    /// Definitions by name at the top level (types, functions, behaviours).
    pub globals: HashMap<String, DefId>,
    /// `(type, method)` and `(type, field)` tables, for completion after a dot.
    pub methods: HashMap<(String, String), DefId>,
    pub fields: HashMap<(String, String), DefId>,
    pub variants: HashMap<(String, String), DefId>,
    pub host_qualified: HashMap<String, DefId>,
    /// The types `use asset` made, by `alias::Type`.
    pub asset_types: HashMap<String, DefId>,
}

/// One `use asset "path" as alias` of the file, with what the provider said about it.
#[derive(Clone, Debug)]
pub struct AssetInfo {
    pub alias: String,
    pub path: String,
    pub alias_span: Span,
    pub path_span: Span,
    pub schema: Option<gobo_core::assets::AssetSchema>,
}

impl AssetInfo {
    /// The markdown the editor shows for the asset: kind, path and the types it provides.
    pub fn summary(&self) -> String {
        let mut s = format!(
            "```gobo
use asset \"{}\" as {}\n```",
            self.path, self.alias
        );
        match &self.schema {
            None => s.push_str("\n\n_no schema: the asset provider does not know this path_"),
            Some(sc) => {
                if !sc.kind.is_empty() {
                    s.push_str(&format!("\n\nA {} asset.", sc.kind));
                }
                for ty in sc.type_names() {
                    let fields = sc.fields_of(&ty).unwrap_or(&[]);
                    s.push_str(&format!(
                        "\n\n```gobo\n{}\n```",
                        asset_struct_text(&self.alias, &ty, fields)
                    ));
                }
            }
        }
        s
    }
}

pub fn asset_struct_text(
    alias: &str,
    ty: &str,
    fields: &[gobo_core::assets::AssetField],
) -> String {
    let mut s = format!("struct {alias}::{ty} {{\n");
    for f in fields {
        match &f.default {
            Some(d) => s.push_str(&format!("    {}: {} = {d}\n", f.name, f.ty)),
            None => s.push_str(&format!("    {}: {}\n", f.name, f.ty)),
        }
    }
    s.push('}');
    s
}

impl SymbolIndex {
    /// The reference or definition under `offset`: `(span, def)`.
    pub fn at(&self, offset: u32) -> Option<(Span, DefId)> {
        let hit = |s: Span| s.start <= offset && offset <= s.end;
        if let Some(r) = self.refs.iter().find(|r| hit(r.span)) {
            return Some((r.span, r.def));
        }
        self.defs
            .iter()
            .enumerate()
            .find(|(_, d)| d.origin == Origin::User && !d.span.is_empty() && hit(d.span))
            .map(|(i, d)| (d.span, i))
    }
    /// Every reference to `def`, plus its definition when it is in this file; the flag says
    /// "this one writes" (a definition does not).
    pub fn uses_of(&self, def: DefId) -> Vec<(Span, bool)> {
        let mut v: Vec<(Span, bool)> = Vec::new();
        let d = &self.defs[def];
        if d.origin == Origin::User && !d.span.is_empty() {
            v.push((d.span, false));
        }
        v.extend(
            self.refs
                .iter()
                .filter(|r| r.def == def)
                .map(|r| (r.span, r.write)),
        );
        v.sort_by_key(|(s, _)| s.start);
        v.dedup_by_key(|(s, _)| *s);
        v
    }
    pub fn find(&self, name: &str, kind: impl Fn(DefKind) -> bool) -> Option<DefId> {
        self.defs
            .iter()
            .position(|d| d.name == name && kind(d.kind))
    }
}

/// The items of one interface file, for the resolver.
pub struct InterfaceFile<'a> {
    pub index: usize,
    pub module: &'a Module,
}

/// Another file of the project, for the resolver: its items are declared (flat, by bare name)
/// before the file's own, so the file's names win.
pub struct ProjectDecl<'a> {
    /// The file's place in the project (what [`Origin::Project`] holds).
    pub index: usize,
    pub module: &'a str,
    pub ast: &'a Module,
}

struct Resolver<'a> {
    /// The module of the items being declared (a project's files each have one).
    cur_module: String,
    /// The modules of the project: a type the checker calls `bullets::Bullet` is `Bullet` here.
    modules: &'a std::collections::HashSet<String>,
    src: &'a str,
    an: &'a Analysis,
    ty_at: &'a HashMap<(u32, u32), gobo_core::ty::Ty>,
    defs: Vec<Def>,
    refs: Vec<Ref>,
    globals: HashMap<String, DefId>,
    /// `(type, field)` of structs, components, behaviours and enum variants (`Enum::Variant`).
    fields: HashMap<(String, String), DefId>,
    /// `(type, method)`.
    methods: HashMap<(String, String), DefId>,
    /// Variants by `(enum, variant)`.
    variants: HashMap<(String, String), DefId>,
    /// Host functions by qualified name, and by bare name (for `use` and unique names).
    host_qualified: HashMap<String, DefId>,
    host_bare: HashMap<String, Vec<DefId>>,
    imports: HashMap<String, DefId>,
    /// `(name, def)`, innermost last.
    scope: Vec<(String, DefId)>,
    behaviour_methods: HashMap<String, DefId>,
    impl_type: Option<String>,
    assets: &'a [AssetInfo],
    asset_types: HashMap<String, DefId>,
    asset_alias: HashMap<String, DefId>,
}

/// Build the index of one file. `iface` are the interface files, in order; `user` the parsed
/// module of the file; `prelude` its prelude items.
#[allow(clippy::too_many_arguments)]
pub fn index(
    src: &str,
    user: &Module,
    prelude: &Module,
    iface: &[InterfaceFile<'_>],
    an: &Analysis,
    ty_at: &HashMap<(u32, u32), gobo_core::ty::Ty>,
    assets: &[AssetInfo],
    project: &[ProjectDecl<'_>],
    module: &str,
    modules: &std::collections::HashSet<String>,
) -> SymbolIndex {
    let mut r = Resolver {
        cur_module: String::new(),
        modules,
        src,
        an,
        ty_at,
        defs: Vec::new(),
        refs: Vec::new(),
        globals: HashMap::new(),
        fields: HashMap::new(),
        methods: HashMap::new(),
        variants: HashMap::new(),
        host_qualified: HashMap::new(),
        host_bare: HashMap::new(),
        imports: HashMap::new(),
        scope: Vec::new(),
        behaviour_methods: HashMap::new(),
        impl_type: None,
        assets,
        asset_types: HashMap::new(),
        asset_alias: HashMap::new(),
    };
    // 1. declarations: the prelude, the interfaces, then the file (the user's names win)
    r.declare_items(prelude, Origin::Prelude);
    r.declare_items(&gobo_core::builtin_interface(), Origin::Builtin);
    for f in iface {
        r.declare_items(f.module, Origin::Interface(f.index));
    }
    for p in project {
        r.cur_module = p.module.to_string();
        r.declare_items(p.ast, Origin::Project(p.index));
    }
    r.cur_module = module.to_string();
    r.declare_items(user, Origin::User);
    // 2. bodies and references
    for it in &user.items {
        r.walk_item(it);
    }
    r.refs.sort_by_key(|x| (x.span.start, x.span.end));
    r.refs.dedup_by(|a, b| a.span == b.span && a.def == b.def);
    SymbolIndex {
        defs: r.defs,
        refs: r.refs,
        globals: r.globals,
        methods: r.methods,
        fields: r.fields,
        variants: r.variants,
        host_qualified: r.host_qualified,
        asset_types: r.asset_types,
    }
}

pub fn ty_text(t: &TypeExpr) -> String {
    match &t.kind {
        TypeKind::Named(n) => n.clone(),
        TypeKind::Generic(n, a) => format!(
            "{n}<{}>",
            a.iter().map(ty_text).collect::<Vec<_>>().join(", ")
        ),
        TypeKind::List(i) => format!("[{}]", ty_text(i)),
        TypeKind::Option(i) => format!("{}?", ty_text(i)),
        TypeKind::Unit => "()".into(),
        TypeKind::Tuple(a) => format!("({})", a.iter().map(ty_text).collect::<Vec<_>>().join(", ")),
        TypeKind::Fn(a, r) => format!(
            "fn({}) -> {}",
            a.iter().map(ty_text).collect::<Vec<_>>().join(", "),
            ty_text(r)
        ),
        TypeKind::Infer | TypeKind::Error => "_".into(),
    }
}

fn fn_signature(f: &FnDecl, name: &str) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            if p.name.name == "self" {
                if p.var {
                    "var self".to_string()
                } else {
                    "self".to_string()
                }
            } else {
                format!(
                    "{}{}: {}",
                    if p.var { "var " } else { "" },
                    p.name.name,
                    ty_text(&p.ty)
                )
            }
        })
        .collect();
    let generics = if f.generics.is_empty() {
        String::new()
    } else {
        format!(
            "<{}>",
            f.generics
                .iter()
                .map(|g| {
                    if g.bounds.is_empty() {
                        g.name.name.clone()
                    } else {
                        format!(
                            "{}: {}",
                            g.name.name,
                            g.bounds
                                .iter()
                                .map(|b| b.name.as_str())
                                .collect::<Vec<_>>()
                                .join(" + ")
                        )
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let ret = f
        .ret
        .as_ref()
        .map_or(String::new(), |t| format!(" -> {}", ty_text(t)));
    format!(
        "{}fn {name}{generics}({}){ret}",
        if f.coro { "coro " } else { "" },
        params.join(", ")
    )
}

fn fn_params(f: &FnDecl) -> Vec<(String, String, bool)> {
    f.params
        .iter()
        .filter(|p| p.name.name != "self")
        .map(|p| (p.name.name.clone(), ty_text(&p.ty), p.var))
        .collect()
}

fn is_ident_text(s: &str) -> bool {
    let mut cs = s.chars();
    matches!(cs.next(), Some(c) if c.is_alphabetic() || c == '_')
        && cs.all(|c| c.is_alphanumeric() || c == '_')
}

impl Resolver<'_> {
    fn text(&self, s: Span) -> &str {
        self.src.get(s.start as usize..s.end as usize).unwrap_or("")
    }

    /// An identifier that really is written at its span (synthetic nodes are skipped).
    fn real(&self, id: &Ident) -> bool {
        !id.span.is_empty() && self.text(id.span) == id.name && is_ident_text(&id.name)
    }

    fn add_def(&mut self, mut d: Def) -> DefId {
        if matches!(d.origin, Origin::User | Origin::Project(_)) {
            d.module = self.cur_module.clone();
        }
        self.defs.push(d);
        self.defs.len() - 1
    }

    fn base_def(name: &str, kind: DefKind, origin: Origin, span: Span, full: Span) -> Def {
        Def {
            name: name.to_string(),
            module: String::new(),
            kind,
            origin,
            span,
            full,
            parent: None,
            doc: String::new(),
            detail: String::new(),
            attrs: Vec::new(),
            scope: None,
            mutating: false,
            coro: false,
            params: Vec::new(),
        }
    }

    fn global(&mut self, name: &str, id: DefId, origin: Origin) {
        // the user's names shadow the prelude's; the first declaration wins within a file
        match self.globals.get(name) {
            Some(&old) if self.defs[old].origin == origin => {}
            _ => {
                self.globals.insert(name.to_string(), id);
            }
        }
    }

    // ---- declarations ---------------------------------------------------------------------

    fn declare_items(&mut self, m: &Module, origin: Origin) {
        let mut module = String::new();
        for it in &m.items {
            match it {
                Item::Fn(f) => {
                    let host =
                        !f.has_body && matches!(origin, Origin::Interface(_) | Origin::Builtin);
                    let (kind, name) = if host {
                        (
                            DefKind::HostFn,
                            if module.is_empty() {
                                f.name.name.clone()
                            } else {
                                format!("{module}::{}", f.name.name)
                            },
                        )
                    } else if f.coro {
                        (DefKind::Coro, f.name.name.clone())
                    } else {
                        (DefKind::Function, f.name.name.clone())
                    };
                    let mut d = Self::base_def(&name, kind, origin, f.name.span, f.span);
                    d.doc = f.doc.clone();
                    d.detail = fn_signature(f, &name);
                    d.coro = f.coro;
                    d.params = fn_params(f);
                    let id = self.add_def(d);
                    if host {
                        self.host_qualified.insert(name.clone(), id);
                        // `log::info` is never reached as a bare `info` (see the checker)
                        if origin != Origin::Builtin || !name.starts_with("log::") {
                            self.host_bare
                                .entry(f.name.name.clone())
                                .or_default()
                                .push(id);
                        }
                    } else {
                        self.global(&f.name.name, id, origin);
                    }
                }
                Item::System(f) => {
                    let mut d =
                        Self::base_def(&f.name.name, DefKind::System, origin, f.name.span, f.span);
                    d.doc = f.doc.clone();
                    d.detail = format!(
                        "system {}",
                        fn_signature(f, &f.name.name).trim_start_matches("fn ")
                    );
                    d.params = fn_params(f);
                    let id = self.add_def(d);
                    self.global(&f.name.name, id, origin);
                }
                Item::Struct(s) => {
                    let kind = if s.data {
                        DefKind::Data
                    } else {
                        DefKind::Struct
                    };
                    self.declare_struct(s, kind, origin);
                }
                Item::Ecs(e) => {
                    let kind = match e.kind {
                        EcsKind::Component => DefKind::Component,
                        EcsKind::Event => DefKind::Event,
                        EcsKind::Message => DefKind::Message,
                        EcsKind::Resource => DefKind::Resource,
                    };
                    self.declare_struct(&e.decl, kind, origin);
                }
                Item::Enum(e) => self.declare_enum(e, origin),
                Item::Trait(t) => {
                    let mut d =
                        Self::base_def(&t.name.name, DefKind::Trait, origin, t.name.span, t.span);
                    d.doc = t.doc.clone();
                    d.detail = format!("trait {}", t.name.name);
                    let tid = self.add_def(d);
                    self.global(&t.name.name, tid, origin);
                    for f in &t.methods {
                        self.declare_method(f, &t.name.name, tid, origin);
                    }
                }
                Item::Impl(i) => {
                    // `impl<T> [T]` and `impl<T> T?` of the prelude: the methods of the built-in lists and options
                    let ty = match &i.ty.kind {
                        TypeKind::Named(n) | TypeKind::Generic(n, _) => n.clone(),
                        TypeKind::List(_) => "[]".to_string(),
                        TypeKind::Option(_) => "?".to_string(),
                        _ => continue,
                    };
                    let parent = self.globals.get(&ty).copied();
                    for f in &i.methods {
                        self.declare_method(f, &ty, parent.unwrap_or(usize::MAX), origin);
                    }
                }
                Item::Behaviour(b) => self.declare_behaviour(b, origin),
                Item::Module(id) => module = id.name.clone(),
                Item::UseAsset(u) if origin == Origin::User => self.declare_asset(u),
                Item::UseAsset(_) | Item::Use(_) | Item::Test(_) | Item::Validate(_) => {}
            }
        }
    }

    /// `use asset "path" as alias`: the alias, the types its schema makes and their fields.
    fn declare_asset(&mut self, u: &UseAssetDecl) {
        let Some(info) = self.assets.iter().find(|a| a.alias == u.alias.name) else {
            return;
        };
        let mut d = Self::base_def(
            &u.alias.name,
            DefKind::Module,
            Origin::User,
            u.alias.span,
            u.span,
        );
        d.detail = format!("asset \"{}\"", u.path);
        d.doc = info.summary();
        let alias_def = self.add_def(d);
        self.asset_alias.insert(u.alias.name.clone(), alias_def);
        let Some(schema) = &info.schema else { return };
        for ty in schema.type_names() {
            let fields = schema.fields_of(&ty).unwrap_or(&[]);
            let qualified = format!("{}::{ty}", u.alias.name);
            let mut sd = Self::base_def(
                &qualified,
                DefKind::Struct,
                Origin::Asset,
                u.alias.span,
                u.span,
            );
            sd.detail = asset_struct_text(&u.alias.name, &ty, fields);
            sd.doc = format!("From the asset \"{}\".", u.path);
            let sid = self.add_def(sd);
            self.asset_types.insert(qualified.clone(), sid);
            for f in fields {
                let mut fd =
                    Self::base_def(&f.name, DefKind::Field, Origin::Asset, u.alias.span, u.span);
                fd.parent = Some(sid);
                fd.doc = f.doc.clone();
                fd.detail = format!("{}: {}", f.name, f.ty);
                let id = self.add_def(fd);
                self.fields
                    .entry((qualified.clone(), f.name.clone()))
                    .or_insert(id);
            }
        }
    }

    fn declare_enum(&mut self, e: &EnumDecl, origin: Origin) {
        let mut d = Self::base_def(&e.name.name, DefKind::Enum, origin, e.name.span, e.span);
        d.doc = e.doc.clone();
        d.attrs = e.attrs.iter().map(|a| a.text.clone()).collect();
        // `@state`, `@substate(..)` and `@computed(..)` are what the hover shows of an enum
        let state_attr = e
            .attrs
            .iter()
            .find(|a| matches!(a.name.name.as_str(), "state" | "substate" | "computed"));
        d.detail = match state_attr {
            Some(a) => format!("{} enum {}", a.text, e.name.name),
            None => format!("enum {}", e.name.name),
        };
        let eid = self.add_def(d);
        self.global(&e.name.name, eid, origin);
        for v in &e.variants {
            let mut vd =
                Self::base_def(&v.name.name, DefKind::Variant, origin, v.name.span, v.span);
            vd.parent = Some(eid);
            vd.doc = v.doc.clone();
            vd.detail = if v.fields.is_empty() {
                format!("{}::{}", e.name.name, v.name.name)
            } else if v.named {
                format!(
                    "{}::{} {{ {} }}",
                    e.name.name,
                    v.name.name,
                    v.fields
                        .iter()
                        .map(|(n, t)| format!("{}: {}", n.name, ty_text(t)))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            } else {
                format!(
                    "{}::{}({})",
                    e.name.name,
                    v.name.name,
                    v.fields
                        .iter()
                        .map(|(n, t)| {
                            // `Level(n: int)`: the label is part of what the editor shows
                            if n.name.starts_with(|c: char| c.is_ascii_digit()) {
                                ty_text(t)
                            } else {
                                format!("{}: {}", n.name, ty_text(t))
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let vid = self.add_def(vd);
            self.variants
                .insert((e.name.name.clone(), v.name.name.clone()), vid);
            for (fname, fty) in &v.fields {
                let mut fd =
                    Self::base_def(&fname.name, DefKind::Field, origin, fname.span, fname.span);
                fd.parent = Some(vid);
                fd.detail = format!("{}: {}", fname.name, ty_text(fty));
                let fid = self.add_def(fd);
                self.fields.insert(
                    (
                        format!("{}::{}", e.name.name, v.name.name),
                        fname.name.clone(),
                    ),
                    fid,
                );
            }
        }
    }

    fn declare_behaviour(&mut self, b: &BehaviourDecl, origin: Origin) {
        let mut d = Self::base_def(
            &b.name.name,
            DefKind::Behaviour,
            origin,
            b.name.span,
            b.span,
        );
        d.doc = b.doc.clone();
        d.detail = if b.requires.is_empty() {
            format!("@behaviour struct {}", b.name.name)
        } else {
            format!(
                "@behaviour(requires: [{}]) struct {}",
                b.requires
                    .iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                b.name.name
            )
        };
        d.attrs = b
            .attrs
            .iter()
            .filter(|a| a.name.name != "behaviour")
            .map(|a| a.text.clone())
            .collect();
        let bid = self.add_def(d);
        self.global(&b.name.name, bid, origin);
        for f in &b.fields {
            self.declare_field(f, &b.name.name, bid, origin, true);
        }
        for f in &b.fns {
            self.declare_method(f, &b.name.name, bid, origin);
        }
        for h in &b.hooks {
            let mut hd = Self::base_def(&h.name.name, DefKind::Hook, origin, h.name.span, h.span);
            hd.parent = Some(bid);
            hd.doc = h.doc.clone();
            hd.detail = format!(
                "on {}({})",
                h.name.name,
                h.params
                    .iter()
                    .map(|p| format!("{}: {}", p.name.name, ty_text(&p.ty)))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            hd.attrs = h.attrs.iter().map(|a| a.text.clone()).collect();
            self.add_def(hd);
        }
    }

    fn declare_struct(&mut self, s: &StructDecl, kind: DefKind, origin: Origin) {
        let mut d = Self::base_def(&s.name.name, kind, origin, s.name.span, s.span);
        d.doc = s.doc.clone();
        d.detail = format!("{} {}", kind.tag(), s.name.name);
        d.attrs = s.attrs.iter().map(|a| a.text.clone()).collect();
        let sid = self.add_def(d);
        self.global(&s.name.name, sid, origin);
        for f in &s.fields {
            self.declare_field(f, &s.name.name, sid, origin, false);
        }
    }

    fn declare_field(
        &mut self,
        f: &FieldDecl,
        owner: &str,
        parent: DefId,
        origin: Origin,
        behaviour: bool,
    ) {
        let kind = if f.export {
            DefKind::Export
        } else if behaviour {
            DefKind::State
        } else {
            DefKind::Field
        };
        let mut d = Self::base_def(&f.name.name, kind, origin, f.name.span, f.span);
        d.parent = Some(parent);
        d.doc = f.doc.clone();
        d.detail = format!("{}: {}", f.name.name, ty_text(&f.ty));
        d.attrs = f.attrs.iter().map(|a| a.text.clone()).collect();
        let id = self.add_def(d);
        self.fields
            .entry((owner.to_string(), f.name.name.clone()))
            .or_insert(id);
    }

    fn declare_method(&mut self, f: &FnDecl, owner: &str, parent: DefId, origin: Origin) {
        let has_self = f.params.iter().any(|p| p.name.name == "self");
        let kind = if f.coro {
            DefKind::CoroMethod
        } else if has_self {
            DefKind::Method
        } else {
            DefKind::Function
        };
        let mut d = Self::base_def(&f.name.name, kind, origin, f.name.span, f.span);
        d.parent = (parent != usize::MAX).then_some(parent);
        d.doc = f.doc.clone();
        d.detail = fn_signature(f, &f.name.name);
        d.mutating = f.params.iter().any(|p| p.name.name == "self" && p.var);
        d.coro = f.coro;
        d.params = fn_params(f);
        d.attrs = f.attrs.iter().map(|a| a.text.clone()).collect();
        let id = self.add_def(d);
        self.methods
            .entry((owner.to_string(), f.name.name.clone()))
            .or_insert(id);
    }

    // ---- references -----------------------------------------------------------------------

    fn add_ref(&mut self, span: Span, def: DefId, write: bool) {
        if !span.is_empty() {
            self.refs.push(Ref { span, def, write });
        }
    }

    /// A type name written in the file.
    fn type_ref(&mut self, t: &TypeExpr) {
        match &t.kind {
            TypeKind::Named(n) => {
                let tail = n.rsplit("::").next().unwrap_or(n);
                let span = Span::new(t.span.end.saturating_sub(tail.len() as u32), t.span.end);
                if self.text(span) != tail {
                    return;
                }
                if n.contains("::")
                    && self.asset_ref(n, Span::new(t.span.end - n.len() as u32, t.span.end))
                {
                    return;
                }
                if let Some(&(_, id)) = self
                    .scope
                    .iter()
                    .rev()
                    .find(|(v, id)| v == tail && self.defs[*id].kind == DefKind::TypeParam)
                {
                    self.add_ref(span, id, false);
                } else if let Some(&id) = self.globals.get(tail) {
                    self.add_ref(span, id, false);
                }
            }
            TypeKind::Generic(n, args) => {
                let tail = n.rsplit("::").next().unwrap_or(n);
                let span = Span::new(t.span.start, t.span.start + tail.len() as u32);
                if self.text(span) == tail
                    && let Some(&id) = self.globals.get(tail)
                {
                    self.add_ref(span, id, false);
                }
                for a in args {
                    self.type_ref(a);
                }
            }
            TypeKind::List(i) | TypeKind::Option(i) => self.type_ref(i),
            TypeKind::Tuple(a) => a.iter().for_each(|x| self.type_ref(x)),
            TypeKind::Fn(a, r) => {
                a.iter().for_each(|x| self.type_ref(x));
                self.type_ref(r);
            }
            TypeKind::Unit | TypeKind::Infer | TypeKind::Error => {}
        }
    }

    fn declare_local(&mut self, id: &Ident, kind: DefKind, scope_end: u32) -> Option<DefId> {
        if !self.real(id) {
            return None;
        }
        let mut d = Self::base_def(&id.name, kind, Origin::User, id.span, id.span);
        d.scope = Some(Span::new(id.span.end, scope_end.max(id.span.end)));
        let ty = self
            .an
            .trace
            .locals
            .iter()
            .find(|l| l.span == id.span && l.name == id.name)
            .map(|l| self.an.ty_name(l.ty));
        d.detail = match ty {
            Some(t) => format!("{}: {t}", id.name),
            None => id.name.clone(),
        };
        let did = self.add_def(d);
        self.scope.push((id.name.clone(), did));
        Some(did)
    }

    fn ty_name_at(&self, span: Span) -> Option<String> {
        let ty = *self.ty_at.get(&(span.start, span.end))?;
        let n = self.an.ty_name(ty);
        let n = n.trim_end_matches('?');
        // the checker names a type of another file `module::Name`; the index keeps bare names
        let n = match n.rsplit_once("::") {
            Some((m, tail)) if self.modules.contains(m) => tail,
            _ => n,
        };
        is_ident_text(n).then(|| n.to_string())
    }

    /// The receiver's type name: from the trace, else from the enclosing `impl`/behaviour for `self`.
    fn receiver_type(&self, base: &Expr) -> Option<String> {
        if let Some(n) = self.ty_name_at(base.span) {
            return Some(n);
        }
        if matches!(&base.kind, ExprKind::Path(p) if p == "self") {
            return self.impl_type.clone();
        }
        None
    }

    fn lookup_value(&self, name: &str) -> Option<DefId> {
        self.scope
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, d)| *d)
    }

    fn resolve_fn_name(&self, name: &str) -> Option<DefId> {
        if let Some(&m) = self.behaviour_methods.get(name) {
            return Some(m);
        }
        if let Some(&id) = self.globals.get(name) {
            return Some(id);
        }
        if let Some(&id) = self.imports.get(name) {
            return Some(id);
        }
        if let Some(&id) = self.host_qualified.get(name) {
            return Some(id);
        }
        match self.host_bare.get(name) {
            Some(v) if v.len() == 1 => Some(v[0]),
            _ => None,
        }
    }

    /// Is `head` (as written before the last `::`) a module of the project, or its last segment
    /// (`use enemies::formation` lets `formation::f` name it)?
    fn is_module_path(&self, head: &str) -> bool {
        self.modules
            .iter()
            .any(|m| m == head || m.rsplit("::").next() == Some(head))
    }

    /// A path written as a value or a callee: `x`, `f`, `Mood::Idle`, `time::dt`, `Timer::once`.
    fn path_ref(&mut self, name: &str, span: Span, write: bool) {
        if self.text(span) != name {
            return;
        }
        if name.contains("::") && self.asset_ref(name, span) {
            return;
        }
        if let Some((head, tail)) = name.rsplit_once("::") {
            let tail_span = Span::new(span.end - tail.len() as u32, span.end);
            let head_ty = head.rsplit("::").next().unwrap_or(head);
            let head_span = Span::new(
                span.end - tail.len() as u32 - 2 - head_ty.len() as u32,
                span.end - tail.len() as u32 - 2,
            );
            if let Some(&v) = self.variants.get(&(head_ty.to_string(), tail.to_string())) {
                self.add_ref(tail_span, v, false);
                if let Some(&e) = self.globals.get(head_ty) {
                    self.add_ref(head_span, e, false);
                }
            } else if let Some(&m) = self.methods.get(&(head_ty.to_string(), tail.to_string())) {
                self.add_ref(tail_span, m, false);
                if let Some(&t) = self.globals.get(head_ty) {
                    self.add_ref(head_span, t, false);
                }
            } else if let Some(&h) = self.host_qualified.get(name) {
                self.add_ref(span, h, false);
            } else if let Some(&t) = self.globals.get(head_ty) {
                self.add_ref(head_span, t, false);
            } else if self.is_module_path(head)
                && let Some(&g) = self.globals.get(tail)
            {
                // `bullets::spawn(..)`, `formation::volley(..)`: a function of another file
                self.add_ref(tail_span, g, false);
            }
            return;
        }
        if let Some(d) = self.lookup_value(name) {
            self.add_ref(span, d, write);
        } else if let Some(d) = self.resolve_fn_name(name) {
            self.add_ref(span, d, false);
        }
    }

    /// `alias::Type` written at `span`: refer to the alias and to the type the asset made.
    fn asset_ref(&mut self, name: &str, span: Span) -> bool {
        let Some(&ty) = self.asset_types.get(name) else {
            return false;
        };
        let (alias, tail) = name.split_once("::").unwrap_or((name, ""));
        let alias_span = Span::new(span.start, span.start + alias.len() as u32);
        let tail_span = Span::new(span.end - tail.len() as u32, span.end);
        if let Some(&a) = self.asset_alias.get(alias) {
            self.add_ref(alias_span, a, false);
        }
        self.add_ref(tail_span, ty, false);
        true
    }

    // ---- the walk -------------------------------------------------------------------------

    fn walk_item(&mut self, it: &Item) {
        match it {
            Item::Fn(f) | Item::System(f) => self.walk_fn(f, None),
            Item::Struct(s) => self.walk_struct(s),
            Item::Ecs(e) => self.walk_struct(&e.decl),
            Item::Enum(e) => {
                for v in &e.variants {
                    for (_, t) in &v.fields {
                        self.type_ref(t);
                    }
                    self.attr_args(&v.attrs);
                }
                self.attr_args(&e.attrs);
            }
            Item::Trait(t) => {
                for f in &t.methods {
                    self.walk_fn(f, Some(&t.name.name));
                }
            }
            Item::Impl(i) => {
                self.type_ref(&i.ty);
                if let Some(tn) = &i.trait_name
                    && let Some(&id) = self
                        .globals
                        .get(tn.name.rsplit("::").next().unwrap_or(&tn.name))
                {
                    self.add_ref(tn.span, id, false);
                }
                let ty = match &i.ty.kind {
                    TypeKind::Named(n) | TypeKind::Generic(n, _) => Some(n.clone()),
                    _ => None,
                };
                let saved = self.impl_type.take();
                self.impl_type = ty.clone();
                for f in &i.methods {
                    self.walk_fn(f, ty.as_deref());
                }
                self.impl_type = saved;
            }
            Item::Validate(v) => {
                if let Some(&id) = self.globals.get(&v.target.name) {
                    self.add_ref(v.target.span, id, false);
                }
                let mark = self.scope.len();
                self.declare_local(&v.param, DefKind::Param, v.body.span.end);
                if let Some(t) = &v.ret {
                    self.type_ref(t);
                }
                self.walk_block(&v.body);
                self.scope.truncate(mark);
            }
            Item::Test(t) => {
                let mark = self.scope.len();
                self.walk_block(&t.body);
                self.scope.truncate(mark);
            }
            Item::Use(u) => {
                // `use game::{a, b}`: the imported names refer to the host's functions
                let module: Vec<&str> = u.path.iter().map(|p| p.name.as_str()).collect();
                let module = module.join("::");
                for (i, n) in u.names.iter().enumerate() {
                    // `use game::play as p`: the file knows it as `p`
                    let rename = u.renames.get(i).and_then(Option::as_ref);
                    let q = format!("{module}::{}", n.name);
                    if let Some(&id) = self.host_qualified.get(&q) {
                        self.add_ref(n.span, id, false);
                        if let Some(r) = rename {
                            self.add_ref(r.span, id, false);
                        }
                        self.imports
                            .insert(rename.unwrap_or(n).name.clone(), id);
                    } else if self.modules.contains(&module)
                        && let Some(&id) = self.globals.get(&n.name)
                        && matches!(self.defs[id].origin, Origin::Project(_))
                    {
                        // `use bullets::Bullet`: the name goes to the item in the other file
                        self.add_ref(n.span, id, false);
                        if let Some(r) = rename {
                            self.add_ref(r.span, id, false);
                        }
                    }
                }
            }
            Item::Behaviour(b) => self.walk_behaviour(b),
            Item::UseAsset(u) => {
                if let Some(&id) = self.asset_alias.get(&u.alias.name) {
                    self.add_ref(u.alias.span, id, false);
                }
            }
            Item::Module(_) => {}
        }
    }

    fn attr_args(&mut self, attrs: &[Attr]) {
        for a in attrs {
            for e in &a.args {
                self.walk_expr(e);
            }
        }
    }

    fn walk_struct(&mut self, s: &StructDecl) {
        self.attr_args(&s.attrs);
        for f in &s.fields {
            self.type_ref(&f.ty);
            self.attr_args(&f.attrs);
            if let Some(d) = &f.default {
                self.walk_expr(d);
            }
        }
    }

    fn walk_behaviour(&mut self, b: &BehaviourDecl) {
        let Some(&bid) = self.globals.get(&b.name.name) else {
            return;
        };
        if self.defs[bid].origin != Origin::User {
            return;
        }
        for r in &b.requires {
            if let Some(&id) = self.globals.get(&r.name) {
                self.add_ref(r.span, id, false);
            }
        }
        self.attr_args(&b.attrs);
        // fields and methods are visible by their bare names; `self` is the instance
        let mark = self.scope.len();
        let field_ids: Vec<(String, DefId)> = self
            .defs
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                d.parent == Some(bid) && matches!(d.kind, DefKind::Export | DefKind::State)
            })
            .map(|(i, d)| (d.name.clone(), i))
            .collect();
        self.scope.extend(field_ids);
        let methods: HashMap<String, DefId> = self
            .defs
            .iter()
            .enumerate()
            .filter(|(_, d)| {
                d.parent == Some(bid)
                    && matches!(
                        d.kind,
                        DefKind::Method | DefKind::CoroMethod | DefKind::Function
                    )
            })
            .map(|(i, d)| (d.name.clone(), i))
            .collect();
        let saved_methods = std::mem::replace(&mut self.behaviour_methods, methods);
        let saved_impl = self.impl_type.replace(b.name.name.clone());
        let mut sd = Self::base_def(
            "self",
            DefKind::SelfParam,
            Origin::User,
            b.name.span,
            b.name.span,
        );
        sd.detail = format!("self: {}", b.name.name);
        sd.scope = Some(b.span);
        let self_id = self.add_def(sd);
        self.scope.push(("self".into(), self_id));
        for f in &b.fields {
            self.type_ref(&f.ty);
            self.attr_args(&f.attrs);
            if let Some(d) = &f.default {
                self.walk_expr(d);
            }
        }
        for h in &b.hooks {
            let m = self.scope.len();
            self.attr_args(&h.attrs);
            for p in &h.params {
                self.type_ref(&p.ty);
                self.declare_local(&p.name, DefKind::Param, h.body.span.end);
            }
            self.walk_block(&h.body);
            self.scope.truncate(m);
        }
        for f in &b.fns {
            self.walk_fn(f, Some(&b.name.name));
        }
        self.scope.truncate(mark);
        self.behaviour_methods = saved_methods;
        self.impl_type = saved_impl;
    }

    fn walk_fn(&mut self, f: &FnDecl, owner: Option<&str>) {
        let mark = self.scope.len();
        self.attr_args(&f.attrs);
        for g in &f.generics {
            self.declare_local(&g.name, DefKind::TypeParam, f.span.end);
            for b in &g.bounds {
                if let Some(&id) = self.globals.get(&b.name) {
                    self.add_ref(b.span, id, false);
                }
            }
        }
        for p in &f.params {
            if p.name.name == "self" {
                if let Some(id) = self.declare_local(&p.name, DefKind::SelfParam, f.body.span.end) {
                    self.defs[id].detail = format!("self: {}", owner.unwrap_or("Self"));
                }
            } else {
                self.type_ref(&p.ty);
                self.declare_local(&p.name, DefKind::Param, f.body.span.end);
            }
        }
        if let Some(t) = &f.ret {
            self.type_ref(t);
        }
        let saved_impl = self.impl_type.clone();
        if let Some(o) = owner {
            self.impl_type = Some(o.to_string());
        }
        if f.has_body {
            self.walk_block(&f.body);
        }
        self.impl_type = saved_impl;
        self.scope.truncate(mark);
    }

    fn walk_block(&mut self, b: &Block) {
        let mark = self.scope.len();
        for s in &b.stmts {
            match s {
                Stmt::Let(l) => {
                    self.walk_expr(&l.init);
                    if let Some(t) = &l.ty {
                        self.type_ref(t);
                    }
                    self.declare_local(&l.name, DefKind::Local, b.span.end);
                }
                Stmt::Expr(e) => self.walk_expr(e),
            }
        }
        if let Some(t) = &b.tail {
            self.walk_expr(t);
        }
        self.scope.truncate(mark);
    }

    fn walk_expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Unit
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Error => {}
            ExprKind::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.walk_expr(x);
                    }
                }
            }
            ExprKind::Path(n) => self.path_ref(n, e.span, false),
            ExprKind::Unary(_, i) | ExprKind::Try(i) | ExprKind::MustDiverge(i) => {
                self.walk_expr(i)
            }
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
                self.walk_expr(a);
                self.walk_expr(b);
            }
            ExprKind::Assign { lhs, rhs, .. } => {
                self.walk_expr(rhs);
                self.walk_lvalue(lhs);
            }
            ExprKind::Call { callee, args } => {
                match &callee.kind {
                    ExprKind::Path(n) => self.path_ref(n, callee.span, false),
                    _ => self.walk_expr(callee),
                }
                for a in args {
                    self.walk_expr(&a.expr);
                }
            }
            ExprKind::Field(base, id) => {
                self.walk_expr(base);
                self.field_ref(base, id, false);
            }
            ExprKind::Cast(i, t) => {
                self.walk_expr(i);
                self.type_ref(t);
            }
            ExprKind::If { cond, then, els } => {
                self.walk_expr(cond);
                self.walk_block(then);
                if let Some(x) = els {
                    self.walk_expr(x);
                }
            }
            ExprKind::While { cond, body } => {
                self.walk_expr(cond);
                self.walk_block(body);
            }
            ExprKind::IfLet {
                pat,
                scrut,
                then,
                els,
            } => {
                self.walk_expr(scrut);
                let mark = self.scope.len();
                self.bind_pat(pat, then.span.end);
                self.walk_block(then);
                self.scope.truncate(mark);
                if let Some(x) = els {
                    self.walk_expr(x);
                }
            }
            ExprKind::For {
                var,
                var2,
                vars,
                iter,
                body,
            } => {
                self.walk_expr(iter);
                let mark = self.scope.len();
                if vars.is_empty() {
                    self.declare_local(var, DefKind::Local, body.span.end);
                    if let Some(v2) = var2 {
                        self.declare_local(v2, DefKind::Local, body.span.end);
                    }
                } else {
                    for (v, _) in vars {
                        self.declare_local(v, DefKind::Local, body.span.end);
                    }
                }
                self.walk_block(body);
                self.scope.truncate(mark);
            }
            ExprKind::Loop(b) | ExprKind::Block(b) => self.walk_block(b),
            ExprKind::Concurrent { body, .. } => self.walk_block(body),
            ExprKind::Access { base, ty, .. } => {
                if let Some(b) = base {
                    self.walk_expr(b);
                }
                self.type_ref(ty);
            }
            ExprKind::Query(q) => {
                for i in &q.items {
                    self.type_ref(&i.ty);
                }
                for f in &q.filters {
                    for t in &f.types {
                        self.type_ref(t);
                    }
                }
            }
            ExprKind::Removed(t) => self.type_ref(t),
            ExprKind::Return(v) => {
                if let Some(x) = v {
                    self.walk_expr(x);
                }
            }
            ExprKind::StructLit { name, fields } => {
                let key = if let Some((en, var)) = name.name.rsplit_once("::") {
                    self.path_ref(&name.name, name.span, false);
                    format!("{}::{}", en.rsplit("::").next().unwrap_or(en), var)
                } else {
                    if self.text(name.span) == name.name
                        && let Some(&id) = self.globals.get(&name.name)
                    {
                        self.add_ref(name.span, id, false);
                    }
                    name.name.clone()
                };
                for (fname, val) in fields {
                    if self.real(fname)
                        && let Some(&id) = self.fields.get(&(key.clone(), fname.name.clone()))
                    {
                        self.add_ref(fname.span, id, false);
                    }
                    self.walk_expr(val);
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(|x| self.walk_expr(x)),
            ExprKind::MapLit(kv) => {
                for (k, v) in kv {
                    self.walk_expr(k);
                    self.walk_expr(v);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.walk_expr(scrut);
                for a in arms {
                    let mark = self.scope.len();
                    self.bind_pat(&a.pat, a.span.end);
                    if let Some(g) = &a.guard {
                        self.walk_expr(g);
                    }
                    self.walk_expr(&a.body);
                    self.scope.truncate(mark);
                }
            }
            ExprKind::Closure { params, ret, body } => {
                let mark = self.scope.len();
                for p in params {
                    if let Some(t) = &p.ty {
                        self.type_ref(t);
                    }
                    self.declare_local(&p.name, DefKind::Param, body.span.end);
                }
                if let Some(t) = ret {
                    self.type_ref(t);
                }
                self.walk_expr(body);
                self.scope.truncate(mark);
            }
        }
    }

    /// The target of an assignment: the root path (or the field) is *written*.
    fn walk_lvalue(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Path(n) => self.path_ref(n, e.span, true),
            ExprKind::Field(base, id) => {
                self.walk_lvalue_base(base);
                self.field_ref(base, id, true);
            }
            ExprKind::Index(a, i) => {
                self.walk_lvalue_base(a);
                self.walk_expr(i);
            }
            _ => self.walk_expr(e),
        }
    }

    /// The base of an assigned place is written through, not read.
    fn walk_lvalue_base(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Path(n) => self.path_ref(n, e.span, true),
            ExprKind::Field(b, id) => {
                self.walk_lvalue_base(b);
                self.field_ref(b, id, true);
            }
            ExprKind::Index(a, i) => {
                self.walk_lvalue_base(a);
                self.walk_expr(i);
            }
            _ => self.walk_expr(e),
        }
    }

    /// `base.name`: a field of the receiver's type, or a method when it is called.
    fn field_ref(&mut self, base: &Expr, id: &Ident, write: bool) {
        if !self.real(id) {
            return;
        }
        let Some(ty) = self.receiver_type(base) else {
            return;
        };
        if let Some(&d) = self.fields.get(&(ty.clone(), id.name.clone())) {
            self.add_ref(id.span, d, write);
        } else if let Some(&m) = self.methods.get(&(ty, id.name.clone())) {
            self.add_ref(id.span, m, false);
        }
    }

    fn bind_pat(&mut self, p: &Pat, scope_end: u32) {
        match &p.kind {
            PatKind::Wild
            | PatKind::Int(_)
            | PatKind::Bool(_)
            | PatKind::Str(_)
            | PatKind::Range(..)
            | PatKind::Error => {}
            PatKind::Bind(n) => {
                let id = Ident {
                    name: n.clone(),
                    span: p.span,
                };
                self.declare_local(&id, DefKind::Local, scope_end);
            }
            PatKind::Path(path) => self.pat_path(path, p.span),
            PatKind::Variant(path, subs) => {
                let span = Span::new(p.span.start, p.span.start + path.len() as u32);
                self.pat_path(path, span);
                for s in subs {
                    self.bind_pat(s, scope_end);
                }
            }
            PatKind::Struct { path, fields, .. } => {
                let span = Span::new(p.span.start, p.span.start + path.len() as u32);
                self.pat_path(path, span);
                let key = path.rsplit_once("::").map_or(path.clone(), |(e, v)| {
                    format!("{}::{v}", e.rsplit("::").next().unwrap_or(e))
                });
                for (fname, sub) in fields {
                    if self.real(fname)
                        && let Some(&id) = self.fields.get(&(key.clone(), fname.name.clone()))
                    {
                        self.add_ref(fname.span, id, false);
                    }
                    match sub {
                        Some(s) => self.bind_pat(s, scope_end),
                        None => {
                            self.declare_local(fname, DefKind::Local, scope_end);
                        }
                    }
                }
            }
            PatKind::Tuple(xs) | PatKind::Or(xs) => {
                xs.iter().for_each(|x| self.bind_pat(x, scope_end))
            }
        }
    }

    fn pat_path(&mut self, path: &str, span: Span) {
        if self.text(span) != path {
            return;
        }
        if path.contains("::") {
            self.path_ref(path, span, false);
        } else if let Some(&id) = self.globals.get(path) {
            self.add_ref(span, id, false);
        }
    }
}
