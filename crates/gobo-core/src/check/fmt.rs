//! String interpolation (L4h): `"{x}"` shows a value, `"{x:spec}"` shapes it.
//!
//! **Display.** `int`, `float`, `bool` and `string` as before; `Entity` as `5v1` (index and generation, like
//! Bevy); `Vec3` and the other math structs through their `to_string`; lists as `[1, 2]`, maps as `{a: 1}`,
//! sets as `{1, 2}`, options as `Some(3)` / `none`, enums as `Name::Variant` (`Name::Variant(1, 2)` with
//! a payload); every element shown the same way, recursively. A struct or enum that declares
//! `fn to_string(self) -> string` in an `impl` is shown by it. Anything else is E0152 with that hint.
//!
//! **Specs** (`{value:spec}`), parsed here at compile time (a bad one is E0156), applied by the VM's string ops:
//!
//! ```text
//! spec     := pattern | [[fill] align] ['+'] ['0'] [width] ['.' decimals] [type]
//! pattern  := '0'+ ['.' '0'+]     the proposal's form: `{hp:0.0}` is one decimal, `{n:000}` three digits
//! align    := '<' | '>' | '^'     numbers default to '>', everything else to '<'
//! type     := 'x' | 'X' | 'b' | 'o'      an int in base 16, 16 (upper case), 2 or 8
//! ```
//!
//! Width counts characters. `{x:.2}` and `{x:0.00}` both mean two decimals.
use super::*;

/// A parsed format spec.
#[derive(Clone, Debug, Default)]
pub(super) struct Spec {
    fill: Option<char>,
    /// 0 none, 1 left, 2 right, 3 centre
    align: u8,
    plus: bool,
    zero: bool,
    width: usize,
    prec: Option<usize>,
    ty: Option<char>,
}

impl Checker<'_> {
    /// Parse the text after the `:`.
    fn parse_spec(&mut self, s: &str, at: Span) -> Option<Spec> {
        let bad = |this: &mut Self, why: &str| {
            this.err(
                Diagnostic::error("E0156", format!("bad format spec `{s}`: {why}"), at).with_help(
                    "a spec is `0.0` (one decimal), `.2`, `>8` (right-aligned, 8 wide), `*^9` (centred, `*` fill), `+`, `04`, or `x` (hex)",
                ),
            );
            None
        };
        let mut sp = Spec::default();
        // the proposal's pattern form: only zeros and at most one dot
        if s.starts_with('0')
            && s.chars().all(|c| c == '0' || c == '.')
            && s.matches('.').count() <= 1
        {
            let (int, frac) = s.split_once('.').unwrap_or((s, ""));
            if s.contains('.') && frac.is_empty() {
                return bad(self, "nothing after the `.`");
            }
            sp.zero = true;
            sp.width = int.len();
            sp.prec = s.contains('.').then_some(frac.len());
            return Some(sp);
        }
        let c: Vec<char> = s.chars().collect();
        let is_align = |ch: char| matches!(ch, '<' | '>' | '^');
        let code = |ch: char| match ch {
            '<' => 1,
            '>' => 2,
            _ => 3,
        };
        let mut i = 0;
        if c.len() >= 2 && is_align(c[1]) {
            sp.fill = Some(c[0]);
            sp.align = code(c[1]);
            i = 2;
        } else if !c.is_empty() && is_align(c[0]) {
            sp.align = code(c[0]);
            i = 1;
        }
        if c.get(i) == Some(&'+') {
            sp.plus = true;
            i += 1;
        }
        if c.get(i) == Some(&'0') {
            sp.zero = true;
            i += 1;
        }
        let digits = |i: &mut usize| -> Option<usize> {
            let start = *i;
            while c.get(*i).is_some_and(|d| d.is_ascii_digit()) {
                *i += 1;
            }
            (*i > start).then(|| {
                c[start..*i]
                    .iter()
                    .collect::<String>()
                    .parse()
                    .unwrap_or(usize::MAX)
            })
        };
        if let Some(w) = digits(&mut i) {
            if w > 1000 {
                return bad(self, "the width is at most 1000");
            }
            sp.width = w;
        }
        if c.get(i) == Some(&'.') {
            i += 1;
            match digits(&mut i) {
                Some(p) if p <= 30 => sp.prec = Some(p),
                Some(_) => return bad(self, "at most 30 decimals"),
                None => return bad(self, "the number of decimals is missing after the `.`"),
            }
        }
        if let Some(&t) = c.get(i)
            && matches!(t, 'x' | 'X' | 'b' | 'o')
        {
            sp.ty = Some(t);
            i += 1;
        }
        if i < c.len() {
            return bad(self, "unexpected text");
        }
        if sp.width == 0 && sp.zero && sp.fill.is_none() {
            // a lone `0` flag with no width does nothing
            sp.zero = false;
        }
        Some(sp)
    }

    /// The text of `h` for an interpolation, shaped by `spec`.
    pub(super) fn display(&mut self, h: HExpr, at: Span, spec: Option<(&str, Span)>) -> HExpr {
        if h.ty == Ty::Error {
            return h;
        }
        let sp = match spec {
            Some((s, sp_at)) => match self.parse_spec(s, sp_at) {
                Some(p) => Some(p),
                None => return hx(Ty::Error, HKind::Error, at),
            },
            None => None,
        };
        let numeric = matches!(h.ty, Ty::Int | Ty::Float);
        if let Some(p) = &sp {
            let span = spec.map_or(at, |s| s.1);
            let problem = match h.ty {
                Ty::Float if p.ty.is_some() => Some("`x`, `X`, `b` and `o` are for ints"),
                Ty::Int if p.prec.is_some() => Some("decimals are for floats"),
                Ty::Float | Ty::Int => None,
                _ if p.prec.is_some() => Some("decimals are for floats"),
                _ if p.zero => Some("zero padding is for numbers: use a fill, `*>8`"),
                _ if p.plus => Some("`+` is for numbers"),
                _ if p.ty.is_some() => Some("`x`, `X`, `b` and `o` are for ints"),
                _ => None,
            };
            if let Some(why) = problem {
                let n = self.ty_name(h.ty);
                self.err(Diagnostic::error(
                    "E0156",
                    format!(
                        "format spec `{}` does not apply to a `{n}`: {why}",
                        spec.unwrap().0
                    ),
                    span,
                ));
                return hx(Ty::Error, HKind::Error, at);
            }
        }
        let plus = sp.as_ref().is_some_and(|p| p.plus);
        let body = if plus {
            // `+`: a sign in front of the non-negative numbers; the value is used twice
            let ty = h.ty;
            self.with_temp(h, at, |this, path_expr| {
                let v = this.expr(path_expr, None);
                let zero = if ty == Ty::Int {
                    hx(Ty::Int, HKind::Int(0), at)
                } else {
                    hx(Ty::Float, HKind::Float(0.0), at)
                };
                let cond = hx(
                    Ty::Bool,
                    HKind::Binary(BinOp::Ge, Box::new(v.clone()), Box::new(zero)),
                    at,
                );
                let shown = this.display_value(v, at, sp.as_ref());
                let signed = {
                    let i = this.intern("+");
                    let plus = hx(Ty::Str, HKind::Str(i), at);
                    hx(
                        Ty::Str,
                        HKind::Binary(BinOp::Add, Box::new(plus), Box::new(shown.clone())),
                        at,
                    )
                };
                hx(
                    Ty::Str,
                    HKind::If(Box::new(cond), Box::new(signed), Some(Box::new(shown))),
                    at,
                )
            })
        } else {
            self.display_value(h, at, sp.as_ref())
        };
        match sp {
            Some(p) if p.width > 0 => {
                let fill = if p.zero { '0' } else { p.fill.unwrap_or(' ') };
                let align = match p.align {
                    0 if numeric => 2,
                    0 => 1,
                    a => a,
                };
                let packed = (fill as i64)
                    | (align as i64) << 21
                    | (p.zero as i64) << 23
                    | (p.width as i64) << 24;
                hx(
                    Ty::Str,
                    HKind::StrOp(StrFn::Pad, vec![body, hx(Ty::Int, HKind::Int(packed), at)]),
                    at,
                )
            }
            _ => body,
        }
    }

    /// The text of one value, with decimals or a radix from the spec (no padding, no sign).
    pub(super) fn display_value(&mut self, h: HExpr, at: Span, spec: Option<&Spec>) -> HExpr {
        let str_ty = Ty::Str;
        match h.ty {
            Ty::Str | Ty::Error => h,
            Ty::Int => match spec.and_then(|s| s.ty) {
                Some(t) => {
                    let kind = match t {
                        'x' => 0,
                        'X' => 1,
                        'b' => 2,
                        _ => 3,
                    };
                    hx(str_ty, HKind::StrOp(StrFn::Radix(kind), vec![h]), at)
                }
                None => hx(str_ty, HKind::ToStr(Box::new(h)), at),
            },
            Ty::Float => match spec.and_then(|s| s.prec) {
                Some(d) => hx(
                    str_ty,
                    HKind::StrOp(StrFn::Fixed, vec![h, hx(Ty::Int, HKind::Int(d as i64), at)]),
                    at,
                ),
                None => hx(str_ty, HKind::ToStr(Box::new(h)), at),
            },
            Ty::Bool => hx(str_ty, HKind::ToStr(Box::new(h)), at),
            Ty::Entity => {
                // `index v generation`: the host's handle is `generation << 32 | index`
                let word = HExpr {
                    ty: Ty::Int,
                    kind: h.kind,
                    span: h.span,
                };
                let l = self.hidden("$e", Ty::Int, false);
                let le = || hx(Ty::Int, HKind::Local(l), at);
                let part = |op: BinOp| {
                    let r = hx(
                        Ty::Int,
                        HKind::Binary(
                            op,
                            Box::new(le()),
                            Box::new(hx(Ty::Int, HKind::Int(1i64 << 32), at)),
                        ),
                        at,
                    );
                    hx(str_ty, HKind::ToStr(Box::new(r)), at)
                };
                let v = self.intern("v");
                let concat = |a: HExpr, b: HExpr| {
                    hx(
                        str_ty,
                        HKind::Binary(BinOp::Add, Box::new(a), Box::new(b)),
                        at,
                    )
                };
                let text = concat(
                    concat(part(BinOp::Rem), hx(str_ty, HKind::Str(v), at)),
                    part(BinOp::Div),
                );
                hx(
                    str_ty,
                    HKind::Block(vec![HStmt::Let(l, word)], Some(Box::new(text))),
                    at,
                )
            }
            Ty::List(_) => self.display_via(h, "fmt__list", at),
            Ty::Opt(_) => self.display_via(h, "fmt__opt", at),
            Ty::Map(_) => self.display_via(h, "fmt__map", at),
            Ty::Set(_) => self.display_via(h, "fmt__set", at),
            Ty::Enum(en) => {
                if self.has_to_string(h.ty) {
                    return self.display_via(h, "to_string", at);
                }
                self.display_enum(h, en, at)
            }
            _ => {
                if self.has_to_string(h.ty) {
                    return self.display_via(h, "to_string", at);
                }
                let n = self.ty_name(h.ty);
                self.err(
                    Diagnostic::error(
                        "E0152",
                        format!("cannot interpolate a value of type `{n}`"),
                        h.span,
                    )
                    .with_help(format!(
                        "`int`, `float`, `bool`, `string`, `Entity`, lists, maps, sets, options and enums can appear in `{{..}}`; for `{n}` write `impl {n} {{ fn to_string(self) -> string {{ .. }} }}`"
                    )),
                );
                hx(Ty::Error, HKind::Error, at)
            }
        }
    }

    /// Does the type have a `to_string` method (an `impl`)?
    fn has_to_string(&self, ty: Ty) -> bool {
        self.type_key(ty).is_some_and(|k| {
            let name = format!("{k}::to_string");
            self.fn_ids.contains_key(&name) || self.generic_ref(&name).is_some()
        })
    }

    /// Bind `h` to a hidden local `$disp` and check `body` (which may mention it), as a block.
    pub(super) fn with_temp(
        &mut self,
        h: HExpr,
        at: Span,
        body: impl FnOnce(&mut Self, &ast::Expr) -> HExpr,
    ) -> HExpr {
        let mark = self.scope.len();
        let l = self.declare("$disp", h.ty, false, at);
        let path = ast::Expr {
            kind: ExprKind::Path("$disp".to_string()),
            span: at,
        };
        let out = body(self, &path);
        self.scope.truncate(mark);
        let ty = out.ty;
        hx(
            ty,
            HKind::Block(vec![HStmt::Let(l, h)], Some(Box::new(out))),
            at,
        )
    }

    /// `h` shown by the prelude helper `fmt__list(h)` (a generic function: it shows every element
    /// with this same interpolation), or by `h.to_string()`.
    fn display_via(&mut self, h: HExpr, helper: &str, at: Span) -> HExpr {
        self.with_temp(h, at, |this, path| {
            let call = if helper == "to_string" {
                ast::Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(ast::Expr {
                            kind: ExprKind::Field(
                                Box::new(path.clone()),
                                ast::Ident {
                                    name: "to_string".to_string(),
                                    span: at,
                                },
                            ),
                            span: at,
                        }),
                        args: vec![],
                    },
                    span: at,
                }
            } else {
                ast::Expr {
                    kind: ExprKind::Call {
                        callee: Box::new(ast::Expr {
                            kind: ExprKind::Path(helper.to_string()),
                            span: at,
                        }),
                        args: vec![ast::Arg {
                            var: false,
                            expr: path.clone(),
                        }],
                    },
                    span: at,
                }
            };
            let r = this.expr(&call, Some(Ty::Str));
            this.coerce(r, Ty::Str, "interpolated value")
        })
    }

    /// `Name::Variant` or `Name::Variant(a, b)`: a `match` over the variants whose arms bind the payload.
    fn display_enum(&mut self, h: HExpr, en: u32, at: Span) -> HExpr {
        let info = self.tab.enums[en as usize].clone();
        let is_result = info.result.is_some();
        let mut arms = Vec::new();
        for (vi, v) in info.variants.iter().enumerate() {
            let label = if is_result {
                v.name.clone()
            } else {
                format!("{}::{}", info.name, v.name)
            };
            let mut subs = Vec::new();
            let mut locals = Vec::new();
            for f in &v.fields {
                let l = self.hidden("$f", f.ty, false);
                locals.push((l, f.ty));
                subs.push(HPat {
                    ty: f.ty,
                    kind: HPatKind::Bind(l),
                    span: at,
                });
            }
            let lit = |this: &mut Self, s: &str| {
                let i = this.intern(s);
                hx(Ty::Str, HKind::Str(i), at)
            };
            let cat = |a: HExpr, b: HExpr| {
                hx(
                    Ty::Str,
                    HKind::Binary(BinOp::Add, Box::new(a), Box::new(b)),
                    at,
                )
            };
            let mut body = lit(self, &label);
            if !locals.is_empty() {
                body = cat(body, lit(self, if v.named { " { " } else { "(" }));
                for (k, (l, t)) in locals.iter().enumerate() {
                    if k > 0 {
                        body = cat(body, lit(self, ", "));
                    }
                    if v.named {
                        body = cat(body, lit(self, &format!("{}: ", v.fields[k].name)));
                    }
                    let shown = self.display_value(hx(*t, HKind::Local(*l), at), at, None);
                    if shown.ty == Ty::Error {
                        return shown;
                    }
                    body = cat(body, shown);
                }
                body = cat(body, lit(self, if v.named { " }" } else { ")" }));
            }
            arms.push(HArm {
                pat: HPat {
                    ty: h.ty,
                    kind: HPatKind::Variant {
                        en,
                        variant: vi as u16,
                        subs,
                    },
                    span: at,
                },
                guard: None,
                body,
            });
        }
        hx(
            Ty::Str,
            HKind::Match {
                scrut: Box::new(h),
                arms,
            },
            at,
        )
    }
}
