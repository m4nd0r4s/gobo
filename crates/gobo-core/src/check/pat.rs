//! Enums, tuples, patterns, `match`, `if let`, `?`, `Ok` and `Err`.
use super::*;
use crate::exhaust::{self, Outcome};

impl Checker<'_> {
    // ---- enum names ---------------------------------------------------------------------

    /// `Enum::Variant` -> (enum id, variant index). `Ok(None)` when the path does not name an
    /// enum at all; `Err(())` after reporting an unknown variant.
    pub(super) fn split_variant(
        &mut self,
        path: &str,
        span: Span,
    ) -> Result<Option<(u32, usize)>, ()> {
        let Some((en_name, v_name)) = path.rsplit_once("::") else {
            return Ok(None);
        };
        // an enum of another file of the project is named `module::Name`
        let en_name = if self.enum_ids.contains_key(en_name) {
            en_name
        } else {
            en_name.rsplit("::").next().unwrap_or(en_name)
        };
        let Some(&en) = self.enum_ids.get(en_name) else {
            return Ok(None);
        };
        match self.tab.enums[en as usize]
            .variants
            .iter()
            .position(|v| v.name == v_name)
        {
            Some(vi) => Ok(Some((en, vi))),
            None => {
                let mut d = Diagnostic::error(
                    "E0185",
                    format!("enum `{en_name}` has no variant `{v_name}`"),
                    span,
                );
                if let Some(s) = suggest(
                    v_name,
                    self.tab.enums[en as usize]
                        .variants
                        .iter()
                        .map(|v| v.name.as_str()),
                ) {
                    d = d.with_help(format!("a variant with a similar name exists: `{s}`"));
                    // the variant name is the tail of the written path
                    if d.span.len() as usize >= v_name.len() {
                        let sp = Span::new(d.span.end - v_name.len() as u32, d.span.end);
                        d = d.with_fix(format!("Change to `{s}`"), vec![(sp, s.clone())]);
                    }
                }
                self.err(d);
                Err(())
            }
        }
    }

    /// Build the value of a variant from its (already checked) field values.
    pub(super) fn construct(&mut self, en: u32, vi: usize, args: Vec<HExpr>, span: Span) -> HExpr {
        let ty = Ty::Enum(en);
        if !self.tab.enums[en as usize].payload {
            return hx(ty, HKind::Int(vi as i64), span);
        }
        let fields = args
            .into_iter()
            .enumerate()
            .map(|(i, a)| (i as u16, a))
            .collect();
        hx(
            ty,
            HKind::EnumNew {
                en,
                variant: vi as u16,
                fields,
            },
            span,
        )
    }

    /// `Enum::Variant` used as a value.
    pub(super) fn path_value(&mut self, name: &str, span: Span) -> Option<HExpr> {
        let (en, vi) = match self.split_variant(name, span) {
            Ok(Some(x)) => x,
            Ok(None) => return None,
            Err(()) => return Some(hx(Ty::Error, HKind::Error, span)),
        };
        let v = &self.tab.enums[en as usize].variants[vi];
        if !v.fields.is_empty() {
            let (n, k) = (v.name.clone(), v.fields.len());
            let how = if v.named {
                format!("write `{name} {{ .. }}` with its {k} field(s)")
            } else {
                format!("call it: `{name}(..)` with {k} argument(s)")
            };
            self.err(
                Diagnostic::error("E0186", format!("variant `{n}` carries data"), span)
                    .with_help(how),
            );
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        Some(self.construct(en, vi, vec![], span))
    }

    /// `Enum::Variant(args)`. `None` when `path` does not name an enum.
    pub(super) fn variant_call(
        &mut self,
        path: &str,
        name_span: Span,
        args: &[ast::Arg],
        span: Span,
    ) -> Option<HExpr> {
        let (en, vi) = match self.split_variant(path, name_span) {
            Ok(Some(x)) => x,
            Ok(None) => return None,
            Err(()) => {
                for a in args {
                    self.expr(&a.expr, None);
                }
                return Some(hx(Ty::Error, HKind::Error, span));
            }
        };
        let ftys: Vec<Ty> = self.tab.enums[en as usize].variants[vi]
            .fields
            .iter()
            .map(|f| f.ty)
            .collect();
        if self.tab.enums[en as usize].variants[vi].named {
            self.err(
                Diagnostic::error("E0186", format!("variant `{path}` has named fields"), span)
                    .with_help(format!("write `{path} {{ field: value }}`")),
            );
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        if args.len() != ftys.len() {
            self.arity_error(path, ftys.len(), args.len(), span, None);
            for a in args {
                self.expr(&a.expr, None);
            }
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        let hs = self.plain_args(args, &ftys);
        Some(self.construct(en, vi, hs, span))
    }

    /// `Enum::Variant { field: value }`. `None` when `path` does not name an enum.
    pub(super) fn variant_struct_lit(
        &mut self,
        path: &ast::Ident,
        fields: &[(ast::Ident, ast::Expr)],
        span: Span,
    ) -> Option<HExpr> {
        let (en, vi) = match self.split_variant(&path.name, path.span) {
            Ok(Some(x)) => x,
            Ok(None) => return None,
            Err(()) => return Some(hx(Ty::Error, HKind::Error, span)),
        };
        let v = self.tab.enums[en as usize].variants[vi].clone();
        let mut vals: Vec<Option<HExpr>> = vec![None; v.fields.len()];
        for (fname, fval) in fields {
            match v.fields.iter().position(|f| f.name == fname.name) {
                Some(i) => {
                    let h = self.expr(fval, Some(v.fields[i].ty));
                    let h = self.coerce(h, v.fields[i].ty, "field value");
                    if vals[i].is_some() {
                        self.err(Diagnostic::error(
                            "E0125",
                            format!("field `{}` is set twice", fname.name),
                            fname.span,
                        ));
                    }
                    vals[i] = Some(h);
                }
                None => {
                    self.err(Diagnostic::error(
                        "E0103",
                        format!("variant `{}` has no field `{}`", v.name, fname.name),
                        fname.span,
                    ));
                    self.expr(fval, None);
                }
            }
        }
        let missing: Vec<&str> = v
            .fields
            .iter()
            .zip(&vals)
            .filter(|(_, x)| x.is_none())
            .map(|(f, _)| f.name.as_str())
            .collect();
        if !missing.is_empty() {
            self.err(Diagnostic::error(
                "E0129",
                format!(
                    "missing field(s) in `{}`: {}",
                    path.name,
                    missing.join(", ")
                ),
                span,
            ));
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        let hs = vals.into_iter().map(Option::unwrap).collect();
        Some(self.construct(en, vi, hs, span))
    }

    /// `Ok(x)` / `Err(e)`: the other side of the `Result` comes from the expected type.
    pub(super) fn ok_err(
        &mut self,
        name: &str,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let ok = name == "Ok";
        let res = match expect {
            Some(Ty::Enum(i)) if self.tab.enums[i as usize].result.is_some() => Some(i),
            _ => None,
        };
        if args.len() != 1 {
            self.arity_error(name, 1, args.len(), span, None);
            return hx(Ty::Error, HKind::Error, span);
        }
        let Some(en) = res else {
            // no expected type: check the argument for its own errors, then ask for a type
            let h = self.expr(&args[0].expr, None);
            if h.ty != Ty::Error {
                self.err(
                    Diagnostic::error(
                        "E0155",
                        format!("cannot infer the type of `{name}(..)`"),
                        span,
                    )
                    .with_help(
                        "annotate the result: `let r: Result<int, string> = Ok(1)`, or return it from a function with a `Result` return type",
                    ),
                );
            }
            return hx(Ty::Error, HKind::Error, span);
        };
        let vi = usize::from(!ok);
        let fty = self.tab.enums[en as usize].variants[vi].fields[0].ty;
        let h = self.expr(&args[0].expr, Some(fty));
        let h = self.coerce(h, fty, "value");
        self.construct(en, vi, vec![h], span)
    }

    // ---- tuples -------------------------------------------------------------------------

    pub(super) fn tuple_expr(
        &mut self,
        items: &[ast::Expr],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let want: Vec<Option<Ty>> = match expect {
            Some(Ty::Struct(i))
                if self.structs[i as usize].tuple
                    && self.structs[i as usize].fields.len() == items.len() =>
            {
                self.structs[i as usize]
                    .fields
                    .iter()
                    .map(|f| Some(f.ty))
                    .collect()
            }
            _ => vec![None; items.len()],
        };
        let mut hs = Vec::new();
        for (it, w) in items.iter().zip(want) {
            let h = self.expr(it, w);
            let h = match w {
                Some(t) => self.coerce(h, t, "tuple element"),
                None => h,
            };
            hs.push(h);
        }
        if hs.iter().any(|h| h.ty == Ty::Error) {
            return hx(Ty::Error, HKind::Error, span);
        }
        if let Some(bad) = hs
            .iter()
            .find(|h| matches!(h.ty, Ty::Unit | Ty::Never | Ty::NoneLit))
        {
            self.err(
                Diagnostic::error("E0128", "a tuple element needs a value", bad.span)
                    .with_help("`none` needs a type: write it as a typed value"),
            );
            return hx(Ty::Error, HKind::Error, span);
        }
        let tys: Vec<Ty> = hs.iter().map(|h| h.ty).collect();
        let t = self.intern_tuple(tys);
        let Ty::Struct(sid) = t else { unreachable!() };
        let fields = hs
            .into_iter()
            .enumerate()
            .map(|(i, h)| (i as u16, h))
            .collect();
        hx(t, HKind::StructLit(sid, fields), span)
    }

    // ---- `?` ----------------------------------------------------------------------------

    pub(super) fn try_expr(&mut self, inner: &ast::Expr, span: Span) -> HExpr {
        let v = self.expr(inner, None);
        if v.ty == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        let ret = self.ret;
        match v.ty {
            Ty::Enum(en) if self.tab.enums[en as usize].result.is_some() => {
                let (t, e) = self.tab.enums[en as usize].result.unwrap();
                let ret_en = match ret {
                    Ty::Enum(r) if self.tab.enums[r as usize].result.is_some() => r,
                    _ => {
                        let n = self.ty_name(ret);
                        self.err(
                            Diagnostic::error(
                                "E0182",
                                format!("`?` on a `Result` needs a function that returns a `Result`, not `{n}`"),
                                span,
                            )
                            .with_help("change the return type to `Result<.., E>` with the same error type"),
                        );
                        return hx(Ty::Error, HKind::Error, span);
                    }
                };
                let (_, ret_e) = self.tab.enums[ret_en as usize].result.unwrap();
                if ret_e != e {
                    let (a, b) = (self.ty_name(e), self.ty_name(ret_e));
                    self.err(
                        Diagnostic::error(
                            "E0182",
                            format!("`?` cannot convert the error `{a}` into `{b}`"),
                            span,
                        )
                        .with_help("the error types must be the same; map the error with `match`"),
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                let okl = self.hidden("$ok", t, false);
                let errl = self.hidden("$err", e, false);
                let pat = |vi: u16, l: LocalId, ty: Ty| HPat {
                    ty: Ty::Enum(en),
                    kind: HPatKind::Variant {
                        en,
                        variant: vi,
                        subs: vec![HPat {
                            ty,
                            kind: HPatKind::Bind(l),
                            span,
                        }],
                    },
                    span,
                };
                let err_val = hx(
                    Ty::Enum(ret_en),
                    HKind::EnumNew {
                        en: ret_en,
                        variant: 1,
                        fields: vec![(0, hx(e, HKind::Local(errl), span))],
                    },
                    span,
                );
                let arms = vec![
                    HArm {
                        pat: pat(0, okl, t),
                        guard: None,
                        body: hx(t, HKind::Local(okl), span),
                    },
                    HArm {
                        pat: pat(1, errl, e),
                        guard: None,
                        body: hx(Ty::Never, HKind::Return(Some(Box::new(err_val))), span),
                    },
                ];
                hx(
                    t,
                    HKind::Match {
                        scrut: Box::new(v),
                        arms,
                    },
                    span,
                )
            }
            Ty::Opt(k) => {
                let t = self.tab.inner(k);
                if !matches!(ret, Ty::Opt(_)) {
                    let n = self.ty_name(ret);
                    self.err(
                        Diagnostic::error(
                            "E0182",
                            format!("`?` on an option needs a function that returns an option, not `{n}`"),
                            span,
                        )
                        .with_help("change the return type to `T?`, or use `??` / `if let`"),
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                let l = self.hidden("$some", t, false);
                let arms = vec![
                    HArm {
                        pat: HPat {
                            ty: v.ty,
                            kind: HPatKind::Some(Box::new(HPat {
                                ty: t,
                                kind: HPatKind::Bind(l),
                                span,
                            })),
                            span,
                        },
                        guard: None,
                        body: hx(t, HKind::Local(l), span),
                    },
                    HArm {
                        pat: HPat {
                            ty: v.ty,
                            kind: HPatKind::None,
                            span,
                        },
                        guard: None,
                        body: hx(
                            Ty::Never,
                            HKind::Return(Some(Box::new(hx(ret, HKind::None, span)))),
                            span,
                        ),
                    },
                ];
                hx(
                    t,
                    HKind::Match {
                        scrut: Box::new(v),
                        arms,
                    },
                    span,
                )
            }
            other => {
                let n = self.ty_name(other);
                self.err(
                    Diagnostic::error(
                        "E0182",
                        format!("`?` needs a `Result` or an option, found `{n}`"),
                        span,
                    )
                    .with_help("`expr?` returns early from the function on `Err` or `none`"),
                );
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    // ---- patterns -----------------------------------------------------------------------

    fn wild(ty: Ty, span: Span) -> HPat {
        HPat {
            ty,
            kind: HPatKind::Wild,
            span,
        }
    }

    fn pat_mismatch(&mut self, want: Ty, what: &str, span: Span) {
        let w = self.ty_name(want);
        self.err(Diagnostic::error(
            "E0187",
            format!("this {what} pattern cannot match a value of type `{w}`"),
            span,
        ));
    }

    /// Check a pattern against the type of the value it matches, declaring its bindings.
    pub(super) fn pattern(&mut self, p: &ast::Pat, ty: Ty, binds: &mut Vec<String>) -> HPat {
        let span = p.span;
        let mk = |kind| HPat { ty, kind, span };
        if ty == Ty::Error {
            // an error was already reported for the scrutinee: bind quietly
            if let ast::PatKind::Bind(n) = &p.kind {
                let id = self.declare(n, Ty::Error, false, span);
                return mk(HPatKind::Bind(id));
            }
            return mk(HPatKind::Wild);
        }
        match &p.kind {
            ast::PatKind::Error => mk(HPatKind::Wild),
            ast::PatKind::Wild => mk(HPatKind::Wild),
            ast::PatKind::Bind(name) => {
                if binds.contains(name) {
                    self.err(Diagnostic::error(
                        "E0188",
                        format!("`{name}` is bound twice in this pattern"),
                        span,
                    ));
                }
                binds.push(name.clone());
                let id = self.declare(name, ty, false, span);
                mk(HPatKind::Bind(id))
            }
            ast::PatKind::Int(v) => {
                if ty != Ty::Int {
                    self.pat_mismatch(ty, "integer", span);
                    return mk(HPatKind::Wild);
                }
                mk(HPatKind::Int(*v))
            }
            ast::PatKind::Range(lo, hi) => {
                if ty != Ty::Int {
                    self.pat_mismatch(ty, "range", span);
                    return mk(HPatKind::Wild);
                }
                if lo > hi {
                    self.err(Diagnostic::error(
                        "E0189",
                        "the start of a range pattern is above its end",
                        span,
                    ));
                }
                mk(HPatKind::Range(*lo, *hi))
            }
            ast::PatKind::Bool(b) => {
                if ty != Ty::Bool {
                    self.pat_mismatch(ty, "`bool`", span);
                    return mk(HPatKind::Wild);
                }
                mk(HPatKind::Bool(*b))
            }
            ast::PatKind::Str(s) => {
                if ty != Ty::Str {
                    self.pat_mismatch(ty, "string", span);
                    return mk(HPatKind::Wild);
                }
                let i = self.intern(s);
                mk(HPatKind::Str(i))
            }
            ast::PatKind::Tuple(items) => {
                let Ty::Struct(sid) = ty else {
                    self.pat_mismatch(ty, "tuple", span);
                    return mk(HPatKind::Wild);
                };
                if !self.structs[sid as usize].tuple {
                    self.pat_mismatch(ty, "tuple", span);
                    return mk(HPatKind::Wild);
                }
                let ftys: Vec<Ty> = self.structs[sid as usize]
                    .fields
                    .iter()
                    .map(|f| f.ty)
                    .collect();
                if ftys.len() != items.len() {
                    self.err(Diagnostic::error(
                        "E0187",
                        format!(
                            "this tuple pattern has {} elements but the value has {}",
                            items.len(),
                            ftys.len()
                        ),
                        span,
                    ));
                    return mk(HPatKind::Wild);
                }
                let subs = items
                    .iter()
                    .zip(ftys)
                    .map(|(q, t)| self.pattern(q, t, binds))
                    .collect();
                mk(HPatKind::Fields { sid, subs })
            }
            ast::PatKind::Or(alts) => {
                let before = binds.len();
                let hs: Vec<HPat> = alts.iter().map(|a| self.pattern(a, ty, binds)).collect();
                if binds.len() != before {
                    self.err(
                        Diagnostic::error("E0188", "an or-pattern cannot bind variables", span)
                            .with_help("use `_`, or write one arm per alternative"),
                    );
                }
                mk(HPatKind::Or(hs))
            }
            ast::PatKind::Path(path) => self.path_pattern(path, ty, span),
            ast::PatKind::Variant(path, args) => self.variant_pattern(path, args, ty, span, binds),
            ast::PatKind::Struct { path, fields, rest } => {
                self.struct_pattern(path, fields, *rest, ty, span, binds)
            }
        }
    }

    /// Which variant a (possibly unqualified) path names, for a value of enum type `ty`.
    fn pattern_variant(&mut self, path: &str, ty: Ty, span: Span) -> Option<(u32, usize)> {
        if path.contains("::") {
            match self.split_variant(path, span) {
                Ok(Some((en, vi))) => {
                    if ty != Ty::Enum(en) {
                        let (a, b) = (self.ty_name(Ty::Enum(en)), self.ty_name(ty));
                        self.err(Diagnostic::error(
                            "E0187",
                            format!("pattern of type `{a}` cannot match a value of type `{b}`"),
                            span,
                        ));
                        return None;
                    }
                    Some((en, vi))
                }
                Ok(None) => {
                    self.err(Diagnostic::error(
                        "E0185",
                        format!("cannot find enum or variant `{path}`"),
                        span,
                    ));
                    None
                }
                Err(()) => None,
            }
        } else {
            let Ty::Enum(en) = ty else {
                self.err(
                    Diagnostic::error(
                        "E0185",
                        format!("cannot find pattern `{path}` in this scope"),
                        span,
                    )
                    .with_help("variants are written with their enum: `Enum::Variant`"),
                );
                return None;
            };
            match self.tab.enums[en as usize]
                .variants
                .iter()
                .position(|v| v.name == path)
            {
                Some(vi) => Some((en, vi)),
                None => {
                    let mut d = Diagnostic::error(
                        "E0185",
                        format!(
                            "enum `{}` has no variant `{path}`",
                            self.tab.enums[en as usize].name
                        ),
                        span,
                    );
                    if let Some(s) = suggest(
                        path,
                        self.tab.enums[en as usize]
                            .variants
                            .iter()
                            .map(|v| v.name.as_str()),
                    ) {
                        d = d.with_help(format!("a variant with a similar name exists: `{s}`"));
                        // the variant name is the tail of the written path
                        if d.span.len() as usize >= path.len() {
                            let sp = Span::new(d.span.end - path.len() as u32, d.span.end);
                            d = d.with_fix(format!("Change to `{s}`"), vec![(sp, s.clone())]);
                        }
                    }
                    self.err(d);
                    None
                }
            }
        }
    }

    fn path_pattern(&mut self, path: &str, ty: Ty, span: Span) -> HPat {
        let mk = |kind| HPat { ty, kind, span };
        if path == "none" || path == "None" {
            if !matches!(ty, Ty::Opt(_)) {
                self.pat_mismatch(ty, "`none`", span);
                return mk(HPatKind::Wild);
            }
            return mk(HPatKind::None);
        }
        let Some((en, vi)) = self.pattern_variant(path, ty, span) else {
            return mk(HPatKind::Wild);
        };
        let v = &self.tab.enums[en as usize].variants[vi];
        if !v.fields.is_empty() {
            let k = v.fields.len();
            self.err(
                Diagnostic::error("E0187", format!("variant `{path}` has {k} field(s)"), span)
                    .with_help(
                        "match its fields too: `Variant(a, b)`, or ignore them with `Variant(_, _)`",
                    ),
            );
            return mk(HPatKind::Wild);
        }
        mk(HPatKind::Variant {
            en,
            variant: vi as u16,
            subs: vec![],
        })
    }

    fn variant_pattern(
        &mut self,
        path: &str,
        args: &[ast::Pat],
        ty: Ty,
        span: Span,
        binds: &mut Vec<String>,
    ) -> HPat {
        let mk = |kind| HPat { ty, kind, span };
        if path == "Some" {
            let Ty::Opt(k) = ty else {
                self.pat_mismatch(ty, "`Some(..)`", span);
                return mk(HPatKind::Wild);
            };
            if args.len() != 1 {
                self.arity_error("Some", 1, args.len(), span, None);
                return mk(HPatKind::Wild);
            }
            let inner = self.tab.inner(k);
            let sub = self.pattern(&args[0], inner, binds);
            return mk(HPatKind::Some(Box::new(sub)));
        }
        let (en, vi) = if (path == "Ok" || path == "Err")
            && matches!(ty, Ty::Enum(i) if self.tab.enums[i as usize].result.is_some())
        {
            let Ty::Enum(i) = ty else { unreachable!() };
            (i, usize::from(path == "Err"))
        } else {
            match self.pattern_variant(path, ty, span) {
                Some(x) => x,
                None => {
                    for a in args {
                        self.pattern(a, Ty::Error, binds);
                    }
                    return mk(HPatKind::Wild);
                }
            }
        };
        let v = self.tab.enums[en as usize].variants[vi].clone();
        if v.named {
            self.err(
                Diagnostic::error(
                    "E0187",
                    format!("variant `{}` has named fields", v.name),
                    span,
                )
                .with_help(format!("write `{} {{ field, .. }}`", v.name)),
            );
            return mk(HPatKind::Wild);
        }
        if args.len() != v.fields.len() {
            self.err(
                Diagnostic::error(
                    "E0187",
                    format!(
                        "variant `{}` has {} field(s) but the pattern has {}",
                        v.name,
                        v.fields.len(),
                        args.len()
                    ),
                    span,
                )
                .with_help("use `_` for a field you do not need"),
            );
            return mk(HPatKind::Wild);
        }
        let subs = args
            .iter()
            .zip(&v.fields)
            .map(|(a, f)| self.pattern(a, f.ty, binds))
            .collect();
        mk(HPatKind::Variant {
            en,
            variant: vi as u16,
            subs,
        })
    }

    fn struct_pattern(
        &mut self,
        path: &str,
        fields: &[(ast::Ident, Option<ast::Pat>)],
        rest: bool,
        ty: Ty,
        span: Span,
        binds: &mut Vec<String>,
    ) -> HPat {
        let mk = |kind| HPat { ty, kind, span };
        // a named variant or a struct
        // `Ok((enum, variant))` for a named variant, `Err(struct id)` for a struct
        type Target = Result<(u32, usize), u32>;
        let (names_tys, target): (Vec<(String, Ty)>, Target) = if let Ty::Struct(sid) = ty
            && !self.structs[sid as usize].tuple
            && path == self.structs[sid as usize].name
        {
            (
                self.structs[sid as usize]
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty))
                    .collect(),
                Err(sid),
            )
        } else {
            let Some((en, vi)) = self.pattern_variant(path, ty, span) else {
                return mk(HPatKind::Wild);
            };
            let v = &self.tab.enums[en as usize].variants[vi];
            (
                v.fields.iter().map(|f| (f.name.clone(), f.ty)).collect(),
                Ok((en, vi)),
            )
        };
        let mut subs: Vec<Option<HPat>> = vec![None; names_tys.len()];
        for (fname, sub) in fields {
            let Some(i) = names_tys.iter().position(|(n, _)| *n == fname.name) else {
                self.err(Diagnostic::error(
                    "E0103",
                    format!("`{path}` has no field `{}`", fname.name),
                    fname.span,
                ));
                continue;
            };
            let fty = names_tys[i].1;
            let h = match sub {
                Some(q) => self.pattern(q, fty, binds),
                None => {
                    // `{ x }` binds the field to `x`
                    let q = ast::Pat {
                        kind: ast::PatKind::Bind(fname.name.clone()),
                        span: fname.span,
                    };
                    self.pattern(&q, fty, binds)
                }
            };
            subs[i] = Some(h);
        }
        if !rest {
            let missing: Vec<&str> = names_tys
                .iter()
                .zip(&subs)
                .filter(|(_, s)| s.is_none())
                .map(|((n, _), _)| n.as_str())
                .collect();
            if !missing.is_empty() {
                self.err(
                    Diagnostic::error(
                        "E0187",
                        format!("the pattern does not mention: {}", missing.join(", ")),
                        span,
                    )
                    .with_help("add `..` to ignore the other fields"),
                );
            }
        }
        let subs: Vec<HPat> = subs
            .into_iter()
            .zip(&names_tys)
            .map(|(s, (_, t))| s.unwrap_or_else(|| Self::wild(*t, span)))
            .collect();
        match target {
            Ok((en, vi)) => mk(HPatKind::Variant {
                en,
                variant: vi as u16,
                subs,
            }),
            Err(sid) => mk(HPatKind::Fields { sid, subs }),
        }
    }

    // ---- match --------------------------------------------------------------------------

    /// The fix-it for a missing case: a new arm after the last one, in the layout of the last.
    fn missing_arm_fix(&self, case: &str, arms: &[ast::MatchArm]) -> Option<crate::Fix> {
        let last = arms.last()?;
        let at = last.span.end as usize;
        let before = self.src.get(..at)?;
        // a trailing comma may sit inside or just after the arm
        let after = self.src.get(at..)?;
        let skipped = after.len() - after.trim_start_matches([' ', '\t']).len();
        let (insert_at, comma) = if before.ends_with(',') {
            (at, false)
        } else if after[skipped..].starts_with(',') {
            (at + skipped + 1, false)
        } else {
            (at, true)
        };
        let line_start = self.src[..last.span.start as usize]
            .rfind('\n')
            .map_or(0, |i| i + 1);
        let indent: String = self.src[line_start..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let text = format!(
            "{}\n{indent}{case} => fail(\"not handled\"),",
            if comma { "," } else { "" }
        );
        Some(crate::Fix {
            title: format!("Add the missing arm `{case}`"),
            edits: vec![(Span::new(insert_at as u32, insert_at as u32), text)],
        })
    }

    pub(super) fn match_expr(
        &mut self,
        scrut: &ast::Expr,
        arms: &[ast::MatchArm],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let s = self.expr(scrut, None);
        if arms.is_empty() {
            self.err(
                Diagnostic::error("E0180", "a `match` needs at least one arm", span)
                    .with_help("add an arm: `pattern => value`"),
            );
            return hx(Ty::Error, HKind::Error, span);
        }
        if matches!(s.ty, Ty::Unit | Ty::Never) {
            self.err(Diagnostic::error(
                "E0187",
                "cannot match on a value of type `()`",
                s.span,
            ));
            return hx(Ty::Error, HKind::Error, span);
        }
        let sty = s.ty;
        let mut harms: Vec<HArm> = Vec::new();
        let mut result: Option<Ty> = None;
        for a in arms {
            let mark = self.scope.len();
            let mut binds = Vec::new();
            let pat = self.pattern(&a.pat, sty, &mut binds);
            let guard = a.guard.as_ref().map(|g| {
                let h = self.expr(g, Some(Ty::Bool));
                self.coerce(h, Ty::Bool, "guard")
            });
            let want = expect.or(result);
            let body = self.expr(&a.body, want);
            self.scope.truncate(mark);
            if !matches!(body.ty, Ty::Never | Ty::Error | Ty::NoneLit) {
                match result {
                    None => result = Some(body.ty),
                    Some(rt) if rt != body.ty => {
                        let (x, y) = (self.ty_name(rt), self.ty_name(body.ty));
                        self.err(
                            Diagnostic::error(
                                "E0100",
                                format!("`match` arms have incompatible types: `{x}` and `{y}`"),
                                body.span,
                            )
                            .with_label(a.body.span, format!("this arm has type `{y}`")),
                        );
                    }
                    _ => {}
                }
            }
            harms.push(HArm { pat, guard, body });
        }
        // `none` arms take the option type of the others
        if let Some(rt @ Ty::Opt(_)) = result {
            for a in &mut harms {
                if a.body.ty == Ty::NoneLit {
                    a.body = hx(rt, HKind::None, a.body.span);
                }
            }
        }
        // exhaustiveness and unreachable arms
        if sty != Ty::Error {
            let tys = self.tys();
            let mut prior: Vec<&HPat> = Vec::new();
            let mut diags = Vec::new();
            for (a, ast_arm) in harms.iter().zip(arms) {
                if exhaust::arm_is_useful(&tys, sty, &prior, &a.pat) == Some(false) {
                    diags.push(
                        Diagnostic::error("E0181", "unreachable pattern", ast_arm.pat.span)
                            .with_help("an earlier arm already matches every value this one would"),
                    );
                }
                if a.guard.is_none() {
                    prior.push(&a.pat);
                }
            }
            match exhaust::check_exhaustive(&tys, sty, &prior) {
                Outcome::Exhaustive => {}
                Outcome::Missing(w) => {
                    let mut d = Diagnostic::error(
                        "E0180",
                        format!("non-exhaustive `match`: `{w}` is not covered"),
                        scrut.span,
                    )
                    .with_help("add an arm for it, or a catch-all `_ => ..`");
                    if let Some(f) = self.missing_arm_fix(&w, arms) {
                        d.fixes.push(f);
                    }
                    diags.push(d);
                }
                Outcome::TooComplex => diags.push(
                    Diagnostic::error(
                        "E0180",
                        "this `match` is too complex to check for exhaustiveness",
                        scrut.span,
                    )
                    .with_help("add a catch-all `_ => ..` arm"),
                ),
            }
            for d in diags {
                self.err(d);
            }
        }
        let ty = match result {
            Some(t) => t,
            None if harms.iter().all(|a| a.body.ty == Ty::Never) => Ty::Never,
            None if harms.iter().any(|a| a.body.ty == Ty::NoneLit) => Ty::NoneLit,
            None => Ty::Error,
        };
        hx(
            ty,
            HKind::Match {
                scrut: Box::new(s),
                arms: harms,
            },
            span,
        )
    }

    // ---- if let -------------------------------------------------------------------------

    pub(super) fn if_let(
        &mut self,
        pat: &ast::Pat,
        scrut: &ast::Expr,
        then: &ast::Block,
        els: Option<&ast::Expr>,
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let s = self.expr(scrut, None);
        let mark = self.scope.len();
        // `if let Some(x) = opt`: the fast path with no pattern machinery
        let mut fast: Option<LocalId> = None;
        let mut hp: Option<HPat> = None;
        if let (ast::PatKind::Variant(path, args), Ty::Opt(k)) = (&pat.kind, s.ty)
            && path == "Some"
            && let [
                ast::Pat {
                    kind: ast::PatKind::Bind(name),
                    span: nspan,
                },
            ] = args.as_slice()
        {
            let inner = self.tab.inner(k);
            fast = Some(self.declare(name, inner, false, *nspan));
        } else {
            let mut binds = Vec::new();
            hp = Some(self.pattern(pat, s.ty, &mut binds));
        }
        let t = self.block(then, expect);
        self.scope.truncate(mark);
        let (ty, e) = match els {
            None => {
                if !matches!(t.ty, Ty::Unit | Ty::Never | Ty::Error) {
                    let n = self.ty_name(t.ty);
                    self.err(
                        Diagnostic::error(
                            "E0109",
                            format!("`if let` without `else` must have type `()`, found `{n}`"),
                            t.span,
                        )
                        .with_help(
                            "add an `else` branch, or end the block with `;` to discard the value",
                        ),
                    );
                }
                (Ty::Unit, None)
            }
            Some(el) => {
                let ex = self.expr(el, expect);
                let ty = self.join(t.ty, ex.ty, t.span, ex.span, "`if let` and `else`");
                (ty, Some(ex))
            }
        };
        let kind = match (fast, hp) {
            (Some(local), _) => HKind::IfLet {
                local,
                scrut: Box::new(s),
                then: Box::new(t),
                els: e.map(Box::new),
            },
            (None, Some(pat)) => {
                let sty = s.ty;
                let else_body = e.unwrap_or_else(|| hx(Ty::Unit, HKind::Unit, span));
                let rest = HArm {
                    pat: Self::wild(sty, span),
                    guard: None,
                    body: else_body,
                };
                HKind::Match {
                    scrut: Box::new(s),
                    arms: vec![
                        HArm {
                            pat,
                            guard: None,
                            body: t,
                        },
                        rest,
                    ],
                }
            }
            (None, None) => HKind::Error,
        };
        hx(ty, kind, span)
    }

    // ---- methods of `Result` ------------------------------------------------------------

    /// `r.is_ok()`, `r.is_err()`, `r.unwrap()` and `r.unwrap_or(default)`, written as matches.
    pub(super) fn result_method(
        &mut self,
        b: HExpr,
        m: &ast::Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> HExpr {
        let Ty::Enum(en) = b.ty else { unreachable!() };
        let (t, e) = self.tab.enums[en as usize].result.unwrap();
        let want = match m.name.as_str() {
            "is_ok" | "is_err" | "unwrap" => 0,
            "unwrap_or" => 1,
            other => {
                let n = self.ty_name(b.ty);
                self.err(
                    Diagnostic::error("E0114", format!("no method `{other}` on type `{n}`"), m.span)
                        .with_help("a `Result` has `is_ok`, `is_err`, `unwrap` and `unwrap_or`; use `match` for the rest"),
                );
                return hx(Ty::Error, HKind::Error, span);
            }
        };
        if args.len() != want {
            self.arity_error(&m.name, want, args.len(), span, None);
            return hx(Ty::Error, HKind::Error, span);
        }
        let rty = b.ty;
        let variant_pat = |vi: u16, sub: HPat| HPat {
            ty: rty,
            kind: HPatKind::Variant {
                en,
                variant: vi,
                subs: vec![sub],
            },
            span,
        };
        let wild = |ty: Ty| HPat {
            ty,
            kind: HPatKind::Wild,
            span,
        };
        let (ty, arms) = match m.name.as_str() {
            "is_ok" | "is_err" => {
                let ok_is = m.name == "is_ok";
                let lit = |v: bool| hx(Ty::Bool, HKind::Bool(v), span);
                (
                    Ty::Bool,
                    vec![
                        HArm {
                            pat: variant_pat(0, wild(t)),
                            guard: None,
                            body: lit(ok_is),
                        },
                        HArm {
                            pat: variant_pat(1, wild(e)),
                            guard: None,
                            body: lit(!ok_is),
                        },
                    ],
                )
            }
            name => {
                let l = self.hidden("$ok", t, false);
                let ok_arm = HArm {
                    pat: variant_pat(
                        0,
                        HPat {
                            ty: t,
                            kind: HPatKind::Bind(l),
                            span,
                        },
                    ),
                    guard: None,
                    body: hx(t, HKind::Local(l), span),
                };
                let err_body = if name == "unwrap" {
                    hx(Ty::Never, HKind::Fail(Fail::ErrUnwrap), span)
                } else {
                    let d = self.expr(&args[0].expr, Some(t));
                    self.coerce(d, t, "default value")
                };
                (
                    t,
                    vec![
                        ok_arm,
                        HArm {
                            pat: variant_pat(1, wild(e)),
                            guard: None,
                            body: err_body,
                        },
                    ],
                )
            }
        };
        hx(
            ty,
            HKind::Match {
                scrut: Box::new(b),
                arms,
            },
            span,
        )
    }
}
