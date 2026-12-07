# Behaviours, systems and hot reload

> Guide page for Gobo L2, L3, L4f and L4g. Everything below runs today in `bevy_gobo` (see `bevy/bevy_gobo/tests/`), except where a section says *not yet*.
>
> **Since L4f** the words below that say `behaviour`, `system`, `component` and `on update` mean the *attributes*
> `@behaviour`, `@system`, `@component` and `@on(update)` of the host module `ecs` (`use ecs::{@behaviour, @on, @system}`: an attribute is imported with its `@`):
> see [host-modules.md](host-modules.md). A behaviour is a `struct` (the state of one instance per entity; `export`
> fields show in Details, `var` fields are runtime state) and an `impl` whose `@on(kind)` methods are its hooks:
>
> ```gobo
> use ecs::{@behaviour, @on}
> use bevy::Transform
>
> @behaviour(requires: [Transform])
> struct Door {
>     export @range(0, 180) @unit("deg") open_angle: float = 90.0
>     var angle: float = 0.0
> }
>
> impl Door {
>     @on(update)
>     fn update(var self, dt: float, var t: Transform) {   // `dt`, `e: Entity` and the required components are injected
>         t.translation.y = self.angle
>     }
>     @on(despawn) fn cleanup(self) { }                    // `despawn` is the old `destroy`
>     @on(run) coro run(var self) { loop { wait(2.0) } }   // the main coroutine
>     fn helper(self) -> float { self.angle }              // no `@on`: an ordinary method
> }
> ```
>
> Hook kinds: `start update fixed_update late_update enable disable despawn event message change reload edit run`;
> `message` and `event` pick the message or event by the parameter's type. **The hook is named by `@on(kind)`, the
> method may be called anything** (`@on(update) fn tick(..)`; the same name twice is fine across kinds). **Inside a
> behaviour only `self.field` names a field** (L4g): a bare `angle`, a bare `chase(p)` or `self.entity.pos` is `E0266`
> with a fix; a required component arrives as a hook parameter (`var t: Transform`, `pad: Pad`; `self.transform`
> also works) and `e: Entity` can be injected too. A hook parameter that is a component the behaviour does not list in
> `requires: [..]` is an error. `gobo migrate` rewrites every older form.

## 1. Behaviour or system?

| Use | When |
|---|---|
| a **`behaviour`** | logic that belongs to one entity and has its own state, edited per instance in Details: a door, a pickup, a health bar |
| a **`system`** | the same rule for every entity that has some components: regeneration, wind, crowd steering |
| a **Rust system** | the hottest 5%: physics-like math over thousands of entities |

A behaviour is a component. `behaviour Door { .. }` becomes one Bevy component per behaviour type (a generational handle into a dense arena the VM runs in bulk), so `Query<&Door>`-style tooling, despawn, and scenes treat it like any other component. A system has no state of its own: it reads and writes components through a query.

## 2. A behaviour

```gobo
use math
use ecs::{@event, @behaviour, @on}
use ecs::Entity
use editor::{@group, @range, @unit}
use math::Quat
@event struct Interacted { by: Entity }

/// A hinged door.
@behaviour(requires: [Transform])
struct Door {
    export @group("Motion") @range(0, 180) @unit("deg") open_angle: float = 90.0
    export locked: bool = false          // saved in scenes, shown in Details
    var openness: float = 0.0            // runtime state: kept across hot reloads, never saved
    var target: float = 0.0
}

impl Door {
    @on(update) fn update(var self, dt: float) {
        self.openness = math::approach(self.openness, self.target, 2.0 * dt)
        self.transform.rotation = Quat { x: 0.0, y: self.openness * self.open_angle, z: 0.0, w: 1.0 }
    }

    @on(event) fn event(var self, e: Interacted) {
        if self.locked { return }
        self.target = if self.target == 0.0 { 1.0 } else { 0.0 }
    }
}
```

**Fields.** One rule for every declaration: `export` means shown in Details and saved in scenes (sparse: only values that differ from the default, overridable per instance); `var` means runtime state, not shown, not saved, kept across a hot reload. **A behaviour field needs one of them** (`E0267`; in a `@component`, `@resource`, `@message`, `@event` or `@data` struct every field is plain data and the modifier is optional: they are all exports). The modifier comes first, then the attributes: `export @range(0, 180) open_angle: float = 90.0`. Inside a hook a field is `self.name`. State is **plain data** (numbers, `bool`, `Vec3`, `Quat`, `Color`-like structs, `Entity`, `Asset<T>`, payload-free enums, options of those, `Timer`) **or a value the host keeps for the instance**: a `string`, a list, a `Map`, a `Set`, a `Curve` or a `Gradient` (`export patrol: [Vec3]`, `var log: [int]`). Those are read and written like any field (`patrol[0] = p`, `names.push(n)`), saved in scenes and shown in Details, but each access copies the value, so keep them small. A payload enum or a struct with such a field is `E0226`; so is any heap field in a `component`, `event` or `message` (see `language-l3.md` §6).

**One behaviour per type per entity.** Two `Door`s on one entity are not possible; two *different* behaviours are.

## 3. Hooks and their order

The hook is chosen by the attribute: `@on(update) fn anything(var self, dt: float)`. The parameters after `self` are
**injected** by the host in any order: `dt: float`, `e: Entity`, a component of `requires` (`var t: Transform` to write
it), or the event, message or component the hook is about.

| `@on(..)` | Runs | Parameters (besides `self`) |
|---|---|---|
| `enable` | once when the behaviour is added (before `start`), and again each time it is re-enabled | none |
| `start` | once, at the first script stage after it was added | none |
| `update` | every frame, all instances of a type in **one VM entry** | `dt: float` |
| `fixed_update` | every fixed step (`FixedUpdate`), with the fixed `dt` | `dt: float` |
| `late_update` | every frame in `PostUpdate`, after transform propagation | `dt: float` |
| `event` | when an entity-targeted event reaches this entity | `e: Event` |
| `message` | for each buffered message of that type, every running instance | `m: Message` |
| `change` | when a component changed since the hook last ran (Bevy change detection) | `c: Component, of: entity_field` |
| `disable` | when it is disabled | none |
| `reload` | after a hot reload, state already migrated | none |
| `despawn` | after the behaviour was removed or its entity despawned | none |
| `edit` | in the editor, after a Details change (a field index); recorded in the type table and compiled, **called by the Studio's Edit World, not by `bevy_gobo`** | `field: int` |
| `run` | the main coroutine (`@on(run) coro run(var self)`), started after `start` | none |

When commands apply (`spawn`, `e.despawn()`, `e.insert(..)`, `despawn_all<C>()`, `send`, `insert_res`):

| Command | Takes effect |
|---|---|
| `spawn(..)` | the entity exists **at once** (the handle is valid, `e.insert(..)` works), queries later in the stage see it |
| `e.insert(c)`, `e.remove<C>()`, `e.trigger(ev)`, `send(m)` | **after the stage** (step 6: delivered with the other events and messages) |
| `e.despawn()`, `despawn_all<C>()` | **after the stage**: until then the entity is still in the world (a restart shows the old entities for one frame unless the script skips them) |
| `insert_res(r)`, `var g = res<mut R>()` writes | at once for scripts (the copy in the VM), and visible to Rust after the stage |

**The script stage** is one exclusive system in `Update`. Its order is fixed, so a replay is exact:

1. pending **reloads**;
2. `on enable` and `on start` of what was added since the last stage (and enable/disable toggles);
3. **script systems** scheduled in `First`, `PreUpdate` and `Update`, in `@system(.., before: [..], after: [..])` order;
4. `on change` handlers;
5. `on update`, one batch per behaviour type, types in `before:` / `after:` order (`@behaviour(requires: [Transform], after: [Mover])`);
6. events and messages scripts and Rust sent, delivered at the end of the batches (handlers may send more; delivery repeats a few rounds);
7. despawns scripts asked for (`e.despawn()` is applied *after* the stage, so the entity's own hooks see a consistent world), then `@on(despawn)`.

Due coroutine tasks (§6) run between 5 and 6. `@on(fixed_update)` runs with the `FixedUpdate` systems; `@on(late_update)` with the `PostUpdate` ones.

**Hooks cannot wait.** A hook runs to completion; `wait` inside one is a compile error (a coroutine can wait, see §6).

**A trap disables only that behaviour.** A hook that traps (index out of bounds, out of fuel, a failed `assert`) leaves its instance **exactly as it was before the hook** (nothing half-written), marks it `Faulted`, and reports a *Problem* with the file, line and backtrace. The other instances of the type and every other behaviour keep running. A reload clears faults; `resume_behaviour(entity, "Door")` is the editor's *Resume*.

`@on(update) @editor fn update(var self, dt: float)` is accepted and recorded in the type table for the Studio's Edit World; `bevy_gobo` runs only play-mode hooks.

## 4. `requires`: components a behaviour needs

```gobo
use ecs::{@behaviour, @on}
use editor::@range
use math::Vec3

@behaviour(requires: [Transform, Input])
struct PlayerMove {
    @range(0, 20) export speed: float = 4.0
}

impl PlayerMove {
    @on(fixed_update) fn fixed_update(var self, dt: float, var t: Transform, input: Input) {
        t.translation = t.translation + Vec3::new(input.x * self.speed * dt, 0.0, input.y * self.speed * dt)
    }
}
```

* Each required component becomes a **non-optional typed field** that a hook receives as a parameter (`var t: Transform`; `self.transform` is the same value). `t.translation.x += 1.0` works; the component is copied in before the hook and written back after, **only if the script changed it** (so a hook that writes the value it read does not mark the component `Changed`).
* Adding the behaviour inserts the required components that are missing, with their defaults (Bevy *Required Components* semantics, implemented in the behaviour component's `on_add`: Bevy cannot register a requirement for a type known only at run time).
* There is **no `self.entity.pos` sugar** any more (L4g): write `t.translation`. A component the behaviour does not require is error `E0221` with the fix-it *add `Transform` to `requires`*. Not every entity has a `Transform`; the behaviour says whether it needs one.
* A dependency that is optional stays a call: `entity.get<C>()` returns `C?`.

## 5. Composition, never inheritance

Gobo has **no behaviour inheritance and will not get one.** Reuse comes from small pieces combined on an entity:

* **components** carry shared data (`Health`, `Regen`, `Faction`);
* **`requires`** says what a behaviour needs from its entity;
* **`data` assets** carry balance numbers, referenced with `Asset<T>`;
* **small behaviours** do one thing each (`Flicker`, `Bobbing`, `Pickup`), and an entity has several.

A boss is not a `Boss extends Enemy`: it is an entity with `Health`, `Regen`, `Flicker` and `BossBrain`. The Studio's Add Behaviour shows each behaviour's requirements and inserts them; the Details panel groups a behaviour with the components it requires.

## 6. `on update` + `Timer`, and `coro` as the next step

The default form of timed logic is `on update` with a `Timer` (Bevy's `Timer`: `Timer::once`, `Timer::repeating`, `tick`, `finished`, `just_finished`). It is cheap (a few words of state), serializable, and survives a hot reload with its timer running. Start here:

```gobo
use ecs::{send, @message, @behaviour, @on}
use time::Timer

@message struct ShotA { n: int }

@behaviour(requires: [Transform])
struct TurretTimer {
    export shots: int = 3
    var cooldown: Timer = Timer { duration: 0.5, repeating: true }
    var fired: int = 0
}

impl TurretTimer {
    @on(update) fn update(var self, dt: float) {
        self.cooldown.tick(dt)
        if self.cooldown.just_finished() and self.fired < self.shots {
            self.fired += 1
            send(ShotA { n: self.fired })
        }
    }
}
```

**The next step: `coro`.** When you would otherwise hand-write a phase enum (`Idle`, `Windup`, `Strike`, `Recover`) with a timer per phase, a coroutine says the same thing in order: cutscenes, boss patterns, tutorials, chained animation, dialogue. Here is the same turret:

```gobo
use ecs::{send, @message, @behaviour, @on}
use time::wait

@message struct ShotB { n: int }

@behaviour(requires: [Transform])
struct TurretCoro {
    export shots: int = 3
    var fired: int = 0
}

impl TurretCoro {
    @on(run) coro run(var self) {
        while self.fired < self.shots {
            wait(0.5)
            self.fired += 1
            send(ShotB { n: self.fired })
        }
    }
}
```

The two fire on **exactly the same frames** (32, 64 and 96 at 64 frames per second), and tell the same listeners in the same frame: a test runs both next to each other and compares them frame by frame (`bevy/bevy_gobo/tests/coro_examples.rs`, the scripts are in `tests/scripts/turret.gobo`).

**It is the same state machine.** A coroutine is not a thread and keeps nothing on the native stack. It is the thing you would write by hand: *where it is* (a resume point in the compiled function), *what it remembers* (its registers: `fired`'s copy, loop counters, lists) and *what it is waiting for* (a `wait(0.5)` is a timer that makes it due). The runtime keeps exactly that for each task, about 230 bytes for a small one, and resumes it after all the `on update` hooks of the frame. The `Timer` version keeps `elapsed` and `fired` in the behaviour; the `coro` version keeps the resume point and the timer in a task. Same cost class (a few hundred nanoseconds a frame at the very most, see `language-l3.md`), same semantics, different expression. The compiled form has explicit suspension points, so a release build can later turn a coroutine into a Rust state machine.

### What you can write in a coroutine

| | |
|---|---|
| `coro run()` | the behaviour's own coroutine: **starts after `on start`**, is owned by the behaviour (removing the behaviour or despawning the entity **cancels** it; disabling it **pauses** it and its timers; enabling continues) |
| `coro name(args)` | a coroutine you call from another one: `patrol()`, `chase(target)`. Inside a behaviour it is a method with `self` implied, and a bare call means `self.name(..)` |
| `coro fn name(args)` | the same, outside a behaviour. **A function that can wait is declared `coro`** (see below): there is no inference |
| `wait(secs)` | suspend for game time. Waits do not drift: a loop of `wait(0.5)` ticks at the cadence of a repeating 0.5 s `Timer` |
| `wait_frames(n)` | suspend for `n` frames |
| `next_frame()` | suspend for one frame and return that frame's `dt` (`let dt = next_frame()`; the old `yield_frame()` is `next_frame()`) |
| `wait_until { cond }` | check the block once per frame; it **reads the live behaviour** (a keyword block like `race` and `all`: no import, and a closure would see a stale `self`). The old `wait_until(\|\| cond)` is `E0261`, `gobo migrate` rewrites it |
| `race { a; b }` | each statement is a **branch**, a task of its own: the first to finish ends the others (cancelled at once, with whatever they hold) |
| `all { a; b }` | wait for every branch |
| `tween(var place, to, secs, ease)` | move any assignable `float` or `Vec3` place (`self.width`, `self.transform.translation`) to `to`, one step per frame, landing exactly on `to`. The place is written, so it is marked **`var`** like every argument a call changes (`tween(self.width, ..)` without it is `E0261`, migrated). `tween_from(var place, from, to, secs, ease)` starts from `from` |
| `Ease::InOutCubic` | the `Ease` enum (`use math::Ease`): `Linear`, `InQuad`, `OutQuad`, `InOutQuad`, `InCubic`, `OutCubic`, `InOutCubic`, `OutBack`, `OutBounce`, `Smooth` (one spelling, `Ease::InOutCubic`; the old `ease::in_out_cubic` is `gobo migrate`d; it is a plain enum, so it can be an `export`). `animate(secs, Ease::OutBack, |k| ..)` is `use time::animate` |
| `animate(secs, ease, \|k\| ..)` | call a closure with the eased progress every frame (the closure is plain code) |

A `race` or `all` branch inside a behaviour sees the **live instance**: another hook may change a field between two frames and the branch reads the new value. (A closure, by contrast, copies what it captures when it is created, which is why the condition of `wait_until` is a block, not a closure: it is written in place as `while not cond { next_frame() }`.) `race`, `all` and `wait_until` are keywords only at the start of a block: after a dot, `xs.all(|x| x > 0)` is the list method, and a local named `all` still works.

```gobo
behaviour Guard requires Transform {
    var player: Entity
    fn sees_player(self) -> bool { /* .. */ false }

    coro run() {
        loop {
            race {
                patrol()
                wait_until { sees_player() }
            }
            if sees_player() { chase() }
        }
    }
    // coro patrol(), coro chase() ..
}
```

### What cannot wait

Hooks and systems run to completion in one frame, so **`wait` inside `on update` (or `on start`, `on event`, a system, a closure, a `validate`) is a compile error**, with the chain of calls that gets there:

```
error[E0230]: `on update` cannot wait: `pause` can suspend
help: hooks run to completion in one frame: start a coroutine instead (`coro run()` runs after `on start` and may `wait`)
```

**Marking is mandatory (L4i).** A function that waits, calls a `coro`, or contains `race`, `all` or `wait_until` must be written `coro fn`, and so must every function that calls it; a plain `fn` that does is `E0232` (one error per function, with the quick fix *Declare `f` as `coro`*, and `gobo migrate` writes the marker). Why: the colour is visible where you read the code (a call that may suspend the whole task is not a call you want to discover by inference), and an inferred colour changes when someone edits a callee three files away. The cost is one word per coroutine. A hook, a system, a closure, a `validate` or a `@test` still cannot wait (`E0230`). Queries work in a coroutine, a hook and a plain function, not only in a system (`for t in query<Transform>(with: Enemy) { .. }`); a `mut` query cannot wait inside its loop (`E0269`: the rows are a snapshot that is written back after the loop). A trap in a coroutine faults that behaviour only (state as before the resume; a Problem named `coro`), like a trap in a hook.

### Order, ownership and the debugger

* **Order.** The stage runs the due tasks **after every `on update`**, in **creation order**, then delivers events and messages. A task a `race` or `all` makes ready runs at once, in the same pass.
* **Time.** Tasks use the frame's game `dt` (Bevy's `Time`, or the test's fixed `dt`).
* **Where is it?** `GoboRuntime::tasks()` lists every task with the entity, the behaviour, the stack of functions and the **source line of the resume point** ("`patrol` waiting at line 8, called from `run` at line 4") and what it waits for. The debugger (L4b) is built on it.

### Hot reload and `@reload`

A live task is a piece of compiled code in the middle of a call; nothing patches it. So a reload decides, per coroutine, with a policy you write on it:

| Policy | A reload does | Default for |
|---|---|---|
| `@reload(restart)` | cancels the task and starts the **new** function from the top; the behaviour's fields are kept, locals are lost | `coro run()` |
| `@reload(finish)` | the task runs to its end on the **old** code | every other coroutine |
| `@reload(abort)` | cancels the task | opt-in |

A `finish` task stays on the old code only while the behaviour keeps the same fields (a changed layout aborts it and the report says so). The reload report counts them: `tasks: ( kept: 0, restarted: 41, aborted: [], finished_on_old_code: 0 )`, and the toast says *"1 tasks restarted · 0 aborted · 0 finishing on old code"*. Only a behaviour's `run` is started by the runtime, so the policy that matters is the one on `run`: the coroutines it calls run inside its task.

### Reading other entities and resources

```gobo
use ecs::{res, insert_res, @component, @resource, @behaviour, @on}
use ecs::Entity

@component struct Health { current: float = 10.0 }
@resource struct Score { points: int = 5 }

@behaviour
struct Watcher {
    var target: Entity
    var seen: float = -1.0
}

impl Watcher {
    @on(update) fn update(var self, dt: float) {
        if self.target.has<Health>() { self.seen = 1.0 }
        if let Some(h) = self.target.get<Health>() { self.seen = h.current }
        let s = res<Score>()
        insert_res(Score { points: s.points + 1 })
    }
}
```

`e.get<C>()` is `C?`, `e.has<C>()` a `bool`, `res<R>()` the value of a script `resource` (they live in the runtime and survive a reload when the layout is unchanged). To change another entity's component bind it with `get<mut C>()` (written back) or use `e.insert(C { .. })`.

## 7. Systems and queries

```gobo
use math
use ecs::{query, @component, @system}
use ecs::Entity
@component struct Health { max: float = 100.0, current: float = 100.0 }
@component struct Regen { per_second: float = 2.0 }
@component struct Dead { }

@system(Update) fn regenerate(dt: float) {
    for (health, regen) in query<mut Health, Regen>(without: Dead) {
        health.current = math::min(health.max, health.current + regen.per_second * dt)
    }
}


@system(Update, after: [regenerate]) fn reap() {
    for (e, health) in query<Entity, Health>(without: Dead) {
        if health.current <= 0.0 { e.insert(Dead {}) }
    }
}
```

* A query item is a component (`mut` for write access: the loop name then writes back, no `var` is written), `Entity`, or `Option<Component>` (the cell is `C?`). One loop name per item. Changing an item that is not `mut` is `E0265`; an item the loop never uses only filters (lint `W0305`: write `_name` or use `with: C`).
* **Write access is `mut`, never a silent copy:** `var g = res<mut Game>()` and `if let Some(t) = e.get<mut Transform>() { t.translation.y = 0.0 }` write the copy back after each statement that changes it; `let g = res<Game>()` and `e.get<C>()` are read-only (`var g = res<Game>()` is `E0264`). Holding a `res<mut R>()` across a `wait` is `E0263` (the copy would be stale). `insert_res(value)` replaces a resource.
* **`despawn_all<C>()`** despawns every entity with `C` (a `@system` command).
* **Filters:** `with:`, `without:`, `changed:` (`Changed<C>`), `added:` (`Added<C>`), `any_of: (A, B)`. A tuple takes several types.
* **`removed<C>()`** is an iterator over the entities that lost `C` since the world's trackers were last cleared (once per frame in a normal app): `for e in removed<Marker>() { .. }`.
* **Change ticks, as Bevy has them:** `changed:` and `added:` mean *since this system last ran*; a system does not see its own writes from its previous run. A `mut` item is written back **only for the cells the script changed**, so an unchanged value never marks `Changed`. `a ?= b` assigns only if different (`if a != b { a = b }`).
* **Cost:** a query is two host calls, not two per entity: the host copies the rows into a list of flat structs, the loop runs over the list inside the VM, and the changed cells are written back once. Rust components cross by `#[derive(GoboData)]` (direct field loads) or by reflection (any `#[reflect(Component, Default)]` struct of numbers and math types, no derive).
* **Commands:** `spawn(C { .. }, ..)`, `e.insert(C { .. })`, `e.remove<C>()`, `e.trigger(Ev { .. })`, `e.despawn()`, `send(Msg { .. })`, `insert_res(r)` and `despawn_all<C>()` take effect at the points the table in §3 says. The entity commands are **methods of `Entity`** (the free functions `insert(e, c)`, `remove`, `trigger` are gone: `gobo migrate`). See [spawning](spawning.md): `spawn`, `e.insert`, `insert_res`, `send` and `e.trigger` take any expression of the right kind of type, not only literals.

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
