# Gobo L4e: the Volley round (report)

L4d's dogfooding game, **Volley** (`~/dev/.personal/volley`: Prism visuals, Gobo gameplay), listed what a small game
still could not do in scripts. L4e closes those gaps and then migrates the game. Guides:
[spawning.md](guide/spawning.md), [std.md](guide/std.md). What changed in the proposal is in *Deviations (L4e)* at the
end of [language-proposal.md](language-proposal.md).

## 1. What was added

| Gap (Volley's findings) | Now |
|---|---|
| Scripts cannot spawn or despawn (bead `.45`) | `spawn(Bullet { vy: 14.0 }, Transform { translation: p })` returns the `Entity`; `e.despawn()`, `e.insert(C { .. })`, `insert(e, ..)`, `e.remove<C>()`, `spawn(Pulse)` attaches a behaviour; `e.get<C>() -> C?` also for marker components |
| `set_res` needs a literal; misleading "cannot find function" | `set_res(x)`, `send(x)`, `insert(e, x)`, `trigger(e, x)` take any expression; `Foo { x: 1.0, ..base }`; `` `set_res` takes a value of a `resource` type, not `P` `` |
| No `sin`, `floor`, `rand` | `math::*` and `rand::*` as VM ops; xoshiro256++ per VM, `rand::seed(n)` |
| Rust cannot receive messages from scripts | `register_gobo_message::<M>()`: both directions over Bevy's `Messages<M>` |
| `export` default changes do not reach live instances | an instance still holding the old default takes the new one; `ReloadReport::exports_updated` |
| (small) `GoboScriptsPlugin` does not say what a reload did | it logs `reloaded: ..` or the rejection |
| (small) `gobo check scripts` disagrees with the editor about host types | `gobo check|run|schema DIR` reads the `.goboi` files under the project |
| (design decision of the user) library functions are namespaced | std modules need `use`; numeric globals moved into `math` (section 3) |

```gobo
use math
use rand

resource Game { score: int = 0, lives: int = 3 }
message Hit { }

fn fire(x: float, y: float) {
    spawn(Bullet { vy: 14.0, hostile: false }, Transform { translation: Vec3(x, y, 0.0) });
}

system shots() {
    var g = res<Game>()
    for (be, b, bt) in query<Entity, Bullet, Transform>() {
        for (e, en, et) in query<Entity, Enemy, Transform>() {
            if math::abs(bt.translation.x - et.translation.x) < 0.6 {
                e.despawn()
                be.despawn()
                g.score += 10
                send(Burst { x: et.translation.x, y: et.translation.y, hue: en.row, size: 1.0 })   // a Rust message
                break
            }
        }
    }
    set_res(g)
}
```

## 2. Decisions

| Question | Decision |
|---|---|
| Spawn timing | the entity and its components exist **at once** (`world.spawn_empty()` and the existing immediate `insert`), so the handle is valid immediately and later systems see it; a running query loop iterates its snapshot. `despawn` is **after the stage** (as since L2, the proposal's "applied immediately" was already a deviation); a **behaviour** attaches after the stage (the runtime is out of the world while scripts run). I did not make spawn deferred like `Commands`: nothing needed it and "created but not yet visible" is the surprise L2 avoided |
| Syntax | a call with component literals, not a builder: `spawn(A { .. }, B { .. }, Ship)` desugars (ECS pass, before type checking) to `{ let $sp = <new entity>; insert($sp, A { .. }); ..; $sp }`. A behaviour is a bare name (no literal: its fields include the required components) |
| Any expression for `set_res`/`send`/`insert`/`trigger` | the ECS pass cannot type an expression, so a non-literal argument becomes a method call on it (`x.$set_res()`), and every type of that role (resource, message, component, event) gets that method when the program uses the form. The checker resolves it by the value's type; a wrong type gets the targeted `E0222`. Only when no user function has the command's name |
| `edit_res` | **not added**: `var g = res<Game>(); g.x += 1; set_res(g)` is the value-semantic form |
| Update syntax | `..base` is a pseudo field named `..` in the struct literal (so every pass that walks fields visits the base); the checker rewrites it to `{ let $u = base; Foo { x: 1.0, y: $u.y, .. } }` |
| Std math | ops, not host calls: `MathF` (13 unary functions by operand), `PowF`, `Atan2F`, `RandF`, `RandI`, `RandSeed`. Declared in a builtin `.goboi` (hover and completion in the editor) and compiled away like the logging builtins. `clamp`, `lerp`, `rand::range` are short sequences of float ops |
| RNG | xoshiro256++ seeded by splitmix64, in `Vm::rng`. Fresh VMs start from `DEFAULT_SEED`; `Vm::seed_rng` for hosts |
| int versus float | no overloading, so `math::min` is float and the int forms are `imin imax iabs iclamp` |
| Messages | Rust-registered messages are `@message` types in the `.goboi`. A script's `send` is delivered to scripts as before **and** written to `Messages<M>`; the reader system skips the ids the runtime wrote itself |
| Export defaults | compared word by word (and for string/list exports through the value): equal to the old default means follow the new one |
| Std needs `use` | a per-file syntactic check over the file's `PathExpr`s and its `use` items (`stdgate.rs`), run by the single-file front end, the project linker and the analysis; the debugger's `fn __eval` and the REPL are exempt |

## 3. The library is namespaced (the user's decision)

* `math`, `rand`, `log`, `time` are reached only after `use`. `E0256` with the *Add `use math`* quick fix; every `use`
  form counts.
* The numeric globals `min max abs sqrt clamp lerp approach radians degrees sign imin imax iabs clamp_int` are gone from
  the prelude; they are `math::*` (`clamp_int` became `math::iclamp`). The old names give
  `` `min` moved to the `math` module: write `math::min` after `use math` ``. The functions written in Gobo
  (`approach`, `radians`, `degrees`, `sign`, the int ones) stay in the prelude source as `math__name` and the checker
  maps `math::name` to them.
* The prelude now holds language-level things only, with one exception listed in [std.md](guide/std.md): the list
  helpers (`map filter fold ..`), `Timer`, `Ease`/`animate`/`ease_apply`, `warn`/`error`. Moving those to modules is a
  follow-up.
* Existing tests, the VS Code examples and the docs were updated (a test literal gets its `use` lines; where a test
  checks lines the `use` goes at the end of the source).

## 4. Volley

| Part | Before | After |
|---|---|---|
| Rust | about 723 lines | about 587 (`logic.rs` 303 to 161) |
| Gobo | 286 | about 289, in six files with `use` lines |

Gone from Rust: the host `math` module, the script loader, the watcher and its logger, the pools and the visibility
sync, the `Burst` and `Shake` components and the `Shaker` behaviour. Gone from Gobo: the five tiny resources, the
launch-request resources and their systems. See Volley's `docs/findings.md` ("After L4e") for what still hurts.

## 5. Numbers

fib(30) threaded 17.2 ms and fib(35) 197 ms (L4d: 17 to 18 ms), B1 `pure_update` 0.052 ms per 10k behaviours threaded
(unchanged): the new ops sit in the table beside the others and nothing on the hot path changed.

## 6. Follow-ups

Recorded as beads labelled `l4e-followup`: queries inside hooks and coroutines (`.54`); literals of a behaviour's
exports in `spawn`; `despawn_all`/ordering for respawn in one stage; string and list fields in script resources; the
remaining global helpers into modules (`list::`, `ease::`, `timer`); the language server's *organize imports*; Prism's
asset-root error and `emit_user` payload (Volley's list); a `.goboi` declared `module math` of a host that clashes with
a builtin function name.
