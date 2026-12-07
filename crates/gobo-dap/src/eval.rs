//! Evaluating Gobo in the context of a stopped frame (watch, hover, conditions, log points) or
//! of a running game (the REPL), **under fuel**.
//!
//! An expression is compiled as a function whose parameters are the frame's locals:
//! `fn __eval(x: int, self: Shade) -> T { <input> }`, so it reads exactly what the frame holds
//! (copies: value semantics) and cannot change the paused code. Whether it may touch the *world*
//! is the host's call, made by a [`Tier`]: a **read-only** evaluation may call only the host
//! functions the host lists as reads (the scan walks every function the expression can reach,
//! closures included); the **project** tier of the REPL may also use the ones that change the
//! world (`insert`, `trigger`, ...).
use gobo_core::bytecode::{Op, Program, bx_of, op_of};
use gobo_core::schema::Value;
use std::collections::HashMap;

/// What an evaluation may do to the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Watch, hover, conditions, log points: reads only.
    ReadOnly,
    /// The REPL in a game: reads and the commands a script can issue.
    Project,
}

/// The locals an evaluation can see: `(name, type as Gobo writes it, value)`.
#[derive(Clone, Debug, Default)]
pub struct EvalScope {
    pub vars: Vec<(String, String, Value)>,
    /// The module of the frame (`""`: a lone script). In a project the evaluation sees that
    /// module's items, as if it were written in a file of its own that has `use module::*`.
    pub module: String,
}

/// A context pointer the host's functions take (the `HostCtx` of the stopped run); the adapter
/// only passes it back to the host. Valid while the VM is stopped in the call that produced it.
#[derive(Clone, Copy)]
pub struct Ctx(pub *mut ());

/// The host's side of the debugger: how to evaluate, and what the world calls things.
pub trait Evaluator: Send {
    /// Evaluate `input` (an expression, or statements ending in one) with `scope` in scope.
    fn eval(
        &mut self,
        ctx: Ctx,
        input: &str,
        scope: &EvalScope,
        tier: Tier,
        fuel: i64,
    ) -> Result<Value, String>;
    /// A readable name for an entity (`shade_7`), if the host has one.
    fn entity_name(&self, _ctx: Ctx, _bits: u64) -> Option<String> {
        None
    }
    /// The components of an entity as values (the *Components* scope).
    fn components(&self, _ctx: Ctx, _entity: u64) -> Vec<(String, Value)> {
        Vec::new()
    }
    /// What the evaluations since the last call printed or logged (`print`, `log::*`); the session
    /// shows it on the Debug Console after a REPL line and drops it for a watch.
    fn take_output(&mut self) -> Vec<gobo_core::log::LogRecord> {
        Vec::new()
    }
}

/// Every host function an entry function can reach (calls, and closure bodies) that `allow`
/// does not accept, by name.
pub fn forbidden_host_calls(
    prog: &Program,
    entry: u32,
    allow: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let mut seen = vec![false; prog.funcs.len()];
    let mut stack = vec![entry as usize];
    // a closure can be called from anywhere: its body counts
    stack.extend(
        prog.funcs
            .iter()
            .enumerate()
            .filter(|(_, f)| f.closure_sig.is_some())
            .map(|(i, _)| i),
    );
    let mut bad: Vec<String> = Vec::new();
    while let Some(i) = stack.pop() {
        if i >= seen.len() || seen[i] {
            continue;
        }
        seen[i] = true;
        let Some(f) = prog.funcs.get(i) else { continue };
        for &ins in &f.code {
            match Op::from_u8(op_of(ins)) {
                Some(Op::Call) => stack.push(bx_of(ins)),
                Some(Op::CallHost) => {
                    if let Some(h) = prog.host.get(bx_of(ins))
                        && !allow(&h.name)
                        && !bad.contains(&h.name)
                    {
                        bad.push(h.name.clone());
                    }
                }
                _ => {}
            }
        }
    }
    bad
}

/// An evaluator for programs with no host functions: it compiles `source` plus the evaluation
/// function with the plain front end. Used by the in-process tests and by tools without a game.
pub struct ProgramEvaluator {
    source: String,
    /// The files of a project program (`source` is empty then).
    sources: Vec<gobo_core::project::ProjectSource>,
    cache: HashMap<String, (std::sync::Arc<Program>, u32)>,
    out: gobo_core::log::LogBuffer,
}

impl ProgramEvaluator {
    pub fn new(source: &str) -> ProgramEvaluator {
        ProgramEvaluator {
            source: source.to_string(),
            sources: Vec::new(),
            cache: HashMap::new(),
            out: gobo_core::log::LogBuffer::new(),
        }
    }

    /// An evaluator for a project: the evaluation function lives in a module of its own that
    /// imports everything of the frame's module.
    pub fn project(sources: &[gobo_core::project::ProjectSource]) -> ProgramEvaluator {
        ProgramEvaluator {
            source: String::new(),
            sources: sources.to_vec(),
            cache: HashMap::new(),
            out: gobo_core::log::LogBuffer::new(),
        }
    }

    /// The program source(s) with `func` (the text of the evaluation function) added.
    fn with_fn(&self, scope: &EvalScope, func: &str) -> Vec<gobo_core::project::ProjectSource> {
        with_eval_fn(&self.sources, &self.source, scope, func)
    }
}

/// The sources of a program with an evaluation function added: a lone script gets the function
/// appended to its text; a project gets a module of its own (`__eval`) with `use frame_module::*`.
pub fn with_eval_fn(
    sources: &[gobo_core::project::ProjectSource],
    single: &str,
    scope: &EvalScope,
    func: &str,
) -> Vec<gobo_core::project::ProjectSource> {
    let mut v = sources.to_vec();
    if v.is_empty() {
        v.push(gobo_core::project::ProjectSource::single(
            "",
            &format!("{single}\n{func}"),
        ));
    } else {
        let uses = if scope.module.is_empty() {
            String::new()
        } else {
            format!("use {}::*\n", scope.module)
        };
        v.push(gobo_core::project::ProjectSource {
            path: "<eval>".into(),
            module: "__eval".into(),
            text: format!("{uses}{func}"),
        });
    }
    v
}

fn params_of(scope: &EvalScope) -> String {
    scope
        .vars
        .iter()
        .map(|(n, t, _)| format!("{n}: {t}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `fn __probe(a: int) { let __v = { input } }`: its checked form tells the type of the input.
pub fn probe_source(src: &str, scope: &EvalScope, input: &str) -> String {
    format!(
        "{src}\nfn __probe({}) {{ let __v = {{ {input}\n}} }}\n",
        params_of(scope)
    )
}

/// `fn __probe(..)` alone (see [`probe_source`]).
pub fn probe_fn(scope: &EvalScope, input: &str) -> String {
    format!(
        "fn __probe({}) {{ let __v = {{ {input}\n}} }}\n",
        params_of(scope)
    )
}

/// `fn __eval(..)` alone (see [`eval_source`]).
pub fn eval_fn(scope: &EvalScope, input: &str, ret: &str) -> String {
    let ret = if ret.is_empty() {
        String::new()
    } else {
        format!(" -> {ret}")
    };
    format!("fn __eval({}){ret} {{ {input}\n}}\n", params_of(scope))
}

/// The function that evaluates `input`, with `ret` as its result type text (`""`: unit).
pub fn eval_source(src: &str, scope: &EvalScope, input: &str, ret: &str) -> String {
    let ret = if ret.is_empty() {
        String::new()
    } else {
        format!(" -> {ret}")
    };
    format!(
        "{src}\nfn __eval({}){ret} {{ {input}\n}}\n",
        params_of(scope)
    )
}

/// The first error of a failed compile, as one message.
pub fn first_error(d: &[gobo_syntax::Diagnostic]) -> String {
    let e = d
        .iter()
        .find(|d| d.severity == gobo_syntax::Severity::Error)
        .or(d.first())
        .expect("a failed compile has a diagnostic");
    let mut s = format!("error[{}]: {}", e.code, e.message);
    if let Some(h) = &e.help {
        s.push_str(&format!("\n  help: {h}"));
    }
    s
}

/// The name of the type of `__v` in the checked probe (`""` for unit).
pub fn probe_type(hir: &gobo_core::hir::Hir) -> Result<String, String> {
    let f = hir
        .fns
        .iter()
        .find(|f| f.name == "__probe" || f.name == "__eval::__probe")
        .ok_or("internal: no probe")?;
    let ty = f
        .locals
        .iter()
        .find(|l| l.name == "__v")
        .map(|l| l.ty)
        .ok_or("internal: no type")?;
    let name = gobo_core::ty::Types {
        structs: &hir.structs,
        tab: &hir.tab,
    }
    .name(ty);
    match name.as_str() {
        "()" => Ok(String::new()),
        "none" => Err("cannot infer the type of `none` here".into()),
        n => Ok(n.to_string()),
    }
}

/// The result type of an evaluation from the checked probe: a probe that fails because the input
/// produces no value (`E0140`) is a unit evaluation (a command), anything else is its error.
pub fn ret_of_probe(
    r: Result<&gobo_core::hir::Hir, &[gobo_syntax::Diagnostic]>,
) -> Result<String, String> {
    match r {
        Ok(h) => probe_type(h),
        Err(d) if d.iter().any(|x| x.code == "E0140") => Ok(String::new()),
        Err(d) => Err(first_error(d)),
    }
}

impl Evaluator for ProgramEvaluator {
    fn eval(
        &mut self,
        _ctx: Ctx,
        input: &str,
        scope: &EvalScope,
        _tier: Tier,
        fuel: i64,
    ) -> Result<Value, String> {
        let probe = self.with_fn(scope, &probe_fn(scope, input));
        let checked = gobo_core::check_project(&probe, None, &[], true, None);
        let ret = match &checked {
            Ok((h, _)) => ret_of_probe(Ok(h)),
            Err(e) => ret_of_probe(Err(&e.diagnostics)),
        }?;
        let files = self.with_fn(scope, &eval_fn(scope, input, &ret));
        let src = files
            .iter()
            .map(|f| format!("{}\u{1}{}", f.module, f.text))
            .collect::<Vec<_>>()
            .join("\u{2}");
        let (prog, id) = match self.cache.get(&src) {
            Some(c) => c.clone(),
            None => {
                let (p, _) = gobo_core::compile_project(&files, None, &[], None)
                    .map_err(|e| first_error(&e.diagnostics))?;
                let id = p
                    .func_index("__eval")
                    .or_else(|| p.func_index("__eval::__eval"))
                    .ok_or("internal: no entry")?;
                let p = std::sync::Arc::new(p);
                if self.cache.len() > 64 {
                    self.cache.clear();
                }
                self.cache.insert(src, (p.clone(), id));
                (p, id)
            }
        };
        let mut vm = gobo_core::vm::Vm::new(
            prog,
            vec![],
            gobo_core::vm::Limits {
                fuel,
                ..gobo_core::vm::Limits::default()
            },
        )
        .map_err(|e| e.to_string())?;
        // output goes to the console of the editor (never to the terminal: stdout may be the protocol)
        vm.set_log_sink(Box::new(self.out.clone()));
        vm.set_log_level(gobo_core::log::LogLevel::Debug);
        let args: Vec<Value> = scope.vars.iter().map(|(_, _, v)| v.clone()).collect();
        vm.call_values_hostless(id, &args).map_err(|e| {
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
}
