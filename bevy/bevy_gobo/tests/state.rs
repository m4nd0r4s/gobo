//! G1: `@state enum` is a Bevy `States` slot: `state::set` applies next frame, `@on(enter/exit)`
//! hooks run the frame of the transition, `@in_state` and `run_if: state::is(..)` gate systems,
//! and a hot reload keeps the current state (by the variant's name).
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::schema::Value;

const SRC: &str = r#"
use state::{@state, @in_state}
use ecs::{@system, @on, @resource, res}

@resource struct Log {
    frame: int = 0,
    menu_in: int = 0,
    play_in: int = 0,
    play_out: int = 0,
    ticks: int = 0,
    paused_ticks: int = 0,
    now: int = 0,
}

@state enum GameState { Menu, Playing, Paused }

@on(enter(GameState::Menu)) fn menu_in() { var l = res<mut Log>(); l.menu_in += 1 }
@on(enter(GameState::Playing)) fn play_in() { var l = res<mut Log>(); l.play_in += 1 }
@on(exit(GameState::Playing)) fn play_out() { var l = res<mut Log>(); l.play_out += 1 }

@in_state(GameState::Playing) @system(Update)
fn tick(dt: float) { var l = res<mut Log>(); l.ticks += 1 }

@system(Update, run_if: state::is(GameState::Paused))
fn frozen(dt: float) { var l = res<mut Log>(); l.paused_ticks += 1 }

@system(Update)
fn driver(dt: float) {
    var l = res<mut Log>()
    l.frame += 1
    l.now = state::current() as int
    if l.frame == 3 { state::set(GameState::Playing) }
    if l.frame == 8 { state::set(GameState::Paused) }
    if l.frame == 12 { state::set(GameState::Playing) }
}
"#;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app
}

fn frames(app: &mut App, n: usize) {
    for _ in 0..n {
        app.update();
    }
}

fn log(app: &App) -> Value {
    app.world()
        .resource::<GoboRuntime>()
        .resource_value("Log")
        .expect("Log")
}

fn i(v: &Value, name: &str) -> i64 {
    v.field(name)
        .and_then(Value::as_i64)
        .unwrap_or_else(|| panic!("no int {name} in {v:?}"))
}

fn state_of(app: &App) -> Option<String> {
    app.world()
        .resource::<GoboStates>()
        .current(app.world(), "GameState")
}

#[test]
fn transitions_run_hooks_the_frame_they_happen_and_gate_systems() {
    let mut app = app();
    let r = app.world_mut().gobo_load(SRC);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    // the initial state is the first variant, and it is entered once
    frames(&mut app, 2);
    assert_eq!(state_of(&app).as_deref(), Some("Menu"));
    assert_eq!(i(&log(&app), "menu_in"), 1);
    assert_eq!(i(&log(&app), "play_in"), 0);
    assert_eq!(i(&log(&app), "ticks"), 0, "not Playing yet");
    // frame 3 asks for Playing; Bevy applies it at the start of frame 4
    frames(&mut app, 1);
    assert_eq!(
        state_of(&app).as_deref(),
        Some("Menu"),
        "set takes effect next frame"
    );
    frames(&mut app, 1);
    assert_eq!(state_of(&app).as_deref(), Some("Playing"));
    let l = log(&app);
    assert_eq!(i(&l, "play_in"), 1);
    assert_eq!(
        i(&l, "ticks"),
        1,
        "the gated system ran the frame it was entered"
    );
    frames(&mut app, 3);
    assert_eq!(i(&log(&app), "play_in"), 1, "entered once, not every frame");
    assert_eq!(i(&log(&app), "ticks"), 4);
    // frame 8 asks for Paused: Playing is left, the gate closes, the other opens
    frames(&mut app, 3);
    let l = log(&app);
    assert_eq!(state_of(&app).as_deref(), Some("Paused"));
    assert_eq!(i(&l, "play_out"), 1);
    let ticks = i(&l, "ticks");
    frames(&mut app, 2);
    let l = log(&app);
    assert_eq!(i(&l, "ticks"), ticks, "no ticks while paused");
    assert!(i(&l, "paused_ticks") >= 2);
    assert_eq!(i(&l, "now"), 2, "state::current() is the variant's number");
    // and back
    frames(&mut app, 4);
    let l = log(&app);
    assert_eq!(state_of(&app).as_deref(), Some("Playing"));
    assert_eq!(i(&l, "play_in"), 2);
    assert!(i(&l, "ticks") > ticks);
}

#[test]
fn a_hot_reload_keeps_the_current_state_even_when_the_variants_move() {
    let mut app = app();
    app.world_mut().gobo_load(SRC);
    frames(&mut app, 6);
    assert_eq!(state_of(&app).as_deref(), Some("Playing"));
    let entered = i(&log(&app), "play_in");
    // a new variant in front: every variant's number changes, the state does not
    let moved = SRC.replace(
        "enum GameState { Menu, Playing, Paused }",
        "enum GameState { Loading, Menu, Playing, Paused }",
    );
    let r = app.world_mut().gobo_load(&moved);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    frames(&mut app, 1);
    assert_eq!(state_of(&app).as_deref(), Some("Playing"));
    let l = log(&app);
    assert_eq!(i(&l, "now"), 2, "Playing is now variant 2");
    assert_eq!(
        i(&l, "play_in"),
        entered,
        "a reload does not re-enter the state"
    );
    // Rust drives it too
    let w = app.world_mut();
    let states = w.remove_resource::<GoboStates>().unwrap();
    assert!(states.set(w, "GameState", "Menu"));
    assert!(!states.set(w, "GameState", "Nope"));
    w.insert_resource(states);
    frames(&mut app, 1);
    assert_eq!(state_of(&app).as_deref(), Some("Menu"));
}

#[test]
fn more_than_the_slots_is_a_reload_error() {
    let mut app = app();
    let mut src = String::from("use state::@state\n");
    for n in 0..=MAX_ROOTS {
        src.push_str(&format!("@state enum S{n} {{ A, B }}\n"));
    }
    let r = app.world_mut().gobo_load(&src);
    assert!(
        r.rejected.as_deref().is_some_and(|w| w.contains("at most")),
        "{:?}",
        r.rejected
    );
}

#[test]
fn time_pause_and_resume_stop_game_time() {
    let mut app = App::new();
    app.add_plugins((bevy::time::TimePlugin, GoboPlugin));
    let src = r#"
use state::@state
use ecs::{@on, @system, @resource, res}
use time
@resource struct Seen { frame: int = 0 }
@state enum Round { Playing, Paused }
@system(Update)
fn driver(dt: float) {
    var s = res<mut Seen>()
    s.frame += 1
    if s.frame == 2 { state::set(Round::Paused) }
    if s.frame == 6 { state::set(Round::Playing) }
}
@on(enter(Round::Paused)) fn freeze() { time::pause() }
@on(exit(Round::Paused)) fn thaw() { time::resume() }
"#;
    let r = app.world_mut().gobo_load(src);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    let paused = |app: &App| app.world().resource::<Time<Virtual>>().is_paused();
    frames(&mut app, 2);
    assert!(!paused(&app));
    frames(&mut app, 1);
    assert!(paused(&app), "entering Paused stopped game time");
    frames(&mut app, 3);
    assert!(paused(&app));
    frames(&mut app, 1);
    assert!(!paused(&app), "leaving Paused started it again");
}
