//! `Map<K, V>` and `Set<T>`: types, literals, methods, indexing and iteration.
//!
//! Both keep their entries in **insertion order** (iteration order never depends on a hash), are
//! copy-on-write like lists, and take keys of `int`, `bool`, `string`, an enum without data,
//! `Entity` or `Asset<..>` (the `Hash` trait). Map values are one slot or a heap value; a value
//! wider than a slot (`Vec3`, a flat struct) is boxed by the compiler.
use super::*;

impl Checker<'_> {
    /// The type `Map<K, V>`; reports keys that cannot be hashed.
    pub(super) fn map_ty(&mut self, k: Ty, v: Ty, span: Span) -> Ty {
        if k == Ty::Error || v == Ty::Error {
            return Ty::Error;
        }
        if !self.satisfies("Hash", k) {
            self.bad_key(k, span);
            return Ty::Error;
        }
        if matches!(v, Ty::Unit | Ty::Never) {
            self.err(Diagnostic::error("E0128", "a map cannot hold `()`", span));
            return Ty::Error;
        }
        self.tab.map(k, v)
    }

    pub(super) fn set_ty(&mut self, t: Ty, span: Span) -> Ty {
        if t == Ty::Error {
            return Ty::Error;
        }
        if !self.satisfies("Hash", t) {
            self.bad_key(t, span);
            return Ty::Error;
        }
        self.tab.set(t)
    }

    fn bad_key(&mut self, k: Ty, span: Span) {
        let n = self.ty_name(k);
        self.err(
            Diagnostic::error(
                "E0200",
                format!("`{n}` cannot be a map key or set element"),
                span,
            )
            .with_help(
                "keys are `int`, `bool`, `string`, an enum without data, `Entity` or `Asset<..>`",
            ),
        );
    }

    /// `{ k: v, .. }`
    pub(super) fn map_lit(
        &mut self,
        entries: &[(ast::Expr, ast::Expr)],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let (mut kt, mut vt) = match expect {
            Some(Ty::Map(i)) => {
                let (k, v) = self.tab.map_kv(i);
                (Some(k), Some(v))
            }
            _ => (None, None),
        };
        let mut hs: Vec<(HExpr, HExpr)> = Vec::new();
        for (k, v) in entries {
            let hk = self.expr(k, kt);
            if kt.is_none() && !matches!(hk.ty, Ty::Error | Ty::NoneLit) {
                kt = Some(hk.ty);
            }
            let hk = match kt {
                Some(t) => self.coerce(hk, t, "map key"),
                None => hk,
            };
            let hv = self.expr(v, vt);
            if vt.is_none() && !matches!(hv.ty, Ty::Error | Ty::NoneLit) {
                vt = Some(hv.ty);
            }
            let hv = match vt {
                Some(t) => self.coerce(hv, t, "map value"),
                None => hv,
            };
            hs.push((hk, hv));
        }
        let (Some(k), Some(v)) = (kt, vt) else {
            self.err(
                Diagnostic::error("E0141", "cannot infer the types of this map", span)
                    .with_help("annotate it: `let m: Map<string, int> = {}`"),
            );
            return hx(Ty::Error, HKind::Error, span);
        };
        let ty = self.map_ty(k, v, span);
        if ty == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        hx(ty, HKind::MapLit(hs), span)
    }

    /// An empty `{}` where a map or a set is expected.
    pub(super) fn empty_collection(&mut self, want: Ty, span: Span) -> Option<HExpr> {
        match want {
            Ty::Map(_) => Some(hx(want, HKind::MapLit(vec![]), span)),
            Ty::Set(_) => Some(hx(want, HKind::SetNew, span)),
            _ => None,
        }
    }

    /// `m[k]`: the value, trapping when the key is missing.
    pub(super) fn map_index(&mut self, m: HExpr, key: &ast::Expr, span: Span) -> HExpr {
        let Ty::Map(i) = m.ty else { unreachable!() };
        let (kt, vt) = self.tab.map_kv(i);
        let k = self.expr(key, Some(kt));
        let k = self.coerce(k, kt, "key");
        let opt = self.tab.opt(vt);
        // `{ let m = ..; let k = ..; if let Some(v) = m.get(k) { v } else { fail("key \"x\" not found") } }`
        let (mty, mid) = (m.ty, self.hidden("$m", m.ty, false));
        let kid = self.hidden("$k", kt, false);
        let v = self.hidden("$v", vt, false);
        let local = |id: LocalId, ty: Ty| hx(ty, HKind::Local(id), span);
        let get = hx(
            opt,
            HKind::MapGet(Box::new(local(mid, mty)), Box::new(local(kid, kt))),
            span,
        );
        let lit = |this: &mut Self, s: &str| {
            let i = this.intern(s);
            hx(Ty::Str, HKind::Str(i), span)
        };
        let cat = |a: HExpr, b: HExpr| {
            hx(
                Ty::Str,
                HKind::Binary(BinOp::Add, Box::new(a), Box::new(b)),
                span,
            )
        };
        let shown = self.display_value(local(kid, kt), span, None);
        let msg = if kt == Ty::Str {
            let (open, close) = (lit(self, "key \""), lit(self, "\" not found"));
            cat(cat(open, shown), close)
        } else {
            let (open, close) = (lit(self, "key "), lit(self, " not found"));
            cat(cat(open, shown), close)
        };
        let found = hx(
            vt,
            HKind::IfLet {
                local: v,
                scrut: Box::new(get),
                then: Box::new(local(v, vt)),
                els: Some(Box::new(hx(Ty::Never, HKind::Panic(Box::new(msg)), span))),
            },
            span,
        );
        hx(
            vt,
            HKind::Block(
                vec![HStmt::Let(mid, m), HStmt::Let(kid, k)],
                Some(Box::new(found)),
            ),
            span,
        )
    }

    /// `m[k] = v` and `m[k] += v`. `None` when the base is not a map.
    pub(super) fn map_assign(
        &mut self,
        op: Option<BinOp>,
        base: &ast::Expr,
        key: &ast::Expr,
        rhs: &ast::Expr,
        span: Span,
    ) -> Option<HExpr> {
        let probe = self.expr(base, None);
        let Ty::Map(i) = probe.ty else { return None };
        let (kt, vt) = self.tab.map_kv(i);
        let place = self.place(base)?;
        let ok = self.check_mutable(&place, base.span, "assign into");
        let k = self.expr(key, Some(kt));
        let k = self.coerce(k, kt, "key");
        let r = self.expr(rhs, Some(vt));
        let value = match op {
            None => self.coerce(r, vt, "value"),
            Some(bop) => {
                let opt = self.tab.opt(vt);
                let cur = hx(
                    vt,
                    HKind::Unwrap(Box::new(hx(
                        opt,
                        HKind::MapGet(
                            Box::new(self.place_expr(&place, base.span)),
                            Box::new(k.clone()),
                        ),
                        span,
                    ))),
                    span,
                );
                match Self::binop_ty(bop, cur.ty, r.ty) {
                    Some(t) if t == vt => {
                        hx(t, HKind::Binary(bop, Box::new(cur), Box::new(r)), span)
                    }
                    _ => {
                        let (a, b) = (self.ty_name(vt), self.ty_name(r.ty));
                        self.err(Diagnostic::error(
                            "E0106",
                            format!("cannot apply this compound assignment to `{a}` and `{b}`"),
                            span,
                        ));
                        return Some(hx(Ty::Error, HKind::Error, span));
                    }
                }
            }
        };
        if !ok {
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        Some(hx(
            Ty::Unit,
            HKind::MapInsert(place, Box::new(k), Some(Box::new(value))),
            span,
        ))
    }

    /// Methods of maps and sets. `None` when `name` is not one of them for this type.
    pub(super) fn coll_method(
        &mut self,
        b: &HExpr,
        base: &ast::Expr,
        m: &ast::Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Option<HExpr> {
        let name = m.name.as_str();
        let (is_map, kt, vt) = match b.ty {
            Ty::Map(i) => {
                let (k, v) = self.tab.map_kv(i);
                (true, k, Some(v))
            }
            Ty::Set(i) => (false, self.tab.set_elem(i), None),
            _ => return None,
        };
        let want = match (is_map, name) {
            (_, "len" | "keys") | (false, "to_list") | (true, "values") => 0,
            (_, "contains" | "remove") | (true, "get") | (false, "insert") => 1,
            (true, "insert") => 2,
            _ => return None,
        };
        if args.len() != want {
            self.arity_error(name, want, args.len(), span, None);
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        let key_arg = |this: &mut Self, i: usize| {
            let k = this.expr(&args[i].expr, Some(kt));
            this.coerce(k, kt, "key")
        };
        let bx = Box::new(b.clone());
        Some(match name {
            "len" => hx(Ty::Int, HKind::MapLen(bx), span),
            "keys" | "to_list" => {
                let lt = self.tab.list(kt);
                hx(lt, HKind::MapKeys(bx), span)
            }
            "values" => {
                let v = vt.unwrap();
                if self.tys().width(v) > 1 {
                    self.err(
                        Diagnostic::error(
                            "E0201",
                            "`values()` needs map values that fit one slot or are heap values",
                            span,
                        )
                        .with_help("iterate instead: `for (k, v) in m { .. }`"),
                    );
                    return Some(hx(Ty::Error, HKind::Error, span));
                }
                let lt = self.tab.list(v);
                hx(lt, HKind::MapValues(bx), span)
            }
            "contains" => {
                let k = key_arg(self, 0);
                hx(Ty::Bool, HKind::MapHas(bx, Box::new(k)), span)
            }
            "get" => {
                let k = key_arg(self, 0);
                let opt = self.tab.opt(vt.unwrap());
                hx(opt, HKind::MapGet(bx, Box::new(k)), span)
            }
            "insert" | "remove" => {
                let p = self.place(base)?;
                self.check_mutable(&p, base.span, &format!("call `{name}` on"));
                let k = key_arg(self, 0);
                if name == "remove" {
                    hx(Ty::Bool, HKind::MapRemove(p, Box::new(k)), span)
                } else if is_map {
                    let v = self.expr(&args[1].expr, vt);
                    let v = self.coerce(v, vt.unwrap(), "value");
                    hx(
                        Ty::Unit,
                        HKind::MapInsert(p, Box::new(k), Some(Box::new(v))),
                        span,
                    )
                } else {
                    hx(Ty::Unit, HKind::MapInsert(p, Box::new(k), None), span)
                }
            }
            _ => return None,
        })
    }
}
