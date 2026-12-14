# Host modules: how a host adds vocabulary to the language

> Guide page for Gobo L4f and L4g. The language core knows **types, generics, traits, coroutines, modules and
> attributes**. Entities, components, queries, systems, `spawn` and `wait` are not part of it: a *host module*
> provides them, and a script imports what it uses. **Nothing appears from nowhere:** functions, types and
> attributes (with their `@`) are all imported with `use`.

```gobo
use bevy::Transform                                  // a Rust type, from the module `bevy`
use volley::{Pad, Burst}                             // the game's own types, from the module named after its crate
use math::Vec3
use ecs::{spawn, query, res, send, despawn_all, Entity, @component, @resource, @system, @behaviour, @on}
use time::wait

@component struct Bullet { vy: float = 14.0, hostile: bool = false }
@resource struct Game { score: int = 0 }

@system(Update, after: [fire], run_if: playing)
fn move_bullets(dt: float) {
    var game = res<mut Game>()                       // written back after each change
    for (e, b, t) in query<Entity, Bullet, mut Transform>() {
        t.translation.y += b.vy * dt                 // `mut` is the write-back, no `var`
        if t.translation.y > 6.0 { e.despawn() }     // commands on an entity are methods of `Entity`
    }
}
```

## What a script sees

| From | Names | Import |
|---|---|---|
| `ecs` | functions `query removed res has_res remove_res insert_res spawn send despawn_all`; attributes `@component @resource @message @event @system(..) @behaviour(..) @on(..)` (and `@editor`, the companion of `@on`); the type `Entity` with the methods `despawn is_alive insert remove trigger get has` | `use ecs::{..}` or `use ecs::*`; attributes with their `@`: `use ecs::@system` |
| `time` | functions `wait wait_frames next_frame tween tween_from animate` (`wait_until { .. }`, `race { .. }` and `all { .. }` are keyword blocks); the type `Timer` | `use time::{wait, Timer}` |
| `ui` | functions `spawn spawn_node spawn_under fill despawn find find_in root_of set_text text_of set_visible set_enabled set_value value_of set_on is_on set_items`, the builder `panel column row stack grid scroll text image button slider toggle progress list text_input`; the attribute `@node("id")`; the types `Widget Clicked Changed` ([UI documents and controllers](ui.md), G3) | `use ui`, `use ui::{@node, Clicked}` |
| `editor` | attributes `@data @validate(T) @test @tool @menu @shortcut @reload @range @unit @group @visible_if @was`; the types `Curve CurveKey Gradient GradientStop Problem` | `use editor::{@range, Problem}` |
| `math` | the std module (functions `sin min max clamp ..`, `math::range(n)`) and the types `Vec2 Vec3 Vec4 Quat Color Ease` | `use math` for `math::sin(x)`, `use math::{Vec3, Quat}` for the types |
| `rand log` | the std modules | `use rand` ... |
| `bevy` | the Bevy types the host registered (`Transform`, `Name`, ...) | `use bevy::Transform` |
| the game's crate name | the types its `#[derive(GoboData)]` components and messages declare | `use volley::Pad` |

The rule is the one of every module: a file that uses `query` without `use ecs::query` (or `use ecs::*`) gets
`E0258 `query` comes from the host module `ecs`, which this file does not import`, with the quick fix *Add
`use ecs::query`*; the same for `Vec3` (`use math::Vec3`), `Transform` (`use bevy::Transform`) and `@system`
(`use ecs::@system`). An import of a name the module does not have is `E0257` with a "did you mean". The companion
`@editor` needs no import of its own once `@on` is imported. A host module can also be used by a qualified call
(`use time` then `time::wait(1.0)`).

Older forms are errors with a quick fix that is the whole [`gobo migrate`](#gobo-migrate) of the file: `E0260` for the L4e
keywords, `E0261` for L4g (`set_res`, `insert(e, c)`, the list helpers as free functions, `use ecs::system` without
the `@`, `data`/`validate`/`test` keywords, attributes before the modifier), `E0266` for bare fields.

## The declaration of a module (Rust)

A module is data, [`gobo_core::hostmod::HostModule`]: its functions (name, signature text, doc, whether they are
written with generic arguments), its attributes (name, what they may be written on, usage text, doc, the attribute
they are a companion of), its methods on types (`Entity`) and its types. **A host adds its own module with
`hostmod::register`**: the import gate, the migration tool and the language server (completion after `use game::` and
after `@`, auto-import, hover, signature text, the quick fixes) read the registry; nothing in the checker, the
compiler or the VM mentions a name from it.

```rust
use gobo_core::hostmod::{self, HostAttr, HostFn, HostMethod, HostModule, Target};

/// `use game::{despawn_all, @boss}`
static GAME: HostModule = HostModule {
    name: "game",
    doc: "What my game adds to the language.",
    fns: &[HostFn {
        name: "despawn_all",
        // generic: written with type arguments, `despawn_all<Bullet>()`; the bound is documented here
        signature: "despawn_all<C: Component>()",
        doc: "Despawn every entity that has the component C.",
        generic: true,
    }],
    attrs: &[HostAttr {
        name: "boss",
        target: Target::Struct,
        usage: "@boss(phases: 3) struct Name { export hp: float = 100.0 }",
        doc: "A boss behaviour: the host adds the health bar and the music.",
        companion_of: None,
    }],
    methods: &[HostMethod {
        ty: "Entity",
        name: "ping",
        signature: "e.ping()",
        doc: "Flash the entity.",
    }],
    types: &[],
};

// once, when the plugin is built
hostmod::register(&GAME);
```

The *types* a Rust host declares come from `#[derive(GoboData)]`: `#[gobo(component, name = "Pad")]` puts the type in
the module named after the crate (`use volley::Pad`; `#[gobo(module = "game")]` overrides it, `module = ""` leaves
it in scope everywhere); `bevy_gobo` puts Bevy's own components in `bevy`. The `.goboi` interface file says it with
`@component @module("bevy") struct Transform { .. }`, and that is what the gate and the migration read.

## What implements a module

A module's **lowering pass**: for `ecs` it is `gobo_core::ecs`, which runs before type checking and turns the
annotated items into what the checker already has:

* `@component struct`, `@resource struct`, `@message struct`, `@event struct` become plain structs with a role
  (components and resources are stored in scenes: their fields are exports);
* `@system fn name(dt: float)` becomes a function with an **access set** computed from its `query<..>` and `res`
  calls (scheduling and change detection read it); `run_if: f` puts `if not f() { return }` in front of its body;
  every `query<..>`, `spawn(..)`, `send(..)`, `insert_res(..)` call site becomes the host calls of its *concrete*
  type list, once, at load time: a query is two host calls per system, not two per entity;
* `var g = res<mut G>()` and `if let Some(t) = e.get<mut C>()` become a local copy plus a write of the copy after each
  statement that changes it (`insert_res(g)` / `e.insert(t)`); `despawn_all<C>()` is `for e in query<Entity>(with: C)
  { e.despawn() }`;
* `@behaviour(requires: [A, B]) struct` plus `impl` is a behaviour: see [behaviours](behaviours.md).

`wait`, `wait_frames`, `next_frame` compile to the core's *suspend with a reason* instruction (time, frames,
condition); the host decides how a reason is resumed.

**The seam (L4i, bead `.117`).** The core compiles in a fixed order and the host's vocabulary enters at two points, both
through the traits of `gobo_core::lowering`:

```rust
pub trait Lowering: Sync {
    /// rewrite the items of the module (a `behaviour`, `query<..>`, `res<R>()`, `spawn(..)`) into plain Gobo
    fn lower(&self, module: Module, skip: usize) -> Lowered;
    /// the checks that need types, after the checker
    fn validate(&self, hir: &Hir, info: &dyn HostInfo) -> Vec<Diagnostic>;
}
pub trait HostInfo: Any + Debug + Send + Sync {
    fn run_to_completion(&self, func: &str) -> Option<String>; // hooks and systems: why they cannot wait
    fn type_role(&self, name: &str) -> &'static str;          // "component", "behaviour", .. for the type table
    fn hidden_struct(&self, name: &str) -> bool;              // `Ship$init`, `Guard$rc`: not listed
    fn as_any(&self) -> &dyn Any;
}
```

`ecs::EcsLowering` is the provider (`gobo_core::lowering::default_lowering()`). The coroutine analysis (`coro::analyze`)
and the type table no longer name the ECS; they ask `HostInfo`. A host that wants a different vocabulary implements the
two traits and the pipeline calls it.

**What is *not* generic yet, exactly.** (1) The **syntax**: the parser reads the shapes `query<..>`, `res<..>()`,
`has_res<..>()`, `remove_res<..>()`, `get<..>()`, `has<..>()`, `remove<..>()`, `despawn_all<..>()` and the `behaviour`
items as AST nodes (`ExprKind::Query`, `ExprKind::Access`, `Item::Behaviour`), so they are not a `.goboi` declaration.
(2) The typed table `Hir::ecs` / `Program::ecs` (`EcsInfo`) is what `bevy_gobo` and the language server read by field.
(3) `ecs.rs` (3 k lines) and its two helpers still live in `gobo-core`, because they use the checker's own helpers
(`suggest_name`, `hostmod`) and the AST. (4) A `.goboi` cannot declare `fn spawn<..C: Component>(..C) -> Entity` with a
bound and a variadic pack, and a Rust callback per call site does not exist: the call sites are rewritten by the lowering
pass before the checker, which is what the callback would do after it. Moving (3) into its own crate and replacing (1) by
declared generics is the remaining work (bead `l4i-followup`: `gobo-lb8`).

## Attribute syntax: one attribute with arguments

Each declaration is **one attribute with arguments**, no companion attributes: `@system` (schedule positional,
default `Update`; `after: [..]` and `before: [..]` list systems, paths like `bullets::move_bullets` allowed;
`run_if: f`), `@behaviour(requires: [Transform], after: [Mover])`, `@on(update)`. Named arguments are
`name: value`; an unknown argument is `E0262` with the list of the attribute's arguments. The attribute's schema
lives in the host module's declaration. A field has its modifier first, then its attributes: `export @range(0, 180)
@unit("deg") open_angle: float = 90.0`.

## `gobo migrate`

```
gobo migrate [--check] [--rust] [--interface FILE.goboi] PATH...
```

Rewrites older scripts in place (a directory is walked for `.gobo` files), changing only the tokens that change, so
comments and layout stay. L4e to L4f: keywords become attributes, hooks move into `impl Name { .. }` as `@on(kind) fn`
methods with `var self`. L4f to L4g: `var g = res<G>(); ..; set_res(g)` becomes `var g = res<mut G>()`, `for (var t, ..)`
loses its `var`, bare fields become `self.x`, `self.entity.pos` becomes `self.transform.translation`, `insert(e, c)`
becomes `e.insert(c)`, `map(xs, f)` becomes `xs.map(f)`, `range(n)` becomes `math::range(n)`, `math::imin` becomes
`math::min`, `data`/`validate`/`test` become `@data`/`@validate(T)`/`@test("..")`, attributes are imported with their
`@`, the modifier moves before the attributes, a bare behaviour field gets `var`, and the `use` lines for the
modules and types a file uses are added. Types of the host interface are imported from the module the
`.goboi` gives them (`--interface`, or a `.goboi` next to the script). Running it again changes nothing. `--rust`
does the same to the string literals of `.rs` files. The language server offers it as a quick fix on the first
error of each kind in a file.

See also [input and states](input-and-states.md) (the `input` and `state` modules of G1) and
[scenes, assets, audio, camera and save](scenes-assets-audio-camera-save.md) (G2; the `///` doc of a host function reaches
the generated `.goboi` and so hover and completion) and [UI documents, widgets and controllers](ui.md) (G3: the `ui` module and `@node`).
