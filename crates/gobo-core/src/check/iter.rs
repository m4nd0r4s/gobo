//! Lazy iterators: `xs.iter().filter(|x| x > 1).map(|x| x * 2).sum()`, `for x in query<..>().filter(..)`.
//!
//! An iterator is a **recipe**, not a value: a source (a list, a map, a set, a range, the rows of a
//! query) and a list of adapters (`map`, `filter`, `take`, ..). The checker never builds an
//! iterator object. Where the chain is *consumed* (a `for` loop, `collect`, `sum`, `any`, `find`,
//! ..) it writes **one loop** that runs every adapter on one element at a time, so nothing is
//! allocated per element, no intermediate list exists and an early exit (`find`, `take`, `any`,
//! `break`) stops the work. A chain kept in a `let` is a recipe too: its source and closures are
//! evaluated where it is bound, each use replays it. A chain used as a *value* (passed to a function,
//! returned, stored in a field) becomes the list of its items (`Iter<T>` in a type is `[T]`).
//!
//! Adapters: `map filter filter_map enumerate take skip take_while skip_while step_by inspect
//! flat_map chain zip rev`. Consumers: `collect count sum min max min_by max_by fold any all find
//! first last position for_each`.
use super::*;

/// Where the items come from.
#[derive(Clone)]
pub(super) enum Src {
    List {
        list: LocalId,
        rev: bool,
    },
    /// The entries of a map as `(key, value)` tuples, in insertion order.
    Map {
        map: LocalId,
        keys: LocalId,
        tuple: Ty,
        rev: bool,
    },
    Range {
        lo: LocalId,
        hi: LocalId,
        incl: bool,
        rev: bool,
    },
}

impl Src {
    fn reverse(&mut self) {
        match self {
            Src::List { rev, .. } | Src::Map { rev, .. } | Src::Range { rev, .. } => *rev = !*rev,
        }
    }
}

#[derive(Clone)]
pub(super) enum Kind {
    Map(LocalId),
    Filter(LocalId),
    FilterMap(LocalId),
    Enumerate(Ty),
    Take(LocalId),
    Skip(LocalId),
    TakeWhile(LocalId),
    SkipWhile(LocalId),
    StepBy(LocalId),
    Inspect(LocalId),
    FlatMap(LocalId),
    Chain(Box<Chain>),
    Zip(LocalId, Ty),
}

#[derive(Clone)]
pub(super) struct Stage {
    id: usize,
    kind: Kind,
    /// The type of the item that leaves the stage.
    out: Ty,
}

/// A source and its adapters, with the statements that evaluate their operands once.
#[derive(Clone)]
pub(super) struct Chain {
    pub pre: Vec<HStmt>,
    src: Src,
    stages: Vec<Stage>,
    pub elem: Ty,
}

impl Chain {
    /// Does the chain need a `done` flag (nested loops that an early exit has to leave)?
    fn nested(&self) -> bool {
        self.stages
            .iter()
            .any(|s| matches!(s.kind, Kind::Chain(_) | Kind::FlatMap(_)))
    }
}

const ADAPTERS: &[&str] = &[
    "map",
    "filter",
    "filter_map",
    "enumerate",
    "take",
    "skip",
    "take_while",
    "skip_while",
    "step_by",
    "inspect",
    "flat_map",
    "chain",
    "zip",
    "rev",
    "iter",
];
const CONSUMERS: &[&str] = &[
    "collect", "count", "sum", "min", "max", "min_by", "max_by", "fold", "any", "all", "find",
    "first", "last", "position", "for_each",
];

/// Is `name` a method of an iterator (an adapter or a consumer)?
pub(super) fn in_vocab(name: &str) -> bool {
    ADAPTERS.contains(&name) || CONSUMERS.contains(&name)
}

/// What the language server offers after `.` on an iterator: `(name, signature, doc)`.
pub const ITER_METHODS: &[(&str, &str, &str)] = &[
    (
        "map",
        "map(f: fn(T) -> U) -> Iter<U>",
        "Apply `f` to every item.",
    ),
    (
        "filter",
        "filter(keep: fn(T) -> bool) -> Iter<T>",
        "Keep the items for which `keep` holds.",
    ),
    (
        "filter_map",
        "filter_map(f: fn(T) -> U?) -> Iter<U>",
        "Map and drop the `none`s.",
    ),
    (
        "enumerate",
        "enumerate() -> Iter<(int, T)>",
        "Pair every item with its index.",
    ),
    ("take", "take(n: int) -> Iter<T>", "The first `n` items."),
    (
        "skip",
        "skip(n: int) -> Iter<T>",
        "All but the first `n` items.",
    ),
    (
        "take_while",
        "take_while(p: fn(T) -> bool) -> Iter<T>",
        "Items until `p` first fails.",
    ),
    (
        "skip_while",
        "skip_while(p: fn(T) -> bool) -> Iter<T>",
        "Items from the first one for which `p` fails.",
    ),
    (
        "step_by",
        "step_by(n: int) -> Iter<T>",
        "Every `n`th item, starting with the first.",
    ),
    (
        "inspect",
        "inspect(f: fn(T)) -> Iter<T>",
        "Call `f` on each item and pass it on.",
    ),
    (
        "flat_map",
        "flat_map(f: fn(T) -> [U]) -> Iter<U>",
        "Map to a list per item and join the lists.",
    ),
    (
        "chain",
        "chain(other) -> Iter<T>",
        "This iterator, then `other` (an iterator or a list).",
    ),
    (
        "zip",
        "zip(other) -> Iter<(T, U)>",
        "Pair items with those of a list or iterator (ends with the shorter).",
    ),
    (
        "rev",
        "rev() -> Iter<T>",
        "Backwards (directly after a source, `map`, `filter`, `filter_map` or `inspect`).",
    ),
    (
        "collect",
        "collect() -> [T] | Map<K, V> | Set<T>",
        "The items as a list; a `Map` or `Set` when the expected type says so.",
    ),
    ("count", "count() -> int", "How many items."),
    ("sum", "sum() -> T", "The sum (`int` or `float` items)."),
    (
        "min",
        "min() -> T?",
        "The smallest item (`int` or `float`).",
    ),
    ("max", "max() -> T?", "The largest item (`int` or `float`)."),
    (
        "min_by",
        "min_by(key: fn(T) -> K) -> T?",
        "The item with the smallest key.",
    ),
    (
        "max_by",
        "max_by(key: fn(T) -> K) -> T?",
        "The item with the largest key.",
    ),
    (
        "fold",
        "fold(init: A, f: fn(A, T) -> A) -> A",
        "Fold from the left.",
    ),
    (
        "any",
        "any(p: fn(T) -> bool) -> bool",
        "Does `p` hold for some item? Stops at the first.",
    ),
    (
        "all",
        "all(p: fn(T) -> bool) -> bool",
        "Does `p` hold for every item? Stops at the first failure.",
    ),
    (
        "find",
        "find(p: fn(T) -> bool) -> T?",
        "The first item for which `p` holds.",
    ),
    ("first", "first() -> T?", "The first item."),
    ("last", "last() -> T?", "The last item."),
    (
        "position",
        "position(p: fn(T) -> bool) -> int?",
        "The index of the first item for which `p` holds.",
    ),
    ("for_each", "for_each(f: fn(T))", "Call `f` on every item."),
];

type Sink<'a> = dyn FnMut(&mut Checker<'_>, HExpr, Option<LocalId>) -> HExpr + 'a;

struct Emit<'a, 's> {
    sink: &'a mut Sink<'s>,
    done: Option<LocalId>,
    states: HashMap<usize, LocalId>,
    span: Span,
}

impl Checker<'_> {
    // ---- small HIR builders -------------------------------------------------------------

    fn li(&self, id: LocalId, span: Span) -> HExpr {
        hx(self.locals[id as usize].ty, HKind::Local(id), span)
    }
    fn iplace(&self, id: LocalId) -> Place {
        Place {
            root: id,
            steps: vec![],
            ty: self.locals[id as usize].ty,
        }
    }
    fn set(&self, id: LocalId, v: HExpr, span: Span) -> HExpr {
        hx(Ty::Unit, HKind::Assign(self.iplace(id), Box::new(v)), span)
    }
    fn lit(v: i64, span: Span) -> HExpr {
        hx(Ty::Int, HKind::Int(v), span)
    }
    fn bin(op: BinOp, a: HExpr, b: HExpr, ty: Ty, span: Span) -> HExpr {
        hx(ty, HKind::Binary(op, Box::new(a), Box::new(b)), span)
    }
    fn not(e: HExpr, span: Span) -> HExpr {
        hx(Ty::Bool, HKind::Unary(UnOp::Not, Box::new(e)), span)
    }
    fn if_then(cond: HExpr, then: HExpr, span: Span) -> HExpr {
        hx(
            Ty::Unit,
            HKind::If(Box::new(cond), Box::new(then), None),
            span,
        )
    }
    fn blk(stmts: Vec<HStmt>, span: Span) -> HExpr {
        hx(Ty::Unit, HKind::Block(stmts, None), span)
    }
    fn bump(&self, id: LocalId, by: i64, span: Span) -> HExpr {
        let v = Self::bin(
            BinOp::Add,
            self.li(id, span),
            Self::lit(by, span),
            Ty::Int,
            span,
        );
        self.set(id, v, span)
    }
    /// A hidden immutable local holding `e` (evaluated now, into `pre`).
    fn keep(&mut self, pre: &mut Vec<HStmt>, name: &str, e: HExpr) -> LocalId {
        let id = self.hidden(name, e.ty, false);
        pre.push(HStmt::Let(id, e));
        id
    }
    fn fn_ret(&self, f: LocalId) -> Ty {
        match self.locals[f as usize].ty {
            Ty::Fn(i) => self.tab.fn_sig(i).map_or(Ty::Error, |s| s.ret),
            _ => Ty::Error,
        }
    }
    fn call_fn(&self, f: LocalId, args: Vec<HExpr>, span: Span) -> HExpr {
        hx(
            self.fn_ret(f),
            HKind::CallClosure(Box::new(self.li(f, span)), args),
            span,
        )
    }
    /// Leave the loop (and tell the outer loops of a nested chain to stop).
    fn leave(&self, done: Option<LocalId>, span: Span) -> HExpr {
        let brk = hx(Ty::Never, HKind::Break, span);
        match done {
            Some(d) => hx(
                Ty::Never,
                HKind::Block(
                    vec![HStmt::Expr(self.set(
                        d,
                        hx(Ty::Bool, HKind::Bool(true), span),
                        span,
                    ))],
                    Some(Box::new(brk)),
                ),
                span,
            ),
            None => brk,
        }
    }

    fn iter_err(&mut self, code: &'static str, msg: impl Into<String>, span: Span, help: &str) {
        let d = Diagnostic::error(code, msg, span);
        self.err(if help.is_empty() {
            d
        } else {
            d.with_help(help)
        });
    }

    fn trace_iter(&mut self, e: &ast::Expr, elem: Ty) {
        if self.tracing {
            let t = self.tab.iter(elem);
            if let Some(tr) = &mut self.trace {
                tr.exprs.push((e.span, t));
            }
        }
    }

    // ---- building chains ----------------------------------------------------------------

    /// The chain an expression is, if it is one: `xs.iter()`, an adapter applied to a chain, a
    /// range, or a local that holds a chain. Nothing is evaluated (and nothing reported) when it
    /// is not.
    pub(super) fn chain_of(&mut self, e: &ast::Expr) -> Option<Chain> {
        match &e.kind {
            ExprKind::Path(name) => {
                let id = self.scope.iter().rev().find(|(n, _)| n == name)?.1;
                let c = self.chains.get(&id)?.clone();
                self.trace_iter(e, c.elem);
                Some(c)
            }
            ExprKind::Range(lo, hi, incl) => {
                let lo_h = self.expr(lo, Some(Ty::Int));
                let lo_h = self.coerce(lo_h, Ty::Int, "range start");
                let hi_h = self.expr(hi, Some(Ty::Int));
                let hi_h = self.coerce(hi_h, Ty::Int, "range end");
                let mut pre = Vec::new();
                let lo = self.keep(&mut pre, "$lo", lo_h);
                let hi = self.keep(&mut pre, "$hi", hi_h);
                self.trace_iter(e, Ty::Int);
                Some(Chain {
                    pre,
                    src: Src::Range {
                        lo,
                        hi,
                        incl: *incl,
                        rev: false,
                    },
                    stages: vec![],
                    elem: Ty::Int,
                })
            }
            ExprKind::Call { callee, args } => {
                let ExprKind::Field(base, m) = &callee.kind else {
                    return None;
                };
                let name = m.name.as_str();
                if !ADAPTERS.contains(&name) {
                    return None;
                }
                let mut c = if name == "iter" && args.is_empty() {
                    match self.chain_of(base) {
                        Some(c) => c,
                        None => self.source(base, m),
                    }
                } else {
                    self.chain_of(base)?
                };
                if name != "iter" {
                    self.adapter(&mut c, m, args, e.span);
                }
                self.trace_iter(e, c.elem);
                Some(c)
            }
            _ => None,
        }
    }

    /// `x.iter()` on a collection.
    fn source(&mut self, base: &ast::Expr, m: &ast::Ident) -> Chain {
        let b = self.expr(base, None);
        let mut pre = Vec::new();
        let (src, elem) = match b.ty {
            Ty::Error => return self.dead_chain(),
            Ty::List(k) => {
                let el = self.tab.elem(k);
                let list = self.keep(&mut pre, "$list", b);
                (Src::List { list, rev: false }, el)
            }
            Ty::Set(i) => {
                let el = self.tab.set_elem(i);
                let lt = self.tab.list(el);
                let keys = hx(lt, HKind::MapKeys(Box::new(b)), base.span);
                let list = self.keep(&mut pre, "$list", keys);
                (Src::List { list, rev: false }, el)
            }
            Ty::Map(i) => {
                let (k, v) = self.tab.map_kv(i);
                let tuple = self.intern_tuple(vec![k, v]);
                let lt = self.tab.list(k);
                let map = self.keep(&mut pre, "$map", b);
                let keys_e = hx(
                    lt,
                    HKind::MapKeys(Box::new(self.li(map, base.span))),
                    base.span,
                );
                let keys = self.keep(&mut pre, "$keys", keys_e);
                (
                    Src::Map {
                        map,
                        keys,
                        tuple,
                        rev: false,
                    },
                    tuple,
                )
            }
            Ty::Str => {
                // the characters, as one-character strings
                let call = ast::Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(ast::Expr {
                            kind: ExprKind::Field(
                                Box::new(base.clone()),
                                ast::Ident {
                                    name: "chars".into(),
                                    span: m.span,
                                },
                            ),
                            span: base.span,
                        }),
                        args: vec![],
                    },
                    span: base.span,
                };
                let l = self.expr(&call, None);
                let lt = l.ty;
                let list = self.keep(&mut pre, "$list", l);
                let el = self.tab_elem_of(lt);
                (Src::List { list, rev: false }, el)
            }
            other => {
                let n = self.ty_name(other);
                self.iter_err(
                    "E0114",
                    format!("no method `iter` on type `{n}`"),
                    m.span,
                    "`iter()` is for lists, maps, sets, strings and ranges",
                );
                return self.dead_chain();
            }
        };
        Chain {
            pre,
            src,
            stages: vec![],
            elem,
        }
    }

    /// The chain after an error: its item type is `Error`.
    fn dead_chain(&mut self) -> Chain {
        let l = self.hidden("$list", Ty::Error, false);
        Chain {
            pre: vec![],
            src: Src::List {
                list: l,
                rev: false,
            },
            stages: vec![],
            elem: Ty::Error,
        }
    }

    fn next_stage(&mut self) -> usize {
        self.n_stage += 1;
        self.n_stage
    }

    /// A closure operand: its parameters are `params`; `ret` is the result it must have (`None`:
    /// whatever the body gives).
    fn closure_arg(
        &mut self,
        c: &mut Chain,
        arg: &ast::Arg,
        params: Vec<Ty>,
        ret: Option<Ty>,
        what: &str,
    ) -> Option<LocalId> {
        let want = self.tab.fn_ty(params.clone(), ret.unwrap_or(Ty::Error));
        let h = self.expr(&arg.expr, Some(want));
        if h.ty == Ty::Error {
            return None;
        }
        let Ty::Fn(i) = h.ty else {
            let n = self.ty_name(h.ty);
            self.iter_err(
                "E0192",
                format!("{what} takes a closure, found `{n}`"),
                arg.expr.span,
                "write a closure: `|x| ..`",
            );
            return None;
        };
        let sig = self.tab.fn_sig(i).cloned()?;
        if sig.params != params {
            let (a, b) = (self.ty_name(h.ty), self.ty_name(want));
            self.iter_err(
                "E0100",
                format!("{what} takes `{b}`, found `{a}`"),
                arg.expr.span,
                "",
            );
            return None;
        }
        if let Some(r) = ret
            && sig.ret != r
        {
            let (a, b) = (self.ty_name(sig.ret), self.ty_name(r));
            self.iter_err(
                "E0100",
                format!("{what} must give `{b}`, its closure gives `{a}`"),
                arg.expr.span,
                "",
            );
            return None;
        }
        Some(self.keep(&mut c.pre, "$f", h))
    }

    fn int_arg(&mut self, c: &mut Chain, arg: &ast::Arg, what: &str) -> Option<LocalId> {
        let h = self.expr(&arg.expr, Some(Ty::Int));
        let h = self.coerce(h, Ty::Int, what);
        if h.ty == Ty::Error {
            return None;
        }
        Some(self.keep(&mut c.pre, "$n", h))
    }

    /// The items of `arg` as a list local: a list, or a chain made into one.
    fn list_arg(&mut self, c: &mut Chain, arg: &ast::Arg, what: &str) -> Option<(LocalId, Ty)> {
        let h = match self.chain_of(&arg.expr) {
            Some(oc) => {
                let sp = arg.expr.span;
                self.collect_list(oc, sp)
            }
            None => self.expr(&arg.expr, None),
        };
        match h.ty {
            Ty::List(k) => {
                let el = self.tab.elem(k);
                Some((self.keep(&mut c.pre, "$other", h), el))
            }
            Ty::Error => None,
            other => {
                let n = self.ty_name(other);
                self.iter_err(
                    "E0153",
                    format!("{what} takes a list or an iterator, found `{n}`"),
                    arg.expr.span,
                    "",
                );
                None
            }
        }
    }

    fn adapter(&mut self, c: &mut Chain, m: &ast::Ident, args: &[ast::Arg], span: Span) {
        let name = m.name.as_str();
        let want_args = match name {
            "enumerate" | "rev" => 0,
            _ => 1,
        };
        if args.len() != want_args {
            self.arity_error(name, want_args, args.len(), span, None);
            c.elem = Ty::Error;
            return;
        }
        let inp = c.elem;
        if inp == Ty::Error {
            for a in args {
                self.expr(&a.expr, None);
            }
            return;
        }
        let id = self.next_stage();
        let built = self.stage_of(c, name, m, args, inp);
        match built {
            Some(Some((kind, out))) => {
                c.stages.push(Stage { id, kind, out });
                c.elem = out;
            }
            Some(None) => {} // `rev`: the source changed
            None => c.elem = Ty::Error,
        }
    }

    /// The stage an adapter makes, and the type of its items.
    #[allow(clippy::type_complexity)]
    fn stage_of(
        &mut self,
        c: &mut Chain,
        name: &str,
        m: &ast::Ident,
        args: &[ast::Arg],
        inp: Ty,
    ) -> Option<Option<(Kind, Ty)>> {
        Some(Some(match name {
            "map" => {
                let f = self.closure_arg(c, &args[0], vec![inp], None, "`map`")?;
                let r = self.fn_ret(f);
                if matches!(r, Ty::Unit | Ty::Never) {
                    self.iter_err(
                        "E0128",
                        "the closure of `map` gives no value",
                        args[0].expr.span,
                        "use `inspect` or `for_each` to run code for each item",
                    );
                    return None;
                }
                (Kind::Map(f), r)
            }
            "filter" | "take_while" | "skip_while" => {
                let f =
                    self.closure_arg(c, &args[0], vec![inp], Some(Ty::Bool), &format!("`{name}`"))?;
                let k = match name {
                    "filter" => Kind::Filter(f),
                    "take_while" => Kind::TakeWhile(f),
                    _ => Kind::SkipWhile(f),
                };
                (k, inp)
            }
            "inspect" => {
                let f = self.closure_arg(c, &args[0], vec![inp], None, "`inspect`")?;
                (Kind::Inspect(f), inp)
            }
            "filter_map" => {
                let f = self.closure_arg(c, &args[0], vec![inp], None, "`filter_map`")?;
                match self.fn_ret(f) {
                    Ty::Opt(k) => (Kind::FilterMap(f), self.tab.inner(k)),
                    other => {
                        let n = self.ty_name(other);
                        self.iter_err(
                            "E0100",
                            format!(
                                "the closure of `filter_map` must give an option, it gives `{n}`"
                            ),
                            args[0].expr.span,
                            "return `Some(value)` or `none`",
                        );
                        return None;
                    }
                }
            }
            "flat_map" => {
                let f = self.closure_arg(c, &args[0], vec![inp], None, "`flat_map`")?;
                match self.fn_ret(f) {
                    Ty::List(k) => (Kind::FlatMap(f), self.tab.elem(k)),
                    other => {
                        let n = self.ty_name(other);
                        self.iter_err(
                            "E0100",
                            format!(
                                "the closure of `flat_map` must give a list or an iterator, it gives `{n}`"
                            ),
                            args[0].expr.span,
                            "",
                        );
                        return None;
                    }
                }
            }
            "enumerate" => {
                let t = self.intern_tuple(vec![Ty::Int, inp]);
                (Kind::Enumerate(t), t)
            }
            "take" | "skip" | "step_by" => {
                let n = self.int_arg(c, &args[0], &format!("argument of `{name}`"))?;
                let k = match name {
                    "take" => Kind::Take(n),
                    "skip" => Kind::Skip(n),
                    _ => Kind::StepBy(n),
                };
                (k, inp)
            }
            "zip" => {
                let (l, oe) = self.list_arg(c, &args[0], "`zip`")?;
                let t = self.intern_tuple(vec![inp, oe]);
                (Kind::Zip(l, t), t)
            }
            "chain" => {
                let other = match self.chain_of(&args[0].expr) {
                    Some(o) => o,
                    None => {
                        let h = self.expr(&args[0].expr, None);
                        let Ty::List(k) = h.ty else {
                            if h.ty != Ty::Error {
                                let n = self.ty_name(h.ty);
                                self.iter_err(
                                    "E0153",
                                    format!("`chain` takes a list or an iterator, found `{n}`"),
                                    args[0].expr.span,
                                    "",
                                );
                            }
                            return None;
                        };
                        let el = self.tab.elem(k);
                        let mut pre = Vec::new();
                        let list = self.keep(&mut pre, "$list", h);
                        Chain {
                            pre,
                            src: Src::List { list, rev: false },
                            stages: vec![],
                            elem: el,
                        }
                    }
                };
                if other.elem != inp {
                    let (a, b) = (self.ty_name(inp), self.ty_name(other.elem));
                    self.iter_err(
                        "E0100",
                        format!("`chain` joins items of the same type: `{a}` and `{b}`"),
                        args[0].expr.span,
                        "",
                    );
                    return None;
                }
                let mut other = other;
                c.pre.append(&mut other.pre);
                (Kind::Chain(Box::new(other)), inp)
            }
            "rev" => {
                let stateless = c.stages.iter().all(|s| {
                    matches!(
                        s.kind,
                        Kind::Map(_) | Kind::Filter(_) | Kind::FilterMap(_) | Kind::Inspect(_)
                    )
                });
                if !stateless {
                    self.iter_err(
                        "E0275",
                        "`rev` must come right after the source (or after `map`, `filter`, `filter_map`, `inspect`)",
                        m.span,
                        "reverse first, then `enumerate`, `take`, `skip`: `xs.iter().rev().take(3)`",
                    );
                    return None;
                }
                c.src.reverse();
                return Some(None);
            }
            _ => return None,
        }))
    }

    // ---- consuming chains ---------------------------------------------------------------

    /// `chain.m(args)` for a consumer `m`, or an adapter at the end of an expression (the chain
    /// used as a value: its list); `None` if `base` is no chain.
    pub(super) fn iter_method(
        &mut self,
        base: &ast::Expr,
        m: &ast::Ident,
        args: &[ast::Arg],
        expect: Option<Ty>,
        span: Span,
    ) -> Option<HExpr> {
        let name = m.name.as_str();
        if ADAPTERS.contains(&name) {
            let whole = ast::Expr {
                kind: ExprKind::Call {
                    callee: Box::new(ast::Expr {
                        kind: ExprKind::Field(Box::new(base.clone()), m.clone()),
                        span,
                    }),
                    args: args.to_vec(),
                },
                span,
            };
            let c = self.chain_of(&whole)?;
            return Some(self.collect_list(c, span));
        }
        if !CONSUMERS.contains(&name) {
            return None;
        }
        let mut c = self.chain_of(base)?;
        if c.elem == Ty::Error {
            for a in args {
                self.expr(&a.expr, None);
            }
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        let want = match name {
            "fold" => 2,
            "collect" | "count" | "sum" | "min" | "max" | "first" | "last" => 0,
            _ => 1,
        };
        if args.len() != want {
            self.arity_error(name, want, args.len(), span, None);
            return Some(hx(Ty::Error, HKind::Error, span));
        }
        let elem = c.elem;
        let h = match name {
            "collect" => self.collect_to(c, expect, span),
            "count" => {
                let n = self.hidden("$count", Ty::Int, true);
                let pre = vec![HStmt::Let(n, Self::lit(0, span))];
                self.terminal(
                    c,
                    pre,
                    span,
                    Ty::Int,
                    move |this, _x, _d| this.bump(n, 1, span),
                    move |this| this.li(n, span),
                )
            }
            "sum" => {
                let (zero, ty) = match elem {
                    Ty::Int => (Self::lit(0, span), Ty::Int),
                    Ty::Float => (hx(Ty::Float, HKind::Float(0.0), span), Ty::Float),
                    other => {
                        let n = self.ty_name(other);
                        self.iter_err(
                            "E0100",
                            format!("`sum` needs `int` or `float` items, found `{n}`"),
                            m.span,
                            "map the items to numbers first: `.map(|x| x.hp).sum()`",
                        );
                        return Some(hx(Ty::Error, HKind::Error, span));
                    }
                };
                let s = self.hidden("$sum", ty, true);
                let pre = vec![HStmt::Let(s, zero)];
                self.terminal(
                    c,
                    pre,
                    span,
                    ty,
                    move |this, x, _d| {
                        let v = Self::bin(BinOp::Add, this.li(s, span), x, ty, span);
                        this.set(s, v, span)
                    },
                    move |this| this.li(s, span),
                )
            }
            "min" | "max" => {
                if !elem.is_numeric() {
                    let n = self.ty_name(elem);
                    self.iter_err(
                        "E0100",
                        format!("`{name}` needs `int` or `float` items, found `{n}`"),
                        m.span,
                        "use `min_by(|x| key)` to compare by a number",
                    );
                    return Some(hx(Ty::Error, HKind::Error, span));
                }
                self.extreme(c, None, name == "min", span)
            }
            "min_by" | "max_by" => {
                let key =
                    self.closure_arg(&mut c, &args[0], vec![elem], None, &format!("`{name}`"))?;
                let kt = self.fn_ret(key);
                if !kt.is_numeric() {
                    let n = self.ty_name(kt);
                    self.iter_err(
                        "E0100",
                        format!("the key of `{name}` must be `int` or `float`, it is `{n}`"),
                        args[0].expr.span,
                        "",
                    );
                    return Some(hx(Ty::Error, HKind::Error, span));
                }
                self.extreme(c, Some(key), name == "min_by", span)
            }
            "fold" => {
                let init = self.expr(&args[0].expr, None);
                if init.ty == Ty::Error {
                    return Some(hx(Ty::Error, HKind::Error, span));
                }
                let at = init.ty;
                let f = self.closure_arg(&mut c, &args[1], vec![at, elem], Some(at), "`fold`")?;
                let acc = self.hidden("$acc", at, true);
                let pre = vec![HStmt::Let(acc, init)];
                self.terminal(
                    c,
                    pre,
                    span,
                    at,
                    move |this, x, _d| {
                        let call = this.call_fn(f, vec![this.li(acc, span), x], span);
                        this.set(acc, call, span)
                    },
                    move |this| this.li(acc, span),
                )
            }
            "any" | "all" => {
                let p = self.closure_arg(
                    &mut c,
                    &args[0],
                    vec![elem],
                    Some(Ty::Bool),
                    &format!("`{name}`"),
                )?;
                let any = name == "any";
                let r = self.hidden("$res", Ty::Bool, true);
                let pre = vec![HStmt::Let(r, hx(Ty::Bool, HKind::Bool(!any), span))];
                self.terminal(
                    c,
                    pre,
                    span,
                    Ty::Bool,
                    move |this, x, d| {
                        let call = this.call_fn(p, vec![x], span);
                        let cond = if any { call } else { Self::not(call, span) };
                        let then = hx(
                            Ty::Never,
                            HKind::Block(
                                vec![HStmt::Expr(this.set(
                                    r,
                                    hx(Ty::Bool, HKind::Bool(any), span),
                                    span,
                                ))],
                                Some(Box::new(this.leave(d, span))),
                            ),
                            span,
                        );
                        Self::if_then(cond, then, span)
                    },
                    move |this| this.li(r, span),
                )
            }
            "find" | "first" | "position" => {
                let p = if name == "first" {
                    None
                } else {
                    Some(self.closure_arg(
                        &mut c,
                        &args[0],
                        vec![elem],
                        Some(Ty::Bool),
                        &format!("`{name}`"),
                    )?)
                };
                let (rty, cnt) = if name == "position" {
                    (
                        self.tab.opt(Ty::Int),
                        Some(self.hidden("$ix", Ty::Int, true)),
                    )
                } else {
                    (self.tab.opt(elem), None)
                };
                let r = self.hidden("$res", rty, true);
                let mut pre = vec![HStmt::Let(r, hx(rty, HKind::None, span))];
                if let Some(k) = cnt {
                    pre.push(HStmt::Let(k, Self::lit(0, span)));
                }
                self.terminal(
                    c,
                    pre,
                    span,
                    rty,
                    move |this, x, d| {
                        let found = match cnt {
                            Some(k) => hx(rty, HKind::Some(Box::new(this.li(k, span))), span),
                            None => hx(rty, HKind::Some(Box::new(x.clone())), span),
                        };
                        let hit = hx(
                            Ty::Never,
                            HKind::Block(
                                vec![HStmt::Expr(this.set(r, found, span))],
                                Some(Box::new(this.leave(d, span))),
                            ),
                            span,
                        );
                        let test = match p {
                            Some(p) => Self::if_then(this.call_fn(p, vec![x], span), hit, span),
                            None => hit,
                        };
                        let mut ss = vec![HStmt::Expr(test)];
                        if let Some(k) = cnt {
                            ss.push(HStmt::Expr(this.bump(k, 1, span)));
                        }
                        Self::blk(ss, span)
                    },
                    move |this| this.li(r, span),
                )
            }
            "last" => {
                let rty = self.tab.opt(elem);
                let r = self.hidden("$res", rty, true);
                let pre = vec![HStmt::Let(r, hx(rty, HKind::None, span))];
                self.terminal(
                    c,
                    pre,
                    span,
                    rty,
                    move |this, x, _d| this.set(r, hx(rty, HKind::Some(Box::new(x)), span), span),
                    move |this| this.li(r, span),
                )
            }
            "for_each" => {
                let f = self.closure_arg(&mut c, &args[0], vec![elem], None, "`for_each`")?;
                self.terminal(
                    c,
                    vec![],
                    span,
                    Ty::Unit,
                    move |this, x, _d| this.call_fn(f, vec![x], span),
                    move |_this| hx(Ty::Unit, HKind::Unit, span),
                )
            }
            _ => return None,
        };
        Some(h)
    }

    /// `min`/`max` (and the `_by` forms): the item with the smallest or largest key.
    fn extreme(&mut self, c: Chain, key: Option<LocalId>, min: bool, span: Span) -> HExpr {
        let elem = c.elem;
        let kt = key.map_or(elem, |k| self.fn_ret(k));
        let (ot, okt) = (self.tab.opt(elem), self.tab.opt(kt));
        let best = self.hidden("$best", ot, true);
        let bestk = self.hidden("$bestk", okt, true);
        let pre = vec![
            HStmt::Let(best, hx(ot, HKind::None, span)),
            HStmt::Let(bestk, hx(okt, HKind::None, span)),
        ];
        self.terminal(
            c,
            pre,
            span,
            ot,
            move |this, x, _d| {
                let k = this.hidden("$k", kt, false);
                let bk = this.hidden("$bk", kt, false);
                let kval = match key {
                    Some(f) => this.call_fn(f, vec![x.clone()], span),
                    None => x.clone(),
                };
                let take = Self::blk(
                    vec![
                        HStmt::Expr(this.set(
                            bestk,
                            hx(okt, HKind::Some(Box::new(this.li(k, span))), span),
                            span,
                        )),
                        HStmt::Expr(this.set(best, hx(ot, HKind::Some(Box::new(x)), span), span)),
                    ],
                    span,
                );
                let better = Self::bin(
                    if min { BinOp::Lt } else { BinOp::Gt },
                    this.li(k, span),
                    this.li(bk, span),
                    Ty::Bool,
                    span,
                );
                let body = hx(
                    Ty::Unit,
                    HKind::IfLet {
                        local: bk,
                        scrut: Box::new(this.li(bestk, span)),
                        then: Box::new(Self::if_then(better, take.clone(), span)),
                        els: Some(Box::new(take)),
                    },
                    span,
                );
                Self::blk(vec![HStmt::Let(k, kval), HStmt::Expr(body)], span)
            },
            move |this| this.li(best, span),
        )
    }

    /// `collect()`: a list, or a map or set when `expect` says so.
    fn collect_to(&mut self, c: Chain, expect: Option<Ty>, span: Span) -> HExpr {
        let elem = c.elem;
        match expect {
            Some(Ty::Map(i)) => {
                let (k, v) = self.tab.map_kv(i);
                let want = self.intern_tuple(vec![k, v]);
                if elem != want {
                    let (a, b) = (self.ty_name(elem), self.ty_name(want));
                    self.iter_err(
                        "E0100",
                        format!(
                            "a `Map` is collected from `(key, value)` pairs: found `{a}`, expected `{b}`"
                        ),
                        span,
                        "",
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                let mt = Ty::Map(i);
                let out = self.hidden("$out", mt, true);
                let pre = vec![HStmt::Let(out, hx(mt, HKind::MapLit(vec![]), span))];
                self.terminal(
                    c,
                    pre,
                    span,
                    mt,
                    move |this, x, _d| {
                        let key = this.field_of(x.clone(), 0, span);
                        let val = this.field_of(x, 1, span);
                        hx(
                            Ty::Unit,
                            HKind::MapInsert(this.iplace(out), Box::new(key), Some(Box::new(val))),
                            span,
                        )
                    },
                    move |this| this.li(out, span),
                )
            }
            Some(Ty::Set(i)) => {
                let et = self.tab.set_elem(i);
                if elem != et {
                    let (a, b) = (self.ty_name(elem), self.ty_name(et));
                    self.iter_err(
                        "E0100",
                        format!("a `Set<{b}>` is collected from `{b}` items, found `{a}`"),
                        span,
                        "",
                    );
                    return hx(Ty::Error, HKind::Error, span);
                }
                let st = Ty::Set(i);
                let out = self.hidden("$out", st, true);
                let pre = vec![HStmt::Let(out, hx(st, HKind::SetNew, span))];
                self.terminal(
                    c,
                    pre,
                    span,
                    st,
                    move |this, x, _d| {
                        hx(
                            Ty::Unit,
                            HKind::MapInsert(this.iplace(out), Box::new(x), None),
                            span,
                        )
                    },
                    move |this| this.li(out, span),
                )
            }
            _ => self.collect_list(c, span),
        }
    }

    fn field_of(&mut self, base: HExpr, idx: u16, span: Span) -> HExpr {
        let name = ast::Ident {
            name: idx.to_string(),
            span,
        };
        self.field(base, &name, span)
    }

    /// The items as a list.
    pub(super) fn collect_list(&mut self, c: Chain, span: Span) -> HExpr {
        let elem = c.elem;
        if elem == Ty::Error {
            return hx(Ty::Error, HKind::Error, span);
        }
        let lt = self.tab.list(elem);
        let out = self.hidden("$out", lt, true);
        let pre = vec![HStmt::Let(out, hx(lt, HKind::List(vec![]), span))];
        self.terminal(
            c,
            pre,
            span,
            lt,
            move |this, x, _d| {
                hx(
                    Ty::Unit,
                    HKind::ListPush(this.iplace(out), Box::new(x)),
                    span,
                )
            },
            move |this| this.li(out, span),
        )
    }

    /// `{ pre; loops running sink; result }`
    fn terminal(
        &mut self,
        c: Chain,
        pre: Vec<HStmt>,
        span: Span,
        ty: Ty,
        mut sink: impl FnMut(&mut Checker<'_>, HExpr, Option<LocalId>) -> HExpr,
        result: impl FnOnce(&mut Self) -> HExpr,
    ) -> HExpr {
        // the operands of the chain are evaluated before the accumulators are set up
        let mut c = c;
        let mut stmts = std::mem::take(&mut c.pre);
        stmts.extend(pre);
        let loops = self.emit_chain(c, &mut sink, span);
        stmts.push(HStmt::Expr(loops));
        let tail = result(self);
        hx(ty, HKind::Block(stmts, Some(Box::new(tail))), span)
    }

    /// The statements of the loops of a chain; `sink` makes the code that handles one item.
    pub(super) fn emit_chain(&mut self, mut c: Chain, sink: &mut Sink<'_>, span: Span) -> HExpr {
        let mut stmts = std::mem::take(&mut c.pre);
        let nested = c.nested();
        let done = if nested {
            let d = self.hidden("$done", Ty::Bool, true);
            stmts.push(HStmt::Let(d, hx(Ty::Bool, HKind::Bool(false), span)));
            Some(d)
        } else {
            None
        };
        let pieces = self.pieces(&c);
        // the state of the stages (counters, flags), shared by the pieces that contain a stage
        let mut states: HashMap<usize, LocalId> = HashMap::new();
        for (_, stages) in &pieces {
            for s in stages {
                if states.contains_key(&s.id) {
                    continue;
                }
                let init = match s.kind {
                    Kind::Take(_)
                    | Kind::Skip(_)
                    | Kind::StepBy(_)
                    | Kind::Enumerate(_)
                    | Kind::Zip(..) => Some((Ty::Int, Self::lit(0, span))),
                    Kind::SkipWhile(_) => Some((Ty::Bool, hx(Ty::Bool, HKind::Bool(true), span))),
                    _ => None,
                };
                if let Some((t, v)) = init {
                    let l = self.hidden("$st", t, true);
                    stmts.push(HStmt::Let(l, v));
                    states.insert(s.id, l);
                }
            }
        }
        let mut em = Emit {
            sink,
            done,
            states,
            span,
        };
        for (src, stages) in &pieces {
            let l = self.emit_piece(src, stages, &mut em);
            stmts.push(HStmt::Expr(l));
        }
        Self::blk(stmts, span)
    }

    /// The loops of a chain: one per source (a `chain` stage starts a new one, and the stages that
    /// follow it run in all the loops before it).
    fn pieces(&self, c: &Chain) -> Vec<(Src, Vec<Stage>)> {
        let mut out: Vec<(Src, Vec<Stage>)> = vec![(c.src.clone(), vec![])];
        for s in &c.stages {
            match &s.kind {
                Kind::Chain(other) => out.extend(self.pieces(other)),
                _ => {
                    for p in out.iter_mut() {
                        p.1.push(s.clone());
                    }
                }
            }
        }
        out
    }

    fn emit_piece(&mut self, src: &Src, stages: &[Stage], em: &mut Emit<'_, '_>) -> HExpr {
        let span = em.span;
        let i = self.hidden("$i", Ty::Int, true);
        let mut pre: Vec<HStmt> = Vec::new();
        let (cond, step, item): (HExpr, HExpr, HExpr);
        match src {
            Src::List { list, rev }
            | Src::Map {
                keys: list, rev, ..
            } => {
                let lt = self.locals[*list as usize].ty;
                let len = hx(
                    Ty::Int,
                    HKind::ListLen(Box::new(self.li(*list, span))),
                    span,
                );
                let n = self.hidden("$n", Ty::Int, false);
                pre.push(HStmt::Let(n, len));
                let el = self.tab_elem_of(lt);
                item = hx(
                    el,
                    HKind::Index(Box::new(self.li(*list, span)), Box::new(self.li(i, span))),
                    span,
                );
                if *rev {
                    let start = Self::bin(
                        BinOp::Sub,
                        self.li(n, span),
                        Self::lit(1, span),
                        Ty::Int,
                        span,
                    );
                    pre.push(HStmt::Let(i, start));
                    cond = Self::bin(
                        BinOp::Ge,
                        self.li(i, span),
                        Self::lit(0, span),
                        Ty::Bool,
                        span,
                    );
                    step = self.bump(i, -1, span);
                } else {
                    pre.push(HStmt::Let(i, Self::lit(0, span)));
                    cond = Self::bin(
                        BinOp::Lt,
                        self.li(i, span),
                        self.li(n, span),
                        Ty::Bool,
                        span,
                    );
                    step = self.bump(i, 1, span);
                }
            }
            Src::Range { lo, hi, incl, rev } => {
                if *rev {
                    let top = if *incl {
                        self.li(*hi, span)
                    } else {
                        Self::bin(
                            BinOp::Sub,
                            self.li(*hi, span),
                            Self::lit(1, span),
                            Ty::Int,
                            span,
                        )
                    };
                    pre.push(HStmt::Let(i, top));
                    cond = Self::bin(
                        BinOp::Ge,
                        self.li(i, span),
                        self.li(*lo, span),
                        Ty::Bool,
                        span,
                    );
                    step = self.bump(i, -1, span);
                } else {
                    pre.push(HStmt::Let(i, self.li(*lo, span)));
                    cond = Self::bin(
                        if *incl { BinOp::Le } else { BinOp::Lt },
                        self.li(i, span),
                        self.li(*hi, span),
                        Ty::Bool,
                        span,
                    );
                    step = self.bump(i, 1, span);
                }
                item = self.li(i, span);
            }
        }
        // `take(n)` stops the loop before the next item is read
        let mut cond = cond;
        for s in stages {
            if let Kind::Take(n) = s.kind {
                let t = em.states[&s.id];
                let c2 = Self::bin(
                    BinOp::Lt,
                    self.li(t, span),
                    self.li(n, span),
                    Ty::Bool,
                    span,
                );
                cond = Self::bin(BinOp::And, cond, c2, Ty::Bool, span);
            }
        }
        if let Some(d) = em.done {
            let nd = Self::not(self.li(d, span), span);
            cond = Self::bin(BinOp::And, cond, nd, Ty::Bool, span);
        }
        // body: let x = item; stages; sink
        let x0 = self.hidden("$x", item.ty, false);
        let mut body = vec![HStmt::Let(x0, item)];
        let first = if let Src::Map { map, tuple, .. } = src {
            // the item of a map is `(key, map[key])`
            let Ty::Struct(sid) = *tuple else {
                return hx(Ty::Error, HKind::Error, span);
            };
            let (kt, vt) = {
                let f = &self.structs[sid as usize].fields;
                (f[0].ty, f[1].ty)
            };
            let get = hx(
                self.tab.opt(vt),
                HKind::MapGet(
                    Box::new(self.li(*map, span)),
                    Box::new(hx(kt, HKind::Local(x0), span)),
                ),
                span,
            );
            let pair = hx(
                *tuple,
                HKind::StructLit(
                    sid,
                    vec![
                        (0, hx(kt, HKind::Local(x0), span)),
                        (1, hx(vt, HKind::Unwrap(Box::new(get)), span)),
                    ],
                ),
                span,
            );
            let t = self.hidden("$x", *tuple, false);
            body.push(HStmt::Let(t, pair));
            self.li(t, span)
        } else {
            self.li(x0, span)
        };
        let rest = self.stage_code(stages, first, em);
        body.extend(rest);
        pre.push(HStmt::Expr(hx(
            Ty::Unit,
            HKind::While(
                Box::new(cond),
                Box::new(Self::blk(body, span)),
                Some(Box::new(step)),
            ),
            span,
        )));
        Self::blk(pre, span)
    }

    /// The code that runs the rest of the stages on the item `x` and finally the sink.
    fn stage_code(&mut self, stages: &[Stage], x: HExpr, em: &mut Emit<'_, '_>) -> Vec<HStmt> {
        let span = em.span;
        let Some((s, rest)) = stages.split_first() else {
            let done = em.done;
            let h = (em.sink)(self, x, done);
            return vec![HStmt::Expr(h)];
        };
        let cont = hx(Ty::Never, HKind::Continue, span);
        match &s.kind {
            Kind::Map(f) => {
                let call = self.call_fn(*f, vec![x], span);
                let y = self.hidden("$x", s.out, false);
                let mut v = vec![HStmt::Let(y, call)];
                let nx = self.li(y, span);
                v.extend(self.stage_code(rest, nx, em));
                v
            }
            Kind::Filter(f) => {
                let call = self.call_fn(*f, vec![x.clone()], span);
                let mut v = vec![HStmt::Expr(Self::if_then(
                    Self::not(call, span),
                    cont,
                    span,
                ))];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::Inspect(f) => {
                let call = self.call_fn(*f, vec![x.clone()], span);
                let mut v = vec![HStmt::Expr(call)];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::FilterMap(f) => {
                let call = self.call_fn(*f, vec![x], span);
                let y = self.hidden("$x", s.out, false);
                let nx = self.li(y, span);
                let inner = self.stage_code(rest, nx, em);
                vec![HStmt::Expr(hx(
                    Ty::Unit,
                    HKind::IfLet {
                        local: y,
                        scrut: Box::new(call),
                        then: Box::new(Self::blk(inner, span)),
                        els: Some(Box::new(cont)),
                    },
                    span,
                ))]
            }
            Kind::Enumerate(t) => {
                let cnt = em.states[&s.id];
                let Ty::Struct(sid) = *t else {
                    return vec![];
                };
                let pair = hx(
                    *t,
                    HKind::StructLit(sid, vec![(0, self.li(cnt, span)), (1, x)]),
                    span,
                );
                let y = self.hidden("$x", *t, false);
                let mut v = vec![HStmt::Let(y, pair), HStmt::Expr(self.bump(cnt, 1, span))];
                let nx = self.li(y, span);
                v.extend(self.stage_code(rest, nx, em));
                v
            }
            Kind::Take(_) => {
                // the loop condition stops before the item after the last one is read
                let cnt = em.states[&s.id];
                let mut v = vec![HStmt::Expr(self.bump(cnt, 1, span))];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::Skip(n) => {
                let cnt = em.states[&s.id];
                let skipping = Self::bin(
                    BinOp::Lt,
                    self.li(cnt, span),
                    self.li(*n, span),
                    Ty::Bool,
                    span,
                );
                let then = hx(
                    Ty::Never,
                    HKind::Block(
                        vec![HStmt::Expr(self.bump(cnt, 1, span))],
                        Some(Box::new(cont)),
                    ),
                    span,
                );
                let mut v = vec![HStmt::Expr(Self::if_then(skipping, then, span))];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::StepBy(n) => {
                let cnt = em.states[&s.id];
                let m = Self::bin(
                    BinOp::Rem,
                    self.li(cnt, span),
                    self.li(*n, span),
                    Ty::Int,
                    span,
                );
                let off = Self::bin(BinOp::Ne, m, Self::lit(0, span), Ty::Bool, span);
                let then = hx(
                    Ty::Never,
                    HKind::Block(
                        vec![HStmt::Expr(self.bump(cnt, 1, span))],
                        Some(Box::new(cont)),
                    ),
                    span,
                );
                let mut v = vec![
                    HStmt::Expr(Self::if_then(off, then, span)),
                    HStmt::Expr(self.bump(cnt, 1, span)),
                ];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::TakeWhile(f) => {
                let call = self.call_fn(*f, vec![x.clone()], span);
                let stop = self.leave(em.done, span);
                let mut v = vec![HStmt::Expr(Self::if_then(
                    Self::not(call, span),
                    stop,
                    span,
                ))];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::SkipWhile(f) => {
                let flag = em.states[&s.id];
                let call = self.call_fn(*f, vec![x.clone()], span);
                let inner = hx(
                    Ty::Unit,
                    HKind::If(
                        Box::new(call),
                        Box::new(cont),
                        Some(Box::new(self.set(
                            flag,
                            hx(Ty::Bool, HKind::Bool(false), span),
                            span,
                        ))),
                    ),
                    span,
                );
                let mut v = vec![HStmt::Expr(Self::if_then(self.li(flag, span), inner, span))];
                v.extend(self.stage_code(rest, x, em));
                v
            }
            Kind::Zip(list, t) => {
                let cnt = em.states[&s.id];
                let Ty::Struct(sid) = *t else {
                    return vec![];
                };
                let ot = self.tab_elem_of(self.locals[*list as usize].ty);
                let len = hx(
                    Ty::Int,
                    HKind::ListLen(Box::new(self.li(*list, span))),
                    span,
                );
                let out_of = Self::bin(BinOp::Ge, self.li(cnt, span), len, Ty::Bool, span);
                let stop = self.leave(em.done, span);
                let other = hx(
                    ot,
                    HKind::Index(Box::new(self.li(*list, span)), Box::new(self.li(cnt, span))),
                    span,
                );
                let pair = hx(*t, HKind::StructLit(sid, vec![(0, x), (1, other)]), span);
                let y = self.hidden("$x", *t, false);
                let mut v = vec![
                    HStmt::Expr(Self::if_then(out_of, stop, span)),
                    HStmt::Let(y, pair),
                    HStmt::Expr(self.bump(cnt, 1, span)),
                ];
                let nx = self.li(y, span);
                v.extend(self.stage_code(rest, nx, em));
                v
            }
            Kind::FlatMap(f) => {
                // an inner loop over the list the closure gives
                let call = self.call_fn(*f, vec![x], span);
                let lt = call.ty;
                let l = self.hidden("$inner", lt, false);
                let j = self.hidden("$j", Ty::Int, true);
                let n = self.hidden("$m", Ty::Int, false);
                let el = self.tab_elem_of(lt);
                let y = self.hidden("$x", el, false);
                let at = hx(
                    el,
                    HKind::Index(Box::new(self.li(l, span)), Box::new(self.li(j, span))),
                    span,
                );
                let mut inner = vec![HStmt::Let(y, at)];
                let nx = self.li(y, span);
                inner.extend(self.stage_code(rest, nx, em));
                let mut cond = Self::bin(
                    BinOp::Lt,
                    self.li(j, span),
                    self.li(n, span),
                    Ty::Bool,
                    span,
                );
                if let Some(d) = em.done {
                    let nd = Self::not(self.li(d, span), span);
                    cond = Self::bin(BinOp::And, cond, nd, Ty::Bool, span);
                }
                let lp = hx(
                    Ty::Unit,
                    HKind::While(
                        Box::new(cond),
                        Box::new(Self::blk(inner, span)),
                        Some(Box::new(self.bump(j, 1, span))),
                    ),
                    span,
                );
                vec![
                    HStmt::Let(l, call),
                    HStmt::Let(j, Self::lit(0, span)),
                    HStmt::Let(
                        n,
                        hx(Ty::Int, HKind::ListLen(Box::new(self.li(l, span))), span),
                    ),
                    HStmt::Expr(lp),
                ]
            }
            Kind::Chain(_) => unreachable!("a chain stage starts a new piece"),
        }
    }

    // ---- `for` over a chain and `let` of a chain ----------------------------------------

    pub(super) fn for_chain(
        &mut self,
        var: &ast::Ident,
        var2: Option<&ast::Ident>,
        vars: &[(ast::Ident, bool)],
        c: Chain,
        body: &ast::Block,
        span: Span,
    ) -> HExpr {
        let mark = self.scope.len();
        let names: Vec<&ast::Ident> = if vars.len() >= 2 {
            vars.iter().map(|(n, _)| n).collect()
        } else {
            std::iter::once(var).chain(var2).collect()
        };
        let elem = c.elem;
        if elem == Ty::Error {
            // the error was reported where the chain was built; still check the body
            self.declare(&var.name, Ty::Error, false, var.span);
            if let Some(v2) = var2 {
                self.declare(&v2.name, Ty::Error, false, v2.span);
            }
            self.loops.push(false);
            self.block(body, None);
            self.loops.pop();
            self.scope.truncate(mark);
            return hx(Ty::Error, HKind::Error, span);
        }
        // one name binds the item; several name the fields of a tuple item
        let mut locals: Vec<LocalId> = Vec::new();
        if names.len() == 1 {
            locals.push(self.declare(&names[0].name, elem, false, names[0].span));
        } else {
            match elem {
                Ty::Struct(sid)
                    if self.structs[sid as usize].tuple
                        && self.structs[sid as usize].fields.len() == names.len() =>
                {
                    let tys: Vec<Ty> = self.structs[sid as usize]
                        .fields
                        .iter()
                        .map(|f| f.ty)
                        .collect();
                    for (n, t) in names.iter().zip(tys) {
                        locals.push(self.declare(&n.name, t, false, n.span));
                    }
                }
                _ => {
                    let n = self.ty_name(elem);
                    self.iter_err(
                        "E0153",
                        format!(
                            "{} loop variables need items of {} parts, this iterator gives `{n}`",
                            names.len(),
                            names.len()
                        ),
                        span,
                        "use `.enumerate()` or `.zip(..)`, or iterate a map: `for (k, v) in m.iter()`",
                    );
                    for n in &names {
                        self.declare(&n.name, Ty::Error, false, n.span);
                    }
                    self.loops.push(false);
                    self.block(body, None);
                    self.loops.pop();
                    self.scope.truncate(mark);
                    return hx(Ty::Error, HKind::Error, span);
                }
            }
        }
        self.loops.push(false);
        let b = self.block(body, None);
        let has_break = self.loops.pop().unwrap_or(false);
        self.scope.truncate(mark);
        if !matches!(b.ty, Ty::Unit | Ty::Never | Ty::Error) {
            let n = self.ty_name(b.ty);
            self.iter_err(
                "E0109",
                format!("the body of `for` must have type `()`, found `{n}`"),
                b.span,
                "end the last expression with `;` to discard its value",
            );
        }
        if has_break && c.nested() {
            self.iter_err(
                "E0275",
                "`break` is not supported in a `for` over an iterator with `chain` or `flat_map`",
                span,
                "stop the iterator itself: `take_while`, `take`, or `find`",
            );
        }
        let mut sink = move |this: &mut Checker<'_>, x: HExpr, _d: Option<LocalId>| {
            let mut ss = Vec::new();
            if locals.len() == 1 {
                ss.push(HStmt::Let(locals[0], x));
            } else {
                for (k, l) in locals.iter().enumerate() {
                    let f = this.field_of(x.clone(), k as u16, span);
                    ss.push(HStmt::Let(*l, f));
                }
            }
            ss.push(HStmt::Expr(b.clone()));
            Self::blk(ss, span)
        };
        self.emit_chain(c, &mut sink, span)
    }

    /// `let it = chain`: bind the operands now, keep the recipe under the local.
    pub(super) fn bind_chain(&mut self, name: &ast::Ident, mut c: Chain, stmts: &mut Vec<HStmt>) {
        stmts.append(&mut c.pre);
        let ty = self.tab.iter(c.elem);
        let id = self.declare(&name.name, ty, false, name.span);
        self.chains.insert(id, c);
    }

    /// A local that holds a chain, used as a value: the list of its items.
    pub(super) fn chain_local_value(&mut self, id: LocalId, span: Span) -> HExpr {
        match self.chains.get(&id).cloned() {
            Some(c) => self.collect_list(c, span),
            None => {
                self.iter_err(
                    "E0276",
                    "an iterator cannot be captured by a closure",
                    span,
                    "call `collect()` first and capture the list",
                );
                hx(Ty::Error, HKind::Error, span)
            }
        }
    }
}
