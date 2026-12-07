//! `may_yield`: which functions can suspend (L3).
//!
//! A function **may yield** when it is declared `coro`, calls `wait`, `wait_frames`,
//! `yield_frame`, contains a `race` or `all`, or calls a function that may yield. There is no
//! `async` colouring: a plain `fn` that waits is simply inferred to be a coroutine. What must
//! **not** yield is checked here, with the call chain in the message:
//!
//! * hooks (`on update`, `on event`, ..) and `system`s run to completion in one VM entry;
//! * `validate` functions and `@test` functions (a test may be `@test coro`);
//! * closures: `wait_until(|| ..)` and `animate(.., |k| ..)` call them every frame, so a closure
//!   body is plain code. (The branches of a `race` are closures that *are* tasks.)
use crate::ecs::EcsInfo;
use crate::hir::*;
use gobo_syntax::{Diagnostic, Span};
use std::collections::HashSet;

/// What a function body does that matters here: the first span where it suspends directly, and
/// the functions it calls (with the span of the call).
#[derive(Default)]
struct Facts {
    direct: Option<(Span, &'static str)>,
    calls: Vec<(FnId, Span)>,
}

fn walk(e: &HExpr, f: &mut Facts) {
    match &e.kind {
        HKind::Call(Callee::Intrinsic(i), args) => {
            if i.suspends() && f.direct.is_none() {
                f.direct = Some((
                    e.span,
                    match i {
                        Intrinsic::Wait => "wait",
                        Intrinsic::WaitFrames => "wait_frames",
                        _ => "yield_frame",
                    },
                ));
            }
            for a in args {
                walk(&a.expr, f);
            }
        }
        HKind::Call(Callee::Fn(id), args) => {
            f.calls.push((*id, e.span));
            for a in args {
                walk(&a.expr, f);
            }
        }
        HKind::Concurrent { branches, .. } => {
            if f.direct.is_none() {
                f.direct = Some((e.span, "race/all"));
            }
            // the branches are separate functions (closures): their captures are evaluated here
            for b in branches {
                each_child(b, &mut |c| walk(c, f));
            }
        }
        _ => each_child(e, &mut |c| walk(c, f)),
    }
}

/// Call `f` on every direct sub-expression of `e` (the shapes the checker produces).
fn each_child(e: &HExpr, f: &mut dyn FnMut(&HExpr)) {
    match &e.kind {
        HKind::Int(_)
        | HKind::Float(_)
        | HKind::Bool(_)
        | HKind::Unit
        | HKind::Local(_)
        | HKind::Str(_)
        | HKind::None
        | HKind::Break
        | HKind::Continue
        | HKind::SetNew
        | HKind::Fail(_)
        | HKind::Error => {}
        HKind::Field(b, _)
        | HKind::HField { base: b, .. }
        | HKind::Some(b)
        | HKind::IsSome(b)
        | HKind::Unwrap(b)
        | HKind::ToStr(b)
        | HKind::Comp(b, _)
        | HKind::Unary(_, b)
        | HKind::Cast(b)
        | HKind::ListLen(b)
        | HKind::StrLen(b)
        | HKind::MapLen(b)
        | HKind::MapKeys(b)
        | HKind::MapValues(b)
        | HKind::Panic(b) => f(b),
        HKind::Coalesce(a, b)
        | HKind::Binary(_, a, b)
        | HKind::Index(a, b)
        | HKind::MapGet(a, b)
        | HKind::MapHas(a, b) => {
            f(a);
            f(b);
        }
        HKind::IfLet {
            scrut, then, els, ..
        } => {
            f(scrut);
            f(then);
            if let Some(x) = els {
                f(x);
            }
        }
        HKind::Call(_, args) => args.iter().for_each(|a| f(&a.expr)),
        HKind::If(c, t, e2) => {
            f(c);
            f(t);
            if let Some(x) = e2 {
                f(x);
            }
        }
        HKind::While(c, b, s) => {
            f(c);
            f(b);
            if let Some(x) = s {
                f(x);
            }
        }
        HKind::Block(stmts, tail) => {
            for s in stmts {
                match s {
                    HStmt::Let(_, x) | HStmt::Expr(x) => f(x),
                }
            }
            if let Some(t) = tail {
                f(t);
            }
        }
        HKind::Return(v) => {
            if let Some(x) = v {
                f(x);
            }
        }
        HKind::Assign(p, v) => {
            place_children(p, f);
            f(v);
        }
        HKind::StructLit(_, fields) => fields.iter().for_each(|(_, x)| f(x)),
        HKind::List(xs) | HKind::StrOp(_, xs) => xs.iter().for_each(f),
        HKind::ListPush(p, v) | HKind::ListTrunc(p, v) => {
            place_children(p, f);
            f(v);
        }
        HKind::Match { scrut, arms } => {
            f(scrut);
            for a in arms {
                if let Some(g) = &a.guard {
                    f(g);
                }
                f(&a.body);
            }
        }
        HKind::EnumNew { fields, .. } => fields.iter().for_each(|(_, x)| f(x)),
        HKind::Closure { caps, .. } => caps.iter().for_each(|(_, _, x)| f(x)),
        HKind::CallClosure(c, args) => {
            f(c);
            args.iter().for_each(f);
        }
        HKind::Concurrent { branches, .. } => branches.iter().for_each(f),
        HKind::MapLit(entries) => entries.iter().for_each(|(k, v)| {
            f(k);
            f(v);
        }),
        HKind::MapInsert(p, k, v) => {
            place_children(p, f);
            f(k);
            if let Some(x) = v {
                f(x);
            }
        }
        HKind::MapRemove(p, k) => {
            place_children(p, f);
            f(k);
        }
    }
}

fn place_children(p: &Place, f: &mut dyn FnMut(&HExpr)) {
    for s in &p.steps {
        if let Step::Index(i, _) = s {
            f(i);
        }
    }
}

/// Infer `may_yield` for every function and report the ones that must not yield.
pub fn analyze(hir: &mut Hir, info: &EcsInfo) -> Vec<Diagnostic> {
    let n = hir.fns.len();
    let facts: Vec<Facts> = hir
        .fns
        .iter()
        .map(|f| {
            let mut x = Facts::default();
            walk(&f.body, &mut x);
            x
        })
        .collect();
    let mut yields: Vec<bool> = hir.fns.iter().map(|f| f.coro).collect();
    for (i, x) in facts.iter().enumerate() {
        if x.direct.is_some() {
            yields[i] = true;
        }
    }
    // a function that calls one that may yield may yield; iterate to the fixed point
    loop {
        let mut changed = false;
        for i in 0..n {
            if !yields[i]
                && facts[i]
                    .calls
                    .iter()
                    .any(|(c, _)| yields.get(*c as usize).copied().unwrap_or(false))
            {
                yields[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // what must not yield, and what to call it in the message
    let mut hook_names: HashSet<&str> = HashSet::new();
    for b in &info.behaviours {
        for h in &b.hooks {
            hook_names.insert(h.func.as_str());
        }
    }
    let system_names: HashSet<&str> = info.systems.iter().map(|s| s.name.as_str()).collect();
    let mut diags = Vec::new();
    let mut unmarked: Vec<usize> = Vec::new();
    for (i, f) in hir.fns.iter().enumerate() {
        if !yields[i] || f.branch {
            continue;
        }
        let what = if hook_names.contains(f.name.as_str()) {
            let hook = f.name.rsplit("::").next().unwrap_or(&f.name);
            let hook = hook.split('$').next().unwrap_or(hook);
            Some(format!("`{}`", hook.replacen("on_", "on ", 1)))
        } else if system_names.contains(f.name.as_str()) {
            Some(format!("the system `{}`", f.name))
        } else if f.validate_of.is_some() {
            Some("a `validate` function".to_string())
        } else if f.attrs.test && !f.coro {
            Some("a `@test` function".to_string())
        } else if f.closure_sig.is_some() {
            Some("a closure".to_string())
        } else {
            None
        };
        let Some(what) = what else {
            // an ordinary function: it must say so (the rule of L4i: no inference of `coro`)
            if !f.coro && f.closure_sig.is_none() && i >= hir.prelude_fns && f.fn_kw != 0 {
                unmarked.push(i);
            }
            continue;
        };
        // the first reason: a direct suspension, or a call to a function that may yield
        let (span, culprit) = match facts[i].direct {
            Some((s, name)) => (s, format!("`{name}` suspends")),
            None => {
                let (c, s) = facts[i]
                    .calls
                    .iter()
                    .find(|(c, _)| yields.get(*c as usize).copied().unwrap_or(false))
                    .copied()
                    .unwrap_or((0, f.span));
                let cname = hir.fns.get(c as usize).map_or("?", |g| g.name.as_str());
                let cname = cname.rsplit("::").next().unwrap_or(cname);
                (s, format!("`{cname}` can suspend"))
            }
        };
        let help = if f.closure_sig.is_some() {
            "a closure body is plain code (it runs every time it is called); put the waiting in the coroutine that calls it"
        } else {
            "hooks run to completion in one frame: start a coroutine instead (`coro run()` runs after `on start` and may `wait`)"
        };
        let mut d = Diagnostic::error("E0230", format!("{what} cannot wait: {culprit}"), span)
            .with_help(help);
        // the call chain, one label per hop (the related locations of the editor): the hook
        // calls `a`; `a` calls `b`; `b` suspends here
        if facts[i].direct.is_none() {
            let name_of = |c: FnId| {
                let n = hir.fns.get(c as usize).map_or("?", |g| g.name.as_str());
                n.rsplit("::").next().unwrap_or(n).to_string()
            };
            let user = |c: FnId| (c as usize) >= hir.prelude_fns && (c as usize) < hir.fns.len();
            let first = facts[i]
                .calls
                .iter()
                .find(|(c, _)| yields.get(*c as usize).copied().unwrap_or(false))
                .map(|(c, _)| *c);
            let mut seen = HashSet::new();
            let mut cur = first;
            while let Some(c) = cur {
                if !seen.insert(c) || !user(c) {
                    break;
                }
                let me = name_of(c);
                if let Some((sp, what)) = facts[c as usize].direct {
                    d = d.with_label(sp, format!("`{me}` suspends here (`{what}`)"));
                    break;
                }
                let next = facts[c as usize]
                    .calls
                    .iter()
                    .find(|(n, _)| yields.get(*n as usize).copied().unwrap_or(false))
                    .copied();
                match next {
                    Some((n, sp)) => {
                        d = d.with_label(
                            sp,
                            format!("`{me}` calls `{}`, which can suspend", name_of(n)),
                        );
                        cur = Some(n);
                    }
                    None => {
                        // declared `coro` without a suspension of its own
                        d = d.with_label(
                            hir.fns[c as usize].span,
                            format!("`{me}` is declared `coro`"),
                        );
                        break;
                    }
                }
            }
        }
        diags.push(d);
    }
    // E0232: a function that can suspend is declared `coro`. One diagnostic per function; the
    // fix writes the marker. (A hook, system, closure or validator that waits is E0230 above.)
    for i in unmarked {
        let f = &hir.fns[i];
        let me = f.name.rsplit("::").next().unwrap_or(&f.name);
        let (what, label) = match facts[i].direct {
            Some((s, name)) => (
                format!("`{name}` suspends"),
                (s, format!("`{name}` suspends here")),
            ),
            None => {
                let (c, s) = facts[i]
                    .calls
                    .iter()
                    .find(|(c, _)| yields.get(*c as usize).copied().unwrap_or(false))
                    .copied()
                    .unwrap_or((0, f.span));
                let cname = hir.fns.get(c as usize).map_or("?", |g| g.name.as_str());
                let cname = cname.rsplit("::").next().unwrap_or(cname);
                (
                    format!("it calls `{cname}`, which can suspend"),
                    (s, format!("`{cname}` can suspend")),
                )
            }
        };
        let at = Span::new(f.fn_kw, f.fn_kw);
        let d = Diagnostic::error(
            "E0232",
            format!("`{me}` can suspend ({what}) but is not declared `coro`"),
            f.name_span,
        )
        .with_label(label.0, label.1)
        .with_help("a function that can wait says so: write `coro fn`, and so does every function that calls it")
        .with_fix(format!("Declare `{me}` as `coro`"), vec![(at, "coro ".to_string())]);
        diags.push(d);
    }
    for (f, y) in hir.fns.iter_mut().zip(yields) {
        f.may_yield = y;
    }
    diags
}

/// A place where a function can suspend: for the editor's task view ("waiting at line N") and the
/// debugger's resume points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub span: Span,
    /// `wait`, `wait_frames`, `yield_frame`, `race`, `all`, or `call` (a call of a function that
    /// may suspend, with its name in `callee`).
    pub kind: &'static str,
    pub callee: Option<String>,
}

/// Every suspension site in the body of `f`, in source order.
pub fn suspension_sites(hir: &Hir, f: &HirFn) -> Vec<Site> {
    fn go(hir: &Hir, e: &HExpr, out: &mut Vec<Site>) {
        match &e.kind {
            HKind::Call(Callee::Intrinsic(i), _) if i.suspends() => out.push(Site {
                span: e.span,
                kind: match i {
                    Intrinsic::Wait => "wait",
                    Intrinsic::WaitFrames => "wait_frames",
                    _ => "yield_frame",
                },
                callee: None,
            }),
            HKind::Call(Callee::Fn(id), _)
                if hir.fns.get(*id as usize).is_some_and(|g| g.may_yield) =>
            {
                out.push(Site {
                    span: e.span,
                    kind: "call",
                    callee: hir.fns.get(*id as usize).map(|g| g.name.clone()),
                })
            }
            HKind::Concurrent { race, .. } => out.push(Site {
                span: e.span,
                kind: if *race { "race" } else { "all" },
                callee: None,
            }),
            _ => {}
        }
        if let HKind::Concurrent { branches, .. } = &e.kind {
            for b in branches {
                each_child(b, &mut |c| go(hir, c, out));
            }
        } else {
            each_child(e, &mut |c| go(hir, c, out));
        }
    }
    let mut out = Vec::new();
    go(hir, &f.body, &mut out);
    out.sort_by_key(|s| s.span.start);
    out.dedup_by_key(|s| (s.span, s.kind));
    out
}
