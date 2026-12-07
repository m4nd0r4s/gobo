# Gobo L4b: `use asset`, the debugger, the REPL and the test runner (report)

L4b closes the "minimum Gobo for Prism Studio". It adds **`use asset "path" as name`** (asset schemas as types),
**`gobo-dap`** (a debugger over the Debug Adapter Protocol with every coroutine task a thread), a **REPL
against a running `bevy_gobo` app**, and a **test runner** with a machine-readable stream and headless world
tests. Guide: [guide/editor.md](guide/editor.md). What changed in the proposal is in *Deviations (L4b)* at the
end of [language-proposal.md](language-proposal.md).

## 1. `use asset "path" as name`

```gobo
use asset "materials/crystal.mat.ron" as crystal      // crystal::Instance, crystal::Params
use asset "vfx/beam_hit.vfx.ron"      as beam_hit     // beam_hit::Params, beam_hit::Hit (a typed GPU event)

fn glow_of(i: crystal::Instance) -> float { i.glow * 4.0 }
fn fire(c: Color) -> beam_hit::Params { beam_hit::Params { tint: c, intensity: 3.0 } }
```

**How it works.** The parser accepts the form (`Item::UseAsset`). A host-supplied provider answers one question,
*what is the schema of the asset at this path?*; `gobo_core::assets::expand` writes the answer as ordinary
struct declarations named `crystal::Instance`, `crystal::Params`, `beam_hit::Hit` (the checker resolves a
qualified struct name before it strips a module qualifier) and the checker does the rest, so a typo is the
compiler's own error:

| Mistake | What the author sees |
|---|---|
| `i.glwo` | `E0103 type crystal::Instance has no field glwo`, help *a field with a similar name exists: `glow`* (the edit distance now counts an adjacent swap as one edit) |
| a wrong field type | the normal mismatch (`expected float, found string`) |
| `use asset "materials/cristal.mat.ron"` | `E0241 asset "..." does not exist`, on the path literal, *a similar asset exists: "materials/crystal.mat.ron"* |
| `crystal::Hit` (the material has no events) | `E0122 the asset "..." has no Hit`, help *`use asset .. as crystal` provides `crystal::Instance`, `crystal::Params`* |
| two `use asset .. as a` | `E0242` |
| a schema whose field type is not Gobo (`flot`) | the error is moved onto the `use asset` and says *in the schema of asset "m.ron"* (`E0243` when the schema is not parseable) |
| no provider | `E0241 this host has no asset provider` (never a crash) |

**The provider contract** (what `prism_gobo` implements in the Studio repo; nothing of Prism is in the core):

```rust
pub trait AssetSchemaProvider: Send + Sync {
    fn schema(&self, path: &str) -> Result<AssetSchema, AssetError>;   // NotFound | Invalid(why)
    fn paths(&self, prefix: &str) -> Vec<String> { vec![] }            // completion, "did you mean"
}
pub struct AssetSchema { kind: String, instance: Option<Vec<AssetField>>,   // name::Instance
                         params: Option<Vec<AssetField>>,                   // name::Params
                         events: Vec<AssetEvent> }                          // name::<Event>
pub struct AssetField { name, ty /* Gobo type text: float, Color, Vec3, [float], Entity */,
                        default: Option<String> /* a Gobo expression: the literal may omit the field */, doc }
```

For Prism: `instance` is the material's `instances:` (or `#[instance]`) fields, `params` its (or a VFX's) named
parameters, `events` the typed GPU events a VFX writes. The path is relative to the project, forward slashes.
`AssetSchema::fingerprint()` is a stable hash of a schema.

* **Providers that ship:** `TestAssets` (in memory; `TestAssets::demo()` has a crystal, a dissolve and a beam
  VFX), `RonAssets` (reads `assets.schema.ron`, below), `NoAssets`.
* **Dependencies for hot reload.** A compiled script carries `Program.asset_deps` (path, alias, fingerprint,
  the types it got). `gobo_core::assets::stale(&deps, &provider)` lists the ones whose asset changed or
  vanished: the host reloads those scripts (the reload then fails with the field's name if the asset renamed
  it, as designed). `Engine::assets(provider)` plugs a provider into `gobo-host`; the asset browser's *Used by*
  reads `asset_deps`.
* **The RON schema description** (`assets.schema.ron`, read by `RonAssets` and by the language server from the
  project root or `assets/`, reloaded when the file changes):

```ron
(assets: {
    "materials/crystal.mat.ron": (kind: "material",
        instance: [(name: "glow", ty: "float", default: "0.0"), (name: "tint", ty: "Color")]),
    "vfx/beam_hit.vfx.ron": (kind: "vfx",
        params: [(name: "intensity", ty: "float", default: "1.0"), (name: "tint", ty: "Color")],
        events: { "Hit": [(name: "energy", ty: "float"), (name: "at", ty: "Vec3")] }),
})
```

* **Editor.** Hover on the path shows the types the asset makes (`struct crystal::Instance { glow: float = 0.0 .. }`),
  on the alias and on `crystal::Instance`, and on a field; completion after `crystal::` lists the types, inside
  `crystal::Instance { }` the fields still needed, after `i.` the fields; the existing path completion is
  unchanged. `Workspace::set_asset_schemas(provider)` is the in-process hook for the Studio.
* **Fuzz.** `use asset` is in the syntax corpus (`l4b.gobo`), the dictionary, the deterministic pipeline fuzz
  (60,000 mutated sources now include it, with and without a provider; a diagnostic never starts outside the
  file), a test that mutates the RON schema 4,000 times, and a libFuzzer target `asset` (schema, NUL, script).
* **Not done:** `entity.instance<M>()`, the `on vfx_event(hit: beam_hit::Hit)` hook, `vfx::play` (they need
  `prism_gobo`'s host side), the asset path of a *rename* refactor.

## 2. The debugger (`gobo-dap`)

**One design decision carries everything: the hooks live in a separate instantiation of the `match`
dispatcher** (`run_at::<const DEBUG: bool>`; `Dispatch::Debug`). Attaching a debugger switches the VM to it,
detaching switches back, so the threaded and match dispatchers that run a game are the code they were. No
per-instruction check exists outside the debug instantiation (§3 has the measurements).

| Piece | Where |
|---|---|
| **Debug info**: `Function.locals` (name, type, register, scope as an instruction range) for parameters, `let`s, `if let` and pattern bindings; `Program.prelude_fns` so the prelude's spans are never shown as the user's lines | `compile.rs`, `bytecode.rs` |
| **VM hooks**: per-instruction flags (breakpoint, line start), `DebugHook` with `Resume` (continue, in, over, out), stepping **per task** (a step over a `wait` ends on the next line *when that task resumes*), pause (an atomic, or "stop this task when it next runs"), a stop on a trap at the faulting instruction, frames and locals of the running machine **and of a suspended task's saved stacks** | `vm/debug.rs`, `vm/dispatch_match.rs`, `vm/task.rs` |
| **DAP session** (transport-free): `initialize`, `launch`/`attach`, `setBreakpoints` (line, **condition**, **hit condition**, **log message**; a line without code moves to the next that has some), `setExceptionBreakpoints` (*Traps*), `configurationDone`, `threads`, `stackTrace`, `scopes`, `variables`, `evaluate`, `continue`, `next`, `stepIn`, `stepOut`, `pause`, `disconnect` | `gobo-dap/src/session.rs` |
| **Coroutines as threads**: thread 1 is the code hooks run, every live task is a thread `2 + slot` named `Shade.run  shade_7 · wait 0.8 s` (`race: 2 branches`, `paused`), each with **its own stack** from its saved machine and its own locals | `session.rs` |
| **Scopes**: *Locals* (with types), *Self* (the behaviour instance's fields: exports and `var`s), *Components* (what the host reports for the entity; implemented, not asserted by a test); values formatted by type, compound values unfold | `session.rs` |
| **Evaluate**: watch and hover are **read-only**, the Debug Console is the **REPL** (project tier); every evaluation runs under fuel (1 M for a watch, 5 M for the console) | `gobo-dap/src/eval.rs` |
| **Bridge + transport**: `DapHook` freezes the game thread and serves requests *from inside the hook*; `poll` serves them between frames; TCP with `Content-Length` framing (the language server's) | `gobo-dap/src/bridge.rs` |
| **`GoboDebugPlugin`** for `bevy_gobo`: opens the port, polls in `Last`, re-attaches to the new VM after a hot reload and puts the breakpoints back | `bevy_gobo/src/debug.rs` |
| **`gobo dap`**: a stand-alone adapter over stdio that runs a function or a test under the debugger (VS Code *launch*) | `gobo-dap/src/standalone.rs` |

**The game is frozen and the editor is not.** A stop blocks the *game thread* inside the VM. The editor is
another process on the other end of a TCP port; the blocked thread answers its requests itself. In-process
(tests, a host with its own transport) the same `Session` runs over channels.

**Evaluation** (`Evaluator`): an expression becomes `fn __eval(x: int, self: Shade) -> T { <input> }` with the
frame's locals as parameters (copies, so it cannot change the paused code); statements are allowed
(`var i = 0 ... i`). In `bevy_gobo` it is compiled against the loaded script and run in a short-lived VM over
the **live world**: *read-only* may call only reads (`get<C>()`, `has<C>()`, `res<R>()`, `entity::named`,
`time::*`); the *project* tier may also `insert`, `remove`, `trigger`, `send`, `set_res`, `despawn`. The check
walks the compiled program's reachable functions (closures included) for forbidden host calls, so it does not
depend on how the expression is written. Resources, events and despawns the console produced are merged into
the live state. `get<C>()`, `has<C>()` and `res<R>()` are now legal in **plain functions** (they are the same
host calls a behaviour's code makes), which is what makes a watch on the world possible.

## 3. Numbers

Release build, Apple silicon, `CARGO_INCREMENTAL=0`. `cargo bench -p gobo-bench --bench debugger` and
`--bench b1_behaviours`. Three runs each; the baseline is the tree before the VM change (same bench, same
machine).

| | before (L4a tree) | **debugger compiled in, detached** | debugger attached, no breakpoint |
|---|---:|---:|---:|
| `fib(30)`, threaded | 17.0 / 17.8 / 18.1 ms | **16.6 / 17.7 / 18.1 ms** | n/a (the debug dispatcher is `match`) |
| `fib(30)`, match | 24.8 / 24.9 / 25.0 ms | **22.6 / 25.0 / 25.1 ms** | **31.9 to 32.2 ms** (1.28x) |
| B1 `pure_update` x 10,000, threaded (VM only) | 0.049 / 0.052 / 0.051 ms | **0.052 / 0.052 / 0.052 ms** | n/a |
| B1 `pure_update` x 10,000, match | 0.080 / 0.084 / 0.087 ms | **0.082 / 0.088 / 0.084 ms** | **0.111 to 0.115 ms** (1.3x) |
| `b1_behaviours`, threaded, empty / pure / read per 10,000 | 0.036-0.039 / 0.050-0.053 / 0.082 ms | **0.036-0.038 / 0.052 / 0.082 ms** | |

**Detached cost: none, within noise** (the ranges overlap; the dispatchers are the same code). Attached, the VM
runs the debug `match` loop: about 1.3x slower than plain `match` with no breakpoint set, and a breakpoint the
hook continues from costs about 16 ns a hit. A function with a breakpoint is therefore not singled out as in the
proposal's JIT caveat: *every* function runs in the debug dispatcher while a session is open. For the gate
harness (`bevy/gate`, B1 inside Bevy) the code on the detached path did not change; it was not re-run here (it
builds `mlua` and `rhai`).

Tests added: `gobo-core` 15 (`use asset`), 13 (VM hooks: breakpoints, step in/over/out, locals, heap values,
trap stops, task stacks, step over a `wait`, pause a waiting task, detach), 5 (test runner); `gobo-lsp` 7;
**`gobo-dap` 10** (scripted client over channels, TCP and the pipes of `gobo dap`: breakpoint inside a
coroutine, tasks as threads with own stacks, locals, watch, runaway watch out of fuel, step over a wait, pause
a waiting task, exception breakpoint, condition / hit count / log point, REPL with no frame); `bevy_gobo` 2
(real app over real TCP: the REPL reads and writes the live world in both tiers, a breakpoint freezes the
game and not the editor) and 3 (world tests).

## 4. The REPL against a running VM

The same transport: DAP `evaluate` with `context: "repl"` (what the Debug Console sends) or the custom request
`gobo/eval {expression, frameId?}`. Running, a request waits for the next frame (`Last`); stopped, the game
thread answers at once, with the frame's locals in scope.

```
gobo> res<Score>().points
41
gobo> set_res(Score { points: 0 })
gobo> insert(entity::named("target"), Health { current: 3.5 })
gobo> entity::named("target").get<Health>()
Some({ current: 3.5 })
```

`entity("door_hall")` of the proposal is **`entity::named("door_hall")`** (a host function over Bevy's `Name`;
it traps with *no entity is named ...*). The `:reload`, `:query` commands of the proposal are not done
(`gobo-i2v.74`). A watch that tries to write is refused: *`ecs$q::cmd_set_res_Score` changes the world: a watch
is read-only*.

## 5. The test runner

* **`gobo test FILE [FILTER] [--junit F] [--json]`.** `--json` streams one JSON object per line on stdout as
  the tests run (the text report goes to stderr then): `suite_start`, `test_start`, `test_result`
  (`status`, `message`, `line`, `column`, `duration_ms`), `suite_end`, or one `compile_error`. Exit code and
  JUnit are unchanged.
* **`@test coro fn`** runs in **simulated time** (frames of 1/64 s, exact in binary; one simulated hour at
  most), also without a game.
* **World tests in a headless `bevy_gobo` app**: `bevy_gobo::testing::WorldTests`. Each `@test coro fn` runs in a
  **fresh app** (script loaded, your `populate` hook spawned the entities) as a root task at a fixed `dt`;
  `wait(1.0)` is 64 frames, `door.trigger(..)`, `door.get<Transform>()`, `res<R>()`, `entity::named(..)` work,
  a failing `assert` is a failed test with its line (`WorldTest { name, passed, message, location, frames }`).
* **Code lens** above every `test` and `@test`: *Run test | Debug test* (`gobo.runTest`, `gobo.debugTest`).
* **Not done:** the `test::world()` mock host of the proposal (`w.spawn(Door { .. })` from inside a test): a
  test cannot create behaviours itself (the runtime is out of the world while scripts run), so the Rust side
  populates the world (`gobo-i2v.75`). `prism test` checks are the Studio's.

## 6. How to debug a script in VS Code

Exact steps are in `editors/vscode/README.md`: build `gobo` (`cargo build --release -p gobo-cli`), open
`editors/vscode/examples/debug` in the extension development window, click the gutter at the loop in
`chase`, pick **Gobo: debug the chase test**, F5. Attach to a game: `GoboDebugPlugin::new("127.0.0.1:4711")`,
**Gobo: attach to the game**. **The extension was not run inside a VS Code window** (not installed on this
machine, as in L4a): `gobo dap` was driven over pipes by a scripted client and through the real binary, and
the extension's files are checked, so the first manual run is the real check of `package.json`'s `debuggers`
block and of the `DebugAdapterDescriptorFactory` (`gobo-i2v.65`).

## 7. Transport and protocol notes for the Studio

* **Port.** `GoboDebugPlugin::new(addr)` listens with `TcpListener`; one editor at a time (a new connection
  replaces the old one). Port `0` picks a free one (`GoboDebugServer::addr`). The Studio proxies it as
  *Debug: DAP over its own loopback port* (studio-proposal, protocols table) or connects directly.
* **Framing.** `Content-Length: N\r\n\r\n` + JSON, DAP 1.x. Sequence numbers are the adapter's own.
* **Lifecycle.** `initialize` -> response + `initialized` event -> `launch`/`attach` -> `setBreakpoints` ->
  `setExceptionBreakpoints` -> `configurationDone`. `disconnect` or a closed socket detaches and resumes the
  game. After a hot reload the adapter re-attaches on the next frame and puts the breakpoints back.
* **Threads.** ids: `1` = hooks, `2 + slot` = tasks. `frameId = threadId * 1000 + depth`. A thread name carries
  the coroutine, the entity (Bevy `Name`, else the entity id) and what it waits for. The panel *Tasks:
  coroutines as threads* of the mockup is `threads` with `stackTrace` per thread; the mockup's
  `paused . chase:27` is the stopped thread, `wait 0.8 s`, `race 2 branches`, `wait_until` are the names.
* **Events.** `stopped` (`breakpoint`, `step`, `pause`, `exception` with `text`), `output` (log points and
  condition errors), `terminated`/`exited` (stand-alone only).
* **Custom.** `gobo/eval` (REPL; `evaluate` with `context: "repl"` is the same). The LSP's `gobo/taskView`
  (L4a) can still be fed from `GoboRuntime::tasks()` for the "waiting at line N" hints.
* **Limits to know.** Requests are served once a frame while the game runs (16 ms at 60 fps); `pause` stops at
  the next script instruction, so an idle game does not stop until a script runs (`gobo-i2v.76`). Only the
  current VM is debugged (a retired VM that still has `@reload(finish)` tasks is not, `gobo-i2v.73`).
  Evaluation compiles the expression each time (`ProgramEvaluator` caches 64; the world evaluator does not): a
  condition on a hot line pays a compile per hit (`gobo-i2v.71`).

## 8. The Studio minimum, item by item (S11 and S12)

**S11 "Script integration I"** (`.gobo` kind, script editor, type table -> Details, exports in scenes, `@was`
migration, hot reload hook): **the Gobo side is complete.**

| S11 item | Gobo side | Studio work that remains |
|---|---|---|
| the `.gobo` kind, asset database entry | `.gobo` files, `queue_reload` | the asset kind, the **file watcher driving `queue_reload`** and the `.gobo` asset loader (`.47`) |
| script editor with highlight and live diagnostics | `gobo-lsp` (`Workspace`), semantic tokens, 3.6 ms per keystroke, completion, hover, rename, format | the **text widget** and its glue (`prism_gobo` owns a `Workspace`, feeds it the asset database and the generated `.goboi`) |
| type table -> Details | `type_table_tolerant`, Euler `Quat`, `@visible_if`... | the Details panel |
| exports stored in scenes, `@was` migration | scene RON blobs, `@was`, rename adds `@was` | patching scene files on rename (the Studio owns scenes, `.64`) |
| hot reload hook | `ReloadReport`, state-preserving reload | the toast UI |
| `use asset` | **done** (this session): parser, checker, provider trait, RON provider, typed errors, dependencies, editor support | `prism_gobo`'s **Prism-backed `AssetSchemaProvider`**, `entity.instance<M>()`, `vfx_event`, `vfx::play`, the *Used by* list (`.47`, `.77`) |

**S12 "Script integration II"** (reload report, debugger UI, REPL console, test runner panel, extension host):

| S12 item | Gobo side | Studio work that remains |
|---|---|---|
| reload report | `ReloadReport` (tasks restarted, aborted, fields migrated) | the panel and toast |
| **debugger UI** | **done**: DAP server in the game (`GoboDebugPlugin`), breakpoints (line, conditional, hit count, log point), step in/over/out, pause (also of one waiting task), **coroutines as threads with stacks**, locals / self / components, watch under fuel, traps, `gobo dap` for launch, VS Code config | the **DAP client UI** (breakpoint gutter, Tasks panel, Call Stack, Variables, Watch of the mockup), the loopback proxy, the "paused" chrome; the mockup's swatches and entity chips are formatting the Studio does from `variables` |
| **REPL console** | **done**: `evaluate` (`repl`) / `gobo/eval` against the live world, two tiers, under fuel, with the frame's locals when stopped | the console panel, the *Keep / Discard* of a live patch (`:reload`, `:query`, `edit<C>` are not done, `.74`) |
| **test runner panel** | **done**: JSON lines, JUnit, `@test coro` in simulated time, headless world tests with a fixed dt, *Run / Debug test* lenses | the Tests panel, `prism test` checks and goldens (Studio §2.7), the mock host `test::world()` (`.75`) |
| extension host (`studio`, `scene`, `command` modules, `@tool`) | **not done**: it is L5 (the extension tier, trust tiers) | everything; it is first in the proposal's cut order for S12 |

**Verdict.** The Gobo side of S11 is met in full, and the Gobo side of S12 is met **except the extension host**
(L5): what the Studio's debugger, console and Tests panel need from the language exists, is tested, and is
reachable over a documented transport. What remains is the Studio's: `prism_gobo` (the glue, the Prism-backed
asset provider, the file watcher), the text widget, and the panels (debugger, console, tests, reload report)
(`gobo-i2v.77`). The language track can stop here without blocking the Studio's S11 and S12 UI work; L5 starts
with determinism, snapshots, the extension tier and `@tool`.

## 9. Not done, and why

| Item | Why | Where |
|---|---|---|
| data breakpoints, time travel, edit-and-continue, "Resume behaviour" after a trap | the proposal marks them later / not proposed | `.73` |
| debugging retired VMs (`@reload(finish)` tasks of an older version) | one VM at a time is the common case | `.73` |
| `:reload`, `:query`, `edit<C>(|var c| ..)` in the console; `entity("name")` sugar | scope; `edit`/`get_mut` are `.45` | `.74` |
| evaluation cache in the world evaluator | a compile per evaluation, not yet measured | `.71` |
| the VS Code extension in a real window | not installed here | `.65` |
| `use asset` host side: `instance<M>()`, `vfx_event`, `vfx::play`, `gpu::read` | need `prism_gobo` | `.47`, `.77` |
| prelude diagnostics carry prelude offsets when a user type shadows a prelude type (found by the new fuzz invariant) | pre-existing | `.72` |

## 10. Beads

Closed: `gobo-i2v.6` (L4b), `.57` (coroutines as threads), `.63` (`use asset` in the parser and checker).
`.47` stays open (the Prism side), `.65` stays open. Follow-ups under `gobo-i2v` with the label
`l4b-followup` (`.71` to `.77`): `bd list --label l4b-followup`.
