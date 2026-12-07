//! `gobo dap`: a debug adapter over stdio that **runs a script by itself** (no game around it),
//! so VS Code can launch a `.gobo` file or one of its tests under the debugger:
//!
//! ```json
//! { "type": "gobo", "request": "launch", "name": "Debug this file",
//!   "program": "${file}", "entry": "main" }
//! { "type": "gobo", "request": "launch", "name": "Debug a test",
//!   "program": "${file}", "test": "the door opens" }
//! ```
//!
//! `entry` is a function without parameters (default `main`); a plain function runs once, a
//! coroutine (`@test coro fn`, `coro fn`) runs as a task in simulated time (1/64 s a frame) until
//! it ends. The script cannot call host functions here (the language's own functions and the
//! prelude only); a game is debugged by attaching to its `GoboDebugPlugin` port.
use crate::bridge::{Bridge, attach, poll};
use crate::eval::{Ctx, ProgramEvaluator};
use crate::session::{Session, event, output_event};
use gobo_core::vm::{ErrorKind, Limits, ScriptError, TaskHost, Vm};
use gobo_lsp::json::{Json, obj};
use gobo_lsp::server::{read_message, write_message};
use std::io::{BufReader, Read, Write};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::Duration;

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

/// Run the adapter on `input` and `output` until the editor disconnects. Returns the exit code
/// of the process.
pub fn run<R: Read + Send + 'static, W: Write + Send + 'static>(input: R, mut output: W) -> i32 {
    let (req_tx, req_rx) = channel::<Json>();
    let (out_tx, out_rx) = channel::<Json>();
    std::thread::spawn(move || {
        let mut r = BufReader::new(input);
        while let Ok(Some(m)) = read_message(&mut r) {
            if req_tx.send(m).is_err() {
                break;
            }
        }
        // the editor closed the pipe
        let _ = req_tx.send(obj([
            ("type", "internal".into()),
            ("event", "disconnected".into()),
        ]));
    });
    std::thread::spawn(move || {
        for m in out_rx {
            if write_message(&mut output, &m).is_err() {
                break;
            }
        }
    });

    // phase 1: initialize and launch, answered by a throwaway session
    let mut hello = Session::new(Box::new(ProgramEvaluator::new("")), "");
    let mut dummy = Vm::new(
        Arc::new(gobo_core::compile_source("", &[]).expect("empty source")),
        vec![],
        Limits::default(),
    )
    .expect("empty vm");
    let mut seq = 0i64;
    let tx2 = out_tx.clone();
    let mut send = move |mut j: Json| {
        seq += 1;
        j.set("seq", seq.into());
        let _ = tx2.send(j);
    };
    let mut launch: Option<Json> = None;
    while launch.is_none() {
        let Ok(m) = req_rx.recv() else { return 0 };
        if m.get("type").and_then(Json::as_str) == Some("internal") {
            return 0;
        }
        let cmd = m.get("command").and_then(Json::as_str).unwrap_or("");
        let h = hello.handle(&mut dummy, Ctx(std::ptr::null_mut()), &m);
        for o in h.out {
            send(o);
        }
        if cmd == "launch" {
            launch = Some(m.get("arguments").cloned().unwrap_or(Json::Null));
        }
        if h.disconnect {
            return 0;
        }
    }
    let args = launch.unwrap_or(Json::Null);
    let program = args
        .get("program")
        .and_then(Json::as_str)
        .unwrap_or("")
        .to_string();
    let program = program.as_str();
    let mut fail = |msg: String| {
        send(output_event("stderr", &msg));
        send(event("terminated", obj([])));
        1
    };
    // `program` is a script, or a directory (or a file of a directory) with a `gobo.toml`: a project
    let sources = match gobo_core::project::open_absolute(std::path::Path::new(program)) {
        Ok(s) => s,
        Err(e) => return fail(e),
    };
    let (hir, map) = match gobo_core::check_project(&sources, None, &[], true, None) {
        Ok(h) => h,
        Err(e) => return fail(e.render()),
    };
    let prog = match gobo_core::compile::compile(&hir) {
        Ok(p) => Arc::new(p),
        Err(d) => {
            return fail(
                gobo_core::ProjectError {
                    map,
                    diagnostics: d,
                }
                .render(),
            );
        }
    };
    let src = map.text().to_string();
    let project = !map.is_single();
    // the function to run: a named test, or `entry` (default `main`)
    let test = args.get("test").and_then(Json::as_str);
    let entry = args.get("entry").and_then(Json::as_str).unwrap_or("main");
    let name = match test {
        Some(t) => hir
            .fns
            .iter()
            .find(|f| f.attrs.test && f.attrs.test_name.as_deref().unwrap_or(&f.name) == t)
            .map(|f| f.name.clone()),
        None => Some(entry.to_string()),
    };
    let Some(id) = name.as_deref().and_then(|n| prog.resolve_fn(n)) else {
        return fail(match test {
            Some(t) => format!("no test named \"{t}\""),
            None => format!(
                "`{entry}` is not defined (set `entry` or `test` in the launch configuration)"
            ),
        });
    };
    let mut vm = match Vm::new(prog.clone(), vec![], Limits::default()) {
        Ok(v) => v,
        Err(e) => return fail(e.to_string()),
    };
    let evaluator: Box<dyn crate::eval::Evaluator> = if project {
        Box::new(ProgramEvaluator::project(&sources))
    } else {
        Box::new(ProgramEvaluator::new(&src))
    };
    let shared = Bridge::new(evaluator, program, req_rx, out_tx);
    {
        let mut b = shared.lock().unwrap();
        b.connected = true;
        b.session.path = program.to_string();
        if project {
            b.session.set_map(map.clone());
        }
    }
    // `print` and `log::*` go to the Debug Console, each with its source and line; the level is
    // `logLevel` of the launch configuration (default `info`)
    vm.set_log_sink(Box::new(shared.lock().unwrap().log_sink(program)));
    vm.set_source_map(Arc::new(map.clone()));
    if let Some(l) = args.get("logLevel").and_then(Json::as_str) {
        match gobo_core::log::LogLevel::parse(l) {
            Some(level) => vm.set_log_level(level),
            None => send(output_event(
                "stderr",
                &format!("`logLevel` \"{l}\" is not trace, debug, info, warn, error or off"),
            )),
        }
    }
    attach(&shared, &mut vm, &src);
    // phase 2: breakpoints until `configurationDone`
    let ctx = Ctx(std::ptr::null_mut());
    loop {
        poll(&shared, &mut vm, ctx, &src);
        let b = shared.lock().unwrap();
        if b.session.configured || !b.connected {
            break;
        }
        drop(b);
        std::thread::sleep(Duration::from_millis(5));
    }
    // phase 3: run it
    let f = &prog.funcs[id as usize];
    let result: Result<(), ScriptError> = if f.may_yield {
        vm.spawn_task(id, 0).map(|_| ()).and_then(|()| {
            let mut host = RootHost { trap: None };
            for _ in 0..(3600 * 64) {
                vm.begin_task_frame(1.0 / 64.0);
                vm.run_tasks_hostless(&mut host);
                if let Some(e) = host.trap.take() {
                    return Err(e);
                }
                if vm.tasks().is_empty() {
                    break;
                }
            }
            Ok(())
        })
    } else if f.param_slots == 0 && f.rc_params == 0 && !f.ret_rc {
        vm.call_values_hostless(id, &[]).map(|_| ())
    } else {
        Err(ScriptError {
            kind: ErrorKind::BadCall(format!("`{}` must take no parameters to be run", f.name)),
            frames: vec![],
            message: None,
        })
    };
    let code = match result {
        Ok(()) => 0,
        Err(e) => {
            shared
                .lock()
                .unwrap()
                .emit(output_event("stderr", &e.render_map(&map)));
            1
        }
    };
    {
        let mut b = shared.lock().unwrap();
        b.emit(event("exited", obj([("exitCode", code.into())])));
        b.emit(event("terminated", obj([])));
    }
    // phase 4: answer until the editor disconnects
    while poll(&shared, &mut vm, ctx, &src) {
        std::thread::sleep(Duration::from_millis(10));
    }
    code
}

/// `gobo dap` on the process's own stdin and stdout.
pub fn run_stdio() -> i32 {
    run(std::io::stdin(), std::io::stdout())
}
