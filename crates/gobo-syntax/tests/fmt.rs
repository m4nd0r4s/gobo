//! `gobo fmt`: golden output, idempotence, and the lossless guarantee (every token and comment
//! survives, in order) over the corpus and over the language's own prelude.
use gobo_syntax::SyntaxKind as K;
use gobo_syntax::fmt::format;
use gobo_syntax::parse_module;

fn tokens(src: &str) -> Vec<(K, String)> {
    let p = parse_module(src);
    let mut out = Vec::new();
    let mut stack = vec![p.tree.root().children()];
    while let Some(it) = stack.last_mut() {
        match it.next() {
            None => {
                stack.pop();
            }
            Some(n) if n.is_token() => {
                if !matches!(n.kind(), K::Whitespace | K::Newline) {
                    out.push((n.kind(), n.text().trim_end().to_string()));
                }
            }
            Some(n) => stack.push(n.children()),
        }
    }
    out
}

fn fmt(src: &str) -> String {
    format(src).unwrap_or_else(|d| panic!("{d:?}"))
}

#[test]
fn spaces_indentation_and_blank_lines_are_normalized() {
    let src = "fn  add( a:int ,b : int )->int{\n  let x=a+b*2\n\n\n\n    if x>3 and not(b==0) {return x} else {   -x  }\n}\n";
    let want = "fn add(a: int, b: int) -> int {\n    let x = a + b * 2\n\n    if x > 3 and not (b == 0) { return x } else { -x }\n}\n";
    assert_eq!(fmt(src), want);
}

#[test]
fn comments_stay_where_they_are() {
    let src = "// header\n\n/// doc\nfn f() -> int {   // after the brace\n// own line, odd indent\n        let a = 1    // trailing\n  // before the tail\n  a\n}\n// footer\n";
    let want = "// header\n\n/// doc\nfn f() -> int { // after the brace\n    // own line, odd indent\n    let a = 1 // trailing\n    // before the tail\n    a\n}\n// footer\n";
    assert_eq!(fmt(src), want);
}

#[test]
fn the_new_syntax_is_spaced_like_the_old() {
    let src = r#"
use game::{a,b}
enum Mood{Idle,Chasing(target:Entity),Searching{last_seen:Vec3}}
fn f<T:Ord>(xs:[T],g:fn(T)->bool)->Result<int,string>{
let m:Map<string,[int]> ={"a":[1,2],"b":[]}
let c=|x:int,y|x+y
let d=||1
match xs.len(){
0|1=>Ok(1),
n if n>2=>Err("x{n}"),
_=>{ let t=(1,"a") ; Ok(t.0) }
}
for(k,v)in m{ }
for i in 0..=10{ }
xs[0]?
-1
}
"#;
    let out = fmt(src);
    for needle in [
        "use game::{a, b}\n",
        "enum Mood { Idle, Chasing(target: Entity), Searching { last_seen: Vec3 } }\n",
        "fn f<T: Ord>(xs: [T], g: fn(T) -> bool) -> Result<int, string> {\n",
        "    let m: Map<string, [int]> = { \"a\": [1, 2], \"b\": [] }\n",
        "    let c = |x: int, y| x + y\n",
        "    let d = || 1\n",
        "    match xs.len() {\n",
        "        0 | 1 => Ok(1),\n",
        "        n if n > 2 => Err(\"x{n}\"),\n",
        "    for (k, v) in m {}\n",
        "    for i in 0..=10 {}\n",
        "    xs[0]?\n",
        "    -1\n",
    ] {
        assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
    }
    assert_eq!(tokens(src), tokens(&out));
    assert_eq!(fmt(&out), out);
}

#[test]
fn a_continued_expression_is_indented_one_level() {
    let src = "fn f() -> int {\nlet x = 1 +\n2 +\n3\nx\n}\n";
    assert_eq!(
        fmt(src),
        "fn f() -> int {\n    let x = 1 +\n        2 +\n        3\n    x\n}\n"
    );
}

#[test]
fn multi_line_argument_lists_and_literals_indent_once() {
    let src = "fn f() {\nfoo(a,\nb,\nc)\nlet m = {\n\"a\": 1,\n\"b\": 2,\n}\n}\n";
    let out = fmt(src);
    assert_eq!(
        out,
        "fn f() {\n    foo(a,\n        b,\n        c)\n    let m = {\n        \"a\": 1,\n        \"b\": 2,\n    }\n}\n"
    );
    assert_eq!(fmt(&out), out);
}

#[test]
fn formatting_is_idempotent_and_lossless_on_the_corpus() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut checked = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let path = e.unwrap().path();
        let src = std::fs::read_to_string(&path).unwrap();
        let p = parse_module(&src);
        if p.diagnostics
            .iter()
            .any(|d| d.severity == gobo_syntax::Severity::Error)
        {
            // a file with errors is refused, not guessed at
            assert!(format(&src).is_err(), "{path:?}");
            continue;
        }
        let once = fmt(&src);
        assert_eq!(tokens(&src), tokens(&once), "{path:?}: tokens changed");
        assert_eq!(fmt(&once), once, "{path:?}: not idempotent");
        // every comment is still there
        let comments = |s: &str| {
            s.lines()
                .filter_map(|l| l.find("//").map(|i| l[i..].trim_end().to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            comments(&src),
            comments(&once),
            "{path:?}: comments changed"
        );
        checked += 1;
    }
    assert!(checked >= 3, "the corpus has clean files");
}

#[test]
fn the_languages_own_prelude_formats_to_itself_twice() {
    // the prelude is real code with generics, closures, loops and comments
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../gobo-core/src/lib.rs");
    let text = std::fs::read_to_string(path).unwrap();
    let start = text.find("r#\"").unwrap() + 3;
    let end = text[start..].find("\"#,").unwrap() + start;
    let methods = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../gobo-core/src/prelude_methods.gobo"),
    )
    .unwrap();
    let joined = format!("{}{methods}", &text[start..end]);
    let src = joined.as_str();
    let once = fmt(src);
    assert_eq!(tokens(src), tokens(&once));
    assert_eq!(fmt(&once), once);
}

#[test]
fn broken_source_is_refused() {
    assert!(format("fn f( {").is_err());
}

#[test]
fn a_string_with_interpolation_is_spaced_inside_the_braces_only() {
    let src = "fn f(a: int) -> string { \"x {a +  1} y {a}\" }\n";
    let out = fmt(src);
    assert!(out.contains("\"x {a + 1} y {a}\""), "{out}");
    assert_eq!(fmt(&out), out);
}

#[test]
fn use_as_keeps_its_spaces() {
    assert_eq!(
        fmt("use pkg::x::lib   as fx\nuse a::{b as c,d}\n"),
        "use pkg::x::lib as fx\nuse a::{b as c, d}\n"
    );
}
