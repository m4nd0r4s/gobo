# Gobo L4c: printing and logging (report)

Until L4c a script could not say anything: the only output was `log::info(message)` in `bevy_gobo`, which pushed
to an internal `Vec` that nothing printed, and which did not exist in `gobo run`, `gobo test` or the debugger.
L4c adds **`print(message)`** and **`log::trace|debug|info|warn|error(message)`** to the language, a pluggable
**`LogSink`** in the VM, and wires them into every host: the terminal, `gobo test` (captured per test), the VS
Code Debug Console (clickable source and line), and a Bevy game (through `tracing`). Guide:
[guide/logging.md](guide/logging.md). What changed in the proposal is in *Deviations (L4c)* at the end of
[language-proposal.md](language-proposal.md).

```gobo
fn on_hit(damage: float, hp: float) {
    print("hp={hp}")                    // the script's output: stdout, never filtered
    log::debug("armour applied")        // hidden unless the level is debug
    log::info("hit for {damage}")
    log::warn("low health: {hp}")
    log::error("negative damage")       // does not stop the script; fail(..) does
}
```

```text
$ gobo run brain.gobo on_hit 4.5 3.0 --log debug
hp=3.0                                              <- stdout
[debug brain.gobo:3] armour applied                 <- stderr from here
[info brain.gobo:4] hit for 4.5
[warn brain.gobo:5] low health: 3.0
[error brain.gobo:6] negative damage
```

## 1. Design

**The builtins are ops, declared like a host module.** `gobo_core::log::BUILTIN_INTERFACE` is a `.goboi` text
(`fn print(message: string)`, `module log { fn trace .. fn error }`, each with `///` docs). Every compile and
the language server's index see it before the host's own interface, so the checker (types, arity, "did you
mean", `use log::info`), hover, completion and signature help treat it like any host module, with no second
table to keep in step. But the compiler does **not** emit a host call for these names (that would need every
host to bind them, and a hostless `gobo run` could not): it emits two ops, and drops the names from
`Program.host`.

```text
LogGate level, +skip      jump over the next instructions when `level` < the VM's minimum
<evaluate the message>    the interpolation, into an rc register
Log     msg, kind         build a LogRecord, give it to the sink
```

**A filtered call builds nothing.** The gate sits *in front of* the message expression, so with the level
filtered out the interpolation, and any call inside it, does not run: one compare and one jump. The price is
the one `tracing`'s macros have: a side effect in a log message happens only when the level is on (documented in
the guide). `print` has no gate. Both new ops are in the `match` dispatcher, the debug dispatcher (same
function) and the threaded handler table; the verifier checks the level, the kind, the register and the jump
target.

**The record** (`LogRecord`): `level`, `print`, `message`, `file`, `line`, `column`, `function`, `task`. The
position is the call's own offset from the instruction's span table; the VM turns it into a line and column when
the embedder gave it the source text (`Vm::set_source(file, text)`; `gobo run`, `gobo test`, `gobo dap`,
`Engine::load_file` and `bevy_gobo` do). `function` is the function that ran (`chase`, `Shade.run`); `task` is the
coroutine task's slot. The entity is not in the record (the host knows it, the VM does not): `gobo-i2v.84`.

**The sink**: `trait LogSink: Send { fn record(&mut self, &LogRecord) }`, set with `Vm::set_log_sink`, level
with `Vm::set_log_level` (`Trace`..`Error`, `Off`; default `Info`). Provided: `TerminalSink` (the default: `print`
to stdout as the bare message, the rest to stderr as `[info brain.gobo:17] message`), `LogBuffer` (a shared
buffer with `take()`), `FnSink(closure)`, `NullSink`. `gobo-host`: `Engine::log_sink(factory)`,
`Engine::log_level(l)`, `Engine::load_file(name, src)`.

**`print` vs `log::info`**: `print` is the script's output (stdout, unfiltered, no prefix); `log::*` is
diagnostics (stderr, `[level file:line]`, filtered). In a record, `print` is `level: Info, print: true`, so a
sink can show it differently. In `bevy_gobo` it is an `INFO` event on the target `gobo::print`.

**Names**: `log::info` is written qualified or imported (`use log::info`); the bare `info`, `debug`, `trace`,
`warn`, `error` are not registered (`warn` and `error` are the prelude's `Problem` constructors; `debug` and
`trace` are names a script should be free to use). `print` is reserved like the prelude's names (a script that
defines `fn print` gets `E0124`).

## 2. Where the output goes

| Host | `print` | `log::*` | Level |
|---|---|---|---|
| `gobo run FILE FN [ARGS]` | stdout | stderr | `--log LEVEL`, `GOBO_LOG`; default `info` |
| `gobo test` | captured per test (`TestResult.output`) | same | same; shown under **failing** tests as `---- name output ----`, for all with `--show-output`, live with `--nocapture` (ignored with `--json`) |
| `gobo test --json` | `output` array of each `test_result` | same | one object per record; JUnit gets `<system-out>` |
| `gobo dap` (VS Code launch) | `output` event, category `stdout`, with `source` and `line` | `stdout` (`trace`..`info`), `stderr` (`warn`, `error`), text `[warn] msg`, with `source`, `line`, `column` | `"logLevel"` in the launch configuration |
| `GoboDebugPlugin` (attach) | the same events, **and** the game's log | same | `info` while attached |
| debug console REPL line | `output` event, no source | same | `debug` |
| `bevy_gobo` | `tracing` `INFO`, target `gobo::print` | `tracing`, target `gobo`, the call's level | the subscriber's (`RUST_LOG=gobo=debug`), or `set_log_level` |

**`gobo dap` and stdout.** In `gobo dap` the adapter's stdout *is* the protocol: a VM that wrote to the terminal
would corrupt it. The launched script's VM and every evaluation VM therefore get a sink of their own (the Debug
Console, never stdout). `DapLogSink` sends straight to the editor's channel from whichever thread runs the
script and does not take the bridge's lock, so a `print` inside a hook-served evaluation cannot deadlock; the
sequence number is an atomic shared with the bridge.

**`bevy_gobo`.** One `LogRouter` per runtime; every VM it builds (a reload makes a new one) gets a `RouterSink`.
The router: (1) forwards to `tracing` (on by default) with the fields `script` (`file:line`) and `function`,
(2) captures into a buffer when asked (`capture_log(true)`; `take_log()` still returns the messages,
`take_log_records()` the records; off by default because nobody would drain it in a running game), (3) feeds the
debugger's *tap* (the Debug Console) once `GoboDebugPlugin` is installed. The VM's gate level is what the
subscriber enables for the target `gobo`, asked with `tracing::enabled!` **when the script is loaded** (so a
disabled level costs nothing; without any subscriber scripts' `log::*` are off, except that capturing or an
attached debugger lowers the gate to `info`). `bevy_gobo` now enables Bevy's `bevy_log` feature (offline; the
lockfile gained `tracing-subscriber` and friends). The `log` module of the host (`LogApi`) is gone, so the
`QState.log` vector and the `GoboRuntime.log` field are gone too; the two `ecs.rs` tests that read `take_log`
call `capture_log(true)` first.

## 3. The language server

`log::` completes to the five levels with their docs, hover and signature help show `fn log::warn(message:
string)` and its `///` text, `print` is in scope; the bare level names are not offered. The index declares the
builtins with a new `Origin::Builtin` (no place to go to, like the prelude).

## 4. Numbers

Release, Apple silicon, `CARGO_INCREMENTAL=0`, `cargo bench -p gobo-bench --bench debugger` (and
`--bench b1_behaviours`). Base is the L4b tree (a throwaway worktree with its own target dir), the runs
alternate: new, base, new, base, new, base (plus the first pair), min / median of each run's own repetitions.

| detached (min of a run; medians in brackets) | base (L4b), four runs (ms) | L4c, four runs (ms) |
|---|---|---|
| `fib(30)`, threaded | 17.07, 18.33, 16.88, 17.51 (17.9, 18.7, 18.4, 18.5) | 17.73, 18.44, 18.67, 17.28 (18.6, 18.8, 19.2, 18.2) |
| `fib(30)`, match | 24.48, 26.22, 25.39, 25.68 (25.9, 26.7, 26.0, 26.4) | 26.40, 26.24, 26.11, 26.06 (26.6, 27.0, 26.8, 26.6) |
| B1 `pure_update` x 10,000, threaded (VM only) | 0.052, 0.050, 0.046, 0.046 | 0.051, 0.051, 0.074, 0.046 |
| B1 `pure_update` x 10,000, match | 0.088, 0.082, 0.080, 0.088 | 0.087, 0.087, 0.085, 0.078 |
| `b1_behaviours`, threaded, empty / pure / read per 10,000 (bulk) | 0.039 / 0.052 / 0.082 | 0.038 / 0.053 / 0.083 |
| `b1_behaviours`, match, empty / pure / read | 0.057 / 0.086 / 0.130 | 0.060 / 0.087 / 0.128 |

**No regression the instrument can see, and an honest caveat.** The ranges overlap for every case. The medians of
`fib(30)` are **about 2 to 3% higher** in the L4c tree (match 26.8 against 26.3, threaded 18.7 against 18.4),
which is the size of the noise of this machine between runs of the same binary (the *base* alone ranges 24.5 to
26.2 for match), but I cannot rule out a small layout effect of the two new arms in the `match` loop. The hot
ops are untouched (no check was added to any existing op; a program that never logs executes none of the new
ones), and the gate costs one compare when it does run. If the Studio wants the claim proven to the percent, run
the bench on a quiet machine with `taskset`-like pinning (not available on macOS).

The cost of the call itself (`log::info` from a script, sink writing to a `LogBuffer`): not benchmarked, it is
a `String` allocation and a `Vec` push per record; a filtered call is the gate.

## 5. Tests

* `gobo-core/tests/logging.rs` (8): records carry level, message, file, line, column, function; the exact
  positions; a **filtered call does not build its message** (`log::debug("{boom()}")` where `boom` traps: it
  runs at `Debug` and does not at `Info`), in both dispatchers; `Error` and `Off` as minimums, `print` never
  filtered; a coroutine's record names its task; no source means no line; the debugger's dispatcher logs; the
  test runner captures per test, shows output under failures only, `--show-output`, JSON; bare names stay free
  and `use log::info` works.
* `gobo-lsp` (1): hover, completion (`log::`), no bare `info`, signature help.
* `gobo-dap` (2 + a REPL path): `gobo dap` over pipes: `print` and `log::*` become `output` events with
  `source`, `line`, the right category, `logLevel` from the launch configuration; `bevy_gobo`'s `debug` test
  (real app, real TCP): a behaviour's `print` and `warn` reach the editor with the script's path and line, a
  filtered `debug` does not, and a REPL `print` shows on the console.
* `bevy_gobo` (3): captured records with level, line and function; `tracing` events with the target `gobo`
  (`gobo::print`), the level of the call, the message and `script`/`function` fields, **and the gate following
  the subscriber** (`log::debug`'s message is not built under an `INFO` subscriber); an explicit level overrides
  `tracing`.
* `scripts/ci.sh` also smoke-tests `gobo run` of the debug example's `main` (`print` on stdout, `log::*` on
  stderr).

## 6. VS Code

`editors/vscode/examples/debug/brain.gobo` now has `print`, `log::info`, `log::debug` and `log::warn` lines, and
its header points at `editors/vscode/README.md` (it named a README that does not exist in the folder).
`package.json` documents the launch property `logLevel` (the example's test configuration sets `debug`).
Steps, with binaries rebuilt (`cargo build --release -p gobo-cli && cargo build --profile editor -p gobo-lsp`):
`code --extensionDevelopmentPath="$PWD/editors/vscode" editors/vscode/examples/debug`, Run and Debug, **Gobo:
debug the chase test** (or **Gobo: run main**), F5; the lines appear in the Debug Console with `brain.gobo:N` on
the right. **Not run inside a VS Code window in this session** (as in L4a and L4b): the protocol was driven over
pipes and TCP by scripted clients; the first manual run is the real check that VS Code renders the `source` link
and the stderr colour.

## 7. Not done, and why

| Item | Why | Where |
|---|---|---|
| Studio **Console** panel: level filter, click to source, per-entity / per-behaviour filter | needs Studio S11 and S12 (script editor and debugger panels, `prism-studio`); the record (level, message, file, line, column, function, task) is the contract | `gobo-i2v.83` |
| the entity (and behaviour instance) in the record | the host knows it, the VM does not; a console filter needs it | `.84` |
| refresh the VM's gate when `tracing`'s filter changes while running; `logLevel` of the *attach* configuration | the gate is asked at load; rare | `.85` |
| output of the debugger's *watch* evaluations, structured fields (`log::info(msg, key: v)`) | scope | `.86` |
| a format-string form (`log::info("a {}", x)`) | interpolation already formats; one string keeps the intrinsic trivial | |
| `dbg(x)`-style print of a value with its expression | not asked | |

## 8. Beads

Closed: `gobo-i2v.78` (core), `.79` (CLI), `.80` (DAP), `.81` (`bevy_gobo`), `.82` (example and docs). Open
follow-ups with the label `l4c-followup`: `.83` (Studio console, `prism-studio`), `.84`, `.85`, `.86`
(`bd list --label l4c-followup`).
