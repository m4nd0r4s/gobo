# Printing and logging

> Guide page for Gobo L4c. `print` and `log::*` work in every host: `gobo run`, `gobo test`, the debugger in
> VS Code and a Bevy game (`bevy_gobo`). The Studio's Console panel is not built yet (see the end).

```gobo
use log
fn on_hit(damage: float, hp: float) {
    print("hp={hp}")                           // plain text, never filtered
    log::trace("raw damage {damage}")          // the five levels, finest first
    log::debug("armour applied")
    log::info("hit for {damage}")              // the default level
    log::warn("low health: {hp}")
    log::error("negative damage {damage}")     // does not stop the script; `fail(..)` does
}
```

There is no format string: a message is a `string`, and the string interpolation (`"hp={hp}"`) formats it.
Everything takes exactly one string.

| Call | What it is | Filtered by level? | Terminal (`gobo run`) |
|---|---|---|---|
| `print(message)` | the script's own output | **no** | **stdout**, the bare message |
| `log::trace` / `debug` / `info` / `warn` / `error(message)` | a diagnostic record | yes (default minimum `info`) | **stderr**, `[info brain.gobo:17] message` |

`print` goes to stdout and `log::*` to stderr so `gobo run script.gobo main > result.txt` captures only what the
script meant to output. In a Bevy app both go to `tracing` (below).

## What a record knows

Every call makes a `LogRecord`: `level`, `print` (was it a `print`), `message`, `file`, `line`, `column` (1-based,
of the call), `function` (`chase`, `Shade.run`: a behaviour's hook is `Behaviour.hook`) and `task` (the coroutine
task's slot, when the call ran in a `coro`). A record that has no source text (a VM nobody told with
`Vm::set_source`) has no line.

## Cost: a filtered call builds nothing

`log::debug("path {expensive(x)}")` compiles to a *gate* in front of the message: when the level is below the
minimum the VM jumps over the instruction that builds the string, so **the interpolation, and every call inside it,
does not run**. A filtered call costs one compare and one jump. The consequence is the one `tracing`'s macros have
too: **do not put a side effect in a log message** (`log::debug("{pop()}")` pops only when debug is on). `print` has
no gate and is always built. The VM's hot loops are not touched: the two ops are new and nothing else got a check
(see `docs/language-l4c.md` for the measurements).

## Where the output goes

| Host | `print` | `log::*` | Level |
|---|---|---|---|
| `gobo run FILE FN` | stdout | stderr, `[level file:line] msg` | `--log LEVEL` or `GOBO_LOG=debug`, default `info` |
| `gobo test FILE` | captured per test | captured per test | same; the output of a **failing** test is printed under `---- name output ----`; `--show-output` shows the passing tests' too, `--nocapture` writes live (like `cargo test`) |
| `gobo test --json` | `test_result.output` | `test_result.output` | one object per record: `level`, `print`, `message`, `file`, `line`, `column`, `function` (`task`); also in `--junit` as `<system-out>` |
| `gobo dap` (VS Code launch) | **Debug Console**, `stdout` | Debug Console, `stdout` (`trace` to `info`) or `stderr` (`warn`, `error`: red) | `"logLevel": "debug"` in the launch configuration |
| `GoboDebugPlugin` (attach) | Debug Console **and** the game's log | same | `info` (and below `tracing`'s) while an editor is attached |
| `bevy_gobo` | `tracing` event, target `gobo::print`, `INFO` | `tracing` event, target `gobo`, the call's level | what the subscriber enables for `gobo` (`RUST_LOG=gobo=debug`) |

In the Debug Console every line carries `source` and `line`, so VS Code shows the file and line on the right and
jumps there on a click. A line typed in the console (the REPL) that prints shows its output there too, without a
location.

### In a Bevy game

```text
2026-12-07T10:15:02Z  INFO gobo::print: hp=3 script=scripts.gobo:12 function=Door.on_hit
2026-12-07T10:15:02Z  WARN gobo: low health: 3 script=scripts.gobo:14 function=Door.on_hit
```

* The message is the event's message; `script` (`file:line`) and `function` are fields.
* `RUST_LOG=gobo=debug` lets `log::debug` through; `RUST_LOG=gobo=off` silences scripts; `gobo::print=off` silences
  only `print`. The VM's gate asks the subscriber which levels `gobo` enables **when a script is loaded**, so a
  disabled level costs nothing; a filter changed at run time is picked up by the next reload (or
  `GoboRuntime::set_log_level(None)`).
* `GoboRuntime::set_log_level(Some(LogLevel::Debug))` fixes the level and ignores `tracing`'s;
  `forward_log_to_tracing(false)` stops the forwarding; `set_script_name("brain.gobo")` changes the name records
  carry (default `scripts.gobo`).
* **Tests and tools**: `capture_log(true)` keeps records in a buffer; `take_log()` returns the messages,
  `take_log_records()` the records. (The buffer is off by default: a running game would never drain it.)
* **Needs `bevy_log`**, which `bevy_gobo` now enables on `bevy`. A game that builds its own `LogPlugin` filter
  controls scripts like any other target.

## For an embedder (Rust)

```rust
use gobo_core::log::{LogLevel, LogBuffer, LogSink, LogRecord};

let buf = LogBuffer::new();                       // a sink that keeps records; clone it, give a clone to the VM
vm.set_log_sink(Box::new(buf.clone()));
vm.set_log_level(LogLevel::Debug);                // minimum for log::*; Off silences them, print is never filtered
vm.set_source("brain.gobo", &source);             // gives records file, line and column
// gobo_host: Engine::new().log_sink(|| Box::new(MySink)).log_level(LogLevel::Warn); engine.load_file("brain.gobo", &src)

struct MySink;
impl LogSink for MySink {
    fn record(&mut self, r: &LogRecord) { eprintln!("{}", r.format()) }   // called on the script's thread: keep it short
}
```

The default sink is `TerminalSink` (stdout for `print`, stderr for the rest). `NullSink` drops everything,
`FnSink(closure)` wraps a closure.

## In the editor

`print`, `log::trace`..`log::error` are in the language server's completion (`log::` lists the five levels),
hover (signature and the doc), and signature help, like any host function: they are declared by a built-in
`.goboi` text (`gobo_core::log::BUILTIN_INTERFACE`) that every compile and the index see. `log::info` is only
written qualified (or imported with `use log::info`): the bare names `info`, `debug`, `trace`, `warn` and `error`
stay free for your own functions (`warn` and `error` already are the prelude's problem constructors). `print` is
reserved like the prelude's names.

## Planned: the Studio's Console

Not built; it needs the Studio's S11 and S12 (the script editor and the debugger panels, repo `prism-studio`):

* a **Console** panel fed by a `LogSink` (the records above are the contract: level, message, file, line, column,
  function, task) with a **level filter**;
* **click to source**: `file:line:column` opens the script editor there;
* a **per-entity / per-behaviour filter**: the record has the function (`Door.on_hit`) but not the entity; adding
  the running entity to the record is part of that work (the VM's host knows it).

Follow-up bead: `gobo-i2v.83`.
