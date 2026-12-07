# Gobo L4h: everyday features (report)

Scope: section **B** of the review of 2026-12-07 ([review-2026-12-07.md](review-2026-12-07.md), items B1 to B8) and the small
L4g leftovers (A4, A5, A7, A15, the `after:`/`before:` did-you-mean, the language-server keystroke). The principles: *explicit over
magic; nothing appears from nowhere; one spelling per concept; mutation only through `var`/`mut`; value semantics; one
diagnostic, not a cascade; game-dev ergonomics.* The reference of every method is [guide/std.md](guide/std.md); what changed in the
proposal is *Deviations (L4h)* of [language-proposal.md](language-proposal.md).

## 1. Before and after

```gobo
// before (L4g)                                          // after (L4h)
use math::Vec3                                           use math::Vec3
var spots: [Vec3] = []                                   var spots: [Vec3] = []
for t in query<Transform>(with: Enemy) { spots.push(t.translation) }
if spots.len() == 0 { return }                           if spots.is_empty() { return }
let from = spots[rand::int(0, spots.len() - 1)]          let from = spots[rand::int(0, spots.len() - 1)]
t.translation = Vec3(0.0, t.translation.y, 0.0)          t.translation.x = 0.0                       // or Vec3::new(..) / Vec3 { x: .., y: .., z: .. }
log::info("cleared in {g.elapsed} s")                    log::info("cleared in {g.elapsed:0.0} s, score {g.score:0000}")   // 14.8 s, 0900
```

```gobo
var xs = [5, 3, 9, 1]
let last = xs.pop() ?? -1               // in place, var receiver: 1
xs.insert(1, 7);  xs.remove(0);  xs.sort();  xs.reverse();  xs.clear()
let top = items.sorted_by(|i| i.cost)   // a new list; items.sort_by(..) sorts in place
"a,b,,c".split(",").join("/")           // "a/b//c"
"  Hello ".trim().upper()               // "HELLO"
"42".parse_int() ?? -1                  // 42
opt.unwrap_or(0);  opt.map(|x| x + 1);  opt.and_then(|x| half(x));  opt.ok_or("missing")
print("{v} {[1, 2]} {Some(3)} {e} {mode} {hp:0.0} {n:04} {s:>8} {255:x}")
let a = Vec3 { x: 3.0, y: 0.0, z: 4.0 };  a.normalize();  a.cross(b);  a.xz;  Quat::from_rotation_y(1.2).rotate(a)
let tint = #6B9B3A                      // Color (sRGB hex -> linear), a constant `export` default
```

## 2. What was built, per item

| Item | Status | How |
|---|---|---|
| **B1** list methods | done | `pop insert remove clear truncate sort sort_by reverse` in place (built into the checker over one new VM op `ListTrunc`; see section 3), `first last is_empty slice xs[lo..hi] sorted sorted_by reversed min max join clone` in the prelude; no `enumerate` (`for (i, x) in xs` is the index: decision) |
| **B2** strings | done | `contains starts_with ends_with index_of slice trim trim_start trim_end upper lower split replace repeat chars parse_int parse_float to_string is_empty`; **byte indices** (decision: the VM's strings are UTF-8 `Box<str>`; `len()` is bytes, `slice` never cuts a character, `chars()` is the character view); eight VM ops, the rest is Gobo |
| **B3** `sum([])` | done | `var acc: T = 0` in `impl<T: Num> [T]` (an int literal is a `float` where `T` is) |
| **B4** interpolation | done | format specs (the proposal's `{hp:0.0}` pattern and Rust-style `{x:.2}`, width, fill, alignment, `+`, `0`, `x X b o`), one diagnostic for a bad spec (`E0156`); Display for `Entity` (`5v1`), the math structs, lists, maps, sets, options, enums (recursively); `to_string` in an `impl` for any struct; the filtered `print`/`log::*` path is untouched (the level gate jumps over the argument) |
| **B5** math types | done | `Vec3` stays built into the VM (the fast paths are what B1 measures) and gets a **literal**, **`Vec3::new`** as the one positional spelling (decision: the bare `Vec3(..)` call is `E0113`, migrated), methods, swizzles `.xy .xz .yz`; `Vec2 Vec4 Quat Color` get `new`, `lerp`, `Quat::identity/from_rotation_y/..`, `Color::srgb/hex/..`; **`#hex` colour literals implemented** (decision: not removed from the proposal; a constant, so a valid `export` default); `dot(a, b)`/`length(v)` free functions are the methods |
| **B6** `Option` | done | `unwrap_or map and_then ok_or` |
| **B7** missing key | done | `key "x" not found` (a `fail` with the key's Display) |
| **B8** diagnostics | done | a closure whose body has an error no longer cascades into "cannot infer the type parameter"; `E0152` says what to write (`impl T { fn to_string(self) -> string { .. } }`) |
| **A4** `impl<T> [T]` | done | the parser takes `impl<T: Bound> Type`; the method table is keyed `[]`, `?`, `string`, `Vec3`, `Map`, `Set`, `int`, `float`, `bool`; the in-place methods are the exception (E0126) |
| **A5** float methods | done: **the function is the one form** | `math::abs/sqrt/min/max` (generic over ints and floats); `x.abs()` etc. are `E0114` with the hint and, in a file, `E0261` with the migration |
| **A7** `animate`, `ease::x` | done | `use time::animate`; `Ease::X` is the only spelling (`ease::x` is migrated) |
| **A11** `spawn(Ship { speed: 12.0 }, ..)` | deferred (bead) | see section 6 |
| **A15** one frame API | done | `wait_frames(n)` and `next_frame()` (one frame, returns `dt`); `yield_frame()` migrated; `Timer.finished` was already one |
| `remove_res` | deferred (bead) | see section 6 |
| `after:`/`before:` did-you-mean | done | `E0268`, after the checker, against the systems (behaviours) of the linked program |
| LSP keystroke regression | see section 4 | |

## 3. The mechanisms worth knowing

* **`impl<T> [T]` and lazy prelude methods.** The prelude's methods are parsed once and kept in a static table
  (`check::generic::prelude_generics`), named `Type::method` with the impl's type parameters merged in; a method with no type
  parameters of its own gets a hidden one (`$lazy`), so it is checked and compiled **only where it is called**. A program that calls
  nothing carries nothing of them (the VM leak tests, which count objects, would see a string pool otherwise), and compiling does not
  clone the prelude's bodies: `with_prelude` only clones the structs, enums and plain functions. This also **made compiling faster**
  than at L4g (section 4).
* **In-place list methods.** A `var` parameter of a heap value is `E0126` (the call convention copies prim words back), so `pop`,
  `insert`, `remove`, `clear`, `truncate`, `sort`, `sort_by` and `reverse` cannot be `impl` methods. The checker builds them from HIR
  over the receiver's place: `ListPush`, the new `ListTrunc` (one op, both list kinds, releases the dropped elements of an object
  list), indexed reads and writes, and for the sorts `xs = xs.sorted_by(..)`. `pop` is O(1), `remove` and `insert` shift element by
  element. Lifting `E0126` (a move-in, move-out call convention for heap `var` parameters) would let these be ordinary `impl` methods
  (bead).
* **`var` parameters in generic functions** now work for non-heap values (`Timer::tick` is a prelude method and is instantiated
  lazily), written back through the place like any other.
* **Strings.** Eight ops (`StrFind StrSlice StrByte StrMap StrParse StrFixed StrPad StrRadix`), reached from the prelude through
  `str__*` names that the checker turns into one HIR node (`StrOp`); everything else (`split`, `replace`, `chars`, `join`, ..) is Gobo
  over them.
* **Interpolation.** The lexer makes the text after a top-level `:` of an interpolation one token (`FmtSpec`; it counts the
  parentheses so `{f(a: 1)}` is not a spec); the parser keeps it in the node; the checker (`check/fmt.rs`) parses it once and lowers a
  piece to `ToStr`/`StrFixed`/`StrRadix`, then `StrPad`. Compound values go through generic prelude functions (`fmt__list<T>` shows
  every element the same way), enums through a generated `match`.
* **Math.** `Vec3 { x: .., y: .., z: .. }` and `Vec3::new` both become the existing `Vec3New` intrinsic; the fast paths (`V3Add`,
  `V3MulS`, `V3Dot`, `V3Len`) are untouched; `#hex` is a lexer token lowered to a `Color { .. }` literal.
* **Migration.** `gobo migrate` (and the `E0261` quick fix) rewrites `Vec3(..)`, `x.abs()` / `x.sqrt()` / `a.min(b)` / `a.max(b)`,
  `dot(a, b)` / `length(v)`, `ease::x`, `yield_frame()` and the free `sort_by(xs, key)` (now `xs.sorted_by(key)`).

## 4. Numbers

Same machine, quiet, the L4g tree (commit `64294c3`, built in a scratch directory) against this tree, one run after the other
(`cargo bench -p gobo-bench`, min of the runs; the new `vectors` bench is in `crates/gobo-bench/benches/vectors.rs`, with a
feature `l4g` that spells the same program the L4g way):

| | L4g | L4h |
|---|---|---|
| fib(30), match / threaded | 26.13 / 17.67 ms (Lua 5.4: 22.0 ms) | 27.32 / 17.21 ms (Lua 5.4: 22.0 ms) |
| n-body unrolled, threaded | 49.5 ms | 51.4 ms |
| n-body arrays, threaded | 128.9 ms | 127.3 ms |
| B1 `pure_update` threaded / match, bulk 10k | 0.052 / 0.091 ms | 0.052 / 0.088 ms |
| B1 `read_update` threaded / match | 0.082 / 0.128 ms | 0.082 / 0.122 ms |
| B1 `empty_update` threaded | 0.038 ms | 0.038 ms |
| vector micro bench (2,000,000 iterations of `p + v * dt`, `dot`, `length`, `Vec3::new`), match / threaded | 48.8 / 45.1 ms | 47.5 / 45.4 ms |
| compiling a small program (`compile_source`, per call) | 0.207 ms | **0.146 ms** (the prelude's methods are not cloned any more) |
| `mutated_sources_never_panic` (60,000 compiles) | 84 s | 62 s |
| language server keystroke, 2,000 lines / 8 files, p50 | 5.00 / 6.39 ms | 5.18 / 6.16 ms |

No regression beyond noise: nothing on the runtime path changed (the new ops are used only by the new methods; `Vec3` is the
same intrinsic and the same `V3*` ops).

**Language server.** The 3.6 ms of L4a and the 4.8 ms of L4g are not what this machine gives today (5.0 ms for the L4g tree), so the
comparison that matters is L4g against L4h: parity. A `sample` profile of 1,500 keystrokes (`LAT_ITERS` loop on the latency test)
says where the 5 ms go: `ecs::desugar` 23% of the flush (it clones and walks the whole module), the checker 22%, `resolve::index`
24%, the incremental reparse and the drop of the previous analysis 30%, `with_prelude` 7%. The prelude's growth (about 80 new methods)
would have cost a visible share of that; keeping the methods in a static table is what kept the number flat. Fix ideas are in bead
`gobo-i2v.146`.

**CI.** The full `scripts/ci.sh` (fmt, clippy `-D warnings`, the isolation check, tests on the host and `x86_64-apple-darwin`, `bevy_gobo`,
the language server, the debugger, the nine fuzz targets for 20 s each) ended with `gate passed`.

## 5. Volley

`gobo migrate scripts` rewrote `Vec3(` to `Vec3::new(`; by hand: `spots.is_empty()`, component writes
(`t.translation.x = x` instead of copying the vector), and formatted logs (`{g.elapsed:0.0} s`, `score {g.score:0000}`).
`scripts/*.gobo` 305 lines (as at L4g), Rust unchanged. `cargo build --release`; `gobo check scripts` 0 errors;
`VOLLEY_AUTOPLAY=1 VOLLEY_EXIT_AFTER=30` clears the formation (20.3 s, score 1200) and restarts; hot reload (`base_speed()`
edited while it ran) reaches the Director; `docs/img/volley-1.png` refreshed; "After L4h" in `docs/findings.md`.

## 6. Not done, and why (label `l4h-followup`)

* **A11, `spawn(Ship { speed: 12.0 }, ..)`.** The behaviour is attached after the stage by the host (`add_behaviour(e, name, ron)`);
  the script only sends `OP_ATTACH` with a type index. The literal needs the export values to travel: either an `OP_ATTACH_WITH`
  whose payload is the literal's flattened fields, decoded by the host through the schema (`Value`s for `set_behaviour_field`), or a
  RON text built in the script. Both change `bevy_gobo`'s command channel and its tests; not started.
* **`remove_res<R>()`.** A script `resource` always exists (declared with defaults, restored by `insert_res`), so removing it needs
  an optional-resource design first (`res<R>()` returning `R?`, or reset to default). Not started.
* **Heap `var` parameters (E0126)** would turn the in-place list methods into plain `impl` methods.
* **`xs[i..]` and `xs[..j]`** open-ended slices; `sort` of strings (needs `Ord` for `string`).
* The generic host-function mechanism (`.117`), still the later session.

## 7. Notes for the next session

* The prelude is now two texts: `PRELUDE` in `lib.rs` (structs, enums, plain functions: cloned into every compile) and
  `prelude_methods.gobo` (generic functions and `impl` blocks: a static table, instantiated where called). A plain function added
  to the second file is silently lazy; to keep a function in every program put it in the first.
* `str__*` and `fmt__*` are internal names; a user can call them, nothing hides them from completion except the `__` filter.
* A bulk `gobo migrate` over `crates/*/tests` rewrites intentionally old fixtures (see the L4g notes); this session used a targeted
  `perl` for `Vec3(` and migrated three `.gobo` fixtures by hand.
