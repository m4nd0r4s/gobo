# Gobo L0: the risk spike

> Session **L0** of the roadmap ([language-proposal.md §15](language-proposal.md#15-roadmap), epic `gobo-i2v`, bead `gobo-i2v.1`). Delivered 2026-12-06.
> Goal: de-risk the design with **throwaway-quality but honest prototypes and measurements**. Each spike ends with a verdict: **GO**, **GO-with-changes** or **NO-GO**. Nothing here is the L1 implementation; what L1 should keep, change and measure next is in §10.
> Everything below was measured, not argued; where a number comes from a different method than the proposal's target, the text says so.

## 0. Verdicts

| # | Spike | Verdict | The numbers that decided it |
|---|---|---|---|
| 1 | Workspace and the isolation rule (Bevy only in spikes) | **GO** | 5 workspace crates, edition 2024, stable Rust; the core closure is 1 to 8 crates, none of `bevy*`, `prism*`, `wgpu`, `winit`, `mlua`, `rowan`; enforced by `scripts/check-core-deps.sh` and a `cargo test` |
| 2 | Parser and checker for the subset (`int`, `float`, `bool`, `Vec3`, `struct`, `if`, `while`, `fn`; also lists, `var` parameters, methods) | **GO** | whole front end (lex, parse, tree, AST, check, compile, verify) at **1.2 to 1.4 million lines/s** (2,017 lines in 1.46 ms; target B0 was 200k lines/s); 41 distinct diagnostic codes with spans, labels, help text and "did you mean" |
| 3 | Lossless tree: `rowan` against a hand-rolled flat tree | **GO-with-changes**: adopt the **hand-rolled flat tree**, keep the sink seam so `rowan` stays a one-day swap | parse+build **2.2 to 2.7x faster** (the tree build alone 5 to 7x), traversal **16 to 18x**, `token_at`+parent **60 to 240x**, typed layer 22 against 34 lines, no dependency, `Send + Sync`; but **2x the memory** as written (21 against 10.5 B per source byte) and no cheap edit (full re-parse 0.24 ms per 2,000 lines against a 6 µs rowan splice) |
| 4 | Split-slot register VM with a bytecode verifier, two dispatch strategies | **GO-with-changes** | `fib(30)` **17.4 ms threaded / 22.0 ms match against Lua 5.4's 22.1 ms**; `nbody` 0.20 to 0.51x Lua (threaded); verifier 296 lines; **changes**: two parallel stacks instead of one contiguous `[prim\|rc]` stack, growable stacks (idle VM 6.6 KiB), tail-call (threaded) dispatch for release builds |
| 5 | Minimal host binding (`#[gobo_host::module]`, typed calls both ways, borrowed context per call) | **GO** | Rust to Gobo **10 to 12 ns** per call; Gobo to Rust **0.2 to 3.5 ns** over the loop (5.3 to 5.6 ns for a whole loop iteration around `add_scaled(ctx, a, b)`); target < 80 ns |
| 6 | Benchmarks against Lua 5.4; B1 and B10 | **GO** | `fib` and `nbody` all **<= 1.02x Lua** (go/no-go was 2x, target 1.5x); B1 (VM only) **5.7 ns and 0.057 ms per 10,000 behaviours** (target 100 ns, 1.0 ms); B10 **5.9 ns prepared reflective read** (target 300 ns), derive path 1.9 to 2.5 ns (target 15 ns) |
| 7 | Bevy 0.20.1 spike: 10,000 behaviours in a dense arena called in bulk from an exclusive system; reflection bridge | **GO** | script stage **0.073 to 0.211 ms** for 10,000 behaviours (budget 1.0 ms), including `get_pos`/`set_pos` host calls into the `World`; native Rust system for scale 0.009 ms; arena kept dense by `on_add`/`on_remove` hooks |

**The L0 gate** (proposal §15): `fib(30)` and `nbody` <= 2x Lua 5.4 (**met: 0.79 to 1.02x**), host call < 80 ns (**met: ~10 ns**), B1 and B10 measured (**met, with large margins**), every spike has a verdict (**yes**). **Nothing in the design is NO-GO.** The risks that remain are the ones L0 did not touch (§9): heap objects (`binary-trees`), coroutines (B2), and comparison with Luau/Rhai for the L2 decision gate.

## 1. Method and machine

- **Machine:** Apple M4 Pro (14 cores), 48 GiB, macOS 15.7.7, `rustc 1.99.0 (2026-09-28)`. Release builds (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`), `CARGO_INCREMENTAL=0` for every benchmark build. aarch64 only: **x86_64 was not measured.**
- **Timing:** a small harness (`crates/gobo-bench/src/lib.rs`): warm-up runs, then `runs` timed runs with `std::hint::black_box` on inputs and outputs; the tables report the **minimum** (best case, the usual choice for micro-benchmarks) unless a column says median. `fib` and `nbody` against Lua were run **three times** and the table shows the median of the three minima; run to run variation was within 6%.
- **Lua:** Lua 5.4 through `mlua 0.12` with the `lua54` and `vendored` features (built from source by `cc` with the profile's optimization level). `mlua` is a **dev-dependency of the bench crate only**.
- **What the Gobo numbers include:** checked `int` arithmetic (overflow and division by zero trap), fuel (one unit per call and per backward jump), bounds-checked list access, copy-on-write checks on every list write. None was disabled to win a benchmark.
- **Reproduce:** see the commands in the root `README.md`. Spikes 3 and 7 live under `spikes/` with their own lockfiles.
- **Tests:** 57 (syntax 14, checker diagnostics 9, VM and verifier 28, host binding 5, isolation 1); both dispatchers are compared on every VM test in release builds; `cargo clippy --workspace --all-targets -- -D warnings` is clean.

## 2. Spike 1: workspace and the isolation rule (GO)

```
crates/gobo-syntax        no dependencies                         ~2.2k lines
crates/gobo-core          gobo-syntax                             ~4.6k lines (checker 1.5k, compiler 1.0k, VM 1.5k, verifier 0.3k)
crates/gobo-host-macros   syn, quote, proc-macro2                 140 lines
crates/gobo-host          gobo-core, gobo-syntax, the macros      360 lines
crates/gobo-bench         the above; mlua as dev-dependency       benches only
spikes/lossless-tree      rowan   (own workspace and lockfile)
spikes/bevy               bevy 0.20.1 (own workspace and lockfile; the same version as Prism's Cargo.toml)
```

The crate names follow §12 (`gobo-syntax`, `gobo-core`, `gobo-host`). L0 folds the proposal's `gobo-core` HIR, types, IR, bytecode and VM into one crate and leaves `gobo-std` and `gobo-analysis` out; the split into more crates is L1's call.

**The rule is enforced two ways:** `scripts/check-core-deps.sh` (also run by `cargo test -p gobo-core --test isolation`) fails if any core crate has `bevy*`, `prism*`, `wgpu`, `winit`, `mlua` or `rowan` in its closure (normal, build and dev edges), if `mlua` is a non-dev dependency of the bench crate, if a spike is a workspace member, or if a manifest under `crates/` names Bevy or Prism. Measured closure sizes: `gobo-syntax` 1 crate (itself), `gobo-core` 2, `gobo-host-macros` 5, `gobo-host` 8. `unsafe` is `deny`-ed everywhere except `gobo-core::vm` (the audited hot paths, ~1.5k lines with the shared op semantics) and `gobo-host` (slot reads and writes in the trampolines).

**Cost of the Bevy spike on disk and time:** a clean `spikes/bevy` release build with `default-features = false` (no renderer) takes **18 s** and 295 MB of `target`; the main workspace's whole `target` is 314 MB (mostly Lua and the bench builds). Deleted at the end of the session.

## 3. Spike 2: parser and checker (GO)

**The subset implemented:** `int` (`i64`), `float` (`f64`), `bool`, `Vec3` (three `f32` in two slots), `struct` (nested, flattened into slots), `fn` with annotated signatures, `let`/`var`, `if`/`else` as an expression, `while`, `return`, `and`/`or`/`not`, casts (`as`), `var` parameters with `var` at the call site, host functions, and (beyond the brief, to exercise the `rc` half of the VM) `[int]`/`[float]`/`[bool]` lists with `len`, `push`, indexing and copy-on-write value semantics. Statements end at newlines (or `;`); an operator at the end of a line continues the expression, an operator at the start of the next line does not.

**Parser design:** hand-written recursive descent with a Pratt loop, **event-based** (`Start`/`Token`/`Finish`, as in rust-analyzer) so that one parser feeds any tree through a `TreeSink`. It never fails: it always produces a complete tree (so the formatter and LSP have something to work on) plus diagnostics, and recovers at statement and item boundaries. Limits (compiler-DoS defence, proposal §9): 128 nested blocks or expressions, 256 operators or calls in a left-nested chain; both give `E0010` instead of a stack overflow (test `deep_nesting_is_rejected_not_crashed`).

**Checker:** local bidirectional inference (an expected type flows down so `Vec3(0, 1, 0)` and `let x: float = 2` accept integer literals; there is no other `int`/`float` conversion), a typed HIR, layout of structs into slots with infinite-size detection, `var`/`let` mutability checks that point at the declaration, did-you-mean suggestions by edit distance. Sample (from `crates/gobo-core/tests/diagnostics.rs`):

```
error[E0110]: cannot assign to `x` because it is not declared with `var`
 3 | x = 2
   | ^
 2 | let x = 1
   |     - `x` is declared here without `var`
   = help: declare it with `var x` (or take the parameter as `var x: ...`)
```

| Measure | Result |
|---|---|
| Error codes | 10 lex/parse codes (`E0001` to `E0011`), 28 type-check codes (`E0100` to `E0141`), 3 compiler-limit codes (`E0200` to `E0202`) |
| Whole front end throughput | 211 lines: 0.146 ms (1.44 M lines/s); **2,017 lines: 1.457 ms (1.38 M lines/s)**; 20,014 lines: 16.3 ms (1.23 M lines/s) |
| Stages at 2,017 lines | lex 0.089 ms, + parse 0.179 ms, + tree + AST 0.873 ms, check 0.376 ms, verify 0.004 ms |
| B7 proxy (keystroke to diagnostics, 2,000 lines) | the whole pipeline is **1.5 ms**, 30x under the 50 ms target, with room for analysis queries (only parse and check were measured; no incremental caching needed at this size) |
| B6 proxy (type-table extraction, 500 lines) | declaration extraction from the tree takes **8 µs for 2,017 lines** (target <= 1 ms for 500 lines); it reads declarations, no VM |

**Honest limits:** recursion in the lowering and the checker is bounded only by the 128/256 limits above (L1 should make both iterative or raise the limits with a growable stack); attributes (`export`, `@range`...) are not parsed in L0; only syntax errors that the recovery code anticipates were exercised (no fuzzing yet).

**Verdict: GO.** The parser and checker are not where the risk lives.

## 4. Spike 3: the lossless-tree decision (GO-with-changes)

**Setup.** `spikes/lossless-tree` feeds the *same* event stream from `gobo_syntax::parser` into two builders through `TreeSink`: the hand-rolled **flat tree** of `gobo-syntax::green` (one preorder `Vec` of 20-byte entries for nodes and tokens, absolute offsets, a parent index and a subtree-end index; token text sliced from the source the tree owns; `Copy` two-word cursors) and **`rowan 0.16`** (a persistent green tree plus lazily created red nodes). The corpus is generated code (structs, `Vec3` math, loops, comments) at 211, 2,017 and 20,014 lines. Memory is measured with a counting global allocator (retained bytes of the tree alone). Same job written against both APIs (list every struct with its fields and every `fn` with its parameter count) gives the ergonomics data point.

| lines | build (events to tree) flat / rowan | parse + build flat / rowan | memory flat / rowan | full walk flat / rowan | decl extraction flat / rowan | edit one fn: flat re-parse / rowan splice |
|---:|---:|---:|---:|---:|---:|---:|
| 211 | 6.5 / 46.3 µs | 25.1 / 67.0 µs | 89 KB / 49 KB | 6.2 / 111.8 µs | 1.2 / 3.1 µs | 24.9 / 5.5 µs |
| 2,017 | 62.9 / 425.8 µs | 240.9 / 602.5 µs | 850 KB / 423 KB | 58.6 / 1,056 µs | 8.0 / 23.2 µs | 242.7 / 6.1 µs |
| 20,014 | 886 / 4,500 µs | 2,875 / 6,306 µs | 8.46 MB / 4.15 MB | 630 / 10,514 µs | 93 / 237 µs | 2,871 / 14.2 µs |

Other measurements at 2,017 lines: 1,000 `token_at` + parent queries take 18 µs (flat) against 1,473 µs (rowan, which allocates the red path per query); peak memory during build equals retained for the flat tree (850 KB) and is 434 KB for rowan; rowan's red tree adds nothing retained after a full traversal because the nodes are dropped as the walk moves on. The typed layer for the same job is **22 lines** (flat) against **34 lines** (rowan: `children_with_tokens().filter_map(...)` where the flat API has `child_token`/`child_node`; a helper trait would close most of that gap, so treat it as a weak signal).

**What the numbers say.**

- *Speed and navigation*: the flat tree wins everywhere that matters to an editor loop (2.2 to 2.7x on parse+build, 16 to 18x on a walk, 60 to 240x on point queries), but the absolute numbers are small on both sides: **a full re-parse of 2,000 lines is 0.24 ms (flat) or 0.60 ms (rowan), 80 to 200x under the 50 ms keystroke budget (B7)**. Speed does not decide this.
- *Memory*: rowan is **half the size** (10.5 against 21 B per source byte) because it deduplicates tokens and small nodes. The flat tree's 20-byte entries are a first draft: dropping `end` for tokens, interning identical tokens or storing 12-byte entries should close most of the gap. At 300 scripts of 2,000 lines the difference is ~12 MB, which does not matter either.
- *Capabilities*: rowan has persistence (a splice of one function in 6 to 14 µs, structural sharing between versions), mutable trees (`clone_for_update`), a decade of rust-analyzer idioms and `ungrammar`-style generation. The flat tree is **immutable**: an edit is "change the text, re-parse". That is exactly how the proposal's formatter and Details write-back work (§11.2 "edit machinery" edits the *text*), so the missing capability has no L1 to L4a consumer today.
- *Dependencies and threading*: the flat tree adds none (the proposal's `gobo-syntax` "depends on nothing" stays true; rowan brings 5 crates) and is plain data, so it is `Send + Sync` for free; rowan's red nodes are `!Send`, which rust-analyzer works around with pointers and `salsa`.
- *Risk*: a hand-rolled tree is code we own. L0 already found one bug in it (the root did not own trailing trivia; found because rowan's builder asserted on it, fixed with a regression test), which is the argument for keeping the rowan builder in the spike as a **differential check**.

**Decision (recommendation to the author): hand-roll the flat tree for L1, with changes.** This reverses the proposal's open question 3 default ("rowan unless a hand-rolled tree is clearly smaller") on the grounds that the criterion should have been "clearly faster and simpler for what the Studio does", which it is, while it is *not* smaller in memory. Conditions and changes:

1. Keep the event parser and the `TreeSink` seam as the contract; L1 keeps a `rowan` sink in a test or spike crate and runs the differential test (same decl extraction, same text, same node counts) over the L1 corpus. If L4a needs persistent or mutable trees (structural refactors, incremental semantic tokens), switching is a day's work, not a rewrite (the typed layer is the only consumer-facing code).
2. Shrink the entries (target <= 12 bytes) and add exact-capacity builders; add `TextEdit` helpers (the formatter and the Details write-back are the first users).
3. Trivia ownership: today whitespace and comments attach to whichever node is open when the next token arrives (leading trivia lands in the following item). The formatter will want a deliberate policy (comments attach to the item that follows); decide it in L1 before the typed layer grows.
4. Revisit only if a measured need appears; do not re-open for speed or memory alone.

## 5. Spike 4: the split-slot register VM and the verifier (GO-with-changes)

**What was built** (`crates/gobo-core`): 32-bit instructions (`op:8 a:8 b:8 c:8` or `op:8 a:8 bx:16`), 76 opcodes: typed arithmetic (`AddI`..., `AddF`..., `V3Add`...), compares into a bool register, **fused compare-and-jump** (`JltI`, `JnltF`...), **compare-with-immediate-and-jump** (`JltImm`...), `AddImm`, calls with arguments built in place, host calls, list and refcount ops. Values are 64-bit unboxed slots; `Vec3` is two slots of packed `f32`. Fuel is charged per call and per backward jump (so a loop cannot run forever and straight-line code is free). Traps never panic: they unwind (releasing every list reachable from a frame) and return a `ScriptError` with a backtrace and byte offsets into the source. The `verifier` (296 lines against the proposal's ~250) checks per instruction that the opcode exists, every register operand lies inside the frame **in the right register file (prim or rc, never mixed)**, constants and callees exist, jump targets are inside the function, call frames fit, widths match the callee, and the last instruction cannot fall through; nine hand-written bad programs are rejected, and `Vm::new` refuses them.

### 5.1 Change: two parallel stacks instead of one `[prim | rc]` stack

Ferrule v2 §4.1 (and proposal §4.1) describe **one** contiguous `Vec<u64>` per VM whose frames are split into a `prim` range and an `rc` range. Building the call convention showed the flaw: arguments must sit at the *callee's* frame start, but a callee's `prim_end` (where its `rc` range starts) is only known after the callee is compiled, so a caller cannot place a list argument without a callee-shape-dependent layout or an extra shuffle at every call.

L0 uses **two parallel stacks**: the prim stack (plain `u64`) and the rc stack (pointers). A frame owns a range of each. Prim arguments are built in place at the top of the caller's prim frame; rc arguments go to a small outgoing area at the end of the caller's rc frame, which is where the callee's rc frame starts. Properties kept from the v2 design: functions without lists (`fib`, `nbody`) touch the rc stack **not at all** (no zeroing on entry, no sweep on return); **every rc slot outside a live frame is zero**, so a call needs no zeroing and an unwind is "release every non-zero slot"; the verifier keeps the two files apart by operand kind. Cost: one more base pointer in the machine state. **Consequence for L3:** a coroutine/task owns a *pair* of stack segments, not one.

### 5.2 Change: stacks grow on demand

The first version `calloc`ed 8 MiB for the prim stack, on the assumption that untouched pages cost nothing. **On macOS they do:** 500 idle VMs measured **7.8 MiB resident each**, against B5's target of <= 32 KiB. The stacks now start at 4 KiB (512 slots) plus 512 B and double on demand up to configurable limits (1 Mi prim slots, 16 Ki rc slots by default; a trap past the limit). Measured now: **500 idle VMs, 6.6 KiB resident each**; fixed per-VM structures 1.6 KB; running `fib(20)` once in each adds 0.1 KiB. A behaviour instance in the arena is 48 B for the benchmark's `Mover`.

The price is that the machine's cached pointers go stale at a call that grows a stack. The call path refreshes them (`p`, `rc base`) in both dispatchers; two tests grow both stacks under 300 nested frames that each hold a list and a list argument, and check that a limit is a trap that releases every list (counted with a thread-local live-list counter).

### 5.3 Dispatch: the numbers decide

The proposal asked for `loop { match }` against a function-pointer tail-call dispatch on stable Rust (v2 open risk 1). Both exist over **the same op semantics** (one macro-listed set of `#[inline(always)]` functions; 42 prim ops, 16 conditional jumps and 9 rc ops are written once and generate both a nested match and a handler table), so only dispatch differs. Threaded handlers are `unsafe fn(&mut Vm, pc, p, fuel, ctx) -> Result<(), Trap>` ending in `return HANDLERS[op](...)`; LLVM turns that into a `jmp` in release builds.

| case (Gobo, `CARGO_INCREMENTAL=0`, min of runs, median of 3 runs) | `match` | threaded | threaded vs match |
|---|---:|---:|---:|
| `fib(30)` (2.69 M calls) | 21.97 ms (8.2 ns/call) | **17.44 ms (6.5 ns/call)** | **-21%** |
| `fib(35)` | 250.8 ms | 208.5 ms | -17% |
| `nbody` unrolled, 200,000 steps | 52.9 ms | 41.8 ms | -21% |
| `nbody` with lists and loops, 200,000 steps | 161.0 ms | 114.3 ms | -29% |
| B1, 10,000 `pure_update` in the Bevy spike | 0.103 ms | 0.073 ms | -29% |
| B1, 10,000 behaviours, VM only | 0.057 ms | 0.056 ms | 0% (entry and call dominate) |

**Decision: threaded dispatch is the release-build default; `match` stays as the fallback and the portable reference.** Conditions: (a) it relies on LLVM sibling-call optimization, which is **not guaranteed** (it works on aarch64 here; **x86_64 is unmeasured**), so there is a release-only test that runs 50 million iterations and a 3,000-deep recursion (`threaded_dispatch_does_not_grow_the_native_stack`) and L1's CI must run it on x86_64; (b) `Vm::set_dispatch(Threaded)` silently falls back to `match` in builds with `debug_assertions` (no tail calls: the native stack would grow with every op); (c) if `become` (explicit tail calls) stabilizes it replaces the reliance on the optimizer; (d) closure-compilation dispatch (the third option in the brief's examples) was **not tried**.

**Superinstructions** (ablation, `benches/ablation.rs`): fused compare-and-jump cut `fib(30)` by 11% (threaded) to 18% (match) and `nbody` by 5 to 7%. Loop inversion (one conditional back-edge per iteration) and `AddImm` are also on, unablated. A fused jump has an 8-bit offset: a function whose loop body is longer than 127 instructions is recompiled without fusion (tested).

### 5.4 The result against Lua 5.4

| case | Gobo `match` | Gobo threaded | Lua 5.4 | match / Lua | **threaded / Lua** |
|---|---:|---:|---:|---:|---:|
| `fib(30)` | 21.97 ms | 17.44 ms | 22.14 ms | 0.99x | **0.79x** |
| `fib(35)` | 250.78 ms | 208.48 ms | 246.03 ms | 1.02x | **0.85x** |
| `nbody`, 5 bodies unrolled as locals (struct `Body`; tables in Lua), 200,000 steps | 52.94 ms | 41.78 ms | 203.96 ms | 0.26x | **0.20x** |
| `nbody`, arrays and loops (`[float]` lists; arrays in Lua), 200,000 steps | 161.01 ms | 114.32 ms | 223.62 ms | 0.72x | **0.51x** |

Native Rust for scale: `fib(30)` 1.5 ms (LLVM transforms the recursion), `nbody` 6.3 ms. Every energy result (Gobo `match`, Gobo threaded, Lua) is checked against a Rust reference to 1e-9. The same program text is used for both languages by one generator (`gobo-bench/src/sources.rs`), so the two nbody shapes are structurally identical; they differ from each other on purpose (struct locals with every pair unrolled against list indexing in loops). **`binary-trees` (B0) was not measured:** the L0 subset has no heap-allocated structs; it is the first thing L1 must measure (§10).

**Why Gobo is this far ahead of Lua here, and why to be careful with the claim:** Gobo is statically typed with unboxed slots (no tag checks, no table lookups for `b.x`: a field is a register), so tiny numeric kernels are the best case for it, and Lua 5.4's `int` wraps where Gobo traps (included in the Gobo time). The honest claim is "**at least on par with Lua 5.4 on calls and 1.4 to 5x faster on field-heavy numeric code**", not "5x faster than a dynamic language in general".

**Verdict: GO-with-changes** (two stacks, growable stacks, threaded dispatch in release with the safety net above). The VM design is sound; the split-slot claim is vindicated for numeric code and works for lists, with the layout-shape monomorphization of heap objects still ahead (L1).

## 6. Spike 5: the minimal host binding (GO)

`#[gobo_host::module(name = "game", ctx = Game)] impl GameApi { fn add_scaled(ctx: &mut Game, a: f64, b: f64) -> f64 { .. } }` generates `GameApi::module()` and, per function, a trampoline that decodes arguments from slots (`GoboTy::read`), calls the function with the context borrowed for that call, and writes the result back. A return type of `Result<T, _>` turns `Err` into a script trap (`Trap::Host`, no payload yet). `Engine<Game>::new().module(GameApi::module()).load(src)` compiles, **type-checks scripts against the host signatures** (a wrong argument type or a misspelled host function is a compile error with a suggestion) and returns a `Runtime<Game>`; `runtime.func::<(f64, f64), f64>("add")?` checks the Rust signature against the compiled one **when the handle is made**, and `runtime.call(&mut game, f, (1.5, 2.0))` runs it. There is no `RefCell` and no global: the borrowed context is an argument of every call, which is what lets the Bevy spike pass `&mut World`.

| Measure (min of 7 runs of 10 M calls, both dispatchers) | Result |
|---|---|
| Rust to Gobo, `fn id(x: int) -> int` (typed `Runtime::call`) | **10.2 to 10.7 ns** |
| Rust to Gobo, `add(f64, f64)` | 10.2 to 10.3 ns |
| Rust to Gobo, `vadd(Vec3, Vec3) -> Vec3` | 12.2 to 12.5 ns |
| Rust to Gobo, raw `Vm::call` with slices | 9.7 to 10.5 ns (the typed wrapper adds < 1 ns) |
| Gobo to Rust, one host call in a loop, loop baseline subtracted | `nop()` 0.2 to 0.4 ns; `add_scaled(ctx, a, b)` 2.2 to 3.5 ns; `wind(ctx) -> Vec3` 1.9 to 2.4 ns |
| Gobo to Rust, absolute time of a whole loop iteration | empty loop 1.8 to 2.5 ns; around `add_scaled` 5.3 to 5.6 ns; around `wind()` 4.3 to 4.4 ns |

Targets: Rust to Gobo < 80 ns (L0 gate), <= 40 ns (B4); Gobo to Rust <= 20 ns plus the function (B4). **All met by 4 to 8x or more.** The Gobo to Rust figures are throughput in a tight loop (the out-of-order core overlaps part of the call with the loop's own work), so read them as "a few nanoseconds", not as a latency.

**Left out of L0, needed by L1:** module namespaces and `use` (`name = "game"` is recorded but every host function is a global name), `&str`/`string` and `data` crossing, `#[script(handle)]`/`resource` modes, an error payload for fallible host functions, re-entrancy (`CallCtx`), `Suspend`, `.goboi` generation, and the `gobo` facade crate (the macro is `gobo_host::module` until it exists).

## 7. Spike 6: the other benchmarks (GO)

### 7.1 B1 (VM only) and the copy-in/copy-out cost

`call_batch(ctx, func, data, stride, extra)` runs a hook once per `stride`-slot instance of a dense array in one VM entry: the instance is the function's `var self` parameter, copied into the frame, run, and copied back (the `var` parameter convention of L0). The behaviour is "move, a timer, one component read":

| 10,000 behaviours, 6 slots (48 B) each | bulk, one VM entry | ns per behaviour | one VM entry per instance |
|---|---:|---:|---:|
| empty hook (floor: copy in and out plus the entry) | 0.036 to 0.042 ms | 3.6 to 4.2 | 0.072 to 0.079 ms (7.2 to 7.9 ns) |
| `pure_update` (Vec3 move, a timer, a branch) | **0.056 to 0.057 ms** | **5.6 to 5.7** | 0.089 ms (8.9 ns) |
| `read_update` (the same plus one host call returning a `Vec3`) | 0.076 to 0.079 ms | 7.5 to 7.9 | 0.111 to 0.119 ms (11.1 to 11.9 ns) |

B1's target is <= 1.0 ms and <= 100 ns per behaviour: **met by 13x to 18x**. Bulk dispatch saves 3 to 4 ns per behaviour over one entry each; the entry is cheap enough that "one `call` per instance" would also have passed, which makes the design less delicate than feared. **The copy-in/copy-out convention is fine at 6 slots** (the floor is 3.6 ns) and scales linearly with the instance size; an instance of 40 fields would cost on the order of 10 to 20 ns per hook for the copy alone, still within budget, but L2 should evaluate running hooks directly on the arena slot (an aliased frame) before behaviours grow large.

### 7.2 Other proposal numbers that L0 touched

| Proposal target | L0 measurement |
|---|---|
| B0 `fib`, `nbody` <= 1.5x Lua (go/no-go 2x); `binary-trees` <= 1.3x | `fib` 0.79 to 1.02x, `nbody` 0.20 to 0.72x. **`binary-trees` not measured** (no heap structs yet) |
| B4 `vm.call` <= 40 ns, script to host <= 20 ns | 10 ns and 0.2 to 3.5 ns (§6) |
| B5 empty VM <= 32 KiB; instance 64 to 256 B | **6.6 KiB** idle resident (after the growable-stack change, §5.2); 48 B per instance in the benchmark |
| B6 type-table extraction <= 1 ms / 500 lines | 8 µs for the declaration walk of 2,017 lines (attributes not yet parsed) |
| B7 keystroke to diagnostics <= 50 ms / 2,000 lines | 1.5 ms (parse + check + compile + verify); full re-parse of the tree 0.24 ms |
| compile >= 200k lines/s | 1.2 to 1.4 M lines/s |
| B2, B3, B8, B9 | out of L0's scope; B3's compile half: 5,000 lines compile in about 4 ms at this speed |

## 8. Spike 7: the Bevy spike (GO)

`spikes/bevy` (Bevy **0.20.1**, `default-features = false`, no renderer; `gobo-core` and `gobo-host` by path).

**The mapping built** (proposal §6.1, §6.2, §6.5): the script runtime is a **resource** (`GoboRuntime`: a `Runtime<World>`, the arena, the hook table); a `Behaviour { index }` component is a handle into the **dense arena** (one `Vec<u64>` of `Mover` instances plus `owners: Vec<Entity>`); its `on_add` and `on_remove` **component hooks** allocate an instance and compact the arena by swap-remove, repairing the moved entity's handle through `DeferredWorld`; the script stage is an **exclusive system** `fn script_stage(world: &mut World)` that takes the runtime out of the world with `resource_scope` and calls `Runtime::call_batch(world, hook, &mut arena.data, stride, &[dt])`, so host functions receive the real `&mut World` (`get_pos` is `world.get::<Transform>`, `set_pos` is `world.get_mut::<Transform>`). A dead entity read by a script is a trap (`Trap::Host` through the fallible host function), not a crash. The correctness check (`--check`) spawns 200 behaviours, despawns a third, asserts the arena is dense and every handle points at its owner, runs one frame and asserts every live entity moved by exactly `speed * dt` once.

**Frame cost of 10,000 behaviours** (300 frames after 30 warm-up frames; the stage is timed inside the system, the whole `app.update()` is within 1 µs of it):

| behaviour | dispatch | stage median | stage p99 | per behaviour |
|---|---|---:|---:|---:|
| `on_update_pure` (arena only: a timer) | match / threaded | 0.103 / **0.073 ms** | 0.110 / 0.088 ms | 10 / 7 ns |
| `on_update_read` (+ one `get_pos` host call into the `World`) | match / threaded | 0.149 / **0.121 ms** | 0.158 / 0.134 ms | 15 / 12 ns |
| `on_update_move` (`get_pos` + `set_pos`: reads and writes `Transform`) | match / threaded | 0.211 / **0.189 ms** | 0.231 / 0.201 ms | 21 / 19 ns |
| for scale: the same move as a native Rust system over `Query<&mut Transform>` | | 0.009 ms | | 1 ns |

**The stage fits the proposal's budget (1.0 ms; 1.5 ms with a mix of systems) by 5x for the heaviest variant.** The exclusive system's serialization cost (the open worry of §6.1) is therefore small at 10,000 behaviours; the order of magnitude to remember is **scripts are ~20x slower than a native query system for the same trivial work, and still two orders of magnitude inside a 16 ms frame.** `change detection`, `commands` and observers triggered from scripts were not exercised.

**B10: the reflection bridge** (Bevy 0.20.1 `bevy_reflect`; ns per field read of a `#[derive(Component, Reflect)] struct Health { current, max, regen }` over 10,000 entities, entity lookup included unless noted, min of 7 runs of 1 M accesses):

| access path | ns / access |
|---|---:|
| typed `world.get::<Health>(e).current` (a derive-path baseline with a typed lookup) | 2.5 |
| raw `get_by_id(ComponentId)` + `offset_of!` (what a generated accessor does) | **1.9** |
| **reflective, prepared** (`ReflectComponent::reflect` + `field_at(idx)` + downcast; the accessor resolved once from the type path and field name) | **5.9** |
| reflective by field name (`field("current")`) | 5.9 |
| reflective by path string (`reflect_path("current")`) | 15.2 |
| reflective, unprepared (registry lookup by `TypeId` on every access) | 8.7 |
| the reflection step alone, on a reference already held | 2.8 |
| write, typed `get_mut::<Health>(e).current = x` | 1.8 |
| write, reflective prepared (`reflect_mut` + `field_at_mut` + downcast) | 6.7 |

B10's targets: <= 300 ns per reflective field access, derive path <= 15 ns. **Met by 20x to 50x and 8x.** The unprepared and path-string forms are *also* far under 300 ns, so even a naive `.goboi`-driven bridge is affordable. **Caveats:** the entities are visited in spawn order and fit in L2 cache (10,000 x 12 B), so these are best-case; cold, scattered accesses will be several times slower, which still leaves the 300 ns target with room. Field types other than `f32` and nested paths were not measured.

**Verdict: GO.**

## 9. Threats to validity and what L0 did not cover

- **One machine, one architecture** (Apple M4 Pro, aarch64). The threaded dispatcher's tail calls and every nanosecond figure need an x86_64 run in L1's CI.
- **Small kernels.** `fib` and `nbody` favour an unboxed register VM. They say nothing about allocation-heavy code: **`binary-trees` (B0), strings, maps, closures and generics were not measured because they do not exist in L0.** The rc half of the VM is exercised only by `[int]`, `[float]` and `[bool]` lists (no nested lists, no lists of structs, no rc fields in structs).
- **Lua 5.4 only.** The L2 decision gate (proposal §15, question 17) compares with `mlua`/Luau and Rhai; L0 did not benchmark Luau, Rhai, Rune or Roto, nor use `script-bench-rs`.
- **Not in L0's scope, therefore unmeasured:** coroutines (B2), hot reload (B3), snapshots (B8), the Studio load (B9), the LSP end to end (B7 is a proxy), determinism.
- **`var` parameters** are copy-in/copy-out and only for functions that return `()`; the non-escaping alias of proposal §3.4 is L2's design.
- **Fuel is approximate time.** One unit per call and backward jump bounds every loop and recursion but does not weigh a long loop body differently from a short one; the profiler and per-behaviour blame of §4.2 will need weights.
- **Integer literals and operand aliasing:** the compiler evaluates operands into registers without a copy when they are locals; an expression that changes a local it also reads (`x + { x = 5; x }`) is not guarded. The checker does not reject it; L1 should either forbid it or evaluate left to right into temporaries.
- **The parser recovers, but was not fuzzed.**

## 10. Consequences for L1 and later

**L1 should start with** (in this order):

1. **The heap-object spike inside L1's first days: layout-shape monomorphization, `ObjHeader`, the iterative `DropQueue`, and `binary-trees` against Lua 5.4 (<= 1.3x).** It is the largest risk L0 did not retire, and every L1 feature (structs on the heap, enums with payloads, `Option<T>` of rc types, closures, `Map`, `Set`, strings) builds on the memory model. Put the gate on it before building the features.
2. **Promote the flat lossless tree** (§4): compact entries, `TextEdit`, a trivia ownership policy, the typed layer, the differential `rowan` test. The attribute grammar and `export` (R1, the type table) are the Studio-facing deliverable of L1 (S9 needs a `data` type and Details); the parser work for them is independent of the memory model and can run in parallel.
3. **Host binding to the Studio's needs:** namespaced modules and `use`, strings and `data` crossing, the four crossing modes, an error channel for fallible host functions, the `gobo` facade crate name.
4. **Hardening:** `cargo-fuzz` targets for the parser and the verifier (random bytecode: the verifier is the safety boundary of the `unsafe` interpreter), iterative lowering and checking (remove the 128/256 limits' reason), x86_64 CI with the tail-call test, `check-core-deps.sh` in the gate.

**For L2:** the arena and handle lifecycle of the Bevy spike is the starting point of `bevy_gobo` (generational handles instead of indices, `on_add` initialization from the scene blob, the `GoboPlugin` stage); evaluate running hooks in place on the arena slot against copy-in/out; build `.goboi` generation on the *prepared accessor* (a field index resolved once), which L0 measured at 6 ns; add fuel weights; **add Luau and Rhai to the benchmarks before the L2 decision gate.**

**For L3:** a task owns a pair of stack segments (§5.1) and a `Frame` stack; B2 needs the 256-byte-per-suspended-task budget re-checked against the two-stack layout.

**For L6:** B0 is at 0.79 to 1.02x Lua in the interpreter and B1 has 13x to 18x of headroom, so the JIT stays conditional ("only if B1 or B2 miss"); `become` may replace the optimizer's tail-call reliance.

**What changed in the proposal:** see "Deviations (L0)" at the end of [language-proposal.md](language-proposal.md).

## 11. Beads

L0 closes `gobo-i2v.1`. Follow-ups, each filed as a child of the epic `gobo-i2v`, labelled with the session that takes it: see `bd list --parent gobo-i2v` (titles start with the session, e.g. `L1: ...`).
