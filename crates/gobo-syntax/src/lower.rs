//! Lowering from the lossless tree to the AST. Written against the hand-rolled tree's cursor
//! API: its length and shape are the "ergonomics" data point of the lossless-tree spike.
use crate::ast::*;
use crate::green::{Node, SyntaxTree};
use crate::{Diagnostic, Span, SyntaxKind as K};

pub fn lower(tree: &SyntaxTree, diags: &mut Vec<Diagnostic>, interface: bool) -> Module {
    let mut cx = Cx { diags, depth: 0 };
    let mut items = Vec::new();
    for n in tree.root().child_nodes() {
        match n.kind() {
            K::FnDef => {
                let mut f = cx.fn_decl(n);
                // `@on(enter(S::V)) fn f()` is a system that runs the frame the state is entered
                let state_hook = if interface {
                    None
                } else {
                    take_state_hook(&mut f.attrs)
                };
                if !interface && let Some(arg) = take_in_state(&mut f.attrs) {
                    f.body.stmts.insert(0, state_guard("is", arg));
                }
                if let Some((kind, arg)) = state_hook {
                    // `enter(GameState::Level(n))` binds `n` for the body
                    let binds = state_binds(kind, &arg);
                    f.body.stmts.insert(0, state_guard(kind, arg));
                    for (i, b) in binds.into_iter().enumerate() {
                        f.body.stmts.insert(1 + i, b);
                    }
                    if !f.attrs.iter().any(|a| a.name.name == "system") {
                        items.push(Item::System(f));
                        continue;
                    }
                }
                // `@system fn name(..)` (L4f): the host module `ecs` declares the attribute
                if !interface && let Some(mut sys) = take_attr(&mut f.attrs, "system") {
                    // `run_if: playing`: the system returns at once unless `playing()` holds
                    if let Some(i) = sys
                        .labels
                        .iter()
                        .position(|l| l.as_deref() == Some("run_if"))
                        && i < sys.args.len()
                    {
                        let cond = sys.args.remove(i);
                        sys.labels.remove(i);
                        let sp = cond.span;
                        // `run_if: playing` names a `fn playing() -> bool`; `run_if: state::is(S::V)`
                        // is the condition itself
                        let call = if matches!(cond.kind, ExprKind::Call { .. }) {
                            cond
                        } else {
                            Expr {
                                kind: ExprKind::Call {
                                    callee: Box::new(cond),
                                    args: vec![],
                                },
                                span: sp,
                            }
                        };
                        let guard = Expr {
                            kind: ExprKind::If {
                                cond: Box::new(Expr {
                                    kind: ExprKind::Unary(UnOp::Not, Box::new(call)),
                                    span: sp,
                                }),
                                then: Block {
                                    stmts: vec![Stmt::Expr(Expr {
                                        kind: ExprKind::Return(None),
                                        span: sp,
                                    })],
                                    tail: None,
                                    span: sp,
                                },
                                els: None,
                            },
                            span: sp,
                        };
                        f.body.stmts.insert(0, Stmt::Expr(guard));
                    }
                    let extra = expand_ecs_args(
                        &sys,
                        &[
                            "a schedule (positional)",
                            "after: [..]",
                            "before: [..]",
                            "run_if: condition",
                        ],
                        cx.diags,
                    );
                    f.attrs.extend(extra);
                    items.push(Item::System(f));
                } else if !interface && let Some(v) = take_attr(&mut f.attrs, "validate") {
                    // `@validate(Type) fn check(self) -> [Problem] { .. }`
                    let target = match v.args.first().map(|e| &e.kind) {
                        Some(ExprKind::Path(p)) => Ident {
                            name: p.clone(),
                            span: v.args[0].span,
                        },
                        _ => {
                            cx.diags.push(Diagnostic::error(
                                "E0262",
                                "`@validate` takes the type it validates: `@validate(Weapon) fn check(self) -> [Problem]`",
                                v.span,
                            ));
                            Ident {
                                name: "<missing>".into(),
                                span: v.span,
                            }
                        }
                    };
                    let param = f
                        .params
                        .first()
                        .map(|p| p.name.clone())
                        .unwrap_or_else(|| Ident {
                            name: "self".into(),
                            span: f.name.span,
                        });
                    items.push(Item::Validate(ValidateDecl {
                        target,
                        param,
                        ret: f.ret.clone(),
                        body: f.body.clone(),
                        span: f.span,
                        doc: f.doc.clone(),
                    }));
                } else {
                    items.push(Item::Fn(f));
                }
            }
            K::StructDef if !interface => items.push(cx.struct_item(n)),
            K::StructDef => items.push(Item::Struct(cx.struct_decl(n, false))),
            K::DataDef => items.push(Item::Struct(cx.struct_decl(n, true))),
            K::EcsTypeDef => items.push(Item::Ecs(cx.ecs_decl(n))),
            K::BehaviourDef => items.push(Item::Behaviour(cx.behaviour_decl(n))),
            K::SystemDef => {
                let mut f = cx.fn_decl(n);
                f.name = ident_nth(n, 1);
                items.push(Item::System(f));
            }
            K::ValidateDef => items.push(Item::Validate(cx.validate_decl(n))),
            K::EnumDef => items.push(Item::Enum(cx.enum_decl(n))),
            K::TraitDef => items.push(Item::Trait(TraitDecl {
                name: ident(n),
                methods: n
                    .child_nodes()
                    .filter(|c| c.kind() == K::FnDef)
                    .map(|f| cx.fn_decl(f))
                    .collect(),
                span: trimmed(n),
                doc: doc_of(n),
            })),
            K::ImplDef => {
                let mut tys = n.child_nodes().filter(|c| is_type(c.kind()));
                let first = tys.next();
                let second = tys.next();
                let (trait_name, ty) = match (first, second) {
                    (Some(a), Some(b)) => (
                        Some(Ident {
                            name: path_of(a),
                            span: trimmed(a),
                        }),
                        cx.ty(b),
                    ),
                    (Some(a), None) => (None, cx.ty(a)),
                    _ => (None, err_ty(n)),
                };
                items.push(Item::Impl(ImplDecl {
                    generics: generics_of(n),
                    trait_name,
                    ty,
                    methods: n
                        .child_nodes()
                        .filter(|c| c.kind() == K::FnDef)
                        .map(|f| cx.fn_decl(f))
                        .collect(),
                    span: trimmed(n),
                }));
            }
            K::ModuleDecl => {
                let name = n
                    .child_tokens()
                    .filter(|t| t.kind() == K::Ident)
                    .nth(1)
                    .map_or_else(
                        || ident(n),
                        |t| Ident {
                            name: t.text().to_string(),
                            span: t.span(),
                        },
                    );
                items.push(Item::Module(name));
            }
            K::UseDecl if n.child_tokens().any(|t| t.kind() == K::StringLit) => {
                let toks: Vec<_> = n.child_tokens().collect();
                let lit = toks.iter().find(|t| t.kind() == K::StringLit).unwrap();
                let text = lit.text();
                let path = text.strip_prefix('"').unwrap_or(text);
                let path = path.strip_suffix('"').unwrap_or(path).to_string();
                let alias = toks
                    .iter()
                    .skip_while(|t| t.kind() != K::AsKw)
                    .find(|t| t.kind() == K::Ident)
                    .map(|t| Ident {
                        name: t.text().to_string(),
                        span: t.span(),
                    });
                if let Some(alias) = alias {
                    items.push(Item::UseAsset(UseAssetDecl {
                        path,
                        path_span: lit.span(),
                        alias,
                        span: trimmed(n),
                    }));
                }
            }
            K::UseDecl => {
                let toks: Vec<_> = n.child_tokens().collect();
                let mut path = Vec::new();
                let mut names = Vec::new();
                let mut in_braces = false;
                let mut glob = false;
                let mut at = false;
                let mut renames: Vec<Option<Ident>> = Vec::new();
                let mut after_as = false;
                for t in &toks {
                    if after_as {
                        if t.kind() == K::Ident {
                            let id = Ident {
                                name: t.text().to_string(),
                                span: t.span(),
                            };
                            let n = if in_braces { names.len() } else { 1 };
                            renames.resize(n.max(1), None);
                            if let Some(r) = renames.last_mut() {
                                *r = Some(id);
                            }
                        }
                        after_as = false;
                        continue;
                    }
                    match t.kind() {
                        K::AsKw => after_as = true,
                        K::LBrace => in_braces = true,
                        K::Star => glob = true,
                        K::At => at = true,
                        k if at && k.is_keyword() => {
                            let id = Ident {
                                name: format!("@{}", t.text()),
                                span: t.span(),
                            };
                            at = false;
                            if in_braces {
                                names.push(id);
                            } else {
                                path.push(id);
                            }
                        }
                        K::Ident => {
                            let id = Ident {
                                name: format!("{}{}", if at { "@" } else { "" }, t.text()),
                                span: t.span(),
                            };
                            at = false;
                            if in_braces {
                                names.push(id);
                            } else {
                                path.push(id);
                            }
                        }
                        _ => {}
                    }
                }
                if names.is_empty()
                    && !glob
                    && path.len() > 1
                    && let Some(last) = path.pop()
                {
                    names.push(last);
                }
                // an `as` outside braces renames the one imported name
                renames.resize(names.len(), None);
                items.push(Item::Use(UseDecl {
                    path,
                    names,
                    renames,
                    glob,
                    span: trimmed(n),
                }));
            }
            K::TestDef => {
                let name = n
                    .child_tokens()
                    .find(|t| matches!(t.kind(), K::StringLit | K::StrBegin))
                    .map(|t| t.text().trim_matches(|c| c == '"' || c == '{').to_string())
                    .unwrap_or_default();
                let body = match n.child_node(K::Block) {
                    Some(b) => cx.block(b),
                    None => Block {
                        stmts: vec![],
                        tail: None,
                        span: n.span(),
                    },
                };
                items.push(Item::Test(TestDecl {
                    name,
                    body,
                    span: trimmed(n),
                }));
            }
            _ => {}
        }
    }
    if !interface {
        merge_behaviour_impls(&mut items);
    }
    Module { items }
}

/// `impl Door { @on(update) fn update(var self, dt: float) { .. } fn helper(self) { .. } }` for a
/// `@behaviour struct Door` is the behaviour's body: `@on(kind)` methods are its hooks, the others
/// its helper functions (and coroutines). The impl item goes away.
fn merge_behaviour_impls(items: &mut Vec<Item>) {
    let mut i = 0;
    while i < items.len() {
        let target = match &items[i] {
            Item::Impl(im) if im.trait_name.is_none() => match &im.ty.kind {
                TypeKind::Named(n) => Some(n.clone()),
                _ => None,
            },
            _ => None,
        };
        let pos = target.and_then(|n| {
            items
                .iter()
                .position(|x| matches!(x, Item::Behaviour(b) if b.name.name == n))
        });
        let Some(bi) = pos else {
            i += 1;
            continue;
        };
        let Item::Impl(im) = items.remove(i) else {
            unreachable!()
        };
        let bi = if bi > i { bi - 1 } else { bi };
        let Item::Behaviour(b) = &mut items[bi] else {
            unreachable!()
        };
        // `@in_state(S::V)` on the struct: the per-frame hooks run only in that state
        let whole = b
            .attrs
            .iter()
            .position(|a| a.name.name == "in_state")
            .and_then(|i| b.attrs.remove(i).args.into_iter().next());
        for mut f in im.methods {
            if let Some(arg) = take_in_state(&mut f.attrs) {
                f.body.stmts.insert(0, state_guard("is", arg));
            }
            if let Some(on) = take_attr(&mut f.attrs, "on") {
                if let Some(arg) = &whole
                    && let Some(ExprKind::Path(k)) = on.args.first().map(|e| &e.kind)
                    && matches!(k.as_str(), "update" | "fixed_update" | "late_update")
                {
                    f.body.stmts.insert(0, state_guard("is", arg.clone()));
                }
                let name = match on.args.first().map(|e| &e.kind) {
                    Some(ExprKind::Path(p)) => Ident {
                        name: p.clone(),
                        span: on.args[0].span,
                    },
                    _ => on.name.clone(),
                };
                if f.coro || name.name == "run" {
                    // the main coroutine: no `self` parameter; `@on(run)` makes it `run`, whatever
                    // the method is called
                    f.params.retain(|p| p.name.name != "self");
                    if name.name == "run" {
                        f.name.name = name.name.clone();
                    }
                    b.fns.push(f);
                } else {
                    b.hooks.push(HookDecl {
                        name,
                        params: f.params,
                        body: f.body,
                        attrs: f.attrs,
                        doc: f.doc,
                        span: f.span,
                    });
                }
            } else {
                if f.coro {
                    f.params.retain(|p| p.name.name != "self");
                }
                b.fns.push(f);
            }
        }
    }
}

struct Cx<'d> {
    diags: &'d mut Vec<Diagnostic>,
    /// Nesting depth of the walk (it moves to a fresh stack segment every few levels).
    depth: u32,
}

/// The `a::b::C` of a path-like node: its direct identifier tokens joined by `::`.
fn path_of(n: Node<'_>) -> String {
    let mut s = String::new();
    for t in n.child_tokens().filter(|t| t.kind() == K::Ident) {
        if !s.is_empty() {
            s.push_str("::");
        }
        s.push_str(t.text());
    }
    s
}

fn ident(n: Node<'_>) -> Ident {
    match n.child_token(K::Ident) {
        Some(t) => Ident {
            name: t.text().to_string(),
            span: t.span(),
        },
        None => Ident {
            name: "<missing>".into(),
            span: Span::new(n.span().start, n.span().start),
        },
    }
}

/// The `k`-th identifier token directly under `n` (contextual keywords are identifiers too).
fn ident_nth(n: Node<'_>, k: usize) -> Ident {
    match n.child_tokens().filter(|t| t.kind() == K::Ident).nth(k) {
        Some(t) => Ident {
            name: t.text().to_string(),
            span: t.span(),
        },
        None => Ident {
            name: "<missing>".into(),
            span: Span::new(n.span().start, n.span().start),
        },
    }
}

/// Removes and returns the attribute called `name`.
/// `if !state::kind(arg) { return }` as the first statement of a body: what `@in_state(S::V)`,
/// `@on(enter(S::V))` and `@on(exit(S::V))` come to (the sugar pass resolves `state::..`).
fn state_guard(kind: &str, arg: Expr) -> Stmt {
    let sp = arg.span;
    let call = Expr {
        kind: ExprKind::Call {
            callee: Box::new(Expr {
                kind: ExprKind::Path(format!("state::{kind}")),
                span: sp,
            }),
            args: vec![Arg {
                var: false,
                expr: arg,
            }],
        },
        span: sp,
    };
    Stmt::Expr(Expr {
        kind: ExprKind::If {
            cond: Box::new(Expr {
                kind: ExprKind::Unary(UnOp::Not, Box::new(call)),
                span: sp,
            }),
            then: Block {
                stmts: vec![Stmt::Expr(Expr {
                    kind: ExprKind::Return(None),
                    span: sp,
                })],
                tail: None,
                span: sp,
            },
            els: None,
        },
        span: sp,
    })
}

/// The `let n = match S::entered_state() { Some(S::V(n)) => n, _ => return }` of each name a hook's
/// pattern binds (`@on(enter(S::V(n)))`): the guard has already made sure the match holds.
fn state_binds(kind: &str, arg: &Expr) -> Vec<Stmt> {
    let mut names = Vec::new();
    let Ok(pat) = crate::statepat::expr_to_pat(arg, &mut names) else {
        return Vec::new();
    };
    let Some(owner) = crate::statepat::owner(&pat) else {
        return Vec::new();
    };
    let sp = arg.span;
    let path = |p: String| Expr {
        kind: ExprKind::Path(p),
        span: sp,
    };
    names
        .into_iter()
        .map(|b| {
            let scrut = Expr {
                kind: ExprKind::Call {
                    callee: Box::new(path(format!("{owner}::{kind}_state"))),
                    args: vec![],
                },
                span: sp,
            };
            let arms = vec![
                MatchArm {
                    pat: Pat {
                        kind: PatKind::Variant("Some".into(), vec![pat.clone()]),
                        span: sp,
                    },
                    guard: None,
                    body: path(b.clone()),
                    span: sp,
                },
                MatchArm {
                    pat: Pat {
                        kind: PatKind::Wild,
                        span: sp,
                    },
                    guard: None,
                    body: Expr {
                        kind: ExprKind::MustDiverge(Box::new(Expr {
                            kind: ExprKind::Return(None),
                            span: sp,
                        })),
                        span: sp,
                    },
                    span: sp,
                },
            ];
            Stmt::Let(LetStmt {
                mutable: false,
                name: Ident { name: b, span: sp },
                ty: None,
                init: Expr {
                    kind: ExprKind::Match {
                        scrut: Box::new(scrut),
                        arms,
                    },
                    span: sp,
                },
                span: sp,
            })
        })
        .collect()
}

/// Take `@on(enter(S::V))` / `@on(exit(S::V))` off a function: `("entered" | "exited", S::V)`.
fn take_state_hook(attrs: &mut Vec<Attr>) -> Option<(&'static str, Expr)> {
    let i = attrs.iter().position(|a| {
        a.name.name == "on"
            && matches!(
                a.args.first().map(|e| &e.kind),
                Some(ExprKind::Call { callee, args })
                    if args.len() == 1
                        && matches!(&callee.kind, ExprKind::Path(p) if p == "enter" || p == "exit")
            )
    })?;
    let a = attrs.remove(i);
    let ExprKind::Call { callee, mut args } = a.args.into_iter().next()?.kind else {
        return None;
    };
    let kind = match &callee.kind {
        ExprKind::Path(p) if p == "enter" => "entered",
        _ => "exited",
    };
    Some((kind, args.remove(0).expr))
}

/// `@in_state(S::V)`: the arguments of the attribute (the state the body runs in).
fn take_in_state(attrs: &mut Vec<Attr>) -> Option<Expr> {
    take_attr(attrs, "in_state")?.args.into_iter().next()
}

fn take_attr(attrs: &mut Vec<Attr>, name: &str) -> Option<Attr> {
    let i = attrs.iter().position(|a| a.name.name == name)?;
    Some(attrs.remove(i))
}

/// `@system(Update, after: [a], before: [b])` and `@behaviour(requires: [A], after: [x])` carry
/// what used to be the attributes `@schedule`, `@after` and `@before`: the lowering produces those
/// (the ECS pass reads them), and reports arguments the attribute does not have.
fn expand_ecs_args(a: &Attr, allowed: &[&str], diags: &mut Vec<Diagnostic>) -> Vec<Attr> {
    let mut out = Vec::new();
    let mut label: Option<&str> = None;
    let mut groups: Vec<(&str, Vec<Expr>)> = Vec::new();
    for (i, e) in a.args.iter().enumerate() {
        match a.labels.get(i).and_then(|l| l.as_deref()) {
            Some(l) => {
                label = Some(l);
                groups.push((l, vec![e.clone()]));
            }
            None => match (label, groups.last_mut()) {
                (Some(_), Some(g)) => g.1.push(e.clone()),
                _ => groups.push(("", vec![e.clone()])),
            },
        }
    }
    let mk = |name: &str, args: Vec<Expr>| Attr {
        name: Ident {
            name: name.to_string(),
            span: a.name.span,
        },
        labels: vec![None; args.len()],
        args,
        span: a.span,
        text: a.text.clone(),
    };
    for (l, mut args) in groups {
        // `after: [a, b]` is a list; `after: a` is one name
        if let [
            Expr {
                kind: ExprKind::List(xs),
                ..
            },
        ] = &args[..]
        {
            args = xs.clone();
        }
        match l {
            "" if a.name.name == "system" => out.push(mk("schedule", args)),
            "after" | "before" => out.push(mk(l, args)),
            "requires" if a.name.name == "behaviour" => {}
            _ => {
                let span = args.first().map_or(a.span, |e| e.span);
                let mut msg = format!("`@{}` has no argument `{l}`", a.name.name);
                if l.is_empty() {
                    msg = format!("`@{}` takes only named arguments", a.name.name);
                }
                let d = Diagnostic::error("E0262", msg, span)
                    .with_help(format!("the arguments are {}", allowed.join(", ")));
                diags.push(d);
            }
        }
    }
    out
}

/// The `Ident`s of the arguments of `@behaviour(requires: A, B)` after the `requires:` label.
fn requires_of(a: &Attr) -> Vec<Ident> {
    let mut out = Vec::new();
    let mut on = false;
    for (i, e) in a.args.iter().enumerate() {
        match a.labels.get(i).and_then(|l| l.as_deref()) {
            Some("requires") => on = true,
            Some(_) => on = false,
            None => {}
        }
        if !on {
            continue;
        }
        match &e.kind {
            ExprKind::Path(p) => out.push(Ident {
                name: p.clone(),
                span: e.span,
            }),
            ExprKind::List(xs) => {
                for x in xs {
                    if let ExprKind::Path(p) = &x.kind {
                        out.push(Ident {
                            name: p.clone(),
                            span: x.span,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    out
}

impl Cx<'_> {
    /// A struct of a script: `@component struct`, `@resource struct`, `@event struct`,
    /// `@message struct` and `@behaviour(requires: ..) struct` are the ECS items of the host module
    /// `ecs` (L4f); any other struct stays one.
    fn struct_item(&mut self, n: Node<'_>) -> Item {
        let mut decl = self.struct_decl(n, false);
        // `@data struct` (the `editor` module's attribute): a value type edited in Details
        if take_attr(&mut decl.attrs, "data").is_some() {
            decl.data = true;
            return Item::Struct(decl);
        }
        for (name, kind) in [
            ("component", EcsKind::Component),
            ("event", EcsKind::Event),
            ("message", EcsKind::Message),
            ("resource", EcsKind::Resource),
        ] {
            if take_attr(&mut decl.attrs, name).is_some() {
                return Item::Ecs(EcsDecl { kind, decl });
            }
        }
        // the `@behaviour` attribute stays on the declaration (the checker's fix-its edit it)
        if let Some(b) = decl
            .attrs
            .iter()
            .find(|a| a.name.name == "behaviour")
            .cloned()
        {
            let extra = expand_ecs_args(
                &b,
                &["requires: [..]", "after: [..]", "before: [..]"],
                self.diags,
            );
            decl.attrs.extend(extra);
            return Item::Behaviour(BehaviourDecl {
                name: decl.name,
                requires: requires_of(&b),
                fields: decl.fields,
                hooks: Vec::new(),
                fns: Vec::new(),
                attrs: decl.attrs,
                doc: decl.doc,
                span: decl.span,
            });
        }
        Item::Struct(decl)
    }

    fn ecs_decl(&mut self, n: Node<'_>) -> EcsDecl {
        let kind = match n.child_token(K::Ident).map(|t| t.text()) {
            Some("event") => EcsKind::Event,
            Some("message") => EcsKind::Message,
            Some("resource") => EcsKind::Resource,
            _ => EcsKind::Component,
        };
        let mut decl = self.struct_decl(n, false);
        decl.name = ident_nth(n, 1);
        EcsDecl { kind, decl }
    }

    fn behaviour_decl(&mut self, n: Node<'_>) -> BehaviourDecl {
        let requires = n.child_node(K::RequiresClause).map_or_else(Vec::new, |r| {
            r.child_tokens()
                .filter(|t| t.kind() == K::Ident)
                .skip(1)
                .map(|t| Ident {
                    name: t.text().to_string(),
                    span: t.span(),
                })
                .collect()
        });
        let mut fields = Vec::new();
        let mut hooks = Vec::new();
        let mut fns = Vec::new();
        let sd = self.struct_decl(n, false);
        fields.extend(sd.fields);
        for c in n.child_nodes() {
            match c.kind() {
                K::FnDef => fns.push(self.fn_decl(c)),
                K::HookDef => {
                    let f = self.fn_decl(c);
                    hooks.push(HookDecl {
                        name: ident_nth(c, 1),
                        params: f.params,
                        body: f.body,
                        attrs: f.attrs,
                        doc: f.doc,
                        span: f.span,
                    });
                }
                _ => {}
            }
        }
        BehaviourDecl {
            name: ident_nth(n, 1),
            requires,
            fields,
            hooks,
            fns,
            attrs: sd.attrs,
            doc: sd.doc,
            span: sd.span,
        }
    }

    fn struct_decl(&mut self, n: Node<'_>, data: bool) -> StructDecl {
        let fields = n
            .child_nodes()
            .filter(|c| c.kind() == K::FieldDef)
            .map(|f| {
                let default = f
                    .child_node(K::DefaultValue)
                    .and_then(|d| d.child_nodes().next())
                    .map(|e| self.expr(e));
                FieldDecl {
                    name: ident(f),
                    ty: f
                        .child_nodes()
                        .find(|c| is_type(c.kind()))
                        .map_or_else(|| err_ty(f), |t| self.ty(t)),
                    export: f.child_token(K::ExportKw).is_some(),
                    state: f.child_token(K::VarKw).is_some(),
                    default,
                    attrs: self.attrs(f),
                    doc: doc_of(f),
                    span: trimmed(f),
                }
            })
            .collect();
        StructDecl {
            name: ident(n),
            fields,
            span: trimmed(n),
            data,
            attrs: self.attrs(n),
            doc: doc_of(n),
        }
    }

    fn enum_decl(&mut self, n: Node<'_>) -> EnumDecl {
        let variants = n
            .child_nodes()
            .filter(|c| c.kind() == K::VariantDef)
            .map(|v| {
                // `(name: T, T)` and `{ name: T }`: identifiers followed by a colon name a field
                let toks: Vec<_> = v.children().collect();
                let mut fields = Vec::new();
                let named = v.child_token(K::LBrace).is_some();
                let mut pending: Option<Ident> = None;
                let mut idx = 0usize;
                for (i, c) in toks.iter().enumerate() {
                    if c.is_token() && c.kind() == K::Ident && i > 0 {
                        // the variant's own name is the first identifier token
                        let next_colon = toks[i + 1..]
                            .iter()
                            .find(|x| !x.kind().is_trivia())
                            .is_some_and(|x| x.is_token() && x.kind() == K::Colon);
                        if next_colon {
                            pending = Some(Ident {
                                name: c.text().to_string(),
                                span: c.span(),
                            });
                        }
                    } else if !c.is_token() && is_type(c.kind()) {
                        let name = pending.take().unwrap_or_else(|| Ident {
                            name: idx.to_string(),
                            span: trimmed(*c),
                        });
                        idx += 1;
                        fields.push((name, self.ty(*c)));
                    }
                }
                VariantDecl {
                    name: ident(v),
                    fields,
                    named,
                    attrs: self.attrs(v),
                    doc: doc_of(v),
                    span: trimmed(v),
                }
            })
            .collect();
        EnumDecl {
            name: ident(n),
            variants,
            span: trimmed(n),
            attrs: self.attrs(n),
            doc: doc_of(n),
        }
    }

    fn attrs(&mut self, n: Node<'_>) -> Vec<Attr> {
        n.child_nodes()
            .filter(|c| c.kind() == K::Attr)
            .filter_map(|a| {
                let name = a
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident || t.kind().is_keyword())?;
                let mut labels = Vec::new();
                let args = a.child_node(K::ArgList).map_or_else(Vec::new, |al| {
                    al.child_nodes()
                        .filter(|x| x.kind() == K::Arg)
                        .filter_map(|x| {
                            let e = x.child_nodes().next()?;
                            labels.push(
                                x.child_token(K::Ident)
                                    .filter(|_| x.child_token(K::Colon).is_some())
                                    .map(|t| t.text().to_string()),
                            );
                            Some(self.expr(e))
                        })
                        .collect()
                });
                Some(Attr {
                    labels,
                    name: Ident {
                        name: name.text().to_string(),
                        span: name.span(),
                    },
                    args,
                    span: trimmed(a),
                    text: a.content_span().text(a.tree_source()).to_string(),
                })
            })
            .collect()
    }

    fn validate_decl(&mut self, n: Node<'_>) -> ValidateDecl {
        let idents: Vec<_> = n.child_tokens().filter(|t| t.kind() == K::Ident).collect();
        let id = |i: usize| {
            idents.get(i).map_or_else(
                || Ident {
                    name: "<missing>".into(),
                    span: Span::new(n.span().start, n.span().start),
                },
                |t| Ident {
                    name: t.text().to_string(),
                    span: t.span(),
                },
            )
        };
        ValidateDecl {
            target: id(0),
            param: id(1),
            ret: n
                .child_node(K::RetType)
                .and_then(|r| r.child_nodes().next())
                .map(|t| self.ty(t)),
            body: match n.child_node(K::Block) {
                Some(b) => self.block(b),
                None => Block {
                    stmts: vec![],
                    tail: None,
                    span: n.span(),
                },
            },
            span: trimmed(n),
            doc: doc_of(n),
        }
    }

    fn fn_decl(&mut self, n: Node<'_>) -> FnDecl {
        let mut params = Vec::new();
        if let Some(pl) = n.child_node(K::ParamList) {
            for p in pl.child_nodes().filter(|c| c.kind() == K::Param) {
                let name = ident(p);
                let ty = match p.child_nodes().next() {
                    Some(t) => self.ty(t),
                    None if name.name == "self" => TypeExpr {
                        kind: TypeKind::Infer,
                        span: name.span,
                    },
                    None => err_ty(p),
                };
                params.push(Param {
                    var: p.child_token(K::VarKw).is_some(),
                    name,
                    ty,
                });
            }
        }
        let ret = n
            .child_node(K::RetType)
            .and_then(|r| r.child_nodes().next())
            .map(|t| self.ty(t));
        let body = match n.child_node(K::Block) {
            Some(b) => self.block(b),
            None => Block {
                stmts: vec![],
                tail: None,
                span: n.span(),
            },
        };
        let generics = generics_of(n);
        FnDecl {
            name: ident(n),
            generics,
            has_body: n.child_node(K::Block).is_some(),
            params,
            ret,
            body,
            span: trimmed(n),
            attrs: self.attrs(n),
            doc: doc_of(n),
            coro: n.child_node(K::CoroMark).is_some(),
            fn_kw: n
                .child_token(K::FnKw)
                .map_or_else(|| ident(n).span.start, |t| t.content_span().start),
        }
    }

    fn ty(&mut self, n: Node<'_>) -> TypeExpr {
        self.depth += 1;
        let r = crate::stack::segmented(self.depth, self, |s| s.ty_impl(n));
        self.depth -= 1;
        r
    }

    fn ty_impl(&mut self, n: Node<'_>) -> TypeExpr {
        let span = trimmed(n);
        let kind = match n.kind() {
            K::TypeRef => match n.child_token(K::Ident) {
                Some(_) if n.child_token(K::Lt).is_some() => {
                    TypeKind::Generic(path_of(n), n.child_nodes().map(|c| self.ty(c)).collect())
                }
                Some(_) => TypeKind::Named(path_of(n)),
                None if n.child_token(K::LParen).is_some() => TypeKind::Unit,
                None => TypeKind::Error,
            },
            K::TupleType => {
                let mut parts: Vec<TypeExpr> = n.child_nodes().map(|c| self.ty(c)).collect();
                if parts.len() == 1 && n.child_token(K::Comma).is_none() {
                    // `(T)` is `T`
                    return parts.pop().unwrap();
                }
                TypeKind::Tuple(parts)
            }
            K::FnType => {
                let mut parts: Vec<TypeExpr> = n.child_nodes().map(|c| self.ty(c)).collect();
                let ret = if n.child_token(K::Arrow).is_some() {
                    parts.pop()
                } else {
                    None
                };
                let ret = ret.unwrap_or(TypeExpr {
                    kind: TypeKind::Unit,
                    span,
                });
                TypeKind::Fn(parts, Box::new(ret))
            }
            K::ListType => match n.child_nodes().next() {
                Some(inner) => TypeKind::List(Box::new(self.ty(inner))),
                None => TypeKind::Error,
            },
            K::OptionType => match n.child_nodes().next() {
                Some(inner) => TypeKind::Option(Box::new(self.ty(inner))),
                None => TypeKind::Error,
            },
            _ => TypeKind::Error,
        };
        TypeExpr { kind, span }
    }

    fn block(&mut self, n: Node<'_>) -> Block {
        self.depth += 1;
        let r = crate::stack::segmented(self.depth, self, |s| s.block_impl(n));
        self.depth -= 1;
        r
    }

    fn block_impl(&mut self, n: Node<'_>) -> Block {
        let items: Vec<Node<'_>> = n.child_nodes().collect();
        self.block_items(&items, trimmed(n))
    }

    /// The statements `items` as a block. A destructuring `let` (`let (a, b) = e`, or
    /// `let Some(x) = e else { .. }`) wraps the rest of the block into a `match` on `e`, so the
    /// checker's pattern machinery (types, exhaustiveness, divergence of `else`) does the work.
    fn block_items(&mut self, items: &[Node<'_>], span: Span) -> Block {
        let mut stmts = Vec::new();
        let mut tail = None;
        for (i, s) in items.iter().enumerate() {
            let last = i + 1 == items.len();
            match s.kind() {
                K::LetStmt if s.child_nodes().any(|c| is_pat(c.kind())) => {
                    let mut kids = s.child_nodes();
                    let pat = kids.next().map(|p| self.pat(p));
                    let init = kids.next().map_or_else(|| err_expr(*s), |e| self.expr(e));
                    let els = kids.next().filter(|b| b.kind() == K::Block);
                    let rest_span = match items.get(i + 1) {
                        Some(f) => Span::new(f.span().start, span.end),
                        None => Span::new(span.end, span.end),
                    };
                    let rest = self.block_items(&items[i + 1..], rest_span);
                    let (Some(pat), rest_span2) = (pat, rest.span) else {
                        break;
                    };
                    let mut arms = vec![MatchArm {
                        pat: pat.clone(),
                        guard: None,
                        body: Expr {
                            kind: ExprKind::Block(rest),
                            span: rest_span2,
                        },
                        span: trimmed(*s),
                    }];
                    if let Some(e) = els {
                        let eb = self.block(e);
                        let es = eb.span;
                        arms.push(MatchArm {
                            pat: Pat {
                                kind: PatKind::Wild,
                                span: es,
                            },
                            guard: None,
                            body: Expr {
                                kind: ExprKind::MustDiverge(Box::new(Expr {
                                    kind: ExprKind::Block(eb),
                                    span: es,
                                })),
                                span: es,
                            },
                            span: es,
                        });
                    }
                    tail = Some(Box::new(Expr {
                        kind: ExprKind::Match {
                            scrut: Box::new(init),
                            arms,
                        },
                        span: trimmed(*s),
                    }));
                    break;
                }
                K::LetStmt => {
                    let init = s
                        .child_nodes()
                        .find(|c| !is_type(c.kind()))
                        .map_or_else(|| err_expr(*s), |e| self.expr(e));
                    stmts.push(Stmt::Let(LetStmt {
                        mutable: s.child_token(K::VarKw).is_some(),
                        name: ident(*s),
                        ty: s
                            .child_nodes()
                            .find(|c| is_type(c.kind()))
                            .map(|t| self.ty(t)),
                        init,
                        span: trimmed(*s),
                    }));
                }
                K::ExprStmt => {
                    let Some(e) = s.child_nodes().next() else {
                        continue;
                    };
                    let e = self.expr(e);
                    let has_semi = s.child_token(K::Semi).is_some();
                    if last && !has_semi {
                        tail = Some(Box::new(e));
                    } else {
                        stmts.push(Stmt::Expr(e));
                    }
                }
                _ => {}
            }
        }
        Block { stmts, tail, span }
    }

    fn expr(&mut self, n: Node<'_>) -> Expr {
        self.depth += 1;
        let r = crate::stack::segmented(self.depth, self, |s| s.expr_impl(n));
        self.depth -= 1;
        r
    }

    fn expr_impl(&mut self, n: Node<'_>) -> Expr {
        let span = trimmed(n);
        let nodes = || n.child_nodes();
        let kind = match n.kind() {
            K::LiteralExpr => self.literal(n),
            K::PathExpr => ExprKind::Path(path_of(n)),
            K::UnitExpr => ExprKind::Unit,
            K::MapExpr => {
                let items: Vec<Node<'_>> = nodes().collect();
                ExprKind::MapLit(
                    items
                        .chunks(2)
                        .filter(|c| c.len() == 2)
                        .map(|c| (self.expr(c[0]), self.expr(c[1])))
                        .collect(),
                )
            }
            K::TupleExpr => ExprKind::Tuple(nodes().map(|e| self.expr(e)).collect()),
            K::TryExpr => match nodes().next() {
                Some(e) => ExprKind::Try(Box::new(self.expr(e))),
                None => ExprKind::Error,
            },
            K::ParenExpr => {
                return match nodes().next() {
                    Some(inner) => Expr {
                        span,
                        ..self.expr(inner)
                    },
                    None => err_expr(n),
                };
            }
            K::UnaryExpr => self.lower_unary(n),
            K::BinExpr => self.lower_binary(n),
            K::AssignExpr => self.lower_assign(n),
            K::CallExpr => self.lower_call(n),
            K::FieldExpr => match nodes().next() {
                Some(b) => {
                    let name = n
                        .child_tokens()
                        .find(|t| matches!(t.kind(), K::Ident | K::IntLit))
                        .map_or_else(
                            || ident(n),
                            |t| Ident {
                                name: t.text().to_string(),
                                span: t.span(),
                            },
                        );
                    ExprKind::Field(Box::new(self.expr(b)), name)
                }
                None => ExprKind::Error,
            },
            K::IndexExpr => self.lower_index(n),
            K::CastExpr => self.lower_cast(n),
            K::IfExpr if n.child_node(K::LetCond).is_some() => self.lower_if_let(n),
            K::IfExpr => self.lower_if_expr(n),
            K::WhileExpr if n.child_node(K::LetCond).is_some() => self.lower_while_let(n),
            K::WhileExpr => self.lower_while_expr(n),
            K::AccessExpr => {
                let word = n
                    .child_tokens()
                    .filter(|t| t.kind() == K::Ident)
                    .map(|t| t.text().to_string())
                    .next()
                    .unwrap_or_default();
                let op = match word.as_str() {
                    "get" => AccessOp::Get,
                    "has" => AccessOp::Has,
                    "remove" => AccessOp::Remove,
                    "despawn_all" => AccessOp::DespawnAll,
                    "has_res" => AccessOp::HasRes,
                    "remove_res" => AccessOp::RemoveRes,
                    _ => AccessOp::Res,
                };
                let mutable = n
                    .child_tokens()
                    .any(|t| t.kind() == K::Ident && t.text() == "mut");
                let ty = nodes().find(|c| is_type(c.kind()));
                let base = if matches!(
                    op,
                    AccessOp::Res | AccessOp::DespawnAll | AccessOp::HasRes | AccessOp::RemoveRes
                ) {
                    None
                } else {
                    nodes()
                        .find(|c| !is_type(c.kind()))
                        .map(|b| Box::new(self.expr(b)))
                };
                match ty {
                    Some(t) => ExprKind::Access {
                        base,
                        op,
                        ty: self.ty(t),
                        mutable,
                    },
                    None => ExprKind::Error,
                }
            }
            K::ConcurrentExpr => {
                let race = n
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident)
                    .is_some_and(|t| t.text() == "race");
                match nodes().find(|b| b.kind() == K::Block) {
                    Some(b) => ExprKind::Concurrent {
                        race,
                        body: self.block(b),
                    },
                    None => ExprKind::Error,
                }
            }
            // `wait_until { cond }` is the call of the checker's own `wait_until` with a closure of
            // no parameters; the sugar pass turns it into a loop that reads the live state
            K::WaitUntilExpr => match nodes().find(|b| b.kind() == K::Block) {
                Some(b) => {
                    let bspan = trimmed(b);
                    let body = Expr {
                        kind: ExprKind::Block(self.block(b)),
                        span: bspan,
                    };
                    ExprKind::Call {
                        callee: Box::new(Expr {
                            kind: ExprKind::Path("wait_until".to_string()),
                            span,
                        }),
                        args: vec![Arg {
                            var: false,
                            expr: Expr {
                                kind: ExprKind::Closure {
                                    params: vec![],
                                    ret: None,
                                    body: Box::new(body),
                                },
                                span: bspan,
                            },
                        }],
                    }
                }
                None => ExprKind::Error,
            },
            K::LoopExpr => match nodes().find(|b| b.kind() == K::Block) {
                Some(b) => ExprKind::Loop(self.block(b)),
                None => ExprKind::Error,
            },
            K::QueryExpr => ExprKind::Query(self.query_expr(n)),
            K::RemovedExpr => match nodes().find(|c| is_type(c.kind())) {
                Some(t) => ExprKind::Removed(self.ty(t)),
                None => ExprKind::Error,
            },
            K::BreakExpr => ExprKind::Break,
            K::ContinueExpr => ExprKind::Continue,
            K::ForExpr => self.lower_for_expr(n),
            K::RangeExpr => self.lower_range(n),
            K::InterpExpr => self.lower_interp(n),
            K::ReturnExpr => ExprKind::Return(nodes().next().map(|e| Box::new(self.expr(e)))),
            K::Block => ExprKind::Block(self.block(n)),
            K::StructLit => self.lower_struct_lit(n),
            K::ListExpr => ExprKind::List(nodes().map(|e| self.expr(e)).collect()),
            K::MatchExpr => self.lower_match_expr(n),
            K::ClosureExpr => self.lower_closure(n),
            _ => ExprKind::Error,
        };
        Expr { kind, span }
    }

    #[inline(never)]
    fn lower_unary(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let op = match n.child_tokens().next().map(|t| t.kind()) {
            Some(K::NotKw) => UnOp::Not,
            _ => UnOp::Neg,
        };
        match nodes().next() {
            Some(e) => ExprKind::Unary(op, Box::new(self.expr(e))),
            None => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_binary(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let op = match n.child_tokens().next().map(|t| t.kind()) {
            Some(K::Plus) => BinOp::Add,
            Some(K::Minus) => BinOp::Sub,
            Some(K::Star) => BinOp::Mul,
            Some(K::Slash) => BinOp::Div,
            Some(K::Percent) => BinOp::Rem,
            Some(K::EqEq) => BinOp::Eq,
            Some(K::NotEq) => BinOp::Ne,
            Some(K::Lt) => BinOp::Lt,
            Some(K::Le) => BinOp::Le,
            Some(K::Gt) => BinOp::Gt,
            Some(K::Ge) => BinOp::Ge,
            Some(K::AndKw) => BinOp::And,
            Some(K::QuestionQuestion) => BinOp::Coalesce,
            _ => BinOp::Or,
        };
        let mut it = nodes();
        match (it.next(), it.next()) {
            (Some(l), Some(r)) => {
                ExprKind::Binary(op, Box::new(self.expr(l)), Box::new(self.expr(r)))
            }
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_assign(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let op = match n.child_tokens().next().map(|t| t.kind()) {
            Some(K::PlusEq) => Some(BinOp::Add),
            Some(K::MinusEq) => Some(BinOp::Sub),
            Some(K::StarEq) => Some(BinOp::Mul),
            Some(K::SlashEq) => Some(BinOp::Div),
            _ => None,
        };
        let assign_ne = n.child_tokens().any(|t| t.kind() == K::QuestionEq);
        let mut it = nodes();
        match (it.next(), it.next()) {
            (Some(l), Some(r)) if assign_ne => {
                // `a ?= b` is `{ let $ne = b; if a != $ne { a = $ne } }`
                let (lhs, rhs) = (self.expr(l), self.expr(r));
                let sp = trimmed(n);
                let tmp = |span| Expr {
                    kind: ExprKind::Path("$ne".to_string()),
                    span,
                };
                let assign = Expr {
                    kind: ExprKind::Assign {
                        op: None,
                        lhs: Box::new(lhs.clone()),
                        rhs: Box::new(tmp(sp)),
                    },
                    span: sp,
                };
                let cond = Expr {
                    kind: ExprKind::Binary(BinOp::Ne, Box::new(lhs), Box::new(tmp(sp))),
                    span: sp,
                };
                let then = Block {
                    stmts: vec![Stmt::Expr(assign)],
                    tail: None,
                    span: sp,
                };
                ExprKind::Block(Block {
                    stmts: vec![
                        Stmt::Let(LetStmt {
                            mutable: false,
                            name: Ident {
                                name: "$ne".to_string(),
                                span: sp,
                            },
                            ty: None,
                            init: rhs,
                            span: sp,
                        }),
                        Stmt::Expr(Expr {
                            kind: ExprKind::If {
                                cond: Box::new(cond),
                                then,
                                els: None,
                            },
                            span: sp,
                        }),
                    ],
                    tail: None,
                    span: sp,
                })
            }
            (Some(l), Some(r)) => ExprKind::Assign {
                op,
                lhs: Box::new(self.expr(l)),
                rhs: Box::new(self.expr(r)),
            },
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_call(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let callee = nodes().next();
        let args = n.child_node(K::ArgList).map_or_else(Vec::new, |al| {
            al.child_nodes()
                .filter(|a| a.kind() == K::Arg)
                .filter_map(|a| {
                    let e = a.child_nodes().next()?;
                    Some(Arg {
                        var: a.child_token(K::VarKw).is_some(),
                        expr: self.expr(e),
                    })
                })
                .collect()
        });
        match callee {
            Some(c) => ExprKind::Call {
                callee: Box::new(self.expr(c)),
                args,
            },
            None => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_index(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        match (it.next(), it.next()) {
            (Some(b), Some(i)) => ExprKind::Index(Box::new(self.expr(b)), Box::new(self.expr(i))),
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_cast(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        match (it.next(), it.next()) {
            (Some(b), Some(t)) => ExprKind::Cast(Box::new(self.expr(b)), self.ty(t)),
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_if_let(&mut self, n: Node<'_>) -> ExprKind {
        let lc = n.child_node(K::LetCond).unwrap();
        let mut lit = lc.child_nodes();
        let (pat, scrut) = (lit.next(), lit.next());
        let then = n.child_nodes().find(|b| b.kind() == K::Block);
        let els = n
            .child_node(K::ElseBranch)
            .and_then(|e| e.child_nodes().next());
        match (pat, scrut, then) {
            (Some(p), Some(s), Some(t)) => ExprKind::IfLet {
                pat: self.pat(p),
                scrut: Box::new(self.expr(s)),
                then: self.block(t),
                els: els.map(|e| Box::new(self.expr(e))),
            },
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_if_expr(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        let cond = it.next();
        let then = it.next().filter(|b| b.kind() == K::Block);
        let els = n
            .child_node(K::ElseBranch)
            .and_then(|e| e.child_nodes().next());
        match (cond, then) {
            (Some(c), Some(t)) => ExprKind::If {
                cond: Box::new(self.expr(c)),
                then: self.block(t),
                els: els.map(|e| Box::new(self.expr(e))),
            },
            _ => ExprKind::Error,
        }
    }

    /// `while let P = e { body }` is `loop { match e { P => { body }, _ => break } }`.
    fn query_expr(&mut self, n: Node<'_>) -> QueryExpr {
        // `mut` before a type is an identifier token directly in the node
        let mut items = Vec::new();
        let mut mutable = false;
        let mut filters = Vec::new();
        for c in n.children() {
            if c.is_token() {
                if c.kind() == K::Ident && c.text() == "mut" {
                    mutable = true;
                }
            } else if is_type(c.kind()) {
                items.push(QueryItem {
                    mutable,
                    ty: self.ty(c),
                });
                mutable = false;
            } else if c.kind() == K::QueryFilter {
                filters.push(QueryFilter {
                    kind: ident(c),
                    types: c
                        .child_nodes()
                        .filter(|t| is_type(t.kind()))
                        .map(|t| self.ty(t))
                        .collect(),
                });
            }
        }
        QueryExpr {
            items,
            filters,
            span: trimmed(n),
        }
    }

    #[inline(never)]
    fn lower_while_let(&mut self, n: Node<'_>) -> ExprKind {
        let lc = n.child_node(K::LetCond).unwrap();
        let mut lit = lc.child_nodes();
        let (pat, scrut) = (lit.next(), lit.next());
        let body = n.child_nodes().find(|b| b.kind() == K::Block);
        match (pat, scrut, body) {
            (Some(p), Some(sc), Some(b)) => {
                let body = self.block(b);
                let bspan = body.span;
                let arms = vec![
                    MatchArm {
                        pat: self.pat(p),
                        guard: None,
                        body: Expr {
                            kind: ExprKind::Block(body),
                            span: bspan,
                        },
                        span: bspan,
                    },
                    MatchArm {
                        pat: Pat {
                            kind: PatKind::Wild,
                            span: bspan,
                        },
                        guard: None,
                        body: Expr {
                            kind: ExprKind::Break,
                            span: bspan,
                        },
                        span: bspan,
                    },
                ];
                let span = trimmed(n);
                ExprKind::Loop(Block {
                    stmts: vec![],
                    tail: Some(Box::new(Expr {
                        kind: ExprKind::Match {
                            scrut: Box::new(self.expr(sc)),
                            arms,
                        },
                        span,
                    })),
                    span,
                })
            }
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_while_expr(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        match (it.next(), it.next().filter(|b| b.kind() == K::Block)) {
            (Some(c), Some(b)) => ExprKind::While {
                cond: Box::new(self.expr(c)),
                body: self.block(b),
            },
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_for_expr(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        match (it.next(), it.next().filter(|b| b.kind() == K::Block)) {
            (Some(i), Some(b)) => {
                let mut ids = n
                    .child_tokens()
                    .filter(|t| t.kind() == K::Ident)
                    .map(|t| Ident {
                        name: t.text().to_string(),
                        span: t.span(),
                    });
                let var = ids.next().unwrap_or_else(|| ident(n));
                let mut vars: Vec<(Ident, bool)> = Vec::new();
                let mut next_var = false;
                for t in n.child_tokens() {
                    match t.kind() {
                        K::VarKw => next_var = true,
                        K::Ident => {
                            vars.push((
                                Ident {
                                    name: t.text().to_string(),
                                    span: t.span(),
                                },
                                next_var,
                            ));
                            next_var = false;
                        }
                        _ => {}
                    }
                }
                ExprKind::For {
                    var,
                    var2: ids.next(),
                    vars,
                    iter: Box::new(self.expr(i)),
                    body: self.block(b),
                }
            }
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_range(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        match (it.next(), it.next()) {
            (Some(lo), Some(hi)) => ExprKind::Range(
                Box::new(self.expr(lo)),
                Box::new(self.expr(hi)),
                n.child_token(K::DotDotEq).is_some(),
            ),
            _ => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_interp(&mut self, n: Node<'_>) -> ExprKind {
        let mut parts = Vec::new();
        for c in n.children() {
            if c.is_token() {
                let t = c.text();
                if c.kind() == K::FmtSpec {
                    parts.push(InterpPart::Spec(t[1..].to_string(), c.span()));
                    continue;
                }
                let inner = match c.kind() {
                    K::StrBegin => t.strip_prefix('"').and_then(|t| t.strip_suffix('{')),
                    K::StrMid => t.strip_prefix('}').and_then(|t| t.strip_suffix('{')),
                    K::StrEnd => t.strip_prefix('}').and_then(|t| t.strip_suffix('"')),
                    _ => None,
                };
                if let Some(s) = inner {
                    let s = self.unescape(s, c.span());
                    if !s.is_empty() {
                        parts.push(InterpPart::Text(s));
                    }
                }
            } else if !c.kind().is_trivia() {
                parts.push(InterpPart::Expr(self.expr(c)));
            }
        }
        ExprKind::Interp(parts)
    }

    #[inline(never)]
    fn lower_struct_lit(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let fields = nodes()
            .filter(|f| f.kind() == K::StructLitField)
            .filter_map(|f| {
                let v = f.child_nodes().next()?;
                // `..base` (update syntax) is the field named `..`
                let name = if f.child_token(K::DotDot).is_some() {
                    Ident {
                        name: "..".into(),
                        span: f.child_token(K::DotDot)?.span(),
                    }
                } else {
                    ident(f)
                };
                Some((name, self.expr(v)))
            })
            .collect();
        ExprKind::StructLit {
            name: Ident {
                name: path_of(n),
                span: n
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident)
                    .map_or_else(|| trimmed(n), |t| t.span()),
            },
            fields,
        }
    }

    #[inline(never)]
    fn lower_match_expr(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        let mut it = nodes();
        let scrut = it.next();
        let arms: Vec<MatchArm> = it
            .filter(|a| a.kind() == K::MatchArm)
            .filter_map(|a| {
                let mut parts = a.child_nodes();
                let pat = parts.next()?;
                let mut guard = None;
                let mut body = None;
                for c in parts {
                    if c.kind() == K::MatchGuard {
                        guard = c.child_nodes().next().map(|g| self.expr(g));
                    } else if body.is_none() {
                        body = Some(self.expr(c));
                    }
                }
                Some(MatchArm {
                    pat: self.pat(pat),
                    guard,
                    body: body.unwrap_or_else(|| err_expr(a)),
                    span: trimmed(a),
                })
            })
            .collect();
        match scrut {
            Some(s) => ExprKind::Match {
                scrut: Box::new(self.expr(s)),
                arms,
            },
            None => ExprKind::Error,
        }
    }

    #[inline(never)]
    fn lower_closure(&mut self, n: Node<'_>) -> ExprKind {
        let nodes = || n.child_nodes();

        // `|(a, b)| body` is `|$p0| match $p0 { (a, b) => body }`
        let mut destructure: Vec<(String, Pat)> = Vec::new();
        let mut params: Vec<ClosureParam> = Vec::new();
        for p in nodes().filter(|c| c.kind() == K::ClosureParam) {
            let pat_node = p.child_nodes().find(|c| c.kind() == K::PatTuple);
            let ty = p
                .child_nodes()
                .find(|c| c.kind() != K::PatTuple)
                .map(|t| self.ty(t));
            match pat_node {
                Some(pn) => {
                    let name = format!("$p{}", destructure.len());
                    let span = trimmed(pn);
                    destructure.push((name.clone(), self.pat(pn)));
                    params.push(ClosureParam {
                        name: Ident { name, span },
                        ty,
                    });
                }
                None => params.push(ClosureParam { name: ident(p), ty }),
            }
        }
        let ret = n
            .child_node(K::RetType)
            .and_then(|r| r.child_nodes().next())
            .map(|t| self.ty(t));
        let body = nodes().find(|c| !matches!(c.kind(), K::ClosureParam | K::RetType));
        match body {
            Some(b) => {
                let mut body = self.expr(b);
                for (name, pat) in destructure.into_iter().rev() {
                    let span = body.span;
                    body = Expr {
                        kind: ExprKind::Match {
                            scrut: Box::new(Expr {
                                kind: ExprKind::Path(name),
                                span: pat.span,
                            }),
                            arms: vec![MatchArm {
                                pat,
                                guard: None,
                                body,
                                span,
                            }],
                        },
                        span,
                    };
                }
                ExprKind::Closure {
                    params,
                    ret,
                    body: Box::new(body),
                }
            }
            None => ExprKind::Error,
        }
    }

    fn pat(&mut self, n: Node<'_>) -> Pat {
        self.depth += 1;
        let r = crate::stack::segmented(self.depth, self, |s| s.pat_impl(n));
        self.depth -= 1;
        r
    }

    fn pat_impl(&mut self, n: Node<'_>) -> Pat {
        let span = trimmed(n);
        let nodes = || n.child_nodes();
        let kind = match n.kind() {
            K::PatWild => PatKind::Wild,
            K::PatBind => PatKind::Bind(ident(n).name),
            K::PatPath => PatKind::Path(path_of(n)),
            K::PatVariant => PatKind::Variant(path_of(n), nodes().map(|p| self.pat(p)).collect()),
            K::PatStruct => PatKind::Struct {
                path: path_of(n),
                fields: nodes()
                    .filter(|f| f.kind() == K::PatField)
                    .map(|f| (ident(f), f.child_nodes().next().map(|p| self.pat(p))))
                    .collect(),
                rest: n.child_token(K::DotDot).is_some(),
            },
            K::PatTuple => PatKind::Tuple(nodes().map(|p| self.pat(p)).collect()),
            K::PatOr => PatKind::Or(nodes().map(|p| self.pat(p)).collect()),
            K::PatRange => {
                let mut v = nodes().map(|l| self.pat_int(l));
                match (v.next(), v.next()) {
                    (Some(Some(lo)), Some(Some(hi))) => PatKind::Range(lo, hi),
                    _ => PatKind::Error,
                }
            }
            K::PatLit => {
                let neg = n.child_token(K::Minus).is_some();
                match n.child_tokens().find(|t| t.kind() != K::Minus) {
                    Some(t) => match t.kind() {
                        K::TrueKw => PatKind::Bool(true),
                        K::FalseKw => PatKind::Bool(false),
                        K::StringLit => {
                            let raw = t.text();
                            let body = raw
                                .strip_prefix('"')
                                .map(|s| s.strip_suffix('"').unwrap_or(s))
                                .unwrap_or(raw);
                            PatKind::Str(self.unescape(body, t.span()))
                        }
                        K::IntLit => match self.pat_int(n) {
                            Some(v) => PatKind::Int(v),
                            None => PatKind::Error,
                        },
                        _ => {
                            self.diags.push(
                                Diagnostic::error(
                                    "E0019",
                                    "float patterns are not supported",
                                    span,
                                )
                                .with_help("compare floats with a guard: `x if x > 0.5 => ..`"),
                            );
                            let _ = neg;
                            PatKind::Error
                        }
                    },
                    None => PatKind::Error,
                }
            }
            _ => PatKind::Error,
        };
        Pat { kind, span }
    }

    fn pat_int(&mut self, n: Node<'_>) -> Option<i64> {
        let neg = n.child_token(K::Minus).is_some();
        let t = n.child_tokens().find(|t| t.kind() == K::IntLit)?;
        let text = t.text().replace('_', "");
        let v = if let Some(h) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            i64::from_str_radix(h, 16).ok()?
        } else {
            text.parse::<i64>().ok()?
        };
        Some(if neg { -v } else { v })
    }

    /// Decode the escapes of a string segment (`\n \t \r \0 \\ \" \{ \}`).
    fn unescape(&mut self, s: &str, span: Span) -> String {
        let mut out = String::with_capacity(s.len());
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('0') => out.push('\0'),
                Some(c @ ('\\' | '"' | '{' | '}')) => out.push(c),
                other => {
                    self.diags.push(
                        Diagnostic::error(
                            "E0014",
                            format!("unknown escape `\\{}`", other.unwrap_or(' ')),
                            span,
                        )
                        .with_help("escapes are \\n \\t \\r \\0 \\\\ \\\" \\{ \\}"),
                    );
                }
            }
        }
        out
    }

    fn literal(&mut self, n: Node<'_>) -> ExprKind {
        let Some(t) = n.child_tokens().next() else {
            return ExprKind::Error;
        };
        let text = t.text().replace('_', "");
        match t.kind() {
            K::StringLit => {
                let raw = t.text();
                let body = raw
                    .strip_prefix('"')
                    .map(|s| s.strip_suffix('"').unwrap_or(s))
                    .unwrap_or(raw);
                ExprKind::Str(self.unescape(body, t.span()))
            }
            K::TrueKw => ExprKind::Bool(true),
            K::FalseKw => ExprKind::Bool(false),
            // `#6B9B3A`: the `Color` with that sRGB value in linear light (a constant, so it can be an `export` default)
            K::ColorLit => {
                let h = &text[1..];
                let byte =
                    |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f64 / 255.0;
                let lin = |c: f64| {
                    if c <= 0.04045 {
                        c / 12.92
                    } else {
                        ((c + 0.055) / 1.055).powf(2.4)
                    }
                };
                let a = if h.len() == 8 { byte(6) } else { 1.0 };
                let field = |name: &str, v: f64| {
                    (
                        Ident {
                            name: name.to_string(),
                            span: t.span(),
                        },
                        Expr {
                            kind: ExprKind::Float(v),
                            span: t.span(),
                        },
                    )
                };
                ExprKind::StructLit {
                    name: Ident {
                        name: "Color".to_string(),
                        span: t.span(),
                    },
                    fields: vec![
                        field("r", lin(byte(0))),
                        field("g", lin(byte(2))),
                        field("b", lin(byte(4))),
                        field("a", a),
                    ],
                }
            }
            K::FloatLit => match text.parse::<f64>() {
                Ok(v) => ExprKind::Float(v),
                Err(_) => ExprKind::Error,
            },
            _ => {
                let parsed =
                    if let Some(h) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                        i64::from_str_radix(h, 16)
                    } else {
                        text.parse::<i64>()
                    };
                match parsed {
                    Ok(v) => ExprKind::Int(v),
                    Err(_) => {
                        self.diags.push(
                            Diagnostic::error(
                                "E0011",
                                "integer literal is out of range for `int`",
                                t.span(),
                            )
                            .with_help(
                                "`int` is a 64-bit signed integer: at most 9223372036854775807",
                            ),
                        );
                        ExprKind::Error
                    }
                }
            }
        }
    }
}

fn err_ty(n: Node<'_>) -> TypeExpr {
    TypeExpr {
        kind: TypeKind::Error,
        span: Span::new(n.span().end, n.span().end),
    }
}

fn err_expr(n: Node<'_>) -> Expr {
    Expr {
        kind: ExprKind::Error,
        span: trimmed(n),
    }
}

/// A node's span without its leading and trailing trivia (the tree puts whitespace inside the
/// node that is open when it is flushed). Linear in the size of the subtree: an earlier recursive
/// version was exponential on chains of single-child nodes (found by the fuzzer, `T??????`).
fn trimmed(n: Node<'_>) -> Span {
    n.content_span()
}

fn is_pat(k: K) -> bool {
    matches!(
        k,
        K::PatWild
            | K::PatBind
            | K::PatLit
            | K::PatRange
            | K::PatVariant
            | K::PatPath
            | K::PatStruct
            | K::PatTuple
            | K::PatOr
    )
}

fn is_type(k: K) -> bool {
    matches!(
        k,
        K::TypeRef | K::ListType | K::OptionType | K::TupleType | K::FnType
    )
}

/// The `///` comment lines in front of a node (before its first token, possibly inside its first
/// attribute), joined.
fn doc_of(n: Node<'_>) -> String {
    fn go(n: Node<'_>, lines: &mut Vec<String>) -> bool {
        for c in n.children() {
            if !c.is_token() {
                if !go(c, lines) {
                    return false;
                }
                continue;
            }
            match c.kind() {
                K::Comment => {
                    if let Some(rest) = c.text().strip_prefix("///") {
                        lines.push(
                            rest.strip_prefix(' ')
                                .unwrap_or(rest)
                                .trim_end()
                                .to_string(),
                        );
                    } else {
                        lines.clear(); // a plain comment breaks the doc block
                    }
                }
                K::Whitespace | K::Newline => {}
                _ => return false,
            }
        }
        true
    }
    let mut lines = Vec::new();
    go(n, &mut lines);
    lines.join("\n")
}

/// The `<T, U: Ord>` of a function or an `impl`.
fn generics_of(n: Node<'_>) -> Vec<TypeParam> {
    n.child_node(K::GenericParams).map_or_else(Vec::new, |g| {
        g.child_nodes()
            .filter(|c| c.kind() == K::GenericParam)
            .map(|c| {
                let mut ids = c.child_tokens().filter(|t| t.kind() == K::Ident);
                let name = ids.next().map_or_else(
                    || Ident {
                        name: "<missing>".into(),
                        span: trimmed(c),
                    },
                    |t| Ident {
                        name: t.text().to_string(),
                        span: t.span(),
                    },
                );
                TypeParam {
                    name,
                    bounds: ids
                        .map(|t| Ident {
                            name: t.text().to_string(),
                            span: t.span(),
                        })
                        .collect(),
                }
            })
            .collect()
    })
}
