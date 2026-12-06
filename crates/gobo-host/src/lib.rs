//! The Rust embedding API (L0 spike): host modules from `#[gobo_host::module]`, an [`Engine`] that
//! loads source, a [`Runtime`] that owns a VM, and typed calls in both directions.
//!
//! * **Rust -> Gobo**: `runtime.func::<(f64, f64), f64>("add")?` checks the signature against the
//!   compiled function (so a mismatch is an error at load, not a wrong dispatch), then
//!   `runtime.call(&mut ctx, f, (1.0, 2.0))`.
//! * **Gobo -> Rust**: a function in a `#[gobo_host::module(ctx = Game)] impl` receives
//!   `&mut Game` borrowed for the duration of that call, plus its arguments decoded from slots.
//! * No `RefCell`, no globals: the context is passed explicitly with every call.
#![allow(unsafe_code)]

use gobo_core::bytecode::Program;
use gobo_core::ty::{HostSig, Ty};
use gobo_core::vm::{Dispatch, HostFn, Limits, ScriptError, Vm, VmError};
use gobo_syntax::Diagnostic;
use std::marker::PhantomData;
use std::sync::Arc;

pub use gobo_core;
pub use gobo_core::vm::Trap;
pub use gobo_host_macros::module;

// the macro expands to `::gobo_host::...`, also inside this crate's own tests
extern crate self as gobo_host;

/// A Rust type that crosses the boundary as a run of prim slots (`value` mode).
pub trait GoboTy: Sized {
    const TY: Ty;
    const SLOTS: usize;
    /// # Safety
    /// `p` must point at `SLOTS` readable slots.
    unsafe fn read(p: *const u64) -> Self;
    /// # Safety
    /// `p` must point at `SLOTS` writable slots.
    unsafe fn write(self, p: *mut u64);
}

impl GoboTy for i64 {
    const TY: Ty = Ty::Int;
    const SLOTS: usize = 1;
    #[inline(always)]
    unsafe fn read(p: *const u64) -> i64 {
        unsafe { *p as i64 }
    }
    #[inline(always)]
    unsafe fn write(self, p: *mut u64) {
        unsafe { *p = self as u64 }
    }
}
impl GoboTy for f64 {
    const TY: Ty = Ty::Float;
    const SLOTS: usize = 1;
    #[inline(always)]
    unsafe fn read(p: *const u64) -> f64 {
        unsafe { f64::from_bits(*p) }
    }
    #[inline(always)]
    unsafe fn write(self, p: *mut u64) {
        unsafe { *p = self.to_bits() }
    }
}
impl GoboTy for bool {
    const TY: Ty = Ty::Bool;
    const SLOTS: usize = 1;
    #[inline(always)]
    unsafe fn read(p: *const u64) -> bool {
        unsafe { *p != 0 }
    }
    #[inline(always)]
    unsafe fn write(self, p: *mut u64) {
        unsafe { *p = self as u64 }
    }
}
impl GoboTy for () {
    const TY: Ty = Ty::Unit;
    const SLOTS: usize = 0;
    #[inline(always)]
    unsafe fn read(_: *const u64) {}
    #[inline(always)]
    unsafe fn write(self, _: *mut u64) {}
}

/// `Vec3`: `f32` x, y, z in two slots, exactly the VM's layout.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}
impl Vec3 {
    pub const fn new(x: f32, y: f32, z: f32) -> Vec3 {
        Vec3 { x, y, z }
    }
}
impl GoboTy for Vec3 {
    const TY: Ty = Ty::Vec3;
    const SLOTS: usize = 2;
    #[inline(always)]
    unsafe fn read(p: *const u64) -> Vec3 {
        unsafe {
            let (s0, s1) = (*p, *p.add(1));
            Vec3::new(
                f32::from_bits(s0 as u32),
                f32::from_bits((s0 >> 32) as u32),
                f32::from_bits(s1 as u32),
            )
        }
    }
    #[inline(always)]
    unsafe fn write(self, p: *mut u64) {
        unsafe {
            *p = self.x.to_bits() as u64 | (self.y.to_bits() as u64) << 32;
            *p.add(1) = self.z.to_bits() as u64;
        }
    }
}

/// A tuple of arguments for a typed call.
pub trait Args {
    const SLOTS: usize;
    fn tys() -> Vec<Ty>;
    /// # Safety
    /// `p` must have room for `SLOTS` slots.
    unsafe fn write(self, p: *mut u64);
}

macro_rules! impl_args {
    ($( ($($t:ident $v:ident),*) ),*) => {$(
        impl<$($t: GoboTy),*> Args for ($($t,)*) {
            const SLOTS: usize = 0 $(+ $t::SLOTS)*;
            fn tys() -> Vec<Ty> { vec![$($t::TY),*] }
            #[inline(always)]
            #[allow(unused_assignments, unused_mut, unused_variables)]
            unsafe fn write(self, p: *mut u64) {
                let ($($v,)*) = self;
                let mut off = 0usize;
                $( unsafe { $v.write(p.add(off)) }; off += $t::SLOTS; )*
            }
        }
    )*};
}
impl_args!((), (A a), (A a, B b), (A a, B b, C c), (A a, B b, C c, D d), (A a, B b, C c, D d, E e));

/// One host function: its Gobo signature and the generated trampoline.
#[derive(Clone)]
pub struct HostFnDesc {
    pub name: &'static str,
    pub params: Vec<Ty>,
    pub ret: Ty,
    pub func: HostFn,
}

/// A set of host functions for one context type `C`.
pub struct Module<C> {
    pub name: &'static str,
    pub fns: Vec<HostFnDesc>,
    _c: PhantomData<fn(&mut C)>,
}
impl<C> Module<C> {
    pub fn new(name: &'static str, fns: Vec<HostFnDesc>) -> Module<C> {
        Module {
            name,
            fns,
            _c: PhantomData,
        }
    }
}

#[derive(Debug)]
pub enum LoadError {
    Compile(Vec<Diagnostic>),
    Vm(VmError),
}
impl LoadError {
    pub fn render(&self, file: &str, src: &str) -> String {
        match self {
            LoadError::Compile(d) => gobo_core::render_diagnostics(file, src, d),
            LoadError::Vm(e) => e.to_string(),
        }
    }
}
impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Compile(d) => write!(
                f,
                "{} compile error(s): {}",
                d.len(),
                d.first().map_or("", |d| &d.message)
            ),
            LoadError::Vm(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for LoadError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigError(pub String);
impl std::fmt::Display for SigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SigError {}

/// A compiled function checked against the Rust signature `A -> R`. `Copy`, immutable.
pub struct ScriptFn<A, R> {
    id: u32,
    _m: PhantomData<fn(A) -> R>,
}
impl<A, R> Clone for ScriptFn<A, R> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<A, R> Copy for ScriptFn<A, R> {}
impl<A, R> ScriptFn<A, R> {
    pub fn id(&self) -> u32 {
        self.id
    }
}

/// Builds runtimes for context type `C`.
pub struct Engine<C> {
    fns: Vec<HostFnDesc>,
    limits: Limits,
    dispatch: Dispatch,
    _c: PhantomData<fn(&mut C)>,
}

impl<C> Default for Engine<C> {
    fn default() -> Self {
        Engine::new()
    }
}

impl<C> Engine<C> {
    pub fn new() -> Engine<C> {
        Engine {
            fns: Vec::new(),
            limits: Limits::default(),
            dispatch: Dispatch::Match,
            _c: PhantomData,
        }
    }
    pub fn module(mut self, m: Module<C>) -> Engine<C> {
        self.fns.extend(m.fns);
        self
    }
    pub fn limits(mut self, l: Limits) -> Engine<C> {
        self.limits = l;
        self
    }
    pub fn dispatch(mut self, d: Dispatch) -> Engine<C> {
        self.dispatch = d;
        self
    }

    /// Compile, verify and instantiate a VM for `src`.
    pub fn load(&self, src: &str) -> Result<Runtime<C>, LoadError> {
        let sigs: Vec<HostSig> = self
            .fns
            .iter()
            .map(|f| HostSig {
                name: f.name.to_string(),
                params: f.params.clone(),
                ret: f.ret,
            })
            .collect();
        let prog: Program = gobo_core::compile_source(src, &sigs).map_err(LoadError::Compile)?;
        let mut vm = Vm::new(
            Arc::new(prog),
            self.fns.iter().map(|f| f.func).collect(),
            self.limits,
        )
        .map_err(LoadError::Vm)?;
        vm.set_dispatch(self.dispatch);
        Ok(Runtime {
            vm,
            _c: PhantomData,
        })
    }
}

/// A VM bound to the context type `C`. Single-threaded; one per gameplay world.
pub struct Runtime<C> {
    vm: Vm,
    _c: PhantomData<fn(&mut C)>,
}

impl<C> Runtime<C> {
    pub fn vm(&self) -> &Vm {
        &self.vm
    }
    pub fn vm_mut(&mut self) -> &mut Vm {
        &mut self.vm
    }

    /// Look up `name` and check that it has exactly the Rust signature `A -> R`.
    pub fn func<A: Args, R: GoboTy>(&self, name: &str) -> Result<ScriptFn<A, R>, SigError> {
        let prog = self.vm.program();
        let id = prog
            .func_index(name)
            .ok_or_else(|| SigError(format!("no function `{name}`")))?;
        let f = &prog.funcs[id as usize];
        let ok = f.param_tys == A::tys() && f.ret_ty == R::TY;
        if !ok {
            return Err(SigError(format!(
                "`{name}` has Gobo signature {:?} -> {:?}, but Rust asked for {:?} -> {:?}",
                f.param_tys,
                f.ret_ty,
                A::tys(),
                R::TY
            )));
        }
        Ok(ScriptFn {
            id,
            _m: PhantomData,
        })
    }

    /// Call a typed function. `ctx` is borrowed for the duration of the call (host functions get
    /// it as `&mut C`).
    #[inline]
    pub fn call<A: Args, R: GoboTy>(
        &mut self,
        ctx: &mut C,
        f: ScriptFn<A, R>,
        args: A,
    ) -> Result<R, ScriptError> {
        let mut buf = [0u64; 16];
        debug_assert!(A::SLOTS <= 16 && R::SLOTS <= 16);
        unsafe {
            args.write(buf.as_mut_ptr());
            let mut ret = [0u64; 16];
            self.vm.call(
                ctx as *mut C as *mut (),
                f.id,
                &buf[..A::SLOTS],
                &mut ret[..R::SLOTS],
            )?;
            Ok(R::read(ret.as_ptr()))
        }
    }

    /// Run `f` for every `stride`-slot instance in `data` in one VM entry (see [`Vm::call_batch`]).
    pub fn call_batch(
        &mut self,
        ctx: &mut C,
        func: u32,
        data: &mut [u64],
        stride: usize,
        extra: &[u64],
    ) -> Result<(), ScriptError> {
        unsafe {
            self.vm
                .call_batch(ctx as *mut C as *mut (), func, data, stride, extra)
        }
    }
}
