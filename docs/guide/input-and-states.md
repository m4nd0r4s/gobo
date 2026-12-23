# Input and states (G1)

Two host modules `bevy_gobo` provides. Both are typed at compile time: a misspelt action or state is an error with a
quick fix, not a runtime string lookup.

## `input`: named actions

A game declares its **actions** in an action map, `assets/input/<name>.input.ron`, and what drives each one:

```ron
(
    actions: [
        (name: "move", kind: Vec2, bindings: [
            Keys(up: ["W", "ArrowUp"], down: ["S", "ArrowDown"], left: ["A", "ArrowLeft"], right: ["D", "ArrowRight"]),
            Stick("Left"),
        ]),
        (name: "fire", kind: Button, bindings: [Key("Space"), Mouse("Left"), Pad("South")]),
        (name: "zoom", kind: Axis, bindings: [KeyAxis(neg: ["Q"], pos: ["E"]), PadAxis("RightStickY")]),
        (name: "pause_game", kind: Button, bindings: [Key("Escape"), Pad("Start")]),
    ],
)
```

| Kind | Value | Bindings |
|---|---|---|
| `Button` | pressed or not | `Key("Space")`, `Mouse("Left")`, `Pad("South")` (a gamepad button) |
| `Axis` | -1 to 1 | `KeyAxis(neg: [..], pos: [..])`, `PadAxis("LeftStickX")`, `Wheel("Y")`, or any button binding (0 or 1) |
| `Vec2` | length at most 1 | `Keys(up: [..], down: [..], left: [..], right: [..])` (the composite WASD), `Stick("Left" or "Right")` |

`Wheel("Y")` (or `"X"`) is how far the mouse wheel turned this frame, in notches (up is positive; 40 trackpad pixels are one
notch). It is not limited to -1..1 and is zero again on the next frame, so use it as a step (`zoom -= input::axis(Action::Zoom)`),
not times `dt`.

A `Button` can also be a chord: `Chord(mods: ["Shift"], key: "W")` (`Shift`, `Ctrl`, `Alt`, `Cmd`; either side of the keyboard; exactly the modifiers named must be held). While a chord is down, a plain binding of the same key stays quiet (Shift+W does not also walk forward).

An action may also say `deadzone: Some(0.2)` (sticks and axes under it are zero; the default is 0.15) and `invert: true`
(an axis is negated; a vec2's y is). Both mean something for `Axis` and `Vec2` only.

**Hot reload.** A running game watches its map file (four times a second) and takes a change of the bindings, kinds, dead
zones and `invert` at once, keeping what a player rebound and any injected action. Adding, removing or renaming an action
needs a restart (the scripts compiled against the action names): the game logs why and keeps the old map. `bevy_gobo::InputLive`
(a reflected resource, `world.get_resources`) mirrors every action's value, which is what the Studio's input editor shows in Play.

Key names are Bevy's `KeyCode` variants (`Space`, `ArrowUp`, `Enter`, `Escape`, `F5`, `ShiftLeft`, `Digit1`, `KeyW`); a bare letter
or digit is a key (`"W"`, `"1"`). Gamepad buttons are `South East North West LeftTrigger LeftTrigger2 RightTrigger
RightTrigger2 Select Start Mode LeftThumb RightThumb DPadUp DPadDown DPadLeft DPadRight`; axes `LeftStickX LeftStickY
RightStickX RightStickY LeftZ RightZ`. When several bindings drive an action, the strongest wins. The map is checked when
it is read (an unknown key, two actions with one name).

```rust
app.add_plugins((
    GoboPlugin,
    GoboInputPlugin::new("assets/input/game.input.ron"),   // after GoboPlugin, before the scripts load
    GoboScriptsPlugin::new("scripts").write_interface("scripts/host.goboi"),
));
```

The plugin writes `enum Action { Move, Fire, Zoom, PauseGame }` into the interface (`pause_game` becomes `PauseGame`), so
the editor completes it and a misspelling does not compile:

```gobo
use input::Action

@system(Update)
fn steer(dt: float) {
    let dir = input::vec2(Action::Move)                       // Vec2
    if input::just_pressed(Action::Fire) { fire() }
    if input::pressed(Action::Zoom) { zoom(input::axis(Action::Zoom)) }
    let at = input::mouse_position()                            // window pixels, origin top left
}
```

| Function | |
|---|---|
| `pressed(a)`, `just_pressed(a)`, `just_released(a)` | held; started this frame; ended this frame (an axis or vec2 is pressed past half way) |
| `axis(a) -> float`, `vec2(a) -> Vec2` | the value (a button is 0 or 1; `vec2` of an axis is `(x, 0)`) |
| `mouse_position() -> Vec2`, `mouse_delta() -> Vec2` | the cursor in window pixels; how far it moved this frame |
| `gamepad_connected() -> bool` | is a gamepad there |
| `last_pressed() -> string` | what was pressed this frame (the first key, mouse button or gamepad button) as the text `rebind` takes (`"key:KeyF"`; a key pressed with modifiers held is `"chord:Shift+KeyF"`, and a modifier let go on its own is `"key:ShiftLeft"`), `""` when nothing was: a controls screen waits for it and rebinds |
| `rebind(a, "key:KeyF") -> bool` | replace the bindings of `a` by one (`key:`, `mouse:`, `pad:`, `padaxis:`, `stick:`, `chord:Shift+KeyW`); false if the text is not a binding |
| `rebind(a, "up=key:KeyI") -> bool` | rebind one direction of the WASD-style binding of `a` and keep the rest (`up`, `down`, `left`, `right`; `neg`, `pos` of a `KeyAxis`); persisted by the `save` module like any rebind |
| `slot(a, "up") -> string` | the keys of one direction (`"KeyW,ArrowUp"`), for a controls screen |
| `bindings(a) -> [string]`, `reset_bindings(a)` | what is bound now (for a controls screen); back to the map's |
| `set_bindings(a, ["key:KeyF", "pad:West"]) -> bool` | replace the whole list in one go, so a controls screen with a keyboard column and a gamepad column changes one device and keeps the other (`rebind` leaves one binding); persisted like any rebind; false when a text is not a binding or the list is empty |
| `default_bindings(a) -> [string]` | the map's own list (what `reset_bindings` goes back to), to tell what the player changed |
| `enable_context(name)`, `disable_context(name)`, `context_enabled(name) -> bool` | switch the actions that name a `context` on and off (see below) |

**Where it reads from.** Once a frame, after Bevy's own input systems (`InputActionSet`, in `PreUpdate`): `ButtonInput<KeyCode>`,
`ButtonInput<MouseButton>`, the `Gamepad` entities, the primary window's cursor and `AccumulatedMouseMotion`. The Studio's
embedded Play feeds those same resources (its virtual window turns forwarded events into Bevy's input messages), so a game
reads the same in the Studio. **A gamepad is not forwarded to the embedded Play** (the Studio's link sends keyboard and mouse
only; bead `prism-studio-cik`).

**From Rust** (tests, an autoplay): `GoboInput::inject("fire", Vec2::X)` drives an action instead of the devices until
`release`; order the system `.before(InputActionSet)`. `GoboInput::all_bindings()` is what a game saves to keep a player's
rebinding (writing it is the `save` module's job, G2).

## `input` contexts

An action may name a **context** in the map (`context: "menu"`, `context: "game"`; the Studio's input editor counts a
shared key as a conflict only inside one). Every context starts on. A script switches them, usually from a state hook:

```gobo
@on(enter(GameState::Menu))     fn menu_in()  { input::enable_context("menu"); input::disable_context("game") }
@on(enter(GameState::Level(_))) fn level_in() { input::enable_context("game"); input::disable_context("menu") }
```

While a context is off its actions read as released (also an injected one), so `Space` can be `accept` in the menu and
`fire` in the game. Actions with no `context` are always on. `input::context_enabled(name)` asks. A name the map does not
use is a runtime fault that lists the names it does. From Rust: `GoboInput::set_context`, `context_enabled`, `contexts`.

## `state`: game states are Bevy `States`

```gobo
use state::{@state, @substate, @computed, @in_state}
use ecs::{@system, @on, @behaviour}

@state enum GameState { Menu, Level(n: int), Victory, GameOver }  // the first variant is the initial state
@state enum MenuScreen { Main, Options, Controls }                // another state, independent of the first
@substate(GameState::Level(_)) enum Play { Running, Paused }      // exists only inside a level
@computed(from: GameState::Level(_) or MenuScreen::Options) enum Busy { Yes }   // derived: never set

@on(enter(GameState::Level(n))) fn begin_level() { start(n) }     // the frame the state is entered; `n` is its data
@on(enter(GameState::Level(1))) fn tutorial()    { }              // or match the data: a number, `_`, `true`, a string
@on(exit(GameState::Level(_)))  fn end_level()   { }

@in_state(GameState::Level(_)) @system(Update) fn tick(dt: float) { .. }
@system(Update, run_if: state::is(Play::Paused)) fn frozen(dt: float) { .. }
@in_state(GameState::Level(_))                                    // a behaviour's update, fixed_update and late_update hooks
@behaviour struct Ship { .. }

fn next()  { state::set(GameState::Level(2)) }                    // applies at the start of the next frame
fn pause() { state::set(Play::Paused) }
fn level() -> int { match GameState::current() { GameState::Level(n) => n, _ => 0 } }
```

### Several states, data, patterns

- **Any number of `@state` enums** (at most eight roots, six substates, six computed states: a Bevy state is a Rust type, so
  the host compiles a fixed set of them; a ninth is a clear error at load). Each is its own Bevy state and moves on its own.
- **Data.** A variant may carry `int`, `bool` and `string` fields (`Level(n: int)`, `Save(slot: int, name: string)`),
  written positionally. A state is hashed and compared by Bevy, so a float (or a struct, a list) is an error (E0291).
  `state::set(GameState::Level(2))` sets one. Setting the state it is already in does not enter it again.
- **Patterns.** `@on(enter(P))`, `@on(exit(P))`, `@in_state(P)`, `run_if: state::is(P)` and `state::is(P)` take a pattern:
  `GameState::Menu`, `GameState::Level(_)`, `GameState::Level(2)`, a name that binds (`GameState::Level(n)`, in `enter` and
  `exit` hooks only: `n` is the data of the state entered or left), and `A or B` for either. `state::entered(P)` and
  `state::exited(P)` are the same asked inside a system. A pattern of the wrong arity is E0293 with the fix
  (`` `GameState::Level` carries 1 value, but the pattern gives 2 ``).
- **`state::current()`** needs to know the enum. It does when the context says so: `let g: GameState = state::current()`,
  a function that returns a state enum, a comparison with a variant (`state::current() == Play::Paused`), a `match` whose arms
  are variants of one enum, or when the program has only one root `@state`. Otherwise write `GameState::current()`. Every state
  enum gets `E::current()`, `E::active() -> E?`, `E::exists()` and (not a computed one) `E::set(v)`.

### Substates and computed states

- `@substate(P) enum Play { Running, Paused }` is a Bevy `SubStates`. It exists only while its parent (a root `@state`) matches
  `P` (`@substate(GameState::Level(_))`, or `A or B` of one enum). It starts at its first variant each time the parent is
  entered, also from `Level(1)` to `Level(2)`, which counts as entering the parent anew (the reset applies the frame after);
  `state::set(Play::Paused)` moves it; when the parent leaves it is gone (`@on(exit(Play::Paused))` fires, `Play::exists()` is
  false, `Play::current()` says its first variant). Setting a substate that does not exist is ignored, except in the frame its parent is set to a state that matches: `state::set(GameState::Menu); state::set(MenuScreen::Difficulty)` enters the menu on the difficulty screen.
  A substate of a substate is not supported (the parent is a root).
- `@computed(from: cond) enum Busy { Yes }` is a Bevy `ComputedStates`: it follows the states it is computed from and cannot be
  set. **Decision:** Bevy gives `compute` no world and no VM, so a function written in Gobo cannot be the compute function;
  the rule is declarative instead. `cond` is `or` of `and` of patterns of root states and substates
  (`A::X(_) and B::Y or C::Z`); `from:` names the condition of the first variant. An enum with several variants gives each a
  `@when(cond)` and the first whose condition holds is the state; when none holds the state does not exist:

  ```gobo
  @computed enum Layer {
      @when(GameState::Menu or GameState::GameOver) Menus,
      @when(GameState::Level(_) and Play::Paused)  PausedGame,
      @when(GameState::Level(_))                   Game,
  }
  ```
  A computed state is not set; a rule that names a computed state, an unknown enum or variant is an error (E0292, E0293, E0294).
  `@on(enter(Busy::Yes))`, `@in_state(Busy::Yes)` work as for any state; they fire when the *value* changes.
- **Rust.** Each is a real Bevy state: roots `State<GoboState<N>>`, substates `State<GoboSub<N>>`, computed
  `State<GoboComputed<N>>` (`N` is the order the host first saw the enum's name; `OnEnter(..)` of a root works too). The value is
  `StateVal { id, ints, strs }` (`id` is the variant's id: the order the host first saw its name, so reordering variants in a
  reload moves nothing). `GoboStates::current(world, "GameState")`, `ints(..)`, `exists(..)`, `set(..)` and `set_with(.., "Level", vec![2], vec![])`
  drive them from Rust.

### Timing, reload

- `state::set` is Bevy's `NextState`: `state::current()` and `state::is(..)` still say the old state for the rest of the frame.
  Hooks run in `Update`, the frame after the transition applied, before the script systems; substates and computed states
  transition in the same pass as their parents, so their hooks run in the same frame. A state set twice in a frame is entered once,
  with the last value. The initial state is entered on the first frame.
- **Hot reload keeps the current state, its data included** (a root by variant name, so new variants in front do not move it),
  does not re-enter it, and applies a changed `@substate` or `@computed` rule at once.
- `time::pause()` and `time::resume()` stop and start game time (Bevy's `Time<Virtual>`: `dt` is 0 and `wait` does not
  advance): the usual `@on(enter(Play::Paused))` and `@on(exit(Play::Paused))` pair.
- Limits left: eight roots, six substates, six computed states; a computed state is declarative; a substate's parent is a root;
  data is `int`, `bool` and `string`; one transition per state per frame (a second `set` the same frame replaces the first).
