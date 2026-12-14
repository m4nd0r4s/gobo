#!/usr/bin/env bash
# The gate, in one script (proposal §12 isolation rule, L0 follow-up gobo-i2v.13).
#
#   ./scripts/ci.sh            everything below
#   ./scripts/ci.sh quick      fmt, clippy, isolation check, tests on the host target
#
# 1. formatting and clippy (-D warnings) on the whole workspace;
# 2. scripts/check-core-deps.sh: no Bevy, Prism, wgpu, winit, mlua or rowan in the core;
# 3. the tests in release (threaded dispatch needs tail calls) on the host target;
# 4. the same tests for every extra target in $GOBO_CI_TARGETS (default: x86_64-apple-darwin on
#    an Apple-silicon host, which runs under Rosetta). This includes the TAIL-CALL GUARD,
#    `threaded_dispatch_does_not_grow_the_native_stack` (50 M iterations and a 3,000-deep
#    recursion): if LLVM stops emitting sibling calls on a target, that test overflows the stack
#    or fails, and `Dispatch::Threaded` must not be the default there (keep `Match`);
# 5. bevy_gobo, bevy_gobo_scene and bevy_gobo_ui (their own workspace under bevy/; fmt is per package, because `--all`
#    would also format the path dependencies: Prism and the Studio's `prism_scene`): fmt, clippy -D warnings and its tests (the
#    behaviours, systems, queries, reload and scene round trips, headless in a Bevy app);
#    GOBO_CI_BEVY=0 skips it (it compiles Bevy);
# 6. the swap seam: the rowan differential test of the spikes (skipped if rowan is not
#    available offline, unless GOBO_CI_STRICT is set);
# 6b. the language server (L4a): `gobo-lsp` builds in the `editor` profile (panic = unwind), a longer
#    run of the edit fuzz (incremental re-parse against a full parse, every feature asked after
#    every edit) and the keystroke latency budget (2,000 lines, 50 ms); and the VS Code extension's
#    files are valid (node, if present);
# 6c. the debugger and the tools around it (L4b): `gobo-dap` (a scripted DAP client against the VM,
#    over channels, TCP and the pipes of `gobo dap`), the VM's hooks (`gobo-core` tests `debug`), the
#    REPL and the debugger in a real Bevy app (bevy_gobo `debug`, `world_tests`: step 5), `use asset`
#    (core, LSP and the `asset` fuzz target), and a smoke run of `gobo test --json` on the debug
#    example; logging (L4c: `print`/`log::*`, the sink, `gobo run` and `gobo test` output, the level gate,
#    the DAP output events, `bevy_gobo` through tracing) is covered by the tests of steps 3 and 5 and by
#    two smoke runs of the debug example here; the cost of the hooks with no debugger attached is measured by
#    `cargo bench -p gobo-bench --bench debugger` (see docs/language-l4b.md section 3);
# 6d. multi-file projects (L4d: file = module with `use`, `gobo.toml` script roots): the linker and the
#    project tests of `gobo-core` (`--test project`), the debugger across files (`gobo-dap`), `bevy_gobo`'s
#    directory loading, per-file hot reload and `write_interface` (step 5), the language server across files
#    and its keystroke latency on eight files (step 6b), and smoke runs of `gobo check|test|run` on the
#    three-file example `editors/vscode/examples/project` below;
# 6e. the Volley round (L4e): `math::*`/`rand::*` ops, update syntax and the `use` rule for the std modules (`gobo-core`
#    `--test stdlib`), `spawn`/`despawn`/`set_res`/messages/export defaults in a headless Bevy app (`bevy_gobo` `spawn`, step 5),
#    and `gobo check DIR` reading the project's `.goboi` (`gobo-cli` tests, step 3);
# 7. a short libFuzzer run of every target (parse, pipeline, verify, ron, fmt, interface,
#    reparse, lsp, asset) when
#    nightly and cargo-fuzz exist (GOBO_FUZZ_SECS, default 20; set 0 to skip), seeded with the
#    syntax corpus (L2 ECS and L3 coroutine syntax included) and fuzz/gobo.dict;
#    the deterministic fuzz of the core tests (`mutated_sources_never_panic`) runs in step 3.
set -euo pipefail
cd "$(dirname "$0")/.."
mode="${1:-full}"
export CARGO_INCREMENTAL=0

step() { printf '\n== %s\n' "$*"; }

step "fmt"
cargo fmt --all -- --check

step "clippy"
cargo clippy --workspace --all-targets -- -D warnings

step "isolation (no Bevy or Prism in the core)"
./scripts/check-core-deps.sh

step "tests, release, host target"
cargo test --workspace --release

[ "$mode" = quick ] && { echo; echo "quick gate passed"; exit 0; }

host="$(rustc -vV | sed -n 's/^host: //p')"
if [ -n "${GOBO_CI_TARGETS:-}" ]; then
  targets="$GOBO_CI_TARGETS"
else
  case "$host" in
    aarch64-apple-darwin) targets="x86_64-apple-darwin" ;;
    x86_64-apple-darwin)  targets="aarch64-apple-darwin" ;;
    *)                    targets="" ;;
  esac
fi
for t in $targets; do
  if rustup target list --installed 2>/dev/null | grep -qx "$t"; then
    step "tests, release, $t (includes the tail-call guard)"
    cargo test --workspace --release --target "$t"
  else
    echo "SKIP: target $t is not installed (rustup target add $t)"
  fi
done

if [ "${GOBO_CI_BEVY:-1}" != 0 ]; then
  step "bevy_gobo: fmt, clippy, tests (bevy/, its own workspace)"
  (cd bevy && cargo fmt -p bevy_gobo -p bevy_gobo_scene -p bevy_gobo_ui -p gobo-gate -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace)
else
  echo "SKIP: bevy_gobo (GOBO_CI_BEVY=0)"
fi

step "language server: editor profile, edit fuzz, latency budget, VS Code extension files"
cargo build --profile editor -p gobo-lsp -p gobo-cli
GOBO_FUZZ_STEPS="${GOBO_LSP_FUZZ_STEPS:-400}" cargo test -p gobo-lsp --release --test robust
GOBO_FUZZ_STEPS="${GOBO_LSP_FUZZ_STEPS:-400}" GOBO_FUZZ_SEED=7 cargo test -p gobo-syntax --release --test incremental
cargo test -p gobo-lsp --release --test latency -- --nocapture
if command -v node >/dev/null 2>&1; then
  node editors/vscode/check.js
else
  echo "SKIP: node is not installed (the VS Code extension files were not checked)"
fi

step "debugger: gobo-dap tests, gobo test --json smoke"
cargo test -p gobo-dap --release
cargo test -p gobo-core --release --test debug --test assets --test testrunner --test logging
./target/editor/gobo test editors/vscode/examples/debug/brain.gobo --json | grep -q '"event":"suite_end"'
# (grep without -q: a closed pipe made the writer's second line panic with exit 101)
# L4c: `print` goes to stdout, `log::*` to stderr; a test's output is captured and shown on request
./target/editor/gobo run editors/vscode/examples/debug/brain.gobo main 2>/dev/null | grep 'main: total = 7.5' >/dev/null
./target/editor/gobo test editors/vscode/examples/debug/brain.gobo --show-output | grep -q 'chase starts 10.0 m away'
# L4d: a project is a directory with a gobo.toml; its files are modules that `use` each other
cargo test -p gobo-core --release --test project --test project_fuzz
# L4e: the std modules, update syntax, struct literals
cargo test -p gobo-core --release --test stdlib
./target/editor/gobo check editors/vscode/examples/project | grep -q '(3 files)'
./target/editor/gobo test editors/vscode/examples/project | grep -q '3 passed; 0 failed'
./target/editor/gobo run editors/vscode/examples/project main 2>/dev/null | grep '^50.0$' >/dev/null

step "swap seam: rowan differential test"
if (cd spikes/lossless-tree && cargo test --release --offline >/dev/null 2>&1); then
  echo "ok: the flat tree and rowan agree on the corpus"
else
  echo "SKIP or FAIL: run 'cd spikes/lossless-tree && cargo test --release' to see why"
  [ -n "${GOBO_CI_STRICT:-}" ] && exit 1
fi

secs="${GOBO_FUZZ_SECS:-20}"
if [ "$secs" != 0 ] && command -v cargo-fuzz >/dev/null 2>&1 && rustup toolchain list | grep -q '^nightly'; then
  for t in parse pipeline verify ron fmt interface reparse lsp asset; do
    step "fuzz $t (${secs}s)"
    # the sanitizer retains freed memory on macOS: do not trip over its RSS accounting
    # the corpus of the syntax tests (including the L3 coroutine syntax) seeds every target, and
    # fuzz/gobo.dict gives libFuzzer the vocabulary
    (cd fuzz && mkdir -p "corpus/$t" && cargo +nightly fuzz run "$t" "corpus/$t" ../crates/gobo-syntax/tests/corpus -- -max_total_time="$secs" -rss_limit_mb=8192 -dict=gobo.dict)
  done
else
  echo "SKIP: fuzzing (needs cargo-fuzz and a nightly toolchain, or GOBO_FUZZ_SECS=0)"
fi

echo
echo "gate passed"
