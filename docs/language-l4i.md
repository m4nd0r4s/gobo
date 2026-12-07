# Gobo L4i: design items and the host mechanism (report)

Scope: section **C** of the review of 2026-12-07 ([review-2026-12-07.md](review-2026-12-07.md), C1 to C5), bead `.117` (the real generic
host-function mechanism), and the L4h follow-ups `.118` (behaviour literal in `spawn`), `.123` (`remove_res`), `.145` (heap `var`
parameters) and `.146` (language-server keystroke). The principles: *explicit over magic; nothing appears from nowhere; one spelling per
concept; the core knows no ECS (it is a host library); mutation only through `var`/`mut`; value semantics; one diagnostic, not a
cascade; game-dev ergonomics.* Reference: [guide/behaviours.md](guide/behaviours.md), [guide/spawning.md](guide/spawning.md),
[guide/host-modules.md](guide/host-modules.md); what changed in the proposal is *Deviations (L4i)* of
[language-proposal.md](language-proposal.md).

## 1. Before and after

```gobo
// before (L4h)                                              // after (L4i)
fn pause() { wait(1.0) }                                     coro fn pause() { wait(1.0) }              // marking is mandatory: E0232 otherwise
wait_until(|| self.alarm)                                    wait_until { self.alarm }                  // a keyword block: reads the live instance
tween(self.width, 5.0, 1.0, Ease::Linear)                    tween(var self.width, 5.0, 1.0, Ease::Linear)
// a coroutine could not run a query: a request resource      // a query works anywhere
@resource struct Fire { want: int = 0 }                      coro run(var self) { loop { wait(gap)
@system fn enemy_fire() { var f = res<mut Fire>() .. }           for t in query<Transform>(with: Enemy) { spots.push(t.translation) }
@on(run) coro run(var self) { .. f.want += 1 .. }                spawn(Bullet { .. }, ..) } }
spawn(Ship)                                                  spawn(Ship { speed: 12.0, home: Vec3::new(1.0, 2.0, 0.0) })
// script resources always exist                             remove_res<Wave>();  if has_res<Wave>() { .. };  insert_res(Wave { n: 8 })
```

The host side of a spawn literal, in Rust (nothing to write: `bevy_gobo` decodes it), and the new seam a host with its own vocabulary
implements:

```rust
impl gobo_core::lowering::Lowering for MyVocabulary {
    fn lower(&self, module: Module, skip: usize) -> Lowered { /* rewrite the items into plain Gobo, return a HostInfo */ }
    fn validate(&self, hir: &Hir, info: &dyn HostInfo) -> Vec<Diagnostic> { /* checks that need types */ }
}
// .goboi (what exists): the host's types and functions, with their module
@component @module("game") struct Pad { x: float, fire: bool }
```

## 2. Decisions (C1 to C5)

| Item | Decision | Why |
|---|---|---|
| **C1** `wait_until` | the block `wait_until { cond }`, a keyword block like `race` and `all`; no import; the call form is `E0261` (closure literal and function value are migrated; `use time::wait_until` is migrated away) | the condition has to read **live** state (`self`), which a closure by-value capture cannot; a block is written in place as `while not cond { next_frame() }`; one spelling |
| **C2** `coro` | **mandatory marking**, not full inference. `E0232` on a plain function that waits, calls a `coro`, or holds `race`/`all`/`wait_until`: one error per function with the call that gets it there, and the quick fix *Declare `f` as `coro`*; `gobo migrate` writes it (by name, over the file; the compiler's error is the exact check). Hooks, systems, closures, `validate`, `@test` still cannot wait (`E0230`) | the author prefers explicit over magic. I looked for a strong reason to infer instead and found none: inference means the colour of a function changes when a callee three files away is edited, and the debugger/task view already needs the marker to show a function as a coroutine. The cost is one word per coroutine, and a chain `a -> b -> c(wait)` needs it on all three (one fix writes all of them) |
| **C3** `race`, `all` | **stay keywords** (block form), `wait_until` joins them. No clash with the list method: after a dot `xs.all(..)` is the method, and a local named `all` still works (the parser reads `race`/`all`/`wait_until` as a block only at the start of an expression, before `{`, on the same line) | the branches are *statements that suspend*; as library functions over closures they would be closures, and a closure cannot wait (`E0230`), so `race(|| wait(1.0), ..)` would not compile |
| **C4** `tween` | `tween(var place, ..)` and `tween_from(var place, ..)`; the old form is `E0261`, migrated | mutation is always marked; the place is also still an ordinary place expression (written every frame) |
| **C5** queries | a query works in a system, a hook, a coroutine and a plain function. `removed<C>()` and `despawn_all<C>()` stay `system` commands. A `mut` query cannot wait inside its loop (`E0269`: its rows are a snapshot written back after the loop) | the host already builds every query at load time, independent of systems; a query is two host calls. The access analysis of a hook (`.114`) is not needed: hooks run in the exclusive stage, so there is nothing to schedule against |

## 3. Per item

| Item | Status | How |
|---|---|---|
| C1 `wait_until { }` | done | parser node `WaitUntilExpr`, lowered to the closure call the sugar pass already rewrites into a loop (so the bytecode is unchanged); migration, LSP keyword, hover, TextMate grammar, fuzz dictionary, corpus file `l4i.gobo` |
| C2 mandatory `coro` | done | `coro::analyze` reports `E0232` (new `HirFn::name_span` and `fn_kw` carry the position of the quick fix); migration rule `coro_marks` (apply path only: the compiler is the precise check) |
| C3 `race`/`all` | done (decision, tested) | `tests/coro.rs` compiles `xs.all(..)`, a local `all` and `all { .. }` side by side |
| C4 `tween(var ..)` | done | migration rule, hostmod usage text, LSP |
| C5 queries everywhere | done | `ecs.rs` no longer requires `in_system` for a `for .. in query<..>`; `QueryInfo.system` is empty for a hook; Volley's `Fire` is gone (`bevy/tests/coro.rs`: a hook and a coroutine query a world) |
| `.118` behaviour literal | done | the hidden struct `Ship$init` (plain exports, in order, with their defaults) is the payload of `OP_ATTACH`; the host lays the words over the instance defaults (`overlay_init`) before the first hook; `E0270` for a field a literal cannot set; `bevy/tests/spawn.rs` |
| `.123` `remove_res` | done | **optional-resource design:** a script resource is there from the start; `remove_res<R>()` (`OP_REMOVE_RES`) takes it away, `has_res<R>()` asks, `insert_res` puts it back; the presence flag survives a reload that keeps the layout; `res<R>()` of a removed one traps (message follows in `gobo-fmr`) |
| `.117` the host mechanism | **partly** | see section 5 |
| `.145` heap `var` parameters | **not done** | see section 4 |
| `.146` keystroke cost | **measured, not improved** | see section 4 |

Tooling found on the way and fixed: the language server did not show the `E0261` spellings `gobo migrate` rewrites (only the command line
did); it does now, with the whole migration as the first quick fix. That exposed a bug in rename: `@was("old")` was inserted *before* the
modifier (`@was("old") export name`, which is itself an `E0261`); it goes after (`export @was("old") name`).

## 4. Not done, and why

* **`.145` heap `var` parameters (E0126).** A `var` parameter of a heap value (a list, a string, a heap struct) cannot be written back
  today: the call convention copies the callee's final **prim** parameter slots back into the caller's place (`writeback`), and the
  callee's `rc` registers are released at return. A move-in, move-out convention needs the callee's final `rc` register of that
  parameter to travel to the caller's place (an op after `Call` that reads it, a return path that does not release it first), the
  verifier to know it, and both dispatchers (match and threaded, with the tail-call guard) to carry it. The checker side (lifting
  E0126, building the writeback for `rc` places) is small; the VM side is the risk to `fib` and `B1`. So the in-place list methods
  (`pop`, `insert`, `remove`, `sort`, ..) stay checker-built HIR over `ListTrunc`; they do not fall out as ordinary `impl` methods.
* **`.146` keystroke.** The bead's hypothesis (skip items without ECS syntax) is wrong. Per keystroke on the 2,000-line test file: copying
  the module and prelude 0.21 ms, `ecs::desugar` 0.78 ms, the checker 0.77 ms. Inside `desugar` the plain functions cost 0.02 ms and the
  **behaviours 0.69 ms** (about 14 us for a small one: three `Subst` walks, the hook clones, the `HashMap` clones of the substitution tables).
  I moved the hook and method bodies instead of cloning them (kept) and measured no change. A real gain needs a per-item cache of a
  behaviour's lowering whose spans are shifted by the edit's delta, which needs an AST span mapper and counters (`n_access`, query ids)
  that do not depend on position (bead `gobo-v2y`).

## 5. The host mechanism (`.117`): what was done, what stays

**Done.** `gobo_core::lowering` has two traits. `Lowering` is the host's vocabulary as a pass: `lower(module, skip)` rewrites its items into
plain Gobo before type checking and returns a `HostInfo`; `validate(hir, info)` is its checks that need types. `HostInfo` is what the core
asks about the result: `run_to_completion(fn)` (why a hook or a system cannot wait: it was `coro.rs` reading `EcsInfo`), `type_role(name)`
and `hidden_struct(name)` (the type table: it was `schema.rs` reading `EcsInfo`). `ecs::EcsLowering` is the provider and
`lowering::default_lowering()` is what `check_source`, `analysis` and the language server call. The coroutine analysis and the type table
no longer name the ECS. (`EcsInfo` split: the part the core reads is the trait; the typed table that `bevy_gobo` and the language server
read by field stays `Hir::ecs` / `Program::ecs`.) All of it landed with the tests green at each commit, and compile and runtime are
unchanged (section 6).

**Stays in `gobo-core`, exactly, and why** (bead `gobo-lb8`, with the order of work):

1. *The parser's shapes.* `query<..>`, `removed<..>`, `res<..>()`, `has_res`, `remove_res`, `get<..>()`, `has<..>()`, `remove<..>()`,
   `despawn_all<..>()` are AST nodes (`ExprKind::Query/Removed/Access`), and `behaviour`, `component`, `system` items are AST items. A declared
   generic (`fn spawn<..C: Component>(..C)` in a `.goboi`) has to replace them, which needs bounds and a **variadic type pack** in the
   checker's generics and a Rust callback per monomorphized call site. None of that exists in the checker; I did not fake it by renaming
   the lowering.
2. *`ecs.rs`, `ecs_wb.rs`, `ecs_bare.rs` (3.8 k lines).* They cannot go into `bevy_gobo` at all: the command-line tools and the language
   server need the lowering and must not link Bevy. The target is their own crate (`gobo-ecs`, no Bevy) registered through the trait; it
   needs `Hir::ecs` to become a trait-object table first (it is typed: 60 read sites in `bevy_gobo`, the language server and tests), and
   the core's own tests to dev-depend on the crate (a dev-dependency cycle is allowed).
3. *The migration rules* (`migrate4g.rs`) know the ECS spellings.

## 6. Numbers

Same machine, loaded (other sessions share it; load average 10 to 18 while measuring), the L4h tree (commit `caf6a4d`, a worktree in a
scratch directory) against this tree, back to back.

| | L4h (`caf6a4d`) | L4i |
|---|---|---|
| fib(30), match / threaded (three back-to-back pairs, min) | 26.73 / 17.14 ms | 26.10 / 16.22 ms (Lua 5.4: 22 ms; the pairs differ by up to 8% either way: noise) |
| B1 `pure_update` threaded / match, bulk 10k | 0.052 / 0.087 ms | 0.052 / 0.088 ms |
| B1 `read_update` threaded / match | 0.081 / 0.133 ms | 0.082 / 0.126 ms |
| B1 `empty_update` threaded | 0.038 ms | 0.038 ms |
| vector micro bench (2,000,000 iterations), match / threaded | 49.7 / 46.1 ms | 45.4 / 45.2 ms |
| n-body unrolled / arrays, threaded | 53.4 / 125.7 ms | 50.0 / 124.8 ms |
| coroutine resume (`bevy/gate` b2): VM alone / with a world | 28 to 30 ns / 90 ns (L3 report) | 30 to 31 ns / 91 ns; 232 bytes per task |
| language server keystroke p50, one file of 2,000 lines / eight files | 5.3 / 7.6 ms | 5.2 / 7.5 ms (four alternating runs each) |

No regression beyond noise: nothing on the runtime path changed (the new ops are used only by the new forms: `wait_until { }` lowers to the
loop the old closure form lowered to; `OP_REMOVE_RES` and the attach payload are host commands). The compile time of a program grew by the
`E0232` walk only. The language-server number is **not improved** (`.146`, section 4).

**CI.** The full `scripts/ci.sh` ended with `gate passed` (fmt, clippy `-D warnings`, the isolation check, tests on the host and `x86_64-apple-darwin`, `bevy_gobo`, the language server, the debugger, the nine fuzz targets for 20 s each). The first full run found that the `asset` fuzz target lacked the exemption the `pipeline` target has for a script that declares `struct int` (the prelude's own errors carry prelude offsets: a known limit, not a regression); the target now exempts it.

## 7. Volley

`gobo migrate scripts` has nothing to do (the spellings Volley used were not the changed ones; its coroutine already said `coro`). By hand:
the `Fire` resource and the `enemy_fire` system are one function, `fire_enemy()`, that the Director's coroutine calls; the `move_bullets`
system is ordered after `place_formation`. `scripts/*.gobo` 297 lines (305 at L4h). `cargo build --release`; `gobo check scripts` 0 errors;
`VOLLEY_AUTOPLAY=1 VOLLEY_EXIT_AFTER=30` clears the formation (20.9 s, score 1200) and restarts; hot reload (`base_speed()` edited
while it ran) reaches the Director (`base march speed 1.5`); `docs/img/volley-1.png` refreshed; "After L4i" in `docs/findings.md`.
There was no `spawn` of a behaviour with export values worth changing in Volley (the ship is spawned by Rust).

## 8. Notes for the next session

* A bulk `gobo migrate --rust` over the tests rewrites fixtures that are old on purpose (`E0261` tests, the `use` tests): restore them
  (this session: `tests/hostmod.rs`, `tests/stdlib.rs`, `tests/everyday.rs`, the intentionally old sources in `tests/coro.rs`/`tests/ecs.rs`).
* The hidden struct `X$init` is filtered from the type table by `HostInfo::hidden_struct`; a field of it carries no attributes (an `@unit`
  on a non-`export` field is `E0166`).
* `bevy/gate` (the decision-gate harness) used `yield_frame()` since L4h; it is migrated now (`cargo run --release -p gobo-gate -- b2`).
