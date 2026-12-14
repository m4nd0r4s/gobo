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
pub mod incremental;
pub mod kind;
pub mod lexer;
pub mod lower;
pub mod parser;
pub mod source;
pub mod span;
pub mod stack;
pub mod statepat;
pub mod typed;

pub use diag::{Diagnostic, Fix, Label, Severity};
pub use kind::SyntaxKind;
pub use source::{SourceFile, SourceMap};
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
    /// The lexer's and the parser's diagnostics alone, in emission order (what an incremental
    /// reparse keeps and patches; lowering is redone on the whole tree).
    pub parse_diagnostics: Vec<Diagnostic>,
    /// How many of `parse_diagnostics` the lexer produced (they come first).
    pub lexer_diagnostics: usize,
    /// Per top-level item (non-trivia root child): the number of parser diagnostics emitted
    /// before it (see [`parser::Parse::item_marks`]).
    pub item_marks: Vec<usize>,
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
    finish(
        tree,
        parse.diagnostics,
        parse.lexer_diags,
        parse.item_marks,
        interface,
    )
}

/// Lower a tree and merge the diagnostics: shared by the full and the incremental parse.
pub(crate) fn finish(
    tree: green::SyntaxTree,
    parse_diagnostics: Vec<Diagnostic>,
    lexer_diagnostics: usize,
    item_marks: Vec<usize>,
    interface: bool,
) -> Parsed {
    let mut diagnostics = parse_diagnostics.clone();
    let module = lower::lower(&tree, &mut diagnostics, interface);
    diagnostics.sort_by_key(|d| d.span.start);
    Parsed {
        tree,
        module,
        diagnostics,
        parse_diagnostics,
        lexer_diagnostics,
        item_marks,
    }
}
