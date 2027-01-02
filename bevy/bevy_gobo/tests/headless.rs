//! A server: the game's scripts, written against the whole host interface, run with no window, no sound device and no screen. What the build has not got is stubbed
//! (a function does nothing and gives zero), what it has runs for real.
use bevy::prelude::*;
use bevy_gobo::*;
use gobo_core::schema::Value;
use std::path::PathBuf;

/// What the full game's build wrote (`GoboScriptsPlugin::write_interface`): a screen module and a sound the headless build has none of, and a `clock` module it implements.
const FULL: &str = r#"
@module("screen") struct Size { w: int, h: int }
module screen
fn window() -> Size
fn title(text: string)
fn shown() -> bool
module clock
/// The world hour.
fn hour() -> float
fn note(text: string)
"#;

const SCRIPT: &str = r#"
use ecs::{@resource, @system, res}
use screen
use audio::{play_music}
use math

@resource struct Seen { frames: int = 0, wide: bool = false, shown: bool = true }

@system(Update)
fn run() {
    var s = res<mut Seen>()
    s.frames += 1
    screen::title("Pavio")
    s.wide = screen::window().w > 0
    s.shown = screen::shown()
}
"#;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("bevy-gobo-headless-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_scripts_run_with_no_window_and_the_screen_functions_do_nothing() {
    let d = dir("run");
    std::fs::write(d.join("main.gobo"), SCRIPT).unwrap();
    std::fs::write(d.join("host.goboi"), FULL).unwrap();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins((GoboPlugin, GoboScriptsPlugin::new(&d).stub_rest_from(d.join("host.goboi"))));
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 20.0);
    app.world_mut().resource_mut::<GoboRuntime>().capture_log(true);
    app.finish();
    app.cleanup();
    for _ in 0..5 {
        app.update();
    }
    let rt = app.world().resource::<GoboRuntime>();
    let seen = rt.resource_value("main::Seen").expect("the resource is there");
    assert_eq!(seen.field("frames"), Some(&Value::Int(5)));
    assert_eq!(seen.field("wide"), Some(&Value::Bool(false)), "a stub gives zero");
    assert_eq!(seen.field("shown"), Some(&Value::Bool(false)));
    let stubbed = rt.stubbed();
    assert!(stubbed.iter().any(|(m, n)| *m == "screen" && *n == 3), "{stubbed:?}");
    assert!(stubbed.iter().any(|(m, _)| *m == "clock"), "{stubbed:?}");
}

#[test]
fn the_audio_module_is_there_with_no_engine() {
    // `play_music` of the audio module is a real function of bevy_gobo: it books the sound and nothing plays
    let d = dir("audio");
    std::fs::write(
        d.join("main.gobo"),
        "use audio::{play_music}\nuse ecs::{@system}\n@system(Update) fn run() { audio::stop_music(1.0) }\n",
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins((GoboPlugin, GoboScriptsPlugin::new(&d)));
    app.finish();
    app.cleanup();
    for _ in 0..3 {
        app.update();
    }
    assert!(app.world().resource::<GoboRuntime>().last_report.as_ref().is_some_and(|r| r.rejected.is_none()));
}

/// A stubbed function that gives an entity gives nobody: bits every host reads without panicking (`Entity::from_bits(0)` panics), and no world has alive.
#[test]
fn a_stubbed_entity_is_nobody_and_can_be_read() {
    assert_eq!(gobo_core::vm::NO_ENTITY, Entity::PLACEHOLDER.to_bits());
    let d = dir("entity");
    std::fs::write(d.join("host.goboi"), "module screen\nfn root() -> Entity\n").unwrap();
    std::fs::write(
        d.join("main.gobo"),
        "use ecs::{@resource, @system, res, Entity}\nuse screen\n@resource struct Seen { alive: bool = true, frames: int = 0 }\n@system(Update)\nfn run() {\n    var s = res<mut Seen>()\n    s.frames += 1\n    s.alive = screen::root().is_alive()\n}\n",
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins((GoboPlugin, GoboScriptsPlugin::new(&d).stub_rest_from(d.join("host.goboi"))));
    app.finish();
    app.cleanup();
    for _ in 0..3 {
        app.update();
    }
    let seen = app.world().resource::<GoboRuntime>().resource_value("main::Seen").expect("the resource is there");
    assert_eq!(seen.field("frames"), Some(&Value::Int(3)));
    assert_eq!(seen.field("alive"), Some(&Value::Bool(false)), "nobody is alive");
}
