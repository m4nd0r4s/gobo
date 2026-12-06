# Gobo

A statically typed, hot-reloadable scripting language embedded in Rust. A *gobo* is the stencil placed in front of a stage light to shape it.

Gobo is designed as **the scripting language of [Prism Studio](../prism-studio)**: behaviours, editor extensions, data validation and gameplay for an opinionated Bevy workflow. Its core has **no dependency on Bevy or Prism** and can be embedded in any Rust host; `bevy_gobo` adds the Bevy ECS binding.

> Status: **L0 (risk spike) delivered** (2026-12-06). Throwaway-quality prototypes and honest measurements: see [docs/language-spikes.md](docs/language-spikes.md). The language is not usable yet; L1 starts from the verdicts in that report.

- **Proposal:** [docs/language-proposal.md](docs/language-proposal.md)
- **L0 report (verdicts and numbers):** [docs/language-spikes.md](docs/language-spikes.md)
- **History:** it grew out of the *Ferrule* design ([v0.1](docs/history/ferrule-proposta.md), [review](docs/history/ferrule-review-v1.md), [v2](docs/history/ferrule-proposta-v2.md), in Portuguese).
- **Companion projects:** [Prism](../prism) (materials, compute, VFX and shader graph for Bevy) and [Prism Studio](../prism-studio) (the editor).
- **Roadmap:** in beads (`bd ready`, `bd list --type epic`).

## Layout

```
crates/                     the Cargo workspace (edition 2024, stable Rust)
  gobo-syntax               lexer, event parser, flat lossless tree, AST, diagnostics   (no dependencies)
  gobo-core                 types, checker, HIR, bytecode, compiler, verifier, split-slot VM (depends on gobo-syntax)
  gobo-host-macros          #[gobo_host::module]
  gobo-host                 Engine / Runtime / typed calls in both directions
  gobo-bench                benchmarks against Lua 5.4 (mlua is a dev-dependency here and nowhere else)
spikes/                     NOT workspace members: own lockfile and target dir
  lossless-tree             rowan against the hand-rolled tree (rowan lives only here)
  bevy                      10,000 behaviours in a Bevy 0.20.1 exclusive system; reflection bridge cost
scripts/check-core-deps.sh  the isolation rule, also run by `cargo test -p gobo-core`
```

**The rule:** Bevy (and Prism) may appear **only** under `spikes/` (later: in `bevy_gobo` and `prism_gobo`, never in the core). `scripts/check-core-deps.sh` fails if any core crate has `bevy*`, `prism*`, `wgpu`, `winit`, `mlua` or `rowan` in its dependency closure, if `mlua` is a non-dev dependency of the bench crate, or if a spike becomes a workspace member.

## Commands

```sh
cargo test --release                      # unit and integration tests (both dispatchers; use --release: threaded dispatch needs tail calls)
cargo clippy --workspace --all-targets -- -D warnings
./scripts/check-core-deps.sh
# benchmarks (use a private target dir if other sessions share the repo)
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench vs_lua
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench host_call
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench b1_behaviours
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench frontend
CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench memory
(cd spikes/lossless-tree && CARGO_INCREMENTAL=0 cargo run --release)
(cd spikes/bevy && CARGO_INCREMENTAL=0 cargo run --release)
```

License: MIT OR Apache-2.0.
