//! The coroutine sugar (L3), rewritten before the ECS pass and the checker see the code:
//!
//! * `wait_until(|| cond)` becomes `while not (cond) { yield_frame() }` in place. A closure would
//!   capture `self` by value and see a stale instance on every frame; written inline the
//!   condition reads the live one. (`wait_until(pred)` with a function value still works, it is a
//!   prelude coroutine: the value it was given is what it checks.)
//! * `tween(place, to, secs, ease)` and `tween_from(place, from, to, secs, ease)` animate any
//!   assignable place of `float` or `Vec3` type from its value (or `from`) to `to` in `secs`
//!   seconds, one step per frame, and leave it exactly at `to`. `place` is an ordinary place
//!   expression (`self.entity.pos`, `width`, `self.light.intensity`) and is written every frame,
//!   so it should have no side effects. The language has no named arguments and no field-path
//!   literals, so this is the typed form of `tween(entity, .field, from:, to:, secs, ease)`.
//! * `Ease::InOutCubic` is a variant of the prelude's `Ease` enum (`use math::Ease`); the L4g spelling `ease::in_out_cubic` is gone (`gobo migrate`).
//!
//! The pass only visits the user's items (the prelude is already written in plain Gobo).
use gobo_syntax::Span;
use gobo_syntax::ast::*;

struct Sugar {
    n: u32,
    /// The `@state enum`s of the program (see [`crate::state`]).
    states: Vec<crate::state::StateInfo>,
    diags: Vec<gobo_syntax::Diagnostic>,
}

fn ident(name: &str, span: Span) -> Ident {
    Ident {
        name: name.to_string(),
        span,
    }
}
fn path(name: &str, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Path(name.to_string()),
        span,
    }
}
fn call(name: &str, args: Vec<Expr>, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Call {
            callee: Box::new(path(name, span)),
            args: args
                .into_iter()
                .map(|expr| Arg { var: false, expr })
                .collect(),
        },
        span,
    }
}
fn bin(op: BinOp, a: Expr, b: Expr, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Binary(op, Box::new(a), Box::new(b)),
        span,
    }
}
fn let_(name: &str, mutable: bool, init: Expr, span: Span) -> Stmt {
    Stmt::Let(LetStmt {
        mutable,
        name: ident(name, span),
        ty: None,
        init,
        span,
    })
}
fn assign(lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Assign {
            op: None,
            lhs: Box::new(lhs),
            rhs: Box::new(rhs),
        },
        span,
    }
}
fn block_expr(stmts: Vec<Stmt>, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Block(Block {
            stmts,
            tail: None,
            span,
        }),
        span,
    }
}

impl Sugar {
    fn block(&mut self, b: &mut Block) {
        for s in &mut b.stmts {
            match s {
                Stmt::Let(l) => {
                    if let Some(TypeExpr {
                        kind: TypeKind::Named(t),
                        ..
                    }) = &l.ty
                    {
                        self.pin_current(&mut l.init, t);
                    }
                    self.expr(&mut l.init)
                }
                Stmt::Expr(e) => self.expr(e),
            }
        }
        if let Some(t) = &mut b.tail {
            self.expr(t);
        }
    }

    /// `state::current()` where the context names the enum: `E::current()`.
    fn pin_current(&self, e: &mut Expr, owner: &str) {
        if let ExprKind::Call { callee, args } = &mut e.kind
            && args.is_empty()
            && matches!(&callee.kind, ExprKind::Path(p) if p == "state::current")
            && let Some(i) = crate::state::resolve(&self.states, owner)
        {
            callee.kind = ExprKind::Path(format!("{}::current", self.states[i].name));
        }
    }

    /// The enum an expected type (`GameState`) or a comparison names, pinning `state::current()`.
    fn pin_contexts(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Binary(BinOp::Eq | BinOp::Ne, a, b) => {
                if let Some(o) = gobo_syntax::statepat::expr_owner(b) {
                    self.pin_current(a, &o);
                }
                if let Some(o) = gobo_syntax::statepat::expr_owner(a) {
                    self.pin_current(b, &o);
                }
            }
            ExprKind::Match { scrut, arms } => {
                let owner = arms
                    .iter()
                    .find_map(|a| gobo_syntax::statepat::owner(&a.pat));
                if let Some(o) = owner {
                    self.pin_current(scrut, &o);
                }
            }
            _ => {}
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        if !self.states.is_empty() {
            self.pin_contexts(e);
        }
        // children first, so a `tween` inside a branch of a `race` is rewritten too
        self.children(e);
        let span = e.span;
        let mut repl: Option<Expr> = None;
        match &mut e.kind {
            ExprKind::Path(_) => {}
            ExprKind::Call { callee, args } => {
                let ExprKind::Path(name) = &callee.kind else {
                    return;
                };
                if name.starts_with("state::")
                    && let Some(r) = crate::state::rewrite_call(
                        &self.states,
                        name,
                        args,
                        span,
                        None,
                        &mut self.diags,
                    )
                {
                    match r {
                        Ok(crate::state::Rewrite::Callee(p)) => callee.kind = ExprKind::Path(p),
                        Ok(crate::state::Rewrite::Expr(x)) => *e = x,
                        Err(m) => {
                            self.diags
                                .push(gobo_syntax::Diagnostic::error("E0290", m, callee.span))
                        }
                    }
                    return;
                }
                match (name.as_str(), args.len()) {
                    ("wait_until", 1) => {
                        let a = &args[0].expr;
                        if let ExprKind::Closure { params, body, .. } = &a.kind
                            && params.is_empty()
                        {
                            let cond = (**body).clone();
                            let not = Expr {
                                kind: ExprKind::Unary(UnOp::Not, Box::new(cond)),
                                span,
                            };
                            let step = Stmt::Expr(call("yield_frame", vec![], span));
                            repl = Some(Expr {
                                kind: ExprKind::While {
                                    cond: Box::new(not),
                                    body: Block {
                                        stmts: vec![step],
                                        tail: None,
                                        span,
                                    },
                                },
                                span,
                            });
                        }
                    }
                    ("tween", 4) | ("tween_from", 5) => {
                        let from_given = name == "tween_from";
                        let mut it = args.drain(..).map(|a| a.expr);
                        let place = it.next().unwrap();
                        let from = if from_given { it.next() } else { None };
                        let (to, secs, ease) =
                            (it.next().unwrap(), it.next().unwrap(), it.next().unwrap());
                        repl = Some(self.tween(place, from, to, secs, ease, span));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if let Some(r) = repl {
            *e = r;
        }
    }

    /// The loop a `tween` stands for.
    fn tween(
        &mut self,
        place: Expr,
        from: Option<Expr>,
        to: Expr,
        secs: Expr,
        ease: Expr,
        span: Span,
    ) -> Expr {
        self.n += 1;
        let n = self.n;
        let (f, t, s, k, e) = (
            format!("$tw{n}_from"),
            format!("$tw{n}_to"),
            format!("$tw{n}_secs"),
            format!("$tw{n}_t"),
            format!("$tw{n}_ease"),
        );
        let from = from.unwrap_or_else(|| place.clone());
        // place = from + (to - from) * ease_apply(ease, t / secs)
        let lerp = |frac: Expr| {
            bin(
                BinOp::Add,
                path(&f, span),
                bin(
                    BinOp::Mul,
                    bin(BinOp::Sub, path(&t, span), path(&f, span), span),
                    frac,
                    span,
                ),
                span,
            )
        };
        let eased = call(
            "ease_apply",
            vec![
                path(&e, span),
                bin(BinOp::Div, path(&k, span), path(&s, span), span),
            ],
            span,
        );
        let advance = assign(
            path(&k, span),
            call(
                "math::min",
                vec![
                    bin(
                        BinOp::Add,
                        path(&k, span),
                        call("next_frame", vec![], span),
                        span,
                    ),
                    path(&s, span),
                ],
                span,
            ),
            span,
        );
        let body = Block {
            stmts: vec![
                Stmt::Expr(advance),
                Stmt::Expr(assign(place.clone(), lerp(eased), span)),
            ],
            tail: None,
            span,
        };
        let looped = Expr {
            kind: ExprKind::While {
                cond: Box::new(bin(BinOp::Lt, path(&k, span), path(&s, span), span)),
                body,
            },
            span,
        };
        let zero = Expr {
            kind: ExprKind::Float(0.0),
            span,
        };
        block_expr(
            vec![
                let_(&f, false, from, span),
                let_(&t, false, to, span),
                let_(&s, false, secs, span),
                let_(&e, false, ease, span),
                let_(&k, true, zero, span),
                Stmt::Expr(assign(place.clone(), path(&f, span), span)),
                Stmt::Expr(looped),
                // end exactly on the target, whatever the easing
                Stmt::Expr(assign(place, path(&t, span), span)),
            ],
            span,
        )
    }

    fn children(&mut self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Interp(parts) => {
                for p in parts {
                    if let InterpPart::Expr(x) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Unary(_, a)
            | ExprKind::Cast(a, _)
            | ExprKind::Try(a)
            | ExprKind::Field(a, _)
            | ExprKind::MustDiverge(a) => self.expr(a),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Range(a, b, _) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Assign { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                // a function name is never rewritten as a value
                if !matches!(callee.kind, ExprKind::Path(_)) {
                    self.expr(callee);
                }
                for a in args {
                    self.expr(&mut a.expr);
                }
            }
            ExprKind::If { cond, then, els } => {
                self.expr(cond);
                self.block(then);
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::IfLet {
                scrut, then, els, ..
            } => {
                self.expr(scrut);
                self.block(then);
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::For { iter, body, .. } => {
                self.expr(iter);
                self.block(body);
            }
            ExprKind::Loop(b) | ExprKind::Block(b) => self.block(b),
            ExprKind::Concurrent { body, .. } => self.block(body),
            ExprKind::Access { base, .. } => {
                if let Some(b) = base {
                    self.expr(b);
                }
            }
            ExprKind::Return(Some(x)) => self.expr(x),
            ExprKind::StructLit { fields, .. } => {
                for (_, v) in fields {
                    self.expr(v);
                }
            }
            ExprKind::List(xs) | ExprKind::Tuple(xs) => {
                for x in xs {
                    self.expr(x);
                }
            }
            ExprKind::MapLit(kv) => {
                for (k, v) in kv {
                    self.expr(k);
                    self.expr(v);
                }
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut);
                for a in arms {
                    if let Some(g) = &mut a.guard {
                        self.expr(g);
                    }
                    self.expr(&mut a.body);
                }
            }
            ExprKind::Closure { body, .. } => self.expr(body),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Path(_)
            | ExprKind::Unit
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Return(None)
            | ExprKind::Query(_)
            | ExprKind::Removed(_)
            | ExprKind::Error => {}
        }
    }

    fn fn_decl(&mut self, f: &mut FnDecl) {
        // a function that returns a state enum: `fn now() -> GameState { state::current() }`
        if let Some(TypeExpr {
            kind: TypeKind::Named(t),
            ..
        }) = &f.ret
            && let Some(tail) = &mut f.body.tail
        {
            self.pin_current(tail, &t.clone());
        }
        self.block(&mut f.body);
    }
}

/// Apply the sugar to every item after the first `skip` (the prelude).
pub fn apply(
    module: &mut Module,
    skip: usize,
    generated_from: u32,
) -> Vec<gobo_syntax::Diagnostic> {
    let (states, diags) = crate::state::collect_checked(module, skip);
    let mut s = Sugar {
        n: 0,
        states,
        diags,
    };
    for it in module.items.iter_mut().skip(skip) {
        match it {
            Item::Fn(f) | Item::System(f) => s.fn_decl(f),
            Item::Impl(i) => i.methods.iter_mut().for_each(|f| s.fn_decl(f)),
            Item::Test(t) => s.block(&mut t.body),
            Item::Validate(v) => s.block(&mut v.body),
            Item::Behaviour(b) => {
                for h in &mut b.hooks {
                    s.block(&mut h.body);
                }
                b.fns.iter_mut().for_each(|f| s.fn_decl(f));
            }
            _ => {}
        }
    }
    if !s.states.is_empty() {
        let items = crate::state::generate(&s.states, generated_from);
        module.items.extend(items);
    }
    s.diags
}
