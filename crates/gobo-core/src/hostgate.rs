//! The import rule for host modules (L4f), and the old ECS keywords.
//!
//! `spawn(..)`, `query<..>()`, `@component struct ..` and `wait(..)` are not part of the language:
//! the host module `ecs` (or `time`) provides them, and a file asks for what it uses with one
//! `use`: `use ecs::{spawn, query, component}`, `use ecs::*`, `use time::wait`. Like the standard
//! modules' rule ([`crate::stdgate`]) the check is per file and syntactic; the language server's
//! quick fix inserts the line.
//!
//! Since L4f the keywords `component`, `event`, `message`, `resource`, `system` and `behaviour`
//! and the `on hook(..)` blocks are gone: a file that still uses them gets one error with a quick
//! fix that is the whole [`crate::migrate`] rewrite of the file (`gobo migrate` does the same
//! from the command line).
use crate::hostmod::{self, HostModule};
use gobo_syntax::green::Node;
use gobo_syntax::{Diagnostic, Fix, Parsed, Span, SyntaxKind as K};
use std::collections::{HashMap, HashSet};

/// One thing a file uses from a host module without writing the module's name.
#[derive(Clone, Debug)]
pub struct Use {
    pub module: &'static HostModule,
    pub name: &'static str,
    pub span: Span,
    /// An attribute (`@component`) rather than a function.
    pub attr: bool,
}

/// What the tree of a file says about host modules.
#[derive(Default, Debug)]
pub struct Scan {
    /// Items still written with the L4e keywords (`component X {`, `system f(..)`, `behaviour B {`).
    pub old_items: Vec<(&'static str, Span)>,
    /// Uses of host-module names, one per occurrence.
    pub uses: Vec<Use>,
    /// The names imported from each host module (`*` for a glob).
    pub imported: HashMap<&'static str, HashSet<String>>,
    /// Imports that name no item of their module: `(module, item, span)`.
    pub bad_imports: Vec<(&'static HostModule, String, Span)>,
    /// Where a new `use` line goes: the end of the last `use`, or None.
    pub uses_end: Option<u32>,
}

fn first_text<'t>(n: Node<'t>) -> Option<(&'t str, Span)> {
    n.child_tokens()
        .find(|t| !t.kind().is_trivia())
        .map(|t| (t.text(), t.span()))
}

fn walk(n: Node<'_>, declared: &HashSet<&str>, out: &mut Vec<Use>) {
    match n.kind() {
        K::Attr => {
            if let Some(t) = n
                .child_tokens()
                .find(|t| t.kind() == K::Ident || t.kind().is_keyword())
                && let Some((m, a)) = hostmod::module_with_attr(t.text())
            {
                out.push(Use {
                    module: m,
                    name: a.name,
                    span: t.span(),
                    attr: true,
                });
            }
        }
        K::QueryExpr | K::RemovedExpr | K::AccessExpr => {
            if let Some((text, span)) = first_text(n)
                && let Some(m) = hostmod::modules_with_fn(text).next()
                && let Some(fun) = m.function(text)
            {
                out.push(Use {
                    module: m,
                    name: fun.name,
                    span,
                    attr: false,
                });
            }
        }
        K::CallExpr => {
            if let Some(callee) = n.child_nodes().next()
                && callee.kind() == K::PathExpr
            {
                let idents: Vec<_> = callee
                    .child_tokens()
                    .filter(|t| t.kind() == K::Ident)
                    .collect();
                if idents.len() == 1 {
                    let t = idents[0];
                    if !declared.contains(t.text())
                        && let Some(m) = hostmod::modules_with_fn(t.text()).next()
                        && let Some(fun) = m.function(t.text())
                        && !fun.generic
                        // a bare `despawn(e)` is the ecs lowering's (`e.despawn()`), not `ui::despawn`
                        && !(m.name == "ui" && t.text() == "despawn")
                    {
                        out.push(Use {
                            module: m,
                            name: fun.name,
                            span: t.span(),
                            attr: false,
                        });
                    }
                }
            }
        }
        _ => {}
    }
    for c in n.child_nodes() {
        walk(c, declared, out);
    }
}

/// Reads the host-module facts of a parsed script file.
pub fn scan(parsed: &Parsed) -> Scan {
    let mut sc = Scan::default();
    // names the file declares or imports from elsewhere shadow the host's: a `fn wait` is the
    // script's own
    let mut declared: HashSet<&str> = HashSet::new();
    for it in &parsed.module.items {
        match it {
            gobo_syntax::ast::Item::Fn(f) => {
                declared.insert(f.name.name.as_str());
            }
            gobo_syntax::ast::Item::Use(u) => {
                sc.uses_end = Some(sc.uses_end.unwrap_or(0).max(u.span.end));
                let host = u.path.first().and_then(|p| hostmod::module(&p.name));
                match host {
                    Some(m) if u.path.len() == 1 => {
                        let set = sc.imported.entry(m.name).or_default();
                        if u.glob {
                            set.insert("*".into());
                        }
                        for n in &u.names {
                            // an attribute is imported with its `@`
                            let bare = n.name.trim_start_matches('@');
                            if m.item_names().any(|i| i == bare) {
                                set.insert(bare.to_string());
                            } else {
                                sc.bad_imports.push((m, bare.to_string(), n.span));
                            }
                        }
                    }
                    _ => {
                        for n in &u.names {
                            declared.insert(n.name.as_str());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for n in parsed.tree.root().child_nodes() {
        // `@schedule(X) @after(y) @before(z)` are arguments of `@system` / `@behaviour` since L4f
        for a in n.child_nodes().filter(|c| c.kind() == K::Attr) {
            if let Some(t) = a.child_tokens().find(|t| t.kind() == K::Ident) {
                let kw: Option<&'static str> = match t.text() {
                    "schedule" => Some("schedule"),
                    "after" => Some("after"),
                    "before" => Some("before"),
                    _ => None,
                };
                if let Some(kw) = kw {
                    sc.old_items.push((kw, t.span()));
                }
            }
        }
        match n.kind() {
            K::EcsTypeDef | K::SystemDef | K::BehaviourDef => {
                if let Some((text, span)) = first_text(n) {
                    let kw: &'static str = match text {
                        "component" => "component",
                        "event" => "event",
                        "message" => "message",
                        "resource" => "resource",
                        "system" => "system",
                        _ => "behaviour",
                    };
                    sc.old_items.push((kw, span));
                }
            }
            _ => {}
        }
        walk(n, &declared, &mut sc.uses);
    }
    // `on update(..)` hooks of an old behaviour are not attributes: nothing more to scan
    sc
}

impl Scan {
    /// Is `name` of `module` visible: imported by name or by glob, or a companion of an
    /// imported attribute?
    pub fn visible(&self, module: &HostModule, name: &str) -> bool {
        let Some(set) = self.imported.get(module.name) else {
            return false;
        };
        if set.contains("*") || set.contains(name) {
            return true;
        }
        module
            .attribute(name)
            .and_then(|a| a.companion_of)
            .is_some_and(|parent| set.contains(parent))
    }
}

/// Where a new `use` line goes and what to write around it.
pub fn use_edit(src: &str, uses_end: Option<u32>, line: &str) -> (Span, String) {
    if let Some(e) = uses_end {
        let e = e.min(src.len() as u32);
        return (Span::new(e, e), format!("\n{line}"));
    }
    // before the first item, after a header comment: the last blank line of the leading comments
    let mut offset = 0usize;
    let mut insert_at = 0usize;
    let mut blank_seen = false;
    for l in src.split_inclusive('\n') {
        let t = l.trim();
        if t.is_empty() {
            blank_seen = true;
            offset += l.len();
            insert_at = offset;
            continue;
        }
        if t.starts_with("//") && !t.starts_with("///") {
            offset += l.len();
            if blank_seen {
                continue;
            }
            insert_at = offset;
            continue;
        }
        break;
    }
    let after_header = insert_at > 0;
    let text = if after_header {
        format!("{line}\n")
    } else {
        format!("{line}\n\n")
    };
    (Span::new(insert_at as u32, insert_at as u32), text)
}

/// Which module a type comes from: `Vec3` from `math`, `Timer` from `time`, `Transform` from
/// `bevy`, the game's components from the game's module (`@module("volley")` in the interface).
pub type TypeHomes = HashMap<String, String>;

/// The prelude's types and where a script imports them from.
const BUILTIN_HOMES: [(&str, &str); 13] = [
    ("Vec2", "math"),
    ("Vec3", "math"),
    ("Vec4", "math"),
    ("Quat", "math"),
    ("Color", "math"),
    ("Ease", "math"),
    ("Timer", "time"),
    ("Curve", "editor"),
    ("CurveKey", "editor"),
    ("Gradient", "editor"),
    ("GradientStop", "editor"),
    ("Problem", "editor"),
    ("Entity", "ecs"),
];

/// The module of a type of the host interface: its `@module("name")`.
fn module_attr(attrs: &[gobo_syntax::ast::Attr]) -> Option<&str> {
    attrs
        .iter()
        .find(|a| a.name.name == "module")
        .and_then(|a| match a.args.first().map(|e| &e.kind) {
            Some(gobo_syntax::ast::ExprKind::Str(s)) if !s.is_empty() => Some(s.as_str()),
            _ => None,
        })
}

/// The types two host modules both declare. The types of the host share one namespace, so a game
/// cannot have both; without this the checker would report it at a line of a script that has nothing to
/// do with it. (An editor that puts several interface files together does not ask: a package's own file
/// may describe more than the game has.) The fault is in no script: the span is the start of the first one.
pub fn duplicate_types(interface: &[gobo_syntax::ast::Item]) -> Vec<Diagnostic> {
    use gobo_syntax::ast::Item;
    let mut seen: HashMap<&str, Option<&str>> = HashMap::new();
    let mut out = Vec::new();
    for it in interface {
        let (name, attrs) = match it {
            Item::Struct(s) => (&s.name.name, &s.attrs),
            Item::Ecs(d) => (&d.decl.name.name, &d.decl.attrs),
            Item::Enum(e) => (&e.name.name, &e.attrs),
            _ => continue,
        };
        let module = module_attr(attrs);
        let Some(first) = seen.insert(name, module) else {
            continue;
        };
        // the same module twice is two copies of one interface, not two types
        if first == module {
            continue;
        }
        let say = |m: Option<&str>| m.map_or("the game".to_string(), |m| format!("`{m}`"));
        out.push(
            Diagnostic::error(
                "E0120",
                format!(
                    "the host declares the type `{name}` twice: in {} and in {}",
                    say(first),
                    say(module)
                ),
                Span::new(0, 0),
            )
            .with_help(
                "two packages use the same type name: give one of them another name, or remove one",
            ),
        );
    }
    out
}

/// The type homes of the language and of the host interface (`@module("name")` on a type).
pub fn type_homes(interface: &[gobo_syntax::ast::Item]) -> TypeHomes {
    use gobo_syntax::ast::Item;
    let mut out: TypeHomes = BUILTIN_HOMES
        .iter()
        .map(|(t, m)| (t.to_string(), m.to_string()))
        .collect();
    let module_of = |attrs: &[gobo_syntax::ast::Attr]| module_attr(attrs).map(str::to_string);
    for it in interface {
        match it {
            Item::Struct(s) => {
                if let Some(m) = module_of(&s.attrs) {
                    out.insert(s.name.name.clone(), m);
                }
            }
            Item::Ecs(d) => {
                if let Some(m) = module_of(&d.decl.attrs) {
                    out.insert(d.decl.name.name.clone(), m);
                }
            }
            Item::Enum(e) => {
                if let Some(m) = module_of(&e.attrs) {
                    out.insert(e.name.name.clone(), m);
                }
            }
            _ => {}
        }
    }
    out
}

/// A use of a type whose module the file does not import.
#[derive(Clone, Debug)]
pub struct TypeUse {
    pub name: String,
    pub module: String,
    pub span: Span,
}

fn type_tokens(n: Node<'_>, homes: &TypeHomes, out: &mut Vec<(String, Span)>) {
    if n.kind() == K::UseDecl {
        return;
    }
    let mut prev: Option<K> = None;
    for c in n.children() {
        if c.is_token() {
            let k = c.kind();
            if k == K::Ident
                && homes.contains_key(c.text())
                && !matches!(prev, Some(K::Dot | K::ColonColon | K::At))
            {
                out.push((c.text().to_string(), c.span()));
            }
            if !k.is_trivia() {
                prev = Some(k);
            }
        } else {
            type_tokens(c, homes, out);
            prev = Some(c.kind());
        }
    }
}

/// The types `parsed` uses without importing their module (first use of each).
pub fn type_uses(parsed: &Parsed, homes: &TypeHomes) -> Vec<TypeUse> {
    use gobo_syntax::ast::Item;
    let mut declared: HashSet<&str> = HashSet::new();
    let mut imported: HashSet<&str> = HashSet::new();
    let mut globs: HashSet<&str> = HashSet::new();
    for it in &parsed.module.items {
        match it {
            Item::Struct(d) => {
                declared.insert(d.name.name.as_str());
            }
            Item::Ecs(d) => {
                declared.insert(d.decl.name.name.as_str());
            }
            Item::Enum(d) => {
                declared.insert(d.name.name.as_str());
            }
            Item::Behaviour(d) => {
                declared.insert(d.name.name.as_str());
            }
            Item::Use(u) => {
                for n in &u.names {
                    imported.insert(n.name.trim_start_matches('@'));
                }
                if u.glob
                    && let Some(m) = u.path.first()
                {
                    globs.insert(m.name.as_str());
                }
            }
            _ => {}
        }
    }
    if parsed.module.items.iter().any(
        |i| matches!(i, Item::Fn(f) if f.name.name == "__eval" || f.name.name == "__probe" || f.name.name == "__repl"),
    ) {
        return Vec::new();
    }
    // a variant may be called like a type of a module: its declaration is no use of that type
    let variants: HashSet<Span> = parsed
        .module
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Enum(d) => Some(d.variants.iter().map(|v| v.name.span)),
            _ => None,
        })
        .flatten()
        .collect();
    let mut refs = Vec::new();
    type_tokens(parsed.tree.root(), homes, &mut refs);
    refs.retain(|(_, span)| !variants.contains(span));
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (name, span) in refs {
        let module = &homes[&name];
        if declared.contains(name.as_str())
            || imported.contains(name.as_str())
            || globs.contains(module.as_str())
            || !seen.insert(name.clone())
        {
            continue;
        }
        out.push(TypeUse {
            name,
            module: module.clone(),
            span,
        });
    }
    out
}

/// The L4g to L4i spellings of a file that `gobo migrate` rewrites, as `E0261` errors; the first
/// carries the whole migration as its quick fix. The language server shows these too.
pub fn legacy_diagnostics(parsed: &Parsed, src: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let legacy = crate::migrate4g::findings(parsed, src);
    if !legacy.is_empty() {
        let all: Vec<(Span, String)> = legacy.iter().flat_map(|f| f.edits.clone()).collect();
        for (i, f) in legacy.iter().enumerate() {
            let mut d = Diagnostic::error("E0261", f.msg.clone(), f.span)
                .with_help(format!("{}; `gobo migrate FILE` rewrites the file", f.help));
            if i == 0 {
                d.fixes.push(Fix {
                    title: "Migrate this file to the L4i syntax".into(),
                    edits: all.clone(),
                });
            }
            out.push(d);
        }
    }
    out
}

/// The errors of a script file: leftover L4e keywords, imports of names a module does not export,
/// and host-module names used without a `use`.
pub fn check(parsed: &Parsed, src: &str, homes: &TypeHomes) -> Vec<Diagnostic> {
    if parsed.module.items.iter().any(
        |i| matches!(i, gobo_syntax::ast::Item::Fn(f) if f.name.name == "__eval" || f.name.name == "__probe" || f.name.name == "__repl"),
    ) {
        return Vec::new();
    }
    let sc = scan(parsed);
    let mut out = Vec::new();
    if !sc.old_items.is_empty() {
        let edits = vec![(Span::new(0, src.len() as u32), crate::migrate::migrate(src))];
        for (i, (kw, span)) in sc.old_items.iter().enumerate() {
            let mut d = Diagnostic::error(
                "E0260",
                if matches!(*kw, "schedule" | "after" | "before") {
                    format!("`@{kw}` is an argument of `@system` / `@behaviour` since L4f")
                } else {
                    format!("`{kw}` declarations are attributes since L4f")
                },
                *span,
            )
            .with_help(match *kw {
                "schedule" | "after" | "before" => format!("`@{kw}(..)` is an argument of the attribute of the item: `@system(Update, after: [other])` or `@behaviour(requires: [..], after: [other])`; `gobo migrate FILE` rewrites the file"),
                "system" => "write `@system fn name(..)` after `use ecs::system`; `gobo migrate FILE` rewrites the file".to_string(),
                "behaviour" => "write `@behaviour(requires: ..) struct Name { .. @on(update) fn update(..) { .. } }` after `use ecs::behaviour`; `gobo migrate FILE` rewrites the file".to_string(),
                _ => format!("write `@{kw} struct Name {{ .. }}` after `use ecs::{kw}`; `gobo migrate FILE` rewrites the file"),
            });
            if i == 0 {
                d.fixes.push(Fix {
                    title: "Migrate this file to the L4f syntax".into(),
                    edits: edits.clone(),
                });
            }
            out.push(d);
        }
        return out;
    }
    let legacy = legacy_diagnostics(parsed, src);
    if !legacy.is_empty() {
        return legacy;
    }
    for (m, name, span) in sc
        .bad_imports
        .iter()
        .filter(|(m, name, _)| homes.get(name).map(String::as_str) != Some(m.name))
    {
        let mut d = Diagnostic::error(
            "E0257",
            format!("the host module `{}` has no item `{name}`", m.name),
            *span,
        );
        if let Some(s) = crate::check::suggest_name(name, m.item_names()) {
            d = d.with_help(format!("an item with a similar name exists: `{s}`"));
            d = d.with_rename_fix(&s);
        }
        out.push(d);
    }
    let mut line_first: HashSet<String> = HashSet::new();
    for t in type_uses(parsed, homes) {
        let mut d = Diagnostic::error(
            "E0258",
            format!(
                "`{}` comes from the module `{}`, which this file does not import",
                t.name, t.module
            ),
            t.span,
        )
        .with_help(format!(
            "add `use {}::{}` at the top of the file",
            t.module, t.name
        ));
        if line_first.insert(t.name.clone()) {
            let line = format!("use {}::{}", t.module, t.name);
            let (at, text) = use_edit(src, sc.uses_end, &line);
            d.fixes.push(Fix {
                title: format!("Add `{line}`"),
                edits: vec![(at, text)],
            });
        }
        out.push(d);
    }
    let mut reported: HashSet<(&str, &str)> = HashSet::new();
    for u in &sc.uses {
        if sc.visible(u.module, u.name) {
            continue;
        }
        let first = reported.insert((u.module.name, u.name));
        let what = if u.attr {
            format!("@{}", u.name)
        } else {
            format!("`{}`", u.name)
        };
        let what = what.trim_matches('`').to_string();
        let mut d = Diagnostic::error(
            "E0258",
            format!(
                "`{what}` comes from the host module `{}`, which this file does not import",
                u.module.name
            ),
            u.span,
        )
        .with_help(format!(
            "add `use {}::{}` at the top of the file",
            u.module.name,
            import_name(u)
        ));
        if first {
            let line = format!("use {}::{}", u.module.name, import_name(u));
            let (at, text) = use_edit(src, sc.uses_end, &line);
            d.fixes.push(Fix {
                title: format!("Add `{line}`"),
                edits: vec![(at, text)],
            });
        }
        out.push(d);
    }
    out
}

/// The name a `use` must list for this use (a companion needs its parent).
fn parent_of(u: &Use) -> &'static str {
    u.module
        .attribute(u.name)
        .and_then(|a| a.companion_of)
        .unwrap_or(u.name)
}

/// What a `use` lists for this use: an attribute with its `@`.
pub fn import_name(u: &Use) -> String {
    if u.attr {
        format!("@{}", parent_of(u))
    } else {
        parent_of(u).to_string()
    }
}
