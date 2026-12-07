# Gobo L4g: finish L4f and make the language consistent (report)

Scope: the review of 2026-12-07 ([review-2026-12-07.md](review-2026-12-07.md)), sections "L4f leftovers" and "A.
Consistency", all accepted by the author. The principles: *explicit over magic; nothing appears from nowhere (everything
that is not the language itself is imported with `use`, Rust types and attributes included); one mechanism, one
spelling per concept; the core knows no ECS; mutation through `mut`, never through a silent copy.* Guides:
[host-modules](guide/host-modules.md), [behaviours](guide/behaviours.md), [std](guide/std.md),
[spawning](guide/spawning.md). What changed in the proposal is in *Deviations (L4g)* of
[language-proposal.md](language-proposal.md).

## 1. Before and after (Volley, `scripts/ship.gobo`)

```gobo
// before (L4f)                                       // after (L4g)
use ecs::{res, set_res, send, behaviour, on}          use ecs::{res, send, @behaviour, @on}
                                                      use bevy::Transform
                                                      use math::Vec3
                                                      use volley::{Burst, Pad, Shake}

@behaviour(requires: [Transform, Pad])                @behaviour(requires: [Transform, Pad])
struct Ship {                                         struct Ship {
    @range(1, 20) export speed: float = 9.0               export @range(1, 20) speed: float = 9.0
    var cd: float = 0.0                                   var cd: float = 0.0
}                                                     }
impl Ship {                                           impl Ship {
    @on(update) fn update(var self, dt: float) {          @on(update) fn update(var self, dt: float, var t: Transform, pad: Pad) {
        cd = math::max(cd - dt, 0.0)                          self.cd = math::max(self.cd - dt, 0.0)
        let p = self.entity.pos                               let p = t.translation
        self.entity.pos = Vec3(x, p.y, p.z)                   t.translation = Vec3(x, p.y, p.z)
    }                                                     }
    @on(message) fn message(var self, m: ShipHit) {       @on(message) fn message(var self, m: ShipHit, t: Transform) {
        var g = res<Game>()                                   var g = res<mut Game>()
        g.lives -= 1                                          g.lives -= 1
        set_res(g)                                        }
    }                                                 }
}
```

In `game.gobo`: `for (e, en) in query<Entity, Enemy>() { e.despawn() }` is `despawn_all<Enemy>()`, and
`for (en, t) in query<Enemy, Transform>()` (with `en` unused) is `for t in query<Transform>(with: Enemy)`.

## 2. What was built, per item

| Item | Status | How |
|---|---|---|
| **A1** only `self.field` | done | `ecs_bare.rs`: a scope-aware scan of every hook and method reports bare fields, bare methods, bare required components and `self.entity.pos` as `E0266` (a component the behaviour does not require: `E0221`, fix *add to `requires`*); the findings are also the migration edits |
| **A2, A10, .115** write access by `mut` | done (`remove_res` deferred) | `res<mut R>()` and `e.get<mut C>()` are parsed with `mut`; `ecs_wb.rs` writes the local copy back after every statement that changes it (assignment rooted at the binding, method call on it, `var` argument), so a `return` or `?` loses nothing; `var g = res<G>()` is `E0264`, a `res<mut>` held across a `wait` or a coroutine call is `E0263`, assigning to a non-`mut` query item is `E0265`, a `mut` query item needs no `var`; `insert_res` replaces `set_res` |
| **A3** entity commands are methods | done | `e.insert(c)`, `e.remove<C>()`, `e.trigger(ev)`, `e.despawn()`, `e.get/has`; the free `insert/remove/trigger` are gone from the registry and are `E0261`; the registry declares the methods (`HostMethod`) for hover and completion; the checker turns `e.insert(x)` into `x.$insert(e)` |
| **A4** list helpers are methods | partly | the free functions are `E0261` (migration: `map(xs, f)` to `xs.map(f)`); `"abc".contains("a")` is no longer resolved to the list helper (`E0114`); real `impl<T> [T]` blocks and string methods are L4h (B1, B2) |
| **A5** generic `math::min..` | partly | `math::min/max/abs/clamp/sign` take ints or floats (floats keep the VM op, ints use a prelude function); `imin..iclamp` are gone; the float methods next to the functions remain (bead) |
| **A6** `Problem::warn` | done | `impl Problem { fn warn, fn error }` |
| **A7** prelude to modules | partly | `Vec2 Vec3 Vec4 Quat Color Ease` in `math`, `Timer` in `time`, `Curve CurveKey Gradient GradientStop Problem` in `editor`, `Entity` in `ecs`: **imports are enforced per file** (`E0258`, fix *Add `use math::Vec3`*); `animate` and the `ease::x` / `Ease::X` duality remain (bead) |
| **A8** every declaration an attribute | done | `@data struct`, `@validate(T) fn name(self) -> [Problem]`, `@test("name") fn`; the keyword forms are `E0261` with a migration; `extension/command/validator` did not exist as keywords: `@menu`, `@shortcut`, `@tool` are editor attributes |
| **A9** one field rule | done | `export` or `var`; the modifier comes before the attributes; a bare behaviour field is `E0267`; data-like declarations export every field |
| **A11** `spawn(Ship { speed: 12.0 })` | deferred | needs a host op that carries export overrides (bead `.118`) |
| **A12** discarded `Entity` | done | a trailing `spawn(..)` in a fn without return type, a loop body or an `if` without `else` is a statement |
| **A13** attributes imported with `@` | done | `use ecs::{@system}`; `use ecs::system` is `E0261`; no attribute is implicit (the editor ones too) |
| **A14** hook naming | done | `@on(kind)` names the hook, the method may be called anything |
| **A15** one `dt` | partly | `Timer.finished` is only a field; the coroutine frame API (`next_frame`, `wait_frames`, `yield_frame`) is unchanged (bead `.119`) |
| **A16** commands table, `despawn_all<C>()` | done | table in behaviours section 3; `despawn_all<C>()` lowers to a query loop in a `@system` |
| **A17** stale text | done | hostmod usage strings, `modules.md`, the hook table |
| **A18** unused query item | done | lint `W0305` (`_name` allowed) |
| **.108** generic host functions | partly | see section 3 |
| **.109** Rust types imported | done (grouping deferred) | the interface marks types with `@module("bevy")` / `@module("volley")`; `#[derive(GoboData)]` puts a type in the module named after its crate (`#[gobo(module = "..")]` overrides, `module = ""` means in scope everywhere); `bevy_gobo` marks Bevy's components `bevy`; `write_interface` does not sort by module |
| **.110** math types into `math` | done as a gate | the definitions stay in the prelude, the fast paths are untouched |
| **.111** hover from the registry | done | hover on `@system`, `spawn`, `.despawn()`, `wait`; completion after `.` on an `Entity`; completion after `@` and `use ecs::` list attributes with their `@` and auto-import |
| **.112** bare names to `self.x` | done (= A1) | |
| **.113** `time::wait` | done for calls | `use time` then `time::wait(1.0)`, `ecs::spawn(..)`; paths of generics, types and attributes are deferred |
| **.116** `run_if` | done | `@system(Update, run_if: playing)` puts `if not playing() { return }` in front of the body |

## 3. The mechanism (.108), and what was not done

What a Rust host does, with a generic function and an attribute (full text in [host-modules.md](guide/host-modules.md)):

```rust
static GAME: HostModule = HostModule {
    name: "game",
    doc: "What my game adds to the language.",
    fns: &[HostFn { name: "despawn_all", signature: "despawn_all<C: Component>()",
                    doc: "Despawn every entity that has C.", generic: true }],
    attrs: &[HostAttr { name: "boss", target: Target::Struct, usage: "@boss(phases: 3) struct Name { .. }",
                        doc: "A boss behaviour.", companion_of: None }],
    methods: &[HostMethod { ty: "Entity", name: "ping", signature: "e.ping()", doc: "Flash the entity." }],
    types: &[],
};
hostmod::register(&GAME);          // the gate, `gobo migrate` and the language server now know `use game::..`
```

**Done:** the registry is open (a host registers modules with functions, attributes, methods on `Entity` and types); the
parser knows no function name except the shapes `query<..>`, `res<..>()`, `get/has/remove<..>()` and `despawn_all<..>()`;
the gate, migration, completion, hover and quick fixes read the registry.

**Not done, and why (bead `.117`):** the *resolution callback* (a `.goboi` declaration `fn spawn<..C: Component>(..C) -> Entity`
with a bound and a variadic pack, checked generically, and a Rust function per call site that returns the operation
baked into the bytecode) and moving `ecs.rs` out of `gobo-core`. I read the pass and its users: it shares `EcsInfo`
(behaviours, hooks, queries, resources) with `schema.rs`, `coro.rs`, `compile.rs`, the language server and `bevy_gobo`,
and the AST has the items `Behaviour`, `Ecs`, `System` and the expressions `Query`/`Access`. A clean cut means
splitting `EcsInfo` and those AST nodes behind a lowering trait first; doing it half-way would have been a fake move,
so the lowering stays in the core and the registry is the part that is real. Everything the pass does is data-driven
by the registry only for tooling.

## 4. Numbers

| | start of L4g (same machine, recorded before the work) | L4g |
|---|---|---|
| fib(30), threaded / match | 17.34 / 26.28 ms (Lua 5.4: 30.5 ms in that run) | 18.28 / 25.55 ms (Lua 5.4: 22.3 ms in that run) |
| B1 `pure_update` threaded, bulk 10k | 0.047 ms | 0.052 ms |
| B1 `read_update` threaded, bulk 10k | 0.084 ms | 0.082 ms |
| B1 `pure_update` match | 0.091 ms | 0.088 ms |
| language server keystroke, 2,000 lines, p50 | 3.6 ms (L4a) | 4.8 ms (the gate scans the tree several times) |

Nothing on the runtime path changed: the bytecode of a script is what it was (the write-back is host calls the script
asked for, `math::min` on floats is the same op). The differences above are run-to-run noise; the language server's
p50 is a real, small regression (bead).

## 5. Volley

Migrated with `gobo migrate scripts` and then by hand to the new idioms: `Gobo 298 -> 307 lines` (imports), Rust
unchanged. `cargo build --release`; `gobo check scripts` 0 errors; `VOLLEY_AUTOPLAY=1 VOLLEY_EXIT_AFTER=30` clears the
formation in 14.8 s (score 1200) and restarts; hot reload (editing `base_speed()`) reaches the Director; two
screenshots refreshed. `docs/findings.md` has the "After L4g" note. The `Fire` request resource stays (queries in
coroutines are L4i).

## 6. Trying it in VS Code

```
cd ~/dev/.personal/gobo
cargo build --release -p gobo-cli && cargo build --profile editor -p gobo-lsp
```

Open `~/dev/.personal/volley` (or any L4f project). An L4f file shows errors on its old forms: `E0261` for the moved
functions, `use ecs::system` without `@`, `set_res`, the keyword declarations and the field order, `E0266` for bare
fields, `E0258` for a missing import. Each has a quick fix that migrates the whole file (or `gobo migrate FILE`). Hover
on `@system`, `spawn`, `.despawn()` and `wait` shows the registry's text; type `@` or `use ecs::` for the attributes
with their import. Not tried in a real VS Code window (bead).

## 7. Follow-ups (label `l4g-followup`, parent `gobo-i2v`)

`.117` generic host functions: the real mechanism; `.118` `spawn` with a behaviour literal; `.119` one `dt` and frame
API; and beads for: `impl<T> [T]` blocks, the float methods vs `math::` functions, `animate` / `ease::x` /
`bevy::Color`, `remove_res`, read-only mutation through `var self` methods, `write_interface` by module and `gobo fmt`
field order, qualified paths for generics and types, the language-server keystroke p50, the W0305 quick fix and a real
VS Code check, and the `after:`/`before:` did-you-mean.

## 8. Notes for the next session

* A bulk `gobo migrate --rust` over the test directories also rewrites the *intentionally old* fixtures
  (`tests/hostmod.rs` `OLD`, `tests/ecs.rs` legacy sources, `tests/stdlib.rs` missing-import sources, the old-keyword corpus
  file `l2_keywords.gobo`, expected goboi texts): restore those after a bulk run.
* The checks inside Rust test strings that count lines move by one for every added `use` line.
