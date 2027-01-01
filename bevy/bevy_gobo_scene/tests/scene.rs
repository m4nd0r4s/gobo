//! G2: the `scene` and `asset` host modules, headless, over real `.scene.ron` / `.data.ron` files.
use bevy::prelude::*;
use bevy_gobo::*;
use bevy_gobo_scene::*;
use gobo_core::schema::Value;
use prism_scene::spawn::SceneEntityId;
use std::path::{Path, PathBuf};
use std::time::Duration;

const GAME: &str = r#"
use ecs::{@system, @resource, res}
use math::Vec3

@resource struct Wave { march_speed: float = 1.0, fire_gap: float = 0.5 }
@resource struct Camp { first: Asset<Prefab> }
@resource struct Cmd { op: int = 0, b: bool = false, n: int = 0 }

@system(Update)
fn run() {
    var c = res<mut Cmd>()
    let op = c.op
    c.op = 0
    if op == 1 { scene::change("levels/a.scene.ron") }
    if op == 2 { scene::change("levels/b.scene.ron") }
    if op == 3 { scene::fade_to("levels/b.scene.ron", 0.1) }
    if op == 4 { let e = scene::instantiate(asset::prefab("prefabs/spinner.prefab.ron"), Vec3::new(4.0, 5.0, 0.0)) }
    if op == 5 {
        let e = scene::instantiate_with(asset::prefab("prefabs/spinner.prefab.ron"), Vec3::new(1.0, 1.0, 0.0), { "root:Transform.scale": "(2.0, 2.0, 2.0)" })
    }
    if op == 6 { asset::bind(asset::data_file("data/wave.data.ron")) }
    if op == 12 { asset::bind(asset::data_file("data/wave_b.data.ron")) }
    if op == 7 { c.b = scene::current() == "levels/a.scene.ron" }
    if op == 8 { c.b = scene::just_loaded() }
    if op == 9 { c.b = asset::ready("levels/a.scene.ron") and asset::ready("data/wave.data.ron") and asset::ready("prefabs/spinner.prefab.ron") }
    if op == 10 { c.b = asset::ready("levels/nope.scene.ron") }
    if op == 13 { asset::bind(asset::data_file("data/camp.data.ron")) }
    if op == 14 { c.b = asset::path(res<Camp>().first) == "levels/b.scene.ron" and asset::path(asset::prefab("prefabs/spinner.prefab.ron")) == "prefabs/spinner.prefab.ron" }
    if op == 11 { scene::change("levels/missing.scene.ron") }
    if op == 15 { scene::change("levels/b.scene.ron"); c.b = scene::changing() }
    if op == 16 { c.b = scene::changing() }
}
"#;

const SPIN: &str = r#"
use ecs::{@behaviour, Entity}
use bevy::Transform

@behaviour(requires: [Transform])
struct Spin {
    export rate: float = 1.0
}

@behaviour(requires: [Transform])
struct Follow {
    export target: Entity
}
"#;

const LEVEL_A: &str = r#"(
    version: 1,
    role: Level,
    name: "A",
    entities: [
        ( id: "box", name: "Box", components: {
            "Transform": ( translation: (1.0, 2.0, 0.0) ),
            "spin::Spin": ( rate: 3.5 ),
            "spin::Follow": ( target: Ref("other") ),
        } ),
        ( id: "other", name: "Other", components: { "Transform": ( translation: (0.0, 0.0, 0.0) ) } ),
        ( id: "ship", name: "Ship", parent: "box", components: { "Transform": () } ),
    ],
)"#;

const LEVEL_B: &str = r#"(
    version: 1,
    role: Level,
    name: "B",
    entities: [
        ( id: "lonely", name: "Lonely", components: { "Transform": () } ),
    ],
)"#;

const PREFAB: &str = r#"(
    version: 1,
    role: Prefab,
    name: "Spinner",
    entities: [
        ( id: "root", name: "Spinner", components: {
            "Transform": ( translation: (0.0, 0.0, 0.0) ),
            "spin::Spin": ( rate: 9.0 ),
        } ),
    ],
)"#;

const WAVE: &str = r#"(
    version: 1,
    type: "Wave",
    values: ( march_speed: 2.5 ),
)"#;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn fixture(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gobo-scene-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    write(&d, "scripts/game.gobo", GAME);
    write(&d, "scripts/spin.gobo", SPIN);
    write(&d, "assets/levels/a.scene.ron", LEVEL_A);
    write(&d, "assets/levels/b.scene.ron", LEVEL_B);
    write(&d, "assets/prefabs/spinner.prefab.ron", PREFAB);
    write(&d, "assets/data/wave.data.ron", WAVE);
    d
}

fn app_in(d: &Path) -> App {
    let mut app = App::new();
    app.add_plugins(bevy::time::TimePlugin);
    app.register_type::<Transform>();
    app.add_plugins(GoboPlugin);
    app.add_plugins(GoboScenePlugin::new(d.join("assets")));
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    let r = app.world_mut().gobo_load_dir(&d.join("scripts"));
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    app.update();
    app
}

fn cmd_name(app: &App) -> String {
    app.world()
        .resource::<GoboRuntime>()
        .resource_names()
        .into_iter()
        .find(|n| n.ends_with("Cmd"))
        .expect("Cmd")
}

fn run_op(app: &mut App, op: i64) {
    let name = cmd_name(app);
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .set_resource(&name, &format!("(op: {op})"))
        .unwrap();
    app.update();
}

fn cmd_b(app: &App) -> bool {
    let v = app
        .world()
        .resource::<GoboRuntime>()
        .resource_value(&cmd_name(app))
        .unwrap();
    matches!(v.field("b"), Some(Value::Bool(true)))
}

fn ids(app: &mut App) -> Vec<(String, Entity)> {
    let w = app.world_mut();
    let mut q = w.query::<(Entity, &SceneEntityId)>();
    let mut v: Vec<_> = q.iter(w).map(|(e, id)| (id.0.clone(), e)).collect();
    v.sort();
    v
}

fn find(app: &mut App, id: &str) -> Entity {
    ids(app)
        .into_iter()
        .find(|(i, _)| i == id)
        .unwrap_or_else(|| panic!("no entity {id}"))
        .1
}

#[test]
fn change_spawns_a_scene_attaches_its_behaviours_and_replaces_the_old_one() {
    let d = fixture("change");
    let mut app = app_in(&d);
    run_op(&mut app, 1);
    app.update();
    let names: Vec<String> = ids(&mut app).into_iter().map(|(i, _)| i).collect();
    assert_eq!(names, ["box", "other", "ship"]);
    assert_eq!(
        app.world().resource::<GoboScenes>().current(),
        Some("levels/a.scene.ron")
    );
    // the scene's behaviour entry is attached, with its exports and the Ref resolved
    let boxe = find(&mut app, "box");
    let other = find(&mut app, "other");
    let v = app
        .world()
        .behaviour_value(boxe, "spin::Spin")
        .expect("Spin attached");
    assert_eq!(v.field("rate"), Some(&Value::Float(3.5)));
    let f = app
        .world()
        .behaviour_value(boxe, "spin::Follow")
        .expect("Follow attached");
    assert_eq!(f.field("target"), Some(&Value::Int(other.to_bits() as i64)));
    // the transform is the scene's
    assert_eq!(
        app.world().get::<Transform>(boxe).unwrap().translation,
        Vec3::new(1.0, 2.0, 0.0)
    );
    // scene::current() and just_loaded() as scripts see them
    run_op(&mut app, 7);
    assert!(cmd_b(&app));
    // changing replaces
    run_op(&mut app, 2);
    run_op(&mut app, 8);
    assert!(cmd_b(&app), "just_loaded the frame after a change");
    let names: Vec<String> = ids(&mut app).into_iter().map(|(i, _)| i).collect();
    assert_eq!(names, ["lonely"]);
    assert!(app.world().get_entity(boxe).is_err());
    // a scene that cannot be read leaves the current one in place
    run_op(&mut app, 11);
    assert_eq!(
        app.world().resource::<GoboScenes>().current(),
        Some("levels/b.scene.ron")
    );
}

#[test]
fn a_lifted_member_is_despawned_with_its_scene() {
    let d = fixture("lift");
    let mut app = app_in(&d);
    run_op(&mut app, 1);
    let ship = find(&mut app, "ship");
    // a system takes a child out of the hierarchy (the Volley HUD does this)
    app.world_mut().entity_mut(ship).remove::<ChildOf>();
    run_op(&mut app, 2);
    assert!(app.world().get_entity(ship).is_err());
}

#[test]
fn instantiate_places_a_prefab_and_applies_overrides_and_attaches_its_behaviour() {
    let d = fixture("inst");
    let mut app = app_in(&d);
    run_op(&mut app, 4);
    app.update();
    let e = find(&mut app, "instance");
    assert_eq!(
        app.world().get::<Transform>(e).unwrap().translation,
        Vec3::new(4.0, 5.0, 0.0)
    );
    assert!(app.world().get::<ChildOf>(e).is_none());
    let v = app
        .world()
        .behaviour_value(e, "spin::Spin")
        .expect("attached");
    assert_eq!(v.field("rate"), Some(&Value::Float(9.0)));
    assert_eq!(app.world().resource::<GoboScenes>().instances, 1);
    // the scene stays unset: an instance is not a scene
    assert_eq!(app.world().resource::<GoboScenes>().current(), None);
    run_op(&mut app, 5);
    let t: Vec<Transform> = {
        let w = app.world_mut();
        let mut q = w.query::<(&SceneEntityId, &Transform)>();
        q.iter(w)
            .filter(|(i, _)| i.0 == "instance")
            .map(|(_, t)| *t)
            .collect()
    };
    assert_eq!(t.len(), 2);
    let scaled = t
        .iter()
        .find(|t| t.scale.x == 2.0)
        .expect("scaled by override");
    assert_eq!(scaled.translation, Vec3::new(1.0, 1.0, 0.0));
}

#[test]
fn an_instance_belongs_to_the_current_scene_and_goes_with_it() {
    let d = fixture("inst_owned");
    let mut app = app_in(&d);
    run_op(&mut app, 1);
    run_op(&mut app, 4);
    app.update();
    let e = find(&mut app, "instance");
    run_op(&mut app, 2);
    assert!(
        app.world().get_entity(e).is_err(),
        "a unit summoned in level a is gone with it"
    );
    // one spawned in level b stays while b is the scene
    run_op(&mut app, 4);
    app.update();
    let f = find(&mut app, "instance");
    app.update();
    assert!(app.world().get_entity(f).is_ok());
}

#[test]
fn bind_fills_the_resource_a_data_asset_names_and_reloads_when_the_file_changes() {
    let d = fixture("bind");
    let mut app = app_in(&d);
    run_op(&mut app, 6);
    let wave = |app: &App| {
        let rt = app.world().resource::<GoboRuntime>();
        let n = rt
            .resource_names()
            .into_iter()
            .find(|n| n.ends_with("Wave"))
            .unwrap();
        let v = rt.resource_value(&n).unwrap();
        (
            v.field("march_speed").cloned().unwrap(),
            v.field("fire_gap").cloned().unwrap(),
        )
    };
    assert_eq!(wave(&app), (Value::Float(2.5), Value::Float(0.5)));
    // edit the file: a later mtime, and the poll (twice a second of real time) picks it up
    write(
        &d,
        "assets/data/wave.data.ron",
        "(version: 1, type: \"Wave\", values: (march_speed: 4.0, fire_gap: 0.1))",
    );
    let f = std::fs::File::options()
        .write(true)
        .open(d.join("assets/data/wave.data.ron"))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
        .unwrap();
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(10));
        app.update();
        if wave(&app).0 == Value::Float(4.0) {
            break;
        }
    }
    assert_eq!(wave(&app), (Value::Float(4.0), Value::Float(0.1)));
}

#[test]
fn a_resource_is_fed_by_the_file_bound_last() {
    // two files of one type (a difficulty, a wave): binding the second takes the resource over, and
    // saving the first one later does not write it again
    let d = fixture("bind_two");
    write(
        &d,
        "assets/data/wave_b.data.ron",
        "(version: 1, type: \"Wave\", values: (march_speed: 9.0))",
    );
    let mut app = app_in(&d);
    run_op(&mut app, 6);
    run_op(&mut app, 12);
    let speed = |app: &App| {
        let rt = app.world().resource::<GoboRuntime>();
        let n = rt
            .resource_names()
            .into_iter()
            .find(|n| n.ends_with("Wave"))
            .unwrap();
        rt.resource_value(&n).unwrap().field("march_speed").cloned()
    };
    assert_eq!(speed(&app), Some(Value::Float(9.0)));
    write(
        &d,
        "assets/data/wave.data.ron",
        "(version: 1, type: \"Wave\", values: (march_speed: 4.0))",
    );
    let f = std::fs::File::options()
        .write(true)
        .open(d.join("assets/data/wave.data.ron"))
        .unwrap();
    f.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
        .unwrap();
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(10));
        app.update();
    }
    assert_eq!(
        speed(&app),
        Some(Value::Float(9.0)),
        "the old file no longer feeds it"
    );
}

#[test]
fn an_asset_field_of_a_data_asset_is_a_reference_whose_path_a_script_can_read() {
    // a resource cannot hold a string, but it can hold an `Asset<Prefab>`: a campaign names its levels so,
    // and `asset::path` gives `scene::change` the text
    let d = fixture("path");
    write(
        &d,
        "assets/data/camp.data.ron",
        "(version: 1, type: \"Camp\", values: (first: \"levels/b.scene.ron\"))",
    );
    let mut app = app_in(&d);
    run_op(&mut app, 13);
    run_op(&mut app, 14);
    assert!(cmd_b(&app));
}

#[test]
fn ready_says_whether_the_file_reads() {
    let d = fixture("ready");
    let mut app = app_in(&d);
    run_op(&mut app, 9);
    assert!(cmd_b(&app));
    run_op(&mut app, 10);
    assert!(!cmd_b(&app));
}

#[test]
fn fade_to_changes_the_scene_behind_a_fade_and_removes_the_overlay() {
    let d = fixture("fade");
    let mut app = app_in(&d);
    run_op(&mut app, 1);
    run_op(&mut app, 3);
    let overlay = |app: &mut App| {
        let w = app.world_mut();
        let mut q = w.query::<&Name>();
        q.iter(w).filter(|n| n.as_str() == "fade").count()
    };
    assert_eq!(overlay(&mut app), 1);
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(5));
        app.update();
        if app.world().resource::<GoboScenes>().current() == Some("levels/b.scene.ron")
            && overlay(&mut app) == 0
        {
            break;
        }
    }
    assert_eq!(
        app.world().resource::<GoboScenes>().current(),
        Some("levels/b.scene.ron")
    );
    assert_eq!(overlay(&mut app), 0);
}

/// A prefab's behaviours refer to the prefab's own parts, in a level and when a script instantiates it.
#[test]
fn a_reference_inside_a_prefab_is_the_part_of_that_instance() {
    let d = fixture("refs");
    write(
        &d,
        "assets/prefabs/spinner.prefab.ron",
        r#"( version: 1, role: Prefab, name: "Boar", entities: [
            ( id: "boar", name: "Boar", components: { "Transform": (), "spin::Follow": ( target: Ref("head") ) } ),
            ( id: "body", name: "Body", parent: "boar", components: { "Transform": () } ),
            ( id: "head", name: "Head", parent: "body", components: { "Transform": (), "spin::Follow": ( target: Ref("root") ) } ),
        ] )"#,
    );
    write(
        &d,
        "assets/levels/a.scene.ron",
        r#"( version: 1, role: Level, name: "A", entities: [
            ( id: "head", name: "Another head", components: { "Transform": () } ),
            ( id: "one", name: "One", of: "prefabs/spinner.prefab.ron" ),
            ( id: "two", name: "Two", of: "prefabs/spinner.prefab.ron" ),
        ] )"#,
    );
    let mut app = app_in(&d);
    run_op(&mut app, 1);
    app.update();
    let target = |app: &mut App, id: &str| {
        let e = find(app, id);
        let follow = app.world().behaviour_value(e, "spin::Follow");
        let follow = follow.unwrap_or_else(|| panic!("{id} has no Follow"));
        follow.field("target").cloned().unwrap()
    };
    for one in ["one", "two"] {
        let head = find(&mut app, &format!("{one}.head"));
        let root = find(&mut app, one);
        assert_eq!(target(&mut app, one), Value::Int(head.to_bits() as i64));
        assert_eq!(
            target(&mut app, &format!("{one}.head")),
            Value::Int(root.to_bits() as i64)
        );
    }
}

#[test]
fn changing_is_true_from_the_change_until_it_is_done() {
    let d = fixture("changing");
    let mut app = app_in(&d);
    run_op(&mut app, 1);
    run_op(&mut app, 16);
    assert!(!cmd_b(&app), "nothing pending once a scene is up");
    run_op(&mut app, 15);
    assert!(
        cmd_b(&app),
        "the frame of scene::change, the old scene is leaving"
    );
    run_op(&mut app, 16);
    assert!(
        !cmd_b(&app),
        "the change was carried out at the end of that frame"
    );
    assert_eq!(
        app.world().resource::<GoboScenes>().current(),
        Some("levels/b.scene.ron")
    );
}
