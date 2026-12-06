# Gobo L1b: report

> Session **L1b** of the roadmap ([language-proposal.md §15](language-proposal.md#15-roadmap), epic `gobo-i2v`), on top of L1 ([language-l1.md](language-l1.md)). It finishes "Gobo Lite": the language features the Studio needs before behaviours and the ECS (L2).
> What changed in the design is in *Deviations (L1b)* at the end of the proposal. Everything below was measured or tested; where it was not, the text says so.

## 0. Verdicts

| # | Item (bead) | Result |
|---|---|---|
| 1 | Enums, `match`, `Result` and `?`, tuples (`.25`) | **Done**: payload-free enums (one slot), enums with payloads (heap objects), `match` with exhaustiveness and unreachable-arm errors that name the missing case, `Result<T, E>` with `?` (also on options), tuples (`t.0`, patterns, places) |
| 2 | Type table completeness (`.29`) | **Done except** the table that tolerates syntax errors and the packed `Vec2/Vec4/Quat/Color`: enums with variants, docs and `@was`, `@enum_names`, tuples, `Map`, `Set`, `Entity`, `Curve`, `Gradient`, condition trees for `@visible_if` / `@enabled_if` (evaluated with no VM), the `@on_edit` hook reference, `.data.ron` read and write for all of them (format version 2) |
| 3 | Closures, `Map`/`Set`, generics, traits (`.26`) | **Done** for part 1: closures (capture by value), insertion-ordered copy-on-write `Map<K, V>` and `Set<T>`, monomorphized generic functions, `impl` blocks, traits with static bounds. Deferred with reasons: §6 |
| 4 | Host binding (`.11`, `.28`) | **Done except** handle/resource modes, `CallCtx` re-entrancy, `Suspend`, the `gobo` facade crate and a derive for typed structs: host functions take and return strings, lists, options, structs, `data` and enums; module namespaces and `use`; the `.goboi` file |
| 5 | Formatter and `gobo test` (`.27`) | **Done**: `gobo fmt` (lossless, idempotent, comments kept; `--check`), `gobo test` (`test "..." { }` blocks and `@test` functions, `assert`, `assert_eq`, `assert_ne`, `fail`, exit codes, a JUnit file) |
| 6 | Robustness (`.30`, `.31`, `.32`) | `.30` **done** (per-VM heap byte budget, leaked cycles charged to later calls); `.31` **done in effect, not by construction** (nesting limit 64 to 256 with segmented stacks; the passes are still recursive); `.32` **partly** (rc locals released at block exit; last-use liveness not done) |
| 7 | Housekeeping | Benchmarks: every gate holds (§3). The `fib` match-dispatch regression was **investigated and not fixed** (§5) |

## 1. What was built, in the order of the scope

### 1.1 Enums, `match`, `Result`, tuples (`.25`)

```gobo
enum Mood { Idle, Chasing(target: Entity), Searching { last_seen: Vec3 } }

fn describe(m: Mood) -> string {
    match m {
        Mood::Idle => "idle",
        Mood::Chasing(e) if e == player => "chasing you",
        Mood::Chasing(_) => "chasing",
        Mood::Searching { last_seen, .. } => "searching near {last_seen.x}",
    }
}

fn load(path: string) -> Result<string, string> {
    let text = read(path)?          // Err(e) returns Err(e) from this function
    Ok(text)
}
```

- **Representation.** An enum without payloads is `Prim(1)`: the variant number, so `==`, `as int` and `match` on it are plain integer ops. An enum with payloads is an **rc object** of the existing struct kind: prim word 0 is the tag, rc fields in the rc words, prim fields after the tag (`ObjGetP 0` reads the tag whatever the variant). Nothing new in the VM, COW or the iterative drop: `enum Expr { Num(int), Add(Expr, Expr) }` builds and frees a deep tree. Tuples are anonymous structs (`StructInfo.tuple`, fields `0`, `1`), so places, COW, `match` and host crossing came for free.
- **`match`** compiles to arms tried in order (a pattern test jumps to the next arm on failure, then bindings, then the guard). Patterns: `_`, bindings, int / bool / string literals, `lo..=hi`, `A | B` (no bindings), `Enum::Variant(p, ..)`, `Variant { field, f: p, .. }`, `Some(p)` / `none`, `Ok(p)` / `Err(p)`, tuples, structs. **Exhaustiveness and unreachable arms** use Maranget's matrix algorithm (`exhaust.rs`) with a step budget; the error names the case (`non-exhaustive match: Mood::Searching is not covered`, `(false, false)`, `S::B(false)`).
- **`Result<T, E>`** is a built-in enum instance (variants `Ok`, `Err`) and an **allocation per value** (a deviation from "inline, no allocation", §7). `?` is desugared by the checker into a `match` that returns early: `Err(e)` needs the same error type (no implicit conversion), an option needs a function that returns an option. Methods: `is_ok`, `is_err`, `unwrap` (traps `ErrUnwrap`), `unwrap_or`.
- `if let` takes any pattern (`Some(x)` keeps its fast path, so `binary-trees` is unchanged).

### 1.2 The type table (`.29`)

`gobo schema` now prints format **version 2**. Additions, with a trimmed example:

```gobo
/// How the door reacts.
enum Mode { Closed, /// Open by this many degrees.
            Open(float), @was("Jammed") Stuck { reason: string, since: int } }
data Door {
    export mode: Mode = Mode::Closed
    @visible_if(mode == Mode::Closed) export locked: bool = false
    @enabled_if(locked and speed > 1.0) export code: string? = none
    @on_edit(snap) export angle: float = 90.0
    @enum_names("Low", "Medium", "High") export quality: int = 1
    export pair: (int, string) = (1, "one")
    export owner: Entity
    export fade: Curve = Curve { keys: [CurveKey { t: 0.0, value: 0.0 }] }
}
```

```ron
(
    version: 2, module: "door",
    types: [ Data( name: "Door", ..., fields: [
        ( name: "mode", ty: Enum("Mode"), default: Closed, export: true, attrs: (), doc: "" ),
        ( name: "locked", ty: Bool, default: false, export: true,
          attrs: (visible_if: Cmp(Eq, Field("mode"), Variant("Mode", "Closed"))), doc: "" ),
        ( name: "angle", ty: Float, default: 90.0, export: true, attrs: (on_edit: "snap"), doc: "" ),
        ( name: "quality", ty: Int, default: 1, export: true, attrs: (enum_names: ["Low", "Medium", "High"]), doc: "" ),
        ( name: "pair", ty: Tuple([Int, String]), default: (1, "one"), export: true, attrs: (), doc: "" ),
        ( name: "owner", ty: Entity, export: true, attrs: (), doc: "" ),
        ( name: "fade", ty: Curve, default: Curve(keys: [(0.0, 0.0)]), export: true, attrs: (), doc: "" ) ] ) ],
    enums: [ ( name: "Mode", doc: "How the door reacts.", variants: [
        ( name: "Closed", doc: "", was: None, named: false, fields: [] ),
        ( name: "Open", doc: "Open by this many degrees.", was: None, named: false, fields: [("0", Float)] ),
        ( name: "Stuck", doc: "", was: Some("Jammed"), named: true,
          fields: [("reason", String), ("since", Int)] ) ] ) ],
    fns: [ ... ],
)
```

- **Conditions** (`Cond`: literals, `Field`, `Variant`, `Not`, `And`, `Or`, `Cmp`, `IsSome`) are checked against the type's own fields (`E0167`), and `TypeTable::eval_cond(cond, instance)` evaluates them **with no VM** (test: a door's `locked` hides while it is open).
- **`.data.ron`**: `Variant`, `Variant(1.0)`, `Variant(field: 1.0)`, tuples `(a, b)`, maps `{ "k": v }` **sorted by key on write**, sets `[..]`, `Ref("door.hinge")` for `Entity`, `Curve(keys: [..])`, `Gradient(stops: [..])`. A renamed variant still loads through its `@was` name and is written with the new one. Unknown variants list the right ones.
- `Curve` and `Gradient` are prelude structs the table reports as builtin types; `Entity` is a handle type (one prim slot).
- Values cross the host boundary for all of these (`Vm::call_values`), so validators run on instances that hold enums, tuples, maps, curves.

### 1.3 Closures, `Map`/`Set`, generics, traits (`.26` part 1)

```gobo
let base = 100
let f = |x: int| x * 2 + base               // `base` is copied when the closure is created
let doubled = xs.map(|x| x * 2).filter(|x| x > 6)
let total = xs.fold(0, |a, x| a + x)
let order = items.sort_by(|i| i.cost)

struct Rect { w: int, h: int }
impl Rect { fn area(self) -> int { self.w * self.h }
            fn square(n: int) -> Rect { Rect { w: n, h: n } } }
trait Describe { fn describe(self) -> string
                 fn twice(self) -> string { "{self.describe()}{self.describe()}" } }
impl Describe for Rect { fn describe(self) -> string { "r{self.area()}" } }
fn show<T: Describe>(x: T) -> string { x.twice() }

var tally: Map<string, int> = {}
tally["a"] += 1
for (k, v) in tally { ... }                  // insertion order, always
let uniq = set([5, 5, 6])                    // Set<int>
```

- **Closures** are objects (the function id plus the captured values, copied at creation); the body is a function whose first parameter is that object. A closure value is called through its type `fn(A, B) -> R`; the new op `CallClosure` **checks the callee's signature at run time** (an indirect call through a typed table: `language-l1.md` §8's AOT rule). Capture is by value only: assigning to a captured `var` is an error that says why (`E0199`). Closures live in lists, struct fields and return values (a closure never needs a cell because it never shares a variable). The non-escaping/escaping distinction of the proposal is moot under capture by value; **capture by cell for an escaping `var`** is deferred (§6).
- **Generics are monomorphized in the checker**: a call infers the type arguments (closure arguments last, so their parameter types come from the arguments before them; the expected result type fixes `[]` and `none`), then the body is checked once per distinct list of type arguments. A generic call is an ordinary call: no vtable, no dictionary, no shape-dependent op. Instances are limited to 2,048 per module.
- **Traits** are named method sets; `impl Trait for Type` registers `Type::method` functions, defaults are copied into each impl, and a bound `T: Show` is checked **at the call site** against the impls (`E0197` says what to add). Built-in traits satisfied structurally: `Eq`, `Ord`, `Hash`, `Num`. Method syntax resolves `Type::method(x)`, then a generic or free function whose first parameter takes the receiver (so `xs.map(..)` is `map(xs, ..)`), then a closure stored in a field.
- **The prelude grew**: `map`, `filter`, `fold`, `any`, `all`, `contains`, `index_of`, `sum`, `reversed`, `range`, `sort_by` (stable insertion sort), `first_where`, `set`, all ordinary generic Gobo. A user function with the same name shadows them.
- **`Map` and `Set`** are a new object kind: parallel `keys` / `vals` vectors in **insertion order** plus a hash index, copy-on-write, accounted against the heap budget. Keys are `int`, `bool`, `string`, payload-free enums, `Entity`, `Asset<..>` (the `Hash` trait). Eighteen typed ops (`MapSetPP` to `MapValues`, `SetAddP`, ...), one word per key and value: a value wider than a slot (`Vec3`, a flat struct, `int?`) is **boxed by the compiler** in an ordinary heap object. Removal is O(n) (the order is kept). `m[k]` of a missing key traps (`NoneUnwrap`); `m.get(k)` returns `V?`.

### 1.4 Host binding (`.11`, `.28`)

A host describes its API in **`.goboi` text**: a `module` header, body-less `fn` declarations, and shared `struct` / `data` / `enum` declarations. The macro generates it from the Rust signatures (`Engine::goboi()`, `Module::goboi()`); a function that takes `Value` (a struct or enum) carries its Gobo signature in `#[gobo(sig = "...")]`.

```rust
#[gobo_host::module(name = "game", ctx = Game)]
impl GameApi {
    pub fn add_score(ctx: &mut Game, n: i64) -> i64 { .. }                 // raw: numbers only, a few ns
    pub fn join(_: &Game, parts: Vec<String>, sep: String) -> String { .. } // values: strings and lists
    #[gobo(sig = "(at: Vec3, team: Team) -> Hit")]
    pub fn spawn(ctx: &mut Game, at: Vec3, team: Value) -> Value { .. }    // a struct and an enum
    pub fn load(_: &Game, path: String) -> Result<String, String> { .. }   // Err(e) traps with e as the message
}
let engine = Engine::<Game>::new().interface("enum Team { Red, Blue }\nstruct Hit { entity: int, label: string }")
    .module(GameApi::module()).module(AudioApi::module());
```

```text
# engine.goboi(): the interface scripts are compiled against (and an editor reads for completion)
enum Team { Red, Blue }
struct Hit { entity: int, label: string }
module game
fn add_score(n: int) -> int
fn join(parts: [string], sep: string) -> string
fn spawn(at: Vec3, team: Team) -> Hit
fn load(path: string) -> string
module audio
fn log(message: string)
```

- **Two paths.** A function whose types are `i64`, `f64`, `bool`, `Vec3`, `()` gets the **raw** trampoline (unchanged: 0.5 to 4.8 ns from Gobo to Rust). Any other signature gets the **value** trampoline: the VM decodes the arguments by the program's types (`Value`), calls, and encodes the result. The raw call pays one extra check of a per-function flag.
- **Namespaces.** `game::play(..)` always works; a bare name works when it is unique across modules (so L0 code keeps working) or imported (`use audio::log`); two modules with the same name make a bare call an error that lists both (`E0211`).
- **Errors have a message.** `Err(e)` from a value-mode function traps with `e.to_string()` (`ScriptError.message`, in `Display` and the rendered backtrace). A raw function returning `Result` still traps without one.
- A script function can be called with whole values and the host context: `Runtime::call_values(&mut ctx, func, &[Value])`.

### 1.5 `gobo fmt` and `gobo test` (`.27`)

- **`gobo fmt`** works on the lossless tree and rewrites **only whitespace**: spacing between tokens (context-aware: generics, unary minus, closure pipes, `?`, ranges, interpolations), four-space indentation by the lines on which delimiters are open, one level more after a line that ends in an infix operator, runs of blank lines collapsed to one, trailing whitespace, the final newline. Every token and comment is kept and the result is **checked before it is returned** (same tokens in the same order, else an error); it is a **fixed point** (`fmt(fmt(x)) == fmt(x)`), tested on the corpus, on the prelude and fuzzed. A file with syntax errors is refused. `--check` lists the files that would change (exit 1); the Studio can call `gobo_syntax::fmt::format`.
- **`gobo test FILE [FILTER] [--junit PATH]`** runs `test "name" { .. }` blocks and `@test fn`s, each in a fresh VM, with generous fuel. `assert(cond[, message])`, `assert_eq(a, b)` (prints both sides), `assert_ne`, `fail(message)`. A trap is a failure too, with its location. Output is one line per test, the failures explained with `at file:line:col`, a summary, the exit code, and a JUnit file for CI.

### 1.6 Robustness

- **Heap budget (`.30`).** `Limits.heap_bytes` (default 256 MiB): every object, list word, string byte and map entry is charged (approximately), freed bytes are returned, and the op that crosses the ceiling traps `OutOfMemory` and unwinds everything (tests: a list, a string doubling and nested lists in a 1 MiB budget all trap and leak nothing). **Cycle containment:** only hand-written bytecode can build a reference cycle (the compiler's values are acyclic: COW clones before it shares); bytes a call leaves behind are charged against that VM's later calls, so a leaking program runs out of budget after at most about one budget of leaked memory (test with a hand-built self-referencing object).
- **Nesting limit 64 to 256 (`.31`).** The parser, lowering, checker and compiler hop to a fresh stack segment every 24 nesting levels (`gobo_syntax::stack::segmented`: a scoped thread with its own stack), so the native stack of any segment is bounded. Programs nested 80 constructs deep (about 240 levels) compile and run on a **256 KiB** stack in release and 1 MiB in debug. This removes the reason for the limit; it does **not** make the passes iterative (§6).
- **rc locals at block exit (`.32`).** A block releases the heap values of its `let`s when it ends (and after producing its value), so a dead local no longer holds an object until the register is reused or the frame returns. Liveness-based release at the last use is not done (§6).

## 2. Method and machine

Apple M4 Pro, macOS 15.7, `rustc 1.99.0`. Benchmarks: release (`opt-level = 3`, fat LTO, `codegen-units = 1`, `panic = "abort"`), `CARGO_INCREMENTAL=0`, min of the runs, Lua 5.4 through `mlua` (vendored), the same harness as L0 and L1. Tests: debug and release on the host, release on `x86_64-apple-darwin` under Rosetta (no real x86_64 hardware: bead `.33`), the rowan differential test, libFuzzer on nightly.

## 3. Numbers against Lua 5.4

| Benchmark | Gobo match | Gobo threaded | Lua 5.4 | match / Lua | threaded / Lua | Gate | L1 (threaded / Lua) |
|---|---:|---:|---:|---:|---:|---|---:|
| `fib(30)` | 25.3 ms | 17.9 ms | 21.6 ms | 1.17x | **0.83x** | <= 2x | 0.76x |
| `fib(35)` | 281.8 ms | 193.9 ms | 245.3 ms | 1.15x | **0.79x** | <= 2x | n/a |
| `nbody` unrolled (struct locals) x200000 | 65.0 ms | 51.9 ms | 207.7 ms | 0.31x | **0.25x** | <= 2x | 0.24x |
| `nbody` arrays (lists, loops) x200000 | 172.1 ms | 126.4 ms | 234.6 ms | 0.73x | **0.54x** | <= 2x | 0.55x |
| `binary-trees` n = 12 | 47.4 ms | 38.7 ms | 61.4 ms | 0.77x | **0.63x** | <= 1.3x | 0.63x |
| `binary-trees` n = 14 | 224.8 ms | 202.4 ms | 323.7 ms | 0.69x | **0.63x** | <= 1.3x | 0.60x |
| `binary-trees` n = 16 | 1014.8 ms | 892.3 ms | 1452.8 ms | 0.70x | **0.61x** | <= 1.3x | 0.61x |

(`binary-trees` allocates 0.67M, 3.2M and 15.0M nodes. Run-to-run noise on this machine is about 10%: Lua's own `binary-trees` n = 14 moved from 293 ms in the L1 report to 324 ms today, so the ratios are the comparable figures.) Other gates: B1, 10,000 behaviours in one bulk call, **0.036 to 0.123 ms** (gate 1.0 ms); host call Gobo to Rust **0.5 to 4.8 ns** and Rust to Gobo **11.2 to 17.4 ns** (gate < 80 ns); an idle VM **7.4 KiB** (gate 32 KiB; L1: 6.6 KiB, the new fields); the front end **711k to 810k lines/s** (L1: 876k; the prelude is larger and the walks now carry a depth counter), about 4x over the 200k target.

## 4. Tests and fuzzing

- **149 tests** pass in release on the host (L1: 87), and the same **149 on `x86_64-apple-darwin` under Rosetta**, including the **tail-call guard** (`threaded_dispatch_does_not_grow_the_native_stack`, 50 M iterations and a 3,000-deep recursion), and the suite passes in debug too. The rowan differential test (2 tests, flat tree against rowan) covers a new corpus file, `crates/gobo-syntax/tests/corpus/l1b.gobo`, with every new construct. `scripts/ci.sh` is green end to end (fmt, `clippy -D warnings`, the isolation check, host and x86_64 tests, the differential test, the fuzz smoke run).
- New test files: `enums.rs` (13 tests: payload-free and payload enums, `match` on ints, strings, bools, ranges, options and tuples, recursive enums, `Result`, `?`, the diagnostics), `schema_enums.rs` (7: the table with variants, `@was`, conditions evaluated with no VM, `.data.ron` round trips, validators on instances with enums), `generics.rs` (13: closures, the prelude helpers, monomorphization, `impl`, traits, the diagnostics), `collections.rs` (8: `Map`/`Set`, order, COW, boxed values, host crossing), `binding.rs` in `gobo-host` (6), `fmt.rs` in `gobo-syntax` (9), three heap-budget tests in `heap.rs`, two CLI tests (`gobo fmt`, `gobo test`), and the nesting test in `fuzz.rs`. Every run program is checked under both dispatchers with **leak accounting** (`live_objects` returns to its start).
- **Deterministic fuzzing** (in the normal suite): 60,000 mutated sources (the seeds now include a program with every new construct and 20 new mutation tokens), 20,000 random byte strings, structured deep inputs at 10 to 20,000 levels for 8 new constructs (nested `match`, closures, tuples, maps, `?`, function types, patterns, enum payloads) on a 1 MiB stack, and 60,000 random bytecode programs whose operands now include the 18 map ops, `CallClosure` and `Panic` (verified or rejected, never a crash, no leak).
- **libFuzzer on nightly, six targets** (`parse`, `pipeline`, `verify`, `ron`, and the new `fmt` and `interface`; the `ron` schema now has enums, tuples, maps, sets, `Entity`, `Curve`, `Gradient`). The CI smoke run (21 s each) executed 128k, 86k, 736k, 1.37M, 130k and 79k inputs; longer runs of 40 to 60 s executed 382k (`parse`), 293k (`pipeline`), 2.28M (`verify`), 3.2M (`ron`), 847k (`fmt`) and 171k (`interface`) inputs. **No crash and no artifact.**
- **What testing found this session**: the `verify` fuzz target no longer compiled after `Limits` grew (found by running it, fixed); the grammar growth pushed the parser's and lowering's recursion frames past a 2 MiB debug stack (`deep_nesting_is_rejected_not_crashed` overflowed; fixed by outlining the large arms, then replaced by segmented stacks); a prelude generic called `sum` shadowed a user function `sum` (the enum tests caught it; user functions now shadow prelude generics); the rowan differential test no longer compiled against the new typed layer and `ci.sh` only warned (fixed; the test now covers the new syntax).

## 5. The `fib` regression under `match` dispatch (investigated, not fixed)

L1 measured `fib(30)` at 24.5 ms under the `loop { match }` dispatcher against 22.0 ms in L0 (11% slower); it is 25.3 ms today. What was checked: `gobo disasm` (new) shows `fib` compiles to **nine instructions identical to L0's**, so the compiler is not the cause. The suspect of the L1 report (the rc ops inlined into the one big `match`) was tested by moving every rc op behind one `#[inline(never)]` call: `fib(30)` did **not** improve (26.2 ms) and the list-heavy `nbody` arrays got 37% slower (236 ms against 172 ms), so the change was reverted. The remaining explanation is the register allocation of the single large `run` function as arms were added (L1b adds `CallClosure`, `Panic`, 18 map ops). It is not cheap to fix without a profiler on this machine; the default release dispatcher (`threaded`) is unaffected (17.9 ms, 0.83x Lua, L0: 17.4 ms) and the gate is a factor of two. Filed as a follow-up (§9).

## 6. Not done, and why

| Item | Why it is deferred | Where |
|---|---|---|
| `while let`, `let .. else`, `let (a, b) = ..`, `break`, `continue`, `loop` | not asked for in this session's scope; `for`, `match` and `if let` cover the Studio's scripts; each needs a parser, checker and compiler change of its own | L2 (file `break` / `continue` first) |
| Generic structs and enums (`struct Pair<A, B>`), generic methods, trait generics, associated types | the std needs generic **functions** and built-in `Map`/`Set`/`Result`; user generic types need an instance table with layout per instance | later `.26` follow-up |
| Capture by cell for an escaping `var` (`UpvalueCell`) | capture by value covers every closure the Studio's examples write; sharing a mutable variable between a closure and its creator is a semantic decision (a reference, or a `Cell` type) | follow-up |
| Trait objects (`dyn`) | by design: AOT note, resolve by monomorphization | not planned |
| `Map` iteration with `for k in m`, `values()` of wide values, `m[a][b] = v` | `for (k, v) in m` and `.keys()` exist; the others need more path ops | follow-up |
| Handle and resource crossing modes, `CallCtx` re-entrancy, `Suspend`, the `gobo` facade crate | they belong with `bevy_gobo` (L2) and coroutines (L3); the value path covers every type the Studio exchanges | `.28` stays open, for L2 |
| A derive for typed Rust structs (`#[derive(GoboData)]`) | structs cross through `Value` (`Value::strukt`, `.field()`); the derive is mechanical but large | L2 |
| A type table for a file with syntax errors | the editor keeps the last good table; a tolerant parse is L4a's incremental analysis | `.29` follow-up |
| Packed `Vec2`/`Vec4`/`Quat`/`Color`, the Euler form of `Quat` | prelude structs of floats work and the table reports them as builtins; packing is a layout change with no Studio need yet | `.29` follow-up |
| Last-use liveness for rc locals (`.32`) | block-exit release is contained and safe; a last-use pass needs liveness over branches and loops, and the refcount elision it enables is a separate project | `.32` stays open |
| Making lowering, checking and compiling iterative (`.31`) | segmented stacks remove the reason (stack safety) at a fraction of the risk; the passes are written recursively and a rewrite buys nothing the Studio needs | `.31` stays open at P4 |
| The `fib` regression under `match` (§5) | needs a profiler | follow-up |
| x86_64 timings | no real hardware (`.33`) | unchanged |
| `spikes/bevy` | it is outside the workspace and uses the L0 host macro; it was not rebuilt this session (its `Limits` literal needs `heap_bytes`) | L2 starts from it |

## 7. Honest limits

- `Result` and payload enums allocate one object per value (even `Ok(5)` and a payload-free variant of a payload enum): not measured separately, and the cheapest next step is a niche encoding for `Result<T, E>` with prim `T` and `E`.
- `match` tests arms in order (no decision tree): an enum with many variants costs a few compares per match.
- A host raw function cannot give an error message (it traps with `Trap::Host`); use a value-mode function.
- A value-mode host call allocates (`Value`s are built and dropped): a few hundred nanoseconds. Hot numeric functions must stay raw.
- Generic instance names (`map<int, string>`) appear in backtraces; closures are `closure#N`.
- The stack segments use OS threads: a program nested deeper than 24 levels spawns a thread per 24 further levels during compilation (and nowhere at run time).
- Only structs and enums declared in a module take methods (`impl int` is an error); the std's helpers are generic functions used with method syntax instead.
- `Map` removal is O(n); the hash index is rebuilt.
- A tuple of one element and a trailing comma `(a,)` are not syntax; `>=` right after a closing type argument (`Map<K, V>= ..`) lexes as `>=` (write a space).
- The nesting limit counts levels, and a block or a match costs two or three of them: about 85 to 128 nested constructs fit.

## 8. AOT-friendliness (`gobo-i2v.22`, `gobo-i2v.34`)

Every L1b feature keeps the rules of `language-l1.md` §8:

1. **No op depends on the run-time shape of a register.** The 18 map ops, `CallClosure` and `Panic` take typed operands; `Map` values are boxed so that each op moves one word.
2. **Generics and traits are monomorphized**, never dispatched: after the checker there is no generic code left and no table of impls.
3. **Closure calls are the one indirect call**, through a signature-checked function table: an AOT backend emits a function-pointer table indexed by function id and keeps the signature check (or drops it for first-party code).
4. **Traps stay explicit** (`Err` returns, no unwinding through script frames): `OutOfMemory`, `ErrUnwrap`, `Assert` with its message.
5. **Deviation to know:** `Result<T, E>` is an allocated object, not an inline niche (§7).

## 9. What L2 should do first

1. **Decide the behaviour state layout** (unchanged from L1 §10.2) and **close the take/put trap hole** (poison the instance on a trap in a take/put chain); the heap budget now bounds what one hook can build.
2. **Start `bevy_gobo` from `spikes/bevy`**: update it to `HostEntry`, namespaces and the `.goboi` generator, and generate the `.goboi` from the Bevy reflection schema with `Entity`, handles and enums crossing through the value path (typed hot components keep the raw path). Add the `gobo` facade crate and `#[derive(GoboData)]` here.
3. **File and implement `break`, `continue` and `while let`** before the first coroutine examples (`wait_until` loops want them), and `let (a, b) = ..`.
4. **A niche encoding for `Result`** if L2's event handlers return it in hot hooks; measure first.
5. **Match-dispatch profile** (§5) and the Luau/Rhai columns (`.19`) before the decision gate.

## 10. Beads

Closed this session: `gobo-i2v.25`, `.26`, `.27`, `.29`, `.30`, `.11` and **`gobo-i2v.2` (L1)**: every L1 item is delivered or moved to a named later bead with its reason (§6). Kept open with a comment: `.28` (host leftovers), `.31` (the passes are still recursive), `.32` (last-use liveness), `.34` (AOT notes), `.15` and `.19`. Filed under `gobo-i2v` with the label `l1b-followup`:

| Bead | What | Session |
|---|---|---|
| `.35` | `break`, `continue`, `loop`, `while let`, `let .. else`, destructuring `let` | **L2, first** |
| `.41` | rebuild `spikes/bevy`, start `bevy_gobo` on `HostEntry` and the `.goboi` generator, the `gobo` facade crate, `#[derive(GoboData)]` | **L2** |
| `.39` | niche encoding for `Result<T, E>` (no allocation) | L2, after the first behaviour benchmarks |
| `.36` | generic structs and enums, generic methods, trait generics | L2/L3 when events need `Event<T>` |
| `.37` | capture by cell for an escaping `var` (or a `Cell` type) | L3 (coroutines) |
| `.38` | tolerant type table, packed `Vec2`/`Vec4`/`Quat`/`Color`, Euler `Quat` | L4a (tolerant table), L2 (packed math) |
| `.42` | `Map` ergonomics: `for k in m`, `values()` of wide values, `m[a][b] = v`, O(1) removal | when a script needs them |
| `.40` | `fib` under `match` dispatch needs a profile | a performance session, before L6 |
