//! Host modules (L4f): the vocabulary a host adds to the language, declared as data.
//!
//! The language core knows types, generics, traits, coroutines (suspension), modules and the
//! attribute mechanism. Everything about entities, components, systems and time lives in **host
//! modules** that a script imports like any other module:
//!
//! ```gobo
//! use ecs::{spawn, query, res, set_res, send, component, system, behaviour}
//! use time::wait
//!
//! @component struct Bullet { vy: float = 14.0 }
//! @system @schedule(Update)
//! fn move_bullets(dt: float) { for (b, var t) in query<Bullet, mut Transform>() { .. } }
//! ```
//!
//! A [`HostModule`] is the declaration of one such module: the functions a script may call by
//! bare name once they are imported (`fn`s, with their signature as text for hover and signature
//! help), and the attributes it defines (`@component`, `@system`, ..., each valid on one kind of
//! item, with the companion attributes that come with it). The registry ([`modules`]) is what the
//! import gate ([`crate::hostgate`]), the migration ([`crate::migrate`]) and the language server
//! (completion after `use ecs::` and after `@`, hover, auto-import) read; nothing in the
//! checker, the compiler or the VM mentions a name from it.
//!
//! What *implements* a module is its lowering pass: for `ecs` it is [`crate::ecs`], which turns an
//! annotated struct into a component type, a `@system` function into a system with an access set
//! computed from the queries and `res` calls of its body, and every `query<..>` / `spawn(..)` call
//! site into the host calls of its concrete type list, once, at load time, so a call costs what a
//! hand-written host function costs. See `docs/guide/host-modules.md`.

/// What an attribute may be written on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// `struct Name { .. }`
    Struct,
    /// `fn name(..)`
    Fn,
    /// A `fn` inside a `@behaviour` struct (a hook).
    Hook,
}

/// A function a module exports (called by bare name after `use module::name`).
#[derive(Clone, Copy, Debug)]
pub struct HostFn {
    pub name: &'static str,
    /// `spawn(components..) -> Entity`, as shown by hover and signature help.
    pub signature: &'static str,
    pub doc: &'static str,
    /// Written with generic arguments (`query<..>()`, `res<R>()`): parsed as its own expression.
    pub generic: bool,
}

/// An attribute a module defines.
#[derive(Clone, Copy, Debug)]
pub struct HostAttr {
    pub name: &'static str,
    pub target: Target,
    /// `@behaviour(requires: A, B)`, as shown by hover and completion.
    pub usage: &'static str,
    pub doc: &'static str,
    /// Valid only next to this attribute of the same module (`@schedule` needs `@system`).
    /// Importing the parent is enough: companions need no import of their own.
    pub companion_of: Option<&'static str>,
}

/// One host module.
#[derive(Clone, Copy, Debug)]
pub struct HostModule {
    pub name: &'static str,
    pub doc: &'static str,
    pub fns: &'static [HostFn],
    pub attrs: &'static [HostAttr],
    /// Types the module exports (importing them is allowed, never required: they are in scope).
    pub types: &'static [&'static str],
}

impl HostModule {
    /// Every name `use name::<item>` accepts.
    pub fn item_names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.fns
            .iter()
            .map(|f| f.name)
            .chain(
                self.attrs
                    .iter()
                    .filter(|a| a.companion_of.is_none())
                    .map(|a| a.name),
            )
            .chain(self.types.iter().copied())
    }
    pub fn function(&self, name: &str) -> Option<&'static HostFn> {
        self.fns.iter().find(|f| f.name == name)
    }
    pub fn attribute(&self, name: &str) -> Option<&'static HostAttr> {
        self.attrs.iter().find(|a| a.name == name)
    }
}

const fn f(
    name: &'static str,
    signature: &'static str,
    doc: &'static str,
    generic: bool,
) -> HostFn {
    HostFn {
        name,
        signature,
        doc,
        generic,
    }
}

const fn a(
    name: &'static str,
    target: Target,
    usage: &'static str,
    doc: &'static str,
    companion_of: Option<&'static str>,
) -> HostAttr {
    HostAttr {
        name,
        target,
        usage,
        doc,
        companion_of,
    }
}

/// `use ecs::*`: entities, components, resources, messages, systems and behaviours.
pub const ECS: HostModule = HostModule {
    name: "ecs",
    doc: "The entity-component-system vocabulary of the host: declare components, resources, messages, systems and behaviours, and reach them with queries and commands.",
    fns: &[
        f(
            "query",
            "query<[mut] A, B, Entity, Option<C>>(with: .., without: .., changed: ..) -> rows",
            "Iterate the entities that have the listed components (`mut` writes back). Valid in a `@system` fn.",
            true,
        ),
        f(
            "removed",
            "removed<C>() -> [Entity]",
            "The entities that lost the component `C` this frame.",
            true,
        ),
        f(
            "res",
            "res<R>() -> R",
            "A copy of the resource `R` (write it back with `set_res`).",
            true,
        ),
        f(
            "set_res",
            "set_res(value: R)",
            "Replace the resource of the type of `value`.",
            false,
        ),
        f(
            "spawn",
            "spawn(components..) -> Entity",
            "Create an entity with the given components (and behaviours) after the stage.",
            false,
        ),
        f(
            "send",
            "send(message: M)",
            "Send a message (to behaviours' `message` hooks and to Rust).",
            false,
        ),
        f(
            "trigger",
            "trigger(target: Entity, event: E)",
            "Trigger an event on one entity.",
            false,
        ),
        f(
            "insert",
            "insert(entity: Entity, component: C)",
            "Add a component or behaviour to an entity.",
            false,
        ),
        f(
            "remove",
            "remove(entity: Entity, C)",
            "Remove a component from an entity.",
            false,
        ),
    ],
    types: &["Entity"],
    attrs: &[
        a(
            "component",
            Target::Struct,
            "@component struct Name { field: T = default }",
            "A component: plain data stored on entities and in scenes; its fields are exports.",
            None,
        ),
        a(
            "resource",
            Target::Struct,
            "@resource struct Name { field: T = default }",
            "A resource: one value per world (flat fields only: no strings, lists or maps).",
            None,
        ),
        a(
            "message",
            Target::Struct,
            "@message struct Name { .. }",
            "A message: `send` it, read it in `message` hooks or in Rust.",
            None,
        ),
        a(
            "event",
            Target::Struct,
            "@event struct Name { .. }",
            "An event: `trigger` it on an entity.",
            None,
        ),
        a(
            "system",
            Target::Fn,
            "@system @schedule(Update) @after(other) fn name(dt: float)",
            "A system: runs every frame in its schedule; its access set is computed from its queries and `res` calls.",
            None,
        ),
        a(
            "schedule",
            Target::Fn,
            "@schedule(First | PreUpdate | Update | PostUpdate | FixedUpdate | Last)",
            "The schedule a system runs in.",
            Some("system"),
        ),
        a(
            "before",
            Target::Fn,
            "@before(other_system)",
            "Run before another system.",
            Some("system"),
        ),
        a(
            "after",
            Target::Fn,
            "@after(other_system)",
            "Run after another system.",
            Some("system"),
        ),
        a(
            "behaviour",
            Target::Struct,
            "@behaviour(requires: [Transform]) struct Name { export x: T = v, state: T }",
            "A behaviour: the struct is the state of one instance per entity (exports show in Details); its hooks are the `@on` methods of `impl Name`. The host attaches it to entities.",
            None,
        ),
        a(
            "on",
            Target::Hook,
            "@on(start | update | fixed_update | late_update | enable | disable | despawn | event | message | change | reload | edit | run)",
            "Marks a method of a behaviour's `impl` as the hook of that name. Parameters are injected by the host: `dt: float`, `e: Entity`, `var t: Transform` (a required component) or the message, event or component the hook is about.",
            None,
        ),
        a(
            "editor",
            Target::Hook,
            "@editor",
            "The hook also runs in the Studio's Edit World.",
            Some("on"),
        ),
    ],
};

/// `use time::wait`: suspending a coroutine for a while.
pub const TIME: HostModule = HostModule {
    name: "time",
    doc: "Waiting inside coroutines: the host decides what a frame and a second are.",
    fns: &[
        f(
            "wait",
            "wait(seconds: float)",
            "Suspend the coroutine for that many seconds of game time.",
            false,
        ),
        f(
            "wait_frames",
            "wait_frames(frames: int)",
            "Suspend the coroutine for that many frames.",
            false,
        ),
        f(
            "yield_frame",
            "yield_frame()",
            "Suspend until the next frame.",
            false,
        ),
        f(
            "next_frame",
            "next_frame() -> float",
            "Suspend until the next frame; returns its delta time.",
            false,
        ),
        f(
            "wait_until",
            "wait_until(|| condition)",
            "Suspend until the condition holds (checked every frame).",
            false,
        ),
        f(
            "tween",
            "tween(place, to, seconds, Ease::..)",
            "Move a value to a target over time (sugar for a loop with `yield_frame`).",
            false,
        ),
        f(
            "tween_from",
            "tween_from(place, from, to, seconds, Ease::..)",
            "As `tween`, starting from a given value.",
            false,
        ),
    ],
    attrs: &[],
    types: &[],
};

static MODULES: [HostModule; 2] = [ECS, TIME];

/// The host modules the language ships with, in declaration order.
pub fn modules() -> &'static [HostModule] {
    &MODULES
}

/// The module called `name`.
pub fn module(name: &str) -> Option<&'static HostModule> {
    MODULES.iter().find(|m| m.name == name)
}

/// The host modules that export a function called `name`.
pub fn modules_with_fn(name: &str) -> impl Iterator<Item = &'static HostModule> + '_ {
    MODULES.iter().filter(move |m| m.function(name).is_some())
}

/// The module that defines the attribute `name` (companions included).
pub fn module_with_attr(name: &str) -> Option<(&'static HostModule, &'static HostAttr)> {
    MODULES
        .iter()
        .find_map(|m| m.attribute(name).map(|at| (m, at)))
}
