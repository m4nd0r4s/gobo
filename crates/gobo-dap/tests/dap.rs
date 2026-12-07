//! A scripted DAP client against a VM, in-process: the game runs on its own thread (frames of
//! tasks), the test is the editor. Breakpoints inside a coroutine, tasks as threads with their
//! own stacks, variables, watch and REPL evaluation, stepping over a `wait`, pausing a waiting
//! task, exception breakpoints, conditional breakpoints and log points, the TCP transport.
use gobo_core::compile_source;
use gobo_core::vm::{Limits, ScriptError, TaskHost, Vm};
use gobo_dap::{Bridge, Ctx, ProgramEvaluator, bridge, poll};
use gobo_lsp::json::{Json, obj};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

const SRC: &str = "use time::wait\n\ncoro fn brain(n: int) {\n    let a = n + 1\n    wait(1.0)\n    let b = a + 1\n    wait(1.0)\n    let c = b + 1\n}\ncoro fn run() {\n    brain(10)\n}\ncoro fn idle() {\n    wait(100.0)\n}\nfn boom(d: int) -> int {\n    10 / d\n}\ncoro fn crash() {\n    wait(0.5)\n    let z = boom(0)\n}\n";

struct NoInstance;
impl TaskHost for NoInstance {
    fn enter(&mut self, _owner: u64) -> Option<(*mut u64, usize)> {
        Some((std::ptr::null_mut(), 0))
    }
    fn leave(&mut self, _owner: u64, _completed: bool) {}
    fn trapped(&mut self, _owner: u64, _err: ScriptError) {}
}

struct Editor {
    tx: Sender<Json>,
    rx: Receiver<Json>,
    seq: i64,
    /// Events that arrived while waiting for something else.
    events: Vec<Json>,
    done: Arc<AtomicBool>,
    /// The game runs frames once the editor has sent `configurationDone`.
    go: Arc<AtomicBool>,
    game: Option<std::thread::JoinHandle<()>>,
}

/// Start the game: tasks `names` (owner 1), a frame of 0.5 s every few milliseconds.
fn start(names: &[&'static str]) -> Editor {
    let (client, req_rx, out_tx) = bridge::channel_pair();
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let go = Arc::new(AtomicBool::new(false));
    let g2 = go.clone();
    let names: Vec<&'static str> = names.to_vec();
    let game = std::thread::spawn(move || {
        let prog = compile_source(SRC, &[]).expect("compiles");
        let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
        for n in &names {
            let f = vm.program().func_index(n).unwrap();
            vm.spawn_task(f, 1).unwrap();
        }
        let shared = Bridge::new(
            Box::new(ProgramEvaluator::new(SRC)),
            "/game/brain.gobo",
            req_rx,
            out_tx,
        );
        let mut host = NoInstance;
        let ctx = Ctx(std::ptr::null_mut());
        while !d2.load(Ordering::Relaxed) {
            poll(&shared, &mut vm, ctx, SRC);
            if !g2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            vm.begin_task_frame(0.5);
            unsafe { vm.run_tasks(std::ptr::null_mut(), &mut host) };
            std::thread::sleep(Duration::from_millis(3));
        }
    });
    // the transport sends this when the editor connects
    let _ = client.requests.send(obj([
        ("type", "internal".into()),
        ("event", "connected".into()),
    ]));
    Editor {
        tx: client.requests,
        rx: client.messages,
        seq: 0,
        events: Vec::new(),
        done,
        go,
        game: Some(game),
    }
}

impl Editor {
    fn recv(&mut self) -> Json {
        match self.rx.recv_timeout(Duration::from_secs(10)) {
            Ok(m) => m,
            Err(_) => panic!(
                "the adapter went quiet after request {}; kept events: {:?}",
                self.seq, self.events
            ),
        }
    }

    /// Send a request and wait for its response (events that come first are kept).
    fn req(&mut self, command: &str, args: Json) -> Json {
        self.seq += 1;
        let seq = self.seq;
        self.tx
            .send(obj([
                ("seq", seq.into()),
                ("type", "request".into()),
                ("command", command.into()),
                ("arguments", args),
            ]))
            .unwrap();
        loop {
            let m = self.recv();
            if m.get("type").and_then(Json::as_str) == Some("response")
                && m.get("request_seq").and_then(Json::as_i64) == Some(seq)
            {
                if command == "configurationDone" {
                    self.go.store(true, Ordering::Relaxed);
                }
                return m;
            }
            self.events.push(m);
        }
    }

    fn ok(&mut self, command: &str, args: Json) -> Json {
        let r = self.req(command, args);
        assert_eq!(r.get("success"), Some(&Json::Bool(true)), "{command}: {r}");
        r.get("body").cloned().unwrap_or(Json::Null)
    }

    /// The next event named `name`.
    fn event(&mut self, name: &str) -> Json {
        if let Some(i) = self
            .events
            .iter()
            .position(|e| e.get("event").and_then(Json::as_str) == Some(name))
        {
            return self.events.remove(i);
        }
        loop {
            let m = self.recv();
            if m.get("event").and_then(Json::as_str) == Some(name) {
                return m;
            }
            self.events.push(m);
        }
    }

    fn setup(&mut self, lines: &[u32]) {
        self.ok("initialize", obj([("adapterID", "gobo".into())]));
        self.ok("launch", obj([]));
        let bps: Vec<Json> = lines.iter().map(|l| obj([("line", (*l).into())])).collect();
        let b = self.ok(
            "setBreakpoints",
            obj([
                ("source", obj([("path", "/game/brain.gobo".into())])),
                ("breakpoints", Json::Arr(bps)),
            ]),
        );
        for x in b.get("breakpoints").and_then(Json::as_array).unwrap() {
            assert_eq!(x.get("verified"), Some(&Json::Bool(true)), "{b}");
        }
        self.ok("configurationDone", obj([]));
    }

    fn stack(&mut self, thread: i64) -> Vec<(String, i64)> {
        let b = self.ok("stackTrace", obj([("threadId", thread.into())]));
        b.get("stackFrames")
            .and_then(Json::as_array)
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f.get("name").and_then(Json::as_str).unwrap().to_string(),
                    f.get("line").and_then(Json::as_i64).unwrap(),
                )
            })
            .collect()
    }

    fn threads(&mut self) -> Vec<(i64, String)> {
        let t = self.ok("threads", obj([]));
        t.get("threads")
            .and_then(Json::as_array)
            .unwrap()
            .iter()
            .map(|x| {
                (
                    x.get("id").and_then(Json::as_i64).unwrap(),
                    x.get("name").and_then(Json::as_str).unwrap().to_string(),
                )
            })
            .collect()
    }

    fn variables_of(&mut self, frame: i64, scope: &str) -> Vec<(String, String)> {
        let s = self.ok("scopes", obj([("frameId", frame.into())]));
        let r = s
            .get("scopes")
            .and_then(Json::as_array)
            .unwrap()
            .iter()
            .find(|x| x.get("name").and_then(Json::as_str) == Some(scope))
            .unwrap_or_else(|| panic!("no scope {scope}: {s}"))
            .get("variablesReference")
            .cloned()
            .unwrap();
        let v = self.ok("variables", obj([("variablesReference", r)]));
        v.get("variables")
            .and_then(Json::as_array)
            .unwrap()
            .iter()
            .map(|x| {
                (
                    x.get("name").and_then(Json::as_str).unwrap().to_string(),
                    x.get("value").and_then(Json::as_str).unwrap().to_string(),
                )
            })
            .collect()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        // a game stopped in the hook leaves when the editor goes away
        let _ = self.tx.send(obj([
            ("type", "internal".into()),
            ("event", "disconnected".into()),
        ]));
        if let Some(g) = self.game.take() {
            let _ = g.join();
        }
    }
}

fn thread_id(e: &Json) -> i64 {
    e.path("body.threadId").and_then(Json::as_i64).unwrap()
}

#[test]
fn a_breakpoint_inside_a_coroutine_shows_the_tasks_as_threads_with_their_own_stacks() {
    let mut ed = start(&["run", "idle"]);
    ed.setup(&[6]);
    let stopped = ed.event("stopped");
    assert_eq!(
        stopped.path("body.reason").and_then(Json::as_str),
        Some("breakpoint")
    );
    let tid = thread_id(&stopped);
    // the threads: the hooks, the task that stopped and the idle one (waiting 100 s)
    let ts = ed.threads();
    assert_eq!(ts.len(), 3, "{ts:?}");
    assert!(ts[0].1.starts_with("hooks"), "{ts:?}");
    assert!(
        ts.iter().any(|(id, n)| *id == tid && n.starts_with("run")),
        "{ts:?}"
    );
    let idle = ts
        .iter()
        .find(|(_, n)| n.starts_with("idle") && n.contains("wait"))
        .unwrap_or_else(|| panic!("{ts:?}"))
        .0;
    // the stopped task: brain at line 4, called from run at line 9
    assert_eq!(
        ed.stack(tid),
        vec![("brain".to_string(), 6), ("run".to_string(), 11)]
    );
    // the other task has its own stack: idle, waiting at line 12
    assert_eq!(ed.stack(idle), vec![("idle".to_string(), 14)]);
    // variables of the stopped frame: n = 10, a = 11 (b is not in scope yet)
    let frame = tid * 1000;
    let vars = ed.variables_of(frame, "Locals");
    assert!(vars.contains(&("n".into(), "10".into())), "{vars:?}");
    assert!(vars.contains(&("a".into(), "11".into())), "{vars:?}");
    assert!(!vars.iter().any(|(n, _)| n == "b"), "{vars:?}");
    // a watch expression, read-only, under fuel
    let w = ed.ok(
        "evaluate",
        obj([
            ("expression", "a * 2 + n".into()),
            ("frameId", frame.into()),
            ("context", "watch".into()),
        ]),
    );
    assert_eq!(w.get("result").and_then(Json::as_str), Some("32"));
    // an error is a failed response with the compiler's message, not a crash
    let r = ed.req(
        "evaluate",
        obj([
            ("expression", "nope + 1".into()),
            ("frameId", frame.into()),
            ("context", "watch".into()),
        ]),
    );
    assert_eq!(r.get("success"), Some(&Json::Bool(false)));
    assert!(r.to_string().contains("nope"), "{r}");
    // and a runaway one runs out of fuel instead of hanging the game
    let r = ed.req(
        "evaluate",
        obj([
            ("expression", "var i = 0\nwhile true { i += 1 }\ni".into()),
            ("frameId", frame.into()),
            ("context", "watch".into()),
        ]),
    );
    assert_eq!(r.get("success"), Some(&Json::Bool(false)), "{r}");
    assert!(r.to_string().contains("fuel"), "{r}");
    ed.ok("continue", obj([("threadId", tid.into())]));
}

#[test]
fn stepping_over_a_wait_ends_on_the_next_line_when_the_task_resumes() {
    let mut ed = start(&["run"]);
    // (line 2 has already run by the time the editor is connected: stop after the first wait)
    ed.setup(&[6]);
    let s = ed.event("stopped");
    let tid = thread_id(&s);
    assert_eq!(ed.stack(tid)[0], ("brain".to_string(), 6));
    ed.ok("next", obj([("threadId", tid.into())]));
    let s = ed.event("stopped");
    assert_eq!(s.path("body.reason").and_then(Json::as_str), Some("step"));
    assert_eq!(ed.stack(thread_id(&s))[0], ("brain".to_string(), 7)); // at the wait
    ed.ok("next", obj([("threadId", tid.into())])); // over the wait: the task suspends
    let s = ed.event("stopped");
    let top = ed.stack(thread_id(&s))[0].clone();
    assert_eq!(
        top,
        ("brain".to_string(), 8),
        "after the wait, in the same task"
    );
    let vars = ed.variables_of(thread_id(&s) * 1000, "Locals");
    assert!(vars.contains(&("b".into(), "12".into())), "{vars:?}");
    ed.ok("continue", obj([]));
}

#[test]
fn pause_stops_a_waiting_task_when_it_next_runs() {
    let mut ed = start(&["idle", "run"]);
    ed.ok("initialize", obj([]));
    ed.ok("configurationDone", obj([]));
    let ts = ed.threads();
    let id = ts
        .iter()
        .find(|(_, n)| n.starts_with("run"))
        .unwrap_or_else(|| panic!("{ts:?}"))
        .0;
    ed.ok("pause", obj([("threadId", id.into())]));
    let s = ed.event("stopped");
    assert_eq!(s.path("body.reason").and_then(Json::as_str), Some("pause"));
    assert_eq!(thread_id(&s), id);
    ed.ok("continue", obj([]));
}

#[test]
fn exception_breakpoints_stop_on_a_trap_with_the_stack() {
    let mut ed = start(&["crash"]);
    ed.ok("initialize", obj([]));
    ed.ok(
        "setExceptionBreakpoints",
        obj([("filters", Json::Arr(vec!["traps".into()]))]),
    );
    ed.ok("configurationDone", obj([]));
    let s = ed.event("stopped");
    assert_eq!(
        s.path("body.reason").and_then(Json::as_str),
        Some("exception")
    );
    assert!(
        s.path("body.text")
            .and_then(Json::as_str)
            .unwrap()
            .contains("division by zero"),
        "{s}"
    );
    let st = ed.stack(thread_id(&s));
    assert_eq!(st[0].0, "boom");
    assert_eq!(st[1].0, "crash");
    ed.ok("continue", obj([]));
}

#[test]
fn conditional_breakpoints_hit_counts_and_log_points() {
    let mut ed = start(&["run", "run"]);
    ed.ok("initialize", obj([]));
    let b = ed.ok(
        "setBreakpoints",
        obj([
            ("source", obj([("path", "/game/brain.gobo".into())])),
            (
                "breakpoints",
                Json::Arr(vec![
                    obj([("line", 6u32.into()), ("condition", "a > 100".into())]),
                    obj([
                        ("line", 7u32.into()),
                        ("logMessage", "a is {a} and n is {n}".into()),
                    ]),
                ]),
            ),
        ]),
    );
    assert_eq!(
        b.get("breakpoints").and_then(Json::as_array).unwrap().len(),
        2
    );
    ed.ok("configurationDone", obj([]));
    // the log point prints (twice: two tasks) and does not stop; the condition is never true
    let o1 = ed.event("output");
    assert!(
        o1.path("body.output")
            .and_then(Json::as_str)
            .unwrap()
            .contains("a is 11 and n is 10"),
        "{o1}"
    );
    let _ = ed.event("output");
    assert!(
        ed.events
            .iter()
            .all(|e| e.get("event").and_then(Json::as_str) != Some("stopped")),
        "nothing stopped: {:?}",
        ed.events
    );
}

#[test]
fn the_repl_evaluates_with_no_frame_while_the_game_runs() {
    let mut ed = start(&["idle"]);
    ed.ok("initialize", obj([]));
    ed.ok("configurationDone", obj([]));
    let r = ed.ok(
        "evaluate",
        obj([
            ("expression", "math::clamp(7.5, 0.0, 2.0) + 1.0".into()),
            ("context", "repl".into()),
        ]),
    );
    assert_eq!(r.get("result").and_then(Json::as_str), Some("3.0"));
    let r = ed.ok("gobo/eval", obj([("expression", "[1, 2, 3]".into())]));
    assert_eq!(r.get("result").and_then(Json::as_str), Some("[1, 2, 3]"));
    assert!(r.get("variablesReference").and_then(Json::as_u32).unwrap() > 0);
    // not stopped: continue is refused
    let r = ed.req("continue", obj([]));
    assert_eq!(r.get("success"), Some(&Json::Bool(false)));
}

#[test]
fn the_tcp_transport_carries_the_same_conversation() {
    use std::io::{BufReader, Write};
    use std::net::TcpStream;
    let t = gobo_dap::listen("127.0.0.1:0").unwrap();
    let addr = t.addr;
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let game = std::thread::spawn(move || {
        let prog = compile_source(SRC, &[]).unwrap();
        let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
        let f = vm.program().func_index("run").unwrap();
        vm.spawn_task(f, 1).unwrap();
        let shared = Bridge::new(
            Box::new(ProgramEvaluator::new(SRC)),
            "/game/brain.gobo",
            t.rx,
            t.tx,
        );
        let mut host = NoInstance;
        while !d2.load(Ordering::Relaxed) {
            poll(&shared, &mut vm, Ctx(std::ptr::null_mut()), SRC);
            vm.begin_task_frame(0.5);
            unsafe { vm.run_tasks(std::ptr::null_mut(), &mut host) };
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let send = |s: &mut TcpStream, seq: i64, command: &str, args: Json| {
        let j = obj([
            ("seq", seq.into()),
            ("type", "request".into()),
            ("command", command.into()),
            ("arguments", args),
        ]);
        let body = j.to_string();
        write!(s, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    };
    send(&mut s, 1, "initialize", obj([]));
    let mut got = Vec::new();
    while got.len() < 2 {
        got.push(gobo_lsp::server::read_message(&mut r).unwrap().unwrap());
    }
    assert!(
        got.iter()
            .any(|m| m.get("event").and_then(Json::as_str) == Some("initialized"))
    );
    send(
        &mut s,
        2,
        "setBreakpoints",
        obj([("breakpoints", Json::Arr(vec![obj([("line", 6u32.into())])]))]),
    );
    send(&mut s, 3, "configurationDone", obj([]));
    let mut stopped = false;
    for _ in 0..10 {
        let m = gobo_lsp::server::read_message(&mut r).unwrap().unwrap();
        if m.get("event").and_then(Json::as_str) == Some("stopped") {
            stopped = true;
            break;
        }
    }
    assert!(stopped, "the breakpoint stopped the game over TCP");
    send(&mut s, 4, "threads", obj([]));
    let m = loop {
        let m = gobo_lsp::server::read_message(&mut r).unwrap().unwrap();
        if m.get("request_seq").and_then(Json::as_i64) == Some(4) {
            break m;
        }
    };
    assert_eq!(m.get("success"), Some(&Json::Bool(true)));
    send(&mut s, 5, "disconnect", obj([]));
    drop(s);
    done.store(true, Ordering::Relaxed);
    game.join().unwrap();
}
