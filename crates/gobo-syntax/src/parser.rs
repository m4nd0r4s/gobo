//! Event-based recursive-descent / Pratt parser. It never fails: it always produces a complete
//! event stream (so a tree) plus diagnostics, recovering at statement and item boundaries.
//!
//! Gobo statements end at newlines (or `;`); an infix or postfix operator on the next line does
//! **not** continue the expression, an operator at the end of a line does.

use crate::lexer::{Token, lex};
use crate::{Diagnostic, Span, SyntaxKind, SyntaxKind as K};

/// Maximum nesting of blocks and expressions (a compiler-DoS limit, see proposal §9).
pub const MAX_DEPTH: u32 = 256;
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
    /// The lexer's diagnostics first, then the parser's, in emission order.
    pub diagnostics: Vec<Diagnostic>,
    /// How many of `diagnostics` the lexer produced.
    pub lexer_diags: usize,
    /// For every iteration of the top-level loop (one root child that is not trivia): how many
    /// parser diagnostics (not counting the lexer's) had been emitted when it began. An
    /// incremental re-parse attributes diagnostics to items by emission, not by position.
    pub item_marks: Vec<usize>,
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
    parse_with(src, false)
}

/// Parse a `.goboi` interface file (`interface`): functions may have no body (they are host
/// functions) and a `module name` header is accepted.
pub fn parse_with(src: &str, interface: bool) -> Parse {
    let mut diagnostics = Vec::new();
    let tokens = lex(src, &mut diagnostics);
    let sig: Vec<u32> = tokens
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.kind.is_trivia())
        .map(|(i, _)| i as u32)
        .collect();
    let lexer_diags = diagnostics.len();
    let mut p = Parser {
        item_marks: Vec::new(),
        pending_attr_kw: false,
        lexer_diags,
        src,
        tokens: &tokens,
        sig,
        pos: 0,
        events: Vec::with_capacity(tokens.len() * 2),
        diags: diagnostics,
        no_struct: false,
        depth: 0,
        interface,
    };
    p.root();
    let (events, diagnostics, item_marks) = (p.events, p.diags, p.item_marks);
    Parse {
        tokens,
        events,
        diagnostics,
        lexer_diags,
        item_marks,
    }
}

struct Parser<'a> {
    /// `use m::@data`: the keyword after `@` was consumed as the name.
    pending_attr_kw: bool,
    item_marks: Vec<usize>,
    lexer_diags: usize,
    src: &'a str,
    tokens: &'a [Token],
    sig: Vec<u32>,
    pos: usize,
    events: Vec<Event>,
    diags: Vec<Diagnostic>,
    /// Struct literals are not allowed (`if a < B { .. }`).
    no_struct: bool,
    depth: u32,
    /// Parsing a `.goboi` file: body-less `fn`s and `module` headers are allowed.
    interface: bool,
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
    fn tok_text(&self, n: usize) -> &'a str {
        self.tok(n).span.text(self.src)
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
            self.item_marks.push(self.diags.len() - self.lexer_diags);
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
                self.fn_def_with(self.interface);
                self.finish();
            }
            K::Ident
                if self.interface && self.text() == "module" && self.tok(1).kind == K::Ident =>
            {
                self.start_at(cp, K::ModuleDecl);
                self.bump();
                self.bump();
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
            K::EnumKw => {
                self.start_at(cp, K::EnumDef);
                self.enum_inner();
                self.finish();
            }
            K::TraitKw => {
                self.start_at(cp, K::TraitDef);
                self.trait_inner();
                self.finish();
            }
            K::ImplKw => {
                self.start_at(cp, K::ImplDef);
                self.impl_inner();
                self.finish();
            }
            K::UseKw => {
                self.start_at(cp, K::UseDecl);
                self.use_inner();
                self.finish();
            }
            K::Ident
                if !self.interface
                    && matches!(self.text(), "component" | "event" | "message" | "resource")
                    && self.tok(1).kind == K::Ident
                    && self.tok(2).kind == K::LBrace =>
            {
                self.start_at(cp, K::EcsTypeDef);
                self.struct_inner();
                self.finish();
            }
            K::Ident
                if !self.interface
                    && self.text() == "behaviour"
                    && self.tok(1).kind == K::Ident =>
            {
                self.start_at(cp, K::BehaviourDef);
                self.behaviour_inner();
                self.finish();
            }
            K::Ident if !self.interface && self.at_coro() => {
                self.start_at(cp, K::FnDef);
                self.fn_def_with(false);
                self.finish();
            }
            K::Ident
                if !self.interface
                    && self.text() == "system"
                    && self.tok(1).kind == K::Ident
                    && self.tok(2).kind == K::LParen =>
            {
                self.start_at(cp, K::SystemDef);
                self.fn_def_with(false);
                self.finish();
            }
            K::Ident
                if self.text() == "test"
                    && matches!(self.tok(1).kind, K::StringLit | K::StrBegin)
                    && self.checkpoint() == cp =>
            {
                self.start_at(cp, K::TestDef);
                self.bump(); // `test`
                self.bump(); // the name
                if self.at(K::LBrace) {
                    self.block();
                } else {
                    self.error_here("E0002", "expected `{` to start the test body".into());
                }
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
                self.arg_list(true);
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
                format!(
                    "expected `fn`, `struct`, `data`, `enum`, `trait`, `impl`, `use`, `test` or `validate`, found {found}"
                ),
                span,
            )
            .with_help(
                "only declarations (functions, types, enums, traits, impls, tests, validators) can appear at the top level",
            ),
        );
        self.start(K::ErrorNode);
        self.bump();
        while !self.at_eof()
            && !(matches!(
                self.cur(),
                K::FnKw
                    | K::StructKw
                    | K::DataKw
                    | K::ValidateKw
                    | K::EnumKw
                    | K::TraitKw
                    | K::ImplKw
                    | K::UseKw
                    | K::At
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
                    || self.at(K::EnumKw)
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

    /// `behaviour Name requires A, B { fields, `on` hooks, `fn`s }`
    fn behaviour_inner(&mut self) {
        self.bump(); // `behaviour`
        self.expect(K::Ident, "a behaviour name");
        if self.at(K::Ident) && self.text() == "requires" {
            self.start(K::RequiresClause);
            self.bump();
            self.expect(K::Ident, "a component name");
            while self.eat(K::Comma) {
                self.expect(K::Ident, "a component name");
            }
            self.finish();
        }
        if self.expect(K::LBrace, "`{`") {
            while !self.at(K::RBrace) && !self.at_eof() {
                let before = self.pos;
                let cp = self.checkpoint();
                self.attrs();
                match self.cur() {
                    K::FnKw => {
                        self.start_at(cp, K::FnDef);
                        self.fn_def_with(false);
                        self.finish();
                    }
                    K::Ident if self.at_coro() => {
                        self.start_at(cp, K::FnDef);
                        self.fn_def_with(false);
                        self.finish();
                    }
                    K::Ident if self.text() == "on" && self.tok(1).kind == K::Ident => {
                        self.start_at(cp, K::HookDef);
                        self.bump(); // `on`
                        self.bump(); // the hook name
                        self.param_list();
                        if self.at(K::LBrace) {
                            self.block();
                        } else {
                            self.error_here(
                                "E0002",
                                format!(
                                    "expected `{{` to start the hook body, found {}",
                                    describe(self.cur())
                                ),
                            );
                        }
                        self.finish();
                    }
                    K::StructKw | K::DataKw | K::EnumKw | K::ImplKw | K::TraitKw | K::UseKw => {
                        break; // an unclosed behaviour: let the item loop recover
                    }
                    _ => self.field_body(cp),
                }
                if self.pos == before {
                    self.err_bump("unexpected token");
                }
            }
            self.expect(K::RBrace, "`}` to close the behaviour");
        }
    }

    fn field_def(&mut self) {
        let cp = self.checkpoint();
        self.attrs();
        self.field_body(cp);
    }

    /// A field, its attributes (already consumed from `cp`) included.
    fn field_body(&mut self, cp: usize) {
        self.start_at(cp, K::FieldDef);
        if !self.eat(K::ExportKw) {
            self.eat(K::VarKw);
        }
        // `export @range(0, 1) name: T`: attributes may also follow the modifier
        self.attrs();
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

    /// `fn name<T: Bound>(params) -> ret { body }`; a trait method may end after the signature.
    fn fn_def_with(&mut self, allow_no_body: bool) {
        if self.at_coro() {
            // `coro fn name` or `coro name`: the marker is its own node so the name stays the
            // first identifier of the function
            self.start(K::CoroMark);
            self.bump();
            self.finish();
            self.eat(K::FnKw);
        } else {
            self.bump();
        }
        self.expect(K::Ident, "a function name");
        if self.at(K::Lt) && !self.nl_before() {
            self.generic_params();
        }
        self.param_list();
        if self.at(K::Arrow) {
            self.start(K::RetType);
            self.bump();
            self.ty();
            self.finish();
        }
        if self.at(K::LBrace) {
            self.block();
        } else if allow_no_body && (self.nl_before() || self.at(K::RBrace) || self.at(K::Semi)) {
            self.eat(K::Semi);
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

    /// `<T, U: Ord + Eq>`
    fn generic_params(&mut self) {
        self.start(K::GenericParams);
        self.bump(); // `<`
        while !self.at(K::Gt) && !self.at_eof() {
            let before = self.pos;
            self.start(K::GenericParam);
            self.expect(K::Ident, "a type parameter name");
            if self.eat(K::Colon) {
                self.expect(K::Ident, "a trait name");
                while self.eat(K::Plus) {
                    self.expect(K::Ident, "a trait name");
                }
            }
            self.finish();
            if !self.eat(K::Comma) || self.pos == before {
                break;
            }
        }
        self.expect(K::Gt, "`>` to close the type parameters");
        self.finish();
    }

    /// `enum Name { A, B(T, U), C { x: T } }`
    fn enum_inner(&mut self) {
        self.bump();
        self.expect(K::Ident, "an enum name");
        if self.expect(K::LBrace, "`{`") {
            while !self.at(K::RBrace) && !self.at_eof() {
                let before = self.pos;
                if matches!(
                    self.cur(),
                    K::FnKw | K::StructKw | K::DataKw | K::ValidateKw | K::EnumKw
                ) {
                    break;
                }
                self.variant_def();
                if self.pos == before {
                    self.err_bump("unexpected token");
                }
            }
            self.expect(K::RBrace, "`}` to close the enum");
        }
    }

    fn variant_def(&mut self) {
        let cp = self.checkpoint();
        self.attrs();
        self.start_at(cp, K::VariantDef);
        if self.expect(K::Ident, "a variant name") {
            if self.at(K::LParen) && !self.nl_before() {
                self.bump();
                while !self.at(K::RParen) && !self.at_eof() {
                    let before = self.pos;
                    // `(T, U)` or `(name: T, other: U)`
                    if self.at(K::Ident) && self.tok(1).kind == K::Colon {
                        self.bump();
                        self.bump();
                    }
                    self.ty();
                    if !self.eat(K::Comma) || self.pos == before {
                        break;
                    }
                }
                self.expect(K::RParen, "`)` to close the variant");
            } else if self.at(K::LBrace) && !self.nl_before() {
                self.bump();
                while !self.at(K::RBrace) && !self.at_eof() {
                    let before = self.pos;
                    self.expect(K::Ident, "a field name");
                    self.expect(K::Colon, "`:` and a type");
                    self.ty();
                    if !self.eat(K::Comma) || self.pos == before {
                        break;
                    }
                }
                self.expect(K::RBrace, "`}` to close the variant");
            }
        }
        if !self.eat(K::Comma) && !self.at(K::RBrace) && !self.nl_before() {
            self.error_here(
                "E0004",
                format!(
                    "expected `,` or a newline after the variant, found {}",
                    describe(self.cur())
                ),
            );
        }
        self.finish();
    }

    fn trait_inner(&mut self) {
        self.bump();
        self.expect(K::Ident, "a trait name");
        if self.expect(K::LBrace, "`{`") {
            self.fn_items("`}` to close the trait", true);
        }
    }

    /// `impl Type { .. }` or `impl Trait for Type { .. }`
    fn impl_inner(&mut self) {
        self.bump();
        if self.at(K::Lt) {
            self.generic_params();
        }
        self.ty();
        if self.eat(K::ForKw) {
            self.ty();
        }
        if self.expect(K::LBrace, "`{`") {
            self.fn_items("`}` to close the impl", false);
        }
    }

    /// The `fn` items of a trait or impl body, then the closing `}`.
    fn fn_items(&mut self, close: &str, allow_no_body: bool) {
        while !self.at(K::RBrace) && !self.at_eof() {
            let before = self.pos;
            let cp = self.checkpoint();
            self.attrs();
            if self.at(K::FnKw) || self.at_coro() {
                self.start_at(cp, K::FnDef);
                self.fn_def_with(allow_no_body);
                self.finish();
            } else if matches!(
                self.cur(),
                K::StructKw | K::DataKw | K::ValidateKw | K::EnumKw | K::TraitKw | K::ImplKw
            ) {
                break;
            } else {
                self.error_here(
                    "E0003",
                    format!("expected `fn` here, found {}", describe(self.cur())),
                );
                self.err_bump("unexpected token");
            }
            if self.pos == before {
                self.err_bump("unexpected token");
            }
        }
        self.expect(K::RBrace, close);
    }

    /// `use a::b`, `use a::b::{c, d}`, `use a::b::*`, `use a::b as c`, `use a::{b as c}`
    fn use_inner(&mut self) {
        self.bump();
        // `use asset "materials/crystal.mat.ron" as crystal`: the schema of a project asset as types
        if self.at(K::Ident)
            && self.text() == "asset"
            && matches!(self.tok(1).kind, K::StringLit | K::StrBegin)
        {
            self.bump(); // `asset`
            if self.at(K::StrBegin) {
                self.diags.push(
                    Diagnostic::error(
                        "E0240",
                        "the path of `use asset` must be a plain string",
                        self.tok(0).span,
                    )
                    .with_help("write the path without `{..}` interpolation"),
                );
                self.interp_expr();
            } else {
                self.bump(); // the path
            }
            if self.expect(K::AsKw, "`as` and a name for the asset") {
                self.expect(K::Ident, "a name for the asset");
            }
            return;
        }
        self.expect(K::Ident, "a module name");
        while self.at(K::ColonColon) {
            self.bump();
            if self.at(K::Star) {
                self.bump();
                break;
            }
            if self.at(K::LBrace) {
                self.bump();
                while !self.at(K::RBrace) && !self.at_eof() {
                    let before = self.pos;
                    self.attr_name_in_use();
                    self.expect_name_or_attr_kw();
                    if self.eat(K::AsKw) {
                        self.expect(K::Ident, "a local name after `as`");
                    }
                    if !self.eat(K::Comma) || self.pos == before {
                        break;
                    }
                }
                self.expect(K::RBrace, "`}`");
                break;
            }
            self.attr_name_in_use();
            self.expect_name_or_attr_kw();
        }
        // `use pkg::effects::lib as fx`
        if self.eat(K::AsKw) {
            self.expect(K::Ident, "a local name after `as`");
        }
    }

    /// An attribute is imported with its `@`: `use ecs::{@system}`; the next token may be a
    /// keyword (`@data`, `@test`, `@validate`).
    fn attr_name_in_use(&mut self) {
        if self.at(K::At) {
            self.bump();
            if self.cur().is_keyword() {
                self.bump();
                self.pending_attr_kw = true;
            }
        }
    }

    fn expect_name_or_attr_kw(&mut self) {
        if std::mem::take(&mut self.pending_attr_kw) {
            return;
        }
        self.expect(K::Ident, "a name");
    }

    /// At `.get<C>(`, `.has<C>(`: a typed access of a component (the `.` is the current token).
    fn access_ahead(&self) -> bool {
        self.tok(1).kind == K::Ident
            && matches!(self.tok_text(1), "get" | "has" | "remove")
            && self.tok(2).kind == K::Lt
            && !self.tok(2).nl_before
            && ((self.tok(3).kind == K::Ident && self.tok(4).kind == K::Gt)
                || (self.tok_text(3) == "mut"
                    && self.tok(4).kind == K::Ident
                    && self.tok(5).kind == K::Gt))
    }

    /// `<C>()` after `get`, `has`, `remove` or `res`.
    fn access_tail(&mut self) {
        self.bump(); // `<`
        if self.at(K::Ident) && self.text() == "mut" && self.tok(1).kind == K::Ident {
            self.bump(); // `mut`: `res<mut R>()`, `e.get<mut C>()`
        }
        self.ty();
        self.expect(K::Gt, "`>`");
        if self.expect(K::LParen, "`()`") {
            self.expect(K::RParen, "`)`: these take no arguments");
        }
    }

    /// At `coro fn name(..)` or `coro name(..)`: a coroutine declaration (`coro` is a word of
    /// its own only here; anywhere else it is an ordinary name).
    fn at_coro(&self) -> bool {
        self.cur() == K::Ident
            && self.text() == "coro"
            && (self.tok(1).kind == K::FnKw
                || (self.tok(1).kind == K::Ident
                    && matches!(self.tok(2).kind, K::LParen | K::Lt)
                    && !self.tok(1).nl_before))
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
        let is_self = self.at(K::Ident) && self.text() == "self" && self.tok(1).kind != K::Colon;
        if is_self {
            self.bump();
        } else if self.expect(K::Ident, "a parameter name")
            && self.expect(K::Colon, "`:` and a type")
        {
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
        crate::stack::segmented(self.depth, self, |p| p.ty_inner());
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
                while self.at(K::ColonColon) && !self.nl_before() {
                    self.bump();
                    self.expect(K::Ident, "a type name after `::`");
                }
                if self.at(K::Lt) && !self.nl_before() {
                    // `Asset<Audio>`, `Map<string, int>`: type arguments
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
                // `()` is the unit type; `(A, B)` a tuple; `(A)` is just `A`
                let cp = self.checkpoint();
                self.bump();
                if self.at(K::RParen) {
                    self.start_at(cp, K::TypeRef);
                    self.bump();
                    self.finish();
                } else {
                    self.start_at(cp, K::TupleType);
                    while !self.at(K::RParen) && !self.at_eof() {
                        let before = self.pos;
                        self.ty();
                        if !self.eat(K::Comma) || self.pos == before {
                            break;
                        }
                    }
                    self.expect(K::RParen, "`)` to close the tuple type");
                    self.finish();
                }
            }
            K::FnKw => {
                self.start(K::FnType);
                self.bump();
                if self.expect(K::LParen, "`(`") {
                    while !self.at(K::RParen) && !self.at_eof() {
                        let before = self.pos;
                        self.ty();
                        if !self.eat(K::Comma) || self.pos == before {
                            break;
                        }
                    }
                    self.expect(K::RParen, "`)`");
                }
                if self.eat(K::Arrow) {
                    self.ty();
                }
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
        // `let (a, b) = e` and `let Some(x) = e else { .. }`: a pattern instead of a name
        let simple = self.at(K::Ident) && matches!(self.tok(1).kind, K::Colon | K::Eq);
        if !simple && (self.at(K::LParen) || self.at(K::Ident)) {
            self.pat();
            if self.expect(K::Eq, "`=` and a value") {
                self.expr(0);
                if self.at(K::ElseKw) {
                    self.bump();
                    self.block_or_error();
                }
            }
            self.eat(K::Semi);
            self.end_of_stmt();
            self.finish();
            return;
        }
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
                K::Eq | K::PlusEq | K::MinusEq | K::StarEq | K::SlashEq | K::QuestionEq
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
        crate::stack::segmented(self.depth, self, |p| p.expr_inner(min_bp));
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
            if matches!(op, K::LParen | K::Dot | K::LBracket | K::AsKw | K::Question)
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
                    self.arg_list(false);
                    self.finish();
                    continue;
                }
                K::Dot if self.access_ahead() => {
                    // `x.get<C>()` and `x.has<C>()`
                    self.start_at(cp, K::AccessExpr);
                    self.bump(); // `.`
                    self.bump(); // `get` or `has`
                    self.access_tail();
                    self.finish();
                    continue;
                }
                K::Dot => {
                    self.start_at(cp, K::FieldExpr);
                    self.bump();
                    if self.at(K::IntLit) && !self.nl_before() {
                        self.bump(); // `t.0`
                    } else {
                        self.expect(K::Ident, "a field or method name after `.`");
                    }
                    self.finish();
                    continue;
                }
                K::LBracket => {
                    self.start_at(cp, K::IndexExpr);
                    self.bump();
                    let saved = std::mem::replace(&mut self.no_struct, false);
                    let icp = self.checkpoint();
                    self.expr(0);
                    // `xs[lo..hi]`, `xs[lo..=hi]`: a slice
                    if self.at(K::DotDot) || self.at(K::DotDotEq) {
                        self.start_at(icp, K::RangeExpr);
                        self.bump();
                        self.expr(0);
                        self.finish();
                    }
                    self.no_struct = saved;
                    self.expect(K::RBracket, "`]`");
                    self.finish();
                    continue;
                }
                K::Question => {
                    self.start_at(cp, K::TryExpr);
                    self.bump();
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

    /// `(a, b)`; in an attribute (`labels`) an argument may be written `label: value`
    /// (`@behaviour(requires: Transform, Pad)`).
    fn arg_list(&mut self, labels: bool) {
        self.start(K::ArgList);
        self.bump(); // `(`
        let saved = std::mem::replace(&mut self.no_struct, false);
        while !self.at(K::RParen) && !self.at_eof() {
            let before = self.pos;
            self.start(K::Arg);
            self.eat(K::VarKw);
            if labels && self.at(K::Ident) && self.tok(1).kind == K::Colon {
                self.bump();
                self.bump();
            }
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

    /// Does `{` start a map literal (`{ "a": 1 }`) rather than a block? A block never starts
    /// with `key :`.
    fn map_literal_ahead(&self) -> bool {
        let key_start = matches!(
            self.tok(1).kind,
            K::StringLit | K::IntLit | K::FloatLit | K::Ident | K::TrueKw | K::FalseKw | K::Minus
        );
        if !key_start {
            return false;
        }
        match self.tok(2).kind {
            K::Colon => true,
            // `Mode::Fast: 1`
            K::ColonColon => self.tok(3).kind == K::Ident && self.tok(4).kind == K::Colon,
            // `-1: "x"`
            _ => self.tok(1).kind == K::Minus && self.tok(3).kind == K::Colon,
        }
    }

    #[inline(never)]
    fn map_expr(&mut self) {
        self.start(K::MapExpr);
        self.bump(); // `{`
        let saved = std::mem::replace(&mut self.no_struct, false);
        while !self.at(K::RBrace) && !self.at_eof() {
            let before = self.pos;
            self.expr(0);
            if self.expect(K::Colon, "`:` and a value") {
                self.expr(0);
            }
            if !self.eat(K::Comma) && !self.nl_before() && !self.at(K::RBrace) {
                break;
            }
            if self.pos == before {
                break;
            }
        }
        self.no_struct = saved;
        self.expect(K::RBrace, "`}` to close the map");
        self.finish();
    }

    /// `a::b::C`, or a struct literal when the last segment is capitalized.
    #[inline(never)]
    fn path_or_struct_lit(&mut self) {
        // `race { .. }` and `all { .. }`: concurrent branches (a lowercase name before a `{` is
        // otherwise never an expression, and a condition's `{` is not one either)
        if matches!(self.text(), "race" | "all")
            && !self.no_struct
            && self.tok(1).kind == K::LBrace
            && !self.tok(1).nl_before
        {
            self.start(K::ConcurrentExpr);
            self.bump();
            self.block();
            self.finish();
            return;
        }
        // `wait_until { cond }`: suspend until the block (read live, every frame) is true
        if self.text() == "wait_until"
            && !self.no_struct
            && self.tok(1).kind == K::LBrace
            && !self.tok(1).nl_before
        {
            self.start(K::WaitUntilExpr);
            self.bump();
            self.block();
            self.finish();
            return;
        }
        // a path `a::b::C`; a struct literal when the last segment is capitalized
        let mut last = self.text();
        let mut n = 0usize;
        while self.tok(n + 1).kind == K::ColonColon
            && self.tok(n + 2).kind == K::Ident
            && !self.tok(n + 1).nl_before
        {
            n += 2;
            last = self.tok_text(n);
        }
        let upper = last.starts_with(|c: char| c.is_ascii_uppercase());
        if upper
            && !self.no_struct
            && self.tok(n + 1).kind == K::LBrace
            && !self.tok(n + 1).nl_before
        {
            self.start(K::StructLit);
            for _ in 0..=n {
                self.bump();
            }
            self.struct_lit_body();
            self.finish();
        } else {
            self.start(K::PathExpr);
            self.bump();
            while self.at(K::ColonColon) && !self.nl_before() {
                self.bump();
                self.expect(K::Ident, "a name after `::`");
            }
            self.finish();
        }
    }

    /// `()`, `(e)` or `(a, b, ..)`.
    #[inline(never)]
    fn paren_expr(&mut self) {
        // `()`, `(e)` or `(a, b, ...)`
        let cp = self.checkpoint();
        self.bump();
        let saved = std::mem::replace(&mut self.no_struct, false);
        if self.at(K::RParen) {
            self.start_at(cp, K::UnitExpr);
        } else {
            let icp = self.checkpoint();
            self.expr(0);
            if self.at(K::DotDot) || self.at(K::DotDotEq) {
                // `(lo..hi)` and `(lo..=hi)`: a range to chain adapters on, `(0..n).map(..)`
                self.start_at(icp, K::RangeExpr);
                self.bump();
                self.expr(0);
                self.finish();
            }
            if self.at(K::Comma) {
                self.start_at(cp, K::TupleExpr);
                while self.eat(K::Comma) {
                    if self.at(K::RParen) {
                        break;
                    }
                    let before = self.pos;
                    self.expr(0);
                    if self.pos == before {
                        break;
                    }
                }
            } else {
                self.start_at(cp, K::ParenExpr);
            }
        }
        self.no_struct = saved;
        self.expect(K::RParen, "`)`");
        self.finish();
    }

    /// Report "expected an expression" (kept out of `atom`: it recurses, so its frame matters).
    #[inline(never)]
    fn atom_error(&mut self, other: SyntaxKind) {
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

    #[inline(never)]
    fn atom(&mut self) {
        match self.cur() {
            K::StrBegin => self.interp_expr(),
            K::ForKw => self.for_expr(),
            K::IntLit | K::FloatLit | K::ColorLit | K::TrueKw | K::FalseKw | K::StringLit => {
                self.start(K::LiteralExpr);
                self.bump();
                self.finish();
            }
            K::Ident
                if self.tok(1).kind == K::Lt
                    && self.tok(2).kind == K::Ident
                    && matches!(self.text(), "query" | "removed")
                    && matches!(self.tok(3).kind, K::Comma | K::Gt | K::Ident | K::Lt) =>
            {
                self.query_expr()
            }
            K::Ident
                if matches!(
                    self.text(),
                    "res" | "despawn_all" | "has_res" | "remove_res"
                ) && self.tok(1).kind == K::Lt
                    && self.tok(2).kind == K::Ident
                    && (self.tok(3).kind == K::Gt
                        || (self.tok_text(2) == "mut"
                            && self.tok(3).kind == K::Ident
                            && self.tok(4).kind == K::Gt)) =>
            {
                self.start(K::AccessExpr);
                self.bump(); // `res`
                self.access_tail();
                self.finish();
            }
            K::Ident => self.path_or_struct_lit(),
            K::LParen => self.paren_expr(),
            K::MatchKw => self.match_expr(),
            K::Pipe | K::PipePipe => self.closure_expr(),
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
            K::LBrace if self.map_literal_ahead() => self.map_expr(),
            K::LBrace => self.block(),
            K::IfKw => self.if_expr(),
            K::WhileKw => {
                self.start(K::WhileExpr);
                self.bump();
                if self.at(K::LetKw) {
                    // `while let Some(x) = expr { .. }`
                    self.start(K::LetCond);
                    self.bump();
                    self.pat();
                    self.expect(K::Eq, "`=`");
                    self.condition();
                    self.finish();
                } else {
                    self.condition();
                }
                self.block_or_error();
                self.finish();
            }
            K::LoopKw => {
                self.start(K::LoopExpr);
                self.bump();
                self.block_or_error();
                self.finish();
            }
            K::BreakKw => {
                self.start(K::BreakExpr);
                self.bump();
                self.finish();
            }
            K::ContinueKw => {
                self.start(K::ContinueExpr);
                self.bump();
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
            other => self.atom_error(other),
        }
    }

    /// After the path: `{ field: value, .. }`.
    #[inline(never)]
    fn struct_lit_body(&mut self) {
        self.bump(); // `{`
        let saved = std::mem::replace(&mut self.no_struct, false);
        while !self.at(K::RBrace) && !self.at_eof() {
            let before = self.pos;
            self.start(K::StructLitField);
            if self.at(K::DotDot) {
                // update syntax: `P { x: 1.0, ..base }` (the rest of the fields come from `base`)
                self.bump();
                self.expr(0);
            } else if self.expect(K::Ident, "a field name")
                && self.expect(K::Colon, "`:` and a value")
            {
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
    }

    #[inline(never)]
    fn closure_expr(&mut self) {
        self.start(K::ClosureExpr);
        if self.at(K::PipePipe) {
            self.bump();
        } else {
            self.bump(); // `|`
            while !self.at(K::Pipe) && !self.at_eof() {
                let before = self.pos;
                self.start(K::ClosureParam);
                if self.at(K::LParen) {
                    // `|(a, b)|`: a tuple pattern (the row of an enumerate, a zip or a query)
                    self.pat_atom();
                } else {
                    self.expect(K::Ident, "a parameter name");
                }
                if self.eat(K::Colon) {
                    self.ty();
                }
                self.finish();
                if !self.eat(K::Comma) || self.pos == before {
                    break;
                }
            }
            self.expect(K::Pipe, "`|` to close the closure parameters");
        }
        if self.at(K::Arrow) {
            self.start(K::RetType);
            self.bump();
            self.ty();
            self.finish();
            self.block_or_error();
        } else {
            self.expr(0);
        }
        self.finish();
    }

    #[inline(never)]
    fn match_expr(&mut self) {
        self.start(K::MatchExpr);
        self.bump();
        self.condition();
        if self.expect(K::LBrace, "`{` to start the match arms") {
            let saved = std::mem::replace(&mut self.no_struct, false);
            if self.enter() {
                while !self.at(K::RBrace) && !self.at_eof() {
                    let before = self.pos;
                    self.match_arm();
                    if self.pos == before {
                        self.err_bump("unexpected token");
                    }
                }
            }
            self.leave();
            self.no_struct = saved;
            self.expect(K::RBrace, "`}` to close the match");
        }
        self.finish();
    }

    #[inline(never)]
    fn match_arm(&mut self) {
        self.start(K::MatchArm);
        self.pat();
        if self.at(K::IfKw) {
            self.start(K::MatchGuard);
            self.bump();
            self.expr(0);
            self.finish();
        }
        if self.expect(K::FatArrow, "`=>` after the pattern") {
            self.expr(0);
        }
        if !self.eat(K::Comma) && !self.at(K::RBrace) && !self.nl_before() {
            self.error_here(
                "E0004",
                format!(
                    "expected `,` or a newline after the match arm, found {}",
                    describe(self.cur())
                ),
            );
        }
        self.finish();
    }

    // ---- patterns -----------------------------------------------------------------------

    #[inline(never)]
    fn pat(&mut self) {
        if !self.enter() {
            if !self.at_eof() && !matches!(self.cur(), K::RBrace | K::RParen | K::FatArrow) {
                self.err_bump("too deep");
            }
            self.leave();
            return;
        }
        crate::stack::segmented(self.depth, self, |p| p.pat_body());
        self.leave();
    }

    fn pat_body(&mut self) {
        let cp = self.checkpoint();
        self.pat_atom();
        if self.at(K::Pipe) {
            self.start_at(cp, K::PatOr);
            while self.eat(K::Pipe) {
                self.pat_atom();
            }
            self.finish();
        }
    }

    #[inline(never)]
    fn pat_atom(&mut self) {
        match self.cur() {
            K::Ident if self.text() == "_" => {
                self.start(K::PatWild);
                self.bump();
                self.finish();
            }
            K::Ident => {
                let lower = self.text().starts_with(|c: char| !c.is_ascii_uppercase());
                let single = self.tok(1).kind != K::ColonColon;
                if lower && single && !matches!(self.tok(1).kind, K::LParen | K::LBrace) {
                    self.start(K::PatBind);
                    self.bump();
                    self.finish();
                    return;
                }
                let cp = self.checkpoint();
                self.bump();
                while self.at(K::ColonColon) {
                    self.bump();
                    self.expect(K::Ident, "a name after `::`");
                }
                if self.at(K::LParen) && !self.nl_before() {
                    self.start_at(cp, K::PatVariant);
                    self.bump();
                    while !self.at(K::RParen) && !self.at_eof() {
                        let before = self.pos;
                        self.pat();
                        if !self.eat(K::Comma) || self.pos == before {
                            break;
                        }
                    }
                    self.expect(K::RParen, "`)`");
                    self.finish();
                } else if self.at(K::LBrace) && !self.nl_before() {
                    self.start_at(cp, K::PatStruct);
                    self.bump();
                    while !self.at(K::RBrace) && !self.at_eof() {
                        let before = self.pos;
                        if self.at(K::DotDot) {
                            self.bump();
                            break;
                        }
                        self.start(K::PatField);
                        self.expect(K::Ident, "a field name");
                        if self.eat(K::Colon) {
                            self.pat();
                        }
                        self.finish();
                        if !self.eat(K::Comma) || self.pos == before {
                            break;
                        }
                    }
                    self.expect(K::RBrace, "`}`");
                    self.finish();
                } else {
                    self.start_at(cp, K::PatPath);
                    self.finish();
                }
            }
            K::Minus | K::IntLit | K::FloatLit | K::StringLit | K::TrueKw | K::FalseKw => {
                let cp = self.checkpoint();
                self.start(K::PatLit);
                self.eat(K::Minus);
                self.bump();
                self.finish();
                if self.at(K::DotDotEq) {
                    // `lo..=hi`
                    self.start_at(cp, K::PatRange);
                    self.bump();
                    self.start(K::PatLit);
                    self.eat(K::Minus);
                    self.expect(K::IntLit, "an integer");
                    self.finish();
                    self.finish();
                }
            }
            K::LParen => {
                self.start(K::PatTuple);
                self.bump();
                while !self.at(K::RParen) && !self.at_eof() {
                    let before = self.pos;
                    self.pat();
                    if !self.eat(K::Comma) || self.pos == before {
                        break;
                    }
                }
                self.expect(K::RParen, "`)`");
                self.finish();
            }
            other => {
                self.error_here(
                    "E0018",
                    format!("expected a pattern, found {}", describe(other)),
                );
                self.start(K::ErrorNode);
                if !matches!(
                    other,
                    K::RBrace | K::RParen | K::Eof | K::FatArrow | K::Comma
                ) {
                    self.bump();
                }
                self.finish();
            }
        }
    }

    /// `"text {expr} text"`: the lexer split the string at every interpolation.
    #[inline(never)]
    fn interp_expr(&mut self) {
        self.start(K::InterpExpr);
        self.bump(); // StrBegin
        let saved = std::mem::replace(&mut self.no_struct, false);
        loop {
            self.expr(0);
            // `{x:0.0}`: the lexer made the text after the `:` one token
            self.eat(K::FmtSpec);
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

    #[inline(never)]
    fn for_expr(&mut self) {
        self.start(K::ForExpr);
        self.bump();
        if self.eat(K::LParen) {
            // `for (k, v) in map`, and `for (var health, regen, e) in query<..>`
            self.eat(K::VarKw);
            self.expect(K::Ident, "a loop variable");
            while self.eat(K::Comma) {
                self.eat(K::VarKw);
                self.expect(K::Ident, "a loop variable");
            }
            self.expect(K::RParen, "`)`");
        } else {
            self.eat(K::VarKw);
            self.expect(K::Ident, "a loop variable");
        }
        self.expect(K::InKw, "`in`");
        let saved = std::mem::replace(&mut self.no_struct, true);
        let cp = self.checkpoint();
        self.expr(0);
        if self.at(K::DotDot) || self.at(K::DotDotEq) {
            self.start_at(cp, K::RangeExpr);
            self.bump();
            self.expr(0);
            self.finish();
        }
        self.no_struct = saved;
        self.block_or_error();
        self.finish();
    }

    /// `query<mut A, B, Entity, Option<C>>(with: X, without: (Y, Z))` and `removed<C>()`.
    fn query_expr(&mut self) {
        let removed = self.text() == "removed";
        self.start(if removed {
            K::RemovedExpr
        } else {
            K::QueryExpr
        });
        self.bump();
        self.bump(); // `<`
        loop {
            if self.at(K::Ident) && self.text() == "mut" && self.tok(1).kind == K::Ident {
                self.bump();
            }
            self.ty();
            if !self.eat(K::Comma) || removed {
                break;
            }
        }
        self.expect(K::Gt, "`>` to close the query's component list");
        if self.at(K::LParen) && !self.nl_before() {
            self.bump();
            while !self.at(K::RParen) && !self.at_eof() {
                let before = self.pos;
                if removed {
                    break;
                }
                self.start(K::QueryFilter);
                self.expect(
                    K::Ident,
                    "a filter name (`with`, `without`, `changed`, `added`, `any_of`)",
                );
                if self.expect(K::Colon, "`:` and a component type") {
                    if self.eat(K::LParen) {
                        self.ty();
                        while self.eat(K::Comma) {
                            self.ty();
                        }
                        self.expect(K::RParen, "`)`");
                    } else {
                        self.ty();
                    }
                }
                self.finish();
                if !self.eat(K::Comma) || self.pos == before {
                    break;
                }
            }
            self.expect(K::RParen, "`)`");
        }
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

    #[inline(never)]
    fn if_expr(&mut self) {
        self.start(K::IfExpr);
        self.bump();
        if self.at(K::LetKw) {
            // `if let Some(x) = expr`
            self.start(K::LetCond);
            self.bump();
            self.pat();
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
