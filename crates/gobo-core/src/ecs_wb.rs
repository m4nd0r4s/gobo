//! Write-back bindings (L4g): `var g = res<mut Game>()` and `if let Some(t) = e.get<mut C>()`.
//!
//! The binding is a local copy of the value. Every statement that mutates it (an assignment whose
//! target starts at the binding, a method call on it, a `var` argument) is followed by the write
//! of the copy back to the world (`insert_res(g)` / `insert(e, t)`), so an early `return`, a `?`
//! or a `break` never loses a change, and no change is ever made to a copy that is not written.
//! Holding such a copy across a suspension is an error: the copy would be stale on resume.
use gobo_syntax::Span;
use gobo_syntax::ast::*;

/// The name an access path starts at: `g` in `g.a.b[0]`.
pub(crate) fn root_name(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Path(n) => Some(n),
        ExprKind::Field(b, _) | ExprKind::Index(b, _) => root_name(b),
        _ => None,
    }
}

/// Does this statement-level expression change `name` (or hand it out to be changed)?
pub(crate) fn mutates(e: &Expr, name: &str) -> bool {
    match &e.kind {
        ExprKind::Assign { lhs, .. } => root_name(lhs) == Some(name),
        ExprKind::Call { callee, args } => {
            let on_self = match &callee.kind {
                ExprKind::Field(recv, _) => root_name(recv) == Some(name),
                _ => false,
            };
            on_self
                || args
                    .iter()
                    .any(|a| a.var && root_name(&a.expr) == Some(name))
        }
        _ => false,
    }
}

/// The first place in `b` that mutates `name` (anywhere, not only at statement level).
pub(crate) fn first_mutation(b: &Block, name: &str) -> Option<Span> {
    let mut hit = None;
    visit_block(b, &mut |x| {
        if hit.is_none() && mutates(x, name) {
            hit = Some(x.span);
        }
    });
    hit
}

pub(crate) fn visit_block(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in &b.stmts {
        match s {
            Stmt::Let(l) => visit(&l.init, f),
            Stmt::Expr(e) => visit(e, f),
        }
    }
    if let Some(t) = &b.tail {
        visit(t, f);
    }
}

/// Pre-order walk over every expression below `e` (closures included).
pub(crate) fn visit(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &e.kind {
        ExprKind::Interp(parts) => {
            for p in parts {
                if let InterpPart::Expr(x) = p {
                    visit(x, f);
                }
            }
        }
        ExprKind::Unary(_, a)
        | ExprKind::Cast(a, _)
        | ExprKind::Try(a)
        | ExprKind::MustDiverge(a)
        | ExprKind::Field(a, _) => visit(a, f),
        ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
            visit(a, f);
            visit(b, f);
        }
        ExprKind::Assign { lhs, rhs, .. } => {
            visit(lhs, f);
            visit(rhs, f);
        }
        ExprKind::Call { callee, args } => {
            visit(callee, f);
            for a in args {
                visit(&a.expr, f);
            }
        }
        ExprKind::Access { base: Some(b), .. } => visit(b, f),
        ExprKind::If { cond, then, els } => {
            visit(cond, f);
            visit_block(then, f);
            if let Some(x) = els {
                visit(x, f);
            }
        }
        ExprKind::While { cond, body } => {
            visit(cond, f);
            visit_block(body, f);
        }
        ExprKind::IfLet {
            scrut, then, els, ..
        } => {
            visit(scrut, f);
            visit_block(then, f);
            if let Some(x) = els {
                visit(x, f);
            }
        }
        ExprKind::For { iter, body, .. } => {
            visit(iter, f);
            visit_block(body, f);
        }
        ExprKind::Loop(b) | ExprKind::Block(b) => visit_block(b, f),
        ExprKind::Concurrent { body, .. } => visit_block(body, f),
        ExprKind::Return(Some(x)) => visit(x, f),
        ExprKind::StructLit { fields, .. } => {
            for (_, v) in fields {
                visit(v, f);
            }
        }
        ExprKind::List(xs) | ExprKind::Tuple(xs) => {
            for x in xs {
                visit(x, f);
            }
        }
        ExprKind::MapLit(kv) => {
            for (k, v) in kv {
                visit(k, f);
                visit(v, f);
            }
        }
        ExprKind::Match { scrut, arms } => {
            visit(scrut, f);
            for a in arms {
                if let Some(g) = &a.guard {
                    visit(g, f);
                }
                visit(&a.body, f);
            }
        }
        ExprKind::Closure { body, .. } => visit(body, f),
        _ => {}
    }
}

/// Insert `wb()` after every statement of `b` (and of the blocks nested in it) that mutates `name`.
pub(crate) fn instrument_block(b: &mut Block, name: &str, wb: &dyn Fn(Span) -> Expr) {
    let stmts = std::mem::take(&mut b.stmts);
    let mut out = Vec::with_capacity(stmts.len());
    for s in stmts {
        match s {
            Stmt::Let(mut l) => {
                instrument_expr(&mut l.init, name, wb);
                out.push(Stmt::Let(l));
            }
            Stmt::Expr(mut e) => {
                instrument_expr(&mut e, name, wb);
                let m = mutates(&e, name);
                let sp = e.span;
                out.push(Stmt::Expr(e));
                if m {
                    out.push(Stmt::Expr(wb(sp)));
                }
            }
        }
    }
    b.stmts = out;
    if let Some(mut t) = b.tail.take() {
        instrument_expr(&mut t, name, wb);
        if mutates(&t, name) {
            let sp = t.span;
            b.stmts.push(Stmt::Expr(*t));
            b.stmts.push(Stmt::Expr(wb(sp)));
        } else {
            b.tail = Some(t);
        }
    }
}

/// An expression in statement position of an arm or a branch: wrap it in a block when it mutates.
fn instrument_expr(e: &mut Expr, name: &str, wb: &dyn Fn(Span) -> Expr) {
    match &mut e.kind {
        ExprKind::Block(b) | ExprKind::Loop(b) => instrument_block(b, name, wb),
        ExprKind::Concurrent { body, .. } => instrument_block(body, name, wb),
        ExprKind::If { then, els, .. } | ExprKind::IfLet { then, els, .. } => {
            instrument_block(then, name, wb);
            if let Some(x) = els {
                instrument_branch(x, name, wb);
            }
        }
        ExprKind::While { body, .. } | ExprKind::For { body, .. } => {
            instrument_block(body, name, wb)
        }
        ExprKind::Match { arms, .. } => {
            for a in arms {
                instrument_branch(&mut a.body, name, wb);
            }
        }
        _ => {}
    }
}

fn instrument_branch(e: &mut Expr, name: &str, wb: &dyn Fn(Span) -> Expr) {
    instrument_expr(e, name, wb);
    if mutates(e, name) {
        let span = e.span;
        let inner = std::mem::replace(
            e,
            Expr {
                kind: ExprKind::Unit,
                span,
            },
        );
        *e = Expr {
            kind: ExprKind::Block(Block {
                stmts: vec![Stmt::Expr(inner), Stmt::Expr(wb(span))],
                tail: None,
                span,
            }),
            span,
        };
    }
}

/// The first call in `stmts` (or `tail`) that may suspend the task: a `time` wait, a call of a
/// `coro`, or `race`/`all`.
pub(crate) fn first_suspension(
    stmts: &[Stmt],
    tail: &Option<Box<Expr>>,
    waits: &dyn Fn(&str) -> bool,
) -> Option<Span> {
    let mut hit = None;
    let mut f = |x: &Expr| {
        if hit.is_some() {
            return;
        }
        match &x.kind {
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Path(n) = &callee.kind
                    && waits(n.rsplit("::").next().unwrap_or(n))
                {
                    hit = Some(x.span);
                }
            }
            ExprKind::Concurrent { .. } => hit = Some(x.span),
            _ => {}
        }
    };
    for s in stmts {
        match s {
            Stmt::Let(l) => visit(&l.init, &mut f),
            Stmt::Expr(e) => visit(e, &mut f),
        }
    }
    if let Some(t) = tail {
        visit(t, &mut f);
    }
    hit
}

/// A query item that the loop never uses: `for (en, t) in query<Enemy, Transform>()` with no `en`
/// in the body. The component only filters the rows: `query<Transform>(with: Enemy)` says so.
#[derive(Clone, Debug)]
pub struct UnusedQueryItem {
    /// The loop variable and where it is written.
    pub name: String,
    pub span: Span,
    /// The component the item names.
    pub component: String,
}

fn bodies(module: &Module) -> Vec<&Block> {
    let mut out: Vec<&Block> = Vec::new();
    for it in &module.items {
        match it {
            Item::Fn(f) | Item::System(f) => out.push(&f.body),
            Item::Behaviour(b) => {
                out.extend(b.hooks.iter().map(|h| &h.body));
                out.extend(b.fns.iter().map(|f| &f.body));
            }
            Item::Impl(i) => out.extend(i.methods.iter().map(|f| &f.body)),
            _ => {}
        }
    }
    out
}

/// The unused components of the queries of `module` (the names starting with `_` are exempt).
pub fn unused_query_items(module: &Module) -> Vec<UnusedQueryItem> {
    let mut out = Vec::new();
    for b in bodies(module) {
        visit_block(b, &mut |e| {
            let ExprKind::For {
                vars, iter, body, ..
            } = &e.kind
            else {
                return;
            };
            let ExprKind::Query(q) = &iter.kind else {
                return;
            };
            if vars.len() != q.items.len() {
                return;
            }
            for ((v, _), it) in vars.iter().zip(&q.items) {
                let comp = match &it.ty.kind {
                    TypeKind::Named(n) if n != "Entity" => n.clone(),
                    _ => continue,
                };
                if it.mutable || v.name.starts_with('_') {
                    continue;
                }
                let mut used = false;
                visit_block(body, &mut |x| {
                    if matches!(&x.kind, ExprKind::Path(p) if p == &v.name) {
                        used = true;
                    }
                });
                if !used {
                    out.push(UnusedQueryItem {
                        name: v.name.clone(),
                        span: v.span,
                        component: comp,
                    });
                }
            }
        });
    }
    out
}
