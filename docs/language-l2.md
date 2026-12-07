# Gobo L2: report and the decision gate

> Session **L2** of the roadmap ([language-proposal.md §15](language-proposal.md#15-roadmap), epic `gobo-i2v`), on top of L1b ([language-l1b.md](language-l1b.md)): behaviours, the ECS vocabulary, `bevy_gobo`, hot reload with state, the scene round trip of exports, and **the decision gate**: is Gobo clearly better for the Studio than Luau or Rhai?
> What changed in the design is in *Deviations (L2)* at the end of the proposal; the guide page is [guide/behaviours.md](guide/behaviours.md). Everything below was measured or tested; where it was not, the text says so.

## 0. Verdicts

| # | Item | Result |
|---|---|---|
| 1 | `.35` `break`, `continue`, `loop`, `while let`, `let .. else`, destructuring `let` | **Done**, 6 tests (§1.1) |
| 2 | `gobo` facade crate, `#[derive(GoboData)]`, row-mode host functions | **Done** (§1.2) |
| 3 | `bevy_gobo`: `GoboPlugin`, `GoboRuntime`, the script stage in the proposal's order, behaviours as real Bevy components over a dense arena | **Done**, 17 headless tests (§1.3) |
| 4 | Behaviours (`.24`): 12 hooks, field rules, `requires` (`.23`), one per type, `@before`/`@after`, a trap disables only that behaviour, `Timer` | **Done**, except that `@editor` / `on edit` are compiled and recorded but **run by the Studio, not by `bevy_gobo`** (§1.4) |
| 5 | Systems and queries: `mut`, `Entity`, `Option<C>`, `with/without/changed/added/any_of`, `removed<C>()`, `?=`, Bevy change ticks, bulk rows | **Done**; the bulk lever is **smaller than the proposal expected** (§3) |
| 6 | Hot reload with state, `@was`, widening, typed report, `on reload`, rejection of layout-breaking changes | **Done** (§1.5) |
| 7 | Scene serialization of exports (sparse RON, defaults, `Entity` references) | **Done** (§1.6) |
| 8 | Examples: Door, Health/regenerate/reap, PlayerMove, Pickup, Flag/Wind, HealthBar `on change`, a `changed:` system, `added:`/`removed` | **Done**, each asserted headless (§4) |
| 9 | The `.goboi` generator from the Bevy type registry; B10 on prepared accessors, cold and scattered (`.18`) | **Done** (§3.4) |
| 10 | **The decision gate** (`.19`) | **Verdict: go on with Gobo, for the editor's sake, not for speed** (§5) |

## 1. What was built

### 1.1 The language (`.35`)

`loop`, `break`, `continue`, `while let P = e { .. }`, `let (a, b) = e`, `let Some(x) = e else { .. }`. `while let` and `let` patterns are desugared in the lowering to `loop`/`match` (so exhaustiveness, divergence of `else`, and types come from the checker that already exists); a `for` loop's increment is the `continue` target (`While(cond, body, step)` in the HIR), `loop` without a `break` has type `!`. New keywords `loop`, `break`, `continue`; a closure body is not part of the loop around it (`E0212`).

### 1.2 The ECS vocabulary, the facade, the derive

`behaviour`, `component`, `event`, `message`, `resource`, `system`, `on hook(..)`, `requires`, `query<..>(..)`, `removed<C>()`, `?=` are parsed as new CST nodes and **desugared before checking** (`gobo_core::ecs`) into what the checker already has, plus an `EcsInfo` table the host reads by name:

* a behaviour is `struct Door { entity: Entity, transform: Transform, <fields> }` and an `impl Door` whose hooks are `on_update(var self, dt)`; bare field names are rewritten to `self.f` with scope rules (a local or parameter of the same name wins); `self.entity.pos` becomes `self.transform.translation` (needs `requires Transform`, else `E0221` with the fix-it);
* a query becomes one host call that fills a list of flat rows, a `for` over the list in the VM with the loop names standing for the cells, and one host call that writes the changed cells back; `insert`, `remove`, `trigger` and `send` on typed literals become one host declaration per type (`cmd_*`);
* the type table lists behaviours, components, events and messages with their role, `requires` and hooks (`Behaviour(...)` in the RON, `"kind":"behaviour"` in the JSON), and writes **only the exports, only the non-defaults** (`write_instance`);
* `Timer` (Bevy's semantics: `once`, `repeating`, `tick`, `finished`, `just_finished`, `fraction`) is Gobo source in the std prelude.

The VM learned two things: **row-mode host functions** (`HostEntry::RowsOut/RowsIn`: the VM allocates the list, the host pushes words; the host reads a list without decoding it into values) and `call_batch_isolated` (a trap in one instance reports its index, leaves the instance as it was, and does not stop the others). `Program` carries the `EcsInfo` and `encode_flat` / `decode_flat` (the value codec the scene round trip uses).

The **`gobo` facade crate** re-exports `gobo-core` and `gobo-host`; the host macros now emit `::gobo::` paths, so an embedder depends on one crate. **`#[derive(GoboData)]`** (`f32`/`f64`/ints/`bool`, `#[gobo(vec3 | quat | entity | nested | skip)]`, `#[gobo(component, name = "..")]`) gives a Rust struct `to_words` / `apply_words` (a few ns, no reflection) and its `.goboi` declaration.

### 1.3 `bevy_gobo` (its own workspace, `bevy/`)

* `GoboPlugin` adds the `GoboRuntime` resource and three exclusive systems: **the script stage** (`Update`: reloads → `on enable`/`on start` → script systems → `on change` → `on update` in bulk, one VM entry per type → events and messages; then the stage's despawns and `on destroy`), `fixed_update` + `FixedUpdate` systems, `late_update` + `PostUpdate` systems (after transform propagation). `ScriptSet::{Update, FixedUpdate, PostUpdate}` orders Rust systems around them.
* **A behaviour type is one dynamic Bevy component** (a descriptor with an 8-byte `Handle { slot, gen }`; its `on_add` and `on_remove` hooks keep the arena in step). The arena is dense, swap-removes on removal and repairs handles through a slot map (handles are generational, no `Behaviour` component is touched when another instance moves). Script `component`s are dynamic components whose bytes are the slots; Rust components cross by the derive, by reflection (`register_gobo_reflected::<T>()`, any `#[reflect(Component, Default)]` struct of numbers and math types) or by hand (`Transform`).
* `requires` inserts the missing required components with their defaults when the behaviour is added, and copies them into the instance before each hook and back **only if changed** (a hook that rewrites the same value does not mark `Changed`; test).
* A trap marks only that instance `Faulted`, leaves its state as before the hook, and reports a `Problem` once; `resume_behaviour` and a reload clear it.
* `GoboWorld` is the world API: `gobo_load`, `add_behaviour(e, name, scene_ron)`, `remove_behaviour`, `behaviour_value`, `behaviour_ron`, `set_behaviour_field`, `set_behaviour_enabled`, `resume_behaviour`, `insert_script_component`, `script_component_value`, `gobo_problems`.
* `goboi_from_registry(world)` writes the `.goboi` of every reflected component the type registry holds and says why it left the others out (`label: String` is not a plain field).

### 1.4 The behaviour spec (`.24`, `.23`)

| Rule | In L2 |
|---|---|
| hooks | `start`, `update`, `fixed_update`, `late_update`, `enable`, `disable`, `destroy`, `event`, `message`, `change`, `reload`, `edit`; signatures checked (`E0225`), duplicates refused |
| lifecycle | add → `enable` → `start` → running; `disable` / `enable` toggles; removal or despawn → `destroy` (after the stage's despawns; the hook sees the state the instance had) |
| fields | `export` (scene, Details), `var` (runtime, kept across reloads), plain data only (`E0226` otherwise) |
| `requires` | typed non-optional fields (`self.transform`), Required Components semantics in `on_add`, sugar `self.entity.pos` only with `Transform` |
| one per type per entity | by construction (`by_entity` per arena) |
| ordering | `@before` / `@after` between behaviour types and between systems, stable topological sort, a cycle falls back to source order |
| traps | disable that behaviour only, `Problem`, nothing half-written |
| composition | no inheritance, written as a principle in the proposal (§6.7) and the guide |
| `on update` + `Timer` as the default, `coro` as the next step | the guide's §6 (no `coro` in L2: L3) |

### 1.5 Hot reload with state

`world.gobo_load(src)` compiles and verifies atomically (a failure changes nothing: the old version keeps running), then migrates every instance: values kept by name or `@was`, `int` widened to `float`, `T` wrapped to `T?`, new fields defaulted, removed fields dropped, other type changes defaulted with a warning; `on reload` runs after the migration; faults are cleared. **Rejected with an explanation** (nothing changes): a behaviour that becomes a component or the reverse, and a script component whose layout changes while entities have it. The report (`ReloadReport`, `Display` for the toast, `.to_ron()` for the list):

```ron
( ms: 2.5, behaviours: 1, instances: 1, systems: 0,
  fields_migrated: [("Door", "hits", "int", "float")], defaults_applied: [("Door", "speed")],
  renamed: [("Door", "open_angle", "angle")], dropped: [("Door", "scratch")], removed_behaviours: [],
  reload_hooks: 1,
  tasks: ( kept: 0, restarted: 0, aborted: [], finished_on_old_code: 0 ),
  rejected: None, warnings: [] )
```

### 1.6 Scenes

`add_behaviour(e, "Door", Some("(open_angle: 110.0, hinge: Ref(\"door.hinge\"))"))` reads the sparse blob (`@range` clamps, defaults fill in, `Entity` references resolve through the scene's id map); `behaviour_ron(e, "Door")` writes it back sparse, entities as `Ref("path")`, `var`s never. Tests round-trip it, and a rename through `@was` makes the written form follow the new name.

## 2. Method and machine

Apple M4 Pro (14 logical cores), macOS 15.7, `rustc 1.99.0`, Bevy 0.20.1 (the version of Prism), release profile of `bevy/` (thin LTO, `opt-level = 3`), `CARGO_INCREMENTAL=0`, median of 200 to 300 frames after 30 warm-up frames, `mlua 0.12` with the `luau` feature (vendored, **no native code generation**), `rhai 1.27`. The harness is `bevy/gate` (`cargo run --release -p gobo-gate`); the three languages run in the **same Bevy world** with the same effect per entity. Run-to-run noise is about 5%. Core tests: **167** pass in release (L1b: 149; the new ones are `loops` 6, `ecs` 10, `derive` 2); `bevy_gobo`: **17** pass.

## 3. Numbers

### 3.1 B1 and the bulk query against a native Rust system (10,000 entities, per frame)

| | median (ms) | p99 (ms) | ns / entity |
|---|---:|---:|---:|
| native Rust system (`Query<&mut Transform>`) | 0.007 | 0.007 | 1 |
| Gobo behaviours, no world access (the VM alone) | 0.092 | 0.107 | 9 |
| **B1: Gobo behaviours moving a `Transform`** (`requires Transform`, gather/scatter) | **0.257** | 0.268 | **26** |
| Gobo behaviours with per-entity host calls (two raw calls each: the L0 spike's design) | 0.165 | 0.182 | 16 |
| Gobo system, bulk query `query<mut Transform>` | 0.416 | 0.424 | 42 |
| Query-heavy: native `Query<(&mut Hp, &Regen)>` | 0.007 | 0.007 | 1 |
| Query-heavy: **Gobo system, bulk query** (two host calls per query) | 0.439 | 0.450 | 44 |

**B1 is met** (target 1.0 ms and 100 ns per behaviour; measured 0.257 ms and 26 ns, four times under). **The gap to native is 35 to 60x**, as for any interpreter. And the result that the proposal did not expect: **the bulk design is not the main lever at this size.** A Gobo behaviour that calls the host **twice per entity with raw typed functions costs 16 ns, less than the bulk version (26 ns)**, because a raw host call is 0.5 to 5 ns (L1b) and the world lookup dominates either way, while gather, compare and scatter cost more than they save. Bulk iteration does what it was meant to do (**two host calls per query instead of two per entity**, and the same code over Rust and script components), and it pays against slow host calls (reflection: §3.4; value-mode calls; any binding that crosses a dynamic-language boundary: §3.3). The lever for the native gap is **the cost of reading and writing component bytes**, which is Bevy's dynamic access path today (`get_by_id` per item), not the bytecode: filed as a follow-up (§7).

### 3.2 Compute and host calls (one run, ms)

| | Gobo | Luau | Rhai | Gobo / Luau | Gobo / Rhai |
|---|---:|---:|---:|---:|---:|
| `fib(30)` | 18.2 | 43.1 | 783.1 | 0.42x | 0.02x |
| `binary-trees` (depth 12, 20 trees) | 9.6 | 8.9 | 219.6 | 1.08x | 0.04x |
| 1M host calls | 5.0 | 24.0 | 87.0 | 0.21x | 0.06x |

Luau here is the interpreter, **not** its native code generation (mlua's build does not enable it; with it, Luau's numeric code would be faster and the comparison different). `binary-trees` is a draw with Luau and a long way ahead of Rhai.

### 3.3 The same behaviour in each language (10,000 entities, per frame)

| | median (ms) | p99 (ms) | ns / entity |
|---|---:|---:|---:|
| **Gobo** behaviours moving a Transform (B1) | 0.257 | 0.268 | 26 |
| **Luau**, one call per behaviour, two host calls each | 0.948 | 0.970 | 95 |
| **Rhai**, one call per behaviour, two host calls each | 5.210 | 5.266 | 521 |
| **Gobo** system, bulk query (`Hp`, `Regen`) | 0.439 | 0.450 | 44 |
| **Luau**, per entity (three host calls each) | 1.343 | 1.381 | 134 |
| **Rhai**, per entity (four host calls each) | 7.148 | 7.322 | 715 |

Gobo is 3.7x faster than Luau and 20x faster than Rhai on B1, 3.1x and 16x on the query-heavy system. **Caveat on the Luau column:** it is the straightforward integration (one call per behaviour, `get`/`set` host functions), which is what a Bevy scripting crate does. A Luau integration that returns a table of rows or exposes a `buffer` would cut its host calls too, and would close part of the gap; I did not build it.

### 3.4 The reflection bridge (`.18`): 10,000 entities, three fields each

| | median (ms) | ns / entity |
|---|---:|---:|
| derive codec, one archetype, sequential | 0.417 | 42 |
| reflection codec, one archetype, sequential | 0.653 | 65 |
| derive codec, 16 archetypes, shuffled spawn order | 0.444 | 44 |
| reflection codec, 16 archetypes, shuffled spawn order | 0.652 | 65 |

Reflection costs about 1.5x the derive path on a three-field component and scatter does not hurt either (the entity query is archetype-cached). Both are far under B10's 300 ns per reflective field; `.goboi` generation uses the same supported-field rule as the codec, so the interface never promises what the codec cannot carry.

### 3.5 Hot reload (B3)

| | time (ms) | what is kept |
|---|---:|---|
| **Gobo**: compile, verify and migrate 1,080 lines, 60 behaviour types, 1,000 live instances | **2.5** | every `var` and `export`; new fields get defaults; typed report |
| Luau: `load` and run the chunk (420 lines, no instance state) | 0.5 | nothing: the host must save and restore state itself |
| Rhai: `compile` (420 lines, no instance state) | 0.5 | nothing: the host must save and restore state itself |

B3's target is 50 ms for 5,000 lines and 1,000 instances; 1,080 lines took 2.5 ms (linear extrapolation, **not measured**: about 12 ms). Luau and Rhai are faster because they do less: they compile, and the state is the host's problem.

## 4. Tests (all headless, in a Bevy app)

`bevy/bevy_gobo/tests/behaviours.rs` (Door: an event opens it, a locked one stays shut, the editor reads the state of an instance), `ecs.rs` (Health, regenerate and reap with `without: Dead` and `insert(e, Dead {})`; a `changed:` filter that sees an added component once, nothing while idle, and not the system's own writes; `added:` and `removed<..>()` counted once; HealthBar's `on change` with a scene reference and a sparse scene round trip; Pickup sending a message to a ScoreBoard and despawning with `on destroy`; a trap that disables one behaviour and is reported once; lifecycle order `enable`, `start`, `disable`, `enable`, `destroy`; `requires` inserting `Transform` and not marking it `Changed` when nothing moved; a derive component and a reflected component in the same system; the `.goboi` generator and why it skips a `String` field), `reload.rs` (state kept, `@was` rename, widening, drop, default, `on reload`, the report and its RON; a broken script changes nothing; both rejections; a reload clears a fault; a queued reload applied first in the next stage; PlayerMove in `FixedUpdate`; Flag following Wind through `on change` and `late_update`). In `gobo-core`: `loops.rs`, `ecs.rs` (desugaring, diagnostics `E0220` to `E0226`, bare-field scoping, the table, `Timer`), and `gobo-host/tests/derive.rs`.

## 5. The decision gate

**Question** (proposal §16, question 17): *is Gobo clearly better for the Studio than `mlua` plus attribute comments, or should we adopt the fallback?*

| Dimension | Gobo | Luau (`mlua`) | Rhai |
|---|---|---|---|
| 10,000 behaviours moving a transform (B1) | **0.26 ms** (26 ns each) | 0.95 ms | 5.2 ms |
| a query-heavy system | **0.44 ms** | 1.34 ms | 7.1 ms |
| `fib(30)` / `binary-trees` | **18 ms** / 9.6 ms | 43 ms / **8.9 ms** | 783 ms / 220 ms |
| 1M host calls | **5 ms** | 24 ms | 87 ms |
| hot reload (compile) | 2.5 ms **with** 1,000 instances' state | 0.5 ms, no state | 0.5 ms, no state |
| **a type error in a script** | **refused at load**, line and column, a help text, the old version keeps running | loads; fails when that line runs | compiles; fails when that line runs |
| **Details panel without running code** | **the type table**: fields, defaults, ranges, units, groups, conditions, which are exports | nothing declared to read | nothing declared to read |
| **hot reload keeping state, with a report** | **yes**: migrates by name, `@was`, widening; typed report | the host writes it | the host writes it |
| load-time guarantees on host types | `.goboi` generated from the registry; unknown component or field is a compile error | none | none |
| a debugger, an LSP, a formatter | formatter and test runner **exist**; LSP and debugger are **L4** | Luau has `luau-lsp` and a mature analyzer (not tested here) | basic |
| maturity and risk | **a language we own**: months of work behind it, more ahead (L3 to L4) | mature, embedded in a major product | mature |

**Verdict: continue with Gobo (do L3), because the Studio's editor needs what only a language we own provides. Gobo is not clearly better on speed, and the case should not be made on speed.**

* *Where it is clearly better.* **Errors at load, introspection without running code, and state-preserving hot reload with a typed report**: the three things the Studio is built around (R1 to R4). None of them can be had from Luau or Rhai without building most of Gobo: the type table would be attribute comments parsed by hand, the migration a per-script state-saving protocol, the load-time errors Luau's separate analyzer (which `mlua` does not expose; I did not try it). The `.goboi` generated from Bevy's own type registry gives typed Rust components with no Rust change, which no Bevy scripting crate offers.
* *Where it is better, moderately.* **Speed**: 3.7x Luau and 20x Rhai on B1, 3x and 16x on a query system, 4x under the B1 budget, a draw on `binary-trees`. A well-engineered Luau integration (bulk rows, buffers) would narrow it, and Luau's native code generation would reverse it on numeric code. Nothing here is a reason to adopt Gobo by itself.
* *Where the picture is not good.* **The native gap is 35 to 60x**, bulk iteration did **not** remove it (§3.1: 16 ns with raw per-entity calls, 26 ns with gather and scatter, 42 ns through a row query), and the proposal's guidance (the hottest 5% in Rust, a system for the many) is not softened by these numbers. L2 also leaves real limits: behaviour and component fields are plain data (no `string`, no list), a script cannot read a `resource` yet, editor hooks are not run, `use asset` and `prism_gobo` are untouched, and **coroutines (the reason `behaviour` exists as a keyword for AI and cutscenes) are L3**: until B2 is measured, half of the language's claim is untested.
* *Tripwires for the next gate* (stop and reconsider the fallback if): L3's B2 misses its target in the interpreter; the L4a language server cannot reach the editor features of `luau-lsp` on the Studio's own scripts within one session; the plain-data limit turns out to block the Studio's real scripts and the fix (reference-counted fields in the arena) costs more than a session.

This is a judgment about the Studio, not a benchmark result: if the Studio did not generate Details from the code and keep state across edits, Gobo would not be worth building (Ferrule's own honest question), and Luau would be the better engineering choice.

## 6. Not done, and why

| Item | Why | Where |
|---|---|---|
| `string`, lists, `Curve`, payload enums in behaviours and components | the arena is a run of slots copied in and out; `var` parameters of heap type have no write-back; the take/put hole of L1b cannot occur because instances are flat and a trapped hook is not written back | follow-up bead (rc storage in the arena) |
| `res<R>()` (resources from scripts), `entity.get<C>()`, `set`, `edit`, optional dependencies | the query path covers the examples; `resource` is declared and typed but not reachable from a script | follow-up |
| `@editor on update`, `on edit`, behaviour `validate` **run** | compiled, checked and in the type table; calling them needs the Studio's Edit World and editor VM | Studio side, follow-up |
| `use asset`, `entity.instance<M>()`, `prism_gobo`, the `.gobo` asset loader and file watcher | Prism is not touched; the loader is `queue_reload` today | L2.x with Prism |
| `@migrate`, the schema hash in scene headers, migrating scene files | the engine reports what it did and the Studio owns the files | follow-up |
| `ScriptSet::First` and `PreUpdate` slots | systems scheduled there run at the start of the `Update` stage; three stages are enough for the examples | follow-up |
| `trigger` / `send` / `insert` with a **non-literal** argument | the command is typed by the struct literal; a variable needs generic events (`.36`) | `.36` |
| Required Components in Bevy's strict sense | Bevy registers requirements for static types only; `on_add` gives the same semantics (inserted if absent, default value) and no *removal refusal* | noted in Deviations |
| per-behaviour fuel weights (`.17`), in-place hooks versus copy-in/out (`.16`) | not needed to meet B1; instances are small | stay open |
| Rune and Roto columns, Luau native code generation, a Luau bulk integration | the gate asked for Luau and Rhai; these would sharpen the speed story | follow-up |
| niche `Result` (`.39`), generic user types (`.36`) | no hook in L2 returns `Result`; no event needs `Event<T>` | stay open |
| 5,000-line B3 | measured at 1,080 lines | follow-up |

## 7. Honest limits

* Script events are delivered **after the hook batch**, not re-entrantly (a hook cannot call another hook), and in a fixed order; `despawn(e)` takes effect after the stage.
* `removed<C>()` sees the removals since the world last cleared its trackers (once per frame); it is not a per-system cursor.
* A query's `Option<C>` cell cannot insert the component by being set to `Some`; use `insert`.
* A reload that adds a *behaviour type* to entities that already carry the component of an earlier version is not tested.
* The change-hook `last_run` starts at tick 0, so the first stage after a behaviour appears counts the watched component as changed (Bevy's `Added` implies `Changed`).
* Hooks run under `fuel = 2,000,000` per instance call; the per-hook budget and the profiler's per-behaviour blame (`.17`) are the weights of L1.
* Gather and scatter touch every running instance of a type that `requires` something, even if its hook does nothing for it; a hook that never reads the component still pays.

## 8. What L3 should do first

1. **Cut the cost of reading and writing component bytes** (`.43`): archetype-wise column copies for gather/scatter and query fetch/commit instead of `get_by_id` per item, then re-run §3.1; the target is under 10 ns per entity, which is the only way to move the native gap.
2. **Coroutines**, with the shape L2 left for them: a hook is a function entered with the instance and its arguments in the frame, a task is that frame kept alive; owners are behaviours (the arena already tells when one is removed, disabled or reloaded), the stage has the slot between `on update` and the events; `@reload(restart | finish | abort)` and the `tasks` fields of the report that are zero today.
3. **Decide the storage of reference-counted fields** (strings, lists) in behaviours and components before the first coroutine example needs a `string` state.
4. `res<R>()` and `entity.get<C>()` (optional dependencies), so a script can read what is not on its entity.
5. The Luau native-code and bulk-integration columns of the gate, once, before L3's B2.

## 9. Beads

Closed: `gobo-i2v.35` (L2 first), `.15`, `.18`, `.19`, `.23`, `.24`, `.41` and `gobo-i2v.3` (L2, with the follow-ups below). Kept open with a comment: `.16`, `.17`, `.28`, `.36`, `.39`. Filed under `gobo-i2v` with the label `l2-followup`: see `bd list --label l2-followup`.
