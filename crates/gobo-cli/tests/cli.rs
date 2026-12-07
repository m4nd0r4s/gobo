//! End to end: the `gobo` binary on a script, an instance and a REPL session.
use std::io::Write;
use std::process::{Command, Stdio};

const SCRIPT: &str = r#"
use editor::Problem
use editor::{@menu, @range, @shortcut}
use editor::@data
use editor::@validate
@data struct Weapon {
    export @range(1, 500) damage: float = 10.0
    export @range(0.05, 5) cooldown: float = 0.8
}
@validate(Weapon) fn validate_weapon(self) -> [Problem] {
    var out: [Problem] = []
    if self.damage / self.cooldown > 400.0 { out.push(Problem::warn("too strong", "damage")) }
    if self.cooldown < 0.1 { out.push(Problem::error("too fast", "cooldown")) }
    out
}
@menu("Edit/Double") @shortcut("cmd+d")
fn double(x: int) -> int { x * 2 }
fn greet(name: string) -> string { "hi {name}!" }
"#;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gobo"))
}

fn tmp(name: &str, text: &str) -> String {
    let dir = std::env::temp_dir().join(format!("gobo-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().into_owned()
}

#[test]
fn check_schema_run_and_validate() {
    let f = tmp("weapon.gobo", SCRIPT);
    let o = bin().args(["check", &f]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));

    let o = bin().args(["schema", &f]).output().unwrap();
    let ron = String::from_utf8_lossy(&o.stdout);
    assert!(ron.contains("Data("), "{ron}");
    assert!(ron.contains("range: (1.0, 500.0)"), "{ron}");
    assert!(ron.contains("menu: Some(\"Edit/Double\")"), "{ron}");
    assert!(ron.contains("shortcut: Some(\"cmd+d\")"), "{ron}");
    let o = bin().args(["schema", &f, "--json"]).output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("{\"version\":2"));

    let o = bin().args(["run", &f, "double", "21"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "42");
    let o = bin().args(["run", &f, "greet", "ada"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "\"hi ada!\"");

    let ok = tmp("a.data.ron", "(damage: 20.0)");
    let o = bin()
        .args(["validate", &f, "Weapon", &ok])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    let warn = tmp("b.data.ron", "(damage: 450.0, cooldown: 1.0)");
    let o = bin()
        .args(["validate", &f, "Weapon", &warn])
        .output()
        .unwrap();
    assert!(o.status.success(), "a warning is not a failure");
    assert!(String::from_utf8_lossy(&o.stdout).contains("warning:"));
    let bad = tmp("c.data.ron", "(cooldown: 0.05)");
    let o = bin()
        .args(["validate", &f, "Weapon", &bad])
        .output()
        .unwrap();
    assert!(!o.status.success(), "an error problem fails the command");
    assert!(String::from_utf8_lossy(&o.stdout).contains("error:"));
}

#[test]
fn check_reports_errors_with_codes() {
    let f = tmp("bad.gobo", "fn f() -> int { \"a\" }\n");
    let o = bin().args(["check", &f]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("error[E0100]"));
}

#[test]
fn repl_session() {
    let mut child = bin()
        .arg("repl")
        .env("GOBO_REPL_QUIET", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = "1 + 2 * 3\nfn sq(x: int) -> int { x * x }\nsq(12)\nstruct P { x: float, y: float }\nP { x: 1.0, y: 2.5 }\n[1, 2, 3]\n\"a\" + \"b\"\nsq(true)\nSome(4)\n1 / 0\n:defined\n:quit\n";
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "7");
    assert_eq!(lines[1], "defined `sq`");
    assert_eq!(lines[2], "144");
    assert_eq!(lines[3], "defined `P`");
    assert_eq!(lines[4], "{ x: 1.0, y: 2.5 }");
    assert_eq!(lines[5], "[1, 2, 3]");
    assert_eq!(lines[6], "\"ab\"");
    assert!(lines[7].starts_with("error[E0100]"), "{text}");
    assert!(text.contains("Some(4)"), "{text}");
    assert!(text.contains("division by zero"), "{text}");
    assert!(text.contains("sq, P"), "{text}");
}

const TESTS: &str = r#"
use editor::@test
fn square(x: int) -> int { x * x }

@test("squares add up") fn squares_add_up() {
    assert_eq(square(3) + square(4), square(5))
    assert(square(2) == 4, "two squared")
}

@test("strings compare") fn strings_compare() {
    assert_eq("a" + "b", "ab")
    assert_ne(square(2), 5)
}

@test fn attribute_form() {
    assert(true)
}

@test("a failing equality") fn a_failing_equality() {
    let got = square(3)
    assert_eq(got, 10)
}

@test("an explicit failure") fn an_explicit_failure() {
    fail("this one is meant to fail")
}

@test("a trap is a failure too") fn a_trap_is_a_failure_too() {
    let xs = [1, 2, 3]
    let i = 7
    assert(xs[i] == 0)
}
"#;

#[test]
fn gobo_test_runs_blocks_reports_ci_style_and_writes_junit() {
    let f = tmp("tests.gobo", TESTS);
    let junit = tmp("report.xml", "");
    let o = bin()
        .args(["test", &f, "--junit", &junit])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(o.status.code(), Some(1), "{out}");
    for line in [
        "test squares add up ... ok",
        "test strings compare ... ok",
        "test attribute_form ... ok",
        "test a failing equality ... FAILED",
        "test an explicit failure ... FAILED",
        "test a trap is a failure too ... FAILED",
    ] {
        assert!(out.contains(line), "missing `{line}` in:\n{out}");
    }
    assert!(out.contains("left: 9"), "{out}");
    assert!(out.contains("right: 10"), "{out}");
    assert!(out.contains("this one is meant to fail"), "{out}");
    assert!(out.contains("list index out of bounds"), "{out}");
    assert!(out.contains(&format!("at {f}:")), "locations: {out}");
    assert!(
        out.contains("test result: FAILED. 3 passed; 3 failed"),
        "{out}"
    );
    let xml = std::fs::read_to_string(&junit).unwrap();
    assert!(xml.contains("tests=\"6\" failures=\"3\""), "{xml}");
    assert!(xml.contains("<failure message="), "{xml}");

    // a filter runs only the matching tests, and an all-green run exits 0
    let o = bin().args(["test", &f, "squares"]).output().unwrap();
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.contains("running 1 test from"), "{out}");
}

#[test]
fn gobo_fmt_formats_in_place_and_checks() {
    let f = tmp("ugly.gobo", "fn  f( a:int )->int{ a+1 }\n");
    let o = bin().args(["fmt", "--check", &f]).output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stdout).contains("would reformat"));
    let o = bin().args(["fmt", &f]).output().unwrap();
    assert!(o.status.success());
    assert_eq!(
        std::fs::read_to_string(&f).unwrap(),
        "fn f(a: int) -> int { a + 1 }\n"
    );
    let o = bin().args(["fmt", "--check", &f]).output().unwrap();
    assert!(o.status.success(), "a formatted file passes --check");
    let broken = tmp("broken.gobo", "fn f( {");
    assert_eq!(
        bin().args(["fmt", &broken]).output().unwrap().status.code(),
        Some(1)
    );
}

#[test]
fn check_of_a_project_reads_the_host_interface_next_to_it() {
    let dir = std::env::temp_dir().join(format!("gobo-cli-goboi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("gobo.toml"), "").unwrap();
    std::fs::write(
        dir.join("host.goboi"),
        "@component struct Hp { cur: float }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.gobo"),
        "use math\nfn main() -> float { let h = Hp { cur: 2.0 }\n math::sqrt(h.cur) }\n",
    )
    .unwrap();
    let out = bin().arg("check").arg(&dir).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
