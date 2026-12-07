//! The debugger's side of the VM (L4b).
//!
//! **Cost when nothing is attached: none.** The hooks live in a *separate* instantiation of the
//! `match` dispatcher (`Dispatch::Debug`, `run_at::<true>`); `attach_debugger` switches the VM to
//! it and `detach_debugger` switches back, so the threaded and match dispatchers that run a game
//! are the code they were before this module existed.
//!
//! What the debug dispatcher checks, per instruction, is one byte: the **flags** of the
//! instruction (a breakpoint on it, it starts a source line) against a mask, plus an interrupt
//! (a pause request, or a task that must stop when it resumes). Only when that fires does it
//! call the [`DebugHook`], with the machine's registers saved in the `Vm`, so the hook can read
//! the stack, the locals and the tasks while the game thread waits inside the call. The hook
//! answers with a [`Resume`] (continue or one of the three steps); stepping is *per task*, so a
//! step over a `wait` ends at the next line when **that** task resumes.
#![allow(unsafe_code)]
use super::task::TaskRef;
use super::{Trap, Vm};
use crate::bytecode::{LocalVar, Program};
use crate::schema::Value;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// The instruction has a breakpoint.
pub const BP: u8 = 1;
/// The instruction is the first of a source line (a place a step can stop).
pub const LINE: u8 = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum StopReason {
    /// A breakpoint flag: the hook decides (a condition, a log message, a hit count) whether it
    /// is a stop.
    Breakpoint,
    /// A step ended.
    Step,
    /// A pause request.
    Pause,
    /// A trap is about to unwind (the machine is at the faulting instruction). The text is the
    /// message a failed host function or an `assert` gave.
    Trap(Trap, Option<String>),
}

/// What the hook asks for when it returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    Continue,
    StepIn,
    StepOver,
    StepOut,
}

/// The debugger's callback. It runs on the VM's thread: while it runs the game is frozen, and
/// it may block (waiting for the editor) for as long as it likes. It reads the stopped machine
/// through `vm` (see [`Vm::debug_frames`]) and may change the debugger's settings; it must not
/// run code on that `vm`.
pub trait DebugHook: Send {
    fn stopped(&mut self, vm: &mut Vm, why: StopReason) -> Resume;
}

/// One frame of a stopped machine, innermost first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbgFrame {
    pub func: u32,
    /// The instruction the frame is at: the one about to run (innermost frame of a running
    /// machine), the suspending one (a task), or the call in progress (outer frames).
    pub pc: u32,
    pub pbase: u32,
    pub rbase: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StepKind {
    In,
    Over,
    Out,
}

struct Step {
    kind: StepKind,
    /// The task the step belongs to (`None`: the code a hook runs).
    task: Option<TaskRef>,
    depth: usize,
}

pub(crate) struct DebugState {
    pub(crate) hook: Option<Box<dyn DebugHook>>,
    /// Per function, per instruction: [`BP`] and [`LINE`].
    pub(crate) flags: Vec<Box<[u8]>>,
    /// Byte offset of every line start of the source (the concatenation of the project's files).
    line_starts: Vec<u32>,
    /// The files: line numbers the debugger reports count from each file's first line.
    map: gobo_syntax::SourceMap,
    /// The (global, 1-based) line each file starts at.
    first_line: Vec<u32>,
    step: Option<Step>,
    pub(crate) pause: Arc<AtomicBool>,
    /// Tasks that must stop at their first instruction when they next run.
    break_tasks: Vec<TaskRef>,
    pub(crate) interrupt: bool,
    pub(crate) break_on_trap: bool,
    /// Skip the check for the instruction the machine stopped at (it runs next).
    pub(crate) skip_once: bool,
    pub(crate) ctx: *mut (),
    /// The dispatcher to go back to on detach.
    pub(crate) saved: super::Dispatch,
}

// SAFETY: the context pointer is only used on the VM's thread while a hook is running
unsafe impl Send for DebugState {}

fn line_starts(src: &str) -> Vec<u32> {
    let mut v = vec![0u32];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            v.push(i as u32 + 1);
        }
    }
    v
}

/// 1-based line of a byte offset.
fn line_at(starts: &[u32], offset: u32) -> u32 {
    starts.partition_point(|s| *s <= offset) as u32
}

impl Vm {
    /// Is a debugger attached?
    pub fn debugger_attached(&self) -> bool {
        self.dbg.is_some()
    }

    /// Attach a debugger: the VM runs the debug dispatcher until [`Vm::detach_debugger`].
    /// `source` is the text the program was compiled from (it gives the lines).
    pub fn attach_debugger(&mut self, hook: Box<dyn DebugHook>, source: &str) {
        self.attach_debugger_map(hook, &gobo_syntax::SourceMap::single("", source));
    }

    /// As [`Vm::attach_debugger`] for a program of several files: breakpoints are set per file
    /// ([`Vm::set_breakpoints_in`]) and [`Vm::file_of`] says which file an offset is in.
    pub fn attach_debugger_map(&mut self, hook: Box<dyn DebugHook>, map: &gobo_syntax::SourceMap) {
        let starts = line_starts(map.text());
        let first_line: Vec<u32> = map
            .files()
            .iter()
            .map(|f| line_at(&starts, f.start))
            .collect();
        let prog = self.prog.clone();
        let mut flags: Vec<Box<[u8]>> = Vec::with_capacity(prog.funcs.len());
        for (i, f) in prog.funcs.iter().enumerate() {
            let mut fl = vec![0u8; f.code.len()];
            if prog.is_user_fn(i) {
                let mut prev = 0u32;
                for (k, off) in f.spans.iter().enumerate().take(fl.len()) {
                    let l = line_at(&starts, *off);
                    if k == 0 || l != prev {
                        fl[k] |= LINE;
                    }
                    prev = l;
                }
            }
            flags.push(fl.into_boxed_slice());
        }
        let saved = self.dbg.as_ref().map_or(self.dispatch, |d| d.saved);
        self.dbg = Some(Box::new(DebugState {
            hook: Some(hook),
            flags,
            line_starts: starts,
            map: map.clone(),
            first_line,
            step: None,
            pause: Arc::new(AtomicBool::new(false)),
            break_tasks: Vec::new(),
            interrupt: false,
            break_on_trap: false,
            skip_once: false,
            ctx: std::ptr::null_mut(),
            saved,
        }));
        self.sync_flag_pointers();
        self.dispatch = super::Dispatch::Debug;
    }

    /// Detach: the VM goes back to the dispatcher it had.
    pub fn detach_debugger(&mut self) {
        if let Some(d) = self.dbg.take() {
            self.dispatch = d.saved;
        }
        for f in self.rt.iter_mut() {
            f.flags = std::ptr::null();
        }
    }

    fn sync_flag_pointers(&mut self) {
        let Some(d) = self.dbg.as_ref() else { return };
        for (f, fl) in self.rt.iter_mut().zip(d.flags.iter()) {
            f.flags = fl.as_ptr();
        }
    }

    /// The flag that makes the machine stop at the next instruction, from any thread (the
    /// adapter's `pause` request sets it).
    pub fn pause_handle(&self) -> Option<Arc<AtomicBool>> {
        self.dbg.as_ref().map(|d| d.pause.clone())
    }

    /// Stop on traps (DAP *exception breakpoints*).
    pub fn set_break_on_trap(&mut self, on: bool) {
        if let Some(d) = self.dbg.as_mut() {
            d.break_on_trap = on;
        }
    }

    /// Set the breakpoints of the first (or only) file: see [`Vm::set_breakpoints_in`].
    pub fn set_breakpoints(&mut self, lines: &[u32]) -> Vec<Option<u32>> {
        self.set_breakpoints_in(0, lines)
    }

    /// Set the breakpoints of file `file` (its index in the source map): `lines` are 1-based
    /// lines of that file. A line without code moves to the next line that has some (at most ten
    /// lines on); the result is the line each one landed on (`None`: no code there). Replaces the
    /// earlier set of that file; the other files keep theirs.
    pub fn set_breakpoints_in(&mut self, file: usize, lines: &[u32]) -> Vec<Option<u32>> {
        let prog = self.prog.clone();
        let Some(d) = self.dbg.as_mut() else {
            return vec![None; lines.len()];
        };
        let (Some(f0), Some(sf)) = (d.first_line.get(file).copied(), d.map.files().get(file))
        else {
            return vec![None; lines.len()];
        };
        let (lo, hi) = (sf.start, sf.start + sf.len + 1);
        let in_file = |off: u32| off >= lo && off < hi;
        for (i, f) in prog.funcs.iter().enumerate() {
            for (k, b) in d.flags[i].iter_mut().enumerate() {
                if in_file(f.spans[k]) {
                    *b &= !BP;
                }
            }
        }
        let mut code_lines: Vec<u32> = Vec::new();
        for (i, f) in prog.funcs.iter().enumerate() {
            for (k, fl) in d.flags[i].iter().enumerate() {
                if fl & LINE != 0 && in_file(f.spans[k]) {
                    code_lines.push(line_at(&d.line_starts, f.spans[k]));
                }
            }
        }
        code_lines.sort_unstable();
        code_lines.dedup();
        let mut landed = Vec::new();
        for &want_local in lines {
            let want = f0 + want_local.max(1) - 1;
            let at = code_lines
                .iter()
                .copied()
                .find(|l| *l >= want)
                .filter(|l| l - want <= 10);
            if let Some(l) = at {
                for (i, f) in prog.funcs.iter().enumerate() {
                    for k in 0..d.flags[i].len() {
                        if d.flags[i][k] & LINE != 0
                            && in_file(f.spans[k])
                            && line_at(&d.line_starts, f.spans[k]) == l
                        {
                            d.flags[i][k] |= BP;
                        }
                    }
                }
            }
            landed.push(at.map(|l| l - f0 + 1));
        }
        self.sync_flag_pointers();
        landed
    }

    /// The 1-based line of a byte offset in its file (of the source the debugger was attached with).
    pub fn line_of(&self, offset: u32) -> u32 {
        self.dbg.as_ref().map_or(0, |d| {
            let f = d.map.locate(offset).0;
            let first = d.first_line.get(f).copied().unwrap_or(1);
            line_at(&d.line_starts, offset).saturating_sub(first) + 1
        })
    }

    /// The index (in the source map) of the file a byte offset is in.
    pub fn file_of(&self, offset: u32) -> usize {
        self.dbg.as_ref().map_or(0, |d| d.map.locate(offset).0)
    }

    /// Make the task stop at its first instruction when it next runs (DAP `pause` of a waiting
    /// thread).
    pub fn break_task_on_resume(&mut self, t: TaskRef) {
        if let Some(d) = self.dbg.as_mut()
            && !d.break_tasks.contains(&t)
        {
            d.break_tasks.push(t);
        }
    }

    /// The task whose code is running (`None` in a hook or a plain call).
    pub fn current_task(&self) -> Option<TaskRef> {
        self.cur_task
    }

    /// The context pointer of the run the machine is stopped in (host functions take it).
    pub fn debug_ctx(&self) -> *mut () {
        self.dbg.as_ref().map_or(std::ptr::null_mut(), |d| d.ctx)
    }

    /// The frames of the stopped machine, innermost first.
    pub fn debug_frames(&self) -> Vec<DbgFrame> {
        let base = self.rt.as_ptr();
        let mut out = Vec::new();
        // SAFETY: `cur`, the saved pcs and the frames point into this Vm's function table
        unsafe {
            if self.cur.is_null() {
                return out;
            }
            let cur = &*self.cur;
            out.push(DbgFrame {
                func: self.cur.offset_from(base) as u32,
                pc: self.resume_pc.offset_from(cur.code).max(0) as u32,
                pbase: self.pbase as u32,
                rbase: self.rb as u32,
            });
            for fr in self.frames.iter().rev() {
                out.push(DbgFrame {
                    func: fr.func.offset_from(base) as u32,
                    pc: (fr.ret_pc.offset_from((*fr.func).code) - 1).max(0) as u32,
                    pbase: fr.pbase,
                    rbase: fr.rbase,
                });
            }
        }
        out
    }

    /// The source byte offset of an instruction of a frame.
    pub fn frame_offset(&self, f: &DbgFrame) -> u32 {
        self.prog
            .funcs
            .get(f.func as usize)
            .and_then(|func| func.spans.get(f.pc as usize))
            .copied()
            .unwrap_or(0)
    }

    /// The live locals of a frame of the stopped machine, with their values.
    pub fn frame_locals(&self, f: &DbgFrame) -> Vec<(LocalVar, Value)> {
        // SAFETY: the stacks are the machine's own; the frame's registers are inside them
        let (prim, rc) = unsafe {
            (
                std::slice::from_raw_parts(self.p_ptr, self.p_cap),
                std::slice::from_raw_parts(self.r_ptr, self.r_cap),
            )
        };
        read_locals(&self.prog, f, prim, rc)
    }

    /// `n` prim words from register `reg` of a frame of the stopped machine.
    pub fn frame_prim(&self, f: &DbgFrame, reg: usize, n: usize) -> Vec<u64> {
        let at = f.pbase as usize + reg;
        // SAFETY: bounds checked against the stack's length
        unsafe {
            let all = std::slice::from_raw_parts(self.p_ptr, self.p_cap);
            all.get(at..at + n).map(<[u64]>::to_vec).unwrap_or_default()
        }
    }

    /// A suspended task's stack, for the debugger's threads.
    pub fn task_stack(&self, t: TaskRef) -> Option<TaskStack<'_>> {
        self.tasks.stack_of(t)
    }

    // ---- stepping ----------------------------------------------------------------------

    fn arm_step(&mut self, r: Resume) {
        let task = self.cur_task;
        let depth = self.frames.len();
        let Some(d) = self.dbg.as_mut() else { return };
        let kind = match r {
            Resume::Continue => None,
            Resume::StepIn => Some(StepKind::In),
            Resume::StepOver => Some(StepKind::Over),
            Resume::StepOut => Some(StepKind::Out),
        };
        d.step = kind.map(|kind| Step { kind, task, depth });
    }

    /// The mask of the flags that make the debug dispatcher call [`Vm::debug_stop`].
    #[inline]
    pub(crate) fn debug_mask(&self) -> u8 {
        match self.dbg.as_ref() {
            Some(d) if d.step.is_some() => BP | LINE,
            Some(_) => BP,
            None => 0,
        }
    }

    /// Whether the debug dispatcher must look at every instruction (an interrupt is armed).
    #[inline]
    pub(crate) fn debug_interrupt(&self) -> bool {
        self.dbg.as_ref().is_some_and(|d| d.interrupt)
    }

    /// Called by the debug dispatcher when an instruction's flags (or an interrupt) say a stop
    /// may be due. Decides whether it is one, runs the hook and arms the step it asks for.
    pub(crate) fn debug_stop(&mut self, flags: u8, ctx: *mut ()) {
        let Some(d) = self.dbg.as_mut() else { return };
        if d.skip_once {
            d.skip_once = false;
            return;
        }
        let task = self.cur_task;
        let mut why = None;
        if d.pause.swap(false, std::sync::atomic::Ordering::Relaxed) || d.interrupt {
            d.interrupt = false;
            why = Some(StopReason::Pause);
        }
        if why.is_none()
            && let Some(s) = &d.step
            && flags & LINE != 0
            && s.task == task
        {
            let depth = self.frames.len();
            let hit = match s.kind {
                StepKind::In => true,
                StepKind::Over => depth <= s.depth,
                StepKind::Out => depth < s.depth || s.depth == 0,
            };
            if hit {
                why = Some(StopReason::Step);
            }
        }
        if why.is_none() && flags & BP != 0 {
            why = Some(StopReason::Breakpoint);
        }
        let Some(why) = why else { return };
        d.step = None;
        d.ctx = ctx;
        self.call_hook(why);
    }

    /// A trap is about to unwind: let an exception breakpoint stop on it.
    pub(crate) fn debug_trap(&mut self, t: Trap, ctx: *mut ()) {
        let Some(d) = self.dbg.as_mut() else { return };
        if !d.break_on_trap {
            return;
        }
        d.ctx = ctx;
        let msg = if matches!(t, Trap::Host | Trap::Assert) {
            self.host_error.clone()
        } else {
            None
        };
        self.call_hook(StopReason::Trap(t, msg));
    }

    fn call_hook(&mut self, why: StopReason) {
        let Some(mut hook) = self.dbg.as_mut().and_then(|d| d.hook.take()) else {
            return;
        };
        let r = hook.stopped(self, why.clone());
        if let Some(d) = self.dbg.as_mut() {
            d.hook = Some(hook);
        }
        if !matches!(why, StopReason::Trap(..)) {
            self.arm_step(r);
        }
    }

    /// A task is about to run: arm an interrupt if a pause was asked for it.
    pub(crate) fn debug_task_resumes(&mut self, t: TaskRef) {
        if let Some(d) = self.dbg.as_mut()
            && let Some(i) = d.break_tasks.iter().position(|x| *x == t)
        {
            d.break_tasks.swap_remove(i);
            d.interrupt = true;
            d.skip_once = false;
        }
    }
}

/// A suspended task's machine as the debugger reads it: its frames (innermost first) and the
/// words of its saved stacks.
pub struct TaskStack<'a> {
    pub frames: Vec<DbgFrame>,
    pub(crate) prim: &'a [u64],
    pub(crate) rc: &'a [usize],
}

impl TaskStack<'_> {
    /// The live locals of one of its frames.
    pub fn locals(&self, prog: &Program, f: &DbgFrame) -> Vec<(LocalVar, Value)> {
        read_locals(prog, f, self.prim, self.rc)
    }
    /// `n` prim words from register `reg` of the frame.
    pub fn prim(&self, f: &DbgFrame, reg: usize, n: usize) -> Vec<u64> {
        let at = f.pbase as usize + reg;
        self.prim
            .get(at..at + n)
            .map(<[u64]>::to_vec)
            .unwrap_or_default()
    }
}

/// The locals of `f` whose scope holds its pc, decoded from the stacks.
fn read_locals(prog: &Program, f: &DbgFrame, prim: &[u64], rc: &[usize]) -> Vec<(LocalVar, Value)> {
    let Some(func) = prog.funcs.get(f.func as usize) else {
        return Vec::new();
    };
    let mut out: Vec<(LocalVar, Value)> = Vec::new();
    for v in &func.locals {
        let live = v.param || (v.start <= f.pc && f.pc < v.end);
        if !live {
            continue;
        }
        // a later local of the same name shadows an earlier one
        if let Some(i) = out.iter().position(|(o, _)| o.name == v.name) {
            out.remove(i);
        }
        let val = super::values::read_local(prog, v, f, prim, rc);
        out.push((v.clone(), val));
    }
    out
}
