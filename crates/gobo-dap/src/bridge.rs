//! The VM side of the debugger and the transport.
//!
//! The game thread owns the VM. While it runs scripts it executes the [`DapHook`] when a
//! breakpoint, a step or a pause says so: the hook sends `stopped`, then **serves the editor's
//! requests from inside the call** (stack, variables, evaluate, ...) until `continue` or a step
//! arrives, so the game is frozen and the editor (another process, on the other end of a TCP
//! port) is not. Between frames the host calls [`poll`], which serves what has arrived
//! (set breakpoints, threads, the REPL) without stopping anything.
use crate::eval::{Ctx, Evaluator};
use crate::session::{Session, output_event};
use gobo_core::vm::Vm;
use gobo_core::vm::debug::{DebugHook, Resume, StopReason};
use gobo_lsp::json::{Json, obj};
use gobo_lsp::server::{read_message, write_message};
use std::io::BufReader;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The game thread's end of the conversation.
pub struct Bridge {
    pub session: Session,
    rx: Receiver<Json>,
    tx: Sender<Json>,
    seq: Arc<AtomicI64>,
    pub connected: bool,
}

pub type Shared = Arc<Mutex<Bridge>>;

/// The editor's end, for in-process use (tests, a host that does its own transport): requests
/// go in, responses and events come out.
pub struct Client {
    pub requests: Sender<Json>,
    pub messages: Receiver<Json>,
}

/// Both ends of an in-process conversation.
pub fn channel_pair() -> (Client, Receiver<Json>, Sender<Json>) {
    let (req_tx, req_rx) = channel();
    let (out_tx, out_rx) = channel();
    (
        Client {
            requests: req_tx,
            messages: out_rx,
        },
        req_rx,
        out_tx,
    )
}

impl Bridge {
    pub fn new(
        eval: Box<dyn Evaluator>,
        path: &str,
        rx: Receiver<Json>,
        tx: Sender<Json>,
    ) -> Shared {
        Arc::new(Mutex::new(Bridge {
            session: Session::new(eval, path),
            rx,
            tx,
            seq: Arc::new(AtomicI64::new(0)),
            connected: false,
        }))
    }

    fn send(&mut self, mut j: Json) {
        j.set("seq", (self.seq.fetch_add(1, Ordering::Relaxed) + 1).into());
        let _ = self.tx.send(j);
    }

    fn flush_events(&mut self) {
        for e in std::mem::take(&mut self.session.events) {
            self.send(e);
        }
    }

    /// Send an event or message of the host's own (`terminated`, `exited`).
    pub fn emit(&mut self, j: Json) {
        self.send(j);
    }

    /// A log sink for the script's VM: what `print` and `log::*` produce becomes an `output` event
    /// with the source and line (`path` is the script's file), sent straight to the editor from
    /// whichever thread runs the script (it does not take the bridge's lock, so it is safe to call
    /// from inside a hook).
    pub fn log_sink(&self, path: &str) -> DapLogSink {
        DapLogSink {
            tx: self.tx.clone(),
            seq: self.seq.clone(),
            path: path.to_string(),
        }
    }

    /// Say something on the editor's debug console.
    pub fn console(&mut self, text: &str) {
        self.send(output_event("console", text));
    }
}

/// The sink [`Bridge::log_sink`] makes: DAP `output` events for `print` and `log::*`.
pub struct DapLogSink {
    tx: Sender<Json>,
    seq: Arc<AtomicI64>,
    path: String,
}

impl gobo_core::log::LogSink for DapLogSink {
    fn record(&mut self, rec: &gobo_core::log::LogRecord) {
        let mut j = crate::session::log_event(rec, &self.path);
        j.set("seq", (self.seq.fetch_add(1, Ordering::Relaxed) + 1).into());
        let _ = self.tx.send(j);
    }
}

/// Attach the debugger to `vm` (whose program was compiled from `source`) and put the
/// session's breakpoints on it. Call again after a hot reload: the VM is a new one.
pub fn attach(shared: &Shared, vm: &mut Vm, source: &str) {
    let hook = Box::new(DapHook {
        shared: shared.clone(),
    });
    let mut b = shared.lock().unwrap();
    // a project program is several files: the session's map says which
    let map = match &b.session.map {
        Some(m) => m.clone(),
        None => gobo_syntax::SourceMap::single(&b.session.path, source),
    };
    vm.attach_debugger_map(hook, &map);
    b.session.reapply(vm);
}

/// Serve what the editor has sent, between frames (never blocks). Returns whether a client is
/// connected. `ctx` is what the host's functions take (the evaluator uses it for the world).
pub fn poll(shared: &Shared, vm: &mut Vm, ctx: Ctx, source: &str) -> bool {
    loop {
        let msg = {
            let b = shared.lock().unwrap();
            match b.rx.try_recv() {
                Ok(m) => m,
                Err(_) => break,
            }
        };
        match msg.get("type").and_then(Json::as_str) {
            Some("internal") => {
                let connected = msg.get("event").and_then(Json::as_str) == Some("connected");
                shared.lock().unwrap().connected = connected;
                if connected {
                    attach(shared, vm, source);
                } else {
                    vm.detach_debugger();
                }
            }
            _ => {
                let mut b = shared.lock().unwrap();
                if !vm.debugger_attached() {
                    drop(b);
                    attach(shared, vm, source);
                    b = shared.lock().unwrap();
                }
                let h = b.session.handle(vm, ctx, &msg);
                for o in h.out {
                    b.send(o);
                }
                b.flush_events();
                if h.disconnect {
                    vm.detach_debugger();
                    b.connected = false;
                }
            }
        }
    }
    // a hot reload made the VM a new one: attach again (and put the breakpoints back)
    let connected = shared.lock().unwrap().connected;
    if connected && !vm.debugger_attached() {
        attach(shared, vm, source);
    }
    connected
}

/// The hook the VM runs when it may have to stop.
pub struct DapHook {
    shared: Shared,
}

impl DebugHook for DapHook {
    fn stopped(&mut self, vm: &mut Vm, why: StopReason) -> Resume {
        let mut b = self.shared.lock().unwrap();
        let ctx = Ctx(vm.debug_ctx());
        if why == StopReason::Breakpoint && !b.session.breakpoint_stops(vm, ctx) {
            b.flush_events();
            return Resume::Continue;
        }
        let ev = b.session.stop_event(vm, &why);
        b.flush_events();
        b.send(ev);
        loop {
            match b.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(msg) => {
                    if msg.get("type").and_then(Json::as_str) == Some("internal") {
                        if msg.get("event").and_then(Json::as_str) == Some("disconnected") {
                            b.connected = false;
                            b.session.resumed();
                            vm.detach_debugger();
                            return Resume::Continue;
                        }
                        continue;
                    }
                    let h = b.session.handle(vm, ctx, &msg);
                    for o in h.out {
                        b.send(o);
                    }
                    b.flush_events();
                    if h.disconnect {
                        b.connected = false;
                        b.session.resumed();
                        vm.detach_debugger();
                        return Resume::Continue;
                    }
                    if let Some(r) = h.resume {
                        b.session.resumed();
                        return r;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    b.session.resumed();
                    vm.detach_debugger();
                    return Resume::Continue;
                }
            }
        }
    }
}

// ---- TCP ------------------------------------------------------------------------------------

/// The listening side of the debug port: the channels a [`Bridge`] is built with.
pub struct Transport {
    pub rx: Receiver<Json>,
    pub tx: Sender<Json>,
    pub addr: std::net::SocketAddr,
}

/// Listen on `addr` (`127.0.0.1:4711`; port 0 picks one) for one editor at a time. DAP messages
/// are `Content-Length` framed JSON, the same framing as the language server. A new connection
/// and a closed one reach the bridge as internal `connected` / `disconnected` messages.
pub fn listen(addr: &str) -> std::io::Result<Transport> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    let (req_tx, req_rx) = channel::<Json>();
    let (out_tx, out_rx) = channel::<Json>();
    let current: Arc<Mutex<Option<TcpStream>>> = Arc::new(Mutex::new(None));
    {
        let current = current.clone();
        std::thread::spawn(move || {
            for m in out_rx {
                let mut g = current.lock().unwrap();
                if let Some(s) = g.as_mut()
                    && write_message(s, &m).is_err()
                {
                    *g = None;
                }
            }
        });
    }
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_nodelay(true);
            let Ok(reader) = stream.try_clone() else {
                continue;
            };
            *current.lock().unwrap() = Some(stream);
            let internal = |e: &str| obj([("type", "internal".into()), ("event", e.into())]);
            let _ = req_tx.send(internal("connected"));
            let mut r = BufReader::new(reader);
            while let Ok(Some(m)) = read_message(&mut r) {
                if req_tx.send(m).is_err() {
                    return;
                }
            }
            *current.lock().unwrap() = None;
            let _ = req_tx.send(internal("disconnected"));
        }
    });
    Ok(Transport {
        rx: req_rx,
        tx: out_tx,
        addr: local,
    })
}
