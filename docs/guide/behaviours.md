# Behaviours, systems and hot reload

> Guide page for Gobo L2. Everything below runs today in `bevy_gobo` (see `bevy/bevy_gobo/tests/`), except where a section says *next step* or *not yet*.

## 1. Behaviour or system?

| Use | When |
|---|---|
| a **`behaviour`** | logic that belongs to one entity and has its own state, edited per instance in Details: a door, a pickup, a health bar |
| a **`system`** | the same rule for every entity that has some components: regeneration, wind, crowd steering |
| a **Rust system** | the hottest 5%: physics-like math over thousands of entities |

A behaviour is a component. `behaviour Door { .. }` becomes one Bevy component per behaviour type (a generational handle into a dense arena the VM runs in bulk), so `Query<&Door>`-style tooling, despawn, and scenes treat it like any other component. A system has no state of its own: it reads and writes components through a query.

## 2. A behaviour

```gobo
event Interacted { by: Entity }

/// A hinged door.
behaviour Door requires Transform {
    @group("Motion") @range(0, 180) @unit("deg") export open_angle: float = 90.0
    export locked: bool = false          // saved in scenes, shown in Details
    var openness: float = 0.0            // runtime state: kept across hot reloads, never saved
    var target: float = 0.0

    on update(dt: float) {
        openness = approach(openness, target, 2.0 * dt)
        self.entity.rotation = Quat { x: 0.0, y: openness * open_angle, z: 0.0, w: 1.0 }
    }

    on event(e: Interacted) {
        if locked { return }
        target = if target == 0.0 { 1.0 } else { 0.0 }
    }
}
```

**Fields.** `export` fields are serialized in scenes (sparse: only values that differ from the default), shown in Details and overridable per instance. `var` fields are runtime state: not shown, not saved, kept across a hot reload. `var` is the explicit spelling of runtime state; a field written with neither modifier behaves as `var`. Inside a hook a bare name is `self.name`; a local or a parameter of the same name wins. State is **plain data**: numbers, `bool`, `Vec3`, `Quat`, `Color`-like structs, `Entity`, `Asset<T>`, payload-free enums, options of those, and `Timer`. A `string`, a list or a `Curve` in a behaviour is a compile error (`E0226`) that says so; keep those in a `data` asset (L2 limit, see `language-l2.md`).

**One behaviour per type per entity.** Two `Door`s on one entity are not possible; two *different* behaviours are.

## 3. Hooks and their order

| Hook | Runs | Signature |
|---|---|---|
| `on enable` | once when the behaviour is added (before `start`), and again each time it is re-enabled | `()` |
| `on start` | once, at the first script stage after it was added | `()` |
| `on update` | every frame, all instances of a type in **one VM entry** | `(dt: float)` |
| `on fixed_update` | every fixed step (`FixedUpdate`), with the fixed `dt` | `(dt: float)` |
| `on late_update` | every frame in `PostUpdate`, after transform propagation | `(dt: float)` |
| `on event` | when an entity-targeted event reaches this entity | `(e: Event)` |
| `on message` | for each buffered message of that type, every running instance | `(m: Message)` |
| `on change` | when a component changed since the hook last ran (Bevy change detection) | `(c: Component, of: entity_field)` |
| `on disable` | when it is disabled | `()` |
| `on reload` | after a hot reload, state already migrated | `()` |
| `on destroy` | after the behaviour was removed or its entity despawned | `()` |
| `on edit` | in the editor, after a Details change (a field index); recorded in the type table and compiled, **called by the Studio's Edit World, not by `bevy_gobo`** | `(field: int)` |

**The script stage** is one exclusive system in `Update`. Its order is fixed, so a replay is exact:

1. pending **reloads**;
2. `on enable` and `on start` of what was added since the last stage (and enable/disable toggles);
3. **script systems** scheduled in `First`, `PreUpdate` and `Update`, in `@before` / `@after` order;
4. `on change` handlers;
5. `on update`, one batch per behaviour type, types in `@before` / `@after` order (`@after(Mover) behaviour Door ..`);
6. events and messages scripts and Rust sent, delivered at the end of the batches (handlers may send more; delivery repeats a few rounds);
7. despawns scripts asked for (`despawn(e)` is applied *after* the stage, so the entity's own hooks see a consistent world), then `on destroy`.

Due coroutine tasks (L3) run between 5 and 6 and are not part of L2. `on fixed_update` runs with the `FixedUpdate` systems; `on late_update` with the `PostUpdate` ones.

**Hooks cannot wait.** A hook runs to completion; there is no `wait` inside (a coroutine can, see §6).

**A trap disables only that behaviour.** A hook that traps (index out of bounds, out of fuel, a failed `assert`) leaves its instance **exactly as it was before the hook** (nothing half-written), marks it `Faulted`, and reports a *Problem* with the file, line and backtrace. The other instances of the type and every other behaviour keep running. A reload clears faults; `resume_behaviour(entity, "Door")` is the editor's *Resume*.

`@editor on update(dt: float)` is accepted and recorded in the type table for the Studio's Edit World; `bevy_gobo` runs only play-mode hooks.

## 4. `requires`: components a behaviour needs

```gobo
behaviour PlayerMove requires Transform, Input {
    @range(0, 20) export speed: float = 4.0
    on fixed_update(dt: float) {
        self.entity.pos = self.entity.pos + Vec3(input.x * speed * dt, 0.0, input.y * speed * dt)
    }
}
```

* Each required component becomes a **non-optional typed field**: `self.transform`, `self.input` (or `transform`, `input` bare). `self.transform.translation.x += 1.0` works; the component is copied in before the hook and written back after, **only if the script changed it** (so a hook that writes the value it read does not mark the component `Changed`).
* Adding the behaviour inserts the required components that are missing, with their defaults (Bevy *Required Components* semantics, implemented in the behaviour component's `on_add`: Bevy cannot register a requirement for a type known only at run time).
* **`self.entity.pos`** (also `.rotation`, `.scale`) is sugar for `self.transform.translation` and compiles only when `Transform` is required; otherwise it is error `E0221` with the fix-it *add `requires Transform`*. Not every entity has a `Transform`; the behaviour says whether it needs one.
* A dependency that is optional stays a call: `entity.get<C>()` returns `C?`.

## 5. Composition, never inheritance

Gobo has **no behaviour inheritance and will not get one.** Reuse comes from small pieces combined on an entity:

* **components** carry shared data (`Health`, `Regen`, `Faction`);
* **`requires`** says what a behaviour needs from its entity;
* **`data` assets** carry balance numbers, referenced with `Asset<T>`;
* **small behaviours** do one thing each (`Flicker`, `Bobbing`, `Pickup`), and an entity has several.

A boss is not a `Boss extends Enemy`: it is an entity with `Health`, `Regen`, `Flicker` and `BossBrain`. The Studio's Add Behaviour shows each behaviour's requirements and inserts them; the Details panel groups a behaviour with the components it requires.

## 6. `on update` + `Timer`, and `coro` as the next step

The default form of timed logic is `on update` with a `Timer` (Bevy's `Timer`: `Timer::once`, `Timer::repeating`, `tick`, `finished`, `just_finished`):

```gobo
message ShotFired { n: int }

behaviour Turret requires Transform {
    export shots: int = 3
    var cooldown: Timer = Timer { duration: 0.5, repeating: true }
    var fired: int = 0

    on update(dt: float) {
        cooldown.tick(dt)
        if cooldown.just_finished() and fired < shots {
            fired += 1
            send(ShotFired { n: fired })
        }
    }
}
```

This is cheap (a few words of state), serializable, and survives a hot reload with its timer running.

**Next step (L3, not in L2): `coro`.** When you would otherwise hand-write a phase enum (`Idle`, `Windup`, `Strike`, `Recover`) with a timer per phase, a coroutine says the same thing in order: cutscenes, boss patterns, tutorials, chained animation, dialogue.

```gobo
// L3
coro run() {
    loop { wait(2.0)  aim()  wait(0.4)  fire()  wait(1.0) }
}
```

A `coro` is compiled into the **same state machine** you would write by hand (an enum of resume points and timers): the same semantics and the same cost, different expression. `coro run()` is just a coroutine that starts itself when the behaviour starts and is cancelled when it is destroyed or disabled. Examples start with `on update` and introduce `coro` when the phases appear. The IR and the scheduler of L2 leave room for it: a hook is a function entered with the instance and its arguments in the frame, a task will be the same frame kept alive.

## 7. Systems and queries

```gobo
component Health { max: float = 100.0, current: float = 100.0 }
component Regen { per_second: float = 2.0 }
component Dead { }

@schedule(Update)
system regenerate(dt: float) {
    for (var health, regen) in query<mut Health, Regen>(without: Dead) {
        health.current = min(health.max, health.current + regen.per_second * dt)
    }
}

@schedule(Update) @after(regenerate)
system reap() {
    for (e, health) in query<Entity, Health>(without: Dead) {
        if health.current <= 0.0 { insert(e, Dead {}) }
    }
}
```

* A query item is a component (`mut` for write access, then `var` on the loop name), `Entity`, or `Option<Component>` (the cell is `C?`). One loop name per item.
* **Filters:** `with:`, `without:`, `changed:` (`Changed<C>`), `added:` (`Added<C>`), `any_of: (A, B)`. A tuple takes several types.
* **`removed<C>()`** is an iterator over the entities that lost `C` since the world's trackers were last cleared (once per frame in a normal app): `for e in removed<Marker>() { .. }`.
* **Change ticks, as Bevy has them:** `changed:` and `added:` mean *since this system last ran*; a system does not see its own writes from its previous run. A `mut` item is written back **only for the cells the script changed**, so an unchanged value never marks `Changed`. `a ?= b` assigns only if different (`if a != b { a = b }`).
* **Cost:** a query is two host calls, not two per entity: the host copies the rows into a list of flat structs, the loop runs over the list inside the VM, and the changed cells are written back once. Rust components cross by `#[derive(GoboData)]` (direct field loads) or by reflection (any `#[reflect(Component, Default)]` struct of numbers and math types, no derive).
* **Commands:** `insert(e, C { .. })`, `remove(e, C)`, `trigger(e, Ev { .. })` (or `e.trigger(Ev { .. })`), `send(Msg { .. })` and `despawn(e)` take effect at the points the stage order above says. `trigger` and `send` take a *literal* of an `event` or `message` type.

`system` parameters are `dt: float` or none. A trap in a system disables that system and reports a Problem.

## 8. Hot reload with state

Edit a `.gobo` file while the scene plays and call `world.gobo_load(src)` (or `GoboRuntime::queue_reload(src)`; the next stage applies it first). The new version is compiled and verified **atomically**: on any error nothing changes, the old version keeps running, the diagnostics are the answer.

| You change | What happens to a live instance |
|---|---|
| nothing in the fields | every `var` and `export` is kept, the new code runs on it |
| add a field | it takes its default (listed in the report) |
| remove a field | its value is dropped (listed) |
| `@was("old") export new: T` | the value moves to the new name (listed) |
| `int` to `float`, `T` to `T?` | converted (listed) |
| any other type change | the default applies, with a warning |
| a behaviour becomes a component or the reverse | **rejected** with an explanation: it changes the ECS layout |
| the layout of a script `component` while entities have it | **rejected**: a Bevy table layout cannot change under live entities; restart the play session |
| a hook that trapped | the reload clears the fault |

`on reload` runs for every live instance after the state is migrated. The **reload report** is typed (`ReloadReport`, `.to_ron()`):

```ron
( ms: 2.5, behaviours: 1, instances: 1, systems: 0,
  fields_migrated: [("Door", "hits", "int", "float")], defaults_applied: [("Door", "speed")],
  renamed: [("Door", "open_angle", "angle")], dropped: [("Door", "scratch")], removed_behaviours: [],
  reload_hooks: 1,
  tasks: ( kept: 0, restarted: 0, aborted: [], finished_on_old_code: 0 ),
  rejected: None, warnings: [] )
```

The Studio shows it as a toast (*"reloaded · 1 behaviours · 1 instances · 2 fields migrated · 1 defaults · 1 dropped · 2.5 ms"*, `ReloadReport`'s `Display`) and a list on click. Rust code needs a rebuild; Gobo's reload is for Gobo.

## 9. Scenes: the round trip of exports

```rust
world.add_behaviour(entity, "Door", Some(r#"(open_angle: 110.0, hinge: Ref("door.hinge"))"#))?;
let ron = world.behaviour_ron(entity, "Door");   // "(open_angle: 110.0, hinge: Ref(\"door.hinge\"))"
```

Only exports are stored, only those that differ from the script's defaults (change a default in the script and every instance that did not override it follows). `Entity` fields are `Ref("path")` in the scene and the entity itself at run time, resolved through `GoboRuntime::set_scene_ids` (inside a prefab instance, the Studio passes the instance's id map). `@range` clamps on load.
