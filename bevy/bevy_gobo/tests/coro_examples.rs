//! L3 examples, each a script in `tests/scripts/` run headless and asserted frame by frame:
//! a Turret written both ways (identical behaviour), a Guard with `race`, a Boss in phases, a
//! MovingPlatform with `tween`, and a wave Spawner. dt is 1/64 s (exact in binary).
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::schema::Value;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 64.0);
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
fn var(app: &App, e: Entity, b: &str, f: &str) -> Value {
    app.world()
        .behaviour_value(e, b)
        .unwrap_or_else(|| panic!("no {b}"))
        .field(f)
        .unwrap_or_else(|| panic!("no field {f}"))
        .clone()
}
fn int(app: &App, e: Entity, b: &str, f: &str) -> i64 {
    var(app, e, b, f).as_i64().unwrap()
}
fn spawn(app: &mut App, b: &str) -> Entity {
    let w = app.world_mut();
    let e = w.spawn(Transform::default()).id();
    w.add_behaviour(e, b, None).unwrap();
    e
}
fn pos(app: &App, e: Entity) -> Vec3 {
    app.world().get::<Transform>(e).unwrap().translation
}

#[test]
fn turret_on_update_and_turret_coro_behave_identically_frame_by_frame() {
    let mut app = app();
    load(&mut app, include_str!("scripts/turret.gobo"));
    let timer = spawn(&mut app, "TurretTimer");
    let coro = spawn(&mut app, "TurretCoro");
    let rec = spawn(&mut app, "Recorder");
    // one row per frame: what each turret has fired, and what the recorder heard from each
    let mut rows: Vec<(i64, i64, i64, i64)> = Vec::new();
    for _ in 0..140 {
        app.update();
        rows.push((
            int(&app, timer, "TurretTimer", "fired"),
            int(&app, coro, "TurretCoro", "fired"),
            int(&app, rec, "Recorder", "a"),
            int(&app, rec, "Recorder", "b"),
        ));
    }
    for (frame, (ft, fc, a, b)) in rows.iter().enumerate() {
        assert_eq!(ft, fc, "fired differs at frame {}", frame + 1);
        assert_eq!(
            a,
            b,
            "the recorder heard different shots at frame {}",
            frame + 1
        );
        assert_eq!(a, ft, "a shot is heard in the frame it is fired");
    }
    // and the cadence is the written one: frames 32, 64 and 96, then it stops
    let first = |n: i64| rows.iter().position(|r| r.0 == n).map(|i| i + 1);
    assert_eq!(
        (first(1), first(2), first(3)),
        (Some(32), Some(64), Some(96))
    );
    assert_eq!(rows.last().unwrap().0, 3);
}

#[test]
fn the_equivalence_holds_for_more_shots_and_a_reload_restarts_only_the_coroutine() {
    let mut app = app();
    let src = include_str!("scripts/turret.gobo");
    load(&mut app, src);
    let w = app.world_mut();
    let (t, c) = (
        w.spawn(Transform::default()).id(),
        w.spawn(Transform::default()).id(),
    );
    w.add_behaviour(t, "TurretTimer", Some("(shots: 5)"))
        .unwrap();
    w.add_behaviour(c, "TurretCoro", Some("(shots: 5)"))
        .unwrap();
    for f in 1..=100 {
        app.update();
        let (a, b) = (
            int(&app, t, "TurretTimer", "fired"),
            int(&app, c, "TurretCoro", "fired"),
        );
        assert_eq!(a, b, "frame {f}");
    }
    // the Timer is state (a `var`): it keeps running through a reload; the coroutine restarts
    // from the top with its `fired` kept
    let rep = load(&mut app, &format!("{src}\n// edited\n"));
    assert_eq!(rep.tasks_restarted, 1, "{rep}");
    frames(&mut app, 128);
    assert_eq!(int(&app, t, "TurretTimer", "fired"), 5);
    assert_eq!(int(&app, c, "TurretCoro", "fired"), 5);
}

#[test]
fn guard_patrols_chases_and_goes_back_to_patrolling() {
    let mut app = app();
    load(&mut app, include_str!("scripts/guard.gobo"));
    let player = app
        .world_mut()
        .spawn(Transform::from_xyz(0.0, 0.0, 50.0))
        .id();
    let guard = spawn(&mut app, "Guard");
    app.world_mut()
        .set_behaviour_field(
            guard,
            "Guard",
            "player",
            Value::Int(player.to_bits() as i64),
        )
        .unwrap();
    let mood = |app: &App| match var(app, guard, "Guard", "mood") {
        Value::Enum { variant, .. } => variant,
        v => panic!("{v:?}"),
    };
    // patrol: from (0,0,0) to (10,0,0) at 4 m/s takes 2.5 s, then it waits half a second
    frames(&mut app, 4);
    assert_eq!(mood(&app), "Patrolling");
    // the first leg is the start point itself (a wait of half a second), then 4 m/s
    frames(&mut app, 64 * 2);
    let x = pos(&app, guard).x;
    assert!(x > 5.5 && x < 7.0, "walking to the far end: {x}");
    frames(&mut app, 64 * 2);
    assert!(int(&app, guard, "Guard", "legs_done") >= 1);
    assert_eq!(pos(&app, guard).z, 0.0);
    // the player walks into its sight: the race ends, the patrol task is cancelled, it chases
    let near = pos(&app, guard) + Vec3::new(0.0, 0.0, 4.0);
    app.world_mut()
        .entity_mut(player)
        .insert(Transform::from_translation(near));
    frames(&mut app, 3);
    assert_eq!(mood(&app), "Chasing");
    assert_eq!(int(&app, guard, "Guard", "chases"), 1);
    let legs = int(&app, guard, "Guard", "legs_done");
    frames(&mut app, 64);
    let g = pos(&app, guard);
    assert!(
        (g - near).length() <= 1.05,
        "the guard closed in on the player: {g} vs {near}"
    );
    // while chasing, the patrol is not running: the legs do not advance
    assert_eq!(int(&app, guard, "Guard", "legs_done"), legs);
    // the player escapes: after `memory` (2 s) unseen it gives up and patrols again
    app.world_mut()
        .entity_mut(player)
        .insert(Transform::from_xyz(0.0, 0.0, 80.0));
    frames(&mut app, 64 * 3);
    assert_eq!(mood(&app), "Patrolling");
    frames(&mut app, 64 * 4);
    assert!(int(&app, guard, "Guard", "legs_done") > legs);
    // the route is a list export: a scene can give a longer one, and a reload keeps it
    let ron = app.world().behaviour_ron(guard, "Guard");
    assert!(
        ron.is_some_and(|r| !r.contains("route")),
        "the default route is not written"
    );
    let g2 = app.world_mut().spawn(Transform::default()).id();
    app.world_mut()
        .add_behaviour(
            g2,
            "Guard",
            Some("(route: [(0.0, 0.0, 0.0), (0.0, 0.0, 3.0), (3.0, 0.0, 3.0)])"),
        )
        .unwrap();
    match var(&app, g2, "Guard", "route") {
        Value::List(xs) => assert_eq!(xs.len(), 3),
        v => panic!("{v:?}"),
    }
    // one coroutine, however many branches came and went
    let tasks = app.world().resource::<GoboRuntime>().tasks();
    assert_eq!(
        tasks
            .iter()
            .filter(|t| !t.branch && t.entity == Some(guard))
            .count(),
        1,
        "{tasks:?}"
    );
}

#[test]
fn boss_goes_through_its_phases_by_health() {
    let mut app = app();
    load(&mut app, include_str!("scripts/boss.gobo"));
    let boss = spawn(&mut app, "Boss");
    let arena = spawn(&mut app, "Arena");
    let set_hp = |app: &mut App, hp: f64| {
        app.world_mut()
            .insert_script_component(boss, "Health", &format!("(hp: {hp:?})"))
            .unwrap();
    };
    frames(&mut app, 2);
    assert_eq!(int(&app, boss, "Boss", "phase"), 1);
    // phase 1: an attack every 1.1 s (attack waits 0.1, then a second)
    frames(&mut app, 64 * 3);
    assert_eq!(int(&app, arena, "Arena", "seen"), 3);
    assert_eq!(int(&app, boss, "Boss", "phase"), 1);
    // the player wounds it: phase 2 starts at the next check, and attacks come faster
    set_hp(&mut app, 50.0);
    frames(&mut app, 64 * 2);
    assert_eq!(int(&app, boss, "Boss", "phase"), 2);
    assert_eq!(var(&app, boss, "Boss", "enraged"), Value::Bool(true));
    let seen = int(&app, arena, "Arena", "seen");
    frames(&mut app, 64 * 3);
    let faster = int(&app, arena, "Arena", "seen") - seen;
    assert!((4..=6).contains(&faster), "an attack every 0.6 s: {faster}");
    // below 20 health the `race` ends: the attack loop is cancelled and the finale runs
    let before = int(&app, boss, "Boss", "attacks");
    set_hp(&mut app, 10.0);
    frames(&mut app, 3);
    assert_eq!(int(&app, boss, "Boss", "phase"), 3);
    frames(&mut app, 64 * 2);
    assert_eq!(int(&app, boss, "Boss", "phase"), 4, "the finale ended");
    assert_eq!(
        int(&app, boss, "Boss", "attacks") - before,
        3,
        "three finale attacks"
    );
    frames(&mut app, 64 * 5);
    assert_eq!(
        int(&app, boss, "Boss", "attacks") - before,
        3,
        "nothing runs after the last phase"
    );
    assert!(app.world().resource::<GoboRuntime>().tasks().is_empty());
}

#[test]
fn moving_platform_tweens_with_its_curve_and_lands_on_the_ends() {
    let mut app = app();
    load(&mut app, include_str!("scripts/platform.gobo"));
    let e = spawn(&mut app, "MovingPlatform");
    frames(&mut app, 1);
    let mut xs = vec![pos(&app, e).x];
    for _ in 0..(64 * 2) {
        app.update();
        xs.push(pos(&app, e).x);
    }
    // in-out cubic: slow, fast in the middle, slow, and 3.0 half way (1 s)
    assert!(xs.windows(2).all(|w| w[1] >= w[0]), "monotonic");
    assert!(
        (xs[64] - 3.0).abs() < 0.1,
        "half way at half the time: {}",
        xs[64]
    );
    let step_mid = xs[65] - xs[64];
    let step_start = xs[3] - xs[2];
    assert!(
        step_mid > 10.0 * step_start,
        "fast in the middle, slow at the start"
    );
    assert_eq!(*xs.last().unwrap(), 6.0, "lands exactly on b");
    // wait half a second, then back to a (frame 289), then half a second more and the trip counts
    frames(&mut app, 32 + 64 * 2);
    assert_eq!(pos(&app, e).x, 0.0);
    assert_eq!(int(&app, e, "MovingPlatform", "trips"), 0);
    frames(&mut app, 36);
    assert_eq!(int(&app, e, "MovingPlatform", "trips"), 1);
    // another curve and another duration come from the exports
    let e2 = app.world_mut().spawn(Transform::default()).id();
    app.world_mut()
        .add_behaviour(
            e2,
            "MovingPlatform",
            Some("(b: (8.0, 0.0, 0.0), secs: 1.0, curve: Linear)"),
        )
        .unwrap();
    frames(&mut app, 33);
    assert!(
        (pos(&app, e2).x - 4.0).abs() < 0.25,
        "linear: half way in half the time"
    );
}

#[test]
fn spawner_walks_its_wave_table_in_game_time() {
    let mut app = app();
    load(&mut app, include_str!("scripts/spawner.gobo"));
    let sp = spawn(&mut app, "Spawner");
    let field = spawn(&mut app, "Field");
    let mut timeline: Vec<(usize, i64)> = Vec::new();
    let mut last = 0;
    for f in 1..=320 {
        app.update();
        let alive = int(&app, field, "Field", "alive");
        if alive != last {
            timeline.push((f, alive));
            last = alive;
        }
    }
    // wave 1: 2 enemies 0.5 s apart, then 1 s pause; wave 2: 3 enemies 0.25 s apart, 1 s
    // pause; wave 3: 1 enemy. Frame 1 is the first; waits chain, so there is no drift.
    assert_eq!(
        timeline,
        vec![(1, 1), (32, 2), (128, 3), (144, 4), (160, 5), (240, 6)]
    );
    assert_eq!(int(&app, sp, "Spawner", "wave_no"), 3);
    assert_eq!(int(&app, field, "Field", "last_wave"), 3);
    assert_eq!(var(&app, sp, "Spawner", "done"), Value::Bool(true));
}
