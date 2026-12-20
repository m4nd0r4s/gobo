//! G2: the `audio`, `camera`, `save` and `app` host modules, headless.
use bevy::camera::{Camera, OrthographicProjection, Projection};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_gobo::*;
use gobo_core::schema::Value;
use std::time::Duration;

const MAP: &str = r#"
(
    actions: [
        (name: "fire", kind: Button, bindings: [Key("Space"), Pad("South")]),
        (name: "pause", kind: Button, bindings: [Key("P")]),
    ],
)
"#;

const SRC: &str = r#"
use ecs::{@system, @resource, @component, res, spawn, Entity, query}
use math::{Vec2, Vec3}
use audio::Bus
use input::Action
use bevy::Transform

@component struct Mover { }

@resource struct Snd { shot: Asset<Audio>, theme: Asset<Audio>, other: Asset<Audio> }
@resource struct Cmd {
    op: int = 0,
    n: int = 0,
    f: float = 0.0,
    b: bool = false,
    k: int = 0,
    list: int = 0,
    px: float = 0.0,
    py: float = 0.0,
    wx: float = 0.0,
    wy: float = 0.0,
}

@system(Update)
fn run() {
    var c = res<mut Cmd>()
    let op = c.op
    c.op = 0
    if op == 1 { audio::play(res<Snd>().shot, 0.5, 1.5) }
    if op == 2 { audio::play_music(res<Snd>().theme, 2.0) }
    if op == 3 { audio::play_music(res<Snd>().other, 1.0) }
    if op == 4 { audio::set_volume(Bus::Music, 0.25) }
    if op == 5 { audio::set_muted(Bus::Master, true) }
    if op == 6 { c.f = audio::volume(Bus::Music) }
    if op == 7 { c.b = audio::is_muted(Bus::Master) }
    if op == 8 { audio::stop_music(0.5) }
    if op == 9 { c.k = audio::play_loop(res<Snd>().theme, 0.4, 1.0) }
    if op == 16 { audio::set_loop(c.k, 0.8, 1.5) }
    if op == 17 { audio::stop_loop(c.k, 0.5) }
    if op == 18 { c.b = audio::is_looping(c.k) }
    if op == 10 { camera::shake(1.0, 0.5) }
    if op == 11 { c.b = camera::is_shaking() }
    if op == 12 {
        let w = camera::screen_to_world(Vec2::new(c.px, c.py))
        c.wx = w.x
        c.wy = w.y
    }
    if op == 13 {
        let p = camera::world_to_screen(Vec3::new(c.wx, c.wy, 0.0))
        c.px = p.x
        c.py = p.y
    }
    if op == 15 { spawn(Mover {}, Transform { translation: Vec3::new(2.0, 1.0, 0.0) }) }
    if op == 14 {
        for e in query<Entity>(with: Mover) { camera::follow(e, 0.1) }
    }
    if op == 20 { save::set_int("highscore", c.n) }
    if op == 21 { c.n = save::get_int("highscore", -1) }
    if op == 22 { save::set_float("prefs.volume", c.f) }
    if op == 23 { c.f = save::get_float("prefs.volume", -1.0) }
    if op == 24 { save::set_string("name", "Ana") }
    if op == 25 { c.b = save::get_string("name", "nobody") == "Ana" }
    if op == 26 { save::use_profile(if c.k == 2 { "ben" } else { "default" }) }
    if op == 27 { c.list = save::profiles().len() }
    if op == 28 { save::set_bool("seen_intro", true) }
    if op == 29 { c.b = save::has("seen_intro") }
    if op == 30 { save::flush() }
    if op == 31 { c.b = save::profile() == "ben" }
    if op == 32 { save::forget("highscore") }
    if op == 40 { c.b = app::env("GOBO_G2_TEST_UNSET", "fallback") == "fallback" }
    if op == 41 { input::rebind(Action::Fire, "key:KeyF"); }
    if op == 42 { input::reset_bindings(Action::Fire) }
}
"#;

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("gobo-g2-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn app_with(save: Option<GoboSavePlugin>) -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboInputPlugin::from_text(MAP));
    if let Some(s) = save {
        app.add_plugins(s);
    }
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    let r = app.world_mut().gobo_load(SRC);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource(
            "Snd",
            "(shot: \"audio/shoot.wav\", theme: \"audio/theme.wav\", other: \"audio/boss.wav\")",
        )
        .unwrap();
    app
}

fn tick(app: &mut App, secs: f32) {
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_secs_f32(secs));
    app.update();
}

fn cmd_value(app: &App) -> Value {
    app.world()
        .resource::<GoboRuntime>()
        .resource_value("Cmd")
        .expect("Cmd")
}

fn val(app: &App, field: &str) -> Value {
    cmd_value(app)
        .field(field)
        .cloned()
        .unwrap_or_else(|| panic!("no Cmd.{field}"))
}

fn ron_of(v: &Value) -> String {
    match v {
        Value::Struct(fs) => format!(
            "({})",
            fs.iter()
                .map(|(k, v)| format!("{k}: {}", ron_of(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => format!("{f:?}"),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => format!("{s:?}"),
        other => panic!("{other:?}"),
    }
}

/// Set fields of `Cmd` (the rest stays).
fn set(app: &mut App, field: &str, v: Value) {
    let mut c = cmd_value(app);
    if let Value::Struct(fs) = &mut c {
        for (k, old) in fs.iter_mut() {
            if k == field {
                *old = v.clone();
            }
        }
    }
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource("Cmd", &ron_of(&c))
        .unwrap();
}

/// Run operation `op` of the script's `run` system for one frame.
fn run_op(app: &mut App, op: i64) {
    set(app, "op", Value::Int(op));
    tick(app, 1.0 / 60.0);
}

fn run_with(app: &mut App, field: &str, v: Value, op: i64) {
    set(app, field, v);
    run_op(app, op);
}

// ---- audio ------------------------------------------------------------------------------------

#[test]
fn audio_plays_effects_and_crossfades_music_and_the_buses_multiply() {
    let mut app = app_with(None);
    app.update();
    run_op(&mut app, 1);
    {
        let a = app.world().resource::<GoboAudio>();
        assert_eq!(a.total, 1);
        let p = &a.played[0];
        assert_eq!(p.path, "audio/shoot.wav");
        assert!((p.volume - 0.5).abs() < 1e-6 && (p.pitch - 1.5).abs() < 1e-6 && !p.music);
    }
    // music: the same track again does nothing, another one replaces it
    run_op(&mut app, 2);
    run_op(&mut app, 2);
    assert_eq!(
        app.world().resource::<GoboAudio>().total,
        2,
        "one effect, one track"
    );
    assert_eq!(
        app.world().resource::<GoboAudio>().music(),
        Some("audio/theme.wav")
    );
    run_op(&mut app, 3);
    assert_eq!(
        app.world().resource::<GoboAudio>().music(),
        Some("audio/boss.wav")
    );
    run_op(&mut app, 8);
    assert_eq!(app.world().resource::<GoboAudio>().music(), None);
    // buses
    run_op(&mut app, 4);
    run_op(&mut app, 6);
    assert!((val(&app, "f").as_f64().unwrap() - 0.25).abs() < 1e-6);
    let a = app.world().resource::<GoboAudio>();
    assert!((a.gain(Bus::Music) - 0.25).abs() < 1e-6);
    assert!((a.gain(Bus::Sfx) - 1.0).abs() < 1e-6);
    run_op(&mut app, 5);
    run_op(&mut app, 7);
    assert!(matches!(val(&app, "b"), Value::Bool(true)));
    let a = app.world().resource::<GoboAudio>();
    assert_eq!(
        (a.gain(Bus::Sfx), a.gain(Bus::Music)),
        (0.0, 0.0),
        "muting master silences all"
    );
}

#[test]
fn a_looping_effect_plays_until_stopped_and_follows_volume_and_pitch() {
    let mut app = app_with(None);
    app.add_plugins((bevy::app::TaskPoolPlugin::default(), bevy::asset::AssetPlugin::default()));
    app.init_asset::<bevy::audio::AudioSource>();
    app.update();
    run_op(&mut app, 9);
    assert_eq!(val(&app, "k").as_i64(), Some(1), "the first loop has id 1");
    let loops = |app: &mut App| {
        let mut q = app.world_mut().query::<&LoopSound>();
        q.iter(app.world()).map(|l| (l.id, l.level)).collect::<Vec<_>>()
    };
    tick(&mut app, 0.1);
    assert_eq!(loops(&mut app), vec![(1, 1.0)], "one player, all the way in");
    run_op(&mut app, 18);
    assert!(matches!(val(&app, "b"), Value::Bool(true)));
    run_op(&mut app, 16);
    {
        let l = &app.world().resource::<GoboAudio>();
        assert_eq!(l.loop_count(), 1);
    }
    tick(&mut app, 3.0);
    assert_eq!(loops(&mut app).len(), 1, "a loop does not end by itself");
    // stopping fades it out over half a second and ends it
    run_op(&mut app, 17);
    run_op(&mut app, 18);
    assert!(matches!(val(&app, "b"), Value::Bool(false)));
    tick(&mut app, 0.25);
    let mid = loops(&mut app);
    assert!(mid.len() == 1 && mid[0].1 > 0.2 && mid[0].1 < 0.8, "half way out: {mid:?}");
    tick(&mut app, 0.5);
    tick(&mut app, 0.1);
    assert!(loops(&mut app).is_empty());
    assert_eq!(app.world().resource::<GoboAudio>().loop_count(), 0);
}

#[test]
fn a_music_track_fades_in_while_the_old_one_fades_out_and_goes() {
    let mut app = app_with(None);
    // an asset server makes the audio system spawn real players (no output device is needed)
    app.add_plugins((
        bevy::app::TaskPoolPlugin::default(),
        bevy::asset::AssetPlugin::default(),
    ));
    app.init_asset::<bevy::audio::AudioSource>();
    app.update();
    run_op(&mut app, 2); // theme, fade 2 s
    let tracks = |app: &mut App| {
        let mut q = app.world_mut().query::<&MusicTrack>();
        q.iter(app.world())
            .map(|t| (t.level, t.target))
            .collect::<Vec<_>>()
    };
    tick(&mut app, 1.0);
    let t = tracks(&mut app);
    assert_eq!(t.len(), 1);
    assert!(
        t[0].0 > 0.3 && t[0].0 < 0.7 && t[0].1 == 1.0,
        "half way in: {t:?}"
    );
    tick(&mut app, 1.5);
    assert_eq!(tracks(&mut app)[0].0, 1.0);
    // the boss track, 1 s: the theme heads to 0, the boss to 1
    run_op(&mut app, 3);
    tick(&mut app, 0.5);
    let mut t = tracks(&mut app);
    t.sort_by(|a, b| a.1.total_cmp(&b.1));
    assert_eq!(t.len(), 2, "both play during the crossfade: {t:?}");
    assert_eq!(t[0].1, 0.0);
    assert_eq!(t[1].1, 1.0);
    tick(&mut app, 2.0);
    let t = tracks(&mut app);
    assert_eq!(t.len(), 1, "the old track is gone: {t:?}");
    assert_eq!(t[0], (1.0, 1.0));
}

// ---- camera -----------------------------------------------------------------------------------

fn camera_app() -> App {
    let mut app = app_with(None);
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    app.world_mut().spawn((
        Camera::default(),
        Projection::Orthographic(OrthographicProjection::default_3d()),
        Transform::from_xyz(0.0, 0.0, 20.0),
    ));
    app.add_plugins(bevy::transform::TransformPlugin);
    app.update();
    app
}

fn cam_translation(app: &mut App) -> Vec3 {
    let mut q = app.world_mut().query_filtered::<&Transform, With<Camera>>();
    q.single(app.world()).unwrap().translation
}

#[test]
fn shake_moves_the_camera_off_its_place_and_gives_it_back() {
    let mut app = camera_app();
    let base = cam_translation(&mut app);
    run_op(&mut app, 10);
    run_op(&mut app, 11);
    assert!(matches!(val(&app, "b"), Value::Bool(true)));
    let mut moved = false;
    for _ in 0..10 {
        tick(&mut app, 1.0 / 60.0);
        moved |= cam_translation(&mut app).distance(base) > 1e-4;
    }
    assert!(moved, "the camera shook");
    for _ in 0..60 {
        tick(&mut app, 1.0 / 60.0);
    }
    assert_eq!(
        cam_translation(&mut app),
        base,
        "the shake gave the camera back exactly"
    );
    run_op(&mut app, 11);
    assert!(matches!(val(&app, "b"), Value::Bool(false)));
}

#[test]
fn screen_and_world_convert_both_ways_on_the_play_plane() {
    let mut app = camera_app();
    // the middle of a 1280 x 720 window is the camera's axis
    set(&mut app, "px", Value::Float(640.0));
    set(&mut app, "py", Value::Float(360.0));
    run_op(&mut app, 12);
    let (x, y) = (
        val(&app, "wx").as_f64().unwrap(),
        val(&app, "wy").as_f64().unwrap(),
    );
    assert!(x.abs() < 1e-3 && y.abs() < 1e-3, "{x} {y}");
    // a point and back
    set(&mut app, "px", Value::Float(100.0));
    set(&mut app, "py", Value::Float(200.0));
    run_op(&mut app, 12);
    let (wx, wy) = (
        val(&app, "wx").as_f64().unwrap(),
        val(&app, "wy").as_f64().unwrap(),
    );
    assert!(
        wx < 0.0 && wy > 0.0,
        "up-left of the screen is up-left in the world: {wx} {wy}"
    );
    set(&mut app, "px", Value::Float(0.0));
    set(&mut app, "py", Value::Float(0.0));
    run_op(&mut app, 13);
    let (px, py) = (
        val(&app, "px").as_f64().unwrap(),
        val(&app, "py").as_f64().unwrap(),
    );
    assert!(
        (px - 100.0).abs() < 0.1 && (py - 200.0).abs() < 0.1,
        "{px} {py}"
    );
}

#[test]
fn follow_keeps_the_framing_and_glides_after_the_target() {
    let mut app = camera_app();
    run_op(&mut app, 15); // a script spawns the thing to follow
    app.update();
    let target = {
        let mut q = app
            .world_mut()
            .query_filtered::<(Entity, &Transform), Without<Camera>>();
        q.iter(app.world())
            .next()
            .map(|(e, _)| e)
            .expect("the mover")
    };
    run_op(&mut app, 14);
    for _ in 0..3 {
        tick(&mut app, 1.0 / 60.0);
    }
    // the target moves; the camera is on its way and the z of the framing is kept
    app.world_mut()
        .get_mut::<Transform>(target)
        .unwrap()
        .translation = Vec3::new(10.0, 5.0, 0.0);
    let before = cam_translation(&mut app);
    tick(&mut app, 1.0 / 60.0);
    let mid = cam_translation(&mut app);
    assert!(
        mid.x > before.x && mid.x < 10.0,
        "gliding: {before} -> {mid}"
    );
    for _ in 0..120 {
        tick(&mut app, 1.0 / 60.0);
    }
    let end = cam_translation(&mut app);
    assert!(
        (end.x - 8.0).abs() < 0.05 && (end.y - 4.0).abs() < 0.05,
        "{end}: it keeps its offset from the target"
    );
    assert!((end.z - 20.0).abs() < 1e-4);
}

// ---- save -------------------------------------------------------------------------------------

#[test]
fn values_survive_a_restart_prefs_are_shared_and_profiles_are_separate() {
    let dir = tmp("save");
    let file = dir.join("save.ron");
    {
        let mut app = app_with(Some(GoboSavePlugin::new("g2test").at(&file)));
        app.update();
        run_with(&mut app, "n", Value::Int(1200), 20);
        run_with(&mut app, "f", Value::Float(0.4), 22);
        run_op(&mut app, 24);
        run_op(&mut app, 28);
        run_op(&mut app, 30); // flush
        assert!(file.is_file(), "the save is a file");
    }
    {
        let mut app = app_with(Some(GoboSavePlugin::new("g2test").at(&file)));
        app.update();
        run_op(&mut app, 21);
        assert_eq!(val(&app, "n").as_i64(), Some(1200));
        run_op(&mut app, 23);
        assert!((val(&app, "f").as_f64().unwrap() - 0.4).abs() < 1e-9);
        run_op(&mut app, 25);
        assert!(matches!(val(&app, "b"), Value::Bool(true)));
        run_op(&mut app, 29);
        assert!(matches!(val(&app, "b"), Value::Bool(true)));
        // another profile: progress is empty, the preference is still there
        run_with(&mut app, "k", Value::Int(2), 26);
        run_op(&mut app, 31);
        assert!(
            matches!(val(&app, "b"), Value::Bool(true)),
            "the profile is ben"
        );
        run_op(&mut app, 21);
        assert_eq!(val(&app, "n").as_i64(), Some(-1));
        run_op(&mut app, 23);
        assert!((val(&app, "f").as_f64().unwrap() - 0.4).abs() < 1e-9);
        run_op(&mut app, 27);
        assert_eq!(val(&app, "list").as_i64(), Some(2));
        // back to the first profile, remove, and the default comes back
        run_with(&mut app, "k", Value::Int(1), 26);
        run_op(&mut app, 21);
        assert_eq!(val(&app, "n").as_i64(), Some(1200));
        run_op(&mut app, 32);
        run_op(&mut app, 21);
        assert_eq!(val(&app, "n").as_i64(), Some(-1));
        // the file is written on its own (coalesced), without a flush
        tick(&mut app, 1.0);
        tick(&mut app, 1.0);
    }
    // the profile in use is saved too
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("profile: \"default\""), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_does_not_parse_is_kept_aside_and_the_game_starts_empty() {
    let dir = tmp("bad");
    let file = dir.join("save.ron");
    std::fs::write(&file, "this is not ron {{{").unwrap();
    let mut app = app_with(Some(GoboSavePlugin::new("g2test").at(&file)));
    app.update();
    run_op(&mut app, 21);
    assert_eq!(val(&app, "n").as_i64(), Some(-1));
    assert!(dir.join("save.ron.bad").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_in_memory_save_writes_nothing_and_app_env_gives_the_default() {
    let mut app = app_with(Some(GoboSavePlugin::new("g2test").in_memory()));
    app.update();
    run_with(&mut app, "n", Value::Int(5), 20);
    run_op(&mut app, 21);
    assert_eq!(val(&app, "n").as_i64(), Some(5));
    assert!(app.world().resource::<GoboSave>().path().is_none());
    // app::env gives the default for a variable that is not set
    run_op(&mut app, 40);
    assert!(matches!(val(&app, "b"), Value::Bool(true)));
}

#[test]
fn input_rebinds_and_audio_volumes_are_saved_and_restored() {
    let dir = tmp("prefs");
    let file = dir.join("save.ron");
    {
        let mut app = app_with(Some(GoboSavePlugin::new("g2test").at(&file)));
        app.update();
        run_op(&mut app, 41); // input::rebind(Action::Fire, "key:KeyF")
        run_op(&mut app, 4); // music volume 0.25
        tick(&mut app, 1.0);
        tick(&mut app, 1.0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("prefs.input.fire") && text.contains("key:KeyF"),
            "{text}"
        );
        assert!(text.contains("prefs.audio.music"), "{text}");
        assert!(
            !text.contains("prefs.input.pause"),
            "only a changed action is saved"
        );
    }
    {
        let mut app = app_with(Some(GoboSavePlugin::new("g2test").at(&file)));
        app.update();
        let input = app.world().resource::<GoboInput>();
        assert_eq!(input.bindings("fire"), vec!["key:KeyF".to_string()]);
        assert_eq!(input.bindings("pause").len(), 1);
        assert!((app.world().resource::<GoboAudio>().volume(Bus::Music) - 0.25).abs() < 1e-6);
        // a reset takes the key out of the file again
        run_op(&mut app, 42);
        tick(&mut app, 1.0);
        tick(&mut app, 1.0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("prefs.input.fire"), "{text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
