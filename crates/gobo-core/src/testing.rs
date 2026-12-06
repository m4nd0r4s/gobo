//! The test runner behind `gobo test`: runs `test "name" { .. }` blocks and `@test fn` functions,
//! each in a fresh VM (no state leaks from one test to the next), with `assert`, `assert_eq`,
//! `assert_ne` and `fail` as the checks, and reports the results in a form a CI can read (an exit
//! code, a plain-text list, and a JUnit XML file).
use crate::vm::{ErrorKind, Limits, Trap, Vm};
use gobo_syntax::Diagnostic;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The outcome of one test.
#[derive(Clone, Debug)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    /// Why it failed: the assertion message, or the trap.
    pub message: Option<String>,
    /// `(line, column)` of the failing instruction, 1-based.
    pub location: Option<(u32, u32)>,
    pub duration: Duration,
}

/// Limits for one test: generous fuel, so a runaway loop is a failure, not a hang.
fn test_limits() -> Limits {
    Limits {
        fuel: 200_000_000,
        ..Limits::default()
    }
}

/// Compile `src` and run its tests whose name contains `filter` (all of them for `None`).
/// Compile errors are returned as such; a test that traps is a failed test.
pub fn run_tests(src: &str, filter: Option<&str>) -> Result<Vec<TestResult>, Vec<Diagnostic>> {
    let hir = crate::check_source(src, &[], true)?;
    let prog = Arc::new(crate::compile::compile(&hir)?);
    let mut results = Vec::new();
    for (i, f) in hir.fns.iter().enumerate() {
        if !f.attrs.test {
            continue;
        }
        let name = f.attrs.test_name.clone().unwrap_or_else(|| f.name.clone());
        if filter.is_some_and(|flt| !name.contains(flt)) {
            continue;
        }
        let started = Instant::now();
        let done = |passed: bool, message: Option<String>, location| TestResult {
            name: name.clone(),
            passed,
            message,
            location,
            duration: started.elapsed(),
        };
        if !f.params.is_empty() || f.ret != crate::ty::Ty::Unit {
            results.push(done(
                false,
                Some("a test takes no parameters and returns nothing".into()),
                None,
            ));
            continue;
        }
        let mut vm = match Vm::new(prog.clone(), vec![], test_limits()) {
            Ok(vm) => vm,
            Err(e) => {
                results.push(done(false, Some(e.to_string()), None));
                continue;
            }
        };
        results.push(match vm.call_values_hostless(i as u32, &[]) {
            Ok(_) => done(true, None, None),
            Err(e) => {
                let location = e.frames.first().map(|fr| {
                    let (l, c) = gobo_syntax::diag::line_col(src, fr.offset);
                    (l as u32, c as u32)
                });
                let message = match (&e.kind, &e.message) {
                    (ErrorKind::Trap(Trap::Assert), Some(m)) => m.clone(),
                    (ErrorKind::Trap(t), Some(m)) => format!("{t}: {m}"),
                    (ErrorKind::Trap(t), None) => t.to_string(),
                    (ErrorKind::BadCall(m), _) => m.clone(),
                };
                done(false, Some(message), location)
            }
        });
    }
    Ok(results)
}

/// The plain-text report: one line per test, the failures explained, a summary line.
pub fn report(file: &str, results: &[TestResult]) -> String {
    let mut s = format!(
        "running {} test{} from {file}\n",
        results.len(),
        if results.len() == 1 { "" } else { "s" }
    );
    for r in results {
        s.push_str(&format!(
            "test {} ... {}\n",
            r.name,
            if r.passed { "ok" } else { "FAILED" }
        ));
        if let Some(m) = &r.message {
            for line in m.lines() {
                s.push_str(&format!("    {line}\n"));
            }
            if let Some((l, c)) = r.location {
                s.push_str(&format!("    at {file}:{l}:{c}\n"));
            }
        }
    }
    let failed = results.iter().filter(|r| !r.passed).count();
    s.push_str(&format!(
        "\ntest result: {}. {} passed; {} failed\n",
        if failed == 0 { "ok" } else { "FAILED" },
        results.len() - failed,
        failed
    ));
    s
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A JUnit XML document (one `testsuite` for the file), for CI systems that collect test reports.
pub fn junit(file: &str, results: &[TestResult]) -> String {
    let failed = results.iter().filter(|r| !r.passed).count();
    let total: f64 = results.iter().map(|r| r.duration.as_secs_f64()).sum();
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str(&format!(
        "<testsuite name=\"{}\" tests=\"{}\" failures=\"{failed}\" time=\"{total:.6}\">\n",
        xml(file),
        results.len()
    ));
    for r in results {
        s.push_str(&format!(
            "  <testcase classname=\"{}\" name=\"{}\" time=\"{:.6}\"",
            xml(file),
            xml(&r.name),
            r.duration.as_secs_f64()
        ));
        if r.passed {
            s.push_str("/>\n");
        } else {
            let msg = r.message.clone().unwrap_or_default();
            let at = r
                .location
                .map(|(l, c)| format!("{file}:{l}:{c}"))
                .unwrap_or_default();
            s.push_str(&format!(
                ">\n    <failure message=\"{}\">{}\n{}</failure>\n  </testcase>\n",
                xml(msg.lines().next().unwrap_or("")),
                xml(&msg),
                xml(&at)
            ));
        }
    }
    s.push_str("</testsuite>\n");
    s
}
