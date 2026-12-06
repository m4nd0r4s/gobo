//! Closures: `|x, y| x + y`, `|x: int| -> int { .. }` and calls of closure values.
//!
//! A closure is an object: the id of its function, then the values it captured, **copied when the
//! closure is created** (capture by value; a `var` captured is a copy, and assigning to it inside
//! the closure is an error). Its body is a function whose first parameter is that object; the
//! captures are read back out of it at entry. A closure value is called through its type
//! (`fn(A, B) -> R`), so the callee's signature is known statically; the VM re-checks it when the
//! call happens (the AOT note: an indirect call through a typed function table).
use super::*;

impl Checker<'_> {
    pub(super) fn closure_expr(
        &mut self,
        params: &[ast::ClosureParam],
        ret_ann: Option<&ast::TypeExpr>,
        body: &ast::Expr,
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let exp_sig = match expect {
            Some(Ty::Fn(i)) => self.tab.fn_sig(i).cloned(),
            _ => None,
        };
        if let Some(s) = &exp_sig
            && s.params.len() != params.len()
        {
            self.err(Diagnostic::error(
                "E0198",
                format!(
                    "this closure takes {} parameter(s) but {} are expected here",
                    params.len(),
                    s.params.len()
                ),
                span,
            ));
            return hx(Ty::Error, HKind::Error, span);
        }
        let mut ptys: Vec<Ty> = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = match (&p.ty, &exp_sig) {
                (Some(t), _) => self.resolve_type(t),
                (None, Some(s)) => s.params[i],
                (None, None) => {
                    self.err(
                        Diagnostic::error(
                            "E0191",
                            format!(
                                "cannot infer the type of the closure parameter `{}`",
                                p.name.name
                            ),
                            p.name.span,
                        )
                        .with_help(format!("annotate it: `|{}: int| ..`", p.name.name)),
                    );
                    Ty::Error
                }
            };
            ptys.push(t);
        }
        let ret_ty: Option<Ty> = ret_ann
            .map(|t| self.resolve_type(t))
            .or(exp_sig.as_ref().map(|s| s.ret).filter(|r| *r != Ty::Error));
        // the closure body is checked in a fresh function context
        let mut fresh = FnCtx::default();
        self.swap_ctx(&mut fresh);
        self.ctxs.push(fresh);
        let env = self.hidden("$env", Ty::Unit, false);
        let mut locals: Vec<LocalId> = Vec::new();
        for (p, t) in params.iter().zip(&ptys) {
            locals.push(self.declare(&p.name.name, *t, false, p.name.span));
        }
        self.ret = ret_ty.unwrap_or(Ty::Error);
        let mut body_h = self.expr(body, ret_ty);
        let ret = match ret_ty {
            Some(t) => {
                body_h = self.coerce(body_h, t, "closure body");
                t
            }
            None => match body_h.ty {
                Ty::Never | Ty::NoneLit => Ty::Unit,
                t => t,
            },
        };
        // back in the enclosing function
        let mut child = self.ctxs.pop().unwrap();
        self.swap_ctx(&mut child);
        let caps = std::mem::take(&mut child.caps);
        let mut child_locals = std::mem::take(&mut child.locals);
        if ptys.contains(&Ty::Error) || ret == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        let fn_ty = self.tab.fn_ty(ptys.clone(), ret);
        let Ty::Fn(sig_ix) = fn_ty else {
            unreachable!()
        };
        child_locals[env as usize].ty = fn_ty;
        // the closure object: word 0 of its prim words is the function id, then the captures
        let (mut nrc, mut nprim) = (0u16, 1u16);
        let mut prologue: Vec<HStmt> = Vec::new();
        let mut cap_vals: Vec<(bool, u16, HExpr)> = Vec::new();
        for c in &caps {
            let ty = child_locals[c.inner as usize].ty;
            let (is_rc, w) = {
                let t = self.tys();
                (t.is_rc(ty), t.width(ty))
            };
            let idx = if is_rc {
                nrc += 1;
                nrc - 1
            } else {
                nprim += w;
                nprim - w
            };
            prologue.push(HStmt::Let(
                c.inner,
                hx(
                    ty,
                    HKind::HField {
                        base: Box::new(hx(fn_ty, HKind::Local(env), span)),
                        idx,
                        rc: is_rc,
                    },
                    span,
                ),
            ));
            cap_vals.push((is_rc, idx, hx(ty, HKind::Local(c.outer), span)));
        }
        if nrc > 255 || nprim > 255 {
            self.err(Diagnostic::error(
                "E0121",
                "this closure captures too many values",
                span,
            ));
        }
        let body_span = body_h.span;
        let full_body = hx(
            ret,
            HKind::Block(prologue, Some(Box::new(body_h))),
            body_span,
        );
        let mut fparams = vec![HirParam {
            local: env,
            var: false,
        }];
        fparams.extend(locals.into_iter().map(|l| HirParam {
            local: l,
            var: false,
        }));
        self.closure_count += 1;
        let hf = HirFn {
            name: format!("closure#{}", self.closure_count),
            params: fparams,
            ret,
            locals: child_locals,
            body: full_body,
            span,
            doc: String::new(),
            attrs: FnAttrs::default(),
            validate_of: None,
            closure_sig: Some(sig_ix),
        };
        let fid = self.fn_sigs.len() as u32;
        let mut sig_params = vec![(fn_ty, false)];
        sig_params.extend(ptys.iter().map(|t| (*t, false)));
        self.fn_sigs.push(FnSig {
            params: sig_params,
            ret,
            span,
        });
        self.extra_fns.push((fid, hf));
        hx(
            fn_ty,
            HKind::Closure {
                fid,
                nrc,
                nprim,
                caps: cap_vals,
            },
            span,
        )
    }

    /// Call a value of closure type.
    pub(super) fn call_value(&mut self, f: HExpr, args: &[ast::Arg], span: Span) -> HExpr {
        let Ty::Fn(i) = f.ty else {
            return hx(Ty::Error, HKind::Error, span);
        };
        let sig = self.tab.fn_sig(i).cloned().unwrap();
        if args.len() != sig.params.len() {
            self.arity_error("closure", sig.params.len(), args.len(), span, None);
            for a in args {
                self.expr(&a.expr, None);
            }
            return hx(sig.ret, HKind::Error, span);
        }
        let hs = self.plain_args(args, &sig.params);
        hx(sig.ret, HKind::CallClosure(Box::new(f), hs), span)
    }
}
