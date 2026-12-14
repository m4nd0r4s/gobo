//! The `state` host module (G1, G4): game states declared in Gobo, run by the host.
//!
//! ```gobo
//! use state::{@state, @substate, @computed, @in_state}
//! use ecs::{@system, @on}
//!
//! @state enum GameState { Menu, Level(n: int), Victory, GameOver }        // the first variant is initial
//! @substate(GameState::Level(_)) enum Play { Running, Paused }            // exists only inside a level
//! @computed(from: GameState::Level(_) or Play::Paused) enum Busy { Yes }  // derived, never set
//!
//! @on(enter(GameState::Level(n))) fn begin() { start_level(n) }           // `n` is the entered level
//! @in_state(GameState::Level(_)) @system(Update) fn tick(dt: float) { .. }
//! fn next() { state::set(GameState::Level(2)) }                           // takes effect next frame
//! ```
//!
//! An `@state enum` is an ordinary enum plus a **slot** in the host. The pass (run with the coroutine
//! sugar, before the ECS pass) writes the functions each state enum gets as plain Gobo, parsed past
//! the end of the user's text, and rewrites the calls of the module's vocabulary:
//!
//! * `state::set(S::V(..))` is `S::set(S::V(..))`; the enum is the one the variant belongs to;
//! * `state::is(P)`, `state::entered(P)`, `state::exited(P)` take a **pattern** (`S::V`, `S::V(_)`,
//!   `S::V(1)`, `S::V(n)`, `A or B`) and are a `match` on `S::active()`, `S::entered_state()`,
//!   `S::exited_state()`; `@on(enter(P))` and `@in_state(P)` lower to the same (see `gobo-syntax`'s
//!   lowering, which also binds the names of `P` for a hook's body);
//! * `state::current()` is `S::current()` where the enum is known by the expected type (`let s:
//!   GameState = ..`, a function's result, a comparison with a variant, a `match` on it) or is the
//!   program's only root state;
//! * the host side is a few functions of its own `state` module (`__set`, `__tag`, `__int`, `__str`).
//!
//! `@substate(P)` makes the enum a Bevy `SubStates` whose parent is the state of `P`; `@computed`
//! a Bevy `ComputedStates`: `@computed(from: A or B and C) enum X { Yes }`, or one `@when(cond)` per
//! variant (the first variant whose condition holds is the state; none holding means it does not exist).
//! A condition is `or` of `and` of patterns of root states and substates. The host keeps each as a
//! Bevy state and a hot reload keeps the current state by the variant's name.
use gobo_syntax::Diagnostic;
use gobo_syntax::Span;
use gobo_syntax::ast::*;
use gobo_syntax::statepat;

/// What a variant carries: states are `Hash + Eq`, so no floats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Int,
    Bool,
    Str,
}

/// One field of a state pattern.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldPat {
    Wild,
    /// A number, or `true` (1) and `false` (0).
    Int(i64),
    Str(String),
}

/// `GameState::Level(1)` as the host evaluates it: the enum (as declared), the variant, a pattern per field.
#[derive(Clone, Debug, PartialEq)]
pub struct AtomPat {
    pub enum_name: String,
    pub variant: String,
    pub fields: Vec<FieldPat>,
}

/// `a or b and c`: alternatives, each a list of patterns that must all hold.
pub type Cond = Vec<Vec<AtomPat>>;

#[derive(Clone, Debug, PartialEq)]
pub enum StateKind {
    Root,
    /// `@substate(cond)`: exists while the root state `parent` matches `cond`.
    Sub {
        parent: String,
        cond: Cond,
    },
    Computed,
}

/// One `@state`, `@substate` or `@computed` enum.
#[derive(Clone, Debug, PartialEq)]
pub struct StateInfo {
    /// The enum's name as declared (`GameState`, or `game::GameState` in a project).
    pub name: String,
    pub variants: Vec<String>,
    /// The payload of each variant, in order.
    pub fields: Vec<Vec<FieldKind>>,
    pub kind: StateKind,
    /// A computed state: the condition of each variant (empty for the other kinds).
    pub conds: Vec<Cond>,
}

fn state_attr(e: &EnumDecl) -> Option<&Attr> {
    e.attrs
        .iter()
        .find(|a| matches!(a.name.name.as_str(), "state" | "substate" | "computed"))
}

/// The `@state enum`s of `module` (after the first `skip` items), in declaration order: the
/// index is the slot the host numbers them by.
pub fn collect(module: &Module, skip: usize) -> Vec<StateInfo> {
    collect_checked(module, skip).0
}

fn field_kind(t: &TypeExpr) -> Option<FieldKind> {
    match &t.kind {
        TypeKind::Named(n) => match n.as_str() {
            "int" => Some(FieldKind::Int),
            "bool" => Some(FieldKind::Bool),
            "string" => Some(FieldKind::Str),
            _ => None,
        },
        _ => None,
    }
}

/// The index of the state enum called `owner` (as declared or by its last path segment).
pub fn resolve(states: &[StateInfo], owner: &str) -> Option<usize> {
    of_name(states, owner)
}

fn of_name(states: &[StateInfo], owner: &str) -> Option<usize> {
    states
        .iter()
        .position(|s| s.name == owner || s.name.ends_with(&format!("::{owner}")))
}

fn atoms_of(p: &Pat) -> Result<Vec<AtomPat>, (String, Span)> {
    match &p.kind {
        PatKind::Or(alts) => {
            let mut v = Vec::new();
            for a in alts {
                v.extend(atoms_of(a)?);
            }
            Ok(v)
        }
        PatKind::Path(s) | PatKind::Variant(s, _) => {
            let Some((owner, variant)) = s.rsplit_once("::") else {
                return Err((
                    format!("`{s}` is not a state variant: `Enum::Variant`"),
                    p.span,
                ));
            };
            let subs: &[Pat] = match &p.kind {
                PatKind::Variant(_, subs) => subs,
                _ => &[],
            };
            let mut fields = Vec::new();
            for sp in subs {
                fields.push(match &sp.kind {
                    PatKind::Wild => FieldPat::Wild,
                    PatKind::Int(n) => FieldPat::Int(*n),
                    PatKind::Bool(b) => FieldPat::Int(i64::from(*b)),
                    PatKind::Str(s) => FieldPat::Str(s.clone()),
                    PatKind::Bind(n) => {
                        return Err((
                            format!(
                                "a condition cannot bind `{n}` (a hook can: `@on(enter(..))`): use `_`"
                            ),
                            sp.span,
                        ));
                    }
                    _ => {
                        return Err((
                            "a state's data is matched by `_`, a number, `true`, `false` or a string"
                                .into(),
                            sp.span,
                        ));
                    }
                });
            }
            Ok(vec![AtomPat {
                enum_name: owner.to_string(),
                variant: variant.to_string(),
                fields,
            }])
        }
        _ => Err((
            "expected `Enum::Variant` or `Enum::Variant(..)`".into(),
            p.span,
        )),
    }
}

fn cond_of(e: &Expr) -> Result<Cond, (String, Span)> {
    fn flat<'a>(e: &'a Expr, op: BinOp, out: &mut Vec<&'a Expr>) {
        match &e.kind {
            ExprKind::Binary(o, a, b) if *o == op => {
                flat(a, op, out);
                flat(b, op, out);
            }
            _ => out.push(e),
        }
    }
    let mut ors = Vec::new();
    flat(e, BinOp::Or, &mut ors);
    let mut cond: Cond = Vec::new();
    for or in ors {
        let mut ands = Vec::new();
        flat(or, BinOp::And, &mut ands);
        // product of the alternatives of each `&&` operand
        let mut rows: Vec<Vec<AtomPat>> = vec![Vec::new()];
        for a in ands {
            let mut binds = Vec::new();
            let pat = statepat::expr_to_pat(a, &mut binds)?;
            let alts = atoms_of(&pat)?;
            let mut next = Vec::new();
            for r in &rows {
                for alt in &alts {
                    let mut r2 = r.clone();
                    r2.push(alt.clone());
                    next.push(r2);
                }
            }
            rows = next;
        }
        cond.extend(rows);
    }
    Ok(cond)
}

/// Check the atoms of a condition against the states and give each the enum's full name.
fn resolve_cond(
    states: &[StateInfo],
    cond: &mut Cond,
    allow: &dyn Fn(&StateInfo) -> bool,
    what: &str,
    span: Span,
    diags: &mut Vec<Diagnostic>,
) {
    for row in cond.iter_mut() {
        for a in row.iter_mut() {
            let Some(i) = of_name(states, &a.enum_name) else {
                diags.push(
                    Diagnostic::error(
                        "E0292",
                        format!(
                            "`{}` is not a state enum (declared with `@state`, `@substate` or `@computed`)",
                            a.enum_name
                        ),
                        span,
                    )
                    .with_help(what.to_string()),
                );
                continue;
            };
            let s = &states[i];
            if !allow(s) {
                diags.push(Diagnostic::error(
                    "E0292",
                    format!("`{}` cannot be used here: {what}", s.name),
                    span,
                ));
                continue;
            }
            a.enum_name = s.name.clone();
            let Some(v) = s.variants.iter().position(|v| *v == a.variant) else {
                diags.push(Diagnostic::error(
                    "E0293",
                    format!("`{}` has no variant `{}`", s.name, a.variant),
                    span,
                ));
                continue;
            };
            let want = s.fields[v].len();
            if a.fields.len() != want {
                diags.push(arity_error(&s.name, &a.variant, want, a.fields.len(), span));
            }
        }
    }
}

fn arity_error(name: &str, variant: &str, want: usize, got: usize, span: Span) -> Diagnostic {
    let carries = match want {
        0 => "carries no data".to_string(),
        1 => "carries 1 value".to_string(),
        n => format!("carries {n} values"),
    };
    Diagnostic::error(
        "E0293",
        format!("`{name}::{variant}` {carries}, but the pattern gives {got}"),
        span,
    )
    .with_help(if want == 0 {
        format!("write `{name}::{variant}`")
    } else {
        format!(
            "write `{name}::{variant}({})` (`_` for a value that does not matter)",
            vec!["_"; want].join(", ")
        )
    })
}

/// [`collect`] and the errors found in the declarations: data a state cannot hold, a substate
/// whose parent is missing, a condition that names no state.
pub fn collect_checked(module: &Module, skip: usize) -> (Vec<StateInfo>, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let mut infos: Vec<StateInfo> = Vec::new();
    // (index in infos, the enum's span, the attribute's condition, the variants' conditions)
    #[allow(clippy::type_complexity)]
    let mut pending: Vec<(usize, Span, Option<Expr>, Vec<Option<Expr>>)> = Vec::new();
    for it in module.items.iter().skip(skip) {
        let Item::Enum(e) = it else { continue };
        let Some(attr) = state_attr(e) else { continue };
        let mut fields = Vec::new();
        for v in &e.variants {
            if v.named {
                diags.push(
                    Diagnostic::error(
                        "E0291",
                        format!(
                            "the variant `{}` of a state enum carries its data positionally: `{}(a: int)`",
                            v.name.name, v.name.name
                        ),
                        v.span,
                    )
                    .with_help("a state's data is positional: `Level(n: int)`"),
                );
            }
            let mut kinds = Vec::new();
            for (n, t) in &v.fields {
                match field_kind(t) {
                    Some(k) => kinds.push(k),
                    None => diags.push(
                        Diagnostic::error(
                            "E0291",
                            format!(
                                "`{}::{}` carries `{}`, which a state cannot hold",
                                e.name.name, v.name.name, n.name
                            ),
                            t.span,
                        )
                        .with_help(
                            "a state is hashed and compared: its data is `int`, `bool` or `string`",
                        ),
                    ),
                }
            }
            fields.push(kinds);
        }
        let kind = match attr.name.name.as_str() {
            "state" => StateKind::Root,
            "substate" => StateKind::Sub {
                parent: String::new(),
                cond: Vec::new(),
            },
            _ => StateKind::Computed,
        };
        let cond_expr = match attr.name.name.as_str() {
            "substate" => match attr.args.first() {
                Some(c) => Some(c.clone()),
                None => {
                    diags.push(Diagnostic::error(
                        "E0292",
                        "`@substate` takes the parent state it lives in: `@substate(GameState::Level(_)) enum Play { Running, Paused }`",
                        attr.span,
                    ));
                    None
                }
            },
            "computed" => attr
                .args
                .iter()
                .zip(&attr.labels)
                .find(|(_, l)| l.as_deref() == Some("from"))
                .map(|(a, _)| a.clone()),
            _ => None,
        };
        let vconds: Vec<Option<Expr>> = e
            .variants
            .iter()
            .map(|v| {
                v.attrs
                    .iter()
                    .find(|a| a.name.name == "when")
                    .and_then(|a| a.args.first().cloned())
            })
            .collect();
        pending.push((infos.len(), e.span, cond_expr, vconds));
        infos.push(StateInfo {
            name: e.name.name.clone(),
            variants: e.variants.iter().map(|v| v.name.name.clone()).collect(),
            fields,
            kind,
            conds: Vec::new(),
        });
    }
    // second pass: conditions can name states declared later
    let snapshot = infos.clone();
    for (i, span, cond_expr, vconds) in pending {
        match infos[i].kind.clone() {
            StateKind::Sub { .. } => {
                let Some(ce) = cond_expr else { continue };
                match cond_of(&ce) {
                    Ok(mut cond) => {
                        resolve_cond(
                            &snapshot,
                            &mut cond,
                            &|s| s.kind == StateKind::Root,
                            "a substate lives inside a root `@state` (a substate of a substate is not supported)",
                            ce.span,
                            &mut diags,
                        );
                        let parent = cond
                            .first()
                            .and_then(|r| r.first())
                            .map(|a| a.enum_name.clone())
                            .unwrap_or_default();
                        if cond.iter().flatten().any(|a| a.enum_name != parent) {
                            diags.push(Diagnostic::error(
                                "E0292",
                                format!(
                                    "`{}` has one parent state: every pattern of `@substate(..)` is of the same enum",
                                    infos[i].name
                                ),
                                ce.span,
                            ));
                        }
                        infos[i].kind = StateKind::Sub { parent, cond };
                    }
                    Err((m, sp)) => diags.push(Diagnostic::error("E0292", m, sp)),
                }
            }
            StateKind::Computed => {
                let mut conds: Vec<Cond> = Vec::new();
                let mut any = false;
                for (vi, vc) in vconds.iter().enumerate() {
                    // `@computed(from: ..)` is the condition of the enum's first variant
                    let ce = vc
                        .as_ref()
                        .or(if vi == 0 { cond_expr.as_ref() } else { None });
                    match ce.map(cond_of) {
                        Some(Ok(mut c)) => {
                            resolve_cond(
                                &snapshot,
                                &mut c,
                                &|s| s.kind != StateKind::Computed,
                                "a computed state is derived from root states and substates",
                                ce.map_or(span, |e| e.span),
                                &mut diags,
                            );
                            any = true;
                            conds.push(c);
                        }
                        Some(Err((m, sp))) => {
                            diags.push(Diagnostic::error("E0294", m, sp));
                            conds.push(Vec::new());
                        }
                        None => conds.push(Vec::new()),
                    }
                }
                if !any {
                    diags.push(
                        Diagnostic::error(
                            "E0294",
                            format!("the computed state `{}` has no rule", infos[i].name),
                            span,
                        )
                        .with_help("`@computed(from: GameState::Level(_) or Play::Paused) enum InGame { Yes }`, or a `@when(cond)` on each variant"),
                    );
                }
                infos[i].conds = conds;
            }
            StateKind::Root => {}
        }
    }
    (infos, diags)
}

/// The expressions that read the fields of a variant out of the host (`which`: 0 current, 1 entered, 2 exited).
fn field_exprs(kinds: &[FieldKind], slot: usize) -> Vec<String> {
    let (mut ni, mut ns) = (0, 0);
    kinds
        .iter()
        .map(|k| match k {
            FieldKind::Int => {
                ni += 1;
                format!("state::__int({slot}, w, {})", ni - 1)
            }
            FieldKind::Bool => {
                ni += 1;
                format!("state::__int({slot}, w, {}) != 0", ni - 1)
            }
            FieldKind::Str => {
                ns += 1;
                format!("state::__str({slot}, w, {})", ns - 1)
            }
        })
        .collect()
}

/// The text of what a state enum gets.
fn impl_text(slot: usize, s: &StateInfo) -> String {
    let n = &s.name;
    let mut at_arms = Vec::new();
    let mut set_arms = Vec::new();
    for (i, v) in s.variants.iter().enumerate() {
        let kinds = &s.fields[i];
        if kinds.is_empty() {
            at_arms.push(format!("{i} => Some({n}::{v})"));
            set_arms.push(format!("{n}::{v} => state::__set({slot}, {i}, [], [])"));
        } else {
            let names: Vec<String> = (0..kinds.len()).map(|k| format!("a{k}")).collect();
            let args = field_exprs(kinds, slot).join(", ");
            at_arms.push(format!("{i} => Some({n}::{v}({args}))"));
            let (mut ints, mut strs) = (Vec::new(), Vec::new());
            for (k, kind) in kinds.iter().enumerate() {
                match kind {
                    FieldKind::Int => ints.push(format!("a{k}")),
                    FieldKind::Bool => ints.push(format!("if a{k} {{ 1 }} else {{ 0 }}")),
                    FieldKind::Str => strs.push(format!("a{k}")),
                }
            }
            set_arms.push(format!(
                "{n}::{v}({}) => state::__set({slot}, {i}, [{}], [{}])",
                names.join(", "),
                ints.join(", "),
                strs.join(", ")
            ));
        }
    }
    // what `current()` gives while the state does not exist: the first variant, zeroed
    let first = match s.variants.first() {
        Some(v) => {
            let zeros: Vec<&str> = s.fields[0]
                .iter()
                .map(|k| match k {
                    FieldKind::Int => "0",
                    FieldKind::Bool => "false",
                    FieldKind::Str => "\"\"",
                })
                .collect();
            if zeros.is_empty() {
                format!("{n}::{v}")
            } else {
                format!("{n}::{v}({})", zeros.join(", "))
            }
        }
        None => String::new(),
    };
    let set = if s.kind == StateKind::Computed {
        String::new()
    } else {
        format!(
            "fn set(next: {n}) {{ match next {{ {} }} }}\n",
            set_arms.join(", ")
        )
    };
    format!(
        "impl {n} {{\n\
         {set}\
         fn at_state(w: int) -> {n}? {{ match state::__tag({slot}, w) {{ {at}, _ => none }} }}\n\
         fn active() -> {n}? {{ {n}::at_state(0) }}\n\
         fn entered_state() -> {n}? {{ {n}::at_state(1) }}\n\
         fn exited_state() -> {n}? {{ {n}::at_state(2) }}\n\
         fn exists() -> bool {{ state::__tag({slot}, 0) >= 0 }}\n\
         fn current() -> {n} {{ match {n}::at_state(0) {{ Some(v) => v, _ => {first} }} }}\n\
         }}\n",
        at = at_arms.join(", "),
    )
}

/// The impl of every state enum, as items whose spans lie past `from` (the end of the user's
/// text and of the other generated text).
pub fn generate(states: &[StateInfo], from: u32) -> Vec<Item> {
    let mut items = Vec::new();
    let mut offset = from;
    for (slot, s) in states.iter().enumerate() {
        if s.variants.is_empty() {
            continue;
        }
        let text = impl_text(slot, s);
        let padded = format!("{}{}", " ".repeat(offset as usize), text);
        let parsed = gobo_syntax::parse_module(&padded);
        items.extend(parsed.module.items);
        offset += text.len() as u32 + 1;
    }
    items
}

/// The state enum a pattern or variant path (`GameState::Level`, `game::GameState::Level`) belongs to.
fn of_path(states: &[StateInfo], p: &str) -> Option<usize> {
    let (owner, _) = p.rsplit_once("::")?;
    of_name(states, owner)
}

/// What a `state::..` call comes to.
pub enum Rewrite {
    /// The same call with this callee (`GameState::set`).
    Callee(String),
    /// A replacement for the whole call (`match GameState::active() { Some(P) => true, _ => false }`).
    Expr(Expr),
}

fn arity_check(states: &[StateInfo], p: &Pat, diags: &mut Vec<Diagnostic>) {
    match &p.kind {
        PatKind::Or(alts) => alts.iter().for_each(|a| arity_check(states, a, diags)),
        PatKind::Path(s) | PatKind::Variant(s, _) => {
            let got = match &p.kind {
                PatKind::Variant(_, subs) => subs.len(),
                _ => 0,
            };
            let Some(i) = of_path(states, s) else { return };
            let var = s.rsplit_once("::").map_or("", |(_, v)| v);
            let st = &states[i];
            match st.variants.iter().position(|v| v == var) {
                Some(vi) => {
                    let want = st.fields[vi].len();
                    if want != got {
                        diags.push(arity_error(&st.name, var, want, got, p.span));
                    }
                }
                None => diags.push(Diagnostic::error(
                    "E0293",
                    format!("`{}` has no variant `{var}`", st.name),
                    p.span,
                )),
            }
        }
        _ => {}
    }
}

fn call_expr(path: String, span: Span) -> Expr {
    Expr {
        kind: ExprKind::Call {
            callee: Box::new(Expr {
                kind: ExprKind::Path(path),
                span,
            }),
            args: vec![],
        },
        span,
    }
}

/// `match scrut { Some(P) => true, _ => false }`
fn matches_expr(scrut: Expr, pat: Pat, span: Span) -> Expr {
    let lit = |b| Expr {
        kind: ExprKind::Bool(b),
        span,
    };
    Expr {
        kind: ExprKind::Match {
            scrut: Box::new(scrut),
            arms: vec![
                MatchArm {
                    pat: Pat {
                        kind: PatKind::Variant("Some".into(), vec![pat]),
                        span,
                    },
                    guard: None,
                    body: lit(true),
                    span,
                },
                MatchArm {
                    pat: Pat {
                        kind: PatKind::Wild,
                        span,
                    },
                    guard: None,
                    body: lit(false),
                    span,
                },
            ],
        },
        span,
    }
}

/// The rewrite of one `state::name(args)` call: `None` when it is not one, `Some(Err(..))` with
/// a message when it cannot be resolved. `hint` is the enum the call's context expects
/// (`let s: GameState = state::current()`).
pub fn rewrite_call(
    states: &[StateInfo],
    callee: &str,
    args: &[Arg],
    span: Span,
    hint: Option<&str>,
    diags: &mut Vec<Diagnostic>,
) -> Option<Result<Rewrite, String>> {
    let name = callee.strip_prefix("state::")?;
    if !matches!(name, "set" | "is" | "entered" | "exited" | "current") {
        return None;
    }
    let want = usize::from(name != "current");
    if args.len() != want {
        return Some(Err(if want == 0 {
            format!("`state::{name}` takes no arguments")
        } else {
            format!("`state::{name}` takes one state value: `state::{name}(GameState::Playing)`")
        }));
    }
    let roots: Vec<usize> = states
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == StateKind::Root)
        .map(|(i, _)| i)
        .collect();
    let by_arg = args
        .first()
        .and_then(|a| statepat::expr_owner(&a.expr).and_then(|o| of_name(states, &o)));
    let by_hint = hint.and_then(|h| of_name(states, h));
    let i = match (by_arg, by_hint, roots.as_slice()) {
        (Some(i), _, _) | (None, Some(i), _) => i,
        (None, None, [one]) => *one,
        (None, None, []) => {
            return Some(Err(
                "no `@state enum` is declared: `@state enum GameState { Menu, Playing }`".into(),
            ));
        }
        (None, None, _) => {
            return Some(Err(format!(
                "which state? write `{}::{name}(..)` with the enum's name, or give a variant: `state::{name}(GameState::Playing)`",
                states[roots[0]].name
            )));
        }
    };
    let st = &states[i];
    match name {
        "set" => {
            if st.kind == StateKind::Computed {
                return Some(Err(format!(
                    "`{}` is a computed state: it follows the states it is computed from and cannot be set",
                    st.name
                )));
            }
            Some(Ok(Rewrite::Callee(format!("{}::set", st.name))))
        }
        "current" => Some(Ok(Rewrite::Callee(format!("{}::current", st.name)))),
        _ => {
            let arg = &args[0].expr;
            if let ExprKind::Path(p) = &arg.kind
                && !p.contains("::")
                && p != "_"
            {
                return Some(Err(format!(
                    "`state::{name}` takes a state pattern: `state::{name}(GameState::Level(_))`"
                )));
            }
            let mut binds = Vec::new();
            let pat = match statepat::expr_to_pat(arg, &mut binds) {
                Ok(p) => p,
                Err((m, _)) => return Some(Err(m)),
            };
            arity_check(states, &pat, diags);
            let which = match name {
                "is" => "active",
                "entered" => "entered_state",
                _ => "exited_state",
            };
            let scrut = call_expr(format!("{}::{which}", st.name), span);
            Some(Ok(Rewrite::Expr(matches_expr(scrut, pat, span))))
        }
    }
}
