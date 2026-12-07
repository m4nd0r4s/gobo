//! The formatter behind `gobo fmt`: one style, no configuration.
//!
//! It works on the lossless tree and changes **only whitespace**: the spaces between tokens, the
//! indentation of every line, runs of blank lines, trailing whitespace and the final newline.
//! Every token and every comment is kept as written, in order (checked before the result is
//! returned). The line structure is the author's: a newline in the source stays a newline, so the
//! formatter never joins or splits statements, and formatting its own output changes nothing
//! (**idempotent**: the spacing of a token pair and the indentation of a line are functions of
//! the tokens and the tree, never of the old whitespace).
//!
//! Indentation is four spaces per level, where a level is a line on which a still-open `{`, `(`
//! or `[` was opened; a line that follows a line ending in an infix operator is indented one
//! more.
use crate::{Diagnostic, Severity, Span, SyntaxKind as K, parse_module};

/// One significant or trivia token with the kind of its parent node (the context the spacing
/// rules read).
struct Tok<'a> {
    kind: K,
    text: &'a str,
    parent: K,
}

fn collect(tree: &crate::green::SyntaxTree) -> Vec<Tok<'_>> {
    let mut out = Vec::with_capacity(tree.len());
    let mut stack = vec![tree.root().children()];
    let mut kinds = vec![K::Root];
    while let Some(it) = stack.last_mut() {
        match it.next() {
            None => {
                stack.pop();
                kinds.pop();
            }
            Some(n) if n.is_token() => out.push(Tok {
                kind: n.kind(),
                text: n.text(),
                parent: *kinds.last().unwrap(),
            }),
            Some(n) => {
                kinds.push(n.kind());
                stack.push(n.children());
            }
        }
    }
    out
}

/// Format `src`. Fails (with the parse errors) on a source that does not parse: the formatter
/// does not guess at broken code.
pub fn format(src: &str) -> Result<String, Vec<Diagnostic>> {
    let parsed = parse_module(src);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return Err(parsed.diagnostics);
    }
    let toks = collect(&parsed.tree);
    let out = layout(&toks);
    // the safety net: the same tokens and comments, in the same order
    let again = parse_module(&out);
    let sig = |t: &[Tok<'_>]| -> Vec<(K, String)> {
        t.iter()
            .filter(|t| !matches!(t.kind, K::Whitespace | K::Newline))
            .map(|t| (t.kind, t.text.trim_end().to_string()))
            .collect()
    };
    let new = collect(&again.tree);
    if sig(&toks) != sig(&new) {
        return Err(vec![Diagnostic::error(
            "E0300",
            "the formatter would change the code (this is a bug in `gobo fmt`)",
            Span::new(0, 0),
        )]);
    }
    Ok(out)
}

/// Is `t` an infix operator that continues an expression onto the next line?
fn continues(t: &Tok<'_>) -> bool {
    match t.kind {
        K::Plus
        | K::Star
        | K::Slash
        | K::Percent
        | K::EqEq
        | K::NotEq
        | K::Le
        | K::Ge
        | K::AndKw
        | K::OrKw
        | K::QuestionQuestion
        | K::Eq
        | K::PlusEq
        | K::MinusEq
        | K::StarEq
        | K::SlashEq
        | K::Dot
        | K::Arrow
        | K::FatArrow => true,
        K::Lt | K::Gt => !is_generic(t),
        K::Minus => !matches!(t.parent, K::UnaryExpr | K::PatLit),
        _ => false,
    }
}

fn is_generic(t: &Tok<'_>) -> bool {
    matches!(t.kind, K::Lt | K::Gt)
        && matches!(
            t.parent,
            K::TypeRef | K::GenericParams | K::QueryExpr | K::RemovedExpr | K::AccessExpr
        )
}

/// Does the pair `prev cur` get a space between them?
fn gap(prev: &Tok<'_>, cur: &Tok<'_>, closure_open: bool) -> bool {
    use K::*;
    // 1. nothing before these
    if matches!(
        cur.kind,
        RParen | RBracket | Comma | Semi | Colon | Question | Dot | ColonColon
    ) {
        return false;
    }
    if matches!(cur.kind, DotDot | DotDotEq) && matches!(cur.parent, RangeExpr | PatRange) {
        return false;
    }
    // 2. nothing after these
    if matches!(
        prev.kind,
        LParen | LBracket | Dot | ColonColon | At | StrBegin | StrMid
    ) {
        return false;
    }
    if matches!(prev.kind, DotDot | DotDotEq)
        && matches!(prev.parent, RangeExpr | PatRange | StructLitField)
    {
        return false;
    }
    if matches!(cur.kind, StrMid | StrEnd | FmtSpec) {
        return false;
    }
    // 3. punctuation that is followed by a space
    if matches!(prev.kind, Comma | Colon | Semi) {
        return true;
    }
    // 4. braces (`use a::{b, c}` keeps them tight)
    if (prev.kind == LBrace && prev.parent == UseDecl)
        || (cur.kind == RBrace && cur.parent == UseDecl)
    {
        return false;
    }
    if prev.kind == LBrace {
        return cur.kind != RBrace;
    }
    if cur.kind == RBrace {
        return prev.kind != LBrace;
    }
    if cur.kind == LBrace {
        return true;
    }
    // 5. type arguments `Map<K, V>`
    if is_generic(cur) || (prev.kind == Lt && is_generic(prev)) {
        return false;
    }
    // 6. closure parameters `|a, b| body`
    if cur.kind == Pipe && cur.parent == ClosureExpr {
        return !closure_open;
    }
    if prev.kind == Pipe && prev.parent == ClosureExpr {
        return !closure_open;
    }
    // 7. unary operators
    if prev.kind == Minus && matches!(prev.parent, UnaryExpr | PatLit) {
        return false;
    }
    // 8. calls and indexing: no space between an operand and its `(` or `[`
    let operand_end = matches!(
        prev.kind,
        Ident | RParen | RBracket | Question | StringLit | StrEnd
    ) || (prev.kind == Gt && is_generic(prev))
        || (prev.kind == FnKw && cur.parent == FnType);
    if matches!(cur.kind, LParen | LBracket) {
        return !operand_end;
    }
    // 9. everything else: one space
    true
}

/// Assemble the formatted text.
fn layout(toks: &[Tok<'_>]) -> String {
    let mut out = String::new();
    // the output line on which each still-open delimiter was opened
    let mut open: Vec<usize> = Vec::new();
    let mut line_no = 0usize;
    let mut newlines = 0usize;
    let mut prev: Option<&Tok<'_>> = None;
    let mut closure_open = false;
    let mut first_token = true;
    let indent_for = |open: &[usize], line_no: usize, extra: usize| -> usize {
        let mut lines: Vec<usize> = open.iter().copied().filter(|l| *l < line_no).collect();
        lines.dedup();
        lines.len() + extra
    };
    for t in toks {
        match t.kind {
            K::Whitespace => {}
            K::Newline => newlines += 1,
            K::Comment => {
                let text = t.text.trim_end();
                if newlines == 0 && !first_token {
                    // a trailing comment: one space after the code
                    out.push(' ');
                    out.push_str(text);
                } else {
                    emit_breaks(&mut out, &mut line_no, newlines, first_token, prev, None);
                    let extra = usize::from(prev.is_some_and(continues));
                    push_indent(&mut out, indent_for(&open, line_no, extra));
                    out.push_str(text);
                    first_token = false;
                }
                // the line break that ends a comment line is the next `Newline` token
                newlines = 0;
            }
            _ => {
                if newlines > 0 || first_token {
                    emit_breaks(&mut out, &mut line_no, newlines, first_token, prev, Some(t));
                    // a closer is indented like the line that opened its block
                    if matches!(t.kind, K::RBrace | K::RParen | K::RBracket) {
                        open.pop();
                    }
                    let extra = usize::from(prev.is_some_and(continues));
                    push_indent(&mut out, indent_for(&open, line_no, extra));
                } else {
                    if let Some(p) = prev
                        && gap(p, t, closure_open)
                    {
                        out.push(' ');
                    }
                    if matches!(t.kind, K::RBrace | K::RParen | K::RBracket) {
                        open.pop();
                    }
                }
                if matches!(t.kind, K::LBrace | K::LParen | K::LBracket) {
                    open.push(line_no);
                }
                out.push_str(t.text);
                if t.kind == K::Pipe && t.parent == K::ClosureExpr {
                    closure_open = !closure_open;
                }
                prev = Some(t);
                newlines = 0;
                first_token = false;
            }
        }
    }
    // the file ends in exactly one newline
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Write the line breaks before a token: one for a line break, two for a blank line, none extra
/// after an opening brace or before a closing one.
fn emit_breaks(
    out: &mut String,
    line_no: &mut usize,
    newlines: usize,
    first: bool,
    prev: Option<&Tok<'_>>,
    cur: Option<&Tok<'_>>,
) {
    if first {
        return;
    }
    let mut n = newlines.clamp(1, 2);
    let after_open = prev.is_some_and(|p| p.kind == K::LBrace);
    let before_close = cur.is_some_and(|c| c.kind == K::RBrace);
    if after_open || before_close {
        n = 1;
    }
    for _ in 0..n {
        out.push('\n');
        *line_no += 1;
    }
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("    ");
    }
}
