# Spawning, commands, resources and messages

> Guide page for Gobo L4e. All of this works in `bevy_gobo` (systems, hooks and coroutines).

## `spawn`, `despawn`, `insert`, `remove`

```gobo
let e = spawn(Bullet { vy: 14.0 }, Transform { translation: Vec3(x, y, 0.0) })   // script and Rust components
e.insert(Burst2 { size: 2.0 })                 // a component literal
insert(e, Marker {})                           // the function form, same thing
e.remove<Marker>()                             // remove(e, Marker) too
e.despawn()                                    // despawn(e) too
spawn(Pulse);                                  // a behaviour: attached with its default exports
```

* `spawn(a, b, ..)` takes literals of components (script `component`s, `Transform`, Rust components registered with
  `register_gobo_component`) and bare behaviour names. It returns the new `Entity`. `Transform` has defaults, so
  `Transform { translation: p }` is enough. The value of a `spawn(..)` that nobody needs ends with `;` in a block
  that must be `()` (an `if` or `for` body).
* **Timing.** The entity and its components exist **at once** (the handle is valid immediately, queries later in the
  same stage see it, a running query loop does not: it iterates the snapshot it started with). `despawn` is applied
  **after the script stage**, so the entity's own hooks and later systems of the same stage still see a consistent
  world, then `on destroy` runs. A **behaviour** (`spawn(Ship)`, `insert(e, Ship)`) attaches after the stage too (the
  runtime must be in the world), so its `on start` runs in the next stage; its `requires` are inserted with their
  defaults as always. There is no literal for a behaviour's exports yet: set them in the script or through a scene.
* `e.get<C>() -> C?` (also for marker components with no fields), `e.has<C>() -> bool`.
* A system is a script system here as before; `query<..>` still needs a `system` (queries in hooks and coroutines:
  `gobo-i2v.54`).

## Resources: read, change, write back

A resource is read as a copy and written as a value, which fits Gobo's value semantics; there is no `edit_res`.

```gobo
use ecs::{res, set_res, resource, system}

@resource struct Game { score: int = 0, lives: int = 3, speed: float = 1.0 }

fn bumped(g: Game, by: int) -> Game { Game { score: g.score + by, ..g } }   // update syntax

@system fn s() {
    var g = res<Game>()
    g.lives -= 1
    set_res(g)                                 // any expression of a resource type
    set_res(bumped(res<Game>(), 10))
    set_res(Game { speed: 2.5, ..res<Game>() })
}
```

`set_res`, `send`, `insert(e, ..)` and `trigger(e, ..)` take **any expression** of the right kind of type; a value of
the wrong type says `` `set_res` takes a value of a `resource` type, not `P` ``. (They compile to a method every type
of that role has; a program that defines its own function named `set_res`, `send`, `insert`, `trigger`, `remove` or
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
on message(p: Poke) { .. }                              // a Rust MessageWriter<Poke> reaches this at the next script stage
```

Both directions use Bevy's own `Messages<M>`. What a script sends is written to `Messages<M>` and also delivered to the
scripts' own `on message` handlers in the same stage; what Rust writes reaches the scripts at the next script stage;
a script never gets its own message back.

## `export` defaults on reload

When a reload changes the default of an `export` (`export gap: float = 0.5` becomes `0.2`), every live instance whose
value **still equals the old default** takes the new one; a value somebody set (a scene, the editor, `add_behaviour`
with a blob) keeps it. The report lists them: `ReloadReport::exports_updated` is `(behaviour, export, instances)`, and
`reloaded: .. 1 export defaults changed (director::Director.min_gap: 1)` in the log.
