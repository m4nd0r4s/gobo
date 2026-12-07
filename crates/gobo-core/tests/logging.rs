//! `print` and `log::*` (L4c): the records, the level gate (a filtered call builds nothing), both
//! dispatchers, tasks, the debugger's dispatcher, and the test runner's capture.
use gobo_core::log::{LogBuffer, LogLevel, LogRecord};
use gobo_core::testing::{TestOptions, run_tests_opts};
use gobo_core::vm::{Dispatch, Limits, Vm};
use std::sync::Arc;

const SRC: &str = r#"fn boom() -> string {
    fail("the message was built")
    "never"
}
fn chat(x: int) -> int {
    print("x={x}")
    log::trace("trace {x}")
    log::debug("debug {boom()}")
    log::info("info {x}")
    log::warn("warn")
    log::error("error")
    x + 1
}
fn quiet(x: int) -> int {
    log::debug("{boom()}")
    x
}
coro fn slow() {
    wait(0.1)
    log::info("woke")
}
use log
use time::wait
"#;

fn modes() -> Vec<Dispatch> {
    if cfg!(debug_assertions) {
        vec![Dispatch::Match]
    } else {
        vec![Dispatch::Match, Dispatch::Threaded]
    }
}

fn vm(d: Dispatch) -> (Vm, LogBuffer) {
    let prog = gobo_core::compile_source(SRC, &[]).expect("compiles");
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    vm.set_dispatch(d);
    let buf = LogBuffer::new();
    vm.set_log_sink(Box::new(buf.clone()));
    vm.set_source("chat.gobo", SRC);
    (vm, buf)
}

fn call(vm: &mut Vm, name: &str, x: i64) -> Result<(), gobo_core::vm::ScriptError> {
    let id = vm.program().func_index(name).unwrap();
    vm.call_values_hostless(id, &[gobo_core::schema::Value::Int(x)])
        .map(|_| ())
}

#[test]
fn records_carry_level_message_file_line_column_and_function() {
    for d in modes() {
        let (mut vm, buf) = vm(d);
        // `debug` calls `boom()`, which traps if the message is built: the default level is info
        call(&mut vm, "chat", 7).unwrap();
        let recs = buf.take();
        let shown: Vec<(&str, bool, &str)> = recs
            .iter()
            .map(|r| (r.level.name(), r.print, r.message.as_str()))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("info", true, "x=7"),
                ("info", false, "info 7"),
                ("warn", false, "warn"),
                ("error", false, "error"),
            ],
            "{d:?}"
        );
        let r = &recs[1];
        assert_eq!(r.file.as_ref(), "chat.gobo");
        assert_eq!((r.line, r.column), (9, 5));
        assert_eq!(r.function, "chat");
        assert_eq!(r.task, None);
        assert_eq!(r.format(), "[info chat.gobo:9] info 7");
        assert_eq!(recs[0].format(), "x=7");
    }
}

#[test]
fn a_filtered_call_does_not_build_its_message() {
    for d in modes() {
        let (mut vm, buf) = vm(d);
        call(&mut vm, "quiet", 1).unwrap();
        assert!(buf.is_empty());
        // at debug level the message is built, and `boom` traps
        vm.set_log_level(LogLevel::Debug);
        let e = call(&mut vm, "quiet", 1).unwrap_err();
        assert!(e.to_string().contains("the message was built"), "{e}");
    }
}

#[test]
fn the_level_is_a_minimum_and_print_is_never_filtered() {
    for d in modes() {
        let (mut vm, buf) = vm(d);
        vm.set_log_level(LogLevel::Error);
        // at `error` level the `debug` call's message (which would trap) is never built
        call(&mut vm, "chat", 1).unwrap();
        let _ = buf.take();
        vm.set_log_level(LogLevel::Off);
        call(&mut vm, "chat", 2).unwrap();
        let recs = buf.take();
        assert_eq!(recs.len(), 1, "{recs:?}");
        assert!(recs[0].print);
    }
}

#[test]
fn a_coroutine_record_names_its_task() {
    struct Host(Option<gobo_core::vm::ScriptError>);
    impl gobo_core::vm::TaskHost for Host {
        fn enter(&mut self, _: u64) -> Option<(*mut u64, usize)> {
            Some((std::ptr::null_mut(), 0))
        }
        fn leave(&mut self, _: u64, _: bool) {}
        fn trapped(&mut self, _: u64, e: gobo_core::vm::ScriptError) {
            self.0 = Some(e);
        }
    }
    for d in modes() {
        let (mut vm, buf) = vm(d);
        let id = vm.program().func_index("slow").unwrap();
        let t = vm.spawn_task(id, 0).unwrap();
        let mut host = Host(None);
        for _ in 0..20 {
            vm.begin_task_frame(1.0 / 64.0);
            vm.run_tasks_hostless(&mut host);
        }
        assert!(host.0.is_none());
        let recs = buf.take();
        assert_eq!(recs.len(), 1, "{recs:?}");
        assert_eq!(recs[0].message, "woke");
        assert_eq!(recs[0].task, Some(t.slot));
        assert_eq!(recs[0].line, 20);
    }
}

#[test]
fn records_without_a_source_have_no_line() {
    let prog = gobo_core::compile_source(SRC, &[]).unwrap();
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let buf = LogBuffer::new();
    vm.set_log_sink(Box::new(buf.clone()));
    call(&mut vm, "chat", 1).unwrap();
    let recs: Vec<LogRecord> = buf.take();
    assert_eq!((recs[1].line, recs[1].column), (0, 0));
    assert_eq!(recs[1].format(), "[info ] info 1");
}

#[test]
fn the_test_runner_captures_output_per_test() {
    let src = r#"use log
use editor::@test
@test("quiet") fn quiet() { assert(true) }
@test("talks") fn talks() {
    print("hello")
    log::warn("careful")
    log::debug("only with --log debug")
}
@test("talks then fails") fn talks_then_fails() {
    log::info("before the failure")
    assert(false, "nope")
}
"#;
    let run = |level| {
        run_tests_opts(
            src,
            None,
            &TestOptions {
                file: "t.gobo",
                log_level: level,
                capture: true,
            },
            &mut |_| {},
        )
        .unwrap()
    };
    let rs = run(LogLevel::Info);
    assert!(rs[0].output.is_empty());
    let talks: Vec<String> = rs[1].output.iter().map(|r| r.format()).collect();
    assert_eq!(talks, vec!["hello", "[warn t.gobo:6] careful"]);
    assert!(!rs[2].passed);
    assert_eq!(rs[2].output.len(), 1);
    assert_eq!(rs[2].output[0].line, 10);
    assert_eq!(run(LogLevel::Debug)[1].output.len(), 3);
    // the text report shows the output under the failures only, unless asked
    let plain = gobo_core::testing::report_with("t.gobo", &rs, false);
    assert!(
        plain.contains("---- talks then fails output ----"),
        "{plain}"
    );
    assert!(!plain.contains("---- talks output ----"), "{plain}");
    let all = gobo_core::testing::report_with("t.gobo", &rs, true);
    assert!(all.contains("---- talks output ----"), "{all}");
    // JSON carries it per test
    let line =
        gobo_core::testing::json_line("t.gobo", &gobo_core::testing::TestEvent::TestResult(&rs[1]));
    assert!(
        line.contains("\"output\":[{\"level\":\"info\",\"print\":true,\"message\":\"hello\""),
        "{line}"
    );
}

#[test]
fn the_debugger_dispatcher_logs_too() {
    use gobo_core::vm::debug::{DebugHook, Resume, StopReason};
    struct Go;
    impl DebugHook for Go {
        fn stopped(&mut self, _: &mut Vm, _: StopReason) -> Resume {
            Resume::Continue
        }
    }
    let (mut vm, buf) = vm(Dispatch::Match);
    vm.attach_debugger(Box::new(Go), SRC);
    call(&mut vm, "chat", 3).unwrap();
    assert_eq!(buf.take().len(), 4);
}

#[test]
fn log_names_are_qualified_and_bare_names_stay_the_users() {
    // `debug`, `trace`, `warn` and `error` are free names for a script's own functions
    let src = "fn debug(x: int) -> int { x }\nfn trace() -> int { 1 }\nfn go() -> int { debug(2) + trace() }\n";
    gobo_core::compile_source(src, &[]).expect("bare names are not reserved");
    // `use log::info` imports one
    let src = "use log::info\nfn go() { info(\"imported\") }\n";
    gobo_core::compile_source(src, &[]).expect("use log::info works");
    // an unknown level has a did-you-mean
    let d = gobo_core::compile_source("fn go() { log::inf(\"x\") }\n", &[]).unwrap_err();
    assert!(!d.is_empty());
}
