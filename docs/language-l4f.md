# Gobo L4f: the ECS vocabulary comes from the host (report)

The user's decision: **the language core must not know ECS**. `query`, `res`, `set_res`, `spawn`, `send`, `wait` and
the words `component`, `resource`, `system`, `behaviour` were hard-coded in the parser, the checker and the lowering;
they now come from host modules that a script imports like any other module. Guides:
[host-modules.md](guide/host-modules.md), [behaviours.md](guide/behaviours.md), [std.md](guide/std.md). What changed in
the proposal is in *Deviations (L4f)* at the end of [language-proposal.md](language-proposal.md).

## 1. Before and after (Volley)

```gobo
// before (L4e)                                   // after (L4f)
use math                                          use math
use log                                           use log
                                                  use ecs::{res, set_res, send, behaviour, on}
behaviour Ship requires Transform, Pad {          @behaviour(requires: [Transform, Pad])
    @range(1, 20) export speed: float = 9.0       struct Ship {
    var cd: float = 0.0                               @range(1, 20) export speed: float = 9.0
                                                      var cd: float = 0.0
    on update(dt: float) {                        }
        cd = math::max(cd - dt, 0.0)
        ..                                        impl Ship {
    }                                                 @on(update) fn update(var self, dt: float) {
    on message(m: ShipHit) { .. }                         cd = math::max(cd - dt, 0.0)
}                                                         ..
                                                      }
system move_bullets(dt: float) { .. }                 @on(message) fn message(var self, m: ShipHit) { .. }
                                                  }

                                                  @system(Update, after: [enemy_fire])
                                                  fn move_bullets(dt: float) { .. }
```

## 2. The mechanism, as built

1. **Registry** (`gobo_core::hostmod`): a `HostModule` is data: name, doc, functions (name, signature text, doc,
   `generic`), attributes (name, target `Struct|Fn|Hook`, usage, doc, `companion_of`) and exported types. `ecs` and `time`
   are declared there. The gate, the migration and the language server read it; the checker, the compiler and the VM
   do not mention a name from it.
2. **Import gate** (`gobo_core::hostgate`): per file and syntactic like the L4e std rule. `E0258` (a host name used
   without a `use`, quick fix *Add `use ecs::query`*), `E0257` (no such item, "did you mean"), `E0260` (an L4e
   keyword, quick fix = the whole migration of the file). Attributes of a module's *companions* (`@schedule`,
   `@before`, `@after` for `system`; `@editor` for `on`) come with their parent's import.
3. **Attributes become items** (`gobo-syntax` lowering): `@component|@resource|@message|@event struct` lowers to the
   AST item the old keyword produced, `@system fn` to a system, `@behaviour(requires: [..]) struct` to a behaviour
   whose hooks and helpers are merged in from `impl Name { .. }` (`@on(kind)` methods are hooks, `coro`s and other
   methods are helpers). So the downstream passes (desugar, checker, type table, Details, hot reload) are unchanged.
   Attribute arguments may be labelled; a field's attributes may follow `export`/`var`. **One attribute with
   arguments** per declaration (coordinator's rule): `@system(Update, after: [fire], before: [..])` (schedule
   positional, default `Update`), `@behaviour(requires: [Transform], after: [Mover])`, `@on(update)`; there are no
   `@schedule`/`@after`/`@before` attributes (they fold into the one attribute, `E0260` + migration fix, `E0262` for an
   argument the attribute does not have). `run_if:` is rejected for now (follow-up).
4. **Hook parameters are injected** (`ecs.rs`): `self` is dropped, `e: Entity` and a component listed in `requires` are
   mapped to `self.entity` and `self.<component>`; a component that is not required is `E0225`.
5. **Resolution**: the existing desugar pass is the "resolution hook": per call site it knows the concrete type list
   and emits the host calls and the access set, before checking; runtime cost is unchanged (section 4).
6. **`gobo migrate`** (`gobo_core::migrate`, `gobo-cli`): a token-level edit list from the lossless tree. Keywords
   become attributes, hooks move into `impl`, `use ecs::{..}`/`use time::{..}` are added (after the last `use`, or after
   the header comment), comments and layout stay, idempotent. `--rust` rewrites the string literals of `.rs` files
   (this is how the 15 test files, 22 scripts and the three guides were migrated).
7. **LSP**: completion after `@` lists the attributes of every host module (with the `use` as an additional edit when
   it is not imported), after `use ecs::` lists the module's items, after `use` the host modules, and bare function
   names (`spawn`, `wait`, ...) auto-import. Hover on a behaviour shows `@behaviour(requires: [..]) struct`. The
   Details / type-table introspection works because the lowering produces the same items as before.
8. **Bead .101** (a `string` field in a script `resource` crashed the VM): now `E0226 resource `X` must be plain data`.

## 3. What was not done (and why)

* The **generic host function declaration** (`.goboi` generics with trait bounds, a variadic type pack, a Rust
  resolution callback per monomorphized call) and moving `ecs.rs` out of `gobo-core` into its own crate: the module is
  data plus the built-in lowering pass. A third-party host cannot yet declare its own generic function with a callback.
  The parser still recognises the *shape* `query<..>` / `res<R>` (it parses them as dedicated expressions).
* The later rule **"types from Rust must be imported"**: `use bevy::{Transform, Name}`, the game's module named at
  registration, `write_interface` grouped by `module`, and `Vec2/Vec3/Vec4/Quat/Mat4` moving into `math`. `use ecs::Entity` is
  accepted but not required. The final prelude is therefore *not* yet minimal ([std.md](guide/std.md) lists what is left).
* Queries in hooks and coroutines (bead `.54`): left open.
* Bare field names in hooks still work next to `self.x`; `var` is still how state fields are written.
* Not tried in a real VS Code window.

All of these are beads labelled `l4f-followup`.

## 4. Numbers

Nothing on the runtime path changed (the work is syntax, the gate and the lowering of attributes).
| | L4e (recorded at the end of L4e) | L4f (this session, same machine) |
|---|---|---|
| fib(30) threaded | 17.2 ms | 16.9 ms (match 25.3 ms, Lua 5.4 21.6 ms) |
| B1 `pure_update`, threaded, bulk 10k | 0.052 ms | 0.055 ms |
| B1 `read_update`, threaded, bulk 10k | not recorded | 0.087 ms |

Equal within noise: the bytecode a script produces is the same as before.

## 5. Trying it in VS Code

Build `cargo build --release -p gobo-cli && cargo build --profile editor -p gobo-lsp`, open `~/dev/.personal/volley`
or `editors/vscode/examples/*`. An L4e file shows `E0260` on its first keyword: use the quick fix *Migrate this file to
the L4f syntax* (or `gobo migrate FILE`). Type `@` for the attributes with their import, `use ecs::` for the items,
`spawn` for the function with its `use`.
