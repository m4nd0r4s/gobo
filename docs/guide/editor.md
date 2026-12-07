# The editor: `gobo-lsp`, VS Code and the Studio

Everything the editor knows about a script comes from one analysis: the same parser, checker and type
table that load the script in the game. There is no second, approximate model. Two front ends use it:

* **`gobo-lsp`**, a language server over stdio, for VS Code (an extension is in `editors/vscode/`) and any
  editor that speaks the Language Server Protocol 3.17;
* **the Studio**, which links the `gobo-lsp` crate and calls it in-process (no pipe, no JSON-RPC to a second
  process): `Workspace` is the API, `Server::handle` is the same thing as messages.

It works on **half-written code**: every keystroke produces a tree (the parser recovers at items and
statements), the checker runs on whatever parsed and reports on every item, completion after `x.` works when
the file does not parse there, and the type table for Details keeps the declarations that are fine.

## Try it in VS Code

You need Rust (the repo's toolchain), Node.js 18+ and VS Code. From the repository root:

```sh
cargo build --profile editor -p gobo-lsp           # target/editor/gobo-lsp (keeps running after a bug in one request)
cd editors/vscode && npm install                   # fetches vscode-languageclient only
code --extensionDevelopmentPath="$PWD" ../../crates/gobo-lsp/tests/examples   # a window with the extension loaded
```

Open `guard.gobo`. The extension looks for the server in `target/editor/`, `target/release/` and
`target/debug/` of the workspace, then on the `PATH`; `gobo.server.path` overrides it. *Gobo: Restart the
language server* restarts it. To install it for good: `npx vsce package` makes a `.vsix`
(`code --install-extension gobo-0.0.1.vsix`). `node editors/vscode/check.js` checks the extension's files
without installing anything.

The server was exercised with a protocol client (`vscode-jsonrpc`) over pipes and the extension packages into a `.vsix`, but it has not yet been run inside a VS Code window: if something in the grammar or the commands needs a touch, it will show on the first run (`gobo-i2v.65`).

Interface files (`*.goboi`, the host API: functions, components, events) are found in the workspace and
re-read when they change; open one and it is checked and highlighted too. Without one, `Transform` and the
host functions are unknown names, as they are to the compiler.

## What you get

| Feature | What it shows |
|---|---|
| **Diagnostics** | as you type; every error has its code (`E0100`) and, where the compiler can, a **quick fix**. Related locations are real: `E0232` (a function that waits is not declared `coro`) has the quick fix *Declare `f` as `coro`*; the old spellings `gobo migrate` rewrites (`E0261`: `wait_until(..)`, `tween(place, ..)` without `var`, ...) show in the editor too, with the whole migration as the quick fix; `E0230` lists the call chain (*the hook calls `chase`; `chase` calls `patrol`; `patrol` suspends here*), a type mismatch points at the annotation or return type that expected the type |
| **Quick fixes** | *Change to `speed`* (did you mean), *Did you mean `time::dt()`?* (a function without its call), *Convert with `as float`* / *Write it as `2.0`*, *Add the missing arm `Mood::Hiding`*, *Add `requires Transform`*, *Declare `x` with `var`*, *Rename to `_x`*, *Add `@reload(finish)`*, *Add `@range`* |
| **Lints** | `W0301` unused local (greyed out), `W0302` an export no code reads, `W0304` a coroutine that restarts on reload and says nothing about it (*`run` restarts on reload: add @reload(finish) to keep it*). Lints appear when the file compiles |
| **Completion** | keywords, locals, parameters, the behaviour's fields and methods, types and functions; **members after `.`** (fields and methods of the receiver's type, `self.` includes `entity` and the required components); `Enum::` variants, `Type::` functions, `module::` host functions; `Ease::` variants; `query<`, `get<`, `has<`, `res<`, `removed<` and `requires` complete components and resources; `@` attributes and `@reload(restart | finish | abort)`; `on ` hook names; the fields a struct literal still needs; **host API names from the `.goboi` files** (qualified, and bare when unique); `use asset "…"` paths from the asset provider |
| **Hover** | the type of anything, the signature and `///` doc of a name, and for an `export` the line the Details panel will show: *Shown in Details as a slider 0 to 40 m, group Senses* |
| **Signature help** | the parameters of the call the cursor is in, the active one marked |
| **Go to definition** | into the script, and into the `.goboi` file for a host function or component |
| **References, highlights** | every use of a name (reads and writes marked) |
| **Rename** | lossless edits of every use; renaming an **export** or an **enum variant** also adds `@was("old")`, so scenes and assets written with the old name migrate. A host or prelude name is refused |
| **Outline** | behaviours with their `export`, `var`, `coro` and `on` members (`detail` is `tag · type`, so the Studio's outline can show the tag), enums with variants, structs, functions. Built from the syntax tree: it works while the file has errors. **Workspace symbols** search every `.gobo` in the workspace |
| **Inlay hints** | the inferred type of `let x = …`, the parameter name at a call (`chase(target: p)`), and **`var`** in front of the receiver where a method call changes it (`var items.push(3)`); optionally ⏸ after a call that may suspend. While a game runs: *⏸ shade_7 +1 · wait 0.8 s* at the line a task is suspended on |
| **Code lenses** | above every `coro`: *restarts on reload* / *finishes on reload* / *aborts on reload*; with a running game *12 tasks: 11 suspended, 1 paused · Show tasks* |
| **Semantic tokens** | functions, methods, types, enum members, properties, parameters, decorators (`@range`); a `coro` has the `async` modifier; full and delta (result ids), split per line |
| **Formatting** | `gobo fmt`, as one minimal edit; a file with syntax errors is left alone |

Settings (`gobo.*` in VS Code, or `initializationOptions` / `workspace/didChangeConfiguration`):
`hints.types`, `hints.parameters`, `hints.mutation`, `hints.suspends`, `rename.addWas`, `assetsRoot`,
`server.path`.

## Latency

Keystroke to diagnostics on a 2,040-line file: **3.6 ms median, 3.7 ms p95** (release; budget 50 ms). The
edit re-parses only the items it touches (`gobo_syntax::incremental`), the checker runs on the file, the
diagnostics are published once per batch of queued messages. The numbers are in `docs/language-l4a.md`.

## The task view

The editor shows what coroutines are doing in two parts. Positions in the protocol are 0-based, **lines in the
task view are 1-based** (what the runtime reports).

**Static, from the compiler: the request `gobo/coroutines`.** Params `{ "textDocument": { "uri": … } }`. Result:

```json
{ "uri": "file:///game/shade.gobo",
  "coroutines": [
    { "behaviour": "Shade", "name": "chase", "function": "Shade::chase",
      "range": { "start": { "line": 21, "character": 9 }, "end": { "line": 21, "character": 14 } },
      "policy": "finish",          // restart | finish | abort: what a reload does with a live task
      "explicit": true,            // written as @reload(..), not the default
      "autoStart": false,          // `coro run()` is started after `on start`
      "suspensions": [             // every resume point a task can wait at, in source order
        { "range": { … }, "line": 23, "kind": "wait" },            // wait | wait_frames | yield_frame | race | all
        { "range": { … }, "line": 24, "kind": "call", "callee": "Shade::patrol" } ] } ] }
```

**Live, from a running game: the notification `gobo/taskView`** (client → server; the Studio sends what
`bevy_gobo::GoboRuntime::tasks()` returns, a debugger can send the same). The server keeps the last one and
turns it into inlay hints and code lenses; an empty `tasks` clears them.

```json
{ "uri": "file:///game/shade.gobo",     // the script the tasks belong to, or null for every open script
  "revision": 42,                        // the sender's counter
  "tasks": [
    { "id": 7, "behaviour": "Shade", "root": "chase", "entity": "shade_7",
      "stack": [ { "function": "Shade::chase", "line": 24 } ],   // innermost first, 1-based lines
      "waiting": "wait 0.8 s",           // free text: wait 0.8 s, wait_until, race: 2 branches
      "paused": false, "branch": false } ] }
```

There need not be a live connection: without a `gobo/taskView` the static part and the policy lens work.
`gobo/stats` returns the cost of the last analysis and re-parse and the task view the server holds.
L4b (the debugger) reuses this schema for "waiting at line N" and the threads list.

Other custom messages: the notification `gobo/setInterface` `{ "name", "text" }` registers (or, with
`text: null`, removes) a `.goboi` text in memory: the Studio generates them from its registry and does not
write files.

## In-process, from the Studio

```rust
let mut ws = gobo_lsp::Workspace::new();
ws.set_interface("studio", &goboi_text);               // or ws.add_root(project_dir) for .goboi files
ws.assets = Box::new(my_asset_database);                // impl gobo_lsp::workspace::AssetProvider
ws.open("file:///game/shade.gobo", Some("gobo"), text, 1);
ws.change(uri, 2, new_text);                            // incremental re-parse
let a = ws.analysis(uri).unwrap();                      // diagnostics, trace, names (byte offsets)
let table = gobo_core::analysis::type_table_tolerant("shade", &doc.parsed, None, &[]); // for Details
let items = gobo_lsp::complete::complete(&ws, doc, offset);   // the protocol's JSON values
```

Positions are UTF-16 code units by default (UTF-8 if the client only offers it); the in-process API uses
byte offsets.

## `use asset`: typed assets

```gobo
use asset "materials/crystal.mat.ron" as crystal
fn glow_of(i: crystal::Instance) -> float { i.glow * 4.0 }
```

`use asset "path" as name` makes the schema of a project asset into types: `name::Instance` (a material's
per-instance fields), `name::Params`, and one struct per typed event (`beam_hit::Hit`). The schema comes from the
host: in the Studio from the asset database, in `gobo-lsp` from `assets.schema.ron` in the project (reloaded when
it changes), in a test from `TestAssets`. A typo is a normal error with a *did you mean*; a missing asset is
`E0241` on the path; hover on the path, the alias or a type shows the fields; completion after `crystal::`
lists the types. In-process: `Workspace::set_asset_schemas(Some(Arc::new(provider)))`. See
[language-l4b.md](../language-l4b.md) section 1 for the provider contract.

## Debugging

The debugger is the Debug Adapter Protocol, so VS Code and the Studio are both clients.

* **Launch a script or a test** (no game): `gobo dap` is the adapter. In VS Code: *Run and Debug*, the
  configuration `{ "type": "gobo", "request": "launch", "program": "${file}", "test": "name" }` (or
  `"entry": "main"`), or the lens *Debug test* above a test. Every coroutine is a thread; step over a `wait`
  ends on the next line when that task resumes.
* **Attach to a game**: `app.add_plugins(GoboDebugPlugin::new("127.0.0.1:4711"))`, then
  `{ "type": "gobo", "request": "attach", "port": 4711, "scriptPath": "${file}" }`. A breakpoint freezes the
  game's frame loop and not the editor.
* **What you get**: line breakpoints with a condition (`a > 100`), a hit count (`>3`, `%4`) or a log message
  (`a is {a}`); step in, over, out; pause (of a waiting task too); *Traps* under Breakpoints; Threads =
  tasks (`Shade.run  shade_7 · wait 0.8 s`) each with its own Call Stack; Variables: *Locals*, *Self* (the
  behaviour's fields), *Components*; Watch and hover evaluate Gobo **read-only under fuel**.
* **The Debug Console is a REPL** against the frame (stopped) or the live world (running):
  `res<Score>().points`, `insert_res(Score { points: 0 })`, `entity::named("door_hall").insert(Locked {})`,
  `entity::named("door_hall").get<Door>()`. Read-only in watches, the project tier in the console, both under
  fuel. Custom request: `gobo/eval {expression, frameId?}`.

* **`print` and `log::*`** show in the Debug Console with their file and line (click to jump); `warn` and `error`
  are red; `"logLevel": "debug"` in the launch configuration lets the finer levels through
  ([logging.md](logging.md)).

Exact steps with the example are in `editors/vscode/README.md` (`editors/vscode/examples/debug/brain.gobo`).
Transport and protocol notes for the Studio: [language-l4b.md](../language-l4b.md) section 7.

## Tests

* `gobo test FILE [FILTER] [--junit F] [--json]`: text report, JUnit and, with `--json`, **one JSON object per
  line** on stdout (`suite_start`, `test_start`, `test_result` with `status`, `message`, `line`, `column`,
  `duration_ms`, `output`, `suite_end`, `compile_error`): what the Studio's Tests panel reads. What a test prints
  is captured: shown under a failing test, and for all with `--show-output` (`--nocapture` streams it,
  `--log debug` lets finer levels in); see [logging.md](logging.md).
* `@test coro fn` runs in **simulated time** (1/64 s a frame): `wait(1.0)` costs nothing.
* **World tests** (headless `bevy_gobo`): `WorldTests::new(SCRIPT).populate(|app| { .. }).run(None)` runs every
  `@test coro fn` in a fresh app at a fixed `dt`, asserting on components with `get<C>()`, `res<R>()`,
  `entity::named(..)`.
* The lens above every test: *Run test | Debug test*.
