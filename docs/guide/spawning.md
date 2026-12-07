# Spawning, commands, resources and messages

> Guide page for Gobo L4e and L4g (the entity commands are methods of `Entity`, written with `use ecs::{spawn, ..}`). All of this works in `bevy_gobo` (systems, hooks and coroutines).

## `spawn`, `despawn`, `insert`, `remove`

```gobo
let e = spawn(Bullet { vy: 14.0 }, Transform { translation: Vec3::new(x, y, 0.0) })   // script and Rust components
e.insert(Burst2 { size: 2.0 })                 // a component literal
e.remove<Marker>()
e.despawn()
spawn(Pulse)                                   // a behaviour: attached with its default exports (no `;` needed to discard the Entity)
spawn(Ship { speed: 12.0, home: Vec3::new(1.0, 2.0, 0.0) }, Transform { .. })   // a behaviour literal: export values
```

* `spawn(a, b, ..)` takes literals of components (script `component`s, `Transform`, Rust components registered with
  `register_gobo_component`) and bare behaviour names. It returns the new `Entity`. `Transform` has defaults, so
  `Transform { translation: p }` is enough. The value of a `spawn(..)` that nobody needs ends with `;` in a block
  that must be `()` (an `if` or `for` body).
* **Timing.** The entity and its components exist **at once** (the handle is valid immediately, queries later in the
  same stage see it, a running query loop does not: it iterates the snapshot it started with). `despawn` is applied
  **after the script stage**, so the entity's own hooks and later systems of the same stage still see a consistent
  world, then `on destroy` runs. A **behaviour** (`spawn(Ship)`, `e.insert(Ship)`) attaches after the stage too (the
  runtime must be in the world), so its `on start` runs in the next stage; its `requires` are inserted with their
  defaults as always. **A behaviour literal** (`Ship { speed: 12.0 }`, also `e.insert(Ship { .. })`) sets `export` fields of plain types
  (numbers, `bool`, `Vec3`, enums, structs); the others start at their defaults, and so do the `var` fields. A field that is
  not such an export (a `var`, a `string` or a list) is `E0270`: set it in `on start`. The literal travels as the payload of the attach
  command (the hidden struct `Ship$init`, the plain exports in order) and the host lays it over the defaults before the
  behaviour's first hook.
* `e.get<C>() -> C?` (also for marker components with no fields), `e.has<C>() -> bool`.
* `query<..>` works in a `system`, a hook, a coroutine and a plain function (L4i). `removed<C>()` and `despawn_all<C>()`
  stay `system` commands. A query is two host calls (fetch, then the write-back of a `mut` one), so it is fine in a coroutine
  that runs a few times a second: the director of Volley asks for a shooter with `query<Transform>(with: Enemy)` itself.
  A component the hook was given (`var t: Transform`) is a copy that is written back when the hook ends, so a query that
  writes the same component in the same hook is overwritten: write one or the other.

## Resources: read, change, write back

A resource is read as a copy and written as a value, which fits Gobo's value semantics; there is no `edit_res`.

```gobo
use ecs::{res, insert_res, @resource, @system}

@resource struct Game { score: int = 0, lives: int = 3, speed: float = 1.0 }

fn bumped(g: Game, by: int) -> Game { Game { score: g.score + by, ..g } }   // update syntax

@system fn s() {
    var g = res<mut Game>()
    g.lives -= 1
// any expression of a resource type
    insert_res(bumped(res<Game>(), 10))
    insert_res(Game { speed: 2.5, ..res<Game>() })
}
```

**`has_res<R>()` and `remove_res<R>()` (L4i).** A script resource is there from the start. `remove_res<R>()` takes it away
(at once, a command like `insert_res`); `has_res<R>() -> bool` asks; `insert_res(R { .. })` puts it back (also after a reload,
which keeps the removal when the layout is unchanged). Reading a removed resource with `res<R>()` traps (index out of range
of an empty row): ask `has_res` first. This is the optional-resource design: a resource is optional *only if a script removes it*.

`insert_res`, `send`, `e.insert(..)` and `e.trigger(..)` take **any expression** of the right kind of type; a value of
the wrong type says `` `insert_res` takes a value of a `resource` type, not `P` ``. (They compile to a method every type
of that role has; a program that defines its own function named `insert_res`, `send` or
`spawn` keeps it.) Script resources are flat: no `string` or list fields.

## Struct update syntax

`Foo { x: 1.0, ..base }` is `Foo` with `x` set and every other field copied from `base` (any expression of that
struct type). It works for every struct, component, resource and message.

## Messages between scripts and Rust

```rust
#[derive(Message, GoboData, Default, Clone)]
#[gobo(name = "Burst")]
struct Burst { x: f32, y: f32, hue: i32, size: f32 }
// app.register_gobo_message::<Burst>();     // appears in the .goboi as `@message struct Burst`
```

```gobo
send(Burst { x: p.x, y: p.y, hue: 2, size: 1.0 })       // Rust reads it with a MessageReader<Burst>
@on(message) fn message(var self, p: Poke) { .. }                            // a Rust MessageWriter<Poke> reaches this at the next script stage
```

Both directions use Bevy's own `Messages<M>`. What a script sends is written to `Messages<M>` and also delivered to the
scripts' own `on message` handlers in the same stage; what Rust writes reaches the scripts at the next script stage;
a script never gets its own message back.

## `export` defaults on reload

When a reload changes the default of an `export` (`export gap: float = 0.5` becomes `0.2`), every live instance whose
value **still equals the old default** takes the new one; a value somebody set (a scene, the editor, `add_behaviour`
with a blob) keeps it. The report lists them: `ReloadReport::exports_updated` is `(behaviour, export, instances)`, and
`reloaded: .. 1 export defaults changed (director::Director.min_gap: 1)` in the log.
