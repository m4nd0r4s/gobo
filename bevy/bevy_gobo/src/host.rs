//! What scripts call: the context the VM runs in, the host modules (`entity`, `time`, `log`) and
//! the row functions queries and commands compile to.
use crate::codec::ComponentCodec;
use crate::columns::Columns;
use bevy::app::AppExit;
use bevy::ecs::archetype::ArchetypeId;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::ecs::query::QueryState;
use bevy::ecs::storage::Column;
use bevy::prelude::*;
use gobo::{EntityId, Trap};
use gobo_core::ecs::{
    GET_BASE, HAS_BASE, OP_ATTACH, OP_INSERT, OP_REMOVE, OP_REMOVE_RES, OP_SEND, OP_SET_RES,
    OP_SHIFT, OP_TRIGGER, REMOVED_BASE, RES_BASE, SPAWN_BASE,
};
use std::sync::Arc;

/// The context every host function receives: the world, and the runtime's query and event
/// state, borrowed for the duration of one VM entry.
pub struct HostCtx {
    pub(crate) world: *mut World,
    pub(crate) q: *mut QState,
}

impl HostCtx {
    /// The world a host function works on, borrowed for the duration of the call.
    #[allow(clippy::mut_from_ref)]
    pub fn world(&self) -> &mut World {
        // SAFETY: the stage creates the context from a live `&mut World` and does not touch the
        // world while the VM runs
        unsafe { &mut *self.world }
    }
    /// Despawn `e` at the end of the current script stage, with the runtime back in the world: a host module that takes an
    /// entity away (a UI document with its controller) must do it this way, because an entity despawned while the stage
    /// runs would leave its behaviours' instances alive (the components' hooks cannot reach the runtime that is out of the world).
    pub fn despawn_later(&self, e: Entity) {
        self.q().despawns.push(e);
    }
    /// The entity of the behaviour whose code is calling this host function: none when it is a system or a coroutine's task.
    pub fn caller(&self) -> Option<Entity> {
        self.q().caller
    }
    /// Who set off the event being handled: the entity whose behaviour triggered it, or the first one of a chain of events.
    /// None outside a handler, and when a system or a task triggered it.
    pub fn cause(&self) -> Option<Entity> {
        self.q().cause
    }
    /// Is the event being handled on a [`crate::Proxy`] one that another process sent, or one that followed from it?
    pub fn received(&self) -> bool {
        self.q().echo
    }
    #[allow(clippy::mut_from_ref)]
    pub(crate) fn q(&self) -> &mut QState {
        // SAFETY: as above, for the runtime's own state
        unsafe { &mut *self.q }
    }
}

/// One item of a query row.
pub(crate) enum ItemRt {
    Entity {
        off: usize,
    },
    Comp {
        codec: Arc<dyn ComponentCodec>,
        cid: ComponentId,
        off: usize,
        mutable: bool,
        optional: bool,
    },
}

/// A query, resolved against the world: an archetype-cached entity query plus the filters that
/// need change ticks.
pub(crate) struct QueryRt {
    pub state: QueryState<Entity>,
    pub items: Vec<ItemRt>,
    pub stride: usize,
    pub changed: Vec<ComponentId>,
    pub added: Vec<ComponentId>,
    pub any_of: Vec<ComponentId>,
    /// The rows as fetched and the entities they belong to: `commit` writes back the cells the
    /// script changed.
    pub snapshot: Vec<u64>,
    pub entities: Vec<Entity>,
    pub any_mut: bool,
}

pub(crate) struct RemovedRt {
    pub cid: ComponentId,
}

/// A command a script issued that waits for the end of the hook batch.
pub(crate) struct PendingEvent {
    pub ty: usize,
    pub target: Entity,
    pub cause: Option<Entity>,
    pub words: Vec<u64>,
    /// Another process sent it.
    pub received: bool,
    /// Set off while handling one that another process sent.
    pub echo: bool,
}
pub(crate) struct PendingMessage {
    pub ty: usize,
    pub words: Vec<u64>,
    /// Came from Rust (a `MessageWriter`): not written back into Bevy's `Messages`.
    pub host: bool,
}

/// A behaviour's reference-counted field (`string`, lists, ..): its type, whether it is an
/// `export`, and its default.
#[derive(Clone)]
pub(crate) struct RcField {
    pub name: String,
    pub tyref: gobo_core::schema::TypeRef,
    pub export: bool,
    pub default: gobo_core::schema::Value,
}

/// The reference-counted fields of behaviours (bead `.44`). A behaviour's instance is a flat run
/// of words; a field that needs a heap object (a `string`, a list) is kept **here**, one value
/// per instance, and scripts reach it through `ecs$q::rc_get_*` and `rc_set_*` (a read copies
/// the value into the VM, a write copies it out), so hooks that touch no such field pay
/// nothing and the arena stays a flat array.
#[derive(Default)]
pub(crate) struct RcStore {
    pub layouts: std::collections::HashMap<String, Vec<RcField>>,
    pub values: std::collections::HashMap<(String, Entity), Vec<gobo_core::schema::Value>>,
}

impl RcStore {
    pub fn defaults(&self, behaviour: &str) -> Vec<gobo_core::schema::Value> {
        self.layouts
            .get(behaviour)
            .map(|l| l.iter().map(|f| f.default.clone()).collect())
            .unwrap_or_default()
    }
    fn get(&self, behaviour: &str, e: Entity, i: usize) -> gobo_core::schema::Value {
        self.values
            .get(&(behaviour.to_string(), e))
            .and_then(|v| v.get(i))
            .cloned()
            // a hook that runs after the instance is gone (`on destroy`) sees the default
            .or_else(|| {
                self.layouts
                    .get(behaviour)?
                    .get(i)
                    .map(|f| f.default.clone())
            })
            .unwrap_or(gobo_core::schema::Value::None)
    }
    fn set(&mut self, behaviour: &str, e: Entity, i: usize, v: gobo_core::schema::Value) {
        if let Some(slot) = self
            .values
            .get_mut(&(behaviour.to_string(), e))
            .and_then(|vs| vs.get_mut(i))
        {
            *slot = v;
        }
    }
}

/// A raw pointer to the runtime's store, set before a script runs.
#[derive(Clone, Copy)]
pub(crate) struct RcPtr(pub *mut RcStore);
// SAFETY: the pointer is only dereferenced on the thread that runs the script stage, while the
// runtime (which owns the store) is exclusively borrowed by it
unsafe impl Send for RcPtr {}
unsafe impl Sync for RcPtr {}
impl Default for RcPtr {
    fn default() -> RcPtr {
        RcPtr(std::ptr::null_mut())
    }
}

/// The state host functions read and write while the VM runs.
#[derive(Default)]
pub(crate) struct QState {
    pub rc: RcPtr,
    /// `(behaviour, index among its reference-counted fields)` by slot id.
    pub rc_slots: Vec<(String, usize)>,
    pub queries: Vec<QueryRt>,
    pub removed: Vec<RemovedRt>,
    /// The values of the program's script `resource`s (words), by index in
    /// `EcsInfo::resources`.
    pub resources: Vec<Vec<u64>>,
    pub resource_names: Vec<String>,
    /// `remove_res<R>()` took it away (`insert_res` puts it back), by index in `resources`.
    pub res_removed: Vec<bool>,
    /// Codec of the program's components, by index in `EcsInfo::components`.
    pub comps: Vec<Option<Arc<dyn ComponentCodec>>>,
    pub events: Vec<PendingEvent>,
    pub messages: Vec<PendingMessage>,
    pub despawns: Vec<Entity>,
    /// The script's behaviours by index (what `OP_ATTACH` carries).
    pub behaviour_names: Vec<String>,
    /// `spawn(.., Ship)` and `insert(e, Ship)`: attached after the stage, when the runtime is back in the world.
    /// The third part is the payload of a literal (`Ship { speed: 12.0 }`): the words of its plain exports.
    pub attach: Vec<(Entity, usize, Vec<u64>)>,
    /// The program's `@state enum`s: how each maps to its slot (see `state.rs`).
    pub states: Vec<Arc<crate::state::StateMap>>,
    /// The behaviour instance whose hook, handler or method is running (none in a system or a task).
    pub caller: Option<Entity>,
    /// Who set off the event being handled (see [`HostCtx::cause`]).
    pub cause: Option<Entity>,
    /// The event being handled came from another process.
    pub echo: bool,
    pub dt: f64,
    pub elapsed: f64,
    pub last_run: Tick,
    pub this_run: Tick,
}

// ---- host modules --------------------------------------------------------------------------

pub struct EntityApi;
#[gobo::module(name = "entity", ctx = HostCtx)]
impl EntityApi {
    /// Despawn `e` at the end of the current hook batch.
    pub fn despawn(ctx: &mut HostCtx, e: EntityId) {
        ctx.q().despawns.push(Entity::from_bits(e.0));
    }
    pub fn is_alive(ctx: &mut HostCtx, e: EntityId) -> bool {
        ctx.world().get_entity(Entity::from_bits(e.0)).is_ok()
    }
    /// The entity with Bevy's `Name` `name` (the REPL's `entity::named("door_hall")`); traps
    /// when there is none.
    pub fn named(ctx: &mut HostCtx, name: String) -> Result<EntityId, String> {
        let w = ctx.world();
        let mut q = w.query::<(Entity, &Name)>();
        q.iter(w)
            .find(|(_, n)| n.as_str() == name)
            .map(|(e, _)| EntityId(e.to_bits()))
            .ok_or_else(|| format!("no entity is named \"{name}\""))
    }
}

pub struct TimeApi;
#[gobo::module(name = "time", ctx = HostCtx)]
impl TimeApi {
    /// Seconds of the current frame (or of the fixed step inside `fixed_update`).
    pub fn dt(ctx: &mut HostCtx) -> f64 {
        ctx.q().dt
    }
    pub fn elapsed(ctx: &mut HostCtx) -> f64 {
        ctx.q().elapsed
    }
    /// Stop game time (Bevy's `Time<Virtual>`): `dt` is 0 and `wait` does not advance until
    /// `time::resume()`. A pause menu is `@on(enter(Paused)) fn freeze() { time::pause() }`.
    pub fn pause(ctx: &mut HostCtx) {
        if let Some(mut t) = ctx.world().get_resource_mut::<Time<Virtual>>() {
            t.pause();
        }
    }
    /// Start game time again after `time::pause()`.
    pub fn resume(ctx: &mut HostCtx) {
        if let Some(mut t) = ctx.world().get_resource_mut::<Time<Virtual>>() {
            t.unpause();
        }
    }
}

pub struct AppApi;
#[gobo::module(name = "app", ctx = HostCtx)]
impl AppApi {
    /// The environment variable `name`, or `default` when it is not set or empty (`app::env("VOLLEY_LEVEL", "levels/arena.scene.ron")`).
    pub fn env(ctx: &mut HostCtx, name: String, default: String) -> String {
        let _ = ctx;
        std::env::var(&name)
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or(default)
    }
    /// Show the main window of a game that opens it hidden (`Window { visible: false, .. }`), so that it never appears empty.
    pub fn show_window(ctx: &mut HostCtx) {
        let world = ctx.world();
        let mut windows = world.query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>();
        for mut window in windows.iter_mut(world) {
            if !window.visible {
                window.visible = true;
            }
        }
    }
    /// Ask the app to exit (it finishes the frame first).
    pub fn quit(ctx: &mut HostCtx) {
        ctx.world().write_message(AppExit::Success);
    }
    /// Start this game again (same program, same arguments and environment) once this process is gone, and exit. A game whose whole state lives in memory (another save profile, say) comes back clean this way. Call `save::flush()` first. A game run for a test (`GOBO_NO_RELAUNCH=1`) only exits.
    pub fn relaunch(ctx: &mut HostCtx) {
        if std::env::var_os("GOBO_NO_RELAUNCH").is_none()
            && let Ok(exe) = std::env::current_exe()
        {
            let args: Vec<String> = std::env::args().skip(1).collect();
            let started = relaunch_command(&exe, &args).spawn();
            if let Err(e) = started {
                bevy::log::warn!("app::relaunch: {e}");
            }
        }
        ctx.world().write_message(AppExit::Success);
    }
}

/// The command that waits for this process to end and then runs the game again.
fn relaunch_command(exe: &std::path::Path, args: &[String]) -> std::process::Command {
    #[cfg(unix)]
    {
        let mut c = std::process::Command::new("sh");
        c.arg("-c")
            .arg("while kill -0 \"$0\" 2>/dev/null; do sleep 0.1; done; exec \"$@\"")
            .arg(std::process::id().to_string())
            .arg(exe)
            .args(args);
        c
    }
    #[cfg(not(unix))]
    {
        let mut c = std::process::Command::new(exe);
        c.args(args);
        c
    }
}

// ---- row functions -------------------------------------------------------------------------

fn ctx_of<'a>(ctx: *mut ()) -> &'a mut HostCtx {
    // SAFETY: the VM passes back the pointer the stage gave it
    unsafe { &mut *(ctx as *mut HostCtx) }
}

/// One row of a query for an entity the fast path cannot read (a component in a sparse set):
/// the dynamic path. Returns whether the entity passed the filters and the row was written.
#[allow(clippy::too_many_arguments)]
fn fetch_row_slow(
    world: &World,
    qr: &QueryRt,
    last_run: Tick,
    this_run: Tick,
    e: Entity,
    out: &mut Vec<u64>,
) -> bool {
    let Ok(er) = world.get_entity(e) else {
        return false;
    };
    if !qr.changed.is_empty()
        && !qr.changed.iter().any(|c| {
            er.get_change_ticks_by_id(*c)
                .is_some_and(|t| t.is_changed(last_run, this_run))
        })
    {
        return false;
    }
    if !qr.added.is_empty()
        && !qr.added.iter().any(|c| {
            er.get_change_ticks_by_id(*c)
                .is_some_and(|t| t.is_added(last_run, this_run))
        })
    {
        return false;
    }
    if !qr.any_of.is_empty() && !qr.any_of.iter().any(|c| er.contains_id(*c)) {
        return false;
    }
    let base = out.len();
    out.resize(base + qr.stride, 0);
    let row = &mut out[base..];
    for it in &qr.items {
        match it {
            ItemRt::Entity { off } => row[*off] = e.to_bits(),
            ItemRt::Comp {
                codec,
                cid,
                off,
                optional,
                ..
            } => {
                let Ok(p) = er.get_by_id(*cid) else {
                    if !*optional {
                        out.truncate(base); // the entity changed under the query
                        return false;
                    }
                    continue; // an absent optional is tag 0 and zeros
                };
                let w = codec.slots();
                if *optional {
                    row[*off] = 1;
                    // SAFETY: `p` is a live component of the codec's type
                    unsafe { codec.read(p, &mut row[*off + 1..*off + 1 + w]) };
                } else {
                    // SAFETY: as above
                    unsafe { codec.read(p, &mut row[*off..*off + w]) };
                }
            }
        }
    }
    true
}

/// `ecs$q::fetch_N(N)` and `ecs$q::removed_N(..)`: fill the rows of a query, or the entities of
/// a `removed<C>()`.
///
/// A query is read **one archetype at a time**: the columns of its components are resolved once
/// per table and each row is a pointer computation and the codec's read (bead `.43`); an
/// archetype with a component in a sparse set takes the dynamic path row by row.
///
/// # Safety
/// Called by the VM with the arguments of the declared host function.
pub(crate) unsafe fn fetch(ctx: *mut (), args: *const u64, out: &mut Vec<u64>) -> Result<(), Trap> {
    let cx = ctx_of(ctx);
    let (world, q) = (cx.world(), cx.q());
    let id = unsafe { *args } as i64;
    if id >= SPAWN_BASE {
        // `spawn(..)`: a new entity, there at once (its components are inserted right after)
        out.push(world.spawn_empty().id().to_bits());
        return Ok(());
    }
    if id >= RES_BASE {
        // `res<R>()`: the one value
        let i = (id - RES_BASE) as usize;
        let Some(w) = q.resources.get(i) else {
            return Err(Trap::Host);
        };
        // a removed resource is no row at all: `has_res` is false and `res` traps on the index
        if !q.res_removed.get(i).copied().unwrap_or(false) {
            out.extend_from_slice(w);
        }
        return Ok(());
    }
    if id >= GET_BASE {
        // `e.get<C>()` (the component's words, or no row) and `e.has<C>()` (the entity, or none)
        let has = id >= HAS_BASE;
        let idx = (id - if has { HAS_BASE } else { GET_BASE }) as usize;
        let Some(Some(codec)) = q.comps.get(idx) else {
            return Err(Trap::Host);
        };
        let e = Entity::from_bits(unsafe { *args.add(1) });
        if let Ok(er) = world.get_entity(e)
            && let Ok(p) = er.get_by_id(codec.component_id())
        {
            if has {
                out.push(e.to_bits());
            } else {
                let base = out.len();
                out.resize(base + codec.slots(), 0);
                // SAFETY: `p` is a live component of the codec's type
                unsafe { codec.read(p, &mut out[base..]) };
            }
        }
        return Ok(());
    }
    if id >= REMOVED_BASE {
        let Some(r) = q.removed.get((id - REMOVED_BASE) as usize) else {
            return Err(Trap::Host);
        };
        out.extend(world.removed_with_id(r.cid).map(|e| e.to_bits()));
        return Ok(());
    }
    let (last_run, this_run) = (q.last_run, q.this_run);
    let Some(qr) = q.queries.get_mut(id as usize) else {
        return Err(Trap::Host);
    };
    qr.entities.clear();
    qr.state.update_archetypes(world);
    let archs: Vec<ArchetypeId> = qr.state.matched_archetypes().collect();
    for aid in archs {
        let Some(arch) = world.archetypes().get(aid) else {
            continue;
        };
        if !qr.any_of.is_empty() && !qr.any_of.iter().any(|c| arch.contains(*c)) {
            continue;
        }
        let Some(table) = world.storages().tables.get(arch.table_id()) else {
            continue;
        };
        // the columns of this table: item columns (`None` for an Entity item or an absent
        // optional), and the filter columns; a component in a sparse set has no column
        let mut cols: Vec<Option<&Column>> = Vec::with_capacity(qr.items.len());
        let mut fast = true;
        for it in &qr.items {
            match it {
                ItemRt::Entity { .. } => cols.push(None),
                ItemRt::Comp { cid, .. } => {
                    let c = table.get_column(*cid);
                    if c.is_none() && arch.contains(*cid) {
                        fast = false; // present but not in a table
                    }
                    cols.push(c);
                }
            }
        }
        let tick_cols = |ids: &[ComponentId], fast: &mut bool| -> Vec<&Column> {
            ids.iter()
                .filter_map(|c| {
                    let col = table.get_column(*c);
                    if col.is_none() {
                        *fast = false;
                    }
                    col
                })
                .collect()
        };
        let changed_cols = tick_cols(&qr.changed, &mut fast);
        let added_cols = tick_cols(&qr.added, &mut fast);
        if !fast {
            for ae in arch.entities() {
                let e = ae.id();
                if fetch_row_slow(world, qr, last_run, this_run, e, out) {
                    qr.entities.push(e);
                }
            }
            continue;
        }
        for ae in arch.entities() {
            let tr = ae.table_row();
            // SAFETY (all reads below): `tr` is a live row of `table`, and each column belongs
            // to it
            if !changed_cols.is_empty()
                && !changed_cols.iter().any(|c| {
                    unsafe { *c.get_changed_tick_unchecked(tr).get() }
                        .is_newer_than(last_run, this_run)
                })
            {
                continue;
            }
            if !added_cols.is_empty()
                && !added_cols.iter().any(|c| {
                    unsafe { *c.get_added_tick_unchecked(tr).get() }
                        .is_newer_than(last_run, this_run)
                })
            {
                continue;
            }
            let e = ae.id();
            let base = out.len();
            out.resize(base + qr.stride, 0);
            let row = &mut out[base..];
            for (it, col) in qr.items.iter().zip(&cols) {
                match it {
                    ItemRt::Entity { off } => row[*off] = e.to_bits(),
                    ItemRt::Comp {
                        codec,
                        off,
                        optional,
                        ..
                    } => {
                        let Some(col) = col else {
                            continue; // an absent optional is tag 0 and zeros
                        };
                        let w = codec.slots();
                        let p = unsafe { col.get_data_unchecked(tr) };
                        if *optional {
                            row[*off] = 1;
                            // SAFETY: `p` is a live component of the codec's type
                            unsafe { codec.read(p, &mut row[*off + 1..*off + 1 + w]) };
                        } else {
                            // SAFETY: as above
                            unsafe { codec.read(p, &mut row[*off..*off + w]) };
                        }
                    }
                }
            }
            qr.entities.push(e);
        }
    }
    if qr.any_mut {
        qr.snapshot.clear();
        qr.snapshot.extend_from_slice(out);
    }
    Ok(())
}

/// `ecs$q::commit_N(N, rows)`: write the cells a script changed back into their components,
/// through the table columns (a component in a sparse set takes the dynamic path).
///
/// # Safety
/// Called by the VM with the arguments of the declared host function.
pub(crate) unsafe fn commit(ctx: *mut (), args: *const u64, rows: &[u64]) -> Result<(), Trap> {
    let cx = ctx_of(ctx);
    let (world, q) = (cx.world(), cx.q());
    let this_run = q.this_run;
    let id = unsafe { *args } as usize;
    let Some(qr) = q.queries.get_mut(id) else {
        return Err(Trap::Host);
    };
    let stride = qr.stride;
    if stride == 0 || rows.len() != qr.snapshot.len() {
        return Ok(());
    }
    // the written items, and their component ids in the order the column cache knows them
    let written: Vec<(&ItemRt, usize)> = qr
        .items
        .iter()
        .filter(|it| matches!(it, ItemRt::Comp { mutable: true, .. }))
        .zip(0..)
        .collect();
    let cids: Vec<ComponentId> = written
        .iter()
        .map(|(it, _)| match it {
            ItemRt::Comp { cid, .. } => *cid,
            ItemRt::Entity { .. } => unreachable!(),
        })
        .collect();
    let mut slow: Vec<usize> = Vec::new();
    {
        let wr: *mut World = world;
        // SAFETY: `wr` is the live `&mut World` this call holds exclusively; the shared view is
        // dropped before the world is used mutably again
        let mut cols = Columns::new(unsafe { &*wr }, &cids, this_run);
        for (n, (row, snap)) in rows
            .chunks_exact(stride)
            .zip(qr.snapshot.chunks_exact(stride))
            .enumerate()
        {
            if row == snap {
                continue;
            }
            let Some(&e) = qr.entities.get(n) else {
                break;
            };
            let Some(at) = cols.locate(e) else {
                slow.push(n);
                continue;
            };
            for (it, k) in &written {
                let ItemRt::Comp {
                    codec,
                    off,
                    optional,
                    ..
                } = it
                else {
                    continue;
                };
                let (start, w) = if *optional {
                    (*off + 1, codec.slots())
                } else {
                    (*off, codec.slots())
                };
                if *optional && row[*off] == 0 {
                    continue;
                }
                if row[start..start + w] == snap[start..start + w] {
                    continue;
                }
                // SAFETY: `at` is the row of `e` in a table of this world and we hold
                // `&mut World`; writing marks the row changed
                unsafe { codec.write(cols.write(at, *k), &row[start..start + w]) };
            }
        }
    }
    for n in slow {
        let (row, snap) = (
            &rows[n * stride..(n + 1) * stride],
            &qr.snapshot[n * stride..(n + 1) * stride],
        );
        let Some(&e) = qr.entities.get(n) else {
            break;
        };
        for it in &qr.items {
            let ItemRt::Comp {
                codec,
                cid,
                off,
                mutable: true,
                optional,
            } = it
            else {
                continue;
            };
            let (start, w) = if *optional {
                (*off + 1, codec.slots())
            } else {
                (*off, codec.slots())
            };
            if *optional && row[*off] == 0 {
                continue;
            }
            if row[start..start + w] == snap[start..start + w] {
                continue;
            }
            let Ok(mut em) = world.get_entity_mut(e) else {
                continue;
            };
            let Ok(mut m) = em.get_mut_by_id(*cid) else {
                continue;
            };
            // SAFETY: a live component of the codec's type; writing marks it changed
            unsafe { codec.write(m.as_mut(), &row[start..start + w]) };
        }
    }
    Ok(())
}

/// `ecs$q::cmd_*`: `trigger`, `send`, `insert` and `remove`.
///
/// # Safety
/// Called by the VM with the arguments of the declared host function.
pub(crate) unsafe fn command(ctx: *mut (), args: *const u64, payload: &[u64]) -> Result<(), Trap> {
    let cx = ctx_of(ctx);
    let (world, q) = (cx.world(), cx.q());
    let code = unsafe { *args } as i64;
    let (op, ty) = (code >> OP_SHIFT, (code & ((1 << OP_SHIFT) - 1)) as usize);
    match op {
        OP_SEND => q.messages.push(PendingMessage {
            ty,
            words: payload.to_vec(),
            host: false,
        }),
        OP_ATTACH => {
            let target = Entity::from_bits(unsafe { *args.add(1) });
            q.attach.push((target, ty, payload.to_vec()));
        }
        OP_TRIGGER => {
            let target = Entity::from_bits(unsafe { *args.add(1) });
            q.events.push(PendingEvent {
                ty,
                target,
                cause: crate::relay::cause_of(world, q.cause, q.caller),
                words: payload.to_vec(),
                received: false,
                echo: q.echo,
            });
        }
        OP_SET_RES => {
            let Some(slot) = q.resources.get_mut(ty) else {
                return Err(Trap::Host);
            };
            slot.clear();
            slot.extend_from_slice(payload);
            if let Some(r) = q.res_removed.get_mut(ty) {
                *r = false;
            }
        }
        OP_REMOVE_RES => {
            if q.resources.get(ty).is_none() {
                return Err(Trap::Host);
            }
            if q.res_removed.len() <= ty {
                q.res_removed.resize(ty + 1, false);
            }
            q.res_removed[ty] = true;
        }
        OP_INSERT | OP_REMOVE => {
            let target = Entity::from_bits(unsafe { *args.add(1) });
            let Some(Some(codec)) = q.comps.get(ty).cloned() else {
                return Err(Trap::Host);
            };
            if let Ok(mut em) = world.get_entity_mut(target) {
                if op == OP_INSERT {
                    codec.insert(&mut em, payload);
                } else {
                    codec.remove(&mut em);
                }
            }
        }
        _ => return Err(Trap::Host),
    }
    Ok(())
}

/// `ecs$q::rc_get_*(slot, entity) -> T` and `rc_set_*(slot, entity, value)`.
///
/// # Safety
/// Called by the VM with the arguments of the declared host functions; the context is the one
/// the stage created.
pub(crate) unsafe fn rc_values(
    ctx: *mut (),
    args: &[gobo_core::schema::Value],
) -> Result<gobo_core::schema::Value, String> {
    use gobo_core::schema::Value;
    let cx = ctx_of(ctx);
    let q = cx.q();
    let id = args.first().and_then(Value::as_i64).ok_or("bad slot")? as usize;
    let e = Entity::from_bits(args.get(1).and_then(Value::as_i64).ok_or("bad entity")? as u64);
    let (b, i) = q.rc_slots.get(id).cloned().ok_or("no such field")?;
    if q.rc.0.is_null() {
        return Err("the behaviour fields are not available here".into());
    }
    // SAFETY: the stage set the pointer to the runtime's store, which outlives the VM entry
    let store = unsafe { &mut *q.rc.0 };
    match args.len() {
        2 => Ok(store.get(&b, e, i)),
        _ => {
            store.set(&b, e, i, args[2].clone());
            Ok(Value::Tuple(vec![]))
        }
    }
}
