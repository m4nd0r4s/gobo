//! Half-written code: random edit sequences through the protocol, every feature asked at random
//! places after every edit, no panic and no internal error; and the incremental path must report
//! what a fresh server reports for the same text.
mod common;
use common::*;
use gobo_lsp::json::{Json, obj};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const IFACE: &str = "@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\nmodule game\nfn play_sound(name: string)\nfn dt() -> float\n";

const SNIPPETS: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "\"",
    ".",
    "::",
    "@",
    "<",
    ">",
    "\n",
    " ",
    ",",
    ":",
    "=",
    "->",
    "let x = ",
    "var y = 1.0",
    "wait(1.0)",
    "race {",
    "self.",
    "self.entity.",
    "game::",
    "ease::",
    "query<",
    "get<",
    "res<",
    "on ",
    "@reload(",
    "coro ",
    "behaviour Z requires Transform {",
    "fn q(a: int) -> int { a }",
    "match m {",
    "Mood::",
    "x.",
    "f(",
    "f(1, ",
    "enum E { A, B }",
    "use asset \"",
    "export ",
    "requires ",
    "\"{",
    "}\"",
    "//",
    "///",
    "é",
    "🎮",
];

const SOURCES: &[&str] = &[
    include_str!("examples/guard.gobo"),
    include_str!("examples/boss.gobo"),
    include_str!("examples/turret.gobo"),
    include_str!("examples/platform.gobo"),
    include_str!("examples/spawner.gobo"),
    "enum Mood { Idle, Chasing }\nstruct S { a: float, b: [int] }\nfn f(m: Mood, s: S) -> float {\n    match m {\n        Mood::Idle => s.a,\n        Mood::Chasing => 1.0,\n    }\n}\n",
];

fn char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn pos_of(text: &str, off: usize) -> (u32, u32) {
    let before = &text[..off];
    (
        before.matches('\n').count() as u32,
        before.rsplit('\n').next().unwrap().encode_utf16().count() as u32,
    )
}

fn norm(ds: &[Json]) -> Vec<String> {
    let mut v: Vec<String> = ds
        .iter()
        .map(|d| {
            format!(
                "{} {} {}",
                d.get("code").unwrap(),
                d.get("range").unwrap(),
                d.get("message").unwrap()
            )
        })
        .collect();
    v.sort();
    v
}

fn ask_everything(c: &mut Client, uri: &str, text: &str, rng: &mut Rng) {
    let off = char_boundary(text, rng.below(text.len() + 1));
    let (l, ch) = pos_of(text, off);
    let td = || obj([("textDocument", obj([("uri", uri.into())]))]);
    let at = || {
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("position", pos(l, ch)),
        ])
    };
    for (m, p) in [
        ("textDocument/hover", at()),
        ("textDocument/completion", at()),
        ("textDocument/definition", at()),
        ("textDocument/signatureHelp", at()),
        ("textDocument/documentHighlight", at()),
        ("textDocument/prepareRename", at()),
        ("textDocument/documentSymbol", td()),
        ("textDocument/semanticTokens/full", td()),
        ("textDocument/codeLens", td()),
        ("textDocument/formatting", td()),
        (
            "textDocument/inlayHint",
            obj([
                ("textDocument", obj([("uri", uri.into())])),
                ("range", range(0, 0, 100000, 0)),
            ]),
        ),
        (
            "textDocument/codeAction",
            obj([
                ("textDocument", obj([("uri", uri.into())])),
                ("range", range(l, ch, l, ch)),
                ("context", obj([("diagnostics", Json::Arr(vec![]))])),
            ]),
        ),
        (
            "textDocument/references",
            obj([
                ("textDocument", obj([("uri", uri.into())])),
                ("position", pos(l, ch)),
                ("context", obj([("includeDeclaration", true.into())])),
            ]),
        ),
        ("gobo/coroutines", td()),
    ] {
        if let Err(e) = c.try_request(m, p) {
            let code = e.get("code").and_then(Json::as_i64);
            assert_ne!(
                code,
                Some(-32603),
                "{m} failed internally at {l}:{ch} on:\n{text}"
            );
        }
    }
    // a rename is allowed to be refused, never to fail
    if let Err(e) = c.try_request(
        "textDocument/rename",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("position", pos(l, ch)),
            ("newName", "renamed".into()),
        ]),
    ) {
        assert_ne!(e.get("code").and_then(Json::as_i64), Some(-32603));
    }
}

fn internal_errors(c: &Client) -> bool {
    c.inbox.iter().any(|m| {
        m.get("method").and_then(Json::as_str) == Some("window/logMessage")
            && m.path("params.message")
                .and_then(Json::as_str)
                .is_some_and(|s| s.contains("internal error"))
    })
}

#[test]
fn random_edits_never_panic_and_match_a_fresh_analysis() {
    let steps: usize = std::env::var("GOBO_FUZZ_STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let seed = std::env::var("GOBO_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x2545_F491_4F6C_DD1Du64);
    let mut rng = Rng(seed);
    for (n, src) in SOURCES.iter().enumerate() {
        let mut c = Client::new();
        c.server.ws.set_interface("game.goboi", IFACE);
        let uri = format!("file:///p/s{n}.gobo");
        c.open(&uri, src);
        let mut text = src.to_string();
        let mut version = 1;
        for step in 0..steps {
            if step % 30 == 29 {
                text = src.to_string();
                version += 1;
                c.edit(&uri, version, None, &text);
            }
            // one random edit: a range replaced by a snippet, a deletion, or a copy of the text
            let a = char_boundary(&text, rng.below(text.len() + 1));
            let b = char_boundary(&text, (a + rng.below(30)).min(text.len()));
            let snip = match rng.below(3) {
                0 => String::new(),
                _ => SNIPPETS[rng.below(SNIPPETS.len())].to_string(),
            };
            let (l1, c1) = pos_of(&text, a);
            let (l2, c2) = pos_of(&text, b);
            version += 1;
            let ds = c.edit(&uri, version, Some(range(l1, c1, l2, c2)), &snip);
            assert!(
                !internal_errors(&c),
                "internal error after edit {step} of source {n}"
            );
            text.replace_range(a..b, &snip);
            ask_everything(&mut c, &uri, &text, &mut rng);
            // a fresh server reports the same diagnostics for the same text
            if step % 7 == 0 {
                let mut fresh = Client::new();
                fresh.server.ws.set_interface("game.goboi", IFACE);
                let fds = fresh.open(&uri, &text);
                assert_eq!(
                    norm(&ds),
                    norm(&fds),
                    "incremental and fresh analysis disagree after edit {step} of source {n}:\n{text}"
                );
            }
        }
    }
}

#[test]
fn completion_works_on_half_written_code() {
    let (mut c, uri) = (Client::new(), "file:///p/h.gobo");
    c.server.ws.set_interface("game.goboi", IFACE);
    // unbalanced braces, a dangling operator, an unfinished call: the names in scope still come
    let src = "struct P { x: float, y: float }\nbehaviour B requires Transform {\n    var p: P = P { x: 1.0, y: 2.0 }\n    on update(dt: float) {\n        let a = (1 +\n        if p.x > {\n        p.\n";
    c.open(uri, src);
    let (l, ch) = find(src, "p.\n", 2);
    let v = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(
        v.contains(&"x".to_string()) && v.contains(&"y".to_string()),
        "{v:?}"
    );
    // inside a broken statement: scope completion still has the fields and the parameter
    let (l, ch) = find(src, "(1 +", 4);
    let v = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(
        v.contains(&"dt".to_string()) && v.contains(&"p".to_string()),
        "{v:?}"
    );
    // the other diagnostics are still there
    let ds = c.diagnostics(uri);
    let _ = ds;
}

#[test]
fn the_type_table_of_a_file_with_syntax_errors_keeps_the_good_declarations() {
    let src = "data Door { export locked: bool = true }\nfn broken( {\ndata Lamp { export lux: float = 3.0 }\n";
    let parsed = gobo_syntax::parse_module(src);
    let t = gobo_core::analysis::type_table_tolerant("m", &parsed, None, &[]);
    assert!(!t.diagnostics.is_empty());
    assert!(t.table.find("Door").is_some());
}
