//! The `state` host module (G1, G4): game states declared in Gobo (`@state`, `@substate`,
//! `@computed`) are Bevy `States`, `SubStates` and `ComputedStates`.
//!
//! Bevy's states are Rust types and the scripts' enums are not, so the host keeps a few numbered
//! **slots** of three kinds, each a real Bevy state (`State<..>`, `NextState<..>`, `OnEnter(..)`,
//! `in_state(..)` all work from Rust):
//!
//! | script | Rust type | slots |
//! |---|---|---|
//! | `@state enum` | [`GoboState<N>`] (`States`) | [`MAX_ROOTS`] |
//! | `@substate(P) enum` | [`GoboSub<N>`] (`SubStates`, source: the root states) | [`MAX_SUBS`] |
//! | `@computed enum` | [`GoboComputed<N>`] (`ComputedStates`, sources: roots and substates) | [`MAX_COMPUTED`] |
//!
//! (More slots of a kind is one constant and one line of types below: a Bevy state is a type, so
//! the number a program may declare is fixed when the host is compiled. An error says which.)
//!
//! The value of a slot is a [`StateVal`]: the variant's *id* (the order in which the host first saw
//! the variant's name, so reordering variants in a reload does not move the game to another state)
//! and the variant's data (`Level(n: int)`: the ints, the strings; `Hash + Eq`, so no floats).
//!
//! A substate's and a computed state's `should_exist` and `compute` are plain functions of the
//! source states (Bevy gives them no world), so the rules a script declares (`@substate(P)`,
//! `@computed(from: ..)`) are *data* the functions read: a table that travels inside the root
//! states' values (it takes no part in their equality), one table per app.
//!
//! `state::set(S::V(..))` writes `NextState` (it applies at the start of the next frame, Bevy's
//! rule), `state::current()` reads `State`. The frame a transition has happened, [`sync_states`]
//! (the first system of `Update`) records which value was entered and which left, and that is what
//! `@on(enter(S::V))` and `@on(exit(S::V))` ask (with the data, so a hook can bind it).
#![allow(non_snake_case)]
use crate::HostCtx;
use bevy::ecs::message::Messages;
use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use bevy::state::state::{
    ComputedStates, FreelyMutableState, StateSet, StateTransitionEvent, States, SubStates,
};
use gobo_core::state::{FieldKind, FieldPat, StateInfo, StateKind};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// How many `@state enum`s a program may declare.
pub const MAX_ROOTS: usize = 8;
/// How many `@substate enum`s.
pub const MAX_SUBS: usize = 6;
/// How many `@computed enum`s.
pub const MAX_COMPUTED: usize = 6;
/// Kept for callers of the old name (G1 had four slots of one kind).
pub const MAX_STATES: usize = MAX_ROOTS;

// ---- rules ---------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Src {
    Root(usize),
    Sub(usize),
}

/// `GameState::Level(1)` resolved: the source slot, the variant's id and a pattern per field
/// (`is_str`, index among the ints or among the strings, pattern).
#[derive(Clone, Debug, PartialEq)]
struct Atom {
    src: Src,
    id: u32,
    fields: Vec<(bool, usize, FieldPat)>,
}

type Cond = Vec<Vec<Atom>>;

#[derive(Clone, Debug, PartialEq)]
struct SubRule {
    /// The root slot the substate lives in.
    parent: usize,
    cond: Cond,
    default_id: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct CompRule {
    /// `(id of the variant, its condition)`: the first that holds is the state.
    variants: Vec<(u32, Cond)>,
}

#[derive(Default, Debug, PartialEq)]
struct Rules {
    subs: Vec<Option<SubRule>>,
    computed: Vec<Option<CompRule>>,
}

/// The rules table the states' functions read. It takes no part in `Eq` and `Hash`.
#[derive(Clone, Default)]
pub struct RuleRef(Arc<RwLock<Rules>>);

impl PartialEq for RuleRef {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for RuleRef {}
impl std::hash::Hash for RuleRef {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}
impl std::fmt::Debug for RuleRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Rules")
    }
}

fn atom_matches(a: &Atom, v: &StateVal) -> bool {
    v.id == a.id
        && a.fields.iter().all(|(is_str, k, p)| match p {
            FieldPat::Wild => true,
            FieldPat::Int(n) => !is_str && v.ints.get(*k).copied().unwrap_or(0) == *n,
            FieldPat::Str(s) => {
                *is_str
                    && v.strs
                        .get(*k)
                        .map_or(s.is_empty(), |x| x.as_str() == s.as_str())
            }
        })
}

fn cond_holds<'a>(cond: &Cond, get: impl Fn(Src) -> Option<&'a StateVal>) -> bool {
    cond.iter().any(|row| {
        row.iter()
            .all(|a| get(a.src).is_some_and(|v| atom_matches(a, v)))
    })
}

// ---- the Bevy states -----------------------------------------------------------------------

/// The value of a state slot: which variant, and its data.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct StateVal {
    pub id: u32,
    pub ints: Vec<i64>,
    pub strs: Vec<String>,
    rules: RuleRef,
}

impl StateVal {
    /// A value with its data written in canonical form: trailing zeros and empty strings dropped,
    /// so `Level(0)` and the zeroed initial state are the same state.
    fn new(id: u32, mut ints: Vec<i64>, mut strs: Vec<String>, rules: &RuleRef) -> StateVal {
        while ints.last() == Some(&0) {
            ints.pop();
        }
        while strs.last().is_some_and(String::is_empty) {
            strs.pop();
        }
        StateVal {
            id,
            ints,
            strs,
            rules: rules.clone(),
        }
    }
}

/// The root state of slot `N` (an `@state enum`): the value is the variant and its data.
#[derive(States, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct GoboState<const N: usize>(pub StateVal);

/// The substate of slot `N` (an `@substate enum`): exists only while its parent matches.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GoboSub<const N: usize>(pub StateVal);

/// The computed state of slot `N` (an `@computed enum`).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct GoboComputed<const N: usize>(pub StateVal);

type RootSet = (
    GoboState<0>,
    GoboState<1>,
    GoboState<2>,
    GoboState<3>,
    GoboState<4>,
    GoboState<5>,
    GoboState<6>,
    GoboState<7>,
);

type AllSet = (
    GoboState<0>,
    GoboState<1>,
    GoboState<2>,
    GoboState<3>,
    GoboState<4>,
    GoboState<5>,
    GoboState<6>,
    GoboState<7>,
    Option<GoboSub<0>>,
    Option<GoboSub<1>>,
    Option<GoboSub<2>>,
    Option<GoboSub<3>>,
    Option<GoboSub<4>>,
    Option<GoboSub<5>>,
);

impl<const N: usize> States for GoboSub<N> {
    const DEPENDENCY_DEPTH: usize = <RootSet as StateSet>::SET_DEPENDENCY_DEPTH + 1;
}
impl<const N: usize> FreelyMutableState for GoboSub<N> {}

impl<const N: usize> SubStates for GoboSub<N> {
    type SourceStates = RootSet;

    fn should_exist(src: RootSet) -> Option<Self> {
        let roots: [&StateVal; MAX_ROOTS] = [
            &src.0.0, &src.1.0, &src.2.0, &src.3.0, &src.4.0, &src.5.0, &src.6.0, &src.7.0,
        ];
        let table = roots[0].rules.0.read().ok()?;
        let rule = table.subs.get(N)?.as_ref()?;
        cond_holds(&rule.cond, |s| match s {
            Src::Root(i) => roots.get(i).copied(),
            Src::Sub(_) => None,
        })
        .then(|| {
            GoboSub(StateVal::new(
                rule.default_id,
                vec![],
                vec![],
                &roots[0].rules,
            ))
        })
    }
}

impl<const N: usize> ComputedStates for GoboComputed<N> {
    type SourceStates = AllSet;
    const ALLOW_SAME_STATE_TRANSITIONS: bool = false;

    fn compute(src: AllSet) -> Option<Self> {
        let roots: [&StateVal; MAX_ROOTS] = [
            &src.0.0, &src.1.0, &src.2.0, &src.3.0, &src.4.0, &src.5.0, &src.6.0, &src.7.0,
        ];
        let subs: [Option<&StateVal>; MAX_SUBS] = [
            src.8.as_ref().map(|s| &s.0),
            src.9.as_ref().map(|s| &s.0),
            src.10.as_ref().map(|s| &s.0),
            src.11.as_ref().map(|s| &s.0),
            src.12.as_ref().map(|s| &s.0),
            src.13.as_ref().map(|s| &s.0),
        ];
        let table = roots[0].rules.0.read().ok()?;
        let rule = table.computed.get(N)?.as_ref()?;
        let get = |s: Src| match s {
            Src::Root(i) => roots.get(i).copied(),
            Src::Sub(i) => subs.get(i).copied().flatten(),
        };
        rule.variants
            .iter()
            .find(|(_, c)| cond_holds(c, get))
            .map(|(id, _)| GoboComputed(StateVal::new(*id, vec![], vec![], &roots[0].rules)))
    }
}

macro_rules! by_slot {
    ($slot:expr, [$($i:literal),*], $n:ident => $body:expr) => {
        match $slot {
            $($i => {
                const $n: usize = $i;
                $body
            })*
            _ => None,
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bank {
    Root,
    Sub,
    Computed,
}

impl Bank {
    fn index(self) -> usize {
        self as usize
    }
    fn max(self) -> usize {
        [MAX_ROOTS, MAX_SUBS, MAX_COMPUTED][self.index()]
    }
    fn what(self) -> &'static str {
        ["`@state enum`s", "`@substate enum`s", "`@computed enum`s"][self.index()]
    }
}

/// The value of a slot now (`None`: a substate or computed state that does not exist).
fn read(world: &World, bank: Bank, slot: usize) -> Option<StateVal> {
    match bank {
        Bank::Root => by_slot!(slot, [0, 1, 2, 3, 4, 5, 6, 7], N => world
            .get_resource::<State<GoboState<N>>>()
            .map(|s| s.get().0.clone())),
        Bank::Sub => by_slot!(slot, [0, 1, 2, 3, 4, 5], N => world
            .get_resource::<State<GoboSub<N>>>()
            .map(|s| s.get().0.clone())),
        Bank::Computed => by_slot!(slot, [0, 1, 2, 3, 4, 5], N => world
            .get_resource::<State<GoboComputed<N>>>()
            .map(|s| s.get().0.clone())),
    }
}

/// A transition of a root state that is pending, if any (read through `NextState`).
fn pending_root(world: &World, slot: usize) -> Option<StateVal> {
    by_slot!(slot, [0, 1, 2, 3, 4, 5, 6, 7], N => {
        match world.get_resource::<NextState<GoboState<N>>>()? {
            NextState::Pending(s) | NextState::PendingIfDifferent(s) => Some(s.0.clone()),
            NextState::Unchanged => None,
        }
    })
}

/// May substate `sub` be set to `v` while it does not exist? Only in the frame its parent is about
/// to be entered (`state::set(GameState::Menu); state::set(MenuScreen::Difficulty)`): the request
/// is then the value it starts with. At any other time it would be kept by Bevy and applied the
/// next time the parent comes, which nobody wants.
fn parent_about_to_match(world: &World, sub: usize) -> bool {
    let Some(st) = world.get_resource::<GoboStates>() else {
        return false;
    };
    let Ok(table) = st.rules.0.read() else {
        return false;
    };
    let Some(r) = table.subs.get(sub).and_then(Option::as_ref) else {
        return false;
    };
    let Some(next) = pending_root(world, r.parent) else {
        return false;
    };
    cond_holds(&r.cond, |s| match s {
        Src::Root(i) if i == r.parent => Some(&next),
        _ => None,
    })
}

/// Ask for a value of a root state or substate (applies next frame). A substate that does not
/// exist is left alone unless its parent is about to match (see [`parent_about_to_match`]).
fn write(world: &mut World, bank: Bank, slot: usize, v: StateVal) -> bool {
    match bank {
        Bank::Root => by_slot!(slot, [0, 1, 2, 3, 4, 5, 6, 7], N => world
            .get_resource_mut::<NextState<GoboState<N>>>()
            .map(|mut n| { *n = NextState::PendingIfDifferent(GoboState::<N>(v)); true }))
        .unwrap_or(false),
        Bank::Sub => {
            let exists = read(world, Bank::Sub, slot).is_some();
            if !exists && !parent_about_to_match(world, slot) {
                return false;
            }
            by_slot!(slot, [0, 1, 2, 3, 4, 5], N => world
                .get_resource_mut::<NextState<GoboSub<N>>>()
                .map(|mut n| { *n = NextState::PendingIfDifferent(GoboSub::<N>(v)); true }))
            .unwrap_or(false)
        }
        Bank::Computed => false,
    }
}

/// Make the states that depend on the roots compute again (the rules changed).
fn recompute(world: &mut World, cur: &StateVal) {
    if let Some(mut m) = world.get_resource_mut::<Messages<StateTransitionEvent<GoboState<0>>>>() {
        m.write(StateTransitionEvent {
            exited: Some(GoboState::<0>(cur.clone())),
            entered: Some(GoboState::<0>(cur.clone())),
            allow_same_state_transitions: false,
        });
    }
}

// ---- the slots -----------------------------------------------------------------------------

/// One slot: the enum it was given to and the variants the host has seen.
#[derive(Default, Debug)]
pub(crate) struct Slot {
    pub name: String,
    /// Variant names by id (append only: ids never change).
    pub ids: Vec<String>,
    /// Has [`sync_states`] looked at the slot yet.
    synced: bool,
    /// The value when [`sync_states`] last ran (`None`: it did not exist).
    seen: Option<StateVal>,
    entered: Option<StateVal>,
    exited: Option<StateVal>,
}

/// The slots of the program's state enums (a resource, so Rust can ask too).
#[derive(Resource, Default)]
pub struct GoboStates {
    pub(crate) banks: [Vec<Slot>; 3],
    rules: RuleRef,
}

/// How one program's state enum maps to its slot: variant number to id and back.
#[derive(Clone, Debug, Default)]
pub(crate) struct StateMap {
    pub bank: Option<Bank>,
    pub slot: usize,
    pub tag_to_id: Vec<u32>,
    pub id_to_tag: HashMap<u32, u32>,
}

impl GoboStates {
    /// Give each state enum of a program its slot (a name seen before keeps its slot and ids),
    /// write the rules of the substates and computed states, and return how the program's
    /// variant numbers map onto the slots and whether the rules changed.
    pub(crate) fn assign(&mut self, states: &[StateInfo]) -> Result<(Vec<StateMap>, bool), String> {
        let mut maps: Vec<StateMap> = Vec::new();
        for s in states {
            let bank = match s.kind {
                StateKind::Root => Bank::Root,
                StateKind::Sub { .. } => Bank::Sub,
                StateKind::Computed => Bank::Computed,
            };
            let slots = &mut self.banks[bank.index()];
            let slot = match slots.iter().position(|x| x.name == s.name) {
                Some(i) => i,
                None => {
                    if slots.len() >= bank.max() {
                        return Err(format!(
                            "a program may declare at most {} {} (`{}` is one too many)",
                            bank.max(),
                            bank.what(),
                            s.name
                        ));
                    }
                    slots.push(Slot {
                        name: s.name.clone(),
                        ..Slot::default()
                    });
                    slots.len() - 1
                }
            };
            let sl = &mut slots[slot];
            let mut m = StateMap {
                bank: Some(bank),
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
        // the rules, now that every enum has its slot
        let mut table = Rules {
            subs: vec![None; MAX_SUBS],
            computed: vec![None; MAX_COMPUTED],
        };
        let resolve = |cond: &gobo_core::state::Cond| -> Result<Cond, String> {
            cond.iter()
                .map(|row| {
                    row.iter()
                        .map(|a| {
                            let j = states
                                .iter()
                                .position(|s| s.name == a.enum_name)
                                .ok_or_else(|| format!("no state enum `{}`", a.enum_name))?;
                            let vi = states[j]
                                .variants
                                .iter()
                                .position(|v| *v == a.variant)
                                .ok_or_else(|| {
                                    format!("`{}` has no variant `{}`", a.enum_name, a.variant)
                                })?;
                            let src = match maps[j].bank {
                                Some(Bank::Root) => Src::Root(maps[j].slot),
                                Some(Bank::Sub) => Src::Sub(maps[j].slot),
                                _ => return Err(format!("`{}` cannot be a source", a.enum_name)),
                            };
                            let kinds = &states[j].fields[vi];
                            let (mut ni, mut ns) = (0, 0);
                            let mut fields = Vec::new();
                            for (k, kind) in kinds.iter().enumerate() {
                                let is_str = *kind == FieldKind::Str;
                                let idx = if is_str { &mut ns } else { &mut ni };
                                if let Some(p) = a.fields.get(k) {
                                    fields.push((is_str, *idx, p.clone()));
                                }
                                *idx += 1;
                            }
                            Ok(Atom {
                                src,
                                id: maps[j].tag_to_id[vi],
                                fields,
                            })
                        })
                        .collect()
                })
                .collect()
        };
        for (i, s) in states.iter().enumerate() {
            let slot = maps[i].slot;
            match &s.kind {
                StateKind::Sub { parent, cond } => {
                    let pj = states
                        .iter()
                        .position(|x| x.name == *parent)
                        .ok_or_else(|| {
                            format!("`{}`: the parent state `{parent}` is missing", s.name)
                        })?;
                    table.subs[slot] = Some(SubRule {
                        parent: maps[pj].slot,
                        cond: resolve(cond)?,
                        default_id: maps[i].tag_to_id.first().copied().unwrap_or(0),
                    });
                }
                StateKind::Computed => {
                    let mut variants = Vec::new();
                    for (vi, c) in s.conds.iter().enumerate() {
                        if !c.is_empty() {
                            variants.push((maps[i].tag_to_id[vi], resolve(c)?));
                        }
                    }
                    table.computed[slot] = Some(CompRule { variants });
                }
                StateKind::Root => {}
            }
        }
        let mut shared = self
            .rules
            .0
            .write()
            .map_err(|_| "state rules are poisoned".to_string())?;
        let changed = *shared != table;
        *shared = table;
        Ok((maps, changed))
    }

    fn find(&self, name: &str) -> Option<(Bank, usize)> {
        [Bank::Root, Bank::Sub, Bank::Computed]
            .into_iter()
            .find_map(|b| {
                self.banks[b.index()]
                    .iter()
                    .position(|s| s.name == name)
                    .map(|i| (b, i))
            })
    }

    /// The variant the state enum `name` is in (`GameState` -> `"Playing"`), for Rust. `None` for
    /// a substate or computed state that does not exist now.
    pub fn current(&self, world: &World, name: &str) -> Option<String> {
        let (b, s) = self.find(name)?;
        let v = read(world, b, s)?;
        self.banks[b.index()][s].ids.get(v.id as usize).cloned()
    }

    /// The integers a state's variant carries (`Level(2)` -> `[2]`), for Rust.
    pub fn ints(&self, world: &World, name: &str) -> Vec<i64> {
        self.find(name)
            .and_then(|(b, s)| read(world, b, s))
            .map(|v| v.ints)
            .unwrap_or_default()
    }

    /// Does the (sub or computed) state `name` exist now?
    pub fn exists(&self, world: &World, name: &str) -> bool {
        self.find(name)
            .is_some_and(|(b, s)| read(world, b, s).is_some())
    }

    /// Ask for the variant `variant` of the state enum `name` (applies next frame); false when
    /// the program has no such state or variant, or the state cannot be set now.
    pub fn set(&self, world: &mut World, name: &str, variant: &str) -> bool {
        self.set_with(world, name, variant, vec![], vec![])
    }

    /// [`GoboStates::set`] for a variant with data (`Level(2)`: ints `[2]`).
    pub fn set_with(
        &self,
        world: &mut World,
        name: &str,
        variant: &str,
        ints: Vec<i64>,
        strs: Vec<String>,
    ) -> bool {
        let Some((b, s)) = self.find(name) else {
            return false;
        };
        let Some(id) = self.banks[b.index()][s]
            .ids
            .iter()
            .position(|v| v == variant)
        else {
            return false;
        };
        write(
            world,
            b,
            s,
            StateVal::new(id as u32, ints, strs, &self.rules),
        )
    }

    /// After the rules changed: have the substates and computed states look at their sources again.
    pub(crate) fn refresh(&self, world: &mut World) {
        if let Some(cur) = read(world, Bank::Root, 0) {
            recompute(world, &cur);
        }
    }
}

/// Add the Bevy states of every slot and the system that tells scripts what was entered and left.
pub(crate) fn build(app: &mut App) {
    if !app.is_plugin_added::<StatesPlugin>() {
        app.add_plugins(StatesPlugin);
    }
    let states = GoboStates::default();
    let rules = states.rules.clone();
    app.insert_resource(states);
    macro_rules! roots {
        ($($i:literal),*) => { $(app.insert_state(GoboState::<$i>(StateVal::new(0, vec![], vec![], &rules)));)* };
    }
    roots!(0, 1, 2, 3, 4, 5, 6, 7);
    macro_rules! subs {
        ($($i:literal),*) => { $(app.add_sub_state::<GoboSub<$i>>();)* };
    }
    subs!(0, 1, 2, 3, 4, 5);
    macro_rules! computed {
        ($($i:literal),*) => { $(app.add_computed_state::<GoboComputed<$i>>();)* };
    }
    computed!(0, 1, 2, 3, 4, 5);
    app.add_systems(Update, sync_states.before(crate::ScriptSet::Update));
}

/// Record, for every slot, the value entered and the one left since the last frame; a substate
/// goes back to its default when its parent is entered anew while it stays in being.
pub fn sync_states(world: &mut World) {
    let counts: Vec<usize> = match world.get_resource::<GoboStates>() {
        Some(s) => s.banks.iter().map(Vec::len).collect(),
        None => return,
    };
    let mut root_changes: Vec<(usize, Option<StateVal>, Option<StateVal>)> = Vec::new();
    for (bi, bank) in [Bank::Root, Bank::Sub, Bank::Computed]
        .into_iter()
        .enumerate()
    {
        for i in 0..counts[bi] {
            let cur = read(world, bank, i);
            let mut st = world.resource_mut::<GoboStates>();
            let s = &mut st.banks[bi][i];
            if s.synced && s.seen == cur {
                s.entered = None;
                s.exited = None;
            } else {
                s.exited = s.seen.take();
                s.entered = cur.clone();
                s.seen = cur;
                if bank == Bank::Root && s.synced {
                    root_changes.push((i, s.exited.clone(), s.entered.clone()));
                }
            }
            s.synced = true;
        }
    }
    // a substate whose parent was entered anew, and still lives, starts over
    for (root, old, new) in root_changes {
        let (Some(old), Some(new)) = (old, new) else {
            continue;
        };
        let resets: Vec<(usize, StateVal)> = {
            let st = world.resource::<GoboStates>();
            let table = st.rules.0.read().expect("state rules");
            table
                .subs
                .iter()
                .enumerate()
                .filter_map(|(si, r)| {
                    let r = r.as_ref()?;
                    let holds = |v: &StateVal| {
                        cond_holds(&r.cond, |s| match s {
                            Src::Root(i) if i == root => Some(v),
                            _ => None,
                        })
                    };
                    (r.parent == root && holds(&old) && holds(&new))
                        .then(|| (si, StateVal::new(r.default_id, vec![], vec![], &st.rules)))
                })
                .collect()
        };
        for (si, default) in resets {
            if read(world, Bank::Sub, si).is_some_and(|v| v != default) {
                write(world, Bank::Sub, si, default);
            }
        }
    }
}

pub struct StateApi;
#[gobo::module(name = "state", ctx = HostCtx)]
impl StateApi {
    /// `S::set(v)`: ask for variant number `tag` of the program's state `slot`, with its data
    /// (the integers and booleans, then the strings, in order).
    pub fn __set(ctx: &mut HostCtx, slot: i64, tag: i64, ints: Vec<i64>, strs: Vec<String>) {
        let Some(m) = ctx.q().states.get(slot as usize).cloned() else {
            return;
        };
        let (Some(bank), Some(&id)) = (m.bank, m.tag_to_id.get(tag as usize)) else {
            return;
        };
        let rules = ctx.world().resource::<GoboStates>().rules.clone();
        write(
            ctx.world(),
            bank,
            m.slot,
            StateVal::new(id, ints, strs, &rules),
        );
    }
    /// The variant number of the program's state `slot`: now (`which` 0), just entered (1) or
    /// just left (2); -1 when there is none (a substate that does not exist, nothing entered).
    pub fn __tag(ctx: &mut HostCtx, slot: i64, which: i64) -> i64 {
        Self::value(ctx, slot, which)
            .and_then(|(m, v)| m.id_to_tag.get(&v.id).map(|t| i64::from(*t)))
            .unwrap_or(-1)
    }
    /// The `k`th integer (or boolean, 0 or 1) the variant carries.
    pub fn __int(ctx: &mut HostCtx, slot: i64, which: i64, k: i64) -> i64 {
        Self::value(ctx, slot, which)
            .and_then(|(_, v)| v.ints.get(k as usize).copied())
            .unwrap_or(0)
    }
    /// The `k`th string the variant carries.
    pub fn __str(ctx: &mut HostCtx, slot: i64, which: i64, k: i64) -> String {
        Self::value(ctx, slot, which)
            .and_then(|(_, v)| v.strs.get(k as usize).cloned())
            .unwrap_or_default()
    }
}

impl StateApi {
    fn value(ctx: &mut HostCtx, slot: i64, which: i64) -> Option<(Arc<StateMap>, StateVal)> {
        let m = ctx.q().states.get(slot as usize)?.clone();
        let bank = m.bank?;
        let v = match which {
            0 => read(ctx.world(), bank, m.slot),
            _ => {
                let st = ctx.world().get_resource::<GoboStates>()?;
                let s = st.banks[bank.index()].get(m.slot)?;
                if which == 1 {
                    s.entered.clone()
                } else {
                    s.exited.clone()
                }
            }
        }?;
        Some((m, v))
    }
}
