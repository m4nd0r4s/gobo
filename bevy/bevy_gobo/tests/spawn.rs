//! L4e: `spawn`, `despawn`, `insert`, `remove`, `insert_res(any expression)`, struct update syntax,
//! optional components and messages in both directions between scripts and Rust, headless.
use bevy::prelude::*;
use bevy_gobo::*;
use gobo::GoboData;
use gobo_core::schema::Value;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .capture_log(true);
    app
}
fn load(app: &mut App, src: &str) -> ReloadReport {
    let r = app.world_mut().gobo_load(src);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    r
}
fn frames(app: &mut App, n: usize) {
    for _ in 0..n {
        app.update();
    }
}
fn count<C: Component>(app: &mut App) -> usize {
    app.world_mut().query::<&C>().iter(app.world()).count()
}
fn log(app: &mut App) -> Vec<String> {
    app.world_mut().resource_mut::<GoboRuntime>().take_log()
}

#[derive(Component, GoboData, Default, Clone, Debug, PartialEq)]
#[gobo(component, name = "Hp", module = "")]
struct Hp {
    cur: f32,
    max: f32,
}

#[derive(Message, GoboData, Default, Clone, Debug, PartialEq)]
#[gobo(name = "Burst", module = "")]
struct Burst {
    hue: i32,
    size: f32,
}

#[derive(Message, GoboData, Default, Clone, Debug, PartialEq)]
#[gobo(name = "Poke", module = "")]
struct Poke {
    n: i32,
}

fn app_with_rust_types() -> App {
    let mut app = app();
    app.register_gobo_component::<Hp>()
        .register_gobo_message::<Burst>()
        .register_gobo_message::<Poke>();
    app
}

const SPAWNER: &str = r#"use bevy::Transform

use ecs::{query, res, insert_res, spawn, @component, @resource, @system}
use ecs::Entity
use math::Vec3
@component struct Bullet { vy: float = 1.0, hostile: bool = false }
@resource struct Wave { n: int = 0, last: Entity? = none }

@system(Update) fn fire() {
    let w = res<Wave>()
    if w.n < 3 {
        let e = spawn(Bullet { vy: 14.0 }, Transform { translation: Vec3::new(1.0, 1.0, 0.0) }, Hp { cur: 5.0, max: 9.0 })
        insert_res(Wave { n: w.n + 1, last: Some(e) })
    }
}


@system(Update, after: [fire]) fn fly(dt: float) {
    for (e, b, t) in query<Entity, mut Bullet, mut Transform>() {
        t.translation.y += b.vy * dt
        if t.translation.y > 1.5 { e.despawn() }
    }
}
"#;

#[test]
fn spawn_creates_entities_with_script_and_rust_components() {
    let mut app = app_with_rust_types();
    load(&mut app, SPAWNER);
    frames(&mut app, 1);
    assert_eq!(count::<Hp>(&mut app), 1);
    let (hp, t) = {
        let w = app.world_mut();
        let mut q = w.query::<(&Hp, &Transform)>();
        let (hp, t) = q.single(w).unwrap();
        (hp.clone(), *t)
    };
    assert_eq!(hp, Hp { cur: 5.0, max: 9.0 });
    // the script moved it in the same stage the spawn happened in
    assert!((t.translation.x - 1.0).abs() < 1e-6 && t.translation.y > 1.2);
    frames(&mut app, 6);
    // three spawned over three frames; each despawns one frame after crossing the line
    let wave = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Wave")
        .unwrap();
    assert_eq!(wave.field("n").and_then(Value::as_i64), Some(3));
    assert_eq!(count::<Hp>(&mut app), 0, "despawned after crossing y = 1.5");
}

#[test]
fn despawn_waits_for_the_end_of_the_stage() {
    let mut app = app();
    load(
        &mut app,
        r#"use log
use ecs::{query, @component, @system}
use ecs::Entity
@component struct Mark { n: int = 0 }
@system(Update) fn a() {
    for (e, m) in query<Entity, mut Mark>() {
        m.n += 1
        e.despawn()
        // still alive and readable until the stage ends
        if e.is_alive() and (e.get<Mark>() ?? Mark { n: -1 }).n >= 0 { log::info("alive after despawn") }
    }
}
"#,
    );
    let e = app.world_mut().spawn_empty().id();
    app.world_mut()
        .insert_script_component(e, "Mark", "()")
        .unwrap();
    frames(&mut app, 1);
    assert!(app.world().get_entity(e).is_err());
    assert_eq!(log(&mut app), vec!["alive after despawn".to_string()]);
}

#[test]
fn insert_remove_and_optional_get() {
    let mut app = app_with_rust_types();
    load(
        &mut app,
        r#"use log
use ecs::{query, @component, @system}
use ecs::Entity
@component struct Tag { }
@system(Update) fn t() {
    for (e, hp) in query<Entity, Hp>() {
        e.insert(Tag {})
        if let Some(h) = e.get<Hp>() { log::info("hp {h.cur}") }
        if e.get<Tag>() == none { log::info("no tag yet") }
        e.remove<Hp>()
    }
}
"#,
    );
    let e = app.world_mut().spawn(Hp { cur: 3.0, max: 4.0 }).id();
    frames(&mut app, 2);
    assert!(app.world().entity(e).get::<Hp>().is_none());
    let l = log(&mut app);
    assert_eq!(l, vec!["hp 3.0".to_string()], "{l:?}");
}

#[test]
fn insert_res_takes_variables_and_update_syntax() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{res, insert_res, @resource, @system}
@resource struct Game { score: int = 0, lives: int = 3, speed: float = 1.0 }
fn bumped(g: Game, by: int) -> Game { Game { score: g.score + by, ..g } }

@system(Update) fn s() {
    var g = res<mut Game>()
    g.lives -= 1
    insert_res(bumped(res<Game>(), 10))
    insert_res(Game { speed: 2.5, ..res<Game>() })
}
"#,
    );
    frames(&mut app, 2);
    let v = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Game")
        .unwrap();
    assert_eq!(v.field("score").and_then(Value::as_i64), Some(20));
    assert_eq!(v.field("lives").and_then(Value::as_i64), Some(1));
}

#[test]
fn a_wrong_value_for_insert_res_says_what_it_wanted() {
    let mut app = app();
    let r = app.world_mut().gobo_load(
        "use ecs::{insert_res, @resource, @system}\n\n@resource struct G { n: int = 0 }\nstruct P { x: float }\n@system(Update) fn s() {\n    let p = P { x: 1.0 }\n    insert_res(p)\n}\n",
    );
    let why = r.rejected.expect("must be rejected");
    assert!(
        why.contains("`insert_res` takes a value of a `resource` type, not `P`"),
        "{why}"
    );
    assert!(!why.contains("cannot find function"), "{why}");
}

const BURSTS: &str = r#"
use ecs::{send, @behaviour, @on}
@behaviour
struct Boom {
    var heard: int = 0
}

impl Boom {
    @on(update) fn update(var self, dt: float) { if self.heard < 100 { send(Burst { hue: 7, size: 2.5 }) } }
    @on(message) fn message(var self, p: Poke) { self.heard += p.n }
}
"#;

#[test]
fn scripts_send_rust_messages_and_rust_messages_reach_scripts() {
    let mut app = app_with_rust_types();
    #[derive(Resource, Default)]
    struct Seen(Vec<Burst>);
    app.init_resource::<Seen>().add_systems(
        Update,
        |mut r: MessageReader<Burst>, mut seen: ResMut<Seen>, mut pokes: MessageWriter<Poke>| {
            for b in r.read() {
                seen.0.push(b.clone());
            }
            pokes.write(Poke { n: 2 });
        },
    );
    load(&mut app, BURSTS);
    let e = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(e, "Boom", None).unwrap();
    frames(&mut app, 3);
    let seen = app.world().resource::<Seen>();
    assert!(seen.0.len() >= 2, "Rust got the bursts: {}", seen.0.len());
    assert!(seen.0.iter().all(|b| *b == Burst { hue: 7, size: 2.5 }));
    let v = app.world().behaviour_value(e, "Boom").unwrap();
    assert!(v.field("heard").and_then(Value::as_i64).unwrap() >= 2);
}

#[test]
fn a_script_spawns_an_entity_with_a_behaviour() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{spawn, @behaviour, @on}
@behaviour
struct Pulse {
    var ticks: int = 0
}

impl Pulse {
    @on(update) fn update(var self, dt: float) { self.ticks += 1 }
}
@behaviour
struct Maker {
    var made: bool = false
}

impl Maker {
    @on(update) fn update(var self, dt: float) {
        if not self.made {
            self.made = true
            spawn(Pulse);
        }
    }
}
"#,
    );
    let m = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(m, "Maker", None).unwrap();
    frames(&mut app, 4);
    let rt = app.world().resource::<GoboRuntime>();
    assert_eq!(rt.instance_count("Pulse"), 1);
}

#[test]
fn a_changed_export_default_reaches_the_instances_that_still_hold_the_old_one() {
    let mut app = app();
    let v1 = |gap: &str, label: &str| {
        format!(
            "use ecs::{{@behaviour, @on}}\n\n@behaviour\nstruct Gun {{\n    export gap: float = {gap}\n    export shots: int = 3\n    export tags: [int] = {label}\n    var n: int = 0\n}}\n\nimpl Gun {{\n    @on(update) fn update(var self, dt: float) {{ self.n += 1 }}\n}}\n"
        )
    };
    load(&mut app, &v1("0.5", "[1]"));
    let (a, b) = {
        let w = app.world_mut();
        (w.spawn_empty().id(), w.spawn_empty().id())
    };
    app.world_mut().add_behaviour(a, "Gun", None).unwrap();
    app.world_mut()
        .add_behaviour(b, "Gun", Some("(gap: 0.9)"))
        .unwrap();
    frames(&mut app, 2);
    let r = app.world_mut().gobo_load(&v1("0.2", "[2]"));
    assert!(r.rejected.is_none());
    let gap = |app: &App, e| {
        app.world()
            .behaviour_value(e, "Gun")
            .unwrap()
            .field("gap")
            .and_then(Value::as_f64)
            .unwrap()
    };
    assert_eq!(
        gap(&app, a),
        0.2,
        "still held the old default: follows the new one"
    );
    assert_eq!(gap(&app, b), 0.9, "set by the user: keeps its value");
    assert!(
        r.exports_updated.contains(&("Gun".into(), "gap".into(), 1)),
        "{:?}",
        r.exports_updated
    );
    assert!(
        r.exports_updated
            .contains(&("Gun".into(), "tags".into(), 2)),
        "{:?}",
        r.exports_updated
    );
    assert!(r.to_ron().contains("exports_updated"));
    assert!(r.to_string().contains("export defaults changed"));
}

#[test]
fn mut_bindings_write_back_after_each_change() {
    let mut app = app_with_rust_types();
    load(
        &mut app,
        r#"
use ecs::{res, @resource, @system, query, spawn}
use ecs::Entity

@resource struct Game { score: int = 0 }

@system(Update) fn s() {
    var game = res<mut Game>()
    game.score += 1
    if game.score > 100 { return }
    game.score += 1
    for e in query<Entity>(with: Hp) {
        if let Some(h) = e.get<mut Hp>() { h.cur += 1.0 }
    }
}
"#,
    );
    let e = app.world_mut().spawn(Hp { cur: 1.0, max: 9.0 }).id();
    frames(&mut app, 3);
    let v = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Game")
        .unwrap();
    assert_eq!(v.field("score").and_then(Value::as_i64), Some(6));
    assert_eq!(app.world().get::<Hp>(e).unwrap().cur, 4.0);
}

#[test]
fn despawn_all_removes_every_entity_with_a_component_at_the_end_of_the_stage() {
    let mut app = app_with_rust_types();
    load(
        &mut app,
        r#"
use ecs::{despawn_all, @system}

@system(Update) fn wipe(dt: float) { despawn_all<Hp>() }
"#,
    );
    for _ in 0..3 {
        app.world_mut().spawn(Hp { cur: 1.0, max: 1.0 });
    }
    let keep = app.world_mut().spawn(Transform::default()).id();
    assert_eq!(count::<Hp>(&mut app), 3);
    frames(&mut app, 1);
    assert_eq!(count::<Hp>(&mut app), 0);
    assert!(app.world().get_entity(keep).is_ok());
}

#[test]
fn a_system_with_run_if_runs_only_while_its_condition_holds() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{res, @resource, @system}

@resource struct Game { playing: bool = true, ticks: int = 0 }
fn playing() -> bool { res<Game>().playing }

@system(Update, run_if: playing) fn count(dt: float) {
    var g = res<mut Game>()
    g.ticks += 1
}
"#,
    );
    frames(&mut app, 3);
    let ticks = |app: &App| {
        app.world()
            .resource::<GoboRuntime>()
            .resource_value("Game")
            .unwrap()
            .field("ticks")
            .and_then(Value::as_i64)
    };
    assert_eq!(ticks(&app), Some(3));
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource("Game", "(playing: false, ticks: 3)")
        .unwrap();
    frames(&mut app, 3);
    assert_eq!(ticks(&app), Some(3), "stopped while playing is false");
}

#[test]
fn spawn_takes_a_behaviour_literal_with_export_values() {
    let src = r#"
use ecs::{spawn, query, Entity, @behaviour, @on, @system, @component}
use editor::@range
use math::Vec3

@behaviour
struct Ship {
    export @range(1, 20) speed: float = 9.0
    export lives: int = 3
    export home: Vec3 = Vec3::new(0.0, 0.0, 0.0)
    var cd: float = 0.5
}
impl Ship {
    @on(update) fn update(var self, dt: float) { self.cd += dt }
}

@component struct Spawner { }
@system(Update) fn go() {
    var n = 0
    for e in query<Entity>(with: Spawner) { n += 1 }
    if n == 0 {
        spawn(Ship { speed: 12.0, home: Vec3::new(1.0, 2.0, 3.0) }, Spawner {})
        spawn(Ship {}, Spawner {})
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    frames(&mut app, 3);
    let mut seen = Vec::new();
    for e in app
        .world_mut()
        .query::<Entity>()
        .iter(app.world())
        .collect::<Vec<_>>()
    {
        if let Some(Value::Struct(fs)) = app.world().behaviour_value(e, "Ship") {
            let get = |n: &str| {
                fs.iter()
                    .find(|(k, _)| k == n)
                    .map(|(_, v)| v.clone())
                    .unwrap()
            };
            seen.push((
                get("speed").as_f64().unwrap(),
                get("lives").as_i64().unwrap(),
            ));
        }
    }
    seen.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(
        seen,
        vec![(9.0, 3), (12.0, 3)],
        "the literal sets speed, the rest keep defaults"
    );
}

#[test]
fn remove_res_takes_a_resource_away_and_insert_res_puts_it_back() {
    let src = r#"
use ecs::{res, has_res, remove_res, insert_res, @resource, @system}
use log
@resource struct Wave { n: int = 7 }
@resource struct Seen { gone: int = 0, back: int = 0 }

@system(Update) fn cycle() {
    var s = res<mut Seen>()
    if has_res<Wave>() {
        if res<Wave>().n == 7 { remove_res<Wave>() }
        else { s.back += 1 }
    } else {
        s.gone += 1
        insert_res(Wave { n: 8 })
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    frames(&mut app, 1);
    // frame 1 removed it
    assert!(
        app.world()
            .resource::<GoboRuntime>()
            .resource_value("Wave")
            .is_none()
    );
    frames(&mut app, 1);
    // frame 2 saw it gone and inserted it again
    let v = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Wave")
        .unwrap();
    assert_eq!(v.field("n").unwrap().as_i64(), Some(8));
    frames(&mut app, 1);
    let v = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Seen")
        .unwrap();
    assert_eq!(v.field("gone").unwrap().as_i64(), Some(1));
    assert_eq!(v.field("back").unwrap().as_i64(), Some(1));
}

#[test]
fn a_field_without_a_default_does_not_take_the_others_away() {
    let src = r#"
use ecs::{res, @resource, @system}
use math::Vec3
@resource struct Guide { started: bool = false, at: Vec3, sight: float = 20.0 }
@resource struct Seen { sight: float = 0.0 }

@system(Update) fn look() {
    var seen = res<mut Seen>()
    seen.sight = res<Guide>().sight
}
"#;
    let mut app = app();
    load(&mut app, src);
    frames(&mut app, 1);
    let seen = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Seen")
        .unwrap();
    assert_eq!(seen.field("sight").unwrap().as_f64(), Some(20.0));
}
