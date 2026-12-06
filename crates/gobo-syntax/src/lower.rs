//! Lowering from the lossless tree to the AST. Written against the hand-rolled tree's cursor
//! API: its length and shape are the "ergonomics" data point of the lossless-tree spike.
use crate::ast::*;
use crate::green::{Node, SyntaxTree};
use crate::{Diagnostic, Span, SyntaxKind as K};

pub fn lower(tree: &SyntaxTree, diags: &mut Vec<Diagnostic>) -> Module {
    let mut cx = Cx { diags };
    let mut items = Vec::new();
    for n in tree.root().child_nodes() {
        match n.kind() {
            K::FnDef => items.push(Item::Fn(cx.fn_decl(n))),
            K::StructDef => items.push(Item::Struct(cx.struct_decl(n, false))),
            K::DataDef => items.push(Item::Struct(cx.struct_decl(n, true))),
            K::ValidateDef => items.push(Item::Validate(cx.validate_decl(n))),
            _ => {}
        }
    }
    Module { items }
}

struct Cx<'d> {
    diags: &'d mut Vec<Diagnostic>,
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

fn first_non_trivia(n: Node<'_>) -> Span {
    n.child_tokens().next().map_or(n.span(), |t| t.span())
}

impl Cx<'_> {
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

    fn attrs(&mut self, n: Node<'_>) -> Vec<Attr> {
        n.child_nodes()
            .filter(|c| c.kind() == K::Attr)
            .filter_map(|a| {
                let name = a
                    .child_tokens()
                    .find(|t| t.kind() == K::Ident || t.kind().is_keyword())?;
                let args = a.child_node(K::ArgList).map_or_else(Vec::new, |al| {
                    al.child_nodes()
                        .filter(|x| x.kind() == K::Arg)
                        .filter_map(|x| x.child_nodes().next())
                        .map(|e| self.expr(e))
                        .collect()
                });
                Some(Attr {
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
                params.push(Param {
                    var: p.child_token(K::VarKw).is_some(),
                    name: ident(p),
                    ty: p
                        .child_nodes()
                        .next()
                        .map_or_else(|| err_ty(p), |t| self.ty(t)),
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
        FnDecl {
            name: ident(n),
            params,
            ret,
            body,
            span: trimmed(n),
            attrs: self.attrs(n),
            doc: doc_of(n),
        }
    }

    fn ty(&mut self, n: Node<'_>) -> TypeExpr {
        let span = trimmed(n);
        let kind = match n.kind() {
            K::TypeRef => match n.child_token(K::Ident) {
                Some(t) if n.child_token(K::Lt).is_some() => TypeKind::Generic(
                    t.text().to_string(),
                    n.child_nodes().map(|c| self.ty(c)).collect(),
                ),
                Some(t) => TypeKind::Named(t.text().to_string()),
                None if n.child_token(K::LParen).is_some() => TypeKind::Unit,
                None => TypeKind::Error,
            },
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
        let mut stmts = Vec::new();
        let mut tail = None;
        let items: Vec<Node<'_>> = n.child_nodes().collect();
        for (i, s) in items.iter().enumerate() {
            let last = i + 1 == items.len();
            match s.kind() {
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
        Block {
            stmts,
            tail,
            span: trimmed(n),
        }
    }

    fn expr(&mut self, n: Node<'_>) -> Expr {
        let span = trimmed(n);
        let nodes = || n.child_nodes();
        let kind = match n.kind() {
            K::LiteralExpr => self.literal(n),
            K::PathExpr => ExprKind::Path(ident(n).name),
            K::ParenExpr => {
                return match nodes().next() {
                    Some(inner) => Expr {
                        span,
                        ..self.expr(inner)
                    },
                    None => err_expr(n),
                };
            }
            K::UnaryExpr => {
                let op = match n.child_tokens().next().map(|t| t.kind()) {
                    Some(K::NotKw) => UnOp::Not,
                    _ => UnOp::Neg,
                };
                match nodes().next() {
                    Some(e) => ExprKind::Unary(op, Box::new(self.expr(e))),
                    None => ExprKind::Error,
                }
            }
            K::BinExpr => {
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
            K::AssignExpr => {
                let op = match n.child_tokens().next().map(|t| t.kind()) {
                    Some(K::PlusEq) => Some(BinOp::Add),
                    Some(K::MinusEq) => Some(BinOp::Sub),
                    Some(K::StarEq) => Some(BinOp::Mul),
                    Some(K::SlashEq) => Some(BinOp::Div),
                    _ => None,
                };
                let mut it = nodes();
                match (it.next(), it.next()) {
                    (Some(l), Some(r)) => ExprKind::Assign {
                        op,
                        lhs: Box::new(self.expr(l)),
                        rhs: Box::new(self.expr(r)),
                    },
                    _ => ExprKind::Error,
                }
            }
            K::CallExpr => {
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
            K::FieldExpr => match nodes().next() {
                Some(b) => ExprKind::Field(Box::new(self.expr(b)), ident(n)),
                None => ExprKind::Error,
            },
            K::IndexExpr => {
                let mut it = nodes();
                match (it.next(), it.next()) {
                    (Some(b), Some(i)) => {
                        ExprKind::Index(Box::new(self.expr(b)), Box::new(self.expr(i)))
                    }
                    _ => ExprKind::Error,
                }
            }
            K::CastExpr => {
                let mut it = nodes();
                match (it.next(), it.next()) {
                    (Some(b), Some(t)) => ExprKind::Cast(Box::new(self.expr(b)), self.ty(t)),
                    _ => ExprKind::Error,
                }
            }
            K::IfExpr if n.child_node(K::LetCond).is_some() => {
                let lc = n.child_node(K::LetCond).unwrap();
                let idents: Vec<_> = lc.child_tokens().filter(|t| t.kind() == K::Ident).collect();
                let scrut = lc.child_nodes().next();
                let then = n.child_nodes().find(|b| b.kind() == K::Block);
                let els = n
                    .child_node(K::ElseBranch)
                    .and_then(|e| e.child_nodes().next());
                match (idents.get(1), scrut, then) {
                    (Some(name), Some(s), Some(t)) => {
                        if idents[0].text() != "Some" {
                            self.diags.push(
                                Diagnostic::error(
                                    "E0014",
                                    "only `Some(name)` patterns are supported in `if let`",
                                    idents[0].span(),
                                )
                                .with_help("write `if let Some(x) = value { .. }`"),
                            );
                        }
                        ExprKind::IfLet {
                            name: Ident {
                                name: name.text().to_string(),
                                span: name.span(),
                            },
                            scrut: Box::new(self.expr(s)),
                            then: self.block(t),
                            els: els.map(|e| Box::new(self.expr(e))),
                        }
                    }
                    _ => ExprKind::Error,
                }
            }
            K::IfExpr => {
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
            K::WhileExpr => {
                let mut it = nodes();
                match (it.next(), it.next().filter(|b| b.kind() == K::Block)) {
                    (Some(c), Some(b)) => ExprKind::While {
                        cond: Box::new(self.expr(c)),
                        body: self.block(b),
                    },
                    _ => ExprKind::Error,
                }
            }
            K::ForExpr => {
                let mut it = nodes();
                match (it.next(), it.next().filter(|b| b.kind() == K::Block)) {
                    (Some(i), Some(b)) => ExprKind::For {
                        var: ident(n),
                        iter: Box::new(self.expr(i)),
                        body: self.block(b),
                    },
                    _ => ExprKind::Error,
                }
            }
            K::RangeExpr => {
                let mut it = nodes();
                match (it.next(), it.next()) {
                    (Some(lo), Some(hi)) => {
                        ExprKind::Range(Box::new(self.expr(lo)), Box::new(self.expr(hi)))
                    }
                    _ => ExprKind::Error,
                }
            }
            K::InterpExpr => {
                let mut parts = Vec::new();
                for c in n.children() {
                    if c.is_token() {
                        let t = c.text();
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
            K::ReturnExpr => ExprKind::Return(nodes().next().map(|e| Box::new(self.expr(e)))),
            K::Block => ExprKind::Block(self.block(n)),
            K::StructLit => {
                let fields = nodes()
                    .filter(|f| f.kind() == K::StructLitField)
                    .filter_map(|f| {
                        let v = f.child_nodes().next()?;
                        Some((ident(f), self.expr(v)))
                    })
                    .collect();
                ExprKind::StructLit {
                    name: ident(n),
                    fields,
                }
            }
            K::ListExpr => ExprKind::List(nodes().map(|e| self.expr(e)).collect()),
            _ => ExprKind::Error,
        };
        Expr { kind, span }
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
/// node that is open when it is flushed).
fn trimmed(n: Node<'_>) -> Span {
    let mut it = n.children().filter(|c| !c.kind().is_trivia());
    let first = it.next();
    let last = n.children().filter(|c| !c.kind().is_trivia()).last();
    match (first, last) {
        (Some(f), Some(l)) => Span::new(trim_start(f), trim_end(l)),
        _ => first_non_trivia(n),
    }
}

fn trim_start(n: Node<'_>) -> u32 {
    if n.is_token() {
        n.span().start
    } else {
        trimmed(n).start
    }
}
fn trim_end(n: Node<'_>) -> u32 {
    if n.is_token() {
        n.span().end
    } else {
        trimmed(n).end
    }
}

fn is_type(k: K) -> bool {
    matches!(k, K::TypeRef | K::ListType | K::OptionType)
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
