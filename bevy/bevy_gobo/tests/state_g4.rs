//! G4: several `@state` enums at once, data-carrying variants, hooks that bind or match the data,
//! `@substate` (Bevy `SubStates`), `@computed` (Bevy `ComputedStates`), and a hot reload that keeps
//! the current state with its data.
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::schema::Value;

const SRC: &str = r#"
use state::{@state, @substate, @computed, @in_state}
use ecs::{@system, @on, @resource, res}

@resource struct Log {
    frame: int = 0,
    lvl_in: int = 0,
    last_n: int = 0,
    l1_in: int = 0,
    lvl_out: int = 0,
    ticks: int = 0,
    paused_in: int = 0,
    busy_in: int = 0,
    busy_out: int = 0,
    play: int = -1,
    level: int = -1,
    screen: int = 0,
}

@state enum GameState { Menu, Level(n: int), Victory }
@state enum MenuScreen { Main, Options }
@substate(GameState::Level(_)) enum Play { Running, Paused }
@computed(from: GameState::Victory or Play::Paused) enum Busy { Yes }

@on(enter(GameState::Level(n))) fn lvl_in() { var l = res<mut Log>(); l.lvl_in += 1; l.last_n = n }
@on(enter(GameState::Level(1))) fn l1_in() { var l = res<mut Log>(); l.l1_in += 1 }
@on(exit(GameState::Level(_))) fn lvl_out() { var l = res<mut Log>(); l.lvl_out += 1 }
@on(enter(Play::Paused)) fn paused_in() { var l = res<mut Log>(); l.paused_in += 1 }
@on(enter(Busy::Yes)) fn busy_in() { var l = res<mut Log>(); l.busy_in += 1 }
@on(exit(Busy::Yes)) fn busy_out() { var l = res<mut Log>(); l.busy_out += 1 }

@in_state(GameState::Level(_)) @system(Update)
fn tick(dt: float) { var l = res<mut Log>(); l.ticks += 1 }

@system(Update)
fn driver(dt: float) {
    var l = res<mut Log>()
    l.frame += 1
    l.play = if Play::exists() { Play::current() as int } else { -1 }
    l.level = match GameState::current() { GameState::Level(n) => n, _ => -1 }
    l.screen = MenuScreen::current() as int
    if l.frame == 3 { state::set(GameState::Level(1)) }
    if l.frame == 6 { state::set(Play::Paused) }
    if l.frame == 9 { state::set(GameState::Level(2)) }
    if l.frame == 12 { state::set(MenuScreen::Options) }
    if l.frame == 14 { state::set(GameState::Victory) }
    if l.frame == 17 { state::set(Play::Running) }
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

fn i(app: &App, name: &str) -> i64 {
    let v = log(app);
    v.field(name)
        .and_then(Value::as_i64)
        .unwrap_or_else(|| panic!("no int {name} in {v:?}"))
}

fn cur(app: &App, name: &str) -> Option<String> {
    app.world()
        .resource::<GoboStates>()
        .current(app.world(), name)
}

#[test]
fn several_states_data_substates_and_computed_states_work_together() {
    let mut app = app();
    let r = app.world_mut().gobo_load(SRC);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    frames(&mut app, 3);
    // the initial states: roots are in, the substate and the computed state are not
    assert_eq!(cur(&app, "GameState").as_deref(), Some("Menu"));
    assert_eq!(cur(&app, "MenuScreen").as_deref(), Some("Main"));
    assert_eq!(cur(&app, "Play"), None, "no level, no Play");
    assert_eq!(cur(&app, "Busy"), None);
    // Level(1) (asked at frame 3, applied at the start of 4): the hooks get the data
    frames(&mut app, 1);
    assert_eq!(cur(&app, "GameState").as_deref(), Some("Level"));
    assert_eq!(
        app.world()
            .resource::<GoboStates>()
            .ints(app.world(), "GameState"),
        vec![1]
    );
    assert_eq!(i(&app, "lvl_in"), 1);
    assert_eq!(i(&app, "last_n"), 1, "the hook bound n");
    assert_eq!(i(&app, "l1_in"), 1, "Level(1) matched");
    assert_eq!(
        cur(&app, "Play").as_deref(),
        Some("Running"),
        "the substate starts at its first variant"
    );
    assert_eq!(i(&app, "ticks"), 1, "@in_state(Level(_)) ran");
    // independent: the menu screen did not move
    assert_eq!(cur(&app, "MenuScreen").as_deref(), Some("Main"));
    // pause (frame 6): the computed state appears with it
    frames(&mut app, 3);
    assert_eq!(cur(&app, "Play").as_deref(), Some("Paused"));
    assert_eq!(i(&app, "paused_in"), 1);
    assert_eq!(cur(&app, "Busy").as_deref(), Some("Yes"));
    assert_eq!(i(&app, "busy_in"), 1);
    // Level(2) (frame 9) enters the parent anew: the substate starts over, the level hook sees 2
    frames(&mut app, 3);
    assert_eq!(i(&app, "lvl_in"), 2);
    assert_eq!(i(&app, "last_n"), 2);
    assert_eq!(i(&app, "l1_in"), 1, "Level(2) is not Level(1)");
    assert_eq!(i(&app, "lvl_out"), 1, "Level(1) was left for Level(2)");
    frames(&mut app, 2);
    assert_eq!(
        cur(&app, "Play").as_deref(),
        Some("Running"),
        "reset on parent enter"
    );
    assert_eq!(cur(&app, "Busy"), None);
    assert_eq!(i(&app, "busy_out"), 1);
    // the menu screen moves on its own
    frames(&mut app, 2);
    assert_eq!(cur(&app, "MenuScreen").as_deref(), Some("Options"));
    assert_eq!(cur(&app, "GameState").as_deref(), Some("Level"));
    // Victory (frame 14): Level is left, Play is gone, Busy is in through the other branch
    frames(&mut app, 3);
    assert_eq!(cur(&app, "GameState").as_deref(), Some("Victory"));
    assert_eq!(cur(&app, "Play"), None, "the parent left");
    assert_eq!(cur(&app, "Busy").as_deref(), Some("Yes"));
    assert_eq!(i(&app, "play"), -1);
    // setting a substate that does not exist is ignored (frame 17)
    frames(&mut app, 4);
    assert_eq!(cur(&app, "Play"), None);
}

#[test]
fn a_hot_reload_keeps_the_state_with_its_data_and_new_rules_apply() {
    let mut app = app();
    app.world_mut().gobo_load(SRC);
    frames(&mut app, 8);
    assert_eq!(cur(&app, "Play").as_deref(), Some("Paused"));
    let entered = i(&app, "lvl_in");
    // new variants in front of the data variant, a changed rule for Busy
    let moved = SRC
        .replace(
            "enum GameState { Menu, Level(n: int), Victory }",
            "enum GameState { Loading, Menu, Level(n: int), Victory }",
        )
        .replace(
            "@computed(from: GameState::Victory or Play::Paused)",
            "@computed(from: GameState::Victory or Play::Running)",
        );
    let r = app.world_mut().gobo_load(&moved);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    frames(&mut app, 1);
    assert_eq!(cur(&app, "GameState").as_deref(), Some("Level"));
    assert_eq!(
        app.world()
            .resource::<GoboStates>()
            .ints(app.world(), "GameState"),
        vec![1],
        "the data survived the reload"
    );
    assert_eq!(cur(&app, "Play").as_deref(), Some("Paused"));
    assert_eq!(
        i(&app, "lvl_in"),
        entered,
        "a reload does not re-enter the state"
    );
    assert_eq!(i(&app, "level"), 1);
    // Busy followed the new rule at once: Paused no longer counts
    assert_eq!(cur(&app, "Busy"), None);
}

#[test]
fn rust_can_set_a_state_with_data() {
    let mut app = app();
    app.world_mut().gobo_load(SRC);
    let w = app.world_mut();
    let states = w.remove_resource::<GoboStates>().unwrap();
    assert!(states.set_with(w, "GameState", "Level", vec![7], vec![]));
    w.insert_resource(states);
    frames(&mut app, 2);
    assert_eq!(i(&app, "last_n"), 7);
    assert_eq!(i(&app, "level"), 7);
}

const SCREENS: &str = r#"
use state::{@state, @substate}
use ecs::{@system, @resource, res}

@resource struct F { n: int = 0 }
@state enum G { Menu, Play }
@substate(G::Menu) enum Screen { Main, Options }

@system(Update)
fn drive(dt: float) {
    var f = res<mut F>()
    f.n += 1
    if f.n == 3 { state::set(G::Play) }
    // the parent and the substate in one frame: the screen it starts at
    if f.n == 5 { state::set(G::Menu); state::set(Screen::Options) }
    if f.n == 8 { state::set(G::Play) }
    // no parent about to match: nothing is kept for later
    if f.n == 10 { state::set(Screen::Options) }
    if f.n == 12 { state::set(G::Menu) }
}
"#;

#[test]
fn a_substate_can_be_set_in_the_frame_its_parent_is_entered_and_not_otherwise() {
    let mut app = app();
    let r = app.world_mut().gobo_load(SCREENS);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    frames(&mut app, 2);
    assert_eq!(cur(&app, "Screen").as_deref(), Some("Main"));
    frames(&mut app, 2); // frame 3 asked for Play, applied at 4
    assert_eq!(cur(&app, "G").as_deref(), Some("Play"));
    assert_eq!(cur(&app, "Screen"), None);
    frames(&mut app, 2); // frame 5 asked for Menu and Options
    assert_eq!(cur(&app, "G").as_deref(), Some("Menu"));
    assert_eq!(cur(&app, "Screen").as_deref(), Some("Options"));
    frames(&mut app, 4); // frame 8: Play again
    assert_eq!(cur(&app, "Screen"), None);
    frames(&mut app, 5); // frame 10 set Screen while it was absent; frame 12 brings it back
    assert_eq!(cur(&app, "G").as_deref(), Some("Menu"));
    assert_eq!(
        cur(&app, "Screen").as_deref(),
        Some("Main"),
        "the early request was dropped"
    );
}
