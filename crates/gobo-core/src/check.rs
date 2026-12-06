//! The type checker: AST -> HIR. Local bidirectional inference (an expected type flows down, so
//! `Vec3(0, 1, 0)` and `let x: float = 2` accept integer literals), no implicit `int`<->`float`
//! conversion otherwise. Errors carry codes (`E01xx`), spans, secondary labels and help text.
use crate::hir::*;
use crate::ty::*;
use gobo_syntax::ast::{self, BinOp, ExprKind, UnOp};
use gobo_syntax::{Diagnostic, Span};
use std::collections::HashMap;

pub fn check(module: &ast::Module, host: &[HostSig]) -> Result<Hir, Vec<Diagnostic>> {
    let mut cx = Checker {
        host,
        structs: Vec::new(),
        struct_ids: HashMap::new(),
        fn_sigs: Vec::new(),
        fn_ids: HashMap::new(),
        diags: Vec::new(),
        locals: Vec::new(),
        decl_spans: Vec::new(),
        scope: Vec::new(),
        ret: Ty::Unit,
    };
    let fns = cx.run(module);
    if cx.diags.is_empty() {
        Ok(Hir {
            structs: cx.structs,
            fns,
            host: host.to_vec(),
        })
    } else {
        Err(cx.diags)
    }
}

struct FnSig {
    params: Vec<(Ty, bool)>,
    ret: Ty,
    span: Span,
}

struct Checker<'h> {
    host: &'h [HostSig],
    structs: Vec<StructInfo>,
    struct_ids: HashMap<String, u32>,
    fn_sigs: Vec<FnSig>,
    fn_ids: HashMap<String, u32>,
    diags: Vec<Diagnostic>,
    // current function
    locals: Vec<Local>,
    decl_spans: Vec<Span>,
    scope: Vec<(String, LocalId)>,
    ret: Ty,
}

fn hx(ty: Ty, kind: HKind, span: Span) -> HExpr {
    HExpr { ty, kind, span }
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let c = usize::from(a[i - 1] != b[j - 1]);
            cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + c));
        }
        prev = cur;
    }
    prev[b.len()]
}

fn suggest<'a>(name: &str, cands: impl Iterator<Item = &'a str>) -> Option<String> {
    let max = (name.len() / 3).max(1);
    cands
        .map(|c| (edit_distance(name, c), c))
        .filter(|(d, _)| *d <= max)
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c.to_string())
}

impl Checker<'_> {
    fn ty_name(&self, t: Ty) -> String {
        Types {
            structs: &self.structs,
        }
        .name(t)
    }
    fn err(&mut self, d: Diagnostic) {
        self.diags.push(d);
    }

    // ---- items --------------------------------------------------------------------------

    fn run(&mut self, m: &ast::Module) -> Vec<HirFn> {
        // 1. struct names
        let decls: Vec<&ast::StructDecl> = m
            .items
            .iter()
            .filter_map(|i| {
                if let ast::Item::Struct(s) = i {
                    Some(s)
                } else {
                    None
                }
            })
            .collect();
        let mut decl_ids: Vec<Option<u32>> = Vec::new();
        for s in &decls {
            if self.struct_ids.contains_key(&s.name.name) {
                self.err(Diagnostic::error(
                    "E0120",
                    format!("struct `{}` is defined twice", s.name.name),
                    s.name.span,
                ));
                decl_ids.push(None);
                continue;
            }
            let id = self.structs.len() as u32;
            self.struct_ids.insert(s.name.name.clone(), id);
            self.structs.push(StructInfo {
                name: s.name.name.clone(),
                fields: Vec::new(),
                width: 0,
            });
            decl_ids.push(Some(id));
        }
        // 2. field types
        let mut field_tys: Vec<Vec<(String, Ty, Span)>> = vec![Vec::new(); self.structs.len()];
        for (s, id) in decls.iter().zip(&decl_ids) {
            let Some(id) = *id else { continue };
            for f in &s.fields {
                let t = self.resolve_type(&f.ty);
                if t.is_rc() {
                    self.err(
                        Diagnostic::error(
                            "E0121",
                            "list fields are not supported in structs yet",
                            f.ty.span,
                        )
                        .with_help(
                            "L0 structs hold only `int`, `float`, `bool`, `Vec3` and other structs",
                        ),
                    );
                }
                if field_tys[id as usize]
                    .iter()
                    .any(|(n, ..)| *n == f.name.name)
                {
                    self.err(Diagnostic::error(
                        "E0125",
                        format!("field `{}` is defined twice", f.name.name),
                        f.name.span,
                    ));
                    continue;
                }
                field_tys[id as usize].push((f.name.name.clone(), t, f.name.span));
            }
        }
        // 3. layout (with cycle detection)
        let mut state = vec![0u8; self.structs.len()]; // 0 new, 1 visiting, 2 done
        for i in 0..self.structs.len() {
            self.layout(i, &field_tys, &mut state);
        }
        // 4. function signatures
        let fn_decls: Vec<&ast::FnDecl> = m
            .items
            .iter()
            .filter_map(|i| {
                if let ast::Item::Fn(f) = i {
                    Some(f)
                } else {
                    None
                }
            })
            .collect();
        let mut sig_of_decl = Vec::new();
        for f in &fn_decls {
            let params: Vec<(Ty, bool)> = f
                .params
                .iter()
                .map(|p| {
                    let t = self.resolve_type(&p.ty);
                    if p.var && t.is_rc() {
                        self.err(Diagnostic::error(
                            "E0126",
                            "`var` list parameters are not supported in L0",
                            p.ty.span,
                        ));
                    }
                    (t, p.var)
                })
                .collect();
            let ret = f.ret.as_ref().map_or(Ty::Unit, |t| self.resolve_type(t));
            if params.iter().any(|(_, v)| *v) && ret != Ty::Unit {
                self.err(
                    Diagnostic::error("E0127", "a function with `var` parameters must return `()`", f.name.span)
                        .with_help("L0 writes `var` parameters back through the argument slots; return the new value instead"),
                );
            }
            if let Some(&first_id) = self.fn_ids.get(&f.name.name) {
                let first = self.fn_sigs[first_id as usize].span;
                self.err(
                    Diagnostic::error(
                        "E0120",
                        format!("function `{}` is defined twice", f.name.name),
                        f.name.span,
                    )
                    .with_label(first, "first defined here"),
                );
                sig_of_decl.push(None);
                continue;
            }
            if self.host.iter().any(|h| h.name == f.name.name) {
                self.err(Diagnostic::error(
                    "E0124",
                    format!(
                        "function `{}` conflicts with a host function of the same name",
                        f.name.name
                    ),
                    f.name.span,
                ));
            }
            let id = self.fn_sigs.len() as u32;
            self.fn_ids.insert(f.name.name.clone(), id);
            self.fn_sigs.push(FnSig {
                params,
                ret,
                span: f.name.span,
            });
            sig_of_decl.push(Some(id));
        }
        // 5. bodies
        let mut out: Vec<Option<HirFn>> = (0..self.fn_sigs.len()).map(|_| None).collect();
        for (f, id) in fn_decls.iter().zip(sig_of_decl) {
            let Some(id) = id else { continue };
            out[id as usize] = Some(self.fn_body(f, id));
        }
        out.into_iter().flatten().collect()
    }

    fn layout(&mut self, i: usize, ftys: &[Vec<(String, Ty, Span)>], state: &mut [u8]) -> u16 {
        match state[i] {
            2 => return self.structs[i].width,
            1 => return 0,
            _ => {}
        }
        state[i] = 1;
        let mut off = 0u16;
        let mut fields = Vec::new();
        for (name, ty, span) in &ftys[i] {
            let w = match ty {
                Ty::Struct(j) => {
                    if state[*j as usize] == 1 {
                        let n = self.structs[i].name.clone();
                        self.err(Diagnostic::error(
                            "E0123",
                            format!("struct `{n}` contains itself and would have infinite size"),
                            *span,
                        ));
                        0
                    } else {
                        self.layout(*j as usize, ftys, state)
                    }
                }
                other => Types {
                    structs: &self.structs,
                }
                .width(*other),
            };
            fields.push(FieldInfo {
                name: name.clone(),
                ty: *ty,
                offset: off,
            });
            off += w;
        }
        self.structs[i].fields = fields;
        self.structs[i].width = off;
        state[i] = 2;
        off
    }

    fn resolve_type(&mut self, t: &ast::TypeExpr) -> Ty {
        match &t.kind {
            ast::TypeKind::Unit => Ty::Unit,
            ast::TypeKind::Error => Ty::Error,
            ast::TypeKind::List(inner) => {
                let it = self.resolve_type(inner);
                match Elem::of(it) {
                    Some(e) => Ty::List(e),
                    None => {
                        if it != Ty::Error {
                            let n = self.ty_name(it);
                            self.err(
                                Diagnostic::error(
                                    "E0128",
                                    format!("lists of `{n}` are not supported yet"),
                                    t.span,
                                )
                                .with_help("L0 lists hold `int`, `float` or `bool`"),
                            );
                        }
                        Ty::Error
                    }
                }
            }
            ast::TypeKind::Named(n) => match n.as_str() {
                "int" => Ty::Int,
                "float" => Ty::Float,
                "bool" => Ty::Bool,
                "Vec3" => Ty::Vec3,
                _ => {
                    if let Some(&id) = self.struct_ids.get(n) {
                        Ty::Struct(id)
                    } else {
                        let cands = ["int", "float", "bool", "Vec3"]
                            .into_iter()
                            .chain(self.struct_ids.keys().map(String::as_str));
                        let mut d = Diagnostic::error(
                            "E0122",
                            format!("cannot find type `{n}` in this scope"),
                            t.span,
                        );
                        if let Some(s) = suggest(n, cands) {
                            d = d.with_help(format!("a type with a similar name exists: `{s}`"));
                        }
                        self.err(d);
                        Ty::Error
                    }
                }
            },
        }
    }

    fn fn_body(&mut self, f: &ast::FnDecl, id: u32) -> HirFn {
        self.locals.clear();
        self.decl_spans.clear();
        self.scope.clear();
        let sig_params = self.fn_sigs[id as usize].params.clone();
        let ret = self.fn_sigs[id as usize].ret;
        self.ret = ret;
        let mut params = Vec::new();
        for (p, (ty, var)) in f.params.iter().zip(&sig_params) {
            let l = self.declare(&p.name.name, *ty, *var, p.name.span);
            params.push(HirParam {
                local: l,
                var: *var,
            });
        }
        let body = self.block(&f.body, Some(ret));
        // the body's value (or divergence) must match the return type
        if body.ty != Ty::Never && body.ty != Ty::Error && ret != Ty::Error {
            if body.ty == Ty::Unit && ret != Ty::Unit {
                let span = f.body.span;
                let end = Span::new(span.end.saturating_sub(1), span.end);
                let rn = self.ty_name(ret);
                self.err(
                    Diagnostic::error(
                        "E0105",
                        format!(
                            "function `{}` must return `{rn}`, but its body ends without a value",
                            f.name.name
                        ),
                        end,
                    )
                    .with_label(
                        f.ret.as_ref().map_or(f.name.span, |t| t.span),
                        "return type declared here",
                    )
                    .with_help("end the body with an expression (no trailing `;`) or use `return`"),
                );
            } else if body.ty != ret {
                self.mismatch(ret, body.ty, body.span, "function body");
            }
        }
        HirFn {
            name: f.name.name.clone(),
            params,
            ret,
            locals: std::mem::take(&mut self.locals),
            body,
            span: f.span,
        }
    }

    // ---- scopes -------------------------------------------------------------------------

    fn declare(&mut self, name: &str, ty: Ty, mutable: bool, span: Span) -> LocalId {
        let id = self.locals.len() as LocalId;
        self.locals.push(Local {
            name: name.to_string(),
            ty,
            mutable,
        });
        self.decl_spans.push(span);
        self.scope.push((name.to_string(), id));
        id
    }
    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.scope
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id)
    }

    // ---- diagnostics helpers ------------------------------------------------------------

    fn mismatch(&mut self, want: Ty, got: Ty, span: Span, what: &str) {
        let (w, g) = (self.ty_name(want), self.ty_name(got));
        let mut d = Diagnostic::error(
            "E0100",
            format!("mismatched types: expected `{w}`, found `{g}`"),
            span,
        )
        .with_label(span, format!("this {what} has type `{g}`"));
        match (want, got) {
            (Ty::Float, Ty::Int) => {
                d = d
                    .with_help("convert with `as float`, or write the literal with a decimal point")
            }
            (Ty::Int, Ty::Float) => {
                d = d.with_help("convert with `as int` (it truncates toward zero)")
            }
            _ => {}
        }
        self.err(d);
    }

    fn coerce(&mut self, e: HExpr, want: Ty, what: &str) -> HExpr {
        if e.ty == want || matches!(e.ty, Ty::Never | Ty::Error) || want == Ty::Error {
            return e;
        }
        self.mismatch(want, e.ty, e.span, what);
        e
    }

    // ---- blocks and statements ----------------------------------------------------------

    fn block(&mut self, b: &ast::Block, expect: Option<Ty>) -> HExpr {
        let mark = self.scope.len();
        let mut stmts = Vec::new();
        let mut last_diverges = false;
        for s in &b.stmts {
            match s {
                ast::Stmt::Let(l) => {
                    let ann = l.ty.as_ref().map(|t| self.resolve_type(t));
                    let init = self.expr(&l.init, ann);
                    let init = match ann {
                        Some(t) => self.coerce(init, t, "initializer"),
                        None => init,
                    };
                    let ty = ann.unwrap_or(init.ty);
                    if ty == Ty::Unit {
                        self.err(
                            Diagnostic::error(
                                "E0140",
                                "cannot bind a value of type `()` to a variable",
                                l.init.span,
                            )
                            .with_help("the expression produces no value"),
                        );
                    }
                    let ty = if ty == Ty::Never { Ty::Error } else { ty };
                    let id = self.declare(&l.name.name, ty, l.mutable, l.name.span);
                    stmts.push(HStmt::Let(id, init));
                    last_diverges = false;
                }
                ast::Stmt::Expr(e) => {
                    let h = self.expr(e, None);
                    last_diverges = h.ty == Ty::Never;
                    stmts.push(HStmt::Expr(h));
                }
            }
        }
        let tail = b.tail.as_ref().map(|t| Box::new(self.expr(t, expect)));
        self.scope.truncate(mark);
        let ty = match &tail {
            Some(t) => t.ty,
            None if last_diverges => Ty::Never,
            None => Ty::Unit,
        };
        hx(ty, HKind::Block(stmts, tail), b.span)
    }

    // ---- expressions --------------------------------------------------------------------

    fn expr(&mut self, e: &ast::Expr, expect: Option<Ty>) -> HExpr {
        let span = e.span;
        match &e.kind {
            ExprKind::Error => hx(Ty::Error, HKind::Error, span),
            ExprKind::Int(v) => {
                if expect == Some(Ty::Float) {
                    hx(Ty::Float, HKind::Float(*v as f64), span)
                } else {
                    hx(Ty::Int, HKind::Int(*v), span)
                }
            }
            ExprKind::Float(v) => hx(Ty::Float, HKind::Float(*v), span),
            ExprKind::Bool(v) => hx(Ty::Bool, HKind::Bool(*v), span),
            ExprKind::Path(name) => match self.lookup(name) {
                Some(id) => hx(self.locals[id as usize].ty, HKind::Local(id), span),
                None => {
                    if self.fn_ids.contains_key(name) || self.host.iter().any(|h| h.name == *name) {
                        self.err(
                            Diagnostic::error(
                                "E0101",
                                format!("`{name}` is a function, not a value"),
                                span,
                            )
                            .with_help(format!("call it: `{name}(...)`")),
                        );
                    } else {
                        let mut d = Diagnostic::error(
                            "E0101",
                            format!("cannot find value `{name}` in this scope"),
                            span,
                        );
                        if let Some(s) = suggest(name, self.scope.iter().map(|(n, _)| n.as_str())) {
                            d = d.with_help(format!("a local with a similar name exists: `{s}`"));
                        }
                        self.err(d);
                    }
                    hx(Ty::Error, HKind::Error, span)
                }
            },
            ExprKind::Unary(op, inner) => self.unary(*op, inner, expect, span),
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, span),
            ExprKind::Assign { op, lhs, rhs } => self.assign(*op, lhs, rhs, span),
            ExprKind::Call { callee, args } => self.call(callee, args, span),
            ExprKind::Field(base, name) => {
                let b = self.expr(base, None);
                self.field(b, name, span)
            }
            ExprKind::Index(base, idx) => {
                let b = self.expr(base, None);
                let i = self.expr(idx, Some(Ty::Int));
                let i = self.coerce(i, Ty::Int, "index");
                match b.ty {
                    Ty::List(el) => hx(el.ty(), HKind::Index(Box::new(b), Box::new(i)), span),
                    Ty::Error => hx(Ty::Error, HKind::Error, span),
                    other => {
                        let n = self.ty_name(other);
                        self.err(Diagnostic::error(
                            "E0107",
                            format!("cannot index into a value of type `{n}`"),
                            span,
                        ));
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
            ExprKind::Cast(inner, t) => {
                let to = self.resolve_type(t);
                let v = self.expr(inner, None);
                let ok = matches!(
                    (v.ty, to),
                    (Ty::Int, Ty::Float)
                        | (Ty::Float, Ty::Int)
                        | (Ty::Int, Ty::Int)
                        | (Ty::Float, Ty::Float)
                        | (Ty::Bool, Ty::Int)
                );
                if !ok && v.ty != Ty::Error && to != Ty::Error {
                    let (a, b) = (self.ty_name(v.ty), self.ty_name(to));
                    self.err(
                        Diagnostic::error("E0108", format!("cannot cast `{a}` as `{b}`"), span)
                            .with_help(
                                "`as` converts between `int` and `float` (and `bool` to `int`)",
                            ),
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                hx(to, HKind::Cast(Box::new(v)), span)
            }
            ExprKind::If { cond, then, els } => {
                let c = self.expr(cond, Some(Ty::Bool));
                let c = self.coerce(c, Ty::Bool, "condition");
                let t = self.block(then, expect);
                match els {
                    None => {
                        if !matches!(t.ty, Ty::Unit | Ty::Never | Ty::Error) {
                            let n = self.ty_name(t.ty);
                            self.err(
                                Diagnostic::error("E0109", format!("`if` without `else` must have type `()`, found `{n}`"), t.span)
                                    .with_help("add an `else` branch, or end the block with `;` to discard the value"),
                            );
                        }
                        hx(Ty::Unit, HKind::If(Box::new(c), Box::new(t), None), span)
                    }
                    Some(el) => {
                        let ex = self.expr(el, expect);
                        let ty = if t.ty == ex.ty || ex.ty == Ty::Never || ex.ty == Ty::Error {
                            t.ty
                        } else if t.ty == Ty::Never || t.ty == Ty::Error {
                            ex.ty
                        } else {
                            let (a, b) = (self.ty_name(t.ty), self.ty_name(ex.ty));
                            self.err(
                                Diagnostic::error(
                                    "E0100",
                                    format!(
                                        "`if` and `else` have incompatible types: `{a}` and `{b}`"
                                    ),
                                    ex.span,
                                )
                                .with_label(t.span, format!("the `if` branch has type `{a}`")),
                            );
                            Ty::Error
                        };
                        hx(
                            ty,
                            HKind::If(Box::new(c), Box::new(t), Some(Box::new(ex))),
                            span,
                        )
                    }
                }
            }
            ExprKind::While { cond, body } => {
                let c = self.expr(cond, Some(Ty::Bool));
                let c = self.coerce(c, Ty::Bool, "condition");
                let b = self.block(body, None);
                if !matches!(b.ty, Ty::Unit | Ty::Never | Ty::Error) {
                    let n = self.ty_name(b.ty);
                    self.err(
                        Diagnostic::error(
                            "E0109",
                            format!("the body of `while` must have type `()`, found `{n}`"),
                            b.span,
                        )
                        .with_help("end the last expression with `;` to discard its value"),
                    );
                }
                hx(Ty::Unit, HKind::While(Box::new(c), Box::new(b)), span)
            }
            ExprKind::Return(v) => {
                let ret = self.ret;
                let val = match v {
                    Some(x) => {
                        let h = self.expr(x, Some(ret));
                        Some(Box::new(self.coerce(h, ret, "returned value")))
                    }
                    None => {
                        if ret != Ty::Unit && ret != Ty::Error {
                            let n = self.ty_name(ret);
                            self.err(Diagnostic::error(
                                "E0105",
                                format!("`return` needs a value of type `{n}`"),
                                span,
                            ));
                        }
                        None
                    }
                };
                hx(Ty::Never, HKind::Return(val), span)
            }
            ExprKind::Block(b) => self.block(b, expect),
            ExprKind::StructLit { name, fields } => self.struct_lit(name, fields, span),
            ExprKind::List(items) => {
                let want_elem = match expect {
                    Some(Ty::List(e)) => Some(e.ty()),
                    _ => None,
                };
                if items.is_empty() {
                    return match expect {
                        Some(t @ Ty::List(_)) => hx(t, HKind::List(vec![]), span),
                        _ => {
                            self.err(
                                Diagnostic::error(
                                    "E0141",
                                    "cannot infer the element type of an empty list",
                                    span,
                                )
                                .with_help("annotate it: `let xs: [float] = []`"),
                            );
                            hx(Ty::Error, HKind::Error, span)
                        }
                    };
                }
                let mut hs: Vec<HExpr> = Vec::new();
                let mut elem = want_elem;
                for it in items {
                    let h = self.expr(it, elem);
                    if elem.is_none() && h.ty != Ty::Error {
                        elem = Some(h.ty);
                    }
                    let want = elem.unwrap_or(h.ty);
                    hs.push(self.coerce(h, want, "list element"));
                }
                match elem.and_then(Elem::of) {
                    Some(el) => hx(Ty::List(el), HKind::List(hs), span),
                    None => {
                        if elem != Some(Ty::Error) {
                            self.err(Diagnostic::error(
                                "E0128",
                                "lists hold `int`, `float` or `bool` in L0",
                                span,
                            ));
                        }
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
        }
    }

    fn unary(&mut self, op: UnOp, inner: &ast::Expr, expect: Option<Ty>, span: Span) -> HExpr {
        match op {
            UnOp::Not => {
                let v = self.expr(inner, Some(Ty::Bool));
                let v = self.coerce(v, Ty::Bool, "operand of `not`");
                hx(Ty::Bool, HKind::Unary(op, Box::new(v)), span)
            }
            UnOp::Neg => {
                let v = self.expr(inner, expect);
                match (v.ty, &v.kind) {
                    (Ty::Int, HKind::Int(n)) => hx(Ty::Int, HKind::Int(n.wrapping_neg()), span),
                    (Ty::Float, HKind::Float(n)) => hx(Ty::Float, HKind::Float(-n), span),
                    (Ty::Int | Ty::Float | Ty::Vec3, _) => {
                        hx(v.ty, HKind::Unary(op, Box::new(v)), span)
                    }
                    (Ty::Error, _) => v,
                    (other, _) => {
                        let n = self.ty_name(other);
                        self.err(Diagnostic::error(
                            "E0106",
                            format!("cannot negate a value of type `{n}`"),
                            span,
                        ));
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
        }
    }

    fn binop_ty(op: BinOp, l: Ty, r: Ty) -> Option<Ty> {
        use BinOp::*;
        match op {
            Add | Sub => match (l, r) {
                (Ty::Int, Ty::Int) => Some(Ty::Int),
                (Ty::Float, Ty::Float) => Some(Ty::Float),
                (Ty::Vec3, Ty::Vec3) => Some(Ty::Vec3),
                _ => None,
            },
            Mul => match (l, r) {
                (Ty::Int, Ty::Int) => Some(Ty::Int),
                (Ty::Float, Ty::Float) => Some(Ty::Float),
                (Ty::Vec3, Ty::Float) | (Ty::Float, Ty::Vec3) => Some(Ty::Vec3),
                _ => None,
            },
            Div => match (l, r) {
                (Ty::Int, Ty::Int) => Some(Ty::Int),
                (Ty::Float, Ty::Float) => Some(Ty::Float),
                (Ty::Vec3, Ty::Float) => Some(Ty::Vec3),
                _ => None,
            },
            Rem => (l == Ty::Int && r == Ty::Int).then_some(Ty::Int),
            Eq | Ne => (l == r && matches!(l, Ty::Int | Ty::Float | Ty::Bool)).then_some(Ty::Bool),
            Lt | Le | Gt | Ge => (l == r && l.is_numeric()).then_some(Ty::Bool),
            And | Or => (l == Ty::Bool && r == Ty::Bool).then_some(Ty::Bool),
        }
    }

    fn is_int_literal(e: &ast::Expr) -> bool {
        match &e.kind {
            ExprKind::Int(_) => true,
            ExprKind::Unary(UnOp::Neg, i) => Self::is_int_literal(i),
            _ => false,
        }
    }

    fn binary(&mut self, op: BinOp, l: &ast::Expr, r: &ast::Expr, span: Span) -> HExpr {
        let logical = matches!(op, BinOp::And | BinOp::Or);
        // `2 * x`: when the left side is an integer literal, let the right side decide its type
        let (lh, rh) = if !logical && Self::is_int_literal(l) && !Self::is_int_literal(r) {
            let rh = self.expr(r, None);
            let want = if matches!(rh.ty, Ty::Float | Ty::Vec3) {
                Ty::Float
            } else {
                rh.ty
            };
            let lh = self.expr(l, Some(want));
            (lh, rh)
        } else {
            let lh = self.expr(l, if logical { Some(Ty::Bool) } else { None });
            let want = if logical {
                Ty::Bool
            } else if lh.ty == Ty::Vec3 && matches!(op, BinOp::Mul | BinOp::Div) {
                Ty::Float
            } else {
                lh.ty
            };
            let rh = self.expr(r, Some(want));
            (lh, rh)
        };
        if lh.ty == Ty::Error || rh.ty == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        match Self::binop_ty(op, lh.ty, rh.ty) {
            Some(t) => hx(t, HKind::Binary(op, Box::new(lh), Box::new(rh)), span),
            None => {
                let (a, b) = (self.ty_name(lh.ty), self.ty_name(rh.ty));
                let sym = match op {
                    BinOp::Add => "+",
                    BinOp::Sub => "-",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Rem => "%",
                    BinOp::Eq => "==",
                    BinOp::Ne => "!=",
                    BinOp::Lt => "<",
                    BinOp::Le => "<=",
                    BinOp::Gt => ">",
                    BinOp::Ge => ">=",
                    BinOp::And => "and",
                    BinOp::Or => "or",
                };
                let mut d = Diagnostic::error(
                    "E0106",
                    format!("cannot apply `{sym}` to `{a}` and `{b}`"),
                    span,
                )
                .with_label(lh.span, format!("`{a}`"))
                .with_label(rh.span, format!("`{b}`"));
                if matches!((lh.ty, rh.ty), (Ty::Int, Ty::Float) | (Ty::Float, Ty::Int)) {
                    d = d.with_help("there is no implicit conversion between `int` and `float`: use `as float` or `as int`");
                }
                self.err(d);
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    // ---- places -------------------------------------------------------------------------

    fn place(&mut self, e: &ast::Expr) -> Option<Place> {
        match &e.kind {
            ExprKind::Path(name) => {
                let Some(id) = self.lookup(name) else {
                    let mut d = Diagnostic::error(
                        "E0101",
                        format!("cannot find value `{name}` in this scope"),
                        e.span,
                    );
                    if let Some(s) = suggest(name, self.scope.iter().map(|(n, _)| n.as_str())) {
                        d = d.with_help(format!("a local with a similar name exists: `{s}`"));
                    }
                    self.err(d);
                    return None;
                };
                Some(Place {
                    root: id,
                    off: 0,
                    comp: None,
                    index: None,
                    ty: self.locals[id as usize].ty,
                })
            }
            ExprKind::Field(base, name) => {
                let mut p = self.place(base)?;
                if p.comp.is_some() || p.index.is_some() {
                    return None;
                }
                match p.ty {
                    Ty::Struct(sid) => {
                        let f = self.structs[sid as usize]
                            .fields
                            .iter()
                            .find(|f| f.name == name.name)
                            .cloned();
                        match f {
                            Some(f) => {
                                p.off += f.offset;
                                p.ty = f.ty;
                                Some(p)
                            }
                            None => {
                                self.no_field(p.ty, name);
                                None
                            }
                        }
                    }
                    Ty::Vec3 => match name.name.as_str() {
                        "x" | "y" | "z" => {
                            p.comp = Some(name.name.as_bytes()[0] - b'x');
                            p.ty = Ty::Float;
                            Some(p)
                        }
                        _ => {
                            self.no_field(Ty::Vec3, name);
                            None
                        }
                    },
                    Ty::Error => None,
                    other => {
                        self.no_field(other, name);
                        None
                    }
                }
            }
            ExprKind::Index(base, idx) => {
                let mut p = self.place(base)?;
                let Ty::List(el) = p.ty else {
                    let n = self.ty_name(p.ty);
                    self.err(Diagnostic::error(
                        "E0107",
                        format!("cannot index into a value of type `{n}`"),
                        e.span,
                    ));
                    return None;
                };
                if p.off != 0 || p.comp.is_some() || p.index.is_some() {
                    return None;
                }
                let i = self.expr(idx, Some(Ty::Int));
                let i = self.coerce(i, Ty::Int, "index");
                p.index = Some(Box::new(i));
                p.ty = el.ty();
                Some(p)
            }
            _ => {
                self.err(
                    Diagnostic::error("E0111", "this expression cannot be assigned to", e.span)
                        .with_help("the left side must be a variable, a field, a `Vec3` component or a list element"),
                );
                None
            }
        }
    }

    fn no_field(&mut self, ty: Ty, name: &ast::Ident) {
        let n = self.ty_name(ty);
        let mut d = Diagnostic::error(
            "E0103",
            format!("type `{n}` has no field `{}`", name.name),
            name.span,
        );
        match ty {
            Ty::Struct(sid) => {
                if let Some(s) = suggest(
                    &name.name,
                    self.structs[sid as usize]
                        .fields
                        .iter()
                        .map(|f| f.name.as_str()),
                ) {
                    d = d.with_help(format!("a field with a similar name exists: `{s}`"));
                }
            }
            Ty::Vec3 => d = d.with_help("`Vec3` has the fields `x`, `y` and `z`"),
            _ => {}
        }
        self.err(d);
    }

    fn place_expr(&self, p: &Place, span: Span) -> HExpr {
        let root_ty = self.locals[p.root as usize].ty;
        let mut e = hx(root_ty, HKind::Local(p.root), span);
        if let Some(idx) = &p.index {
            return hx(p.ty, HKind::Index(Box::new(e), idx.clone()), span);
        }
        if let Some(c) = p.comp {
            // the Vec3 that holds the component, at `off`
            if p.off != 0 || root_ty != Ty::Vec3 {
                e = hx(Ty::Vec3, HKind::Field(Box::new(e), p.off), span);
            }
            return hx(Ty::Float, HKind::Comp(Box::new(e), c), span);
        }
        if p.off != 0 || p.ty != root_ty {
            e = hx(p.ty, HKind::Field(Box::new(e), p.off), span);
        }
        e
    }

    fn check_mutable(&mut self, p: &Place, span: Span, what: &str) -> bool {
        let l = &self.locals[p.root as usize];
        if l.mutable {
            return true;
        }
        let name = l.name.clone();
        let decl = self.decl_spans[p.root as usize];
        self.err(
            Diagnostic::error(
                "E0110",
                format!("cannot {what} `{name}` because it is not declared with `var`"),
                span,
            )
            .with_label(decl, format!("`{name}` is declared here without `var`"))
            .with_help(format!(
                "declare it with `var {name}` (or take the parameter as `var {name}: ...`)"
            )),
        );
        false
    }

    fn assign(&mut self, op: Option<BinOp>, lhs: &ast::Expr, rhs: &ast::Expr, span: Span) -> HExpr {
        let unit_err = hx(Ty::Error, HKind::Error, span);
        let Some(place) = self.place(lhs) else {
            // still check the right side for its own errors
            self.expr(rhs, None);
            return unit_err;
        };
        let ok = self.check_mutable(&place, lhs.span, "assign to");
        let r = self.expr(rhs, Some(place.ty));
        let value = match op {
            None => self.coerce(r, place.ty, "value"),
            Some(bop) => {
                let cur = self.place_expr(&place, lhs.span);
                if cur.ty == Ty::Error || r.ty == Ty::Error {
                    return unit_err;
                }
                match Self::binop_ty(bop, cur.ty, r.ty) {
                    Some(t) if t == cur.ty => {
                        hx(t, HKind::Binary(bop, Box::new(cur), Box::new(r)), span)
                    }
                    _ => {
                        let (a, b) = (self.ty_name(cur.ty), self.ty_name(r.ty));
                        self.err(Diagnostic::error(
                            "E0106",
                            format!("cannot apply this compound assignment to `{a}` and `{b}`"),
                            span,
                        ));
                        return unit_err;
                    }
                }
            }
        };
        if !ok {
            return unit_err;
        }
        hx(Ty::Unit, HKind::Assign(place, Box::new(value)), span)
    }

    fn field(&mut self, b: HExpr, name: &ast::Ident, span: Span) -> HExpr {
        match b.ty {
            Ty::Struct(sid) => {
                let f = self.structs[sid as usize]
                    .fields
                    .iter()
                    .find(|f| f.name == name.name)
                    .cloned();
                match f {
                    Some(f) => hx(f.ty, HKind::Field(Box::new(b), f.offset), span),
                    None => {
                        self.no_field(b.ty, name);
                        hx(Ty::Error, HKind::Error, span)
                    }
                }
            }
            Ty::Vec3 => match name.name.as_str() {
                "x" | "y" | "z" => hx(
                    Ty::Float,
                    HKind::Comp(Box::new(b), name.name.as_bytes()[0] - b'x'),
                    span,
                ),
                _ => {
                    self.no_field(Ty::Vec3, name);
                    hx(Ty::Error, HKind::Error, span)
                }
            },
            Ty::Error => hx(Ty::Error, HKind::Error, span),
            other => {
                self.no_field(other, name);
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    fn struct_lit(
        &mut self,
        name: &ast::Ident,
        fields: &[(ast::Ident, ast::Expr)],
        span: Span,
    ) -> HExpr {
        let Some(&sid) = self.struct_ids.get(&name.name) else {
            let mut d = Diagnostic::error(
                "E0122",
                format!("cannot find struct `{}` in this scope", name.name),
                name.span,
            );
            if let Some(s) = suggest(&name.name, self.struct_ids.keys().map(String::as_str)) {
                d = d.with_help(format!("a struct with a similar name exists: `{s}`"));
            }
            self.err(d);
            return hx(Ty::Error, HKind::Error, span);
        };
        let info = self.structs[sid as usize].clone();
        let mut vals: Vec<Option<HExpr>> = vec![None; info.fields.len()];
        for (fname, fval) in fields {
            match info.fields.iter().position(|f| f.name == fname.name) {
                Some(i) => {
                    let h = self.expr(fval, Some(info.fields[i].ty));
                    let h = self.coerce(h, info.fields[i].ty, "field value");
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
                    let mut d = Diagnostic::error(
                        "E0103",
                        format!("struct `{}` has no field `{}`", info.name, fname.name),
                        fname.span,
                    );
                    if let Some(s) =
                        suggest(&fname.name, info.fields.iter().map(|f| f.name.as_str()))
                    {
                        d = d.with_help(format!("a field with a similar name exists: `{s}`"));
                    }
                    self.err(d);
                    self.expr(fval, None);
                }
            }
        }
        let missing: Vec<&str> = info
            .fields
            .iter()
            .zip(&vals)
            .filter(|(_, v)| v.is_none())
            .map(|(f, _)| f.name.as_str())
            .collect();
        if !missing.is_empty() {
            self.err(
                Diagnostic::error(
                    "E0129",
                    format!(
                        "missing field{} in `{}`: {}",
                        if missing.len() > 1 { "s" } else { "" },
                        info.name,
                        missing.join(", ")
                    ),
                    span,
                )
                .with_help("every field must be given (defaults arrive with `export` in L1)"),
            );
            return hx(Ty::Error, HKind::Error, span);
        }
        let list = info
            .fields
            .iter()
            .zip(vals)
            .map(|(f, v)| (f.offset, v.unwrap()))
            .collect();
        hx(Ty::Struct(sid), HKind::StructLit(list), span)
    }

    // ---- calls --------------------------------------------------------------------------

    fn arity_error(&mut self, name: &str, want: usize, got: usize, span: Span, def: Option<Span>) {
        let mut d = Diagnostic::error(
            "E0130",
            format!(
                "`{name}` takes {want} argument{} but {got} {} supplied",
                if want == 1 { "" } else { "s" },
                if got == 1 { "was" } else { "were" }
            ),
            span,
        );
        if let Some(s) = def {
            d = d.with_label(s, "defined here");
        }
        self.err(d);
    }

    fn call(&mut self, callee: &ast::Expr, args: &[ast::Arg], span: Span) -> HExpr {
        match &callee.kind {
            ExprKind::Path(name) => self.call_named(name, callee.span, args, span),
            ExprKind::Field(base, m) => self.method(base, m, args, span),
            _ => {
                self.err(Diagnostic::error(
                    "E0112",
                    "only named functions and methods can be called",
                    callee.span,
                ));
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }

    fn plain_args(&mut self, args: &[ast::Arg], tys: &[Ty]) -> Vec<HExpr> {
        args.iter()
            .enumerate()
            .map(|(i, a)| {
                if a.var {
                    self.err(Diagnostic::error(
                        "E0132",
                        "`var` can only be used for `var` parameters",
                        a.expr.span,
                    ));
                }
                let want = tys.get(i).copied();
                let h = self.expr(&a.expr, want);
                match want {
                    Some(t) => self.coerce(h, t, "argument"),
                    None => h,
                }
            })
            .collect()
    }

    fn call_named(&mut self, name: &str, name_span: Span, args: &[ast::Arg], span: Span) -> HExpr {
        // user function
        if let Some(&fid) = self.fn_ids.get(name) {
            let (params, ret, def) = {
                let s = &self.fn_sigs[fid as usize];
                (s.params.clone(), s.ret, s.span)
            };
            if args.len() != params.len() {
                self.arity_error(name, params.len(), args.len(), span, Some(def));
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(ret, HKind::Error, span);
            }
            let mut hargs = Vec::new();
            for (a, (pty, pvar)) in args.iter().zip(&params) {
                if *pvar {
                    if !a.var {
                        self.err(
                            Diagnostic::error(
                                "E0131",
                                "this argument is passed to a `var` parameter and must be written `var x`",
                                a.expr.span,
                            )
                            .with_help("`var` at the call site shows that the callee can change the variable"),
                        );
                    }
                    match self.place(&a.expr) {
                        Some(p) => {
                            self.check_mutable(&p, a.expr.span, "pass as `var`");
                            if p.ty != *pty && p.ty != Ty::Error && *pty != Ty::Error {
                                self.mismatch(*pty, p.ty, a.expr.span, "argument");
                            }
                            let e = self.place_expr(&p, a.expr.span);
                            hargs.push(HArg {
                                expr: e,
                                writeback: Some(p),
                            });
                        }
                        None => hargs.push(HArg {
                            expr: hx(Ty::Error, HKind::Error, a.expr.span),
                            writeback: None,
                        }),
                    }
                } else {
                    if a.var {
                        self.err(Diagnostic::error(
                            "E0132",
                            "the parameter is not `var`: remove `var` here",
                            a.expr.span,
                        ));
                    }
                    let h = self.expr(&a.expr, Some(*pty));
                    let h = self.coerce(h, *pty, "argument");
                    hargs.push(HArg {
                        expr: h,
                        writeback: None,
                    });
                }
            }
            return hx(ret, HKind::Call(Callee::Fn(fid), hargs), span);
        }
        // host function
        if let Some(hid) = self.host.iter().position(|h| h.name == name) {
            let sig = self.host[hid].clone();
            if args.len() != sig.params.len() {
                self.arity_error(name, sig.params.len(), args.len(), span, None);
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(sig.ret, HKind::Error, span);
            }
            let hs = self.plain_args(args, &sig.params);
            let hargs = hs
                .into_iter()
                .map(|expr| HArg {
                    expr,
                    writeback: None,
                })
                .collect();
            return hx(sig.ret, HKind::Call(Callee::Host(hid as u32), hargs), span);
        }
        // intrinsics
        let (tys, ret, which): (&[Ty], Ty, Intrinsic) = match name {
            "Vec3" => (
                &[Ty::Float, Ty::Float, Ty::Float],
                Ty::Vec3,
                Intrinsic::Vec3New,
            ),
            "sqrt" => (&[Ty::Float], Ty::Float, Intrinsic::Sqrt),
            "abs" => (&[Ty::Float], Ty::Float, Intrinsic::Abs),
            "min" => (&[Ty::Float, Ty::Float], Ty::Float, Intrinsic::Min),
            "max" => (&[Ty::Float, Ty::Float], Ty::Float, Intrinsic::Max),
            "dot" => (&[Ty::Vec3, Ty::Vec3], Ty::Float, Intrinsic::Dot),
            "length" => (&[Ty::Vec3], Ty::Float, Intrinsic::Length),
            _ => {
                let cands: Vec<String> = self
                    .fn_ids
                    .keys()
                    .cloned()
                    .chain(self.host.iter().map(|h| h.name.clone()))
                    .chain(["sqrt", "abs", "min", "max", "dot", "length", "Vec3"].map(String::from))
                    .collect();
                let mut d = Diagnostic::error(
                    "E0113",
                    format!("cannot find function `{name}` in this scope"),
                    name_span,
                );
                if let Some(s) = suggest(name, cands.iter().map(String::as_str)) {
                    d = d.with_help(format!("a function with a similar name exists: `{s}`"));
                }
                self.err(d);
                for a in args {
                    self.expr(&a.expr, None);
                }
                return hx(Ty::Error, HKind::Error, span);
            }
        };
        if args.len() != tys.len() {
            self.arity_error(name, tys.len(), args.len(), span, None);
            for a in args {
                self.expr(&a.expr, None);
            }
            return hx(ret, HKind::Error, span);
        }
        let hs = self.plain_args(args, tys);
        let hargs = hs
            .into_iter()
            .map(|expr| HArg {
                expr,
                writeback: None,
            })
            .collect();
        hx(ret, HKind::Call(Callee::Intrinsic(which), hargs), span)
    }

    fn method(&mut self, base: &ast::Expr, m: &ast::Ident, args: &[ast::Arg], span: Span) -> HExpr {
        let b = self.expr(base, None);
        let known = matches!(
            (b.ty, m.name.as_str()),
            (Ty::List(_), "len" | "push")
                | (Ty::Vec3, "length" | "dot")
                | (Ty::Float, "sqrt" | "abs" | "min" | "max")
        );
        if b.ty == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        if !known {
            let n = self.ty_name(b.ty);
            self.err(Diagnostic::error(
                "E0114",
                format!("no method `{}` on type `{n}`", m.name),
                m.span,
            ));
            return hx(Ty::Error, HKind::Error, span);
        }
        let want = match m.name.as_str() {
            "len" | "length" | "sqrt" | "abs" => 0,
            _ => 1,
        };
        if args.len() != want {
            self.arity_error(&m.name, want, args.len(), span, None);
            return hx(Ty::Error, HKind::Error, span);
        }
        match (b.ty, m.name.as_str()) {
            (Ty::List(_), "len") => hx(Ty::Int, HKind::ListLen(Box::new(b)), span),
            (Ty::List(el), "push") => {
                let Some(p) = self.place(base) else {
                    return hx(Ty::Error, HKind::Error, span);
                };
                if p.off != 0 || p.index.is_some() {
                    return hx(Ty::Error, HKind::Error, span);
                }
                self.check_mutable(&p, base.span, "call `push` on");
                let v = self.expr(&args[0].expr, Some(el.ty()));
                let v = self.coerce(v, el.ty(), "pushed value");
                hx(Ty::Unit, HKind::ListPush(p.root, Box::new(v)), span)
            }
            (Ty::Vec3, "length") => {
                let a = HArg {
                    expr: b,
                    writeback: None,
                };
                hx(
                    Ty::Float,
                    HKind::Call(Callee::Intrinsic(Intrinsic::Length), vec![a]),
                    span,
                )
            }
            (Ty::Vec3, "dot") => {
                let o = self.expr(&args[0].expr, Some(Ty::Vec3));
                let o = self.coerce(o, Ty::Vec3, "argument");
                let a = vec![
                    HArg {
                        expr: b,
                        writeback: None,
                    },
                    HArg {
                        expr: o,
                        writeback: None,
                    },
                ];
                hx(
                    Ty::Float,
                    HKind::Call(Callee::Intrinsic(Intrinsic::Dot), a),
                    span,
                )
            }
            (Ty::Float, "sqrt" | "abs") => {
                let i = if m.name == "sqrt" {
                    Intrinsic::Sqrt
                } else {
                    Intrinsic::Abs
                };
                hx(
                    Ty::Float,
                    HKind::Call(
                        Callee::Intrinsic(i),
                        vec![HArg {
                            expr: b,
                            writeback: None,
                        }],
                    ),
                    span,
                )
            }
            _ => {
                // Float min / max
                let o = self.expr(&args[0].expr, Some(Ty::Float));
                let o = self.coerce(o, Ty::Float, "argument");
                let i = if m.name == "min" {
                    Intrinsic::Min
                } else {
                    Intrinsic::Max
                };
                let a = vec![
                    HArg {
                        expr: b,
                        writeback: None,
                    },
                    HArg {
                        expr: o,
                        writeback: None,
                    },
                ];
                hx(Ty::Float, HKind::Call(Callee::Intrinsic(i), a), span)
            }
        }
    }
}
