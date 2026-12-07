# The standard modules and the prelude

> Guide page for Gobo L4e. The standard library is **modules you import**, not globals.

```gobo
use math
use rand
use log

fn jitter(base: float) -> float {
    let k = rand::range(-0.1, 0.1)             // a float in [-0.1, 0.1)
    log::debug("k = {k}")
    math::lerp(base, base * 2.0, math::clamp(k + 0.5, 0.0, 1.0))
}
```

## The rule

* A std module (`math`, `rand`, `log`, `time`) is reached **only after a `use` in the same file**: `use math`
  (then `math::sin(x)`), or `use math::sin` / `use math::{sin, cos}` / `use math::*` (then the bare name). It is the
  same `use` as for host modules and for the files of a project (`use bullets::Bullet`).
* Without it the file does not compile: `E0256 the standard module `math` is not imported`, with the quick fix
  *Add `use math`*. A bare `sin(x)` that was never imported is the usual "cannot find function".
* In a project each file asks for what it uses (the check is per file). The debugger's watch and the REPL are
  exempt: `math::sin(1.0)` works there.
* The functions that used to be globals moved into `math`; calling the old name says where it went:
  `` `min` moved to the `math` module: write `math::min` after `use math` ``.

## `math`

| | |
|---|---|
| `sin cos tan asin acos atan atan2(y, x) exp ln pow(x, y) sqrt` | float functions, one VM op each (no host call) |
| `floor ceil round trunc fract` | float to float (`math::floor(x) as int` makes an int) |
| `abs min max clamp(x, lo, hi) sign` | **generic over numbers** (`T: Num`: `int` or `float`): `math::min(2, 3)` is an int, `math::min(2.0, 3.0)` a float; floats keep the VM op, ints are a short function in the prelude. `imin imax iabs iclamp` are gone (`gobo migrate`) |
| `lerp(a, b, t) approach(cur, target, step) radians degrees` | float helpers |
| `range(n)` | the list `[0, 1, .., n - 1]` |
| `PI TAU E` | constants (`math::PI`) |

Methods on values stay methods: `x.sqrt()`, `x.abs()`, `a.min(b)`, `v.length()`, `list.len()`.

## `rand`

| | |
|---|---|
| `rand::float()` | a float in `[0, 1)` |
| `rand::range(lo, hi)` | a float in `[lo, hi)` |
| `rand::int(lo, hi)` | an int in `lo..=hi` (both ends can come up) |
| `rand::seed(n)` | restart the generator from `n` |

The generator is **xoshiro256++** seeded through splitmix64, owned by the VM: two VMs never share a stream, a VM
nobody seeded always starts from the same default seed (`gobo_core::stdlib::DEFAULT_SEED`), and the same seed gives
the same sequence on every platform. The host can seed too (`Vm::seed_rng`). Record the seed with a run to repeat it
(L5's replay builds on this).

## `log` and `time`

`use log` for `log::info(..)` and friends (see [logging](logging.md)); `print` needs no import. `time::dt()` and
`time::elapsed()` are the host's (`bevy_gobo`): `use time`.

## The prelude (what is in scope without a `use`) since L4g

The language core knows nothing about entities, time, vectors or the editor. What is in scope without a `use` is only:

* **types:** `int float bool string`, `Option` (`T?`), `Result`, `[T]` (list), `Map<K, V>`, `Set<T>`;
* **language intrinsics:** `Some Ok Err none`, `assert assert_eq assert_ne fail`, `print`, and the coroutine structure
  `race`, `all` and `animate`;
* **methods on lists** (declared once in the prelude, called with method syntax): `xs.map(f)`, `filter`, `fold`, `any`,
  `all`, `contains`, `index_of`, `sum`, `reversed`, `sort_by`, `set`, `first_where` (a list method only: `"abc".contains("a")`
  is `E0114`, not the list one), plus the built-in `len`, `push`, `insert`, `remove`.

Everything else is imported:

| Was in the prelude | Now |
|---|---|
| `Vec2 Vec3 Vec4 Quat Color Ease` | `use math::{Vec3, Quat, ..}` |
| `Timer` | `use time::Timer` (its `finished` is a field; `just_finished()` is the method) |
| `Curve CurveKey Gradient GradientStop Problem` | `use editor::{Curve, Gradient, Problem}`; `warn(m, at)` is `Problem::warn(m, at)` |
| `Entity` (was importable but not required) | `use ecs::Entity` |
| `Transform`, `Name`, a game's components | `use bevy::Transform`, `use volley::Pad` (the module named in the interface) |
| `map filter fold ..` as free functions | methods of lists; `range(n)` is `math::range(n)` |
| `query removed res set_res spawn send trigger insert remove` | `use ecs::{query, res, insert_res, spawn, send, ..}`; `trigger`, `insert`, `remove` are methods of `Entity` |
| `wait wait_frames yield_frame next_frame wait_until tween tween_from` | `use time::{..}` |
| the words `component event message resource system behaviour data validate test` and `on hook(..)` | attributes `@component ..`, `@data`, `@validate(T)`, `@test("..")`, `@on(hook)`; `use ecs::{@component, ..}`, `use editor::{@data, ..}` |
| `@range @unit @group @visible_if @was @reload @tool @menu @shortcut @test` | `use editor::{@range, ..}` |

A type is imported by the module that declares it; the check is per file and syntactic like the std modules' rule.
`gobo migrate` adds the lines.
