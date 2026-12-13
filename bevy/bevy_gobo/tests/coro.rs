//! L3: coroutines in a Bevy app: `coro run()`, ownership (remove cancels, disable pauses), the
//! order of the stage, `race`/`all` on the live instance, `@reload` policies, traps and the task
//! view of the debugger. All headless, with a fixed `dt` of 1/64 s (exact in binary, so a wait
//! of 0.5 s is exactly 32 frames).
use bevy::prelude::*;
use bevy_gobo::State;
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

const METRONOME: &str = r#"
use ecs::{send, @message, @behaviour, @on}
use time::wait
@message struct Beat { n: int }
@behaviour
struct Metronome {
    var n: int = 0
}

impl Metronome {
    @on(run) coro run(var self) {
        loop {
            wait(0.5)
            self.n += 1
            send(Beat { n: self.n })
        }
    }
}
"#;

#[test]
fn a_run_coroutine_starts_after_start_and_waits_in_game_time() {
    let mut app = app();
    load(&mut app, METRONOME);
    let e = spawn(&mut app, "Metronome");
    // frame 1: `on start`, then `run` begins and waits 0.5 s (32 frames at 1/64 s)
    frames(&mut app, 31);
    assert_eq!(int(&app, e, "Metronome", "n"), 0);
    frames(&mut app, 1);
    assert_eq!(int(&app, e, "Metronome", "n"), 1);
    frames(&mut app, 32);
    assert_eq!(int(&app, e, "Metronome", "n"), 2);
    frames(&mut app, 32 * 3);
    assert_eq!(int(&app, e, "Metronome", "n"), 5);
}

#[test]
fn tasks_resume_after_every_update_hook_so_they_see_this_frames_state() {
    let src = r#"
use ecs::{@behaviour, @on}
use time::next_frame
@behaviour
struct Probe {
    var tick: int = 0
    var seen: int = 0
    var late: int = 0
}

impl Probe {
    @on(update) fn update(var self, dt: float) { self.tick += 1 }
    @on(run) coro run(var self) {
        loop {
            next_frame()
            self.seen = self.tick
            self.late += 1
        }
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let e = spawn(&mut app, "Probe");
    frames(&mut app, 5);
    // frame 1 starts the task, which suspends; from frame 2 it resumes each frame, after
    // `on update` has already run for that frame
    assert_eq!(int(&app, e, "Probe", "tick"), 5);
    assert_eq!(int(&app, e, "Probe", "seen"), 5);
    assert_eq!(int(&app, e, "Probe", "late"), 4);
}

#[test]
fn removal_cancels_and_disable_pauses_with_the_time_left() {
    let mut app = app();
    load(&mut app, METRONOME);
    let e = spawn(&mut app, "Metronome");
    frames(&mut app, 16); // half way to the first beat
    app.world_mut().set_behaviour_enabled(e, "Metronome", false);
    frames(&mut app, 200); // disabled: no beats, no time passes for the task
    assert_eq!(int(&app, e, "Metronome", "n"), 0);
    let tasks = app.world().resource::<GoboRuntime>().tasks();
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].paused);
    app.world_mut().set_behaviour_enabled(e, "Metronome", true);
    frames(&mut app, 15);
    assert_eq!(int(&app, e, "Metronome", "n"), 0, "16 frames were left");
    frames(&mut app, 2);
    assert_eq!(int(&app, e, "Metronome", "n"), 1);
    // removing the behaviour ends its tasks
    let cid = app
        .world()
        .resource::<GoboRuntime>()
        .behaviour_component_id("Metronome")
        .unwrap();
    app.world_mut().entity_mut(e).remove_by_id(cid);
    frames(&mut app, 2);
    assert!(app.world().resource::<GoboRuntime>().tasks().is_empty());
    // despawning does too
    let e2 = spawn(&mut app, "Metronome");
    frames(&mut app, 3);
    assert_eq!(app.world().resource::<GoboRuntime>().tasks().len(), 1);
    app.world_mut().despawn(e2);
    frames(&mut app, 2);
    assert!(app.world().resource::<GoboRuntime>().tasks().is_empty());
}

#[test]
fn a_wait_inside_a_hook_does_not_compile() {
    let mut app = app();
    let r = app
        .world_mut()
        .gobo_load("use ecs::{@behaviour, @on}\nuse time::wait\n\n@behaviour\nstruct B { var n: int = 0 }\n\nimpl B {\n @on(update) fn update(var self, dt: float) { wait(1.0)\n self.n += 1 }\n}");
    let why = r.rejected.expect("rejected");
    assert!(
        why.contains("E0230") && why.contains("`on update` cannot wait"),
        "{why}"
    );
    assert!(why.contains("coro run()"), "{why}");
    // calling a coroutine from a hook is the same mistake
    let r = app.world_mut().gobo_load(
        "use ecs::{@behaviour, @on}\nuse time::wait\n\n@behaviour\nstruct B { var n: int = 0 }\n\nimpl B {\n @on(start) fn start(var self) { self.pause() }\n coro pause() { wait(1.0) }\n}",
    );
    let why = r.rejected.expect("rejected");
    assert!(
        why.contains("`on start` cannot wait") && why.contains("`pause` can suspend"),
        "{why}"
    );
}

#[test]
fn race_and_all_run_on_the_live_instance() {
    // the branches read and write the behaviour's own state while hooks change it too
    let src = r#"
use ecs::{@behaviour, @on}
use time::wait
@behaviour
struct Guard {
    var alarm: bool = false
    var step: int = 0
    var result: int = 0
}

impl Guard {
    @on(update) fn update(var self, dt: float) {
        self.step += 1
        if self.step == 20 { self.alarm = true }
    }
    @on(run) coro run(var self) {
        race {
            { wait(10.0); self.result = 1 }
            { wait_until { self.alarm }; self.result = 2 }
        }
        all {
            { wait(0.25); self.result += 10 }
            { wait(0.5); self.result += 100 }
        }
        self.result += 1000
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let e = spawn(&mut app, "Guard");
    frames(&mut app, 21);
    // the alarm (step 20) won the race: the 10 s branch was cancelled
    assert_eq!(int(&app, e, "Guard", "result"), 2);
    frames(&mut app, 40);
    assert_eq!(int(&app, e, "Guard", "result"), 2 + 10 + 100 + 1000);
    assert_eq!(app.world().resource::<GoboRuntime>().tasks().len(), 0);
}

#[test]
fn a_trap_in_a_coroutine_faults_only_its_behaviour() {
    let src = r#"
use ecs::{@behaviour, @on}
use time::wait
@behaviour
struct Bad {
    var after: int = 0
}

impl Bad {
    @on(run) coro run(var self) {
        wait(0.25)
        let xs: [int] = []
        self.after = xs[2]
    }
}
@behaviour
struct Good {
    var n: int = 0
}

impl Good {
    @on(run) coro run(var self) { loop { wait(0.25); self.n += 1 } }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let (bad, good) = (spawn(&mut app, "Bad"), spawn(&mut app, "Good"));
    frames(&mut app, 40);
    assert_eq!(
        app.world().resource::<GoboRuntime>().state_of(bad, "Bad"),
        Some(State::Faulted)
    );
    assert_eq!(
        app.world().resource::<GoboRuntime>().state_of(good, "Good"),
        Some(State::Active)
    );
    assert!(int(&app, good, "Good", "n") >= 2);
    let p = app.world().gobo_problems();
    assert_eq!(p.len(), 1, "{p:?}");
    assert_eq!((p[0].subject.as_str(), p[0].hook.as_str()), ("Bad", "coro"));
    assert!(p[0].message.contains("index"), "{}", p[0].message);
}

#[test]
fn the_debugger_sees_where_every_task_waits() {
    let src = "use ecs::{@behaviour, @on}\nuse time::wait\n\n@behaviour\nstruct Guard {\n    var n: int = 0\n}\n\nimpl Guard {\n    @on(run) coro run(var self) {\n        self.patrol()\n    }\n    coro patrol() {\n        loop {\n            wait(1.0)\n            self.n += 1\n        }\n    }\n}\n";
    let mut app = app();
    load(&mut app, src);
    let e = spawn(&mut app, "Guard");
    frames(&mut app, 3);
    let t = app.world().resource::<GoboRuntime>().tasks();
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].entity, Some(e));
    assert_eq!(t[0].behaviour, "Guard");
    // innermost first: `patrol` waits at line 15, called from `run` at line 11
    assert_eq!(t[0].stack[0], ("Guard::patrol".to_string(), 15));
    assert_eq!(t[0].stack[1], ("Guard::run".to_string(), 11));
    assert!(t[0].waiting.starts_with("until"), "{}", t[0].waiting);
}

const SPIN_V1: &str = r#"
use ecs::{@behaviour, @on}
use time::wait
use editor::@reload
@behaviour
struct Spin {
    var turns: int = 0
    var code: int = 1
}

impl Spin {
    @on(run) coro run(var self) {
        loop { wait(0.5); self.turns += 1; self.code = 1 }
    }
}
@behaviour
struct Cutscene {
    var beat: int = 0
}

impl Cutscene {
    @reload(finish)
    @on(run) coro run(var self) {
        wait(1.0); self.beat = 1
        wait(1.0); self.beat = 2
        wait(1.0); self.beat = 3
    }
}
@behaviour
struct Fragile {
    var n: int = 0
}

impl Fragile {
    @reload(abort)
    @on(run) coro run(var self) { loop { wait(0.5); self.n += 1 } }
}
"#;

#[test]
fn reload_policies_restart_finish_and_abort_and_the_report_says_so() {
    let mut app = app();
    load(&mut app, SPIN_V1);
    let (spin, scene, frag) = (
        spawn(&mut app, "Spin"),
        spawn(&mut app, "Cutscene"),
        spawn(&mut app, "Fragile"),
    );
    frames(&mut app, 48); // 0.75 s: Spin has turned once; the cutscene is in its first wait
    assert_eq!(int(&app, spin, "Spin", "turns"), 1);
    // the edit changes how long Spin waits, shortens the cutscene's first beat
    let v2 = SPIN_V1
        .replace(
            "loop { wait(0.5); self.turns += 1; self.code = 1 }",
            "loop { wait(0.25); self.turns += 100; self.code = 2 }",
        )
        .replace("wait(1.0); self.beat = 1", "wait(0.25); self.beat = 11");
    let rep = load(&mut app, &v2);
    assert_eq!(rep.tasks_restarted, 1, "{rep}");
    assert_eq!(rep.tasks_aborted, vec!["Fragile::run".to_string()], "{rep}");
    assert_eq!(rep.tasks_finished_on_old_code, 1, "{rep}");
    assert!(
        rep.to_ron().contains(
            "tasks: ( kept: 0, restarted: 1, aborted: [\"Fragile::run\"], finished_on_old_code: 1 )"
        ),
        "{}",
        rep.to_ron()
    );
    assert!(rep.to_string().contains("1 tasks restarted"), "{rep}");
    frames(&mut app, 20); // 0.31 s
    // `restart`: the new code runs from the top (new wait, new body); the state `turns` is kept
    assert_eq!(int(&app, spin, "Spin", "turns"), 101);
    assert_eq!(int(&app, spin, "Spin", "code"), 2);
    // `finish`: the cutscene keeps its old code: its first wait ends at 1.0 s with `beat = 1`
    frames(&mut app, 64);
    assert_eq!(
        int(&app, scene, "Cutscene", "beat"),
        2,
        "the old code's beats, not beat = 11"
    );
    // `abort`: the fragile loop stopped
    assert_eq!(int(&app, frag, "Fragile", "n"), 1);
    frames(&mut app, 200);
    assert_eq!(int(&app, frag, "Fragile", "n"), 1);
    assert_eq!(int(&app, scene, "Cutscene", "beat"), 3);
    let live = app.world().resource::<GoboRuntime>().tasks();
    assert_eq!(live.iter().filter(|t| t.behaviour == "Cutscene").count(), 0);
}

#[test]
fn finish_is_aborted_when_the_behaviour_changes_shape() {
    let mut app = app();
    load(&mut app, SPIN_V1);
    let scene = spawn(&mut app, "Cutscene");
    frames(&mut app, 10);
    let v2 = SPIN_V1.replace(
        "var beat: int = 0",
        "var beat: int = 0\n    var extra: int = 5",
    );
    let rep = load(&mut app, &v2);
    assert_eq!(rep.tasks_aborted.len(), 1, "{rep}");
    assert!(rep.tasks_aborted[0].contains("fields changed"), "{rep}");
    frames(&mut app, 300);
    assert_eq!(int(&app, scene, "Cutscene", "beat"), 0);
}

#[test]
fn tween_moves_a_place_and_lands_exactly() {
    let src = r#"use bevy::Transform

use ecs::{@behaviour, @on}
use time::tween
use math::{Ease, Vec3}
@behaviour(requires: [Transform])
struct Slider {
    var width: float = 1.0
    var done: bool = false
}

impl Slider {
    @on(run) coro run(var self) {
        tween(var self.width, 5.0, 1.0, Ease::Linear)
        tween(var self.transform.translation, Vec3::new(4.0, 0.0, 0.0), 0.5, Ease::InOutCubic)
        self.done = true
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let e = spawn(&mut app, "Slider");
    frames(&mut app, 32);
    let w = var(&app, e, "Slider", "width").as_f64().unwrap();
    assert!(
        (w - 3.0).abs() < 0.1,
        "about half way after half a second: {w}"
    );
    frames(&mut app, 100);
    assert_eq!(var(&app, e, "Slider", "width").as_f64(), Some(5.0));
    assert_eq!(
        app.world().get::<Transform>(e).unwrap().translation,
        Vec3::new(4.0, 0.0, 0.0)
    );
    assert_eq!(var(&app, e, "Slider", "done"), Value::Bool(true));
}

#[test]
fn scripts_read_other_entities_and_resources() {
    let src = r#"
use ecs::{res, insert_res, @component, @resource, @behaviour, @on}
use ecs::Entity
@component struct Health { current: float = 10.0 }
@resource struct Score { points: int = 5 }
@behaviour
struct Watcher {
    var target: Entity
    var seen: float = -1.0
    var has_h: bool = false
    var pts: int = 0
}

impl Watcher {
    @on(update) fn update(var self, dt: float) {
        self.has_h = self.target.has<Health>()
        if let Some(h) = self.target.get<Health>() { self.seen = h.current } else { self.seen = -1.0 }
        let s = res<Score>()
        self.pts = s.points
        insert_res(Score { points: s.points + 1 })
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let w = app.world_mut();
    let (target, other) = (w.spawn_empty().id(), w.spawn_empty().id());
    let watcher = w.spawn_empty().id();
    w.add_behaviour(watcher, "Watcher", None).unwrap();
    w.set_behaviour_field(
        watcher,
        "Watcher",
        "target",
        Value::Int(target.to_bits() as i64),
    )
    .unwrap();
    frames(&mut app, 2);
    assert_eq!(var(&app, watcher, "Watcher", "has_h"), Value::Bool(false));
    assert_eq!(var(&app, watcher, "Watcher", "seen").as_f64(), Some(-1.0));
    app.world_mut()
        .insert_script_component(target, "Health", "(current: 42.0)")
        .unwrap();
    app.world_mut()
        .insert_script_component(other, "Health", "(current: 7.0)")
        .unwrap();
    frames(&mut app, 1);
    assert_eq!(var(&app, watcher, "Watcher", "has_h"), Value::Bool(true));
    assert_eq!(var(&app, watcher, "Watcher", "seen").as_f64(), Some(42.0));
    // the resource: read, then bumped once per frame by the script
    assert_eq!(int(&app, watcher, "Watcher", "pts"), 5 + 2);
    let rt = app.world().resource::<GoboRuntime>();
    assert_eq!(
        rt.resource_value("Score").unwrap().field("points"),
        Some(&Value::Int(5 + 3))
    );
    // the resource survives a reload of the script (same layout)
    let v2 = src.replace("seen = -1.0 }", "seen = -2.0 }");
    load(&mut app, &v2);
    assert_eq!(
        app.world()
            .resource::<GoboRuntime>()
            .resource_value("Score")
            .unwrap()
            .field("points"),
        Some(&Value::Int(8))
    );
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource("Score", "(points: 100)")
        .unwrap();
    frames(&mut app, 1);
    assert_eq!(int(&app, watcher, "Watcher", "pts"), 100);
    // asking for something that is not a component is a compile error (an unknown name is said to
    // be an unknown type, L4d)
    let r = app.world_mut().gobo_load(
        "use ecs::{@behaviour, @on}\nuse ecs::Entity\n\n@behaviour\nstruct B { var e: Entity\n var ok: bool = false }\n\nimpl B {\n @on(update) fn update(var self, dt: float) { self.ok = self.e.has<Nope>() }\n}",
    );
    assert!(r.rejected.unwrap().contains("cannot find type `Nope`"));
}

#[test]
fn string_and_list_fields_live_in_behaviours() {
    // reference-counted fields (bead .44) are values the host keeps per instance
    let src = r#"use bevy::Transform

use ecs::{@behaviour, @on}
use time::wait
use math::Vec3
@behaviour(requires: [Transform])
struct Guard {
    export title: string = "guard"
    export route: [Vec3] = [Vec3::new(0.0, 0.0, 0.0), Vec3::new(4.0, 0.0, 0.0)]
    var log: [int] = []
    var n: int = 0
}

impl Guard {
    @on(update) fn update(var self, dt: float) {
        self.n += 1
        self.log.push(self.n)
        self.title = self.title + "!"
        self.route[0] = Vec3::new(1.0, 2.0, 3.0)
        if self.log.len() > 3 { self.log = [] }
    }
    @on(run) coro run(var self) {
        wait(0.25)
        self.title = "from the coroutine"
        self.route.push(Vec3::new(9.0, 9.0, 9.0))
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let e = spawn(&mut app, "Guard");
    let list_len = |app: &App, f: &str| match var(app, e, "Guard", f) {
        Value::List(xs) => xs.len(),
        v => panic!("{v:?}"),
    };
    assert_eq!(var(&app, e, "Guard", "title"), Value::Str("guard".into()));
    assert_eq!(list_len(&app, "route"), 2);
    frames(&mut app, 1);
    assert_eq!(var(&app, e, "Guard", "title"), Value::Str("guard!".into()));
    assert_eq!(list_len(&app, "log"), 1);
    match var(&app, e, "Guard", "route") {
        Value::List(xs) => assert_eq!(xs[0], Value::Vec(vec![1.0, 2.0, 3.0])),
        v => panic!("{v:?}"),
    }
    frames(&mut app, 3);
    assert_eq!(
        list_len(&app, "log"),
        0,
        "the list was reset after four pushes"
    );
    // the coroutine writes the same fields (after 0.25 s = 16 frames)
    frames(&mut app, 20);
    let title = match var(&app, e, "Guard", "title") {
        Value::Str(s) => s,
        v => panic!("{v:?}"),
    };
    assert!(title.starts_with("from the coroutine!"), "{title}");
    assert_eq!(list_len(&app, "route"), 3);
    // the type table lists them, the scene blob writes the exports that differ from the default
    let rt = app.world().resource::<GoboRuntime>();
    let t = rt.table().unwrap().find("Guard").unwrap();
    assert!(t.fields.iter().any(|f| f.name == "title" && f.export));
    assert!(t.fields.iter().any(|f| f.name == "route" && f.export));
    assert!(t.fields.iter().any(|f| f.name == "log" && !f.export));
    let ron = app.world().behaviour_ron(e, "Guard").unwrap();
    assert!(
        ron.contains("title") && ron.contains("route") && !ron.contains("log"),
        "{ron}"
    );
    // a blob sets them, and `Vec3` is a tuple in scenes
    let e2 = app.world_mut().spawn(Transform::default()).id();
    app.world_mut()
        .add_behaviour(
            e2,
            "Guard",
            Some("(title: \"boss\", route: [(0.0, 0.0, 0.0)])"),
        )
        .unwrap();
    assert_eq!(var(&app, e2, "Guard", "title"), Value::Str("boss".into()));
    assert_eq!(list_len_of(&app, e2, "route"), 1);
    // Details edits them
    app.world_mut()
        .set_behaviour_field(e2, "Guard", "title", Value::Str("renamed".into()))
        .unwrap();
    assert_eq!(
        var(&app, e2, "Guard", "title"),
        Value::Str("renamed".into())
    );
    // a reload keeps them by name and type; a field that changes type takes its default
    let v2 = src.replace(
        "var n: int = 0",
        "var n: int = 0\n    var extra: string = \"new\"",
    );
    load(&mut app, &v2);
    assert_eq!(
        var(&app, e2, "Guard", "title"),
        Value::Str("renamed".into())
    );
    assert_eq!(var(&app, e2, "Guard", "extra"), Value::Str("new".into()));
    let v3 = v2
        .replace(
            "export title: string = \"guard\"",
            "export title: [int] = [5]",
        )
        .replace("self.title = self.title + \"!\"", "self.title.push(1)")
        .replace("self.title = \"from the coroutine\"", "self.title = [7]");
    let rep = load(&mut app, &v3);
    assert!(rep.rejected.is_none(), "{rep}");
    match var(&app, e2, "Guard", "title") {
        Value::List(xs) => assert!(xs.len() <= 2, "the string became a list: {xs:?}"),
        v => panic!("{v:?}"),
    }
    // removing the behaviour drops its values
    let cid = app
        .world()
        .resource::<GoboRuntime>()
        .behaviour_component_id("Guard")
        .unwrap();
    app.world_mut().entity_mut(e2).remove_by_id(cid);
    assert!(app.world().behaviour_value(e2, "Guard").is_none());
}

fn list_len_of(app: &App, e: Entity, f: &str) -> usize {
    match var(app, e, "Guard", f) {
        Value::List(xs) => xs.len(),
        v => panic!("{v:?}"),
    }
}

#[test]
fn queries_run_in_hooks_and_coroutines_without_a_system() {
    let src = r#"
use ecs::{query, @component, @behaviour, @on}
use time::wait

@component struct Mark { v: int = 1 }

@behaviour
struct Counter {
    var in_hook: int = 0
    var in_coro: int = 0
}

impl Counter {
    @on(update) fn update(var self, dt: float) {
        var n = 0
        for m in query<Mark>() { n += m.v }
        self.in_hook = n
    }
    @on(run) coro run(var self) {
        wait(0.5)
        for m in query<mut Mark>() { m.v += 10 }
        var n = 0
        for m in query<Mark>() { n += m.v }
        self.in_coro = n
    }
}
"#;
    let mut app = app();
    load(&mut app, src);
    let e = spawn(&mut app, "Counter");
    for _ in 0..3 {
        let m = app.world_mut().spawn_empty().id();
        app.world_mut()
            .insert_script_component(m, "Mark", "(v: 1)")
            .unwrap();
    }
    frames(&mut app, 2);
    assert_eq!(
        int(&app, e, "Counter", "in_hook"),
        3,
        "a hook queries the world"
    );
    frames(&mut app, 40);
    // the coroutine added 10 to each of the three, then summed them
    assert_eq!(int(&app, e, "Counter", "in_coro"), 33);
    assert_eq!(int(&app, e, "Counter", "in_hook"), 33);
}
