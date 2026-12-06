//! End to end: the `gobo` binary on a script, an instance and a REPL session.
use std::io::Write;
use std::process::{Command, Stdio};

const SCRIPT: &str = r#"
data Weapon {
    @range(1, 500) export damage: float = 10.0
    @range(0.05, 5) export cooldown: float = 0.8
}
validate Weapon(self) -> [Problem] {
    var out: [Problem] = []
    if self.damage / self.cooldown > 400.0 { out.push(warn("too strong", "damage")) }
    if self.cooldown < 0.1 { out.push(error("too fast", "cooldown")) }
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
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("{\"version\":1"));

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
