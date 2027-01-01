//! G1: the `input` module: an action map (`.input.ron`) read in scripts as typed actions, from
//! Bevy's `ButtonInput` resources, injected from Rust, and rebound at run time. Headless.
use bevy::input::ButtonInput;
use bevy::input::keyboard::KeyCode;
use bevy::input::mouse::{
    AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButton, MouseScrollUnit,
};
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::schema::Value;

const MAP: &str = r#"
(
    actions: [
        (name: "move", kind: Vec2, bindings: [
            Keys(up: ["W", "ArrowUp"], down: ["S", "ArrowDown"], left: ["A", "ArrowLeft"], right: ["D", "ArrowRight"]),
            Stick("Left"),
        ]),
        (name: "fire", kind: Button, bindings: [Key("Space"), Mouse("Left"), Pad("South")]),
        (name: "zoom", kind: Axis, bindings: [KeyAxis(neg: ["Q"], pos: ["E"]), PadAxis("RightStickY"), Wheel("Y")]),
        (name: "pause_game", kind: Button, bindings: [Key("Escape")]),
    ],
)
"#;

const SRC: &str = r#"
use ecs::{@system, @resource, res}
use input::Action

@resource struct Seen {
    fire: bool = false,
    fired: int = 0,
    released: int = 0,
    mx: float = 0.0,
    my: float = 0.0,
    zoom: float = 0.0,
    pause: bool = false,
    pad: bool = false,
    dx: float = 0.0,
    last_f: bool = false,
    last_right: bool = false,
    last_none: bool = false,
}

@resource struct Cmd { rebind: bool = false, ok: bool = false, listed: int = 0, keep: bool = false, kept: bool = false, kept_len: int = 0, defaults: int = 0, bad: bool = true }

@system(Update)
fn read(dt: float) {
    var s = res<mut Seen>()
    s.fire = input::pressed(Action::Fire)
    if input::just_pressed(Action::Fire) { s.fired += 1 }
    if input::just_released(Action::Fire) { s.released += 1 }
    let m = input::vec2(Action::Move)
    s.mx = m.x
    s.my = m.y
    s.zoom = input::axis(Action::Zoom)
    s.pause = input::pressed(Action::PauseGame)
    s.pad = input::gamepad_connected()
    s.dx = input::mouse_delta().x
    let last = input::last_pressed()
    s.last_f = last == "key:KeyF"
    s.last_right = last == "mouse:Right"
    s.last_none = last == ""
    // a controls screen: the key pressed while it listens becomes the binding of `fire`
    if last == "key:KeyG" { input::rebind(Action::Fire, last); }
}

@system(Update)
fn rebinder(dt: float) {
    var c = res<mut Cmd>()
    if c.rebind {
        c.rebind = false
        c.ok = input::rebind(Action::Fire, "key:KeyF")
        c.listed = input::bindings(Action::Fire).len()
    }
    if c.keep {
        c.keep = false
        c.kept = input::set_bindings(Action::Fire, ["key:KeyH", "pad:West"])
        c.kept_len = input::bindings(Action::Fire).len()
        c.defaults = input::default_bindings(Action::Fire).len()
        c.bad = input::set_bindings(Action::Fire, [])
    }
}
"#;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::from_text(MAP));
    app.insert_resource(ButtonInput::<KeyCode>::default());
    app.insert_resource(ButtonInput::<MouseButton>::default());
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    let r = app.world_mut().gobo_load(SRC);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    app
}

fn res_value(app: &App, name: &str) -> Value {
    app.world()
        .resource::<GoboRuntime>()
        .resource_value(name)
        .unwrap_or_else(|| panic!("no resource {name}"))
}
fn seen(app: &App) -> Value {
    res_value(app, "Seen")
}
fn f(v: &Value, name: &str) -> f64 {
    v.field(name)
        .and_then(Value::as_f64)
        .unwrap_or_else(|| panic!("no float {name} in {v:?}"))
}
fn i(v: &Value, name: &str) -> i64 {
    v.field(name)
        .and_then(Value::as_i64)
        .unwrap_or_else(|| panic!("no int {name} in {v:?}"))
}
fn b(v: &Value, name: &str) -> bool {
    matches!(v.field(name), Some(Value::Bool(true)))
}
fn press(app: &mut App, k: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(k);
}
fn release(app: &mut App, k: KeyCode) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .release(k);
}

#[test]
fn buttons_axes_and_the_composite_wasd_read_from_the_devices() {
    let mut app = app();
    app.update();
    let s = seen(&app);
    assert!(!b(&s, "fire") && f(&s, "mx") == 0.0 && f(&s, "zoom") == 0.0);
    // a button: held, `just_pressed` once, `just_released` once
    press(&mut app, KeyCode::Space);
    app.update();
    app.update();
    let s = seen(&app);
    assert!(b(&s, "fire"));
    assert_eq!(i(&s, "fired"), 1, "just_pressed is one frame");
    release(&mut app, KeyCode::Space);
    app.update();
    let s = seen(&app);
    assert!(!b(&s, "fire"));
    assert_eq!(i(&s, "released"), 1);
    // another binding of the same action
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    assert!(b(&seen(&app), "fire"));
    // the composite: D alone is full right, D and W a diagonal of length 1
    press(&mut app, KeyCode::KeyD);
    app.update();
    let s = seen(&app);
    assert_eq!((f(&s, "mx"), f(&s, "my")), (1.0, 0.0));
    press(&mut app, KeyCode::KeyW);
    app.update();
    let s = seen(&app);
    assert!(
        (f(&s, "mx") - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3
            && (f(&s, "my") - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-3
    );
    press(&mut app, KeyCode::ArrowLeft);
    release(&mut app, KeyCode::KeyD);
    release(&mut app, KeyCode::KeyW);
    app.update();
    assert_eq!(f(&seen(&app), "mx"), -1.0);
    // an axis from two sets of keys, and an action named in snake case
    press(&mut app, KeyCode::KeyQ);
    press(&mut app, KeyCode::Escape);
    app.update();
    let s = seen(&app);
    assert_eq!(f(&s, "zoom"), -1.0);
    assert!(b(&s, "pause"));
    // the mouse
    app.insert_resource(AccumulatedMouseMotion {
        delta: Vec2::new(3.0, -1.0),
    });
    app.update();
    assert_eq!(f(&seen(&app), "dx"), 3.0);
    assert!(!b(&seen(&app), "pad"), "no gamepad is connected");
}

#[test]
fn the_wheel_is_an_axis_in_notches() {
    let mut app = app();
    let mut turn = |unit, y| {
        app.insert_resource(AccumulatedMouseScroll {
            unit,
            delta: Vec2::new(0.0, y),
        });
        app.update();
        f(&seen(&app), "zoom")
    };
    assert_eq!(turn(MouseScrollUnit::Line, 3.0), 3.0, "not clamped");
    assert_eq!(turn(MouseScrollUnit::Pixel, -20.0), -0.5);
    assert_eq!(turn(MouseScrollUnit::Line, 0.0), 0.0, "over in one frame");
    assert_eq!(Binding::parse("wheel:Y").unwrap().spec(), "wheel:Y");
    assert!(Binding::parse("wheel:Z").is_err());
}

#[test]
fn rust_can_drive_an_action_and_scripts_can_rebind_one() {
    let mut app = app();
    // injected: no device pressed, the action is
    app.world_mut()
        .resource_mut::<GoboInput>()
        .inject("fire", Vec2::X);
    app.world_mut()
        .resource_mut::<GoboInput>()
        .inject("move", Vec2::new(-1.0, 0.0));
    app.update();
    let s = seen(&app);
    assert!(b(&s, "fire"));
    assert_eq!(f(&s, "mx"), -1.0);
    app.world_mut().resource_mut::<GoboInput>().release_all();
    app.update();
    assert!(!b(&seen(&app), "fire"));
    // rebinding from a script: Space no longer fires, F does
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource("Cmd", "(rebind: true, ok: false, listed: 0)")
        .unwrap();
    app.update();
    let c = res_value(&app, "Cmd");
    assert!(b(&c, "ok"), "{c:?}");
    assert_eq!(i(&c, "listed"), 1);
    press(&mut app, KeyCode::Space);
    app.update();
    assert!(!b(&seen(&app), "fire"));
    press(&mut app, KeyCode::KeyF);
    app.update();
    assert!(b(&seen(&app), "fire"));
    assert_eq!(
        app.world().resource::<GoboInput>().bindings("fire"),
        vec!["key:KeyF".to_string()]
    );
    // and back
    app.world_mut().resource_mut::<GoboInput>().reset("fire");
    release(&mut app, KeyCode::KeyF);
    app.update();
    assert!(b(&seen(&app), "fire"), "Space is held again");
    // a bad binding changes nothing
    assert!(
        app.world_mut()
            .resource_mut::<GoboInput>()
            .rebind("fire", "key:Nope")
            .is_err()
    );
}

#[test]
fn a_misspelt_action_is_a_compile_error_and_a_bad_map_is_reported() {
    let mut app = app();
    let bad = SRC.replace("Action::PauseGame", "Action::PausGame");
    let r = app.world_mut().gobo_load(&bad);
    let why = r.rejected.expect("a misspelt action must not compile");
    assert!(why.contains("PausGame"), "{why}");
    // the map is checked when it is read
    assert!(
        GoboInput::from_ron("(actions: [(name: \"a\", kind: Button, bindings: [Key(\"Nope\")])])")
            .is_err()
    );
    assert!(
        GoboInput::from_ron("(actions: [(name: \"a\", kind: Button), (name: \"A\", kind: Axis)])")
            .is_err(),
        "two actions with one variant name"
    );
}

#[test]
fn last_pressed_names_the_key_just_pressed_in_the_spelling_rebind_takes() {
    let mut app = app();
    app.update();
    assert!(b(&seen(&app), "last_none"), "nothing pressed");
    press(&mut app, KeyCode::KeyF);
    app.update();
    let s = seen(&app);
    assert!(b(&s, "last_f") && !b(&s, "last_none"), "{s:?}");
    // only the frame it was pressed
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    app.update();
    assert!(b(&seen(&app), "last_none"));
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Right);
    app.update();
    assert!(b(&seen(&app), "last_right"));
    // the text is what `rebind` takes: a script rebinds `fire` to the key it captured
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear();
    press(&mut app, KeyCode::KeyG);
    app.update();
    assert_eq!(
        app.world().resource::<GoboInput>().bindings("fire"),
        vec!["key:KeyG"]
    );
}

#[test]
fn invert_and_a_per_action_dead_zone() {
    let mut app = app();
    let map = r#"(actions: [
        (name: "move", kind: Vec2, bindings: [Keys(up: ["W"], down: ["S"], left: ["A"], right: ["D"])], invert: true),
        (name: "fire", kind: Button, bindings: [Key("Space")]),
        (name: "zoom", kind: Axis, bindings: [KeyAxis(neg: ["Q"], pos: ["E"])], invert: true, deadzone: Some(0.5)),
        (name: "pause_game", kind: Button, bindings: [Key("Escape")]),
    ])"#;
    let n = app
        .world_mut()
        .resource_mut::<GoboInput>()
        .reload(map)
        .expect("same actions: taken");
    assert!(n >= 2, "{n} changed");
    press(&mut app, KeyCode::KeyE);
    press(&mut app, KeyCode::KeyW);
    app.update();
    app.update();
    let s = seen(&app);
    assert_eq!(f(&s, "zoom"), -1.0, "an inverted axis");
    assert_eq!(f(&s, "my"), -1.0, "an inverted vec2 flips y");
    assert_eq!(f(&s, "mx"), 0.0);
}

#[test]
fn a_changed_map_is_taken_into_the_running_game_but_new_names_need_a_restart() {
    let mut app = app();
    press(&mut app, KeyCode::KeyF);
    app.update();
    assert!(!b(&seen(&app), "fire"));
    let map = MAP.replace(
        r#"Key("Space"), Mouse("Left")"#,
        r#"Key("F"), Mouse("Left")"#,
    );
    let n = app
        .world_mut()
        .resource_mut::<GoboInput>()
        .reload(&map)
        .unwrap();
    assert_eq!(n, 1);
    app.update();
    assert!(b(&seen(&app), "fire"), "the new binding drives the action");
    // an added action is refused, and says why
    let more = MAP.replace(
        r#"(name: "pause_game""#,
        r#"(name: "dash", kind: Button, bindings: []), (name: "pause_game""#,
    );
    let e = app
        .world_mut()
        .resource_mut::<GoboInput>()
        .reload(&more)
        .unwrap_err();
    assert!(e.contains("restart"), "{e}");
    // a bad map changes nothing
    assert!(
        app.world_mut()
            .resource_mut::<GoboInput>()
            .reload("(actions: [(")
            .is_err()
    );
    // a rebound action keeps the player's binding through a reload
    app.world_mut()
        .resource_mut::<GoboInput>()
        .rebind("fire", "key:KeyG")
        .unwrap();
    app.world_mut()
        .resource_mut::<GoboInput>()
        .reload(MAP)
        .unwrap();
    assert_eq!(
        app.world().resource::<GoboInput>().bindings("fire"),
        vec!["key:KeyG"]
    );
}

#[test]
fn the_live_resource_mirrors_the_actions() {
    let mut app = app();
    press(&mut app, KeyCode::Space);
    app.update();
    let live = app.world().resource::<InputLive>();
    let fire = live.actions.iter().find(|a| a.name == "fire").unwrap();
    assert!(fire.pressed && fire.x == 1.0 && fire.kind == "Button");
    assert_eq!(live.actions.len(), 4);
}

#[test]
fn the_file_is_watched_and_reloaded() {
    let dir = std::env::temp_dir().join(format!("gobo_input_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("g.input.ron");
    std::fs::write(&path, MAP).unwrap();
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::new(&path));
    app.insert_resource(ButtonInput::<KeyCode>::default());
    app.insert_resource(ButtonInput::<MouseButton>::default());
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app.update();
    // a later modification time
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(
        &path,
        MAP.replace(r#"Key("Space"), Mouse"#, r#"Key("F"), Mouse"#),
    )
    .unwrap();
    // the watcher looks four times a second of real time
    for _ in 0..40 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        app.update();
        if app.world().resource::<InputLive>().reloads > 0 {
            break;
        }
    }
    assert_eq!(app.world().resource::<InputLive>().reloads, 1);
    assert!(
        app.world()
            .resource::<GoboInput>()
            .bindings("fire")
            .contains(&"key:F".to_string())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

const CTX_MAP: &str = "(actions: [\
    (name: \"fire\", kind: Button, bindings: [Key(\"Space\")], context: \"game\"), \
    (name: \"accept\", kind: Button, bindings: [Key(\"Space\")], context: \"menu\"), \
    (name: \"quit\", kind: Button, bindings: [Key(\"Escape\")])])";

const CTX_SRC: &str = r#"
use ecs::{@system, @on, @resource, res}
use state::@state
use input::Action

@resource struct Seen { fire: bool = false, accept: bool = false, quit: bool = false, frame: int = 0, bad: int = 0 }

@state enum GameState { Menu, Level(n: int) }

@on(enter(GameState::Menu)) fn menu_in() { input::enable_context("menu"); input::disable_context("game") }
@on(enter(GameState::Level(_))) fn level_in() { input::disable_context("menu"); input::enable_context("game") }

@system(Update)
fn read(dt: float) {
    var s = res<mut Seen>()
    s.frame += 1
    s.fire = input::pressed(Action::Fire)
    s.accept = input::pressed(Action::Accept)
    s.quit = input::pressed(Action::Quit)
    if s.frame == 3 { state::set(GameState::Level(1)) }
}
"#;

#[test]
fn state_hooks_switch_input_contexts() {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::from_text(CTX_MAP));
    app.insert_resource(ButtonInput::<KeyCode>::default());
    app.insert_resource(ButtonInput::<MouseButton>::default());
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    let r = app.world_mut().gobo_load(CTX_SRC);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    press(&mut app, KeyCode::Space);
    press(&mut app, KeyCode::Escape);
    // the menu is the first state: `accept` reads the key, `fire` is silent, an action with no context always reads
    app.update();
    app.update();
    let s = seen(&app);
    assert!(b(&s, "accept") && !b(&s, "fire") && b(&s, "quit"), "{s:?}");
    // frame 3 asks for Level(1); the hook switches the contexts the frame it is entered
    app.update();
    app.update();
    app.update();
    let s = seen(&app);
    assert!(b(&s, "fire") && !b(&s, "accept") && b(&s, "quit"), "{s:?}");
    // Rust sees the same switch
    let inp = app.world().resource::<GoboInput>();
    assert!(inp.context_enabled("game") && !inp.context_enabled("menu"));
    assert_eq!(inp.contexts(), ["game", "menu"]);
}

#[test]
fn an_unknown_input_context_faults_with_the_known_names() {
    let mut inp = GoboInput::from_ron(CTX_MAP).unwrap();
    assert!(inp.set_context("menu", false) && !inp.context_enabled("menu"));
    assert!(!inp.set_context("nope", true));
}

#[test]
fn an_action_may_name_a_context_and_every_action_stays_live() {
    let input = GoboInput::from_ron(
        "(actions: [(name: \"fire\", kind: Button, bindings: [Key(\"Space\")], context: \"game\"), \
         (name: \"accept\", kind: Button, bindings: [Key(\"Space\")], context: \"menu\")])",
    )
    .unwrap();
    assert!(input.index("fire").is_some() && input.index("accept").is_some());
}

// ---- chords and one-direction rebinding (I9) ------------------------------------------------

const CHORD_MAP: &str = r#"(actions: [
    (name: "move", kind: Vec2, bindings: [Keys(up: ["W"], down: ["S"], left: ["A"], right: ["D"])]),
    (name: "dash", kind: Button, bindings: [Chord(mods: ["Shift"], key: "W")]),
    (name: "save", kind: Button, bindings: [Chord(mods: ["Ctrl", "Shift"], key: "S")]),
    (name: "zoom", kind: Axis, bindings: [KeyAxis(neg: ["Q"], pos: ["E"])]),
])"#;

fn chord_app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::from_text(CHORD_MAP));
    app.insert_resource(ButtonInput::<KeyCode>::default());
    app.insert_resource(ButtonInput::<MouseButton>::default());
    app
}
fn clear_keys(app: &mut App) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
}
fn st(app: &App, action: &str) -> ActionState {
    app.world().resource::<GoboInput>().state(action).unwrap()
}
fn last(app: &App) -> String {
    app.world().resource::<GoboInput>().last_pressed.clone()
}

#[test]
fn a_chord_needs_exactly_its_modifiers_and_takes_the_plain_key_from_the_other_bindings() {
    let mut app = chord_app();
    press(&mut app, KeyCode::KeyW);
    app.update();
    assert!(!st(&app, "dash").pressed, "W alone is not Shift+W");
    assert_eq!(st(&app, "move").value, Vec2::new(0.0, 1.0), "W walks");
    press(&mut app, KeyCode::ShiftRight);
    app.update();
    assert!(st(&app, "dash").pressed, "Shift (either side) + W");
    assert_eq!(
        st(&app, "move").value,
        Vec2::ZERO,
        "while the chord holds W, the plain W does not walk"
    );
    release(&mut app, KeyCode::KeyW);
    app.update();
    assert!(!st(&app, "dash").pressed);
    // Ctrl+Shift+S needs both, and no extra
    press(&mut app, KeyCode::KeyS);
    app.update();
    assert!(!st(&app, "save").pressed, "Shift alone is not Ctrl+Shift");
    press(&mut app, KeyCode::ControlLeft);
    app.update();
    assert!(st(&app, "save").pressed);
    press(&mut app, KeyCode::AltLeft);
    app.update();
    assert!(
        !st(&app, "save").pressed,
        "an extra modifier breaks the chord"
    );
}

#[test]
fn last_pressed_sees_a_key_that_went_down_between_two_polls_even_if_just_pressed_was_cleared() {
    let mut app = chord_app();
    app.update();
    // a script pressed the key, and the frame's clear ran before this system: the key is held but not "just pressed"
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyH);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear_just_pressed(KeyCode::KeyH);
    app.update();
    assert_eq!(last(&app), "key:KeyH", "down now, not down last frame");
    app.update();
    assert_eq!(
        last(&app),
        "",
        "a key that is only held is not pressed again"
    );
}

#[test]
fn last_pressed_reports_a_chord_and_a_lone_modifier_on_release() {
    let mut app = chord_app();
    app.update();
    press(&mut app, KeyCode::ShiftLeft);
    app.update();
    assert_eq!(last(&app), "", "a modifier alone says nothing yet");
    clear_keys(&mut app);
    press(&mut app, KeyCode::KeyW);
    app.update();
    assert_eq!(last(&app), "chord:Shift+KeyW");
    clear_keys(&mut app);
    release(&mut app, KeyCode::KeyW);
    release(&mut app, KeyCode::ShiftLeft);
    app.update();
    assert_eq!(
        last(&app),
        "",
        "the modifier was part of a chord: no key on release"
    );
    clear_keys(&mut app);
    // a modifier pressed and let go on its own is the key
    press(&mut app, KeyCode::ControlLeft);
    app.update();
    clear_keys(&mut app);
    release(&mut app, KeyCode::ControlLeft);
    app.update();
    assert_eq!(last(&app), "key:ControlLeft");
    // the spelling round-trips through rebind
    let mut inp = app.world_mut().resource_mut::<GoboInput>();
    inp.rebind("dash", "chord:Ctrl+Alt+KeyF").unwrap();
    assert_eq!(inp.bindings("dash"), vec!["chord:Ctrl+Alt+KeyF"]);
    assert!(inp.rebind("dash", "chord:KeyF").is_err(), "no modifier");
    assert!(inp.rebind("dash", "chord:Hyper+KeyF").is_err());
}

#[test]
fn rebinding_one_direction_keeps_the_others_and_survives_save_and_restore() {
    let mut app = chord_app();
    let mut inp = app.world_mut().resource_mut::<GoboInput>();
    assert_eq!(inp.slot("move", "up").unwrap(), vec!["W"]);
    inp.rebind("move", "up=key:KeyI").unwrap();
    assert_eq!(inp.slot("move", "up").unwrap(), vec!["KeyI"]);
    assert_eq!(
        inp.slot("move", "left").unwrap(),
        vec!["A"],
        "the rest stays"
    );
    inp.rebind("zoom", "pos=key:KeyR").unwrap();
    assert_eq!(inp.slot("zoom", "neg").unwrap(), vec!["Q"]);
    assert!(
        inp.rebind("move", "neg=key:KeyI").is_err(),
        "no `neg` on WASD"
    );
    assert!(
        inp.rebind("dash", "up=key:KeyI").is_err(),
        "no composite on `dash`"
    );
    assert!(
        inp.rebind("move", "up=mouse:Left").is_err(),
        "a direction takes a key"
    );
    assert!(inp.rebind("move", "up=key:Nope").is_err());
    // a composite is persisted too
    let saved = inp.rebound();
    let (name, specs) = saved
        .iter()
        .find(|(n, _)| n == "move")
        .expect("move is rebound");
    assert_eq!(specs, &vec!["keys:KeyI/S/A/D".to_string()]);
    let (specs, name) = (specs.clone(), name.clone());
    inp.reset("move");
    assert_eq!(inp.slot("move", "up").unwrap(), vec!["W"]);
    inp.restore(&name, &specs).unwrap();
    assert_eq!(inp.slot("move", "up").unwrap(), vec!["KeyI"]);
    // and the rebound key walks
    press(&mut app, KeyCode::KeyI);
    app.update();
    assert_eq!(st(&app, "move").value, Vec2::new(0.0, 1.0));
    release(&mut app, KeyCode::KeyI);
    press(&mut app, KeyCode::KeyW);
    app.update();
    assert_eq!(
        st(&app, "move").value,
        Vec2::ZERO,
        "the old key no longer walks"
    );
}

#[test]
fn a_chord_binding_reads_from_the_action_map_file() {
    let g = GoboInput::from_ron(CHORD_MAP).expect("reads");
    assert_eq!(g.bindings("save"), vec!["chord:Ctrl+Shift+S"]);
    assert!(
        GoboInput::from_ron(
            r#"(actions: [(name: "a", kind: Button, bindings: [Chord(mods: [], key: "W")])])"#
        )
        .is_err()
    );
}

// ---- pad chords ------------------------------------------------------------------------------

const PAD_MAP: &str = r#"(actions: [
    (name: "turn_left", kind: Button, bindings: [Pad("DPadLeft")]),
    (name: "belt2", kind: Button, bindings: [Key("2"), PadChord(hold: "LeftTrigger", button: "DPadLeft")]),
])"#;

#[test]
fn a_pad_chord_needs_both_buttons_and_takes_the_plain_button_from_the_other_bindings() {
    use bevy::input::gamepad::{Gamepad, GamepadButton};
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::from_text(PAD_MAP));
    app.insert_resource(ButtonInput::<KeyCode>::default());
    app.insert_resource(ButtonInput::<MouseButton>::default());
    let pad = app.world_mut().spawn(Gamepad::default()).id();
    let mut hold = |app: &mut App, button: GamepadButton, down: bool| {
        let mut e = app.world_mut().entity_mut(pad);
        let mut g = e.get_mut::<Gamepad>().unwrap();
        if down {
            g.digital_mut().press(button);
        } else {
            g.digital_mut().release(button);
        }
        app.update();
    };
    hold(&mut app, GamepadButton::DPadLeft, true);
    assert!(st(&app, "turn_left").pressed, "the D-pad alone turns");
    assert!(
        !st(&app, "belt2").pressed,
        "the D-pad alone is not the chord"
    );
    hold(&mut app, GamepadButton::LeftTrigger, true);
    assert!(st(&app, "belt2").pressed, "LB + D-pad left");
    assert!(
        !st(&app, "turn_left").pressed,
        "while the chord holds the D-pad, the plain button does nothing"
    );
    hold(&mut app, GamepadButton::DPadLeft, false);
    assert!(!st(&app, "belt2").pressed);
    let g = GoboInput::from_ron(PAD_MAP).expect("reads");
    assert_eq!(
        g.bindings("belt2"),
        vec!["key:2", "padchord:LeftTrigger+DPadLeft"]
    );
    assert!(
        GoboInput::from_ron(
            r#"(actions: [(name: "a", kind: Button, bindings: [PadChord(hold: "Nope", button: "South")])])"#
        )
        .is_err()
    );
}

#[test]
fn a_controls_screen_sets_the_whole_list_so_the_keyboard_and_the_pad_change_apart() {
    let mut app = app();
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource("Cmd", "(keep: true)")
        .unwrap();
    app.update();
    let c = res_value(&app, "Cmd");
    assert!(b(&c, "kept"), "{c:?}");
    assert_eq!(i(&c, "kept_len"), 2);
    assert_eq!(
        i(&c, "defaults"),
        3,
        "the map's own list is still there to compare with"
    );
    assert!(!b(&c, "bad"), "an empty list changes nothing");
    let input = app.world().resource::<GoboInput>();
    assert_eq!(
        input.bindings("fire"),
        vec!["key:KeyH".to_string(), "pad:West".to_string()]
    );
    assert_eq!(
        input.default_bindings("fire"),
        vec![
            "key:Space".to_string(),
            "mouse:Left".to_string(),
            "pad:South".to_string()
        ]
    );
    // the change is counted, so the save module keeps it
    assert!(input.rebound().iter().any(|(a, _)| a == "fire"));
    // a bad spelling changes nothing
    let mut input = app.world_mut().resource_mut::<GoboInput>();
    assert!(input.set_bindings("fire", &["key:Nope".into()]).is_err());
    assert!(input.set_bindings("nothing", &["key:KeyA".into()]).is_err());
    assert_eq!(input.bindings("fire").len(), 2);
}
