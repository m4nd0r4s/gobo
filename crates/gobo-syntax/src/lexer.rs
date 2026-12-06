use crate::{Diagnostic, Span, SyntaxKind, SyntaxKind as K};

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: SyntaxKind,
    pub span: Span,
    /// A newline (trivia) separates this token from the previous significant token.
    pub nl_before: bool,
}

/// Lex the whole source into tokens **including trivia**; the concatenation of the token texts is
/// exactly the source (losslessness). A final `Eof` token of length 0 is appended.
pub fn lex(src: &str, diags: &mut Vec<Diagnostic>) -> Vec<Token> {
    let b = src.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 3 + 8);
    let mut i = 0usize;
    let mut nl_pending = false;
    while i < b.len() {
        let start = i;
        let c = b[i];
        let kind = match c {
            b' ' | b'\t' | b'\r' => {
                while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\r') {
                    i += 1;
                }
                K::Whitespace
            }
            b'\n' => {
                i += 1;
                K::Newline
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                K::Comment
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                keyword(&src[start..i])
            }
            b'0'..=b'9' => {
                let (k, end) = number(b, i);
                i = end;
                k
            }
            _ => {
                let two = if i + 1 < b.len() {
                    &b[i..i + 2]
                } else {
                    &b[i..i + 1]
                };
                let (k, n) = match two {
                    b"->" => (K::Arrow, 2),
                    b"==" => (K::EqEq, 2),
                    b"!=" => (K::NotEq, 2),
                    b"<=" => (K::Le, 2),
                    b">=" => (K::Ge, 2),
                    b"+=" => (K::PlusEq, 2),
                    b"-=" => (K::MinusEq, 2),
                    b"*=" => (K::StarEq, 2),
                    b"/=" => (K::SlashEq, 2),
                    _ => match c {
                        b'(' => (K::LParen, 1),
                        b')' => (K::RParen, 1),
                        b'{' => (K::LBrace, 1),
                        b'}' => (K::RBrace, 1),
                        b'[' => (K::LBracket, 1),
                        b']' => (K::RBracket, 1),
                        b',' => (K::Comma, 1),
                        b':' => (K::Colon, 1),
                        b';' => (K::Semi, 1),
                        b'.' => (K::Dot, 1),
                        b'=' => (K::Eq, 1),
                        b'<' => (K::Lt, 1),
                        b'>' => (K::Gt, 1),
                        b'+' => (K::Plus, 1),
                        b'-' => (K::Minus, 1),
                        b'*' => (K::Star, 1),
                        b'/' => (K::Slash, 1),
                        b'%' => (K::Percent, 1),
                        _ => (K::ErrorToken, 0),
                    },
                };
                if k == K::ErrorToken {
                    // consume one whole UTF-8 character
                    let ch = src[i..].chars().next().unwrap();
                    i += ch.len_utf8();
                    diags.push(
                        Diagnostic::error(
                            "E0001",
                            format!("unexpected character `{ch}`"),
                            Span::new(start as u32, i as u32),
                        )
                        .with_help(
                            "Gobo source uses ASCII punctuation; strings are not in the L0 subset",
                        ),
                    );
                } else {
                    i += n;
                }
                k
            }
        };
        let span = Span::new(start as u32, i as u32);
        if kind == K::Newline {
            nl_pending = true;
        }
        let significant = !kind.is_trivia();
        out.push(Token {
            kind,
            span,
            nl_before: significant && nl_pending,
        });
        if significant {
            nl_pending = false;
        }
    }
    let end = b.len() as u32;
    out.push(Token {
        kind: K::Eof,
        span: Span::new(end, end),
        nl_before: true,
    });
    out
}

fn keyword(s: &str) -> SyntaxKind {
    match s {
        "fn" => K::FnKw,
        "let" => K::LetKw,
        "var" => K::VarKw,
        "if" => K::IfKw,
        "else" => K::ElseKw,
        "while" => K::WhileKw,
        "return" => K::ReturnKw,
        "struct" => K::StructKw,
        "true" => K::TrueKw,
        "false" => K::FalseKw,
        "as" => K::AsKw,
        "and" => K::AndKw,
        "or" => K::OrKw,
        "not" => K::NotKw,
        _ => K::Ident,
    }
}

fn number(b: &[u8], mut i: usize) -> (SyntaxKind, usize) {
    if b[i] == b'0' && matches!(b.get(i + 1), Some(b'x' | b'X')) {
        i += 2;
        while i < b.len() && (b[i].is_ascii_hexdigit() || b[i] == b'_') {
            i += 1;
        }
        return (K::IntLit, i);
    }
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
        i += 1;
    }
    let mut float = false;
    // `1.5` is a float; `1.x` / `1..2` are not (the dot needs a digit after it)
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        float = true;
        i += 1;
        while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
            i += 1;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if b.get(j).is_some_and(u8::is_ascii_digit) {
            float = true;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    (if float { K::FloatLit } else { K::IntLit }, i)
}
