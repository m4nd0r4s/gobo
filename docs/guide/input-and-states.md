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
| `Axis` | -1 to 1 | `KeyAxis(neg: [..], pos: [..])`, `PadAxis("LeftStickX")`, or any button binding (0 or 1) |
| `Vec2` | length at most 1 | `Keys(up: [..], down: [..], left: [..], right: [..])` (the composite WASD), `Stick("Left" or "Right")` |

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
| `last_pressed() -> string` | what was pressed this frame (the first key, mouse button or gamepad button) as the text `rebind` takes (`"key:KeyF"`), `""` when nothing was: a controls screen waits for it and rebinds |
| `rebind(a, "key:KeyF") -> bool` | replace the bindings of `a` by one (`key:`, `mouse:`, `pad:`, `padaxis:`, `stick:`); false if the text is not a binding |
| `bindings(a) -> [string]`, `reset_bindings(a)` | what is bound now (for a controls screen); back to the map's |

**Where it reads from.** Once a frame, after Bevy's own input systems (`InputActionSet`, in `PreUpdate`): `ButtonInput<KeyCode>`,
`ButtonInput<MouseButton>`, the `Gamepad` entities, the primary window's cursor and `AccumulatedMouseMotion`. The Studio's
embedded Play feeds those same resources (its virtual window turns forwarded events into Bevy's input messages), so a game
reads the same in the Studio. **A gamepad is not forwarded to the embedded Play** (the Studio's link sends keyboard and mouse
only; bead `prism-studio-cik`).

**From Rust** (tests, an autoplay): `GoboInput::inject("fire", Vec2::X)` drives an action instead of the devices until
`release`; order the system `.before(InputActionSet)`. `GoboInput::all_bindings()` is what a game saves to keep a player's
rebinding (writing it is the `save` module's job, G2).

## `state`: game states are Bevy `States`

```gobo
use state::{@state, @in_state}
use ecs::{@system, @on, @behaviour}

@state enum GameState { Menu, Playing, Paused, GameOver }       // the first variant is the initial state

@on(enter(GameState::Playing)) fn begin_round() { new_game() }   // the frame the state is entered
@on(exit(GameState::Playing))  fn end_round()   { }

@system(Update, run_if: state::is(GameState::Playing)) fn tick(dt: float) { .. }
@in_state(GameState::Playing) @system(Update) fn tick2(dt: float) { .. }       // the same, as an attribute

@in_state(GameState::Playing)                                    // a behaviour's update, fixed_update and late_update hooks
@behaviour struct Ship { .. }

fn pause() { state::set(GameState::Paused) }                     // applies at the start of the next frame
fn now() -> GameState { state::current() }                       // with one state enum; else GameState::current()
```

- Each `@state enum` takes a **slot** in the host: a real Bevy state `GoboState<N>` (`N` below 4, so a program declares at most four).
  Rust systems can read `State<GoboState<0>>`, use `in_state(..)` and `OnEnter(..)`, and `GoboStates::set(world, "GameState", "Paused")`
  drives one from Rust. The value held is the variant's *id*, the order the host first saw its name, so reordering variants
  in a reload does not move the game to another state.
- **Hot reload keeps the current state** (by variant name) and does not re-enter it.
- `state::set` is Bevy's `NextState`: `state::current()` and `state::is(..)` still say the old state for the rest of the frame.
  Hooks run in `Update`, the frame after the transition applied, before the script systems. A state set twice in a frame is
  entered once, with the last value. The initial state is entered on the first frame.
- With several state enums, `state::set(X::V)` and `state::is(X::V)` find the enum from the variant; `state::current()` needs
  `X::current()`.
- `time::pause()` and `time::resume()` stop and start game time (Bevy's `Time<Virtual>`: `dt` is 0 and `wait` does not
  advance): the usual `@on(enter(Paused))` and `@on(exit(Paused))` pair.
