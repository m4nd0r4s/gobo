//! The `state` host module (G1): game states declared in Gobo (`@state enum`) are Bevy `States`.
//!
//! Bevy's `States` is a Rust type, and the scripts' enums are not, so the host keeps a few
//! numbered **slots**: `GoboState<0>`, `GoboState<1>`, .. (at most [`MAX_STATES`]), each a real
//! Bevy state (`State<GoboState<N>>`, `NextState<GoboState<N>>`, `OnEnter`, `in_state(..)` all
//! work from Rust). A script's `@state enum` takes the slot of its name and keeps it across hot
//! reloads, so **a reload keeps the current state**; the value inside a slot is the variant's
//! *id* (the order in which the host first saw the variant's name), not its index, so reordering
//! or inserting variants does not move the game to another state.
//!
//! `state::set(S::V)` writes `NextState` (it applies at the start of the next frame, Bevy's rule),
//! `state::current()` reads `State`. The frame a transition has happened, [`sync_states`] (the
//! first system of `Update`) records which variant was entered and which left, and that is what
//! `@on(enter(S::V))` and `@on(exit(S::V))` ask.
#![allow(non_snake_case)]
use crate::HostCtx;
use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use std::collections::HashMap;

/// How many `@state enum`s a program may declare.
pub const MAX_STATES: usize = 4;

/// The Bevy state of slot `N`: the id of the variant the game is in.
#[derive(States, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct GoboState<const N: usize>(pub u32);

/// One slot: the enum it was given to and the variants the host has seen.
#[derive(Default, Debug)]
pub(crate) struct Slot {
    pub name: String,
    /// Variant names by id (append only: ids never change).
    pub ids: Vec<String>,
    /// The id the slot held when [`sync_states`] last ran.
    seen: Option<u32>,
    entered: Option<u32>,
    exited: Option<u32>,
}

/// The slots of the program's `@state enum`s (a resource, so Rust can ask too).
#[derive(Resource, Default, Debug)]
pub struct GoboStates {
    pub(crate) slots: Vec<Slot>,
}

/// How one program's state enum maps to its slot: variant number to id and back.
#[derive(Clone, Debug, Default)]
pub(crate) struct StateMap {
    pub slot: usize,
    pub tag_to_id: Vec<u32>,
    pub id_to_tag: HashMap<u32, u32>,
}

impl GoboStates {
    /// Give each state enum of a program its slot (a name seen before keeps its slot and ids)
    /// and return how the program's variant numbers map onto them.
    pub(crate) fn assign(
        &mut self,
        states: &[gobo_core::state::StateInfo],
    ) -> Result<Vec<StateMap>, String> {
        let mut maps = Vec::new();
        for s in states {
            let slot = match self.slots.iter().position(|x| x.name == s.name) {
                Some(i) => i,
                None => {
                    if self.slots.len() >= MAX_STATES {
                        return Err(format!(
                            "a program may declare at most {MAX_STATES} `@state enum`s (`{}` is one too many)",
                            s.name
                        ));
                    }
                    self.slots.push(Slot {
                        name: s.name.clone(),
                        ..Slot::default()
                    });
                    self.slots.len() - 1
                }
            };
            let sl = &mut self.slots[slot];
            let mut m = StateMap {
                slot,
                ..StateMap::default()
            };
            for (tag, v) in s.variants.iter().enumerate() {
                let id = match sl.ids.iter().position(|x| x == v) {
                    Some(i) => i as u32,
                    None => {
                        sl.ids.push(v.clone());
                        (sl.ids.len() - 1) as u32
                    }
                };
                m.tag_to_id.push(id);
                m.id_to_tag.insert(id, tag as u32);
            }
            maps.push(m);
        }
        Ok(maps)
    }

    fn slot_named(&self, name: &str) -> Option<usize> {
        self.slots.iter().position(|s| s.name == name)
    }

    /// The variant the state enum `name` is in (`GameState` -> `"Playing"`), for Rust.
    pub fn current(&self, world: &World, name: &str) -> Option<String> {
        let s = self.slot_named(name)?;
        let id = read(world, s)?;
        self.slots[s].ids.get(id as usize).cloned()
    }

    /// Ask for the variant `variant` of the state enum `name` (applies next frame); false when
    /// the program has no such state or variant.
    pub fn set(&self, world: &mut World, name: &str, variant: &str) -> bool {
        let Some(s) = self.slot_named(name) else {
            return false;
        };
        let Some(id) = self.slots[s].ids.iter().position(|v| v == variant) else {
            return false;
        };
        write(world, s, id as u32)
    }
}

macro_rules! by_slot {
    ($slot:expr, $n:ident => $body:expr) => {
        match $slot {
            0 => {
                const $n: usize = 0;
                $body
            }
            1 => {
                const $n: usize = 1;
                $body
            }
            2 => {
                const $n: usize = 2;
                $body
            }
            3 => {
                const $n: usize = 3;
                $body
            }
            _ => None,
        }
    };
}

fn read(world: &World, slot: usize) -> Option<u32> {
    by_slot!(slot, N => world.get_resource::<State<GoboState<N>>>().map(|s| s.get().0))
}

fn write(world: &mut World, slot: usize, id: u32) -> bool {
    by_slot!(slot, N => world
        .get_resource_mut::<NextState<GoboState<N>>>()
        .map(|mut n| { n.set(GoboState::<N>(id)); true }))
    .unwrap_or(false)
}

/// Add the slots' Bevy states and the system that tells scripts what was entered and left.
pub(crate) fn build(app: &mut App) {
    if !app.is_plugin_added::<StatesPlugin>() {
        app.add_plugins(StatesPlugin);
    }
    app.init_state::<GoboState<0>>()
        .init_state::<GoboState<1>>()
        .init_state::<GoboState<2>>()
        .init_state::<GoboState<3>>();
    app.init_resource::<GoboStates>();
    app.add_systems(Update, sync_states.before(crate::ScriptSet::Update));
}

/// Record, for every slot, the variant entered and the one left since the last frame.
pub fn sync_states(world: &mut World) {
    let n = world
        .get_resource::<GoboStates>()
        .map_or(0, |s| s.slots.len());
    for i in 0..n {
        let Some(cur) = read(world, i) else { continue };
        let mut st = world.resource_mut::<GoboStates>();
        let s = &mut st.slots[i];
        if s.seen != Some(cur) {
            s.exited = s.seen;
            s.entered = Some(cur);
            s.seen = Some(cur);
        } else {
            s.entered = None;
            s.exited = None;
        }
    }
}

pub struct StateApi;
#[gobo::module(name = "state", ctx = HostCtx)]
impl StateApi {
    /// `S::set(v)`: ask for variant number `tag` of the program's state `slot`.
    pub fn __set(ctx: &mut HostCtx, slot: i64, tag: i64) {
        let Some(m) = ctx.q().states.get(slot as usize).cloned() else {
            return;
        };
        if let Some(&id) = m.tag_to_id.get(tag as usize) {
            write(ctx.world(), m.slot, id);
        }
    }
    /// The variant number the program's state `slot` is in.
    pub fn __current(ctx: &mut HostCtx, slot: i64) -> i64 {
        let Some(m) = ctx.q().states.get(slot as usize).cloned() else {
            return 0;
        };
        let id = read(ctx.world(), m.slot).unwrap_or(0);
        m.id_to_tag.get(&id).copied().unwrap_or(0) as i64
    }
    /// Was variant `tag` entered since the last frame?
    pub fn __entered(ctx: &mut HostCtx, slot: i64, tag: i64) -> bool {
        Self::flag(ctx, slot, tag, |s| s.entered)
    }
    /// Was variant `tag` left since the last frame?
    pub fn __exited(ctx: &mut HostCtx, slot: i64, tag: i64) -> bool {
        Self::flag(ctx, slot, tag, |s| s.exited)
    }
}

impl StateApi {
    fn flag(ctx: &mut HostCtx, slot: i64, tag: i64, f: fn(&Slot) -> Option<u32>) -> bool {
        let Some(m) = ctx.q().states.get(slot as usize) else {
            return false;
        };
        let Some(&id) = m.tag_to_id.get(tag as usize) else {
            return false;
        };
        let slot = m.slot;
        ctx.world()
            .get_resource::<GoboStates>()
            .and_then(|st| st.slots.get(slot))
            .is_some_and(|s| f(s) == Some(id))
    }
}
