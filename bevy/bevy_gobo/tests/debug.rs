//! L4b: the debugger and the REPL in a real Bevy app, over TCP. The app runs its frame loop on a
//! thread (a breakpoint freezes *that* thread, as it would the game); the test is the editor.
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_lsp::json::{Json, obj};
use gobo_lsp::server::read_message;
use std::io::{BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const SRC: &str = "@component struct Health { current: float = 10.0 }\n@resource struct Score { points: int = 0 }\n@behaviour\nstruct Shade {\n    var n: int = 0\n}\n\nimpl Shade {\n    @on(run) coro run(var self) {\n        loop {\n            wait(0.5)\n            self.n += 1\n        }\n    }\n}\n@behaviour\nstruct Talker {\n    var frames: int = 0\n}\n\nimpl Talker {\n    @on(update) fn update(var self, dt: float) {\n        self.frames += 1\n        if self.frames % 8 == 0 {\n            print(\"tick {self.frames}\")\n            log::warn(\"careful {self.frames}\")\n            log::debug(\"quiet {self.frames}\")\n        }\n    }\n}\nuse log\nuse ecs::{@component, @resource, @behaviour, @on}\nuse time::wait\n";

struct Game {
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Game {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Start a headless app with the debug port open; returns the port and the game handle.
fn game() -> (std::net::SocketAddr, Game) {
    let done = Arc::new(AtomicBool::new(false));
    let d2 = done.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let mut app = App::new();
        app.add_plugins(GoboPlugin);
        app.add_plugins(GoboDebugPlugin::new("127.0.0.1:0").script_path("/game/shade.gobo"));
        app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 64.0);
        let r = app.world_mut().gobo_load(SRC);
        assert!(r.rejected.is_none(), "{:?}", r.rejected);
        let w = app.world_mut();
        let e = w.spawn((Transform::default(), Name::new("shade_1"))).id();
        w.add_behaviour(e, "Shade", None).unwrap();
        w.spawn((Transform::default(), Name::new("target")));
        let t = w.spawn((Transform::default(), Name::new("talker"))).id();
        w.add_behaviour(t, "Talker", None).unwrap();
        tx.send(app.world().resource::<GoboDebugServer>().addr)
            .unwrap();
        while !d2.load(Ordering::Relaxed) {
            app.update();
            std::thread::sleep(Duration::from_millis(4));
        }
    });
    let addr = rx.recv_timeout(Duration::from_secs(60)).unwrap();
    (
        addr,
        Game {
            done,
            thread: Some(thread),
        },
    )
}

struct Editor {
    w: TcpStream,
    r: BufReader<TcpStream>,
    seq: i64,
    events: Vec<Json>,
}

impl Editor {
    fn connect(addr: std::net::SocketAddr) -> Editor {
        let w = TcpStream::connect(addr).unwrap();
        w.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let r = BufReader::new(w.try_clone().unwrap());
        Editor {
            w,
            r,
            seq: 0,
            events: Vec::new(),
        }
    }
    fn req(&mut self, command: &str, args: Json) -> Json {
        self.seq += 1;
        let seq = self.seq;
        let body = obj([
            ("seq", seq.into()),
            ("type", "request".into()),
            ("command", command.into()),
            ("arguments", args),
        ])
        .to_string();
        write!(self.w, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        loop {
            let m = read_message(&mut self.r)
                .unwrap()
                .expect("the debug port closed");
            if m.get("request_seq").and_then(Json::as_i64) == Some(seq) {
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
    fn event(&mut self, name: &str) -> Json {
        if let Some(i) = self
            .events
            .iter()
            .position(|e| e.get("event").and_then(Json::as_str) == Some(name))
        {
            return self.events.remove(i);
        }
        loop {
            let m = read_message(&mut self.r)
                .unwrap()
                .expect("the debug port closed");
            if m.get("event").and_then(Json::as_str) == Some(name) {
                return m;
            }
            self.events.push(m);
        }
    }
    fn eval(&mut self, expr: &str, context: &str) -> Result<String, String> {
        let r = self.req(
            "evaluate",
            obj([("expression", expr.into()), ("context", context.into())]),
        );
        if r.get("success") == Some(&Json::Bool(true)) {
            Ok(r.path("body.result")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string())
        } else {
            Err(r.get("message").and_then(Json::as_str).unwrap_or("").into())
        }
    }
}

#[test]
fn the_repl_reads_and_writes_the_running_world_in_its_tiers() {
    let (addr, _game) = game();
    let mut ed = Editor::connect(addr);
    ed.ok("initialize", obj([]));
    // a resource, a pure expression, an entity by name
    assert_eq!(ed.eval("res<Score>().points", "repl").as_deref(), Ok("0"));
    assert_eq!(ed.eval("1 + 2 * 3", "repl").as_deref(), Ok("7"));
    assert!(ed.eval("entity::named(\"shade_1\")", "repl").is_ok());
    let e = ed.eval("entity::named(\"nobody\")", "repl").unwrap_err();
    assert!(e.contains("nobody"), "{e}");
    // the console may write: a resource and a component, live
    ed.eval("insert_res(Score { points: 41 })", "repl").unwrap();
    assert_eq!(
        ed.eval("res<Score>().points + 1", "repl").as_deref(),
        Ok("42")
    );
    ed.eval(
        "insert(entity::named(\"target\"), Health { current: 3.5 })",
        "repl",
    )
    .unwrap();
    assert_eq!(
        ed.eval(
            "if let Some(h) = entity::named(\"target\").get<Health>() { h.current } else { -1.0 }",
            "repl"
        )
        .as_deref(),
        Ok("3.5")
    );
    // a watch is read-only: it can read but not change the world
    assert_eq!(ed.eval("res<Score>().points", "watch").as_deref(), Ok("41"));
    let e = ed
        .eval("insert_res(Score { points: 0 })", "watch")
        .unwrap_err();
    assert!(e.contains("read-only"), "{e}");
    assert_eq!(
        ed.eval("res<Score>().points", "watch").as_deref(),
        Ok("41"),
        "the refused write changed nothing"
    );
    // and every evaluation is under fuel
    let e = ed
        .eval("var i = 0\nwhile true { i += 1 }\ni", "repl")
        .unwrap_err();
    assert!(e.contains("fuel"), "{e}");
    // the game is still running after all that
    assert!(ed.eval("1", "repl").is_ok());
}

#[test]
fn a_breakpoint_in_a_behaviours_coroutine_freezes_the_game_and_not_the_editor() {
    let (addr, _game) = game();
    let mut ed = Editor::connect(addr);
    ed.ok("initialize", obj([]));
    let b = ed.ok(
        "setBreakpoints",
        obj([(
            "breakpoints",
            Json::Arr(vec![obj([("line", 12u32.into())])]),
        )]),
    );
    assert_eq!(
        b.path("breakpoints").and_then(Json::as_array).unwrap()[0].get("verified"),
        Some(&Json::Bool(true)),
        "{b}"
    );
    ed.ok("configurationDone", obj([]));
    let stopped = ed.event("stopped");
    assert_eq!(
        stopped.path("body.reason").and_then(Json::as_str),
        Some("breakpoint")
    );
    let tid = stopped
        .path("body.threadId")
        .and_then(Json::as_i64)
        .unwrap();
    // the task is a thread named after its coroutine and entity
    let t = ed.ok("threads", obj([]));
    let names: Vec<String> = t
        .get("threads")
        .and_then(Json::as_array)
        .unwrap()
        .iter()
        .map(|x| x.get("name").and_then(Json::as_str).unwrap().to_string())
        .collect();
    assert!(
        names
            .iter()
            .any(|n| n.starts_with("Shade.run") && n.contains("shade_1")),
        "{names:?}"
    );
    let st = ed.ok("stackTrace", obj([("threadId", tid.into())]));
    let top = &st.get("stackFrames").and_then(Json::as_array).unwrap()[0];
    assert_eq!(top.get("name").and_then(Json::as_str), Some("Shade::run"));
    assert_eq!(top.get("line").and_then(Json::as_i64), Some(12));
    assert_eq!(
        top.path("source.path").and_then(Json::as_str),
        Some("/game/shade.gobo")
    );
    // scopes: locals and the behaviour's fields
    let frame = top.get("id").and_then(Json::as_i64).unwrap();
    let sc = ed.ok("scopes", obj([("frameId", frame.into())]));
    let list = sc.get("scopes").and_then(Json::as_array).unwrap();
    let names: Vec<&str> = list
        .iter()
        .filter_map(|s| s.get("name").and_then(Json::as_str))
        .collect();
    assert!(
        names.contains(&"Locals") && names.contains(&"Self"),
        "{names:?}"
    );
    let selfref = list
        .iter()
        .find(|s| s.get("name").and_then(Json::as_str) == Some("Self"))
        .and_then(|s| s.get("variablesReference").cloned())
        .unwrap();
    let vars = ed.ok("variables", obj([("variablesReference", selfref)]));
    let n = vars
        .get("variables")
        .and_then(Json::as_array)
        .unwrap()
        .iter()
        .find(|v| v.get("name").and_then(Json::as_str) == Some("n"))
        .expect("the field n");
    assert_eq!(n.get("value").and_then(Json::as_str), Some("0"));
    // while the game is frozen the editor evaluates against the real world
    let r = ed.ok(
        "evaluate",
        obj([
            ("expression", "res<Score>().points".into()),
            ("frameId", frame.into()),
            ("context", "watch".into()),
        ]),
    );
    assert_eq!(r.get("result").and_then(Json::as_str), Some("0"));
    // step over the line, then let it go: the game runs on
    ed.ok("next", obj([("threadId", tid.into())]));
    let s = ed.event("stopped");
    assert_eq!(s.path("body.reason").and_then(Json::as_str), Some("step"));
    ed.ok("setBreakpoints", obj([("breakpoints", Json::Arr(vec![]))]));
    ed.ok("continue", obj([("threadId", tid.into())]));
    std::thread::sleep(Duration::from_millis(600));
    assert!(ed.eval("1", "repl").is_ok(), "the game runs again");
}

#[test]
fn print_and_log_reach_the_editors_console_with_source_and_line() {
    let (addr, _game) = game();
    let mut ed = Editor::connect(addr);
    ed.ok("initialize", obj([]));
    ed.ok("configurationDone", obj([]));
    // the script prints every 8th frame; the editor sees it with the file and line of the call
    let mut seen: Vec<(String, String, Option<String>, Option<i64>)> = Vec::new();
    while !(seen.iter().any(|s| s.1.starts_with("tick "))
        && seen.iter().any(|s| s.1.starts_with("[warn] careful")))
    {
        assert!(seen.len() < 60, "no print and warn in {seen:?}");
        let o = ed.event("output");
        let text = o
            .path("body.output")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        let cat = o
            .path("body.category")
            .and_then(Json::as_str)
            .unwrap()
            .to_string();
        let path = o
            .path("body.source.path")
            .and_then(Json::as_str)
            .map(str::to_string);
        let line = o.path("body.line").and_then(Json::as_i64);
        seen.push((cat, text, path, line));
    }
    let print = seen
        .iter()
        .find(|s| s.1.starts_with("tick "))
        .expect("print");
    assert_eq!(print.0, "stdout");
    assert_eq!(print.2.as_deref(), Some("/game/shade.gobo"));
    assert_eq!(print.3, Some(25), "{seen:?}");
    let warn = seen
        .iter()
        .find(|s| s.1.starts_with("[warn] careful"))
        .expect("warn");
    assert_eq!(warn.0, "stderr");
    assert_eq!(warn.3, Some(26));
    // `debug` is below the default level: it never reaches the editor
    assert!(!seen.iter().any(|s| s.1.contains("quiet")), "{seen:?}");
    // a REPL line may print too, on the console
    ed.eval("print(\"from the console\")", "repl").unwrap();
    loop {
        let o = ed.event("output");
        if o.path("body.output")
            .and_then(Json::as_str)
            .unwrap()
            .contains("from the console")
        {
            break;
        }
    }
}
