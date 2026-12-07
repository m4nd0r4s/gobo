//! Diagnostics as the protocol shows them, editor-side lints, quick fixes, formatting and the
//! static coroutine data.
use crate::json::{Json, obj};
use crate::nav::range_json;
use crate::resolve::{DefKind, Origin};
use crate::semantic::FileAnalysis;
use crate::workspace::{DocKind, Document, Workspace};
use gobo_core::ecs::ReloadPolicy;
use gobo_syntax::{Diagnostic, Fix, Severity, Span};

/// A diagnostic ready for `publishDiagnostics`, with its fixes kept in Rust for `codeAction`.
pub struct Shown {
    pub json: Json,
    pub span: Span,
    pub fixes: Vec<Fix>,
}

fn edit_json(doc: &Document, s: Span, text: &str) -> Json {
    obj([("range", range_json(doc, s)), ("newText", text.into())])
}

fn fix_json(doc: &Document, f: &Fix) -> Json {
    obj([
        ("title", f.title.clone().into()),
        (
            "edits",
            Json::Arr(f.edits.iter().map(|(s, t)| edit_json(doc, *s, t)).collect()),
        ),
    ])
}

fn from_core(doc: &Document, d: &Diagnostic) -> Shown {
    let mut message = d.message.clone();
    if let Some(h) = &d.help {
        message.push_str("\nhelp: ");
        message.push_str(h);
    }
    let mut j = obj([
        ("range", range_json(doc, d.span)),
        (
            "severity",
            (match d.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
            })
            .into(),
        ),
        ("code", d.code.into()),
        ("source", "gobo".into()),
        ("message", message.into()),
    ]);
    if !d.labels.is_empty() {
        j.set(
            "relatedInformation",
            Json::Arr(
                d.labels
                    .iter()
                    .map(|l| {
                        obj([
                            (
                                "location",
                                obj([
                                    ("uri", doc.uri.clone().into()),
                                    ("range", range_json(doc, l.span)),
                                ]),
                            ),
                            ("message", l.message.clone().into()),
                        ])
                    })
                    .collect(),
            ),
        );
    }
    if !d.fixes.is_empty() {
        j.set(
            "data",
            obj([(
                "fixes",
                Json::Arr(d.fixes.iter().map(|f| fix_json(doc, f)).collect()),
            )]),
        );
    }
    Shown {
        json: j,
        span: d.span,
        fixes: d.fixes.clone(),
    }
}

fn lint(
    doc: &Document,
    code: &str,
    severity: u32,
    span: Span,
    message: String,
    unnecessary: bool,
    fix: Option<Fix>,
) -> Shown {
    let mut j = obj([
        ("range", range_json(doc, span)),
        ("severity", severity.into()),
        ("code", code.into()),
        ("source", "gobo".into()),
        ("message", message.into()),
    ]);
    if unnecessary {
        j.set("tags", Json::Arr(vec![1u32.into()]));
    }
    let fixes: Vec<Fix> = fix.into_iter().collect();
    if !fixes.is_empty() {
        j.set(
            "data",
            obj([(
                "fixes",
                Json::Arr(fixes.iter().map(|f| fix_json(doc, f)).collect()),
            )]),
        );
    }
    Shown {
        json: j,
        span,
        fixes,
    }
}

/// Editor-side lints (they are not compiler errors and never block a load).
///
/// * `W0301` an unused local (hint, greyed out);
/// * `W0302` an `export` of a behaviour that no code reads;
/// * `W0304` a coroutine that restarts on reload (`run`) and says nothing about it;
/// * `W0305` a query item the loop never uses (it only filters: `_name` or `with:`).
fn lints(doc: &Document, a: &FileAnalysis) -> Vec<Shown> {
    let mut out = Vec::new();
    let used: std::collections::HashSet<usize> = a.index.refs.iter().map(|r| r.def).collect();
    for (id, d) in a.index.defs.iter().enumerate() {
        if d.origin != Origin::User || d.span.is_empty() {
            continue;
        }
        match d.kind {
            DefKind::Local if !used.contains(&id) && !d.name.starts_with('_') => out.push(lint(
                doc,
                "W0301",
                4,
                d.span,
                format!("`{}` is never used", d.name),
                true,
                Some(Fix {
                    title: format!("Rename to `_{}`", d.name),
                    edits: vec![(d.span, format!("_{}", d.name))],
                }),
            )),
            DefKind::Export
                if !used.contains(&id)
                    && d.parent
                        .is_some_and(|p| a.index.defs[p].kind == DefKind::Behaviour) =>
            {
                out.push(lint(
                    doc,
                    "W0302",
                    2,
                    d.span,
                    format!("`{}` is exported but never read", d.name),
                    false,
                    None,
                ))
            }
            _ => {}
        }
    }
    // a query item the loop never uses only filters: say so
    for u in gobo_core::ecs::unused_query_items(&doc.parsed.module) {
        out.push(lint(
            doc,
            "W0305",
            2,
            u.span,
            format!(
                "`{}` (the `{}` of the query) is never used: write `_{}` or use `with: {}`",
                u.name, u.component, u.name, u.component
            ),
            false,
            Some(Fix {
                title: format!("Rename to `_{}`", u.name),
                edits: vec![(u.span, format!("_{}", u.name))],
            }),
        ));
    }
    // coroutines that restart on reload without a stated policy
    let ecs = &a.core.hir.ecs;
    for b in &ecs.behaviours {
        for c in &b.coros {
            if c.reload != ReloadPolicy::Restart {
                continue;
            }
            let Some(id) = a.index.defs.iter().position(|d| {
                d.origin == Origin::User
                    && d.kind == DefKind::CoroMethod
                    && d.name == c.name
                    && d.parent.is_some_and(|p| a.index.defs[p].is_named(&b.name))
            }) else {
                continue;
            };
            let d = &a.index.defs[id];
            if d.attrs.iter().any(|x| x.starts_with("@reload")) {
                continue;
            }
            out.push(lint(
                doc,
                "W0304",
                3,
                d.span,
                format!(
                    "`{}` restarts on reload: add @reload(finish) to keep it",
                    c.name
                ),
                false,
                Some(Fix {
                    title: "Add `@reload(finish)`".into(),
                    edits: vec![(
                        Span::new(d.full.start, d.full.start),
                        "@reload(finish) ".into(),
                    )],
                }),
            ));
        }
    }
    out
}

/// Every diagnostic of a document: the compiler's (lexer, parser, checker, `may_yield`) and the
/// lints.
pub fn diagnostics(ws: &Workspace, doc: &Document) -> Vec<Shown> {
    match doc.kind {
        DocKind::Interface => doc
            .parsed
            .diagnostics
            .iter()
            .map(|d| from_core(doc, d))
            .collect(),
        DocKind::Script => {
            let Some(a) = ws.analysis(&doc.uri) else {
                return Vec::new();
            };
            let mut v: Vec<Shown> = a
                .core
                .diagnostics
                .iter()
                .map(|d| from_core(doc, d))
                .collect();
            // lints only when the file compiles: a half-written file has enough to say already
            if !a.core.has_errors() {
                v.extend(lints(doc, &a));
            }
            v
        }
    }
}

// ---- code actions --------------------------------------------------------------------------

pub fn code_actions(ws: &Workspace, doc: &Document, range: Span) -> Vec<Json> {
    let mut out = Vec::new();
    let shown = diagnostics(ws, doc);
    let touches = |s: Span| s.start <= range.end && range.start <= s.end;
    for sh in shown.iter().filter(|s| touches(s.span)) {
        for (i, f) in sh.fixes.iter().enumerate() {
            out.push(obj([
                ("title", f.title.clone().into()),
                ("kind", "quickfix".into()),
                ("diagnostics", Json::Arr(vec![sh.json.clone()])),
                ("isPreferred", (i == 0).into()),
                (
                    "edit",
                    obj([(
                        "changes",
                        obj([(
                            doc.uri.as_str(),
                            Json::Arr(f.edits.iter().map(|(s, t)| edit_json(doc, *s, t)).collect()),
                        )]),
                    )]),
                ),
            ]));
        }
    }
    // refactors at the cursor
    if let Some(a) = ws.analysis(&doc.uri) {
        for d in a
            .index
            .defs
            .iter()
            .filter(|d| d.origin == Origin::User && d.kind == DefKind::Export)
        {
            let numeric = d.detail.ends_with(": float") || d.detail.ends_with(": int");
            if numeric
                && touches(d.full)
                && !d
                    .attrs
                    .iter()
                    .any(|x| x.starts_with("@range") || x.starts_with("@was"))
            {
                let at = Span::new(d.full.start, d.full.start);
                out.push(obj([
                    ("title", format!("Add `@range` to `{}`", d.name).into()),
                    ("kind", "refactor".into()),
                    (
                        "edit",
                        obj([(
                            "changes",
                            obj([(
                                doc.uri.as_str(),
                                Json::Arr(vec![edit_json(doc, at, "@range(0, 1) ")]),
                            )]),
                        )]),
                    ),
                ]));
            }
        }
    }
    out
}

// ---- formatting ----------------------------------------------------------------------------

/// The edits that make the document what `gobo fmt` writes: one edit over the lines that differ.
pub fn formatting(doc: &Document) -> Json {
    let Ok(new) = gobo_syntax::fmt::format(&doc.text) else {
        return Json::Null;
    };
    if new == doc.text {
        return Json::Arr(vec![]);
    }
    let (old, nw) = (doc.text.as_bytes(), new.as_bytes());
    let mut p = old.iter().zip(nw).take_while(|(a, b)| a == b).count();
    let mut s = old
        .iter()
        .rev()
        .zip(nw.iter().rev())
        .take(old.len().min(nw.len()) - p)
        .take_while(|(a, b)| a == b)
        .count();
    while p > 0 && !(doc.text.is_char_boundary(p) && new.is_char_boundary(p)) {
        p -= 1;
    }
    while s > 0 && !(doc.text.is_char_boundary(old.len() - s) && new.is_char_boundary(nw.len() - s))
    {
        s -= 1;
    }
    let span = Span::new(p as u32, (old.len() - s) as u32);
    Json::Arr(vec![edit_json(doc, span, &new[p..nw.len() - s])])
}

// ---- coroutines (the static half of the task view) ------------------------------------------

pub fn coroutines(ws: &Workspace, doc: &Document) -> Json {
    let Some(a) = ws.analysis(&doc.uri) else {
        return obj([
            ("uri", doc.uri.clone().into()),
            ("coroutines", Json::Arr(vec![])),
        ]);
    };
    let hir = &a.core.hir;
    let mut list = Vec::new();
    for b in &hir.ecs.behaviours {
        for c in &b.coros {
            let def = a.index.defs.iter().find(|d| {
                d.origin == Origin::User
                    && d.kind == DefKind::CoroMethod
                    && d.name == c.name
                    && d.parent.is_some_and(|p| a.index.defs[p].is_named(&b.name))
            });
            let Some(def) = def else { continue };
            let Some(f) = hir.fns.iter().find(|f| f.name == c.func) else {
                continue;
            };
            let mut sites = gobo_core::coro::suspension_sites(hir, f);
            // the branches of `race` and `all` are separate functions inside the coroutine
            for g in hir.fns.iter().filter(|g| {
                g.branch && g.span.start >= def.full.start && g.span.end <= def.full.end
            }) {
                sites.extend(gobo_core::coro::suspension_sites(hir, g));
            }
            sites.sort_by_key(|s| s.span.start);
            sites.dedup_by_key(|s| (s.span, s.kind));
            let explicit = def.attrs.iter().any(|x| x.starts_with("@reload"));
            list.push(obj([
                ("behaviour", b.name.clone().into()),
                ("name", c.name.clone().into()),
                ("function", c.func.clone().into()),
                ("range", range_json(doc, def.span)),
                ("policy", c.reload.name().into()),
                ("explicit", explicit.into()),
                ("autoStart", c.auto_start.into()),
                (
                    "suspensions",
                    Json::Arr(
                        sites
                            .iter()
                            .filter(|s| s.span.end as usize <= doc.text.len())
                            .map(|s| {
                                let mut o = obj([
                                    ("range", range_json(doc, s.span)),
                                    ("line", (doc.pos(s.span.start).line + 1).into()),
                                    ("kind", s.kind.into()),
                                ]);
                                if let Some(c) = &s.callee {
                                    o.set("callee", c.clone().into());
                                }
                                o
                            })
                            .collect(),
                    ),
                ),
            ]));
        }
    }
    obj([
        ("uri", doc.uri.clone().into()),
        ("coroutines", Json::Arr(list)),
    ])
}
