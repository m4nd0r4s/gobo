# Gobo L4d: several files, one program (report)

Until L4d a script was **one string**: `world.gobo_load(&src)` and `queue_reload(src)` took a single `&str`, so a
game concatenated `scripts/*.gobo`; in VS Code each file was checked alone (a component defined in `bullets.gobo`
was an error in `player.gobo`), the game's own host types (`Transform`, `Vec3`, its `math` module) were unknown to
the editor, and an unknown type in `query<mut Bullet, mut Transform>()` was reported as "a query item is `Entity`, a
component..." instead of "`Bullet` is unknown". Found by dogfooding a small game (Volley). L4d makes **a file a
module, with `use`** (the user's decision), end to end. Guide: [guide/modules.md](guide/modules.md). What changed in
the proposal is in *Deviations (L4d)* at the end of [language-proposal.md](language-proposal.md).

```gobo
// scripts/bullets.gobo                          // scripts/player.gobo
component Bullet { vx: float = 60.0 }            use bullets::{Bullet, Kind}
enum Kind { Slow, Fast }                         use math::lerp2          // a host module: the same `use`
fn spawn(k: Kind) -> Bullet { .. }
                                                 system fly(dt: float) {
// scripts/gobo.toml  (empty: marks the root)        for (var b, var t) in query<mut Bullet, mut Transform>() {
                                                         t.translation.x += b.vx * dt
                                                     }
                                                 }
                                                 fn again() -> Bullet { bullets::spawn(Kind::Slow) }   // no `use` needed
```

## 1. Decisions

| Question | Decision |
|---|---|
| What is a module? | every `.gobo` under a **script root** (a directory with a `gobo.toml`, which may be empty); its name is the path without the extension, `::`-joined: `enemies/formation.gobo` is `enemies::formation`. A script with no root above it is a lone script: no module name, bare names, exactly as before |
| Syntax | `use a::X`, `use a::{X, Y}`, `use a::*`, `use a::b` (the module `a::b`, so `b::f` works), and the qualified path `a::X` with no `use`. **One `use`** for host modules (`use math::lerp2`), script modules and `use asset` (unchanged) |
| Visibility | **none: every top-level item is importable.** `pub` is not in the grammar (the proposal's `pub` was about the host boundary, which is the `.goboi`); private-by-default can be added later without breaking a file that imports nothing private |
| Cycles | **allowed**, for types and functions: the program is resolved as a whole, every module against the item tables of all of them |
| Name clashes | an import and a local item `E0252` (both places labelled); two imports of one name from different modules `E0253`; a used name two globs provide `E0254`; `use a::Typo` `E0251` with did-you-mean; two files of one module `E0255`. A local variable or type parameter shadows everything. The prelude's and the host's names cannot be redeclared (the old "defined twice") |
| ECS identity | components, resources, events, behaviours and systems are **registered by their module-qualified name** (`bullets::Bullet`, `player::Shooter`, `player::fly`); tests are `module::name`; the host's own types keep theirs. A lone script is unchanged |
| `@was` across files | `@was` renames **fields and variants**, which keeps working inside a type wherever it lives. A **type** that moves (or a renamed file) changes its stable name and a behaviour's state is dropped on reload: there is no type-level `@was`, in one file or many. Recorded: `gobo-i2v.94` |

## 2. How it works (the linker)

`gobo-core/src/project.rs` links the parsed files into **the one flat list of items** the checker, the ECS pass
and the compiler already understood, so none of them needed a second namespace:

1. every top-level item `N` of module `m` is renamed `m::N` (unless the prelude or the host owns the name, so the
   old errors still fire);
2. every name in a file is resolved **in that file's scope** (a walk over the whole AST with the lexical scopes of
   locals, parameters, loop variables, pattern bindings, closures and a behaviour's fields): own items, imports,
   globs, module aliases, then the global names; `Kind::Fast`, `Bullet::new`, `bullets::Kind::Fast` and
   `formation::volley` resolve by their first segment;
3. the `use` of project modules is consumed (checked: `E0251`..`E0254`); the `use` of host modules stays for the
   checker, as before;
4. every span moves into a `SourceMap`, the concatenation of the files (`gobo_syntax::source`): an offset says
   `file:line:col`. Diagnostics, traces, test failures, backtraces, log records and breakpoints use it.

The checker needed **one change**: enum lookups (`Kind::Fast` of another file) try the full `module::Kind` before the
old "the module part only qualifies the name". Everything else (structs, functions, traits, impls, generics,
behaviours, coroutines, queries) worked as soon as the names were consistent. The unknown-component fix is in the
ECS pass: a name no type has gets `E0122` "cannot find type `Bullet` in this scope" with a did-you-mean among the
components; a name some type has keeps `E0222`'s explanation.

**The hint.** While resolving, the linker notes each name a file uses that is not in its scope but is declared in
another file; the error the checker reports there (any of them) gets "`Bullet` is declared in module `bullets`:
add `use bullets::Bullet`" and a quick fix that inserts the line after the file's last `use`.

```text
error[E0122]: cannot find type `Bullet` in this scope
  --> scripts/player.gobo:5:31
   |
 5 |     for (var b, var t) in query<mut Bullet, mut Transform>() {
   |                                    ^^^^^^
   = help: `Bullet` is declared in module `bullets`: add `use bullets::Bullet`
```

## 3. The tools

| Tool | What it does with a project |
|---|---|
| `gobo check\|run\|test\|disasm DIR` | a directory is a project; so is a file under a `gobo.toml` (the whole project is checked). `run DIR main` finds `main` when one module has it (`Program::resolve_fn`), else write `player::main`. `test` reports `module::name` and `at file:line:col`; `--json` adds `source` |
| `gobo-host` | `Engine::compile_project`, `Engine::load_project(&sources)`; `LoadError::Project` renders with files |
| `bevy_gobo` | `world.gobo_load_dir(dir)`, `gobo_load_project(&sources)`, `GoboRuntime::queue_reload_project`, **`GoboScriptsPlugin::new(dir).watch().write_interface(path)`**; the single-string API is unchanged. The watcher polls the `.gobo` files twice a second (mtimes) and queues one reload of the whole program when any is added, removed or changed; a program that does not compile is rejected, the message names the file and the old one keeps running; state is kept as for any reload. Traps, the debugger and its evaluations know the files |
| `write_interface(path)` | `world.gobo_write_interface(path)` writes `GoboRuntime::goboi()`, **the exact interface scripts compile against** (`Transform`, `register_gobo_component` types, host events, host modules such as `math`), with a header comment, **only when the text changed** (no churn for git or the watcher). It is written at startup, before the scripts load, so the editor has it even when they do not compile. `goboi_from_registry` is still there for tools; the runtime's own text is the authority because it is what compiles |
| `gobo-dap` | `setBreakpoints` per source path (lines are the file's own), stack frames name their file (absolute paths), stepping crosses files; watch and REPL see the frame's locals and, through a module of their own with `use frame_module::*`, its items. `launch` takes the root or any file of it |
| `gobo-lsp` | a **project** per `gobo.toml`: see below |

### The language server

Each root with a marker is a project (found when a folder is added, and again if `gobo.toml` appears or goes: the
extension watches it). A file's analysis checks **the whole project with that file first**, so its spans are its
own and the checker needs no change; the other files are the open documents (current text) or the disk's. What
that gives, tested in `gobo-lsp/tests/project.rs`:

* **diagnostics** across files, with the import hint and quick fix (`Import `bullets::Bullet``, one per candidate
  module); the other open files are re-checked **120 ms after the last keystroke** (the server's idle slot), so a
  keystroke costs one analysis;
* **completion**: the other modules' items appear with detail `use bullets::Bullet` and an `additionalTextEdit` that
  adds the line (after the last `use`, or at the top); `bullets::` lists the module's items and submodules; members
  of a type from another file; module names;
* **go to definition, references, rename** across files (files that are not open are read from disk; a rename edits
  every file); **hover and inlay hints** show `Bullet`, not `bullets::Bullet`;
* the test lenses pass `module::name` (so *Debug test* matches the program's test);
* **the host**: `host.goboi` (written by the game) supplies `Transform`, `Vec3`'s friends and the `math` module.

The editor's *name index* resolves names **flat** (by bare name, user file first): two modules with an item of one
name can confuse go to definition from a third file that names it by path. The checker's answer is exact; only the
navigation index is approximate (`gobo-i2v.96`).

## 4. Numbers

Release, Apple silicon. **VM hot path: untouched** (no op, no check; the linker runs before compilation). Base is
the L4c tree (`2b28286`, a throwaway worktree with its own target dir), the runs alternate new, base, new, base,
new, base; `cargo bench -p gobo-bench --bench debugger` and `--bench b1_behaviours`. Min of each run (ms):

| detached | base (L4c), three runs | L4d, three runs |
|---|---|---|
| `fib(30)`, threaded | 18.06, 17.28, 17.23 | 18.00, 16.88, 16.91 |
| `fib(30)`, match | 26.47, 26.23, 26.37 | 26.31, 26.47, 26.47 |
| B1 `pure_update` x 10,000, threaded (VM only) | 0.052, 0.051, 0.053 | 0.052, 0.052, 0.051 |
| B1 `pure_update` x 10,000, match | 0.089, 0.087, 0.087 | 0.087, 0.088, 0.088 |
| `b1_behaviours` threaded, empty / pure / read per 10,000 (bulk) | 0.039 / 0.053 / 0.085, 0.038 / 0.052 / 0.082, 0.038 / 0.053 / 0.083 | 0.037 / 0.053 / 0.082, 0.039 / 0.051 / 0.081, 0.037 / 0.052 / 0.081 |
| attached (debugger), `fib(30)` | 32.88, 33.87, 33.24 | 32.84, 32.76, 32.56 |

No regression: the ranges overlap everywhere.

**Language server latency** (`cargo test -p gobo-lsp --release --test latency -- --nocapture --test-threads=1`;
the tests must not run in parallel with each other or the numbers include the other test's CPU). Keystroke to
diagnostics, p50 / p95 / max:

| fixture | L4c tree (base) | L4d |
|---|---|---|
| one file, 2,040 lines (L4a's fixture) | 4.15 / 4.8 / 5.2 ms (two runs) | 4.0-4.2 / 4.7 / 8.3 ms (three runs) |
| **8 files, 2,174 lines, the keystroke in one, all open** | n/a | **4.0-4.5 / 4.5-6.5 / 5.6-11 ms** |
| 8 files, 2,174 lines, the keystroke in one, only it open | n/a | 3.9-4.3 / 4.2-5.0 / 4.4-26 ms |
| open all eight + first analyses | n/a | 33-41 ms |

(L4a measured 3.6 ms on the same fixture; this machine runs the base tree at 4.15 ms today, so the comparison is
within the same machine and the same hour.) A project's analysis is **not** slower than a lone file's of the same
size: the whole project is checked once per keystroke, in about the time the lone file took, because the work is the
type check of the same number of lines. The other open files wait 120 ms and are then re-checked once each.

## 5. Tests

* `gobo-core/tests/project.rs` (12): imports by name, list, glob, path and module alias; traits, impls, generics
  and enums across files; the same name in two modules; **cycles**; a local shadowing an import; the import hint
  and `E0251`-`E0254`; diagnostics with their file; ECS names are module-qualified (components, resources, events,
  behaviours, systems, queries, hooks, `@after`); behaviours with coroutines; project tests and their file;
  `resolve_fn`.
* `gobo-dap/tests/standalone.rs` (+1): a project, breakpoints in two files, the stack names both, a watch in the
  frame's module, continue to the second file.
* `bevy_gobo/tests/project.rs` (5): a directory loads and runs across files (a system's query, a behaviour, a
  resource) under the qualified names; **editing one file reloads the program and keeps behaviour state**; a broken
  file is rejected with its name and the old program keeps running; `write_interface` writes once and only on
  change (and the editor can parse it); the plugin loads, watches (a new file's module appears) and writes.
* `gobo-lsp/tests/project.rs` (8) and the eight-file latency test (1): see section 3.
* `scripts/ci.sh` smoke: `gobo check`, `test` and `run` of `editors/vscode/examples/project`; `node
  editors/vscode/check.js` checks the example's structure and runs `gobo test` on it when a binary is built.
* The existing suites pass unchanged except one assertion: `bevy_gobo/tests/coro.rs` expected "`Nope` is not a
  component" for `e.has<Nope>()` of a name that is not declared anywhere; it is now "cannot find type `Nope`".

## 6. VS Code: try it

```sh
cd ~/dev/.personal/gobo
cargo build --release -p gobo-cli && cargo build --profile editor -p gobo-lsp
code --extensionDevelopmentPath="$PWD/editors/vscode" editors/vscode/examples/project
```

1. Open `main.gobo`: no errors; hover `advanced` (from `use bullets::*`), `Ctrl+click` it: it opens `bullets.gobo`.
2. Delete the `use bullets::*` line: `advanced` becomes an error that says "`advanced` is declared in module
   `bullets`: add `use bullets::advanced`" and the lightbulb offers *Import `bullets::advanced`*.
3. In `enemies/formation.gobo` type `spa` in a function body: `spawn` is offered with `use bullets::spawn` and accepting it
   adds the line. F2 on `Bullet` in `bullets.gobo` renames it in the other files too.
4. *Run and Debug*: **Gobo: debug a test of the project**, with a breakpoint in `bullets.gobo` (`assert(advanced...)`).
5. A game: `GoboScriptsPlugin::new("scripts").watch().write_interface("scripts/host.goboi")`, add an empty
   `scripts/gobo.toml`; open the folder in VS Code and `Transform` and your host modules stop being errors.

**Not run inside a VS Code window in this session** (as in L4a to L4c): the protocol was driven in-process, over
pipes and over TCP by scripted clients; the first manual run is the check that VS Code renders the lightbulb, the
auto-import edit and the multi-file breakpoints.

## 7. Not done, and why

| Item | Why | Where |
|---|---|---|
| **Migrate Volley** to `gobo_load_dir` / `GoboScriptsPlugin` and `use` lines | another agent owns that repo; the stable names change (`Bullet` becomes `bullets::Bullet` in scenes and in Rust lookups) | `gobo-i2v.93` |
| type-level `@was` (state across a moved type) | does not exist in one file either | `.94` |
| renaming a file updates the `use`s of the others | the LSP has no `willRenameFiles` yet | `.95` |
| one shared project analysis per version; an exact (not flat) navigation index | the per-file analysis is fast enough; exactness matters for same-named items | `.96` |
| `pub`, `use a::b as c`, per-file asset aliases | not needed yet; asset aliases are project-wide today | `.97` |
| unknown-type cascade noise; the debugger's evaluator on a *running game's* project; `gobo fmt DIR` | polish | `.98` |

## 8. Beads

Closed: `gobo-i2v.87` (core), `.88` (tools), `.89` (`bevy_gobo`), `.90` (language server), `.91` (debugger), `.92`
(example, docs, CI). Open follow-ups with the label `l4d-followup`: `.93`-`.98` (`bd list --label l4d-followup`).
