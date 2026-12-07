//! The check that keeps going (`gobo_core::analysis`): every stage reports on half-written code,
//! diagnostics carry related locations and machine-applicable fixes, and the type table of a file
//! with errors still lists what checked.
use gobo_core::analysis::{Analysis, analyze, type_table_tolerant};
use gobo_syntax::edit::{TextEdit, apply_edits};
use gobo_syntax::{Diagnostic, parse_interface, parse_module};

fn run(src: &str) -> Analysis {
    analyze(&parse_module(src), None, &[], true)
}

const TRANSFORM: &str = "use math::{Quat, Vec3}\n\n@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n";

fn run_with(src: &str, iface: &str) -> Analysis {
    let ip = parse_interface(iface);
    analyze(&parse_module(src), Some(&ip), &[], true)
}

fn fixed(src: &str, d: &Diagnostic, n: usize) -> String {
    let edits: Vec<TextEdit> = d.fixes[n]
        .edits
        .iter()
        .map(|(s, t)| TextEdit::replace(*s, t.clone()))
        .collect();
    apply_edits(src, &edits).unwrap()
}

fn code<'a>(a: &'a Analysis, c: &str) -> &'a Diagnostic {
    a.diagnostics
        .iter()
        .find(|d| d.code == c)
        .unwrap_or_else(|| panic!("no {c} in {:?}", a.diagnostics))
}

#[test]
fn every_stage_reports_on_a_broken_file() {
    // a syntax error, a type error and an unknown name in three different items
    let src = "fn a() -> int { 1 + }\nfn b() -> int { \"x\" }\nfn c() -> int { nope }\n";
    let a = run(src);
    let codes: Vec<_> = a.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&"E0008"), "{codes:?}");
    assert!(codes.contains(&"E0100"), "{codes:?}");
    assert!(codes.contains(&"E0101"), "{codes:?}");
    // in source order
    let starts: Vec<_> = a.diagnostics.iter().map(|d| d.span.start).collect();
    assert!(starts.windows(2).all(|w| w[0] <= w[1]));
}

#[test]
fn the_type_trace_names_expressions_and_locals() {
    let src = "fn f(n: int) -> float {\n    let x = 2.5\n    let ys = [1, 2]\n    x * 2.0\n}\n";
    let a = run(src);
    assert!(a.diagnostics.is_empty(), "{:?}", a.diagnostics);
    let at = |needle: &str| {
        let s = src.find(needle).unwrap() as u32;
        a.trace
            .locals
            .iter()
            .find(|l| l.span.start == s)
            .map(|l| a.ty_name(l.ty))
    };
    assert_eq!(at("n: int").as_deref(), Some("int"));
    assert_eq!(at("x = ").as_deref(), Some("float"));
    assert_eq!(at("ys").as_deref(), Some("[int]"));
    // no entry points outside the file (the prelude is not traced)
    assert!(
        a.trace
            .exprs
            .iter()
            .all(|(s, _)| s.end as usize <= src.len())
    );
    let call_ty = a
        .trace
        .exprs
        .iter()
        .find(|(s, _)| s.text(src) == "x * 2.0")
        .map(|(_, t)| a.ty_name(*t));
    assert_eq!(call_ty.as_deref(), Some("float"));
}

#[test]
fn rename_fix_for_a_misspelled_local() {
    let src = "fn f(speed: float) -> float { spead * 2.0 }\n";
    let a = run(src);
    let d = code(&a, "E0101");
    assert_eq!(d.fixes.len(), 1);
    let new = fixed(src, d, 0);
    assert!(new.contains("speed * 2.0"));
    assert!(run(&new).diagnostics.is_empty());
}

#[test]
fn convert_fixes_for_int_and_float() {
    let src = "fn f(n: int) -> float { n }\nfn g() -> int { 2.5 }\n";
    let a = run(src);
    let ds: Vec<_> = a.diagnostics.iter().filter(|d| d.code == "E0100").collect();
    assert_eq!(ds.len(), 2, "{:?}", a.diagnostics);
    let one = fixed(src, ds[0], 0);
    assert!(one.contains("n as float"), "{one}");
    let two = fixed(src, ds[1], 0);
    assert!(two.contains("2.5 as int"), "{two}");
    // the expected type's origin is a related label
    assert!(
        ds[0]
            .labels
            .iter()
            .any(|l| l.message.contains("expected `float`")),
        "{:?}",
        ds[0].labels
    );
}

#[test]
fn missing_match_arm_fix() {
    let src = "enum Mood { Idle, Chasing, Hiding }\nfn f(m: Mood) -> int {\n    match m {\n        Mood::Idle => 1,\n        Mood::Chasing => 2\n    }\n}\n";
    let a = run(src);
    let d = code(&a, "E0180");
    assert!(d.message.contains("Mood::Hiding"), "{}", d.message);
    let new = fixed(src, d, 0);
    assert!(
        new.contains("Mood::Hiding => fail(\"not handled\"),"),
        "{new}"
    );
    let again = run(&new);
    assert!(
        again.diagnostics.is_empty(),
        "{:?}\n{new}",
        again.diagnostics
    );
    // with a trailing comma already there
    let src2 = src.replace("Mood::Chasing => 2\n", "Mood::Chasing => 2,\n");
    let a2 = run(&src2);
    let new2 = fixed(&src2, code(&a2, "E0180"), 0);
    assert!(run(&new2).diagnostics.is_empty(), "{new2}");
}

#[test]
fn requires_transform_fix() {
    let src = "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct Door {\n}\n\nimpl Door {\n    @on(update) fn update(var self, dt: float) {\n        self.transform.translation.y = 1.0\n    }\n}\n";
    let a = run_with(src, TRANSFORM);
    let d = code(&a, "E0221");
    let new = fixed(src, d, 0);
    assert!(
        new.contains("@behaviour(requires: [Transform])\nstruct Door"),
        "{new}"
    );
    let again = run_with(&new, TRANSFORM);
    assert!(again.diagnostics.is_empty(), "{:?}", again.diagnostics);
    // joining an existing list
    let iface = format!("{TRANSFORM}@component struct Name {{ id: int }}\n");
    let src2 = src.replace("@behaviour\n", "@behaviour(requires: [Name])\n");
    let a2 = run_with(&src2, &iface);
    let d2 = code(&a2, "E0221");
    assert!(fixed(&src2, d2, 0).contains("requires: [Name, Transform]"));
}

#[test]
fn calling_a_function_without_parentheses_offers_the_call() {
    let iface = "module time\nfn dt() -> float\n";
    let src = "fn f() -> float { time::dt * 2.0 }\nuse time\n";
    let a = run_with(src, iface);
    let d = code(&a, "E0101");
    assert!(
        d.message.contains("is a function, not a value"),
        "{}",
        d.message
    );
    assert_eq!(d.fixes[0].title, "Did you mean `time::dt()`?");
    let new = fixed(src, d, 0);
    assert!(new.contains("time::dt() * 2.0"), "{new}");
    assert!(run_with(&new, iface).diagnostics.is_empty());
    // a local function
    let src2 = "fn one() -> float { 1.0 }\nfn f() -> float { one + 1.0 }\n";
    let a2 = run(src2);
    assert!(fixed(src2, code(&a2, "E0101"), 0).contains("one() + 1.0"));
}

#[test]
fn e0230_names_the_call_chain() {
    let src = "use ecs::{@behaviour, @on}\nuse time::wait\n\n@behaviour\nstruct B {\n}\n\nimpl B {\n    @on(update) fn update(var self, dt: float) {\n        self.chase()\n    }\n    coro chase() {\n        self.patrol()\n    }\n    coro patrol() {\n        wait(1.0)\n    }\n}\n";
    let a = run(src);
    let d = code(&a, "E0230");
    // the primary span is the call in the hook; the labels are the hops
    assert_eq!(d.span.text(src), "self.chase()");
    let labels: Vec<_> = d
        .labels
        .iter()
        .map(|l| (l.span.text(src), &l.message))
        .collect();
    assert!(
        labels
            .iter()
            .any(|(t, m)| *t == "self.patrol()" && m.contains("calls `patrol`")),
        "{labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|(t, m)| t.starts_with("wait") && m.contains("suspends here")),
        "{labels:?}"
    );
}

#[test]
fn tolerant_table_lists_what_checked() {
    let src = "/// A door.\ndata Door {\n    export locked: bool = true\n    @range(0.0, 1.0) export open: float = 0.0\n}\nstruct Broken { x: Nope }\ndata Light { export lux: float = 3.0 }\nfn f( {\n";
    let parsed = parse_module(src);
    let t = type_table_tolerant("doors", &parsed, None, &[]);
    assert!(!t.diagnostics.is_empty());
    let names: Vec<_> = t.table.types.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&"Door"), "{names:?}");
    assert!(names.contains(&"Light"), "{names:?}");
    // a declaration with an error in it is left out
    assert!(!names.contains(&"Broken"), "{names:?}");
    let door = t.table.find("Door").unwrap();
    assert_eq!(door.doc, "A door.");
    assert_eq!(door.fields.len(), 2);
    // the strict table refuses the same text
    assert!(gobo_core::schema::type_table("doors", src, &[]).is_err());
}

#[test]
fn analysis_of_a_clean_file_matches_the_strict_check() {
    for src in [
        include_str!("../../gobo-syntax/tests/corpus/weapon.gobo"),
        include_str!("../../gobo-syntax/tests/corpus/trees.gobo"),
    ] {
        let strict = gobo_core::check_source(src, &[], true)
            .err()
            .unwrap_or_default();
        let a = run(src);
        assert_eq!(
            strict.len(),
            a.diagnostics.len(),
            "{strict:?}\n{:?}",
            a.diagnostics
        );
    }
}

#[test]
fn spans_are_inside_the_file() {
    let src = "fn f() { let x = [1, 2 }\n";
    let a = run(src);
    for d in &a.diagnostics {
        assert!(d.span.end as usize <= src.len() && d.span.start <= d.span.end);
    }
}
