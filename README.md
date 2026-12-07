# Gobo

A statically typed, hot-reloadable scripting language embedded in Rust. A *gobo* is the stencil placed in front of a stage light to shape it.

Gobo is designed as **the scripting language of [Prism Studio](../prism-studio)**: behaviours, editor extensions, data validation and gameplay for an opinionated Bevy workflow. Its core has **no dependency on Bevy or Prism** and can be embedded in any Rust host; `bevy_gobo` adds the Bevy ECS binding.

> Status: **L4g delivered (2026-12-07): the language says what it means: write access is `mut` (`var g = res<mut Game>()`, `e.get<mut C>()`, `query<mut T>`), a behaviour names its fields only as `self.x`, entity commands are methods (`e.despawn()`, `e.insert(c)`), types (`use math::Vec3`, `use bevy::Transform`, `use volley::Pad`) and attributes (`use ecs::{@system, @behaviour}`) are imported, the editor module owns `@data`/`@validate`/`@test`/`@range`, one field rule (`export` or `var`), `@system(.., run_if: f)`, `despawn_all<C>()`, and `gobo migrate` rewrites every older form.** See [docs/language-l4g.md](docs/language-l4g.md) and [docs/guide/host-modules.md](docs/guide/host-modules.md). Before it, **L4f/L4e delivered (2026-12-07)**: **L4e delivered (2026-12-07), from the game Volley: scripts `spawn` and `despawn` entities, `set_res(any value)` and `Foo { x: 1.0, ..base }`, `math::*` and a seedable `rand::*` as VM ops, messages both ways between scripts and Rust (`register_gobo_message`), export defaults that follow a reload, and the library is namespaced (`use math`, `use rand`, `use log`).** See [docs/language-l4e.md](docs/language-l4e.md) and the guides [docs/guide/spawning.md](docs/guide/spawning.md), [docs/guide/std.md](docs/guide/std.md). Before it, **L4d delivered (2026-12-07): several files, one program: a file is a module with `use` (`use bullets::Bullet`, `use bullets::*`, `bullets::Bullet`), `gobo.toml` script roots, module-qualified stable names, `gobo check|run|test DIR`, `bevy_gobo` loads a directory and hot-reloads per changed file, the game writes its `.goboi` for the editor, and the language server and debugger work across files (auto-import, rename, breakpoints in any file).** See [docs/language-l4d.md](docs/language-l4d.md) and the guide [docs/guide/modules.md](docs/guide/modules.md). Before it, **L4c delivered (2026-12-07): `print(message)` and `log::trace|debug|info|warn|error(message)` in every host (`gobo run`, `gobo test` with per-test capture and `--json`, the VS Code Debug Console with clickable source and line, `bevy_gobo` through `tracing`), a pluggable `LogSink`, a level gate that does not even build a filtered message.** See [docs/language-l4c.md](docs/language-l4c.md) and the guide [docs/guide/logging.md](docs/guide/logging.md). Before it, **L4b delivered (2026-12-07): `use asset "path" as name` (asset schemas as types, from a host-supplied provider), the debugger `gobo-dap` (DAP; every coroutine task a thread with its own stack, conditional breakpoints and log points, watch under fuel, traps), the REPL against a running `bevy_gobo` app, `gobo test --json`, `@test coro` and headless world tests, and the Studio-minimum verdict.** See [docs/language-l4b.md](docs/language-l4b.md). Before it, **L4a delivered (2026-12-07): the language server `gobo-lsp` (and `gobo lsp`), incremental re-parse, quick fixes, completion, hover, rename, outline, inlay hints, semantic tokens, the task view, a VS Code extension, 3.6 ms from keystroke to diagnostics on 2,000 lines.** See [docs/language-l4a.md](docs/language-l4a.md) and the guide [docs/guide/editor.md](docs/guide/editor.md). Before it, **L3 delivered (2026-12-07): coroutines and tasks (`coro`, `wait`, `race`, `all`, owned tasks, `@reload` policies), `tween` and easing, `get`/`has`/`res`, five examples (Turret both ways, identical frame by frame), B2, and the Luau native/bulk gate.** See [docs/language-l3.md](docs/language-l3.md). Next: L5 (determinism, snapshots, the extension tier). Before it, **L2 delivered (2026-12-07): behaviours, the ECS vocabulary, `bevy_gobo`, hot reload with state, the scene round trip of exports, and the decision gate** (Gobo against Luau and Rhai; verdict: continue with Gobo, for the editor's sake, not for speed). See [docs/language-l2.md](docs/language-l2.md) and the guide [docs/guide/behaviours.md](docs/guide/behaviours.md).
>
> Earlier: **L1 "Gobo Lite" delivered** (L1 on 2026-12-06, L1b on 2026-12-07): heap objects, enums, `match`, `Result`, tuples, closures, `Map`/`Set`, generics, traits, the Studio-facing type table, host binding with strings and structs and the `.goboi` interface, `gobo fmt` and `gobo test`, the CLI and REPL. See [docs/language-l1b.md](docs/language-l1b.md) and [docs/language-l1.md](docs/language-l1.md) (what was built, the measurements, what is left) and the L0 verdicts in [docs/language-spikes.md](docs/language-spikes.md). 

- **Proposal:** [docs/language-proposal.md](docs/language-proposal.md)
- **L0 report (verdicts and numbers):** [docs/language-spikes.md](docs/language-spikes.md)
- **L1 report:** [docs/language-l1.md](docs/language-l1.md)
- **L1b report:** [docs/language-l1b.md](docs/language-l1b.md)
- **L3 report (coroutines, tasks, B2):** [docs/language-l3.md](docs/language-l3.md)
- **L4e report (the Volley round):** [docs/language-l4e.md](docs/language-l4e.md), guides [spawning](docs/guide/spawning.md), [std](docs/guide/std.md)
- **L4d report (several files: file = module, with `use`):** [docs/language-l4d.md](docs/language-l4d.md), guide [docs/guide/modules.md](docs/guide/modules.md)
- **L4c report (printing and logging):** [docs/language-l4c.md](docs/language-l4c.md), guide [docs/guide/logging.md](docs/guide/logging.md)
- **L4b report (`use asset`, the debugger, the REPL, the test runner, the Studio verdict):** [docs/language-l4b.md](docs/language-l4b.md)
- **L4a report (the language server and the editor):** [docs/language-l4a.md](docs/language-l4a.md), guide [docs/guide/editor.md](docs/guide/editor.md)
- **L2 report and the decision gate:** [docs/language-l2.md](docs/language-l2.md); **guide:** [docs/guide/behaviours.md](docs/guide/behaviours.md)
- **History:** it grew out of the *Ferrule* design ([v0.1](docs/history/ferrule-proposta.md), [review](docs/history/ferrule-review-v1.md), [v2](docs/history/ferrule-proposta-v2.md), in Portuguese).
- **Companion projects:** [Prism](../prism) (materials, compute, VFX and shader graph for Bevy) and [Prism Studio](../prism-studio) (the editor).
- **Roadmap:** in beads (`bd ready`, `bd list --type epic`).

## Layout

```
crates/                     the Cargo workspace (edition 2024, stable Rust)
  gobo-syntax               lexer, event parser, flat lossless tree, AST, diagnostics   (no dependencies)
  gobo-core                 types, checker, HIR, bytecode, compiler, verifier, split-slot VM (depends on gobo-syntax)
  gobo-host-macros          #[gobo::module], #[derive(GoboData)]
  gobo-host                 Engine / Runtime / typed calls in both directions, GoboData, row-mode host functions
  gobo                      the facade crate: gobo-core + gobo-host in one dependency
  gobo-cli                  the `gobo` command: check, schema, run, validate, repl, fmt, test, disasm
  gobo-bench                benchmarks against Lua 5.4 (mlua is a dev-dependency here and nowhere else)
bevy/                       NOT a member of the workspace: its own workspace, lockfile and target dir (Bevy 0.20.1)
  bevy_gobo                 GoboPlugin, behaviours as components over a dense arena, systems and queries, reload, scenes
  gate                      the decision gate and B2: Gobo, Luau (mlua, interpreter and native code generation) and Rhai on the same Bevy world
spikes/                     NOT workspace members: own lockfile and target dir
  lossless-tree             rowan against the hand-rolled tree (rowan lives only here)
  bevy                      10,000 behaviours in a Bevy 0.20.1 exclusive system; reflection bridge cost
fuzz/                       cargo-fuzz targets (own workspace): parse, pipeline, verify, ron, fmt, interface
scripts/ci.sh               the whole gate: fmt, clippy, isolation, tests on host and x86_64, fuzz smoke
scripts/check-core-deps.sh  the isolation rule, also run by `cargo test -p gobo-core`
```

**The rule:** Bevy (and Prism) may appear **only** under `spikes/` (later: in `bevy_gobo` and `prism_gobo`, never in the core). `scripts/check-core-deps.sh` fails if any core crate has `bevy*`, `prism*`, `wgpu`, `winit`, `mlua` or `rowan` in its dependency closure, if `mlua` is a non-dev dependency of the bench crate, or if a spike becomes a workspace member.

## Commands

```sh
./scripts/ci.sh                           # the whole gate (./scripts/ci.sh quick: no x86_64, no fuzz)
cargo test --release                      # unit and integration tests (both dispatchers; use --release: threaded dispatch needs tail calls)
cargo run -p gobo-cli -- schema crates/gobo-syntax/tests/corpus/weapon.gobo   # the type table of a script
cargo run -p gobo-cli -- repl
cargo run -p gobo-cli -- fmt --check script.gobo     # format (or check) scripts
cargo run -p gobo-cli -- test script.gobo --junit report.xml   # run test blocks
(cd fuzz && cargo +nightly fuzz run verify)
cargo clippy --workspace --all-targets -- -D warnings
./scripts/check-core-deps.sh
# benchmarks (use a private target dir if other sessions share the repo)
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench vs_lua
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench host_call
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench b1_behaviours
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench frontend
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench memory
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench binary_trees   # the L1 heap gate (<= 1.3x Lua 5.4)
(cd spikes/lossless-tree && CARGO_INCREMENTAL=0 cargo run --release)
(cd spikes/bevy && CARGO_INCREMENTAL=0 cargo run --release)
```

License: MIT OR Apache-2.0.
