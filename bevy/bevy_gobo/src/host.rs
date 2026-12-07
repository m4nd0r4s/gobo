//! What scripts call: the context the VM runs in, the host modules (`entity`, `time`, `log`) and
//! the row functions queries and commands compile to.
use crate::codec::ComponentCodec;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::ecs::query::QueryState;
use bevy::prelude::*;
use gobo::{EntityId, Trap};
use gobo_core::ecs::{OP_INSERT, OP_REMOVE, OP_SEND, OP_SHIFT, OP_TRIGGER, REMOVED_BASE};
use std::sync::Arc;

/// The context every host function receives: the world, and the runtime's query and event
/// state, borrowed for the duration of one VM entry.
pub struct HostCtx {
    pub(crate) world: *mut World,
    pub(crate) q: *mut QState,
}

impl HostCtx {
    #[allow(clippy::mut_from_ref)]
    fn world(&self) -> &mut World {
        // SAFETY: the stage creates the context from a live `&mut World` and does not touch the
        // world while the VM runs
        unsafe { &mut *self.world }
    }
    #[allow(clippy::mut_from_ref)]
    fn q(&self) -> &mut QState {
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
    pub words: Vec<u64>,
}
pub(crate) struct PendingMessage {
    pub ty: usize,
    pub words: Vec<u64>,
}

/// The state host functions read and write while the VM runs.
#[derive(Default)]
pub(crate) struct QState {
    pub queries: Vec<QueryRt>,
    pub removed: Vec<RemovedRt>,
    /// Codec of the program's components, by index in `EcsInfo::components`.
    pub comps: Vec<Option<Arc<dyn ComponentCodec>>>,
    pub events: Vec<PendingEvent>,
    pub messages: Vec<PendingMessage>,
    pub despawns: Vec<Entity>,
    pub log: Vec<String>,
    pub dt: f64,
    pub elapsed: f64,
    pub last_run: Tick,
    pub this_run: Tick,
    /// The first error a row function met (reported with the trap).
    pub error: Option<String>,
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
}

pub struct LogApi;
#[gobo::module(name = "log", ctx = HostCtx)]
impl LogApi {
    pub fn info(ctx: &mut HostCtx, message: String) {
        ctx.q().log.push(message);
    }
}

/// The base interface every script is compiled against.
pub const BASE_INTERFACE: &str = "";

// ---- row functions -------------------------------------------------------------------------

fn ctx_of<'a>(ctx: *mut ()) -> &'a mut HostCtx {
    // SAFETY: the VM passes back the pointer the stage gave it
    unsafe { &mut *(ctx as *mut HostCtx) }
}

/// `ecs$q::fetch_N(N)` and `ecs$q::removed_N(..)`: fill the rows of a query, or the entities of
/// a `removed<C>()`.
///
/// # Safety
/// Called by the VM with the arguments of the declared host function.
pub(crate) unsafe fn fetch(ctx: *mut (), args: *const u64, out: &mut Vec<u64>) -> Result<(), Trap> {
    let cx = ctx_of(ctx);
    let (world, q) = (cx.world(), cx.q());
    let id = unsafe { *args } as i64;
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
    for e in qr.state.iter(world) {
        let Ok(er) = world.get_entity(e) else {
            continue;
        };
        if !qr.changed.is_empty()
            && !qr.changed.iter().any(|c| {
                er.get_change_ticks_by_id(*c)
                    .is_some_and(|t| t.is_changed(last_run, this_run))
            })
        {
            continue;
        }
        if !qr.added.is_empty()
            && !qr.added.iter().any(|c| {
                er.get_change_ticks_by_id(*c)
                    .is_some_and(|t| t.is_added(last_run, this_run))
            })
        {
            continue;
        }
        if !qr.any_of.is_empty() && !qr.any_of.iter().any(|c| er.contains_id(*c)) {
            continue;
        }
        let base = out.len();
        out.resize(base + qr.stride, 0);
        let mut complete = true;
        {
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
                                complete = false; // the entity changed under the query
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
        }
        if !complete {
            out.truncate(base);
            continue;
        }
        qr.entities.push(e);
    }
    if qr.any_mut {
        qr.snapshot.clear();
        qr.snapshot.extend_from_slice(out);
    }
    Ok(())
}

/// `ecs$q::commit_N(N, rows)`: write the cells a script changed back into their components.
///
/// # Safety
/// Called by the VM with the arguments of the declared host function.
pub(crate) unsafe fn commit(ctx: *mut (), args: *const u64, rows: &[u64]) -> Result<(), Trap> {
    let cx = ctx_of(ctx);
    let (world, q) = (cx.world(), cx.q());
    let id = unsafe { *args } as usize;
    let Some(qr) = q.queries.get_mut(id) else {
        return Err(Trap::Host);
    };
    let stride = qr.stride;
    if stride == 0 || rows.len() != qr.snapshot.len() {
        return Ok(());
    }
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
        }),
        OP_TRIGGER => {
            let target = Entity::from_bits(unsafe { *args.add(1) });
            q.events.push(PendingEvent {
                ty,
                target,
                words: payload.to_vec(),
            });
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
