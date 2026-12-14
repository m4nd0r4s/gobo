//! Expressions read as patterns, for the `state` module (G4): `@on(enter(GameState::Level(n)))`,
//! `@in_state(GameState::Level(_))`, `state::is(Play::Paused)`, `@substate(GameState::Level(1))`.
//!
//! The attribute and call arguments are parsed as expressions (the grammar has no pattern argument),
//! so the lowering turns the expression back into the pattern it spells: `_` is a wildcard, a lower
//! case name is a binding, `A::B` and `A::B(p, q)` are variants, literals match themselves, `a or b`
//! is an or-pattern.
use crate::Span;
use crate::ast::*;

/// The pattern an expression spells, with the names it binds in order of appearance.
pub fn expr_to_pat(e: &Expr, binds: &mut Vec<String>) -> Result<Pat, (String, Span)> {
    let span = e.span;
    let kind = match &e.kind {
        ExprKind::Path(p) if p == "_" => PatKind::Wild,
        ExprKind::Path(p)
            if !p.contains("::") && p.starts_with(|c: char| !c.is_ascii_uppercase()) =>
        {
            binds.push(p.clone());
            PatKind::Bind(p.clone())
        }
        ExprKind::Path(p) => PatKind::Path(p.clone()),
        ExprKind::Int(n) => PatKind::Int(*n),
        ExprKind::Bool(b) => PatKind::Bool(*b),
        ExprKind::Str(s) => PatKind::Str(s.clone()),
        ExprKind::Unary(UnOp::Neg, inner) => match &inner.kind {
            ExprKind::Int(n) => PatKind::Int(-n),
            _ => return Err(("a negative number pattern is `-1`".into(), span)),
        },
        ExprKind::Call { callee, args } => {
            let ExprKind::Path(p) = &callee.kind else {
                return Err(("a state pattern is `Enum::Variant(p, q)`".into(), span));
            };
            let mut subs = Vec::new();
            for a in args {
                subs.push(expr_to_pat(&a.expr, binds)?);
            }
            PatKind::Variant(p.clone(), subs)
        }
        ExprKind::Binary(BinOp::Or, a, b) => {
            let mut alts = Vec::new();
            for side in [a, b] {
                match expr_to_pat(side, binds)? {
                    Pat {
                        kind: PatKind::Or(inner),
                        ..
                    } => alts.extend(inner),
                    p => alts.push(p),
                }
            }
            PatKind::Or(alts)
        }
        _ => {
            return Err((
                "expected a state pattern: `Enum::Variant`, `Enum::Variant(_)`, `Enum::Variant(n)` or `Enum::Variant(1)`"
                    .into(),
                span,
            ));
        }
    };
    Ok(Pat { kind, span })
}

/// The enum a pattern's variant belongs to (`GameState` for `GameState::Level(n)`).
pub fn owner(p: &Pat) -> Option<String> {
    match &p.kind {
        PatKind::Path(s) | PatKind::Variant(s, _) => {
            s.rsplit_once("::").map(|(o, _)| o.to_string())
        }
        PatKind::Or(alts) => alts.first().and_then(owner),
        _ => None,
    }
}

/// The enum an expression written as a pattern belongs to, without building the pattern.
pub fn expr_owner(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Path(s) => s.rsplit_once("::").map(|(o, _)| o.to_string()),
        ExprKind::Call { callee, .. } => expr_owner(callee),
        ExprKind::Binary(BinOp::Or | BinOp::And, a, _) => expr_owner(a),
        _ => None,
    }
}
