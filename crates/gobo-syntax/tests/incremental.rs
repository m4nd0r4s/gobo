//! The incremental re-parse must be indistinguishable from a full parse: for every edit of a
//! corpus file (inserts, deletes and replacements of tokens, braces, quotes, comments, whole
//! lines, in the middle of items and across them) the tree dump, the AST and the diagnostics of
//! `reparse(old, new)` equal those of `parse_module(new)`, and chains of edits stay equal.
//! `GOBO_FUZZ_STEPS=20000 GOBO_FUZZ_SEED=n` runs a longer chain per corpus file.
use gobo_syntax::incremental::reparse;
use gobo_syntax::{Parsed, parse_interface, parse_module};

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

const SNIPPETS: &[&str] = &[
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "\"",
    "\"hi {x}\"",
    "//",
    "// c\n",
    "///doc\n",
    "\n",
    "\n\n",
    " ",
    "fn f() { }",
    "fn g(x: int) -> int { x }",
    "struct S { a: int }",
    "use ecs::@behaviour\n\n@behaviour\nstruct B { }",
    "@export ",
    "@reload(finish) ",
    "let x = 1",
    "var y = 2.5",
    "if a { b } else { c }",
    "match m { _ => 1 }",
    "race { wait(1.0) }",
    "coro ",
    "on update(dt) { }",
    ";",
    ",",
    "->",
    "::",
    ".",
    "?",
    "..=",
    "é",
    "→",
    "use asset \"a/b.ron\" as m\n",
    "requires Transform",
    "x + ",
    "enum E { A, B(int) }",
    "export ",
    "impl S { fn m(self) -> int { 1 } }",
    "0x",
    "1.5e",
    "'",
    "\\",
    "/*",
    "*/",
];

fn corpus() -> Vec<(String, String)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");
    let mut v = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        v.push((
            p.file_name().unwrap().to_string_lossy().into_owned(),
            std::fs::read_to_string(&p).unwrap(),
        ));
    }
    v.sort();
    v
}

fn norm(p: &Parsed) -> Vec<String> {
    let mut v: Vec<String> = p
        .diagnostics
        .iter()
        .map(|d| {
            format!(
                "{}@{}..{} {} {:?} {:?} {:?}",
                d.code, d.span.start, d.span.end, d.message, d.labels, d.help, d.fixes
            )
        })
        .collect();
    v.sort();
    v
}

fn assert_same(inc: &Parsed, new: &str, ctx: &str) {
    let full = parse_module(new);
    let (a, b) = (inc.tree.debug_dump(), full.tree.debug_dump());
    if a != b {
        let l = a
            .lines()
            .zip(b.lines())
            .position(|(x, y)| x != y)
            .unwrap_or(0);
        let show = |t: &str| {
            t.lines()
                .skip(l.saturating_sub(3))
                .take(8)
                .collect::<Vec<_>>()
                .join("\n")
        };
        panic!(
            "tree: {ctx}\n--- incremental (line {l})\n{}\n--- full\n{}",
            show(&a),
            show(&b)
        );
    }
    assert_eq!(norm(inc), norm(&full), "diagnostics: {ctx}");
    assert_eq!(
        format!("{:?}", inc.module),
        format!("{:?}", full.module),
        "module: {ctx}"
    );
    assert_eq!(inc.tree.text_from_tokens(), new);
    assert_eq!(inc.item_marks, full.item_marks, "item marks: {ctx}");
    assert_eq!(
        inc.lexer_diagnostics, full.lexer_diagnostics,
        "lexer diagnostics: {ctx}"
    );
}

fn char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn random_edit(rng: &mut Rng, src: &str) -> String {
    let at = char_boundary(src, rng.below(src.len() + 1));
    let kind = rng.below(5);
    let len = match kind {
        0 => 0,
        1 => 1 + rng.below(3),
        2 => 1 + rng.below(40),
        _ => rng.below(8),
    };
    let end = char_boundary(src, (at + len).min(src.len()));
    let text = match rng.below(4) {
        0 => String::new(),
        1 => SNIPPETS[rng.below(SNIPPETS.len())].to_string(),
        2 => format!(
            "{}{}",
            SNIPPETS[rng.below(SNIPPETS.len())],
            SNIPPETS[rng.below(SNIPPETS.len())]
        ),
        _ => {
            // copy a piece of the file itself
            let a = char_boundary(src, rng.below(src.len() + 1));
            let b = char_boundary(src, (a + rng.below(60)).min(src.len()));
            src[a..b].to_string()
        }
    };
    format!("{}{}{}", &src[..at], text, &src[end..])
}

#[test]
fn incremental_matches_full_parse() {
    let seed = std::env::var("GOBO_FUZZ_SEED")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0x9e37_79b9_7f4a_7c15u64);
    let steps: usize = std::env::var("GOBO_FUZZ_STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(400);
    let mut rng = Rng(seed);
    let (mut inc_count, mut total) = (0usize, 0usize);
    for (name, src) in corpus() {
        let mut old = parse_module(&src);
        let mut text = src.clone();
        // one chain of edits per file, restarting from the original now and then
        for step in 0..steps {
            if step % 25 == 0 {
                text = src.clone();
                old = parse_module(&text);
            }
            let new = random_edit(&mut rng, &text);
            let (p, info) = reparse(&old, &new, false);
            assert_same(&p, &new, &format!("{name} step {step}: {}", info.why_full));
            total += 1;
            inc_count += usize::from(info.incremental);
            text = new;
            old = p;
        }
    }
    // most edits of a normal file are patched, not re-parsed
    assert!(
        inc_count * 3 > total,
        "only {inc_count} of {total} edits were incremental"
    );
}

#[test]
fn incremental_matches_full_parse_for_interfaces() {
    let src =
        "module game\nfn play(name: string)\n/// doc\nfn dt() -> float\nmodule other\nfn x()\n";
    let mut rng = Rng(7);
    let mut old = parse_interface(src);
    let mut text = src.to_string();
    for step in 0..300 {
        if step % 20 == 0 {
            text = src.to_string();
            old = parse_interface(&text);
        }
        let new = random_edit(&mut rng, &text);
        let (p, _) = reparse(&old, &new, true);
        let full = parse_interface(&new);
        assert_eq!(p.tree.debug_dump(), full.tree.debug_dump(), "step {step}");
        assert_eq!(norm(&p), norm(&full), "step {step}");
        text = new;
        old = p;
    }
}

#[test]
fn a_typing_session_is_incremental() {
    // type a function character by character at the end of a file, then edit inside it
    let base = "struct A { x: int }\n\nfn first() -> int { 1 }\n\nfn third() -> int { 3 }\n";
    let typed = "fn second(a: int) -> int {\n    let b = a + 1\n    b * 2\n}\n";
    let mut text = base.to_string();
    let mut old = parse_module(&text);
    let at = base.find("fn third").unwrap();
    let mut full_parses = 0;
    for i in 1..=typed.len() {
        if !typed.is_char_boundary(i) {
            continue;
        }
        let new = format!("{}{}\n{}", &base[..at], &typed[..i], &base[at..]);
        let (p, info) = reparse(&old, &new, false);
        assert_same(&p, &new, &format!("typing {i}"));
        full_parses += usize::from(!info.incremental);
        old = p;
        text = new;
    }
    assert!(text.contains("b * 2"));
    // an unbalanced `{` while typing may force a full parse, but not on most keystrokes
    assert!(
        full_parses * 2 < typed.len(),
        "{full_parses} full parses of {}",
        typed.len()
    );
}

#[test]
fn reparse_touches_only_the_edited_item() {
    let mut src = String::new();
    for i in 0..200 {
        src.push_str(&format!(
            "fn f{i}(x: int) -> int {{\n    let y = x + {i}\n    y * 2\n}}\n\n"
        ));
    }
    let old = parse_module(&src);
    let at = src.find("let y = x + 100").unwrap() + "let y = x + 100".len();
    let new = format!("{}0{}", &src[..at], &src[at..]);
    let (p, info) = reparse(&old, &new, false);
    assert!(info.incremental, "{}", info.why_full);
    assert!(
        info.reparsed_bytes < 300,
        "reparsed {} of {} bytes",
        info.reparsed_bytes,
        new.len()
    );
    assert_same(&p, &new, "one item");
}
