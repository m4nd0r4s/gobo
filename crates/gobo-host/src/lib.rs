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
use gobo_core::ty::Ty;
use gobo_core::vm::{HostEntry, HostFn, RowsInFn, RowsOutFn, ValuesHostFn, Vm, VmError};
use gobo_syntax::Diagnostic;
use std::marker::PhantomData;
use std::sync::Arc;

pub mod stubs;

pub use gobo_core;
pub use gobo_core::schema::Value;
pub use gobo_core::vm::{Dispatch, Limits, ScriptError, Trap};
pub use gobo_host_macros::{GoboData, module};

// the macro expands to `::gobo_host::...`, also inside this crate's own tests
extern crate self as gobo;
extern crate self as gobo_host;

/// A Rust type that crosses the boundary as a run of prim slots (the fast, raw mode).
pub trait GoboTy: Sized {
    const TY: Ty;
    /// The Gobo spelling of the type, for the `.goboi` interface.
    const GOBO: &'static str;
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
    const GOBO: &'static str = "int";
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
    const GOBO: &'static str = "float";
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
    const GOBO: &'static str = "bool";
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
    const GOBO: &'static str = "()";
    const SLOTS: usize = 0;
    #[inline(always)]
    unsafe fn read(_: *const u64) {}
    #[inline(always)]
    unsafe fn write(self, _: *mut u64) {}
}

/// A host entity handle (Bevy's `Entity` as its 64-bit value): one prim slot, `Entity` in Gobo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct EntityId(pub u64);
impl GoboTy for EntityId {
    const TY: Ty = Ty::Entity;
    const GOBO: &'static str = "Entity";
    const SLOTS: usize = 1;
    #[inline(always)]
    unsafe fn read(p: *const u64) -> EntityId {
        unsafe { EntityId(*p) }
    }
    #[inline(always)]
    unsafe fn write(self, p: *mut u64) {
        unsafe { *p = self.0 }
    }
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
    const GOBO: &'static str = "Vec3";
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

/// A Rust struct that crosses into Gobo as a run of VM slots, written by
/// `#[derive(GoboData)]`: the fast path for hot components (`to_words` and `apply_words` are a few
/// nanoseconds, no reflection) and the source of the type's `.goboi` declaration.
pub trait GoboData {
    /// The Gobo name of the type.
    const NAME: &'static str;
    /// The module scripts import the type from (`use volley::Pad`): the name of the crate that
    /// declares it, unless `#[gobo(module = "..")]` says otherwise; empty means no module (the type
    /// is in scope without a `use`).
    const MODULE: &'static str = "";
    /// The number of VM slots the value takes.
    const SLOTS: usize;
    /// The `.goboi` declaration of this type (types it holds come first).
    fn goboi() -> String;
    /// Write the value as `SLOTS` words.
    fn to_words(&self, out: &mut [u64]);
    /// Read the value from `SLOTS` words.
    fn apply_words(&mut self, w: &[u64]);
}

/// Word-level helpers the `GoboData` derive calls for math types.
pub mod codec {
    /// `Vec3` in the VM's layout: `x | y << 32`, then `z` (all `f32`).
    #[inline(always)]
    pub fn write_vec3(v: [f32; 3], out: &mut [u64]) {
        out[0] = v[0].to_bits() as u64 | (v[1].to_bits() as u64) << 32;
        out[1] = v[2].to_bits() as u64;
    }
    #[inline(always)]
    pub fn read_vec3(w: &[u64]) -> [f32; 3] {
        [
            f32::from_bits(w[0] as u32),
            f32::from_bits((w[0] >> 32) as u32),
            f32::from_bits(w[1] as u32),
        ]
    }
    /// `Quat` (a prelude struct of four floats): four `f64` words, x y z w.
    #[inline(always)]
    pub fn write_quat(q: [f32; 4], out: &mut [u64]) {
        for (o, c) in out.iter_mut().zip(q) {
            *o = (c as f64).to_bits();
        }
    }
    #[inline(always)]
    pub fn read_quat(w: &[u64]) -> [f32; 4] {
        [
            f64::from_bits(w[0]) as f32,
            f64::from_bits(w[1]) as f32,
            f64::from_bits(w[2]) as f32,
            f64::from_bits(w[3]) as f32,
        ]
    }
}

/// A Rust type that crosses the boundary as a [`Value`]: strings, lists, options, and the
/// dynamic `Value` itself (a struct, `data` or enum whose Gobo type the interface declares).
pub trait GoboValue: Sized {
    /// The Gobo spelling of the type (`"any"` for [`Value`]: give the signature explicitly with
    /// `#[gobo(sig = "(..) -> ..")]`).
    fn gobo_name() -> String;
    fn from_value(v: &Value) -> Result<Self, String>;
    fn to_value(self) -> Value;
}

fn mismatch<T>(want: &str, got: &Value) -> Result<T, String> {
    Err(format!("expected {want}, got {}", got.display()))
}

impl GoboValue for i64 {
    fn gobo_name() -> String {
        "int".to_string()
    }
    fn from_value(v: &Value) -> Result<i64, String> {
        v.as_i64().map_or_else(|| mismatch("an int", v), Ok)
    }
    fn to_value(self) -> Value {
        Value::Int(self)
    }
}
impl GoboValue for f64 {
    fn gobo_name() -> String {
        "float".to_string()
    }
    fn from_value(v: &Value) -> Result<f64, String> {
        v.as_f64().map_or_else(|| mismatch("a float", v), Ok)
    }
    fn to_value(self) -> Value {
        Value::Float(self)
    }
}
impl GoboValue for bool {
    fn gobo_name() -> String {
        "bool".to_string()
    }
    fn from_value(v: &Value) -> Result<bool, String> {
        v.as_bool().map_or_else(|| mismatch("a bool", v), Ok)
    }
    fn to_value(self) -> Value {
        Value::Bool(self)
    }
}
impl GoboValue for () {
    fn gobo_name() -> String {
        "()".to_string()
    }
    fn from_value(_: &Value) -> Result<(), String> {
        Ok(())
    }
    fn to_value(self) -> Value {
        Value::Tuple(vec![])
    }
}
impl GoboValue for String {
    fn gobo_name() -> String {
        "string".to_string()
    }
    fn from_value(v: &Value) -> Result<String, String> {
        v.as_str()
            .map(str::to_string)
            .map_or_else(|| mismatch("a string", v), Ok)
    }
    fn to_value(self) -> Value {
        Value::Str(self)
    }
}
impl GoboValue for EntityId {
    fn gobo_name() -> String {
        "Entity".to_string()
    }
    fn from_value(v: &Value) -> Result<EntityId, String> {
        v.as_i64()
            .map(|i| EntityId(i as u64))
            .map_or_else(|| mismatch("an Entity", v), Ok)
    }
    fn to_value(self) -> Value {
        Value::Int(self.0 as i64)
    }
}
impl GoboValue for Vec3 {
    fn gobo_name() -> String {
        "Vec3".to_string()
    }
    fn from_value(v: &Value) -> Result<Vec3, String> {
        match v {
            Value::Vec(c) if c.len() == 3 => Ok(Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32)),
            other => mismatch("a Vec3", other),
        }
    }
    fn to_value(self) -> Value {
        Value::Vec(vec![self.x as f64, self.y as f64, self.z as f64])
    }
}
impl GoboValue for Value {
    fn gobo_name() -> String {
        "any".to_string()
    }
    fn from_value(v: &Value) -> Result<Value, String> {
        Ok(v.clone())
    }
    fn to_value(self) -> Value {
        self
    }
}
impl<T: GoboValue> GoboValue for Vec<T> {
    // the list spelling is built by `gobo_list_type` where a name is needed
    fn gobo_name() -> String {
        format!("[{}]", T::gobo_name())
    }
    fn from_value(v: &Value) -> Result<Vec<T>, String> {
        match v {
            Value::List(xs) => xs.iter().map(T::from_value).collect(),
            other => mismatch("a list", other),
        }
    }
    fn to_value(self) -> Value {
        Value::List(self.into_iter().map(T::to_value).collect())
    }
}
impl<T: GoboValue> GoboValue for Option<T> {
    fn gobo_name() -> String {
        format!("{}?", T::gobo_name())
    }
    fn from_value(v: &Value) -> Result<Option<T>, String> {
        match v {
            Value::None => Ok(None),
            Value::Some(x) => T::from_value(x).map(Some),
            other => T::from_value(other).map(Some),
        }
    }
    fn to_value(self) -> Value {
        match self {
            Some(x) => Value::Some(Box::new(x.to_value())),
            None => Value::None,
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

/// One host function: its name, its Gobo signature in `.goboi` syntax and the trampoline.
#[derive(Clone)]
pub struct HostFnDesc {
    pub name: &'static str,
    /// The `.goboi` declaration, without the `fn name`: `(a: float, b: string) -> bool`.
    pub signature: String,
    pub entry: HostEntry,
    /// The doc comment of the Rust function: written as `///` lines before the declaration in the
    /// interface, so the language server shows it on hover and in completion.
    pub doc: String,
}

impl HostFnDesc {
    /// A raw (fast, numeric) function.
    pub fn raw(name: &'static str, signature: String, func: HostFn) -> HostFnDesc {
        HostFnDesc {
            name,
            signature,
            entry: HostEntry::Raw(func),
            doc: String::new(),
        }
    }
    /// A value-mode function (strings, lists, structs, enums).
    pub fn values(name: &'static str, signature: String, func: ValuesHostFn) -> HostFnDesc {
        HostFnDesc {
            name,
            signature,
            entry: HostEntry::Values(func),
            doc: String::new(),
        }
    }
    /// The same function with a doc comment for the interface (`///` lines).
    pub fn with_doc(mut self, doc: impl Into<String>) -> HostFnDesc {
        self.doc = doc.into();
        self
    }
    /// The interface lines of this function: its doc comment, then `fn name(sig)`.
    pub fn goboi_decl(&self) -> String {
        let mut s = String::new();
        for l in self.doc.lines() {
            let l = l.trim();
            if l.is_empty() {
                s.push_str("///\n");
            } else {
                s.push_str(&format!("/// {l}\n"));
            }
        }
        s.push_str(&format!("fn {}{}\n", self.name, self.signature));
        s
    }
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

    /// The module's `.goboi` interface: what a host writes to a file for the editor (completion
    /// and type errors for the host's API) and what the compiler reads at load.
    pub fn goboi(&self) -> String {
        let mut s = format!("module {}\n", self.name);
        for f in &self.fns {
            s.push_str(&f.goboi_decl());
        }
        s
    }
}

#[derive(Debug)]
pub enum LoadError {
    Compile(Vec<Diagnostic>),
    Vm(VmError),
    /// The interface declares a host function the engine has no implementation for.
    MissingHost(String),
    /// A project (several files) does not compile: the diagnostics name their files.
    Project(gobo_core::ProjectError),
}
impl LoadError {
    pub fn render(&self, file: &str, src: &str) -> String {
        match self {
            LoadError::Compile(d) => gobo_core::render_diagnostics(file, src, d),
            LoadError::Vm(e) => e.to_string(),
            LoadError::MissingHost(n) => format!("no host function `{n}` is bound"),
            LoadError::Project(e) => e.render(),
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
            LoadError::MissingHost(n) => write!(f, "no host function `{n}` is bound"),
            LoadError::Project(e) => write!(
                f,
                "{} compile error(s): {}",
                e.diagnostics.len(),
                e.diagnostics.first().map_or("", |d| &d.message)
            ),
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
    /// `(module, function)`
    fns: Vec<(&'static str, HostFnDesc)>,
    /// Extra `.goboi` text: types and enums shared with scripts, hand-written signatures.
    interface: Vec<String>,
    limits: Limits,
    dispatch: Dispatch,
    /// The functions that fetch and write back the rows of script queries (`ecs$q::*`).
    rows: Option<(RowsOutFn, RowsInFn, RowsInFn)>,
    /// The function behind `ecs$q::rc_get_*` and `rc_set_*` (a behaviour's reference-counted
    /// fields, which cross as `Value`s).
    rc_values: Option<gobo_core::vm::ValuesHostFn>,
    /// Where `use asset "path" as name` finds the asset's schema (none: it is an error).
    assets: Option<Arc<dyn gobo_core::assets::AssetSchemaProvider>>,
    /// Where `print` and `log::*` go (a new sink for every runtime); none: the terminal.
    log_sink: Option<LogSinkFactory>,
    log_level: gobo_core::log::LogLevel,
    _c: PhantomData<fn(&mut C)>,
}

/// Makes the sink a new [`Runtime`] logs to.
pub type LogSinkFactory = Arc<dyn Fn() -> Box<dyn gobo_core::log::LogSink> + Send + Sync>;

impl<C> Default for Engine<C> {
    fn default() -> Self {
        Engine::new()
    }
}

impl<C> Engine<C> {
    pub fn new() -> Engine<C> {
        Engine {
            fns: Vec::new(),
            interface: Vec::new(),
            limits: Limits::default(),
            dispatch: Dispatch::Match,
            rows: None,
            rc_values: None,
            assets: None,
            log_sink: None,
            log_level: gobo_core::log::LogLevel::Info,
            _c: PhantomData,
        }
    }
    /// Where `print` and `log::*` of the scripts go: `make` is called for every runtime this engine
    /// builds. Without one they go to the terminal (`gobo_core::log::TerminalSink`).
    pub fn log_sink(
        mut self,
        make: impl Fn() -> Box<dyn gobo_core::log::LogSink> + Send + Sync + 'static,
    ) -> Engine<C> {
        self.log_sink = Some(Arc::new(make));
        self
    }
    /// The least severe `log::*` level that reaches the sink (default `Info`). A call below it does
    /// not even build its message.
    pub fn log_level(mut self, level: gobo_core::log::LogLevel) -> Engine<C> {
        self.log_level = level;
        self
    }
    /// Give scripts `use asset "path" as name`: the provider answers what each asset holds
    /// (`gobo_core::assets`). Prism's `prism_gobo` plugs its asset database in here.
    pub fn assets(mut self, p: Arc<dyn gobo_core::assets::AssetSchemaProvider>) -> Engine<C> {
        self.assets = Some(p);
        self
    }
    /// Bind the host functions the ECS vocabulary compiles to: `fetch` fills the rows of
    /// `query<..>` (and the entities of `removed<..>()`), `commit` receives the rows back, and
    /// `command` runs `trigger`, `send`, `insert` and `remove` (its first argument is the
    /// operation and the index of the type, see `gobo_core::ecs::OP_*`). Queries get their id as
    /// the first argument; all of them decide from the program's `EcsInfo` what to do.
    pub fn ecs_hooks(mut self, fetch: RowsOutFn, commit: RowsInFn, command: RowsInFn) -> Engine<C> {
        self.rows = Some((fetch, commit, command));
        self
    }
    /// Bind `ecs$q::rc_get_*` and `rc_set_*`: the first argument is the slot (the index in
    /// `EcsInfo::rc_slots`), the second the entity, the third (`set`) the new value; `get`
    /// returns the value.
    pub fn ecs_values(mut self, f: gobo_core::vm::ValuesHostFn) -> Engine<C> {
        self.rc_values = Some(f);
        self
    }
    /// Bind everything a host interface declares that this engine has not got (a function no module here implements, a type no text declares) to nothing: a function
    /// does nothing and gives the zero value of its result (`HostEntry::Zero`). A build with no window or sound uses it to run scripts written for the whole game.
    /// Call it after the modules and the interface texts. Returns the engine and what it stubbed.
    pub fn stub_rest(mut self, full_interface: &str) -> Engine<C> {
        let stubs = stubs::Stubs::read(full_interface);
        let mut have = String::new();
        for t in &self.interface {
            have.push_str(t);
            have.push('\n');
        }
        let (types, _) = stubs::declared(&have);
        let mut new_types = String::new();
        for t in stubs.types.iter().filter(|t| !types.contains(&t.name)) {
            new_types.push_str(&t.text);
        }
        if !new_types.is_empty() {
            self.interface.push(new_types);
        }
        for f in stubs.fns {
            if self
                .fns
                .iter()
                .any(|(m, g)| *m == f.module && g.name == f.name)
            {
                continue;
            }
            let module: &'static str = match self.fns.iter().find(|(m, _)| *m == f.module) {
                Some((m, _)) => m,
                None => stubs::intern(&f.module),
            };
            let desc = HostFnDesc {
                name: stubs::intern(&f.name),
                signature: f.signature,
                entry: HostEntry::Zero,
                doc: f.doc,
            };
            // next to the others of its module: `goboi()` prints a module once
            match self.fns.iter().rposition(|(m, _)| *m == module) {
                Some(i) => self.fns.insert(i + 1, (module, desc)),
                None => self.fns.push((module, desc)),
            }
        }
        self
    }
    /// How many functions of each module are stubs, for a start-up line.
    pub fn stubbed(&self) -> Vec<(&'static str, usize)> {
        let mut out: Vec<(&'static str, usize)> = Vec::new();
        for (m, f) in &self.fns {
            if matches!(f.entry, HostEntry::Zero) {
                match out.iter_mut().find(|(n, _)| n == m) {
                    Some((_, k)) => *k += 1,
                    None => out.push((m, 1)),
                }
            }
        }
        out
    }
    pub fn module(mut self, m: Module<C>) -> Engine<C> {
        let name = m.name;
        self.fns.extend(m.fns.into_iter().map(|f| (name, f)));
        self
    }
    /// Add `.goboi` text: `struct`, `data` and `enum` declarations the host's functions use, and
    /// signatures written by hand.
    pub fn interface(mut self, text: &str) -> Engine<C> {
        self.interface.push(text.to_string());
        self
    }
    /// The whole `.goboi` interface of this engine (what `load` compiles scripts against).
    pub fn goboi(&self) -> String {
        let mut s = String::new();
        for t in &self.interface {
            s.push_str(t);
            if !t.ends_with('\n') {
                s.push('\n');
            }
        }
        let mut current = "";
        for (m, f) in &self.fns {
            if *m != current {
                s.push_str(&format!("module {m}\n"));
                current = m;
            }
            s.push_str(&f.goboi_decl());
        }
        s
    }
    pub fn limits(mut self, l: Limits) -> Engine<C> {
        self.limits = l;
        self
    }
    pub fn dispatch(mut self, d: Dispatch) -> Engine<C> {
        self.dispatch = d;
        self
    }

    /// Compile `src` against this engine's interface: the checked tree (for the type table) and
    /// the program.
    pub fn compile(&self, src: &str) -> Result<(gobo_core::hir::Hir, Program), Vec<Diagnostic>> {
        let iface = self.goboi();
        let hir =
            gobo_core::check_source_assets(src, Some(&iface), &[], true, self.assets.as_deref())?;
        let prog = gobo_core::compile::compile_with(&hir, gobo_core::compile::Options::default())?;
        Ok((hir, prog))
    }

    /// Compile a project (the `.gobo` files of a script root, one module each) against this
    /// engine's interface: the checked tree, the program and the source map for its diagnostics.
    pub fn compile_project(
        &self,
        sources: &[gobo_core::project::ProjectSource],
    ) -> Result<(gobo_core::hir::Hir, Program, gobo_syntax::SourceMap), gobo_core::ProjectError>
    {
        let iface = self.goboi();
        let (hir, map) =
            gobo_core::check_project(sources, Some(&iface), &[], true, self.assets.as_deref())?;
        match gobo_core::compile::compile_with(&hir, gobo_core::compile::Options::default()) {
            Ok(prog) => Ok((hir, prog, map)),
            Err(diagnostics) => Err(gobo_core::ProjectError { map, diagnostics }),
        }
    }

    /// As [`Engine::load_file`] for a project: log records and traps name the file they are in.
    pub fn load_project(
        &self,
        sources: &[gobo_core::project::ProjectSource],
    ) -> Result<Runtime<C>, LoadError> {
        let (_, prog, map) = self.compile_project(sources).map_err(LoadError::Project)?;
        let mut rt = self.instantiate(prog)?;
        rt.vm.set_source_map(Arc::new(map));
        Ok(rt)
    }

    /// Compile, verify and instantiate a VM for `src`.
    pub fn load(&self, src: &str) -> Result<Runtime<C>, LoadError> {
        self.load_file("", src)
    }

    /// As [`Engine::load`], telling the runtime the script's file name: log records carry it (with
    /// the line and column of the call).
    pub fn load_file(&self, file: &str, src: &str) -> Result<Runtime<C>, LoadError> {
        let (_, prog) = self.compile(src).map_err(LoadError::Compile)?;
        let mut rt = self.instantiate(prog)?;
        rt.vm.set_source(file, src);
        Ok(rt)
    }

    /// Bind the host functions a compiled program imports and build its VM.
    pub fn instantiate(&self, prog: Program) -> Result<Runtime<C>, LoadError> {
        // bind the host functions the program imports, by qualified name
        let mut entries = Vec::new();
        for sig in &prog.host {
            if let Some(local) = sig.name.strip_prefix("ecs$q::") {
                if local.starts_with("rc_") {
                    let Some(f) = self.rc_values else {
                        return Err(LoadError::MissingHost(sig.name.clone()));
                    };
                    entries.push(HostEntry::Values(f));
                    continue;
                }
                let Some((fetch, commit, command)) = self.rows else {
                    return Err(LoadError::MissingHost(sig.name.clone()));
                };
                entries.push(if local.starts_with("commit_") {
                    HostEntry::RowsIn(commit)
                } else if local.starts_with("cmd_") {
                    HostEntry::RowsIn(command)
                } else {
                    HostEntry::RowsOut(fetch)
                });
                continue;
            }
            let found = self.fns.iter().find(|(m, f)| {
                format!("{m}::{}", f.name) == sig.name || (m.is_empty() && f.name == sig.name)
            });
            match found {
                Some((_, f)) => entries.push(f.entry),
                None => return Err(LoadError::MissingHost(sig.name.clone())),
            }
        }
        let mut vm = Vm::with_host(Arc::new(prog), entries, self.limits).map_err(LoadError::Vm)?;
        vm.set_dispatch(self.dispatch);
        vm.set_log_level(self.log_level);
        if let Some(make) = &self.log_sink {
            vm.set_log_sink(make());
        }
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
            .resolve_fn(name)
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

    /// Call a script function with [`Value`] arguments and read its result as a [`Value`]:
    /// strings, lists, structs and enums can cross. `ctx` is borrowed for the call.
    pub fn call_values(
        &mut self,
        ctx: &mut C,
        func: u32,
        args: &[Value],
    ) -> Result<Value, ScriptError> {
        unsafe { self.vm.call_values(ctx as *mut C as *mut (), func, args) }
    }

    /// As [`Runtime::call_batch`], but a trap in one instance does not stop the others (see
    /// [`Vm::call_batch_isolated`]): `on_trap(index, error)` is told, the instance keeps its
    /// state from before the hook, and `skip[i]` leaves instance `i` alone.
    #[allow(clippy::too_many_arguments)]
    pub fn call_batch_isolated(
        &mut self,
        ctx: &mut C,
        func: u32,
        data: &mut [u64],
        stride: usize,
        extra: &[u64],
        skip: &[bool],
        before: &mut dyn FnMut(usize),
        on_trap: &mut dyn FnMut(usize, ScriptError),
    ) -> Result<usize, ScriptError> {
        unsafe {
            self.vm.call_batch_isolated(
                ctx as *mut C as *mut (),
                func,
                data,
                stride,
                extra,
                skip,
                before,
                on_trap,
            )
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
