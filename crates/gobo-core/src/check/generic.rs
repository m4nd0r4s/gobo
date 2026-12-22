//! Generic functions (monomorphized: the body is checked once per distinct list of type
//! arguments, so a generic call is an ordinary call with no run-time dispatch), `impl` blocks
//! (methods are functions named `Type::method`), traits (a named set of methods; a bound `T: Show`
//! is checked at the call site and resolved statically) and the method-call syntax over all of
//! them (`x.m(a)` is `Type::m(x, a)` or, failing that, the free function `m(x, a)`).
use super::*;

/// How many instances of generic functions one module may create (a compiler-DoS limit).
const MAX_INSTANCES: usize = 2048;

/// The names of the built-in traits: satisfied structurally by the types the language compares,
/// orders and hashes.
const BUILTIN_TRAITS: &[&str] = &["Eq", "Ord", "Hash", "Num"];

/// The hidden type parameter that makes a prelude method without type parameters "generic", so it is
/// instantiated (checked and compiled) only where it is called.
const LAZY: &str = "$lazy";

/// The prelude's generic functions and the methods of its `impl` blocks (named `Type::method`, with the
/// impl's type parameters merged in), built once: a program that never calls `"a".split(",")` carries
/// nothing of it, and compiling does not clone the prelude's bodies.
pub(crate) fn prelude_generics() -> &'static HashMap<String, ast::FnDecl> {
    static TABLE: std::sync::OnceLock<HashMap<String, ast::FnDecl>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut out = HashMap::new();
        for it in &crate::prelude_module().items {
            match it {
                ast::Item::Fn(f) if !f.generics.is_empty() => {
                    out.insert(f.name.name.clone(), f.clone());
                }
                ast::Item::Impl(im) => {
                    let key = match (&im.ty.kind, Checker::builtin_impl_key(&im.ty)) {
                        (_, Some(k)) => k.to_string(),
                        (ast::TypeKind::Named(n), None) => n.clone(),
                        _ => continue,
                    };
                    for meth in &im.methods {
                        let mut f = meth.clone();
                        f.name.name = format!("{key}::{}", meth.name.name);
                        if !im.generics.is_empty() {
                            let mut g = im.generics.clone();
                            g.append(&mut f.generics);
                            f.generics = g;
                        }
                        if f.generics.is_empty() {
                            f.generics.push(ast::TypeParam {
                                name: ast::Ident {
                                    name: LAZY.to_string(),
                                    span: f.name.span,
                                },
                                bounds: Vec::new(),
                            });
                        }
                        for p in &mut f.params {
                            if matches!(p.ty.kind, ast::TypeKind::Infer) {
                                p.ty = im.ty.clone();
                            }
                        }
                        out.insert(f.name.name.clone(), f);
                    }
                }
                _ => {}
            }
        }
        out
    })
}

impl Checker<'_> {
    // ---- traits and impls -----------------------------------------------------------------

    /// The name methods of `ty` are registered under (`Type` in `Type::method`).
    pub(super) fn type_key(&self, ty: Ty) -> Option<String> {
        match ty {
            Ty::Struct(i) if !self.structs[i as usize].tuple => {
                Some(self.structs[i as usize].name.clone())
            }
            Ty::Enum(i) if self.tab.enums[i as usize].result.is_none() => {
                Some(self.tab.enums[i as usize].name.clone())
            }
            // the built-in types take methods from `impl<T> [T] { .. }`, `impl string { .. }`, ..
            Ty::List(_) => Some("[]".into()),
            Ty::Opt(_) => Some("?".into()),
            Ty::Str => Some("string".into()),
            Ty::Int => Some("int".into()),
            Ty::Float => Some("float".into()),
            Ty::Bool => Some("bool".into()),
            Ty::Vec3 => Some("Vec3".into()),
            Ty::Map(_) => Some("Map".into()),
            Ty::Set(_) => Some("Set".into()),
            _ => None,
        }
    }

    /// A generic function or method: the module's own, else the prelude's.
    pub(super) fn generic_ref(&self, name: &str) -> Option<&ast::FnDecl> {
        self.generic_fns
            .get(name)
            .or_else(|| prelude_generics().get(name))
    }

    /// The method-table key of the type an `impl` names, for the built-in types (whose type expression
    /// may mention the impl's type parameters, so it cannot be resolved by itself).
    fn builtin_impl_key(te: &ast::TypeExpr) -> Option<&'static str> {
        match &te.kind {
            ast::TypeKind::List(_) => Some("[]"),
            ast::TypeKind::Option(_) => Some("?"),
            ast::TypeKind::Named(n) => match n.as_str() {
                "string" => Some("string"),
                "int" => Some("int"),
                "float" => Some("float"),
                "bool" => Some("bool"),
                "Vec3" => Some("Vec3"),
                _ => None,
            },
            ast::TypeKind::Generic(n, _) => match n.as_str() {
                "Map" => Some("Map"),
                "Set" => Some("Set"),
                _ => None,
            },
            _ => None,
        }
    }

    /// Does `ty` satisfy the trait `bound`?
    pub(super) fn satisfies(&self, bound: &str, ty: Ty) -> bool {
        match bound {
            "Eq" => match ty {
                Ty::Int | Ty::Float | Ty::Bool | Ty::Str | Ty::Entity | Ty::Asset(_) => true,
                Ty::Enum(e) => !self.tab.enums[e as usize].payload,
                _ => false,
            },
            "Ord" | "Num" => matches!(ty, Ty::Int | Ty::Float),
            "Hash" => match ty {
                Ty::Int | Ty::Bool | Ty::Str | Ty::Entity | Ty::Asset(_) => true,
                Ty::Enum(e) => !self.tab.enums[e as usize].payload,
                _ => false,
            },
            _ => self
                .type_key(ty)
                .is_some_and(|k| self.impls.contains(&(bound.to_string(), k))),
        }
    }

    /// Register traits and `impl` blocks. Returns the methods as functions named `Type::method`
    /// (with `self` typed), including the default methods a trait impl does not override.
    pub(super) fn collect_impls(&mut self, m: &ast::Module) -> Vec<ast::FnDecl> {
        for it in &m.items {
            if let ast::Item::Trait(t) = it {
                if BUILTIN_TRAITS.contains(&t.name.name.as_str())
                    || self.traits.contains_key(&t.name.name)
                {
                    self.err(Diagnostic::error(
                        "E0120",
                        format!("trait `{}` is defined twice", t.name.name),
                        t.name.span,
                    ));
                    continue;
                }
                self.traits.insert(t.name.name.clone(), t.clone());
            }
        }
        let mut out = Vec::new();
        for (ix, it) in m.items.iter().enumerate() {
            let ast::Item::Impl(im) = it else { continue };
            // the prelude's methods are in the static table (see `prelude_generics`): nothing to do per compile
            if ix < self.opts.prelude_items {
                continue;
            }
            let key = if let Some(k) = Self::builtin_impl_key(&im.ty) {
                k.to_string()
            } else {
                let ty = self.resolve_type(&im.ty);
                if ty == Ty::Error {
                    continue;
                }
                let Some(key) = self.type_key(ty) else {
                    self.err(
                        Diagnostic::error(
                            "E0192",
                            "methods can only be added to structs, enums and the built-in types",
                            im.ty.span,
                        )
                        .with_help("write a free function and call it with method syntax: `x.f()`"),
                    );
                    continue;
                };
                key
            };
            let mut have: Vec<&str> = Vec::new();
            for meth in &im.methods {
                let mut f = meth.clone();
                f.name.name = format!("{key}::{}", meth.name.name);
                // `impl<T> [T] { fn map<U>(self, ..) }`: the impl's type parameters come first
                if !im.generics.is_empty() {
                    let mut g = im.generics.clone();
                    g.append(&mut f.generics);
                    f.generics = g;
                }
                for p in &mut f.params {
                    if matches!(p.ty.kind, ast::TypeKind::Infer) {
                        p.ty = im.ty.clone();
                    }
                }
                if !f.has_body {
                    self.err(Diagnostic::error(
                        "E0194",
                        format!("method `{}` needs a body in an `impl`", meth.name.name),
                        meth.name.span,
                    ));
                    continue;
                }
                have.push(&meth.name.name);
                out.push(f);
            }
            if let Some(tn) = &im.trait_name {
                let Some(tr) = self.traits.get(&tn.name).cloned() else {
                    self.err(Diagnostic::error(
                        "E0193",
                        format!("cannot find trait `{}`", tn.name),
                        tn.span,
                    ));
                    continue;
                };
                for tm in &tr.methods {
                    if have.contains(&tm.name.name.as_str()) {
                        continue;
                    }
                    if tm.has_body {
                        let mut f = tm.clone();
                        f.name.name = format!("{key}::{}", tm.name.name);
                        for p in &mut f.params {
                            if matches!(p.ty.kind, ast::TypeKind::Infer) {
                                p.ty = im.ty.clone();
                            }
                        }
                        out.push(f);
                    } else {
                        self.err(
                            Diagnostic::error(
                                "E0194",
                                format!(
                                    "`impl {} for {key}` is missing the method `{}`",
                                    tn.name, tm.name.name
                                ),
                                im.span,
                            )
                            .with_label(tm.name.span, "declared here"),
                        );
                    }
                }
                self.impls.insert((tn.name.clone(), key));
            }
        }
        out
    }

    // ---- generic functions ----------------------------------------------------------------

    /// Does the type expression mention a type parameter that is not bound yet?
    fn has_unbound(te: &ast::TypeExpr, gens: &[ast::TypeParam], binds: &[Option<Ty>]) -> bool {
        match &te.kind {
            ast::TypeKind::Named(n) => gens
                .iter()
                .position(|g| g.name.name == *n)
                .is_some_and(|i| binds[i].is_none()),
            ast::TypeKind::Generic(_, args) | ast::TypeKind::Tuple(args) => {
                args.iter().any(|a| Self::has_unbound(a, gens, binds))
            }
            ast::TypeKind::List(i) | ast::TypeKind::Option(i) => Self::has_unbound(i, gens, binds),
            ast::TypeKind::Fn(ps, r) => {
                ps.iter().any(|a| Self::has_unbound(a, gens, binds))
                    || Self::has_unbound(r, gens, binds)
            }
            _ => false,
        }
    }

    /// Bind the type parameters in `te` by matching it against the actual type `ty`.
    fn unify(
        te: &ast::TypeExpr,
        ty: Ty,
        tys: &Types<'_>,
        gens: &[ast::TypeParam],
        binds: &mut [Option<Ty>],
    ) {
        let (tab, structs) = (tys.tab, tys.structs);
        match &te.kind {
            ast::TypeKind::Named(n) => {
                if let Some(i) = gens.iter().position(|g| g.name.name == *n)
                    && binds[i].is_none()
                    && !matches!(ty, Ty::Error | Ty::NoneLit | Ty::Never)
                {
                    binds[i] = Some(ty);
                }
            }
            ast::TypeKind::List(inner) => {
                if let Ty::List(k) = ty {
                    Self::unify(inner, tab.elem(k), tys, gens, binds);
                }
            }
            ast::TypeKind::Option(inner) => {
                if let Ty::Opt(k) = ty {
                    Self::unify(inner, tab.inner(k), tys, gens, binds);
                }
            }
            ast::TypeKind::Tuple(parts) => {
                if let Ty::Struct(s) = ty
                    && structs[s as usize].tuple
                {
                    for (p, f) in parts.iter().zip(&structs[s as usize].fields) {
                        Self::unify(p, f.ty, tys, gens, binds);
                    }
                }
            }
            ast::TypeKind::Fn(ps, r) => {
                if let Ty::Fn(i) = ty
                    && let Some(sig) = tab.fn_sig(i)
                {
                    for (p, t) in ps.iter().zip(&sig.params) {
                        Self::unify(p, *t, tys, gens, binds);
                    }
                    Self::unify(r, sig.ret, tys, gens, binds);
                }
            }
            ast::TypeKind::Generic(name, args) => match (name.as_str(), ty) {
                ("Result", Ty::Enum(e)) => {
                    if let Some((t, er)) = tab.enums[e as usize].result {
                        Self::unify(&args[0], t, tys, gens, binds);
                        Self::unify(&args[1], er, tys, gens, binds);
                    }
                }
                ("Map", Ty::Map(i)) => {
                    let (k, v) = tab.map_kv(i);
                    Self::unify(&args[0], k, tys, gens, binds);
                    Self::unify(&args[1], v, tys, gens, binds);
                }
                ("Set", Ty::Set(i)) => Self::unify(&args[0], tab.set_elem(i), tys, gens, binds),
                _ => {}
            },
            _ => {}
        }
    }

    /// The instance of generic function `decl` for these type arguments (created on first use).
    fn instantiate(&mut self, decl: &ast::FnDecl, targs: &[Ty], span: Span) -> Option<u32> {
        let names: Vec<String> = targs.iter().map(|t| self.ty_name(*t)).collect();
        let key = format!("{}<{}>", decl.name.name, names.join(", "));
        if let Some(&id) = self.fn_ids.get(&key) {
            return Some(id);
        }
        if self.instances > MAX_INSTANCES {
            self.err(
                Diagnostic::error(
                    "E0195",
                    "too many generic instances (is a generic function instantiating itself with ever larger types?)",
                    span,
                )
                .with_help(format!("the limit is {MAX_INSTANCES} functions per module")),
            );
            return None;
        }
        let binds: Vec<(String, Ty)> = decl
            .generics
            .iter()
            .zip(targs)
            .map(|(g, t)| (g.name.name.clone(), *t))
            .collect();
        let saved = std::mem::replace(&mut self.tparams, binds.clone());
        let params: Vec<(Ty, bool)> = decl
            .params
            .iter()
            .map(|p| (self.resolve_type(&p.ty), p.var))
            .collect();
        let ret = decl.ret.as_ref().map_or(Ty::Unit, |t| self.resolve_type(t));
        self.tparams = saved;
        if params.iter().any(|(t, _)| *t == Ty::Error) || ret == Ty::Error {
            return None;
        }
        if let Some((t, _)) = params.iter().find(|(t, v)| *v && self.tys().is_rc(*t)) {
            let n = self.ty_name(*t);
            self.err(
                Diagnostic::error(
                    "E0126",
                    format!("`var` parameters of heap values (`{n}`) are not supported yet"),
                    span,
                )
                .with_help("take the value and return the new one"),
            );
            return None;
        }
        self.instances += 1;
        let id = self.fn_sigs.len() as u32;
        self.fn_ids.insert(key.clone(), id);
        self.fn_sigs.push(FnSig {
            params,
            ret,
            span: decl.name.span,
        });
        let mut inst = decl.clone();
        inst.name.name = key;
        inst.generics = Vec::new();
        self.pending_inst.push((id, inst, binds));
        Some(id)
    }

    /// A call of a generic function: infer the type arguments from the arguments (closures last,
    /// so their parameter types come from the arguments checked before them), check the bounds,
    /// instantiate, and call the instance.
    pub(super) fn call_generic(
        &mut self,
        decl: &ast::FnDecl,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> HExpr {
        let name = decl.name.name.clone();
        if args.len() != decl.params.len() {
            self.arity_error(
                &name,
                decl.params.len(),
                args.len(),
                span,
                Some(decl.name.span),
            );
            for a in args {
                self.expr(&a.expr, None);
            }
            return hx(Ty::Error, HKind::Error, span);
        }
        let mut binds: Vec<Option<Ty>> = vec![None; decl.generics.len()];
        // the expected result type can fix a parameter that no argument mentions (`[]`, `none`)
        if let (Some(want), Some(rt)) = (expect, &decl.ret) {
            let tys = self.tys();
            Self::unify(rt, want, &tys, &decl.generics, &mut binds);
        }
        let mut hargs: Vec<Option<HExpr>> = vec![None; args.len()];
        for pass in 0..2 {
            for (i, (a, p)) in args.iter().zip(&decl.params).enumerate() {
                let is_closure = matches!(a.expr.kind, ExprKind::Closure { .. });
                if is_closure != (pass == 1) {
                    continue;
                }
                // a closure argument: its parameter types must be known; its result type may be
                // the very thing this call is going to infer
                let closure_want = match (&p.ty.kind, is_closure) {
                    (ast::TypeKind::Fn(ps, r), true)
                        if !ps
                            .iter()
                            .any(|q| Self::has_unbound(q, &decl.generics, &binds)) =>
                    {
                        let env: Vec<(String, Ty)> = decl
                            .generics
                            .iter()
                            .zip(&binds)
                            .filter_map(|(g, b)| b.map(|t| (g.name.name.clone(), t)))
                            .collect();
                        let saved = std::mem::replace(&mut self.tparams, env);
                        let pt: Vec<Ty> = ps.iter().map(|q| self.resolve_type(q)).collect();
                        let rt = if Self::has_unbound(r, &decl.generics, &binds) {
                            Ty::Error
                        } else {
                            self.resolve_type(r)
                        };
                        self.tparams = saved;
                        Some(self.tab.fn_ty(pt, rt))
                    }
                    _ => None,
                };
                let want = if closure_want.is_some() {
                    closure_want
                } else if Self::has_unbound(&p.ty, &decl.generics, &binds) {
                    None
                } else {
                    let env: Vec<(String, Ty)> = decl
                        .generics
                        .iter()
                        .zip(&binds)
                        .filter_map(|(g, b)| b.map(|t| (g.name.name.clone(), t)))
                        .collect();
                    let saved = std::mem::replace(&mut self.tparams, env);
                    let t = self.resolve_type(&p.ty);
                    self.tparams = saved;
                    Some(t)
                };
                let h = self.expr(&a.expr, want);
                {
                    let tys = self.tys();
                    Self::unify(&p.ty, h.ty, &tys, &decl.generics, &mut binds);
                }
                hargs[i] = Some(h);
            }
        }
        let mut targs = Vec::new();
        for (g, b) in decl.generics.iter().zip(&binds) {
            match b {
                Some(t) => targs.push(*t),
                None if g.name.name == LAZY => targs.push(Ty::Unit),
                // an argument that already failed to check (a closure whose body has an error) is the
                // reason the parameter is unknown: one diagnostic, not a cascade
                None if hargs.iter().flatten().any(|h| {
                    h.ty == Ty::Error
                        || matches!(h.ty, Ty::Fn(i) if self.tab.fn_sig(i).is_some_and(|s| s.ret == Ty::Error))
                }) =>
                {
                    return hx(Ty::Error, HKind::Error, span);
                }
                None => {
                    self.err(
                        Diagnostic::error(
                            "E0196",
                            format!(
                                "cannot infer the type parameter `{}` of `{name}`",
                                g.name.name
                            ),
                            span,
                        )
                        .with_help("give a value that fixes it, or annotate the result"),
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
            }
        }
        for (g, t) in decl.generics.iter().zip(&targs) {
            for b in &g.bounds {
                let known =
                    BUILTIN_TRAITS.contains(&b.name.as_str()) || self.traits.contains_key(&b.name);
                if !known {
                    self.err(Diagnostic::error(
                        "E0193",
                        format!("cannot find trait `{}`", b.name),
                        b.span,
                    ));
                } else if !self.satisfies(&b.name, *t) {
                    let tn = self.ty_name(*t);
                    let help = if BUILTIN_TRAITS.contains(&b.name.as_str()) {
                        format!("`{}` is built in for the types it makes sense for", b.name)
                    } else {
                        format!("add `impl {} for {tn} {{ .. }}`", b.name)
                    };
                    self.err(
                        Diagnostic::error(
                            "E0197",
                            format!(
                                "`{tn}` does not implement `{}`, which `{name}` needs for `{}`",
                                b.name, g.name.name
                            ),
                            span,
                        )
                        .with_label(b.span, "required here")
                        .with_help(help),
                    );
                }
            }
        }
        let Some(fid) = self.instantiate(decl, &targs, span) else {
            return hx(Ty::Error, HKind::Error, span);
        };
        let sig_params: Vec<(Ty, bool)> = self.fn_sigs[fid as usize].params.clone();
        let ret = self.fn_sigs[fid as usize].ret;
        let mut out = Vec::new();
        for (h, (pty, pvar)) in hargs.into_iter().zip(&sig_params) {
            let h = h.unwrap();
            if *pvar {
                // a `var` parameter is written back through its place, as for any function
                let a = &args[out.len()];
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
                        let e = self.place_expr(&p, a.expr.span);
                        out.push(HArg {
                            expr: e,
                            writeback: Some(p),
                        });
                    }
                    None => out.push(HArg {
                        expr: hx(Ty::Error, HKind::Error, a.expr.span),
                        writeback: None,
                    }),
                }
                continue;
            }
            let h = self.coerce(h, *pty, "argument");
            out.push(HArg {
                expr: h,
                writeback: None,
            });
        }
        hx(ret, HKind::Call(Callee::Fn(fid), out), span)
    }

    // ---- methods ------------------------------------------------------------------------

    /// `base.m(args)` for a user method (`Type::m`) or a free function used as a method.
    /// `None` when neither exists.
    pub(super) fn user_method(
        &mut self,
        b: &HExpr,
        base: &ast::Expr,
        m: &ast::Ident,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> Option<HExpr> {
        let mangled = self.type_key(b.ty).map(|k| format!("{k}::{}", m.name));
        let target = match mangled {
            Some(mg) if self.fn_ids.contains_key(&mg) || self.generic_ref(&mg).is_some() => {
                Some(mg)
            }
            _ => None,
        };
        let name = target.unwrap_or_else(|| m.name.clone());
        let known_fn = self.fn_ids.contains_key(&name);
        let known_generic = self.generic_ref(&name).is_some();
        if !known_fn && !known_generic {
            return None;
        }
        // a prelude helper over lists (`contains`, `map`, ..) is a method of lists only: a string's
        // `"abc".contains("a")` must not resolve to the list one
        if !known_fn
            && let Some(decl) = self.generic_ref(&name)
            && matches!(
                decl.params.first().map(|p| &p.ty.kind),
                Some(ast::TypeKind::List(_))
            )
            && !matches!(b.ty, Ty::List(_))
        {
            return None;
        }
        // a free function is a method only if it takes the receiver first; otherwise a generic
        // function of the same name (a prelude helper) may still be one
        let mut known_fn = known_fn;
        if known_fn && name == m.name {
            let s = &self.fn_sigs[self.fn_ids[&name] as usize];
            if s.params.first().map(|p| p.0) != Some(b.ty) {
                known_fn = false;
                if !known_generic {
                    return None;
                }
            }
        }
        let first_var = if known_fn {
            self.fn_sigs[self.fn_ids[&name] as usize]
                .params
                .first()
                .is_some_and(|p| p.1)
        } else {
            self.generic_ref(&name)
                .is_some_and(|d| d.params.first().is_some_and(|p| p.var))
        };
        let mut all = vec![ast::Arg {
            var: first_var,
            expr: base.clone(),
        }];
        all.extend(args.iter().cloned());
        if !known_fn && let Some(decl) = self.generic_ref(&name).cloned() {
            return Some(self.call_generic(&decl, &all, expect, span));
        }
        Some(self.call_named(&name, m.span, &all, expect, span))
    }
}
