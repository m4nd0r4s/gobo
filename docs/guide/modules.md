# Modules and imports: several files, one program

> Guide page for Gobo L4d. A game's scripts are no longer one string: **a file is a module**, and files import
> each other with `use`, like Rust.

## A script root

A directory with a file named `gobo.toml` (it may be empty) is a **script root**. Every `.gobo` file below it is a
module, named by its path without the extension:

```text
scripts/
  gobo.toml
  host.goboi                  the game's Rust types and modules (written by the game, see below)
  bullets.gobo                module  bullets
  player.gobo                 module  player
  enemies/
    formation.gobo            module  enemies::formation
```

A script with no `gobo.toml` above it is a **lone script** (a module with no name, as before: names stay bare).
`gobo check|run|test DIR` takes the root; `gobo check FILE` of a file under a root checks the whole project.

## Importing

```gobo
// bullets.gobo
use ecs::@component
@component struct Bullet { vx: float = 60.0 }
enum Kind { Slow, Fast }
fn make(kind: Kind) -> Bullet { Bullet { vx: if kind == Kind::Fast { 120.0 } else { 60.0 } } }
```

```gobo
// player.gobo
use bullets::Bullet                 // one item
use bullets::{Kind, make}          // several
use enemies::formation              // a module (then `formation::volley(3)`)
use math::lerp
use ecs::{query, @system}
use math                      // a host module, exactly as before: one `use` for both

@system fn fly(dt: float) {
    for b in query<mut Bullet>() { b.vx = math::lerp(b.vx, 0.0, dt) }
}
fn shoot() -> Bullet { make(Kind::Fast) }
fn again() -> Bullet { bullets::make(bullets::Kind::Slow) }   // a qualified path needs no `use`
```

| Form | Brings in |
|---|---|
| `use bullets::Bullet` | the item `Bullet` of `bullets` |
| `use bullets::{Bullet, Kind}` | several |
| `use bullets::*` | every item of `bullets` (an explicit import or a local item wins over a glob) |
| `use enemies::formation` | the module, so `formation::f` works |
| `use sprites::lib as sp`, `use util::{double as twice}` | the same, under another name (two packages that both ship `lib.gobo`); the original name is not imported |
| `bullets::Bullet`, `enemies::formation::Formation::new` | no import: the path says where |

Items are structs, enums, traits, functions, components, resources, events, behaviours and systems. `use asset
"path" as name` is unchanged (an alias of the file that wrote it).

### What a name means

In a file, a name is looked up in this order: a local variable or type parameter, an item of the file, an import
(`use a::X`), a glob (`use a::*`), then the prelude, the host interface (`Transform`, `math::sin`) and the builtins
(`print`, `log::*`), which are global and unchanged.

* **Everything is importable.** There is no `pub`: every top-level item of a file can be imported by any other.
  (Deviation (L4d); a `pub`/private split is a follow-up if a game wants one.)
* **Cycles are fine.** `a.gobo` may import `b.gobo` and `b.gobo` import `a.gobo`, for types and functions alike:
  the program is checked as a whole, every file against the item tables of all of them.
* **The same name in two files is two items.** `a::Config` and `b::Config` do not clash; a file that imports
  both by name gets an error.
* **Names the prelude or the host owns stay theirs.** A file that declares `struct Vec2` or `component Transform`
  gets the same "defined twice" error as a lone script.

| Error | Meaning |
|---|---|
| `E0251` | `use bullets::Typo`: the module has no such item (with a did-you-mean) |
| `E0252` | an import and an item of the file have the same name (both places are shown) |
| `E0253` | two imports of the same name from different modules |
| `E0254` | a name that two globs both provide, used |
| `E0255` | two files define the same module |
| `E0122` | a type that is not declared anywhere; **when another file declares it**, the message adds "`Bullet` is declared in module `bullets`: add `use bullets::Bullet`" and the editor offers that as a quick fix |

Diagnostics, traps, backtraces, log lines and breakpoints all carry `file:line:col` of the right file.

## The stable name

A component, resource, event, behaviour or system keeps one registered name for scenes, the registry and the
debugger: **`bullets::Bullet`**, `player::Shooter`. That is what `add_behaviour(e, "player::Shooter", ..)` and
`insert_script_component(e, "bullets::Bullet", ..)` take, what a scene file holds and what the host's component
table lists. A lone script keeps `Bullet`. The host's own types (`Transform`) keep their names.

A test is `module::name` (`bullets::a fast bullet outruns a slow one`); a function is `module::fn` (`gobo run DIR
main` finds `main` when only one module has it, otherwise write `player::main`).

**Moving a type between files changes its name**, so a behaviour's runtime state does not follow it across a
reload (`@was` renames fields and variants, not types: follow-up). Renaming or moving a *file* changes the module of
everything in it the same way.

## From a Bevy game

```rust
app.add_plugins(GoboPlugin)
   .add_plugins(
       GoboScriptsPlugin::new("scripts")                    // load every file under it at startup
           .watch()                                         // dev: reload when any file changes
           .write_interface("scripts/host.goboi"),          // what the editor reads (below)
   );
```

* `world.gobo_load_dir("scripts")` / `world.gobo_load_project(&sources)` load a root by hand;
  `GoboRuntime::queue_reload_project(sources)` queues a reload for the next script stage.
* **Hot reload per changed file**: the watcher polls the files twice a second; any added, removed or changed file
  queues a reload of the whole program (all of it is checked again, a program that does not compile is rejected
  with the old one still running, the message names the file), behaviour state is kept as for any reload.
* The single-string API (`gobo_load(src)`, `queue_reload(src)`) is unchanged: a lone script.
* `Engine::load_project(&sources)` / `compile_project` are the plain-Rust equivalents.

### The host interface for the editor

The editor does not run your game, so it must be told what Rust gave scripts. `write_interface(path)` (or
`world.gobo_write_interface(path)`) writes the game's `.goboi`, the exact text scripts compile against: `Transform`,
the components registered with `register_gobo_component`, host events and every host module (`math`, ...). It is
written at startup **only when its text changed** (no churn in git or in the watcher). The language server reads
every `.goboi` under the workspace, so `Transform`, `Vec3` and your own `math` module stop being errors.
Commit the file or ignore it; regenerate it by running the game.

## In the editor

The language server treats each script root as a project: diagnostics across files (the other open files are
checked again a moment after you stop typing), completion offers the other modules' items and **adds the `use` line
when you accept one** (the detail says `use bullets::Bullet`), go to definition, find references and rename work
across files (a rename edits every file of the project), hover and inlay hints show types without the module prefix,
and an unknown name that exists in another file has the quick fix *Import `bullets::Bullet`*. The test lenses run
`module::name`. Renaming a file (which changes its module) is not refactored yet.

The debugger stops in any file of a project (`program` may be the root, or a file of it) and the Variables, Watch and
Debug Console see the frame's locals and the items of its module.

## Not done

Asset aliases (`use asset`) are project-wide, not per file; the editor's index resolves names flat (two modules with
the same item name can confuse go to definition from a third that names it by path); the language server rebuilds the
project per request (about the cost of a lone file, see the L4d report). See the beads labelled `l4d-followup`.
