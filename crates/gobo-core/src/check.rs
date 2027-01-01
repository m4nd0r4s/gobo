//! The type checker: AST -> HIR. Local bidirectional inference (an expected type flows down, so
//! `Vec3::new(0, 1, 0)` and `let x: float = 2` accept integer literals), no implicit `int`<->`float`
//! conversion otherwise. Errors carry codes (`E01xx`), spans, secondary labels and help text.
use crate::hir::*;
use crate::ty::*;
use gobo_syntax::ast::{self, BinOp, ExprKind, UnOp};
use gobo_syntax::{Diagnostic, Span};
use std::collections::HashMap;

mod closure;
mod coll;
mod fmt;
mod generic;
pub mod iter;
mod listm;
mod pat;
use listm::str_builtin;

/// Options of the checker.
#[derive(Clone, Copy, Debug)]
pub struct CheckOpts {
    /// The first `prelude_items` items of the module come from the prelude.
    pub prelude_items: usize,
    /// The `interface_items` items after the prelude come from a `.goboi` interface: its
    /// body-less functions are host functions, its types are shared with the host.
    pub interface_items: usize,
    /// Check function bodies. Off: only declarations (types, defaults, attributes, signatures),
    /// which is what the type table needs while the script is mid-edit.
    pub bodies: bool,
}

pub fn check(module: &ast::Module, host: &[HostSig]) -> Result<Hir, Vec<Diagnostic>> {
    check_with(
        module,
        host,
        CheckOpts {
            prelude_items: 0,
            interface_items: 0,
            bodies: true,
        },
    )
}

/// The attributes a field accepts (`@range(0, 10) export x: float`): what the editor completes
/// after `@` on a field, and the vocabulary of "unknown attribute" suggestions.
pub const FIELD_ATTRIBUTES: &[&str] = &[
    "range",
    "unit",
    "tooltip",
    "group",
    "subgroup",
    "header",
    "spacer",
    "readonly",
    "hidden",
    "advanced",
    "asset_filter",
    "color",
    "multiline",
    "file",
    "sealed",
    "was",
    "visible_if",
    "enabled_if",
    "on_edit",
    "enum_names",
    "node",
];

/// What the editor reads back from a check: the type of every expression and every local
/// declaration of the user's code (the prelude's and the interface's bodies are not traced, their
/// spans belong to other texts).
#[derive(Default, Debug)]
pub struct Trace {
    /// `(span, type)` of every checked expression, children before parents.
    pub exprs: Vec<(Span, Ty)>,
    /// Every declared local: parameters, `let`, loop variables, pattern bindings, closure
    /// parameters.
    pub locals: Vec<TraceLocal>,
}

#[derive(Clone, Debug)]
pub struct TraceLocal {
    pub name: String,
    pub span: Span,
    pub ty: Ty,
    pub mutable: bool,
}

/// The result of a check that keeps going: the HIR (partial when `diags` has errors) with the
/// diagnostics and the trace.
pub struct Checked {
    pub hir: Hir,
    pub diags: Vec<Diagnostic>,
    pub trace: Trace,
}

pub fn check_with(
    module: &ast::Module,
    host: &[HostSig],
    opts: CheckOpts,
) -> Result<Hir, Vec<Diagnostic>> {
    let c = check_impl(module, host, opts, false, "");
    if c.diags.is_empty() {
        Ok(c.hir)
    } else {
        Err(c.diags)
    }
}

/// As [`check_with`], but always returns the HIR and records the [`Trace`]: what the language
/// server uses on half-written code.
/// `src` is the text the user's items were parsed from (fix-its read the layout around a span).
pub fn check_traced<'a>(
    module: &ast::Module,
    host: &'a [HostSig],
    opts: CheckOpts,
    src: &'a str,
) -> Checked {
    check_impl(module, host, opts, true, src)
}

fn check_impl<'a>(
    module: &ast::Module,
    host: &'a [HostSig],
    opts: CheckOpts,
    trace: bool,
    src: &'a str,
) -> Checked {
    let mut cx = Checker {
        src,
        want_origin: None,
        trace: trace.then(Trace::default),
        tracing: false,
        skip: std::collections::HashSet::new(),
        opts,
        defaults: Vec::new(),
        decls: Vec::new(),
        pending_validators: Vec::new(),
        prelude_structs: 0,
        prelude_fns: 0,
        prelude_fn_items: 0,
        host,
        host_extra: Vec::new(),
        host_bare: HashMap::new(),
        imports: HashMap::new(),
        structs: Vec::new(),
        tab: TyTable::default(),
        strings: Vec::new(),
        str_ix: HashMap::new(),
        struct_ids: HashMap::new(),
        enum_ids: HashMap::new(),
        tuple_ix: HashMap::new(),
        result_ix: HashMap::new(),
        layout_done: false,
        pending_ftys: Vec::new(),
        fn_sigs: Vec::new(),
        instances: 0,
        fn_ids: HashMap::new(),
        tparams: Vec::new(),
        generic_fns: HashMap::new(),
        pending_inst: Vec::new(),
        traits: HashMap::new(),
        impls: std::collections::HashSet::new(),
        diags: Vec::new(),
        locals: Vec::new(),
        decl_spans: Vec::new(),
        scope: Vec::new(),
        ret: Ty::Unit,
        caps: Vec::new(),
        ctxs: Vec::new(),
        extra_fns: Vec::new(),
        closure_count: 0,
        depth: 0,
        n_update: 0,
        loops: Vec::new(),
        chains: HashMap::new(),
        n_stage: 0,
    };
    let fns = cx.run(module);
    Checked {
        hir: Hir {
            structs: cx.structs,
            tab: cx.tab,
            strings: cx.strings,
            decls: cx.decls,
            prelude_structs: cx.prelude_structs,
            prelude_fns: cx.prelude_fns,
            fns,
            host: host
                .iter()
                .cloned()
                .chain(cx.host_extra.iter().cloned())
                .collect(),
            ecs: Default::default(),
            asset_deps: Vec::new(),
        },
        diags: cx.diags,
        trace: cx.trace.unwrap_or_default(),
    }
}

/// A generic instance waiting for its body: function id, declaration, type arguments.
type PendingInstance = (u32, ast::FnDecl, Vec<(String, Ty)>);

/// `(name, type, span)` of the fields of one struct, before layout.
type FieldTys = Vec<(String, Ty, Span)>;

struct FnSig {
    params: Vec<(Ty, bool)>,
    ret: Ty,
    span: Span,
}

struct Checker<'h> {
    /// The source text of the user's file ("" when the caller gave none).
    src: &'h str,
    /// Where the type a coming `coerce` expects was written (an annotation, a return type).
    want_origin: Option<(Span, &'static str)>,
    /// The trace being recorded (the language server asks for it).
    trace: Option<Trace>,
    /// Record the expressions and locals being checked now (user code, not the prelude).
    tracing: bool,
    /// `(name, span)` of the declarations of the prelude and the interface: not traced.
    skip: std::collections::HashSet<(String, Span)>,
    opts: CheckOpts,
    defaults: Vec<Vec<Option<HExpr>>>,
    decls: Vec<DeclInfo>,
    pending_validators: Vec<(u32, String)>,
    prelude_structs: usize,
    prelude_fns: usize,
    /// How many `fn` items (generic or not) the prelude contributes.
    prelude_fn_items: usize,
    host: &'h [HostSig],
    /// Host functions declared by a `.goboi` interface (after the legacy ones in `host`),
    /// by qualified name, with the bare names that can reach them and the `use` imports.
    host_extra: Vec<HostSig>,
    host_bare: HashMap<String, Vec<usize>>,
    imports: HashMap<String, String>,
    structs: Vec<StructInfo>,
    tab: TyTable,
    strings: Vec<String>,
    str_ix: HashMap<String, u32>,
    struct_ids: HashMap<String, u32>,
    enum_ids: HashMap<String, u32>,
    /// Interned tuples (as anonymous structs) and `Result` instances.
    tuple_ix: HashMap<Vec<Ty>, u32>,
    result_ix: HashMap<(Ty, Ty), Ty>,
    /// Struct layout is final: new tuples and enum instances are laid out when created.
    layout_done: bool,
    /// Field types of structs created while the declared ones are still being laid out.
    pending_ftys: Vec<(usize, FieldTys)>,
    fn_sigs: Vec<FnSig>,
    /// How many instances of generic functions were made (see `MAX_INSTANCES`): not the functions the program declares.
    instances: usize,
    fn_ids: HashMap<String, u32>,
    /// Type parameters of the generic function being instantiated: name -> concrete type.
    tparams: Vec<(String, Ty)>,
    /// Generic functions by name (instantiated per call), the instances waiting for a body,
    /// declared traits and the `(trait, type)` pairs that have an `impl`.
    generic_fns: HashMap<String, ast::FnDecl>,
    pending_inst: Vec<PendingInstance>,
    traits: HashMap<String, ast::TraitDecl>,
    impls: std::collections::HashSet<(String, String)>,
    diags: Vec<Diagnostic>,
    // current function
    locals: Vec<Local>,
    decl_spans: Vec<Span>,
    scope: Vec<(String, LocalId)>,
    ret: Ty,
    /// The values the closure being checked captured: `(name, outer local, local inside)`.
    caps: Vec<Capture>,
    /// The state of the enclosing functions while a closure body is checked.
    ctxs: Vec<FnCtx>,
    /// Bodies of the closures met so far, with their function ids.
    extra_fns: Vec<(u32, HirFn)>,
    closure_count: u32,
    /// Nesting depth of the walk (it moves to a fresh stack segment every few levels).
    depth: u32,
    /// Counter of the temporaries `Foo { x: 1, ..base }` introduces.
    n_update: u32,
    /// The loops being checked, innermost last: whether a `break` was seen in it.
    loops: Vec<bool>,
    /// The iterators kept in `let`s of the current function (see [`iter`]).
    chains: HashMap<LocalId, iter::Chain>,
    n_stage: usize,
}

/// A value a closure captured (by value, when the closure was created).
struct Capture {
    name: String,
    outer: LocalId,
    inner: LocalId,
}

/// The per-function state of the checker, saved while a closure body is checked.
#[derive(Default)]
struct FnCtx {
    locals: Vec<Local>,
    decl_spans: Vec<Span>,
    scope: Vec<(String, LocalId)>,
    ret: Option<Ty>,
    caps: Vec<Capture>,
    loops: Vec<bool>,
    chains: HashMap<LocalId, iter::Chain>,
}

fn hx(ty: Ty, kind: HKind, span: Span) -> HExpr {
    HExpr { ty, kind, span }
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    // optimal string alignment: an adjacent swap (`glwo` for `glow`) costs one edit
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev2: Vec<usize> = vec![0; b.len() + 1];
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let c = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + c);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            cur.push(v);
        }
        prev2 = prev;
        prev = cur;
    }
    prev[b.len()]
}

/// The candidate closest to `name`, if one is close enough (for "did you mean").
pub fn suggest_name<'a>(name: &str, cands: impl Iterator<Item = &'a str>) -> Option<String> {
    suggest(name, cands)
}

fn suggest<'a>(name: &str, cands: impl Iterator<Item = &'a str>) -> Option<String> {
    let max = (name.len() / 3).max(1);
    cands
        .map(|c| (edit_distance(name, c), c))
        .filter(|(d, _)| *d <= max)
        .min_by_key(|(d, c)| (*d, *c)) // ties go to the alphabetically first: the same answer on every run
        .map(|(_, c)| c.to_string())
}

impl Checker<'_> {
    /// The host function a name refers to: a legacy bare name, a qualified `module::name`, a name
    /// imported with `use`, or a bare name that is unique across the interface's modules.
    fn find_host(&self, name: &str) -> Option<usize> {
        if let Some(i) = self.host.iter().position(|h| h.name == name) {
            return Some(i);
        }
        let n = self.host.len();
        let pos = |q: &str| {
            self.host_extra
                .iter()
                .position(|h| h.name == q)
                .map(|k| n + k)
        };
        if let Some(i) = pos(name) {
            return Some(i);
        }
        if let Some(q) = self.imports.get(name)
            && let Some(i) = pos(q)
        {
            return Some(i);
        }
        match self.host_bare.get(name) {
            Some(v) if v.len() == 1 => Some(v[0]),
            _ => None,
        }
    }

    fn host_sig(&self, i: usize) -> &HostSig {
        if i < self.host.len() {
            &self.host[i]
        } else {
            &self.host_extra[i - self.host.len()]
        }
    }

    fn tys(&self) -> Types<'_> {
        Types {
            structs: &self.structs,
            tab: &self.tab,
        }
    }
    fn ty_name(&self, t: Ty) -> String {
        self.tys().name(t)
    }
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.str_ix.get(s) {
            return i;
        }
        let i = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.str_ix.insert(s.to_string(), i);
        i
    }
    fn err(&mut self, d: Diagnostic) {
        self.diags.push(d);
    }

    // ---- items --------------------------------------------------------------------------

    fn run(&mut self, m: &ast::Module) -> Vec<HirFn> {
        if self.trace.is_some() {
            // the prelude's generic functions and methods are instantiated from a static table: their
            // spans are offsets in the prelude, so they are not traced either
            for f in generic::prelude_generics().values() {
                let base = f.name.name.rsplit("::").next().unwrap_or(&f.name.name);
                self.skip.insert((base.to_string(), f.span));
            }
            // the prelude's and the interface's declarations come before the user's
            let n = self.opts.prelude_items + self.opts.interface_items;
            for it in m.items.iter().take(n) {
                match it {
                    ast::Item::Fn(f) | ast::Item::System(f) => {
                        self.skip.insert((f.name.name.clone(), f.span));
                    }
                    ast::Item::Struct(s) => {
                        self.skip.insert((s.name.name.clone(), s.span));
                    }
                    ast::Item::Impl(i) => {
                        for f in &i.methods {
                            self.skip.insert((f.name.name.clone(), f.span));
                        }
                    }
                    _ => {}
                }
            }
        }
        for it in m.items.iter().take(self.opts.prelude_items) {
            match it {
                ast::Item::Struct(_) => self.prelude_structs += 1,
                ast::Item::Fn(f) => {
                    self.prelude_fn_items += 1;
                    if f.generics.is_empty() {
                        self.prelude_fns += 1;
                    }
                }
                _ => {}
            }
        }
        // 1. struct names
        let decls: Vec<&ast::StructDecl> = m
            .items
            .iter()
            .filter_map(|i| {
                if let ast::Item::Struct(s) = i {
                    Some(s)
                } else {
                    None
                }
            })
            .collect();
        let mut decl_ids: Vec<Option<u32>> = Vec::new();
        for s in &decls {
            if self.struct_ids.contains_key(&s.name.name) {
                self.err(Diagnostic::error(
                    "E0120",
                    format!("struct `{}` is defined twice", s.name.name),
                    s.name.span,
                ));
                decl_ids.push(None);
                continue;
            }
            let id = self.structs.len() as u32;
            self.struct_ids.insert(s.name.name.clone(), id);
            self.structs.push(StructInfo {
                name: s.name.name.clone(),
                fields: Vec::new(),
                width: 0,
                heap: false,
                nrc: 0,
                nprim: 0,
                tuple: false,
            });
            decl_ids.push(Some(id));
        }
        // 1b. enum names (the payload flag is known from the declaration, so shapes are too)
        let enum_decls: Vec<&ast::EnumDecl> = m
            .items
            .iter()
            .filter_map(|i| {
                if let ast::Item::Enum(e) = i {
                    Some(e)
                } else {
                    None
                }
            })
            .collect();
        let mut enum_of_decl: Vec<Option<u32>> = Vec::new();
        for e in &enum_decls {
            if self.struct_ids.contains_key(&e.name.name)
                || self.enum_ids.contains_key(&e.name.name)
            {
                self.err(Diagnostic::error(
                    "E0120",
                    format!("type `{}` is defined twice", e.name.name),
                    e.name.span,
                ));
                enum_of_decl.push(None);
                continue;
            }
            if e.variants.is_empty() {
                self.err(Diagnostic::error(
                    "E0183",
                    format!("enum `{}` has no variants", e.name.name),
                    e.name.span,
                ));
            }
            if e.variants.len() > 255 {
                self.err(Diagnostic::error(
                    "E0183",
                    format!("enum `{}` has more than 255 variants", e.name.name),
                    e.name.span,
                ));
            }
            let id = self.tab.enums.len() as u32;
            self.enum_ids.insert(e.name.name.clone(), id);
            self.tab.enums.push(EnumInfo {
                name: e.name.name.clone(),
                doc: e.doc.clone(),
                variants: Vec::new(),
                payload: e.variants.iter().any(|v| !v.fields.is_empty()),
                result: None,
            });
            enum_of_decl.push(Some(id));
        }
        // 2. field types
        let mut field_tys: Vec<Vec<(String, Ty, Span)>> = vec![Vec::new(); self.structs.len()];
        for (s, id) in decls.iter().zip(&decl_ids) {
            let Some(id) = *id else { continue };
            for f in &s.fields {
                let t = self.resolve_type(&f.ty);
                if field_tys[id as usize]
                    .iter()
                    .any(|(n, ..)| *n == f.name.name)
                {
                    self.err(Diagnostic::error(
                        "E0125",
                        format!("field `{}` is defined twice", f.name.name),
                        f.name.span,
                    ));
                    continue;
                }
                field_tys[id as usize].push((f.name.name.clone(), t, f.name.span));
            }
        }
        // 2b. variant payload types
        for (e, id) in enum_decls.iter().zip(&enum_of_decl) {
            let Some(id) = *id else { continue };
            let mut variants: Vec<VariantInfo> = Vec::new();
            for v in &e.variants {
                if variants.iter().any(|x| x.name == v.name.name) {
                    self.err(Diagnostic::error(
                        "E0184",
                        format!("variant `{}` is defined twice", v.name.name),
                        v.name.span,
                    ));
                    continue;
                }
                let mut fields: Vec<FieldInfo> = Vec::new();
                for (fname, fty) in &v.fields {
                    let t = self.resolve_type(fty);
                    if fields.iter().any(|f| f.name == fname.name) {
                        self.err(Diagnostic::error(
                            "E0125",
                            format!("field `{}` is defined twice", fname.name),
                            fname.span,
                        ));
                        continue;
                    }
                    fields.push(FieldInfo {
                        name: fname.name.clone(),
                        ty: t,
                        offset: 0,
                    });
                }
                let mut was = None;
                for a in &v.attrs {
                    match (a.name.name.as_str(), a.args.as_slice()) {
                        (
                            "was",
                            [
                                ast::Expr {
                                    kind: ExprKind::Str(s),
                                    ..
                                },
                            ],
                        ) => was = Some(s.clone()),
                        // a computed state's condition (read by the `state` pass)
                        ("when", [_]) => {}
                        _ => self.err(
                            Diagnostic::error(
                                "E0165",
                                format!("`@{}` is not an attribute of enum variants", a.name.name),
                                a.name.span,
                            )
                            .with_help("variants take `@was(\"OldName\")`"),
                        ),
                    }
                }
                variants.push(VariantInfo {
                    name: v.name.name.clone(),
                    fields,
                    named: v.named,
                    nrc: 0,
                    nprim: 1,
                    doc: v.doc.clone(),
                    was,
                });
            }
            self.tab.enums[id as usize].variants = variants;
            for a in e.attrs.iter().filter(|a| {
                !matches!(
                    a.name.name.as_str(),
                    "state" | "substate" | "computed" | "module"
                )
            }) {
                self.err(Diagnostic::error(
                    "E0165",
                    "attributes on enums are not supported yet",
                    a.span,
                ));
            }
        }
        // tuples met while resolving field types are laid out with the declared structs
        field_tys.resize(self.structs.len(), Vec::new());
        for (id, f) in std::mem::take(&mut self.pending_ftys) {
            field_tys[id] = f;
        }
        // 3. layout: infinite-size detection, heap or flat, slot offsets
        self.layout_all(&field_tys);
        for en in 0..self.tab.enums.len() {
            self.layout_variants(en);
        }
        self.layout_done = true;
        // 4. function signatures
        // host functions: the body-less `fn`s of a `.goboi` interface, under their `module`
        let (lo, hi) = (
            self.opts.prelude_items,
            self.opts.prelude_items + self.opts.interface_items,
        );
        let mut host_decls: Vec<(String, &ast::FnDecl)> = Vec::new();
        let mut cur_mod = String::new();
        for (ix, it) in m.items.iter().enumerate() {
            let in_iface = (lo..hi).contains(&ix);
            match it {
                ast::Item::Module(n) if in_iface => cur_mod = n.name.clone(),
                ast::Item::Fn(f) if !f.has_body => {
                    if in_iface {
                        host_decls.push((cur_mod.clone(), f));
                    } else {
                        self.err(
                            Diagnostic::error(
                                "E0210",
                                format!("function `{}` has no body", f.name.name),
                                f.name.span,
                            )
                            .with_help("only a `.goboi` interface declares functions without a body (host functions)"),
                        );
                    }
                }
                ast::Item::Use(u) => {
                    let prefix = u
                        .path
                        .iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join("::");
                    for (i, n) in u.names.iter().enumerate() {
                        let local = u.renames.get(i).and_then(Option::as_ref).unwrap_or(n);
                        self.imports
                            .insert(local.name.clone(), format!("{prefix}::{}", n.name));
                    }
                }
                _ => {}
            }
        }
        for (module, f) in &host_decls {
            let params: Vec<Ty> = f.params.iter().map(|p| self.resolve_type(&p.ty)).collect();
            let ret = f.ret.as_ref().map_or(Ty::Unit, |t| self.resolve_type(t));
            let qualified = if module.is_empty() {
                f.name.name.clone()
            } else {
                format!("{module}::{}", f.name.name)
            };
            if self.host_extra.iter().any(|h| h.name == qualified) {
                self.err(Diagnostic::error(
                    "E0120",
                    format!("host function `{qualified}` is declared twice"),
                    f.name.span,
                ));
                continue;
            }
            let idx = self.host.len() + self.host_extra.len();
            // the `log` module is reached as `log::info` (or by `use log::info`), never by a bare
            // `info`: `warn` and `error` are the prelude's, and `debug` or `trace` are names a script
            // is free to use
            if !crate::log::is_builtin(&qualified) || module.is_empty() {
                self.host_bare
                    .entry(f.name.name.clone())
                    .or_default()
                    .push(idx);
            }
            self.host_extra.push(HostSig {
                name: qualified,
                params,
                ret,
            });
        }
        let mut fn_decls: Vec<&ast::FnDecl> = m
            .items
            .iter()
            .filter_map(|i| {
                if let ast::Item::Fn(f) = i
                    && f.has_body
                {
                    Some(f)
                } else {
                    None
                }
            })
            .collect();
        // `validate T(self) -> [Problem] { .. }` is the function `validate$T(self: T)`
        let synth = self.validator_fns(m);
        fn_decls.extend(synth.iter());
        // methods of `impl` blocks are the functions `Type::method`
        let impl_fns = self.collect_impls(m);
        fn_decls.extend(impl_fns.iter());
        // `test "name" { .. }` is the function `test$name`
        let test_fns: Vec<ast::FnDecl> = m
            .items
            .iter()
            .filter_map(|i| match i {
                ast::Item::Test(t) => Some(ast::FnDecl {
                    name: ast::Ident {
                        name: format!("test${}", t.name),
                        span: t.span,
                    },
                    generics: Vec::new(),
                    has_body: true,
                    params: Vec::new(),
                    ret: None,
                    body: t.body.clone(),
                    span: t.span,
                    attrs: Vec::new(),
                    doc: String::new(),
                    coro: false,
                    fn_kw: 0,
                }),
                _ => None,
            })
            .collect();
        fn_decls.extend(test_fns.iter());
        // generic functions are instantiated at their calls
        let mut item_ix = 0usize;
        let prelude_items = self.prelude_fn_items;
        fn_decls.retain(|f| {
            let in_prelude = item_ix < prelude_items;
            item_ix += 1;
            if f.generics.is_empty() {
                return true;
            }
            // the prelude's generic functions are in a static table (`prelude_generics`); a module may
            // define one with the same name
            if in_prelude {
                return false;
            }
            if self.generic_fns.contains_key(&f.name.name) {
                self.diags.push(Diagnostic::error(
                    "E0120",
                    format!("function `{}` is defined twice", f.name.name),
                    f.name.span,
                ));
            } else {
                self.generic_fns.insert(f.name.name.clone(), (*f).clone());
            }
            false
        });
        let mut sig_of_decl = Vec::new();
        for f in &fn_decls {
            let params: Vec<(Ty, bool)> = f
                .params
                .iter()
                .map(|p| {
                    let t = self.resolve_type(&p.ty);
                    if p.var && self.tys().is_rc(t) {
                        self.err(Diagnostic::error(
                            "E0126",
                            "`var` parameters of heap values (strings, lists, heap structs) are not supported yet",
                            p.ty.span,
                        )
                        .with_help("take the value and return the new one"));
                    }
                    (t, p.var)
                })
                .collect();
            let ret = f.ret.as_ref().map_or(Ty::Unit, |t| self.resolve_type(t));
            if params.iter().any(|(_, v)| *v) && ret != Ty::Unit {
                self.err(
                    Diagnostic::error("E0127", "a function with `var` parameters must return `()`", f.name.span)
                        .with_help("L0 writes `var` parameters back through the argument slots; return the new value instead"),
                );
            }
            if let Some(&first_id) = self.fn_ids.get(&f.name.name) {
                let first = self.fn_sigs[first_id as usize].span;
                let mut d = Diagnostic::error(
                    "E0120",
                    format!("function `{}` is defined twice", f.name.name),
                    f.name.span,
                );
                if (first_id as usize) < self.prelude_fns {
                    d = d.with_help("this name is defined by the standard prelude");
                } else {
                    d = d.with_label(first, "first defined here");
                }
                self.err(d);
                sig_of_decl.push(None);
                continue;
            }
            if self.find_host(&f.name.name).is_some() {
                self.err(Diagnostic::error(
                    "E0124",
                    format!(
                        "function `{}` conflicts with a host function of the same name",
                        f.name.name
                    ),
                    f.name.span,
                ));
            }
            let id = self.fn_sigs.len() as u32;
            self.fn_ids.insert(f.name.name.clone(), id);
            self.fn_sigs.push(FnSig {
                params,
                ret,
                span: f.name.span,
            });
            sig_of_decl.push(Some(id));
        }
        // 4b. field defaults and attributes (the Studio-facing metadata)
        self.build_decls(&decls, &decl_ids);
        // 5. bodies
        let mut out: Vec<Option<HirFn>> = (0..self.fn_sigs.len()).map(|_| None).collect();
        for (f, id) in fn_decls.iter().zip(sig_of_decl) {
            let Some(id) = id else { continue };
            let mut h = if self.opts.bodies {
                self.fn_body(f, id)
            } else {
                self.fn_stub(f, id)
            };
            if let Some(t) = f.name.name.strip_prefix("test$") {
                h.attrs.test = true;
                h.attrs.test_name = Some(t.to_string());
            }
            out[id as usize] = Some(h);
        }
        // generic instances (checking one may create more)
        while let Some((id, decl, binds)) = self.pending_inst.pop() {
            self.tparams = binds;
            let h = if self.opts.bodies {
                self.fn_body(&decl, id)
            } else {
                self.fn_stub(&decl, id)
            };
            self.tparams.clear();
            if out.len() <= id as usize {
                out.resize_with(id as usize + 1, || None);
            }
            out[id as usize] = Some(h);
        }
        if out.len() < self.fn_sigs.len() {
            out.resize_with(self.fn_sigs.len(), || None);
        }
        // closure bodies
        for (id, h) in std::mem::take(&mut self.extra_fns) {
            out[id as usize] = Some(h);
        }
        out.into_iter().flatten().collect()
    }

    /// Decide which structs live on the heap and lay every struct out.
    ///
    /// * a struct that contains itself **by value** has infinite size (`E0123`);
    /// * a struct that takes part in a cycle through `T?` or `[T]` is a heap struct;
    /// * a struct with an rc-shaped field (string, list, heap struct, option of those) is a heap
    ///   struct too; everything else is flat (its fields side by side in prim slots).
    fn layout_all(&mut self, ftys: &[Vec<(String, Ty, Span)>]) {
        let n = self.structs.len();
        // by-value containment: struct i has a field of type Struct(j)
        let direct: Vec<Vec<usize>> = ftys
            .iter()
            .map(|fs| {
                fs.iter()
                    .filter_map(|(_, t, _)| match t {
                        Ty::Struct(j) => Some(*j as usize),
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        let mut bad = vec![false; n];
        let mut state = vec![0u8; n];
        fn dfs(i: usize, direct: &[Vec<usize>], state: &mut [u8], bad: &mut [bool]) {
            state[i] = 1;
            for &j in &direct[i] {
                if state[j] == 1 {
                    bad[i] = true;
                } else if state[j] == 0 {
                    dfs(j, direct, state, bad);
                }
            }
            state[i] = 2;
        }
        for i in 0..n {
            if state[i] == 0 {
                dfs(i, &direct, &mut state, &mut bad);
            }
        }
        for i in 0..n {
            if bad[i] {
                let span = ftys[i]
                    .iter()
                    .find(|(_, t, _)| matches!(t, Ty::Struct(_)))
                    .map_or(Span::new(0, 0), |f| f.2);
                let nm = self.structs[i].name.clone();
                self.err(
                    Diagnostic::error(
                        "E0123",
                        format!("struct `{nm}` contains itself and would have infinite size"),
                        span,
                    )
                    .with_help("wrap the recursive field in an option: `next: Node?`"),
                );
            }
        }
        // mentions (through `T?` and `[T]`) for the recursion test
        let mut mention: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (i, fs) in ftys.iter().enumerate() {
            for (_, t, _) in fs {
                let mut stack = vec![*t];
                while let Some(t) = stack.pop() {
                    match t {
                        Ty::Struct(j) => mention[i].push(j as usize),
                        Ty::List(k) => stack.push(self.tab.elem(k)),
                        Ty::Opt(k) => stack.push(self.tab.inner(k)),
                        _ => {}
                    }
                }
            }
        }
        // reach[i][j]: j is reachable from i through at least one edge
        let mut heap = vec![false; n];
        for i in 0..n {
            let mut seen = vec![false; n];
            let mut stack: Vec<usize> = mention[i].clone();
            while let Some(j) = stack.pop() {
                if seen[j] {
                    continue;
                }
                seen[j] = true;
                stack.extend(mention[j].iter().copied());
            }
            if seen[i] {
                heap[i] = true;
            }
        }
        // rc-shaped fields force the heap, to a fixed point (a flat struct holding a heap struct
        // becomes heap itself)
        loop {
            let mut changed = false;
            for (s, h) in self.structs.iter_mut().zip(&heap) {
                s.heap = *h;
            }
            for i in 0..n {
                if heap[i] {
                    continue;
                }
                let has_rc = ftys[i].iter().any(|(_, t, _)| self.tys().is_rc(*t));
                if has_rc {
                    heap[i] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for (s, h) in self.structs.iter_mut().zip(&heap) {
            s.heap = *h;
        }
        // offsets; flat widths are computed leaves first
        let mut done = vec![false; n];
        for i in 0..n {
            self.layout_one(i, ftys, &mut done, &bad);
        }
    }

    /// Assign payload offsets to the variants of enum `en`: rc fields index the object's rc
    /// words, prim fields its prim words after the tag.
    fn layout_variants(&mut self, en: usize) {
        for vi in 0..self.tab.enums[en].variants.len() {
            let (mut nrc, mut nprim) = (0u16, 1u16);
            let tys: Vec<Ty> = self.tab.enums[en].variants[vi]
                .fields
                .iter()
                .map(|f| f.ty)
                .collect();
            let mut offs = Vec::new();
            for t in tys {
                let (is_rc, w) = {
                    let tt = self.tys();
                    (tt.is_rc(t), tt.width(t))
                };
                if is_rc {
                    offs.push(nrc);
                    nrc += 1;
                } else {
                    offs.push(nprim);
                    nprim += w;
                }
            }
            let v = &mut self.tab.enums[en].variants[vi];
            for (f, o) in v.fields.iter_mut().zip(offs) {
                f.offset = o;
            }
            v.nrc = nrc;
            v.nprim = nprim;
            if nrc > 255 || nprim > 255 {
                let nm = format!(
                    "{}::{}",
                    self.tab.enums[en].name, self.tab.enums[en].variants[vi].name
                );
                self.err(Diagnostic::error(
                    "E0121",
                    format!("variant `{nm}` is too large (more than 255 slots)"),
                    Span::new(0, 0),
                ));
            }
        }
    }

    /// The anonymous struct that stands for the tuple `(A, B, ..)`.
    fn intern_tuple(&mut self, elems: Vec<Ty>) -> Ty {
        if let Some(&id) = self.tuple_ix.get(&elems) {
            return Ty::Struct(id);
        }
        let id = self.structs.len();
        let name = {
            let t = self.tys();
            let parts: Vec<String> = elems.iter().map(|e| t.name(*e)).collect();
            format!("({})", parts.join(", "))
        };
        self.structs.push(StructInfo {
            name,
            fields: Vec::new(),
            width: 0,
            heap: false,
            nrc: 0,
            nprim: 0,
            tuple: true,
        });
        self.defaults.push(Vec::new());
        self.tuple_ix.insert(elems.clone(), id as u32);
        let ftys: Vec<(String, Ty, Span)> = elems
            .iter()
            .enumerate()
            .map(|(i, t)| (i.to_string(), *t, Span::new(0, 0)))
            .collect();
        if self.layout_done {
            let heap = ftys.iter().any(|(_, t, _)| self.tys().is_rc(*t));
            self.structs[id].heap = heap;
            self.assign_offsets(id, &ftys);
        } else {
            self.pending_ftys.push((id, ftys));
        }
        Ty::Struct(id as u32)
    }

    /// The built-in `Result<T, E>` for these types (variants `Ok` and `Err`).
    fn result_ty(&mut self, t: Ty, e: Ty) -> Ty {
        if let Some(&r) = self.result_ix.get(&(t, e)) {
            return r;
        }
        let id = self.tab.enums.len();
        let name = {
            let tt = self.tys();
            format!("Result<{}, {}>", tt.name(t), tt.name(e))
        };
        let variant = |n: &str, ty: Ty| VariantInfo {
            name: n.into(),
            fields: vec![FieldInfo {
                name: "0".into(),
                ty,
                offset: 0,
            }],
            named: false,
            nrc: 0,
            nprim: 1,
            doc: String::new(),
            was: None,
        };
        self.tab.enums.push(EnumInfo {
            name,
            doc: String::new(),
            variants: vec![variant("Ok", t), variant("Err", e)],
            payload: true,
            result: Some((t, e)),
        });
        let ty = Ty::Enum(id as u32);
        self.result_ix.insert((t, e), ty);
        if self.layout_done {
            self.layout_variants(id);
        }
        ty
    }

    fn layout_one(
        &mut self,
        i: usize,
        ftys: &[Vec<(String, Ty, Span)>],
        done: &mut [bool],
        bad: &[bool],
    ) {
        if done[i] {
            return;
        }
        done[i] = true;
        if bad[i] {
            return;
        }
        // flat fields need their own flat structs laid out first
        for (_, t, _) in &ftys[i] {
            let mut cur = *t;
            loop {
                match cur {
                    Ty::Struct(j) => {
                        self.layout_one(j as usize, ftys, done, bad);
                        break;
                    }
                    Ty::Opt(k) => cur = self.tab.inner(k),
                    _ => break,
                }
            }
        }
        self.assign_offsets(i, &ftys[i]);
    }

    /// Slot offsets of the fields of struct `i` (its `heap` flag is already decided).
    fn assign_offsets(&mut self, i: usize, ftys: &[(String, Ty, Span)]) {
        let heap = self.structs[i].heap;
        let (mut off, mut nrc, mut nprim) = (0u16, 0u16, 0u16);
        let mut fields = Vec::new();
        for (name, ty, _) in ftys {
            let tys = self.tys();
            let (is_rc, w) = (tys.is_rc(*ty), tys.width(*ty));
            let offset = if heap && is_rc {
                nrc += 1;
                nrc - 1
            } else if heap {
                nprim += w;
                nprim - w
            } else {
                off += w;
                off - w
            };
            fields.push(FieldInfo {
                name: name.clone(),
                ty: *ty,
                offset,
            });
        }
        let s = &mut self.structs[i];
        s.fields = fields;
        s.width = if heap { 0 } else { off };
        s.nrc = nrc;
        s.nprim = nprim;
        if nrc > 255 || nprim > 255 || off > 255 {
            let nm = s.name.clone();
            self.err(Diagnostic::error(
                "E0121",
                format!("struct `{nm}` is too large (more than 255 slots)"),
                Span::new(0, 0),
            ));
        }
    }

    fn resolve_type(&mut self, t: &ast::TypeExpr) -> Ty {
        match &t.kind {
            ast::TypeKind::Unit => Ty::Unit,
            ast::TypeKind::Error => Ty::Error,
            ast::TypeKind::List(inner) => {
                let it = self.resolve_type(inner);
                if matches!(it, Ty::Unit | Ty::Never) {
                    self.err(Diagnostic::error(
                        "E0128",
                        "a list cannot hold `()`",
                        t.span,
                    ));
                    return Ty::Error;
                }
                if it == Ty::Error {
                    return Ty::Error;
                }
                self.tab.list(it)
            }
            ast::TypeKind::Option(inner) => {
                let it = self.resolve_type(inner);
                match it {
                    Ty::Error => Ty::Error,
                    Ty::Unit | Ty::Never => {
                        self.err(Diagnostic::error(
                            "E0128",
                            "an option cannot hold `()`",
                            t.span,
                        ));
                        Ty::Error
                    }
                    Ty::Opt(_) => {
                        self.err(
                            Diagnostic::error(
                                "E0128",
                                "nested options (`T??`) are not supported",
                                t.span,
                            )
                            .with_help("use one `?`, or wrap the inner value in a struct"),
                        );
                        Ty::Error
                    }
                    _ => self.tab.opt(it),
                }
            }
            ast::TypeKind::Generic(n, args) => {
                if n == "Asset"
                    && args.len() == 1
                    && let ast::TypeKind::Named(kind) = &args[0].kind
                {
                    return self.tab.asset(kind);
                }
                // `Data<Wave>`: a data asset (`.data.ron`) whose values fill the type `Wave`. At run
                // time it is the Studio's asset kind `Data` (`Asset<Data>`); the type argument is
                // checked here and read by `asset::bind` from the file's `type:`.
                if n == "Data"
                    && args.len() == 1
                    && let ast::TypeKind::Named(_) = &args[0].kind
                {
                    if self.resolve_type(&args[0]) == Ty::Error {
                        return Ty::Error;
                    }
                    return self.tab.asset("Data");
                }
                if n == "Result" && args.len() == 2 {
                    let (a, b) = (self.resolve_type(&args[0]), self.resolve_type(&args[1]));
                    if a == Ty::Error || b == Ty::Error {
                        return Ty::Error;
                    }
                    if matches!(a, Ty::Never) || matches!(b, Ty::Never | Ty::Unit) {
                        self.err(Diagnostic::error(
                            "E0128",
                            "the error type of a `Result` cannot be `()`",
                            t.span,
                        ));
                        return Ty::Error;
                    }
                    return self.result_ty(a, b);
                }
                if n == "Map" && args.len() == 2 {
                    let (k, v) = (self.resolve_type(&args[0]), self.resolve_type(&args[1]));
                    return self.map_ty(k, v, t.span);
                }
                if n == "Set" && args.len() == 1 {
                    let e = self.resolve_type(&args[0]);
                    return self.set_ty(e, t.span);
                }
                // `Iter<T>` as a parameter or result type is the list of the items (an iterator
                // that leaves its function is collected)
                if n == "Iter" && args.len() == 1 {
                    let e = self.resolve_type(&args[0]);
                    if matches!(e, Ty::Error | Ty::Unit | Ty::Never) {
                        return Ty::Error;
                    }
                    return self.tab.list(e);
                }
                self.err(
                    Diagnostic::error(
                        "E0122",
                        format!("cannot find type `{n}` with these type arguments"),
                        t.span,
                    )
                    .with_help("the generic types are `Asset<Kind>`, `Data<T>`, `Result<T, E>`, `Map<K, V>` and `Set<T>`"),
                );
                Ty::Error
            }
            ast::TypeKind::Tuple(parts) => {
                let tys: Vec<Ty> = parts.iter().map(|p| self.resolve_type(p)).collect();
                if tys.contains(&Ty::Error) {
                    return Ty::Error;
                }
                if tys.len() < 2 || tys.iter().any(|t| matches!(t, Ty::Unit | Ty::Never)) {
                    self.err(Diagnostic::error(
                        "E0128",
                        "a tuple needs at least two elements, none of them `()`",
                        t.span,
                    ));
                    return Ty::Error;
                }
                self.intern_tuple(tys)
            }
            ast::TypeKind::Fn(params, ret) => {
                let ps: Vec<Ty> = params.iter().map(|p| self.resolve_type(p)).collect();
                let r = self.resolve_type(ret);
                if ps.contains(&Ty::Error) || r == Ty::Error {
                    return Ty::Error;
                }
                self.tab.fn_ty(ps, r)
            }
            ast::TypeKind::Infer => {
                self.err(Diagnostic::error(
                    "E0122",
                    "`self` can only be used in a method",
                    t.span,
                ));
                Ty::Error
            }
            ast::TypeKind::Named(n) => {
                if let Some((_, ty)) = self.tparams.iter().rev().find(|(p, _)| p == n) {
                    return *ty;
                }
                // `alias::Type` of a `use asset` is a struct of that full name
                if let Some(&id) = self.struct_ids.get(n.as_str()) {
                    return Ty::Struct(id);
                }
                // an enum of another file of the project is `module::Name`
                if let Some(&id) = self.enum_ids.get(n.as_str()) {
                    return Ty::Enum(id);
                }
                // `module::Type`: the module part only qualifies the name
                let full = n.as_str();
                let n = n.rsplit("::").next().unwrap_or(n);
                match n {
                    "int" => Ty::Int,
                    "float" => Ty::Float,
                    "bool" => Ty::Bool,
                    "Vec3" => Ty::Vec3,
                    "string" => Ty::Str,
                    "Entity" => Ty::Entity,
                    _ => {
                        if let Some(&id) = self.struct_ids.get(n) {
                            Ty::Struct(id)
                        } else if let Some(&id) = self.enum_ids.get(n) {
                            Ty::Enum(id)
                        } else {
                            let cands = ["int", "float", "bool", "Vec3", "string"]
                                .into_iter()
                                .chain(self.struct_ids.keys().map(String::as_str))
                                .chain(self.enum_ids.keys().map(String::as_str));
                            let mut d = Diagnostic::error(
                                "E0122",
                                format!("cannot find type `{full}` in this scope"),
                                t.span,
                            );
                            if let Some(s) = suggest(n, cands) {
                                d = d
                                    .with_help(format!("a type with a similar name exists: `{s}`"));
                                d = d.with_rename_fix(&s);
                            }
                            self.err(d);
                            Ty::Error
                        }
                    }
                }
            }
        }
    }

    /// A function with its signature and no body (declarations-only mode).
    fn fn_stub(&mut self, f: &ast::FnDecl, id: u32) -> HirFn {
        self.locals.clear();
        self.chains.clear();
        self.decl_spans.clear();
        self.scope.clear();
        let sig_params = self.fn_sigs[id as usize].params.clone();
        let ret = self.fn_sigs[id as usize].ret;
        let params = f
            .params
            .iter()
            .zip(&sig_params)
            .map(|(p, (ty, var))| HirParam {
                local: self.declare(&p.name.name, *ty, *var, p.name.span),
                var: *var,
            })
            .collect();
        let validate_of = f
            .name
            .name
            .strip_prefix("validate$")
            .and_then(|t| self.struct_ids.get(t).copied());
        HirFn {
            name: f.name.name.clone(),
            params,
            ret,
            locals: std::mem::take(&mut self.locals),
            body: hx(Ty::Unit, HKind::Unit, f.span),
            span: f.span,
            name_span: f.name.span,
            fn_kw: f.fn_kw,
            doc: f.doc.clone(),
            attrs: self.fn_attrs(&f.attrs),
            validate_of,
            closure_sig: None,
            coro: f.coro,
            may_yield: f.coro,
            branch: false,
        }
    }

    fn fn_body(&mut self, f: &ast::FnDecl, id: u32) -> HirFn {
        let was = self.tracing;
        // a generic instance is named `name<T, ..>`: its declaration is the generic's
        let base = f.name.name.split('<').next().unwrap_or(&f.name.name);
        let base = base.rsplit("::").next().unwrap_or(base);
        self.tracing = self.trace.is_some() && !self.skip.contains(&(base.to_string(), f.span));
        let h = self.fn_body_inner(f, id);
        self.tracing = was;
        h
    }

    fn fn_body_inner(&mut self, f: &ast::FnDecl, id: u32) -> HirFn {
        self.locals.clear();
        self.chains.clear();
        self.decl_spans.clear();
        self.scope.clear();
        let sig_params = self.fn_sigs[id as usize].params.clone();
        let ret = self.fn_sigs[id as usize].ret;
        self.ret = ret;
        let mut params = Vec::new();
        for (p, (ty, var)) in f.params.iter().zip(&sig_params) {
            let l = self.declare(&p.name.name, *ty, *var, p.name.span);
            params.push(HirParam {
                local: l,
                var: *var,
            });
        }
        let body = self.block(&f.body, Some(ret));
        // the body's value (or divergence) must match the return type
        if body.ty != Ty::Never && body.ty != Ty::Error && ret != Ty::Error {
            if body.ty == Ty::Unit && ret != Ty::Unit {
                let span = f.body.span;
                let end = Span::new(span.end.saturating_sub(1), span.end);
                let rn = self.ty_name(ret);
                self.err(
                    Diagnostic::error(
                        "E0105",
                        format!(
                            "function `{}` must return `{rn}`, but its body ends without a value",
                            f.name.name
                        ),
                        end,
                    )
                    .with_label(
                        f.ret.as_ref().map_or(f.name.span, |t| t.span),
                        "return type declared here",
                    )
                    .with_help("end the body with an expression (no trailing `;`) or use `return`"),
                );
            } else if body.ty != ret {
                self.want_origin = f.ret.as_ref().map(|t| (t.span, "return type"));
                // the value is the block's tail, when it has one
                let at = match &body.kind {
                    HKind::Block(_, Some(tail)) => tail.span,
                    _ => body.span,
                };
                self.mismatch(ret, body.ty, at, "function body");
                self.want_origin = None;
            }
        }
        let validate_of = f
            .name
            .name
            .strip_prefix("validate$")
            .and_then(|t| self.struct_ids.get(t).copied());
        HirFn {
            name: f.name.name.clone(),
            params,
            ret,
            locals: std::mem::take(&mut self.locals),
            body,
            span: f.span,
            name_span: f.name.span,
            fn_kw: f.fn_kw,
            doc: f.doc.clone(),
            attrs: self.fn_attrs(&f.attrs),
            validate_of,
            closure_sig: None,
            coro: f.coro,
            may_yield: f.coro,
            branch: false,
        }
    }

    // ---- declarations: defaults, attributes, validators -----------------------------------

    /// A default can be the literal of a struct that is declared later, or in another file (`var shown: Pose = Pose {}`), and a literal
    /// needs the defaults of its struct. So the defaults are first worked out quietly, a few rounds, until no more of them turn up;
    /// `build_decls` then checks them for real with every struct's defaults known, whatever the order of the declarations.
    fn quiet_defaults(&mut self, decls: &[&ast::StructDecl], ids: &[Option<u32>]) {
        let (was, quiet) = (self.tracing, self.diags.len());
        self.tracing = false;
        let mut known = 0;
        for _ in 0..4 {
            for (s, id) in decls.iter().zip(ids) {
                let Some(sid) = *id else { continue };
                let mut by_index: Vec<Option<HExpr>> =
                    vec![None; self.structs[sid as usize].fields.len()];
                for f in &s.fields {
                    let Some(default) = f.default.as_ref() else {
                        continue;
                    };
                    let Some((at, ty)) = self.structs[sid as usize]
                        .fields
                        .iter()
                        .enumerate()
                        .find(|(_, i)| i.name == f.name.name)
                        .map(|(at, i)| (at, i.ty))
                    else {
                        continue;
                    };
                    self.locals.clear();
                    self.chains.clear();
                    self.scope.clear();
                    let h = self.expr(default, Some(ty));
                    let h = self.coerce(h, ty, "default value");
                    if h.ty != Ty::Error {
                        by_index[at] = Some(h);
                    }
                }
                self.defaults[sid as usize] = by_index;
            }
            let now = self
                .defaults
                .iter()
                .flatten()
                .filter(|d| d.is_some())
                .count();
            if now == known {
                break;
            }
            known = now;
        }
        self.diags.truncate(quiet);
        self.tracing = was;
    }

    /// Type-check the default of every field and the attributes of every field, and record the
    /// result in [`Hir::decls`] (the type table is built from it).
    fn build_decls(&mut self, decls: &[&ast::StructDecl], ids: &[Option<u32>]) {
        self.defaults = vec![Vec::new(); self.structs.len()];
        let was = self.tracing;
        self.quiet_defaults(decls, ids);
        for (s, id) in decls.iter().zip(ids) {
            let Some(sid) = *id else { continue };
            self.tracing =
                self.trace.is_some() && !self.skip.contains(&(s.name.name.clone(), s.span));
            if !s.attrs.is_empty() {
                let a = &s.attrs[0];
                self.err(
                    Diagnostic::error("E0165", "attributes on types are not supported yet", a.span)
                        .with_help(
                            "attributes go on fields: `@range(0, 10) export x: float = 1.0`",
                        ),
                );
            }
            let mut fields = Vec::new();
            let mut defaults: Vec<Option<HExpr>> = Vec::new();
            let sibs: Vec<(String, Ty)> = self.structs[sid as usize]
                .fields
                .iter()
                .map(|f| (f.name.clone(), f.ty))
                .collect();
            for f in &s.fields {
                let Some(info) = self.structs[sid as usize]
                    .fields
                    .iter()
                    .find(|i| i.name == f.name.name)
                    .cloned()
                else {
                    defaults.push(None);
                    continue; // a duplicate field, already reported
                };
                if f.export && !s.data {
                    self.err(
                        Diagnostic::error(
                            "E0160",
                            "`export` is only allowed in `data` types",
                            f.name.span,
                        )
                        .with_help("declare the type with `data` instead of `struct`"),
                    );
                }
                let default = f.default.as_ref().map(|e| {
                    self.locals.clear();
                    self.chains.clear();
                    self.scope.clear();
                    let h = self.expr(e, Some(info.ty));
                    let h = self.coerce(h, info.ty, "default value");
                    if h.ty != Ty::Error && !Self::is_const(&h) {
                        self.err(
                            Diagnostic::error("E0161", "a default value must be a constant", e.span)
                                .with_help("use literals, `none`, `Some(..)`, lists, struct literals and `Vec3::new(..)`"),
                        );
                    }
                    h
                });
                defaults.push(default.clone());
                let attrs = self.field_attrs(&f.attrs, info.ty, f.export, &sibs, &s.name.name);
                fields.push(FieldMeta {
                    name: f.name.name.clone(),
                    ty: info.ty,
                    export: f.export,
                    default,
                    attrs,
                    doc: f.doc.clone(),
                    span: f.span,
                });
            }
            // defaults are indexed by field index in the layout order (declaration order)
            let mut by_index: Vec<Option<HExpr>> =
                vec![None; self.structs[sid as usize].fields.len()];
            for (i, fi) in self.structs[sid as usize].fields.iter().enumerate() {
                if let Some(m) = fields.iter().find(|m| m.name == fi.name) {
                    by_index[i] = m.default.clone();
                }
            }
            self.defaults[sid as usize] = by_index;
            self.decls.push(DeclInfo {
                sid,
                data: s.data,
                name: s.name.name.clone(),
                doc: s.doc.clone(),
                fields,
                validator: None,
                span: s.span,
            });
        }
        self.tracing = was;
        for (sid, name) in std::mem::take(&mut self.pending_validators) {
            if let Some(d) = self.decls.iter_mut().find(|d| d.sid == sid) {
                d.validator = Some(name);
            }
        }
    }

    fn is_const(e: &HExpr) -> bool {
        match &e.kind {
            HKind::Int(_) | HKind::Float(_) | HKind::Bool(_) | HKind::Str(_) | HKind::None => true,
            HKind::Unit | HKind::SetNew => true,
            HKind::MapLit(es) => es
                .iter()
                .all(|(k, v)| Self::is_const(k) && Self::is_const(v)),
            HKind::EnumNew { fields, .. } => fields.iter().all(|(_, v)| Self::is_const(v)),
            HKind::Unary(UnOp::Neg, x) | HKind::Some(x) | HKind::Cast(x) => Self::is_const(x),
            HKind::List(xs) => xs.iter().all(Self::is_const),
            HKind::StructLit(_, fs) => fs.iter().all(|(_, v)| Self::is_const(v)),
            HKind::Call(Callee::Intrinsic(Intrinsic::Vec3New), args) => {
                args.iter().all(|a| Self::is_const(&a.expr))
            }
            _ => false,
        }
    }

    /// `validate T(self) -> [Problem] { .. }` becomes the function `validate$T(self: T)`.
    fn validator_fns(&mut self, m: &ast::Module) -> Vec<ast::FnDecl> {
        let mut out = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for it in &m.items {
            let ast::Item::Validate(v) = it else { continue };
            let target = &v.target.name;
            let Some(&sid) = self.struct_ids.get(target) else {
                self.err(Diagnostic::error(
                    "E0170",
                    format!("cannot validate `{target}`: no such struct or data type"),
                    v.target.span,
                ));
                continue;
            };
            if seen.contains(target) {
                self.err(Diagnostic::error(
                    "E0172",
                    format!("`{target}` already has a validator"),
                    v.target.span,
                ));
                continue;
            }
            seen.push(target.clone());
            let problem_list = ast::TypeExpr {
                kind: ast::TypeKind::List(Box::new(ast::TypeExpr {
                    kind: ast::TypeKind::Named("Problem".into()),
                    span: v.span,
                })),
                span: v.span,
            };
            if let Some(r) = &v.ret {
                let ok = matches!(&r.kind, ast::TypeKind::List(i) if matches!(&i.kind, ast::TypeKind::Named(n) if n == "Problem"));
                if !ok {
                    self.err(
                        Diagnostic::error("E0171", "a validator returns `[Problem]`", r.span)
                            .with_help("write `validate T(self) -> [Problem] { .. }`"),
                    );
                }
            }
            let name = format!("validate${target}");
            self.pending_validators.push((sid, name.clone()));
            out.push(ast::FnDecl {
                name: ast::Ident {
                    name,
                    span: v.target.span,
                },
                generics: Vec::new(),
                has_body: true,
                params: vec![ast::Param {
                    var: false,
                    name: v.param.clone(),
                    ty: ast::TypeExpr {
                        kind: ast::TypeKind::Named(target.clone()),
                        span: v.target.span,
                    },
                }],
                ret: Some(problem_list),
                body: v.body.clone(),
                span: v.span,
                attrs: Vec::new(),
                doc: v.doc.clone(),
                coro: false,
                fn_kw: 0,
            });
        }
        out
    }

    fn fn_attrs(&mut self, attrs: &[ast::Attr]) -> FnAttrs {
        let mut out = FnAttrs::default();
        for a in attrs {
            let name = a.name.name.as_str();
            let one_string = match a.args.as_slice() {
                [
                    ast::Expr {
                        kind: ExprKind::Str(s),
                        ..
                    },
                ] => Some(s.clone()),
                _ => None,
            };
            match (name, one_string) {
                ("menu", Some(s)) => out.menu = Some(s),
                ("shortcut", Some(s)) => out.shortcut = Some(s),
                ("menu" | "shortcut", None) => self.err(Diagnostic::error(
                    "E0163",
                    format!("`@{name}` takes one string: `@{name}(\"..\")`"),
                    a.span,
                )),
                ("test", _) if a.args.is_empty() => out.test = true,
                // `@test("the door stays shut")`: the name `gobo test` shows
                ("test", Some(s)) => {
                    out.test = true;
                    out.test_name = Some(s);
                }
                _ => {
                    let mut d = Diagnostic::error(
                        "E0165",
                        format!("`@{name}` is not an attribute of functions"),
                        a.name.span,
                    );
                    d = d.with_help(
                        "functions take `@menu(\"..\")`, `@shortcut(\"..\")` and `@test`",
                    );
                    self.err(d);
                }
            }
        }
        out
    }

    /// `@node("id")` on a field of the behaviour `owner`: the id must be a widget of the UI document
    /// the behaviour controls. The host's interface lists them as the enum `<owner>__nodes` (`hud::Hud` is
    /// `hud__Hud__nodes`), generated from the `.ui.ron` files; a behaviour with no such enum controls
    /// no document.
    fn check_node(&mut self, owner: &str, id: &str, at: Span) {
        let key = format!("{}__nodes", owner.replace("::", "__"));
        let Some(&en) = self.enum_ids.get(key.as_str()) else {
            self.err(
                Diagnostic::error(
                    "E0272",
                    format!("`{owner}` is the controller of no UI document, so `@node(\"{id}\")` names nothing"),
                    at,
                )
                .with_help(format!(
                    "put `\"{owner}\": ()` on the root entity of a `.ui.ron` (the interface lists the widgets of every document that has a controller)"
                )),
            );
            return;
        };
        let ids: Vec<String> = self.tab.enums[en as usize]
            .variants
            .iter()
            .map(|v| v.name.clone())
            .collect();
        if !ids.iter().any(|v| v == id) {
            let mut d = Diagnostic::error(
                "E0273",
                format!("the UI document of `{owner}` has no widget `{id}`"),
                at,
            );
            d = match suggest(id, ids.iter().map(String::as_str)) {
                Some(s) => d.with_help(format!(
                    "did you mean `{s}`? the widgets are: {}",
                    ids.join(", ")
                )),
                None => d.with_help(format!("the widgets are: {}", ids.join(", "))),
            };
            self.err(d);
        }
    }

    fn lit_num(e: &ast::Expr) -> Option<f64> {
        match &e.kind {
            ExprKind::Int(v) => Some(*v as f64),
            ExprKind::Float(v) => Some(*v),
            ExprKind::Unary(UnOp::Neg, i) => Self::lit_num(i).map(|v| -v),
            _ => None,
        }
    }

    fn field_attrs(
        &mut self,
        attrs: &[ast::Attr],
        ty: Ty,
        export: bool,
        sibs: &[(String, Ty)],
        owner: &str,
    ) -> FieldAttrs {
        let mut out = FieldAttrs::default();
        let inner = match ty {
            Ty::Opt(k) => self.tab.inner(k),
            t => t,
        };
        let is_color = matches!(inner, Ty::Struct(s) if self.structs[s as usize].name == "Color");
        for a in attrs {
            let name = a.name.name.as_str();
            if !export && name != "node" {
                self.err(
                    Diagnostic::error("E0166", format!("`@{name}` needs an `export` field"), a.span)
                        .with_help("attributes describe how a field is edited; add `export` in front of the field"),
                );
                continue;
            }
            let string_arg = |cx: &mut Self| -> Option<String> {
                if let [
                    ast::Expr {
                        kind: ExprKind::Str(s),
                        ..
                    },
                ] = a.args.as_slice()
                {
                    Some(s.clone())
                } else {
                    cx.err(Diagnostic::error(
                        "E0163",
                        format!("`@{name}` takes one string: `@{name}(\"..\")`"),
                        a.span,
                    ));
                    None
                }
            };
            let no_args = |cx: &mut Self| -> bool {
                if a.args.is_empty() {
                    true
                } else {
                    cx.err(Diagnostic::error(
                        "E0163",
                        format!("`@{name}` takes no arguments"),
                        a.span,
                    ));
                    false
                }
            };
            match name {
                "range" => {
                    let nums: Vec<Option<f64>> = a.args.iter().map(Self::lit_num).collect();
                    if !(2..=3).contains(&nums.len()) || nums.iter().any(Option::is_none) {
                        self.err(
                            Diagnostic::error("E0163", "`@range` takes numbers: `@range(min, max)` or `@range(min, max, step)`", a.span),
                        );
                    } else if !matches!(inner, Ty::Int | Ty::Float | Ty::Vec3) {
                        let n = self.ty_name(ty);
                        self.err(Diagnostic::error(
                            "E0164",
                            format!("`@range` applies to numbers, not `{n}`"),
                            a.span,
                        ));
                    } else {
                        let (lo, hi) = (nums[0].unwrap(), nums[1].unwrap());
                        if lo > hi {
                            self.err(Diagnostic::error(
                                "E0163",
                                "`@range` minimum is above its maximum",
                                a.span,
                            ));
                        }
                        out.range = Some((lo, hi, nums.get(2).copied().flatten()));
                    }
                }
                "unit" => out.unit = string_arg(self),
                "tooltip" => out.tooltip = string_arg(self),
                "group" => out.group = string_arg(self),
                "subgroup" => out.subgroup = string_arg(self),
                "header" => out.header = string_arg(self),
                "was" => out.was = string_arg(self),
                "file" => out.file = string_arg(self),
                "asset_filter" => {
                    if !matches!(inner, Ty::Asset(_)) {
                        let n = self.ty_name(ty);
                        self.err(Diagnostic::error(
                            "E0164",
                            format!("`@asset_filter` applies to `Asset<..>` fields, not `{n}`"),
                            a.span,
                        ));
                    } else {
                        out.asset_filter = string_arg(self);
                    }
                }
                "color" => {
                    let mode = match a.args.as_slice() {
                        [] => Some(ColorSpace::Srgb),
                        [
                            ast::Expr {
                                kind: ExprKind::Path(p),
                                ..
                            },
                        ] if p == "hdr" => Some(ColorSpace::Hdr),
                        [
                            ast::Expr {
                                kind: ExprKind::Path(p),
                                ..
                            },
                        ] if p == "srgb" => Some(ColorSpace::Srgb),
                        _ => {
                            self.err(Diagnostic::error(
                                "E0163",
                                "`@color` takes `hdr` or `srgb`",
                                a.span,
                            ));
                            None
                        }
                    };
                    if !is_color {
                        let n = self.ty_name(ty);
                        self.err(Diagnostic::error(
                            "E0164",
                            format!("`@color` applies to `Color` fields, not `{n}`"),
                            a.span,
                        ));
                    } else {
                        out.color = mode;
                    }
                }
                "multiline" => {
                    if no_args(self) {
                        if inner != Ty::Str {
                            self.err(Diagnostic::error(
                                "E0164",
                                "`@multiline` applies to `string` fields",
                                a.span,
                            ));
                        }
                        out.multiline = true;
                    }
                }
                "spacer" => out.spacer = no_args(self),
                "readonly" => out.readonly = no_args(self),
                "hidden" => out.hidden = no_args(self),
                "advanced" => out.advanced = no_args(self),
                "sealed" => out.sealed = no_args(self),
                "visible_if" | "enabled_if" => {
                    if let [e] = a.args.as_slice() {
                        if let Some((cond, cty)) = self.cond_expr(e, sibs) {
                            if cty != Ty::Bool {
                                self.err(Diagnostic::error(
                                    "E0167",
                                    format!("`@{name}` needs a `bool` condition"),
                                    e.span,
                                ));
                            } else if name == "visible_if" {
                                out.visible_if = Some(cond);
                            } else {
                                out.enabled_if = Some(cond);
                            }
                        }
                    } else {
                        self.err(Diagnostic::error(
                            "E0163",
                            format!("`@{name}` takes one condition: `@{name}(other_field == 3)`"),
                            a.span,
                        ));
                    }
                }
                "enum_names" => {
                    let names: Option<Vec<String>> = a
                        .args
                        .iter()
                        .map(|x| match &x.kind {
                            ExprKind::Str(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect();
                    match names {
                        Some(n) if !n.is_empty() => {
                            if !matches!(inner, Ty::Int | Ty::Str) {
                                let tn = self.ty_name(ty);
                                self.err(Diagnostic::error(
                                    "E0164",
                                    format!("`@enum_names` applies to `int` and `string` fields, not `{tn}`"),
                                    a.span,
                                ));
                            } else {
                                out.enum_names = Some(n);
                            }
                        }
                        _ => self.err(Diagnostic::error(
                            "E0163",
                            "`@enum_names` takes strings: `@enum_names(\"Low\", \"High\")`",
                            a.span,
                        )),
                    }
                }
                "node" => {
                    if inner != Ty::Entity {
                        let n = self.ty_name(ty);
                        self.err(Diagnostic::error(
                            "E0164",
                            format!("`@node` applies to `Entity` fields, not `{n}`"),
                            a.span,
                        ));
                    } else if let Some(id) = string_arg(self) {
                        self.check_node(owner, &id, a.span);
                        out.node = Some(id);
                    }
                }
                "on_edit" => match a.args.as_slice() {
                    [
                        ast::Expr {
                            kind: ExprKind::Path(f),
                            span,
                        },
                    ] => match self.fn_ids.get(f.as_str()).copied() {
                        Some(fid) => {
                            let s = &self.fn_sigs[fid as usize];
                            let ok =
                                s.params.len() == 1 && s.params[0] == (ty, false) && s.ret == ty;
                            if ok {
                                out.on_edit = Some(f.clone());
                            } else {
                                let tn = self.ty_name(ty);
                                self.err(
                                    Diagnostic::error(
                                        "E0168",
                                        format!("`{f}` must have the signature `fn({tn}) -> {tn}` to be an `@on_edit` hook"),
                                        *span,
                                    )
                                    .with_help("the editor calls it to normalize an edited value (a clamp, a snap)"),
                                );
                            }
                        }
                        None => self.err(Diagnostic::error(
                            "E0168",
                            format!("`@on_edit` names `{f}`, which is not a function"),
                            *span,
                        )),
                    },
                    _ => self.err(Diagnostic::error(
                        "E0163",
                        "`@on_edit` takes a function name: `@on_edit(snap)`",
                        a.span,
                    )),
                },
                _ => {
                    let mut d = Diagnostic::error(
                        "E0162",
                        format!("unknown attribute `@{name}`"),
                        a.name.span,
                    );
                    if let Some(s) = suggest(name, FIELD_ATTRIBUTES.iter().copied()) {
                        d = d.with_help(format!("an attribute with a similar name exists: `@{s}`"));
                        d = d.with_rename_fix(&s);
                    } else {
                        d = d.with_help(format!(
                            "the attributes are: {}",
                            FIELD_ATTRIBUTES.join(", ")
                        ));
                    }
                    self.err(d);
                }
            }
        }
        out
    }

    /// Check a condition expression and turn it into a [`Cond`] tree; the type is what it yields.
    fn cond_expr(&mut self, e: &ast::Expr, sibs: &[(String, Ty)]) -> Option<(Cond, Ty)> {
        let bad = |this: &mut Self, msg: &str| {
            this.err(
                Diagnostic::error("E0167", msg.to_string(), e.span).with_help(
                    "conditions use other fields of the same type, literals, `Enum::Variant`, comparisons, `and`, `or`, `not` and `.is_some()`",
                ),
            );
            None
        };
        match &e.kind {
            ExprKind::Bool(b) => Some((Cond::Bool(*b), Ty::Bool)),
            ExprKind::Int(v) => Some((Cond::Int(*v), Ty::Int)),
            ExprKind::Float(v) => Some((Cond::Float(*v), Ty::Float)),
            ExprKind::Str(s) => Some((Cond::Str(s.clone()), Ty::Str)),
            ExprKind::Unary(UnOp::Neg, i) => match &i.kind {
                ExprKind::Int(v) => Some((Cond::Int(-v), Ty::Int)),
                ExprKind::Float(v) => Some((Cond::Float(-v), Ty::Float)),
                _ => bad(self, "only a number can be negated in a condition"),
            },
            ExprKind::Unary(UnOp::Not, i) => {
                let (c, t) = self.cond_expr(i, sibs)?;
                if t != Ty::Bool {
                    return bad(self, "`not` needs a `bool` in a condition");
                }
                Some((Cond::Not(Box::new(c)), Ty::Bool))
            }
            ExprKind::Path(p) if p == "none" => Some((Cond::None, Ty::NoneLit)),
            ExprKind::Path(p) if p.contains("::") => match self.split_variant(p, e.span) {
                Ok(Some((en, vi))) => {
                    let info = &self.tab.enums[en as usize];
                    Some((
                        Cond::Variant {
                            en: info.name.clone(),
                            variant: info.variants[vi].name.clone(),
                        },
                        Ty::Enum(en),
                    ))
                }
                Ok(None) => bad(self, "this path is not an enum variant"),
                Err(()) => None,
            },
            ExprKind::Path(p) => match sibs.iter().find(|(n, _)| n == p) {
                Some((n, t)) => Some((Cond::Field(n.clone()), *t)),
                None => {
                    let mut d = Diagnostic::error(
                        "E0167",
                        format!("`{p}` is not a field of this type"),
                        e.span,
                    )
                    .with_help("a condition may only refer to other fields of the same type");
                    if let Some(s) = suggest(p, sibs.iter().map(|(n, _)| n.as_str())) {
                        d = d.with_help(format!("a field with a similar name exists: `{s}`"));
                        d = d.with_rename_fix(&s);
                    }
                    self.err(d);
                    None
                }
            },
            ExprKind::Binary(op, l, r) => {
                let (lc, lt) = self.cond_expr(l, sibs)?;
                let (rc, rt) = self.cond_expr(r, sibs)?;
                match op {
                    BinOp::And | BinOp::Or => {
                        if lt != Ty::Bool || rt != Ty::Bool {
                            return bad(self, "`and` and `or` need `bool` operands in a condition");
                        }
                        let (a, b) = (Box::new(lc), Box::new(rc));
                        Some((
                            if *op == BinOp::And {
                                Cond::And(a, b)
                            } else {
                                Cond::Or(a, b)
                            },
                            Ty::Bool,
                        ))
                    }
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                        let none_cmp = matches!(
                            (lt, rt),
                            (Ty::Opt(_), Ty::NoneLit) | (Ty::NoneLit, Ty::Opt(_))
                        );
                        let numeric_mix = lt.is_numeric() && rt.is_numeric();
                        if lt != rt && !none_cmp && !numeric_mix {
                            let (a, b) = (self.ty_name(lt), self.ty_name(rt));
                            return bad(
                                self,
                                &format!("cannot compare `{a}` with `{b}` in a condition"),
                            );
                        }
                        let ordered = matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge);
                        if ordered && !(lt.is_numeric() && rt.is_numeric()) {
                            return bad(self, "only numbers can be ordered in a condition");
                        }
                        let cmp = match op {
                            BinOp::Eq => CmpOp::Eq,
                            BinOp::Ne => CmpOp::Ne,
                            BinOp::Lt => CmpOp::Lt,
                            BinOp::Le => CmpOp::Le,
                            BinOp::Gt => CmpOp::Gt,
                            _ => CmpOp::Ge,
                        };
                        Some((Cond::Cmp(cmp, Box::new(lc), Box::new(rc)), Ty::Bool))
                    }
                    _ => bad(self, "arithmetic is not allowed in a condition"),
                }
            }
            ExprKind::Call { callee, args } if args.is_empty() => match &callee.kind {
                ExprKind::Field(b, m) if m.name == "is_some" || m.name == "is_none" => {
                    let (c, t) = self.cond_expr(b, sibs)?;
                    if !matches!(t, Ty::Opt(_)) {
                        return bad(self, "`is_some` needs an optional field");
                    }
                    let some = Cond::IsSome(Box::new(c));
                    Some((
                        if m.name == "is_some" {
                            some
                        } else {
                            Cond::Not(Box::new(some))
                        },
                        Ty::Bool,
                    ))
                }
                _ => bad(self, "this call is not allowed in a condition"),
            },
            _ => bad(self, "this expression is not allowed in a condition"),
        }
    }

    // ---- scopes -------------------------------------------------------------------------

    fn declare(&mut self, name: &str, ty: Ty, mutable: bool, span: Span) -> LocalId {
        let id = self.locals.len() as LocalId;
        self.locals.push(Local {
            name: name.to_string(),
            ty,
            mutable,
        });
        self.decl_spans.push(span);
        self.scope.push((name.to_string(), id));
        if self.tracing
            && let Some(t) = &mut self.trace
        {
            t.locals.push(TraceLocal {
                name: name.to_string(),
                span,
                ty,
                mutable,
            });
        }
        id
    }
    /// Find a local by name. Inside a closure a name from an enclosing function is **captured**:
    /// the closure gets its own local holding a copy of the value made when the closure is
    /// created (closures capture by value).
    fn lookup(&mut self, name: &str) -> Option<LocalId> {
        if let Some((_, id)) = self.scope.iter().rev().find(|(n, _)| n == name) {
            return Some(*id);
        }
        if let Some(c) = self.caps.iter().find(|c| c.name == name) {
            return Some(c.inner);
        }
        let mut parent = self.ctxs.pop()?;
        self.swap_ctx(&mut parent);
        let found = self.lookup(name);
        let ty = found.map(|id| self.locals[id as usize].ty);
        self.swap_ctx(&mut parent);
        self.ctxs.push(parent);
        let (outer, ty) = (found?, ty?);
        let inner = self.hidden(name, ty, false);
        self.caps.push(Capture {
            name: name.to_string(),
            outer,
            inner,
        });
        Some(inner)
    }

    /// Exchange the per-function state with `other`.
    fn swap_ctx(&mut self, other: &mut FnCtx) {
        std::mem::swap(&mut self.locals, &mut other.locals);
        std::mem::swap(&mut self.decl_spans, &mut other.decl_spans);
        std::mem::swap(&mut self.scope, &mut other.scope);
        std::mem::swap(&mut self.caps, &mut other.caps);
        std::mem::swap(&mut self.loops, &mut other.loops);
        std::mem::swap(&mut self.chains, &mut other.chains);
        let r = other.ret.replace(self.ret);
        self.ret = r.unwrap_or(Ty::Unit);
    }

    // ---- diagnostics helpers ------------------------------------------------------------

    /// The source text of `span` (empty when the caller gave no text or the span is off).
    fn text(&self, span: Span) -> &str {
        self.src
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
    }

    /// `E0101` for a function named where a value is expected; with no parameters the fix-it is
    /// the call.
    fn function_not_value(&self, name: &str, span: Span) -> Diagnostic {
        let zero = if let Some(&id) = self.fn_ids.get(name) {
            self.fn_sigs[id as usize].params.is_empty()
        } else {
            self.find_host(name)
                .is_some_and(|i| self.host_sig(i).params.is_empty())
        };
        let mut d = Diagnostic::error(
            "E0101",
            format!("`{name}` is a function, not a value"),
            span,
        )
        .with_help(format!("call it: `{name}(...)`"));
        if zero {
            d = d.with_fix(
                format!("Did you mean `{name}()`?"),
                vec![(Span::new(span.end, span.end), "()".to_string())],
            );
        }
        d
    }

    /// Fix-its that convert `span` (an `int` or a `float`) with `as float` or `as int`.
    fn cast_fix(&self, span: Span, to: &str) -> Option<crate::Fix> {
        let t = self.text(span);
        if t.is_empty() {
            return None;
        }
        if to == "float" && t.bytes().all(|b| b.is_ascii_digit()) {
            return Some(crate::Fix {
                title: format!("Write it as `{t}.0`"),
                edits: vec![(Span::new(span.end, span.end), ".0".to_string())],
            });
        }
        let simple = t
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':'));
        let edits = if simple {
            vec![(Span::new(span.end, span.end), format!(" as {to}"))]
        } else {
            vec![
                (Span::new(span.start, span.start), "(".to_string()),
                (Span::new(span.end, span.end), format!(") as {to}")),
            ]
        };
        Some(crate::Fix {
            title: format!("Convert with `as {to}`"),
            edits,
        })
    }

    fn mismatch(&mut self, want: Ty, got: Ty, span: Span, what: &str) {
        let (w, g) = (self.ty_name(want), self.ty_name(got));
        let mut d = Diagnostic::error(
            "E0100",
            format!("mismatched types: expected `{w}`, found `{g}`"),
            span,
        )
        .with_label(span, format!("this {what} has type `{g}`"));
        // where the expected type came from, when the caller knows
        if let Some((at, why)) = self.want_origin.take() {
            d = d.with_label(at, format!("expected `{w}` because of this {why}"));
        }
        match (want, got) {
            (Ty::Float, Ty::Int) => {
                d = d.with_help(
                    "convert with `as float`, or write the literal with a decimal point",
                );
                if let Some(f) = self.cast_fix(span, "float") {
                    d.fixes.push(f);
                }
            }
            (Ty::Int, Ty::Float) => {
                d = d.with_help("convert with `as int` (it truncates toward zero)");
                if let Some(f) = self.cast_fix(span, "int") {
                    d.fixes.push(f);
                }
            }
            _ => {}
        }
        self.err(d);
    }

    fn coerce(&mut self, e: HExpr, want: Ty, what: &str) -> HExpr {
        if e.ty == Ty::NoneLit && matches!(want, Ty::Opt(_)) {
            return hx(want, HKind::None, e.span);
        }
        if e.ty == want || matches!(e.ty, Ty::Never | Ty::Error) || want == Ty::Error {
            return e;
        }
        self.mismatch(want, e.ty, e.span, what);
        e
    }

    // ---- blocks and statements ----------------------------------------------------------

    fn block(&mut self, b: &ast::Block, expect: Option<Ty>) -> HExpr {
        self.depth += 1;
        let r = gobo_syntax::stack::segmented(self.depth, self, |s| s.block_impl(b, expect));
        self.depth -= 1;
        r
    }

    fn block_impl(&mut self, b: &ast::Block, expect: Option<Ty>) -> HExpr {
        let mark = self.scope.len();
        let mut stmts = Vec::new();
        let mut last_diverges = false;
        for s in &b.stmts {
            match s {
                ast::Stmt::Let(l) => {
                    if l.ty.is_none()
                        && !l.mutable
                        && matches!(l.init.kind, ExprKind::Call { .. } | ExprKind::Path(_))
                        && let Some(c) = self.chain_of(&l.init)
                    {
                        self.bind_chain(&l.name, c, &mut stmts);
                        last_diverges = false;
                        continue;
                    }
                    let ann = l.ty.as_ref().map(|t| self.resolve_type(t));
                    let init = self.expr(&l.init, ann);
                    let init = match ann {
                        Some(t) => {
                            self.want_origin = l.ty.as_ref().map(|a| (a.span, "type annotation"));
                            let r = self.coerce(init, t, "initializer");
                            self.want_origin = None;
                            r
                        }
                        None => init,
                    };
                    let ty = ann.unwrap_or(init.ty);
                    if ty == Ty::Unit {
                        self.err(
                            Diagnostic::error(
                                "E0140",
                                "cannot bind a value of type `()` to a variable",
                                l.init.span,
                            )
                            .with_help("the expression produces no value"),
                        );
                    }
                    let ty = if ty == Ty::Never { Ty::Error } else { ty };
                    let id = self.declare(&l.name.name, ty, l.mutable, l.name.span);
                    stmts.push(HStmt::Let(id, init));
                    last_diverges = false;
                }
                ast::Stmt::Expr(e) => {
                    let h = self.expr(e, None);
                    last_diverges = h.ty == Ty::Never;
                    stmts.push(HStmt::Expr(h));
                }
            }
        }
        let tail = b.tail.as_ref().map(|t| Box::new(self.expr(t, expect)));
        self.scope.truncate(mark);
        let ty = match &tail {
            Some(t) => t.ty,
            None if last_diverges => Ty::Never,
            None => Ty::Unit,
        };
        hx(ty, HKind::Block(stmts, tail), b.span)
    }

    // ---- expressions --------------------------------------------------------------------

    fn expr(&mut self, e: &ast::Expr, expect: Option<Ty>) -> HExpr {
        self.depth += 1;
        let r = gobo_syntax::stack::segmented(self.depth, self, |s| s.expr_impl(e, expect));
        self.depth -= 1;
        if self.tracing
            && let Some(t) = &mut self.trace
        {
            t.exprs.push((e.span, r.ty));
        }
        r
    }

    fn expr_impl(&mut self, e: &ast::Expr, expect: Option<Ty>) -> HExpr {
        let span = e.span;
        match &e.kind {
            ExprKind::Error => hx(Ty::Error, HKind::Error, span),
            ExprKind::Int(v) => {
                if expect == Some(Ty::Float) {
                    hx(Ty::Float, HKind::Float(*v as f64), span)
                } else {
                    hx(Ty::Int, HKind::Int(*v), span)
                }
            }
            ExprKind::Float(v) => hx(Ty::Float, HKind::Float(*v), span),
            ExprKind::Bool(v) => hx(Ty::Bool, HKind::Bool(*v), span),
            ExprKind::Path(name) if crate::stdlib::constant(name).is_some() => hx(
                Ty::Float,
                HKind::Float(crate::stdlib::constant(name).unwrap_or(0.0)),
                span,
            ),
            ExprKind::Path(name) if name.contains("::") => match self.path_value(name, span) {
                Some(h) => h,
                None => {
                    if self.fn_ids.contains_key(name) || self.find_host(name).is_some() {
                        let d = self.function_not_value(name, span);
                        self.err(d);
                    } else {
                        self.err(Diagnostic::error(
                            "E0101",
                            format!("cannot find `{name}` in this scope"),
                            span,
                        ));
                    }
                    hx(Ty::Error, HKind::Error, span)
                }
            },
            ExprKind::Unit => hx(Ty::Unit, HKind::Unit, span),
            ExprKind::MapLit(entries) => self.map_lit(entries, expect, span),
            ExprKind::Block(b)
                if b.stmts.is_empty()
                    && b.tail.is_none()
                    && matches!(expect, Some(Ty::Map(_) | Ty::Set(_))) =>
            {
                self.empty_collection(expect.unwrap(), span).unwrap()
            }
            ExprKind::Tuple(items) => self.tuple_expr(items, expect, span),
            ExprKind::Try(inner) => self.try_expr(inner, span),
            ExprKind::Match { scrut, arms } => self.match_expr(scrut, arms, expect, span),
            ExprKind::Closure { params, ret, body } => {
                self.closure_expr(params, ret.as_ref(), body, expect, span)
            }
            ExprKind::Concurrent { race, body } => self.concurrent_expr(*race, body, span),
            ExprKind::Path(name) => match self.lookup(name) {
                Some(id) if matches!(self.locals[id as usize].ty, Ty::Iter(_)) => {
                    self.chain_local_value(id, span)
                }
                Some(id) => hx(self.locals[id as usize].ty, HKind::Local(id), span),
                None if name == "none" => match expect {
                    Some(t @ Ty::Opt(_)) => hx(t, HKind::None, span),
                    _ => hx(Ty::NoneLit, HKind::None, span),
                },
                None => {
                    if self.fn_ids.contains_key(name) || self.find_host(name).is_some() {
                        let d = self.function_not_value(name, span);
                        self.err(d);
                    } else {
                        let mut d = Diagnostic::error(
                            "E0101",
                            format!("cannot find value `{name}` in this scope"),
                            span,
                        );
                        if let Some(s) = suggest(name, self.scope.iter().map(|(n, _)| n.as_str())) {
                            d = d.with_help(format!("a local with a similar name exists: `{s}`"));
                            d = d.with_rename_fix(&s);
                        }
                        self.err(d);
                    }
                    hx(Ty::Error, HKind::Error, span)
                }
            },
            ExprKind::Unary(op, inner) => self.unary(*op, inner, expect, span),
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, span),
            ExprKind::Assign { op, lhs, rhs } => self.assign(*op, lhs, rhs, span),
            ExprKind::Call { callee, args } => self.call(callee, args, expect, span),
            ExprKind::Field(base, name) => {
                if let Some(c) = self.chain_of(base) {
                    let t = self.tab.iter(c.elem);
                    let n = self.ty_name(t);
                    if self.tracing
                        && let Some(tr) = &mut self.trace
                    {
                        tr.exprs.push((base.span, t)); // so completion sees `Iter<T>`
                    }
                    self.err(Diagnostic::error(
                        "E0114",
                        format!("no field `{}` on type `{n}`", name.name),
                        name.span,
                    ));
                    return hx(Ty::Error, HKind::Error, span);
                }
                let b = self.expr(base, None);
                self.field(b, name, span)
            }
            ExprKind::Index(base, idx) => {
                let b = self.expr(base, None);
                if matches!(b.ty, Ty::Map(_)) {
                    return self.map_index(b, idx, span);
                }
                // `xs[lo..hi]` and `xs[lo..=hi]` are `xs.slice(lo, hi)` (lists and strings)
                if let ExprKind::Range(lo, hi, inclusive) = &idx.kind {
                    let hi_expr = if *inclusive {
                        ast::Expr {
                            kind: ExprKind::Binary(
                                BinOp::Add,
                                hi.clone(),
                                Box::new(ast::Expr {
                                    kind: ExprKind::Int(1),
                                    span: hi.span,
                                }),
                            ),
                            span: hi.span,
                        }
                    } else {
                        (**hi).clone()
                    };
                    let (lo, name_span) = ((**lo).clone(), idx.span);
                    return self.with_temp(b, span, |this, path| {
                        let call = ast::Expr {
                            kind: ExprKind::Call {
                                callee: Box::new(ast::Expr {
                                    kind: ExprKind::Field(
                                        Box::new(path.clone()),
                                        ast::Ident {
                                            name: "slice".to_string(),
                                            span: name_span,
                                        },
                                    ),
                                    span,
                                }),
                                args: vec![
                                    ast::Arg {
                                        var: false,
                                        expr: lo,
                                    },
                                    ast::Arg {
                                        var: false,
                                        expr: hi_expr,
                                    },
                                ],
                            },
                            span,
                        };
                        this.expr(&call, None)
                    });
                }
                let i = self.expr(idx, Some(Ty::Int));
                let i = self.coerce(i, Ty::Int, "index");
                match b.ty {
                    Ty::List(k) => {
                        let el = self.tab.elem(k);
                        hx(el, HKind::Index(Box::new(b), Box::new(i)), span)
                    }
                    Ty::Map(_) => self.map_index(b, idx, span),
                    Ty::Error => hx(Ty::Error, HKind::Error, span),
                    other => {
                        let n = self.ty_name(other);
                        self.err(Diagnostic::error(
                            "E0107",
                            format!("cannot index into a value of type `{n}`"),
                            span,
                        ));
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
            ExprKind::Cast(inner, t) => {
                let to = self.resolve_type(t);
                let v = self.expr(inner, None);
                let ok = matches!(
                    (v.ty, to),
                    (Ty::Int, Ty::Float)
                        | (Ty::Float, Ty::Int)
                        | (Ty::Int, Ty::Int)
                        | (Ty::Float, Ty::Float)
                        | (Ty::Bool, Ty::Int)
                ) || matches!((v.ty, to), (Ty::Enum(e), Ty::Int)
                    if !self.tab.enums[e as usize].payload);
                if !ok && v.ty != Ty::Error && to != Ty::Error {
                    let (a, b) = (self.ty_name(v.ty), self.ty_name(to));
                    self.err(
                        Diagnostic::error("E0108", format!("cannot cast `{a}` as `{b}`"), span)
                            .with_help(
                                "`as` converts between `int` and `float` (and `bool` to `int`)",
                            ),
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                hx(to, HKind::Cast(Box::new(v)), span)
            }
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond, Some(Ty::Bool));
                let c = self.coerce(c, Ty::Bool, "condition");
                let t = self.block(then, expect);
                match els {
                    None => {
                        if !matches!(t.ty, Ty::Unit | Ty::Never | Ty::Error) {
                            let n = self.ty_name(t.ty);
                            self.err(
                                Diagnostic::error("E0109", format!("`if` without `else` must have type `()`, found `{n}`"), t.span)
                                    .with_help("add an `else` branch, or end the block with `;` to discard the value"),
                            );
                        }
                        hx(Ty::Unit, HKind::If(Box::new(c), Box::new(t), None), span)
                    }
                    Some(el) => {
                        let ex = self.expr(el, expect);
                        let ty = if t.ty == ex.ty || ex.ty == Ty::Never || ex.ty == Ty::Error {
                            t.ty
                        } else if t.ty == Ty::Never || t.ty == Ty::Error {
                            ex.ty
                        } else {
                            let (a, b) = (self.ty_name(t.ty), self.ty_name(ex.ty));
                            self.err(
                                Diagnostic::error(
                                    "E0100",
                                    format!(
                                        "`if` and `else` have incompatible types: `{a}` and `{b}`"
                                    ),
                                    ex.span,
                                )
                                .with_label(t.span, format!("the `if` branch has type `{a}`")),
                            );
                            Ty::Error
                        };
                        hx(
                            ty,
                            HKind::If(Box::new(c), Box::new(t), Some(Box::new(ex))),
                            span,
                        )
                    }
                }
            }
            ExprKind::While { cond, body } => {
                let c = self.expr(cond, Some(Ty::Bool));
                let c = self.coerce(c, Ty::Bool, "condition");
                self.loops.push(false);
                let b = self.block(body, None);
                self.loops.pop();
                if !matches!(b.ty, Ty::Unit | Ty::Never | Ty::Error) {
                    let n = self.ty_name(b.ty);
                    self.err(
                        Diagnostic::error(
                            "E0109",
                            format!("the body of `while` must have type `()`, found `{n}`"),
                            b.span,
                        )
                        .with_help("end the last expression with `;` to discard its value"),
                    );
                }
                hx(Ty::Unit, HKind::While(Box::new(c), Box::new(b), None), span)
            }
            ExprKind::MustDiverge(inner) => {
                let h = self.expr(inner, None);
                if !matches!(h.ty, Ty::Never | Ty::Error) {
                    self.err(
                        Diagnostic::error(
                            "E0213",
                            "the `else` block of `let` must not fall through",
                            h.span,
                        )
                        .with_help("end it with `return`, `break`, `continue` or `fail(..)`"),
                    );
                }
                hx(Ty::Never, h.kind, span)
            }
            ExprKind::Loop(body) => {
                self.loops.push(false);
                let b = self.block(body, None);
                let has_break = self.loops.pop().unwrap_or(false);
                if !matches!(b.ty, Ty::Unit | Ty::Never | Ty::Error) {
                    let n = self.ty_name(b.ty);
                    self.err(
                        Diagnostic::error(
                            "E0109",
                            format!("the body of `loop` must have type `()`, found `{n}`"),
                            b.span,
                        )
                        .with_help("end the last expression with `;` to discard its value"),
                    );
                }
                let t = hx(Ty::Bool, HKind::Bool(true), span);
                // a loop that never breaks never finishes: it has type `!`
                let ty = if has_break { Ty::Unit } else { Ty::Never };
                hx(ty, HKind::While(Box::new(t), Box::new(b), None), span)
            }
            ExprKind::Break | ExprKind::Continue => {
                let is_break = matches!(&e.kind, ExprKind::Break);
                let word = if is_break { "break" } else { "continue" };
                match self.loops.last_mut() {
                    Some(has_break) => {
                        if is_break {
                            *has_break = true;
                        }
                    }
                    None => self.err(
                        Diagnostic::error("E0212", format!("`{word}` outside of a loop"), span)
                            .with_help(
                                "`break` and `continue` work inside `while`, `for` and `loop`",
                            ),
                    ),
                }
                hx(
                    Ty::Never,
                    if is_break {
                        HKind::Break
                    } else {
                        HKind::Continue
                    },
                    span,
                )
            }
            ExprKind::Return(v) => {
                let ret = self.ret;
                let val = match v {
                    Some(x) => {
                        let h = self.expr(x, Some(ret));
                        Some(Box::new(self.coerce(h, ret, "returned value")))
                    }
                    None => {
                        if ret != Ty::Unit && ret != Ty::Error {
                            let n = self.ty_name(ret);
                            self.err(Diagnostic::error(
                                "E0105",
                                format!("`return` needs a value of type `{n}`"),
                                span,
                            ));
                        }
                        None
                    }
                };
                hx(Ty::Never, HKind::Return(val), span)
            }
            ExprKind::Block(b) => self.block(b, expect),
            ExprKind::StructLit { name, fields } => self.struct_lit(name, fields, span),
            ExprKind::List(items) => {
                let want_elem = match expect {
                    Some(Ty::List(k)) => Some(self.tab.elem(k)),
                    _ => None,
                };
                if items.is_empty() {
                    return match expect {
                        Some(t @ Ty::List(_)) => hx(t, HKind::List(vec![]), span),
                        _ => {
                            self.err(
                                Diagnostic::error(
                                    "E0141",
                                    "cannot infer the element type of an empty list",
                                    span,
                                )
                                .with_help("annotate it: `let xs: [float] = []`"),
                            );
                            hx(Ty::Error, HKind::Error, span)
                        }
                    };
                }
                let mut hs: Vec<HExpr> = Vec::new();
                let mut elem = want_elem;
                for it in items {
                    let h = self.expr(it, elem);
                    if elem.is_none() && h.ty != Ty::Error && h.ty != Ty::NoneLit {
                        elem = Some(h.ty);
                    }
                    let want = elem.unwrap_or(h.ty);
                    hs.push(self.coerce(h, want, "list element"));
                }
                match elem {
                    Some(el) if !matches!(el, Ty::Error | Ty::Unit | Ty::Never | Ty::NoneLit) => {
                        let t = self.tab.list(el);
                        hx(t, HKind::List(hs), span)
                    }
                    _ => {
                        self.err(Diagnostic::error(
                            "E0128",
                            "cannot infer the element type of this list",
                            span,
                        ));
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
            ExprKind::Str(s) => {
                let i = self.intern(s);
                hx(Ty::Str, HKind::Str(i), span)
            }
            ExprKind::Interp(parts) => self.interp(parts, span),
            ExprKind::IfLet {
                pat,
                scrut,
                then,
                els,
            } => self.if_let(pat, scrut, then, els.as_deref(), expect, span),
            ExprKind::Access { .. } => {
                // the ECS pass rewrites every access it understands; what is left was not valid
                self.err(Diagnostic::error(
                    "E0222",
                    "`get<..>()`, `has<..>()` and `res<..>()` are not available here",
                    span,
                ));
                hx(Ty::Error, HKind::Error, span)
            }
            ExprKind::Query(_) | ExprKind::Removed(_) => {
                self.err(
                    Diagnostic::error(
                        "E0222",
                        "this `query<..>` or `removed<..>()` could not be lowered here",
                        span,
                    )
                    .with_help("a query needs `use ecs::query`; a `mut` query is the iterable of a `for`: `for (var a, b) in query<mut A, B>() { .. }`"),
                );
                hx(Ty::Error, HKind::Error, span)
            }
            ExprKind::For {
                var,
                var2,
                vars,
                iter,
                body,
            } => self.for_loop(var, var2.as_ref(), vars, iter, body, span),
            ExprKind::Range(..) => {
                self.err(Diagnostic::error(
                    "E0151",
                    "a range can only be used as `for x in lo..hi`",
                    span,
                ));
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    /// The common type of two branches (`Never` and errors adapt to the other side).
    fn join(&mut self, a: Ty, b: Ty, _aspan: Span, bspan: Span, what: &str) -> Ty {
        if a == b || b == Ty::Never || b == Ty::Error {
            a
        } else if a == Ty::Never || a == Ty::Error {
            b
        } else {
            let (x, y) = (self.ty_name(a), self.ty_name(b));
            self.err(Diagnostic::error(
                "E0100",
                format!("{what} have incompatible types: `{x}` and `{y}`"),
                bspan,
            ));
            Ty::Error
        }
    }

    fn interp(&mut self, parts: &[ast::InterpPart], span: Span) -> HExpr {
        let mut acc: Option<HExpr> = None;
        for (pi, p) in parts.iter().enumerate() {
            let piece = match p {
                ast::InterpPart::Text(t) => {
                    let i = self.intern(t);
                    hx(Ty::Str, HKind::Str(i), span)
                }
                ast::InterpPart::Expr(e) => {
                    let h = self.expr(e, None);
                    let spec = match parts.get(pi + 1) {
                        Some(ast::InterpPart::Spec(s, at)) => Some((s.as_str(), *at)),
                        _ => None,
                    };
                    self.display(h, e.span, spec)
                }
                ast::InterpPart::Spec(..) => continue,
            };
            acc = Some(match acc {
                None => piece,
                Some(a) => {
                    if a.ty == Ty::Error || piece.ty == Ty::Error {
                        hx(Ty::Error, HKind::Error, span)
                    } else {
                        hx(
                            Ty::Str,
                            HKind::Binary(BinOp::Add, Box::new(a), Box::new(piece)),
                            span,
                        )
                    }
                }
            });
        }
        acc.unwrap_or_else(|| {
            let i = self.intern("");
            hx(Ty::Str, HKind::Str(i), span)
        })
    }

    /// `for x in lo..hi { .. }` and `for x in list { .. }`, desugared to a `while` with hidden
    /// locals (so the VM has no loop construct beyond `while`).
    fn for_loop(
        &mut self,
        var: &ast::Ident,
        var2: Option<&ast::Ident>,
        vars: &[(ast::Ident, bool)],
        iter: &ast::Expr,
        body: &ast::Block,
        span: Span,
    ) -> HExpr {
        let mark = self.scope.len();
        let mut stmts: Vec<HStmt> = Vec::new();
        let int_lit = |v: i64, sp: Span| hx(Ty::Int, HKind::Int(v), sp);
        let (idx, end, elem_of): (LocalId, HExpr, Option<(LocalId, Ty)>);
        let mut inclusive_range = false;
        // a map being iterated: its hidden local, its type and its value type
        let mut map_info: Option<(LocalId, Ty, Ty)> = None;
        match &iter.kind {
            ExprKind::Range(lo, hi, inclusive) => {
                inclusive_range = *inclusive;
                let l = self.expr(lo, Some(Ty::Int));
                let l = self.coerce(l, Ty::Int, "range start");
                let h = self.expr(hi, Some(Ty::Int));
                let h = self.coerce(h, Ty::Int, "range end");
                idx = self.hidden("$i", Ty::Int, true);
                stmts.push(HStmt::Let(idx, l));
                let e = self.hidden("$end", Ty::Int, false);
                stmts.push(HStmt::Let(e, h));
                end = hx(Ty::Int, HKind::Local(e), span);
                elem_of = None;
            }
            _ => {
                if matches!(iter.kind, ExprKind::Call { .. } | ExprKind::Path(_))
                    && let Some(c) = self.chain_of(iter)
                {
                    let h = self.for_chain(var, var2, vars, c, body, span);
                    self.scope.truncate(mark);
                    return h;
                }
                let it = self.expr(iter, None);
                // maps and sets iterate over their keys, in insertion order
                let it = match it.ty {
                    Ty::Map(i) => {
                        let (k, v) = self.tab.map_kv(i);
                        let ml = self.hidden("$map", it.ty, false);
                        let mty = it.ty;
                        stmts.push(HStmt::Let(ml, it));
                        map_info = Some((ml, mty, v));
                        let lt = self.tab.list(k);
                        hx(
                            lt,
                            HKind::MapKeys(Box::new(hx(mty, HKind::Local(ml), span))),
                            span,
                        )
                    }
                    Ty::Set(i) => {
                        let lt = self.tab.list(self.tab.set_elem(i));
                        hx(lt, HKind::MapKeys(Box::new(it)), span)
                    }
                    _ => it,
                };
                match it.ty {
                    Ty::List(k) => {
                        let et = self.tab.elem(k);
                        let lst = self.hidden("$list", it.ty, false);
                        stmts.push(HStmt::Let(lst, it));
                        idx = self.hidden("$i", Ty::Int, true);
                        stmts.push(HStmt::Let(idx, int_lit(0, span)));
                        let e = self.hidden("$end", Ty::Int, false);
                        let len = hx(
                            Ty::Int,
                            HKind::ListLen(Box::new(hx(
                                self.locals[lst as usize].ty,
                                HKind::Local(lst),
                                span,
                            ))),
                            span,
                        );
                        stmts.push(HStmt::Let(e, len));
                        end = hx(Ty::Int, HKind::Local(e), span);
                        elem_of = Some((lst, et));
                    }
                    Ty::Error => {
                        self.scope.truncate(mark);
                        return hx(Ty::Error, HKind::Error, span);
                    }
                    other => {
                        let n = self.ty_name(other);
                        self.err(
                            Diagnostic::error(
                                "E0153",
                                format!("cannot loop over a value of type `{n}`"),
                                it.span,
                            )
                            .with_help("loop over a range `0..n`, a list, a map or a set"),
                        );
                        self.scope.truncate(mark);
                        return hx(Ty::Error, HKind::Error, span);
                    }
                }
            }
        }
        let cond = hx(
            Ty::Bool,
            HKind::Binary(
                if inclusive_range {
                    BinOp::Le
                } else {
                    BinOp::Lt
                },
                Box::new(hx(Ty::Int, HKind::Local(idx), span)),
                Box::new(end),
            ),
            span,
        );
        // body: let var = $i (or $list[$i]); { body }; $i += 1
        let inner_mark = self.scope.len();
        let at = |this: &Self, lst: LocalId| {
            hx(
                this.tab_elem_of(this.locals[lst as usize].ty),
                HKind::Index(
                    Box::new(hx(this.locals[lst as usize].ty, HKind::Local(lst), span)),
                    Box::new(hx(Ty::Int, HKind::Local(idx), span)),
                ),
                span,
            )
        };
        if var2.is_some() && (elem_of.is_none() || (map_info.is_none() && elem_of.is_none())) {
            self.err(Diagnostic::error(
                "E0153",
                "two loop variables need a map (`for (k, v) in m`) or a list (`for (i, x) in xs`)",
                span,
            ));
        }
        if map_info.is_some() && var2.is_none() {
            self.err(
                Diagnostic::error("E0153", "a map loop needs two names", var.span)
                    .with_help("write `for (key, value) in map { .. }`, or loop over `map.keys()`"),
            );
        }
        let (vty, init, second) = match (elem_of, var2.is_some(), map_info) {
            (None, ..) => (Ty::Int, hx(Ty::Int, HKind::Local(idx), span), None),
            (Some((lst, et)), false, _) => (et, at(self, lst), None),
            (Some((lst, et)), true, None) => (
                Ty::Int,
                hx(Ty::Int, HKind::Local(idx), span),
                Some((et, at(self, lst))),
            ),
            (Some((lst, et)), true, Some((ml, mty, vt))) => {
                let opt = self.tab.opt(vt);
                let get = hx(
                    opt,
                    HKind::MapGet(
                        Box::new(hx(mty, HKind::Local(ml), span)),
                        Box::new(at(self, lst)),
                    ),
                    span,
                );
                (
                    et,
                    at(self, lst),
                    Some((vt, hx(vt, HKind::Unwrap(Box::new(get)), span))),
                )
            }
        };
        let v = self.declare(&var.name, vty, false, var.span);
        let second_local = match (&second, var2) {
            (Some((t, _)), Some(n2)) => Some(self.declare(&n2.name, *t, false, n2.span)),
            _ => None,
        };
        self.loops.push(false);
        let b = self.block(body, None);
        self.loops.pop();
        if !matches!(b.ty, Ty::Unit | Ty::Never | Ty::Error) {
            let n = self.ty_name(b.ty);
            self.err(
                Diagnostic::error(
                    "E0109",
                    format!("the body of `for` must have type `()`, found `{n}`"),
                    b.span,
                )
                .with_help("end the last expression with `;` to discard its value"),
            );
        }
        self.scope.truncate(inner_mark);
        let bump = hx(
            Ty::Unit,
            HKind::Assign(
                Place {
                    root: idx,
                    steps: vec![],
                    ty: Ty::Int,
                },
                Box::new(hx(
                    Ty::Int,
                    HKind::Binary(
                        BinOp::Add,
                        Box::new(hx(Ty::Int, HKind::Local(idx), span)),
                        Box::new(int_lit(1, span)),
                    ),
                    span,
                )),
            ),
            span,
        );
        let loop_body = hx(
            Ty::Unit,
            HKind::Block(
                {
                    let mut ss = vec![HStmt::Let(v, init)];
                    if let (Some(l2), Some((_, init2))) = (second_local, second) {
                        ss.push(HStmt::Let(l2, init2));
                    }
                    ss.push(HStmt::Expr(b));
                    ss
                },
                None,
            ),
            span,
        );
        stmts.push(HStmt::Expr(hx(
            Ty::Unit,
            HKind::While(Box::new(cond), Box::new(loop_body), Some(Box::new(bump))),
            span,
        )));
        self.scope.truncate(mark);
        hx(Ty::Unit, HKind::Block(stmts, None), span)
    }

    /// The element type of a list type (`Error` for anything else).
    fn tab_elem_of(&self, t: Ty) -> Ty {
        match t {
            Ty::List(k) => self.tab.elem(k),
            _ => Ty::Error,
        }
    }

    fn hidden(&mut self, name: &str, ty: Ty, mutable: bool) -> LocalId {
        let id = self.locals.len() as LocalId;
        self.locals.push(Local {
            name: name.to_string(),
            ty,
            mutable,
        });
        self.decl_spans.push(Span::new(0, 0));
        id
    }

    fn unary(&mut self, op: UnOp, inner: &ast::Expr, expect: Option<Ty>, span: Span) -> HExpr {
        match op {
            UnOp::Not => {
                let v = self.expr(inner, Some(Ty::Bool));
                let v = self.coerce(v, Ty::Bool, "operand of `not`");
                hx(Ty::Bool, HKind::Unary(op, Box::new(v)), span)
            }
            UnOp::Neg => {
                let v = self.expr(inner, expect);
                match (v.ty, &v.kind) {
                    (Ty::Int, HKind::Int(n)) => hx(Ty::Int, HKind::Int(n.wrapping_neg()), span),
                    (Ty::Float, HKind::Float(n)) => hx(Ty::Float, HKind::Float(-n), span),
                    (Ty::Int | Ty::Float | Ty::Vec3, _) => {
                        hx(v.ty, HKind::Unary(op, Box::new(v)), span)
                    }
                    (Ty::Error, _) => v,
                    (other, _) => {
                        let n = self.ty_name(other);
                        self.err(Diagnostic::error(
                            "E0106",
                            format!("cannot negate a value of type `{n}`"),
                            span,
                        ));
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
        }
    }

    fn binop_ty(op: BinOp, l: Ty, r: Ty) -> Option<Ty> {
        use BinOp::*;
        match op {
            Add | Sub => match (l, r) {
                (Ty::Str, Ty::Str) if op == Add => Some(Ty::Str),
                (Ty::Int, Ty::Int) => Some(Ty::Int),
                (Ty::Float, Ty::Float) => Some(Ty::Float),
                (Ty::Vec3, Ty::Vec3) => Some(Ty::Vec3),
                _ => None,
            },
            Mul => match (l, r) {
                (Ty::Int, Ty::Int) => Some(Ty::Int),
                (Ty::Float, Ty::Float) => Some(Ty::Float),
                (Ty::Vec3, Ty::Float) | (Ty::Float, Ty::Vec3) => Some(Ty::Vec3),
                _ => None,
            },
            Div => match (l, r) {
                (Ty::Int, Ty::Int) => Some(Ty::Int),
                (Ty::Float, Ty::Float) => Some(Ty::Float),
                (Ty::Vec3, Ty::Float) => Some(Ty::Vec3),
                _ => None,
            },
            Rem => (l == Ty::Int && r == Ty::Int).then_some(Ty::Int),
            Eq | Ne => (l == r
                && matches!(
                    l,
                    Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Entity | Ty::Asset(_)
                ))
            .then_some(Ty::Bool),
            Lt | Le | Gt | Ge => (l == r && l.is_numeric()).then_some(Ty::Bool),
            And | Or => (l == Ty::Bool && r == Ty::Bool).then_some(Ty::Bool),
            Coalesce => None,
        }
    }

    fn is_int_literal(e: &ast::Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) => true,
            ExprKind::Unary(UnOp::Neg, i) => Self::is_int_literal(i),
            _ => false,
        }
    }

    fn binary(&mut self, op: BinOp, l: &ast::Expr, r: &ast::Expr, span: Span) -> HExpr {
        if op == BinOp::Coalesce {
            let lh = self.expr(l, None);
            let inner = match lh.ty {
                Ty::Opt(k) => Some(self.tab.inner(k)),
                Ty::Error => None,
                other => {
                    let n = self.ty_name(other);
                    self.err(
                        Diagnostic::error(
                            "E0154",
                            format!("the left side of `??` must be an option, found `{n}`"),
                            lh.span,
                        )
                        .with_help("`a ?? b` gives `a`'s value, or `b` when `a` is `none`"),
                    );
                    None
                }
            };
            let rh = self.expr(r, inner);
            let Some(t) = inner else {
                return hx(Ty::Error, HKind::Error, span);
            };
            let rh = self.coerce(rh, t, "right side of `??`");
            return hx(t, HKind::Coalesce(Box::new(lh), Box::new(rh)), span);
        }
        if matches!(op, BinOp::Eq | BinOp::Ne) {
            let (lh, rh) = (self.expr(l, None), self.expr(r, None));
            let none_side = match (lh.ty, rh.ty) {
                (Ty::Opt(_), Ty::NoneLit) => Some(lh.clone()),
                (Ty::NoneLit, Ty::Opt(_)) => Some(rh.clone()),
                _ => None,
            };
            if let Some(o) = none_side {
                let some = hx(Ty::Bool, HKind::IsSome(Box::new(o)), span);
                return if op == BinOp::Ne {
                    some
                } else {
                    hx(Ty::Bool, HKind::Unary(UnOp::Not, Box::new(some)), span)
                };
            }
            if lh.ty != Ty::Error && rh.ty != Ty::Error {
                if lh.ty == rh.ty
                    && let Ty::Enum(e) = lh.ty
                {
                    if self.tab.enums[e as usize].payload {
                        let n = self.ty_name(lh.ty);
                        self.err(
                            Diagnostic::error(
                                "E0106",
                                format!("`{n}` carries data and cannot be compared with `==`"),
                                span,
                            )
                            .with_help("use `match`, or `if let` to test one variant"),
                        );
                        return hx(Ty::Error, HKind::Error, span);
                    }
                    return hx(
                        Ty::Bool,
                        HKind::Binary(op, Box::new(lh), Box::new(rh)),
                        span,
                    );
                }
                return self.finish_binary(op, lh, rh, span);
            }
            return hx(Ty::Error, HKind::Error, span);
        }
        let logical = matches!(op, BinOp::And | BinOp::Or);
        // `2 * x`: when the left side is an integer literal, let the right side decide its type
        let (lh, rh) = if !logical && Self::is_int_literal(l) && !Self::is_int_literal(r) {
            let rh = self.expr(r, None);
            let want = if matches!(rh.ty, Ty::Float | Ty::Vec3) {
                Ty::Float
            } else {
                rh.ty
            };
            let lh = self.expr(l, Some(want));
            (lh, rh)
        } else {
            let lh = self.expr(l, if logical { Some(Ty::Bool) } else { None });
            let want = if logical {
                Ty::Bool
            } else if lh.ty == Ty::Vec3 && matches!(op, BinOp::Mul | BinOp::Div) {
                Ty::Float
            } else {
                lh.ty
            };
            let rh = self.expr(r, Some(want));
            (lh, rh)
        };
        if lh.ty == Ty::Error || rh.ty == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        self.finish_binary(op, lh, rh, span)
    }

    fn finish_binary(&mut self, op: BinOp, lh: HExpr, rh: HExpr, span: Span) -> HExpr {
        match Self::binop_ty(op, lh.ty, rh.ty) {
            Some(t) => hx(t, HKind::Binary(op, Box::new(lh), Box::new(rh)), span),
            None => {
                let (a, b) = (self.ty_name(lh.ty), self.ty_name(rh.ty));
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    BinOp::Eq => "==",
                    BinOp::Ne => "!=",
                    BinOp::Lt => "<",
                    BinOp::Le => "<=",
                    BinOp::Gt => ">",
                    BinOp::Ge => ">=",
                    BinOp::And => "and",
                    BinOp::Or => "or",
                    BinOp::Coalesce => "??",
                };
                let mut d = Diagnostic::error(
                    "E0106",
                    format!("cannot apply `{sym}` to `{a}` and `{b}`"),
                    span,
                )
                .with_label(lh.span, format!("`{a}`"))
                .with_label(rh.span, format!("`{b}`"));
                if matches!((lh.ty, rh.ty), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
                    d = d.with_help("there is no implicit conversion between `int` and `float`: use `as float` or `as int`");
                }
                self.err(d);
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    // ---- places -------------------------------------------------------------------------

    fn place(&mut self, e: &ast::Expr) -> Option<Place> {
        match &e.kind {
            ExprKind::Path(name) => {
                let Some(id) = self.lookup(name) else {
                    let mut d = Diagnostic::error(
                        "E0101",
                        format!("cannot find value `{name}` in this scope"),
                        e.span,
                    );
                    if let Some(s) = suggest(name, self.scope.iter().map(|(n, _)| n.as_str())) {
                        d = d.with_help(format!("a local with a similar name exists: `{s}`"));
                        d = d.with_rename_fix(&s);
                    }
                    self.err(d);
                    return None;
                };
                Some(Place {
                    root: id,
                    steps: Vec::new(),
                    ty: self.locals[id as usize].ty,
                })
            }
            ExprKind::Field(base, name) => {
                let mut p = self.place(base)?;
                if matches!(p.steps.last(), Some(Step::Comp(_))) {
                    return None;
                }
                match p.ty {
                    Ty::Struct(sid) => {
                        let info = &self.structs[sid as usize];
                        let heap = info.heap;
                        let f = info.fields.iter().find(|f| f.name == name.name).cloned();
                        match f {
                            Some(f) => {
                                let tys = self.tys();
                                let (rc, w) = (tys.is_rc(f.ty), tys.width(f.ty));
                                p.steps.push(if heap {
                                    Step::Field {
                                        idx: f.offset,
                                        rc,
                                        w,
                                        ty: f.ty,
                                    }
                                } else {
                                    Step::Off(f.offset, f.ty)
                                });
                                p.ty = f.ty;
                                Some(p)
                            }
                            None => {
                                self.no_field(p.ty, name);
                                None
                            }
                        }
                    }
                    Ty::Vec3 => match name.name.as_str() {
                        "x" | "y" | "z" => {
                            p.steps.push(Step::Comp(name.name.as_bytes()[0] - b'x'));
                            p.ty = Ty::Float;
                            Some(p)
                        }
                        _ => {
                            self.no_field(Ty::Vec3, name);
                            None
                        }
                    },
                    Ty::Error => None,
                    other => {
                        self.no_field(other, name);
                        None
                    }
                }
            }
            ExprKind::Index(base, idx) => {
                let mut p = self.place(base)?;
                let Ty::List(k) = p.ty else {
                    let n = self.ty_name(p.ty);
                    self.err(Diagnostic::error(
                        "E0107",
                        format!("cannot index into a value of type `{n}`"),
                        e.span,
                    ));
                    return None;
                };
                let el = self.tab.elem(k);
                let i = self.expr(idx, Some(Ty::Int));
                let i = self.coerce(i, Ty::Int, "index");
                p.steps.push(Step::Index(Box::new(i), el));
                p.ty = el;
                Some(p)
            }
            _ => {
                self.err(
                    Diagnostic::error("E0111", "this expression cannot be assigned to", e.span)
                        .with_help("the left side must be a variable, a field, a `Vec3` component or a list element"),
                );
                None
            }
        }
    }

    /// The HIR expression that reads a place.
    fn place_read(&self, p: &Place, span: Span) -> HExpr {
        let mut e = hx(self.locals[p.root as usize].ty, HKind::Local(p.root), span);
        for s in &p.steps {
            e = match s {
                Step::Off(o, ty) => hx(*ty, HKind::Field(Box::new(e), *o), span),
                Step::Comp(c) => hx(Ty::Float, HKind::Comp(Box::new(e), *c), span),
                Step::Field { idx, rc, ty, .. } => hx(
                    *ty,
                    HKind::HField {
                        base: Box::new(e),
                        idx: *idx,
                        rc: *rc,
                    },
                    span,
                ),
                Step::Index(i, ty) => hx(*ty, HKind::Index(Box::new(e), i.clone()), span),
            };
        }
        e
    }

    fn no_field(&mut self, ty: Ty, name: &ast::Ident) {
        let n = self.ty_name(ty);
        let mut d = Diagnostic::error(
            "E0103",
            format!("type `{n}` has no field `{}`", name.name),
            name.span,
        );
        match ty {
            Ty::Struct(sid) => {
                if let Some(s) = suggest(
                    &name.name,
                    self.structs[sid as usize]
                        .fields
                        .iter()
                        .map(|f| f.name.as_str()),
                ) {
                    d = d.with_help(format!("a field with a similar name exists: `{s}`"));
                    d = d.with_rename_fix(&s);
                }
            }
            Ty::Vec3 => d = d.with_help("`Vec3` has the fields `x`, `y` and `z`"),
            _ => {}
        }
        self.err(d);
    }

    fn place_expr(&self, p: &Place, span: Span) -> HExpr {
        self.place_read(p, span)
    }

    fn check_mutable(&mut self, p: &Place, span: Span, what: &str) -> bool {
        let l = &self.locals[p.root as usize];
        if l.mutable {
            return true;
        }
        let name = l.name.clone();
        let decl = self.decl_spans[p.root as usize];
        if self.caps.iter().any(|c| c.inner == p.root) {
            self.err(
                Diagnostic::error(
                    "E0199",
                    format!("cannot {what} `{name}`: a closure captures it by value"),
                    span,
                )
                .with_help(
                    "the closure works on a copy; return the new value, or keep the state in a list or a struct passed in",
                ),
            );
            return false;
        }
        let mut d = Diagnostic::error(
            "E0110",
            format!("cannot {what} `{name}` because it is not declared with `var`"),
            span,
        )
        .with_label(decl, format!("`{name}` is declared here without `var`"))
        .with_help(format!(
            "declare it with `var {name}` (or take the parameter as `var {name}: ...`)"
        ));
        // `let x` becomes `var x`; a parameter gets a `var` in front
        let before = self.src.get(..decl.start as usize).unwrap_or("");
        let trimmed = before.trim_end();
        if trimmed.ends_with("let") && !self.src.is_empty() {
            let at = trimmed.len() as u32;
            d = d.with_fix(
                format!("Declare `{name}` with `var`"),
                vec![(Span::new(at - 3, at), "var".to_string())],
            );
        } else if !self.src.is_empty() && !trimmed.ends_with("var") {
            d = d.with_fix(
                format!("Take `{name}` as `var`"),
                vec![(Span::new(decl.start, decl.start), "var ".to_string())],
            );
        }
        self.err(d);
        false
    }

    fn assign(&mut self, op: Option<BinOp>, lhs: &ast::Expr, rhs: &ast::Expr, span: Span) -> HExpr {
        let unit_err = hx(Ty::Error, HKind::Error, span);
        if let ExprKind::Index(base, key) = &lhs.kind
            && let Some(h) = self.map_assign(op, base, key, rhs, span)
        {
            return h;
        }
        let Some(place) = self.place(lhs) else {
            // still check the right side for its own errors
            self.expr(rhs, None);
            return unit_err;
        };
        let ok = self.check_mutable(&place, lhs.span, "assign to");
        let r = self.expr(rhs, Some(place.ty));
        let value = match op {
            None => self.coerce(r, place.ty, "value"),
            Some(bop) => {
                let cur = self.place_expr(&place, lhs.span);
                if cur.ty == Ty::Error || r.ty == Ty::Error {
                    return unit_err;
                }
                match Self::binop_ty(bop, cur.ty, r.ty) {
                    Some(t) if t == cur.ty => {
                        hx(t, HKind::Binary(bop, Box::new(cur), Box::new(r)), span)
                    }
                    _ => {
                        let (a, b) = (self.ty_name(cur.ty), self.ty_name(r.ty));
                        self.err(Diagnostic::error(
                            "E0106",
                            format!("cannot apply this compound assignment to `{a}` and `{b}`"),
                            span,
                        ));
                        return unit_err;
                    }
                }
            }
        };
        if !ok {
            return unit_err;
        }
        hx(Ty::Unit, HKind::Assign(place, Box::new(value)), span)
    }

    fn field(&mut self, b: HExpr, name: &ast::Ident, span: Span) -> HExpr {
        match b.ty {
            Ty::Struct(sid) => {
                let info = &self.structs[sid as usize];
                let heap = info.heap;
                let f = info.fields.iter().find(|f| f.name == name.name).cloned();
                match f {
                    Some(f) if heap => {
                        let rc = self.tys().is_rc(f.ty);
                        hx(
                            f.ty,
                            HKind::HField {
                                base: Box::new(b),
                                idx: f.offset,
                                rc,
                            },
                            span,
                        )
                    }
                    Some(f) => hx(f.ty, HKind::Field(Box::new(b), f.offset), span),
                    None => {
                        self.no_field(b.ty, name);
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
            Ty::Vec3 => match name.name.as_str() {
                "x" | "y" | "z" => hx(
                    Ty::Float,
                    HKind::Comp(Box::new(b), name.name.as_bytes()[0] - b'x'),
                    span,
                ),
                // swizzles: `v.xy` is the `Vec2` of the prelude's `Vec3::xy()`
                "xy" | "xz" | "yz" => {
                    let method = name.name.clone();
                    self.with_temp(b, span, |this, path| {
                        let call = ast::Expr {
                            kind: ExprKind::Call {
                                callee: Box::new(ast::Expr {
                                    kind: ExprKind::Field(
                                        Box::new(path.clone()),
                                        ast::Ident {
                                            name: method,
                                            span: name.span,
                                        },
                                    ),
                                    span,
                                }),
                                args: vec![],
                            },
                            span,
                        };
                        this.expr(&call, None)
                    })
                }
                _ => {
                    self.no_field(Ty::Vec3, name);
                    hx(Ty::Error, HKind::Error, span)
                }
            },
            Ty::Error => hx(Ty::Error, HKind::Error, span),
            other => {
                self.no_field(other, name);
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    fn struct_lit(
        &mut self,
        name: &ast::Ident,
        fields: &[(ast::Ident, ast::Expr)],
        span: Span,
    ) -> HExpr {
        if name.name.contains("::")
            && let Some(h) = self.variant_struct_lit(name, fields, span)
        {
            return h;
        }
        // `Vec3 { x: 1.0, y: 2.0, z: 0.0 }`: the built-in vector, built like any struct literal
        if name.name == "Vec3" {
            let mut parts: [Option<HExpr>; 3] = [None, None, None];
            for (n, e) in fields {
                let Some(k) = ["x", "y", "z"].iter().position(|c| *c == n.name) else {
                    let mut d = Diagnostic::error(
                        "E0103",
                        format!("struct `Vec3` has no field `{}`", n.name),
                        n.span,
                    )
                    .with_help("`Vec3` has the fields `x`, `y` and `z`");
                    if n.name == ".." {
                        d = Diagnostic::error(
                            "E0123",
                            "`Vec3 { .., ..base }` is not supported",
                            n.span,
                        )
                        .with_help("write the three fields, or `Vec3::new(x, y, z)`");
                    }
                    self.err(d);
                    self.expr(e, None);
                    continue;
                };
                if parts[k].is_some() {
                    self.err(Diagnostic::error(
                        "E0125",
                        format!("field `{}` is given twice", n.name),
                        n.span,
                    ));
                }
                let v = self.expr(e, Some(Ty::Float));
                parts[k] = Some(self.coerce(v, Ty::Float, "vector component"));
            }
            let mut args = Vec::new();
            for (k, p) in parts.into_iter().enumerate() {
                match p {
                    Some(expr) => args.push(HArg {
                        expr,
                        writeback: None,
                    }),
                    None => {
                        let c = ["x", "y", "z"][k];
                        self.err(Diagnostic::error(
                            "E0129",
                            format!("missing field `{c}` in the `Vec3` literal"),
                            span,
                        ));
                        return hx(Ty::Error, HKind::Error, span);
                    }
                }
            }
            return hx(
                Ty::Vec3,
                HKind::Call(Callee::Intrinsic(Intrinsic::Vec3New), args),
                span,
            );
        }
        let Some(&sid) = self.struct_ids.get(name.name.as_str()).or_else(|| {
            self.struct_ids
                .get(name.name.rsplit("::").next().unwrap_or(&name.name))
        }) else {
            let mut d = Diagnostic::error(
                "E0122",
                format!("cannot find struct `{}` in this scope", name.name),
                name.span,
            );
            if let Some(s) = suggest(&name.name, self.struct_ids.keys().map(String::as_str)) {
                d = d.with_help(format!("a struct with a similar name exists: `{s}`"));
                d = d.with_rename_fix(&s);
            }
            self.err(d);
            return hx(Ty::Error, HKind::Error, span);
        };
        let info = self.structs[sid as usize].clone();
        // update syntax: `Foo { x: 1.0, ..base }` is `{ let $u = base; Foo { x: 1.0, y: $u.y, .. } }`
        if let Some(bi) = fields.iter().position(|(n, _)| n.name == "..") {
            self.n_update += 1;
            let tmp = format!("$u{}", self.n_update);
            let id = |n: &str| ast::Ident {
                name: n.to_string(),
                span,
            };
            let mut nf: Vec<(ast::Ident, ast::Expr)> = fields
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != bi)
                .map(|(_, f)| f.clone())
                .collect();
            for f in &info.fields {
                if !nf.iter().any(|(n, _)| n.name == f.name) {
                    let recv = ast::Expr {
                        kind: ast::ExprKind::Path(tmp.clone()),
                        span: fields[bi].1.span,
                    };
                    nf.push((
                        id(&f.name),
                        ast::Expr {
                            kind: ast::ExprKind::Field(Box::new(recv), id(&f.name)),
                            span: fields[bi].1.span,
                        },
                    ));
                }
            }
            let lit = ast::Expr {
                kind: ast::ExprKind::StructLit {
                    name: name.clone(),
                    fields: nf,
                },
                span,
            };
            let block = ast::Block {
                stmts: vec![ast::Stmt::Let(ast::LetStmt {
                    mutable: false,
                    name: id(&tmp),
                    ty: None,
                    init: fields[bi].1.clone(),
                    span,
                })],
                tail: Some(Box::new(lit)),
                span,
            };
            return self.expr(
                &ast::Expr {
                    kind: ast::ExprKind::Block(block),
                    span,
                },
                None,
            );
        }
        let mut vals: Vec<Option<HExpr>> = vec![None; info.fields.len()];
        for (fname, fval) in fields {
            match info.fields.iter().position(|f| f.name == fname.name) {
                Some(i) => {
                    let h = self.expr(fval, Some(info.fields[i].ty));
                    let h = self.coerce(h, info.fields[i].ty, "field value");
                    if vals[i].is_some() {
                        self.err(Diagnostic::error(
                            "E0125",
                            format!("field `{}` is set twice", fname.name),
                            fname.span,
                        ));
                    }
                    vals[i] = Some(h);
                }
                None => {
                    let mut d = Diagnostic::error(
                        "E0103",
                        format!("struct `{}` has no field `{}`", info.name, fname.name),
                        fname.span,
                    );
                    if let Some(s) =
                        suggest(&fname.name, info.fields.iter().map(|f| f.name.as_str()))
                    {
                        d = d.with_help(format!("a field with a similar name exists: `{s}`"));
                        d = d.with_rename_fix(&s);
                    }
                    self.err(d);
                    self.expr(fval, None);
                }
            }
        }
        for (i, v) in vals.iter_mut().enumerate() {
            if v.is_none()
                && let Some(Some(d)) = self.defaults.get(sid as usize).and_then(|ds| ds.get(i))
            {
                *v = Some(d.clone());
            }
        }
        let missing: Vec<&str> = info
            .fields
            .iter()
            .zip(&vals)
            .filter(|(_, v)| v.is_none())
            .map(|(f, _)| f.name.as_str())
            .collect();
        if !missing.is_empty() {
            self.err(
                Diagnostic::error(
                    "E0129",
                    format!(
                        "missing field{} in `{}`: {}",
                        if missing.len() > 1 { "s" } else { "" },
                        info.name,
                        missing.join(", ")
                    ),
                    span,
                )
                .with_help("give every field, or declare a default: `field: T = value`"),
            );
            return hx(Ty::Error, HKind::Error, span);
        }
        let list = vals
            .into_iter()
            .enumerate()
            .map(|(i, v)| (i as u16, v.unwrap()))
            .collect();
        hx(Ty::Struct(sid), HKind::StructLit(sid, list), span)
    }

    // ---- calls --------------------------------------------------------------------------

    /// `assert(cond[, message])`, `assert_eq(a, b)`, `assert_ne(a, b)` and `fail(message)`: a trap
    /// with a message, which `gobo test` reports.
    fn assertion(&mut self, name: &str, args: &[ast::Arg], span: Span) -> HExpr {
        let lit = |this: &mut Self, s: &str| {
            let i = this.intern(s);
            hx(Ty::Str, HKind::Str(i), span)
        };
        let panic = |m: HExpr| hx(Ty::Never, HKind::Panic(Box::new(m)), span);
        let unit_if = |c: HExpr, then: HExpr| {
            hx(Ty::Unit, HKind::If(Box::new(c), Box::new(then), None), span)
        };
        match name {
            "fail" => {
                if args.len() != 1 {
                    self.arity_error(name, 1, args.len(), span, None);
                    return hx(Ty::Error, HKind::Error, span);
                }
                let m = self.expr(&args[0].expr, Some(Ty::Str));
                let m = self.coerce(m, Ty::Str, "message");
                panic(m)
            }
            "assert" => {
                if !(1..=2).contains(&args.len()) {
                    self.arity_error(name, 1, args.len(), span, None);
                    return hx(Ty::Error, HKind::Error, span);
                }
                let c = self.expr(&args[0].expr, Some(Ty::Bool));
                let c = self.coerce(c, Ty::Bool, "condition");
                let msg = match args.get(1) {
                    Some(a) => {
                        let m = self.expr(&a.expr, Some(Ty::Str));
                        self.coerce(m, Ty::Str, "message")
                    }
                    None => lit(self, "assertion failed"),
                };
                let not = hx(Ty::Bool, HKind::Unary(UnOp::Not, Box::new(c)), span);
                unit_if(not, panic(msg))
            }
            _ => {
                // assert_eq / assert_ne
                if args.len() != 2 {
                    self.arity_error(name, 2, args.len(), span, None);
                    return hx(Ty::Error, HKind::Error, span);
                }
                let a = self.expr(&args[0].expr, None);
                let b = self.expr(&args[1].expr, Some(a.ty));
                let b = self.coerce(b, a.ty, "right side");
                if a.ty == Ty::Error || b.ty == Ty::Error {
                    return hx(Ty::Error, HKind::Error, span);
                }
                let printable = matches!(a.ty, Ty::Int | Ty::Float | Ty::Bool | Ty::Str);
                let comparable = printable
                    || matches!(a.ty, Ty::Entity | Ty::Asset(_))
                    || matches!(a.ty, Ty::Enum(e) if !self.tab.enums[e as usize].payload);
                if !comparable {
                    let n = self.ty_name(a.ty);
                    self.err(
                        Diagnostic::error(
                            "E0106",
                            format!("`{name}` cannot compare values of type `{n}`"),
                            span,
                        )
                        .with_help("compare the parts: `assert_eq(a.x, b.x)`"),
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                let (la, lb) = (
                    self.hidden("$left", a.ty, false),
                    self.hidden("$right", a.ty, false),
                );
                let l = hx(a.ty, HKind::Local(la), span);
                let r = hx(a.ty, HKind::Local(lb), span);
                let eq = name == "assert_eq";
                let cond = hx(
                    Ty::Bool,
                    HKind::Binary(
                        if eq { BinOp::Ne } else { BinOp::Eq },
                        Box::new(l.clone()),
                        Box::new(r.clone()),
                    ),
                    span,
                );
                let text = |this: &mut Self, e: HExpr| -> HExpr {
                    match e.ty {
                        Ty::Str => e,
                        Ty::Int | Ty::Float | Ty::Bool => {
                            hx(Ty::Str, HKind::ToStr(Box::new(e)), span)
                        }
                        _ => lit(this, "?"),
                    }
                };
                let cat = |x: HExpr, y: HExpr| {
                    hx(
                        Ty::Str,
                        HKind::Binary(BinOp::Add, Box::new(x), Box::new(y)),
                        span,
                    )
                };
                let head = lit(
                    self,
                    if eq {
                        "assertion `left == right` failed\n  left: "
                    } else {
                        "assertion `left != right` failed\n  left: "
                    },
                );
                let mid = lit(self, "\n right: ");
                let (lt, rt) = (text(self, l), text(self, r));
                let msg = cat(cat(cat(head, lt), mid), rt);
                hx(
                    Ty::Unit,
                    HKind::Block(
                        vec![HStmt::Let(la, a), HStmt::Let(lb, b)],
                        Some(Box::new(unit_if(cond, panic(msg)))),
                    ),
                    span,
                )
            }
        }
    }

    fn arity_error(&mut self, name: &str, want: usize, got: usize, span: Span, def: Option<Span>) {
        let mut d = Diagnostic::error(
            "E0130",
            format!(
                "`{name}` takes {want} argument{} but {got} {} supplied",
                if want == 1 { "" } else { "s" },
                if got == 1 { "was" } else { "were" }
            ),
            span,
        );
        if let Some(s) = def {
            d = d.with_label(s, "defined here");
        }
        self.err(d);
    }

    fn call(
        &mut self,
        callee: &ast::Expr,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        match &callee.kind {
            ExprKind::Path(name) => {
                // a local holding a closure shadows a function of the same name
                if let Some(id) = self.lookup(name)
                    && matches!(self.locals[id as usize].ty, Ty::Fn(_))
                {
                    let f = hx(self.locals[id as usize].ty, HKind::Local(id), callee.span);
                    return self.call_value(f, args, span);
                }
                self.call_named(name, callee.span, args, expect, span)
            }
            ExprKind::Field(base, m) => self.method(base, m, args, expect, span),
            _ => {
                let f = self.expr(callee, None);
                if matches!(f.ty, Ty::Fn(_)) {
                    return self.call_value(f, args, span);
                }
                if f.ty != Ty::Error {
                    self.err(Diagnostic::error(
                        "E0112",
                        "only named functions, methods and closures can be called",
                        callee.span,
                    ));
                }
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    fn plain_args(&mut self, args: &[ast::Arg], tys: &[Ty]) -> Vec<HExpr> {
        args.iter()
            .enumerate()
            .map(|(i, a)| {
                if a.var {
                    self.err(Diagnostic::error(
                        "E0132",
                        "`var` can only be used for `var` parameters",
                        a.expr.span,
                    ));
                }
                let want = tys.get(i).copied();
                let h = self.expr(&a.expr, want);
                match want {
                    Some(t) => self.coerce(h, t, "argument"),
                    None => h,
                }
            })
            .collect()
    }

    fn call_named(
        &mut self,
        name: &str,
        name_span: Span,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        // `math::min(a, b)` and friends are generic over numbers: an `int` first argument picks the
        // int version (written in Gobo in the prelude), a float keeps the VM op
        if matches!(
            name,
            "math::min" | "math::max" | "math::abs" | "math::clamp" | "math::sign"
        ) && !args.is_empty()
        {
            let mark = self.diags.len();
            let probe = self.expr(&args[0].expr, None);
            self.diags.truncate(mark);
            if probe.ty == Ty::Int {
                let int_name = match name {
                    "math::min" => "math__imin",
                    "math::max" => "math__imax",
                    "math::abs" => "math__iabs",
                    "math::clamp" => "math__iclamp",
                    _ => "math__isign",
                };
                return self.call_named(int_name, name_span, args, expect, span);
            }
        }
        // `math::approach(..)`: the std functions written in Gobo live in the prelude as `math__approach`
        if let Some(rest) = name.strip_prefix("math::")
            && crate::stdlib::builtin(name) == Some(crate::stdlib::Std::Prelude)
            && self.fn_ids.contains_key(&format!("math__{rest}"))
        {
            return self.call_named(&format!("math__{rest}"), name_span, args, expect, span);
        }
        // `Enum::Variant(args)` (a function `Type::name` of the same spelling wins)
        if name.contains("::")
            && !self.fn_ids.contains_key(name)
            && let Some(h) = self.variant_call(name, name_span, args, span)
        {
            return h;
        }
        // user function
        if let Some(&fid) = self.fn_ids.get(name) {
            let (params, ret, def) = {
                let s = &self.fn_sigs[fid as usize];
                (s.params.clone(), s.ret, s.span)
            };
            if args.len() != params.len() {
                self.arity_error(name, params.len(), args.len(), span, Some(def));
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(ret, HKind::Error, span);
            }
            let mut hargs = Vec::new();
            for (a, (pty, pvar)) in args.iter().zip(&params) {
                if *pvar {
                    if !a.var {
                        self.err(
                            Diagnostic::error(
                                "E0131",
                                "this argument is passed to a `var` parameter and must be written `var x`",
                                a.expr.span,
                            )
                            .with_help("`var` at the call site shows that the callee can change the variable"),
                        );
                    }
                    match self.place(&a.expr) {
                        Some(p) => {
                            self.check_mutable(&p, a.expr.span, "pass as `var`");
                            if p.ty != *pty && p.ty != Ty::Error && *pty != Ty::Error {
                                self.mismatch(*pty, p.ty, a.expr.span, "argument");
                            }
                            let e = self.place_expr(&p, a.expr.span);
                            hargs.push(HArg {
                                expr: e,
                                writeback: Some(p),
                            });
                        }
                        None => hargs.push(HArg {
                            expr: hx(Ty::Error, HKind::Error, a.expr.span),
                            writeback: None,
                        }),
                    }
                } else {
                    if a.var {
                        self.err(Diagnostic::error(
                            "E0132",
                            "the parameter is not `var`: remove `var` here",
                            a.expr.span,
                        ));
                    }
                    let h = self.expr(&a.expr, Some(*pty));
                    let h = self.coerce(h, *pty, "argument");
                    hargs.push(HArg {
                        expr: h,
                        writeback: None,
                    });
                }
            }
            return hx(ret, HKind::Call(Callee::Fn(fid), hargs), span);
        }
        if let Some(decl) = self.generic_ref(name).cloned() {
            return self.call_generic(&decl, args, expect, span);
        }
        // host function
        if let Some(hid) = self.find_host(name) {
            let sig = self.host_sig(hid).clone();
            if args.len() != sig.params.len() {
                self.arity_error(name, sig.params.len(), args.len(), span, None);
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(sig.ret, HKind::Error, span);
            }
            let hs = self.plain_args(args, &sig.params);
            let hargs = hs
                .into_iter()
                .map(|expr| HArg {
                    expr,
                    writeback: None,
                })
                .collect();
            return hx(sig.ret, HKind::Call(Callee::Host(hid as u32), hargs), span);
        }
        if name == "Ok" || name == "Err" {
            return self.ok_err(name, args, expect, span);
        }
        if matches!(name, "assert" | "assert_eq" | "assert_ne" | "fail") {
            return self.assertion(name, args, span);
        }
        // `Some(x)`
        if name == "Some" {
            if args.len() != 1 {
                self.arity_error(name, 1, args.len(), span, None);
                return hx(Ty::Error, HKind::Error, span);
            }
            let inner_expect = expect.and_then(|t| self.tys().opt_inner(t));
            let h = self.expr(&args[0].expr, inner_expect);
            if matches!(h.ty, Ty::Error) {
                return hx(Ty::Error, HKind::Error, span);
            }
            if matches!(h.ty, Ty::Opt(_) | Ty::NoneLit | Ty::Unit | Ty::Never) {
                self.err(Diagnostic::error(
                    "E0128",
                    "`Some` cannot wrap an option, `none` or `()`",
                    span,
                ));
                return hx(Ty::Error, HKind::Error, span);
            }
            let t = self.tab.opt(h.ty);
            return hx(t, HKind::Some(Box::new(h)), span);
        }
        // the VM's string operations, for the prelude's `impl string`
        if let Some((tys, ret, f)) = str_builtin(name) {
            if args.len() != tys.len() {
                self.arity_error(name, tys.len(), args.len(), span, None);
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(ret, HKind::Error, span);
            }
            let hs = self.plain_args(args, tys);
            return hx(ret, HKind::StrOp(f, hs), span);
        }
        // intrinsics
        let (tys, ret, which): (&[Ty], Ty, Intrinsic) = match name {
            "Vec3::new" | "vec3__new" => (
                &[Ty::Float, Ty::Float, Ty::Float],
                Ty::Vec3,
                Intrinsic::Vec3New,
            ),
            "Vec3" => {
                // the positional constructor is `Vec3::new` (a function of the type, like `Timer::once`)
                let mut d = Diagnostic::error(
                    "E0113",
                    "`Vec3(x, y, z)` is now `Vec3::new(x, y, z)`",
                    name_span,
                )
                .with_help("or write the literal `Vec3 { x: 1.0, y: 2.0, z: 0.0 }`; `gobo migrate FILE` rewrites the file");
                d.fixes.push(gobo_syntax::Fix {
                    title: "Write `Vec3::new`".into(),
                    edits: vec![(name_span, "Vec3::new".into())],
                });
                self.err(d);
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(Ty::Vec3, HKind::Error, span);
            }
            "wait" => (&[Ty::Float], Ty::Unit, Intrinsic::Wait),
            "wait_frames" => (&[Ty::Int], Ty::Unit, Intrinsic::WaitFrames),
            "yield_frame" => (&[], Ty::Unit, Intrinsic::YieldFrame),
            "next_frame" => (&[], Ty::Float, Intrinsic::YieldFrame),
            _ => {
                if let Some(v) = self.host_bare.get(name)
                    && v.len() > 1
                {
                    let opts: Vec<String> = v
                        .iter()
                        .map(|i| format!("`{}`", self.host_sig(*i).name))
                        .collect();
                    self.err(
                        Diagnostic::error(
                            "E0211",
                            format!("`{name}` is ambiguous: it is a function of more than one host module"),
                            name_span,
                        )
                        .with_help(format!(
                            "write it qualified ({}) or import one with `use`",
                            opts.join(" or ")
                        )),
                    );
                    for a in args {
                        self.expr(&a.expr, None);
                    }
                    return hx(Ty::Error, HKind::Error, span);
                }
                let cands: Vec<String> = self
                    .fn_ids
                    .keys()
                    .cloned()
                    .chain(self.host.iter().map(|h| h.name.clone()))
                    .chain(
                        self.host_extra
                            .iter()
                            .map(|h| h.name.rsplit("::").next().unwrap_or(&h.name).to_string()),
                    )
                    .chain(
                        [
                            "Vec3::new",
                            "wait",
                            "wait_frames",
                            "yield_frame",
                            "next_frame",
                        ]
                        .map(String::from),
                    )
                    .collect();
                let mut d = Diagnostic::error(
                    "E0113",
                    format!("cannot find function `{name}` in this scope"),
                    name_span,
                );
                if let Some(to) = crate::stdlib::moved(name) {
                    d = d.with_help(format!(
                        "`{name}` moved to the `math` module: write `{to}` after `use math`"
                    ));
                }
                if let Some(s) = suggest(name, cands.iter().map(String::as_str))
                    && crate::stdlib::moved(name).is_none()
                {
                    d = d.with_help(format!("a function with a similar name exists: `{s}`"));
                    d = d.with_rename_fix(&s);
                }
                self.err(d);
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(Ty::Error, HKind::Error, span);
            }
        };
        if args.len() != tys.len() {
            self.arity_error(name, tys.len(), args.len(), span, None);
            for a in args {
                self.expr(&a.expr, None);
            }
            return hx(ret, HKind::Error, span);
        }
        let hs = self.plain_args(args, tys);
        let hargs = hs
            .into_iter()
            .map(|expr| HArg {
                expr,
                writeback: None,
            })
            .collect();
        hx(ret, HKind::Call(Callee::Intrinsic(which), hargs), span)
    }

    /// `insert_res(x)`, `send(x)`, `insert(e, x)` and `trigger(e, x)` of a value of the wrong type
    /// reach the checker as `x.$insert_res()` (see the ECS pass): say what the call wanted.
    fn command_value_error(&mut self, b: &HExpr, m: &ast::Ident) -> Option<Diagnostic> {
        let (call, role, how) = match m.name.as_str() {
            "$insert_res" => (
                "insert_res",
                "resource",
                "declare it with `resource Name { .. }`",
            ),
            "$send" => ("send", "message", "declare it with `message Name { .. }`"),
            "$insert" => (
                "insert",
                "component",
                "declare it with `component`, or have the host declare it with `@component`",
            ),
            "$trigger" => ("trigger", "event", "declare it with `event Name { .. }`"),
            _ => return None,
        };
        let n = self.ty_name(b.ty);
        Some(
            Diagnostic::error(
                "E0222",
                format!("`{call}` takes a value of a `{role}` type, not `{n}`"),
                m.span,
            )
            .with_help(how.to_string()),
        )
    }

    fn method(
        &mut self,
        base: &ast::Expr,
        m: &ast::Ident,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        if iter::in_vocab(&m.name) {
            if let Some(h) = self.iter_method(base, m, args, expect, span) {
                return h;
            }
        } else if let Some(c) = self.chain_of(base) {
            // not a method of an iterator (the chain is not evaluated: nothing is left of it)
            let t = self.tab.iter(c.elem);
            let n = self.ty_name(t);
            if self.tracing
                && let Some(tr) = &mut self.trace
            {
                tr.exprs.push((base.span, t)); // so completion and hover see `Iter<T>`
            }
            self.err(
                Diagnostic::error("E0114", format!("no method `{}` on type `{n}`", m.name), m.span)
                    .with_help("an iterator has `map`, `filter`, `take`, `sum`, `count`, `find`, ..; `collect()` makes it a list"),
            );
            return hx(Ty::Error, HKind::Error, span);
        }
        let b = self.expr(base, None);
        // `e.despawn()` and `e.is_alive()`: the host's `entity` functions as methods of an Entity
        if b.ty == Ty::Entity
            && args.is_empty()
            && matches!(m.name.as_str(), "despawn" | "is_alive")
            && self.find_host(&format!("entity::{}", m.name)).is_some()
        {
            let arg = ast::Arg {
                var: false,
                expr: base.clone(),
            };
            return self.call_named(
                &format!("entity::{}", m.name),
                m.span,
                std::slice::from_ref(&arg),
                None,
                span,
            );
        }
        // `e.insert(c)` and `e.trigger(ev)`: the value's `$insert(e)` / `$trigger(e)` (the ECS pass
        // generated them for every component and event)
        if b.ty == Ty::Entity && args.len() == 1 && matches!(m.name.as_str(), "insert" | "trigger")
        {
            let call = ast::Expr {
                kind: ast::ExprKind::Call {
                    callee: Box::new(ast::Expr {
                        kind: ast::ExprKind::Field(
                            Box::new(args[0].expr.clone()),
                            ast::Ident {
                                name: format!("${}", m.name),
                                span: m.span,
                            },
                        ),
                        span,
                    }),
                    args: vec![ast::Arg {
                        var: false,
                        expr: base.clone(),
                    }],
                },
                span,
            };
            return self.expr(&call, expect);
        }
        if let Ty::Enum(en) = b.ty
            && self.tab.enums[en as usize].result.is_some()
        {
            return self.result_method(b, m, args, span);
        }
        if let Some(h) = self.list_mutator(&b, base, m, args, span) {
            return h;
        }
        if let Some(h) = self.coll_method(&b, base, m, args, span) {
            return h;
        }
        let name = m.name.as_str();
        let known = matches!(
            (b.ty, name),
            (Ty::List(_), "len" | "push")
                | (Ty::Str, "len")
                | (Ty::Opt(_), "is_some" | "is_none" | "unwrap")
                | (Ty::Vec3, "length" | "dot")
        );
        if b.ty == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        if !known && let Some(h) = self.user_method(&b, base, m, args, expect, span) {
            return h;
        }
        // `s.callback(x)` where `callback` is a field holding a closure
        if !known
            && let Ty::Struct(sid) = b.ty
            && self.structs[sid as usize]
                .fields
                .iter()
                .any(|f| f.name == m.name && matches!(f.ty, Ty::Fn(_)))
        {
            let f = self.field(b, m, span);
            return self.call_value(f, args, span);
        }
        if !known && let Some(d) = self.command_value_error(&b, m) {
            self.err(d);
            return hx(Ty::Error, HKind::Error, span);
        }
        if !known {
            let n = self.ty_name(b.ty);
            let mut d = Diagnostic::error(
                "E0114",
                format!("no method `{}` on type `{n}`", m.name),
                m.span,
            );
            if matches!(b.ty, Ty::Float | Ty::Int) && matches!(name, "sqrt" | "abs" | "min" | "max")
            {
                d = d.with_help(format!(
                    "numbers have no methods for this: write `math::{name}(x, ..)` after `use math`"
                ));
            }
            self.err(d);
            return hx(Ty::Error, HKind::Error, span);
        }
        let want = match name {
            "len" | "length" | "is_some" | "is_none" | "unwrap" => 0,
            _ => 1,
        };
        if args.len() != want {
            self.arity_error(&m.name, want, args.len(), span, None);
            return hx(Ty::Error, HKind::Error, span);
        }
        let arg = |expr: HExpr| HArg {
            expr,
            writeback: None,
        };
        match (b.ty, name) {
            (Ty::List(_), "len") => hx(Ty::Int, HKind::ListLen(Box::new(b)), span),
            (Ty::Str, "len") => hx(Ty::Int, HKind::StrLen(Box::new(b)), span),
            (Ty::Opt(_), "is_some") => hx(Ty::Bool, HKind::IsSome(Box::new(b)), span),
            (Ty::Opt(_), "is_none") => {
                let s = hx(Ty::Bool, HKind::IsSome(Box::new(b)), span);
                hx(Ty::Bool, HKind::Unary(UnOp::Not, Box::new(s)), span)
            }
            (Ty::Opt(k), "unwrap") => {
                let inner = self.tab.inner(k);
                hx(inner, HKind::Unwrap(Box::new(b)), span)
            }
            (Ty::List(k), "push") => {
                let el = self.tab.elem(k);
                let Some(p) = self.place(base) else {
                    return hx(Ty::Error, HKind::Error, span);
                };
                self.check_mutable(&p, base.span, "call `push` on");
                let v = self.expr(&args[0].expr, Some(el));
                let v = self.coerce(v, el, "pushed value");
                hx(Ty::Unit, HKind::ListPush(p, Box::new(v)), span)
            }
            (Ty::Vec3, "length") => hx(
                Ty::Float,
                HKind::Call(Callee::Intrinsic(Intrinsic::Length), vec![arg(b)]),
                span,
            ),
            (Ty::Vec3, "dot") => {
                let o = self.expr(&args[0].expr, Some(Ty::Vec3));
                let o = self.coerce(o, Ty::Vec3, "argument");
                hx(
                    Ty::Float,
                    HKind::Call(Callee::Intrinsic(Intrinsic::Dot), vec![arg(b), arg(o)]),
                    span,
                )
            }
            _ => unreachable!("checked above"),
        }
    }
}
