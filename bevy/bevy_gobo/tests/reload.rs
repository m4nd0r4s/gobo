//! Hot reload with state, `@was`, the report, rejections; the fixed-step and late hooks.
use bevy::prelude::*;
use bevy_gobo::State;
use bevy_gobo::*;
use gobo_core::schema::Value;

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
fn f(v: &Value, n: &str) -> f64 {
    v.field(n)
        .and_then(Value::as_f64)
        .unwrap_or_else(|| panic!("{n} in {v:?}"))
}

const V1: &str = r#"
use ecs::{@behaviour, @on}
use editor::@range
@behaviour
struct Door {
    export @range(0, 180) open_angle: float = 90.0
    export locked: bool = false
    var openness: float = 0.0
    var hits: int = 0
    var scratch: int = 7
}

impl Door {
    @on(update) fn update(var self, dt: float) {
        self.openness += dt
        self.hits += 1
    }
}
"#;

/// Renames `open_angle` (with `@was`), widens `hits` to float, drops `scratch`, adds `speed`
/// and `on reload`.
const V2: &str = r#"
use ecs::{@behaviour, @on}
use editor::{@range, @was}
@behaviour
struct Door {
    export @was("open_angle") @range(0, 180) angle: float = 45.0
    export locked: bool = false
    export speed: float = 4.0
    var openness: float = 0.0
    var hits: float = 0.0
    var reloaded: int = 0
}

impl Door {
    @on(update) fn update(var self, dt: float) {
        self.openness += dt * self.speed
        self.hits += 1.0
    }
    @on(reload) fn reload(var self) { self.reloaded += 1 }
}
"#;

#[test]
fn reload_keeps_state_migrates_fields_and_reports_what_it_did() {
    let mut app = app();
    assert!(app.world_mut().gobo_load(V1).rejected.is_none());
    let e = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(e, "Door", Some("(open_angle: 120.0, locked: true)"))
        .unwrap();
    frames(&mut app, 30);
    let v = app.world().behaviour_value(e, "Door").unwrap();
    assert_eq!(v.field("hits"), Some(&Value::Int(30)));
    let open = f(&v, "openness");

    let rep = app.world_mut().gobo_load(V2);
    assert!(rep.rejected.is_none(), "{:?}", rep.rejected);
    assert_eq!(
        rep.renamed,
        [("Door".into(), "open_angle".into(), "angle".into())]
    );
    assert_eq!(
        rep.fields_migrated,
        [("Door".into(), "hits".into(), "int".into(), "float".into())]
    );
    assert!(
        rep.defaults_applied
            .contains(&("Door".into(), "speed".into()))
    );
    assert!(
        rep.defaults_applied
            .contains(&("Door".into(), "reloaded".into()))
    );
    assert_eq!(rep.dropped, [("Door".into(), "scratch".into())]);
    assert_eq!((rep.behaviours, rep.instances, rep.reload_hooks), (1, 1, 1));
    assert!(rep.ms < 1000.0);

    let v = app.world().behaviour_value(e, "Door").unwrap();
    assert_eq!(
        f(&v, "angle"),
        120.0,
        "the export moved to its new name with its value"
    );
    assert_eq!(v.field("locked"), Some(&Value::Bool(true)));
    assert_eq!(f(&v, "openness"), open, "a var is kept");
    assert_eq!(f(&v, "hits"), 30.0, "int widened to float");
    assert_eq!(f(&v, "speed"), 4.0, "a new field takes its default");
    assert_eq!(
        v.field("reloaded"),
        Some(&Value::Int(1)),
        "`on reload` ran after the migration"
    );
    // the new code runs on the old state
    frames(&mut app, 1);
    let v = app.world().behaviour_value(e, "Door").unwrap();
    assert!((f(&v, "openness") - (open + 4.0 / 60.0)).abs() < 1e-9);
    // the typed report, as the editor reads it
    let ron = rep.to_ron();
    assert!(
        ron.contains("renamed: [(\"Door\", \"open_angle\", \"angle\")]"),
        "{ron}"
    );
    assert!(ron.contains("dropped: [(\"Door\", \"scratch\")]"), "{ron}");
    assert!(
        rep.to_string()
            .starts_with("reloaded · 1 behaviours · 1 instances")
    );
    // and the scene form follows the new name
    let ron = app.world().behaviour_ron(e, "Door").unwrap();
    assert_eq!(ron, "(angle: 120.0, locked: true)");
}

#[test]
fn a_reload_with_an_error_changes_nothing() {
    let mut app = app();
    assert!(app.world_mut().gobo_load(V1).rejected.is_none());
    let e = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(e, "Door", None).unwrap();
    frames(&mut app, 3);
    let rep = app
        .world_mut()
        .gobo_load("use ecs::@behaviour\n\n@behaviour\nstruct Door { var x: int = \"no\" }");
    let why = rep.rejected.expect("rejected");
    assert!(why.contains("error"), "{why}");
    frames(&mut app, 3);
    let v = app.world().behaviour_value(e, "Door").unwrap();
    assert_eq!(
        v.field("hits"),
        Some(&Value::Int(6)),
        "the old version keeps running"
    );
    assert!(
        app.world()
            .gobo_problems()
            .iter()
            .any(|p| p.kind == ProblemKind::Reload)
    );
}

#[test]
fn layout_breaking_changes_are_rejected_with_an_explanation() {
    let mut app = app();
    assert!(
        app.world_mut()
            .gobo_load("use ecs::{@component, @behaviour}\n\n@component struct Health { hp: float = 1.0 }\n@behaviour\nstruct B { var x: int = 0 }")
            .rejected
            .is_none()
    );
    let e = app.world_mut().spawn_empty().id();
    app.world_mut()
        .insert_script_component(e, "Health", "(hp: 5.0)")
        .unwrap();
    // a behaviour that becomes a component
    let r = app
        .world_mut()
        .gobo_load("use ecs::@component\n\n@component struct Health { hp: float = 1.0 }\n@component struct B { x: int = 0 }");
    assert!(
        r.rejected
            .unwrap()
            .contains("`B` was a behaviour and is now a component")
    );
    // a component whose layout changes under a live entity
    let r = app.world_mut().gobo_load(
        "use ecs::{@component, @behaviour}\n\n@component struct Health { hp: float = 1.0, max: float = 2.0 }\n@behaviour\nstruct B { var x: int = 0 }",
    );
    let why = r.rejected.unwrap();
    assert!(
        why.contains("`Health` changed while 1 entities have it")
            || why.contains("layout of component `Health` changed while 1 entities"),
        "{why}"
    );
    // the component keeps working
    assert_eq!(
        app.world()
            .script_component_value(e, "Health")
            .unwrap()
            .field("hp"),
        Some(&Value::Float(5.0))
    );
}

#[test]
fn a_reload_gives_a_faulted_behaviour_another_chance() {
    let mut app = app();
    let bad = "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { var n: int = 0 }\n\nimpl B {\n @on(update) fn update(var self, dt: float) { self.n += 1\n let xs = [1]\n let z = xs[3] }\n}";
    assert!(app.world_mut().gobo_load(bad).rejected.is_none());
    let e = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(e, "B", None).unwrap();
    frames(&mut app, 3);
    assert_eq!(
        app.world().resource::<GoboRuntime>().state_of(e, "B"),
        Some(State::Faulted)
    );
    let good = "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { var n: int = 0 }\n\nimpl B {\n @on(update) fn update(var self, dt: float) { self.n += 1 }\n}";
    assert!(app.world_mut().gobo_load(good).rejected.is_none());
    frames(&mut app, 4);
    assert_eq!(
        app.world().resource::<GoboRuntime>().state_of(e, "B"),
        Some(State::Active)
    );
    assert_eq!(
        app.world().behaviour_value(e, "B").unwrap().field("n"),
        Some(&Value::Int(4))
    );
    assert!(app.world().gobo_problems().is_empty());
}

#[test]
fn a_queued_reload_is_applied_first_in_the_next_script_stage() {
    let mut app = app();
    assert!(app.world_mut().gobo_load(V1).rejected.is_none());
    let e = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(e, "Door", None).unwrap();
    frames(&mut app, 2);
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .queue_reload(V2);
    frames(&mut app, 1);
    let rep = app
        .world()
        .resource::<GoboRuntime>()
        .last_report
        .clone()
        .unwrap();
    assert_eq!(rep.renamed.len(), 1);
    // the same frame already ran the new code
    let v = app.world().behaviour_value(e, "Door").unwrap();
    assert_eq!(f(&v, "hits"), 3.0);
}

#[test]
fn player_move_runs_in_fixed_update_and_flag_follows_the_wind() {
    let mut app = app();
    app.world_mut().resource_mut::<GoboRuntime>().fixed_dt = 1.0 / 64.0;
    assert!(
        app.world_mut()
            .gobo_load(
                r#"use bevy::Transform
use math
use ecs::{query, @component, @system, @behaviour, @on}
use ecs::Entity
use math::{Quat, Vec3}
use editor::@range
@component struct Input { x: float, y: float }
@component struct Wind { strength: float = 0.0 }

@behaviour(requires: [Transform, Input])
struct PlayerMove {
    export @range(0, 20) speed: float = 4.0
}

impl PlayerMove {
    @on(fixed_update) fn fixed_update(var self, dt: float) {
        self.transform.translation = self.transform.translation + Vec3::new(self.input.x * self.speed * dt, 0.0, self.input.y * self.speed * dt)
    }
}

@system(Update) fn gusts(dt: float) {
    for w in query<mut Wind>() { w.strength = math::min(w.strength + dt, 1.0) }
}

@behaviour(requires: [Transform])
struct Flag {
    export wind: Entity
    var pull: float = 0.0
}

impl Flag {
    @on(change) fn change(var self, w: Wind, of: wind) { self.pull = w.strength }
    @on(late_update) fn late_update(var self, dt: float) {
        self.transform.rotation = Quat { x: 0.0, y: 0.0, z: self.pull, w: 1.0 }
    }
}
"#,
            )
            .rejected
            .is_none()
    );
    let p = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(p, "PlayerMove", Some("(speed: 8.0)"))
        .unwrap();
    app.world_mut()
        .insert_script_component(p, "Input", "(x: 1.0, y: -0.5)")
        .unwrap();
    app.update(); // starts it
    for _ in 0..64 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    let t = app.world().get::<Transform>(p).unwrap().translation;
    assert!(
        (t.x - 8.0).abs() < 1e-3 && (t.z + 4.0).abs() < 1e-3,
        "{t:?}"
    );

    let wind = app.world_mut().spawn_empty().id();
    app.world_mut()
        .insert_script_component(wind, "Wind", "()")
        .unwrap();
    let flag = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_scene_ids([("wind".to_string(), wind)].into());
    app.world_mut()
        .add_behaviour(flag, "Flag", Some(r#"(wind: Ref("wind"))"#))
        .unwrap();
    frames(&mut app, 30);
    let z = app.world().get::<Transform>(flag).unwrap().rotation.z;
    assert!(
        (z - 0.5).abs() < 1e-3,
        "half a second of gusts at one unit per second: {z}"
    );
}
