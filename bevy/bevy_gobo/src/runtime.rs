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
use gobo_core::ecs::{BehaviourInfo, HookKind};
use gobo_core::schema::{FieldDesc, TypeRef, TypeTable, Value};
use gobo_core::ty::Ty;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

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
}

pub(crate) struct BType {
    name: String,
    info: BehaviourInfo,
    stride: usize,
    fields: Vec<FieldRt>,
    defaults: Vec<u64>,
    req: Vec<Req>,
    hooks: Hooks,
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

struct Loaded {
    src: String,
    rt: Runtime<HostCtx>,
    prog: Arc<Program>,
    table: TypeTable,
    btypes: Vec<BType>,
    systems: Vec<SysRt>,
    q: Box<QState>,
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
    /// How many instances ran `on reload`.
    pub reload_hooks: usize,
    /// Coroutines: always zero until L3.
    pub tasks_kept: usize,
    pub tasks_restarted: usize,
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
        format!(
            "( ms: {:.1}, behaviours: {}, instances: {}, systems: {},\n  fields_migrated: [{migrated}], defaults_applied: [{}],\n  renamed: [{renamed}], dropped: [{}], removed_behaviours: [{removed}],\n  reload_hooks: {},\n  tasks: ( kept: {}, restarted: {}, aborted: [], finished_on_old_code: 0 ),\n  rejected: {}, warnings: [{warnings}] )",
            self.ms,
            self.behaviours,
            self.instances,
            self.systems,
            list(&self.defaults_applied),
            list(&self.dropped),
            self.reload_hooks,
            self.tasks_kept,
            self.tasks_restarted,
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
            "reloaded · {} behaviours · {} instances · {} systems · {} fields migrated · {} defaults · {} dropped · {:.1} ms",
            self.behaviours,
            self.instances,
            self.systems,
            self.fields_migrated.len() + self.renamed.len(),
            self.defaults_applied.len(),
            self.dropped.len(),
            self.ms
        )
    }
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
    extra_modules: Vec<(&'static str, Vec<gobo::HostFnDesc>)>,
    behaviour_cids: HashMap<String, ComponentId>,
    by_component: HashMap<ComponentId, String>,
    script_comps: HashMap<String, (ComponentId, Vec<String>)>,
    pending_reloads: Vec<String>,
    pending_blobs: HashMap<(Entity, String), Vec<u64>>,
    graveyard: Vec<Dead>,
    toggles: Vec<(String, u32, bool)>,
    /// Events Rust code sent to scripts: `(event name, target, words)`.
    pub(crate) ext_events: Vec<(String, Entity, Vec<u64>)>,
    scene_ids: HashMap<String, Entity>,
    pub problems: Vec<Problem>,
    pub last_report: Option<ReloadReport>,
    pub limits: Limits,
    pub dispatch: Dispatch,
    /// A fixed `dt` for tests and replays (otherwise `Time`, or 1/60 without it).
    pub dt_override: Option<f64>,
    pub fixed_dt: f64,
    elapsed: f64,
    /// Lines scripts logged.
    pub log: Vec<String>,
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

impl GoboRuntime {
    pub fn new() -> GoboRuntime {
        GoboRuntime {
            loaded: None,
            arenas: HashMap::new(),
            codecs: Vec::new(),
            codec_ix: HashMap::new(),
            host_codecs: Vec::new(),
            extra_interface: String::new(),
            extra_modules: Vec::new(),
            behaviour_cids: HashMap::new(),
            by_component: HashMap::new(),
            script_comps: HashMap::new(),
            pending_reloads: Vec::new(),
            pending_blobs: HashMap::new(),
            graveyard: Vec::new(),
            toggles: Vec::new(),
            ext_events: Vec::new(),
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
            log: Vec::new(),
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

    /// A host module of the game's own (written with `#[gobo::module(ctx = HostCtx)]`), for
    /// scripts loaded afterwards.
    pub fn add_module(&mut self, m: gobo::Module<HostCtx>) {
        self.extra_modules.push((m.name, m.fns));
    }

    /// Queue a script version; the next script stage applies it first.
    pub fn queue_reload(&mut self, src: impl Into<String>) {
        self.pending_reloads.push(src.into());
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
    /// How many live instances of `behaviour` exist.
    pub fn instance_count(&self, behaviour: &str) -> usize {
        self.arenas.get(behaviour).map_or(0, Arena::len)
    }
    pub fn state_of(&self, e: Entity, behaviour: &str) -> Option<State> {
        let a = self.arenas.get(behaviour)?;
        a.dense_of_entity(e).map(|d| a.state[d])
    }
    /// Lines scripts logged since the last call.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }

    fn interface(&self) -> String {
        let mut s = String::new();
        for n in &self.host_codecs {
            if let Some(&i) = self.codec_ix.get(n) {
                s.push_str(&self.codecs[i].goboi());
            }
        }
        s.push_str(&self.extra_interface);
        s
    }

    fn engine(&self) -> Engine<HostCtx> {
        let mut e = Engine::<HostCtx>::new()
            .interface(&self.interface())
            .module(EntityApi::module())
            .module(TimeApi::module())
            .module(LogApi::module());
        for (name, fns) in &self.extra_modules {
            e = e.module(gobo::Module::new(name, fns.clone()));
        }
        e.ecs_hooks(fetch, commit, command)
            .limits(self.limits)
            .dispatch(self.dispatch)
    }
}

// ---- loading and hot reload ---------------------------------------------------------------------

/// What happens to one new field of a migrated behaviour.
enum Plan {
    Copy {
        from: usize,
        w: usize,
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
        let t0 = Instant::now();
        let mut rep = ReloadReport::default();
        let engine = self.engine();
        let (hir, prog) = match engine.compile(src) {
            Ok(x) => x,
            Err(d) => {
                let msg = gobo_core::render_diagnostics("scripts.gobo", src, &d);
                return self.reject(rep, msg, t0);
            }
        };
        let table = TypeTable::from_hir("gobo", &hir);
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
            btypes.push(BType {
                name: info.name.clone(),
                info: info.clone(),
                stride,
                fields,
                defaults,
                req,
                hooks,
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

        // 5. queries, removed<..>() and systems
        let mut q = Box::new(QState::default());
        for c in &ecs.components {
            q.comps.push(codec_of(self, &c.name));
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
        self.loaded = Some(Loaded {
            src: src.to_string(),
            rt,
            prog,
            table,
            btypes,
            systems,
            q,
        });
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
                if o.tyref == nf.tyref {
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
    for d in 0..n {
        let src = &old.data[d * old.stride..(d + 1) * old.stride];
        let dst = &mut data[d * bt.stride..(d + 1) * bt.stride];
        for (nf, plan) in bt.fields.iter().zip(&plans) {
            let out = &mut dst[nf.off..nf.off + nf.w];
            match plan {
                Plan::Copy { from, w } => out.copy_from_slice(&src[*from..*from + *w]),
                Plan::Widen { from } => out[0] = (src[*from] as i64 as f64).to_bits(),
                Plan::Wrap { from, w } => {
                    out[0] = 1;
                    out[1..1 + *w].copy_from_slice(&src[*from..*from + *w]);
                }
                Plan::Default => out.copy_from_slice(&nf.default),
            }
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
        let arena = self.arenas.get_mut(&name)?;
        let mut words = words;
        words[0] = e.to_bits();
        Some(arena.alloc(e, &words))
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
        let Some(arena) = self.arenas.get_mut(&name) else {
            return;
        };
        if let Some((words, _, st)) = arena.free(h)
            && matches!(st, State::Active | State::Disabled)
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
    src: &str,
) {
    arena.set_state(i, State::Faulted);
    problems.push(Problem {
        kind: ProblemKind::BehaviourFault,
        subject: bt.name.clone(),
        entity: Some(arena.entities[i]),
        hook: hook.to_string(),
        message: err.render("scripts.gobo", src).trim_end().to_string(),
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
    src: &str,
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
    let ran = rt
        .call_batch_isolated(
            &mut ctx,
            func,
            &mut arena.data,
            stride,
            extra,
            &arena.skip,
            &mut |i, e| traps.push((i, e)),
        )
        .unwrap_or(0);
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
    src: &str,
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
    let _ = rt.call_batch_isolated(&mut ctx, func, &mut tmp, stride, extra, &[], &mut |j, e| {
        traps.push((j, e))
    });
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
                    message: e.render("scripts.gobo", src).trim_end().to_string(),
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
                }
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
                }
            }
        }
    }

    /// `on change(c: C, of: field)`: run the handler of every instance whose watched component
    /// changed since the hook last ran.
    fn run_changes(&mut self, world: &mut World) {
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
        for _round in 0..8 {
            let Some(ld) = self.loaded.as_mut() else {
                return;
            };
            let mut events = std::mem::take(&mut ld.q.events);
            let msgs = std::mem::take(&mut ld.q.messages);
            for (name, target, words) in std::mem::take(&mut self.ext_events) {
                let ld = self.loaded.as_ref().unwrap();
                if let Some(ty) = ld.prog.ecs.events.iter().position(|e| e.name == name) {
                    events.push(PendingEvent { ty, target, words });
                }
            }
            if events.is_empty() && msgs.is_empty() {
                return;
            }
            let nb = self.loaded.as_ref().unwrap().btypes.len();
            for ev in &events {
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
        for src in std::mem::take(&mut self.pending_reloads) {
            let _ = self.load(world, &src);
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
                &mut |_, e| trap = Some(e),
            );
            if let Some(e) = trap {
                problems.push(Problem {
                    kind: ProblemKind::BehaviourFault,
                    subject: bt.name.clone(),
                    entity: None,
                    hook: "destroy".into(),
                    message: e.render("scripts.gobo", src).trim_end().to_string(),
                });
            }
        }
        if let Some(l) = self.loaded.as_mut() {
            self.log.append(&mut l.q.log);
        }
    }
}

// ---- scenes and values -------------------------------------------------------------------------

impl GoboRuntime {
    pub(crate) fn behaviour_cid(&self, name: &str) -> Option<ComponentId> {
        self.behaviour_cids.get(name).copied()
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
        self.ext_events.push((name.to_string(), target, words));
        Ok(())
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
        Some(
            ld.prog
                .decode_flat(ty, &a.data[d * a.stride..(d + 1) * a.stride]),
        )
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
