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

**One form per operation (L4h).** Numbers have no methods for these: it is `math::abs(x)`, `math::sqrt(x)`, `math::min(a, b)`
(they work for ints and floats; `x.abs()` is `E0114`, and `gobo migrate` writes the function). Methods are for the type's *own*
operations: `v.length()`, `list.len()`, `s.trim()`.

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

## Methods of lists, strings, options and numbers (L4h)

`impl<T> [T] { .. }`, `impl string { .. }` and `impl<T> T? { .. }` in the prelude (`crates/gobo-core/src/prelude_methods.gobo`)
are ordinary Gobo; each method is compiled only in the programs that call it. Lists and strings are **values**: `let b = a`
copies (copy on write), and a method that changes a list **in place** needs a `var` receiver (`var xs = ..; xs.pop()`),
exactly like `push`. Those in-place methods are built into the checker (a `var` parameter of a heap value is not supported yet,
so they cannot be `impl` methods); everything else returns a new value.

### Lists

| In place (`var` receiver) | |
|---|---|
| `xs.push(x)` | append |
| `xs.pop() -> T?` | remove and return the last element, `none` for an empty list (O(1)) |
| `xs.insert(i, x)` | insert before index `i` (`i == len` appends; O(n)) |
| `xs.remove(i) -> T` | remove and return the element at `i` (traps when `i` is out of range; O(n)) |
| `xs.truncate(n)` / `xs.clear()` | keep the first `n` elements / none |
| `xs.sort()`, `xs.sort_by(key)`, `xs.reverse()` | sort (stable) by the element or by a key, reverse; `sort_by` used to return a new list: that is `sorted_by` now |

| New value | |
|---|---|
| `xs.len()`, `xs.is_empty()`, `xs.first() -> T?`, `xs.last() -> T?` | |
| `xs.slice(lo, hi)` and `xs[lo..hi]` | the elements `lo..hi`, clamped to the list |
| `xs.map(f)`, `xs.filter(keep)`, `xs.fold(init, f)`, `xs.any(p)`, `xs.all(p)`, `xs.first_where(p) -> T?` | |
| `xs.contains(x)`, `xs.index_of(x) -> int` (-1 when missing) | for `int`, `bool`, `string`, enums without payload, `Entity` |
| `xs.sorted()`, `xs.sorted_by(key)`, `xs.reversed()`, `xs.min() -> T?`, `xs.max() -> T?` | `sorted`, `min` and `max` need `int` or `float` elements; the sort is a stable merge sort, the key is computed once per element |
| `xs.sum()` | `0` (or `0.0`) for an empty list |
| `xs.set()` | a `Set` of the distinct elements |
| `xs.join(sep)` | for a list of strings |
| `xs.clone()` | a copy (lists are values, so this only reads better) |

`for (i, x) in xs { .. }` already gives the index; there is no `enumerate()`.

### Strings

A string is UTF-8 text. **`len()` and every index are in bytes**; `slice` never cuts a character in half (the start moves up
and the end moves down to a boundary).

| | |
|---|---|
| `s.len()`, `s.is_empty()` | |
| `s.contains(t)`, `s.starts_with(t)`, `s.ends_with(t)`, `s.index_of(t) -> int` (-1) | |
| `s.slice(lo, hi)` | the bytes `lo..hi` |
| `s.trim()`, `s.trim_start()`, `s.trim_end()`, `s.upper()`, `s.lower()` | |
| `s.split(sep) -> [string]`, `s.replace(from, to)`, `s.repeat(n)` | an empty `sep` gives the whole text |
| `s.chars() -> [string]` | the characters, each as a one-character string |
| `s.parse_int() -> int?`, `s.parse_float() -> float?` | `none` when the text is not a number |
| `s.to_string()` | itself, so that `x.to_string()` reads the same for every type |

### Options and results

`opt.is_some()`, `is_none()`, `unwrap()` (built in), `opt.unwrap_or(d)` (same as `opt ?? d`), `opt.map(f) -> U?`,
`opt.and_then(f) -> U?` (`f` itself gives an option), `opt.ok_or(err) -> Result<T, E>`. A `Result` has `is_ok`, `is_err`, `unwrap`
and `unwrap_or`. `sum([])` is `0`. A missing map key traps with `key "x" not found`.

### Numbers and `to_string`

`int`, `float` and `bool` have `x.to_string()` (the same text as `"{x}"`). The math functions are in `math` (above).

### Interpolation

`"{x}"` shows any of: `int float bool string`, `Entity` (`5v1`), the math structs, lists (`[1, 2]`), maps (`{a: 1}`), sets
(`{1, 2}`), options (`Some(3)`, `none`) and enums (`Mode::Idle`, `Mode::Run(1, 2.5)`, `Mode::Named { n: x }`), each element
shown the same way. A struct (or enum) that has `fn to_string(self) -> string` in an `impl` is shown by it; any other struct is
`E0152` (with that hint). Specs: `"{hp:0.0}"` (decimals), `{n:000}` (zero padded), `{x:.2}`, `{x:8.1}`, `{s:>8}`, `{s:*^9}`, `{n:+}`,
`{n:04}`, `{255:x}` (see `crates/gobo-core/src/check/fmt.rs` for the grammar); a bad spec is one `E0156`.

### The math types

`Vec3` is built into the VM (fast paths for `+ - *`, `dot`, `length`); `Vec2`, `Vec4`, `Quat` and `Color` are structs of the
prelude. All have **literals** (`Vec3 { x: 1.0, y: 2.0, z: 0.0 }`), `Type::new(..)` for the positional form (`Vec3::new(1.0, 2.0, 0.0)`;
the bare call `Vec3(..)` is gone) and these methods: `Vec3`: `zero() one() length() length_squared() dot(o) cross(o) normalize()
distance(o) lerp(o, t)` and the swizzles `v.xy v.xz v.yz` (a `Vec2`); `Vec2`: `new zero add sub scale dot length normalize distance
lerp extend(z)`; `Vec4`: `new dot length lerp xyz`; `Quat`: `identity() from_axis_angle(axis, angle) from_rotation_x/y/z(angle)
mul(o) rotate(v)`; `Color`: `srgb(r, g, b) srgba(..) linear(r, g, b, a) hex(0x6B9B3A) with_alpha(a) lerp(o, t)` and the literal
`#6B9B3A` / `#6B9B3A80` (sRGB hex, converted to linear light at compile time, a constant default for an `export`).

## The prelude (what is in scope without a `use`) since L4g

The language core knows nothing about entities, time, vectors or the editor. What is in scope without a `use` is only:

* **types:** `int float bool string`, `Option` (`T?`), `Result`, `[T]` (list), `Map<K, V>`, `Set<T>`;
* **language intrinsics:** `Some Ok Err none`, `assert assert_eq assert_ne fail`, `print`, and the coroutine structure
  `race` and `all`;
* **methods of the built-in types**, written in Gobo as real `impl` blocks of the prelude and called with method syntax
  (the next section is the reference);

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
| `wait wait_frames next_frame tween tween_from animate` | `use time::{..}` (`yield_frame()` is `next_frame()`; `ease::x` is `Ease::X`; `wait_until { cond }`, `race { .. }` and `all { .. }` are keyword blocks that need no import) |
| the words `component event message resource system behaviour data validate test` and `on hook(..)` | attributes `@component ..`, `@data`, `@validate(T)`, `@test("..")`, `@on(hook)`; `use ecs::{@component, ..}`, `use editor::{@data, ..}` |
| `@range @unit @group @visible_if @was @reload @tool @menu @shortcut @test` | `use editor::{@range, ..}` |

A type is imported by the module that declares it; the check is per file and syntactic like the std modules' rule.
`gobo migrate` adds the lines.

## Iterators (G1)

`xs.iter()` (and `s.iter()` on a string, `m.iter()` on a map, `set.iter()`, `(a..b)`, `(a..=b)`, a `query<..>()`) start an
**`Iter<T>`**: a lazy chain in Rust's style. Nothing runs until a consumer asks, and there is **no list or object per
element**: the checker fuses the source, the adapters and the consumer into one loop.

```gobo
let total = enemies.iter().filter(|e| e.alive).map(|e| e.hp).sum()
let names = players.iter().enumerate().map(|(i, p)| "{i}: {p.name}").collect()   // [string]
for (i, row) in rows.iter().enumerate().skip(1).step_by(2) { .. }                  // a `for` over a chain
let hit = (0..n).find(|i| grid[i] == target)                                      // stops at the first
let near = query<Transform>(with: Enemy).filter(|t| t.translation.y < 1.0).count()
let weak = query<Entity, Hp>().filter(|(_, hp)| hp.v < 5).map(|(e, _)| e).collect()   // rows with several items are tuples
```

| | |
|---|---|
| sources | `xs.iter()`, `string.iter()`, `map.iter()` (`(K, V)` pairs), `set.iter()`, `(a..b)`, `(a..=b)`, and a `query<..>()` (one item per row, a tuple for several; a `for` loops over it directly) |
| adapters | `map filter filter_map enumerate take skip take_while skip_while step_by inspect flat_map chain zip rev` |
| consumers | `collect count sum min max min_by max_by fold any all find first last position for_each`; `collect()` makes a list (or a map/set when the expected type says so) |
| closures | `\|x\|`, and `\|(a, b)\|` for a pair (`enumerate`, `zip`, a map) |

Rules worth knowing:

- A chain you `let`-bind is a **recipe**: its operands are evaluated at the `let`, and every use replays it from the start.
  Bound twice and consumed twice, it runs twice.
- Laziness ends at a function boundary: a chain passed as an argument, returned or stored becomes the list `[T]` (`Iter<T>` in a
  type position *is* `[T]`). A first-class lazy value across calls needs VM support (bead `gobo-zps`).
- `mut` queries are the iterable of a `for` and take only `filter`, `take_while`, `skip` and `take` (guards of the loop);
  anything else after a `mut` query is E0271. `for_each` and `|var t|` on a `mut` query are not supported yet.
- `break` inside a `for` over a `chain`/`flat_map` is E0275; `rev` works after the source or after stateless adapters.
- The eager list methods (`xs.map(..)`, `filter`, `fold`, `any`, `all`, `first_where`, `sorted_by`) stay: list in, list out,
  convenient for a short list. Prefer `.iter()` when you chain two or more, or stop early.
- **Cost** (release, 5 M-element `0..n` filter+map+sum): a hand written `for` loop 9 ns an element, the fused chain 26 ns
  (each closure is still one VM call), the eager list version 30 ns plus a list per step. The chain allocates nothing.
  Inlining literal closures is bead `gobo-29b`.

## Host modules of the game (G1, G2)

The standard modules above are the language's. A game adds its own through the host (`bevy_gobo` does these):
`input` and `state` ([input and states](input-and-states.md)), and, since G2, `scene`, `asset`, `audio`, `camera`, `save` and
`app` ([scenes, assets, audio, camera and save](scenes-assets-audio-camera-save.md)). Each function has a `///` doc in the
generated `host.goboi`, which hover and completion show. Qualify them (`audio::play(..)`); they are not in the prelude.
