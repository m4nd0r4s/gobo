//! Script systems, queries and filters, components, events, messages, change hooks, the
//! lifecycle, traps and the reflection bridge, headless.
use bevy::prelude::*;
use bevy_gobo::State;
use bevy_gobo::*;
use gobo::GoboData;
use gobo_core::schema::Value;
use std::collections::HashMap;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    // `take_log` reads what the scripts printed and logged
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
fn comp(app: &App, e: Entity, name: &str) -> Value {
    app.world().script_component_value(e, name).expect(name)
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
fn give(app: &mut App, e: Entity, name: &str, ron: &str) {
    app.world_mut()
        .insert_script_component(e, name, ron)
        .unwrap();
}

const HEALTH: &str = r#"use math
use ecs::{query, @component, @system}
use ecs::Entity
@component struct Health { max: float = 100.0, current: float = 100.0 }
@component struct Regen { per_second: float = 2.0 }
@component struct Dead { }

@system(Update) fn regenerate(dt: float) {
    for (health, regen) in query<mut Health, Regen>(without: Dead) {
        health.current = math::min(health.max, health.current + regen.per_second * dt)
    }
}


@system(Update, after: [regenerate]) fn reap() {
    for (e, health) in query<Entity, Health>(without: Dead) {
        if health.current <= 0.0 { e.insert(Dead {}) }
    }
}
"#;

#[test]
fn health_regenerates_and_the_dead_are_reaped() {
    let mut app = app();
    load(&mut app, HEALTH);
    let w = app.world_mut();
    let (a, b, c) = (
        w.spawn_empty().id(),
        w.spawn_empty().id(),
        w.spawn_empty().id(),
    );
    give(&mut app, a, "Health", "(current: 50.0)");
    give(&mut app, a, "Regen", "(per_second: 60.0)");
    give(&mut app, b, "Health", "(current: 0.0)");
    give(&mut app, c, "Health", "(current: 5.0)");
    give(&mut app, c, "Regen", "(per_second: 60.0)");
    give(&mut app, c, "Dead", "()");
    frames(&mut app, 30);
    // 60 hp/s for half a second heals 30 of the 50 missing, capped at max
    let ha = comp(&app, a, "Health");
    assert!((f(&ha, "current") - 80.0).abs() < 1e-6, "{ha:?}");
    frames(&mut app, 60);
    assert!(
        (f(&comp(&app, a, "Health"), "current") - 100.0).abs() < 1e-9,
        "capped at max"
    );
    // b had 0 hp: reaped (`insert(e, Dead {})` from a script)
    let dead = app
        .world()
        .resource::<GoboRuntime>()
        .component_id("Dead")
        .unwrap();
    assert!(app.world().entity(b).contains_id(dead));
    // c was already dead: `without: Dead` kept it out of regeneration
    assert_eq!(f(&comp(&app, c, "Health"), "current"), 5.0);
}

#[test]
fn a_changed_filter_sees_only_what_changed_since_the_system_last_ran() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{query, @component, @system}
@component struct Hit { count: int = 0 }
@component struct Log { seen: int = 0 }
@system fn watch() {
    for (log, hit) in query<mut Log, Hit>(changed: Hit) { log.seen += 1 }
}
"#,
    );
    let e = app.world_mut().spawn_empty().id();
    give(&mut app, e, "Hit", "()");
    give(&mut app, e, "Log", "()");
    frames(&mut app, 1);
    assert_eq!(
        i(&comp(&app, e, "Log"), "seen"),
        1,
        "an added component counts as changed"
    );
    frames(&mut app, 5);
    assert_eq!(
        i(&comp(&app, e, "Log"), "seen"),
        1,
        "nothing changed: the system skips the entity"
    );
    give(&mut app, e, "Hit", "(count: 3)");
    frames(&mut app, 1);
    assert_eq!(i(&comp(&app, e, "Log"), "seen"), 2);
    frames(&mut app, 3);
    assert_eq!(
        i(&comp(&app, e, "Log"), "seen"),
        2,
        "the system's own write to Log is not a Hit change"
    );
}

#[test]
fn added_and_removed() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{query, removed, @component, @system}
use ecs::Entity
@component struct Marker { }
@component struct Stats { added: int = 0, removed: int = 0 }
@system fn count() {
    for s in query<mut Stats>() {
        for e in query<Entity>(added: Marker) { s.added += 1 }
        for e in removed<Marker>() { s.removed += 1 }
    }
}
"#,
    );
    let stats = app.world_mut().spawn_empty().id();
    give(&mut app, stats, "Stats", "()");
    let ms: Vec<Entity> = (0..3).map(|_| app.world_mut().spawn_empty().id()).collect();
    for m in &ms[..2] {
        give(&mut app, *m, "Marker", "()");
    }
    frames(&mut app, 1);
    assert_eq!(i(&comp(&app, stats, "Stats"), "added"), 2);
    frames(&mut app, 2);
    assert_eq!(
        i(&comp(&app, stats, "Stats"), "added"),
        2,
        "added is once per entity"
    );
    give(&mut app, ms[2], "Marker", "()");
    let cid = app
        .world()
        .resource::<GoboRuntime>()
        .component_id("Marker")
        .unwrap();
    app.world_mut().entity_mut(ms[0]).remove_by_id(cid);
    frames(&mut app, 1);
    let s = comp(&app, stats, "Stats");
    assert_eq!((i(&s, "added"), i(&s, "removed")), (3, 1));
    frames(&mut app, 2);
    assert_eq!(
        i(&comp(&app, stats, "Stats"), "removed"),
        1,
        "a removal is seen once"
    );
}

#[test]
fn health_bar_reacts_to_changes_not_to_frames() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{@component, @behaviour, @on}
use ecs::Entity
use editor::@range
@component struct Health { max: float = 100.0, current: float = 100.0 }
@behaviour
struct HealthBar {
    export owner: Entity
    export @range(0, 1) smoothing: float = 0.15
    var shown: float = 0.0
    var changes: int = 0
}

impl HealthBar {
    @on(change) fn change(var self, h: Health, of: owner) {
        self.shown = h.current / h.max
        self.changes += 1
    }
}
"#,
    );
    let target = app.world_mut().spawn_empty().id();
    give(&mut app, target, "Health", "(current: 50.0)");
    let bar = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_scene_ids(HashMap::from([
            ("player".to_string(), target),
            ("hud.bar".to_string(), bar),
        ]));
    app.world_mut()
        .add_behaviour(
            bar,
            "HealthBar",
            Some(r#"(owner: Ref("player"), smoothing: 0.5)"#),
        )
        .unwrap();
    frames(&mut app, 4);
    let v = app.world().behaviour_value(bar, "HealthBar").unwrap();
    assert_eq!(
        (f(&v, "shown"), i(&v, "changes")),
        (0.5, 1),
        "once, when it was added"
    );
    give(&mut app, target, "Health", "(current: 25.0)");
    frames(&mut app, 4);
    let v = app.world().behaviour_value(bar, "HealthBar").unwrap();
    assert_eq!((f(&v, "shown"), i(&v, "changes")), (0.25, 2));
    // the scene round trip: sparse, with the entity reference by its id path
    let ron = app.world().behaviour_ron(bar, "HealthBar").unwrap();
    assert_eq!(ron, r#"(owner: Ref("player"), smoothing: 0.5)"#);
}

#[test]
fn pickups_send_messages_and_despawn_with_a_destroy_hook() {
    let mut app = app();
    load(
        &mut app,
        r#"use log
use ecs::{send, @message, @event, @behaviour, @on}
@event struct Touched { }
@message struct Collected { value: int }

@behaviour
struct Pickup {
    export value: int = 10
}

impl Pickup {
    @on(event) fn event(var self, e: Touched) {
        send(Collected { value: self.value })
        despawn(self.entity)
    }
    @on(destroy) fn destroy(var self) { log::info("pickup destroyed") }
}

@behaviour
struct ScoreBoard {
    var total: int = 0
    var seen: int = 0
}

impl ScoreBoard {
    @on(message) fn message(var self, m: Collected) {
        self.total += m.value
        self.seen += 1
    }
}
"#,
    );
    let board = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(board, "ScoreBoard", None)
        .unwrap();
    let ps: Vec<Entity> = (0..3).map(|_| app.world_mut().spawn_empty().id()).collect();
    for (n, p) in ps.iter().enumerate() {
        let ron = format!("(value: {})", 10 * (n + 1));
        app.world_mut()
            .add_behaviour(*p, "Pickup", Some(&ron))
            .unwrap();
    }
    frames(&mut app, 2);
    for p in &ps[..2] {
        app.world_mut()
            .resource_mut::<GoboRuntime>()
            .send_event("Touched", *p, &Value::Struct(vec![]))
            .unwrap();
    }
    frames(&mut app, 2);
    let v = app.world().behaviour_value(board, "ScoreBoard").unwrap();
    assert_eq!((i(&v, "total"), i(&v, "seen")), (30, 2));
    assert!(
        app.world().get_entity(ps[0]).is_err(),
        "despawned by the script"
    );
    assert!(app.world().get_entity(ps[2]).is_ok());
    let log = app.world_mut().resource_mut::<GoboRuntime>().take_log();
    assert_eq!(
        log.iter().filter(|l| *l == "pickup destroyed").count(),
        2,
        "{log:?}"
    );
    assert_eq!(
        app.world()
            .resource::<GoboRuntime>()
            .instance_count("Pickup"),
        1
    );
}

#[test]
fn a_trap_disables_only_that_behaviour_and_is_a_problem() {
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{@behaviour, @on}
@behaviour
struct Boom {
    export explode: bool = false
    var n: int = 0
}

impl Boom {
    @on(update) fn update(var self, dt: float) {
        self.n += 1
        if self.explode {
            let xs = [1]
            let z = xs[5]
        }
    }
}
"#,
    );
    let (bad, good) = {
        let w = app.world_mut();
        let (bad, good) = (w.spawn_empty().id(), w.spawn_empty().id());
        w.add_behaviour(bad, "Boom", Some("(explode: true)"))
            .unwrap();
        w.add_behaviour(good, "Boom", None).unwrap();
        (bad, good)
    };
    frames(&mut app, 5);
    let rt = app.world().resource::<GoboRuntime>();
    assert_eq!(rt.state_of(bad, "Boom"), Some(State::Faulted));
    assert_eq!(rt.state_of(good, "Boom"), Some(State::Active));
    let v = app.world().behaviour_value(good, "Boom").unwrap();
    assert_eq!(i(&v, "n"), 5, "the rest of the game keeps running");
    let v = app.world().behaviour_value(bad, "Boom").unwrap();
    assert_eq!(i(&v, "n"), 0, "the failed hook left no half-written state");
    let problems = app.world().gobo_problems();
    assert_eq!(
        problems.len(),
        1,
        "reported once, not every frame: {problems:?}"
    );
    assert_eq!(problems[0].kind, ProblemKind::BehaviourFault);
    assert_eq!(problems[0].entity, Some(bad));
    assert!(
        problems[0].message.contains("out of bounds"),
        "{}",
        problems[0].message
    );
    assert!(app.world_mut().resume_behaviour(bad, "Boom"));
    assert_eq!(
        app.world().resource::<GoboRuntime>().state_of(bad, "Boom"),
        Some(State::Active)
    );
    assert!(app.world().gobo_problems().is_empty());
}

#[test]
fn lifecycle_order_enable_disable_and_removal() {
    let mut app = app();
    load(
        &mut app,
        r#"use log
use ecs::{@behaviour, @on}
@behaviour
struct Life {
    var ticks: int = 0
}

impl Life {
    @on(enable) fn enable(var self) { log::info("enable") }
    @on(start) fn start(var self) { log::info("start") }
    @on(update) fn update(var self, dt: float) { self.ticks += 1 }
    @on(disable) fn disable(var self) { log::info("disable") }
    @on(destroy) fn destroy(var self) { log::info("destroy") }
}
"#,
    );
    let e = app.world_mut().spawn_empty().id();
    app.world_mut().add_behaviour(e, "Life", None).unwrap();
    frames(&mut app, 3);
    assert!(app.world_mut().set_behaviour_enabled(e, "Life", false));
    frames(&mut app, 3);
    let v = app.world().behaviour_value(e, "Life").unwrap();
    assert_eq!(i(&v, "ticks"), 3, "a disabled behaviour does not update");
    assert!(app.world_mut().set_behaviour_enabled(e, "Life", true));
    frames(&mut app, 2);
    assert!(app.world_mut().remove_behaviour(e, "Life"));
    frames(&mut app, 1);
    let log = app.world_mut().resource_mut::<GoboRuntime>().take_log();
    assert_eq!(log, ["enable", "start", "disable", "enable", "destroy"]);
    assert_eq!(
        app.world().resource::<GoboRuntime>().instance_count("Life"),
        0
    );
}

#[test]
fn requires_inserts_the_required_components_and_writes_only_real_changes() {
    let mut app = app();
    load(
        &mut app,
        r#"use bevy::Transform

use ecs::{@behaviour, @on}
use math::Vec3
@behaviour(requires: [Transform])
struct Spin {
    export speed: float = 0.0
}

impl Spin {
    @on(update) fn update(var self, dt: float) { self.transform.translation = self.transform.translation + Vec3::new(self.speed * dt, 0.0, 0.0) }
}
"#,
    );
    let e = app.world_mut().spawn_empty().id();
    assert!(app.world().get::<Transform>(e).is_none());
    app.world_mut().add_behaviour(e, "Spin", None).unwrap();
    assert!(
        app.world().get::<Transform>(e).is_some(),
        "a Required Component: inserted with its default"
    );
    frames(&mut app, 2);
    let t0 = app
        .world()
        .entity(e)
        .get_change_ticks::<Transform>()
        .unwrap();
    frames(&mut app, 3);
    let t1 = app
        .world()
        .entity(e)
        .get_change_ticks::<Transform>()
        .unwrap();
    assert_eq!(
        t0.changed, t1.changed,
        "speed 0: the script wrote nothing, so nothing is `Changed`"
    );
    let _ = app
        .world_mut()
        .set_behaviour_field(e, "Spin", "speed", Value::Float(60.0));
    frames(&mut app, 60);
    let x = app.world().get::<Transform>(e).unwrap().translation.x;
    assert!((x - 60.0).abs() < 1e-2, "{x}");
    let t2 = app
        .world()
        .entity(e)
        .get_change_ticks::<Transform>()
        .unwrap();
    assert_ne!(t1.changed, t2.changed);
}

#[derive(Component, GoboData, Default, Clone, Debug, PartialEq)]
#[gobo(component, name = "Hp", module = "")]
struct HpRs {
    cur: f32,
    max: f32,
}

#[derive(Component, Reflect, Default, Clone)]
#[reflect(Component, Default)]
struct Speed {
    value: f32,
    boost: bool,
    at: Vec3,
}

#[test]
fn rust_components_work_in_scripts_by_derive_and_by_reflection() {
    let mut app = app();
    app.register_gobo_component::<HpRs>();
    app.register_gobo_reflected::<Speed>();
    load(
        &mut app,
        r#"use math
use ecs::{query, @system, Speed}
use math::Vec3
@system fn heal(dt: float) {
    for (hp, s) in query<mut Hp, mut Speed>() {
        hp.cur = math::min(hp.max, hp.cur + 30.0 * dt)
        if hp.cur >= hp.max { s.boost = true }
        s.value += 1.0
        s.at = s.at + Vec3::new(1.0, 0.0, 0.0)
    }
}
"#,
    );
    let e = app
        .world_mut()
        .spawn((
            HpRs {
                cur: 10.0,
                max: 20.0,
            },
            Speed {
                value: 0.0,
                boost: false,
                at: Vec3::ZERO,
            },
        ))
        .id();
    frames(&mut app, 60);
    let hp = app.world().get::<HpRs>(e).unwrap();
    assert_eq!(hp.cur, 20.0);
    let s = app.world().get::<Speed>(e).unwrap();
    assert_eq!((s.value, s.boost, s.at.x), (60.0, true, 60.0));
    // the interface the LSP reads, from the type registry
    let g = goboi_from_registry(app.world());
    assert!(
        g.text.contains(
            "@component @module(\"ecs\") struct Speed {\n    value: float,\n    boost: bool,\n    at: Vec3,\n}"
        ),
        "{}",
        g.text
    );
}

#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
struct Named {
    label: Vec<f32>,
}

#[derive(Component, Reflect, Default, Clone)]
#[reflect(Component, Default)]
struct Flip {
    sheet: String,
    clip: String,
    frame: u32,
}

#[test]
fn string_fields_of_reflected_components_cross_as_str() {
    let mut app = app();
    app.register_gobo_reflected::<Flip>();
    load(
        &mut app,
        r#"use str
use ecs::{query, @system, Flip}
@system fn swap(dt: float) {
    for f in query<mut Flip>() {
        if str::get(f.clip) == "idle" {
            f.clip = str::of("walk")
            f.frame = 7
        }
        if f.sheet.id == str::of("").id { f.sheet = str::of("hero.png") }
    }
}
"#,
    );
    let e = app
        .world_mut()
        .spawn(Flip {
            sheet: String::new(),
            clip: "idle".into(),
            frame: 0,
        })
        .id();
    frames(&mut app, 2);
    let f = app.world().get::<Flip>(e).unwrap();
    assert_eq!((f.clip.as_str(), f.sheet.as_str(), f.frame), ("walk", "hero.png", 7));
    let g = goboi_from_registry(app.world());
    assert!(
        g.text.contains("    clip: Str,"),
        "{}",
        g.text
    );
}

#[test]
fn the_goboi_generator_says_why_a_type_was_left_out() {
    let mut app = app();
    app.register_type::<Named>();
    let g = goboi_from_registry(app.world());
    let skipped = g
        .skipped
        .iter()
        .find(|(p, _)| p.contains("Named"))
        .expect("listed");
    assert!(
        skipped.1.contains("label") && skipped.1.contains("Vec"),
        "{skipped:?}"
    );
}

#[derive(Component, GoboData, Default, Clone)]
#[component(storage = "SparseSet")]
#[gobo(component, name = "Charge", module = "")]
struct ChargeRs {
    level: f32,
}

#[derive(Component, Default)]
struct Mark;

/// The column fast path and the dynamic fallback (a component in a sparse set has no table
/// column) agree: the same script reads and writes both, across several archetypes.
#[test]
fn sparse_set_components_and_many_archetypes_take_the_same_paths() {
    let mut app = app();
    app.register_gobo_component::<HpRs>();
    app.register_gobo_component::<ChargeRs>();
    load(
        &mut app,
        r#"
use ecs::{query, @system, @behaviour, @on}
@system fn charge(dt: float) {
    for (hp, c) in query<mut Hp, mut Charge>() {
        c.level = c.level + 1.0
        hp.cur = hp.cur + c.level
    }
}
@system fn only_hp() {
    for hp in query<mut Hp>(changed: Hp) { hp.max = hp.max + 1.0 }
}
@behaviour(requires: [Charge])
struct Pump {
}

impl Pump {
    @on(update) fn update(var self, dt: float) { self.charge.level = self.charge.level + 10.0 }
}
"#,
    );
    let w = app.world_mut();
    let mut es = Vec::new();
    for k in 0..12u8 {
        let mut em = w.spawn((HpRs { cur: 0.0, max: 5.0 }, ChargeRs { level: k as f32 }));
        match k % 3 {
            0 => {}
            1 => {
                em.insert(Mark);
            }
            _ => {
                em.insert((Mark, Transform::default()));
            }
        }
        es.push(em.id());
    }
    app.world_mut().add_behaviour(es[0], "Pump", None).unwrap();
    frames(&mut app, 3);
    for (k, &e) in es.iter().enumerate() {
        let hp = app.world().get::<HpRs>(e).unwrap();
        let c = app.world().get::<ChargeRs>(e).unwrap().level;
        let pump = |n: u32| if k == 0 { 10.0 * (n - 1) as f32 } else { 0.0 };
        // each frame the system adds one to `level` and then `level` to `cur`; the Pump (entity
        // 0 only) adds ten after the systems
        let expect_cur: f32 = (1..=3u32).map(|n| k as f32 + n as f32 + pump(n)).sum();
        assert_eq!(hp.cur, expect_cur, "cur of entity {k}");
        assert_eq!(
            c,
            k as f32 + 3.0 + if k == 0 { 30.0 } else { 0.0 },
            "level of {k}"
        );
        // `charge` changes `Hp` every frame, so the `changed:` system runs for every entity
        assert_eq!(hp.max, 8.0, "max of entity {k}");
    }
}

#[test]
fn queries_are_lazy_iterators_and_mut_ones_write_back_in_a_for() {
    // G1 (gobo-3gk): chains over a query, and the filter/skip/take of a `mut` query
    let mut app = app();
    load(
        &mut app,
        r#"
use ecs::{query, @component, @resource, @system, res}
use ecs::Entity

@component struct Hp { v: int = 10 }
@resource struct Report { total: int = 0, low: int = 0, first_low: int = 0, healed: int = 0 }

@system fn report() {
    var r = res<mut Report>()
    r.total = query<Hp>().map(|hp| hp.v).sum()
    r.low = query<Hp>().filter(|hp| hp.v < 5).count()
    r.first_low = query<Hp>().filter(|hp| hp.v < 5).map(|hp| hp.v).max() ?? -1
    for hp in query<mut Hp>().filter(|hp| hp.v < 5).skip(1).take(2) { hp.v = 50 }
    r.healed = query<Hp>().filter(|hp| hp.v == 50).count()
}
"#,
    );
    let es: Vec<Entity> = (0..5).map(|_| app.world_mut().spawn_empty().id()).collect();
    for (k, e) in es.iter().enumerate() {
        give(&mut app, *e, "Hp", &format!("(v: {})", k as i64 + 1));
    }
    frames(&mut app, 1);
    let r = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value("Report")
        .expect("Report");
    assert_eq!(i(&r, "total"), 15);
    assert_eq!(i(&r, "low"), 4);
    assert_eq!(i(&r, "first_low"), 4);
    // the low ones are 1, 2, 3, 4: skip one, heal the next two (2 and 3)
    assert_eq!(i(&r, "healed"), 2);
    assert_eq!(i(&comp(&app, es[0], "Hp"), "v"), 1);
    assert_eq!(i(&comp(&app, es[1], "Hp"), "v"), 50);
    assert_eq!(i(&comp(&app, es[2], "Hp"), "v"), 50);
    assert_eq!(i(&comp(&app, es[3], "Hp"), "v"), 4);
}
