//! `gobo migrate`: rewrite a script from the L4e syntax to L4f's, losslessly.
//!
//! * `component X {`, `event`, `message`, `resource` become `@component struct X {` and so on;
//! * `system f(..)` becomes `@system fn f(..)`;
//! * `behaviour B requires A, C { fields, hooks }` becomes `@behaviour(requires: [A, C]) struct B { fields }` and
//!   `impl B { .. }` with each `on update(dt: float) {` as `@on(update) fn update(var self, dt: float) {`
//!   (a `coro` gets `@on(run)`); the bare field names of the old hooks still work;
//! * `use ecs::{..}` and `use time::{..}` lines are added for the host-module names the file
//!   uses (`spawn`, `query`, `res`, `wait`, the attributes it now writes, ...).
//!
//! Only the tokens that change are edited, so comments, blank lines and formatting stay. Running
//! it on a migrated file changes nothing (it still adds a missing `use` line).
use crate::hostgate;
use crate::hostmod;
use gobo_syntax::green::Node;
use gobo_syntax::{Parsed, Span, SyntaxKind as K};
use std::collections::{BTreeSet, HashMap};

/// What `@schedule(X) @after(a, b) @before(c)` said, to become `@system(X, after: [a, b], before: [c])`.
#[derive(Default)]
struct Folded {
    schedule: Option<String>,
    after: Vec<String>,
    before: Vec<String>,
}

impl Folded {
    fn parts(&self) -> Vec<String> {
        let mut v = Vec::new();
        if let Some(s) = &self.schedule {
            v.push(s.clone());
        }
        if !self.after.is_empty() {
            v.push(format!("after: [{}]", self.after.join(", ")));
        }
        if !self.before.is_empty() {
            v.push(format!("before: [{}]", self.before.join(", ")));
        }
        v
    }
}

/// The inside of the parentheses of an attribute.
fn attr_inner<'a>(a: Node<'_>, src: &'a str) -> Option<&'a str> {
    let al = a.child_node(K::ArgList)?;
    let sp = al.content_span();
    let t = &src[sp.start as usize..sp.end as usize];
    Some(t.trim().strip_prefix('(')?.strip_suffix(')')?.trim())
}

/// Collects (and deletes) the old `@schedule`, `@after` and `@before` attributes of an item.
fn fold(n: Node<'_>, src: &str, edits: &mut Vec<(Span, String)>) -> Folded {
    let mut f = Folded::default();
    for a in n.child_nodes().filter(|c| c.kind() == K::Attr) {
        let Some(name) = a.child_tokens().find(|t| t.kind() == K::Ident) else {
            continue;
        };
        let list = |a: Node<'_>| -> Vec<String> {
            attr_inner(a, src)
                .unwrap_or("")
                .split(',')
                .map(|x| x.trim().to_string())
                .filter(|x| !x.is_empty())
                .collect()
        };
        match name.text() {
            "schedule" => f.schedule = list(a).into_iter().next(),
            "after" => f.after.extend(list(a)),
            "before" => f.before.extend(list(a)),
            _ => continue,
        }
        let cs = a.content_span();
        let bytes = src.as_bytes();
        let line_start = src[..cs.start as usize].rfind('\n').map_or(0, |i| i + 1);
        let alone = src[line_start..cs.start as usize].trim().is_empty();
        let mut end = cs.end as usize;
        while end < bytes.len() && (bytes[end] == b' ' || bytes[end] == b'\t') {
            end += 1;
        }
        if alone && end < bytes.len() && bytes[end] == b'\n' {
            end += 1;
        }
        let start = if alone { line_start } else { cs.start as usize };
        edits.push((Span::new(start as u32, end as u32), String::new()));
    }
    f
}

/// The edits (against `src`) that bring a parsed L4e or L4f file to the L4f syntax.
pub fn l4f_edits(parsed: &Parsed, src: &str) -> Vec<(Span, String)> {
    let sc = hostgate::scan(parsed);
    // attributes alone are no reason to add a `use`: a `.goboi` text in a string says
    // `@component struct Transform` and must stay as it is
    let has_old = !sc.old_items.is_empty();
    let mut edits: Vec<(Span, String)> = Vec::new();
    // the names to import, per module
    let mut need: HashMap<&'static str, BTreeSet<&'static str>> = HashMap::new();
    for u in &sc.uses {
        if (has_old || !u.attr) && !sc.visible(u.module, u.name) {
            let name = u
                .module
                .attribute(u.name)
                .and_then(|a| a.companion_of)
                .unwrap_or(u.name);
            need.entry(u.module.name).or_default().insert(name);
        }
    }
    for n in parsed.tree.root().child_nodes() {
        let toks: Vec<Node<'_>> = n.child_tokens().filter(|t| !t.kind().is_trivia()).collect();
        match n.kind() {
            K::FnDef | K::StructDef => {
                // L4f-early files: `@schedule(X) @after(y) @system fn`, `@after(m) @behaviour struct`
                let main = if n.kind() == K::FnDef {
                    "system"
                } else {
                    "behaviour"
                };
                let main_attr = n.child_nodes().find(|a| {
                    a.kind() == K::Attr
                        && a.child_tokens()
                            .find(|t| t.kind() == K::Ident)
                            .is_some_and(|t| t.text() == main)
                });
                if let Some(ma) = main_attr {
                    let mut local = Vec::new();
                    let f = fold(n, src, &mut local);
                    let parts = f.parts();
                    if !parts.is_empty() {
                        edits.extend(local);
                        let inner = attr_inner(ma, src).unwrap_or("").to_string();
                        let mut all = Vec::new();
                        if main == "system" {
                            // the folded schedule goes first, the rest of the old arguments after it
                            all.extend(parts);
                            if !inner.is_empty() {
                                all.push(inner);
                            }
                        } else {
                            if !inner.is_empty() {
                                all.push(inner);
                            }
                            all.extend(parts);
                        }
                        let sp = ma.content_span();
                        edits.push((sp, format!("@{main}({})", all.join(", "))));
                    }
                }
            }
            K::EcsTypeDef => {
                if let Some(kw) = toks.first() {
                    let name: &'static str = match kw.text() {
                        "event" => "event",
                        "message" => "message",
                        "resource" => "resource",
                        _ => "component",
                    };
                    edits.push((kw.span(), format!("@{name} struct")));
                    if !sc.visible(&hostmod::ECS, name) {
                        need.entry("ecs").or_default().insert(name);
                    }
                }
            }
            K::SystemDef => {
                if let Some(kw) = toks.first() {
                    let parts = fold(n, src, &mut edits).parts();
                    let attr = if parts.is_empty() {
                        "@system".to_string()
                    } else {
                        format!("@system({})", parts.join(", "))
                    };
                    edits.push((kw.span(), format!("{attr} fn")));
                    if !sc.visible(&hostmod::ECS, "system") {
                        need.entry("ecs").or_default().insert("system");
                    }
                }
            }
            K::BehaviourDef => {
                let Some(kw) = toks.first() else { continue };
                let mut reqs = Vec::new();
                if let Some(r) = n.child_node(K::RequiresClause) {
                    reqs = r
                        .child_tokens()
                        .filter(|t| t.kind() == K::Ident)
                        .skip(1)
                        .map(|t| t.text().to_string())
                        .collect();
                    if let Some(name) = toks.get(1) {
                        let end = r.content_span().end;
                        edits.push((Span::new(name.span().end, end), String::new()));
                    }
                }
                let mut parts = Vec::new();
                if !reqs.is_empty() {
                    parts.push(format!("requires: [{}]", reqs.join(", ")));
                }
                let folded = fold(n, src, &mut edits);
                parts.extend(folded.parts().into_iter().filter(|p| p != "Update"));
                let attr = if parts.is_empty() {
                    "@behaviour".to_string()
                } else {
                    format!("@behaviour({})", parts.join(", "))
                };
                edits.push((kw.span(), format!("{attr}\nstruct")));
                if !sc.visible(&hostmod::ECS, "behaviour") {
                    need.entry("ecs").or_default().insert("behaviour");
                }
                // the hooks and helpers move into `impl Name { .. }` after the struct
                let name = toks.get(1).map_or("Behaviour", |t| t.text());
                let mut prev_end = n
                    .child_token(K::LBrace)
                    .map_or(n.content_span().start, |l| l.span().end);
                let mut moved = String::new();
                for c in n.children() {
                    let kind = c.kind();
                    if !matches!(kind, K::FieldDef | K::FnDef | K::HookDef) {
                        continue;
                    }
                    let cs = c.content_span();
                    if kind == K::FieldDef {
                        prev_end = cs.end;
                        continue;
                    }
                    let range = Span::new(prev_end, cs.end);
                    let mut local: Vec<(Span, String)> = Vec::new();
                    let shift = |sp: Span| Span::new(sp.start - range.start, sp.end - range.start);
                    let lparen_edit = |c: Node<'_>, local: &mut Vec<(Span, String)>| {
                        if let Some(pl) = c.child_node(K::ParamList)
                            && let Some(lp) = pl.child_token(K::LParen)
                        {
                            let has = pl.child_nodes().any(|x| x.kind() == K::Param);
                            let at = lp.span().end;
                            local.push((
                                shift(Span::new(at, at)),
                                if has { "var self, " } else { "var self" }.into(),
                            ));
                        }
                    };
                    if kind == K::HookDef {
                        let ids: Vec<_> = c
                            .child_tokens()
                            .filter(|t| t.kind() == K::Ident)
                            .take(2)
                            .collect();
                        if let [on, hook] = ids[..] {
                            let h = hook.text();
                            local.push((
                                shift(Span::new(on.span().start, hook.span().end)),
                                format!("@on({h}) fn {h}"),
                            ));
                            lparen_edit(c, &mut local);
                            need.entry("ecs").or_default().insert("on");
                        }
                    } else if let Some(cm) = c.child_node(K::CoroMark)
                        && c.child_tokens()
                            .find(|t| t.kind() == K::Ident)
                            .map(|t| t.text())
                            == Some("run")
                    {
                        local.push((
                            shift(Span::new(cm.content_span().start, cm.content_span().start)),
                            "@on(run) ".into(),
                        ));
                        lparen_edit(c, &mut local);
                        need.entry("ecs").or_default().insert("on");
                    }
                    let text = apply(&src[range.start as usize..range.end as usize], &local);
                    moved.push_str(&text);
                    edits.push((range, String::new()));
                    prev_end = cs.end;
                }
                if moved.starts_with("\n\n") {
                    moved.remove(0);
                }
                if !moved.is_empty()
                    && let Some(rb) = n.children().filter(|c| c.kind() == K::RBrace).last()
                {
                    let at = rb.span().end;
                    edits.push((Span::new(at, at), format!("\n\nimpl {name} {{{moved}\n}}")));
                }
            }
            _ => {}
        }
    }
    // the `use` lines
    let mut lines = Vec::new();
    for m in hostmod::modules() {
        let Some(names) = need.get(m.name) else {
            continue;
        };
        let ordered: Vec<String> = m
            .item_names()
            .filter(|n| names.contains(n))
            .map(|n| {
                if m.attribute(n).is_some_and(|a| a.companion_of.is_none()) {
                    format!("@{n}")
                } else {
                    n.to_string()
                }
            })
            .collect();
        match ordered.len() {
            0 => {}
            1 => lines.push(format!("use {}::{}", m.name, ordered[0])),
            _ => lines.push(format!("use {}::{{{}}}", m.name, ordered.join(", "))),
        }
    }
    if !lines.is_empty() {
        let (at, text) = hostgate::use_edit(src, sc.uses_end, &lines.join("\n"));
        edits.push((at, text));
    }
    edits
}

/// Applies edits (non-overlapping, against `src`).
pub fn apply(src: &str, edits: &[(Span, String)]) -> String {
    let mut sorted: Vec<&(Span, String)> = edits.iter().collect();
    sorted.sort_by_key(|(s, _)| (s.start, s.end));
    let mut out = String::with_capacity(src.len() + 64);
    let mut at = 0usize;
    for (s, t) in sorted {
        let (a, b) = (s.start as usize, s.end as usize);
        if a < at {
            continue;
        }
        out.push_str(&src[at..a]);
        out.push_str(t);
        at = b;
    }
    out.push_str(&src[at..]);
    out
}

/// The L4f form of a script (the source itself if there is nothing to do or it does not parse).
pub fn migrate_l4f(src: &str) -> String {
    let parsed = gobo_syntax::parse_module(src);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == gobo_syntax::Severity::Error)
    {
        return src.to_string();
    }
    let edits = l4f_edits(&parsed, src);
    if edits.is_empty() {
        return src.to_string();
    }
    apply(src, &edits)
}

/// The current form of a script: [`crate::migrate4g::migrate_l4g`] (it renames what the L4f step
/// would import), then [`migrate_l4f`].
pub fn migrate(src: &str) -> String {
    migrate_with(src, &hostgate::type_homes(&[]))
}

/// As [`migrate`], with the type homes of the host interface (`@module("bevy")` on its types).
pub fn migrate_with(src: &str, homes: &hostgate::TypeHomes) -> String {
    use crate::migrate4g::migrate_l4g_with as l4g;
    l4g(&migrate_l4f(&l4g(src, homes)), homes)
}
