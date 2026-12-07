//! Inside a behaviour only `self.field` names a field (L4g).
//!
//! L4f let a hook write the bare name of a field (`speed`), of a required component (`pad`), of
//! one of its own methods (`chase(p)`), and the sugar `self.entity.pos`. All of that is a
//! silent rewrite of what the script says, so it is an error now (`E0266`) whose fix writes the
//! explicit form: `self.speed`, `self.pad`, `self.chase(p)`, `self.transform.translation`.
//! The same findings are what `gobo migrate` applies.
use crate::ecs::snake_case;
use gobo_syntax::ast::*;
use gobo_syntax::{Diagnostic, Fix, Span};
use std::collections::HashSet;

/// One place that must be spelled explicitly.
#[derive(Debug, Clone)]
pub struct Bare {
    pub code: &'static str,
    pub span: Span,
    pub msg: String,
    pub help: String,
    pub edits: Vec<(Span, String)>,
}

struct Scan<'a> {
    /// snake_case(component) of every component type that exists.
    comps: &'a HashSet<String>,
    /// Where to add `Transform` to the behaviour's `requires`.
    req_edit: (Span, String),
    fields: &'a HashSet<String>,
    methods: &'a HashSet<String>,
    scopes: Vec<HashSet<String>>,
    out: Vec<Bare>,
}

fn pat_names(p: &Pat, out: &mut HashSet<String>) {
    match &p.kind {
        PatKind::Bind(n) => {
            out.insert(n.clone());
        }
        PatKind::Variant(_, ps) | PatKind::Tuple(ps) | PatKind::Or(ps) => {
            for q in ps {
                pat_names(q, out);
            }
        }
        PatKind::Struct { fields, .. } => {
            for (n, q) in fields {
                match q {
                    Some(q) => pat_names(q, out),
                    None => {
                        out.insert(n.name.clone());
                    }
                }
            }
        }
        _ => {}
    }
}

impl Scan<'_> {
    fn bound(&self, n: &str) -> bool {
        self.scopes.iter().any(|s| s.contains(n))
    }

    fn push(&mut self, names: impl IntoIterator<Item = String>) {
        self.scopes.push(names.into_iter().collect());
    }

    fn note(&mut self, span: Span, name: &str, what: &str, edits: Vec<(Span, String)>) {
        self.out.push(Bare {
            code: "E0266",
            span,
            msg: format!("{what} `{name}` is written `self.{name}` inside a behaviour"),
            help: "only `self.field` names a field of the behaviour; take components and the entity as hook parameters (`var pad: Pad`, `e: Entity`) or write `self.pad`".into(),
            edits,
        });
    }

    fn block(&mut self, b: &Block) {
        self.scopes.push(HashSet::new());
        for s in &b.stmts {
            match s {
                Stmt::Let(l) => {
                    self.expr(&l.init);
                    if let Some(top) = self.scopes.last_mut() {
                        top.insert(l.name.name.clone());
                    }
                }
                Stmt::Expr(e) => self.expr(e),
            }
        }
        if let Some(t) = &b.tail {
            self.expr(t);
        }
        self.scopes.pop();
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Path(n) => {
                if !n.contains("::") && !self.bound(n) && self.fields.contains(n) {
                    let (sp, n) = (e.span, n.clone());
                    self.note(sp, &n, "the field", vec![(sp, format!("self.{n}"))]);
                }
            }
            ExprKind::Field(b, prop) => {
                // `self.entity.pos` and friends
                if let ExprKind::Field(inner, mid) = &b.kind
                    && mid.name == "entity"
                    && matches!(&inner.kind, ExprKind::Path(p) if p == "self")
                {
                    let target = match prop.name.as_str() {
                        "pos" => Some("translation"),
                        "rotation" => Some("rotation"),
                        "scale" => Some("scale"),
                        _ => None,
                    };
                    if let Some(t) = target {
                        let mut edits = vec![(e.span, format!("self.transform.{t}"))];
                        let needs = !self.fields.contains("transform");
                        if needs {
                            edits.push((
                                Span::new(self.req_edit.0.end, self.req_edit.0.end),
                                self.req_edit.1.clone(),
                            ));
                        }
                        self.out.push(Bare {
                            code: if needs { "E0221" } else { "E0266" },
                            span: e.span,
                            msg: if needs {
                                format!("`self.entity.{}` needs the entity's `Transform`: this behaviour does not require it", prop.name)
                            } else {
                                format!("`self.entity.{}` is not a field", prop.name)
                            },
                            help: "take the entity's `Transform` as a hook parameter (`var t: Transform`) and write `t.translation`; with `requires: [Transform]`, `self.transform.translation` is valid".into(),
                            edits,
                        });
                        return;
                    }
                }
                // `self.transform` on a behaviour that does not require `Transform`
                if let ExprKind::Path(s) = &b.kind
                    && s == "self"
                    && !self.fields.contains(&prop.name)
                    && !self.methods.contains(&prop.name)
                    && self.comps.contains(&prop.name)
                {
                    self.out.push(Bare {
                        code: "E0221",
                        span: e.span,
                        msg: format!("`self.{}` needs the entity's component: this behaviour does not require it", prop.name),
                        help: "add the component to `requires: [..]` of the `@behaviour` attribute".into(),
                        edits: if prop.name == "transform" {
                            vec![(
                                Span::new(self.req_edit.0.end, self.req_edit.0.end),
                                self.req_edit.1.clone(),
                            )]
                        } else {
                            vec![]
                        },
                    });
                    return;
                }
                self.expr(b);
            }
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
                match &callee.kind {
                    ExprKind::Path(n)
                        if !n.contains("::") && !self.bound(n) && self.methods.contains(n) =>
                    {
                        let (sp, n) = (callee.span, n.clone());
                        self.note(sp, &n, "the method", vec![(sp, format!("self.{n}"))]);
                    }
                    ExprKind::Path(_) => {}
                    _ => self.expr(callee),
                }
                for a in args {
                    self.expr(&a.expr);
                }
            }
            ExprKind::Access { base: Some(b), .. } => self.expr(b),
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
                pat,
                scrut,
                then,
                els,
            } => {
                self.expr(scrut);
                let mut names = HashSet::new();
                pat_names(pat, &mut names);
                self.scopes.push(names);
                self.block(then);
                self.scopes.pop();
                if let Some(x) = els {
                    self.expr(x);
                }
            }
            ExprKind::For {
                var,
                var2,
                vars,
                iter,
                body,
            } => {
                self.expr(iter);
                let mut names: HashSet<String> = HashSet::new();
                names.insert(var.name.clone());
                if let Some(v) = var2 {
                    names.insert(v.name.clone());
                }
                for (v, _) in vars {
                    names.insert(v.name.clone());
                }
                self.scopes.push(names);
                self.block(body);
                self.scopes.pop();
            }
            ExprKind::Loop(b) | ExprKind::Block(b) => self.block(b),
            ExprKind::Concurrent { body, .. } => self.block(body),
            ExprKind::Return(Some(x)) => self.expr(x),
            ExprKind::StructLit { fields, .. } => {
                for (name, v) in fields {
                    // `Pos { x }` shorthand: the value is a path with the field's own span
                    if let ExprKind::Path(n) = &v.kind
                        && v.span == name.span
                        && !n.contains("::")
                        && !self.bound(n)
                        && self.fields.contains(n)
                    {
                        let n = n.clone();
                        self.note(
                            v.span,
                            &n,
                            "the field",
                            vec![(v.span, format!("{n}: self.{n}"))],
                        );
                        continue;
                    }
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
                for arm in arms {
                    let mut names = HashSet::new();
                    pat_names(&arm.pat, &mut names);
                    self.scopes.push(names);
                    if let Some(g) = &arm.guard {
                        self.expr(g);
                    }
                    self.expr(&arm.body);
                    self.scopes.pop();
                }
            }
            ExprKind::Closure { params, body, .. } => {
                self.push(params.iter().map(|p| p.name.name.clone()));
                self.expr(body);
                self.scopes.pop();
            }
            _ => {}
        }
    }
}

/// The findings of one behaviour (a lowered `@behaviour` struct with its `impl`).
fn behaviour(b: &BehaviourDecl, comps: &HashSet<String>) -> Vec<Bare> {
    let req_edit = match b.requires.last() {
        Some(r) => (r.span, ", Transform".to_string()),
        None => match b.attrs.iter().find(|a| a.name.name == "behaviour") {
            Some(a) if a.args.is_empty() && !a.text.contains('(') => {
                (a.span, "(requires: [Transform])".to_string())
            }
            _ => (b.name.span, String::new()),
        },
    };
    let mut fields: HashSet<String> = b.fields.iter().map(|f| f.name.name.clone()).collect();
    fields.insert("entity".into());
    for r in &b.requires {
        fields.insert(snake_case(&r.name));
    }
    let methods: HashSet<String> = b
        .fns
        .iter()
        .filter(|f| f.coro || f.params.iter().any(|p| p.name.name == "self"))
        .map(|f| f.name.name.clone())
        .collect();
    let mut out = Vec::new();
    // one field rule: `export` (shown in Details and saved) or `var` (runtime state), nothing else
    for f in b.fields.iter().filter(|f| !f.export && !f.state) {
        out.push(Bare {
            code: "E0267",
            span: f.name.span,
            msg: format!(
                "the field `{}` of a behaviour needs `export` or `var`",
                f.name.name
            ),
            help: "`export` is shown in Details and saved in scenes; `var` is runtime state (kept across a reload, never saved)".into(),
            edits: vec![(Span::new(f.span.start, f.span.start), "var ".into())],
        });
    }
    let mut run = |params: &[Param], body: &Block| {
        let mut s = Scan {
            comps,
            req_edit: req_edit.clone(),
            fields: &fields,
            methods: &methods,
            scopes: vec![params.iter().map(|p| p.name.name.clone()).collect()],
            out: Vec::new(),
        };
        s.block(body);
        out.append(&mut s.out);
    };
    for h in &b.hooks {
        run(&h.params, &h.body);
    }
    for f in &b.fns {
        run(&f.params, &f.body);
    }
    out
}

/// Every place of `module` that writes a bare field, component, method or `self.entity.pos`.
pub fn findings(module: &Module, skip: usize, comps: &HashSet<String>) -> Vec<Bare> {
    let mut out = Vec::new();
    for it in module.items.iter().skip(skip) {
        if let Item::Behaviour(b) = it {
            out.extend(behaviour(b, comps));
        }
    }
    out
}

/// snake_case names of the components a module declares (script `@component` structs).
pub fn component_names(module: &Module) -> HashSet<String> {
    let mut s = HashSet::new();
    for it in &module.items {
        match it {
            Item::Ecs(d) if d.kind == EcsKind::Component => {
                s.insert(snake_case(&d.decl.name.name));
            }
            Item::Struct(d) if d.attrs.iter().any(|a| a.name.name == "component") => {
                s.insert(snake_case(&d.name.name));
            }
            _ => {}
        }
    }
    s
}

/// The `E0266` and `E0221` diagnostics; the first `E0266` carries the fix for the whole file, an
/// `E0221` (a component the behaviour does not require) the edit that adds it to `requires`.
pub fn diagnostics(module: &Module, skip: usize) -> Vec<Diagnostic> {
    let all = findings(module, skip, &component_names(module));
    let edits: Vec<(Span, String)> = all
        .iter()
        .filter(|f| matches!(f.code, "E0266" | "E0267"))
        .flat_map(|f| f.edits.clone())
        .collect();
    let first_fix = all.iter().position(|f| matches!(f.code, "E0266" | "E0267"));
    all.into_iter()
        .enumerate()
        .map(|(i, f)| {
            let mut d = Diagnostic::error(f.code, f.msg, f.span).with_help(f.help);
            if f.code == "E0221" {
                if let Some(e) = f.edits.last().filter(|e| !e.1.is_empty()) {
                    d.fixes.push(Fix {
                        title: "Add `Transform` to `requires`".into(),
                        edits: vec![e.clone()],
                    });
                }
            } else if Some(i) == first_fix {
                d.fixes.push(Fix {
                    title: "Write `self.` before the fields of this file's behaviours".into(),
                    edits: edits.clone(),
                });
            }
            d
        })
        .collect()
}
