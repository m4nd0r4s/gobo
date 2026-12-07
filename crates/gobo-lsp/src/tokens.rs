//! Semantic tokens: the lexical class of every token from the lossless tree, refined by the name
//! index for identifiers (a function is a function, a field a property, a `coro` carries the
//! `async` modifier). Full and delta encodings (the protocol's result ids), split per line.
use crate::json::{Json, obj};
use crate::resolve::{DefKind, Origin};
use crate::semantic::FileAnalysis;
use crate::workspace::Document;
use gobo_syntax::SyntaxKind as K;
use gobo_syntax::green::Node;

pub const TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "comment",
    "string",
    "number",
    "operator",
    "decorator",
];
pub const MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "defaultLibrary",
    "modification",
    "async",
    "documentation",
];

fn t(name: &str) -> u32 {
    TYPES.iter().position(|n| *n == name).unwrap() as u32
}
fn m(names: &[&str]) -> u32 {
    names
        .iter()
        .map(|n| 1u32 << MODIFIERS.iter().position(|x| x == n).unwrap())
        .sum()
}

pub fn legend() -> Json {
    obj([
        (
            "tokenTypes",
            Json::Arr(TYPES.iter().map(|s| (*s).into()).collect()),
        ),
        (
            "tokenModifiers",
            Json::Arr(MODIFIERS.iter().map(|s| (*s).into()).collect()),
        ),
    ])
}

/// `(start, end, type, modifiers)` of the classified tokens in source order.
fn classify(doc: &Document, a: &FileAnalysis) -> Vec<(u32, u32, u32, u32)> {
    let mut out = Vec::new();
    let mut prev_sig: Option<K> = None;
    fn go<'t>(n: Node<'t>, f: &mut dyn FnMut(Node<'t>)) {
        if n.is_token() {
            f(n);
        } else {
            for c in n.children() {
                go(c, f);
            }
        }
    }
    let ix = &a.index;
    // definitions and references by start offset
    let mut at: std::collections::HashMap<u32, (usize, bool)> = std::collections::HashMap::new();
    for (i, d) in ix.defs.iter().enumerate() {
        if d.origin == Origin::User && !d.span.is_empty() {
            at.insert(d.span.start, (i, true));
        }
    }
    for r in &ix.refs {
        at.entry(r.span.start).or_insert((r.def, false));
    }
    go(doc.parsed.tree.root(), &mut |n| {
        let k = n.kind();
        let sp = n.span();
        let class = if k == K::Comment {
            let doc_comment = n.text().starts_with("///");
            Some((
                t("comment"),
                if doc_comment {
                    m(&["documentation"])
                } else {
                    0
                },
            ))
        } else if k.is_trivia() {
            None
        } else if matches!(k, K::StringLit | K::StrBegin | K::StrMid | K::StrEnd) {
            Some((t("string"), 0))
        } else if matches!(k, K::IntLit | K::FloatLit) {
            Some((t("number"), 0))
        } else if k.is_keyword() {
            Some((t("keyword"), 0))
        } else if k == K::Ident {
            if prev_sig == Some(K::At) {
                Some((t("decorator"), 0))
            } else if let Some(&(id, decl)) = at.get(&sp.start) {
                let d = &ix.defs[id];
                let (ty, mut mods) = match d.kind {
                    DefKind::Function | DefKind::HostFn | DefKind::System | DefKind::Coro => {
                        ("function", 0)
                    }
                    DefKind::Method | DefKind::CoroMethod => ("method", 0),
                    DefKind::Struct
                    | DefKind::Data
                    | DefKind::Component
                    | DefKind::Resource
                    | DefKind::Message => ("struct", 0),
                    DefKind::Event => ("event", 0),
                    DefKind::Enum => ("enum", 0),
                    DefKind::Variant => ("enumMember", 0),
                    DefKind::Trait => ("interface", 0),
                    DefKind::Behaviour => ("class", 0),
                    DefKind::TypeParam => ("typeParameter", 0),
                    DefKind::Export | DefKind::State | DefKind::Field => ("property", 0),
                    DefKind::Param | DefKind::SelfParam => ("parameter", 0),
                    DefKind::Local => ("variable", 0),
                    DefKind::Hook => ("event", 0),
                    DefKind::Module | DefKind::Test => ("namespace", 0),
                };
                if decl {
                    mods |= m(&["declaration"]);
                }
                if d.coro {
                    mods |= m(&["async"]);
                }
                if d.origin != Origin::User {
                    mods |= m(&["defaultLibrary"]);
                }
                if d.kind == DefKind::Local
                    && !a
                        .core
                        .trace
                        .locals
                        .iter()
                        .any(|l| l.span == d.span && l.mutable)
                {
                    mods |= m(&["readonly"]);
                }
                Some((t(ty), mods))
            } else {
                None
            }
        } else {
            None
        };
        if !k.is_trivia() {
            prev_sig = Some(k);
        }
        if let Some((ty, mods)) = class {
            out.push((sp.start, sp.end, ty, mods));
        }
    });
    out
}

/// The protocol's flat `[deltaLine, deltaStart, length, type, modifiers]*` array.
pub fn encode(doc: &Document, a: &FileAnalysis) -> Vec<u32> {
    let mut data = Vec::new();
    let (mut pl, mut pc) = (0u32, 0u32);
    for (s, e, ty, mods) in classify(doc, a) {
        // a token that spans lines is cut per line
        let mut from = s;
        while from < e {
            let line = doc.lines.line_of(from);
            let line_end = doc.lines.line_start(line + 1).min(doc.text.len() as u32);
            let to = e.min(line_end);
            let slice = &doc.text[from as usize..to as usize];
            let slice_trim = slice.trim_end_matches(['\n', '\r']);
            if !slice_trim.is_empty() {
                let p = doc.pos(from);
                let len = doc
                    .lines
                    .pos(&doc.text, from + slice_trim.len() as u32)
                    .character
                    - p.character;
                let dl = p.line - pl;
                let dc = if dl == 0 {
                    p.character - pc
                } else {
                    p.character
                };
                data.extend_from_slice(&[dl, dc, len, ty, mods]);
                pl = p.line;
                pc = p.character;
            }
            from = to;
        }
    }
    data
}

pub fn full(doc: &Document, a: &FileAnalysis, result_id: &str) -> Json {
    obj([
        ("resultId", result_id.into()),
        (
            "data",
            Json::Arr(encode(doc, a).into_iter().map(Json::from).collect()),
        ),
    ])
}

/// A delta against a previous array: one edit over the part that changed.
pub fn delta(old: &[u32], new: &[u32], result_id: &str) -> Json {
    let p = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let s = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(old.len().min(new.len()) - p)
        .take_while(|(a, b)| a == b)
        .count();
    let edits = if p == old.len() && p == new.len() {
        vec![]
    } else {
        vec![obj([
            ("start", p.into()),
            ("deleteCount", (old.len() - p - s).into()),
            (
                "data",
                Json::Arr(
                    new[p..new.len() - s]
                        .iter()
                        .map(|v| Json::from(*v))
                        .collect(),
                ),
            ),
        ])]
    };
    obj([("resultId", result_id.into()), ("edits", Json::Arr(edits))])
}
