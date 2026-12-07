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
| `abs min max clamp(x, lo, hi) lerp(a, b, t) approach(cur, target, step) sign radians degrees` | float helpers |
| `imin imax iabs iclamp` | the int forms. There is **no overloading**, so the int versions have an `i` in front |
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

## The prelude (what is in scope without a `use`)

* **types:** `int float bool string Vec3 Vec2 Vec4 Quat Color Option (T?) Result [T] (list) Map Set Entity`, `Timer`,
  the editor structs `Curve CurveKey Gradient GradientStop Problem`, `Ease`;
* **language intrinsics:** `Some Ok Err none`, `assert assert_eq assert_ne fail`, `print`, `Vec3(..) dot length`,
  `wait wait_frames yield_frame next_frame wait_until animate race all`;
* **ECS intrinsics (type-parametric):** `query<..>() removed<C>() res<R>() e.get<C>() e.has<C>() e.remove<C>()`,
  `spawn insert remove set_res send trigger despawn`, the `entity` methods `e.despawn() e.is_alive()`;
* **small helpers still global (follow-up to move them into modules):** the list helpers `map filter fold any all
  contains index_of sum reversed range sort_by set first_where`, `warn error` (build a `Problem`), `ease_apply`.

Everything numeric moved out. The helpers in the last bullet are Gobo source in the prelude; making them
`list::map(..)`, `ease::apply(..)` and so on is tracked as a follow-up.
