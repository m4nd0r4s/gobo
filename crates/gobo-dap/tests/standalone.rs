//! `gobo dap`: the stand-alone adapter runs a script (or a test) under the debugger, with the
//! editor on the other end of a pair of pipes, as VS Code launches it.
use gobo_dap::standalone;
use gobo_lsp::json::{Json, obj};
use gobo_lsp::server::{read_message, write_message};
use std::io::BufReader;

const SRC: &str = "fn helper(x: int) -> int {\n    let y = x * 2\n    y + 1\n}\nfn main() {\n    let a = helper(20)\n    let b = a + 1\n}\n@test coro fn waits() {\n    let t = 3\n    wait(0.5)\n    let u = t + 1\n}\nfn chatty() {\n    print(\"plain {1 + 1}\")\n    log::info(\"fine\")\n    log::debug(\"hidden unless logLevel is debug\")\n    log::warn(\"careful\")\n}\nuse log\nuse time::wait\nuse editor::@test\n";

struct Editor {
    w: std::io::PipeWriter,
    r: BufReader<std::io::PipeReader>,
    seq: i64,
    events: Vec<Json>,
}

impl Editor {
    fn send(&mut self, command: &str, args: Json) -> i64 {
        self.seq += 1;
        write_message(
            &mut self.w,
            &obj([
                ("seq", self.seq.into()),
                ("type", "request".into()),
                ("command", command.into()),
                ("arguments", args),
            ]),
        )
        .unwrap();
        self.seq
    }
    fn req(&mut self, command: &str, args: Json) -> Json {
        let seq = self.send(command, args);
        loop {
            let m = read_message(&mut self.r).unwrap().expect("adapter closed");
            if m.get("request_seq").and_then(Json::as_i64) == Some(seq) {
                return m;
            }
            self.events.push(m);
        }
    }
    fn event(&mut self, name: &str) -> Json {
        if let Some(i) = self
            .events
            .iter()
            .position(|e| e.get("event").and_then(Json::as_str) == Some(name))
        {
            return self.events.remove(i);
        }
        loop {
            let m = read_message(&mut self.r).unwrap().expect("adapter closed");
            if m.get("event").and_then(Json::as_str) == Some(name) {
                return m;
            }
            self.events.push(m);
        }
    }
    fn top(&mut self, tid: i64) -> (String, i64) {
        let st = self.req("stackTrace", obj([("threadId", tid.into())]));
        let f = &st
            .path("body.stackFrames")
            .and_then(Json::as_array)
            .unwrap()[0];
        (
            f.get("name").and_then(Json::as_str).unwrap().to_string(),
            f.get("line").and_then(Json::as_i64).unwrap(),
        )
    }
}

fn launch(launch_args: Json) -> (Editor, std::thread::JoinHandle<i32>) {
    let dir = std::env::temp_dir().join(format!(
        "gobo-dap-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("s.gobo");
    std::fs::write(&file, SRC).unwrap();
    launch_at(&file, launch_args)
}

fn launch_at(file: &std::path::Path, launch_args: Json) -> (Editor, std::thread::JoinHandle<i32>) {
    let (adapter_in, client_w) = std::io::pipe().unwrap();
    let (client_r, adapter_out) = std::io::pipe().unwrap();
    let t = std::thread::spawn(move || standalone::run(adapter_in, adapter_out));
    let mut ed = Editor {
        w: client_w,
        r: BufReader::new(client_r),
        seq: 0,
        events: Vec::new(),
    };
    ed.req("initialize", obj([("adapterID", "gobo".into())]));
    let mut a = launch_args;
    a.set("program", file.to_string_lossy().to_string().into());
    let r = ed.req("launch", a);
    assert_eq!(r.get("success"), Some(&Json::Bool(true)), "{r}");
    (ed, t)
}

fn breakpoints(ed: &mut Editor, lines: &[u32]) {
    let b = lines.iter().map(|l| obj([("line", (*l).into())])).collect();
    ed.req("setBreakpoints", obj([("breakpoints", Json::Arr(b))]));
    ed.req("configurationDone", obj([]));
}

#[test]
fn launching_a_function_stops_at_a_breakpoint_inside_a_call_and_runs_to_the_end() {
    let (mut ed, t) = launch(obj([("entry", "main".into())]));
    breakpoints(&mut ed, &[3]);
    let s = ed.event("stopped");
    let tid = s.path("body.threadId").and_then(Json::as_i64).unwrap();
    assert_eq!(ed.top(tid), ("helper".to_string(), 3));
    // two frames: helper called from main
    let st = ed.req("stackTrace", obj([("threadId", tid.into())]));
    assert_eq!(
        st.path("body.stackFrames")
            .and_then(Json::as_array)
            .unwrap()
            .len(),
        2
    );
    let c = ed.req("continue", obj([("threadId", tid.into())]));
    assert_eq!(c.get("success"), Some(&Json::Bool(true)));
    let ex = ed.event("exited");
    assert_eq!(ex.path("body.exitCode").and_then(Json::as_i64), Some(0));
    ed.event("terminated");
    ed.req("disconnect", obj([]));
    assert_eq!(t.join().unwrap(), 0);
}

#[test]
fn launching_a_coroutine_test_steps_over_a_wait() {
    let (mut ed, t) = launch(obj([("test", "waits".into())]));
    breakpoints(&mut ed, &[11]);
    let s = ed.event("stopped");
    let tid = s.path("body.threadId").and_then(Json::as_i64).unwrap();
    assert_eq!(ed.top(tid), ("waits".to_string(), 11));
    // over the wait: the task suspends, the step ends on the next line when it resumes
    ed.req("next", obj([("threadId", tid.into())]));
    let s = ed.event("stopped");
    assert_eq!(s.path("body.reason").and_then(Json::as_str), Some("step"));
    assert_eq!(ed.top(tid).1, 12);
    // the last line: stepping off it ends the test
    ed.req("next", obj([("threadId", tid.into())]));
    let ex = ed.event("exited");
    assert_eq!(ex.path("body.exitCode").and_then(Json::as_i64), Some(0));
    ed.event("terminated");
    ed.req("disconnect", obj([]));
    assert_eq!(t.join().unwrap(), 0);
}

#[test]
fn a_launch_that_cannot_run_says_why_and_ends() {
    let (mut ed, t) = launch(obj([("entry", "nope".into())]));
    let o = ed.event("output");
    assert!(
        o.path("body.output")
            .and_then(Json::as_str)
            .unwrap()
            .contains("`nope` is not defined"),
        "{o}"
    );
    ed.event("terminated");
    drop(ed);
    assert_eq!(t.join().unwrap(), 1);
}

#[test]
fn print_and_log_reach_the_debug_console_with_their_source_and_line() {
    let (mut ed, t) = launch(obj([("entry", "chatty".into())]));
    breakpoints(&mut ed, &[]);
    ed.event("exited");
    ed.event("terminated");
    let outs: Vec<Json> = ed
        .events
        .iter()
        .filter(|e| e.get("event").and_then(Json::as_str) == Some("output"))
        .cloned()
        .collect();
    let line = |j: &Json| {
        (
            j.path("body.category")
                .and_then(Json::as_str)
                .unwrap()
                .to_string(),
            j.path("body.output")
                .and_then(Json::as_str)
                .unwrap()
                .to_string(),
            j.path("body.line").and_then(Json::as_i64),
            j.path("body.source.name")
                .and_then(Json::as_str)
                .map(str::to_string),
        )
    };
    let got: Vec<_> = outs.iter().map(line).collect();
    // `debug` is below the default level: three events, in order
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(
        (got[0].0.as_str(), got[0].1.as_str(), got[0].2),
        ("stdout", "plain 2\n", Some(15))
    );
    assert_eq!(
        (got[1].0.as_str(), got[1].1.as_str(), got[1].2),
        ("stdout", "[info] fine\n", Some(16))
    );
    assert_eq!(
        (got[2].0.as_str(), got[2].1.as_str(), got[2].2),
        ("stderr", "[warn] careful\n", Some(18))
    );
    assert_eq!(got[0].3.as_deref(), Some("s.gobo"));
    ed.req("disconnect", obj([]));
    assert_eq!(t.join().unwrap(), 0);
}

#[test]
fn log_level_comes_from_the_launch_configuration() {
    let (mut ed, t) = launch(obj([
        ("entry", "chatty".into()),
        ("logLevel", "debug".into()),
    ]));
    breakpoints(&mut ed, &[]);
    ed.event("exited");
    ed.event("terminated");
    let n = ed
        .events
        .iter()
        .filter(|e| e.get("event").and_then(Json::as_str) == Some("output"))
        .count();
    assert_eq!(n, 4);
    ed.req("disconnect", obj([]));
    assert_eq!(t.join().unwrap(), 0);
}

#[test]
fn a_project_stops_in_any_of_its_files_and_the_stack_names_each() {
    let dir = std::env::temp_dir().join(format!("gobo-dap-proj-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("gobo.toml"), "").unwrap();
    std::fs::write(
        dir.join("lib/math.gobo"),
        "fn twice(x: int) -> int {\n    let y = x * 2\n    y + 1\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.gobo"),
        "use lib::math::twice\nfn main() {\n    let a = twice(20)\n    let b = a + 1\n}\n",
    )
    .unwrap();
    let (mut ed, t) = launch_at(&dir, obj([("entry", "main".into())]));
    let lib = std::fs::canonicalize(dir.join("lib/math.gobo")).unwrap();
    let main = std::fs::canonicalize(dir.join("main.gobo")).unwrap();
    // a breakpoint in each file: lines are the file's own
    ed.req(
        "setBreakpoints",
        obj([
            (
                "source",
                obj([("path", lib.to_string_lossy().to_string().into())]),
            ),
            ("breakpoints", Json::Arr(vec![obj([("line", 3u32.into())])])),
        ]),
    );
    ed.req(
        "setBreakpoints",
        obj([
            (
                "source",
                obj([("path", main.to_string_lossy().to_string().into())]),
            ),
            ("breakpoints", Json::Arr(vec![obj([("line", 4u32.into())])])),
        ]),
    );
    ed.req("configurationDone", obj([]));
    let s = ed.event("stopped");
    let tid = s.path("body.threadId").and_then(Json::as_i64).unwrap();
    let st = ed.req("stackTrace", obj([("threadId", tid.into())]));
    let frames = st
        .path("body.stackFrames")
        .and_then(Json::as_array)
        .unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].get("line").and_then(Json::as_i64), Some(3));
    assert_eq!(
        frames[0].path("source.path").and_then(Json::as_str),
        Some(lib.to_string_lossy().as_ref())
    );
    assert_eq!(
        frames[0].get("name").and_then(Json::as_str),
        Some("lib::math::twice")
    );
    assert_eq!(
        frames[1].path("source.path").and_then(Json::as_str),
        Some(main.to_string_lossy().as_ref())
    );
    assert_eq!(frames[1].get("line").and_then(Json::as_i64), Some(3));
    // a watch in the frame sees the frame's locals and its module's items
    let fid = frames[0].get("id").and_then(Json::as_i64).unwrap();
    let w = ed.req(
        "evaluate",
        obj([
            ("expression", "y + twice(1)".into()),
            ("frameId", fid.into()),
            ("context", "watch".into()),
        ]),
    );
    assert_eq!(
        w.path("body.result").and_then(Json::as_str),
        Some("43"),
        "{w}"
    );
    // continue: the second breakpoint is in main.gobo
    ed.req("continue", obj([("threadId", tid.into())]));
    let s2 = ed.event("stopped");
    let tid2 = s2.path("body.threadId").and_then(Json::as_i64).unwrap();
    let st = ed.req("stackTrace", obj([("threadId", tid2.into())]));
    let top = &st
        .path("body.stackFrames")
        .and_then(Json::as_array)
        .unwrap()[0];
    assert_eq!(
        top.path("source.path").and_then(Json::as_str),
        Some(main.to_string_lossy().as_ref())
    );
    assert_eq!(top.get("line").and_then(Json::as_i64), Some(4));
    ed.req("continue", obj([("threadId", tid2.into())]));
    ed.event("terminated");
    ed.req("disconnect", obj([]));
    assert_eq!(t.join().unwrap(), 0);
}
