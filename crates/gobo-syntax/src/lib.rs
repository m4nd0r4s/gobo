//! Gobo syntax (L0 spike): lexer, event-based parser, lossless tree, AST and diagnostics.
//!
//! Pipeline: `lex` -> `parse` (events + diagnostics) -> `TreeSink` (here: [`green::GreenBuilder`],
//! a flat hand-rolled lossless tree; the `spikes/lossless-tree` crate plugs `rowan` into the same
//! sink) -> [`lower`] (typed tree walk) -> [`ast::Module`].
#![forbid(unsafe_code)]

pub mod ast;
pub mod diag;
pub mod green;
pub mod kind;
pub mod lexer;
pub mod lower;
pub mod parser;
pub mod span;

pub use diag::{Diagnostic, Label, Severity};
pub use kind::SyntaxKind;
pub use span::Span;

/// Result of the whole front end for one source file.
pub struct Parsed {
    pub tree: green::SyntaxTree,
    pub module: ast::Module,
    /// Lexer, parser and lowering diagnostics, in source order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Lex, parse, build the lossless tree and lower it to an AST.
pub fn parse_module(src: &str) -> Parsed {
    let parse = parser::parse(src);
    let mut builder = green::GreenBuilder::new(src);
    parse.build(src, &mut builder);
    let tree = builder.finish();
    let mut diagnostics = parse.diagnostics;
    let module = lower::lower(&tree, &mut diagnostics);
    diagnostics.sort_by_key(|d| d.span.start);
    Parsed {
        tree,
        module,
        diagnostics,
    }
}
