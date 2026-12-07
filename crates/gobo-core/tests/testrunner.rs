//! The test runner (L4b): `@test coro` tests in simulated time, the event stream and its JSON
//! lines (the Studio's Tests panel), JUnit.
use gobo_core::testing::{
    TestEvent, json_compile_error, json_line, junit, run_tests, run_tests_with,
};

const SRC: &str = r#"
use time::wait
use editor::@test
@test("adds") fn adds() { assert_eq(1 + 1, 2) }
@test("fails") fn fails() { assert(1 + 1 == 3, "arithmetic \"broke\"") }
@test coro fn waits_in_simulated_time() {
    wait(0.5)
    wait(1.0)
    assert(true)
}
@test coro fn fails_after_a_wait() {
    wait(1.0)
    fail("late")
}
@test coro fn never_ends() {
    wait(99999.0)
}
"#;

#[test]
fn coroutine_tests_run_in_simulated_time_and_fail_with_a_location() {
    let rs = run_tests(SRC, None).unwrap();
    let by = |n: &str| {
        rs.iter()
            .find(|r| r.name == n)
            .unwrap_or_else(|| panic!("no {n}"))
    };
    assert!(by("adds").passed);
    assert!(!by("fails").passed);
    assert!(by("waits_in_simulated_time").passed);
    let late = by("fails_after_a_wait");
    assert!(!late.passed);
    assert_eq!(late.message.as_deref(), Some("late"));
    assert_eq!(late.location.map(|l| l.0), Some(13), "{late:?}");
    let never = by("never_ends");
    assert!(never.message.as_deref().unwrap().contains("did not finish"));
    // an hour of simulated time is fast
    assert!(never.duration.as_secs_f64() < 5.0);
}

#[test]
fn the_filter_selects_tests_and_the_events_arrive_in_order() {
    let mut events = Vec::new();
    run_tests_with(SRC, Some("adds"), &mut |e| {
        events.push(json_line("t.gobo", e));
    })
    .unwrap();
    assert_eq!(events.len(), 4, "{events:?}");
    assert!(events[0].contains("\"event\":\"suite_start\"") && events[0].contains("\"total\":1"));
    assert!(events[1].contains("\"event\":\"test_start\"") && events[1].contains("\"adds\""));
    assert!(events[2].contains("\"status\":\"passed\""));
    assert!(events[3].contains("\"event\":\"suite_end\"") && events[3].contains("\"failed\":0"));
}

#[test]
fn every_json_line_is_one_object_with_escapes() {
    let mut lines = Vec::new();
    run_tests_with(SRC, None, &mut |e| {
        lines.push(json_line("dir/we\"ird.gobo", e))
    })
    .unwrap();
    assert!(lines.len() > 6);
    for l in &lines {
        assert!(
            l.starts_with('{') && l.ends_with('}') && !l.contains('\n'),
            "{l}"
        );
    }
    let fails = lines
        .iter()
        .find(|l| l.contains("\"fails\"") && l.contains("failed"))
        .unwrap();
    assert!(fails.contains("arithmetic \\\"broke\\\""), "{fails}");
    assert!(fails.contains("\"line\":5"), "{fails}");
    assert!(lines[0].contains("we\\\"ird.gobo"));
}

#[test]
fn a_file_that_does_not_compile_is_one_compile_error_line() {
    let src = "use editor::@test\n\n@test(\"x\") fn x() { assert(nope) }";
    let d = run_tests(src, None).unwrap_err();
    let line = json_compile_error("t.gobo", src, &d);
    assert!(
        line.contains("\"event\":\"compile_error\"") && line.contains("nope"),
        "{line}"
    );
}

#[test]
fn suite_end_counts_match_junit() {
    let mut end = None;
    let rs = run_tests_with(SRC, None, &mut |e| {
        if let TestEvent::SuiteEnd { passed, failed, .. } = e {
            end = Some((*passed, *failed));
        }
    })
    .unwrap();
    assert_eq!(end, Some((2, 3)));
    let x = junit("t.gobo", &rs);
    assert!(
        x.contains("tests=\"5\"") && x.contains("failures=\"3\""),
        "{x}"
    );
}
