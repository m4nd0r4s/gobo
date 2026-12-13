//! The check that keeps going: what the language server and the type table of a half-written file
//! use. [`crate::check_source_with`] stops at the first failing stage and hands back only
//! diagnostics; [`analyze`] runs **every** stage on whatever the parser recovered (the AST has
//! `Error` nodes that the checker stays quiet about), collects the diagnostics of all of them in
//! source order, and returns the partial HIR and the type [`Trace`] with them. Nothing here
//! compiles or runs code.
use crate::check::{self, CheckOpts, Trace};
use crate::hir::Hir;
use crate::schema::TypeTable;
use crate::ty::HostSig;
use crate::{coro, ecs, sugar};
use gobo_syntax::{Diagnostic, Parsed, Severity};

pub struct Analysis {
    /// Every diagnostic of the file (lexer, parser, lowering, ECS, checker, `may_yield`), in
    /// source order without repeats.
    pub diagnostics: Vec<Diagnostic>,
    /// The checked program; partial when `diagnostics` has errors.
    pub hir: Hir,
    /// The type of every expression and local of the user's code.
    pub trace: Trace,
}

impl Analysis {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }
    /// The name of a type of the trace, as the language shows it (`float`, `[Vec3]`, `Mood`).
    pub fn ty_name(&self, t: crate::ty::Ty) -> String {
        crate::ty::Types {
            structs: &self.hir.structs,
            tab: &self.hir.tab,
        }
        .name(t)
    }
}

/// Parse results of a `.goboi` interface are shared by every file of the project: parse once with
/// [`gobo_syntax::parse_interface`] and pass it here.
pub fn analyze(
    parsed: &Parsed,
    interface: Option<&Parsed>,
    host: &[HostSig],
    bodies: bool,
) -> Analysis {
    analyze_with_assets(parsed, interface, host, bodies, None)
}

/// As [`analyze`], with the host's asset provider for `use asset`. The dependencies of the
/// script are in `hir.asset_deps`.
pub fn analyze_with_assets(
    parsed: &Parsed,
    interface: Option<&Parsed>,
    host: &[HostSig],
    bodies: bool,
    assets: Option<&dyn crate::assets::AssetSchemaProvider>,
) -> Analysis {
    let mut diags = parsed.diagnostics.clone();
    diags.extend(crate::stdgate::check(parsed, &Default::default()));
    // the old spellings `gobo migrate` rewrites (the same E0261 the command line reports)
    if !parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == gobo_syntax::Severity::Error)
    {
        diags.extend(crate::hostgate::legacy_diagnostics(
            parsed,
            parsed.tree.source(),
        ));
    }
    analyze_user(
        &parsed.module,
        diags,
        parsed.tree.source(),
        interface,
        host,
        bodies,
        assets,
    )
}

/// The analysis of a linked project (see [`crate::link_parsed`]): every file's diagnostics, with
/// spans in the project's source map (the first file's are its own). The "declared in `bullets`:
/// add `use bullets::Bullet`" hints are attached.
pub fn analyze_project(
    lp: &crate::LinkedProject,
    interface: Option<&Parsed>,
    host: &[HostSig],
    bodies: bool,
    assets: Option<&dyn crate::assets::AssetSchemaProvider>,
) -> Analysis {
    let mut a = analyze_user(
        &lp.module,
        lp.diagnostics.clone(),
        lp.map.text(),
        interface,
        host,
        bodies,
        assets,
    );
    crate::project::attach_hints(&mut a.diagnostics, &lp.hints);
    a
}

fn analyze_user(
    user_module: &gobo_syntax::ast::Module,
    mut diags: Vec<Diagnostic>,
    src: &str,
    interface: Option<&Parsed>,
    host: &[HostSig],
    bodies: bool,
    assets: Option<&dyn crate::assets::AssetSchemaProvider>,
) -> Analysis {
    let (mut module, prelude_items) = crate::with_prelude(user_module);
    let mut iface = crate::builtin_interface_items();
    if let Some(ip) = interface {
        iface.extend(ip.module.items.iter().cloned());
    }
    let mut interface_items = iface.len();
    let user: Vec<_> = module.items.split_off(prelude_items);
    module.items.extend(iface);
    module.items.extend(user);
    let ex = crate::assets::expand(&mut module, src.len() as u32, assets);
    diags.extend(ex.diags.iter().cloned());
    let gen_from = ex.generated_end().max(src.len() as u32) + 1;
    diags.extend(sugar::apply(&mut module, prelude_items, gen_from));
    let ds = crate::lowering::default_lowering().lower(module, prelude_items);
    diags.extend(ds.diags);
    let mut module = ds.module;
    let at = module.items.len() - ds.host_items;
    let host_items: Vec<_> = module.items.split_off(at);
    let iface_end = prelude_items + interface_items;
    let tail: Vec<_> = module.items.split_off(iface_end);
    module.items.extend(host_items);
    module.items.extend(tail);
    interface_items += ds.host_items;
    let checked = check::check_traced(
        &module,
        host,
        CheckOpts {
            prelude_items,
            interface_items,
            bodies,
        },
        src,
    );
    let clean = checked.diags.is_empty();
    diags.extend(checked.diags);
    let mut hir = checked.hir;
    if bodies {
        if clean {
            diags.extend(crate::lowering::default_lowering().validate(&hir, ds.info.as_ref()));
        }
        diags.extend(coro::analyze(&mut hir, ds.info.as_ref()));
    }
    hir.ecs = ecs::EcsInfo::from_host(ds.info.as_ref());
    hir.asset_deps = ex.deps.clone();
    ex.adjust(&mut diags);
    diags.sort_by_key(|d| (d.span.start, d.span.end));
    diags.dedup_by(|a, b| a.code == b.code && a.span == b.span && a.message == b.message);
    Analysis {
        diagnostics: diags,
        hir,
        trace: checked.trace,
    }
}

/// A type table that tolerates errors: the declarations that checked are in it, and the
/// diagnostics say what is wrong with the others. The editor shows the table of the *current*
/// text while a file has syntax errors; the strict [`crate::schema::type_table`] stays for
/// loading.
pub struct TolerantTable {
    pub table: TypeTable,
    pub diagnostics: Vec<Diagnostic>,
}

pub fn type_table_tolerant(
    module: &str,
    parsed: &Parsed,
    interface: Option<&Parsed>,
    host: &[HostSig],
) -> TolerantTable {
    let a = analyze(parsed, interface, host, false);
    let mut table = TypeTable::from_hir(module, &a.hir);
    // a declaration that has an error inside it is not offered to the editor
    let broken: Vec<&str> = a
        .hir
        .decls
        .iter()
        .filter(|d| {
            a.diagnostics.iter().any(|e| {
                e.severity == Severity::Error
                    && e.span.start >= d.span.start
                    && e.span.start < d.span.end
            })
        })
        .map(|d| d.name.as_str())
        .collect();
    table.types.retain(|t| !broken.contains(&t.name.as_str()));
    TolerantTable {
        table,
        diagnostics: a.diagnostics,
    }
}
