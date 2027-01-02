//! The split-slot register VM.
//!
//! * Two parallel stacks: **prim** (`Vec<u64>`, plain bits) and **rc** (refcounted list
//!   pointers). A frame owns a range of each; rc slots are all zero outside live frames, so a
//!   call needs no zeroing and a return only sweeps the callee's rc range (empty for numeric
//!   functions such as `fib`).
//! * Arguments are built in place at the top of the caller's prim frame; the callee's frame
//!   starts there. Results land in the callee's registers `0..n`, i.e. where the caller put the
//!   arguments.
//! * Two interchangeable dispatchers (`Dispatch::Match`, `Dispatch::Threaded`) over the same
//!   op semantics, so the dispatch strategy can be measured in isolation.
//! * Fuel: one unit per call and per backward jump. Traps never panic: they unwind and return a
//!   [`ScriptError`] with a backtrace.
#![allow(unsafe_code)]

use crate::log::{LogLevel, LogRecord, LogSink, TerminalSink};

pub mod debug;
mod dispatch_match;
mod dispatch_threaded;
pub mod obj;
pub mod ops;
mod rc_ops;
pub mod task;
mod values;

use crate::bytecode::Program;
use crate::schema::Value;
use crate::verify::{VerifyError, verify};
use std::sync::Arc;

pub use obj::{ListObj, heap_bytes, live_lists, live_objects, reset_live_objects};
pub use values::NO_ENTITY;
pub use task::{PassStats, TaskHost, TaskInfo, TaskPool, TaskRef, Wait};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Trap {
    IntOverflow,
    DivByZero,
    OutOfFuel,
    StackOverflow,
    IndexOutOfBounds,
    FloatToIntRange,
    Unreachable,
    OutOfMemory,
    /// A host function reported failure.
    Host,
    /// A heap op met a null, a wrong kind or an out-of-range field (corrupt bytecode).
    BadObject,
    /// `unwrap()` of a `none`.
    NoneUnwrap,
    /// `unwrap()` of an `Err`.
    ErrUnwrap,
    /// `assert`, `assert_eq` or `fail` (the message is in [`ScriptError::message`]).
    Assert,
}

impl Trap {
    /// The trap of an `Unreachable` instruction with operand `code` (see `hir::Fail`).
    #[inline(always)]
    pub(crate) fn from_fail(code: usize) -> Trap {
        match code {
            1 => Trap::ErrUnwrap,
            _ => Trap::Unreachable,
        }
    }
}

impl std::fmt::Display for Trap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Trap::IntOverflow => "integer overflow",
            Trap::DivByZero => "division by zero",
            Trap::OutOfFuel => "out of fuel (the script ran too long)",
            Trap::StackOverflow => "stack overflow",
            Trap::IndexOutOfBounds => "list index out of bounds",
            Trap::FloatToIntRange => "float is not representable as `int`",
            Trap::Unreachable => "reached unreachable code",
            Trap::OutOfMemory => "out of memory (list or string too long)",
            Trap::Host => "host function failed",
            Trap::BadObject => "invalid object access (corrupt bytecode)",
            Trap::NoneUnwrap => "`unwrap` of a `none`",
            Trap::ErrUnwrap => "`unwrap` of an `Err`",
            Trap::Assert => "assertion failed",
        })
    }
}

/// A host function: `ctx` is the embedder's context pointer, `args` points at the first argument
/// slot; results are written back starting at `args[0]`.
///
/// # Safety
/// Only call with the context type the function was written for; `args` must have room for the
/// function's parameters and result (the verifier proves this for bytecode).
pub type HostFn = unsafe fn(ctx: *mut (), args: *mut u64) -> Result<(), Trap>;

/// A host function that works on whole [`Value`]s (strings, lists, structs, enums, `data`):
/// the VM decodes the arguments by the program's types and encodes the result. `Err(message)`
/// traps the script with that message. Slower than a [`HostFn`] (it allocates), so the fast
/// raw form stays the choice for numeric functions.
pub type ValuesHostFn = unsafe fn(ctx: *mut (), args: &[Value]) -> Result<Value, String>;

/// A host function `fn(id: int) -> [Row]` that fills a list of flat rows (a struct of prim
/// slots per element, or one slot for `[Entity]`): the VM allocates the list, the host pushes
/// the words. This is how a query fetches its rows with one call.
///
/// # Safety
/// `args` points at the call's prim argument slots.
pub type RowsOutFn =
    unsafe fn(ctx: *mut (), args: *const u64, out: &mut Vec<u64>) -> Result<(), Trap>;

/// A host function `fn(id: int, rows: [Row])` that reads a list of flat rows (a query writing
/// its changed cells back).
///
/// # Safety
/// `args` points at the call's prim argument slots.
pub type RowsInFn = unsafe fn(ctx: *mut (), args: *const u64, rows: &[u64]) -> Result<(), Trap>;

#[derive(Clone, Copy)]
pub(crate) enum RowsKind {
    Out(RowsOutFn),
    In(RowsInFn),
}

/// How a host function is bound.
#[derive(Clone, Copy)]
pub enum HostEntry {
    Raw(HostFn),
    Values(ValuesHostFn),
    /// Fills a list of rows (see [`RowsOutFn`]).
    RowsOut(RowsOutFn),
    /// Reads a list of rows (see [`RowsInFn`]).
    RowsIn(RowsInFn),
    /// A function the host does not implement (a presentation function on a server): it does nothing and gives the zero value of its result type
    /// (`0`, `0.0`, `false`, `""`, `[]`, `none`, the first variant of an enum, a struct of zeros).
    Zero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dispatch {
    /// `loop { match op { .. } }`
    Match,
    /// Function-pointer table with tail calls (sibling-call optimized; release builds only).
    Threaded,
    /// The `match` dispatcher with the debugger's hooks (a debugger is attached: see
    /// [`Vm::attach_debugger`]); never chosen with `set_dispatch`.
    Debug,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Fuel for one entry (`call`, or one instance of a batch).
    pub fuel: i64,
    pub max_depth: usize,
    /// Maximum size in slots of the prim and rc stacks (they start small and grow on demand).
    pub prim_slots: usize,
    pub rc_slots: usize,
    /// The heap one call may build up (approximate bytes of strings, lists, objects and maps);
    /// past it the call traps with `OutOfMemory`. Bytes a call leaves behind (only hand-written
    /// bytecode can build a reference cycle) are subtracted from the VM's later calls.
    pub heap_bytes: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            fuel: 1_000_000_000,
            max_depth: 4096,
            prim_slots: 1 << 20,
            rc_slots: 1 << 14,
            heap_bytes: 256 << 20,
        }
    }
}

#[repr(C)]
pub(crate) struct FuncRt {
    pub code: *const u32,
    pub consts: *const u64,
    pub prim_regs: u32,
    pub rc_locals: u32,
    pub rc_regs: u32,
    /// The program's string constants as retained pointers (owned by the `Vm`).
    pub strs: *const usize,
    /// The closure type of a closure body (`u32::MAX` for an ordinary function).
    pub sig: u32,
    /// Slots of a leading behaviour `var self` (0: none), see `Function::self_stride`.
    pub self_stride: u32,
    /// The debugger's flags of each instruction (null unless a debugger is attached).
    pub flags: *const u8,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct Frame {
    pub ret_pc: *const u32,
    pub func: *const FuncRt,
    pub pbase: u32,
    pub rbase: u32,
}

pub struct Vm {
    pub(crate) prog: Arc<Program>,
    pub(crate) rt: Vec<FuncRt>,
    str_pool: Vec<usize>,
    pub(crate) host: Vec<HostFn>,
    /// The value-mode host functions, by host index (`None` for a raw one).
    pub(crate) host_values: Vec<Option<ValuesHostFn>>,
    /// The row-mode host functions, by host index (they also have a `host_values` marker so the
    /// call takes the slow path, where this table is read).
    pub(crate) host_rows: Vec<Option<RowsKind>>,
    /// The functions bound with [`HostEntry::Zero`].
    pub(crate) host_zero: Vec<bool>,
    /// The message of the last failed host function (read when the trap is reported).
    pub(crate) host_error: Option<String>,
    /// Bytes calls of this VM left alive (leaked reference cycles): charged against the budget.
    leaked_bytes: usize,
    // The stacks grow on demand (doubling, up to the limits). `p_ptr`/`r_ptr` always point at the
    // current buffers; code that caches them must refresh after a call (see `grow`).
    p: Vec<u64>,
    r: Vec<usize>,
    pub(crate) p_ptr: *mut u64,
    pub(crate) r_ptr: *mut usize,
    /// Current length of `p` / `r` in slots.
    pub(crate) p_cap: usize,
    pub(crate) r_cap: usize,
    p_max: usize,
    r_max: usize,
    pub(crate) frames: Vec<Frame>,
    pub(crate) max_depth: usize,
    limits: Limits,
    pub(crate) fuel: i64,
    pub(crate) fail_pc: *const u32,
    pub(crate) fail_f: *const FuncRt,
    // machine state of the threaded dispatcher
    pub(crate) cur: *const FuncRt,
    pub(crate) pbase: usize,
    pub(crate) rb: usize,
    dispatch: Dispatch,
    // coroutines: what `Suspend` leaves behind for the task pool
    pub(crate) suspended: bool,
    pub(crate) susp_kind: u8,
    pub(crate) susp_val: u64,
    pub(crate) susp_dst: usize,
    pub(crate) resume_pc: *const u32,
    /// Closure objects `Spawn` moved here (owned), waiting for the join that starts them.
    pub(crate) spawned: Vec<usize>,
    pub(crate) tasks: task::TaskPool,
    /// The task whose code is running (`None` in a plain call or a hook).
    pub(crate) cur_task: Option<TaskRef>,
    /// The debugger, if one is attached (see [`debug`]).
    pub(crate) dbg: Option<Box<debug::DebugState>>,
    /// Where `print` and `log::*` go, and what the gate lets through (see [`crate::log`]).
    pub(crate) log: LogState,
    /// The generator behind `rand::*` (see [`crate::stdlib`]).
    pub(crate) rng: crate::stdlib::Rng,
}

/// The logging side of a VM.
pub(crate) struct LogState {
    /// `LogGate` skips a level below this one (`LogLevel as u8`).
    pub(crate) min: u8,
    sink: Box<dyn LogSink>,
    /// Where a script offset is (file, line, column): the program's sources.
    map: Option<Arc<gobo_syntax::SourceMap>>,
}

impl LogState {
    fn new() -> LogState {
        LogState {
            min: LogLevel::Info as u8,
            sink: Box::new(TerminalSink),
            map: None,
        }
    }
}

// SAFETY: the raw pointers point into memory the Vm owns (or into the Arc<Program> it holds);
// the rc objects on the rc stack are only reachable through the Vm, so moving a Vm between
// threads is sound. No `&self` method touches them, so sharing `&Vm` is sound too.
unsafe impl Send for Vm {}
unsafe impl Sync for Vm {}

#[derive(Debug)]
pub enum VmError {
    Verify(VerifyError),
    HostCount { expected: usize, got: usize },
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmError::Verify(e) => e.fmt(f),
            VmError::HostCount { expected, got } => {
                write!(
                    f,
                    "the program imports {expected} host functions but {got} were bound"
                )
            }
        }
    }
}
impl std::error::Error for VmError {}

#[derive(Clone, Debug)]
pub struct TrapFrame {
    pub func: String,
    pub pc: usize,
    /// Byte offset in the source of the instruction.
    pub offset: u32,
}

#[derive(Clone, Debug)]
pub enum ErrorKind {
    Trap(Trap),
    /// The call itself was malformed (wrong function, wrong argument count).
    BadCall(String),
}

#[derive(Clone, Debug)]
pub struct ScriptError {
    pub kind: ErrorKind,
    /// Innermost frame first.
    pub frames: Vec<TrapFrame>,
    /// The message a failed host function gave (`Trap::Host`).
    pub message: Option<String>,
}

impl ScriptError {
    pub fn trap(&self) -> Option<Trap> {
        match self.kind {
            ErrorKind::Trap(t) => Some(t),
            ErrorKind::BadCall(_) => None,
        }
    }
    pub fn render(&self, file: &str, src: &str) -> String {
        self.render_map(&gobo_syntax::SourceMap::single(file, src))
    }

    /// As [`ScriptError::render`], naming the file each frame is in.
    pub fn render_map(&self, map: &gobo_syntax::SourceMap) -> String {
        use std::fmt::Write;
        let mut s = String::new();
        match &self.kind {
            ErrorKind::Trap(t) => {
                match &self.message {
                    Some(m) => {
                        let _ = writeln!(s, "trap: {t}: {m}");
                    }
                    None => {
                        let _ = writeln!(s, "trap: {t}");
                    }
                };
            }
            ErrorKind::BadCall(m) => {
                let _ = writeln!(s, "bad call: {m}");
            }
        }
        for fr in &self.frames {
            let (file, l, c) = map.line_col(fr.offset);
            let _ = writeln!(s, "  at {} ({file}:{l}:{c})", fr.func);
        }
        s
    }
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ErrorKind::Trap(t) => {
                write!(f, "trap: {t}")?;
                if let Some(m) = &self.message {
                    write!(f, ": {m}")?;
                }
            }
            ErrorKind::BadCall(m) => write!(f, "bad call: {m}")?,
        }
        if let Some(fr) = self.frames.first() {
            write!(f, " in `{}`", fr.func)?;
        }
        Ok(())
    }
}
impl std::error::Error for ScriptError {}

impl Vm {
    pub fn new(prog: Arc<Program>, host: Vec<HostFn>, limits: Limits) -> Result<Vm, VmError> {
        Vm::with_host(prog, host.into_iter().map(HostEntry::Raw).collect(), limits)
    }

    /// As [`Vm::new`], binding raw and value-mode host functions.
    pub fn with_host(
        prog: Arc<Program>,
        entries: Vec<HostEntry>,
        limits: Limits,
    ) -> Result<Vm, VmError> {
        verify(&prog).map_err(VmError::Verify)?;
        unsafe fn rows_marker(_: *mut (), _: &[Value]) -> Result<Value, String> {
            Err("a row-mode host function was called as a value-mode one".into())
        }
        let host_values: Vec<Option<ValuesHostFn>> = entries
            .iter()
            .map(|e| match e {
                HostEntry::Values(f) => Some(*f),
                HostEntry::RowsOut(_) | HostEntry::RowsIn(_) | HostEntry::Zero => {
                    Some(rows_marker as ValuesHostFn)
                }
                HostEntry::Raw(_) => None,
            })
            .collect();
        let host_rows: Vec<Option<RowsKind>> = entries
            .iter()
            .map(|e| match e {
                HostEntry::RowsOut(f) => Some(RowsKind::Out(*f)),
                HostEntry::RowsIn(f) => Some(RowsKind::In(*f)),
                _ => None,
            })
            .collect();
        let host_zero: Vec<bool> = entries.iter().map(|e| matches!(e, HostEntry::Zero)).collect();
        fn unbound(_: *mut (), _: *mut u64) -> Result<(), Trap> {
            Err(Trap::Host)
        }
        let host: Vec<HostFn> = entries
            .iter()
            .map(|e| match e {
                HostEntry::Raw(f) => *f,
                _ => unbound as HostFn,
            })
            .collect();
        if host.len() != prog.host.len() {
            return Err(VmError::HostCount {
                expected: prog.host.len(),
                got: host.len(),
            });
        }
        let str_pool: Vec<usize> = prog
            .strings
            .iter()
            .map(|s| obj::new_str(s.as_str()) as usize)
            .collect();
        let rt = prog
            .funcs
            .iter()
            .map(|f| FuncRt {
                strs: str_pool.as_ptr(),
                code: f.code.as_ptr(),
                consts: f.consts.as_ptr(),
                prim_regs: f.prim_regs as u32,
                rc_locals: f.rc_locals as u32,
                rc_regs: f.rc_regs as u32,
                sig: f.closure_sig.unwrap_or(u32::MAX),
                self_stride: f.self_stride as u32,
                flags: std::ptr::null(),
            })
            .collect();
        // start small: an idle VM costs a few KiB; the stacks double when a call needs more
        let mut p = vec![0u64; 512.min(limits.prim_slots)];
        let mut r = vec![0usize; 64.min(limits.rc_slots)];
        let (p_ptr, r_ptr) = (p.as_mut_ptr(), r.as_mut_ptr());
        Ok(Vm {
            prog,
            rt,
            str_pool,
            host,
            host_values,
            host_rows,
            host_zero,
            host_error: None,
            leaked_bytes: 0,
            p_cap: p.len(),
            r_cap: r.len(),
            p,
            r,
            p_ptr,
            r_ptr,
            p_max: limits.prim_slots,
            r_max: limits.rc_slots,
            frames: Vec::with_capacity(64),
            max_depth: limits.max_depth,
            limits,
            fuel: 0,
            fail_pc: std::ptr::null(),
            fail_f: std::ptr::null(),
            cur: std::ptr::null(),
            pbase: 0,
            rb: 0,
            dispatch: Dispatch::Match,
            suspended: false,
            susp_kind: 0,
            susp_val: 0,
            susp_dst: 0,
            resume_pc: std::ptr::null(),
            spawned: Vec::new(),
            tasks: task::TaskPool::default(),
            cur_task: None,
            dbg: None,
            log: LogState::new(),
            rng: crate::stdlib::Rng::new(crate::stdlib::DEFAULT_SEED),
        })
    }

    /// Restart this VM's `rand::*` generator from `seed` (what `rand::seed(n)` does from a script).
    pub fn seed_rng(&mut self, seed: u64) {
        self.rng = crate::stdlib::Rng::new(seed);
    }

    /// Send what `print` and `log::*` produce to `sink` (the default is [`TerminalSink`]).
    pub fn set_log_sink(&mut self, sink: Box<dyn LogSink>) {
        self.log.sink = sink;
    }

    /// Let records at `level` and above through (default `Info`). `LogLevel::Off` silences
    /// `log::*`; `print` is never filtered. A call below the level does not even build its message.
    pub fn set_log_level(&mut self, level: LogLevel) {
        self.log.min = level as u8;
    }

    /// The level `log::*` calls must reach.
    pub fn log_level(&self) -> LogLevel {
        LogLevel::from_u8(self.log.min)
    }

    /// Tell the VM which script it runs: records then carry `file`, a line and a column. Without
    /// it a record has the function name only.
    pub fn set_source(&mut self, file: &str, text: &str) {
        self.log.map = Some(Arc::new(gobo_syntax::SourceMap::single(file, text)));
    }

    /// As [`Vm::set_source`] for a program of several files (a project): a record names the file
    /// its offset is in.
    pub fn set_source_map(&mut self, map: Arc<gobo_syntax::SourceMap>) {
        self.log.map = Some(map);
    }

    /// Build the record of a `Log` op and hand it to the sink (never inlined: the hot loop only
    /// pays for the call when something is logged).
    ///
    /// # Safety
    /// `f` points into `self.rt` and `pc` into that function's code; `msg` is a string object.
    #[cold]
    #[inline(never)]
    pub(crate) unsafe fn emit_log(
        &mut self,
        kind: u8,
        msg: usize,
        f: *const FuncRt,
        pc: *const u32,
    ) {
        let (func, off) = unsafe {
            let fi = f.offset_from(self.rt.as_ptr()) as usize;
            let k = pc.offset_from((*f).code).max(0) as usize;
            let func = &self.prog.funcs[fi];
            (func.name.clone(), func.spans.get(k).copied().unwrap_or(0))
        };
        let (file, line, column): (Arc<str>, u32, u32) = match &self.log.map {
            Some(m) => {
                let (f, l, c) = m.line_col(off);
                (Arc::from(f), l as u32, c as u32)
            }
            None => (Arc::from(""), 0, 0),
        };
        let print = kind == crate::log::KIND_PRINT;
        let rec = LogRecord {
            level: if print {
                LogLevel::Info
            } else {
                LogLevel::from_u8(kind)
            },
            print,
            message: unsafe { obj::str_text(msg) }.unwrap_or_default(),
            file,
            line,
            column,
            function: func,
            task: self.cur_task.map(|t| t.slot),
        };
        self.log.sink.record(&rec);
    }

    /// Bytes that finished calls left alive in this VM (a leaked reference cycle); the heap budget
    /// of every later call is reduced by this much.
    pub fn leaked_bytes(&self) -> usize {
        self.leaked_bytes
    }

    /// Run `f` as one entry from the host: set the heap ceiling (the budget less what this VM
    /// has already leaked), and afterwards charge the bytes the entry left behind as leaked.
    pub(crate) fn guarded<R>(&mut self, f: impl FnOnce(&mut Vm) -> R) -> R {
        let pre = obj::heap_bytes();
        let budget = self.limits.heap_bytes.saturating_sub(self.leaked_bytes);
        obj::set_heap_limit(pre.saturating_add(budget));
        let r = f(self);
        obj::set_heap_limit(usize::MAX);
        let post = obj::heap_bytes();
        if post > pre {
            self.leaked_bytes += post - pre;
        }
        r
    }

    pub fn program(&self) -> &Arc<Program> {
        &self.prog
    }
    /// Select the dispatcher. `Threaded` relies on tail-call optimization, which unoptimized
    /// builds do not do (the native stack would grow with every op): in a build with
    /// `debug_assertions` it silently falls back to `Match`.
    pub fn set_dispatch(&mut self, d: Dispatch) {
        // `Threaded` needs tail calls (not in debug builds); `Debug` is only a debugger's choice
        let d = if (cfg!(debug_assertions) && d == Dispatch::Threaded) || d == Dispatch::Debug {
            Dispatch::Match
        } else {
            d
        };
        // with a debugger attached the choice is remembered for the detach
        match self.dbg.as_mut() {
            Some(s) => s.saved = d,
            None => self.dispatch = d,
        }
    }
    pub fn dispatch(&self) -> Dispatch {
        self.dbg.as_ref().map_or(self.dispatch, |d| d.saved)
    }
    pub fn set_fuel(&mut self, fuel: i64) {
        self.limits.fuel = fuel;
    }
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Check that `func` can be entered with `nargs` prim slots and returns `nret` slots.
    pub fn check_entry(&self, func: u32, nargs: usize, nret: usize) -> Result<(), ScriptError> {
        let bad = |m: String| ScriptError {
            kind: ErrorKind::BadCall(m),
            frames: vec![],
            message: None,
        };
        let Some(f) = self.prog.funcs.get(func as usize) else {
            return Err(bad(format!("no function #{func}")));
        };
        if f.rc_params != 0 || f.ret_rc {
            return Err(bad(format!(
                "`{}` takes or returns a heap value; call it from a script",
                f.name
            )));
        }
        if f.may_yield {
            return Err(bad(format!(
                "`{}` is a coroutine: start it as a task (`spawn_task`)",
                f.name
            )));
        }
        if nargs != f.param_slots as usize {
            return Err(bad(format!(
                "`{}` takes {} argument slots, got {nargs}",
                f.name, f.param_slots
            )));
        }
        if nret != f.ret_slots as usize {
            return Err(bad(format!(
                "`{}` returns {} slots, expected {nret}",
                f.name, f.ret_slots
            )));
        }
        Ok(())
    }

    /// Call `func` with `args` (prim slots) and read its result into `ret`.
    ///
    /// # Safety
    /// `ctx` must point to the context type the bound host functions expect (or be null if the
    /// program calls no host function), and stay valid for the call.
    pub unsafe fn call(
        &mut self,
        ctx: *mut (),
        func: u32,
        args: &[u64],
        ret: &mut [u64],
    ) -> Result<(), ScriptError> {
        self.check_entry(func, args.len(), ret.len())?;
        self.reserve_entry(func)?;
        self.guarded(|vm| unsafe {
            std::ptr::copy_nonoverlapping(args.as_ptr(), vm.p_ptr, args.len());
            vm.enter(ctx, func)?;
            std::ptr::copy_nonoverlapping(vm.p_ptr, ret.as_mut_ptr(), ret.len());
            Ok(())
        })
    }

    /// Run `func` once per `stride`-slot instance in `data`, in one VM entry. The instance is the
    /// function's first parameter (`var self`): it is copied in, run, and copied back. `extra`
    /// arguments (a `dt`, say) follow the instance. Fuel is per instance.
    ///
    /// # Safety
    /// As [`Vm::call`].
    pub unsafe fn call_batch(
        &mut self,
        ctx: *mut (),
        func: u32,
        data: &mut [u64],
        stride: usize,
        extra: &[u64],
    ) -> Result<(), ScriptError> {
        self.check_entry(func, stride + extra.len(), 0)?;
        assert!(
            stride > 0 && data.len().is_multiple_of(stride),
            "data must be a whole number of instances"
        );
        self.guarded(|vm| unsafe {
            let p = vm.p_ptr;
            std::ptr::copy_nonoverlapping(extra.as_ptr(), p.add(stride), extra.len());
            for inst in data.chunks_exact_mut(stride) {
                std::ptr::copy_nonoverlapping(inst.as_ptr(), p, stride);
                vm.enter(ctx, func)?;
                std::ptr::copy_nonoverlapping(p, inst.as_mut_ptr(), stride);
            }
            Ok(())
        })
    }

    /// As [`Vm::call_batch`], but a trap in one instance does not stop the others: the
    /// instance is **not** copied back (it keeps the state it had before the hook, so a failed
    /// hook leaves no half-written state) and `on_trap(index, error)` is told. `skip[i]` (when
    /// `skip` is not empty) leaves instance `i` alone. `before(i)` is told which instance is about to run
    /// (a host function that needs to know who called it). Returns how many instances ran.
    ///
    /// # Safety
    /// As [`Vm::call`].
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn call_batch_isolated(
        &mut self,
        ctx: *mut (),
        func: u32,
        data: &mut [u64],
        stride: usize,
        extra: &[u64],
        skip: &[bool],
        before: &mut dyn FnMut(usize),
        on_trap: &mut dyn FnMut(usize, ScriptError),
    ) -> Result<usize, ScriptError> {
        self.check_entry(func, stride + extra.len(), 0)?;
        assert!(
            stride > 0 && data.len().is_multiple_of(stride),
            "data must be a whole number of instances"
        );
        self.reserve_entry(func)?;
        let mut ran = 0;
        self.guarded(|vm| unsafe {
            for (i, inst) in data.chunks_exact_mut(stride).enumerate() {
                if skip.get(i).copied().unwrap_or(false) {
                    continue;
                }
                before(i);
                // the stacks may have moved (a deeper call grew them)
                let p = vm.p_ptr;
                std::ptr::copy_nonoverlapping(extra.as_ptr(), p.add(stride), extra.len());
                std::ptr::copy_nonoverlapping(inst.as_ptr(), p, stride);
                match vm.enter(ctx, func) {
                    Ok(()) => {
                        std::ptr::copy_nonoverlapping(vm.p_ptr, inst.as_mut_ptr(), stride);
                        ran += 1;
                    }
                    Err(e) => on_trap(i, e),
                }
            }
            Ok(ran)
        })
    }

    /// Grow the stacks (if needed) so that `func`'s own frame fits.
    pub(crate) fn reserve_entry(&mut self, func: u32) -> Result<(), ScriptError> {
        let f = &self.rt[func as usize];
        let (need_p, need_r) = (f.prim_regs as usize, f.rc_regs as usize);
        if self.grow(need_p, need_r) {
            Ok(())
        } else {
            Err(ScriptError {
                kind: ErrorKind::Trap(Trap::StackOverflow),
                frames: vec![],
                message: None,
            })
        }
    }

    /// Make room for `need_p` prim slots and `need_r` rc slots. Returns `false` past the limits.
    /// May move the stacks: every cached `p`/`r` pointer is stale afterwards.
    #[cold]
    pub(crate) fn grow(&mut self, need_p: usize, need_r: usize) -> bool {
        if need_p > self.p_cap {
            if need_p > self.p_max {
                return false;
            }
            let new = (self.p_cap * 2).max(need_p).min(self.p_max);
            self.p.resize(new, 0);
            self.p_ptr = self.p.as_mut_ptr();
            self.p_cap = new;
        }
        if need_r > self.r_cap {
            if need_r > self.r_max {
                return false;
            }
            let new = (self.r_cap * 2).max(need_r).min(self.r_max);
            self.r.resize(new, 0);
            self.r_ptr = self.r.as_mut_ptr();
            self.r_cap = new;
        }
        true
    }

    /// Enter `func` with its arguments already in the prim stack.
    #[inline]
    pub(crate) unsafe fn enter(&mut self, ctx: *mut (), func: u32) -> Result<(), ScriptError> {
        unsafe {
            let f = self.rt.as_ptr().add(func as usize);
            self.frames.set_len(0);
            self.fuel = self.limits.fuel;
            self.cur = f;
            self.pbase = 0;
            self.rb = 0;
            let r = match self.dispatch {
                Dispatch::Match => dispatch_match::run(self, ctx, func as usize),
                Dispatch::Threaded => dispatch_threaded::run(self, ctx, func as usize),
                Dispatch::Debug => dispatch_match::run_debug(self, ctx, func as usize),
            };
            match r {
                Ok(()) => Ok(()),
                Err(t) => {
                    let (f, pc) = (self.fail_f, self.fail_pc);
                    Err(self.error(t, f, pc))
                }
            }
        }
    }

    #[cold]
    unsafe fn error(&mut self, trap: Trap, f: *const FuncRt, pc: *const u32) -> ScriptError {
        unsafe {
            let base = self.rt.as_ptr();
            let describe = |f: *const FuncRt, pc: *const u32| -> TrapFrame {
                let idx = f.offset_from(base) as usize;
                let func = &self.prog.funcs[idx];
                let at = pc.offset_from(func.code.as_ptr()).max(0) as usize;
                TrapFrame {
                    func: func.name.clone(),
                    pc: at,
                    offset: func.spans.get(at).copied().unwrap_or(0),
                }
            };
            let mut frames = vec![describe(f, pc)];
            for fr in self.frames.iter().rev() {
                // the saved pc is the instruction after the call
                frames.push(describe(fr.func, fr.ret_pc.sub(1)));
            }
            // unwind: release every list still referenced from a frame
            obj::sweep(self.r_ptr, self.r_cap);
            self.frames.set_len(0);
            ScriptError {
                kind: ErrorKind::Trap(trap),
                frames,
                message: if matches!(trap, Trap::Host | Trap::Assert) {
                    self.host_error.take()
                } else {
                    None
                },
            }
        }
    }

    /// Bytes the VM holds resident-or-reserved besides the stacks' lazily committed pages.
    pub fn fixed_bytes(&self) -> usize {
        self.rt.len() * std::mem::size_of::<FuncRt>()
            + self.frames.capacity() * std::mem::size_of::<Frame>()
    }
    /// Bytes currently allocated for the two stacks.
    pub fn stack_bytes(&self) -> usize {
        self.p_cap * 8 + self.r_cap * 8
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        // tasks hold references on their saved stacks; closures waiting for a join too
        let live: Vec<TaskRef> = self.tasks.task_slots().collect();
        for r in live {
            self.cancel(r);
        }
        unsafe {
            for w in std::mem::take(&mut self.spawned) {
                obj::release(w);
            }
            obj::sweep(self.r_ptr, self.r_cap);
            for &s in &self.str_pool {
                obj::release(s);
            }
        }
    }
}
