# Host modules: how a host adds vocabulary to the language

> Guide page for Gobo L4f. The language core knows **types, generics, traits, coroutines, modules and
> attributes**. Entities, components, queries, systems, `spawn` and `wait` are not part of it: a *host module*
> provides them, and a script imports what it uses.

```gobo
use ecs::{spawn, query, res, insert_res, send, @component, @resource, @system, @behaviour, @on}
use time::wait
use ecs::Entity

@component struct Bullet { vy: float = 14.0, hostile: bool = false }
@resource struct Game { score: int = 0 }

@system(Update, after: [fire]) 
fn move_bullets(dt: float) {
    for (e, b, t) in query<Entity, Bullet, mut Transform>() { t.translation.y += b.vy * dt }
}
```

## What a script sees

| From | Names | Import |
|---|---|---|
| `ecs` | functions `query removed res set_res spawn send trigger insert remove`; attributes `@component @resource @message @event @system(..) @behaviour(..) @on(..)` (and `@editor`, the companion of `@on`); the type `Entity` | `use ecs::{..}` or `use ecs::*` |
| `time` | `wait wait_frames yield_frame next_frame wait_until tween tween_from` | `use time::wait` ... |
| `math rand log` | the std modules (L4e) | `use math` ... |

The rule is the one of every module: a file that uses `query` without `use ecs::query` (or `use ecs::*`) gets
`E0258 `query` comes from the host module `ecs`, which this file does not import`, with the quick fix *Add
`use ecs::query`*; an import of a name the module does not have is `E0257` with a "did you mean". The companion
`@editor` needs no import of its own once `on` is imported.
The L4e keywords (`component`, `resource`, `message`, `event`, `system`, `behaviour`, `on hook(..)`) are gone:
`E0260` with the quick fix *Migrate this file to the L4f syntax* (the same rewrite as `gobo migrate`, below).

## The declaration of a module (Rust)

A module is data, [`gobo_core::hostmod::HostModule`]: its functions (name, signature text, doc, whether they are
written with generic arguments) and its attributes (name, what they may be written on, usage text, doc, the
attribute they are a companion of). The registry `hostmod::modules()` is what the import gate, the migration
tool and the language server read: completion after `use ecs::` and after `@`, auto-import, hover text, the quick
fixes. Nothing in the checker, the compiler or the VM mentions a name from it.

```rust
pub const TIME: HostModule = HostModule {
    name: "time",
    doc: "Waiting inside coroutines: the host decides what a frame and a second are.",
    fns: &[f("wait", "wait(seconds: float)", "Suspend the coroutine for that many seconds.", false)],
    attrs: &[],
    types: &[],
};
```

```rust
a("system", Target::Fn, "@system(Update, after: [other]) fn name(dt: float)",
  "A system: runs every frame in its schedule; its access set is computed from its queries and `res` calls.", None),
```

## What implements a module

A module's **lowering pass**: for `ecs` it is `gobo_core::ecs`, which runs before type checking and turns the
annotated items into what the checker already has:

* `@component struct`, `@resource struct`, `@message struct`, `@event struct` become plain structs with a role
  (components and resources are stored in scenes: their fields are exports);
* `@system fn name(dt: float)` becomes a function with an **access set** computed from its `query<..>` and `res`
  calls (scheduling and change detection read it), and every `query<..>`, `spawn(..)`, `send(..)`, `set_res(..)`
  call site becomes the host calls of its *concrete* type list, once, at load time: a query is two host calls per
  system, not two per entity, exactly as before L4f;
* `@behaviour(requires: [A, B]) struct` plus `impl` is a behaviour: see [behaviours](behaviours.md).

`wait`, `wait_frames`, `yield_frame` compile to the core's *suspend with a reason* instruction (time, frames,
condition); the host decides how a reason is resumed.

The core attributes stay core because they are language or tooling level: `@test`, `@range`, `@unit`, `@group`,
`@visible_if`, `@was`, `@reload`, `@tool`, `@menu`, `@shortcut`.

## Attribute syntax: one attribute with arguments

Each declaration is **one attribute with arguments**, no companion attributes: `@system` (schedule positional,
default `Update`; `after: [..]` and `before: [..]` list systems, paths like `bullets::move_bullets` allowed),
`@behaviour(requires: [Transform], after: [Mover])`, `@on(update)`. Named arguments are `name: value`; an unknown
argument is `E0262` with the list of the attribute's arguments (`run_if:` for systems is a follow-up). The
attribute's schema lives in the host module's declaration, and the old `@schedule`, `@after` and `@before`
attributes are `E0260` with the migration quick fix, which folds them into the one attribute. A field may
carry attributes before or after its modifier: `export @range(0, 180) @unit("deg") open_angle: float = 90.0`.

## `gobo migrate`

```
gobo migrate [--check] [--rust] PATH...
```

Rewrites L4e scripts in place (a directory is walked for `.gobo` files), changing only the tokens that change, so
comments and layout stay: keywords become attributes, hooks move into `impl Name { .. }` as `@on(kind) fn`
methods with `var self`, `coro run()` gets `@on(run)`, and the `use ecs::{..}` / `use time::{..}` lines are added.
Running it again changes nothing. `--rust` does the same to the string literals of `.rs` files (tests that embed
scripts). The language server offers it as a quick fix on the first `E0260` of a file.

## What is not done yet (L4f follow-ups)

The module declarations are data plus a built-in lowering pass; a third-party host cannot yet register its own
generic functions (with trait bounds and a variadic type pack) and a Rust resolution callback. Bevy's types
(`Transform`, `Name`) and the game's Rust-registered types are still in scope without an import, and `Vec3`, `Quat`
are still in the bare prelude. See the beads labelled `l4f-followup`.
