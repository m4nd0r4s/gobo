# Gobo G4: states with data, substates, computed states, input contexts (report)

Scope: bead `prism-studio-nq1.135` (and `gobo-du5`, the G1 state limits). Reference: [guide/input-and-states.md](guide/input-and-states.md).
Tests: `crates/gobo-core/tests/state.rs`, `bevy/bevy_gobo/tests/{state,state_g4,input}.rs`, `crates/gobo-lsp/tests/g4.rs`.

## What changed

| | G1 | G4 |
|---|---|---|
| state enums | at most 4 | 8 `@state`, 6 `@substate`, 6 `@computed` (one Bevy state type each; the cap is one constant per kind) |
| variants | unit only | `Level(n: int)`: `int`, `bool`, `string` data (Bevy needs `Hash + Eq`, so no floats) |
| hooks | `@on(enter(S::V))` | a **pattern**: `S::V`, `S::V(_)`, `S::V(2)`, `S::V(n)` (binds `n` for the body), `A or B` |
| `@in_state`, `run_if: state::is(..)` | a variant | the same patterns |
| `state::current()` | one enum, or `E::current()` | also by the expected type, a comparison, a `match` |
| substates, computed | none | `@substate(P)` (Bevy `SubStates`), `@computed(from: ..)` / `@when(..)` (Bevy `ComputedStates`) |
| input contexts | read and kept | `input::enable_context` / `disable_context` / `context_enabled` silence the actions of a context |

## Design

**Lowering.** A state enum is still an ordinary Gobo enum plus a generated `impl` (`state.rs` in `gobo-core`): `set(next)`,
`active() -> E?`, `entered_state()`, `exited_state()`, `exists()`, `current()`, all over four host functions
(`__set(slot, tag, ints, strs)`, `__tag`, `__int`, `__str`) that carry a variant's data as a list of ints (bools are 0/1) and
a list of strings. `state::is(P)`, `entered(P)`, `exited(P)` become `match E::active() { Some(P) => true, _ => false }`, so the
checker's own pattern machinery gives type, arity and exhaustiveness errors. A hook's bindings are
`let n = match E::entered_state() { Some(E::V(n)) => n, _ => return }` before the body (`gobo-syntax/lower.rs`,
`statepat.rs` turns the attribute's expression back into a pattern; the grammar has no pattern argument).

**Host.** `GoboState<N>`, `GoboSub<N>`, `GoboComputed<N>` are real Bevy `States`, `SubStates` and `ComputedStates`. Their
`should_exist` / `compute` are plain functions without a world, so the script's rules are data: a table (`Rules`) read through the
value of the root states (an `Arc` that takes no part in `Eq` and `Hash`, one per app, so apps in one process do not share it).
Changing a rule on hot reload writes a no-op transition message, which makes Bevy compute the dependent states again.

**Compute function.** A function written in Gobo cannot be the compute function: Bevy calls `compute(sources)` with no world and
no VM. The rule is declarative (`@computed(from: A or B and C)` and per-variant `@when(..)`), evaluated by the host.

**Substate reset.** Bevy resets a substate when its parent *stops* matching and matches again. `sync_states` also resets it when
the parent is entered anew while still matching (`Level(1)` to `Level(2)`), one frame later.

## Not done

A substate of a substate or of a computed state (the type-level dependency would be cyclic); a Gobo-written compute function;
more than 8/6/6 states (a constant and a line of types per slot); `float` data.
