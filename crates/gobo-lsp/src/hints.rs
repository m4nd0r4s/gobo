//! Inlay hints (inferred types, parameter names, `var` where a method call mutates, the live
//! "waiting" of the task view), signature help and code lenses (the `@reload` policy and the
//! running tasks of a coroutine).
use crate::json::{Json, obj};
use crate::nav::range_json;
use crate::resolve::{DefKind, Origin};
use crate::semantic::FileAnalysis;
use crate::taskview;
use crate::workspace::{Document, Workspace};
use gobo_core::ecs::ReloadPolicy;
use gobo_syntax::Span;
use gobo_syntax::ast::*;

enum Ev<'a> {
    Let(&'a LetStmt),
    Expr(&'a Expr),
}

fn walk_block(b: &Block, f: &mut dyn FnMut(Ev<'_>)) {
    for s in &b.stmts {
        match s {
            Stmt::Let(l) => {
                f(Ev::Let(l));
                walk(&l.init, f);
            }
            Stmt::Expr(e) => walk(e, f),
        }
    }
    if let Some(t) = &b.tail {
        walk(t, f);
    }
}

fn walk(e: &Expr, f: &mut dyn FnMut(Ev<'_>)) {
    f(Ev::Expr(e));
    match &e.kind {
        ExprKind::Interp(parts) => {
            for p in parts {
                if let InterpPart::Expr(x) = p {
                    walk(x, f);
                }
            }
        }
        ExprKind::Unary(_, i)
        | ExprKind::Try(i)
        | ExprKind::MustDiverge(i)
        | ExprKind::Cast(i, _)
        | ExprKind::Field(i, _) => walk(i, f),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
            walk(a, f);
            walk(b, f);
        }
        ExprKind::Assign { lhs, rhs, .. } => {
            walk(lhs, f);
            walk(rhs, f);
        }
        ExprKind::Call { callee, args } => {
            walk(callee, f);
            for a in args {
                walk(&a.expr, f);
            }
        }
        ExprKind::If { cond, then, els } => {
            walk(cond, f);
            walk_block(then, f);
            if let Some(x) = els {
                walk(x, f);
            }
        }
        ExprKind::While { cond, body } => {
            walk(cond, f);
            walk_block(body, f);
        }
        ExprKind::IfLet {
            scrut, then, els, ..
        } => {
            walk(scrut, f);
            walk_block(then, f);
            if let Some(x) = els {
                walk(x, f);
            }
        }
        ExprKind::For { iter, body, .. } => {
            walk(iter, f);
            walk_block(body, f);
        }
        ExprKind::Loop(b) | ExprKind::Block(b) | ExprKind::Concurrent { body: b, .. } => {
            walk_block(b, f)
        }
        ExprKind::Access { base: Some(b), .. } => walk(b, f),
        ExprKind::Return(Some(x)) => walk(x, f),
        ExprKind::StructLit { fields, .. } => fields.iter().for_each(|(_, v)| walk(v, f)),
        ExprKind::List(xs) | ExprKind::Tuple(xs) => xs.iter().for_each(|x| walk(x, f)),
        ExprKind::MapLit(kv) => {
            for (k, v) in kv {
                walk(k, f);
                walk(v, f);
            }
        }
        ExprKind::Match { scrut, arms } => {
            walk(scrut, f);
            for a in arms {
                if let Some(g) = &a.guard {
                    walk(g, f);
                }
                walk(&a.body, f);
            }
        }
        ExprKind::Closure { body, .. } => walk(body, f),
        _ => {}
    }
}

fn walk_module(m: &Module, f: &mut dyn FnMut(Ev<'_>)) {
    for it in &m.items {
        match it {
            Item::Fn(x) | Item::System(x) => walk_block(&x.body, f),
            Item::Impl(i) => i.methods.iter().for_each(|x| walk_block(&x.body, f)),
            Item::Trait(t) => t.methods.iter().for_each(|x| walk_block(&x.body, f)),
            Item::Test(t) => walk_block(&t.body, f),
            Item::Validate(v) => walk_block(&v.body, f),
            Item::Behaviour(b) => {
                b.hooks.iter().for_each(|h| walk_block(&h.body, f));
                b.fns.iter().for_each(|x| walk_block(&x.body, f));
            }
            _ => {}
        }
    }
}

fn hint(
    doc: &Document,
    at: u32,
    label: &str,
    kind: u32,
    pad_left: bool,
    pad_right: bool,
    tip: Option<String>,
) -> Json {
    let mut h = obj([
        ("position", crate::nav::pos_json(doc, at)),
        ("label", label.into()),
        ("kind", kind.into()),
        ("paddingLeft", pad_left.into()),
        ("paddingRight", pad_right.into()),
    ]);
    if let Some(t) = tip {
        h.set("tooltip", t.into());
    }
    h
}

pub fn inlay_hints(ws: &Workspace, doc: &Document, a: &FileAnalysis, range: Span) -> Json {
    let cfg = ws.hints;
    let inside = |o: u32| o >= range.start && o <= range.end;
    let mut out: Vec<Json> = Vec::new();
    let ix = &a.index;
    let ref_at = |span: Span| ix.refs.iter().find(|r| r.span == span).map(|r| r.def);
    walk_module(&doc.parsed.module, &mut |ev| match ev {
        Ev::Let(l) => {
            if cfg.types
                && l.ty.is_none()
                && inside(l.name.span.end)
                && let Some(t) = a.core.trace.locals.iter().find(|t| t.span == l.name.span)
            {
                let name = a.bare_type(&a.core.ty_name(t.ty));
                if !name.contains("error") && name != "()" && name.len() < 60 {
                    out.push(hint(
                        doc,
                        l.name.span.end,
                        &format!(": {name}"),
                        1,
                        false,
                        false,
                        None,
                    ));
                }
            }
        }
        Ev::Expr(e) => {
            let ExprKind::Call { callee, args } = &e.kind else {
                return;
            };
            let def = match &callee.kind {
                ExprKind::Path(_) => ref_at(callee.span),
                ExprKind::Field(_, m) => ref_at(m.span),
                _ => None,
            };
            let Some(def) = def else { return };
            let d = &ix.defs[def];
            if cfg.parameters && d.params.len() > 1 {
                for (arg, (pname, _, _)) in args.iter().zip(&d.params) {
                    let same = matches!(&arg.expr.kind, ExprKind::Path(n) if n == pname);
                    if !same && !arg.var && inside(arg.expr.span.start) && arg.expr.span.start > 0 {
                        out.push(hint(
                            doc,
                            arg.expr.span.start,
                            &format!("{pname}:"),
                            2,
                            false,
                            true,
                            None,
                        ));
                    }
                }
            }
            if cfg.mutation
                && d.mutating
                && let ExprKind::Field(base, _) = &callee.kind
                && matches!(
                    base.kind,
                    ExprKind::Path(_) | ExprKind::Field(..) | ExprKind::Index(..)
                )
                && inside(base.span.start)
            {
                let name = doc
                    .text
                    .get(base.span.start as usize..base.span.end as usize)
                    .unwrap_or("");
                out.push(hint(
                    doc,
                    base.span.start,
                    "var",
                    2,
                    false,
                    true,
                    Some(format!("this call changes `{name}` (`var self`)")),
                ));
            }
            if cfg.suspends && d.coro && inside(e.span.end) {
                out.push(hint(
                    doc,
                    e.span.end,
                    "⏸",
                    1,
                    true,
                    false,
                    Some("may suspend".into()),
                ));
            }
        }
    });
    // the live task view: "waiting at line N" at the end of the line a task is suspended on
    let tv = &ws.tasks;
    if tv.uri.as_deref().is_none_or(|u| u == doc.uri) {
        let mut by_line: std::collections::BTreeMap<u32, Vec<&taskview::TaskEntry>> =
            Default::default();
        for t in &tv.tasks {
            if let Some((_, line)) = t.stack.first() {
                by_line.entry(*line).or_default().push(t);
            }
        }
        for (line, tasks) in by_line {
            let l0 = line.saturating_sub(1);
            if l0 as usize >= doc.lines.line_count() {
                continue;
            }
            let start = doc.lines.line_start(l0);
            let end = doc.lines.line_end(l0, doc.text.len());
            let end = (start as usize
                + doc.text[start as usize..end as usize]
                    .trim_end_matches(['\n', '\r'])
                    .len()) as u32;
            if !inside(end) {
                continue;
            }
            let first = tasks[0];
            let who = first
                .entity
                .clone()
                .unwrap_or_else(|| first.behaviour.clone());
            let more = if tasks.len() > 1 {
                format!(" +{}", tasks.len() - 1)
            } else {
                String::new()
            };
            let state = if first.paused {
                "paused here".to_string()
            } else {
                first.waiting.clone()
            };
            out.push(hint(
                doc,
                end,
                &format!("⏸ {who}{more} · {state}"),
                1,
                true,
                false,
                Some(format!("{} task(s) suspended at line {line}", tasks.len())),
            ));
        }
    }
    Json::Arr(out)
}

// ---- signature help ------------------------------------------------------------------------

pub fn signature_help(ws: &Workspace, doc: &Document, a: &FileAnalysis, offset: u32) -> Json {
    let text = &doc.text;
    let upto = &text[..(offset as usize).min(text.len())];
    // the innermost unclosed `(` and the commas after it
    let (mut depth, mut commas, mut open) = (0i32, 0u32, None);
    for (i, c) in upto
        .bytes()
        .enumerate()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        match c {
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' => {
                if depth == 0 {
                    if c == b'(' {
                        open = Some(i);
                    }
                    break;
                }
                depth -= 1;
            }
            b',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    let Some(open) = open else { return Json::Null };
    let head = upto[..open].trim_end();
    let name_start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == ':')
        .last()
        .map_or(head.len(), |(i, _)| i);
    let name = &head[name_start..];
    if name.is_empty() {
        return Json::Null;
    }
    let ix = &a.index;
    let before_name = head[..name_start].trim_end();
    let def = if before_name.ends_with('.') {
        // a method: the receiver's type decides
        let dot = before_name.len() as u32 - 1;
        let ty = a
            .core
            .trace
            .exprs
            .iter()
            .filter(|(s, _)| s.end == dot && !s.is_empty())
            .max_by_key(|(s, _)| s.len())
            .map(|(_, t)| a.bare_type(&a.core.ty_name(*t)));
        ty.and_then(|t| {
            ix.methods
                .get(&(t.trim_end_matches('?').to_string(), name.to_string()))
                .or_else(|| {
                    crate::complete::method_owner(&t)
                        .and_then(|o| ix.methods.get(&(o.to_string(), name.to_string())))
                })
                .copied()
        })
    } else {
        let span_end = (name_start + name.len()) as u32;
        ix.refs
            .iter()
            .find(|r| r.span.end == span_end && r.span.start as usize <= name_start + name.len())
            .map(|r| r.def)
            .or_else(|| ix.globals.get(name).copied())
            .or_else(|| ix.host_qualified.get(name).copied())
    };
    let _ = ws;
    let Some(def) = def else { return Json::Null };
    let d = &ix.defs[def];
    if !d.kind.is_callable() {
        return Json::Null;
    }
    let short = name.rsplit("::").next().unwrap_or(name);
    let mut label = format!("{}fn {short}(", if d.coro { "coro " } else { "" });
    let mut params = Vec::new();
    for (i, (pn, pt, var)) in d.params.iter().enumerate() {
        if i > 0 {
            label.push_str(", ");
        }
        let text = format!("{}{pn}: {pt}", if *var { "var " } else { "" });
        let start = label.chars().count();
        label.push_str(&text);
        params.push(obj([(
            "label",
            Json::Arr(vec![start.into(), (start + text.chars().count()).into()]),
        )]));
    }
    label.push(')');
    if let Some((_, ret)) = d.detail.rsplit_once(" -> ") {
        label.push_str(&format!(" -> {ret}"));
    }
    let mut sig = obj([("label", label.into()), ("parameters", Json::Arr(params))]);
    if !d.doc.is_empty() {
        sig.set(
            "documentation",
            obj([("kind", "markdown".into()), ("value", d.doc.clone().into())]),
        );
    }
    obj([
        ("signatures", Json::Arr(vec![sig])),
        ("activeSignature", 0u32.into()),
        (
            "activeParameter",
            commas.min(d.params.len().saturating_sub(1) as u32).into(),
        ),
    ])
}

// ---- code lenses ---------------------------------------------------------------------------

pub fn code_lenses(ws: &Workspace, doc: &Document, a: &FileAnalysis) -> Json {
    let mut out = Vec::new();
    for b in &a.core.hir.ecs.behaviours {
        for c in &b.coros {
            let Some(d) = a.index.defs.iter().find(|d| {
                d.origin == Origin::User
                    && d.kind == DefKind::CoroMethod
                    && d.name == c.name
                    && d.parent.is_some_and(|p| a.index.defs[p].is_named(&b.name))
            }) else {
                continue;
            };
            let tasks = ws.tasks.of_coro(&b.name, &c.name);
            let policy = match c.reload {
                ReloadPolicy::Restart => "restarts on reload",
                ReloadPolicy::Finish => "finishes on reload",
                ReloadPolicy::Abort => "aborts on reload",
            };
            let (title, command) = if ws.tasks.tasks.is_empty() {
                (policy.to_string(), "gobo.reloadPolicy")
            } else {
                (
                    format!("{} · {policy} · Show tasks", taskview::summary(&tasks)),
                    "gobo.showTasks",
                )
            };
            out.push(obj([
                (
                    "range",
                    range_json(doc, Span::new(d.full.start, d.span.end)),
                ),
                (
                    "command",
                    obj([
                        ("title", title.into()),
                        ("command", command.into()),
                        (
                            "arguments",
                            Json::Arr(vec![b.name.clone().into(), c.name.clone().into()]),
                        ),
                    ]),
                ),
            ]));
        }
    }
    // above every test: Run test | Debug test (the client runs `gobo test FILE NAME --json`, or
    // launches `gobo dap` with `test: NAME`)
    // in a project a test is `module::name`
    let module = a
        .project
        .as_ref()
        .map(|p| p.files[p.me].module.clone())
        .unwrap_or_default();
    for it in &doc.parsed.module.items {
        let (name, at) = match it {
            gobo_syntax::ast::Item::Test(t) => (t.name.clone(), t.span),
            gobo_syntax::ast::Item::Fn(f) if f.attrs.iter().any(|a| a.name.name == "test") => {
                (f.name.name.clone(), f.name.span)
            }
            _ => continue,
        };
        let name = if module.is_empty() {
            name
        } else {
            format!("{module}::{name}")
        };
        let range = range_json(doc, Span::new(at.start, at.start));
        for (title, command) in [
            ("Run test", "gobo.runTest"),
            ("Debug test", "gobo.debugTest"),
        ] {
            out.push(obj([
                ("range", range.clone()),
                (
                    "command",
                    obj([
                        ("title", title.into()),
                        ("command", command.into()),
                        (
                            "arguments",
                            Json::Arr(vec![doc.uri.clone().into(), name.clone().into()]),
                        ),
                    ]),
                ),
            ]));
        }
    }
    Json::Arr(out)
}
