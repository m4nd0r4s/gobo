//! The mutating list methods (L4h): `xs.truncate(n)`, `xs.pop()`, `xs.remove(i)`, `xs.insert(i, x)`
//! and `xs.clear()`, next to the built-in `push`.
//!
//! They change the list **in place** (a `var` receiver, like `push`), so they cannot be ordinary
//! `impl<T> [T]` methods: a `var` parameter of a heap value is not supported (E0126). The checker builds
//! them from small HIR sequences over the receiver's place and two built-ins, `ListPush` and
//! `ListTrunc` (one VM op); the non-mutating methods (`first`, `last`, `join`, `sorted`, ..) are written
//! in Gobo, in the prelude's `impl<T> [T]` block. `pop` is O(1); `remove` and `insert` shift the tail
//! element by element (O(n)), like every dynamic array.
use super::*;

impl Checker<'_> {
    /// `xs.pop()`, `remove`, `insert`, `clear` and `truncate` on a list place; `None` for any other method.
    pub(super) fn list_mutator(
        &mut self,
        b: &HExpr,
        base: &ast::Expr,
        m: &ast::Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> Option<HExpr> {
        let Ty::List(k) = b.ty else { return None };
        let name = m.name.as_str();
        let want = match name {
            "pop" | "clear" | "sort" | "reverse" => 0,
            "truncate" | "remove" | "sort_by" => 1,
            "insert" => 2,
            _ => return None,
        };
        if args.len() != want {
            self.arity_error(name, want, args.len(), span, None);
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        let el = self.tab.elem(k);
        let Some(p) = self.place(base) else {
            return Some(hx(Ty::Error, HKind::Error, span));
        };
        self.check_mutable(&p, base.span, &format!("call `{name}` on"));
        let int = |v: i64| hx(Ty::Int, HKind::Int(v), span);
        let bin = |op: BinOp, ty: Ty, a: HExpr, b: HExpr| {
            hx(ty, HKind::Binary(op, Box::new(a), Box::new(b)), span)
        };
        let read = self.place_read(&p, span);
        let len = hx(Ty::Int, HKind::ListLen(Box::new(read.clone())), span);
        let trunc = |n: HExpr| hx(Ty::Unit, HKind::ListTrunc(p.clone(), Box::new(n)), span);
        let local =
            |this: &Self, id: LocalId| hx(this.locals[id as usize].ty, HKind::Local(id), span);
        let at = |list: &HExpr, i: HExpr| {
            hx(el, HKind::Index(Box::new(list.clone()), Box::new(i)), span)
        };
        let elem_place = |i: HExpr| {
            let mut q = p.clone();
            q.steps.push(Step::Index(Box::new(i), el));
            q.ty = el;
            q
        };
        let int_arg = |this: &mut Self, a: &ast::Arg, what: &str| {
            let i = this.expr(&a.expr, Some(Ty::Int));
            this.coerce(i, Ty::Int, what)
        };
        Some(match name {
            "clear" => trunc(int(0)),
            "sort" | "sort_by" | "reverse" => {
                // in place: `xs = xs.sorted()` (the prelude's non-mutating `sorted`, `sorted_by`, `reversed`)
                let new = match name {
                    "sort" => "sorted",
                    "sort_by" => "sorted_by",
                    _ => "reversed",
                };
                let callee = ast::Expr {
                    kind: ast::ExprKind::Field(
                        Box::new(base.clone()),
                        ast::Ident {
                            name: new.to_string(),
                            span: m.span,
                        },
                    ),
                    span,
                };
                let call = ast::Expr {
                    kind: ast::ExprKind::Call {
                        callee: Box::new(callee),
                        args: args.to_vec(),
                    },
                    span,
                };
                let h = self.expr(&call, Some(b.ty));
                let h = self.coerce(h, b.ty, "sorted list");
                hx(Ty::Unit, HKind::Assign(p.clone(), Box::new(h)), span)
            }
            "truncate" => {
                let n = int_arg(self, &args[0], "length");
                trunc(n)
            }
            "pop" => {
                // let n = len; if n == 0 { none } else { let x = xs[n - 1]; truncate(n - 1); Some(x) }
                let opt = self.tab.opt(el);
                let n = self.hidden("$n", Ty::Int, false);
                let x = self.hidden("$x", el, false);
                let nl = local(self, n);
                let last = bin(BinOp::Sub, Ty::Int, nl.clone(), int(1));
                let take = hx(
                    opt,
                    HKind::Block(
                        vec![
                            HStmt::Let(x, at(&read, last.clone())),
                            HStmt::Expr(trunc(last)),
                        ],
                        Some(Box::new(hx(
                            opt,
                            HKind::Some(Box::new(local(self, x))),
                            span,
                        ))),
                    ),
                    span,
                );
                let cond = bin(BinOp::Eq, Ty::Bool, nl, int(0));
                let none = hx(opt, HKind::None, span);
                hx(
                    opt,
                    HKind::Block(
                        vec![HStmt::Let(n, len)],
                        Some(Box::new(hx(
                            opt,
                            HKind::If(Box::new(cond), Box::new(none), Some(Box::new(take))),
                            span,
                        ))),
                    ),
                    span,
                )
            }
            "remove" => {
                // let i = idx; let n = len; let x = xs[i]; var j = i; while j < n - 1 { xs[j] = xs[j + 1]; j += 1 }
                // truncate(n - 1); x
                let idx = int_arg(self, &args[0], "index");
                let i = self.hidden("$i", Ty::Int, false);
                let n = self.hidden("$n", Ty::Int, false);
                let x = self.hidden("$x", el, false);
                let j = self.hidden("$j", Ty::Int, true);
                let (il, nl, jl) = (local(self, i), local(self, n), local(self, j));
                let last = bin(BinOp::Sub, Ty::Int, nl.clone(), int(1));
                let next = bin(BinOp::Add, Ty::Int, jl.clone(), int(1));
                let shift = hx(
                    Ty::Unit,
                    HKind::Block(
                        vec![
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::Assign(
                                    elem_place(jl.clone()),
                                    Box::new(at(&read, next.clone())),
                                ),
                                span,
                            )),
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::Assign(
                                    Place {
                                        root: j,
                                        steps: vec![],
                                        ty: Ty::Int,
                                    },
                                    Box::new(next),
                                ),
                                span,
                            )),
                        ],
                        None,
                    ),
                    span,
                );
                let cond = bin(BinOp::Lt, Ty::Bool, jl, last.clone());
                let xl = local(self, x);
                hx(
                    el,
                    HKind::Block(
                        vec![
                            HStmt::Let(i, idx),
                            HStmt::Let(n, len),
                            HStmt::Let(x, at(&read, il.clone())),
                            HStmt::Let(j, il),
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::While(Box::new(cond), Box::new(shift), None),
                                span,
                            )),
                            HStmt::Expr(trunc(last)),
                        ],
                        Some(Box::new(xl)),
                    ),
                    span,
                )
            }
            _ => {
                // insert: let i = idx; let v = value; push(v); var j = len - 1;
                // while j > i { xs[j] = xs[j - 1]; j -= 1 }; xs[i] = v
                let idx = int_arg(self, &args[0], "index");
                let v = self.expr(&args[1].expr, Some(el));
                let v = self.coerce(v, el, "inserted value");
                let i = self.hidden("$i", Ty::Int, false);
                let val = self.hidden("$v", el, false);
                let j = self.hidden("$j", Ty::Int, true);
                let (il, jl, vl) = (local(self, i), local(self, j), local(self, val));
                let prev = bin(BinOp::Sub, Ty::Int, jl.clone(), int(1));
                let shift = hx(
                    Ty::Unit,
                    HKind::Block(
                        vec![
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::Assign(
                                    elem_place(jl.clone()),
                                    Box::new(at(&read, prev.clone())),
                                ),
                                span,
                            )),
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::Assign(
                                    Place {
                                        root: j,
                                        steps: vec![],
                                        ty: Ty::Int,
                                    },
                                    Box::new(prev),
                                ),
                                span,
                            )),
                        ],
                        None,
                    ),
                    span,
                );
                let cond = bin(BinOp::Gt, Ty::Bool, jl, il.clone());
                let len_after = hx(Ty::Int, HKind::ListLen(Box::new(read.clone())), span);
                hx(
                    Ty::Unit,
                    HKind::Block(
                        vec![
                            HStmt::Let(i, idx),
                            HStmt::Let(val, v),
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::ListPush(p.clone(), Box::new(vl.clone())),
                                span,
                            )),
                            HStmt::Let(j, bin(BinOp::Sub, Ty::Int, len_after, int(1))),
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::While(Box::new(cond), Box::new(shift), None),
                                span,
                            )),
                            HStmt::Expr(hx(
                                Ty::Unit,
                                HKind::Assign(elem_place(il), Box::new(vl)),
                                span,
                            )),
                        ],
                        None,
                    ),
                    span,
                )
            }
        })
    }
}

/// The VM string operations the prelude's `impl string` is built on, by their internal names.
pub(super) fn str_builtin(name: &str) -> Option<(&'static [Ty], Ty, StrFn)> {
    const SS: &[Ty] = &[Ty::Str, Ty::Str];
    const S: &[Ty] = &[Ty::Str];
    Some(match name {
        "str__find" => (SS, Ty::Int, StrFn::Find),
        "str__slice" => (&[Ty::Str, Ty::Int, Ty::Int], Ty::Str, StrFn::Slice),
        "str__byte" => (&[Ty::Str, Ty::Int], Ty::Int, StrFn::Byte),
        "str__trim" => (S, Ty::Str, StrFn::Trim),
        "str__trim_start" => (S, Ty::Str, StrFn::TrimStart),
        "str__trim_end" => (S, Ty::Str, StrFn::TrimEnd),
        "str__upper" => (S, Ty::Str, StrFn::Upper),
        "str__lower" => (S, Ty::Str, StrFn::Lower),
        "str__parse_ok_int" => (S, Ty::Bool, StrFn::ParseOkInt),
        "str__parse_int" => (S, Ty::Int, StrFn::ParseInt),
        "str__parse_ok_float" => (S, Ty::Bool, StrFn::ParseOkFloat),
        "str__parse_float" => (S, Ty::Float, StrFn::ParseFloat),
        "str__fixed" => (&[Ty::Float, Ty::Int], Ty::Str, StrFn::Fixed),
        "str__pad" => (&[Ty::Str, Ty::Int], Ty::Str, StrFn::Pad),
        "str__hex" => (&[Ty::Int], Ty::Str, StrFn::Radix(0)),
        "str__hex_upper" => (&[Ty::Int], Ty::Str, StrFn::Radix(1)),
        "str__bin" => (&[Ty::Int], Ty::Str, StrFn::Radix(2)),
        "str__oct" => (&[Ty::Int], Ty::Str, StrFn::Radix(3)),
        _ => return None,
    })
}
