# Gobo L3: report (coroutines and tasks)

> Session **L3** of the roadmap ([language-proposal.md §15](language-proposal.md#15-roadmap), epic `gobo-i2v`, bead `gobo-i2v.4`), on top of L2 ([language-l2.md](language-l2.md)): the cost of component access (`.43`), coroutines with owned tasks, `race` and `all`, the `@reload` policies, `tween` and easing, the typed accessors a Studio script needs (`get`, `has`, `res`), five worked examples, B2 and the honest gate with Luau's native code generation and a bulk integration.
> What changed in the design is in *Deviations (L3)* at the end of the proposal; the guide page is [guide/behaviours.md §6](guide/behaviours.md). Everything below was measured or tested; where it was not, the text says so.

## 0. Verdicts

| # | Item | Result |
|---|---|---|
| 1 | `.43` the cost of component bytes | **Done as far as it goes, and the target is missed**: archetype-wise column access in `bevy_gobo`, and the real cause of the slow row query found and fixed in the compiler. **B1 24 ns (was 25), row query 25 to 28 ns (was 42 to 43), native 1 ns.** Under 10 ns is not reachable with copy-in/copy-out hooks (§2) |
| 2 | `.44` storage of reference-counted fields | **Done for behaviours** (§6): `string`, lists, maps, sets, `Curve`, `Gradient` as `export` and `var` of a behaviour, kept by the host per instance, in scenes, in the type table, kept across reloads. **Not for components, events and messages** (they are Bevy bytes) |
| 3 | `res<R>()`, `entity.get<C>()`, `has<C>()` | **Done** (`.45` in part): `e.get<C>() -> C?`, `e.has<C>()`, `res<R>()`, `set_res(R { .. })`. `get_mut`/`set`/`edit`/`spawn` are **not** done (use `insert`) |
| 4 | Coroutines | **Done**: `coro`, `coro run()` after `on start`, `wait`, `wait_frames`, `yield_frame`, `next_frame`, `wait_until`, `race`, `all`, ownership (remove cancels, disable pauses), the stage order, `E0230` for a `wait` in a hook, `@reload(restart \| finish \| abort)` and the report, the resume point of every task as a source line. **`spawn`, `defer` and `Task` handles are not in this session** (§7) |
| 5 | Std | **Done**: `tween`, `tween_from`, `animate`, `wait_until`, `Ease` with ten curves and the `ease::name` spelling. `tween` is **place-based**, not `(entity, .field, ..)` (§4.3) |
| 6 | Examples | **Done, five, each asserted headless**: Turret **both ways, identical frame by frame**, Guard (race, patrol, chase), Boss phases, MovingPlatform tween, wave Spawner |
| 7 | B2 and the gate | **B2 met** in the interpreter: 28 to 30 ns per resume in the VM, 90 ns with the world, 224 to 256 bytes per suspended task including its frames, 0.18 ms for 2,000 resumes in a frame. The gate has Luau native and bulk columns (`.51`) (§3) |
| 8 | Docs | this page, guide §6, *Deviations (L3)* |
| – | Tests | core **182** (L2: 167); `bevy_gobo` **36** (L2: 17), plus the fuzz corpus and tokens for the coroutine syntax |

## 1. What was built

### 1.1 The language

* **Syntax.** `coro` is a word of its own only in `coro fn name(..)` and `coro name(..)` (a behaviour method, with `self` implied); elsewhere it is a plain name. `race { a  b }` and `all { a  b }` are expressions of type `()` whose statements are the branches. Typed accessors: `e.get<C>()`, `e.has<C>()`, `res<R>()` (`get`, `has` and `res` are plain names unless followed by `<Type>()`). `@reload(restart|finish|abort)` on a coroutine.
* **`may_yield`** (`crates/gobo-core/src/coro.rs`). A function may yield when it is a `coro`, calls `wait`, `wait_frames`, `yield_frame`, `next_frame`, contains a `race` or `all`, or calls one that may: a fixed point over the call graph, **no `async` colouring**. Hooks, `system`s, `validate`, `@test` (unless `@test coro`) and closures must not: `E0230`, with the call that gets there (*"`on update` cannot wait: `pause` can suspend"*). The verifier enforces it again on the bytecode (`Suspend` and `Spawn` only in a function that may yield; a call to one only from one).
* **Branches are closures that become tasks.** `race { a  b }` checks each statement as a closure of no parameters (capture by value, `E0199` on assigning a captured local: use the behaviour's own state), spawns it as a child task and suspends on a join. Inside a behaviour each branch gets **its own `var self`** (not a captured copy), so it reads and writes the live instance.
* **Sugar** (`crates/gobo-core/src/sugar.rs`): `wait_until(|| cond)` with a closure literal becomes `while not (cond) { yield_frame() }` in place (a closure would see a stale `self`); `tween(place, to, secs, ease)` becomes the loop it stands for; `ease::in_out_cubic` is `Ease::InOutCubic`.
* **Behaviours.** A `coro` method is a method with an implicit `var self`; a bare call of a method inside the behaviour is `self.m(..)`. `coro run()` takes no parameters (`E0227`). The type table lists coroutines with their policy (`coros: ["run(restart)", "patrol(finish)"]`).
* **Typed accessors** are desugared by the ECS pass into row host functions (`ecs$q::get_C`, `has_C`, `res_R`), the same mechanism queries use: no new host-function kind.

### 1.2 The VM and the tasks (`crates/gobo-core/src/vm/task.rs`)

Two instructions: `Suspend a b c` (kind in `c`: time, frames, next frame, join race, join all; `b` the seconds or frames; `a` receives the frame's `dt` on resume) and `Spawn a` (moves a closure into the list the next join starts). Both dispatchers (match and threaded) save the machine in the `Vm` and return.

A **task is the machine state of a suspended call, kept as data**: the live prim and rc registers, the call frames as `(function, return pc, bases)`, the resume pc, and what it waits for. Nothing lives on the native stack. That is the state machine the language promises (§4.1).

* **Resume**: copy the registers back at the base of the stacks, rebuild the frames, set the pc, run until the next `Suspend` or the end, copy the live part out. Cost measured: **28 to 30 ns** in the VM.
* **The instance.** A coroutine that is a behaviour method has the instance as its `var self`. It is **not kept in the task**: before a resume the deepest frame with a `self` (`Function::self_stride`) is refreshed from the host's live instance (after `gather` of the required components), and when the task suspends or ends it is written back (`scatter`). Hooks and tasks therefore see each other's changes, and a trap leaves the instance as it was.
* **Order.** One pass per frame, **after all `on update` hooks**, in **creation order** (a slab with a creation-ordered index): tasks resume deterministically. A task that a join makes ready runs at once, in the same pass.
* **Time.** `wait(s)` is **drift free**: a wait right after a wait ends `s` after the previous one was due; a wait that does not follow one counts from the *start of the frame* (this frame's `dt` already counts). That is what makes `wait(0.5)` in a loop tick exactly like a repeating `Timer` of 0.5 s.
* **Ownership.** Every task has an owner (a `u64`: behaviour type, generation, slot). Children of `race` and `all` belong to their parent. `cancel_owner` releases everything the saved stacks hold (a test counts live objects); `pause_owner` freezes timers (the time left is kept). `bevy_gobo`: removal or despawn **cancels**, disable **pauses**, enable continues, a trap ends all the owner's tasks and faults that behaviour.
* **Debugger metadata**: `TaskInfo` / `GoboRuntime::tasks()` give, per task, the entity, the behaviour, the stack of functions with the **source line of each resume point**, and what it waits for.
* **Reload** (`reload_tasks`): per root task by the policy: `restart` cancels and starts the **new** function with the same owner; `abort` cancels; `finish` keeps the task on the **old VM** (kept alive as long as it has tasks) when the behaviour's layout is unchanged, otherwise aborts it. `ReloadReport` fills `tasks_restarted`, `tasks_aborted` and `tasks_finished_on_old_code` (`tasks_kept` is always 0: nothing patches a suspended frame).

### 1.3 Std and examples

`gobo::ease` is the prelude's `Ease` enum and `ease_apply`; `animate`, `wait_until` are prelude coroutines. The five scripts are in `bevy/bevy_gobo/tests/scripts/` and are asserted in `tests/coro_examples.rs`:

| Example | What the test asserts |
|---|---|
| **Turret, both ways** | `on update` + `Timer` and `coro` fire on **frames 32, 64, 96** and the recorder hears each shot in the frame it is fired: `fired` and the heard counts are equal **at every one of 140 frames**; also with `shots = 5` and a reload in the middle |
| Guard | patrols a **`route: [Vec3]` export** (a leg is a `race` branch; a scene can give a longer route), chases the moment the player is in sight (the patrol task is cancelled: its leg counter stops), closes in, gives up after `memory` seconds and patrols again; one root task however many branches came and went |
| Boss | phase 1 by `while hp > 60`, phase 2 an attack loop `race`d against `wait_until(hp <= 20)`, phase 3 an `all` finale of three attacks, then nothing runs |
| MovingPlatform | `tween` with an `Ease` export: monotonic, slow-fast-slow, 3.0 at half time, lands exactly on both ends, counts trips; another instance with a linear curve and one second |
| Spawner | a table of `data` walked with `wait`: enemies at frames 1, 32, 128, 144, 160, 240, exactly (waits chain, no drift) |

## 2. `.43`: the cost of component bytes

Method: `gobo-gate spin b1|query` runs one scenario for a sampling profiler (`sample`), and temporary timers split `gather` / VM / `scatter`. Apple M4 Pro, release, `CARGO_INCREMENTAL=0`, median of 300 frames after 30 warm-up frames, 10,000 entities.

| | L2 | after `.43` | native Rust |
|---|---:|---:|---:|
| **B1**: 10,000 behaviours moving a `Transform` (ns / entity) | 25 | **24** | 1 |
| per-entity host calls (2 raw calls each) | 17 | 16 | 1 |
| row query `query<mut Transform>` | 42 | **27 to 31** | 1 |
| row query `query<mut Hp, Regen>` (Query-heavy) | 43 | **25** | 1 |
| the VM alone (no world access) | 10 | 9 to 11 | |

**What the profile said**, which is not what the bead guessed:

* **The row query** was dominated by the **bytecode**, not by Bevy: 70% of the samples were `list_get_p`, `mul_i` and `add_imm`. `row.cell` read the **whole element** of the row list (`w` words), after a `loadi` and a `mul_i`, for *every* cell access. The compiler now reads only the words of the field (`Field(Index(list, i), off)`): the query is 40% faster, and any program that reads a field of a struct in a list gets it.
* **Bevy's dynamic access** (`get_by_id`: entity, archetype map, table map) is replaced by **table columns resolved once per table** (`columns.rs`): `gather`, `scatter`, query `fetch` and `commit` read and write the row directly (the write sets the row's changed tick, which is all `Mut` does), and an entity whose component is in a sparse set takes the old path. This moved B1 by one nanosecond: **the lookups were not the cost.**
* **B1's 24 ns**, by sampling and by experiments: the VM's copy-in and copy-out of the instance and the dispatch about **9**; two entity locates about **3.6**; the codec about **2.3**; the snapshot and the comparison that give exact `Changed` semantics about **2.5**; libc `memcpy`/`memcmp` calls on small slices about **5**. Cache blocking (gather, run, scatter 256 instances at a time) did not help (the per-block VM entry cost more than it saved).

So **under 10 ns per entity is not reachable with hooks that copy the instance in and out**, and the lever that remains is the one `.16` names: run the hook **in place** on the arena slot and on the component column (no gather, no scatter, no snapshot, no copy). That is a change in the hook ABI (an aliased frame), not in `bevy_gobo`. `.43` is closed with this finding; `.16` is raised to P1 with the numbers above.

## 3. Numbers

Machine: Apple M4 Pro (14 logical cores), macOS 15.7, `rustc 1.99.0`, Bevy 0.20.1, release profile of `bevy/` (thin LTO), `CARGO_INCREMENTAL=0`, `mlua 0.12` (Luau 0.748) with the **`luau-jit` feature** (so Luau's native code generation exists and is switched on and off explicitly per column), `rhai 1.27`. Run-to-run noise about 5%.

### 3.1 B2: coroutine-heavy scenes (60 fps; ms per frame)

| | median | p99 | tasks | resumes / frame | ns / resume | bytes / task |
|---|---:|---:|---:|---:|---:|---:|
| 2,000 tasks, all resumed every frame (`yield_frame`) | **0.180** | 0.231 | 2,000 | 2,000 | 90 | 224 |
| 5,000 tasks, `wait(0.3)` loops, out of phase | **0.041** | 0.043 | 5,000 | 278 | 147 | 232 |
| 1,000 actors: `race { all { race { .. } .. } .. }` (7 tasks each) | 0.107 | 0.198 | 6,850 | 460 | 232 | 256 |
| *the VM alone* (no world, no instance): 2,000 / 5,000 tasks yielding every frame | 0.057 / 0.146 | | | | **28 / 29** | |
| *Luau coroutines* (a host scheduler): 2,000 yielding every frame | 0.118 | 0.127 | 2,000 | 2,000 | 59 | 1,294 |
| *Luau coroutines*: 5,000, wait 0.3 s | 0.018 | 0.053 | 5,000 | 278 | 64 | 1,347 |

**B2's targets** (resume at most 150 ns; at most 256 bytes per suspended task plus its frames; a frame with 2,000 resumes at most 0.5 ms): **met**: 28 to 30 ns in the VM and 90 ns with the world around it (instance refresh, required components, arena lookup, the pass); **224 to 256 bytes per task including saved registers and frames** (the record itself is 168 bytes); **0.18 ms** for 2,000 resumes. The 5,000 waiting tasks cost 0.041 ms a frame: the pool scans every task each frame (about 4 ns each), so a timer wheel is not needed at this size. The nested scene costs more per resume (232 ns) because a join creates its child tasks (allocation); it stays at 0.107 ms a frame.

**Honest comparison with Luau's own coroutines**: Luau resumes a coroutine in **60 ns**, a little faster than Gobo's 90 ns with a world around it (the instance is refreshed from and written back to the arena on every resume; the 28 ns VM figure has no instance), and the per-frame cost for 2,000 resumes is 0.118 ms against 0.180 ms. A Luau coroutine takes **1.3 KB**, a Gobo task **0.22 KB**, six times less. Neither has `race` and `all`, owners, pause with timers, reload policies or a source line per task: those are what the task pool is for.

### 3.2 The gate, with Luau's native code and a bulk integration (`.51`)

Compute (one run, ms):

| | Gobo | Luau interpreter | **Luau native** | Rhai | Gobo / Luau native |
|---|---:|---:|---:|---:|---:|
| `fib(30)` | 19.6 | 42.8 | **19.4** | 788 | 1.01x |
| `binary-trees` (depth 12, 20 trees) | 9.8 | 8.4 | **6.2** | 220 | **1.59x** (Gobo slower) |
| 1M host calls | 5.3 | 22.5 | 21.8 | 87 | 0.24x |

10,000 entities, per frame (ns per entity; native Rust 1):

| | Gobo | Luau interpreter | Luau native | Rhai |
|---|---:|---:|---:|---:|
| move a `Transform`: one call per behaviour (two host calls) | **24** (B1; 16 with raw host calls) | 96 | 102 | 524 |
| move: **bulk rows** (one call over a `buffer`, the host gathers and scatters) | | 52 | 66 | |
| regenerate `Hp` from `Regen`: per entity (three host calls) | **25** (row query) | 136 | 150 | 700 |
| regenerate: **bulk rows** (a `buffer` of cur, max, rate) | | 113 | 136 | |

What it says, plainly:

* **Luau's native code generation matches Gobo on numeric code** (`fib`: 19.4 against 19.6 ms) and **beats it on allocation-heavy code** (`binary-trees`: 6.2 against 9.8 ms). The L2 verdict "3.7x faster than Luau" was against Luau's interpreter; against native Luau the compute advantage is gone, and it was never an advantage on `binary-trees`.
* **On gameplay-shaped work native code does not help Luau**: the cost is the host boundary (a call from Luau into Rust is about 20 ns), not the bytecode; 1M host calls take the same 22 ms.
* **A bulk integration helps Luau about 2x** (move: 52 against 96 ns; regenerate: 113 against 136), and it still pays the gather, the `buffer` copy in and out and the scatter: **Gobo stays 2 to 4.5x ahead** on these (24 and 25 ns), and the bulk Luau script cannot read a component it was not given.
* Hot reload at **B3's 5,000 lines**: **11.7 ms** (280 types, 1,000 live instances; target 50 ms), 2.6 ms at 1,080 lines; Luau's `load` of a 1,960-line chunk takes 8.3 ms and keeps no state.

The L2 decision stands, and the case for it is the same as in L2 §5: **the editor, not the speed**. The speed case is now narrower than L2 said: Gobo is ahead of Luau on the host boundary and on memory per task, level on numeric code, behind Luau native on allocation.

## 4. Design notes

### 4.1 Why the bytecode's resume point is the state machine

The brief and the L2 guide say a coroutine compiles to **the same state machine you would write by hand**: an enum of resume points plus timers. In this interpreter the machine is not rewritten into an enum; **the resume point is the saved pc of the function** (and of each caller frame), the fields are the saved registers, and the timer is the task's `Wait`. It is the same machine at a lower level, for two reasons: the compiler would have to rewrite every function containing a `wait` into a switch over states with its locals hoisted into a struct, which for the interpreter is more code, more bytecode and no faster; and the **suspension points are explicit and static** (`Suspend` in the bytecode, `Concurrent` in the typed HIR), which is the information a lowering to Rust needs: an AOT (`gobo-i2v.22`) turns each `coro` into a Rust `enum State { Start, At1 { .. }, At2 { .. } }` and a `resume(&mut self) -> Poll` from the HIR, exactly as `async` is lowered. The Turret test is the evidence that the two forms have the same behaviour.

### 4.2 `disable` pauses, `remove` cancels

The proposal (§3.8) says a behaviour's `run` is cancelled when the behaviour is disabled; bead `.24` says tasks are paused. They disagree. This session pauses: a disabled behaviour's tasks do not run and **their timers stop** (the time left is kept), and `enable` continues. Removal and despawn cancel. A designer who wants "restart on enable" writes `on enable` to do it.

### 4.3 `tween` is place-based

`tween(entity, .field, from:, to:, secs, ease)` needs named arguments and a field-path literal, neither of which the language has, and reflection over a field path would be untyped. The form implemented is `tween(place, to, secs, ease)` and `tween_from(place, from, to, secs, ease)`: `place` is any assignable `float` or `Vec3` place (`self.width`, `self.entity.pos`, `self.light.intensity`), checked by the compiler. It is a loop, so it is a coroutine and may only appear where waiting is allowed.

### 4.4 The accessors and the default of a required component

`e.get<C>()` works for any component the program knows (script `component`s, derive components, `Transform`) and reads a copy; `has` is a presence test; `res<R>()` reads a script `resource` held by the runtime. While testing the Boss, **a bug of L2 surfaced and was fixed**: a script component added by `requires` was inserted with **zeros**, not its declared defaults (the guide said defaults). `ScriptCodec` now carries the default words (refreshed on a reload).

## 5. Tests

`gobo-core/tests/coro.rs` (15): waits in creation order at the right frame, no drift over 200 frames, `race` and `all`, nesting and capture, locals of every kind across a suspension, **cancellation leaks nothing** (live-object counts, dispatchers agree), pause keeps the time, a trap ends the owner's tasks, the resume point as a line, `E0230` with the chain, `E0231`, `E0227`, the host cannot call a coroutine as a function, `next_frame` returns `dt`, the type table lists coroutines. `bevy_gobo/tests/coro.rs` (12): `run` after `on start`, the stage order, remove cancels and disable pauses, a `wait` in a hook does not compile, branches on the live instance, a trap faults only its behaviour, the debugger's lines, **the three reload policies and their report** (restart, finish, abort; shape change aborts a `finish`), `tween`, `get`/`has`/`res` through a reload, **`string` and list fields** (hooks, coroutines, scenes, Details edits, reload, removal). `coro_examples.rs` (6): the examples of §1.3. The deterministic fuzz of the core (`mutated_sources_never_panic`, 60,000 mutations) has a coroutine corpus file and tokens; `scripts/ci.sh` seeds libFuzzer with the syntax corpus and a dictionary.

## 6. `.44`: reference-counted fields of behaviours

A behaviour may now declare `string`, list, `Map`, `Set`, `Curve` and `Gradient` fields (and options of those), `export` or `var`:

```gobo
behaviour Guard requires Transform {
    export title: string = "guard"
    export route: [Vec3] = [Vec3(0.0, 0.0, 0.0), Vec3(10.0, 0.0, 0.0)]   // the proposal's patrol path
    var log: [int] = []
    on update(dt: float) {
        log.push(1)               // read, push, store back
        title = title + "!"       // one store
        route[0] = Vec3(1.0, 2.0, 3.0)
    }
}
```

**Where they are stored.** Not in the arena and not as rc slots in the hook ABI (a hook would take rc `var` parameters with write-back, which L0 deliberately lacks, and `call_batch`, the arena, the codecs and the reload migration would all change at once). The instance stays a flat run of words; the fields that need a heap object are **host-owned `Value`s, one list per instance, in an `RcStore` keyed by behaviour and entity** (`bevy/bevy_gobo/src/host.rs`). Scripts reach them through two host functions per field (`ecs$q::rc_get_B_f`, `rc_set_B_f`, value-mode, the same machinery as `get<C>()`):

* the ECS pass takes those fields out of the behaviour's struct (a hidden `B$rc` struct carries their types, defaults and attributes to the checker and the type table), and rewrites **a read** (`route`, `self.route`) to a host call that returns the value, **`route = x`** to one store, and **anything that changes part of it** (`route[i] = x`, `log.push(x)`, `title += "!"`, `names.remove(k)`) to *read into a temporary, change it, store it back*;
* it works the same in hooks, in coroutines and in `race` branches (it goes through `self.entity`, not through the instance copy a task holds);
* a read **copies the value** into the VM and a write copies it out: the cost is proportional to the size of the field per access, which is right for editor data (a name, a path of five points) and wrong for a hot list. A hook that touches no such field pays nothing, and the arena stays a flat array (B1 is unchanged);
* the type table lists the fields with the others (`title` and `route` are exports, `log` is not), `behaviour_ron` writes the exports that differ from their defaults (`title: "boss"`, `route: [(0.0, 0.0, 0.0)]`, entity references as `Ref("path")`), `add_behaviour(e, "Guard", Some(ron))` reads them, `set_behaviour_field` edits them, `behaviour_value` returns them;
* a **reload** keeps each value by name and type, gives a new field its default (`defaults_applied`), drops a removed one (`dropped`), and a field that changed type takes its default; removing the behaviour drops its values; a `finish` task whose behaviour's fields (including these) changed is aborted;
* `on destroy` runs after the instance is gone, so a read of such a field there returns the default.

**What stays `E0226`**: a payload enum, a struct with a heap field, and every field of a **component**, **event** or **message** (those are bytes in Bevy memory, or flat payloads). Components with heap fields need a different store (a side table per component type) and are filed as a follow-up.

## 7. Not done, and why

| Item | Why | Where |
|---|---|---|
| `spawn(task_fn)`, `Task` handles, `defer` | not in this session's brief; `race`/`all` cover structured concurrency; cancellation runs no cleanup (nothing to `defer` yet) | follow-up (L3.x) |
| rc fields in **components**, events and messages | they are Bevy memory or flat payloads; needs a side table per component type | follow-up |
| `entity.get_mut<C>()`, `set`, `edit`, `spawn` | `get`/`has`/`res` cover reading; `insert(e, C { .. })` writes | `.45` stays open |
| queries inside a hook or a coroutine | queries are only valid in a `system` (L2) | follow-up |
| capture by cell (`.37`): a branch assigning a captured local | branches share state through the behaviour's own fields | `.37` |
| `res<R>()` of a **Rust** resource: script resources only | Bevy resources need a codec path like components | follow-up |
| `tasks_kept` | a suspended frame is bytecode of the version it started on | by design |
| Rune and Roto columns of the gate | not asked for in this session | `.51` remainder |
| `@editor` hooks, `use asset`, `prism_gobo` | Studio / Prism side | `.46`, `.47` |
| in-place hooks (`.16`), the lever for the native gap | an ABI change | `.16` (P1) |

## 8. Honest limits

* A task's frames are the bytecode of the version it started on: `restart` loses locals, `finish` keeps the old code (and the old VM) alive until the task ends; a second reload within a `finish` task's life keeps it only if the layout is still unchanged.
* `finished_on_old_code` counts root tasks; their children finish with them.
* `next_frame()` and the waits use the frame's `dt`; the fixed-step stage runs no tasks (coroutines belong to the `Update` stage).
* `wait(s)` counts the current frame's `dt` as elapsed when it does not follow another wait; a wait of less than one frame resumes at the next frame.
* The task pass touches (gather and scatter) the required components of each resumed instance: a coroutine on a behaviour that `requires` components pays for them on every resume, as a hook does.
* Messages and events a task sends are delivered after the pass, like those of a hook, never re-entrantly.
* **A trap does not roll back a reference-counted field** that the failed hook or task already stored (the flat instance is rolled back, the host-owned values are written at once); and the value is copied on every access.
* Timer arithmetic is `f64`: the tests use 1/64 s (exact in binary) so that a wait of half a second is exactly 32 frames; with 1/60 s a boundary can fall one frame either side, in the `Timer` version as in the coroutine.

## 9. Beads

Closed: `gobo-i2v.4` (L3), `.20` (task segments and the B2 budget, measured), `.43` (with the finding of §2), `.44` (behaviours). Commented and kept open: `.16` (raised to P1), `.37`, `.45`, `.48`, `.51`; `.44` is closed (behaviours; components are a follow-up). Filed under `gobo-i2v` with the label `l3-followup`: see `bd list --label l3-followup`.

## 10. What L4a should do first

L4a is the language server and the formatter's editor side. What L3 leaves for it:

1. **The task view is the debugger's first screen**: `GoboRuntime::tasks()` already gives the stack with a line per frame; the server should publish *"waiting at line N"* inlay hints for the open file from it, and the type table already lists `coros` with their `@reload` policy (show the policy as a code lens).
2. **Diagnostics the server must show with their chains**: `E0230` (a wait in a hook) names the call chain; it should be a related-information list, not a string. `E0231`, `E0227` are new.
3. **Completion**: `get<`, `has<`, `res<` take a component or resource name; `ease::` takes an `Ease` variant; `@reload(` takes `restart`, `finish`, `abort`; a bare name inside a behaviour includes its methods and coroutines.
4. **The formatter** writes `get<C>()`, `has<C>()` and `res<R>()` as generics (done); check `race`/`all` blocks with branches on one line.
5. Then `spawn`/`defer` (`.53`) and rc fields in components if the Studio's scripts need them.
