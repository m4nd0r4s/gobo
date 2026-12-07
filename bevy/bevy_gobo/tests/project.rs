//! L4d: a script root of several files (one module each), loaded from a directory, hot-reloaded
//! file by file, with the host interface written next to them.
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::project::ProjectSource;
use gobo_core::schema::Value;
use std::path::PathBuf;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .capture_log(true);
    app
}
fn frames(app: &mut App, n: usize) {
    for _ in 0..n {
        app.update();
    }
}
fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("bevy-gobo-project-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(d.join("enemies")).unwrap();
    d
}
fn write(d: &std::path::Path, rel: &str, text: &str) {
    std::fs::write(d.join(rel), text).unwrap();
}

const BULLETS: &str = r#"
use ecs::{component, resource, event}
@component struct Bullet { vx: float = 60.0, x: float = 0.0 }
@resource struct Score { points: int = 0 }
@event struct Scored { n: int }
fn speed_boost() -> float { 2.0 }
"#;

const PLAYER: &str = r#"
use bullets::{Bullet, Score}
use ecs::{query, res, system, behaviour, on}

@schedule(Update)
@system fn fly(dt: float) {
    for var b in query<mut Bullet>() {
        b.x += b.vx * dt * bullets::speed_boost()
    }
}

@behaviour
struct Counter {
    var ticks: int = 0
}

impl Counter {
    @on(update) fn update(var self, dt: float) {
        ticks += 1
        let s = res<Score>()
    }
}
"#;

const FORMATION: &str = r#"
use bullets::*
fn wave() -> int { 3 }
"#;

#[test]
fn a_directory_loads_as_modules_and_runs_across_files() {
    let d = dir("run");
    write(&d, "bullets.gobo", BULLETS);
    write(&d, "player.gobo", PLAYER);
    write(&d, "enemies/formation.gobo", FORMATION);
    let mut app = app();
    let r = app.world_mut().gobo_load_dir(&d);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    let rt = app.world().resource::<GoboRuntime>();
    // the stable names carry the module
    assert!(rt.component_id("bullets::Bullet").is_some());
    let e = app.world_mut().spawn_empty().id();
    app.world_mut()
        .insert_script_component(e, "bullets::Bullet", "(vx: 30.0)")
        .unwrap();
    let b = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(b, "player::Counter", None)
        .unwrap();
    frames(&mut app, 60);
    let v = app
        .world()
        .script_component_value(e, "bullets::Bullet")
        .unwrap();
    // 30 * 1/60 * 2 per frame, 60 frames
    assert!((v.field("x").and_then(Value::as_f64).unwrap() - 60.0).abs() < 1e-3);
    let c = app.world().behaviour_value(b, "player::Counter").unwrap();
    assert_eq!(c.field("ticks"), Some(&Value::Int(60)));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn editing_one_file_reloads_the_program_and_keeps_state() {
    let d = dir("reload");
    write(&d, "bullets.gobo", BULLETS);
    write(&d, "player.gobo", PLAYER);
    let mut app = app();
    assert!(app.world_mut().gobo_load_dir(&d).rejected.is_none());
    let b = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(b, "player::Counter", None)
        .unwrap();
    frames(&mut app, 10);
    // only bullets.gobo changes (a new default and a new helper); player.gobo is as it was
    write(
        &d,
        "bullets.gobo",
        &BULLETS.replace("vx: float = 60.0", "vx: float = 90.0"),
    );
    let sources: Vec<ProjectSource> = GoboScriptsPlugin::read(&d).unwrap();
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .queue_reload_project(sources);
    frames(&mut app, 5);
    let c = app.world().behaviour_value(b, "player::Counter").unwrap();
    assert_eq!(c.field("ticks"), Some(&Value::Int(15)), "state is kept");
    let rep = app
        .world()
        .resource::<GoboRuntime>()
        .last_report
        .clone()
        .unwrap();
    assert!(rep.rejected.is_none());
    assert_eq!(rep.instances, 1);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_broken_file_is_rejected_with_its_name_and_the_old_program_keeps_running() {
    let d = dir("reject");
    write(&d, "bullets.gobo", BULLETS);
    write(&d, "player.gobo", PLAYER);
    let mut app = app();
    assert!(app.world_mut().gobo_load_dir(&d).rejected.is_none());
    let b = app.world_mut().spawn_empty().id();
    app.world_mut()
        .add_behaviour(b, "player::Counter", None)
        .unwrap();
    frames(&mut app, 3);
    // the player forgets its import
    write(
        &d,
        "player.gobo",
        &PLAYER.replace("use bullets::{Bullet, Score}\n", ""),
    );
    let sources = GoboScriptsPlugin::read(&d).unwrap();
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .queue_reload_project(sources);
    frames(&mut app, 2);
    let rep = app
        .world()
        .resource::<GoboRuntime>()
        .last_report
        .clone()
        .unwrap();
    let why = rep.rejected.expect("rejected");
    assert!(why.contains("player.gobo"), "{why}");
    assert!(why.contains("use bullets::Bullet"), "{why}");
    let c = app.world().behaviour_value(b, "player::Counter").unwrap();
    assert_eq!(
        c.field("ticks"),
        Some(&Value::Int(5)),
        "the old program keeps running"
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_host_interface_is_written_once_and_only_when_it_changes() {
    let d = dir("goboi");
    let path = d.join("host.goboi");
    let app = app();
    assert!(app.world().gobo_write_interface(&path).unwrap());
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("struct Transform"), "{text}");
    // the same text: no write
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(!app.world().gobo_write_interface(&path).unwrap());
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
    // the editor can read it
    let parsed = gobo_core::syntax::parse_interface(&text);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_scripts_plugin_loads_watches_and_writes_the_interface() {
    let d = dir("plugin");
    write(&d, "bullets.gobo", BULLETS);
    write(&d, "player.gobo", PLAYER);
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(
        GoboScriptsPlugin::new(&d)
            .watch_every(std::time::Duration::from_millis(0))
            .write_interface(d.join("host.goboi")),
    );
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app.update();
    assert!(d.join("host.goboi").is_file());
    assert!(app.world().resource::<GoboRuntime>().program().is_some());
    // a new file appears: the watcher queues a reload that adds its module
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&d, "enemies/formation.gobo", FORMATION);
    frames(&mut app, 3);
    let prog = app
        .world()
        .resource::<GoboRuntime>()
        .program()
        .unwrap()
        .clone();
    assert!(prog.func_index("enemies::formation::wave").is_some());
    std::fs::remove_dir_all(&d).unwrap();
}
