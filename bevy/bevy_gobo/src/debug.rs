//! The debugger and the REPL in a Bevy app (L4b): [`GoboDebugPlugin`] opens a TCP port that
//! speaks the Debug Adapter Protocol (`gobo-dap`).
//!
//! * **Stopped, the game is frozen and the editor is not.** A breakpoint, a step, a pause or a
//!   trap stops the *game thread* inside the VM; that thread then answers the editor's
//!   requests itself (threads, stacks, variables, evaluate) until `continue`. The editor is
//!   another process; nothing of it waits on the game's frame loop.
//! * **Running, requests are served once a frame** (`Last`): set breakpoints, list the tasks,
//!   evaluate in the REPL (`evaluate` with `context: "repl"`, or the custom `gobo/eval`).
//! * **Evaluation** compiles the expression against the loaded script, binds the frame's
//!   locals as parameters and runs it in a short-lived VM under fuel against the real world.
//!   A *watch* (read-only) may call only reads (`get<C>()`, `has<C>()`, `res<R>()`,
//!   `entity::named`, `time::..`); the REPL (project tier) may also issue commands (`insert`,
//!   `remove`, `trigger`, `send`, `insert_res`, `despawn`), which take effect like a script's own.
//!
//! The port speaks to one editor at a time. After a hot reload the VM is another one: the
//! debugger attaches to it on the next frame and the breakpoints are put back.
use crate::codec::ComponentCodec;
use crate::host::{HostCtx, QState};
use crate::runtime::GoboRuntime;
use bevy::prelude::*;
use gobo::Runtime;
use gobo_core::bytecode::Program;
use gobo_core::schema::Value;
use gobo_core::vm::{Dispatch, Limits};
use gobo_dap::eval::{
    Ctx, EvalScope, Evaluator, Tier, eval_fn, first_error, forbidden_host_calls, probe_fn,
    ret_of_probe, with_eval_fn,
};
use gobo_dap::{Bridge, Shared, poll};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

/// Opens the debug port. `GoboDebugPlugin::new("127.0.0.1:4711")`; port 0 picks a free one
/// (see [`GoboDebugServer::addr`]).
pub struct GoboDebugPlugin {
    pub addr: String,
    /// The path the editor sees for the script (what `stackTrace` reports as the source).
    pub script_path: String,
}

impl GoboDebugPlugin {
    pub fn new(addr: &str) -> GoboDebugPlugin {
        GoboDebugPlugin {
            addr: addr.to_string(),
            script_path: "scripts.gobo".to_string(),
        }
    }
    pub fn script_path(mut self, p: &str) -> GoboDebugPlugin {
        self.script_path = p.to_string();
        self
    }
}

/// The running debug server: its address and the conversation with the editor.
#[derive(Resource)]
pub struct GoboDebugServer {
    pub addr: SocketAddr,
    shared: Shared,
    env: Arc<Mutex<Option<EvalEnv>>>,
    generation: u64,
    /// The path the editor sees for the script (the `source` of the console's log lines).
    script_path: String,
    /// The debugger's log tap is on the runtime's router.
    tap_installed: bool,
}

impl GoboDebugServer {
    /// Is an editor connected?
    pub fn connected(&self) -> bool {
        self.shared.lock().unwrap().connected
    }
    /// Print a line on the editor's debug console.
    pub fn console(&self, text: &str) {
        self.shared.lock().unwrap().console(text);
    }
}

impl Plugin for GoboDebugPlugin {
    fn build(&self, app: &mut App) {
        let t = match gobo_dap::listen(&self.addr) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("gobo debug port {}: {e}", self.addr);
                return;
            }
        };
        let env = Arc::new(Mutex::new(None));
        let shared = Bridge::new(
            Box::new(WorldEvaluator {
                env: env.clone(),
                out: gobo_core::log::LogBuffer::new(),
            }),
            &self.script_path,
            t.rx,
            t.tx,
        );
        eprintln!("gobo debugger listening on {}", t.addr);
        app.insert_resource(GoboDebugServer {
            addr: t.addr,
            shared,
            env,
            generation: u64::MAX,
            script_path: self.script_path.clone(),
            tap_installed: false,
        });
        app.add_systems(Last, debug_poll);
    }
}

fn debug_poll(world: &mut World) {
    world.resource_scope(|world, mut server: Mut<GoboDebugServer>| {
        world.resource_scope(|world, mut rt: Mut<GoboRuntime>| {
            let rt = rt.bypass_change_detection();
            // `print` and `log::*` also go to the editor's Debug Console, with source and line
            // (the game's own log still gets them); a disconnected editor drops them
            if !server.tap_installed {
                let tap = server.shared.lock().unwrap().log_sink(&server.script_path);
                rt.log_router().set_tap(Some(Box::new(tap)));
                rt.apply_log_level();
                server.tap_installed = true;
            }
            if server.generation != rt.generation {
                *server.env.lock().unwrap() = rt.eval_env();
                server.generation = rt.generation;
                // a project is several files: the session names each (after a reload, the new ones)
                let map = rt
                    .debug_parts()
                    .map(|(_, _, m)| m.clone())
                    .filter(|m| !m.is_single());
                server.shared.lock().unwrap().session.map = map;
            }
            let Some((runtime, q, src)) = rt.debug_parts() else {
                return;
            };
            let src = src.text().to_string();
            let mut ctx = HostCtx {
                world: world as *mut World,
                q: q as *mut QState,
            };
            let shared = server.shared.clone();
            poll(
                &shared,
                runtime.vm_mut(),
                Ctx(&mut ctx as *mut HostCtx as *mut ()),
                &src,
            );
        });
    });
}

// ---- the evaluator -------------------------------------------------------------------------

/// A snapshot of what compiling an expression against the loaded script needs.
#[derive(Clone)]
pub(crate) struct EvalEnv {
    pub src: String,
    /// The files of a project (empty for a lone script, whose text is `src`).
    pub sources: Vec<gobo_core::project::ProjectSource>,
    pub interface: String,
    pub extra_modules: Vec<(&'static str, Vec<gobo::HostFnDesc>)>,
    pub limits: Limits,
    pub prog: Arc<Program>,
    pub codecs: Vec<(String, Arc<dyn ComponentCodec>)>,
}

impl EvalEnv {
    fn engine(&self, fuel: i64, out: gobo_core::log::LogBuffer) -> gobo::Engine<HostCtx> {
        let mut e = gobo::Engine::<HostCtx>::new()
            .interface(&self.interface)
            .module(crate::host::EntityApi::module())
            .module(crate::host::TimeApi::module())
            .module(crate::state::StateApi::module());
        for (name, fns) in &self.extra_modules {
            e = e.module(gobo::Module::new(name, fns.clone()));
        }
        e.ecs_hooks(
            crate::host::fetch,
            crate::host::commit,
            crate::host::command,
        )
        .ecs_values(crate::host::rc_values)
        .limits(Limits {
            fuel,
            ..self.limits
        })
        .dispatch(Dispatch::Match)
        // what an evaluation prints goes to the console of the editor (see `take_output`), not to
        // the game's log
        .log_level(gobo_core::log::LogLevel::Debug)
        .log_sink(move || Box::new(out.clone()))
    }
}

/// May an evaluation of this tier call the host function `name`?
fn allowed(tier: Tier, name: &str) -> bool {
    let read = name.starts_with("time::")
        || name == "entity::is_alive"
        || name == "entity::named"
        || name.starts_with("ecs$q::get_")
        || name.starts_with("ecs$q::has_")
        || name.starts_with("ecs$q::res_")
        || name.starts_with("ecs$q::rc_get_")
        || name.starts_with("ecs$q::removed_");
    match tier {
        Tier::ReadOnly => read,
        Tier::Project => {
            read || name.starts_with("ecs$q::cmd_")
                || name.starts_with("ecs$q::rc_set_")
                || name == "entity::despawn"
        }
    }
}

pub(crate) struct WorldEvaluator {
    env: Arc<Mutex<Option<EvalEnv>>>,
    out: gobo_core::log::LogBuffer,
}

fn hostctx<'a>(ctx: Ctx) -> Option<&'a mut HostCtx> {
    if ctx.0.is_null() {
        None
    } else {
        // SAFETY: the debugger passes back the context the VM was running with (or the one
        // `debug_poll` built), valid while the VM is stopped or the system runs
        Some(unsafe { &mut *(ctx.0 as *mut HostCtx) })
    }
}

impl Evaluator for WorldEvaluator {
    fn eval(
        &mut self,
        ctx: Ctx,
        input: &str,
        scope: &EvalScope,
        tier: Tier,
        fuel: i64,
    ) -> Result<Value, String> {
        let env = self
            .env
            .lock()
            .unwrap()
            .clone()
            .ok_or("no script is loaded")?;
        let live = hostctx(ctx).ok_or("the game is not in a state to evaluate (no world)")?;
        let engine = env.engine(fuel, self.out.clone());
        let probe = with_eval_fn(&env.sources, &env.src, scope, &probe_fn(scope, input));
        let checked = engine.compile_project(&probe);
        let ret = ret_of_probe(
            checked
                .as_ref()
                .map(|(h, _, _)| h)
                .map_err(|e| e.diagnostics.as_slice()),
        )?;
        let files = with_eval_fn(&env.sources, &env.src, scope, &eval_fn(scope, input, &ret));
        let (_, prog, _) = engine
            .compile_project(&files)
            .map_err(|e| first_error(&e.diagnostics))?;
        let id = prog
            .func_index("__eval")
            .or_else(|| prog.func_index("__eval::__eval"))
            .ok_or("internal: no entry")?;
        let bad = forbidden_host_calls(&prog, id, &|n| allowed(tier, n));
        if let Some(n) = bad.first() {
            return Err(match tier {
                Tier::ReadOnly => format!(
                    "`{n}` changes the world: a watch is read-only (use the debug console to run it)"
                ),
                Tier::Project => format!("`{n}` is not available to the debug console"),
            });
        }
        let mut rt: Runtime<HostCtx> = engine.instantiate(prog).map_err(|e| e.to_string())?;
        let prog = rt.vm().program().clone();
        // the host state the expression's functions read: this program's tables over the live
        // world, the live resources and reference-counted fields
        let (live_q, world) = (live.q, live.world);
        // SAFETY: the live state outlives this call
        let lq: &mut QState = unsafe { &mut *live_q };
        let mut q = Box::new(QState::default());
        q.rc = crate::host::RcPtr(lq.rc.0);
        q.rc_slots = lq.rc_slots.clone();
        q.states = lq.states.clone();
        q.dt = lq.dt;
        q.elapsed = lq.elapsed;
        q.last_run = lq.last_run;
        q.this_run = lq.this_run;
        for c in &prog.ecs.components {
            q.comps.push(
                env.codecs
                    .iter()
                    .find(|(n, _)| *n == c.name)
                    .map(|(_, c)| c.clone()),
            );
        }
        for res in &prog.ecs.resources {
            q.resource_names.push(res.name.clone());
            q.resources.push(
                lq.resource_names
                    .iter()
                    .position(|n| *n == res.name)
                    .and_then(|i| lq.resources.get(i).cloned())
                    .unwrap_or_default(),
            );
        }
        let mut ectx = HostCtx {
            world,
            q: &mut *q as *mut QState,
        };
        let args: Vec<Value> = scope.vars.iter().map(|(_, _, v)| v.clone()).collect();
        let r = rt.call_values(&mut ectx, id, &args);
        // what the expression changed outside the world (a resource, events, despawns) goes to
        // the live state, as the script's own commands would
        if tier == Tier::Project {
            for (i, name) in q.resource_names.iter().enumerate() {
                if let Some(j) = lq.resource_names.iter().position(|n| n == name)
                    && lq.resources[j].len() == q.resources[i].len()
                {
                    lq.resources[j] = q.resources[i].clone();
                    if let (Some(r), Some(w)) = (lq.res_removed.get_mut(j), q.res_removed.get(i)) {
                        *r = *w;
                    }
                }
            }
            lq.events.append(&mut q.events);
            lq.messages.append(&mut q.messages);
            lq.despawns.append(&mut q.despawns);
            lq.attach.append(&mut q.attach);
        }
        r.map_err(|e| {
            let hint = if matches!(e.trap(), Some(gobo_core::vm::Trap::OutOfFuel)) {
                " (evaluations run under fuel)"
            } else {
                ""
            };
            format!("{e}{hint}")
        })
    }

    fn take_output(&mut self) -> Vec<gobo_core::log::LogRecord> {
        self.out.take()
    }

    fn entity_name(&self, ctx: Ctx, bits: u64) -> Option<String> {
        let cx = hostctx(ctx)?;
        let e = Entity::from_bits(bits);
        let w = cx.world();
        let name = w.get::<Name>(e).map(|n| n.to_string());
        let alive = w.get_entity(e).is_ok();
        match (name, alive) {
            (Some(n), _) => Some(n),
            (None, true) => Some(format!("{e}")),
            (None, false) => Some(format!("{e} (despawned)")),
        }
    }

    fn components(&self, ctx: Ctx, entity: u64) -> Vec<(String, Value)> {
        let Some(cx) = hostctx(ctx) else {
            return Vec::new();
        };
        let Some(env) = self.env.lock().unwrap().clone() else {
            return Vec::new();
        };
        let e = Entity::from_bits(entity);
        let w = cx.world();
        let Ok(er) = w.get_entity(e) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (name, codec) in &env.codecs {
            let Some(ty) = env.prog.struct_ty(name) else {
                continue;
            };
            let Some(ptr) = er.get_by_id(codec.component_id()).ok() else {
                continue;
            };
            let mut words = vec![0u64; codec.slots()];
            // SAFETY: `ptr` is a live component of this codec's type
            unsafe { codec.read(ptr, &mut words) };
            out.push((name.clone(), env.prog.decode_flat(ty, &words)));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}
