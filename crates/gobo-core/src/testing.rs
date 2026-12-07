//! The test runner behind `gobo test`: runs `test "name" { .. }` blocks and `@test fn` functions,
//! each in a fresh VM (no state leaks from one test to the next), with `assert`, `assert_eq`,
//! `assert_ne` and `fail` as the checks, and reports the results in a form a CI can read (an exit
//! code, a plain-text list, and a JUnit XML file).
use crate::log::{LogBuffer, LogLevel, LogRecord};
use crate::vm::{ErrorKind, Limits, ScriptError, TaskHost, Trap, Vm};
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
    /// The file of `location` when it is not the suite's (a test of a project, which has many).
    pub location_file: Option<String>,
    pub duration: Duration,
    /// What the test printed and logged (`print`, `log::*` at or above the runner's level), in
    /// order. The runner captures it; the caller decides whether to show it.
    pub output: Vec<LogRecord>,
}

/// How [`run_tests_opts`] runs the tests.
#[derive(Clone, Debug)]
pub struct TestOptions<'a> {
    /// The file's name, for the records' `file` (empty: records have a line but no name).
    pub file: &'a str,
    /// The least severe `log::*` level that is captured (`print` always is).
    pub log_level: LogLevel,
    /// Capture what the tests print into [`TestResult::output`] (the default). Off: it goes to the
    /// terminal as it happens (`gobo test --nocapture`) and `output` stays empty.
    pub capture: bool,
}

impl Default for TestOptions<'_> {
    fn default() -> Self {
        TestOptions {
            file: "",
            log_level: LogLevel::Info,
            capture: true,
        }
    }
}

/// Limits for one test: generous fuel, so a runaway loop is a failure, not a hang.
fn test_limits() -> Limits {
    Limits {
        fuel: 200_000_000,
        ..Limits::default()
    }
}

/// What the runner reports as it goes (the Studio's Tests panel reads these as JSON lines, see
/// [`json_line`]).
#[derive(Clone, Debug)]
pub enum TestEvent<'a> {
    SuiteStart {
        total: usize,
    },
    TestStart {
        name: &'a str,
    },
    TestResult(&'a TestResult),
    SuiteEnd {
        passed: usize,
        failed: usize,
        ms: f64,
    },
}

/// The frame a `@test coro` test runs by: exact in binary, so `wait(0.5)` is 32 frames.
pub const TEST_DT: f64 = 1.0 / 64.0;
/// A coroutine test that has not finished after this much simulated time has failed.
pub const TEST_MAX_SECONDS: f64 = 3600.0;

/// A task host for tests that need no behaviour instance (the test is a root task).
struct RootHost {
    trap: Option<ScriptError>,
}
impl TaskHost for RootHost {
    fn enter(&mut self, _owner: u64) -> Option<(*mut u64, usize)> {
        Some((std::ptr::null_mut(), 0))
    }
    fn leave(&mut self, _owner: u64, _completed: bool) {}
    fn trapped(&mut self, _owner: u64, err: ScriptError) {
        self.trap = Some(err);
    }
}

/// Run a `@test coro` function as a task, in simulated time ([`TEST_DT`] per frame), until it
/// ends or traps.
fn run_coro_test(vm: &mut Vm, id: u32) -> Result<(), ScriptError> {
    vm.spawn_task(id, 0)?;
    let mut host = RootHost { trap: None };
    let frames = (TEST_MAX_SECONDS / TEST_DT) as u64;
    for _ in 0..frames {
        vm.begin_task_frame(TEST_DT);
        vm.run_tasks_hostless(&mut host);
        if let Some(e) = host.trap.take() {
            return Err(e);
        }
        if vm.tasks().is_empty() {
            return Ok(());
        }
    }
    Err(ScriptError {
        kind: ErrorKind::BadCall(format!(
            "the test did not finish in {TEST_MAX_SECONDS} simulated seconds"
        )),
        frames: vec![],
        message: None,
    })
}

/// The failure of a test as a result: message and 1-based location.
pub fn failure_of(src: &str, e: &ScriptError) -> (String, Option<(u32, u32)>) {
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
    (message, location)
}

/// As [`failure_of`] for a project: the file of the location too.
pub fn failure_in(
    map: &gobo_syntax::SourceMap,
    e: &ScriptError,
) -> (String, Option<(u32, u32)>, Option<String>) {
    let (message, _) = failure_of("", e);
    let at = e.frames.first().map(|fr| {
        let (f, l, c) = map.line_col(fr.offset);
        (f.to_string(), l as u32, c as u32)
    });
    (
        message,
        at.as_ref().map(|(_, l, c)| (*l, *c)),
        at.map(|(f, _, _)| f),
    )
}

/// Compile `src` and run its tests whose name contains `filter` (all of them for `None`).
/// Compile errors are returned as such; a test that traps is a failed test.
pub fn run_tests(src: &str, filter: Option<&str>) -> Result<Vec<TestResult>, Vec<Diagnostic>> {
    run_tests_with(src, filter, &mut |_| {})
}

/// As [`run_tests`], telling `on` about every step: the suite, each test as it starts and ends.
pub fn run_tests_with(
    src: &str,
    filter: Option<&str>,
    on: &mut dyn FnMut(&TestEvent<'_>),
) -> Result<Vec<TestResult>, Vec<Diagnostic>> {
    run_tests_opts(src, filter, &TestOptions::default(), on)
}

/// As [`run_tests_with`], with the file's name and the log level (see [`TestOptions`]).
pub fn run_tests_opts(
    src: &str,
    filter: Option<&str>,
    opts: &TestOptions<'_>,
    on: &mut dyn FnMut(&TestEvent<'_>),
) -> Result<Vec<TestResult>, Vec<Diagnostic>> {
    let hir = crate::check_source(src, &[], true)?;
    let prog = Arc::new(crate::compile::compile(&hir)?);
    let map = Arc::new(gobo_syntax::SourceMap::single(opts.file, src));
    Ok(run_tests_prog(&hir, prog, map, filter, opts, on))
}

/// Run the tests of a project (the `.gobo` files of a script root, see [`crate::project`]).
/// `opts.file` names the project (its root) in the reports.
pub fn run_project_tests(
    sources: &[crate::project::ProjectSource],
    filter: Option<&str>,
    opts: &TestOptions<'_>,
    on: &mut dyn FnMut(&TestEvent<'_>),
) -> Result<Vec<TestResult>, crate::ProjectError> {
    let (hir, map) = crate::check_project(sources, None, &[], true, None)?;
    let prog = match crate::compile::compile(&hir) {
        Ok(p) => Arc::new(p),
        Err(diagnostics) => return Err(crate::ProjectError { map, diagnostics }),
    };
    Ok(run_tests_prog(&hir, prog, Arc::new(map), filter, opts, on))
}

fn run_tests_prog(
    hir: &crate::hir::Hir,
    prog: Arc<crate::bytecode::Program>,
    map: Arc<gobo_syntax::SourceMap>,
    filter: Option<&str>,
    opts: &TestOptions<'_>,
    on: &mut dyn FnMut(&TestEvent<'_>),
) -> Vec<TestResult> {
    let wanted: Vec<(usize, String)> = hir
        .fns
        .iter()
        .enumerate()
        .filter(|(_, f)| f.attrs.test)
        .map(|(i, f)| {
            // `@test("a name")` in a project file is `module::a name`
            let name = match (&f.attrs.test_name, f.name.rsplit_once("::")) {
                (Some(t), Some((m, _))) if !t.contains("::") => format!("{m}::{t}"),
                (Some(t), _) => t.clone(),
                (None, _) => f.name.clone(),
            };
            (i, name)
        })
        .filter(|(_, n)| filter.is_none_or(|flt| n.contains(flt)))
        .collect();
    let suite = Instant::now();
    on(&TestEvent::SuiteStart {
        total: wanted.len(),
    });
    let mut results = Vec::new();
    for (i, name) in wanted {
        let f = &hir.fns[i];
        on(&TestEvent::TestStart { name: &name });
        let started = Instant::now();
        let out = LogBuffer::new();
        let done = |passed: bool,
                    message: Option<String>,
                    location,
                    location_file: Option<String>| TestResult {
            name: name.clone(),
            passed,
            message,
            location,
            location_file,
            duration: started.elapsed(),
            output: out.take(),
        };
        let r = if !f.params.is_empty() || f.ret != crate::ty::Ty::Unit {
            done(
                false,
                Some("a test takes no parameters and returns nothing".into()),
                None,
                None,
            )
        } else {
            match Vm::new(prog.clone(), vec![], test_limits()) {
                Err(e) => done(false, Some(e.to_string()), None, None),
                Ok(mut vm) => {
                    if opts.capture {
                        vm.set_log_sink(Box::new(out.clone()));
                    }
                    vm.set_log_level(opts.log_level);
                    vm.set_source_map(map.clone());
                    let outcome = if prog.funcs[i].may_yield {
                        run_coro_test(&mut vm, i as u32)
                    } else {
                        vm.call_values_hostless(i as u32, &[]).map(|_| ())
                    };
                    match outcome {
                        Ok(()) => done(true, None, None, None),
                        Err(e) => {
                            let (message, location, file) = failure_in(&map, &e);
                            // a lone file is the suite's own file
                            let file = file.filter(|_| !map.is_single());
                            done(false, Some(message), location, file)
                        }
                    }
                }
            }
        };
        on(&TestEvent::TestResult(&r));
        results.push(r);
    }
    let failed = results.iter().filter(|r| !r.passed).count();
    on(&TestEvent::SuiteEnd {
        passed: results.len() - failed,
        failed,
        ms: suite.elapsed().as_secs_f64() * 1e3,
    });
    results
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// A log record as a JSON object: `{"level":"info","print":false,"message":"..","line":7,"column":5}`
/// (`file` and `function` too; `task` when the call ran in a coroutine).
pub fn json_record(r: &LogRecord) -> String {
    let mut s = format!(
        "{{\"level\":\"{}\",\"print\":{},\"message\":{},\"file\":{},\"line\":{},\"column\":{},\"function\":{}",
        r.level.name(),
        r.print,
        json_str(&r.message),
        json_str(&r.file),
        r.line,
        r.column,
        json_str(&r.function)
    );
    if let Some(t) = r.task {
        s.push_str(&format!(",\"task\":{t}"));
    }
    s.push('}');
    s
}

/// One event as one line of JSON (the machine-readable stream of `gobo test --json`):
///
/// ```text
/// {"event":"suite_start","file":"door.gobo","total":3}
/// {"event":"test_start","file":"door.gobo","name":"door opens"}
/// {"event":"test_result","file":"door.gobo","name":"door opens","status":"passed","duration_ms":0.12,"output":[]}
/// {"event":"test_result","file":"door.gobo","name":"locked","status":"failed","message":"..","line":12,"column":5,"duration_ms":0.2,"output":[{"level":"info","print":true,"message":"hp=3","file":"door.gobo","line":10,"column":5,"function":"test$locked"}]}
/// {"event":"suite_end","file":"door.gobo","passed":2,"failed":1,"duration_ms":0.9}
/// ```
pub fn json_line(file: &str, e: &TestEvent<'_>) -> String {
    let f = json_str(file);
    match e {
        TestEvent::SuiteStart { total } => {
            format!("{{\"event\":\"suite_start\",\"file\":{f},\"total\":{total}}}")
        }
        TestEvent::TestStart { name } => format!(
            "{{\"event\":\"test_start\",\"file\":{f},\"name\":{}}}",
            json_str(name)
        ),
        TestEvent::TestResult(r) => {
            let mut s = format!(
                "{{\"event\":\"test_result\",\"file\":{f},\"name\":{},\"status\":\"{}\"",
                json_str(&r.name),
                if r.passed { "passed" } else { "failed" }
            );
            if let Some(m) = &r.message {
                s.push_str(&format!(",\"message\":{}", json_str(m)));
            }
            if let Some((l, c)) = r.location {
                s.push_str(&format!(",\"line\":{l},\"column\":{c}"));
                if let Some(f) = &r.location_file {
                    s.push_str(&format!(",\"source\":{}", json_str(f)));
                }
            }
            s.push_str(&format!(
                ",\"duration_ms\":{:.3},\"output\":[{}]}}",
                r.duration.as_secs_f64() * 1e3,
                r.output
                    .iter()
                    .map(json_record)
                    .collect::<Vec<_>>()
                    .join(",")
            ));
            s
        }
        TestEvent::SuiteEnd { passed, failed, ms } => format!(
            "{{\"event\":\"suite_end\",\"file\":{f},\"passed\":{passed},\"failed\":{failed},\"duration_ms\":{ms:.3}}}"
        ),
    }
}

/// The compile errors of a file as one line of JSON (`gobo test --json` when the file does not
/// compile).
pub fn json_compile_error(file: &str, src: &str, diags: &[Diagnostic]) -> String {
    let items: Vec<String> = diags
        .iter()
        .map(|d| {
            let (l, c) = gobo_syntax::diag::line_col(src, d.span.start);
            format!(
                "{{\"code\":{},\"message\":{},\"line\":{l},\"column\":{c}}}",
                json_str(d.code),
                json_str(&d.message)
            )
        })
        .collect();
    format!(
        "{{\"event\":\"compile_error\",\"file\":{},\"diagnostics\":[{}]}}",
        json_str(file),
        items.join(",")
    )
}

/// As [`json_compile_error`] for a project: each diagnostic names its file.
pub fn json_project_error(root: &str, e: &crate::ProjectError) -> String {
    let items: Vec<String> = e
        .diagnostics
        .iter()
        .map(|d| {
            let (f, l, c) = e.map.line_col(d.span.start);
            format!(
                "{{\"code\":{},\"message\":{},\"source\":{},\"line\":{l},\"column\":{c}}}",
                json_str(d.code),
                json_str(&d.message),
                json_str(f)
            )
        })
        .collect();
    format!(
        "{{\"event\":\"compile_error\",\"file\":{},\"diagnostics\":[{}]}}",
        json_str(root),
        items.join(",")
    )
}

/// The plain-text report: one line per test, the failures explained, a summary line.
pub fn report(file: &str, results: &[TestResult]) -> String {
    report_with(file, results, false)
}

/// As [`report`]. What a test printed and logged is shown after the list, under `---- name
/// output ----`, for the tests that failed and (with `show_output`) for those that passed too,
/// like `cargo test` and `--show-output`.
pub fn report_with(file: &str, results: &[TestResult], show_output: bool) -> String {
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
                let at = r.location_file.as_deref().unwrap_or(file);
                s.push_str(&format!("    at {at}:{l}:{c}\n"));
            }
        }
    }
    let shown: Vec<&TestResult> = results
        .iter()
        .filter(|r| !r.output.is_empty() && (show_output || !r.passed))
        .collect();
    if !shown.is_empty() {
        s.push('\n');
        for r in shown {
            s.push_str(&format!("---- {} output ----\n", r.name));
            for rec in &r.output {
                s.push_str(&rec.format());
                s.push('\n');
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
        let sysout = if r.output.is_empty() {
            String::new()
        } else {
            let text: Vec<String> = r.output.iter().map(LogRecord::format).collect();
            format!("    <system-out>{}</system-out>\n", xml(&text.join("\n")))
        };
        if r.passed && sysout.is_empty() {
            s.push_str("/>\n");
        } else if r.passed {
            s.push_str(&format!(">\n{sysout}  </testcase>\n"));
        } else {
            let msg = r.message.clone().unwrap_or_default();
            let at = r
                .location
                .map(|(l, c)| format!("{}:{l}:{c}", r.location_file.as_deref().unwrap_or(file)))
                .unwrap_or_default();
            s.push_str(&format!(
                ">\n    <failure message=\"{}\">{}\n{}</failure>\n{sysout}  </testcase>\n",
                xml(msg.lines().next().unwrap_or("")),
                xml(&msg),
                xml(&at)
            ));
        }
    }
    s.push_str("</testsuite>\n");
    s
}
