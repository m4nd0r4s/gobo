//! The Debug Adapter Protocol, transport-free: [`Session::handle`] takes a request and the VM
//! and returns the responses and events. The same call serves a stopped game (the VM is inside
//! the debug hook) and a running one (the host polls between frames), so the editor's Threads
//! list, stacks, variables and the REPL work in both states.
//!
//! * **Threads.** Thread 1 is the code hooks run (`on update`, ...); every coroutine task is a
//!   thread of its own (`2 + slot`), named `Shade.run  shade_7 · wait 0.8 s`, with its own stack
//!   from the task's saved machine. `pause` on a waiting task stops it when it next runs.
//! * **Variables.** *Locals* (with their types), *Self* (the fields of the behaviour instance)
//!   and *Components* (what the host reports for the entity), values formatted by type.
//! * **Evaluate** is the watch, the hover and the REPL: a read-only evaluation for `watch` and
//!   `hover`, the project tier for `repl`; all under fuel (see [`crate::eval`]).
use crate::eval::{Ctx, EvalScope, Evaluator, Tier};
use gobo_core::schema::Value;
use gobo_core::ty::{Ty, Types};
use gobo_core::vm::Vm;
use gobo_core::vm::debug::{DbgFrame, Resume, StopReason};
use gobo_core::vm::task::{TaskRef, Wait};
use gobo_lsp::json::{Json, obj};

/// What handling one request produced.
#[derive(Default)]
pub struct Handled {
    /// Responses and events, in order.
    pub out: Vec<Json>,
    /// The machine should run on (only from a stopped state).
    pub resume: Option<Resume>,
    /// The client left: detach.
    pub disconnect: bool,
}

#[derive(Clone, Debug, Default)]
struct Bp {
    /// The file (index in the session's source map; 0 for a lone script).
    file: usize,
    /// The line the breakpoint landed on (the VM moves a request to the next line with code).
    line: u32,
    condition: Option<String>,
    log: Option<String>,
    hit: Option<String>,
    hits: u32,
}

#[derive(Clone)]
struct Var {
    name: String,
    ty: String,
    value: Value,
}

pub struct Session {
    eval: Box<dyn Evaluator>,
    pub path: String,
    /// The files of a project program (a lone script has none: `path` is its file).
    pub map: Option<gobo_syntax::SourceMap>,
    bps: Vec<Bp>,
    break_on_trap: bool,
    /// `(thread id, task)` as of the last refresh (`None`: the code hooks run).
    threads: Vec<(i64, Option<TaskRef>)>,
    /// `variablesReference - 1` -> children.
    vars: Vec<Vec<Var>>,
    /// Events produced outside a request (log points, condition errors).
    pub events: Vec<Json>,
    /// The thread the machine is stopped in, while it is.
    stopped_in: Option<i64>,
    /// The editor sent `configurationDone`: it has set its breakpoints.
    pub configured: bool,
}

const MAIN: i64 = 1;
const WATCH_FUEL: i64 = 1_000_000;
const REPL_FUEL: i64 = 5_000_000;

fn ok(req: &Json, body: Json) -> Json {
    obj([
        ("type", "response".into()),
        ("request_seq", req.get("seq").cloned().unwrap_or(Json::Null)),
        ("success", true.into()),
        ("command", req.get("command").cloned().unwrap_or(Json::Null)),
        ("body", body),
    ])
}

fn fail(req: &Json, message: &str) -> Json {
    obj([
        ("type", "response".into()),
        ("request_seq", req.get("seq").cloned().unwrap_or(Json::Null)),
        ("success", false.into()),
        ("command", req.get("command").cloned().unwrap_or(Json::Null)),
        ("message", message.into()),
    ])
}

pub fn event(name: &str, body: Json) -> Json {
    obj([
        ("type", "event".into()),
        ("event", name.into()),
        ("body", body),
    ])
}

/// The `output` event of a log record, with the `source` and `line` VS Code turns into a link:
/// `print` and the levels below `warn` are `stdout`, `warn` and `error` are `stderr`. `path` is the
/// script's path (empty: no location, as for a line typed in the Debug Console).
pub fn log_event(rec: &gobo_core::log::LogRecord, path: &str) -> Json {
    let category = if rec.level.is_severe() && !rec.print {
        "stderr"
    } else {
        "stdout"
    };
    let text = if rec.print {
        rec.message.clone()
    } else {
        format!("[{}] {}", rec.level.name(), rec.message)
    };
    let mut body = obj([
        ("category", category.into()),
        ("output", format!("{text}\n").into()),
    ]);
    // a project's record names its own file (an absolute path: the file of a lone script is the
    // one the editor gave)
    let path = if path.is_empty() || !std::path::Path::new(&*rec.file).is_absolute() {
        path
    } else {
        &rec.file
    };
    if !path.is_empty() && rec.line > 0 {
        let name = std::path::Path::new(path)
            .file_name()
            .map_or(path.to_string(), |n| n.to_string_lossy().into_owned());
        body.set(
            "source",
            obj([("name", name.into()), ("path", path.into())]),
        );
        body.set("line", rec.line.into());
        if rec.column > 0 {
            body.set("column", rec.column.into());
        }
    }
    event("output", body)
}

pub fn output_event(category: &str, text: &str) -> Json {
    event(
        "output",
        obj([
            ("category", category.into()),
            ("output", format!("{text}\n").into()),
        ]),
    )
}

fn type_text(vm: &Vm, t: Ty) -> String {
    let p = vm.program();
    Types {
        structs: &p.structs,
        tab: &p.tab,
    }
    .name(t)
}

/// The children of a compound value, as the Variables panel unfolds it.
fn children_of(v: &Value) -> Vec<(String, Value)> {
    match v {
        Value::Struct(fs) => fs.clone(),
        Value::Enum { fields, .. } => fields.clone(),
        Value::List(xs) | Value::Set(xs) => xs
            .iter()
            .enumerate()
            .map(|(i, x)| (format!("[{i}]"), x.clone()))
            .collect(),
        Value::Tuple(xs) => xs
            .iter()
            .enumerate()
            .map(|(i, x)| (format!(".{i}"), x.clone()))
            .collect(),
        Value::Map(kv) => kv.iter().map(|(k, x)| (k.display(), x.clone())).collect(),
        Value::Some(b) => children_of(b),
        _ => Vec::new(),
    }
}

fn is_compound(v: &Value) -> bool {
    !children_of(v).is_empty()
}

fn as_vars(kids: Vec<(String, Value)>) -> Vec<Var> {
    kids.into_iter()
        .map(|(name, value)| Var {
            name,
            ty: String::new(),
            value,
        })
        .collect()
}

/// The locals an evaluation can see: every one whose type can be written as a parameter.
fn scope_of(locals: &[(Var, Ty)]) -> EvalScope {
    EvalScope {
        vars: locals
            .iter()
            .filter(|(v, _)| !v.ty.contains("fn(") && v.ty != "none")
            .map(|(v, _)| (v.name.clone(), v.ty.clone(), v.value.clone()))
            .collect(),
        module: String::new(),
    }
}

/// `5`, `>3`, `>=3`, `%4`: the hit condition of a breakpoint.
fn hit_condition(c: &str, hits: u32) -> bool {
    let c = c.trim();
    let num = |s: &str| s.trim().parse::<u32>().ok();
    if let Some(n) = c.strip_prefix(">=") {
        num(n).is_none_or(|n| hits >= n)
    } else if let Some(n) = c.strip_prefix('>') {
        num(n).is_none_or(|n| hits > n)
    } else if let Some(n) = c.strip_prefix('%') {
        num(n).is_none_or(|n| n == 0 || hits.is_multiple_of(n))
    } else {
        num(c).is_none_or(|n| hits == n)
    }
}

impl Session {
    pub fn new(eval: Box<dyn Evaluator>, path: &str) -> Session {
        Session {
            eval,
            path: path.to_string(),
            map: None,
            bps: Vec::new(),
            break_on_trap: false,
            threads: Vec::new(),
            vars: Vec::new(),
            events: Vec::new(),
            stopped_in: None,
            configured: false,
        }
    }

    /// Tell the session the program is several files: breakpoints and frames name their file.
    pub fn set_map(&mut self, map: gobo_syntax::SourceMap) {
        self.map = Some(map);
    }

    /// The path of file `i` of the program.
    fn file_path(&self, i: usize) -> String {
        match &self.map {
            Some(m) if !m.is_single() => m
                .files()
                .get(i)
                .map_or_else(|| self.path.clone(), |f| f.path.clone()),
            _ => self.path.clone(),
        }
    }

    /// The file a path from the editor names (0 when it is not one of the program's).
    fn file_index(&self, path: &str) -> usize {
        let Some(m) = self.map.as_ref().filter(|m| !m.is_single()) else {
            return 0;
        };
        let canon = |p: &str| std::fs::canonicalize(p).ok();
        let want = canon(path);
        m.files()
            .iter()
            .position(|f| f.path == path || (want.is_some() && canon(&f.path) == want))
            .unwrap_or(0)
    }

    /// The module a frame at `offset` is in (`""` for a lone script): evaluations see its items.
    fn module_at(&self, vm: &Vm, offset: u32) -> String {
        match &self.map {
            Some(m) if !m.is_single() => m
                .files()
                .get(vm.file_of(offset))
                .map_or(String::new(), |f| f.module.clone()),
            _ => String::new(),
        }
    }

    pub fn evaluator(&mut self) -> &mut dyn Evaluator {
        &mut *self.eval
    }

    /// Put the session's breakpoints on a (new) VM: after a hot reload the VM is another one.
    pub fn reapply(&mut self, vm: &mut Vm) {
        let mut files: Vec<usize> = self.bps.iter().map(|b| b.file).collect();
        files.sort_unstable();
        files.dedup();
        for file in files {
            let lines: Vec<u32> = self
                .bps
                .iter()
                .filter(|b| b.file == file)
                .map(|b| b.line)
                .collect();
            vm.set_breakpoints_in(file, &lines);
        }
        vm.set_break_on_trap(self.break_on_trap);
    }

    // ---- threads and frames ----------------------------------------------------------------

    fn refresh_threads(&mut self, vm: &Vm) {
        self.threads.clear();
        self.threads.push((MAIN, None));
        for t in vm.tasks().live_tasks() {
            self.threads.push((2 + t.slot as i64, Some(t)));
        }
    }

    fn task_of(&self, thread: i64) -> Option<Option<TaskRef>> {
        self.threads
            .iter()
            .find(|(id, _)| *id == thread)
            .map(|(_, t)| *t)
    }

    /// The frames of a thread, innermost first, and the locals of each.
    fn frames_of(&self, vm: &Vm, thread: i64) -> Vec<(DbgFrame, Vec<(Var, Ty)>)> {
        let prog = vm.program().clone();
        let to_vars = |locals: Vec<(gobo_core::bytecode::LocalVar, Value)>| -> Vec<(Var, Ty)> {
            locals
                .into_iter()
                .map(|(v, val)| {
                    (
                        Var {
                            name: v.name.clone(),
                            ty: type_text(vm, v.ty),
                            value: val,
                        },
                        v.ty,
                    )
                })
                .collect()
        };
        let Some(task) = self.task_of(thread) else {
            return Vec::new();
        };
        if self.stopped_in == Some(thread) {
            return vm
                .debug_frames()
                .into_iter()
                .map(|f| {
                    let l = to_vars(vm.frame_locals(&f));
                    (f, l)
                })
                .collect();
        }
        match task.and_then(|t| vm.task_stack(t)) {
            Some(st) => st
                .frames
                .iter()
                .map(|f| (f.clone(), to_vars(st.locals(&prog, f))))
                .collect(),
            None => Vec::new(),
        }
    }

    fn entity_text(&self, ctx: Ctx, v: &Value) -> Option<String> {
        match v {
            Value::Int(b) => self
                .eval
                .entity_name(ctx, *b as u64)
                .or_else(|| Some(format!("Entity({b})"))),
            _ => None,
        }
    }

    fn thread_name(&self, ctx: Ctx, vm: &Vm, thread: i64, task: Option<TaskRef>) -> String {
        let Some(t) = task else {
            return "hooks (on update, on start, ...)".into();
        };
        let prog = vm.program();
        let frames = self.frames_of(vm, thread);
        let root = frames
            .last()
            .map(|(f, _)| prog.funcs[f.func as usize].name.replace("::", "."))
            .unwrap_or_else(|| "task".into());
        // the entity of the instance: the `self` of the outermost frame that has one
        let entity = frames.iter().rev().find_map(|(_, ls)| {
            ls.iter()
                .find(|(v, _)| v.name == "self")
                .and_then(|(v, _)| match &v.value {
                    Value::Struct(fs) => fs
                        .iter()
                        .find(|(n, _)| n == "entity")
                        .map(|(_, e)| e.clone()),
                    _ => None,
                })
        });
        let who = entity
            .and_then(|e| self.entity_text(ctx, &e))
            .map(|e| format!("  {e}"))
            .unwrap_or_default();
        let wait = match vm.tasks().describe(t) {
            Some((_, _, w, paused)) => {
                if paused {
                    " · paused".to_string()
                } else {
                    match w {
                        Wait::Ready => " · ready".into(),
                        Wait::Time(at) => {
                            format!(" · wait {:.1} s", (at - vm.tasks().now()).max(0.0))
                        }
                        Wait::Frame(f) => {
                            format!(" · wait {} frames", f.saturating_sub(vm.tasks().frame()))
                        }
                        Wait::Join { race, pending } => format!(
                            " · {}: {pending} branches",
                            if race { "race" } else { "all" }
                        ),
                    }
                }
            }
            None => String::new(),
        };
        format!("{root}{who}{wait}")
    }

    // ---- the stop --------------------------------------------------------------------------

    /// The breakpoint hook's decision: does the flag on the current line stop? Applies hit
    /// counts and conditions; a log point prints and does not stop.
    pub fn breakpoint_stops(&mut self, vm: &mut Vm, ctx: Ctx) -> bool {
        let thread = vm.current_task().map_or(MAIN, |t| 2 + t.slot as i64);
        self.stopped_in = Some(thread);
        self.refresh_threads(vm);
        let frames = self.frames_of(vm, thread);
        let stops = self.decide(vm, ctx, &frames);
        if !stops {
            self.stopped_in = None;
        }
        stops
    }

    fn decide(&mut self, vm: &Vm, ctx: Ctx, frames: &[(DbgFrame, Vec<(Var, Ty)>)]) -> bool {
        let Some((f0, locals)) = frames.first() else {
            return true;
        };
        let off = vm.frame_offset(f0);
        let (line, file) = (vm.line_of(off), vm.file_of(off));
        let Some(i) = self
            .bps
            .iter()
            .position(|b| b.line == line && b.file == file)
        else {
            return true;
        };
        let mut scope = scope_of(locals);
        scope.module = self.module_at(vm, off);
        self.bps[i].hits += 1;
        let hits = self.bps[i].hits;
        if let Some(h) = self.bps[i].hit.clone()
            && !hit_condition(&h, hits)
        {
            return false;
        }
        if let Some(c) = self.bps[i].condition.clone() {
            match self.eval.eval(ctx, &c, &scope, Tier::ReadOnly, WATCH_FUEL) {
                Ok(Value::Bool(false)) => return false,
                Ok(_) => {}
                Err(e) => self.events.push(output_event(
                    "stderr",
                    &format!("breakpoint condition: {e}"),
                )),
            }
        }
        if let Some(msg) = self.bps[i].log.clone() {
            let text = self.interpolate(ctx, &msg, &scope);
            self.events.push(output_event("console", &text));
            return false;
        }
        true
    }

    fn interpolate(&mut self, ctx: Ctx, msg: &str, scope: &EvalScope) -> String {
        let mut out = String::new();
        let mut rest = msg;
        while let Some(a) = rest.find('{') {
            out.push_str(&rest[..a]);
            let Some(b) = rest[a..].find('}') else { break };
            let expr = &rest[a + 1..a + b];
            match self.eval.eval(ctx, expr, scope, Tier::ReadOnly, WATCH_FUEL) {
                Ok(v) => out.push_str(&v.display()),
                Err(e) => out.push_str(&format!("<{e}>")),
            }
            rest = &rest[a + b + 1..];
        }
        out.push_str(rest);
        out
    }

    /// The `stopped` event for a stop, and the session's note of where the machine is.
    pub fn stop_event(&mut self, vm: &Vm, why: &StopReason) -> Json {
        let thread = vm.current_task().map_or(MAIN, |t| 2 + t.slot as i64);
        self.stopped_in = Some(thread);
        self.refresh_threads(vm);
        self.vars.clear();
        let (reason, text) = match why {
            StopReason::Breakpoint => ("breakpoint", String::new()),
            StopReason::Step => ("step", String::new()),
            StopReason::Pause => ("pause", String::new()),
            StopReason::Trap(t, m) => (
                "exception",
                match m {
                    Some(m) => format!("{t}: {m}"),
                    None => t.to_string(),
                },
            ),
        };
        let mut body = obj([
            ("reason", reason.into()),
            ("threadId", thread.into()),
            ("allThreadsStopped", true.into()),
        ]);
        if !text.is_empty() {
            body.set("text", text.into());
            body.set("description", "Paused on a trap".into());
        }
        event("stopped", body)
    }

    /// The machine runs on: forget the stop.
    pub fn resumed(&mut self) {
        self.stopped_in = None;
        self.vars.clear();
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped_in.is_some()
    }

    // ---- requests --------------------------------------------------------------------------

    fn var_json(&mut self, ctx: Ctx, name: &str, ty: &str, v: &Value) -> Json {
        let shown = if ty == "Entity" {
            self.entity_text(ctx, v)
        } else {
            None
        }
        .unwrap_or_else(|| v.display());
        let mut j = obj([
            ("name", name.into()),
            ("value", shown.into()),
            ("variablesReference", 0u32.into()),
        ]);
        if !ty.is_empty() {
            j.set("type", ty.into());
        }
        if is_compound(v) {
            self.vars.push(as_vars(children_of(v)));
            j.set("variablesReference", self.vars.len().into());
        }
        j
    }

    fn scope_json(&mut self, name: &str, vars: Vec<Var>) -> Json {
        let n = vars.len();
        self.vars.push(vars);
        obj([
            ("name", name.into()),
            ("variablesReference", self.vars.len().into()),
            ("namedVariables", n.into()),
            ("expensive", false.into()),
        ])
    }

    /// Handle one request. `ctx` is the context the host's functions take.
    pub fn handle(&mut self, vm: &mut Vm, ctx: Ctx, req: &Json) -> Handled {
        let mut h = Handled::default();
        let cmd = req.get("command").and_then(Json::as_str).unwrap_or("");
        let args = req.get("arguments").cloned().unwrap_or(Json::Null);
        let stopped = self.is_stopped();
        match cmd {
            "initialize" => {
                h.out.push(ok(
                    req,
                    obj([
                        ("supportsConfigurationDoneRequest", true.into()),
                        ("supportsConditionalBreakpoints", true.into()),
                        ("supportsHitConditionalBreakpoints", true.into()),
                        ("supportsLogPoints", true.into()),
                        ("supportsEvaluateForHovers", true.into()),
                        ("supportsTerminateRequest", false.into()),
                        (
                            "exceptionBreakpointFilters",
                            Json::Arr(vec![obj([
                                ("filter", "traps".into()),
                                ("label", "Traps".into()),
                                ("default", false.into()),
                            ])]),
                        ),
                    ]),
                ));
                h.out.push(event("initialized", obj([])));
            }
            "launch" | "attach" => {
                // `program` (or `scriptPath`) names the script the editor has open
                if let Some(p) = args
                    .get("scriptPath")
                    .or_else(|| args.get("program"))
                    .and_then(Json::as_str)
                {
                    self.path = p.to_string();
                }
                h.out.push(ok(req, obj([])));
            }
            "configurationDone" => {
                self.configured = true;
                h.out.push(ok(req, obj([])));
            }
            "setBreakpoints" => {
                let items = args
                    .get("breakpoints")
                    .and_then(Json::as_array)
                    .unwrap_or(&[])
                    .to_vec();
                let wanted: Vec<u32> = items
                    .iter()
                    .filter_map(|b| b.get("line").and_then(Json::as_u32))
                    .collect();
                let file = args
                    .get("source")
                    .and_then(|s| s.get("path"))
                    .and_then(Json::as_str)
                    .map_or(0, |p| self.file_index(p));
                let landed = vm.set_breakpoints_in(file, &wanted);
                self.bps.retain(|b| b.file != file);
                let mut out = Vec::new();
                for (b, at) in items.iter().zip(landed) {
                    let s = |k: &str| {
                        b.get(k)
                            .and_then(Json::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(String::from)
                    };
                    match at {
                        Some(line) => {
                            self.bps.push(Bp {
                                file,
                                line,
                                condition: s("condition"),
                                log: s("logMessage"),
                                hit: s("hitCondition"),
                                hits: 0,
                            });
                            out.push(obj([("verified", true.into()), ("line", line.into())]));
                        }
                        None => out.push(obj([
                            ("verified", false.into()),
                            ("message", "no code on or near this line".into()),
                        ])),
                    }
                }
                h.out.push(ok(req, obj([("breakpoints", Json::Arr(out))])));
            }
            "setExceptionBreakpoints" => {
                let on = args
                    .get("filters")
                    .and_then(Json::as_array)
                    .is_some_and(|f| f.iter().any(|x| x.as_str() == Some("traps")));
                self.break_on_trap = on;
                vm.set_break_on_trap(on);
                h.out.push(ok(req, obj([])));
            }
            "threads" => {
                self.refresh_threads(vm);
                let list = self.threads.clone();
                let ts: Vec<Json> = list
                    .iter()
                    .map(|(id, t)| {
                        obj([
                            ("id", (*id).into()),
                            ("name", self.thread_name(ctx, vm, *id, *t).into()),
                        ])
                    })
                    .collect();
                h.out.push(ok(req, obj([("threads", Json::Arr(ts))])));
            }
            "stackTrace" => {
                let tid = args.get("threadId").and_then(Json::as_i64).unwrap_or(MAIN);
                self.refresh_threads(vm);
                let frames = self.frames_of(vm, tid);
                let prog = vm.program().clone();
                let list: Vec<Json> = frames
                    .iter()
                    .enumerate()
                    .map(|(depth, (f, _))| {
                        let off = vm.frame_offset(f);
                        let path = self.file_path(vm.file_of(off));
                        let file = std::path::Path::new(&path)
                            .file_name()
                            .map_or(String::new(), |n| n.to_string_lossy().into_owned());
                        obj([
                            ("id", (tid * 1000 + depth as i64).into()),
                            ("name", prog.funcs[f.func as usize].name.clone().into()),
                            (
                                "source",
                                obj([("name", file.into()), ("path", path.into())]),
                            ),
                            ("line", vm.line_of(off).into()),
                            ("column", 1u32.into()),
                        ])
                    })
                    .collect();
                let n = list.len();
                h.out.push(ok(
                    req,
                    obj([("stackFrames", Json::Arr(list)), ("totalFrames", n.into())]),
                ));
            }
            "scopes" => {
                let id = args.get("frameId").and_then(Json::as_i64).unwrap_or(0);
                let (tid, depth) = (id / 1000, (id % 1000) as usize);
                let frames = self.frames_of(vm, tid);
                let mut scopes = Vec::new();
                if let Some((_, locals)) = frames.get(depth) {
                    let vars: Vec<Var> = locals.iter().map(|(v, _)| v.clone()).collect();
                    scopes.push(self.scope_json("Locals", vars));
                    if let Some((sv, _)) = locals.iter().find(|(v, _)| v.name == "self") {
                        scopes.push(self.scope_json("Self", as_vars(children_of(&sv.value))));
                        let bits = match sv.value.field("entity") {
                            Some(Value::Int(b)) => Some(*b as u64),
                            _ => None,
                        };
                        if let Some(b) = bits {
                            let comps = as_vars(self.eval.components(ctx, b));
                            if !comps.is_empty() {
                                scopes.push(self.scope_json("Components", comps));
                            }
                        }
                    }
                }
                h.out.push(ok(req, obj([("scopes", Json::Arr(scopes))])));
            }
            "variables" => {
                let r = args
                    .get("variablesReference")
                    .and_then(Json::as_u32)
                    .unwrap_or(0) as usize;
                let kids = r.checked_sub(1).and_then(|i| self.vars.get(i)).cloned();
                let mut out = Vec::new();
                for v in kids.unwrap_or_default() {
                    out.push(self.var_json(ctx, &v.name, &v.ty, &v.value));
                }
                h.out.push(ok(req, obj([("variables", Json::Arr(out))])));
            }
            "evaluate" | "gobo/eval" => {
                let expr = args.get("expression").and_then(Json::as_str).unwrap_or("");
                let context = args.get("context").and_then(Json::as_str).unwrap_or("repl");
                let (tier, fuel) = if context == "repl" || cmd == "gobo/eval" {
                    (Tier::Project, REPL_FUEL)
                } else {
                    (Tier::ReadOnly, WATCH_FUEL)
                };
                let mut scope = EvalScope::default();
                if let Some(id) = args.get("frameId").and_then(Json::as_i64) {
                    let (tid, depth) = (id / 1000, (id % 1000) as usize);
                    self.refresh_threads(vm);
                    if let Some((f, locals)) = self.frames_of(vm, tid).get(depth) {
                        scope = scope_of(locals);
                        scope.module = self.module_at(vm, vm.frame_offset(f));
                    }
                }
                let result = self.eval.eval(ctx, expr, &scope, tier, fuel);
                // what the line printed shows on the console after a REPL line; a watch's is dropped
                let printed = self.eval.take_output();
                if context == "repl" || cmd == "gobo/eval" {
                    for rec in &printed {
                        self.events.push(log_event(rec, ""));
                    }
                }
                match result {
                    Ok(v) => {
                        let mut body = obj([
                            ("result", v.display().into()),
                            ("variablesReference", 0u32.into()),
                        ]);
                        if is_compound(&v) {
                            self.vars.push(as_vars(children_of(&v)));
                            body.set("variablesReference", self.vars.len().into());
                        }
                        h.out.push(ok(req, body));
                    }
                    Err(e) => h.out.push(fail(req, &e)),
                }
            }
            "continue" | "next" | "stepIn" | "stepOut" if !stopped => {
                h.out.push(fail(req, "the program is not stopped"));
            }
            "continue" => {
                h.out
                    .push(ok(req, obj([("allThreadsContinued", true.into())])));
                h.resume = Some(Resume::Continue);
            }
            "next" | "stepIn" | "stepOut" => {
                h.out.push(ok(req, obj([])));
                h.resume = Some(match cmd {
                    "next" => Resume::StepOver,
                    "stepIn" => Resume::StepIn,
                    _ => Resume::StepOut,
                });
            }
            "pause" => {
                let tid = args.get("threadId").and_then(Json::as_i64).unwrap_or(MAIN);
                self.refresh_threads(vm);
                match self.task_of(tid) {
                    Some(Some(t)) => vm.break_task_on_resume(t),
                    _ => {
                        if let Some(p) = vm.pause_handle() {
                            p.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    }
                }
                h.out.push(ok(req, obj([])));
            }
            "disconnect" | "terminate" => {
                h.out.push(ok(req, obj([])));
                h.disconnect = true;
                if stopped {
                    h.resume = Some(Resume::Continue);
                }
            }
            _ => h
                .out
                .push(fail(req, &format!("unsupported request `{cmd}`"))),
        }
        h
    }
}
