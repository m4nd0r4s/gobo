# Gobo G1: lazy iterators, `input`, `state`, and Volley on them (report)

Scope: bead `gobo-3gk` (lazy iterators, query as a value) and the first two modules of the G-series, whose goal is *Volley at full
scope, written in 100% Gobo plus Prism Studio, with Rust holding only types* (bead `prism-studio-nq1.122`). Reference:
[guide/std.md](guide/std.md#iterators-g1) (iterators), [guide/input-and-states.md](guide/input-and-states.md),
[guide/host-modules.md](guide/host-modules.md). Tests: `crates/gobo-core/tests/{iterators,state,ecs}.rs`,
`bevy/bevy_gobo/tests/{ecs,state,input}.rs`, `crates/gobo-lsp/tests/protocol.rs`.

## 1. Lazy iterators (`gobo-3gk`)

**Decision: `Iter<T>` is a compile-time recipe, not a runtime value.** Closures capture by value and cannot hold the state of a
running iterator, heap `var` parameters do not exist (bead `.145`), and the bead demands no per-element allocation. So
`check/iter.rs` fuses a *source* (list, string, map, set, range, query), its *adapters* (`map filter filter_map enumerate take skip
take_while skip_while step_by inspect flat_map chain zip rev`) and its *consumer* (`collect count sum min max min_by max_by fold any
all find first last position for_each`, or a `for`) into **one loop** where the chain is consumed. A chain bound with `let` is a
recipe replayed at each use; a chain used as a value (argument, return, field) or `Iter<T>` in a type position is the list `[T]`
(bead `gobo-zps` for a true lazy value across calls).

**Query as a value.** A read-only `query<..>()` is the chain's source (`query<Hp>().map(|hp| hp.v).sum()`, rows with several items
are tuples). A `mut` query stays the iterable of a `for` (the write-back is the loop's commit) and takes only the adapters that
are guards of that loop (`filter take_while skip take`); anything else is E0271.

**One spelling.** The eager list methods (`xs.map(..)`, `filter`, `fold`, `any`, `all`, ...) are kept: list in, list out, fine for
short lists; `.iter()` is the way to chain or to stop early.

**Syntax added:** `(a..b)` and `(a..=b)` as a parenthesised expression (a range as a method receiver) and `|(a, b)|` closure
parameters. **Errors:** E0271 (mut query chain), E0114 for a method that is not an iterator's (`Iter<T>` is the type shown).
**LSP:** completion after `.iter()` offers the adapters and consumers; hover shows `Iter<T>`.

**Cost** (release, `0..n` filter+map+sum): hand-written `for` 9 ns an element; fused chain 26 ns (each closure is one VM call, not
yet inlined: bead `gobo-29b`); the eager list version 30 ns plus a list per step. The chain allocates nothing.

## 2. `input` (bevy_gobo)

An action map `assets/input/*.input.ron` (`Button`, `Axis`, `Vec2`; key, mouse, gamepad button and axis bindings; the composite
WASD) and the module `input` (`pressed just_pressed just_released axis vec2 mouse_position mouse_delta gamepad_connected rebind
bindings reset_bindings`). **Deviation from the brief:** actions are a generated `enum Action` (`input::pressed(Action::Fire)`), not
string literals, so a misspelling is a compile error and an LSP completion (decision record: bead `gobo-6gs`). Rust drives an
action with `GoboInput::inject` (autoplay, tests). **Studio:** the embedded Play's virtual window turns forwarded input into Bevy's
own messages (keyboard, mouse buttons, cursor, motion), so `input` works unchanged. **Gap:** a gamepad is not forwarded by the link
(`prism-studio-cik`). Persisting a rebind is G2's `save`.

## 3. `state` (bevy_gobo + core)

`@state enum Round { .. }` is an ordinary enum plus a slot of the host: a Bevy state `GoboState<N>` (const generic, four slots; G4 raised that and added data, substates and computed states: [language-g4.md](language-g4.md)).
`state::set / is / current`, `@on(enter(S::V))`, `@on(exit(S::V))`, `@in_state(S::V)` (on a system, or a behaviour) and
`run_if: state::is(S::V)` are lowered in the core (`sugar.rs`, `state.rs`, `gobo-syntax/lower.rs`) to plain Gobo over four host
functions; enter and exit hooks are systems guarded by what a Rust system, `sync_states`, recorded that frame. **Hot reload keeps the
state:** the slot is found by the enum's name and holds a variant id (stable by name). `time::pause()` / `time::resume()` were
added for the pause screen. `state::current()` without a type works with one state enum; otherwise `E::current()`. Limits (four
states, one transition per frame): bead `gobo-du5`, addressed in G4.

## 4. Volley

`assets/input/volley.input.ron` replaces the Rust `keyboard_input` and the `Pad` component's fields (`Pad` became the empty marker
`Player`); the autoplay feeds `move`, `fire` and `restart` through `GoboInput::inject`. `game.gobo` declares
`@state enum Round { Playing, Paused, Over }`: a new **pause** (P), `Over` entered when a round is won or lost, the ship gated
`@in_state(Round::Playing)`. `Game.phase` stays as the outcome record (`director.gobo`, edited by someone else, still reads it).
Headless autoplay clears the formation (1200 points) and restarts through the action. A gamepad drives the game outside the Studio.

## 5. Not done (follow-ups)

`gobo-29b` inline literal closures; `gobo-zps` first-class iterators across calls; `gobo-0pr` `for_each` on `mut` queries and nested
patterns in `for`; `gobo-f63` input: hot reload of `.input.ron`, persistence, Studio editor, wheel and touch; `gobo-du5` state
limits; `prism-studio-cik` forward the gamepad in embedded Play.
