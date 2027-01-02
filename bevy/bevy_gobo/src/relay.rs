//! Script events that cross between processes. A game that runs its world on a server and its player on a client keeps the
//! scripts of both as they are: an event triggered on a [`Proxy`] (an entity whose real one lives in the other process)
//! waits in the [`EventRelay`]'s outbox instead of reaching the local handlers, and the events delivered to a [`Shared`]
//! entity are copied there for those who only watch. The game carries them over its own network and puts them in with
//! [`GoboRuntime::receive_event`]. Nothing here runs without the resource.
use crate::host::PendingEvent;
use crate::runtime::GoboRuntime;
use bevy::prelude::*;
use gobo_core::bytecode::Program;
use gobo_core::ty::{Ty, Types};
use std::collections::HashSet;

/// Stands here for an entity that lives in another process.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Proxy;

/// Lives here and is watched from other processes.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct Shared;

/// Which events triggered on a [`Proxy`] leave; the others stay with the local handlers.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Away {
    #[default]
    None,
    Only(HashSet<String>),
    All,
}

impl Away {
    pub fn only(names: &[&str]) -> Away {
        Away::Only(names.iter().map(|name| name.to_string()).collect())
    }
    fn has(&self, name: &str) -> bool {
        match self {
            Away::None => false,
            Away::Only(names) => names.contains(name),
            Away::All => true,
        }
    }
}

/// An event on its way out.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub name: String,
    pub target: Entity,
    /// Who set it off, when the runtime knows (see [`crate::HostCtx::cause`]).
    pub cause: Option<Entity>,
    pub words: Vec<u64>,
    /// The words that are entities of this process (the other side has its own numbers for them).
    pub entities: Vec<usize>,
    /// Handled here too: this is the copy for the watchers.
    pub copy: bool,
}

#[derive(Resource, Clone, Debug, Default)]
pub struct EventRelay {
    pub away: Away,
    /// The events delivered to a [`Shared`] entity that its watchers also get.
    pub copy: HashSet<String>,
    /// The proxies here only draw what happens elsewhere: an event their own scripts set off, or one that follows from a
    /// received one, is dropped instead of leaving.
    pub quiet: bool,
    /// What a quiet proxy may still say: events of a script that runs only here (the real one has no such state).
    pub own: HashSet<String>,
    outbox: Vec<Outgoing>,
}

impl EventRelay {
    pub fn new(away: Away, copy: &[&str]) -> EventRelay {
        EventRelay {
            away,
            copy: copy.iter().map(|name| name.to_string()).collect(),
            quiet: false,
            own: HashSet::new(),
            outbox: Vec::new(),
        }
    }
    pub fn quiet(self) -> EventRelay {
        EventRelay {
            quiet: true,
            ..self
        }
    }
    pub fn with_own(self, names: &[&str]) -> EventRelay {
        EventRelay {
            own: names.iter().map(|name| name.to_string()).collect(),
            ..self
        }
    }
    /// What left since the last call, in order.
    pub fn take(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.outbox)
    }
}

/// Decides for one event about to be delivered: `true` when the local handlers must not get it.
pub(crate) fn leaves(world: &mut World, prog: &Program, event: &PendingEvent) -> bool {
    let PendingEvent {
        target,
        cause,
        words,
        ..
    } = event;
    let (target, cause) = (*target, *cause);
    let Some(relay) = world.get_resource::<EventRelay>() else {
        return false;
    };
    let name = prog.ecs.events[event.ty].name.as_str();
    let Ok(body) = world.get_entity(target) else {
        return false;
    };
    let away = !event.received && body.contains::<Proxy>() && relay.away.has(name);
    let copy = !away && body.contains::<Shared>() && relay.copy.contains(name);
    if !away && !copy {
        return false;
    }
    // what a proxy's own scripts set off while they draw it: the real one does the same where it lives
    if away
        && relay.quiet
        && (event.echo
            || !relay.own.contains(name)
                && cause.is_some_and(|by| world.get::<Proxy>(by).is_some()))
    {
        return true;
    }
    let mut entities = Vec::new();
    if let Some(ty) = prog.struct_ty(name) {
        entity_words(prog, ty, words, 0, &mut entities);
    }
    let out = Outgoing {
        name: name.to_string(),
        target,
        cause,
        words: words.clone(),
        entities,
        copy,
    };
    world.resource_mut::<EventRelay>().outbox.push(out);
    away
}

/// Who an event triggered now is put down to: the one who began the chain, or the one whose behaviour is running. Where the
/// proxies only draw, what someone here does about an event of theirs is their own doing.
pub(crate) fn cause_of(
    world: &World,
    cause: Option<Entity>,
    caller: Option<Entity>,
) -> Option<Entity> {
    let drawn = |who: Entity| world.get::<Proxy>(who).is_some();
    if let (Some(first), Some(now)) = (cause, caller)
        && drawn(first)
        && !drawn(now)
        && world.get_resource::<EventRelay>().is_some_and(|r| r.quiet)
    {
        return caller;
    }
    cause.or(caller)
}

/// The indices of the entity words of a flat value.
fn entity_words(prog: &Program, ty: Ty, words: &[u64], at: usize, out: &mut Vec<usize>) {
    match ty {
        Ty::Entity => out.push(at),
        Ty::Struct(id) => {
            for field in &prog.structs[id as usize].fields {
                entity_words(prog, field.ty, words, at + field.offset as usize, out);
            }
        }
        Ty::Opt(id) if words.get(at).is_some_and(|tag| *tag != 0) => {
            entity_words(prog, prog.tab.inner(id), words, at + 1, out);
        }
        _ => {}
    }
}

impl GoboRuntime {
    /// The names of every event the scripts have, in a fixed order: two processes with the same scripts agree on the numbers.
    pub fn event_names(&self) -> Vec<String> {
        let Some(prog) = self.program() else {
            return Vec::new();
        };
        let mut names: Vec<String> = prog.ecs.events.iter().map(|e| e.name.clone()).collect();
        names.sort();
        names
    }
    /// Which words of an event `name` are entities, when they are as many as the event has.
    pub fn event_entities(&self, name: &str, words: &[u64]) -> Option<Vec<usize>> {
        let prog = self.program()?;
        let ty = prog.struct_ty(name)?;
        let types = Types {
            structs: &prog.structs,
            tab: &prog.tab,
        };
        if types.width(ty) as usize != words.len() {
            return None;
        }
        let mut out = Vec::new();
        entity_words(prog, ty, words, 0, &mut out);
        Some(out)
    }
    /// Put in an event another process sent: it reaches the local handlers at the next script stage, even on a [`Proxy`].
    /// `words` come from outside, so they are checked against the event's type; `entities` are already this process's.
    pub fn receive_event(
        &mut self,
        name: &str,
        target: Entity,
        cause: Option<Entity>,
        words: Vec<u64>,
    ) -> Result<(), String> {
        let prog = self.program().ok_or("no script is loaded")?;
        if !prog.ecs.events.iter().any(|e| e.name == name) {
            return Err(format!("no event named `{name}`"));
        }
        let ty = prog
            .struct_ty(name)
            .ok_or_else(|| format!("no event named `{name}`"))?;
        let types = Types {
            structs: &prog.structs,
            tab: &prog.tab,
        };
        if types.width(ty) as usize != words.len() {
            return Err(format!("`{name}` has {} words", words.len()));
        }
        let words = prog.encode_flat(ty, &prog.decode_flat(ty, &words))?;
        self.push_event(name, target, cause, words, true);
        Ok(())
    }
}
