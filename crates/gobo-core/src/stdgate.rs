//! The standard modules need a `use` (L4e): `math::sin(x)` is an error unless the file says `use math`
//! (or `use math::sin`, `use math::{sin, cos}`, `use math::*`). The same one `use` as for host and
//! script modules; the language server's quick fix inserts the line.
//!
//! The check is per file and syntactic: it looks at the paths written in the file's tree and at
//! the file's own `use` items, so in a project each file asks for what it uses.
use gobo_syntax::{Diagnostic, Fix, Parsed, Span, SyntaxKind as K};
use std::collections::HashSet;

/// The std modules that must be imported.
pub const GATED: [&str; 4] = ["math", "rand", "log", "time"];

fn walk(n: gobo_syntax::green::Node<'_>, out: &mut Vec<(String, Span)>) {
    if n.kind() == K::PathExpr {
        let mut idents = n.child_tokens().filter(|t| t.kind() == K::Ident);
        if let Some(first) = idents.next()
            && GATED.contains(&first.text())
            && idents.next().is_some()
        {
            out.push((first.text().to_string(), first.span()));
        }
    }
    for c in n.child_nodes() {
        walk(c, out);
    }
}

/// The errors for the std modules `parsed` uses without a `use`. `skip` names modules of the project
/// that happen to share a std module's name (their paths need no `use`).
pub fn check(parsed: &Parsed, skip: &HashSet<&str>) -> Vec<Diagnostic> {
    // the debugger's watch and REPL expressions (`fn __eval`) may use the std modules freely
    if parsed.module.items.iter().any(
        |i| matches!(i, gobo_syntax::ast::Item::Fn(f) if f.name.name == "__eval" || f.name.name == "__probe" || f.name.name == "__repl"),
    ) {
        return Vec::new();
    }
    let mut refs = Vec::new();
    walk(parsed.tree.root(), &mut refs);
    if refs.is_empty() {
        return Vec::new();
    }
    let mut imported: HashSet<&str> = HashSet::new();
    let mut uses_end: Option<u32> = None;
    for it in &parsed.module.items {
        if let gobo_syntax::ast::Item::Use(u) = it {
            if let Some(f) = u.path.first() {
                imported.insert(f.name.as_str());
            }
            uses_end = Some(uses_end.unwrap_or(0).max(u.span.end));
        }
    }
    let mut out = Vec::new();
    let mut reported: HashSet<String> = HashSet::new();
    for (m, span) in refs {
        if imported.contains(m.as_str()) || skip.contains(m.as_str()) {
            continue;
        }
        let first = reported.insert(m.clone());
        let mut d = Diagnostic::error(
            "E0256",
            format!("the standard module `{m}` is not imported"),
            span,
        )
        .with_help(format!("add `use {m}` at the top of the file"));
        if first {
            let (at, text) = match uses_end {
                Some(e) => (Span::new(e, e), format!("\nuse {m}")),
                None => (Span::new(0, 0), format!("use {m}\n")),
            };
            d.fixes.push(Fix {
                title: format!("Add `use {m}`"),
                edits: vec![(at, text)],
            });
        }
        out.push(d);
    }
    out
}
