# Gobo L1 "Gobo Lite": report

> Session **L1** of the roadmap ([language-proposal.md §15](language-proposal.md#15-roadmap), epic `gobo-i2v`, bead `gobo-i2v.2`). Delivered 2026-12-06 on top of the L0 spikes ([language-spikes.md](language-spikes.md)).
> What changed in the design is in *Deviations (L1)* at the end of the proposal. Everything below was measured or tested; where it was not, the text says so.

## 0. Verdicts

| # | Item | Result |
|---|---|---|
| 1 | Heap objects and the `binary-trees` gate (<= 1.3x Lua 5.4) | **GATE MET: 0.60 to 0.63x Lua** (threaded), 0.68 to 0.71x (match), n = 12, 14 and 16 |
| 2 | Promote the flat tree, rowan differential test | **Done**: 12-byte entries (8.5 B per source byte including the source; rowan was 10.5), exact-capacity builder, `TextEdit`, trivia policy, typed layer, differential test against rowan in `spikes/lossless-tree/tests` |
| 3 | Studio slice: attribute grammar, `data`, `validate`, type table | **Done** for the vocabulary the brief names and the display attributes; the Studio can build Details from `schema::TypeTable` and run validators on a `.data.ron` instance (test `validators_run_on_an_instance_read_from_ron`) |
| 4 | Rest of the L1 row | **Partly**: minimal std (the prelude), REPL, `gobo` CLI, error messages (new codes), first extension hooks (`@menu`, `@shortcut`, `@test` on functions). **Not done**: enums with payloads, `match`, `Result`, closures, `Map`/`Set`, generics, traits, the formatter, host namespaces (beads `.25` to `.28`) |
| 5 | Hardening: fuzz, x86_64 and the tail-call guard | **Done**: `cargo-fuzz` targets and deterministic fuzz tests; five bugs or decisions found and fixed; the whole suite and the tail-call guard pass on x86_64 (Rosetta; no real x86_64 hardware here) |
| 6 | The name | **Confirmed by the author** ("podemos seguir"): Gobo, `.gobo`; bead `gobo-i2v.14` closed |

The L1 gate in the proposal ("the Studio's S9 can define a `data` type in Gobo and see Details; validators run on save; the console hosts a REPL") is met at the level of the library and the CLI: the type table, the validators and the REPL exist and are tested. Nothing in the Studio itself was touched.

## 1. Method and machine

Apple M4 Pro, macOS 15.7, `rustc 1.99.0`. Benchmarks: release (`opt-level = 3`, fat LTO, `codegen-units = 1`, `panic = "abort"`), `CARGO_INCREMENTAL=0`, min of the runs, Lua 5.4 through `mlua` (vendored), same harness as L0 (`crates/gobo-bench`). `binary-trees` is the Benchmarks Game algorithm in both languages (a stretch tree of depth max+1, a long-lived tree, then `2^(max-d+4)` trees of depth 4, 6, ... each built and checked), both checked against a closed-form node count. Tests: 87 across the workspace plus 2 in the rowan spike; `cargo clippy --workspace --all-targets -- -D warnings` is clean; `scripts/ci.sh` runs the whole gate.

## 2. The memory model, final shape

**Shapes.** Every type has one shape (`ty.rs`): `Prim(n)` (n prim slots, no pointers), `Rc` (one pointer in the rc stack) or `Unit`. A register is a prim register or an rc register, never both; the two-stack design of L0 is unchanged, and the verifier still keeps the files apart by operand kind. Generic code (L1.x) is compiled once per shape.

| Type | Shape |
|---|---|
| `int`, `float`, `bool`, `Asset<K>` | `Prim(1)` |
| `Vec3` | `Prim(2)` (three `f32`) |
| flat `struct` (prim fields, not recursive) | `Prim(sum of fields)`, fields side by side as in L0 |
| heap `struct` (an rc field, or a cycle through `T?` or `[T]`) | `Rc`: an object |
| `string`, `[T]` | `Rc` |
| `T?` with `T` rc-shaped | `Rc`: **the pointer itself, null is `none`** (no allocation) |
| `T?` with `T` prim-shaped | `Prim(1 + width)`: a tag slot, then the payload |

**Objects** (`vm/obj.rs`, 16-byte `ObjHeader { rc: u32, meta: u32, link }`):

- `struct`: header, then the `nrc` rc words, then the `nprim` prim words, **one allocation** (the binary-trees node is 32 bytes). `meta` holds the kind, `nrc` and `nprim`.
- `list`: header and a `Vec<u64>`: prim words (`KIND_LIST_P`, with a **stride** in `meta` for multi-slot elements: `[Vec3]`, `[Point]`) or object pointers (`KIND_LIST_R`).
- `string`: header and a `Box<str>`; literals live in a per-VM pool and are loaded with a retain.

**Copy-on-write and the iterative drop.** A write goes through `unique`: if the count is above one the object is shallow-copied (children retained) and the writer's slot gets the copy. A nested write (`g.cells[1].n = 40`) is a **take/put chain** of explicit ops: make the container unique, `ObjTake`/`ListTake` the child out of its slot (ownership moves to an rc register), repeat, apply the leaf op (`ObjSetP`, `ListSetR`, ...), then put every child back in reverse. Reference counts therefore never exceed one along the path, and nothing is copied twice. Freeing never recurses: an object whose count reaches zero goes on an **intrusive worklist through its own `link` word** and its children are released in a loop (`free_chain`), so dropping a chain of 1,000,000 nodes uses constant native stack. Test: `a_million_node_chain_is_dropped_without_recursion` builds and drops one on a **512 KiB** native stack.

**The interpreter never trusts the object it is handed.** Every heap op checks the pointer for null, the kind and the index against the object's own header (cheap: a load and a compare), so a bytecode bug is `Trap::BadObject`, not undefined behaviour. This is why the verifier stays small (register files and bounds, as in L0) and why the random-bytecode fuzzer can run verified code under both dispatchers.

**What a trap can leave behind.** A trap in the middle of a take/put chain (only an out-of-range index can trap there) unwinds the frame: the child that was taken is released with the frame's rc registers, and the container keeps a null slot, which traps with `BadObject` if read again. Nothing in L1 keeps a heap object alive across a trap (host calls take values and return values), so this is invisible today; L2's arena of behaviour instances is where it matters (the behaviour is `faulted` on a trap anyway, proposal §3.5).

## 3. `binary-trees` against Lua 5.4

`cargo bench -p gobo-bench --bench binary_trees` (min of 5 runs, 3 for n = 16):

| n | nodes allocated and checked | Gobo match (ms) | Gobo threaded (ms) | Lua 5.4 (ms) | match / Lua | threaded / Lua |
|---:|---:|---:|---:|---:|---:|---:|
| 12 | 674,478 | 42.3 | 37.0 | 59.2 | 0.71x | **0.63x** |
| 14 | 3,222,190 | 200.4 | 177.3 | 293.2 | 0.68x | **0.60x** |
| 16 | 14,985,902 | 972.7 | 834.9 | 1,369.4 | 0.71x | **0.61x** |

The first measurement, before any tuning, was 0.60 to 0.64x: the object model needed no allocator tricks to meet the gate (it uses the system allocator; a size-class free list is the obvious next step if a heavier workload asks for it). The Gobo version (`struct Node { left: Node?, right: Node? }`, `if let Some(l) = t.left`) allocates one 32-byte object per node; Lua allocates a table with an array part. Caveats: it is one benchmark and one machine; Lua's `int` wraps where Gobo's traps (included in the Gobo time); the drop of each tree is part of both measurements.

**A regression to know about.** With the rc op family tripled, the `loop { match }` dispatcher got slower on call-heavy code: `fib(30)` is 24.5 ms in match mode (L0: 22.0), i.e. 1.13x Lua, while threaded (the release default) is 16.4 ms (L0: 17.4) and 0.76x Lua. `nbody` threaded is 49.5 ms (L0: 41.8) and 124.6 ms (L0: 114.3): 9 to 18% slower than L0 on the numeric kernels, all still far under Lua (0.24x and 0.55x). Likely cause: the operand copies for the left-to-right rule and the larger handler table; not investigated further. The front end runs at 876k lines/s for 2,017 lines (L0: 1.38M) because every module now also checks the prelude; still 4x over the target.

## 4. The syntax tree, promoted

- **12-byte entries** (`start`, the index after the subtree, and `parent << 8 | kind`); the end offset is not stored because tokens tile the source (the end of an entry is the start of the entry after its subtree). Exact-capacity builder (`TreeSink::reserve` is told the number of entries). Measured on a 2,067-line script: **8.47 bytes per source byte including the copy of the source** (7.47 for the tree), against L0's 21 and rowan's 10.5 (different corpora; same method). A test asserts that the tree holds exactly its entries and the source.
- **`TextEdit` and `apply_edits`** (`edit.rs`): the only way tools change source; sorted, overlap-checked, char-boundary-checked. The typed layer (`typed.rs`) gives the Details write-back its positions: `FieldDef::set_default_edit`, `add_attr_edit`, `TypeDef::add_field_edit`. Test `the_details_write_back_edits_only_what_it_changes`: four edits change four spans and nothing else moves.
- **Trivia policy:** a comment on **its own line is the leading trivia of the item that follows**, a comment on the **same line as the end of an item trails that item** (it stays inside the outermost node closing at that token). `///` doc comments before an item, a field or its first attribute become `doc` in the AST and the type table.
- **The swap seam** (`spikes/lossless-tree/tests/differential.rs`): the same event stream feeds the flat builder and a rowan sink; the test compares the text, the preorder kind and span of every element, the entry counts and the declaration extraction (types, fields, attributes, defaults, functions) over the corpus in `crates/gobo-syntax/tests/corpus`, which includes a file full of syntax errors. If L4a needs persistent trees, swapping the builder is a day of work and this test says when it is right.
- Found while doing it: `lower::trimmed` was exponential on chains of single-child nodes (see §7).

## 5. The Studio-facing slice

### 5.1 Grammar

```gobo
/// Balance numbers for one weapon.
data WeaponStats {
    /// Damage dealt per hit.
    @group("Damage") @range(1, 500) @tooltip("Damage per hit")
    export damage: float = 10.0
    @group("Damage") @asset_filter("vfx") export projectile: Asset<Vfx>
    @color(hdr) export tint: Color = Color { r: 1.0, g: 0.5, b: 0.2, a: 1.0 }
    export offsets: [Vec3] = [Vec3(0, 1, 0)]
    export owner: string? = none
    internal: int = 0                       // no `export`: not edited, not stored
}
validate WeaponStats(self) -> [Problem] { ... warn("...", "damage") ... error("...", "cooldown") }
@menu("Edit/Double") @shortcut("cmd+d") fn double(x: int) -> int { x * 2 }
```

- `export` (only in `data`, `E0160` elsewhere), `field: T = default` in `struct` and `data` (a struct literal may omit fields that have defaults), `///` docs, `Asset<Kind>` (a handle in one prim slot; its value comes from the host).
- Defaults must be **constants** (`E0161`): literals, `none`, `Some(..)`, lists, struct literals, `Vec3(..)`, negation.
- Attributes implemented and checked (arguments, target type, `E0162` unknown with a did-you-mean, `E0163` bad arguments, `E0164` wrong type, `E0166` without `export`): `@range(min, max[, step])`, `@unit`, `@tooltip`, `@group`, `@subgroup`, `@header`, `@spacer`, `@readonly`, `@hidden`, `@advanced`, `@asset_filter`, `@color(hdr|srgb)`, `@multiline`, `@file`, `@sealed`, `@was`. `@visible_if`, `@enabled_if`, `@on_edit`, `@enum_names` are parsed and kept as the **attribute's source text** (the condition tree is bead `.29`).
- `validate T(self) -> [Problem]` is the function `validate$T(self: T)`; `Problem { severity, message, at }`, `warn(message, at)` and `error(message, at)` come from the prelude (§6). `E0170` to `E0172` for a missing target, a wrong return type, a second validator.
- `Vec2`, `Vec4`, `Quat` and `Color` are **prelude structs of floats** that the table reports as builtin types (`TypeRef::Vec2`, ... `Color`); their packed `f32` representation and `Curve`, `Gradient`, `Entity` are bead `.29`.

### 5.2 The type table

`gobo_core::schema::type_table(module, src, host)` parses and checks **declarations only** (function bodies are skipped, so a half-written function does not lose the table) and returns a `TypeTable`: plain Rust structs a host reads directly, with `to_ron()` (what `gobo schema` prints) and `to_json()`. The format is versioned (`FORMAT_VERSION = 1`). What a host reads for the weapon above (`gobo schema weapon.gobo`, trimmed):

```ron
(
    version: 1,
    module: "weapon",
    types: [
        Data(
            name: "WeaponStats",
            doc: "Balance numbers for one weapon.",
            validator: Some("validate$WeaponStats"),
            fields: [
                ( name: "damage", ty: Float, default: 10.0, export: true,
                  attrs: (group: "Damage", range: (1.0, 500.0), tooltip: "Damage per hit"),
                  doc: "Damage dealt per hit." ),
                ( name: "projectile", ty: Asset("Vfx"), export: true,           // no default: required
                  attrs: (group: "Damage", asset_filter: "vfx"), doc: "" ),
                ( name: "tint", ty: Color, default: Rgba(1.0, 0.5, 0.2, 1.0), export: true,
                  attrs: (color: Hdr), doc: "" ),
                ( name: "offsets", ty: List(Vec3), default: [(0.0, 1.0, 0.0)], export: true, attrs: (), doc: "" ),
                ( name: "owner", ty: Option(String), default: None, export: true, attrs: (), doc: "" ),
                ( name: "internal", ty: Int, default: 0, export: false, attrs: (), doc: "" ),
            ],
        ),
    ],
    fns: [ ( name: "double", doc: "", menu: Some("Edit/Double"), shortcut: Some("cmd+d"), test: false,
             params: [("x", Int)], ret: Int ) ],
)
```

`TypeRef` is `Bool | Int | Float | String | Vec2 | Vec3 | Vec4 | Quat | Color | Struct(name) | Data(name) | List(T) | Option(T) | Asset(kind) | Unit`; `Value` is the constant a default or an instance holds (`Bool | Int | Float | Str | None | Some | List | Vec | Color | Struct`).

### 5.3 The exported value grammar

`TypeTable::read_instance(ty, ron)` and `write_instance(ty, value)` implement §3.10 against the schema: **sparse on write** (a field equal to its default is omitted, so changing a default changes every instance that did not override it), defaults filled and unknown or missing-required fields reported on read, `@range` **clamps on load** (not on script assignment), `Srgb(..)` accepted and stored as linear `Rgba(..)`, a bare value accepted for `Some(value)`. Test: `(damage: 9999.0, mana_cost: 7, owner: "ada", projectile: "vfx/a.vfx.ron")` reads with `damage` clamped to 500 and writes back as `(damage: 500.0, projectile: "vfx/a.vfx.ron", mana_cost: 7, owner: Some("ada"))`, and `read(write(v)) == v`. Not done: `Quat` Euler form, `Map`, `Entity` references, `Curve`/`Gradient`.

### 5.4 Running code with values

`Vm::call_values(ctx, func, &[Value]) -> Value` (and the safe `call_values_hostless`) builds the heap objects for the arguments, runs, reads the result and releases everything (the test asserts no object leaks). It is what runs `validate$T` on an instance read from RON, and what the REPL and `gobo run` use. Lists of multi-slot elements cross too (the stride is in the list header).

## 6. The rest of the L1 row

- **Minimal std = the prelude** (`gobo_core::PRELUDE`, Gobo source compiled with every module, names reserved): `Problem`, `warn`, `error`, `Vec2`, `Vec4`, `Quat`, `Color`, `clamp`, `lerp`, `approach`, `radians`, `degrees`, `sign`, `imin`, `imax`, `iabs`, `clamp_int`, plus the intrinsics of L0 (`sqrt`, `abs`, `min`, `max`, `dot`, `length`, `Vec3`). `sin`/`cos`/`pow`/`floor` and the rest of `math`, `rand`, `time`, `json`, `text` are not there (they need new ops or the host); strings have `+`, `==`, `!=`, `len()` and `"{interpolation}"` of `int`, `float`, `bool` and `string`.
- **Language additions** that the heap model needed: `string`, `T?`, `none`, `Some(x)`, `if let Some(x) = e`, `e ?? d`, `e == none`, `.is_some()`, `.is_none()`, `.unwrap()` (traps `NoneUnwrap`), lists of anything (`[[int]]`, `[string]`, `[Node]`, `[Vec3]`), `for i in a..b` and `for x in list` (desugared to `while` with hidden locals), assignment through any path of fields and indices.
- **The REPL** (`gobo_core::repl::Repl`, `gobo repl`): a line starting a definition (`fn`, `struct`, `data`, `validate`, `@`) is compiled with the earlier ones and kept if it compiles; any other line is an expression whose type is found by the checker and whose value is printed; errors keep the code and the help text. Tested end to end on the binary.
- **The CLI** (`gobo-cli`): `check`, `schema [--json]`, `run FILE FN ARGS...`, `validate FILE TYPE INSTANCE` (exit code 1 on an error-severity problem), `repl`.
- **First extension hooks:** `@menu("Edit/Drop")`, `@shortcut("cmd+shift+g")` and `@test` on functions are checked and listed in the table (`FnDesc`), so the Studio's command registry can be populated without running code. The `extension` block, `studio::edit` transactions and `validator` items are L5.
- **Error messages:** codes `E0010` to `E0017` (limits, strings, attributes), `E0100` to `E0172` (types, structs, options, attributes, validators), all with spans, secondary labels and help; did-you-mean for types, locals, functions, fields and attributes.

## 7. Hardening

`crates/gobo-core/tests/fuzz.rs` (in the normal suite) and `fuzz/` (cargo-fuzz: `parse`, `pipeline`, `verify`, `ron`). Run: 60,000 mutated sources, 20,000 random byte strings, structured deep and long inputs at 10 to 20,000 levels on a 1 MiB stack (8 MiB in debug builds), 60,000 random bytecode programs (about 900 verify and run under both dispatchers); libFuzzer 45 s per target on nightly: `parse` 761k executions, `pipeline` 415k, `verify` 1.3M, `ron` 3.5M.

| # | Finding | Fix |
|---|---|---|
| 1 | `lower::trimmed` was **exponential** on single-child chains (`struct A { x: int?????... }`: 2^(n/2) time) | replaced by the linear `Node::content_span` |
| 2 | `[[[[...int` nested 20,000 deep in a type **overflowed the stack** (the nesting limit covered expressions and blocks, not types) | `ty()` takes the same depth guard |
| 3 | 20,000 `?` after a type nested thousands of tree nodes deep and overflowed the stack | at most 16 `?` (`E0010`) |
| 4 | **Debug builds overflowed at nesting 128** on a 2 MiB stack (pre-existing since L0, found again by the syntax tests) | `MAX_DEPTH` 128 to **64**; now holds on 1 MiB in release and 8 MiB in debug (tested) |
| 5 | `x + { x = 5; x }` read the **new** `x` (the bead's open decision) | decided: **left to right**; the compiler copies a local used as the left operand when the right operand is not a pure read (test `operands_are_evaluated_left_to_right...`) |

The verifier and the VM produced **no crash, panic or leak** on random bytecode. libFuzzer's RSS grew linearly under the sanitizer on macOS (it hit the 2 GiB limit once); a counting allocator shows zero net heap growth over 2,000 parse, compile and VM iterations (the 27 KB it reports for compile is the prelude's one-time cache), so this is the sanitizer retaining freed memory, not a leak; `scripts/ci.sh` runs with `-rss_limit_mb=8192`.

**x86_64.** `scripts/ci.sh` runs the whole suite in release for `x86_64-apple-darwin` (under Rosetta here): **all 87 tests pass**, including the **tail-call guard** `threaded_dispatch_does_not_grow_the_native_stack` (50 M iterations, 3,000-deep recursion) and the fuzz tests. `Dispatch::Threaded` stays the release default there. **Not measured:** x86_64 timings (Rosetta numbers are not representative); real hardware is bead `.33`. The CI script also runs clippy, the isolation check (now including `gobo-cli`), the rowan differential test and a 20 s libFuzzer pass per target when nightly exists.

## 8. Keeping the IR AOT-friendly (bead `gobo-i2v.22`)

L1 changes nothing that makes native compilation harder, and several things were done on purpose. The compiler's input is a **typed HIR** (explicit types and slot layouts, no inference left, places as explicit step paths) and its output is a **register bytecode with typed ops**; either is a fine source for Rust codegen or a Cranelift object.

1. **No interpreter-only semantics.** Registers carry no tags: every op knows its operand types (`AddI` against `AddF`, `ListGetP` against `ListGetR`), so an AOT backend maps ops to typed code with no runtime dispatch on values.
2. **Shapes, not boxes.** A type is `Prim(n)`, `Rc` or `Unit`; flat structs and `Vec3` are plain scalars and `T?` of an rc type is a nullable pointer. An AOT backend can keep them in machine registers and uses the same object layout (`ObjHeader`, struct words, list `Vec`) so interpreter and native code can share objects.
3. **Memory ops are named, explicit and checked at the op level.** Copy-on-write is spelled out as `RcUnique` / `ObjTake` / `ObjSet*` / `ObjPut` chains, not hidden in a generic "assign". A refcount-elision pass (bead `.32`) works on this form.
4. **Fuel is only at calls and back-edges**, as in L0; native code can keep a counter in a register or drop it for first-party code.
5. **The two stacks and the frame layout are a convention, not a requirement**: an AOT backend may use the native stack and keep the rc registers as locals.
6. **Decisions to keep:** do not add ops whose semantics depend on the run-time shape of a register; keep the bytecode's operand ranges (8-bit registers) out of the HIR so native codegen is not limited by them; keep traps as explicit `Err` returns (no unwinding through script frames) so a native build can use the same mechanism.
7. **What would hurt:** value-dependent dispatch (traits through a vtable stored in values) must be resolved by monomorphization, not by a run-time table; coroutines (L3) must be a state machine over the HIR, not a stack switch, as the bead already says.
8. **The differential suite** the bead asks for already has its first halves: every script that runs under `Match` also runs under `Threaded` and gives the same slots (checked in every VM and heap test), and `Value`-level calls give a third view. An AOT build adds a fourth.

## 9. Not done, and filed

Beads under `gobo-i2v` labelled `l1-followup`: `.25` enums, `match`, `Result`, tuples (the first thing a designer will miss); `.26` closures, `Map`/`Set`, generics, traits; `.27` formatter and `gobo test`; `.28` the host-binding gaps left (namespaces, handle/resource modes, error payloads, `CallCtx`, the `gobo` facade crate; **host functions still take and return prim values only**); `.29` type table completeness (`Curve`, `Gradient`, `Entity`, packed `Color`, enum fields, condition trees, a table that tolerates syntax errors); `.30` accounted heap budget and cycle containment for hand-written bytecode; `.31` iterative lowering; `.32` freeing rc locals at last use; `.33` real x86_64 numbers; `.34` AOT notes.

Honest limits of what was built: lists of multi-slot values copy element words one at a time (a `Vec3` read is two ops plus an index computation); `string` is immutable with a second allocation for the bytes; an rc local keeps its object alive until its register is reused (`.32`); `var` parameters of heap values are an error (`E0126`); the object model has no per-VM byte budget (`.30`); the type table is built only when the file parses without errors (`.29`).

## 10. What L2 should do first

1. **Enums, `match` and `Result` (`.25`), at least payload-free enums**: the Details panel needs dropdowns, `behaviour` hooks and events are enums of payloads, and every L2 example in the proposal uses `match` or `if let`.
2. **Decide where a behaviour's `export` and `var` fields live.** L1 measured heap structs (32 bytes for two pointers, one allocation) and the take/put chain; the arena of L0 stores flat `u64` slots. A behaviour with a `string` or a `[Vec3]` export needs rc slots in the arena: choose between per-instance heap objects (simple, what L1 supports now) and an arena of `(prim words, rc words)` with the VM owning the rc half. The trap hole of §2 (a null slot after a trap in a take/put chain) must be closed first, by poisoning the instance or by validating the chain's indices before the first take.
3. **Host functions with strings, lists and data** (`.28`) and namespaces: `bevy_gobo` cannot expose `game::play_sound(name: string, ...)` without them. `Vm::call_values` is the model for crossing in the other direction.
4. **Add Luau and Rhai to the benchmarks** (`.19`) before the L2 decision gate, now that `binary-trees`, `fib` and `nbody` all run: the table of §3 is the Lua column to extend.
5. Re-run the `fib` match-dispatch regression (§3) with a profile; if it is the handler table, split the rc ops out of the hot match.
