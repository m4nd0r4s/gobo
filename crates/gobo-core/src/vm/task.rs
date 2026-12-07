//! Tasks: coroutines that live between frames (L3).
//!
//! A task is the machine state of a suspended function call, kept as plain data: the live part
//! of the prim and rc stacks, the call frames as `(function, return pc, bases)` and the resume
//! point (function and pc). **That is the state machine the language promises**: the resume
//! point is the state, the saved registers are its fields, a `wait` is a timer that makes the
//! task due. Nothing is kept on the native stack, so a task is a few hundred bytes, serializes
//! in principle and can be lowered to a Rust state machine (the AOT of bead `gobo-i2v.22`) from
//! the explicit `Suspend` points.
//!
//! * **Ownership.** Every task has an owner (a `u64` the host chooses: a behaviour instance,
//!   a system, `0` for the VM root). `cancel_owner` ends all of them; `pause_owner` freezes them
//!   (their timers stop). Children of `race` and `all` belong to their parent and are cancelled
//!   with it.
//! * **Order.** Tasks resume in creation order, in one pass per frame
//!   ([`Vm::run_tasks`]), so a replay is exact. A task that a join makes ready runs at once, in
//!   the same pass.
//! * **The instance.** A coroutine that is a behaviour method has the instance as its `var
//!   self`. It is not kept in the task: before a resume the deepest frame with a `self` is
//!   refreshed from the host's live instance, and when the task suspends or ends it is written
//!   back, so hooks and tasks see each other's changes and a trap leaves the instance as it was.
//! * **Time.** `wait(s)` is *drift free*: a wait that follows a wait ends `s` after the previous
//!   one was **due**, not after it happened to run; a wait that does not follow one counts from
//!   the start of the current frame. A loop of `wait(0.5)` therefore ticks at exactly the
//!   cadence of a repeating `Timer` of 0.5 s ticked in `on update`.
#![allow(unsafe_code)]
use super::obj;
use super::{ErrorKind, Frame, ScriptError, Trap, Vm};
use crate::bytecode::susp;
use std::collections::VecDeque;

/// A task, by slot and creation number (stale handles are detected by the number).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TaskRef {
    pub slot: u32,
    pub seq: u64,
}

/// What a task is waiting for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wait {
    /// Runs at the next pass (a new task, or one a join released).
    Ready,
    /// Due when the pool's clock reaches this time.
    Time(f64),
    /// Due when the pool's frame counter reaches this frame.
    Frame(u64),
    /// Waiting for its children: the first (`race`) or all of them.
    Join { race: bool, pending: u32 },
}

#[derive(Clone, Copy)]
struct SavedFrame {
    func: u32,
    ret_off: u32,
    pbase: u32,
    rbase: u32,
}

struct Task {
    seq: u64,
    owner: u64,
    wait: Wait,
    paused: bool,
    /// While paused: the seconds or frames that were left.
    remaining: f64,
    parent: Option<TaskRef>,
    /// The tasks a join waits for.
    children: Vec<TaskRef>,
    // the resume point
    func: u32,
    pc: u32,
    pbase: u32,
    rbase: u32,
    /// Absolute prim offset and width of the deepest `self` (0 width: none).
    self_off: u32,
    self_n: u32,
    /// Prim register that receives the frame's `dt` on resume.
    dst: u32,
    prim: Box<[u64]>,
    rc: Box<[usize]>,
    frames: Box<[SavedFrame]>,
}

/// The pool: every live task of one `Vm`, and the clock they run by.
#[derive(Default)]
pub struct TaskPool {
    slab: Vec<Option<Task>>,
    free: Vec<u32>,
    /// Slots in creation order (dead ones are dropped at the end of a pass).
    order: Vec<u32>,
    to_free: Vec<u32>,
    seq: u64,
    now: f64,
    frame: u64,
    dt: f64,
    live: usize,
    ready: VecDeque<TaskRef>,
    /// Resumes since the VM was created (a counter for benchmarks and the profiler).
    resumed_total: u64,
}

/// The host side of a resume: it owns the instances.
pub trait TaskHost {
    /// The live words of `owner`'s behaviour instance (pointer and length), made current (the
    /// host may refresh components first). `None`: the owner is gone, its tasks are cancelled.
    fn enter(&mut self, owner: u64) -> Option<(*mut u64, usize)>;
    /// The task ran (or trapped): the host writes the instance back to its components.
    fn leave(&mut self, owner: u64, completed: bool);
    /// A task of `owner` trapped; the pool has already cancelled all of the owner's tasks.
    fn trapped(&mut self, owner: u64, err: ScriptError);
}

/// What one pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassStats {
    pub resumed: usize,
    pub finished: usize,
    pub trapped: usize,
}

/// A task as the debugger shows it ("waiting at line N").
#[derive(Clone, Debug)]
pub struct TaskInfo {
    pub task: TaskRef,
    pub owner: u64,
    pub parent: Option<TaskRef>,
    /// The functions it is suspended in, innermost first, each with the byte offset in the
    /// source of the resume point (the suspending instruction, or the call in progress).
    pub stack: Vec<(String, u32)>,
    pub wait: Wait,
    pub paused: bool,
}

impl TaskPool {
    pub fn len(&self) -> usize {
        self.live
    }
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }
    pub fn now(&self) -> f64 {
        self.now
    }
    pub fn frame(&self) -> u64 {
        self.frame
    }
    /// How many times any task has been resumed.
    pub fn resumed_total(&self) -> u64 {
        self.resumed_total
    }
    /// Bytes the pool holds for suspended tasks: their records, saved stacks and frames.
    pub fn bytes(&self) -> usize {
        self.slab
            .iter()
            .flatten()
            .map(|t| {
                std::mem::size_of::<Task>()
                    + t.prim.len() * 8
                    + t.rc.len() * 8
                    + t.frames.len() * std::mem::size_of::<SavedFrame>()
                    + t.children.capacity() * std::mem::size_of::<TaskRef>()
            })
            .sum()
    }
    /// Every live task (used to end them all when the VM is dropped).
    pub(super) fn task_slots(&self) -> impl Iterator<Item = TaskRef> + '_ {
        self.slab.iter().enumerate().filter_map(|(s, t)| {
            t.as_ref().map(|t| TaskRef {
                slot: s as u32,
                seq: t.seq,
            })
        })
    }
    /// The size of one task record (without its saved stacks).
    pub fn record_bytes() -> usize {
        std::mem::size_of::<Task>()
    }
    /// A suspended task's machine for the debugger: its frames (innermost first) and stacks.
    pub fn stack_of(&self, r: TaskRef) -> Option<super::debug::TaskStack<'_>> {
        use super::debug::{DbgFrame, TaskStack};
        let t = self.get(r)?;
        let mut frames = vec![DbgFrame {
            func: t.func,
            pc: t.pc.saturating_sub(1),
            pbase: t.pbase,
            rbase: t.rbase,
        }];
        for sf in t.frames.iter().rev() {
            frames.push(DbgFrame {
                func: sf.func,
                pc: sf.ret_off.saturating_sub(1),
                pbase: sf.pbase,
                rbase: sf.rbase,
            });
        }
        Some(TaskStack {
            frames,
            prim: &t.prim,
            rc: &t.rc,
        })
    }

    /// The task's owner, parent and what it waits for (the debugger's thread list).
    pub fn describe(&self, r: TaskRef) -> Option<(u64, Option<TaskRef>, Wait, bool)> {
        self.get(r).map(|t| (t.owner, t.parent, t.wait, t.paused))
    }

    /// Every live task, in creation order.
    pub fn live_tasks(&self) -> Vec<TaskRef> {
        self.order
            .iter()
            .filter_map(|&s| {
                self.slab[s as usize].as_ref().map(|t| TaskRef {
                    slot: s,
                    seq: t.seq,
                })
            })
            .collect()
    }

    fn get(&self, r: TaskRef) -> Option<&Task> {
        self.slab
            .get(r.slot as usize)?
            .as_ref()
            .filter(|t| t.seq == r.seq)
    }
    fn get_mut(&mut self, r: TaskRef) -> Option<&mut Task> {
        self.slab
            .get_mut(r.slot as usize)?
            .as_mut()
            .filter(|t| t.seq == r.seq)
    }
    fn insert(&mut self, mut t: Task) -> TaskRef {
        self.seq += 1;
        t.seq = self.seq;
        let slot = match self.free.pop() {
            Some(s) => s,
            None => {
                self.slab.push(None);
                self.slab.len() as u32 - 1
            }
        };
        let r = TaskRef {
            slot,
            seq: self.seq,
        };
        self.slab[slot as usize] = Some(t);
        self.order.push(slot);
        self.live += 1;
        r
    }
    /// Is the task due at the pool's clock?
    #[inline]
    fn due(&self, t: &Task) -> bool {
        if t.paused {
            return false;
        }
        match t.wait {
            Wait::Ready => true,
            Wait::Time(at) => self.now >= at,
            Wait::Frame(f) => self.frame >= f,
            Wait::Join { .. } => false,
        }
    }
}

impl Vm {
    pub fn tasks(&self) -> &TaskPool {
        &self.tasks
    }

    /// Start a task at `func` (a `coro` whose only parameter is a behaviour's `var self`, or
    /// none), owned by `owner`. It first runs at the next [`Vm::run_tasks`].
    pub fn spawn_task(&mut self, func: u32, owner: u64) -> Result<TaskRef, ScriptError> {
        let bad = |m: String| ScriptError {
            kind: ErrorKind::BadCall(m),
            frames: vec![],
            message: None,
        };
        let Some(f) = self.prog.funcs.get(func as usize) else {
            return Err(bad(format!("no function #{func}")));
        };
        if !f.may_yield {
            return Err(bad(format!("`{}` is not a coroutine", f.name)));
        }
        if f.rc_params != 0 || f.param_slots != f.self_stride {
            return Err(bad(format!(
                "`{}` can start as a task only with no parameter but `self`",
                f.name
            )));
        }
        Ok(self.new_task(func, owner, None, 0))
    }

    fn new_task(
        &mut self,
        func: u32,
        owner: u64,
        parent: Option<TaskRef>,
        closure: usize,
    ) -> TaskRef {
        let f = &self.rt[func as usize];
        let (plen, rlen) = (f.prim_regs as usize, f.rc_regs as usize);
        let mut rc = vec![0usize; rlen].into_boxed_slice();
        if closure != 0 && rlen > 0 {
            rc[0] = closure;
        }
        let self_n = f.self_stride;
        self.tasks.insert(Task {
            seq: 0,
            owner,
            wait: Wait::Ready,
            paused: false,
            remaining: 0.0,
            parent,
            children: Vec::new(),
            func,
            pc: 0,
            pbase: 0,
            rbase: 0,
            self_off: 0,
            self_n,
            dst: u32::MAX,
            prim: vec![0u64; plen].into_boxed_slice(),
            rc,
            frames: Box::new([]),
        })
    }

    /// Advance the clock one frame by `dt` seconds (call once per frame, before
    /// [`Vm::run_tasks`]).
    pub fn begin_task_frame(&mut self, dt: f64) {
        self.tasks.now += dt;
        self.tasks.frame += 1;
        self.tasks.dt = dt;
    }

    /// Safe form of [`Vm::run_tasks`] for programs that import no host function (no context
    /// pointer is needed): the tests of `gobo test`.
    pub fn run_tasks_hostless(&mut self, host: &mut dyn TaskHost) -> PassStats {
        assert!(
            self.prog.host.is_empty(),
            "the program imports host functions: use `run_tasks` with a context"
        );
        // SAFETY: no host function can be called, so the context pointer is never read
        unsafe { self.run_tasks(std::ptr::null_mut(), host) }
    }

    /// Resume every due task, in creation order, then whatever they release. `host` provides
    /// the instances; `ctx` is the host-function context.
    ///
    /// # Safety
    /// As [`Vm::call`]: `ctx` must be what the bound host functions expect.
    pub unsafe fn run_tasks(&mut self, ctx: *mut (), host: &mut dyn TaskHost) -> PassStats {
        let mut st = PassStats::default();
        let mut k = 0;
        while k < self.tasks.order.len() {
            let slot = self.tasks.order[k];
            k += 1;
            let Some((due, seq)) = self.tasks.slab[slot as usize]
                .as_ref()
                .map(|t| (self.tasks.due(t), t.seq))
            else {
                continue;
            };
            if !due {
                continue;
            }
            unsafe { self.resume(TaskRef { slot, seq }, ctx, host, &mut st) };
            while let Some(next) = self.tasks.ready.pop_front() {
                unsafe { self.resume(next, ctx, host, &mut st) };
            }
        }
        // drop the dead from the order; their slots can be reused from now on
        let slab = &self.tasks.slab;
        self.tasks.order.retain(|s| slab[*s as usize].is_some());
        let freed = std::mem::take(&mut self.tasks.to_free);
        self.tasks.free.extend(freed);
        st
    }

    /// Remove a task and its children, releasing what their saved stacks reference.
    fn cancel_task(&mut self, r: TaskRef) {
        let Some(slot) = self.tasks.slab.get_mut(r.slot as usize) else {
            return;
        };
        if slot.as_ref().is_none_or(|t| t.seq != r.seq) {
            return;
        }
        let t = slot.take().unwrap();
        self.tasks.to_free.push(r.slot);
        self.tasks.live -= 1;
        for &w in t.rc.iter() {
            if w != 0 {
                unsafe { obj::release(w) };
            }
        }
        for c in t.children {
            self.cancel_task(c);
        }
    }

    /// Cancel every task of `owner` (a behaviour was removed). Returns how many tasks ended.
    pub fn cancel_owner(&mut self, owner: u64) -> usize {
        let refs: Vec<TaskRef> = self
            .tasks
            .slab
            .iter()
            .enumerate()
            .filter_map(|(s, t)| {
                t.as_ref().filter(|t| t.owner == owner).map(|t| TaskRef {
                    slot: s as u32,
                    seq: t.seq,
                })
            })
            .collect();
        let before = self.tasks.live;
        for r in refs {
            self.cancel_task(r);
        }
        before - self.tasks.live
    }

    /// Cancel one task and its children.
    pub fn cancel(&mut self, r: TaskRef) {
        self.cancel_task(r);
    }

    /// Freeze or release the tasks of `owner`: a paused task is not resumed and its timer does
    /// not run (the time it had left is kept).
    pub fn pause_owner(&mut self, owner: u64, paused: bool) {
        let (now, frame) = (self.tasks.now, self.tasks.frame);
        for t in self.tasks.slab.iter_mut().flatten() {
            if t.owner != owner || t.paused == paused {
                continue;
            }
            if paused {
                t.remaining = match t.wait {
                    Wait::Time(at) => (at - now).max(0.0),
                    Wait::Frame(f) => f.saturating_sub(frame) as f64,
                    _ => 0.0,
                };
            } else {
                t.wait = match t.wait {
                    Wait::Time(_) => Wait::Time(now + t.remaining),
                    Wait::Frame(_) => Wait::Frame(frame + t.remaining as u64),
                    w => w,
                };
            }
            t.paused = paused;
        }
    }

    /// The live tasks, in creation order, for the debugger and the reload report.
    pub fn task_infos(&self) -> Vec<TaskInfo> {
        let mut out = Vec::new();
        for &s in &self.tasks.order {
            let Some(t) = self.tasks.slab[s as usize].as_ref() else {
                continue;
            };
            let place = |func: u32, pc: u32| -> (String, u32) {
                let f = &self.prog.funcs[func as usize];
                let at = (pc as usize).saturating_sub(1);
                (f.name.clone(), f.spans.get(at).copied().unwrap_or(0))
            };
            let mut stack = vec![place(t.func, t.pc)];
            for fr in t.frames.iter().rev() {
                stack.push(place(fr.func, fr.ret_off));
            }
            out.push(TaskInfo {
                task: TaskRef {
                    slot: s,
                    seq: t.seq,
                },
                owner: t.owner,
                parent: t.parent,
                stack,
                wait: t.wait,
                paused: t.paused,
            });
        }
        out
    }

    /// The live root tasks (those without a parent): `(task, owner, the function it started
    /// in)`. A reload decides their fate.
    pub fn root_tasks(&self) -> Vec<(TaskRef, u64, u32)> {
        self.tasks
            .order
            .iter()
            .filter_map(|&s| self.tasks.slab[s as usize].as_ref().map(|t| (s, t)))
            .filter(|(_, t)| t.parent.is_none())
            .map(|(s, t)| {
                (
                    TaskRef {
                        slot: s,
                        seq: t.seq,
                    },
                    t.owner,
                    t.frames.first().map_or(t.func, |f| f.func),
                )
            })
            .collect()
    }

    /// The deepest frame of the machine that holds a behaviour instance as `self`.
    fn find_self(&self) -> (u32, u32) {
        // SAFETY: `cur` and the frames point into this `Vm`'s function table
        unsafe {
            let n = (*self.cur).self_stride;
            if n > 0 {
                return (self.pbase as u32, n);
            }
            for fr in self.frames.iter().rev() {
                let n = (*fr.func).self_stride;
                if n > 0 {
                    return (fr.pbase, n);
                }
            }
        }
        (0, 0)
    }

    /// Run `r` from its resume point until it suspends or ends, then settle it.
    unsafe fn resume(
        &mut self,
        r: TaskRef,
        ctx: *mut (),
        host: &mut dyn TaskHost,
        st: &mut PassStats,
    ) {
        let Some(t) = self.tasks.get(r) else { return };
        let owner = t.owner;
        let Some((inst, inst_len)) = host.enter(owner) else {
            // the owner is gone: end its tasks
            self.cancel_owner(owner);
            return;
        };
        let dt = self.tasks.dt;
        let (func, pc, pbase, rbase, self_off, self_n, dst, was_time_due, root_func) = {
            let t = self.tasks.get(r).unwrap();
            (
                t.func,
                t.pc,
                t.pbase,
                t.rbase,
                t.self_off,
                t.self_n,
                t.dst,
                match t.wait {
                    Wait::Time(at) => Some(at),
                    _ => None,
                },
                t.frames.first().map_or(t.func, |f| f.func),
            )
        };
        // ---- restore the machine
        let (plen, rlen) = {
            let t = self.tasks.get(r).unwrap();
            (t.prim.len(), t.rc.len())
        };
        if !self.grow(plen, rlen) {
            let err = ScriptError {
                kind: ErrorKind::Trap(Trap::StackOverflow),
                frames: vec![],
                message: None,
            };
            self.finish_trapped(r, owner, err, host, st);
            host.leave(owner, false);
            return;
        }
        {
            let t = self.tasks.slab[r.slot as usize].as_mut().unwrap();
            // SAFETY: the stacks have room (`grow`); the rc words move into the VM (the task's
            // copy is cleared so it cannot be released twice)
            unsafe {
                std::ptr::copy_nonoverlapping(t.prim.as_ptr(), self.p_ptr, plen);
                std::ptr::copy_nonoverlapping(t.rc.as_ptr(), self.r_ptr, rlen);
            }
            t.rc.fill(0);
            self.frames.clear();
            for sf in t.frames.iter() {
                let f = &self.rt[sf.func as usize];
                self.frames.push(Frame {
                    ret_pc: unsafe { f.code.add(sf.ret_off as usize) },
                    func: f,
                    pbase: sf.pbase,
                    rbase: sf.rbase,
                });
            }
        }
        // SAFETY: the offsets were saved from this machine's stacks
        unsafe {
            if dst != u32::MAX {
                *self.p_ptr.add(dst as usize) = dt.to_bits();
            }
            if self_n > 0 {
                let n = (self_n as usize).min(inst_len);
                std::ptr::copy_nonoverlapping(inst, self.p_ptr.add(self_off as usize), n);
            }
        }
        let f = &self.rt[func as usize] as *const super::FuncRt;
        self.cur = f;
        self.pbase = pbase as usize;
        self.rb = rbase as usize;
        // SAFETY: `pc` is an offset into `func`'s code
        self.resume_pc = unsafe { (*f).code.add(pc as usize) };
        self.fuel = self.limits.fuel;
        self.spawned.clear();
        st.resumed += 1;
        self.tasks.resumed_total += 1;
        // the heap budget is per resume; what a task keeps alive between frames is not a leak
        let pre = obj::heap_bytes();
        obj::set_heap_limit(
            pre.saturating_add(self.limits.heap_bytes.saturating_sub(self.leaked_bytes)),
        );
        self.cur_task = Some(r);
        if self.dbg.is_some() {
            self.debug_task_resumes(r);
        }
        let res = unsafe { self.run_resumed(ctx) };
        self.cur_task = None;
        obj::set_heap_limit(usize::MAX);
        match res {
            Err(err) => {
                // the stacks were swept by the error; the instance was not touched
                for w in std::mem::take(&mut self.spawned) {
                    unsafe { obj::release(w) };
                }
                self.finish_trapped(r, owner, err, host, st);
                host.leave(owner, false);
            }
            Ok(()) if !self.suspended => {
                // finished: the root frame's `self` is the final instance
                let root_n = self.rt[root_func as usize].self_stride;
                if root_n > 0 {
                    let n = (root_n as usize).min(inst_len);
                    unsafe { std::ptr::copy_nonoverlapping(self.p_ptr, inst, n) };
                }
                host.leave(owner, true);
                st.finished += 1;
                self.end_task(r);
            }
            Ok(()) => {
                // suspended: the deepest `self` goes back to the instance, the machine to the task
                let (so, sn) = self.find_self();
                if sn > 0 {
                    let n = (sn as usize).min(inst_len);
                    unsafe { std::ptr::copy_nonoverlapping(self.p_ptr.add(so as usize), inst, n) };
                }
                host.leave(owner, true);
                self.save(r, so, sn);
                self.apply_suspension(r, was_time_due, ctx, host, st);
            }
        }
    }

    /// Copy the live machine into the task and clear the VM's rc stack (the references moved).
    fn save(&mut self, r: TaskRef, so: u32, sn: u32) {
        let t = self.tasks.slab[r.slot as usize].as_mut().unwrap();
        // SAFETY: `cur` is a function of this VM; the ranges are inside the stacks
        unsafe {
            let top = &*self.cur;
            let plen = self.pbase + top.prim_regs as usize;
            let rlen = self.rb + top.rc_regs as usize;
            if t.prim.len() != plen {
                t.prim = vec![0u64; plen].into_boxed_slice();
            }
            if t.rc.len() != rlen {
                t.rc = vec![0usize; rlen].into_boxed_slice();
            }
            std::ptr::copy_nonoverlapping(self.p_ptr, t.prim.as_mut_ptr(), plen);
            std::ptr::copy_nonoverlapping(self.r_ptr, t.rc.as_mut_ptr(), rlen);
            std::ptr::write_bytes(self.r_ptr, 0, rlen);
            let base = self.rt.as_ptr();
            t.func = self.cur.offset_from(base) as u32;
            t.pc = self.resume_pc.offset_from(top.code) as u32;
            t.pbase = self.pbase as u32;
            t.rbase = self.rb as u32;
            t.self_off = so;
            t.self_n = sn;
            t.dst = self.susp_dst as u32;
            if t.frames.len() != self.frames.len() {
                t.frames = vec![
                    SavedFrame {
                        func: 0,
                        ret_off: 0,
                        pbase: 0,
                        rbase: 0
                    };
                    self.frames.len()
                ]
                .into_boxed_slice();
            }
            for (sf, fr) in t.frames.iter_mut().zip(&self.frames) {
                sf.func = fr.func.offset_from(base) as u32;
                sf.ret_off = fr.ret_pc.offset_from((*fr.func).code) as u32;
                sf.pbase = fr.pbase;
                sf.rbase = fr.rbase;
            }
        }
        self.frames.clear();
    }

    /// The task suspended with `susp_kind`: set what it waits for (starting children for a
    /// join).
    fn apply_suspension(
        &mut self,
        r: TaskRef,
        was_time_due: Option<f64>,
        ctx: *mut (),
        host: &mut dyn TaskHost,
        st: &mut PassStats,
    ) {
        let (now, frame) = (self.tasks.now, self.tasks.frame);
        let kind = self.susp_kind;
        let val = self.susp_val;
        match kind {
            susp::TIME | susp::FRAMES | susp::YIELD => {
                let t = self.tasks.slab[r.slot as usize].as_mut().unwrap();
                t.wait = match kind {
                    susp::TIME => {
                        // drift free: a wait right after a wait counts from when that was due;
                        // otherwise from the start of this frame (so this frame's `dt` already
                        // counts, as it does for a `Timer` ticked in `on update`)
                        let secs = f64::from_bits(val).max(0.0);
                        Wait::Time(was_time_due.unwrap_or(now - self.tasks.dt) + secs)
                    }
                    susp::FRAMES => Wait::Frame(frame + (val as i64).max(1) as u64),
                    _ => Wait::Frame(frame + 1),
                };
            }
            _ => {
                // a join: the spawned closures become child tasks, started in order
                let race = kind == susp::JOIN_RACE;
                let closures = std::mem::take(&mut self.spawned);
                let owner = self.tasks.get(r).map_or(0, |t| t.owner);
                let mut kids: Vec<TaskRef> = Vec::with_capacity(closures.len());
                for clo in closures {
                    // SAFETY: a closure object: its function id is the first prim word, after
                    // the rc words
                    let fid = unsafe {
                        let h = clo as *mut obj::ObjHeader;
                        *obj::words(h).add(obj::nrc_of((*h).meta)) as u32
                    };
                    kids.push(self.new_task(fid, owner, Some(r), clo));
                }
                {
                    let t = self.tasks.slab[r.slot as usize].as_mut().unwrap();
                    t.wait = Wait::Join {
                        race,
                        pending: kids.len() as u32,
                    };
                    t.children = kids.clone();
                    if kids.is_empty() {
                        t.wait = Wait::Ready;
                    }
                }
                if kids.is_empty() {
                    self.tasks.ready.push_back(r);
                    return;
                }
                // start each child now (it runs to its first suspension); a race that is already
                // decided does not start the rest
                for k in kids {
                    let decided = self
                        .tasks
                        .get(r)
                        .is_none_or(|t| !matches!(t.wait, Wait::Join { .. }));
                    if decided {
                        break;
                    }
                    if self.tasks.get(k).is_some() {
                        unsafe { self.resume(k, ctx, host, st) };
                    }
                }
            }
        }
    }

    /// A task ended normally: remove it and release a parent joined on it.
    fn end_task(&mut self, r: TaskRef) {
        let Some(slot) = self.tasks.slab.get_mut(r.slot as usize) else {
            return;
        };
        let Some(t) = slot.take() else { return };
        self.tasks.to_free.push(r.slot);
        self.tasks.live -= 1;
        for &w in t.rc.iter() {
            if w != 0 {
                unsafe { obj::release(w) };
            }
        }
        let Some(p) = t.parent else { return };
        let mut release = false;
        let mut cancel: Vec<TaskRef> = Vec::new();
        if let Some(pt) = self.tasks.get_mut(p) {
            pt.children.retain(|c| *c != r);
            if let Wait::Join { race, pending } = pt.wait {
                let pending = pending.saturating_sub(1);
                if race || pending == 0 {
                    cancel = std::mem::take(&mut pt.children);
                    pt.wait = Wait::Ready;
                    release = true;
                } else {
                    pt.wait = Wait::Join { race, pending };
                }
            }
        }
        for c in cancel {
            self.cancel_task(c);
        }
        if release {
            self.tasks.ready.push_back(p);
        }
    }

    /// A task trapped: it and every other task of its owner end; the host is told.
    fn finish_trapped(
        &mut self,
        r: TaskRef,
        owner: u64,
        err: ScriptError,
        host: &mut dyn TaskHost,
        st: &mut PassStats,
    ) {
        st.trapped += 1;
        // the trapped task's own rc words were swept with the stack: clear its record first
        if let Some(t) = self.tasks.get_mut(r) {
            t.rc.fill(0);
        }
        self.cancel_owner(owner);
        let tasks = &self.tasks;
        let live: Vec<TaskRef> = self
            .tasks
            .ready
            .iter()
            .copied()
            .filter(|x| tasks.get(*x).is_some())
            .collect();
        self.tasks.ready = live.into();
        host.trapped(owner, err);
    }

    unsafe fn run_resumed(&mut self, ctx: *mut ()) -> Result<(), ScriptError> {
        self.suspended = false;
        let r = unsafe {
            match self.dispatch {
                super::Dispatch::Match => super::dispatch_match::resume(self, ctx),
                super::Dispatch::Threaded => super::dispatch_threaded::resume(self, ctx),
                super::Dispatch::Debug => super::dispatch_match::resume_debug(self, ctx),
            }
        };
        match r {
            Ok(()) => Ok(()),
            Err(t) => {
                let (f, pc) = (self.fail_f, self.fail_pc);
                Err(unsafe { self.error(t, f, pc) })
            }
        }
    }
}
