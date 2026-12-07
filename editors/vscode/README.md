# Gobo for VS Code

Syntax highlighting (a TextMate grammar) and the `gobo-lsp` language server: diagnostics with quick fixes,
completion, hover, signature help, go to definition, references, rename, outline, inlay hints, code lenses,
semantic tokens and formatting. The features are described in `docs/guide/editor.md`.

## Build and run it by hand

```sh
# 1. the server (from the repository root)
cargo build --profile editor -p gobo-lsp          # -> target/editor/gobo-lsp

# 2. the extension (only vscode-languageclient is fetched; there is no compile step)
cd editors/vscode
npm install

# 3. a VS Code window with the extension loaded, on the example scripts
code --extensionDevelopmentPath="$PWD" ../../crates/gobo-lsp/tests/examples
```

Open `guard.gobo`: the outline lists the behaviour, hovering `sight` shows the Details line, `Ctrl+Space`
after `self.` lists the fields. The server is found in `target/editor/`, `target/release/` or
`target/debug/` of the opened folder, or on the `PATH`; set `gobo.server.path` to use another.

To make an installable file: `npx vsce package` (creates `gobo-0.0.1.vsix`; install it with
`code --install-extension gobo-0.0.1.vsix`). Publishing is not set up.

`node check.js` validates the extension's files and that the grammar knows every keyword of the lexer; it
needs no `npm install` and runs in `scripts/ci.sh`.

## Projects: several files (L4d)

A directory with a `gobo.toml` (it may be empty) is a **script root**: every `.gobo` file below it is a module,
named by its path (`enemies/formation.gobo` is `enemies::formation`) and the files import each other with
`use bullets::Bullet`, `use bullets::{Bullet, Kind}`, `use bullets::*`. The language server checks the whole
project: errors name the right file, completion offers the other files' items and adds the `use` for you, go to
definition, references and rename cross files, and an unknown name that another file declares gets the quick fix
*Import `bullets::Bullet`*. A game writes its host interface (`Transform`, its components and modules) to a
`.goboi` next to the scripts (`GoboScriptsPlugin::write_interface`), which the server reads.

```sh
cargo build --release -p gobo-cli && cargo build --profile editor -p gobo-lsp
code --extensionDevelopmentPath="$PWD/editors/vscode" editors/vscode/examples/project
```

Open `main.gobo`: `farthest` calls `formation::volley` (a module imported by its path) and uses `advanced` from
`use bullets::*`. Delete the `use bullets::*` line and the errors say where `advanced` is and offer the import.
*Run and Debug* has **Gobo: run main (the project)** and **Gobo: debug a test of the project**; a breakpoint in
`bullets.gobo` stops there while `main.gobo` runs. From a terminal: `gobo check|run|test editors/vscode/examples/project`.

## Debugging (L4b)

The extension contributes a `gobo` debug type and a debug adapter. Two ways to use it:

**Launch a script or a test** (no game): the adapter is `gobo dap`, which runs a function or a test
under the debugger; a `coro` runs in simulated time and every task is a thread.

```sh
cargo build --release -p gobo-cli                       # -> target/release/gobo (gobo.cli.path overrides)
code --extensionDevelopmentPath="$PWD/editors/vscode" editors/vscode/examples/debug
```

1. Open `brain.gobo`, click in the gutter next to `distance = approach_step(...)` (a breakpoint).
2. *Run and Debug* (Ctrl+Shift+D), pick **Gobo: debug the chase test**, press F5. The editor stops on the line:
   the Variables panel shows `distance` and `steps`, the Call Stack `chase` <- ..., the Watch panel evaluates
   `distance * 2.0` under fuel (read-only), the Debug Console is a REPL for the frame (`steps + 1`).
3. Step over (F10) the `wait(0.25)`: the next stop is the line after it, when that task resumes. Step in (F11)
   goes into `approach_step`. *Pause* stops a task that is waiting at its next resume.
4. Tick **Traps** under *Breakpoints* to stop on a trap with the stack.
5. `print(...)` and `log::info|warn|...(...)` lines of the script appear in the **Debug Console** (the panel
   at the bottom), each with its file and line on the right: click one to jump to the call. `warn` and `error`
   are red. The level shown is `logLevel` of the launch configuration (`trace`, `debug`, `info` by default,
   `warn`, `error`, `off`; the example sets `debug` for the test); `print` is never filtered.

The code lenses *Run test | Debug test* above every `test` and `@test` do the same (`gobo.runTest`,
`gobo.debugTest`).

**Attach to a running game**: a Bevy app with `GoboDebugPlugin::new("127.0.0.1:4711")` listens on that port;
choose **Gobo: attach to the game**. A breakpoint freezes the game and not VS Code; the Debug Console evaluates
against the live world (`res<Score>().points`, `entity::named("door_hall")`).
