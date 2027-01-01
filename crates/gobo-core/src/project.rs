//! Multi-file projects: **file = module**, with `use`.
//!
//! A project is a set of `.gobo` files under a script root. Each file is a module named by its path
//! relative to the root (`enemies/formation.gobo` is `enemies::formation`). The linker here turns
//! the parsed files into the one flat list of items the checker, the ECS pass and the compiler
//! already understand:
//!
//! * every top-level item `N` of module `m` is renamed `m::N` (the **stable name** of a component,
//!   resource, event or behaviour, what scenes and registries use); a lone script (module `""`)
//!   keeps bare names, and a name the prelude or the host interface owns is left alone, so the
//!   old "defined twice" errors still fire;
//! * names are resolved in the scope of the file that wrote them: its own items, `use`
//!   imports, `use m::*` globs, then (unchanged) the prelude, the host interface and the builtins;
//!   a local variable or a type parameter shadows all of them;
//! * `use bullets::Bullet`, `use bullets::{A, B}`, `use bullets::*` and `use enemies::formation`
//!   (a module alias) import from other files; `bullets::Bullet` works without a `use`;
//! * spans move into the concatenated text of a [`gobo_syntax::SourceMap`], so diagnostics, traces
//!   and debug info carry the file.
//!
//! All items are importable (there is no `pub`), and the files may import each other in cycles:
//! every module is resolved against the item tables of all of them before any body is looked at.
use gobo_syntax::ast::*;
use gobo_syntax::{Diagnostic, Fix, Span};
use std::collections::{BTreeMap, HashMap, HashSet};

/// One file of a project, before parsing.
#[derive(Clone, Debug)]
pub struct ProjectSource {
    /// The path, for messages (`scripts/bullets.gobo`).
    pub path: String,
    /// The module the file defines (`bullets`, `enemies::formation`; `""` for a lone script).
    pub module: String,
    pub text: String,
}

impl ProjectSource {
    pub fn single(path: &str, text: &str) -> ProjectSource {
        ProjectSource {
            path: path.to_string(),
            module: String::new(),
            text: text.to_string(),
        }
    }
}

/// The module a file defines: its path under `root`, without `.gobo`, joined by `::`.
pub fn module_name(root: &std::path::Path, file: &std::path::Path) -> Result<String, String> {
    let rel = file.strip_prefix(root).unwrap_or(file);
    let mut parts = Vec::new();
    for c in rel.components() {
        let s = c.as_os_str().to_string_lossy();
        let s = s.strip_suffix(".gobo").unwrap_or(&s).to_string();
        if !is_ident(&s) {
            return Err(format!(
                "`{}` cannot be a module name (a module name is an identifier: letters, digits and `_`, not starting with a digit)",
                rel.display()
            ));
        }
        parts.push(s);
    }
    Ok(parts.join("::"))
}

fn is_ident(s: &str) -> bool {
    let mut cs = s.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && cs.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The marker file of a script root: a directory with a `gobo.toml` (it may be empty) is a project,
/// and the `.gobo` files below it are its modules.
pub const MARKER: &str = "gobo.toml";

/// The script root a file belongs to: the nearest ancestor directory that has a [`MARKER`].
pub fn find_root(file: &std::path::Path) -> Option<std::path::PathBuf> {
    let abs = std::fs::canonicalize(file).ok()?;
    let mut dir = abs.parent()?;
    for _ in 0..24 {
        if dir.join(MARKER).is_file() {
            return Some(dir.to_path_buf());
        }
        dir = dir.parent()?;
    }
    None
}

/// What a command line path names: a directory is a project; a file inside a marked script root
/// is that project; any other file is a lone script. The paths are those of the user (relative to
/// where they are, when they are under it).
pub fn open(path: &std::path::Path) -> Result<Vec<ProjectSource>, String> {
    if !path.is_dir() && find_root(path).is_none() {
        return discover(path);
    }
    let mut srcs = open_absolute(path)?;
    // keep the paths relative to where the user is, like a lone file's
    if let Ok(cwd) = std::env::current_dir() {
        for s in &mut srcs {
            if let Ok(rel) = std::path::Path::new(&s.path).strip_prefix(&cwd) {
                s.path = rel.to_string_lossy().into_owned();
            }
        }
    }
    Ok(srcs)
}

/// As [`open`], with absolute paths (an editor's debugger needs them).
pub fn open_absolute(path: &std::path::Path) -> Result<Vec<ProjectSource>, String> {
    let canon =
        std::fs::canonicalize(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if canon.is_dir() {
        return discover(&canon);
    }
    if let Some(root) = find_root(&canon) {
        let srcs = discover(&root)?;
        if srcs
            .iter()
            .any(|s| std::fs::canonicalize(&s.path).is_ok_and(|p| p == canon))
        {
            return Ok(srcs);
        }
    }
    discover(&canon)
}

/// The `.gobo` files under a script root (or one file), sorted by path, as sources. A single file
/// is a lone script (module `""`); a directory gives every file its module name.
pub fn discover(root: &std::path::Path) -> Result<Vec<ProjectSource>, String> {
    if root.is_file() {
        let text = std::fs::read_to_string(root)
            .map_err(|e| format!("cannot read {}: {e}", root.display()))?;
        return Ok(vec![ProjectSource::single(&root.to_string_lossy(), &text)]);
    }
    let mut paths = Vec::new();
    walk(root, 0, &mut paths).map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        let module = module_name(root, &p)?;
        let text =
            std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        out.push(ProjectSource {
            path: p.to_string_lossy().into_owned(),
            module,
            text,
        });
    }
    Ok(out)
}

fn walk(
    dir: &std::path::Path,
    depth: u32,
    out: &mut Vec<std::path::PathBuf>,
) -> std::io::Result<()> {
    if depth > 12 {
        return Ok(());
    }
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        if p.is_dir() {
            walk(&p, depth + 1, out)?;
        } else if p.extension().is_some_and(|x| x == "gobo") {
            out.push(p);
        }
    }
    Ok(())
}

/// A name used in a file that is not in scope there but is declared in another file: the checker's
/// "cannot find" error gets the hint "declared in `bullets`: add `use bullets::Bullet`".
#[derive(Clone, Debug)]
pub struct Hint {
    pub span: Span,
    pub name: String,
    pub modules: Vec<String>,
    /// Where the `use` line goes (the end of the file's last `use`, or its start).
    pub insert_at: u32,
    pub has_uses: bool,
}

/// One module's input to [`link`].
pub struct FileInput<'a> {
    pub module: &'a str,
    pub ast: &'a Module,
    /// Offset of the file in the source map.
    pub base: u32,
}

/// The result of linking.
pub struct Linked {
    pub module: Module,
    pub diags: Vec<Diagnostic>,
    pub hints: Vec<Hint>,
    /// `module -> item names`, for completion and the editor.
    pub items: BTreeMap<String, Vec<String>>,
}

/// The name an item of `module` has in the flat program.
pub fn qualify(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_string()
    } else {
        format!("{module}::{name}")
    }
}

fn item_name(it: &Item) -> Option<&Ident> {
    match it {
        Item::Fn(f) | Item::System(f) => Some(&f.name),
        Item::Struct(s) => Some(&s.name),
        Item::Enum(e) => Some(&e.name),
        Item::Trait(t) => Some(&t.name),
        Item::Behaviour(b) => Some(&b.name),
        Item::Ecs(e) => Some(&e.decl.name),
        _ => None,
    }
}

/// The names the prelude and the host own, which a project item cannot take.
pub fn reserved_names(prelude: &Module, interface: &[Item]) -> HashSet<String> {
    let mut s = HashSet::new();
    for it in &prelude.items {
        if let Some(n) = item_name(it) {
            s.insert(n.name.clone());
        }
    }
    for it in interface {
        // host functions are reached by module or by `use`; types are global
        if !matches!(it, Item::Fn(_))
            && let Some(n) = item_name(it)
        {
            s.insert(n.name.clone());
        }
    }
    s
}

struct Import {
    target: String,
    span: Span,
}

struct Scope {
    module: String,
    own: HashSet<String>,
    imports: HashMap<String, Import>,
    globs: Vec<String>,
    aliases: HashMap<String, String>,
    /// End of the last `use` of the file (global offset), if any.
    uses_end: Option<u32>,
}

struct Linker<'a> {
    modules: BTreeMap<String, HashSet<String>>,
    reserved: &'a HashSet<String>,
    diags: Vec<Diagnostic>,
    hints: Vec<Hint>,
}

/// Link the parsed files into one module of mangled items (spans moved to the source map).
pub fn link(files: &[FileInput<'_>], reserved: &HashSet<String>) -> Linked {
    let mut lk = Linker {
        modules: BTreeMap::new(),
        reserved,
        diags: Vec::new(),
        hints: Vec::new(),
    };
    for f in files {
        let set = lk.modules.entry(f.module.to_string()).or_default();
        for it in &f.ast.items {
            if let Some(n) = item_name(it) {
                set.insert(n.name.clone());
            }
        }
    }
    let mut out = Module::default();
    for f in files {
        let mut m = f.ast.clone();
        let (scope, script_uses) = lk.scope_of(f, &m);
        let mut w = Walk {
            lk: &mut lk,
            scope: &scope,
            base: f.base,
            locals: Vec::new(),
            tparams: Vec::new(),
        };
        let items = std::mem::take(&mut m.items);
        for (ix, mut it) in items.into_iter().enumerate() {
            if script_uses.contains(&ix) {
                continue;
            }
            w.item(&mut it);
            out.items.push(it);
        }
    }
    let items = lk
        .modules
        .iter()
        .map(|(m, s)| {
            let mut v: Vec<String> = s.iter().cloned().collect();
            v.sort();
            (m.clone(), v)
        })
        .collect();
    Linked {
        module: out,
        diags: lk.diags,
        hints: lk.hints,
        items,
    }
}

impl Linker<'_> {
    fn target(&self, module: &str, name: &str) -> String {
        if module.is_empty() || self.reserved.contains(name) {
            name.to_string()
        } else {
            qualify(module, name)
        }
    }

    fn is_module(&self, path: &str) -> bool {
        !path.is_empty() && self.modules.contains_key(path)
    }

    /// The scope of a file, and which of its items are imports of project modules (those are
    /// consumed here and do not reach the checker; a `use` of a host module stays).
    fn scope_of(&mut self, f: &FileInput<'_>, m: &Module) -> (Scope, HashSet<usize>) {
        let mut sc = Scope {
            module: f.module.to_string(),
            own: self.modules.get(f.module).cloned().unwrap_or_default(),
            imports: HashMap::new(),
            globs: Vec::new(),
            aliases: HashMap::new(),
            uses_end: None,
        };
        let mut consumed = HashSet::new();
        let shift = |s: Span| Span::new(s.start + f.base, s.end + f.base);
        for (ix, it) in m.items.iter().enumerate() {
            let Item::Use(u) = it else { continue };
            sc.uses_end = Some(sc.uses_end.unwrap_or(0).max(u.span.end + f.base));
            let joined = u
                .path
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join("::");
            if u.glob {
                if self.is_module(&joined) {
                    consumed.insert(ix);
                    if !sc.globs.contains(&joined) {
                        sc.globs.push(joined);
                    }
                }
                continue;
            }
            if !self.is_module(&joined) {
                // `use enemies::formation`: a module alias (the path is the parent module)
                for (i, n) in u.names.iter().enumerate() {
                    let full = qualify(&joined, &n.name);
                    if self.is_module(&full) {
                        let local = local_name(u, i);
                        sc.aliases.insert(local.name.clone(), full);
                        consumed.insert(ix);
                    }
                }
                // anything else is a host module's `use`
                continue;
            }
            consumed.insert(ix);
            for (i, orig) in u.names.iter().enumerate() {
                let local = local_name(u, i);
                let declared = self.modules[&joined].contains(&orig.name);
                let full = qualify(&joined, &orig.name);
                if !declared {
                    if self.is_module(&full) {
                        sc.aliases.insert(local.name.clone(), full);
                        continue;
                    }
                    let n = orig;
                    let mut d = Diagnostic::error(
                        "E0251",
                        format!("module `{joined}` has no item `{}`", n.name),
                        shift(n.span),
                    );
                    if let Some(s) = crate::check::suggest_name(
                        &n.name,
                        self.modules[&joined].iter().map(String::as_str),
                    ) {
                        d = d.with_help(format!("an item with a similar name exists: `{s}`"));
                        d = d.with_rename_fix(&s);
                    }
                    self.diags.push(d);
                    continue;
                }
                let target = self.target(&joined, &orig.name);
                let n = local;
                if sc.own.contains(&n.name) {
                    let own_span = m
                        .items
                        .iter()
                        .filter_map(item_name)
                        .find(|i| i.name == n.name)
                        .map_or(n.span, |i| i.span);
                    self.diags.push(
                        Diagnostic::error(
                            "E0252",
                            format!(
                                "`{}` is imported from `{joined}` but this file also declares it",
                                n.name
                            ),
                            shift(n.span),
                        )
                        .with_label(shift(own_span), "declared here")
                        .with_help(
                            "remove the import, or refer to the other one as `module::Name`",
                        ),
                    );
                    continue;
                }
                if let Some(prev) = sc.imports.get(&n.name) {
                    if prev.target != target {
                        self.diags.push(
                            Diagnostic::error(
                                "E0253",
                                format!(
                                    "`{}` is imported twice, from `{}` and from `{joined}`",
                                    n.name,
                                    prev.target.rsplit_once("::").map_or("", |p| p.0)
                                ),
                                shift(n.span),
                            )
                            .with_label(shift(prev.span), "first imported here"),
                        );
                    }
                    continue;
                }
                sc.imports.insert(
                    n.name.clone(),
                    Import {
                        target,
                        span: shift(n.span),
                    },
                );
            }
        }
        (sc, consumed)
    }
}

struct Walk<'a, 'b> {
    lk: &'a mut Linker<'b>,
    scope: &'a Scope,
    base: u32,
    locals: Vec<HashSet<String>>,
    tparams: Vec<String>,
}

impl Walk<'_, '_> {
    fn sp(&self, s: &mut Span) {
        s.start += self.base;
        s.end += self.base;
    }
    fn id(&self, i: &mut Ident) {
        self.sp(&mut i.span);
    }

    // ---- scopes -----------------------------------------------------------------------------

    fn bound(&self, n: &str) -> bool {
        self.locals.iter().rev().any(|s| s.contains(n))
    }
    fn push(&mut self) {
        self.locals.push(HashSet::new());
    }
    fn pop(&mut self) {
        self.locals.pop();
    }
    fn bind(&mut self, n: &str) {
        if let Some(s) = self.locals.last_mut() {
            s.insert(n.to_string());
        }
    }

    /// The program-wide name of a bare name in this file's scope. `span` is local to the file.
    fn bare(&mut self, name: &str, span: Span, hint: bool) -> Option<String> {
        let sc = self.scope;
        if sc.own.contains(name) {
            return Some(self.lk.target(&sc.module, name));
        }
        if let Some(i) = sc.imports.get(name) {
            return Some(i.target.clone());
        }
        let found: Vec<&String> = sc
            .globs
            .iter()
            .filter(|m| self.lk.modules.get(*m).is_some_and(|s| s.contains(name)))
            .collect();
        if found.len() > 1 {
            let mut gs = span;
            self.sp(&mut gs);
            self.lk.diags.push(
                Diagnostic::error(
                    "E0254",
                    format!(
                        "`{name}` is ambiguous: it is in {}",
                        found
                            .iter()
                            .map(|m| format!("`{m}`"))
                            .collect::<Vec<_>>()
                            .join(" and ")
                    ),
                    gs,
                )
                .with_help(format!(
                    "import one of them by name: `use {}::{name}`",
                    found[0]
                )),
            );
        }
        if let Some(m) = found.first() {
            return Some(self.lk.target(m, name));
        }
        if hint && !self.lk.reserved.contains(name) {
            let mods: Vec<String> = self
                .lk
                .modules
                .iter()
                .filter(|(m, s)| **m != sc.module && !m.is_empty() && s.contains(name))
                .map(|(m, _)| m.clone())
                .collect();
            if !mods.is_empty() {
                let mut gs = span;
                self.sp(&mut gs);
                self.lk.hints.push(Hint {
                    span: gs,
                    name: name.to_string(),
                    modules: mods,
                    insert_at: sc.uses_end.unwrap_or(self.base),
                    has_uses: sc.uses_end.is_some(),
                });
            }
        }
        None
    }

    /// Resolve a (possibly qualified) path as written in this file. `value`: an expression, where
    /// a local variable shadows an item; otherwise a type, where a type parameter does.
    fn path(&mut self, p: &str, span: Span, value: bool) -> Option<String> {
        let (head, rest) = match p.split_once("::") {
            Some((h, r)) => (h, Some(r)),
            None => (p, None),
        };
        if value && self.bound(head) {
            return None;
        }
        if self.tparams.iter().any(|t| t == head) {
            return None;
        }
        let Some(rest) = rest else {
            return self.bare(p, span, true);
        };
        if let Some(m) = self.scope.aliases.get(head) {
            return Some(format!("{m}::{rest}"));
        }
        // an item of this scope (`Kind::Fast`, `Bullet::new`); a module of the project is left as is
        let sc = self.scope;
        if sc.own.contains(head) || sc.imports.contains_key(head) || self.glob_has(head) {
            let t = self.bare(head, span, false)?;
            return Some(format!("{t}::{rest}"));
        }
        None
    }

    fn glob_has(&self, name: &str) -> bool {
        self.scope
            .globs
            .iter()
            .any(|m| self.lk.modules.get(m).is_some_and(|s| s.contains(name)))
    }

    fn rename(&mut self, n: &mut Ident, value: bool) {
        let local = n.span;
        self.id(n);
        if let Some(r) = self.path(&n.name.clone(), local, value) {
            n.name = r;
        }
    }

    fn name_of_item(&self, n: &mut Ident) {
        self.id(n);
        n.name = self.lk.target(&self.scope.module, &n.name);
    }

    // ---- items --------------------------------------------------------------------------------

    fn item(&mut self, it: &mut Item) {
        match it {
            Item::Fn(f) | Item::System(f) => {
                self.name_of_item(&mut f.name);
                self.fn_decl(f);
            }
            Item::Struct(s) => {
                self.name_of_item(&mut s.name);
                self.struct_body(s);
            }
            Item::Ecs(e) => {
                self.name_of_item(&mut e.decl.name);
                self.struct_body(&mut e.decl);
            }
            Item::Enum(e) => {
                self.name_of_item(&mut e.name);
                self.sp(&mut e.span);
                self.attrs(&mut e.attrs);
                for v in &mut e.variants {
                    self.id(&mut v.name);
                    self.sp(&mut v.span);
                    self.attrs(&mut v.attrs);
                    for (n, t) in &mut v.fields {
                        self.id(n);
                        self.ty(t);
                    }
                }
            }
            Item::Trait(t) => {
                self.name_of_item(&mut t.name);
                self.sp(&mut t.span);
                for m in &mut t.methods {
                    self.fn_decl(m);
                }
            }
            Item::Impl(i) => {
                self.sp(&mut i.span);
                if let Some(tn) = &mut i.trait_name {
                    self.rename(tn, false);
                }
                self.ty(&mut i.ty);
                for m in &mut i.methods {
                    self.fn_decl(m);
                }
            }
            Item::Use(u) => {
                self.sp(&mut u.span);
                for p in &mut u.path {
                    self.id(p);
                }
                for n in &mut u.names {
                    self.id(n);
                }
                for n in u.renames.iter_mut().flatten() {
                    self.id(n);
                }
            }
            Item::UseAsset(u) => {
                self.sp(&mut u.span);
                self.sp(&mut u.path_span);
                self.id(&mut u.alias);
            }
            Item::Test(t) => {
                self.sp(&mut t.span);
                if !self.scope.module.is_empty() {
                    t.name = format!("{}::{}", self.scope.module, t.name);
                }
                self.block(&mut t.body);
            }
            Item::Validate(v) => {
                self.sp(&mut v.span);
                self.rename(&mut v.target, false);
                self.id(&mut v.param);
                if let Some(r) = &mut v.ret {
                    self.ty(r);
                }
                self.push();
                self.bind(&v.param.name.clone());
                self.block(&mut v.body);
                self.pop();
            }
            Item::Behaviour(b) => {
                self.name_of_item(&mut b.name);
                self.sp(&mut b.span);
                self.attrs(&mut b.attrs);
                for r in &mut b.requires {
                    self.rename(r, false);
                }
                for f in &mut b.fields {
                    self.field(f);
                }
                // the fields and helper methods are reached by their bare names inside
                let mut names: Vec<String> = b.fields.iter().map(|f| f.name.name.clone()).collect();
                names.extend(b.fns.iter().map(|f| f.name.name.clone()));
                self.push();
                for n in &names {
                    self.bind(n);
                }
                for h in &mut b.hooks {
                    self.id(&mut h.name);
                    self.sp(&mut h.span);
                    self.attrs(&mut h.attrs);
                    self.push();
                    for p in &mut h.params {
                        self.id(&mut p.name);
                        self.ty(&mut p.ty);
                        self.bind(&p.name.name.clone());
                    }
                    self.block(&mut h.body);
                    self.pop();
                }
                for f in &mut b.fns {
                    self.fn_decl(f);
                }
                self.pop();
            }
            Item::Module(i) => self.id(i),
        }
    }

    fn struct_body(&mut self, s: &mut StructDecl) {
        self.sp(&mut s.span);
        self.attrs(&mut s.attrs);
        for f in &mut s.fields {
            self.field(f);
        }
    }

    fn field(&mut self, f: &mut FieldDecl) {
        self.id(&mut f.name);
        self.sp(&mut f.span);
        self.ty(&mut f.ty);
        self.attrs(&mut f.attrs);
        if let Some(d) = &mut f.default {
            self.expr(d);
        }
    }

    fn fn_decl(&mut self, f: &mut FnDecl) {
        self.id(&mut f.name);
        self.sp(&mut f.span);
        self.attrs(&mut f.attrs);
        let tp = self.tparams.len();
        for g in &mut f.generics {
            self.id(&mut g.name);
            self.tparams.push(g.name.name.clone());
            for b in &mut g.bounds {
                self.rename(b, false);
            }
        }
        self.push();
        for p in &mut f.params {
            self.id(&mut p.name);
            self.ty(&mut p.ty);
            self.bind(&p.name.name.clone());
        }
        if let Some(r) = &mut f.ret {
            self.ty(r);
        }
        self.block(&mut f.body);
        self.pop();
        self.tparams.truncate(tp);
    }

    fn attrs(&mut self, attrs: &mut [Attr]) {
        for a in attrs {
            self.id(&mut a.name);
            self.sp(&mut a.span);
            let names = matches!(a.name.name.as_str(), "before" | "after" | "on_edit");
            for e in &mut a.args {
                if names && let ExprKind::Path(p) = &mut e.kind {
                    let local = e.span;
                    if let Some(r) = self.path(&p.clone(), local, false) {
                        *p = r;
                    }
                    self.sp(&mut e.span);
                } else {
                    self.expr(e);
                }
            }
        }
    }

    // ---- types ----------------------------------------------------------------------------------

    fn ty(&mut self, t: &mut TypeExpr) {
        let local = t.span;
        self.sp(&mut t.span);
        match &mut t.kind {
            TypeKind::Named(n) => {
                if let Some(r) = self.path(&n.clone(), local, false) {
                    *n = r;
                }
            }
            TypeKind::Generic(n, args) => {
                if let Some(r) = self.path(&n.clone(), local, false) {
                    *n = r;
                }
                for a in args {
                    self.ty(a);
                }
            }
            TypeKind::List(i) | TypeKind::Option(i) => self.ty(i),
            TypeKind::Tuple(ts) => {
                for x in ts {
                    self.ty(x);
                }
            }
            TypeKind::Fn(ps, r) => {
                for x in ps {
                    self.ty(x);
                }
                self.ty(r);
            }
            TypeKind::Unit | TypeKind::Infer | TypeKind::Error => {}
        }
    }

    // ---- statements and expressions -----------------------------------------------------------------

    fn block(&mut self, b: &mut Block) {
        self.sp(&mut b.span);
        self.push();
        for s in &mut b.stmts {
            match s {
                Stmt::Let(l) => {
                    self.sp(&mut l.span);
                    if let Some(t) = &mut l.ty {
                        self.ty(t);
                    }
                    self.expr(&mut l.init);
                    self.id(&mut l.name);
                    self.bind(&l.name.name.clone());
                }
                Stmt::Expr(e) => self.expr(e),
            }
        }
        if let Some(t) = &mut b.tail {
            self.expr(t);
        }
        self.pop();
    }

    fn expr(&mut self, e: &mut Expr) {
        let local = e.span;
        self.sp(&mut e.span);
        self.expr_kind(&mut e.kind, local);
    }

    fn expr_kind(&mut self, k: &mut ExprKind, local: Span) {
        match k {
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
                    if let InterpPart::Expr(e) = p {
                        self.expr(e);
                    }
                }
            }
            ExprKind::Path(p) => {
                if let Some(r) = self.path(&p.clone(), local, true) {
                    *p = r;
                }
            }
            ExprKind::Unary(_, a) | ExprKind::Try(a) | ExprKind::MustDiverge(a) => self.expr(a),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Assign { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            ExprKind::Field(b, i) => {
                self.expr(b);
                self.id(i);
            }
            ExprKind::Cast(a, t) => {
                self.expr(a);
                self.ty(t);
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                if let Some(e) = els {
                    self.expr(e);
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
                self.push();
                self.pat(pat);
                self.block(then);
                self.pop();
                if let Some(e) = els {
                    self.expr(e);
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
                self.id(var);
                if let Some(v) = var2 {
                    self.id(v);
                }
                for (v, _) in vars.iter_mut() {
                    self.id(v);
                }
                self.push();
                self.bind(&var.name.clone());
                if let Some(v) = var2 {
                    self.bind(&v.name.clone());
                }
                for (v, _) in vars.iter() {
                    self.bind(&v.name.clone());
                }
                self.block(body);
                self.pop();
            }
            ExprKind::Loop(b) | ExprKind::Block(b) => self.block(b),
            ExprKind::Concurrent { body, .. } => self.block(body),
            ExprKind::Access { base, ty, .. } => {
                if let Some(b) = base {
                    self.expr(b);
                }
                self.ty(ty);
            }
            ExprKind::Query(q) => {
                self.sp(&mut q.span);
                for it in &mut q.items {
                    self.ty(&mut it.ty);
                }
                for f in &mut q.filters {
                    self.id(&mut f.kind);
                    for t in &mut f.types {
                        self.ty(t);
                    }
                }
            }
            ExprKind::Removed(t) => self.ty(t),
            ExprKind::Return(v) => {
                if let Some(e) = v {
                    self.expr(e);
                }
            }
            ExprKind::StructLit { name, fields } => {
                self.rename(name, false);
                for (n, e) in fields {
                    self.id(n);
                    self.expr(e);
                }
            }
            ExprKind::List(es) | ExprKind::Tuple(es) => {
                for e in es {
                    self.expr(e);
                }
            }
            ExprKind::MapLit(kv) => {
                for (a, b) in kv {
                    self.expr(a);
                    self.expr(b);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms {
                    self.sp(&mut a.span);
                    self.push();
                    self.pat(&mut a.pat);
                    if let Some(g) = &mut a.guard {
                        self.expr(g);
                    }
                    self.expr(&mut a.body);
                    self.pop();
                }
            }
            ExprKind::Closure { params, ret, body } => {
                self.push();
                for p in params {
                    self.id(&mut p.name);
                    if let Some(t) = &mut p.ty {
                        self.ty(t);
                    }
                    self.bind(&p.name.name.clone());
                }
                if let Some(r) = ret {
                    self.ty(r);
                }
                self.expr(body);
                self.pop();
            }
        }
    }

    fn pat(&mut self, p: &mut Pat) {
        let local = p.span;
        self.sp(&mut p.span);
        match &mut p.kind {
            PatKind::Bind(n) => {
                let n = n.clone();
                self.bind(&n);
            }
            PatKind::Wild
            | PatKind::Int(_)
            | PatKind::Bool(_)
            | PatKind::Str(_)
            | PatKind::Range(..)
            | PatKind::Error => {}
            PatKind::Path(s) => {
                if let Some(r) = self.path(&s.clone(), local, false) {
                    *s = r;
                }
            }
            PatKind::Variant(s, ps) => {
                if let Some(r) = self.path(&s.clone(), local, false) {
                    *s = r;
                }
                for x in ps {
                    self.pat(x);
                }
            }
            PatKind::Struct { path, fields, .. } => {
                if let Some(r) = self.path(&path.clone(), local, false) {
                    *path = r;
                }
                for (n, sub) in fields {
                    self.id(n);
                    match sub {
                        Some(sp) => self.pat(sp),
                        None => {
                            let n = n.name.clone();
                            self.bind(&n);
                        }
                    }
                }
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => {
                for x in ps {
                    self.pat(x);
                }
            }
        }
    }
}

/// Add the hints "declared in `bullets`: add `use bullets::Bullet`" (and the quick fix) to the
/// errors whose span covers a name the linker could not resolve here.
pub fn attach_hints(diags: &mut [Diagnostic], hints: &[Hint]) {
    for d in diags.iter_mut() {
        if d.severity != gobo_syntax::Severity::Error {
            continue;
        }
        let Some(h) = hints.iter().find(|h| {
            h.span.start >= d.span.start && h.span.end <= d.span.end && !h.modules.is_empty()
        }) else {
            continue;
        };
        let m = &h.modules[0];
        let note = if h.modules.len() == 1 {
            format!(
                "`{}` is declared in module `{m}`: add `use {m}::{}`",
                h.name, h.name
            )
        } else {
            format!(
                "`{}` is declared in several modules ({}): add one of `use {m}::{}`",
                h.name,
                h.modules
                    .iter()
                    .map(|m| format!("`{m}`"))
                    .collect::<Vec<_>>()
                    .join(", "),
                h.name
            )
        };
        d.help = Some(match d.help.take() {
            Some(old) => format!("{note}; {old}"),
            None => note,
        });
        for m in &h.modules {
            let at = Span::new(h.insert_at, h.insert_at);
            let text = if h.has_uses {
                format!("\nuse {m}::{}", h.name)
            } else {
                format!("use {m}::{}\n", h.name)
            };
            d.fixes.push(Fix {
                title: format!("Import `{m}::{}`", h.name),
                edits: vec![(at, text)],
            });
        }
    }
}

/// The name the `i`th import of a `use` is known by in the file: its `as` name, else its own.
fn local_name(u: &gobo_syntax::ast::UseDecl, i: usize) -> &Ident {
    u.renames
        .get(i)
        .and_then(Option::as_ref)
        .unwrap_or(&u.names[i])
}
