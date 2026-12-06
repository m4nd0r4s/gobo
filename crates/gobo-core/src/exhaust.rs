//! Exhaustiveness and usefulness of `match` patterns (Maranget's algorithm over a pattern
//! matrix). Constructors are the variants of an enum, `Some`/`none`, `true`/`false` and the single
//! constructor of a struct or tuple; integers and strings are infinite types that only a wildcard
//! can cover. A step budget keeps adversarial matches from taking exponential time.
use crate::hir::{HPat, HPatKind};
use crate::ty::{Ty, Types};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ctor {
    Variant(u16),
    Some,
    None,
    Bool(bool),
    Single,
}

/// What the matrix algorithm needs to know about the head column's type.
struct Sig {
    ctor: Ctor,
    fields: Vec<Ty>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Exhaustive,
    /// A value no arm matches, as source-like text (`Mood::Idle`, `Some(_)`, `(true, _)`).
    Missing(String),
    /// The matrix grew past the budget; ask the author to add a wildcard arm.
    TooComplex,
}

struct Cx<'a> {
    tys: &'a Types<'a>,
    budget: u32,
}

fn wild(ty: Ty) -> HPat {
    HPat {
        ty,
        kind: HPatKind::Wild,
        span: gobo_syntax::Span::new(0, 0),
    }
}

fn is_wild(p: &HPat) -> bool {
    matches!(p.kind, HPatKind::Wild | HPatKind::Bind(_))
}

impl Cx<'_> {
    /// Every constructor of `ty` with its field types; `None` for an infinite type.
    fn signature(&self, ty: Ty) -> Option<Vec<Sig>> {
        match ty {
            Ty::Bool => Some(vec![
                Sig {
                    ctor: Ctor::Bool(false),
                    fields: vec![],
                },
                Sig {
                    ctor: Ctor::Bool(true),
                    fields: vec![],
                },
            ]),
            Ty::Opt(k) => Some(vec![
                Sig {
                    ctor: Ctor::None,
                    fields: vec![],
                },
                Sig {
                    ctor: Ctor::Some,
                    fields: vec![self.tys.tab.inner(k)],
                },
            ]),
            Ty::Enum(i) => {
                let e = self.tys.tab.enum_info(i)?;
                Some(
                    e.variants
                        .iter()
                        .enumerate()
                        .map(|(v, vi)| Sig {
                            ctor: Ctor::Variant(v as u16),
                            fields: vi.fields.iter().map(|f| f.ty).collect(),
                        })
                        .collect(),
                )
            }
            Ty::Struct(i) => {
                let s = self.tys.structs.get(i as usize)?;
                Some(vec![Sig {
                    ctor: Ctor::Single,
                    fields: s.fields.iter().map(|f| f.ty).collect(),
                }])
            }
            _ => None,
        }
    }

    /// The constructor a pattern starts with and its sub-patterns; `None` for wildcards, literals
    /// of infinite types and or-patterns (handled by the caller).
    fn head(p: &HPat) -> Option<(Ctor, Vec<HPat>)> {
        match &p.kind {
            HPatKind::Variant { variant, subs, .. } => {
                Some((Ctor::Variant(*variant), subs.clone()))
            }
            HPatKind::Some(s) => Some((Ctor::Some, vec![(**s).clone()])),
            HPatKind::None => Some((Ctor::None, vec![])),
            HPatKind::Bool(b) => Some((Ctor::Bool(*b), vec![])),
            HPatKind::Fields { subs, .. } => Some((Ctor::Single, subs.clone())),
            _ => None,
        }
    }

    /// Replace or-patterns in the first column by one row per alternative.
    fn expand(rows: Vec<Vec<HPat>>) -> Vec<Vec<HPat>> {
        let mut out = Vec::new();
        for r in rows {
            match r.first().map(|p| &p.kind) {
                Some(HPatKind::Or(alts)) => {
                    let alts = alts.clone();
                    for a in alts {
                        let mut nr = r.clone();
                        nr[0] = a;
                        out.extend(Self::expand(vec![nr]));
                    }
                }
                _ => out.push(r),
            }
        }
        out
    }

    fn specialize(rows: &[Vec<HPat>], c: Ctor, fields: &[Ty]) -> Vec<Vec<HPat>> {
        let mut out = Vec::new();
        for r in rows {
            match Self::head(&r[0]) {
                Some((rc, subs)) if rc == c => {
                    let mut nr = subs;
                    nr.extend(r[1..].iter().cloned());
                    out.push(nr);
                }
                Some(_) => {}
                None if is_wild(&r[0]) => {
                    let mut nr: Vec<HPat> = fields.iter().map(|t| wild(*t)).collect();
                    nr.extend(r[1..].iter().cloned());
                    out.push(nr);
                }
                None => {} // a literal of an infinite type: never reached through a constructor
            }
        }
        out
    }

    fn default_rows(rows: &[Vec<HPat>]) -> Vec<Vec<HPat>> {
        rows.iter()
            .filter(|r| is_wild(&r[0]))
            .map(|r| r[1..].to_vec())
            .collect()
    }

    fn show(&self, ty: Ty, c: Ctor, subs: &[String]) -> String {
        let args = |open: &str, close: &str| {
            if subs.is_empty() {
                String::new()
            } else {
                format!("{open}{}{close}", subs.join(", "))
            }
        };
        match c {
            Ctor::Bool(b) => b.to_string(),
            Ctor::None => "none".into(),
            Ctor::Some => format!("Some{}", args("(", ")")),
            Ctor::Variant(v) => {
                let Ty::Enum(i) = ty else { return "_".into() };
                let Some(e) = self.tys.tab.enum_info(i) else {
                    return "_".into();
                };
                let vi = &e.variants[v as usize];
                let name = if e.result.is_some() {
                    vi.name.clone()
                } else {
                    format!("{}::{}", e.name, vi.name)
                };
                if vi.named && !vi.fields.is_empty() {
                    format!("{name} {{ .. }}")
                } else {
                    format!("{name}{}", args("(", ")"))
                }
            }
            Ctor::Single => {
                if let Ty::Struct(i) = ty
                    && let Some(s) = self.tys.structs.get(i as usize)
                    && !s.tuple
                {
                    return format!("{} {{ .. }}", s.name);
                }
                format!("({})", subs.join(", "))
            }
        }
    }

    /// A value vector no row matches, if any.
    fn witness(&mut self, rows: Vec<Vec<HPat>>, tys: &[Ty]) -> Result<Option<Vec<String>>, ()> {
        if self.budget == 0 {
            return Err(());
        }
        self.budget -= 1;
        if tys.is_empty() {
            return Ok(if rows.is_empty() { Some(vec![]) } else { None });
        }
        let rows = Self::expand(rows);
        let ty = tys[0];
        let rest_tys = &tys[1..];
        if let Some(sigs) = self.signature(ty) {
            let present: Vec<Ctor> = rows
                .iter()
                .filter_map(|r| Self::head(&r[0]).map(|(c, _)| c))
                .collect();
            let complete = sigs.iter().all(|s| present.contains(&s.ctor));
            if complete {
                for s in &sigs {
                    let spec = Self::specialize(&rows, s.ctor, &s.fields);
                    let mut ts = s.fields.clone();
                    ts.extend_from_slice(rest_tys);
                    if let Some(w) = self.witness(spec, &ts)? {
                        let n = s.fields.len();
                        let shown = self.show(ty, s.ctor, &w[..n]);
                        let mut out = vec![shown];
                        out.extend_from_slice(&w[n..]);
                        return Ok(Some(out));
                    }
                }
                return Ok(None);
            }
            // a constructor nobody mentions: the default matrix decides
            let def = Self::default_rows(&rows);
            if let Some(w) = self.witness(def, rest_tys)? {
                let missing = sigs.iter().find(|s| !present.contains(&s.ctor)).unwrap();
                let blanks: Vec<String> = missing.fields.iter().map(|_| "_".to_string()).collect();
                let mut out = vec![self.show(ty, missing.ctor, &blanks)];
                out.extend(w);
                return Ok(Some(out));
            }
            return Ok(None);
        }
        let def = Self::default_rows(&rows);
        Ok(self.witness(def, rest_tys)?.map(|w| {
            let mut out = vec!["_".to_string()];
            out.extend(w);
            out
        }))
    }

    /// Does `v` match some value that no row matches?
    fn useful(&mut self, rows: Vec<Vec<HPat>>, v: Vec<HPat>, tys: &[Ty]) -> Result<bool, ()> {
        if self.budget == 0 {
            return Err(());
        }
        self.budget -= 1;
        if v.is_empty() {
            return Ok(rows.is_empty());
        }
        let rows = Self::expand(rows);
        if let HPatKind::Or(alts) = &v[0].kind {
            for a in alts.clone() {
                let mut nv = v.clone();
                nv[0] = a;
                if self.useful(rows.clone(), nv, tys)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let ty = tys[0];
        let rest_tys = &tys[1..];
        match Self::head(&v[0]) {
            Some((c, subs)) => {
                let Some(sigs) = self.signature(ty) else {
                    return Ok(true);
                };
                let Some(sig) = sigs.iter().find(|s| s.ctor == c) else {
                    return Ok(true);
                };
                let spec = Self::specialize(&rows, c, &sig.fields);
                let mut nv = subs;
                nv.extend(v[1..].iter().cloned());
                let mut ts = sig.fields.clone();
                ts.extend_from_slice(rest_tys);
                self.useful(spec, nv, &ts)
            }
            None if is_wild(&v[0]) => {
                if let Some(sigs) = self.signature(ty) {
                    let present: Vec<Ctor> = rows
                        .iter()
                        .filter_map(|r| Self::head(&r[0]).map(|(c, _)| c))
                        .collect();
                    if sigs.iter().all(|s| present.contains(&s.ctor)) {
                        for s in &sigs {
                            let spec = Self::specialize(&rows, s.ctor, &s.fields);
                            let mut nv: Vec<HPat> = s.fields.iter().map(|t| wild(*t)).collect();
                            nv.extend(v[1..].iter().cloned());
                            let mut ts = s.fields.clone();
                            ts.extend_from_slice(rest_tys);
                            if self.useful(spec, nv, &ts)? {
                                return Ok(true);
                            }
                        }
                        return Ok(false);
                    }
                }
                self.useful(Self::default_rows(&rows), v[1..].to_vec(), rest_tys)
            }
            None => {
                // a literal (int, string, range): it is useful unless an earlier row has the
                // same literal or a wildcard in this column
                let same = |p: &HPat| match (&p.kind, &v[0].kind) {
                    (HPatKind::Int(a), HPatKind::Int(b)) => a == b,
                    (HPatKind::Str(a), HPatKind::Str(b)) => a == b,
                    (HPatKind::Range(a, b), HPatKind::Range(c, d)) => a == c && b == d,
                    (HPatKind::Range(a, b), HPatKind::Int(x)) => a <= x && x <= b,
                    (_, _) => false,
                };
                let covering: Vec<Vec<HPat>> = rows
                    .iter()
                    .filter(|r| is_wild(&r[0]) || same(&r[0]))
                    .map(|r| r[1..].to_vec())
                    .collect();
                self.useful(covering, v[1..].to_vec(), rest_tys)
            }
        }
    }
}

const BUDGET: u32 = 20_000;

/// Are the unguarded `rows` exhaustive for a scrutinee of type `ty`?
pub fn check_exhaustive(tys: &Types<'_>, ty: Ty, rows: &[&HPat]) -> Outcome {
    let mut cx = Cx {
        tys,
        budget: BUDGET,
    };
    let matrix: Vec<Vec<HPat>> = rows.iter().map(|p| vec![(*p).clone()]).collect();
    match cx.witness(matrix, &[ty]) {
        Ok(None) => Outcome::Exhaustive,
        Ok(Some(w)) => Outcome::Missing(w.into_iter().next().unwrap_or_else(|| "_".into())),
        Err(()) => Outcome::TooComplex,
    }
}

/// Can `arm` match a value that none of the earlier unguarded `prior` patterns matches? `None`
/// when the check was too complex.
pub fn arm_is_useful(tys: &Types<'_>, ty: Ty, prior: &[&HPat], arm: &HPat) -> Option<bool> {
    let mut cx = Cx {
        tys,
        budget: BUDGET,
    };
    let matrix: Vec<Vec<HPat>> = prior.iter().map(|p| vec![(*p).clone()]).collect();
    cx.useful(matrix, vec![arm.clone()], &[ty]).ok()
}
