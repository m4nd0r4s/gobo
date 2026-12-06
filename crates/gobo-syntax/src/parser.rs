//! Event-based recursive-descent / Pratt parser. It never fails: it always produces a complete
//! event stream (so a tree) plus diagnostics, recovering at statement and item boundaries.
//!
//! Gobo statements end at newlines (or `;`); an infix or postfix operator on the next line does
//! **not** continue the expression, an operator at the end of a line does.

use crate::lexer::{Token, lex};
use crate::{Diagnostic, Span, SyntaxKind, SyntaxKind as K};

/// Maximum nesting of blocks and expressions (a compiler-DoS limit, see proposal §9).
pub const MAX_DEPTH: u32 = 64;
/// Maximum length of a left-nested chain (`a + b + c ...`, `a.b.c ...`, `f(x)(y) ...`).
pub const MAX_CHAIN: u32 = 256;

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Start(SyntaxKind),
    Finish,
    /// Index into the full token vector (trivia included).
    Token(u32),
}

/// Receives the finished tree as a stream; implemented by every tree representation.
pub trait TreeSink {
    /// The exact number of entries (nodes plus tokens) that will follow; a hint.
    fn reserve(&mut self, _entries: usize) {}
    fn start_node(&mut self, kind: SyntaxKind);
    fn token(&mut self, kind: SyntaxKind, text: &str);
    fn finish_node(&mut self);
}

pub struct Parse {
    pub tokens: Vec<Token>,
    pub events: Vec<Event>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Parse {
    /// Replay the events into a tree, interleaving the trivia tokens (whitespace, newlines,
    /// comments) so that the tree covers every byte of the source.
    pub fn build<S: TreeSink>(&self, src: &str, sink: &mut S) {
        let nodes = self
            .events
            .iter()
            .filter(|e| matches!(e, Event::Start(_)))
            .count();
        sink.reserve(nodes + self.tokens.len().saturating_sub(1));
        let mut next = 0usize; // next token not yet emitted
        let last = self.events.len().saturating_sub(1);
        for (n, ev) in self.events.iter().enumerate() {
            match *ev {
                Event::Start(k) => sink.start_node(k),
                Event::Finish => {
                    if n == last {
                        // the root closes last: the trailing trivia belongs inside it
                        while next < self.tokens.len() {
                            let t = &self.tokens[next];
                            if t.kind != K::Eof {
                                sink.token(t.kind, t.span.text(src));
                            }
                            next += 1;
                        }
                    }
                    // Trivia policy: a comment on the same line as the token that ends the
                    // outermost node closing here is that node's trailing comment; every other
                    // comment (a line of its own) is the leading trivia of the item that follows.
                    if n != last && !matches!(self.events.get(n + 1), Some(Event::Finish)) {
                        let k = |j: usize| self.tokens.get(j).map(|t| t.kind);
                        let take = match (k(next), k(next + 1)) {
                            (Some(K::Whitespace), Some(K::Comment)) => 2,
                            (Some(K::Comment), _) => 1,
                            _ => 0,
                        };
                        for _ in 0..take {
                            let t = &self.tokens[next];
                            sink.token(t.kind, t.span.text(src));
                            next += 1;
                        }
                    }
                    sink.finish_node();
                }
                Event::Token(i) => {
                    let i = i as usize;
                    while next < i {
                        let t = &self.tokens[next];
                        sink.token(t.kind, t.span.text(src));
                        next += 1;
                    }
                    let t = &self.tokens[i];
                    sink.token(t.kind, t.span.text(src));
                    next = i + 1;
                }
            }
        }
    }
}

pub fn parse(src: &str) -> Parse {
    let mut diagnostics = Vec::new();
    let tokens = lex(src, &mut diagnostics);
    let sig: Vec<u32> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.kind.is_trivia())
        .map(|(i, _)| i as u32)
        .collect();
    let mut p = Parser {
        src,
        tokens: &tokens,
        sig,
        pos: 0,
        events: Vec::with_capacity(tokens.len() * 2),
        diags: diagnostics,
        no_struct: false,
        depth: 0,
    };
    p.root();
    let (events, diagnostics) = (p.events, p.diags);
    Parse {
        tokens,
        events,
        diagnostics,
    }
}

struct Parser<'a> {
    src: &'a str,
    tokens: &'a [Token],
    sig: Vec<u32>,
    pos: usize,
    events: Vec<Event>,
    diags: Vec<Diagnostic>,
    /// Struct literals are not allowed (`if a < B { .. }`).
    no_struct: bool,
    depth: u32,
}

fn describe(k: SyntaxKind) -> &'static str {
    match k {
        K::Ident => "an identifier",
        K::IntLit | K::FloatLit => "a number",
        K::StringLit | K::StrBegin => "a string",
        K::Eof => "the end of the file",
        K::LParen => "`(`",
        K::RParen => "`)`",
        K::LBrace => "`{`",
        K::RBrace => "`}`",
        K::LBracket => "`[`",
        K::RBracket => "`]`",
        K::Comma => "`,`",
        K::Colon => "`:`",
        K::Semi => "`;`",
        K::Dot => "`.`",
        K::Arrow => "`->`",
        K::Eq => "`=`",
        K::FnKw => "`fn`",
        K::LetKw => "`let`",
        K::VarKw => "`var`",
        K::IfKw => "`if`",
        K::ElseKw => "`else`",
        K::WhileKw => "`while`",
        K::ReturnKw => "`return`",
        K::StructKw => "`struct`",
        K::ErrorToken => "an unknown character",
        _ => "a symbol",
    }
}

impl<'a> Parser<'a> {
    // ---- token access -------------------------------------------------------------------

    fn tok(&self, n: usize) -> Token {
        let i = (self.pos + n).min(self.sig.len() - 1);
        self.tokens[self.sig[i] as usize]
    }
    fn cur(&self) -> SyntaxKind {
        self.tok(0).kind
    }
    fn nl_before(&self) -> bool {
        self.tok(0).nl_before
    }
    fn at(&self, k: SyntaxKind) -> bool {
        self.cur() == k
    }
    fn at_eof(&self) -> bool {
        self.cur() == K::Eof
    }
    fn text(&self) -> &'a str {
        self.tok(0).span.text(self.src)
    }
    fn bump(&mut self) {
        if self.at_eof() {
            return;
        }
        self.events.push(Event::Token(self.sig[self.pos]));
        self.pos += 1;
    }
    fn eat(&mut self, k: SyntaxKind) -> bool {
        if self.at(k) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn prev_end(&self) -> u32 {
        if self.pos == 0 {
            0
        } else {
            self.tokens[self.sig[self.pos - 1] as usize].span.end
        }
    }

    // ---- events -------------------------------------------------------------------------

    fn start(&mut self, k: SyntaxKind) {
        self.events.push(Event::Start(k));
    }
    fn finish(&mut self) {
        self.events.push(Event::Finish);
    }
    fn checkpoint(&self) -> usize {
        self.events.len()
    }
    fn start_at(&mut self, cp: usize, k: SyntaxKind) {
        self.events.insert(cp, Event::Start(k));
    }

    // ---- diagnostics --------------------------------------------------------------------

    /// Span to blame for "expected X": the current token, or the spot right after the previous
    /// token when the current one is on a new line (the thing is missing, not wrong).
    fn expect_span(&self) -> Span {
        let t = self.tok(0);
        if t.nl_before || t.kind == K::Eof {
            let e = self.prev_end();
            Span::new(e, e + 1)
        } else {
            t.span
        }
    }
    fn error_here(&mut self, code: &'static str, msg: String) {
        let span = self.expect_span();
        self.diags.push(Diagnostic::error(code, msg, span));
    }
    fn expect(&mut self, k: SyntaxKind, what: &str) -> bool {
        if self.eat(k) {
            return true;
        }
        let found = describe(self.cur());
        let span = self.expect_span();
        let mut d = Diagnostic::error("E0002", format!("expected {what}, found {found}"), span);
        if matches!(k, K::RBrace | K::RParen | K::RBracket) {
            d = d.with_help(format!("a {what} is missing; check the matching opener"));
        }
        self.diags.push(d);
        false
    }

    fn enter(&mut self) -> bool {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let span = self.tok(0).span;
            self.diags.push(
                Diagnostic::error("E0010", "nesting is too deep", span).with_help(format!(
                    "the limit is {MAX_DEPTH} nested blocks or expressions"
                )),
            );
            false
        } else {
            true
        }
    }
    fn leave(&mut self) {
        self.depth -= 1;
    }

    // ---- items --------------------------------------------------------------------------

    fn root(&mut self) {
        self.start(K::Root);
        while !self.at_eof() {
            let before = self.pos;
            self.item();
            if self.pos == before {
                self.err_bump("unexpected token");
            }
        }
        self.finish();
    }

    /// One top-level item, with the attributes in front of it inside its node.
    fn item(&mut self) {
        let cp = self.checkpoint();
        self.attrs();
        match self.cur() {
            K::FnKw => {
                self.start_at(cp, K::FnDef);
                self.fn_def_inner();
                self.finish();
            }
            K::StructKw => {
                self.start_at(cp, K::StructDef);
                self.struct_inner();
                self.finish();
            }
            K::DataKw => {
                self.start_at(cp, K::DataDef);
                self.struct_inner();
                self.finish();
            }
            K::ValidateKw => {
                self.start_at(cp, K::ValidateDef);
                self.validate_inner();
                self.finish();
            }
            _ => {
                if self.checkpoint() != cp {
                    // attributes with nothing to attach to
                    self.error_here(
                        "E0016",
                        "attributes must be followed by an item or a field".into(),
                    );
                }
                self.recover_item();
            }
        }
    }

    /// `@name` or `@name(arg, ...)`, zero or more.
    fn attrs(&mut self) {
        while self.at(K::At) {
            self.start(K::Attr);
            self.bump();
            if !self.eat_ident_like() {
                self.error_here("E0017", "expected an attribute name after `@`".into());
            }
            if self.at(K::LParen) && !self.nl_before() {
                self.arg_list();
            }
            self.finish();
        }
    }

    /// Attribute names may be keywords too (`@export` is not one, but `@data` could be).
    fn eat_ident_like(&mut self) -> bool {
        if self.at(K::Ident) || self.cur().is_keyword() {
            self.bump();
            true
        } else {
            false
        }
    }

    fn recover_item(&mut self) {
        let found = describe(self.cur());
        let span = self.tok(0).span;
        self.diags.push(
            Diagnostic::error(
                "E0003",
                format!("expected `fn`, `struct`, `data` or `validate`, found {found}"),
                span,
            )
            .with_help(
                "only functions, structs, data types and validators can appear at the top level",
            ),
        );
        self.start(K::ErrorNode);
        self.bump();
        while !self.at_eof()
            && !(matches!(
                self.cur(),
                K::FnKw | K::StructKw | K::DataKw | K::ValidateKw | K::At
            ) && self.nl_before())
        {
            self.bump();
        }
        self.finish();
    }

    fn err_bump(&mut self, _why: &str) {
        self.start(K::ErrorNode);
        self.bump();
        self.finish();
    }

    fn struct_inner(&mut self) {
        self.bump(); // `struct` or `data`
        self.expect(K::Ident, "a type name");
        if self.expect(K::LBrace, "`{`") {
            while !self.at(K::RBrace) && !self.at_eof() {
                let before = self.pos;
                if self.at(K::FnKw)
                    || self.at(K::StructKw)
                    || self.at(K::DataKw)
                    || self.at(K::ValidateKw)
                {
                    break; // an unclosed type: let the item loop recover
                }
                self.field_def();
                if self.pos == before {
                    self.err_bump("unexpected token");
                }
            }
            self.expect(K::RBrace, "`}` to close the type");
        }
    }

    fn field_def(&mut self) {
        let cp = self.checkpoint();
        self.attrs();
        self.start_at(cp, K::FieldDef);
        self.eat(K::ExportKw);
        if self.expect(K::Ident, "a field name") && self.expect(K::Colon, "`:` and a type") {
            self.ty();
            if self.at(K::Eq) && !self.nl_before() {
                self.start(K::DefaultValue);
                self.bump();
                self.expr(0);
                self.finish();
            }
        }
        if !self.eat(K::Comma) && !self.at(K::RBrace) && !self.nl_before() {
            self.error_here(
                "E0004",
                format!(
                    "expected `,` or a newline after the field, found {}",
                    describe(self.cur())
                ),
            );
        }
        self.finish();
    }

    /// `validate Type(self) -> [Problem] { ... }`
    fn validate_inner(&mut self) {
        self.bump();
        self.expect(K::Ident, "the type to validate");
        if self.expect(K::LParen, "`(`") {
            self.expect(K::Ident, "the name of the value (`self`)");
            self.expect(K::RParen, "`)`");
        }
        if self.at(K::Arrow) {
            self.start(K::RetType);
            self.bump();
            self.ty();
            self.finish();
        }
        if self.at(K::LBrace) {
            self.block();
        } else {
            self.error_here(
                "E0002",
                format!(
                    "expected `{{` to start the validator body, found {}",
                    describe(self.cur())
                ),
            );
        }
    }

    fn fn_def_inner(&mut self) {
        self.bump();
        self.expect(K::Ident, "a function name");
        self.param_list();
        if self.at(K::Arrow) {
            self.start(K::RetType);
            self.bump();
            self.ty();
            self.finish();
        }
        if self.at(K::LBrace) {
            self.block();
        } else {
            self.error_here(
                "E0002",
                format!(
                    "expected `{{` to start the function body, found {}",
                    describe(self.cur())
                ),
            );
        }
    }

    fn param_list(&mut self) {
        self.start(K::ParamList);
        if self.expect(K::LParen, "`(`") {
            while !self.at(K::RParen) && !self.at_eof() && !self.at(K::LBrace) {
                let before = self.pos;
                self.param();
                if !self.eat(K::Comma) {
                    break;
                }
                if self.pos == before {
                    break;
                }
            }
            self.expect(K::RParen, "`)` to close the parameter list");
        }
        self.finish();
    }

    fn param(&mut self) {
        self.start(K::Param);
        self.eat(K::VarKw);
        if self.expect(K::Ident, "a parameter name") && self.expect(K::Colon, "`:` and a type") {
            self.ty();
        }
        self.finish();
    }

    fn ty(&mut self) {
        if !self.enter() {
            // too deep (`[[[[...`): consume a token so the caller makes progress, then unwind
            if !self.at_eof() && !matches!(self.cur(), K::RBrace | K::RBracket | K::RParen) {
                self.err_bump("too deep");
            }
            self.leave();
            return;
        }
        self.ty_inner();
        self.leave();
    }

    fn ty_inner(&mut self) {
        let cp = self.checkpoint();
        self.ty_atom();
        // `T?` (and `T??`, which the lexer reads as one token); each `?` nests one node deeper,
        // so the number of them is limited like every other nesting
        let mut wraps = 0u32;
        loop {
            wraps += 1;
            if wraps > 16 && matches!(self.cur(), K::Question | K::QuestionQuestion) {
                let span = self.tok(0).span;
                self.diags.push(
                    Diagnostic::error("E0010", "too many `?` after a type", span)
                        .with_help("an option of an option is not supported; use one `?`"),
                );
                while matches!(self.cur(), K::Question | K::QuestionQuestion) {
                    self.bump();
                }
                break;
            }
            match self.cur() {
                K::Question if !self.nl_before() => {
                    self.start_at(cp, K::OptionType);
                    self.bump();
                    self.finish();
                }
                K::QuestionQuestion if !self.nl_before() => {
                    self.start_at(cp, K::OptionType);
                    self.start_at(cp + 1, K::OptionType);
                    self.bump();
                    self.finish();
                    self.finish();
                }
                _ => break,
            }
        }
    }

    fn ty_atom(&mut self) {
        match self.cur() {
            K::Ident => {
                self.start(K::TypeRef);
                self.bump();
                if self.at(K::Lt) && !self.nl_before() {
                    // `Asset<Audio>`: type arguments
                    self.bump();
                    while !self.at(K::Gt) && !self.at_eof() {
                        let before = self.pos;
                        self.ty();
                        if !self.eat(K::Comma) || self.pos == before {
                            break;
                        }
                    }
                    self.expect(K::Gt, "`>` to close the type arguments");
                }
                self.finish();
            }
            K::LParen => {
                self.start(K::TypeRef);
                self.bump();
                self.expect(K::RParen, "`)` (the unit type is `()`)");
                self.finish();
            }
            K::LBracket => {
                self.start(K::ListType);
                self.bump();
                self.ty();
                self.expect(K::RBracket, "`]`");
                self.finish();
            }
            other => {
                self.error_here(
                    "E0005",
                    format!("expected a type, found {}", describe(other)),
                );
            }
        }
    }

    // ---- statements ---------------------------------------------------------------------

    fn block(&mut self) {
        self.start(K::Block);
        self.bump(); // `{`
        let saved = std::mem::replace(&mut self.no_struct, false);
        if self.enter() {
            while !self.at(K::RBrace) && !self.at_eof() {
                if matches!(self.cur(), K::FnKw | K::StructKw) {
                    break; // an unclosed block: let the item loop recover
                }
                let before = self.pos;
                self.stmt();
                if self.pos == before {
                    self.err_bump("unexpected token");
                }
            }
        } else {
            // too deep: swallow to the matching brace without recursing
            let mut open = 1;
            while !self.at_eof() && open > 0 {
                match self.cur() {
                    K::LBrace => open += 1,
                    K::RBrace => {
                        open -= 1;
                        if open == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                self.bump();
            }
        }
        self.leave();
        self.no_struct = saved;
        self.expect(K::RBrace, "`}` to close the block");
        self.finish();
    }

    fn stmt(&mut self) {
        match self.cur() {
            K::LetKw | K::VarKw => self.let_stmt(),
            K::RParen | K::RBracket => {
                let found = describe(self.cur());
                let span = self.tok(0).span;
                self.diags.push(Diagnostic::error(
                    "E0006",
                    format!("unexpected {found}"),
                    span,
                ));
                self.err_bump("unexpected closer");
            }
            _ => {
                self.start(K::ExprStmt);
                self.assign_or_expr();
                self.eat(K::Semi);
                self.end_of_stmt();
                self.finish();
            }
        }
    }

    fn let_stmt(&mut self) {
        self.start(K::LetStmt);
        self.bump();
        if self.expect(K::Ident, "a variable name") {
            if self.eat(K::Colon) {
                self.ty();
            }
            if self.expect(K::Eq, "`=` and an initial value") {
                self.expr(0);
            }
        }
        self.eat(K::Semi);
        self.end_of_stmt();
        self.finish();
    }

    /// A statement must be followed by a newline, `;` (consumed by the caller), or a `}`.
    fn end_of_stmt(&mut self) {
        let semi_before =
            self.pos > 0 && self.tokens[self.sig[self.pos - 1] as usize].kind == K::Semi;
        if semi_before || self.at(K::RBrace) || self.at_eof() || self.nl_before() {
            return;
        }
        let found = describe(self.cur());
        let span = self.tok(0).span;
        self.diags.push(
            Diagnostic::error(
                "E0004",
                format!("expected a newline or `;` after the statement, found {found}"),
                span,
            )
            .with_help(
                "statements end at the end of the line; put the next statement on its own line",
            ),
        );
    }

    fn assign_or_expr(&mut self) {
        let cp = self.checkpoint();
        self.expr(0);
        if !self.nl_before()
            && matches!(
                self.cur(),
                K::Eq | K::PlusEq | K::MinusEq | K::StarEq | K::SlashEq
            )
        {
            self.start_at(cp, K::AssignExpr);
            self.bump();
            self.expr(0);
            self.finish();
        }
    }

    // ---- expressions --------------------------------------------------------------------

    fn expr(&mut self, min_bp: u8) {
        if !self.enter() {
            // too deep: consume one token so the caller makes progress, then unwind
            if !self.at_eof() && !self.at(K::RBrace) {
                self.err_bump("too deep");
            }
            self.leave();
            return;
        }
        self.expr_inner(min_bp);
        self.leave();
    }

    fn expr_inner(&mut self, min_bp: u8) {
        let cp = self.checkpoint();
        match self.cur() {
            K::Minus | K::NotKw => {
                let rbp = if self.at(K::Minus) { 13 } else { 4 };
                self.start(K::UnaryExpr);
                self.bump();
                self.expr(rbp);
                self.finish();
            }
            _ => self.atom(),
        }
        let mut chain = 0u32;
        loop {
            if self.nl_before() {
                break;
            }
            let op = self.cur();
            if matches!(op, K::LParen | K::Dot | K::LBracket | K::AsKw)
                || infix_bp(op).is_some_and(|(l, _)| l >= min_bp)
            {
                chain += 1;
                if chain > MAX_CHAIN {
                    let span = self.tok(0).span;
                    self.diags.push(
                        Diagnostic::error("E0010", "expression chain is too long", span)
                            .with_help(format!("the limit is {MAX_CHAIN} operators or calls in a row; split it with `let`")),
                    );
                    // swallow the rest of the line so the caller makes progress
                    while !self.at_eof()
                        && !self.nl_before()
                        && !matches!(self.cur(), K::RBrace | K::RParen | K::RBracket)
                    {
                        self.bump();
                    }
                    break;
                }
            }
            // postfix
            match op {
                K::LParen => {
                    self.start_at(cp, K::CallExpr);
                    self.arg_list();
                    self.finish();
                    continue;
                }
                K::Dot => {
                    self.start_at(cp, K::FieldExpr);
                    self.bump();
                    self.expect(K::Ident, "a field or method name after `.`");
                    self.finish();
                    continue;
                }
                K::LBracket => {
                    self.start_at(cp, K::IndexExpr);
                    self.bump();
                    let saved = std::mem::replace(&mut self.no_struct, false);
                    self.expr(0);
                    self.no_struct = saved;
                    self.expect(K::RBracket, "`]`");
                    self.finish();
                    continue;
                }
                K::AsKw => {
                    if 15 < min_bp {
                        break;
                    }
                    self.start_at(cp, K::CastExpr);
                    self.bump();
                    self.ty();
                    self.finish();
                    continue;
                }
                _ => {}
            }
            let Some((lbp, rbp)) = infix_bp(op) else {
                break;
            };
            if lbp < min_bp {
                break;
            }
            self.start_at(cp, K::BinExpr);
            self.bump();
            self.expr(rbp);
            self.finish();
            // comparisons do not chain: `a < b < c` is an error
            if (lbp == 5) && infix_bp(self.cur()).is_some_and(|(l, _)| l == 5) && !self.nl_before()
            {
                let span = self.tok(0).span;
                self.diags.push(
                    Diagnostic::error("E0007", "comparison operators cannot be chained", span)
                        .with_help("use `and`: `a < b and b < c`"),
                );
            }
        }
    }

    fn arg_list(&mut self) {
        self.start(K::ArgList);
        self.bump(); // `(`
        let saved = std::mem::replace(&mut self.no_struct, false);
        while !self.at(K::RParen) && !self.at_eof() {
            let before = self.pos;
            self.start(K::Arg);
            self.eat(K::VarKw);
            self.expr(0);
            self.finish();
            if !self.eat(K::Comma) {
                break;
            }
            if self.pos == before {
                break;
            }
        }
        self.no_struct = saved;
        self.expect(K::RParen, "`)` to close the argument list");
        self.finish();
    }

    fn atom(&mut self) {
        match self.cur() {
            K::StrBegin => self.interp_expr(),
            K::ForKw => self.for_expr(),
            K::IntLit | K::FloatLit | K::TrueKw | K::FalseKw | K::StringLit => {
                self.start(K::LiteralExpr);
                self.bump();
                self.finish();
            }
            K::Ident => {
                let upper = self.text().starts_with(|c: char| c.is_ascii_uppercase());
                if upper
                    && !self.no_struct
                    && self.tok(1).kind == K::LBrace
                    && !self.tok(1).nl_before
                {
                    self.struct_lit();
                } else {
                    self.start(K::PathExpr);
                    self.bump();
                    self.finish();
                }
            }
            K::LParen => {
                self.start(K::ParenExpr);
                self.bump();
                let saved = std::mem::replace(&mut self.no_struct, false);
                self.expr(0);
                self.no_struct = saved;
                self.expect(K::RParen, "`)`");
                self.finish();
            }
            K::LBracket => {
                self.start(K::ListExpr);
                self.bump();
                let saved = std::mem::replace(&mut self.no_struct, false);
                while !self.at(K::RBracket) && !self.at_eof() {
                    let before = self.pos;
                    self.expr(0);
                    if !self.eat(K::Comma) || self.pos == before {
                        break;
                    }
                }
                self.no_struct = saved;
                self.expect(K::RBracket, "`]`");
                self.finish();
            }
            K::LBrace => self.block(),
            K::IfKw => self.if_expr(),
            K::WhileKw => {
                self.start(K::WhileExpr);
                self.bump();
                self.condition();
                self.block_or_error();
                self.finish();
            }
            K::ReturnKw => {
                self.start(K::ReturnExpr);
                self.bump();
                if !self.nl_before()
                    && !matches!(
                        self.cur(),
                        K::RBrace | K::Semi | K::Eof | K::RParen | K::RBracket | K::Comma
                    )
                {
                    self.expr(0);
                }
                self.finish();
            }
            other => {
                let found = describe(other);
                let span = self.expect_span();
                let mut d = Diagnostic::error(
                    "E0008",
                    format!("expected an expression, found {found}"),
                    span,
                );
                if matches!(other, K::ElseKw) {
                    d = d.with_help("`else` needs a preceding `if` block");
                }
                self.diags.push(d);
                // do not eat closers: they belong to an enclosing construct
                if !matches!(
                    other,
                    K::RBrace | K::RParen | K::RBracket | K::Eof | K::Comma | K::Semi
                ) && !self.nl_before()
                {
                    self.err_bump("bad expression");
                } else {
                    self.start(K::ErrorNode);
                    self.finish();
                }
            }
        }
    }

    fn struct_lit(&mut self) {
        self.start(K::StructLit);
        self.bump(); // name
        self.bump(); // `{`
        let saved = std::mem::replace(&mut self.no_struct, false);
        while !self.at(K::RBrace) && !self.at_eof() {
            let before = self.pos;
            self.start(K::StructLitField);
            if self.expect(K::Ident, "a field name") && self.expect(K::Colon, "`:` and a value") {
                self.expr(0);
            }
            self.finish();
            if !self.eat(K::Comma) && !self.nl_before() {
                break;
            }
            if self.pos == before {
                break;
            }
        }
        self.no_struct = saved;
        self.expect(K::RBrace, "`}` to close the struct literal");
        self.finish();
    }

    /// `"text {expr} text"`: the lexer split the string at every interpolation.
    fn interp_expr(&mut self) {
        self.start(K::InterpExpr);
        self.bump(); // StrBegin
        let saved = std::mem::replace(&mut self.no_struct, false);
        loop {
            self.expr(0);
            match self.cur() {
                K::StrMid => self.bump(),
                K::StrEnd => {
                    self.bump();
                    break;
                }
                _ => {
                    self.error_here("E0013", "expected `}` to close the interpolation".into());
                    break;
                }
            }
        }
        self.no_struct = saved;
        self.finish();
    }

    fn for_expr(&mut self) {
        self.start(K::ForExpr);
        self.bump();
        self.expect(K::Ident, "a loop variable");
        self.expect(K::InKw, "`in`");
        let saved = std::mem::replace(&mut self.no_struct, true);
        let cp = self.checkpoint();
        self.expr(0);
        if self.at(K::DotDot) {
            self.start_at(cp, K::RangeExpr);
            self.bump();
            self.expr(0);
            self.finish();
        }
        self.no_struct = saved;
        self.block_or_error();
        self.finish();
    }

    fn condition(&mut self) {
        let saved = std::mem::replace(&mut self.no_struct, true);
        self.expr(0);
        self.no_struct = saved;
    }

    fn block_or_error(&mut self) {
        if self.at(K::LBrace) {
            self.block();
        } else {
            self.error_here(
                "E0002",
                format!(
                    "expected `{{` to start the block, found {}",
                    describe(self.cur())
                ),
            );
        }
    }

    fn if_expr(&mut self) {
        self.start(K::IfExpr);
        self.bump();
        if self.at(K::LetKw) {
            // `if let Some(x) = expr`
            self.start(K::LetCond);
            self.bump();
            self.expect(K::Ident, "`Some`");
            self.expect(K::LParen, "`(`");
            self.expect(K::Ident, "a name for the value");
            self.expect(K::RParen, "`)`");
            self.expect(K::Eq, "`=`");
            self.condition();
            self.finish();
        } else {
            self.condition();
        }
        self.block_or_error();
        if self.at(K::ElseKw) {
            self.start(K::ElseBranch);
            self.bump();
            if self.at(K::IfKw) {
                if self.enter() {
                    self.if_expr();
                }
                self.leave();
            } else {
                self.block_or_error();
            }
            self.finish();
        }
        self.finish();
    }
}

/// (left, right) binding power of a binary operator.
fn infix_bp(k: SyntaxKind) -> Option<(u8, u8)> {
    Some(match k {
        K::OrKw => (1, 2),
        K::AndKw => (3, 4),
        K::EqEq | K::NotEq | K::Lt | K::Le | K::Gt | K::Ge => (5, 6),
        K::QuestionQuestion => (7, 7),
        K::Plus | K::Minus => (9, 10),
        K::Star | K::Slash | K::Percent => (11, 12),
        _ => return None,
    })
}
