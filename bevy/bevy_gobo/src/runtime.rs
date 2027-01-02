//! The runtime: behaviours as dynamic Bevy components over a dense arena, the script stage, hot
//! reload with state and the scene round trip of exports.
use crate::codec::{ComponentCodec, ScriptCodec};
use crate::columns::Columns;
use crate::host::*;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::{ComponentCloneBehavior, ComponentDescriptor, ComponentId, StorageType};
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use gobo::{Dispatch, Engine, Limits, Runtime};
use gobo_core::bytecode::Program;
use gobo_core::ecs::{BehaviourInfo, HookKind, ReloadPolicy};
use gobo_core::project::ProjectSource;
use gobo_core::schema::{FieldDesc, TypeRef, TypeTable, Value};
use gobo_core::syntax::SourceMap;
use gobo_core::ty::Ty;
use gobo_core::vm::{ScriptError, TaskHost, Wait};
use std::collections::HashMap;
use std::sync::Arc;
// `std::time::Instant` panics on the web; Bevy's works everywhere
use bevy::platform::time::Instant;

/// The component a behaviour type is stored as: a generational handle into the arena.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Handle {
    pub slot: u32,
    pub gen_: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Added; `on enable` and `on start` run at the next stage.
    Pending,
    Active,
    Disabled,
    /// A hook trapped: the behaviour stops running until it is resumed or reloaded.
    Faulted,
}

/// What went wrong, for the editor's Problems panel.
#[derive(Clone, Debug)]
pub struct Problem {
    pub kind: ProblemKind,
    /// The behaviour or system.
    pub subject: String,
    pub entity: Option<Entity>,
    pub hook: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    /// A hook trapped: that behaviour is disabled, the rest keep running.
    BehaviourFault,
    SystemFault,
    /// A reload was rejected: the old version keeps running.
    Reload,
}

// ---- layout -----------------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct FieldRt {
    pub name: String,
    pub ty: Ty,
    pub tyref: TypeRef,
    pub off: usize,
    pub w: usize,
    pub export: bool,
    pub default: Vec<u64>,
    pub was: Option<String>,
}

pub(crate) struct SlotEntry {
    pub dense: u32,
    pub gen_: u32,
    pub live: bool,
}

/// The instances of one behaviour type, dense: a hook runs the whole array in one VM entry.
pub(crate) struct Arena {
    pub stride: usize,
    pub layout: Vec<FieldRt>,
    pub data: Vec<u64>,
    pub slot_of: Vec<u32>,
    pub entities: Vec<Entity>,
    pub state: Vec<State>,
    pub skip: Vec<bool>,
    pub slots: Vec<SlotEntry>,
    pub free: Vec<u32>,
    pub by_entity: HashMap<Entity, u32>,
    pub pending: Vec<u32>,
    pub req_snap: Vec<u64>,
    pub req_words: usize,
}

impl Arena {
    fn new(layout: Vec<FieldRt>, stride: usize, req_words: usize) -> Arena {
        Arena {
            stride,
            layout,
            data: Vec::new(),
            slot_of: Vec::new(),
            entities: Vec::new(),
            state: Vec::new(),
            skip: Vec::new(),
            slots: Vec::new(),
            free: Vec::new(),
            by_entity: HashMap::new(),
            pending: Vec::new(),
            req_snap: Vec::new(),
            req_words,
        }
    }
    pub(crate) fn len(&self) -> usize {
        self.slot_of.len()
    }
    fn alloc(&mut self, e: Entity, words: &[u64]) -> Handle {
        let dense = self.slot_of.len() as u32;
        let slot = match self.free.pop() {
            Some(s) => s,
            None => {
                self.slots.push(SlotEntry {
                    dense: 0,
                    gen_: 0,
                    live: false,
                });
                self.slots.len() as u32 - 1
            }
        };
        let s = &mut self.slots[slot as usize];
        s.dense = dense;
        s.live = true;
        s.gen_ += 1;
        let gen_ = s.gen_;
        self.data.extend_from_slice(words);
        self.slot_of.push(slot);
        self.entities.push(e);
        self.state.push(State::Pending);
        self.skip.push(true);
        self.by_entity.insert(e, slot);
        self.pending.push(slot);
        Handle { slot, gen_ }
    }
    pub(crate) fn dense(&self, h: Handle) -> Option<usize> {
        let s = self.slots.get(h.slot as usize)?;
        (s.live && s.gen_ == h.gen_).then_some(s.dense as usize)
    }
    pub(crate) fn dense_of_entity(&self, e: Entity) -> Option<usize> {
        self.by_entity
            .get(&e)
            .map(|&s| self.slots[s as usize].dense as usize)
    }
    /// Remove an instance (swap-remove: the last one takes its place, its handle stays valid
    /// because handles name slots, not positions). Returns its words, entity and state.
    fn free(&mut self, h: Handle) -> Option<(Vec<u64>, Entity, State)> {
        let d = self.dense(h)?;
        let last = self.slot_of.len() - 1;
        let words = self.data[d * self.stride..(d + 1) * self.stride].to_vec();
        let (e, st) = (self.entities[d], self.state[d]);
        if d != last {
            self.data.copy_within(
                last * self.stride..(last + 1) * self.stride,
                d * self.stride,
            );
            let moved = self.slot_of[last];
            self.slots[moved as usize].dense = d as u32;
            self.slot_of[d] = moved;
            self.entities[d] = self.entities[last];
            self.state[d] = self.state[last];
            self.skip[d] = self.skip[last];
        }
        self.data.truncate(last * self.stride);
        self.slot_of.pop();
        self.entities.pop();
        self.state.pop();
        self.skip.pop();
        let s = &mut self.slots[h.slot as usize];
        s.live = false;
        self.free.push(h.slot);
        if self.by_entity.get(&e) == Some(&h.slot) {
            self.by_entity.remove(&e);
        }
        self.pending.retain(|&p| p != h.slot);
        Some((words, e, st))
    }
    fn set_state(&mut self, d: usize, st: State) {
        self.state[d] = st;
        self.skip[d] = st != State::Active;
    }
}

struct Req {
    codec: Arc<dyn ComponentCodec>,
    cid: ComponentId,
    off: usize,
    w: usize,
}

struct ChangeRt {
    func: u32,
    codec: Arc<dyn ComponentCodec>,
    cid: ComponentId,
    /// Offset of the `Entity` field naming the watched entity (`None`: the behaviour's own).
    of_off: Option<usize>,
    last_run: Tick,
}

#[derive(Default)]
struct Hooks {
    start: Option<u32>,
    update: Option<u32>,
    fixed_update: Option<u32>,
    late_update: Option<u32>,
    enable: Option<u32>,
    disable: Option<u32>,
    destroy: Option<u32>,
    reload: Option<u32>,
    edit: Option<u32>,
    events: Vec<(usize, u32)>,
    messages: Vec<(usize, u32)>,
    changes: Vec<ChangeRt>,
    /// The `coro` methods.
    coros: Vec<CoroRt>,
}

/// A `coro` method of a behaviour, as the runtime starts and reloads it.
#[derive(Clone)]
struct CoroRt {
    name: String,
    func: u32,
    auto: bool,
    reload: ReloadPolicy,
}

pub(crate) struct BType {
    name: String,
    info: BehaviourInfo,
    stride: usize,
    fields: Vec<FieldRt>,
    defaults: Vec<u64>,
    req: Vec<Req>,
    hooks: Hooks,
    /// The reference-counted fields (kept outside the flat instance, see `RcStore`).
    rc: Vec<RcField>,
}

/// The value a field of this type has when nothing says otherwise.
fn zero_value(t: &TypeRef) -> Value {
    match t {
        TypeRef::String => Value::Str(String::new()),
        TypeRef::List(_) => Value::List(Vec::new()),
        TypeRef::Map(..) => Value::Map(Vec::new()),
        TypeRef::Set(_) => Value::Set(Vec::new()),
        TypeRef::Curve => Value::Curve(Vec::new()),
        TypeRef::Gradient => Value::Gradient(Vec::new()),
        _ => Value::None,
    }
}

struct SysRt {
    name: String,
    func: u32,
    dt: bool,
    schedule: usize,
    faulted: bool,
    last_run: Tick,
}

const SCHEDULES: [&str; 6] = [
    "First",
    "PreUpdate",
    "Update",
    "PostUpdate",
    "FixedUpdate",
    "Last",
];

/// The path a lone script's diagnostics and traps name.
const SINGLE_PATH: &str = "scripts.gobo";

struct Loaded {
    /// The files again, as given (a project's evaluations compile against them).
    sources: Vec<ProjectSource>,
    /// The script's files (one file for a lone script): what a trap or a stack names.
    src: Arc<SourceMap>,
    rt: Runtime<HostCtx>,
    prog: Arc<Program>,
    table: TypeTable,
    btypes: Vec<BType>,
    systems: Vec<SysRt>,
    q: Box<QState>,
    /// `(function, test name)` of every `@test` and `test \"..\"` of the script.
    tests: Vec<(String, String)>,
}

struct Dead {
    behaviour: String,
    words: Vec<u64>,
}

/// A reload of the scripts, as the editor shows it: what was kept, migrated, defaulted or dropped.
#[derive(Clone, Debug, Default)]
pub struct ReloadReport {
    pub ms: f64,
    /// Behaviour types and live instances of the new version.
    pub behaviours: usize,
    pub instances: usize,
    pub systems: usize,
    /// `(behaviour, field, from, to)`: a value converted to a new type.
    pub fields_migrated: Vec<(String, String, String, String)>,
    /// `(behaviour, field)`: a new field that took its default.
    pub defaults_applied: Vec<(String, String)>,
    /// `(behaviour, old name, new name)`: renamed through `@was`.
    pub renamed: Vec<(String, String, String)>,
    /// `(behaviour, field)`: a field no longer in the script (its value is dropped).
    pub dropped: Vec<(String, String)>,
    /// Behaviours that are gone: `(name, instances)`.
    pub removed_behaviours: Vec<(String, usize)>,
    /// `(behaviour, export, instances)`: an `export` whose default changed; the instances that still
    /// held the old default took the new one (a value someone set keeps its value).
    pub exports_updated: Vec<(String, String, usize)>,
    /// How many instances ran `on reload`.
    pub reload_hooks: usize,
    /// Coroutine tasks. A suspended task's frames are the bytecode of the version it started on
    /// (nothing patches a suspended frame), so none are `kept` on the new code: `restart`
    /// starts the new function again from the top, `abort` cancels, and `finish` leaves the
    /// task running to its end on the old code (`tasks_finished_on_old_code`).
    pub tasks_kept: usize,
    pub tasks_restarted: usize,
    /// `Behaviour::coro` of every task a reload cancelled (policy `abort`, or a `finish` task
    /// whose behaviour changed layout, or whose coroutine is gone).
    pub tasks_aborted: Vec<String>,
    pub tasks_finished_on_old_code: usize,
    /// Why the reload was refused (the old version keeps running).
    pub rejected: Option<String>,
    pub warnings: Vec<String>,
}

impl ReloadReport {
    /// The typed report as RON (what the Studio's toast and list read).
    pub fn to_ron(&self) -> String {
        let q = |s: &str| format!("{s:?}");
        let list = |v: &[(String, String)]| {
            v.iter()
                .map(|(a, b)| format!("({}, {})", q(a), q(b)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let migrated = self
            .fields_migrated
            .iter()
            .map(|(a, b, c, d)| format!("({}, {}, {}, {})", q(a), q(b), q(c), q(d)))
            .collect::<Vec<_>>()
            .join(", ");
        let renamed = self
            .renamed
            .iter()
            .map(|(a, b, c)| format!("({}, {}, {})", q(a), q(b), q(c)))
            .collect::<Vec<_>>()
            .join(", ");
        let removed = self
            .removed_behaviours
            .iter()
            .map(|(a, n)| format!("({}, {n})", q(a)))
            .collect::<Vec<_>>()
            .join(", ");
        let warnings = self
            .warnings
            .iter()
            .map(|w| q(w))
            .collect::<Vec<_>>()
            .join(", ");
        let updated = self
            .exports_updated
            .iter()
            .map(|(a, b, n)| format!("({}, {}, {n})", q(a), q(b)))
            .collect::<Vec<_>>()
            .join(", ");
        let aborted = self
            .tasks_aborted
            .iter()
            .map(|w| q(w))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "( ms: {:.1}, behaviours: {}, instances: {}, systems: {},\n  fields_migrated: [{migrated}], defaults_applied: [{}], exports_updated: [{updated}],\n  renamed: [{renamed}], dropped: [{}], removed_behaviours: [{removed}],\n  reload_hooks: {},\n  tasks: ( kept: {}, restarted: {}, aborted: [{aborted}], finished_on_old_code: {} ),\n  rejected: {}, warnings: [{warnings}] )",
            self.ms,
            self.behaviours,
            self.instances,
            self.systems,
            list(&self.defaults_applied),
            list(&self.dropped),
            self.reload_hooks,
            self.tasks_kept,
            self.tasks_restarted,
            self.tasks_finished_on_old_code,
            match &self.rejected {
                Some(r) => format!("Some({})", q(r)),
                None => "None".to_string(),
            },
        )
    }
}

impl std::fmt::Display for ReloadReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(r) = &self.rejected {
            return write!(f, "reload rejected: {r}");
        }
        write!(
            f,
            "reloaded · {} behaviours · {} instances · {} systems · {} fields migrated · {} defaults · {} dropped",
            self.behaviours,
            self.instances,
            self.systems,
            self.fields_migrated.len() + self.renamed.len(),
            self.defaults_applied.len(),
            self.dropped.len(),
        )?;
        if !self.exports_updated.is_empty() {
            write!(
                f,
                " · {} export defaults changed ({})",
                self.exports_updated.len(),
                self.exports_updated
                    .iter()
                    .map(|(b, x, n)| format!("{b}.{x}: {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )?;
        }
        let t = self.tasks_restarted + self.tasks_aborted.len() + self.tasks_finished_on_old_code;
        if t > 0 {
            write!(
                f,
                " · {} tasks restarted · {} aborted · {} finishing on old code",
                self.tasks_restarted,
                self.tasks_aborted.len(),
                self.tasks_finished_on_old_code
            )?;
        }
        write!(f, " · {:.1} ms", self.ms)
    }
}

/// Writes the words of a message into Bevy's `Messages<M>`; returns the message's id.
pub(crate) type MsgWriter = Arc<dyn Fn(&mut World, &[u64]) -> usize + Send + Sync>;

/// An event from outside the scripts, waiting for the next stage.
pub(crate) struct ExtEvent {
    name: String,
    target: Entity,
    cause: Option<Entity>,
    words: Vec<u64>,
    /// Another process sent it: it is not relayed again.
    received: bool,
}

/// The scripting runtime: one VM for gameplay, the behaviour arenas, the problems. A Bevy
/// resource; the script stage takes it out of the world while a script runs.
#[derive(Resource)]
pub struct GoboRuntime {
    loaded: Option<Loaded>,
    arenas: HashMap<String, Arena>,
    codecs: Vec<Arc<dyn ComponentCodec>>,
    codec_ix: HashMap<String, usize>,
    /// Names of the codecs the host registered (their `.goboi` is part of the interface).
    host_codecs: Vec<String>,
    extra_interface: String,
    /// The host interface of the whole game (its `.goboi`), when this build implements only part of it: what it has not got is stubbed (see `stub_rest`).
    stub_interface: Option<String>,
    /// Named parts of the interface a host regenerates while the game runs (the widget ids of the UI
    /// documents): see [`GoboRuntime::set_interface_part`].
    interface_parts: std::collections::BTreeMap<String, String>,
    extra_modules: Vec<(&'static str, Vec<gobo::HostFnDesc>)>,
    behaviour_cids: HashMap<String, ComponentId>,
    by_component: HashMap<ComponentId, String>,
    /// A number for each behaviour type, stable across reloads: it names the owner of a task.
    type_ids: HashMap<String, u16>,
    type_names: HashMap<u16, String>,
    /// Earlier versions of the script that still have tasks finishing on their old code.
    retired: Vec<Loaded>,
    script_comps: HashMap<String, (ComponentId, Vec<String>)>,
    pending_reloads: Vec<Vec<ProjectSource>>,
    pending_blobs: HashMap<(Entity, String), Vec<u64>>,
    /// The values of the reference-counted fields a scene blob set, until the instance is added.
    pending_rc: HashMap<(Entity, String), Vec<Value>>,
    /// The reference-counted fields of behaviours, one value per instance (`.44`).
    rc: Box<RcStore>,
    graveyard: Vec<Dead>,
    toggles: Vec<(String, u32, bool)>,
    /// Events Rust code sent to scripts.
    pub(crate) ext_events: Vec<ExtEvent>,
    /// Messages Rust wrote that scripts have not seen yet: `(message name, words)`.
    pub(crate) ext_messages: Vec<(String, Vec<u64>)>,
    /// How a script's `send(M { .. })` of a Rust-registered message type reaches Bevy: writes it
    /// into `Messages<M>` and returns the id it got (so the reader does not hand it back).
    pub(crate) msg_writers: HashMap<String, MsgWriter>,
    pub(crate) own_msgs: std::collections::HashSet<(String, usize)>,
    scene_ids: HashMap<String, Entity>,
    pub problems: Vec<Problem>,
    pub last_report: Option<ReloadReport>,
    pub limits: Limits,
    pub dispatch: Dispatch,
    /// A fixed `dt` for tests and replays (otherwise `Time`, or 1/60 without it).
    pub dt_override: Option<f64>,
    pub fixed_dt: f64,
    elapsed: f64,
    /// Where `print` and `log::*` go (see [`crate::LogRouter`]).
    pub(crate) log: Arc<crate::log::LogRouter>,
    /// The level `log::*` must reach, or `None`: whatever `tracing` currently enables.
    log_level: Option<gobo_core::log::LogLevel>,
    /// The file name records carry (`[info scripts.gobo:17]`, the `script` field).
    script_name: String,
    /// Counts the scripts loaded so far (the debugger refreshes its snapshot when it changes).
    pub(crate) generation: u64,
    /// Root tasks (owner 0: tests) that trapped: message and 1-based location.
    pub root_traps: Vec<(String, Option<(u32, u32)>)>,
}

impl Default for GoboRuntime {
    fn default() -> GoboRuntime {
        GoboRuntime::new()
    }
}

fn rank(schedule: &str) -> usize {
    SCHEDULES.iter().position(|s| *s == schedule).unwrap_or(2)
}

/// A stable topological order: `before[i]` lists the indices that must run after `i`.
fn order(n: usize, mut edges: Vec<(usize, usize)>, key: impl Fn(usize) -> usize) -> Vec<usize> {
    edges.sort();
    edges.dedup();
    let mut indeg = vec![0usize; n];
    for &(_, b) in &edges {
        indeg[b] += 1;
    }
    let mut out = Vec::with_capacity(n);
    let mut done = vec![false; n];
    while out.len() < n {
        // the ready node with the smallest (key, index); on a cycle, the smallest remaining
        let pick = (0..n)
            .filter(|&i| !done[i] && indeg[i] == 0)
            .min_by_key(|&i| (key(i), i))
            .or_else(|| (0..n).find(|&i| !done[i]));
        let Some(i) = pick else { break };
        done[i] = true;
        out.push(i);
        for &(a, b) in &edges {
            if a == i && indeg[b] > 0 {
                indeg[b] -= 1;
            }
        }
    }
    out
}

fn new_tick() -> Tick {
    Tick::new(0)
}

/// The words of a new script component or resource: each field's declared default, and zero for the fields that declare none.
fn declared_defaults(prog: &Program, table: &TypeTable, name: &str, ty: Ty) -> Vec<u64> {
    let Ty::Struct(id) = ty else {
        return Vec::new();
    };
    let mut words = vec![0; prog.structs[id as usize].width as usize];
    let Some(desc) = table.find(name) else {
        return words;
    };
    for f in &prog.structs[id as usize].fields {
        let declared = desc.fields.iter().find(|d| d.name == f.name);
        if let Some(value) = declared.and_then(|d| d.default.as_ref())
            && let Ok(w) = prog.encode_flat(f.ty, value)
        {
            let off = f.offset as usize;
            words[off..off + w.len()].copy_from_slice(&w);
        }
    }
    words
}

impl GoboRuntime {
    pub fn new() -> GoboRuntime {
        GoboRuntime {
            loaded: None,
            arenas: HashMap::new(),
            codecs: Vec::new(),
            codec_ix: HashMap::new(),
            host_codecs: Vec::new(),
            extra_interface: String::new(),
            stub_interface: None,
            interface_parts: std::collections::BTreeMap::new(),
            extra_modules: Vec::new(),
            behaviour_cids: HashMap::new(),
            by_component: HashMap::new(),
            type_ids: HashMap::new(),
            type_names: HashMap::new(),
            retired: Vec::new(),
            script_comps: HashMap::new(),
            pending_reloads: Vec::new(),
            pending_blobs: HashMap::new(),
            pending_rc: HashMap::new(),
            rc: Box::new(RcStore::default()),
            graveyard: Vec::new(),
            toggles: Vec::new(),
            ext_events: Vec::new(),
            ext_messages: Vec::new(),
            msg_writers: HashMap::new(),
            own_msgs: Default::default(),
            scene_ids: HashMap::new(),
            problems: Vec::new(),
            last_report: None,
            limits: Limits {
                fuel: 2_000_000,
                ..Limits::default()
            },
            dispatch: Dispatch::Threaded,
            dt_override: None,
            fixed_dt: 1.0 / 64.0,
            elapsed: 0.0,
            log: crate::log::LogRouter::new(),
            log_level: None,
            script_name: "scripts.gobo".to_string(),
            generation: 0,
            root_traps: Vec::new(),
        }
    }

    /// Make a Rust component (or Bevy's `Transform`) available to scripts.
    pub fn register_codec(&mut self, codec: Arc<dyn ComponentCodec>) {
        let name = codec.name().to_string();
        let ix = self.codecs.len();
        self.codecs.push(codec);
        self.codec_ix.insert(name.clone(), ix);
        self.host_codecs.push(name);
    }

    /// More `.goboi` text for scripts to compile against (host events, generated declarations).
    pub fn add_interface(&mut self, text: &str) {
        self.extra_interface.push_str(text);
        self.extra_interface.push('\n');
    }

    /// Set the named part of the interface scripts compile against (the host regenerates it while the
    /// game runs). Returns whether the text changed; if it did, [`GoboRuntime::requeue_sources`]
    /// checks the loaded scripts against the new interface.
    pub fn set_interface_part(&mut self, key: &str, text: &str) -> bool {
        if self.interface_parts.get(key).is_some_and(|t| t == text) {
            return false;
        }
        self.interface_parts
            .insert(key.to_string(), text.to_string());
        true
    }

    /// Reload the scripts that are loaded now, as they are (their state is kept): after the interface
    /// changed, the new one is what they are checked against, and a script that no longer fits is
    /// rejected with the old one still running.
    pub fn requeue_sources(&mut self) {
        if let Some(l) = &self.loaded {
            let sources = l.sources.clone();
            self.queue_reload_project(sources);
        }
    }

    /// How many script versions have been loaded so far (a hot reload makes it grow).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// A host module of the game's own (written with `#[gobo::module(ctx = HostCtx)]`), for
    /// scripts loaded afterwards.
    pub fn add_module(&mut self, m: gobo::Module<HostCtx>) {
        self.extra_modules.push((m.name, m.fns));
    }

    /// For a build with no window, sound or screen: the scripts are the game's, written against the whole host interface (`interface`, the text `write_interface` made in the
    /// full build). Every type and function of it that this build has not got is stubbed: a function does nothing and gives the zero value of its result. Call it before the
    /// scripts load. `stubbed` lists what was left out.
    pub fn stub_rest(&mut self, interface: String) {
        self.stub_interface = Some(interface);
    }

    /// `(module, functions)` of the host functions that are stubs (see `stub_rest`).
    pub fn stubbed(&self) -> Vec<(&'static str, usize)> {
        self.engine().stubbed()
    }

    /// Queue a script version; the next script stage applies it first.
    pub fn queue_reload(&mut self, src: impl Into<String>) {
        self.pending_reloads
            .push(vec![ProjectSource::single(SINGLE_PATH, &src.into())]);
    }

    /// As [`GoboRuntime::queue_reload`] for a project: the files of a script root (one module
    /// each, see `gobo_core::project`). The whole program is checked again; state is kept as for
    /// any reload, and a project that does not compile is rejected with the old one still running.
    pub fn queue_reload_project(&mut self, sources: Vec<ProjectSource>) {
        self.pending_reloads.push(sources);
    }

    /// The names a scene's `Ref("path")` entity references resolve through.
    pub fn set_scene_ids(&mut self, ids: HashMap<String, Entity>) {
        self.scene_ids = ids;
    }

    /// The Bevy component id of a script `component` or a registered Rust component.
    pub fn component_id(&self, name: &str) -> Option<ComponentId> {
        self.codec_ix
            .get(name)
            .map(|&i| self.codecs[i].component_id())
    }
    pub fn table(&self) -> Option<&TypeTable> {
        self.loaded.as_ref().map(|l| &l.table)
    }
    pub fn program(&self) -> Option<&Arc<Program>> {
        self.loaded.as_ref().map(|l| &l.prog)
    }
    /// The value of the script `resource` `name`.
    pub fn resource_value(&self, name: &str) -> Option<Value> {
        let ld = self.loaded.as_ref()?;
        let i = ld.q.resource_names.iter().position(|n| n == name)?;
        let ty = ld.prog.struct_ty(name)?;
        if ld.q.res_removed.get(i).copied().unwrap_or(false) {
            return None;
        }
        Some(ld.prog.decode_flat(ty, ld.q.resources.get(i)?))
    }
    /// The names of the script `resource`s (`game::Wave`), as `set_resource` takes them.
    pub fn resource_names(&self) -> Vec<String> {
        self.loaded
            .as_ref()
            .map(|l| l.q.resource_names.clone())
            .unwrap_or_default()
    }
    /// Set the script `resource` `name` from a scene value (`RON`).
    pub fn set_resource(&mut self, name: &str, ron: &str) -> Result<(), String> {
        let ld = self
            .loaded
            .as_mut()
            .ok_or_else(|| "no script is loaded".to_string())?;
        let i =
            ld.q.resource_names
                .iter()
                .position(|n| n == name)
                .ok_or_else(|| format!("no resource named `{name}`"))?;
        let ty = ld
            .prog
            .struct_ty(name)
            .ok_or_else(|| format!("no resource named `{name}`"))?;
        let v = ld.table.read_instance(name, ron)?;
        ld.q.resources[i] = ld.prog.encode_flat(ty, &v)?;
        if let Some(r) = ld.q.res_removed.get_mut(i) {
            *r = false;
        }
        Ok(())
    }
    /// How many live instances of `behaviour` exist.
    pub fn instance_count(&self, behaviour: &str) -> usize {
        self.arenas.get(behaviour).map_or(0, Arena::len)
    }
    pub fn state_of(&self, e: Entity, behaviour: &str) -> Option<State> {
        let a = self.arenas.get(behaviour)?;
        a.dense_of_entity(e).map(|d| a.state[d])
    }
    /// What scripts printed and logged since the last call, as the messages (needs
    /// [`GoboRuntime::capture_log`]).
    pub fn take_log(&mut self) -> Vec<String> {
        self.log.take().into_iter().map(|r| r.message).collect()
    }

    /// As [`GoboRuntime::take_log`], with the level, the place and the function of every record.
    pub fn take_log_records(&mut self) -> Vec<gobo_core::log::LogRecord> {
        self.log.take()
    }

    /// Keep what scripts print and log in a buffer for `take_log` (off by default: nobody would
    /// drain it in a running game). While on, `info` and above are always recorded, whatever
    /// `tracing` enables.
    pub fn capture_log(&mut self, on: bool) {
        self.log
            .capture
            .store(on, std::sync::atomic::Ordering::Relaxed);
        self.apply_log_level();
    }

    /// Forward `print` and `log::*` to `tracing` (target `gobo`, on by default) or not.
    pub fn forward_log_to_tracing(&mut self, on: bool) {
        self.log
            .tracing
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// The least severe level scripts' `log::*` must reach to be built and sent (`None`: what
    /// `tracing` enables, which `RUST_LOG` and the `LogPlugin` filter decide).
    pub fn set_log_level(&mut self, level: Option<gobo_core::log::LogLevel>) {
        self.log_level = level;
        self.apply_log_level();
    }

    /// The name records carry for the script (default `scripts.gobo`).
    pub fn set_script_name(&mut self, name: &str) {
        self.script_name = name.to_string();
    }

    /// The router of this runtime: the debugger adds its tap here.
    pub(crate) fn log_router(&self) -> &Arc<crate::log::LogRouter> {
        &self.log
    }

    /// The level the VMs' gate gets: the explicit one, else `tracing`'s; capturing, or an editor's
    /// debug console being attached, lowers it to `info` at most.
    fn effective_log_level(&self) -> gobo_core::log::LogLevel {
        use gobo_core::log::LogLevel;
        let l = self.log_level.unwrap_or_else(crate::log::tracing_level);
        if self.log.capture.load(std::sync::atomic::Ordering::Relaxed) || self.log.has_tap() {
            l.min(LogLevel::Info)
        } else {
            l
        }
    }

    pub(crate) fn apply_log_level(&mut self) {
        let level = self.effective_log_level();
        if let Some(l) = self.loaded.as_mut() {
            l.rt.vm_mut().set_log_level(level);
        }
    }

    /// The `.goboi` text scripts are compiled against: `Transform` and the other host components,
    /// host events, the host modules (`math`, `entity`, `time`, ...). What the editor needs to know
    /// them; see `GoboScriptsPlugin::write_interface`.
    pub fn goboi(&self) -> String {
        self.engine().goboi()
    }

    pub fn interface(&self) -> String {
        let mut s = String::new();
        for n in &self.host_codecs {
            if let Some(&i) = self.codec_ix.get(n) {
                s.push_str(&self.codecs[i].goboi());
            }
        }
        s.push_str(crate::text::GOBOI);
        s.push_str(crate::audio::interface());
        s.push_str(&self.extra_interface);
        for part in self.interface_parts.values() {
            s.push_str(part);
            s.push('\n');
        }
        s
    }

    /// What the debugger's evaluator needs to compile and run an expression against the loaded
    /// script: a snapshot, refreshed when the scripts reload.
    pub(crate) fn eval_env(&self) -> Option<crate::debug::EvalEnv> {
        let l = self.loaded.as_ref()?;
        Some(crate::debug::EvalEnv {
            src: l.src.text().to_string(),
            sources: l.sources.clone(),
            interface: self.interface(),
            extra_modules: self.extra_modules.clone(),
            limits: self.limits,
            prog: l.prog.clone(),
            codecs: self
                .codec_ix
                .iter()
                .map(|(n, &i)| (n.clone(), self.codecs[i].clone()))
                .collect(),
        })
    }

    /// The parts the debugger drives between frames: the VM, the host state its functions read
    /// and the source text.
    pub(crate) fn debug_parts(
        &mut self,
    ) -> Option<(&mut gobo::Runtime<HostCtx>, &mut QState, &SourceMap)> {
        let l = self.loaded.as_mut()?;
        Some((&mut l.rt, &mut *l.q, &*l.src))
    }

    fn engine(&self) -> Engine<HostCtx> {
        let mut e = Engine::<HostCtx>::new()
            .interface(&self.interface())
            .module(EntityApi::module())
            .module(TimeApi::module())
            .module(crate::state::StateApi::module())
            .module(crate::audio::AudioApi::module())
            .module(crate::camera::CameraApi::module())
            .module(crate::save::SaveApi::module())
            .module(crate::text::StrApi::module())
            .module(crate::host::AppApi::module());
        for (name, fns) in &self.extra_modules {
            e = e.module(gobo::Module::new(name, fns.clone()));
        }
        if let Some(full) = &self.stub_interface {
            e = e.stub_rest(full);
        }
        let router = self.log.clone();
        e.ecs_hooks(fetch, commit, command)
            .ecs_values(rc_values)
            .limits(self.limits)
            .dispatch(self.dispatch)
            .log_level(self.effective_log_level())
            .log_sink(move || Box::new(crate::log::RouterSink(router.clone())))
    }
}

// ---- loading and hot reload ---------------------------------------------------------------------

/// What happens to one new field of a migrated behaviour.
enum Plan {
    Copy {
        from: usize,
        w: usize,
    },
    /// An `export` whose default changed: an instance still holding the old default takes the new one.
    CopyOrRedefault {
        from: usize,
        w: usize,
        old: Vec<u64>,
        field: usize,
    },
    /// `int` to `float`.
    Widen {
        from: usize,
    },
    /// `T` to `T?`: the tag, then the value.
    Wrap {
        from: usize,
        w: usize,
    },
    Default,
}

fn tyref_name(t: &TypeRef) -> String {
    format!("{t:?}")
}

impl GoboRuntime {
    fn reject(&mut self, mut rep: ReloadReport, why: String, t0: Instant) -> ReloadReport {
        rep.rejected = Some(why.clone());
        rep.ms = t0.elapsed().as_secs_f64() * 1e3;
        self.problems.push(Problem {
            kind: ProblemKind::Reload,
            subject: "scripts".into(),
            entity: None,
            hook: String::new(),
            message: why,
        });
        self.last_report = Some(rep.clone());
        rep
    }

    /// Compile `src` and, if it is sound, swap it in keeping every behaviour's state.
    pub fn load(&mut self, world: &mut World, src: &str) -> ReloadReport {
        self.load_project(world, &[ProjectSource::single(SINGLE_PATH, src)])
    }

    /// As [`GoboRuntime::load`] for the files of a script root: each is a module, named by its
    /// path (`bullets.gobo` is `bullets`), and the components, resources, events and behaviours
    /// it declares are registered as `bullets::Name`. A single source with no module is a lone
    /// script whose names are bare.
    pub fn load_project(&mut self, world: &mut World, sources: &[ProjectSource]) -> ReloadReport {
        let t0 = Instant::now();
        let mut rep = ReloadReport::default();
        let engine = self.engine();
        let (hir, prog, map) = match engine.compile_project(sources) {
            Ok(x) => x,
            Err(e) => return self.reject(rep, e.render(), t0),
        };
        let map = Arc::new(map);
        let table = TypeTable::from_hir("gobo", &hir);
        let tests: Vec<(String, String)> = hir
            .fns
            .iter()
            .filter(|f| f.attrs.test)
            .map(|f| {
                (
                    f.name.clone(),
                    f.attrs.test_name.clone().unwrap_or_else(|| f.name.clone()),
                )
            })
            .collect();
        drop(hir);
        let ecs = prog.ecs.clone();
        // 1. changes that would alter the ECS layout under live entities
        for b in &ecs.behaviours {
            if self.script_comps.contains_key(&b.name) {
                let why = format!(
                    "`{}` was a component and is now a behaviour: that changes the ECS layout and needs a restart of the play session",
                    b.name
                );
                return self.reject(rep, why, t0);
            }
        }
        for c in ecs.components.iter().filter(|c| !c.host) {
            if self.behaviour_cids.contains_key(&c.name) {
                let why = format!(
                    "`{}` was a behaviour and is now a component: that changes the ECS layout and needs a restart of the play session",
                    c.name
                );
                return self.reject(rep, why, t0);
            }
        }
        let widths = |p: &Program, ty: Ty| {
            gobo_core::ty::Types {
                structs: &p.structs,
                tab: &p.tab,
            }
            .width(ty) as usize
        };
        let mut comp_sigs: HashMap<String, Vec<String>> = HashMap::new();
        for c in ecs.components.iter().filter(|c| !c.host) {
            let sig: Vec<String> = table
                .find(&c.name)
                .map(|t| {
                    t.fields
                        .iter()
                        .map(|f| format!("{}:{}", f.name, tyref_name(&f.ty)))
                        .collect()
                })
                .unwrap_or_default();
            if let Some((cid, old)) = self.script_comps.get(&c.name)
                && *old != sig
            {
                let live = world
                    .iter_entities()
                    .filter(|e| e.contains_id(*cid))
                    .count();
                if live > 0 {
                    let why = format!(
                        "the layout of component `{}` changed while {live} entities have it: a Bevy table layout cannot change under live entities; restart the play session (stored scenes are migrated by the Studio)",
                        c.name
                    );
                    return self.reject(rep, why, t0);
                }
            }
            comp_sigs.insert(c.name.clone(), sig);
        }
        let mut rt = match engine.instantiate(prog) {
            Ok(r) => r,
            Err(e) => return self.reject(rep, e.to_string(), t0),
        };
        let prog = rt.vm().program().clone();
        rt.vm_mut().set_dispatch(self.dispatch);
        if map.is_single() {
            // a lone script: records carry the configured name
            rt.vm_mut().set_source(&self.script_name, map.text());
        } else {
            rt.vm_mut().set_source_map(map.clone());
        }

        // 2. script components: dynamic Bevy components of the layout's width
        for c in ecs.components.iter().filter(|c| !c.host) {
            let Some(sid) = prog.struct_ty(&c.name) else {
                continue;
            };
            let slots = widths(&prog, sid);
            let sig = comp_sigs.get(&c.name).cloned().unwrap_or_default();
            let same = self
                .script_comps
                .get(&c.name)
                .is_some_and(|(_, s)| *s == sig);
            if !same || !self.codec_ix.contains_key(&c.name) {
                let goboi = format!("@component struct {} {{ }}\n", c.name);
                let codec = ScriptCodec::register(world, &c.name, slots, goboi);
                let ix = self.codecs.len();
                self.script_comps
                    .insert(c.name.clone(), (codec.component_id(), sig));
                self.codecs.push(Arc::new(codec));
                self.codec_ix.insert(c.name.clone(), ix);
            }
            // a required component of this type is inserted with the declared defaults
            if let Some(&ix) = self.codec_ix.get(&c.name) {
                self.codecs[ix].set_defaults(declared_defaults(&prog, &table, &c.name, sid));
            }
        }
        let codec_of = |this: &GoboRuntime, name: &str| -> Option<Arc<dyn ComponentCodec>> {
            this.codec_ix.get(name).map(|&i| this.codecs[i].clone())
        };

        // 3. behaviour types: layout, defaults, hooks
        let mut btypes: Vec<BType> = Vec::new();
        for info in &ecs.behaviours {
            let Some(sid) = prog.struct_ty(&info.name) else {
                continue;
            };
            let Ty::Struct(si) = sid else { continue };
            let sinfo = &prog.structs[si as usize];
            let desc = table.find(&info.name);
            let stride = sinfo.width as usize;
            let mut fields = Vec::new();
            for f in &sinfo.fields {
                let d: Option<&FieldDesc> =
                    desc.and_then(|d| d.fields.iter().find(|x| x.name == f.name));
                let w = widths(&prog, f.ty);
                let default = match d.and_then(|d| d.default.as_ref()) {
                    Some(v) => prog.encode_flat(f.ty, v).unwrap_or_else(|_| vec![0; w]),
                    None => vec![0; w],
                };
                fields.push(FieldRt {
                    name: f.name.clone(),
                    ty: f.ty,
                    tyref: d.map(|d| d.ty.clone()).unwrap_or(TypeRef::Unit),
                    off: f.offset as usize,
                    w,
                    export: d.is_some_and(|d| d.export),
                    default,
                    was: d.and_then(|d| d.attrs.was.clone()),
                });
            }
            let mut defaults = vec![0u64; stride];
            for f in &fields {
                defaults[f.off..f.off + f.w].copy_from_slice(&f.default);
            }
            let mut req = Vec::new();
            for r in &info.requires {
                let fname = gobo_core::ecs::snake_case(r);
                let (Some(f), Some(codec)) =
                    (fields.iter().find(|f| f.name == fname), codec_of(self, r))
                else {
                    continue;
                };
                req.push(Req {
                    cid: codec.component_id(),
                    codec,
                    off: f.off,
                    w: f.w,
                });
            }
            if !self.type_ids.contains_key(&info.name) {
                let id = self.type_ids.len() as u16 + 1;
                self.type_ids.insert(info.name.clone(), id);
                self.type_names.insert(id, info.name.clone());
            }
            // the behaviour's own component
            if !self.behaviour_cids.contains_key(&info.name) {
                let c = register_behaviour_component(world, &info.name);
                self.behaviour_cids.insert(info.name.clone(), c);
                self.by_component.insert(c, info.name.clone());
            }
            let mut hooks = Hooks::default();
            for h in &info.hooks {
                let Some(func) = prog.func_index(&h.func) else {
                    continue;
                };
                if h.editor && h.kind != HookKind::Edit {
                    continue; // `@editor` hooks run in the Edit World, not in play
                }
                match h.kind {
                    HookKind::Start => hooks.start = Some(func),
                    HookKind::Update => hooks.update = Some(func),
                    HookKind::FixedUpdate => hooks.fixed_update = Some(func),
                    HookKind::LateUpdate => hooks.late_update = Some(func),
                    HookKind::Enable => hooks.enable = Some(func),
                    HookKind::Disable => hooks.disable = Some(func),
                    HookKind::Destroy => hooks.destroy = Some(func),
                    HookKind::Reload => hooks.reload = Some(func),
                    HookKind::Edit => hooks.edit = Some(func),
                    HookKind::Event => {
                        if let Some(i) = ecs
                            .events
                            .iter()
                            .position(|e| Some(&e.name) == h.ty.as_ref())
                        {
                            hooks.events.push((i, func));
                        }
                    }
                    HookKind::Message => {
                        if let Some(i) = ecs
                            .messages
                            .iter()
                            .position(|e| Some(&e.name) == h.ty.as_ref())
                        {
                            hooks.messages.push((i, func));
                        }
                    }
                    HookKind::Change => {
                        let Some(codec) = h.ty.as_deref().and_then(|t| codec_of(self, t)) else {
                            continue;
                        };
                        let of_off =
                            h.of.as_ref()
                                .and_then(|o| fields.iter().find(|f| &f.name == o))
                                .map(|f| f.off);
                        hooks.changes.push(ChangeRt {
                            func,
                            cid: codec.component_id(),
                            codec,
                            of_off,
                            last_run: new_tick(),
                        });
                    }
                }
            }
            for c in &info.coros {
                if let Some(func) = prog.func_index(&c.func) {
                    hooks.coros.push(CoroRt {
                        name: c.name.clone(),
                        func,
                        auto: c.auto_start,
                        reload: c.reload,
                    });
                }
            }
            // the fields the flat struct does not have are the reference-counted ones
            let rc: Vec<RcField> = desc
                .map(|d| {
                    d.fields
                        .iter()
                        .filter(|f| !sinfo.fields.iter().any(|x| x.name == f.name))
                        .map(|f| RcField {
                            name: f.name.clone(),
                            tyref: f.ty.clone(),
                            export: f.export,
                            default: f.default.clone().unwrap_or_else(|| zero_value(&f.ty)),
                        })
                        .collect()
                })
                .unwrap_or_default();
            btypes.push(BType {
                name: info.name.clone(),
                info: info.clone(),
                stride,
                fields,
                defaults,
                req,
                hooks,
                rc,
            });
        }
        // behaviour types in `@before` / `@after` order
        let names: Vec<String> = btypes.iter().map(|b| b.name.clone()).collect();
        let mut edges = Vec::new();
        for (i, b) in btypes.iter().enumerate() {
            for a in &b.info.before {
                if let Some(j) = names.iter().position(|n| n == a) {
                    edges.push((i, j));
                }
            }
            for a in &b.info.after {
                if let Some(j) = names.iter().position(|n| n == a) {
                    edges.push((j, i));
                }
            }
        }
        let ord = order(btypes.len(), edges, |_| 0);
        let mut slots: Vec<Option<BType>> = btypes.into_iter().map(Some).collect();
        let btypes: Vec<BType> = ord.into_iter().filter_map(|i| slots[i].take()).collect();

        // 4. state migration: arenas of types that were there, new arenas for the others
        let mut arenas: HashMap<String, Arena> = HashMap::new();
        for bt in &btypes {
            let req_words: usize = bt.req.iter().map(|r| r.w).sum();
            let arena = match self.arenas.remove(&bt.name) {
                Some(old) => migrate(old, bt, req_words, &mut rep),
                None => Arena::new(bt.fields.clone(), bt.stride, req_words),
            };
            arenas.insert(bt.name.clone(), arena);
        }
        for (name, old) in self.arenas.drain() {
            rep.removed_behaviours.push((name, old.len()));
        }
        self.arenas = arenas;
        // the reference-counted fields: kept by name and type, defaulted when new, dropped when gone
        let new_layouts: HashMap<String, Vec<RcField>> = btypes
            .iter()
            .map(|b| (b.name.clone(), b.rc.clone()))
            .collect();
        let old_layouts = std::mem::take(&mut self.rc.layouts);
        for (bname, newl) in &new_layouts {
            let oldl = old_layouts.get(bname);
            let mut redefined: HashMap<usize, usize> = HashMap::new();
            for ((b, _), vals) in self.rc.values.iter_mut() {
                if b != bname {
                    continue;
                }
                *vals = newl
                    .iter()
                    .enumerate()
                    .map(|(k, nf)| {
                        let at = oldl.and_then(|o| {
                            o.iter()
                                .position(|of| of.name == nf.name && of.tyref == nf.tyref)
                        });
                        match (at, oldl) {
                            (Some(i), Some(o)) if vals.get(i).is_some() => {
                                let of = &o[i];
                                // an `export` whose default changed: a value still equal to the
                                // old default follows it
                                if nf.export
                                    && of.export
                                    && of.default != nf.default
                                    && vals[i] == of.default
                                {
                                    *redefined.entry(k).or_insert(0) += 1;
                                    nf.default.clone()
                                } else {
                                    vals[i].clone()
                                }
                            }
                            _ => nf.default.clone(),
                        }
                    })
                    .collect();
            }
            for (k, n) in redefined {
                rep.exports_updated
                    .push((bname.clone(), newl[k].name.clone(), n));
            }
            if let Some(oldl) = oldl {
                for nf in newl
                    .iter()
                    .filter(|nf| !oldl.iter().any(|o| o.name == nf.name))
                {
                    rep.defaults_applied.push((bname.clone(), nf.name.clone()));
                }
                for of in oldl
                    .iter()
                    .filter(|o| !newl.iter().any(|n| n.name == o.name))
                {
                    rep.dropped.push((bname.clone(), of.name.clone()));
                }
            }
        }
        self.rc
            .values
            .retain(|(b, _), _| new_layouts.contains_key(b));
        self.rc.layouts = new_layouts;

        // 5. queries, removed<..>() and systems
        let mut q = Box::new(QState::default());
        q.rc = RcPtr(&mut *self.rc as *mut RcStore);
        q.rc_slots = ecs
            .rc_slots
            .iter()
            .map(|s| {
                let i = self
                    .rc
                    .layouts
                    .get(&s.behaviour)
                    .and_then(|l| l.iter().position(|f| f.name == s.field))
                    .unwrap_or(0);
                (s.behaviour.clone(), i)
            })
            .collect();
        for c in &ecs.components {
            q.comps.push(codec_of(self, &c.name));
        }
        q.behaviour_names = ecs.behaviours.iter().map(|b| b.name.clone()).collect();
        // `@state enum`s take the slot of their name (and keep it across reloads)
        let mut rules_changed = false;
        if !ecs.states.is_empty() {
            match world.get_resource_mut::<crate::state::GoboStates>() {
                Some(mut st) => match st.assign(&ecs.states) {
                    Ok((maps, changed)) => {
                        q.states = maps.into_iter().map(Arc::new).collect();
                        rules_changed = changed;
                    }
                    Err(why) => return self.reject(rep, why, t0),
                },
                None => {
                    return self.reject(
                        rep,
                        "`@state enum` needs `GoboPlugin` (it adds the Bevy states)".into(),
                        t0,
                    );
                }
            }
        }
        // script resources: the defaults, or the value the previous version held (when the
        // layout did not change)
        for res in &ecs.resources {
            let words = prog
                .struct_ty(&res.name)
                .map(|ty| declared_defaults(&prog, &table, &res.name, ty))
                .unwrap_or_default();
            let old = self.loaded.as_ref().and_then(|l| {
                let i = l.q.resource_names.iter().position(|n| *n == res.name)?;
                l.q.resources.get(i).cloned()
            });
            let was_removed = self.loaded.as_ref().is_some_and(|l| {
                l.q.resource_names
                    .iter()
                    .position(|n| *n == res.name)
                    .is_some_and(|i| l.q.res_removed.get(i).copied().unwrap_or(false))
            });
            q.res_removed
                .push(was_removed && old.as_ref().is_some_and(|o| o.len() == words.len()));
            q.resource_names.push(res.name.clone());
            q.resources.push(match old {
                Some(o) if o.len() == words.len() => o,
                _ => words,
            });
        }
        for qi in &ecs.queries {
            let Some(Ty::Struct(rsid)) = prog.struct_ty(&qi.row) else {
                continue;
            };
            let row = &prog.structs[rsid as usize];
            let mut items = Vec::new();
            let mut qb = bevy::ecs::query::QueryBuilder::<Entity>::new(world);
            for (k, it) in qi.items.iter().enumerate() {
                let off = row
                    .fields
                    .iter()
                    .find(|f| f.name == format!("f{k}"))
                    .map_or(0, |f| f.offset as usize);
                match &it.kind {
                    gobo_core::ecs::QItemKind::Entity => items.push(ItemRt::Entity { off }),
                    gobo_core::ecs::QItemKind::Component(n)
                    | gobo_core::ecs::QItemKind::Optional(n) => {
                        let Some(codec) = codec_of(self, n) else {
                            continue;
                        };
                        let optional = matches!(it.kind, gobo_core::ecs::QItemKind::Optional(_));
                        if !optional {
                            qb.with_id(codec.component_id());
                        }
                        items.push(ItemRt::Comp {
                            cid: codec.component_id(),
                            codec,
                            off,
                            mutable: it.mutable,
                            optional,
                        });
                    }
                }
            }
            let (mut changed, mut added, mut any_of) = (Vec::new(), Vec::new(), Vec::new());
            for (kind, names) in &qi.filters {
                for n in names {
                    let Some(codec) = codec_of(self, n) else {
                        continue;
                    };
                    let cid = codec.component_id();
                    match kind.as_str() {
                        "with" => {
                            qb.with_id(cid);
                        }
                        "without" => {
                            qb.without_id(cid);
                        }
                        "changed" => {
                            qb.with_id(cid);
                            changed.push(cid);
                        }
                        "added" => {
                            qb.with_id(cid);
                            added.push(cid);
                        }
                        _ => any_of.push(cid),
                    }
                }
            }
            let any_mut = qi.items.iter().any(|i| i.mutable);
            q.queries.push(QueryRt {
                state: qb.build(),
                items,
                stride: row.width as usize,
                changed,
                added,
                any_of,
                snapshot: Vec::new(),
                entities: Vec::new(),
                any_mut,
            });
        }
        for r in &ecs.removed {
            if let Some(codec) = codec_of(self, &r.component) {
                q.removed.push(RemovedRt {
                    cid: codec.component_id(),
                });
            }
        }
        let previous: HashMap<String, Tick> = self
            .loaded
            .as_ref()
            .map(|l| {
                l.systems
                    .iter()
                    .map(|s| (s.name.clone(), s.last_run))
                    .collect()
            })
            .unwrap_or_default();
        let mut systems: Vec<SysRt> = Vec::new();
        for s in &ecs.systems {
            if let Some(func) = prog.func_index(&s.name) {
                systems.push(SysRt {
                    name: s.name.clone(),
                    func,
                    dt: s.dt,
                    schedule: rank(&s.schedule),
                    faulted: false,
                    last_run: previous.get(&s.name).copied().unwrap_or_else(new_tick),
                });
            }
        }
        let snames: Vec<String> = systems.iter().map(|s| s.name.clone()).collect();
        let mut edges = Vec::new();
        for (i, s) in ecs.systems.iter().enumerate() {
            for a in &s.before {
                if let Some(j) = snames.iter().position(|n| n == a) {
                    edges.push((i, j));
                }
            }
            for a in &s.after {
                if let Some(j) = snames.iter().position(|n| n == a) {
                    edges.push((j, i));
                }
            }
        }
        let sched: Vec<usize> = systems.iter().map(|s| s.schedule).collect();
        let ord = order(systems.len(), edges, |i| sched[i]);
        let mut slots: Vec<Option<SysRt>> = systems.into_iter().map(Some).collect();
        let systems: Vec<SysRt> = ord.into_iter().filter_map(|i| slots[i].take()).collect();

        rep.behaviours = btypes.len();
        rep.systems = systems.len();
        rep.instances = self.arenas.values().map(Arena::len).sum();
        // a reload gives faulted behaviours and systems another chance
        for a in self.arenas.values_mut() {
            for d in 0..a.len() {
                if a.state[d] == State::Faulted {
                    a.set_state(d, State::Active);
                }
            }
        }
        self.problems.retain(|p| p.kind == ProblemKind::Reload);
        // live coroutine tasks: each root task of the old version restarts, finishes on the old
        // code or is aborted, by its `@reload` policy
        let mut rt = rt;
        let old = self.loaded.take();
        let earlier = std::mem::take(&mut self.retired);
        for (mut v, forced) in old
            .into_iter()
            .map(|o| (o, false))
            .chain(earlier.into_iter().map(|o| (o, true)))
        {
            self.reload_tasks(&mut v, &mut rt, &btypes, forced, &mut rep);
            if !v.rt.vm().tasks().is_empty() {
                self.retired.push(v);
            }
        }
        self.generation += 1;
        self.loaded = Some(Loaded {
            src: map.clone(),
            sources: if map.is_single() {
                Vec::new()
            } else {
                sources.to_vec()
            },
            rt,
            prog,
            table,
            btypes,
            systems,
            q,
            tests,
        });
        // substates and computed states look at their sources again under the new rules
        if rules_changed && let Some(st) = world.remove_resource::<crate::state::GoboStates>() {
            st.refresh(world);
            world.insert_resource(st);
        }
        // `on reload`: the state is already migrated
        let todo: Vec<usize> = self
            .loaded
            .as_ref()
            .map(|l| {
                (0..l.btypes.len())
                    .filter(|&i| l.btypes[i].hooks.reload.is_some())
                    .collect()
            })
            .unwrap_or_default();
        for bi in todo {
            let n = self.run_hook_all(world, bi, |h| h.reload, &[]);
            rep.reload_hooks += n;
        }
        rep.ms = t0.elapsed().as_secs_f64() * 1e3;
        self.last_report = Some(rep.clone());
        rep
    }
}

/// Register the dynamic component a behaviour type is stored as (a [`Handle`]), with the hooks
/// that keep the arena in step with the entity.
fn register_behaviour_component(world: &mut World, name: &str) -> ComponentId {
    let layout = std::alloc::Layout::new::<Handle>();
    // SAFETY: a plain `Copy` struct: no drop glue, safe to send and share
    let desc = unsafe {
        ComponentDescriptor::new_with_layout(
            format!("gobo::behaviour::{name}"),
            StorageType::Table,
            layout,
            None,
            true,
            false,
            ComponentCloneBehavior::Default,
            None,
        )
    };
    let id = world.register_component_with_descriptor(desc);
    if let Some(h) = world.register_component_hooks_by_id(id) {
        h.on_add(on_add);
        h.on_remove(on_remove);
    }
    id
}

/// Move the instances of `old` into the layout of `bt`: values kept by name (or `@was`), widened
/// where the type grew, defaulted where the field is new.
fn migrate(old: Arena, bt: &BType, req_words: usize, rep: &mut ReloadReport) -> Arena {
    let n = old.len();
    let mut plans = Vec::new();
    let mut used: Vec<bool> = vec![false; old.layout.len()];
    for nf in &bt.fields {
        let by_name = old.layout.iter().position(|o| o.name == nf.name);
        let by_was = nf
            .was
            .as_ref()
            .and_then(|w| old.layout.iter().position(|o| &o.name == w));
        let src = by_name.or(by_was);
        let plan = match src {
            Some(i) => {
                used[i] = true;
                let o = &old.layout[i];
                if by_name.is_none() {
                    rep.renamed
                        .push((bt.name.clone(), o.name.clone(), nf.name.clone()));
                }
                if o.tyref == nf.tyref && nf.export && o.export && o.default != nf.default {
                    Plan::CopyOrRedefault {
                        from: o.off,
                        w: nf.w,
                        old: o.default.clone(),
                        field: plans.len(),
                    }
                } else if o.tyref == nf.tyref {
                    Plan::Copy {
                        from: o.off,
                        w: nf.w,
                    }
                } else if o.tyref == TypeRef::Int && nf.tyref == TypeRef::Float {
                    rep.fields_migrated.push((
                        bt.name.clone(),
                        nf.name.clone(),
                        "int".into(),
                        "float".into(),
                    ));
                    Plan::Widen { from: o.off }
                } else if nf.tyref == TypeRef::Option(Box::new(o.tyref.clone())) {
                    rep.fields_migrated.push((
                        bt.name.clone(),
                        nf.name.clone(),
                        tyref_name(&o.tyref),
                        tyref_name(&nf.tyref),
                    ));
                    Plan::Wrap {
                        from: o.off,
                        w: o.w,
                    }
                } else {
                    rep.warnings.push(format!(
                        "{}.{} changed type ({} to {}): the old value is dropped and the default applies",
                        bt.name,
                        nf.name,
                        tyref_name(&o.tyref),
                        tyref_name(&nf.tyref)
                    ));
                    rep.defaults_applied
                        .push((bt.name.clone(), nf.name.clone()));
                    Plan::Default
                }
            }
            None => {
                rep.defaults_applied
                    .push((bt.name.clone(), nf.name.clone()));
                Plan::Default
            }
        };
        plans.push(plan);
    }
    for (i, u) in used.iter().enumerate() {
        if !u {
            rep.dropped
                .push((bt.name.clone(), old.layout[i].name.clone()));
        }
    }
    let mut data = vec![0u64; n * bt.stride];
    let mut redefined = vec![0usize; bt.fields.len()];
    for d in 0..n {
        let src = &old.data[d * old.stride..(d + 1) * old.stride];
        let dst = &mut data[d * bt.stride..(d + 1) * bt.stride];
        for (nf, plan) in bt.fields.iter().zip(&plans) {
            let out = &mut dst[nf.off..nf.off + nf.w];
            match plan {
                Plan::Copy { from, w } => out.copy_from_slice(&src[*from..*from + *w]),
                Plan::CopyOrRedefault {
                    from,
                    w,
                    old: old_default,
                    field,
                } => {
                    if src[*from..*from + *w] == old_default[..] {
                        out.copy_from_slice(&nf.default);
                        redefined[*field] += 1;
                    } else {
                        out.copy_from_slice(&src[*from..*from + *w]);
                    }
                }
                Plan::Widen { from } => out[0] = (src[*from] as i64 as f64).to_bits(),
                Plan::Wrap { from, w } => {
                    out[0] = 1;
                    out[1..1 + *w].copy_from_slice(&src[*from..*from + *w]);
                }
                Plan::Default => out.copy_from_slice(&nf.default),
            }
        }
    }
    for (nf, k) in bt.fields.iter().zip(&redefined) {
        if *k > 0 {
            rep.exports_updated
                .push((bt.name.clone(), nf.name.clone(), *k));
        }
    }
    Arena {
        stride: bt.stride,
        layout: bt.fields.clone(),
        data,
        req_snap: Vec::new(),
        req_words,
        ..old
    }
}

// ---- coroutine tasks -----------------------------------------------------------------------------

/// The owner of a task: the behaviour type (a number that survives reloads), the arena slot and
/// the low 16 bits of its generation.
pub(crate) fn owner_id(tid: u16, slot: u32, gen_: u32) -> u64 {
    (tid as u64) << 48 | (gen_ as u64 & 0xFFFF) << 32 | slot as u64
}
fn decode_owner(o: u64) -> (u16, u32, u16) {
    ((o >> 48) as u16, o as u32, (o >> 32) as u16)
}

/// Do two versions of a behaviour lay out their instance the same way (so a task of the old one
/// can keep working on the instance)?
fn layout_same(a: &BType, b: &BType) -> bool {
    a.stride == b.stride
        && a.fields.len() == b.fields.len()
        && a.fields
            .iter()
            .zip(&b.fields)
            .all(|(x, y)| x.name == y.name && x.off == y.off && x.w == y.w && x.tyref == y.tyref)
        && a.req.len() == b.req.len()
        && a.rc.len() == b.rc.len()
        && a.rc
            .iter()
            .zip(&b.rc)
            .all(|(x, y)| x.name == y.name && x.tyref == y.tyref)
}

/// A task as a debugger or the Studio shows it.
#[derive(Clone, Debug)]
pub struct TaskView {
    pub entity: Option<Entity>,
    pub behaviour: String,
    /// The coroutine the task started in (`run`, or the branch of a `race`).
    pub root: String,
    /// Innermost first: the function and the source line of the resume point ("waiting at
    /// line N").
    pub stack: Vec<(String, u32)>,
    pub waiting: String,
    pub paused: bool,
    /// The task is a branch of a `race` or `all`.
    pub branch: bool,
}

/// The host side of a task pass: the instances live in the arenas.
struct Tasks<'a> {
    world: *mut World,
    arenas: &'a mut HashMap<String, Arena>,
    btypes: &'a [BType],
    names: &'a HashMap<u16, String>,
    problems: &'a mut Vec<Problem>,
    root_traps: &'a mut Vec<(String, Option<(u32, u32)>)>,
    src: &'a SourceMap,
}

impl Tasks<'_> {
    /// The arena, the dense index and the type of a live, running owner.
    fn find(&mut self, owner: u64) -> Option<(&mut Arena, usize, &BType)> {
        let (tid, slot, gen16) = decode_owner(owner);
        let name = self.names.get(&tid)?;
        let arena = self.arenas.get_mut(name)?;
        let s = arena.slots.get(slot as usize)?;
        if !s.live || (s.gen_ & 0xFFFF) as u16 != gen16 {
            return None;
        }
        let d = s.dense as usize;
        let bt = self.btypes.iter().find(|b| &b.name == name)?;
        Some((arena, d, bt))
    }
}

impl TaskHost for Tasks<'_> {
    fn enter(&mut self, owner: u64) -> Option<(*mut u64, usize)> {
        if owner == 0 {
            // a root task (a test) has no instance
            return Some((std::ptr::null_mut(), 0));
        }
        let world = self.world;
        let (arena, d, bt) = self.find(owner)?;
        if arena.state[d] != State::Active {
            return None;
        }
        // the required components are made current for this resume
        // SAFETY: the world outlives the pass and nothing else touches it while a task is
        // between `enter` and `leave`
        gather(unsafe { &*world }, bt, arena, Some(&[d]));
        let stride = arena.stride;
        // SAFETY: `d` is a live dense index
        Some((unsafe { arena.data.as_mut_ptr().add(d * stride) }, stride))
    }
    fn leave(&mut self, owner: u64, completed: bool) {
        if owner == 0 {
            return;
        }
        let world = self.world;
        let Some((arena, d, bt)) = self.find(owner) else {
            return;
        };
        if completed {
            // SAFETY: as in `enter`
            scatter(unsafe { &mut *world }, bt, arena, Some(&[d]), &[]);
        }
    }
    fn trapped(&mut self, owner: u64, err: ScriptError) {
        let src = self.src;
        if owner == 0 {
            let (message, at, _) = gobo_core::testing::failure_in(src, &err);
            self.root_traps.push((message, at));
            return;
        }
        let (tid, ..) = decode_owner(owner);
        let name = self.names.get(&tid).cloned().unwrap_or_default();
        let Some((arena, d, _)) = self.find(owner) else {
            return;
        };
        arena.set_state(d, State::Faulted);
        let entity = arena.entities[d];
        self.problems.push(Problem {
            kind: ProblemKind::BehaviourFault,
            subject: name,
            entity: Some(entity),
            hook: "coro".to_string(),
            message: err.render_map(src).trim_end().to_string(),
        });
    }
}

impl GoboRuntime {
    /// The fate of the root tasks of `old` after a reload (see [`ReloadPolicy`]).
    fn reload_tasks(
        &mut self,
        old: &mut Loaded,
        new_rt: &mut Runtime<HostCtx>,
        new_bt: &[BType],
        forced_finish: bool,
        rep: &mut ReloadReport,
    ) {
        let roots = old.rt.vm().root_tasks();
        for (tref, owner, func) in roots {
            let fname = old.prog.funcs[func as usize].name.clone();
            let cancel = |old: &mut Loaded| old.rt.vm_mut().cancel(tref);
            let Some((bname, cname)) = fname.split_once("::") else {
                cancel(old);
                rep.tasks_aborted.push(fname);
                continue;
            };
            let (_, slot, gen16) = decode_owner(owner);
            let live = self.arenas.get(bname).and_then(|a| {
                a.slots
                    .get(slot as usize)
                    .filter(|s| s.live && (s.gen_ & 0xFFFF) as u16 == gen16)
                    .map(|s| (a.state[s.dense as usize], s.dense as usize))
            });
            let nbt = new_bt.iter().find(|b| b.name == bname);
            let (Some((state, _)), Some(nbt)) = (live, nbt) else {
                cancel(old); // the instance or its behaviour is gone
                continue;
            };
            let new_coro = nbt.hooks.coros.iter().find(|c| c.name == cname);
            let policy = if forced_finish {
                ReloadPolicy::Finish
            } else {
                new_coro.map_or(ReloadPolicy::Abort, |c| c.reload)
            };
            let label = format!("{bname}::{cname}");
            match policy {
                ReloadPolicy::Restart => {
                    cancel(old);
                    if let Some(c) = new_coro
                        && matches!(state, State::Active | State::Disabled)
                        && new_rt.vm_mut().spawn_task(c.func, owner).is_ok()
                    {
                        rep.tasks_restarted += 1;
                        if state == State::Disabled {
                            new_rt.vm_mut().pause_owner(owner, true);
                        }
                    }
                }
                ReloadPolicy::Abort => {
                    cancel(old);
                    rep.tasks_aborted.push(label);
                }
                ReloadPolicy::Finish => {
                    let same = old
                        .btypes
                        .iter()
                        .find(|b| b.name == bname)
                        .is_some_and(|o| layout_same(o, nbt));
                    if same {
                        rep.tasks_finished_on_old_code += 1;
                    } else {
                        cancel(old);
                        rep.tasks_aborted
                            .push(format!("{label} (the behaviour's fields changed)"));
                    }
                }
            }
        }
    }

    /// The owner of the instance at dense index `d` of behaviour `name`.
    fn owner_of(&self, name: &str, arena: &Arena, d: usize) -> Option<u64> {
        let tid = *self.type_ids.get(name)?;
        let slot = arena.slot_of[d];
        Some(owner_id(tid, slot, arena.slots[slot as usize].gen_))
    }

    /// Resume the coroutine tasks that are due, after the `on update` hooks: creation order,
    /// one pass per frame (the current version first, then versions with tasks finishing).
    fn run_task_pass(&mut self, world: &mut World, dt: f64) {
        let _span = bevy::log::info_span!("gobo_tasks").entered();
        let GoboRuntime {
            loaded,
            retired,
            arenas,
            problems,
            type_names,
            root_traps,
            ..
        } = self;
        let Some(ld) = loaded.as_mut() else { return };
        if ld.rt.vm().tasks().is_empty() && retired.iter().all(|r| r.rt.vm().tasks().is_empty()) {
            return;
        }
        world.increment_change_tick();
        let this_run = world.read_change_tick();
        let world_ptr = world as *mut World;
        let Loaded {
            rt, q, btypes, src, ..
        } = ld;
        q.this_run = this_run;
        q.dt = dt;
        let mut passes: Vec<(&mut Runtime<HostCtx>, &mut QState, &SourceMap)> =
            vec![(rt, &mut **q, &**src)];
        for r in retired.iter_mut() {
            let Loaded { rt, q, src, .. } = r;
            q.this_run = this_run;
            q.dt = dt;
            passes.push((rt, &mut **q, &**src));
        }
        for (rt, q, src) in passes {
            let mut host = Tasks {
                world: world_ptr,
                arenas,
                btypes,
                names: type_names,
                problems,
                root_traps,
                src,
            };
            let mut ctx = HostCtx {
                world: world_ptr,
                q: q as *mut QState,
            };
            let vm = rt.vm_mut();
            vm.begin_task_frame(dt);
            // SAFETY: the context points at the live world and the runtime's state
            unsafe { vm.run_tasks(&mut ctx as *mut HostCtx as *mut (), &mut host) };
        }
        retired.retain(|r| !r.rt.vm().tasks().is_empty());
    }

    /// The tests of the loaded script: `(function, name, is a coroutine)`. Only coroutine tests
    /// (`@test coro fn`) can run in the app: they wait in game time.
    pub fn tests(&self) -> Vec<(String, String, bool)> {
        let Some(l) = self.loaded.as_ref() else {
            return Vec::new();
        };
        l.tests
            .iter()
            .map(|(f, n)| {
                let coro = l
                    .prog
                    .func_index(f)
                    .is_some_and(|i| l.prog.funcs[i as usize].may_yield);
                (f.clone(), n.clone(), coro)
            })
            .collect()
    }

    /// Start the parameterless coroutine `function` as a **root task** (owner 0, no instance):
    /// how a `@test coro` runs in the app, in game time.
    pub fn spawn_root_task(&mut self, function: &str) -> Result<(), String> {
        let l = self.loaded.as_mut().ok_or("no script is loaded")?;
        let id = l
            .prog
            .func_index(function)
            .ok_or_else(|| format!("no function `{function}`"))?;
        l.rt.vm_mut()
            .spawn_task(id, 0)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// How many root tasks are alive.
    pub fn root_tasks_alive(&self) -> usize {
        self.loaded.as_ref().map_or(0, |l| {
            l.rt.vm()
                .task_infos()
                .iter()
                .filter(|t| t.owner == 0)
                .count()
        })
    }

    /// Start the coroutines marked `run` of the instance at dense index `d`.
    fn start_coros(&mut self, name: &str, d: usize) {
        let Some(bt) = self
            .loaded
            .as_ref()
            .and_then(|l| l.btypes.iter().find(|b| b.name == name))
        else {
            return;
        };
        let funcs: Vec<u32> = bt
            .hooks
            .coros
            .iter()
            .filter(|c| c.auto)
            .map(|c| c.func)
            .collect();
        if funcs.is_empty() {
            return;
        }
        let Some(owner) = self
            .arenas
            .get(name)
            .and_then(|a| self.owner_of(name, a, d))
        else {
            return;
        };
        if let Some(l) = self.loaded.as_mut() {
            for f in funcs {
                let _ = l.rt.vm_mut().spawn_task(f, owner);
            }
        }
    }

    /// How many coroutine tasks are alive and the heap bytes their saved state takes (records,
    /// stacks and frames), over every version of the script.
    pub fn task_stats(&self) -> (usize, usize) {
        self.loaded
            .iter()
            .chain(self.retired.iter())
            .map(|l| (l.rt.vm().tasks().len(), l.rt.vm().tasks().bytes()))
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
    }

    /// How many task resumes have happened in all (a counter).
    pub fn tasks_resumed(&self) -> u64 {
        self.loaded
            .iter()
            .chain(self.retired.iter())
            .map(|l| l.rt.vm().tasks().resumed_total())
            .sum()
    }

    /// Every live coroutine task, for the debugger ("waiting at line N").
    pub fn tasks(&self) -> Vec<TaskView> {
        let mut out = Vec::new();
        for ld in self.loaded.iter().chain(self.retired.iter()) {
            for t in ld.rt.vm().task_infos() {
                let (tid, slot, gen16) = decode_owner(t.owner);
                let behaviour = self.type_names.get(&tid).cloned().unwrap_or_default();
                let entity = self.arenas.get(&behaviour).and_then(|a| {
                    a.slots
                        .get(slot as usize)
                        .filter(|s| s.live && (s.gen_ & 0xFFFF) as u16 == gen16)
                        .map(|s| a.entities[s.dense as usize])
                });
                let stack: Vec<(String, u32)> = t
                    .stack
                    .iter()
                    .map(|(f, off)| (f.clone(), ld.src.line_col(*off).1 as u32))
                    .collect();
                let root = stack.last().map(|(f, _)| f.clone()).unwrap_or_default();
                out.push(TaskView {
                    entity,
                    behaviour,
                    root,
                    stack,
                    waiting: match t.wait {
                        Wait::Ready => "ready".to_string(),
                        Wait::Time(at) => format!("until {at:.3}s"),
                        Wait::Frame(f) => format!("until frame {f}"),
                        Wait::Join { race, pending } => format!(
                            "{} of {pending} branches",
                            if race { "first" } else { "all" }
                        ),
                    },
                    paused: t.paused,
                    branch: t.parent.is_some(),
                });
            }
        }
        out
    }

    /// Cancel the tasks of the instance that was removed (all versions of the script).
    fn cancel_tasks_of(&mut self, name: &str, h: Handle) {
        let Some(&tid) = self.type_ids.get(name) else {
            return;
        };
        let owner = owner_id(tid, h.slot, h.gen_);
        if let Some(l) = self.loaded.as_mut() {
            l.rt.vm_mut().cancel_owner(owner);
        }
        for r in self.retired.iter_mut() {
            r.rt.vm_mut().cancel_owner(owner);
        }
    }

    /// Freeze or release the tasks of an instance (disable and enable).
    fn pause_tasks_of(&mut self, owner: u64, paused: bool) {
        if let Some(l) = self.loaded.as_mut() {
            l.rt.vm_mut().pause_owner(owner, paused);
        }
        for r in self.retired.iter_mut() {
            r.rt.vm_mut().pause_owner(owner, paused);
        }
    }
}

// ---- the behaviour component's hooks ------------------------------------------------------------

fn on_add(mut world: DeferredWorld, ctx: HookContext) {
    let (entity, cid) = (ctx.entity, ctx.component_id);
    let (handle, reqs) = {
        // while a script runs the runtime is out of the world: nothing of ours is added then
        let Some(mut rt) = world.get_resource_mut::<GoboRuntime>() else {
            return;
        };
        let rt = rt.bypass_change_detection();
        let h = rt.add_instance(entity, cid);
        (h, rt.required_for(cid))
    };
    if let Some(h) = handle
        && let Some(mut m) = world.get_mut_by_id(entity, cid)
    {
        // SAFETY: the component is a `Handle`
        unsafe { *m.as_mut().as_ptr().cast::<Handle>() = h };
    }
    if !reqs.is_empty() {
        // `requires`: the required components are inserted when missing, with their defaults
        world.commands().queue(move |w: &mut World| {
            if let Ok(mut em) = w.get_entity_mut(entity) {
                for c in reqs {
                    c.insert_default(&mut em);
                }
            }
        });
    }
}

fn on_remove(mut world: DeferredWorld, ctx: HookContext) {
    let (entity, cid) = (ctx.entity, ctx.component_id);
    let handle = world.get_entity(entity).ok().and_then(|e| {
        e.get_by_id(cid).ok().map(|p| {
            // SAFETY: the component is a `Handle`
            unsafe { *p.as_ptr().cast::<Handle>() }
        })
    });
    let Some(h) = handle else { return };
    if let Some(mut rt) = world.get_resource_mut::<GoboRuntime>() {
        rt.bypass_change_detection().remove_instance(cid, h);
    }
}

impl GoboRuntime {
    fn add_instance(&mut self, e: Entity, cid: ComponentId) -> Option<Handle> {
        let name = self.by_component.get(&cid)?.clone();
        let words = match self.pending_blobs.remove(&(e, name.clone())) {
            Some(w) => w,
            None => self
                .loaded
                .as_ref()?
                .btypes
                .iter()
                .find(|b| b.name == name)?
                .defaults
                .clone(),
        };
        let rc_values = self
            .pending_rc
            .remove(&(e, name.clone()))
            .unwrap_or_else(|| self.rc.defaults(&name));
        let arena = self.arenas.get_mut(&name)?;
        let mut words = words;
        words[0] = e.to_bits();
        let h = arena.alloc(e, &words);
        if !rc_values.is_empty() {
            self.rc.values.insert((name, e), rc_values);
        }
        Some(h)
    }

    fn required_for(&self, cid: ComponentId) -> Vec<Arc<dyn ComponentCodec>> {
        let Some(name) = self.by_component.get(&cid) else {
            return Vec::new();
        };
        self.loaded
            .as_ref()
            .and_then(|l| l.btypes.iter().find(|b| &b.name == name))
            .map(|b| b.req.iter().map(|r| r.codec.clone()).collect())
            .unwrap_or_default()
    }

    fn remove_instance(&mut self, cid: ComponentId, h: Handle) {
        let Some(name) = self.by_component.get(&cid).cloned() else {
            return;
        };
        self.cancel_tasks_of(&name, h);
        let Some(arena) = self.arenas.get_mut(&name) else {
            return;
        };
        if let Some((words, ent, st)) = arena.free(h)
            && {
                self.rc.values.remove(&(name.clone(), ent));
                matches!(st, State::Active | State::Disabled)
            }
        {
            self.graveyard.push(Dead {
                behaviour: name,
                words,
            });
        }
    }
}

// ---- running hooks --------------------------------------------------------------------------------

/// Copy the required components of the instances in `only` (or all running ones) into their
/// slots, and remember them to see what the hook changed. The columns are resolved once per
/// table ([`Columns`]); an entity whose component is in a sparse set takes the dynamic path.
fn gather(world: &World, bt: &BType, arena: &mut Arena, only: Option<&[usize]>) {
    if bt.req.is_empty() {
        return;
    }
    let (stride, rw) = (arena.stride, arena.req_words);
    arena.req_snap.resize(arena.len() * rw, 0);
    let cids: Vec<ComponentId> = bt.req.iter().map(|r| r.cid).collect();
    let mut cols = Columns::new(world, &cids, new_tick());
    let mut one = |arena: &mut Arena, i: usize| {
        let base = i * stride;
        let e = arena.entities[i];
        if let Some(at) = cols.locate(e) {
            for (k, r) in bt.req.iter().enumerate() {
                // SAFETY: `at` is the row of `e` in a table of this world; the component is
                // of the codec's type
                unsafe {
                    r.codec.read(
                        cols.read(at, k),
                        &mut arena.data[base + r.off..base + r.off + r.w],
                    )
                };
            }
        } else if let Ok(er) = world.get_entity(e) {
            for r in &bt.req {
                if let Ok(p) = er.get_by_id(r.cid) {
                    // SAFETY: `p` is a live component of the codec's type
                    unsafe {
                        r.codec
                            .read(p, &mut arena.data[base + r.off..base + r.off + r.w])
                    };
                }
            }
        } else {
            return;
        }
        let snap = &mut arena.req_snap[i * rw..(i + 1) * rw];
        snap.copy_from_slice(&arena.data[base + 1..base + 1 + rw]);
    };
    match only {
        Some(idx) => {
            for &i in idx {
                one(arena, i);
            }
        }
        None => {
            for i in 0..arena.len() {
                if !arena.skip[i] {
                    one(arena, i);
                }
            }
        }
    }
}

/// Write back the required components a hook changed (`failed`: instances that trapped).
fn scatter(world: &mut World, bt: &BType, arena: &Arena, only: Option<&[usize]>, failed: &[usize]) {
    if bt.req.is_empty() {
        return;
    }
    let (stride, rw) = (arena.stride, arena.req_words);
    let this_run = world.read_change_tick();
    let cids: Vec<ComponentId> = bt.req.iter().map(|r| r.cid).collect();
    // the fast path writes through column pointers and marks the rows changed itself; the
    // columns are looked up through a shared borrow while `world` stays exclusively ours
    // the fast path writes through column pointers and marks the rows changed itself; the
    // columns are looked up through a shared view of the world that ends with the fast loop
    let wr: *mut World = world;
    let mut slow: Vec<usize> = Vec::new();
    {
        // SAFETY: `wr` is `world`, a live `&mut World` we hold exclusively; this shared view is
        // dropped before the world is used mutably again
        let mut cols = Columns::new(unsafe { &*wr }, &cids, this_run);
        let mut one = |i: usize| {
            if failed.contains(&i) {
                return;
            }
            let base = i * stride;
            let cur = &arena.data[base + 1..base + 1 + rw];
            let snap = &arena.req_snap[i * rw..(i + 1) * rw];
            if cur == snap {
                return;
            }
            let Some(at) = cols.locate(arena.entities[i]) else {
                slow.push(i);
                return;
            };
            for (k, r) in bt.req.iter().enumerate() {
                let (a, b) = (r.off - 1, r.off - 1 + r.w);
                if cur[a..b] == snap[a..b] {
                    continue;
                }
                // SAFETY: `at` is the row of the entity in a table of this world and we hold
                // `&mut World`: nothing else reads or writes the column
                unsafe {
                    r.codec.write(
                        cols.write(at, k),
                        &arena.data[base + r.off..base + r.off + r.w],
                    )
                };
            }
        };
        match only {
            Some(idx) => idx.iter().for_each(|&i| one(i)),
            None => (0..arena.len())
                .filter(|&i| !arena.skip[i])
                .for_each(&mut one),
        }
    }
    // entities whose component is not in a table column: the dynamic path
    for i in slow {
        let base = i * stride;
        let cur = &arena.data[base + 1..base + 1 + rw];
        let snap = &arena.req_snap[i * rw..(i + 1) * rw];
        let Ok(mut em) = world.get_entity_mut(arena.entities[i]) else {
            continue;
        };
        for r in &bt.req {
            let (a, b) = (r.off - 1, r.off - 1 + r.w);
            if cur[a..b] == snap[a..b] {
                continue;
            }
            if let Ok(mut m) = em.get_mut_by_id(r.cid) {
                // SAFETY: a live component of the codec's type; the write marks it changed
                unsafe {
                    r.codec
                        .write(m.as_mut(), &arena.data[base + r.off..base + r.off + r.w])
                };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fault(
    problems: &mut Vec<Problem>,
    arena: &mut Arena,
    bt: &BType,
    i: usize,
    hook: &str,
    err: &gobo_core::vm::ScriptError,
    src: &SourceMap,
) {
    arena.set_state(i, State::Faulted);
    problems.push(Problem {
        kind: ProblemKind::BehaviourFault,
        subject: bt.name.clone(),
        entity: Some(arena.entities[i]),
        hook: hook.to_string(),
        message: err.render_map(src).trim_end().to_string(),
    });
}

/// Run `func` for every running instance of `bt`, in one VM entry.
#[allow(clippy::too_many_arguments)]
fn exec_all(
    rt: &mut Runtime<HostCtx>,
    q: &mut QState,
    world: &mut World,
    bt: &BType,
    arena: &mut Arena,
    func: u32,
    extra: &[u64],
    problems: &mut Vec<Problem>,
    src: &SourceMap,
    hook: &str,
) -> usize {
    if arena.len() == 0 {
        return 0;
    }
    world.increment_change_tick();
    q.this_run = world.read_change_tick();
    gather(world, bt, arena, None);
    let mut traps: Vec<(usize, gobo_core::vm::ScriptError)> = Vec::new();
    let mut ctx = HostCtx {
        world: world as *mut World,
        q: q as *mut QState,
    };
    let stride = arena.stride;
    let who = &arena.entities;
    let caller = &mut q.caller as *mut Option<Entity>;
    let ran = rt
        .call_batch_isolated(
            &mut ctx,
            func,
            &mut arena.data,
            stride,
            extra,
            &arena.skip,
            // SAFETY: the VM runs on this thread, between two calls of this closure nothing else touches `q`
            &mut |i| unsafe { *caller = who.get(i).copied() },
            &mut |i, e| traps.push((i, e)),
        )
        .unwrap_or(0);
    q.caller = None;
    let failed: Vec<usize> = traps.iter().map(|(i, _)| *i).collect();
    scatter(world, bt, arena, None, &failed);
    for (i, e) in &traps {
        fault(problems, arena, bt, *i, hook, e, src);
    }
    ran
}

/// Run `func` for the instances `idxs` only (they need not be running: `start` runs on pending
/// ones), `extra` after the instance.
#[allow(clippy::too_many_arguments)]
fn exec_subset(
    rt: &mut Runtime<HostCtx>,
    q: &mut QState,
    world: &mut World,
    bt: &BType,
    arena: &mut Arena,
    func: u32,
    idxs: &[usize],
    extra: &[u64],
    problems: &mut Vec<Problem>,
    src: &SourceMap,
    hook: &str,
) {
    if idxs.is_empty() {
        return;
    }
    world.increment_change_tick();
    q.this_run = world.read_change_tick();
    gather(world, bt, arena, Some(idxs));
    let stride = arena.stride;
    let mut tmp: Vec<u64> = Vec::with_capacity(idxs.len() * stride);
    for &i in idxs {
        tmp.extend_from_slice(&arena.data[i * stride..(i + 1) * stride]);
    }
    let mut traps: Vec<(usize, gobo_core::vm::ScriptError)> = Vec::new();
    let mut ctx = HostCtx {
        world: world as *mut World,
        q: q as *mut QState,
    };
    let who = &arena.entities;
    let caller = &mut q.caller as *mut Option<Entity>;
    let _ = rt.call_batch_isolated(
        &mut ctx,
        func,
        &mut tmp,
        stride,
        extra,
        &[],
        // SAFETY: as in `exec_all`
        &mut |j| unsafe { *caller = idxs.get(j).and_then(|&i| who.get(i).copied()) },
        &mut |j, e| traps.push((j, e)),
    );
    q.caller = None;
    let failed_j: Vec<usize> = traps.iter().map(|(j, _)| *j).collect();
    for (j, &i) in idxs.iter().enumerate() {
        if !failed_j.contains(&j) {
            arena.data[i * stride..(i + 1) * stride]
                .copy_from_slice(&tmp[j * stride..(j + 1) * stride]);
        }
    }
    let failed: Vec<usize> = failed_j.iter().map(|&j| idxs[j]).collect();
    scatter(world, bt, arena, Some(idxs), &failed);
    for (j, e) in &traps {
        fault(problems, arena, bt, idxs[*j], hook, e, src);
    }
}

impl GoboRuntime {
    /// Run a hook of behaviour type `bi` for all its running instances. Returns how many ran.
    fn run_hook_all(
        &mut self,
        world: &mut World,
        bi: usize,
        sel: impl Fn(&Hooks) -> Option<u32>,
        extra: &[u64],
    ) -> usize {
        let GoboRuntime {
            loaded,
            arenas,
            problems,
            ..
        } = self;
        let Some(ld) = loaded.as_mut() else { return 0 };
        let Loaded {
            rt, q, btypes, src, ..
        } = ld;
        let bt = &btypes[bi];
        let (Some(func), Some(arena)) = (sel(&bt.hooks), arenas.get_mut(&bt.name)) else {
            return 0;
        };
        // a span per behaviour type: with a `trace` build of Bevy the trace says which scripts cost the frame
        let _span = bevy::log::info_span!("gobo_hook", behaviour = %bt.name).entered();
        exec_all(rt, q, world, bt, arena, func, extra, problems, src, "hook")
    }

    fn frame_dt(&self, world: &World) -> f64 {
        self.dt_override
            .or_else(|| world.get_resource::<Time>().map(|t| t.delta_secs_f64()))
            .unwrap_or(1.0 / 60.0)
    }

    fn run_systems(&mut self, world: &mut World, ranks: &[usize], dt: f64) {
        let GoboRuntime {
            loaded, problems, ..
        } = self;
        let Some(ld) = loaded.as_mut() else { return };
        let Loaded {
            rt,
            q,
            systems,
            src,
            ..
        } = ld;
        for s in systems.iter_mut() {
            if s.faulted || !ranks.contains(&s.schedule) {
                continue;
            }
            world.increment_change_tick();
            q.last_run = s.last_run;
            q.this_run = world.read_change_tick();
            q.dt = dt;
            let args = [dt.to_bits()];
            let args: &[u64] = if s.dt { &args } else { &[] };
            let _span = bevy::log::info_span!("gobo_system", system = %s.name).entered();
            let mut ctx = HostCtx {
                world: world as *mut World,
                q: &mut **q as *mut QState,
            };
            // SAFETY: the context points at the live world and the runtime's state
            let r = unsafe {
                rt.vm_mut()
                    .call(&mut ctx as *mut HostCtx as *mut (), s.func, args, &mut [])
            };
            s.last_run = q.this_run;
            if let Err(e) = r {
                s.faulted = true;
                problems.push(Problem {
                    kind: ProblemKind::SystemFault,
                    subject: s.name.clone(),
                    entity: None,
                    hook: "system".into(),
                    message: e.render_map(src).trim_end().to_string(),
                });
            }
        }
    }

    fn set_time(&mut self, dt: f64) {
        self.elapsed += dt;
        if let Some(l) = self.loaded.as_mut() {
            l.q.dt = dt;
            l.q.elapsed = self.elapsed;
        }
    }

    /// `on enable` and `on start` of the instances added since the last stage, and the
    /// enable/disable toggles.
    fn run_starts(&mut self, world: &mut World) {
        let n = self.loaded.as_ref().map_or(0, |l| l.btypes.len());
        // coroutine `run`s to start once `on start` has run, and tasks to freeze or release
        let mut to_start: Vec<(String, usize)> = Vec::new();
        let mut pauses: Vec<(u64, bool)> = Vec::new();
        for bi in 0..n {
            let name = self.loaded.as_ref().unwrap().btypes[bi].name.clone();
            let toggles: Vec<(u32, bool)> = {
                let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.toggles)
                    .into_iter()
                    .partition(|(n, _, _)| *n == name);
                self.toggles = rest;
                mine.into_iter().map(|(_, s, on)| (s, on)).collect()
            };
            for (slot, on) in toggles {
                let GoboRuntime {
                    loaded,
                    arenas,
                    problems,
                    ..
                } = self;
                let ld = loaded.as_mut().unwrap();
                let Loaded {
                    rt, q, btypes, src, ..
                } = ld;
                let bt = &btypes[bi];
                let Some(arena) = arenas.get_mut(&name) else {
                    continue;
                };
                let Some(s) = arena.slots.get(slot as usize).filter(|s| s.live) else {
                    continue;
                };
                let d = s.dense as usize;
                let (from_ok, to) = if on {
                    (arena.state[d] == State::Disabled, State::Active)
                } else {
                    (arena.state[d] == State::Active, State::Disabled)
                };
                if !from_ok {
                    continue;
                }
                let hook = if on {
                    bt.hooks.enable
                } else {
                    bt.hooks.disable
                };
                if let Some(f) = hook {
                    exec_subset(
                        rt,
                        q,
                        world,
                        bt,
                        arena,
                        f,
                        &[d],
                        &[],
                        problems,
                        src,
                        if on { "enable" } else { "disable" },
                    );
                }
                if arena.state[d] != State::Faulted {
                    arena.set_state(d, to);
                    if let Some(&tid) = self.type_ids.get(&name) {
                        let gen_ = arena.slots[slot as usize].gen_;
                        // disabled: the tasks are paused with their timers frozen
                        pauses.push((owner_id(tid, slot, gen_), !on));
                    }
                }
            }
            for (o, p) in std::mem::take(&mut pauses) {
                self.pause_tasks_of(o, p);
            }
            let GoboRuntime {
                loaded,
                arenas,
                problems,
                ..
            } = self;
            let ld = loaded.as_mut().unwrap();
            let Loaded {
                rt, q, btypes, src, ..
            } = ld;
            let bt = &btypes[bi];
            let Some(arena) = arenas.get_mut(&name) else {
                continue;
            };
            let idxs: Vec<usize> = std::mem::take(&mut arena.pending)
                .into_iter()
                .filter_map(|s| {
                    let e = arena.slots.get(s as usize)?;
                    (e.live && arena.state[e.dense as usize] == State::Pending)
                        .then_some(e.dense as usize)
                })
                .collect();
            if idxs.is_empty() {
                continue;
            }
            for (hook, name) in [(bt.hooks.enable, "enable"), (bt.hooks.start, "start")] {
                if let Some(f) = hook {
                    let live: Vec<usize> = idxs
                        .iter()
                        .copied()
                        .filter(|&i| arena.state[i] == State::Pending)
                        .collect();
                    exec_subset(rt, q, world, bt, arena, f, &live, &[], problems, src, name);
                }
            }
            for &i in &idxs {
                if arena.state[i] == State::Pending {
                    arena.set_state(i, State::Active);
                    to_start.push((name.clone(), i));
                }
            }
        }
        for (name, d) in to_start {
            self.start_coros(&name, d);
        }
    }

    /// `on change(c: C, of: field)`: run the handler of every instance whose watched component
    /// changed since the hook last ran.
    fn run_changes(&mut self, world: &mut World) {
        let _span = bevy::log::info_span!("gobo_changes").entered();
        let n = self.loaded.as_ref().map_or(0, |l| l.btypes.len());
        for bi in 0..n {
            let nch = self.loaded.as_ref().unwrap().btypes[bi].hooks.changes.len();
            for c in 0..nch {
                let (func, cid, of_off, codec, last_run, name) = {
                    let bt = &self.loaded.as_ref().unwrap().btypes[bi];
                    let ch = &bt.hooks.changes[c];
                    (
                        ch.func,
                        ch.cid,
                        ch.of_off,
                        ch.codec.clone(),
                        ch.last_run,
                        bt.name.clone(),
                    )
                };
                world.increment_change_tick();
                let this_run = world.read_change_tick();
                let GoboRuntime {
                    loaded,
                    arenas,
                    problems,
                    ..
                } = self;
                let ld = loaded.as_mut().unwrap();
                let Loaded {
                    rt, q, btypes, src, ..
                } = ld;
                let bt = &btypes[bi];
                let Some(arena) = arenas.get_mut(&name) else {
                    continue;
                };
                for i in 0..arena.len() {
                    if arena.skip[i] {
                        continue;
                    }
                    let owner = match of_off {
                        Some(o) => Entity::from_bits(arena.data[i * arena.stride + o]),
                        None => arena.entities[i],
                    };
                    let Ok(er) = world.get_entity(owner) else {
                        continue;
                    };
                    let changed = er
                        .get_change_ticks_by_id(cid)
                        .is_some_and(|t| t.is_changed(last_run, this_run));
                    if !changed {
                        continue;
                    }
                    let mut words = vec![0u64; codec.slots()];
                    if let Ok(p) = er.get_by_id(cid) {
                        // SAFETY: a live component of the codec's type
                        unsafe { codec.read(p, &mut words) };
                    }
                    exec_subset(
                        rt,
                        q,
                        world,
                        bt,
                        arena,
                        func,
                        &[i],
                        &words,
                        problems,
                        src,
                        "change",
                    );
                }
                self.loaded.as_mut().unwrap().btypes[bi].hooks.changes[c].last_run = this_run;
            }
        }
    }

    /// Deliver the events and messages scripts and Rust sent: entity-targeted handlers get
    /// their event, every running instance with a handler gets each message. Handlers may send
    /// more; delivery repeats a few rounds.
    fn deliver(&mut self, world: &mut World) {
        let _span = bevy::log::info_span!("gobo_deliver").entered();
        for _round in 0..8 {
            let Some(ld) = self.loaded.as_mut() else {
                return;
            };
            let mut events = std::mem::take(&mut ld.q.events);
            let msgs = std::mem::take(&mut ld.q.messages);
            for ext in std::mem::take(&mut self.ext_events) {
                let ld = self.loaded.as_ref().unwrap();
                if let Some(ty) = ld.prog.ecs.events.iter().position(|e| e.name == ext.name) {
                    events.push(PendingEvent {
                        ty,
                        target: ext.target,
                        cause: ext.cause,
                        words: ext.words,
                        received: ext.received,
                        echo: false,
                    });
                }
            }
            let mut msgs = msgs;
            for (name, words) in std::mem::take(&mut self.ext_messages) {
                let ld = self.loaded.as_ref().unwrap();
                if let Some(ty) = ld.prog.ecs.messages.iter().position(|m| m.name == name) {
                    msgs.push(PendingMessage {
                        ty,
                        words,
                        host: true,
                    });
                }
            }
            // a script's `send` of a message Rust registered also goes to Bevy's `Messages<M>`
            for m in msgs.iter().filter(|m| !m.host) {
                let name = self.loaded.as_ref().unwrap().prog.ecs.messages[m.ty]
                    .name
                    .clone();
                if let Some(w) = self.msg_writers.get(&name).cloned() {
                    let id = w(world, &m.words);
                    self.own_msgs.insert((name, id));
                }
            }
            if events.is_empty() && msgs.is_empty() {
                return;
            }
            let nb = self.loaded.as_ref().unwrap().btypes.len();
            for ev in &events {
                let ld = self.loaded.as_mut().unwrap();
                if crate::relay::leaves(world, &ld.prog, ev) {
                    continue;
                }
                ld.q.cause = ev.cause;
                ld.q.echo = (ev.received || ev.echo)
                    && world.get::<crate::relay::Proxy>(ev.target).is_some();
                for bi in 0..nb {
                    let GoboRuntime {
                        loaded,
                        arenas,
                        problems,
                        ..
                    } = self;
                    let ld = loaded.as_mut().unwrap();
                    let Loaded {
                        rt, q, btypes, src, ..
                    } = ld;
                    let bt = &btypes[bi];
                    let Some(&(_, func)) = bt.hooks.events.iter().find(|(t, _)| *t == ev.ty) else {
                        continue;
                    };
                    let Some(arena) = arenas.get_mut(&bt.name) else {
                        continue;
                    };
                    let Some(d) = arena.dense_of_entity(ev.target) else {
                        continue;
                    };
                    if arena.state[d] == State::Active {
                        exec_subset(
                            rt,
                            q,
                            world,
                            bt,
                            arena,
                            func,
                            &[d],
                            &ev.words,
                            problems,
                            src,
                            "event",
                        );
                    }
                }
            }
            let q = &mut self.loaded.as_mut().unwrap().q;
            (q.cause, q.echo) = (None, false);
            for m in &msgs {
                for bi in 0..nb {
                    let func = self.loaded.as_ref().unwrap().btypes[bi]
                        .hooks
                        .messages
                        .iter()
                        .find(|(t, _)| *t == m.ty)
                        .map(|(_, f)| *f);
                    if let Some(f) = func {
                        let w = m.words.clone();
                        let GoboRuntime {
                            loaded,
                            arenas,
                            problems,
                            ..
                        } = self;
                        let ld = loaded.as_mut().unwrap();
                        let Loaded {
                            rt, q, btypes, src, ..
                        } = ld;
                        let bt = &btypes[bi];
                        if let Some(arena) = arenas.get_mut(&bt.name) {
                            exec_all(rt, q, world, bt, arena, f, &w, problems, src, "message");
                        }
                    }
                }
            }
        }
    }

    /// The behaviours scripts asked to attach (`spawn(.., Ship)`), by name.
    pub(crate) fn take_attaches(&mut self) -> Vec<(Entity, String, Vec<u64>)> {
        let Some(l) = self.loaded.as_mut() else {
            return Vec::new();
        };
        std::mem::take(&mut l.q.attach)
            .into_iter()
            .filter_map(|(e, i, init)| Some((e, l.q.behaviour_names.get(i)?.clone(), init)))
            .collect()
    }

    /// Lay the words of a spawn literal (`Ship { speed: 12.0 }`, see `OP_ATTACH`) over the
    /// instance words: they are the plain `export` fields, in declaration order.
    pub(crate) fn overlay_init(&self, name: &str, words: &mut [u64], init: &[u64]) {
        let Some(bt) = self.btype(name) else { return };
        let mut at = 0usize;
        for f in bt.fields.iter().filter(|f| f.export) {
            if at + f.w > init.len() {
                break;
            }
            words[f.off..f.off + f.w].copy_from_slice(&init[at..at + f.w]);
            at += f.w;
        }
    }

    pub(crate) fn take_despawns(&mut self) -> Vec<Entity> {
        self.loaded
            .as_mut()
            .map(|l| std::mem::take(&mut l.q.despawns))
            .unwrap_or_default()
    }

    /// One frame of the script stage, in the proposal's order: reloads, `on start`, script
    /// systems, `on change`, `on update` in bulk, events and messages. (Due tasks come with
    /// coroutines in L3; `on destroy` runs after the stage's despawns, in [`Self::run_destroy`].)
    pub(crate) fn run_main(&mut self, world: &mut World) {
        for sources in std::mem::take(&mut self.pending_reloads) {
            let _ = self.load_project(world, &sources);
        }
        if self.loaded.is_none() {
            return;
        }
        let dt = self.frame_dt(world);
        self.set_time(dt);
        self.run_starts(world);
        self.run_systems(world, &[0, 1, 2], dt);
        self.run_changes(world);
        let n = self.loaded.as_ref().map_or(0, |l| l.btypes.len());
        for bi in 0..n {
            self.run_hook_all(world, bi, |h| h.update, &[dt.to_bits()]);
        }
        // due coroutine tasks, after every `on update`, in creation order
        self.run_task_pass(world, dt);
        self.deliver(world);
    }

    /// `fixed_update` hooks and the systems scheduled in `FixedUpdate`, with the fixed `dt`.
    pub(crate) fn run_fixed(&mut self, world: &mut World) {
        if self.loaded.is_none() {
            return;
        }
        let dt = world
            .get_resource::<Time<Fixed>>()
            .map_or(self.fixed_dt, |t| t.delta_secs_f64());
        if let Some(l) = self.loaded.as_mut() {
            l.q.dt = dt;
        }
        self.run_systems(world, &[4], dt);
        let n = self.loaded.as_ref().map_or(0, |l| l.btypes.len());
        for bi in 0..n {
            self.run_hook_all(world, bi, |h| h.fixed_update, &[dt.to_bits()]);
        }
        self.deliver(world);
    }

    /// `late_update` hooks and the systems scheduled in `PostUpdate` and `Last`.
    pub(crate) fn run_late(&mut self, world: &mut World) {
        if self.loaded.is_none() {
            return;
        }
        let dt = self.frame_dt(world);
        if let Some(l) = self.loaded.as_mut() {
            l.q.dt = dt;
        }
        self.run_systems(world, &[3, 5], dt);
        let n = self.loaded.as_ref().map_or(0, |l| l.btypes.len());
        for bi in 0..n {
            self.run_hook_all(world, bi, |h| h.late_update, &[dt.to_bits()]);
        }
        self.deliver(world);
    }

    /// `on destroy` for the behaviours removed since the last stage (their instance is gone from
    /// the arena; the hook sees the state it had).
    pub(crate) fn run_destroy(&mut self, world: &mut World) {
        let dead = std::mem::take(&mut self.graveyard);
        for d in dead {
            let GoboRuntime {
                loaded, problems, ..
            } = self;
            let Some(ld) = loaded.as_mut() else { continue };
            let Loaded {
                rt, q, btypes, src, ..
            } = ld;
            let Some(bt) = btypes.iter().find(|b| b.name == d.behaviour) else {
                continue;
            };
            let Some(func) = bt.hooks.destroy else {
                continue;
            };
            let mut words = d.words;
            let stride = bt.stride;
            let mut ctx = HostCtx {
                world: world as *mut World,
                q: &mut **q as *mut QState,
            };
            let mut trap = None;
            let _ = rt.call_batch_isolated(
                &mut ctx,
                func,
                &mut words,
                stride,
                &[],
                &[],
                &mut |_| {},
                &mut |_, e| trap = Some(e),
            );
            if let Some(e) = trap {
                problems.push(Problem {
                    kind: ProblemKind::BehaviourFault,
                    subject: bt.name.clone(),
                    entity: None,
                    hook: "destroy".into(),
                    message: e.render_map(src).trim_end().to_string(),
                });
            }
        }
    }
}

// ---- scenes and values -------------------------------------------------------------------------

impl GoboRuntime {
    pub(crate) fn behaviour_cid(&self, name: &str) -> Option<ComponentId> {
        self.behaviour_cids.get(name).copied()
    }

    /// The Bevy component a behaviour type is stored as (to remove it from an entity).
    pub fn behaviour_component_id(&self, name: &str) -> Option<ComponentId> {
        self.behaviour_cid(name)
    }

    /// Send the script event `name` to `target` from Rust (`on event(e: Name)` handlers run at the
    /// next script stage).
    pub fn send_event(&mut self, name: &str, target: Entity, v: &Value) -> Result<(), String> {
        let ld = self
            .loaded
            .as_ref()
            .ok_or_else(|| "no script is loaded".to_string())?;
        let ty = ld
            .prog
            .struct_ty(name)
            .ok_or_else(|| format!("no event named `{name}`"))?;
        let words = ld.prog.encode_flat(ty, v)?;
        self.push_event(name, target, None, words, false);
        Ok(())
    }

    pub(crate) fn push_event(
        &mut self,
        name: &str,
        target: Entity,
        cause: Option<Entity>,
        words: Vec<u64>,
        received: bool,
    ) {
        self.ext_events.push(ExtEvent {
            name: name.to_string(),
            target,
            cause,
            words,
            received,
        });
    }

    /// Does the behaviour `name` have a plain method `method` (`fn pause(var self)`, no other
    /// parameter, not a `coro`) that [`GoboRuntime::call_method`] can call?
    pub fn has_method(&self, name: &str, method: &str) -> bool {
        self.loaded
            .as_ref()
            .and_then(|ld| ld.prog.func_index(&format!("{name}::{method}")))
            .is_some()
    }

    /// Call the method `method` of the behaviour `name` on the instance of `e`, now, in one VM entry
    /// (a UI button's `on_click: "pause"`). The method takes only `self`; what it asks for (`spawn`,
    /// `e.despawn()`, `send`, `scene::change`) is carried out by the next script stage, like a hook's.
    pub fn call_method(
        &mut self,
        world: &mut World,
        e: Entity,
        name: &str,
        method: &str,
    ) -> Result<(), String> {
        let GoboRuntime {
            loaded,
            arenas,
            problems,
            ..
        } = self;
        let ld = loaded
            .as_mut()
            .ok_or_else(|| "no script is loaded".to_string())?;
        let Loaded {
            rt,
            q,
            btypes,
            src,
            prog,
            ..
        } = ld;
        let bt = btypes
            .iter()
            .find(|b| b.name == name)
            .ok_or_else(|| format!("no behaviour named `{name}` is loaded"))?;
        let func = prog
            .func_index(&format!("{name}::{method}"))
            .ok_or_else(|| format!("`{name}` has no method `{method}`"))?;
        let arena = arenas
            .get_mut(name)
            .ok_or_else(|| format!("no behaviour named `{name}`"))?;
        let d = arena
            .dense_of_entity(e)
            .ok_or_else(|| format!("{e} has no `{name}`"))?;
        exec_subset(
            rt,
            q,
            world,
            bt,
            arena,
            func,
            &[d],
            &[],
            problems,
            src,
            method,
        );
        Ok(())
    }

    pub(crate) fn stash_rc(&mut self, e: Entity, name: &str, values: Vec<Value>) {
        self.pending_rc.insert((e, name.to_string()), values);
    }

    /// The values of the reference-counted fields of a new instance: the defaults, with the
    /// exports a scene blob sets.
    pub(crate) fn instance_rc(&self, name: &str, ron: Option<&str>) -> Result<Vec<Value>, String> {
        let mut out = self.rc.defaults(name);
        let (Some(text), Some(ld)) = (ron, self.loaded.as_ref()) else {
            return Ok(out);
        };
        let v = ld.table.read_instance(name, text)?;
        if let Some(layout) = self.rc.layouts.get(name) {
            for (i, f) in layout.iter().enumerate().filter(|(_, f)| f.export) {
                if let Some(val) = v.field(&f.name) {
                    out[i] = crate::from_scene(&f.tyref, val.clone(), &self.scene_ids)?;
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn stash_blob(&mut self, e: Entity, name: &str, words: Vec<u64>) {
        self.pending_blobs.insert((e, name.to_string()), words);
    }

    fn btype(&self, name: &str) -> Option<&BType> {
        self.loaded.as_ref()?.btypes.iter().find(|b| b.name == name)
    }

    /// The words of a new instance: the defaults, with the exports a scene blob sets.
    pub(crate) fn instance_words(&self, name: &str, ron: Option<&str>) -> Result<Vec<u64>, String> {
        let ld = self
            .loaded
            .as_ref()
            .ok_or_else(|| "no script is loaded".to_string())?;
        let bt = self
            .btype(name)
            .ok_or_else(|| format!("no behaviour named `{name}` is loaded"))?;
        let mut words = bt.defaults.clone();
        if let Some(text) = ron {
            let v = ld.table.read_instance(name, text)?;
            for f in bt.fields.iter().filter(|f| f.export) {
                if let Some(val) = v.field(&f.name) {
                    let val = crate::from_scene(&f.tyref, val.clone(), &self.scene_ids)?;
                    let w = ld.prog.encode_flat(f.ty, &val)?;
                    words[f.off..f.off + f.w].copy_from_slice(&w);
                }
            }
        }
        Ok(words)
    }

    pub(crate) fn instance_value(&self, e: Entity, name: &str) -> Option<Value> {
        let (ld, bt) = (self.loaded.as_ref()?, self.btype(name)?);
        let a = self.arenas.get(name)?;
        let d = a.dense_of_entity(e)?;
        let ty = ld.prog.struct_ty(&bt.name)?;
        let flat = ld
            .prog
            .decode_flat(ty, &a.data[d * a.stride..(d + 1) * a.stride]);
        // the reference-counted fields follow the flat ones
        match (flat, self.rc.values.get(&(name.to_string(), e))) {
            (Value::Struct(mut fields), Some(vals)) => {
                for (f, v) in bt.rc.iter().zip(vals) {
                    fields.push((f.name.clone(), v.clone()));
                }
                Some(Value::Struct(fields))
            }
            (flat, _) => Some(flat),
        }
    }

    pub(crate) fn instance_ron(&self, e: Entity, name: &str) -> Option<String> {
        let ld = self.loaded.as_ref()?;
        let v = self.instance_value(e, name)?;
        let desc = ld.table.find(name)?;
        let rev: HashMap<Entity, String> = self
            .scene_ids
            .iter()
            .map(|(k, v)| (*v, k.clone()))
            .collect();
        let Value::Struct(fields) = v else {
            return None;
        };
        let fields = fields
            .into_iter()
            .map(|(n, val)| {
                let val = match desc.fields.iter().find(|f| f.name == n) {
                    Some(f) => crate::to_scene(&f.ty, val, &rev),
                    None => val,
                };
                (n, val)
            })
            .collect();
        ld.table.write_instance(name, &Value::Struct(fields))
    }

    pub(crate) fn set_field(
        &mut self,
        e: Entity,
        name: &str,
        field: &str,
        v: Value,
    ) -> Result<(), String> {
        // a reference-counted field is a value in the store
        if let Some(i) = self
            .btype(name)
            .and_then(|bt| bt.rc.iter().position(|f| f.name == field))
        {
            let slot = self
                .rc
                .values
                .get_mut(&(name.to_string(), e))
                .and_then(|vs| vs.get_mut(i))
                .ok_or_else(|| format!("{e} has no `{name}`"))?;
            *slot = v;
            return Ok(());
        }
        let (off, w, ty) = {
            let bt = self
                .btype(name)
                .ok_or_else(|| format!("no behaviour named `{name}` is loaded"))?;
            let f = bt
                .fields
                .iter()
                .find(|f| f.name == field)
                .ok_or_else(|| format!("`{name}` has no field `{field}`"))?;
            (f.off, f.w, f.ty)
        };
        let words = self.loaded.as_ref().unwrap().prog.encode_flat(ty, &v)?;
        let a = self
            .arenas
            .get_mut(name)
            .ok_or_else(|| format!("no behaviour named `{name}`"))?;
        let d = a
            .dense_of_entity(e)
            .ok_or_else(|| format!("{e} has no `{name}`"))?;
        let at = d * a.stride + off;
        a.data[at..at + w].copy_from_slice(&words);
        Ok(())
    }

    pub(crate) fn toggle(&mut self, e: Entity, name: &str, on: bool) -> bool {
        let Some(a) = self.arenas.get(name) else {
            return false;
        };
        let Some(&slot) = a.by_entity.get(&e) else {
            return false;
        };
        self.toggles.push((name.to_string(), slot, on));
        true
    }

    pub(crate) fn resume(&mut self, e: Entity, name: &str) -> bool {
        let Some(a) = self.arenas.get_mut(name) else {
            return false;
        };
        let Some(d) = a.dense_of_entity(e) else {
            return false;
        };
        if a.state[d] != State::Faulted {
            return false;
        }
        a.set_state(d, State::Active);
        self.problems
            .retain(|p| !(p.entity == Some(e) && p.subject == name));
        // a fault ended the behaviour's tasks: its `run` starts again
        self.start_coros(name, d);
        true
    }

    pub(crate) fn component_words(
        &self,
        name: &str,
        ron: &str,
    ) -> Result<(Vec<u64>, Arc<dyn ComponentCodec>), String> {
        let ld = self
            .loaded
            .as_ref()
            .ok_or_else(|| "no script is loaded".to_string())?;
        let codec = self
            .codec_ix
            .get(name)
            .map(|&i| self.codecs[i].clone())
            .ok_or_else(|| format!("no component named `{name}`"))?;
        let v = ld.table.read_instance(name, ron)?;
        let desc = ld.table.find(name);
        let v = match (v, desc) {
            (Value::Struct(fs), Some(d)) => Value::Struct(
                fs.into_iter()
                    .map(|(n, x)| {
                        let x = match d.fields.iter().find(|f| f.name == n) {
                            Some(f) => crate::from_scene(&f.ty, x, &self.scene_ids)?,
                            None => x,
                        };
                        Ok((n, x))
                    })
                    .collect::<Result<_, String>>()?,
            ),
            (v, _) => v,
        };
        let ty = ld
            .prog
            .struct_ty(name)
            .ok_or_else(|| format!("no component named `{name}`"))?;
        Ok((ld.prog.encode_flat(ty, &v)?, codec))
    }

    pub(crate) fn codec(&self, name: &str) -> Option<&Arc<dyn ComponentCodec>> {
        self.codec_ix.get(name).map(|&i| &self.codecs[i])
    }

    pub(crate) fn component_value(&self, world: &World, e: Entity, name: &str) -> Option<Value> {
        let ld = self.loaded.as_ref()?;
        let codec = self.codec_ix.get(name).map(|&i| self.codecs[i].clone())?;
        let p = world
            .get_entity(e)
            .ok()?
            .get_by_id(codec.component_id())
            .ok()?;
        let mut words = vec![0u64; codec.slots()];
        // SAFETY: a live component of the codec's type
        unsafe { codec.read(p, &mut words) };
        let ty = ld.prog.struct_ty(name)?;
        Some(ld.prog.decode_flat(ty, &words))
    }
}
