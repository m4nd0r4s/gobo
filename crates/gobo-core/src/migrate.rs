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
                    edits.push((kw.span(), "@system fn".into()));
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
                let attr = if reqs.is_empty() {
                    "@behaviour".to_string()
                } else {
                    format!("@behaviour(requires: [{}])", reqs.join(", "))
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
        let ordered: Vec<&str> = m.item_names().filter(|n| names.contains(n)).collect();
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
