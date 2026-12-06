//! Gobo syntax (L0 spike): lexer, event-based parser, lossless tree, AST and diagnostics.
//!
//! Pipeline: `lex` -> `parse` (events + diagnostics) -> `TreeSink` (here: [`green::GreenBuilder`],
//! a flat hand-rolled lossless tree; the `spikes/lossless-tree` crate plugs `rowan` into the same
//! sink) -> [`lower`] (typed tree walk) -> [`ast::Module`].
#![forbid(unsafe_code)]

pub mod ast;
pub mod diag;
pub mod edit;
pub mod fmt;
pub mod green;
pub mod kind;
pub mod lexer;
pub mod lower;
pub mod parser;
pub mod span;
pub mod stack;
pub mod typed;

pub use diag::{Diagnostic, Label, Severity};
pub use kind::SyntaxKind;
pub use span::Span;

/// The largest source file the front end accepts (also keeps tree indices within 24 bits).
pub const MAX_SOURCE_LEN: usize = 4 << 20;

/// Like [`parse_module`] for a `.goboi` interface file: body-less functions are host functions.
pub fn parse_interface(src: &str) -> Parsed {
    parse_module_with(src, true)
}

/// Result of the whole front end for one source file.
pub struct Parsed {
    pub tree: green::SyntaxTree,
    pub module: ast::Module,
    /// Lexer, parser and lowering diagnostics, in source order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Lex, parse, build the lossless tree and lower it to an AST.
pub fn parse_module(src: &str) -> Parsed {
    parse_module_with(src, false)
}

fn parse_module_with(src: &str, interface: bool) -> Parsed {
    if src.len() > MAX_SOURCE_LEN {
        // compiler-DoS limit (proposal §9): refuse instead of building a huge tree
        let mut p = parse_module("");
        p.diagnostics.push(
            Diagnostic::error(
                "E0015",
                format!("source file is too large ({} bytes)", src.len()),
                Span::new(0, 0),
            )
            .with_help(format!(
                "the limit is {MAX_SOURCE_LEN} bytes; split the file"
            )),
        );
        return p;
    }
    let parse = parser::parse_with(src, interface);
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
